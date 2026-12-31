// SPDX-License-Identifier: LGPL-3.0-or-later
//! Headless live client-input automation E2E test suite.
//!
//! Scenarios:
//! 1. `client_container_layout_hit_test_and_pixel_click_matrix` — verifies
//!    non-overlapping slot geometry, panel-bounds containment, and 100%
//!    pixel-exact `slot_at` / `slot_at_device` hit-test consistency across
//!    Survival Inventory, all 25 vanilla menus (`0..=24`), and all Horse
//!    mount variants at GUI scales `1..=4`.
//! 2. `client_fx_live_event_seam_entity_and_level_events` — drives real
//!    `PlayEvent::EntityEvent` (`35`, `7`, `18`, `3`, `60`) and
//!    `PlayEvent::LevelEvent` (`1500`, `1505`, `2002`, `3007`, `3008`) through
//!    `LiveSession::apply_event`, `WorldState::apply_play_event`,
//!    `ScreenEffectsState`, and `vanilla_fx_facts()`.
//! 3. `live_client_movement_zero_rubberband_against_real_server` — spawns a
//!    live `megu` server (from `MEGU_SERVER_BIN` / `CARGO_TARGET_DIR/dev-fast`
//!    / `target/dev-fast`), connects via `ProtocolClient`, runs 20 ticks walk,
//!    15 ticks jump, and 15 ticks sprint via `megu_kernel::player_physics`,
//!    and asserts horizontal displacement >= 2.0 blocks with zero rubberband
//!    `Teleport` corrections and no disconnect/wire errors.
//! 4. `live_client_crafting_pixel_click_roundtrip_against_real_server` —
//!    places a crafting table, gives `oak_log`, opens via `UseItemOn`, clicks
//!    exact pixel centers derived from `ContainerScreenState::layout()` +
//!    `slot_at()`, crafts `oak_planks`, and shift-clicks output back into
//!    player inventory.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use megu_client::protocol::{
    encode_slot_stack, ClientPlayEvent, DimensionMeta, PlayEvent, ProtocolClient, TeleportSync,
};
use megu_client::vanilla_fx_facts::vanilla_fx_facts;
use megu_client::world::{BlockTable, WorldState};
use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::recipe_ingest::item_name_for_id;
use megu_client_gpu::window::PLAYER_INVENTORY_SCHEMA;
use megu_kernel::player_physics::{
    step_player_physics, PlayerInputState, PlayerPhysicsState, SurfaceKind,
};
use megu_kernel::{Aabb, FluidCell};
use megu_ui::container_screen::{
    menu_schema, ContainerKind, ContainerScreenState, GuiSpace, MenuScreenSchema,
};
use megu_ui::screen_effects::{ScreenEffectsState, TOTEM_ACTIVATION_TICKS};

// ---------------------------------------------------------------------------
// Scenario 1: Container layout, bounds, overlap & pixel hit-test matrix
// ---------------------------------------------------------------------------

#[test]
fn client_container_layout_hit_test_and_pixel_click_matrix() {
    let mut schemas: Vec<(&'static MenuScreenSchema, String)> = Vec::new();
    schemas.push((&PLAYER_INVENTORY_SCHEMA, "survival_inventory".to_string()));

    for menu_id in 0..=24u32 {
        let schema = menu_schema(menu_id)
            .unwrap_or_else(|| panic!("missing vanilla menu schema for registry id {menu_id}"));
        schemas.push((schema, format!("menu_{menu_id}_{}", schema.name)));
    }

    for slot_count in [2i32, 5, 8, 11, 14, 17] {
        let kind = ContainerKind::horse(slot_count, 42);
        let schema = kind
            .schema()
            .unwrap_or_else(|| panic!("missing horse mount schema for slot_count={slot_count}"));
        schemas.push((schema, format!("horse_slots_{slot_count}")));
    }

    let physical_w = 1920.0f32;
    let physical_h = 1080.0f32;
    let mut total_slots_checked = 0usize;

    for (schema, label) in &schemas {
        for gui_scale in [1u32, 2, 3, 4] {
            let space = GuiSpace::from_physical(physical_w, physical_h, gui_scale)
                .expect("valid physical viewport");
            let lw = space.logical_w();
            let lh = space.logical_h();
            let screen = ContainerScreenState::new(schema, 1, 0, label.as_str());
            let layout = screen.layout(lw, lh);
            let panel = layout.panel;

            // 1. Every slot lies inside panel bounds.
            for slot in &layout.slots {
                let r = slot.rect;
                assert!(
                    r.x >= panel.x
                        && r.y >= panel.y
                        && r.x + r.w as i32 <= panel.x + panel.w as i32
                        && r.y + r.h as i32 <= panel.y + panel.h as i32,
                    "{label} scale={gui_scale}: slot {} rect {:?} escapes panel {:?}",
                    slot.index,
                    r,
                    panel
                );
            }

            // 2. Zero overlapping slot rects (pairwise AABB check).
            for (i, a) in layout.slots.iter().enumerate() {
                for b in &layout.slots[i + 1..] {
                    let ar = a.rect;
                    let br = b.rect;
                    let overlaps = ar.x < br.x + br.w as i32
                        && ar.x + ar.w as i32 > br.x
                        && ar.y < br.y + br.h as i32
                        && ar.y + ar.h as i32 > br.y;
                    assert!(
                        !overlaps,
                        "{label} scale={gui_scale}: slot {} ({:?}) overlaps slot {} ({:?})",
                        a.index, ar, b.index, br
                    );
                }
            }

            // 3. Every slot center maps back to its exact slot index in both
            //    logical GUI space and physical device-pixel space.
            for slot in &layout.slots {
                let r = slot.rect;
                let cx = r.x + (r.w as i32) / 2;
                let cy = r.y + (r.h as i32) / 2;
                assert_eq!(
                    screen.slot_at(cx, cy, lw, lh),
                    Some(slot.index),
                    "{label} scale={gui_scale}: logical slot_at({cx}, {cy}) missed slot {}",
                    slot.index
                );

                let dev_r = space.to_device_rect(r);
                let dcx = dev_r.x + (dev_r.w as i32) / 2;
                let dcy = dev_r.y + (dev_r.h as i32) / 2;
                assert_eq!(
                    screen.slot_at_device(space, dcx, dcy),
                    Some(slot.index),
                    "{label} scale={gui_scale}: device slot_at_device({dcx}, {dcy}) missed slot {}",
                    slot.index
                );
                total_slots_checked += 1;
            }
        }
    }

    assert!(
        total_slots_checked > 1000,
        "expected comprehensive slot matrix, checked {total_slots_checked}"
    );
}

// ---------------------------------------------------------------------------
// Scenario 2: FX live event seam (EntityEvent + LevelEvent)
// ---------------------------------------------------------------------------

#[test]
fn client_fx_live_event_seam_entity_and_level_events() {
    let mut live = LiveSession::offline_with_null_audio();
    let mut world = WorldState::new(DimensionMeta::default(), BlockTable::load(None));

    let join = PlayEvent::JoinGame {
        entity_id: 1,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    };
    let teleport = PlayEvent::Teleport(TeleportSync {
        x: 0.5,
        y: 64.0,
        z: 0.5,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
        teleport_id: 1,
    });
    let add_mob = PlayEvent::AddEntity {
        eid: 2,
        uuid: [2u8; 16],
        entity_type: 1,
        x: 3.5,
        y: 64.0,
        z: 0.5,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    };

    for evt in [join.clone(), teleport, add_mob.clone()] {
        live.apply_event(ClientPlayEvent::Play(evt))
            .expect("bootstrap event must apply cleanly");
    }
    world
        .apply_play_event(&join)
        .expect("world join must succeed");
    world
        .apply_play_event(&add_mob)
        .expect("world add_mob must succeed");

    // Verify data-driven FX facts when vanilla_fx_facts_1211.json is present.
    let facts = vanilla_fx_facts();
    if let Some(f) = facts {
        let totem = f.entity_event(35).expect("entity_event 35 (totem) fact");
        assert_eq!(totem.overlay, "totem_activate");
        assert_eq!(totem.particle.as_deref(), Some("totem_of_undying"));
        assert_eq!(totem.sound.as_deref(), Some("item.totem.use"));

        let tame = f.entity_event(7).expect("entity_event 7 (wolf tame) fact");
        assert_eq!(tame.particle.as_deref(), Some("heart"));

        let breed = f
            .entity_event(18)
            .expect("entity_event 18 (breeding hearts) fact");
        assert_eq!(breed.particle.as_deref(), Some("heart"));

        let death = f.entity_event(3).expect("entity_event 3 (mob death) fact");
        assert_eq!(death.anim_kind, "death");

        let poof = f.entity_event(60).expect("entity_event 60 (poof) fact");
        assert_eq!(poof.particle.as_deref(), Some("poof"));

        for level_id in [1500, 1505, 2002, 3007, 3008] {
            assert!(
                f.level_event(level_id).is_some(),
                "expected data-driven level_event fact for id {level_id}"
            );
        }
    }

    // Verify ScreenEffectsState totem activation timer contract.
    let mut screen_effects = ScreenEffectsState::default();
    screen_effects.display_item_activation();
    assert_eq!(
        screen_effects.totem_activation_ticks(),
        TOTEM_ACTIVATION_TICKS
    );
    assert_eq!(TOTEM_ACTIVATION_TICKS, 40);

    let pump_until_audio_submitted = |session: &mut LiveSession, before: u64| -> u64 {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            session.pump_audio_frames(64);
            let now = session.audio_stats().events_submitted;
            if now > before || Instant::now() >= deadline {
                return now;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // Drive EntityEvents through the real LiveSession seam.
    let submitted_before_totem = live.audio_stats().events_submitted;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::EntityEvent {
        eid: 1,
        status: 35,
    }))
    .expect("totem EntityEvent must apply cleanly");
    if facts.is_some() {
        let after_totem = pump_until_audio_submitted(&mut live, submitted_before_totem);
        assert!(
            after_totem > submitted_before_totem,
            "totem EntityEvent(35) must submit item.totem.use sound (before={submitted_before_totem}, after={after_totem})"
        );
    }

    for status in [7i8, 18, 3, 60] {
        let evt = PlayEvent::EntityEvent { eid: 2, status };
        live.apply_event(ClientPlayEvent::Play(evt.clone()))
            .unwrap_or_else(|e| panic!("EntityEvent({status}) failed: {e}"));
        world
            .apply_play_event(&evt)
            .unwrap_or_else(|e| panic!("world EntityEvent({status}) failed: {e}"));
    }

    if facts.is_some() {
        let anim = world
            .entity_fx_anim
            .get(&2)
            .expect("EntityEvent(3) must record EntityFxAnim on WorldState");
        assert_eq!(
            anim.death_ticks, 20,
            "EntityEvent(3) must initialize death_ticks to 20"
        );
    }

    // Drive LevelEvents through the real LiveSession seam.
    let level_cases = [
        (1500, [0, 64, 0], 1),
        (1505, [1, 64, 0], 5),
        (2002, [2, 65, 0], 0x38_5D_C6),
        (3007, [3, 64, 0], 0),
        (3008, [4, 64, 0], 1),
    ];
    let submitted_before_level = live.audio_stats().events_submitted;
    for (event, pos, data) in level_cases {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelEvent {
            event,
            pos,
            data,
            disable_relative_volume: false,
        }))
        .unwrap_or_else(|e| panic!("LevelEvent({event}) failed: {e}"));
    }
    if facts.is_some() {
        let after_level = pump_until_audio_submitted(&mut live, submitted_before_level);
        assert!(
            after_level > submitted_before_level,
            "LevelEvents 1500/1505/2002/3007/3008 must submit sound effects (before={submitted_before_level}, after={after_level})"
        );
    }
}

// ---------------------------------------------------------------------------
// Live server harness shared by Scenarios 3 & 4
// ---------------------------------------------------------------------------

static NEXT_WORLD_SEQ: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("client-gpu sits inside workspace root")
        .to_path_buf()
}

fn find_server_bin() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("MEGU_SERVER_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let root = repo_root();
    let mut candidates = Vec::new();
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        candidates.push(PathBuf::from(target_dir).join("dev-fast").join("megu"));
    }
    candidates.push(root.join("target").join("dev-fast").join("megu"));
    candidates.push(root.join("target").join("debug").join("megu"));
    candidates.into_iter().find(|p| p.is_file())
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

#[cfg(unix)]
fn link_entry(src: &Path, dst: &Path) {
    if src.exists() && !dst.exists() {
        let _ = std::os::unix::fs::symlink(src, dst);
    }
}

#[cfg(not(unix))]
fn link_entry(src: &Path, dst: &Path) {
    if src.is_file() && !dst.exists() {
        let _ = std::fs::copy(src, dst);
    }
}

struct LiveServerGuard {
    child: Child,
    stdin: Option<ChildStdin>,
    port: u16,
    world_dir: PathBuf,
    logs: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl LiveServerGuard {
    fn spawn(server_bin: &Path, tag: &str) -> Self {
        let seq = NEXT_WORLD_SEQ.fetch_add(1, Ordering::Relaxed);
        let world_dir =
            std::env::temp_dir().join(format!("megu_live_auto_{tag}_{}_{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&world_dir);
        std::fs::create_dir_all(&world_dir).expect("create temp world dir");

        let root = repo_root();
        link_entry(&root.join("assets"), &world_dir.join("assets"));
        link_entry(&root.join("datapacks"), &world_dir.join("datapacks"));
        link_entry(
            &root.join("config_packets.bin"),
            &world_dir.join("config_packets.bin"),
        );

        let port = pick_free_port();
        let mut child = Command::new(server_bin)
            .current_dir(&world_dir)
            .env("MEGU_OFFLINE", "1")
            .env("MEGU_SEED", "4242")
            .env("MEGU_PORT", port.to_string())
            .env("MEGU_SPAWN_PROTECTION", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn megu server");

        let stdin = child.stdin.take();
        let stderr = child.stderr.take().expect("server stderr piped");
        let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let logs_bg = std::sync::Arc::clone(&logs);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut guard) = logs_bg.lock() {
                    if guard.len() >= 40 {
                        guard.remove(0);
                    }
                    guard.push(line.clone());
                }
                let _ = tx.send(line);
            }
        });

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut ready = false;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let lower = line.to_ascii_lowercase();
                    if lower.contains("listening") || line.contains(&format!(":{port}")) {
                        ready = true;
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        let tail = logs
                            .lock()
                            .map(|g| g.join(" | "))
                            .unwrap_or_default();
                        panic!("megu server exited prematurely with {status}; logs: {tail}");
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(
            ready,
            "timed out waiting for megu server on port {port}; logs: {}",
            logs.lock().map(|g| g.join(" | ")).unwrap_or_default()
        );

        Self {
            child,
            stdin,
            port,
            world_dir,
            logs,
        }
    }

    fn recent_logs(&self) -> String {
        self.logs
            .lock()
            .map(|g| g.join("\n"))
            .unwrap_or_default()
    }

    fn cmd(&mut self, command: &str) {
        if let Some(stdin) = self.stdin.as_mut() {
            writeln!(stdin, "{command}").expect("write console command");
            stdin.flush().expect("flush console command");
        }
    }
}

impl Drop for LiveServerGuard {
    fn drop(&mut self) {
        self.cmd("stop");
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.world_dir);
    }
}

fn pump_client(
    client: &mut ProtocolClient,
    live: Option<&mut LiveSession>,
    duration: Duration,
    mut on_event: impl FnMut(&PlayEvent),
) {
    let deadline = Instant::now() + duration;
    let mut live_opt = live;
    while Instant::now() < deadline {
        match client.recv_play(Duration::from_millis(25)) {
            Ok(Some(event)) => {
                match &event {
                    PlayEvent::KeepAlive(id) => {
                        let _ = client.send_keep_alive(*id);
                    }
                    PlayEvent::Teleport(tp) => {
                        let _ = client.send_confirm_teleport(tp.teleport_id);
                    }
                    PlayEvent::Disconnect(reason) => {
                        panic!("server disconnected unexpectedly: {reason}");
                    }
                    _ => {}
                }
                on_event(&event);
                if let Some(session) = live_opt.as_deref_mut() {
                    let _ = session.apply_event(ClientPlayEvent::Play(event));
                }
            }
            Ok(None) => {}
            Err(err) => panic!("wire parse error while pumping client: {err}"),
        }
    }
}

fn flat_pad_shapes() -> [Aabb; 1] {
    [Aabb {
        min: [-64.0, 63.0, -64.0],
        max: [64.0, 64.0, 64.0],
    }]
}

// ---------------------------------------------------------------------------
// Scenario 3: Live server movement with zero rubberband corrections
// ---------------------------------------------------------------------------

#[test]
fn live_client_movement_zero_rubberband_against_real_server() {
    let Some(server_bin) = find_server_bin() else {
        eprintln!(
            "SKIP live_client_movement_zero_rubberband_against_real_server: \
             megu server binary not found (set MEGU_SERVER_BIN or build dev-fast/megu)"
        );
        return;
    };

    let mut server = LiveServerGuard::spawn(&server_bin, "move");
    let uuid = [0x11u8; 16];
    let (mut client, _report) = ProtocolClient::connect(
        "127.0.0.1",
        server.port,
        "AutoMover",
        uuid,
        4,
        Duration::from_secs(10),
    )
    .expect("connect to live megu server");

    let mut joined = false;
    let join_deadline = Instant::now() + Duration::from_secs(5);
    while !joined && Instant::now() < join_deadline {
        pump_client(&mut client, None, Duration::from_millis(50), |ev| {
            if matches!(ev, PlayEvent::JoinGame { .. }) {
                joined = true;
            }
        });
    }
    assert!(joined, "AutoMover must receive JoinGame before server commands");

    server.cmd("fill -16 63 -16 16 63 16 minecraft:stone");
    server.cmd("fill -16 64 -16 16 68 16 minecraft:air");
    server.cmd("gamemode survival AutoMover");
    server.cmd("tp AutoMover 0.5 64.0 0.5");

    let mut initial_pos: Option<[f64; 3]> = None;
    pump_client(&mut client, None, Duration::from_millis(1200), |ev| {
        if let PlayEvent::Teleport(tp) = ev {
            initial_pos = Some([tp.x, tp.y, tp.z]);
        }
    });
    let start_pos = initial_pos.unwrap_or([0.5, 64.0, 0.5]);
    assert!(
        (start_pos[0] - 0.5).abs() < 0.5 && (start_pos[2] - 0.5).abs() < 0.5,
        "AutoMover must teleport onto flat pad at (0.5, 64.0, 0.5), got {start_pos:?}"
    );
    client
        .send_player_position(start_pos[0], start_pos[1], start_pos[2], true)
        .expect("confirm initial position");

    let pad = flat_pad_shapes();
    let mut phys = PlayerPhysicsState {
        pos: start_pos,
        on_ground: true,
        ..PlayerPhysicsState::default()
    };

    let mut rubberbands = 0usize;
    let total_ticks = 20 + 15 + 15;
    for tick in 0..total_ticks {
        let input = if tick < 20 {
            PlayerInputState {
                forward: 1.0,
                yaw_deg: 0.0,
                ..PlayerInputState::default()
            }
        } else if tick < 35 {
            PlayerInputState {
                forward: 1.0,
                jump: tick == 20,
                yaw_deg: 0.0,
                ..PlayerInputState::default()
            }
        } else {
            PlayerInputState {
                forward: 1.0,
                sprint: true,
                yaw_deg: 0.0,
                ..PlayerInputState::default()
            }
        };

        let outcome = step_player_physics(phys, input, SurfaceKind::Normal, &pad, |_, _, _| {
            Ok(FluidCell::default())
        })
        .expect("step_player_physics must succeed");
        phys = outcome.state;

        client
            .send_player_position(phys.pos[0], phys.pos[1], phys.pos[2], phys.on_ground)
            .expect("send_player_position");

        pump_client(&mut client, None, Duration::from_millis(50), |ev| {
            if matches!(ev, PlayEvent::Teleport(_)) {
                rubberbands += 1;
            }
        });
    }

    let dx = phys.pos[0] - start_pos[0];
    let dz = phys.pos[2] - start_pos[2];
    let horiz_dist = (dx * dx + dz * dz).sqrt();

    assert!(
        horiz_dist >= 2.0,
        "expected >= 2.0 blocks horizontal movement, got {horiz_dist:.3} (start={start_pos:?}, end={:?})",
        phys.pos
    );
    assert_eq!(
        rubberbands, 0,
        "expected ZERO server rubberband Teleport corrections, got {rubberbands}"
    );
}

// ---------------------------------------------------------------------------
// Scenario 4: Live server crafting pixel-click roundtrip
// ---------------------------------------------------------------------------

#[test]
fn live_client_crafting_pixel_click_roundtrip_against_real_server() {
    let Some(server_bin) = find_server_bin() else {
        eprintln!(
            "SKIP live_client_crafting_pixel_click_roundtrip_against_real_server: \
             megu server binary not found (set MEGU_SERVER_BIN or build dev-fast/megu)"
        );
        return;
    };

    let mut server = LiveServerGuard::spawn(&server_bin, "craft");
    let uuid = [0x22u8; 16];
    let (mut client, _report) = ProtocolClient::connect(
        "127.0.0.1",
        server.port,
        "AutoCrafter",
        uuid,
        4,
        Duration::from_secs(10),
    )
    .expect("connect to live megu server");

    let mut live = LiveSession::offline_with_null_audio();
    let mut joined = false;
    let join_deadline = Instant::now() + Duration::from_secs(5);
    while !joined && Instant::now() < join_deadline {
        pump_client(
            &mut client,
            Some(&mut live),
            Duration::from_millis(50),
            |ev| {
                if matches!(ev, PlayEvent::JoinGame { .. }) {
                    joined = true;
                }
            },
        );
    }
    assert!(joined, "AutoCrafter must receive JoinGame before server commands");

    server.cmd("fill -8 63 -8 8 63 8 minecraft:stone");
    server.cmd("fill -8 64 -8 8 68 8 minecraft:air");
    server.cmd("setblock 2 64 0 minecraft:crafting_table");
    server.cmd("gamemode survival AutoCrafter");
    server.cmd("tp AutoCrafter 0.5 64.0 0.5");
    server.cmd("give AutoCrafter minecraft:oak_log 4");

    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(1000),
        |_| {},
    );
    client
        .send_player_position(0.5, 64.0, 0.5, true)
        .expect("confirm AutoCrafter position");
    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(200),
        |_| {},
    );

    // Open the crafting table via real UseItemOn.
    client
        .send_use_item_on(0, [2, 64, 0], 1, [0.5, 1.0, 0.5], false, 1)
        .expect("send_use_item_on crafting_table");

    let mut open_window: Option<(u8, i32)> = None;
    let mut state_id = 0i32;
    let mut saw_content = false;
    let mut seen_tags = Vec::<&'static str>::new();
    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(1500),
        |ev| match ev {
            PlayEvent::OpenScreen {
                window_id,
                menu_type,
                ..
            } => {
                seen_tags.push("OpenScreen");
                open_window = Some((*window_id as u8, *menu_type));
            }
            PlayEvent::ContainerSetContent {
                window_id,
                state_id: sid,
                ..
            } => {
                seen_tags.push("ContainerSetContent");
                if open_window.map(|w| w.0) == Some(*window_id) {
                    state_id = *sid;
                    saw_content = true;
                }
            }
            PlayEvent::ContainerSetSlot {
                window_id,
                state_id: sid,
                ..
            } => {
                seen_tags.push("ContainerSetSlot");
                if open_window.map(|w| w.0) == Some(*window_id) {
                    state_id = *sid;
                }
            }
            PlayEvent::BlockUpdate { .. } => seen_tags.push("BlockUpdate"),
            PlayEvent::BlockChangedAck(_) => seen_tags.push("BlockChangedAck"),
            PlayEvent::Teleport(_) => seen_tags.push("Teleport"),
            _ => {}
        },
    );

    let (window_id, menu_type) = open_window.unwrap_or_else(|| {
        panic!(
            "server must open crafting table screen; seen={seen_tags:?}\nserver logs:\n{}",
            server.recent_logs()
        )
    });
    assert!(
        saw_content,
        "server must send ContainerSetContent for window {window_id}"
    );

    let schema = menu_schema(menu_type as u32).expect("crafting table schema");
    let screen = ContainerScreenState::new(schema, window_id, state_id, "Crafting");
    let lw = 427.0f32;
    let lh = 240.0f32;
    let layout = screen.layout(lw, lh);

    // Locate oak_log in the player inventory portion (slots >= 10) via authoritative stacks.
    let mut oak_log_slot: Option<(i16, i32, i32)> = None;
    let mut non_empty_slots = Vec::new();
    for slot_idx in 0..schema.slot_count {
        if let Some(stack) = live.authoritative_container_stack(window_id, slot_idx) {
            if stack.count > 0 {
                let name = item_name_for_id(stack.item_id as u32);
                non_empty_slots.push((slot_idx, stack.item_id, stack.count, name.clone()));
                if slot_idx >= 10 && name == "minecraft:oak_log" && oak_log_slot.is_none() {
                    oak_log_slot = Some((slot_idx, stack.item_id, stack.count));
                }
            }
        }
    }
    let (log_slot, log_item_id, log_count) = oak_log_slot.unwrap_or_else(|| {
        panic!(
            "expected minecraft:oak_log in crafting screen player inventory (window={window_id}, slot_count={}, non_empty={non_empty_slots:?})\nserver logs:\n{}",
            schema.slot_count,
            server.recent_logs()
        )
    });

    // Verify exact pixel-center hit-test for oak_log slot and crafting grid slot 1.
    for target in [0i16, 1, log_slot] {
        let rect = layout
            .slots
            .iter()
            .find(|s| s.index == target)
            .map(|s| s.rect)
            .unwrap_or_else(|| panic!("missing layout rect for slot {target}"));
        let cx = rect.x + (rect.w as i32) / 2;
        let cy = rect.y + (rect.h as i32) / 2;
        assert_eq!(screen.slot_at(cx, cy, lw, lh), Some(target));
    }

    // 1. Left-click oak_log slot to pick up the stack.
    let log_wire = encode_slot_stack(log_item_id, log_count);
    let empty_wire = encode_slot_stack(0, 0);
    client
        .send_container_click(window_id, state_id, log_slot, 0, 0, &[], &log_wire)
        .expect("pickup oak_log");
    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(400),
        |ev| {
            if let PlayEvent::ContainerSetSlot {
                window_id: wid,
                state_id: sid,
                ..
            } = ev
            {
                if *wid == window_id {
                    state_id = *sid;
                }
            }
        },
    );

    // 2. Left-click crafting grid slot 1 to place oak_log.
    client
        .send_container_click(
            window_id,
            state_id,
            1,
            0,
            0,
            &[(1, log_wire.as_slice())],
            &empty_wire,
        )
        .expect("place oak_log in crafting slot 1");
    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(600),
        |ev| {
            if let PlayEvent::ContainerSetSlot {
                window_id: wid,
                state_id: sid,
                ..
            } = ev
            {
                if *wid == window_id {
                    state_id = *sid;
                }
            }
        },
    );

    let output = live
        .authoritative_container_stack(window_id, 0)
        .expect("crafting output slot 0 must be populated");
    assert_eq!(
        item_name_for_id(output.item_id as u32),
        "minecraft:oak_planks",
        "expected oak_planks in crafting output slot 0"
    );

    // 3. Shift-click output slot 0 (mode=1) to move oak_planks into player inventory.
    client
        .send_container_click(window_id, state_id, 0, 0, 1, &[], &empty_wire)
        .expect("shift-click crafting output slot 0");
    pump_client(
        &mut client,
        Some(&mut live),
        Duration::from_millis(600),
        |_| {},
    );

    let mut has_planks = false;
    for slot_idx in 10..schema.slot_count {
        if let Some(stack) = live.authoritative_container_stack(window_id, slot_idx) {
            if stack.count >= 4 && item_name_for_id(stack.item_id as u32) == "minecraft:oak_planks"
            {
                has_planks = true;
                break;
            }
        }
    }
    assert!(
        has_planks,
        "expected shift-clicked minecraft:oak_planks to land in player inventory"
    );
}
