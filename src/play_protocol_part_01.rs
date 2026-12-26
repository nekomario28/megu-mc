// SPDX-License-Identifier: LGPL-3.0-or-later

// ---------- varint / wire ----------
fn read_varint(b: &mut &[u8]) -> Option<i64> {
    let input = *b;
    let (v, n) = megu_core::varint::read_varlong_i64(input).ok()?;
    *b = &input[n..];
    Some(v)
}
/// Protocol VarInt is at most five bytes; the save reader also supports wider values.
fn read_protocol_i32(b: &mut &[u8]) -> Option<i32> {
    let before = b.len();
    let value = read_varint(b)?;
    if before - b.len() > 5 || value > u32::MAX as i64 {
        return None;
    }
    Some(value as u32 as i32)
}
fn write_varint(out: &mut Vec<u8>, v: i64) {
    // i32-range values encode as VarInt (5-byte u32 LEB128); wider as VarLong.
    if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
        megu_core::varint::write_varint_i32(v as i32, out);
    } else {
        megu_core::varint::write_varlong_i64(v, out);
    }
}
fn write_str(out: &mut Vec<u8>, s: &str) {
    megu_core::varint::write_mc_string(s, out);
}
fn write_pos(out: &mut Vec<u8>, x: i32, y: i32, z: i32) {
    let v = ((x as i64 & 0x3ffffff) << 38) | ((z as i64 & 0x3ffffff) << 12) | (y as i64 & 0xfff);
    out.extend_from_slice(&v.to_be_bytes());
}

// ---------- entity metadata (`set_entity_data`, 0x58) ----------
//
// A `set_entity_data` body is `(index, serializer, value)` triples and nothing
// on the wire names the field: the client resolves both numbers against the
// per-class table it built at load time. A wrong index or a wrong serializer
// therefore never fails locally — the client reads whatever field sits at that
// index, or misparses every following byte of the body, and crashes
// (`IllegalStateException`) or shows the wrong value. Three shipped defects
// were exactly this: a pose plus bed position written under a `SnifferState`
// id, a living entity's health at `8` (`LIVING_ENTITY_FLAGS`), and a cat's
// collar at `21` (the boolean `RELAX_STATE_ONE`).
//
// `proto/src/entity_metadata.rs` is the canonical 1.21.1 table, and it removes
// the room for all three by deriving the serializer from a typed payload. This
// binary cannot link it: root `Cargo.toml` has no `megu-proto` dependency, and
// a new root `mod` for it would break the module-layer ratchet in
// `evidence/foundation/module-layers/policy.json`. The same guarantee is
// rebuilt here on the same names, and `entity_metadata_parity_tests` reads the
// canonical file with `include_str!` to pin every constant below to it.
//
// Never write an index or serializer literal into a body: name the field
// constant and hand it a typed `MetaValue`.

/// The single byte that ends a `set_entity_data` body; no entry may use index
/// `255`.
const META_TERMINATOR: u8 = 0xff;

/// `EntityDataSerializers` ids, in vanilla's registration order — the same
/// table as `proto/src/entity_metadata.rs::MetaSerializer`. Ids are append-only
/// in vanilla, so these are the version's contract rather than a local choice.
const META_SERIALIZER_BYTE: u8 = 0; // 0  — `byte`
const META_SERIALIZER_INT: u8 = 1; // 1  — `int`, a VarInt
const META_SERIALIZER_FLOAT: u8 = 3; // 3  — four big-endian bytes
const META_SERIALIZER_OPTIONAL_BLOCK_POS: u8 = 11; // 11 — flag + packed pos
const META_SERIALIZER_POSE: u8 = 21; // 21 — `pose`, a VarInt ordinal
const META_SERIALIZER_OPTIONAL_COMPONENT: u8 = 6; // 6 — `optional_component`
const META_SERIALIZER_STRING: u8 = 4; // 4 — `string`
const META_SERIALIZER_ITEM_STACK: u8 = 7; // 7 — `item_stack`
const META_SERIALIZER_BOOLEAN: u8 = 8; // 8 — `boolean`
const META_SERIALIZER_ROTATIONS: u8 = 9; // 9 — `rotations`
const META_SERIALIZER_DIRECTION: u8 = 12; // 12 — `direction`
const META_SERIALIZER_OPTIONAL_UUID: u8 = 13; // 13 — `optional_uuid`
const META_SERIALIZER_VILLAGER_DATA: u8 = 19; // 19 — `villager_data`
const META_SERIALIZER_OPTIONAL_UNSIGNED_INT: u8 = 20; // 20 — `optional_unsigned_int`
const META_SERIALIZER_CAT_VARIANT: u8 = 22; // 22 — `cat_variant` holder
const META_SERIALIZER_WOLF_VARIANT: u8 = 23; // 23 — `wolf_variant` holder
const META_SERIALIZER_FROG_VARIANT: u8 = 24; // 24 — `frog_variant` holder
const META_SERIALIZER_PAINTING_VARIANT: u8 = 26; // 26 — `painting_variant` holder
const META_SERIALIZER_ARMADILLO_STATE: u8 = 28; // 28 — `armadillo_state` VarInt ordinal
const META_SERIALIZER_VECTOR3: u8 = 29; // 29 — `vector3`, three big-endian floats
const META_SERIALIZER_QUATERNION: u8 = 30; // 30 — `quaternion`, four big-endian floats

/// The whole protocol 767 `EntityDataSerializers` registration order, as
/// `(id, canonical variant name)`.
///
/// The ids are not the field declaration order: `ajy.<clinit>` constructs every
/// serializer into a field and only then calls `EntityDataSerializers.register`
/// on them in the sequence that assigns the wire ordinals. Read from the
/// pinned 1.21.1 server jar (`ajy`, `javap -p -c`), the `register` calls run
/// `a b c d e f g h k n o p q r i j t l m u v w x y z s A C B D E`, i.e.
/// `byte int long float string component optional_component item_stack boolean
/// rotations block_pos optional_block_pos direction optional_uuid block_state
/// optional_block_state compound_tag particle particles villager_data
/// optional_unsigned_int pose cat_variant wolf_variant frog_variant
/// optional_global_pos painting_variant sniffer_state armadillo_state vector3
/// quaternion`.
///
/// A serializer id is the version's contract, so every id this binary can
/// encode is named by its own constant above and the rows this binary has no
/// producer for carry the bare id: a body must never name an id past this
/// table, and [`meta_serializer_registered`] is the check that says so.
const META_SERIALIZER_REGISTRATION: &[(u8, &str)] = &[
    (META_SERIALIZER_BYTE, "Byte"),
    (META_SERIALIZER_INT, "Int"),
    (2, "Long"),
    (META_SERIALIZER_FLOAT, "Float"),
    (META_SERIALIZER_STRING, "String"),
    (5, "Component"),
    (META_SERIALIZER_OPTIONAL_COMPONENT, "OptionalComponent"),
    (META_SERIALIZER_ITEM_STACK, "ItemStack"),
    (META_SERIALIZER_BOOLEAN, "Boolean"),
    (META_SERIALIZER_ROTATIONS, "Rotations"),
    (10, "BlockPos"),
    (META_SERIALIZER_OPTIONAL_BLOCK_POS, "OptionalBlockPos"),
    (META_SERIALIZER_DIRECTION, "Direction"),
    (META_SERIALIZER_OPTIONAL_UUID, "OptionalUuid"),
    (14, "BlockState"),
    (15, "OptionalBlockState"),
    (16, "CompoundTag"),
    (17, "Particle"),
    (18, "Particles"),
    (META_SERIALIZER_VILLAGER_DATA, "VillagerData"),
    (META_SERIALIZER_OPTIONAL_UNSIGNED_INT, "OptionalUnsignedInt"),
    (META_SERIALIZER_POSE, "Pose"),
    (META_SERIALIZER_CAT_VARIANT, "CatVariant"),
    (META_SERIALIZER_WOLF_VARIANT, "WolfVariant"),
    (META_SERIALIZER_FROG_VARIANT, "FrogVariant"),
    (25, "OptionalGlobalPos"),
    (META_SERIALIZER_PAINTING_VARIANT, "PaintingVariant"),
    (27, "SnifferState"),
    (META_SERIALIZER_ARMADILLO_STATE, "ArmadilloState"),
    (META_SERIALIZER_VECTOR3, "Vector3"),
    (META_SERIALIZER_QUATERNION, "Quaternion"),
];

/// Whether `id` is a serializer protocol 767 registers. The serializer byte is
/// derived from the payload, so the way a wrong id reaches a client is a
/// hand-written row — which this refuses in tests and debug builds.
fn meta_serializer_registered(id: u8) -> bool {
    META_SERIALIZER_REGISTRATION
        .iter()
        .any(|&(row, _)| row == id)
}

/// The 1.21.1 class-tree index of every entity-data field this binary writes,
/// named for the class that owns it (the rows of
/// `proto/src/entity_metadata.rs::meta_index`).
///
/// `Entity`: shared flags `0`, pose `6`. `LivingEntity`: health `9` — not the
/// `8` that holds its flags — and sleeping position `14`. `SnowGolem`: pumpkin
/// `16`. `TamableAnimal`: flags `17`. `Wolf`: collar colour `20`. `Cat`: collar
/// colour `22`, which is neither the wolf's `20` nor `21` (`RELAX_STATE_ONE`).
const META_INDEX_SHARED_FLAGS: u8 = 0;
const META_INDEX_POSE: u8 = 6;
const META_INDEX_HEALTH: u8 = 9;
const META_INDEX_SLEEPING_POS: u8 = 14;
const META_INDEX_SNOW_GOLEM_PUMPKIN: u8 = 16;
const META_INDEX_TAMABLE_FLAGS: u8 = 17;
const META_INDEX_WOLF_COLLAR: u8 = 20;
const META_INDEX_CAT_COLLAR: u8 = 22;

/// `net.minecraft.world.entity.Pose` ordinals the wire can carry.
const POSE_STANDING: i32 = 0;
const POSE_FALL_FLYING: i32 = 1;
const POSE_SLEEPING: i32 = 2;
const POSE_SWIMMING: i32 = 3;
const POSE_CROUCHING: i32 = 5;

/// One metadata payload, typed by the serializer that owns its layout: the wire
/// id is derived ([`MetaValue::serializer`]) instead of being written beside the
/// bytes, so a payload can never travel under a serializer that parses it
/// differently.
#[allow(dead_code)]
enum MetaValue {
    /// `Byte` — one raw byte (shared flags, tamable flags, snow-golem pumpkin).
    Byte(u8),
    /// `Int` — a `VarInt` (collar colour).
    Int(i32),
    /// `Float` — four big-endian bytes (living-entity health).
    Float(f32),
    /// `OptionalBlockPos` — a presence flag, then the packed position.
    OptionalBlockPos(Option<(i32, i32, i32)>),
    /// `Pose` — a `VarInt` pose ordinal.
    Pose(i32),
    /// `OptionalComponent` — presence byte, then the raw NBT payload
    /// (`Entity.DATA_CUSTOM_NAME`).
    OptionalComponent(Option<Vec<u8>>),
    /// `String` — `VarInt` byte length plus UTF-8 (`mooshroom` variant).
    String(String),
    /// `ItemStack` — one pre-encoded 1.21.1 `Slot` payload (`item_frame`).
    /// The layout is pinned by the codec tests; the item-frame writer still
    /// emits through `frame_meta_change_pkt`, so no production body builds one.
    ItemStack(Vec<u8>),
    /// `Boolean` — one byte, `EntityDataSerializers.BOOLEAN`.
    Boolean(bool),
    /// `Rotations` — three big-endian floats (armor-stand pose). Codec-test
    /// only until the armor-stand pose writer lands.
    Rotations([f32; 3]),
    /// `Direction` — `VarInt` direction ordinal (shulker attach face). Codec-test
    /// only until the shulker attach-face writer lands.
    Direction(i32),
    /// `OptionalUuid` — presence byte, then sixteen UUID bytes (fox trusted).
    OptionalUuid(Option<[u8; 16]>),
    /// `VillagerData` — kind/profession/level `VarInt`s.
    VillagerData {
        kind: i32,
        profession: i32,
        level: i32,
    },
    /// `OptionalUnsignedInt` — `VarInt` id offset by one, `0` when absent
    /// (frog tongue target). Codec-test only until that writer lands.
    OptionalUnsignedInt(Option<u32>),
    /// `CatVariant`/`WolfVariant`/`FrogVariant`/`PaintingVariant` — registry
    /// holder `VarInt` id offset by one (`ByteBufCodecs.holder` reference
    /// kind). The serializer id distinguishes the four registries.
    CatVariant(u32),
    WolfVariant(u32),
    FrogVariant(u32),
    PaintingVariant(u32),
    ArmadilloState(i32),
}

impl MetaValue {
    /// The `EntityDataSerializers` id this payload's layout belongs to.
    fn serializer(&self) -> u8 {
        match self {
            Self::Byte(_) => META_SERIALIZER_BYTE,
            Self::Int(_) => META_SERIALIZER_INT,
            Self::Float(_) => META_SERIALIZER_FLOAT,
            Self::OptionalBlockPos(_) => META_SERIALIZER_OPTIONAL_BLOCK_POS,
            Self::Pose(_) => META_SERIALIZER_POSE,
            Self::OptionalComponent(_) => META_SERIALIZER_OPTIONAL_COMPONENT,
            Self::String(_) => META_SERIALIZER_STRING,
            Self::ItemStack(_) => META_SERIALIZER_ITEM_STACK,
            Self::Boolean(_) => META_SERIALIZER_BOOLEAN,
            Self::Rotations(_) => META_SERIALIZER_ROTATIONS,
            Self::Direction(_) => META_SERIALIZER_DIRECTION,
            Self::OptionalUuid(_) => META_SERIALIZER_OPTIONAL_UUID,
            Self::VillagerData { .. } => META_SERIALIZER_VILLAGER_DATA,
            Self::OptionalUnsignedInt(_) => META_SERIALIZER_OPTIONAL_UNSIGNED_INT,
            Self::CatVariant(_) => META_SERIALIZER_CAT_VARIANT,
            Self::WolfVariant(_) => META_SERIALIZER_WOLF_VARIANT,
            Self::FrogVariant(_) => META_SERIALIZER_FROG_VARIANT,
            Self::PaintingVariant(_) => META_SERIALIZER_PAINTING_VARIANT,
            Self::ArmadilloState(_) => META_SERIALIZER_ARMADILLO_STATE,
        }
    }

    /// Append the payload in the layout [`MetaValue::serializer`] names.
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Byte(value) => out.push(*value),
            Self::Int(value) | Self::Pose(value) | Self::ArmadilloState(value) => {
                write_varint(out, i64::from(*value))
            }
            Self::Float(value) => out.extend_from_slice(&value.to_be_bytes()),
            Self::OptionalBlockPos(position) => match position {
                Some((x, y, z)) => {
                    out.push(1);
                    write_pos(out, *x, *y, *z);
                }
                None => out.push(0),
            },
            Self::OptionalComponent(component) => match component {
                Some(bytes) => {
                    out.push(1);
                    out.extend_from_slice(bytes);
                }
                None => out.push(0),
            },
            Self::String(value) => write_str(out, value),
            Self::ItemStack(slot) => out.extend_from_slice(slot),
            Self::Boolean(value) => out.push(u8::from(*value)),
            Self::Rotations([x, y, z]) => {
                out.extend_from_slice(&x.to_be_bytes());
                out.extend_from_slice(&y.to_be_bytes());
                out.extend_from_slice(&z.to_be_bytes());
            }
            Self::Direction(value) => write_varint(out, i64::from(*value)),
            Self::OptionalUuid(uuid) => match uuid {
                Some(uuid) => {
                    out.push(1);
                    out.extend_from_slice(uuid);
                }
                None => out.push(0),
            },
            Self::VillagerData {
                kind,
                profession,
                level,
            } => {
                write_varint(out, i64::from(*kind));
                write_varint(out, i64::from(*profession));
                write_varint(out, i64::from(*level));
            }
            Self::OptionalUnsignedInt(id) => match id {
                Some(id) => write_varint(out, i64::from(*id) + 1),
                None => write_varint(out, 0),
            },
            Self::CatVariant(id) | Self::FrogVariant(id) => {
                // Bootstrap registries: the client resolves the plain
                // `VarInt` registry id without a synced-registry payload.
                write_varint(out, i64::from(*id));
            }
            Self::WolfVariant(id) | Self::PaintingVariant(id) => {
                // `ByteBufCodecs.holder` reference kind: registry id + 1.
                write_varint(out, i64::from(*id) + 1);
            }
        }
    }
}

/// One `set_entity_data` entry: a field constant and its typed payload.
struct MetaEntry {
    index: u8,
    value: MetaValue,
}

impl MetaEntry {
    fn new(index: u8, value: MetaValue) -> Self {
        Self { index, value }
    }

    /// Whether this entry's `(index, serializer)` pair is one the 1.21.1 class
    /// trees define, i.e. a row of [`META_FIELD_TABLE`].
    fn is_known_field(&self) -> bool {
        META_FIELD_TABLE.contains(&(self.index, self.value.serializer()))
    }
}

/// The `(index, serializer)` pairs the vanilla 1.21.1 class trees define — the
/// map a body must stay inside, not an inventory of what every lane currently
/// emits. A body naming any other pair is one a vanilla client cannot read, so
/// the checked encoder refuses it in tests and debug builds.
const META_FIELD_TABLE: &[(u8, u8)] = &[
    (META_INDEX_SHARED_FLAGS, META_SERIALIZER_BYTE),
    (1, META_SERIALIZER_INT),
    (META_INDEX_POSE, META_SERIALIZER_POSE),
    (META_INDEX_HEALTH, META_SERIALIZER_FLOAT),
    (META_INDEX_SLEEPING_POS, META_SERIALIZER_OPTIONAL_BLOCK_POS),
    (2, META_SERIALIZER_OPTIONAL_COMPONENT),
    (3, META_SERIALIZER_BOOLEAN),
    (META_INDEX_SNOW_GOLEM_PUMPKIN, META_SERIALIZER_BYTE),
    (META_INDEX_TAMABLE_FLAGS, META_SERIALIZER_BYTE),
    (META_INDEX_WOLF_COLLAR, META_SERIALIZER_INT),
    (META_INDEX_CAT_COLLAR, META_SERIALIZER_INT),
    // Mob-metadata rows verified against the 1.21.1 `defineSynchedData`
    // declaration order (`aka.a` field order through the class hierarchy).
    // AgeableMob baby flag: boolean at 16.
    (16, META_SERIALIZER_BOOLEAN),
    // Mob.DATA_MOB_FLAGS / blaze charged flags: byte at 15/16.
    (15, META_SERIALIZER_BYTE),
    (16, META_SERIALIZER_BYTE),
    // Slime/MagmaCube ID_SIZE and creeper DATA_SWELL_DIR / panda counters /
    // llama strength+variant / rabbit type / tropical fish packed variant /
    // horse packed variant / axolotl variant / parrot variant / fox type:
    // `int` (VarInt) payloads.
    (16, META_SERIALIZER_INT),
    (17, META_SERIALIZER_INT),
    (18, META_SERIALIZER_INT),
    (19, META_SERIALIZER_INT),
    (20, META_SERIALIZER_INT),
    (21, META_SERIALIZER_INT),
    // Booleans at 17..=21 (`Creeper` powered/ignited 17/18, `Wolf` interested
    // 19, `Cat` lying/relax 20/21) against the plain `byte` fields the same
    // indices carry on other classes (`Sheep` wool 17, `Fox` flags 18,
    // `Shulker` peek/colour 17/18, `Panda` genes/flags 20/21/22), so the flat
    // pair set keeps both rows. `22` is byte-only: the jar declares no
    // `Boolean` there, and a body naming one names a field no client resolves.
    (17, META_SERIALIZER_BOOLEAN),
    (18, META_SERIALIZER_BOOLEAN),
    (19, META_SERIALIZER_BOOLEAN),
    (20, META_SERIALIZER_BOOLEAN),
    (21, META_SERIALIZER_BOOLEAN),
    // Panda main/hidden gene bytes and the `DATA_ID_FLAGS` byte are `byte`
    // serializer 0 at 20/21/22.
    (20, META_SERIALIZER_BYTE),
    (21, META_SERIALIZER_BYTE),
    (22, META_SERIALIZER_BYTE),
    // Cat lying/relax, wolf interested, axolotl playing-dead/from-bucket,
    // creeper powered/ignited, shulker? guardian moving, llama chested,
    // zombie-villager converting: boolean serializer 8.
    (18, META_SERIALIZER_BOOLEAN),
    // String variant (mooshroom) at 17.
    (17, META_SERIALIZER_STRING),
    // Shulker attach face `direction` at 16, peek/colour bytes at 17/18.
    (16, META_SERIALIZER_DIRECTION),
    (17, META_SERIALIZER_BYTE),
    (18, META_SERIALIZER_BYTE),
    // Guardian attack-target entity id `int` at 17.
    (17, META_SERIALIZER_INT),
    // Fox trusted UUIDs `optional_uuid` at 19/20; TamableAnimal owner uuid
    // at 18; frog tongue target `optional_unsigned_int` at 18.
    (18, META_SERIALIZER_OPTIONAL_UUID),
    (19, META_SERIALIZER_OPTIONAL_UUID),
    (20, META_SERIALIZER_OPTIONAL_UUID),
    (18, META_SERIALIZER_OPTIONAL_UNSIGNED_INT),
    // Registry-holder variants: cat 19/22? — cat variant holder at 19,
    // wolf at 22, frog at 17, painting at 8.
    (8, META_SERIALIZER_PAINTING_VARIANT),
    (17, META_SERIALIZER_FROG_VARIANT),
    (19, META_SERIALIZER_CAT_VARIANT),
    (22, META_SERIALIZER_WOLF_VARIANT),
    // VillagerData at villager 18 / zombie-villager 20.
    (18, META_SERIALIZER_VILLAGER_DATA),
    (20, META_SERIALIZER_VILLAGER_DATA),
    // Armor-stand client flags byte at 15 and the six `rotations` poses at
    // 16..=21.
    (16, META_SERIALIZER_ROTATIONS),
    (17, META_SERIALIZER_ROTATIONS),
    (18, META_SERIALIZER_ROTATIONS),
    (19, META_SERIALIZER_ROTATIONS),
    (20, META_SERIALIZER_ROTATIONS),
    (21, META_SERIALIZER_ROTATIONS),
    // Item-frame/glow-item-frame item stack at 8 (`item_stack` serializer 7)
    // and rotation `int` at 9.
    (8, META_SERIALIZER_ITEM_STACK),
    (9, META_SERIALIZER_INT),
    // Armadillo state at 17 (`armadillo_state` serializer 28).
    (17, META_SERIALIZER_ARMADILLO_STATE),
];

/// A complete `set_entity_data` body: the entity id, each entry's
/// `(index, serializer)` plus payload, and the `0xff` terminator. This is the
/// binary's mirror of `megu_proto::entity_metadata::encode_set_entity_data`.
fn encode_set_entity_data(eid: i32, entries: &[MetaEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(eid));
    for entry in entries {
        out.push(entry.index);
        out.push(entry.value.serializer());
        entry.value.encode(&mut out);
    }
    out.push(META_TERMINATOR);
    out
}

/// [`encode_set_entity_data`] with every entry's field pair checked against
/// [`META_FIELD_TABLE`]. Encoding itself cannot fail — the serializer follows
/// from the payload — so the guard is about naming the right *field*: it trips
/// in tests and debug builds instead of on a vanilla client.
fn encode_set_entity_data_checked(eid: i32, entries: &[MetaEntry]) -> Vec<u8> {
    debug_assert!(
        entries.iter().all(MetaEntry::is_known_field),
        "set_entity_data entry is not a 1.21.1 field: {:?}",
        entries
            .iter()
            .filter(|entry| !entry.is_known_field())
            .map(|entry| (entry.index, entry.value.serializer()))
            .collect::<Vec<_>>()
    );
    debug_assert!(
        entries
            .iter()
            .all(|entry| meta_serializer_registered(entry.value.serializer())),
        "set_entity_data serializer is not in the 1.21.1 registration order: {:?}",
        entries
            .iter()
            .map(|entry| entry.value.serializer())
            .filter(|serializer| !meta_serializer_registered(*serializer))
            .collect::<Vec<_>>()
    );
    encode_set_entity_data(eid, entries)
}

/// Pack vanilla 1.21.1 `Entity.DATA_SHARED_FLAGS` (sneak `0x02`, sprint `0x08`,
/// swimming `0x10`, invisible `0x20`, glowing `0x40`, gliding `0x80`) and
/// derive the matching `Pose` ordinal (`Player.updatePlayerPose`).
fn player_pose_and_flags(
    sneak: bool,
    sprint: bool,
    swimming: bool,
    invisible: bool,
    glowing: bool,
    glide: bool,
    sleeping: bool,
) -> (u8, i32) {
    let flags = (u8::from(sneak) * 0x02)
        | (u8::from(sprint) * 0x08)
        | (u8::from(swimming) * 0x10)
        | (u8::from(invisible) * 0x20)
        | (u8::from(glowing) * 0x40)
        | (u8::from(glide) * 0x80);
    let pose = if glide {
        POSE_FALL_FLYING
    } else if sleeping {
        POSE_SLEEPING
    } else if swimming {
        POSE_SWIMMING
    } else if sneak {
        POSE_CROUCHING
    } else {
        POSE_STANDING
    };
    (flags, pose)
}

/// Snapshot a live player's shared entity flags, pose, and optional sleeping
/// bed coordinate (`Player.updateSwimming` + active status effects).
fn player_client_shared_state(
    player: &Client,
    sneak: bool,
    sprint: bool,
    glide: bool,
) -> (u8, i32, Option<(i32, i32, i32)>) {
    let (px, py, pz, ..) = *player.pos.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *player.dim.lock().unwrap_or_else(|e| e.into_inner());
    let swimming =
        sprint && aabb_in_water_dim(dim, player_bounding_box(px, py, pz, false, false));
    let (invisible, glowing) = {
        let effs = player.effs.lock().unwrap_or_else(|e| e.into_inner());
        (
            effs.iter().any(|e| e.id == 13 && e.left > 0),
            effs.iter().any(|e| e.id == 23 && e.left > 0),
        )
    };
    let sleeping_bed = player
        .sleeping
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.bed);
    let (flags, pose) = player_pose_and_flags(
        sneak,
        sprint,
        swimming,
        invisible,
        glowing,
        glide,
        sleeping_bed.is_some(),
    );
    (flags, pose, sleeping_bed)
}

/// Full initial `set_entity_data` (`0x58`) payload sent when a remote player
/// enters another client's tracking set (`ServerEntity.sendPairingData`):
/// shared flags, pose, optional sleeping position, skin customisation layers,
/// and main hand.
fn player_spawn_metadata_packet(player: &Client) -> Vec<u8> {
    let sneak = *player.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let sprint = *player.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    let glide = *player.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let (flags, pose, sleeping_bed) = player_client_shared_state(player, sneak, sprint, glide);
    let info = player_client_information(player);
    let mut entries = vec![
        MetaEntry::new(META_INDEX_SHARED_FLAGS, MetaValue::Byte(flags)),
        MetaEntry::new(META_INDEX_POSE, MetaValue::Pose(pose)),
        MetaEntry::new(
            META_INDEX_MODEL_CUSTOMISATION,
            MetaValue::Byte(info.model_customisation),
        ),
        MetaEntry::new(
            META_INDEX_MAIN_HAND,
            MetaValue::Byte(info.main_hand.wire_id()),
        ),
    ];
    if let Some(bed) = sleeping_bed {
        entries.push(MetaEntry::new(
            META_INDEX_SLEEPING_POS,
            MetaValue::OptionalBlockPos(Some(bed)),
        ));
    }
    encode_set_entity_data_checked(player.eid, &entries)
}

/// `Entity.DATA_SHARED_FLAGS` (sneak `0x02`, sprint `0x08`, swimming `0x10`,
/// invisible `0x20`, glowing `0x40`, gliding `0x80`) plus the pose it implies —
/// the body vanilla's entity-action writer broadcasts after a sneak, sprint or
/// glide edge, merging live swimming/glowing/invisibility/sleeping state when
/// the player is registered.
fn encode_player_pose_metadata(eid: i32, sneak: bool, sprint: bool, glide: bool) -> Vec<u8> {
    let (flags, pose) = if let Some(player) = client_snapshot().into_iter().find(|c| c.eid == eid) {
        let (flags, pose, _) = player_client_shared_state(&player, sneak, sprint, glide);
        (flags, pose)
    } else {
        player_pose_and_flags(sneak, sprint, false, false, false, glide, false)
    };
    encode_set_entity_data_checked(
        eid,
        &[
            MetaEntry::new(META_INDEX_SHARED_FLAGS, MetaValue::Byte(flags)),
            MetaEntry::new(META_INDEX_POSE, MetaValue::Pose(pose)),
        ],
    )
}

// Protocol 767 (Java 1.21.1) clientbound Play payload encoders.
// Each result contains a packet ID and its unframed payload. Callers decide
// whether and when to send the packet; construction alone is not emission.
fn encode_play_bundle_delimiter() -> (i64, Vec<u8>) {
    (0x00, Vec::new())
}

fn encode_play_add_experience_orb(
    entity_id: i32,
    x: f64,
    y: f64,
    z: f64,
    count: i16,
) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(entity_id));
    for coord in [x, y, z] {
        out.extend_from_slice(&coord.to_be_bytes());
    }
    out.extend_from_slice(&count.to_be_bytes());
    (0x02, out)
}

fn encode_play_block_destruction(
    entity_id: i32,
    position: (i32, i32, i32),
    stage: i8,
) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(entity_id));
    write_pos(&mut out, position.0, position.1, position.2);
    out.push(stage as u8);
    (0x06, out)
}

fn encode_play_chunks_biomes(chunks: &[(i32, i32, &[u8])]) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, chunks.len() as i64);
    for &(x, z, data) in chunks {
        // ChunkPos uses big-endian Z then X in the packed 64-bit value.
        out.extend_from_slice(&z.to_be_bytes());
        out.extend_from_slice(&x.to_be_bytes());
        write_varint(&mut out, data.len() as i64);
        out.extend_from_slice(data);
    }
    (0x0e, out)
}

fn encode_play_cookie_request(key: &str) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_str(&mut out, key);
    (0x16, out)
}

pub enum PlayChatDeletion<'a> {
    Signature(&'a [u8; 256]),
    Indexed(u32),
}

fn encode_play_delete_chat(target: PlayChatDeletion<'_>) -> Option<(i64, Vec<u8>)> {
    let mut out = Vec::new();
    match target {
        PlayChatDeletion::Signature(signature) => {
            write_varint(&mut out, 0);
            out.extend_from_slice(signature);
        }
        PlayChatDeletion::Indexed(index) => {
            write_varint(&mut out, i64::from(index.checked_add(1)?));
        }
    }
    Some((0x1c, out))
}

fn encode_play_horse_screen_open(
    container_id: u8,
    slots: u32,
    entity_id: i32,
) -> (i64, Vec<u8>) {
    let mut out = vec![container_id];
    write_varint(&mut out, i64::from(slots));
    out.extend_from_slice(&entity_id.to_be_bytes());
    (0x23, out)
}

/// `initialize_border` (`0x25`): `ClientboundInitializeBorderPacket` for the player's
/// own level, so a joining or dimension-hopping client takes the server's border as
/// authoritative instead of its `WorldBorder` default.
///
/// 1.21.1 field order (`/tmp/client_mappings.txt`, `ClientboundInitializeBorderPacket`
/// fields `b`..`i`): `f64 newCenterX, f64 newCenterZ, f64 oldSize, f64 newSize,
/// VarLong lerpTime, VarInt newAbsoluteMaxSize, VarInt warningBlocks, VarInt
/// warningTime`. The remaining-lerp field is a **VarLong**, not a VarInt: vanilla
/// writes `WorldBorder.getLerpRemainingTime()` as a long, and a 10-byte encoding of a
/// negative remaining time is only legal through that width.
///
/// The layout itself lives in `WorldBorderState::initialize_packet` — one encoder for
/// the join path (`play_protocol_session.rs`) and this one, so the field order and
/// widths cannot drift between them.
fn encode_initialize_border_packet(state: &WorldBorderState, now_ms: u64) -> (i64, Vec<u8>) {
    state.initialize_packet(now_ms)
}

struct PlayMapIcon<'a> {
    kind: i32,
    x: i8,
    z: i8,
    direction: u8,
    name_nbt: Option<&'a [u8]>,
}

struct PlayMapPatch<'a> {
    columns: u8,
    rows: u8,
    x: u8,
    y: u8,
    colors: &'a [u8],
}

fn encode_play_map_item_data(
    map_id: i32,
    scale: i8,
    locked: bool,
    icons: Option<&[PlayMapIcon<'_>]>,
    patch: Option<&PlayMapPatch<'_>>,
) -> Option<(i64, Vec<u8>)> {
    if map_id < 0 {
        return None;
    }
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(map_id));
    out.extend_from_slice(&[scale as u8, u8::from(locked), u8::from(icons.is_some())]);
    if let Some(icons) = icons {
        write_varint(&mut out, icons.len() as i64);
        for icon in icons {
            if icon.kind < 0 {
                return None;
            }
            write_varint(&mut out, i64::from(icon.kind));
            out.extend_from_slice(&[icon.x as u8, icon.z as u8, icon.direction]);
            out.push(u8::from(icon.name_nbt.is_some()));
            if let Some(name) = icon.name_nbt {
                out.extend_from_slice(name);
            }
        }
    }
    if let Some(patch) = patch {
        if patch.columns == 0
            || patch.rows == 0
            || u16::from(patch.x) + u16::from(patch.columns) > 128
            || u16::from(patch.y) + u16::from(patch.rows) > 128
            || patch.colors.len() != usize::from(patch.columns) * usize::from(patch.rows)
        {
            return None;
        }
        out.extend_from_slice(&[patch.columns, patch.rows, patch.x, patch.y]);
        write_varint(&mut out, patch.colors.len() as i64);
        out.extend_from_slice(patch.colors);
    } else {
        out.push(0); // Zero columns omits the remaining map patch fields.
    }
    Some((0x2c, out))
}

fn encode_play_move_vehicle(
    position: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
) -> (i64, Vec<u8>) {
    let mut out = Vec::with_capacity(32);
    for coord in [position.0, position.1, position.2] {
        out.extend_from_slice(&coord.to_be_bytes());
    }
    out.extend_from_slice(&yaw.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    (0x31, out)
}

fn encode_play_open_book(hand: u8) -> Option<(i64, Vec<u8>)> {
    if hand > 1 {
        return None;
    }
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(hand));
    Some((0x32, out))
}

fn encode_play_ping(id: i32) -> (i64, Vec<u8>) {
    (0x35, id.to_be_bytes().to_vec())
}

fn encode_play_place_ghost_recipe(container_id: u8, recipe: &str) -> (i64, Vec<u8>) {
    let mut out = vec![container_id];
    write_str(&mut out, recipe);
    (0x37, out)
}

fn encode_play_player_combat_end(duration: u32) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(duration));
    (0x3a, out)
}

fn encode_play_player_combat_enter() -> (i64, Vec<u8>) {
    (0x3b, Vec::new())
}

fn encode_play_player_combat_kill(player_id: i32, message: &str) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(player_id));
    out.extend_from_slice(&chat_nbt(message));
    (0x3c, out)
}

/// `custom_chat_completions` (`0x18`): `action` is 0 add / 1 remove / 2 set,
/// followed by a list of strings. Vanilla's `PlayerList` uses it to track the
/// online-name completion set: the joiner gets `add` for every online name
/// and everyone else gets `add` for the new name; a departure removes it.
fn encode_play_custom_chat_completions(action: i64, entries: &[String]) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, action);
    write_varint(&mut out, entries.len() as i64);
    for entry in entries {
        write_str(&mut out, entry);
    }
    (0x18, out)
}

fn encode_play_player_look_at(
    source_anchor: u8,
    target: (f64, f64, f64),
    target_entity: Option<(i32, u8)>,
) -> Option<(i64, Vec<u8>)> {
    if source_anchor > 1 || target_entity.is_some_and(|(_, anchor)| anchor > 1) {
        return None;
    }
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(source_anchor));
    for coord in [target.0, target.1, target.2] {
        out.extend_from_slice(&coord.to_be_bytes());
    }
    out.push(u8::from(target_entity.is_some()));
    if let Some((entity_id, anchor)) = target_entity {
        write_varint(&mut out, i64::from(entity_id));
        write_varint(&mut out, i64::from(anchor));
    }
    Some((0x3f, out))
}

fn encode_play_resource_pack_pop(id: Option<[u8; 16]>) -> (i64, Vec<u8>) {
    let mut out = vec![u8::from(id.is_some())];
    if let Some(id) = id {
        out.extend_from_slice(&id);
    }
    (0x45, out)
}

fn encode_play_select_advancements_tab(tab: Option<&str>) -> (i64, Vec<u8>) {
    let mut out = vec![u8::from(tab.is_some())];
    if let Some(tab) = tab {
        write_str(&mut out, tab);
    }
    (0x4a, out)
}

fn encode_play_server_data(motd: &str, favicon_png: Option<&[u8]>) -> (i64, Vec<u8>) {
    let mut out = chat_nbt(motd);
    out.push(u8::from(favicon_png.is_some()));
    if let Some(icon) = favicon_png {
        write_varint(&mut out, icon.len() as i64);
        out.extend_from_slice(icon);
    }
    (0x4b, out)
}

enum PlaySound<'a> {
    Custom {
        identifier: &'a str,
        fixed_range: Option<f32>,
    },
}

fn encode_play_sound_entity(
    sound: PlaySound<'_>,
    source: u32,
    entity_id: i32,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Option<(i64, Vec<u8>)> {
    let mut out = Vec::new();
    match sound {
        PlaySound::Custom { identifier, fixed_range } => {
            if fixed_range.is_some_and(|range| !range.is_finite() || range < 0.0) {
                return None;
            }
            write_varint(&mut out, 0);
            write_str(&mut out, identifier);
            out.push(u8::from(fixed_range.is_some()));
            if let Some(range) = fixed_range {
                out.extend_from_slice(&range.to_be_bytes());
            }
        }
    }
    write_varint(&mut out, i64::from(source));
    write_varint(&mut out, i64::from(entity_id));
    out.extend_from_slice(&volume.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    out.extend_from_slice(&seed.to_be_bytes());
    Some((0x67, out))
}

fn encode_play_start_configuration() -> (i64, Vec<u8>) {
    (0x69, Vec::new())
}

fn encode_play_store_cookie(key: &str, value: &[u8]) -> Option<(i64, Vec<u8>)> {
    if value.len() > 5120 {
        return None;
    }
    let mut out = Vec::new();
    write_str(&mut out, key);
    write_varint(&mut out, value.len() as i64);
    out.extend_from_slice(value);
    Some((0x6b, out))
}

struct PlayTag<'a> {
    name: &'a str,
    entries: &'a [i32],
}

struct PlayTagRegistry<'a> {
    name: &'a str,
    tags: &'a [PlayTag<'a>],
}

fn encode_play_update_tags(registries: &[PlayTagRegistry<'_>]) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, registries.len() as i64);
    for registry in registries {
        write_str(&mut out, registry.name);
        write_varint(&mut out, registry.tags.len() as i64);
        for tag in registry.tags {
            write_str(&mut out, tag.name);
            write_varint(&mut out, tag.entries.len() as i64);
            for &entry in tag.entries {
                write_varint(&mut out, i64::from(entry));
            }
        }
    }
    (0x78, out)
}

fn encode_play_set_projectile_power(entity_id: i32, acceleration: f64) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(entity_id));
    out.extend_from_slice(&acceleration.to_be_bytes());
    (0x79, out)
}

fn encode_play_custom_report_details(details: &[(&str, &str)]) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, details.len() as i64);
    for &(key, value) in details {
        write_str(&mut out, key);
        write_str(&mut out, value);
    }
    (0x7a, out)
}

enum PlayServerLinkLabel<'a> {
    BuiltIn(u32),
    Custom(&'a [u8]), // Anonymous NBT text component.
}

fn encode_play_server_links(links: &[(PlayServerLinkLabel<'_>, &str)]) -> (i64, Vec<u8>) {
    let mut out = Vec::new();
    write_varint(&mut out, links.len() as i64);
    for (label, url) in links {
        match label {
            PlayServerLinkLabel::BuiltIn(id) => {
                out.push(1);
                write_varint(&mut out, i64::from(*id));
            }
            PlayServerLinkLabel::Custom(nbt) => {
                out.push(0);
                out.extend_from_slice(nbt);
            }
        }
        write_str(&mut out, url);
    }
    (0x7b, out)
}

// ---------------------------------------------------------------------------
// Lane GAP-S2C-18: the eighteen protocol-767 play packets that previously had
// no audit-visible emission. Each encoder below returns the `(packet_id,
// payload)` tuple the broadcast/send machinery consumes; every one of them is
// called by a real gameplay, command, or session path further down.
// ---------------------------------------------------------------------------

/// `level_chunk_with_light` (0x27): finishes the payload `map_chunk_lane`
/// assembled — the block-entity splice and the anti-xray light cull are part
/// of the encode so every tracker receives the same bytes `cached_chunk_frame`
/// prefixes into its shared frame.
fn encode_play_level_chunk_with_light(
    mut payload: Vec<u8>,
    entities: Vec<ChunkBlockEntity>,
    dim: DimId,
) -> (i64, Vec<u8>) {
    splice_chunk_block_entities(&mut payload, entities);
    cull_chunk_light(&mut payload, dim);
    (0x27, payload)
}

/// `set_title_text` (0x65) / `set_subtitle_text` (0x63): the payload is a bare
/// network-NBT text component — the same shape the `/title` command branches
/// emit.
fn encode_play_set_title_text(component_nbt: &[u8]) -> (i64, Vec<u8>) {
    (0x65, component_nbt.to_vec())
}

fn encode_play_set_subtitle_text(component_nbt: &[u8]) -> (i64, Vec<u8>) {
    (0x63, component_nbt.to_vec())
}

/// `set_titles_animation` (0x66): fade-in, stay and fade-out ticks as three
/// big-endian i32 — vanilla `ClientboundSetTitlesAnimationPacket`.
fn encode_play_set_titles_animation(fade_in: i32, stay: i32, fade_out: i32) -> (i64, Vec<u8>) {
    let mut p = Vec::with_capacity(12);
    for v in [fade_in, stay, fade_out] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    (0x66, p)
}

/// `/title <who> title <component>` — `component` is plain text or a JSON/SNBT
/// component, normalized by the same `text_component_nbt` the command lane
/// uses.
pub fn send_play_title_text(s: &mut TcpStream, component: &str) -> std::io::Result<()> {
    send_packet(s, 0x65, encode_play_set_title_text(&text_component_nbt(component)).1)
}

/// `/title <who> subtitle <component>`.
pub fn send_play_subtitle_text(s: &mut TcpStream, component: &str) -> std::io::Result<()> {
    send_packet(s, 0x63, encode_play_set_subtitle_text(&text_component_nbt(component)).1)
}

/// `/title <who> times <fade_in> <stay> <fade_out>` — tick counts as the wire
/// carries them.
pub fn send_play_titles_animation(
    s: &mut TcpStream,
    fade_in: i32,
    stay: i32,
    fade_out: i32,
) -> std::io::Result<()> {
    send_packet(s, 0x66, encode_play_set_titles_animation(fade_in, stay, fade_out).1)
}

/// `player_look_at` (0x3f) — the `ServerPlayer.lookAt` send `/tp ... facing`
/// uses to aim the target client's view: `source_anchor` is 0 = feet /
/// 1 = eyes, `target` the world point, and `target_entity` an optional entity
/// whose anchor point replaces the fixed position.
///
/// `ServerPlayer.lookAt(Anchor, Entity, Anchor)` aims the server-side rotation
/// and then sends `ClientboundPlayerLookAtPacket(fromAnchor, target, toAnchor)`;
/// `ClientboundPlayerLookAtPacket(Anchor, double, double, double)` sends the
/// same packet with the point instead of the entity (`atEntity` cleared). The
/// source anchor is the command source's own anchor — `facing entity` keeps it
/// in the body, `LookAtEntity.perform` reads it from
/// `CommandSourceStack.getAnchor()`.
pub fn send_play_player_look_at(
    s: &mut TcpStream,
    source_anchor: u8,
    target: (f64, f64, f64),
    target_entity: Option<(i32, u8)>,
) -> std::io::Result<()> {
    let Some((_, payload)) = encode_play_player_look_at(source_anchor, target, target_entity)
    else {
        return Ok(());
    };
    send_packet(s, 0x3f, payload)
}

/// `delete_chat` (0x1c): retracts a relayed signed message — the
/// chat-moderation packet. `Signature` targets the message signature bytes,
/// `MessageSignature` an id plus index into the client's signature chain.
pub fn broadcast_play_delete_chat(target: PlayChatDeletion<'_>) {
    let Some((_, payload)) = encode_play_delete_chat(target) else {
        return;
    };
    broadcast_packet(-1, 0x1c, &payload);
}

/// `start_configuration` (0x69): kicks off the optional mid-play reconfigure
/// exchange. The client's `configuration_acknowledged` reply is recorded by
/// `reconfigure_acked`, which tracks the window until play resumes.
pub fn send_play_start_configuration(s: &mut TcpStream) -> std::io::Result<()> {
    send_packet(s, 0x69, encode_play_start_configuration().1)
}

/// `cookie_request` (0x16): the play-phase cookie round-trip; the client's
/// `cookie_response` (C2S 0x11) lands in `client_cookies`.
pub fn send_play_cookie_request(s: &mut TcpStream, key: &str) -> std::io::Result<()> {
    send_packet(s, 0x16, encode_play_cookie_request(key).1)
}

/// `store_cookie` (0x6b): asks the client to persist up to 5 KiB under `key`.
pub fn send_play_store_cookie(s: &mut TcpStream, key: &str, value: &[u8]) -> std::io::Result<()> {
    let Some((_, payload)) = encode_play_store_cookie(key, value) else {
        return Ok(());
    };
    send_packet(s, 0x6b, payload)
}

/// `resource_pack_pop` (0x45): `None` pops the client's whole pack stack.
pub fn send_play_resource_pack_pop(
    s: &mut TcpStream,
    pack_id: Option<[u8; 16]>,
) -> std::io::Result<()> {
    send_packet(s, 0x45, encode_play_resource_pack_pop(pack_id).1)
}

/// `sound_entity` (0x67): `Level.playEntitySound` — the sound rides the
/// entity's position as it moves instead of a fixed point. `source` is the
/// `SoundSource` varint (`neutral` = 6, `players` = 7).
fn broadcast_entity_sound(eid: i32, identifier: &str, source: u32) {
    broadcast_entity_sound_at(eid, identifier, source, 1.0, 1.0);
}

/// Same as [`broadcast_entity_sound`] but carrying the vanilla
/// `playSound(sound, volume, pitch)` arguments — `TurtleLayEggGoal`'s
/// `0.3 / 0.9+random*0.2` needs them.
fn broadcast_entity_sound_at(eid: i32, identifier: &str, source: u32, vol: f32, pitch: f32) {
    let Some((_, payload)) = encode_play_sound_entity(
        PlaySound::Custom {
            identifier,
            fixed_range: None,
        },
        source,
        eid,
        vol,
        pitch,
        world_rng::next_u64() as i64,
    ) else {
        return;
    };
    broadcast_seen_packet(eid, 0x67, &payload);
}

/// Window ids for the horse screen reuse the interactive-menu space (4..=100)
/// so a stale client `container_close` is ignored like a menu id.
fn next_horse_window_id(me: &Client) -> Option<u8> {
    let connection = live_menu_connection(me)?;
    loop {
        let current = connection.next_id.load(Ordering::Relaxed);
        let next = if current == 100 { 4 } else { current + 1 };
        if connection
            .next_id
            .compare_exchange(current, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return Some(current);
        }
    }
}

/// `ServerboundPlayerCommandPacket.Action.OPEN_INVENTORY` while riding an
/// equine: vanilla `ServerPlayer.openHorseInventory` answers
/// `horse_screen_open` (0x23) followed by the container's initial
/// `container_set_content` (0x13) — empty equipment slots, then the player's
/// window slots 9..=44 and an empty carried stack.
fn open_horse_screen(me: &Client) {
    let Some(vehicle) = vehicle_of(me.eid) else {
        return;
    };
    let kind = {
        let mounts = mounts().lock().unwrap_or_else(|e| e.into_inner());
        mounts.registry.kinds.get(&vehicle).copied()
    };
    if !matches!(
        kind,
        Some(
            VehicleKind::Horse
                | VehicleKind::Donkey
                | VehicleKind::Mule
                | VehicleKind::Llama
                | VehicleKind::Camel
        )
    ) {
        return;
    }
    open_horse_screen_for_entity(me, vehicle);
}

/// Vanilla `ServerPlayer.openHorseInventory`: opens the 2-slot equine/llama
/// equipment screen (`horse_screen_open` 0x23 + `container_set_content` 0x13)
/// and registers a `LiveMenu::Horse` session so clicks persist saddle/armor/carpet.
fn open_horse_screen_for_entity(me: &Client, vehicle: i32) {
    let is_llama = {
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ms.iter().find(|m| m.eid == vehicle).is_some_and(|m| {
            entity_spec_by_id(m.etype)
                .is_some_and(|spec| matches!(spec.name, "minecraft:llama" | "minecraft:trader_llama"))
        })
    };
    close_live_menu(me, false, true);
    let Some(connection) = live_menu_connection(me) else {
        return;
    };
    let Some(window_id) = next_horse_window_id(me) else {
        return;
    };
    // Unchested equines expose two slots (saddle + armor/carpet); chest columns
    // only exist once the animal actually carries a chest.
    let slots: u32 = 2;
    let empty: Stack = (0, 0, Vec::new());
    let saddle = if is_mob_saddled(vehicle) {
        name_to_item("saddle").map_or_else(|| empty.clone(), |id| (id, 1, Vec::new()))
    } else {
        empty.clone()
    };
    let armor = live_wolf_body_armor(vehicle).unwrap_or_else(|| empty.clone());
    {
        let mut active = connection.active.lock().unwrap_or_else(|e| e.into_inner());
        *active = Some(LiveMenuSession {
            id: window_id,
            state_id: 0,
            anchor: None,
            menu: LiveMenu::Horse {
                entity_id: vehicle,
                is_llama,
            },
            sent_container: vec![saddle.clone(), armor.clone()],
            quickcraft: QuickCraftState::default(),
        });
    }
    let (_, payload) = encode_play_horse_screen_open(window_id, slots, vehicle);
    let mut w = me.sock.lock().unwrap_or_else(|e| e.into_inner());
    if send_packet(&mut w, 0x23, payload).is_err() {
        return;
    }
    let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let mut content = vec![window_id];
    write_varint(&mut content, 0);
    write_varint(&mut content, i64::from(slots) + 36);
    content.extend_from_slice(&slot_wire(&saddle));
    content.extend_from_slice(&slot_wire(&armor));
    for islot in 9..=44i16 {
        content.extend_from_slice(&slot_wire(inv.get(&islot).unwrap_or(&empty)));
    }
    content.extend_from_slice(&slot_wire(&empty));
    let _ = send_packet(&mut w, 0x13, content);
}

/// Name -> play-registry id resolvers for `update_tags` (0x78) member lists.
/// Unknown members fail closed (skipped) exactly like `resolve_optional_tags`
/// drops unresolvable optional entries.
fn tag_block_wire_id(name: &str) -> Option<i32> {
    let reg = crate::block_registry::breg()?;
    let st = reg.state_of(name, None);
    if reg.name_of(st) != crate::block_registry::ns_name(name) {
        return None;
    }
    reg.block_id_of(st)
}

fn tag_item_wire_id(name: &str) -> Option<i32> {
    name_to_item(name).and_then(|v| i32::try_from(v).ok())
}

fn tag_etype_wire_id(name: &str) -> Option<i32> {
    name_to_etype(name).and_then(|v| i32::try_from(v).ok())
}

fn tag_fluid_wire_id(name: &str) -> Option<i32> {
    Some(match name {
        "minecraft:empty" => 0,
        "minecraft:flowing_water" => 1,
        "minecraft:water" => 2,
        "minecraft:flowing_lava" => 3,
        "minecraft:lava" => 4,
        _ => return None,
    })
}

fn tag_biome_wire_id(name: &str) -> Option<i32> {
    let short = name.rsplit(':').next().unwrap_or(name);
    VANILLA_BIOMES
        .iter()
        .position(|&b| b == short)
        .and_then(|i| i32::try_from(i).ok())
}

/// The resolved `(wire registry, [(tag, member ids)])` map the datapack
/// registry publishes: every category whose members resolve to a live
/// registry id. Categories without a resolver are left out so clients keep
/// their registry-baseline tags — the wire format only carries ids.
type UpdateTagsRegistries = Vec<(String, Vec<(String, Vec<i32>)>)>;

fn update_tags_wire_map() -> UpdateTagsRegistries {
    let categories: Vec<(String, Vec<String>)> = {
        let registry = datapack_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry
            .tags
            .iter()
            .map(|(category, tags)| (category.clone(), tags.keys().cloned().collect()))
            .collect()
    };
    let mut registries: UpdateTagsRegistries = Vec::new();
    for (category, tag_names) in categories {
        let (registry_name, resolve): (&str, fn(&str) -> Option<i32>) = match category.as_str() {
            "block" => ("minecraft:block", tag_block_wire_id),
            "item" => ("minecraft:item", tag_item_wire_id),
            "entity_type" => ("minecraft:entity_type", tag_etype_wire_id),
            "fluid" => ("minecraft:fluid", tag_fluid_wire_id),
            "biome" | "worldgen/biome" => ("minecraft:worldgen/biome", tag_biome_wire_id),
            _ => continue,
        };
        if !registries.iter().any(|(name, _)| name == registry_name) {
            registries.push((registry_name.to_string(), Vec::new()));
        }
        let Some((_, tags)) = registries.iter_mut().find(|(n, _)| n == registry_name) else {
            continue;
        };
        for tag in tag_names {
            let entries: Vec<i32> = datapack_tag_members(&category, &tag)
                .into_iter()
                .filter_map(|name| resolve(&name))
                .collect();
            tags.push((tag, entries));
        }
    }
    registries
}

/// The tag map `update_tags` (0x78) carries, encoded for the play-phase
/// datapack resend.
fn update_tags_wire_payload() -> Vec<u8> {
    let registries = update_tags_wire_map();
    let tag_vecs: Vec<Vec<PlayTag<'_>>> = registries
        .iter()
        .map(|(_, tags)| {
            tags.iter()
                .map(|(name, entries)| PlayTag {
                    name: name.as_str(),
                    entries: entries.as_slice(),
                })
                .collect()
        })
        .collect();
    let wire: Vec<PlayTagRegistry<'_>> = registries
        .iter()
        .zip(&tag_vecs)
        .map(|((name, _), tags)| PlayTagRegistry {
            name: name.as_str(),
            tags: tags.as_slice(),
        })
        .collect();
    encode_play_update_tags(&wire).1
}

/// Decoded `(wire registry, [(tag, member ids)])` form of one `update_tags`
/// body (packet id already consumed). `None` on any malformed field — a
/// captured packet is authoritative input, never partially applied.
fn update_tags_wire_decode(
    mut input: &[u8],
) -> Option<UpdateTagsRegistries> {
    let count = read_protocol_i32(&mut input)?;
    if !(0..=64).contains(&count) {
        return None;
    }
    let mut registries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = registry_wire_name(&mut input)?.to_string();
        let tag_count = read_protocol_i32(&mut input)?;
        if !(0..=4096).contains(&tag_count) {
            return None;
        }
        let mut tags = Vec::with_capacity(tag_count as usize);
        for _ in 0..tag_count {
            let tag = registry_wire_name(&mut input)?.to_string();
            let member_count = read_protocol_i32(&mut input)?;
            if !(0..=0x100000).contains(&member_count) {
                return None;
            }
            let mut members = Vec::with_capacity(member_count.min(4096) as usize);
            for _ in 0..member_count {
                members.push(read_protocol_i32(&mut input)?);
            }
            tags.push((tag, members));
        }
        registries.push((name, tags));
    }
    input.is_empty().then_some(registries)
}

/// Merge the datapack tag map into a baseline tag map: every resolved
/// datapack tag is unioned into the matching registry (the store keeps raw
/// member lists without `replace` flags, so vanilla's `replace:false` append
/// semantics are the honest merge), and registries the baseline never carried
/// are appended.
fn merge_update_tags_baseline(
    mut baseline: UpdateTagsRegistries,
    overlay: UpdateTagsRegistries,
) -> UpdateTagsRegistries {
    for (reg_name, tags) in overlay {
        let Some((_, base_tags)) = baseline.iter_mut().find(|(n, _)| *n == reg_name) else {
            baseline.push((reg_name, tags));
            continue;
        };
        for (tag, members) in tags {
            match base_tags.iter_mut().find(|(t, _)| *t == tag) {
                Some((_, base_members)) => {
                    for id in members {
                        if !base_members.contains(&id) {
                            base_members.push(id);
                        }
                    }
                }
                None => base_tags.push((tag, members)),
            }
        }
    }
    baseline
}

/// The captured `update_tags` (`0x0d`) predates every datapack load: merge
/// the live server-side tag map into it so the configuration phase publishes
/// the same tags a mid-play `update_tags` resend would, the way vanilla's
/// tag-task output is always the current map.
fn config_tags_merge(config: &mut [(i64, Vec<u8>)]) {
    let overlay = update_tags_wire_map();
    if overlay.is_empty() {
        return;
    }
    for (id, packet) in config.iter_mut() {
        if *id != 0x0d {
            continue;
        }
        let mut body = &packet[..];
        if read_varint(&mut body) != Some(0x0d) {
            continue;
        }
        let Some(baseline) = update_tags_wire_decode(body) else {
            continue;
        };
        let merged = merge_update_tags_baseline(baseline, overlay.clone());
        let mut merged_wire = Vec::new();
        write_varint(&mut merged_wire, 0x0d);
        write_varint(&mut merged_wire, merged.len() as i64);
        for (name, tags) in &merged {
            write_str(&mut merged_wire, name);
            write_varint(&mut merged_wire, tags.len() as i64);
            for (tag, members) in tags {
                write_str(&mut merged_wire, tag);
                write_varint(&mut merged_wire, members.len() as i64);
                for member in members {
                    write_varint(&mut merged_wire, i64::from(*member));
                }
            }
        }
        *packet = merged_wire;
    }
}

/// `/reload` and `/datapack` publishes bump `content_revision`; the first tick
/// after an observed bump re-sends the resolved tag map, matching vanilla
/// `reloadPlayerResources` pushing `update_tags` to every play client.
/// A bump that carries synced-registry content cannot be delivered that way —
/// registry data only exists on the wire inside the configuration phase — so
/// vanilla's mid-play `start_configuration` re-entry is used instead: each
/// connection's handler is marked and runs the exchange on its next pass.
fn play_content_revision_sync() {
    static SEEN: AtomicU64 = AtomicU64::new(u64::MAX);
    let revision = content_revision();
    let last = SEEN.swap(revision, Ordering::Relaxed);
    if last == u64::MAX || last == revision {
        return;
    }
    if config_registry_overlays_present() {
        let mut pending = reconfigure_pending().lock().unwrap_or_else(|e| e.into_inner());
        for c in clients().lock().unwrap_or_else(|e| e.into_inner()).iter() {
            pending.insert(c.eid);
        }
        return;
    }
    let payload = update_tags_wire_payload();
    broadcast_packet(-1, 0x78, &payload);
}

/// Entity ids whose connection handler should run the mid-play
/// `start_configuration` exchange: marked by `play_content_revision_sync` when
/// a content revision carries registry content, consumed at the head of the
/// per-connection play loop.
fn reconfigure_pending() -> &'static Mutex<HashSet<i32>> {
    static PENDING: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    PENDING.get_or_init(Mutex::default)
}

/// Whether the enabled datapacks contribute any synced-registry entries — the
/// content only the configuration phase can deliver to a client.
fn config_registry_overlays_present() -> bool {
    load_registry_overlays(std::path::Path::new(DATAPACK_DIRECTORY))
        .map(|overlays| !overlays.is_empty())
        .unwrap_or(false)
}

/// `chunks_biomes` (0x0e) data for one chunk: per-section biome paletted
/// containers — the same `write_palette` encoding `map_chunk_lane` bakes into
/// 0x27 — with the live `/fillbiome` overrides substituted before encoding.
fn chunk_biome_data(
    dim: DimId,
    cx: i32,
    cz: i32,
    overrides: &HashMap<(i32, i32, i32), String>,
) -> Vec<u8> {
    let mut data = Vec::new();
    let min_y = dim.min_y();
    for sy in (min_y..min_y + dim.height()).step_by(16) {
        let generated = worldgen::biome_section_dim(dim, cx, sy, cz)
            .unwrap_or_else(|| Box::new([39i64; 64]));
        let mut biomes = *generated;
        for ly in 0..4i32 {
            for lz in 0..4i32 {
                for lx in 0..4i32 {
                    let key = (cx * 4 + lx, (sy >> 2) + ly, cz * 4 + lz);
                    if let Some(name) = overrides.get(&key) {
                        if let Some(id) = tag_biome_wire_id(name) {
                            biomes[((ly << 4) | (lz << 2) | lx) as usize] = i64::from(id);
                        }
                    }
                }
            }
        }
        write_palette(&mut data, &biomes[..], 1, 3, 6);
    }
    data
}

/// Per-dimension biome override cells cloned out of the store for one sync pass.
type BiomeOverrideSnapshot = Vec<(DimId, HashMap<(i32, i32, i32), String>)>;

/// The `/fillbiome` store only ever inserts, so a growing quart-cell count is
/// the change signal; on change every chunk an override cell touches gets
/// `chunks_biomes` re-sent to the clients currently holding it.
fn biome_override_sync_tick() {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    let snapshot: BiomeOverrideSnapshot = {
        let overrides = biome_overrides()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let total = overrides.values().map(|m| m.len() as u64).sum::<u64>();
        if SEEN.swap(total, Ordering::Relaxed) == total {
            return;
        }
        overrides
            .iter()
            .map(|(dim, cells)| (*dim, cells.clone()))
            .collect()
    };
    for (dim, cells) in snapshot {
        let mut chunks: Vec<(i32, i32)> = cells
            .keys()
            .map(|&(qx, _, qz)| (qx >> 2, qz >> 2))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        chunks.sort_unstable();
        for (cx, cz) in chunks {
            let data = chunk_biome_data(dim, cx, cz, &cells);
            let (_packet, payload) = encode_play_chunks_biomes(&[(cx, cz, data.as_slice())]);
            broadcast_chunk_dim_packet(dim, cx, cz, 0x0e, &payload);
        }
    }
}

fn decode_block_pos(b: &[u8]) -> Option<(i32, i32, i32)> {
    let v = i64::from_be_bytes(*b.first_chunk()?);
    let x = (v >> 38) as i32;
    let z = ((v >> 12) & 0x3ffffff) as i32;
    let y = (v & 0xfff) as i32;
    Some(((x << 6) >> 6, (y << 20) >> 20, (z << 6) >> 6))
}

// A single wall-clock deadline covers every byte of pre-play handshaking.
// Socket read timeouts alone can be bypassed by sending one byte at a time.
fn read_before(s: &mut TcpStream, mut out: &mut [u8], deadline: Instant) -> Option<()> {
    while !out.is_empty() {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        s.set_read_timeout(Some(remaining)).ok()?;
        let n = s.read(out).ok()?;
        if n == 0 {
            return None;
        }
        if let Some(cipher) = conn_cipher(s) {
            cipher.rx.lock().unwrap_or_else(|e| e.into_inner()).decrypt(&mut out[..n]);
        }
        out = &mut out[n..];
    }
    Some(())
}
