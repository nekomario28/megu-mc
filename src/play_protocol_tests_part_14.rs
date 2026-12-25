// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod w4_tests {
    use super::*;
    use std::net::TcpListener;

    fn w4_deadline() -> Instant {
        Instant::now() + Duration::from_secs(15)
    }

    /// Restores env vars and shared wiring state on drop — including under a
    /// panic, so a failed assert cannot poison the tests that run after it.
    struct W4Env {
        vars: Vec<(&'static str, Option<String>)>,
    }
    impl W4Env {
        fn new() -> Self {
            W4Env { vars: Vec::new() }
        }
        fn set(mut self, name: &'static str, value: &str) -> Self {
            self.vars.push((name, std::env::var(name).ok()));
            std::env::set_var(name, value);
            self
        }
    }
    impl std::ops::Drop for W4Env {
        fn drop(&mut self) {
            for (name, old) in self.vars.drain(..) {
                match old {
                    Some(v) => std::env::set_var(name, v),
                    None => std::env::remove_var(name),
                }
            }
            *live_admission().lock().unwrap_or_else(|e| e.into_inner()) = None;
            set_online_auth_provider(None);
        }
    }

    /// The client half of a loopback session: a `ConnStream` so the same code
    /// drives both the plain and the AES-128-CFB8 wire forms.
    fn w4_client() -> (ConnStream, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (srv, _) = listener.accept().unwrap();
            handle(srv);
        });
        let cli = TcpStream::connect(addr).unwrap();
        cli.set_nodelay(true).ok();
        cli.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        (ConnStream::from(cli), server)
    }

    fn w4_send(cli: &mut ConnStream, id: i64, payload: &[u8]) {
        let mut body = Vec::new();
        write_varint(&mut body, id);
        body.extend_from_slice(payload);
        let mut frame = Vec::new();
        write_varint(&mut frame, body.len() as i64);
        frame.extend_from_slice(&body);
        cli.write_all(&frame).unwrap();
    }

    fn w4_read_exact(cli: &mut ConnStream, mut out: &mut [u8], deadline: Instant) -> Option<()> {
        while !out.is_empty() {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            cli.tcp().set_read_timeout(Some(remaining)).ok()?;
            let n = cli.read(out).ok()?;
            if n == 0 {
                return None;
            }
            out = &mut out[n..];
        }
        Some(())
    }

    /// Frame + packet-id decode on the test client, like `read_login_frame`
    /// without compression (the test build negotiates none by default).
    fn w4_read_packet(cli: &mut ConnStream, deadline: Instant) -> Option<(i64, Vec<u8>)> {
        let mut len = 0u64;
        let mut done = false;
        for i in 0..3 {
            let mut b = [0u8; 1];
            w4_read_exact(cli, &mut b, deadline)?;
            len |= ((b[0] & 0x7f) as u64) << (7 * i);
            if b[0] & 0x80 == 0 {
                done = true;
                break;
            }
        }
        if !done || len == 0 || len > 64 * 1024 {
            return None;
        }
        let mut body = vec![0u8; len as usize];
        w4_read_exact(cli, &mut body, deadline)?;
        let mut payload = body.as_slice();
        let id = read_protocol_i32(&mut payload)?;
        Some((i64::from(id), payload.to_vec()))
    }

    /// Handshake (next=2) + Login Start through the current transport.
    fn w4_login_start(cli: &mut ConnStream, name: &str, uuid: [u8; 16]) {
        let mut hs = Vec::new();
        write_varint(&mut hs, 767);
        write_str(&mut hs, "127.0.0.1");
        hs.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut hs, 2);
        w4_send(cli, 0x00, &hs);
        let mut login = Vec::new();
        write_str(&mut login, name);
        login.extend_from_slice(&uuid);
        w4_send(cli, 0x00, &login);
    }

    /// The first packet carrying `wanted`'s id, or the decode error that came
    /// instead; drains anything else the server sends first.
    fn w4_read_until(cli: &mut ConnStream, wanted: i64, deadline: Instant) -> Option<Vec<u8>> {
        while let Some((pid, body)) = w4_read_packet(cli, deadline) {
            if pid == wanted {
                return Some(body);
            }
        }
        None
    }

    /// A signed `velocity:player_info` body: the forwarding fields followed by
    /// the 32-byte HMAC-SHA256 prefix `verify_velocity_forwarding` checks.
    fn w4_velocity_payload(
        secret: &[u8],
        ip: &str,
        uuid: [u8; 16],
        name: &str,
        properties: &[ForwardedProperty],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, VELOCITY_FORWARDING_VERSION_MAX as i64);
        write_str(&mut body, ip);
        body.extend_from_slice(&uuid);
        write_str(&mut body, name);
        write_varint(&mut body, properties.len() as i64);
        for p in properties {
            write_str(&mut body, &p.name);
            write_str(&mut body, &p.value);
            match &p.signature {
                Some(sig) => {
                    body.push(1);
                    write_str(&mut body, sig);
                }
                None => body.push(0),
            }
        }
        let mut payload = hmac_sha256(secret, &body).to_vec();
        payload.extend_from_slice(&body);
        payload
    }

    /// After Login Start the forwarding gate asks for `velocity:player_info`;
    /// return its message id so the test can answer.
    fn w4_expect_plugin_request(cli: &mut ConnStream, deadline: Instant) -> i64 {
        let (pid, body) = w4_read_packet(cli, deadline).expect("plugin request");
        assert_eq!(pid, 0x04);
        let mut b = &body[..];
        let mid = read_varint(&mut b).unwrap();
        let channel_len = usize::try_from(read_varint(&mut b).unwrap()).unwrap();
        assert_eq!(&b[..channel_len], VELOCITY_FORWARDING_CHANNEL.as_bytes());
        assert_eq!(&b[channel_len..], &[VELOCITY_FORWARDING_VERSION_MAX as u8]);
        mid
    }

    fn w4_send_plugin_response(cli: &mut ConnStream, mid: i64, data: &[u8]) {
        let mut resp = Vec::new();
        write_varint(&mut resp, mid);
        resp.push(1); // successful
        resp.extend_from_slice(data);
        w4_send(cli, 0x02, &resp);
    }

    /// An offline online-mode provider: a fixed "public key", identity
    /// decryption, and a canned session profile; it records what the server
    /// asked it to verify so the test can check the vanilla server hash.
    #[cfg(megu_vanilla_data)]
    struct W4Auth {
        key_der: Vec<u8>,
        token: Vec<u8>,
        profile: MojangJoinedProfile,
        decrypt_calls: Mutex<Vec<Vec<u8>>>,
        seen_hash: Mutex<Option<String>>,
        seen_ip: Mutex<Option<String>>,
    }
    #[cfg(megu_vanilla_data)]
    impl OnlineAuth for W4Auth {
        fn public_key_der(&self) -> Vec<u8> {
            self.key_der.clone()
        }
        fn decrypt_login_field(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
            self.decrypt_calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ciphertext.to_vec());
            Some(ciphertext.to_vec())
        }
        fn verify_token(&self) -> Vec<u8> {
            self.token.clone()
        }
        fn has_joined(
            &self,
            _username: &str,
            server_hash: &str,
            client_ip: Option<&str>,
        ) -> Result<MojangJoinedProfile, String> {
            *self.seen_hash.lock().unwrap_or_else(|e| e.into_inner()) = Some(server_hash.to_string());
            *self.seen_ip.lock().unwrap_or_else(|e| e.into_inner()) = client_ip.map(str::to_string);
            Ok(self.profile.clone())
        }
    }

    #[test]
    fn w4_status_ping_includes_player_sample_and_valid_favicon() {
        // The favicon cache is process-global and every login's Server Data
        // packet also resolves it, so the OnceLock must be captured in a fresh
        // process: run in a child like the other process-global fixtures.
        if crate::test_support::isolated_world_test() {
            return;
        }
        // The favicon cache is process-global; write the icon before the first
        // ping this binary ever answers so the OnceLock captures it.
        let icon = std::path::Path::new("server-icon.png");
        assert!(!icon.exists(), "test requires a clean working dir");
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(icon, &png).unwrap();

        // One registered client makes `players.sample` non-empty.
        let (mut viewer, _hold) = effect_tests::client_pair();
        viewer.name = "W4StatusViewer".to_string();
        viewer.uuid = [0xabu8; 16];
        let viewer = Arc::new(viewer);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(viewer.clone());

        let (mut cli, server) = w4_client();
        let deadline = w4_deadline();
        let mut hs = Vec::new();
        write_varint(&mut hs, 767);
        write_str(&mut hs, "127.0.0.1");
        hs.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut hs, 1); // status
        w4_send(&mut cli, 0x00, &hs);
        w4_send(&mut cli, 0x00, &[]); // Status Request
        let body = w4_read_until(&mut cli, 0x00, deadline).expect("status response");
        let mut sl = &body[..];
        let n = usize::try_from(read_varint(&mut sl).unwrap()).unwrap();
        let text = std::str::from_utf8(&sl[..n]).unwrap().to_string();
        jparse(text.as_bytes()).expect("status response parses as json");
        assert!(text.contains("\"name\":\"1.21.1\",\"protocol\":767"), "{text}");
        assert!(text.contains("\"name\":\"W4StatusViewer\""), "{text}");
        assert!(
            text.contains("\"id\":\"abababab-abab-abab-abab-abababababab\""),
            "{text}"
        );
        assert!(
            text.contains("\"favicon\":\"data:image/png;base64,"),
            "{text}"
        );
        assert!(text.contains("\"text\":\"megu\""), "{text}");

        // Ping keeps working after the rich response (payload echoes).
        w4_send(&mut cli, 0x01, &0xfeed_beefi64.to_be_bytes());
        let pong = w4_read_until(&mut cli, 0x01, deadline).expect("pong");
        assert_eq!(pong, 0xfeed_beefi64.to_be_bytes().to_vec());

        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != viewer.eid);
        drop(cli);
        let _ = server.join();
        let _ = std::fs::remove_file(icon);
    }

    #[test]
    fn w4_velocity_forwarding_accepts_signed_and_rejects_tampered_login() {
        // `MEGU_VELOCITY_*` env plus the registered client are
        // process-global; the sibling online-mode test reads the same env.
        let _guard = world_guard();
        let secret = "w4-shared-secret";
        let _env = W4Env::new()
            .set("MEGU_VELOCITY_FORWARDING", "1")
            .set("MEGU_VELOCITY_SECRET", secret);
        let deadline = w4_deadline();

        // A valid signed payload adopts the forwarded identity: the client lied
        // about its name/uuid in Login Start, and Login Success carries the
        // forwarded triple instead.
        let fwd_uuid = [0xabu8; 16];
        let signed = w4_velocity_payload(
            secret.as_bytes(),
            "203.0.113.10",
            fwd_uuid,
            "W4Velocity",
            &[ForwardedProperty {
                name: "textures".into(),
                value: "dmFs".into(),
                signature: Some("c2ln".into()),
            }],
        );
        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "Impostor_Name", [0x11u8; 16]);
        let mid = w4_expect_plugin_request(&mut cli, deadline);
        w4_send_plugin_response(&mut cli, mid, &signed);
        let body = w4_read_until(&mut cli, 0x02, deadline).expect("login success");
        let mut b = &body[..];
        assert_eq!(&b[..16], &fwd_uuid, "forwarded uuid must be adopted");
        b = &b[16..];
        let n = usize::try_from(read_varint(&mut b).unwrap()).unwrap();
        assert_eq!(&b[..n], b"W4Velocity", "forwarded name must be adopted");
        drop(cli);
        let _ = server.join();

        // The IP ban runs on the *forwarded* address, not the loopback peer.
        *live_admission().lock().unwrap_or_else(|e| e.into_inner()) = Some(LiveAdmission {
            dir: std::path::PathBuf::from("__megu_test_no_such_dir__"),
            ops: OpsRegistry::default(),
            bans: BanRegistry {
                players: Vec::new(),
                ips: vec![IpBanEntry {
                    ip: "203.0.113.99".into(),
                    created: "test".into(),
                    source: "test".into(),
                    expires: "forever".into(),
                    reason: "test ban".into(),
                }],
            },
            whitelist: WhitelistRegistry::default(),
            max_players: 20,
            ops_stamp: None,
            whitelist_stamp: None,
            ban_players_stamp: None,
            ban_ips_stamp: None,
        });
        let signed = w4_velocity_payload(
            secret.as_bytes(),
            "203.0.113.99",
            [0xbcu8; 16],
            "W4BannedIp",
            &[],
        );
        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "LoopbackOk", [0x22u8; 16]);
        let mid = w4_expect_plugin_request(&mut cli, deadline);
        w4_send_plugin_response(&mut cli, mid, &signed);
        let body = w4_read_until(&mut cli, 0x00, deadline).expect("ip ban disconnect");
        let mut sl = &body[..];
        let n = usize::try_from(read_varint(&mut sl).unwrap()).unwrap();
        let text = std::str::from_utf8(&sl[..n]).unwrap().to_string();
        assert!(
            text.contains("Your IP address is banned from this server."),
            "{text}"
        );
        drop(cli);
        let _ = server.join();
        *live_admission().lock().unwrap_or_else(|e| e.into_inner()) = None;

        // A tampered payload fails closed with a Login Disconnect, then the
        // connection is gone entirely.
        let mut bad = w4_velocity_payload(
            secret.as_bytes(),
            "203.0.113.10",
            [0xccu8; 16],
            "W4Tamperer",
            &[],
        );
        let last = bad.len() - 1;
        bad[last] ^= 0x80;
        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "W4Tamperer", [0x33u8; 16]);
        let mid = w4_expect_plugin_request(&mut cli, deadline);
        w4_send_plugin_response(&mut cli, mid, &bad);
        let (pid, _body) = w4_read_packet(&mut cli, deadline).expect("fail-closed disconnect");
        assert_eq!(pid, 0x00, "a tampered forward must disconnect");
        assert!(
            w4_read_packet(&mut cli, deadline).is_none(),
            "the connection must be closed after the disconnect"
        );
        drop(cli);
        let _ = server.join();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w4_encrypted_stream_roundtrips_protocol_packets_with_aes128_cfb8() {
        // `MEGU_ONLINE_MODE` steers every concurrent `handle` login — a
        // plain-text login racing this test is refused for missing encryption.
        let _guard = world_guard();
        let _env = W4Env::new().set("MEGU_ONLINE_MODE", "1");
        let deadline = w4_deadline();
        let secret = [0x5au8; 16];
        let key_der = vec![0x30, 0x82, 0x01, 0x0a];
        let auth = Arc::new(W4Auth {
            key_der: key_der.clone(),
            token: vec![0xde, 0xad, 0xbe, 0xef],
            profile: MojangJoinedProfile {
                uuid: [0x42u8; 16],
                name: "W4Verified".into(),
                properties: vec![ForwardedProperty {
                    name: "textures".into(),
                    value: "dmFs".into(),
                    signature: Some("c2ln".into()),
                }],
            },
            decrypt_calls: Mutex::new(Vec::new()),
            seen_hash: Mutex::new(None),
            seen_ip: Mutex::new(None),
        });
        set_online_auth_provider(Some(auth.clone()));

        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "W4Plain", [0x33u8; 16]);

        // Encryption Request: the provider's key and verify token go out plain.
        let body = w4_read_until(&mut cli, 0x01, deadline).expect("encryption request");
        let (server_id, req_key, req_token, should_auth) =
            decode_encryption_request(&body).expect("request decodes");
        assert_eq!(server_id, "");
        assert_eq!(req_key, key_der);
        assert_eq!(req_token, vec![0xde, 0xad, 0xbe, 0xef]);
        assert!(should_auth);

        // Encryption Response ("encrypted" is the identity map under the test
        // provider), then both ends switch to AES-128-CFB8.
        w4_send(&mut cli, 0x01, &encode_encryption_response(&secret, &req_token));
        cli.enable_encryption(&secret).unwrap();

        // Login Success arrives encrypted, carrying the session profile.
        let body = w4_read_until(&mut cli, 0x02, deadline).expect("login success");
        let mut b = &body[..];
        assert_eq!(&b[..16], &[0x42u8; 16], "profile uuid must be adopted");
        b = &b[16..];
        let n = usize::try_from(read_varint(&mut b).unwrap()).unwrap();
        assert_eq!(&b[..n], b"W4Verified", "profile name must be adopted");

        // Login Acknowledged + the configuration dance, all encrypted. The
        // server only advances if these serverbound frames decode.
        w4_send(&mut cli, 0x03, &[]);
        let mut ci = Vec::new();
        write_str(&mut ci, "en_us");
        ci.push(2);
        write_varint(&mut ci, 0);
        ci.push(1);
        ci.push(0x7f);
        write_varint(&mut ci, 1);
        ci.push(0);
        ci.push(1);
        w4_send(&mut cli, 0x00, &ci);
        let mut finished = false;
        while let Some((pid, _)) = w4_read_packet(&mut cli, deadline) {
            if pid == 0x0e {
                let mut kp = Vec::new();
                write_varint(&mut kp, 0);
                w4_send(&mut cli, 0x07, &kp);
            } else if pid == 0x03 {
                w4_send(&mut cli, 0x03, &[]);
                finished = true;
                break;
            }
        }
        assert!(finished, "finish configuration under encryption");

        // The first Play packet family — Join Game 0x2b — must decrypt too.
        assert!(
            w4_read_until(&mut cli, 0x2b, deadline).is_some(),
            "join game under AES-128-CFB8"
        );

        // The session check saw the vanilla server hash and the real peer IP.
        assert_eq!(
            *auth.seen_hash.lock().unwrap_or_else(|e| e.into_inner()),
            Some(mc_server_hash("", &secret, &key_der)),
            "hasJoined must be asked for the sha1 of id || secret || key"
        );
        assert_eq!(
            auth.seen_ip.lock().unwrap_or_else(|e| e.into_inner()).as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(auth.decrypt_calls.lock().unwrap_or_else(|e| e.into_inner()).len(), 2);
        drop(cli);
        let _ = server.join();

        // Fail closed: online mode enabled without an installed provider
        // refuses the login rather than silently running offline.
        set_online_auth_provider(None);
        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "W4NoAuth", [0x44u8; 16]);
        let (pid, _body) = w4_read_packet(&mut cli, deadline).expect("disconnect");
        assert_eq!(pid, 0x00, "no provider must fail closed");
        drop(cli);
        let _ = server.join();
    }

    #[test]
    fn w4_isolated_connection_catches_panic_without_poisoning_server() {
        // `clients()`, `mounts()`, `NEXT_EID` and the shared disconnect counter
        // (`server_reliability`'s test asserts `before + 1` on the same atomic)
        // are all process-global.
        let _guard = world_guard();
        // A registered, mounted client that a panicking handler would orphan.
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let vehicle = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.registry
                .register_vehicle(vehicle, VehicleKind::Boat, [0.0, 64.0, 0.0]);
            live.registry.register_rider(me.eid, [0.0, 64.0, 0.0]);
            live.registry.mount(vehicle, me.eid).unwrap();
        }
        assert_eq!(vehicle_of(me.eid), Some(vehicle));

        let before = ISOLATED_CONNECTION_DISCONNECTS.load(Ordering::SeqCst);
        let out: Option<u8> = run_isolated_connection(
            "w4-panic-test",
            || -> u8 { panic!("synthetic handler bug") },
            || forget_live_client(me.eid),
        );
        assert_eq!(out, None);
        assert_eq!(
            ISOLATED_CONNECTION_DISCONNECTS.load(Ordering::SeqCst),
            before + 1
        );
        assert!(
            clients().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|c| c.eid != me.eid),
            "the panicked client must be unregistered"
        );
        assert_eq!(vehicle_of(me.eid), None, "the ghost rider must dismount");

        // The process is not poisoned: a fresh loopback login still completes.
        let (mut cli, server) = w4_client();
        w4_login_start(&mut cli, "W4Survivor", [0x99u8; 16]);
        assert!(
            w4_read_until(&mut cli, 0x02, w4_deadline()).is_some(),
            "server still answers logins after an isolated panic"
        );
        drop(cli);
        let _ = server.join();
    }
}

// ---------------- Lane P5c: live-path wiring tests ----------------

