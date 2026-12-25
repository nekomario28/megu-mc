// SPDX-License-Identifier: LGPL-3.0-or-later

fn handle_inner(s: TcpStream, live_eid: Arc<AtomicI32>) {
    let Some(preplay) = negotiate_preplay_session(s) else {
        return;
    };
    let Some(session) = enter_play_session(preplay, live_eid) else {
        return;
    };
    run_play_session(session);
}

