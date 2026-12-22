// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for `assets/block_sound_facts_1211.json` — the
//! per-block `SoundType` (break/place/step/hit/fall events plus the group's
//! volume and pitch) and the per-`NoteBlockInstrument` sound event that
//! `tools/block_sound_facts.py` extracts from the pinned 1.21.1 server jar's
//! live registries.
//!
//! This module is the client crate's only production reader of that document.
//! A block name the table does not carry (a modded block, or an artifact that
//! failed validation) answers `None`; callers render their documented
//! no-fact path rather than a hand-kept per-block table.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

/// Artifact file name, inside the host's `assets/` directory.
pub const ARTIFACT: &str = "block_sound_facts_1211.json";
const ARTIFACT_RELATIVE: &str = "assets/block_sound_facts_1211.json";
const FORMAT: u64 = 1;
/// 2 adds the `note_block_instruments` section; 1 is still readable because the
/// section is optional and an older artifact keeps a valid group table.
const EXTRACTOR_VERSION: u64 = 2;
const OLDEST_EXTRACTOR_VERSION: u64 = 1;
const MINECRAFT: &str = "1.21.1";
/// The pinned 1.21.1 **server** jar `tools/block_sound_facts.py` extracts
/// from — sound groups are a shared registry fact, identical in both jars.
const JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// One vanilla `SoundType` row: the five events a block state can trigger
/// plus the group's volume/pitch scalars. Sound names carry no namespace —
/// emitters prefix `minecraft:` exactly like the wire identifier form.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockSoundGroup {
    pub volume: f32,
    pub pitch: f32,
    pub break_sound: String,
    pub place_sound: String,
    pub step_sound: String,
    pub hit_sound: String,
    pub fall_sound: String,
}

#[derive(Debug)]
pub struct BlockSoundFacts {
    groups: Vec<BlockSoundGroup>,
    /// Bare block name (`stone`, `oak_planks`, ...) -> group index.
    by_name: BTreeMap<String, usize>,
    /// `NoteBlockInstrument` serialized name (`harp`, `zombie`, ...) -> the
    /// canonical sound-event path instrument plays.
    note_block_instruments: BTreeMap<String, String>,
}

impl BlockSoundFacts {
    /// Parse and validate one artifact file. Exposed for tests; runtime
    /// consumers go through [`active`]/[`install_from_assets_dir`].
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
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
        let version = doc.get("extractor_version").and_then(JsonValue::as_u64);
        match version {
            Some(version) if (OLDEST_EXTRACTOR_VERSION..=EXTRACTOR_VERSION).contains(&version) => {}
            _ => return Err("unsupported extractor_version".to_owned()),
        }
        if doc.get_str("minecraft") != Some(MINECRAFT) {
            return Err("artifact is not for minecraft 1.21.1".to_owned());
        }
        if doc.get_str("jar_sha1") != Some(JAR_SHA1) {
            return Err("artifact was not extracted from the pinned 1.21.1 jar".to_owned());
        }
        let group_list = doc
            .get("groups")
            .and_then(JsonValue::as_array)
            .ok_or("groups is not an array")?;
        let mut groups = Vec::with_capacity(group_list.len());
        for (index, row) in group_list.iter().enumerate() {
            let event = |key: &str| -> Result<String, String> {
                row.get_str(key)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("group {index} missing {key}"))
            };
            let scalar = |key: &str| -> Result<f32, String> {
                row.get(key)
                    .and_then(JsonValue::as_f64)
                    .map(|v| v as f32)
                    .ok_or_else(|| format!("group {index} missing {key}"))
            };
            groups.push(BlockSoundGroup {
                volume: scalar("volume")?,
                pitch: scalar("pitch")?,
                break_sound: event("break")?,
                place_sound: event("place")?,
                step_sound: event("step")?,
                hit_sound: event("hit")?,
                fall_sound: event("fall")?,
            });
        }
        let block_list = doc
            .get("blocks")
            .and_then(JsonValue::as_array)
            .ok_or("blocks is not an array")?;
        let mut by_name = BTreeMap::new();
        for row in block_list {
            let name = row
                .get_str("name")
                .ok_or("block row missing name")?
                .to_owned();
            let group = row
                .get("group")
                .and_then(JsonValue::as_u64)
                .and_then(|g| usize::try_from(g).ok())
                .filter(|g| *g < groups.len())
                .ok_or("block row has an out-of-range group")?;
            by_name.insert(name, group);
        }
        // Additive section: absent in an `extractor_version` 1 artifact, where it
        // is the documented no-fact answer rather than a defect. Present, it has
        // to be a complete object of bare event paths — a half-read instrument
        // table would play the wrong sound instead of none.
        let mut note_block_instruments = BTreeMap::new();
        if let Some(section) = doc.get("note_block_instruments") {
            let entries = section
                .as_object()
                .ok_or("note_block_instruments is not an object")?;
            for (instrument, sound) in entries {
                let sound = sound
                    .as_str()
                    .ok_or_else(|| format!("note block instrument {instrument} is not a string"))?;
                if sound.is_empty() || sound.contains(':') || sound.contains('/') {
                    return Err(format!(
                        "note block instrument {instrument} sound {sound:?} is not a bare event path"
                    ));
                }
                note_block_instruments.insert(instrument.clone(), sound.to_owned());
            }
        }
        Ok(Self {
            groups,
            by_name,
            note_block_instruments,
        })
    }

    /// The `SoundType` row for a bare block name (`stone`), `None` for names
    /// outside the vanilla 1.21.1 table (modded blocks) or the air group.
    pub fn group_of(&self, name: &str) -> Option<&BlockSoundGroup> {
        let index = *self.by_name.get(name)?;
        self.groups.get(index)
    }

    /// The canonical sound-event path a vanilla `NoteBlockInstrument` plays,
    /// keyed by the enum's serialized name (`harp`, `iron_xylophone`, `zombie`,
    /// `dragon`, ...). `None` for a name outside the table and for an artifact
    /// predating the section.
    ///
    /// `custom_head` answers `ui.button.click`, which is vanilla's stored
    /// placeholder: the note block resolves a real custom-head sound per position
    /// from the head itself, so that path must not be played for a head.
    pub fn note_block_instrument_sound(&self, instrument: &str) -> Option<&str> {
        self.note_block_instruments
            .get(instrument)
            .map(String::as_str)
    }
}

enum Slot {
    Loaded(&'static BlockSoundFacts),
    Missing(String),
}

static ACTIVE: OnceLock<Slot> = OnceLock::new();

/// Install the facts from one host assets directory, or return the ones
/// already installed.
pub fn install_from_assets_dir(assets_dir: &Path) -> Option<&'static BlockSoundFacts> {
    match install(&[assets_dir.join(ARTIFACT)]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// The process-wide facts, loaded from the standard asset roots on first use.
pub fn active() -> Option<&'static BlockSoundFacts> {
    match install(&[]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// Diagnostic reason when the process-wide block sound facts failed to load.
pub fn missing_reason() -> Option<&'static str> {
    match install(&[]) {
        Slot::Loaded(_) => None,
        Slot::Missing(reason) => Some(reason.as_str()),
    }
}

/// The installed artifact's sound-event path for one `NoteBlockInstrument`
/// serialized name (`"block.note_block.imitate.zombie"` for `"zombie"`), or
/// `None` when no artifact is installed, the instrument is unknown, or the
/// artifact predates the instrument section.
pub fn installed_note_block_instrument_sound(instrument: &str) -> Option<&'static str> {
    active()?.note_block_instrument_sound(instrument)
}

fn install(extra: &[PathBuf]) -> &'static Slot {
    ACTIVE.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = extra.to_vec();
        candidates.push(PathBuf::from(ARTIFACT_RELATIVE));
        candidates.push(PathBuf::from(format!("../{ARTIFACT_RELATIVE}")));
        // The graphics/world artifacts and this one are generated into the
        // same assets directory; probe beside the one that already resolved.
        if let Some(source) = megu_client::visual_facts::active_source() {
            if let Some(dir) = source.path.parent() {
                candidates.push(dir.join(ARTIFACT));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().skip(1).take(4) {
                candidates.push(ancestor.join(ARTIFACT_RELATIVE));
            }
        }
        let mut searched: Vec<String> = Vec::new();
        for candidate in candidates {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match BlockSoundFacts::load(&candidate) {
                Ok(facts) => Slot::Loaded(Box::leak(Box::new(facts))),
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    eprintln!("megu-client: block sound facts: {reason}");
                    Slot::Missing(reason)
                }
            };
        }
        Slot::Missing(format!(
            "{ARTIFACT_RELATIVE} not found (searched {})",
            searched.join(", ")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        r#"{
  "format": 1,
  "extractor_version": 1,
  "generated_by": "tools/block_sound_facts.py",
  "minecraft": "1.21.1",
  "jar_sha1": "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
  "groups": [
    {"volume": 1.0, "pitch": 1.0,
     "break": "block.stone.break", "place": "block.stone.place",
     "step": "block.stone.step", "hit": "block.stone.hit",
     "fall": "block.stone.fall"},
    {"volume": 0.9, "pitch": 0.8,
     "break": "block.sand.break", "place": "block.sand.place",
     "step": "block.sand.step", "hit": "block.sand.hit",
     "fall": "block.sand.fall"}
  ],
  "blocks": [
    {"name": "stone", "group": 0},
    {"name": "sand", "group": 1}
  ]
}"#
        .to_owned()
    }

    fn parse(text: &str) -> Result<BlockSoundFacts, String> {
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .expect("fixture is valid JSON");
        BlockSoundFacts::from_json(&doc)
    }

    #[test]
    fn parses_groups_and_block_rows() {
        let facts = parse(&fixture()).expect("fixture parses");
        let stone = facts.group_of("stone").expect("stone resolves");
        assert_eq!(stone.break_sound, "block.stone.break");
        assert_eq!(stone.volume, 1.0);
        let sand = facts.group_of("sand").expect("sand resolves");
        assert_eq!(sand.pitch, 0.8);
        assert_eq!(facts.group_of("modded_block"), None);
    }

    #[test]
    fn refuses_wrong_provenance() {
        let bad = fixture().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0".repeat(40).as_str(),
        );
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn refuses_out_of_range_group() {
        let bad = fixture().replace(
            r#"{"name": "sand", "group": 1}"#,
            r#"{"name": "sand", "group": 9}"#,
        );
        assert!(parse(&bad).is_err());
    }

    /// The fixture's group table plus the additive instrument section, as the
    /// v2 artifact `tools/block_sound_facts.py` writes.
    fn instrument_fixture(section: &str) -> String {
        fixture()
            .replace(r#""extractor_version": 1"#, r#""extractor_version": 2"#)
            .replace(
                "\"blocks\": [",
                &format!("\"note_block_instruments\": {section},\n  \"blocks\": ["),
            )
    }

    const INSTRUMENTS: &str = r#"{
    "custom_head": "ui.button.click",
    "dragon": "block.note_block.imitate.ender_dragon",
    "harp": "block.note_block.harp",
    "iron_xylophone": "block.note_block.iron_xylophone",
    "zombie": "block.note_block.imitate.zombie"
  }"#;

    #[test]
    fn parses_note_block_instruments() {
        let facts = parse(&instrument_fixture(INSTRUMENTS)).expect("v2 fixture parses");
        assert_eq!(
            facts.note_block_instrument_sound("harp"),
            Some("block.note_block.harp")
        );
        assert_eq!(
            facts.note_block_instrument_sound("iron_xylophone"),
            Some("block.note_block.iron_xylophone")
        );
        // A mob head imitates its mob, and the dragon head's event is spelled for
        // the entity rather than the instrument name.
        assert_eq!(
            facts.note_block_instrument_sound("zombie"),
            Some("block.note_block.imitate.zombie")
        );
        assert_eq!(
            facts.note_block_instrument_sound("dragon"),
            Some("block.note_block.imitate.ender_dragon")
        );
        // Vanilla's stored placeholder on `custom_head`, not a head sound.
        assert_eq!(
            facts.note_block_instrument_sound("custom_head"),
            Some("ui.button.click")
        );
        assert_eq!(facts.note_block_instrument_sound("modded_instrument"), None);
        // The additive section leaves the group table alone.
        assert!(facts.group_of("stone").is_some());
    }

    #[test]
    fn a_v1_artifact_answers_no_instrument() {
        let facts = parse(&fixture()).expect("v1 fixture parses");
        assert_eq!(facts.note_block_instrument_sound("harp"), None);
        assert!(facts.group_of("stone").is_some());
    }

    #[test]
    fn refuses_malformed_note_block_instruments() {
        for section in [
            r#"["block.note_block.harp"]"#,
            r#"{"harp": 1}"#,
            r#"{"harp": "minecraft:block.note_block.harp"}"#,
            r#"{"harp": ""}"#,
            r#"{"harp": "block/note_block/harp"}"#,
        ] {
            assert!(
                parse(&instrument_fixture(section)).is_err(),
                "accepted malformed section {section}"
            );
        }
    }

    #[test]
    fn refuses_a_newer_extractor_version() {
        let bad = fixture().replace(r#""extractor_version": 1"#, r#""extractor_version": 3"#);
        assert!(parse(&bad).is_err());
    }
}
