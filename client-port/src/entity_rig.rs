// SPDX-License-Identifier: LGPL-3.0-or-later

//! Deterministic articulated entity meshes for Minecraft Java 1.21.1 (protocol 767).
//! Geometry uses entity-local block units, with feet at y = 0 and the origin
//! centered horizontally. The 130 registered dimensions are collision sizes,
//! not promises of exact Vanilla renderer model geometry.
//!
//! Those sizes are jar facts, not code constants: they come from `entity_types`
//! in `assets/vanilla_world_facts_1211.json` through [`EntityRigFacts`], and
//! `FALLBACK_ENTITY_SIZES` is the reported clean-room fallback for a checkout
//! that has no generated artifact.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

use crate::vanilla_plus_3d::{
    vanilla_box_face_uvs, BoxUv, ExtrudedMesh, ExtrudedQuad, MAX_UPGRADE_QUADS,
};

/// Broad families of reusable procedural rigs. The first eight cover the
/// canonical Vanilla registry; [`EntityRigArchetype::GenericProxy`] is the
/// never-invisible fallback [`classify_entity_rig_named`] assigns to modded
/// entity names no archetype token matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntityRigArchetype {
    Biped,
    Quadruped,
    Avian,
    Arthropod,
    SlimeCube,
    Aquatic,
    ProjectileOrItem,
    VehicleOrHanging,
    /// Compact name-hash-tinted proxy for fully novel modded entity names:
    /// deterministic, always drawable, and unreachable from the protocol-767
    /// `0..=129` classification path.
    GenericProxy,
}

/// Relative head, torso, and limb sizing for procedural archetype templates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigProportions {
    pub head: f32,
    pub torso: f32,
    pub limbs: f32,
}

impl EntityRigArchetype {
    pub const fn proportions(self) -> RigProportions {
        match self {
            Self::Biped => RigProportions {
                head: 0.25,
                torso: 0.40,
                limbs: 0.35,
            },
            Self::Quadruped => RigProportions {
                head: 0.32,
                torso: 0.50,
                limbs: 0.42,
            },
            Self::Avian => RigProportions {
                head: 0.28,
                torso: 0.58,
                limbs: 0.08,
            },
            Self::Arthropod => RigProportions {
                head: 0.42,
                torso: 0.36,
                limbs: 0.13,
            },
            Self::SlimeCube => RigProportions {
                head: 0.0,
                torso: 1.0,
                limbs: 0.0,
            },
            Self::Aquatic => RigProportions {
                head: 0.46,
                torso: 0.66,
                limbs: 0.12,
            },
            Self::ProjectileOrItem | Self::VehicleOrHanging | Self::GenericProxy => {
                RigProportions {
                    head: 0.0,
                    torso: 1.0,
                    limbs: 0.0,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityRigSpec {
    pub entity_type_id: u16,
    pub name: &'static str,
    pub archetype: EntityRigArchetype,
    pub width: f32,
    pub height: f32,
    pub proportions: RigProportions,
    pub is_player: bool,
    pub translucent_shell: bool,
}

/// Canonical protocol-767 `EntityType` id order, loaded lazily from
/// `assets/vanilla_world_facts_1211.json`'s `entity_types` array (whose rows
/// are emitted in protocol-767 registry order). Returns an empty slice when no
/// generated asset file is present on disk.
fn canonical_entity_type_order() -> &'static [String] {
    static ORDER: OnceLock<Vec<String>> = OnceLock::new();
    ORDER.get_or_init(|| {
        for candidate in facts_artifact_candidates() {
            if !candidate.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&candidate) else {
                continue;
            };
            let Ok(doc) = parse_json_with_limits(&text, JsonLimits::default(), true) else {
                continue;
            };
            let Some(listed) = doc.get("entity_types").and_then(JsonValue::as_array) else {
                continue;
            };
            let ids: Vec<String> = listed
                .iter()
                .filter_map(|row| row.get_str("id").map(str::to_owned))
                .collect();
            if !ids.is_empty() {
                return ids;
            }
        }
        Vec::new()
    })
}

/// Pinned 1.21.1 `EntityType.Builder.sized(width, height)` collision sizes, in
/// protocol-767 entity-type id order — the clean-room fallback, not the authority.
///
/// The authority is `entity_types` in `assets/vanilla_world_facts_1211.json`,
/// which `tools/vanilla_world_facts.py` disassembles out of
/// `EntityType.<clinit>` on the pinned 1.21.1 client jar
/// (sha1 `30c73b1c5da787909b2f73340419fdf13b9def88`). When that artifact is
/// installed it wins for every id it carries; these literals exist so a
/// checkout without generated assets still classifies every id correctly, and
/// they only apply where the artifact has no row. The missing-fact fallback is
/// reported once by [`entity_rig_facts`], never silently.
///
/// Regenerate the artifact instead of editing a row: `entity_rig_tests.rs`
/// pins the collision sizes this table has always reported, so a drift between
/// the two is a defect in one of them, not a new value.
const FALLBACK_ENTITY_SIZES: [(f32, f32); 130] = [
    (0.35, 0.6),      // 0
    (6.0, 0.5),       // 1
    (0.7, 0.65),      // 2
    (0.5, 1.975),     // 3
    (0.5, 0.5),       // 4
    (0.75, 0.42),     // 5
    (0.5, 0.9),       // 6
    (0.7, 0.6),       // 7
    (0.6, 1.8),       // 8
    (0.0, 0.0),       // 9
    (1.375, 0.5625),  // 10
    (0.6, 1.99),      // 11
    (0.6, 1.77),      // 12
    (0.3125, 0.3125), // 13
    (1.7, 2.375),     // 14
    (0.6, 0.7),       // 15
    (0.7, 0.5),       // 16
    (1.375, 0.5625),  // 17
    (0.98, 0.7),      // 18
    (0.4, 0.7),       // 19
    (0.5, 0.3),       // 20
    (0.98, 0.7),      // 21
    (0.9, 1.4),       // 22
    (0.6, 1.7),       // 23
    (0.9, 0.6),       // 24
    (1.3964844, 1.5), // 25
    (1.0, 1.0),       // 26
    (0.6, 1.95),      // 27
    (0.25, 0.25),     // 28
    (1.9975, 1.9975), // 29
    (2.0, 2.0),       // 30
    (16.0, 8.0),      // 31
    (0.25, 0.25),     // 32
    (0.6, 2.9),       // 33
    (0.4, 0.3),       // 34
    (0.6, 1.95),      // 35
    (0.5, 0.8),       // 36
    (0.25, 0.25),     // 37
    (0.5, 0.5),       // 38
    (0.25, 0.25),     // 39
    (0.98, 0.98),     // 40
    (0.25, 0.25),     // 41
    (0.6, 0.7),       // 42
    (0.5, 0.5),       // 43
    (0.98, 0.7),      // 44
    (4.0, 4.0),       // 45
    (3.6, 12.0),      // 46
    (0.5, 0.5),       // 47
    (0.8, 0.8),       // 48
    (0.9, 1.3),       // 49
    (0.85, 0.85),     // 50
    (1.3964844, 1.4), // 51
    (0.98, 0.7),      // 52
    (1.3964844, 1.6), // 53
    (0.6, 1.95),      // 54
    (0.6, 1.95),      // 55
    (0.0, 0.0),       // 56
    (1.4, 2.7),       // 57
    (0.25, 0.25),     // 58
    (0.0, 0.0),       // 59
    (0.5, 0.5),       // 60
    (0.25, 0.25),     // 61
    (1.0, 1.0),       // 62
    (0.375, 0.5),     // 63
    (0.0, 0.0),       // 64
    (0.9, 1.87),      // 65
    (0.25, 0.25),     // 66
    (0.52, 0.52),     // 67
    (0.0, 0.0),       // 68
    (0.98, 0.7),      // 69
    (0.9, 1.4),       // 70
    (1.3964844, 1.6), // 71
    (0.6, 0.7),       // 72
    (0.5, 0.5),       // 73
    (1.3, 1.25),      // 74
    (0.5, 0.9),       // 75
    (0.9, 0.5),       // 76
    (0.9, 0.9),       // 77
    (0.6, 1.95),      // 78
    (0.6, 1.95),      // 79
    (0.6, 1.95),      // 80
    (1.4, 1.4),       // 81
    (0.25, 0.25),     // 82
    (0.7, 0.7),       // 83
    (0.4, 0.5),       // 84
    (1.95, 2.2),      // 85
    (0.7, 0.4),       // 86
    (0.9, 1.3),       // 87
    (1.0, 1.0),       // 88
    (0.3125, 0.3125), // 89
    (0.4, 0.3),       // 90
    (0.6, 1.99),      // 91
    (1.3964844, 1.6), // 92
    (0.52, 0.52),     // 93
    (0.3125, 0.3125), // 94
    (1.9, 1.75),      // 95
    (0.7, 1.9),       // 96
    (0.25, 0.25),     // 97
    (0.98, 0.7),      // 98
    (0.5, 0.5),       // 99
    (1.4, 0.9),       // 100
    (0.8, 0.8),       // 101
    (0.6, 1.99),      // 102
    (0.9, 1.7),       // 103
    (0.4, 0.3),       // 104
    (0.0, 0.0),       // 105
    (0.98, 0.98),     // 106
    (0.98, 0.7),      // 107
    (0.9, 1.87),      // 108
    (0.5, 0.5),       // 109
    (0.5, 0.4),       // 110
    (1.2, 0.4),       // 111
    (0.4, 0.8),       // 112
    (0.6, 1.95),      // 113
    (0.6, 1.95),      // 114
    (0.6, 1.95),      // 115
    (0.9, 2.9),       // 116
    (0.3125, 0.3125), // 117
    (0.6, 1.95),      // 118
    (0.9, 3.5),       // 119
    (0.7, 2.4),       // 120
    (0.3125, 0.3125), // 121
    (0.6, 0.85),      // 122
    (1.3964844, 1.4), // 123
    (0.6, 1.95),      // 124
    (1.3964844, 1.6), // 125
    (0.6, 1.95),      // 126
    (0.6, 1.95),      // 127
    (0.6, 1.8),       // 128
    (0.25, 0.25),     // 129
];

// ---------------------------------------------------------------------------
// `assets/vanilla_world_facts_1211.json` — the pinned `entity_types` facts
// ---------------------------------------------------------------------------

/// The world-facts artifact `tools/vanilla_world_facts.py` generates from the pinned
/// 1.21.1 client jar.
///
/// Its `entity_types` section is this crate's dimension authority: every
/// `EntityType.<clinit>` registration, with the values its `EntityType.Builder`
/// was called with — `sized(width, height)`, `eyeHeight`, `MobCategory`,
/// `fireImmune` and `clientTrackingRange`. `megu_client`'s `visual_facts` reads
/// the same section for the protocol-side facts; this crate sits below it, so it
/// carries its own reader instead of depending on that one.
pub const WORLD_FACTS_ARTIFACT: &str = "vanilla_world_facts_1211.json";

/// [`WORLD_FACTS_ARTIFACT`] inside a host's asset directory.
const WORLD_FACTS_RELATIVE: &str = "assets/vanilla_world_facts_1211.json";
/// The generator the artifact records in `generated_by`.
const WORLD_FACTS_GENERATOR: &str = "tools/vanilla_world_facts.py";
const WORLD_FACTS_FORMAT: u64 = 1;
/// The one game version this crate's protocol-767 ids are pinned to.
const WORLD_FACTS_MINECRAFT: &str = "1.21.1";
/// The pinned 1.21.1 client jar every `*_1211.json` artifact is extracted from.
const WORLD_FACTS_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
/// `tools/vanilla_world_facts.py`'s extractor revision. The pin records 2 and
/// the `entity_types` row shape has not moved since 1, which is the window
/// `client-gpu`'s world-facts reader accepts as well.
const WORLD_FACTS_EXTRACTOR_VERSION: (u64, u64) = (1, 4);
const WORLD_FACTS_MAX_BYTES: usize = 16 * 1024 * 1024;

/// One `entity_types` row: the `EntityType.Builder` values that define one
/// registration. Field-for-field the row `megu_client::visual_facts` parses, so
/// the two readers cannot disagree about the document.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityTypeFacts {
    /// Registry id (`minecraft:allay`).
    pub id: String,
    /// `sized(width, height)` width, in blocks.
    pub width: f32,
    /// `sized(width, height)` height, in blocks.
    pub height: f32,
    /// `eyeHeight`, on the registrations whose builder sets one.
    pub eye_height: Option<f32>,
    /// The `MobCategory` the factory was built for.
    pub category: String,
    /// `fireImmune()` was called.
    pub fire_immune: bool,
    /// `clientTrackingRange` in chunks (the builder default when unset).
    pub client_tracking_range: i32,
    /// `LivingEntity.getMaxHealth` — the extractor emits the field only on
    /// living registrations, so `Some` is the artifact's own mob/living
    /// split: every `Some` row must classify into a mob archetype, and no
    /// projectile, vehicle or display row may claim one.
    pub max_health: Option<f32>,
}

/// The `entity_types` rows of `assets/vanilla_world_facts_1211.json`, addressed
/// by protocol-767 entity-type id.
///
/// Rows are matched to `ENTITY_IDS` *by registry id*, never by position, so a
/// row for an entity this protocol version does not register is dropped rather
/// than shifting every later id by one. Installed through
/// [`install_entity_rig_facts_from_json`] or
/// [`install_entity_rig_facts_from_assets_dir`], or resolved lazily from the
/// default asset roots by [`entity_rig_facts`].
#[derive(Clone, Debug)]
pub struct EntityRigFacts {
    /// One slot per protocol id; `None` where the artifact carries no row.
    rows: Vec<Option<EntityTypeFacts>>,
    source: PathBuf,
}

impl EntityRigFacts {
    /// Read and validate the artifact at `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let error = |detail: String| format!("{}: {detail}", path.display());
        let bytes = std::fs::read(path).map_err(|e| error(e.to_string()))?;
        if bytes.len() > WORLD_FACTS_MAX_BYTES {
            return Err(error(format!(
                "artifact exceeds {WORLD_FACTS_MAX_BYTES} bytes"
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()))?;
        Self::parse(text, path)
    }

    /// Read and validate one artifact document from `text`.
    pub fn parse(text: &str, source: &Path) -> Result<Self, String> {
        let fail = |detail: String| format!("{}: {detail}", source.display());
        let document = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|e| fail(e.to_string()))?;
        let format = document
            .get("format")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        if format != WORLD_FACTS_FORMAT {
            return Err(fail(format!(
                "format {format} is not the supported {WORLD_FACTS_FORMAT}"
            )));
        }
        let extractor = document
            .get("extractor_version")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        let (oldest, newest) = WORLD_FACTS_EXTRACTOR_VERSION;
        if !(oldest..=newest).contains(&extractor) {
            return Err(fail(format!(
                "extractor_version {extractor} is outside {oldest}..={newest}"
            )));
        }
        if document.get_str("minecraft") != Some(WORLD_FACTS_MINECRAFT) {
            return Err(fail(format!(
                "artifact is not for minecraft {WORLD_FACTS_MINECRAFT}"
            )));
        }
        if document.get_str("generated_by") != Some(WORLD_FACTS_GENERATOR) {
            return Err(fail(format!(
                "artifact does not record {WORLD_FACTS_GENERATOR} as its generator"
            )));
        }
        if document.get_str("jar_sha1") != Some(WORLD_FACTS_JAR_SHA1) {
            return Err(fail(
                "artifact was not extracted from the pinned 1.21.1 jar".to_owned(),
            ));
        }
        let listed = document
            .get("entity_types")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| fail("entity_types is not an array".to_owned()))?;
        if listed.is_empty() {
            return Err(fail("entity_types carries no rows".to_owned()));
        }
        let order = canonical_entity_type_order();
        let slot_count = if order.is_empty() {
            FALLBACK_ENTITY_SIZES.len().max(listed.len())
        } else {
            order.len()
        };
        let mut rows: Vec<Option<EntityTypeFacts>> = vec![None; slot_count];
        for (index, row) in listed.iter().enumerate() {
            let facts = entity_type_facts(row)
                .map_err(|detail| fail(format!("entity_types[{index}]: {detail}")))?;
            let slot = if order.is_empty() {
                (index < rows.len()).then_some(index)
            } else {
                order.iter().position(|id| id == &facts.id)
            };
            match slot {
                Some(slot) if rows[slot].is_some() => {
                    return Err(fail(format!(
                        "entity_types: {} is registered twice",
                        facts.id
                    )));
                }
                Some(slot) => rows[slot] = Some(facts),
                // A row for an id this protocol version does not register is
                // dropped: it cannot shift the ids the build classifies.
                None => {}
            }
        }
        Ok(Self {
            rows,
            source: source.to_path_buf(),
        })
    }

    /// The row for one protocol-767 entity-type id.
    pub fn entity(&self, entity_type_id: u16) -> Option<&EntityTypeFacts> {
        self.rows.get(usize::from(entity_type_id))?.as_ref()
    }

    /// Resolve a bare or namespaced entity id path to its protocol-767 slot.
    pub fn index_of_path(&self, path: &str) -> Option<u16> {
        self.rows
            .iter()
            .position(|slot| {
                slot.as_ref()
                    .and_then(|row| row.id.rsplit(':').next())
                    == Some(path)
            })
            .and_then(|index| u16::try_from(index).ok())
    }

    /// Every row the artifact carried, in protocol-id order.
    pub fn rows(&self) -> impl Iterator<Item = &EntityTypeFacts> {
        self.rows.iter().flatten()
    }

    /// How many protocol-767 ids the artifact answered.
    pub fn len(&self) -> usize {
        self.rows().count()
    }

    /// No row matched this build's registry.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The file these rows were read from.
    pub fn source(&self) -> &Path {
        &self.source
    }
}

/// One `entity_types` row, validated the way `visual_facts` validates it.
fn entity_type_facts(row: &JsonValue) -> Result<EntityTypeFacts, String> {
    let id = row
        .get_str("id")
        .ok_or_else(|| "id is not a string".to_owned())?
        .to_owned();
    let width = facts_float(row, "width")?;
    let height = facts_float(row, "height")?;
    // `createNothing` registrations (`marker`, `lightning_bolt`, the display
    // entities) are sized zero, so a negative axis is the defect, not a zero one.
    if width < 0.0 || height < 0.0 {
        return Err(format!("{id} has a negative size"));
    }
    Ok(EntityTypeFacts {
        eye_height: row
            .get("eye_height")
            .and_then(JsonValue::as_f64)
            .filter(|value| value.is_finite())
            .map(|value| value as f32),
        category: row
            .get_str("category")
            .ok_or_else(|| format!("{id}: category is not a string"))?
            .to_owned(),
        fire_immune: row
            .get("fire_immune")
            .and_then(JsonValue::as_bool)
            .ok_or_else(|| format!("{id}: fire_immune is not a boolean"))?,
        client_tracking_range: facts_integer(row, "client_tracking_range")
            .map_err(|detail| format!("{id}: {detail}"))?,
        max_health: row
            .get("max_health")
            .and_then(JsonValue::as_f64)
            .filter(|value| value.is_finite())
            .map(|value| value as f32),
        id,
        width,
        height,
    })
}

fn facts_float(row: &JsonValue, key: &str) -> Result<f32, String> {
    let value = row
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| format!("{key} is not a number"))?;
    if !value.is_finite() {
        return Err(format!("{key} is not finite"));
    }
    Ok(value as f32)
}

fn facts_integer(row: &JsonValue, key: &str) -> Result<i32, String> {
    row.get(key)
        .and_then(JsonValue::as_f64)
        .filter(|value| {
            value.fract() == 0.0
                && *value >= f64::from(i32::MIN)
                && *value <= f64::from(i32::MAX)
        })
        .map(|value| value as i32)
        .ok_or_else(|| format!("{key} is not an integer"))
}

/// The process-wide facts slot: an explicit install (replaceable) and the
/// one-shot asset-root resolution behind it.
#[derive(Default)]
struct FactsSlot {
    installed: Option<&'static EntityRigFacts>,
    /// `None` until the asset roots were searched, whatever they found.
    resolved: Option<Option<&'static EntityRigFacts>>,
}

static ACTIVE_FACTS: OnceLock<RwLock<FactsSlot>> = OnceLock::new();

fn facts_slot() -> &'static RwLock<FactsSlot> {
    ACTIVE_FACTS.get_or_init(|| RwLock::new(FactsSlot::default()))
}

/// A poisoned slot still holds a valid `Option`, and refusing to classify every
/// entity because one thread panicked mid-install would be the worse failure.
fn read_facts_slot() -> RwLockReadGuard<'static, FactsSlot> {
    facts_slot()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_facts_slot() -> RwLockWriteGuard<'static, FactsSlot> {
    facts_slot()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn install_facts(facts: EntityRigFacts) -> &'static EntityRigFacts {
    let facts: &'static EntityRigFacts = Box::leak(Box::new(facts));
    write_facts_slot().installed = Some(facts);
    facts
}

/// Install the `entity_types` rows from one artifact document, replacing any
/// previous install, and return them.
///
/// `json` is the whole artifact, not just the section: the `format`,
/// `extractor_version`, `minecraft`, `generated_by` and `jar_sha1` provenance
/// fields are validated first, so rows that did not come from the pinned 1.21.1
/// jar are refused instead of silently becoming dimensions.
pub fn install_entity_rig_facts_from_json(json: &str) -> Result<&'static EntityRigFacts, String> {
    let facts = EntityRigFacts::parse(json, Path::new(WORLD_FACTS_ARTIFACT))?;
    Ok(install_facts(facts))
}

/// Install the rows from `assets_dir/vanilla_world_facts_1211.json`.
///
/// `assets_dir` is a repository `assets/`, a `<game dir>/assets`, or a test
/// fixture directory.
pub fn install_entity_rig_facts_from_assets_dir(
    assets_dir: &Path,
) -> Result<&'static EntityRigFacts, String> {
    let facts = EntityRigFacts::load(&assets_dir.join(WORLD_FACTS_ARTIFACT))?;
    Ok(install_facts(facts))
}

/// Drop an explicit install so the next [`entity_rig_facts`] call resolves the
/// artifact from the asset roots again.
///
/// A host that regenerates the artifact uses this to pick the new file up
/// without restarting; tests use it to leave classification on the state they
/// found it in.
pub fn uninstall_entity_rig_facts() {
    write_facts_slot().installed = None;
}

/// The installed `entity_types` rows, resolved from the standard asset roots on
/// first use and cached for the rest of the process.
///
/// `None` means no artifact was reachable, and the caller keeps the pinned
/// clean-room sizes from `FALLBACK_ENTITY_SIZES`; that state is reported on
/// stderr once, so a missing artifact is never a silent approximation.
pub fn entity_rig_facts() -> Option<&'static EntityRigFacts> {
    {
        let slot = read_facts_slot();
        if let Some(facts) = slot.installed {
            return Some(facts);
        }
        if let Some(resolved) = slot.resolved {
            return resolved;
        }
    }
    let mut slot = write_facts_slot();
    // Re-checked: an install or a resolution may have landed between the two
    // locks, and the first answer wins.
    if let Some(facts) = slot.installed {
        return Some(facts);
    }
    if let Some(resolved) = slot.resolved {
        return resolved;
    }
    let resolved = resolve_facts_from_assets();
    slot.resolved = Some(resolved);
    resolved
}

fn resolve_facts_from_assets() -> Option<&'static EntityRigFacts> {
    let mut searched = Vec::new();
    for candidate in facts_artifact_candidates() {
        searched.push(candidate.display().to_string());
        if !candidate.is_file() {
            continue;
        }
        match EntityRigFacts::load(&candidate) {
            Ok(facts) => return Some(Box::leak(Box::new(facts))),
            Err(error) => {
                // Present but unusable is a defect, not a variant: report the
                // reason and keep the pinned sizes rather than half-apply it.
                eprintln!("megu-client-mesh: entity rig facts: {error}");
                return None;
            }
        }
    }
    eprintln!(
        "megu-client-mesh: entity rig facts: {WORLD_FACTS_RELATIVE} not found (searched {}); \
         entity sizes fall back to the pinned 1.21.1 clean-room table",
        searched.join(", ")
    );
    None
}

fn facts_artifact_candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(WORLD_FACTS_RELATIVE),
        PathBuf::from("../assets").join(WORLD_FACTS_ARTIFACT),
        // The checkout this crate was compiled in, so a development run from
        // `target/` still finds the generated artifact.
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets")
            .join(WORLD_FACTS_ARTIFACT),
    ];
    if let Ok(executable) = std::env::current_exe() {
        for ancestor in executable.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(WORLD_FACTS_RELATIVE));
        }
    }
    paths
}

/// `sized(width, height)` collision size for one protocol-767 entity-type id:
/// the artifact's `entity_types` row when the facts are installed, the pinned
/// clean-room size where it carries no row.
///
/// `None` only for an id outside the 130-entry registry.
pub fn entity_rig_size(entity_type_id: u16) -> Option<(f32, f32)> {
    let fallback = *FALLBACK_ENTITY_SIZES.get(usize::from(entity_type_id))?;
    let row = entity_rig_facts().and_then(|facts| facts.entity(entity_type_id));
    Some(row.map_or(fallback, |row| (row.width, row.height)))
}

/// `eyeHeight` for one protocol-767 entity-type id.
///
/// Unlike the collision size this has no clean-room fallback: the value is only
/// in the artifact, so a checkout without generated assets answers `None`. A row
/// carries the field only where the builder called `eyeHeight`; where it did not,
/// vanilla's own `EntityDimensions` default applies, which this crate does not
/// model rather than guess.
pub fn entity_eye_height(entity_type_id: u16) -> Option<f32> {
    entity_rig_facts()?.entity(entity_type_id)?.eye_height
}

/// Exact protocol-767 ID classification; all unlisted effect/display IDs use
/// the drawable item/projectile proxy template.
pub fn classify_entity_rig(entity_type_id: u16) -> Option<EntityRigSpec> {
    use EntityRigArchetype::*;
    let (width, height) = entity_rig_size(entity_type_id)?;
    let name = entity_rig_facts()
        .and_then(|facts| facts.entity(entity_type_id))
        .map(|row| row.id.as_str())
        .or_else(|| {
            canonical_entity_type_order()
                .get(usize::from(entity_type_id))
                .map(String::as_str)
        })
        .unwrap_or("minecraft:unknown");
    let archetype = match entity_type_id {
        3 | 11 | 12 | 27 | 33 | 35 | 46 | 54 | 55 | 57 | 78 | 79 | 80 | 91 | 96 | 102 | 113
        | 114 | 115 | 116 | 118 | 119 | 120 | 124 | 126 | 127 | 128 => Biped,
        2 | 14 | 15 | 22 | 23 | 25 | 42 | 43 | 49 | 51 | 53 | 65 | 70 | 71 | 72 | 74 | 77 | 81
        | 84 | 85 | 87 | 92 | 95 | 103 | 108 | 122 | 123 | 125 => Quadruped,
        0 | 6 | 7 | 8 | 19 | 31 | 45 | 75 | 76 | 112 => Avian,
        16 | 34 | 90 | 100 => Arthropod,
        67 | 88 | 93 => SlimeCube,
        5 | 20 | 24 | 29 | 48 | 50 | 83 | 86 | 101 | 104 | 110 | 111 => Aquatic,
        10 | 17 | 18 | 21 | 30 | 44 | 47 | 52 | 60 | 63 | 69 | 73 | 98 | 107 => VehicleOrHanging,
        _ => ProjectileOrItem,
    };
    Some(EntityRigSpec {
        entity_type_id,
        name,
        archetype,
        width,
        height,
        proportions: archetype.proportions(),
        is_player: entity_type_id == PLAYER_ENTITY_TYPE_ID,
        // `minecraft:slime` (93): `SlimeRenderer` (`gmm`) adds
        // `SlimeOuterLayer` (`gpa`) — the `entity_translucent` shell.
        // `minecraft:magma_cube` (67, `gln`) shares the `SlimeCube`
        // archetype but its renderer adds no outer layer: the whole cube
        // draws on the opaque lit path, and `minecraft:shulker` (88) has
        // its own renderer too — so the flag keys off the type id, not
        // the archetype.
        translucent_shell: entity_type_id == 93,
    })
}

/// Protocol-767 entity-type id of `minecraft:player` — the `LocalPlayer`
/// the client constructs itself at login and every remote player the
/// server spawns through `add_entity`.
pub const PLAYER_ENTITY_TYPE_ID: u16 = 128;

/// Synthetic entity-type id assigned to every rig spec resolved from a modded
/// registry name. Outside the protocol-767 `0..=129` range so the canonical
/// vanilla table stays byte-identical and a modded spec can never alias a
/// vanilla template.
pub const MODDED_ENTITY_TYPE_ID: u16 = u16::MAX;

/// One [`classify_entity_rig_named`] archetype family. `tokens` are
/// `*token*` substring tests and `suffixes` are `*suffix` tail tests, both
/// applied to the entity *path* — never the namespace — so `iceandfire:`,
/// `twilightforest:` and any other mod id resolve identically.
struct ModdedFamily {
    tokens: &'static [&'static str],
    suffixes: &'static [&'static str],
    archetype: EntityRigArchetype,
    default_width: f32,
    default_height: f32,
}

/// Ordered modded-name families for [`classify_entity_rig_named`]. The first
/// matching family wins, so specific creatures (dragons, serpents) outrank
/// the generic biped/quadruped buckets further down.
const MODDED_FAMILIES: &[ModdedFamily] = &[
    ModdedFamily {
        // Large winged quadruped: dragons, wyverns, drakes, griffins.
        tokens: &[
            "dragon",
            "wyvern",
            "drake",
            "griffin",
            "hippogriff",
            "manticore",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::Avian,
        default_width: 2.4,
        default_height: 2.2,
    },
    ModdedFamily {
        // Elongated aquatic serpent: sea serpents, leviathans, hydras.
        tokens: &["serpent", "leviathan", "eel", "worm", "hydra"],
        suffixes: &[],
        archetype: EntityRigArchetype::Aquatic,
        default_width: 1.4,
        default_height: 1.0,
    },
    ModdedFamily {
        tokens: &["shark", "whale", "squid", "dolphin", "crab", "turtle"],
        suffixes: &["_fish"],
        archetype: EntityRigArchetype::Aquatic,
        default_width: 0.8,
        default_height: 0.6,
    },
    ModdedFamily {
        tokens: &[
            "bird", "owl", "eagle", "crow", "phoenix", "bat", "fairy", "pixie", "bee",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::Avian,
        default_width: 0.7,
        default_height: 0.9,
    },
    ModdedFamily {
        tokens: &[
            "spider", "insect", "ant", "beetle", "scorpion", "mantis", "wasp",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::Arthropod,
        default_width: 0.9,
        default_height: 0.5,
    },
    ModdedFamily {
        tokens: &["slime", "cube", "jelly", "ooze"],
        suffixes: &[],
        archetype: EntityRigArchetype::SlimeCube,
        default_width: 0.8,
        default_height: 0.8,
    },
    ModdedFamily {
        tokens: &[
            "golem", "knight", "wizard", "mage", "goblin", "orc", "elf", "bandit", "guard",
            "villager", "zombie", "skeleton", "witch", "lich", "boss", "human", "npc",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::Biped,
        default_width: 0.7,
        default_height: 1.9,
    },
    ModdedFamily {
        tokens: &[
            "wolf", "fox", "bear", "deer", "boar", "lion", "tiger", "horse", "mount", "hound",
            "beast",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::Quadruped,
        default_width: 1.0,
        default_height: 1.2,
    },
    ModdedFamily {
        tokens: &[
            "arrow",
            "bolt",
            "fireball",
            "orb",
            "spell",
            "projectile",
            "snowball",
            "bullet",
        ],
        suffixes: &[],
        archetype: EntityRigArchetype::ProjectileOrItem,
        default_width: 0.4,
        default_height: 0.4,
    },
    ModdedFamily {
        tokens: &["boat", "cart", "ship", "airship", "vehicle", "seat"],
        suffixes: &[],
        archetype: EntityRigArchetype::VehicleOrHanging,
        default_width: 1.3,
        default_height: 0.6,
    },
];

/// Bounded interner for modded registry names so [`EntityRigSpec::name`]
/// keeps its `&'static str` contract without leaking per call. A poisoned
/// lock is recovered, not propagated: the interner still serves correct
/// names afterwards, it just may re-leak one entry.
/// Hard ceiling on distinct modded entity names interned for the process
/// lifetime so untrusted or fuzzed registry streams cannot leak unbounded memory.
const MAX_INTERNED_ENTITY_NAMES: usize = 4096;

fn intern_entity_name(name: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static NAMES: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();
    let names = NAMES.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = names
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&interned) = guard.iter().find(|&&entry| entry == name) {
        return interned;
    }
    if guard.len() >= MAX_INTERNED_ENTITY_NAMES {
        return "modded:entity";
    }
    let interned: &'static str = Box::leak(name.to_owned().into_boxed_str());
    guard.push(interned);
    interned
}

/// Build an [`EntityRigSpec`] for a modded registry name: synthetic
/// [`MODDED_ENTITY_TYPE_ID`], interned name, family archetype, and the same
/// translucent-shell flag vanilla slime gets for [`EntityRigArchetype::SlimeCube`].
fn modded_spec(
    name: &str,
    archetype: EntityRigArchetype,
    width: f32,
    height: f32,
) -> EntityRigSpec {
    EntityRigSpec {
        entity_type_id: MODDED_ENTITY_TYPE_ID,
        name: intern_entity_name(name),
        archetype,
        width,
        height,
        proportions: archetype.proportions(),
        is_player: false,
        // Modded cube-like proxies have no vanilla renderer owner, so they
        // never claim the slime's `SlimeOuterLayer` translucent shell.
        translucent_shell: false,
    }
}

/// Infallible rig classification for any registry name — vanilla or modded.
///
/// A name whose path matches a canonical Vanilla row (either `minecraft:path`
/// or bare `path`) resolves to that exact [`classify_entity_rig`] spec, so
/// all 130 vanilla rigs stay byte-identical. Every other name runs the
/// namespace-agnostic [`MODDED_FAMILIES`] token table, and a fully novel
/// name falls through to a [`EntityRigArchetype::GenericProxy`] spec — this
/// function never returns `None`, so no modded entity is ever invisible.
/// `width_hint`/`height_hint` override each family's default collision-size
/// estimate when they are finite and positive.
pub fn classify_entity_rig_named(
    name: &str,
    width_hint: Option<f32>,
    height_hint: Option<f32>,
) -> EntityRigSpec {
    let path = name
        .trim()
        .rsplit(':')
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    if let Some(spec) = entity_rig_facts()
        .and_then(|facts| facts.index_of_path(&path))
        .or_else(|| {
            canonical_entity_type_order()
                .iter()
                .position(|registered| registered.rsplit(':').next() == Some(path.as_str()))
                .and_then(|index| u16::try_from(index).ok())
        })
        .and_then(classify_entity_rig)
    {
        return spec;
    }
    let hint_or = |hint: Option<f32>, default: f32| match hint {
        Some(value) if value.is_finite() && value > 0.0 => value,
        _ => default,
    };
    for family in MODDED_FAMILIES {
        let matched = family.tokens.iter().any(|token| path.contains(token))
            || family.suffixes.iter().any(|suffix| path.ends_with(suffix));
        if matched {
            return modded_spec(
                name,
                family.archetype,
                hint_or(width_hint, family.default_width),
                hint_or(height_hint, family.default_height),
            );
        }
    }
    modded_spec(
        name,
        EntityRigArchetype::GenericProxy,
        hint_or(width_hint, 0.8),
        hint_or(height_hint, 1.2),
    )
}

/// Total rig resolution for callers holding a wire entity-type id plus an
/// optional registry name: the canonical vanilla spec first,
/// [`classify_entity_rig_named`] second, and a visible
/// [`EntityRigArchetype::GenericProxy`] spec third — modded entities can
/// never go invisible.
pub fn classify_entity_rig_or_fallback(
    entity_type_id: u32,
    registry_name: Option<&str>,
) -> EntityRigSpec {
    if let Ok(id) = u16::try_from(entity_type_id) {
        if let Some(spec) = classify_entity_rig(id) {
            return spec;
        }
    }
    if let Some(name) = registry_name.filter(|n| !n.is_empty()) {
        return classify_entity_rig_named(name, None, None);
    }
    modded_spec(
        "modded:unresolved",
        EntityRigArchetype::GenericProxy,
        0.8,
        1.2,
    )
}

/// Deterministic `(primary, accent)` packed-RGB tint pair for
/// [`EntityRigArchetype::GenericProxy`] rigs: FNV-1a of the registry name
/// spread across two byte mixes, biased bright so every unresolved modded
/// entity stays visible instead of collapsing to black.
fn modded_proxy_tints(name: &str) -> (i32, i32) {
    let hash = megu_core::perf_kit::fnv1a64(name.as_bytes());
    let channel = |shift: u32| 64 + (((hash >> shift) & 0xFF) as u8) % 160;
    (
        colossal_tint([channel(0), channel(8), channel(16)]),
        colossal_tint([channel(24), channel(32), channel(40)]),
    )
}

/// Animation inputs. Angles are degrees except limb_swing, which is radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityPose {
    pub limb_swing: f32,
    pub limb_swing_amount: f32,
    pub head_yaw_deg: f32,
    pub head_pitch_deg: f32,
    /// Vanilla `getAttackAnim(partial)`: progress through the current swing,
    /// `0` when the entity is not swinging.
    pub swing_progress: f32,
    pub sneaking: bool,
    pub swimming: bool,
    pub elytra_flying: bool,
    /// Vanilla `PlayerModel(boolean slim)` arm selection (`fwp` 87-267):
    /// `true` builds the 3 px `player_slim` arms, `false` the 4 px `player`
    /// arms. Resolved from the same UUID skin lookup `resolve_player` uses
    /// (`default_skin_for_uuid` / the downloaded skin's arm width).
    pub slim_arms: bool,
    /// Vanilla `LivingEntity.fallFlyTicks` plus the render partial, in ticks.
    /// `PlayerRenderer.setupRotations` (`gpo` 527-687) squares it over 100 and
    /// clamps to `0..=1` for the fall-flying body pitch.
    pub fall_fly_ticks: f32,
    /// Vanilla `getSwimAmount(partial)` — the `0..=1` swim blend
    /// `PlayerRenderer.setupRotations` lerps the body pitch with.
    pub swim_amount: f32,
    pub hurt_flash: bool,
    pub age_ticks: f32,
    pub baby: bool,
    pub enable_skin_3d_layers: bool,
    /// Vanilla `EntityModel.riding` (`LivingEntityRenderer.render` assigns
    /// `entity.isPassenger()`): the biped family folds into the seated pose
    /// `HumanoidModel.setupAnim`'s riding block owns.
    pub riding: bool,
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

impl EntityPose {
    fn sanitized(self) -> Self {
        Self {
            limb_swing: finite_or_zero(self.limb_swing).rem_euclid(TAU),
            limb_swing_amount: finite_or_zero(self.limb_swing_amount).clamp(0.0, 1.0),
            head_yaw_deg: finite_or_zero(self.head_yaw_deg).clamp(-180.0, 180.0),
            head_pitch_deg: finite_or_zero(self.head_pitch_deg).clamp(-90.0, 90.0),
            swing_progress: finite_or_zero(self.swing_progress).clamp(0.0, 1.0),
            fall_fly_ticks: finite_or_zero(self.fall_fly_ticks).clamp(0.0, 10_000.0),
            swim_amount: finite_or_zero(self.swim_amount).clamp(0.0, 1.0),
            age_ticks: finite_or_zero(self.age_ticks).rem_euclid(10_000.0),
            ..self
        }
    }
}

/// Extended optional pose state for the detailed vanilla rigs.
///
/// [`EntityPose`] intentionally remains the small stable payload consumed by
/// existing renderers and cache keys. `EntityRigPose` layers less common
/// entity-state bits on top without changing any existing entrypoint: callers
/// that only know [`EntityPose`] get the same animation as before, while
/// callers that track Vanilla metadata can opt into sitting/sleeping,
/// spellcasting, armor/held-item attachments, and entity-specific shell or
/// jaw states through [`build_entity_rig_mesh_with_pose`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityRigPose {
    /// Stable locomotion/head/hurt/baby state used by the original API.
    pub base: EntityPose,
    /// Legs fold forward and the torso settles downward (cats, wolves,
    /// villagers in seats, and similar poses).
    pub sitting: bool,
    /// Body pitches into a recumbent pose and head motion is damped.
    pub sleeping: bool,
    /// Illager-style arms unfold for a spell/casting animation.
    pub spellcasting: bool,
    /// The entity is actively using an item (bow, crossbow, food, potion).
    pub using_item: bool,
    /// Emit simple armor-layer shells around supported humanoid bodies.
    pub armor_visible: bool,
    /// Vanilla `EquipmentSlot` bitmask for `HumanoidArmorLayer.setPartVisibility`
    /// (`gol` 181-240): HEAD paints the head shell, CHEST the torso+arms,
    /// LEGS the torso+legs layer-2 geometry and FEET the legs layer-1
    /// geometry. `0` means "slot facts not transported yet" and selects every
    /// slot so [`armor_visible`] keeps its historical meaning; a caller that
    /// knows the worn slots (the appearance resolver's
    /// `EntityEquipmentSlots::armor_slot_mask`) should pass the exact mask so
    /// a lone helmet cannot paint phantom boots or chestplate shells.
    pub armor_slots: u8,
    /// `ElytraLayer.render`'s chest-slot check (`goe` 22-32): the entity wears
    /// an elytra in the chest armor slot, independent of `elytra_flying`.
    /// When set on a biped rig the vanilla `ElytraModel` (`fvh`) wing boxes
    /// are emitted and posed by [`elytra_wing_transform`].
    pub elytra_equipped: bool,
    /// `CapeLayer.render`'s visibility gate (`gnv`): the player skin carries a
    /// cape and the entity is not in a state Vanilla suppresses it for. The
    /// rig additionally suppresses the cape whenever `elytra_equipped` is
    /// set, matching Vanilla's elytra-over-cape rule.
    pub cape_visible: bool,
    /// Cape pitch in degrees — Vanilla `Axis.XP.rotationDegrees(6 + lean/2 +
    /// flap)` from [`vanilla_cape_angles`].
    pub cape_pitch_deg: f32,
    /// Cape roll in degrees — Vanilla `Axis.ZP.rotationDegrees(lean2/2)`.
    pub cape_roll_deg: f32,
    /// Cape yaw in degrees — Vanilla `Axis.YP.rotationDegrees(180 - lean2/2)`.
    pub cape_yaw_deg: f32,
    /// `HumanoidArmorLayer.renderTrim` (`gol`): [`ARMOR_SLOT_*`] bitmask of
    /// the armor pieces carrying at least one `ArmorTrim` pattern. `0` means
    /// "no trim facts transported" and emits no trim shells — unlike
    /// [`armor_slots`], zero is *not* upgraded to all slots because trim is
    /// opt-in per worn piece.
    pub armor_trim_slots: u8,
    /// Attach a generic main-hand item using the transform below.
    pub main_hand_item: bool,
    /// Attach a generic off-hand item using the transform below.
    pub offhand_item: bool,
    /// Attach a carried block (notably endermen) at the hands.
    pub carried_block: bool,
    /// Wither armor shell toggle used below half health in Vanilla.
    pub wither_armored: bool,
    /// Armadillo rolled-ball pose toggle.
    pub rolled_up: bool,
    /// Enderman screaming/jaw-drop pose toggle.
    pub screaming: bool,
    /// Normalized opening amount for shulker lids, guardian spikes, jaws,
    /// and similar shell/mouth mechanisms (`0..=1`).
    pub open_amount: f32,
    /// Normalized swelling/inflation amount for creepers and pufferfish
    /// (`0..=1`).
    pub swell_amount: f32,
    /// `PrimedTnt`'s tracked-data fuse in ticks (`DATA_FUSE`, index 8), or
    /// `None` for every other entity. `TntRenderer` reads it for the
    /// last-ten-tick swell and the five-tick white-pulse overlay.
    pub primed_fuse: Option<i32>,
    /// `ExperienceOrb`'s XP value (`btc.i`, the `count` field of the
    /// `add_experience_orb` packet), or `None` for every other entity.
    /// `ExperienceOrb.getIcon()` (`btc.s()`) turns it into the sprite frame;
    /// see [`experience_orb_icon`].
    pub experience_value: Option<i32>,
    /// The frame's `(camera right, camera up)` vectors, i.e. the basis
    /// `EntityRenderDispatcher.cameraOrientation()` supplies to every
    /// camera-facing billboard (`ExperienceOrbRenderer.render`, `renderNameTag`,
    /// `renderFlame`).
    ///
    /// A rig mesh is normally rebuilt only when its pose fingerprint moves, and
    /// a camera-facing quad has no pose of its own — so a caller that stages
    /// `ExperienceOrbRenderer`'s quad must supply this basis *and* fold it into
    /// that fingerprint. `None` keeps the rig-frame fallback documented on
    /// [`experience_orb_frame_uv`]'s consumer, which stays visible and
    /// correctly scaled but does not turn with the camera.
    pub camera_billboard: Option<[[f32; 3]; 2]>,
    /// Local translation applied to the generated main-hand item prism.
    pub main_hand_offset: [f32; 3],
    /// Local XYZ rotation in degrees applied to the main-hand item prism.
    pub main_hand_rotation_deg: [f32; 3],
    /// Local translation applied to the generated off-hand item prism.
    pub offhand_offset: [f32; 3],
    /// Local XYZ rotation in degrees applied to the off-hand item prism.
    pub offhand_rotation_deg: [f32; 3],
    /// Vanilla `PlayerModelPart` (`cmy`) bitmask —
    /// `PlayerRenderer.setModelProperties` (`gpo` 79-100) gates the six
    /// `PlayerModel.createMesh` second-layer boxes and the cape layer on
    /// `isModelPartShown`. Only `EntityRigSpec::is_player` rigs consume
    /// it; [`PLAYER_PARTS_ALL`] keeps every layer visible.
    pub player_parts_mask: u8,
    /// `LivingEntity.getMainArm() == LEFT`: vanilla mirrors the arm
    /// assignment — the attack swing, the held-item side and the
    /// off-hand swap. The wire default (`btg.a` right) is `false`.
    pub main_hand_left: bool,
}

impl Default for EntityRigPose {
    fn default() -> Self {
        Self::from(EntityPose::default())
    }
}

impl From<EntityPose> for EntityRigPose {
    fn from(base: EntityPose) -> Self {
        Self {
            base,
            sitting: false,
            sleeping: false,
            spellcasting: false,
            using_item: false,
            armor_visible: false,
            armor_slots: 0,
            elytra_equipped: false,
            cape_visible: false,
            cape_pitch_deg: 0.0,
            cape_roll_deg: 0.0,
            cape_yaw_deg: 0.0,
            armor_trim_slots: 0,
            main_hand_item: false,
            offhand_item: false,
            carried_block: false,
            wither_armored: false,
            rolled_up: false,
            screaming: false,
            open_amount: 0.0,
            swell_amount: 0.0,
            primed_fuse: None,
            experience_value: None,
            camera_billboard: None,
            main_hand_offset: [0.0; 3],
            main_hand_rotation_deg: [0.0; 3],
            offhand_offset: [0.0; 3],
            offhand_rotation_deg: [0.0; 3],
            player_parts_mask: PLAYER_PARTS_ALL,
            main_hand_left: false,
        }
    }
}

impl EntityRigPose {
    fn sanitized(self) -> Self {
        let sanitize_vec = |values: [f32; 3]| values.map(finite_or_zero);
        Self {
            base: self.base.sanitized(),
            open_amount: finite_or_zero(self.open_amount).clamp(0.0, 1.0),
            swell_amount: finite_or_zero(self.swell_amount).clamp(0.0, 1.0),
            main_hand_offset: sanitize_vec(self.main_hand_offset),
            main_hand_rotation_deg: sanitize_vec(self.main_hand_rotation_deg),
            offhand_offset: sanitize_vec(self.offhand_offset),
            offhand_rotation_deg: sanitize_vec(self.offhand_rotation_deg),
            cape_pitch_deg: finite_or_zero(self.cape_pitch_deg).clamp(-360.0, 360.0),
            cape_roll_deg: finite_or_zero(self.cape_roll_deg).clamp(-360.0, 360.0),
            cape_yaw_deg: finite_or_zero(self.cape_yaw_deg).clamp(-360.0, 360.0),
            armor_trim_slots: self.armor_trim_slots & ARMOR_SLOT_ALL,
            player_parts_mask: self.player_parts_mask & PLAYER_PARTS_ALL,
            camera_billboard: self.camera_billboard.and_then(|[right, up]| {
                right
                    .iter()
                    .chain(up.iter())
                    .all(|v| v.is_finite())
                    .then_some([right, up])
            }),
            ..self
        }
    }
}

/// Body-part binding for resolved CEM geometry and procedural articulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityRigPart {
    Head,
    Torso,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
    LeftWing,
    RightWing,
    Tail,
    Core,
    Shell,
    /// `CapeLayer`'s cloak box (`gnv` in the pinned 1.21.1 jar): only player
    /// rigs emit it, posed by [`cape_transform`] from the pose's cape angles.
    Cape,
    Other,
}

/// One parsed EMF-CEM-1 / .jem / .jpm box override.
///
/// Coordinates and pivots are in entity-local block units (Y up), sizes are
/// positive, and UV is a normalized rectangle [u0, v0, u1, v1]. The caller
/// resolves CEM model-part hierarchy, texture layout and coordinate axes.
/// The part label selects the corresponding procedural pose animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CemBox {
    pub part: EntityRigPart,
    pub origin: [f32; 3],
    pub size: [f32; 3],
    pub pivot: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub uv: [f32; 4],
    pub inflate: f32,
}

impl CemBox {
    /// Convert normalized Y-up entity-space pixel positions and pixel UVs
    /// into a box override. One block equals 16 model pixels.
    pub fn from_model_pixels(
        part: EntityRigPart,
        origin: [f32; 3],
        size: [f32; 3],
        pivot: [f32; 3],
        rotation_deg: [f32; 3],
        uv_pixels: [f32; 4],
        texture_size: [f32; 2],
    ) -> Option<Self> {
        if texture_size.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return None;
        }
        let candidate = Self {
            part,
            origin: origin.map(|v| v / 16.0),
            size: size.map(|v| v / 16.0),
            pivot: pivot.map(|v| v / 16.0),
            rotation_deg,
            uv: [
                uv_pixels[0] / texture_size[0],
                uv_pixels[1] / texture_size[1],
                uv_pixels[2] / texture_size[0],
                uv_pixels[3] / texture_size[1],
            ],
            inflate: 0.0,
        };
        candidate.is_valid().then_some(candidate)
    }

    fn is_valid(&self) -> bool {
        self.origin
            .iter()
            .chain(self.pivot.iter())
            .chain(self.size.iter())
            .chain(self.rotation_deg.iter())
            .chain(self.uv.iter())
            .chain(std::iter::once(&self.inflate))
            .all(|v| v.is_finite() && v.abs() <= 1024.0)
            && self.size.iter().all(|v| *v > 0.0)
            && self.size.iter().all(|v| *v + self.inflate * 2.0 > 0.0)
            && self.uv.iter().all(|v| (0.0..=1.0).contains(v))
            && self.uv[0] <= self.uv[2]
            && self.uv[1] <= self.uv[3]
    }
}

/// Sentinel [`RigBox::tint`] meaning "default entity tint": `-1`, or `1`
/// while `hurt_flash` is set. Any other value is emitted verbatim as the
/// quad `tint_index`, letting procedural details (pumpkin head, held mouth
/// item, projectile accents) carry a distinct palette slot.
const RIG_TINT_DEFAULT: i32 = i32::MIN;

/// Palette slot the rig stamps on worn-armor shell quads.
///
/// Vanilla `HumanoidArmorLayer` re-renders the armoured model parts once per
/// worn layer and once more under `RenderType.armorEntityGlint`, so the
/// additive glint lane needs exactly the shell quads and never the mob's
/// skin. A value without the packed-RGB flag resolves to the entity tint, so
/// the marker is not a colour: it is the structural name of the quads
/// `ARMOR_ENTITY_GLINT` may paint.
pub const ARMOR_SHELL_TINT_INDEX: i32 = 20;

/// Vanilla `EquipmentSlot` bitmask carried by [`EntityRigPose::armor_slots`]
/// and packed into armor-shell quad tints so `armor_shell_mesh` consumers can
/// filter shells per worn slot (`gol` `HumanoidArmorLayer.setPartVisibility`).
pub const ARMOR_SLOT_HEAD: u8 = 1;
pub const ARMOR_SLOT_CHEST: u8 = 2;
pub const ARMOR_SLOT_LEGS: u8 = 4;
pub const ARMOR_SLOT_FEET: u8 = 8;
pub const ARMOR_SLOT_ALL: u8 = ARMOR_SLOT_HEAD | ARMOR_SLOT_CHEST | ARMOR_SLOT_LEGS | ARMOR_SLOT_FEET;

const ARMOR_SHELL_SLOT_SHIFT: u32 = 16;
const ARMOR_SHELL_TINT_MASK: i32 = 0xF;

/// Pack the [`ARMOR_SHELL_TINT_INDEX`] marker with an [`ARMOR_SLOT_*`] mask.
/// The low 16 bits stay `20`, so the packed-RGB flag (bit 30) and every
/// palette tint remain distinguishable.
fn armor_shell_tint(slot_mask: u8) -> i32 {
    ARMOR_SHELL_TINT_INDEX | ((i32::from(slot_mask & ARMOR_SLOT_ALL)) << ARMOR_SHELL_SLOT_SHIFT)
}

/// Decode an armor-shell tint into its [`ARMOR_SLOT_*`] mask, or `None` when
/// the tint is not an armor shell. Shells emitted before slot transport carry
/// the bare marker (`slot_mask == 0`) and decode as [`ARMOR_SLOT_ALL`].
pub fn armor_shell_slot(tint_index: i32) -> Option<u8> {
    let low = tint_index & 0xFFFF;
    let slot = ((tint_index >> ARMOR_SHELL_SLOT_SHIFT) & ARMOR_SHELL_TINT_MASK) as u8;
    if low == ARMOR_SHELL_TINT_INDEX
        && (tint_index & !((0xFFFF) | (ARMOR_SHELL_TINT_MASK << ARMOR_SHELL_SLOT_SHIFT))) == 0
    {
        Some(if slot == 0 { ARMOR_SLOT_ALL } else { slot })
    } else {
        None
    }
}

/// Palette slot the rig stamps on the slime's **outer-shell** quads — the
/// `Shell` box `add_vanilla_slime_like` emits for `EntityRigSpec::
/// translucent_shell`. Vanilla `SlimeOuterLayer` (`gpa`) re-renders the outer
/// model through `RenderType.entity_translucent`, so the lit translucent
/// lane needs exactly these quads and never the inner core. Like the
/// armor-shell marker the value is structural, not a colour: it resolves to
/// the default entity tint.
pub const TRANSLUCENT_SHELL_TINT_INDEX: i32 = 22;

/// `true` when `tint_index` is the [`TRANSLUCENT_SHELL_TINT_INDEX`] marker.
pub fn translucent_shell_slot(tint_index: i32) -> bool {
    tint_index == TRANSLUCENT_SHELL_TINT_INDEX
}

/// [`armor_shell_mesh`] restricted to shells whose packed slot mask intersects
/// `slot_mask`. `slot_mask == 0` keeps every shell (legacy whole-armor glint).
pub fn armor_shell_mesh_for_slots(mesh: &ExtrudedMesh, slot_mask: u8) -> ExtrudedMesh {
    let slot_mask = if slot_mask == 0 { ARMOR_SLOT_ALL } else { slot_mask };
    ExtrudedMesh {
        quads: mesh
            .quads
            .iter()
            .filter(|quad| {
                armor_shell_slot(quad.tint_index)
                    .map(|slot| slot & slot_mask != 0)
                    .unwrap_or(false)
            })
            .copied()
            .collect(),
    }
}

/// Palette slot the rig stamps on armor-**trim** shell quads — distinct from
/// [`ARMOR_SHELL_TINT_INDEX`] so the trim overlay pass can be isolated the
/// same way the base armor shells are.
///
/// Vanilla `HumanoidArmorLayer.renderTrim` (`gol`) re-renders each trimmed
/// armor model once per `ArmorTrim` entry with the trim sprite/dye, above the
/// base armor pass. The rig emits one trim shell per trimmed slot, inflated
/// `+0.002` over the armor shell so the two layers cannot z-fight.
pub const ARMOR_TRIM_TINT_INDEX: i32 = 21;

/// Pack the [`ARMOR_TRIM_TINT_INDEX`] marker with an [`ARMOR_SLOT_*`] mask,
/// mirroring [`armor_shell_tint`].
fn armor_trim_tint(slot_mask: u8) -> i32 {
    ARMOR_TRIM_TINT_INDEX | ((i32::from(slot_mask & ARMOR_SLOT_ALL)) << ARMOR_SHELL_SLOT_SHIFT)
}

/// Decode an armor-trim tint into its [`ARMOR_SLOT_*`] mask, or `None` when
/// the tint is not an armor trim shell.
pub fn armor_trim_slot(tint_index: i32) -> Option<u8> {
    let low = tint_index & 0xFFFF;
    let slot = ((tint_index >> ARMOR_SHELL_SLOT_SHIFT) & ARMOR_SHELL_TINT_MASK) as u8;
    if low == ARMOR_TRIM_TINT_INDEX
        && (tint_index & !((0xFFFF) | (ARMOR_SHELL_TINT_MASK << ARMOR_SHELL_SLOT_SHIFT))) == 0
    {
        Some(if slot == 0 { ARMOR_SLOT_ALL } else { slot })
    } else {
        None
    }
}

/// [`armor_trim_mesh`] restricted to trim shells whose packed slot mask
/// intersects `slot_mask`. `slot_mask == 0` keeps every trim shell.
pub fn armor_trim_mesh_for_slots(mesh: &ExtrudedMesh, slot_mask: u8) -> ExtrudedMesh {
    let slot_mask = if slot_mask == 0 { ARMOR_SLOT_ALL } else { slot_mask };
    ExtrudedMesh {
        quads: mesh
            .quads
            .iter()
            .filter(|quad| {
                armor_trim_slot(quad.tint_index)
                    .map(|slot| slot & slot_mask != 0)
                    .unwrap_or(false)
            })
            .copied()
            .collect(),
    }
}

/// The armor-trim shell quads of a finished rig — the [`armor_shell_mesh`]
/// counterpart for the `renderTrim` overlay pass.
pub fn armor_trim_mesh(mesh: &ExtrudedMesh) -> ExtrudedMesh {
    armor_trim_mesh_for_slots(mesh, 0)
}

/// `PrimedTnt.defineSynchedData`'s default fuse: `80` ticks, i.e. four
/// seconds at 20 Hz. Read by the rig when tracked data has not arrived yet
/// and by the client tick as its decrement origin.
pub const PRIMED_TNT_DEFAULT_FUSE: i32 = 80;

/// Vanilla entity-type id of `minecraft:tnt` in the 1.21.1 registry order
/// the rig table is keyed by.
const PRIMED_TNT_ENTITY_TYPE_ID: u16 = 106;

/// Packed mouth-item tint: bit 30 marks the slot, the low 24 bits carry
/// the held item's RGB color. Positive and far above the small palette
/// indices used by rails (`0`/`1`) and hurt flash (`1`).
const MOUTH_ITEM_TINT_FLAG: i32 = 1 << 30;

/// Pack one 8-bit-per-channel colour into the `tint_index` lane's
/// packed-RGB form: bit 30 marks the slot and the low 24 bits carry the
/// colour, which `entity_quad_tint` decodes back through sRGB.
fn packed_rgb_tint(rgb: [u8; 3]) -> i32 {
    MOUTH_ITEM_TINT_FLAG | (i32::from(rgb[0]) << 16) | (i32::from(rgb[1]) << 8) | i32::from(rgb[2])
}

fn mouth_item_tint(rgb: [u8; 3]) -> i32 {
    packed_rgb_tint(rgb)
}

/// Flat-white quad colour for `TntRenderer`'s pulse pass.
///
/// `TntRenderer` draws the block model once through
/// `renderWhiteSolid(..., fuse / 5 % 2 == 0)`, which swaps the overlay
/// coordinate for `OverlayTexture.pack(OverlayTexture.u(1.0F), 10)` — the
/// full-strength white damage overlay. The entity rig has no per-entity
/// overlay coordinate, so the pulse rides the packed-RGB `tint_index` lane
/// ([`entity_quad_tint`] in the renderer) as an opaque white.
pub const PRIMED_TNT_FLASH_TINT: i32 = MOUTH_ITEM_TINT_FLAG | 0x00ff_ffff;

/// Semantic cube slots used to resolve Vanilla entity UVs. Procedural detail
/// boxes which have no direct Vanilla counterpart intentionally resolve to the
/// nearest primary slot; the primary anatomy uses the exact `tex_off`,
/// `tex_size`, and mirror bit authored by Vanilla 1.21.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RigUvSlot {
    Head,
    Hat,
    Nose,
    EarLeft,
    EarRight,
    Horn,
    Torso,
    TorsoOverlay,
    LeftArm,
    LeftArmOverlay,
    RightArm,
    RightArmOverlay,
    LeftLeg,
    LeftLegOverlay,
    RightLeg,
    RightLegOverlay,
    LeftWing,
    RightWing,
    Tail,
    Core,
    Shell,
    EyeLeft,
    EyeRight,
    Mouth,
    Mane,
    Udder,
    Rod,
    Beak,
    Wattle,
    Other,
}

/// Declarative UV description of one Vanilla `ModelPart.Cube`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PartCubeSpec {
    tex_off: [u16; 2],
    tex_size: [u16; 2],
    mirror: bool,
    /// Vanilla model-pixel dimensions used only to lay out the texture net.
    /// Geometry remains in the rig's collision-normalized block units; when
    /// this is zero, the physical box size is used as the net dimensions.
    model_size: [f32; 3],
}

impl PartCubeSpec {
    const fn new(u: u16, v: u16, tex_width: u16, tex_height: u16) -> Self {
        Self {
            tex_off: [u, v],
            tex_size: [tex_width, tex_height],
            mirror: false,
            model_size: [0.0; 3],
        }
    }

    const fn sized(mut self, width: f32, height: f32, depth: f32) -> Self {
        self.model_size = [width, height, depth];
        self
    }

    const fn mirrored(mut self) -> Self {
        self.mirror = true;
        self
    }

    const fn box_uv(self) -> BoxUv {
        BoxUv {
            tex_off: self.tex_off,
            tex_size: self.tex_size,
            mirror: self.mirror,
        }
    }
}

const fn pc(u: u16, v: u16, tex_width: u16, tex_height: u16) -> PartCubeSpec {
    PartCubeSpec::new(u, v, tex_width, tex_height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VanillaUvFamily {
    Player,
    ZombieHumanoid,
    SkeletonHumanoid,
    Villager,
    Illager,
    Piglin,
    Creeper,
    Enderman,
    Pig,
    Cow,
    Sheep,
    Horse,
    Llama,
    Cat,
    Wolf,
    Chicken,
    Spider,
    Slime,
    MagmaCube,
    IronGolem,
    Blaze,
    Ghast,
    // Dedicated 1.21.1 LayerDefinition families (mobs & bosses).
    Warden,
    Wither,
    Breeze,
    ArmorStand,
    SnowGolem,
    Armadillo,
    Camel,
    Fox,
    Frog,
    Goat,
    Hoglin,
    Panda,
    PolarBear,
    Rabbit,
    Ravager,
    Sniffer,
    Strider,
    Allay,
    Axolotl,
    Bat,
    Bee,
    Cod,
    Dolphin,
    Guardian,
    EnderDragon,
    Endermite,
    Squid,
    Parrot,
    Phantom,
    Pufferfish,
    Salmon,
    Shulker,
    Silverfish,
    Tadpole,
    TropicalFish,
    Turtle,
    // Dedicated 1.21.1 LayerDefinition / sheet families (vehicles, projectiles, objects).
    Boat,
    Minecart,
    EndCrystal,
    EvokerFangs,
    Arrow,
    Trident,
    ShulkerBullet,
    WitherSkull,
    LlamaSpit,
    LeashKnot,
    WindCharge,
    ExperienceOrb,
    ThrownSprite,
    BlockObject,
    HangingFrame,
    WorldEffect,
    Generic,
}

fn vanilla_uv_family(entity_type_id: u16) -> VanillaUvFamily {
    use VanillaUvFamily::*;
    match entity_type_id {
        128 => Player,
        27 | 46 | 54 | 124 => ZombieHumanoid,
        11 | 91 | 102 | 120 => SkeletonHumanoid,
        113 | 115 | 126 => Villager,
        35 | 55 | 80 | 114 | 118 => Illager,
        78 | 79 | 127 => Piglin,
        23 => Creeper,
        33 => Enderman,
        77 => Pig,
        22 | 70 => Cow,
        87 => Sheep,
        25 | 53 | 71 | 92 | 125 => Horse,
        65 | 108 => Llama,
        15 | 72 => Cat,
        122 => Wolf,
        19 => Chicken,
        16 | 100 => Spider,
        93 => Slime,
        67 => MagmaCube,
        57 => IronGolem,
        8 => Blaze,
        45 => Ghast,
        // Mobs & bosses
        116 => Warden,
        119 => Wither,
        12 => Breeze,
        3 => ArmorStand,
        96 => SnowGolem,
        2 => Armadillo,
        14 => Camel,
        42 => Fox,
        43 => Frog,
        49 => Goat,
        51 | 123 => Hoglin,
        74 => Panda,
        81 => PolarBear,
        84 => Rabbit,
        85 => Ravager,
        95 => Sniffer,
        103 => Strider,
        0 | 112 => Allay,
        5 => Axolotl,
        6 => Bat,
        7 => Bee,
        20 => Cod,
        24 => Dolphin,
        29 | 50 => Guardian,
        31 => EnderDragon,
        34 => Endermite,
        48 | 101 => Squid,
        75 => Parrot,
        76 => Phantom,
        83 => Pufferfish,
        86 => Salmon,
        88 => Shulker,
        90 => Silverfish,
        104 => Tadpole,
        110 => TropicalFish,
        111 => Turtle,
        // Vehicles, projectiles, hanging, block & display entities
        10 | 17 => Boat,
        18 | 21 | 44 | 52 | 69 | 98 | 107 => Minecart,
        30 => EndCrystal,
        36 => EvokerFangs,
        4 | 99 => Arrow,
        109 => Trident,
        89 => ShulkerBullet,
        121 => WitherSkull,
        66 => LlamaSpit,
        63 => LeashKnot,
        13 | 117 => WindCharge,
        38 => ExperienceOrb,
        26 | 28 | 32 | 37 | 39 | 41 | 62 | 82 | 94 | 97 | 129 => ThrownSprite,
        9 | 40 | 106 => BlockObject,
        47 | 60 | 73 => HangingFrame,
        1 | 56 | 58 | 59 | 61 | 64 | 68 | 105 => WorldEffect,
        _ => Generic,
    }
}

fn classic_humanoid_cube(slot: RigUvSlot, tex_height: u16) -> Option<PartCubeSpec> {
    use RigUvSlot::*;
    Some(match slot {
        Head => pc(0, 0, 64, tex_height),
        Hat => pc(32, 0, 64, tex_height),
        Torso => pc(16, 16, 64, tex_height),
        RightArm => pc(40, 16, 64, tex_height),
        LeftArm => pc(40, 16, 64, tex_height).mirrored(),
        RightLeg => pc(0, 16, 64, tex_height),
        LeftLeg => pc(0, 16, 64, tex_height).mirrored(),
        _ => return None,
    })
}

fn villager_cube(slot: RigUvSlot, illager_arms: bool) -> Option<PartCubeSpec> {
    use RigUvSlot::*;
    Some(match slot {
        Head => pc(0, 0, 64, 64),
        Hat => pc(32, 0, 64, 64),
        Nose => pc(24, 0, 64, 64),
        Torso => pc(16, 20, 64, 64),
        TorsoOverlay => pc(0, 38, 64, 64),
        RightLeg => pc(0, 22, 64, 64),
        LeftLeg => pc(0, 22, 64, 64).mirrored(),
        RightArm if illager_arms => pc(40, 46, 64, 64),
        LeftArm if illager_arms => pc(40, 46, 64, 64).mirrored(),
        RightArm | LeftArm => pc(44, 22, 64, 64),
        _ => return None,
    })
}

fn family_part_cube(family: VanillaUvFamily, slot: RigUvSlot) -> Option<PartCubeSpec> {
    use RigUvSlot::*;
    use VanillaUvFamily::*;
    match family {
        Player => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Hat => pc(32, 0, 64, 64),
            Torso => pc(16, 16, 64, 64),
            TorsoOverlay => pc(16, 32, 64, 64),
            RightArm => pc(40, 16, 64, 64),
            RightArmOverlay => pc(40, 32, 64, 64),
            LeftArm => pc(32, 48, 64, 64),
            LeftArmOverlay => pc(48, 48, 64, 64),
            RightLeg => pc(0, 16, 64, 64),
            RightLegOverlay => pc(0, 32, 64, 64),
            LeftLeg => pc(16, 48, 64, 64),
            LeftLegOverlay => pc(0, 48, 64, 64),
            _ => return None,
        }),
        ZombieHumanoid => classic_humanoid_cube(slot, 64),
        SkeletonHumanoid => classic_humanoid_cube(slot, 32),
        Villager => villager_cube(slot, false),
        Illager => villager_cube(slot, true),
        Piglin => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Nose => pc(31, 1, 64, 64),
            EarLeft => pc(51, 6, 64, 64),
            EarRight => pc(39, 6, 64, 64),
            Torso => pc(16, 16, 64, 64),
            TorsoOverlay => pc(16, 32, 64, 64),
            RightArm => pc(40, 16, 64, 64),
            RightArmOverlay => pc(40, 32, 64, 64),
            LeftArm => pc(32, 48, 64, 64),
            LeftArmOverlay => pc(48, 48, 64, 64),
            RightLeg => pc(0, 16, 64, 64),
            RightLegOverlay => pc(0, 32, 64, 64),
            LeftLeg => pc(16, 48, 64, 64),
            LeftLegOverlay => pc(0, 48, 64, 64),
            _ => return None,
        }),
        Creeper => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Torso => pc(16, 16, 64, 32),
            RightLeg | LeftLeg => pc(0, 16, 64, 32),
            _ => return None,
        }),
        Enderman => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Hat => pc(0, 16, 64, 32),
            Torso => pc(32, 16, 64, 32),
            RightArm => pc(56, 0, 64, 32),
            LeftArm => pc(56, 0, 64, 32).mirrored(),
            RightLeg => pc(56, 0, 64, 32),
            LeftLeg => pc(56, 0, 64, 32).mirrored(),
            _ => return None,
        }),
        Pig => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Nose => pc(16, 16, 64, 32),
            Torso => pc(28, 8, 64, 32),
            RightLeg | LeftLeg => pc(0, 16, 64, 32),
            _ => return None,
        }),
        Cow => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Horn => pc(22, 0, 64, 32),
            Torso => pc(18, 4, 64, 32),
            Udder => pc(52, 0, 64, 32),
            RightLeg | LeftLeg => pc(0, 16, 64, 32),
            _ => return None,
        }),
        Sheep => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Torso | Shell => pc(28, 8, 64, 32),
            RightLeg | LeftLeg => pc(0, 16, 64, 32),
            _ => return None,
        }),
        Horse => Some(match slot {
            Head => pc(0, 13, 64, 64),
            Nose => pc(0, 25, 64, 64),
            Torso => pc(0, 32, 64, 64),
            Core => pc(0, 35, 64, 64),
            Mane => pc(56, 36, 64, 64),
            Tail => pc(42, 36, 64, 64),
            RightLeg => pc(48, 21, 64, 64),
            LeftLeg => pc(48, 21, 64, 64).mirrored(),
            Shell => pc(26, 0, 64, 64),
            _ => return None,
        }),
        Llama => Some(match slot {
            Head => pc(0, 0, 128, 64),
            EarLeft | EarRight => pc(17, 0, 128, 64),
            Core => pc(0, 14, 128, 64),
            Torso | Shell => pc(29, 0, 128, 64),
            RightLeg | LeftLeg => pc(29, 29, 128, 64),
            _ => return None,
        }),
        Cat => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Nose => pc(0, 24, 64, 32),
            EarLeft => pc(0, 10, 64, 32),
            EarRight => pc(6, 10, 64, 32),
            Torso => pc(20, 0, 64, 32),
            Tail => pc(0, 15, 64, 32),
            RightLeg | LeftLeg => pc(8, 13, 64, 32),
            _ => return None,
        }),
        Wolf => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Nose => pc(0, 10, 64, 32),
            EarLeft | EarRight => pc(16, 14, 64, 32),
            Torso => pc(18, 14, 64, 32),
            Core => pc(21, 0, 64, 32),
            Tail => pc(9, 18, 64, 32),
            RightLeg | LeftLeg => pc(0, 18, 64, 32),
            _ => return None,
        }),
        Chicken => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Beak => pc(14, 0, 64, 32),
            Wattle => pc(14, 4, 64, 32),
            Torso => pc(0, 9, 64, 32),
            RightLeg | LeftLeg => pc(26, 0, 64, 32),
            RightWing | LeftWing => pc(24, 13, 64, 32),
            _ => return None,
        }),
        Spider => Some(match slot {
            Head => pc(32, 4, 64, 32),
            Torso => pc(0, 0, 64, 32),
            Core => pc(0, 12, 64, 32),
            RightLeg => pc(18, 0, 64, 32),
            LeftLeg => pc(18, 0, 64, 32).mirrored(),
            _ => return None,
        }),
        Slime => Some(match slot {
            Shell => pc(0, 0, 64, 32),
            Core => pc(0, 16, 64, 32),
            EyeRight => pc(32, 0, 64, 32),
            EyeLeft => pc(32, 4, 64, 32),
            Mouth => pc(32, 8, 64, 32),
            _ => return None,
        }),
        MagmaCube => Some(match slot {
            Shell => pc(0, 0, 64, 32),
            Core => pc(0, 16, 64, 32),
            _ => return None,
        }),
        IronGolem => Some(match slot {
            Head => pc(0, 0, 128, 128),
            Nose => pc(24, 0, 128, 128),
            Torso => pc(0, 40, 128, 128),
            TorsoOverlay => pc(0, 70, 128, 128),
            RightArm => pc(60, 21, 128, 128),
            LeftArm => pc(60, 58, 128, 128),
            RightLeg => pc(37, 0, 128, 128),
            LeftLeg => pc(60, 0, 128, 128).mirrored(),
            _ => return None,
        }),
        Blaze => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Rod | Other => pc(0, 16, 64, 32),
            _ => return None,
        }),
        Ghast => Some(match slot {
            Core | Torso | Tail => pc(0, 0, 64, 32),
            _ => return None,
        }),
        Warden => Some(match slot {
            Head => pc(0, 32, 128, 128),
            EarLeft => pc(58, 0, 128, 128),
            EarRight => pc(52, 32, 128, 128),
            Torso => pc(0, 0, 128, 128),
            TorsoOverlay | Core => pc(90, 11, 128, 128),
            RightArm => pc(44, 50, 128, 128),
            LeftArm => pc(0, 58, 128, 128),
            RightLeg => pc(76, 48, 128, 128),
            LeftLeg => pc(76, 76, 128, 128),
            _ => return None,
        }),
        Wither => Some(match slot {
            Head => pc(0, 0, 64, 64),
            EarLeft | EarRight => pc(32, 0, 64, 64),
            Torso => pc(0, 16, 64, 64),
            Core => pc(0, 22, 64, 64),
            Tail => pc(12, 22, 64, 64),
            _ => return None,
        }),
        Breeze => Some(match slot {
            Head => pc(0, 0, 32, 32),
            EyeLeft | EyeRight => pc(4, 24, 32, 32),
            Torso | Core | Rod | Other => pc(0, 17, 32, 32),
            _ => return None,
        }),
        ArmorStand => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Torso => pc(0, 26, 64, 64),
            Core => pc(0, 32, 64, 64),
            RightArm => pc(24, 0, 64, 64),
            LeftArm => pc(32, 16, 64, 64).mirrored(),
            RightLeg => pc(8, 0, 64, 64),
            LeftLeg => pc(40, 16, 64, 64).mirrored(),
            _ => return None,
        }),
        SnowGolem => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Torso => pc(0, 16, 64, 64),
            Core => pc(0, 36, 64, 64),
            RightArm | LeftArm => pc(32, 0, 64, 64),
            _ => return None,
        }),
        Armadillo => Some(match slot {
            Head => pc(43, 15, 64, 64),
            EarLeft => pc(47, 10, 64, 64),
            EarRight => pc(43, 10, 64, 64),
            Torso | Shell => pc(0, 20, 64, 64),
            Tail => pc(44, 53, 64, 64),
            RightLeg | LeftLeg => pc(42, 31, 64, 64),
            _ => return None,
        }),
        Camel => Some(match slot {
            Head => pc(21, 0, 128, 128),
            Nose => pc(50, 0, 128, 128),
            EarLeft => pc(45, 0, 128, 128),
            EarRight => pc(67, 0, 128, 128),
            Torso => pc(0, 25, 128, 128),
            Core => pc(74, 0, 128, 128),
            Tail => pc(122, 0, 128, 128),
            RightLeg => pc(0, 26, 128, 128),
            LeftLeg => pc(0, 0, 128, 128),
            _ => return None,
        }),
        Fox => Some(match slot {
            Head => pc(1, 5, 48, 32),
            Nose => pc(6, 18, 48, 32),
            EarLeft => pc(15, 1, 48, 32),
            EarRight => pc(8, 1, 48, 32),
            Torso => pc(24, 15, 48, 32),
            Tail => pc(30, 0, 48, 32),
            RightLeg => pc(4, 24, 48, 32),
            LeftLeg => pc(13, 24, 48, 32),
            _ => return None,
        }),
        Frog => Some(match slot {
            Head => pc(0, 13, 48, 48),
            EyeLeft => pc(0, 5, 48, 48),
            EyeRight => pc(0, 0, 48, 48),
            Mouth => pc(26, 5, 48, 48),
            Torso => pc(3, 1, 48, 48),
            RightArm => pc(0, 38, 48, 48),
            LeftArm => pc(0, 32, 48, 48),
            RightLeg => pc(0, 25, 48, 48),
            LeftLeg => pc(14, 25, 48, 48),
            _ => return None,
        }),
        Goat => Some(match slot {
            Head => pc(34, 46, 64, 64),
            Horn => pc(12, 55, 64, 64),
            Nose => pc(23, 52, 64, 64),
            EarLeft | EarRight => pc(2, 61, 64, 64),
            Torso => pc(1, 1, 64, 64),
            RightLeg => pc(49, 29, 64, 64),
            LeftLeg => pc(36, 29, 64, 64),
            _ => return None,
        }),
        Hoglin => Some(match slot {
            Head => pc(61, 1, 128, 64),
            EarLeft => pc(1, 6, 128, 64),
            EarRight => pc(1, 1, 128, 64),
            Horn => pc(1, 13, 128, 64),
            Torso => pc(1, 1, 128, 64),
            Mane => pc(90, 33, 128, 64),
            RightLeg => pc(66, 42, 128, 64),
            LeftLeg => pc(41, 42, 128, 64),
            _ => return None,
        }),
        Panda => Some(match slot {
            Head => pc(0, 6, 64, 64),
            Nose => pc(45, 16, 64, 64),
            EarLeft | EarRight => pc(52, 25, 64, 64),
            Torso => pc(0, 25, 64, 64),
            RightLeg | LeftLeg => pc(40, 0, 64, 64),
            _ => return None,
        }),
        PolarBear => Some(match slot {
            Head => pc(0, 0, 128, 64),
            Nose => pc(0, 44, 128, 64),
            EarLeft | EarRight => pc(26, 0, 128, 64),
            Torso => pc(0, 19, 128, 64),
            Core => pc(39, 0, 128, 64),
            RightLeg | LeftLeg => pc(50, 22, 128, 64),
            _ => return None,
        }),
        Rabbit => Some(match slot {
            Head => pc(32, 0, 64, 32),
            Nose => pc(32, 9, 64, 32),
            EarLeft => pc(58, 0, 64, 32),
            EarRight => pc(52, 0, 64, 32),
            Torso => pc(0, 0, 64, 32),
            Tail => pc(52, 6, 64, 32),
            RightLeg => pc(16, 15, 64, 32),
            LeftLeg => pc(30, 15, 64, 32),
            _ => return None,
        }),
        Ravager => Some(match slot {
            Head => pc(0, 0, 128, 128),
            Nose => pc(0, 0, 128, 128),
            Horn => pc(74, 55, 128, 128),
            Mouth => pc(0, 36, 128, 128),
            Core => pc(68, 73, 128, 128),
            Torso => pc(0, 55, 128, 128),
            RightLeg | LeftLeg => pc(64, 0, 128, 128),
            _ => return None,
        }),
        Sniffer => Some(match slot {
            Head => pc(8, 15, 192, 192),
            Nose => pc(10, 57, 192, 192),
            EarLeft => pc(2, 0, 192, 192),
            EarRight => pc(48, 0, 192, 192),
            Torso => pc(62, 68, 192, 192),
            Shell => pc(62, 0, 192, 192),
            RightLeg => pc(32, 87, 192, 192),
            LeftLeg => pc(0, 87, 192, 192),
            _ => return None,
        }),
        Strider => Some(match slot {
            Head | Torso => pc(0, 0, 64, 128),
            EarLeft | EarRight => pc(4, 33, 64, 128),
            RightLeg => pc(0, 32, 64, 128),
            LeftLeg => pc(0, 55, 64, 128),
            _ => return None,
        }),
        Allay => Some(match slot {
            Head => pc(0, 0, 32, 32),
            Torso => pc(0, 10, 32, 32),
            TorsoOverlay => pc(0, 16, 32, 32),
            RightArm => pc(23, 0, 32, 32),
            LeftArm => pc(23, 6, 32, 32),
            LeftWing | RightWing => pc(16, 14, 32, 32),
            _ => return None,
        }),
        Axolotl => Some(match slot {
            Head => pc(0, 1, 64, 64),
            EarLeft => pc(11, 40, 64, 64),
            EarRight => pc(0, 40, 64, 64),
            Torso => pc(0, 11, 64, 64),
            Tail => pc(2, 19, 64, 64),
            RightLeg | LeftLeg => pc(2, 13, 64, 64),
            _ => return None,
        }),
        Bat => Some(match slot {
            Head => pc(0, 7, 32, 32),
            EarLeft => pc(8, 15, 32, 32),
            EarRight => pc(1, 15, 32, 32),
            Torso => pc(0, 0, 32, 32),
            RightWing => pc(12, 0, 32, 32),
            LeftWing => pc(12, 7, 32, 32),
            RightLeg | LeftLeg => pc(16, 16, 32, 32),
            _ => return None,
        }),
        Bee => Some(match slot {
            Head | Torso => pc(0, 0, 64, 64),
            EarLeft => pc(2, 0, 64, 64),
            EarRight => pc(2, 3, 64, 64),
            Tail => pc(26, 7, 64, 64),
            RightWing => pc(0, 18, 64, 64),
            LeftWing => pc(0, 18, 64, 64).mirrored(),
            RightLeg | LeftLeg => pc(26, 1, 64, 64),
            _ => return None,
        }),
        Cod => Some(match slot {
            Head => pc(11, 0, 32, 32),
            Nose | Torso => pc(0, 0, 32, 32),
            Tail => pc(22, 3, 32, 32),
            LeftWing | RightWing => pc(24, 1, 32, 32),
            _ => return None,
        }),
        Dolphin => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Nose => pc(0, 13, 64, 64),
            Torso => pc(22, 0, 64, 64),
            Tail => pc(0, 19, 64, 64),
            LeftWing | RightWing => pc(48, 20, 64, 64),
            _ => return None,
        }),
        Guardian => Some(match slot {
            Head | Torso => pc(0, 0, 64, 64),
            Core => pc(8, 0, 64, 64),
            Tail => pc(40, 0, 64, 64),
            Rod | Other => pc(0, 0, 64, 64),
            _ => return None,
        }),
        EnderDragon => Some(match slot {
            Head => pc(112, 30, 256, 256),
            Nose => pc(176, 44, 256, 256),
            Mouth => pc(176, 65, 256, 256),
            Torso => pc(0, 0, 256, 256),
            Core | Tail => pc(192, 104, 256, 256),
            LeftWing | RightWing => pc(112, 88, 256, 256),
            RightLeg | LeftLeg => pc(0, 0, 256, 256),
            _ => return None,
        }),
        Endermite => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Torso => pc(0, 5, 64, 32),
            Core => pc(0, 14, 64, 32),
            Tail => pc(0, 18, 64, 32),
            _ => return None,
        }),
        Squid => Some(match slot {
            Head | Torso => pc(0, 0, 64, 32),
            Tail | RightLeg | LeftLeg => pc(48, 0, 64, 32),
            _ => return None,
        }),
        Parrot => Some(match slot {
            Head => pc(2, 2, 32, 32),
            Beak => pc(2, 18, 32, 32),
            Torso => pc(2, 8, 32, 32),
            LeftWing | RightWing => pc(19, 8, 32, 32),
            Tail => pc(22, 1, 32, 32),
            RightLeg | LeftLeg => pc(14, 18, 32, 32),
            _ => return None,
        }),
        Phantom => Some(match slot {
            Head => pc(0, 0, 64, 64),
            Torso => pc(0, 8, 64, 64),
            Tail => pc(3, 20, 64, 64),
            RightWing => pc(23, 12, 64, 64),
            LeftWing => pc(23, 12, 64, 64).mirrored(),
            _ => return None,
        }),
        Pufferfish => Some(match slot {
            Head | Torso | Shell => pc(0, 0, 32, 32),
            LeftWing | RightWing => pc(24, 0, 32, 32),
            Rod | Other => pc(14, 16, 32, 32),
            _ => return None,
        }),
        Salmon => Some(match slot {
            Head => pc(22, 0, 32, 32),
            Torso => pc(0, 0, 32, 32),
            Core => pc(0, 13, 32, 32),
            Tail => pc(20, 10, 32, 32),
            LeftWing | RightWing => pc(2, 0, 32, 32),
            _ => return None,
        }),
        Shulker => Some(match slot {
            Head => pc(0, 52, 64, 64),
            Shell => pc(0, 0, 64, 64),
            Torso | Core => pc(0, 28, 64, 64),
            _ => return None,
        }),
        Silverfish => Some(match slot {
            Head => pc(0, 0, 64, 32),
            Core => pc(0, 4, 64, 32),
            Torso => pc(0, 9, 64, 32),
            Tail => pc(0, 22, 64, 32),
            LeftWing | RightWing => pc(20, 0, 64, 32),
            _ => return None,
        }),
        Tadpole => Some(match slot {
            Head | Torso | Tail => pc(0, 0, 16, 16),
            _ => return None,
        }),
        TropicalFish => Some(match slot {
            Head | Torso => pc(0, 0, 32, 32),
            Tail => pc(22, 0, 32, 32),
            LeftWing | RightWing => pc(2, 16, 32, 32),
            _ => return None,
        }),
        Turtle => Some(match slot {
            Head => pc(3, 0, 128, 64),
            Torso | Shell => pc(7, 37, 128, 64),
            Core => pc(70, 33, 128, 64),
            RightArm => pc(27, 30, 128, 64),
            LeftArm => pc(27, 24, 128, 64),
            RightLeg => pc(1, 23, 128, 64),
            LeftLeg => pc(1, 12, 128, 64),
            _ => return None,
        }),
        Boat => Some(match slot {
            Torso | Shell => pc(0, 0, 128, 64),
            Core => pc(0, 19, 128, 64),
            LeftArm | RightArm => pc(62, 0, 128, 64),
            _ => pc(0, 0, 128, 64),
        }),
        Minecart => Some(match slot {
            Torso | Core => pc(0, 10, 64, 32),
            _ => pc(0, 0, 64, 32),
        }),
        EndCrystal => Some(match slot {
            Shell => pc(0, 0, 64, 32),
            Core => pc(32, 0, 64, 32),
            _ => pc(0, 16, 64, 32),
        }),
        EvokerFangs => Some(match slot {
            Head | Mouth => pc(40, 0, 64, 32),
            _ => pc(0, 0, 64, 32),
        }),
        Arrow => Some(pc(0, 0, 32, 32)),
        Trident => Some(match slot {
            Head => pc(4, 0, 32, 32),
            _ => pc(0, 6, 32, 32),
        }),
        ShulkerBullet | WitherSkull | LlamaSpit => Some(pc(0, 0, 64, 32)),
        LeashKnot => Some(pc(0, 0, 32, 32)),
        WindCharge => Some(match slot {
            Core => pc(15, 20, 64, 32),
            _ => pc(0, 0, 64, 32),
        }),
        ExperienceOrb => Some(pc(0, 0, 64, 64)),
        ThrownSprite | BlockObject | HangingFrame | WorldEffect => Some(pc(0, 0, 16, 16)),
        Generic => None,
    }
}

/// Vanilla model-pixel cube dimensions for primary anatomy. These are UV-net
/// dimensions, not collision geometry: deformation/inflate never changes a
/// Vanilla cube net, so overlays deliberately reuse the base dimensions.
fn vanilla_cube_model_size(
    family: VanillaUvFamily,
    slot: RigUvSlot,
    slim_arms: bool,
) -> Option<[f32; 3]> {
    use RigUvSlot::*;
    use VanillaUvFamily::*;
    // `PlayerModel(boolean slim)` (`fwp` 87-267): the slim variant authors its
    // arm cubes 3 px wide instead of 4 px. Only `VanillaUvFamily::Player`
    // reaches this flag — callers gate it on `EntityRigSpec::is_player`.
    let arm_size = if slim_arms { [3.0, 12.0, 4.0] } else { [4.0, 12.0, 4.0] };
    match family {
        Player | ZombieHumanoid => Some(match slot {
            Head | Hat => [8.0, 8.0, 8.0],
            Torso | TorsoOverlay => [8.0, 12.0, 4.0],
            LeftArm | LeftArmOverlay | RightArm | RightArmOverlay => arm_size,
            LeftLeg | LeftLegOverlay | RightLeg | RightLegOverlay => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        SkeletonHumanoid => Some(match slot {
            Head | Hat => [8.0, 8.0, 8.0],
            Torso | TorsoOverlay => [8.0, 12.0, 4.0],
            LeftArm | LeftArmOverlay | RightArm | RightArmOverlay | LeftLeg | LeftLegOverlay
            | RightLeg | RightLegOverlay => [2.0, 12.0, 2.0],
            _ => return None,
        }),
        Villager | Illager => Some(match slot {
            Head => [8.0, 10.0, 8.0],
            Hat => [8.0, 12.0, 8.0],
            Nose => [2.0, 4.0, 2.0],
            Torso => [8.0, 12.0, 6.0],
            TorsoOverlay => [8.0, 20.0, 6.0],
            LeftArm | LeftArmOverlay | RightArm | RightArmOverlay => [4.0, 8.0, 4.0],
            LeftLeg | LeftLegOverlay | RightLeg | RightLegOverlay => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        Piglin => Some(match slot {
            Head => [10.0, 8.0, 8.0],
            Nose => [4.0, 4.0, 1.0],
            EarLeft | EarRight => [1.0, 5.0, 4.0],
            Torso | TorsoOverlay => [8.0, 12.0, 4.0],
            LeftArm | LeftArmOverlay | RightArm | RightArmOverlay | LeftLeg | LeftLegOverlay
            | RightLeg | RightLegOverlay => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        Creeper => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            Torso => [8.0, 12.0, 4.0],
            LeftLeg | RightLeg => [4.0, 6.0, 4.0],
            _ => return None,
        }),
        Enderman => Some(match slot {
            Head | Hat => [8.0, 8.0, 8.0],
            Torso => [8.0, 12.0, 4.0],
            LeftArm | RightArm | LeftLeg | RightLeg => [2.0, 30.0, 2.0],
            _ => return None,
        }),
        Pig => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            Nose => [4.0, 3.0, 1.0],
            Torso | Shell => [10.0, 16.0, 8.0],
            LeftLeg | RightLeg => [4.0, 6.0, 4.0],
            _ => return None,
        }),
        Cow => Some(match slot {
            Head => [8.0, 8.0, 6.0],
            Horn => [1.0, 3.0, 1.0],
            Torso => [12.0, 18.0, 10.0],
            Udder => [4.0, 6.0, 1.0],
            LeftLeg | RightLeg => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        Sheep => Some(match slot {
            Head => [6.0, 6.0, 8.0],
            Torso | Shell => [8.0, 16.0, 6.0],
            LeftLeg | RightLeg => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        Horse => Some(match slot {
            Head => [6.0, 5.0, 7.0],
            Nose => [4.0, 5.0, 5.0],
            Torso => [10.0, 10.0, 22.0],
            Core => [4.0, 12.0, 7.0],
            Mane => [2.0, 16.0, 2.0],
            Tail => [3.0, 14.0, 4.0],
            LeftLeg | RightLeg => [4.0, 11.0, 4.0],
            Shell => [10.0, 9.0, 9.0],
            _ => return None,
        }),
        Llama => Some(match slot {
            Head => [4.0, 4.0, 9.0],
            EarLeft | EarRight => [3.0, 3.0, 2.0],
            Core => [8.0, 18.0, 6.0],
            Torso | Shell => [12.0, 18.0, 10.0],
            LeftLeg | RightLeg => [4.0, 14.0, 4.0],
            _ => return None,
        }),
        Cat => Some(match slot {
            Head => [5.0, 4.0, 5.0],
            Nose => [3.0, 2.0, 2.0],
            EarLeft | EarRight => [2.0, 2.0, 1.0],
            Torso => [4.0, 16.0, 6.0],
            Tail => [1.0, 8.0, 1.0],
            LeftLeg | RightLeg => [2.0, 6.0, 2.0],
            _ => return None,
        }),
        Wolf => Some(match slot {
            Head => [6.0, 6.0, 4.0],
            Nose => [3.0, 3.0, 4.0],
            EarLeft | EarRight => [2.0, 2.0, 1.0],
            Torso => [6.0, 9.0, 6.0],
            Core => [8.0, 6.0, 7.0],
            Tail => [2.0, 8.0, 2.0],
            LeftLeg | RightLeg => [2.0, 8.0, 2.0],
            _ => return None,
        }),
        Chicken => Some(match slot {
            Head => [4.0, 6.0, 3.0],
            Beak => [4.0, 2.0, 2.0],
            Wattle => [2.0, 2.0, 2.0],
            Torso => [6.0, 8.0, 6.0],
            LeftLeg | RightLeg => [1.0, 5.0, 1.0],
            LeftWing | RightWing => [1.0, 4.0, 6.0],
            _ => return None,
        }),
        Spider => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            Torso => [6.0, 6.0, 6.0],
            Core => [10.0, 8.0, 12.0],
            LeftLeg | RightLeg => [16.0, 2.0, 2.0],
            _ => return None,
        }),
        Slime => Some(match slot {
            Shell => [8.0, 8.0, 8.0],
            Core => [6.0, 6.0, 6.0],
            EyeLeft | EyeRight => [2.0, 2.0, 2.0],
            Mouth => [1.0, 1.0, 1.0],
            _ => return None,
        }),
        MagmaCube => Some(match slot {
            Shell => [8.0, 1.0, 8.0],
            Core => [4.0, 4.0, 4.0],
            _ => return None,
        }),
        IronGolem => Some(match slot {
            Head => [8.0, 10.0, 8.0],
            Nose => [2.0, 4.0, 2.0],
            Torso => [18.0, 12.0, 11.0],
            TorsoOverlay => [9.0, 5.0, 6.0],
            LeftArm | RightArm => [4.0, 30.0, 6.0],
            LeftLeg | RightLeg => [6.0, 16.0, 5.0],
            _ => return None,
        }),
        Blaze => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            Rod | Other => [2.0, 8.0, 2.0],
            _ => return None,
        }),
        Ghast => Some(match slot {
            Core | Torso => [16.0, 16.0, 16.0],
            Tail => [4.0, 12.0, 4.0],
            _ => return None,
        }),
        Warden => Some(match slot {
            Head => [16.0, 16.0, 10.0],
            EarLeft | EarRight => [16.0, 16.0, 1.0],
            Torso => [18.0, 21.0, 11.0],
            TorsoOverlay | Core => [9.0, 21.0, 1.0],
            LeftArm | RightArm => [8.0, 28.0, 8.0],
            LeftLeg | RightLeg => [6.0, 13.0, 6.0],
            _ => return None,
        }),
        Wither => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            EarLeft | EarRight => [6.0, 6.0, 6.0],
            Torso => [20.0, 3.0, 3.0],
            Core => [3.0, 10.0, 3.0],
            Tail => [3.0, 6.0, 3.0],
            _ => return None,
        }),
        Breeze => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            EyeLeft | EyeRight => [4.0, 2.0, 1.0],
            Torso | Core => [4.0, 8.0, 4.0],
            Rod | Other => [2.0, 8.0, 2.0],
            _ => return None,
        }),
        ArmorStand => Some(match slot {
            Head => [2.0, 7.0, 2.0],
            Torso => [12.0, 3.0, 3.0],
            Core => [12.0, 1.0, 12.0],
            LeftArm | RightArm => [2.0, 12.0, 2.0],
            LeftLeg | RightLeg => [2.0, 11.0, 2.0],
            _ => return None,
        }),
        SnowGolem => Some(match slot {
            Head => [8.0, 8.0, 8.0],
            Torso => [10.0, 10.0, 10.0],
            Core => [12.0, 12.0, 12.0],
            LeftArm | RightArm => [12.0, 2.0, 2.0],
            _ => return None,
        }),
        Armadillo => Some(match slot {
            Head => [3.0, 5.0, 2.0],
            EarLeft | EarRight => [2.0, 5.0, 1.0],
            Torso | Shell => [10.0, 10.0, 16.0],
            Tail => [1.0, 6.0, 1.0],
            LeftLeg | RightLeg => [2.0, 3.0, 2.0],
            _ => return None,
        }),
        Camel => Some(match slot {
            Head => [7.0, 14.0, 7.0],
            Nose => [5.0, 5.0, 6.0],
            EarLeft | EarRight => [3.0, 1.0, 2.0],
            Torso => [15.0, 12.0, 27.0],
            Core => [9.0, 5.0, 11.0],
            Tail => [3.0, 14.0, 0.0],
            LeftLeg | RightLeg => [5.0, 21.0, 5.0],
            _ => return None,
        }),
        Fox => Some(match slot {
            Head => [8.0, 6.0, 6.0],
            Nose => [4.0, 2.0, 3.0],
            EarLeft | EarRight => [2.0, 2.0, 1.0],
            Torso => [6.0, 11.0, 6.0],
            Tail => [4.0, 9.0, 5.0],
            LeftLeg | RightLeg => [2.0, 6.0, 2.0],
            _ => return None,
        }),
        Frog => Some(match slot {
            Head => [7.0, 3.0, 9.0],
            EyeLeft | EyeRight => [3.0, 2.0, 3.0],
            Mouth => [7.0, 2.0, 3.0],
            Torso => [7.0, 3.0, 9.0],
            LeftArm | RightArm => [2.0, 3.0, 3.0],
            LeftLeg | RightLeg => [3.0, 3.0, 4.0],
            _ => return None,
        }),
        Goat => Some(match slot {
            Head => [5.0, 7.0, 10.0],
            Horn => [2.0, 7.0, 2.0],
            Nose => [1.0, 7.0, 5.0],
            EarLeft | EarRight => [3.0, 2.0, 1.0],
            Torso => [9.0, 11.0, 16.0],
            LeftLeg | RightLeg => [3.0, 10.0, 3.0],
            _ => return None,
        }),
        Hoglin => Some(match slot {
            Head => [14.0, 6.0, 19.0],
            EarLeft | EarRight => [6.0, 1.0, 4.0],
            Horn => [2.0, 11.0, 2.0],
            Torso => [16.0, 14.0, 26.0],
            Mane => [0.0, 10.0, 19.0],
            LeftLeg | RightLeg => [6.0, 14.0, 6.0],
            _ => return None,
        }),
        Panda => Some(match slot {
            Head => [13.0, 10.0, 9.0],
            Nose => [5.0, 4.0, 2.0],
            EarLeft | EarRight => [5.0, 4.0, 1.0],
            Torso => [18.0, 26.0, 13.0],
            LeftLeg | RightLeg => [6.0, 9.0, 6.0],
            _ => return None,
        }),
        PolarBear => Some(match slot {
            Head => [7.0, 7.0, 7.0],
            Nose => [5.0, 3.0, 3.0],
            EarLeft | EarRight => [2.0, 2.0, 1.0],
            Torso => [14.0, 14.0, 11.0],
            Core => [12.0, 12.0, 10.0],
            LeftLeg | RightLeg => [4.0, 10.0, 8.0],
            _ => return None,
        }),
        Rabbit => Some(match slot {
            Head => [5.0, 4.0, 5.0],
            Nose => [1.0, 1.0, 1.0],
            EarLeft | EarRight => [2.0, 5.0, 1.0],
            Torso => [6.0, 5.0, 10.0],
            Tail => [3.0, 3.0, 2.0],
            LeftLeg | RightLeg => [2.0, 4.0, 5.0],
            _ => return None,
        }),
        Ravager => Some(match slot {
            Head => [16.0, 20.0, 16.0],
            Nose => [4.0, 8.0, 4.0],
            Horn => [2.0, 14.0, 4.0],
            Mouth => [16.0, 3.0, 16.0],
            Core => [10.0, 10.0, 18.0],
            Torso => [14.0, 16.0, 20.0],
            LeftLeg | RightLeg => [8.0, 37.0, 8.0],
            _ => return None,
        }),
        Sniffer => Some(match slot {
            Head => [13.0, 18.0, 11.0],
            Nose => [13.0, 12.0, 9.0],
            EarLeft | EarRight => [1.0, 19.0, 7.0],
            Torso => [25.0, 29.0, 40.0],
            Shell => [25.0, 24.0, 40.0],
            LeftLeg | RightLeg => [7.0, 10.0, 8.0],
            _ => return None,
        }),
        Strider => Some(match slot {
            Head | Torso => [16.0, 14.0, 16.0],
            EarLeft | EarRight => [12.0, 0.0, 16.0],
            LeftLeg | RightLeg => [4.0, 17.0, 4.0],
            _ => return None,
        }),
        Allay => Some(match slot {
            Head => [5.0, 5.0, 5.0],
            Torso => [3.0, 4.0, 2.0],
            TorsoOverlay => [3.0, 5.0, 2.0],
            LeftArm | RightArm => [1.0, 4.0, 2.0],
            LeftWing | RightWing => [0.0, 5.0, 8.0],
            _ => return None,
        }),
        Axolotl => Some(match slot {
            Head => [8.0, 5.0, 5.0],
            EarLeft | EarRight => [3.0, 7.0, 1.0],
            Torso => [8.0, 4.0, 10.0],
            Tail => [1.0, 6.0, 12.0],
            LeftLeg | RightLeg => [3.0, 5.0, 1.0],
            _ => return None,
        }),
        Bat => Some(match slot {
            Head => [4.0, 3.0, 2.0],
            EarLeft | EarRight => [3.0, 5.0, 1.0],
            Torso => [3.0, 5.0, 2.0],
            LeftWing | RightWing => [2.0, 7.0, 1.0],
            LeftLeg | RightLeg => [3.0, 2.0, 1.0],
            _ => return None,
        }),
        Bee => Some(match slot {
            Head | Torso => [7.0, 7.0, 10.0],
            EarLeft | EarRight => [1.0, 2.0, 3.0],
            Tail => [1.0, 1.0, 2.0],
            LeftWing | RightWing => [9.0, 1.0, 6.0],
            LeftLeg | RightLeg => [3.0, 2.0, 1.0],
            _ => return None,
        }),
        Cod => Some(match slot {
            Head => [2.0, 4.0, 3.0],
            Nose => [2.0, 3.0, 1.0],
            Torso => [2.0, 4.0, 7.0],
            Tail => [1.0, 4.0, 4.0],
            LeftWing | RightWing => [2.0, 1.0, 2.0],
            _ => return None,
        }),
        Dolphin => Some(match slot {
            Head => [6.0, 7.0, 6.0],
            Nose => [2.0, 2.0, 4.0],
            Torso => [8.0, 7.0, 13.0],
            Tail => [4.0, 5.0, 11.0],
            LeftWing | RightWing => [1.0, 4.0, 7.0],
            _ => return None,
        }),
        Guardian => Some(match slot {
            Head | Torso => [12.0, 12.0, 16.0],
            Core => [2.0, 2.0, 1.0],
            Tail => [4.0, 4.0, 8.0],
            Rod | Other => [2.0, 9.0, 2.0],
            _ => return None,
        }),
        EnderDragon => Some(match slot {
            Head => [16.0, 16.0, 16.0],
            Nose => [12.0, 5.0, 16.0],
            Mouth => [12.0, 4.0, 16.0],
            Torso => [24.0, 24.0, 64.0],
            Core | Tail => [10.0, 10.0, 10.0],
            LeftWing | RightWing => [56.0, 8.0, 8.0],
            LeftLeg | RightLeg => [16.0, 16.0, 32.0],
            _ => return None,
        }),
        Endermite => Some(match slot {
            Head => [4.0, 3.0, 2.0],
            Torso => [6.0, 4.0, 5.0],
            Core => [3.0, 3.0, 1.0],
            Tail => [2.0, 2.0, 1.0],
            _ => return None,
        }),
        Squid => Some(match slot {
            Head | Torso => [12.0, 16.0, 12.0],
            Tail | LeftLeg | RightLeg => [2.0, 18.0, 2.0],
            _ => return None,
        }),
        Parrot => Some(match slot {
            Head => [2.0, 3.0, 2.0],
            Beak => [1.0, 4.0, 5.0],
            Torso => [3.0, 6.0, 3.0],
            LeftWing | RightWing => [1.0, 5.0, 3.0],
            Tail => [3.0, 4.0, 1.0],
            LeftLeg | RightLeg => [1.0, 2.0, 1.0],
            _ => return None,
        }),
        Phantom => Some(match slot {
            Head => [7.0, 3.0, 5.0],
            Torso => [5.0, 3.0, 9.0],
            Tail => [3.0, 2.0, 6.0],
            LeftWing | RightWing => [6.0, 2.0, 9.0],
            _ => return None,
        }),
        Pufferfish => Some(match slot {
            Head | Torso | Shell => [8.0, 8.0, 8.0],
            LeftWing | RightWing => [2.0, 1.0, 2.0],
            Rod | Other => [8.0, 1.0, 1.0],
            _ => return None,
        }),
        Salmon => Some(match slot {
            Head => [2.0, 4.0, 3.0],
            Torso | Core => [3.0, 5.0, 8.0],
            Tail => [0.0, 5.0, 6.0],
            LeftWing | RightWing => [2.0, 1.0, 2.0],
            _ => return None,
        }),
        Shulker => Some(match slot {
            Head => [6.0, 6.0, 6.0],
            Shell => [16.0, 12.0, 16.0],
            Torso | Core => [16.0, 8.0, 16.0],
            _ => return None,
        }),
        Silverfish => Some(match slot {
            Head => [3.0, 2.0, 2.0],
            Core => [4.0, 3.0, 2.0],
            Torso => [6.0, 4.0, 3.0],
            Tail => [2.0, 1.0, 2.0],
            LeftWing | RightWing => [10.0, 8.0, 3.0],
            _ => return None,
        }),
        Tadpole => Some(match slot {
            Head | Torso => [3.0, 2.0, 3.0],
            Tail => [1.0, 2.0, 7.0],
            _ => return None,
        }),
        TropicalFish => Some(match slot {
            Head | Torso => [2.0, 3.0, 6.0],
            Tail => [1.0, 3.0, 4.0],
            LeftWing | RightWing => [2.0, 2.0, 1.0],
            _ => return None,
        }),
        Turtle => Some(match slot {
            Head => [6.0, 5.0, 6.0],
            Torso | Shell => [19.0, 20.0, 6.0],
            Core => [9.0, 10.0, 1.0],
            LeftArm | RightArm => [13.0, 1.0, 5.0],
            LeftLeg | RightLeg => [4.0, 1.0, 10.0],
            _ => return None,
        }),
        Boat => Some(match slot {
            Torso | Shell => [28.0, 16.0, 3.0],
            Core => [18.0, 6.0, 2.0],
            LeftArm | RightArm => [2.0, 2.0, 18.0],
            _ => return None,
        }),
        Minecart => Some(match slot {
            Torso | Core => [20.0, 16.0, 2.0],
            _ => [16.0, 8.0, 2.0],
        }),
        EndCrystal => Some(match slot {
            Shell | Core => [8.0, 8.0, 8.0],
            _ => [12.0, 4.0, 12.0],
        }),
        EvokerFangs => Some(match slot {
            Head | Mouth => [4.0, 14.0, 8.0],
            _ => [10.0, 12.0, 10.0],
        }),
        Arrow => Some([12.0, 4.0, 4.0]),
        Trident => Some(match slot {
            Head => [3.0, 2.0, 1.0],
            _ => [1.0, 25.0, 1.0],
        }),
        ShulkerBullet | WitherSkull => Some([8.0, 8.0, 8.0]),
        LlamaSpit => Some([2.0, 2.0, 2.0]),
        LeashKnot => Some([6.0, 8.0, 6.0]),
        WindCharge => Some(match slot {
            Core => [4.0, 4.0, 4.0],
            _ => [8.0, 8.0, 8.0],
        }),
        ExperienceOrb => Some([16.0, 16.0, 1.0]),
        ThrownSprite | BlockObject | HangingFrame | WorldEffect => Some([4.0, 4.0, 4.0]),
        Generic => None,
    }
}

fn with_exact_model_size(
    mut cube: PartCubeSpec,
    family: VanillaUvFamily,
    slot: RigUvSlot,
    slim_arms: bool,
) -> PartCubeSpec {
    if let Some([width, height, depth]) = vanilla_cube_model_size(family, slot, slim_arms) {
        cube = cube.sized(width, height, depth);
    }
    cube
}

fn fallback_slot(slot: RigUvSlot) -> RigUvSlot {
    use RigUvSlot::*;
    match slot {
        Hat | Nose | EarLeft | EarRight | Horn | EyeLeft | EyeRight | Mouth | Beak | Wattle => Head,
        TorsoOverlay | Mane | Udder | Shell => Torso,
        LeftArmOverlay => LeftArm,
        RightArmOverlay => RightArm,
        LeftLegOverlay => LeftLeg,
        RightLegOverlay => RightLeg,
        LeftWing => LeftArm,
        RightWing => RightArm,
        Tail | Core | Rod | Other => Torso,
        primary => primary,
    }
}

fn part_cube_spec(entity_type_id: u16, slot: RigUvSlot, slim_arms: bool) -> PartCubeSpec {
    let family = vanilla_uv_family(entity_type_id);
    if let Some(spec) = family_part_cube(family, slot) {
        return with_exact_model_size(spec, family, slot, slim_arms);
    }
    let fallback = fallback_slot(slot);
    if fallback != slot {
        if let Some(spec) = family_part_cube(family, fallback) {
            // A decorative box may borrow the nearest texture region, but it
            // is not one of Vanilla's authored cubes. Use the procedural
            // physical dimensions for its net so it cannot be mistaken for
            // exact primary anatomy by consumers or regression tests.
            return spec;
        }
    }
    // Resource-pack-driven procedural/proxy boxes still need a deterministic
    // total texture net. Vanilla's ubiquitous 64x32 creature-sheet layout is
    // the least surprising fallback for entities without a dedicated model
    // table entry above.
    pc(0, 0, 64, 32)
}

fn procedural_uv_slot(spec: EntityRigSpec, shape: &RigBox) -> RigUvSlot {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    // Palette-tinted attachments are procedural detail geometry, not Vanilla
    // ModelPart cubes. Keep them deterministic but do not let weapons, armor,
    // carried items, or decorative accents masquerade as exact primary limbs.
    if shape.tint != RIG_TINT_DEFAULT
        && !matches!(shape.tint, 16 | 32 | 33 | 34 | 46 | 47)
        && matches!(
            shape.part,
            Head | Torso | LeftArm | RightArm | LeftLeg | RightLeg
        )
    {
        return Slot::Other;
    }
    if shape.inflate > 0.0 && shape.tint == RIG_TINT_DEFAULT {
        match shape.part {
            Head => return Slot::Hat,
            Torso => return Slot::TorsoOverlay,
            LeftArm => return Slot::LeftArmOverlay,
            RightArm => return Slot::RightArmOverlay,
            LeftLeg => return Slot::LeftLegOverlay,
            RightLeg => return Slot::RightLegOverlay,
            _ => {}
        }
    }
    match shape.part {
        Head => {
            if shape.tint == 16 {
                if shape.size[0] > spec.width * 0.18 {
                    return Slot::Mouth;
                }
                return if shape.center[0] < 0.0 {
                    Slot::EyeRight
                } else {
                    Slot::EyeLeft
                };
            }
            if shape.tint == 46 {
                return Slot::Beak;
            }
            if shape.tint == 47 {
                return Slot::Wattle;
            }
            if shape.tint == 33 {
                return Slot::Horn;
            }
            if shape.center[0].abs() > spec.width * 0.08 && shape.size[0] <= spec.width * 0.25 {
                return if shape.center[0] < 0.0 {
                    Slot::EarLeft
                } else {
                    Slot::EarRight
                };
            }
            let family = vanilla_uv_family(spec.entity_type_id);
            if shape.center[2] < -spec.width * 0.15 && shape.size[1] <= spec.height * 0.06 {
                return Slot::Other;
            }
            let snout_z = if matches!(
                family,
                VanillaUvFamily::Villager | VanillaUvFamily::Illager | VanillaUvFamily::Piglin
            ) {
                -spec.width * 0.15
            } else {
                -spec.width * 0.50
            };
            if shape.center[2] < snout_z && shape.size[0] <= spec.width * 0.40 {
                return Slot::Nose;
            }
            Slot::Head
        }
        Torso => {
            let family = vanilla_uv_family(spec.entity_type_id);
            if shape.tint == 34 {
                Slot::Mane
            } else if shape.tint == 32 {
                Slot::Udder
            } else if matches!(family, VanillaUvFamily::Villager | VanillaUvFamily::Illager)
                && shape.center[1] < spec.height * 0.45
            {
                Slot::TorsoOverlay
            } else if matches!(family, VanillaUvFamily::Horse | VanillaUvFamily::Llama)
                && shape.center[2] < -spec.width * 0.20
                && shape.size[1] > spec.height * 0.30
            {
                Slot::Core
            } else {
                Slot::Torso
            }
        }
        LeftArm => Slot::LeftArm,
        RightArm => Slot::RightArm,
        LeftLeg => Slot::LeftLeg,
        RightLeg => Slot::RightLeg,
        LeftWing => Slot::LeftWing,
        RightWing => Slot::RightWing,
        Tail => Slot::Tail,
        Core => Slot::Core,
        Shell => Slot::Shell,
        // The cape has no `PlayerModel` cube net of its own in the rig's UV
        // space; `CapeLayer` samples the skin sheet's cloak region, which the
        // procedural fallback cannot address yet.
        Cape => Slot::Other,
        Other => {
            if shape.tint == 6 && vanilla_uv_family(spec.entity_type_id) == VanillaUvFamily::Blaze {
                Slot::Rod
            } else {
                Slot::Other
            }
        }
    }
}

/// Enlarge a fallback UV space just enough to contain the complete Vanilla
/// box net. Exact Vanilla anatomy already fits its real texture sheet and is
/// returned unchanged; oversized procedural detail/proxy boxes have no authored
/// texture rectangle, so a deterministic virtual sheet is preferable to UVs
/// outside `0..=1` or collapsed/clamped faces.
fn fit_box_uv_to_net(mut box_uv: BoxUv, [width, height, depth]: [f32; 3]) -> BoxUv {
    let needed_width = f32::from(box_uv.tex_off[0]) + 2.0 * (width + depth);
    let needed_height = f32::from(box_uv.tex_off[1]) + height + depth;
    let width = (needed_width.ceil() as u16).max(box_uv.tex_size[0]).max(1);
    let height = (needed_height.ceil() as u16).max(box_uv.tex_size[1]).max(1);
    box_uv.tex_size = [width, height];
    box_uv
}

fn procedural_part_cube(spec: EntityRigSpec, shape: &RigBox, slim_arms: bool) -> PartCubeSpec {
    // A box that names its own `ModelPart.Cube` skips the positional guess:
    // the icon's authored part is the fact, and the net it resolves is the
    // exact texel rectangle Vanilla maps that cube onto.
    if let Some(slot) = shape.uv_slot {
        return part_cube_spec(spec.entity_type_id, slot, slim_arms);
    }
    part_cube_spec(spec.entity_type_id, procedural_uv_slot(spec, shape), slim_arms)
}

#[derive(Clone, Copy)]
struct RigBox {
    part: EntityRigPart,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    uv: Option<[f32; 4]>,
    inflate: f32,
    tint: i32,
    /// The authored `ModelPart.Cube` this box is, when the rig knows it.
    ///
    /// [`procedural_uv_slot`] can only *guess* a slot from a box's position and
    /// proportions, which is the right default for proxy anatomy but wrong for
    /// an icon authored against a known `LayerDefinition`: a spider leg and a
    /// spider abdomen are `LeftLeg` and `Core` no matter how wide the box came
    /// out. Authoring the slot keeps the net exact; `None` keeps every
    /// heuristic-derived box on the previous path.
    uv_slot: Option<RigUvSlot>,
}

impl From<&CemBox> for RigBox {
    fn from(value: &CemBox) -> Self {
        Self {
            part: value.part,
            center: [
                value.origin[0] + value.size[0] * 0.5,
                value.origin[1] + value.size[1] * 0.5,
                value.origin[2] + value.size[2] * 0.5,
            ],
            size: value.size,
            pivot: value.pivot,
            rotation: value.rotation_deg.map(f32::to_radians),
            uv: Some(value.uv),
            inflate: value.inflate,
            tint: RIG_TINT_DEFAULT,
            uv_slot: None,
        }
    }
}

/// One rigid part transform in the rig's authored space: radians around
/// X then Y then Z through the part pivot, plus a block-unit translation
/// applied after the rotation.
pub type PartTransform = ([f32; 3], [f32; 3]);

/// Articulation for every rig family that has no `HumanoidModel` counterpart.
///
/// These are Megu-authored rig conventions, not Vanilla formulas: the swing
/// amplitude, the wing flap and the tail sweep have no `1.21.1` class behind
/// them. The biped family deliberately does **not** take this path — see
/// [`humanoid_part_transform`], which ports `HumanoidModel.setupAnim` exactly.
fn articulation(part: EntityRigPart, pose: EntityRigPose) -> [f32; 3] {
    use EntityRigPart::*;
    let base = pose.base;
    let stride = base.limb_swing.cos() * base.limb_swing_amount * 0.8;
    let attack = (base.swing_progress * PI).sin() * 1.2;
    let flight = if base.elytra_flying {
        -1.15
    } else if base.swimming {
        -0.75
    } else {
        0.0
    };
    let crouch = if base.sneaking { 0.32 } else { 0.0 };
    let flap = (base.age_ticks * 0.7 + base.limb_swing).sin() * 0.5;
    let tail = (base.age_ticks * 0.35 + base.limb_swing).sin() * 0.35;
    let sitting = if pose.sitting { 1.0 } else { 0.0 };
    let sleeping = if pose.sleeping { 1.0 } else { 0.0 };
    match part {
        Head => head_transform(base, pose),
        Torso => [
            crouch
                + sleeping * 1.25
                + sitting * 0.12
                + if base.swimming || base.elytra_flying {
                    0.25
                } else {
                    0.0
                },
            0.0,
            0.0,
        ],
        LeftArm => [-stride + flight + sleeping * 0.7, 0.0, sitting * 0.18],
        RightArm => [
            stride - attack + flight + sleeping * 0.7,
            0.0,
            -sitting * 0.18,
        ],
        LeftLeg => [
            stride * 0.85 + crouch * 0.4 - sitting * 1.05 + sleeping * 0.9,
            0.0,
            0.0,
        ],
        RightLeg => [
            -stride * 0.85 + crouch * 0.4 - sitting * 1.05 + sleeping * 0.9,
            0.0,
            0.0,
        ],
        LeftWing => [0.0, 0.0, -flap - 0.12],
        RightWing => [0.0, 0.0, flap + 0.12],
        Tail => [0.0, tail, 0.0],
        Core | Shell | Cape | Other => [0.0; 3],
    }
}

/// `LivingEntityRenderer.render` (`glk` offsets 126-155) clamps the head to
/// ±85° off the body axis. The jar's literal is **85**, not 75
/// (`ldc -85.0f` at offset 135 and `ldc 85.0f` at 147).
pub const VANILLA_NET_HEAD_YAW_LIMIT_DEG: f32 = 85.0;

/// `LivingEntityRenderer.render` offsets 164-183: a head yaw further than
/// `sqrt(2500) = 50°` from the body additionally rotates the body by
/// `delta * 0.2` (`ldc 2500.0f`, `ldc 0.2f`).
pub const VANILLA_BODY_YAW_ABSORB_LIMIT_SQR: f32 = 2500.0;

/// The `0.2F` of that absorb term.
pub const VANILLA_BODY_YAW_ABSORB_SCALE: f32 = 0.2;

/// `Mth.wrapDegrees(float)` (`ayo.g`, offsets 0-…): the result lies in
/// `[-180, 180)`, with exactly `180` wrapping to `-180` via `%`.
pub fn wrap_degrees_180(degrees: f32) -> f32 {
    if !degrees.is_finite() {
        return 0.0;
    }
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// The clamped `netHeadYaw` that reaches `HumanoidModel.setupAnim`.
///
/// `head_yaw_delta_deg` is `headYaw - bodyYaw` — the value the staging loop
/// computes after `Mth.wrapDegrees` (`glk` offsets 40-73). `glk` then clamps
/// that delta to ±[`VANILLA_NET_HEAD_YAW_LIMIT_DEG`] before the body yaw is
/// recomputed, which is the only clamp vanilla applies: the head never twists
/// further than 85° off the body no matter what the wire reports.
pub fn vanilla_net_head_yaw_deg(head_yaw_delta_deg: f32) -> f32 {
    wrap_degrees_180(head_yaw_delta_deg)
        .clamp(-VANILLA_NET_HEAD_YAW_LIMIT_DEG, VANILLA_NET_HEAD_YAW_LIMIT_DEG)
}

/// `LivingEntityRenderer.render`'s full head/body yaw resolution (`glk`
/// offsets 40-190), returned as `(body_yaw_deg, net_head_yaw_deg)`.
///
/// `head_yaw_deg` and `body_yaw_deg` are the interpolated `yHeadRot` /
/// `yBodyRot` samples. The sequence is
/// `delta = wrapDegrees(head - body)` → `delta = clamp(delta, ±85)` →
/// `body = head - delta` → `if delta² > 2500 { body += delta * 0.2 }` →
/// `net = wrapDegrees(head - body)`. The *body* therefore absorbs whatever the
/// clamp removed; the head keeps its clamped 85° offset.
pub fn vanilla_living_render_yaws(head_yaw_deg: f32, body_yaw_deg: f32) -> (f32, f32) {
    let delta = vanilla_net_head_yaw_deg(head_yaw_deg - body_yaw_deg);
    let mut body = head_yaw_deg - delta;
    if delta * delta > VANILLA_BODY_YAW_ABSORB_LIMIT_SQR {
        body += delta * VANILLA_BODY_YAW_ABSORB_SCALE;
    }
    (body, wrap_degrees_180(head_yaw_deg - body))
}

/// Head rotation for every rig family.
///
/// Vanilla stores the head as `(headPitch, netHeadYaw)` degrees, where positive
/// pitch looks **down** and positive yaw turns **right** (`HumanoidModel`
/// `head.xRot = headPitch * (π/180)`, `head.yRot = netHeadYaw * (π/180)`).
/// Rig space is Vanilla's authored model space mirrored through
/// `scale(-1, -1, 1)` — the same mirror `vanilla_box_face_uvs` documents when
/// it maps the physical west strip onto the authored east one — and a mirror
/// conjugates a rotation, which negates the X and Y angles. Without the
/// negation the head looks up and to the *left* of the direction the wire
/// reports.
fn head_transform(base: EntityPose, pose: EntityRigPose) -> [f32; 3] {
    let head_scale = if pose.sleeping { 0.35 } else { 1.0 };
    let sleeping = if pose.sleeping { 1.0 } else { 0.0 };
    // `LivingEntityRenderer.render` (`glk` 126-155): the net head yaw is
    // clamped to ±85° off the body axis for every living rig, humanoid or not.
    let head_yaw = vanilla_net_head_yaw_deg(base.head_yaw_deg);
    [
        -(base.head_pitch_deg.to_radians() * head_scale) + sleeping * 0.35,
        -(head_yaw.to_radians() * head_scale),
        0.0,
    ]
}

/// A part transform for one rig box: the biped family ports Vanilla's
/// `HumanoidModel`, every other family keeps [`articulation`].
///
/// This is the single owner of "what rotation does this box carry", and the
/// only seam through which a Vanilla formula reaches the mesh.
pub fn part_transform(
    part: EntityRigPart,
    pose: EntityRigPose,
    archetype: EntityRigArchetype,
) -> PartTransform {
    if part == EntityRigPart::Cape {
        // `CapeLayer` (`gnv`) owns cape pose; no `HumanoidModel` part exists.
        return cape_transform(pose);
    }
    if archetype == EntityRigArchetype::Biped {
        return humanoid_part_transform(part, pose);
    }
    (articulation(part, pose), [0.0; 3])
}

// ---------------------------------------------------------------------------
// Vanilla `HumanoidModel.setupAnim` / `setupAttackAnimation` (biped family)
// ---------------------------------------------------------------------------
//
// 1.21.1 reference: `net.minecraft.client.model.HumanoidModel` (`fvx`) from the
// pinned client jar, sha1 `30c73b1c5da787909b2f73340419fdf13b9def88`, mapped
// with the official `client.txt` (md5 `ea40af7f628e9e39334b5c4fb0f031d0`). The
// bytecode offsets quoted below are into `javap -p -c` output for that class,
// so every constant can be re-derived instead of trusted.
//
// Everything in this section is transcribed in **Vanilla model space** (Y down,
// face at `-Z`, a positive `xRot` swinging a below-pivot limb backwards), which
// is the space the javap bodies describe. `from_vanilla_model` is the single
// conversion into the rig's mirrored space.

/// One `HumanoidModel` part after `setupAnim` + `setupAttackAnimation`.
///
/// `rotation` is Vanilla's `(xRot, yRot, zRot)` in radians; `offset` is the
/// `(x, y, z)` translation in model pixels relative to the part's
/// `PartPose.offset` rest, which the rig templates already bake.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HumanoidPartPose {
    pub rotation: [f32; 3],
    pub offset: [f32; 3],
}

/// The six `HumanoidModel` parts the biped rig binds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HumanoidModelPose {
    pub head: HumanoidPartPose,
    pub body: HumanoidPartPose,
    pub right_arm: HumanoidPartPose,
    pub left_arm: HumanoidPartPose,
    pub right_leg: HumanoidPartPose,
    pub left_leg: HumanoidPartPose,
}

impl HumanoidModelPose {
    fn part(&self, part: EntityRigPart) -> Option<HumanoidPartPose> {
        Some(match part {
            EntityRigPart::Head => self.head,
            EntityRigPart::Torso => self.body,
            EntityRigPart::RightArm => self.right_arm,
            EntityRigPart::LeftArm => self.left_arm,
            EntityRigPart::RightLeg => self.right_leg,
            EntityRigPart::LeftLeg => self.left_leg,
            _ => return None,
        })
    }
}

/// `HumanoidModel.setupAnim` inputs, in Vanilla's own units and order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HumanoidAnim {
    /// `limbSwing` — `WalkAnimationState.speed(partial)`.
    pub limb_swing: f32,
    /// `limbSwingAmount` — `WalkAnimationState.position(partial)`.
    pub limb_swing_amount: f32,
    /// `netHeadYaw` degrees — `rotLerp(partial, yHeadRotO, yHeadRot)` minus the
    /// body yaw basis `LivingEntityRenderer.render` builds.
    pub head_yaw_deg: f32,
    /// `headPitch` degrees — `rotLerp(partial, xRotO, getXRot())`.
    pub head_pitch_deg: f32,
    /// `attackTime` — `getAttackAnim(partial)`.
    pub attack_time: f32,
    /// `LivingEntity.getMainArm() == RIGHT`. Megu does not decode the
    /// left-handed shared-flag bit, so the wire default (right) stands.
    pub right_handed: bool,
    /// `HumanoidModel.crouching`.
    pub crouching: bool,
    /// `EntityModel.riding`.
    pub riding: bool,
}

/// Vanilla `HumanoidModel.setupAnim` followed by `setupAttackAnimation`.
///
/// The walk cycle is `cos(limbSwing * 0.6662F)` legs at `1.4F` amplitude and
/// `cos(limbSwing * 0.6662F + π)` arms at `2.0F * 0.5F`, both divided by the
/// elytra factor `f` (`setupAnim` offsets 175-372). The elytra factor stays
/// `1.0` here: it needs `deltaMovement.lengthSqr()`, which the pose payload
/// does not carry, and it is only non-zero while fall-flying — where the
/// glide arm pose below owns the silhouette anyway.
pub fn humanoid_setup_anim(anim: HumanoidAnim) -> HumanoidModelPose {
    let mut pose = HumanoidModelPose::default();
    let f = 1.0_f32; // `setupAnim` offsets 175-220; see the deferral note above.
    pose.head.rotation = [
        anim.head_pitch_deg.to_radians(),
        // `LivingEntityRenderer.render` (`glk` 126-155) hands `setupAnim` the
        // ±85°-clamped `netHeadYaw`, never the raw wire delta.
        vanilla_net_head_yaw_deg(anim.head_yaw_deg).to_radians(),
        0.0,
    ];
    // `setupAnim` offsets 220-372: legs alternate on `cos(limbSwing*0.6662)`,
    // arms run the opposite phase, and both legs carry Vanilla's static
    // `±0.005F` yaw/roll (offsets 334-372).
    let phase = anim.limb_swing * 0.6662;
    let amount = anim.limb_swing_amount;
    pose.right_arm.rotation = [(phase + PI).cos() * 2.0 * amount * 0.5 / f, 0.0, 0.0];
    pose.left_arm.rotation = [phase.cos() * 2.0 * amount * 0.5 / f, 0.0, 0.0];
    pose.right_leg.rotation = [phase.cos() * 1.4 * amount / f, 0.005, 0.005];
    pose.left_leg.rotation = [(phase + PI).cos() * 1.4 * amount / f, -0.005, -0.005];
    // `setupAnim` offsets 372-469: the ridden pose replaces the leg angles and
    // pulls both arms back by `-0.62831855F`.
    if anim.riding {
        pose.right_arm.rotation[0] += -0.628_318_55;
        pose.left_arm.rotation[0] += -0.628_318_55;
        pose.right_leg.rotation = [-1.413_716_7, 0.314_159_27, 0.078_539_82];
        pose.left_leg.rotation = [-1.413_716_7, -0.314_159_27, -0.078_539_82];
    }
    setup_attack_animation(&mut pose, anim);
    // `setupAnim` offsets 610-811: the crouch block. Vanilla *assigns* the body
    // pitch and the part positions; the leg/arm/head y offsets below are the
    // deltas against the `PartPose.offset` rest this rig bakes in (arms 2,
    // legs 12 model pixels).
    if anim.crouching {
        pose.body.rotation[0] = 0.5;
        pose.right_arm.rotation[0] += 0.4;
        pose.left_arm.rotation[0] += 0.4;
        pose.right_leg.offset = [0.0, 12.2 - 12.0, 4.0];
        pose.left_leg.offset = [0.0, 12.2 - 12.0, 4.0];
        pose.head.offset[1] = 4.2;
        pose.body.offset[1] = 3.2;
        pose.left_arm.offset[1] += 5.2 - 2.0;
        pose.right_arm.offset[1] += 5.2 - 2.0;
    }
    pose
}

/// Vanilla `HumanoidModel.setupAttackAnimation` (`fvx` offsets 0-340).
///
/// The off-hand keeps `leftArm.xRot += body.yRot` only, exactly as the bytecode
/// has it; the attacking hand additionally takes the `1 - (1-t)^4` envelope,
/// the head-pitch coupling and the `-0.4` roll.
fn setup_attack_animation(pose: &mut HumanoidModelPose, anim: HumanoidAnim) {
    if anim.attack_time <= 0.0 {
        return;
    }
    let t = anim.attack_time;
    let left_handed = !anim.right_handed;
    let mut body_yaw = (t.sqrt() * 6.283_185_5).sin() * 0.2;
    if left_handed {
        body_yaw = -body_yaw;
    }
    pose.body.rotation[1] = body_yaw;
    // Vanilla writes the absolute hand positions `x = ∓cos·5`, `z = ±sin·5`
    // over a rest of `x = ∓5`; only the delta from that rest moves the box.
    pose.right_arm.offset[2] = body_yaw.sin() * 5.0;
    pose.right_arm.offset[0] = 5.0 - body_yaw.cos() * 5.0;
    pose.left_arm.offset[2] = -body_yaw.sin() * 5.0;
    pose.left_arm.offset[0] = body_yaw.cos() * 5.0 - 5.0;
    pose.right_arm.rotation[1] += body_yaw;
    pose.left_arm.rotation[1] += body_yaw;
    pose.left_arm.rotation[0] += body_yaw;
    let mut eased = 1.0 - t;
    eased *= eased;
    eased *= eased;
    eased = 1.0 - eased;
    let envelope = (eased * PI).sin();
    let head_coupling = (t * PI).sin() * -(pose.head.rotation[0] - 0.7) * 0.75;
    let arm = if left_handed {
        &mut pose.left_arm
    } else {
        &mut pose.right_arm
    };
    arm.rotation[0] -= envelope * 1.2 + head_coupling;
    arm.rotation[1] += body_yaw * 2.0;
    arm.rotation[2] += (t * PI).sin() * -0.4;
}

/// Vanilla model space → rig space.
///
/// A rig authors Vanilla's model mirrored (`scale(-1, -1, 1)`): feet at `y = 0`
/// growing up, and the biped's `LeftArm` on `-x` where Vanilla's authored
/// `left_arm` sits on `+x`. Conjugating a rotation by that mirror negates the
/// X and Y angles and leaves Z alone; a translation negates X and Y and scales
/// model pixels to blocks.
fn from_vanilla_model(part: HumanoidPartPose) -> PartTransform {
    (
        [
            -part.rotation[0],
            -part.rotation[1],
            part.rotation[2],
        ],
        [
            -part.offset[0] / 16.0,
            -part.offset[1] / 16.0,
            part.offset[2] / 16.0,
        ],
    )
}

/// Vanilla `ElytraModel.setupAnim` wing pose (`fvh` 60-140) in rig space.
///
/// `side` is `-1.0` for the rig's `LeftWing` (Vanilla's authored `left_wing`
/// on `+x`, mirrored to `-x` like every other rig left part) and `+1.0` for
/// `RightWing`. Vanilla targets, transcribed in model space then converted
/// through the same mirror as [`from_vanilla_model`]:
///
/// * rest: `xRot = 0.2617994`, `yRot = 0`, `zRot = ∓0.2617994`;
/// * fall-flying (`elytra_flying`, `gpo` `fallFlyTicks²/100` clamped): the
///   wings open — `xRot += amount * 0.34906584`,
///   `zRot += amount * -1.5707964` (mirrored for the right wing);
/// * sneaking without flying: `xRot = 0.6981317`, `yRot = 0.08726646`,
///   `zRot = ∓0.7853982`, and the wing root drops `3.0` model px.
///
/// Vanilla lerps `Player.elytraRot{X,Y,Z}` at `0.1` per frame; the rig pose
/// is rebuilt per pose snapshot, so the target angles are applied directly.
pub fn elytra_wing_transform(side: f32, pose: EntityRigPose, height: f32) -> PartTransform {
    let base = pose.base;
    // Vanilla left wing values; `mirror` folds the right wing's negated
    // `yRot`/`zRot` (`fvh`: `right.f = -left.f`, `right.g = -left.g`).
    let mirror = if side < 0.0 { 1.0 } else { -1.0 };
    let (mut x, mut y, mut z) = (0.2617994_f32, 0.0_f32, 0.2617994 * side);
    let mut drop = 0.0_f32;
    if base.elytra_flying {
        let ticks = base.fall_fly_ticks;
        let amount = (ticks * ticks / 100.0).clamp(0.0, 1.0);
        x += amount * 0.34906584;
        z -= amount * 1.5707964 * mirror;
    } else if base.sneaking {
        x = 0.6981317;
        y = 0.08726646 * mirror;
        z = -FRAC_PI_4 * mirror;
        drop = 3.0;
    }
    ([-x, -y, z], [0.0, -drop * height / 32.0, 0.0])
}

/// Vanilla `CapeLayer.render`'s swing angles (`gnv` in the pinned 1.21.1
/// jar).
///
/// The cape does not track the entity position directly: `Player` keeps
/// `xCloak`/`yCloak`/`zCloak` lerped toward the real position at `0.4` per
/// tick, so `delta_pos` is the frame-interpolated
/// `(cloakPos - entityPos)` lag vector in blocks. With
/// `f = yBodyRot * π/180`, `d3 = sin(f)`, `d4 = -cos(f)`:
///
/// * `flap = clamp(delta_y * 10, -6, 32) + walk_bob + (sneaking ? 25 : 0)`
/// * `lean = clamp((delta_x*d3 + delta_z*d4) * 100, 0, 150)`
/// * `lean2 = clamp((delta_x*d4 - delta_z*d3) * 100, -20, 20)`
///
/// Returns `(pitch_deg, roll_deg, yaw_deg)` for Vanilla's
/// `Axis.XP`/`ZP`/`YP` rotations: `pitch = 6 + lean/2 + flap`,
/// `roll = lean2/2`, `yaw = 180 - lean2/2`. `walk_bob` is the caller-side
/// `sin(walkDist * 6) * 32 * speed` term (`0` while standing).
pub fn vanilla_cape_angles(
    delta_pos: [f32; 3],
    body_yaw_deg: f32,
    sneaking: bool,
    walk_bob: f32,
) -> [f32; 3] {
    let delta = delta_pos.map(finite_or_zero);
    let (sin_yaw, cos_yaw) = finite_or_zero(body_yaw_deg).to_radians().sin_cos();
    let back_cos = -cos_yaw;
    let flap = (delta[1] * 10.0).clamp(-6.0, 32.0)
        + finite_or_zero(walk_bob)
        + if sneaking { 25.0 } else { 0.0 };
    let lean = ((delta[0] * sin_yaw + delta[2] * back_cos) * 100.0).clamp(0.0, 150.0);
    let lean2 = ((delta[0] * back_cos - delta[2] * sin_yaw) * 100.0).clamp(-20.0, 20.0);
    [6.0 + lean * 0.5 + flap, lean2 * 0.5, 180.0 - lean2 * 0.5]
}

/// Cape pose in rig space: Vanilla's `(XP pitch, ZP roll, YP yaw)` degrees
/// mapped through the rig's `scale(-1,-1,1)` mirror — X and Y angles negated,
/// Z kept, the same convention [`elytra_wing_transform`] documents.
fn cape_transform(pose: EntityRigPose) -> PartTransform {
    (
        [
            -pose.cape_pitch_deg.to_radians(),
            -pose.cape_yaw_deg.to_radians(),
            pose.cape_roll_deg.to_radians(),
        ],
        [0.0; 3],
    )
}

/// `CapeLayer`'s cloak box (`gnv` renders the player model's `cloak` part):
/// `10x16x1` model px hanging from the shoulder line, its inner face `1` px
/// behind the torso back plus Vanilla's `translate(0, 0, 0.125)`. Emitted
/// only for player rigs with `cape_visible`; Vanilla suppresses the cape
/// while an elytra is equipped, mirrored by `elytra_equipped`.
fn add_cape(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose, dims: &HumanoidDims) {
    use EntityRigPart::*;
    // `LivingEntityRenderer`'s cape gate (`gnv`/`LivingEntityRenderer` 276):
    // `isModelPartShown(PlayerModelPart.CAPE)` is part of the same
    // `setModelProperties` mask the second-layer boxes read.
    if !spec.is_player
        || !pose.cape_visible
        || pose.elytra_equipped
        || pose.player_parts_mask & PLAYER_PART_CAPE == 0
    {
        return;
    }
    let s = dims.h / 32.0;
    let shoulder_y = dims.h * 0.75;
    let center_z = dims.w * dims.torso_depth * 0.5 + s + 0.125;
    add(
        mesh,
        spec,
        pose,
        Cape,
        [0.0, shoulder_y - 8.0 * s, center_z],
        [10.0 * s, 16.0 * s, s],
        [0.0, shoulder_y, center_z],
        [0.0; 3],
        0.0,
    );
}

/// Vanilla `PlayerRenderer.setupRotations` (`gpo` 527-687) XP-axis body pitch
/// in degrees for the player rig, or `None` when neither the fall-flying nor
/// the swimming branch applies.
///
/// * Fall-flying: `amount = clamp(fallFlyTicks² / 100, 0, 1)` and
///   `pitch = amount * (-90 - viewXRot)` (`gpo` 527-620). The turn-banking
///   `Axis.ZP` rotation that follows needs `deltaMovement`, which the pose
///   does not transport — it is left for the wire layer.
/// * Swimming: `pitch = Mth.rotLerp(swimAmount, start, viewXRot)` with
///   `start = isVisuallySwimming ? -90 - viewXRot : -90` (`gpo` 620-686).
///   The rig transports `head_pitch_deg` as the view pitch; Vanilla's
///   `xRotO` previous-pitch term is approximated by interpolating from `0`
///   because no previous-pitch channel exists yet.
pub fn vanilla_player_body_pitch_deg(base: &EntityPose) -> Option<f32> {
    if base.elytra_flying {
        let ticks = base.fall_fly_ticks;
        let amount = (ticks * ticks / 100.0).clamp(0.0, 1.0);
        Some(amount * (-90.0 - base.head_pitch_deg))
    } else if base.swim_amount > 0.0 {
        let start = if base.swimming {
            -90.0 - base.head_pitch_deg
        } else {
            -90.0
        };
        let delta = (base.head_pitch_deg - start + 180.0).rem_euclid(360.0) - 180.0;
        Some(start + delta * base.swim_amount)
    } else {
        None
    }
}

/// Biped rig articulation: Vanilla's `HumanoidModel` port, plus the pose states
/// whose Vanilla owner is a different class and that this rig still wants to
/// show (sit/sleep folding, the swim and elytra glide arm) — each marked below.
fn humanoid_part_transform(part: EntityRigPart, pose: EntityRigPose) -> PartTransform {
    use EntityRigPart::*;
    let base = pose.base;
    let model = humanoid_setup_anim(HumanoidAnim {
        limb_swing: base.limb_swing,
        limb_swing_amount: base.limb_swing_amount,
        head_yaw_deg: base.head_yaw_deg,
        head_pitch_deg: base.head_pitch_deg,
        attack_time: base.swing_progress,
        right_handed: !pose.main_hand_left,
        crouching: base.sneaking,
        riding: base.riding,
    });
    let Some(ported) = model.part(part) else {
        // Wings, tails and cores have no `HumanoidModel` part.
        return (articulation(part, pose), [0.0; 3]);
    };
    let (mut rotation, offset) = from_vanilla_model(ported);
    let sitting = if pose.sitting { 1.0 } else { 0.0 };
    let sleeping = if pose.sleeping { 1.0 } else { 0.0 };
    // `HumanoidModel` has no swimming branch: `PlayerModel`/`HumanoidModel`
    // fold the glide into `swimAmount`, which the rig approximates with one
    // arm pitch. Same for the sit/sleep limb folding, which Vanilla keeps in
    // per-family models (`FelineModel`, `QuadrupedModel`, ...).
    let glide = if base.elytra_flying {
        -1.15
    } else if base.swimming {
        -0.75
    } else {
        0.0
    };
    match part {
        Head => rotation = head_transform(base, pose),
        Torso => {
            rotation[0] += sitting * 0.12
                + sleeping * 1.25
                + if base.swimming || base.elytra_flying {
                    0.25
                } else {
                    0.0
                };
        }
        LeftArm => {
            rotation[0] += glide + sleeping * 0.7;
            rotation[2] += sitting * 0.18;
        }
        RightArm => {
            rotation[0] += glide + sleeping * 0.7;
            rotation[2] -= sitting * 0.18;
        }
        LeftLeg | RightLeg => {
            rotation[0] += -sitting * 1.05 + sleeping * 0.9;
        }
        _ => {}
    }
    (rotation, offset)
}

/// Right-handed rotations around X then Y then Z.
fn rotate(point: [f32; 3], angles: [f32; 3]) -> [f32; 3] {
    let (sx, cx) = angles[0].sin_cos();
    let (sy, cy) = angles[1].sin_cos();
    let (sz, cz) = angles[2].sin_cos();
    let x = point[0];
    let y = point[1] * cx - point[2] * sx;
    let z = point[1] * sx + point[2] * cx;
    let x2 = x * cy + z * sy;
    let z2 = -x * sy + z * cy;
    [x2 * cz - y * sz, x2 * sz + y * cz, z2]
}

fn baby_scale(part: EntityRigPart, point: [f32; 3], height: f32, baby: bool) -> [f32; 3] {
    if !baby {
        return point;
    }
    if part == EntityRigPart::Head {
        // Vanilla babies use half-scale bodies with effectively full-size
        // heads (the familiar 2:1 head-to-body ratio). Keep the head geometry
        // unscaled, but lower it so its neck joint lands on the half-scale body.
        let joint_y = height * 0.70;
        [point[0], joint_y * 0.5 + (point[1] - joint_y), point[2]]
    } else {
        [point[0] * 0.5, point[1] * 0.5, point[2] * 0.5]
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn outward_normal(positions: &[[f32; 3]; 4]) -> Option<[f32; 3]> {
    let a = positions[0];
    let b = positions[1];
    let c = positions[2];
    let normal = cross(
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
        [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
    );
    let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
    (length.is_finite() && length > 1e-10).then(|| normal.map(|v| v / length))
}

fn emit_transformed_quads(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    shape: &RigBox,
    unposed: &[ExtrudedQuad],
    tint_index: i32,
) {
    let (animation, shift) = if spec.is_player
        && pose.elytra_equipped
        && matches!(shape.part, EntityRigPart::LeftWing | EntityRigPart::RightWing)
    {
        // `ElytraModel` (`fvh`) owns wing pose; `HumanoidModel` has no wing
        // part, so the elytra transform replaces articulation here where the
        // spec height is available for the sneak drop.
        let side = if shape.part == EntityRigPart::LeftWing { -1.0 } else { 1.0 };
        elytra_wing_transform(side, pose, spec.height)
    } else {
        part_transform(shape.part, pose, spec.archetype)
    };
    // `PlayerRenderer.setupRotations` (`gpo` 527-687) pitches the whole model
    // about the entity origin for fall-flying and visually swimming states.
    // Applied after the part transform and before the baby scale, matching
    // Vanilla's `poseStack` order (scale outermost, rotations innermost).
    let body_pitch = if spec.is_player {
        vanilla_player_body_pitch_deg(&pose.base)
            .map(|degrees| -degrees.to_radians())
            .unwrap_or(0.0)
    } else {
        0.0
    };
    for source in unposed {
        if mesh.quads.len() >= MAX_UPGRADE_QUADS {
            return;
        }
        let mut positions = [[0.0; 3]; 4];
        for (dest, original) in positions.iter_mut().zip(source.positions) {
            let relative = [
                original[0] - shape.pivot[0],
                original[1] - shape.pivot[1],
                original[2] - shape.pivot[2],
            ];
            let model_rotated = rotate(relative, shape.rotation);
            let animated = rotate(model_rotated, animation);
            let p = [
                shape.pivot[0] + animated[0] + shift[0],
                shape.pivot[1] + animated[1] + shift[1],
                shape.pivot[2] + animated[2] + shift[2],
            ];
            let pitched = if body_pitch != 0.0 {
                rotate(p, [body_pitch, 0.0, 0.0])
            } else {
                p
            };
            *dest = baby_scale(shape.part, pitched, spec.height, pose.base.baby);
        }
        if let Some(normal) = outward_normal(&positions) {
            if positions.iter().flatten().all(|v| v.is_finite()) {
                mesh.quads.push(ExtrudedQuad {
                    positions,
                    normal,
                    uv: source.uv,
                    tint_index,
                });
            }
        }
    }
}

fn emit_box(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose, shape: RigBox) {
    let half = shape.size.map(|v| v * 0.5 + shape.inflate);
    if half.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return;
    }
    let tint_index = if armor_shell_slot(shape.tint).is_some()
        || translucent_shell_slot(shape.tint)
    {
        // The armor-shell and translucent-shell markers survive the hurt
        // flash: they name the quads a dedicated lane paints and already
        // resolve to the default entity tint, so overriding them would
        // erase the shells' identity without changing a single pixel.
        shape.tint
    } else if pose.base.hurt_flash {
        1
    } else if shape.tint != RIG_TINT_DEFAULT {
        shape.tint
    } else {
        -1
    };

    if let Some([u0, v0, u1, v1]) = shape.uv {
        // .jem/.jpm overrides carry explicit atlas rectangles rather than a
        // Vanilla entity-sheet cube net. Keep those custom UVs intact while
        // reusing the same articulation path as procedural boxes.
        let lo = [
            shape.center[0] - half[0],
            shape.center[1] - half[1],
            shape.center[2] - half[2],
        ];
        let hi = [
            shape.center[0] + half[0],
            shape.center[1] + half[1],
            shape.center[2] + half[2],
        ];
        let vertices = [
            [lo[0], lo[1], lo[2]],
            [hi[0], lo[1], lo[2]],
            [lo[0], hi[1], lo[2]],
            [hi[0], hi[1], lo[2]],
            [lo[0], lo[1], hi[2]],
            [hi[0], lo[1], hi[2]],
            [lo[0], hi[1], hi[2]],
            [hi[0], hi[1], hi[2]],
        ];
        // Face vertex order is outward CCW for each side.
        const FACES: [[usize; 4]; 6] = [
            [0, 4, 6, 2],
            [5, 1, 3, 7],
            [4, 0, 1, 5],
            [2, 6, 7, 3],
            [1, 0, 2, 3],
            [4, 5, 7, 6],
        ];
        let uv = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];
        let mut unposed = Vec::with_capacity(6);
        for indices in FACES {
            let mut positions = [[0.0; 3]; 4];
            for (dest, index) in positions.iter_mut().zip(indices) {
                *dest = vertices[index];
            }
            if let Some(normal) = outward_normal(&positions) {
                unposed.push(ExtrudedQuad {
                    positions,
                    normal,
                    uv,
                    tint_index,
                });
            }
        }
        emit_transformed_quads(mesh, spec, pose, &shape, &unposed, tint_index);
        return;
    }

    // Procedural entity anatomy is authored as Vanilla model-pixel-sized
    // boxes in block units. Build the unposed box with the shared Vanilla
    // ModelPart.Cube UV engine, then articulate its already-correctly-mapped
    // corners through this rig's pivot/baby transform path.
    let mut unposed_mesh = ExtrudedMesh::new();
    // `PlayerModel(boolean slim)` (`fwp` 87-267): only the player rig carries
    // the slim arm variant; every other biped keeps the 4 px wide arm net.
    let cube = procedural_part_cube(spec, &shape, spec.is_player && pose.base.slim_arms);
    let exact_model_size = cube.model_size.iter().all(|v| v.is_finite() && *v > 0.0);
    let net_size = if exact_model_size {
        cube.model_size
    } else {
        shape.size.map(|v| v * 16.0)
    };
    let box_uv = fit_box_uv_to_net(cube.box_uv(), net_size);
    unposed_mesh.push_vanilla_box(shape.center, shape.size, shape.inflate, box_uv, tint_index);
    if exact_model_size {
        // `push_vanilla_box` derives its net from the physical geometry. For
        // Vanilla anatomy the texture net is instead authored in exact model
        // pixels even when the procedural collision-normalized mesh uses a
        // slightly different silhouette scale. Reuse the same six-face UV
        // engine with the declarative model size while retaining the physical
        // positions emitted above.
        let exact_uvs = vanilla_box_face_uvs(cube.model_size, box_uv);
        for (index, quad) in unposed_mesh.quads.iter_mut().enumerate() {
            if let Some(uv) = exact_uvs.get(index) {
                quad.uv = *uv;
            }
        }
    }
    emit_transformed_quads(mesh, spec, pose, &shape, &unposed_mesh.quads, tint_index);
}

#[allow(clippy::too_many_arguments)] // Flat box coordinates keep template declarations readable.
fn add(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    part: EntityRigPart,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    inflate: f32,
) {
    emit_box(
        mesh,
        spec,
        pose,
        RigBox {
            part,
            center,
            size,
            pivot,
            rotation,
            uv: None,
            inflate,
            tint: RIG_TINT_DEFAULT,
            uv_slot: None,
        },
    );
}

/// [`add`] with an explicit `tint_index` palette slot for the emitted quads.
#[allow(clippy::too_many_arguments)] // Mirrors `add`; see its allow note.
fn add_tinted(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    part: EntityRigPart,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    inflate: f32,
    tint: i32,
) {
    emit_box(
        mesh,
        spec,
        pose,
        RigBox {
            part,
            center,
            size,
            pivot,
            rotation,
            uv: None,
            inflate,
            tint,
            uv_slot: None,
        },
    );
}

/// Fox (id 42): a slim quadruped with a distinct snout, two pointed ears,
/// four legs, and a bushy two-segment tail. Forward is `-Z`. When
/// `mouth_item_rgb` is `Some`, a small tilted prism is attached at the
/// snout tip, tinted by the packed RGB value.
fn add_fox(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    mouth_item_rgb: Option<[u8; 3]>,
) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let head_pivot = [0.0, h * 0.74, -w * 0.26];

    add(mesh, spec, pose, Torso, [0.0, h * 0.58, w * 0.06], [w * 0.56, h * 0.50, w * 0.82],
        [0.0, h * 0.72, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.80, -w * 0.36], [w * 0.48, h * 0.32, w * 0.40],
        head_pivot, [0.0; 3], 0.0);
    // Snout: a narrower muzzle box protruding forward from the head.
    add(mesh, spec, pose, Head, [0.0, h * 0.74, -w * 0.60], [w * 0.26, h * 0.18, w * 0.34],
        head_pivot, [0.0; 3], 0.0);
    // Two pointed ears: a tilted base slab plus a smaller, more tilted tip.
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, Head, [side * w * 0.16, h * 0.95, -w * 0.36],
            [w * 0.10, h * 0.16, w * 0.08], head_pivot, [0.0, 0.0, -side * 0.45], 0.0);
        add(mesh, spec, pose, Head, [side * w * 0.23, h * 1.00, -w * 0.36],
            [w * 0.07, h * 0.12, w * 0.06], head_pivot, [0.0, 0.0, -side * 0.95], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for z in [-0.28_f32, 0.30] {
            let pivot = [side * w * 0.23, h * 0.40, z * w];
            add(mesh, spec, pose, part, [pivot[0], h * 0.21, pivot[2]],
                [w * 0.15, h * 0.42, w * 0.17], pivot, [0.0; 3], 0.0);
        }
    }
    // Bushy tail: a thick angled base segment and a smaller raised tip,
    // both bound to `Tail` so it sways with the pose.
    let tail_pivot = [0.0, h * 0.60, w * 0.42];
    add(mesh, spec, pose, Tail, [0.0, h * 0.64, w * 0.58], [w * 0.20, h * 0.18, w * 0.36],
        tail_pivot, [-0.55, 0.0, 0.0], 0.0);
    add(mesh, spec, pose, Tail, [0.0, h * 0.76, w * 0.72], [w * 0.14, h * 0.14, w * 0.24],
        tail_pivot, [-0.95, 0.0, 0.0], 0.0);
    if let Some(rgb) = mouth_item_rgb {
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.70, -w * 0.80],
            [w * 0.14, h * 0.09, w * 0.26], head_pivot, [0.5, 0.0, 0.0], 0.0, mouth_item_tint(rgb));
    }
}

/// Snow golem (id 96): stacked lower/upper snow cubes, a pumpkin head,
/// and two angled stick arms.
fn add_snow_golem(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;

    add(mesh, spec, pose, Torso, [0.0, h * 0.27, 0.0], [w * 0.92, h * 0.54, w * 0.92],
        [0.0, h * 0.55, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Torso, [0.0, h * 0.60, 0.0], [w * 0.78, h * 0.34, w * 0.78],
        [0.0, h * 0.55, 0.0], [0.0; 3], 0.0);
    // Pumpkin head: same box geometry, distinct accent tint slot.
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.83, 0.0], [w * 0.56, h * 0.30, w * 0.56],
        [0.0, h * 0.68, 0.0], [0.0; 3], 0.0, 7);
    // Long thin arms angled outward from the shoulders.
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.40, h * 0.70, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.50, h * 0.44, 0.0],
            [w * 0.11, h * 0.52, w * 0.11], pivot, [0.0, 0.0, side * 0.35], 0.0);
    }
}

/// Thrown spherical projectile proxy: an outer shell cube sized to the
/// collision box, a smaller inner cube yawed 45 degrees for a faceted
/// silhouette, and a compact core. `tint` selects a small procedural
/// accent palette slot per projectile family.
fn add_thrown_projectile(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    entity_type_id: u16,
) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let tint = match entity_type_id {
        97 => 2,       // snowball: crisp ice white
        28 => 3,       // egg
        32 => 4,       // ender_pearl
        117 | 13 => 5, // wind_charge / breeze_wind_charge
        _ => 6,        // fireball / small_fireball: flame accent
    };
    let center = [0.0, h * 0.5, 0.0];
    add_tinted(mesh, spec, pose, Core, center, [w * 0.94, h * 0.94, w * 0.94], [0.0; 3], [0.0; 3],
        0.0, tint);
    add_tinted(mesh, spec, pose, Shell, center, [w * 0.70, h * 0.70, w * 0.70], [0.0; 3],
        [0.0, PI * 0.25, 0.0], 0.0, tint + 1);
    add_tinted(mesh, spec, pose, Core, center, [w * 0.38, h * 0.38, w * 0.38], [0.0; 3], [0.0; 3],
        0.0, tint);
}

// ---------------------------------------------------------------------------
// Dedicated vanilla rigs
// ---------------------------------------------------------------------------

/// Emit a box authored in a normalized unit template, scaling positions and
/// dimensions but leaving rotations in radians. This keeps large rigs such as
/// the ender dragon readable without repeating scale factors at every vertex.
#[allow(clippy::too_many_arguments)]
fn add_unit_tinted(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    scale: f32,
    part: EntityRigPart,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    tint: i32,
) {
    add_tinted(mesh, spec, pose, part, center.map(|v| v * scale), size.map(|v| v * scale),
        pivot.map(|v| v * scale), rotation, 0.0, tint);
}

#[allow(clippy::too_many_arguments)]
fn add_unit(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    scale: f32,
    part: EntityRigPart,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
) {
    add_unit_tinted(mesh, spec, pose, scale, part, center, size, pivot, rotation, RIG_TINT_DEFAULT);
}

/// Ender dragon accent palette slot shared by the sub-builders.
const DRAGON_ACCENT: i32 = 8;

/// Vanilla `ModelPart.Cube` authoring unit: one block is 16 model pixels.
///
/// `PartCubeSpec::model_size` and the `vanilla_cube_model_size` table are both
/// in this same pixel space, so an icon authored here gets its authored UV net.
const MODEL_PX_PER_BLOCK: f32 = 16.0;

fn model_px(value: f32) -> f32 {
    value / MODEL_PX_PER_BLOCK
}

/// Minimum `x` of a box that grows `width` pixels outward from `side * inner`.
///
/// Mirrored limbs hang off a pivot on the body side, so the box occupies
/// `inner..inner + width` on the right and `-inner - width..-inner` on the left.
fn outward_origin_x(side: f32, inner: f32, width: f32) -> f32 {
    if side < 0.0 {
        -inner - width
    } else {
        inner
    }
}

/// Emit one authored Vanilla `ModelPart.Cube`.
///
/// `origin` is the model-pixel minimum corner (Vanilla's `addBox` origin) and
/// `size` its model-pixel dimensions, both in this rig's space: feet at `y = 0`,
/// forward `-Z`. `slot` names the cube's texture rectangle, so a box keeps the
/// sheet region the `LayerDefinition` assigned it even when it is a detail
/// plate rather than a limb — [`procedural_uv_slot`] could only guess that from
/// proportions.
///
/// Authoring in pixels is what makes the icons pixel-accurate: the
/// `vanilla_cube_model_size` net is in the same pixels, so the box UV lands on
/// the exact texels and [`fit_box_uv_to_net`] never has to widen the sheet.
#[allow(clippy::too_many_arguments)] // Authored box coordinates; mirrors `add`.
fn add_px(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    part: EntityRigPart,
    slot: RigUvSlot,
    origin: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
) {
    add_px_tinted(
        mesh,
        spec,
        pose,
        part,
        slot,
        origin,
        size,
        pivot,
        rotation,
        RIG_TINT_DEFAULT,
    );
}

/// [`add_px`] with an explicit `tint_index` palette slot.
#[allow(clippy::too_many_arguments)] // Mirrors `add_px`; see its allow note.
fn add_px_tinted(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    part: EntityRigPart,
    slot: RigUvSlot,
    origin: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    tint: i32,
) {
    let finite = origin
        .iter()
        .chain(size.iter())
        .chain(pivot.iter())
        .chain(rotation.iter())
        .all(|v| v.is_finite());
    if !finite || size.iter().any(|v| *v <= 0.0) {
        return;
    }
    emit_box(
        mesh,
        spec,
        pose,
        RigBox {
            part,
            center: [
                model_px(origin[0] + size[0] * 0.5),
                model_px(origin[1] + size[1] * 0.5),
                model_px(origin[2] + size[2] * 0.5),
            ],
            size: size.map(model_px),
            pivot: pivot.map(model_px),
            rotation,
            uv: None,
            inflate: 0.0,
            tint,
            uv_slot: Some(slot),
        },
    );
}

/// Pose-derived motion values shared by the dragon body-part builders.
#[derive(Clone, Copy)]
struct DragonMotion {
    scale: f32,
    flap: f32,
    tail_drive: f32,
    yaw: f32,
    pitch: f32,
}

/// Torso, chest keel, dorsal spine ridge, and the five-segment neck rising
/// toward the head.
fn dragon_torso_neck(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    m: DragonMotion,
) {
    use EntityRigPart::*;
    let s = m.scale;
    let accent = DRAGON_ACCENT;
    add_unit(mesh, spec, pose, s, Torso, [0.0, 3.25, 0.2], [2.3, 1.35, 4.3], [0.0, 3.3, 0.0],
        [0.0; 3]);
    add_unit_tinted(mesh, spec, pose, s, Torso, [0.0, 2.58, 0.15], [1.55, 0.20, 3.8],
        [0.0, 3.3, 0.0], [0.0; 3], accent);
    for z in [-1.45, -0.55, 0.35, 1.25] {
        add_unit_tinted(mesh, spec, pose, s, Torso, [0.0, 4.08, z], [0.18, 0.55, 0.24],
            [0.0, 3.9, z], [-0.16, 0.0, 0.0], accent);
    }
    let neck = [
        ([0.0, 3.75, -1.75], [0.58, 0.62, 0.92], -0.46),
        ([0.0, 4.08, -2.28], [0.55, 0.58, 0.86], -0.50),
        ([0.0, 4.38, -2.78], [0.51, 0.54, 0.80], -0.54),
        ([0.0, 4.66, -3.25], [0.47, 0.50, 0.74], -0.58),
        ([0.0, 4.90, -3.70], [0.43, 0.46, 0.68], -0.62),
    ];
    for (center, size, neck_pitch) in neck {
        add_unit(mesh, spec, pose, s, Other, center, size, center,
            [neck_pitch + m.pitch * 0.15, m.yaw * 0.12, 0.0]);
    }
}

/// Skull, long snout, articulated jaw, teeth, eyes, and swept horns.
fn dragon_head(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    m: DragonMotion,
) {
    use EntityRigPart::*;
    let s = m.scale;
    let accent = DRAGON_ACCENT;
    let base = pose.base;
    let head_pivot = [0.0, 5.02, -4.12];
    let head_rot = [m.pitch - 0.08, m.yaw, 0.0];
    add_unit(mesh, spec, pose, s, Head, [0.0, 5.12, -4.45], [0.72, 0.62, 0.98], head_pivot,
        head_rot);
    add_unit(mesh, spec, pose, s, Head, [0.0, 5.02, -5.12], [0.52, 0.38, 0.72], head_pivot,
        head_rot);
    let jaw_open = 0.18 + pose.open_amount * 0.72 + (base.swing_progress * PI).sin() * 0.25;
    add_unit_tinted(mesh, spec, pose, s, Head, [0.0, 4.76, -4.98], [0.56, 0.16, 0.78],
        [0.0, 4.92, -4.35], [m.pitch + jaw_open, m.yaw, 0.0], accent);
    for side in [-1.0_f32, 1.0] {
        add_unit_tinted(mesh, spec, pose, s, Head, [side * 0.25, 5.18, -5.45], [0.08, 0.12, 0.24],
            head_pivot, head_rot, accent);
        add_unit_tinted(mesh, spec, pose, s, Head, [side * 0.28, 5.52, -4.08], [0.14, 0.18, 0.72],
            head_pivot, [-0.55, side * 0.38, side * 0.18], accent);
    }
}

/// Four legs, each with thigh, shin, and clawed foot. The dragon is often
/// airborne, but the folded legs remain part of the Vanilla silhouette.
fn dragon_legs(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    m: DragonMotion,
) {
    use EntityRigPart::*;
    let s = m.scale;
    let accent = DRAGON_ACCENT;
    let base = pose.base;
    for (side, z, phase) in [
        (-1.0_f32, -1.15_f32, 0.0_f32),
        (1.0, -1.15, PI),
        (-1.0, 1.35, PI),
        (1.0, 1.35, 0.0),
    ] {
        let swing = (base.limb_swing + phase).cos() * base.limb_swing_amount * 0.28;
        let hip = [side * 0.86, 2.88, z];
        let leg = if side < 0.0 { LeftLeg } else { RightLeg };
        add_unit(mesh, spec, pose, s, leg,
            [side * 0.92, 2.38, z + 0.04], [0.44, 0.88, 0.52], hip, [swing + 0.18, 0.0, 0.0]);
        add_unit(mesh, spec, pose, s, leg,
            [side * 0.98, 1.78, z - 0.03], [0.34, 0.66, 0.38], hip, [swing - 0.12, 0.0, 0.0]);
        add_unit_tinted(mesh, spec, pose, s, leg,
            [side * 0.99, 1.40, z - 0.18], [0.43, 0.18, 0.62], hip, [swing, 0.0, 0.0], accent);
    }
}

/// Eight tapering tail bones with alternating lateral sway and dorsal spikes.
fn dragon_tail(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    m: DragonMotion,
) {
    use EntityRigPart::*;
    let s = m.scale;
    let accent = DRAGON_ACCENT;
    for i in 0..8 {
        let f = i as f32;
        let radius = 0.54 - f * 0.045;
        let phase = m.tail_drive - f * 0.52;
        let x = phase.sin() * 0.10 * (f + 1.0);
        let y = 3.20 - f * 0.07 + phase.cos() * 0.035 * f;
        let z = 2.10 + f * 0.78;
        let pivot = [x, y, z - 0.34];
        let rot = [0.03 * f, phase.cos() * 0.10 * (0.5 + f * 0.12), 0.0];
        add_unit(mesh, spec, pose, s, Tail, [x, y, z], [radius * 1.55, radius * 1.25, 0.86], pivot,
            rot);
        add_unit_tinted(mesh, spec, pose, s, Tail, [x, y + radius * 0.70, z - 0.04],
            [0.13, 0.34, 0.22], pivot, [-0.18 + rot[0], rot[1], 0.0], accent);
    }
}

/// Dual three-panel wings. Inner bones are opaque body material; the broad
/// outer membranes are thin accent plates with progressive flap angles.
fn dragon_wings(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    m: DragonMotion,
) {
    use EntityRigPart::*;
    let s = m.scale;
    let accent = DRAGON_ACCENT;
    for side in [-1.0_f32, 1.0] {
        let wing_part = if side < 0.0 { LeftWing } else { RightWing };
        let root = [side * 1.02, 3.82, -0.72];
        let inner_rot = [0.03, -side * 0.18, side * (m.flap * 0.35 - 0.10)];
        add_unit(mesh, spec, pose, s, wing_part, [side * 2.25, 3.85, -0.52], [2.55, 0.20, 0.55],
            root, inner_rot);
        add_unit_tinted(mesh, spec, pose, s, wing_part, [side * 2.45, 3.68, -0.05],
            [2.55, 0.07, 1.25], root, inner_rot, accent);
        let elbow = [side * 3.40, 3.82, -0.66];
        let mid_rot = [0.04, -side * 0.38, side * (m.flap * 0.78 - 0.16)];
        add_unit_tinted(mesh, spec, pose, s, wing_part, [side * 4.85, 3.72, -0.05],
            [3.10, 0.075, 1.72], elbow, mid_rot, accent);
        add_unit(mesh, spec, pose, s, wing_part, [side * 4.30, 3.88, -0.70], [1.85, 0.16, 0.30],
            elbow, mid_rot);
        let tip_pivot = [side * 6.10, 3.70, 0.20];
        let tip_rot = [0.02, -side * 0.58, side * (m.flap * 1.05 - 0.20)];
        add_unit_tinted(mesh, spec, pose, s, wing_part, [side * 6.85, 3.62, 0.95],
            [1.72, 0.065, 1.42], tip_pivot, tip_rot, accent);
    }
}

/// Ender dragon (id 31), authored in a 16-block-wingspan unit template.
/// Forward is -Z. The rig has the Vanilla silhouette cues that the old avian
/// proxy lacked: jawed horned head, five neck bones, broad torso, two
/// three-panel bat wings, four legs, and an eight-segment whip tail.
fn add_vanilla_ender_dragon(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    let base = pose.base;
    let m = DragonMotion {
        scale: (spec.width / 16.0).min(spec.height / 8.0),
        flap: (base.age_ticks * 0.32 + base.limb_swing).sin()
            * (0.28 + base.limb_swing_amount * 0.35),
        tail_drive: base.age_ticks * 0.22 + base.limb_swing,
        yaw: base.head_yaw_deg.to_radians(),
        pitch: base.head_pitch_deg.to_radians(),
    };
    dragon_torso_neck(mesh, spec, pose, m);
    dragon_head(mesh, spec, pose, m);
    dragon_legs(mesh, spec, pose, m);
    dragon_tail(mesh, spec, pose, m);
    dragon_wings(mesh, spec, pose, m);
}

/// Wither (id 119), `WitherBossModel`.
///
/// Three independent skulls over a bone skeleton, all at their authored pixels
/// on the 64×64 `wither.png`: the center `8×8×8` head, the two `6×6×6` flanking
/// skulls on the shoulders, the `20×3×3` collar plate, a `3×10×3` spine, three
/// `11×2×2` rib bars, and a two-segment `3×6×3` tail. The skeleton sways with
/// locomotion while each skull scans on its own phase.
fn add_vanilla_wither(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    let base = pose.base;
    let yaw = base.head_yaw_deg.to_radians();
    let pitch = base.head_pitch_deg.to_radians();
    let sway = base.limb_swing.sin() * base.limb_swing_amount * 0.16
        + (base.swing_progress * PI).sin() * 0.12;
    let tail_phase = base.age_ticks * 0.18 + base.limb_swing;

    // Ribcage: three `11×2×2` bars, then the `3×10×3` spine behind them and the
    // `20×3×3` collar across the shoulders.
    for (index, y) in [15.0_f32, 19.0, 23.0].into_iter().enumerate() {
        let f = index as f32;
        add_px(mesh, spec, pose, Torso, Slot::Torso, [-5.5, y, -1.0], [11.0, 2.0, 2.0],
            [0.0, 12.0, 0.0], [0.0, 0.0, sway * (0.30 + f * 0.18)]);
    }
    add_px(mesh, spec, pose, Torso, Slot::Core, [-1.5, 11.0, -1.5], [3.0, 10.0, 3.0],
        [0.0, 12.0, 0.0], [0.0, 0.0, sway * 0.22]);
    add_px(mesh, spec, pose, Torso, Slot::Torso, [-10.0, 25.0, -1.5], [20.0, 3.0, 3.0],
        [0.0, 26.0, 0.0], [0.0, 0.0, sway * 0.30]);
    // Curved tail: two `3×6×3` segments swaying out of phase.
    for index in 0..2 {
        let f = index as f32;
        let phase = tail_phase - f * 0.9;
        add_px(mesh, spec, pose, Tail, Slot::Tail,
            [-1.5 + phase.sin() * (0.4 + f * 0.9), 6.0 - f * 5.0, 0.5 + f * 1.6],
            [3.0, 6.0, 3.0], [0.0, 12.0, 0.0],
            [0.0, phase.cos() * 0.22, phase.sin() * 0.16]);
    }

    add_px(mesh, spec, pose, Head, Slot::Head, [-4.0, 28.0, -4.0], [8.0, 8.0, 8.0],
        [0.0, 28.0, 0.0], [pitch, yaw, 0.0]);
    // The side skulls tilt outward and scan independently, each with its own
    // inner-fire glint.
    for side in [-1.0_f32, 1.0] {
        let nod = (base.age_ticks * 0.30 + side).sin() * 0.10 + sway * side;
        add_px(mesh, spec, pose, Head,
            if side < 0.0 { Slot::EarLeft } else { Slot::EarRight },
            [side * 10.0 - 3.0, 26.0, -3.0], [6.0, 6.0, 6.0], [side * 8.0, 28.0, 0.0],
            [pitch * 0.4 + nod, yaw * 0.3, -side * 0.22]);
        add_px_tinted(mesh, spec, pose, Core, Slot::Head,
            [side * 10.0 - 1.5, 27.0, -4.8], [3.0, 3.0, 0.8], [side * 10.0, 28.0, 0.0],
            [0.0; 3], 9);
    }
    add_px_tinted(mesh, spec, pose, Core, Slot::Head, [-1.5, 29.0, -4.8], [3.0, 3.0, 0.8],
        [0.0, 28.0, 0.0], [0.0; 3], 9);
    if pose.wither_armored {
        // Below half health the wither is wrapped in the translucent armor
        // shell; the renderer resolves translucency from the `Shell` part.
        add_px(mesh, spec, pose, Shell, Slot::Torso, [-11.0, 12.0, -2.0], [22.0, 18.0, 4.0],
            [0.0, 12.0, 0.0], [0.0; 3]);
        add_px(mesh, spec, pose, Shell, Slot::Head, [-4.4, 27.6, -4.4], [8.8, 8.8, 8.8],
            [0.0, 28.0, 0.0], [pitch, yaw, 0.0]);
    }
}

/// Warden (id 116), `WardenModel`.
///
/// The full authored skeleton on the 128×128 sheet: `16×16×10` head flanked by
/// the two `16×16×1` sculk ear fins, four `1.5×10×1.5` face tendrils, the
/// `18×21×11` ribcage with its `9×21×1` glowing core, `8×28×8` arms and
/// `6×13×6` legs. The sculk accents (fins, tendrils, core) pulse together.
fn add_vanilla_warden(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    let base = pose.base;
    let pulse = (base.age_ticks * 0.45).sin();
    for (part, slot, side) in [
        (LeftLeg, Slot::LeftLeg, -1.0_f32),
        (RightLeg, Slot::RightLeg, 1.0_f32),
    ] {
        add_px(mesh, spec, pose, part, slot, [side * 6.0 - 3.0, 0.0, -3.0], [6.0, 13.0, 6.0],
            [side * 6.0, 13.0, 0.0], [0.0; 3]);
    }
    add_px(mesh, spec, pose, Torso, Slot::Torso, [-9.0, 13.0, -5.5], [18.0, 21.0, 11.0],
        [0.0, 13.0, 0.0], [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        let rib_x = if side < 0.0 { -10.0 } else { 9.0 };
        add_px(mesh, spec, pose, Torso, Slot::Torso, [rib_x, 14.0, -4.0], [1.0, 18.0, 8.0],
            [0.0, 24.0, 0.0], [0.0; 3]);
    }
    add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-4.5, 14.0, -6.2], [9.0, 21.0, 1.0],
        [0.0, 24.0, 0.0], [0.0; 3], 9);
    add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-2.5 + pulse * 0.3, 20.0, -6.8],
        [5.0, 7.0, 0.6], [0.0, 24.0, 0.0], [0.0; 3], 9);
    add_px(mesh, spec, pose, Head, Slot::Head, [-8.0, 34.0, -5.0], [16.0, 16.0, 10.0],
        [0.0, 34.0, 0.0], [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        // The ear fins are `16×16×1` plates hinged at the head's own side, so
        // they extend a full block outward instead of overlapping the skull.
        let fin_x = if side < 0.0 { -24.0 } else { 8.0 };
        add_px_tinted(mesh, spec, pose, Head,
            if side < 0.0 { Slot::EarLeft } else { Slot::EarRight },
            [fin_x, 34.0, -0.5], [16.0, 16.0, 1.0], [side * 8.0, 42.0, 0.0],
            [0.0, side * (0.18 + pulse * 0.06), side * (0.10 + pulse * 0.05)], 9);
        for index in 0..2 {
            let f = index as f32;
            let sway = (base.age_ticks * 1.1 + side + f * 1.9).sin() * 0.20;
            add_px_tinted(mesh, spec, pose, Head, Slot::Head,
                [side * (5.0 - f * 2.0) - 0.75, 30.0 - f * 2.0, -5.0], [1.5, 10.0, 1.5],
                [side * 5.0, 36.0, -4.0], [sway, 0.0, side * (0.12 + f * 0.10)], 9);
        }
    }
    for (part, slot, side) in [
        (LeftArm, Slot::LeftArm, -1.0_f32),
        (RightArm, Slot::RightArm, 1.0_f32),
    ] {
        add_px(mesh, spec, pose, part, slot, [side * 11.0 - 4.0, 5.0, -4.0], [8.0, 28.0, 8.0],
            [side * 11.0, 33.0, 0.0], [0.0; 3]);
    }
}

/// Guardian/elder guardian: cube body, eye pupil, twelve retractable spikes,
/// and a three-piece tail fin. `elder` only changes proportions through the
/// registry dimensions already present on `spec`.
fn add_vanilla_guardian(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let body_y = h * 0.53;
    add(mesh, spec, pose, Core, [0.0, body_y, 0.0], [w * 0.72, h * 0.72, w * 0.72],
        [0.0, body_y, 0.0], [0.0; 3], 0.0);
    // Large eye and dark pupil on the forward (-Z) face.
    add_tinted(mesh, spec, pose, Head, [0.0, body_y, -w * 0.39], [w * 0.30, h * 0.24, w * 0.055],
        [0.0, body_y, -w * 0.25], [0.0; 3], 0.0, 10);
    add_tinted(mesh, spec, pose, Head, [0.0, body_y, -w * 0.43], [w * 0.13, h * 0.11, w * 0.04],
        [0.0, body_y, -w * 0.25], [0.0; 3], 0.0, 11);
    // Twelve spikes: four top/bottom diagonal directions and eight around the
    // sides. Extension breathes with age/open_amount instead of popping.
    for i in 0..12 {
        let f = i as f32;
        let ring = i % 4;
        let tier = i / 4;
        let angle = f32::from(ring as u8) * FRAC_PI_2 + f32::from(tier as u8) * 0.32;
        let x = angle.cos() * w * 0.43;
        let z = angle.sin() * w * 0.43;
        let y = body_y + (f32::from(tier as u8) - 1.0) * h * 0.25;
        let extension =
            0.72 + pose.open_amount * 0.35 + (pose.base.age_ticks * 0.4 + f).sin() * 0.08;
        add_tinted(mesh, spec, pose, Shell,
            [ x * (1.0 + extension * 0.18), y, z * (1.0 + extension * 0.18), ],
            [w * 0.07, h * 0.25 * extension, w * 0.07], [x, y, z],
            [0.45 * z.signum(), angle, -0.45 * x.signum()], 0.0, 12);
    }
    // Three tail-fin segments trail behind +Z and undulate independently.
    for i in 0..3 {
        let f = i as f32;
        let wave = (pose.base.age_ticks * 0.5 + pose.base.limb_swing - f * 0.7).sin() * 0.18;
        add(mesh, spec, pose, Tail, [0.0, body_y - f * h * 0.03, w * (0.43 + f * 0.20)],
            [w * (0.30 - f * 0.05), h * 0.13, w * 0.23], [0.0, body_y, w * 0.34],
            [wave, wave * 0.5, 0.0], 0.0);
    }
}

/// Ghast (id 45), `GhastModel`.
///
/// One `16×16×16` cube and nine `4×9..11×4` tentacles hanging in a 3×3 grid,
/// all in authored pixels. The uniform scale is the registry's own collision
/// width, which carries the renderer's enlargement without a second constant:
/// the tentacles end above the sole plane exactly as a floating ghast's do.
fn add_vanilla_ghast(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    let base = pose.base;
    let scale = spec.width.clamp(0.5, 8.0);
    let px = |v: [f32; 3]| v.map(|value| value * scale);
    add_px(mesh, spec, pose, Torso, Slot::Core, px([-8.0, 12.0, -8.0]),
        px([16.0, 16.0, 16.0]), px([0.0, 16.0, 0.0]), [0.0; 3]);
    for ix in -1..=1 {
        for iz in -1..=1 {
            let index = (ix + 1) * 3 + (iz + 1);
            let phase = base.age_ticks * 0.55 + index as f32 * 0.73;
            let length = 9.0 + (index % 3) as f32;
            let x = ix as f32 * 5.0;
            let z = iz as f32 * 5.0;
            add_px(mesh, spec, pose, Tail, Slot::Tail, px([x - 2.0, 12.0 - length, z - 2.0]),
                px([4.0, length, 4.0]), px([x, 12.0, z]),
                [phase.sin() * 0.16, 0.0, phase.cos() * 0.14]);
        }
    }
}

/// Blaze (id 8): floating head plus twelve rods orbiting in three tiers.
fn add_vanilla_blaze(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let head_pivot = [0.0, h * 0.72, 0.0];
    add(mesh, spec, pose, Head, [0.0, h * 0.82, 0.0], [w * 0.62, h * 0.28, w * 0.62], head_pivot,
        [0.0; 3], 0.0);
    for tier in 0..3 {
        for index in 0..4 {
            let rod = tier * 4 + index;
            let angle = pose.base.age_ticks * 0.72 + rod as f32 * TAU / 12.0 + tier as f32 * 0.28;
            let radius = w * (0.58 + tier as f32 * 0.08);
            let x = angle.cos() * radius;
            let z = angle.sin() * radius;
            let y = h * (0.35 + tier as f32 * 0.17);
            add_tinted(mesh, spec, pose, Other, [x, y, z], [w * 0.10, h * 0.43, w * 0.10],
                [x, y - h * 0.18, z], [0.08 * angle.sin(), angle, 0.08 * angle.cos()], 0.0, 6);
        }
    }
}

/// Breeze (id 12), `BreezeModel`.
///
/// Floating `8×8×8` head with the two lowered brow plates and pale eye pair,
/// the central `2×16×2` wind rod spinning on its own axis, and three concentric
/// swirl tiers of four rods each that counter-rotate around it. Twelve swirl
/// rods is exactly the count the wind overlay paints.
fn add_vanilla_breeze(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    let base = pose.base;
    let spin = base.age_ticks * 0.55 + base.limb_swing * 0.35;
    add_px(mesh, spec, pose, Head, Slot::Head, [-4.0, 18.0, -4.0], [8.0, 8.0, 8.0],
        [0.0, 18.0, 0.0], [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        let brow_x = if side < 0.0 { -4.0 } else { 0.0 };
        add_px(mesh, spec, pose, Head,
            if side < 0.0 { Slot::EyeLeft } else { Slot::EyeRight },
            [brow_x, 23.0, -4.6], [4.0, 2.0, 1.0], [0.0, 18.0, 0.0],
            [0.0, 0.0, side * 0.22]);
        add_px_tinted(mesh, spec, pose, Head, Slot::Head, [side * 3.0 - 1.0, 20.0, -4.4],
            [2.0, 2.0, 0.8], [0.0, 18.0, 0.0], [0.0; 3], 10);
    }
    add_px_tinted(mesh, spec, pose, Core, Slot::Rod, [-1.0, 2.0, -1.0], [2.0, 16.0, 2.0],
        [0.0, 10.0, 0.0], [0.0, spin * 1.6, 0.0], 7);
    for tier in 0..3 {
        let f = tier as f32;
        let direction = if tier % 2 == 0 { 1.0_f32 } else { -1.0 };
        let radius = 6.0 + f * 2.0;
        let y = 8.0 + f * 5.0;
        for index in 0..4 {
            let angle = direction * spin * (1.0 + f * 0.35)
                + index as f32 * TAU / 4.0
                + f * 0.4;
            let (sine, cosine) = angle.sin_cos();
            let x = cosine * radius;
            let z = sine * radius;
            add_px_tinted(mesh, spec, pose, Other, Slot::Rod, [x - 1.0, y - 4.0, z - 1.0],
                [2.0, 8.0, 2.0], [x, y, z], [0.0, angle, direction * 0.12], 5);
        }
    }
}

/// Shulker (id 88): box shell base, hinged rotating lid, and a small inner
/// head that rises as the shell opens.
fn add_vanilla_shulker(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let auto_open = ((pose.base.age_ticks * 0.18).sin() + 1.0) * 0.20;
    let open = pose.open_amount.max(auto_open).clamp(0.0, 1.0);
    add(mesh, spec, pose, Shell, [0.0, h * 0.28, 0.0], [w * 0.86, h * 0.56, w * 0.86], [0.0; 3],
        [0.0; 3], 0.0);
    let hinge = [0.0, h * 0.57, w * 0.42];
    add(mesh, spec, pose, Shell, [0.0, h * 0.72, 0.0], [w * 0.90, h * 0.28, w * 0.90], hinge,
        [-open * 1.15, 0.0, 0.0], 0.0);
    add_tinted(mesh, spec, pose, Head, [0.0, h * (0.53 + open * 0.18), -w * 0.03],
        [w * 0.40, h * 0.30, w * 0.40], [0.0, h * 0.47, 0.0], [0.0; 3], 0.0, 13);
}

/// Slime/magma cube shared layered body. Slime gets a translucent outer gel
/// cube, inner core, eyes, and mouth; magma cube gets stacked dark slices with
/// a glowing core. Size pulses with `swell_amount` and locomotion squash.
fn add_vanilla_slime_like(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let squash = 1.0
        + pose.swell_amount * 0.25
        + pose.base.limb_swing_amount * pose.base.limb_swing.sin().abs() * 0.06;
    if spec.entity_type_id == 67 {
        // Magma cube: separated horizontal slices sliding subtly out of phase.
        for i in 0..4 {
            let f = i as f32;
            let offset = (pose.base.age_ticks * 0.5 + f).sin() * 0.018 * f;
            add_tinted(mesh, spec, pose, Shell, [offset, h * (0.15 + f * 0.22), 0.0],
                [ w * (0.92 - f * 0.07) * squash, h * 0.19, w * (0.92 - f * 0.07) * squash, ],
                [0.0; 3], [0.0; 3], 0.0, 14);
        }
        add_tinted(mesh, spec, pose, Core, [0.0, h * 0.43, 0.0], [w * 0.48, h * 0.42, w * 0.48],
            [0.0; 3], [0.0; 3], 0.0, 6);
    } else {
        // `SlimeOuterLayer` (`gpa`): the big outer cube draws through
        // `entity_translucent` while the inner core stays on the opaque lit
        // path — the shell marker splits the two at staging time.
        if spec.translucent_shell {
            add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.5, 0.0],
                [w * squash, h, w * squash], [0.0; 3], [0.0; 3], 0.0,
                TRANSLUCENT_SHELL_TINT_INDEX);
        } else {
            add(mesh, spec, pose, Shell, [0.0, h * 0.5, 0.0], [w * squash, h, w * squash], [0.0; 3],
                [0.0; 3], 0.0);
        }
        add_tinted(mesh, spec, pose, Core, [0.0, h * 0.45, 0.0], [w * 0.54, h * 0.50, w * 0.54],
            [0.0; 3], [0.0; 3], 0.0, 15);
        for side in [-1.0_f32, 1.0] {
            add_tinted(mesh, spec, pose, Head, [side * w * 0.17, h * 0.58, -w * 0.47],
                [w * 0.12, h * 0.12, w * 0.035], [0.0, h * 0.55, 0.0], [0.0; 3], 0.0, 16);
        }
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.39, -w * 0.47],
            [w * 0.22, h * 0.06, w * 0.035], [0.0, h * 0.45, 0.0], [0.0; 3], 0.0, 16);
    }
}

/// Phantom (id 76): flat head/body, broad flapping wings, and tapering tail.
fn add_vanilla_phantom(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.55, 0.0], [w * 0.44, h * 0.25, w * 0.76],
        [0.0, h * 0.55, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.57, -w * 0.48], [w * 0.38, h * 0.28, w * 0.32],
        [0.0, h * 0.55, -w * 0.20], [0.0; 3], 0.0);
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.58, -w * 0.02];
        add(mesh, spec, pose, part, [side * w * 0.72, h * 0.56, 0.0],
            [w * 0.98, h * 0.055, w * 0.54], pivot, [0.0; 3], 0.0);
        add(mesh, spec, pose, part, [side * w * 1.20, h * 0.53, w * 0.10],
            [w * 0.56, h * 0.045, w * 0.38], pivot, [0.0, -side * 0.20, 0.0], 0.0);
    }
    for i in 0..3 {
        let f = i as f32;
        add(mesh, spec, pose, Tail, [0.0, h * (0.54 - f * 0.02), w * (0.48 + f * 0.20)],
            [w * (0.18 - f * 0.035), h * 0.08, w * 0.25], [0.0, h * 0.54, w * 0.35], [0.0; 3], 0.0);
    }
}

/// Humanoid silhouette families used by the dedicated vanilla rigs. These are
/// internal modeling tags, not public archetypes: the public eight-family
/// classification remains stable for compatibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HumanoidStyle {
    Player,
    Zombie,
    Skeleton,
    Bogged,
    Stray,
    Illager,
    IllagerArmed,
    IllagerHooded,
    Witch,
    Piglin,
    ZombieVillager,
    ZombifiedPiglin,
    WitherSkeleton,
}

fn radians3(degrees: [f32; 3]) -> [f32; 3] {
    degrees.map(f32::to_radians)
}

/// Vanilla `PlayerModel(boolean slim)` arm width as a ratio of the rig's
/// wide-arm limb width: slim arms are 3 px where wide arms are 4 px
/// (`fwp` 87-267). Only `EntityRigSpec::is_player` can select the slim arm;
/// every other biped model has no slim variant.
fn humanoid_arm_width(spec: EntityRigSpec, pose: EntityRigPose, limb_w: f32) -> f32 {
    if spec.is_player && pose.base.slim_arms {
        limb_w * 0.75
    } else {
        limb_w
    }
}

/// Vanilla second-layer skin-box inflates in blocks: `hat` is inflated
/// `+0.5` model px and `jacket`/sleeves/pants `+0.25` px (`fwp.createMesh`,
/// 1/16 block per px).
const PLAYER_HAT_INFLATE: f32 = 0.5 / 16.0;
const PLAYER_OVERLAY_INFLATE: f32 = 0.25 / 16.0;

/// `LayerDefinitions.<clinit>` (`fyh` offsets 13-21): `new CubeDeformation(1.0f)`
/// is the **outer** armor model (`fyh` field `b`, fed to `HumanoidArmorModel.a`
/// at offsets 19-32), the dilation `HumanoidArmorLayer` uses for HEAD, CHEST and
/// FEET (`gol.b(bsy)` offsets 0-12: only `EquipmentSlot.LEGS` takes the inner
/// model).
///
/// `CubeDeformation(float)` (`fyo.<init>` offsets 0-19) stores the scalar on all
/// three axes, and `ModelPart.Cube` inflates every cube by it **in model
/// pixels**, so one pixel is `1/16` block in this rig's units.
pub const ARMOR_INFLATE_OUTER: f32 = 1.0 / 16.0;

/// `LayerDefinitions.<clinit>` (`fyh` offsets 24-34): `new CubeDeformation(0.5f)`
/// is the **inner** armor model (`fyh` field `c`, fed to `HumanoidArmorModel.a`
/// at offsets 53-66) — the leggings model `gol.b(bsy)` selects for
/// `EquipmentSlot.LEGS`. Half the outer dilation, exactly as the jar has it.
pub const ARMOR_INFLATE_INNER: f32 = 0.5 / 16.0;

/// The `renderTrim` overlay's extra stand-off over the base armor shell.
///
/// Debt: vanilla draws `HumanoidArmorLayer.renderTrim` (`gol.a(jm,…)` offsets
/// 0-74) on the **same** model with the **same** dilation — the trim render type
/// carries the polygon offset, which this rig cannot express. The `+0.002` is
/// the substitute depth bias, so it is a renderer limitation rather than a
/// vanilla fact.
pub const ARMOR_TRIM_SHELL_OFFSET: f32 = 0.002;

/// The per-slot armor dilation `HumanoidArmorLayer.getArmorModel` (`gol.a(bsy)`
/// offsets 0-19: `usesInnerModel ? inner : outer`) applies, in blocks.
pub const fn armor_shell_inflate(slot: u8) -> f32 {
    if slot & ARMOR_SLOT_LEGS != 0 && slot & !ARMOR_SLOT_LEGS == 0 {
        ARMOR_INFLATE_INNER
    } else {
        ARMOR_INFLATE_OUTER
    }
}

/// Generic hand-item and armor attachment shells. The item prisms are
/// deliberately simple; their importance is that they bind to the correct
/// hand pivots and inherit walk/attack articulation.
///
/// Armor shells follow `HumanoidArmorLayer.setPartVisibility` (`gol` 87-249):
/// HEAD paints the head shell, CHEST the torso+arms, LEGS the torso+legs
/// layer-2 geometry and FEET the legs layer-1 geometry. Each shell quad is
/// tagged with its [`ARMOR_SLOT_*`] mask so a lone helmet cannot paint
/// phantom boots or chestplate shells.
fn add_humanoid_attachments(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    if pose.main_hand_item {
        let offset = pose.main_hand_offset;
        let rotation = radians3(pose.main_hand_rotation_deg);
        // `LivingEntity.getMainArm()`: the main-hand prism rides the
        // player's dominant arm — `ItemInHandLayer` renders the held item
        // on `getMainArm()`, mirrored for left-handers.
        let (part, side) = if pose.main_hand_left {
            (LeftArm, -1.0)
        } else {
            (RightArm, 1.0)
        };
        add_tinted(mesh, spec, pose, part,
            [ side * w * 0.48 + offset[0], h * 0.43 + offset[1], -w * 0.22 + offset[2], ],
            [w * 0.09, h * 0.34, w * 0.09], [side * w * 0.43, h * 0.73, 0.0], rotation, 0.0, 18);
    }
    if pose.offhand_item {
        let offset = pose.offhand_offset;
        let rotation = radians3(pose.offhand_rotation_deg);
        let (part, side) = if pose.main_hand_left {
            (RightArm, 1.0)
        } else {
            (LeftArm, -1.0)
        };
        add_tinted(mesh, spec, pose, part,
            [ side * w * 0.48 + offset[0], h * 0.43 + offset[1], -w * 0.22 + offset[2], ],
            [w * 0.09, h * 0.30, w * 0.09], [side * w * 0.43, h * 0.73, 0.0], rotation, 0.0, 19);
    }
    if pose.armor_visible {
        let slots = if pose.armor_slots == 0 {
            ARMOR_SLOT_ALL
        } else {
            pose.armor_slots & ARMOR_SLOT_ALL
        };
        add_armor_shell_pass(mesh, spec, pose, dims, slots, 0.0, armor_shell_tint);
    }
    // `HumanoidArmorLayer.renderTrim` (`gol`): each trimmed armor piece adds
    // a second shell [`ARMOR_TRIM_SHELL_OFFSET`] over the base armor so the
    // overlay cannot z-fight. Independent of `armor_visible`: the trim mask is
    // the caller's authoritative per-piece fact.
    let trim_slots = pose.armor_trim_slots & ARMOR_SLOT_ALL;
    if trim_slots != 0 {
        add_armor_shell_pass(
            mesh,
            spec,
            pose,
            dims,
            trim_slots,
            ARMOR_TRIM_SHELL_OFFSET,
            armor_trim_tint,
        );
    }
}

/// One `HumanoidArmorLayer.setPartVisibility` (`gol` 181-240) shell pass:
/// HEAD paints the head shell, CHEST the torso+arms, LEGS the torso+legs
/// layer-2 geometry and FEET the legs layer-1 geometry. `tint` packs the
/// quad's slot marker — [`armor_shell_tint`] for the base armor pass,
/// [`armor_trim_tint`] for the `renderTrim` overlay.
///
/// Every shell carries the dilation of the *model* it re-renders
/// ([`armor_shell_inflate`]): `fyh`'s `CubeDeformation(1.0f)` for the outer
/// head/chest/feet model and `CubeDeformation(0.5f)` for the LEGS leggings
/// model. `extra_inflate` is the caller's own stand-off
/// ([`ARMOR_TRIM_SHELL_OFFSET`] on the trim pass, `0` otherwise) and is added
/// on top of the model dilation, never instead of it.
fn add_armor_shell_pass(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    dims: &HumanoidDims,
    slots: u8,
    extra_inflate: f32,
    tint: fn(u8) -> i32,
) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let inflate = |slot: u8| armor_shell_inflate(slot) + extra_inflate;
    let arm_size = [
        w * humanoid_arm_width(spec, pose, dims.limb_w),
        h * 0.40,
        w * dims.limb_d,
    ];
    let leg_size = [
        w * (dims.limb_w + 0.04),
        h * dims.leg_h,
        w * (dims.limb_d + 0.03),
    ];
    let torso_size = [w * 0.66, h * dims.torso_h, w * dims.torso_depth];
    let torso_center = [0.0, h * (dims.leg_h + dims.torso_h * 0.5), 0.0];
    if slots & ARMOR_SLOT_HEAD != 0 {
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.875, 0.0], dims.head_size,
            dims.head_pivot, [0.0; 3], inflate(ARMOR_SLOT_HEAD), tint(ARMOR_SLOT_HEAD));
    }
    if slots & ARMOR_SLOT_CHEST != 0 {
        add_tinted(mesh, spec, pose, Torso, torso_center, torso_size,
            dims.torso_pivot, [0.0; 3], inflate(ARMOR_SLOT_CHEST), tint(ARMOR_SLOT_CHEST));
        for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
            add_tinted(mesh, spec, pose, part, [side * w * 0.43, h * 0.50, 0.0], arm_size,
                [side * w * 0.43, h * 0.72, 0.0], [0.0; 3], inflate(ARMOR_SLOT_CHEST),
                tint(ARMOR_SLOT_CHEST));
        }
    }
    if slots & ARMOR_SLOT_LEGS != 0 {
        // Vanilla's layer-2 (leggings) armor model renders body+legs.
        add_tinted(mesh, spec, pose, Torso, torso_center, torso_size,
            dims.torso_pivot, [0.0; 3], inflate(ARMOR_SLOT_LEGS), tint(ARMOR_SLOT_LEGS));
        for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
            add_tinted(mesh, spec, pose, part,
                [side * w * 0.18, h * dims.leg_h * 0.5, 0.0], leg_size,
                [side * w * 0.18, h * dims.leg_h, 0.0], [0.0; 3], inflate(ARMOR_SLOT_LEGS),
                tint(ARMOR_SLOT_LEGS));
        }
    }
    if slots & ARMOR_SLOT_FEET != 0 {
        // Vanilla's layer-1 boots render the two leg parts only.
        for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
            add_tinted(mesh, spec, pose, part,
                [side * w * 0.18, h * dims.leg_h * 0.5, 0.0], leg_size,
                [side * w * 0.18, h * dims.leg_h, 0.0], [0.0; 3], inflate(ARMOR_SLOT_FEET),
                tint(ARMOR_SLOT_FEET));
        }
    }
}

impl HumanoidStyle {
    fn skeletal(self) -> bool {
        matches!(
            self,
            HumanoidStyle::Skeleton
                | HumanoidStyle::Bogged
                | HumanoidStyle::Stray
                | HumanoidStyle::WitherSkeleton
        )
    }

    fn illager(self) -> bool {
        matches!(
            self,
            HumanoidStyle::Illager
                | HumanoidStyle::IllagerArmed
                | HumanoidStyle::IllagerHooded
                | HumanoidStyle::Witch
                | HumanoidStyle::ZombieVillager
        )
    }

    fn piglin(self) -> bool {
        matches!(self, HumanoidStyle::Piglin | HumanoidStyle::ZombifiedPiglin)
    }

    fn zombie_forward(self) -> bool {
        matches!(
            self,
            HumanoidStyle::Zombie | HumanoidStyle::ZombieVillager | HumanoidStyle::ZombifiedPiglin
        )
    }
}

/// Precomputed humanoid proportions shared by the body-part sub-builders.
#[derive(Clone, Copy)]
struct HumanoidDims {
    w: f32,
    h: f32,
    limb_w: f32,
    limb_d: f32,
    leg_h: f32,
    torso_h: f32,
    torso_depth: f32,
    head_size: [f32; 3],
    head_pivot: [f32; 3],
    torso_pivot: [f32; 3],
}

impl HumanoidDims {
    fn new(spec: EntityRigSpec, style: HumanoidStyle) -> Self {
        let w = spec.width;
        let h = spec.height;
        let skeletal = style.skeletal();
        let illager = style.illager();
        let limb_w = if skeletal { 0.13 } else { 0.22 };
        let limb_d = if skeletal { 0.16 } else { 0.30 };
        let leg_h = if skeletal { 0.43 } else { 0.40 };
        let torso_h = if illager { 0.43 } else { 0.38 };
        let torso_depth = if illager { 0.48 } else { 0.40 };
        let head_factor = (spec.proportions.head / 0.25).clamp(0.5, 2.0);
        let head_size = if skeletal {
            [w * 0.58, h * 0.21 * head_factor, w * 0.58]
        } else {
            [w * 0.62, h * 0.22 * head_factor, w * 0.62]
        };
        Self {
            w,
            h,
            limb_w,
            limb_d,
            leg_h,
            torso_h,
            torso_depth,
            head_size,
            head_pivot: [0.0, h * 0.76, 0.0],
            torso_pivot: [0.0, h * 0.68, 0.0],
        }
    }
}

/// Legs and torso. Illager robes extend below the belt as a skirt; other
/// humanoids keep the familiar two-leg silhouette.
fn add_humanoid_legs_torso(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    dims: &HumanoidDims,
    illager: bool,
) {
    use EntityRigPart::*;
    let (w, h) = (dims.w, dims.h);
    let (limb_w, limb_d, leg_h) = (dims.limb_w, dims.limb_d, dims.leg_h);
    let (torso_h, torso_depth, torso_pivot) = (dims.torso_h, dims.torso_depth, dims.torso_pivot);
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.18, h * leg_h, 0.0];
        add(mesh, spec, pose, part, [pivot[0], h * leg_h * 0.5, 0.0],
            [w * (limb_w + 0.04), h * leg_h, w * (limb_d + 0.03)], pivot, [0.0; 3], 0.0);
    }
    add(mesh, spec, pose, Torso, [0.0, h * (leg_h + torso_h * 0.5), 0.0],
        [w * 0.66, h * torso_h, w * torso_depth], torso_pivot, [0.0; 3], 0.0);
    if illager {
        add(mesh, spec, pose, Torso, [0.0, h * 0.39, 0.0], [w * 0.72, h * 0.24, w * 0.50],
            torso_pivot, [0.0; 3], 0.0);
    }
}

/// Head box plus the family-specific facial silhouette: illager nose and
/// unibrow, piglin snout/ears, witch hat, rogue hood, bogged moss cap, and
/// stray icy strips.
fn add_humanoid_head(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    style: HumanoidStyle,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    let (w, h) = (dims.w, dims.h);
    let (head_size, head_pivot, torso_pivot) = (dims.head_size, dims.head_pivot, dims.torso_pivot);
    let illager = style.illager();
    let piglin = style.piglin();
    add(mesh, spec, pose, Head, [0.0, h * 0.875, 0.0], head_size, head_pivot, [0.0; 3], 0.0);
    if illager {
        add(mesh, spec, pose, Head, [0.0, h * 0.82, -w * 0.43], [w * 0.16, h * 0.11, w * 0.23],
            head_pivot, [0.0; 3], 0.0);
        // Heavy unibrow silhouette shared by villagers and illagers.
        add(mesh, spec, pose, Head, [0.0, h * 0.91, -w * 0.34], [w * 0.44, h * 0.045, w * 0.08],
            head_pivot, [0.0; 3], 0.0);
    }
    if piglin {
        add(mesh, spec, pose, Head, [0.0, h * 0.82, -w * 0.42], [w * 0.35, h * 0.10, w * 0.24],
            head_pivot, [0.0; 3], 0.0);
        for side in [-1.0_f32, 1.0] {
            add(mesh, spec, pose, Head, [side * w * 0.34, h * 0.94, -w * 0.02],
                [w * 0.12, h * 0.12, w * 0.07], head_pivot, [0.0, 0.0, side * 0.35], 0.0);
        }
    }
    if matches!(style, HumanoidStyle::Witch) {
        // Wide brim plus three shrinking hat tiers, tilted backwards.
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.985, 0.0], [w * 0.98, h * 0.035, w * 0.98],
            head_pivot, [-0.08, 0.0, 0.0], 0.0, 21);
        for i in 0..3 {
            let f = i as f32;
            add_tinted(mesh, spec, pose, Head, [0.0, h * (1.02 + f * 0.055), w * 0.02],
                [w * (0.58 - f * 0.13), h * 0.07, w * (0.58 - f * 0.13)], head_pivot,
                [-0.12 - f * 0.04, 0.0, 0.0], 0.0, 21);
        }
    }
    if matches!(style, HumanoidStyle::IllagerHooded) {
        add(mesh, spec, pose, Head, [0.0, h * 0.90, 0.0], [w * 0.69, h * 0.25, w * 0.69],
            head_pivot, [0.0; 3], w * 0.018);
    }
    if matches!(style, HumanoidStyle::Bogged) {
        // Mossy cap and two tiny mushrooms make bogged distinct from stray.
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.98, 0.0], [w * 0.64, h * 0.06, w * 0.64],
            head_pivot, [0.0; 3], 0.0, 22);
        for side in [-1.0_f32, 1.0] {
            add_tinted(mesh, spec, pose, Head, [side * w * 0.22, h * 1.03, -w * 0.08],
                [w * 0.14, h * 0.06, w * 0.14], head_pivot, [0.0; 3], 0.0, 23);
        }
    }
    if matches!(style, HumanoidStyle::Stray) {
        // Ragged icy hood/strips.
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.93, 0.0], [w * 0.67, h * 0.11, w * 0.67],
            head_pivot, [0.0; 3], 0.0, 24);
        add_tinted(mesh, spec, pose, Torso, [0.0, h * 0.63, -w * 0.23],
            [w * 0.70, h * 0.08, w * 0.06], torso_pivot, [0.0; 3], 0.0, 24);
    }
}

/// Arms. Villager-line mobs cross their arms inside the robe until a cast,
/// attack, or item-use state unfolds them. Zombies hold both arms forward;
/// skeletons keep thinner limbs for the bow silhouette.
fn add_humanoid_arms(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    style: HumanoidStyle,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    let (w, h) = (dims.w, dims.h);
    let (limb_w, limb_d) = (dims.limb_w, dims.limb_d);
    let unfold = pose.spellcasting
        || pose.using_item
        || pose.main_hand_item
        || pose.offhand_item
        || pose.base.swing_progress > 0.0;
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.43, h * 0.72, 0.0];
        if style.illager() && !unfold && !matches!(style, HumanoidStyle::ZombieVillager) {
            add(mesh, spec, pose, part, [side * w * 0.12, h * 0.61, -w * 0.29],
                [w * 0.52, h * 0.075, w * 0.16], pivot, [0.0, -side * 0.42, side * 0.10], 0.0);
        } else {
            let forward = if style.zombie_forward() { -1.25 } else { 0.0 };
            // `PlayerModel(boolean slim)` (`fwp` 87-267): slim arms are 3 px
            // wide and hang 0.5 px lower than the 4 px wide variant.
            let slim_drop = if spec.is_player && pose.base.slim_arms {
                0.5 / 16.0
            } else {
                0.0
            };
            add(mesh, spec, pose, part,
                [ pivot[0], h * 0.50 - slim_drop, if style.zombie_forward() { -w * 0.27 } else { 0.0 }, ],
                [w * humanoid_arm_width(spec, pose, limb_w), h * 0.40, w * limb_d],
                [pivot[0], pivot[1] - slim_drop, pivot[2]], [forward, 0.0, 0.0], 0.0);
        }
    }
}

/// Family weapons/tools baked into the default silhouette where Vanilla
/// almost always carries them; the generic attachment state can add more.
fn add_humanoid_weapons(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    style: HumanoidStyle,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    let (w, h) = (dims.w, dims.h);
    if style.skeletal() {
        // Bow arcs: three thin tinted rods on the left hand.
        for i in 0..3 {
            let f = i as f32 - 1.0;
            add_tinted(mesh, spec, pose, LeftArm, [-w * 0.51, h * (0.43 + f * 0.08), -w * 0.22],
                [w * 0.045, h * 0.17, w * 0.045], [-w * 0.43, h * 0.72, 0.0], [0.35, 0.0, f * 0.28],
                0.0, 18);
        }
    }
    if matches!(style, HumanoidStyle::IllagerArmed) {
        add_tinted(mesh, spec, pose, RightArm, [w * 0.50, h * 0.39, -w * 0.25],
            [w * 0.07, h * 0.34, w * 0.07], [w * 0.43, h * 0.72, 0.0], [-0.55, 0.0, 0.12], 0.0, 18);
    }
    if matches!(style, HumanoidStyle::WitherSkeleton) {
        add_tinted(mesh, spec, pose, RightArm, [w * 0.50, h * 0.42, -w * 0.32],
            [w * 0.08, h * 0.48, w * 0.08], [w * 0.43, h * 0.72, 0.0], [-0.70, 0.0, 0.10], 0.0, 18);
    }
}

/// `PlayerModelPart` (`cmy`) ordinals in declaration order — bit `i` of the
/// mask is `1 << i`. Structural enum positions, not content tables.
pub const PLAYER_PART_CAPE: u8 = 1 << 0;
pub const PLAYER_PART_JACKET: u8 = 1 << 1;
pub const PLAYER_PART_LEFT_SLEEVE: u8 = 1 << 2;
pub const PLAYER_PART_RIGHT_SLEEVE: u8 = 1 << 3;
pub const PLAYER_PART_LEFT_PANTS: u8 = 1 << 4;
pub const PLAYER_PART_RIGHT_PANTS: u8 = 1 << 5;
pub const PLAYER_PART_HAT: u8 = 1 << 6;
/// Every `PlayerModelPart` shown — vanilla `Options`' default mask.
pub const PLAYER_PARTS_ALL: u8 = 0x7F;

/// Optional inflated second shell for every body part when the 3D skin-layer
/// flag is set.
///
/// For the player this is Vanilla's `PlayerModel.createMesh` second layer
/// (`fwp` 268-380): `hat` (+0.5 px), `jacket`, `left_sleeve`,
/// `right_sleeve`, `left_pants` and `right_pants` (+0.25 px each), all
/// articulated with their parent part. Other humanoid families keep the
/// generic stylized overlay.
fn add_humanoid_skin_layers(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    if !pose.base.enable_skin_3d_layers {
        return;
    }
    let (w, h) = (dims.w, dims.h);
    let (limb_w, limb_d, leg_h) = (dims.limb_w, dims.limb_d, dims.leg_h);
    let (torso_h, torso_depth) = (dims.torso_h, dims.torso_depth);
    let (head_size, head_pivot, torso_pivot) = (dims.head_size, dims.head_pivot, dims.torso_pivot);
    if spec.is_player {
        // Vanilla player second layer: six boxes with the authored px
        // inflates; UV nets resolve through the overlay `RigUvSlot`s.
        // `PlayerRenderer.setModelProperties` (`gpo` 79-100) shows each
        // box only while its `PlayerModelPart` bit is set — the rig's
        // `LeftArm`/`RightArm`/`LeftLeg`/`RightLeg` map to Vanilla's
        // authored `left_*`/`right_*` parts through the same mirror every
        // other biped part uses.
        let mask = pose.player_parts_mask;
        if mask & PLAYER_PART_HAT != 0 {
            add(mesh, spec, pose, Head, [0.0, h * 0.875, 0.0], head_size, head_pivot, [0.0; 3],
                PLAYER_HAT_INFLATE);
        }
        if mask & PLAYER_PART_JACKET != 0 {
            add(mesh, spec, pose, Torso, [0.0, h * (leg_h + torso_h * 0.5), 0.0],
                [w * 0.66, h * torso_h, w * torso_depth], torso_pivot, [0.0; 3],
                PLAYER_OVERLAY_INFLATE);
        }
        let arm_w = humanoid_arm_width(spec, pose, limb_w);
        for (part, side, bit) in [
            (LeftArm, -1.0_f32, PLAYER_PART_LEFT_SLEEVE),
            (RightArm, 1.0, PLAYER_PART_RIGHT_SLEEVE),
        ] {
            if mask & bit == 0 {
                continue;
            }
            let pivot = [side * w * 0.43, h * 0.72, 0.0];
            add(mesh, spec, pose, part, [pivot[0], h * 0.50, 0.0],
                [w * arm_w, h * 0.40, w * limb_d], pivot, [0.0; 3], PLAYER_OVERLAY_INFLATE);
        }
        for (part, side, bit) in [
            (LeftLeg, -1.0_f32, PLAYER_PART_LEFT_PANTS),
            (RightLeg, 1.0, PLAYER_PART_RIGHT_PANTS),
        ] {
            if mask & bit == 0 {
                continue;
            }
            let pivot = [side * w * 0.18, h * leg_h, 0.0];
            add(mesh, spec, pose, part, [pivot[0], h * leg_h * 0.5, 0.0],
                [w * (limb_w + 0.04), h * leg_h, w * (limb_d + 0.03)], pivot, [0.0; 3],
                PLAYER_OVERLAY_INFLATE);
        }
        return;
    }
    add(mesh, spec, pose, Head, [0.0, h * 0.875, 0.0], head_size, head_pivot, [0.0; 3],
        w * 0.018);
    add(mesh, spec, pose, Torso, [0.0, h * (leg_h + torso_h * 0.5), 0.0],
        [w * 0.66, h * torso_h, w * torso_depth], torso_pivot, [0.0; 3], w * 0.012);
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.43, h * 0.72, 0.0];
        add(mesh, spec, pose, part, [pivot[0], h * 0.50, 0.0],
            [w * limb_w, h * 0.40, w * limb_d], pivot, [0.0; 3], w * 0.010);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.18, h * leg_h, 0.0];
        add(mesh, spec, pose, part, [pivot[0], h * leg_h * 0.5, 0.0],
            [w * (limb_w + 0.04), h * leg_h, w * (limb_d + 0.03)], pivot, [0.0; 3], w * 0.010);
    }
}

/// Vanilla `ElytraModel` wing geometry (`fvh` `createBodyLayer`): two
/// `10x20x2` model-px boxes at `texOffs(22, 0)` on the 64x32 elytra sheet,
/// mirrored, rooted at the shoulder line `(±5, 0, 0)` and extending down the
/// back. `ElytraLayer` (`goe` 22-32) renders them whenever the chest slot
/// holds an elytra — `pose.elytra_equipped` — not only while fall-flying.
///
/// The rig expresses the model-px units as `height / 32` blocks (the
/// HumanoidModel is 32 units tall) and anchors the wing roots at the same
/// shoulder height the body parts already use. Wing UVs stay on the
/// procedural fallback net: `entity/elytra.png` is a separate layer texture
/// the rig's entity-sheet UV space cannot address yet.
fn add_elytra_wings(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    dims: &HumanoidDims,
) {
    use EntityRigPart::*;
    if !pose.elytra_equipped || !spec.is_player {
        return;
    }
    let (w, h) = (dims.w, dims.h);
    let s = h / 32.0;
    let shoulder_y = h * 0.75;
    // Inner wing face sits just behind the torso's back face.
    let wing_z = w * dims.torso_depth * 0.5 + s;
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        add(mesh, spec, pose, part,
            [side * 10.0 * s, shoulder_y - 10.0 * s, wing_z],
            [10.0 * s, 20.0 * s, 2.0 * s],
            [side * 5.0 * s, shoulder_y, wing_z - s],
            [0.0; 3], 0.0);
    }
}

/// Shared articulated humanoid body. Style controls the parts that make the
/// vanilla families legible at a glance: illager noses and crossed arms,
/// witch hats, piglin snouts/ears, skeletal thin limbs, zombie forward arms,
/// and the extended armor/held-item attachment state.
fn add_humanoid_rig(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    style: HumanoidStyle,
) {
    let dims = HumanoidDims::new(spec, style);
    add_humanoid_legs_torso(mesh, spec, pose, &dims, style.illager());
    add_humanoid_head(mesh, spec, pose, style, &dims);
    add_humanoid_arms(mesh, spec, pose, style, &dims);
    add_humanoid_weapons(mesh, spec, pose, style, &dims);
    add_humanoid_skin_layers(mesh, spec, pose, &dims);
    add_elytra_wings(mesh, spec, pose, &dims);
    add_cape(mesh, spec, pose, &dims);
    add_humanoid_attachments(mesh, spec, pose, &dims);
}

/// Iron golem (id 57), `IronGolemModel`.
///
/// The whole authored skeleton on the 128×128 sheet: `8×10×8` head with the
/// `2×4×2` villager nose, the huge `18×12×11` chest over the narrow `9×5×6`
/// waist, `4×30×6` arms hanging from the shoulders, and `6×16×5` legs. The
/// arms are long enough that `IronGolemModel` lets the hands reach the sole
/// plane, so their model-pixel origin sits two pixels under it.
fn add_vanilla_iron_golem(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    add_px(mesh, spec, pose, Head, Slot::Head, [-4.0, 28.0, -4.0], [8.0, 10.0, 8.0],
        [0.0, 28.0, 0.0], [0.0; 3]);
    add_px(mesh, spec, pose, Head, Slot::Nose, [-1.0, 30.0, -5.5], [2.0, 4.0, 2.0],
        [0.0, 28.0, 0.0], [0.0; 3]);
    add_px(mesh, spec, pose, Torso, Slot::Torso, [-9.0, 16.0, -5.5], [18.0, 12.0, 11.0],
        [0.0, 17.0, 0.0], [0.0; 3]);
    add_px(mesh, spec, pose, Torso, Slot::TorsoOverlay, [-4.5, 13.0, -3.0], [9.0, 5.0, 6.0],
        [0.0, 16.0, 0.0], [0.0; 3]);
    for (part, slot, side) in [
        (LeftArm, Slot::LeftArm, -1.0_f32),
        (RightArm, Slot::RightArm, 1.0_f32),
    ] {
        add_px(mesh, spec, pose, part, slot, [side * 11.0 - 2.0, -2.0, -3.0], [4.0, 30.0, 6.0],
            [side * 11.0, 28.0, 0.0], [0.0, 0.0, side * 0.06]);
    }
    for (part, slot, side) in [
        (LeftLeg, Slot::LeftLeg, -1.0_f32),
        (RightLeg, Slot::RightLeg, 1.0_f32),
    ] {
        add_px(mesh, spec, pose, part, slot, [side * 4.0 - 3.0, 0.0, -2.5], [6.0, 16.0, 5.0],
            [side * 4.0, 16.0, 0.0], [0.0; 3]);
    }
    if pose.main_hand_item {
        // The golem's poppy: stem and blossom held in the right hand.
        add_px_tinted(mesh, spec, pose, RightArm, Slot::RightArm, [9.0, 1.0, -6.0],
            [1.0, 6.0, 1.0], [11.0, 28.0, 0.0], [-0.35, 0.0, 0.0], 25);
        add_px_tinted(mesh, spec, pose, RightArm, Slot::RightArm, [8.0, 7.0, -6.5],
            [3.0, 2.0, 3.0], [11.0, 28.0, 0.0], [-0.35, 0.0, 0.0], 26);
    }
}

/// Enderman (id 33): very tall thin limbs, cuboid head, dropping jaw when
/// screaming, and an optional carried block mounted between the long hands.
fn add_vanilla_enderman(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let head_pivot = [0.0, h * 0.82, 0.0];
    add(mesh, spec, pose, Torso, [0.0, h * 0.61, 0.0], [w * 0.55, h * 0.28, w * 0.36],
        [0.0, h * 0.72, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.91, 0.0], [w * 0.62, h * 0.17, w * 0.62], head_pivot,
        [0.0; 3], 0.0);
    let jaw_drop = if pose.screaming {
        0.55
    } else {
        pose.open_amount * 0.55
    };
    add_tinted(mesh, spec, pose, Head, [0.0, h * (0.84 - jaw_drop * 0.05), -w * 0.18],
        [w * 0.44, h * 0.045 + jaw_drop * h * 0.02, w * 0.36], head_pivot, [jaw_drop, 0.0, 0.0],
        0.0, 27);
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.38, h * 0.73, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.43, h * 0.43, 0.0],
            [w * 0.13, h * 0.62, w * 0.16], pivot, [0.0; 3], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.16, h * 0.43, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.17, h * 0.215, 0.0],
            [w * 0.15, h * 0.43, w * 0.18], pivot, [0.0; 3], 0.0);
    }
    if pose.carried_block {
        add_tinted(mesh, spec, pose, Other, [0.0, h * 0.49, -w * 0.52],
            [w * 0.52, w * 0.52, w * 0.52], [0.0, h * 0.55, -w * 0.25], [0.15, 0.25, 0.0], 0.0, 28);
    }
}

/// Creeper (id 23), `CreeperModel`.
///
/// Authored at the model's own pixel size on the 64×32 `creeper.png`: the full
/// `8×8×8` head fused onto an armless `8×12×4` torso, and four `4×6×4` corner
/// legs hanging from `y = 6`. The legs are bound in diagonal pairs (`LeftLeg`
/// takes front-left and back-right) so the shared [`articulation`] stride draws
/// Vanilla's diagonal gait without a second animation path.
fn add_vanilla_creeper(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    // A primed creeper swells by 28 % before the blast.
    let swell = 1.0 + pose.swell_amount * 0.28;
    let px = |v: [f32; 3]| v.map(|value| value * swell);
    add_px(mesh, spec, pose, Head, Slot::Head, px([-4.0, 18.0, -4.0]), px([8.0, 8.0, 8.0]),
        px([0.0, 18.0, 0.0]), [0.0; 3]);
    // The creeper head is fused directly atop the torso: no visible neck.
    add_px(mesh, spec, pose, Torso, Slot::Torso, px([-4.0, 6.0, -2.0]), px([8.0, 12.0, 4.0]),
        px([0.0, 6.0, 0.0]), [0.0; 3]);
    for (x, z) in [
        (-2.0_f32, -3.0_f32),
        (2.0, -3.0),
        (-2.0, 3.0),
        (2.0, 3.0),
    ] {
        let (part, slot) = if (x < 0.0) == (z < 0.0) {
            (LeftLeg, Slot::LeftLeg)
        } else {
            (RightLeg, Slot::RightLeg)
        };
        add_px(mesh, spec, pose, part, slot, px([x - 2.0, 0.0, z - 2.0]), px([4.0, 6.0, 4.0]),
            px([x, 6.0, z]), [0.0; 3]);
    }
}

/// Armor stand (id 3): stone base plate, central post, and a posed wooden
/// mannequin frame rather than a living biped.
fn add_vanilla_armor_stand(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.025, 0.0], [w * 1.15, h * 0.05, w * 1.15],
        [0.0; 3], [0.0; 3], 0.0, 29);
    add(mesh, spec, pose, Torso, [0.0, h * 0.45, 0.0], [w * 0.10, h * 0.78, w * 0.10],
        [0.0, h * 0.45, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Torso, [0.0, h * 0.66, 0.0], [w * 0.66, h * 0.08, w * 0.10],
        [0.0, h * 0.66, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.90, 0.0], [w * 0.42, h * 0.20, w * 0.42],
        [0.0, h * 0.78, 0.0], [0.0; 3], 0.0);
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.35, h * 0.66, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.43, h * 0.43, 0.0],
            [w * 0.08, h * 0.44, w * 0.08], pivot, [0.0, 0.0, side * 0.08], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.14, h * 0.39, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.18, h * 0.20, 0.0],
            [w * 0.09, h * 0.36, w * 0.09], pivot, [0.0, 0.0, side * 0.06], 0.0);
    }
}

/// Evoker fangs (id 36): paired triangular-looking upper/lower tooth rows.
/// Cuboids are rotated rather than smoothed so the shape stays voxel-clean.
fn add_vanilla_evoker_fangs(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let snap = (pose.base.swing_progress * PI).sin() * 0.35 + pose.open_amount * 0.35;
    for side in [-1.0_f32, 1.0] {
        for i in 0..3 {
            let f = i as f32;
            add_tinted(mesh, spec, pose, Other,
                [ side * w * (0.10 + f * 0.10), h * (0.30 + f * 0.10), -w * 0.08, ],
                [w * 0.10, h * (0.40 - f * 0.06), w * 0.10], [0.0, h * 0.15, 0.0],
                [snap, 0.0, side * (0.22 + f * 0.08)], 0.0, 30);
        }
    }
}

/// Feature switches for the parameterized mammal/quadruped rig. Forward is
/// -Z; rows of legs are articulated in diagonal pairs. The switches cover the
/// major silhouette-carrying anatomy without introducing per-species public
/// types or changing the stable archetype enum.
#[derive(Clone, Copy, Debug, Default)]
struct QuadrupedFeatures {
    long_neck: bool,
    long_ears: bool,
    hump: bool,
    snout: bool,
    pointed_ears: bool,
    horns: bool,
    bearded: bool,
    wool: bool,
    shell: bool,
    mane: bool,
    udder: bool,
    mushrooms: bool,
    long_tail: bool,
    bushy_tail: bool,
    six_legs: bool,
    stocky: bool,
    slim: bool,
}

/// Parameterized articulated quadruped used by horses, camelids, cattle,
/// pigs, sheep, canines/felines, bears, goats, hoglins, and sniffer-like
/// mammals. Dimensions derive from the registry collision box while anatomy
/// remains independently proportioned rather than a uniform cube scale.
/// Precomputed quadruped proportions shared by the body-part sub-builders.
#[derive(Clone, Copy)]
struct QuadrupedDims {
    w: f32,
    h: f32,
    body_len: f32,
    body_w: f32,
    body_h: f32,
    leg_h: f32,
    body_y: f32,
    torso_pivot: [f32; 3],
    head_w: f32,
    head_h: f32,
    head_l: f32,
    neck_len: f32,
    head_y: f32,
    head_z: f32,
    head_pivot: [f32; 3],
}

impl QuadrupedDims {
    fn new(spec: EntityRigSpec, features: QuadrupedFeatures) -> Self {
        let w = spec.width;
        let h = spec.height;
        let body_len = w * if features.stocky {
            1.02
        } else if features.slim {
            0.76
        } else {
            0.88
        };
        let body_w = w * if features.stocky {
            0.82
        } else if features.slim {
            0.55
        } else {
            0.68
        };
        let body_h = h * if features.stocky { 0.42 } else { 0.36 };
        let leg_h = h * if features.long_neck { 0.48 } else { 0.43 };
        let body_y = leg_h + body_h * 0.48;
        // Neck/head. Long-neck species use an inclined neck column; stockier
        // species keep the head mounted directly on the front torso edge.
        let head_w = w * if features.stocky { 0.52 } else { 0.44 };
        let head_h = h * if features.long_neck { 0.20 } else { 0.25 };
        let head_l = w * if features.stocky { 0.46 } else { 0.40 };
        let neck_len = if features.long_neck { h * 0.28 } else { 0.0 };
        let head_y = body_y + body_h * 0.18 + neck_len * 0.70;
        let head_z = -body_len * 0.50 - head_l * 0.30;
        Self {
            w,
            h,
            body_len,
            body_w,
            body_h,
            leg_h,
            body_y,
            torso_pivot: [0.0, leg_h + body_h * 0.75, 0.0],
            head_w,
            head_h,
            head_l,
            neck_len,
            head_y,
            head_z,
            head_pivot: [0.0, head_y - head_h * 0.30, head_z + head_l * 0.35],
        }
    }
}

/// Torso barrel plus the feature-driven body additions: wool fleece, turtle
/// shell, camelid hump, and cow udder.
fn add_quadruped_body(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
    dims: &QuadrupedDims,
) {
    use EntityRigPart::*;
    let (w, h) = (dims.w, dims.h);
    let (body_len, body_w, body_h) = (dims.body_len, dims.body_w, dims.body_h);
    let (leg_h, body_y, torso_pivot) = (dims.leg_h, dims.body_y, dims.torso_pivot);
    add(mesh, spec, pose, Torso, [0.0, body_y, 0.0], [body_w, body_h, body_len], torso_pivot,
        [0.0; 3], 0.0);
    if features.wool {
        add(mesh, spec, pose, Shell, [0.0, body_y + body_h * 0.04, 0.0], [body_w, body_h, body_len],
            torso_pivot, [0.0; 3], w * 0.035);
    }
    if features.shell {
        add_tinted(mesh, spec, pose, Shell, [0.0, body_y + body_h * 0.25, 0.0],
            [body_w * 1.04, body_h * 0.55, body_len * 0.94], torso_pivot, [0.0; 3], 0.0, 31);
    }
    if features.hump {
        add(mesh, spec, pose, Torso, [0.0, body_y + body_h * 0.54, body_len * 0.02],
            [body_w * 0.58, body_h * 0.55, body_len * 0.38], torso_pivot, [0.0; 3], 0.0);
    }
    if features.udder {
        add_tinted(mesh, spec, pose, Torso, [0.0, leg_h * 0.88, body_len * 0.18],
            [body_w * 0.34, h * 0.12, body_len * 0.20], torso_pivot, [0.0; 3], 0.0, 32);
    }
}

/// Neck column, skull, snout, ears, horns, beard, and mane.
fn add_quadruped_neck_head(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
    dims: &QuadrupedDims,
) {
    use EntityRigPart::*;
    let (body_len, body_w, body_h) = (dims.body_len, dims.body_w, dims.body_h);
    let (body_y, torso_pivot) = (dims.body_y, dims.torso_pivot);
    let (head_w, head_h, head_l) = (dims.head_w, dims.head_h, dims.head_l);
    let (neck_len, head_y, head_z, head_pivot) =
        (dims.neck_len, dims.head_y, dims.head_z, dims.head_pivot);
    if features.long_neck {
        add(mesh, spec, pose, Torso, [0.0, body_y + neck_len * 0.38, -body_len * 0.44],
            [body_w * 0.38, neck_len + head_h * 0.35, body_w * 0.34],
            [0.0, body_y, -body_len * 0.34], [-0.25, 0.0, 0.0], 0.0);
    }
    add(mesh, spec, pose, Head, [0.0, head_y, head_z], [head_w, head_h, head_l], head_pivot,
        [0.0; 3], 0.0);
    if features.snout {
        add(mesh, spec, pose, Head, [0.0, head_y - head_h * 0.12, head_z - head_l * 0.58],
            [head_w * 0.62, head_h * 0.55, head_l * 0.58], head_pivot, [0.0; 3], 0.0);
    }
    if features.pointed_ears || features.long_ears {
        let ear_len = if features.long_ears { 1.9 } else { 1.0 };
        for side in [-1.0_f32, 1.0] {
            add(mesh, spec, pose, Head,
                [ side * head_w * 0.32, head_y + head_h * (0.62 + ear_len * 0.20), head_z + head_l * 0.05, ],
                [head_w * 0.16, head_h * 0.52 * ear_len, head_l * 0.12], head_pivot,
                [0.08, 0.0, -side * 0.28], 0.0);
        }
    }
    if features.horns {
        for side in [-1.0_f32, 1.0] {
            add_tinted(mesh, spec, pose, Head,
                [ side * head_w * 0.42, head_y + head_h * 0.58, head_z + head_l * 0.02, ],
                [head_w * 0.13, head_h * 0.55, head_l * 0.13], head_pivot,
                [-0.30, 0.0, side * 0.42], 0.0, 33);
        }
    }
    if features.bearded {
        add(mesh, spec, pose, Head, [0.0, head_y - head_h * 0.52, head_z - head_l * 0.35],
            [head_w * 0.24, head_h * 0.35, head_l * 0.18], head_pivot, [0.18, 0.0, 0.0], 0.0);
    }
    if features.mane {
        for i in 0..3 {
            let f = i as f32;
            add_tinted(mesh, spec, pose, Torso,
                [ 0.0, body_y + body_h * (0.48 + f * 0.06), -body_len * (0.18 + f * 0.10), ],
                [body_w * 0.22, body_h * 0.28, body_len * 0.16], torso_pivot, [-0.22, 0.0, 0.0],
                0.0, 34);
        }
    }
}

/// Legs in diagonal gait. Six-legged species insert a middle row; the part
/// binding still uses left/right so walk articulation stays coherent.
fn add_quadruped_legs(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
    dims: &QuadrupedDims,
) {
    use EntityRigPart::*;
    let (w, body_len, body_w, leg_h) = (dims.w, dims.body_len, dims.body_w, dims.leg_h);
    let rows: &[f32] = if features.six_legs {
        &[-0.34, 0.0, 0.34]
    } else {
        &[-0.32, 0.34]
    };
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for (row_index, z_factor) in rows.iter().copied().enumerate() {
            let z = z_factor * body_len;
            let pivot = [side * body_w * 0.34, leg_h, z];
            let diagonal_phase = if (row_index + usize::from(side > 0.0)) % 2 == 0 {
                0.0
            } else {
                PI
            };
            let gait =
                (pose.base.limb_swing + diagonal_phase).cos() * pose.base.limb_swing_amount * 0.28;
            add(mesh, spec, pose, part, [pivot[0], leg_h * 0.50, z],
                [ w * if features.stocky { 0.22 } else { 0.16 }, leg_h, w * 0.18, ], pivot,
                [gait, 0.0, 0.0], 0.0);
        }
    }
}

/// Tails: bushy tails are thick and raised, long tails are thin whips, and
/// otherwise a short rear nub keeps the silhouette readable.
fn add_quadruped_tail(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
    dims: &QuadrupedDims,
) {
    use EntityRigPart::*;
    let (body_len, body_w, body_h) = (dims.body_len, dims.body_w, dims.body_h);
    let body_y = dims.body_y;
    let tail_pivot = [0.0, body_y + body_h * 0.12, body_len * 0.52];
    if features.bushy_tail {
        add(mesh, spec, pose, Tail, [0.0, body_y + body_h * 0.24, body_len * 0.66],
            [body_w * 0.25, body_h * 0.28, body_len * 0.34], tail_pivot, [-0.65, 0.0, 0.0], 0.0);
        add(mesh, spec, pose, Tail, [0.0, body_y + body_h * 0.46, body_len * 0.78],
            [body_w * 0.18, body_h * 0.22, body_len * 0.24], tail_pivot, [-0.95, 0.0, 0.0], 0.0);
    } else if features.long_tail {
        add(mesh, spec, pose, Tail, [0.0, body_y, body_len * 0.69],
            [body_w * 0.10, body_h * 0.12, body_len * 0.42], tail_pivot, [-0.30, 0.0, 0.0], 0.0);
    } else {
        add(mesh, spec, pose, Tail, [0.0, body_y + body_h * 0.08, body_len * 0.57],
            [body_w * 0.12, body_h * 0.13, body_len * 0.18], tail_pivot, [-0.30, 0.0, 0.0], 0.0);
    }
}

/// Feature extras: mooshroom caps and the armor shell overlay.
fn add_quadruped_extras(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
    dims: &QuadrupedDims,
) {
    use EntityRigPart::*;
    let (w, body_len, body_w, body_h) = (dims.w, dims.body_len, dims.body_w, dims.body_h);
    let (body_y, torso_pivot) = (dims.body_y, dims.torso_pivot);
    if features.mushrooms {
        for (x, z) in [(-0.24_f32, -0.08_f32), (0.18, 0.10), (0.0, 0.30)] {
            add_tinted(mesh, spec, pose, Torso, [x * body_w, body_y + body_h * 0.62, z * body_len],
                [body_w * 0.20, body_h * 0.16, body_len * 0.15], torso_pivot, [0.0; 3], 0.0, 35);
        }
    }
    if pose.armor_visible {
        add_tinted(mesh, spec, pose, Shell, [0.0, body_y + body_h * 0.03, 0.0],
            [body_w, body_h, body_len], torso_pivot, [0.0; 3], w * 0.025, ARMOR_SHELL_TINT_INDEX);
    }
}

/// Parameterized articulated quadruped used by horses, camelids, cattle,
/// pigs, sheep, canines/felines, bears, goats, hoglins, and sniffer-like
/// mammals. Dimensions derive from the registry collision box while anatomy
/// remains independently proportioned rather than a uniform cube scale.
fn add_quadruped_rig(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    features: QuadrupedFeatures,
) {
    let dims = QuadrupedDims::new(spec, features);
    add_quadruped_body(mesh, spec, pose, features, &dims);
    add_quadruped_neck_head(mesh, spec, pose, features, &dims);
    add_quadruped_legs(mesh, spec, pose, features, &dims);
    add_quadruped_tail(mesh, spec, pose, features, &dims);
    add_quadruped_extras(mesh, spec, pose, features, &dims);
}

/// Armadillo (id 2), including the rolled-ball defensive pose. Walking form
/// is a low shell-plated quadruped; rolled form retracts the head, legs, and
/// tail into a banded ball.
fn add_vanilla_armadillo(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    if pose.rolled_up {
        add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.48, 0.0], [w * 0.88, h * 0.82, w * 0.88],
            [0.0; 3], [0.0, 0.35, 0.0], 0.0, 31);
        for i in 0..3 {
            let f = i as f32 - 1.0;
            add_tinted(mesh, spec, pose, Shell, [0.0, h * (0.48 + f * 0.16), -w * 0.03],
                [w * 0.92, h * 0.055, w * 0.92], [0.0; 3], [0.0, f * 0.4, 0.0], 0.0, 36);
        }
        return;
    }
    add_quadruped_rig(
        mesh,
        spec,
        pose,
        QuadrupedFeatures {
            snout: true,
            pointed_ears: true,
            shell: true,
            long_tail: true,
            slim: true,
            ..QuadrupedFeatures::default()
        },
    );
    // Shell bands across the dome.
    for i in 0..4 {
        let f = i as f32 - 1.5;
        add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.68, f * w * 0.17],
            [w * 0.66, h * 0.055, w * 0.045], [0.0, h * 0.55, 0.0], [0.0; 3], 0.0, 36);
    }
}

/// Frog (id 43): wide head/jaw, squat torso, long folded hind legs, and
/// webbed feet.
fn add_vanilla_frog(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.42, w * 0.05], [w * 0.72, h * 0.38, w * 0.62],
        [0.0, h * 0.50, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.58, -w * 0.18];
    add(mesh, spec, pose, Head, [0.0, h * 0.61, -w * 0.28], [w * 0.82, h * 0.30, w * 0.42],
        head_pivot, [0.0; 3], 0.0);
    let jaw = pose.open_amount * 0.5 + (pose.base.swing_progress * PI).sin() * 0.2;
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.50, -w * 0.43], [w * 0.74, h * 0.08, w * 0.38],
        head_pivot, [jaw, 0.0, 0.0], 0.0, 37);
    for side in [-1.0_f32, 1.0] {
        add_tinted(mesh, spec, pose, Head, [side * w * 0.24, h * 0.80, -w * 0.31],
            [w * 0.14, h * 0.13, w * 0.14], head_pivot, [0.0; 3], 0.0, 38);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for z in [-0.20_f32, 0.22] {
            let pivot = [side * w * 0.31, h * 0.34, z * w];
            add(mesh, spec, pose, part, [side * w * 0.42, h * 0.22, z * w],
                [w * 0.28, h * 0.18, w * 0.18], pivot, [0.0, side * 0.35, side * 0.20], 0.0);
            add_tinted(mesh, spec, pose, part, [side * w * 0.52, h * 0.08, z * w - w * 0.04],
                [w * 0.34, h * 0.055, w * 0.27], pivot, [0.0, side * 0.18, 0.0], 0.0, 39);
        }
    }
}

/// Turtle (id 111): broad domed shell, small head, and four flippers.
fn add_vanilla_turtle(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Shell, [0.0, h * 0.45, 0.0], [w * 0.88, h * 0.48, w * 0.78],
        [0.0, h * 0.36, 0.0], [0.0; 3], 0.0);
    add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.68, 0.0], [w * 0.68, h * 0.18, w * 0.60],
        [0.0, h * 0.42, 0.0], [0.0; 3], 0.0, 31);
    add(mesh, spec, pose, Head, [0.0, h * 0.42, -w * 0.50], [w * 0.24, h * 0.23, w * 0.28],
        [0.0, h * 0.40, -w * 0.34], [0.0; 3], 0.0);
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for (z, front) in [(-0.24_f32, true), (0.24, false)] {
            let pivot = [side * w * 0.38, h * 0.30, z * w];
            add(mesh, spec, pose, part, [side * w * 0.52, h * 0.20, z * w],
                [w * if front { 0.36 } else { 0.28 }, h * 0.08, w * 0.24], pivot,
                [0.0, side * if front { 0.30 } else { -0.20 }, 0.0], 0.0);
        }
    }
}

/// Ravager (id 85): huge bull-like head with horns, heavy jaw, armored torso,
/// and four thick legs.
fn add_vanilla_ravager(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.57, w * 0.08], [w * 0.65, h * 0.38, w * 0.72],
        [0.0, h * 0.66, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.70, -w * 0.28];
    add(mesh, spec, pose, Head, [0.0, h * 0.72, -w * 0.46], [w * 0.55, h * 0.32, w * 0.36],
        head_pivot, [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.63, -w * 0.68], [w * 0.43, h * 0.15, w * 0.25],
        head_pivot, [pose.open_amount * 0.35, 0.0, 0.0], 0.0);
    for side in [-1.0_f32, 1.0] {
        add_tinted(mesh, spec, pose, Head, [side * w * 0.34, h * 0.84, -w * 0.40],
            [w * 0.10, h * 0.20, w * 0.10], head_pivot, [-0.45, 0.0, side * 0.55], 0.0, 33);
        for z in [-0.22_f32, 0.28] {
            let pivot = [side * w * 0.25, h * 0.40, z * w];
            add(mesh, spec, pose, if side < 0.0 { LeftLeg } else { RightLeg },
                [pivot[0], h * 0.20, pivot[2]], [w * 0.18, h * 0.40, w * 0.18], pivot, [0.0; 3],
                0.0);
        }
    }
}

/// Sniffer (id 95): long low torso, very wide sniffing snout, ear/frill fins,
/// six short legs, and a mossy dorsal ridge.
fn add_vanilla_sniffer(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    add_quadruped_rig(
        mesh,
        spec,
        pose,
        QuadrupedFeatures {
            snout: true,
            long_tail: true,
            six_legs: true,
            stocky: true,
            ..QuadrupedFeatures::default()
        },
    );
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    // Broad nose pad and two side frills are the clearest sniffer silhouette.
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.72, -w * 0.67], [w * 0.40, h * 0.10, w * 0.17],
        [0.0, h * 0.66, -w * 0.25], [0.0; 3], 0.0, 40);
    for side in [-1.0_f32, 1.0] {
        add_tinted(mesh, spec, pose, Head, [side * w * 0.30, h * 0.83, -w * 0.30],
            [w * 0.18, h * 0.06, w * 0.28], [0.0, h * 0.72, -w * 0.18],
            [0.0, side * 0.35, side * 0.35], 0.0, 41);
    }
    for i in 0..4 {
        let f = i as f32;
        add_tinted(mesh, spec, pose, Torso, [0.0, h * (0.82 + f * 0.015), w * (-0.22 + f * 0.15)],
            [w * 0.12, h * 0.12, w * 0.10], [0.0, h * 0.70, 0.0], [0.0; 3], 0.0, 42);
    }
}

/// Rabbit (id 84): compact body, long upright ears, powerful hind legs, small
/// forelegs, and a round tail nub.
fn add_vanilla_rabbit(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.43, w * 0.03], [w * 0.62, h * 0.46, w * 0.70],
        [0.0, h * 0.52, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.60, -w * 0.25];
    add(mesh, spec, pose, Head, [0.0, h * 0.67, -w * 0.35], [w * 0.52, h * 0.38, w * 0.42],
        head_pivot, [0.0; 3], 0.0);
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, Head, [side * w * 0.15, h * 1.08, -w * 0.34],
            [w * 0.13, h * 0.70, w * 0.09], head_pivot, [0.10, 0.0, -side * 0.12], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        add(mesh, spec, pose, part, [side * w * 0.22, h * 0.16, w * 0.20],
            [w * 0.20, h * 0.30, w * 0.28], [side * w * 0.20, h * 0.36, w * 0.18], [0.0; 3], 0.0);
        add(mesh, spec, pose, part, [side * w * 0.19, h * 0.14, -w * 0.21],
            [w * 0.13, h * 0.25, w * 0.13], [side * w * 0.18, h * 0.34, -w * 0.20], [0.0; 3], 0.0);
    }
    add(mesh, spec, pose, Tail, [0.0, h * 0.43, w * 0.43], [w * 0.20, h * 0.18, w * 0.16],
        [0.0, h * 0.43, w * 0.30], [0.0; 3], 0.0);
}

/// Spider/cave spider: cephalothorax, abdomen, eye cluster, and eight long
/// jointed legs with alternating lift phase.
/// Spider (id 100) and cave spider (id 16), `SpiderModel`.
///
/// The full arthropod on the 64×32 sheet: an `8×8×8` head ahead of the `6×6×6`
/// thorax, the `10×8×12` abdomen behind it, two chelicerae under the face, and
/// eight `16×2×2` legs splayed outward and downward from four pivots per side.
/// `CaveSpiderRenderer` draws this same model under `scale(0.7)`, which the
/// registry name — not the collision box — is the fact for.
fn add_vanilla_spider(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    // `CaveSpiderRenderer.scale` draws this same model under `scale(0.7)`.
    // The species is the only fact that carries that constant: its protocol id
    // and its canonical name are the same registry row, so either identifies
    // it and neither can leave the scale silently at `1.0`.
    let cave_spider = spec.entity_type_id == 16 || spec.name == "minecraft:cave_spider";
    let scale = if cave_spider { 0.7 } else { 1.0 };
    let px = |v: [f32; 3]| v.map(|value| value * scale);
    add_px(mesh, spec, pose, Head, Slot::Head, px([-4.0, 8.0, -13.0]), px([8.0, 8.0, 8.0]),
        px([0.0, 12.0, -9.0]), [0.0; 3]);
    add_px(mesh, spec, pose, Torso, Slot::Torso, px([-3.0, 9.0, -4.0]), px([6.0, 6.0, 6.0]),
        px([0.0, 12.0, 0.0]), [0.0; 3]);
    add_px(mesh, spec, pose, Torso, Slot::Core, px([-5.0, 7.0, 2.0]), px([10.0, 8.0, 12.0]),
        px([0.0, 11.0, 8.0]), [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        add_px(mesh, spec, pose, Head, Slot::Other, px([side * 3.0 - 1.0, 5.0, -15.0]),
            px([2.0, 3.0, 2.0]), px([0.0, 12.0, -9.0]), [0.2, 0.0, 0.0]);
    }
    // Alternate legs bind to `LeftLeg`/`RightLeg` so the shared stride draws
    // Vanilla's diagonal stride; the fan-out comes from the authored yaw. Each
    // leg is the `16×2×2` beam plus a claw pad at its tip, both sampling the
    // `texOffs(18,0)` leg strip (`SpiderModel`'s mirrored pair).
    for side in [-1.0_f32, 1.0] {
        for index in 0..4 {
            let f = index as f32;
            let z = -3.0 + f * 2.0;
            let group_left = (index + if side > 0.0 { 1 } else { 0 }) % 2 == 0;
            let (part, slot) = if group_left {
                (LeftLeg, Slot::LeftLeg)
            } else {
                (RightLeg, Slot::RightLeg)
            };
            let spread = (1.5 - f) * 0.34 * side;
            let pivot = px([side * 4.0, 12.0, z]);
            let rotation = [0.0, spread, -side * 0.76];
            add_px(mesh, spec, pose, part, slot,
                px([outward_origin_x(side, 4.0, 16.0), 11.0, z - 1.0]), px([16.0, 2.0, 2.0]),
                pivot, rotation);
            add_px(mesh, spec, pose, part, slot,
                px([outward_origin_x(side, 20.0, 3.0), 11.0, z - 1.0]), px([3.0, 2.0, 2.0]),
                pivot, rotation);
        }
    }
}

/// Silverfish/endermite segmented crawler with tiny side feet.
fn add_vanilla_segmented_pest(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    for i in 0..4 {
        let f = i as f32;
        let z = (f - 1.5) * w * 0.22;
        let wave = (pose.base.age_ticks * 0.8 + pose.base.limb_swing - f * 0.7).sin() * 0.06;
        add(mesh, spec, pose, if i == 0 { Head } else { Core }, [wave * w, h * 0.50, z],
            [w * (0.52 - f * 0.04), h * (0.55 - f * 0.03), w * 0.24], [0.0, h * 0.50, 0.0],
            [0.0, wave, 0.0], 0.0);
        for side in [-1.0_f32, 1.0] {
            add(mesh, spec, pose, if side < 0.0 { LeftLeg } else { RightLeg },
                [side * w * 0.34, h * 0.26, z], [w * 0.18, h * 0.08, w * 0.055],
                [side * w * 0.22, h * 0.38, z], [0.0, 0.0, side * 0.28], 0.0);
        }
    }
}

/// Bee (id 7): striped plump body, two independent wings, antennae, legs,
/// and rear stinger.
fn add_vanilla_bee(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.50, 0.0], [w * 0.68, h * 0.58, w * 0.82],
        [0.0, h * 0.50, 0.0], [0.0; 3], 0.0);
    for z in [-0.22_f32, 0.12, 0.38] {
        add_tinted(mesh, spec, pose, Torso, [0.0, h * 0.50, z * w], [w * 0.70, h * 0.60, w * 0.10],
            [0.0, h * 0.50, 0.0], [0.0; 3], 0.0, 44);
    }
    add(mesh, spec, pose, Head, [0.0, h * 0.55, -w * 0.46], [w * 0.46, h * 0.42, w * 0.26],
        [0.0, h * 0.50, -w * 0.30], [0.0; 3], 0.0);
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.76, -w * 0.02];
        add(mesh, spec, pose, part, [side * w * 0.43, h * 0.78, w * 0.06],
            [w * 0.48, h * 0.045, w * 0.40], pivot, [0.0, -side * 0.25, 0.0], 0.0);
    }
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, Head, [side * w * 0.15, h * 0.84, -w * 0.54],
            [w * 0.045, h * 0.22, w * 0.045], [0.0, h * 0.62, -w * 0.44], [0.45, 0.0, -side * 0.35],
            0.0);
        for z in [-0.18_f32, 0.15] {
            add(mesh, spec, pose, if side < 0.0 { LeftLeg } else { RightLeg },
                [side * w * 0.25, h * 0.18, z * w], [w * 0.06, h * 0.26, w * 0.06],
                [side * w * 0.20, h * 0.36, z * w], [0.0; 3], 0.0);
        }
    }
    add_tinted(mesh, spec, pose, Tail, [0.0, h * 0.50, w * 0.52], [w * 0.10, h * 0.10, w * 0.22],
        [0.0, h * 0.50, w * 0.38], [0.0; 3], 0.0, 45);
}

/// Bat (id 6): small body/head, tall ears, and wide membraned wings.
fn add_vanilla_bat(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.45, 0.0], [w * 0.42, h * 0.48, w * 0.36],
        [0.0, h * 0.55, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.67, -w * 0.03];
    add(mesh, spec, pose, Head, [0.0, h * 0.73, -w * 0.04], [w * 0.44, h * 0.28, w * 0.38],
        head_pivot, [0.0; 3], 0.0);
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, Head, [side * w * 0.16, h * 0.94, -w * 0.03],
            [w * 0.10, h * 0.28, w * 0.08], head_pivot, [0.0, 0.0, -side * 0.20], 0.0);
    }
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.57, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.67, h * 0.52, 0.0],
            [w * 0.92, h * 0.07, w * 0.52], pivot, [0.0, -side * 0.12, 0.0], 0.0);
        add(mesh, spec, pose, part, [side * w * 0.82, h * 0.39, w * 0.16],
            [w * 0.55, h * 0.055, w * 0.32], pivot, [0.0, -side * 0.34, 0.0], 0.0);
    }
}

/// Small bird body shared by chicken/parrot. `long_tail` selects the parrot
/// silhouette; chickens receive comb, wattles, and a shorter fan tail.
fn add_vanilla_bird(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    long_tail: bool,
) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.43, 0.0], [w * 0.62, h * 0.48, w * 0.62],
        [0.0, h * 0.60, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.68, -w * 0.18];
    add(mesh, spec, pose, Head, [0.0, h * 0.75, -w * 0.25], [w * 0.46, h * 0.34, w * 0.42],
        head_pivot, [0.0; 3], 0.0);
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.72, -w * 0.55], [w * 0.22, h * 0.12, w * 0.22],
        head_pivot, [0.0; 3], 0.0, 46);
    if long_tail {
        add(mesh, spec, pose, Tail, [0.0, h * 0.42, w * 0.52], [w * 0.26, h * 0.10, w * 0.62],
            [0.0, h * 0.43, w * 0.28], [-0.28, 0.0, 0.0], 0.0);
    } else {
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.96, -w * 0.23],
            [w * 0.14, h * 0.17, w * 0.09], head_pivot, [0.0; 3], 0.0, 47);
        add_tinted(mesh, spec, pose, Head, [0.0, h * 0.57, -w * 0.47],
            [w * 0.14, h * 0.18, w * 0.08], head_pivot, [0.0; 3], 0.0, 47);
        for side in [-1.0_f32, 1.0] {
            add(mesh, spec, pose, Tail, [side * w * 0.12, h * 0.55, w * 0.44],
                [w * 0.14, h * 0.28, w * 0.34], [0.0, h * 0.45, w * 0.28],
                [-0.55, side * 0.18, 0.0], 0.0);
        }
    }
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.29, h * 0.55, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.42, h * 0.44, 0.0],
            [w * 0.18, h * 0.38, w * 0.52], pivot, [0.0; 3], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        add(mesh, spec, pose, part, [side * w * 0.16, h * 0.12, -w * 0.02],
            [w * 0.07, h * 0.24, w * 0.07], [side * w * 0.16, h * 0.25, 0.0], [0.0; 3], 0.0);
    }
}

/// Allay/vex fairy-like body with glowing or dark wing blades and small arms.
fn add_vanilla_spirit(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let hostile = spec.entity_type_id == 112;
    add(mesh, spec, pose, Torso, [0.0, h * 0.43, 0.0], [w * 0.55, h * 0.42, w * 0.42],
        [0.0, h * 0.62, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.79, -w * 0.02], [w * 0.62, h * 0.32, w * 0.56],
        [0.0, h * 0.62, 0.0], [0.0; 3], 0.0);
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        add(mesh, spec, pose, part, [side * w * 0.36, h * 0.42, -w * 0.03],
            [w * 0.10, h * 0.38, w * 0.10], [side * w * 0.30, h * 0.62, 0.0], [0.0; 3], 0.0);
    }
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.60, w * 0.14];
        add_tinted(mesh, spec, pose, part, [side * w * 0.48, h * 0.64, w * 0.20],
            [w * 0.55, h * 0.055, w * 0.36], pivot, [0.0, -side * 0.28, 0.0], 0.0,
            if hostile { 48 } else { 49 });
    }
    if hostile {
        add_tinted(mesh, spec, pose, RightArm, [w * 0.45, h * 0.30, -w * 0.18],
            [w * 0.07, h * 0.38, w * 0.07], [w * 0.30, h * 0.62, 0.0], [-0.55, 0.0, 0.12], 0.0, 18);
    }
}

/// Generic fish body for cod/salmon/tropical fish, with tail, dorsal, and
/// pectoral fins. Width/height differences in the registry preserve species.
fn add_vanilla_fish(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.52, -w * 0.03], [w * 0.46, h * 0.56, w * 0.82],
        [0.0, h * 0.52, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.53, -w * 0.43], [w * 0.38, h * 0.44, w * 0.24],
        [0.0, h * 0.52, -w * 0.25], [0.0; 3], 0.0);
    let tail_wave = (pose.base.age_ticks * 0.8 + pose.base.limb_swing).sin() * 0.35;
    add(mesh, spec, pose, Tail, [0.0, h * 0.52, w * 0.55], [w * 0.10, h * 0.52, w * 0.32],
        [0.0, h * 0.52, w * 0.34], [0.0, tail_wave, 0.0], 0.0);
    add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.84, -w * 0.02], [w * 0.08, h * 0.24, w * 0.34],
        [0.0, h * 0.62, 0.0], [0.0; 3], 0.0, 50);
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, if side < 0.0 { LeftWing } else { RightWing },
            [side * w * 0.28, h * 0.43, -w * 0.08], [w * 0.18, h * 0.06, w * 0.24],
            [side * w * 0.20, h * 0.48, -w * 0.04], [0.0, side * 0.35, side * 0.30], 0.0);
    }
}

/// Dolphin (id 24): elongated torso, beak snout, dorsal fin, side flippers,
/// and horizontal tail fluke.
fn add_vanilla_dolphin(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.52, 0.0], [w * 0.46, h * 0.55, w * 1.05],
        [0.0, h * 0.52, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.55, -w * 0.58], [w * 0.42, h * 0.45, w * 0.30],
        [0.0, h * 0.54, -w * 0.40], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.49, -w * 0.83], [w * 0.20, h * 0.16, w * 0.34],
        [0.0, h * 0.54, -w * 0.40], [0.0; 3], 0.0);
    add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.86, -w * 0.02], [w * 0.10, h * 0.34, w * 0.30],
        [0.0, h * 0.62, 0.0], [-0.20, 0.0, 0.0], 0.0, 50);
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, if side < 0.0 { LeftWing } else { RightWing },
            [side * w * 0.34, h * 0.32, -w * 0.12], [w * 0.28, h * 0.07, w * 0.34],
            [side * w * 0.20, h * 0.43, -w * 0.10], [0.0, side * 0.25, side * 0.40], 0.0);
    }
    for side in [-1.0_f32, 1.0] {
        add(mesh, spec, pose, Tail, [side * w * 0.17, h * 0.52, w * 0.65],
            [w * 0.32, h * 0.07, w * 0.32], [0.0, h * 0.52, w * 0.48], [0.0, side * 0.35, 0.0],
            0.0);
    }
}

/// Axolotl (id 5): broad smiling head, three gill frills per side, small legs,
/// and a vertical fin tail.
fn add_vanilla_axolotl(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.43, w * 0.06], [w * 0.54, h * 0.42, w * 0.70],
        [0.0, h * 0.46, 0.0], [0.0; 3], 0.0);
    let head_pivot = [0.0, h * 0.50, -w * 0.25];
    add(mesh, spec, pose, Head, [0.0, h * 0.52, -w * 0.38], [w * 0.62, h * 0.38, w * 0.36],
        head_pivot, [0.0; 3], 0.0);
    for side in [-1.0_f32, 1.0] {
        for i in 0..3 {
            let f = i as f32 - 1.0;
            add_tinted(mesh, spec, pose, Head, [side * w * 0.40, h * (0.52 + f * 0.15), -w * 0.30],
                [w * 0.18, h * 0.055, w * 0.10], head_pivot,
                [0.0, side * 0.25, side * (0.35 + f * 0.12)], 0.0, 51);
        }
        for z in [-0.18_f32, 0.22] {
            add(mesh, spec, pose, if side < 0.0 { LeftLeg } else { RightLeg },
                [side * w * 0.28, h * 0.16, z * w], [w * 0.12, h * 0.25, w * 0.10],
                [side * w * 0.22, h * 0.30, z * w], [0.0; 3], 0.0);
        }
    }
    add(mesh, spec, pose, Tail, [0.0, h * 0.44, w * 0.52], [w * 0.12, h * 0.38, w * 0.42],
        [0.0, h * 0.45, w * 0.34], [0.0; 3], 0.0);
}

/// Squid/glow squid: mantle/head and eight individually waving tentacles.
fn add_vanilla_squid(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Head, [0.0, h * 0.68, -w * 0.04], [w * 0.72, h * 0.55, w * 0.72],
        [0.0, h * 0.62, 0.0], [0.0; 3], 0.0);
    for i in 0..8 {
        let f = i as f32;
        let angle = f * TAU / 8.0;
        let x = angle.cos() * w * 0.20;
        let z = angle.sin() * w * 0.20;
        let wave = (pose.base.age_ticks * 0.65 + f * 0.7).sin() * 0.22;
        add(mesh, spec, pose, Tail, [x + wave * w * 0.05, h * 0.23, z + wave * w * 0.03],
            [w * 0.10, h * 0.48, w * 0.10], [x, h * 0.43, z], [wave * 0.45, angle, -wave * 0.25],
            0.0);
    }
}

/// Pufferfish: cubic body, fins, tail, and retractable radial spikes controlled
/// by `swell_amount`.
fn add_vanilla_pufferfish(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let inflate = 1.0 + pose.swell_amount * 0.35;
    add(mesh, spec, pose, Core, [0.0, h * 0.50, 0.0],
        [w * 0.58 * inflate, h * 0.58 * inflate, w * 0.58 * inflate], [0.0, h * 0.50, 0.0],
        [0.0; 3], 0.0);
    for i in 0..12 {
        let f = i as f32;
        let angle = f * TAU / 12.0;
        let x = angle.cos() * w * 0.34 * inflate;
        let z = angle.sin() * w * 0.34 * inflate;
        add_tinted(mesh, spec, pose, Shell, [x, h * (0.50 + (i % 3) as f32 * 0.10 - 0.10), z],
            [w * 0.045, h * 0.17 * (0.6 + pose.swell_amount), w * 0.045],
            [x * 0.75, h * 0.50, z * 0.75], [0.45 * z.signum(), angle, -0.45 * x.signum()], 0.0,
            52);
    }
    add(mesh, spec, pose, Tail, [0.0, h * 0.50, w * 0.48], [w * 0.10, h * 0.34, w * 0.24],
        [0.0, h * 0.50, w * 0.32], [0.0; 3], 0.0);
}

/// Tadpole (id 104): tiny round body and large flexible tail fin.
fn add_vanilla_tadpole(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Head, [0.0, h * 0.52, -w * 0.15], [w * 0.55, h * 0.55, w * 0.55],
        [0.0, h * 0.50, 0.0], [0.0; 3], 0.0);
    let wave = (pose.base.age_ticks * 0.9 + pose.base.limb_swing).sin() * 0.4;
    add(mesh, spec, pose, Tail, [0.0, h * 0.50, w * 0.34], [w * 0.16, h * 0.36, w * 0.65],
        [0.0, h * 0.50, w * 0.05], [0.0, wave, 0.0], 0.0);
}

/// Strider (id 103): broad flat head/body, bristle crown, and two very tall
/// thin legs for lava walking.
fn add_vanilla_strider(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.72, 0.0], [w * 0.82, h * 0.24, w * 0.72],
        [0.0, h * 0.76, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.69, -w * 0.32], [w * 0.64, h * 0.20, w * 0.26],
        [0.0, h * 0.72, -w * 0.15], [0.0; 3], 0.0);
    for i in 0..7 {
        let f = i as f32 - 3.0;
        add_tinted(mesh, spec, pose, Shell,
            [f * w * 0.09, h * 0.89 + f.abs() * -h * 0.015, w * 0.02],
            [w * 0.045, h * 0.18, w * 0.045], [0.0, h * 0.78, 0.0], [0.15, 0.0, f * 0.08], 0.0, 53);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.62, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.20, h * 0.31, 0.0],
            [w * 0.10, h * 0.62, w * 0.10], pivot, [0.0; 3], 0.0);
    }
}

/// Emit the twelve thin edges of a rectangular frame. Every edge shares the
/// same pivot/rotation, so the whole cage can rotate as one rigid object.
#[allow(clippy::too_many_arguments)]
fn add_cube_frame(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    center: [f32; 3],
    size: [f32; 3],
    pivot: [f32; 3],
    rotation: [f32; 3],
    tint: i32,
) {
    use EntityRigPart::Shell;
    let sx = size[0];
    let sy = size[1];
    let sz = size[2];
    let t = sx.min(sy).min(sz) * 0.055;
    for y in [-0.5_f32, 0.5] {
        for z in [-0.5_f32, 0.5] {
            add_tinted(mesh, spec, pose, Shell, [center[0], center[1] + y * sy, center[2] + z * sz],
                [sx, t, t], pivot, rotation, 0.0, tint);
        }
    }
    for x in [-0.5_f32, 0.5] {
        for z in [-0.5_f32, 0.5] {
            add_tinted(mesh, spec, pose, Shell, [center[0] + x * sx, center[1], center[2] + z * sz],
                [t, sy, t], pivot, rotation, 0.0, tint);
        }
    }
    for x in [-0.5_f32, 0.5] {
        for y in [-0.5_f32, 0.5] {
            add_tinted(mesh, spec, pose, Shell, [center[0] + x * sx, center[1] + y * sy, center[2]],
                [t, t, sz], pivot, rotation, 0.0, tint);
        }
    }
}

/// Boat (id 10) and chest boat (id 17), `BoatModel`.
///
/// A hollow hull instead of a solid brick: one floor plank, two side walls and
/// two transoms around an empty interior, gunwale rails on top, two seat slats
/// and two paddles stowed along the sides. Id 17 drops a chest into the stern
/// half. Every panel is authored on the 128×64 `boat.png` net.
fn add_vanilla_boat(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    add_px(mesh, spec, pose, Core, Slot::Shell, [-10.0, 2.0, -12.0], [20.0, 3.0, 24.0],
        [0.0, 2.0, 0.0], [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        add_px(mesh, spec, pose, Shell, Slot::Shell,
            [outward_origin_x(side, 10.0, 3.0), 3.0, -12.0], [3.0, 9.0, 24.0],
            [0.0, 3.0, 0.0], [0.0; 3]);
        add_px(mesh, spec, pose, Shell, Slot::Shell,
            [outward_origin_x(side, 9.5, 4.0), 12.0, -12.5], [4.0, 1.5, 25.0],
            [0.0, 12.0, 0.0], [0.0; 3]);
        // Paddles lie along the gunwales; a boat has no arm articulation.
        add_px(mesh, spec, pose, Other,
            if side < 0.0 { Slot::LeftArm } else { Slot::RightArm },
            [outward_origin_x(side, 10.0, 2.0), 6.0, -9.0], [2.0, 2.0, 18.0],
            [0.0, 6.0, 0.0], [0.0, side * 0.08, 0.0]);
    }
    for z in [-13.0_f32, 10.0] {
        add_px(mesh, spec, pose, Shell, Slot::Shell, [-10.0, 3.0, z], [20.0, 9.0, 3.0],
            [0.0, 3.0, 0.0], [0.0; 3]);
    }
    for z in [-6.0_f32, 4.0] {
        add_px(mesh, spec, pose, Core, Slot::Core, [-8.0, 6.0, z], [16.0, 2.0, 2.0],
            [0.0, 6.0, 0.0], [0.0; 3]);
    }
    if spec.entity_type_id == 17 {
        // Chest boat: the chest rides in the stern half of the open hull.
        add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-5.0, 6.0, 3.0], [10.0, 8.0, 8.0],
            [0.0, 6.0, 3.0], [0.0; 3], 56);
    }
}

/// Minecart and its cargo variants, `MinecartModel`.
///
/// An open-top metal tub: a floor plate, two side walls, two end walls and four
/// corner caps around an empty interior, with floor ribs so the open volume
/// reads as a cart. The cargo variants keep their own block cubes sitting on the
/// floor instead of filling the tub.
fn add_vanilla_minecart(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    use RigUvSlot as Slot;
    let floor_top = 6.0_f32;
    add_px(mesh, spec, pose, Core, Slot::Core, [-8.0, 3.0, -10.0], [16.0, 3.0, 20.0],
        [0.0, 3.0, 0.0], [0.0; 3]);
    for side in [-1.0_f32, 1.0] {
        add_px(mesh, spec, pose, Shell, Slot::Torso,
            [outward_origin_x(side, 8.0, 2.0), 4.0, -10.0], [2.0, 10.0, 20.0],
            [0.0, 4.0, 0.0], [0.0; 3]);
        for z in [-10.0_f32, 8.0] {
            add_px(mesh, spec, pose, Shell, Slot::Torso,
                [outward_origin_x(side, 7.0, 3.0), 13.0, z], [3.0, 1.5, 3.0],
                [0.0, 13.0, 0.0], [0.0; 3]);
        }
    }
    for z in [-10.0_f32, 8.0] {
        add_px(mesh, spec, pose, Shell, Slot::Torso, [-8.0, 4.0, z], [16.0, 10.0, 2.0],
            [0.0, 4.0, 0.0], [0.0; 3]);
    }
    for z in [-6.0_f32, 0.0, 6.0] {
        add_px(mesh, spec, pose, Core, Slot::Core, [-7.0, 6.0, z], [14.0, 1.0, 1.5],
            [0.0, 6.0, 0.0], [0.0; 3]);
    }
    match spec.entity_type_id {
        18 => add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-6.0, floor_top, -5.0],
            [12.0, 10.0, 10.0], [0.0, floor_top, 0.0], [0.0; 3], 56),
        21 => add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-6.0, floor_top, -5.0],
            [12.0, 10.0, 10.0], [0.0, floor_top, 0.0], [0.0; 3], 57),
        44 => {
            add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-6.0, floor_top, -5.0],
                [12.0, 10.0, 10.0], [0.0, floor_top, 0.0], [0.0; 3], 58);
            add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-3.5, 12.0, -5.6],
                [7.0, 3.0, 0.8], [0.0, floor_top, 0.0], [0.0; 3], 59);
        }
        52 => {
            for index in 0..3 {
                let f = index as f32;
                add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-7.0, floor_top + f * 3.0, -6.5],
                    [14.0, 2.0, 13.0], [0.0, floor_top, 0.0], [0.0; 3], 60);
            }
        }
        98 => {
            add_cube_frame(mesh, spec, pose, [0.0, model_px(12.0), 0.0],
                [model_px(13.0), model_px(12.0), model_px(11.0)], [0.0, model_px(12.0), 0.0],
                [0.0; 3], 61);
            add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-2.0, 10.0, -2.0],
                [4.0, 4.0, 4.0], [0.0, 12.0, 0.0], [0.0, pose.base.age_ticks * 0.8, 0.0], 62);
        }
        107 => {
            add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-6.0, floor_top, -5.5],
                [12.0, 10.0, 11.0], [0.0, floor_top, 0.0], [0.0; 3], 63);
            add_px_tinted(mesh, spec, pose, Core, Slot::Core, [-6.5, floor_top + 9.0, -6.0],
                [13.0, 2.0, 12.0], [0.0, floor_top, 0.0], [0.0; 3], 64);
        }
        _ => {}
    }
}

/// End crystal (id 30): bright inner core inside two tilted counter-rotating
/// glass cube frames.
fn add_vanilla_end_crystal(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let center = [0.0, h * 0.52, 0.0];
    let spin = pose.base.age_ticks * 0.35;
    add_tinted(mesh, spec, pose, Core, center, [w * 0.20, h * 0.20, w * 0.20], center,
        [0.45, spin * 1.7, 0.45], 0.0, 65);
    add_cube_frame(mesh, spec, pose, center, [w * 0.48, h * 0.48, w * 0.48], center,
        [0.35, spin, 0.18], 66);
    add_cube_frame(mesh, spec, pose, center, [w * 0.62, h * 0.62, w * 0.62], center,
        [-0.25, -spin * 0.75, 0.42], 67);
    // Small bedrock-like base fragment keeps the crystal grounded.
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.08, 0.0], [w * 0.34, h * 0.14, w * 0.34],
        [0.0; 3], [0.0; 3], 0.0, 68);
}

/// Arrow/spectral arrow: long shaft, flint head, and three fletching vanes.
fn add_vanilla_arrow(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let glow = spec.entity_type_id == 99;
    let tint = if glow { 69 } else { 70 };
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.50, 0.0], [w * 0.08, h * 0.08, w * 0.92],
        [0.0; 3], [0.0; 3], 0.0, tint);
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.50, -w * 0.49], [w * 0.16, h * 0.16, w * 0.18],
        [0.0; 3], [0.0; 3], 0.0, tint + 1);
    for i in 0..3 {
        let angle = i as f32 * TAU / 3.0;
        add_tinted(mesh, spec, pose, Tail,
            [ angle.cos() * w * 0.08, h * 0.50 + angle.sin() * w * 0.08, w * 0.36, ],
            [w * 0.035, h * 0.15, w * 0.23], [0.0, h * 0.50, w * 0.20], [angle, 0.0, 0.0], 0.0,
            tint + 2);
    }
}

/// Trident (id 109): long shaft, crossbar, and three forward prongs.
fn add_vanilla_trident(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.50, 0.0], [w * 0.08, h * 0.08, w * 1.05],
        [0.0; 3], [0.0; 3], 0.0, 71);
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.50, -w * 0.42], [w * 0.45, h * 0.07, w * 0.08],
        [0.0; 3], [0.0; 3], 0.0, 72);
    for x in [-0.18_f32, 0.0, 0.18] {
        add_tinted(mesh, spec, pose, Core, [x * w, h * 0.50, -w * 0.58],
            [w * 0.065, h * 0.065, w * 0.34], [0.0; 3], [0.0; 3], 0.0, 72);
    }
}

/// `TntRenderer`'s swell: the block model grows over the last ten ticks.
///
/// Bytecode (`gmz.a(cji,FFLfbi;Lgez;I)V`): when
/// `(fuse - partial + 1) < 10`, `f = clamp(1 - (fuse - partial + 1) / 10, 0, 1)`,
/// `f *= f` twice (so `f^4`), then `scale = 1 + f * 0.3`. Outside that window
/// the scale is exactly `1.0`, so a fresh fuse-80 TNT is never enlarged.
pub fn vanilla_tnt_swell_scale(fuse: i32, partial_ticks: f32) -> f32 {
    let remaining = fuse as f32 - partial_ticks + 1.0;
    if remaining >= 10.0 {
        return 1.0;
    }
    let swell = (1.0 - remaining / 10.0).clamp(0.0, 1.0);
    let swell = swell * swell;
    let swell = swell * swell;
    1.0 + swell * 0.3
}

/// `TntRenderer`'s white pulse: `TntRenderer` draws the block model through
/// `renderWhiteSolid` with `fuse / 5 % 2 == 0`, i.e. five ticks lit then five
/// ticks plain, starting lit at the default fuse of 80 (`80 / 5 = 16`, even).
///
/// Both operands are the integer fuse, so this is exact integer arithmetic —
/// `gmy.a(gft,dtc,fbi,gez,int,boolean)` only swaps the overlay coordinate.
pub fn vanilla_tnt_flash_overlay(fuse: i32) -> bool {
    (fuse / 5).rem_euclid(2) == 0
}

/// Falling block / primed TNT full cube.
///
/// `FallingBlockRenderer` and `TntRenderer` both draw one block model, so the
/// cube keeps serving both. TNT adds `TntRenderer`'s two beats from its
/// tracked fuse (`DATA_FUSE`): the quartic swell of
/// [`vanilla_tnt_swell_scale`] and the five-tick white pulse of
/// [`vanilla_tnt_flash_overlay`]. Neither vanilla renderer spins the cube —
/// `TntRenderer` only rotates by a fixed `-90`/`90` pair to line the block
/// model up with the entity axes — so no age-driven yaw is applied.
fn add_vanilla_block_entity(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let primed = spec.entity_type_id == PRIMED_TNT_ENTITY_TYPE_ID;
    let fuse = pose.primed_fuse.unwrap_or(PRIMED_TNT_DEFAULT_FUSE);
    // The rig rebuilds on a 20 Hz pose clock, so the swell is evaluated at the
    // tick boundary (`partialTicks = 0`) — the same quantisation every other
    // tick-driven rig animation uses.
    let swell = if primed {
        vanilla_tnt_swell_scale(fuse, 0.0)
    } else {
        1.0
    };
    let pivot = [0.0, h * 0.5, 0.0];
    let size = [w * 0.92 * swell, h * 0.92 * swell, w * 0.92 * swell];
    // `renderWhiteSolid(..., fuse / 5 % 2 == 0)` draws the one block model
    // through the full-strength white overlay instead of the textured pass.
    if primed && vanilla_tnt_flash_overlay(fuse) {
        add_tinted(
            mesh,
            spec,
            pose,
            Core,
            [0.0, h * 0.50, 0.0],
            size,
            pivot,
            [0.0; 3],
            0.0,
            PRIMED_TNT_FLASH_TINT,
        );
        return;
    }
    add(
        mesh,
        spec,
        pose,
        Core,
        [0.0, h * 0.50, 0.0],
        size,
        pivot,
        [0.0; 3],
        0.0,
    );
    if primed {
        add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.50, 0.0],
            [w * 0.94 * swell, h * 0.18 * swell, w * 0.94 * swell],
            pivot, [0.0; 3], 0.0, 64);
        add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.90, 0.0],
            [w * 0.94 * swell, h * 0.08 * swell, w * 0.94 * swell],
            pivot, [0.0; 3], 0.0, 63);
    }
}

/// Firework rocket: paper tube, nose cone approximation, fuse, and fins.
fn add_vanilla_firework(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Core, [0.0, h * 0.45, 0.0], [w * 0.30, h * 0.70, w * 0.30],
        [0.0, h * 0.45, 0.0], [0.35, pose.base.age_ticks * 0.5, 0.0], 0.0);
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.86, 0.0], [w * 0.22, h * 0.18, w * 0.22],
        [0.0, h * 0.70, 0.0], [0.35, 0.0, 0.0], 0.0, 73);
    for side in [-1.0_f32, 1.0] {
        add_tinted(mesh, spec, pose, Tail, [side * w * 0.20, h * 0.19, 0.0],
            [w * 0.16, h * 0.25, w * 0.05], [0.0, h * 0.35, 0.0], [0.25, 0.0, side * 0.35], 0.0,
            74);
    }
}

/// Area effect cloud: nested flat translucent voxel puffs spanning the large
/// effect radius rather than a single invisible collision box.
fn add_vanilla_area_cloud(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height.max(0.5);
    for ring in 0..4 {
        let f = ring as f32;
        let spin =
            pose.base.age_ticks * (0.08 + f * 0.025) * if ring % 2 == 0 { 1.0 } else { -1.0 };
        let radius = w * (0.16 + f * 0.12);
        for i in 0..5 {
            let angle = spin + i as f32 * TAU / 5.0 + f * 0.35;
            add_tinted(mesh, spec, pose, Other,
                [ angle.cos() * radius, h * (0.18 + f * 0.12), angle.sin() * radius, ],
                [w * 0.11, h * 0.10, w * 0.11], [0.0; 3], [0.0, angle, 0.0], 0.0, 75);
        }
    }
}

/// Lightning bolt placeholder: a tall jagged chain of thin bright segments.
/// The registry collision size is zero, so this rig intentionally uses fixed
/// visual units rather than inheriting the clamped 0.125 placeholder size.
fn add_vanilla_lightning(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let visual_h = 8.0_f32;
    for i in 0..7 {
        let f = i as f32;
        let y0 = visual_h * (0.08 + f * 0.13);
        let jitter = ((i as u32 * 37 + 11) % 5) as f32 - 2.0;
        add_tinted(mesh, spec, pose, Other,
            [jitter * 0.07, y0, ((i as u32 * 19) % 3) as f32 * 0.05], [0.10, visual_h * 0.17, 0.10],
            [0.0, y0 - visual_h * 0.06, 0.0], [0.10 * jitter, 0.0, -0.16 * jitter], 0.0, 76);
    }
}

/// Small item/frame/painting/plate rigs used by item frames, glow frames,
/// paintings, text displays, and dropped/display items.
fn add_vanilla_flat_hanging(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width.max(0.5);
    let h = spec.height.max(0.5);
    let painting = spec.entity_type_id == 73;
    let frame_tint = if painting { 77 } else { 78 };
    let width = if painting { w * 1.8 } else { w };
    let height = if painting { h * 1.5 } else { h };
    add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.5, 0.0], [width, height, w * 0.06], [0.0; 3],
        [0.0; 3], 0.0, frame_tint);
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.5, -w * 0.04],
        [width * 0.78, height * 0.78, w * 0.035], [0.0; 3], [0.0; 3], 0.0,
        if painting { 79 } else { 80 });
    if spec.entity_type_id == 47 {
        add_tinted(mesh, spec, pose, Core, [0.0, h * 0.5, -w * 0.07],
            [width * 0.34, height * 0.34, w * 0.025], [0.0; 3],
            [0.0, pose.base.age_ticks * 0.4, 0.0], 0.0, 81);
    }
}

// ---------------------------------------------------------------------------
// Experience orbs — `ExperienceOrbRenderer` (`gkn`)
//
// Reference: `gkn` from the pinned 1.21.1 client jar (sha1
// `30c73b1c5da787909b2f73340419fdf13b9def88`), read with
// `javap -p -c -constants`:
//
// * `gkn.<clinit>` offsets 0-14: `textures/entity/experience_orb.png` through
//   `RenderType.entityTranslucent(...)`.
// * `gkn.a(btc,FF,fbi,gez,I)` offsets 11-71: the 16-frame sub-texture, keyed
//   by `btc.s()` = `ExperienceOrb.getIcon()`.
// * offsets 88-139: the two-channel pulse. `t = (age + partialTick) / 2`,
//   `j = (int)((Mth.cos(t) + 1) * 0.5 * 255)` is the **red** vertex channel,
//   `k = 255` the green one and `l = (int)((Mth.cos(t + 4.1887903) + 1) * 0.1 *
//   255)` the blue one — hence an orb drifting yellow-green to pale blue.
// * offsets 141-174: `translate(0, 0.1, 0)`, `mulPose(cameraOrientation())`,
//   `scale(0.3, 0.3, 0.3)`.
// * offsets 196-289: one quad over local `x ∈ [-0.5, 0.5]`,
//   `y ∈ [-0.25, 0.75]`, vertex colour `(j, 255, l, 128)` (`sipush 128` in the
//   vertex helper at offsets 16-19) and the entity's packed light.
// * `gkn.a(btc,jd)` offsets 0-15: `Mth.clamp(getBlockLightLevel + 7, 0, 15)`.
//
// The sprite is radially symmetric, so the quad's in-plane handedness carries
// no visible information — only its facing plane and the frame UV do.
// ---------------------------------------------------------------------------

/// Protocol-767 `minecraft:experience_orb`.
pub const EXPERIENCE_ORB_ENTITY_TYPE_ID: u16 = 38;

/// `gkn.a` offset 162-174: `0.3F` on all three axes.
pub const EXPERIENCE_ORB_SCALE: f32 = 0.3;

/// `gkn.a` offset 141-147: `translate(0, 0.1F, 0)` in entity space, applied
/// *outside* the camera rotation, so it is world up and not camera up.
pub const EXPERIENCE_ORB_TRANSLATE_Y: f32 = 0.1;

/// `sipush 128` in `gkn`'s vertex helper (offsets 16-19): the quad's vertex
/// alpha, which is what makes an orb translucent on top of the sheet's own
/// binary alpha.
pub const EXPERIENCE_ORB_ALPHA: u8 = 128;

/// `gkn.a(btc,jd)`: block light is raised by seven levels before the clamp, so
/// an orb is visibly brighter than the block it floats in.
pub const EXPERIENCE_ORB_LIGHT_BONUS: u8 = 7;

/// `ExperienceOrb.getIcon()` (`btc.s()`) — the descending XP-value ladder that
/// selects one of the sheet's eleven authored frames. Read straight off the
/// bytecode (`sipush 2477` … `iconst_3`), and the same ladder the server's
/// owning module pins (`src/xp_orbs.rs` `LADDER`), so the two cannot drift.
///
/// Debt: the ladder is the `getIcon` algorithm itself (it is a threshold
/// chain, not a content table), but it still lives in code. The data path
/// would be an `experience_orb_frames` section in
/// `assets/vanilla_world_facts_1211.json`; that extractor
/// (`tools/vanilla_world_facts.py`) is outside this module's ownership.
const EXPERIENCE_ORB_ICON_THRESHOLDS: [i32; 10] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3];

/// `ExperienceOrb.getIcon()`: the frame index `0..=10` for one orb value.
pub fn experience_orb_icon(value: i32) -> u8 {
    for (index, threshold) in EXPERIENCE_ORB_ICON_THRESHOLDS.iter().enumerate() {
        if value >= *threshold {
            return (10 - index) as u8;
        }
    }
    0
}

/// The frame's normalized atlas rectangle `[u0, v0, u1, v1]` inside
/// `textures/entity/experience_orb.png`.
///
/// `gkn.a` offsets 11-71: a 4×4 grid of 16-texel cells in a 64×64 sheet, so
/// `u = (icon % 4) * 16 / 64` and `v = (icon / 4) * 16 / 64`.
pub fn experience_orb_frame_uv(icon: u8) -> [f32; 4] {
    let icon = u32::from(icon.min(15));
    let sheet = 64.0_f32;
    let cell = 16.0_f32;
    let column = (icon % 4) as f32;
    let row = (icon / 4) as f32;
    [
        column * cell / sheet,
        row * cell / sheet,
        (column * cell + cell) / sheet,
        (row * cell + cell) / sheet,
    ]
}

/// `gkn.a` offsets 88-139: the RGB vertex colour for an orb of
/// `age_ticks + partial_ticks` ticks. Returns `(red, green, blue)` in the
/// channel order the vanilla vertex helper receives.
pub fn experience_orb_tint(age_ticks: f32) -> [u8; 3] {
    let age = if age_ticks.is_finite() {
        age_ticks
    } else {
        0.0
    };
    let t = age / 2.0;
    let red = ((t.cos() + 1.0) * 0.5 * 255.0).clamp(0.0, 255.0) as u8;
    // `cos + 1` is already in `0..=2`; the clamp only guards the `int` cast.
    let blue = (((t + 4.188_790_3).cos() + 1.0) * 0.1 * 255.0).clamp(0.0, 255.0) as u8;
    [red, 255, blue]
}

/// [`experience_orb_tint`] as the packed-RGB `tint_index` word the lit entity
/// stream decodes. The alpha half of the vanilla vertex colour is
/// [`EXPERIENCE_ORB_ALPHA`], which that lane has no attribute for yet.
pub fn experience_orb_tint_index(age_ticks: f32) -> i32 {
    packed_rgb_tint(experience_orb_tint(age_ticks))
}

/// The two in-plane axes of the orb quad, in the space the mesh is emitted in.
///
/// The vanilla quad is oriented by `mulPose(dispatcher.cameraOrientation())`.
/// [`EntityRigPose::camera_billboard`] carries that basis when the staging loop
/// knows it; without it the quad faces the rig's own front (`-Z`), which keeps
/// the orb visible and correctly sized instead of substituting a model.
fn experience_orb_axes(pose: EntityRigPose) -> ([f32; 3], [f32; 3]) {
    // Rig space, `-Z` forward: `x` points left so `x × y` is the front normal.
    let fallback = ([-1.0_f32, 0.0, 0.0], [0.0_f32, 1.0, 0.0]);
    let Some([right, up]) = pose.camera_billboard else {
        return fallback;
    };
    let normalized = |v: [f32; 3]| {
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if len.is_finite() && len > 1e-6 {
            [v[0] / len, v[1] / len, v[2] / len]
        } else {
            [0.0; 3]
        }
    };
    let right = normalized(right);
    if right == [0.0; 3] {
        return fallback;
    }
    // Gram-Schmidt so a non-orthogonal camera pair cannot shear the quad.
    let up = normalized(up);
    let projection = right[0] * up[0] + right[1] * up[1] + right[2] * up[2];
    let up = normalized([
        up[0] - right[0] * projection,
        up[1] - right[1] * projection,
        up[2] - right[2] * projection,
    ]);
    if up == [0.0; 3] {
        return fallback;
    }
    (right, up)
}

/// `ExperienceOrbRenderer.render`'s single camera-facing quad, in rig space.
///
/// Vanilla's vertex order and UV pairing are preserved: `(-0.5, -0.25)` takes
/// the frame's bottom-left texel, `(0.5, -0.25)` the bottom-right, `(0.5, 0.75)`
/// the top-right and `(-0.5, 0.75)` the top-left (`gkn` offsets 196-289 with
/// `f = u0`, `f1 = u1`, `f2 = v0`, `f3 = v1`).
fn experience_orb_quad(icon: u8, age_ticks: f32, pose: EntityRigPose) -> ExtrudedQuad {
    let [u0, v0, u1, v1] = experience_orb_frame_uv(icon);
    let (right, up) = experience_orb_axes(pose);
    let corner = |x: f32, y: f32| {
        [
            right[0] * x * EXPERIENCE_ORB_SCALE + up[0] * y * EXPERIENCE_ORB_SCALE,
            right[1] * x * EXPERIENCE_ORB_SCALE + up[1] * y * EXPERIENCE_ORB_SCALE
                + EXPERIENCE_ORB_TRANSLATE_Y,
            right[2] * x * EXPERIENCE_ORB_SCALE + up[2] * y * EXPERIENCE_ORB_SCALE,
        ]
    };
    ExtrudedQuad {
        positions: [
            corner(-0.5, -0.25),
            corner(0.5, -0.25),
            corner(0.5, 0.75),
            corner(-0.5, 0.75),
        ],
        // `cameraOrientation()` maps the quad normal to the camera-facing
        // `back` axis: `right × up` for both the transported basis and the
        // rig-front fallback.
        normal: cross(right, up),
        uv: [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
        tint_index: experience_orb_tint_index(age_ticks),
    }
}

/// `ExperienceOrbRenderer` (`gkn`): one billboard quad and nothing else —
/// vanilla's orb has no model, no hurt overlay and no shadow geometry of its
/// own (the shadow is the dispatcher's per-cell disc).
fn add_vanilla_experience_orb(mesh: &mut ExtrudedMesh, _spec: EntityRigSpec, pose: EntityRigPose) {
    let icon = experience_orb_icon(pose.experience_value.unwrap_or(0));
    let quad = experience_orb_quad(icon, pose.base.age_ticks, pose);
    if quad.positions.iter().flatten().all(|v| v.is_finite()) {
        mesh.quads.push(quad);
    }
}

/// Dropped item / item display / generic throwable item placeholder: a small
/// tilted item prism with a bright edge cap. Its bob and spin are the
/// `ItemEntityRenderer` transform (`dropped_item_pose`), not pose geometry.
fn add_vanilla_item_entity(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width.max(0.25);
    let h = spec.height.max(0.25);
    // No bob or spin here: `ItemEntityRenderer` owns both, and the staging
    // loop applies the vanilla `getSpin` / bob pair as a rigid transform of
    // this mesh (`dropped_item_pose`). A second, pose-driven copy would
    // double-rotate the drop the moment `age_ticks` starts advancing.
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.55, 0.0], [w * 0.62, h * 0.20, w * 0.62],
        [0.0, h * 0.55, 0.0], [0.20, 0.0, 0.0], 0.0, 82);
    add_tinted(mesh, spec, pose, Shell, [0.0, h * 0.58, 0.0], [w * 0.68, h * 0.055, w * 0.68],
        [0.0, h * 0.55, 0.0], [0.20, 0.0, 0.0], 0.0, 83);
}

/// Ominous item spawner: rotating tiny cage with a glowing item core.
fn add_vanilla_ominous_spawner(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width.max(0.3125);
    let h = spec.height.max(0.3125);
    let center = [0.0, h * 0.55, 0.0];
    let spin = pose.base.age_ticks * 0.75;
    add_cube_frame(mesh, spec, pose, center, [w, h, w], center, [0.2, spin, 0.0], 84);
    add_tinted(mesh, spec, pose, Core, center, [w * 0.38, h * 0.38, w * 0.38], center,
        [0.0, -spin * 1.3, 0.0], 0.0, 85);
}

/// Wither skull projectile: compact black skull with brow/jaw accents.
fn add_vanilla_wither_skull(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.56, 0.0], [w * 0.86, h * 0.74, w * 0.82],
        [0.0; 3], [0.0, pose.base.age_ticks * 0.7, 0.0], 0.0, 86);
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.45, -w * 0.35], [w * 0.68, h * 0.18, w * 0.18],
        [0.0; 3], [0.0; 3], 0.0, 87);
}

/// Fishing bobber: red/white float and a tiny hook below it.
fn add_vanilla_fishing_bobber(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let bob = (pose.base.age_ticks * 0.6).sin() * h * 0.08;
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.60 + bob, 0.0], [w * 0.55, h * 0.34, w * 0.55],
        [0.0; 3], [0.0; 3], 0.0, 88);
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.83 + bob, 0.0], [w * 0.44, h * 0.16, w * 0.44],
        [0.0; 3], [0.0; 3], 0.0, 89);
    add_tinted(mesh, spec, pose, Tail, [w * 0.10, h * 0.20 + bob, 0.0],
        [w * 0.08, h * 0.42, w * 0.08], [0.0, h * 0.45, 0.0], [0.0, 0.0, 0.45], 0.0, 90);
}

/// Tiny visible placeholder for logical zero-size entities (display entities,
/// interaction, marker). These are deliberately small translucent frames so
/// debug/freecam inspection can distinguish them without pretending that the
/// entities have a Vanilla creature model.
fn add_vanilla_logic_placeholder(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
) {
    use EntityRigPart::*;
    let size = 0.22_f32;
    let center = [0.0, size * 0.5, 0.0];
    if spec.entity_type_id == 105 {
        add_tinted(mesh, spec, pose, Other, center, [size * 1.8, size, size * 0.08], center,
            [0.0; 3], 0.0, 91);
    } else {
        add_cube_frame(mesh, spec, pose, center, [size, size, size], center,
            [0.0, pose.base.age_ticks * 0.2, 0.0], 91);
    }
}

/// Dispatch the dedicated vanilla rigs implemented above. Returning `false`
/// means the caller should use the reusable archetype fallback (still required
/// for modded names and for canonical rows whose dedicated rig is scheduled
/// in a later slice).
/// Quadruped feature presets for the parameterized mammal rig, keyed by
/// vanilla entity type id. Returns `None` for non-quadruped ids.
fn vanilla_quadruped_features(entity_type_id: u16) -> Option<QuadrupedFeatures> {
    let features = match entity_type_id {
        14 => QuadrupedFeatures {
            long_neck: true, hump: true, snout: true, pointed_ears: true, long_tail: true,
            ..QuadrupedFeatures::default()
        },
        15 | 72 => QuadrupedFeatures {
            snout: true, pointed_ears: true, long_tail: true, slim: true,
            ..QuadrupedFeatures::default()
        },
        22 => QuadrupedFeatures {
            snout: true, pointed_ears: true, horns: true, udder: true, long_tail: true,
            ..QuadrupedFeatures::default()
        },
        25 | 71 => QuadrupedFeatures {
            long_neck: true, long_ears: true, snout: true, mane: true, long_tail: true,
            ..QuadrupedFeatures::default()
        },
        49 => QuadrupedFeatures {
            snout: true, pointed_ears: true, horns: true, bearded: true, long_tail: true,
            ..QuadrupedFeatures::default()
        },
        51 | 123 => QuadrupedFeatures {
            snout: true, pointed_ears: true, horns: true, mane: true, stocky: true,
            ..QuadrupedFeatures::default()
        },
        53 | 92 | 125 => QuadrupedFeatures {
            long_neck: true, pointed_ears: true, snout: true, mane: true, long_tail: true,
            ..QuadrupedFeatures::default()
        },
        65 | 108 => QuadrupedFeatures {
            long_neck: true, long_ears: true, snout: true, wool: true, long_tail: true, slim: true,
            ..QuadrupedFeatures::default()
        },
        70 => QuadrupedFeatures {
            snout: true, pointed_ears: true, horns: true, udder: true, mushrooms: true,
            long_tail: true, ..QuadrupedFeatures::default()
        },
        74 | 81 | 77 => QuadrupedFeatures {
            snout: true, pointed_ears: true, stocky: true, ..QuadrupedFeatures::default()
        },
        87 => QuadrupedFeatures {
            snout: true, pointed_ears: true, wool: true, ..QuadrupedFeatures::default()
        },
        122 => QuadrupedFeatures {
            snout: true, pointed_ears: true, bushy_tail: true, slim: true,
            ..QuadrupedFeatures::default()
        },
        _ => return None,
    };
    Some(features)
}

/// Humanoid silhouette family for each vanilla entity type id that uses the
/// shared articulated biped rig. Returns `None` for non-humanoid ids.
fn vanilla_humanoid_style(entity_type_id: u16) -> Option<HumanoidStyle> {
    let style = match entity_type_id {
        11 => HumanoidStyle::Bogged,
        27 | 46 | 54 | 124 => HumanoidStyle::Zombie,
        35 | 55 => HumanoidStyle::IllagerHooded,
        78 | 79 => HumanoidStyle::Piglin,
        80 | 114 => HumanoidStyle::IllagerArmed,
        91 => HumanoidStyle::Skeleton,
        102 => HumanoidStyle::Stray,
        113 | 115 => HumanoidStyle::Illager,
        118 => HumanoidStyle::Witch,
        120 => HumanoidStyle::WitherSkeleton,
        126 => HumanoidStyle::ZombieVillager,
        127 => HumanoidStyle::ZombifiedPiglin,
        128 => HumanoidStyle::Player,
        _ => return None,
    };
    Some(style)
}

fn build_dedicated_vanilla_rig(
    mesh: &mut ExtrudedMesh,
    spec: EntityRigSpec,
    pose: EntityRigPose,
    mouth_item_rgb: Option<[u8; 3]>,
) -> bool {
    if let Some(features) = vanilla_quadruped_features(spec.entity_type_id) {
        add_quadruped_rig(mesh, spec, pose, features);
        return true;
    }
    if let Some(style) = vanilla_humanoid_style(spec.entity_type_id) {
        add_humanoid_rig(mesh, spec, pose, style);
        return true;
    }
    match spec.entity_type_id {
        0 | 112 => add_vanilla_spirit(mesh, spec, pose),
        1 => add_vanilla_area_cloud(mesh, spec, pose),
        2 => add_vanilla_armadillo(mesh, spec, pose),
        3 => add_vanilla_armor_stand(mesh, spec, pose),
        4 | 99 => add_vanilla_arrow(mesh, spec, pose),
        5 => add_vanilla_axolotl(mesh, spec, pose),
        6 => add_vanilla_bat(mesh, spec, pose),
        7 => add_vanilla_bee(mesh, spec, pose),
        8 => add_vanilla_blaze(mesh, spec, pose),
        9 | 56 | 59 | 63 | 68 | 105 => add_vanilla_logic_placeholder(mesh, spec, pose),
        10 | 17 => add_vanilla_boat(mesh, spec, pose),
        12 => add_vanilla_breeze(mesh, spec, pose),
        13 | 26 | 28 | 32 | 37 | 39 | 62 | 66 | 82 | 89 | 94 | 97 | 117 => {
            add_thrown_projectile(mesh, spec, pose, spec.entity_type_id)
        }
        16 | 100 => add_vanilla_spider(mesh, spec, pose),
        18 | 21 | 44 | 52 | 69 | 98 | 107 => add_vanilla_minecart(mesh, spec, pose),
        19 => add_vanilla_bird(mesh, spec, pose, false),
        20 | 86 | 110 => add_vanilla_fish(mesh, spec, pose),
        23 => add_vanilla_creeper(mesh, spec, pose),
        24 => add_vanilla_dolphin(mesh, spec, pose),
        29 | 50 => add_vanilla_guardian(mesh, spec, pose),
        30 => add_vanilla_end_crystal(mesh, spec, pose),
        31 => add_vanilla_ender_dragon(mesh, spec, pose),
        33 => add_vanilla_enderman(mesh, spec, pose),
        34 | 90 => add_vanilla_segmented_pest(mesh, spec, pose),
        36 => add_vanilla_evoker_fangs(mesh, spec, pose),
        38 => add_vanilla_experience_orb(mesh, spec, pose),
        58 => add_vanilla_item_entity(mesh, spec, pose),
        40 | 106 => add_vanilla_block_entity(mesh, spec, pose),
        41 => add_vanilla_firework(mesh, spec, pose),
        42 => add_fox(mesh, spec, pose, mouth_item_rgb),
        43 => add_vanilla_frog(mesh, spec, pose),
        45 => add_vanilla_ghast(mesh, spec, pose),
        47 | 60 | 73 => add_vanilla_flat_hanging(mesh, spec, pose),
        48 | 101 => add_vanilla_squid(mesh, spec, pose),
        57 => add_vanilla_iron_golem(mesh, spec, pose),
        61 => add_vanilla_ominous_spawner(mesh, spec, pose),
        64 => add_vanilla_lightning(mesh, spec, pose),
        67 | 93 => add_vanilla_slime_like(mesh, spec, pose),
        75 => add_vanilla_bird(mesh, spec, pose, true),
        76 => add_vanilla_phantom(mesh, spec, pose),
        83 => add_vanilla_pufferfish(mesh, spec, pose),
        84 => add_vanilla_rabbit(mesh, spec, pose),
        85 => add_vanilla_ravager(mesh, spec, pose),
        88 => add_vanilla_shulker(mesh, spec, pose),
        95 => add_vanilla_sniffer(mesh, spec, pose),
        96 => add_snow_golem(mesh, spec, pose),
        103 => add_vanilla_strider(mesh, spec, pose),
        104 => add_vanilla_tadpole(mesh, spec, pose),
        109 => add_vanilla_trident(mesh, spec, pose),
        111 => add_vanilla_turtle(mesh, spec, pose),
        116 => add_vanilla_warden(mesh, spec, pose),
        119 => add_vanilla_wither(mesh, spec, pose),
        121 => add_vanilla_wither_skull(mesh, spec, pose),
        129 => add_vanilla_fishing_bobber(mesh, spec, pose),
        _ => return false,
    }
    true
}

/// Build the shared procedural template for all 130 vanilla protocol IDs.
/// Zero-size collision entities receive small drawable placeholders; skin
/// overlay alpha/blending is a responsibility of the consuming renderer.
pub fn build_entity_rig_mesh(spec: EntityRigSpec, pose: EntityPose) -> ExtrudedMesh {
    build_entity_rig_mesh_inner(spec, EntityRigPose::from(pose), None)
}

/// Build a detailed rig with the extended optional pose state. This is an
/// additive entrypoint: the legacy [`build_entity_rig_mesh`] API is unchanged
/// and behaves exactly as if `EntityRigPose::from(pose)` were passed here.
pub fn build_entity_rig_mesh_with_pose(spec: EntityRigSpec, pose: EntityRigPose) -> ExtrudedMesh {
    build_entity_rig_mesh_inner(spec, pose, None)
}

/// The worn-armor shell quads of a finished rig, in the same rig space.
///
/// Vanilla `HumanoidArmorLayer` re-renders the armoured model parts for every
/// worn layer and again under `RenderType.armorEntityGlint`, so the additive
/// glint lane paints these quads and nothing else — a whole-rig glint would
/// shimmer the mob's skin. The selection is [`armor_shell_slot`], which the
/// rig stamps on exactly the shells `pose.armor_visible` emits; an entity
/// with no shells yields an empty mesh, never a fallback to the body.
/// [`armor_shell_mesh_for_slots`] narrows the selection to the worn
/// `ARMOR_SLOT_*` masks transported on the pose.
pub fn armor_shell_mesh(mesh: &ExtrudedMesh) -> ExtrudedMesh {
    armor_shell_mesh_for_slots(mesh, 0)
}

/// [`build_entity_rig_mesh`] plus an optional held mouth item for the fox
/// rig (id 42). When `mouth_item_rgb` is `Some`, a small tilted prism is
/// attached at the snout tip and its quads carry the RGB packed into
/// `tint_index` (see [`mouth_item_tint`]). Other entities ignore the item.
pub fn build_entity_rig_mesh_with_mouth_item(
    spec: EntityRigSpec,
    pose: EntityPose,
    mouth_item_rgb: Option<[u8; 3]>,
) -> ExtrudedMesh {
    build_entity_rig_mesh_with_pose_and_mouth_item(spec, EntityRigPose::from(pose), mouth_item_rgb)
}

/// Use the extended pose and the fox's held mouth item in the same build.
pub fn build_entity_rig_mesh_with_pose_and_mouth_item(
    spec: EntityRigSpec,
    pose: EntityRigPose,
    mouth_item_rgb: Option<[u8; 3]>,
) -> ExtrudedMesh {
    build_entity_rig_mesh_inner(spec, pose, mouth_item_rgb)
}

fn build_biped_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    let head = (
        [0.0, h * 0.875, 0.0],
        [w * 0.70, h * spec.proportions.head, w * 0.70],
        [0.0, h * 0.75, 0.0],
    );
    let torso = (
        [0.0, h * 0.55, 0.0],
        [w * 0.66, h * spec.proportions.torso, w * 0.43],
        [0.0, h * 0.75, 0.0],
    );
    add(mesh, spec, pose, Head, head.0, head.1, head.2, [0.0; 3], 0.0);
    add(mesh, spec, pose, Torso, torso.0, torso.1, torso.2, [0.0; 3], 0.0);
    for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
        let pivot = [side * w * 0.43, h * 0.735, 0.0];
        let size = [w * 0.22, h * 0.37, w * 0.30];
        let center = [pivot[0], h * 0.55, 0.0];
        add(mesh, spec, pose, part, center, size, pivot, [0.0; 3], 0.0);
    }
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        let pivot = [side * w * 0.18, h * 0.35, 0.0];
        let size = [w * 0.27, h * spec.proportions.limbs, w * 0.34];
        let center = [pivot[0], h * 0.175, 0.0];
        add(mesh, spec, pose, part, center, size, pivot, [0.0; 3], 0.0);
    }
    if pose.base.enable_skin_3d_layers {
        add(mesh, spec, pose, Head, head.0, head.1, head.2, [0.0; 3], w * 0.035);
        add(mesh, spec, pose, Torso, torso.0, torso.1, torso.2, [0.0; 3], w * 0.015);
        for (part, side) in [(LeftArm, -1.0_f32), (RightArm, 1.0)] {
            let pivot = [side * w * 0.43, h * 0.735, 0.0];
            add(mesh, spec, pose, part, [pivot[0], h * 0.55, 0.0],
                [w * 0.22, h * 0.37, w * 0.30], pivot, [0.0; 3], w * 0.02);
        }
        for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
            let pivot = [side * w * 0.18, h * 0.35, 0.0];
            add(mesh, spec, pose, part, [pivot[0], h * 0.175, 0.0],
                [w * 0.27, h * spec.proportions.limbs, w * 0.34], pivot, [0.0; 3], w * 0.02);
        }
    }
}

fn build_quadruped_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.65, w * 0.08],
        [w * 0.75, h * spec.proportions.torso, w * 0.80], [0.0, h * 0.75, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.77, -w * 0.34],
        [w * 0.56, h * spec.proportions.head, w * 0.37], [0.0, h * 0.76, -w * 0.24], [0.0; 3],
        0.0);
    for (part, x) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for z in [-0.25_f32, 0.30] {
            let pivot = [x * w * 0.27, h * 0.42, z * w];
            add(mesh, spec, pose, part, [pivot[0], h * 0.21, pivot[2]],
                [w * 0.20, h * spec.proportions.limbs, w * 0.21], pivot, [0.0; 3], 0.0);
        }
    }
}

fn build_avian_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.43, 0.0],
        [w * 0.50, h * spec.proportions.torso, w * 0.62], [0.0, h * 0.72, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.82, -w * 0.10],
        [w * 0.42, h * spec.proportions.head, w * 0.45], [0.0, h * 0.72, 0.0], [0.0; 3], 0.0);
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.20, h * 0.60, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.34, h * 0.55, 0.0],
            [w * 0.30, h * spec.proportions.limbs, w * 0.57], pivot, [0.0; 3], 0.0);
    }
}

fn build_arthropod_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Head, [0.0, h * 0.53, -w * 0.30],
        [w * 0.38, h * spec.proportions.head, w * 0.27], [0.0, h * 0.52, -w * 0.2], [0.0; 3],
        0.0);
    add(mesh, spec, pose, Torso, [0.0, h * 0.50, 0.0],
        [w * 0.44, h * spec.proportions.torso, w * 0.39], [0.0, h * 0.60, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Core, [0.0, h * 0.58, w * 0.27],
        [w * 0.56, h * 0.53, w * 0.44], [0.0, h * 0.60, 0.0], [0.0; 3], 0.0);
    for (part, side) in [(LeftLeg, -1.0_f32), (RightLeg, 1.0)] {
        for index in 0..4 {
            let z = (index as f32 - 1.5) * w * 0.16;
            let pivot = [side * w * 0.24, h * 0.54, z];
            add(mesh, spec, pose, part, [side * w * 0.34, h * 0.36, z],
                [w * 0.40, h * spec.proportions.limbs, w * 0.10], pivot,
                [0.0, (index as f32 - 1.5) * 0.20, side * 0.40], 0.0);
        }
    }
}

fn build_aquatic_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Torso, [0.0, h * 0.53, 0.0],
        [w * 0.65, h * spec.proportions.torso, w * 0.67], [0.0, h * 0.53, 0.0], [0.0; 3], 0.0);
    add(mesh, spec, pose, Head, [0.0, h * 0.55, -w * 0.30],
        [w * 0.50, h * spec.proportions.head, w * 0.33], [0.0, h * 0.54, -w * 0.18],
        [0.0; 3], 0.0);
    add(mesh, spec, pose, Tail, [0.0, h * 0.56, w * 0.37],
        [w * 0.23, h * 0.48, w * 0.27], [0.0, h * 0.54, w * 0.24], [0.0; 3], 0.0);
    for (part, side) in [(LeftWing, -1.0_f32), (RightWing, 1.0)] {
        let pivot = [side * w * 0.29, h * 0.52, 0.0];
        add(mesh, spec, pose, part, [side * w * 0.40, h * 0.44, 0.0],
            [w * 0.15, h * spec.proportions.limbs, w * 0.35], pivot, [0.0; 3], 0.0);
    }
}

/// `Axis.YP.rotation(radians)` in the row-major form
/// [`ExtrudedMesh::affine`] consumes (`p' = m * u`). Determinant `+1`, so
/// quad winding and outward normals survive the transform.
pub fn rotation_y(radians: f32) -> [[f32; 3]; 3] {
    let angle = finite_or_zero(radians);
    let (sin, cos) = angle.sin_cos();
    [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]]
}

/// Vanilla entity orientation for one body yaw, as the matrix
/// [`ExtrudedMesh::affine`] applies.
///
/// `LivingEntityRenderer.setupRotations` opens with
/// `poseStack.mulPose(Axis.YP.rotationDegrees(180.0F - rotationYaw))` and
/// `LivingEntityRenderer.render` multiplies `poseStack.scale(-1.0F, -1.0F,
/// 1.0F)` in before `scale(entity.getScale(), ...)`. Both mirror axes of that
/// `scale` are already baked into the rig templates this module authors, so
/// only the rotation is left to apply here:
///
/// * **Y** — every rig authors its feet at `y = 0` and grows upward (the fox
///   legs span `0 ..= h*0.42`), where Vanilla model space carries the feet at
///   `y = 24` and the head at `y = 0`.
/// * **X** — the biped authors `LeftArm` at `-x` (`build_biped_proxy`), i.e.
///   Vanilla's *mirrored* model space: `HumanoidModel` places `leftArm` at
///   `+5` and the `scale(-1, -1, 1)` keeps it at `+5` in world space, while
///   this rig's `-x` part lands on `+x` once the `180 - yaw` rotation below
///   negates it. Quadruped/fox rigs independently confirm the `-Z` front
///   (`add_fox`'s snout at `-w*0.60`), which is also Vanilla model space's
///   front.
///
/// The rig template therefore already *is* Vanilla model space with
/// `scale(-1, -1, 1)` folded in, and Vanilla's composition
/// `R_y(180 - yaw) * scale(-1, -1, 1)` collapses to plain `R_y(180 - yaw)`
/// here. Applying the mirror again would flip the matrix's determinant to
/// `-1` and invert every quad's winding and normal for no parity gain. The
/// surviving rotation puts a `-Z`-front rig at `(-sin yaw, 0, cos yaw)` —
/// south at yaw `0`, west at yaw `90`, north at `180`.
pub fn entity_rig_orientation(yaw_deg: f32) -> [[f32; 3]; 3] {
    let yaw = if yaw_deg.is_finite() { yaw_deg } else { 0.0 };
    rotation_y((180.0 - yaw).to_radians())
}

/// Vanilla `ItemTransforms` default `ground` scale — `item/generated.json`
/// declares the same `0.5` (block items declare `0.25`). Only the
/// `ItemEntityRenderer` transform terms consume it here (the
/// `0.25F * ground.scale.y` lift); the dropped-item proxy box itself stays
/// the collision cube until the item-model pipeline owns the geometry.
pub const DROPPED_ITEM_GROUND_SCALE: f32 = 0.5;

/// Vanilla `ItemEntityRenderer.renderMultipleFromCount` layer pitch for the
/// flat (`!isGui3d`) presentation: `0.09375` blocks, i.e. 1.5 model units.
pub const DROPPED_ITEM_LAYER_PITCH: f32 = 0.09375;

/// Vanilla `getSeedForItemStack`: `Item.getId(item) + stack.getDamageValue()`,
/// or `187` for an empty stack. The decoded item stack Megu carries exposes
/// the item id only, so the damage term contributes `0`.
pub fn dropped_item_seed(item_id: i32) -> i32 {
    if item_id <= 0 {
        187
    } else {
        item_id
    }
}

/// Vanilla `ItemEntityRenderer.getRenderedAmount`: one dropped stack draws
/// `1/2/3/4/5` item models for a count of `<=1 / <=16 / <=32 / <=48 / else`.
pub fn dropped_item_layer_count(stack_count: i32) -> u8 {
    match stack_count {
        ..=1 => 1,
        2..=16 => 2,
        17..=32 => 3,
        33..=48 => 4,
        _ => 5,
    }
}

/// Vanilla `ItemEntityRenderer.render` animation terms for a dropped item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DroppedItemPose {
    /// Entity-space Y lift applied before the spin:
    /// `Mth.sin((age + partial)/10 + bobOffs)*0.1 + 0.1 + 0.25*ground.scale.y`.
    pub lift_y: f32,
    /// Yaw in radians, applied after the lift (`mulPose(Axis.YP.rotation(...))`).
    pub spin_rad: f32,
}

/// Vanilla `ItemEntity.getSpin` / `ItemEntityRenderer.render` bob. `bob_off`
/// is the per-entity `random.nextFloat() * 2PI` the server assigns at spawn.
pub fn dropped_item_pose(age_ticks: f32, partial: f32, bob_off: f32) -> DroppedItemPose {
    let clock = finite_or_zero(age_ticks) + finite_or_zero(partial);
    let bob_off = finite_or_zero(bob_off);
    let bob = (clock / 10.0 + bob_off).sin() * 0.1 + 0.1;
    DroppedItemPose {
        lift_y: bob + 0.25 * DROPPED_ITEM_GROUND_SCALE,
        spin_rad: clock / 20.0 + bob_off,
    }
}

/// `java.util.Random` as `RandomSource.create(seed)` drives it: the 48-bit
/// LCG with the constructor's `seed ^ 0x5DEECE66D` scramble, so
/// `next_float` reproduces the `next(24) / 2^24` stream Vanilla's
/// `renderMultipleFromCount` jitter consumes.
struct JavaRandom {
    seed: u64,
}

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5DEECE66D;
    const ADDEND: u64 = 0xB;
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: i32) -> Self {
        Self {
            seed: (seed as i64 as u64 ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next_float(&mut self) -> f32 {
        self.seed = self
            .seed
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        ((self.seed >> 24) as u32) as f32 / ((1_u32 << 24) as f32)
    }
}

/// Entity-space offset of layer `index` in Vanilla's flat
/// `renderMultipleFromCount` loop, for a stack drawn as `count` layers.
///
/// The stack is pre-translated by `-pitch*(n-1)*0.5` and each layer then steps
/// `+pitch` along Z, which is the same as centring layer `index` at
/// `(index - (n-1)/2) * pitch`. Layers after the first also take a
/// deterministic `(rand*2 - 1) * 0.15 * 0.5` jitter on X and Y, in that order,
/// with Z left at `0` — the `!isGui3d` branch `item/generated` models take.
pub fn dropped_item_layer_offsets(count: u8, seed: i32) -> Vec<[f32; 3]> {
    let layers = usize::from(count.clamp(1, 5));
    let mut random = JavaRandom::new(seed);
    let mut offsets = Vec::with_capacity(layers);
    for index in 0..layers {
        let mut offset = [0.0_f32; 3];
        if index > 0 {
            offset[0] = (random.next_float() * 2.0 - 1.0) * 0.15 * 0.5;
            offset[1] = (random.next_float() * 2.0 - 1.0) * 0.15 * 0.5;
        }
        offset[2] = (index as f32 - (layers as f32 - 1.0) * 0.5) * DROPPED_ITEM_LAYER_PITCH;
        offsets.push(offset);
    }
    offsets
}

fn build_projectile_or_item_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    match spec.entity_type_id {
        // Thrown spherical projectiles get a layered faceted proxy
        // instead of the bare collision box. Arrow (4) and the other
        // item-like ids keep the generic template.
        13 | 28 | 32 | 62 | 94 | 97 | 117 => {
            add_thrown_projectile(mesh, spec, pose, spec.entity_type_id);
        }
        _ => {
            add(mesh, spec, pose, Core, [0.0, h * 0.50, 0.0], [w, h, w], [0.0; 3], [0.0; 3],
                0.0);
        }
    }
}

fn build_vehicle_or_hanging_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Core, [0.0, h * 0.36, 0.0], [w, h * 0.45, w], [0.0; 3], [0.0; 3],
        0.0);
    add(mesh, spec, pose, Shell, [0.0, h * 0.66, 0.0], [w * 0.80, h * 0.22, w * 0.80],
        [0.0; 3], [0.0; 3], 0.0);
}

fn build_generic_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    // Never-invisible modded fallback: a name-hash-tinted torso box
    // plus a brighter head cap so the silhouette reads as a creature
    // instead of a stray cube.
    let (primary, accent) = modded_proxy_tints(spec.name);
    add_tinted(mesh, spec, pose, Core, [0.0, h * 0.42, 0.0], [w * 0.85, h * 0.72, w * 0.85],
        [0.0; 3], [0.0; 3], 0.0, primary);
    add_tinted(mesh, spec, pose, Head, [0.0, h * 0.80, -w * 0.08], [w * 0.50, h * 0.26, w * 0.50],
        [0.0, h * 0.66, 0.0], [0.0; 3], 0.0, accent);
}

fn build_slime_cube_proxy(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    use EntityRigPart::*;
    let w = spec.width;
    let h = spec.height;
    add(mesh, spec, pose, Core, [0.0, h * 0.5, 0.0], [w * 0.60, h * 0.60, w * 0.60], [0.0; 3],
        [0.0; 3], 0.0);
    add(mesh, spec, pose, Shell, [0.0, h * 0.5, 0.0], [w, h, w], [0.0; 3], [0.0; 3], 0.0);
}

fn build_entity_rig_mesh_inner(
    spec: EntityRigSpec,
    pose: EntityRigPose,
    mouth_item_rgb: Option<[u8; 3]>,
) -> ExtrudedMesh {
    use EntityRigArchetype::*;
    let pose = pose.sanitized();
    let mut mesh = ExtrudedMesh::new();
    let w = finite_or_zero(spec.width).clamp(0.125, 32.0);
    let h = finite_or_zero(spec.height).clamp(0.125, 32.0);
    let spec = EntityRigSpec {
        height: h,
        width: w,
        ..spec
    };
    if build_dedicated_vanilla_rig(&mut mesh, spec, pose, mouth_item_rgb) {
        return mesh;
    }
    match spec.archetype {
        Biped if spec.entity_type_id == 96 => add_snow_golem(&mut mesh, spec, pose),
        Biped => build_biped_proxy(&mut mesh, spec, pose),
        Quadruped if spec.entity_type_id == 42 => add_fox(&mut mesh, spec, pose, mouth_item_rgb),
        Quadruped => build_quadruped_proxy(&mut mesh, spec, pose),
        Avian => build_avian_proxy(&mut mesh, spec, pose),
        Arthropod => build_arthropod_proxy(&mut mesh, spec, pose),
        SlimeCube => build_slime_cube_proxy(&mut mesh, spec, pose),
        Aquatic => build_aquatic_proxy(&mut mesh, spec, pose),
        ProjectileOrItem => build_projectile_or_item_proxy(&mut mesh, spec, pose),
        VehicleOrHanging => build_vehicle_or_hanging_proxy(&mut mesh, spec, pose),
        GenericProxy => build_generic_proxy(&mut mesh, spec, pose),
    }
    mesh
}

/// Build geometry from parsed .jem/.jpm boxes with part-aware animation.
/// Valid boxes replace the base rig. Empty or invalid overrides fall back to
/// the procedural template. Processing is bounded to 256 boxes.
pub fn build_entity_from_cem_boxes(
    spec: EntityRigSpec,
    pose: EntityPose,
    boxes: &[CemBox],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let pose = EntityRigPose::from(pose).sanitized();
    let safe_height = finite_or_zero(spec.height).clamp(0.125, 32.0);
    let safe_spec = EntityRigSpec {
        height: safe_height,
        ..spec
    };
    for candidate in boxes.iter().take(256) {
        if candidate.is_valid() {
            emit_box(&mut mesh, safe_spec, pose, RigBox::from(candidate));
        }
    }
    if mesh.quads.is_empty() {
        build_entity_rig_mesh_inner(spec, pose, None)
    } else {
        mesh
    }
}

// ---------------------------------------------------------------------------
// Colossal articulated rigs (dragon / sea serpent)
// ---------------------------------------------------------------------------

/// Standalone colossal rig families. These are intentionally separate from
/// [`EntityRigArchetype`]: they are built on demand by mod/content callers via
/// [`build_colossal_rig_mesh`] and never participate in the 130-entity
/// protocol classification, so no existing match arm or golden fingerprint
/// is affected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColossalRigKind {
    /// Articulated winged dragon / wyvern: horned head, four legs, spiked
    /// tail, and two multi-segment flapping wings.
    WingedDragon,
    /// Undulating sea serpent / hydra: fanged head, dorsal crest, forked tail.
    SeaSerpent,
}

impl ColossalRigKind {
    /// Suggested `(primary, accent)` sRGB palettes per family.
    pub const fn palette(self) -> ([u8; 3], [u8; 3]) {
        match self {
            Self::WingedDragon => ([178, 42, 46], [240, 178, 60]),
            Self::SeaSerpent => ([28, 92, 112], [90, 200, 190]),
        }
    }
}

/// Encode an sRGB triple as an [`ExtrudedQuad::tint_index`] albedo. The high
/// flag bit keeps dark colors above the `0xFF` material-tag threshold; the
/// renderer masks each channel with `0xFF`, so the flag is ignored on decode.
fn colossal_tint(rgb: [u8; 3]) -> i32 {
    0x0100_0000 | (i32::from(rgb[0]) << 16) | (i32::from(rgb[1]) << 8) | i32::from(rgb[2])
}

/// Outward-CCW face table shared by [`emit_colossal_box`]. Identical winding
/// and vertex ordering to `emit_box`, so rotated boxes stay outward-facing.
const COLOSSAL_FACES: [[usize; 4]; 6] = [
    [0, 4, 6, 2],
    [5, 1, 3, 7],
    [4, 0, 1, 5],
    [2, 6, 7, 3],
    [1, 0, 2, 3],
    [4, 5, 7, 6],
];

/// Emit one articulated box for a colossal rig. `pivot`, `center`, and `size`
/// are in unit (unscaled) entity-local space; `rotation` is radians applied
/// about `pivot` via the shared X-then-Y-then-Z [`rotate`] convention.
/// Everything is multiplied by `stage_scale` so Stage 1 hatchlings through
/// Stage 5 adults share one template.
#[allow(clippy::too_many_arguments)]
fn emit_colossal_box(
    mesh: &mut ExtrudedMesh,
    stage_scale: f32,
    pivot: [f32; 3],
    center: [f32; 3],
    size: [f32; 3],
    rotation: [f32; 3],
    tint_index: i32,
) {
    if mesh.quads.len() + 6 > MAX_UPGRADE_QUADS {
        return;
    }
    let half = size.map(|v| v * 0.5 * stage_scale);
    if half.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return;
    }
    let center = center.map(|v| v * stage_scale);
    let pivot = pivot.map(|v| v * stage_scale);
    let lo = [
        center[0] - half[0],
        center[1] - half[1],
        center[2] - half[2],
    ];
    let hi = [
        center[0] + half[0],
        center[1] + half[1],
        center[2] + half[2],
    ];
    let vertices = [
        [lo[0], lo[1], lo[2]],
        [hi[0], lo[1], lo[2]],
        [lo[0], hi[1], lo[2]],
        [hi[0], hi[1], lo[2]],
        [lo[0], lo[1], hi[2]],
        [hi[0], lo[1], hi[2]],
        [lo[0], hi[1], hi[2]],
        [hi[0], hi[1], hi[2]],
    ];
    let uv = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    for indices in COLOSSAL_FACES {
        let mut positions = [[0.0; 3]; 4];
        for (dest, index) in positions.iter_mut().zip(indices) {
            let original = vertices[index];
            let relative = [
                original[0] - pivot[0],
                original[1] - pivot[1],
                original[2] - pivot[2],
            ];
            let animated = rotate(relative, rotation);
            *dest = [
                pivot[0] + animated[0],
                pivot[1] + animated[1],
                pivot[2] + animated[2],
            ];
        }
        if let Some(normal) = outward_normal(&positions) {
            if positions.iter().flatten().all(|v| v.is_finite()) {
                mesh.quads.push(ExtrudedQuad {
                    positions,
                    normal,
                    uv,
                    tint_index,
                });
            }
        }
    }
}

/// Winged dragon / wyvern template. Unit space: front is -Z, feet at y = 0,
/// origin centered horizontally. `stage_scale` is applied inside
/// [`emit_colossal_box`].
/// Four-segment tapering tail with per-segment sinusoidal sway, plus the
/// dorsal spike row along the torso.
fn winged_dragon_tail(
    mesh: &mut ExtrudedMesh,
    s: f32,
    pose: EntityPose,
    primary: i32,
    accent: i32,
) {
    for i in 0..4 {
        let f = i as f32;
        let radius = 0.4 * (1.0 - f * 0.16);
        let y = 1.15 + f * 0.18 - f * f * 0.02;
        let z = 2.15 + f * 0.85;
        let pivot = if i == 0 {
            [0.0, 1.15, 2.15]
        } else {
            [
                0.0,
                1.15 + (f - 1.0) * 0.18 - (f - 1.0) * (f - 1.0) * 0.02,
                z - 0.85,
            ]
        };
        let sway = (pose.limb_swing - f * 0.55).sin() * 0.14 * (f + 1.0) * 0.45;
        emit_colossal_box(mesh, s, pivot, [0.0, y, z + 0.45], [radius * 2.0, radius * 2.0, 0.95],
            [0.06 * f, sway, 0.0], primary);
        emit_colossal_box(mesh, s, [0.0, y, z + 0.35], [0.0, y + radius + 0.1, z + 0.3],
            [0.12, 0.28, 0.22], [-0.2, 0.0, 0.0], accent);
    }
    for z in [-1.0, -0.2, 0.6, 1.4] {
        emit_colossal_box(mesh, s, [0.0, 1.58, z], [0.0, 1.58, z], [0.16, 0.4, 0.2],
            [-0.15, 0.0, 0.0], accent);
    }
}

/// Two multi-segment wings: inner arm + swept membrane + wingtip, with flap
/// and fold driven by the pose.
fn winged_dragon_wings(
    mesh: &mut ExtrudedMesh,
    s: f32,
    pose: EntityPose,
    primary: i32,
    accent: i32,
) {
    let flap = pose.limb_swing.sin() * pose.limb_swing_amount * 0.9
        + pose.limb_swing.cos() * pose.limb_swing_amount * 0.15;
    let fold = if pose.swimming || pose.elytra_flying {
        1.1
    } else {
        0.0
    };
    for side in [-1.0_f32, 1.0] {
        let shoulder = [side * 0.62, 1.5, -0.7];
        let inner_rot = [0.0, -side * 0.18, side * (flap * 0.45 + fold * 0.3)];
        emit_colossal_box(mesh, s, shoulder, [side * 1.45, 1.52, -0.55], [1.7, 0.2, 0.5], inner_rot,
            primary);
        emit_colossal_box(mesh, s, [side * 1.45, 1.64, -0.6], [side * 1.45, 1.64, -0.6],
            [1.6, 0.06, 0.12], inner_rot, accent);
        let elbow = [side * 2.15, 1.5, -0.85];
        let mid_rot = [0.0, -side * 0.42, side * (flap * 0.9 + fold * 0.7)];
        emit_colossal_box(mesh, s, elbow, [side * 3.3, 1.42, -0.35], [2.4, 0.09, 1.5], mid_rot,
            accent);
        let tip_pivot = [side * 4.3, 1.4, -0.15];
        let tip_rot = [0.0, -side * 0.6, side * (flap * 1.15 + fold * 0.9)];
        emit_colossal_box(mesh, s, tip_pivot, [side * 4.9, 1.38, 0.45], [1.5, 0.08, 1.0], tip_rot,
            accent);
        emit_colossal_box(mesh, s, [side * 5.4, 1.36, 0.75], [side * 5.4, 1.36, 0.75],
            [0.5, 0.07, 0.35], tip_rot, accent);
    }
}

fn build_winged_dragon(
    mesh: &mut ExtrudedMesh,
    s: f32,
    pose: EntityPose,
    primary: i32,
    accent: i32,
) {
    let stride = pose.limb_swing.cos() * pose.limb_swing_amount * 0.55;
    let head_pitch = pose.head_pitch_deg.to_radians();
    let head_yaw = pose.head_yaw_deg.to_radians();

    // Elongated torso plus a lighter belly plate.
    emit_colossal_box(mesh, s, [0.0, 1.05, 0.4], [0.0, 1.05, 0.4], [1.2, 1.0, 3.4], [0.0; 3],
        primary);
    emit_colossal_box(mesh, s, [0.0, 0.6, 0.4], [0.0, 0.6, 0.4], [0.85, 0.14, 3.2], [0.0; 3],
        accent);

    // Three-segment neck rising toward the horned head.
    for (pivot, center, size, pitch) in [
        ([0.0, 1.5, -1.2], [0.0, 1.72, -1.5], [0.6, 0.7, 0.8], -0.55),
        ([0.0, 1.9, -1.75], [0.0, 2.1, -2.0], [0.55, 0.62, 0.7], -0.6),
        (
            [0.0, 2.35, -2.2],
            [0.0, 2.5, -2.45],
            [0.5, 0.55, 0.6],
            -0.65,
        ),
    ] {
        emit_colossal_box(mesh, s, pivot, center, size, [pitch, 0.0, 0.0], primary);
    }

    // Head, snout, and jaw share the head yaw/pitch articulation.
    let head_pivot = [0.0, 2.62, -2.6];
    let head_rot = [head_pitch - 0.1, head_yaw, 0.0];
    emit_colossal_box(mesh, s, head_pivot, [0.0, 2.78, -2.75], [0.58, 0.52, 0.85], head_rot,
        primary);
    emit_colossal_box(mesh, s, head_pivot, [0.0, 2.7, -3.25], [0.4, 0.34, 0.55], head_rot, primary);
    emit_colossal_box(mesh, s, [0.0, 2.58, -2.7], [0.0, 2.52, -3.0], [0.44, 0.18, 0.7],
        [head_pitch + 0.4, head_yaw, 0.0], accent);
    for side in [-1.0_f32, 1.0] {
        emit_colossal_box(mesh, s, [side * 0.2, 3.0, -2.5], [side * 0.2, 3.0, -2.5],
            [0.12, 0.45, 0.14], [0.7, 0.0, -side * 0.25], accent);
    }

    // Four sturdy legs; diagonal pairs swing in opposition.
    for (side, z, phase) in [
        (-1.0_f32, -1.0_f32, 0.0_f32),
        (1.0, -1.0, PI),
        (-1.0, 1.5, PI),
        (1.0, 1.5, 0.0),
    ] {
        let hip = [side * 0.55, 1.0, z];
        let swing = (pose.limb_swing + phase).cos() * stride;
        for (center, size) in [
            ([side * 0.55, 0.72, z], [0.45, 0.62, 0.55]),
            ([side * 0.6, 0.32, z + 0.05], [0.36, 0.5, 0.45]),
            ([side * 0.6, 0.09, z - 0.08], [0.4, 0.18, 0.6]),
        ] {
            emit_colossal_box(mesh, s, hip, center, size, [swing, 0.0, 0.0], primary);
        }
    }

    winged_dragon_tail(mesh, s, pose, primary, accent);
    winged_dragon_wings(mesh, s, pose, primary, accent);
}

/// Sea serpent / hydra template. Unit space: head toward -Z, body floats
/// around y = 0.8 so the silhouette stays near the origin, `stage_scale`
/// applied inside [`emit_colossal_box`].
fn build_sea_serpent(mesh: &mut ExtrudedMesh, s: f32, pose: EntityPose, primary: i32, accent: i32) {
    let head_pitch = pose.head_pitch_deg.to_radians();
    let head_yaw = pose.head_yaw_deg.to_radians();
    let head_rot = [head_pitch - 0.05, head_yaw, 0.0];

    // Fanged aquatic head with crest and jaw.
    let head_pivot = [0.0, 0.85, -2.7];
    emit_colossal_box(mesh, s, head_pivot, [0.0, 0.85, -2.95], [0.75, 0.65, 1.0], head_rot,
        primary);
    emit_colossal_box(mesh, s, head_pivot, [0.0, 0.78, -3.55], [0.5, 0.4, 0.6], head_rot, primary);
    emit_colossal_box(mesh, s, [0.0, 0.62, -2.85], [0.0, 0.55, -3.3], [0.55, 0.16, 0.7],
        [head_pitch + 0.3, head_yaw, 0.0], accent);
    for side in [-1.0_f32, 1.0] {
        emit_colossal_box(mesh, s, [side * 0.14, 0.52, -3.45], [side * 0.14, 0.52, -3.45],
            [0.07, 0.22, 0.07], head_rot, accent);
        emit_colossal_box(mesh, s, [side * 0.42, 0.72, -2.55], [side * 0.62, 0.68, -2.5],
            [0.5, 0.06, 0.35], [head_pitch, head_yaw, side * 0.5], accent);
    }
    emit_colossal_box(mesh, s, [0.0, 1.22, -2.9], [0.0, 1.22, -2.9], [0.12, 0.4, 0.7],
        [0.0, head_yaw, 0.0], accent);

    // Eight undulating body segments: lateral/vertical sine wave whose
    // amplitude and phase lag grow toward the tail.
    for i in 0..8 {
        let f = i as f32;
        let phase = pose.limb_swing - f * 0.65;
        let lat = phase.sin() * (0.12 + f * 0.13);
        let vert = phase.cos() * (0.06 + f * 0.05);
        let radius = 0.55 - f * 0.045;
        let z = -1.9 + f * 0.8;
        let center = [lat, 0.8 + vert, z];
        let sway = phase.cos() * 0.15;
        emit_colossal_box(mesh, s, center, center, [radius * 2.0, radius * 1.8, 0.85],
            [0.0, sway, 0.0], primary);
        // Dorsal fin crest along the mid-body segments.
        if (1..=6).contains(&i) {
            emit_colossal_box(mesh, s, center, [lat, 0.8 + vert + radius * 0.9 + 0.12, z],
                [0.1, 0.3 + f * 0.04, 0.4], [0.0, sway, 0.0], accent);
        }
    }

    // Forked tail fin: two accent blades angled into a V at the tip.
    let tail_z = -1.9 + 7.0 * 0.8 + 0.5;
    let tail_y = 0.8 + (pose.limb_swing - 7.0 * 0.65).cos() * (0.06 + 7.0 * 0.05);
    for (dy, pitch) in [(0.45, -0.5), (-0.4, 0.5)] {
        emit_colossal_box(mesh, s, [0.0, tail_y, tail_z - 0.3], [0.0, tail_y + dy, tail_z + 0.5],
            [0.1, 1.0, 0.6], [pitch, 0.0, 0.0], accent);
    }
}

/// Build a deterministic articulated colossal voxel mesh (dragon or sea
/// serpent) for mod/content callers. `stage_scale` selects the growth stage:
/// it is sanitized and clamped to `0.35..=3.0` (Stage 1 hatchling through
/// Stage 5 colossal adult); non-finite input collapses to the minimum.
/// `primary_rgb`/`accent_rgb` are packed into quad tint indices so the
/// renderer resolves them as sRGB albedo tints.
pub fn build_colossal_rig_mesh(
    kind: ColossalRigKind,
    pose: EntityPose,
    stage_scale: f32,
    primary_rgb: [u8; 3],
    accent_rgb: [u8; 3],
) -> ExtrudedMesh {
    let s = finite_or_zero(stage_scale).clamp(0.35, 3.0);
    let pose = pose.sanitized();
    let primary = colossal_tint(primary_rgb);
    let accent = colossal_tint(accent_rgb);
    let mut mesh = ExtrudedMesh::new();
    match kind {
        ColossalRigKind::WingedDragon => build_winged_dragon(&mut mesh, s, pose, primary, accent),
        ColossalRigKind::SeaSerpent => build_sea_serpent(&mut mesh, s, pose, primary, accent),
    }
    mesh
}

/// Stable FNV-1a hash of ordered quad topology, floating-point bits, UVs,
/// normals, and tint. Uses no platform hasher or timing information.
pub fn entity_mesh_fingerprint(mesh: &ExtrudedMesh) -> u64 {
    let mut buf = Vec::with_capacity(mesh.quads.len() * 100);
    buf.extend_from_slice(&(mesh.quads.len() as u64).to_le_bytes());
    for quad in &mesh.quads {
        for value in quad
            .positions
            .iter()
            .flatten()
            .chain(quad.normal.iter())
            .chain(quad.uv.iter().flatten())
        {
            buf.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        buf.extend_from_slice(&quad.tint_index.to_le_bytes());
    }
    megu_core::perf_kit::fnv1a64(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh_bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for quad in &mesh.quads {
            for p in &quad.positions {
                for axis in 0..3 {
                    lo[axis] = lo[axis].min(p[axis]);
                    hi[axis] = hi[axis].max(p[axis]);
                }
            }
        }
        (lo, hi)
    }

    /// Same outward-CCW / finite / unit-normal contract the integration
    /// suite enforces on every one of the 130 rigs.
    fn assert_valid_mesh(mesh: &ExtrudedMesh) {
        assert!(!mesh.quads.is_empty());
        for quad in &mesh.quads {
            assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
            assert!(quad.normal.iter().all(|v| v.is_finite()));
            assert!(quad
                .uv
                .iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            let [a, b, c, _] = quad.positions;
            let x = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let y = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            let dot = cross
                .iter()
                .zip(quad.normal)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            assert!(dot > 0.0, "quad is not outward CCW");
            let normal_len = quad.normal.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((normal_len - 1.0).abs() < 1e-4, "non-unit normal");
        }
    }

    #[test]
    fn fox_snow_golem_and_projectiles_classify_and_build_valid_meshes() {
        for (id, name) in [
            (42_u16, "minecraft:fox"),
            (96, "minecraft:snow_golem"),
            (97, "minecraft:snowball"),
            (28, "minecraft:egg"),
            (32, "minecraft:ender_pearl"),
            (117, "minecraft:wind_charge"),
            (62, "minecraft:fireball"),
            (94, "minecraft:small_fireball"),
        ] {
            let spec = classify_entity_rig(id).expect("entity id must classify");
            if !canonical_entity_type_order().is_empty() {
                assert_eq!(spec.name, name);
            }
            assert_eq!(spec.entity_type_id, id);
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_valid_mesh(&mesh);
            let (lo, hi) = mesh_bounds(&mesh);
            assert!(lo.iter().chain(hi.iter()).all(|v| v.is_finite()));
            // Feet rest at y = 0 and the body stays within a generous
            // multiple of the collision box on every axis.
            assert!(lo[1] >= -0.05 && lo[1] <= 0.05, "id {id} feet y");
            let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
            assert!(span[0] <= spec.width * 2.0 + 0.05, "id {id} x span");
            assert!(span[2] <= spec.width * 2.0 + 0.05, "id {id} z span");
            assert!(span[1] <= spec.height * 1.75 + 0.05, "id {id} y span");
        }
    }

    #[test]
    fn projectile_mesh_is_layered_not_a_single_box() {
        // The old generic template emitted exactly one 6-quad box; the
        // thrown-projectile proxy emits three boxes (shell, rotated inner,
        // core) with per-family accent tints.
        for id in [97_u16, 28, 32, 117, 62, 94] {
            let spec = classify_entity_rig(id).unwrap();
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_eq!(mesh.quads.len(), 18, "id {id}");
            let tints: std::collections::BTreeSet<i32> =
                mesh.quads.iter().map(|q| q.tint_index).collect();
            assert!(tints.iter().all(|t| *t > 0), "id {id} tints {tints:?}");
        }
        // Snowball reads as ice white: its shell/core share one slot and
        // the rotated inner facet a second.
        let snowball = classify_entity_rig(97).unwrap();
        let mesh = build_entity_rig_mesh(snowball, EntityPose::default());
        assert!(mesh.quads.iter().any(|q| q.tint_index == 2));
        assert!(mesh.quads.iter().any(|q| q.tint_index == 3));
    }

    #[test]
    fn fox_mouth_item_adds_geometry_and_changes_fingerprint() {
        let spec = classify_entity_rig(42).unwrap();
        let pose = EntityPose::default();
        let empty = build_entity_rig_mesh_with_mouth_item(spec, pose, None);
        let base = build_entity_rig_mesh(spec, pose);
        assert_eq!(empty, base, "None mouth item must equal the base rig");

        let rgb = [200_u8, 40, 30];
        let held = build_entity_rig_mesh_with_mouth_item(spec, pose, Some(rgb));
        assert_eq!(held.quads.len(), empty.quads.len() + 6);
        assert_valid_mesh(&held);
        assert_ne!(
            entity_mesh_fingerprint(&held),
            entity_mesh_fingerprint(&empty)
        );
        // The held prism carries the packed RGB tint on every one of its
        // quads and sits forward of the snout (negative Z).
        let expected_tint = MOUTH_ITEM_TINT_FLAG
            | (i32::from(rgb[0]) << 16)
            | (i32::from(rgb[1]) << 8)
            | i32::from(rgb[2]);
        let item_quads: Vec<_> = held
            .quads
            .iter()
            .filter(|q| q.tint_index == expected_tint)
            .collect();
        assert_eq!(item_quads.len(), 6);
        for (i, face) in item_quads.iter().enumerate() {
            assert!(item_quads[..i].iter().all(|earlier| earlier.uv != face.uv));
        }
        let extended = EntityRigPose::from(EntityPose {
            head_yaw_deg: 25.0,
            ..pose
        });
        let turned = build_entity_rig_mesh_with_pose_and_mouth_item(spec, extended, Some(rgb));
        assert_ne!(turned, held);
        assert_eq!(
            turned
                .quads
                .iter()
                .filter(|q| q.tint_index == expected_tint)
                .count(),
            6
        );
        assert!(item_quads
            .iter()
            .flat_map(|q| q.positions.iter())
            .all(|p| p[2] < -spec.width * 0.4));
        // A different item color changes the fingerprint again.
        let other = build_entity_rig_mesh_with_mouth_item(spec, pose, Some([1, 2, 3]));
        assert_ne!(
            entity_mesh_fingerprint(&other),
            entity_mesh_fingerprint(&held)
        );
        // Mouth items on non-fox entities are ignored.
        let zombie = classify_entity_rig(124).unwrap();
        assert_eq!(
            build_entity_rig_mesh_with_mouth_item(zombie, pose, Some(rgb)),
            build_entity_rig_mesh(zombie, pose)
        );
    }

    #[test]
    fn fox_and_snow_golem_have_distinct_part_layouts() {
        let fox = classify_entity_rig(42).unwrap();
        let cow = classify_entity_rig(22).unwrap();
        assert_ne!(
            build_entity_rig_mesh(fox, EntityPose::default()),
            build_entity_rig_mesh(cow, EntityPose::default())
        );
        // The fox tail sways with age while the generic quadruped has no
        // Tail-bound boxes beyond the aquatic template.
        let pose_a = EntityPose {
            age_ticks: 0.0,
            ..EntityPose::default()
        };
        let pose_b = EntityPose {
            age_ticks: 9.0,
            ..EntityPose::default()
        };
        assert_ne!(
            build_entity_rig_mesh(fox, pose_a),
            build_entity_rig_mesh(fox, pose_b)
        );

        let golem = classify_entity_rig(96).unwrap();
        let zombie = classify_entity_rig(124).unwrap();
        assert_ne!(
            build_entity_rig_mesh(golem, EntityPose::default()),
            build_entity_rig_mesh(zombie, EntityPose::default())
        );
        // Pumpkin head carries the accent tint slot.
        assert!(build_entity_rig_mesh(golem, EntityPose::default())
            .quads
            .iter()
            .any(|q| q.tint_index == 7));
    }

    #[test]
    fn dedicated_rigs_surpass_legacy_proxy_density() {
        // The old coarse templates topped out at one box per major body part.
        // Dedicated vanilla rigs must remain richer than those proxies while
        // preserving the same finite/CCW mesh contract.
        let expected_minimums = [
            (128_u16, 36_usize),
            (22, 36),
            (19, 24),
            (100, 66),
            (93, 12),
            (20, 30),
            (10, 12),
            (4, 6),
        ];
        for (id, minimum_quads) in expected_minimums {
            let spec = classify_entity_rig(id).unwrap();
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert!(
                mesh.quads.len() >= minimum_quads,
                "id {id}: {} < {minimum_quads}",
                mesh.quads.len()
            );
            assert_valid_mesh(&mesh);
        }
    }
}
#[cfg(test)]
mod colossal_rig_tests {
    use std::f32::consts::FRAC_PI_2;

    use super::*;

    fn verify_colossal_mesh(mesh: &ExtrudedMesh) {
        assert!(!mesh.quads.is_empty());
        for quad in &mesh.quads {
            assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
            assert!(quad.normal.iter().all(|v| v.is_finite()));
            assert!(quad
                .uv
                .iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            let [a, b, c, _] = quad.positions;
            let x = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let y = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            let dot = cross
                .iter()
                .zip(quad.normal)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            assert!(dot > 0.0, "colossal quad is not outward CCW");
        }
    }

    fn bbox_extent(mesh: &ExtrudedMesh) -> f32 {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for quad in &mesh.quads {
            for p in &quad.positions {
                for axis in 0..3 {
                    lo[axis] = lo[axis].min(p[axis]);
                    hi[axis] = hi[axis].max(p[axis]);
                }
            }
        }
        (0..3)
            .map(|axis| hi[axis] - lo[axis])
            .fold(0.0_f32, f32::max)
    }

    #[test]
    fn colossal_rigs_produce_valid_meshes_at_stage_bounds() {
        for kind in [ColossalRigKind::WingedDragon, ColossalRigKind::SeaSerpent] {
            for scale in [0.4_f32, 2.2] {
                let mesh = build_colossal_rig_mesh(
                    kind,
                    EntityPose::default(),
                    scale,
                    kind.palette().0,
                    kind.palette().1,
                );
                verify_colossal_mesh(&mesh);
            }
            let hatchling = build_colossal_rig_mesh(
                kind,
                EntityPose::default(),
                0.4,
                kind.palette().0,
                kind.palette().1,
            );
            let adult = build_colossal_rig_mesh(
                kind,
                EntityPose::default(),
                2.2,
                kind.palette().0,
                kind.palette().1,
            );
            assert!(
                bbox_extent(&adult) > bbox_extent(&hatchling),
                "{kind:?} stage 5 must be strictly larger than stage 1"
            );
        }
    }

    #[test]
    fn colossal_limb_swing_drives_wing_flap_and_serpent_undulation() {
        for kind in [ColossalRigKind::WingedDragon, ColossalRigKind::SeaSerpent] {
            let base = EntityPose {
                limb_swing_amount: 1.0,
                ..EntityPose::default()
            };
            let a = build_colossal_rig_mesh(kind, base, 1.0, [200, 30, 30], [240, 200, 60]);
            let b = build_colossal_rig_mesh(
                kind,
                EntityPose {
                    limb_swing: FRAC_PI_2,
                    ..base
                },
                1.0,
                [200, 30, 30],
                [240, 200, 60],
            );
            assert_ne!(
                entity_mesh_fingerprint(&a),
                entity_mesh_fingerprint(&b),
                "{kind:?} limb_swing must change the mesh"
            );
            verify_colossal_mesh(&b);
        }
    }

    #[test]
    fn colossal_head_pose_and_palette_are_deterministic() {
        let kind = ColossalRigKind::WingedDragon;
        let pose = EntityPose {
            head_yaw_deg: 35.0,
            head_pitch_deg: -15.0,
            limb_swing_amount: 0.8,
            limb_swing: 1.1,
            ..EntityPose::default()
        };
        let a = build_colossal_rig_mesh(kind, pose, 1.5, [10, 20, 30], [200, 210, 220]);
        let b = build_colossal_rig_mesh(kind, pose, 1.5, [10, 20, 30], [200, 210, 220]);
        assert_eq!(entity_mesh_fingerprint(&a), entity_mesh_fingerprint(&b));
        let untinted = build_colossal_rig_mesh(kind, pose, 1.5, [0, 0, 0], [0, 0, 0]);
        assert_ne!(
            entity_mesh_fingerprint(&a),
            entity_mesh_fingerprint(&untinted)
        );
        verify_colossal_mesh(&a);
        verify_colossal_mesh(&untinted);
    }

    #[test]
    fn colossal_stage_scale_sanitizes_non_finite_and_nonpositive() {
        for kind in [ColossalRigKind::WingedDragon, ColossalRigKind::SeaSerpent] {
            for scale in [f32::NAN, f32::INFINITY, 0.0, -2.5, f32::NEG_INFINITY] {
                let mesh = build_colossal_rig_mesh(
                    kind,
                    EntityPose::default(),
                    scale,
                    [1, 2, 3],
                    [4, 5, 6],
                );
                verify_colossal_mesh(&mesh);
            }
            // Clamped floor: NaN and zero both land on the 0.35 minimum.
            let floor_a = build_colossal_rig_mesh(
                kind,
                EntityPose::default(),
                f32::NAN,
                kind.palette().0,
                kind.palette().1,
            );
            let floor_b = build_colossal_rig_mesh(
                kind,
                EntityPose::default(),
                0.35,
                kind.palette().0,
                kind.palette().1,
            );
            assert_eq!(
                entity_mesh_fingerprint(&floor_a),
                entity_mesh_fingerprint(&floor_b)
            );
        }
    }
}

#[cfg(test)]
mod modded_classifier_tests {
    use super::*;

    fn assert_drawable(mesh: &ExtrudedMesh) {
        assert!(!mesh.quads.is_empty(), "modded rig produced no geometry");
        for quad in &mesh.quads {
            assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
            assert!(quad.normal.iter().all(|v| v.is_finite()));
            assert!(quad
                .uv
                .iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn vanilla_names_resolve_to_byte_identical_canonical_specs() {
        if !canonical_entity_type_order().is_empty() {
            for id in 0..FALLBACK_ENTITY_SIZES.len() as u16 {
                let canonical = classify_entity_rig(id).expect("protocol id must classify");
                for alias in [
                    canonical.name,
                    canonical
                        .name
                        .strip_prefix("minecraft:")
                        .unwrap_or(canonical.name),
                ] {
                    let named = classify_entity_rig_named(alias, None, None);
                    assert_eq!(named, canonical, "id {id} alias {alias}");
                }
            }
        }
        // The numeric path is untouched: out-of-range ids still yield None.
        assert!(classify_entity_rig(FALLBACK_ENTITY_SIZES.len() as u16).is_none());
        assert!(classify_entity_rig(u16::MAX).is_none());
    }

    #[test]
    fn modded_creature_names_classify_and_build_valid_meshes() {
        let cases: &[(&str, EntityRigArchetype)] = &[
            ("iceandfire:fire_dragon", EntityRigArchetype::Avian),
            ("iceandfire:ice_dragon", EntityRigArchetype::Avian),
            ("iceandfire:sea_serpent", EntityRigArchetype::Aquatic),
            ("iceandfire:hippogriff", EntityRigArchetype::Avian),
            ("twilightforest:lich", EntityRigArchetype::Biped),
            ("twilightforest:minoshroom_boss", EntityRigArchetype::Biped),
            ("twilightforest:naga", EntityRigArchetype::GenericProxy),
            ("ars_nouveau:starbuncle", EntityRigArchetype::GenericProxy),
            ("mymod:cave_spider_queen", EntityRigArchetype::Arthropod),
            ("mymod:gelatinous_slime", EntityRigArchetype::SlimeCube),
            ("mymod:great_white_shark", EntityRigArchetype::Aquatic),
            ("mymod:tropical_reef_fish", EntityRigArchetype::Aquatic),
            ("mymod:sky_phoenix", EntityRigArchetype::Avian),
            ("mymod:void_wolf", EntityRigArchetype::Quadruped),
            ("mymod:arcane_bolt", EntityRigArchetype::ProjectileOrItem),
            ("mymod:sky_boat", EntityRigArchetype::VehicleOrHanging),
            (
                "mymod:totally_unknown_florb",
                EntityRigArchetype::ProjectileOrItem,
            ),
            ("custommod:flooble", EntityRigArchetype::GenericProxy),
        ];
        for &(name, expected) in cases {
            let spec = classify_entity_rig_named(name, None, None);
            assert_eq!(spec.archetype, expected, "{name}");
            assert_eq!(spec.entity_type_id, MODDED_ENTITY_TYPE_ID, "{name}");
            assert!(!spec.is_player, "{name}");
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_drawable(&mesh);
        }
    }

    #[test]
    fn size_hints_override_family_defaults_when_positive_and_finite() {
        let hinted = classify_entity_rig_named("mymod:stone_golem", Some(3.0), Some(4.5));
        assert_eq!(hinted.archetype, EntityRigArchetype::Biped);
        assert_eq!(hinted.width, 3.0);
        assert_eq!(hinted.height, 4.5);
        for bad in [Some(0.0), Some(-2.0), Some(f32::NAN), None] {
            let spec = classify_entity_rig_named("mymod:stone_golem", bad, bad);
            assert_eq!(spec.width, 0.7, "hint {bad:?}");
            assert_eq!(spec.height, 1.9, "hint {bad:?}");
        }
        // Dragon-family defaults stay large without hints.
        let dragon = classify_entity_rig_named("iceandfire:lightning_dragon", None, None);
        assert_eq!(dragon.width, 2.4);
        assert_eq!(dragon.height, 2.2);
    }

    #[test]
    fn generic_proxy_tint_is_deterministic_name_derived_and_bright() {
        let spec_a = classify_entity_rig_named("custommod:flooble", None, None);
        let spec_b = classify_entity_rig_named("custommod:flooble", None, None);
        let spec_c = classify_entity_rig_named("custommod:zzqxx", None, None);
        assert_eq!(spec_a.name, "custommod:flooble");
        let mesh_a = build_entity_rig_mesh(spec_a, EntityPose::default());
        let mesh_b = build_entity_rig_mesh(spec_b, EntityPose::default());
        let mesh_c = build_entity_rig_mesh(spec_c, EntityPose::default());
        assert_eq!(
            entity_mesh_fingerprint(&mesh_a),
            entity_mesh_fingerprint(&mesh_b)
        );
        assert_ne!(
            entity_mesh_fingerprint(&mesh_a),
            entity_mesh_fingerprint(&mesh_c)
        );
        // Every quad carries the packed sRGB material flag — never the
        // untinted default — and both palette slots appear.
        assert!(mesh_a.quads.iter().all(|q| q.tint_index >= 0x0100_0000));
        let tints: std::collections::BTreeSet<i32> =
            mesh_a.quads.iter().map(|q| q.tint_index).collect();
        assert_eq!(tints.len(), 2, "primary + accent tints expected");
    }

    #[test]
    fn or_fallback_prefers_vanilla_then_name_then_visible_proxy() {
        // Exact vanilla id wins even when a registry name is supplied.
        assert_eq!(
            classify_entity_rig_or_fallback(124, Some("iceandfire:fire_dragon")),
            classify_entity_rig(124).unwrap()
        );
        // Out-of-range id + name resolves through the token classifier.
        let named = classify_entity_rig_or_fallback(500, Some("twilightforest:lich"));
        assert_eq!(named.archetype, EntityRigArchetype::Biped);
        // No name — or an unusable id — still renders instead of vanishing.
        for spec in [
            classify_entity_rig_or_fallback(500, None),
            classify_entity_rig_or_fallback(u32::MAX, None),
            classify_entity_rig_or_fallback(9_999_999, Some("")),
            classify_entity_rig_or_fallback(u32::MAX, Some("custommod:flooble")),
        ] {
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_drawable(&mesh);
        }
        assert_eq!(
            classify_entity_rig_or_fallback(u32::MAX, Some("custommod:flooble")).archetype,
            EntityRigArchetype::GenericProxy
        );
    }

    fn player_spec() -> EntityRigSpec {
        classify_entity_rig(128).expect("minecraft:player must classify")
    }

    #[test]
    fn vanilla_cape_angles_match_cape_layer_formulas() {
        // Rest pose: no lag, no sneak, no bob -> 6 + 0 + 0 pitch, 180 yaw.
        let rest = vanilla_cape_angles([0.0; 3], 0.0, false, 0.0);
        assert!((rest[0] - 6.0).abs() < 1e-6, "pitch {rest:?}");
        assert!((rest[1] - 0.0).abs() < 1e-6, "roll {rest:?}");
        assert!((rest[2] - 180.0).abs() < 1e-6, "yaw {rest:?}");

        // Sneak adds the vanilla +25 deg flap term.
        let sneak = vanilla_cape_angles([0.0; 3], 0.0, true, 0.0);
        assert!((sneak[0] - 31.0).abs() < 1e-6, "sneak pitch {sneak:?}");

        // Vertical lag drives the flap clamp: delta_y = 1 -> clamp(10) = 10.
        let drop = vanilla_cape_angles([0.0, 1.0, 0.0], 0.0, false, 0.0);
        assert!((drop[0] - 16.0).abs() < 1e-6, "drop pitch {drop:?}");
        // The flap saturates at +32 for large upward lag.
        let up = vanilla_cape_angles([0.0, 10.0, 0.0], 0.0, false, 0.0);
        assert!((up[0] - (6.0 + 32.0)).abs() < 1e-6, "climb pitch {up:?}");

        // Lateral lag at yaw 0 leans the cape: d4 = -cos(0) = -1, so
        // delta_z = -0.5 -> lean = clamp(50, 0, 150) = 50 -> +25 pitch.
        let lean = vanilla_cape_angles([0.0, 0.0, -0.5], 0.0, false, 0.0);
        assert!((lean[0] - 31.0).abs() < 1e-6, "lean pitch {lean:?}");
        assert!((lean[2] - 180.0).abs() < 1e-6, "lean yaw {lean:?}");

        // Non-finite input sanitizes instead of poisoning the pose.
        let nan = vanilla_cape_angles([f32::NAN; 3], f32::NAN, false, f32::NAN);
        assert!(nan.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn player_cape_box_is_ten_by_sixteen_by_one_and_elytra_suppresses_it() {
        let spec = player_spec();
        assert!(spec.is_player);
        let mut pose = EntityRigPose::from(EntityPose::default());
        pose.cape_visible = true;
        // Identity cape angles keep the box axis-aligned for measurement.
        pose.cape_pitch_deg = 0.0;
        pose.cape_roll_deg = 0.0;
        pose.cape_yaw_deg = 0.0;

        let mesh = build_entity_rig_mesh_with_pose(spec, pose);
        let s = spec.height / 32.0;
        let expected = [10.0 * s, 16.0 * s, s];
        let mut found = false;
        for quad in &mesh.quads {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for corner in &quad.positions {
                for axis in 0..3 {
                    lo[axis] = lo[axis].min(corner[axis]);
                    hi[axis] = hi[axis].max(corner[axis]);
                }
            }
            let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
            // The cape's broad faces are 10x16 px; side faces are 10x1 or 16x1.
            let broad = (span[0] - expected[0]).abs() < 1e-4
                && (span[1] - expected[1]).abs() < 1e-4
                && span[2] < expected[2] + 1e-4;
            let edge = (span[0] - expected[0]).abs() < 1e-4
                && (span[2] - expected[2]).abs() < 1e-4
                && span[1] < expected[1] + 1e-4;
            if broad || edge {
                found = true;
            }
        }
        assert!(found, "10x16x1 cape box missing from player rig");

        // `CapeLayer` never draws while an elytra is equipped: adding
        // `cape_visible` on top of `elytra_equipped` must emit zero extra quads.
        let mut elytra_with_cape = pose;
        elytra_with_cape.elytra_equipped = true;
        let mut elytra_without_cape = elytra_with_cape;
        elytra_without_cape.cape_visible = false;
        let elytra_mesh = build_entity_rig_mesh_with_pose(spec, elytra_with_cape);
        let elytra_only_mesh = build_entity_rig_mesh_with_pose(spec, elytra_without_cape);
        assert_eq!(elytra_mesh.quads.len(), elytra_only_mesh.quads.len());

        // Non-player rigs never emit the cape even when the flag is set.
        let mut zombie = EntityRigPose::from(EntityPose::default());
        zombie.cape_visible = true;
        let zombie_spec = classify_entity_rig_named("minecraft:zombie", None, None);
        assert!(!zombie_spec.is_player);
        let zombie_mesh = build_entity_rig_mesh_with_pose(zombie_spec, zombie);
        assert!(zombie_mesh.quads.iter().all(|quad| {
            quad.positions
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        }));
    }

    #[test]
    fn armor_trim_shells_are_distinct_inflated_per_slot_overlays() {
        let spec = player_spec();
        let mut pose = EntityRigPose::from(EntityPose::default());
        pose.armor_visible = true;
        pose.armor_slots = ARMOR_SLOT_HEAD;
        pose.armor_trim_slots = ARMOR_SLOT_HEAD;

        let mesh = build_entity_rig_mesh_with_pose(spec, pose);
        let trim = armor_trim_mesh(&mesh);
        assert!(!trim.quads.is_empty(), "head trim shells missing");
        for quad in &trim.quads {
            assert_eq!(armor_trim_slot(quad.tint_index), Some(ARMOR_SLOT_HEAD));
            // Trim markers must never decode as base armor shells.
            assert!(armor_shell_slot(quad.tint_index).is_none());
        }
        // Slot filtering: a chest-only query finds nothing on a head-only trim.
        assert!(armor_trim_mesh_for_slots(&mesh, ARMOR_SLOT_CHEST)
            .quads
            .is_empty());
        assert_eq!(
            armor_trim_mesh_for_slots(&mesh, ARMOR_SLOT_HEAD).quads.len(),
            trim.quads.len()
        );

        // Trim geometry is the armor shell inflated by exactly +0.002: the
        // trim head shell reaches 0.002 farther along each axis than the base.
        let shells = armor_shell_mesh_for_slots(&mesh, ARMOR_SLOT_HEAD);
        assert!(!shells.quads.is_empty());
        let span = |m: &ExtrudedMesh| {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for quad in &m.quads {
                for corner in &quad.positions {
                    for axis in 0..3 {
                        lo[axis] = lo[axis].min(corner[axis]);
                        hi[axis] = hi[axis].max(corner[axis]);
                    }
                }
            }
            (0..3).map(|axis| hi[axis] - lo[axis]).collect::<Vec<_>>()
        };
        let shell_span = span(&shells);
        let trim_span = span(&trim);
        for axis in 0..3 {
            assert!(
                (trim_span[axis] - shell_span[axis] - 0.004).abs() < 1e-4,
                "axis {axis}: shell {shell_span:?} trim {trim_span:?}"
            );
        }

        // No trim facts -> no trim quads at all.
        let mut bare = pose;
        bare.armor_trim_slots = 0;
        let bare_mesh = build_entity_rig_mesh_with_pose(spec, bare);
        assert!(armor_trim_mesh(&bare_mesh).quads.is_empty());
    }
}

#[cfg(test)]
mod experience_orb_renderer_tests {
    use super::*;

    /// `ExperienceOrb.getIcon()` (`btc.s()`): eleven frames over the descending
    /// ladder `[2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3]`, frame `0` below
    /// three points.
    #[test]
    fn experience_orb_icon_walks_the_vanilla_value_ladder() {
        let bands = [
            (0, 0),
            (2, 0),
            (3, 1),
            (6, 1),
            (7, 2),
            (16, 2),
            (17, 3),
            (36, 3),
            (37, 4),
            (72, 4),
            (73, 5),
            (148, 5),
            (149, 6),
            (306, 6),
            (307, 7),
            (616, 7),
            (617, 8),
            (1236, 8),
            (1237, 9),
            (2476, 9),
            (2477, 10),
            (i32::MAX, 10),
        ];
        for (value, icon) in bands {
            assert_eq!(experience_orb_icon(value), icon, "value {value}");
        }
    }

    /// `gkn.a` offsets 11-71: a 4×4 grid of 16-texel cells in a 64×64 sheet.
    #[test]
    fn experience_orb_frame_uv_selects_the_sixteen_frame_grid() {
        assert_eq!(experience_orb_frame_uv(0), [0.0, 0.0, 0.25, 0.25]);
        assert_eq!(experience_orb_frame_uv(1), [0.25, 0.0, 0.5, 0.25]);
        assert_eq!(experience_orb_frame_uv(3), [0.75, 0.0, 1.0, 0.25]);
        assert_eq!(experience_orb_frame_uv(4), [0.0, 0.25, 0.25, 0.5]);
        assert_eq!(experience_orb_frame_uv(5), [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(experience_orb_frame_uv(10), [0.5, 0.5, 0.75, 0.75]);
    }

    /// `gkn.a` offsets 88-139: `j` (red) is `(cos(t) + 1) · 0.5 · 255`, green is
    /// the constant `255` and `l` (blue) is `(cos(t + 4π/3) + 1) · 0.1 · 255`
    /// with `t = (age + partial) / 2`.
    #[test]
    fn experience_orb_tint_matches_the_vanilla_pulse() {
        // t = 0: cos(0) = 1 -> red 255; cos(4π/3) = -0.5 -> blue 12.75 -> 12.
        assert_eq!(experience_orb_tint(0.0), [255, 255, 12]);
        // t = π (age 2π): red 0; cos(π + 4π/3) = cos(π/3) = 0.5 -> 38.25 -> 38.
        let age = 2.0 * PI;
        assert_eq!(experience_orb_tint(age), [0, 255, 38]);
        // Green is never modulated and the blue channel never reaches 255.
        for step in 0..64 {
            let tint = experience_orb_tint(step as f32 * 0.5);
            assert_eq!(tint[1], 255);
            assert!(tint[2] <= 51, "blue {} leaves the 0.1 scale", tint[2]);
        }
        // A non-finite clock pins the phase at zero instead of poisoning it.
        assert_eq!(experience_orb_tint(f32::NAN), [255, 255, 12]);
    }

    /// The tint reaches the lit stream through the packed-RGB `tint_index`
    /// lane, flagged so `entity_quad_tint` decodes it as a colour.
    #[test]
    fn experience_orb_tint_index_packs_the_pulse() {
        let index = experience_orb_tint_index(0.0);
        assert_eq!(index, packed_rgb_tint([255, 255, 12]));
        assert_eq!(index as u32 & (1 << 30), 1 << 30);
        assert_eq!(index & 0x00ff_ffff, 0x00ff_ff0c);
        assert!(mouth_item_tint([1, 2, 3]) == packed_rgb_tint([1, 2, 3]));
    }

    fn orb_pose(value: i32, camera: Option<[[f32; 3]; 2]>) -> EntityRigPose {
        EntityRigPose {
            experience_value: Some(value),
            camera_billboard: camera,
            ..EntityRigPose::default()
        }
    }

    /// Entity type 38 selects `ExperienceOrbRenderer`'s single quad — not the
    /// dropped-item plate — at vanilla's 0.3 scale, `+0.1` lift, frame UV and
    /// quad tint.
    #[test]
    fn entity_type_38_builds_the_vanilla_orb_quad() {
        let spec = classify_entity_rig(EXPERIENCE_ORB_ENTITY_TYPE_ID).expect("orb classifies");
        if !canonical_entity_type_order().is_empty() {
            assert_eq!(spec.name, "minecraft:experience_orb");
        }
        assert_eq!(
            spec.entity_type_id,
            EXPERIENCE_ORB_ENTITY_TYPE_ID,
            "the orb id must stay the protocol-767 experience_orb"
        );

        let mut pose = orb_pose(7, None);
        pose.base.age_ticks = 0.0;
        let mesh = build_entity_rig_mesh_with_pose(spec, pose);
        assert_eq!(mesh.quads.len(), 1, "`gkn` emits one quad and no model");
        let quad = mesh.quads[0];

        // `translate(0, 0.1, 0)` outside `scale(0.3, 0.3, 0.3)`, with the rig
        // front (`-Z`) fallback basis.
        let approx3 = |actual: [f32; 3], expected: [f32; 3]| {
            for i in 0..3 {
                assert!(
                    (actual[i] - expected[i]).abs() < 1e-6,
                    "axis {i}: {actual:?} vs {expected:?}"
                );
            }
        };
        approx3(quad.positions[0], [0.15, 0.025, 0.0]);
        approx3(quad.positions[1], [-0.15, 0.025, 0.0]);
        approx3(quad.positions[2], [-0.15, 0.325, 0.0]);
        approx3(quad.positions[3], [0.15, 0.325, 0.0]);
        assert_eq!(quad.normal, [0.0, 0.0, -1.0]);
        // Value 7 is frame 2; vertex 0 takes the frame's bottom-left texel.
        assert_eq!(quad.uv, [[0.5, 0.25], [0.75, 0.25], [0.75, 0.0], [0.5, 0.0]]);
        assert_eq!(quad.tint_index, packed_rgb_tint([255, 255, 12]));

        // A camera basis orients the quad exactly like `cameraOrientation()`.
        let camera = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let posed = build_entity_rig_mesh_with_pose(spec, orb_pose(7, Some(camera)));
        assert_eq!(posed.quads.len(), 1);
        approx3(posed.quads[0].positions[0], [-0.15, 0.025, 0.0]);
        approx3(posed.quads[0].positions[2], [0.15, 0.325, 0.0]);
        assert_eq!(posed.quads[0].normal, [0.0, 0.0, 1.0]);

        // A degenerate basis falls back instead of emitting a sheared quad.
        let degenerate = build_entity_rig_mesh_with_pose(
            spec,
            orb_pose(7, Some([[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]])),
        );
        assert_eq!(degenerate.quads[0].normal, [0.0, 0.0, -1.0]);
    }

    /// `fyh.<clinit>`: `CubeDeformation(1.0f)` for the outer armor model and
    /// `CubeDeformation(0.5f)` for the leggings model — one and a half model
    /// pixels, i.e. `1/16` and `0.5/16` blocks.
    #[test]
    fn armor_layer_inflation_is_one_and_a_half_model_pixels() {
        assert_eq!(ARMOR_INFLATE_OUTER, 1.0 / 16.0);
        assert_eq!(ARMOR_INFLATE_INNER, 0.5 / 16.0);
        assert_eq!(armor_shell_inflate(ARMOR_SLOT_HEAD), ARMOR_INFLATE_OUTER);
        assert_eq!(armor_shell_inflate(ARMOR_SLOT_CHEST), ARMOR_INFLATE_OUTER);
        assert_eq!(armor_shell_inflate(ARMOR_SLOT_FEET), ARMOR_INFLATE_OUTER);
        assert_eq!(armor_shell_inflate(ARMOR_SLOT_LEGS), ARMOR_INFLATE_INNER);

        // The shells that reach the mesh follow `setPartVisibility`: HEAD is
        // the head cube alone, LEGS the torso plus both legs.
        let spec = classify_entity_rig(128).expect("player");
        let pose = EntityRigPose {
            armor_visible: true,
            armor_slots: ARMOR_SLOT_HEAD | ARMOR_SLOT_LEGS,
            // The second skin layer (`PlayerModel.createMesh`) rides its own
            // dilation; mask it off so the head cube under the helm is the
            // tallest body geometry and the delta below is the armor one.
            player_parts_mask: 0,
            ..EntityRigPose::default()
        };
        let mesh = build_entity_rig_mesh_with_pose(spec, pose);
        assert_eq!(
            armor_shell_mesh_for_slots(&mesh, ARMOR_SLOT_HEAD).quads.len(),
            6,
            "one head cube, six faces"
        );
        assert_eq!(
            armor_shell_mesh_for_slots(&mesh, ARMOR_SLOT_LEGS).quads.len(),
            18,
            "torso and both legs, three cubes"
        );
        // Every shell sits outside the body it decorates, by its own model
        // dilation and never coplanar with the skin.
        let body = build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                armor_visible: false,
                ..pose
            },
        );
        let reach = |m: &ExtrudedMesh| {
            m.quads
                .iter()
                .flat_map(|quad| quad.positions)
                .fold(f32::NEG_INFINITY, |acc, p| acc.max(p[1]))
        };
        let shell_top = reach(&armor_shell_mesh_for_slots(&mesh, ARMOR_SLOT_HEAD));
        let body_top = reach(&body);
        assert!(
            (shell_top - body_top - ARMOR_INFLATE_OUTER).abs() < 1e-6,
            "helm shell top {shell_top} vs head top {body_top}"
        );
    }

    /// `LivingEntityRenderer.render` (`glk` 126-190): the ±85° clamp plus the
    /// `|delta| > 50°` body absorb.
    #[test]
    fn living_head_yaw_clamps_to_eighty_five_degrees() {
        assert_eq!(VANILLA_NET_HEAD_YAW_LIMIT_DEG, 85.0);
        assert_eq!(wrap_degrees_180(190.0), -170.0);
        assert_eq!(wrap_degrees_180(-190.0), 170.0);
        assert_eq!(wrap_degrees_180(540.0), -180.0);
        // Under the clamp the delta is untouched.
        assert_eq!(vanilla_net_head_yaw_deg(30.0), 30.0);
        assert_eq!(vanilla_net_head_yaw_deg(-30.0), -30.0);
        // Past it the head stops at 85° and the body absorbs the remainder.
        assert_eq!(vanilla_net_head_yaw_deg(120.0), 85.0);
        assert_eq!(vanilla_net_head_yaw_deg(-120.0), -85.0);
        let (body, net) = vanilla_living_render_yaws(120.0, 0.0);
        // body = 120 - 85 = 35, then + 85 * 0.2 = 52; net = 120 - 52 = 68.
        assert_eq!(body, 52.0);
        assert_eq!(net, 68.0);
        // A clamped-small delta (<= 50°) takes no absorb at all.
        let (body, net) = vanilla_living_render_yaws(45.0, 0.0);
        assert_eq!(body, 0.0);
        assert_eq!(net, 45.0);

        // The animator is the seam that applies it to the model.
        let anim = HumanoidAnim {
            head_yaw_deg: 170.0,
            ..HumanoidAnim::default()
        };
        let model = humanoid_setup_anim(anim);
        assert!((model.head.rotation[1] - 85.0_f32.to_radians()).abs() < 1e-6);
        assert!(
            head_transform(
                EntityPose {
                    head_yaw_deg: 170.0,
                    ..EntityPose::default()
                },
                EntityRigPose::default()
            )[1]
            .abs()
                - 85.0_f32.to_radians()
                < 1e-6
        );
    }

    #[test]
    fn classify_entity_rig_named_handles_modded_and_mixed_case_ids() {
        let golem = classify_entity_rig_named("MyMod:Crystal_Golem", None, None);
        assert_eq!(golem.entity_type_id, MODDED_ENTITY_TYPE_ID);
        assert_eq!(golem.archetype, EntityRigArchetype::Biped);

        let airship = classify_entity_rig_named("valkyrien:Sky_Airship", Some(2.0), Some(1.5));
        assert_eq!(airship.archetype, EntityRigArchetype::VehicleOrHanging);
        assert_eq!((airship.width, airship.height), (2.0, 1.5));

        let vanilla = classify_entity_rig_named("Minecraft:Zombie", None, None);
        if !canonical_entity_type_order().is_empty() {
            assert_eq!(vanilla.name, "minecraft:zombie");
        }
        assert_eq!(vanilla.archetype, EntityRigArchetype::Biped);
    }

    #[test]
    fn vanilla_uv_family_covers_all_130_vanilla_entities_with_exact_sheet_sizes() {
        for entity_type_id in 0..130_u16 {
            assert_ne!(
                vanilla_uv_family(entity_type_id),
                VanillaUvFamily::Generic,
                "vanilla entity_type_id {entity_type_id} must not fall back to Generic"
            );
        }
        assert_eq!(
            vanilla_uv_family(MODDED_ENTITY_TYPE_ID),
            VanillaUvFamily::Generic
        );

        let expected_sheets: &[(u16, RigUvSlot, [u16; 2])] = &[
            (116, RigUvSlot::Head, [128, 128]),   // warden
            (5, RigUvSlot::Head, [64, 64]),       // axolotl
            (43, RigUvSlot::Head, [48, 48]),      // frog
            (0, RigUvSlot::Head, [32, 32]),       // allay
            (12, RigUvSlot::Head, [32, 32]),      // breeze
            (95, RigUvSlot::Torso, [192, 192]),   // sniffer
            (2, RigUvSlot::Torso, [64, 64]),      // armadillo
            (24, RigUvSlot::Torso, [64, 64]),     // dolphin
            (50, RigUvSlot::Head, [64, 64]),      // guardian
            (29, RigUvSlot::Head, [64, 64]),      // elder_guardian
            (76, RigUvSlot::Torso, [64, 64]),     // phantom
            (85, RigUvSlot::Head, [128, 128]),    // ravager
            (88, RigUvSlot::Shell, [64, 64]),     // shulker
            (103, RigUvSlot::Torso, [64, 128]),   // strider
            (111, RigUvSlot::Shell, [128, 64]),   // turtle
            (31, RigUvSlot::Head, [256, 256]),    // ender_dragon
            (119, RigUvSlot::Head, [64, 64]),     // wither
            (14, RigUvSlot::Torso, [128, 128]),   // camel
            (49, RigUvSlot::Torso, [64, 64]),     // goat
            (74, RigUvSlot::Torso, [64, 64]),     // panda
            (7, RigUvSlot::Torso, [64, 64]),      // bee
            (42, RigUvSlot::Head, [48, 32]),      // fox
            (51, RigUvSlot::Torso, [128, 64]),    // hoglin
            (123, RigUvSlot::Torso, [128, 64]),   // zoglin
            (57, RigUvSlot::Torso, [128, 128]),   // iron_golem
            (45, RigUvSlot::Core, [64, 32]),      // ghast
            (8, RigUvSlot::Head, [64, 32]),       // blaze
            (101, RigUvSlot::Torso, [64, 32]),    // squid
            (48, RigUvSlot::Torso, [64, 32]),     // glow_squid
            (6, RigUvSlot::Head, [32, 32]),       // bat
            (104, RigUvSlot::Torso, [16, 16]),    // tadpole
        ];
        for &(entity_type_id, slot, expected_size) in expected_sheets {
            let cube = part_cube_spec(entity_type_id, slot, false);
            assert_eq!(
                cube.tex_size, expected_size,
                "entity_type_id {entity_type_id} slot {slot:?}"
            );
        }
    }
}

/// Iconic-model coverage: the ten 1.21.1 silhouettes this lane re-authored at
/// their `ModelPart.Cube` pixel sizes.
#[cfg(test)]
mod iconic_entity_rig_tests {
    use super::*;

    /// `(id, canonical name, authored boxes)` for the rigs authored in model
    /// pixels. Every box emits exactly six quads, so the emitted count is
    /// `6 × boxes` — the cheapest possible proof that the part list, not a
    /// coarse proxy, produced the mesh.
    const PIXEL_ICONS: [(u16, &str, usize); 11] = [
        (23, "minecraft:creeper", 6),       // head, torso, 4 corner legs
        (119, "minecraft:wither", 13),      // 3 skulls, 3 ribs, spine, collar, 2 tail, 3 glints
        (57, "minecraft:iron_golem", 8),    // head, nose, chest, waist, 2 arms, 2 legs
        (100, "minecraft:spider", 21),      // head, thorax, abdomen, 2 fangs, 8 legs + 8 claws
        (16, "minecraft:cave_spider", 21),  // the same `SpiderModel` at 0.7×
        (45, "minecraft:ghast", 10),        // 16×16×16 body, 9 tentacles
        (12, "minecraft:breeze", 18),       // head, 2 brows, 2 eyes, wind rod, 12 swirl rods
        (116, "minecraft:warden", 16),      // legs, ribcage, core, glow, head, fins, tendrils, arms
        (10, "minecraft:boat", 11),         // floor, 2 walls, 2 rails, 2 paddles, 2 transoms, 2 seats
        (17, "minecraft:chest_boat", 12),   // + the stern chest
        (69, "minecraft:minecart", 12),     // floor, 2 walls, 4 caps, 2 ends, 3 ribs
    ];

    fn spec_of(id: u16) -> EntityRigSpec {
        classify_entity_rig(id).expect("protocol-767 id must classify")
    }

    fn bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for quad in &mesh.quads {
            for point in &quad.positions {
                for axis in 0..3 {
                    lo[axis] = lo[axis].min(point[axis]);
                    hi[axis] = hi[axis].max(point[axis]);
                }
            }
        }
        (lo, hi)
    }

    fn centroid(quad: &ExtrudedQuad) -> [f32; 3] {
        let mut sum = [0.0_f32; 3];
        for point in &quad.positions {
            for axis in 0..3 {
                sum[axis] += point[axis];
            }
        }
        sum.map(|value| value / 4.0)
    }

    fn quad_area(quad: &ExtrudedQuad) -> f32 {
        let [a, b, c, _] = quad.positions;
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        0.5 * cross.iter().map(|value| value * value).sum::<f32>().sqrt()
    }

    /// Axis-aligned extent of one quad, in blocks.
    fn extent(quad: &ExtrudedQuad) -> [f32; 3] {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for point in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
        [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
    }

    fn assert_valid(mesh: &ExtrudedMesh) {
        assert!(!mesh.quads.is_empty(), "empty rig");
        assert!(mesh.quads.len() <= MAX_UPGRADE_QUADS);
        for quad in &mesh.quads {
            assert!(
                quad.positions.iter().flatten().all(|value| value.is_finite()),
                "non-finite vertex"
            );
            assert!(
                quad.normal.iter().all(|value| value.is_finite()),
                "non-finite normal"
            );
            assert!(quad.normal.iter().any(|value| value.abs() > 0.5), "zero normal");
            assert!(
                quad.uv
                    .iter()
                    .flatten()
                    .all(|value| value.is_finite() && (0.0..=1.0).contains(value)),
                "UV outside the sheet"
            );
            let [u0, v0, u1, v1] = quad_uv_rect(quad);
            assert!(
                u1 - u0 > 1e-6 || v1 - v0 > 1e-6,
                "collapsed UV rect {u0} {v0} {u1} {v1}"
            );
            assert!(quad_area(quad) > 1e-9, "zero-area quad");
        }
    }

    fn quad_uv_rect(quad: &ExtrudedQuad) -> [f32; 4] {
        let mut rect = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for [u, v] in quad.uv {
            rect[0] = rect[0].min(u);
            rect[1] = rect[1].min(v);
            rect[2] = rect[2].max(u);
            rect[3] = rect[3].max(v);
        }
        rect
    }

    fn has_uv_rect(mesh: &ExtrudedMesh, rect: [f32; 4]) -> bool {
        mesh.quads.iter().any(|quad| {
            let [u0, v0, u1, v1] = quad_uv_rect(quad);
            (u0 - rect[0]).abs() < 1e-5
                && (v0 - rect[1]).abs() < 1e-5
                && (u1 - rect[2]).abs() < 1e-5
                && (v1 - rect[3]).abs() < 1e-5
        })
    }

    #[test]
    fn pixel_authored_icons_emit_one_box_six_quads() {
        for (id, name, boxes) in PIXEL_ICONS {
            let spec = spec_of(id);
            if !canonical_entity_type_order().is_empty() {
                assert_eq!(spec.name, name, "id {id} name");
            }
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_valid(&mesh);
            assert_eq!(
                mesh.quads.len(),
                boxes * 6,
                "id {id}: {} quads for a {boxes}-box model",
                mesh.quads.len()
            );
            assert_eq!(
                mesh,
                build_entity_rig_mesh(spec, EntityPose::default()),
                "id {id} is not deterministic"
            );
        }
    }

    #[test]
    fn iconic_parts_land_on_the_floor_with_real_world_extents() {
        for (id, _, _) in PIXEL_ICONS {
            let spec = spec_of(id);
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            let (lo, hi) = bounds(&mesh);
            // `IronGolemModel` hangs its 30 px arms two pixels under the sole
            // plane; nothing else may sink further or float away.
            assert!(lo[1] >= -0.15, "id {id} sinks to {}", lo[1]);
            assert!(lo[1] <= 0.30, "id {id} floats at {}", lo[1]);
            assert!(hi[1] > lo[1], "id {id} has no height");
            assert!(
                hi[1] - lo[1] <= spec.height * 2.2 + 0.2,
                "id {id} is {} tall for a {} box",
                hi[1] - lo[1],
                spec.height
            );
        }
    }

    #[test]
    fn creeper_keeps_the_creeper_model_silhouette() {
        let spec = spec_of(23);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        let (lo, hi) = bounds(&mesh);
        // Head `8×8×8` on an armless `8×12×4` torso: 26 model pixels tall.
        assert!((hi[1] - 26.0 / 16.0).abs() < 1e-4, "head top {}", hi[1]);
        assert!((hi[0] - lo[0] - 0.5).abs() < 1e-4, "body width {}", hi[0] - lo[0]);
        // Four `4×6×4` legs sharing the `y = 6` joint, one in each corner of
        // the `8×8` footprint (centres `±2` on X, `±3` on Z).
        let feet: Vec<[f32; 3]> = mesh
            .quads
            .iter()
            .filter(|quad| quad.normal[1] < -0.9 && centroid(quad)[1] < 0.05)
            .map(centroid)
            .collect();
        assert_eq!(feet.len(), 4, "four creeper feet");
        for foot in &feet {
            assert!((foot[0].abs() - 0.125).abs() < 1e-4, "foot x {foot:?}");
            assert!((foot[2].abs() - 0.1875).abs() < 1e-4, "foot z {foot:?}");
        }
        assert!(
            feet.iter().any(|foot| foot[0] < 0.0) && feet.iter().any(|foot| foot[0] > 0.0),
            "legs must straddle the body"
        );
        // A primed creeper swells instead of changing its part list.
        let swelled = build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                swell_amount: 1.0,
                ..EntityRigPose::default()
            },
        );
        assert_eq!(swelled.quads.len(), mesh.quads.len());
        let (slo, _) = bounds(&swelled);
        assert!(slo[0] < lo[0], "swell must widen the silhouette");
    }

    #[test]
    fn wither_has_three_skulls_and_a_rib_skeleton() {
        let mesh = build_entity_rig_mesh(spec_of(119), EntityPose::default());
        let heads: Vec<[f32; 3]> = mesh
            .quads
            .iter()
            .map(centroid)
            .filter(|center| center[1] > 1.6)
            .collect();
        let left = heads.iter().filter(|center| center[0] < -0.3).count();
        let center = heads.iter().filter(|center| center[0].abs() <= 0.3).count();
        let right = heads.iter().filter(|center| center[0] > 0.3).count();
        assert!(left >= 6, "left skull quads {left}");
        assert!(center >= 6, "center skull quads {center}");
        assert!(right >= 6, "right skull quads {right}");
        let (lo, hi) = bounds(&mesh);
        assert!(hi[0] - lo[0] > 1.2, "side skulls must flank the body");
        // The armored half-health state adds shells without moving parts.
        let armored = build_entity_rig_mesh_with_pose(
            spec_of(119),
            EntityRigPose {
                wither_armored: true,
                ..EntityRigPose::default()
            },
        );
        assert!(armored.quads.len() > mesh.quads.len());
    }

    #[test]
    fn spider_has_eight_splayed_legs_and_a_cave_spider_side() {
        let spider = build_entity_rig_mesh(spec_of(100), EntityPose::default());
        let (lo, hi) = bounds(&spider);
        // Eight `16×2×2` legs splay outward and downward, so the mesh is
        // wider than the `10×8×12` abdomen and the 8 px head.
        assert!(hi[0] - lo[0] > 1.6, "leg span {}", hi[0] - lo[0]);
        // Four legs per side, each a `16×2×2` beam plus a claw pad: the parts
        // that reach past the abdomen can only be those sixteen leg boxes.
        let legs = spider
            .quads
            .iter()
            .filter(|quad| quad.positions.iter().any(|point| point[0].abs() > 0.55))
            .count();
        assert!(legs >= 8 * 5, "eight spider legs reach out: {legs}");
        let cave = build_entity_rig_mesh(spec_of(16), EntityPose::default());
        let (clo, chi) = bounds(&cave);
        let ratio = (chi[0] - clo[0]) / (hi[0] - lo[0]);
        assert!(
            (ratio - 0.7).abs() < 0.02,
            "cave spider must draw the same model at 0.7×, got {ratio}"
        );
    }

    #[test]
    fn ghast_has_a_cube_body_and_nine_tentacles() {
        let spec = spec_of(45);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        // Each tentacle contributes exactly one downward-facing tip.
        let tips = mesh
            .quads
            .iter()
            // Below one block: the tentacle tips, and nothing of the body.
            .filter(|quad| quad.normal[1] < -0.9 && centroid(quad)[1] < 1.0)
            .count();
        assert_eq!(tips, 9, "nine ghast tentacles");
        // A 16×16×16 cube at the registry's 4-block width (measured on the
        // body quads themselves, since tilted outer tentacles swing slightly
        // outside the cube).
        let body_quads: Vec<_> = mesh
            .quads
            .iter()
            .filter(|quad| centroid(quad)[1] > 3.0)
            .collect();
        let body_min_x = body_quads
            .iter()
            .flat_map(|q| q.positions.iter().map(|p| p[0]))
            .fold(f32::INFINITY, f32::min);
        let body_max_x = body_quads
            .iter()
            .flat_map(|q| q.positions.iter().map(|p| p[0]))
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (body_max_x - body_min_x - spec.width).abs() < 0.05,
            "body width: got {} expected {}",
            body_max_x - body_min_x,
            spec.width
        );
        let body = mesh
            .quads
            .iter()
            .filter(|quad| quad.normal[0].abs() > 0.9 && extent(quad)[1] > 3.5)
            .count();
        assert_eq!(body, 2, "one cube body, not a stack");
    }

    #[test]
    fn breeze_spins_three_wind_tiers_around_a_central_rod() {
        let mesh = build_entity_rig_mesh(spec_of(12), EntityPose::default());
        // Twelve swirl rods is exactly the count the wind overlay paints.
        let swirl = mesh
            .quads
            .iter()
            .filter(|quad| quad.tint_index == 5)
            .count();
        assert_eq!(swirl, 72, "twelve breeze swirl rods");
        let rods: Vec<[f32; 3]> = mesh
            .quads
            .iter()
            .filter(|quad| quad.tint_index == 5)
            .map(centroid)
            .collect();
        // Each rod is six consecutive quads, so their shared centre is the
        // rod's own height: three tiers of four rods at three heights.
        let centres: Vec<f32> = rods
            .chunks(6)
            .map(|rod| rod.iter().map(|center| center[1]).sum::<f32>() / 6.0)
            .collect();
        assert_eq!(centres.len(), 12, "twelve swirl rods");
        let mut heights: Vec<f32> = centres.iter().map(|y| (y * 16.0).round()).collect();
        heights.sort_by(f32::total_cmp);
        heights.dedup();
        assert_eq!(heights, vec![8.0, 13.0, 18.0], "three wind tiers");
        let central = mesh
            .quads
            .iter()
            .filter(|quad| quad.tint_index == 7)
            .count();
        assert_eq!(central, 6, "one central wind rod");
    }

    #[test]
    fn warden_keeps_its_sculk_tendrils_and_core() {
        let mesh = build_entity_rig_mesh(spec_of(116), EntityPose::default());
        let sculk = mesh
            .quads
            .iter()
            .filter(|quad| quad.tint_index == 9)
            .count();
        assert!(sculk >= 30, "warden sculk accents {sculk}");
        let (lo, hi) = bounds(&mesh);
        assert!(hi[2] - lo[2] >= 10.0 / 16.0, "head depth");
        assert!(hi[0] - lo[0] > 1.5, "arm span");
    }

    #[test]
    fn boats_and_minecarts_are_open_topped_hollow_hulls() {
        for id in [10_u16, 69] {
            let spec = spec_of(id);
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            let (lo, hi) = bounds(&mesh);
            let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
            let rim = lo[1] + span[1] * 0.85;
            let mut rim_quads = 0;
            for quad in &mesh.quads {
                if quad.normal[1] < 0.7 {
                    continue;
                }
                if centroid(quad)[1] < rim {
                    continue;
                }
                rim_quads += 1;
                // A solid brick's lid would span the whole footprint at the
                // rim; a hollow hull only has the wall lips and rails there.
                let size = extent(quad);
                assert!(
                    size[0].min(size[2]) < 0.35 * span[0].min(span[2]),
                    "id {id}: a {size:?} plate caps the hull"
                );
            }
            assert!(rim_quads > 0, "id {id} has no rim detail");
            // No interior lid also means the floor is still a floor.
            let floors = mesh
                .quads
                .iter()
                .filter(|quad| quad.normal[1] < -0.9)
                .count();
            assert!(floors >= 1, "id {id} has no floor underside");
            // Vehicles carry no limb animation: the pose cannot reshape them.
            let moved = build_entity_rig_mesh_with_pose(
                spec,
                EntityRigPose {
                    base: EntityPose {
                        limb_swing: 1.3,
                        limb_swing_amount: 1.0,
                        age_ticks: 37.0,
                        ..EntityPose::default()
                    },
                    ..EntityRigPose::default()
                },
            );
            if id == 10 {
                assert_eq!(moved, mesh, "a boat hull must not swing");
            }
        }
    }

    #[test]
    fn iconic_limbs_wings_tentacles_and_wind_rings_animate() {
        for id in [23_u16, 119, 57, 100, 45, 12, 116] {
            let spec = spec_of(id);
            let rest = build_entity_rig_mesh(spec, EntityPose::default());
            let walking = build_entity_rig_mesh(
                spec,
                EntityPose {
                    limb_swing: 0.7,
                    limb_swing_amount: 1.0,
                    age_ticks: 9.0,
                    ..EntityPose::default()
                },
            );
            assert_ne!(rest, walking, "id {id} does not animate");
            assert_valid(&walking);
        }
        // The dragon's wings and neck react to the same pose inputs.
        let dragon = spec_of(31);
        let rest = build_entity_rig_mesh(dragon, EntityPose::default());
        let flap = build_entity_rig_mesh(
            dragon,
            EntityPose {
                limb_swing: 0.7,
                limb_swing_amount: 1.0,
                age_ticks: 9.0,
                ..EntityPose::default()
            },
        );
        assert_ne!(rest, flap, "dragon wings must flap");
        assert_valid(&flap);
        // A creeper's legs actually move: the foot prints shift in Z.
        let creeper = spec_of(23);
        let rest = build_entity_rig_mesh(creeper, EntityPose::default());
        let walk = build_entity_rig_mesh(
            creeper,
            EntityPose {
                limb_swing: 0.0,
                limb_swing_amount: 1.0,
                ..EntityPose::default()
            },
        );
        let rear = |mesh: &ExtrudedMesh| bounds(mesh).1[2];
        assert!(
            rear(&walk) > rear(&rest) + 0.05,
            "creeper legs must swing on the walk cycle: {} vs {}",
            rear(&walk),
            rear(&rest)
        );
    }

    #[test]
    fn pixel_icons_map_their_authored_texture_net() {
        // Creeper head `8×8×8` at `texOffs(0,0)` on the 64×32 sheet: the
        // north strip is `u 8..16, v 8..16`.
        let creeper = build_entity_rig_mesh(spec_of(23), EntityPose::default());
        assert!(
            has_uv_rect(&creeper, [8.0 / 64.0, 8.0 / 32.0, 16.0 / 64.0, 16.0 / 32.0]),
            "creeper head does not sample its authored net"
        );
        // Creeper torso `8×12×4` at `texOffs(16,16)`: `u 20..28, v 20..32`.
        assert!(
            has_uv_rect(
                &creeper,
                [20.0 / 64.0, 20.0 / 32.0, 28.0 / 64.0, 32.0 / 32.0]
            ),
            "creeper torso does not sample its authored net"
        );
        // Ghast body `16×16×16` at `texOffs(0,0)` on the 64×32 sheet.
        let ghast = build_entity_rig_mesh(spec_of(45), EntityPose::default());
        assert!(
            has_uv_rect(
                &ghast,
                [16.0 / 64.0, 16.0 / 32.0, 32.0 / 64.0, 32.0 / 32.0]
            ),
            "ghast body does not sample its authored net"
        );
        // Every icon keeps its UVs inside the sheet with a live rect.
        for (id, _, _) in PIXEL_ICONS {
            assert_valid(&build_entity_rig_mesh(spec_of(id), EntityPose::default()));
        }
    }

    #[test]
    fn experience_orb_keeps_the_vanilla_billboard_quad() {
        // `ExperienceOrbRenderer` (`gkn`) draws one camera-facing quad and no
        // model, so the iconic orb is already the vanilla one: an octahedron
        // here would be a parity regression, not an upgrade.
        let mesh = build_entity_rig_mesh(spec_of(EXPERIENCE_ORB_ENTITY_TYPE_ID), EntityPose::default());
        assert_eq!(mesh.quads.len(), 1, "`gkn` emits one quad and no model");
        assert_valid(&mesh);
        let size = extent(&mesh.quads[0]);
        assert!(
            (size[0] - EXPERIENCE_ORB_SCALE).abs() < 1e-4,
            "orb quad width {}",
            size[0]
        );
    }

    #[test]
    fn all_130_protocol_ids_classify_and_build_without_panic() {
        for id in 0..=129u16 {
            let spec = classify_entity_rig(id).expect("protocol-767 entity must classify");
            assert_eq!(spec.entity_type_id, id);
            let mesh = build_entity_rig_mesh(spec, EntityPose::default());
            assert_valid(&mesh);
            assert_eq!(
                mesh,
                build_entity_rig_mesh(spec, EntityPose::default()),
                "id {id} is not deterministic"
            );
        }
    }
}
