// SPDX-License-Identifier: LGPL-3.0-or-later

/// Equip for a single player without affecting any other player's slots.
#[cfg(feature = "mod-suite")]
pub fn live_mod_equip_accessory(
    player: &str,
    slot_type: &str,
    index: usize,
    item: AccessoryItem,
) -> Result<(), AccessoryError> {
    let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    suite
        .accessories
        .entry(player.to_string())
        .or_insert_with(AccessoryInventory::standard)
        .equip(slot_type, index, item)
}

/// Aggregate the three vanilla attribute-modifier stages for a player.
#[cfg(feature = "mod-suite")]
pub fn live_mod_accessory_attributes(player: &str) -> BTreeMap<String, AttributeTotals> {
    live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .accessories
        .get(player)
        .map(AccessoryInventory::aggregate_attribute_modifiers)
        .unwrap_or_default()
}

/// Probe the armed manifest using the NET-3c MSH1 magic and 32-byte root.
#[cfg(feature = "mod-suite")]
pub fn live_mod_sync_root_hash_probe() -> Option<[u8; 36]> {
    live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mod_sync_root_hash
        .as_ref()
        .map(lmb_sync::encode_root_hash_probe)
}

/// A matching client MSH1 probe avoids a redundant MSY1 transfer. A missing
/// or invalid probe requires the full manifest for reconciliation.
#[cfg(feature = "mod-suite")]
pub fn live_mod_sync_manifest_for_client_probe(client_probe: Option<&[u8]>) -> Option<Vec<u8>> {
    let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(expected), Some(probe)) = (suite.mod_sync_root_hash, client_probe) {
        if let Ok(actual) = lmb_sync::decode_root_hash_probe(probe) {
            if lmb_sync::digest_eq(&actual, &expected) {
                return None;
            }
        }
    }
    suite.mod_sync_body.clone()
}

/// The lifted bindings a [`MixinLiftVerdict`] carries — every binding when
/// fully liftable, the diagnostic `lifted` prefix otherwise. Mirrors the
/// adapter's internal selector; `auto_adapter` only promotes to Tier 2
/// when this slice covers every site.
#[cfg(feature = "mod-suite")]
fn live_lifted_bindings(verdict: &MixinLiftVerdict) -> &[LiftedBinding] {
    match verdict {
        MixinLiftVerdict::FullyLiftable(bindings) => bindings,
        MixinLiftVerdict::RequiresFallback { lifted, .. } => lifted,
    }
}

/// Filename-stem fallback for a JAR the adapter reported without a mod id:
/// the bare name lowercased, the same shape the old inferred-id fallback
/// produced.
#[cfg(feature = "mod-suite")]
fn live_mod_file_stem(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name)
        .to_lowercase()
}

/// `custom_payload` S2C body: `write_str(channel) + raw payload` — the same
/// frame shape `lod_v1_request`/`lod_v1_register` emit.
#[cfg(feature = "mod-suite")]
fn live_mod_payload_body(channel: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(channel.len() + payload.len() + 8);
    write_str(&mut out, channel);
    out.extend_from_slice(payload);
    out
}

/// Local payload table exposed to NeoForge/Fabric loader negotiation.
///
/// The entries are derived from the same live runtime state that actually
/// emits or consumes each play channel: no per-mod hardcoded branch, and no
/// channel is advertised before the corresponding registry/manifest/native
/// runtime is armed. Bundle-declared channels remain bidirectional because a
/// declarative bundle does not encode directionality; every built-in sync
/// stream here is server-to-client and optional, so a vanilla client can still
/// join a server with optional mod support disabled client-side.
///
/// `c:version` stays `required` here because megu cannot speak common networking
/// without it, but it is a *builtin pre-negotiation* payload: NeoForge keeps it
/// in `NetworkRegistry.BUILTIN_PAYLOADS`, resolves it through `CommonVersionTask`
/// (megu's [`neoforge_negotiation::NeoForgeNegotiation::accept_common_version`]),
/// and no client ever lists it in its `neoforge:register` query. The negotiation
/// layer therefore never demands it from the query — see
/// [`neoforge_negotiation::BUILTIN_PRE_NEGOTIATION_CHANNELS`] — and `c:register`
/// advertises only the optional play channels below.
#[cfg(feature = "mod-suite")]
pub fn live_mod_loader_payload_registrations() -> Vec<neoforge_negotiation::LocalPayloadRegistration>
{
    use neoforge_negotiation::{ConnectionProtocol, LocalPayloadRegistration, PacketFlow};

    let mut channels = BTreeSet::new();
    let suite_has_registry;
    {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        suite_has_registry = suite.registry_plan.is_some();
        if suite.mod_sync_body.is_some() {
            channels.insert(lmb_sync::MOD_SYNC_CHANNEL.to_string());
        }
        if suite.active {
            channels.insert(LIVE_MOD_GUI_V1_CHANNEL.to_string());
            channels.insert(CHANNEL_APPLESKIN_EXHAUSTION.to_string());
            channels.insert(CHANNEL_APPLESKIN_SATURATION.to_string());
            channels.extend(suite.unified.custom_channels().iter().cloned());
            channels.insert(LIVE_MOD_SEASON_CHANNEL.to_string());
        }
    }
    if live_create_enabled() || suite_has_registry {
        // MRS1 carries whichever dynamic registry table is armed; an active
        // suite with no registry entries does not advertise an empty stream.
        channels.insert(MOD_REGISTRY_SYNC_CHANNEL.to_string());
    }
    if live_create_enabled() {
        channels.insert(create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC.to_string());
    }
    let magic_has_content = {
        let magic = live_magic_state().lock().unwrap_or_else(|e| e.into_inner());
        !magic.registry.is_empty() || !magic.players.is_empty()
    };
    if magic_has_content {
        // Magic runs independently of the optional bundle suite; negotiate
        // its channel only when content or a player caster actually exists.
        channels.insert(lmb_magic::MAGIC_CHANNEL.to_string());
    }

    let mut registrations = Vec::with_capacity(channels.len() + 1);
    registrations.push(LocalPayloadRegistration::required(
        neoforge_negotiation::COMMON_VERSION_CHANNEL,
        "1",
        ConnectionProtocol::Configuration,
    ));
    registrations.extend(channels.into_iter().map(|channel| {
        let registration =
            LocalPayloadRegistration::optional(channel, "1", ConnectionProtocol::Play);
        if matches!(
            registration.id.as_str(),
            id if id == lmb_sync::MOD_SYNC_CHANNEL
                || id == lmb_sync::MOD_MANIFEST_CHANNEL
                || id == MOD_REGISTRY_SYNC_CHANNEL
                || id == create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC
                || id == lmb_magic::MAGIC_CHANNEL
                || id == LIVE_MOD_SEASON_CHANNEL
                || id == CHANNEL_APPLESKIN_EXHAUSTION
                || id == CHANNEL_APPLESKIN_SATURATION
                || id == LIVE_MOD_GUI_V1_CHANNEL
        ) {
            registration.with_flow(PacketFlow::Clientbound)
        } else {
            registration
        }
    }));
    registrations
}

/// A default build has no JVM payload table: nothing registered a channel, so
/// the configuration-phase negotiation declares only the frozen-registry trio
/// `play_protocol_session.rs` adds. Same call site, no emitted code.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
pub(crate) fn live_mod_loader_payload_registrations(
) -> Vec<megu_proto::neoforge_negotiation::LocalPayloadRegistration> {
    Vec::new()
}

#[cfg(feature = "mod-suite")]
fn live_mod_send_payload(
    socket: &mut TcpStream,
    channel: &str,
    payload: &[u8],
) -> std::io::Result<()> {
    send_packet(
        socket,
        LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
        live_mod_payload_body(channel, payload),
    )
}
