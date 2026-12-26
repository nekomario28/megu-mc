// SPDX-License-Identifier: LGPL-3.0-or-later
//! Sound-event registry and sculk-vibration facts loaded from the pinned
//! `assets/sound_facts_1211.json` artifact.

// ---- sound-event and sculk-vibration facts (`assets/sound_facts_1211.json`) ------------------
//
// Two registries megu used to restate as hand tables: `minecraft:sound_event` (its raw id is the
// zero-based ordinal `Registry.writeById` writes as `id + 1`, i.e. what a client decodes for a
// holder-form sound packet - the 30-entry table in `client-app/src/sound_assets.rs` is a subset
// and the `sound_id` table in `src/play_protocol.rs` drifted by eight entries) and
// `VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT` (the 30-event frequency table in
// `src/redstone.rs`). Both are generated from the pinned 1.21.1 jar by `Extract.java` and written
// by `build_vanilla_data.py`; nothing here lists a sound or a game event by hand.

const SOUND_FACTS_ASSET: &str = "assets/sound_facts_1211.json";
const SOUND_FACTS_FORMAT: f64 = 1.0;
const SOUND_FACTS_GENERATOR: &str = "tools/vanilla_data/gen_vanilla_data.sh";
const SOUND_FACTS_EXTRACTOR: &str = "tools/vanilla_data/Extract.java";
const SOUND_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const SOUND_FACTS_MINECRAFT: &str = "1.21.1";


/// Facts are keyed by the bare registry path: callers spell either the
/// `minecraft:`-prefixed registry id or the bare path.
fn sound_fact_key(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// The object sections of the artifact are `{ name: value }`; an absent section
/// is `None`, a present non-object is an error.
fn sound_fact_section<'a>(
    doc: &'a crate::json::J,
    section: &str,
) -> Result<Option<&'a Vec<(String, crate::json::J)>>, String> {
    use crate::json::{js, J};
    match js(doc, section) {
        None => Ok(None),
        Some(J::Obj(pairs)) => Ok(Some(pairs)),
        Some(_) => Err(format!("{section} is not an object")),
    }
}

pub struct SoundFacts {
    /// `sound_events[ordinal]` is the event name without its `minecraft:` prefix
    /// (`entity.player.levelup`), in registry raw-id order.
    pub sound_events: Vec<String>,
    /// Event name -> zero-based ordinal, the reverse of `sound_events`.
    pub sound_event_ids: std::collections::HashMap<String, u32>,
    /// `GameEvent` registry name without the prefix (`step`) -> the sculk
    /// vibration frequency `getGameEventFrequency` answers for it. An absent
    /// event is frequency 0, the map's default ("no vibration").
    pub game_event_frequencies: std::collections::HashMap<String, u8>,
}

static SOUND_FACTS: std::sync::OnceLock<Option<SoundFacts>> = std::sync::OnceLock::new();

pub fn sound_facts() -> Option<&'static SoundFacts> {
    SOUND_FACTS.get_or_init(load_sound_facts).as_ref()
}

fn load_sound_facts() -> Option<SoundFacts> {
    let Some(bytes) = crate::structure_transform::pinned_data_bytes(SOUND_FACTS_ASSET) else {
        eprintln!(
            "megu-server: sound facts: {SOUND_FACTS_ASSET} is missing; run `{}` (`{}`) to \
             generate the pinned sound-event registry and sculk vibration frequencies. Until \
             then numeric sound ids and vibration frequencies are unavailable",
            SOUND_FACTS_GENERATOR, SOUND_FACTS_EXTRACTOR,
        );
        return None;
    };
    match parse_sound_facts(&bytes) {
        Ok(facts) => Some(facts),
        Err(error) => {
            eprintln!(
                "megu-server: sound facts: {error}; regenerate {SOUND_FACTS_ASSET} with `{}`",
                SOUND_FACTS_GENERATOR,
            );
            None
        }
    }
}

/// Header checks keep a table from another jar or generator from being read as
/// the pinned build's rows; the sound-event ordinals are checked to be the
/// contiguous 0..n-1 registry so a shifted registry fails instead of
/// mislabelling every event past the shift.
pub fn parse_sound_facts(bytes: &[u8]) -> Result<SoundFacts, String> {
    use crate::json::{jarr, jnum, jstr};
    let doc = crate::json::jparse(bytes).ok_or("not a JSON document")?;
    if jnum(&doc, "format") != Some(SOUND_FACTS_FORMAT) {
        return Err(format!(
            "format {:?} != {SOUND_FACTS_FORMAT}",
            jnum(&doc, "format")
        ));
    }
    if jstr(&doc, "minecraft").as_deref() != Some(SOUND_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft {:?} != {SOUND_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft")
        ));
    }
    if jstr(&doc, "jar_sha1").as_deref() != Some(SOUND_FACTS_JAR_SHA1) {
        return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    if jstr(&doc, "extractor").as_deref() != Some(SOUND_FACTS_EXTRACTOR) {
        return Err(format!(
            "extractor {:?} != {SOUND_FACTS_EXTRACTOR}",
            jstr(&doc, "extractor")
        ));
    }
    let mut sound_events = Vec::new();
    let mut sound_event_ids = std::collections::HashMap::new();
    for (ordinal, row) in jarr(&doc, "sound_events")
        .ok_or("no sound_events array")?
        .iter()
        .enumerate()
    {
        let name = row.str();
        if name.is_empty() {
            return Err(format!("sound event {ordinal} has an empty name"));
        }
        // The artifact keys the table by the bare path; a `minecraft:` prefix or
        // a stray namespace here would never be reachable through a lookup.
        if name.contains(':') {
            return Err(format!("sound event {ordinal} is not a bare path: {name}"));
        }
        if sound_event_ids
            .insert(name.to_owned(), ordinal as u32)
            .is_some()
        {
            return Err(format!("duplicate sound event name {name}"));
        }
        sound_events.push(name.to_owned());
    }
    if sound_events.is_empty() {
        return Err("sound_events is empty".to_string());
    }
    let mut game_event_frequencies = std::collections::HashMap::new();
    let Some(pairs) = sound_fact_section(&doc, "game_event_frequencies")? else {
        return Err("no game_event_frequencies section".to_string());
    };
    for (name, frequency) in pairs {
        if name.contains(':') || name.is_empty() {
            return Err(format!(
                "game event {name:?} is not a bare registry path"
            ));
        }
        let frequency = frequency.num();
        // 0 is the map's default ("no vibration") and 15 the loudest resonance,
        // so a row outside 1..=15 is not a frequency the game holds.
        if !(1.0..=15.0).contains(&frequency) || frequency.fract() != 0.0 {
            return Err(format!(
                "game event {name} vibration frequency {frequency} is out of range"
            ));
        }
        if game_event_frequencies
            .insert(name.to_owned(), frequency as u8)
            .is_some()
        {
            return Err(format!("duplicate game event name {name}"));
        }
    }
    if game_event_frequencies.is_empty() {
        return Err("game_event_frequencies is empty".to_string());
    }
    Ok(SoundFacts {
        sound_events,
        sound_event_ids,
        game_event_frequencies,
    })
}

/// Zero-based `minecraft:sound_event` ordinal of the named event, which is the
/// id `Registry.writeById` writes as `ordinal + 1`. `None` when the sound-facts
/// artifact is unloaded or names no such event, and for an event whose id the
/// table does not carry.
///
/// API pin: the `/playsound` numeric sender in `src/play_protocol.rs` and the
/// client's holder-form decoder both resolve through this lookup, so the
/// signature is frozen here while those call sites and this table are reviewed
/// separately.
pub fn sound_event_id_by_name(name: &str) -> Option<u32> {
    sound_facts()?
        .sound_event_ids
        .get(sound_fact_key(name))
        .copied()
}

const _: fn(&str) -> Option<u32> = sound_event_id_by_name;

/// The sculk vibration frequency `VibrationSystem.getGameEventFrequency` answers
/// for the `GameEvent` (`step` -> 1). `None` when the sound-facts artifact is
/// unloaded or the event has no vibration: the map's default is frequency 0,
/// which is "no vibration" rather than a frequency.
///
/// API pin: the sculk sensor/frequency path in `src/redstone.rs`
/// (`rs_sculk_frequency`, a 30-event hand table) moves onto this lookup, so the
/// signature is frozen here while that call and this table are reviewed
/// separately.
pub fn game_event_vibration_frequency(name: &str) -> Option<u8> {
    sound_facts()?
        .game_event_frequencies
        .get(sound_fact_key(name))
        .copied()
}

const _: fn(&str) -> Option<u8> = game_event_vibration_frequency;

/// The `minecraft:sound_event` registry names in ordinal order: `names[ordinal]`
/// is the event a holder-form sound packet's id decodes to, the direction
/// [`sound_event_id_by_name`] reverses.
///
/// API pin: the numeric `sound_id` table in `src/play_protocol.rs` (which carries
/// `writeById` holder numbers, `ordinal + 1`) and the holder-form diagnostics
/// move onto this table, so the accessor is frozen here while those call sites
/// and this table are reviewed separately.
pub fn sound_event_names() -> Option<&'static [String]> {
    Some(sound_facts()?.sound_events.as_slice())
}

const _: fn() -> Option<&'static [String]> = sound_event_names;
