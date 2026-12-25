fn play_c2s_change_difficulty(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // Serverbound change difficulty: difficulty byte + locked flag.
    // A `lock_difficulty`-locked world refuses further changes —
    // vanilla `LevelData.setDifficulty` does the same refusal.
    if DIFFICULTY_LOCKED.load(Ordering::Relaxed) == 0
        && b.len() == 2
        && b[0] <= 3
        && b[1] <= 1
        && client_is_admin(&me)
    {
        set_difficulty(b[0]);
    }
    PlayPacketControl::Handled
}

// ---------------------------------------------------------------------------
// ClientInformation — C2S `0x0A` in play, C2S `0x00` in configuration
// ---------------------------------------------------------------------------
//
// Vanilla `ClientInformation` (`aqh`) is an eight-component record, and
// `ServerPlayer.updateOptions(aqh)` (`aqv.a(aqh)`) is the only server-side
// consumer. Its bytecode stores six components on `ServerPlayer` fields and
// pushes the last two straight into the player's synched entity data:
//
//     49: invokevirtual  // aqv.ar()            -> aka (SynchedEntityData)
//     52: getstatic      // Field bX:Lajw       (DATA_PLAYER_MODE_CUSTOMISATION)
//     56: invokevirtual  // aqh.f()             -> int (modelCustomisation)
//     59: i2b            // (byte) modelCustomisation
//     63: invokevirtual  // aka.a(accessor, value)
//     70: getstatic      // Field bY:Lajw       (DATA_PLAYER_MAIN_HAND)
//     74: invokevirtual  // aqh.g()             -> btg (mainHand)
//     77: invokevirtual  // btg.a()             -> int (InteractionHand id)
//
// So the two skin/hand facts travel as `set_entity_data` while the rest stay
// per-player server state, and `ServerGamePacketListenerImpl.handleClientInformation`
// does nothing beyond calling `updateOptions`. Megu's connection therefore
// needs the same store: `allowsListing` decides the status sample, the chat
// visibility pair decides the chat lanes, and the skin/hand pair is what other
// clients render.

/// `Player.DATA_PLAYER_MODE_CUSTOMISATION` — `proto/src/entity_metadata.rs`
/// `meta_index::player::MODEL_CUSTOMISATION`, the extracted class-tree index.
/// The root binary does not link `megu_proto`, so the two `Player` rows this
/// file writes are named here with that table as their provenance rather than
/// re-derived from a bytecode counter.
const META_INDEX_MODEL_CUSTOMISATION: u8 = 17;

/// `Player.DATA_PLAYER_MAIN_HAND` — `meta_index::player::MAIN_HAND`, the `bY`
/// accessor `updateOptions` writes. Both rows are already `(index, Byte)`
/// entries of `META_FIELD_TABLE`, so `encode_set_entity_data_checked` accepts
/// them.
const META_INDEX_MAIN_HAND: u8 = 18;

/// `net.minecraft.world.entity.player.ChatVisiblity` (`cmv`). The wire id is
/// the enum's own `id` component, assigned in declaration order by
/// `cmv.<clinit>`: `FULL` 0, `SYSTEM` 1, `HIDDEN` 2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChatVisibility {
    Full,
    System,
    Hidden,
}

impl ChatVisibility {
    /// `cmv.a(int)` — a wire id outside the enum is a decode failure, exactly
    /// as vanilla's `StreamCodec` rejects it.
    fn from_wire_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Full),
            1 => Some(Self::System),
            2 => Some(Self::Hidden),
            _ => None,
        }
    }
}

/// `net.minecraft.world.InteractionHand` (`btg`): `LEFT` 0, `RIGHT` 1, in
/// `btg.<clinit>` declaration order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MainHand {
    Left,
    Right,
}

impl MainHand {
    fn from_wire_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            _ => None,
        }
    }

    /// The `btg.a()` id, which is what `DATA_PLAYER_MAIN_HAND` carries.
    fn wire_id(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }
}

/// Vanilla `ClientInformation` (`aqh`), field for field and in the packet's
/// order: `language, viewDistance, chatVisibility, chatColors,
/// modelCustomisation, mainHand, textFilteringEnabled, allowsListing`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClientInformation {
    /// `options.language` — `en_us`, `ja_jp`, ...
    pub(crate) locale: String,
    /// `options.renderDistance` as the client announced it. A signed Byte on
    /// the wire; the connection clamps it, the decoder does not.
    pub(crate) view_distance: u8,
    pub(crate) chat_visibility: ChatVisibility,
    pub(crate) chat_colors: bool,
    /// `Options.ax()` — the seven `PlayerModelPart` skin-layer bits (cape,
    /// jacket, left sleeve, right sleeve, left pants, right pants, hat).
    pub(crate) model_customisation: u8,
    pub(crate) main_hand: MainHand,
    pub(crate) enable_text_filtering: bool,
    pub(crate) allows_listing: bool,
}

impl ClientInformation {
    /// What a vanilla client ships before it first announces anything: the
    /// `Options` field initialisers (language `en_us`, `chatVisibility` FULL,
    /// `chatColors` true, all seven model parts, main hand RIGHT,
    /// `allowServerListing` true, text filtering off). Megu's own client
    /// mirrors the same table in `client-app/src/protocol.rs`
    /// `ClientInformationOptions::default`.
    ///
    /// A connection that has not announced yet is read through this value, so
    /// the pre-announcement window behaves like a default vanilla client
    /// instead of dropping the consumer's decision.
    fn unannounced() -> Self {
        Self {
            locale: "en_us".to_owned(),
            view_distance: 8,
            chat_visibility: ChatVisibility::Full,
            chat_colors: true,
            model_customisation: 0x7f,
            main_hand: MainHand::Right,
            enable_text_filtering: false,
            allows_listing: true,
        }
    }
}

/// Decode the whole `ClientInformation` body. The bounds are the ones
/// `client_info_view_distance` (the configuration-phase validator) applies, so
/// a body either phase accepts decodes to the same eight values; a body either
/// phase rejects is `None` and the caller disconnects.
fn decode_client_information(body: &[u8]) -> Option<ClientInformation> {
    let mut p = body;
    let len = usize::try_from(read_protocol_i32(&mut p)?).ok()?;
    if len > 64 || p.len() < len {
        return None;
    }
    let locale = std::str::from_utf8(&p[..len]).ok()?.to_owned();
    if locale.encode_utf16().count() > 16 {
        return None;
    }
    p = &p[len..];
    let view_distance = *p.first()?;
    p = &p[1..];
    let chat_visibility = ChatVisibility::from_wire_id(read_protocol_i32(&mut p)?)?;
    if p.len() < 2 {
        return None;
    }
    let chat_colors = p[0] != 0;
    let model_customisation = p[1];
    p = &p[2..];
    let main_hand = MainHand::from_wire_id(read_protocol_i32(&mut p)?)?;
    if p.len() != 2 {
        return None;
    }
    Some(ClientInformation {
        locale,
        view_distance,
        chat_visibility,
        chat_colors,
        model_customisation,
        main_hand,
        enable_text_filtering: p[0] != 0,
        allows_listing: p[1] != 0,
    })
}

/// Ceiling on the per-connection `ClientInformation` table below. Rows die with
/// the connection through [`ClientInformationLease`]'s `Drop`, so this is the
/// defensive backstop for an eid whose lease never ran; an evicted connection
/// answers [`ClientInformation::unannounced`] until its next announce.
const MAX_CLIENT_INFORMATION_ENTRIES: usize = 4096;

/// Per-connection `ClientInformation`, keyed by entity id: `ServerPlayer`
/// carries it as a field, and a `Client` literal is not this lane's to extend.
fn client_information_table() -> &'static Mutex<HashMap<i32, ClientInformation>> {
    static TABLE: OnceLock<Mutex<HashMap<i32, ClientInformation>>> = OnceLock::new();
    TABLE.get_or_init(Mutex::default)
}

/// Drop a connection's announced information. Called by
/// [`ClientInformationLease`]'s `Drop`, which the play session holds, so a
/// clean exit and a panic unwind take the same path.
pub(crate) fn forget_client_information(eid: i32) {
    client_information_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
}

/// Removes a play session's `ClientInformation` entry when the session ends.
/// The play loop owns one for its whole lifetime, next to the disconnect and
/// cipher guards, so a connection can never leave a stale announcement behind.
pub(crate) struct ClientInformationLease {
    eid: i32,
}

impl ClientInformationLease {
    pub(crate) fn new(eid: i32) -> Self {
        Self { eid }
    }
}

impl std::ops::Drop for ClientInformationLease {
    fn drop(&mut self) {
        forget_client_information(self.eid);
    }
}

/// The information this connection last announced, or the vanilla client
/// defaults while it has not announced yet.
pub(crate) fn player_client_information(me: &Client) -> ClientInformation {
    client_information_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&me.eid)
        .cloned()
        .unwrap_or_else(ClientInformation::unannounced)
}

/// `ClientInformation.allowsListing` — `MinecraftServer.buildPlayerStatus`
/// (`bG()`) reads it through `ServerPlayer.allowsListing()` (`aa()`) and
/// substitutes `ANONYMOUS_PLAYER_PROFILE` for a player who turned it off.
pub(crate) fn player_allows_listing(me: &Client) -> bool {
    player_client_information(me).allows_listing
}

/// The per-field metadata reads over the announced `ClientInformation` record.
///
/// The broadcast compares the announced records directly and nothing in
/// production reads the fields one by one, so the accessors live here rather
/// than forking each item's production build. A late viewer's player-spawn
/// metadata (`interest_tick`) is the call site that would make them live.
#[cfg(test)]
mod client_information_support {
    use super::*;

    /// `DATA_PLAYER_MODE_CUSTOMISATION` as the client announced it: the seven
    /// `PlayerModelPart` skin-layer bits.
    pub(crate) fn player_skin_parts(me: &Client) -> u8 {
        player_client_information(me).model_customisation
    }

    /// `DATA_PLAYER_MAIN_HAND` as the client announced it (`0` left, `1` right),
    /// on the same seam as [`player_skin_parts`].
    pub(crate) fn player_main_hand(me: &Client) -> u8 {
        player_client_information(me).main_hand.wire_id()
    }
}

/// `ClientInformation.language`. Vanilla keeps it for locale-dependent server
/// output; Megu has no server-side message catalogue yet, so the accessor is
/// the seam that lane will read rather than a second copy of the field.
///
/// The silencer stays here rather than becoming a `#[cfg(test)]` gate: the
/// accessor is what reads `ClientInformation.locale`, so gating it would leave
/// the decoded field unread in a plain build and trade one warning for another.
#[allow(dead_code)]
pub(crate) fn player_locale(me: &Client) -> String {
    player_client_information(me).locale
}

/// `ServerPlayer.getChatVisibility()` (`E()`).
pub(crate) fn player_chat_visibility(me: &Client) -> ChatVisibility {
    player_client_information(me).chat_visibility
}

/// `ServerPlayer.canChatInColor()` (`D()`). The relay that strips section-sign
/// styling on the way out owns the consumer (`src/play_protocol.rs`
/// `live_chat_relay`, another lane's file); this accessor is the read side.
///
/// Like [`player_locale`], the silencer cannot become a `#[cfg(test)]` gate
/// without leaving `ClientInformation.chat_colors` unread in a plain build.
#[allow(dead_code)]
pub(crate) fn player_chat_colors(me: &Client) -> bool {
    player_client_information(me).chat_colors
}

/// Which clientbound chat lane a message belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChatDelivery {
    /// Player chat — the chat layer a typed message lands on. Vanilla owner
    /// `ServerPlayer.acceptsChatMessages()` (`gH()`).
    PlayerChat,
    /// `ServerPlayer.sendSystemMessage`'s lane; `overlay` is the packet's
    /// second flag (the hotbar/`GameTextOverlay` variant).
    SystemMessage { overlay: bool },
}

/// Vanilla's per-lane delivery gate, straight off `aqv`:
///
/// ```text
/// boolean acceptsSystemMessages(boolean overlay) -> x   (private)
///     0: getfield cT (chatVisibility)
///     4: getstatic cmv.c (HIDDEN)
///     7: if_acmpne 12     ; not HIDDEN -> true
///    10: iload_1  (overlay)
/// boolean acceptsChatMessages() -> gH
///     0: getfield cT
///     4: getstatic cmv.a (FULL)
///     7: if_acmpne 14     ; not FULL -> false
/// ```
///
/// So `HIDDEN` drops everything except overlays, `SYSTEM` (commands only) drops
/// player chat and keeps system output, and `FULL` keeps both.
pub(crate) fn accepts_chat_delivery(me: &Client, delivery: ChatDelivery) -> bool {
    match player_chat_visibility(me) {
        ChatVisibility::Full => true,
        ChatVisibility::System => matches!(delivery, ChatDelivery::SystemMessage { .. }),
        ChatVisibility::Hidden => match delivery {
            ChatDelivery::PlayerChat => false,
            ChatDelivery::SystemMessage { overlay } => overlay,
        },
    }
}

/// `ServerPlayer.updateOptions`' tail: the entity data the tracker forwards to
/// every client watching this player. Only the entries whose value actually
/// moved are sent, which is what `SynchedEntityData.set`'s dirty check produces
/// in vanilla.
fn broadcast_client_information_metadata(
    me: &Client,
    previous: Option<&ClientInformation>,
    announced: &ClientInformation,
) {
    let mut entries: Vec<MetaEntry> = Vec::new();
    if previous.is_none_or(|before| {
        before.model_customisation != announced.model_customisation
    }) {
        entries.push(MetaEntry::new(
            META_INDEX_MODEL_CUSTOMISATION,
            MetaValue::Byte(announced.model_customisation),
        ));
    }
    if previous.is_none_or(|before| before.main_hand != announced.main_hand) {
        entries.push(MetaEntry::new(
            META_INDEX_MAIN_HAND,
            MetaValue::Byte(announced.main_hand.wire_id()),
        ));
    }
    if entries.is_empty() {
        return;
    }
    let body = encode_set_entity_data_checked(me.eid, &entries);
    broadcast_seen_packet(me.eid, 0x58, &body);
}

fn play_c2s_client_information(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let Some(announced) = decode_client_information(b) else {
        return PlayPacketControl::Break;
    };
    let requested = i32::from(announced.view_distance as i8);
    // Vanilla `IntegratedServer.tickServer`: a singleplayer host changing
    // Render Distance in Video Settings resizes the integrated server's own
    // view distance live instead of staying capped at the boot-time value.
    if singleplayer_integrated() && !lan_open_to_players() {
        let clamped = requested.clamp(2, 32);
        if clamped != live_view_distance() {
            LIVE_VIEW_DISTANCE.store(clamped, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let effective = requested.clamp(2, live_view_distance());
    if effective != *cx.view {
        *cx.view = effective;
        *me.view.lock().unwrap_or_else(|e| e.into_inner()) = *cx.view;
        send_view_distance(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            *cx.view,
        );
        connection_limits::set_chunk_feedback_window(
            &mut me.chunk_ack.lock().unwrap_or_else(|e| e.into_inner()),
            window_batch(*cx.view),
        );
        // A view-distance change resets the remembered chunk-cache centre so
        // shrinking the window still emits `0x54` as the barrier packet.
        if let Ok(sock) = me.sock.lock() {
            let _ = with_play_wire(&sock, |play| play.chunk_center = None);
        }
        *cx.retry_chunks = pump_client_chunks(&me, true);
    }
    // The full record is stored, not just the view distance, and the two
    // synched-data fields follow it whenever they moved — the same pair of
    // stores `ServerPlayer.updateOptions` performs.
    let previous = {
        let mut table = client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_CLIENT_INFORMATION_ENTRIES && !table.contains_key(&me.eid) {
            // Bounded: an eid past the ceiling evicts an arbitrary connection,
            // which re-announces on its next `0x09`.
            if let Some(stale) = table.keys().next().copied() {
                table.remove(&stale);
            }
        }
        table.insert(me.eid, announced.clone())
    };
    broadcast_client_information_metadata(&me, previous.as_ref(), &announced);
    PlayPacketControl::Handled
}

fn play_c2s_command_suggestion(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    reply_to_command_suggestion(&me, b);
    PlayPacketControl::Handled
}

/// `chat_command`/`chat_command_signed` body head: a VarInt length-prefixed
/// command string with no leading `/`. Lossy UTF-8 like the rest of the chat
/// surface; `None` when the length prefix itself is missing or truncated.
fn decode_chat_command_text(b: &[u8]) -> Option<String> {
    let mut sl = b;
    let mlen = read_varint(&mut sl)?;
    Some(
        String::from_utf8_lossy(&sl[..(mlen as usize).min(sl.len())]).to_string(),
    )
}

fn play_c2s_chat_command(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // chat_command(+signed): command string (no leading /)
    if let Some(m) = decode_chat_command_text(b) {
        if !connection_limits::chat_text_valid(&m) {
            eprintln!("[spine] {} disconnected: illegal chat command", me.name);
            play_disconnect(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                "Illegal characters in chat",
            );
            return PlayPacketControl::Break;
        }
        // Vanilla `ServerGamePacketListenerImpl.detectRateSpam()`: increment
        // the counter unconditionally, but never kick operators for spam.
        if !cx.chat_throttle.allow(Instant::now()) && client_permission_level(&me) == 0 {
            eprintln!("[spine] {} disconnected: chat spam", me.name);
            play_disconnect(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                "Kicked for spamming!",
            );
            return PlayPacketControl::Break;
        }

        run_command(Some(&me), &format!("/{}", m), &mut Some(&me));
    }
    PlayPacketControl::Handled
}

fn play_c2s_chat_message(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // chat_message: the protocol-767 signed envelope runs the live
    // admission + relay in `live_chat_message` (P7a / #132).
    if let Err(text) = live_chat_message(&me, b, cx.chat_throttle) {
        eprintln!("[spine] {} disconnected: {}", me.name, text);
        play_disconnect(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), text);
        return PlayPacketControl::Break;
    }
    PlayPacketControl::Handled
}

fn play_c2s_client_command(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let view = *cx.view;
    // client_command: 0 = perform respawn, 1 = request stats
    // (`ServerboundClientCommandPacket` actions).
    let mut sl = b;
    let action = read_varint(&mut sl);
    if action == Some(1) && sl.is_empty() {
        let body = {
            let mut stats = player_stats().lock().unwrap_or_else(|e| e.into_inner());
            let stats = stats.entry(me.uuid).or_default();
            // P8b-2: the protocol-767 `award_stats` payload comes
            // from the P8b-2 codec over the live counter book —
            // same `(category, stat, value)` triples the save codec
            // encodes, in `BTreeMap` order.
            let entries: Vec<(u8, i32, i32)> = stats
                .counts
                .iter()
                .map(|(&(category, stat_id), &value)| (category.id() as u8, stat_id, value))
                .collect();
            encode_award_stats_0x04(&entries)
        };
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x04,
            body,
        );
    } else if action == Some(0) && sl.is_empty() {
        // `ServerGamePacketListenerImpl.handleClientCommand`: PERFORM_RESPAWN is
        // ignored while the player is alive, before any death handling runs.
        if *me.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0 {
            return PlayPacketControl::Skip;
        }
        drop_player_items_on_death(&me);
        *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = max_hp_of(&me.name);
        // `ServerPlayer.stopRiding` on death: the respawn starts
        // unmounted wherever the death happened.
        player_dismount(&me, false);
        death_drop_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        close_live_menu(&me, true, true);
        // `PlayerList.respawn(player, false, KILLED)`: the stored target resolves
        // against the block that is really there — anchor, bed, or a forced
        // `/spawnpoint` cell — and a death respawn is the one that spends an
        // anchor charge and plays the deplete sound.
        let had_respawn_target = player_respawn_target(&me).is_some();
        let stand = take_respawn_stand(&me, false);
        // P2-3-S4: respawn in the dimension the spawn point belongs to. A
        // death in the Nether returns to the Overworld bed/world spawn when that
        // is where the spawn point was set, with a full window rebuild.
        let (sdim, (rx, ry, rz, yaw)) = match stand {
            Some(stand) => {
                *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                    stand.position.0,
                    stand.position.1,
                    stand.position.2,
                    stand.angle,
                ));
                *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = stand.dim;
                (
                    stand.dim,
                    (
                        stand.position.0,
                        stand.position.1,
                        stand.position.2,
                        stand.angle,
                    ),
                )
            }
            None => {
                // `DimensionTransition.missingRespawnBlock`: only when a bed or
                // respawn anchor was actually set and is now missing/obstructed,
                // tell the client to print `block.minecraft.spawn.not_valid` via
                // GameEvent 0 (`NO_RESPAWN_BLOCK_AVAILABLE`, param 0.0).
                *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = None;
                *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
                if let Some(save) = saved_players()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&me.uuid)
                {
                    save.respawn = None;
                }
                if had_respawn_target {
                    let mut game_event = vec![0u8];
                    game_event.extend_from_slice(&0f32.to_be_bytes());
                    let _ = send_packet(
                        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        0x22,
                        game_event,
                    );
                }
                // `spawnRadius`: a bedless respawn scatters onto safe ground
                // inside the radius square around world spawn.
                let w = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
                (
                    DimId::Overworld,
                    resolve_safe_world_spawn_pos(DimId::Overworld, w),
                )
            }
        };
        // Clear fire/freeze timers, active mob effects (sending RemoveMobEffect),
        // air supply, absorption, and food before the dimension switch so stale
        // pre-death effects are not re-sent across 0x47 Respawn.
        player_fire_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        w1_frozen_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        reset_player_food(&me);
        // Vanilla `PlayerList.respawn` constructs a fresh `ServerPlayer` with
        // `spawnInvulnerableTime = 60` ticks (3 seconds).
        me.spawn_invulnerable
            .store(server_ticks(60) as i32, Ordering::Relaxed);
        switch_client_dimension_with_data_kept(&me, sdim, (rx, ry, rz, yaw, 0.0), view, 0x00);
        // `PlayerList.respawn`'s tail: the anchor deplete sound, for a stand cell
        // that is itself a respawn anchor.
        if let Some(stand) = stand {
            send_respawn_deplete_sound(&me, stand, false);
        }
        let _ = send_player_xp(&me, |_| Ok(()));
        {
            let iv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&iv);
        }
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x5d,
            health_pkt_c(max_hp_of(&me.name), &me),
        );
        send_attrs(&me);
        // vanilla resyncs window 0 after respawn — without it
        // the client keeps showing the pre-death inventory.
        // Respawn builds a fresh InventoryMenu server- and
        // client-side, so the shared counter restarts too.
        me.inv_state_id.store(0, Ordering::Relaxed);
        let mut q = vec![0u8]; // window 0 = player inventory
        write_varint(&mut q, i64::from(inv_state_next(&me)));
        write_varint(&mut q, 46);
        {
            let iv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            for i in 0..46i16 {
                let (it, c, _cc) = iv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
                q.extend_from_slice(&slot_wire(&(it, c, _cc)));
            }
        }
        q.extend_from_slice(&slot_wire(&(0, 0, Vec::new()))); // carried
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x13,
            q,
        );
        let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
        save_live_player_snapshot(&me, client_dim_pos(&me), &inventory);
    }
    PlayPacketControl::Handled
}

fn play_c2s_chat_ack(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // chat_ack: fold the acknowledged offset into the connection's
    // last-seen counter — saturating so a hostile offset cannot
    // wrap it backwards.
    if let Some(offset) = decode_chat_ack(b) {
        let mut offsets = chat_ack_offsets().lock().unwrap_or_else(|e| e.into_inner());
        let entry = offsets.entry(me.eid).or_insert(0);
        *entry = entry.saturating_add(offset);
    }
    PlayPacketControl::Handled
}

fn play_c2s_chat_session_update(_cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    // chat_session_update: the body is bounds-checked against vanilla's reads
    // and dropped — no chat-signature lane consumes a stored session yet.
    let _ = decode_chat_session_update(b);
    PlayPacketControl::Handled
}

fn play_c2s_debug_sample_subscription(
    cx: &mut PlayPacketContext<'_>,
    b: &[u8],
) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // debug_sample_subscription: OP>=2 subscribes to the per-tick
    // `debug_sample` push; everyone else is refused fail-closed.
    if let Some(sample_type) = decode_debug_sample_subscription(b) {
        if client_permission_level(&me) >= 2 {
            debug_sample_subscribers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me.eid, sample_type);
        }
    }
    PlayPacketControl::Handled
}

fn play_c2s_lock_difficulty(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // lock_difficulty: OP>=2 only — locks the world difficulty and
    // broadcasts `ChangeDifficulty` with the locked flag.
    if let Some(locked) = decode_lock_difficulty(b) {
        c2s_apply_lock_difficulty(&me, locked);
    }
    PlayPacketControl::Handled
}

fn play_c2s_seen_advancements(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // seen_advancements: OpenedTab carries the tab id,
    // ClosedScreen carries nothing.
    if let Some(state) = decode_seen_advancements(b) {
        seen_advancement_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.eid, state.clone());
        // vanilla `PlayerAdvancements.setSelectedTab` answers the
        // request: OpenedTab echoes the tab, ClosedScreen sends
        // an empty selection.
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x4a,
            encode_play_select_advancements_tab(state.1.as_deref()).1,
        );
    }
    PlayPacketControl::Handled
}

#[cfg(test)]
mod set_clientinfo_1_tests {
    use super::client_information_support::{player_main_hand, player_skin_parts};
    use super::*;

    /// The `ClientInformation` body Megu's own client writes
    /// (`client-app/src/protocol.rs::build_client_information`), field for
    /// field: string locale, signed-byte view distance, `cmv` id, colours,
    /// model-part bitmask, `btg` id, filtering, listing.
    #[allow(clippy::too_many_arguments)]
    fn information_body(
        locale: &str,
        view_distance: i8,
        chat_visibility: i32,
        chat_colors: bool,
        model_customisation: u8,
        main_hand: i32,
        enable_text_filtering: bool,
        allows_listing: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, locale);
        out.push(view_distance as u8);
        write_varint(&mut out, i64::from(chat_visibility));
        out.push(u8::from(chat_colors));
        out.push(model_customisation);
        write_varint(&mut out, i64::from(main_hand));
        out.push(u8::from(enable_text_filtering));
        out.push(u8::from(allows_listing));
        out
    }

    /// Route a body through the production handler with the reference fields
    /// the play loop hands it. `view` is seeded with the value the handler will
    /// clamp to, so a test exercises the store and the metadata broadcast
    /// without pulling the chunk pump in.
    fn announce(me: &Arc<Client>, body: &[u8], view: &mut i32) -> PlayPacketControl {
        let mut retry_chunks = false;
        let mut keepalive = connection_limits::KeepaliveState::new(Instant::now());
        let mut keepalive_sent_at: Option<Instant> = None;
        let mut held_slot = 0i16;
        let mut chat_throttle = connection_limits::ChatThrottle::new(Instant::now());
        let mut move_guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me,
            retry_chunks: &mut retry_chunks,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut keepalive_sent_at,
            view,
            held_slot: &mut held_slot,
            chat_throttle: &mut chat_throttle,
            move_guard: &mut move_guard,
        };
        play_c2s_client_information(&mut cx, body)
    }

    /// The view distance the handler will clamp an announced `2` to, so the
    /// store and metadata paths run without the chunk pump.
    fn announced_view() -> i32 {
        2i32.clamp(2, live_view_distance().max(2))
    }

    /// One uncompressed play frame: `(packet id, body)`.
    fn read_frame(stream: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let mut length = 0i64;
        let mut shift = 0;
        loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).ok()?;
            length |= i64::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return None;
            }
        }
        let mut body = vec![0u8; usize::try_from(length).ok()?];
        stream.read_exact(&mut body).ok()?;
        let mut rest = body.as_slice();
        let id = read_varint(&mut rest)?;
        Some((id, rest.to_vec()))
    }

    /// Leaves the shared client list as it was found, panic or not.
    struct ViewerCleanup(i32);

    impl std::ops::Drop for ViewerCleanup {
        fn drop(&mut self) {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|c| c.eid != self.0);
        }
    }

    #[test]
    fn client_information_decodes_all_eight_fields() {
        let body = information_body("ja_jp", 12, 2, false, 0x45, 0, true, false);
        let info = decode_client_information(&body).expect("a vanilla body decodes");
        assert_eq!(info.locale, "ja_jp");
        assert_eq!(info.view_distance, 12);
        assert_eq!(info.chat_visibility, ChatVisibility::Hidden);
        assert!(!info.chat_colors);
        assert_eq!(info.model_customisation, 0x45);
        assert_eq!(info.main_hand, MainHand::Left);
        assert!(info.enable_text_filtering);
        assert!(!info.allows_listing);
    }

    #[test]
    fn client_information_decode_rejects_what_the_configuration_validator_rejects() {
        // `cmv` has no id 3.
        assert!(decode_client_information(&information_body(
            "en_us", 8, 3, true, 0x7f, 1, false, true
        ))
        .is_none());
        // `btg` has no id 2.
        assert!(decode_client_information(&information_body(
            "en_us", 8, 0, true, 0x7f, 2, false, true
        ))
        .is_none());
        // A trailing byte is not part of the record.
        let mut trailing = information_body("en_us", 8, 0, true, 0x7f, 1, false, true);
        trailing.push(0);
        assert!(decode_client_information(&trailing).is_none());
        // A body shorter than the record.
        let full = information_body("en_us", 8, 0, true, 0x7f, 1, false, true);
        assert!(decode_client_information(&full[..full.len() - 1]).is_none());
    }

    #[test]
    fn client_information_is_stored_per_connection_and_released_with_its_lease() {
        let (first, _first_peer) = effect_tests::client_pair_with_eid(9_100_041);
        let first = Arc::new(first);
        let (second, _second_peer) = effect_tests::client_pair_with_eid(9_100_042);
        let second = Arc::new(second);
        let lease = ClientInformationLease::new(first.eid);
        // Before any announcement the reads answer with the values a vanilla
        // client's `Options` field initialisers pick.
        assert_eq!(player_locale(&first), "en_us");
        assert_eq!(player_skin_parts(&first), 0x7f);
        assert_eq!(player_main_hand(&first), 1);
        assert_eq!(player_chat_visibility(&first), ChatVisibility::Full);
        assert!(player_chat_colors(&first));
        assert!(player_allows_listing(&first));

        let mut view = announced_view();
        let body = information_body("de_de", 2, 1, false, 0x02, 0, true, false);
        assert_eq!(
            announce(&first, &body, &mut view),
            PlayPacketControl::Handled
        );
        assert_eq!(player_locale(&first), "de_de");
        assert_eq!(player_skin_parts(&first), 0x02);
        assert_eq!(player_main_hand(&first), 0);
        assert_eq!(player_chat_visibility(&first), ChatVisibility::System);
        assert!(!player_chat_colors(&first));
        assert!(!player_allows_listing(&first));

        // The store is per player: a second connection that never announced
        // keeps the defaults.
        assert_eq!(player_locale(&second), "en_us");
        assert!(player_allows_listing(&second));

        // The session lease is the disconnect path: dropping it removes the
        // entry, so a later read cannot see a dead connection's settings.
        drop(lease);
        assert_eq!(player_locale(&first), "en_us");
        assert_eq!(player_skin_parts(&first), 0x7f);
        assert!(player_allows_listing(&first));
    }

    #[test]
    fn chat_visibility_matrix_matches_vanilla_acceptance() {
        let (me, _peer) = effect_tests::client_pair_with_eid(9_100_051);
        let me = Arc::new(me);
        let set = |chat_visibility: i32| {
            let info = decode_client_information(&information_body(
                "en_us",
                2,
                chat_visibility,
                true,
                0x7f,
                1,
                false,
                true,
            ))
            .expect("decodes");
            client_information_table()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me.eid, info);
        };

        // FULL — `acceptsChatMessages` true, `acceptsSystemMessages` true.
        set(0);
        assert!(accepts_chat_delivery(&me, ChatDelivery::PlayerChat));
        assert!(accepts_chat_delivery(
            &me,
            ChatDelivery::SystemMessage { overlay: false }
        ));

        // SYSTEM (commands only) — player chat gone, command output kept.
        set(1);
        assert!(!accepts_chat_delivery(&me, ChatDelivery::PlayerChat));
        assert!(accepts_chat_delivery(
            &me,
            ChatDelivery::SystemMessage { overlay: false }
        ));
        assert!(accepts_chat_delivery(
            &me,
            ChatDelivery::SystemMessage { overlay: true }
        ));

        // HIDDEN — `acceptsSystemMessages` returns the overlay flag itself.
        set(2);
        assert!(!accepts_chat_delivery(&me, ChatDelivery::PlayerChat));
        assert!(!accepts_chat_delivery(
            &me,
            ChatDelivery::SystemMessage { overlay: false }
        ));
        assert!(accepts_chat_delivery(
            &me,
            ChatDelivery::SystemMessage { overlay: true }
        ));
        forget_client_information(me.eid);
    }

    #[test]
    fn client_information_update_broadcasts_the_player_metadata_indices() {
        let (me, _me_peer) = effect_tests::client_pair_with_eid(9_100_061);
        let me = Arc::new(me);
        let (viewer, mut viewer_peer) = effect_tests::client_pair_with_eid(9_100_062);
        let viewer = Arc::new(viewer);
        let _cleanup = ViewerCleanup(viewer.eid);
        // The viewer already tracks the player, which is the set vanilla's
        // entity tracker forwards `set_entity_data` to.
        viewer
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(viewer.clone());

        // First announcement: neither field has a previous value, so both rows
        // travel — `DATA_PLAYER_MODE_CUSTOMISATION` 17 then
        // `DATA_PLAYER_MAIN_HAND` 18, each a `Byte` (serializer 0).
        let mut view = announced_view();
        let first = information_body("en_us", 2, 0, true, 0x02, 0, false, true);
        assert_eq!(announce(&me, &first, &mut view), PlayPacketControl::Handled);
        let (id, body) = read_frame(&mut viewer_peer).expect("the viewer receives set_entity_data");
        assert_eq!(id, 0x58);
        let mut rest = body.as_slice();
        assert_eq!(read_varint(&mut rest), Some(i64::from(me.eid)));
        assert_eq!(
            rest,
            &[
                META_INDEX_MODEL_CUSTOMISATION,
                META_SERIALIZER_BYTE,
                0x02,
                META_INDEX_MAIN_HAND,
                META_SERIALIZER_BYTE,
                0,
                META_TERMINATOR,
            ][..]
        );

        // Second announcement: only the main hand moved, so only row 18 is
        // sent — the dirty-entry shape `SynchedEntityData.set` produces.
        let second = information_body("en_us", 2, 0, true, 0x02, 1, false, true);
        assert_eq!(
            announce(&me, &second, &mut view),
            PlayPacketControl::Handled
        );
        let (id, body) = read_frame(&mut viewer_peer).expect("the main-hand row arrives");
        assert_eq!(id, 0x58);
        let mut rest = body.as_slice();
        assert_eq!(read_varint(&mut rest), Some(i64::from(me.eid)));
        assert_eq!(
            rest,
            &[
                META_INDEX_MAIN_HAND,
                META_SERIALIZER_BYTE,
                1,
                META_TERMINATOR,
            ][..]
        );
        forget_client_information(me.eid);
    }
}
