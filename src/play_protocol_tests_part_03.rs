// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod sent_chunks_bound_tests {
    use super::*;

    #[test]
    fn sent_chunk_set_is_explicitly_bounded_by_the_window() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // The bounding-box side extends one chunk past the nominal radius.
        assert_eq!(sent_chunks_bound(0), 9);
        assert_eq!(sent_chunks_bound(2), 49);
        assert_eq!(sent_chunks_bound(32), 67 * 67);
        // A set flooded far past the window prunes back to the bound: first
        // the exact `leaving` pass the stream runs, then the explicit
        // retain invariant — the result never exceeds one bounding box.
        let window = ChunkWindow {
            center: (0, 0),
            radius: 2,
        };
        let mut sent: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        for x in -60..60 {
            for z in -60..60 {
                sent.insert((x, z));
            }
        }
        assert!(sent.len() > sent_chunks_bound(window.radius));
        for c in window.leaving(None, &sent) {
            sent.remove(&c);
        }
        if sent.len() > sent_chunks_bound(window.radius) {
            sent.retain(|&c| window.contains(c));
        }
        assert!(sent.len() <= sent_chunks_bound(window.radius));
        assert!(sent.iter().all(|&c| window.contains(c)));
    }
}

#[cfg(test)]
mod chunk_sock_tests {
    use super::*;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        (client, server)
    }

    /// The W12 close-detection contract: the chunk pump's ticket waits re-probe
    /// the peer through `ChunkSock`, so an orderly close must surface as
    /// `peer_socket_open == false` while an open quiet peer stays `true`.
    #[test]
    fn peer_socket_open_tracks_peer_close() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, server) = socket_pair();
        // Keep the probe itself bounded: a quiet open peer answers
        // WouldBlock/TimedOut, which still counts as alive.
        client.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let sock = Mutex::new(client);
        let mut csock = ChunkSock::Locked(&sock);
        assert!(peer_socket_open(&mut csock), "open peer must probe alive");
        server.shutdown(std::net::Shutdown::Both).ok();
        for _ in 0..100 {
            if !peer_socket_open(&mut csock) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("peer close was not observed through ChunkSock::Locked");
    }

    #[test]
    fn chunk_sock_raw_borrows_the_stream() {
        let (client, _server) = socket_pair();
        client.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut raw = client;
        let mut csock = ChunkSock::Raw(&mut raw);
        assert!(peer_socket_open(&mut csock));
    }
}

