// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for `assets/level_event_sounds_1211.json` — the
//! sound half of vanilla `LevelRenderer.levelEvent`/`globalLevelEvent` that
//! `tools/level_event_sounds.py` disassembles from the pinned 1.21.1 client jar.
//!
//! Vanilla owner: `LevelRenderer.levelEvent(int, BlockPos, int)` and its
//! `globalLevelEvent` sibling — one `switch` case per event id, each pushing a
//! `SoundEvents` entry (or reading the destroyed block state's `SoundType`), a
//! `SoundSource`, and the two floats `SoundManager.play` receives. Megu owner:
//! this crate's `level_event_sounds` module, the only production reader of that
//! document. A row the table does not carry (a modded id, or an artifact that
//! failed validation) answers `None`, and callers keep their documented
//! no-fact path instead of a hand-kept per-id table.
//!
//! A float the case computes arrives twice: `volume_formula`/`pitch_formula` is
//! the Java source a human reads, `volume_term`/`pitch_term` the same expression
//! as a [`FloatTerm`] a consumer evaluates with its own random source — so
//! nothing here parses Java and no volume or pitch is guessed.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

/// Artifact file name, inside the host's `assets/` directory.
pub const ARTIFACT: &str = "level_event_sounds_1211.json";
const ARTIFACT_RELATIVE: &str = "assets/level_event_sounds_1211.json";
const FORMAT: u64 = 1;
const EXTRACTOR_VERSION: u64 = 1;
const MINECRAFT: &str = "1.21.1";
/// The pinned 1.21.1 **client** jar the extractor disassembles.
const CLIENT_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// `block_sound_group:` resolver prefix — the case reads a `SoundType` getter,
/// so its sound is the destroyed block state's own sound group.
const BLOCK_GROUP_PREFIX: &str = "block_sound_group:";

/// Where a row's volume and pitch come from.
///
/// Only [`FloatOwner::Handler`] carries both: the level-event case itself
/// pushed them. The other three say whose fact the floats are, so a `None`
/// float never reads as "the vanilla default".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatOwner {
    /// The level-event case itself pushes both.
    Handler,
    /// The case computes them from the event's `data` field, which only a live
    /// level can evaluate.
    EventData,
    /// Another owner (the composter, the trial spawner) plays the sound.
    Delegate,
    /// The case stops a sound instance instead of starting one.
    Stop,
}

/// Which `SoundType` scalar a term reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundGroupScalar {
    Volume,
    Pitch,
}

/// The arithmetic a level-event case applies to its floats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// One float the level-event case computes, in the shape the artifact states it.
#[derive(Clone, Debug, PartialEq)]
pub enum FloatTerm {
    /// A pushed number.
    Literal(f32),
    /// One `RandomSource.nextFloat()` draw.
    Random,
    /// The destroyed block state's `SoundType` scalar.
    SoundGroup(SoundGroupScalar),
    Op(FloatOp, Box<FloatTerm>, Box<FloatTerm>),
}

impl FloatTerm {
    /// Evaluate the term: `draw` answers one `RandomSource.nextFloat()` and
    /// `group` supplies the destroyed block state's `(volume, pitch)` scalars.
    ///
    /// `None` means the term needs a fact this call did not supply.
    pub fn eval(&self, draw: &mut dyn FnMut() -> f32, group: Option<(f32, f32)>) -> Option<f32> {
        match self {
            FloatTerm::Literal(value) => Some(*value),
            FloatTerm::Random => Some(draw()),
            FloatTerm::SoundGroup(SoundGroupScalar::Volume) => group.map(|scalars| scalars.0),
            FloatTerm::SoundGroup(SoundGroupScalar::Pitch) => group.map(|scalars| scalars.1),
            FloatTerm::Op(op, left, right) => {
                let left = left.eval(draw, group)?;
                let right = right.eval(draw, group)?;
                match op {
                    FloatOp::Add => Some(left + right),
                    FloatOp::Sub => Some(left - right),
                    FloatOp::Mul => Some(left * right),
                    FloatOp::Div => {
                        if right == 0.0 {
                            None
                        } else {
                            Some(left / right)
                        }
                    }
                }
            }
        }
    }
}

/// One `LevelRenderer.levelEvent`/`globalLevelEvent` switch case.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelEventSound {
    pub event: i32,
    /// The `LevelEvent` constant that names the case (`SOUND_ANVIL_USE`).
    pub constant: Option<String>,
    /// Whether the case is dispatched by `globalLevelEvent`.
    pub global: bool,
    /// Sound event path without a namespace (`block.anvil.use`), `None` when
    /// the case's sound comes from `data` or belongs to another owner.
    pub sound: Option<String>,
    /// `SoundSource` constant the case passes (`BLOCKS`, `HOSTILE`, ...).
    pub source: Option<String>,
    /// That source's ordinal — the wire category id a sound packet carries.
    pub source_id: Option<u8>,
    /// The volume the case pushes, `None` when it computes one.
    pub volume: Option<f32>,
    /// The pitch the case pushes, `None` when it computes one.
    pub pitch: Option<f32>,
    pub volume_formula: Option<String>,
    pub pitch_formula: Option<String>,
    pub volume_term: Option<FloatTerm>,
    pub pitch_term: Option<FloatTerm>,
    pub floats: FloatOwner,
    /// The `SoundType` member (`break`, `place`, ...) the destroyed block state
    /// names, for `block_sound_group:` rows.
    pub block_sound_group: Option<String>,
    /// The resolver the row carries when its sound is not a constant.
    pub resolver: Option<String>,
}

impl LevelEventSound {
    /// Project this row onto one arriving event at `pos`, whose `data` field
    /// chose the sound for the `block_sound_group:` and jukebox rows.
    pub fn cue(&self, pos: [i32; 3], data: i32, global: bool) -> LevelEventSoundCue {
        LevelEventSoundCue {
            event: self.event,
            center: [
                pos[0] as f32 + 0.5,
                pos[1] as f32 + 0.5,
                pos[2] as f32 + 0.5,
            ],
            global,
            name: self
                .sound
                .as_ref()
                .map(|sound| format!("minecraft:{sound}")),
            source: self.source.clone(),
            source_id: self.source_id,
            volume: self.volume,
            pitch: self.pitch,
            volume_term: self.volume_term.clone(),
            pitch_term: self.pitch_term.clone(),
            block_sound_group: self.block_sound_group.clone(),
            data,
        }
    }
}

/// One sound command a `level_event` produced, for a consumer that owns an
/// audio runtime.
///
/// The projection keeps what the wire did not carry: the source category, the
/// floats (literal or term), and the block whose `SoundType` names the sound.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelEventSoundCue {
    pub event: i32,
    /// The block position the event named, centred: vanilla plays there.
    pub center: [f32; 3],
    pub global: bool,
    /// `minecraft:`-prefixed sound event name, `None` when another owner names
    /// the sound.
    pub name: Option<String>,
    pub source: Option<String>,
    pub source_id: Option<u8>,
    pub volume: Option<f32>,
    pub pitch: Option<f32>,
    pub volume_term: Option<FloatTerm>,
    pub pitch_term: Option<FloatTerm>,
    /// For a `block_sound_group:` row: the `SoundType` member whose sound the
    /// block state `data` names.
    pub block_sound_group: Option<String>,
    /// The event's `data` field as it arrived.
    pub data: i32,
}

/// The artifact: every level-event case the pinned jar dispatches.
#[derive(Debug)]
pub struct LevelEventSoundFacts {
    sources: Vec<String>,
    events: Vec<LevelEventSound>,
    by_event: BTreeMap<i32, usize>,
}

impl LevelEventSoundFacts {
    /// Parse and validate one artifact file. Exposed for tests; runtime
    /// consumers go through [`active`].
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if bytes.len() > MAX_BYTES {
            return Err(format!(
                "{}: artifact exceeds {MAX_BYTES} bytes",
                path.display()
            ));
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::from_json(&doc).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn from_json(doc: &JsonValue) -> Result<Self, String> {
        if doc.get("format").and_then(JsonValue::as_u64) != Some(FORMAT) {
            return Err("unsupported format".to_owned());
        }
        if doc.get("extractor_version").and_then(JsonValue::as_u64) != Some(EXTRACTOR_VERSION) {
            return Err("unsupported extractor_version".to_owned());
        }
        if doc.get_str("minecraft") != Some(MINECRAFT) {
            return Err("artifact is not for minecraft 1.21.1".to_owned());
        }
        if doc.get_str("jar_sha1") != Some(CLIENT_JAR_SHA1) {
            return Err("artifact was not extracted from the pinned 1.21.1 client jar".to_owned());
        }
        let source_rows = doc
            .get("sound_sources")
            .and_then(JsonValue::as_array)
            .ok_or("sound_sources is not an array")?;
        let mut sources = Vec::with_capacity(source_rows.len());
        for (index, row) in source_rows.iter().enumerate() {
            // The ordinal is the declaration position, which is the wire
            // category id; a shifted row would move every event's category.
            if row.get("id").and_then(JsonValue::as_u64) != Some(index as u64) {
                return Err(format!("sound source {index} does not carry its ordinal"));
            }
            sources.push(
                row.get_str("name")
                    .ok_or("sound source row missing name")?
                    .to_owned(),
            );
        }
        let event_rows = doc
            .get("events")
            .and_then(JsonValue::as_array)
            .ok_or("events is not an array")?;
        let mut events = Vec::with_capacity(event_rows.len());
        let mut by_event = BTreeMap::new();
        for row in event_rows {
            let event = row
                .get("id")
                .and_then(JsonValue::as_i64)
                .ok_or("event row missing id")?;
            let event = i32::try_from(event).map_err(|_| "event id out of range")?;
            let parsed = parse_row(row, event, &sources)?;
            if by_event.insert(event, events.len()).is_some() {
                return Err(format!("event {event} appears twice"));
            }
            events.push(parsed);
        }
        if events.is_empty() {
            return Err("artifact carries no level events".to_owned());
        }
        Ok(Self {
            sources,
            events,
            by_event,
        })
    }

    /// The `SoundSource` names in declaration order; the index is the ordinal
    /// `LevelEventSound::source_id` uses and the wire category id.
    pub fn sound_sources(&self) -> &[String] {
        &self.sources
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// The row for one `level_event` id, `None` for an id the jar does not
    /// dispatch.
    pub fn event(&self, event: i32) -> Option<&LevelEventSound> {
        let index = *self.by_event.get(&event)?;
        self.events.get(index)
    }

    /// The cue one arriving event produces, `None` when the id is not a
    /// vanilla case.
    pub fn cue(
        &self,
        event: i32,
        pos: [i32; 3],
        data: i32,
        global: bool,
    ) -> Option<LevelEventSoundCue> {
        Some(self.event(event)?.cue(pos, data, global))
    }
}

fn parse_row(row: &JsonValue, event: i32, sources: &[String]) -> Result<LevelEventSound, String> {
    let detail = |message: String| format!("event {event}: {message}");
    let floats = match row.get_str("floats") {
        Some("handler") => FloatOwner::Handler,
        Some("event_data") => FloatOwner::EventData,
        Some("delegate") => FloatOwner::Delegate,
        Some("stop") => FloatOwner::Stop,
        other => {
            return Err(detail(format!("float owner {other:?} is not a known kind")));
        }
    };
    let source_id = match row.get("source_id") {
        None | Some(JsonValue::Null) => None,
        Some(value) => {
            let ordinal = value
                .as_u64()
                .ok_or_else(|| detail("source_id is not a number".to_owned()))?;
            let ordinal =
                u8::try_from(ordinal).map_err(|_| detail("source_id out of range".to_owned()))?;
            if usize::from(ordinal) >= sources.len() {
                return Err(detail(format!("source_id {ordinal} is out of range")));
            }
            Some(ordinal)
        }
    };
    let sound = row.get_str("sound").map(str::to_owned);
    let source = row.get_str("source").map(str::to_owned);
    match (&source, source_id) {
        (Some(name), Some(ordinal)) => {
            if sources.get(usize::from(ordinal)) != Some(name) {
                return Err(detail(format!(
                    "source {name} is not the source at ordinal {ordinal}"
                )));
            }
        }
        (None, None) => {}
        _ => {
            return Err(detail(
                "row carries a source name and no ordinal".to_owned(),
            ))
        }
    }
    if sound.is_some() && (source.is_none() || source_id.is_none()) {
        return Err(detail("row carries a sound and no sound source".to_owned()));
    }
    let scalar = |key: &str| -> Result<Option<f32>, String> {
        match row.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .map(|number| Some(number as f32))
                .ok_or_else(|| detail(format!("{key} is not a number"))),
        }
    };
    let term = |key: &str| -> Result<Option<FloatTerm>, String> {
        match row.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(value) => parse_term(value)
                .map(Some)
                .map_err(|error| detail(format!("{key}: {error}"))),
        }
    };
    let volume = scalar("volume")?;
    let pitch = scalar("pitch")?;
    let volume_term = term("volume_term")?;
    let pitch_term = term("pitch_term")?;
    for (label, literal, expression) in [
        ("volume", volume, &volume_term),
        ("pitch", pitch, &pitch_term),
    ] {
        if literal.is_some() && expression.is_some() {
            return Err(detail(format!("{label} is both a literal and a term")));
        }
    }
    if floats == FloatOwner::Handler
        && ((volume.is_none() && volume_term.is_none())
            || (pitch.is_none() && pitch_term.is_none()))
    {
        return Err(detail(
            "handler floats are incomplete, so a play would guess one".to_owned(),
        ));
    }
    let resolver = row.get_str("resolver").map(str::to_owned);
    let block_sound_group = resolver
        .as_deref()
        .and_then(|resolver| resolver.strip_prefix(BLOCK_GROUP_PREFIX))
        .map(str::to_owned);
    Ok(LevelEventSound {
        event,
        constant: row.get_str("constant").map(str::to_owned),
        global: row.get_bool("global", false),
        sound,
        source,
        source_id,
        volume,
        pitch,
        volume_formula: row.get_str("volume_formula").map(str::to_owned),
        pitch_formula: row.get_str("pitch_formula").map(str::to_owned),
        volume_term,
        pitch_term,
        floats,
        block_sound_group,
        resolver,
    })
}

fn parse_term(value: &JsonValue) -> Result<FloatTerm, String> {
    if let Some(literal) = value.get("literal") {
        let literal = literal.as_f64().ok_or("literal is not a number")?;
        return Ok(FloatTerm::Literal(literal as f32));
    }
    if value.get_bool("random", false) {
        return Ok(FloatTerm::Random);
    }
    if let Some(scalar) = value.get_str("sound_group") {
        return match scalar {
            "volume" => Ok(FloatTerm::SoundGroup(SoundGroupScalar::Volume)),
            "pitch" => Ok(FloatTerm::SoundGroup(SoundGroupScalar::Pitch)),
            other => Err(format!(
                "sound group scalar {other:?} is not volume or pitch"
            )),
        };
    }
    let op = value
        .get_str("op")
        .ok_or("term is neither literal, random, sound_group nor op")?;
    let op = match op {
        "+" => FloatOp::Add,
        "-" => FloatOp::Sub,
        "*" => FloatOp::Mul,
        "/" => FloatOp::Div,
        other => return Err(format!("unknown operator {other:?}")),
    };
    let left = parse_term(value.get("left").ok_or("term is missing left")?)?;
    let right = parse_term(value.get("right").ok_or("term is missing right")?)?;
    Ok(FloatTerm::Op(op, Box::new(left), Box::new(right)))
}

enum Slot {
    Loaded(&'static LevelEventSoundFacts),
    Missing(String),
}

static ACTIVE: OnceLock<Slot> = OnceLock::new();

/// The process-wide facts, loaded from the standard asset roots on first use.
pub fn active() -> Option<&'static LevelEventSoundFacts> {
    match install() {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// Diagnostic reason when the process-wide level-event sound facts failed to
/// load, so the fallback path stays observable.
pub fn missing_reason() -> Option<&'static str> {
    match install() {
        Slot::Loaded(_) => None,
        Slot::Missing(reason) => Some(reason.as_str()),
    }
}

fn install() -> &'static Slot {
    ACTIVE.get_or_init(|| {
        let Some(path) = crate::world::world_asset_file(ARTIFACT) else {
            return Slot::Missing(format!("{ARTIFACT_RELATIVE} not found"));
        };
        match LevelEventSoundFacts::load(&path) {
            Ok(facts) => Slot::Loaded(Box::leak(Box::new(facts))),
            Err(error) => {
                let reason = format!("{}: {error}", path.display());
                eprintln!("megu-client: level event sound facts: {reason}");
                Slot::Missing(reason)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real generated artifact, when this checkout has one (it is a local
    /// generator output, `.gitignore`d like every other `assets/**/*_1211*`).
    fn artifact_path() -> Option<std::path::PathBuf> {
        crate::world::world_asset_file(ARTIFACT)
    }

    fn artifact_facts() -> Option<LevelEventSoundFacts> {
        let path = artifact_path()?;
        LevelEventSoundFacts::load(&path).ok()
    }

    fn fixture() -> String {
        r#"{
  "format": 1,
  "extractor_version": 1,
  "generated_by": "tools/level_event_sounds.py",
  "minecraft": "1.21.1",
  "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
  "sound_sources": [
    {"id": 0, "name": "MASTER"},
    {"id": 1, "name": "MUSIC"},
    {"id": 2, "name": "RECORDS"},
    {"id": 3, "name": "WEATHER"},
    {"id": 4, "name": "BLOCKS"}
  ],
  "events": [
    {"id": 1030, "constant": "SOUND_ANVIL_USE", "global": false,
     "sound": "block.anvil.use", "source": "BLOCKS", "source_id": 4,
     "volume": 1.0, "pitch": 1.0, "volume_formula": null,
     "pitch_formula": null, "volume_term": null, "pitch_term": null,
     "distance_delay": 0, "floats": "handler", "data_dependent": false,
     "resolver": null, "delegates": null},
    {"id": 2001, "constant": "PARTICLES_DESTROY_BLOCK", "global": false,
     "sound": null, "source": "BLOCKS", "source_id": 4,
     "volume": null, "pitch": null,
     "volume_formula": "((sound_group.volume+1.0)/2.0)",
     "pitch_formula": "(sound_group.pitch*0.8)",
     "volume_term": {"op": "/", "left": {"op": "+", "left": {"sound_group": "volume"},
                                         "right": {"literal": 1.0}},
                     "right": {"literal": 2.0}},
     "pitch_term": {"op": "*", "left": {"sound_group": "pitch"},
                    "right": {"literal": 0.8}},
     "distance_delay": 0, "floats": "handler", "data_dependent": true,
     "resolver": "block_sound_group:break", "delegates": null}
  ]
}"#
        .to_owned()
    }

    fn parse(text: &str) -> Result<LevelEventSoundFacts, String> {
        let doc = megu_core::json::parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|error| error.to_string())?;
        LevelEventSoundFacts::from_json(&doc)
    }

    #[test]
    fn parses_rows_and_sources() {
        let facts = parse(&fixture()).expect("fixture parses");
        assert_eq!(facts.event_count(), 2);
        assert_eq!(facts.sound_sources().len(), 5);
        assert_eq!(
            facts.sound_sources().first().map(String::as_str),
            Some("MASTER")
        );
        let anvil = facts.event(1030).expect("1030 resolves");
        assert_eq!(anvil.constant.as_deref(), Some("SOUND_ANVIL_USE"));
        assert_eq!(anvil.sound.as_deref(), Some("block.anvil.use"));
        assert_eq!(anvil.source.as_deref(), Some("BLOCKS"));
        assert_eq!(anvil.source_id, Some(4));
        assert_eq!(anvil.volume, Some(1.0));
        assert_eq!(anvil.floats, FloatOwner::Handler);
        assert!(facts.event(9999).is_none());
    }

    #[test]
    fn evaluates_a_block_group_term() {
        let facts = parse(&fixture()).expect("fixture parses");
        let break_block = facts.event(2001).expect("2001 resolves");
        assert_eq!(break_block.block_sound_group.as_deref(), Some("break"));
        let mut draw = || 0.0;
        // `(volume + 1) / 2` and `pitch * 0.8` over a stone-like group.
        let stone = Some((1.0_f32, 0.8_f32));
        let volume = break_block
            .volume_term
            .as_ref()
            .and_then(|term| term.eval(&mut draw, stone));
        assert_eq!(volume, Some(1.0));
        let pitch = break_block
            .pitch_term
            .as_ref()
            .and_then(|term| term.eval(&mut draw, stone));
        assert!((pitch.unwrap_or_default() - 0.64).abs() < 1e-6);
        // A term that needs the group answers `None` instead of guessing.
        assert_eq!(
            break_block
                .pitch_term
                .as_ref()
                .and_then(|term| term.eval(&mut draw, None)),
            None
        );
    }

    #[test]
    fn evaluates_a_random_term() {
        let term: FloatTerm = parse_term(
            &megu_core::json::parse_json_with_limits(
                r#"{"op": "+", "left": {"op": "*", "left": {"random": true},
                    "right": {"literal": 0.4}}, "right": {"literal": 0.8}}"#,
                JsonLimits::default(),
                true,
            )
            .expect("term fixture parses"),
        )
        .expect("term parses");
        let mut draws = [0.0_f32, 0.5, 1.0].into_iter();
        let mut draw = || draws.next().unwrap_or(0.0);
        // `draw * 0.4 + 0.8`: the two ends of vanilla's portal-travel pitch.
        let low = term.eval(&mut draw, None).unwrap_or_default();
        let mid = term.eval(&mut draw, None).unwrap_or_default();
        let high = term.eval(&mut draw, None).unwrap_or_default();
        assert!((low - 0.8).abs() < 1e-6);
        assert!((mid - 1.0).abs() < 1e-6);
        assert!((high - 1.2).abs() < 1e-6);
    }

    #[test]
    fn refuses_wrong_provenance() {
        let bad = fixture().replace(
            "30c73b1c5da787909b2f73340419fdf13b9def88",
            "0".repeat(40).as_str(),
        );
        assert!(parse(&bad).is_err());
        let stale = fixture().replace("\"extractor_version\": 1", "\"extractor_version\": 0");
        assert!(parse(&stale).is_err());
    }

    #[test]
    fn refuses_a_shifted_sound_source() {
        // The ordinal is the wire category id, so a source row that does not
        // carry its own position must not load.
        let bad = fixture().replace(
            r#"{"id": 1, "name": "MUSIC"}"#,
            r#"{"id": 9, "name": "MUSIC"}"#,
        );
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn refuses_a_handler_row_with_a_missing_float() {
        let bad = fixture().replace(
            r#""volume": 1.0, "pitch": 1.0, "volume_formula": null"#,
            r#""volume": null, "pitch": 1.0, "volume_formula": null"#,
        );
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn refuses_a_row_whose_source_ordinal_disagrees() {
        let bad = fixture().replace(
            r#""source": "BLOCKS", "source_id": 4,
     "volume": 1.0"#,
            r#""source": "BLOCKS", "source_id": 0,
     "volume": 1.0"#,
        );
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn generated_artifact_resolves_the_vanilla_anchors() {
        let Some(facts) = artifact_facts() else {
            eprintln!("level event sound facts absent; run tools/level_event_sounds.py --write");
            return;
        };
        // The five events a player meets first, plus the dynamic families.
        let dispenser = facts.event(1000).expect("1000 dispenser");
        assert_eq!(dispenser.sound.as_deref(), Some("block.dispenser.dispense"));
        assert_eq!(dispenser.source.as_deref(), Some("BLOCKS"));
        assert_eq!((dispenser.volume, dispenser.pitch), (Some(1.0), Some(1.0)));
        let wither = facts.event(1023).expect("1023 wither spawn");
        assert_eq!(wither.sound.as_deref(), Some("entity.wither.spawn"));
        assert!(wither.global);
        let dragon = facts.event(1028).expect("1028 dragon death");
        assert_eq!(dragon.sound.as_deref(), Some("entity.ender_dragon.death"));
        assert_eq!(dragon.volume, Some(5.0));
        let anvil = facts.event(1030).expect("1030 anvil use");
        assert_eq!(anvil.sound.as_deref(), Some("block.anvil.use"));
        assert_eq!(anvil.source_id, Some(4));
        let portal = facts.event(1038).expect("1038 end portal open");
        assert_eq!(portal.sound.as_deref(), Some("block.end_portal.spawn"));
        assert!(portal.global);
        // 2001 carries no constant sound: the destroyed state's group names it,
        // and both floats are the group's own scalars.
        let destroy = facts.event(2001).expect("2001 destroy block");
        assert_eq!(destroy.block_sound_group.as_deref(), Some("break"));
        assert!(destroy.sound.is_none());
        let mut draw = || 0.5;
        assert_eq!(
            destroy
                .pitch_term
                .as_ref()
                .and_then(|term| term.eval(&mut draw, Some((1.0, 1.0)))),
            Some(0.8)
        );
        // 2013 smashes particles only: the row records the owner that plays it
        // instead of inventing a sound.
        let smash = facts.event(2013).expect("2013 mace smash");
        assert_eq!(smash.floats, FloatOwner::Delegate);
        assert!(smash.sound.is_none());
        assert_eq!(facts.sound_sources().len(), 10);
    }

    #[test]
    fn generated_artifact_cues_a_block_centre() {
        let Some(facts) = artifact_facts() else {
            return;
        };
        let cue = facts.cue(1030, [4, -2, 7], 0, false).expect("1030 cues");
        assert_eq!(cue.center, [4.5, -1.5, 7.5]);
        assert_eq!(cue.name.as_deref(), Some("minecraft:block.anvil.use"));
        assert_eq!(cue.source_id, Some(4));
        assert_eq!(cue.volume, Some(1.0));
        assert!(cue.pitch.is_none());
        let mut mid = || 0.5;
        assert_eq!(
            cue.pitch_term
                .as_ref()
                .and_then(|term| term.eval(&mut mid, None)),
            Some(0.95)
        );
        assert!(facts.cue(9999, [0, 0, 0], 0, false).is_none());
    }
}
