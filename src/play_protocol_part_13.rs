// SPDX-License-Identifier: LGPL-3.0-or-later

fn spawn_position_packet((x, y, z, yaw): (f64, f64, f64, f32)) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    write_pos(
        &mut payload,
        x.floor() as i32,
        y.floor() as i32,
        z.floor() as i32,
    );
    payload.extend_from_slice(&yaw.to_be_bytes());
    payload
}

#[cfg(feature = "neoforge-events")]
fn neoforge_event(
    source: &Client,
    event: java_compat::S1Event<String>,
) -> Result<Option<String>, String> {
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return Ok(None);
    };
    let mut outcome = runtime.event(event).inspect_err(|error| {
        eprintln!("[mod-compatibility] NeoForge S1 callback: {error}");
    })?;
    if outcome.canceled {
        return Err("canceled".into());
    }
    let chat = outcome.chat_message.take();
    let report = java_compat::apply_s1_outcome(outcome).inspect_err(|error| {
        eprintln!("[mod-compatibility] NeoForge S1 outcome: {error}");
    })?;
    deliver_neoforge_messages(Some(source), report.system_messages);
    Ok(chat)
}

#[cfg(feature = "neoforge-events")]
fn deliver_neoforge_messages(source: Option<&Client>, messages: Vec<(i32, String)>) {
    if !messages.is_empty() {
        let audience = client_snapshot();
        for (eid, text) in messages {
            let recipient = source.filter(|client| client.eid == eid).or_else(|| {
                audience
                    .iter()
                    .find(|client| client.eid == eid)
                    .map(Arc::as_ref)
            });
            if let Some(client) = recipient {
                let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat(&text));
            }
        }
    }
}

#[cfg(feature = "neoforge-events")]
fn neoforge_player_tick() {
    use landing_types::{S3Activation, S3TickRequest, S3_MAX_RECORDS};

    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return;
    };
    let requests: Vec<_> = client_snapshot()
        .into_iter()
        .filter_map(|client| {
            let (dim, x, y, z, ..) = client_dim_pos(&client);
            if ![x, y, z].into_iter().all(f64::is_finite) {
                return None;
            }
            let pos = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            check_modification_bounds(dim, pos).ok()?;
            Some(S3TickRequest {
                activation: S3Activation::EntityTick,
                // This activation uses protocol 767 entity type IDs as kinds.
                kind: PLAYER_ENTITY_TYPE as u16,
                dim: dim.index() as u8,
                id: client.eid,
                // EIDs are allocated for the connection lifetime.
                generation: u32::try_from(client.eid).ok()?,
                pos,
                state: block_at_dim(dim, pos.0, pos.1, pos.2),
            })
        })
        .collect();
    for chunk in requests.chunks(S3_MAX_RECORDS) {
        match runtime
            .player_ticks(chunk.to_vec())
            .and_then(java_compat::apply_s1_outcome)
        {
            Ok(report) => deliver_neoforge_messages(None, report.system_messages),
            Err(error) => eprintln!("[mod-compatibility] NeoForge player tick: {error}"),
        }
    }
}

#[cfg(feature = "neoforge-events")]
fn neoforge_resync_block(client: &Client, dim: DimId, (x, y, z): BlockPos) {
    let state = block_at_dim(dim, x, y, z);
    let visible = visible_block_update_state(dim, x, y, z, state);
    let mut body = Vec::new();
    write_pos(&mut body, x, y, z);
    write_varint(&mut body, i64::from(visible));
    let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x09, body);
}

#[cfg(feature = "neoforge-events")]
fn neoforge_place_allowed(
    client: &Client,
    (dim, x, y, z): DimBlockPos,
    replaced: u32,
    placed: u32,
    against: u32,
) -> bool {
    if java_compat::NEOFORGE.get().is_none() {
        return true;
    }
    if neoforge_event(
        client,
        java_compat::S1Event::BlockPlace {
            dim: dim.index() as u8,
            pos: (x, y, z),
            replaced,
            placed,
            against,
            player: (client.eid, client.name.clone()),
        },
    )
    .is_err()
    {
        neoforge_resync_block(client, dim, (x, y, z));
        return false;
    }
    true
}

#[cfg(feature = "neoforge-events")]
fn neoforge_right_click_block(
    client: &Client,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    state: u32,
    face: i32,
    hand: i32,
) -> bool {
    if java_compat::NEOFORGE.get().is_none() {
        return true;
    }
    if neoforge_event(
        client,
        java_compat::S1Event::RightClickBlock {
            dim: dim.index() as u8,
            pos: (x, y, z),
            state,
            face,
            hand,
            player: (client.eid, client.name.clone()),
        },
    )
    .is_err()
    {
        neoforge_resync_block(client, dim, (x, y, z));
        return false;
    }
    true
}

#[cfg(feature = "neoforge-events")]
fn neoforge_entity_join_level(dim: DimId, loaded_from_disk: bool) -> bool {
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return true;
    };
    match runtime.event(java_compat::S1Event::EntityJoinLevel {
        dim: dim.index() as u8,
        loaded_from_disk,
    }) {
        Ok(outcome) => !outcome.canceled,
        Err(_) => true,
    }
}

// 1.21.1 GameProtocols registers Custom Payload at 0x12 C2S and 0x19 S2C.
#[cfg(feature = "neoforge-events")]
fn neoforge_payload(client: &Client, mut body: &[u8]) {
    use landing_types::{CustomPayloadEnvelope, S4_MAX_CHANNEL, S4_MAX_PAYLOAD};
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return;
    };
    let Some(len) = read_protocol_i32(&mut body).and_then(|n| usize::try_from(n).ok()) else {
        return;
    };
    if len > S4_MAX_CHANNEL || len > body.len() || body.len() - len > S4_MAX_PAYLOAD {
        return;
    }
    let (channel, bytes) = body.split_at(len);
    let Ok(channel) = std::str::from_utf8(channel) else {
        return;
    };
    if channel.starts_with("minecraft:") {
        return;
    }
    let Ok(outbound) = runtime.payload(
        client.eid,
        client.name.clone(),
        CustomPayloadEnvelope {
            channel: channel.into(),
            bytes: bytes.to_vec(),
            target_eid: None,
        },
    ) else {
        return;
    };
    if outbound.is_empty() {
        return;
    }
    let audience = client_snapshot();
    for envelope in outbound {
        let mut packet = Vec::new();
        write_str(&mut packet, &envelope.channel);
        packet.extend_from_slice(&envelope.bytes);
        for recipient in &audience {
            if envelope.target_eid.is_none_or(|eid| eid == recipient.eid) {
                let _ = send_packet(&mut recipient.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x19, packet.clone());
            }
        }
    }
}

fn system_chat(text: &str) -> Vec<u8> {
    let mut p = chat_nbt(text);
    p.push(0);
    p
}
/// `{"translate":"<key>"}` as anonymousNbt compound — the components
/// `displayClientMessage(key, true)` puts on the `set_action_bar_text` wire.
fn translate_component_nbt(key: &str) -> Vec<u8> {
    let mut v = vec![10u8];
    v.push(8); // TAG_String
    nbt_str(&mut v, "translate");
    nbt_str(&mut v, key);
    v.push(0);
    v
}
// tellraw: build anonymousNbt compound from a flat json component
// (scalar fields only — nested arrays/components documented gap)
fn json_component_nbt(json: &str) -> Vec<u8> {
    let mut v = vec![10u8];
    for (k, is_bool) in [
        ("text", false),
        ("color", false),
        ("font", false),
        ("insertion", false),
        ("bold", true),
        ("italic", true),
        ("underlined", true),
        ("strikethrough", true),
        ("obfuscated", true),
    ] {
        if let Some(val) = jstr(json, k) {
            if is_bool {
                v.push(1);
                nbt_str(&mut v, k);
                v.push(if val == "true" { 1 } else { 0 });
            } else {
                v.push(8);
                nbt_str(&mut v, k);
                nbt_str(&mut v, val);
            }
        }
    }
    if v.len() == 1 {
        v.push(8);
        nbt_str(&mut v, "text");
        nbt_str(&mut v, json);
    }
    v.push(0);
    v
}
fn ack(seq: i64) -> Vec<u8> {
    let mut v = Vec::new();
    write_varint(&mut v, seq);
    v
}
const FACE_OFF: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

// Decode protocol-767 handshake without trusting unbounded client lengths.
fn handshake_parts(hs: &[u8]) -> Option<(i64, i64)> {
    let mut p = hs;
    let protocol = read_varint(&mut p)?;
    let address_len = usize::try_from(read_varint(&mut p)?).ok()?;
    if address_len > 255 || p.len() < address_len.checked_add(2)? {
        return None;
    }
    std::str::from_utf8(&p[..address_len]).ok()?;
    p = &p[address_len + 2..]; // address + two-byte port
    let next = read_varint(&mut p)?;
    matches!(next, 1 | 2).then_some((protocol, next))
}

// Protocol 767 includes a UUID in Login Start. In offline mode the server
// derives the UUID from the validated name, as Java nameUUIDFromBytes does.
fn login_identity(body: &[u8]) -> Option<(String, [u8; 16])> {
    let mut p = body;
    let name_len = usize::try_from(read_varint(&mut p)?).ok()?;
    if name_len > 16 || p.len() < name_len + 16 {
        return None;
    }
    let name = std::str::from_utf8(&p[..name_len]).ok()?;
    if !valid_player_name(name) {
        return None;
    }
    let material = format!("OfflinePlayer:{name}");
    let mut uuid = generation_math::md5(material.as_bytes());
    uuid[6] = (uuid[6] & 0x0f) | 0x30;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    Some((name.to_owned(), uuid))
}

/// Login-state Disconnect (0x00): the client shows `reason` on its disconnect screen.
/// `reason` must be a plain string without quotes or backslashes (all callers pass literals).
fn login_disconnect(s: &mut TcpStream, reason: &str) {
    let mut pl = Vec::new();
    write_str(&mut pl, &format!("{{\"text\":\"{reason}\"}}"));
    let _ = send_packet(s, 0, pl);
}
/// Play-state Disconnect (0x1d); same delivery as the other clientbound packets.
fn play_disconnect(s: &mut TcpStream, reason: &str) {
    let _ = send_packet(s, 0x1d, chat_nbt(reason));
}

/// Play-state Disconnect (0x1d) carrying a translation key instead of a literal
/// string, the shape vanilla's protocol-reason disconnects use so the client
/// renders them in its own language.
fn play_disconnect_key(s: &mut TcpStream, key: &str) {
    let _ = send_packet(s, 0x1d, translate_component_nbt(key));
}

fn disconnect_all_clients(reason: &str) {
    let connected = client_snapshot();
    for client in &connected {
        // Server shutdown is not an orderly client-initiated logout: chunks and
        // entity traffic already sitting in the queue are stale before the
        // reason frame can matter. Drop them so Disconnect is the only backlog
        // the writer has to flush inside the shutdown budget.
        client.clear_play_backlog();
        if let Ok(mut socket) = client.sock.try_lock() {
            play_disconnect(&mut socket, reason);
        }
    }
    // Close the writers without joining them. Joining can wait hundreds of
    // milliseconds (or the full socket write timeout) behind a chunk batch on a
    // slow or already-departed client; shutdown's persistence transaction must
    // not pay that network cost. The small Disconnect queue drains while the
    // final save runs, and process exit closes every socket immediately after.
    for client in connected {
        client.close_play_writer_detached();
    }
}

fn shutdown_and_join_writer(
    socket: &TcpStream,
    writer: Option<std::thread::JoinHandle<()>>,
    name: &str,
) {
    // `set_write_timeout` applies to the writer's cloned descriptor as well.
    // If the socket cannot accept the deadline, shutdown first so join still
    // cannot wait forever on a peer that stopped reading.
    if socket
        .set_write_timeout(Some(Duration::from_millis(100)))
        .is_err()
    {
        let _ = socket.shutdown(std::net::Shutdown::Both);
    }
    if let Some(writer) = writer {
        if writer.join().is_err() {
            eprintln!("[spine] {name} writer panicked");
        }
    }
    let _ = socket.shutdown(std::net::Shutdown::Both);
}
/// One line per refused connection, at most one per second so a flood cannot
/// turn the log itself into the denial of service.
fn log_refusal(ip: &str, why: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = START.get_or_init(Instant::now).elapsed().as_secs();
    if LAST.swap(now, Ordering::Relaxed) != now {
        eprintln!("[security] refused connection from {ip}: {why}");
    }
}

// The owning connection checks for deaths even when no play packets arrive.
// PvP invokes this on the victim as well, so drops happen at the death site.
fn death_drop_marks() -> &'static Mutex<HashSet<i32>> {
    static MARKS: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    MARKS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// `Entity.bn`'s water-touch flag (`aj`) plus the previous tick's position —
/// the delta is the server's `getDeltaMovement` equivalent and must track
/// every game mode, so it cannot ride `lastp` (survival-only). Map absence is
/// vanilla's `an` first-tick suppression: an entity that joins already wet
/// stays silent. `bo()` plays the splash only on the false→true edge.
/// [`MAX_WATER_TOUCH_ROWS`]: `forget_per_eid_state` drops the row when the
/// connection or entity dies; the ceiling in
/// [`evict_excess_synched_entity_rows`] is the defensive backstop for a
/// removal path that was missed, not the normal cleanup.
const MAX_WATER_TOUCH_ROWS: usize = 65_536;

type WaterTouchState = (bool, f64, f64, f64);

fn water_touch_states() -> &'static Mutex<EntityIntMap<WaterTouchState>> {
    static STATES: OnceLock<Mutex<EntityIntMap<WaterTouchState>>> = OnceLock::new();
    STATES.get_or_init(Mutex::default)
}

fn drop_player_items_on_death(player: &Client) {
    if *player.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0 {
        return;
    }
    if !death_drop_marks().lock().unwrap_or_else(|e| e.into_inner()).insert(player.eid) {
        return;
    }
    // vanilla LivingEntity.die → broadcastEntityEvent(entity, (byte) 3): the
    // death event goes to the victim and every observer that tracks them,
    // regardless of keepInventory or gamemode.
    let death_evt = entity_event_pkt(player.eid, 3);
    if let Ok(mut w) = player.sock.lock() {
        let _ = send_packet(&mut w, 0x1f, death_evt.clone());
        // Game Event (0x22) id 11 = IMMEDIATE_RESPAWN: 1.0 tells the client to
        // respawn without the death screen — vanilla's doImmediateRespawn.
        let mut ge = vec![11u8];
        ge.extend_from_slice(
            &((GR_DO_IMMEDIATE_RESPAWN.load(Ordering::Relaxed) != 0) as i32 as f32)
                .to_be_bytes(),
        );
        let _ = send_packet(&mut w, 0x22, ge);
    }
    broadcast_seen_ex_packet(player.eid, player.eid, 0x1f, &death_evt);
    // `LivingEntity.die` -> `playSound(getDeathSound())`: a player answers
    // `entity.player.death` at volume/pitch (1, 1) through their own PLAYERS
    // source. It fires before the keepInventory gate below because vanilla's
    // `die` plays the sound whether or not the inventory scatters.
    let (ddx, ddy, ddz, ..) = *player.pos.lock().unwrap_or_else(|e| e.into_inner());
    let ddim = *player.dim.lock().unwrap_or_else(|e| e.into_inner());
    play_world_sound(
        ddim,
        "entity.player.death",
        SOUND_SOURCE_PLAYERS,
        ddx,
        ddy,
        ddz,
        1.0,
        1.0,
    );
    // `enderPearlsVanishOnDeath`: the dying owner's in-flight pearls die with
    // them — before keepInventory decides the inventory's fate, exactly like
    // vanilla `LivingEntity.die`'s pearl cleanup.
    if gamerule_live_value("enderPearlsVanishOnDeath") != 0 {
        let gone: Vec<i32> = {
            let mut pq = pearls().lock().unwrap_or_else(|e| e.into_inner());
            let gone: Vec<i32> = pq
                .iter()
                .filter(|p| p.owner == player.eid)
                .map(|p| p.eid)
                .collect();
            pq.retain(|p| p.owner != player.eid);
            gone
        };
        for eid in gone {
            broadcast_seen_destroy(eid);
        }
    }
    if GR_KEEP_INVENTORY.load(Ordering::Relaxed) != 0
        || !matches!(*player.gm.lock().unwrap_or_else(|e| e.into_inner()), 0 | 2)
    {
        return;
    }
    close_live_menu(player, true, true);
    let (dx, dy, dz, ..) = *player.pos.lock().unwrap_or_else(|e| e.into_inner());
    // The inventory scatters where the player died, so the drop's dimension is
    // the death dimension: tagging it Overworld is how a Nether death used to
    // leave its gear standing at the same coordinates in the Overworld.
    let death_dim = *player.dim.lock().unwrap_or_else(|e| e.into_inner());
    let mut spill: Vec<Stack> = {
        let mut inventory = player.inv.lock().unwrap_or_else(|e| e.into_inner());
        let items = inventory.values().cloned().collect();
        inventory.clear();
        items
    };
    *player.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let cursor = std::mem::take(&mut *player.cursor.lock().unwrap_or_else(|e| e.into_inner()));
    if cursor.1 > 0 {
        spill.push(cursor);
    }
    for grid in [&player.craft, &player.craft9] {
        spill.extend(std::mem::take(&mut *grid.lock().unwrap_or_else(|e| e.into_inner())).into_values());
    }
    for (item, cnt, comps) in spill
        .into_iter()
        .filter(|stack| stack.1 > 0 && enchant_level(&stack.2, 40) == 0)
    {
        let d = Drop {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            x: dx,
            y: dy + 0.4,
            z: dz,
            item,
            cnt,
            comps,
            // Vanilla `Inventory.dropAll` calls `Player.drop(stack, true, false)`
            // which sets a 40-tick pickup delay (30 + PICKUP_DELAY_GT 10).
            age: -(server_ticks(30) as i32),
            target: None,
            thrower: None,
        }
        .world_scatter(death_dim);
        spawn_drop_in_dim(d, death_dim);
    }
    // `Player#dropExperience`: one award for the whole `getBaseExperienceReward`
    // (already capped at 100), so the ladder decides the entities and each one
    // carries the player whose death produced it.
    let experience = take_dropped_experience(player);
    if experience > 0 {
        xp_spawn_owned_dim(
            death_dim,
            dx,
            dy + 0.5,
            dz,
            experience.min(i64::from(i32::MAX)) as i32,
            player.uuid,
        );
    }
}

fn save_live_player_snapshot(
    player: &Arc<Client>,
    position: DimPosRot,
    inventory: &HashMap<i16, Stack>,
) {
    let mut snapshot = PlayerSave::capture(player, position, inventory);
    let mut saved = saved_players().lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(old), Some(current)) = (
        saved.get(&player.uuid).and_then(|save| save.respawn),
        snapshot.respawn,
    ) {
        if old.dim == current.dim
            && old.position == current.position
            && old.angle == current.angle
        {
            snapshot.respawn = Some(old);
        }
    }
    saved.insert(player.uuid, snapshot);
    // The snapshot joins the save payload through `saved_players`: a dirty
    // mark is owed or the next save pass would skip it. The periodic
    // autosave's liveness floor only counts clients still online, so the
    // disconnect flush in `disconnect_cleanup` relies on this bump.
    note_world_persist_dirty();
}

// ---------- W3 live protocol wiring ----------

/// Vanilla `white-list` / `enforce-whitelist` (exported as
/// `MEGU_WHITELIST_ENABLED`; the historical `MEGU_WHITELIST` spelling still
/// works and wins when both are set): the file layer's value for the run-time
/// whitelist switch. `server_config_boot` resolves it once, while the process
/// is still single-threaded and before any session can exist, and seeds the
/// switch `/whitelist on|off` owns from then on — so a `white-list=true` in a
/// dropped-in `server.properties` really gates `whitelist.json` at login, and a
/// live `off` is never undone by the file.
///
/// `None` when neither is set: Vanilla's `white-list` default is `false`. A set
/// but unreadable value reads as `None` too — `RuntimeOpsConfig`'s notes and the
/// `server.properties` diagnostics already reported it, so this is not a silent
/// fallback.
pub(crate) fn whitelist_switch_from_config() -> Option<bool> {
    let legacy = std::env::var("MEGU_WHITELIST").ok();
    let canonical = std::env::var("MEGU_WHITELIST_ENABLED").ok();
    legacy
        .as_deref()
        .and_then(ops_bool_str)
        .or_else(|| canonical.as_deref().and_then(ops_bool_str))
}

/// The live copies of the Vanilla ops/ban/whitelist files, loaded lazily from
/// `dir` (the server working directory) on the first login. `None` means "not
/// loaded yet". Each registry carries the file stamp it was read at, so
/// `refresh` can re-consult only the files `/op`, `/ban`, `/pardon`,
/// `/whitelist add|remove|reload` — or an operator's editor — actually
/// changed: new logins see the mutation immediately, no restart needed. The
/// player cap and the whitelist enforcement switch are not file state at all:
/// `live_max_players()` seeds the cap at load (the atomic only moves at
/// boot), and `whitelist.enabled` mirrors `live_whitelist_enforced()`
/// (`whitelist_switch_from_config()` seeds it from the `white-list` /
/// `enforce-whitelist` variables at boot, `/whitelist on|off` flips it
/// afterwards) because Vanilla keeps that flag in `server.properties`, not
/// in `whitelist.json`.
struct LiveAdmission {
    dir: std::path::PathBuf,
    ops: OpsRegistry,
    bans: BanRegistry,
    whitelist: WhitelistRegistry,
    max_players: usize,
    ops_stamp: Option<OpsFileStamp>,
    whitelist_stamp: Option<OpsFileStamp>,
    ban_players_stamp: Option<OpsFileStamp>,
    ban_ips_stamp: Option<OpsFileStamp>,
}

impl LiveAdmission {
    fn load(dir: &std::path::Path) -> Self {
        let mut admission = Self {
            dir: dir.to_path_buf(),
            ops: OpsRegistry::load(&dir.join(OPS_FILE)).unwrap_or_default(),
            bans: BanRegistry::load(dir).unwrap_or_default(),
            whitelist: WhitelistRegistry::load(&dir.join(WHITELIST_FILE)).unwrap_or_default(),
            max_players: live_max_players(),
            ops_stamp: ops_file_stamp(&dir.join(OPS_FILE)),
            whitelist_stamp: ops_file_stamp(&dir.join(WHITELIST_FILE)),
            ban_players_stamp: ops_file_stamp(&dir.join(BANNED_PLAYERS_FILE)),
            ban_ips_stamp: ops_file_stamp(&dir.join(BANNED_IPS_FILE)),
        };
        admission.whitelist.enabled = live_whitelist_enforced();
        admission
    }

    /// `PlayerList` file-reload semantics on every login admission: a file
    /// whose stamp moved wins over the in-memory copy, while an unchanged or
    /// unreadable file keeps the last good registry (a half-written or corrupt
    /// file never silently de-ops or unbans anyone). The enforcement switch
    /// re-reads the live knob every time so `/whitelist on|off` — which writes
    /// no file — also takes effect for the next login.
    fn refresh(&mut self) {
        let ops_path = self.dir.join(OPS_FILE);
        let stamp = ops_file_stamp(&ops_path);
        if stamp != self.ops_stamp {
            if let Ok(ops) = OpsRegistry::load(&ops_path) {
                self.ops = ops;
                self.ops_stamp = stamp;
            }
        }
        let whitelist_path = self.dir.join(WHITELIST_FILE);
        let stamp = ops_file_stamp(&whitelist_path);
        if stamp != self.whitelist_stamp {
            if let Ok(entries) = WhitelistRegistry::load(&whitelist_path) {
                self.whitelist = entries;
                self.whitelist_stamp = stamp;
            }
        }
        let players_path = self.dir.join(BANNED_PLAYERS_FILE);
        let ips_path = self.dir.join(BANNED_IPS_FILE);
        let (players_stamp, ips_stamp) =
            (ops_file_stamp(&players_path), ops_file_stamp(&ips_path));
        if players_stamp != self.ban_players_stamp || ips_stamp != self.ban_ips_stamp {
            if let Ok(bans) = BanRegistry::load(&self.dir) {
                self.bans = bans;
                self.ban_players_stamp = players_stamp;
                self.ban_ips_stamp = ips_stamp;
            }
        }
        self.whitelist.enabled = live_whitelist_enforced();
    }
}

fn live_admission() -> &'static Mutex<Option<LiveAdmission>> {
    static LIVE: OnceLock<Mutex<Option<LiveAdmission>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(None))
}

/// `login_disconnect` for computed reasons: a ban carries an operator-supplied
/// `reason` string, so the component is built through `json_text` rather than
/// raw interpolation (a `"` or newline in it must not corrupt the JSON).
fn login_disconnect_text(s: &mut TcpStream, reason: &str) {
    let mut pl = Vec::new();
    write_str(&mut pl, &format!("{{\"text\":{}}}", json_text(reason)));
    let _ = send_packet(s, 0, pl);
}

// ---------- W4 live protocol wiring ----------

/// The env-flag spelling the rest of the config surface already uses.
fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.as_str(), "1" | "true" | "on"))
        .unwrap_or(false)
}

/// Opt-in minimap policy (`MEGU_FAIR_PLAY` and `/megu policy`
/// `minimap_mode`, both default **off**). The Xaero fair-play control code
/// `§f§a§i§r§x§a§e§r§o` is only ever emitted when the operator armed the flag
/// or the live policy restricts the map — a client that did not ask for
/// enforcement must never see it. The two `allow` switches record what a
/// fair-play server still permits: they default off under fair-play, on
/// otherwise.
#[derive(Clone, Debug, PartialEq)]
struct MapFairPlayPolicy {
    fair_play: bool,
    allow_cave_map: bool,
    allow_entity_radar: bool,
    /// The `§`-coded Xaero control signal the join sends once, verbatim; an
    /// empty signal means the client stays on its own defaults.
    control: String,
}

fn map_fair_play_policy() -> MapFairPlayPolicy {
    let env_fair_play = env_flag("MEGU_FAIR_PLAY");
    let allow = |name: &str| {
        std::env::var_os(name)
            .map(|_| env_flag(name))
            .unwrap_or(!env_fair_play)
    };
    // POLICY-CMD joins the env knobs: `minimap_mode` `unrestricted` adds
    // nothing, `fair_play` gates each feature on the granular `allow_*`
    // switches and `disabled` is the full lock — the same resolution
    // `server.properties` and the integrated client spell.
    let live = live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let allow_cave_map = allow("MEGU_ALLOW_CAVE_MAP") && live.allow_cave_map;
    let allow_entity_radar =
        allow("MEGU_ALLOW_ENTITY_RADAR") && live.allow_mob_radar;
    let live_restricted = live.minimap_mode != "unrestricted";
    let control = if env_fair_play
        || live.minimap_mode == "disabled"
        || (live_restricted && !allow_cave_map && !allow_entity_radar)
    {
        // The env flag keeps its historical meaning — the full lock — and
        // `disabled` takes the same code: Xaero's protocol has no dedicated
        // disable signal, so the fair-play lock is the strongest there is.
        String::from("§f§a§i§r§x§a§e§r§o")
    } else if !live_restricted {
        String::new()
    } else {
        // `fair_play` with something still allowed: reset, then the
        // selective `§`-code for each feature the policy denies.
        let mut signal = String::from("§r§e§s§e§t§x§a§e§r§o");
        if !allow_cave_map {
            signal.push_str("§n§o§c§a§v§e§m§a§p§x§a§e§r§o");
        }
        if !allow_entity_radar {
            signal.push_str("§n§o§e§n§t§i§t§y§r§a§d§a§r§x§a§e§r§o");
        }
        signal
    };
    MapFairPlayPolicy {
        fair_play: env_fair_play || live_restricted,
        allow_cave_map,
        allow_entity_radar,
        control,
    }
}

/// The system-chat control codes a joining client needs, as encoded `0x6c`
/// payloads. Empty while no restriction applies: default (`unset`/`0` env and
/// `minimap_mode` `unrestricted`) emits zero codes, while an armed env flag,
/// `/megu policy set minimap_mode fair_play|disabled` or a denied `allow_*`
/// switch emits the resolved `§`-coded signal exactly once.
fn map_fair_play_join_chats(policy: &MapFairPlayPolicy) -> Vec<Vec<u8>> {
    if policy.control.is_empty() {
        return Vec::new();
    }
    vec![system_chat(&policy.control)]
}

/// Velocity "modern forwarding" gate (`MEGU_VELOCITY_FORWARDING=1`). When
/// on, the connecting peer must answer `velocity:player_info` with an
/// HMAC-SHA256-signed identity — a direct client, a dropped response or one
/// flipped byte all fail closed, because the forwarded name/UUID/IP is the
/// only trustworthy identity from that point on.
fn velocity_forwarding_enabled() -> bool {
    env_flag("MEGU_VELOCITY_FORWARDING")
}

/// `MEGU_ONLINE_MODE=1`: the Encryption Request/Response exchange plus the
/// session check. Kept `else if` behind forwarding — a Velocity proxy already
/// terminated the client's real authentication, and running both on one
/// connection would contradict that.
fn online_mode_enabled() -> bool {
    env_flag("MEGU_ONLINE_MODE")
}

/// The public-bind gate the startup listener applies after `check_bind`: a
/// non-loopback bind with `online-mode` off and no Velocity forwarding would
/// admit any claimed name as if it were verified — including an operator's —
/// so the listener refuses to start. Loopback and LAN play, online-mode and
/// forwarded deployments all pass; anything else needs the explicit
/// `MEGU_ALLOW_INSECURE_OFFLINE_PUBLIC=1` override.
fn offline_public_bind_check(
    bind: &str,
    online_mode: bool,
    velocity_forwarding: bool,
    allow_insecure_offline_public: bool,
) -> Result<(), String> {
    if connection_limits::is_loopback_bind(bind)
        || online_mode
        || velocity_forwarding
        || allow_insecure_offline_public
    {
        return Ok(());
    }
    Err(format!(
        "refusing to bind the game listener to non-loopback address {bind} with \
         online-mode off and no Velocity forwarding: offline mode trusts the \
         claimed player name for operator, whitelist and ban checks, so anyone \
         could log in as an operator. Set `online_mode = true` \
         (MEGU_ONLINE_MODE=1), enable Velocity forwarding \
         (MEGU_VELOCITY_FORWARDING=1 + MEGU_VELOCITY_SECRET), or set \
         MEGU_ALLOW_INSECURE_OFFLINE_PUBLIC=1 only on a network segment you \
         fully control."
    ))
}

/// S2C Login Plugin Request (`0x04`) on `velocity:player_info`, then the C2S
/// Plugin Response (`0x02`) verified through `verify_velocity_forwarding`.
/// The `data` of both plugin messages is the remaining frame bytes, not a
/// length-prefixed array.
fn velocity_login(
    s: &mut TcpStream,
    deadline: Instant,
    rate: &mut connection_limits::PacketRateLimit,
) -> Result<VelocityForwardedPlayer, String> {
    const FORWARDING_MESSAGE_ID: i64 = 0;
    let mut body = Vec::new();
    write_varint(&mut body, FORWARDING_MESSAGE_ID);
    write_str(&mut body, VELOCITY_FORWARDING_CHANNEL);
    // Velocity reads the max modern-forwarding version it may answer with.
    body.push(VELOCITY_FORWARDING_VERSION_MAX as u8);
    send_packet(s, 0x04, body).map_err(|e| format!("plugin request write failed: {e}"))?;
    let (id, resp) = read_preplay_frame(s, deadline, None, rate)
        .ok_or_else(|| "client left before the plugin response".to_string())?;
    if id != 0x02 {
        return Err(format!("expected plugin response 0x02, got packet {id:#04x}"));
    }
    let mut b = resp.as_slice();
    let mid = read_varint(&mut b).ok_or_else(|| "truncated plugin response".to_string())?;
    if mid != FORWARDING_MESSAGE_ID {
        return Err(format!("plugin response id {mid} does not match the request"));
    }
    let (ok, rest) = b
        .split_first()
        .ok_or_else(|| "truncated plugin response".to_string())?;
    if *ok != 1 {
        return Err("client refused the forwarding request".into());
    }
    if rest.is_empty() {
        return Err("plugin response carried no forwarding data".into());
    }
    let secret = std::env::var("MEGU_VELOCITY_SECRET")
        .map_err(|_| "MEGU_VELOCITY_SECRET is not configured".to_string())?;
    verify_velocity_forwarding(secret.as_bytes(), rest)
}

/// Vanilla online-mode login: Encryption Request (`0x01`), the client's
/// wrapped shared-secret/verify-token answer (`0x01`), the `hasJoined` session
/// check, then the transport switches to AES-128-CFB8 for every later byte.
/// With no installed provider this fails closed — the env flag alone is not a
/// keypair.
fn online_login(
    s: &mut TcpStream,
    name: &str,
    peer: &str,
    deadline: Instant,
    rate: &mut connection_limits::PacketRateLimit,
) -> Result<MojangJoinedProfile, String> {
    let auth = online_auth_provider()
        .ok_or_else(|| "online mode needs a keypair/session provider".to_string())?;
    let key_der = auth.public_key_der();
    let token = auth.verify_token();
    send_packet(
        s,
        LOGIN_ENCRYPTION_REQUEST_ID,
        encode_encryption_request("", &key_der, &token, true),
    )
    .map_err(|e| format!("encryption request write failed: {e}"))?;
    let (id, body) = read_preplay_frame(s, deadline, None, rate)
        .ok_or_else(|| "client left before the encryption response".to_string())?;
    if id != LOGIN_ENCRYPTION_RESPONSE_ID {
        return Err(format!("expected encryption response 0x01, got packet {id:#04x}"));
    }
    let (enc_secret, enc_token) = decode_encryption_response(&body)
        .ok_or_else(|| "malformed encryption response".to_string())?;
    let returned_token = auth
        .decrypt_login_field(&enc_token)
        .ok_or_else(|| "verify token did not decrypt".to_string())?;
    if !connection_limits::ct_eq(&returned_token, &token) {
        return Err("verify token mismatch".into());
    }
    let secret_vec = auth
        .decrypt_login_field(&enc_secret)
        .ok_or_else(|| "shared secret did not decrypt".to_string())?;
    let secret: [u8; 16] = secret_vec
        .try_into()
        .map_err(|_| "shared secret is not 16 bytes".to_string())?;
    let hash = mc_server_hash("", &secret, &key_der);
    let profile = auth.has_joined(name, &hash, Some(peer))?;
    // Every byte from here on travels under AES-128-CFB8; the play writer
    // (a `try_clone` further down) picks the same cipher up on its own fd.
    enable_conn_encryption(s, &secret);
    Ok(profile)
}

/// The `textures` property a Velocity forward or a Mojang session profile
/// carries, in `Client.skin`'s `(value, signature)` shape.
fn forwarded_skin(properties: &[ForwardedProperty]) -> Option<(String, String)> {
    properties
        .iter()
        .find(|p| p.name == "textures")
        .map(|p| (p.value.clone(), p.signature.clone().unwrap_or_default()))
}

// ---------- mob equipment (S2C 0x5b SetEquipment) ----------

/// Live mob equipment keyed by entity id, so `Mob` literals stay untouched:
/// `default_mob_equipment` decides the loadout the first time an entity's
/// spawn packets are built, and the entry dies with the mob.
fn mob_equipment() -> &'static Mutex<HashMap<i32, EntityEquipment>> {
    static EQUIPMENT: OnceLock<Mutex<HashMap<i32, EntityEquipment>>> = OnceLock::new();
    EQUIPMENT.get_or_init(Mutex::default)
}

/// The `ClientboundSetEquipmentPacket` body for an entity, or `None` when it
/// has nothing worn at all — vanilla requires at least one slot entry on the
/// wire, so a fully empty `EntityEquipment` is simply not announced.
fn entity_equipment_packet(eid: i32, eq: &EntityEquipment) -> Option<Vec<u8>> {
    (eq.slots.iter().any(|st| st.1 > 0) || live_wolf_body_armor(eid).is_some())
        .then(|| encode_set_equipment(eid, eq))
}

/// The 0x5b a fresh observer needs after a mob's spawn packets, or `None` when
/// `default_mob_equipment` leaves the mob bare-handed.
fn mob_equipment_packet(mob: &Mob) -> Option<Vec<u8>> {
    let spec = entity_spec_by_id(mob.etype)?;
    let eq = {
        let mut equipment = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
        equipment
            .entry(mob.eid)
            .or_insert_with(|| {
                default_mob_equipment(
                    spec.name,
                    DIFFICULTY.load(Ordering::Relaxed),
                    world_rng::next_u64(),
                )
            })
            .clone()
    };
    entity_equipment_packet(mob.eid, &eq)
}

/// The player's live `EntityEquipment` view of the menu inventory: the main
/// hand is the selected hotbar slot (36..=44), the off hand is menu slot 45,
/// and armor is menu slots 5..=8 in vanilla order head→feet.
fn player_equipment(me: &Client) -> EntityEquipment {
    let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let held = *me.held.lock().unwrap_or_else(|e| e.into_inner());
    let stack = |slot: i16| inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
    let mut eq = EntityEquipment::default();
    eq.set(EquipmentSlot::MainHand, stack(held_player_menu_slot(held)));
    eq.set(EquipmentSlot::OffHand, stack(45));
    eq.set(EquipmentSlot::Feet, stack(8));
    eq.set(EquipmentSlot::Legs, stack(7));
    eq.set(EquipmentSlot::Chest, stack(6));
    eq.set(EquipmentSlot::Head, stack(5));
    eq
}

/// The 0x5b a fresh observer needs after a player's spawn packet, or `None`
/// when the player holds and wears nothing.
fn player_equipment_packet(me: &Client) -> Option<Vec<u8>> {
    entity_equipment_packet(me.eid, &player_equipment(me))
}

/// A `ClientboundSetEquipmentPacket` body carrying exactly the slots that
/// changed between `before` and `after` — including now-empty stacks, which
/// is how trackers learn a piece came off. `None` when nothing changed, so a
/// fully cleared loadout still announces itself.
fn encode_set_equipment_changes(
    eid: i32,
    before: &EntityEquipment,
    after: &EntityEquipment,
) -> Option<Vec<u8>> {
    let changed: Vec<(u8, &Stack)> = after
        .slots
        .iter()
        .enumerate()
        .filter(|(i, st)| **st != before.slots[*i])
        .map(|(i, st)| (i as u8, st))
        .collect();
    if changed.is_empty() {
        return None;
    }
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(eid));
    for (i, (slot, st)) in changed.iter().enumerate() {
        p.push(slot | if i + 1 < changed.len() { 0x80 } else { 0 });
        p.extend_from_slice(&slot_wire(st));
    }
    Some(p)
}

// ---------- mounts / vehicles (S2C 0x5f, C2S 0x1e/0x1f/0x26) ----------

/// The live `MountRegistry` plus the last paddle flags each boat's driver sent
/// and the last `PlayerInput` each vehicle's driver sent. Keyed globally so
/// `Client`/`Mob` literals in other lanes stay untouched.
#[derive(Default)]
struct LiveMounts {
    registry: MountRegistry,
    paddling: HashMap<i32, PaddleBoatPacket>,
    steering: HashMap<i32, PlayerInputPacket>,
}

fn mounts() -> &'static Mutex<LiveMounts> {
    static MOUNTS: OnceLock<Mutex<LiveMounts>> = OnceLock::new();
    MOUNTS.get_or_init(Mutex::default)
}

/// `entity_types` that can carry a player (`AbstractBoat`, `AbstractMinecart`
/// and the vanilla rideable mobs).
fn vehicle_kind_of(etype: i64) -> Option<VehicleKind> {
    let name = entity_spec_by_id(etype)?.name;
    Some(match name.strip_prefix("minecraft:").unwrap_or(name) {
        "boat" => VehicleKind::Boat,
        "chest_boat" => VehicleKind::ChestBoat,
        "minecart" => VehicleKind::Minecart,
        "horse" => VehicleKind::Horse,
        // `SkeletonHorse`/`ZombieHorse.mobInteract` gate the whole arm on
        // `isTamed()` first (`cho.b`/`chs.b`); `try_mount_vehicle` enforces it.
        "skeleton_horse" | "zombie_horse" => VehicleKind::Horse,
        "donkey" => VehicleKind::Donkey,
        "mule" => VehicleKind::Mule,
        "pig" => VehicleKind::Pig,
        "strider" => VehicleKind::Strider,
        "camel" => VehicleKind::Camel,
        "llama" | "trader_llama" => VehicleKind::Llama,
        _ => return None,
    })
}

/// A right-click (`interact`/`interact_at`) on a free-seated vehicle starts the
/// ride: vanilla `Entity.startRiding` plus a SetPassengers to every tracker.
fn try_mount_vehicle(me: &Arc<Client>, target: i32, hand_slot: i16) -> bool {
    if me.is_spectator() {
        return false;
    }
    let Some(mob) = ({
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ms.iter().find(|m| m.eid == target).cloned()
    }) else {
        return false;
    };
    let Some(kind) = vehicle_kind_of(mob.etype) else {
        return false;
    };
    // `Pig.mobInteract` (`cfv.b(cmx,bqq)`:10-18) and `Strider.mobInteract`
    // (`ckq.b(cmx,bqq)`:10-18) open their mount arm with the guard
    // `!isFood(player.getItemInHand(hand)) && isSaddled() && !isVehicle() &&
    // !player.isSecondaryUseActive()`: a `#minecraft:<kind>_food` stack or an
    // unsaddled pig/strider never mounts.
    if matches!(kind, VehicleKind::Pig | VehicleKind::Strider) {
        if !is_mob_saddled(target) {
            return false;
        }
        let held = {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.get(&hand_slot).map(|st| st.0).unwrap_or(0)
        };
        if animal_food_tag(mob.etype).is_some_and(|tag| item_in_tag(held, &tag)) {
            return false;
        }
    }
    // `SkeletonHorse`/`ZombieHorse.mobInteract` (`cho.b`/`chs.b`):
    // `!isTamed() → InteractionResult.FAIL` before `AbstractHorse`'s mount —
    // an untamed skeleton or zombie horse refuses the ride outright (regular
    // horses mount untamed so `RunAroundLikeCrazyGoal` can tame them).
    if entity_spec_by_id(mob.etype)
        .is_some_and(|spec| matches!(spec.name, "minecraft:skeleton_horse" | "minecraft:zombie_horse"))
        && !live_equine_tamed(target)
    {
        return false;
    }
    let at = {
        let p = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        [p.0, p.1, p.2]
    };
    let (seat, prev_dismount) = {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry.register_vehicle(target, kind, at);
        let rider = {
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            [p.0, p.1, p.2]
        };
        live.registry.register_rider(me.eid, rider);
        // Vanilla `Entity.startRiding` calls `stopRiding()` before boarding a
        // different vehicle, emitting an empty `0x5f SetPassengers` for the
        // vacated mount alongside the new mount's passenger list.
        let prev = live.registry.vehicle_of.get(&me.eid).copied().filter(|&v| v != target);
        if prev.is_some() {
            let _ = live.registry.dismount(me.eid);
        }
        if live.registry.mount(target, me.eid).is_err() {
            if let Some(prev_v) = prev {
                let _ = live.registry.mount(prev_v, me.eid);
            }
            return false;
        }
        let seat = live.registry.passengers_of(target).len().saturating_sub(1);
        let prev_pkt = prev.map(|v| (v, live.registry.encode_set_passengers(v)));
        (seat, prev_pkt)
    };
    // `Entity.positionRider`: the passenger snaps to its attachment offset and
    // the carry is credited so anti-cheat does not flag the seat move.
    let off = kind.seat_offset(seat);
    {
        let mut p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        *p = (at[0] + off[0], at[1] + off[1], at[2] + off[2], p.3, p.4, p.5);
    }
    ac_note_carried_motion(me.eid, [off[0], off[1], off[2]]);
    let packet = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.encode_set_passengers(target);
    broadcast_seen_packet(target, 0x5f, &packet);
    if let Some((prev_v, prev_pkt)) = prev_dismount {
        broadcast_seen_packet(prev_v, 0x5f, &prev_pkt);
    }
    true
}

/// The environment facts `step_vehicle_move` prices a tick at, read where the
/// vehicle actually stands (fluid probes take the entity's own hitbox).
fn live_vehicle_env(dim: DimId, etype: i64, pos: [f64; 3], kind: VehicleKind) -> VehicleEnv {
    let (x, y, z) = (pos[0], pos[1], pos[2]);
    let on_ice = crate::block_registry::breg().is_some_and(|reg| {
        let below = block_at_dim(dim, x.floor() as i32, (y - 0.5).floor() as i32, z.floor() as i32);
        matches!(
            reg.name_of(below),
            "minecraft:ice"
                | "minecraft:packed_ice"
                | "minecraft:blue_ice"
                | "minecraft:frosted_ice"
        )
    });
    let on_rail = crate::block_registry::breg().is_some_and(|reg| {
        [y, y - 1.0].iter().any(|&level| {
            let state = block_at_dim(
                dim,
                x.floor() as i32,
                level.floor() as i32,
                z.floor() as i32,
            );
            is_rail_name(reg.name_of(state))
        })
    });
    VehicleEnv {
        on_water: mob_in_water(etype, x, y, z),
        on_ice,
        on_lava: mob_in_lava(etype, x, y, z),
        on_rail,
        // Vanilla DefaultAttributes rideable `generic.movement_speed`; per-kind
        // constants here since mob attributes are not instanced per entity yet.
        move_speed: match kind {
            VehicleKind::Horse => 0.225,
            VehicleKind::Pig => 0.25,
            VehicleKind::Camel => 0.09,
            VehicleKind::Donkey | VehicleKind::Mule | VehicleKind::Llama
            | VehicleKind::Strider => 0.175,
            _ => 0.0,
        },
    }
}

/// The controlling passenger's `MoveVehicle` applied to the world: vehicle
/// position plus yaw, every seated rider re-seated, the driver credited for
/// the carry and a `0x70` teleport to the vehicle's trackers.
fn step_live_vehicle(me: &Arc<Client>, pkt: &MoveVehiclePacket) {
    let Some(vehicle) = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.vehicle_of.get(&me.eid).copied()
    else {
        return;
    };
    let Some(mob) = ({
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ms.iter().find(|m| m.eid == vehicle).cloned()
    }) else {
        return;
    };
    let Some(kind) = vehicle_kind_of(mob.etype) else {
        return;
    };
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let from = {
        let p = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        [p.0, p.1, p.2]
    };
    let env = live_vehicle_env(dim, mob.etype, from, kind);
    let step = {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        // The registry's last word on the vehicle position is what the vanilla
        // anti-cheat distance check prices the step against.
        live.registry.register_rider(vehicle, from);
        live.registry.step_vehicle_move(vehicle, pkt, &env)
    };
    let Ok(step) = step else {
        // vanilla `handleMoveVehicle`: a rejected move snaps the client's
        // predicted vehicle back to the server's authoritative transform.
        let p = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x31,
            encode_play_move_vehicle((p.0, p.1, p.2), p.3, p.4).1,
        );
        return;
    };
    if client_permission_level(me) < 4
        && !can_vehicle_enter_claim(
            dim,
            from[0].floor() as i32,
            from[2].floor() as i32,
            step.pos[0].floor() as i32,
            step.pos[2].floor() as i32,
            Some(&uuid_text(&me.uuid)),
        )
    {
        let p = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x31,
            encode_play_move_vehicle((p.0, p.1, p.2), p.3, p.4).1,
        );
        return;
    }
    {
        let mut p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        p.0 = step.pos[0];
        p.1 = step.pos[1];
        p.2 = step.pos[2];
        p.3 = pkt.yaw;
        p.4 = pkt.pitch;
    }
    ac_note_carried_motion(
        me.eid,
        [step.carry_delta.0, step.carry_delta.1, step.carry_delta.2],
    );
    let seat = mounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry
        .passengers_of(vehicle)
        .iter()
        .position(|&e| e == me.eid);
    if let Some(seat) = seat {
        let off = kind.seat_offset(seat);
        let mut p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (yaw, pitch, ground) = (p.3, p.4, p.5);
        *p = (
            step.pos[0] + off[0],
            step.pos[1] + off[1],
            step.pos[2] + off[2],
            yaw,
            pitch,
            ground,
        );
    }
    let packet = entity_teleport(vehicle, step.pos[0], step.pos[1], step.pos[2], pkt.yaw, pkt.pitch, true);
    broadcast_seen_packet(vehicle, 0x70, &packet);
}

/// The vehicle a passenger eid is riding, per the live mount graph.
fn vehicle_of(eid: i32) -> Option<i32> {
    mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.vehicle_of.get(&eid).copied()
}

/// Pick a non-colliding dismount position near the vehicle, falling back to the
/// primary offset if every candidate intersects solid blocks.
fn safe_dismount_pos(dim: DimId, primary: [f64; 3], base: [f64; 3]) -> [f64; 3] {
    const HALF_W: f64 = 0.3;
    const HEIGHT: f64 = 1.8;
    let fits = |pos: [f64; 3]| -> bool {
        let min = [pos[0] - HALF_W, pos[1], pos[2] - HALF_W];
        let max = [pos[0] + HALF_W, pos[1] + HEIGHT, pos[2] + HALF_W];
        !aabb_collides_blocks_dim(dim, min, max)
    };
    let candidates = [
        primary,
        [base[0] + 0.7, base[1], base[2]],
        [base[0] - 0.7, base[1], base[2]],
        [base[0], base[1], base[2] + 0.7],
        [base[0], base[1], base[2] - 0.7],
        [base[0], base[1] + 1.0, base[2]],
    ];
    candidates.into_iter().find(|&c| fits(c)).unwrap_or(primary)
}

/// Dismount a riding player, re-seat them at a non-colliding offset near the
/// vehicle, and tell the vehicle's trackers.
fn player_dismount(me: &Arc<Client>, reposition: bool) {
    let Some(vehicle) = vehicle_of(me.eid) else {
        return;
    };
    let (base, at) = {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        let base = live.registry.positions.get(&vehicle).copied();
        let at = live.registry.dismount(me.eid);
        (base, at)
    };
    let Some(at) = at else { return };
    if reposition {
        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let safe = safe_dismount_pos(dim, at, base.unwrap_or(at));
        let (yaw, pitch) = {
            let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
            (p.3, p.4)
        };
        let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
        teleport_in_dimension(me, &mut sock, (safe[0], safe[1], safe[2], yaw, pitch));
    } else {
        let mut p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (yaw, pitch, ground) = (p.3, p.4, p.5);
        *p = (at[0], at[1], at[2], yaw, pitch, ground);
    }
    let packet = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.encode_set_passengers(vehicle);
    broadcast_seen_packet(vehicle, 0x5f, &packet);
}

/// Entity teardown for the mount graph (`Entity.remove`/`die` plus player
/// disconnect): a dead vehicle frees its riders and a dead rider leaves its
/// seat; every vehicle whose seats changed sends a fresh SetPassengers.
fn live_mount_forget(eid: i32) {
    let mut freed: Vec<(i32, [f64; 3])> = Vec::new();
    let mut updated: Vec<i32> = Vec::new();
    let vehicle_base = {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        let base = live.registry.positions.get(&eid).copied();
        let seats = live.registry.passengers_of(eid).to_vec();
        if !seats.is_empty() {
            for passenger in seats {
                if let Some(at) = live.registry.dismount(passenger) {
                    freed.push((passenger, at));
                }
            }
            updated.push(eid);
        }
        if let Some(vehicle) = live.registry.vehicle_of.get(&eid).copied() {
            if live.registry.dismount(eid).is_some() {
                updated.push(vehicle);
            }
        }
        live.paddling.remove(&eid);
        live.steering.remove(&eid);
        base
    };
    for (passenger, at) in freed {
        let client = {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.eid == passenger)
                .cloned()
        };
        if let Some(client) = client {
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            let safe = safe_dismount_pos(dim, at, vehicle_base.unwrap_or(at));
            let (yaw, pitch) = {
                let p = client.pos.lock().unwrap_or_else(|e| e.into_inner());
                (p.3, p.4)
            };
            let mut sock = client.sock.lock().unwrap_or_else(|e| e.into_inner());
            teleport_in_dimension(&client, &mut sock, (safe[0], safe[1], safe[2], yaw, pitch));
        }
    }
    updated.sort_unstable();
    updated.dedup();
    for vehicle in updated {
        let packet = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.encode_set_passengers(vehicle);
    broadcast_seen_packet(vehicle, 0x5f, &packet);
    }
}

// ---------- P7a / #132: live signed chat ----------

/// The `minecraft:chat` entry of the `chat_type` registry — index 0 in the
/// vanilla ordering the config-phase registry sync replays.
fn live_chat_type_index() -> i32 {
    0
}

/// Vanilla's signed-chat chain index: a server-global counter stamped on
/// every `0x39` Player Chat the relay forwards.
fn next_chat_message_index() -> i32 {
    static INDEX: AtomicI32 = AtomicI32::new(0);
    INDEX.fetch_add(1, Ordering::Relaxed)
}

/// The enforce-secure-profile admission check for one decoded envelope.
fn live_chat_validate(
    me: &Arc<Client>,
    env: &ChatMessageEnvelope,
) -> Result<ChatVerdict, ChatRejectReason> {
    let policy = chat_signature_policy();
    let is_op = live_admission()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|admission| {
            admission.ops.is_op_authenticated(
                &uuid_text(&me.uuid),
                &me.name,
                authenticated_player(me.eid),
            )
        });
    validate_chat_envelope_as(env, &policy, online_mode_enabled(), is_op)
}

/// `PlayerList.broadcastChatMessage`'s per-recipient gate: a player whose chat
/// visibility is `HIDDEN` never receives another player's chat, which is what
/// `ServerPlayer.acceptsChatMessages()` (`gH()`) answers for the player-chat
/// lane. `broadcast_packet` fans out unconditionally, so player chat goes
/// through here instead of it.
fn broadcast_player_chat(me_eid: i32, id: i64, packet: &[u8]) {
    let audience = client_snapshot();
    let mut shared = None;
    fanout_packet_in(
        &audience,
        |c| c.eid != me_eid && accepts_chat_delivery(c, ChatDelivery::PlayerChat),
        id,
        packet,
        &mut shared,
    );
}

/// Relay one admitted envelope: `0x39` Player Chat forwards the signature
/// end-to-end; an unsigned line goes out per-recipient — `0x39` Player Chat
/// (null signature, the message as unsigned display content) to clients that
/// established a chat session via C2S `chat_session_update`, and `0x6c`
/// System Chat carrying the decorated `<sender> message` line to clients
/// with no session, matching how vanilla relays unsigned chat to
/// session-capable clients while session-less clients still see the text.
fn live_chat_relay(me: &Arc<Client>, env: &ChatMessageEnvelope, m: &str, verdict: ChatVerdict) {
    match verdict {
        ChatVerdict::Signed => {
            let frame = encode_player_chat_0x39(
                env,
                next_chat_message_index(),
                None,
                live_chat_type_index(),
                &me.name,
            );
            // The encoder emits `id + body`; `send_packet` wants them split.
            let mut body = frame.as_slice();
            let _ = read_varint(&mut body);
            let payload = body.to_vec();
            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x39, payload.clone());
            broadcast_player_chat(me.eid, 0x39, &payload);
        }
        ChatVerdict::Disguised => {
            // `S2C_DISGUISED_CHAT_767` (`0x1e`): the unsigned relay — plain
            // content, the chat-type index and the sender's display name. It
            // carries no signature state, so every recipient takes the same
            // frame regardless of chat-session enrollment (vanilla uses it
            // for the /me /say /msg surfaces).
            let disguised_frame =
                encode_disguised_chat_0x1e(&chat_nbt(m), live_chat_type_index(), &me.name);
            let mut disguised_body = disguised_frame.as_slice();
            let _ = read_varint(&mut disguised_body);
            let disguised_payload = disguised_body.to_vec();
            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x1e, disguised_payload.clone());
            broadcast_packet(me.eid, 0x1e, &disguised_payload);
        }
    }
}

/// The live `0x06` chat pipeline: parse the protocol-767 signed envelope,
/// run the admission gate (`validate_chat_envelope_as` against the
/// enforce-secure-profile policy), and relay per the verdict. `Err(text)` is
/// the exact line the connection handler disconnects the sender with.
fn live_chat_message(
    me: &Arc<Client>,
    body: &[u8],
    chat_throttle: &mut connection_limits::ChatThrottle,
) -> Result<(), &'static str> {
    let env = decode_serverbound_chat_0x06(me.uuid, body)
        .map_err(|reason| reason.disconnect_text())?;
    let m = env.message.clone();
    // vanilla: over-long or illegal text disconnects, and so does spam
    if !connection_limits::chat_text_valid(&m) {
        return Err("Illegal characters in chat");
    }
    // Vanilla `ServerGamePacketListenerImpl.detectRateSpam()`: operators are
    // exempt from the spam disconnect.
    if !chat_throttle.allow(Instant::now()) && client_permission_level(me) == 0 {
        return Err("Kicked for spamming!");
    }
    #[cfg(feature = "neoforge-events")]
    let m = if java_compat::NEOFORGE.get().is_some() {
        match neoforge_event(me, java_compat::S1Event::ServerChat {
            player: (me.eid, me.name.clone()),
            raw_text: m.clone(),
        }) {
            Ok(rewritten) => rewritten.unwrap_or(m),
            Err(_) => {
                // The event consumed the envelope but dropped the relay: the
                // signed message already entered clients' signature chains on
                // earlier ticks, so retract it with `delete_chat`.
                if let Some(signature) = &env.signature {
                    broadcast_play_delete_chat(PlayChatDeletion::Signature(signature));
                }
                return Ok(());
            }
        }
    } else {
        m
    };
    if live_mod_dispatch_server_chat(me.eid, &m) {
        if let Some(signature) = &env.signature {
            broadcast_play_delete_chat(PlayChatDeletion::Signature(signature));
        }
        return Ok(());
    }
    let verdict = live_chat_validate(me, &env).map_err(|reason| reason.disconnect_text())?;
    live_chat_relay(me, &env, &m, verdict);
    Ok(())
}

// ---------- recipe book / statistics (0x77/0x41/0x28/0x29/0x22/0x04/0x6d) ----------

/// Per-player recipe books keyed by player uuid — `Client` literals stay
/// untouched across lanes.
fn recipe_books() -> &'static Mutex<HashMap<[u8; 16], PlayerRecipeBook>> {
    static BOOKS: OnceLock<Mutex<HashMap<[u8; 16], PlayerRecipeBook>>> = OnceLock::new();
    BOOKS.get_or_init(Mutex::default)
}

/// Per-player `StatsCounter` (S2C 0x04 AwardStats source).
fn player_stats() -> &'static Mutex<HashMap<[u8; 16], PlayerStats>> {
    static STATS: OnceLock<Mutex<HashMap<[u8; 16], PlayerStats>>> = OnceLock::new();
    STATS.get_or_init(Mutex::default)
}

/// `StatsCounter.increment` for a live client.
fn stat_increment(me: &Client, category: StatCategory, stat_id: i32, delta: i32) {
    player_stats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(me.uuid)
        .or_default()
        .increment(category, stat_id, delta);
}

/// `Player.awardStat(Stats.CUSTOM.get(name))` — delegates to the single
/// `minecraft:custom_stat` owner in `src/recipes_and_stats.rs`.
fn custom_stat_inc(c: &Client, name: &str, delta: i32) {
    stat_increment_custom(c, name, delta);
}

/// The movement pose `ServerPlayer.checkMovementStatistics` selects one
/// statistic arm from, in its own precedence order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MovePose {
    Swimming,
    EyeInWater,
    InWater,
    OnClimbable,
    OnGround,
    FallFlying,
    Airborne,
}

/// `ServerPlayer.checkMovementStatistics`: the arm for this tick's delta, as
/// `(custom statistic name, whole centimetres)` pairs.
///
/// The names are vanilla's constant statistic identities; the numeric ids come
/// from [`custom_stat_id`]. The distance arms are `round(sqrt(...) * 100)` —
/// three-dimensional for swimming / eye-in-water / elytra, horizontal for the
/// water-walking, on-ground and airborne arms — and the climb arm charges only
/// upward motion.
fn movement_stat_arms(
    pose: MovePose,
    sprinting: bool,
    sneaking: bool,
    [dx, dy, dz]: [f64; 3],
) -> Vec<(&'static str, i32)> {
    if dx == 0.0 && dy == 0.0 && dz == 0.0 {
        return Vec::new();
    }
    let cm3 = ((dx * dx + dy * dy + dz * dz).sqrt() * 100.0).round() as i32;
    let cm2 = ((dx * dx + dz * dz).sqrt() * 100.0).round() as i32;
    let mut arms = Vec::new();
    match pose {
        MovePose::Swimming => {
            if cm3 > 0 {
                arms.push(("minecraft:swim_one_cm", cm3));
            }
        }
        MovePose::EyeInWater => {
            if cm3 > 0 {
                arms.push(("minecraft:walk_under_water_one_cm", cm3));
            }
        }
        MovePose::InWater => {
            if cm2 > 0 {
                arms.push(("minecraft:walk_on_water_one_cm", cm2));
            }
        }
        MovePose::OnClimbable => {
            if dy > 0.0 {
                let cm = (dy * 100.0).round() as i32;
                if cm > 0 {
                    arms.push(("minecraft:climb_one_cm", cm));
                }
            }
        }
        MovePose::OnGround => {
            if cm2 > 0 {
                // Vanilla charges the sprint arm first, then the crouch arm
                // (`isCrouching`), then plain walking.
                arms.push((
                    if sprinting {
                        "minecraft:sprint_one_cm"
                    } else if sneaking {
                        "minecraft:crouch_one_cm"
                    } else {
                        "minecraft:walk_one_cm"
                    },
                    cm2,
                ));
            }
        }
        MovePose::FallFlying => {
            if cm3 > 0 {
                arms.push(("minecraft:aviate_one_cm", cm3));
            }
        }
        MovePose::Airborne => {
            if cm2 > 0 {
                arms.push(("minecraft:fly_one_cm", cm2));
            }
        }
    }
    arms
}

/// Last sample [`player_movement_statistics`] took per player eid:
/// `(x, y, z, on_ground)`. The `on_ground` edge is the client's own reported
/// flag, so a jump and a landing are real transitions rather than inferred
/// from the vertical delta.
type PlayerMoveSampleMap = HashMap<i32, (f64, f64, f64, bool)>;

fn player_move_samples() -> &'static Mutex<PlayerMoveSampleMap> {
    static SAMPLES: OnceLock<Mutex<PlayerMoveSampleMap>> = OnceLock::new();
    SAMPLES.get_or_init(Mutex::default)
}

/// Ceiling on the per-player movement-sample rows. A row is one `(f64, f64,
/// f64, bool)` per online player; the table is cleared rather than grown when an
/// eid that is not already in it would push past the ceiling, so a session that
/// leaves rows behind cannot grow the map without bound.
const MAX_PLAYER_MOVE_SAMPLES: usize = 4096;

/// One tick of `ServerPlayer.checkMovementStatistics` plus the movement
/// `GameEvent`s it shares its pose with, for a live player.
///
/// Vanilla awards the pose arm's statistic and emits the vibration from the
/// same pass; `Entity.isSteppingCarefully` (crouching) dampens `STEP` and
/// `HIT_GROUND`, so a sneaking player charges no vibration for either while
/// the statistic still counts. `SWIM` has no dampening.
///
/// Debt (recorded): the same pass also feeds `causeFoodExhaustion` through
/// `player_movement_exhaustion` in `combat_and_health.rs`, which owns the pose
/// selection but is outside this lane's writable set. The pose is therefore
/// derived here from the same primitives instead of being handed over, and the
/// two belong in one owner once that file is free. The `on_ground` edges come
/// from the client's own reported flag (`player_move_samples`), not from the
/// vertical delta, so a jump and a landing are real transitions.
fn player_movement_statistics(c: &Client, dim: DimId) {
    let (x, y, z, _, _, on_ground) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (px, py, pz, was_on_ground) = {
        let mut samples = player_move_samples()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if samples.len() >= MAX_PLAYER_MOVE_SAMPLES && !samples.contains_key(&c.eid) {
            samples.clear();
        }
        let slot = samples.entry(c.eid).or_insert((x, y, z, on_ground));
        let previous = *slot;
        *slot = (x, y, z, on_ground);
        previous
    };
    let (dx, dy, dz) = (x - px, y - py, z - pz);
    let sneaking = *c.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let sprinting = *c.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    let fall_fly = *c.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let aabb = player_bounding_box(x, y, z, sneaking, fall_fly);
    let in_water = aabb_in_water_dim(dim, aabb);
    let eye_in_water = eye_in_fluid_with(
        x,
        y,
        z,
        player_eye_height_for_state(sneaking, fall_fly, client_abilities_flying_bit(c.eid)),
        EntityFluidKind::Water,
        &|bx, by, bz| block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0),
    );
    let pose = if sprinting && in_water {
        MovePose::Swimming
    } else if eye_in_water {
        MovePose::EyeInWater
    } else if in_water {
        MovePose::InWater
    } else if player_on_climbable_dim(c, x, y, z) {
        MovePose::OnClimbable
    } else if on_ground {
        MovePose::OnGround
    } else if fall_fly {
        MovePose::FallFlying
    } else {
        MovePose::Airborne
    };
    for (name, cm) in movement_stat_arms(pose, sprinting, sneaking, [dx, dy, dz]) {
        custom_stat_inc(c, name, cm);
    }
    // `ServerPlayer.jumpFromGround` -> `awardStat(Stats.JUMP)`.
    if was_on_ground && !on_ground && dy > 0.0 {
        custom_stat_inc(c, "minecraft:jump", 1);
    }
    let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    if pose == MovePose::Swimming && !sneaking {
        emit_game_event(dim, "swim", bx, by, bz);
    }
    if on_ground && !sneaking && (dx != 0.0 || dz != 0.0) {
        emit_game_event(dim, "step", bx, by, bz);
    }
    if !was_on_ground && on_ground && !sneaking {
        emit_game_event(dim, "hit_ground", bx, by, bz);
    }
}

/// The recipe ids the book reports as unlocked at join plus the unlocks the
/// runtime grants — the 0x41 INIT `recipes` list source.
fn player_recipe_book(uuid: [u8; 16]) -> PlayerRecipeBook {
    recipe_books()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(uuid)
        .or_default()
        .clone()
}

// ---------- 0x77 UpdateRecipes: data-driven recipe sync ----------
//
// Vanilla's `PlayerList.placeNewPlayer` sends `ClientboundUpdateRecipesPacket`
// with every recipe the `RecipeManager` loaded, keyed by ResourceLocation. The
// typed registry keeps gameplay facts but not every file's id (stonecutting
// and smithing store `Vec`s, crafting shaped/shapeless live in the lossy
// `JsonRecipe`), so the wire entries are encoded straight from the same recipe
// files `reload_datapacks` feeds `read_entry`, in the same load order — the
// vanilla JAR base pack first when `datapacks/vanilla` is absent, then the
// enabled packs in `datapack_order` rank. A later file's id replaces an
// earlier one, matching `RecipeManager`'s map.

/// `crafting_special_*` serializer ids in vanilla 1.21.1
/// `minecraft:recipe_serializer` registry order — the payload's serializer
/// field for every `czn` SimpleCraftingRecipeSerializer type
/// (`crafting_decorated_pot`, id 22, shares the lone-category shape and is
/// matched by name).
const RBS_SPECIAL_SERIALIZERS: &[&str] = &[
    "crafting_special_armordye",        // 2
    "crafting_special_bookcloning",     // 3
    "crafting_special_mapcloning",      // 4
    "crafting_special_mapextending",    // 5
    "crafting_special_firework_rocket", // 6
    "crafting_special_firework_star",   // 7
    "crafting_special_firework_star_fade", // 8
    "crafting_special_tippedarrow",     // 9
    "crafting_special_bannerduplicate", // 10
    "crafting_special_shielddecoration",// 11
    "crafting_special_shulkerboxcoloring", // 12
    "crafting_special_suspiciousstew",  // 13
    "crafting_special_repairitem",      // 14
];

/// `cyo` CraftingBookCategory ordinal for a recipe JSON `category` string;
/// `misc` (3) is the codec default and the fail-safe for unknown spellings.
fn rbs_crafting_category(json: &J) -> i32 {
    match json.get("category").map_or("", J::str) {
        "building" => 0,
        "redstone" => 1,
        "equipment" => 2,
        _ => 3,
    }
}

/// `cyn` CookingBookCategory ordinal: 0 food, 1 blocks, 2 misc — the only
/// three values the 1.21.1 enum carries.
fn rbs_cooking_category(json: &J) -> i32 {
    match json.get("category").map_or("", J::str) {
        "food" => 0,
        "blocks" => 1,
        _ => 2,
    }
}

/// One stack alternative inside an `Ingredient`: a bare `"ns:id"` or
/// `{"item": ...}` resolves to a single stack, `{"tag": ...}`/`"#tag"` expands
/// to every member stack the loaded `item` tags know. Unresolvable specs
/// contribute nothing — a slot that ends up empty fails the recipe closed,
/// the same verdict the datapack loader reaches.
fn rbs_item_stack(spec: &str, out: &mut RbsIngredient) {
    if let Some(item) = name_to_item(dp_bare_id(spec.trim())) {
        out.push(RbsSlot::simple(item as i32, 1));
    }
}

fn rbs_tag_stacks(tag: &str, out: &mut RbsIngredient) {
    for name in datapack_tag_members("item", &dp_norm_id(tag)) {
        if let Some(item) = name_to_item(&name) {
            out.push(RbsSlot::simple(item as i32, 1));
        }
    }
}

fn rbs_ingredient_spec_into(j: &J, out: &mut RbsIngredient) {
    match j {
        J::Arr(alternatives) => {
            for alt in alternatives {
                rbs_ingredient_spec_into(alt, out);
            }
        }
        J::Str(s) => {
            let s = s.trim();
            if let Some(tag) = s.strip_prefix('#') {
                rbs_tag_stacks(tag, out);
            } else if !s.is_empty() {
                rbs_item_stack(s, out);
            }
        }
        J::Obj(_) => {
            if let Some(tag) = j.get("tag") {
                let tag = tag.str().trim_start_matches('#');
                if !tag.is_empty() {
                    rbs_tag_stacks(tag, out);
                }
            } else {
                let item = j.get("item").map_or("", J::str);
                if !item.is_empty() {
                    rbs_item_stack(item, out);
                }
            }
        }
        _ => {}
    }
}

/// One JSON `Ingredient` (single spec or array of alternatives) → the wire's
/// stack list.
fn rbs_json_ingredient(j: &J) -> RbsIngredient {
    let mut out = Vec::new();
    rbs_ingredient_spec_into(j, &mut out);
    out
}

fn rbs_write_json_ingredient(out: &mut Vec<u8>, j: &J) {
    let ingredient = rbs_json_ingredient(j);
    rbs_write_ingredient(out, &ingredient);
}

/// `result` → the required result stack: `{"id"|"item", "count"}` or a bare
/// `"ns:id"` with an optional top-level `count`. `None` drops the recipe —
/// vanilla refuses the same files.
fn rbs_result_slot(json: &J) -> Option<RbsSlot> {
    let result = json.get("result")?;
    let (name, count) = match result {
        J::Str(s) => (s.trim().to_owned(), dpj_i32(json, "count")),
        J::Obj(_) => {
            let name = result
                .get("id")
                .or_else(|| result.get("item"))
                .map_or("", J::str);
            (
                name.to_owned(),
                dpj_i32(result, "count").max(dpj_i32(json, "count")),
            )
        }
        _ => return None,
    };
    let item = name_to_item(dp_bare_id(&name))?;
    Some(RbsSlot::simple(item as i32, count.clamp(1, 99)))
}

fn rbs_write_result(out: &mut Vec<u8>, json: &J) -> Option<()> {
    let slot = rbs_result_slot(json)?;
    rbs_write_slot(out, &slot);
    Some(())
}

/// `crafting_shaped` payload: group, category, width, height, `width*height`
/// row-major ingredients, result, `show_notification`. A pattern cell whose
/// char has no `key` entry drops the recipe — vanilla's codec fails the same
/// file.
fn rbs_write_shaped(json: &J, out: &mut Vec<u8>) -> Option<()> {
    write_str(out, &dpj_str(json, "group"));
    write_varint(out, i64::from(rbs_crafting_category(json)));
    // `pattern` is a list of row strings; the codec also takes one bare
    // string as a single row.
    let raw_rows: Vec<&str> = match json.get("pattern") {
        Some(J::Str(row)) => vec![row.as_str()],
        Some(J::Arr(list))
            if !list.is_empty() && list.iter().all(|row| matches!(row, J::Str(_))) =>
        {
            list.iter().map(J::str).collect()
        }
        _ => return None,
    };
    let raw_width = raw_rows.iter().map(|row| row.chars().count()).max()?;
    if raw_width == 0 || raw_width > 8 || raw_rows.len() > 8 {
        return None;
    }
    // Vanilla `ShapedRecipePattern.shrink`: strip leading/trailing all-space
    // rows and columns before encoding width, height, and row-major ingredients
    // (e.g. `minecraft:mace` `[" I ", " B "]` -> 1x2, `minecraft:spyglass`
    // `[" # ", " X ", " X "]` -> 1x3).
    let row_chars: Vec<Vec<char>> = raw_rows.iter().map(|row| row.chars().collect()).collect();
    let mut min_col = usize::MAX;
    let mut max_col = 0usize;
    let mut first_row = None;
    let mut last_row = 0usize;
    for (r_idx, cells) in row_chars.iter().enumerate() {
        let first_non_space = cells.iter().position(|&c| c != ' ');
        if let Some(first_c) = first_non_space {
            let last_c = cells.iter().rposition(|&c| c != ' ').unwrap_or(first_c);
            min_col = min_col.min(first_c);
            max_col = max_col.max(last_c);
            if first_row.is_none() {
                first_row = Some(r_idx);
            }
            last_row = r_idx;
        }
    }
    let first_row = first_row?;
    let width = max_col - min_col + 1;
    let height = last_row - first_row + 1;
    write_varint(out, width as i64);
    write_varint(out, height as i64);
    let mut keys: HashMap<char, &J> = HashMap::new();
    if let Some(J::Obj(pairs)) = json.get("key") {
        for (k, v) in pairs {
            let mut chars = k.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                keys.insert(c, v);
            }
        }
    }
    for cells in &row_chars[first_row..=last_row] {
        for x in min_col..=max_col {
            let ch = cells.get(x).copied().unwrap_or(' ');
            if ch == ' ' {
                write_varint(out, 0);
                continue;
            }
            rbs_write_json_ingredient(out, keys.get(&ch)?);
        }
    }
    rbs_write_result(out, json)?;
    out.push(crate::json::jbool(json, "show_notification", true) as u8);
    Some(())
}

/// `crafting_shapeless` payload: group, category, ingredient list, result —
/// no notification byte (the 1.21.1 codec does not carry one here).
fn rbs_write_shapeless(json: &J, out: &mut Vec<u8>) -> Option<()> {
    write_str(out, &dpj_str(json, "group"));
    write_varint(out, i64::from(rbs_crafting_category(json)));
    let ingredients = json.get("ingredients").and_then(J::as_arr)?;
    if ingredients.is_empty() || ingredients.len() > 256 {
        return None;
    }
    write_varint(out, ingredients.len() as i64);
    for ingredient in ingredients {
        rbs_write_json_ingredient(out, ingredient);
    }
    rbs_write_result(out, json)?;
    Some(())
}

/// The shared `czm` SimpleCookingSerializer payload: group, category,
/// ingredient, result, experience (f32 BE), cooking time — the codec's
/// `cookingtime` default is 200 for every kind.
fn rbs_wire_write_cooking(json: &J, out: &mut Vec<u8>) -> Option<()> {
    write_str(out, &dpj_str(json, "group"));
    write_varint(out, i64::from(rbs_cooking_category(json)));
    let ingredient = json.get("ingredient")?;
    let slots = rbs_json_ingredient(ingredient);
    if slots.is_empty() {
        return None;
    }
    rbs_write_ingredient(out, &slots);
    rbs_write_result(out, json)?;
    let experience = crate::json::jf32(json, "experience", 0.0);
    out.extend_from_slice(&experience.to_be_bytes());
    let time = dpj_i32(json, "cookingtime");
    write_varint(out, i64::from(if time > 0 { time } else { 200 }));
    Some(())
}

/// `stonecutting` payload: group, ingredient, result.
fn rbs_write_stonecutting(json: &J, out: &mut Vec<u8>) -> Option<()> {
    write_str(out, &dpj_str(json, "group"));
    let ingredient = json.get("ingredient")?;
    let slots = rbs_json_ingredient(ingredient);
    if slots.is_empty() {
        return None;
    }
    rbs_write_ingredient(out, &slots);
    rbs_write_result(out, json)?;
    Some(())
}

/// `smithing_transform`/`smithing_trim` payload: template, base, addition —
/// plus the result stack for transform only.
fn rbs_write_smithing(json: &J, with_result: bool, out: &mut Vec<u8>) -> Option<()> {
    for key in ["template", "base", "addition"] {
        rbs_write_ingredient(out, &rbs_json_ingredient(json.get(key)?));
    }
    if with_result {
        rbs_write_result(out, json)?;
    }
    Some(())
}

/// One recipe file body → `(serializer_id, payload)` for its 0x77 entry, or
/// `None` for a `type` this protocol does not model (custom/datapack-only
/// recipes the client has no serializer for) or a malformed file.
fn rbs_encode_recipe(body: &str) -> Option<(i32, Vec<u8>)> {
    let json = jparse(body.as_bytes())?;
    let r#type = dp_bare_id(json.get("type").map_or("", J::str));
    let serializer = match r#type {
        "crafting_shaped" => 0,
        "crafting_shapeless" => 1,
        "smelting" => 15,
        "blasting" => 16,
        "smoking" => 17,
        "campfire_cooking" => 18,
        "stonecutting" => 19,
        "smithing_transform" | "smithing" => 20,
        "smithing_trim" => 21,
        "crafting_decorated_pot" => 22,
        special if special.starts_with("crafting_special_") => {
            RBS_SPECIAL_SERIALIZERS
                .iter()
                .position(|&name| name == special)? as i32
                + 2
        }
        _ => return None,
    };
    let mut payload = Vec::new();
    match r#type {
        "crafting_shaped" => rbs_write_shaped(&json, &mut payload)?,
        "crafting_shapeless" => rbs_write_shapeless(&json, &mut payload)?,
        "smelting" | "blasting" | "smoking" | "campfire_cooking" => {
            rbs_wire_write_cooking(&json, &mut payload)?
        }
        "stonecutting" => rbs_write_stonecutting(&json, &mut payload)?,
        "smithing_transform" | "smithing" => rbs_write_smithing(&json, true, &mut payload)?,
        "smithing_trim" => rbs_write_smithing(&json, false, &mut payload)?,
        _ => write_varint(&mut payload, i64::from(rbs_crafting_category(&json))),
    }
    Some((serializer, payload))
}

/// `data/<ns>/(recipe|recipes)/<rel>.json` → the recipe's ResourceLocation
/// (`<ns>:<rel>`); `None` for every other pack path.
fn rbs_recipe_id(path: &str) -> Option<String> {
    let (_, path) = path.split_once('/')?;
    let (ns, path) = path.split_once('/')?;
    let (kind, rel) = path.split_once('/')?;
    if kind != "recipe" && kind != "recipes" {
        return None;
    }
    let rel = rel.strip_suffix(".json")?;
    Some(format!("{ns}:{rel}"))
}

/// The recipe slice of `directory_datapack_entries`: only
/// `data/<ns>/(recipe|recipes)/**/*.json`, so a join does not re-read
/// functions, tags and worldgen.
fn datapack_recipe_file_entries(base: &std::path::Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let Ok(namespaces) = std::fs::read_dir(base.join("data")) else {
        return Vec::new();
    };
    for ns in namespaces.flatten() {
        let Ok(ns_type) = ns.file_type() else {
            continue;
        };
        if !ns_type.is_dir() {
            continue;
        }
        let Ok(kinds) = std::fs::read_dir(ns.path()) else {
            continue;
        };
        for kind_dir in kinds.flatten() {
            let Ok(kind_type) = kind_dir.file_type() else {
                continue;
            };
            if !kind_type.is_dir() {
                continue;
            }
            let kind = kind_dir.file_name();
            let Some(kind) = kind.to_str() else {
                continue;
            };
            if kind != "recipe" && kind != "recipes" {
                continue;
            }
            let mut dirs = vec![kind_dir.path()];
            while let Some(dir) = dirs.pop() {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(entry_type) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if entry_type.is_dir() {
                        dirs.push(path);
                    } else if entry_type.is_file()
                        && path.extension().is_some_and(|ext| ext == "json")
                    {
                        files.push(path);
                    }
                }
            }
        }
    }
    files.sort_unstable();
    files
        .into_iter()
        .filter_map(|file| {
            let rel = file.strip_prefix(base).ok()?.to_str()?.replace('\\', "/");
            let body = std::fs::read_to_string(&file).ok()?;
            Some((rel, body))
        })
        .collect()
}

