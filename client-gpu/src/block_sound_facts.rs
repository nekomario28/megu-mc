// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for `assets/block_sound_facts_1211.json` — the
//! per-block `SoundType` (break/place/step/hit/fall events plus the group's
//! volume and pitch) that `tools/block_sound_facts.py` extracts from the
//! pinned 1.21.1 server jar's live registries.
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
const EXTRACTOR_VERSION: u64 = 1;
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
        if doc.get("extractor_version").and_then(JsonValue::as_u64) != Some(EXTRACTOR_VERSION) {
            return Err("unsupported extractor_version".to_owned());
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
        Ok(Self { groups, by_name })
    }

    /// The `SoundType` row for a bare block name (`stone`), `None` for names
    /// outside the vanilla 1.21.1 table (modded blocks) or the air group.
    pub fn group_of(&self, name: &str) -> Option<&BlockSoundGroup> {
        let index = *self.by_name.get(name)?;
        self.groups.get(index)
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
}
