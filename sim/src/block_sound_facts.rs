// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pinned block sound-group facts (`assets/block_sound_facts_1211.json`).
//!
//! `tools/block_sound_facts.py` reads the groups from the pinned jar's live
//! registries and writes `assets/block_sound_facts_1211.json`; this loader is the
//! only reader. Rows are keyed by bare registry name (`oak_planks`, not
//! `minecraft:oak_planks`), the spelling every consumer here already has.

use megu_worldgen::block_registry::{
    behaviour_fact_key, behaviour_number, behaviour_text, leak_str, versioned_facts_path,
};
use megu_worldgen::json::{jarr, jnum, jparse, jstr, J};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

static BLOCK_SOUND_FACTS: OnceLock<Option<BlockSoundFacts>> = OnceLock::new();

/// The generator, pinned in the artifact header so a hand-written or stale file is
/// rejected instead of being read as data.
pub const SOUND_FACTS_GENERATOR: &str = "tools/block_sound_facts.py";
const BLOCK_SOUND_FACTS_FORMAT: u64 = 1;
const SOUND_FACTS_EXTRACTOR_VERSION: u64 = 2;
/// The 1.21.1 server jar every fact was read from, the same digest
/// `tools/vanilla_java.py` pins.
const BLOCK_SOUND_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const BLOCK_SOUND_FACTS_MINECRAFT: &str = "1.21.1";
pub const SOUND_FACTS_STEM: &str = "block_sound_facts";

/// One distinct `SoundType` signature: the volume/pitch scalars and the five
/// event names in vanilla's semantic order (break, place, step, hit, fall).
/// `assets/block_sound_facts_1211.json`'s `groups` rows are keyed by list index.
pub struct BlockSoundGroupFact {
    /// `SoundType.volume` — the group volume every consumer multiplies by its own
    /// factor (place `(vol+1)/2`, step `vol*0.15`, block-fall `vol*0.5`).
    pub volume: f32,
    /// `SoundType.pitch` — multiplied the same way (place `pitch*0.8`,
    /// block-fall `pitch*0.75`).
    pub pitch: f32,
    /// `getBreakSound()` — played client-side for level event 2001.
    pub break_sound: &'static str,
    /// `getPlaceSound()` — played server-side on block placement.
    pub place_sound: &'static str,
    /// `getStepSound()` — played for footsteps.
    pub step_sound: &'static str,
    /// `getHitSound()` — the mining-crack sound the client derives locally.
    pub hit_sound: &'static str,
    /// `getFallSound()` — the block-thud played when an entity lands on it.
    pub fall_sound: &'static str,
}

/// The loaded artifact: deduplicated group table plus the per-block index.
pub struct BlockSoundFacts {
    groups: Vec<BlockSoundGroupFact>,
    /// bare block name -> index into `groups`.
    blocks: HashMap<&'static str, u16>,
}

impl BlockSoundFacts {
    /// The sound group for a block id, bare or `minecraft:`-prefixed. A name
    /// outside the `minecraft` namespace is a modded block and has no vanilla
    /// fact.
    pub fn group_of(&self, name: &str) -> Option<&BlockSoundGroupFact> {
        self.blocks
            .get(behaviour_fact_key(name)?)
            .and_then(|index| self.groups.get(*index as usize))
    }

    /// Parse one artifact document. Header fields are checked here, not at the
    /// call site, so every consumer gets the same fail-closed answer.
    pub fn parse(bytes: &[u8]) -> Result<BlockSoundFacts, String> {
        let doc = jparse(bytes).ok_or("not a JSON document")?;
        if jnum(&doc, "format") != Some(BLOCK_SOUND_FACTS_FORMAT as f64) {
            return Err(format!(
                "format {:?} != {BLOCK_SOUND_FACTS_FORMAT}",
                jnum(&doc, "format")
            ));
        }
        if jnum(&doc, "extractor_version") != Some(SOUND_FACTS_EXTRACTOR_VERSION as f64) {
            return Err(format!(
                "extractor_version {:?} != {SOUND_FACTS_EXTRACTOR_VERSION}",
                jnum(&doc, "extractor_version")
            ));
        }
        if jstr(&doc, "generated_by").as_deref() != Some(SOUND_FACTS_GENERATOR) {
            return Err(format!(
                "generated_by {:?} != {SOUND_FACTS_GENERATOR}",
                jstr(&doc, "generated_by")
            ));
        }
        if jstr(&doc, "minecraft").as_deref() != Some(BLOCK_SOUND_FACTS_MINECRAFT) {
            return Err(format!(
                "minecraft {:?} != {BLOCK_SOUND_FACTS_MINECRAFT}",
                jstr(&doc, "minecraft")
            ));
        }
        if jstr(&doc, "jar_sha1").as_deref() != Some(BLOCK_SOUND_FACTS_JAR_SHA1) {
            return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
        }
        let group_rows = jarr(&doc, "groups").ok_or("no groups array")?;
        let mut groups = Vec::with_capacity(group_rows.len());
        for row in group_rows {
            let volume = behaviour_number(row, "volume").ok_or("group row without volume")? as f32;
            let pitch = behaviour_number(row, "pitch").ok_or("group row without pitch")? as f32;
            // Vanilla's SoundType fields are plain floats; a negative or NaN
            // volume would emit a packet the client clamps anyway, but a row
            // that carries one is a broken extraction, not data.
            if !(0.0..=8.0).contains(&volume) || !volume.is_finite() {
                return Err(format!("group volume {volume} out of range"));
            }
            if !(0.0..=4.0).contains(&pitch) || !pitch.is_finite() {
                return Err(format!("group pitch {pitch} out of range"));
            }
            groups.push(BlockSoundGroupFact {
                volume,
                pitch,
                break_sound: leak_str(sound_fact_text(row, "break")?),
                place_sound: leak_str(sound_fact_text(row, "place")?),
                step_sound: leak_str(sound_fact_text(row, "step")?),
                hit_sound: leak_str(sound_fact_text(row, "hit")?),
                fall_sound: leak_str(sound_fact_text(row, "fall")?),
            });
        }
        if groups.is_empty()
            || groups.iter().any(|g| {
                g.break_sound.is_empty() || g.step_sound.is_empty() || g.hit_sound.is_empty()
            })
        {
            return Err("artifact groups section is empty or incomplete".to_string());
        }
        let mut blocks = HashMap::new();
        for row in jarr(&doc, "blocks").ok_or("no blocks array")? {
            let name = behaviour_text(row, "name").ok_or("block row without a name")?;
            let index = behaviour_number(row, "group").ok_or("block row without group")? as usize;
            if index >= groups.len() {
                return Err(format!("{name}: group index {index} out of range"));
            }
            if blocks.insert(leak_str(name), index as u16).is_some() {
                return Err("artifact repeats a block name".to_string());
            }
        }
        if blocks.is_empty() {
            return Err("artifact blocks section is empty".to_string());
        }
        Ok(BlockSoundFacts { groups, blocks })
    }
}

/// A required sound-name field. The extractor strips the `minecraft:` namespace,
/// so a value that still carries a namespace or a path separator is a broken row.
fn sound_fact_text(row: &J, key: &str) -> Result<String, String> {
    let value = behaviour_text(row, key).ok_or_else(|| format!("group row without {key}"))?;
    if value.is_empty() || value.contains(':') || value.contains('/') {
        return Err(format!(
            "group {key} sound {value:?} is not a bare event name"
        ));
    }
    Ok(value)
}

pub fn sound_facts_path() -> Option<PathBuf> {
    versioned_facts_path(SOUND_FACTS_STEM)
}

fn install_block_sound_facts() -> &'static Option<BlockSoundFacts> {
    BLOCK_SOUND_FACTS.get_or_init(|| {
        let Some(path) = sound_facts_path() else {
            eprintln!("megu-server: block sound facts: no block pack directory");
            return None;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!(
                    "megu-server: block sound facts: {}: {error} (run \
                     `python3 {SOUND_FACTS_GENERATOR} --write`); block sounds are skipped",
                    path.display()
                );
                return None;
            }
        };
        match BlockSoundFacts::parse(&bytes) {
            Ok(facts) => Some(facts),
            Err(error) => {
                eprintln!(
                    "megu-server: block sound facts: {}: {error}; block sounds are skipped",
                    path.display()
                );
                None
            }
        }
    })
}

/// The pinned sound-group facts, or `None` when the artifact is absent or fails
/// its header (already logged). Callers skip the sound in that case.
pub fn block_sound_facts() -> Option<&'static BlockSoundFacts> {
    install_block_sound_facts().as_ref()
}

/// Test hook: `true` when the pinned artifact loaded, `false` (with one line
/// naming the generator) when this checkout has no generated data.
#[cfg(any(test, feature = "test-support"))]
pub fn block_sound_facts_test_ready() -> bool {
    if block_sound_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping a sound-facts assertion: run `python3 {SOUND_FACTS_GENERATOR}          --write` to generate the pinned artifact"
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal provenance-valid document with two groups and three blocks.
    fn fixture() -> String {
        r#"{"format":1,"extractor_version":2,
            "generated_by":"tools/block_sound_facts.py","minecraft":"1.21.1",
            "jar_sha1":"59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "groups":[
              {"volume":1.0,"pitch":1.0,"break":"block.stone.break",
               "place":"block.stone.place","step":"block.stone.step",
               "hit":"block.stone.hit","fall":"block.stone.fall"},
              {"volume":0.9,"pitch":0.8,"break":"block.sand.break",
               "place":"block.sand.place","step":"block.sand.step",
               "hit":"block.sand.hit","fall":"block.sand.fall"}],
            "blocks":[
              {"name":"stone","group":0},
              {"name":"sand","group":1},
              {"name":"oak_planks","group":0}]}"#
            .to_string()
    }

    #[test]
    fn sound_facts_loader_reads_groups_and_rejects_a_foreign_document() {
        let facts = BlockSoundFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let stone = facts.group_of("stone").expect("stone row");
        assert_eq!(stone.break_sound, "block.stone.break");
        assert_eq!(stone.place_sound, "block.stone.place");
        assert_eq!(stone.step_sound, "block.stone.step");
        assert_eq!(stone.hit_sound, "block.stone.hit");
        assert_eq!(stone.fall_sound, "block.stone.fall");
        assert_eq!(stone.volume, 1.0);
        let sand = facts
            .group_of("minecraft:sand")
            .expect("namespaced sand row");
        assert_eq!(sand.volume, 0.9);
        assert_eq!(sand.pitch, 0.8);
        assert_eq!(sand.break_sound, "block.sand.break");
        // `oak_planks` shares group 0 with `stone` in this fixture.
        assert_eq!(
            facts.group_of("oak_planks").map(|g| g.break_sound),
            Some("block.stone.break")
        );
        assert!(
            facts.group_of("create:sand").is_none(),
            "modded ids have no vanilla fact"
        );

        let edited = fixture().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0000000000000000000000000000000000000000",
        );
        assert!(
            BlockSoundFacts::parse(edited.as_bytes()).is_err(),
            "a document from another jar is not read as data"
        );
        let edited = fixture().replace("tools/block_sound_facts.py", "hand-written");
        assert!(
            BlockSoundFacts::parse(edited.as_bytes()).is_err(),
            "a hand-written table is not read as data"
        );
    }

    #[test]
    fn sound_facts_loader_rejects_broken_rows() {
        // A group index outside the groups array.
        let edited = fixture().replace("\"group\":1}", "\"group\":7}");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        // A sound name that kept its namespace or carries a path separator.
        let edited = fixture().replace("block.stone.break", "minecraft:block.stone.break");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        let edited = fixture().replace("block.stone.break", "block/stone/break");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        // A duplicated block row.
        let edited = fixture().replace(
            "{\"name\":\"oak_planks\",\"group\":0}",
            "{\"name\":\"stone\",\"group\":0}",
        );
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
    }

    #[test]
    fn pinned_artifact_carries_the_jar_answers() {
        if !block_sound_facts_test_ready() {
            return;
        }
        let facts = block_sound_facts().expect("artifact loaded");
        for (block, sound) in [
            ("stone", "block.stone.break"),
            ("oak_planks", "block.wood.break"),
            ("sand", "block.sand.break"),
            ("gravel", "block.gravel.break"),
            ("glass", "block.glass.break"),
            ("white_wool", "block.wool.break"),
            ("slime_block", "block.slime_block.break"),
            ("honey_block", "block.honey_block.break"),
            ("netherrack", "block.netherrack.break"),
            ("soul_sand", "block.soul_sand.break"),
            ("ice", "block.glass.break"),
            ("packed_ice", "block.glass.break"),
        ] {
            let group = facts
                .group_of(block)
                .unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(group.break_sound, sound, "{block} break");
        }
        // The place column is the family's own event, not a copy of break.
        assert_eq!(
            facts.group_of("stone").map(|g| g.place_sound),
            Some("block.stone.place")
        );
        assert_eq!(
            facts.group_of("oak_planks").map(|g| g.fall_sound),
            Some("block.wood.fall")
        );
    }

    #[test]
    fn sound_facts_path_follows_the_pack_tag() {
        let path = sound_facts_path().expect("pack path");
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(name.starts_with(SOUND_FACTS_STEM), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        assert_eq!(
            path.parent(),
            megu_worldgen::block_registry::VersionAssetPaths::resolve()
                .blocks
                .parent(),
            "the artifact lives beside the block pack it is ordered like"
        );
    }
}
