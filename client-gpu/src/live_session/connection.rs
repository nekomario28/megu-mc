// SPDX-License-Identifier: LGPL-3.0-or-later
//! Worker wire types, session constructors and the connection poll loop.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Connecting,
    Playing,
    Disconnected(String),
    /// Unrecoverable local world/session processing error, not a server kick.
    Failed(String),
}

// `Play` is the hot variant; boxing it would put an allocation on every frame.
#[allow(clippy::large_enum_variant)]
pub(crate) enum WorkerMessage {
    Connected,
    Play(ClientPlayEvent),
    /// `respawn` carrying a `data_kept` approximation — the typed
    /// `PlayEvent` envelope drops the packet byte, so the worker derives
    /// it from the dimension transition (see [`respawn_data_kept`]).
    Respawn {
        event: ClientPlayEvent,
        data_kept: u8,
    },
    Sound(WireSoundEvent),
    StopSound(WireStopSound),
    /// One `system_chat` line with its raw component: the plain text the
    /// `PlayEvent` carries plus the anonymous-NBT bytes of the same packet
    /// (from the client's bounded `chat_events` side channel), so the HUD can
    /// paint the component's styles, `clickEvent`s and `hoverEvent`s instead of
    /// only the flattened text.
    ChatLine {
        text: String,
        overlay: bool,
        component_nbt: Vec<u8>,
    },
    /// `ClientLevelData.is_flat` changed on the wire (login/respawn
    /// spawn-info tail) — mirrored onto [`LiveSession::world_is_flat`].
    WorldFlat(bool),
    /// The address the worker's TCP connection actually reached, reported once
    /// after login so [`LiveSession::server_peer_ip`] can name the host of the
    /// `VCR1` relay a `megu:voice_v1` notice's port belongs to.
    ServerPeer(SocketAddr),
    Closed(String),
}

/// Launcher-supplied filesystem locations: the parsed `--gameDir`,
/// `--assetsDir`, `--assetIndex`, `--version` and `--resourcePackDir`
/// values a `GpuCliConfig` carries into the session. `None` fields fall
/// back to the historical `MEGU_*` environment lookups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionPaths {
    /// `--gameDir` — `.minecraft` root; client JARs, `resourcepacks/`,
    /// `saves/` and `options.txt` resolve under it.
    pub game_dir: Option<PathBuf>,
    /// `--assetsDir` — sound asset store root (`indexes/`, `objects/`).
    pub assets_dir: Option<PathBuf>,
    /// `--assetIndex` — index id (`17` for 1.21.1).
    pub asset_index: Option<String>,
    /// Launcher `--version` id — `<gameDir>/versions/<id>/<id>.jar`.
    pub version_id: Option<String>,
    /// `--resourcePackDir` — the launcher's pack folder; the env var
    /// `MEGU_RESOURCE_PACK_DIR` keeps its higher priority.
    pub resource_pack_dir: Option<PathBuf>,
    /// Per-server verified mod JARs; kept outside the global `mods/` folder.
    pub server_mods_dir: Option<PathBuf>,
}

pub(crate) enum WorkerCommand {
    Movement {
        movement: PlayerMovement,
        on_ground: bool,
    },
    /// `chat`/`chat_command` — the worker splits on a leading `/` exactly
    /// like vanilla's chat screen.
    Chat(String),
    /// `command_suggestion` — play-phase tab-completion request; the
    /// server's `command_suggestions` reply echoes `transaction_id`.
    CommandSuggestion {
        transaction_id: i32,
        text: String,
    },
    /// `use_item` — right-click in air (no block target).
    UseItem {
        hand: i32,
        sequence: i32,
        yaw: f32,
        pitch: f32,
    },
    /// `use_item_on` — right-click on a block face.
    UseItemOn {
        hand: i32,
        pos: [i32; 3],
        face: i32,
        cursor: [f32; 3],
        inside: bool,
        sequence: i32,
    },
    /// `player_action` — dig/drop/swap statuses (see `send_player_action`).
    PlayerAction {
        status: i32,
        pos: [i32; 3],
        face: i8,
        sequence: i32,
    },
    /// `swing` — arm-swing animation.
    Swing {
        hand: i32,
    },
    /// `container_click` — a slot transaction on the open window; slot
    /// payloads are owned `Slot` wire blobs.
    ContainerClick {
        window_id: u8,
        state_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
        changed: Vec<(i16, Vec<u8>)>,
        carried: Vec<u8>,
    },
    /// `container_button_click` — enchant-table-style button.
    ContainerButtonClick {
        container_id: i32,
        button_id: i32,
    },
    /// `container_close` — client-initiated window close.
    ContainerClose {
        window_id: u8,
    },
    RenameItem(String),
    SelectTrade {
        index: i32,
    },
    SetBeacon {
        primary: Option<i32>,
        secondary: Option<i32>,
    },
    ContainerSlotStateChanged {
        slot_id: i32,
        window_id: i32,
        state: bool,
    },
    /// `seen_advancements` — the advancements screen opened (`Some(tab)`)
    /// or closed (`None`), per vanilla's screen-notification packet.
    SeenAdvancements {
        tab: Option<String>,
    },
    /// `place_recipe` — the recipe-book/recipe browser `+` fill request: window id,
    /// recipe id, and the shift-click fill-all flag.
    PlaceRecipe {
        window_id: u8,
        recipe: String,
        make_all: bool,
    },
    /// `recipe_book_change_settings` — recipe-book open/filter flags for one
    /// `RecipeBookType`.
    RecipeBookChangeSettings {
        book_type: i32,
        open: bool,
        filtering: bool,
    },
    /// `recipe_book_seen_recipe` — mark one recipe id as seen.
    RecipeBookSeenRecipe {
        recipe: String,
    },
    /// `client_command` — the play-phase command packet the death
    /// screen's Respawn button sends: action `0` (`PERFORM_RESPAWN`).
    ClientCommand {
        action: i32,
    },
    /// `interact` — entity interaction: `action` 0 = interact, 1 =
    /// attack, 2 = interact-at (`at` = absolute crosshair hit position).
    Interact {
        target: i32,
        action: i32,
        at: Option<[f32; 3]>,
        hand: i32,
        sneaking: bool,
    },
    /// `set_carried_item` — held hotbar slot echo after a slot change.
    SetCarriedItem {
        slot: i32,
    },
    /// `player_command` — sneak/sprint/elytra/vehicle entity action for
    /// the local player's entity id (`jump_boost` for horse jumps).
    PlayerCommand {
        entity_id: i32,
        action: i32,
        jump_boost: i32,
    },
    /// `player_abilities` — creative-flight flag echo after a local
    /// double-jump toggle (bit 0x02 flying; the server's `may_fly` bit
    /// 0x04 is preserved verbatim from the last sync).
    PlayerAbilities {
        flags: u8,
    },
    ReleaseUseItem,
    MoveVehicle {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    },
    /// The local player's seat ownership changed. While seated the network
    /// half must send `move_player_rot` (look only) instead of claiming a
    /// position the mount owns — vanilla `LocalPlayer.tick` splits on
    /// `isPassenger()` exactly here.
    RideSeat {
        seated: bool,
    },
    PaddleBoat {
        left: bool,
        right: bool,
    },
    PickItem {
        slot: i32,
    },
    /// `block_entity_tag_query` (`0x01`): read one block entity's live NBT, the
    /// reply arriving as `tag_query` (`0x6e`).
    BlockEntityTagQuery {
        transaction_id: i32,
        pos: [i32; 3],
    },
    CreativeModeSlot {
        slot: i16,
        item_id: i32,
        count: i32,
    },
    EditBook {
        slot: i32,
        pages: Vec<String>,
        title: Option<String>,
    },
    /// `sign_update` — the sign-edit screen's Done/Escape packet: packed
    /// block position, front/back face flag, and the four text lines.
    UpdateSign {
        pos: (i32, i32, i32),
        is_front: bool,
        lines: [String; 4],
    },
    /// `set_command_block` — command block editor Done packet.
    SetCommandBlock {
        pos: [i32; 3],
        command: String,
        mode: i32,
        flags: u8,
    },
    /// `set_structure_block` — structure block editor commit/action packet.
    SetStructureBlock {
        pos: [i32; 3],
        action: i32,
        mode: i32,
        name: String,
        offset: [i8; 3],
        size: [i8; 3],
        mirror: i32,
        rotation: i32,
        metadata: String,
        integrity: f32,
        seed: i64,
        flags: u8,
    },
    /// `set_jigsaw_block` — jigsaw block editor Done packet.
    SetJigsawBlock {
        pos: [i32; 3],
        name: String,
        target: String,
        pool: String,
        final_state: String,
        joint: String,
        selection_priority: i32,
        placement_priority: i32,
    },
    /// `jigsaw_generate` — jigsaw block editor Generate packet.
    JigsawGenerate {
        pos: [i32; 3],
        levels: i32,
        keep_jigsaws: bool,
    },
    /// `resource_pack` — status answer for a `resource_pack_push`/`pop`:
    /// the pack UUID plus the vanilla action code (accepted, loaded,
    /// discarded, ...).
    ResourcePackResponse {
        uuid: [u8; 16],
        status: i32,
    },
    /// `client_information` — play-phase re-announce after the settings
    /// screen changed render distance or any vanilla options
    /// sub-screen field while connected.
    ClientInformation {
        view_distance: i8,
        options: ClientInformationOptions,
    },
    /// `ping_request` — client-initiated play-phase latency probe whose
    /// server `pong_response` echo supplies real RTT telemetry.
    PingRequest(i64),
    /// Versioned Play C2S plugin/custom payload.
    SendCustomPayload {
        channel: String,
        payload: Vec<u8>,
    },
}

/// The 1.21.1 id table the selector projections read block/item membership
/// from — built once, never a table of names.
pub(in crate::live_session) fn protocol_table() -> &'static megu_proto::ProtocolTable {
    static TABLE: OnceLock<megu_proto::ProtocolTable> = OnceLock::new();
    TABLE.get_or_init(megu_proto::ProtocolTable::v767_builtin)
}

/// `client_information` view distance announced when a connect site has
/// no settings screen to ask — offline fixtures and the bare
/// [`LiveSession::connect`] entry point. Windowed connects pass the
/// settings value through `connect_with_paths_and_auth` instead.
pub const CONNECT_VIEW_DISTANCE: i8 = 10;

/// Backlog entries whose newer counterpart supersedes the older queued
/// packet. Chunk/light/unload keys are per column, entity-move keys per id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PendingKey {
    ChunkData(i32, i32),
    LightUpdate(i32, i32),
    UnloadChunk(i32, i32),
    EntityMove(i32),
}

fn pending_key(msg: &WorkerMessage) -> Option<PendingKey> {
    match msg {
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::ChunkData(chunk))) => {
            Some(PendingKey::ChunkData(chunk.cx, chunk.cz))
        }
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::UpdateLight {
            cx, cz, ..
        })) => Some(PendingKey::LightUpdate(*cx, *cz)),
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::UnloadChunk { cx, cz })) => {
            Some(PendingKey::UnloadChunk(*cx, *cz))
        }
        WorkerMessage::Play(ClientPlayEvent::Play(
            PlayEvent::MoveEntityPos { eid, .. } | PlayEvent::MoveEntityPosRot { eid, .. },
        )) => Some(PendingKey::EntityMove(*eid)),
        _ => None,
    }
}

fn is_chunk_worker_message(msg: &WorkerMessage) -> bool {
    matches!(
        msg,
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::ChunkData(_)))
    )
}

fn entity_move_parts(msg: &WorkerMessage) -> Option<(i32, [f64; 3], Option<(f32, f32)>, bool)> {
    match msg {
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
            eid,
            dx,
            dy,
            dz,
            on_ground,
        })) => Some((*eid, [*dx, *dy, *dz], None, *on_ground)),
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPosRot {
            eid,
            dx,
            dy,
            dz,
            yaw,
            pitch,
            on_ground,
        })) => Some((*eid, [*dx, *dy, *dz], Some((*yaw, *pitch)), *on_ground)),
        _ => None,
    }
}

/// Fold a superseded relative entity move into the newer one. Relative
/// deltas are exact multiples of 1/4096 (wire fixed point), so summing them
/// reproduces the sequential accumulation bit-for-bit.
fn merge_entity_move(old: WorkerMessage, new: WorkerMessage) -> WorkerMessage {
    let Some((_, old_delta, old_rot, _)) = entity_move_parts(&old) else {
        return new;
    };
    let Some((eid, new_delta, new_rot, on_ground)) = entity_move_parts(&new) else {
        return new;
    };
    let delta = [
        old_delta[0] + new_delta[0],
        old_delta[1] + new_delta[1],
        old_delta[2] + new_delta[2],
    ];
    match new_rot.or(old_rot) {
        Some((yaw, pitch)) => WorkerMessage::Play(ClientPlayEvent::Play(
            PlayEvent::MoveEntityPosRot {
                eid,
                dx: delta[0],
                dy: delta[1],
                dz: delta[2],
                yaw,
                pitch,
                on_ground,
            },
        )),
        None => WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
            eid,
            dx: delta[0],
            dy: delta[1],
            dz: delta[2],
            on_ground,
        })),
    }
}

/// Coalescing backlog between the socket worker and the render thread.
/// Superseded entries are tombstoned in O(1) instead of scanning the deque;
/// `keys` maps each coalescable key to its live slot index, and the vector
/// compacts amortized-O(1) as the head advances.
struct PendingQueue {
    slots: Vec<Option<WorkerMessage>>,
    head: usize,
    keys: HashMap<PendingKey, usize>,
    live: usize,
    chunks: usize,
}

impl PendingQueue {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            head: 0,
            keys: HashMap::new(),
            live: 0,
            chunks: 0,
        }
    }

    fn len(&self) -> usize {
        self.live
    }

    fn is_empty(&self) -> bool {
        self.live == 0
    }

    fn chunks(&self) -> usize {
        self.chunks
    }

    fn take_index(&mut self, idx: usize) -> Option<WorkerMessage> {
        let msg = self.slots.get_mut(idx)?.take()?;
        self.live = self.live.saturating_sub(1);
        if is_chunk_worker_message(&msg) {
            self.chunks = self.chunks.saturating_sub(1);
        }
        Some(msg)
    }

    fn remove_key(&mut self, key: PendingKey) -> Option<WorkerMessage> {
        let idx = self.keys.remove(&key)?;
        self.take_index(idx)
    }

    fn append(&mut self, msg: WorkerMessage) {
        let idx = self.slots.len();
        if let Some(key) = pending_key(&msg) {
            self.keys.insert(key, idx);
        }
        if is_chunk_worker_message(&msg) {
            self.chunks += 1;
        }
        self.live += 1;
        self.slots.push(Some(msg));
    }

    fn unregister_entity_move(&mut self, eid: i32) {
        self.keys.remove(&PendingKey::EntityMove(eid));
    }

    fn note_barrier(&mut self, msg: &WorkerMessage) {
        match msg {
            WorkerMessage::Play(ClientPlayEvent::Play(
                PlayEvent::AddEntity { eid, .. }
                | PlayEvent::TeleportEntity { eid, .. }
                | PlayEvent::MoveEntityRot { eid, .. },
            )) => self.unregister_entity_move(*eid),
            WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::RemoveEntities {
                eids,
            })) => {
                for eid in eids {
                    self.unregister_entity_move(*eid);
                }
            }
            WorkerMessage::Play(ClientPlayEvent::Play(
                PlayEvent::JoinGame { .. } | PlayEvent::Respawn { .. },
            ))
            | WorkerMessage::Respawn { .. } => {
                self.keys
                    .retain(|key, _| !matches!(key, PendingKey::EntityMove(_)));
            }
            _ => {}
        }
    }

    fn push(&mut self, mut msg: WorkerMessage) {
        match pending_key(&msg) {
            Some(PendingKey::ChunkData(cx, cz)) => {
                // A fresh column supersedes earlier queued column/light
                // payloads for the same coordinates; an intervening unload
                // stays ordered ahead of it.
                self.remove_key(PendingKey::ChunkData(cx, cz));
                self.remove_key(PendingKey::LightUpdate(cx, cz));
            }
            Some(PendingKey::LightUpdate(cx, cz)) => {
                self.remove_key(PendingKey::LightUpdate(cx, cz));
            }
            Some(PendingKey::UnloadChunk(cx, cz)) => {
                self.remove_key(PendingKey::ChunkData(cx, cz));
                self.remove_key(PendingKey::LightUpdate(cx, cz));
                self.remove_key(PendingKey::UnloadChunk(cx, cz));
            }
            Some(PendingKey::EntityMove(eid)) => {
                if let Some(old) = self.remove_key(PendingKey::EntityMove(eid)) {
                    msg = merge_entity_move(old, msg);
                }
            }
            None => self.note_barrier(&msg),
        }
        self.append(msg);
    }

    fn push_front(&mut self, msg: WorkerMessage) {
        let key = pending_key(&msg);
        let chunk = is_chunk_worker_message(&msg);
        if self.head > 0 {
            self.head -= 1;
            let idx = self.head;
            self.slots[idx] = Some(msg);
            // A newer message with the same coalescing key may already own
            // the map entry (the popped one was detached by a barrier); do
            // not let the older packet steal it back.
            if let Some(key) = key {
                self.keys.entry(key).or_insert(idx);
            }
        } else {
            self.slots.insert(0, Some(msg));
            for idx in self.keys.values_mut() {
                *idx += 1;
            }
            if let Some(key) = key {
                self.keys.entry(key).or_insert(0);
            }
        }
        if chunk {
            self.chunks += 1;
        }
        self.live += 1;
    }

    fn pop_front(&mut self) -> Option<WorkerMessage> {
        loop {
            if self.head >= self.slots.len() {
                self.slots.clear();
                self.head = 0;
                self.keys.clear();
                return None;
            }
            let idx = self.head;
            self.head += 1;
            let Some(msg) = self.slots[idx].take() else {
                continue;
            };
            self.live = self.live.saturating_sub(1);
            if is_chunk_worker_message(&msg) {
                self.chunks = self.chunks.saturating_sub(1);
            }
            if let Some(key) = pending_key(&msg) {
                if self.keys.get(&key) == Some(&idx) {
                    self.keys.remove(&key);
                }
            }
            self.maybe_compact();
            return Some(msg);
        }
    }

    fn maybe_compact(&mut self) {
        if self.live == 0 {
            self.slots.clear();
            self.head = 0;
            self.keys.clear();
            return;
        }
        if self.head >= 128 && self.head.saturating_mul(2) >= self.slots.len() {
            self.slots.drain(..self.head);
            self.head = 0;
            self.keys.clear();
            for (idx, slot) in self.slots.iter().enumerate() {
                if let Some(msg) = slot {
                    if let Some(key) = pending_key(msg) {
                        self.keys.insert(key, idx);
                    }
                }
            }
        }
    }
}

const PENDING_CAP: usize = 32_768;
const CHUNK_ACK_PAUSE_THRESHOLD: usize = 32;
const CHUNK_ACK_RESUME_THRESHOLD: usize = 16;
const CHUNK_ACK_RESUME_BACKLOG: usize = 256;
const CHUNK_ACK_MAX_DEFER: Duration = Duration::from_secs(2);
/// Total backlog range over which `ChunkBatchReceived` is smoothly scaled
/// from the vanilla desired rate down to one chunk per tick.
const CHUNK_BACKLOG_SOFT_LOW: usize = 64;
const CHUNK_BACKLOG_SOFT_HIGH: usize = 1024;

/// Real end-to-end backpressure for `ChunkBatchReceived`: keep the vanilla
/// desired chunks/tick while the net→render backlog is quiet, then scale
/// linearly down to one chunk/tick at the high-water mark so the server
/// naturally throttles instead of tripping `PENDING_CAP`.
fn chunk_batch_received_rate(desired: f32, pending_len: usize) -> f32 {
    let desired = desired.clamp(1.0, 64.0);
    if pending_len <= CHUNK_BACKLOG_SOFT_LOW {
        return desired;
    }
    let span = (CHUNK_BACKLOG_SOFT_HIGH - CHUNK_BACKLOG_SOFT_LOW) as f32;
    let excess = ((pending_len - CHUNK_BACKLOG_SOFT_LOW) as f32 / span).clamp(0.0, 1.0);
    (desired * (1.0 - excess)).clamp(1.0, 64.0)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::live_session) fn run_worker(
    host: String,
    port: u16,
    username: String,
    version: String,
    login_uuid: [u8; 16],
    auth: OnlineAuthOptions,
    tx: SyncSender<WorkerMessage>,
    rx: Receiver<WorkerCommand>,
    view_distance: i8,
    client_information: ClientInformationOptions,
) {
    let result = run_connection(
        &host,
        port,
        &username,
        &version,
        login_uuid,
        auth,
        &tx,
        rx,
        view_distance,
        client_information,
    );
    if let Err(error) = result {
        let _ = tx.send(WorkerMessage::Closed(error));
    }
}

/// Best-effort `data_kept` for a decoded `respawn`: the typed `PlayEvent`
/// envelope does not carry the packet byte, so the worker mirrors vanilla's
/// two producers — a dimension move keeps everything (`KEEP_ALL_DATA`),
/// while a respawn that recreates the player never sets
/// `KEEP_TRACKED_DATA` and only keeps attribute modifiers when the server
/// asked for them.
pub(in crate::live_session) fn respawn_data_kept(
    previous: Option<&DimensionMeta>,
    next: &DimensionMeta,
) -> u8 {
    if previous.is_some_and(|prev| prev == next) {
        RESPAWN_KEEP_ATTRIBUTES
    } else {
        RESPAWN_KEEP_ALL
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::live_session) fn run_connection(
    host: &str,
    port: u16,
    username: &str,
    version: &str,
    login_uuid: [u8; 16],
    auth: OnlineAuthOptions,
    tx: &SyncSender<WorkerMessage>,
    rx: Receiver<WorkerCommand>,
    view_distance: i8,
    client_information: ClientInformationOptions,
) -> Result<(), String> {
    let protocol = megu_client::cli::parse_mc_version(version)?;
    // The resolver is the seam that also names the connected peer: the
    // `VCFG` voice notice carries only the relay's UDP port, so the session
    // needs the host it actually reached. `connect_resolved_with_info` hands
    // its own resolver the `(host, port)` pair and connects to the returned
    // slice in order, so the first candidate is the peer it prefers.
    let mut resolved_peer: Option<SocketAddr> = None;
    let (mut client, _) = ProtocolClient::connect_resolved_with_info(
        host,
        port,
        username,
        login_uuid,
        view_distance,
        Duration::from_secs(8),
        protocol,
        |host, port| {
            let addrs = megu_proto::resolve_server_address(host, port)
                .map_err(|error| error.to_string())?;
            resolved_peer = addrs.first().copied();
            Ok(addrs)
        },
        auth,
        client_information,
    )?;
    // GPU session owns the sink and spatial world. Prevent any global
    // headless audio configuration from creating a second active playback.
    client.audio = None;
    if let Some(addr) = resolved_peer {
        if tx.send(WorkerMessage::ServerPeer(addr)).is_err() {
            return Ok(());
        }
    }
    if tx.send(WorkerMessage::Connected).is_err() {
        return Ok(());
    }
    let mut last_input: Option<(PlayerMovement, bool)> = None;
    // `LocalPlayer.isPassenger()` drives which movement packet the tick sends:
    // a seated player reports look only, because the seat owns its position.
    let mut seated = false;
    let mut last_send = Instant::now();
    // Vanilla 1.21.1 `ChunkBatchSizeCalculator`: track per-batch decode time so
    // `chunk_batch_received` scales up to 64 chunks/tick during fast flight
    // instead of latching to 1 chunk/tick after a small batch.
    let mut chunk_batch_start: Option<Instant> = None;
    let mut chunk_batch_ns_per_chunk: f64 = 2_000_000.0;
    let mut chunk_batch_samples: u32 = 1;
    // Last spawn dimension seen on the wire, used only to approximate the
    // `respawn` `data_kept` byte the typed event drops.
    let mut last_dimension: Option<DimensionMeta> = None;
    // Last `ClientLevelData.is_flat` seen on the wire, forwarded to the
    // session only on change — it gates the renderer's flat-world sky.
    let mut last_world_flat: Option<bool> = None;
    // The protocol loop must never block on render-thread backpressure:
    // keep-alive and chunk-batch acknowledgements are written at read time,
    // so a stalled render side (atlas/pipeline compile during join) would
    // otherwise freeze reads long enough for the server to kick us with a
    // chunk-batch-ack timeout. Forwarding therefore goes through a bounded
    // overflow queue instead of a blocking channel send.
    let mut pending = PendingQueue::new();
    // Strict 1:1 queue of deferred `ChunkBatchFinished` acknowledgements:
    // overwriting into a single `Option` would leave server `ChunkFeedback::unacked`
    // permanently >= 1 and trigger `chunk batch acknowledgement timeout` (15 s).
    let mut deferred_chunk_acks: VecDeque<(f32, Instant)> = VecDeque::new();
    let enqueue = |pending: &mut PendingQueue, msg: WorkerMessage| -> Result<(), String> {
        if pending.is_empty() {
            match tx.try_send(msg) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(msg)) => pending.push(msg),
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        } else {
            pending.push(msg);
        }
        if pending.len() > PENDING_CAP {
            return Err("render thread stalled: net→render backlog exceeded cap".to_string());
        }
        Ok(())
    };
    loop {
        while let Some(msg) = pending.pop_front() {
            match tx.try_send(msg) {
                Ok(()) => {}
                Err(TrySendError::Full(msg)) => {
                    pending.push_front(msg);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
        // True main-thread backpressure: resume deferred chunk-batch acks 1:1
        // once chunk backlog drains below the low-water mark, or before the
        // server's 15 s `ACK_TIMEOUT` can fire (with minimum desired rate `1.0`).
        while let Some(&(desired, queued_at)) = deferred_chunk_acks.front() {
            if pending.chunks() < CHUNK_ACK_RESUME_THRESHOLD
                && pending.len() < CHUNK_ACK_RESUME_BACKLOG
            {
                deferred_chunk_acks.pop_front();
                let paced = chunk_batch_received_rate(desired, pending.len());
                client.send_chunk_batch_received(paced)?;
            } else if queued_at.elapsed() >= CHUNK_ACK_MAX_DEFER {
                deferred_chunk_acks.pop_front();
                client.send_chunk_batch_received(1.0)?;
            } else {
                break;
            }
        }
        loop {
            match rx.try_recv() {
                Ok(WorkerCommand::Movement {
                    movement,
                    on_ground,
                }) => {
                    last_input = Some((movement, on_ground));
                }
                Ok(WorkerCommand::Chat(message)) => {
                    client.send_chat_message(&message)?;
                }
                Ok(WorkerCommand::CommandSuggestion {
                    transaction_id,
                    text,
                }) => {
                    client.send_command_suggestion(transaction_id, &text)?;
                }
                Ok(WorkerCommand::UseItem {
                    hand,
                    sequence,
                    yaw,
                    pitch,
                }) => {
                    client.send_use_item(hand, sequence, yaw, pitch)?;
                }
                Ok(WorkerCommand::UseItemOn {
                    hand,
                    pos,
                    face,
                    cursor,
                    inside,
                    sequence,
                }) => {
                    client.send_use_item_on(hand, pos, face, cursor, inside, sequence)?;
                }
                Ok(WorkerCommand::PlayerAction {
                    status,
                    pos,
                    face,
                    sequence,
                }) => {
                    client.send_player_action(status, pos, face, sequence)?;
                }
                Ok(WorkerCommand::Swing { hand }) => {
                    client.send_swing(hand)?;
                }
                Ok(WorkerCommand::ContainerClick {
                    window_id,
                    state_id,
                    slot,
                    button,
                    mode,
                    changed,
                    carried,
                }) => {
                    let borrowed: Vec<(i16, &[u8])> = changed
                        .iter()
                        .map(|(slot, item)| (*slot, item.as_slice()))
                        .collect();
                    client.send_container_click(
                        window_id, state_id, slot, button, mode, &borrowed, &carried,
                    )?;
                }
                Ok(WorkerCommand::ContainerButtonClick {
                    container_id,
                    button_id,
                }) => {
                    client.send_container_button_click(container_id, button_id)?;
                }
                Ok(WorkerCommand::ContainerClose { window_id }) => {
                    client.send_container_close(window_id)?;
                }
                Ok(WorkerCommand::RenameItem(name)) => {
                    client.send_rename_item(&name)?;
                }
                Ok(WorkerCommand::SelectTrade { index }) => {
                    client.send_select_trade(index)?;
                }
                Ok(WorkerCommand::SetBeacon { primary, secondary }) => {
                    client.send_set_beacon(primary, secondary)?;
                }
                Ok(WorkerCommand::ContainerSlotStateChanged {
                    slot_id,
                    window_id,
                    state,
                }) => {
                    client.send_container_slot_state_changed(slot_id, window_id, state)?;
                }
                Ok(WorkerCommand::SeenAdvancements { tab }) => {
                    client.send_seen_advancements(tab.as_deref())?;
                }
                Ok(WorkerCommand::PlaceRecipe {
                    window_id,
                    recipe,
                    make_all,
                }) => {
                    client.send_place_recipe(window_id, &recipe, make_all)?;
                }
                Ok(WorkerCommand::RecipeBookChangeSettings {
                    book_type,
                    open,
                    filtering,
                }) => {
                    client.send_recipe_book_change_settings(book_type, open, filtering)?;
                }
                Ok(WorkerCommand::RecipeBookSeenRecipe { recipe }) => {
                    client.send_recipe_book_seen_recipe(&recipe)?;
                }
                Ok(WorkerCommand::ClientCommand { action }) => {
                    client.send_client_command(action)?;
                }
                Ok(WorkerCommand::Interact {
                    target,
                    action,
                    at,
                    hand,
                    sneaking,
                }) => {
                    client.send_interact(target, action, at, hand, sneaking)?;
                }
                Ok(WorkerCommand::SetCarriedItem { slot }) => {
                    client.send_set_carried_item(slot)?;
                }
                Ok(WorkerCommand::PlayerCommand {
                    entity_id,
                    action,
                    jump_boost,
                }) => {
                    client.send_player_command(entity_id, action, jump_boost)?;
                }
                Ok(WorkerCommand::PlayerAbilities { flags }) => {
                    client.send_player_abilities(flags)?;
                }
                Ok(WorkerCommand::ReleaseUseItem) => client.send_release_use_item()?,
                Ok(WorkerCommand::RideSeat { seated: now_seated }) => seated = now_seated,
                Ok(WorkerCommand::MoveVehicle {
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                }) => client.send_move_vehicle(x, y, z, yaw, pitch)?,
                Ok(WorkerCommand::PaddleBoat { left, right }) => {
                    client.send_paddle_boat(left, right)?
                }
                Ok(WorkerCommand::PickItem { slot }) => client.send_pick_item(slot)?,
                Ok(WorkerCommand::BlockEntityTagQuery {
                    transaction_id,
                    pos,
                }) => client.send_block_entity_tag_query(transaction_id, pos)?,
                Ok(WorkerCommand::CreativeModeSlot {
                    slot,
                    item_id,
                    count,
                }) => client.send_set_creative_mode_slot(slot, item_id, count)?,
                Ok(WorkerCommand::EditBook { slot, pages, title }) => {
                    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
                    client.send_edit_book(slot, &pages, title.as_deref())?;
                }
                Ok(WorkerCommand::UpdateSign {
                    pos,
                    is_front,
                    lines,
                }) => {
                    let payload = encode_sign_update_payload(pos, is_front, &lines);
                    client.send_raw(sign_update_packet_id(client.protocol_version), &payload)?;
                }
                Ok(WorkerCommand::SetCommandBlock {
                    pos,
                    command,
                    mode,
                    flags,
                }) => {
                    let payload = encode_set_command_block_payload(pos, &command, mode, flags);
                    client.send_raw(
                        set_command_block_packet_id(client.protocol_version),
                        &payload,
                    )?;
                }
                Ok(WorkerCommand::SetStructureBlock {
                    pos,
                    action,
                    mode,
                    name,
                    offset,
                    size,
                    mirror,
                    rotation,
                    metadata,
                    integrity,
                    seed,
                    flags,
                }) => {
                    let payload = encode_set_structure_block_payload(
                        pos, action, mode, &name, offset, size, mirror, rotation, &metadata,
                        integrity, seed, flags,
                    );
                    client.send_raw(
                        set_structure_block_packet_id(client.protocol_version),
                        &payload,
                    )?;
                }
                Ok(WorkerCommand::SetJigsawBlock {
                    pos,
                    name,
                    target,
                    pool,
                    final_state,
                    joint,
                    selection_priority,
                    placement_priority,
                }) => {
                    let payload = encode_set_jigsaw_block_payload(
                        pos,
                        &name,
                        &target,
                        &pool,
                        &final_state,
                        &joint,
                        selection_priority,
                        placement_priority,
                    );
                    client.send_raw(
                        set_jigsaw_block_packet_id(client.protocol_version),
                        &payload,
                    )?;
                }
                Ok(WorkerCommand::JigsawGenerate {
                    pos,
                    levels,
                    keep_jigsaws,
                }) => {
                    let payload = encode_jigsaw_generate_payload(pos, levels, keep_jigsaws);
                    client
                        .send_raw(jigsaw_generate_packet_id(client.protocol_version), &payload)?;
                }
                Ok(WorkerCommand::ResourcePackResponse { uuid, status }) => {
                    client.send_resource_pack(uuid, status)?;
                }
                Ok(WorkerCommand::ClientInformation {
                    view_distance,
                    options,
                }) => {
                    let payload =
                        encode_client_information(view_distance, &options, client.protocol_version);
                    client.send_raw(
                        client_information_packet_id(client.protocol_version),
                        &payload,
                    )?;
                }
                Ok(WorkerCommand::PingRequest(id)) => {
                    client.send_ping_request(id)?;
                }
                Ok(WorkerCommand::SendCustomPayload { channel, payload }) => {
                    let wire = encode_custom_payload_body(&channel, &payload);
                    let packet_id = play_custom_payload_packet_id(client.protocol_version.number());
                    client.send_raw(packet_id, &wire)?;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if last_send.elapsed() >= Duration::from_millis(50) {
            if let Some((input, on_ground)) = last_input {
                let pose = input.pose;
                if seated {
                    // `LocalPlayer.tick` sends `ServerboundMovePlayerPacket.Rot`
                    // as a passenger: the mount owns the position
                    // (`Entity.positionRider`), so claiming one here would be a
                    // second writer the server has to correct.
                    client.send_player_rotation(pose.yaw, pose.pitch, on_ground)?;
                } else {
                    client.send_player_position_rotation(
                        pose.feet[0],
                        pose.feet[1],
                        pose.feet[2],
                        pose.yaw,
                        pose.pitch,
                        on_ground,
                    )?;
                }
                // The 767 float is Vanilla's left-positive impulse. Newer
                // protocols encode left/right flags from right-positive input.
                let sideways = if client.protocol_version.number() == 767 {
                    -input.strafe
                } else {
                    input.strafe
                };
                client.send_player_input(sideways, input.forward, input.jump, input.sneak)?;
            }
            last_send = Instant::now();
        }
        match client.recv_play_with_custom_channels(Duration::from_millis(20))? {
            Some(ClientPlayEvent::Play(PlayEvent::KeepAlive(id))) => client.send_keep_alive(id)?,
            Some(ClientPlayEvent::Play(PlayEvent::Ping(id))) => {
                // Server sync probes get their `pong` at read time like
                // keep-alives — a stalled render thread must never delay
                // them into a timeout kick. The event is still forwarded
                // so `apply_play` can record it.
                client.send_pong(id)?;
                enqueue(
                    &mut pending,
                    WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::Ping(id))),
                )?;
            }
            Some(ClientPlayEvent::Play(PlayEvent::CookieRequest(key))) => {
                // Answer play-phase `cookie_request` at read time from
                // `PlayClient::cookies` (which `record_play_state` already
                // updated on `StoreCookie`), then forward so `apply_play`
                // records it session-side too.
                client.send_cookie_response(&key)?;
                enqueue(
                    &mut pending,
                    WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::CookieRequest(key))),
                )?;
            }
            Some(ClientPlayEvent::Play(PlayEvent::ChunkBatchStart)) => {
                chunk_batch_start = Some(Instant::now());
            }
            Some(ClientPlayEvent::Play(PlayEvent::ChunkBatchFinished(count))) => {
                // Vanilla 1.21.1 `ChunkBatchSizeCalculator`: smooth per-chunk
                // receive/decode latency and request `25ms / avg_ns_per_chunk`
                // clamped to `[1.0, 64.0]` (never latching to `1.0` on a 1-chunk
                // trickle batch).
                if count > 0 {
                    if let Some(started) = chunk_batch_start.take() {
                        let sample = started.elapsed().as_nanos() as f64 / f64::from(count);
                        let clamped = sample.clamp(
                            chunk_batch_ns_per_chunk / 3.0,
                            chunk_batch_ns_per_chunk * 3.0,
                        );
                        let n = f64::from(chunk_batch_samples.min(49));
                        chunk_batch_ns_per_chunk =
                            (chunk_batch_ns_per_chunk * n + clamped) / (n + 1.0);
                        chunk_batch_samples = chunk_batch_samples.saturating_add(1);
                    }
                }
                let desired =
                    (25_000_000.0 / chunk_batch_ns_per_chunk.max(1.0)).clamp(1.0, 64.0) as f32;
                let paced = chunk_batch_received_rate(desired, pending.len());
                if pending.chunks() >= CHUNK_ACK_PAUSE_THRESHOLD
                    || pending.len() >= CHUNK_BACKLOG_SOFT_HIGH
                    || !deferred_chunk_acks.is_empty()
                {
                    // Render thread is already busy ingesting earlier chunk batches:
                    // queue this batch's 1:1 ack so localhost singleplayer cannot
                    // flood past PENDING_CAP while never dropping an ack.
                    deferred_chunk_acks.push_back((paced.min(8.0), Instant::now()));
                } else {
                    client.send_chunk_batch_received(paced)?;
                }
            }
            Some(ClientPlayEvent::Play(PlayEvent::Teleport(ref teleport))) => {
                let previous_pose = last_input.map(|(movement, _)| movement.pose);
                let pose = PlayerPose::from_teleport(teleport, previous_pose);
                client.send_accept_teleportation(
                    teleport.teleport_id,
                    pose.feet,
                    pose.yaw,
                    pose.pitch,
                    false,
                )?;
                enqueue(
                    &mut pending,
                    WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::Teleport(
                        teleport.clone(),
                    ))),
                )?;
                last_input = Some((
                    PlayerMovement {
                        pose,
                        strafe: 0.0,
                        forward: 0.0,
                        jump: false,
                        sneak: false,
                    },
                    last_input.map(|(_, on_ground)| on_ground).unwrap_or(false),
                ));
            }
            Some(ClientPlayEvent::Play(PlayEvent::Disconnect(reason))) => return Err(reason),
            Some(ClientPlayEvent::Play(event @ PlayEvent::JoinGame { .. })) => {
                if let PlayEvent::JoinGame { dimension, .. } = &event {
                    last_dimension = Some(dimension.clone());
                }
                enqueue(
                    &mut pending,
                    WorkerMessage::Play(ClientPlayEvent::Play(event)),
                )?;
            }
            Some(ClientPlayEvent::Play(event @ PlayEvent::Respawn { .. })) => {
                let data_kept = match &event {
                    PlayEvent::Respawn { dimension, .. } => {
                        respawn_data_kept(last_dimension.as_ref(), dimension)
                    }
                    _ => RESPAWN_KEEP_ALL,
                };
                if let PlayEvent::Respawn { dimension, .. } = &event {
                    last_dimension = Some(dimension.clone());
                }
                enqueue(
                    &mut pending,
                    WorkerMessage::Respawn {
                        event: ClientPlayEvent::Play(event),
                        data_kept,
                    },
                )?;
            }
            Some(ClientPlayEvent::Play(PlayEvent::SystemChat { text, overlay })) => {
                // The styled component rides the client's bounded `chat_events`
                // side channel, and its front entry *is* this packet: the
                // play-event decoder ingests the component while it decodes the
                // same frame. Pairing them here keeps the display side to one
                // ordered stream instead of reconciling two.
                let component = client
                    .chat_events
                    .pop_front()
                    .filter(|event| event.overlay == overlay);
                enqueue(
                    &mut pending,
                    WorkerMessage::ChatLine {
                        text,
                        overlay,
                        component_nbt: component.map(|event| event.nbt_bytes).unwrap_or_default(),
                    },
                )?;
            }
            Some(event) => enqueue(&mut pending, WorkerMessage::Play(event))?,
            None => {}
        }
        // Any `system_chat` component whose event was consumed elsewhere (an
        // overlay line already paired, or a frame that produced no event) still
        // leaves the deque; keeping it would pair the next chat line with a
        // stale component.
        client.chat_events.clear();
        for event in client.sound_events.drain(..) {
            enqueue(&mut pending, WorkerMessage::Sound(event))?;
        }
        for event in client.stop_sound_events.drain(..) {
            enqueue(
                &mut pending,
                WorkerMessage::StopSound(event),
            )?;
        }
        if last_world_flat != Some(client.is_flat) {
            last_world_flat = Some(client.is_flat);
            enqueue(
                &mut pending,
                WorkerMessage::WorldFlat(client.is_flat),
            )?;
        }
    }
}

/// `client_information` C2S packet id for the negotiated protocol:
/// `0x0a` on the 1.21.x table (`proto/src/data_v767.rs`), `0x0e` on
/// 26.3 (`data_v777.rs`).
pub(in crate::live_session) fn client_information_packet_id(
    version: megu_proto::ProtocolVersion,
) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x0e,
        _ => 0x0a,
    }
}

/// `ClientInformation` packet body — the same field order
/// `megu_client::protocol::build_client_information` emits, but with the
/// options the vanilla sub-screens own instead of its constants.
pub(in crate::live_session) fn encode_client_information(
    view_distance: i8,
    options: &ClientInformationOptions,
    version: megu_proto::ProtocolVersion,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    write_string(&mut out, &options.language);
    out.push(view_distance as u8);
    write_varint(&mut out, options.chat_visibility);
    out.push(u8::from(options.chat_colors));
    out.push(options.skin_parts);
    write_varint(&mut out, options.main_hand);
    out.push(0); // enable_text_filtering
    out.push(u8::from(options.allow_server_listings));
    if version.capabilities().split_particle_status {
        write_varint(&mut out, 0); // particle_status: all (1.21.2+)
    }
    out
}

impl LiveSession {
    pub fn connect(host: String, port: u16, username: String, version: String) -> Self {
        Self::connect_with_paths(host, port, username, version, SessionPaths::default())
    }

    /// Connect like [`Self::connect`], carrying the launcher's asset paths
    /// (`--gameDir`/`--assetsDir`/`--assetIndex`/`--version`/
    /// `--resourcePackDir`) into the sound library and texture discovery.
    pub fn connect_with_paths(
        host: String,
        port: u16,
        username: String,
        version: String,
        paths: SessionPaths,
    ) -> Self {
        Self::connect_with_paths_and_auth(
            host,
            port,
            username,
            version,
            paths,
            None,
            None,
            CONNECT_VIEW_DISTANCE,
            ClientInformationOptions::default(),
        )
    }

    /// [`Self::connect_with_paths`] with the launcher's online-mode
    /// credentials forwarded to the worker's encryption-response path:
    /// `access_token` (`--accessToken`, [`SecretString`]-wrapped at the
    /// CLI) plus the account `--uuid` used both as the session-join
    /// `selectedProfile` and — only when a token is actually present —
    /// the login-start UUID. Offline joins keep `offline_uuid(username)`
    /// exactly as before. The token is moved straight into
    /// [`OnlineAuthOptions`]; it is never logged or exposed on `self`.
    /// `view_distance` is the `client_information` value announced at
    /// login — pass the live settings-screen distance so
    /// [`Self::resend_client_information`] compares against what the
    /// server actually heard.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_paths_and_auth(
        host: String,
        port: u16,
        username: String,
        version: String,
        paths: SessionPaths,
        access_token: Option<SecretString>,
        account_uuid: Option<String>,
        view_distance: i8,
        client_information: ClientInformationOptions,
    ) -> Self {
        let auth = OnlineAuthOptions {
            access_token: access_token
                .filter(|token| token.is_present())
                .map(|token| token.reveal().to_owned()),
            profile_uuid: account_uuid.as_deref().and_then(|raw| parse_uuid(raw).ok()),
            ..OnlineAuthOptions::default()
        };
        let login_uuid = match (auth.access_token.is_some(), auth.profile_uuid) {
            (true, Some(uuid)) => uuid,
            _ => offline_uuid(&username),
        };
        let (tx, incoming) = mpsc::sync_channel(1024);
        let (outgoing, rx) = mpsc::sync_channel(8);
        let worker_client_information = client_information.clone();
        let login_username = username.clone();
        std::thread::spawn(move || {
            run_worker(
                host,
                port,
                username,
                version,
                login_uuid,
                auth,
                tx,
                rx,
                view_distance,
                worker_client_information,
            )
        });
        let mut session =
            Self::with_channels_and_sink(incoming, outgoing, AudioSinkKind::Auto, paths);
        // `LocalPlayer`'s skin/slim parity key — the same uuid the worker
        // put on the wire at login.
        session.local_player_uuid = Some(login_uuid);
        session.local_player_name = login_username;
        session.client_view_distance = view_distance;
        // The configuration-phase packet already announced these exact
        // values (vanilla's login-finished `client_information`), so the
        // session's dedup baseline matches what the server heard — no
        // redundant play-phase re-announce on `Connected`.
        session.client_information_options = client_information;
        session.adopt_installed_item_use_facts();
        session.adopt_installed_firework_facts();
        session
    }

    /// Offline live-session fixture with deterministic null audio output.
    /// Accepts the same chunk, block and sound events as the network path.
    pub fn offline_with_null_audio() -> Self {
        Self::offline_with_paths(SessionPaths::default())
    }

    /// [`Self::offline_with_null_audio`] carrying launcher asset paths —
    /// the display-free way tests prove `--assetsDir`/`--assetIndex` and
    /// `--gameDir` JAR discovery reach the session.
    pub fn offline_with_paths(paths: SessionPaths) -> Self {
        let (tx, incoming) = mpsc::sync_channel(256);
        let (outgoing, command_rx) = mpsc::sync_channel(8);
        let mut session =
            Self::with_channels_and_sink(incoming, outgoing, AudioSinkKind::Null, paths);
        session._offline_sender = Some(tx);
        session.offline_command_receiver = Some(command_rx);
        session
    }

    pub(in crate::live_session) fn with_channels_and_sink(
        incoming: Receiver<WorkerMessage>,
        outgoing: SyncSender<WorkerCommand>,
        sink: AudioSinkKind,
        paths: SessionPaths,
    ) -> Self {
        let hw_caps = detect_host_hardware_caps();
        let compute_strategy = select_compute_strategy(&hw_caps);
        // Seed the autotuner with the strategy's static kernel preference;
        // `record_frame_and_refresh_compact_debug_hud` feeds it real frame WORK times.
        let kernel_autotuner =
            KernelAutotuner::new(if compute_strategy.prefer_lut_over_recompute() {
                ComputeKernelMode::LutBatch
            } else {
                ComputeKernelMode::RecomputeSwar
            });
        // The session dispatches under the seeded mode until the first
        // challenger probe flips `executed_kernel_mode` for one poll.
        let seeded_kernel_mode = kernel_autotuner.selected_mode();
        // The unified plan + client domain projections are resolved once
        // at connect and refreshed on every `apply_compute_strategy` push.
        let unified_plan = build_unified_optimization_plan(
            &detect_universal_hardware_profile(),
            Some(kernel_autotuner.selected_mode()),
        );
        let domain_hints = ClientDomainHints::for_plan(&unified_plan);
        let vfx = ClientVfxHost::new(GpuPipelineKind::Classic);
        let tactile_tier = vfx.budget_tier();
        let tactile_config = TactileEffectsConfig::default();
        let blocks = if let Some(game_dir) = paths.game_dir.as_deref() {
            let blocks_json = crate::vanilla_bootstrap::discover_local_server_blocks(game_dir);
            BlockTable::load_for_game_dir(game_dir, blocks_json.as_deref())
        } else {
            BlockTable::load(None)
        };
        let world = WorldState::new(DimensionMeta::default(), blocks);
        let acoustic_world = WorldAcousticSnapshot::new(&world);
        // Launcher `--assetsDir`/`--assetIndex` win over env fallbacks; when
        // omitted, default to the 1.21.1 asset index ("17") and probe local
        // Minecraft asset trees so real OGG sounds load automatically.
        let resolved_index_id = paths
            .asset_index
            .clone()
            .or_else(|| std::env::var("MEGU_ASSET_INDEX").ok())
            .unwrap_or_else(|| "17".to_string());
        let resolved_assets_dir = paths
            .assets_dir
            .clone()
            .or_else(|| std::env::var_os("MEGU_ASSETS_DIR").map(Into::into))
            .or_else(|| {
                crate::vanilla_bootstrap::discover_local_assets_dir(&resolved_index_id, &paths)
            });
        let resolved_asset_index = Some(resolved_index_id);
        let mut audio = AudioRuntime::new(&AudioSessionConfig {
            sink,
            assets_dir: resolved_assets_dir.clone(),
            asset_index: resolved_asset_index.clone(),
            game_dir: paths.game_dir.clone(),
            max_volume_cap: 1.0,
            max_concurrent_same_sound: 8,
            subtitle_path: None,
            subtitles_to_stderr: false,
        });
        audio.mixer.set_world(Box::new(acoustic_world.clone()));
        Self {
            incoming,
            outgoing,
            outgoing_cmd_drops: std::cell::Cell::new(0),
            _offline_sender: None,
            offline_command_receiver: None,
            last_movement_on_ground: None,
            status: SessionStatus::Connecting,
            replay_ring: crate::replay_ring::PacketReplayRing::default(),
            replay_started: Instant::now(),
            world,
            audio,
            acoustic_world,
            entity_positions: BTreeMap::new(),
            experience_orb_values: BTreeMap::new(),
            entity_rigs: BTreeMap::new(),
            unclassified_entity_types: BTreeMap::new(),
            unclassified_entity_spawns: 0,
            entity_equipment: BTreeMap::new(),
            entity_metadata: BTreeMap::new(),
            entity_motion: BTreeMap::new(),
            entity_motion_accumulator: 0.0,
            physics_clock_active: false,
            mob_effects: BTreeMap::new(),
            sneaking: false,
            sprinting: false,
            sprint_trigger_time: 0,
            forward_held: false,
            last_collided_horizontal: false,
            physics_state: PlayerPhysicsState::default(),
            physics_accumulator: 0.0,
            start_elytra_requested: false,
            prev_pose: None,
            prev_eye_height: 1.62,
            prev_walk_bob_phase: 0.0,
            was_on_ground: false,
            was_submerged: false,
            walk_dist: 0.0,
            next_step_dist: 0.0,
            fall_velocity_y: 0.0,
            walk_bob_phase: 0.0,
            walk_distance: 0.0,
            prev_walk_distance: 0.0,
            stride_distance: 0.0,
            prev_stride_distance: 0.0,
            eye_height: 1.62,
            status_effect_accumulator: 0.0,
            mining: MiningState::default(),
            crack_decals: BTreeMap::new(),
            item_use: ItemUseState::default(),
            swinging: false,
            swing_time: 0,
            attack_anim: 0.0,
            o_attack_anim: 0.0,
            // `Player.attackStrengthTicker` mirrored as the charge fraction a
            // full attack has (`1.0` = ready) and the `ATTACK_SPEED` it is
            // scaled by. Both are advanced only by the 20 Hz physics tick:
            // `attack_speed` is re-resolved from the synced attribute there,
            // so `4.0` is vanilla's bare-handed registry default until the
            // first tick runs.
            attack_cooldown: 1.0,
            attack_speed: 4.0,
            hurt_flash_alpha: 0.0,
            auto_jump: false,
            simulation_distance: 12,
            prioritize_chunk_updates: 0,
            ticks_frozen: 0,
            local_hurt: None,
            thunder_flash: 0.0,
            screen_effects: megu_ui::screen_effects::ScreenEffectsState::default(),
            ambient_bgm_clock: 600.0,
            music_manager: MusicManager::new(0),
            music_credits: false,
            menu_music_accumulator: 0.0,
            subtitle_translations: RefCell::new(None),
            riding_vehicle: None,
            ride_seat_offset: [0.0; 3],
            ride_setbacks: 0,
            mount_corrections: 0,
            sleeping: false,
            looking_at_entity: None,
            open_screen: None,
            custom_payload_inbox: CustomPayloadInbox::default(),
            claims_s2c_queue: RefCell::new(VecDeque::new()),
            claims_server_announced: false,
            claims_s2c_frames_rejected: 0,
            voice_config: None,
            voice_config_frames_rejected: 0,
            server_peer_ip: None,
            crafter_disabled_slots: BTreeMap::new(),
            container_properties: BTreeMap::new(),
            player_abilities: LivePlayerAbilities::default(),
            server_resource_packs: VecDeque::new(),
            last_server_ping: None,
            server_cookies: BTreeMap::new(),
            last_cookie_request: None,
            ghost_recipe: None,
            recipe_book: RecipeBookClientState::default(),
            player_look_at_target: None,
            pending_ping_probe: None,
            last_ping_probe_at: Instant::now(),
            ping_probe_nonce: 0,
            pong_rtt_ms: None,
            chunk_batch_started_at: None,
            chunk_batch_last_ms: None,
            client_view_distance: 10,
            client_information_options: ClientInformationOptions::default(),
            client_information_dirty: false,
            chat_history_limit: 100,
            scoreboard: LiveScoreboard::default(),
            player_info: BTreeMap::new(),
            boss_bars: BTreeMap::new(),
            title_times: None,
            title_text_nbt: None,
            subtitle_text_nbt: None,
            title_text: None,
            subtitle_text: None,
            title_revision: 0,
            looking_at_block: None,
            looking_at_hud: None,
            actionbar_nbt: None,
            pending_transfer: None,
            pending_sign_editor: None,
            pending_open_book_hands: VecDeque::new(),
            use_item_sequence: 0,
            tag_query_sequence: 0,
            pending_tag_queries: BTreeMap::new(),
            pending_interaction_seqs: BTreeMap::new(),
            highest_acknowledged_sequence: 0,
            view_center_chunk: None,
            item_cooldowns: BTreeMap::new(),
            dropped_container_clicks: 0,
            command_suggestions: None,
            command_suggestions_rev: 0,
            command_suggestion_tx: 0,
            custom_chat_completions: BTreeSet::new(),
            custom_chat_completions_rev: 0,
            chat_log_keys: std::collections::VecDeque::new(),
            session_paths: paths,
            resolved_assets_dir,
            resolved_asset_index,
            player_inventory: BTreeMap::new(),
            player_carried: None,
            player_inventory_state_id: 0,
            advancements: BTreeMap::new(),
            advancement_progress: BTreeMap::new(),
            advancements_tab: None,
            atlas_meta: None,
            pending_atlas_pixels: None,
            asset_bundle_tried: false,
            asset_bundle_rx: None,
            asset_bundle_remesh_frames: 0,
            asset_bundle_remesh_rebuilt: 0,
            asset_bundle_remesh_syncs: 0,
            // The production constructors pass real session paths and discover
            // the artifact; the asset-free fixtures start unresolved so a test
            // never depends on a checkout-local generator output.
            item_use_facts: None,
            item_icon_atlas: None,
            asset_bundle_pending_upload: false,
            asset_discovery: AssetDiscovery::default(),
            commands: seeded_command_dispatcher(),
            player_entity_id: None,
            local_player_uuid: None,
            local_player_name: String::new(),
            local_player_tracked: None,
            local_body_yaw_deg: None,
            permission_level: 0,
            death: DeathLoopState::default(),
            game_mode: 0,
            respawn_screen_enabled: true,
            pending_end_credits: false,
            hud: HudState::default(),
            magic: MagicHudState::default(),
            vfx,
            motion: None,
            pose: None,
            render_frame_pose: None,
            camera_sync: None,
            terrain_dirty: false,
            dirty_terrain_coords: BTreeSet::new(),
            // Until the first sync finishes, residency is unknown — the
            // renderer needs one legacy full reconcile to establish it.
            terrain_full_sync: true,
            terrain_order_sweep: false,
            external_sections: BTreeMap::new(),
            baked_sections: HashMap::new(),
            unpacked_sections: HashMap::new(),
            shaped_terrain_revision: 0,
            block_model_catalog: None,
            preloaded_block_model_catalog: None,
            block_model_sprite_lookup: None,
            external_sections_rev: 0,
            external_section_delta: ExternalSectionsDelta::default(),
            cpu_released_world_coords: BTreeSet::new(),
            section_mesh_workers: None,
            section_mesh_lane: SectionMeshLane::default(),
            offthread_candidates: BTreeSet::new(),
            offthread_order: Vec::new(),
            lazy_cave_meshing: false,
            mesh_wanted: None,
            mesh_wanted_camera: None,
            mesh_wanted_graph_rev: 0,
            mesh_wanted_at: Instant::now(),
            mesh_wanted_rebuild_pending: false,
            lazy_deferred_sections: 0,
            mesh_build_ms_last_poll: 0.0,
            offthread_mesh_submitted: 0,
            offthread_mesh_completed: 0,
            offthread_mesh_stale: 0,
            priority_zero_meshes: 0,
            governor_rebuild_cap: usize::MAX,
            ordered_rebuilds_count: 0,
            vfx_admitted: 0,
            vfx_rejected: 0,
            animation_packets: 0,
            animation_rejected: 0,
            motion_packets: 0,
            chat_message: None,
            hw_caps,
            compute_strategy,
            paged_sections: PagedSectionPool::new(),
            prefetcher: SpeculativeChunkPrefetcher::new(),
            metrics_probe: CpuSampler::new(),
            frame_timings: FrameTimingStats::new(),
            compact_debug_hud_host: None,
            compact_debug_hud_sys_accum_ms: 0.0,
            sys_sample_count: 0,
            kernel_autotuner,
            autotuner_sample_count: 0,
            kernel_probe_polls: 0,
            executed_kernel_mode: seeded_kernel_mode,
            kernel_probe_count: 0,
            frame_p2_p95: P2QuantileEstimator::new(0.95),
            frame_p2_p99: P2QuantileEstimator::new(0.99),
            pid_budget: PidBudgetController::new(1_000.0 / 60.0),
            budget_scale: 1.0,
            ducb: DiscountedUcbAutotuner::new(),
            ducb_arm_selected: 0,
            ducb_sample_count: 0,
            unified_plan,
            domain_hints,
            compute_strategy_apply_count: 0,
            place_recipe_requests: Vec::new(),
            recipe_book_settings_requests: Vec::new(),
            recipe_book_seen_requests: Vec::new(),
            cloud_deck_cache: [CloudDeckCache::default(); 3],
            cloud_deck_mode: CloudDeckMode::default(),
            has_vanilla_cloud_texture: false,
            cloud_mesh_reuses: 0,
            atmosphere_blender: BiomeAtmosphereBlender::new(AtmosphereParams::default()),
            chunk_fades: ChunkFadeTracker::new(),
            subworlds: SubWorldRenderBank::new(),
            portal_links: PortalLinkTable::new(),
            portal_link_frames_rejected: 0,
            subworld_portal_bodies: BTreeMap::new(),
            portal_mirror_keys: BTreeSet::new(),
            portal_clipped_keys: BTreeSet::new(),
            last_sw6d_record_dim: None,
            portal_body_geometry_fallbacks: 0,
            seamless_portal_frames: VecDeque::new(),
            mod_menu_frames: VecDeque::new(),
            mod_menu_frames_dropped: 0,
            gui_bridge_batch: None,
            gui_bridge_frames_rejected: 0,
            food_saturation: 0.0,
            media: MediaLane::default(),
            world_is_flat: false,
            subworld_sync_received_at: None,
            player_subworld_id: None,
            hud_revision: 0,
            last_synced_hud_revision: u64::MAX,
            hud_sync_skips: 0,
            kinetic_parts: BTreeMap::new(),
            kinetic_pos_to_id: CoordMap::default(),
            kinetic_telemetry: CoordMap::default(),
            kinetic_telemetry_dimensioned: CoordMap::default(),
            kinetic_reassembler: KineticSyncReassembler::default(),
            kinetic_sync_store: KineticSyncStore::default(),
            kinetic_live_angles: CoordMap::default(),
            kinetic_scratch: BTreeMap::new(),
            kinetic_network_rpm: 0.0,
            kinetic_time_secs: 0.0,
            next_kinetic_part_id: 0,
            kinetic_jar_template_kinds: BTreeMap::new(),
            kinetic_jar_template_misses: BTreeSet::new(),
            next_kinetic_jar_kind: KINETIC_FIRST_JAR_MESH_KIND,
            kinetic_jar_template_parts: 0,
            kinetic_fallback_template_parts: 0,
            kinetic_fallback_block_names: BTreeSet::new(),
            vanilla_plus_cfg: VanillaPlusPipelineConfig::default(),
            nature_mod_registry: NatureModRegistry::default(),
            mod_registry: None,
            mod_registry_rejected: 0,
            mod_sync_diff: None,
            mod_sync_rejected: 0,
            mod_sync_ack_root: None,
            mod_translations: None,
            auto_translation_overlay: None,
            ui_locale: "en_us".to_owned(),
            latest_season: None,
            season_ambience: SeasonAmbienceInput::default(),
            nature_ambience: NatureAmbienceState::default(),
            vanilla_particles: VanillaParticleWorld::new(),
            level_particle_sequence: 0,
            nature_env: NatureAmbienceEnv::default(),
            base_atmosphere_target: AtmosphereParams::default(),
            seasoned_atmosphere_target: None,
            tactile_sim: TactileEffectsSim::new(tactile_config.clone(), tactile_tier),
            tactile_config,
            latest_night_sky_drama: NightSkyDrama::default(),
            latest_camera_micro_offset: CameraMicroOffset::default(),
            latest_audio_hint: EnvironmentAudioHint::default(),
            listener_submerged: false,
            tactile_event_tick: 0,
            tactile_last_pose: None,
            tactile_pose_age: 0.0,
            tactile_camera_velocity: (0.0, 0.0),
            tactile_landing_impulse: 0.0,
            last_motion_delta: [0.0; 2],
            prefetch_arrival_ring: BTreeMap::new(),
            prefetch_last_jump_delta: None,
            last_vfx_tick: Instant::now(),
            last_animation_tick: Instant::now(),
            atlas_anim_clock: 0.0,
            last_atlas_anim_tick: Instant::now(),
            placed_light_scan: RefCell::new(PlacedLightScanCache::default()),
            nature_ambience_scan: RefCell::new(NatureAmbienceScanCache::default()),
            biome_audio_catalog_override: None,
            cave_mood: 0.0,
            underwater_ambience_active: false,
            underwater_ticks: 0,
            underwater_additions_cooldown: 0,
            rain_sound_cooldown: 0,
            ambience_rng: AMBIENCE_RNG_SEED,
            ambient_telemetry: AmbientSoundTelemetry::default(),
            lod_server_columns: HashMap::new(),
            lod_column_revisions: CoordMap::default(),
            lod_dirty_columns: BTreeSet::new(),
            lod_frame_column_revisions: CoordMap::default(),
            lod_full_detail_epoch: 0,
            lod_sync_epoch: None,
            lod_frames_accepted: 0,
            lod_frames_rejected: 0,
            lod_frames_dropped: 0,
            lod_frames_synced: 0,
            lod_state_palette: HashMap::new(),
            lod_palette_epoch: 0,
            defer_poll_side_effects: false,
            poll_acoustics_dirty: false,
            poll_prefetcher_dirty: false,
        }
    }

    /// Limit main-thread packet work per frame. No reads, writes or DNS on
    /// this thread. `frustum_planes` are the six view planes in
    /// `box_in_frustum` form (`dot(n, p) + d >= 0` inside); they order the
    /// dirty-mesh drain so visible nearby sections mesh first — an empty
    /// slice degrades to pure distance ordering.
    pub fn poll(&mut self, camera_position: [f32; 3], frustum_planes: &[[f32; 4]]) {
        if matches!(self.status, SessionStatus::Failed(_)) {
            return;
        }
        // Arm the adaptive dispatch decisions before any timed work this
        // poll: the D-UCB bandit picks the background drain profile it
        // will be scored on, and the probe cadence may dispatch the
        // challenger kernel mode so `observe_sample` measures a real
        // challenger timing — not another sample of the incumbent.
        self.ducb_arm_selected = self.ducb.select_arm();
        let kernel_mode = self.dispatch_kernel_mode();
        // Time-budgeted packet drain: always apply at least one message, then
        // yield before main-thread packet bursts (e.g. localhost singleplayer
        // chunk waves) can stall a render frame. Coalesce per-chunk acoustics
        // and prefetcher rebuilds to run at most once after the loop.
        const POLL_PACKET_BUDGET: Duration = Duration::from_micros(4_000);
        const POLL_CHUNK_SOFT_BUDGET: Duration = Duration::from_micros(2_500);
        let packet_drain_start = Instant::now();
        let mut chunk_packets_applied = 0usize;
        self.defer_poll_side_effects = true;
        self.poll_acoustics_dirty = false;
        self.poll_prefetcher_dirty = false;
        let mut failed = false;
        for idx in 0..512 {
            if idx > 0 {
                let elapsed = packet_drain_start.elapsed();
                if elapsed >= POLL_PACKET_BUDGET
                    || (chunk_packets_applied >= 8 && elapsed >= POLL_CHUNK_SOFT_BUDGET)
                {
                    break;
                }
            }
            match self.incoming.try_recv() {
                Ok(WorkerMessage::Connected) => {
                    self.status = SessionStatus::Playing;
                    self.flush_client_information();
                    // Channel negotiation, once, as play begins: the server
                    // needs the peer's `megu:*` capability list before any
                    // claim or portal frame is meaningful.
                    self.flush_channel_registration();
                }
                Ok(WorkerMessage::Play(event)) => {
                    if matches!(event, ClientPlayEvent::Play(PlayEvent::ChunkData(_))) {
                        chunk_packets_applied += 1;
                    }
                    if let Err(error) = self.apply_event(event) {
                        self.status = SessionStatus::Failed(format!("play event: {error}"));
                        failed = true;
                        break;
                    }
                }
                Ok(WorkerMessage::Respawn { event, data_kept }) => {
                    if let Err(error) = self.apply_event_with_respawn_data(event, Some(data_kept)) {
                        self.status = SessionStatus::Failed(format!("play event: {error}"));
                        failed = true;
                        break;
                    }
                }
                Ok(WorkerMessage::Sound(event)) => self.ingest_sound_event(event),
                Ok(WorkerMessage::StopSound(event)) => self.audio.ingest_stop(&event),
                Ok(WorkerMessage::ChatLine {
                    text,
                    overlay,
                    component_nbt,
                }) => self.apply_chat_line(text, overlay, &component_nbt),
                Ok(WorkerMessage::WorldFlat(is_flat)) => self.world_is_flat = is_flat,
                Ok(WorkerMessage::ServerPeer(addr)) => self.server_peer_ip = Some(addr.ip()),
                Ok(WorkerMessage::Closed(reason)) => {
                    self.status = SessionStatus::Disconnected(reason);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !matches!(self.status, SessionStatus::Disconnected(_)) {
                        self.status = SessionStatus::Disconnected("network worker exited".into());
                    }
                    break;
                }
            }
        }
        self.defer_poll_side_effects = false;
        if failed {
            return;
        }
        if self.poll_acoustics_dirty {
            self.poll_acoustics_dirty = false;
            self.audio.mixer.refresh_acoustics();
        }
        if self.poll_prefetcher_dirty {
            self.poll_prefetcher_dirty = false;
            self.refresh_prefetcher();
        }
        if let Some(received_at) = self.subworld_sync_received_at {
            let alpha = (received_at.elapsed().as_secs_f32() / 0.05).clamp(0.0, 1.0);
            self.subworlds.interpolate_poses(alpha);
            if let Some(first_id) = self.subworlds.entries().next().map(|entry| entry.id) {
                let _ = self.live_contraption_interpolated_transform(first_id, alpha);
            }
        }
        self.subworlds.set_view_dim(self.subworld_view_dim_raw());
        self.refresh_portal_straddling_entries();
        // Synchronous pump only when no dedicated mix thread owns the
        // sink — `pump` would write to the null sink otherwise.
        if self.audio.mix_thread().is_none() {
            self.audio.pump();
        }
        // Preserve the last received terrain even if the peer closes immediately
        // after sending chunk data.
        // Lazy meshing defers unreachable dirty coords without dequeuing
        // them — the admitted count is what still needs this frame's
        // drains, so `terrain_dirty` does not latch on deferred work.
        let had_pending = if self.lazy_cave_meshing {
            self.world.mesh_cache.pending_admitted() > 0
        } else {
            self.world.pending_mesh_sections() > 0
        };
        // A committed translucent re-sort can rewrite resident orders far
        // outside the event-marked dirty set — the renderer runs its cheap
        // order sweep on this sync instead of a full section scan.
        if self
            .world
            .mesh_cache
            .translucent_resort_due(camera_position)
        {
            self.terrain_order_sweep = true;
        }
        // Off-thread SectionMesh completions from previous polls: accepted
        // results publish into `external_sections`, stale ones (the
        // section re-dirtied after its snapshot) drop.
        self.drain_offthread_sections(camera_position);
        // Lazy cave meshing: refresh the wanted set before any drain so
        // this poll's rebuilds and off-thread submissions already see it.
        self.update_mesh_wanted(camera_position);
        // Priority-0 lane: a degenerate all-inclusive frustum plane set
        // collapses the ordered rebuild's queue key to pure distance, so
        // the nearest one or two dirty sections rebuild inline — and get
        // their world artifacts derived — this same frame, even when a
        // block edit landed behind the camera.
        let mesh_phase_start = Instant::now();
        let mut p0_rebuilt = 0usize;
        match self.world.rebuild_dirty_bounded_ordered(
            PRIORITY_ZERO_INLINE_MAX,
            camera_position,
            &ALL_INCLUSIVE_PLANES,
        ) {
            Ok(rebuilt) => {
                p0_rebuilt = rebuilt;
                self.priority_zero_meshes += rebuilt as u64;
            }
            Err(error) if !matches!(self.status, SessionStatus::Disconnected(_)) => {
                self.status = SessionStatus::Failed(format!("mesh: {error}"));
                return;
            }
            Err(_) => {}
        }
        let rebuild_start = Instant::now();
        let mut ordered_rebuilt = 0usize;
        // Strict inline wall-clock guard: if P0 already spent >= 2 ms on the
        // render thread, hand the streaming tail straight to background
        // `MeshJobPool` workers instead of stalling this frame.
        let inline_budget = if mesh_phase_start.elapsed() >= Duration::from_micros(2_000) {
            0
        } else {
            self.mesh_rebuild_budget()
        };
        match self.world.rebuild_dirty_bounded_ordered(
            inline_budget,
            camera_position,
            frustum_planes,
        ) {
            Ok(rebuilt) => {
                ordered_rebuilt = rebuilt;
                self.terrain_dirty |= rebuilt != 0 || had_pending;
                self.ordered_rebuilds_count += rebuilt as u64;
                if rebuilt != 0 {
                    // Feed the measured per-batch mesh-build duration
                    // into the kernel autotuner — a real timed edge, not
                    // a synthetic sample (`max(1)` guards a sub-ns clock
                    // so `observe_sample` never discards it as empty).
                    // The sample credits the mode the poll actually
                    // dispatched under — incumbent or probed challenger —
                    // and the D-UCB arm whose drain profile ran it.
                    let elapsed_ns =
                        (rebuild_start.elapsed().as_nanos().min(u64::MAX as u128) as u64).max(1);
                    self.kernel_autotuner
                        .observe_sample(kernel_mode, elapsed_ns);
                    self.ducb.observe(self.ducb_arm_selected, elapsed_ns);
                    self.ducb_sample_count += 1;
                    self.autotuner_sample_count += 1;
                }
            }
            Err(error) if !matches!(self.status, SessionStatus::Disconnected(_)) => {
                self.status = SessionStatus::Failed(format!("mesh: {error}"));
                return;
            }
            Err(_) => {}
        }
        self.mesh_build_ms_last_poll = mesh_phase_start.elapsed().as_secs_f64() * 1000.0;
        if p0_rebuilt != 0 || ordered_rebuilt != 0 {
            // Freshly published world meshes are full-detail geometry: an LOD
            // summary that still covers their columns has to be retired.
            self.bump_lod_full_detail_epoch();
        }
        if self.lazy_cave_meshing {
            // Fresh meshes carry newly measured protrusion metadata that
            // can extend the renderer's reachable set — recompute the
            // wanted set on a later poll (rate-limited inside
            // `update_mesh_wanted`).
            if p0_rebuilt != 0 || ordered_rebuilt != 0 {
                self.mesh_wanted_rebuild_pending = true;
            }
            // Deferred gauge for the F3 line: dirty coords the wanted
            // set currently excludes — they stay queued, not dropped.
            let deferred = match &self.mesh_wanted {
                Some(wanted) => self
                    .world
                    .mesh_cache
                    .dirty_coords()
                    .filter(|coord| !wanted.contains(coord))
                    .count(),
                None => 0,
            };
            self.lazy_deferred_sections = deferred;
        } else {
            self.lazy_deferred_sections = 0;
        }
        // Bulk/streaming tail: sections still dirty after the inline
        // budget get `Arc`-snapshotted into `MeshJob::SectionMesh`
        // workers — bounded non-blocking submissions, so a saturated
        // queue simply leaves the rest to the inline lane next poll.
        self.submit_offthread_sections(camera_position, frustum_planes);
        if !matches!(self.status, SessionStatus::Disconnected(_)) {
            let now = Instant::now();
            let elapsed_ticks = now.duration_since(self.last_vfx_tick).as_millis() as u64 / 50;
            // Preserve sub-tick time at high frame rates. Cap expensive sim
            // catch-up separately from the elapsed combat clock.
            self.last_vfx_tick += Duration::from_millis(elapsed_ticks * 50);
            self.nature_env.origin = camera_position;
            // Idle-sim gating: with the ambience/tactile presets off and no
            // live particles left to age out, the 20 Hz sim steps do nothing
            // observable — skip them so idle sessions burn zero CPU. While a
            // preset is on, or particles are still draining, the step runs
            // every tick exactly as before.
            let ambience_active = (self.vanilla_plus_cfg.nature.enabled
                && self.vanilla_plus_cfg.nature.nature_ambience)
                || !self.nature_ambience.particles().is_empty();
            let tactile_active =
                self.tactile_sim.config().preset.is_active() || !self.tactile_sim.is_empty();
            let particles_active =
                !self.vanilla_particles.is_empty() || !self.vanilla_particles.firework().is_empty();
            for _ in 0..elapsed_ticks.min(4) {
                // Time each client sim-tick step so the Compact Debug HUD's MSPT/TPS
                // segments get a live reading — `FrameTimingStats::push_tick`
                // is the only producer of the tick ring it samples.
                let tick_start = Instant::now();
                self.vfx.tick();
                if ambience_active {
                    self.step_nature_ambience(0.05);
                }
                if tactile_active {
                    self.tactile_sim.step(0.05);
                }
                // `FireworkRocketEntity.tick()`'s own `addParticle(FIREWORK,
                // ...)` trail, queued before the step so the spark lands on the
                // same 20 Hz tick the rocket ticked on.
                self.queue_firework_rocket_trails();
                // Particles advance on the fixed 20 Hz clock, like vanilla's
                // `ParticleEngine.tick`, not on the frame delta. Terrain
                // debris clips against the level's collision shapes
                // (`CollisionGetter.getBlockCollisions(null, sweep)`), which
                // is what stops a broken block's shards at the floor.
                // A rocket's queued trail makes the store non-empty even when
                // it held nothing at the top of the frame, so the gate re-checks
                // it instead of skipping the step that would consume it.
                if particles_active || !self.vanilla_particles.firework().is_empty() {
                    let world = &self.world;
                    self.vanilla_particles.step_with_collision(0.05, |sweep| {
                        world
                            .collect_collision_aabbs(Aabb {
                                min: [sweep[0], sweep[1], sweep[2]],
                                max: [sweep[3], sweep[4], sweep[5]],
                            })
                            .into_iter()
                            .map(|aabb| {
                                [
                                    aabb.min[0],
                                    aabb.min[1],
                                    aabb.min[2],
                                    aabb.max[0],
                                    aabb.max[1],
                                    aabb.max[2],
                                ]
                            })
                            .collect()
                    });
                }
                // `PrimedTnt.tick()` runs on the client too and reaches the
                // level through `level.addParticle(SMOKE, x, y + 0.5, z, 0, 0, 0)`
                // while the fuse it just decremented stays positive.
                self.emit_primed_tnt_fuse_smoke();
                // The starters and the trail sparks the step just produced only
                // become sounds once the mixer has them.
                self.play_firework_cues();
                self.frame_timings.push_tick(tick_start.elapsed());
            }
            self.world
                .combat
                .advance_ticks(elapsed_ticks.saturating_sub(4).min(u64::from(u32::MAX)) as u32);
            self.sync_hud_combat();
            let animation_dt = now.duration_since(self.last_animation_tick).as_secs_f32();
            self.last_animation_tick = now;
            if let Err(error) = self.world.advance_animations(animation_dt.min(0.1)) {
                self.status = SessionStatus::Failed(format!("animation: {error:?}"));
            }
            self.atlas_anim_clock += now.duration_since(self.last_atlas_anim_tick).as_secs_f64();
            self.last_atlas_anim_tick = now;
        }
    }

    pub(in crate::live_session) fn drain_offline_commands(&mut self) {
        if let Some(rx) = &self.offline_command_receiver {
            while rx.try_recv().is_ok() {}
        }
    }

    /// `chat`/`chat_command` — send one chat line; a leading `/` rides the
    /// `chat_command` packet per vanilla's sendChat semantics.
    pub fn send_chat(&mut self, message: &str) {
        if !matches!(self.status, SessionStatus::Playing) {
            return;
        }
        let _ = self.send_cmd(WorkerCommand::Chat(message.to_string()));
    }

    /// The `client_information` options last announced to the server —
    /// the session's source of truth for `Options.ax()`'s model-part
    /// mask and `Options.mainHand`. The first-person viewmodel reads them
    /// through [`Self::first_person_viewmodel`]; third-person/inventory
    /// consumers (entity appearance) read them here.
    pub fn client_information_options(&self) -> &ClientInformationOptions {
        &self.client_information_options
    }

    /// `client_information` — play-phase re-announce when the settings
    /// screen changes render distance mid-session, keeping whatever
    /// option fields were last synced. No-ops when nothing changed or
    /// the session is not in `Playing` yet.
    pub fn resend_client_information(&mut self, view_distance: i8) {
        let options = self.client_information_options.clone();
        self.sync_client_information(view_distance, options);
    }

    /// `client_information` — play-phase re-announce carrying the full
    /// vanilla field set (view distance, locale, chat visibility/colors,
    /// model-part bitmask, main hand, server listing). Vanilla resends
    /// the whole packet whenever any of these move, so this no-ops only
    /// when the complete tuple is unchanged.
    pub fn sync_client_information(
        &mut self,
        view_distance: i8,
        options: ClientInformationOptions,
    ) {
        if view_distance == self.client_view_distance && options == self.client_information_options
        {
            return;
        }
        self.client_view_distance = view_distance;
        self.client_information_options = options;
        self.client_information_dirty = true;
        self.flush_client_information();
    }

    /// Send the pending `client_information` once the session is in
    /// `Playing`. Called by [`Self::sync_client_information`] and by the
    /// `WorkerMessage::Connected` transition so options seeded while the
    /// handshake/configuration phase was still running reach the server
    /// on the first play tick.
    pub(in crate::live_session) fn flush_client_information(&mut self) {
        if !self.client_information_dirty || !matches!(self.status, SessionStatus::Playing) {
            return;
        }
        self.client_information_dirty = false;
        let _ = self.send_cmd(WorkerCommand::ClientInformation {
            view_distance: self.client_view_distance,
            options: self.client_information_options.clone(),
        });
    }

    /// Apply a decoded packet, also used by framed protocol regression tests.
    pub fn apply_event(&mut self, event: ClientPlayEvent) -> Result<(), String> {
        self.apply_event_with_respawn_data(event, None)
    }

    /// [`Self::apply_event`] with the worker-derived `respawn` `data_kept`
    /// bits for worker-delivered packets; framed tests keep the keep-all
    /// default.
    pub(in crate::live_session) fn apply_event_with_respawn_data(
        &mut self,
        event: ClientPlayEvent,
        respawn_data_kept: Option<u8>,
    ) -> Result<(), String> {
        if let ClientPlayEvent::Play(play) = &event {
            if let Some((tag, payload, len)) = compact_replay_event(play) {
                self.replay_ring.push(
                    self.replay_started
                        .elapsed()
                        .as_millis()
                        .min(u128::from(u64::MAX)) as u64,
                    tag,
                    &payload[..len],
                );
            }
        }
        match event {
            ClientPlayEvent::Play(event) => self.apply_play(event, respawn_data_kept),
            ClientPlayEvent::CustomChannel(channel) => self.apply_custom(channel),
        }
    }

    pub(in crate::live_session) fn maybe_send_ping_probe(&mut self) {
        if !matches!(self.status, SessionStatus::Playing)
            || self.pending_ping_probe.is_some()
            || self.last_ping_probe_at.elapsed() < Duration::from_secs(5)
        {
            return;
        }
        self.ping_probe_nonce = self.ping_probe_nonce.wrapping_add(1);
        let id = self.ping_probe_nonce;
        if self.send_cmd(WorkerCommand::PingRequest(id)) {
            self.pending_ping_probe = Some((id, Instant::now()));
            self.last_ping_probe_at = Instant::now();
        }
    }

    pub(in crate::live_session) fn send_resource_pack_response(
        &mut self,
        uuid: [u8; 16],
        status: i32,
    ) {
        let _ = self.send_cmd(WorkerCommand::ResourcePackResponse { uuid, status });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_client::protocol::{DecodedChunk, DecodedLightData};

    fn empty_light() -> DecodedLightData {
        DecodedLightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky_arrays: Vec::new(),
            block_arrays: Vec::new(),
        }
    }

    fn chunk_event(cx: i32, cz: i32) -> WorkerMessage {
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(
            DecodedChunk {
                cx,
                cz,
                sections: Vec::new(),
                light: empty_light(),
                block_entities: Vec::new(),
            },
        ))))
    }

    fn light_event(cx: i32, cz: i32) -> WorkerMessage {
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::UpdateLight {
            cx,
            cz,
            light: empty_light(),
        }))
    }

    fn unload_event(cx: i32, cz: i32) -> WorkerMessage {
        WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::UnloadChunk { cx, cz }))
    }

    fn is_chunk_at(msg: &WorkerMessage, want: (i32, i32)) -> bool {
        matches!(
            msg,
            WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::ChunkData(chunk)))
                if (chunk.cx, chunk.cz) == want
        )
    }

    #[test]
    fn pending_queue_coalesces_duplicate_chunk_columns_into_latest_payload() {
        let mut queue = PendingQueue::new();
        queue.push(chunk_event(1, 2));
        queue.push(light_event(1, 2));
        queue.push(chunk_event(1, 2));
        queue.push(chunk_event(1, 2));
        assert_eq!(queue.len(), 1, "duplicate column updates must coalesce");
        assert_eq!(queue.chunks(), 1);
        let popped = queue.pop_front().expect("latest chunk payload");
        assert!(is_chunk_at(&popped, (1, 2)));
        assert!(queue.pop_front().is_none());
        assert_eq!(queue.chunks(), 0);

        // Another column is untouched, and unload supersedes queued
        // chunk/light payloads for its own coordinates.
        queue.push(chunk_event(1, 2));
        queue.push(chunk_event(3, 4));
        queue.push(light_event(1, 2));
        queue.push(unload_event(1, 2));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.chunks(), 1);
        let first = queue.pop_front().expect("other column preserved");
        assert!(is_chunk_at(&first, (3, 4)));
        let second = queue.pop_front().expect("unload");
        assert!(matches!(
            second,
            WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::UnloadChunk {
                cx: 1,
                cz: 2
            }))
        ));
        assert_eq!(queue.chunks(), 0);
    }

    #[test]
    fn pending_queue_merges_relative_entity_moves_across_safe_gaps() {
        let move_msg = |dx: f64, on_ground: bool| {
            WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
                eid: 9,
                dx,
                dy: 1.0,
                dz: 0.0,
                on_ground,
            }))
        };
        let mut queue = PendingQueue::new();
        queue.push(move_msg(1.0, false));
        queue.push(move_msg(2.0, true));
        assert_eq!(queue.len(), 1);
        match queue.pop_front().expect("merged move") {
            WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
                dx,
                dy,
                on_ground,
                ..
            })) => {
                assert_eq!(dx, 3.0);
                assert_eq!(dy, 2.0);
                assert!(on_ground);
            }
            _ => panic!("expected merged MoveEntityPos"),
        }

        // A teleport is a barrier: the pre-teleport move must stay queued
        // ahead of it rather than folding into the post-teleport move.
        queue.push(move_msg(1.0, false));
        queue.push(WorkerMessage::Play(ClientPlayEvent::Play(
            PlayEvent::TeleportEntity {
                eid: 9,
                x: 10.0,
                y: 20.0,
                z: 30.0,
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            },
        )));
        queue.push(move_msg(2.0, false));
        assert_eq!(queue.len(), 3);
        match queue.pop_front() {
            Some(WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
                dx,
                ..
            }))) => assert_eq!(dx, 1.0),
            _ => panic!("pre-teleport move must remain first"),
        }
        assert!(matches!(
            queue.pop_front(),
            Some(WorkerMessage::Play(ClientPlayEvent::Play(
                PlayEvent::TeleportEntity { .. }
            )))
        ));
        match queue.pop_front() {
            Some(WorkerMessage::Play(ClientPlayEvent::Play(PlayEvent::MoveEntityPos {
                dx,
                ..
            }))) => assert_eq!(dx, 2.0),
            _ => panic!("post-teleport move must remain separate"),
        }
    }

    #[test]
    fn chunk_batch_received_rate_scales_smoothly_with_pending_backlog() {
        assert_eq!(chunk_batch_received_rate(64.0, 0), 64.0);
        assert_eq!(
            chunk_batch_received_rate(64.0, CHUNK_BACKLOG_SOFT_LOW),
            64.0
        );
        let mid = chunk_batch_received_rate(
            64.0,
            (CHUNK_BACKLOG_SOFT_LOW + CHUNK_BACKLOG_SOFT_HIGH) / 2,
        );
        assert!(mid > 1.0 && mid < 64.0, "mid backlog rate = {mid}");
        assert!(
            mid < chunk_batch_received_rate(64.0, CHUNK_BACKLOG_SOFT_LOW + 16),
            "rate must decrease monotonically as backlog grows"
        );
        assert_eq!(
            chunk_batch_received_rate(64.0, CHUNK_BACKLOG_SOFT_HIGH),
            1.0
        );
        assert_eq!(chunk_batch_received_rate(64.0, PENDING_CAP), 1.0);
        assert_eq!(chunk_batch_received_rate(1.0, 0), 1.0);
    }
}
