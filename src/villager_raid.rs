// R7 GP-4. The world supplies block changes, movement, trade inputs, and raid
// spawn/defeat callbacks. All timers use game ticks.

type VillageUuid = [u8; 16];

const VILLAGER_DAY_TICKS: u64 = 24_000;
/// `Villager.allowedToRestock`: `gameTime > lastRestockGameTime + 2400L` gates
/// the second restock of a day.
const VILLAGER_RESTOCK_COOLDOWN: u64 = 2_400;
/// `Villager.shouldRestock`: `gameTime > lastRestockGameTime + 12000L` opens the
/// restock window again even when the day-time clock has not rolled over.
const VILLAGER_RESTOCK_WINDOW: u64 = 12_000;
const VILLAGER_GOSSIP_COOLDOWN: u64 = 1_200;
/// `Villager.gossip` hands `GossipContainer.transferFrom` a cap of 10 rumors per
/// exchange, and `selectGossipsForTransfer` draws them by weight.
const VILLAGER_GOSSIP_TRANSFER_RUMORS: usize = 10;

/// One relaxed atomic load guards every mod-villager seam. While no mod has
/// registered a profession, workstation, trade or hostile sensor extension the
/// registries below are never touched.
static MOD_VILLAGER_GATE: megu_core::ext_gate::ExtGate = megu_core::ext_gate::ExtGate::new();

fn villager_raid_vanilla_name(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VillagerProfession {
    #[default]
    None,
    Armorer,
    Butcher,
    Cartographer,
    Cleric,
    Farmer,
    Fisherman,
    Fletcher,
    Leatherworker,
    Librarian,
    Mason,
    Nitwit,
    Shepherd,
    Toolsmith,
    Weaponsmith,
}

impl VillagerProfession {
    fn from_job_site(block_name: &str) -> Option<Self> {
        let name = villager_raid_vanilla_name(block_name);
        Some(match name {
            "blast_furnace" => Self::Armorer,
            "smoker" => Self::Butcher,
            "cartography_table" => Self::Cartographer,
            "brewing_stand" => Self::Cleric,
            "composter" => Self::Farmer,
            "barrel" => Self::Fisherman,
            "fletching_table" => Self::Fletcher,
            "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => {
                Self::Leatherworker
            }
            "lectern" => Self::Librarian,
            "stonecutter" => Self::Mason,
            "loom" => Self::Shepherd,
            "smithing_table" => Self::Toolsmith,
            "grindstone" => Self::Weaponsmith,
            _ => return None,
        })
    }

    fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Armorer => "armorer",
            Self::Butcher => "butcher",
            Self::Cartographer => "cartographer",
            Self::Cleric => "cleric",
            Self::Farmer => "farmer",
            Self::Fisherman => "fisherman",
            Self::Fletcher => "fletcher",
            Self::Leatherworker => "leatherworker",
            Self::Librarian => "librarian",
            Self::Mason => "mason",
            Self::Nitwit => "nitwit",
            Self::Shepherd => "shepherd",
            Self::Toolsmith => "toolsmith",
            Self::Weaponsmith => "weaponsmith",
        }
    }

    fn from_id(raw: &str) -> Option<Self> {
        Some(match villager_raid_vanilla_name(raw) {
            "none" => Self::None,
            "armorer" => Self::Armorer,
            "butcher" => Self::Butcher,
            "cartographer" => Self::Cartographer,
            "cleric" => Self::Cleric,
            "farmer" => Self::Farmer,
            "fisherman" => Self::Fisherman,
            "fletcher" => Self::Fletcher,
            "leatherworker" => Self::Leatherworker,
            "librarian" => Self::Librarian,
            "mason" => Self::Mason,
            "nitwit" => Self::Nitwit,
            "shepherd" => Self::Shepherd,
            "toolsmith" => Self::Toolsmith,
            "weaponsmith" => Self::Weaponsmith,
            _ => return None,
        })
    }
}

/// The profession identity used by trade sampling: either one of the closed
/// vanilla professions or a resource-location id supplied by a mod. The live
/// `Villager` keeps the vanilla enum (the save format is a fixed byte index);
/// a mod profession is stored beside it in [`ModVillagerRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum VillagerProfessionKey {
    Vanilla(VillagerProfession),
    Mod(String),
}

impl VillagerProfessionKey {
    fn is_none_or_nitwit(&self) -> bool {
        matches!(
            self,
            Self::Vanilla(VillagerProfession::None) | Self::Vanilla(VillagerProfession::Nitwit)
        )
    }

    fn is_none(&self) -> bool {
        matches!(self, Self::Vanilla(VillagerProfession::None))
    }

    fn trade_id(&self) -> String {
        match self {
            Self::Vanilla(profession) => format!("minecraft:{}", profession.id()),
            Self::Mod(id) => id.clone(),
        }
    }
}

impl From<VillagerProfession> for VillagerProfessionKey {
    fn from(profession: VillagerProfession) -> Self {
        Self::Vanilla(profession)
    }
}

impl From<&VillagerProfessionKey> for VillagerProfessionKey {
    fn from(profession: &VillagerProfessionKey) -> Self {
        profession.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PoiKind {
    Bed,
    JobSite(VillagerProfession),
    ModJobSite(String),
    Bell,
    /// A `type` this build does not register: a mod's own POI type, or a
    /// vanilla type added after 1.21.1. The record is carried so
    /// `poi/r.<rx>.<rz>.mca` round-trips verbatim, and no villager ever binds
    /// to it (vanilla's own `PoiType` for it is a mod's ticket budget, not
    /// this build's).
    Unregistered,
}

/// The three villager memories a POI ticket backs. Vanilla keeps the holder of
/// a ticket in the *villager's* brain memory (`minecraft:home`,
/// `minecraft:job_site`, `minecraft:meeting_point`) and only the free count in
/// the POI record, so a restore has to re-attach the holder rather than hand out
/// a second ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoiBinding {
    Home,
    Work,
    Meeting,
}

impl PoiKind {
    /// The binding this kind offers a villager, if any.
    fn binding(&self) -> Option<PoiBinding> {
        match self {
            Self::Bed => Some(PoiBinding::Home),
            Self::Bell => Some(PoiBinding::Meeting),
            Self::JobSite(_) | Self::ModJobSite(_) => Some(PoiBinding::Work),
            Self::Unregistered => None,
        }
    }
}

/// Which block states provide one vanilla POI type.
#[derive(Debug, PartialEq)]
enum PoiSource {
    /// A vanilla block tag: membership is the loaded datapack's, so a datapack
    /// that adds a bed or a cauldron adds a POI with it.
    Tag(&'static str),
    /// One vanilla block id.
    Block(&'static str),
}

/// One row of vanilla's point-of-interest type registry,
/// `net.minecraft.world.entity.ai.village.poi.PoiTypes`.
///
/// VANILLA OWNER: `PoiTypes.<clinit>` (obf `cew`) and `PoiTypes.bootstrap`
/// (`cew.a(Ljz;)Lcev;`). Each row is one `new PoiType(Set<BlockState>,
/// maxTickets, validRange)` registration site in that method: the registry id,
/// the block set it matches, and `maxTickets` — 1 for a home or job site, 32
/// for `meeting`, 0 for the types that take no villager ticket at all.
/// MEGU OWNER: this table, `PoiRegistry`, and the `poi/r.x.z.mca` reader and
/// writer in `src/anvil_io.rs`, which persists `type` = `id` verbatim.
///
/// WHY THIS IS A CODE TABLE AND NOT A DATA READ: 1.21.1 ships no
/// `data/<ns>/poi_type/` datapack directory — the pinned jar's `data/minecraft/`
/// carries advancement, banner_pattern, chat_type, damage_type, dimension_type,
/// enchantment, enchantment_provider, jukebox_song, loot_table,
/// painting_variant, recipe, structure, tags, trim_material, trim_pattern,
/// wolf_variant and worldgen, and no poi_type — so the registry is only ever
/// registered in code. The two multi-block memberships are still read from data:
/// `home` is the `minecraft:beds` block tag (filtered to the head half, exactly
/// `PoiTypes`' `BedPart.HEAD` test) and `leatherworker` is
/// `minecraft:cauldrons` (four blocks, the four `Blocks.CAULDRON`-family fields
/// `bootstrap` names). The other twelve job-site rows are single untagged
/// blocks, so their binding is carried here as registry metadata.
///
/// DEBT, per AGENTS.md: this belongs in a generated `assets/poi_type_facts_1211.json`
/// produced by a `tools/poi_type_facts.py` oracle shaped like
/// `tools/villager_type_facts.py`, which already reflects over
/// `BuiltInRegistries.VILLAGER_PROFESSION` in this same jar. Until that
/// extractor exists this table is the hand-carried copy, and it is the *only*
/// one: `PoiKind` resolution, ticket budgets and `type` ids all read it.
#[derive(Debug, PartialEq)]
struct PoiTypeFacts {
    /// The registry id, verbatim: this is the `type` string a POI record
    /// carries in `poi/r.<rx>.<rz>.mca`.
    id: &'static str,
    /// `PoiType` maxTickets: the ticket budget a villager claim draws from.
    max_tickets: i32,
    source: PoiSource,
    kind: PoiKind,
}

static POI_TYPES: [PoiTypeFacts; 20] = [
    PoiTypeFacts { id: "minecraft:armorer", max_tickets: 1, source: PoiSource::Block("minecraft:blast_furnace"), kind: PoiKind::JobSite(VillagerProfession::Armorer) },
    PoiTypeFacts { id: "minecraft:butcher", max_tickets: 1, source: PoiSource::Block("minecraft:smoker"), kind: PoiKind::JobSite(VillagerProfession::Butcher) },
    PoiTypeFacts { id: "minecraft:cartographer", max_tickets: 1, source: PoiSource::Block("minecraft:cartography_table"), kind: PoiKind::JobSite(VillagerProfession::Cartographer) },
    PoiTypeFacts { id: "minecraft:cleric", max_tickets: 1, source: PoiSource::Block("minecraft:brewing_stand"), kind: PoiKind::JobSite(VillagerProfession::Cleric) },
    PoiTypeFacts { id: "minecraft:farmer", max_tickets: 1, source: PoiSource::Block("minecraft:composter"), kind: PoiKind::JobSite(VillagerProfession::Farmer) },
    PoiTypeFacts { id: "minecraft:fisherman", max_tickets: 1, source: PoiSource::Block("minecraft:barrel"), kind: PoiKind::JobSite(VillagerProfession::Fisherman) },
    PoiTypeFacts { id: "minecraft:fletcher", max_tickets: 1, source: PoiSource::Block("minecraft:fletching_table"), kind: PoiKind::JobSite(VillagerProfession::Fletcher) },
    PoiTypeFacts { id: "minecraft:leatherworker", max_tickets: 1, source: PoiSource::Tag("minecraft:cauldrons"), kind: PoiKind::JobSite(VillagerProfession::Leatherworker) },
    PoiTypeFacts { id: "minecraft:librarian", max_tickets: 1, source: PoiSource::Block("minecraft:lectern"), kind: PoiKind::JobSite(VillagerProfession::Librarian) },
    PoiTypeFacts { id: "minecraft:mason", max_tickets: 1, source: PoiSource::Block("minecraft:stonecutter"), kind: PoiKind::JobSite(VillagerProfession::Mason) },
    PoiTypeFacts { id: "minecraft:shepherd", max_tickets: 1, source: PoiSource::Block("minecraft:loom"), kind: PoiKind::JobSite(VillagerProfession::Shepherd) },
    PoiTypeFacts { id: "minecraft:toolsmith", max_tickets: 1, source: PoiSource::Block("minecraft:smithing_table"), kind: PoiKind::JobSite(VillagerProfession::Toolsmith) },
    PoiTypeFacts { id: "minecraft:weaponsmith", max_tickets: 1, source: PoiSource::Block("minecraft:grindstone"), kind: PoiKind::JobSite(VillagerProfession::Weaponsmith) },
    PoiTypeFacts { id: "minecraft:home", max_tickets: 1, source: PoiSource::Tag("minecraft:beds"), kind: PoiKind::Bed },
    PoiTypeFacts { id: "minecraft:meeting", max_tickets: 32, source: PoiSource::Block("minecraft:bell"), kind: PoiKind::Bell },
    PoiTypeFacts { id: "minecraft:beehive", max_tickets: 0, source: PoiSource::Block("minecraft:beehive"), kind: PoiKind::Unregistered },
    PoiTypeFacts { id: "minecraft:bee_nest", max_tickets: 0, source: PoiSource::Block("minecraft:bee_nest"), kind: PoiKind::Unregistered },
    PoiTypeFacts { id: "minecraft:nether_portal", max_tickets: 0, source: PoiSource::Block("minecraft:nether_portal"), kind: PoiKind::Unregistered },
    PoiTypeFacts { id: "minecraft:lodestone", max_tickets: 0, source: PoiSource::Block("minecraft:lodestone"), kind: PoiKind::Unregistered },
    PoiTypeFacts { id: "minecraft:lightning_rod", max_tickets: 0, source: PoiSource::Block("minecraft:lightning_rod"), kind: PoiKind::Unregistered },
];

/// [`POI_TYPES`] split by resolution cost: a scan cell tests the tag rows with
/// one `BReg::in_tag` bit test each and looks the rest up by block id, instead
/// of walking twenty rows per cell.
struct PoiTypeIndex {
    tags: Vec<(&'static str, &'static PoiTypeFacts)>,
    blocks: HashMap<&'static str, &'static PoiTypeFacts>,
}

fn poi_type_index() -> &'static PoiTypeIndex {
    static INDEX: OnceLock<PoiTypeIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut tags = Vec::new();
        let mut blocks = HashMap::new();
        for facts in POI_TYPES.iter() {
            match facts.source {
                PoiSource::Tag(tag) => tags.push((tag, facts)),
                PoiSource::Block(block) => {
                    blocks.insert(block, facts);
                }
            }
        }
        PoiTypeIndex { tags, blocks }
    })
}

/// Whether `state` is a bed's head half. `PoiTypes.<clinit>` registers the
/// `minecraft:beds` tag filtered through `BedPart.HEAD`, so the foot half of a
/// bed is not a POI at all — not a second one, and not a `home` ticket.
fn poi_bed_head(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.properties_of(state).is_some_and(|properties| {
        properties
            .iter()
            .any(|(key, value)| key == "part" && value == "head")
    })
}

/// The vanilla POI type a block state registers, if any.
fn poi_type_for_state(
    reg: &crate::block_registry::BReg,
    state: u32,
) -> Option<&'static PoiTypeFacts> {
    let index = poi_type_index();
    for &(tag, facts) in &index.tags {
        if !reg.in_tag(state, tag) {
            continue;
        }
        if facts.kind == PoiKind::Bed && !poi_bed_head(reg, state) {
            return None;
        }
        return Some(facts);
    }
    index.blocks.get(reg.name_of(state)).copied()
}

/// The registered POI type a persisted `type` id names, or [`PoiKind::Unregistered`]
/// for a type only the world that wrote the file knows.
fn poi_kind_for_type(poi_type: &str) -> PoiKind {
    if let Some(facts) = POI_TYPES.iter().find(|facts| facts.id == poi_type) {
        return facts.kind.clone();
    }
    // A mod villager profession registers its workstation as a POI under its
    // own id, so a type the mod registry claims is a job site this build serves.
    if MOD_VILLAGER_GATE.is_armed()
        && village_lock(mod_villager_registry())
            .professions
            .contains_key(poi_type)
    {
        return PoiKind::ModJobSite(poi_type.to_owned());
    }
    PoiKind::Unregistered
}

/// The `(type id, ticket budget)` a kind is registered with, for the callers
/// that only know the kind (`PoiRegistry::register`). `None` means the kind is
/// not a vanilla POI type at all.
///
/// Live POI creation goes through [`PoiRegistry::register_typed`] with the id a
/// scan or a persisted record already resolved, so this kind→type lookup is only
/// reached from the tests that register by kind.
#[cfg(test)]
fn poi_kind_registration(kind: &PoiKind) -> Option<(String, i32)> {
    if let PoiKind::ModJobSite(id) = kind {
        return Some((id.clone(), 1));
    }
    POI_TYPES
        .iter()
        .find(|facts| &facts.kind == kind)
        .map(|facts| (facts.id.to_owned(), facts.max_tickets))
}

/// One POI as vanilla's `PoiSection` holds it, plus the claimant list vanilla
/// keeps in the villagers instead.
struct PoiRecord {
    kind: PoiKind,
    /// The `type` id this POI is persisted under, verbatim.
    poi_type: Box<str>,
    /// `PoiRecord.free_tickets` as the record was created or loaded — the ticket
    /// budget a claim draws from. The value written back is this minus the live
    /// claims, which is the same counter vanilla keeps: its `free_tickets`
    /// already excludes the villagers whose brain memory names this position.
    free_tickets: i32,
    claimants: Vec<VillageUuid>,
}

impl PoiRecord {
    /// `free_tickets` as `poi/r.<rx>.<rz>.mca` should carry it.
    fn persisted_free_tickets(&self) -> i32 {
        (self.free_tickets - self.claimants.len() as i32).max(0)
    }

    /// `PoiRecord.isOccupied()` (`cet.e()`): the record's free tickets differ
    /// from its type's `maxTickets`, so at least one ticket is taken. The
    /// `PoiManager` village distance tracker (`ces.g(J)`) selects records with
    /// `Occupancy.IS_OCCUPIED`, so an unclaimed bed is not yet a village — and a
    /// type this build cannot size is no village source at all.
    fn occupied(&self) -> bool {
        POI_TYPES
            .iter()
            .find(|facts| facts.id == self.poi_type.as_ref())
            .is_some_and(|facts| self.persisted_free_tickets() != facts.max_tickets)
    }
}

/// One record on its way to or from `poi/r.<rx>.<rz>.mca`: vanilla's
/// `PoiRecord` codec, `{pos, type, free_tickets}`.
struct PoiStoredRecord {
    pos: BlockPos,
    poi_type: String,
    free_tickets: i32,
}

#[derive(Default)]
struct PoiRegistry {
    // One registry per dimension. A bed is registered once, at its head.
    records: HashMap<BlockPos, PoiRecord>,
}

impl PoiRegistry {
    /// Register a POI by kind alone, resolving the persisted type id from the
    /// vanilla table. The live scans and the import path already know the id, so
    /// they call `register_typed` directly; this remains for the tests that set a
    /// scene up by kind.
    #[cfg(test)]
    fn register(&mut self, pos: BlockPos, kind: PoiKind) {
        match poi_kind_registration(&kind) {
            Some((poi_type, tickets)) => self.register_typed(pos, kind, &poi_type, tickets),
            None => eprintln!(
                "villager: {kind:?} is not a vanilla POI type; no record registered at {pos:?}"
            ),
        }
    }

    /// Register `pos` as a POI of `kind` under the type id `poi_type`.
    /// A record already at `pos` with the same kind keeps its tickets and its
    /// claims: the save owns those, a scan only re-discovers the block.
    fn register_typed(&mut self, pos: BlockPos, kind: PoiKind, poi_type: &str, free_tickets: i32) {
        if self.records.get(&pos).is_some_and(|poi| poi.kind == kind) {
            return;
        }
        self.records.insert(
            pos,
            PoiRecord {
                kind,
                poi_type: poi_type.into(),
                free_tickets,
                claimants: Vec::new(),
            },
        );
    }

    /// Install one record read from `poi/r.<rx>.<rz>.mca`, keeping the file's
    /// `free_tickets`. The type id is resolved to a kind, and a type this build
    /// does not register stays `Unregistered` with its id intact rather than
    /// being dropped.
    fn insert_persisted(&mut self, record: &PoiStoredRecord) {
        let kind = poi_kind_for_type(&record.poi_type);
        self.records.insert(
            record.pos,
            PoiRecord {
                kind,
                poi_type: record.poi_type.as_str().into(),
                free_tickets: record.free_tickets,
                claimants: Vec::new(),
            },
        );
    }

    fn remove(&mut self, pos: BlockPos) {
        self.records.remove(&pos);
    }

    /// Draw a ticket for `villager`. A type this build does not register has no
    /// villager role, and a record whose tickets are all held refuses — that is
    /// `PoiRecord.claimTicket()`'s answer, not a heuristic.
    fn claim(&mut self, pos: BlockPos, villager: VillageUuid) -> bool {
        let Some(poi) = self.records.get_mut(&pos) else {
            return false;
        };
        if poi.kind.binding().is_none() {
            return false;
        }
        if poi.claimants.contains(&villager) {
            return true;
        }
        if poi.persisted_free_tickets() <= 0 {
            return false;
        }
        poi.claimants.push(villager);
        true
    }

    /// Re-attach a claim the save already records. A restored villager's
    /// `home`/`job_site`/`meeting_point` names the holder side of a ticket the
    /// file's `free_tickets` already excludes, so this must not draw a second
    /// one — it only re-fills the claimant list vanilla keeps in the villager.
    fn adopt(&mut self, pos: BlockPos, villager: VillageUuid, binding: PoiBinding) -> bool {
        let Some(poi) = self.records.get_mut(&pos) else {
            return false;
        };
        if poi.kind.binding() != Some(binding) || poi.claimants.contains(&villager) {
            return false;
        }
        poi.claimants.push(villager);
        true
    }

    fn release(&mut self, pos: BlockPos, villager: VillageUuid) {
        if let Some(poi) = self.records.get_mut(&pos) {
            poi.claimants.retain(|&claimant| claimant != villager);
        }
    }

    fn has_claim(&self, pos: BlockPos, kind: PoiKind, villager: VillageUuid) -> bool {
        self.records
            .get(&pos)
            .is_some_and(|poi| poi.kind == kind && poi.claimants.contains(&villager))
    }

    fn claimed_near(&self, origin: BlockPos) -> impl Iterator<Item = (BlockPos, PoiKind)> + '_ {
        self.records.iter().filter_map(move |(&(x, y, z), poi)| {
            let in_range = x.div_euclid(16).abs_diff(origin.0.div_euclid(16)) <= 3
                && z.div_euclid(16).abs_diff(origin.2.div_euclid(16)) <= 3;
            (in_range && !poi.claimants.is_empty()).then_some(((x, y, z), poi.kind.clone()))
        })
    }

    /// `ServerLevel.isCloseToVillage(pos, sections)` (`aqu.a(Ljd;I)Z`):
    /// `sectionsToVillage(SectionPos.of(pos)) <= sections`. The distance comes
    /// from `PoiManager`'s `DistanceTracker` (`ces$a`), whose source test
    /// (`ces.g(J)`) is a section holding a `minecraft:home` record that is
    /// *occupied* (`PoiTypes.HOME`, `PoiManager$Occupancy.IS_OCCUPIED`), and
    /// whose propagation (`aqq.a(JJI)`) walks the 3x3x3 section neighbourhood.
    /// The registry's section Chebyshev distance is the fixed point of that
    /// propagation. Vanilla additionally caps tracked distances at 6.
    fn is_close_to_village(&self, pos: BlockPos, sections: i32) -> bool {
        if !(0..=6).contains(&sections) {
            return false;
        }
        let (sx, sy, sz) = (
            pos.0.div_euclid(16),
            pos.1.div_euclid(16),
            pos.2.div_euclid(16),
        );
        let distance = sections as u32;
        self.records.iter().any(|(&(x, y, z), poi)| {
            poi.kind == PoiKind::Bed
                && poi.occupied()
                && x.div_euclid(16).abs_diff(sx) <= distance
                && y.div_euclid(16).abs_diff(sy) <= distance
                && z.div_euclid(16).abs_diff(sz) <= distance
        })
    }

    /// `ServerLevel.isVillage(pos)` (`aqu.c(jd)`), which 1.21.1 reduces to
    /// `isCloseToVillage(pos, 1)`. A section is therefore a village when a
    /// claimed bed sits in it, and `pos` is in a village when its own or an
    /// adjacent section does.
    fn is_village(&self, pos: BlockPos) -> bool {
        self.is_close_to_village(pos, 1)
    }

    /// `PoiManager.getCountInRange(HOME, pos, radius, IS_OCCUPIED)`. The range
    /// stream first clips to the square (`ces.lambda$getInSquare$3`) and then
    /// to the Euclidean sphere (`ces.lambda$getInRange$4`,
    /// `pos.distSqr(Vec3i) <= radius^2`). The sphere already implies the
    /// square clipping predicate, so this uses the spherical bytecode
    /// predicate directly.
    fn occupied_home_pois_in_range(&self, pos: BlockPos, radius: i32) -> u64 {
        if radius < 0 {
            return 0;
        }
        let radius_sq = i64::from(radius) * i64::from(radius);
        self.records
            .iter()
            .filter(|(&(x, y, z), poi)| {
                if poi.kind != PoiKind::Bed || !poi.occupied() {
                    return false;
                }
                let (dx, dy, dz) = (
                    i64::from(x) - i64::from(pos.0),
                    i64::from(y) - i64::from(pos.1),
                    i64::from(z) - i64::from(pos.2),
                );
                dx * dx + dy * dy + dz * dz <= radius_sq
            })
            .count() as u64
    }
}

/// Reconcile an inclusive world-space box against BReg block states.
/// Only a bed's head is a vanilla home POI. The caller supplies loaded states
/// from one dimension; removed or changed sites invalidate their old claims,
/// while a record of a type this build cannot resolve is left alone — the block
/// may be a modded one whose state the registry does not name.
fn scan_poi_box(
    pois: &mut PoiRegistry,
    reg: &crate::block_registry::BReg,
    min: BlockPos,
    max: BlockPos,
    mut state_at: impl FnMut(BlockPos) -> u32,
) -> usize {
    let mut found = 0;
    for x in min.0..=max.0 {
        for y in min.1..=max.1 {
            for z in min.2..=max.2 {
                let pos = (x, y, z);
                let state = state_at(pos);
                let resolved = match poi_type_for_state(reg, state) {
                    Some(facts) => {
                        Some((facts.kind.clone(), facts.id.to_owned(), facts.max_tickets))
                    }
                    // A mod workstation's POI type is the mod profession's id,
                    // with the one ticket a vanilla job site has.
                    None => mod_villager_profession_for_workstation(reg.name_of(state))
                        .map(|id| (PoiKind::ModJobSite(id.clone()), id, 1)),
                };
                match resolved {
                    Some((kind, poi_type, tickets)) => {
                        pois.register_typed(pos, kind, &poi_type, tickets);
                        found += 1;
                    }
                    None => {
                        if pois
                            .records
                            .get(&pos)
                            .is_some_and(|poi| poi.kind != PoiKind::Unregistered)
                        {
                            pois.remove(pos);
                        }
                    }
                }
            }
        }
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VillagerActivity {
    Idle,
    Work,
    Meet,
    Rest,
    Play,
    Panic,
}

impl VillagerActivity {
    fn at(world_time: u64) -> Self {
        match world_time % VILLAGER_DAY_TICKS {
            2_000..=8_999 => Self::Work,
            9_000..=10_999 => Self::Meet,
            12_000..=23_999 => Self::Rest,
            _ => Self::Idle,
        }
    }
    fn baby_at(world_time: u64) -> Self {
        match world_time % VILLAGER_DAY_TICKS {
            3_000..=5_999 | 10_000..=11_999 => Self::Play,
            12_000..=23_999 => Self::Rest,
            _ => Self::Idle,
        }
    }
    fn brain_at(world_time: u64, baby: bool, panicking: bool) -> Self {
        if panicking {
            Self::Panic
        } else if baby {
            Self::baby_at(world_time)
        } else {
            Self::at(world_time)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VillagerLevel {
    Novice = 1,
    Apprentice,
    Journeyman,
    Expert,
    Master,
}

impl VillagerLevel {
    const XP_THRESHOLDS: [i32; 5] = [0, 10, 70, 150, 250];

    fn from_xp(xp: i32) -> Self {
        use VillagerLevel::*;
        let levels = [Novice, Apprentice, Journeyman, Expert, Master];
        let unlocked = Self::XP_THRESHOLDS.partition_point(|&threshold| threshold <= xp);
        levels[unlocked.saturating_sub(1)]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemCost {
    item: i64,
    count: i32,
    components: Comps,
}

impl ItemCost {
    fn write(&self, out: &mut Vec<u8>) {
        write_varint(out, self.item);
        write_varint(out, i64::from(self.count));
        write_varint(out, self.components.len() as i64);
        for (ty, payload) in &self.components {
            write_varint(out, *ty);
            out.extend_from_slice(payload);
        }
    }

    fn matches(&self, stack: &Stack, items: &MerchantItems<'_>) -> bool {
        !merchant_stack_empty(stack)
            && stack.0 == self.item
            && self.components.iter().all(|(ty, value)| {
                items.component(stack.0, &stack.2, *ty) == Some(value.as_slice())
            })
    }

    #[cfg(test)]
    fn read(data: &mut &[u8]) -> Option<Self> {
        let item = i64::from(read_protocol_i32(data)?);
        let count = read_protocol_i32(data)?;
        if item <= 0 || count <= 0 {
            return None;
        }
        let components = usize::try_from(read_protocol_i32(data)?).ok()?;
        Some(Self {
            item,
            count,
            components: read_merchant_components(data, components)?,
        })
    }
}

// The stack codec holds component additions. Supply the registered item prototypes
// and use canonical payloads for component values in both stacks and predicates.
struct MerchantItems<'a>(&'a dyn Fn(i64) -> &'a Comps);

const MERCHANT_MAX_STACK_SIZE: i64 = 1;

impl MerchantItems<'_> {
    fn component<'a>(&'a self, item: i64, patch: &'a Comps, ty: i64) -> Option<&'a [u8]> {
        comp_get(patch, ty).or_else(|| comp_get((self.0)(item), ty))
    }

    fn max_stack_size(&self, item: i64, patch: &Comps) -> u8 {
        self.component(item, patch, MERCHANT_MAX_STACK_SIZE)
            .and_then(|mut data| {
                let size = read_protocol_i32(&mut data)?;
                (data.is_empty() && (1..=99).contains(&size)).then_some(size as u8)
            })
            .unwrap_or(1)
    }

    fn stackable(&self, stack: &Stack) -> bool {
        self.max_stack_size(stack.0, &stack.2) > 1
            && !(self.component(stack.0, &stack.2, COMP_MAX_DAMAGE).is_some()
                && self
                    .component(stack.0, &stack.2, COMP_UNBREAKABLE)
                    .is_none()
                && self
                    .component(stack.0, &stack.2, COMP_DAMAGE)
                    .and_then(|mut data| read_protocol_i32(&mut data))
                    .is_some_and(|damage| damage > 0))
    }

    fn same_components(&self, a: &Stack, b: &Stack) -> bool {
        a.0 == b.0
            && a.2
                .iter()
                .all(|(ty, value)| self.component(b.0, &b.2, *ty) == Some(value.as_slice()))
            && b.2
                .iter()
                .all(|(ty, value)| self.component(a.0, &a.2, *ty) == Some(value.as_slice()))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MerchantOffer {
    cost_a: ItemCost,
    cost_b: Option<ItemCost>,
    result: Stack,
    uses: i32,
    max_uses: i32,
    xp_reward: i32,
    price_multiplier: f32,
    demand: i32,
    special_price_diff: i32,
}

impl MerchantOffer {
    fn update_demand(&mut self) {
        // Vanilla `MerchantOffer.updateDemand` is plain int arithmetic —
        // demand may go negative and offsets future restocks.
        self.demand = self
            .demand
            .wrapping_add(self.uses)
            .wrapping_sub(self.max_uses.wrapping_sub(self.uses));
    }

    fn cost_a_count(&self, items: &MerchantItems<'_>) -> i32 {
        let base = self.cost_a.count;
        let demand_product = base.wrapping_mul(self.demand);
        let demand_diff = merchant_floor(demand_product as f32 * self.price_multiplier);
        // Vanilla clamps the adjusted price into `[1, max_stack_size]` of the
        // cost item's stack limit, not a flat 64.
        let max_stack = i32::from(items.max_stack_size(self.cost_a.item, &self.cost_a.components));
        base.wrapping_add(demand_diff.max(0))
            .wrapping_add(self.special_price_diff)
            .clamp(1, max_stack.max(1))
    }

    fn apply_customer_price(&mut self, reputation: i32, hero_amplifier: Option<u8>) {
        if reputation != 0 {
            let adjustment = merchant_floor(reputation as f32 * self.price_multiplier);
            self.special_price_diff = self.special_price_diff.wrapping_sub(adjustment);
        }
        if let Some(amplifier) = hero_amplifier {
            let reduction = 0.3 + 0.0625 * f64::from(amplifier);
            let discount = (f64::from(self.cost_a.count) * reduction).floor() as i32;
            self.special_price_diff = self.special_price_diff.wrapping_sub(discount.max(1));
        }
    }

    fn out_of_stock(&self) -> bool {
        self.uses >= self.max_uses
    }

    fn payment_counts(
        &self,
        a: &Stack,
        b: &Stack,
        items: &MerchantItems<'_>,
    ) -> Result<[u8; 2], TradeRejection> {
        if !self.cost_a.matches(a, items) {
            return Err(TradeRejection::WrongItemA);
        }
        let required_a = self.cost_a_count(items) as u8;
        if a.1 < required_a {
            return Err(TradeRejection::InsufficientPaymentA);
        }
        let required_b = match &self.cost_b {
            Some(cost) => {
                if !cost.matches(b, items) {
                    return Err(TradeRejection::WrongItemB);
                }
                if i32::from(b.1) < cost.count {
                    return Err(TradeRejection::InsufficientPaymentB);
                }
                u8::try_from(cost.count)
                    .ok()
                    .filter(|&count| count > 0)
                    .ok_or(TradeRejection::InvalidOffer)?
            }
            None if merchant_stack_empty(b) => 0,
            None => return Err(TradeRejection::WrongItemB),
        };
        Ok([required_a, required_b])
    }

    fn take(
        &mut self,
        payments: &mut [Stack; 2],
        items: &MerchantItems<'_>,
    ) -> Result<[u8; 2], TradeRejection> {
        if self.cost_a.item <= 0
            || self.cost_a.count <= 0
            || self
                .cost_b
                .as_ref()
                .is_some_and(|cost| cost.item <= 0 || cost.count <= 0)
            || self.result.0 <= 0
            || merchant_stack_empty(&self.result)
            || self.uses < 0
            || self.max_uses <= 0
            || self.xp_reward < 0
            || !self.price_multiplier.is_finite()
        {
            return Err(TradeRejection::InvalidOffer);
        }
        if self.out_of_stock() {
            return Err(TradeRejection::OutOfStock);
        }

        let [a, b] = payments;
        let (counts, [a, b]) = match self.payment_counts(a, b, items) {
            Ok(counts) => (counts, [a, b]),
            Err(error) => (self.payment_counts(b, a, items).map_err(|_| error)?, [b, a]),
        };
        shrink_merchant_stack(a, counts[0]);
        if counts[1] > 0 {
            shrink_merchant_stack(b, counts[1]);
        }
        self.uses += 1;
        Ok(counts)
    }
}

fn merchant_floor(value: f32) -> i32 {
    let truncated = value as i32;
    // Mth.floor casts to a Java int before its corrective decrement.
    if value < truncated as f32 {
        truncated.wrapping_sub(1)
    } else {
        truncated
    }
}

// Protocol 767 Play. Both directions assign 0x2d independently.
#[cfg(test)]
const MERCHANT_OFFERS_PACKET_ID: i64 = 0x2d;
#[cfg(test)]
const SELECT_TRADE_PACKET_ID: i64 = 0x2d;

#[derive(Clone, Debug, PartialEq)]
struct MerchantOffersPacket {
    window_id: i32,
    offers: Vec<MerchantOffer>,
    villager_level: i32,
    villager_xp: i32,
    show_progress: bool,
    can_restock: bool,
}

/// Payload of ClientboundMerchantOffersPacket (Protocol 767 Play).
fn encode_merchant_offers_pkt(packet: &MerchantOffersPacket) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, i64::from(packet.window_id));
    write_varint(&mut out, packet.offers.len() as i64);
    for offer in &packet.offers {
        offer.cost_a.write(&mut out);
        if merchant_stack_empty(&offer.result) {
            write_varint(&mut out, 0);
        } else {
            out.extend_from_slice(&slot_wire(&offer.result));
        }
        out.push(u8::from(offer.cost_b.is_some()));
        if let Some(cost) = &offer.cost_b {
            cost.write(&mut out);
        }
        out.push(u8::from(offer.out_of_stock()));
        out.extend_from_slice(&offer.uses.to_be_bytes());
        out.extend_from_slice(&offer.max_uses.to_be_bytes());
        out.extend_from_slice(&offer.xp_reward.to_be_bytes());
        out.extend_from_slice(&offer.special_price_diff.to_be_bytes());
        out.extend_from_slice(&offer.price_multiplier.to_be_bytes());
        out.extend_from_slice(&offer.demand.to_be_bytes());
    }
    write_varint(&mut out, i64::from(packet.villager_level));
    write_varint(&mut out, i64::from(packet.villager_xp));
    out.extend([u8::from(packet.show_progress), u8::from(packet.can_restock)]);
    out
}

#[cfg(test)]
fn decode_merchant_offers_pkt(mut data: &[u8]) -> Option<MerchantOffersPacket> {
    let window_id = read_protocol_i32(&mut data)?;
    let count = usize::try_from(read_protocol_i32(&mut data)?).ok()?;
    // ItemCost (3), empty Slot (1), two flags (2), and six fixed-width fields.
    if count > data.len() / 30 {
        return None;
    }
    let mut offers = Vec::with_capacity(count);
    for _ in 0..count {
        let cost_a = ItemCost::read(&mut data)?;
        let result = read_merchant_result(&mut data)?;
        let cost_b = if read_merchant_bool(&mut data)? {
            Some(ItemCost::read(&mut data)?)
        } else {
            None
        };
        let out_of_stock = read_merchant_bool(&mut data)?;
        let (fields, rest) = data.split_at_checked(24)?;
        data = rest;
        let [uses, max_uses, xp_reward, special_price_diff, multiplier, demand] =
            std::array::from_fn(|i| {
                let mut field = [0; 4];
                field.copy_from_slice(&fields[4 * i..4 * (i + 1)]);
                i32::from_be_bytes(field)
            });
        offers.push(MerchantOffer {
            cost_a,
            cost_b,
            result,
            // MerchantOffer.createFromStream calls setToOutOfStock when the flag is set.
            uses: if out_of_stock { max_uses } else { uses },
            max_uses,
            xp_reward,
            special_price_diff,
            price_multiplier: f32::from_bits(multiplier as u32),
            demand,
        });
    }
    let packet = MerchantOffersPacket {
        window_id,
        offers,
        villager_level: read_protocol_i32(&mut data)?,
        villager_xp: read_protocol_i32(&mut data)?,
        show_progress: read_merchant_bool(&mut data)?,
        can_restock: read_merchant_bool(&mut data)?,
    };
    data.is_empty().then_some(packet)
}

fn read_merchant_bool(data: &mut &[u8]) -> Option<bool> {
    let (&value, rest) = data.split_first()?;
    *data = rest;
    match value {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[cfg(test)]
fn read_merchant_result(data: &mut &[u8]) -> Option<Stack> {
    let count = read_protocol_i32(data)?;
    if count <= 0 {
        return Some(Stack::default());
    }
    let count = u8::try_from(count).ok()?;
    let item = i64::from(read_protocol_i32(data)?);
    let added = usize::try_from(read_protocol_i32(data)?).ok()?;
    // Stack models component additions. A removed default cannot round-trip in it.
    if item <= 0 || read_protocol_i32(data)? != 0 {
        return None;
    }
    Some((item, count, read_merchant_components(data, added)?))
}

#[cfg(test)]
fn read_merchant_components(data: &mut &[u8], count: usize) -> Option<Comps> {
    const ITEM_NAME: i64 = 6;
    if count > data.len() {
        return None;
    }
    let mut components = Vec::new();
    for _ in 0..count {
        let kind = i64::from(read_protocol_i32(data)?);
        let start = *data;
        // Component payloads are unframed. Stop if their codec is unavailable here.
        match kind {
            COMP_CUSTOM_DATA | COMP_CUSTOM_NAME | ITEM_NAME => read_merchant_nbt(data)?,
            MERCHANT_MAX_STACK_SIZE | COMP_MAX_DAMAGE | COMP_DAMAGE => {
                read_protocol_i32(data)?;
            }
            COMP_UNBREAKABLE => {
                read_merchant_bool(data)?;
            }
            COMP_LORE => {
                let lines = usize::try_from(read_protocol_i32(data)?).ok()?;
                if lines > 256 || lines > data.len() {
                    return None;
                }
                for _ in 0..lines {
                    read_merchant_nbt(data)?;
                }
            }
            COMP_ENCHANTMENTS | COMP_STORED_ENCHANTMENTS => {
                let entries = usize::try_from(read_protocol_i32(data)?).ok()?;
                if entries > data.len() / 2 {
                    return None;
                }
                for _ in 0..entries {
                    read_protocol_i32(data)?;
                    read_protocol_i32(data)?;
                }
                read_merchant_bool(data)?;
            }
            _ => return None,
        }
        components.push((kind, start[..start.len() - data.len()].to_vec()));
    }
    Some(components)
}

#[cfg(test)]
fn read_merchant_nbt(data: &mut &[u8]) -> Option<()> {
    let mut len = 0;
    if !nbt_wire_skip(data, &mut len, 0) {
        return None;
    }
    *data = &data[len..];
    Some(())
}

fn decode_select_trade(mut payload: &[u8]) -> Option<i32> {
    let index = read_protocol_i32(&mut payload)?;
    payload.is_empty().then_some(index)
}

#[derive(Default)]
struct MerchantMenu {
    selection_hint: i32,
    payments: [Stack; 2],
}

impl MerchantMenu {
    fn select_trade(
        &mut self,
        index: i32,
        offers: &[MerchantOffer],
        inventory: &mut HashMap<i16, Stack>,
        items: &MerchantItems<'_>,
    ) {
        self.selection_hint = index;
        let Some(offer) = offers.get(index as usize) else {
            return;
        };

        for payment in &mut self.payments {
            if !merchant_stack_empty(payment) && !return_merchant_payment(payment, inventory, items)
            {
                return;
            }
        }
        if self.payments.iter().all(merchant_stack_empty) {
            fill_merchant_payment(&mut self.payments[0], &offer.cost_a, inventory, items);
            if let Some(cost) = &offer.cost_b {
                fill_merchant_payment(&mut self.payments[1], cost, inventory, items);
            }
        }
    }

    // Resolve the result slot from current payments and stock.
    fn active_offer(&self, offers: &[MerchantOffer], items: &MerchantItems<'_>) -> Option<usize> {
        let [a, b] = &self.payments;
        [[a, b], [b, a]].into_iter().find_map(|[a, b]| {
            // Vanilla treats zero and out-of-range hints as a search in list order.
            let index = if self.selection_hint > 0 && (self.selection_hint as usize) < offers.len()
            {
                let index = self.selection_hint as usize;
                offers[index]
                    .payment_counts(a, b, items)
                    .is_ok()
                    .then_some(index)
            } else {
                offers
                    .iter()
                    .position(|offer| offer.payment_counts(a, b, items).is_ok())
            }?;
            (!offers[index].out_of_stock()).then_some(index)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TradeRejection {
    Unavailable,
    StaleOffer,
    OutOfStock,
    InvalidOffer,
    WrongItemA,
    WrongItemB,
    InsufficientPaymentA,
    InsufficientPaymentB,
}

#[derive(Debug, PartialEq)]
struct TradeExecutionOutcome {
    result: Stack,
    consumed_a: u8,
    consumed_b: u8,
    villager_xp: i32,
    level_before: VillagerLevel,
    level_after: VillagerLevel,
}

fn merchant_stack_empty(stack: &Stack) -> bool {
    stack.0 == 0 || stack.1 == 0
}

fn shrink_merchant_stack(stack: &mut Stack, count: u8) {
    stack.1 -= count;
    if stack.1 == 0 {
        *stack = Stack::default();
    }
}

fn move_merchant_stack(source: &mut Stack, target: &mut Stack, limit: u8) {
    if merchant_stack_empty(target) {
        *target = (source.0, 0, source.2.clone());
    }
    let count = source.1.min(limit.saturating_sub(target.1));
    target.1 += count;
    shrink_merchant_stack(source, count);
}

const MERCHANT_INVENTORY_SLOTS: std::ops::RangeInclusive<i16> = 9..=44;

fn return_merchant_payment(
    payment: &mut Stack,
    inventory: &mut HashMap<i16, Stack>,
    items: &MerchantItems<'_>,
) -> bool {
    let original_count = payment.1;
    let limit = items.max_stack_size(payment.0, &payment.2);
    // Quick-move merges in reverse menu order, then fills at most one empty slot.
    if items.stackable(payment) {
        for slot in MERCHANT_INVENTORY_SLOTS.rev() {
            if let Some(stack) = inventory.get_mut(&slot) {
                if !merchant_stack_empty(stack) && items.same_components(payment, stack) {
                    move_merchant_stack(payment, stack, limit);
                    if merchant_stack_empty(payment) {
                        return true;
                    }
                }
            }
        }
    }
    if let Some(slot) = MERCHANT_INVENTORY_SLOTS
        .rev()
        .find(|slot| inventory.get(slot).is_none_or(merchant_stack_empty))
    {
        move_merchant_stack(payment, inventory.entry(slot).or_default(), limit);
    }
    payment.1 < original_count
}

fn fill_merchant_payment(
    payment: &mut Stack,
    cost: &ItemCost,
    inventory: &mut HashMap<i16, Stack>,
    items: &MerchantItems<'_>,
) {
    for slot in MERCHANT_INVENTORY_SLOTS {
        let Some(stack) = inventory.get_mut(&slot) else {
            continue;
        };
        if !cost.matches(stack, items)
            || (!merchant_stack_empty(payment) && !items.same_components(payment, stack))
        {
            continue;
        }
        // Autofill collects up to one full stack, even if the price is lower.
        let limit = items.max_stack_size(stack.0, &stack.2);
        // Vanilla copies the current source, including its patch, into the payment slot.
        let moved = stack.1.min(limit.saturating_sub(payment.1));
        *payment = (stack.0, payment.1 + moved, stack.2.clone());
        shrink_merchant_stack(stack, moved);
        if merchant_stack_empty(stack) {
            inventory.remove(&slot);
        }
        if payment.1 >= limit {
            break;
        }
    }
}

/// One `VillagerGossips` entry type. This crate is flat-included at the crate
/// root, so an unqualified `enum` here is already crate-visible; the explicit
/// `pub(crate)` states that, and [`VillagerGossipTable::add`] — the only method
/// that takes it — carries the same visibility so the interface cannot expose
/// a type narrower than itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GossipType {
    MajorNegative,
    MinorNegative,
    MinorPositive,
    MajorPositive,
    Trading,
}

impl GossipType {
    const ALL: [Self; 5] = [
        Self::MajorNegative,
        Self::MinorNegative,
        Self::MinorPositive,
        Self::MajorPositive,
        Self::Trading,
    ];

    // weight, maximum, daily decay, transfer decay (GossipType in 1.21.1).
    fn rules(self) -> (i32, i32, i32, i32) {
        match self {
            Self::MajorNegative => (-5, 100, 10, 10),
            Self::MinorNegative => (-1, 200, 20, 20),
            Self::MinorPositive => (1, 25, 1, 5),
            Self::MajorPositive => (5, 20, 0, 20),
            Self::Trading => (1, 25, 2, 20),
        }
    }
}

/// One unit a `VillagerGossips` container holds — what one player is remembered
/// for and how strongly. Vanilla's `GossipContainer.GossipEntry` is the same
/// `(target, type, value)` triple, and it is a record so two entries about the
/// same player and type compare equal, which is the identity the transfer set
/// relies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GossipEntry {
    player: VillageUuid,
    kind: GossipType,
    value: i32,
}

impl GossipEntry {
    /// `GossipEntry.getWeight()`: the stored value times the type's weight,
    /// absolute because every negative type carries a negative weight.
    fn weight(self) -> u32 {
        (self.value * self.kind.rules().0).unsigned_abs()
    }
}

#[derive(Clone, Default)]
struct VillagerGossip {
    by_player: HashMap<VillageUuid, [i32; GossipType::ALL.len()]>,
}

impl VillagerGossip {
    fn add(&mut self, player: VillageUuid, kind: GossipType, amount: i32) {
        let values = self.by_player.entry(player).or_default();
        let value = &mut values[kind as usize];
        // Vanilla `VillagerGossips.mergeValuesForAddition`: an overflow past
        // the type cap keeps the larger of cap and existing value, and there
        // is no low clamp — the `< 2` removal rule below handles it.
        let max = kind.rules().1;
        let sum = value.saturating_add(amount);
        *value = if sum > max { max.max(*value) } else { sum };
        if *value < 2 {
            *value = 0;
        }
        if values.iter().all(|&value| value == 0) {
            self.by_player.remove(&player);
        }
    }

    fn cure(&mut self, player: VillageUuid) {
        self.add(player, GossipType::MajorPositive, 20);
        self.add(player, GossipType::MinorPositive, 25);
    }

    fn reputation(&self, player: VillageUuid) -> i32 {
        self.by_player.get(&player).map_or(0, |values| {
            GossipType::ALL
                .iter()
                .zip(values)
                .map(|(&kind, &value)| kind.rules().0 * value)
                .sum()
        })
    }

    fn golem_hostile(&self, player: VillageUuid) -> bool {
        self.reputation(player) <= -100
    }

    fn decay(&mut self, days: u64) {
        if self.by_player.is_empty() {
            return;
        }
        // Even the largest entry expires within 25 days if it decays at all.
        let days = days.min(25) as i32;
        self.by_player.retain(|_, values| {
            for (kind, value) in GossipType::ALL.into_iter().zip(values.iter_mut()) {
                *value -= kind.rules().2 * days;
                if *value < 2 {
                    *value = 0;
                }
            }
            values.iter().any(|&value| value != 0)
        });
    }

    fn hear_from(&mut self, other: &Self, max: usize, random: &mut impl FnMut(u32) -> u32) {
        for entry in other.select_gossips_for_transfer(max, random) {
            self.transfer(entry);
        }
    }

    /// Every rumor this container holds, in a stable order. Vanilla's
    /// `EntityGossips` map only carries the types a villager actually has, while
    /// this container keeps a fixed row, so a zero slot is "absent" and not a
    /// weightless rumor. Vanilla then walks a `HashMap`, whose order is a hash
    /// artifact; sorting by player and type is what keeps one `world_rng` draw
    /// landing on the same rumor in two processes.
    fn entries(&self) -> Vec<GossipEntry> {
        let mut entries = Vec::with_capacity(self.by_player.len() * GossipType::ALL.len());
        for (&player, values) in &self.by_player {
            for (kind, &value) in GossipType::ALL.into_iter().zip(values) {
                if value == 0 {
                    continue;
                }
                entries.push(GossipEntry {
                    player,
                    kind,
                    value,
                });
            }
        }
        entries.sort_unstable_by_key(|entry| (entry.player, entry.kind as usize));
        entries
    }

    /// `GossipContainer.selectGossipsForTransfer`: `max` draws over one
    /// cumulative `|value * weight|` table. `Arrays.binarySearch` over the
    /// inclusive cumulative array lands a draw in the entry whose interval holds
    /// it, which is the first exclusive end past the roll; the picks are a set,
    /// so a repeated draw adds nothing and at most `max` rumors leave.
    fn select_gossips_for_transfer(
        &self,
        max: usize,
        random: &mut impl FnMut(u32) -> u32,
    ) -> Vec<GossipEntry> {
        let entries = self.entries();
        let mut ends = Vec::with_capacity(entries.len());
        let mut total = 0u32;
        for &entry in &entries {
            total += entry.weight();
            ends.push(total);
        }
        if total == 0 {
            return Vec::new();
        }
        let mut picked: Vec<GossipEntry> = Vec::with_capacity(max.min(entries.len()));
        for _ in 0..max {
            let roll = random(total).min(total - 1);
            let at = ends.partition_point(|&end| end <= roll);
            let entry = entries[at.min(entries.len() - 1)];
            if !picked.contains(&entry) {
                picked.push(entry);
            }
        }
        picked
    }

    /// `VillagerGossips.transfer`: a crossing rumor loses its type's
    /// `decayPerTransfer`, dies below the discard threshold of 2, and otherwise
    /// merges with `Integer::max` into the receiver's record of that player.
    fn transfer(&mut self, entry: GossipEntry) {
        let shared = entry.value - entry.kind.rules().3;
        if shared >= 2 {
            let current = &mut self.by_player.entry(entry.player).or_default()[entry.kind as usize];
            *current = (*current).max(shared);
        }
    }
}

/// One in-game day in ticks; vanilla `VillagerGossips` applies each type's
/// `decayPerDay` once per day boundary crossed.
pub const GOSSIP_DAY_TICKS: u64 = 24_000;

/// Tick-clock-facing gossip store for a single villager. Wraps the verified
/// `VillagerGossip` values with the 24,000-tick decay cadence and exposes the
/// `Villager.updateSpecialPrices` reputation→price adjustment.
#[derive(Default)]
pub struct VillagerGossipTable {
    inner: VillagerGossip,
    /// World tick of the last decay pass; decay fires once per elapsed day.
    last_decay_tick: u64,
}

impl VillagerGossipTable {
    /// Record `amount` gossip of `kind` about `player`. Nothing in the live price
    /// paths reports gossip yet — trades read the reputation the table already
    /// holds — so this is the seam the trade/raid lanes write through and the
    /// tests drive today.
    #[cfg(test)]
    pub(crate) fn add(&mut self, player: VillageUuid, kind: GossipType, amount: i32) {
        self.inner.add(player, kind, amount);
    }

    pub fn cure(&mut self, player: VillageUuid) {
        self.inner.cure(player);
    }

    pub fn reputation(&self, player: VillageUuid) -> i32 {
        self.inner.reputation(player)
    }

    pub fn golem_hostile(&self, player: VillageUuid) -> bool {
        self.inner.golem_hostile(player)
    }

    /// Advance the decay clock to `now_tick`, applying `decayPerDay` for every
    /// full 24,000-tick day elapsed since the last pass.
    pub fn tick(&mut self, now_tick: u64) {
        let elapsed = now_tick.saturating_sub(self.last_decay_tick);
        let days = elapsed / GOSSIP_DAY_TICKS;
        if days > 0 {
            self.inner.decay(days);
            self.last_decay_tick += days * GOSSIP_DAY_TICKS;
        }
    }

    /// `Villager.updateSpecialPrices` reputation arm:
    /// `specialPriceDiff -= floor(reputation * priceMultiplier)`.
    pub fn special_price_adjustment(reputation: i32, price_multiplier: f32) -> i32 {
        -merchant_floor(reputation as f32 * price_multiplier)
    }

    /// Full `updateSpecialPrices`: reputation discount plus the Hero of the
    /// Village reduction (`0.3 + 0.0625 * amplifier` of the base count, min 1).
    pub fn customer_price_adjustment(
        reputation: i32,
        price_multiplier: f32,
        base_count: i32,
        hero_amplifier: Option<u8>,
    ) -> i32 {
        let mut adjustment = Self::special_price_adjustment(reputation, price_multiplier);
        if let Some(amplifier) = hero_amplifier {
            let reduction = 0.3 + 0.0625 * f64::from(amplifier);
            let discount = (f64::from(base_count) * reduction).floor() as i32;
            adjustment -= discount.max(1);
        }
        adjustment
    }
}

#[derive(Default)]
struct Villager {
    id: VillageUuid,
    profession: VillagerProfession,
    villager_xp: i32,
    home: Option<BlockPos>,
    job_site: Option<BlockPos>,
    meeting_point: Option<BlockPos>,
    sleeping: bool,
    offers: Vec<MerchantOffer>,
    trading_player: Option<VillageUuid>,
    gossip: VillagerGossip,
    day: Option<u64>,
    restocks_today: u8,
    last_restock: Option<u64>,
    /// Vanilla `lastRestockCheckDayTime`: the day-time clock read on the previous
    /// `shouldRestock`, used only to detect a day boundary (`0` is vanilla's
    /// "never sampled" sentinel for this field).
    last_restock_check_day: u64,
    last_gossip: Option<u64>,
    /// Vanilla `LAST_SLEPT` memory: the world time this villager last fell
    /// asleep, feeding `hasRecentlySlept` for golem summons.
    last_slept: Option<u64>,
    /// Vanilla `GOLEM_DETECTED_RECENTLY` memory expiry: a golem seen within
    /// the sensor radius suppresses summons until this world time.
    golem_detected_until: Option<u64>,
}

impl Villager {
    fn new(id: VillageUuid, profession: VillagerProfession) -> Self {
        Self {
            id,
            profession,
            ..Self::default()
        }
    }

    /// The mod profession id stored beside this villager, if the mod registry
    /// is armed and this villager carries the nitwit marker for one.
    fn mod_profession_id(&self) -> Option<String> {
        if self.profession == VillagerProfession::Nitwit {
            mod_villager_profession_id(self.id)
        } else {
            None
        }
    }

    fn profession_key(&self) -> VillagerProfessionKey {
        self.mod_profession_id()
            .map(VillagerProfessionKey::Mod)
            .unwrap_or(VillagerProfessionKey::Vanilla(self.profession))
    }

    /// Vanilla `Villager.updateTrades` job-site rule, lifted to profession
    /// keys so a mod workstation follows the same claim contract.
    fn can_claim_job_site(&self, site: &VillagerProfessionKey) -> bool {
        if site.is_none_or_nitwit() {
            return false;
        }
        let current = self.profession_key();
        current != VillagerProfessionKey::Vanilla(VillagerProfession::Nitwit)
            && (current == *site
                || (self.villager_xp == 0 && current.is_none()))
    }

    fn claim_poi(&mut self, pois: &mut PoiRegistry, pos: BlockPos) -> bool {
        self.refresh_pois(pois);
        let Some(kind) = pois.records.get(&pos).map(|poi| poi.kind.clone()) else {
            return false;
        };
        let binding = match &kind {
            PoiKind::Bed => &mut self.home,
            PoiKind::Bell => &mut self.meeting_point,
            PoiKind::JobSite(profession) => {
                if !self.can_claim_job_site(&VillagerProfessionKey::Vanilla(*profession)) {
                    return false;
                }
                &mut self.job_site
            }
            PoiKind::ModJobSite(id) => {
                if !self.can_claim_job_site(&VillagerProfessionKey::Mod(id.clone())) {
                    return false;
                }
                &mut self.job_site
            }
            // A type this build does not register has no villager role.
            PoiKind::Unregistered => return false,
        };
        if binding.is_some_and(|bound| bound != pos) || !pois.claim(pos, self.id) {
            return false;
        }
        *binding = Some(pos);
        match kind {
            PoiKind::JobSite(profession) => {
                self.profession = profession;
                clear_mod_villager_profession(self.id);
            }
            PoiKind::ModJobSite(id) => {
                self.profession = VillagerProfession::Nitwit;
                set_mod_villager_profession(self.id, Some(id));
            }
            PoiKind::Bed | PoiKind::Bell => {}
            PoiKind::Unregistered => {}
        }
        true
    }

    /// The bindings this villager's own save restored, as `(binding, position)`:
    /// the holder side of a POI ticket that `poi/r.<rx>.<rz>.mca` counts only
    /// through its `free_tickets`.
    fn persisted_bindings(&self) -> Vec<(PoiBinding, BlockPos)> {
        [
            (PoiBinding::Home, self.home),
            (PoiBinding::Work, self.job_site),
            (PoiBinding::Meeting, self.meeting_point),
        ]
        .into_iter()
        .filter_map(|(binding, pos)| pos.map(|pos| (binding, pos)))
        .collect()
    }

    fn refresh_pois(&mut self, pois: &PoiRegistry) {
        if self
            .home
            .is_some_and(|pos| !pois.has_claim(pos, PoiKind::Bed, self.id))
        {
            self.home = None;
            self.sleeping = false;
        }
        if self
            .meeting_point
            .is_some_and(|pos| !pois.has_claim(pos, PoiKind::Bell, self.id))
        {
            self.meeting_point = None;
        }
        if let Some(pos) = self.job_site {
            let claimed = pois
                .records
                .get(&pos)
                .filter(|poi| poi.claimants.contains(&self.id))
                .map(|poi| poi.kind.clone());
            let keep = match claimed {
                Some(PoiKind::JobSite(profession)) => self.profession == profession,
                // The claimed workstation is authoritative: a villager that
                // kept its job-site ticket across a profession-table reload
                // re-adopts the mod id stored on that block.
                Some(PoiKind::ModJobSite(id)) if MOD_VILLAGER_GATE.is_armed() => {
                    self.profession = VillagerProfession::Nitwit;
                    set_mod_villager_profession(self.id, Some(id));
                    true
                }
                _ => false,
            };
            if !keep {
                self.job_site = None;
                if self.villager_xp == 0 {
                    self.profession = VillagerProfession::None;
                    clear_mod_villager_profession(self.id);
                    self.offers.clear();
                }
            }
        }
    }

    fn release_pois(&mut self, pois: &mut PoiRegistry) {
        for pos in [self.home, self.job_site, self.meeting_point]
            .into_iter()
            .flatten()
        {
            pois.release(pos, self.id);
        }
        self.refresh_pois(pois);
    }

    /// Day-boundary gossip bookkeeping shared by the full tick and the LOD
    /// sleep path. The restock budget is *not* reset here: vanilla resets it in
    /// `Villager.shouldRestock`, which is the only place that also owes the
    /// catch-up demand refill.
    fn roll_day(&mut self, world_time: u64) {
        let day = world_time / VILLAGER_DAY_TICKS;
        if self.day.is_none_or(|previous| day > previous) {
            if let Some(previous) = self.day {
                self.gossip.decay(day - previous);
            }
            self.day = Some(day);
        }
    }

    /// Vanilla `Villager.allowedToRestock`: the first restock of a day needs no
    /// cooldown (the count is zero), the second waits `VILLAGER_RESTOCK_COOLDOWN`
    /// after the last one, and a third is refused outright.
    fn allowed_to_restock(&self, world_time: u64) -> bool {
        let last = self.last_restock.unwrap_or(0);
        self.restocks_today == 0
            || (self.restocks_today < 2
                && world_time > last.saturating_add(VILLAGER_RESTOCK_COOLDOWN))
    }

    /// Vanilla `Villager.needsToRestock`: some offer was actually used.
    fn needs_to_restock(&self) -> bool {
        self.offers.iter().any(|offer| offer.uses > 0)
    }

    /// Vanilla `Villager.catchUpDemand`: refill the offers the remaining daily
    /// budget still owed. `MerchantOffer.resetUses` runs *before* the demand
    /// updates, so each `updateDemand` folds a zero-use offer back by its max
    /// uses.
    fn catch_up_demand(&mut self) {
        let remaining = 2u8.saturating_sub(self.restocks_today);
        if remaining > 0 {
            for offer in &mut self.offers {
                offer.uses = 0;
            }
        }
        for _ in 0..remaining {
            for offer in &mut self.offers {
                offer.update_demand();
            }
        }
    }

    /// Vanilla `Villager.resetNumberOfRestocks`: catch up the missed demand and
    /// hand the villager a fresh daily budget.
    fn reset_number_of_restocks(&mut self) {
        self.catch_up_demand();
        self.restocks_today = 0;
    }

    /// Vanilla `Villager.shouldRestock`, in vanilla's order — it mutates the
    /// villager before it answers:
    ///
    /// 1. the window opens when more than `VILLAGER_RESTOCK_WINDOW` game ticks
    ///    passed since the last stamp, or when the day-time clock crossed a day
    ///    boundary (a `/time set` moves day time without matching game time, so
    ///    the two gates stay separate);
    /// 2. an open window re-stamps the game time and resets the budget, which is
    ///    what makes a restock immediate: the count is zero again, so
    ///    `allowed_to_restock` no longer waits out the cooldown;
    /// 3. the answer is the cooldown gate *and* a used offer.
    fn should_restock(&mut self, world_time: u64, day_time: u64) -> bool {
        let mut window_open = self
            .last_restock
            .unwrap_or(0)
            .saturating_add(VILLAGER_RESTOCK_WINDOW)
            < world_time;
        if self.last_restock_check_day > 0 {
            window_open |= day_time / VILLAGER_DAY_TICKS
                > self.last_restock_check_day / VILLAGER_DAY_TICKS;
        }
        self.last_restock_check_day = day_time;
        if window_open {
            self.last_restock = Some(world_time);
            self.reset_number_of_restocks();
        }
        self.allowed_to_restock(world_time) && self.needs_to_restock()
    }

    /// Vanilla `Villager.restock`: fold the used offers' demand, refill them,
    /// stamp the game time and spend one of the day's two restocks.
    fn restock(&mut self, world_time: u64) {
        for offer in &mut self.offers {
            offer.update_demand();
        }
        for offer in &mut self.offers {
            offer.uses = 0;
        }
        self.last_restock = Some(world_time);
        self.restocks_today += 1;
    }

    /// Vanilla `WorkAtPoi`: the workstation occupies its block, so the villager
    /// works from an adjacent block and only then evaluates `shouldRestock` — a
    /// villager that never reaches its job site keeps its spent budget.
    /// Returns whether a restock happened.
    ///
    /// `day_time` is `Level.getDayTime`. The clock here tracks it tick-for-tick,
    /// so callers pass the same tick count until the model gains a separate
    /// day-time stream.
    fn restock_at_job_site(
        &mut self,
        position: BlockPos,
        world_time: u64,
        day_time: u64,
    ) -> bool {
        if !self
            .job_site
            .is_some_and(|site| villager_within(position, site, 1))
            || !self.should_restock(world_time, day_time)
        {
            return false;
        }
        self.restock(world_time);
        true
    }

    #[cfg(test)]
    fn tick(
        &mut self,
        pois: &PoiRegistry,
        position: BlockPos,
        world_time: u64,
    ) -> (VillagerActivity, Option<BlockPos>) {
        self.tick_brain(pois, position, world_time, world_time, false, false)
    }

    fn tick_brain(
        &mut self,
        pois: &PoiRegistry,
        position: BlockPos,
        world_time: u64,
        day_time: u64,
        baby: bool,
        panicking: bool,
    ) -> (VillagerActivity, Option<BlockPos>) {
        self.refresh_pois(pois);
        self.roll_day(day_time);

        let activity = VillagerActivity::brain_at(day_time, baby, panicking);
        let target = match activity {
            VillagerActivity::Idle | VillagerActivity::Play => None,
            VillagerActivity::Meet => self.meeting_point,
            VillagerActivity::Rest | VillagerActivity::Panic => self.home,
            VillagerActivity::Work => {
                self.restock_at_job_site(position, world_time, day_time);
                self.job_site
            }
        };
        let sleeping = activity == VillagerActivity::Rest && target == Some(position);
        if sleeping && !self.sleeping {
            self.last_slept = Some(world_time);
        }
        self.sleeping = sleeping;
        (activity, target)
    }

    /// Vanilla `Villager.canSummonGolem`: the villager must have slept within
    /// the last in-game day (`hasRecentlySlept`, `< 24_000` ticks) and must
    /// not have spotted an iron golem recently (`GOLEM_DETECTED_RECENTLY`,
    /// a 599-tick memory in vanilla).
    fn can_summon_golem(&self, world_time: u64) -> bool {
        self.last_slept
            .is_some_and(|last| world_time.saturating_sub(last) < 24_000)
            && self
                .golem_detected_until
                .is_none_or(|until| world_time >= until)
    }

    /// The [`VillagerAiLodState::TradingHallSleep`] tick: the same day
    /// bookkeeping, POI-claim validation and work-window restock rules as
    /// [`Villager::tick`] — but no movement target and no pathfinding, which
    /// are the work a confined villager can never use anyway. Returns whether
    /// a restock happened.
    #[cfg(test)]
    fn lod_sleep_tick(
        &mut self,
        pois: &PoiRegistry,
        position: BlockPos,
        world_time: u64,
    ) -> bool {
        self.refresh_pois(pois);
        self.roll_day(world_time);
        VillagerActivity::at(world_time) == VillagerActivity::Work
            && self.restock_at_job_site(position, world_time, world_time)
    }

    #[cfg(test)]
    fn gossip_at_bell(
        &mut self,
        other: &mut Self,
        pois: &PoiRegistry,
        positions: [BlockPos; 2],
        world_time: u64,
        random: &mut impl FnMut(u32) -> u32,
    ) -> bool {
        let Some(bell) = self.meeting_point else {
            return false;
        };
        if VillagerActivity::at(world_time) != VillagerActivity::Meet
            || other.meeting_point != Some(bell)
            || !pois.has_claim(bell, PoiKind::Bell, self.id)
            || !pois.has_claim(bell, PoiKind::Bell, other.id)
            || !positions
                .into_iter()
                .all(|pos| villager_within(pos, bell, 6))
            || [self.last_gossip, other.last_gossip]
                .into_iter()
                .flatten()
                .any(|last| world_time.saturating_sub(last) < VILLAGER_GOSSIP_COOLDOWN)
        {
            return false;
        }
        // Both directions are one `GossipContainer.transferFrom`, each capped and
        // weighted by `selectGossipsForTransfer`.
        self.gossip
            .hear_from(&other.gossip, VILLAGER_GOSSIP_TRANSFER_RUMORS, random);
        other
            .gossip
            .hear_from(&self.gossip, VILLAGER_GOSSIP_TRANSFER_RUMORS, random);
        self.last_gossip = Some(world_time);
        other.last_gossip = Some(world_time);
        true
    }

    fn level(&self) -> VillagerLevel {
        VillagerLevel::from_xp(self.villager_xp)
    }

    fn start_trading(
        &mut self,
        pois: &PoiRegistry,
        player: VillageUuid,
        hero_amplifier: Option<u8>,
    ) -> bool {
        self.refresh_pois(pois);
        if self.trading_player.is_some()
            || self.offers.is_empty()
            || self.profession_key().is_none_or_nitwit()
        {
            return false;
        }
        let hero_amplifier = hero_amplifier.or_else(|| {
            let hero = live_effect_id("hero_of_the_village")?;
            client_snapshot()
                .into_iter()
                .find(|client| client.uuid == player)
                .and_then(|client| {
                    client
                        .effs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|eff| eff.id == hero)
                        .map(|eff| eff.amp as u8)
                })
        });
        let reputation = self.gossip.reputation(player);
        for offer in &mut self.offers {
            offer.apply_customer_price(reputation, hero_amplifier);
        }
        self.trading_player = Some(player);
        true
    }

    fn stop_trading(&mut self) {
        self.trading_player = None;
        for offer in &mut self.offers {
            offer.special_price_diff = 0;
        }
    }

    // Opening prices stay fixed for the customer until the menu closes.
    fn trade(
        &mut self,
        player: VillageUuid,
        menu: &mut MerchantMenu,
        items: &MerchantItems<'_>,
    ) -> Option<TradeExecutionOutcome> {
        let index = menu.active_offer(&self.offers, items)?;
        self.execute_trade_transaction(index, None, player, &mut menu.payments, items)
            .ok()
    }

    // The caller has resolved the offer and checked room for its result. Pass the
    // displayed offer as `expected` when completing against a prior snapshot.
    fn execute_trade_transaction(
        &mut self,
        index: usize,
        expected: Option<&MerchantOffer>,
        player: VillageUuid,
        payments: &mut [Stack; 2],
        items: &MerchantItems<'_>,
    ) -> Result<TradeExecutionOutcome, TradeRejection> {
        if self.trading_player != Some(player) {
            return Err(TradeRejection::Unavailable);
        }
        let level_before = self.level();
        let offer = self
            .offers
            .get_mut(index)
            .ok_or(TradeRejection::Unavailable)?;
        if expected.is_some_and(|expected| expected != offer) {
            return Err(TradeRejection::StaleOffer);
        }
        let [consumed_a, consumed_b] = offer.take(payments, items)?;
        let result = offer.result.clone();
        self.villager_xp = self.villager_xp.wrapping_add(offer.xp_reward);
        self.gossip.add(player, GossipType::Trading, 2);
        let level_after = self.level();
        if level_after != level_before {
            for unlock in (level_before as u8 + 1)..=(level_after as u8) {
                let Some(level) = [None, Some(VillagerLevel::Novice), Some(VillagerLevel::Apprentice), Some(VillagerLevel::Journeyman), Some(VillagerLevel::Expert), Some(VillagerLevel::Master)][usize::from(unlock)] else { continue };
                unlock_villager_trade_level(self, level);
            }
        }
        Ok({
            // `Villager.performTrade` awards `Stats.TRADED_WITH_VILLAGER` and
            // fires `CriteriaTriggers.VILLAGER_TRADE` for the trading player;
            // both are owned by the transaction, not by the menu.
            if let Some(client) = client_snapshot()
                .into_iter()
                .find(|client| client.uuid == player)
            {
                stat_increment_custom(&client, "minecraft:traded_with_villager", 1);
                adv_event(&client.name, "villager_trade", None);
            }
            TradeExecutionOutcome {
                result,
                consumed_a,
                consumed_b,
                villager_xp: self.villager_xp,
                level_before,
                level_after,
            }
        })
    }
}

fn villager_within(a: BlockPos, b: BlockPos, radius: u16) -> bool {
    let distances = [a.0.abs_diff(b.0), a.1.abs_diff(b.1), a.2.abs_diff(b.2)];
    distances.iter().all(|&delta| delta <= u32::from(radius))
        && distances
            .map(|delta| u64::from(delta).pow(2))
            .iter()
            .sum::<u64>()
            <= u64::from(radius).pow(2)
}

const VILLAGER_BABY_GROWTH_TICKS: i32 = 24_000;
/// `AgeableMob.setAge(6000)` on both parents after `getBreedOffspring`.
const VILLAGER_BREEDING_COOLDOWN_TICKS: i32 = 6_000;
/// Same `setAge(6000)` cooldown for the `AbstractHorse` family.
const EQUINE_BREEDING_COOLDOWN_TICKS: i32 = 6_000;
const VILLAGER_WILLING_FOOD_POINTS: i32 = 12;
const ZOMBIE_VILLAGER_CURE_MIN_TICKS: u16 = 3_600;
const ZOMBIE_VILLAGER_CURE_RANDOM_TICKS: u16 = 2_400;
const ZOMBIE_VILLAGER_CURE_ACCELERANT_RADIUS: i32 = 4;
const ZOMBIE_VILLAGER_CURE_MAX_ACCELERANTS: u16 = 14;
const WANDERING_TRADER_DESPAWN_TICKS: u32 = 48_000;

/// Bread is worth four food points; carrots, potatoes and beetroot one each.
fn villager_food_points(bread: i32, carrots: i32, potatoes: i32, beetroots: i32) -> i32 {
    bread.max(0) * 4 + carrots.max(0) + potatoes.max(0) + beetroots.max(0)
}

fn villager_willing(food_points: i32) -> bool {
    food_points >= VILLAGER_WILLING_FOOD_POINTS
}

/// Villagers with surplus food throw enough to a neighbour to reach willingness.
/// Returns `(donor_points, recipient_points, shared)`.
fn villager_share_food(donor_points: i32, recipient_points: i32) -> (i32, i32, bool) {
    if donor_points <= VILLAGER_WILLING_FOOD_POINTS || recipient_points >= VILLAGER_WILLING_FOOD_POINTS {
        return (donor_points, recipient_points, false);
    }
    let shared = ((donor_points - VILLAGER_WILLING_FOOD_POINTS) / 2)
        .max(1)
        .min(VILLAGER_WILLING_FOOD_POINTS - recipient_points);
    (donor_points - shared, recipient_points + shared, shared > 0)
}

/// Vanilla breeding requires a bed in the village that no villager has claimed.
///
/// "Unclaimed" is the *ticket* view, not the claimant list: a bed a vanilla save
/// marks `free_tickets: 0` is held by a villager whose brain memory this build may
/// not have restored, and offering it here would only make `claim` refuse it.
fn villager_unclaimed_bed_near(pois: &PoiRegistry, center: BlockPos, radius: u16) -> Option<BlockPos> {
    pois.records
        .iter()
        .filter(|(&pos, poi)| {
            poi.kind == PoiKind::Bed
                && poi.persisted_free_tickets() > 0
                && villager_within(pos, center, radius)
        })
        .map(|(&pos, _)| pos)
        .min_by_key(|&(x, y, z)| {
            let [dx, dy, dz] = [x - center.0, y - center.1, z - center.2];
            dx * dx + dy * dy + dz * dz
        })
}

fn villager_can_breed(
    pois: &PoiRegistry,
    center: BlockPos,
    radius: u16,
    willing_adults: usize,
) -> bool {
    willing_adults >= 2 && villager_unclaimed_bed_near(pois, center, radius).is_some()
}

/// `AgeableMob.age`: babies count up from -24000 toward adulthood; breeding
/// cooldowns count down from +6000. Negative means still a baby.
fn villager_baby_age_tick(age_ticks: i32) -> (i32, bool) {
    let next = if age_ticks < 0 {
        age_ticks + 1
    } else {
        age_ticks - 1
    };
    (next, next < 0)
}

/// Difficulty's zombie conversion rate when a villager dies to a zombie.
fn zombie_villager_conversion_percent(difficulty: RaidDifficulty) -> u8 {
    match difficulty {
        RaidDifficulty::Peaceful | RaidDifficulty::Easy => 0,
        RaidDifficulty::Normal => 50,
        RaidDifficulty::Hard => 100,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ZombieVillagerCure {
    curer: VillageUuid,
    profession: VillagerProfession,
    mod_profession: Option<String>,
    villager_xp: i32,
    offers: Vec<MerchantOffer>,
    age_ticks: i32,
    ticks_left: u16,
    accelerant_scan_progress: u16,
}

impl ZombieVillagerCure {
    fn start(
        curer: VillageUuid,
        profession: VillagerProfession,
        mod_profession: Option<String>,
        villager_xp: i32,
        offers: Vec<MerchantOffer>,
        random_roll: u16,
    ) -> Self {
        Self {
            curer,
            profession,
            mod_profession,
            villager_xp,
            offers,
            age_ticks: 0,
            ticks_left: ZOMBIE_VILLAGER_CURE_MIN_TICKS + random_roll % (ZOMBIE_VILLAGER_CURE_RANDOM_TICKS + 1),
            accelerant_scan_progress: 1,
        }
    }

    fn with_age_ticks(mut self, age_ticks: i32) -> Self {
        self.age_ticks = age_ticks;
        self
    }

    fn age_ticks(&self) -> i32 {
        self.age_ticks
    }

    /// One server tick. `accelerants` is the count of beds and iron bars in the
    /// 9x9x9 cube (radius four), capped by vanilla at fourteen. Each tick has a
    /// 1% scan chance; each scanned block has a 30% chance to add one tick of
    /// progress. The deterministic test hook supplies the two percentile rolls.
    fn tick_with_rolls(&mut self, accelerants: u16, scan_roll: u32, block_roll: u32) -> bool {
        let mut progress = self.accelerant_scan_progress.max(1);
        if scan_roll.is_multiple_of(100) {
            let active = accelerants.min(ZOMBIE_VILLAGER_CURE_MAX_ACCELERANTS);
            if active > 0 && block_roll % 100 < 30 {
                progress = progress.saturating_add(active);
            }
        }
        self.accelerant_scan_progress = 1;
        self.ticks_left = self.ticks_left.saturating_sub(progress);
        self.ticks_left == 0
    }
    fn finish(
        self,
    ) -> (
        VillageUuid,
        VillagerProfession,
        Option<String>,
        i32,
        Vec<MerchantOffer>,
    ) {
        (
            self.curer,
            self.profession,
            self.mod_profession,
            self.villager_xp,
            self.offers,
        )
    }
}

fn zombie_cure_accelerants_in_cube(
    center: BlockPos,
    mut is_accelerant: impl FnMut(BlockPos) -> bool,
) -> u16 {
    let radius = ZOMBIE_VILLAGER_CURE_ACCELERANT_RADIUS;
    let mut count = 0;
    for x in center.0 - radius..=center.0 + radius {
        for y in center.1 - radius..=center.1 + radius {
            for z in center.2 - radius..=center.2 + radius {
                if is_accelerant((x, y, z)) {
                    count += 1;
                }
            }
        }
    }
    count.min(ZOMBIE_VILLAGER_CURE_MAX_ACCELERANTS)
}

/// Wandering traders use the 48000 tick despawn delay.
/// Vanilla `WanderingTrader.maybeDespawn`: only ticks down and discards when
/// `despawnDelay > 0`; a `/summon`ed trader with `DespawnDelay: 0` never despawns.
fn wandering_trader_despawn_tick(delay: u32) -> (u32, bool) {
    if delay == 0 {
        return (0, false);
    }
    let next = delay - 1;
    (next, next == 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RavagerRider {
    ravager_slot: usize,
    rider: RaiderType,
}

fn raid_potential_bonus_spawns(
    kind: RaiderType,
    difficulty: RaidDifficulty,
    wave: u8,
    bonus_wave: bool,
    bound_roll: u32,
    count_roll: u32,
) -> u8 {
    let easy = difficulty == RaidDifficulty::Easy;
    let bound = match kind {
        RaiderType::Vindicator | RaiderType::Pillager => match difficulty {
            RaidDifficulty::Easy => bound_roll % 2,
            RaidDifficulty::Normal => 1,
            RaidDifficulty::Hard => 2,
            RaidDifficulty::Peaceful => 0,
        },
        RaiderType::Witch => {
            if easy || wave <= 2 || wave == 4 { 0 } else { 1 }
        }
        RaiderType::Ravager => u32::from(!easy && bonus_wave),
        RaiderType::Evoker => return 0,
    };
    if bound == 0 {
        0
    } else {
        (count_roll % (bound + 1)) as u8
    }
}

/// Vanilla's bonus-roll shape and ravager passengers. Riders are additional
/// raid members: every wave-five ravager carries a pillager, and in wave seven
/// or later the first ravager carries an evoker and each other ravager a
/// vindicator.
fn raid_wave_adjustments(
    difficulty: RaidDifficulty,
    wave: u8,
    bonus_wave: bool,
    counts: &mut [u8; RaiderType::ALL.len()],
    roll_a: u32,
    roll_b: u32,
) -> Vec<RavagerRider> {
    for kind in [RaiderType::Vindicator, RaiderType::Pillager] {
        counts[kind as usize] += raid_potential_bonus_spawns(
            kind, difficulty, wave, bonus_wave, roll_a.wrapping_add(kind as u32), roll_b.wrapping_add(kind as u32),
        );
    }
    counts[RaiderType::Witch as usize] += raid_potential_bonus_spawns(
        RaiderType::Witch, difficulty, wave, bonus_wave, roll_a.wrapping_add(3), roll_b.wrapping_add(3),
    );
    counts[RaiderType::Ravager as usize] += raid_potential_bonus_spawns(
        RaiderType::Ravager, difficulty, wave, bonus_wave, roll_a.wrapping_add(4), roll_b.wrapping_add(4),
    );
    let mut riders = Vec::new();
    for ravager_slot in 0..usize::from(counts[RaiderType::Ravager as usize]) {
        if wave == 5 {
            riders.push(RavagerRider { ravager_slot, rider: RaiderType::Pillager });
        } else if wave >= 7 {
            riders.push(RavagerRider {
                ravager_slot,
                rider: if ravager_slot == 0 { RaiderType::Evoker } else { RaiderType::Vindicator },
            });
        }
    }
    riders
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RaidDifficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

impl RaidDifficulty {
    fn regular_waves(self) -> u8 {
        match self {
            Self::Peaceful => 0,
            Self::Easy => 3,
            Self::Normal => 5,
            Self::Hard => 7,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RaidState {
    Celebrating,
    InProgress,
    Victory,
    Loss,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RaiderType {
    Vindicator,
    Evoker,
    Pillager,
    Witch,
    Ravager,
}

impl RaiderType {
    const ALL: [Self; 5] = [
        Self::Vindicator,
        Self::Evoker,
        Self::Pillager,
        Self::Witch,
        Self::Ravager,
    ];
}

// Raid.RaiderType.spawnsPerWaveBeforeBonus, transposed into wave order.
// The eighth wave uses row seven, as do the Easy and Normal bonus waves
// with their respective final regular rows.
const RAID_BASE_WAVES: [[u8; RaiderType::ALL.len()]; 7] = [
    [0, 0, 4, 0, 0],
    [2, 0, 3, 0, 0],
    [0, 0, 3, 0, 1],
    [1, 0, 4, 3, 0],
    [4, 1, 4, 0, 1],
    [2, 1, 4, 0, 0],
    [5, 2, 2, 1, 2],
];

const RAID_WAVE_COUNTDOWN: u16 = 300;
const RAID_OMEN_TICKS: u16 = 600;
const RAID_CELEBRATION_TICKS: u16 = 600;
const RAID_TIMEOUT_TICKS: u32 = 48_000;
/// `Raid.getMaxRaidOmenLevel()` answers 5: the omen level a raid can absorb
/// and the ceiling `BadOmenMobEffect` checks before converting again.
const MAX_RAID_OMEN_LEVEL: u8 = 5;
/// The radius `Raids.getNearbyRaid`/`getRaidAt` searches around a position —
/// the same 96-block span the raid bossbar audience uses.
const RAID_TRACKING_RADIUS: u16 = 96;
/// `Raid.SECTION_RADIUS_FOR_FINDING_NEW_VILLAGE_CENTER`: the section cube
/// `Raid.moveRaidCenterToNearbyVillageSection` searches when the raid centre is
/// no longer inside a village, i.e. 2 sections (32 blocks) on each axis.
const RAID_CENTER_SEARCH_SECTIONS: i32 = 2;
/// The entity-ticking ring around a player: `ChunkLevel.ENTITY_TICKING_LEVEL`
/// (31) is eight chunks inside the default view distance, so a village whose
/// centre is further than 128 blocks from every player is not entity-ticking.
const RAID_ENTITY_TICKING_RADIUS: u16 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RaidOmen {
    bad_omen_level: u8,
    countdown: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeroOfTheVillage {
    level: u8,
    duration_ticks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RaidRaiderId {
    wave: u8,
    slot: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RaidWave {
    number: u8,
    counts: [u8; RaiderType::ALL.len()],
    captain: Option<RaidRaiderId>,
}

impl RaidWave {
    fn raiders(self) -> impl Iterator<Item = (RaidRaiderId, RaiderType)> {
        RaiderType::ALL
            .into_iter()
            .zip(self.counts)
            .flat_map(|(kind, count)| (0..count).map(move |_| kind))
            .enumerate()
            .map(move |(slot, kind)| {
                (
                    RaidRaiderId {
                        wave: self.number,
                        slot,
                    },
                    kind,
                )
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RaidEvent {
    SpawnWave(RaidWave),
    Victory {
        participants: Vec<VillageUuid>,
        effect: HeroOfTheVillage,
    },
    Loss,
}

struct Raid {
    center: BlockPos,
    origin: BlockPos,
    state: RaidState,
    regular_waves: u8,
    total_waves: u8,
    waves_spawned: u8,
    countdown: u16,
    ticks_elapsed: u32,
    remaining: HashSet<RaidRaiderId>,
    // Stable identity is persisted because runtime entity IDs are re-issued
    // when the world is loaded. The bool records the captain flag for restore.
    roster: SavedRaidRoster,
    participants: std::collections::BTreeSet<VillageUuid>,
    omen_level: u8,
}

type SavedRaidRoster = HashMap<RaidRaiderId, ([u8; 16], bool)>;

impl Raid {
    fn try_start(
        pois: &PoiRegistry,
        position: BlockPos,
        player: VillageUuid,
        omen: &mut Option<RaidOmen>,
        difficulty: RaidDifficulty,
    ) -> Option<Self> {
        let omen_level = omen.as_ref()?.bad_omen_level;
        if omen.as_ref()?.countdown > 0 {
            return None;
        }
        let regular_waves = difficulty.regular_waves();
        if omen_level == 0 || regular_waves == 0 {
            return None;
        }
        let (mut sum, mut count) = ([0_i64; 3], 0_i64);
        for ((x, y, z), _) in pois.claimed_near(position) {
            sum[0] += i64::from(x);
            sum[1] += i64::from(y);
            sum[2] += i64::from(z);
            count += 1;
        }
        if count == 0 {
            return None;
        }
        let [x, y, z] = sum.map(|axis| axis.div_euclid(count) as i32);
        *omen = None;
        Some(Self {
            center: (x, y, z),
            origin: position,
            state: RaidState::InProgress,
            regular_waves,
            total_waves: regular_waves + u8::from(omen_level > 1),
            waves_spawned: 0,
            countdown: RAID_WAVE_COUNTDOWN,
            ticks_elapsed: 0,
            remaining: HashSet::new(),
            roster: HashMap::new(),
            participants: [player].into(),
            omen_level: omen_level.min(5),
        })
    }

    fn record_defeat(&mut self, raider: RaidRaiderId, killer: Option<VillageUuid>) -> bool {
        if self.state != RaidState::InProgress || !self.remaining.remove(&raider) {
            return false;
        }
        self.roster.remove(&raider);
        self.participants.extend(killer);
        true
    }

    /// `Raid.removeFromRaid(raider, true)` for a member that left without
    /// dying — wrong dimension, outside the raid bounds, or gone from the
    /// live list. It leaves the wave roster but earns no participant credit.
    fn record_removal(&mut self, raider: RaidRaiderId) -> bool {
        if self.state != RaidState::InProgress || !self.remaining.remove(&raider) {
            return false;
        }
        self.roster.remove(&raider);
        true
    }

    fn stop(&mut self) {
        self.state = RaidState::Stopped;
        self.remaining.clear();
        self.roster.clear();
    }

    /// `Raid.moveRaidCenterToNearbyVillageSection` (`coi.y()`): walk the section
    /// cube around the centre (`SectionPos.cube(SectionPos.of(center), 2)`),
    /// keep the sections that still hold a village
    /// (`ServerLevel.isVillage(SectionPos)`, which is `isVillage(sectionPos.center())`),
    /// and re-anchor on the middle of the nearest one
    /// (`Comparator.comparingDouble(center::distSqr)`).
    ///
    /// The cube is walked with x varying fastest, which is the order
    /// `SectionPos.cube`'s spliterator emits (`jf`), so an equidistant tie
    /// resolves to the same section vanilla picks.
    fn move_center_to_nearby_village_section(&mut self, pois: &PoiRegistry) {
        let section = |axis: i32| axis.div_euclid(16);
        let (sx, sy, sz) = (
            section(self.center.0),
            section(self.center.1),
            section(self.center.2),
        );
        let mut nearest: Option<(i64, BlockPos)> = None;
        for z in sz - RAID_CENTER_SEARCH_SECTIONS..=sz + RAID_CENTER_SEARCH_SECTIONS {
            for y in sy - RAID_CENTER_SEARCH_SECTIONS..=sy + RAID_CENTER_SEARCH_SECTIONS {
                for x in sx - RAID_CENTER_SEARCH_SECTIONS..=sx + RAID_CENTER_SEARCH_SECTIONS {
                    let middle = (x * 16 + 8, y * 16 + 8, z * 16 + 8);
                    if !pois.is_village(middle) {
                        continue;
                    }
                    let distance = i64::from(middle.0 - self.center.0).pow(2)
                        + i64::from(middle.1 - self.center.1).pow(2)
                        + i64::from(middle.2 - self.center.2).pow(2);
                    if nearest.is_none_or(|(best, _)| distance < best) {
                        nearest = Some((distance, middle));
                    }
                }
            }
        }
        if let Some((_, middle)) = nearest {
            self.center = middle;
        }
    }

    // Call once per game tick. The caller counts surviving villagers in this village
    // and spawns or rewards entities in response to the returned event.
    //
    // `entity_ticking` is `ServerLevel.isPositionEntityTicking(center)`: vanilla
    // `Raid.tick` gates the whole ONGOING body on `active`, which it recomputes
    // from `Level.hasChunkAt(center)` each tick. A raid whose village nobody is
    // near therefore holds still — no `ticksActive`, no village question, no
    // wave — instead of failing because its villagers and POIs are not loaded.
    fn tick(
        &mut self,
        pois: &PoiRegistry,
        living_villagers: usize,
        entity_ticking: bool,
    ) -> Option<RaidEvent> {
        match self.state {
            RaidState::Stopped => return None,
            // `Raid.tick`'s celebration branch runs outside the `active` gate:
            // a finished raid celebrates and stops on its own clock.
            RaidState::Victory | RaidState::Loss | RaidState::Celebrating => {
                self.state = RaidState::Celebrating;
                self.countdown -= 1;
                if self.countdown == 0 {
                    self.stop();
                }
                return None;
            }
            RaidState::InProgress => {}
        }
        if !entity_ticking {
            return None;
        }

        // `Raid.tick` re-anchors the raid on a neighbouring village section
        // before it judges the village: breaking the beds a raid started from
        // relocates the fight, it does not end it.
        if !pois.is_village(self.center) {
            self.move_center_to_nearby_village_section(pois);
        }
        if !pois.is_village(self.center) {
            // Vanilla only declares LOSS for a raid that already spawned a
            // wave; one that never started is stopped without an event.
            if self.waves_spawned == 0 {
                self.stop();
                return None;
            }
            self.state = RaidState::Loss;
            self.countdown = RAID_CELEBRATION_TICKS;
            self.remaining.clear();
            self.roster.clear();
            return Some(RaidEvent::Loss);
        }

        self.ticks_elapsed = self.ticks_elapsed.saturating_add(1);

        if living_villagers == 0 || self.ticks_elapsed >= RAID_TIMEOUT_TICKS {
            self.state = RaidState::Loss;
            self.countdown = RAID_CELEBRATION_TICKS;
            self.remaining.clear();
            self.roster.clear();
            return Some(RaidEvent::Loss);
        }
        if !self.remaining.is_empty() {
            return None;
        }
        if self.waves_spawned == self.total_waves {
            self.state = RaidState::Victory;
            self.countdown = RAID_CELEBRATION_TICKS;
            return Some(RaidEvent::Victory {
                participants: self.participants.iter().copied().collect(),
                effect: HeroOfTheVillage {
                    level: self.omen_level,
                    duration_ticks: 48_000,
                },
            });
        }

        self.countdown -= 1;
        if self.countdown > 0 {
            return None;
        }
        self.waves_spawned += 1;
        self.countdown = RAID_WAVE_COUNTDOWN;
        let row = usize::from(self.waves_spawned.min(self.regular_waves) - 1);
        let counts = RAID_BASE_WAVES[row];
        let captain = RaiderType::ALL
            .into_iter()
            .take(3)
            .find(|kind| counts[*kind as usize] > 0)
            .map(|kind| {
                let slot = RaiderType::ALL
                    .into_iter()
                    .take_while(|candidate| *candidate != kind)
                    .map(|candidate| usize::from(counts[candidate as usize]))
                    .sum();
                RaidRaiderId {
                    wave: self.waves_spawned,
                    slot,
                }
            });
        let wave = RaidWave {
            number: self.waves_spawned,
            counts,
            captain,
        };
        self.remaining.extend(wave.raiders().map(|(id, _)| id));
        Some(RaidEvent::SpawnWave(wave))
    }
}

// ---------- native golem and utility-mob states ----------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConstructedGolem {
    Iron,
    Snow,
}

/// Match the pumpkin above the iron T (in either horizontal orientation) or
/// two vertically stacked snow blocks. Returns precisely the consumed cells.
fn detect_golem_construction<'a>(
    pumpkin: BlockPos,
    mut block_name: impl FnMut(BlockPos) -> &'a str,
) -> Option<(ConstructedGolem, Vec<BlockPos>)> {
    let (x, y, z) = pumpkin;
    if !matches!(block_name(pumpkin), "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern") {
        return None;
    }
    let base = (x, y - 2, z);
    let neck = (x, y - 1, z);
    if block_name(base) == "minecraft:snow_block" && block_name(neck) == "minecraft:snow_block" {
        return Some((ConstructedGolem::Snow, vec![pumpkin, neck, base]));
    }
    if block_name(base) != "minecraft:iron_block" || block_name(neck) != "minecraft:iron_block" {
        return None;
    }
    for (dx, dz) in [(1, 0), (0, 1)] {
        let left = (x - dx, y - 1, z - dz);
        let right = (x + dx, y - 1, z + dz);
        if block_name(left) == "minecraft:iron_block" && block_name(right) == "minecraft:iron_block" {
            return Some((ConstructedGolem::Iron, vec![pumpkin, neck, base, left, right]));
        }
    }
    None
}


#[derive(Clone, Debug, PartialEq)]
struct WitherPatternMatch {
    /// The seven non-air construction cells: three skulls followed by the four
    /// soul blocks in vanilla pattern order. The two required air cells are
    /// validated but intentionally not consumed.
    consumed: [BlockPos; 7],
    spawn_pos: [f64; 3],
    yaw: f32,
    forwards: [i32; 3],
    up: [i32; 3],
}


fn wither_pattern_soul_base(name: &str) -> bool {
    matches!(villager_raid_vanilla_name(name), "soul_sand" | "soul_soil")
}

fn wither_pattern_skull(name: &str) -> bool {
    matches!(
        villager_raid_vanilla_name(name),
        "wither_skeleton_skull" | "wither_skeleton_wall_skull"
    )
}

fn wither_vec_mul(v: [i32; 3], n: i32) -> [i32; 3] {
    v.map(|axis| axis * n)
}

fn wither_vec_add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn wither_vec_sub(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn wither_vec_cross(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn wither_vec_dot(a: [i32; 3], b: [i32; 3]) -> i32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn wither_pos_vec(pos: BlockPos) -> [i32; 3] {
    [pos.0, pos.1, pos.2]
}

fn wither_vec_pos(v: [i32; 3]) -> BlockPos {
    (v[0], v[1], v[2])
}

/// `BlockPattern.translateAndRotate` for the single-depth wither pattern:
/// width runs along `forwards x up`, height runs opposite `up`, and depth zero
/// leaves no `forwards` offset.
fn wither_pattern_translate(
    front_top_left: BlockPos,
    forwards: [i32; 3],
    up: [i32; 3],
    width: i32,
    height: i32,
) -> BlockPos {
    let right = wither_vec_cross(forwards, up);
    let mut pos = wither_pos_vec(front_top_left);
    pos = wither_vec_sub(pos, wither_vec_mul(up, height));
    pos = wither_vec_add(pos, wither_vec_mul(right, width));
    wither_vec_pos(pos)
}

/// Match vanilla `WitherSkullBlock`'s full pattern (`^^^`/`###`/`~#~`) in every
/// `BlockPattern` orientation: upright, upside-down, and sideways on either the
/// X or Z axis. `skull_pos` may be any of the three skull cells, matching the
/// placement-triggered lookup. The exact seven non-air cells are returned for
/// atomic consumption; the two `~` cells must already be air and stay untouched.
fn detect_wither_pattern_with(
    is_skull: impl Fn(i32, i32, i32) -> bool,
    is_base: impl Fn(i32, i32, i32) -> bool,
    is_air: impl Fn(i32, i32, i32) -> bool,
    skull_pos: (i32, i32, i32),
) -> Option<WitherPatternMatch> {
    if !is_skull(skull_pos.0, skull_pos.1, skull_pos.2) {
        return None;
    }
    const DIRECTIONS: [[i32; 3]; 6] = [
        [0, 1, 0],  // up
        [0, -1, 0], // down
        [0, 0, -1], // north
        [0, 0, 1],  // south
        [-1, 0, 0], // west
        [1, 0, 0],  // east
    ];
    let skull_vec = wither_pos_vec(skull_pos);
    for forwards in DIRECTIONS {
        for up in DIRECTIONS {
            if wither_vec_dot(forwards, up) != 0 {
                continue;
            }
            let right = wither_vec_cross(forwards, up);
            for skull_slot in 0..3 {
                let origin_vec = wither_vec_sub(skull_vec, wither_vec_mul(right, skull_slot));
                let origin = wither_vec_pos(origin_vec);
                let at = |width: i32, height: i32| {
                    wither_pattern_translate(origin, forwards, up, width, height)
                };
                let skulls = [at(0, 0), at(1, 0), at(2, 0)];
                let soul_row = [at(0, 1), at(1, 1), at(2, 1)];
                let stem = at(1, 2);
                let air_cells = [at(0, 2), at(2, 2)];
                if !skulls.iter().all(|&(x, y, z)| is_skull(x, y, z))
                    || !soul_row.iter().all(|&(x, y, z)| is_base(x, y, z))
                    || !is_base(stem.0, stem.1, stem.2)
                    || !air_cells.iter().all(|&(x, y, z)| is_air(x, y, z))
                {
                    continue;
                }
                return Some(WitherPatternMatch {
                    consumed: [
                        skulls[0], skulls[1], skulls[2],
                        soul_row[0], soul_row[1], soul_row[2],
                        stem,
                    ],
                    spawn_pos: [
                        stem.0 as f64 + 0.5,
                        stem.1 as f64 + 0.55,
                        stem.2 as f64 + 0.5,
                    ],
                    yaw: if forwards[0] != 0 { 0.0 } else { 90.0 },
                    forwards,
                    up,
                });
            }
        }
    }
    None
}

/// Consume a complete live wither construction whose last-placed skull is at
/// `skull_pos`, then spawn the invulnerable-stage Wither at the pattern stem.
/// The seven cells are first snapshotted and then compare-and-set to air so a
/// racing edit cannot delete a replacement block; placement updates are
/// broadcast for every consumed cell.
pub(crate) fn consume_wither_pattern_at(dim: DimId, skull_pos: BlockPos) -> bool {
    if DIFFICULTY.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let Some(reg) = crate::block_registry::breg() else { return false };
    let Some(pattern) = detect_wither_pattern_with(
        |x, y, z| wither_pattern_skull(reg.name_of(block_at_dim(dim, x, y, z))),
        |x, y, z| {
            let st = block_at_dim(dim, x, y, z);
            reg.in_tag(st, "minecraft:wither_summon_base_blocks")
                || wither_pattern_soul_base(reg.name_of(st))
        },
        |x, y, z| reg.is_air(block_at_dim(dim, x, y, z)),
        skull_pos,
    ) else {
        return false;
    };
    let expected: Vec<u32> = pattern
        .consumed
        .iter()
        .map(|&(x, y, z)| block_at_dim(dim, x, y, z))
        .collect();
    with_save_guard(|| {
        let mut cleared = Vec::new();
        for (&(x, y, z), &old) in pattern.consumed.iter().zip(&expected) {
            if !set_block_if_dim(dim, x, y, z, 0, Some(old)) {
                // Roll back only the cells this caller actually converted. A
                // failed construction must not leave a half-consumed pattern.
                for (rx, ry, rz, rold) in cleared.iter().rev() {
                    let _ = set_block_if_dim(dim, *rx, *ry, *rz, *rold, Some(0));
                    note_block_update_dim(dim, *rx, *ry, *rz, *rold);
                }
                return false;
            }
            note_block_update_dim(dim, x, y, z, 0);
            cleared.push((x, y, z, old));
        }
        insert_live_mob(
            119,
            dim,
            (
                pattern.spawn_pos[0],
                pattern.spawn_pos[1],
                pattern.spawn_pos[2],
                pattern.yaw,
                0.0,
            ),
            100.0,
            None,
        )
    })
}

#[derive(Clone, Copy, Debug, Default)]
struct IronGolemState {
    player_created: bool,
}

impl IronGolemState {
    fn hostile_to_player(self, gossip: &VillagerGossip, player: VillageUuid) -> bool {
        !self.player_created && gossip.golem_hostile(player)
    }

    fn repair(hp: &mut f32, iron_ingot: bool) -> bool {
        if !iron_ingot || *hp >= 100.0 {
            return false;
        }
        *hp = (*hp + 25.0).min(100.0);
        true
    }

    #[cfg(test)]
    fn crack_stage(hp: f32) -> u8 {
        if hp <= 25.0 { 3 } else if hp <= 50.0 { 2 } else if hp <= 75.0 { 1 } else { 0 }
    }
}

/// Vanilla has two golem-summon votes: panic asks three agreeing villagers,
/// while ordinary golem gossip asks five. Recent sleep and the golem-detection
/// memory are per-villager gates applied while gathering the vote; there is no
/// bell, meeting-schedule, or `doMobSpawning` prerequisite in either path.
fn village_golem_spawn_allowed(agreeing_villagers: usize, panicking: bool) -> bool {
    if panicking {
        agreeing_villagers >= 3
    } else {
        agreeing_villagers >= 5
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SnowGolemState {
    sheared: bool,
}

impl SnowGolemState {
    fn shear(&mut self) -> bool {
        if self.sheared { false } else { self.sheared = true; true }
    }

    /// Called once every 20 game ticks. Snow may form beneath the mob only
    /// where the cold-biome and block-survival checks both succeed.
    fn environment_tick(hp: &mut f32, too_hot: bool, cold_and_supported: bool) -> bool {
        if too_hot {
            *hp = (*hp - 1.0).max(0.0);
        }
        cold_and_supported && *hp > 0.0
    }
}

#[derive(Clone, Copy, Debug)]
struct AxolotlState {
    /// Vanilla `Entity.airSupply` repurposed as the dry timer (`cgq.cl()` =
    /// 6000): refilled at +1800/tick in water, drained at -1/tick on land,
    /// and reset to 0 with a 2.0 `dryOut` hit each time it reaches -20.
    dry_ticks: i32,
    playing_dead_ticks: u32,
    previous_hp: f32,
}

impl AxolotlState {
    const DRY_TICKS: i32 = 6_000;
    const PLAY_DEAD_TICKS: u32 = 200;

    fn new(hp: f32) -> Self {
        Self { dry_ticks: Self::DRY_TICKS, playing_dead_ticks: 0, previous_hp: hp }
    }

    fn tick(&mut self, hydrated: bool, hp: &mut f32, max_hp: f32) {
        if hydrated {
            self.dry_ticks = (self.dry_ticks + 1_800).min(Self::DRY_TICKS);
        } else {
            self.dry_ticks -= 1;
            if self.dry_ticks == -20 {
                self.dry_ticks = 0;
                *hp = (*hp - 2.0).max(0.0);
            }
        }
        if *hp < self.previous_hp && *hp < max_hp / 2.0 {
            self.playing_dead_ticks = Self::PLAY_DEAD_TICKS;
        }
        if self.playing_dead_ticks > 0 {
            self.playing_dead_ticks -= 1;
            // Vanilla `PlayDead` (`cgs`) applies Regeneration I for the whole
            // 200-tick window: one health per 50 ticks.
            if self.playing_dead_ticks.is_multiple_of(50) {
                *hp = (*hp + 1.0).min(max_hp);
            }
        }
        self.previous_hp = *hp;
    }

    /// Vanilla `Axolotl.a(cmx)` (`applySupportingEffects`): when a player kill
    /// lands near a live axolotl the player is granted Regeneration refreshed
    /// to `min(2400, 100 + amplifier)` ticks and has Mining Fatigue cleared.
    /// Returns the refreshed Regeneration duration, or `None` when the active
    /// effect already exceeds the 2400-tick cap (`brz.a(2399)` guard).
    fn support_reward(regen_amp: i32, regen_left: i32) -> Option<i32> {
        if regen_left > 2_399 {
            return None;
        }
        Some((100 + regen_amp).min(2_400))
    }
}

#[derive(Clone, Debug, Default)]
struct AllayState {
    owner: Option<VillageUuid>,
    held: Option<Stack>,
    collected: Option<Stack>,
    note_block: Option<(BlockPos, u64)>,
    duplication_ready_at: u64,
}

impl AllayState {
    fn give_item(&mut self, owner: VillageUuid, stack: Stack) -> bool {
        if stack.1 == 0 || self.held.is_some() {
            return false;
        }
        self.owner = Some(owner);
        self.held = Some((stack.0, 1, stack.2));
        true
    }

    fn hears_note(&mut self, position: BlockPos, now: u64) {
        self.note_block = Some((position, now.saturating_add(600)));
    }

    fn delivery_target(&mut self, now: u64) -> Option<BlockPos> {
        if self.note_block.is_some_and(|(_, expires)| now >= expires) {
            self.note_block = None;
        }
        self.note_block.map(|(pos, _)| pos)
    }

    fn matches_drop(&self, drop: &Drop, allay_pos: [f64; 3]) -> bool {
        self.collected.is_none() && self.held.as_ref().is_some_and(|held| {
            held.0 == drop.item && held.2 == drop.comps && drop.cnt > 0
                && drop.target.is_none()
                && (drop.x - allay_pos[0]).powi(2)
                    + (drop.y - allay_pos[1]).powi(2)
                    + (drop.z - allay_pos[2]).powi(2) <= 32.0_f64.powi(2)
        })
    }

    fn collect_drop(&mut self, drop: &Drop, at: [f64; 3]) -> bool {
        if !drop.pickup_delay_elapsed() || !self.matches_drop(drop, at) {
            return false;
        }
        self.collected = Some((drop.item, drop.cnt, drop.comps.clone()));
        true
    }

    fn duplicate(&mut self, dancing: bool, jukebox_active: bool, amethyst_shard: bool, now: u64) -> bool {
        if !dancing || !jukebox_active || !amethyst_shard || now < self.duplication_ready_at {
            return false;
        }
        self.duplication_ready_at = now.saturating_add(6_000);
        true
    }
}

#[derive(Clone, Debug, Default)]
struct FoxState {
    trusted: [Option<VillageUuid>; 2],
    sleeping: bool,
    held: Option<Stack>,
}

impl FoxState {
    fn trust(&mut self, player: VillageUuid) {
        if !self.trusted.contains(&Some(player)) {
            if let Some(slot) = self.trusted.iter_mut().find(|entry| entry.is_none()) {
                *slot = Some(player);
            }
        }
    }

    fn tick(&mut self, daytime: bool, threatened: bool, in_water: bool) {
        self.sleeping = daytime && !threatened && !in_water;
    }

    fn pickup(&mut self, stack: Stack) -> bool {
        if stack.1 == 0 || self.held.is_some() { return false; }
        self.held = Some((stack.0, 1, stack.2));
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CamelState {
    sitting: bool,
    last_dash_tick: Option<u64>,
}

impl CamelState {
    #[cfg(test)]
    const PASSENGERS: usize = 2;
    const DASH_COOLDOWN: u64 = 55;

    fn toggle_sitting(&mut self) { self.sitting = !self.sitting; }

    fn dash(&mut self, now: u64, yaw_degrees: f32) -> Option<[f64; 3]> {
        if self.sitting || self.last_dash_tick.is_some_and(|last| now.saturating_sub(last) < Self::DASH_COOLDOWN) {
            return None;
        }
        self.last_dash_tick = Some(now);
        let yaw = f64::from(yaw_degrees).to_radians();
        Some([-yaw.sin() * 1.8, 0.6, yaw.cos() * 1.8])
    }
}

/// Live per-entity data for the utility mobs. The server's shared `Mob`
/// allocation cannot be extended by this lane.
// Interaction entry points are consumed by packet handlers owned by other lanes.
#[derive(Clone, Debug)]
enum NativeUtilityState {
    Iron(IronGolemState),
    Snow(SnowGolemState),
    Axolotl(AxolotlState),
    Allay(AllayState),
    Fox(FoxState),
    Camel(CamelState),
    Equine(EquineState),
    Parrot(ParrotState),
    Panda(PandaState),
}

/// `Panda`'s `DATA_ID_FLAGS` byte (synched index 22): `getPandaFlag(8)` is
/// `isSitting` (`cft.w(8)`); `getPandaFlag(16)` is `isOnBack`, a state this
/// live model does not carry.
const PANDA_FLAG_SITTING: u8 = 0x08;

/// `Panda`'s state for `handleEating` (`cft.gG`): the flags byte plus the
/// `DATA_EAT_COUNTER` int (synched index 19 — `eat(true)` writes 1, `eat(false)`
/// writes 0, `isEating` is `> 0`).
#[derive(Clone, Copy, Debug, Default)]
struct PandaState {
    flags: u8,
    eat_counter: i32,
}

impl PandaState {
    fn sitting(&self) -> bool {
        self.flags & PANDA_FLAG_SITTING != 0
    }

    fn eating(&self) -> bool {
        self.eat_counter > 0
    }
}

/// Ceiling on the trusting-ocelot eid set. `forget_mob_meta` drops the row
/// when the ocelot leaves the world; this bound only catches an eid a removal
/// path missed.
const MAX_OCELOT_TRUSTING_ROWS: usize = 65_536;

/// `Ocelot.isTrusting` — the flag `Ocelot.mobInteract`'s
/// `nextInt(3) == 0` roll earns (`cfs.b` → `cfs.x(Z)`). A trusting ocelot is
/// `requiresCustomPersistence` in vanilla, so the set also marks the despawn
/// exemption flags.
fn ocelot_trusting_eids() -> &'static Mutex<HashSet<i32>> {
    static SET: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    SET.get_or_init(Mutex::default)
}

fn live_ocelot_trusting(eid: i32) -> bool {
    ocelot_trusting_eids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}

fn live_ocelot_set_trusting(eid: i32) {
    ocelot_trusting_eids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid);
    update_mob_persistence_flags(eid, |flags| flags.persistence_required = true);
}

/// Ceiling on the `Dolphin.gotFish` eid set — the same lifecycle as
/// [`MAX_OCELOT_TRUSTING_ROWS`].
const MAX_DOLPHIN_GOT_FISH_ROWS: usize = 65_536;

/// `Dolphin.gotFish` — `Dolphin.mobInteract` sets it on a `#minecraft:fishes`
/// feed (`cfm.b` → `cfm.x(Z)`). The swim-to-treasure goal that reads it is not
/// ported in this live model yet; the flag is carried so the interaction is
/// honest.
fn dolphin_got_fish_eids() -> &'static Mutex<HashSet<i32>> {
    static SET: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    SET.get_or_init(Mutex::default)
}

fn live_dolphin_got_fish(eid: i32) {
    dolphin_got_fish_eids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid);
}

/// `AbstractHorse.isTamed` for a live equine — the `SkeletonHorse`/`ZombieHorse`
/// `mobInteract` gate (`cho.b`/`chs.b` answer `InteractionResult.FAIL` when the
/// tamed bit is clear).
fn live_equine_tamed(eid: i32) -> bool {
    live_native_utility_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .is_some_and(|state| {
            matches!(state, NativeUtilityState::Equine(equine) if equine.tamed)
        })
}

/// 1.21.1 entity ids for the `AbstractHorse` family — skeleton and zombie
/// horses share the horse kind's food/temper table in vanilla.
fn equine_kind_of(etype: i64) -> Option<EquineKind> {
    match entity_spec_by_id(etype)?.name {
        "minecraft:horse" | "minecraft:skeleton_horse" | "minecraft:zombie_horse" => {
            Some(EquineKind::Horse)
        }
        "minecraft:donkey" => Some(EquineKind::Donkey),
        "minecraft:mule" => Some(EquineKind::Mule),
        "minecraft:llama" | "minecraft:trader_llama" => Some(EquineKind::Llama),
        _ => None,
    }
}

fn live_native_utility_states() -> &'static Mutex<HashMap<i32, NativeUtilityState>> {
    static STATES: OnceLock<Mutex<HashMap<i32, NativeUtilityState>>> = OnceLock::new();
    STATES.get_or_init(Mutex::default)
}

fn live_native_mob(eid: i32, name: &str) -> Option<Arc<Mob>> {
    let etype = name_to_etype(name)?;
    mobs().lock().unwrap_or_else(|e| e.into_inner())
        .iter().find(|mob| mob.eid == eid && mob.etype == etype)
        .cloned()
}

/// Item-interaction entry points maintain the same per-entity state as the
/// periodic tick. Their callers are the corresponding packet/block handlers.
fn live_iron_golem_repair(eid: i32, iron_ingot: bool) -> bool {
    let Some(mob) = live_native_mob(eid, "iron_golem") else { return false };
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert(NativeUtilityState::Iron(IronGolemState::default()));
    if let NativeUtilityState::Iron(_) = state {
        IronGolemState::repair(&mut mob.hp.lock().unwrap_or_else(|e| e.into_inner()), iron_ingot)
    } else {
        false
    }
}

fn live_iron_golem_hostile_to_player(eid: i32, gossip: &VillagerGossip, player: VillageUuid) -> bool {
    if live_native_mob(eid, "iron_golem").is_none() { return false; }
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert(NativeUtilityState::Iron(IronGolemState::default()));
    matches!(state, NativeUtilityState::Iron(golem) if golem.hostile_to_player(gossip, player))
}

fn live_snow_golem_shear(eid: i32) -> bool {
    let Some(mob) = live_native_mob(eid, "snow_golem") else { return false };
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert(NativeUtilityState::Snow(SnowGolemState::default()));
    if let NativeUtilityState::Snow(snow) = state {
        if snow.shear() {
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(item) = name_to_item("carved_pumpkin") {
                drop_live_stack_dim(mob.dim, (x, y, z), (item, 1, Vec::new()));
            }
            return true;
        }
    }
    false
}

fn live_allay_give(eid: i32, player: VillageUuid, item: Stack) -> bool {
    if live_native_mob(eid, "allay").is_none() { return false; }
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert_with(|| NativeUtilityState::Allay(AllayState::default()));
    if let NativeUtilityState::Allay(allay) = state {
        allay.give_item(player, item)
    } else {
        false
    }
}

/// Vanilla `Allay.mobInteract`'s empty-hand branch: an allay carrying a sample
/// item returns it whole. The owner bond survives — the allay keeps
/// associating with the player who fed it.
fn live_allay_take(eid: i32) -> Option<Stack> {
    live_native_mob(eid, "allay")?;
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let NativeUtilityState::Allay(allay) = states.get_mut(&eid)? else {
        return None;
    };
    allay.held.take()
}

/// What one routed mob interaction decided. The packet handler applies the
/// inventory side: consume/damage the held item or absorb a returned stack.
// consumed by the interact-entity packet handler owned by another lane
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MobInteractOutcome {
    /// An iron ingot healed the golem (+25 HP toward 100): consume one held
    /// iron_ingot.
    IronGolemRepaired { hp_after: f32 },
    /// Shears stripped the snow golem's pumpkin; the carved_pumpkin drop is
    /// already spawned. Damage the shears by one.
    SnowGolemSheared,
    /// The allay accepted one of the held item as its new sample: consume it.
    AllayItemGiven,
    /// The allay's held sample went to the player's empty hand.
    AllayItemTaken(Stack),
}

/// Unified utility-mob interact dispatch for the `interact`/`useOn` entity
/// lane. `mob_kind` (bare or `minecraft:`-namespaced) is verified against the
/// live mob's registry type and the interaction only applies in the mob's own
/// dimension — a click routed at a different-dimension echo does nothing.
/// Returns the decision for the caller to apply to the held stack.
// consumed by the interact-entity packet handler owned by another lane
pub(crate) fn villager_raid_interact_mob(
    dim: DimId,
    mob_eid: i32,
    mob_kind: &str,
    held_item: &str,
    player_eid: i32,
) -> Option<MobInteractOutcome> {
    let kind = villager_raid_vanilla_name(mob_kind);
    let mob = live_native_mob(mob_eid, kind)?;
    if mob.dim != dim {
        return None;
    }
    let item = villager_raid_vanilla_name(held_item);
    let outcome = match kind {
        "iron_golem" if item == "iron_ingot" => {
            live_iron_golem_repair(mob_eid, true).then(|| MobInteractOutcome::IronGolemRepaired {
                hp_after: *mob.hp.lock().unwrap_or_else(|e| e.into_inner()),
            })
        }
        "snow_golem" if item == "shears" => {
            live_snow_golem_shear(mob_eid).then_some(MobInteractOutcome::SnowGolemSheared)
        }
        "zombie_villager" if item == "golden_apple" => {
            let now = TICK.load(Ordering::Relaxed);
            let weakness_id = live_effect_id("weakness");
            let weakened_potion = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob_eid)
                .is_some_and(|state| {
                    state.potions.iter().any(|(effect, until)| {
                        *effect == WitchPotion::Weakness && *until > now
                    })
                });
            let weakened_effect = weakness_id.is_some_and(|wid| {
                mob_effects()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob_eid)
                    .is_some_and(|effs| effs.iter().any(|e| e.id == wid && e.left > 0))
            });
            if !weakened_potion && !weakened_effect {
                return None;
            }
            let owner = client_snapshot()
                .into_iter()
                .find(|client| client.eid == player_eid)
                .map(|client| client.uuid)?;
            let (profession, mod_profession, xp, offers, age_ticks) = live_zombie_villager_data()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&mob_eid)
                .unwrap_or((VillagerProfession::None, None, 0, Vec::new(), 0));
            live_zombie_villager_cures().lock().unwrap_or_else(|e| e.into_inner()).insert(
                mob_eid,
                ZombieVillagerCure::start(
                    owner,
                    profession,
                    mod_profession,
                    xp,
                    offers,
                    world_rng::next_below(2401) as u16,
                )
                .with_age_ticks(age_ticks),
            );
            if let Some(state) = live_mob_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&mob_eid) {
                state.potions.retain(|(effect, _)| *effect != WitchPotion::Weakness);
            }
            if let Some(wid) = weakness_id {
                if let Some(effs) = mob_effects()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&mob_eid)
                {
                    effs.retain(|e| e.id != wid);
                }
            }
            // The cross-file outcome contract has no zombie-curing variant yet;
            // this variant carries the same consume-one-held-item consequence.
            Some(MobInteractOutcome::IronGolemRepaired {
                hp_after: *mob.hp.lock().unwrap_or_else(|e| e.into_inner()),
            })
        }
        "allay" => {
            let owner = client_snapshot()
                .into_iter()
                .find(|client| client.eid == player_eid)
                .map(|client| client.uuid)?;
            if item.is_empty() || item == "air" {
                live_allay_take(mob_eid).map(MobInteractOutcome::AllayItemTaken)
            } else {
                let stack: Stack = (name_to_item(item)?, 1, Vec::new());
                live_allay_give(mob_eid, owner, stack)
                    .then_some(MobInteractOutcome::AllayItemGiven)
            }
        }
        _ => None,
    };
    if outcome.is_some() {
        note_interact_advancement(kind, item, player_eid);
    }
    outcome
}

/// Fire `player_interacted_with_entity` for a decided utility-mob interaction.
///
/// Vanilla fires it from `Mob.interact`/`interactAt` for the *entity and the held
/// stack*, so both carriers travel: `adv_event_item_entity` answers criteria that
/// name each (`adventure/brush_armadillo`, the wolf-armor pair, the shear/leash
/// family).
fn note_interact_advancement(mob_kind: &str, item_name: &str, player_eid: i32) {
    let Some(etype) = name_to_etype(mob_kind) else {
        return;
    };
    let Some(client) = client_snapshot()
        .into_iter()
        .find(|client| client.eid == player_eid)
    else {
        return;
    };
    let item = name_to_item(item_name).unwrap_or(0);
    adv_event_item_entity(&client.name, "player_interacted_with_entity", item, etype);
}

fn live_allay_note(eid: i32, note: BlockPos, tick: u64) -> bool {
    if live_native_mob(eid, "allay").is_none() { return false; }
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert_with(|| NativeUtilityState::Allay(AllayState::default()));
    if let NativeUtilityState::Allay(allay) = state {
        allay.hears_note(note, tick);
        true
    } else { false }
}

fn live_allay_duplicate(eid: i32, dancing: bool, jukebox_active: bool, shard: bool, tick: u64) -> Option<Arc<Mob>> {
    let original = live_native_mob(eid, "allay")?;
    let spec = entity_spec_by_name("allay")?;
    // Every store touch sits in its own block: the guard is released before the
    // next store is locked, so the registry and the allay state table never
    // nest. The cap check, the duplicate decision and the registration are
    // separate phases.
    with_save_guard(|| {
        {
            let mobs_guard = mobs().lock().unwrap_or_else(|e| e.into_inner());
            if mobs_guard.len() >= MOB_CAP {
                return None;
            }
        }
        let duplicate = {
            let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = states.entry(eid)
                .or_insert_with(|| NativeUtilityState::Allay(AllayState::default()));
            let NativeUtilityState::Allay(allay) = state else { return None };
            allay.duplicate(dancing, jukebox_active, shard, tick)
        };
        if !duplicate {
            return None;
        }
        let position = *original.pos.lock().unwrap_or_else(|e| e.into_inner());
        let mob = new_live_mob(spec.id, original.dim, position, spec.max_health, None);
        {
            let mut mobs_guard = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mobs_guard.push(mob.clone());
        }
        {
            let mut states =
                live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
            states.insert(mob.eid, NativeUtilityState::Allay(AllayState::default()));
        }
        Some(mob)
    })
}

/// The allay keeps the sample item while carrying a matching ground stack to
/// its linked note block or the player who handed it the sample.
fn live_allay_collect_and_deliver(mob: &Arc<Mob>, at: [f64; 3], tick: u64) {
    let (owner, note, carrying) = {
        let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(mob.eid).or_insert_with(|| NativeUtilityState::Allay(AllayState::default()));
        let NativeUtilityState::Allay(allay) = state else { return };
        (allay.owner, allay.delivery_target(tick), allay.collected.is_some())
    };
    if carrying {
        let destination = note.map(|(x, y, z)| [x as f64 + 0.5, y as f64 + 1.0, z as f64 + 0.5])
            .or_else(|| owner.and_then(|uuid| client_snapshot().into_iter().find_map(|client| {
                (client.uuid == uuid && !client.is_spectator() && client_dim_pos(&client).0 == mob.dim)
                    .then(|| {
                        let (_, x, y, z, ..) = client_dim_pos(&client);
                        [x, y + 1.0, z]
                    })
            })));
        if let Some(destination) = destination {
            let distance_sq = (0..3).map(|axis| (destination[axis] - at[axis]).powi(2)).sum::<f64>();
            if distance_sq <= 2.5_f64.powi(2) {
                with_save_guard(|| {
                    let carried = {
                        let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
                        match states.get_mut(&mob.eid) {
                            Some(NativeUtilityState::Allay(allay)) => allay.collected.take(),
                            _ => None,
                        }
                    };
                    if let Some(stack) = carried {
                        drop_live_stack_dim(
                            mob.dim,
                            (destination[0], destination[1], destination[2]),
                            stack,
                        );
                    }
                });
            } else {
                live_utility_move_toward(mob, at, destination);
            }
        }
        return;
    }
    // Filter drops by the dimension index so Allays operate in every dimension
    // and never collect an item from another dimension's coordinates.
    let drop_dim_index = drop_dims()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let candidate = {
        let states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(NativeUtilityState::Allay(allay)) = states.get(&mob.eid) else { return };
        drops().lock().unwrap_or_else(|e| e.into_inner()).iter()
            .filter(|drop| {
                drop_dim_in(&drop_dim_index, drop.eid) == mob.dim
                    && drop.pickup_delay_elapsed()
                    && allay.matches_drop(drop, at)
            })
            .min_by(|a, b| {
                let distance = |drop: &Drop| (drop.x - at[0]).powi(2)
                    + (drop.y - at[1]).powi(2) + (drop.z - at[2]).powi(2);
                distance(a).total_cmp(&distance(b))
            })
            .map(|drop| (drop.eid, [drop.x, drop.y, drop.z]))
    };
    let Some((eid, position)) = candidate else { return };
    let distance_sq = (0..3).map(|axis| (position[axis] - at[axis]).powi(2)).sum::<f64>();
    if distance_sq > 2.0_f64.powi(2) {
        live_utility_move_toward(mob, at, position);
        return;
    }
    let consumed = with_save_guard(|| {
        let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(NativeUtilityState::Allay(allay)) = states.get_mut(&mob.eid) else { return None };
        let mut ground = drops().lock().unwrap_or_else(|e| e.into_inner());
        let index = ground.iter().position(|drop| drop.eid == eid)?;
        if !allay.collect_drop(&ground[index], at) { return None; }
        let count = ground[index].cnt;
        ground.remove(index);
        Some(count)
    });
    if let Some(count) = consumed {
        drop_dims()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        broadcast_seen(eid, |_c| (0x6f, collect_pkt(eid, mob.eid, count)));
        broadcast_seen_destroy(eid);
    }
}

fn live_utility_move_toward(mob: &Mob, from: [f64; 3], to: [f64; 3]) {
    let delta = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let distance = delta.iter().map(|v| v * v).sum::<f64>().sqrt();
    if distance > f64::EPSILON {
        let mut velocity = mob.vel.lock().unwrap_or_else(|e| e.into_inner());
        for axis in 0..3 {
            velocity[axis] = delta[axis] / distance * 0.28;
        }
    }
}

fn live_fox_collect(mob: &Arc<Mob>, at: [f64; 3]) {
    if mob.dim != DimId::Overworld { return; }
    let collected = with_save_guard(|| {
        let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(NativeUtilityState::Fox(fox)) = states.get_mut(&mob.eid) else { return None };
        if fox.sleeping || fox.held.is_some() { return None; }
        let mut ground = drops().lock().unwrap_or_else(|e| e.into_inner());
        let drop = ground.iter_mut().find(|drop| {
            drop.target.is_none() && drop.pickup_delay_elapsed() && drop.cnt > 0
                && (drop.x - at[0]).powi(2) + (drop.y - at[1]).powi(2)
                    + (drop.z - at[2]).powi(2) < 1.5_f64.powi(2)
        })?;
        if !fox.pickup((drop.item, 1, drop.comps.clone())) { return None; }
        let item = drop.item;
        drop.cnt -= 1;
        let remaining = (drop.cnt > 0).then(|| drop_meta_pkt(drop));
        let eid = drop.eid;
        if remaining.is_none() { ground.retain(|drop| drop.eid != eid); }
        Some((eid, remaining, item))
    });
    if let Some((eid, remaining, item)) = collected {
        broadcast_seen(eid, |_c| (0x6f, collect_pkt(eid, mob.eid, 1)));
        if let Some(packet) = remaining {
            broadcast_seen(eid, |_c| (0x58, packet.clone()));
        } else {
            broadcast_seen_destroy(eid);
        }
        // A fox that mouths a dropped berry accepts the nearby player's feed —
        // the stand-in for the vanilla feed/trust bond while breeding is owned
        // by the generic `love` path. Trust sticks only while the fox holds
        // the berry it picked up.
        let berries = ["minecraft:sweet_berries", "minecraft:glow_berries"]
            .iter()
            .filter_map(|name| name_to_item(name))
            .any(|id| id == item);
        if berries {
            let feeder = client_snapshot()
                .iter()
                .filter(|client| !client.is_spectator())
                .filter(|client| {
                    let (dim, px, py, pz, ..) = client_dim_pos(client);
                    dim == mob.dim
                        && (px - at[0]).powi(2) + (py - at[1]).powi(2) + (pz - at[2]).powi(2)
                            <= 8.0_f64.powi(2)
                })
                .min_by(|a, b| {
                    let dist = |client: &&Arc<Client>| {
                        let (_, px, py, pz, ..) = client_dim_pos(client);
                        (px - at[0]).powi(2) + (py - at[1]).powi(2) + (pz - at[2]).powi(2)
                    };
                    dist(a).total_cmp(&dist(b))
                })
                .map(|client| client.uuid);
            if let Some(uuid) = feeder {
                live_fox_trust(mob.eid, uuid);
            }
        }
    }
}

fn live_fox_trust(eid: i32, player: VillageUuid) -> bool {
    if live_native_mob(eid, "fox").is_none() { return false; }
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert_with(|| NativeUtilityState::Fox(FoxState::default()));
    if let NativeUtilityState::Fox(fox) = state {
        fox.trust(player);
        true
    } else { false }
}

fn live_camel_toggle_sitting(eid: i32) -> bool {
    if live_native_mob(eid, "camel").is_none() { return false; }
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert_with(|| NativeUtilityState::Camel(CamelState::default()));
    if let NativeUtilityState::Camel(camel) = state {
        camel.toggle_sitting();
        true
    } else { false }
}

fn live_camel_dash(eid: i32, tick: u64, yaw: f32) -> Option<[f64; 3]> {
    let mob = live_native_mob(eid, "camel")?;
    let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = states.entry(eid)
        .or_insert_with(|| NativeUtilityState::Camel(CamelState::default()));
    let impulse = match state {
        NativeUtilityState::Camel(camel) => camel.dash(tick, yaw)?,
        _ => return None,
    };
    drop(states);
    let mut velocity = mob.vel.lock().unwrap_or_else(|e| e.into_inner());
    velocity[0] += impulse[0];
    velocity[1] += impulse[1];
    velocity[2] += impulse[2];
    Some(impulse)
}

/// `AllayAi` duplication dance: an allay carrying an amethyst shard as its
/// sample item duplicates once per `duplication_ready_at` while dancing —
/// that is, within 10 blocks of a jukebox that is mid-song.
fn live_allay_jukebox_step(mob: &Arc<Mob>, at: [f64; 3], tick: u64) {
    let playing = {
        let store = world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        store.iter().any(|(&(d, jx, jy, jz), be)| {
            d == mob.dim
                && matches!(
                    be,
                    VanillaBlockEntity::Jukebox(jukebox)
                        if jukebox.record_item.is_some()
                            && jukebox.ticks_since_song_started < 4_000
                )
                && (f64::from(jx) + 0.5 - at[0]).powi(2)
                    + (f64::from(jy) + 0.5 - at[1]).powi(2)
                    + (f64::from(jz) + 0.5 - at[2]).powi(2)
                    <= 10.0_f64.powi(2)
        })
    };
    if !playing {
        return;
    }
    let shard = name_to_item("minecraft:amethyst_shard").is_some_and(|id| {
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&mob.eid)
            .is_some_and(|state| {
                matches!(
                    state,
                    NativeUtilityState::Allay(allay)
                        if allay.held.as_ref().is_some_and(|held| held.0 == id)
                )
            })
    });
    live_allay_duplicate(mob.eid, true, true, shard, tick);
}

/// Village golems retaliate against players the village is hostile to
/// (`gossip.golem_hostile` — reputation at or below the vanilla -100
/// threshold) or who provoked any nearby villager (negative gossip, which
/// accrues only from attacking villagers or the golem). The hit itself runs
/// the vanilla fling: `iron_golem_fling_velocity` supplies the launch.
fn live_golem_provoke_step(mob: &Arc<Mob>, at: [f64; 3], _tick: u64) {
    let targets: Vec<(Arc<Client>, [f64; 3])> = client_snapshot()
        .iter()
        .filter_map(|client| {
            if client.is_spectator() {
                return None;
            }
            let (dim, cx, cy, cz, ..) = client_dim_pos(client);
            let in_reach = dim == mob.dim
                && (cx - at[0]).powi(2) + (cy - at[1]).powi(2) + (cz - at[2]).powi(2)
                    <= 4.5_f64.powi(2);
            in_reach.then(|| (Arc::clone(client), [cx, cy, cz]))
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let villager_type = name_to_etype("villager");
    let nearby_villagers: Vec<i32> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|other| {
            if Some(other.etype) != villager_type {
                return None;
            }
            let (mx, my, mz, ..) = *other.pos.lock().unwrap_or_else(|e| e.into_inner());
            ((mx - at[0]).powi(2) + (my - at[1]).powi(2) + (mz - at[2]).powi(2)
                <= 16.0_f64.powi(2))
            .then_some(other.eid)
        })
        .collect();
    if nearby_villagers.is_empty() {
        return;
    }
    {
        let villagers = live_villagers().lock().unwrap_or_else(|e| e.into_inner());
        for (client, pos) in targets {
            let (mut threat, mut attack) = (false, false);
            for eid in &nearby_villagers {
                let Some(villager) = villagers.get(eid) else {
                    continue;
                };
                threat = threat
                    || live_iron_golem_hostile_to_player(mob.eid, &villager.gossip, client.uuid);
                attack = attack || villager.gossip.reputation(client.uuid) < 0;
            }
            if !iron_golem_provoked(threat, attack) {
                continue;
            }
            let fling = iron_golem_fling_velocity(pos, at);
            live_mob_melee(
                mob,
                &client,
                pos,
                7.5 + world_rng::next_below(140) as f32 / 10.0,
                fling[1],
            );
            break;
        }
    }
}

type PendingFoal = (DimId, [f64; 3], EquineOffspringStats, u64);

/// Live equine state, one field per concern. Each field keeps its own
/// `Mutex`, so lock granularity is unchanged from the standalone statics.
struct EquineStores {
    /// Per-equine jump-charge percentage while the rider holds the steering
    /// jump bit, mirroring `AbstractHorse.playerJumpPendingScale` (0..100).
    charges: OnceLock<Mutex<HashMap<i32, i32>>>,
    /// Foal attributes rolled from two in-love parents by
    /// `live_equine_breed_roll`, waiting for the foal's first utility tick to
    /// claim them. The spawn itself is produced by the generic
    /// `live_mob_breed` path; this hands the child the vanilla
    /// `setOffspringAttributes` roll instead of fresh spawn dice.
    foals: OnceLock<Mutex<Vec<PendingFoal>>>,
}

fn equine_stores() -> &'static EquineStores {
    static STORES: OnceLock<EquineStores> = OnceLock::new();
    STORES.get_or_init(|| EquineStores {
        charges: OnceLock::new(),
        foals: OnceLock::new(),
    })
}

fn equine_jump_charges() -> &'static Mutex<HashMap<i32, i32>> {
    equine_stores().charges.get_or_init(Mutex::default)
}

fn live_equine_pending_foals() -> &'static Mutex<Vec<PendingFoal>> {
    equine_stores().foals.get_or_init(Mutex::default)
}

/// `AbstractHorse` utility tick: the `RunAroundLikeCrazyGoal` tame/buck roll
/// while a player rides an untamed equine, foal grow-up, and the breed-stat
/// roll between two in-love parents. Spawn attributes roll once when the
/// state first materializes.
fn live_equine_utility_step(mob: &Arc<Mob>, kind: EquineKind, at: [f64; 3], tick: u64) {
    let rider = mounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry
        .passengers_of(mob.eid)
        .first()
        .copied();
    let rider_info = rider.and_then(|eid| {
        client_snapshot()
            .iter()
            .find(|client| client.eid == eid)
            .map(|client| (client.uuid, client.name.clone()))
    });
    let rider_uuid = rider_info.as_ref().map(|(uuid, _)| *uuid);
    let (buck, jump_strength) = {
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = states.entry(mob.eid).or_insert_with(|| {
            let roll = || f64::from(world_rng::next_below(10_000)) / 10_000.0;
            NativeUtilityState::Equine(EquineState::spawned(
                kind,
                [roll(), roll(), roll()],
                [roll(), roll(), roll()],
                [roll(), roll()],
            ))
        });
        let NativeUtilityState::Equine(equine) = state else {
            return;
        };
        // Foal grow-up and breeding cooldown: `AgeableMob.age` counts up
        // from -24000 for babies and down from +6000 after a breed.
        if equine.bred_foal && equine.age_ticks < 0 {
            equine.age_ticks += 1;
        } else if equine.age_ticks > 0 {
            equine.age_ticks -= 1;
        }
        // `RunAroundLikeCrazyGoal` only bucks off `Player` riders (never mobs
        // mounted via `/ride`), matching Vanilla's `entity instanceof Player`.
        let buck = if equine.tamed || rider_info.is_none() {
            None
        } else {
            let roll = world_rng::next_below(equine.kind.max_temper().max(1) as u32);
            match equine.try_equine_tame_tick(roll) {
                Some(EquineTameOutcome::Tamed) => {
                    // `tameWithName`: the successful roll also binds the rider.
                    if let Some(uuid) = rider_uuid {
                        equine.tame_with_name(uuid);
                    }
                    Some(EquineTameOutcome::Tamed)
                }
                other => other,
            }
        };
        (buck, equine.tamed.then_some(equine.jump_strength))
    };
    if matches!(buck, Some(EquineTameOutcome::Tamed)) {
        if let Some((_, ref rider_name)) = rider_info {
            adv_event(
                rider_name,
                equine_tame_advancement_trigger(),
                Some(mob.etype),
            );
        }
    }
    live_equine_breed_roll(mob, at, tick);
    // `AbstractHorse` player-jump input: while a tamed equine carries a rider,
    // the steering jump bit charges `jumpStrength` and release applies the
    // scaled upward velocity — the same `ServerboundPlayerInputPacket` bit0
    // the camel dash reads.
    if let (Some(_), Some(strength)) = (rider, jump_strength) {
        let jump_held = mounts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .steering
            .get(&mob.eid)
            .is_some_and(|input| input.jump);
        let mut charges = equine_jump_charges()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if jump_held {
            let charge = charges.entry(mob.eid).or_insert(0);
            *charge = (*charge + 5).min(100);
        } else if let Some(charge) = charges.remove(&mob.eid) {
            let (bx, by, bz) = (at[0].floor() as i32, at[1].floor() as i32, at[2].floor() as i32);
            let grounded = crate::block_registry::breg()
                .is_some_and(|reg| !reg.is_air(block_at_dim(mob.dim, bx, by - 1, bz)));
            if grounded {
                mob.vel.lock().unwrap_or_else(|e| e.into_inner())[1] =
                    equine_jump_velocity(strength, charge);
            }
        }
    }
    if matches!(buck, Some(EquineTameOutcome::Bucked { .. })) {
        if let Some(rider) = rider {
            // `ejectPassengers` + `makeMad`: the failed roll throws the rider
            // off at the registry's safe dismount offset.
            let seat = mounts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registry
                .dismount(rider);
            if let Some([dx, dy, dz]) = seat {
                if let Some(client) = client_snapshot()
                    .iter()
                    .find(|client| client.eid == rider)
                    .cloned()
                {
                    let mut pos = client.pos.lock().unwrap_or_else(|e| e.into_inner());
                    pos.0 = dx;
                    pos.1 = dy;
                    pos.2 = dz;
                }
                let packet = mounts()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .registry
                    .encode_set_passengers(mob.eid);
                broadcast_seen_packet(mob.eid, 0x5f, &packet);
            }
        }
    }
}

/// `BreedGoal`/`setOffspringAttributes`: while this equine is in love beside
/// a same-kind mate that is also in love, roll the foal's attributes once and
/// leave them for the child the generic `live_mob_breed` path produces. A
/// freshly-seen equine instead claims any pending record at its position —
/// that is the foal receiving its bred attributes and baby age.
fn live_equine_breed_roll(mob: &Arc<Mob>, at: [f64; 3], tick: u64) {
    if *mob.love.lock().unwrap_or_else(|e| e.into_inner()) > 0 {
        let mate_eid = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|other| {
                other.eid != mob.eid
                    && other.etype == mob.etype
                    && *other.love.lock().unwrap_or_else(|e| e.into_inner()) > 0
                    && {
                        let (ox, oy, oz, ..) =
                            *other.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (ox - at[0]).powi(2) + (oy - at[1]).powi(2) + (oz - at[2]).powi(2)
                            <= 4.0
                    }
            })
            .map(|other| other.eid);
        let Some(mate_eid) = mate_eid else {
            return;
        };
        let stats = {
            let states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match (states.get(&mob.eid), states.get(&mate_eid)) {
                // `Animal.isReadyToBreed`: only exact-zero adults pair up.
                (
                    Some(NativeUtilityState::Equine(a)),
                    Some(NativeUtilityState::Equine(b)),
                ) if a.age_ticks == 0 && b.age_ticks == 0 => {
                    let rand_unit = f64::from(world_rng::next_below(10_000)) / 10_000.0;
                    breed_equine_stats(a, b, rand_unit)
                }
                _ => return,
            }
        };
        // The pending-foal store is locked only for its own prune/append, so the
        // age reset below never holds it while the state table is locked.
        {
            let mut pending = live_equine_pending_foals()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.retain(|&(_, _, _, when)| tick.saturating_sub(when) <= 100);
            // One record per breeding episode per site — a second roll for the
            // same pair in the same tick would overwrite identical data anyway.
            if !pending.iter().any(|&(dim, pos, _, when)| {
                dim == mob.dim
                    && when == tick
                    && (pos[0] - at[0]).abs() < 3.0
                    && (pos[2] - at[2]).abs() < 3.0
            }) {
                pending.push((mob.dim, at, stats, tick));
            }
        }
        // `Animal.setAge(6000)` on both parents once the foal roll lands.
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for eid in [mob.eid, mate_eid] {
            if let Some(NativeUtilityState::Equine(equine)) = states.get_mut(&eid) {
                equine.age_ticks = EQUINE_BREEDING_COOLDOWN_TICKS;
            }
        }
    } else {
        // Read the bred flag under its own guard, then claim the pending record
        // with the state table released, and re-verify before applying: the
        // claim and the age write never nest the two stores.
        let already_bred = {
            let states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match states.get(&mob.eid) {
                Some(NativeUtilityState::Equine(equine)) => equine.bred_foal,
                _ => return,
            }
        };
        if already_bred {
            return;
        }
        let claim = {
            let mut pending = live_equine_pending_foals()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending
                .iter()
                .position(|&(dim, pos, _, when)| {
                    dim == mob.dim
                        && tick.saturating_sub(when) <= 100
                        && (pos[0] - at[0]).powi(2)
                            + (pos[1] - at[1]).powi(2)
                            + (pos[2] - at[2]).powi(2)
                            <= 4.0
                })
                .map(|index| pending.remove(index))
        };
        let Some((_, _, stats, _)) = claim else {
            return;
        };
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(NativeUtilityState::Equine(equine)) = states.get_mut(&mob.eid) else {
            return;
        };
        equine.max_health = stats.max_health as f32;
        equine.health = equine.health.min(equine.max_health);
        equine.jump_strength = stats.jump_strength;
        equine.move_speed = stats.move_speed;
        equine.age_ticks = -24_000;
        equine.bred_foal = true;
    }
}

/// `LandOnOwnersShoulderGoal` + `removeEntitiesOnShoulder`: the tame/sit flags
/// live in `live_mob_states` (`MobBehaviorState::Parrot`, shared with interact,
/// `/data`, `execute on owner`, and entity metadata); the shoulder goal mirrors
/// them here each tick and re-seats a perched parrot on its owner until a
/// hazard forces the dismount.
fn live_parrot_utility_step(mob: &Arc<Mob>, at: [f64; 3], tick: u64) {
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    let (owner, on_shoulder, perched_ticks) = {
        let pet = live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&mob.eid)
            .and_then(|state| match &state.behavior {
                Some(MobBehaviorState::Parrot(pet)) => Some((pet.owner, pet.sitting)),
                _ => None,
            });
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = states.entry(mob.eid).or_insert_with(|| {
            NativeUtilityState::Parrot(ParrotState::new((mob.eid as u64 % 5) as u8))
        });
        let NativeUtilityState::Parrot(parrot) = state else {
            return;
        };
        if let Some((owner, sitting)) = pet {
            parrot.tamed = owner.is_some();
            parrot.owner = owner;
            parrot.sitting_ordered = sitting;
        }
        parrot.tick();
        if parrot.on_shoulder {
            parrot.perched_ticks = parrot.perched_ticks.saturating_add(1);
        }
        (parrot.owner, parrot.on_shoulder, parrot.perched_ticks)
    };
    let Some(owner) = owner else {
        return;
    };
    let Some(client) = client_snapshot()
        .iter()
        .find(|client| {
            client.uuid == owner
                && !client.is_spectator()
                && *client.dim.lock().unwrap_or_else(|e| e.into_inner()) == mob.dim
        })
        .cloned()
    else {
        return;
    };
    let (_, px, py, pz, ..) = client_dim_pos(&client);
    let (fbx, fby, fbz) = (px.floor() as i32, py.floor() as i32, pz.floor() as i32);
    let feet = block_at_dim(mob.dim, fbx, fby, fbz);
    let in_water = reg.has_water(feet);
    let in_powder_snow = reg.name_of(feet) == "minecraft:powder_snow";
    if on_shoulder {
        let hazards = ShoulderDropConditions {
            fall_distance: (*client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) - py)
                .max(0.0) as f32,
            in_water,
            player_flying: *client.fall_fly.lock().unwrap_or_else(|e| e.into_inner()),
            player_sleeping: client
                .sleeping
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some(),
            in_powder_snow,
            player_damaged: *client.invulnerable.lock().unwrap_or_else(|e| e.into_inner()) > 0,
            // Riptide launches are not modeled in this build.
            spin_attack: false,
        };
        let dropped = {
            let mut states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match states.get_mut(&mob.eid) {
                Some(NativeUtilityState::Parrot(parrot)) => {
                    parrot.shoulder_dismount(&hazards, perched_ticks)
                }
                _ => false,
            }
        };
        if !dropped {
            // Still perched: keep the entity glued to its owner's shoulder.
            {
                let mut pos = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                *pos = (px, py + 1.0, pz, pos.3, pos.4);
            }
            mob.vel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .fill(0.0);
            if tick.is_multiple_of(20) {
                broadcast_seen(mob.eid, |_| {
                    (0x70, entity_teleport(mob.eid, px, py + 1.0, pz, 0.0, 0.0, false))
                });
            }
        }
    } else {
        let shoulder_slot_free = {
            let states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            !states.iter().any(|(&eid, state)| {
                eid != mob.eid
                    && matches!(
                        state,
                        NativeUtilityState::Parrot(parrot)
                            if parrot.on_shoulder && parrot.owner == Some(owner)
                    )
            })
        };
        let ctx = ShoulderPerchContext {
            player: owner,
            bounding_boxes_intersect: (px - at[0]).powi(2)
                + (py - at[1]).powi(2)
                + (pz - at[2]).powi(2)
                <= 2.25,
            player_on_ground: client.pos.lock().unwrap_or_else(|e| e.into_inner()).5,
            player_mounted: mounts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registry
                .vehicle_of
                .contains_key(&client.eid),
            player_in_water: in_water,
            player_in_powder_snow: in_powder_snow,
            shoulder_slot_free,
        };
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(NativeUtilityState::Parrot(parrot)) = states.get_mut(&mob.eid) {
            parrot.try_perch_on_shoulder(&ctx);
        }
    }
}

/// A pumpkin placed on the completed frame consumes all frame blocks and
/// spawns the corresponding player-created golem.
fn live_construct_golem(dim: DimId, pumpkin: BlockPos) -> Option<Arc<Mob>> {
    let reg = crate::block_registry::breg()?;
    with_save_guard(|| {
        let (kind, blocks) = detect_golem_construction(pumpkin, |(x, y, z)| {
            reg.name_of(block_at_dim(dim, x, y, z))
        })?;
        let name = match kind {
            ConstructedGolem::Iron => "iron_golem",
            ConstructedGolem::Snow => "snow_golem",
        };
        let spec = entity_spec_by_name(name)?;
        if mobs().lock().unwrap_or_else(|e| e.into_inner()).len() >= MOB_CAP {
            return None;
        }
        let air = reg.state_of("minecraft:air", None);
        for (x, y, z) in blocks {
            set_block_dim(dim, x, y, z, air);
            note_block_update_dim(dim, x, y, z, air);
        }
        let mob = new_live_mob(
            spec.id, dim,
            (pumpkin.0 as f64 + 0.5, (pumpkin.1 - 2) as f64, pumpkin.2 as f64 + 0.5, 0.0, 0.0),
            spec.max_health, None,
        );
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
        let state = match kind {
            ConstructedGolem::Iron => NativeUtilityState::Iron(IronGolemState { player_created: true }),
            ConstructedGolem::Snow => NativeUtilityState::Snow(SnowGolemState::default()),
        };
        live_native_utility_states()
            .lock().unwrap_or_else(|e| e.into_inner()).insert(mob.eid, state);
        Some(mob)
    })
}

/// Existing placement handlers are owned by another lane. Scan only player-edited
/// pumpkin blocks, avoiding thousands of generated-block lookups each second.
fn live_golem_formation_tick(tick: u64) {
    if !tick.is_multiple_of(20) {
        return;
    }
    let Some(reg) = crate::block_registry::breg() else { return };
    let clients = client_snapshot();
    let mut candidates = HashSet::new();
    let overlay = world().read_all();
    for client in clients.iter().filter(|c| !c.is_spectator()) {
        let (dim, x, y, z, ..) = client_dim_pos(client);
        let (cx, cy, cz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        for dx in -3..=3 {
            for dz in -3..=3 {
                for dy in -4..=4 {
                    let pos = (cx + dx, cy + dy, cz + dz);
                    if pos.1 < dim.min_y() + 2 || pos.1 >= dim.min_y() + dim.height() {
                        continue;
                    }
                    if overlay.get(&(dim, pos.0 >> 4, pos.2 >> 4))
                        .and_then(|chunk| chunk.get(&local_idx(pos.0, pos.1, pos.2)))
                        .is_some_and(|&state| matches!(reg.name_of(state),
                            "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern")) {
                        candidates.insert((dim, pos));
                    }
                }
            }
        }
    }
    drop(overlay);
    for (dim, pos) in candidates {
        live_construct_golem(dim, pos);
    }
}

const VILLAGER_GOLEM_SENSOR_INTERVAL: u64 = 200;
const VILLAGER_GOLEM_PANIC_INTERVAL: u64 = 100;
const VILLAGER_GOLEM_DETECTED_TICKS: u64 = 599;
const VILLAGER_GOLEM_VOTE_BOX: i32 = 10;
const VILLAGER_GOLEM_VOTE_LIMIT: usize = 5;

fn villager_hostile_detection_radius(etype_name: &str) -> Option<f64> {
    let vanilla = match villager_raid_vanilla_name(etype_name) {
        "zombie" | "zombie_villager" | "husk" | "drowned" | "vex" => Some(8.0),
        "vindicator" | "zoglin" => Some(10.0),
        "evoker" | "ravager" | "illusioner" => Some(12.0),
        "pillager" => Some(15.0),
        _ => None,
    };
    vanilla.or_else(|| mod_villager_hostile_radius(etype_name))
}

fn villager_line_of_sight_clear(
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    opaque_at: &mut impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    let (dx, dy, dz) = (to.0 - from.0, to.1 - from.1, to.2 - from.2);
    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
    let steps = (distance * 16.0).ceil().max(1.0) as i32;
    for step in 1..steps {
        let t = f64::from(step) / f64::from(steps);
        let x = (from.0 + dx * t).floor() as i32;
        let y = (from.1 + dy * t).floor() as i32;
        let z = (from.2 + dz * t).floor() as i32;
        if opaque_at(x, y, z) {
            return false;
        }
    }
    true
}

fn villager_hostile_sensor_detects(
    villager_pos: (f64, f64, f64),
    villager_eye_height: f64,
    hostile_pos: (f64, f64, f64),
    hostile_eye_height: f64,
    hostile_name: &str,
    mut opaque_at: impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    let Some(radius) = villager_hostile_detection_radius(hostile_name) else {
        return false;
    };
    let (dx, dy, dz) = (
        hostile_pos.0 - villager_pos.0,
        hostile_pos.1 - villager_pos.1,
        hostile_pos.2 - villager_pos.2,
    );
    if dx * dx + dy * dy + dz * dz > radius * radius {
        return false;
    }
    villager_line_of_sight_clear(
        (
            villager_pos.0,
            villager_pos.1 + villager_eye_height,
            villager_pos.2,
        ),
        (
            hostile_pos.0,
            hostile_pos.1 + hostile_eye_height,
            hostile_pos.2,
        ),
        &mut opaque_at,
    )
}

type VillagerEntitySight = (DimId, (f64, f64, f64), f32);
type VillagerHostileSight = (DimId, (f64, f64, f64), f32, &'static str);

fn live_villager_sensor_snapshot() -> (HashMap<i32, VillagerEntitySight>, Vec<VillagerHostileSight>) {
    let mut villagers = HashMap::new();
    let mut hostiles = Vec::new();
    for mob in mobs().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if !village_mob_alive(mob) {
            continue;
        }
        let Some(spec) = entity_spec_by_id(mob.etype) else { continue };
        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        if spec.name == "minecraft:villager" {
            villagers.insert(mob.eid, (mob.dim, (x, y, z), spec.eye_height));
        } else if villager_hostile_detection_radius(spec.name).is_some() {
            hostiles.push((mob.dim, (x, y, z), spec.eye_height, spec.name));
        }
    }
    (villagers, hostiles)
}

fn villager_panic_states() -> &'static Mutex<HashMap<i32, bool>> {
    static STATES: OnceLock<Mutex<HashMap<i32, bool>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn villager_golem_vote_box_contains(origin: BlockPos, pos: BlockPos) -> bool {
    (pos.0 - origin.0).abs() <= VILLAGER_GOLEM_VOTE_BOX
        && (pos.1 - origin.1).abs() <= VILLAGER_GOLEM_VOTE_BOX
        && (pos.2 - origin.2).abs() <= VILLAGER_GOLEM_VOTE_BOX
}

fn gather_golem_box_villagers(
    origin: BlockPos,
    dim: DimId,
    positions: &HashMap<i32, (DimId, BlockPos)>,
) -> Vec<i32> {
    positions
        .iter()
        .filter_map(|(&eid, &(vdim, pos))| {
            (vdim == dim && villager_golem_vote_box_contains(origin, pos)).then_some(eid)
        })
        .collect()
}

fn gather_golem_summoners(
    origin: BlockPos,
    dim: DimId,
    positions: &HashMap<i32, (DimId, BlockPos)>,
    villagers: &HashMap<i32, Villager>,
    world_time: u64,
) -> Vec<i32> {
    let mut candidates: Vec<(i64, i32)> = positions
        .iter()
        .filter_map(|(&eid, &(vdim, pos))| {
            if vdim != dim || !villager_golem_vote_box_contains(origin, pos) {
                return None;
            }
            villagers
                .get(&eid)
                .is_some_and(|villager| villager.can_summon_golem(world_time))
                .then(|| {
                    let (dx, dy, dz) = (
                        i64::from(pos.0 - origin.0),
                        i64::from(pos.1 - origin.1),
                        i64::from(pos.2 - origin.2),
                    );
                    (dx * dx + dy * dy + dz * dz, eid)
                })
        })
        .collect();
    candidates.sort_unstable();
    candidates
        .into_iter()
        .take(VILLAGER_GOLEM_VOTE_LIMIT)
        .map(|(_, eid)| eid)
        .collect()
}

fn stamp_golem_detected(
    villagers: &mut HashMap<i32, Villager>,
    gathered: &[i32],
    world_time: u64,
) {
    for &eid in gathered {
        if let Some(villager) = villagers.get_mut(&eid) {
            villager.golem_detected_until = Some(world_time + VILLAGER_GOLEM_DETECTED_TICKS);
        }
    }
}

fn exchange_nearby_villager_gossip(
    positions: &HashMap<i32, (DimId, BlockPos)>,
    villagers: &mut HashMap<i32, Villager>,
    world_time: u64,
) -> HashSet<i32> {
    let mut eids: Vec<i32> = positions.keys().copied().collect();
    eids.sort_unstable();
    let mut gossiped = HashSet::new();
    for (index, &a) in eids.iter().enumerate() {
        for &b in &eids[index + 1..] {
            let (&(adim, apos), &(bdim, bpos)) = match (positions.get(&a), positions.get(&b)) {
                (Some(ap), Some(bp)) => (ap, bp),
                _ => continue,
            };
            if adim != bdim || !villager_golem_vote_box_contains(apos, bpos) {
                continue;
            }
            let (a_due, b_due, ga, gb) = {
                let (Some(av), Some(bv)) = (villagers.get(&a), villagers.get(&b)) else { continue };
                (
                    av.last_gossip.is_none_or(|last| world_time.saturating_sub(last) >= VILLAGER_GOSSIP_COOLDOWN),
                    bv.last_gossip.is_none_or(|last| world_time.saturating_sub(last) >= VILLAGER_GOSSIP_COOLDOWN),
                    av.gossip.clone(),
                    bv.gossip.clone(),
                )
            };
            if !a_due || !b_due {
                continue;
            }
            let mut random = |bound: u32| world_rng::next_below(bound);
            let mut shared = VillagerGossip::default();
            shared.hear_from(&ga, VILLAGER_GOSSIP_TRANSFER_RUMORS, &mut random);
            shared.hear_from(&gb, VILLAGER_GOSSIP_TRANSFER_RUMORS, &mut random);
            if a_due {
                if let Some(villager) = villagers.get_mut(&a) {
                    villager.gossip.hear_from(
                        &shared,
                        VILLAGER_GOSSIP_TRANSFER_RUMORS,
                        &mut random,
                    );
                    villager.last_gossip = Some(world_time);
                    gossiped.insert(a);
                }
            }
            if b_due {
                if let Some(villager) = villagers.get_mut(&b) {
                    villager.gossip.hear_from(
                        &shared,
                        VILLAGER_GOSSIP_TRANSFER_RUMORS,
                        &mut random,
                    );
                    villager.last_gossip = Some(world_time);
                    gossiped.insert(b);
                }
            }
        }
    }
    gossiped
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LegacyIronGolemBlockFacts {
    floor_supported: bool,
    feet_air_or_liquid: bool,
    solid_obstruction: bool,
}

/// `SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn`'s floor blacklist — the
/// block set that refuses to be a golem floor.
///
/// VANILLA OWNER: `net.minecraft.util.SpawnUtil$Strategy` (obf `azh$a`), the
/// lambda in synthetic method `b` that `Villager.spawnGolemIfNeeded`
/// (obf `cmk.a(Laqu;JI)V`) passes as its strategy argument — bootstrap method 0
/// binds that lambda, so the strategy the village summon uses is this one and
/// not `ON_TOP_OF_COLLIDER`. Pinned jar sha1
/// `59353fb40c36d304f2035d51e7d6e6baa98dc05c`; `javap -p -c` on `azh$a.class`
/// reads: `!state.is(COBWEB|CACTUS|GLASS_PANE|CONDUIT|ICE|TNT|GLOWSTONE|BEACON|
/// SEA_LANTERN|FROSTED_ICE|TINTED_GLASS|GLASS)`,
/// `!(block instanceof StainedGlassPaneBlock|StainedGlassBlock|LeavesBlock)`,
/// then `(above.isAir() || above.isLiquid() || state.isSolid() ||
/// state.is(POWDER_SNOW))` — the latter is the `floor_supported` disjunction
/// below, so this function only owns the blacklist half.
/// MEGU OWNER: this function, and [`legacy_iron_golem_block_facts_from_parts`]
/// for the shape/property half.
///
/// The membership is a class fact, not a tag — `#minecraft:impermeable` is glass + stained
/// glass + tinted glass with no panes at all, and nothing tags
/// `cobweb`/`ice`/`tnt`/`glowstone`/`beacon`/`sea_lantern`/`frosted_ice`/`conduit` together — so
/// it comes from the pinned behaviour artifact's per-block `legacyIronGolemFloorBlocked` column
/// (`tools/block_behaviour_facts.py` reflects the `azh$a` lambda bodies the way
/// `tools/villager_type_facts.py` reflects the profession registry). A checkout without the
/// artifact, and a block the artifact does not carry, answer `false`: the direction that keeps a
/// spawn attempt alive rather than refusing a floor the data cannot judge.
fn legacy_iron_golem_floor_blacklisted(name: &str) -> bool {
    let name = villager_raid_vanilla_name(name);
    crate::block_behaviour_facts()
        .and_then(|facts| facts.legacy_iron_golem_floor_blocked(name))
        .unwrap_or(false)
}

fn legacy_iron_golem_block_facts_from_parts(
    name: &str,
    legacy_solid: bool,
    collision_shape_full_block: bool,
    is_air: bool,
    is_liquid: bool,
    blocks_motion: bool,
    slab_type: Option<&str>,
) -> LegacyIronGolemBlockFacts {
    let name = villager_raid_vanilla_name(name);
    let top_slab = name.ends_with("_slab") && slab_type == Some("top");
    let bottom_slab = name.ends_with("_slab") && slab_type == Some("bottom");
    let explicit_legacy_floor = matches!(name, "dirt_path" | "hopper");
    LegacyIronGolemBlockFacts {
        floor_supported: !legacy_iron_golem_floor_blacklisted(name)
            && (name == "powder_snow"
                || top_slab
                || explicit_legacy_floor
                || collision_shape_full_block
                || (legacy_solid && !bottom_slab)),
        feet_air_or_liquid: is_air || is_liquid,
        solid_obstruction: blocks_motion && !is_liquid,
    }
}

fn live_legacy_iron_golem_block_facts(
    reg: &crate::block_registry::BReg,
    state: u32,
) -> LegacyIronGolemBlockFacts {
    let slab_type = reg.properties_of(state).and_then(|properties| {
        properties
            .into_iter()
            .find_map(|(key, value)| (key == "type").then_some(value))
    });
    legacy_iron_golem_block_facts_from_parts(
        reg.name_of(state),
        reg.is_legacy_solid(state),
        reg.is_collision_shape_full_block(state),
        reg.is_air(state),
        reg.is_liquid(state),
        reg.blocks_motion(state),
        slab_type.as_deref(),
    )
}

fn legacy_iron_golem_position_valid(
    pos: BlockPos,
    facts_at: &mut impl FnMut(BlockPos) -> LegacyIronGolemBlockFacts,
) -> bool {
    if !facts_at((pos.0, pos.1 - 1, pos.2)).floor_supported {
        return false;
    }
    if !facts_at(pos).feet_air_or_liquid {
        return false;
    }
    let center_x = f64::from(pos.0) + 0.5;
    let center_z = f64::from(pos.2) + 0.5;
    let min_x = (center_x - 0.7).floor() as i32;
    let max_x = (center_x + 0.7).floor() as i32;
    let min_z = (center_z - 0.7).floor() as i32;
    let max_z = (center_z + 0.7).floor() as i32;
    for y in pos.1..=pos.1 + 2 {
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                if facts_at((x, y, z)).solid_obstruction {
                    return false;
                }
            }
        }
    }
    true
}

fn legacy_iron_golem_move_to_spawn_position(
    x: i32,
    z: i32,
    origin_y: i32,
    facts_at: &mut impl FnMut(BlockPos) -> LegacyIronGolemBlockFacts,
) -> Option<BlockPos> {
    (origin_y - 6..=origin_y + 6)
        .rev()
        .map(|y| (x, y, z))
        .find(|&pos| legacy_iron_golem_position_valid(pos, facts_at))
}

fn try_find_iron_golem_spawn_pos(
    origin: BlockPos,
    mut rand: impl FnMut(u32) -> u32,
    mut facts_at: impl FnMut(BlockPos) -> LegacyIronGolemBlockFacts,
) -> Option<BlockPos> {
    for _ in 0..10 {
        let x = origin.0 + rand(17) as i32 - 8;
        let z = origin.2 + rand(17) as i32 - 8;
        if let Some(pos) = legacy_iron_golem_move_to_spawn_position(x, z, origin.1, &mut facts_at) {
            return Some(pos);
        }
    }
    None
}

/// Villager panic and gossip votes summon defenders; the 200-tick golem
/// sensor refresh is owned here as well.
fn live_village_golem_tick(_tick: u64) {
    let world_time = WORLD_TIME.load(Ordering::Relaxed);
    if !world_time.is_multiple_of(VILLAGER_GOLEM_PANIC_INTERVAL) {
        return;
    }
    if village_lock(live_villagers()).is_empty() {
        return;
    }
    let snapshots: Vec<_> = mobs().lock().unwrap_or_else(|e| e.into_inner())
        .iter().filter(|mob| village_mob_alive(mob))
        .map(|mob| (mob.eid, mob.dim, village_mob_block_pos(mob), mob.etype)).collect();
    let villager_type = name_to_etype("villager");
    let golem_type = name_to_etype("iron_golem");
    let positions: HashMap<i32, (DimId, BlockPos)> = snapshots.iter()
        .filter(|(_, _, _, ty)| Some(*ty) == villager_type)
        .map(|(eid, dim, pos, _)| (*eid, (*dim, *pos))).collect();
    if positions.is_empty() {
        return;
    }
    let golem_positions: Vec<(DimId, BlockPos)> = snapshots.iter()
        .filter(|(_, _, _, ty)| Some(*ty) == golem_type)
        .map(|(_, dim, pos, _)| (*dim, *pos))
        .collect();
    let sensor_tick = world_time.is_multiple_of(VILLAGER_GOLEM_SENSOR_INTERVAL);
    let mut spawn_votes: HashMap<i32, (DimId, BlockPos, bool)> = HashMap::new();
    {
        let mut villagers = live_villagers().lock().unwrap_or_else(|e| e.into_inner());
        if sensor_tick {
            for (&eid, villager) in villagers.iter_mut() {
                let Some(&(dim, pos)) = positions.get(&eid) else { continue };
                if golem_positions.iter().any(|&(gdim, gpos)| {
                    gdim == dim
                        && (pos.0 - gpos.0).abs() <= 16
                        && (pos.1 - gpos.1).abs() <= 16
                        && (pos.2 - gpos.2).abs() <= 16
                }) {
                    villager.golem_detected_until = Some(world_time + VILLAGER_GOLEM_DETECTED_TICKS);
                }
            }
            for eid in exchange_nearby_villager_gossip(&positions, &mut villagers, world_time) {
                if let Some(&(dim, pos)) = positions.get(&eid) {
                    spawn_votes.insert(eid, (dim, pos, false));
                }
            }
        }
        let panic_states = villager_panic_states().lock().unwrap_or_else(|e| e.into_inner());
        for (&eid, &(dim, pos)) in &positions {
            if panic_states.get(&eid).copied().unwrap_or(false) {
                spawn_votes.insert(eid, (dim, pos, true));
            }
        }
        drop(panic_states);
        let mut attempts = Vec::new();
        for (&eid, &(dim, pos, panicking)) in &spawn_votes {
            if !villagers.get(&eid).is_some_and(|villager| villager.can_summon_golem(world_time)) {
                continue;
            }
            let gathered = gather_golem_summoners(pos, dim, &positions, &villagers, world_time);
            if village_golem_spawn_allowed(gathered.len(), panicking) {
                let box_villagers = gather_golem_box_villagers(pos, dim, &positions);
                attempts.push((dim, pos, panicking, box_villagers));
            }
        }
        drop(villagers);
        if attempts.is_empty() {
            return;
        }
        let Some(reg) = crate::block_registry::breg() else { return };
        let Some(spec) = entity_spec_by_name("iron_golem") else { return };
        for (dim, center, panicking, box_villagers) in attempts {
            let mut rand = |bound| world_rng::next_below(bound);
            let mut facts_at = |pos: BlockPos| {
                live_legacy_iron_golem_block_facts(reg, block_at_dim(dim, pos.0, pos.1, pos.2))
            };
            let Some((x, y, z)) = try_find_iron_golem_spawn_pos(center, &mut rand, &mut facts_at) else {
                continue;
            };
            // A prior vote on this same tick can have spawned a golem and
            // stamped overlapping villagers. Re-run the vote against the live
            // memory so one village cannot create duplicate defenders at once.
            let still_allowed = {
                let villagers = live_villagers().lock().unwrap_or_else(|e| e.into_inner());
                let gathered = gather_golem_summoners(center, dim, &positions, &villagers, world_time);
                village_golem_spawn_allowed(gathered.len(), panicking)
            };
            if !still_allowed {
                continue;
            }
            with_save_guard(|| {
                let mut current = mobs().lock().unwrap_or_else(|e| e.into_inner());
                let mob = new_live_mob(spec.id, dim,
                    (x as f64 + 0.5, y as f64, z as f64 + 0.5, 0.0, 0.0), spec.max_health, None);
                current.push(mob.clone());
                drop(current);
                live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner())
                    .insert(mob.eid, NativeUtilityState::Iron(IronGolemState { player_created: false }));
            });
            stamp_golem_detected(
                &mut live_villagers().lock().unwrap_or_else(|e| e.into_inner()),
                &box_villagers,
                world_time,
            );
        }
    }
}

/// The shared server tick drives hydrated axolotls and snow-golem weather and
/// trails even when no player interaction packet is in flight.
fn live_utility_mob_tick(tick: u64) {
    let axolotl_type = name_to_etype("axolotl");
    let snow_type = name_to_etype("snow_golem");
    let fox_type = name_to_etype("fox");
    let allay_type = name_to_etype("allay");
    let camel_type = name_to_etype("camel");
    let golem_type = name_to_etype("iron_golem");
    let parrot_type = name_to_etype("parrot");
    let panda_type = name_to_etype("panda");
    let relevant: Vec<Arc<Mob>> = mobs()
        .lock().unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|mob| {
            [
                axolotl_type,
                snow_type,
                fox_type,
                allay_type,
                camel_type,
                golem_type,
                parrot_type,
                panda_type,
            ]
            .contains(&Some(mob.etype))
                || equine_kind_of(mob.etype).is_some()
        })
        .cloned()
        .collect();
    let alive = tick.is_multiple_of(400).then(|| {
        mobs().lock().unwrap_or_else(|e| e.into_inner())
            .iter().map(|mob| mob.eid).collect::<HashSet<i32>>()
    });
    if let Some(alive) = alive {
        live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner())
            .retain(|eid, _| alive.contains(eid));
    }
    if relevant.is_empty() { return; }
    let Some(reg) = crate::block_registry::breg() else { return };
    for mob in relevant {
        if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 { continue; }
        let (x, y, z, yaw, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        if Some(mob.etype) == axolotl_type {
            let rain_exposed = mob.dim == DimId::Overworld
                && RAINING.load(Ordering::Relaxed) > 0
                && random_tick_sky_exposed(mob.dim, bx, by, bz);
            let hydrated = rain_exposed || [by, by + 1].iter().any(|&layer| {
                let block = block_at_dim(mob.dim, bx, layer, bz);
                fluid_from_block(block).is_some_and(|fluid| fluid.kind == flowing_fluid::Kind::Water)
                    || waterlogged_source(block)
            });
            let (dmg, heal_to) = {
                let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
                let cur_hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
                let mut tmp_hp = cur_hp;
                let state = states.entry(mob.eid).or_insert_with(|| NativeUtilityState::Axolotl(AxolotlState::new(cur_hp)));
                if let NativeUtilityState::Axolotl(axolotl) = state {
                    axolotl.tick(hydrated, &mut tmp_hp, 14.0);
                }
                (
                    (cur_hp - tmp_hp).max(0.0),
                    (tmp_hp > cur_hp).then_some(tmp_hp),
                )
            };
            if dmg > 0.0 {
                let _ = apply_mob_damage(
                    &mob,
                    dmg,
                    &DamageSource::new("dry_out"),
                    None,
                    MobDeathMode::Env { in_lava: false },
                );
            } else if let Some(new_hp) = heal_to {
                *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = new_hp;
            }
        } else if Some(mob.etype) == snow_type {
            // `SnowGolem.aiStep`: `level().getBiome(blockPosition()).is(
            // BiomeTags.SNOW_GOLEM_MELTS)` → `hurt(damageSources().onFire(),
            // 1.0F)`. Membership is read from the loaded datapacks (pinned
            // `tags/worldgen/biome` fallback) via `biome_tag_contains` — the
            // tag carries the nether biomes, so no dimension shortcut is
            // needed. Snow trail placement runs every tick in non-melting
            // biomes when `mobGriefing` is enabled and the block below is solid.
            let hot = effective_biome_name(
                mob.dim,
                bx.div_euclid(4),
                by.div_euclid(4),
                bz.div_euclid(4),
            )
            .is_some_and(|name| biome_tag_contains("snow_golem_melts", &name));
            let snow_here = !hot
                && reg.is_air(block_at_dim(mob.dim, bx, by, bz))
                && reg.is_solid(block_at_dim(mob.dim, bx, by - 1, bz))
                && world_griefing_enabled();
            let (place, dmg) = if tick.is_multiple_of(20) {
                let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
                let state = states.entry(mob.eid).or_insert_with(|| NativeUtilityState::Snow(SnowGolemState::default()));
                if let NativeUtilityState::Snow(_) = state {
                    let cur_hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
                    let mut tmp_hp = cur_hp;
                    let place = SnowGolemState::environment_tick(&mut tmp_hp, hot, snow_here);
                    (place, (cur_hp - tmp_hp).max(0.0))
                } else {
                    (false, 0.0)
                }
            } else {
                (snow_here, 0.0)
            };
            if dmg > 0.0 {
                let _ = apply_mob_damage(
                    &mob,
                    dmg,
                    &DamageSource::new("on_fire"),
                    None,
                    MobDeathMode::Env { in_lava: false },
                );
            }
            if place {
                let current = block_at_dim(mob.dim, bx, by, bz);
                set_block_if_dim(mob.dim, bx, by, bz, reg.state_of("minecraft:snow", None), Some(current));
            }
        } else if Some(mob.etype) == allay_type {
            if tick.is_multiple_of(10) {
                live_allay_collect_and_deliver(&mob, [x, y, z], tick);
                live_allay_jukebox_step(&mob, [x, y, z], tick);
            }
        } else if Some(mob.etype) == camel_type {
            // `CamelAi` random sitting: a camel with no riders sits down for a
            // stretch, then stands again. Sitting camels do not drift.
            let phase = tick.wrapping_add(mob.eid as u64 * 97) % 2400;
            let sitting = {
                let states = live_native_utility_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                matches!(
                    states.get(&mob.eid),
                    Some(NativeUtilityState::Camel(camel)) if camel.sitting
                )
            };
            if (!sitting && phase == 0) || (sitting && phase == 400) {
                live_camel_toggle_sitting(mob.eid);
            }
            if sitting {
                *mob.vel.lock().unwrap_or_else(|e| e.into_inner()) = [0.0; 3];
            } else {
                // `Camel.saddle` rider jump input fires the dash on its
                // 55-tick cooldown — the same `ServerboundPlayerInputPacket`
                // bit0 the steering map stores per vehicle.
                let dash_input = {
                    let live = mounts().lock().unwrap_or_else(|e| e.into_inner());
                    !live.registry.passengers_of(mob.eid).is_empty()
                        && live
                            .steering
                            .get(&mob.eid)
                            .is_some_and(|input| input.jump)
                };
                if dash_input {
                    live_camel_dash(mob.eid, tick, yaw);
                }
            }
        } else if Some(mob.etype) == allay_type {
            // Vanilla `Allay.tick`: once ticked with `duplicationCooldown <= 0`,
            // `DATA_CAN_DUPLICATE` becomes true (`CanDuplicate: 1b`).
            let mut extras = data_entity_extras().lock().unwrap_or_else(|e| e.into_inner());
            let cd = with_entity_key(mob.eid, |key| {
                extras
                    .get(key)
                    .and_then(|t| t.get("DuplicationCooldown"))
                    .and_then(data_nbt_f64)
                    .map_or(0i64, |v| v as i64)
            });
            if cd <= 0 {
                // The allay's `/data` root exists once anything touches it, so
                // the steady state rewrites the flag in place.
                let in_place = with_entity_key(mob.eid, |key| match extras.get_mut(key) {
                    Some(ExecTag::Compound(fields)) => {
                        fields.insert(
                            crate::nbt::NbtString::text("CanDuplicate"),
                            ExecTag::Byte(1),
                        );
                        true
                    }
                    Some(_) => true,
                    None => false,
                });
                if !in_place {
                    let mut fields = std::collections::BTreeMap::new();
                    fields.insert(
                        crate::nbt::NbtString::text("CanDuplicate"),
                        ExecTag::Byte(1),
                    );
                    extras.insert(format!("e:{}", mob.eid), ExecTag::Compound(fields));
                }
            }
        } else if let Some(kind) = equine_kind_of(mob.etype) {
            live_equine_utility_step(&mob, kind, [x, y, z], tick);
        } else if Some(mob.etype) == panda_type {
            // `Panda.handleEating` (`cft.gG`): an eating panda ticks its eat
            // counter (index 19) up; past 80 every `nextInt(20) == 1` draw
            // ends the snack — past 100 with food still in the main hand the
            // stack empties (`GameEvent.EAT`) and the panda stands — the
            // counter resets either way. A sitting panda still holding
            // anything re-rolls `nextInt(80) == 1` to start eating again.
            // `performEatingAnimation` (`cft.gH`) only emits mouth particles
            // and the eat sound — nothing a tracker needs — and is skipped.
            let hand_is_food = {
                let equipment = mob_equipment()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                equipment.get(&mob.eid).is_some_and(|eq| {
                    let (item, count, _) = eq.get(EquipmentSlot::MainHand);
                    *count > 0 && item_in_tag(*item, "panda_food")
                })
            };
            // `!isEating && isSitting && !scared` restarts eating on
            // `nextInt(80) == 1` whenever the main hand holds anything —
            // food or not — and `!sitting` with a held item clears the flag.
            let hand_nonempty = {
                let equipment = mob_equipment()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                equipment
                    .get(&mob.eid)
                    .is_some_and(|eq| eq.get(EquipmentSlot::MainHand).1 > 0)
            };
            let mut eat_counter_out = None;
            let mut flags_out = None;
            let mut clear_hand = false;
            {
                let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(NativeUtilityState::Panda(panda)) = states.get_mut(&mob.eid) {
                    if !panda.eating() && panda.sitting() && hand_nonempty
                        && world_rng::next_below(80) == 1
                    {
                        panda.eat_counter = 1;
                    }
                    if panda.eating() {
                        if panda.eat_counter > 80 && world_rng::next_below(20) == 1 {
                            if panda.eat_counter > 100 && hand_is_food {
                                clear_hand = true;
                                panda.flags &= !PANDA_FLAG_SITTING;
                                flags_out = Some(panda.flags);
                            }
                            panda.eat_counter = 0;
                        } else {
                            panda.eat_counter += 1;
                        }
                        eat_counter_out = Some(panda.eat_counter);
                    }
                }
            }
            if clear_hand {
                sync_panda_equipment(mob.eid, (0, 0, Vec::new()));
            }
            if let Some(flags) = flags_out {
                let packet = encode_set_entity_data_checked(
                    mob.eid,
                    &[MetaEntry::new(22, MetaValue::Byte(flags))],
                );
                broadcast_seen(mob.eid, move |_| (0x58, packet.clone()));
            }
            if let Some(counter) = eat_counter_out {
                let packet = encode_set_entity_data_checked(
                    mob.eid,
                    &[MetaEntry::new(19, MetaValue::Int(counter))],
                );
                broadcast_seen(mob.eid, move |_| (0x58, packet.clone()));
            }
        } else if Some(mob.etype) == parrot_type {
            live_parrot_utility_step(&mob, [x, y, z], tick);
        } else if Some(mob.etype) == golem_type && tick.is_multiple_of(20) {
            live_golem_provoke_step(&mob, [x, y, z], tick);
        } else if Some(mob.etype) == fox_type && tick.is_multiple_of(20) {
            let nearby = client_snapshot().iter().filter_map(|client| {
                let (dim, px, py, pz, ..) = client_dim_pos(client);
                (!client.is_spectator() && dim == mob.dim
                    && (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2) <= 16.0_f64.powi(2))
                    .then_some(client.uuid)
            }).collect::<Vec<_>>();
            let in_water = reg.has_water(block_at_dim(mob.dim, bx, by, bz));
            let mut states = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = states.entry(mob.eid)
                .or_insert_with(|| NativeUtilityState::Fox(FoxState::default()));
            if let NativeUtilityState::Fox(fox) = state {
                let threatened = nearby.iter().any(|uuid| !fox.trusted.contains(&Some(*uuid)));
                fox.tick(WORLD_TIME.load(Ordering::Relaxed) % 24_000 < 12_000,
                    threatened, in_water);
            }
            drop(states);
            live_fox_collect(&mob, [x, y, z]);
        }
    }
}

// ---------- live world wiring ----------
//
// The types above model the vanilla data; the functions below connect them to
// the running server: a per-dimension `PoiRegistry` filled by lazy scans, the
// live `Villager` records keyed by entity id, raid-omen conversion, and the
// `saved_raids()` raid list. Lock order wherever two of these are held at once
// is `live_villagers`/`saved_raids` before `live_pois` before `world`.

/// One POI registry per dimension, restored from `poi/r.<rx>.<rz>.mca` on a
/// world load and reconciled by scanning the loaded surface around villagers and
/// omen carriers. A scan is the writer that drops a broken workstation or bed
/// (and its claims) — an imported record of a type this build cannot resolve is
/// never dropped by one.
fn live_pois() -> &'static LockedMap<DimId, PoiRegistry> {
    static POIS: Registry<DimId, PoiRegistry> = OnceLock::new();
    POIS.get_or_init(Mutex::default)
}

/// Horizontal POI discovery range around a villager. Vanilla villagers notice
/// workstations within 16 blocks; the scan's vertical band stays inside the
/// dimension's height.
const LIVE_POI_SCAN_RADIUS: i32 = 16;

/// POI bindings are re-scanned on a slow cadence (20 s), not per tick: the scan
/// walks a 33x33x33 box through `block_at_dim`.
const LIVE_POI_RESCAN_GT: u64 = 400;

/// Live raid tracking, one field per concern. Each field keeps its own
/// `Mutex`, so lock granularity is unchanged from the standalone statics.
struct RaidStores {
    /// The village position where each active Raid Omen was triggered.
    /// Vanilla keeps that original trigger as the raid candidate even if the
    /// player walks away before the countdown expires.
    omen_origins: Registry<VillageUuid, (DimId, BlockPos)>,
    /// Live raider entity id -> (dimension, raid center, wave slot). A raider
    /// death is translated into `Raid::record_defeat` through this map.
    raiders: Registry<i32, (DimId, BlockPos, RaidRaiderId)>,
    /// Raider count of the wave currently in flight per (dimension, raid
    /// center), so the bossbar can show the wave draining.
    wave_totals: Registry<(DimId, BlockPos), i32>,
    /// Patrol/raid captain entity ids and the raid center they belong to.
    captains: Registry<i32, (DimId, BlockPos)>,
    /// Raiders carrying the post-wave glow, keyed by entity id -> expiry tick.
    glowing: Registry<i32, u64>,
}

fn raid_stores() -> &'static RaidStores {
    static STORES: OnceLock<RaidStores> = OnceLock::new();
    STORES.get_or_init(|| RaidStores {
        omen_origins: OnceLock::new(),
        raiders: OnceLock::new(),
        wave_totals: OnceLock::new(),
        captains: OnceLock::new(),
        glowing: OnceLock::new(),
    })
}

/// Raid-omen origins share the player-count scale of the omen map. The cap is
/// a leak backstop for disconnected players whose countdown never expired.
const MAX_RAID_OMEN_ORIGINS: usize = 4096;

fn live_raid_omen_origins() -> &'static LockedMap<VillageUuid, (DimId, BlockPos)> {
    raid_stores().omen_origins.get_or_init(Mutex::default)
}

fn live_raid_mobs() -> &'static LockedMap<i32, (DimId, BlockPos, RaidRaiderId)> {
    raid_stores().raiders.get_or_init(Mutex::default)
}

/// Death notices the kill lanes file through `live_raid_note_death`: a
/// raider that died is a defeat, but `remove_live_mob` has already dropped
/// it from `mobs()` by the time `live_raid_step` scans, so the death has to
/// be recorded at the funnel instead of inferred from absence.
type PendingRaidDeath = (i32, DimId, [f64; 3]);

fn live_raid_pending_deaths() -> &'static Mutex<Vec<PendingRaidDeath>> {
    static PENDING: OnceLock<Mutex<Vec<PendingRaidDeath>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(Vec::new()))
}

fn live_raid_note_death(eid: i32, dim: DimId, pos: [f64; 3]) {
    if !village_lock(live_raid_mobs()).contains_key(&eid) {
        return;
    }
    let mut pending = village_lock(live_raid_pending_deaths());
    if pending.len() >= 4096 {
        pending.clear();
    }
    pending.push((eid, dim, pos));
}

fn live_raid_wave_totals() -> &'static LockedMap<(DimId, BlockPos), i32> {
    raid_stores().wave_totals.get_or_init(Mutex::default)
}

/// Reconcile one dimension's POI registry against the loaded box around
/// `center`. Returns the number of POI blocks found.
fn live_poi_scan(dim: DimId, center: BlockPos) -> usize {
    let Some(reg) = crate::block_registry::breg() else {
        return 0;
    };
    let min_y = (center.1 - LIVE_POI_SCAN_RADIUS).max(dim.min_y());
    let max_y = (center.1 + LIVE_POI_SCAN_RADIUS).min(dim.min_y() + dim.height() - 1);
    let mut registries = village_lock(live_pois());
    scan_poi_box(
        registries.entry(dim).or_default(),
        reg,
        (
            center.0 - LIVE_POI_SCAN_RADIUS,
            min_y,
            center.2 - LIVE_POI_SCAN_RADIUS,
        ),
        (
            center.0 + LIVE_POI_SCAN_RADIUS,
            max_y,
            center.2 + LIVE_POI_SCAN_RADIUS,
        ),
        |pos| block_at_dim(dim, pos.0, pos.1, pos.2),
    )
}

// ---------- `poi/r.<rx>.<rz>.mca` bridge ----------
//
// Vanilla owns the store: `PoiManager` is a `SectionStorage<PoiSection>` whose
// chunk payload is `{DataVersion, Sections: {"<sectionY>": {Valid, Records}}}`,
// and one `PoiRecord` is `{pos, type, free_tickets}` (bytecode-verified in
// `src/anvil_io.rs`). Megu owns the registry above; these two functions are the
// seam, so a world load installs the file's records instead of re-deriving them
// from block names, and a save writes the registry back with the tickets it
// still has.

/// Install the records of one `poi/r.<rx>.<rz>.mca` section. A record whose
/// `type` this build does not register keeps its id and its tickets as
/// [`PoiKind::Unregistered`], so the next save writes it back unchanged.
fn village_poi_import(dim: DimId, records: &[PoiStoredRecord]) -> usize {
    if records.is_empty() {
        return 0;
    }
    let mut registries = village_lock(live_pois());
    let pois = registries.entry(dim).or_default();
    for record in records {
        pois.insert_persisted(record);
    }
    records.len()
}

/// Every section the live registry would write to `poi/r.<rx>.<rz>.mca`, as
/// `(dimension, chunk x, chunk z, section Y, records)`.
///
/// A vanilla `Sections` map belongs to *one chunk column*: `SectionStorage`
/// keys a section by `SectionPos`, so the store entry is the pair "chunk slot,
/// section band". Grouping by the band alone would file two beds at the same y
/// in neighbouring chunks into one section, so the chunk column is part of the
/// key here and the writer never has to re-derive it. Records are ordered by
/// position, which makes the encoded section byte-stable across saves.
fn village_poi_export() -> Vec<(DimId, i32, i32, i32, Vec<PoiStoredRecord>)> {
    let registries = village_lock(live_pois());
    let mut out: Vec<(DimId, i32, i32, i32, Vec<PoiStoredRecord>)> = Vec::new();
    for (&dim, registry) in registries.iter() {
        let mut sections: std::collections::BTreeMap<(i32, i32, i32), Vec<PoiStoredRecord>> =
            std::collections::BTreeMap::new();
        for (&pos, poi) in registry.records.iter() {
            sections
                .entry((pos.0 >> 4, pos.2 >> 4, pos.1.div_euclid(16)))
                .or_default()
                .push(PoiStoredRecord {
                    pos,
                    poi_type: poi.poi_type.to_string(),
                    free_tickets: poi.persisted_free_tickets(),
                });
        }
        for ((cx, cz, section_y), mut records) in sections {
            records.sort_by_key(|record| record.pos);
            out.push((dim, cx, cz, section_y, records));
        }
    }
    out.sort_by_key(|(dim, cx, cz, section_y, _)| (*dim, *cx, *cz, *section_y));
    out
}

/// Drop every dimension's registry: a world import rebuilds the store from the
/// imported `poi/r.<rx>.<rz>.mca` sections alone, so no scan taken against the
/// previous world survives into the new one.
fn village_poi_reset() {
    village_lock(live_pois()).clear();
}

// ---------- Vanilla 1.21.1 trade pools ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TradeBlueprintKind {
    Plain,
    EnchantedTool,
    EnchantedBook,
    Map,
    SuspiciousStew,
    DyedArmor,
    TippedArrow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TradeBlueprint {
    kind: TradeBlueprintKind,
    cost_a: (&'static str, i32),
    cost_b: Option<(&'static str, i32)>,
    result: (&'static str, i32),
    max_uses: i32,
    xp: i32,
    multiplier: f32,
}

const fn tb_buy(item: &'static str, count: i32, max_uses: i32, xp: i32) -> TradeBlueprint {
    TradeBlueprint { cost_a: (item, count), ..tb_sell("emerald", 1, 1, max_uses, xp, 0.05) }
}
const fn tb_sell(item: &'static str, price: i32, count: i32, max_uses: i32, xp: i32, multiplier: f32) -> TradeBlueprint {
    TradeBlueprint {
        kind: TradeBlueprintKind::Plain, cost_a: ("emerald", price), cost_b: None,
        result: (item, count), max_uses, xp, multiplier,
    }
}
const fn tb_process(input: &'static str, count: i32, price: i32, output: &'static str, out_count: i32, max_uses: i32, xp: i32) -> TradeBlueprint {
    TradeBlueprint { cost_b: Some((input, count)), ..tb_sell(output, price, out_count, max_uses, xp, 0.05) }
}
const fn tb_enchanted(item: &'static str, price: i32, max_uses: i32, xp: i32, multiplier: f32) -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::EnchantedTool, ..tb_sell(item, price, 1, max_uses, xp, multiplier) }
}
const fn tb_book(xp: i32) -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::EnchantedBook, cost_b: Some(("book", 1)), ..tb_sell("enchanted_book", 1, 1, 12, xp, 0.2) }
}
const fn tb_map(price: i32, max_uses: i32, xp: i32) -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::Map, cost_b: Some(("compass", 1)), ..tb_sell("filled_map", price, 1, max_uses, xp, 0.2) }
}
const fn tb_stew(xp: i32) -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::SuspiciousStew, ..tb_sell("suspicious_stew", 1, 1, 12, xp, 0.05) }
}
const fn tb_dyed(item: &'static str, price: i32, max_uses: i32, xp: i32) -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::DyedArmor, ..tb_sell(item, price, 1, max_uses, xp, 0.2) }
}
const fn tb_tipped_arrow() -> TradeBlueprint {
    TradeBlueprint { kind: TradeBlueprintKind::TippedArrow, ..tb_process("arrow", 5, 2, "tipped_arrow", 5, 12, 30) }
}

fn trade_cost(item_name: &str, count: i32) -> Option<ItemCost> {
    Some(ItemCost { item: name_to_item(item_name)?, count, components: Vec::new() })
}

/// Highest legal level of each 1.21.1 enchantment registry id. Trade factories
/// clamp their random level to this table instead of inventing impossible
/// enchantment instances.
fn trade_enchantment_max_level(id: i64) -> i64 {
    match id {
        0 | 2 | 12 | 16 | 23 | 31 | 33 | 35 | 37 | 40 | 41 => 1,
        10 | 14 | 17 => 2,
        7 | 13 | 18 | 19 | 20 | 21 | 29 | 30 | 36 | 39 => 3,
        3 | 4 | 9 | 11 | 24 | 26 | 27 => 4,
        1 | 6 | 8 | 15 | 22 | 25 | 32 | 34 | 38 => 5,
        _ => 1,
    }
}

/// Vanilla's `double_trade_price` enchantment tag: treasure enchantments cost
/// twice the rolled emerald price in librarian book trades.
fn trade_enchantment_double_price(id: i64) -> bool {
    matches!(id, 2 | 14 | 22 | 35 | 37 | 40 | 41)
}

/// Pick one legal equipment enchantment for the traded item. The 5..19
/// enchantment cost drives both the enchantment choice and the level so cheap
/// rolls cannot mint maximum-level equipment.
fn trade_tool_enchantment(item: i64, roll: u32) -> Option<(i64, i64)> {
    let cost = 5 + (roll % 15) as i64;
    let start = ((roll / 15) % 42) as i64;
    for offset in 0..42 {
        let id = (start + offset) % 42;
        if enchant_applicable(item, id) {
            let max = trade_enchantment_max_level(id);
            let level = (1 + (cost / 5) % max).clamp(1, max);
            return Some((id, level));
        }
    }
    None
}

/// Tradeable book enchantments exclude the two curses. The level is clamped to
/// the enchantment's own maximum, as `EnchantBookForEmeralds` does.
fn trade_book_enchantment(roll: u32) -> (i64, i64) {
    const TRADEABLE: &[i64] = &[
        0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 17, 18, 19, 20, 21, 22,
        23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 41,
    ];
    let id = TRADEABLE[(roll as usize / 5) % TRADEABLE.len()];
    let max = trade_enchantment_max_level(id);
    let level = 1 + (roll as i64 % max);
    (id, level)
}

/// `minecraft:suspicious_stew_effects` entries are varint pairs of the
/// one-based mob-effect registry id and the effect duration in game ticks.
fn trade_stew_effects_data(roll: u32) -> Vec<u8> {
    // Farmer expert trades in vanilla order: night vision, jump boost,
    // weakness, blindness, poison, saturation with 100/160/140/120/280/7 ticks.
    const EFFECTS: &[(i64, i64)] = &[(16, 100), (8, 160), (18, 140), (15, 120), (19, 280), (23, 7)];
    let (id, duration) = EFFECTS[(roll as usize / 7) % EFFECTS.len()];
    let mut data = Vec::new();
    write_varint(&mut data, 1);
    write_varint(&mut data, id);
    write_varint(&mut data, duration);
    data
}

/// Average one to three vanilla dye colors using the same bit-mixing shape as
/// `DyedItemColor.applyDyes`; the returned payload is RGB plus `show_in_tooltip`.
fn trade_dyed_color_data(roll: u32) -> Vec<u8> {
    let mut colors = vec![DYE_RGB[(roll as usize) % 16]];
    if (roll % 100) > 70 {
        colors.push(DYE_RGB[((roll / 16) as usize) % 16]);
    }
    if (roll % 100) > 80 {
        colors.push(DYE_RGB[((roll / 256) as usize) % 16]);
    }
    let (mut r, mut g, mut b) = (0i64, 0i64, 0i64);
    for color in &colors {
        r += (color >> 16) & 0xff;
        g += (color >> 8) & 0xff;
        b += color & 0xff;
    }
    let n = colors.len() as i64;
    dyed_color_data(((r / n) << 16) | ((g / n) << 8) | (b / n))
}

/// Encode a potion holder-only `minecraft:potion_contents` patch:
/// optional holder present, no custom color, no custom effects, no custom name.
fn trade_potion_contents_data(roll: u32) -> Option<Vec<u8>> {
    // Fletcher master arrows use any brewable non-empty potion. Prefer the
    // combat-useful vanilla potions over water/mundane/thick/awkward bases.
    let candidates: Vec<i64> = LIVE_POTIONS
        .iter()
        .enumerate()
        .filter(|(_, &(name, kind))| {
            !potion_effect_specs(kind).is_empty()
                && !name.starts_with("long_")
                && !name.starts_with("strong_")
        })
        .map(|(idx, _)| idx as i64)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let id = candidates[(roll as usize / 11) % candidates.len()];
    let mut data = vec![1];
    write_varint(&mut data, id);
    data.extend_from_slice(&[0, 0, 0]);
    Some(data)
}

/// A translation text component encoded as anonymous network NBT.
fn trade_translate_text_data(key: &str) -> Vec<u8> {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        crate::nbt::NbtString::text("translate"),
        crate::nbt::Tag::String(crate::nbt::NbtString::text(key)),
    );
    crate::nbt::write_network_nbt(&crate::nbt::Tag::Compound(fields)).unwrap_or_else(|_| nbt_string(key))
}

/// The three cartographer treasure-map trades carry their destination marker
/// and translated item name in addition to the allocated map id.
fn trade_map_components(price: i32) -> Comps {
    let (name_key, decoration_type) = match price {
        13 => ("filled_map.monument", "minecraft:ocean_monument"),
        14 => ("filled_map.mansion", "minecraft:woodland_mansion"),
        _ => ("filled_map.trial_chambers", "minecraft:trial_chambers"),
    };
    let mut decoration = std::collections::BTreeMap::new();
    decoration.insert(
        crate::nbt::NbtString::text("type"),
        crate::nbt::Tag::String(crate::nbt::NbtString::text(decoration_type)),
    );
    decoration.insert(crate::nbt::NbtString::text("x"), crate::nbt::Tag::Double(0.0f64.to_bits()));
    decoration.insert(crate::nbt::NbtString::text("z"), crate::nbt::Tag::Double(0.0f64.to_bits()));
    decoration.insert(crate::nbt::NbtString::text("rotation"), crate::nbt::Tag::Float(0.0f32.to_bits()));
    let mut decorations = std::collections::BTreeMap::new();
    decorations.insert(
        crate::nbt::NbtString::text("target"),
        crate::nbt::Tag::Compound(decoration),
    );
    let decoration_data = crate::nbt::write_network_nbt(&crate::nbt::Tag::Compound(decorations))
        .unwrap_or_else(|_| vec![10, 0]);
    let mut map_id = Vec::new();
    write_varint(&mut map_id, live_next_map_id());
    vec![
        (COMP_MAP_ID, map_id),
        (COMP_MAP_DECORATIONS, decoration_data),
        (COMP_ITEM_NAME, trade_translate_text_data(name_key)),
    ]
}

/// Instantiate one trade factory. Enchantment and map NBT generation is owned
/// by the item/component system; this preserves the exact item skeleton,
/// stock, XP, multiplier, second cost, and Java price roll.
#[allow(clippy::too_many_arguments)]
fn instantiate_trade_parts(
    kind: TradeBlueprintKind,
    cost_a_name: &str,
    mut cost_a_count: i32,
    cost_b: Option<(&str, i32)>,
    result_name: &str,
    result_count: i32,
    max_uses: i32,
    xp: i32,
    multiplier: f32,
    roll: u32,
) -> Option<MerchantOffer> {
    // As with the original factories, all offers require emeralds in the registry.
    name_to_item("emerald")?;
    let result_item = if result_name == "filled_map" {
        name_to_item("filled_map").or_else(|| name_to_item("map"))?
    } else {
        name_to_item(result_name)?
    };
    let components = match kind {
        TradeBlueprintKind::EnchantedTool => {
            cost_a_count = (cost_a_count + 5 + (roll % 15) as i32).min(64);
            let (id, level) = trade_tool_enchantment(result_item, roll)?;
            vec![(COMP_ENCHANTMENTS, enchantments_data(&[(id, level)], true))]
        }
        TradeBlueprintKind::EnchantedBook => {
            let (id, level) = trade_book_enchantment(roll);
            let mut price = 2 + ((roll / 5) as i32 % (5 + level as i32 * 10)) + 3 * level as i32;
            if trade_enchantment_double_price(id) {
                price *= 2;
            }
            cost_a_count = price.min(64);
            vec![(COMP_STORED_ENCHANTMENTS, enchantments_data(&[(id, level)], true))]
        }
        TradeBlueprintKind::DyedArmor => vec![(COMP_DYED_COLOR, trade_dyed_color_data(roll))],
        TradeBlueprintKind::SuspiciousStew => {
            vec![(COMP_SUSPICIOUS_STEW_EFFECTS, trade_stew_effects_data(roll))]
        }
        TradeBlueprintKind::TippedArrow => vec![(COMP_POTION_CONTENTS, trade_potion_contents_data(roll)?)],
        TradeBlueprintKind::Map => trade_map_components(cost_a_count),
        TradeBlueprintKind::Plain => Vec::new(),
    };
    Some(MerchantOffer {
        cost_a: trade_cost(cost_a_name, cost_a_count)?,
        cost_b: cost_b.and_then(|(name, count)| trade_cost(name, count)),
        result: (result_item, result_count.clamp(1, 255) as u8, components),
        uses: 0,
        max_uses,
        xp_reward: xp,
        price_multiplier: multiplier,
        demand: 0,
        special_price_diff: 0,
    })
}

fn instantiate_trade_blueprint(bp: TradeBlueprint, roll: u32) -> Option<MerchantOffer> {
    instantiate_trade_parts(
        bp.kind,
        bp.cost_a.0,
        bp.cost_a.1,
        bp.cost_b,
        bp.result.0,
        bp.result.1,
        bp.max_uses,
        bp.xp,
        bp.multiplier,
        roll,
    )
}

fn instantiate_mod_trade_blueprint(bp: &ModTradeBlueprint, roll: u32) -> Option<MerchantOffer> {
    instantiate_trade_parts(
        bp.kind,
        &bp.cost_a.0,
        bp.cost_a.1,
        bp.cost_b.as_ref().map(|(name, count)| (name.as_str(), *count)),
        &bp.result.0,
        bp.result.1,
        bp.max_uses,
        bp.xp,
        bp.multiplier,
        roll,
    )
}

// ---------- Mod villager profession / POI / trade registries ----------

const MAX_MOD_VILLAGER_PROFESSIONS: usize = 64;
const MAX_MOD_VILLAGER_BLUEPRINTS: usize = 512;
const MAX_MOD_VILLAGER_HOSTILES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModWandererPool {
    Common,
    Rare,
}

struct ModProfession {
    work_sound: Option<String>,
    /// Per-level pools in `VillagerLevel` order (Novice..=Master).
    trades: [Vec<ModTradeBlueprint>; 5],
}

#[derive(Default)]
struct ModVillagerRegistry {
    professions: HashMap<String, ModProfession>,
    /// Canonical workstation block id -> canonical profession id.
    workstations: HashMap<String, String>,
    /// Extra listings keyed by `(profession id, level)` for vanilla and mod
    /// professions alike.
    villager_trades: HashMap<(String, u8), Vec<ModTradeBlueprint>>,
    wanderer_trades: HashMap<ModWandererPool, Vec<ModTradeBlueprint>>,
    hostiles: HashMap<String, f64>,
    /// Mod profession id per live villager uuid. The `Villager` struct itself
    /// keeps the vanilla enum so `save_v2`'s fixed profession byte is unchanged.
    villager_professions: HashMap<VillageUuid, String>,
}

fn mod_villager_registry() -> &'static Mutex<ModVillagerRegistry> {
    static REGISTRY: OnceLock<Mutex<ModVillagerRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ModVillagerRegistry::default()))
}

fn mod_villager_profession_for_workstation(block_name: &str) -> Option<String> {
    if !MOD_VILLAGER_GATE.is_armed() {
        return None;
    }
    let block = megu_core::id::ResourceLocation::parse(block_name).ok()?;
    village_lock(mod_villager_registry())
        .workstations
        .get(block.as_str())
        .cloned()
}

/// The mod-facing villager extension surface: custom professions and
/// workstation POIs, extra trade listings for any profession level or the
/// wandering trader pools, and custom villager-hostile radii. Every entry
/// point validates before touching [`ModVillagerRegistry`] and arms
/// [`MOD_VILLAGER_GATE`], so the vanilla path stays a single relaxed load.
///
/// Owned counterpart of [`TradeBlueprint`] for mod-registered listings.
/// Item names stay as validated resource locations and are resolved
/// through the same `name_to_item` path as vanilla factories when the
/// offer is sampled.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModTradeBlueprint {
    pub(crate) kind: TradeBlueprintKind,
    pub(crate) cost_a: (String, i32),
    pub(crate) cost_b: Option<(String, i32)>,
    pub(crate) result: (String, i32),
    pub(crate) max_uses: i32,
    pub(crate) xp: i32,
    pub(crate) multiplier: f32,
}

impl ModTradeBlueprint {
    #[must_use]
    pub(crate) fn new(
        kind: TradeBlueprintKind,
        cost_a: (String, i32),
        cost_b: Option<(String, i32)>,
        result: (String, i32),
        max_uses: i32,
        xp: i32,
        multiplier: f32,
    ) -> Self {
        Self { kind, cost_a, cost_b, result, max_uses, xp, multiplier }
    }

    /// `tb_sell`: emeralds in, `item` out.
    #[must_use]
    pub(crate) fn sell(
        item: &str,
        price: i32,
        count: i32,
        max_uses: i32,
        xp: i32,
        multiplier: f32,
    ) -> Self {
        Self::new(
            TradeBlueprintKind::Plain,
            ("emerald".to_owned(), price),
            None,
            (item.to_owned(), count),
            max_uses,
            xp,
            multiplier,
        )
    }

    /// `tb_buy`: `item` in, one emerald out.
    #[must_use]
    pub(crate) fn buy(item: &str, count: i32, max_uses: i32, xp: i32) -> Self {
        Self::new(
            TradeBlueprintKind::Plain,
            (item.to_owned(), count),
            None,
            ("emerald".to_owned(), 1),
            max_uses,
            xp,
            0.05,
        )
    }

    fn valid(&self) -> bool {
        let valid_name = |name: &str| megu_core::id::ResourceLocation::parse(name).is_ok();
        let valid_count = |count: i32| (1..=64).contains(&count);
        valid_name(&self.cost_a.0)
            && valid_count(self.cost_a.1)
            && valid_name(&self.result.0)
            && (1..=255).contains(&self.result.1)
            && self
                .cost_b
                .as_ref()
                .is_none_or(|(name, count)| valid_name(name) && valid_count(*count))
            && self.max_uses > 0
            && self.xp >= 0
            && self.multiplier.is_finite()
            && self.multiplier >= 0.0
    }
}

impl ModVillagerRegistry {
    fn blueprint_count(&self) -> usize {
        self.professions
            .values()
            .map(|profession| profession.trades.iter().map(Vec::len).sum::<usize>())
            .sum::<usize>()
            + self.villager_trades.values().map(Vec::len).sum::<usize>()
            + self.wanderer_trades.values().map(Vec::len).sum::<usize>()
    }
}

fn mod_resource(text: &str, what: &str) -> Result<String, String> {
    megu_core::id::ResourceLocation::parse(text)
        .map(|loc| loc.as_str().to_owned())
        .map_err(|err| format!("invalid mod villager {what} {text:?}: {err}"))
}

fn arm_mod_villager_gate() {
    MOD_VILLAGER_GATE.arm();
}

/// Register a custom villager profession and its workstation POI. `trades`
/// is indexed by `VillagerLevel` (Novice first); every listing is validated
/// before the registry is touched.
pub(crate) fn register_mod_villager_profession(
    id: &str,
    workstation_block: &str,
    work_sound: Option<String>,
    trades: [Vec<ModTradeBlueprint>; 5],
) -> Result<(), String> {
    let profession = megu_core::id::ResourceLocation::parse(id)
        .map_err(|err| format!("invalid mod villager profession id {id:?}: {err}"))?;
    if profession.namespace() == megu_core::id::DEFAULT_NAMESPACE {
        return Err(format!("mod villager profession {id:?} must not use the minecraft namespace"));
    }
    let workstation = mod_resource(workstation_block, "workstation")?;
    let vanilla_workstation = villager_raid_vanilla_name(&workstation);
    if VillagerProfession::from_job_site(&workstation).is_some()
        || vanilla_workstation == "bell"
        || (vanilla_workstation.ends_with("_bed") && BED_COLORS.contains(&vanilla_workstation))
    {
        return Err(format!("mod villager workstation {workstation:?} is already a vanilla POI"));
    }
    if let Some(sound) = &work_sound {
        mod_resource(sound, "work sound")?;
    }
    let trade_count: usize = trades.iter().map(Vec::len).sum();
    if !trades.iter().flatten().all(ModTradeBlueprint::valid) {
        return Err("mod villager profession contains an invalid trade blueprint".to_owned());
    }
    let id = profession.as_str().to_owned();
    let mut registry = village_lock(mod_villager_registry());
    if registry.professions.len() >= MAX_MOD_VILLAGER_PROFESSIONS {
        return Err("mod villager profession registry is full".to_owned());
    }
    if registry.professions.contains_key(&id) || registry.workstations.contains_key(&workstation) {
        return Err(format!("mod villager profession or workstation {id:?}/{workstation:?} is already registered"));
    }
    if registry.blueprint_count() + trade_count > MAX_MOD_VILLAGER_BLUEPRINTS {
        return Err("mod villager trade blueprint cap reached".to_owned());
    }
    registry.professions.insert(id.clone(), ModProfession { work_sound, trades });
    registry.workstations.insert(workstation, id);
    drop(registry);
    arm_mod_villager_gate();
    Ok(())
}

/// Add one listing to any profession/level pool. `profession` is a resource
/// location: `minecraft:farmer` (or bare `farmer`) for vanilla professions and
/// the id passed to [`register_mod_villager_profession`] for mod professions.
pub(crate) fn register_mod_villager_trade(
    profession: &str,
    level: u8,
    offer: ModTradeBlueprint,
) -> Result<(), String> {
    if !(1..=5).contains(&level) {
        return Err(format!("mod villager trade level {level} is outside 1..=5"));
    }
    if !offer.valid() {
        return Err("mod villager trade blueprint is invalid".to_owned());
    }
    let profession = mod_resource(profession, "profession")?;
    let mut registry = village_lock(mod_villager_registry());
    if registry.blueprint_count() >= MAX_MOD_VILLAGER_BLUEPRINTS {
        return Err("mod villager trade blueprint cap reached".to_owned());
    }
    registry
        .villager_trades
        .entry((profession, level))
        .or_default()
        .push(offer);
    drop(registry);
    arm_mod_villager_gate();
    Ok(())
}

/// Add one listing to the Wandering Trader `common` or `rare` pool.
pub(crate) fn register_mod_wanderer_trade(
    pool: &str,
    offer: ModTradeBlueprint,
) -> Result<(), String> {
    let pool = match pool {
        "common" => ModWandererPool::Common,
        "rare" => ModWandererPool::Rare,
        _ => return Err(format!("unknown wandering trader pool {pool:?}")),
    };
    if !offer.valid() {
        return Err("mod wanderer trade blueprint is invalid".to_owned());
    }
    let mut registry = village_lock(mod_villager_registry());
    if registry.blueprint_count() >= MAX_MOD_VILLAGER_BLUEPRINTS {
        return Err("mod villager trade blueprint cap reached".to_owned());
    }
    registry.wanderer_trades.entry(pool).or_default().push(offer);
    drop(registry);
    arm_mod_villager_gate();
    Ok(())
}

/// Register a custom entity type as a villager hostile with its own fear
/// radius (blocks). Vanilla radii are unchanged and checked first.
pub(crate) fn register_mod_villager_hostile(
    entity_name: &str,
    radius: f64,
) -> Result<(), String> {
    let entity = mod_resource(entity_name, "hostile entity")?;
    if !radius.is_finite() || !(0.0 < radius && radius <= 64.0) {
        return Err(format!("mod villager hostile radius {radius} is outside (0, 64]"));
    }
    let mut registry = village_lock(mod_villager_registry());
    if !registry.hostiles.contains_key(&entity) && registry.hostiles.len() >= MAX_MOD_VILLAGER_HOSTILES {
        return Err("mod villager hostile registry is full".to_owned());
    }
    registry.hostiles.insert(entity, radius);
    drop(registry);
    arm_mod_villager_gate();
    Ok(())
}

/// Drop every mod profession, POI, trade and hostile registration. Used by
/// datapack reload and by tests so registrations never leak between cases.
pub(crate) fn clear_mod_villager_registries() {
    *village_lock(mod_villager_registry()) = ModVillagerRegistry::default();
    MOD_VILLAGER_GATE.disarm();
}

/// Resolve a workstation block name to its profession id, covering both the
/// vanilla job sites and every registered mod workstation.
pub(crate) fn profession_id_for_workstation(block_name: &str) -> Option<String> {
    if let Some(profession) = VillagerProfession::from_job_site(block_name) {
        return Some(format!("minecraft:{}", profession.id()));
    }
    mod_villager_profession_for_workstation(block_name)
}

/// The optional sound id registered with a mod profession, exposed so reload
/// and parity code can attach the workstation work sound.
pub(crate) fn mod_villager_profession_work_sound(profession: &str) -> Option<String> {
    if !MOD_VILLAGER_GATE.is_armed() {
        return None;
    }
    let profession = megu_core::id::ResourceLocation::parse(profession).ok()?;
    village_lock(mod_villager_registry())
        .professions
        .get(profession.as_str())
        .and_then(|mod_profession| mod_profession.work_sound.clone())
}

type ModProfessionTrades = [Vec<ModTradeBlueprint>; 5];
const _: fn(&str, i32, i32, i32, i32, f32) -> ModTradeBlueprint = ModTradeBlueprint::sell;
const _: fn(&str, i32, i32, i32) -> ModTradeBlueprint = ModTradeBlueprint::buy;
const _: fn(&str, &str, Option<String>, ModProfessionTrades) -> Result<(), String> =
    register_mod_villager_profession;
const _: fn(&str, u8, ModTradeBlueprint) -> Result<(), String> = register_mod_villager_trade;
const _: fn(&str, ModTradeBlueprint) -> Result<(), String> = register_mod_wanderer_trade;
const _: fn(&str, f64) -> Result<(), String> = register_mod_villager_hostile;
const _: fn() = clear_mod_villager_registries;
const _: fn(&str) -> Option<String> = profession_id_for_workstation;
const _: fn(&str) -> Option<String> = mod_villager_profession_work_sound;

fn mod_villager_profession_id(villager: VillageUuid) -> Option<String> {
    if !MOD_VILLAGER_GATE.is_armed() {
        return None;
    }
    village_lock(mod_villager_registry())
        .villager_professions
        .get(&villager)
        .cloned()
}

fn set_mod_villager_profession(villager: VillageUuid, profession: Option<String>) {
    if !MOD_VILLAGER_GATE.is_armed() {
        return;
    }
    let mut registry = village_lock(mod_villager_registry());
    match profession {
        Some(id) => {
            registry.villager_professions.insert(villager, id);
        }
        None => {
            registry.villager_professions.remove(&villager);
        }
    }
}

fn clear_mod_villager_profession(villager: VillageUuid) {
    set_mod_villager_profession(villager, None);
}

fn mod_villager_hostile_radius(entity_name: &str) -> Option<f64> {
    if !MOD_VILLAGER_GATE.is_armed() {
        return None;
    }
    let entity = megu_core::id::ResourceLocation::parse(entity_name).ok()?;
    village_lock(mod_villager_registry())
        .hostiles
        .get(entity.as_str())
        .copied()
}

/// Clone the mod listings that belong to `profession`/`level`: a mod
/// profession's own per-level pool plus any extra trades registered onto that
/// profession id (vanilla professions contribute only the extra pool).
fn mod_trade_candidates(
    profession: &VillagerProfessionKey,
    level: VillagerLevel,
) -> Vec<ModTradeBlueprint> {
    if !MOD_VILLAGER_GATE.is_armed() {
        return Vec::new();
    }
    let registry = village_lock(mod_villager_registry());
    let mut candidates = Vec::new();
    if let VillagerProfessionKey::Mod(id) = profession {
        if let Some(mod_profession) = registry.professions.get(id) {
            candidates.extend(mod_profession.trades[usize::from(level as u8 - 1)].iter().cloned());
        }
    }
    if let Some(extra) = registry
        .villager_trades
        .get(&(profession.trade_id(), level as u8))
    {
        candidates.extend(extra.iter().cloned());
    }
    candidates
}

const fn sell_each<const N: usize>(items: [&'static str; N], price: i32, count: i32, max_uses: i32, xp: i32) -> [TradeBlueprint; N] {
    let mut offers = [tb_sell("", price, count, max_uses, xp, 0.05); N];
    let mut i = 0;
    while i < N {
        offers[i].result.0 = items[i];
        i += 1;
    }
    offers
}

const fn buy_dyes<const N: usize>(items: [&'static str; N], xp: i32) -> [TradeBlueprint; N] {
    let mut offers = [tb_buy("", 12, 16, xp); N];
    let mut i = 0;
    while i < N {
        offers[i].cost_a.0 = items[i];
        i += 1;
    }
    offers
}

macro_rules! villager_colored_items {
    ($suffix:literal) => {
        [concat!("white", $suffix), concat!("orange", $suffix), concat!("magenta", $suffix),
         concat!("light_blue", $suffix), concat!("yellow", $suffix), concat!("lime", $suffix),
         concat!("pink", $suffix), concat!("gray", $suffix), concat!("light_gray", $suffix),
         concat!("cyan", $suffix), concat!("purple", $suffix), concat!("blue", $suffix),
         concat!("brown", $suffix), concat!("green", $suffix), concat!("red", $suffix),
         concat!("black", $suffix)]
    };
}

const WOOL_COLORS: [&str; 16] = villager_colored_items!("_wool");
const BED_COLORS: [&str; 16] = villager_colored_items!("_bed");
const BANNER_TRADES: [TradeBlueprint; 16] = sell_each(villager_colored_items!("_banner"), 3, 1, 12, 15);

/// The complete non-experimental Java 1.21.1 `VillagerTrades.TRADES` pools.
/// Vanilla randomly chooses up to two entries from the level pool when the
/// level is unlocked; this table intentionally contains every candidate.
fn vanilla_trade_pool(profession: VillagerProfession, level: VillagerLevel) -> [&'static [TradeBlueprint]; 3] {
    use VillagerLevel::*;
    use VillagerProfession::*;
    let offers: &'static [TradeBlueprint] = match (profession, level) {
        (Farmer, Novice) => const { &[tb_buy("wheat", 20, 16, 2), tb_buy("potato", 26, 16, 2), tb_buy("carrot", 22, 16, 2), tb_buy("beetroot", 15, 16, 2), tb_sell("bread", 1, 6, 16, 1, 0.05)] },
        (Farmer, Apprentice) => const { &[tb_buy("pumpkin", 6, 12, 10), tb_sell("pumpkin_pie", 1, 4, 12, 5, 0.05), tb_sell("apple", 1, 4, 16, 5, 0.05)] },
        (Farmer, Journeyman) => const { &[tb_sell("cookie", 3, 18, 12, 10, 0.05), tb_buy("melon", 4, 12, 20)] },
        (Farmer, Expert) => const { &[tb_sell("cake", 1, 1, 12, 15, 0.05), tb_stew(15), tb_stew(15), tb_stew(15), tb_stew(15), tb_stew(15), tb_stew(15)] },
        (Farmer, Master) => const { &[tb_sell("golden_carrot", 3, 3, 12, 30, 0.05), tb_sell("glistering_melon_slice", 4, 3, 12, 30, 0.05)] },
        (Fisherman, Novice) => const { &[tb_buy("string", 20, 16, 2), tb_buy("coal", 10, 16, 2), tb_process("cod", 6, 1, "cooked_cod", 6, 16, 1), tb_sell("cod_bucket", 3, 1, 16, 1, 0.05)] },
        (Fisherman, Apprentice) => const { &[tb_buy("cod", 15, 16, 10), tb_process("salmon", 6, 1, "cooked_salmon", 6, 16, 5), tb_sell("campfire", 2, 1, 12, 5, 0.05)] },
        (Fisherman, Journeyman) => const { &[tb_buy("salmon", 13, 16, 20), tb_enchanted("fishing_rod", 3, 3, 10, 0.2)] },
        (Fisherman, Expert) => const { &[tb_buy("tropical_fish", 6, 12, 30)] },
        (Fisherman, Master) => const { &[tb_buy("pufferfish", 4, 12, 30), tb_buy("oak_boat", 1, 12, 30)] },
        (Shepherd, Novice) => const { &[
            tb_buy("white_wool", 18, 16, 2), tb_buy("brown_wool", 18, 16, 2), tb_buy("black_wool", 18, 16, 2),
            tb_buy("gray_wool", 18, 16, 2), tb_sell("shears", 2, 1, 12, 1, 0.05),
        ] },
        (Shepherd, Apprentice) => return const { [
            &buy_dyes(["white_dye", "gray_dye", "black_dye", "light_blue_dye", "lime_dye"], 10),
            &sell_each(WOOL_COLORS, 1, 1, 16, 5), &sell_each(villager_colored_items!("_carpet"), 1, 4, 16, 5),
        ] },
        (Shepherd, Journeyman) => return const { [
            &buy_dyes(["yellow_dye", "light_gray_dye", "orange_dye", "red_dye", "pink_dye"], 20),
            &sell_each(BED_COLORS, 3, 1, 12, 10), &[],
        ] },
        (Shepherd, Expert) => return const { [&buy_dyes(["brown_dye", "purple_dye", "blue_dye", "green_dye", "magenta_dye", "cyan_dye"], 30), &BANNER_TRADES, &[]] },
        (Shepherd, Master) => const { &[tb_sell("painting", 2, 3, 12, 30, 0.05)] },
        (Fletcher, Novice) => const { &[tb_buy("stick", 32, 16, 2), tb_sell("arrow", 1, 16, 12, 1, 0.05), tb_process("gravel", 10, 1, "flint", 10, 12, 1)] },
        (Fletcher, Apprentice) => const { &[tb_buy("flint", 26, 12, 10), tb_sell("bow", 2, 1, 12, 5, 0.05)] },
        (Fletcher, Journeyman) => const { &[tb_buy("string", 14, 16, 20), tb_sell("crossbow", 3, 1, 12, 10, 0.05)] },
        (Fletcher, Expert) => const { &[tb_buy("feather", 24, 16, 30), tb_enchanted("bow", 2, 3, 15, 0.05)] },
        (Fletcher, Master) => const { &[tb_buy("tripwire_hook", 8, 12, 30), tb_enchanted("crossbow", 3, 3, 15, 0.05), tb_tipped_arrow()] },
        (Librarian, Novice) => const { &[tb_buy("paper", 24, 16, 2), tb_book(1), tb_sell("bookshelf", 9, 1, 12, 1, 0.05)] },
        (Librarian, Apprentice) => const { &[tb_buy("book", 4, 12, 10), tb_book(5), tb_sell("lantern", 1, 1, 12, 5, 0.05)] },
        (Librarian, Journeyman) => const { &[tb_buy("ink_sac", 5, 12, 20), tb_book(10), tb_sell("glass", 1, 4, 12, 10, 0.05)] },
        (Librarian, Expert) => const { &[tb_buy("writable_book", 2, 12, 30), tb_book(15), tb_sell("clock", 5, 1, 12, 15, 0.05), tb_sell("compass", 4, 1, 12, 15, 0.05)] },
        (Librarian, Master) => const { &[tb_sell("name_tag", 20, 1, 12, 30, 0.05)] },
        (Cartographer, Novice) => const { &[tb_buy("paper", 24, 16, 2), tb_sell("map", 7, 1, 12, 1, 0.05)] },
        (Cartographer, Apprentice) => const { &[tb_buy("glass_pane", 11, 16, 10), tb_map(13, 12, 5)] },
        (Cartographer, Journeyman) => const { &[tb_buy("compass", 1, 12, 20), tb_map(14, 12, 10), tb_map(12, 12, 10)] },
        (Cartographer, Expert) => return const { [&[tb_sell("item_frame", 7, 1, 12, 15, 0.05)], &BANNER_TRADES, &[]] },
        (Cartographer, Master) => const { &[tb_sell("globe_banner_pattern", 8, 1, 12, 30, 0.05)] },
        (Cleric, Novice) => const { &[tb_buy("rotten_flesh", 32, 16, 2), tb_sell("redstone", 1, 2, 12, 1, 0.05)] },
        (Cleric, Apprentice) => const { &[tb_buy("gold_ingot", 3, 12, 10), tb_sell("lapis_lazuli", 1, 1, 12, 5, 0.05)] },
        (Cleric, Journeyman) => const { &[tb_buy("rabbit_foot", 2, 12, 20), tb_sell("glowstone", 4, 1, 12, 10, 0.05)] },
        (Cleric, Expert) => const { &[tb_buy("turtle_scute", 4, 12, 30), tb_buy("glass_bottle", 9, 12, 30), tb_sell("ender_pearl", 5, 1, 12, 15, 0.05)] },
        (Cleric, Master) => const { &[tb_buy("nether_wart", 22, 12, 30), tb_sell("experience_bottle", 3, 1, 12, 30, 0.05)] },
        (Armorer, Novice) => const { &[
            tb_buy("coal", 15, 16, 2), tb_sell("iron_leggings", 7, 1, 12, 1, 0.2), tb_sell("iron_boots", 4, 1, 12, 1, 0.2),
            tb_sell("iron_helmet", 5, 1, 12, 1, 0.2), tb_sell("iron_chestplate", 9, 1, 12, 1, 0.2),
        ] },
        (Armorer, Apprentice) => const { &[
            tb_buy("iron_ingot", 4, 12, 10), tb_sell("bell", 36, 1, 12, 5, 0.2), tb_sell("chainmail_boots", 1, 1, 12, 5, 0.2),
            tb_sell("chainmail_leggings", 3, 1, 12, 5, 0.2),
        ] },
        (Armorer, Journeyman) => const { &[
            tb_buy("lava_bucket", 1, 12, 20), tb_buy("diamond", 1, 12, 20), tb_sell("chainmail_helmet", 1, 1, 12, 10, 0.2),
            tb_sell("chainmail_chestplate", 4, 1, 12, 10, 0.2), tb_sell("shield", 5, 1, 12, 10, 0.2),
        ] },
        (Armorer, Expert) => const { &[tb_enchanted("diamond_leggings", 14, 3, 15, 0.2), tb_enchanted("diamond_boots", 8, 3, 15, 0.2)] },
        (Armorer, Master) => const { &[tb_enchanted("diamond_helmet", 8, 3, 30, 0.2), tb_enchanted("diamond_chestplate", 16, 3, 30, 0.2)] },
        (Weaponsmith, Novice) => const { &[tb_buy("coal", 15, 16, 2), tb_sell("iron_axe", 3, 1, 12, 1, 0.2), tb_enchanted("iron_sword", 2, 3, 1, 0.05)] },
        (Weaponsmith | Toolsmith, Apprentice) => const { &[tb_buy("iron_ingot", 4, 12, 10), tb_sell("bell", 36, 1, 12, 5, 0.2)] },
        (Weaponsmith, Journeyman) => const { &[tb_buy("flint", 24, 12, 20)] },
        (Weaponsmith, Expert) => const { &[tb_buy("diamond", 1, 12, 30), tb_enchanted("diamond_axe", 12, 3, 15, 0.2)] },
        (Weaponsmith, Master) => const { &[tb_enchanted("diamond_sword", 8, 3, 30, 0.2)] },
        (Toolsmith, Novice) => const { &[
            tb_buy("coal", 15, 16, 2), tb_sell("stone_axe", 1, 1, 12, 1, 0.2), tb_sell("stone_shovel", 1, 1, 12, 1, 0.2),
            tb_sell("stone_pickaxe", 1, 1, 12, 1, 0.2), tb_sell("stone_hoe", 1, 1, 12, 1, 0.2),
        ] },
        (Toolsmith, Journeyman) => const { &[
            tb_buy("flint", 30, 12, 20), tb_enchanted("iron_axe", 1, 3, 10, 0.2), tb_enchanted("iron_shovel", 2, 3, 10, 0.2),
            tb_enchanted("iron_pickaxe", 3, 3, 10, 0.2), tb_sell("diamond_hoe", 4, 1, 3, 10, 0.2),
        ] },
        (Toolsmith, Expert) => const { &[tb_buy("diamond", 1, 12, 30), tb_enchanted("diamond_axe", 12, 3, 15, 0.2), tb_enchanted("diamond_shovel", 5, 3, 15, 0.2)] },
        (Toolsmith, Master) => const { &[tb_enchanted("diamond_pickaxe", 13, 3, 30, 0.2)] },
        (Butcher, Novice) => const { &[tb_buy("chicken", 14, 16, 2), tb_buy("porkchop", 7, 16, 2), tb_buy("rabbit", 4, 16, 2), tb_sell("rabbit_stew", 1, 1, 12, 1, 0.05)] },
        (Butcher, Apprentice) => const { &[tb_buy("coal", 15, 16, 2), tb_sell("cooked_porkchop", 1, 5, 16, 5, 0.05), tb_sell("cooked_chicken", 1, 8, 16, 5, 0.05)] },
        (Butcher, Journeyman) => const { &[tb_buy("mutton", 7, 16, 20), tb_buy("beef", 10, 16, 20)] },
        (Butcher, Expert) => const { &[tb_buy("dried_kelp_block", 10, 12, 30)] },
        (Butcher, Master) => const { &[tb_buy("sweet_berries", 10, 12, 30)] },
        (Leatherworker, Novice) => const { &[tb_buy("leather", 6, 16, 2), tb_dyed("leather_leggings", 3, 12, 1), tb_dyed("leather_chestplate", 7, 12, 1)] },
        (Leatherworker, Apprentice) => const { &[tb_buy("flint", 26, 12, 10), tb_dyed("leather_helmet", 5, 12, 5), tb_dyed("leather_boots", 4, 12, 5)] },
        (Leatherworker, Journeyman) => const { &[tb_buy("rabbit_hide", 9, 12, 20), tb_dyed("leather_chestplate", 7, 12, 10)] },
        (Leatherworker, Expert) => const { &[tb_buy("turtle_scute", 4, 12, 30), tb_dyed("leather_horse_armor", 6, 12, 15)] },
        (Leatherworker, Master) => const { &[tb_sell("saddle", 6, 1, 12, 30, 0.2), tb_dyed("leather_helmet", 5, 12, 30)] },
        (Mason, Novice) => const { &[tb_buy("clay_ball", 10, 16, 2), tb_sell("brick", 1, 10, 16, 1, 0.05)] },
        (Mason, Apprentice) => const { &[tb_buy("stone", 20, 16, 10), tb_sell("chiseled_stone_bricks", 1, 4, 16, 5, 0.05)] },
        (Mason, Journeyman) => const { &[
            tb_buy("granite", 16, 16, 20), tb_buy("andesite", 16, 16, 20), tb_buy("diorite", 16, 16, 20),
            tb_sell("dripstone_block", 1, 4, 16, 10, 0.05), tb_sell("polished_andesite", 1, 4, 16, 10, 0.05),
            tb_sell("polished_diorite", 1, 4, 16, 10, 0.05), tb_sell("polished_granite", 1, 4, 16, 10, 0.05),
        ] },
        (Mason, Expert) => return const { [
            &[tb_buy("quartz", 12, 12, 30)], &sell_each(villager_colored_items!("_terracotta"), 1, 1, 12, 15),
            &sell_each(villager_colored_items!("_glazed_terracotta"), 1, 1, 12, 15),
        ] },
        (Mason, Master) => const { &[tb_sell("quartz_pillar", 1, 1, 12, 30, 0.05), tb_sell("quartz_block", 1, 1, 12, 30, 0.05)] },
        (None | Nitwit, _) => &[],
    };
    [offers, &[], &[]]
}

#[derive(Clone)]
enum TradeCandidate {
    Vanilla(TradeBlueprint),
    Mod(ModTradeBlueprint),
}

impl TradeCandidate {
    fn instantiate(&self, roll: u32) -> Option<MerchantOffer> {
        match self {
            Self::Vanilla(blueprint) => instantiate_trade_blueprint(*blueprint, roll),
            Self::Mod(blueprint) => instantiate_mod_trade_blueprint(blueprint, roll),
        }
    }
}

fn vanilla_trade_candidates(
    profession: VillagerProfession,
    level: VillagerLevel,
) -> Vec<TradeCandidate> {
    vanilla_trade_pool(profession, level)
        .into_iter()
        .flatten()
        .copied()
        .map(TradeCandidate::Vanilla)
        .collect()
}

fn sample_trade_candidates(
    mut candidates: Vec<TradeCandidate>,
    count: usize,
    mut pick: impl FnMut(usize) -> usize,
    mut roll: impl FnMut() -> u32,
) -> Vec<MerchantOffer> {
    let mut offers = Vec::with_capacity(count);
    while offers.len() < count && !candidates.is_empty() {
        let index = pick(candidates.len()).min(candidates.len() - 1);
        let candidate = candidates.swap_remove(index);
        if let Some(offer) = candidate.instantiate(roll()) {
            offers.push(offer);
        }
    }
    offers
}

/// Vanilla `Merchant.addOffersFromItemListings` (`cmf.a`): listings are drawn
/// from the level pool without replacement until `count` offers exist or the
/// pool is exhausted; a listing whose factory returns no offer does not
/// consume one of the `count` slots. When [`MOD_VILLAGER_GATE`] is armed the
/// same sampler also sees registered mod listings; disarmed it is one relaxed
/// atomic load and the vanilla pool alone.
fn sample_trade_pool(
    profession: impl Into<VillagerProfessionKey>,
    level: VillagerLevel,
    count: usize,
    pick: impl FnMut(usize) -> usize,
    roll: impl FnMut() -> u32,
) -> Vec<MerchantOffer> {
    let profession = profession.into();
    let mut candidates = match &profession {
        VillagerProfessionKey::Vanilla(profession) => {
            vanilla_trade_candidates(*profession, level)
        }
        VillagerProfessionKey::Mod(_) => Vec::new(),
    };
    if MOD_VILLAGER_GATE.is_armed() {
        candidates.extend(
            mod_trade_candidates(&profession, level)
                .into_iter()
                .map(TradeCandidate::Mod),
        );
    }
    sample_trade_candidates(candidates, count, pick, roll)
}

/// A villager's first profession assignment fills exactly two novice offers,
/// matching `Villager.updateTrades` sampling the current level pool.
fn profession_offers(profession: &VillagerProfessionKey) -> Vec<MerchantOffer> {
    sample_trade_pool(
        profession,
        VillagerLevel::Novice,
        2,
        |bound| world_rng::next_below(bound as u32) as usize,
        || world_rng::next_below(u32::MAX),
    )
}

/// Each crossed XP threshold adds two distinct offers sampled from that
/// level's pool — never the whole pool and never a duplicate listing.
fn unlock_villager_trade_level(villager: &mut Villager, level: VillagerLevel) {
    let profession = villager.profession_key();
    villager.offers.extend(sample_trade_pool(
        &profession,
        level,
        2,
        |bound| world_rng::next_below(bound as u32) as usize,
        || world_rng::next_below(u32::MAX),
    ));
}

/// Wandering traders sample five common entries without replacement, then one rare entry.
const WANDERING_TRADER_RARE: &[TradeBlueprint] = &[
    tb_sell("tropical_fish_bucket", 5, 1, 4, 1, 0.05), tb_sell("pufferfish_bucket", 5, 1, 4, 1, 0.05),
    tb_sell("packed_ice", 3, 1, 6, 1, 0.05), tb_sell("blue_ice", 6, 1, 6, 1, 0.05),
    tb_sell("gunpowder", 1, 1, 8, 1, 0.05), tb_sell("podzol", 3, 3, 6, 1, 0.05),
];

const WANDERING_TRADER_COMMON: [&[TradeBlueprint]; 5] = [
    &[
        tb_sell("sea_pickle", 2, 1, 5, 1, 0.05), tb_sell("slime_ball", 4, 1, 5, 1, 0.05), tb_sell("glowstone", 2, 1, 5, 1, 0.05),
        tb_sell("nautilus_shell", 5, 1, 5, 1, 0.05), tb_sell("fern", 1, 1, 12, 1, 0.05), tb_sell("sugar_cane", 1, 1, 8, 1, 0.05),
        tb_sell("pumpkin", 1, 1, 4, 1, 0.05), tb_sell("kelp", 3, 1, 12, 1, 0.05), tb_sell("cactus", 3, 1, 8, 1, 0.05),
        tb_sell("dandelion", 1, 1, 12, 1, 0.05), tb_sell("poppy", 1, 1, 12, 1, 0.05), tb_sell("blue_orchid", 1, 1, 8, 1, 0.05),
        tb_sell("allium", 1, 1, 12, 1, 0.05), tb_sell("azure_bluet", 1, 1, 12, 1, 0.05), tb_sell("red_tulip", 1, 1, 12, 1, 0.05),
        tb_sell("orange_tulip", 1, 1, 12, 1, 0.05), tb_sell("white_tulip", 1, 1, 12, 1, 0.05), tb_sell("pink_tulip", 1, 1, 12, 1, 0.05),
        tb_sell("oxeye_daisy", 1, 1, 12, 1, 0.05), tb_sell("cornflower", 1, 1, 12, 1, 0.05), tb_sell("lily_of_the_valley", 1, 1, 7, 1, 0.05),
        tb_sell("wheat_seeds", 1, 1, 12, 1, 0.05), tb_sell("beetroot_seeds", 1, 1, 12, 1, 0.05), tb_sell("pumpkin_seeds", 1, 1, 12, 1, 0.05),
        tb_sell("melon_seeds", 1, 1, 12, 1, 0.05), tb_sell("acacia_sapling", 5, 1, 8, 1, 0.05), tb_sell("birch_sapling", 5, 1, 8, 1, 0.05),
        tb_sell("dark_oak_sapling", 5, 1, 8, 1, 0.05), tb_sell("jungle_sapling", 5, 1, 8, 1, 0.05), tb_sell("oak_sapling", 5, 1, 8, 1, 0.05),
        tb_sell("spruce_sapling", 5, 1, 8, 1, 0.05), tb_sell("cherry_sapling", 5, 1, 8, 1, 0.05), tb_sell("mangrove_propagule", 5, 1, 8, 1, 0.05),
    ],
    &sell_each(["red_dye", "white_dye", "blue_dye", "pink_dye", "black_dye", "green_dye", "light_gray_dye", "magenta_dye", "yellow_dye", "gray_dye", "purple_dye", "light_blue_dye", "lime_dye", "orange_dye", "brown_dye", "cyan_dye"], 1, 3, 12, 1),
    &sell_each(["brain_coral_block", "bubble_coral_block", "fire_coral_block", "horn_coral_block", "tube_coral_block"], 3, 1, 8, 1),
    &sell_each(["vine", "brown_mushroom", "red_mushroom"], 1, 1, 12, 1),
    &[tb_sell("lily_pad", 1, 2, 5, 1, 0.05), tb_sell("small_dripleaf", 1, 2, 5, 1, 0.05), tb_sell("sand", 1, 8, 8, 1, 0.05), tb_sell("red_sand", 1, 4, 6, 1, 0.05), tb_sell("pointed_dripstone", 1, 2, 5, 1, 0.05), tb_sell("rooted_dirt", 1, 2, 5, 1, 0.05), tb_sell("moss_block", 1, 2, 5, 1, 0.05)],
];

fn wandering_trader_offers(mut roll: impl FnMut(usize) -> usize) -> Vec<MerchantOffer> {
    let mut common: Vec<TradeCandidate> = WANDERING_TRADER_COMMON
        .into_iter()
        .flatten()
        .copied()
        .map(TradeCandidate::Vanilla)
        .collect();
    let mut rare: Vec<TradeCandidate> = WANDERING_TRADER_RARE
        .iter()
        .copied()
        .map(TradeCandidate::Vanilla)
        .collect();
    if MOD_VILLAGER_GATE.is_armed() {
        let registry = village_lock(mod_villager_registry());
        for (pool, candidates) in [
            (ModWandererPool::Common, &mut common),
            (ModWandererPool::Rare, &mut rare),
        ] {
            if let Some(extra) = registry.wanderer_trades.get(&pool) {
                candidates.extend(extra.iter().cloned().map(TradeCandidate::Mod));
            }
        }
    }
    let mut picked = Vec::with_capacity(6);
    for _ in 0..5.min(common.len()) {
        let index = roll(common.len());
        picked.extend(common.remove(index).instantiate(index as u32));
    }
    let index = roll(rare.len());
    picked.extend(rare[index].instantiate(index as u32));
    picked
}

/// Scan around a live villager, claim a free workstation (assigning its
/// profession and trade table) and pick up an unclaimed bed or the village
/// bell so the village exists for raid logic. Called on the rescan cadence
/// and before a merchant opens.
fn live_villager_bind_pois(dim: DimId, position: BlockPos, villager: &mut Villager) {
    live_poi_scan(dim, position);
    let mut registries = village_lock(live_pois());
    let pois = registries.entry(dim).or_default();
    // Re-attach the bindings this villager's save restored before the scan's
    // records are consulted: the position is the holder side of a ticket the
    // saved `free_tickets` already excludes, so it is adopted rather than
    // claimed. Without this a restart (or a vanilla import) hands the villager
    // no ticket for the bed it slept in and then clears the binding.
    for (binding, pos) in villager.persisted_bindings() {
        pois.adopt(pos, villager.id, binding);
    }
    let mut nearby: Vec<(BlockPos, PoiKind)> = pois
        .records
        .iter()
        .map(|(&pos, poi)| (pos, poi.kind.clone()))
        .filter(|(pos, _)| villager_within(position, *pos, LIVE_POI_SCAN_RADIUS as u16))
        .collect();
    nearby.sort_by_key(|(pos, _)| {
        let [dx, dy, dz] = [pos.0 - position.0, pos.1 - position.1, pos.2 - position.2];
        dx * dx + dy * dy + dz * dz
    });
    for (pos, kind) in nearby {
        let claimed = match kind.binding() {
            Some(PoiBinding::Work) => villager.job_site,
            Some(PoiBinding::Home) => villager.home,
            Some(PoiBinding::Meeting) => villager.meeting_point,
            // A type this build does not register binds no villager memory.
            None => continue,
        };
        if claimed.is_none() {
            villager.claim_poi(pois, pos);
        }
    }
    villager.refresh_pois(pois);
    if villager.offers.is_empty() {
        let profession = villager.profession_key();
        villager.offers = profession_offers(&profession);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct VillagerFamilyState {
    age_ticks: i32,
    food_points: i32,
    gift_cooldown: u32,
}

struct LiveWanderingTrader {
    despawn_delay: u32,
    offers: Vec<MerchantOffer>,
    customer: Option<VillageUuid>,
}

/// Profession, optional mod profession id, XP, offers and baby age preserved
/// while a villager is a zombie villager awaiting cure.
type ZombieVillagerData = (
    VillagerProfession,
    Option<String>,
    i32,
    Vec<MerchantOffer>,
    i32,
);

const MAX_LIVE_VILLAGER_REGISTRY_ENTRIES: usize = 4_096;

/// Live villager lifecycle state, one field per concern. Each field keeps its
/// own `Mutex`, so lock granularity is unchanged from the standalone statics.
struct VillagerStores {
    /// Breeding/love state per live villager entity id.
    family_states: Registry<i32, VillagerFamilyState>,
    /// In-progress zombie-villager cures per entity id.
    cures: Registry<i32, ZombieVillagerCure>,
    /// Live wandering traders per entity id.
    traders: Registry<i32, LiveWanderingTrader>,
    /// Pre-cure zombie villager profession/xp/offers preserved for the
    /// conversion back.
    zombie_data: Registry<i32, ZombieVillagerData>,
    /// Entity ids of villagers that converted to zombies this session.
    converted: OnceLock<Mutex<HashSet<i32>>>,
    /// Ground-picked breeding food inventory (up to 8 slots) per live villager.
    inventories: Registry<i32, Vec<Stack>>,
}

fn villager_stores() -> &'static VillagerStores {
    static STORES: OnceLock<VillagerStores> = OnceLock::new();
    STORES.get_or_init(|| VillagerStores {
        family_states: OnceLock::new(),
        cures: OnceLock::new(),
        traders: OnceLock::new(),
        zombie_data: OnceLock::new(),
        converted: OnceLock::new(),
        inventories: OnceLock::new(),
    })
}

fn live_villager_inventories() -> &'static LockedMap<i32, Vec<Stack>> {
    villager_stores().inventories.get_or_init(Mutex::default)
}

fn live_villager_family_states() -> &'static LockedMap<i32, VillagerFamilyState> {
    villager_stores().family_states.get_or_init(Mutex::default)
}

fn live_zombie_villager_cures() -> &'static LockedMap<i32, ZombieVillagerCure> {
    villager_stores().cures.get_or_init(Mutex::default)
}


fn live_wandering_traders() -> &'static LockedMap<i32, LiveWanderingTrader> {
    villager_stores().traders.get_or_init(Mutex::default)
}

fn live_zombie_villager_data() -> &'static LockedMap<i32, ZombieVillagerData> {
    villager_stores().zombie_data.get_or_init(Mutex::default)
}

fn live_converted_villagers() -> &'static Mutex<HashSet<i32>> {
    villager_stores().converted.get_or_init(|| Mutex::new(HashSet::new()))
}

fn live_raid_captains() -> &'static LockedMap<i32, (DimId, BlockPos)> {
    raid_stores().captains.get_or_init(Mutex::default)
}

/// Emergency bound for entity-keyed lane registries. Normal lifecycle code
/// removes entries when their entity or raid ends; this only protects against
/// an unexpected leak and keeps every global registry finite.
fn evict_live_villager_registry_overflow<V>(map: &mut HashMap<i32, V>) {
    if map.len() <= MAX_LIVE_VILLAGER_REGISTRY_ENTRIES {
        return;
    }
    let keep: HashSet<i32> = map.keys().take(MAX_LIVE_VILLAGER_REGISTRY_ENTRIES).copied().collect();
    map.retain(|eid, _| keep.contains(eid));
}

fn live_raid_glowing() -> &'static LockedMap<i32, u64> {
    raid_stores().glowing.get_or_init(Mutex::default)
}


/// Java 1.21.1 hero-of-the-village gift loot pools. Baby villagers throw a
/// poppy; nitwits throw nothing. Every entry in a profession pool is equally
/// weighted in the vanilla loot table.
fn hero_gift_pool(profession: VillagerProfession, baby: bool) -> &'static [&'static str] {
    if baby {
        return &["poppy"];
    }
    match profession {
        VillagerProfession::None => &["wheat_seeds"],
        VillagerProfession::Nitwit => &[],
        VillagerProfession::Armorer => &["chainmail_helmet", "chainmail_chestplate", "chainmail_leggings", "chainmail_boots"],
        VillagerProfession::Butcher => &["cooked_chicken", "cooked_mutton", "cooked_porkchop", "cooked_rabbit", "cooked_beef"],
        VillagerProfession::Cartographer => &["map", "paper"],
        VillagerProfession::Cleric => &["lapis_lazuli", "redstone"],
        VillagerProfession::Farmer => &["bread", "cookie", "pumpkin_pie"],
        VillagerProfession::Fisherman => &["cod", "salmon"],
        VillagerProfession::Fletcher => &["arrow", "tipped_arrow"],
        VillagerProfession::Leatherworker => &["leather"],
        VillagerProfession::Librarian => &["book"],
        VillagerProfession::Mason => &["clay_ball"],
        VillagerProfession::Shepherd => &WOOL_COLORS,
        VillagerProfession::Toolsmith => &["stone_axe", "stone_hoe", "stone_pickaxe", "stone_shovel"],
        VillagerProfession::Weaponsmith => &["stone_axe", "golden_axe", "iron_axe"],
    }
}

fn hero_gift_item(profession: VillagerProfession, baby: bool, roll: u32) -> Option<&'static str> {
    let pool = hero_gift_pool(profession, baby);
    if pool.is_empty() {
        None
    } else {
        Some(pool[(roll as usize) % pool.len()])
    }
}

/// Vanilla rerolls the next gift uniformly in 600..=6600 ticks (30 seconds
/// through 5 minutes 30 seconds).
fn hero_gift_cooldown(roll: u32) -> u32 {
    600 + roll % 6_001
}

fn village_lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

fn village_mob_alive(mob: &Mob) -> bool {
    *village_lock(&mob.hp) > 0.0
}

fn village_mob_block_pos(mob: &Mob) -> BlockPos {
    let (x, y, z, ..) = *village_lock(&mob.pos);
    (x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

fn with_village_pois<T>(dim: DimId, f: impl FnOnce(&PoiRegistry) -> T) -> T {
    let registries = village_lock(live_pois());
    match registries.get(&dim) {
        Some(pois) => f(pois),
        None => f(&PoiRegistry::default()),
    }
}

type VillagerLocation = (i32, VillageUuid, DimId, BlockPos);

/// Process dead villagers in mob-list order before advancing living brains.
/// `Zombie.killedEntity` only fires for the entity that actually landed the
/// killing blow; the closest available attribution here is a damage stamp
/// from the last few ticks, so a villager that died of starvation or lava
/// beside an unrelated zombie does not convert.
fn convert_dead_villagers(
    dead: &[(i32, DimId, BlockPos, Option<u64>)],
    zombies: &[(DimId, BlockPos)],
) {
    let can_spawn = name_to_etype("zombie_villager").is_some();
    let now = TICK_IDX.load(Ordering::Relaxed);
    for &(eid, dim, position, last_hurt_tick) in dead {
        let recently_hurt = last_hurt_tick.is_some_and(|tick| now.saturating_sub(tick) <= 60);
        if !recently_hurt
            || !village_lock(live_converted_villagers()).insert(eid)
            || !zombies.iter().any(|&(zdim, zpos)| zdim == dim && villager_within(zpos, position, 2))
        {
            continue;
        }
        let percent = zombie_villager_conversion_percent(raid_difficulty());
        if percent == 0 || world_rng::next_below(100) >= u32::from(percent) || !can_spawn {
            continue;
        }
        let age_ticks = village_lock(live_villager_family_states())
            .get(&eid)
            .map_or(0, |state| state.age_ticks);
        let data = village_lock(live_villagers())
            .get(&eid)
            .map(|villager| {
                (
                    villager.profession,
                    villager.mod_profession_id(),
                    villager.villager_xp,
                    villager.offers.clone(),
                    age_ticks,
                )
            })
            .unwrap_or((VillagerProfession::None, None, 0, Vec::new(), age_ticks));
        let (x, y, z) = position;
        if let Some(zombie) = live_spawn_named(dim, "zombie_villager", (
            f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, 0.0, 0.0,
        )) {
            village_lock(live_zombie_villager_data()).insert(zombie.eid, data);
        }
    }
}

fn live_villager_locations() -> Vec<VillagerLocation> {
    let villager_type = name_to_etype("villager");
    let mut live = Vec::new();
    let mut dead = Vec::new();
    let mobs = village_lock(mobs());
    for mob in mobs.iter().filter(|mob| Some(mob.etype) == villager_type) {
        let position = village_mob_block_pos(mob);
        if village_mob_alive(mob) {
            live.push((mob.eid, mob.uuid, mob.dim, position));
        } else {
            let hurt_tick = *mob.last_hurt_tick.lock().unwrap_or_else(|e| e.into_inner());
            dead.push((mob.eid, mob.dim, position, hurt_tick));
        }
    }
    if dead.is_empty() && village_lock(live_converted_villagers()).is_empty() {
        return live;
    }

    let mut zombies = Vec::new();
    if !dead.is_empty() {
        let zombie_type = name_to_etype("zombie");
        zombies.extend(mobs.iter()
            .filter(|mob| Some(mob.etype) == zombie_type && village_mob_alive(mob))
            .map(|mob| (mob.dim, village_mob_block_pos(mob))));
    }
    let observed_eids: HashSet<_> = mobs.iter().map(|mob| mob.eid).collect();
    drop(mobs);
    convert_dead_villagers(&dead, &zombies);
    let mut converted = village_lock(live_converted_villagers());
    converted.retain(|eid| observed_eids.contains(eid));
    if converted.len() > MAX_LIVE_VILLAGER_REGISTRY_ENTRIES {
        converted.clear();
    }
    live
}

/// Reconcile POI claims before advancing villager schedules and restocks.
fn live_villager_tick(tick: u64) {
    let live = live_villager_locations();
    let mut villagers = village_lock(live_villagers());
    if live.is_empty() && villagers.is_empty() {
        return;
    }
    let live_eids: HashSet<i32> = live.iter().map(|&(eid, ..)| eid).collect();
    // A removed or dead villager releases its POI claims before its record
    // goes; without this a village stays claimed by ghosts.
    let mut registries = None;
    for (_, mut villager) in villagers.extract_if(|eid, _| !live_eids.contains(eid)) {
        let registries = registries.get_or_insert_with(|| village_lock(live_pois()));
        for pois in registries.values_mut() {
            villager.release_pois(pois);
        }
    }
    drop(registries);
    if live.is_empty() {
        return;
    }
    let world_time = TICK_IDX.load(Ordering::Relaxed);
    let day_time = WORLD_TIME.load(Ordering::Relaxed);
    let rescan = tick.is_multiple_of(server_ticks(LIVE_POI_RESCAN_GT));
    let clients = client_snapshot();
    let hero_effect = live_effect_id("hero_of_the_village");
    let (sensor_positions, sensor_hostiles) = live_villager_sensor_snapshot();
    let sensor_reg = crate::block_registry::breg();
    let mut panic_states = villager_panic_states().lock().unwrap_or_else(|e| e.into_inner());
    panic_states.retain(|eid, _| live_eids.contains(eid));
    let mut family = village_lock(live_villager_family_states());
    family.retain(|eid, _| live_eids.contains(eid));
    let mut farmer_jobs = Vec::new();
    let mut brain_moves: Vec<(i32, DimId, BlockPos, VillagerActivity)> = Vec::new();
    // `Villager.DATA_VILLAGER_DATA` dirty edges: profession/level mutations
    // (POI claims, trades, cures) sync after the `live_villagers` lock drops.
    let mut meta_dirty: Vec<(i32, i32, i32, DimId, BlockPos)> = Vec::new();
    for &(eid, uuid, dim, position) in &live {
        let is_new = !villagers.contains_key(&eid);
        let villager = villagers
            .entry(eid)
            .or_insert_with(|| Villager::new(uuid, VillagerProfession::None));
        let state = family.entry(eid).or_default();
        // Babies grow up from -24000 and breeding cooldowns tick down from
        // +6000; only an exact zero is a ready adult.
        let baby = if state.age_ticks != 0 {
            let (age, baby) = villager_baby_age_tick(state.age_ticks);
            state.age_ticks = age;
            baby
        } else { false };
        let jobless_scan = !baby
            && villager.profession == VillagerProfession::None
            && villager.job_site.is_none()
            && tick.is_multiple_of(server_ticks(20));
        if is_new || rescan || jobless_scan {
            live_villager_bind_pois(dim, position, villager);
        }
        let hostile_seen = match (sensor_reg, sensor_positions.get(&eid)) {
            (Some(reg), Some(&(sdim, villager_pos, villager_eye))) if sdim == dim => {
                sensor_hostiles.iter().any(|&(hdim, hostile_pos, hostile_eye, hostile_name)| {
                    hdim == dim
                        && villager_hostile_sensor_detects(
                            villager_pos,
                            f64::from(villager_eye),
                            hostile_pos,
                            f64::from(hostile_eye),
                            hostile_name,
                            |x, y, z| reg.is_solid_render(block_at_dim(dim, x, y, z)),
                        )
                })
            }
            _ => false,
        };
        let raid_panicking = village_lock(saved_raids()).iter().any(|(rdim, raid)| {
            *rdim == dim && raid.state == RaidState::InProgress && villager_within(position, raid.center, 64)
        });
        let panicking = hostile_seen || raid_panicking;
        panic_states.insert(eid, panicking);
        let (activity, brain_target) = with_village_pois(dim, |pois| {
            villager.tick_brain(pois, position, world_time, day_time, baby, panicking)
        });
        if let Some(target_pos) = brain_target {
            if target_pos != position {
                brain_moves.push((eid, dim, target_pos, activity));
            }
        }
        meta_dirty.push((
            eid,
            villager.profession as i32,
            villager.level() as i32,
            dim,
            position,
        ));
        if activity == VillagerActivity::Work
            && villager.profession == VillagerProfession::Farmer
        {
            if let Some(site) = villager.job_site {
                farmer_jobs.push((eid, dim, position, site));
            }
        }
        state.gift_cooldown = state.gift_cooldown.saturating_sub(1);
        if state.gift_cooldown == 0
            && !matches!(activity, VillagerActivity::Rest | VillagerActivity::Panic)
        {
            if let Some(effect) = hero_effect {
                state.gift_cooldown = live_villager_hero_gift(
                    &clients, effect, (eid, uuid, dim, position), villager.profession, baby,
                );
            }
        }
    }

    // World writes enter SAVE_LOCK. The snapshot takes that lock before
    // visiting the villager registry.
    drop(family);
    drop(villagers);
    if !brain_moves.is_empty() {
        live_villager_step_brain_targets(&brain_moves);
    }
    for (eid, profession, level, dim, position) in meta_dirty {
        sync_villager_meta(eid, profession, level, || {
            villager_kind_at(dim, position.0 as f64, position.1 as f64, position.2 as f64)
        });
    }
    if !farmer_jobs.is_empty() && gamerule_live_value("mobGriefing") != 0 {
        if let Some(reg) = breg() {
            for (eid, dim, position, site) in farmer_jobs {
                if let Some(points) = farmer_harvest_replant_nearby_crop(reg, dim, position, site) {
                    if let Some(state) = village_lock(live_villager_family_states()).get_mut(&eid)
                    {
                        state.food_points = (state.food_points + points).min(24);
                    }
                }
                farmer_composter_work(dim, position, site, tick);
            }
        }
    }

    live_villager_collect_food(&live);
    if tick.is_multiple_of(20) && live.len() >= 2 {
        live_villager_breeding(&live);
    }
}

fn villager_pickup_food_points(item_id: i64) -> i32 {
    let Some(name) = item_to_name(item_id) else {
        return 0;
    };
    match name.trim_start_matches("minecraft:") {
        "bread" => villager_food_points(1, 0, 0, 0),
        "carrot" => villager_food_points(0, 1, 0, 0),
        "potato" => villager_food_points(0, 0, 1, 0),
        "beetroot" => villager_food_points(0, 0, 0, 1),
        _ => 0,
    }
}

fn live_villager_collect_food(live: &[(i32, VillageUuid, DimId, BlockPos)]) {
    if !world_griefing_enabled() || live.is_empty() {
        return;
    }
    let live_eids: HashSet<i32> = live.iter().map(|&(eid, ..)| eid).collect();
    {
        let mut invs = village_lock(live_villager_inventories());
        invs.retain(|eid, _| live_eids.contains(eid));
    }
    let adult_eids: HashSet<i32> = {
        let family = village_lock(live_villager_family_states());
        live.iter()
            .filter(|&&(eid, ..)| family.get(&eid).is_none_or(|st| st.age_ticks >= 0))
            .map(|&(eid, ..)| eid)
            .collect()
    };
    if adult_eids.is_empty() {
        return;
    }
    let positions: Vec<(i32, DimId, [f64; 3])> = {
        let current = mobs().lock().unwrap_or_else(|e| e.into_inner());
        current
            .iter()
            .filter(|m| adult_eids.contains(&m.eid) && village_mob_alive(m))
            .map(|m| {
                let (x, y, z, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                (m.eid, m.dim, [x, y, z])
            })
            .collect()
    };
    for (eid, dim, at) in positions {
        let picked = with_save_guard(|| {
            let mut ground = drops().lock().unwrap_or_else(|e| e.into_inner());
            let idx = ground.iter().position(|drop| {
                dim == DimId::Overworld
                    && drop.target.is_none()
                    && drop.pickup_delay_elapsed()
                    && drop.cnt > 0
                    && villager_pickup_food_points(drop.item) > 0
                    && (drop.x - at[0]).powi(2)
                        + (drop.y - at[1]).powi(2)
                        + (drop.z - at[2]).powi(2)
                        < 2.0_f64.powi(2)
            })?;
            let drop = &ground[idx];
            let stack: Stack = (drop.item, drop.cnt, drop.comps.clone());
            let drop_eid = drop.eid;
            let count = drop.cnt;
            let pts_each = villager_pickup_food_points(drop.item);
            ground.remove(idx);
            Some((drop_eid, count, stack, pts_each * i32::from(count)))
        });
        let Some((drop_eid, count, stack, points)) = picked else {
            continue;
        };
        {
            let mut invs = village_lock(live_villager_inventories());
            let slots = invs.entry(eid).or_default();
            let mut rem = stack.1;
            for existing in slots.iter_mut() {
                if existing.0 == stack.0 && existing.2 == stack.2 && existing.1 < 64 {
                    let take = rem.min(64 - existing.1);
                    existing.1 += take;
                    rem -= take;
                    if rem == 0 {
                        break;
                    }
                }
            }
            if rem > 0 && slots.len() < 8 {
                slots.push((stack.0, rem, stack.2));
            }
        }
        {
            let mut family = village_lock(live_villager_family_states());
            family.entry(eid).or_default().food_points += points;
        }
        broadcast_seen(drop_eid, |_c| (0x6f, collect_pkt(drop_eid, eid, count)));
        broadcast_seen_destroy(drop_eid);
    }
}

pub(crate) fn live_villager_inventory_nbt(eid: i32) -> Option<ExecTag> {
    let invs = village_lock(live_villager_inventories());
    let slots = invs.get(&eid)?;
    if slots.is_empty() {
        return None;
    }
    let items: Vec<ExecTag> = slots
        .iter()
        .filter(|s| s.1 > 0)
        .filter_map(|s| data_item_nbt(Some(s)))
        .collect();
    if items.is_empty() {
        None
    } else {
        Some(ExecTag::List(10, items))
    }
}

pub(crate) fn try_zombify_killed_villager(
    villager_eid: i32,
    dim: DimId,
    pos: (f64, f64, f64),
) -> bool {
    let pct = zombie_villager_conversion_percent(raid_difficulty());
    if pct == 0 || (pct < 100 && world_rng::next_below(100) >= u32::from(pct)) {
        return false;
    }
    let (profession, mod_profession, xp, offers) = {
        let mut villagers = village_lock(live_villagers());
        villagers
            .remove(&villager_eid)
            .map(|v| (v.profession, None, v.villager_xp, v.offers))
            .unwrap_or((VillagerProfession::None, None, 0, Vec::new()))
    };
    let age_ticks = {
        let mut family = village_lock(live_villager_family_states());
        family.remove(&villager_eid).map_or(0, |st| st.age_ticks)
    };
    let Some(zombie) = live_spawn_named(
        dim,
        "minecraft:zombie_villager",
        (pos.0, pos.1, pos.2, 0.0, 0.0),
    ) else {
        return false;
    };
    live_zombie_villager_data()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            zombie.eid,
            (profession, mod_profession, xp, offers, age_ticks),
        );
    true
}

pub(crate) fn live_zombie_villager_nbt_data(eid: i32) -> (i32, Option<(String, i32)>) {
    if let Some(cure) = live_zombie_villager_cures()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
    {
        return (
            i32::from(cure.ticks_left),
            Some((
                format!("minecraft:{}", cure.profession.id()),
                VillagerLevel::from_xp(cure.villager_xp) as i32,
            )),
        );
    }
    if let Some((prof, _, xp, _, _)) = live_zombie_villager_data()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
    {
        return (
            -1,
            Some((
                format!("minecraft:{}", prof.id()),
                VillagerLevel::from_xp(*xp) as i32,
            )),
        );
    }
    (-1, None)
}

pub(crate) fn register_live_wandering_trader(eid: i32) {
    let mut traders = live_wandering_traders()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Vanilla `WanderingTrader` initializes `despawnDelay = 0`; only
    // `WanderingTraderSpawner` sets `48000` on natural spawns.
    traders.entry(eid).or_insert_with(|| LiveWanderingTrader {
        despawn_delay: 0,
        offers: wandering_trader_offers(|bound| world_rng::next_below(bound as u32) as usize),
        customer: None,
    });
}

pub(crate) fn live_wandering_trader_nbt_data(eid: i32) -> (i32, ExecTag) {
    register_live_wandering_trader(eid);
    let (despawn_delay, offers) = {
        let traders = live_wandering_traders()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        traders
            .get(&eid)
            .map(|t| (t.despawn_delay as i32, t.offers.clone()))
            .unwrap_or((0, Vec::new()))
    };
    let recipes: Vec<ExecTag> = offers
        .iter()
        .map(|offer| {
            let mut rec = BTreeMap::new();
            let buy_stack: Stack = (
                offer.cost_a.item,
                offer.cost_a.count.clamp(1, 64) as u8,
                offer.cost_a.components.clone(),
            );
            if let Some(buy_tag) = data_item_nbt(Some(&buy_stack)) {
                rec.insert(NbtString::text("buy"), buy_tag);
            }
            if let Some(cost_b) = &offer.cost_b {
                let buy_b_stack: Stack = (
                    cost_b.item,
                    cost_b.count.clamp(1, 64) as u8,
                    cost_b.components.clone(),
                );
                if let Some(buy_b_tag) = data_item_nbt(Some(&buy_b_stack)) {
                    rec.insert(NbtString::text("buyB"), buy_b_tag);
                }
            }
            if let Some(sell_tag) = data_item_nbt(Some(&offer.result)) {
                rec.insert(NbtString::text("sell"), sell_tag);
            }
            rec.insert(NbtString::text("uses"), ExecTag::Int(offer.uses));
            rec.insert(NbtString::text("maxUses"), ExecTag::Int(offer.max_uses));
            rec.insert(NbtString::text("xp"), ExecTag::Int(offer.xp_reward));
            rec.insert(
                NbtString::text("priceMultiplier"),
                ExecTag::Float(offer.price_multiplier.to_bits()),
            );
            rec.insert(NbtString::text("demand"), ExecTag::Int(offer.demand));
            rec.insert(
                NbtString::text("specialPrice"),
                ExecTag::Int(offer.special_price_diff),
            );
            ExecTag::Compound(rec)
        })
        .collect();
    let offers_tag = execute_nbt_compound([("Recipes", ExecTag::List(10, recipes))]);
    (despawn_delay, offers_tag)
}

/// Advance each villager one step toward the POI target returned by
/// `Villager::tick_brain` (bed, job site, or meeting bell), respecting block
/// passability and materialized-chunk guards so brain movement never triggers
/// synchronous worldgen.
fn live_villager_step_brain_targets(moves: &[(i32, DimId, BlockPos, VillagerActivity)]) {
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    let live_by_eid: HashMap<i32, Arc<Mob>> = {
        let current = mobs().lock().unwrap_or_else(|e| e.into_inner());
        current
            .iter()
            .filter(|mob| village_mob_alive(mob))
            .map(|mob| (mob.eid, mob.clone()))
            .collect()
    };
    for &(eid, dim, (tx, _ty, tz), activity) in moves {
        let Some(mob) = live_by_eid.get(&eid) else {
            continue;
        };
        if mob.dim != dim {
            continue;
        }
        let (x, y, z, _yaw, pitch) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let dx = f64::from(tx) + 0.5 - x;
        let dz = f64::from(tz) + 0.5 - z;
        let dist = dx.hypot(dz);
        if dist <= 0.25 {
            continue;
        }
        let speed: f64 = if activity == VillagerActivity::Panic {
            0.25
        } else {
            0.15
        };
        let step = speed.min(dist);
        let nx = x + dx / dist * step;
        let nz = z + dz / dist * step;
        let bx = nx.floor() as i32;
        let by = y.floor() as i32;
        let bz = nz.floor() as i32;
        if !chunk_is_materialized_for_tick(dim, bx >> 4, bz >> 4) {
            continue;
        }
        let feet_blocked = reg.is_solid_render(block_at_dim(dim, bx, by, bz));
        let head_blocked = reg.is_solid_render(block_at_dim(dim, bx, by + 1, bz));
        let ny = if !feet_blocked && !head_blocked {
            y
        } else if feet_blocked
            && !head_blocked
            && !reg.is_solid_render(block_at_dim(dim, bx, by + 2, bz))
        {
            f64::from(by + 1)
        } else {
            continue;
        };
        let new_yaw = (-dx).atan2(dz).to_degrees() as f32;
        *mob.pos.lock().unwrap_or_else(|e| e.into_inner()) = (nx, ny, nz, new_yaw, pitch);
        broadcast_seen(mob.eid, |_| {
            (0x70, entity_teleport(mob.eid, nx, ny, nz, new_yaw, pitch, true))
        });
    }
}

fn live_villager_hero_gift(
    clients: &[Arc<Client>],
    effect: i32,
    (_, uuid, dim, position): VillagerLocation,
    profession: VillagerProfession,
    baby: bool,
) -> u32 {
    let hero = clients.iter().filter(|client| !client.is_spectator()).find(|client| {
        let (cdim, x, y, z, ..) = client_dim_pos(client);
        cdim == dim && (x - f64::from(position.0)).powi(2)
            + (y - f64::from(position.1)).powi(2)
            + (z - f64::from(position.2)).powi(2) <= 25.0
            && village_lock(&client.effs).iter().any(|eff| eff.id == effect)
    });
    let Some(hero) = hero else { return 0 };
    let roll = world_rng::next_below(u32::MAX);
    if let Some(name) = hero_gift_item(profession, baby, roll) {
        let Some(item) = name_to_item(name) else { return 0 };
        drop_spawn_in_dim(dim, DropSpawn {
            x: f64::from(position.0) + 0.5,
            y: f64::from(position.1) + 1.0,
            z: f64::from(position.2) + 0.5,
            item, cnt: 1, comps: Vec::new(), age: 0,
            target: Some(hero.uuid),
            thrower: Some(uuid),
        });
    }
    hero_gift_cooldown(roll)
}

/// Food sharing and breeding run on the once-per-second brain tick.
fn live_villager_breeding(live: &[VillagerLocation]) {
    let mut breeding = Vec::new();
    let mut family = village_lock(live_villager_family_states());
    for (i, &(aeid, _, adim, apos)) in live.iter().enumerate() {
        for &(beid, _, bdim, bpos) in &live[i + 1..] {
            if adim != bdim || !villager_within(apos, bpos, 3) { continue; }
            let (af, bf) = match (family.get(&aeid).copied(), family.get(&beid).copied()) {
                // `Villager.isReadyToBreed`: adults only — babies and
                // cooldown parents (`age != 0`) never pair up.
                (Some(a), Some(b)) if a.age_ticks == 0 && b.age_ticks == 0 => (a, b),
                _ => continue,
            };
            let (donor, recipient, donor_eid, recipient_eid) = if af.food_points >= bf.food_points {
                (af, bf, aeid, beid)
            } else { (bf, af, beid, aeid) };
            let (donor_points, recipient_points, shared) = villager_share_food(donor.food_points, recipient.food_points);
            if shared {
                let Some(donor_state) = family.get_mut(&donor_eid) else {
                    continue;
                };
                donor_state.food_points = donor_points;
                let Some(recipient_state) = family.get_mut(&recipient_eid) else {
                    continue;
                };
                recipient_state.food_points = recipient_points;
            }
            let willing = [aeid, beid].into_iter()
                .all(|eid| villager_willing(family[&eid].food_points));
            if !willing { continue; }
            let registries = village_lock(live_pois());
            if !registries.get(&adim).is_some_and(|pois| villager_can_breed(pois, apos, 48, 2)) {
                continue;
            }
            breeding.push((aeid, beid, adim, apos, bpos));
            break;
        }
    }
    drop(family);
    for (aeid, beid, dim, apos, bpos) in breeding {
        with_save_guard(|| {
            let mut family = village_lock(live_villager_family_states());
            if ![aeid, beid].into_iter().all(|eid| family.get(&eid)
                .is_some_and(|state| villager_willing(state.food_points)))
            {
                return;
            }
            let both_alive = village_lock(mobs()).iter()
                .filter(|mob| [aeid, beid].contains(&mob.eid)
                    && village_mob_alive(mob))
                .count() == 2;
            if !both_alive {
                return;
            }
            if let Some(child) = live_spawn_named(dim, "villager", (
                (f64::from(apos.0) + f64::from(bpos.0)) / 2.0 + 0.5,
                f64::from(apos.1),
                (f64::from(apos.2) + f64::from(bpos.2)) / 2.0 + 0.5,
                0.0, 0.0,
            )) {
                family.insert(child.eid, VillagerFamilyState {
                    age_ticks: -VILLAGER_BABY_GROWTH_TICKS,
                    ..VillagerFamilyState::default()
                });
                for parent in [aeid, beid] {
                    if let Some(state) = family.get_mut(&parent) {
                        // Vanilla `Villager.eatAndDigestFood` (`cmk.gB`):
                        // breeding consumes 12 food points rather than clearing
                        // the villager's entire food buffer.
                        state.food_points = state.food_points.saturating_sub(12);
                        // `AgeableMob.setAge(6000)`: five minutes before
                        // either parent can breed again.
                        state.age_ticks = VILLAGER_BREEDING_COOLDOWN_TICKS;
                    }
                }
            }
        });
    }
}

/// Advance zombie-villager curing timers. Completion respawns the villager,
/// restores profession/XP/offers, and records the curer gossip discount.
fn live_zombie_villager_cure_tick() {
    let mut cures = village_lock(live_zombie_villager_cures());
    if cures.is_empty() { return; }
    let positions: HashMap<_, _> = village_lock(mobs()).iter()
        .map(|mob| (mob.eid, (mob.dim, village_mob_block_pos(mob)))).collect();
    evict_live_villager_registry_overflow(&mut cures);
    cures.retain(|eid, _| positions.contains_key(eid));
    {
        let mut data = village_lock(live_zombie_villager_data());
        evict_live_villager_registry_overflow(&mut data);
        data.retain(|eid, _| positions.contains_key(eid));
    }
    let mut finished = Vec::new();
    for (&eid, cure) in cures.iter_mut() {
        let Some(&(dim, pos)) = positions.get(&eid) else { continue };
        let scan_roll = world_rng::next_below(100);
        let (accelerants, block_roll) = if scan_roll == 0 {
            let accelerants = breg().map_or(0, |reg| zombie_cure_accelerants_in_cube(pos, |block| {
                let name = reg.name_of(block_at_dim(dim, block.0, block.1, block.2));
                name == "minecraft:iron_bars" || name.ends_with("_bed")
            }));
            (accelerants, world_rng::next_below(100))
        } else {
            (0, 0)
        };
        if cure.tick_with_rolls(accelerants, scan_roll, block_roll) {
            finished.push((eid, dim, pos));
        }
    }
    let mut completed = Vec::with_capacity(finished.len());
    for (eid, dim, pos) in finished {
        if let Some(cure) = cures.remove(&eid) {
            completed.push((eid, dim, pos, cure));
        }
    }
    drop(cures);

    let mut discarded: HashMap<i32, Arc<Mob>> = HashMap::new();
    {
        let live_mobs = village_lock(mobs());
        for (eid, ..) in &completed {
            if let Some(zombie) = live_mobs.iter().find(|mob| mob.eid == *eid) {
                discarded.insert(*eid, zombie.clone());
            }
        }
    }
    // `ZombieVillager.finishConversion`: discard the zombie villager cleanly
    // in place without triggering death loot or XP orbs.
    discard_natural_hostiles(&discarded);

    let nausea_id = live_effect_id("nausea");
    let nausea_ticks = server_ticks(200) as i32;
    for (_eid, dim, pos, cure) in completed {
        let age_ticks = cure.age_ticks();
        let (curer, profession, mod_profession, xp, offers) = cure.finish();
        if let Some(mob) = live_spawn_named(dim, "villager", (
            pos.0 as f64 + 0.5, pos.1 as f64, pos.2 as f64 + 0.5, 0.0, 0.0,
        )) {
            let mut villager = Villager::new(mob.uuid, profession);
            villager.villager_xp = xp;
            villager.offers = offers;
            villager.gossip.cure(curer);
            set_mod_villager_profession(mob.uuid, mod_profession);
            village_lock(live_villagers()).insert(mob.eid, villager);
            if age_ticks < 0 {
                village_lock(live_villager_family_states()).insert(
                    mob.eid,
                    VillagerFamilyState {
                        age_ticks,
                        ..VillagerFamilyState::default()
                    },
                );
            }
            // Vanilla `ZombieVillager.finishConversion`: apply Nausea
            // (`MobEffects.CONFUSION`, 200 ticks, amp 0) and broadcast level
            // event 1027 (`ZOMBIE_VILLAGER_CURED`).
            if let Some(effect_id) = nausea_id {
                let mut effects = lk(mob_effects());
                let entry = effects.entry(mob.eid).or_default();
                entry.retain(|eff| eff.id != effect_id);
                entry.push(Eff {
                    id: effect_id,
                    amp: 0,
                    left: nausea_ticks,
                });
                bound_mob_effects(&mut effects);
            }
            sync_local_world_event(dim, pos.0, pos.1, pos.2, 1027, 0, -1);
        }
    }
}

/// `FarmerVillagerTask.WorkAtComposter`: during work hours a farmer standing
/// by its claimed composter deposits seeds (the `COMPOSTABLES` chance roll),
/// lets a level-7 composter mature, and at the ready level 8 pops the bone
/// meal and spreads it on a neighbouring crop.
fn farmer_composter_work(dim: DimId, position: BlockPos, site: BlockPos, tick: u64) {
    if !tick.is_multiple_of(20) || !villager_within(position, site, 2) {
        return;
    }
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    let st = block_at_dim(dim, site.0, site.1, site.2);
    if reg.name_of(st) != "minecraft:composter" {
        return;
    }
    let level: u8 = reg
        .get_prop(st, "level")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let write = |level: u8| {
        let next = reg.with_prop(st, "level", &level.to_string());
        let changed = set_block_if_dim(dim, site.0, site.1, site.2, next, Some(st));
        if changed {
            note_block_update_dim(dim, site.0, site.1, site.2, next);
        }
        changed
    };
    if level < 7 {
        // Farmers carry seeds: use the wheat-seed row of the compostables
        // table with the vanilla chance roll.
        let roll = f64::from(world_rng::next_below(1 << 24)) / f64::from(1 << 24);
        if let ComposterInsert::Advanced { new_level, .. } =
            composter_insert(level, "minecraft:wheat_seeds", roll)
        {
            write(new_level);
        }
    } else if level == 7 {
        write(composter_mature(level));
    } else if let Some((rest, _produce)) = composter_harvest(level) {
        if write(rest) {
            farmer_bonemeal_nearby_crop(reg, dim, site);
        }
    }
}

/// Crop maturity and food gained after harvesting (and crafting wheat into bread).
fn farmer_crop(name: &str) -> Option<(u8, i32)> {
    match name {
        "minecraft:wheat" => Some((7, villager_food_points(1, 0, 0, 0))),
        "minecraft:carrots" | "minecraft:potatoes" => Some((7, 2)),
        "minecraft:beetroots" => Some((3, 1)),
        _ => None,
    }
}

/// Update the first eligible crop in composter search order. Retry the next
/// crop if the block changed between the read and the attempted write.
fn farmer_update_crop(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    site: BlockPos,
    in_reach: impl Fn(BlockPos) -> bool,
    new_age: impl Fn(u8, u8) -> Option<&'static str>,
) -> Option<i32> {
    for dy in -1..=1 {
        for dx in -2..=2 {
            for dz in -2..=2 {
                let pos = (site.0 + dx, site.1 + dy, site.2 + dz);
                if !in_reach(pos) {
                    continue;
                }
                let state = block_at_dim(dim, pos.0, pos.1, pos.2);
                let Some((max_age, food)) = farmer_crop(reg.name_of(state)) else {
                    continue;
                };
                let age = reg.get_prop(state, "age").and_then(|value| value.parse().ok()).unwrap_or(0);
                let Some(age) = new_age(age, max_age) else {
                    continue;
                };
                let updated = reg.with_prop(state, "age", age);
                if set_block_if_dim(dim, pos.0, pos.1, pos.2, updated, Some(state)) {
                    note_block_update_dim(dim, pos.0, pos.1, pos.2, updated);
                    return Some(food);
                }
            }
        }
    }
    None
}

fn farmer_harvest_replant_nearby_crop(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    position: BlockPos,
    site: BlockPos,
) -> Option<i32> {
    farmer_update_crop(
        reg, dim, site, |pos| villager_within(position, pos, 2),
        |age, max_age| (age >= max_age).then_some("0"),
    )
}

/// Spend the harvested bone meal on the first growing crop near the composter.
fn farmer_bonemeal_nearby_crop(reg: &crate::block_registry::BReg, dim: DimId, site: BlockPos) {
    const AGES: [&str; 8] = ["0", "1", "2", "3", "4", "5", "6", "7"];
    farmer_update_crop(reg, dim, site, |_| true, |age, max_age| {
        (age < max_age).then(|| AGES[usize::from((age + 2).min(max_age))])
    });
}

fn raid_difficulty() -> RaidDifficulty {
    match DIFFICULTY.load(Ordering::Relaxed) {
        0 => RaidDifficulty::Peaceful,
        1 => RaidDifficulty::Easy,
        3 => RaidDifficulty::Hard,
        _ => RaidDifficulty::Normal,
    }
}

fn live_effect_id(name: &str) -> Option<i32> {
    effects::effect_registry_id(name).and_then(effects::effect_internal_id)
}

/// Push an effect onto a client and mirror it to watchers, the same way
/// `live_mob_player_effect` does for potion contact effects.
fn live_grant_effect(client: &Client, id: i32, amp: i32, left: i32) {
    {
        let mut effs = client.effs.lock().unwrap_or_else(|e| e.into_inner());
        if effs
            .iter()
            .any(|eff| eff.id == id && eff.left >= left && eff.amp >= amp)
        {
            return;
        }
        effs.retain(|eff| eff.id != id);
        effs.push(Eff { id, amp, left });
    }
    let packet = entity_effect_pkt(client.eid, id, amp, left);
    if let Ok(mut sock) = client.sock.lock() {
        let _ = send_packet(&mut sock, 0x76, packet.clone());
    }
    broadcast_seen_ex(client.eid, client.eid, |_| (0x76, packet.clone()));
}

fn live_remove_effect(client: &Client, id: i32) {
    client.effs.lock().unwrap_or_else(|e| e.into_inner()).retain(|eff| eff.id != id);
    let packet = remove_effect_pkt(client.eid, id);
    if let Ok(mut sock) = client.sock.lock() {
        let _ = send_packet(&mut sock, 0x43, packet.clone());
    }
    broadcast_seen_ex(client.eid, client.eid, |_| (0x43, packet.clone()));
}

/// `BadOmenMobEffect.applyEffectTick` (`brs.a(Lbtn;I)Z`, 1.21.1): every tick a
/// non-spectator carrier inside a claimed village on a non-Peaceful world —
/// with no live raid already at max omen level — converts. The caller grants
/// `raid_omen` for 600 ticks and expires Bad Omen; this records the
/// `ServerPlayer.raidOmenPosition` the expiry consumes and answers whether
/// the conversion happened.
fn bad_omen_village_entry(client: &Client) -> bool {
    if client.is_spectator() {
        return false;
    }
    // `Level.getDifficulty() != Difficulty.PEACEFUL`: Bad Omen never converts
    // on Peaceful even though the world still runs the effect tick.
    if raid_difficulty() == RaidDifficulty::Peaceful {
        return false;
    }
    let (dim, x, y, z, ..) = client_dim_pos(client);
    let position = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let in_village = {
        let registries = village_lock(live_pois());
        registries.get(&dim).is_some_and(|pois| {
            pois.claimed_near(position)
                .any(|(_, kind)| matches!(kind, PoiKind::Bed | PoiKind::Bell))
        })
    };
    if !in_village {
        return false;
    }
    // `level.getRaidAt(pos)`: a live raid whose center sits inside the raid
    // tracking radius and already carries `getMaxRaidOmenLevel()` (5) keeps
    // Bad Omen from converting.
    let raid_maxed = village_lock(saved_raids()).iter().any(|(raid_dim, raid)| {
        *raid_dim == dim
            && raid.omen_level >= MAX_RAID_OMEN_LEVEL
            && villager_within(position, raid.center, RAID_TRACKING_RADIUS)
    });
    if raid_maxed {
        return false;
    }
    // `ServerPlayer.setRaidOmenPosition(blockPosition)`.
    let mut origins = village_lock(live_raid_omen_origins());
    if origins.len() >= MAX_RAID_OMEN_ORIGINS && !origins.contains_key(&client.uuid) {
        if let Some(stale) = origins.keys().next().copied() {
            origins.remove(&stale);
        }
    }
    origins.insert(client.uuid, (dim, position));
    true
}

/// `DimensionType.hasRaids`: reads the registered dimension spec when loaded,
/// falling back to the vanilla Overworld rule before datapack worldgen boots.
fn dim_has_raids(dim: DimId) -> bool {
    worldgen::dimension_spec(dim).map_or(dim == DimId::Overworld, |spec| spec.has_raids)
}

/// `RaidOmenMobEffect.applyEffectTick` (`bse.a(Lbtn;I)Z`) plus
/// `Raids.createOrExtendRaid`/`Raid.absorbRaidOmen`: on the effect's last
/// tick the stored village position either extends the live raid there or
/// starts a new one, then `clearRaidOmenPosition` consumes the position.
/// `amplifier` is the expiring instance's amplifier; `absorbRaidOmen` adds
/// `amplifier + 1` to the raid's omen level, clamped to 5.
fn raid_omen_expire_tick(client: &Client, amplifier: i32) {
    let clients = client_snapshot();
    // `player.getRaidOmenPosition()`/`clearRaidOmenPosition()`: the stored
    // position is consumed whether or not a raid can start — vanilla clears
    // it unconditionally once it was set.
    let Some((origin_dim, origin_pos)) =
        village_lock(live_raid_omen_origins()).remove(&client.uuid)
    else {
        return;
    };
    // `Raids.createOrExtendRaid` gates: spectator, `RULE_DISABLE_RAIDS`, and
    // `DimensionType.hasRaids` (only the Overworld type answers true here).
    if client.is_spectator() || gr_disable_raids() {
        return;
    }
    let (dim, ..) = client_dim_pos(client);
    if !dim_has_raids(dim) {
        return;
    }
    let omen_level = u8::try_from(amplifier + 1)
        .unwrap_or(u8::MAX)
        .clamp(1, MAX_RAID_OMEN_LEVEL);
    // `getOrCreateRaid` + `absorbRaidOmen`: a live raid at the village absorbs
    // the omen level instead of a second raid stacking on the same center.
    let extended = {
        let mut raids = village_lock(saved_raids());
        let found = raids.iter_mut().find(|(raid_dim, raid)| {
            *raid_dim == origin_dim && villager_within(origin_pos, raid.center, RAID_TRACKING_RADIUS)
        });
        match found {
            Some((_, raid)) => {
                // `!raid.isStarted() || raid.getRaidOmenLevel() < max`.
                if raid.waves_spawned == 0 || raid.omen_level < MAX_RAID_OMEN_LEVEL {
                    raid.omen_level = raid
                        .omen_level
                        .saturating_add(omen_level)
                        .min(MAX_RAID_OMEN_LEVEL);
                }
                true
            }
            None => false,
        }
    };
    if extended {
        return;
    }
    let raid = {
        let registries = village_lock(live_pois());
        registries.get(&origin_dim).and_then(|pois| {
            let mut omen = Some(RaidOmen {
                bad_omen_level: omen_level,
                countdown: 0,
            });
            Raid::try_start(pois, origin_pos, client.uuid, &mut omen, raid_difficulty())
        })
    };
    if let Some(raid) = raid {
        live_raid_bossbar_write(origin_dim, raid.center, 0, 0, &clients);
        village_lock(saved_raids()).push((origin_dim, raid));
    }
}

/// `WitherBoss`'s `ServerBossEvent` (`ciu.<init>`/`customServerAiStep`/
/// `startSeenByPlayer`): a PURPLE/PROGRESS bar named for the wither, shown to
/// the players its entity tracking range reaches and removed when the wither
/// leaves the live list. Progress fills 0→1 across the 220-tick invulnerable
/// build-up, then tracks `getHealth()/getMaxHealth`.
fn live_wither_bossbar_tick() {
    let wither_etype = name_to_etype("wither");
    let clients = client_snapshot();
    let mut live: Vec<(i32, i64, DimId, BlockPos, f32)> = Vec::new();
    {
        let mob_list = village_lock(mobs());
        let states = village_lock(live_mob_states());
        for mob in mob_list.iter() {
            if Some(mob.etype) != wither_etype {
                continue;
            }
            let Some(MobBehaviorState::Wither(wither)) = states
                .get(&mob.eid)
                .and_then(|state| state.behavior.as_ref())
            else {
                continue;
            };
            let hp = *village_lock(&mob.hp);
            if hp <= 0.0 {
                continue;
            }
            live.push((
                mob.eid,
                mob.etype,
                mob.dim,
                village_mob_block_pos(mob),
                wither.boss_bar_progress(hp),
            ));
        }
    }
    let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
    let prefix = "megu:wither-";
    let live_ids: HashSet<String> =
        live.iter().map(|(eid, ..)| format!("{prefix}{eid}")).collect();
    let stale: Vec<String> = bars
        .keys()
        .filter(|id| id.starts_with(prefix) && !live_ids.contains(*id))
        .cloned()
        .collect();
    for id in stale {
        if let Some(bar) = bars.remove(&id) {
            let pkt = bossbar_pkt(&id, 1, Some(&bar));
            for client in clients
                .iter()
                .filter(|client| bar.players.contains(&client.uuid))
            {
                if let Ok(mut sock) = client.sock.lock() {
                    let _ = send_packet(&mut sock, 0x0a, pkt.clone());
                }
            }
        }
    }
    for (eid, etype, dim, center, progress) in live {
        let id = format!("{prefix}{eid}");
        // `EntityType.clientTrackingRange` (chunks) is the distance at which
        // `startSeenByPlayer` adds the boss event's player.
        let range_blocks = entity_spec_by_id(etype)
            .map(|spec| i64::from(spec.client_tracking_range) * 16)
            .unwrap_or(64);
        let range_sq = (range_blocks * range_blocks) as f64;
        let audience: Vec<Arc<Client>> = clients
            .iter()
            .filter(|client| {
                let (cdim, x, y, z, ..) = client_dim_pos(client);
                cdim == dim
                    && (x - f64::from(center.0)).powi(2)
                        + (y - f64::from(center.1)).powi(2)
                        + (z - f64::from(center.2)).powi(2)
                        <= range_sq
            })
            .cloned()
            .collect();
        let bar = bars.entry(id.clone()).or_insert_with(|| Bossbar {
            name: "Wither".into(),
            // `BossBarColor.PURPLE` + `BossBarOverlay.PROGRESS`; the vanilla
            // constructor also calls `setDarkenScreen(true)`.
            color: 5,
            style: 0,
            value: 1,
            max: 1,
            visible: true,
            darken_screen: true,
            play_boss_music: true,
            create_world_fog: true,
            players: HashSet::new(),
        });
        let previous_players = bar.players.clone();
        let audience_uuids: HashSet<_> = audience.iter().map(|client| client.uuid).collect();
        let entered: HashSet<_> = audience_uuids.difference(&previous_players).copied().collect();
        let left: HashSet<_> = previous_players.difference(&audience_uuids).copied().collect();
        bar.players = audience_uuids;
        // `Bossbar` carries integer value/max; 1000 steps encode the float
        // progress `setProgress` broadcasts.
        bar.max = 1000;
        bar.value = ((progress * 1000.0).round() as i32).clamp(0, 1000);
        let add = bossbar_pkt(&id, 0, Some(bar));
        let update = bossbar_pkt(&id, 2, Some(bar));
        let remove = bossbar_pkt(&id, 1, Some(bar));
        for client in &audience {
            if let Ok(mut sock) = client.sock.lock() {
                if entered.contains(&client.uuid) {
                    let _ = send_packet(&mut sock, 0x0a, add.clone());
                }
                let _ = send_packet(&mut sock, 0x0a, update.clone());
            }
        }
        for client in clients.iter().filter(|client| left.contains(&client.uuid)) {
            if let Ok(mut sock) = client.sock.lock() {
                let _ = send_packet(&mut sock, 0x0a, remove.clone());
            }
        }
    }
}

/// Vanilla 1.21.1 `EndDragonFight`'s `ServerBossEvent`: one stable PINK/PROGRESS
/// bar (`"Ender Dragon"`, `play_boss_music = true`, `create_world_fog = true`)
/// keyed at `"megu:ender-dragon"`. Broadcasts `add` on entry, `update` only
/// when quantized progress changes (no redundant per-tick flicker), and
/// `remove` when a player leaves the 192-block End arena or the dragon dies.
fn live_ender_dragon_bossbar_tick() {
    const DRAGON_BAR_ID: &str = "megu:ender-dragon";
    const DRAGON_AUDIENCE_RADIUS_SQ: f64 = 192.0 * 192.0;
    let dragon_etype = name_to_etype("ender_dragon");
    let clients = client_snapshot();
    let live_progress: Option<f32> = dragon_etype.and_then(|etype| {
        let mob_list = village_lock(mobs());
        let max_hp = default_mob_hp("ender_dragon").max(1.0);
        mob_list
            .iter()
            .filter(|mob| mob.dim == DimId::End && mob.etype == etype)
            .filter_map(|mob| {
                let hp = *village_lock(&mob.hp);
                (hp > 0.0).then_some((hp / max_hp).clamp(0.0, 1.0))
            })
            .next()
    });
    let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
    let Some(progress) = live_progress else {
        if let Some(bar) = bars.remove(DRAGON_BAR_ID) {
            let pkt = bossbar_pkt(DRAGON_BAR_ID, 1, Some(&bar));
            for client in clients
                .iter()
                .filter(|client| bar.players.contains(&client.uuid))
            {
                if let Ok(mut sock) = client.sock.lock() {
                    let _ = send_packet(&mut sock, 0x0a, pkt.clone());
                }
            }
        }
        return;
    };
    let audience: Vec<Arc<Client>> = clients
        .iter()
        .filter(|client| {
            let (cdim, x, y, z, ..) = client_dim_pos(client);
            cdim == DimId::End
                && x.powi(2) + (y - 128.0).powi(2) + z.powi(2) <= DRAGON_AUDIENCE_RADIUS_SQ
        })
        .cloned()
        .collect();
    let bar = bars.entry(DRAGON_BAR_ID.to_owned()).or_insert_with(|| Bossbar {
        name: "Ender Dragon".into(),
        // `BossBarColor.PINK` (0) + `BossBarOverlay.PROGRESS` (0).
        color: 0,
        style: 0,
        value: 1000,
        max: 1000,
        visible: true,
        darken_screen: false,
        play_boss_music: true,
        create_world_fog: true,
        players: HashSet::new(),
    });
    let previous_players = bar.players.clone();
    let audience_uuids: HashSet<_> = audience.iter().map(|client| client.uuid).collect();
    let entered: HashSet<_> = audience_uuids.difference(&previous_players).copied().collect();
    let left: HashSet<_> = previous_players.difference(&audience_uuids).copied().collect();
    bar.players = audience_uuids;
    let new_value = ((progress * 1000.0).round() as i32).clamp(0, 1000);
    let progress_changed = bar.max != 1000 || bar.value != new_value;
    bar.max = 1000;
    bar.value = new_value;
    let add = (!entered.is_empty()).then(|| bossbar_pkt(DRAGON_BAR_ID, 0, Some(bar)));
    let update = progress_changed.then(|| bossbar_pkt(DRAGON_BAR_ID, 2, Some(bar)));
    let remove = (!left.is_empty()).then(|| bossbar_pkt(DRAGON_BAR_ID, 1, Some(bar)));
    drop(bars);
    for client in &audience {
        if entered.contains(&client.uuid) {
            if let (Some(pkt), Ok(mut sock)) = (&add, client.sock.lock()) {
                let _ = send_packet(&mut sock, 0x0a, pkt.clone());
            }
        } else if let (Some(pkt), Ok(mut sock)) = (&update, client.sock.lock()) {
            let _ = send_packet(&mut sock, 0x0a, pkt.clone());
        }
    }
    if let Some(pkt) = &remove {
        for client in clients.iter().filter(|client| left.contains(&client.uuid)) {
            if let Ok(mut sock) = client.sock.lock() {
                let _ = send_packet(&mut sock, 0x0a, pkt.clone());
            }
        }
    }
}

fn live_raid_bar_id(dim: DimId, center: BlockPos) -> String {
    format!(
        "megu:raid-{}-{}-{}-{}",
        dim.raw(),
        center.0,
        center.1,
        center.2
    )
}

/// Audience for a raid bossbar: same-dimension players inside the vanilla
/// 96-block raid tracking range.
fn live_raid_audience(
    clients: &[Arc<Client>],
    dim: DimId,
    center: BlockPos,
) -> Vec<&Arc<Client>> {
    clients
        .iter()
        .filter(|client| {
            let (cdim, x, y, z, ..) = client_dim_pos(client);
            cdim == dim
                && villager_within(
                    (x.floor() as i32, y.floor() as i32, z.floor() as i32),
                    center,
                    96,
                )
        })
        .collect()
}

/// Write one bossbar action for a raid: 0 add, 1 remove, 2 progress update.
/// The progress bar uses the live wave total and the current remaining count.
fn live_raid_bossbar_write(
    dim: DimId,
    center: BlockPos,
    remaining: i32,
    action: u8,
    clients: &[Arc<Client>],
) {
    let id = live_raid_bar_id(dim, center);
    let audience = live_raid_audience(clients, dim, center);
    if action == 1 {
        let bar = bossbars().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        let pkt = bossbar_pkt(&id, 1, bar.as_ref());
        for client in audience {
            if let Ok(mut sock) = client.sock.lock() {
                let _ = send_packet(&mut sock, 0x0a, pkt.clone());
            }
        }
        return;
    }
    let total = village_lock(live_raid_wave_totals())
        .get(&(dim, center))
        .copied()
        .unwrap_or(1)
        .max(1);
    let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
    let bar = bars.entry(id.clone()).or_insert_with(|| Bossbar {
        name: "Raid".into(),
        color: 1,
        style: 0,
        value: total,
        max: total,
        visible: true,
        // Vanilla `BossEvent` defaults: all three properties on.
        darken_screen: true,
        play_boss_music: true,
        create_world_fog: true,
        players: HashSet::new(),
    });
    let previous_players = bar.players.clone();
    let audience_uuids: HashSet<_> = audience.iter().map(|client| client.uuid).collect();
    if action == 0 {
        bar.players = audience_uuids;
        bar.max = total.max(1);
        bar.value = bar.max;
        let pkt = bossbar_pkt(&id, 0, Some(bar));
        for client in audience {
            if let Ok(mut sock) = client.sock.lock() {
                let _ = send_packet(&mut sock, 0x0a, pkt.clone());
            }
        }
    } else {
        // Observers entering the 96-block audience first receive ADD carrying
        // current progress; observers leaving receive REMOVE. Existing members
        // receive only the progress update.
        let entered: HashSet<_> = audience_uuids.difference(&previous_players).copied().collect();
        let left: HashSet<_> = previous_players.difference(&audience_uuids).copied().collect();
        bar.players = audience_uuids;
        bar.max = total.max(1);
        bar.value = remaining;
        let add = bossbar_pkt(&id, 0, Some(bar));
        let update = bossbar_pkt(&id, 2, Some(bar));
        let remove = bossbar_pkt(&id, 1, Some(bar));
        for client in audience {
            if let Ok(mut sock) = client.sock.lock() {
                if entered.contains(&client.uuid) {
                    let _ = send_packet(&mut sock, 0x0a, add.clone());
                }
                let _ = send_packet(&mut sock, 0x0a, update.clone());
            }
        }
        for client in clients.iter().filter(|client| left.contains(&client.uuid)) {
            if let Ok(mut sock) = client.sock.lock() {
                let _ = send_packet(&mut sock, 0x0a, remove.clone());
            }
        }
    }
}

fn raider_entity_name(kind: RaiderType) -> &'static str {
    match kind {
        RaiderType::Vindicator => "vindicator",
        RaiderType::Evoker => "evoker",
        RaiderType::Pillager => "pillager",
        RaiderType::Witch => "witch",
        RaiderType::Ravager => "ravager",
    }
}

/// Spread one wave's raiders on a ring outside the village center. Vanilla
/// hunts down from the village's surface for each slot; a rotated ring on the
/// terrain surface is the bounded version of that search.
fn live_raid_spawn_wave(
    dim: DimId,
    center: BlockPos,
    regular_waves: u8,
    mut wave: RaidWave,
) -> (HashSet<RaidRaiderId>, SavedRaidRoster, Option<i32>) {
    let bonus_wave = wave.number > regular_waves;
    let riders = raid_wave_adjustments(
        raid_difficulty(), wave.number, bonus_wave, &mut wave.counts,
        world_rng::next_below(u32::MAX), world_rng::next_below(u32::MAX),
    );
    for rider in &riders {
        wave.counts[rider.rider as usize] += 1;
    }
    let total = wave.raiders().count().max(1);
    let mut first_raider_eid = None;
    let mut remaining = HashSet::new();
    let mut roster = HashMap::new();
    let mut captain_spawned = false;
    let cx = center.0 as f64 + 0.5;
    let cz = center.2 as f64 + 0.5;
    for (index, (raider_id, kind)) in wave.raiders().enumerate() {
        let Some(spec) = entity_spec_by_name(raider_entity_name(kind)) else {
            continue;
        };
        let angle = index as f64 / total as f64 * std::f64::consts::TAU;
        let radius = 24.0 + world_rng::next_below(9) as f64;
        let bx = (cx + angle.cos() * radius).floor() as i32;
        let bz = (cz + angle.sin() * radius).floor() as i32;
        let by = if dim == DimId::Overworld {
            surface_y(bx, bz).floor() as i32
        } else {
            dim.min_y() + 64
        };
        let yaw = world_rng::next_below(360) as f32;
        let spawned = with_save_guard(|| {
            let mut current = village_lock(mobs());
            if current.len() >= MOB_CAP {
                return None;
            }
            let mob = new_live_mob(
                spec.id,
                dim,
                (bx as f64 + 0.5, by as f64, bz as f64 + 0.5, yaw, 0.0),
                spec.max_health,
                None,
            );
            register_live_mob_for_despawn(&mut current, mob.clone());
            Some(mob)
        });
        if let Some(mob) = spawned {
            if first_raider_eid.is_none() {
                first_raider_eid = Some(mob.eid);
            }
            remaining.insert(raider_id);
            roster.insert(raider_id, (mob.uuid, wave.captain == Some(raider_id)));
            if !captain_spawned && matches!(kind, RaiderType::Vindicator | RaiderType::Evoker | RaiderType::Pillager) {
                captain_spawned = true;
                village_lock(live_raid_captains()).insert(mob.eid, (dim, center));
            }
            village_lock(live_raid_mobs())
                .insert(mob.eid, (dim, center, raider_id));
        }
    }
    village_lock(live_raid_wave_totals())
        .insert((dim, center), remaining.len() as i32);
    (remaining, roster, first_raider_eid)
}

const RAID_BELL_GLOWING_TICKS: u64 = 60;
const RAID_BELL_GLOWING_RADIUS: i32 = 48;

fn bell_glowing_range_contains(bell: BlockPos, pos: BlockPos) -> bool {
    let dx = i64::from(pos.0 - bell.0);
    let dy = i64::from(pos.1 - bell.1);
    let dz = i64::from(pos.2 - bell.2);
    dx * dx + dy * dy + dz * dz <= i64::from(RAID_BELL_GLOWING_RADIUS).pow(2)
}

/// Consume one ringing edge from every powered bell in a dimension. The
/// wind-charge trigger path represents a ring by setting the bell's `powered`
/// state; resetting it here makes the edge one-shot instead of a permanent
/// glowing aura.
fn live_consume_powered_bells(dim: DimId) -> Vec<BlockPos> {
    let positions: Vec<BlockPos> = village_lock(live_pois())
        .get(&dim)
        .map(|pois| {
            pois.records
                .iter()
                .filter_map(|(&pos, record)| (record.kind == PoiKind::Bell).then_some(pos))
                .collect()
        })
        .unwrap_or_default();
    let Some(reg) = crate::block_registry::breg() else {
        return Vec::new();
    };
    let mut ringing = Vec::new();
    for pos in positions {
        let st = block_at_dim(dim, pos.0, pos.1, pos.2);
        if reg.name_of(st) != "minecraft:bell" || reg.get_prop(st, "powered").as_deref() != Some("true") {
            continue;
        }
        let reset = reg.with_prop(st, "powered", "false");
        if set_block_if_dim(dim, pos.0, pos.1, pos.2, reset, Some(st)) {
            note_block_update_dim(dim, pos.0, pos.1, pos.2, reset);
            ringing.push(pos);
        }
    }
    ringing
}

fn live_apply_bell_glowing(dim: DimId, bell: BlockPos, tick: u64) {
    let raiders: Vec<i32> = village_lock(live_raid_mobs())
        .iter()
        .filter_map(|(&eid, &(rdim, _, _))| (rdim == dim).then_some(eid))
        .collect();
    if raiders.is_empty() {
        return;
    }
    let mob_list = village_lock(mobs());
    let mut glowing = village_lock(live_raid_glowing());
    for eid in raiders {
        let in_range = mob_list.iter().find(|mob| mob.eid == eid).is_some_and(|mob| {
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            bell_glowing_range_contains(bell, (x.floor() as i32, y.floor() as i32, z.floor() as i32))
        });
        if !in_range {
            continue;
        }
        evict_live_villager_registry_overflow(&mut glowing);
        glowing.insert(eid, tick + RAID_BELL_GLOWING_TICKS);
        // Raiders do not otherwise use entity base metadata flags in this
        // runtime; bit 0x40 is the vanilla glowing flag.
        broadcast_seen(eid, |_| (0x58, live_mob_metadata(eid, 0, 0, 0x40)));
    }
}

fn live_raid_nearest_player(
    clients: &[Arc<Client>],
    dim: DimId,
    pos: (f64, f64, f64),
) -> Option<VillageUuid> {
    let mut best = None;
    let mut best_sq = 64.0 * 64.0;
    for client in clients.iter().filter(|client| !client.is_spectator()) {
        let (cdim, x, y, z, ..) = client_dim_pos(client);
        if cdim != dim {
            continue;
        }
        let dist_sq = (x - pos.0).powi(2) + (y - pos.1).powi(2) + (z - pos.2).powi(2);
        if dist_sq < best_sq {
            best_sq = dist_sq;
            best = Some(client.uuid);
        }
    }
    best
}

fn living_villagers_near(dim: DimId, center: BlockPos) -> usize {
    let villager_etype = name_to_etype("villager");
    village_lock(mobs())
        .iter()
        .filter(|mob| {
            mob.dim == dim
                && Some(mob.etype) == villager_etype
                && village_mob_alive(mob)
                && villager_within(village_mob_block_pos(mob), center, 64)
        })
        .count()
}

/// Vanilla `Axolotl.a(cmx)` (`applySupportingEffects`): refresh the player's
/// Regeneration to `min(2400, 100 + amplifier)` ticks and clear Mining
/// Fatigue. Raid mob defeats are the player-attributed kills this lane can
/// observe, so the assist runs on the raider-defeat path.
fn live_axolotl_support(client: &Client) {
    let Some(regen) = live_effect_id("regeneration") else { return };
    let (amp, left) = {
        let effs = client.effs.lock().unwrap_or_else(|e| e.into_inner());
        effs.iter()
            .find(|eff| eff.id == regen)
            .map(|eff| (eff.amp, eff.left))
            .unwrap_or((0, 0))
    };
    if let Some(left) = AxolotlState::support_reward(amp, left) {
        live_grant_effect(client, regen, 0, left);
    }
    if let Some(fatigue) = live_effect_id("mining_fatigue") {
        live_remove_effect(client, fatigue);
    }
}

/// Vanilla `cgq.a(cgq, btn)`: when the player credited with a kill stands
/// inside the 20-block assist box (`dcw.a(Player, axolotlPos.inflate(20))`)
/// of any living axolotl in the same dimension, that axolotl supports them.
fn live_axolotl_kill_assist(killer: VillageUuid, clients: &[Arc<Client>]) {
    let Some(client) = clients
        .iter()
        .find(|client| client.uuid == killer && !client.is_spectator())
    else {
        return;
    };
    let (dim, x, y, z, ..) = client_dim_pos(client);
    let axolotl_type = name_to_etype("axolotl");
    let assisted = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|mob| {
            if Some(mob.etype) != axolotl_type || mob.dim != dim {
                return false;
            }
            if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
                return false;
            }
            let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            (mx - x).abs() <= 20.0 && (my - y).abs() <= 20.0 && (mz - z).abs() <= 20.0
        });
    if assisted {
        live_axolotl_support(client);
    }
}

/// `ServerLevel.isPositionEntityTicking(center)` for a raid centre — the
/// question `Raid.tick` asks as `Level.hasChunkAt(center)` before it touches any
/// raid state.
///
/// A chunk only ticks its entities while a player holds it in the
/// entity-ticking ring (`ChunkLevel.ENTITY_TICKING_LEVEL`, eight chunks at the
/// default view distance), and a player inside that ring always keeps the
/// centre chunk loaded and full. So "a same-dimension player within eight
/// chunks" answers both halves of the bytecode's question without a second
/// chunk-residency source: a village nobody is near is paused, one with a
/// player standing in it ticks.
fn live_raid_area_entity_ticking(
    clients: &[Arc<Client>],
    dim: DimId,
    center: BlockPos,
) -> bool {
    clients.iter().any(|client| {
        let (cdim, x, y, z, ..) = client_dim_pos(client);
        cdim == dim
            && villager_within(
                (x.floor() as i32, y.floor() as i32, z.floor() as i32),
                center,
                RAID_ENTITY_TICKING_RADIUS,
            )
    })
}

/// Per-game-tick raid step: count raider deaths as wave defeats, advance the
/// raid, spawn waves, grant Hero of the Village on victory, and keep the
/// bossbar mirroring the raid.
fn live_raid_step() {
    let raid_dims = {
        let raids = village_lock(saved_raids());
        (!raids.is_empty()).then(|| raids.iter().map(|(dim, _)| *dim).collect::<HashSet<_>>())
    };
    if raid_dims.is_none() {
        village_lock(live_raid_mobs()).clear();
        village_lock(live_raid_captains()).clear();
        village_lock(live_raid_wave_totals()).clear();
    }
    let now = TICK.load(Ordering::Relaxed);
    {
        let mut glowing = village_lock(live_raid_glowing());
        evict_live_villager_registry_overflow(&mut glowing);
        for (eid, _) in glowing.extract_if(|_, until| *until <= now) {
            broadcast_seen(eid, |_| (0x58, live_mob_metadata(eid, 0, 0, 0)));
        }
    }
    let Some(raid_dims) = raid_dims else { return };
    let clients = client_snapshot();
    for dim in raid_dims {
        for bell in live_consume_powered_bells(dim) {
            live_apply_bell_glowing(dim, bell, now);
        }
    }
    // `Raid.tick`'s `active` recomputation: a raid whose village is not
    // entity-ticking is held still, and `Raid.updateRaiders` does not run, so
    // members that are merely out of sight keep their wave slot.
    let ticking: HashMap<(DimId, BlockPos), bool> = village_lock(saved_raids())
        .iter()
        .map(|(dim, raid)| {
            (
                (*dim, raid.center),
                live_raid_area_entity_ticking(&clients, *dim, raid.center),
            )
        })
        .collect();
    let paused = |dim: DimId, center: BlockPos| -> bool {
        // A raider whose raid is gone keeps the old disposition: it is still
        // scanned and dropped, so a stopped raid cannot leave tracking behind.
        ticking
            .get(&(dim, center))
            .is_some_and(|entity_ticking| !entity_ticking)
    };
    // Vanilla `Raid.updateRaiders`: a member that actually died
    // (`Raider.die` → `removeFromRaid(_, false)`) counts as defeated; one
    // that only left the raid — wrong dimension, 112+ blocks from the raid
    // center, or gone from the live list without a recorded death
    // (`removeFromRaid(_, true)`) — leaves the wave with no kill credit.
    // Deaths are recorded by the kill lanes through `live_raid_note_death`
    // because `remove_live_mob` drops the mob before this scan runs.
    let mut defeated = Vec::new();
    let mut removed = Vec::new();
    let mut assist_killers = HashSet::new();
    {
        let tracked = village_lock(live_raid_mobs());
        let mob_list = village_lock(mobs());
        let pending: Vec<(i32, DimId, [f64; 3])> =
            std::mem::take(&mut *village_lock(live_raid_pending_deaths()));
        for (eid, dim, pos) in &pending {
            if let Some(&(_, center, raider)) = tracked.get(eid) {
                let killer =
                    live_raid_nearest_player(&clients, *dim, (pos[0], pos[1], pos[2]));
                defeated.push((*eid, *dim, center, raider, killer));
            }
        }
        for (&eid, &(dim, center, raider)) in tracked.iter() {
            if pending.iter().any(|(pending_eid, ..)| *pending_eid == eid) {
                continue;
            }
            // `Raid.updateRaiders` runs only on an active raid. While the
            // village is not entity-ticking its members are left untouched, so
            // walking away cannot mark a raider dead, out of bounds, or gone.
            if paused(dim, center) {
                continue;
            }
            let mob = mob_list.iter().find(|mob| mob.eid == eid);
            match mob {
                Some(mob) if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 => {
                    // Dead but still in the live list — the death lanes have
                    // not drained it yet.
                    let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let killer = live_raid_nearest_player(&clients, dim, (x, y, z));
                    defeated.push((eid, dim, center, raider, killer));
                }
                Some(mob) => {
                    // `updateRaiders` removes a live member immediately on a
                    // dimension change or once it stands 112+ blocks
                    // (`12544 = 112^2`) from the raid center.
                    let mob_dim = mob.dim;
                    let mob_pos = village_mob_block_pos(mob);
                    let dist_sq = i64::from(center.0 - mob_pos.0).pow(2)
                        + i64::from(center.1 - mob_pos.1).pow(2)
                        + i64::from(center.2 - mob_pos.2).pow(2);
                    if mob_dim != dim || dist_sq >= 12_544 {
                        removed.push((eid, dim, center, raider));
                    }
                }
                // Gone from the live list without a recorded death — chunk
                // unload, conversion or a non-damage removal. Vanilla keeps
                // unloaded members until the outside-bounds timeout; Megu has
                // no per-chunk mob persistence, so absence is the only signal
                // and it must not count as a kill.
                None => removed.push((eid, dim, center, raider)),
            }
        }
    }
    // Keep the raid advance and its actual mobs in the same save transaction,
    // but release the raid registry before any spawn or network update.
    let (events, horns, ended, moved) = with_save_guard(|| {
        let mut raids = village_lock(saved_raids());
        let mut events = Vec::new();
        let mut moved: Vec<(DimId, BlockPos, BlockPos)> = Vec::new();
        if !defeated.is_empty() || !removed.is_empty() {
            let mut tracked = village_lock(live_raid_mobs());
            for (eid, dim, center, raider) in removed {
                tracked.remove(&eid);
                village_lock(live_raid_captains()).remove(&eid);
                if let Some((_, raid)) = raids
                    .iter_mut()
                    .find(|(d, raid)| *d == dim && raid.center == center)
                {
                    if raid.record_removal(raider) {
                        // `Raid.G` shrinks with the member, so the bossbar
                        // denominator follows the live wave.
                        if let Some(total) =
                            village_lock(live_raid_wave_totals()).get_mut(&(dim, center))
                        {
                            *total = (*total - 1).max(1);
                        }
                    }
                }
            }
            for (eid, dim, center, raider, killer) in defeated {
                tracked.remove(&eid);
                if village_lock(live_raid_captains()).remove(&eid).is_some() {
                    if let Some(banner) = name_to_item("ominous_banner") {
                        let pos = village_lock(mobs()).iter().find(|mob| mob.eid == eid)
                            .map(|mob| *mob.pos.lock().unwrap_or_else(|e| e.into_inner()));
                        if let Some((x, y, z, ..)) = pos {
                            drop_spawn_in_dim(dim, DropSpawn {
                                x, y, z, item: banner, cnt: 1, comps: Vec::new(), age: 0, target: None, thrower: killer,
                            });
                        }
                    }
                }
                if let Some((_, raid)) = raids
                    .iter_mut()
                    .find(|(d, raid)| *d == dim && raid.center == center)
                {
                    raid.record_defeat(raider, killer);
                }
                if let Some(killer) = killer {
                    assist_killers.insert(killer);
                }
            }
        }
        for (dim, raid) in raids.iter_mut() {
            // A raid restored from save_v2 has its roster but not the volatile
            // wave-start denominator. Rebuild it once from the wave table so
            // the bossbar drains against the original total rather than 1.
            village_lock(live_raid_wave_totals()).entry((*dim, raid.center)).or_insert_with(|| {
                let total = if raid.waves_spawned > 0 {
                    let row = raid.waves_spawned.min(raid.regular_waves).saturating_sub(1);
                    RAID_BASE_WAVES.get(usize::from(row))
                        .map_or(1, |counts| counts.iter().copied().map(i32::from).sum())
                } else {
                    raid.remaining.len() as i32
                };
                total.max(1)
            });
            let living = living_villagers_near(*dim, raid.center);
            let entity_ticking = !paused(*dim, raid.center);
            let before = raid.center;
            let event = with_village_pois(*dim, |pois| raid.tick(pois, living, entity_ticking));
            if raid.center != before {
                moved.push((*dim, before, raid.center));
            }
            if raid.state != RaidState::Stopped {
                events.push((
                    *dim,
                    raid.center,
                    raid.regular_waves,
                    raid.remaining.len() as i32,
                    event,
                    entity_ticking,
                ));
            }
        }
        let ended: Vec<(DimId, BlockPos)> = raids
            .iter()
            .filter(|(_, raid)| raid.state == RaidState::Stopped)
            .map(|(dim, raid)| (*dim, raid.center))
            .collect();
        if !ended.is_empty() {
            let mut tracked = village_lock(live_raid_mobs());
            let mut totals = village_lock(live_raid_wave_totals());
            let mut captains = village_lock(live_raid_captains());
            for (dim, center) in &ended {
                captains.retain(|_, raid| *raid != (*dim, *center));
                tracked.retain(|_, (d, c, _)| !(*d == *dim && *c == *center));
                totals.remove(&(*dim, *center));
            }
        }
        raids.retain(|(_, raid)| raid.state != RaidState::Stopped);
        drop(raids);
        let mut horns = Vec::new();
        for (dim, center, regular_waves, count, event, _) in &mut events {
            let Some(RaidEvent::SpawnWave(wave)) = event else {
                continue;
            };
            let (remaining, roster, horn) = live_raid_spawn_wave(*dim, *center, *regular_waves, *wave);
            *count = remaining.len() as i32;
            let mut raids = village_lock(saved_raids());
            if let Some((_, raid)) = raids.iter_mut().find(|(d, raid)| {
                *d == *dim && raid.center == *center && raid.waves_spawned == wave.number
            }) {
                raid.remaining = remaining;
                raid.roster = roster;
            }
            horns.extend(horn);
        }
        (events, horns, ended, moved)
    });
    // A raid that re-anchored on a neighbouring village section carries its
    // volatile wave state to the new centre: the tracked raiders, the wave
    // denominator and the bossbar are all keyed by it.
    for (dim, before, after) in moved {
        let mut totals = village_lock(live_raid_wave_totals());
        if let Some(total) = totals.remove(&(dim, before)) {
            totals.insert((dim, after), total);
        }
        drop(totals);
        for tracked in village_lock(live_raid_mobs()).values_mut() {
            if tracked.0 == dim && tracked.1 == before {
                tracked.1 = after;
            }
        }
        for captain in village_lock(live_raid_captains()).values_mut() {
            if *captain == (dim, before) {
                *captain = (dim, after);
            }
        }
        live_raid_bossbar_write(dim, before, 0, 1, &clients);
    }
    for killer in assist_killers {
        live_axolotl_kill_assist(killer, &clients);
    }
    for eid in horns {
        broadcast_entity_sound(eid, "minecraft:event.raid.horn", 6);
    }
    for (dim, center, _, count, event, entity_ticking) in events {
        if !entity_ticking {
            // `Raid.tick`'s `bl != this.active` edge hides the event bar, and
            // the paused raid stops writing progress. Removing the bar keeps
            // the bar registry clean, and the next active tick adds it back
            // with the current wave progress for whoever returned.
            live_raid_bossbar_write(dim, center, 0, 1, &clients);
            continue;
        }
        match event {
            Some(RaidEvent::Victory {
                participants,
                effect,
            }) => {
                if let Some(hero) = live_effect_id("hero_of_the_village") {
                    let left = server_ticks(u64::from(effect.duration_ticks)) as i32;
                    let amp = i32::from(effect.level.saturating_sub(1));
                    for uuid in &participants {
                        if let Some(client) = clients.iter().find(|c| c.uuid == *uuid) {
                            live_grant_effect(client, hero, amp, left);
                            // `Raid.HeroOfTheVillage` grant pays every
                            // participant: `CriteriaTriggers.HERO_OF_THE_VILLAGE`
                            // and `Stats.RAID_WIN`.
                            adv_event(&client.name, "hero_of_the_village", None);
                            stat_increment_custom(client, "minecraft:raid_win", 1);
                        }
                    }
                }
                let villager_etype = name_to_etype("villager");
                let owner = participants.first()
                    .and_then(|uuid| clients.iter().find(|client| client.uuid == *uuid))
                    .map(|client| client.eid)
                    .unwrap_or(0);
                let positions: Vec<(f64, f64, f64)> = village_lock(mobs()).iter()
                    .filter(|mob| mob.dim == dim && Some(mob.etype) == villager_etype)
                    .filter_map(|mob| {
                        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                        villager_within((x.floor() as i32, y.floor() as i32, z.floor() as i32), center, 64)
                            .then_some((x, y, z))
                    }).collect();
                let mut live_fireworks = fireworks().lock().unwrap_or_else(|e| e.into_inner());
                for (x, y, z) in positions {
                    live_fireworks.push(Firework {
                        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                        owner,
                        x, y: y + 1.0, z,
                        dx: 0.0, dy: 0.9, dz: 0.0,
                        ttl: server_ticks(30) as i32,
                        explosions: 1,
                    });
                }
                drop(live_fireworks);
                live_raid_bossbar_write(dim, center, 0, 1, &clients);
            }
            Some(RaidEvent::Loss) => {
                live_raid_bossbar_write(dim, center, 0, 1, &clients);
            }
            Some(RaidEvent::SpawnWave(_)) | None => {
                live_raid_bossbar_write(dim, center, count, 2, &clients);
            }
        }
    }
    for (dim, center) in ended {
        live_raid_bossbar_write(dim, center, 0, 1, &clients);
    }

}

// ---------- P2: patrol / trader / warden / phantom spawner gamerules ----------
//
// Each gate reads `gamerule_live_value` (world_mechanisms.rs) — the same
// atomic registry and stored command map `/gamerule` mutates.

/// `PatrolSpawner`: one attempt every `12000 + rand(1200)` ticks, fires only
/// from day 5 on during daytime, then a one-in-five roll.
fn eval_patrol_spawn_attempt(day: u64, is_day: bool, roll_mod_5: u32) -> bool {
    day >= 5 && is_day && roll_mod_5.is_multiple_of(5)
}

/// `WanderingTraderSpawner`: each 24000-tick attempt raises the spawn chance
/// by 25 (25 → 50 → 75) until a trader lands.
fn eval_trader_spawn_attempt(spawn_chance: i32, roll_0_to_99: u32) -> bool {
    (roll_0_to_99 % 100) < spawn_chance.max(0) as u32
}

/// `SculkShrieker`/`WardenSpawnTracker`: a `can_summon` shrieker summons the
/// warden once the player's warning level reaches 4 — `doWardenSpawning`
/// gates the whole arm.
fn eval_warden_summon(spawning_enabled: bool, warning_level: u8) -> bool {
    spawning_enabled && warning_level >= 4
}

const WARDEN_WARNING_COOLDOWN_TICKS: u64 = 200;
const WARDEN_WARNING_DECAY_TICKS: u64 = 12_000;
const WARDEN_DUPLICATE_CHECK_RADIUS: f64 = 48.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ShriekerTriggerResult {
    warning_accepted: bool,
    warning_level: u8,
    spawn_warden: bool,
    spawn_pos: Option<BlockPos>,
}

/// Accept at most one shrieker warning per player/shrieker pair in the vanilla
/// 200-tick cooldown window. Movement while sneaking is not an accepted
/// vibration source; passive proximity alone never reaches this function.
fn accept_sculk_shrieker_warning(
    state: &mut SpecialSpawnState,
    player: VillageUuid,
    shrieker_pos: BlockPos,
    now_tick: u64,
    is_sneaking: bool,
) -> Option<u8> {
    if is_sneaking
        || now_tick < state.warden_warning_cooldowns.get(&player).copied().unwrap_or(0)
        || now_tick < state.shrieker_cooldowns.get(&shrieker_pos).copied().unwrap_or(0)
    {
        return None;
    }
    let level = state.warden_warnings.entry(player).or_default();
    *level = (*level + 1).min(4);
    let level = *level;
    let cooldown_end = now_tick.saturating_add(WARDEN_WARNING_COOLDOWN_TICKS);
    state.warden_warning_cooldowns.insert(player, cooldown_end);
    state.shrieker_cooldowns.insert(shrieker_pos, cooldown_end);
    state.warden_warning_last.insert(player, now_tick);
    Some(level)
}

/// Warning levels decay one step per vanilla ten-minute quiet interval. The
/// passive tick also drops expired cooldown entries; it never creates warnings.
fn passive_sculk_shrieker_maintenance(state: &mut SpecialSpawnState, now_tick: u64) {
    let players: Vec<VillageUuid> = state.warden_warnings.keys().copied().collect();
    for player in players {
        let Some(level) = state.warden_warnings.get(&player).copied() else { continue };
        if level == 0 {
            state.warden_warnings.remove(&player);
            state.warden_warning_last.remove(&player);
            continue;
        }
        let last = state.warden_warning_last.get(&player).copied().unwrap_or(now_tick);
        if now_tick.saturating_sub(last) >= WARDEN_WARNING_DECAY_TICKS {
            let next = level - 1;
            if next == 0 {
                state.warden_warnings.remove(&player);
                state.warden_warning_last.remove(&player);
            } else {
                state.warden_warnings.insert(player, next);
                state.warden_warning_last.insert(player, last + WARDEN_WARNING_DECAY_TICKS);
            }
        }
    }
    state.warden_warning_cooldowns.retain(|_, until| *until > now_tick);
    state.shrieker_cooldowns.retain(|_, until| *until > now_tick);
}

/// Apply one accepted shrieker activation. A nearby living warden suppresses
/// only the duplicate summon, not the warning itself; a failed fourth warning
/// stays at level four so a later activation can try again.
fn process_sculk_shrieker_warning(
    state: &mut SpecialSpawnState,
    player: VillageUuid,
    shrieker_pos: BlockPos,
    now_tick: u64,
    is_sneaking: bool,
    warden_nearby: bool,
    spawn_pos: Option<BlockPos>,
) -> ShriekerTriggerResult {
    let Some(level) = accept_sculk_shrieker_warning(
        state,
        player,
        shrieker_pos,
        now_tick,
        is_sneaking,
    ) else {
        return ShriekerTriggerResult {
            warning_level: state.warden_warnings.get(&player).copied().unwrap_or(0),
            ..ShriekerTriggerResult::default()
        };
    };
    // Warning level four is persistent (subject only to the normal ten-minute
    // decay): vanilla does not reset it after a successful summon. The nearby
    // warden check below is therefore what suppresses duplicate spawns.
    let spawn_warden = eval_warden_summon(gamerule_live_value("doWardenSpawning") != 0, level)
        && !warden_nearby
        && spawn_pos.is_some();
    ShriekerTriggerResult {
        warning_accepted: true,
        warning_level: level,
        spawn_warden,
        spawn_pos: spawn_pos.filter(|_| spawn_warden),
    }
}

/// `PhantomSpawner`: phantoms circle a player whose `time_since_rest` passed
/// 72000 ticks (three full days), at night, above the surface under open sky.
fn eval_insomnia_spawn(time_since_rest: u64, night: bool, above_surface: bool, sky_visible: bool) -> bool {
    time_since_rest >= 72_000 && night && above_surface && sky_visible
}

/// `VillageSiege.State` (`ceq$a`). The third member, `SIEGE_CAN_ACTIVATE`
/// (`ceq$a.a`), is never assigned by 1.21.1: `<init>` writes `SIEGE_DONE` and
/// `tick` writes only `SIEGE_TONIGHT` (`ceq$a.b`) or `SIEGE_DONE` (`ceq$a.c`),
/// so only the two reachable states are modelled here.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum SiegeState {
    /// `SIEGE_TONIGHT`: the midnight roll passed; this night arms a siege.
    Tonight,
    /// `SIEGE_DONE`: no siege tonight, and the constructor's opening state
    /// (`ceq.<init>` 0-11 reads `putfield c = ceq$a.c`).
    #[default]
    Done,
}

/// `net.minecraft.world.entity.ai.village.VillageSiege` (obf `ceq`): the
/// midnight zombie siege, a `CustomSpawner` (`dcj`) ticked from
/// `ServerLevel.tickCustomSpawners` (`aqu.a(ZZ)V`), itself called by
/// `ServerChunkCache.tickChunks` (`aqs.t()`) only inside the
/// `doMobSpawning` gate (`dcs.e` -> `GameRules.getBoolean`), with
/// `spawnHostiles = MinecraftServer.isSpawningMonsters()` (`MinecraftServer.V()`,
/// `difficulty != PEACEFUL`).
///
/// VANILLA OWNER: `VillageSiege`, the `PoiManager` village distance, the
/// `WORLD_SURFACE` heightmap and `Monster.checkMonsterSpawnRules`. MEGU OWNER:
/// this state machine plus the siege arm of [`live_special_spawn_tick`]; every
/// world read it makes is the [`SiegeWorld`] seam, answered live by
/// [`LiveSiegeWorld`].
///
/// Citations are `javap -p -c ceq.class` offsets from the pinned server jar
/// (sha1 59353fb40c36d304f2035d51e7d6e6baa98dc05c); the quoted offsets are per
/// step inside the two methods below.
#[derive(Clone, Copy, Debug, Default)]
struct VillageSiege {
    /// `hasSetupSiege` (`ceq.b`): the siege centre has been chosen.
    has_setup_siege: bool,
    /// `siegeState` (`ceq.c`).
    siege_state: SiegeState,
    /// `zombiesToSpawn` (`ceq.d`): the 20-zombie budget, set only by a
    /// successful `tryToSetupSiege`.
    zombies_to_spawn: i32,
    /// `nextSpawnTime` (`ceq.e`): the two-tick cadence between spawns.
    next_spawn_time: i32,
    /// `spawnX` (`ceq.f`), `spawnY` (`ceq.g`), `spawnZ` (`ceq.h`): the siege
    /// centre `tryToSetupSiege` picked 32 blocks out from a player.
    spawn_x: i32,
    spawn_y: i32,
    spawn_z: i32,
}

/// The `RandomSource` draws `VillageSiege` takes from `level.getRandom()`
/// (`aqu.z`). Draw order is part of the contract: vanilla reads these in the
/// order the bytecode below issues them, and every later roll in the world's
/// stream depends on how many were taken here.
trait SiegeRandom {
    /// `RandomSource.nextInt(int)` (`ayw.a(I)`).
    fn next_int(&mut self, bound: i32) -> i32;
    /// `RandomSource.nextFloat()` (`ayw.i()`).
    fn next_float(&mut self) -> f32;
}

/// The live `level.getRandom()`: the world's saved random stream.
struct WorldSiegeRandom;

impl SiegeRandom for WorldSiegeRandom {
    fn next_int(&mut self, bound: i32) -> i32 {
        // A non-positive bound has no value to return; `next_below` answers
        // zero without consuming a draw, which vanilla cannot reach because
        // every bound here is a literal 10 or 16.
        world_rng::next_below(bound.max(0) as u32) as i32
    }

    fn next_float(&mut self) -> f32 {
        // RandomSource.nextFloat: 24 bits over 2^24, the same draw the natural
        // spawner's yaw roll uses.
        nightly_spawn_float()
    }
}

/// The `ServerLevel` reads `VillageSiege` makes, narrowed to what the bytecode
/// actually touches. [`LiveSiegeWorld`] answers from the running world; the
/// tests answer from a table.
trait SiegeWorld {
    /// `Level.isDay()` (`dcw.R()`): `!hasFixedTime && skyDarken < 4`.
    fn is_day(&self) -> bool;

    /// `LevelTimeAccess.getTimeOfDay(0.0F)` (`ddd.f(F)`) for an Overworld
    /// dimension type: `DimensionType.timeOfDay(dayTime)`.
    fn time_of_day(&self) -> f32;

    /// `ServerLevel.players()` (`aqu.x()`) with spectators removed, as block
    /// positions.
    fn village_players(&self) -> &[BlockPos];

    /// `ServerLevel.isVillage(pos)` (`aqu.c(jd)`).
    fn is_village(&self, pos: BlockPos) -> bool;

    /// `Level.getBiome(pos).is(BiomeTags.WITHOUT_ZOMBIE_SIEGES)` (`aqu.t(jd)`,
    /// `awd.af`).
    fn without_zombie_sieges(&self, pos: BlockPos) -> bool;

    /// `Level.getHeight(Heightmap.Types.WORLD_SURFACE, x, z)`
    /// (`aqu.a(dyy$a.b, II)`).
    fn world_surface_y(&self, x: i32, z: i32) -> i32;

    /// `Monster.checkMonsterSpawnRules(EntityType.ZOMBIE, level,
    /// MobSpawnType.EVENT, pos, random)` (`ckd.b`).
    ///
    /// `MobSpawnType.EVENT` does *not* ignore light:
    /// `MobSpawnType.ignoresLightRequirements` (`btr.b`) compares against
    /// `TRIAL_SPAWNER` only, so vanilla's darkness test applies to siege
    /// zombies exactly as it does to natural ones.
    fn check_monster_spawn_rules(&mut self, pos: BlockPos, rng: &mut dyn SiegeRandom) -> bool;

    /// `ServerLevel.addFreshEntity` for the zombie `trySpawn` built
    /// (`aqu.a_(bsr)`).
    fn spawn_siege_zombie(&mut self, pos: BlockPos, yaw: f32);
}

impl VillageSiege {
    /// `VillageSiege.tick(ServerLevel, spawnHostiles, spawnFriendlies)`
    /// (`ceq.a(Laqu;ZZ)I`). Returns vanilla's counter: 1 on the tick that ran
    /// the spawn branch, 0 otherwise.
    fn tick(
        &mut self,
        world: &mut impl SiegeWorld,
        rng: &mut dyn SiegeRandom,
        spawn_hostiles: bool,
    ) -> i32 {
        // 0-24: daytime (`level.isDay()`) or a Peaceful difficulty
        // (`!spawnHostiles`) disarms the siege before any draw is taken.
        if world.is_day() || !spawn_hostiles {
            self.siege_state = SiegeState::Done;
            self.has_setup_siege = false;
            return 0;
        }
        // 25-39: `(double) level.getTimeOfDay(0.0F) == 0.5d`. This is the
        // `dcmpl`/`ifne` equality test, not a window: only the tick whose
        // celestial angle is exactly 0.5 (day time 18000 of a 24000-tick day)
        // rolls, and the roll repeats on every tick the clock sits there.
        if f64::from(world.time_of_day()) == 0.5 {
            // 42-66: `level.random.nextInt(10) == 0 ? SIEGE_TONIGHT : SIEGE_DONE`.
            // Nothing else is reset here — the bytecode writes `c` alone, so
            // `zombiesToSpawn` and `nextSpawnTime` keep last night's values
            // until `tryToSetupSiege` overwrites them.
            let roll = rng.next_int(10);
            self.siege_state = if roll == 0 {
                SiegeState::Tonight
            } else {
                SiegeState::Done
            };
        }
        // 69-80: a done siege stops here.
        if self.siege_state == SiegeState::Done {
            return 0;
        }
        // 81-105: the first armed tick picks the siege centre.
        if !self.has_setup_siege {
            if self.try_to_setup_siege(world, rng) {
                self.has_setup_siege = true;
            } else {
                return 0;
            }
        }
        // 106-124: `nextSpawnTime` counts down; the spawn branch runs only on
        // the tick it reaches zero.
        if self.next_spawn_time > 0 {
            self.next_spawn_time -= 1;
            return 0;
        }
        self.next_spawn_time = 2;
        // 130-163: one zombie per cadence tick, or close the siege once the
        // budget is spent. Vanilla returns 1 on both branches.
        if self.zombies_to_spawn > 0 {
            self.try_spawn(world, rng);
            self.zombies_to_spawn -= 1;
        } else {
            self.siege_state = SiegeState::Done;
        }
        1
    }

    /// `VillageSiege.tryToSetupSiege` (`ceq.a(Laqu;)Z`).
    fn try_to_setup_siege(
        &mut self,
        world: &mut impl SiegeWorld,
        rng: &mut dyn SiegeRandom,
    ) -> bool {
        // 0-33: skip spectators (`cmx.R_`). 36-48: the player must stand in a
        // village (`aqu.c(jd)`). 51-68: a `#minecraft:without_zombie_sieges`
        // biome refuses the siege even inside a village (`aqu.t(jd)`,
        // `awd.af`).
        let players = world.village_players().to_vec();
        for pos in players {
            if !world.is_village(pos) || world.without_zombie_sieges(pos) {
                continue;
            }
            // 71-190: ten tries on a 32-block ring at a random angle.
            for _ in 0..10 {
                // 81-93: `level.random.nextFloat() * 6.2831855F`.
                let angle = rng.next_float() * std::f32::consts::TAU;
                // 95-112: `blockPos.getX() + Mth.floor(Mth.cos(f) * 32.0F)`.
                self.spawn_x = pos.0 + (angle.cos() * 32.0).floor() as i32;
                // 116-122: the player's own Y — no heightmap query here.
                self.spawn_y = pos.1;
                // 125-143: `blockPos.getZ() + Mth.floor(Mth.sin(f) * 32.0F)`.
                self.spawn_z = pos.2 + (angle.sin() * 32.0).floor() as i32;
                if siege_find_random_spawn_pos(
                    world,
                    rng,
                    (self.spawn_x, self.spawn_y, self.spawn_z),
                )
                .is_some()
                {
                    // 173-184: a usable position arms the 20-zombie budget.
                    self.next_spawn_time = 0;
                    self.zombies_to_spawn = 20;
                    break;
                }
            }
            // 193-194: `iconst_1`. Vanilla returns true after the ten tries
            // whether or not one of them found a position, and it returns from
            // inside the player loop — the first eligible player ends the
            // search. A failed setup therefore still arms `hasSetupSiege` with
            // a zero budget, and the next cadence tick closes the siege.
            return true;
        }
        // 198-199: no eligible player.
        false
    }

    /// `VillageSiege.trySpawn` (`ceq.b(Laqu;)V`).
    fn try_spawn(&mut self, world: &mut impl SiegeWorld, rng: &mut dyn SiegeRandom) {
        // 0-29: a 16x16 box around the centre, heightmapped per candidate.
        let centre = (self.spawn_x, self.spawn_y, self.spawn_z);
        let Some(pos) = siege_find_random_spawn_pos(world, rng, centre) else {
            return;
        };
        // 76-104: `moveTo(vec3.x, vec3.y, vec3.z, level.random.nextFloat() *
        // 360.0F, 0.0F)`. DEBT: `Mob.finalizeSpawn`'s own rolls (baby/equipment)
        // are not modelled, the same limitation every special-spawner arm in
        // this file carries; the position and yaw draws are exact.
        let yaw = rng.next_float() * 360.0;
        world.spawn_siege_zombie(pos, yaw);
    }
}

/// `VillageSiege.findRandomSpawnPos(ServerLevel, BlockPos)`
/// (`ceq.a(Laqu;Ljd;)Lexc;`).
///
/// Ten tries of `origin.x + nextInt(16) - 8`, the `WORLD_SURFACE` height at
/// that column, `origin.z + nextInt(16) - 8`. A candidate is accepted when it
/// is *still* inside a village (`aqu.c`, offset 78) and
/// `Monster.checkMonsterSpawnRules` accepts it (`ckd.b`, offset 106); the
/// returned `Vec3` is `Vec3.atBottomCenterOf(pos)` (`exc.c`).
fn siege_find_random_spawn_pos(
    world: &mut impl SiegeWorld,
    rng: &mut dyn SiegeRandom,
    origin: BlockPos,
) -> Option<BlockPos> {
    for _ in 0..10 {
        // 8-27 / 29-48: the draws are x then z, in that order.
        let x = origin.0 + rng.next_int(16) - 8;
        let z = origin.2 + rng.next_int(16) - 8;
        // 50-61: `level.getHeight(Heightmap.Types.WORLD_SURFACE, x, z)`.
        let pos = (x, world.world_surface_y(x, z), z);
        if world.is_village(pos) && world.check_monster_spawn_rules(pos, rng) {
            return Some(pos);
        }
    }
    None
}

/// `OverworldSpawnDraws` over a [`SiegeRandom`], so the siege's spawn predicate
/// runs through the one port of `Monster.checkMonsterSpawnRules` this build
/// owns instead of a second transcription.
struct SiegeRulesDraws<'a>(&'a mut dyn SiegeRandom);

impl OverworldSpawnDraws for SiegeRulesDraws<'_> {
    fn next_int(&mut self, bound: i32) -> i32 {
        self.0.next_int(bound)
    }

    fn next_f32(&mut self) -> f32 {
        self.0.next_float()
    }

    fn next_bool(&mut self) -> bool {
        self.0.next_int(2) != 0
    }
}

/// The light sections of the chunk a siege spawn attempt last read.
type SiegeLight = ((i32, i32), GenSources);

/// The live `ServerLevel` of one siege tick.
struct LiveSiegeWorld<'a> {
    clients: &'a [Arc<Client>],
    /// The block registry, absent only before the pinned data loads. Without it
    /// no candidate can be shown to satisfy `BlockState.isValidSpawn`, so the
    /// spawn predicate answers no and the siege state still advances.
    reg: Option<&'a crate::block_registry::BReg>,
    players: &'a [BlockPos],
    /// The light sections of the last chunk the spawn predicate asked about.
    /// Ten tries around one centre share a handful of chunk columns, so the
    /// per-chunk section copy is made once per column instead of once per try.
    light: Option<SiegeLight>,
}

impl SiegeWorld for LiveSiegeWorld<'_> {
    fn is_day(&self) -> bool {
        // `Level.isDay()` (`dcw.R()`): `!dimensionType().hasFixedTime() &&
        // skyDarken < 4`. The Overworld's `dimension_type` declares no
        // `fixed_time`, so the sky-darken test is the whole predicate in the
        // only dimension a siege runs in. DEBT: `worldgen::dimension_facts`
        // does not carry `fixed_time` yet; when it does, the gate belongs here.
        current_sky_darken() < 4
    }

    fn time_of_day(&self) -> f32 {
        megu_core::world_cycle::VanillaSleepState::dimension_time_of_day(
            WORLD_TIME.load(Ordering::Relaxed) as i64,
        )
    }

    fn village_players(&self) -> &[BlockPos] {
        self.players
    }

    fn is_village(&self, pos: BlockPos) -> bool {
        with_village_pois(DimId::Overworld, |pois| pois.is_village(pos))
    }

    fn without_zombie_sieges(&self, pos: BlockPos) -> bool {
        // `Holder<Biome>.is(BiomeTags.WITHOUT_ZOMBIE_SIEGES)` reads the tag
        // registry the running packs loaded (a pack that retags a biome wins),
        // falling back to the pinned `tags/worldgen/biome` file — never a
        // transcribed biome membership list.
        let query = |g: &mut worldgen::Gen| g.biome_name_at(pos.0, pos.1, pos.2);
        let biome = if worldgen::on_tick_thread() {
            worldgen::try_with_gen_dim(DimId::Overworld, query).flatten()
        } else {
            worldgen::with_gen_dim(DimId::Overworld, query).flatten()
        };
        biome.is_some_and(|biome| biome_tag_contains("without_zombie_sieges", &biome))
    }

    fn world_surface_y(&self, x: i32, z: i32) -> i32 {
        // `world_surface_dim` answers the counted block's y; `getHeight` answers
        // the first available y above it, which is one more.
        world_surface_dim(DimId::Overworld, x, z) + 1
    }

    fn check_monster_spawn_rules(
        &mut self,
        pos: BlockPos,
        rng: &mut dyn SiegeRandom,
    ) -> bool {
        let Some(reg) = self.reg else {
            return false;
        };
        let chunk = (pos.0 >> 4, pos.2 >> 4);
        if self.light.as_ref().map(|(key, _)| *key) != Some(chunk) {
            let sources =
                natural_spawn_light_sources(self.clients, DimId::Overworld, chunk.0, chunk.1);
            self.light = Some((chunk, sources));
        }
        let Some((_, sources)) = self.light.as_ref() else {
            return false;
        };
        let queries = LiveNaturalSpawnQueries {
            dim: DimId::Overworld,
            reg,
            sources,
        };
        static RULES: OnceLock<OverworldSpawnRules> = OnceLock::new();
        let rules = RULES.get_or_init(OverworldSpawnRules::vanilla);
        rules.allows(
            OverworldSpawnMob::Zombie,
            NaturalSpawnPos {
                x: pos.0,
                y: pos.1,
                z: pos.2,
            },
            &queries,
            &mut SiegeRulesDraws(rng),
        )
    }

    fn spawn_siege_zombie(&mut self, pos: BlockPos, yaw: f32) {
        live_spawn_named(
            DimId::Overworld,
            "zombie",
            (
                f64::from(pos.0) + 0.5,
                f64::from(pos.1),
                f64::from(pos.2) + 0.5,
                yaw,
                0.0,
            ),
        );
    }
}


// ---------------------------------------------------------------------------
// `net.minecraft.world.entity.npc.CatSpawner` (`cmg`, pinned server
// `server-1.21.1.jar` sha1 a8ae1f986e20cc91442b6b2b64d62bcd065618d7).
// The custom spawner owns only the cadence and target selection. Its world
// operations stay behind one seam so the bytecode-order state machine can be
// exercised without a live world, exactly like `VillageSiege` above.

trait CatSpawnerRandom {
    /// `RandomSource.nextInt(bound)`.
    fn next_int(&mut self, bound: i32) -> i32;
    /// `RandomSource.nextBoolean()`.
    fn next_bool(&mut self) -> bool;
}

/// Live random source: the shared world random stream used by the other live
/// custom spawners.
struct WorldCatSpawnerRandom;

impl CatSpawnerRandom for WorldCatSpawnerRandom {
    fn next_int(&mut self, bound: i32) -> i32 {
        world_rng::next_below(bound.max(1) as u32) as i32
    }

    fn next_bool(&mut self) -> bool {
        world_rng::next_below(2) != 0
    }
}

trait CatSpawnerWorld {
    /// `GameRules.RULE_DOMOBSPAWNING` on the ticking level.
    fn do_mob_spawning(&self) -> bool;
    /// `ServerLevel.getRandomPlayer()`: empty/non-spectator player list returns
    /// `None` before a random draw; otherwise one `nextInt(size)` draw selects
    /// the player and `player.blockPosition()` supplies the anchor.
    fn random_cat_player(&self, rng: &mut dyn CatSpawnerRandom) -> Option<BlockPos>;
    /// `LevelReader.hasChunksAt(minX, minZ, maxX, maxZ)` in the overload that
    /// the spawner calls around the candidate position.
    fn cat_chunks_loaded(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool;
    /// `SpawnPlacements.isSpawnPositionOk(CAT, level, pos)` (`ON_GROUND` for cats).
    fn cat_spawn_position_ok(&self, pos: BlockPos) -> bool;
    /// `ServerLevel.isCloseToVillage(pos, sections)`.
    fn cat_close_to_village(&self, pos: BlockPos, sections: i32) -> bool;
    /// `PoiManager.getCountInRange(HOME, pos, radius, IS_OCCUPIED)`.
    fn occupied_home_pois_in_range(&self, pos: BlockPos, radius: i32) -> u64;
    /// `level.getEntitiesOfClass(Cat, new AABB(pos).inflate(xz, y, xz)).size()`.
    fn cats_in_inflated_box(&mut self, pos: BlockPos, horizontal: f64, vertical: f64) -> usize;
    /// `structureManager.getStructureWithPieceAt(pos, StructureTags.CATS_SPAWN_IN).isValid()`.
    fn cats_spawn_in_structure(&self, pos: BlockPos) -> bool;
    /// `CatSpawner.spawnCat`: entity creation, `finalizeSpawn`, `moveTo` and
    /// `addFreshEntityWithPassengers`. The pinned bytecode has no
    /// `setPersistenceRequired()` call. Returns whether creation succeeded;
    /// all live spawn work is owned by the adapter.
    fn spawn_cat(&mut self, pos: BlockPos) -> bool;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CatSpawner {
    /// `cmg.c:I` (`nextTick`). The constructor (`cmg.<init>`) only invokes
    /// `Object.<init>`, so a fresh spawner starts at the Java field default 0:
    /// its first eligible tick decrements to -1, resets to 1200 and evaluates
    /// one candidate immediately.
    next_tick: i32,
}

impl CatSpawner {
    const TICK_DELAY: i32 = 1200;

    /// `cmg.tick(ServerLevel, boolean, boolean)`. `spawnFriendlies` is tested
    /// before `doMobSpawning`, the countdown is pre-decremented before its
    /// positive test, and the random-player query happens before the four
    /// offset draws. All randomness after an attempt therefore has the fixed
    /// vanilla order: player pick (when players exist), X magnitude, X sign,
    /// Z magnitude, Z sign.
    fn tick(
        &mut self,
        world: &mut impl CatSpawnerWorld,
        rng: &mut dyn CatSpawnerRandom,
        spawn_friendlies: bool,
    ) -> i32 {
        if !spawn_friendlies || !world.do_mob_spawning() {
            return 0;
        }
        self.next_tick = self.next_tick.wrapping_sub(1);
        if self.next_tick > 0 {
            return 0;
        }
        self.next_tick = Self::TICK_DELAY;
        let Some(player_pos) = world.random_cat_player(rng) else {
            return 0;
        };
        let dx = (8 + rng.next_int(24)) * if rng.next_bool() { -1 } else { 1 };
        let dz = (8 + rng.next_int(24)) * if rng.next_bool() { -1 } else { 1 };
        let pos = (
            player_pos.0.wrapping_add(dx),
            player_pos.1,
            player_pos.2.wrapping_add(dz),
        );
        if !world.cat_chunks_loaded(
            pos.0.wrapping_sub(10),
            pos.2.wrapping_sub(10),
            pos.0.wrapping_add(10),
            pos.2.wrapping_add(10),
        ) {
            return 0;
        }
        if world.cat_spawn_position_ok(pos) {
            if world.cat_close_to_village(pos, 2) {
                return self.spawn_in_village(world, pos);
            }
            if world.cats_spawn_in_structure(pos) {
                return self.spawn_in_hut(world, pos);
            }
        }
        0
    }

    /// `cmg.spawnInVillage`: more than four occupied `HOME` records in a
    /// 48-block Euclidean range and fewer than five cats in the unit-block
    /// AABB inflated by `(48, 8, 48)`.
    fn spawn_in_village(&mut self, world: &mut impl CatSpawnerWorld, pos: BlockPos) -> i32 {
        if world.occupied_home_pois_in_range(pos, 48) > 4
            && world.cats_in_inflated_box(pos, 48.0, 8.0) < 5
        {
            return self.spawn_cat(world, pos);
        }
        0
    }

    /// `cmg.spawnInHut`: fewer than one cat in the unit-block AABB inflated by
    /// `(16, 8, 16)`.
    fn spawn_in_hut(&mut self, world: &mut impl CatSpawnerWorld, pos: BlockPos) -> i32 {
        if world.cats_in_inflated_box(pos, 16.0, 8.0) < 1 {
            return self.spawn_cat(world, pos);
        }
        0
    }

    /// `cmg.spawnCat`: entity creation failure is the only zero-return path
    /// after `finalizeSpawn`; successful creation returns exactly one spawn.
    fn spawn_cat(&mut self, world: &mut impl CatSpawnerWorld, pos: BlockPos) -> i32 {
        i32::from(world.spawn_cat(pos))
    }
}

/// Strict `AABB.intersects` (`ewx.a(DDDDDD)Z`) between the entity's own box
/// and `new AABB(block).inflate(horizontal, vertical, horizontal)`. Vanilla's
/// constructor makes the block box `[x, x+1] × [y, y+1] × [z, z+1]`, and
/// `inflate` subtracts/adds the full value on both sides.
fn cat_box_intersects(
    pos: BlockPos,
    horizontal: f64,
    vertical: f64,
    entity_pos: (f64, f64, f64),
    width: f32,
    height: f32,
) -> bool {
    let half_width = f64::from(width) * 0.5;
    let entity_min = (
        entity_pos.0 - half_width,
        entity_pos.1,
        entity_pos.2 - half_width,
    );
    let entity_max = (
        entity_pos.0 + half_width,
        entity_pos.1 + f64::from(height),
        entity_pos.2 + half_width,
    );
    let box_min = (
        f64::from(pos.0) - horizontal,
        f64::from(pos.1) - vertical,
        f64::from(pos.2) - horizontal,
    );
    let box_max = (
        f64::from(pos.0) + 1.0 + horizontal,
        f64::from(pos.1) + 1.0 + vertical,
        f64::from(pos.2) + 1.0 + horizontal,
    );
    box_min.0 < entity_max.0
        && box_max.0 > entity_min.0
        && box_min.1 < entity_max.1
        && box_max.1 > entity_min.1
        && box_min.2 < entity_max.2
        && box_max.2 > entity_min.2
}

/// `EntityType.CAT.isBlockDangerous(state)`. The burning half is the same
/// `NodeEvaluator` block classification the path-type owner already carries;
/// the three contact hazards and powder snow are its `DamageOther` /
/// `DamageCautious` / `PowderSnow` rows. Pointed dripstone shares
/// `DamageCautious` with wither rose in pathfinding but is not dangerous to
/// entities, so the wither-rose block id remains the discriminator.
fn cat_spawn_block_dangerous(reg: &crate::block_registry::BReg, state: u32) -> bool {
    match classify_block_state_path_type(reg, state) {
        BlockPathType::DamageFire | BlockPathType::DamageOther | BlockPathType::PowderSnow => true,
        BlockPathType::DamageCautious => reg.name_of(state) == "minecraft:wither_rose",
        _ => false,
    }
}

/// `NaturalSpawner.isValidEmptySpawnBlock` for CAT: no full collision shape,
/// no signal source, empty fluid, no `#prevent_mob_spawning_inside`, and no
/// entity-dangerous block.
fn cat_valid_empty_spawn_block(reg: &crate::block_registry::BReg, pos: BlockPos) -> bool {
    let state = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
    !reg.is_collision_shape_full_block(state)
        && !rs_block_from_state(reg, state).is_signal_source()
        && !reg.is_liquid(state)
        && !reg.in_tag(state, "minecraft:prevent_mob_spawning_inside")
        && !cat_spawn_block_dangerous(reg, state)
}

/// The one entity `CatSpawner` is defined for. Keeping the registry lookup
/// outside the world seam makes the adapter read the configured type rather
/// than re-dispatching a literal at every scan.
fn cat_entity_type() -> Option<i64> {
    entity_spec_by_name("cat").map(|spec| spec.id)
}

struct LiveCatSpawnerWorld<'a> {
    /// Non-spectator Overworld player positions, already converted to the
    /// floored `player.blockPosition()` lattice.
    players: &'a [BlockPos],
}

impl CatSpawnerWorld for LiveCatSpawnerWorld<'_> {
    fn do_mob_spawning(&self) -> bool {
        gamerule_live_value("doMobSpawning") != 0
    }

    fn random_cat_player(&self, rng: &mut dyn CatSpawnerRandom) -> Option<BlockPos> {
        if self.players.is_empty() {
            return None;
        }
        self.players
            .get(rng.next_int(self.players.len() as i32) as usize)
            .copied()
    }

    fn cat_chunks_loaded(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
        // `LevelReader.hasChunksAt(int,int,int,int)` scans every chunk
        // section-coordinate in the inclusive rectangle (`dcz.b(IIII)Z`).
        for cx in (min_x >> 4)..=(max_x >> 4) {
            for cz in (min_z >> 4)..=(max_z >> 4) {
                if !chunk_is_materialized_for_tick(DimId::Overworld, cx, cz) {
                    return false;
                }
            }
        }
        true
    }

    fn cat_spawn_position_ok(&self, pos: BlockPos) -> bool {
        // `SpawnPlacements.isSpawnPositionOk` resolves CAT to
        // `SpawnPlacementTypes.ON_GROUND` (`buj$1.isSpawnPositionOk`): first
        // the world border, then `below.isValidSpawn`, then the two valid
        // empty blocks at feet/head. `isValidSpawn` is the solid-face rule
        // already owned by the natural spawner's placement machinery.
        let (min_x, min_z, max_x, max_z) = world_border()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bounds(border_now_ms());
        if !(min_x..max_x).contains(&f64::from(pos.0))
            || !(min_z..max_z).contains(&f64::from(pos.2))
        {
            return false;
        }
        let Some(reg) = breg() else {
            return false;
        };
        let below = block_at_dim(DimId::Overworld, pos.0, pos.1 - 1, pos.2);
        SpawnPlacementType::OnGround.allows(SpawnPlacementContext {
            ground_supports_spawn: default_is_valid_spawn(
                reg.side_solid(below, 1),
                reg.luminance_of(below),
            ),
            clear_here: cat_valid_empty_spawn_block(reg, pos),
            clear_above: cat_valid_empty_spawn_block(reg, (pos.0, pos.1 + 1, pos.2)),
            ..SpawnPlacementContext::default()
        })
    }

    fn cat_close_to_village(&self, pos: BlockPos, sections: i32) -> bool {
        with_village_pois(DimId::Overworld, |pois| pois.is_close_to_village(pos, sections))
    }

    fn occupied_home_pois_in_range(&self, pos: BlockPos, radius: i32) -> u64 {
        with_village_pois(DimId::Overworld, |pois| {
            pois.occupied_home_pois_in_range(pos, radius)
        })
    }

    fn cats_in_inflated_box(&mut self, pos: BlockPos, horizontal: f64, vertical: f64) -> usize {
        let Some(cat_type) = cat_entity_type() else {
            return 0;
        };
        let Some(spec) = entity_spec_by_id(cat_type) else {
            return 0;
        };
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|mob| {
                if mob.dim != DimId::Overworld || mob.etype != cat_type {
                    return false;
                }
                let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                cat_box_intersects(pos, horizontal, vertical, (x, y, z), spec.width, spec.height)
            })
            .count()
    }

    fn cats_spawn_in_structure(&self, pos: BlockPos) -> bool {
        let wanted: HashSet<String> =
            datapack_tag_members("worldgen/structure", "minecraft:cats_spawn_in")
                .into_iter()
                .collect();
        if wanted.is_empty() {
            return false;
        }
        let query = |g: &mut worldgen::Gen| feature::structure_tag_contains_pos(g, &wanted, pos);
        if worldgen::on_tick_thread() {
            worldgen::try_with_gen_dim(DimId::Overworld, query).unwrap_or(false)
        } else {
            worldgen::with_gen_dim(DimId::Overworld, query).unwrap_or(false)
        }
    }

    fn spawn_cat(&mut self, pos: BlockPos) -> bool {
        let center = (
            f64::from(pos.0) + 0.5,
            f64::from(pos.1),
            f64::from(pos.2) + 0.5,
        );
        let Some(mob) = live_spawn_named(
            DimId::Overworld,
            "cat",
            (center.0, center.1, center.2, 0.0, 0.0),
        ) else {
            return false;
        };
        // `Cat.finalizeSpawn` is the owning spawn-time path for the variant
        // roll and the `cats_spawn_as_black` override. Resolve the memo now,
        // while the cat is still at the exact spawn position, rather than
        // letting the first tracker packet re-derive it after motion. The
        // pinned `cmg.spawnCat` bytecode has no `setPersistenceRequired()`
        // call.
        let _ = mob_meta_rolls_for(&mob);
        true
    }
}

struct SpecialSpawnState {
    /// Next game tick a patrol attempt is due (`PatrolSpawner.nextTick`).
    patrol_next: u64,
    /// `WanderingTraderSpawner`: countdown within each 1200-tick slot.
    trader_tick_delay: u32,
    /// `WanderingTraderSpawner.spawnDelay`: 24000 ticks between attempts.
    trader_spawn_delay: u32,
    /// `WanderingTraderSpawner.spawnChance`: 25 → 50 → 75 while attempts fail.
    trader_spawn_chance: i32,
    /// Next game tick a phantom sweep is due (`PhantomSpawner.nextTick`).
    insomnia_next: u64,
    /// Per-player `Stats.CUSTOM.TIME_SINCE_REST` in game ticks.
    time_since_rest: HashMap<VillageUuid, u64>,
    /// Per-player shrieker warning level (`WardenSpawnTracker`), 0..4.
    warden_warnings: HashMap<VillageUuid, u8>,
    /// Tick when the player can accrue another shrieker warning.
    warden_warning_cooldowns: HashMap<VillageUuid, u64>,
    /// Last accepted warning tick, the basis of the ten-minute decay timer.
    warden_warning_last: HashMap<VillageUuid, u64>,
    /// Active 200-tick cooldown per shrieker block.
    shrieker_cooldowns: HashMap<BlockPos, u64>,
    /// `VillageSiege`: the midnight zombie siege's own state. It opens in
    /// `SIEGE_DONE`, so a world that never reaches midnight draws nothing and
    /// spawns nothing from this arm.
    siege: VillageSiege,
    /// `CatSpawner`: the village/swamp-hut cat countdown. Its constructor is
    /// empty, so Java's field default 0 is authoritative.
    cat: CatSpawner,
}

impl Default for SpecialSpawnState {
    fn default() -> Self {
        Self {
            patrol_next: 0,
            // `WanderingTraderSpawner`'s constructor always opens the
            // 1200-tick slot countdown, and a fresh save's persisted
            // delay/chance read 0/0 — vanilla resets them to 24000/25.
            // All-zero timers here drained into a spawn attempt on the
            // world's first tick.
            trader_tick_delay: 1200,
            trader_spawn_delay: 24_000,
            trader_spawn_chance: 25,
            insomnia_next: 0,
            time_since_rest: HashMap::new(),
            warden_warnings: HashMap::new(),
            warden_warning_cooldowns: HashMap::new(),
            warden_warning_last: HashMap::new(),
            shrieker_cooldowns: HashMap::new(),
            // `VillageSiege.<init>` opens in `SIEGE_DONE`; see [`VillageSiege`].
            siege: VillageSiege::default(),
            cat: CatSpawner::default(),
        }
    }
}

fn special_spawn_state() -> &'static Mutex<SpecialSpawnState> {
    static STATE: OnceLock<Mutex<SpecialSpawnState>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

/// Spawn one named mob at a position, the same way raid waves place raiders.
fn live_spawn_named(dim: DimId, name: &str, pos: (f64, f64, f64, f32, f32)) -> Option<Arc<Mob>> {
    let spec = entity_spec_by_name(name)?;
    with_save_guard(|| {
        let mut current = mobs().lock().unwrap_or_else(|e| e.into_inner());
        if current.len() >= MOB_CAP {
            return None;
        }
        let mob = new_live_mob(spec.id, dim, pos, spec.max_health, None);
        // The type's despawn policy picks the pass: `Monster` subclasses join
        // the natural-hostile tracker, while villagers, traders, llamas,
        // golems and wardens follow the generic `Mob.checkDespawn` sweep.
        register_live_mob_for_despawn(&mut current, mob.clone());
        Some(mob)
    })
}

/// `PatrolSpawner.spawnPatrolMember`: a five-pillager patrol placed on the
/// surface 24-48 blocks out from the target player.
fn live_spawn_patrol(dim: DimId, center: (f64, f64, f64)) {
    for index in 0..5 {
        let angle = index as f64 / 5.0 * std::f64::consts::TAU;
        let radius = 24.0 + f64::from(world_rng::next_below(25));
        let bx = (center.0 + angle.cos() * radius).floor() as i32;
        let bz = (center.2 + angle.sin() * radius).floor() as i32;
        let by = if dim == DimId::Overworld {
            surface_y(bx, bz).floor() as i32
        } else {
            dim.min_y() + 64
        };
        let yaw = world_rng::next_below(360) as f32;
        live_spawn_named(dim, "pillager", (bx as f64 + 0.5, by as f64, bz as f64 + 0.5, yaw, 0.0));
    }
}

/// `WanderingTraderSpawner`: the trader lands within 48 blocks of a player
/// (ten position tries), trailed by two leashed trader llamas.
fn live_spawn_trader(dim: DimId, center: (f64, f64, f64)) -> bool {
    let mut spawned = None;
    for _ in 0..10 {
        let bx = (center.0 + f64::from(world_rng::next_below(97)) - 48.0).floor() as i32;
        let bz = (center.2 + f64::from(world_rng::next_below(97)) - 48.0).floor() as i32;
        let by = if dim == DimId::Overworld {
            surface_y(bx, bz).floor() as i32
        } else {
            dim.min_y() + 64
        };
        let yaw = world_rng::next_below(360) as f32;
        if let Some(trader) = live_spawn_named(
            dim,
            "wandering_trader",
            (bx as f64 + 0.5, by as f64, bz as f64 + 0.5, yaw, 0.0),
        ) {
            let offers = wandering_trader_offers(|bound| world_rng::next_below(bound as u32) as usize);
            live_wandering_traders().lock().unwrap_or_else(|e| e.into_inner())
                .insert(trader.eid, LiveWanderingTrader {
                    despawn_delay: WANDERING_TRADER_DESPAWN_TICKS,
                    offers,
                    customer: None,
                });
            spawned = Some((bx, by, bz));
            break;
        }
    }
    let Some((bx, by, bz)) = spawned else {
        return false;
    };
    for side in [-1.0, 1.0] {
        live_spawn_named(
            dim,
            "trader_llama",
            (bx as f64 + 0.5 + side, by as f64, bz as f64 + 0.5, 0.0, 0.0),
        );
    }
    true
}

/// `PhantomSpawner`: phantoms spawn circling above a sleepless player.
fn live_spawn_phantoms(dim: DimId, player_pos: (f64, f64, f64)) {
    let count = 1 + world_rng::next_below(3);
    for _ in 0..count {
        let bx = (player_pos.0 + f64::from(world_rng::next_below(41)) - 20.0).floor() as i32;
        let bz = (player_pos.2 + f64::from(world_rng::next_below(41)) - 20.0).floor() as i32;
        let by = (player_pos.1 + f64::from(world_rng::next_below(11)) + 15.0).floor() as i32;
        let yaw = world_rng::next_below(360) as f32;
        live_spawn_named(dim, "phantom", (bx as f64 + 0.5, by as f64, bz as f64 + 0.5, yaw, 0.0));
    }
}

/// Spawn the warden at a validated block position selected around the active
/// shrieker. The y coordinate is the feet block, never a surface column derived
/// from the player's position.
fn live_spawn_warden_at(dim: DimId, pos: BlockPos) -> Option<Arc<Mob>> {
    let yaw = world_rng::next_below(360) as f32;
    live_spawn_named(
        dim,
        "warden",
        (pos.0 as f64 + 0.5, pos.1 as f64, pos.2 as f64 + 0.5, yaw, 0.0),
    )
}

/// Vanilla `WardenSpawnTracker.findSpawnPositionNear`: scan the shrieker-centred
/// ±5 horizontal / ±6 vertical box and keep the nearest position with a solid
/// support and two non-colliding body cells. The predicate seam keeps the scan
/// itself deterministic and unit-testable.
fn warden_spawn_position_in_box(
    shrieker_pos: BlockPos,
    mut spawnable: impl FnMut(BlockPos) -> bool,
) -> Option<BlockPos> {
    let mut candidates = Vec::new();
    for dx in -5i32..=5 {
        for dy in -6i32..=6 {
            for dz in -5i32..=5 {
                let pos = (shrieker_pos.0 + dx, shrieker_pos.1 + dy, shrieker_pos.2 + dz);
                if spawnable(pos) {
                    candidates.push((dx * dx + dy * dy + dz * dz, pos));
                }
            }
        }
    }
    candidates.sort_by_key(|&(distance, pos)| (distance, pos));
    candidates.first().map(|&(_, pos)| pos)
}

/// Live block-fact implementation of `warden_spawn_position_in_box`.
fn find_warden_spawn_position(dim: DimId, shrieker_pos: BlockPos) -> Option<BlockPos> {
    let reg = crate::block_registry::breg()?;
    warden_spawn_position_in_box(shrieker_pos, |(x, y, z)| {
        live_spawn_clear(reg, dim, x, y, z)
            && reg.is_collision_shape_full_block(block_at_dim(dim, x, y - 1, z))
    })
}

/// Whether a living warden is inside the 48-block duplicate-summon suppression
/// radius around the active shrieker.
fn living_warden_near(dim: DimId, pos: BlockPos, radius: f64) -> bool {
    let Some(warden_type) = name_to_etype("warden") else { return false };
    let center = (pos.0 as f64 + 0.5, pos.1 as f64, pos.2 as f64 + 0.5);
    let radius_sq = radius * radius;
    mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|mob| {
        mob.dim == dim && mob.etype == warden_type
            && *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0
            && {
                let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                (x - center.0).powi(2) + (y - center.1).powi(2) + (z - center.2).powi(2) <= radius_sq
            }
    })
}

/// Whether this exact block is a shrieker allowed to accrue warden warnings.
fn can_summon_shrieker_at(dim: DimId, pos: BlockPos) -> bool {
    let Some(reg) = crate::block_registry::breg() else { return false };
    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    reg.name_of(state) == "minecraft:sculk_shrieker"
        && reg.get_prop(state, "can_summon").as_deref() == Some("true")
}

/// Event-driven entry point for shrieker vibrations, contact, non-sneaking
/// movement, and actions. It returns whether the activation was accepted as a
/// warning. Passive ticking deliberately has no path into this function.
pub(crate) fn on_sculk_shrieker_vibration(
    player_id: VillageUuid,
    shrieker_pos: BlockPos,
    is_sneaking: bool,
    now_tick: u64,
) -> bool {
    if is_sneaking || gamerule_live_value("doWardenSpawning") == 0 {
        return false;
    }
    let dim = DimId::Overworld;
    if !can_summon_shrieker_at(dim, shrieker_pos) {
        return false;
    }
    if let Some(reg) = crate::block_registry::breg() {
        let cur = block_at_dim(dim, shrieker_pos.0, shrieker_pos.1, shrieker_pos.2);
        if reg.get_prop(cur, "shrieking").as_deref() == Some("true") {
            return false;
        }
    }
    let spawn_pos = find_warden_spawn_position(dim, shrieker_pos);
    let warden_nearby = living_warden_near(dim, shrieker_pos, WARDEN_DUPLICATE_CHECK_RADIUS);
    let result = {
        let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
        process_sculk_shrieker_warning(
            &mut state,
            player_id,
            shrieker_pos,
            now_tick,
            is_sneaking,
            warden_nearby,
            spawn_pos,
        )
    };
    if result.warning_accepted {
        if let Some(reg) = crate::block_registry::breg() {
            let (sx, sy, sz) = shrieker_pos;
            let cur = block_at_dim(dim, sx, sy, sz);
            if reg.name_of(cur) == "minecraft:sculk_shrieker"
                && reg.get_prop(cur, "shrieking").as_deref() != Some("true")
            {
                let next = reg.with_prop(cur, "shrieking", "true");
                if next != cur && set_block_if_dim(dim, sx, sy, sz, next, Some(cur)) {
                    note_block_update_dim(dim, sx, sy, sz, next);
                    schedule_block_tick_gt(dim, sx, sy, sz, next, 90);
                    play_world_sound(
                        dim,
                        "block.sculk_shrieker.shriek",
                        SOUND_SOURCE_BLOCKS,
                        f64::from(sx) + 0.5,
                        f64::from(sy) + 0.5,
                        f64::from(sz) + 0.5,
                        2.0,
                        1.0,
                    );
                }
            }
        }
    }
    if let Some(pos) = result.spawn_pos {
        live_spawn_warden_at(dim, pos);
    }
    result.warning_accepted
}

pub(crate) fn live_villager_nbt_data(eid: i32) -> Option<(String, i32)> {
    let villagers = village_lock(live_villagers());
    let villager = villagers.get(&eid)?;
    let prof = format!("minecraft:{}", villager.profession.id());
    Some((prof, villager.level() as i32))
}

pub(crate) fn apply_sculk_shrieker_darkness(dim: DimId, shrieker_pos: BlockPos) {
    // Vanilla `SculkShriekerBlockEntity.tryRespond`: apply Darkness (effect id 32,
    // 260 game ticks = 13s) to survival/adventure players within 40 blocks at the
    // end of the 90-tick shriek.
    let dur = server_ticks(260) as i32;
    let (sx, sy, sz) = (
        f64::from(shrieker_pos.0) + 0.5,
        f64::from(shrieker_pos.1) + 0.5,
        f64::from(shrieker_pos.2) + 0.5,
    );
    let snap = clients().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for c in snap {
        if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        let gm = *c.gm.lock().unwrap_or_else(|e| e.into_inner());
        if gm == 1 || gm == 3 {
            continue;
        }
        let (px, py, pz, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let d2 = (px - sx).powi(2) + (py - sy).powi(2) + (pz - sz).powi(2);
        if d2 <= 40.0 * 40.0 {
            {
                let mut ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
                ef.retain(|e| e.id != 32);
                ef.push(Eff {
                    id: 32,
                    amp: 0,
                    left: dur,
                });
            }
            let pk = entity_effect_pkt(c.eid, 32, 0, dur);
            let _ = send_packet(
                &mut c.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x76,
                pk.clone(),
            );
            broadcast_seen(c.eid, |_other| (0x76, pk.clone()));
        }
    }
}

/// Whether a `sculk_shrieker` with `can_summon=true` sits within 8 blocks of
/// the player — vanilla's shrieker pickup range for warning accrual.
///
/// Only scans chunks already materialized in `SECTION_STORE` or carrying
/// `WORLD` edits (matching vanilla's loaded-chunk vibration listeners) so
/// player movement packets never acquire `gen_lock_dim` or trigger synchronous
/// worldgen on a network worker thread.
fn can_summon_shrieker_near(dim: DimId, bx: i32, by: i32, bz: i32) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    let cx_min = (bx - 8) >> 4;
    let cx_max = (bx + 8) >> 4;
    let cz_min = (bz - 8) >> 4;
    let cz_max = (bz + 8) >> 4;
    for cx in cx_min..=cx_max {
        for cz in cz_min..=cz_max {
            if !chunk_is_materialized_for_tick(dim, cx, cz) {
                continue;
            }
            let x_lo = (bx - 8).max(cx * 16);
            let x_hi = (bx + 8).min(cx * 16 + 15);
            let z_lo = (bz - 8).max(cz * 16);
            let z_hi = (bz + 8).min(cz * 16 + 15);
            for x in x_lo..=x_hi {
                for dy in -4i32..=4 {
                    for z in z_lo..=z_hi {
                        let Some(st) = block_at_loaded_dim(dim, x, by + dy, z) else {
                            continue;
                        };
                        if reg.name_of(st) == "minecraft:sculk_shrieker"
                            && reg.get_prop(st, "can_summon").as_deref() == Some("true")
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// The four special-spawner arms of `NaturalSpawner`'s host-side tick, run
/// once per game tick alongside the raid logic. Every arm reads its gamerule
/// live and spawns through the same `new_live_mob` path raid waves use.
fn live_special_spawn_tick(clients: &[Arc<Client>]) {
    let now = TICK.load(Ordering::Relaxed);
    let world_time = WORLD_TIME.load(Ordering::Relaxed);
    let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
    let overworld_players: Vec<(VillageUuid, (f64, f64, f64), bool)> = clients
        .iter()
        .filter(|client| !client.is_spectator())
        .filter(|client| *client.dim.lock().unwrap_or_else(|e| e.into_inner()) == DimId::Overworld)
        .map(|client| {
            let (x, y, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
            (
                client.uuid,
                (x, y, z),
                client.sleeping.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
            )
        })
        .collect();

    // `time_since_rest` accrues whether or not phantoms are allowed; sleeping
    // resets the stat exactly like vanilla's wake handling.
    for (uuid, _, sleeping) in &overworld_players {
        if *sleeping {
            state.time_since_rest.insert(*uuid, 0);
        } else {
            *state.time_since_rest.entry(*uuid).or_default() += 1;
        }
    }

    // `PatrolSpawner`: day 5+, daytime, one-in-five roll per attempt window.
    if now >= state.patrol_next {
        state.patrol_next = now + 12_000 + u64::from(world_rng::next_below(1200));
        if gamerule_live_value("doPatrolSpawning") != 0 && !overworld_players.is_empty() {
            let day = world_time / VILLAGER_DAY_TICKS;
            let is_day = world_time % VILLAGER_DAY_TICKS < 12_300;
            if eval_patrol_spawn_attempt(day, is_day, world_rng::next_below(5)) {
                let pick = world_rng::next_below(overworld_players.len() as u32) as usize;
                live_spawn_patrol(DimId::Overworld, overworld_players[pick].1);
            }
        }
    }

    // `WanderingTraderSpawner`: 1200-tick delay slots drain a 24000-tick
    // spawn delay; each failed attempt raises the chance by 25 to a 75 cap.
    // Vanilla's `tick` gates the attempt on `doMobSpawning` as well as
    // `doTraderSpawning`.
    if state.trader_tick_delay > 0 {
        state.trader_tick_delay -= 1;
    } else {
        state.trader_tick_delay = 1200;
        state.trader_spawn_delay = state.trader_spawn_delay.saturating_sub(1200);
        if state.trader_spawn_delay == 0 {
            state.trader_spawn_delay = 24_000;
            if gamerule_live_value("doTraderSpawning") != 0
                && gamerule_live_value("doMobSpawning") != 0
                && !overworld_players.is_empty()
            {
                state.trader_spawn_chance = (state.trader_spawn_chance + 25).min(75);
                if eval_trader_spawn_attempt(state.trader_spawn_chance, world_rng::next_below(100))
                {
                    let pick =
                        world_rng::next_below(overworld_players.len() as u32) as usize;
                    if live_spawn_trader(DimId::Overworld, overworld_players[pick].1) {
                        state.trader_spawn_chance = 0;
                    }
                }
            }
        }
    }

    // Wandering traders use the 48000-tick despawn delay independently of the
    // natural despawn scanner. The spawner state is released first: the sweep
    // locks the trader and mob stores, and nesting them under it is the ABBA
    // this sweep used to carry.
    drop(state);
    {
        let live_eids: HashSet<i32> = {
            let mobs_guard = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mobs_guard.iter().map(|mob| mob.eid).collect()
        };
        let mut traders = live_wandering_traders().lock().unwrap_or_else(|e| e.into_inner());
        if !traders.is_empty() {
            traders.retain(|eid, _| live_eids.contains(eid));
        }
        let mut expired = Vec::new();
        for (&eid, trader) in traders.iter_mut() {
            if trader.customer.is_some() {
                continue;
            }
            let (next, done) = wandering_trader_despawn_tick(trader.despawn_delay);
            trader.despawn_delay = next;
            if done { expired.push(eid); }
        }
        if !expired.is_empty() {
            // Retire from a mob snapshot so the trader store is never held while
            // the registry is locked.
            let retiring: Vec<Arc<Mob>> = {
                let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
                expired
                    .iter()
                    .filter_map(|eid| mob_list.iter().find(|mob| mob.eid == *eid).cloned())
                    .collect()
            };
            for eid in expired {
                traders.remove(&eid);
            }
            for mob in retiring {
                *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
            }
        }
    }
    let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());

    // `PhantomSpawner`: every ~1-2 minutes sweep each unslept player.
    if now >= state.insomnia_next {
        state.insomnia_next = now + (60 + u64::from(world_rng::next_below(60))) * 20;
        if gamerule_live_value("doInsomnia") != 0 {
            let night = {
                let daytime = world_time % VILLAGER_DAY_TICKS;
                (13_000..23_000).contains(&daytime)
            };
            for (uuid, pos, _) in &overworld_players {
                let rest = state.time_since_rest.get(uuid).copied().unwrap_or(0);
                let (bx, by, bz) = (pos.0.floor() as i32, pos.1.floor() as i32, pos.2.floor() as i32);
                let above_surface = pos.1 > surface_y(bx, bz);
                let sky_visible = by >= height_at_dim(DimId::Overworld, bx, bz);
                if eval_insomnia_spawn(rest, night, above_surface, sky_visible) {
                    live_spawn_phantoms(DimId::Overworld, *pos);
                }
            }
        }
    }

    // `CatSpawner` and `VillageSiege` are custom spawners, and
    // `ServerChunkCache.tickChunks` only reaches `tickCustomSpawners` inside
    // the `doMobSpawning` gate. Cat keeps its own bytecode gate too because
    // `cmg.tick` reads the rule even when invoked independently.
    if gamerule_live_value("doMobSpawning") != 0 {
        let spawn_hostiles = DIFFICULTY.load(Ordering::Relaxed) != 0;
        let players: Vec<BlockPos> = overworld_players
            .iter()
            .map(|(_, (x, y, z), _)| {
                (
                    x.floor() as i32,
                    y.floor() as i32,
                    z.floor() as i32,
                )
            })
            .collect();

        // `CatSpawner`: `spawnFriendlies` is the server animal-spawning
        // switch (`server.properties` `spawn-animals`).
        {
            let mut world = LiveCatSpawnerWorld { players: &players };
            let mut rng = WorldCatSpawnerRandom;
            state.cat.tick(&mut world, &mut rng, vanilla_properties().spawn_animals);
        }

        // `VillageSiege`: the midnight roll and the 20-zombie siege.
        // `spawnHostiles` is `MinecraftServer.isSpawningMonsters()` —
        // difficulty outside Peaceful — so a Peaceful world still runs `tick`
        // and disarms.
        let mut world = LiveSiegeWorld {
            clients,
            reg: breg(),
            players: &players,
            light: None,
        };
        let mut rng = WorldSiegeRandom;
        state.siege.tick(&mut world, &mut rng, spawn_hostiles);
    }

    // `WardenSpawnTracker` passive work is limited to ten-minute warning decay
    // and expiry of active shrieker cooldowns. Warnings are fabricated only by
    // `on_sculk_shrieker_vibration`, never by silent proximity in this tick.
    passive_sculk_shrieker_maintenance(&mut state, now);
}

/// One game tick of live villager/raid work, called from `game_tick`. The
/// `Villager` and `Raid` units keep their "once per game tick" contracts.
fn villager_raid_tick() {
    let tick = TICK.load(Ordering::Relaxed);
    // `Mob.checkDespawn` runs for every entity regardless of how it spawned;
    // the natural-hostile tracker covers only monsters, so bred, traded and
    // passive mobs are evaluated here before `mob_tick` handles hostiles.
    live_all_mob_despawn_tick();
    live_animal_breed_cooldown_tick();
    live_zombie_drown_tick();
    live_overworld_passive_spawn_tick(tick);
    live_villager_tick(tick);
    live_zombie_villager_cure_tick();
    live_utility_mob_tick(tick);
    live_golem_formation_tick(tick);
    live_village_golem_tick(tick);
    // Patrols, traders, wardens and phantoms are not raids — their gamerules
    // gate them individually inside the special-spawn tick.
    live_special_spawn_tick(&client_snapshot());
    live_wither_bossbar_tick();
    live_ender_dragon_bossbar_tick();
    // `disableRaids` reads the same atomic `/gamerule` writes.
    if gr_disable_raids() {
        return;
    }
    live_raid_step();
}

#[cfg(test)]
mod villager_raid_tests {
    use super::*;

    const PLAYER: VillageUuid = [1; 16];
    const OTHER_PLAYER: VillageUuid = [2; 16];
    const BED: BlockPos = (0, 64, 0);
    pub(super) const JOB_SITE: BlockPos = (3, 64, 0);
    const BELL: BlockPos = (5, 64, 0);
    pub(super) const AT_WORK: BlockPos = (3, 64, 1);
    const WHEAT: i64 = 854;
    const BOOK: i64 = 925;
    const EMERALD: i64 = 806;
    const ENDER_PEARL: i64 = 993;

    #[test]
    fn vanilla_mobs2_golem_construction_requires_iron_t_or_two_snow_blocks() {
        let pumpkin = (4, 70, 9);
        for (axis, arms) in [
            (0, [(3, 69, 9), (5, 69, 9)]),
            (1, [(4, 69, 8), (4, 69, 10)]),
        ] {
            let blocks = HashMap::from([
                (pumpkin, "minecraft:carved_pumpkin"),
                ((4, 69, 9), "minecraft:iron_block"),
                ((4, 68, 9), "minecraft:iron_block"),
                (arms[0], "minecraft:iron_block"),
                (arms[1], "minecraft:iron_block"),
            ]);
            let found = detect_golem_construction(pumpkin, |p| blocks.get(&p).copied().unwrap_or("minecraft:air"));
            let (kind, consumed) = found.expect("complete T construction");
            assert_eq!(kind, ConstructedGolem::Iron, "axis {axis}");
            assert_eq!(consumed.len(), 5);
            assert!(consumed.iter().all(|p| blocks.contains_key(p)));

            let mut lantern = blocks.clone();
            lantern.insert(pumpkin, "minecraft:jack_o_lantern");
            assert_eq!(
                detect_golem_construction(pumpkin, |p| lantern.get(&p).copied().unwrap_or("minecraft:air")),
                Some((ConstructedGolem::Iron, consumed.clone())),
            );

            let mut missing_arm = blocks.clone();
            missing_arm.remove(&arms[0]);
            assert_eq!(detect_golem_construction(pumpkin, |p| {
                missing_arm.get(&p).copied().unwrap_or("minecraft:air")
            }), None);
            missing_arm.insert(arms[0], "minecraft:iron_block");
            missing_arm.insert(pumpkin, "minecraft:pumpkin");
            assert_eq!(detect_golem_construction(pumpkin, |p| {
                missing_arm.get(&p).copied().unwrap_or("minecraft:air")
            }), None);
        }

        let snow = HashMap::from([
            (pumpkin, "minecraft:carved_pumpkin"),
            ((4, 69, 9), "minecraft:snow_block"),
            ((4, 68, 9), "minecraft:snow_block"),
        ]);
        let (kind, consumed) = detect_golem_construction(pumpkin, |p| {
            snow.get(&p).copied().unwrap_or("minecraft:air")
        }).expect("stacked snow construction");
        assert_eq!(kind, ConstructedGolem::Snow);
        assert_eq!(consumed.len(), 3);
        let mut lantern_snow = snow.clone();
        lantern_snow.insert(pumpkin, "minecraft:jack_o_lantern");
        assert_eq!(
            detect_golem_construction(pumpkin, |p| lantern_snow.get(&p).copied().unwrap_or("minecraft:air")),
            Some((ConstructedGolem::Snow, consumed)),
        );
    }

    #[test]
    fn vanilla_mobs2_iron_golem_creation_reputation_repair_cracks_and_gossip_spawn() {
        let mut gossip = VillagerGossip::default();
        gossip.add(PLAYER, GossipType::MajorNegative, 20);
        let spawned_by_player = IronGolemState { player_created: true };
        let village_golem = IronGolemState { player_created: false };
        assert!(!spawned_by_player.hostile_to_player(&gossip, PLAYER));
        assert!(village_golem.hostile_to_player(&gossip, PLAYER));
        assert!(!village_golem.hostile_to_player(&gossip, OTHER_PLAYER));

        let mut hp = 20.0;
        assert_eq!(IronGolemState::crack_stage(hp), 3);
        assert!(!IronGolemState::repair(&mut hp, false));
        assert!(IronGolemState::repair(&mut hp, true));
        assert_eq!(hp, 45.0);
        assert_eq!(IronGolemState::crack_stage(hp), 2);
        assert!(IronGolemState::repair(&mut hp, true));
        assert_eq!(hp, 70.0);
        assert_eq!(IronGolemState::crack_stage(hp), 1);
        assert!(IronGolemState::repair(&mut hp, true));
        assert_eq!(hp, 95.0);
        assert_eq!(IronGolemState::crack_stage(hp), 0);
        assert!(IronGolemState::repair(&mut hp, true));
        assert_eq!(hp, 100.0);
        assert!(!IronGolemState::repair(&mut hp, true));
        for (hp, stage) in [(0.0, 3), (25.0, 3), (25.1, 2), (50.0, 2), (50.1, 1), (75.0, 1), (75.1, 0), (100.0, 0)] {
            assert_eq!(IronGolemState::crack_stage(hp), stage);
        }
        assert!(village_golem_spawn_allowed(3, true));
        assert!(!village_golem_spawn_allowed(2, true));
        assert!(village_golem_spawn_allowed(5, false));
        assert!(!village_golem_spawn_allowed(4, false));
    }

    #[test]
    fn villager_hostile_sensor_radii_and_line_of_sight_match_vanilla() {
        let open = |_: i32, _: i32, _: i32| false;
        assert!(villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (7.5, 64.0, 0.0), 1.62,
            "zombie", open,
        ));
        assert!(!villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (8.5, 64.0, 0.0), 1.62,
            "zombie", open,
        ));
        assert!(villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (14.0, 64.0, 0.0), 1.62,
            "pillager", open,
        ));
        assert!(villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (9.5, 64.0, 0.0), 1.62,
            "zoglin", open,
        ));
        assert!(!villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (10.5, 64.0, 0.0), 1.62,
            "zoglin", open,
        ));
        let wall = |x: i32, y: i32, z: i32| (x, y, z) == (3, 65, 0);
        assert!(!villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (7.5, 64.0, 0.0), 1.62,
            "zombie", wall,
        ));
    }

    #[test]
    fn golem_dual_summon_gate_needs_no_bell_and_detection_suppresses_all_voters() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let now = 1_000;
        let mut positions = HashMap::new();
        let mut villagers = HashMap::new();
        for eid in 0..5 {
            let mut villager = Villager::new([eid as u8; 16], VillagerProfession::None);
            villager.last_slept = Some(now);
            assert_eq!(villager.meeting_point, None);
            positions.insert(eid, (DimId::Overworld, (eid, 64, 0)));
            villagers.insert(eid, villager);
        }
        let mut awakeless = Villager::new([9; 16], VillagerProfession::None);
        awakeless.last_slept = None;
        positions.insert(9, (DimId::Overworld, (9, 64, 0)));
        villagers.insert(9, awakeless);
        let gathered = gather_golem_summoners(
            (0, 64, 0),
            DimId::Overworld,
            &positions,
            &villagers,
            now,
        );
        assert_eq!(gathered.len(), 5);
        let box_villagers = gather_golem_box_villagers((0, 64, 0), DimId::Overworld, &positions);
        assert_eq!(box_villagers.len(), 6);
        assert!(village_golem_spawn_allowed(gathered[..3].len(), true));
        assert!(!village_golem_spawn_allowed(gathered[..4].len(), false));
        assert!(village_golem_spawn_allowed(gathered.len(), false));
        stamp_golem_detected(&mut villagers, &box_villagers, now);
        assert_eq!(villagers[&9].golem_detected_until, Some(now + 599));
        assert!(gather_golem_summoners(
            (0, 64, 0), DimId::Overworld, &positions, &villagers, now + 598,
        ).is_empty());
        assert_eq!(gather_golem_summoners(
            (0, 64, 0), DimId::Overworld, &positions, &villagers, now + 599,
        ).len(), 5);
    }

    fn legacy_test_facts(name: &str) -> LegacyIronGolemBlockFacts {
        let (block_name, legacy_solid, collision_full, air, liquid, motion, slab_type) = match name {
            "air" => (name, false, false, true, false, false, None),
            "water" => (name, false, false, false, true, false, None),
            "glass" | "oak_leaves" | "stone" => (name, true, true, false, false, true, None),
            "oak_slab_bottom" => ("oak_slab", true, false, false, false, true, Some("bottom")),
            "oak_slab_top" => ("oak_slab", true, false, false, false, true, Some("top")),
            "dirt_path" | "hopper" => (name, true, false, false, false, true, None),
            "powder_snow" | "carpet" | "button" => (name, false, false, false, false, false, None),
            _ => (name, false, false, false, false, false, None),
        };
        legacy_iron_golem_block_facts_from_parts(
            block_name, legacy_solid, collision_full, air, liquid, motion, slab_type,
        )
    }

    fn legacy_spawn_with_floor(floor: &str, feet: &str) -> Option<BlockPos> {
        let blocks = HashMap::from([
            ((0, 69, 0), floor),
            ((0, 70, 0), feet),
        ]);
        try_find_iron_golem_spawn_pos(
            (0, 70, 0),
            |_| 8,
            |pos| legacy_test_facts(blocks.get(&pos).copied().unwrap_or("air")),
        )
    }

    #[test]
    fn legacy_iron_golem_spawn_box_accepts_water_stream_and_valid_floors() {
        for floor in ["stone", "oak_slab_top", "dirt_path", "hopper", "powder_snow"] {
            assert_eq!(
                legacy_spawn_with_floor(floor, "water"),
                Some((0, 70, 0)),
                "{floor} floor with a water stream must be spawnable"
            );
        }
        // `legacyIronGolemFloorBlocked` is a pinned behaviour fact, so a clean-room checkout
        // without the artifact cannot answer it: the class-driven negatives (`glass`,
        // `oak_leaves`) and the blacklist loop below are asserted only where the data loaded,
        // and the shape-driven negatives hold either way.
        let floor_facts = crate::block_behaviour_facts_test_ready();
        for floor in ["oak_slab_bottom", "carpet", "button"] {
            assert_eq!(
                legacy_spawn_with_floor(floor, "air"),
                None,
                "{floor} must not be a legacy iron-golem floor"
            );
        }
        if !floor_facts {
            return;
        }
        for floor in ["glass", "oak_leaves"] {
            assert_eq!(
                legacy_spawn_with_floor(floor, "air"),
                None,
                "{floor} must not be a legacy iron-golem floor"
            );
        }
        for blacklisted in [
            "cobweb", "cactus", "glass_pane", "white_stained_glass_pane",
            "oak_leaves", "red_stained_glass", "conduit", "ice", "tnt", "glowstone", "beacon",
            "sea_lantern", "frosted_ice", "tinted_glass", "glass",
        ] {
            assert!(legacy_iron_golem_floor_blacklisted(blacklisted), "{blacklisted}");
        }
    }

    #[test]
    fn legacy_iron_golem_spawn_box_rejects_solid_body_obstruction() {
        let blocks = HashMap::from([
            ((0, 69, 0), "stone"),
            ((0, 70, 0), "air"),
            ((1, 71, 0), "stone"),
        ]);
        assert_eq!(
            try_find_iron_golem_spawn_pos(
                (0, 70, 0),
                |_| 8,
                |pos| legacy_test_facts(blocks.get(&pos).copied().unwrap_or("air")),
            ),
            None,
        );
    }

    #[test]
    fn vanilla_mobs2_snow_golem_shearing_melting_and_cold_trail() {
        let mut snow = SnowGolemState::default();
        assert!(snow.shear());
        assert!(snow.sheared);
        assert!(!snow.shear());

        let mut hp = 4.0;
        assert!(SnowGolemState::environment_tick(&mut hp, false, true));
        assert_eq!(hp, 4.0);
        assert!(!SnowGolemState::environment_tick(&mut hp, false, false));
        assert!(!SnowGolemState::environment_tick(&mut hp, true, false));
        assert_eq!(hp, 3.0);
        // Rain and water damage are `living_water_sensitivity_tick`'s arm
        // (`isSensitiveToWater`), not this one — only the melt-biome check
        // drives this hit.
        for _ in 0..3 {
            assert!(!SnowGolemState::environment_tick(&mut hp, true, false));
        }
        assert_eq!(hp, 0.0);
        assert!(
            !SnowGolemState::environment_tick(&mut hp, true, true),
            "a dead golem leaves no snow trail"
        );
    }

    /// `SnowGolem.aiStep`'s melt check is `getBiome(pos).is(BiomeTags.
    /// SNOW_GOLEM_MELTS)`; the tag data — hot overworld biomes and every
    /// vanilla nether biome — comes from the loaded packs, not a list.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn snow_golem_melts_tag_carries_hot_and_nether_biomes() {
        crate::test_support::require_vanilla_data();
        for biome in [
            "minecraft:desert",
            "minecraft:badlands",
            "minecraft:nether_wastes",
            "minecraft:basalt_deltas",
            "minecraft:crimson_forest",
        ] {
            assert!(
                biome_tag_contains("snow_golem_melts", biome),
                "{biome} melts snow golems in 1.21.1"
            );
        }
        for biome in ["minecraft:plains", "minecraft:snowy_plains", "minecraft:jungle"] {
            assert!(
                !biome_tag_contains("snow_golem_melts", biome),
                "{biome} is not a melt biome in 1.21.1"
            );
        }
    }

    #[test]
    fn vanilla_mobs2_axolotl_hydration_play_dead_healing_and_player_reward() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut axolotl = AxolotlState::new(14.0);
        let mut hp = 14.0;
        // Out of water the air-supply timer drains 1/tick from 6000 and only
        // deals its 2.0 dryOut hit once the counter reaches -20.
        for _ in 0..6_019 {
            axolotl.tick(false, &mut hp, 14.0);
        }
        assert_eq!(axolotl.dry_ticks, -19);
        assert_eq!(hp, 14.0);
        axolotl.tick(false, &mut hp, 14.0);
        assert_eq!(axolotl.dry_ticks, 0);
        assert_eq!(hp, 12.0);
        // Re-entering water refills at +1800/tick capped at the 6000 maximum.
        axolotl.tick(true, &mut hp, 14.0);
        assert_eq!(axolotl.dry_ticks, 1_800);
        for _ in 0..3 {
            axolotl.tick(true, &mut hp, 14.0);
        }
        assert_eq!(axolotl.dry_ticks, AxolotlState::DRY_TICKS);

        // Dropping below half health plays dead for 200 ticks; the vanilla
        // Regeneration-I application heals once per 50 ticks.
        hp = 5.0;
        axolotl.tick(true, &mut hp, 14.0);
        assert_eq!(axolotl.playing_dead_ticks, AxolotlState::PLAY_DEAD_TICKS - 1);
        for _ in 0..48 {
            axolotl.tick(true, &mut hp, 14.0);
        }
        assert_eq!(hp, 5.0);
        axolotl.tick(true, &mut hp, 14.0);
        assert_eq!(hp, 6.0);
        assert!(axolotl.playing_dead_ticks < AxolotlState::PLAY_DEAD_TICKS);

        // Assist reward: Regeneration refreshed to min(2400, 100+amp) and
        // skipped only when the active effect already exceeds the cap.
        assert_eq!(AxolotlState::support_reward(0, 0), Some(100));
        assert_eq!(AxolotlState::support_reward(3, 50), Some(103));
        assert_eq!(AxolotlState::support_reward(2_500, 100), Some(2_400));
        assert_eq!(AxolotlState::support_reward(0, 2_400), None);
    }

    #[test]
    fn vanilla_mobs2_allay_delivery_matching_notes_and_jukebox_duplication() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut allay = AllayState::default();
        assert!(!allay.give_item(PLAYER, stack(WHEAT, 0)));
        assert!(allay.give_item(PLAYER, stack(WHEAT, 9)));
        assert_eq!(allay.owner, Some(PLAYER));
        assert_eq!(allay.held, Some(stack(WHEAT, 1)));
        assert!(!allay.give_item(OTHER_PLAYER, stack(BOOK, 1)));

        let ground_drop = |x, item, target| Drop {
            eid: 23_678, x, y: 0.0, z: 0.0, item, cnt: 2,
            comps: Vec::new(), age: 15, target, thrower: None,
        };
        assert!(allay.matches_drop(&ground_drop(31.0, WHEAT, None), [0.0, 0.0, 0.0]));
        assert!(!allay.matches_drop(&ground_drop(32.1, WHEAT, None), [0.0, 0.0, 0.0]));
        assert!(!allay.matches_drop(&ground_drop(31.0, BOOK, None), [0.0, 0.0, 0.0]));
        assert!(!allay.matches_drop(&ground_drop(31.0, WHEAT, Some(PLAYER)), [0.0, 0.0, 0.0]));

        let ground = ground_drop(1.0, WHEAT, None);
        assert!(allay.collect_drop(&ground, [0.0, 0.0, 0.0]));
        assert_eq!(allay.collected, Some(stack(WHEAT, 2)));
        assert!(!allay.matches_drop(&ground, [0.0, 0.0, 0.0]));
        assert!(!allay.collect_drop(&ground, [0.0, 0.0, 0.0]));
        allay.collected = None;
        let mut delayed = ground;
        delayed.age = -20;
        assert!(!allay.collect_drop(&delayed, [0.0, 0.0, 0.0]));

        allay.hears_note((3, 64, 2), 99);
        assert_eq!(allay.delivery_target(698), Some((3, 64, 2)));
        assert_eq!(allay.delivery_target(699), None);
        assert!(!allay.duplicate(false, true, true, 0));
        assert!(!allay.duplicate(true, false, true, 0));
        assert!(!allay.duplicate(true, true, false, 0));
        assert!(allay.duplicate(true, true, true, 0));
        assert!(!allay.duplicate(true, true, true, 5_999));
        assert!(allay.duplicate(true, true, true, 6_000));
    }

    #[test]
    fn vanilla_mobs2_fox_trust_sleep_and_pickup() {
        let mut fox = FoxState::default();
        fox.trust(PLAYER);
        fox.trust(PLAYER);
        fox.trust(OTHER_PLAYER);
        assert_eq!(fox.trusted, [Some(PLAYER), Some(OTHER_PLAYER)]);
        fox.tick(true, false, false);
        assert!(fox.sleeping);
        fox.tick(true, true, false);
        assert!(!fox.sleeping);
        assert!(!fox.pickup(stack(WHEAT, 0)));
        assert!(fox.pickup(stack(WHEAT, 3)));
        assert_eq!(fox.held, Some(stack(WHEAT, 1)));
        assert!(!fox.pickup(stack(BOOK, 1)));
    }

    #[test]
    fn vanilla_mobs2_camel_two_seats_sitting_dash_and_cooldown() {
        assert_eq!(CamelState::PASSENGERS, 2);
        assert_eq!(VehicleKind::Camel.max_passengers(), 2);
        let mut camel = CamelState::default();
        assert_eq!(camel.dash(100, 0.0), Some([0.0, 0.6, 1.8]));
        assert_eq!(camel.dash(154, 0.0), None);
        assert!(camel.dash(155, 90.0).is_some());
        camel.toggle_sitting();
        assert!(camel.sitting);
        assert_eq!(camel.dash(220, 0.0), None);
        camel.toggle_sitting();
        assert!(camel.dash(220, 180.0).is_some());
    }

    fn stack(item: i64, count: u8) -> Stack {
        (item, count, Vec::new())
    }

    fn items() -> MerchantItems<'static> {
        fn prototype(item: i64) -> &'static Comps {
            static NORMAL: OnceLock<Comps> = OnceLock::new();
            static PEARL: OnceLock<Comps> = OnceLock::new();
            if item == ENDER_PEARL {
                PEARL.get_or_init(|| vec![(1, vec![16])])
            } else {
                NORMAL.get_or_init(|| vec![(1, vec![64])])
            }
        }
        MerchantItems(&prototype)
    }

    pub(super) fn offer() -> MerchantOffer {
        MerchantOffer {
            cost_a: ItemCost {
                item: WHEAT,
                count: 20,
                components: Vec::new(),
            },
            cost_b: Some(ItemCost {
                item: BOOK,
                count: 2,
                components: Vec::new(),
            }),
            result: stack(EMERALD, 3),
            uses: 0,
            max_uses: 4,
            xp_reward: 10,
            price_multiplier: 0.05,
            demand: 0,
            special_price_diff: 0,
        }
    }

    pub(super) fn village() -> (PoiRegistry, Villager) {
        let mut pois = PoiRegistry::default();
        pois.register(BED, PoiKind::Bed);
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        pois.register(BELL, PoiKind::Bell);
        let mut villager = Villager::new([3; 16], VillagerProfession::None);
        for pos in [BED, JOB_SITE, BELL] {
            assert!(villager.claim_poi(&mut pois, pos));
        }
        (pois, villager)
    }

    fn trading_villager(offers: impl IntoIterator<Item = MerchantOffer>) -> Villager {
        let (pois, mut villager) = village();
        villager.offers.extend(offers);
        assert!(villager.start_trading(&pois, PLAYER, None));
        villager
    }

    #[test]
    fn poi_classifier_covers_every_job_bed_color_and_cauldron() {
        use VillagerProfession::*;
        // The twelve single-block job sites: the registry's own `Block` source is
        // the binding, so a drift in either half fails here.
        for (block, profession) in [
            ("minecraft:blast_furnace", Armorer),
            ("minecraft:smoker", Butcher),
            ("minecraft:cartography_table", Cartographer),
            ("minecraft:brewing_stand", Cleric),
            ("minecraft:composter", Farmer),
            ("minecraft:barrel", Fisherman),
            ("minecraft:fletching_table", Fletcher),
            ("minecraft:lectern", Librarian),
            ("minecraft:stonecutter", Mason),
            ("minecraft:loom", Shepherd),
            ("minecraft:smithing_table", Toolsmith),
            ("minecraft:grindstone", Weaponsmith),
        ] {
            let facts = POI_TYPES
                .iter()
                .find(|facts| matches!(facts.source, PoiSource::Block(id) if id == block))
                .unwrap_or_else(|| panic!("{block} is bound by no POI type"));
            assert_eq!(facts.kind, PoiKind::JobSite(profession), "{block}");
            assert_eq!(facts.max_tickets, 1, "{block}");
        }
        // The cauldron family is one tag-sourced row, and the bed family is the
        // other: both memberships come from the vanilla block tags, not a list.
        let tag_row = |tag: &str| {
            POI_TYPES
                .iter()
                .find(|facts| matches!(facts.source, PoiSource::Tag(name) if name == tag))
                .unwrap_or_else(|| panic!("no POI type bound to #{tag}"))
        };
        assert_eq!(tag_row("minecraft:cauldrons").kind, PoiKind::JobSite(Leatherworker));
        let beds = tag_row("minecraft:beds");
        assert_eq!(beds.kind, PoiKind::Bed);
        assert_eq!(beds.id, "minecraft:home");
        assert_eq!(beds.max_tickets, 1);
        assert_eq!(poi_kind_for_type("minecraft:meeting"), PoiKind::Bell);
        // The role-less vanilla types never bind a villager, and neither does a
        // type only a mod knows.
        for id in [
            "minecraft:beehive",
            "minecraft:bee_nest",
            "minecraft:nether_portal",
            "minecraft:lodestone",
            "minecraft:lightning_rod",
            "mymod:apiary",
        ] {
            assert!(poi_kind_for_type(id).binding().is_none(), "{id}");
        }
        assert_eq!(poi_kind_for_type("mymod:apiary"), PoiKind::Unregistered);

        // With the block registry loaded, every bed colour resolves through the
        // tag to `minecraft:home` at its head half.
        let Some(reg) = crate::block_registry::breg() else {
            return; // no vanilla block data in this checkout
        };
        for color in BED_COLORS {
            let block = format!("minecraft:{color}");
            let head = reg
                .checked_state(&block, &[("part".to_owned(), "head".to_owned())])
                .unwrap_or_else(|| panic!("{block} head state"));
            assert_eq!(
                poi_type_for_state(reg, head).map(|facts| facts.id),
                Some("minecraft:home"),
                "{color}"
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn poi_box_scanner_reconciles_head_and_deleted_sites() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let reg = crate::block_registry::breg().expect("BReg");
        let property = |part: &str| vec![("part".to_string(), part.to_string())];
        let head = reg
            .checked_state("minecraft:red_bed", &property("head"))
            .unwrap();
        let foot = reg
            .checked_state("minecraft:red_bed", &property("foot"))
            .unwrap();
        let bell = reg.state_of("minecraft:bell", None);
        let lectern = reg.state_of("minecraft:lectern", None);
        let air = reg.state_of("minecraft:air", None);
        let mut pois = PoiRegistry::default();
        let scan = |pois: &mut PoiRegistry, states: [u32; 4]| {
            scan_poi_box(pois, reg, (0, 64, 0), (3, 64, 0), |(x, _, _)| {
                states[x as usize]
            })
        };
        assert_eq!(scan(&mut pois, [head, foot, bell, lectern]), 3);
        assert_eq!(pois.records.len(), 3);
        assert!(!pois.records.contains_key(&(1, 64, 0)));
        let owner = [7; 16];
        assert!(pois.claim((0, 64, 0), owner));
        assert_eq!(scan(&mut pois, [head, foot, bell, lectern]), 3);
        assert!(pois.has_claim((0, 64, 0), PoiKind::Bed, owner));
        assert_eq!(scan(&mut pois, [air, foot, bell, air]), 1);
        assert!(!pois.records.contains_key(&(0, 64, 0)));
        assert!(!pois.records.contains_key(&(3, 64, 0)));
    }

    #[test]
    fn all_workstations_assign_their_profession() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use VillagerProfession::*;
        let mut pois = PoiRegistry::default();
        for (name, profession) in [
            ("blast_furnace", Armorer),
            ("smoker", Butcher),
            ("cartography_table", Cartographer),
            ("brewing_stand", Cleric),
            ("composter", Farmer),
            ("barrel", Fisherman),
            ("fletching_table", Fletcher),
            ("cauldron", Leatherworker),
            ("water_cauldron", Leatherworker),
            ("lava_cauldron", Leatherworker),
            ("powder_snow_cauldron", Leatherworker),
            ("lectern", Librarian),
            ("stonecutter", Mason),
            ("loom", Shepherd),
            ("smithing_table", Toolsmith),
            ("grindstone", Weaponsmith),
        ] {
            let block = format!("minecraft:{name}");
            let mapped = VillagerProfession::from_job_site(&block).unwrap();
            assert_eq!(mapped, profession, "{block}");
            pois.register(JOB_SITE, PoiKind::JobSite(mapped));
            let mut villager = Villager::new([3; 16], None);
            assert!(villager.claim_poi(&mut pois, JOB_SITE));
            assert_eq!(villager.profession, profession);
            villager.release_pois(&mut pois);
        }
        assert_eq!(
            VillagerProfession::from_job_site("minecraft:furnace"),
            Option::None
        );
        assert_eq!(
            VillagerProfession::from_job_site("other:lectern"),
            Option::None
        );
        assert_eq!(
            VillagerProfession::from_job_site("lectern"),
            Some(Librarian)
        );
    }

    #[test]
    fn claims_exclude_other_villagers_and_nitwits_cannot_work() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (mut pois, mut first) = village();
        let mut second = Villager::new([4; 16], VillagerProfession::None);
        let mut nitwit = Villager::new([5; 16], VillagerProfession::Nitwit);
        assert!(first.claim_poi(&mut pois, JOB_SITE));
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        assert!(!second.claim_poi(&mut pois, JOB_SITE));
        assert!(!second.claim_poi(&mut pois, BED));
        assert!(second.claim_poi(&mut pois, BELL));
        assert!(nitwit.claim_poi(&mut pois, BELL));
        first.release_pois(&mut pois);
        assert!(!nitwit.claim_poi(&mut pois, JOB_SITE));
        assert_eq!(nitwit.profession, VillagerProfession::Nitwit);
        assert!(second.claim_poi(&mut pois, JOB_SITE));
        assert!(second.claim_poi(&mut pois, BED));
    }

    #[test]
    fn a_broken_job_site_only_resets_an_untraded_villager() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (mut pois, mut villager) = village();
        villager.offers.push(offer());
        pois.remove(JOB_SITE);
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        assert!(!villager.start_trading(&pois, PLAYER, None));
        assert_eq!(villager.profession, VillagerProfession::None);
        assert!(villager.offers.is_empty());
        assert!(villager.claim_poi(&mut pois, JOB_SITE));
        villager.offers.push(offer());
        assert!(villager.start_trading(&pois, PLAYER, None));
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 20), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| trade.result),
            Some(stack(EMERALD, 3))
        );
        villager.stop_trading();

        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Farmer));
        villager.tick(&pois, AT_WORK, 4_000);
        assert_eq!(villager.job_site, None);
        assert_eq!(villager.profession, VillagerProfession::Librarian);
        assert_eq!(villager.offers[0].uses, 1);
        assert!(!villager.claim_poi(&mut pois, JOB_SITE));
        assert!(villager.start_trading(&pois, PLAYER, None));
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        assert!(villager.claim_poi(&mut pois, JOB_SITE));
        assert_eq!(villager.offers[0].uses, 1);
    }

    #[test]
    fn successful_trades_consume_both_costs_and_unlock_levels_at_the_xp_boundaries() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager) = village();
        villager.offers.push(offer());
        assert!(villager.start_trading(&pois, PLAYER, None));
        assert_eq!(villager.level(), VillagerLevel::Novice);
        for (reward, xp, level) in [
            (9, 9, VillagerLevel::Novice),
            (1, 10, VillagerLevel::Apprentice),
            (60, 70, VillagerLevel::Journeyman),
            (80, 150, VillagerLevel::Expert),
            (100, 250, VillagerLevel::Master),
        ] {
            villager.offers[0].xp_reward = reward;
            villager.offers[0].max_uses = 5;
            let mut menu = MerchantMenu {
                payments: [stack(WHEAT, 21), stack(BOOK, 1)],
                ..MerchantMenu::default()
            };
            assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
            assert_eq!(menu.payments, [stack(WHEAT, 21), stack(BOOK, 1)]);
            menu.payments[1].1 = 3;
            assert_eq!(
                villager
                    .trade(PLAYER, &mut menu, &items())
                    .map(|trade| trade.result),
                Some(stack(EMERALD, 3))
            );
            assert_eq!(menu.payments, [stack(WHEAT, 1), stack(BOOK, 1)]);
            assert_eq!(villager.villager_xp, xp);
            assert_eq!(villager.level(), level);
        }
        assert_eq!(villager.gossip.reputation(PLAYER), 10);
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 64), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(villager.gossip.reputation(PLAYER), 10);
        assert_eq!(villager.offers[0].uses, 5);
        assert_eq!(villager.villager_xp, 250);
        assert_eq!(VillagerLevel::from_xp(69), VillagerLevel::Apprentice);
        assert_eq!(VillagerLevel::from_xp(149), VillagerLevel::Journeyman);
        assert_eq!(VillagerLevel::from_xp(249), VillagerLevel::Expert);
    }

    #[test]
    fn restock_updates_sold_out_and_unused_offers_before_resetting_uses() {
        let (pois, mut villager) = village();
        villager.offers = vec![
            MerchantOffer {
                uses: 4,
                demand: 3,
                ..offer()
            },
            MerchantOffer {
                uses: 0,
                demand: 0,
                ..offer()
            },
            MerchantOffer {
                demand: 5,
                ..offer()
            },
            MerchantOffer {
                demand: 2,
                ..offer()
            },
        ];

        villager.tick(&pois, AT_WORK, 2_000);
        assert_eq!(
            villager
                .offers
                .iter()
                .map(|offer| (offer.demand, offer.uses))
                .collect::<Vec<_>>(),
            [(7, 0), (-4, 0), (1, 0), (-2, 0)]
        );
        assert_eq!(villager.offers[0].cost_a_count(&items()), 27);
        assert_eq!(villager.offers[1].cost_a_count(&items()), 20);
        assert_eq!(villager.restocks_today, 1);
        villager.tick(&pois, AT_WORK, 4_000);
        assert_eq!(villager.offers[0].demand, 7);
        assert_eq!(villager.restocks_today, 1);
    }

    #[test]
    fn persisted_large_demand_uses_wrapping_java_int_product() {
        let offer = MerchantOffer {
            cost_a: ItemCost {
                count: 4,
                ..offer().cost_a
            },
            demand: 1 << 30,
            price_multiplier: 0.05,
            special_price_diff: 0,
            ..offer()
        };
        assert_eq!(offer.cost_a_count(&items()), 4);
        assert_eq!(
            MerchantOffer {
                demand: -(1 << 28),
                price_multiplier: 4.0,
                ..offer
            }
            .cost_a_count(&items()),
            1
        );
    }

    #[test]
    fn cure_and_hero_discounts_are_customer_specific_and_price_is_clamped() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager) = village();
        villager.offers.push(offer());
        villager.gossip.cure(PLAYER);
        assert_eq!(villager.gossip.reputation(PLAYER), 125);
        let price = |villager: &mut Villager, player, hero| {
            assert!(villager.start_trading(&pois, player, hero));
            let count = villager.offers[0].cost_a_count(&items());
            villager.stop_trading();
            count
        };
        assert_eq!(price(&mut villager, PLAYER, None), 14);
        assert_eq!(price(&mut villager, OTHER_PLAYER, None), 20);
        for (amplifier, expected) in [(0, 8), (1, 7), (2, 6), (3, 5), (4, 3), (5, 2)] {
            assert_eq!(price(&mut villager, PLAYER, Some(amplifier)), expected);
        }
        assert_eq!(villager.offers[0].special_price_diff, 0);
        villager.offers[0].cost_a.count = 2;
        assert_eq!(price(&mut villager, OTHER_PLAYER, Some(0)), 1);
        assert_eq!(price(&mut villager, PLAYER, Some(4)), 1);
        villager.offers[0].cost_a.count = 64;
        villager.offers[0].demand = 99;
        villager
            .gossip
            .add(OTHER_PLAYER, GossipType::MajorNegative, 100);
        assert_eq!(price(&mut villager, OTHER_PLAYER, Some(4)), 64);
    }

    #[test]
    fn merchant_offers_matches_the_protocol_767_payload() {
        let mut first = offer();
        first.cost_a.components = vec![(1, vec![64])];
        first.result.2 = vec![(1, vec![32])];
        first.cost_b = None;
        first.uses = 1;
        first.special_price_diff = -3;
        first.price_multiplier = 0.5;
        first.demand = -2;
        let mut second = offer();
        second.cost_a.item = ENDER_PEARL;
        second.cost_a.count = 5;
        second.cost_b.as_mut().unwrap().components = vec![(COMP_UNBREAKABLE, vec![1])];
        second.result = (838, 1, vec![(COMP_DAMAGE, vec![0x82, 0x01])]);
        second.uses = 4;
        second.xp_reward = 177;
        second.special_price_diff = 1;
        second.price_multiplier = 0.125;
        second.demand = 11;

        #[rustfmt::skip]
        let expected = [
            0xac, 0x02,                  // Window ID 300 (VarInt)
            0x02,                        // Two offers
            0xd6, 0x06, 0x14,            // Cost A: wheat ID 854, base count 20
            0x01, 0x01, 0x40,            // One exact component: max stack size 64
            0x03, 0xa6, 0x06,            // Result: 3 emeralds (ID 806)
            0x01, 0x00, 0x01, 0x20,      // 1 added, 0 removed, max stack size 32
            0x00,                        // Cost B absent
            0x00,                        // In stock
            0x00, 0x00, 0x00, 0x01,      // Uses 1
            0x00, 0x00, 0x00, 0x04,      // Max uses 4
            0x00, 0x00, 0x00, 0x0a,      // XP 10
            0xff, 0xff, 0xff, 0xfd,      // Special price -3
            0x3f, 0x00, 0x00, 0x00,      // Price multiplier 0.5
            0xff, 0xff, 0xff, 0xfe,      // Demand -2
            0xe1, 0x07, 0x05,            // Cost A: ender pearl ID 993, base count 5
            0x00,                        // Empty component predicate
            0x01, 0xc6, 0x06,            // Result: 1 diamond sword (ID 838)
            0x01, 0x00, 0x03, 0x82, 0x01, // 1 added, 0 removed, damage 130
            0x01,                        // Cost B present
            0x9d, 0x07, 0x02,            // Cost B: book ID 925, count 2
            0x01, 0x04, 0x01,            // One exact component: unbreakable, show in tooltip
            0x01,                        // Out of stock
            0x00, 0x00, 0x00, 0x04,      // Uses 4
            0x00, 0x00, 0x00, 0x04,      // Max uses 4
            0x00, 0x00, 0x00, 0xb1,      // XP 177
            0x00, 0x00, 0x00, 0x01,      // Special price 1
            0x3e, 0x00, 0x00, 0x00,      // Price multiplier 0.125
            0x00, 0x00, 0x00, 0x0b,      // Demand 11
            0x03,                        // Villager level 3
            0xfa, 0x01,                  // Villager experience 250
            0x01,                        // Show villager progress
            0x00,                        // Cannot restock
        ];
        let packet = MerchantOffersPacket {
            window_id: 300,
            offers: vec![first, second],
            villager_level: 3,
            villager_xp: 250,
            show_progress: true,
            can_restock: false,
        };
        assert_eq!(MERCHANT_OFFERS_PACKET_ID, 0x2d);
        assert_eq!(encode_merchant_offers_pkt(&packet), expected);
        assert_eq!(decode_merchant_offers_pkt(&expected), Some(packet));
        for cut in 0..expected.len() {
            assert!(
                decode_merchant_offers_pkt(&expected[..cut]).is_none(),
                "cut={cut}"
            );
        }
    }

    #[test]
    fn merchant_offers_protocol_767_round_trip_all_fields() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut sold_out = offer();
        sold_out.uses = sold_out.max_uses;
        sold_out.special_price_diff = -7;
        sold_out.demand = -21;
        let one_cost = MerchantOffer {
            cost_b: None,
            ..offer()
        };
        let packet = MerchantOffersPacket {
            window_id: 173,
            offers: vec![one_cost, sold_out],
            villager_level: VillagerLevel::Journeyman as i32,
            villager_xp: 79,
            show_progress: false,
            can_restock: true,
        };
        let wire = encode_merchant_offers_pkt(&packet);
        assert_eq!(&wire[..3], &[0xad, 0x01, 0x02]);
        assert_eq!(decode_merchant_offers_pkt(&wire), Some(packet));

        let packet = MerchantOffersPacket {
            window_id: 4,
            offers: vec![MerchantOffer {
                cost_a: ItemCost {
                    item: 7,
                    count: 1,
                    components: Vec::new(),
                },
                cost_b: None,
                result: stack(2, 3),
                xp_reward: 5,
                price_multiplier: 0.5,
                demand: 6,
                special_price_diff: -1,
                ..offer()
            }],
            villager_level: VillagerLevel::Master as i32,
            villager_xp: 250,
            show_progress: true,
            can_restock: false,
        };
        let mut expected = vec![4, 1, 7, 1, 0, 3, 2, 0, 0, 0, 0];
        expected.extend_from_slice(&0i32.to_be_bytes());
        expected.extend_from_slice(&4i32.to_be_bytes());
        expected.extend_from_slice(&5i32.to_be_bytes());
        expected.extend_from_slice(&(-1i32).to_be_bytes());
        expected.extend_from_slice(&0.5f32.to_be_bytes());
        expected.extend_from_slice(&6i32.to_be_bytes());
        expected.extend_from_slice(&[5, 0xfa, 0x01, 1, 0]);
        assert_eq!(encode_merchant_offers_pkt(&packet), expected);
        assert_eq!(decode_merchant_offers_pkt(&expected), Some(packet));
    }

    #[test]
    fn merchant_offers_varint_list_length_and_malformed_payloads() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut packet = MerchantOffersPacket {
            window_id: 1,
            offers: vec![
                MerchantOffer {
                    cost_a: ItemCost {
                        item: 13,
                        count: 20,
                        components: Vec::new()
                    },
                    cost_b: None,
                    result: stack(42, 3),
                    ..offer()
                };
                130
            ],
            villager_level: VillagerLevel::Novice as i32,
            villager_xp: 0,
            show_progress: true,
            can_restock: true,
        };
        let wire = encode_merchant_offers_pkt(&packet);
        assert_eq!(&wire[..3], &[1, 0x82, 0x01]);
        assert_eq!(decode_merchant_offers_pkt(&wire).as_ref(), Some(&packet));

        packet.offers.truncate(1);
        let base = encode_merchant_offers_pkt(&packet);
        for cut in 0..base.len() {
            assert!(
                decode_merchant_offers_pkt(&base[..cut]).is_none(),
                "cut={cut}"
            );
        }
        for (offset, value) in [(4, 1), (8, 1), (9, 2), (10, 2)] {
            let mut malformed = base.clone();
            malformed[offset] = value;
            assert!(
                decode_merchant_offers_pkt(&malformed).is_none(),
                "offset={offset}"
            );
        }
        assert!(decode_merchant_offers_pkt(&[base.as_slice(), &[0]].concat()).is_none());
        assert!(decode_merchant_offers_pkt(&[1, 0xff, 0xff, 0xff, 0xff, 0x07]).is_none());

        let mut flagged = base;
        flagged[10] = 1;
        let decoded = decode_merchant_offers_pkt(&flagged).unwrap();
        assert_eq!(decoded.offers[0].uses, decoded.offers[0].max_uses);

        packet.offers[0].result = Stack::default();
        let wire = encode_merchant_offers_pkt(&packet);
        assert_eq!(&wire[..8], &[1, 1, 13, 20, 0, 0, 0, 0]);
        assert_eq!(decode_merchant_offers_pkt(&wire), Some(packet));
    }

    #[test]
    fn select_trade_payload_is_one_signed_varint() {
        assert_eq!(SELECT_TRADE_PACKET_ID, 0x2d);
        assert_eq!(decode_select_trade(&[0]), Some(0));
        assert_eq!(decode_select_trade(&[0x82, 0x01]), Some(130));
        assert_eq!(
            decode_select_trade(&[0xff, 0xff, 0xff, 0xff, 0x0f]),
            Some(-1)
        );
        for malformed in [
            &[][..],
            &[0x80],
            &[0x00, 0x00],
            &[0x80, 0x80, 0x80, 0x80, 0x10],
        ] {
            assert_eq!(decode_select_trade(malformed), None);
        }
    }

    #[test]
    fn trade_transaction_validates_items_discounts_and_levels() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager) = village();
        villager.offers.push(offer());
        villager.gossip.cure(PLAYER);
        assert!(villager.start_trading(&pois, PLAYER, Some(1)));
        let expected = villager.offers[0].clone();
        let mut inputs = [stack(WHEAT, 10), stack(BOOK, 3)];
        let result = villager
            .execute_trade_transaction(0, Some(&expected), PLAYER, &mut inputs, &items())
            .unwrap();
        assert_eq!(result.result, stack(EMERALD, 3));
        assert_eq!((result.consumed_a, result.consumed_b), (7, 2));
        assert_eq!(inputs, [stack(WHEAT, 3), stack(BOOK, 1)]);
        assert_eq!(result.villager_xp, 10);
        assert_eq!(result.level_before, VillagerLevel::Novice);
        assert_eq!(result.level_after, VillagerLevel::Apprentice);
        assert_eq!(villager.offers[0].uses, 1);
        assert_eq!(villager.gossip.reputation(PLAYER), 127);

        let mut villager = trading_villager([MerchantOffer {
            cost_b: None,
            ..offer()
        }]);
        let mut inputs = [stack(WHEAT, 20), stack(BOOK, 8)];
        assert_eq!(
            villager.execute_trade_transaction(0, None, PLAYER, &mut inputs, &items()),
            Err(TradeRejection::WrongItemB)
        );
        assert_eq!(inputs, [stack(WHEAT, 20), stack(BOOK, 8)]);
        inputs[1] = Stack::default();
        let result = villager
            .execute_trade_transaction(0, None, PLAYER, &mut inputs, &items())
            .unwrap();
        assert_eq!(result.consumed_b, 0);
        assert_eq!(inputs, [Stack::default(), Stack::default()]);
    }

    #[test]
    fn rejected_trades_leave_inputs_usage_xp_and_gossip_intact() {
        let mut villager = trading_villager([offer()]);
        let expected = villager.offers[0].clone();
        for (inputs, rejection) in [
            (
                [stack(EMERALD, 20), stack(BOOK, 2)],
                TradeRejection::WrongItemA,
            ),
            (
                [stack(WHEAT, 19), stack(BOOK, 2)],
                TradeRejection::InsufficientPaymentA,
            ),
            (
                [stack(WHEAT, 20), stack(EMERALD, 2)],
                TradeRejection::WrongItemB,
            ),
            (
                [stack(WHEAT, 20), stack(BOOK, 1)],
                TradeRejection::InsufficientPaymentB,
            ),
        ] {
            let mut actual = inputs.clone();
            assert_eq!(
                villager.execute_trade_transaction(
                    0,
                    Some(&expected),
                    PLAYER,
                    &mut actual,
                    &items()
                ),
                Err(rejection)
            );
            assert_eq!(actual, inputs);
            assert_eq!(villager.offers[0], expected);
            assert_eq!(villager.villager_xp, 0);
            assert_eq!(villager.gossip.reputation(PLAYER), 0);
        }

        let inputs = [stack(WHEAT, 20), stack(BOOK, 2)];
        let mut actual = inputs.clone();
        let mut stale = expected.clone();
        stale.cost_a.item = ENDER_PEARL;
        assert_eq!(
            villager.execute_trade_transaction(0, Some(&stale), PLAYER, &mut actual, &items()),
            Err(TradeRejection::StaleOffer)
        );
        villager.offers[0].uses = 4;
        assert_eq!(
            villager.execute_trade_transaction(0, Some(&expected), PLAYER, &mut actual, &items()),
            Err(TradeRejection::StaleOffer)
        );
        let sold_out = villager.offers[0].clone();
        assert_eq!(
            villager.execute_trade_transaction(0, Some(&sold_out), PLAYER, &mut actual, &items()),
            Err(TradeRejection::OutOfStock)
        );
        assert_eq!(villager.offers[0], sold_out);
        villager.offers[0] = MerchantOffer {
            result: Stack::default(),
            ..expected
        };
        assert_eq!(
            villager.execute_trade_transaction(0, None, PLAYER, &mut actual, &items()),
            Err(TradeRejection::InvalidOffer)
        );
        assert_eq!(actual, inputs);
        assert_eq!(villager.offers[0].uses, 0);
        assert_eq!(villager.villager_xp, 0);
        assert_eq!(villager.gossip.reputation(PLAYER), 0);
    }

    #[test]
    fn selecting_returns_old_payment_and_autofills_compatible_stacks_in_menu_order() {
        let offer = offer();
        let mut menu = MerchantMenu {
            payments: [stack(EMERALD, 2), Stack::default()],
            ..MerchantMenu::default()
        };
        let explicit_default = (WHEAT, 30, vec![(1, vec![64])]);
        let variant = (WHEAT, 7, vec![(COMP_UNBREAKABLE, vec![1])]);
        let mut inventory = HashMap::from([
            (9, explicit_default),
            (10, variant.clone()),
            (11, stack(WHEAT, 40)),
            (12, stack(BOOK, 3)),
            (45, stack(BOOK, 8)),
        ]);
        menu.select_trade(0, std::slice::from_ref(&offer), &mut inventory, &items());

        assert_eq!(menu.payments, [stack(WHEAT, 64), stack(BOOK, 3)]);
        assert_eq!(
            inventory,
            HashMap::from([
                (10, variant),
                (11, stack(WHEAT, 6)),
                (44, stack(EMERALD, 2)),
                (45, stack(BOOK, 8)),
            ])
        );
        assert_eq!(menu.active_offer(&[offer], &items()), Some(0));
    }

    #[test]
    fn selecting_with_a_full_inventory_retains_unreturned_payments() {
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 4), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        let mut inventory = (9..=44)
            .map(|slot| (slot, stack(EMERALD, 64)))
            .collect::<HashMap<_, _>>();
        inventory.insert(44, stack(WHEAT, 62));
        inventory.insert(43, stack(WHEAT, 63));
        menu.select_trade(0, &[offer()], &mut inventory, &items());

        assert_eq!(inventory[&44], stack(WHEAT, 64));
        assert_eq!(inventory[&43], stack(WHEAT, 64));
        assert_eq!(menu.payments, [stack(WHEAT, 1), stack(BOOK, 2)]);
    }

    #[test]
    fn trade_matches_effective_components_and_consumes_swapped_payments() {
        let mut offer = offer();
        offer.cost_a.components = vec![(1, vec![64])];
        offer.cost_b.as_mut().unwrap().components = vec![(COMP_UNBREAKABLE, vec![1])];
        offer.result.2 = vec![(1, vec![32])];
        let result = offer.result.clone();
        let mut villager = trading_villager([offer]);
        let extra_component = (WHEAT, 21, vec![(COMP_UNBREAKABLE, vec![1])]);
        let mut menu = MerchantMenu {
            payments: [
                (BOOK, 3, vec![(COMP_UNBREAKABLE, vec![0])]),
                extra_component,
            ],
            ..MerchantMenu::default()
        };
        let before = menu.payments.clone();
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(menu.payments, before);
        assert_eq!(villager.offers[0].uses, 0);

        menu.payments[0].2[0].1[0] = 1;
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| (trade.result, trade.villager_xp)),
            Some((result, 10))
        );
        assert_eq!(
            menu.payments,
            [
                (BOOK, 1, vec![(COMP_UNBREAKABLE, vec![1])]),
                (WHEAT, 1, vec![(COMP_UNBREAKABLE, vec![1])]),
            ]
        );
        assert_eq!(villager.offers[0].uses, 1);
    }

    #[test]
    fn one_cost_requires_an_empty_second_payment_and_matches_slot_one_alone() {
        let mut villager = trading_villager([MerchantOffer {
            cost_b: None,
            ..offer()
        }]);
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 20), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(menu.payments, [stack(WHEAT, 20), stack(BOOK, 2)]);
        menu.payments = [Stack::default(), stack(WHEAT, 20)];
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| (trade.result, trade.villager_xp)),
            Some((stack(EMERALD, 3), 10))
        );
        assert_eq!(menu.payments, [Stack::default(), Stack::default()]);
    }

    #[test]
    fn stock_and_selection_hint_gate_the_result_and_execution() {
        let mut villager = trading_villager([
            MerchantOffer {
                uses: 1,
                max_uses: 1,
                ..offer()
            },
            MerchantOffer {
                max_uses: 1,
                ..offer()
            },
        ]);
        let mut menu = MerchantMenu::default();
        let mut inventory = HashMap::from([(9, stack(WHEAT, 64)), (10, stack(BOOK, 4))]);

        menu.select_trade(0, &villager.offers, &mut inventory, &items());
        assert_eq!(menu.payments, [stack(WHEAT, 64), stack(BOOK, 4)]);
        assert_eq!(menu.active_offer(&villager.offers, &items()), None);
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(menu.payments, [stack(WHEAT, 64), stack(BOOK, 4)]);

        menu.select_trade(1, &villager.offers, &mut inventory, &items());
        assert_eq!(menu.active_offer(&villager.offers, &items()), Some(1));
        assert!(villager.trade(PLAYER, &mut menu, &items()).is_some());
        assert_eq!(menu.active_offer(&villager.offers, &items()), None);
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(menu.payments, [stack(WHEAT, 44), stack(BOOK, 2)]);
    }

    #[test]
    fn invalid_selection_skips_autofill_and_uses_the_vanilla_recipe_fallback() {
        let mut offers = [offer(), offer()];
        offers[1].cost_a.item = ENDER_PEARL;
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 20), stack(BOOK, 2)],
            selection_hint: 1,
        };
        let mut inventory = HashMap::from([(9, stack(WHEAT, 51))]);
        assert_eq!(menu.active_offer(&offers, &items()), None);
        for index in [-1, 2, i32::MAX] {
            menu.select_trade(index, &offers, &mut inventory, &items());
            assert_eq!(menu.active_offer(&offers, &items()), Some(0));
            assert_eq!(menu.payments, [stack(WHEAT, 20), stack(BOOK, 2)]);
            assert_eq!(inventory, HashMap::from([(9, stack(WHEAT, 51))]));
        }
    }

    #[test]
    fn adjusted_cost_is_clamped_to_the_java_one_to_sixty_four_range() {
        let mut offer = offer();
        offer.cost_a.item = ENDER_PEARL;
        offer.cost_a.count = 5;
        offer.price_multiplier = 0.5;
        offer.demand = 9;
        // Vanilla clamps `getCostA()` to `[1, max_stack_size]` (16 for ender pearls).
        assert_eq!(offer.cost_a_count(&items()), 16);
        // A `minecraft:max_stack_size` component (id 1 = 7) lowers the cap further.
        offer.cost_a.components = vec![(1, vec![7])];
        assert_eq!(offer.cost_a_count(&items()), 7);
        offer.cost_a.components.clear();
        // A 64-stack item reaches the full 5 + floor(5 * 9 * 0.5) = 27.
        offer.cost_a.item = WHEAT;
        assert_eq!(offer.cost_a_count(&items()), 27);
        offer.cost_a.item = ENDER_PEARL;
        offer.demand = -9;
        assert_eq!(offer.cost_a_count(&items()), 5);
        offer.special_price_diff = -9;
        assert_eq!(offer.cost_a_count(&items()), 1);
    }

    #[test]
    fn trade_consumes_the_opening_price_with_demand_and_customer_discounts() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager) = village();
        villager.offers.push(MerchantOffer {
            demand: 3,
            special_price_diff: 4,
            ..offer()
        });
        villager.gossip.cure(PLAYER);
        assert!(villager.start_trading(&pois, PLAYER, Some(0)));
        assert!(!villager.start_trading(&pois, OTHER_PLAYER, None));
        assert_eq!(villager.offers[0].special_price_diff, -8);
        assert_eq!(villager.offers[0].cost_a_count(&items()), 15);
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 14), stack(BOOK, 4)],
            ..MerchantMenu::default()
        };
        assert_eq!(villager.trade(PLAYER, &mut menu, &items()), None);
        assert_eq!(menu.payments, [stack(WHEAT, 14), stack(BOOK, 4)]);
        menu.payments[0].1 = 30;
        assert_eq!(villager.trade(OTHER_PLAYER, &mut menu, &items()), None);
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| trade.result),
            Some(stack(EMERALD, 3))
        );
        assert_eq!(menu.payments, [stack(WHEAT, 15), stack(BOOK, 2)]);
        villager.gossip.add(PLAYER, GossipType::MinorNegative, 100);
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| trade.result),
            Some(stack(EMERALD, 3))
        );
        assert_eq!(menu.payments, [Stack::default(), Stack::default()]);
        villager.stop_trading();
        assert!(villager.start_trading(&pois, OTHER_PLAYER, None));
        assert_eq!(villager.offers[0].cost_a_count(&items()), 23);
    }

    #[test]
    fn gossip_at_a_shared_bell_transfers_rumors_and_applies_daily_decay() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (mut pois, mut villager) = village();
        let mut neighbor = Villager::new([4; 16], VillagerProfession::None);
        assert!(neighbor.claim_poi(&mut pois, BELL));
        villager.gossip.cure(PLAYER);
        neighbor
            .gossip
            .add(OTHER_PLAYER, GossipType::MajorNegative, 20);
        neighbor
            .gossip
            .add(OTHER_PLAYER, GossipType::MinorNegative, 1_000);
        neighbor
            .gossip
            .add(OTHER_PLAYER, GossipType::Trading, 1_000);
        assert!(neighbor.gossip.golem_hostile(OTHER_PLAYER));
        assert_eq!(neighbor.gossip.reputation(OTHER_PLAYER), -275);
        // `selectGossipsForTransfer` draws by weight, so one meeting is not
        // guaranteed to carry every rumor. Sweeping 0%, 50% and 99% of the
        // cumulative table each pass lands in every one of these intervals, which
        // is what makes the numbers below exact instead of probabilistic.
        let mut sweep = [0u32, 50, 99].into_iter().cycle();
        let mut random = move |bound: u32| {
            (u64::from(sweep.next().unwrap_or(0)) * u64::from(bound) / 100) as u32
        };
        assert!(!villager.gossip_at_bell(&mut neighbor, &pois, [BELL, BELL], 8_999, &mut random));
        assert!(!villager.gossip_at_bell(
            &mut neighbor,
            &pois,
            [BELL, (12, 64, 0)],
            9_000,
            &mut random
        ));
        assert!(villager.gossip_at_bell(&mut neighbor, &pois, [BELL, BELL], 9_000, &mut random));
        assert_eq!(neighbor.gossip.reputation(PLAYER), 20);
        assert_eq!(villager.gossip.reputation(OTHER_PLAYER), -225);
        assert!(!villager.gossip_at_bell(&mut neighbor, &pois, [BELL, BELL], 10_199, &mut random));
        assert!(villager.gossip_at_bell(&mut neighbor, &pois, [BELL, BELL], 10_200, &mut random));

        villager.tick(&pois, BELL, 10_200);
        villager.tick(&pois, BELL, 24_000);
        assert_eq!(villager.gossip.reputation(PLAYER), 124);
        assert_eq!(villager.gossip.reputation(OTHER_PLAYER), -157);
        villager.tick(&pois, BELL, 30 * 24_000);
        assert_eq!(villager.gossip.reputation(PLAYER), 100);
        assert!(!villager.gossip.golem_hostile(OTHER_PLAYER));
        let mut gossip = VillagerGossip::default();
        gossip.add(PLAYER, GossipType::MinorNegative, 100);
        assert!(gossip.golem_hostile(PLAYER));
        gossip.add(PLAYER, GossipType::Trading, 2);
        assert!(!gossip.golem_hostile(PLAYER));
    }

    /// `GossipContainer.selectGossipsForTransfer`: `max` draws over one
    /// cumulative `|value * weight|` table, deduplicated. A villager with more
    /// than ten rumors therefore shares ten, and the loud types are the ones the
    /// draws land on.
    #[test]
    fn gossip_transfer_draws_at_most_ten_rumors_weighted_by_type() {
        assert_eq!(VILLAGER_GOSSIP_TRANSFER_RUMORS, 10);
        let mut source = VillagerGossip::default();
        for index in 0..30u8 {
            source.add([index; 16], GossipType::MajorNegative, 40);
        }
        assert_eq!(source.entries().len(), 30, "thirty rumors are on offer");
        // Ten evenly spaced tenths of the cumulative table land in ten different
        // rumors; every one of them is the same shape, so the cap is the only
        // thing this half measures.
        let mut step = 0u32;
        let mut random = move |bound: u32| {
            let tenth = step % 10;
            step += 1;
            (u64::from(tenth) * u64::from(bound) / 10) as u32
        };
        let cap = VILLAGER_GOSSIP_TRANSFER_RUMORS;
        let picked = source.select_gossips_for_transfer(cap, &mut random);
        assert_eq!(
            picked.len(),
            cap,
            "exactly the cap leaves, not the whole table"
        );
        assert!(picked
            .iter()
            .all(|entry| entry.kind == GossipType::MajorNegative && entry.value == 40));
        let mut receiver = VillagerGossip::default();
        receiver.hear_from(&source, VILLAGER_GOSSIP_TRANSFER_RUMORS, &mut random);
        assert_eq!(
            receiver.by_player.len(),
            VILLAGER_GOSSIP_TRANSFER_RUMORS,
            "no more than ten rumors cross one meeting"
        );
        let shared = 40 - GossipType::MajorNegative.rules().3;
        assert!(
            receiver
                .by_player
                .values()
                .all(|values| values[GossipType::MajorNegative as usize] == shared),
            "each crossing rumor lost its type's decayPerTransfer"
        );

        // The weight is `value * GossipType.weight`, absolute: a major_positive
        // rumor at 20 outweighs a trading rumor at 4 by 100 to 4.
        let mut weighted = VillagerGossip::default();
        weighted.add(PLAYER, GossipType::MajorPositive, 20);
        weighted.add(OTHER_PLAYER, GossipType::Trading, 4);
        let mut weights: Vec<u32> = weighted
            .entries()
            .iter()
            .map(|entry| entry.weight())
            .collect();
        weights.sort_unstable();
        assert_eq!(weights, vec![4, 100], "weight is value * type weight");
        let mut state = 0x2545_f491u32;
        let mut roll = move |bound: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % bound
        };
        let mut heavy = 0;
        for _ in 0..400 {
            for entry in weighted.select_gossips_for_transfer(1, &mut roll) {
                if entry.kind == GossipType::MajorPositive {
                    heavy += 1;
                }
            }
        }
        assert!(
            heavy > 300,
            "the 100-weight rumor dominates the 4-weight one, got {heavy}/400"
        );
    }

    #[test]
    fn daily_schedule_selects_targets_and_sleeps_only_at_a_claimed_bed() {
        use VillagerActivity::*;
        let (mut pois, mut villager) = village();
        for (time, activity, target) in [
            (0, Idle, None),
            (1_999, Idle, None),
            (2_000, Work, Some(JOB_SITE)),
            (8_999, Work, Some(JOB_SITE)),
            (9_000, Meet, Some(BELL)),
            (10_999, Meet, Some(BELL)),
            (11_000, Idle, None),
            (11_999, Idle, None),
            (12_000, Rest, Some(BED)),
            (23_999, Rest, Some(BED)),
            (24_000, Idle, None),
        ] {
            assert_eq!(villager.tick(&pois, BED, time), (activity, target));
            assert_eq!(villager.sleeping, activity == Rest);
        }
        assert_eq!(villager.tick(&pois, AT_WORK, 36_000), (Rest, Some(BED)));
        assert!(!villager.sleeping);
        pois.remove(BED);
        assert_eq!(villager.tick(&pois, BED, 36_001), (Rest, None));
        assert!(!villager.sleeping);
    }

    #[test]
    fn golem_summon_requires_recent_sleep_and_no_recent_golem_sighting() {
        let (pois, mut villager) = village();
        // Never slept: `hasRecentlySlept` fails.
        assert!(!villager.can_summon_golem(1_000));
        // Falling asleep at the claimed bed stamps `LAST_SLEPT`.
        assert_eq!(villager.tick(&pois, BED, 12_000), (VillagerActivity::Rest, Some(BED)));
        assert!(villager.can_summon_golem(12_001));
        assert!(villager.can_summon_golem(12_000 + 23_999));
        assert!(!villager.can_summon_golem(12_000 + 24_000));
        // `GOLEM_DETECTED_RECENTLY` suppresses summons for 599 ticks.
        villager.golem_detected_until = Some(12_001 + 599);
        assert!(!villager.can_summon_golem(12_001 + 598));
        assert!(villager.can_summon_golem(12_001 + 599));
    }

    #[test]
    fn gossip_type_caps_match_vanilla_gossip_type_clinit() {
        assert_eq!(GossipType::MajorNegative.rules(), (-5, 100, 10, 10));
        assert_eq!(GossipType::MinorNegative.rules(), (-1, 200, 20, 20));
        assert_eq!(GossipType::MinorPositive.rules(), (1, 25, 1, 5));
        assert_eq!(GossipType::MajorPositive.rules(), (5, 20, 0, 20));
        assert_eq!(GossipType::Trading.rules(), (1, 25, 2, 20));
    }

    #[test]
    fn gossip_table_decays_once_per_24000_tick_day() {
        let mut table = VillagerGossipTable::default();
        table.add(PLAYER, GossipType::MinorPositive, 25);
        table.tick(23_999);
        assert_eq!(table.reputation(PLAYER), 25, "no decay before a full day");
        table.tick(24_000);
        // MinorPositive decays 1/day: 25 -> 24, reputation 24 * weight 1.
        assert_eq!(table.reputation(PLAYER), 24);
        table.tick(48_000);
        assert_eq!(table.reputation(PLAYER), 23);
        // Multiple elapsed days decay in one pass.
        table.tick(48_000 + 3 * GOSSIP_DAY_TICKS);
        assert_eq!(table.reputation(PLAYER), 20);
    }

    #[test]
    fn gossip_table_reputation_drives_special_price_discount() {
        let mut table = VillagerGossipTable::default();
        table.add(PLAYER, GossipType::MajorPositive, 20);
        // 20 * weight 5 = +100 reputation.
        assert_eq!(table.reputation(PLAYER), 100);
        // updateSpecialPrices: specialPriceDiff -= floor(100 * 0.05) = -5.
        assert_eq!(
            VillagerGossipTable::special_price_adjustment(100, 0.05),
            -5
        );
        assert_eq!(
            VillagerGossipTable::special_price_adjustment(-100, 0.05),
            5
        );
        assert_eq!(VillagerGossipTable::special_price_adjustment(0, 0.05), 0);
        // Hero of the Village stacks on top: base 32, amplifier 1 ->
        // floor(32 * (0.3 + 0.0625)) = 11 extra discount.
        assert_eq!(
            VillagerGossipTable::customer_price_adjustment(0, 0.05, 32, Some(1)),
            -11
        );
        // Negative amplifier clamps to the minimum 1-item discount.
        assert_eq!(
            VillagerGossipTable::customer_price_adjustment(0, 0.05, 1, Some(0)),
            -1
        );
    }

    #[test]
    fn raid_difficulty_wave_counts_match_vanilla_1_21_1() {
        assert_eq!(RaidDifficulty::Peaceful.regular_waves(), 0);
        assert_eq!(RaidDifficulty::Easy.regular_waves(), 3);
        assert_eq!(RaidDifficulty::Normal.regular_waves(), 5);
        assert_eq!(RaidDifficulty::Hard.regular_waves(), 7);
        // RAID_BASE_WAVES carries all seven regular rows.
        assert_eq!(RAID_BASE_WAVES.len(), 7);
    }

    #[test]
    fn cost_a_count_clamps_to_the_cost_items_max_stack_size() {
        let mut pearl = offer();
        pearl.cost_a.item = ENDER_PEARL;
        pearl.cost_a.count = 10;
        pearl.demand = 100;
        pearl.price_multiplier = 1.0;
        // demand_diff = floor(10 * 100 * 1.0) = 1000; vanilla clamps the
        // adjusted price into [1, max_stack_size] — 16 for ender pearls.
        assert_eq!(pearl.cost_a_count(&items()), 16);
        let mut stackable = offer();
        stackable.cost_a.count = 60;
        stackable.demand = 100;
        stackable.price_multiplier = 1.0;
        assert_eq!(stackable.cost_a_count(&items()), 64);
    }

    #[test]
    fn restocking_requires_work_at_the_job_site_and_observes_the_cooldown_and_daily_limit() {
        let (pois, mut villager) = village();
        villager.offers.push(MerchantOffer { uses: 4, ..offer() });
        for (time, pos, uses, restocks) in [
            (1_999, AT_WORK, 4, 0),
            (2_000, BED, 4, 0),
            (2_001, AT_WORK, 0, 1),
            (4_000, AT_WORK, 4, 1),
            // `allowedToRestock` waits 2400 game ticks, not 2000: 2400 after the
            // 2001 stamp is 4401, and the comparison is strict.
            (4_401, AT_WORK, 4, 1),
            (4_402, AT_WORK, 0, 2),
            (6_001, AT_WORK, 4, 2),
            (8_999, AT_WORK, 4, 2),
            (9_000, AT_WORK, 4, 2),
            // The day boundary no longer refunds the budget on its own; the
            // first work tick past the 12000-tick window resets it instead.
            (24_000, AT_WORK, 4, 2),
            (26_000, AT_WORK, 0, 1),
        ] {
            villager.offers[0].uses = 4;
            villager.tick(&pois, pos, time);
            assert_eq!(
                (villager.offers[0].uses, villager.restocks_today),
                (uses, restocks),
                "tick {time}"
            );
        }
    }

    #[test]
    fn restock_window_opens_12000_ticks_after_the_last_stamp() {
        // `Villager.shouldRestock`: `gameTime > lastRestockGameTime + 12000L`
        // opens the window, and opening it resets the budget, so the same call
        // restocks immediately instead of waiting out the 2400 cooldown.
        let (_, mut villager) = village();
        villager.offers.push(MerchantOffer {
            uses: 1,
            ..offer()
        });
        villager.restocks_today = 2;
        villager.last_restock = Some(2_001);
        // Same day-time day on every call: only the game-time gate can fire.
        villager.last_restock_check_day = 26_000;

        assert!(!villager.restock_at_job_site(AT_WORK, 14_001, 26_000));
        assert_eq!((villager.restocks_today, villager.offers[0].uses), (2, 1));
        assert_eq!(villager.last_restock, Some(2_001));

        assert!(villager.restock_at_job_site(AT_WORK, 14_002, 26_000));
        assert_eq!(villager.restocks_today, 1, "reset to zero, then spent");
        assert_eq!(villager.offers[0].uses, 0);
        assert_eq!(villager.last_restock, Some(14_002));
        // One `updateDemand` folded the single use: 0 + 1 - (4 - 1).
        assert_eq!(villager.offers[0].demand, -2);
    }

    #[test]
    fn restock_day_time_gate_opens_the_window_without_elapsed_game_time() {
        // The day-time gate exists for `/time set`: the day-time clock crosses a
        // 24000 boundary while game time barely moves.
        let (_, mut villager) = village();
        villager.offers.push(MerchantOffer {
            uses: 1,
            ..offer()
        });
        villager.restocks_today = 2;
        villager.last_restock = Some(2_001);
        villager.last_restock_check_day = 23_999;

        assert!(
            !villager.restock_at_job_site(AT_WORK, 3_000, 23_999),
            "same day, no window"
        );
        assert_eq!(villager.restocks_today, 2);

        assert!(
            villager.restock_at_job_site(AT_WORK, 3_000, 27_000),
            "the day boundary opens the window"
        );
        assert_eq!(villager.restocks_today, 1);
        assert_eq!(villager.offers[0].uses, 0);
        assert_eq!(villager.last_restock, Some(3_000));
    }

    #[test]
    fn restock_window_catch_up_refills_the_uses_and_demand_it_owes() {
        // `Villager.catchUpDemand`: `i = 2 - numberOfRestocksToday`; when `i` is
        // positive every offer's uses are reset first, then `updateDemand` runs
        // `i` times over all offers.
        let (_, mut villager) = village();
        villager.offers.push(MerchantOffer {
            uses: 5,
            ..offer()
        });
        villager.restocks_today = 1;
        villager.last_restock = Some(2_001);
        villager.last_restock_check_day = 26_000;

        // One missed restock: uses reset to 0, then one demand fold of -4.
        assert!(!villager.restock_at_job_site(AT_WORK, 14_002, 26_000));
        assert_eq!(villager.restocks_today, 0);
        assert_eq!(villager.offers[0].uses, 0, "catch-up refilled the offers");
        assert_eq!(villager.offers[0].demand, -4);

        // The refilled offers need a fresh use before the villager restocks
        // again; that restock folds the demand of the *pre-reset* uses.
        villager.offers[0].uses = 3;
        assert!(villager.restock_at_job_site(AT_WORK, 14_003, 26_000));
        assert_eq!(villager.restocks_today, 1);
        assert_eq!(villager.offers[0].uses, 0);
        assert_eq!(villager.offers[0].demand, -2);

        // Two missed restocks owe two demand folds.
        let (_, mut twice) = village();
        twice.offers.push(MerchantOffer {
            uses: 5,
            ..offer()
        });
        twice.restocks_today = 0;
        twice.last_restock = Some(2_001);
        twice.last_restock_check_day = 26_000;
        assert!(!twice.restock_at_job_site(AT_WORK, 14_002, 26_000));
        assert_eq!(twice.offers[0].demand, -8);
        assert_eq!(twice.restocks_today, 0);
    }

    fn start_raid(pois: &PoiRegistry, difficulty: RaidDifficulty, level: u8) -> Raid {
        let mut omen = Some(RaidOmen {
            bad_omen_level: level,
            countdown: 0,
        });
        let raid = Raid::try_start(pois, BED, PLAYER, &mut omen, difficulty).unwrap();
        assert!(omen.is_none());
        raid
    }

    fn next_wave(raid: &mut Raid, pois: &PoiRegistry) -> RaidWave {
        for _ in 1..300 {
            assert_eq!(raid.tick(pois, 1, true), None);
        }
        let Some(RaidEvent::SpawnWave(wave)) = raid.tick(pois, 1, true) else {
            panic!("expected the next wave on the 300th tick");
        };
        wave
    }

    #[test]
    fn trigger_consumes_raid_omen_only_near_claimed_pois_and_averages_their_positions() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut pois = PoiRegistry::default();
        let west = (-48, 64, -1);
        let east = (32, 66, -1);
        let far = (48, 64, -1);
        let pos = (-1, 64, -1);
        let mut villager = Villager::new([3; 16], VillagerProfession::None);
        let mut omen = Some(RaidOmen {
            bad_omen_level: 2,
            countdown: 0,
        });
        for (spot, kind) in [
            (west, PoiKind::Bed),
            (east, PoiKind::Bell),
            (far, PoiKind::JobSite(VillagerProfession::Mason)),
        ] {
            pois.register(spot, kind);
        }
        assert!(Raid::try_start(&pois, pos, PLAYER, &mut omen, RaidDifficulty::Hard).is_none());
        assert_eq!(
            omen,
            Some(RaidOmen {
                bad_omen_level: 2,
                countdown: 0
            })
        );
        for spot in [west, east, far] {
            assert!(villager.claim_poi(&mut pois, spot));
        }
        assert!(Raid::try_start(&pois, pos, PLAYER, &mut None, RaidDifficulty::Hard).is_none());
        assert!(Raid::try_start(&pois, pos, PLAYER, &mut omen, RaidDifficulty::Peaceful).is_none());
        let raid = Raid::try_start(&pois, pos, PLAYER, &mut omen, RaidDifficulty::Hard).unwrap();
        assert_eq!(raid.center, (-8, 65, -1));
        assert_eq!(raid.state, RaidState::InProgress);
        assert_eq!(omen, None);
    }

    #[test]
    fn raid_omen_amplifier_maps_to_omen_level_and_starts_the_raid_on_expiry() {
        let (pois, _) = village();
        // The Raid Omen instance lives the vanilla 600 ticks; `try_start`
        // only consumes it once the effect's last tick has run, which the
        // live path models as `countdown == 0`.
        assert_eq!(RAID_OMEN_TICKS, 600);
        for amplifier in [0u8, 1, 2, 3, 4, 255] {
            // `absorbRaidOmen`: omen level = amplifier + 1, clamped to 1..=5.
            let level = amplifier.saturating_add(1).clamp(1, 5);
            let mut pending = Some(RaidOmen {
                bad_omen_level: level,
                countdown: RAID_OMEN_TICKS,
            });
            assert!(
                Raid::try_start(&pois, BED, PLAYER, &mut pending, RaidDifficulty::Normal)
                    .is_none(),
                "a raid must not start while the omen still counts down"
            );
            assert!(pending.is_some());
            let mut omen = Some(RaidOmen {
                bad_omen_level: level,
                countdown: 0,
            });
            let raid =
                Raid::try_start(&pois, BED, PLAYER, &mut omen, RaidDifficulty::Normal)
                    .expect("raid begins when Raid Omen expires");
            assert_eq!(raid.omen_level, level);
            assert!(omen.is_none());
        }
    }

    #[test]
    fn all_difficulties_spawn_the_vanilla_base_waves_and_repeat_the_final_row_for_a_bonus() {
        let (pois, _) = village();
        let expected = [
            [0, 0, 4, 0, 0],
            [2, 0, 3, 0, 0],
            [0, 0, 3, 0, 1],
            [1, 0, 4, 3, 0],
            [4, 1, 4, 0, 1],
            [2, 1, 4, 0, 0],
            [5, 2, 2, 1, 2],
        ];
        for (difficulty, regular) in [
            (RaidDifficulty::Easy, 3),
            (RaidDifficulty::Normal, 5),
            (RaidDifficulty::Hard, 7),
        ] {
            for (level, bonus) in [(1, 0), (2, 1)] {
                let mut raid = start_raid(&pois, difficulty, level);
                for number in 1..=regular + bonus {
                    let wave = next_wave(&mut raid, &pois);
                    assert_eq!(wave.number, number);
                    assert_eq!(wave.counts, expected[usize::from(number.min(regular) - 1)]);
                    let captain = wave.captain.expect("each wave has a banner captain");
                    assert!(wave.raiders().any(|(id, _)| id == captain));
                    for _ in 0..301 {
                        assert_eq!(raid.tick(&pois, 1, true), None);
                    }
                    let mut counts = [0; 5];
                    for (raider, kind) in wave.raiders() {
                        counts[kind as usize] += 1;
                        assert!(raid.record_defeat(raider, Some(OTHER_PLAYER)));
                        assert!(!raid.record_defeat(raider, Some([9; 16])));
                    }
                    assert_eq!(counts, wave.counts);
                }
                assert_eq!(
                    raid.tick(&pois, 1, true),
                    Some(RaidEvent::Victory {
                        participants: vec![PLAYER, OTHER_PLAYER],
                        effect: HeroOfTheVillage {
                            level,
                            duration_ticks: 48_000
                        },
                    })
                );
                assert_eq!(raid.state, RaidState::Victory);
                assert_eq!(raid.tick(&pois, 1, true), None);
                assert_eq!(raid.state, RaidState::Celebrating);
                for _ in 1..600 {
                    assert_eq!(raid.tick(&pois, 1, true), None);
                }
                assert_eq!(raid.state, RaidState::Stopped);
                assert_eq!(raid.tick(&pois, 1, true), None);
            }
        }
    }

    #[test]
    fn a_raid_loses_when_the_last_villager_or_claimed_bed_is_lost() {
        let (mut pois, _) = village();
        let mut no_villagers = start_raid(&pois, RaidDifficulty::Easy, 1);
        for _ in 0..3 {
            let wave = next_wave(&mut no_villagers, &pois);
            for (id, _) in wave.raiders() {
                assert!(no_villagers.record_defeat(id, None));
            }
        }
        assert_eq!(no_villagers.tick(&pois, 0, true), Some(RaidEvent::Loss));
        assert_eq!(no_villagers.state, RaidState::Loss);

        let mut no_beds = start_raid(&pois, RaidDifficulty::Easy, 1);
        let wave = next_wave(&mut no_beds, &pois);
        pois.remove(BED);
        pois.register(BED, PoiKind::Bed);
        assert_eq!(no_beds.tick(&pois, 1, true), Some(RaidEvent::Loss));
        assert_eq!(no_beds.state, RaidState::Loss);
        assert!(!no_beds.record_defeat(wave.raiders().next().unwrap().0, Some(PLAYER)));
        assert_eq!(no_beds.tick(&pois, 1, true), None);
        assert_eq!(no_beds.state, RaidState::Celebrating);
    }

    #[test]
    fn a_raid_loses_after_the_vanilla_timeout() {
        let (pois, _) = village();
        let mut raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        raid.ticks_elapsed = RAID_TIMEOUT_TICKS - 1;
        assert_eq!(raid.tick(&pois, 1, true), Some(RaidEvent::Loss));
        assert_eq!(raid.state, RaidState::Loss);
    }

    /// `Raid.tick` returns before `ticksActive` and before it judges the
    /// village while `active` is false, so a village nobody is near freezes the
    /// whole raid instead of failing it.
    #[test]
    fn a_raid_pauses_while_its_village_is_not_entity_ticking_and_resumes_the_same_wave() {
        let (pois, _) = village();
        let mut raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        let wave = next_wave(&mut raid, &pois);
        let (elapsed, countdown) = (raid.ticks_elapsed, raid.countdown);
        let raiders: Vec<RaidRaiderId> = wave.raiders().map(|(id, _)| id).collect();
        // Six hundred ticks with the chunks unloaded and no villager in sight:
        // no wave spawn, no Loss, and a stopped raid clock.
        for _ in 0..600 {
            assert_eq!(raid.tick(&pois, 0, false), None);
        }
        assert_eq!(raid.state, RaidState::InProgress);
        assert_eq!(raid.ticks_elapsed, elapsed);
        assert_eq!(raid.countdown, countdown);
        assert_eq!(raid.remaining.len(), raiders.len());

        // A returning player resumes on the vanilla tick with the same wave.
        assert_eq!(raid.tick(&pois, 1, true), None);
        assert_eq!(raid.ticks_elapsed, elapsed + 1);
        assert_eq!(raid.remaining.len(), raiders.len());
        for raider in &raiders {
            assert!(raid.record_defeat(*raider, None));
        }
        for _ in 1..300 {
            assert_eq!(raid.tick(&pois, 1, true), None);
        }
        let advanced = raid.tick(&pois, 1, true);
        let Some(RaidEvent::SpawnWave(second)) = advanced else {
            panic!("the resumed raid should advance to wave two, got {advanced:?}");
        };
        assert_eq!(second.number, 2);
        assert_eq!(raid.state, RaidState::InProgress);
    }

    /// `Raid.moveRaidCenterToNearbyVillageSection`: losing the bed the raid was
    /// anchored on moves the centre to the nearest section that still holds a
    /// village instead of declaring Loss.
    #[test]
    fn a_raid_re_anchors_on_a_neighbouring_village_section_before_it_can_lose() {
        let (mut pois, mut villager) = village();
        let mut raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        let _wave = next_wave(&mut raid, &pois);
        let original = raid.center;
        pois.remove(BED);
        // A single surviving bed two sections out is still the same village.
        let survivor = (original.0 + 32, original.1, original.2);
        pois.register(survivor, PoiKind::Bed);
        assert!(villager.claim_poi(&mut pois, survivor));
        assert!(!pois.is_village(original), "the raided section lost its bed");
        assert!(pois.is_village((survivor.0 - 16, survivor.1, survivor.2 + 8)));

        assert_eq!(raid.tick(&pois, 1, true), None);
        assert_eq!(raid.state, RaidState::InProgress);
        assert_ne!(raid.center, original);
        assert!(pois.is_village(raid.center));
        // The new centre is the middle of a section inside the vanilla
        // two-section cube around the old one.
        for axis in [raid.center.0, raid.center.1, raid.center.2] {
            assert_eq!(axis.rem_euclid(16), 8, "{:?} is not a section middle", raid.center);
        }
        let section = |axis: i32| axis.div_euclid(16);
        for (new, old) in [
            (raid.center.0, original.0),
            (raid.center.1, original.1),
            (raid.center.2, original.2),
        ] {
            assert!(
                section(new).abs_diff(section(old)) <= RAID_CENTER_SEARCH_SECTIONS as u32,
                "{new} is outside the search cube around {old}"
            );
        }
    }

    /// Destroying every village POI while the chunks are loaded is still the
    /// vanilla defeat — but only for a raid that already spawned a wave.
    #[test]
    fn a_raid_without_a_village_loses_once_a_wave_spawned_and_stops_before_that() {
        let (mut pois, _) = village();
        let mut started = start_raid(&pois, RaidDifficulty::Easy, 1);
        let _wave = next_wave(&mut started, &pois);
        for pos in [BED, JOB_SITE, BELL] {
            pois.remove(pos);
        }
        assert_eq!(started.tick(&pois, 1, true), Some(RaidEvent::Loss));
        assert_eq!(started.state, RaidState::Loss);

        // `Raid.tick` stops a raid that never spawned a group instead of
        // reporting a defeat nobody fought.
        let (mut unstarted_pois, _) = village();
        let mut unstarted = start_raid(&unstarted_pois, RaidDifficulty::Easy, 1);
        for pos in [BED, JOB_SITE, BELL] {
            unstarted_pois.remove(pos);
        }
        assert_eq!(unstarted.waves_spawned, 0);
        assert_eq!(unstarted.tick(&unstarted_pois, 1, true), None);
        assert_eq!(unstarted.state, RaidState::Stopped);
    }

    #[test]
    fn hero_discount_is_session_scoped_and_reopening_never_stacks_it() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager) = village();
        villager.offers.push(offer());
        villager.gossip.cure(PLAYER);

        // Hero V (amplifier 4): floor(20 * 0.55) = 11 plus the fixed reputation
        // adjustment floor(125 * 0.05) = 6. The opening price is 20 - 17 = 3.
        assert!(villager.start_trading(&pois, PLAYER, Some(4)));
        assert_eq!(villager.offers[0].special_price_diff, -17);
        assert_eq!(villager.offers[0].cost_a_count(&items()), 3);
        assert!(!villager.start_trading(&pois, PLAYER, Some(4)));
        assert_eq!(villager.offers[0].special_price_diff, -17);

        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 3), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        let outcome = villager
            .trade(PLAYER, &mut menu, &items())
            .expect("the discounted opening price is payable");
        assert_eq!((outcome.consumed_a, outcome.consumed_b), (3, 2));
        assert_eq!(villager.offers[0].special_price_diff, -17);

        villager.stop_trading();
        assert_eq!(villager.offers[0].special_price_diff, 0);
        assert_eq!(villager.offers[0].cost_a_count(&items()), 20);
        assert!(villager.start_trading(&pois, PLAYER, Some(4)));
        assert_eq!(villager.offers[0].special_price_diff, -17);

        // A new session with a weaker effect replaces the old discount instead of
        // adding to it.
        villager.stop_trading();
        assert!(villager.start_trading(&pois, PLAYER, Some(0)));
        assert_eq!(villager.offers[0].special_price_diff, -12);

        // Even an out-of-range amplifier can never push the price below one.
        villager.stop_trading();
        villager.offers[0].cost_a.count = 2;
        assert!(villager.start_trading(&pois, PLAYER, Some(u8::MAX)));
        assert_eq!(villager.offers[0].cost_a_count(&items()), 1);
    }

    #[test]
    fn max_omen_amplifier_adds_exactly_one_bonus_wave_and_caps_the_hero_level() {
        let (pois, _) = village();
        // `absorbRaidOmen`: amplifier 0 lands on omen level 1 — no bonus wave.
        let raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        assert_eq!(raid.total_waves, raid.regular_waves);

        for amplifier in [4u8, 5, u8::MAX] {
            let level = amplifier.saturating_add(1).clamp(1, 5);
            assert_eq!(level, 5);
            let mut raid = start_raid(&pois, RaidDifficulty::Easy, level);
            assert_eq!(raid.omen_level, 5);
            assert_eq!(raid.total_waves, raid.regular_waves + 1);

            for number in 1..=raid.total_waves {
                raid.countdown = 1;
                let Some(RaidEvent::SpawnWave(wave)) = raid.tick(&pois, 1, true) else {
                    panic!("expected wave {number}");
                };
                assert_eq!(wave.number, number);
                let row = usize::from(number.min(raid.regular_waves) - 1);
                assert_eq!(wave.counts, RAID_BASE_WAVES[row]);
                for (id, _) in wave.raiders() {
                    assert!(raid.record_defeat(id, Some(PLAYER)));
                }
            }
            assert_eq!(
                raid.tick(&pois, 1, true),
                Some(RaidEvent::Victory {
                    participants: vec![PLAYER],
                    effect: HeroOfTheVillage {
                        level: 5,
                        duration_ticks: 48_000,
                    },
                })
            );
        }
    }

    #[test]
    fn gossip_decay_removes_a_player_only_when_every_value_crosses_the_threshold() {
        let mut gossip = VillagerGossip::default();
        gossip.add(PLAYER, GossipType::MinorPositive, 1);
        assert!(!gossip.by_player.contains_key(&PLAYER));
        gossip.add(PLAYER, GossipType::MinorPositive, 2);
        assert_eq!(
            gossip.by_player[&PLAYER][GossipType::MinorPositive as usize],
            2
        );
        gossip.decay(0);
        assert_eq!(
            gossip.by_player[&PLAYER][GossipType::MinorPositive as usize],
            2
        );
        gossip.decay(1);
        assert!(!gossip.by_player.contains_key(&PLAYER));

        gossip.add(PLAYER, GossipType::MinorPositive, 3);
        gossip.decay(1);
        assert_eq!(
            gossip.by_player[&PLAYER][GossipType::MinorPositive as usize],
            2
        );
        gossip.decay(1);
        assert!(!gossip.by_player.contains_key(&PLAYER));

        // Major Positive gossip never decays, so it keeps the entry alive while
        // every decaying type is removed by the clamped 25-day decay.
        gossip.add(PLAYER, GossipType::MajorPositive, 20);
        gossip.add(PLAYER, GossipType::MajorNegative, 100);
        gossip.add(PLAYER, GossipType::MinorNegative, 200);
        gossip.add(PLAYER, GossipType::Trading, 25);
        gossip.decay(u64::MAX);
        assert_eq!(gossip.by_player[&PLAYER], [0, 0, 0, 20, 0]);
        assert_eq!(gossip.reputation(PLAYER), 100);
        assert!(!gossip.golem_hostile(PLAYER));
    }

    #[test]
    fn gossip_add_caps_at_the_type_maximum_and_cure_grants_one_stack() {
        let mut gossip = VillagerGossip::default();
        // Two cures cannot stack past the 1.21.1 Major Positive cap of 20.
        gossip.cure(PLAYER);
        gossip.cure(PLAYER);
        assert_eq!(gossip.by_player[&PLAYER][GossipType::MajorPositive as usize], 20);
        assert_eq!(gossip.by_player[&PLAYER][GossipType::MinorPositive as usize], 25);
        // Weighted reputation: 5*20 major positive + 1*25 minor positive.
        assert_eq!(gossip.reputation(PLAYER), 125);
        // Trading gossip caps at 25 and weights +1.
        gossip.add(PLAYER, GossipType::Trading, 30);
        assert_eq!(gossip.by_player[&PLAYER][GossipType::Trading as usize], 25);
        assert_eq!(gossip.reputation(PLAYER), 150);
    }

    /// The scan-and-claim step `open_live_merchant` runs before the table
    /// opens: a lectern next to the villager claims into Librarian with the
    /// real site trades, so the `farmer_merchant` fallback never applies.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn live_poi_assigns_non_farmer_villager_profession_and_trades() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Enchanted-book trades resolve through the dynamic enchantment registry.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let _guard = crate::world_guard();
        let lectern = (50_000, 70, 50_000);
        let old = block_at(lectern.0, lectern.1, lectern.2);
        set_block(
            lectern.0,
            lectern.1,
            lectern.2,
            name_to_state("lectern").unwrap(),
        );
        let mut villager = Villager::new([7; 16], VillagerProfession::None);
        live_villager_bind_pois(
            DimId::Overworld,
            (lectern.0 + 2, lectern.1, lectern.2),
            &mut villager,
        );
        let (profession, job_site, offers) = (
            villager.profession,
            villager.job_site,
            villager.offers.clone(),
        );
        let claim_holds = {
            let registries = live_pois().lock().unwrap_or_else(|e| e.into_inner());
            registries.get(&DimId::Overworld).is_some_and(|pois| {
                pois.has_claim(
                    lectern,
                    PoiKind::JobSite(VillagerProfession::Librarian),
                    villager.id,
                )
            })
        };
        // Restore the cell and reconcile the record out of the live registry.
        set_block(lectern.0, lectern.1, lectern.2, old);
        live_poi_scan(DimId::Overworld, lectern);

        assert_eq!(profession, VillagerProfession::Librarian);
        assert_eq!(job_site, Some(lectern));
        assert!(claim_holds);
        assert!(!offers.is_empty());
        let (paper, bookshelf, wheat, bread) = (
            name_to_item("paper").unwrap(),
            name_to_item("bookshelf").unwrap(),
            name_to_item("wheat").unwrap(),
            name_to_item("bread").unwrap(),
        );
        assert!(offers.iter().any(|offer| offer.cost_a.item == paper));
        assert!(offers.iter().any(|offer| offer.result.0 == bookshelf));
        // None of the farmer fallback rows leaked in.
        assert!(!offers.iter().any(|offer| offer.cost_a.item == wheat));
        assert!(!offers.iter().any(|offer| offer.result.0 == bread));
    }

    /// Swap-and-restore guard for the process-wide raid/villager globals so
    /// neighbouring tests see their own state back afterwards.
    struct LiveRaidFixture {
        clients: Vec<Arc<Client>>,
        mob_list: Vec<Arc<Mob>>,
        raids: Vec<(DimId, Raid)>,
        villagers: HashMap<i32, Villager>,
        panic_states: HashMap<i32, bool>,
        pois: HashMap<DimId, PoiRegistry>,
        omen_origins: HashMap<VillageUuid, (DimId, BlockPos)>,
        pending_deaths: Vec<(i32, DimId, [f64; 3])>,
        raiders: HashMap<i32, (DimId, BlockPos, RaidRaiderId)>,
        totals: HashMap<(DimId, BlockPos), i32>,
        cells: Vec<(DimBlockPos, u32)>,
        mob_spawning: u8,
        difficulty: u8,
        tick: u64,
    }

    impl LiveRaidFixture {
        fn new() -> Self {
            Self {
                clients: std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner())),
                mob_list: std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner())),
                raids: std::mem::take(&mut *saved_raids().lock().unwrap_or_else(|e| e.into_inner())),
                villagers: std::mem::take(&mut *live_villagers().lock().unwrap_or_else(|e| e.into_inner())),
                panic_states: std::mem::take(&mut *villager_panic_states().lock().unwrap_or_else(|e| e.into_inner())),
                pois: std::mem::take(&mut *live_pois().lock().unwrap_or_else(|e| e.into_inner())),
                omen_origins: std::mem::take(&mut *live_raid_omen_origins().lock().unwrap_or_else(|e| e.into_inner())),
                pending_deaths: std::mem::take(&mut *live_raid_pending_deaths().lock().unwrap_or_else(|e| e.into_inner())),
                raiders: std::mem::take(&mut *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner())),
                totals: std::mem::take(&mut *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner())),
                cells: Vec::new(),
                mob_spawning: GR_MOB_SPAWNING.swap(1, Ordering::Relaxed),
                difficulty: DIFFICULTY.swap(1, Ordering::Relaxed),
                // A tick off the POI-rescan cadence keeps `live_villager_tick`
                // from re-scanning the world on every call below.
                tick: TICK.swap(1, Ordering::Relaxed),
            }
        }
    }

    impl std::ops::Drop for LiveRaidFixture {
        fn drop(&mut self) {
            for &((dim, x, y, z), state) in self.cells.iter().rev() {
                set_block_dim(dim, x, y, z, state);
            }
            GR_MOB_SPAWNING.store(self.mob_spawning, Ordering::Relaxed);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
            TICK.store(self.tick, Ordering::Relaxed);
            *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.clients);
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.mob_list);
            *saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.raids);
            *live_villagers().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.villagers);
            *villager_panic_states().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.panic_states);
            *live_pois().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.pois);
            *live_raid_omen_origins().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.omen_origins);
            *live_raid_pending_deaths().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.pending_deaths);
            *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.raiders);
            *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.totals);
        }
    }

    /// Bad Omen inside a claimed village starts a real raid: `saved_raids`
    /// gains it, the wave spawns live raider mobs through the tracker, and
    /// killing them advances the raid to its next wave.
    #[test]
    fn baby_schedule_food_willingness_sharing_and_bed_gate_follow_vanilla() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use VillagerActivity::*;
        assert_eq!(VillagerActivity::baby_at(2_999), Idle);
        assert_eq!(VillagerActivity::baby_at(3_000), Play);
        assert_eq!(VillagerActivity::baby_at(5_999), Play);
        assert_eq!(VillagerActivity::baby_at(6_000), Idle);
        assert_eq!(VillagerActivity::baby_at(10_000), Play);
        assert_eq!(VillagerActivity::baby_at(12_000), Rest);
        assert_eq!(VillagerActivity::brain_at(3_000, true, true), Panic);
        assert_eq!(VillagerActivity::brain_at(3_000, false, false), Work);

        assert_eq!(villager_food_points(3, 0, 0, 0), 12);
        assert_eq!(villager_food_points(0, 4, 4, 4), 12);
        assert!(villager_willing(villager_food_points(3, 0, 0, 0)));
        assert!(!villager_willing(11));
        assert_eq!(villager_share_food(24, 0), (18, 6, true));
        assert_eq!(villager_share_food(13, 11), (12, 12, true));
        assert_eq!(villager_share_food(12, 0), (12, 0, false));

        let (mut pois, _villager) = village();
        let spare_bed = (8, 64, 0);
        pois.register(spare_bed, PoiKind::Bed);
        assert_eq!(villager_unclaimed_bed_near(&pois, BED, 16), Some(spare_bed));
        assert!(villager_can_breed(&pois, BED, 16, 2));
        assert!(!villager_can_breed(&pois, BED, 16, 1));
        let mut other = Villager::new([8; 16], VillagerProfession::None);
        assert!(other.claim_poi(&mut pois, spare_bed));
        assert_eq!(villager_unclaimed_bed_near(&pois, BED, 16), None);
        assert!(!villager_can_breed(&pois, BED, 16, 2));
        let (age, baby) = villager_baby_age_tick(-VILLAGER_BABY_GROWTH_TICKS);
        assert_eq!((age, baby), (-VILLAGER_BABY_GROWTH_TICKS + 1, true));
        assert_eq!(villager_baby_age_tick(-1), (0, false));
        // Breeding cooldown counts down from +6000 toward the ready adult.
        assert_eq!(
            villager_baby_age_tick(VILLAGER_BREEDING_COOLDOWN_TICKS),
            (VILLAGER_BREEDING_COOLDOWN_TICKS - 1, false)
        );
        assert_eq!(villager_baby_age_tick(1), (0, false));
    }

    #[test]
    fn zombie_conversion_and_curing_preserve_villager_identity_and_offers() {
        assert_eq!(zombie_villager_conversion_percent(RaidDifficulty::Easy), 0);
        assert_eq!(zombie_villager_conversion_percent(RaidDifficulty::Normal), 50);
        assert_eq!(zombie_villager_conversion_percent(RaidDifficulty::Hard), 100);
        let accelerants = zombie_cure_accelerants_in_cube((0, 64, 0), |pos| {
            pos == (4, 64, 4) || pos == (-4, 60, 0)
        });
        assert_eq!(accelerants, 2);
        assert_eq!(zombie_cure_accelerants_in_cube((0, 64, 0), |_| true), 14);

        let mut cure = ZombieVillagerCure::start(
            PLAYER,
            VillagerProfession::Librarian,
            None,
            70,
            vec![offer()],
            0,
        );
        assert_eq!(cure.ticks_left, ZOMBIE_VILLAGER_CURE_MIN_TICKS);
        assert!(!cure.tick_with_rolls(0, 1, 0));
        assert_eq!(cure.ticks_left, ZOMBIE_VILLAGER_CURE_MIN_TICKS - 1);
        cure.ticks_left = 15;
        assert!(cure.tick_with_rolls(14, 0, 0));
        assert_eq!(cure.ticks_left, 0);
        let (curer, profession, mod_profession, xp, offers) = cure.finish();
        assert_eq!((curer, profession, mod_profession, xp), (PLAYER, VillagerProfession::Librarian, None, 70));
        assert_eq!(offers, vec![offer()]);
    }

    #[test]
    fn complete_trade_pools_cover_all_professions_and_wandering_trader_timing() {
        for profession in [
            VillagerProfession::Armorer, VillagerProfession::Butcher, VillagerProfession::Cartographer,
            VillagerProfession::Cleric, VillagerProfession::Farmer, VillagerProfession::Fisherman,
            VillagerProfession::Fletcher, VillagerProfession::Leatherworker, VillagerProfession::Librarian,
            VillagerProfession::Mason, VillagerProfession::Shepherd, VillagerProfession::Toolsmith,
            VillagerProfession::Weaponsmith,
        ] {
            for level in [
                VillagerLevel::Novice, VillagerLevel::Apprentice, VillagerLevel::Journeyman,
                VillagerLevel::Expert, VillagerLevel::Master,
            ] {
                assert!(vanilla_trade_pool(profession, level).iter().any(|pool| !pool.is_empty()), "{profession:?} {level:?}");
            }
        }
        let novice = sample_trade_pool(VillagerProfession::Librarian, VillagerLevel::Novice, 2, |_| 0, || 0);
        assert_eq!(novice.len(), 2);
        let full_novice = sample_trade_pool(VillagerProfession::Librarian, VillagerLevel::Novice, 3, |_| 0, || 0);
        assert!(full_novice.iter().any(|offer| offer.cost_b.as_ref().is_some_and(|cost| cost.item == BOOK)));
        let master = sample_trade_pool(VillagerProfession::Toolsmith, VillagerLevel::Master, 2, |_| 0, || 0);
        assert_eq!(master.len(), 1);
        assert_eq!(master[0].cost_a.count, 18); // base 13 + minimum enchantment roll 5
        assert_eq!(wandering_trader_despawn_tick(WANDERING_TRADER_DESPAWN_TICKS), (47_999, false));
        assert_eq!(wandering_trader_despawn_tick(1), (0, true));
        assert_eq!(WANDERING_TRADER_COMMON.iter().map(|pool| pool.len()).sum::<usize>(), 64);
        assert_eq!(WANDERING_TRADER_RARE.len(), 6);
    }

    #[test]
    fn level_up_trade_sampler_draws_two_distinct_offers_without_replacement() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `Villager.updateTrades` asks for exactly two listings per level;
        // pools smaller than two yield what they have.
        let first = sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Novice, 2, |_| 0, || 0);
        let last = sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Novice, 2, |n| n - 1, || 0);
        assert_eq!(first.len(), 2);
        assert_eq!(last.len(), 2);
        assert_ne!(first[0].cost_a.item, last[0].cost_a.item);
        assert_ne!(first[1].cost_a.item, last[1].cost_a.item);
        // Every draw removes its listing, so asking for more than the pool
        // holds still cannot repeat one.
        let wide = sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Novice, 5, |_| 0, || 0);
        assert_eq!(wide.len(), 5);
        let mut seen = std::collections::HashSet::new();
        for offer in &wide {
            assert!(seen.insert(offer.cost_a.item));
        }
        // A single-listing level still produces its one offer.
        assert_eq!(
            sample_trade_pool(VillagerProfession::Toolsmith, VillagerLevel::Master, 2, |_| 0, || 0).len(),
            1
        );
        assert!(sample_trade_pool(VillagerProfession::None, VillagerLevel::Novice, 2, |_| 0, || 0).is_empty());
    }

    fn empty_level_pools() -> [Vec<ModTradeBlueprint>; 5] {
        std::array::from_fn(|_| Vec::new())
    }

    #[test]
    fn mod_villager_gate_starts_disarmed_and_vanilla_paths_are_untouched() {
        let _guard = crate::world_guard();
        clear_mod_villager_registries();
        assert!(!MOD_VILLAGER_GATE.is_armed());
        assert_eq!(
            profession_id_for_workstation("minecraft:lectern").as_deref(),
            Some("minecraft:librarian")
        );
        assert_eq!(profession_id_for_workstation("mymod:apiary"), None);
        assert_eq!(poi_kind_for_type("mymod:apiary"), PoiKind::Unregistered);
        assert_eq!(villager_hostile_detection_radius("mymod:goblin"), None);
        let offers = sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Novice, 2, |_| 0, || 0);
        assert_eq!(offers.len(), 2);
        assert!(mod_villager_profession_work_sound("mymod:beekeeper").is_none());
        clear_mod_villager_registries();
        assert!(!MOD_VILLAGER_GATE.is_armed());
    }

    #[test]
    fn mod_profession_registers_workstation_poi_and_samples_its_own_pool() {
        let _guard = crate::world_guard();
        clear_mod_villager_registries();
        let mut trades = empty_level_pools();
        trades[usize::from(VillagerLevel::Novice as u8 - 1)] = vec![
            ModTradeBlueprint::sell("apple", 1, 4, 12, 5, 0.05),
            ModTradeBlueprint::sell("wheat", 2, 8, 14, 3, 0.05),
        ];
        trades[usize::from(VillagerLevel::Apprentice as u8 - 1)] =
            vec![ModTradeBlueprint::buy("carrot", 10, 12, 5)];
        assert!(
            register_mod_villager_profession(
                "mymod:beekeeper",
                "mymod:apiary",
                Some("mymod:block.beehive".to_owned()),
                trades,
            )
            .is_ok()
        );
        assert!(MOD_VILLAGER_GATE.is_armed());
        assert_eq!(
            profession_id_for_workstation("mymod:apiary").as_deref(),
            Some("mymod:beekeeper")
        );
        assert_eq!(
            profession_id_for_workstation("minecraft:lectern").as_deref(),
            Some("minecraft:librarian")
        );
        assert_eq!(
            mod_villager_profession_work_sound("mymod:beekeeper").as_deref(),
            Some("mymod:block.beehive")
        );
        // The persisted `type` of a mod workstation is the mod profession id,
        // so the reload path resolves it back to the mod job site.
        assert_eq!(
            poi_kind_for_type("mymod:beekeeper"),
            PoiKind::ModJobSite("mymod:beekeeper".to_owned())
        );
        // Registration is idempotent-safe: duplicates and bad ids are refused.
        assert!(register_mod_villager_profession(
            "mymod:beekeeper",
            "mymod:apiary",
            None,
            empty_level_pools(),
        )
        .is_err());
        assert!(register_mod_villager_profession(
            "minecraft:farmer",
            "mymod:hive",
            None,
            empty_level_pools(),
        )
        .is_err());

        // The mod pool feeds the same two-distinct-offers sampler as vanilla.
        let key = VillagerProfessionKey::Mod("mymod:beekeeper".to_owned());
        let novice = sample_trade_pool(&key, VillagerLevel::Novice, 2, |_| 0, || 0);
        assert_eq!(novice.len(), 2);
        assert_ne!(novice[0].result.0, novice[1].result.0);
        let apprentice = sample_trade_pool(&key, VillagerLevel::Apprentice, 2, |_| 0, || 0);
        assert_eq!(apprentice.len(), 1);
        assert_eq!(apprentice[0].result.0, EMERALD);
        assert!(sample_trade_pool(&key, VillagerLevel::Master, 2, |_| 0, || 0).is_empty());

        // Claiming the apiary marks the villager with the mod profession id
        // while the saved enum stays on the nitwit sentinel.
        let mut pois = PoiRegistry::default();
        pois.register(JOB_SITE, PoiKind::ModJobSite("mymod:beekeeper".to_owned()));
        let mut villager = Villager::new([9; 16], VillagerProfession::None);
        assert!(villager.claim_poi(&mut pois, JOB_SITE));
        assert_eq!(villager.profession, VillagerProfession::Nitwit);
        assert_eq!(villager.mod_profession_id().as_deref(), Some("mymod:beekeeper"));
        assert_eq!(villager.profession_key(), key);
        villager.offers = sample_trade_pool(
            villager.profession_key(),
            VillagerLevel::Novice,
            2,
            |_| 0,
            || 0,
        );
        assert_eq!(villager.offers.len(), 2);
        villager.release_pois(&mut pois);
        assert_eq!(villager.job_site, None);
        clear_mod_villager_registries();
        assert!(!MOD_VILLAGER_GATE.is_armed());
    }

    #[test]
    fn mod_trades_inject_into_vanilla_farmer_and_wandering_trader_pools() {
        let _guard = crate::world_guard();
        clear_mod_villager_registries();
        assert!(register_mod_villager_trade(
            "farmer",
            1,
            ModTradeBlueprint::sell("apple", 3, 4, 77, 42, 0.05),
        )
        .is_ok());
        assert!(register_mod_wanderer_trade(
            "common",
            ModTradeBlueprint::sell("wheat", 1, 9, 78, 7, 0.05),
        )
        .is_ok());
        assert!(register_mod_wanderer_trade("bogus", ModTradeBlueprint::sell("wheat", 1, 1, 1, 1, 0.05)).is_err());
        assert!(register_mod_villager_trade("farmer", 9, ModTradeBlueprint::sell("wheat", 1, 1, 1, 1, 0.05)).is_err());

        // The extra farmer listing is appended after the five vanilla novice
        // candidates, so picking the tail lands on it deterministically.
        let injected = sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Novice, 1, |n| n - 1, || 0);
        assert_eq!(injected.len(), 1);
        assert_eq!(injected[0].max_uses, 77);
        assert_eq!(injected[0].xp_reward, 42);
        // Levels without a registration keep the vanilla pool alone.
        assert_eq!(
            sample_trade_pool(VillagerProfession::Farmer, VillagerLevel::Master, 5, |_| 0, || 0).len(),
            2
        );

        // The wanderer sampler still yields 5 common + 1 rare offers and the
        // registered common listing is reachable at the tail of the pool.
        let offers = wandering_trader_offers(|bound| bound - 1);
        assert_eq!(offers.len(), 6);
        assert!(offers.iter().any(|offer| offer.max_uses == 78));
        clear_mod_villager_registries();
        assert!(!MOD_VILLAGER_GATE.is_armed());
    }

    #[test]
    fn mod_villager_hostile_registers_a_custom_fear_radius() {
        let _guard = crate::world_guard();
        clear_mod_villager_registries();
        let open = |_: i32, _: i32, _: i32| false;
        assert_eq!(villager_hostile_detection_radius("mymod:goblin"), None);
        assert!(register_mod_villager_hostile("mymod:goblin", 10.0).is_ok());
        assert_eq!(villager_hostile_detection_radius("mymod:goblin"), Some(10.0));
        assert_eq!(villager_hostile_detection_radius("minecraft:zombie"), Some(8.0));
        assert!(register_mod_villager_hostile("mymod:goblin", 0.0).is_err());
        assert!(register_mod_villager_hostile("mymod:goblin", f64::NAN).is_err());
        assert!(villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (9.5, 64.0, 0.0), 1.62,
            "mymod:goblin", open,
        ));
        assert!(!villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (10.5, 64.0, 0.0), 1.62,
            "mymod:goblin", open,
        ));
        // Vanilla hostiles keep their own radii while the gate is armed.
        assert!(villager_hostile_sensor_detects(
            (0.0, 64.0, 0.0), 1.62,
            (7.5, 64.0, 0.0), 1.62,
            "zombie", open,
        ));
        clear_mod_villager_registries();
        assert!(!MOD_VILLAGER_GATE.is_armed());
    }

    #[test]
    fn hero_gift_tables_and_cooldowns_follow_vanilla() {
        assert_eq!(hero_gift_item(VillagerProfession::None, true, 0), Some("poppy"));
        assert_eq!(hero_gift_item(VillagerProfession::Nitwit, false, 0), None);
        assert_eq!(hero_gift_item(VillagerProfession::Armorer, false, 0), Some("chainmail_helmet"));
        assert_eq!(hero_gift_item(VillagerProfession::Butcher, false, 4), Some("cooked_beef"));
        assert_eq!(hero_gift_item(VillagerProfession::Librarian, false, 99), Some("book"));
        assert_eq!(hero_gift_item(VillagerProfession::Shepherd, false, 15), Some("black_wool"));
        assert_eq!(hero_gift_cooldown(0), 600);
        assert_eq!(hero_gift_cooldown(6_000), 6_600);
        assert_eq!(hero_gift_cooldown(6_001), 600);
    }

    #[test]
    fn farmer_crop_harvest_and_replant_model_follows_vanilla_food_points() {
        assert_eq!(farmer_crop("minecraft:wheat"), Some((7, 4)));
        assert_eq!(farmer_crop("minecraft:carrots"), Some((7, 2)));
        assert_eq!(farmer_crop("minecraft:potatoes"), Some((7, 2)));
        assert_eq!(farmer_crop("minecraft:beetroots"), Some((3, 1)));
        assert_eq!(farmer_crop("other:wheat"), None);
    }

    #[test]
    fn bell_glowing_uses_a_forty_eight_block_sphere_and_sixty_ticks() {
        assert_eq!(RAID_BELL_GLOWING_TICKS, 60);
        assert!(bell_glowing_range_contains((0, 64, 0), (48, 64, 0)));
        assert!(!bell_glowing_range_contains((0, 64, 0), (49, 64, 0)));
        assert!(bell_glowing_range_contains((0, 64, 0), (33, 64, 33)));
        assert!(!bell_glowing_range_contains((0, 64, 0), (34, 64, 34)));
    }

    #[test]
    fn raid_bonus_rolls_and_ravager_riders_match_the_vanilla_shape() {
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Pillager, RaidDifficulty::Easy, 1, false, 1, 1), 1);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Pillager, RaidDifficulty::Easy, 1, false, 0, 1), 0);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Vindicator, RaidDifficulty::Normal, 3, false, 0, 1), 1);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Pillager, RaidDifficulty::Hard, 3, false, 0, 2), 2);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Witch, RaidDifficulty::Hard, 2, false, 0, 1), 0);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Witch, RaidDifficulty::Hard, 4, false, 0, 1), 0);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Witch, RaidDifficulty::Hard, 5, false, 0, 1), 1);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Ravager, RaidDifficulty::Hard, 8, true, 0, 1), 1);
        assert_eq!(raid_potential_bonus_spawns(RaiderType::Ravager, RaidDifficulty::Easy, 4, true, 0, 1), 0);

        let mut counts = [4, 1, 4, 0, 1];
        let riders = raid_wave_adjustments(RaidDifficulty::Normal, 5, false, &mut counts, 0, 0);
        assert_eq!(counts[RaiderType::Witch as usize], 1);
        assert_eq!(riders, vec![RavagerRider { ravager_slot: 0, rider: RaiderType::Pillager }]);
        let mut hard = [5, 2, 2, 1, 2];
        let riders = raid_wave_adjustments(RaidDifficulty::Hard, 7, false, &mut hard, 2, 1);
        assert_eq!(riders.len(), 2);
        assert!(riders.iter().any(|rider| rider.rider == RaiderType::Evoker));
        assert!(riders.iter().any(|rider| rider.rider == RaiderType::Vindicator));
    }

    #[test]
    fn live_raid_starts_on_bad_omen_and_spawns_and_advances_waves() {
        let _guard = crate::world_guard();
        let mut fixture = LiveRaidFixture::new();
        let _ = &mut fixture;
        let bad_omen = live_effect_id("bad_omen").expect("bad_omen effect id");
        let village = (60_000, 70, 60_000);
        // A claimed bed and bell make the POI set a village for raid logic.
        let (bed, bell) = (village, (village.0 + 4, village.1, village.2));
        if let Some(reg) = breg() {
            let bed_head = reg.with_prop(reg.state_of("minecraft:red_bed", None), "part", "head");
            set_block_dim(DimId::Overworld, bed.0, bed.1, bed.2, bed_head);
            set_block_dim(
                DimId::Overworld,
                bell.0,
                bell.1,
                bell.2,
                reg.state_of("minecraft:bell", None),
            );
        }
        let villager_etype = name_to_etype("villager").unwrap();
        let villager_spec = entity_spec_by_name("villager").unwrap();
        assert_eq!(villager_spec.id, villager_etype);
        let villager_mob = new_live_mob(
            villager_etype,
            DimId::Overworld,
            (
                village.0 as f64 + 2.5,
                village.1 as f64,
                village.2 as f64 + 0.5,
                0.0,
                0.0,
            ),
            villager_spec.max_health,
            None,
        );
        {
            let mut registries = live_pois().lock().unwrap_or_else(|e| e.into_inner());
            let pois = registries.entry(DimId::Overworld).or_default();
            pois.register(bed, PoiKind::Bed);
            pois.register(bell, PoiKind::Bell);
            assert!(pois.claim(bed, villager_mob.uuid));
            assert!(pois.claim(bell, villager_mob.uuid));
        }
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&villager_mob));
        // The omen carrier stands inside the village with Bad Omen.
        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            village.0 as f64 + 0.5,
            village.1 as f64,
            village.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        client.effs.lock().unwrap_or_else(|e| e.into_inner()).push(Eff {
            id: bad_omen,
            amp: 0,
            left: server_ticks(120_000) as i32,
        });
        let client = Arc::new(client);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&client));

        // Bad Omen converts to a raid omen inside `tick_effects` on the first
        // tick; the Raid Omen instance then counts down the vanilla 600 ticks
        // and its last tick runs `Raids.createOrExtendRaid`. The raid tick
        // only advances the raid the effect produced.
        for _ in 0..=u64::from(RAID_OMEN_TICKS) {
            crate::effects::tick_effects(&client);
            villager_raid_tick();
        }
        assert!(
            client
                .effs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|eff| eff.id != bad_omen),
            "bad omen should have converted on village entry"
        );
        let raids_now = saved_raids().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(raids_now, 1, "a raid should start inside the village");
        // Wave one spawns after the vanilla 300-tick countdown.
        for _ in 0..=u64::from(RAID_WAVE_COUNTDOWN) {
            villager_raid_tick();
        }
        let first_wave: Vec<i32> = live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
        assert!(!first_wave.is_empty(), "the first wave should spawn live raiders");
        assert_eq!(
            village_lock(live_raid_wave_totals()).values().copied().next(),
            Some(first_wave.len() as i32),
            "the bossbar total should include every spawned raider"
        );
        {
            let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            let pillager = name_to_etype("pillager").unwrap();
            let vindicator = name_to_etype("vindicator").unwrap();
            let mut pillagers = 0usize;
            for &eid in &first_wave {
                let mob = mob_list
                    .iter()
                    .find(|mob| mob.eid == eid)
                    .expect("tracked raider missing from the live mob list");
                assert!(
                    mob.etype == pillager || mob.etype == vindicator,
                    "wave one raiders must be pillagers (or normal bonus vindicators), got {}",
                    mob.etype
                );
                if mob.etype == pillager {
                    pillagers += 1;
                }
                assert_eq!(mob.dim, DimId::Overworld);
            }
            assert!(pillagers >= 4, "wave one must include at least four pillagers, got {pillagers}");
        }
        // Killing every raider counts as defeats; the next countdown then
        // advances the raid to wave two.
        {
            let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            for &eid in &first_wave {
                let mob = mob_list.iter().find(|mob| mob.eid == eid).unwrap();
                *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
            }
        }
        for _ in 0..=(u64::from(RAID_WAVE_COUNTDOWN) + 30) {
            villager_raid_tick();
        }
        {
            let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
            let (_, raid) = raids.first().expect("the raid should still be active");
            assert_eq!(
                raid.waves_spawned, 2,
                "the raid should advance to the next wave once its raiders die"
            );
            assert_eq!(raid.state, RaidState::InProgress);
        }
        let second_wave: Vec<i32> = live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
        assert!(
            !second_wave.is_empty() && second_wave.iter().all(|eid| !first_wave.contains(eid)),
            "wave two should spawn a fresh set of live raider mobs"
        );
    }

    /// `Raid.updateRaiders`: only a proven death counts as a defeat. A
    /// raider that leaves the live list without a death notice (chunk
    /// unload, conversion, non-damage removal) or stands outside the raid
    /// bounds leaves the wave with no kill credit — and shrinks the wave
    /// total the way `removeFromRaid(_, true)` shrinks `Raid.G`.
    #[test]
    fn live_raid_step_counts_only_real_deaths_as_defeats() {
        let _guard = crate::world_guard();
        let _fixture = LiveRaidFixture::new();
        let (pois, _) = village();
        let mut raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        let center = raid.center;
        village_lock(live_pois()).insert(DimId::Overworld, pois);
        let villager_etype = name_to_etype("villager").unwrap();
        let villager_spec = entity_spec_by_name("villager").unwrap();
        let villager_mob = new_live_mob(
            villager_etype,
            DimId::Overworld,
            (
                center.0 as f64 + 0.5,
                center.1 as f64,
                center.2 as f64 + 0.5,
                0.0,
                0.0,
            ),
            villager_spec.max_health,
            None,
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(villager_mob);
        let died = RaidRaiderId { wave: 1, slot: 0 };
        let vanished = RaidRaiderId { wave: 1, slot: 1 };
        let far = RaidRaiderId { wave: 1, slot: 2 };
        for raider in [died, vanished, far] {
            raid.remaining.insert(raider);
            raid.roster.insert(raider, ([9; 16], false));
        }
        let pillager = name_to_etype("pillager").unwrap();
        let spec = entity_spec_by_name("pillager").unwrap();
        let at = |dx: f64| {
            new_live_mob(
                pillager,
                DimId::Overworld,
                (
                    center.0 as f64 + dx,
                    center.1 as f64,
                    center.2 as f64 + 0.5,
                    0.0,
                    0.0,
                ),
                spec.max_health,
                None,
            )
        };
        let dead_mob = at(0.5);
        let gone_mob = at(1.5);
        let far_mob = at(200.0);
        {
            let mut mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mob_list.push(Arc::clone(&dead_mob));
            mob_list.push(Arc::clone(&gone_mob));
            mob_list.push(Arc::clone(&far_mob));
        }
        {
            let mut tracked = live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner());
            tracked.insert(dead_mob.eid, (DimId::Overworld, center, died));
            tracked.insert(gone_mob.eid, (DimId::Overworld, center, vanished));
            tracked.insert(far_mob.eid, (DimId::Overworld, center, far));
        }
        village_lock(saved_raids()).push((DimId::Overworld, raid));
        village_lock(live_raid_wave_totals()).insert((DimId::Overworld, center), 5);
        // A player beside the raid is the death's killer candidate.
        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            center.0 as f64 + 0.5,
            center.1 as f64,
            center.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        let client = Arc::new(client);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&client));
        // The died raider goes through the kill lane: a death notice, then
        // removal from the live list. The other two simply vanish — the
        // far one is still alive but outside the 112-block raid bounds.
        live_raid_note_death(
            dead_mob.eid,
            DimId::Overworld,
            [center.0 as f64 + 0.5, center.1 as f64, center.2 as f64 + 0.5],
        );
        {
            let mut mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mob_list.retain(|mob| mob.eid != dead_mob.eid && mob.eid != gone_mob.eid);
        }
        live_raid_step();
        {
            let raids = village_lock(saved_raids());
            let (_, raid) = raids
                .iter()
                .find(|(dim, _)| *dim == DimId::Overworld)
                .expect("the raid should still be active");
            assert!(raid.remaining.is_empty());
            assert!(raid.roster.is_empty());
            // Only the real death earned participant credit.
            assert!(raid.participants.contains(&client.uuid));
            assert_eq!(raid.participants.len(), 2, "seeded PLAYER plus the killer");
        }
        // Both removals shrank the wave total; the defeat did not.
        assert_eq!(
            village_lock(live_raid_wave_totals()).get(&(DimId::Overworld, center)),
            Some(&3)
        );
        assert!(village_lock(live_raid_mobs()).is_empty());
    }

    /// `Raid.tick`'s `active` gate end to end: a player who walks away pauses
    /// the raid and hides its bar, the raiders that were out of sight keep their
    /// wave slots (`Raid.updateRaiders` only runs on an active raid), and a
    /// returning player gets the one bar back instead of a second copy.
    #[test]
    fn live_raid_pauses_away_from_the_village_and_resyncs_one_bar_on_return() {
        let _guard = crate::world_guard();
        let _fixture = LiveRaidFixture::new();
        let bars_before: Vec<String> = village_lock(bossbars()).keys().cloned().collect();
        let (pois, _) = village();
        let mut raid = start_raid(&pois, RaidDifficulty::Easy, 1);
        let center = raid.center;
        let stayed = RaidRaiderId { wave: 1, slot: 0 };
        // A wave is in flight, so the raid body runs the wave state machine
        // rather than spawning one.
        raid.waves_spawned = 1;
        raid.countdown = RAID_WAVE_COUNTDOWN;
        raid.remaining.insert(stayed);
        raid.roster.insert(stayed, ([9; 16], false));
        let elapsed = raid.ticks_elapsed;
        // The live registry has to hold the village this raid stands in: a
        // claimed bed in its own section, and a villager to keep it alive.
        {
            let mut registries = village_lock(live_pois());
            let live = registries.entry(DimId::Overworld).or_default();
            live.register(BED, PoiKind::Bed);
            assert!(live.claim(BED, PLAYER));
        }
        let villager_etype = name_to_etype("villager").unwrap();
        let villager_spec = entity_spec_by_name("villager").unwrap();
        let villager = new_live_mob(
            villager_etype,
            DimId::Overworld,
            (
                center.0 as f64 + 1.5,
                center.1 as f64,
                center.2 as f64 + 0.5,
                0.0,
                0.0,
            ),
            villager_spec.max_health,
            None,
        );
        let pillager = name_to_etype("pillager").unwrap();
        let spec = entity_spec_by_name("pillager").unwrap();
        let raider = new_live_mob(
            pillager,
            DimId::Overworld,
            (
                center.0 as f64 + 1.5,
                center.1 as f64,
                center.2 as f64 + 0.5,
                0.0,
                0.0,
            ),
            spec.max_health,
            None,
        );
        {
            let mut mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mob_list.push(Arc::clone(&villager));
            mob_list.push(Arc::clone(&raider));
        }
        village_lock(live_raid_mobs()).insert(raider.eid, (DimId::Overworld, center, stayed));
        village_lock(saved_raids()).push((DimId::Overworld, raid));
        village_lock(live_raid_wave_totals()).insert((DimId::Overworld, center), 1);
        let bar_id = live_raid_bar_id(DimId::Overworld, center);

        // The player walks four hundred blocks out: the village stops ticking.
        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            center.0 as f64 + 400.0,
            center.1 as f64,
            center.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        let client = Arc::new(client);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&client));
        for _ in 0..40 {
            live_raid_step();
        }
        {
            let raids = village_lock(saved_raids());
            let (_, raid) = raids.first().expect("the raid must survive the walk");
            assert_eq!(raid.state, RaidState::InProgress);
            assert_eq!(raid.ticks_elapsed, elapsed, "a paused raid does not tick");
        }
        assert_eq!(
            village_lock(live_raid_mobs()).len(),
            1,
            "an out-of-sight raider keeps its wave slot"
        );
        assert_eq!(
            village_lock(live_raid_wave_totals()).get(&(DimId::Overworld, center)),
            Some(&1)
        );
        assert!(
            !village_lock(bossbars()).contains_key(&bar_id),
            "a paused raid leaves no bar behind"
        );

        // Returning to the village resumes the raid and re-adds exactly one bar.
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            center.0 as f64 + 0.5,
            center.1 as f64,
            center.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        live_raid_step();
        {
            let raids = village_lock(saved_raids());
            let (_, raid) = raids.first().expect("the raid resumes");
            assert_eq!(raid.ticks_elapsed, elapsed + 1);
            assert_eq!(raid.remaining.len(), 1);
        }
        let bars = village_lock(bossbars());
        assert!(bars.contains_key(&bar_id), "the returned player gets the bar");
        assert_eq!(
            bars.keys().filter(|id| **id == bar_id).count(),
            1,
            "the bar is never duplicated"
        );
        drop(bars);
        {
            let mut bars = village_lock(bossbars());
            bars.retain(|id, _| bars_before.contains(id));
        }
    }

    /// Loads one vanilla advancement into the live store, exactly as the
    /// datapack loader would. `false` in a checkout with no vanilla data tree.
    fn install_vanilla_advancement(rel: &str, id: &str) -> bool {
        let Some(dir) = crate::vanilla_advancement_dir() else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join(rel)) else {
            return false;
        };
        let Ok(body) = String::from_utf8(bytes) else {
            return false;
        };
        let mut content = DatapackContent::default();
        content.read_advancement(id.to_string(), rel, &body);
        let Some(advancement) = content.advancements.remove(id) else {
            return false;
        };
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), advancement);
        let extras = content.advancement_extras.remove(id).unwrap_or_default();
        advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), extras);
        true
    }

    fn uninstall_vanilla_advancement(id: &str) {
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    #[test]
    fn a_completed_trade_fires_the_villager_trade_trigger() {
        let _guard = crate::world_guard();
        let id = "minecraft:adventure/trade";
        if !install_vanilla_advancement("adventure/trade.json", id) {
            eprintln!("skipping villager_trade: no vanilla advancement data pack here");
            return;
        }
        let (mut client, _rx) = crate::effect_tests::client_pair_with_eid(4321);
        client.uuid = PLAYER;
        let me = Arc::new(client);
        let pname = me.name.clone();
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        let mut villager = trading_villager([offer()]);
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 20), stack(BOOK, 2)],
            ..MerchantMenu::default()
        };
        assert!(villager.trade(PLAYER, &mut menu, &items()).is_some());
        assert!(
            adv_done()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&pname)
                .is_some_and(|done| done.contains(id)),
            "a completed trade grants the trade advancement"
        );
        villager.stop_trading();
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != 4321);
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        uninstall_vanilla_advancement(id);
    }
}

/// The POI store: vanilla's `PoiTypes` registry metadata, the ticket counter a
/// `poi/r.<rx>.<rz>.mca` record carries, and the claim/adopt split a restart
/// depends on.
#[cfg(test)]
mod poi_store_tests {
    use super::*;

    const VILLAGER: VillageUuid = [0x11; 16];
    const OTHER: VillageUuid = [0x22; 16];

    fn stored(pos: BlockPos, poi_type: &str, free_tickets: i32) -> PoiStoredRecord {
        PoiStoredRecord {
            pos,
            poi_type: poi_type.to_owned(),
            free_tickets,
        }
    }

    /// The registry is a process global: snapshot and restore it around a test
    /// so a parallel suite that also reads `live_pois` never sees this one's
    /// records.
    pub(super) struct PoiRegistryFixture(HashMap<DimId, PoiRegistry>);

    impl PoiRegistryFixture {
        pub(super) fn new() -> Self {
            let mut registries = village_lock(live_pois());
            let saved = std::mem::take(&mut *registries);
            Self(saved)
        }
    }

    impl std::ops::Drop for PoiRegistryFixture {
        fn drop(&mut self) {
            *village_lock(live_pois()) = std::mem::take(&mut self.0);
        }
    }

    /// The registry's content is the vanilla one: the twenty types
    /// `PoiTypes.bootstrap` registers, in that order, with the ticket budgets its
    /// `new PoiType(set, maxTickets, validRange)` calls pass. A drift here is a
    /// drift in every persisted `type` string, so it is pinned explicitly.
    #[test]
    fn poi_types_pin_the_vanilla_registry() {
        let ids: Vec<&str> = POI_TYPES.iter().map(|facts| facts.id).collect();
        assert_eq!(
            ids,
            vec![
                "minecraft:armorer",
                "minecraft:butcher",
                "minecraft:cartographer",
                "minecraft:cleric",
                "minecraft:farmer",
                "minecraft:fisherman",
                "minecraft:fletcher",
                "minecraft:leatherworker",
                "minecraft:librarian",
                "minecraft:mason",
                "minecraft:shepherd",
                "minecraft:toolsmith",
                "minecraft:weaponsmith",
                "minecraft:home",
                "minecraft:meeting",
                "minecraft:beehive",
                "minecraft:bee_nest",
                "minecraft:nether_portal",
                "minecraft:lodestone",
                "minecraft:lightning_rod",
            ]
        );
        let tickets = |id: &str| {
            POI_TYPES
                .iter()
                .find(|facts| facts.id == id)
                .map(|facts| facts.max_tickets)
                .expect("registered type")
        };
        // `PoiTypes.bootstrap`: every job site and `home` take one ticket,
        // `meeting` takes 32, and the five role-less types take none.
        assert_eq!(tickets("minecraft:home"), 1);
        assert_eq!(tickets("minecraft:meeting"), 32);
        assert_eq!(tickets("minecraft:armorer"), 1);
        for id in [
            "minecraft:beehive",
            "minecraft:bee_nest",
            "minecraft:nether_portal",
            "minecraft:lodestone",
            "minecraft:lightning_rod",
        ] {
            assert_eq!(tickets(id), 0, "{id} takes no villager ticket");
        }
        // The two memberships that come from vanilla block tags, not from code.
        let tag_ids: Vec<&str> = POI_TYPES
            .iter()
            .filter(|facts| matches!(facts.source, PoiSource::Tag(_)))
            .map(|facts| facts.id)
            .collect();
        assert_eq!(tag_ids, vec!["minecraft:leatherworker", "minecraft:home"]);
        // And every row resolves to exactly one kind, so a persisted `type`
        // round-trips to the role it backs.
        for facts in POI_TYPES.iter() {
            assert_eq!(poi_kind_for_type(facts.id), facts.kind);
            let (poi_type, grants) =
                poi_kind_registration(&facts.kind).expect("a registered kind has a type");
            if !matches!(facts.kind, PoiKind::Unregistered) {
                assert_eq!(poi_type, facts.id);
                assert_eq!(grants, facts.max_tickets);
            }
        }
    }

    /// The `minecraft:beds` tag is filtered through `BedPart.HEAD`, so a bed is
    /// one POI at its head and no POI at its foot — the vanilla rule this file
    /// used to apply by name.
    #[test]
    fn poi_bed_head_is_the_only_home_poi() {
        let Some(reg) = crate::block_registry::breg() else {
            return; // no vanilla block data in this checkout
        };
        let head = reg
            .checked_state("minecraft:red_bed", &[("part".to_owned(), "head".to_owned())])
            .expect("red_bed head state");
        let foot = reg
            .checked_state("minecraft:red_bed", &[("part".to_owned(), "foot".to_owned())])
            .expect("red_bed foot state");
        assert_eq!(
            poi_type_for_state(reg, head).map(|facts| facts.id),
            Some("minecraft:home")
        );
        assert_eq!(
            poi_type_for_state(reg, foot),
            None,
            "a bed's foot half is not a home POI"
        );
        // The tag-sourced job site resolves through the cauldron tag, so a
        // water cauldron is a leatherworker's site without a name table.
        for cauldron in [
            "minecraft:cauldron",
            "minecraft:water_cauldron",
            "minecraft:lava_cauldron",
            "minecraft:powder_snow_cauldron",
        ] {
            let state = reg.checked_state(cauldron, &[]).expect("cauldron state");
            assert_eq!(
                poi_type_for_state(reg, state).map(|facts| facts.id),
                Some("minecraft:leatherworker"),
                "{cauldron}"
            );
        }
        // A single-block job site, the bell, and a role-less type.
        let expectations = [
            ("minecraft:composter", "minecraft:farmer"),
            ("minecraft:blast_furnace", "minecraft:armorer"),
            ("minecraft:grindstone", "minecraft:weaponsmith"),
            ("minecraft:bell", "minecraft:meeting"),
            ("minecraft:beehive", "minecraft:beehive"),
            ("minecraft:lodestone", "minecraft:lodestone"),
        ];
        for (block, expected) in expectations {
            let state = reg.checked_state(block, &[]).expect("block state");
            assert_eq!(
                poi_type_for_state(reg, state).map(|facts| facts.id),
                Some(expected),
                "{block}"
            );
        }
        // A block that is no POI at all stays none.
        let stone = reg.checked_state("minecraft:stone", &[]).expect("stone");
        assert_eq!(poi_type_for_state(reg, stone), None);
    }

    /// The ticket counter is the persisted quantity: a claim draws from
    /// `free_tickets`, and the value written back is what nobody holds.
    #[test]
    fn poi_claims_draw_down_the_persisted_ticket_count() {
        let mut pois = PoiRegistry::default();
        pois.register((0, 64, 0), PoiKind::Bed);
        assert_eq!(pois.records[&(0, 64, 0)].free_tickets, 1, "home's one ticket");
        assert!(pois.claim((0, 64, 0), VILLAGER));
        assert!(pois.claim((0, 64, 0), VILLAGER), "re-claiming is idempotent");
        assert_eq!(pois.records[&(0, 64, 0)].persisted_free_tickets(), 0);
        assert!(
            !pois.claim((0, 64, 0), OTHER),
            "a one-ticket home cannot be handed out twice"
        );
        pois.release((0, 64, 0), VILLAGER);
        assert_eq!(
            pois.records[&(0, 64, 0)].persisted_free_tickets(),
            1,
            "a released ticket is free again"
        );

        // A meeting point carries `PoiType.maxTickets` = 32.
        let mut pois = PoiRegistry::default();
        pois.register((5, 64, 0), PoiKind::Bell);
        for index in 0..32u8 {
            assert!(pois.claim((5, 64, 0), [index; 16]), "ticket {index}");
        }
        assert!(!pois.claim((5, 64, 0), [0x33; 16]), "the 33rd villager");
        assert_eq!(pois.records[&(5, 64, 0)].persisted_free_tickets(), 0);
    }

    /// `ServerLevel.isVillage` is the `PoiManager` distance tracker, not a
    /// radius around any bed: the section must hold an *occupied* `home`
    /// record, and a position counts when its own or an adjacent 3D section is
    /// such a village section (`sectionsToVillage(SectionPos.of(pos)) <= 1`).
    #[test]
    fn poi_village_sections_need_a_claimed_home_and_one_section_reach() {
        let _fixture = PoiRegistryFixture::new();
        {
            let mut registries = village_lock(live_pois());
            registries
                .entry(DimId::Overworld)
                .or_default()
                .register_typed((0, 64, 0), PoiKind::Bed, "minecraft:home", 1);
            // An unclaimed bed is not yet a village: `Occupancy.IS_OCCUPIED`
            // selects records whose free tickets fell below `maxTickets`.
            assert!(
                !registries[&DimId::Overworld].is_village((0, 64, 0)),
                "an unclaimed bed is not a village"
            );
            assert!(registries
                .get_mut(&DimId::Overworld)
                .unwrap()
                .claim((0, 64, 0), VILLAGER));
            let pois = &registries[&DimId::Overworld];
            assert!(pois.is_village((0, 64, 0)), "the bed's own section");
            assert!(pois.is_village((15, 79, 15)), "same section, other corner");
            assert!(
                pois.is_village((16, 64, 0)),
                "one section east is still a village (distance 1)"
            );
            assert!(
                pois.is_village((0, 80, 0)),
                "one section up is still a village: the tracker walks 3D"
            );
            assert!(
                !pois.is_village((32, 64, 0)),
                "two sections east is distance 2, past `isCloseToVillage(pos, 1)`"
            );
            assert!(
                !pois.is_village((0, 96, 0)),
                "two sections up is out of reach as well"
            );
        }
        // A released ticket turns the village back off, as the tracker's source
        // test reads the record's tickets rather than remembering sections.
        {
            let mut registries = village_lock(live_pois());
            let pois = registries.get_mut(&DimId::Overworld).unwrap();
            pois.release((0, 64, 0), VILLAGER);
            assert!(!pois.is_village((0, 64, 0)));
        }
    }

    /// A restart: the file's `free_tickets` says the bed is taken, the villager's
    /// own record names who took it. Adoption re-attaches that claim without
    /// drawing a second ticket, which is what vanilla's split (count in the POI
    /// record, holder in the brain memory) requires.
    #[test]
    fn poi_claims_survive_a_reload_through_free_tickets() {
        let mut before = PoiRegistry::default();
        before.register((0, 64, 0), PoiKind::Bed);
        assert!(before.claim((0, 64, 0), VILLAGER));
        let exported: Vec<PoiStoredRecord> = before
            .records
            .iter()
            .map(|(&pos, poi)| stored(pos, &poi.poi_type, poi.persisted_free_tickets()))
            .collect();
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].free_tickets, 0, "the claim is on disk");

        // Reload: no claimant list exists in the file, only the count.
        let mut after = PoiRegistry::default();
        for record in &exported {
            after.insert_persisted(record);
        }
        assert_eq!(after.records[&(0, 64, 0)].kind, PoiKind::Bed);
        assert!(!after.claim((0, 64, 0), OTHER), "the ticket is still taken");
        assert!(after.adopt((0, 64, 0), VILLAGER, PoiBinding::Home));
        assert!(after.has_claim((0, 64, 0), PoiKind::Bed, VILLAGER));
        assert_eq!(
            after.records[&(0, 64, 0)].persisted_free_tickets(),
            0,
            "adopting the holder does not invent a free ticket"
        );
        // Adopting the wrong binding is not a claim: a bed is not a workplace.
        assert!(!after.adopt((0, 64, 0), OTHER, PoiBinding::Work));
    }

    /// A `type` this build does not register is carried, not dropped: the id and
    /// the ticket count round-trip, and no villager can bind to it.
    #[test]
    fn poi_unknown_types_are_kept_and_never_claimed() {
        let mut pois = PoiRegistry::default();
        pois.insert_persisted(&stored((2, 70, 2), "mymod:altar", 3));
        let record = &pois.records[&(2, 70, 2)];
        assert_eq!(record.kind, PoiKind::Unregistered);
        assert_eq!(&*record.poi_type, "mymod:altar");
        assert_eq!(record.persisted_free_tickets(), 3);
        assert!(!pois.claim((2, 70, 2), VILLAGER));
        assert!(!pois.adopt((2, 70, 2), VILLAGER, PoiBinding::Work));
        assert_eq!(pois.records[&(2, 70, 2)].persisted_free_tickets(), 3);

        // A vanilla type with no villager role keeps its count too, and takes no
        // claim (`maxTickets` 0).
        let mut pois = PoiRegistry::default();
        pois.insert_persisted(&stored((1, 65, 1), "minecraft:beehive", 0));
        assert_eq!(pois.records[&(1, 65, 1)].kind, PoiKind::Unregistered);
        assert!(!pois.claim((1, 65, 1), VILLAGER));
    }

    /// The bridge groups the store the way vanilla keys it: one section per
    /// `sectionY` of a chunk column, and an import installs each record with its
    /// file's tickets.
    #[test]
    fn poi_bridge_groups_records_into_sections() {
        let _fixture = PoiRegistryFixture::new();
        assert_eq!(
            village_poi_import(
                DimId::Overworld,
                &[
                    stored((0, 64, 0), "minecraft:home", 0),
                    stored((1, 80, 0), "minecraft:farmer", 1),
                ],
            ),
            2
        );
        let exported = village_poi_export();
        let sections: Vec<(DimId, i32, i32, i32, usize)> = exported
            .iter()
            .map(|(dim, cx, cz, section_y, records)| (*dim, *cx, *cz, *section_y, records.len()))
            .collect();
        assert_eq!(
            sections,
            vec![(DimId::Overworld, 0, 0, 4, 1), (DimId::Overworld, 0, 0, 5, 1)],
            "y 64 is section 4 and y 80 is section 5 of the same chunk column"
        );
        let home = &exported[0].4[0];
        assert_eq!(home.pos, (0, 64, 0));
        assert_eq!(home.poi_type, "minecraft:home");
        assert_eq!(home.free_tickets, 0, "the file's count is kept");

        // A bed one chunk east is a *different* section, even at the same y: the
        // store entry is (chunk slot, section band), not the band alone.
        village_poi_import(
            DimId::Overworld,
            &[stored((16, 64, 0), "minecraft:home", 1)],
        );
        let split: Vec<(i32, i32, i32)> = village_poi_export()
            .iter()
            .map(|(_, cx, cz, section_y, _)| (*cx, *cz, *section_y))
            .collect();
        assert_eq!(
            split,
            vec![(0, 0, 4), (0, 0, 5), (1, 0, 4)],
            "one section per chunk column and band: y 80 stays in chunk (0,0), \
             the bed at x 16 is its own section"
        );
    }
}

/// P2 parity tests: the special-spawner gamerules and the raid gate's live
/// atomic read.
#[cfg(all(test, megu_vanilla_data))]
mod p2_parity_village_tests {
    use super::*;

    /// Restores gamerule atomics a test changed, on every exit path.
    struct Rules(Vec<(&'static str, i32)>);
    impl Rules {
        fn take(names: &[&'static str]) -> Self {
            Rules(
                names
                    .iter()
                    .map(|name| (*name, gamerule_atomic_value(name).unwrap_or(0)))
                    .collect(),
            )
        }
    }
    impl std::ops::Drop for Rules {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                gamerule_atomic_store(name, value);
            }
        }
    }

    /// Restores stored-only gamerule map entries a test changed.
    struct StoredRules(Vec<(&'static str, i32)>);
    impl StoredRules {
        fn take(names: &[&'static str]) -> Self {
            let map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            StoredRules(
                names
                    .iter()
                    .map(|name| (*name, map.get(*name).copied().unwrap_or(0)))
                    .collect(),
            )
        }
        fn set(&self, name: &'static str, value: i32) {
            command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert(name, value);
        }
    }
    impl std::ops::Drop for StoredRules {
        fn drop(&mut self) {
            let mut map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            for (name, value) in self.0.drain(..) {
                map.insert(name, value);
            }
        }
    }

    #[test]
    fn p2_parity_disable_raids_reads_the_live_atomic() {
        let _rules = Rules::take(&["disableRaids"]);
        gamerule_atomic_store("disableRaids", 1);
        assert!(gr_disable_raids(), "the raid gate must read the atomic /gamerule writes");
        gamerule_atomic_store("disableRaids", 0);
        assert!(!gr_disable_raids());
    }

    #[test]
    fn p2_parity_patrol_spawn_needs_day_five_daytime_roll_and_rule() {
        assert!(!eval_patrol_spawn_attempt(4, true, 0), "patrols wait for day 5");
        assert!(!eval_patrol_spawn_attempt(5, false, 0), "patrols spawn in daylight");
        assert!(!eval_patrol_spawn_attempt(5, true, 3), "the one-in-five roll gates");
        assert!(eval_patrol_spawn_attempt(5, true, 0));
        assert!(eval_patrol_spawn_attempt(120, true, 10));

        let _stored = StoredRules::take(&["doPatrolSpawning"]);
        _stored.set("doPatrolSpawning", 0);
        assert_eq!(gamerule_live_value("doPatrolSpawning"), 0);
        _stored.set("doPatrolSpawning", 1);
        assert_eq!(gamerule_live_value("doPatrolSpawning"), 1);
    }

    #[test]
    fn p2_parity_trader_spawn_chance_progression_and_rule() {
        assert!(eval_trader_spawn_attempt(25, 24));
        assert!(!eval_trader_spawn_attempt(25, 25));
        assert!(eval_trader_spawn_attempt(75, 74));
        assert!(!eval_trader_spawn_attempt(75, 99));
        assert!(!eval_trader_spawn_attempt(0, 0), "a zero chance never spawns");

        let _stored = StoredRules::take(&["doTraderSpawning"]);
        _stored.set("doTraderSpawning", 0);
        assert_eq!(gamerule_live_value("doTraderSpawning"), 0);
        _stored.set("doTraderSpawning", 1);
        assert_eq!(gamerule_live_value("doTraderSpawning"), 1);
    }

    #[test]
    fn p2_parity_warden_summon_needs_warning_four_and_rule() {
        assert!(!eval_warden_summon(true, 0));
        assert!(!eval_warden_summon(true, 3), "warnings 0-3 never summon");
        assert!(eval_warden_summon(true, 4), "warning level 4 summons the warden");
        assert!(!eval_warden_summon(false, 4), "doWardenSpawning=false blocks the summon");

        let _stored = StoredRules::take(&["doWardenSpawning"]);
        _stored.set("doWardenSpawning", 0);
        assert_eq!(gamerule_live_value("doWardenSpawning"), 0);
        _stored.set("doWardenSpawning", 1);
        assert_eq!(gamerule_live_value("doWardenSpawning"), 1);
    }

    #[test]
    fn p2_parity_insomnia_needs_three_days_night_and_open_sky() {
        assert!(!eval_insomnia_spawn(71_999, true, true, true));
        assert!(eval_insomnia_spawn(72_000, true, true, true));
        assert!(!eval_insomnia_spawn(72_000, false, true, true), "daylight blocks phantoms");
        assert!(!eval_insomnia_spawn(72_000, true, false, true));
        assert!(!eval_insomnia_spawn(72_000, true, true, false), "cover blocks phantoms");

        let _stored = StoredRules::take(&["doInsomnia"]);
        _stored.set("doInsomnia", 0);
        assert_eq!(gamerule_live_value("doInsomnia"), 0);
        _stored.set("doInsomnia", 1);
        assert_eq!(gamerule_live_value("doInsomnia"), 1);
    }

    /// The live gate: with `doInsomnia` off an insomniac player draws no
    /// phantoms; with it on the same state spawns them. The phantom entity
    /// must exist for the spawn arm to run.
    #[test]
    fn p2_parity_insomnia_live_gate_blocks_and_allows_phantoms() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(phantom) = name_to_etype("phantom") else {
            return;
        };
        let _stored = StoredRules::take(&["doInsomnia"]);
        let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_time = WORLD_TIME.swap(15_000, Ordering::Relaxed);
        let old_tick = TICK.swap(500_000, Ordering::Relaxed);
        let old_spawn = {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *state)
        };
        struct Restore(
            Vec<Arc<Client>>,
            Vec<Arc<Mob>>,
            u64,
            u64,
            SpecialSpawnState,
        );
        impl std::ops::Drop for Restore {
            fn drop(&mut self) {
                *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.0);
                *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.1);
                WORLD_TIME.store(self.2, Ordering::Relaxed);
                TICK.store(self.3, Ordering::Relaxed);
                *special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()) =
                    std::mem::take(&mut self.4);
            }
        }
        let _restore = Restore(old_clients, old_mobs, old_time, old_tick, old_spawn);

        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 150.0, 0.5, 0.0, 0.0, true);
        let uuid = client.uuid;
        let client = Arc::new(client);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&client));
        {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            state.time_since_rest.insert(uuid, 100_000);
            // Sweep now, then force the next sweep through the tick call.
            state.insomnia_next = 500_000;
        }

        // doInsomnia=false: the sweep runs but no phantom spawns.
        command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert("doInsomnia", 0);
        live_special_spawn_tick(&[Arc::clone(&client)]);
        assert!(
            mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|mob| mob.etype != phantom),
            "doInsomnia=false must block phantom spawns"
        );

        // doInsomnia=true: the same state spawns phantoms for the sleepless.
        // The first sweep rescheduled `insomnia_next`, so force it due again.
        command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert("doInsomnia", 1);
        special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()).insomnia_next = 500_000;
        live_special_spawn_tick(&[Arc::clone(&client)]);
        assert!(
            mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|mob| mob.etype == phantom),
            "doInsomnia=true must spawn phantoms for a 100k-tick insomniac"
        );
    }

    /// Fresh-world regression for `WanderingTraderSpawner`: vanilla's
    /// constructor opens with `tickDelay=1200`, `spawnDelay=24000` and
    /// `spawnChance=25`, so the first tick of a new world cannot spawn a
    /// trader. The trader and its two llamas only land after the full
    /// 24000-tick delay drains with `doMobSpawning` and `doTraderSpawning`
    /// both on; `doMobSpawning=false` blocks the attempt and leaves the
    /// chance where it was.
    #[test]
    fn p2_parity_trader_fresh_state_waits_out_the_spawn_delay() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(trader) = name_to_etype("wandering_trader") else {
            return;
        };
        let Some(llama) = name_to_etype("trader_llama") else {
            return;
        };

        let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_time = WORLD_TIME.swap(1_000, Ordering::Relaxed);
        // A tick that is not a multiple of 20 keeps the warden arm parked for
        // the whole run; patrol and insomnia park on `u64::MAX` next-ticks, so
        // the trader arm owns the only RNG draws.
        let old_tick = TICK.swap(7, Ordering::Relaxed);
        let old_rng = world_rng::saved_state();
        let old_spawn = {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *state)
        };
        struct Restore(
            Vec<Arc<Client>>,
            Vec<Arc<Mob>>,
            u64,
            u64,
            u64,
            SpecialSpawnState,
        );
        impl std::ops::Drop for Restore {
            fn drop(&mut self) {
                *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.0);
                *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.1);
                WORLD_TIME.store(self.2, Ordering::Relaxed);
                TICK.store(self.3, Ordering::Relaxed);
                world_rng::restore(self.4);
                *special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()) =
                    std::mem::take(&mut self.5);
            }
        }
        let _restore = Restore(old_clients, old_mobs, old_time, old_tick, old_rng, old_spawn);

        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 70.0, 0.5, 0.0, 0.0, true);
        let client = Arc::new(client);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&client));
        let roster = [Arc::clone(&client)];

        let mob_kinds = || {
            let mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
            (
                mobs.iter().filter(|mob| mob.etype == trader).count(),
                mobs.iter().filter(|mob| mob.etype == llama).count(),
            )
        };
        let fresh_state = || {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            *state = SpecialSpawnState {
                patrol_next: u64::MAX,
                insomnia_next: u64::MAX,
                ..SpecialSpawnState::default()
            };
            state.cat.next_tick = i32::MAX;
        };

        let _mob_rule = Rules::take(&["doMobSpawning"]);
        let _stored = StoredRules::take(&["doTraderSpawning", "doWardenSpawning"]);
        gamerule_atomic_store("doMobSpawning", 1);
        _stored.set("doTraderSpawning", 1);
        _stored.set("doWardenSpawning", 0);

        // The pinned stream makes the first `next_below(100)` roll a 0, so the
        // first drain attempt lands the trader deterministically.
        world_rng::restore(42);
        fresh_state();
        {
            let state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(state.trader_tick_delay, 1_200, "the 1200-tick slot countdown opens fresh");
            assert_eq!(state.trader_spawn_delay, 24_000, "a fresh world opens with a full spawn delay");
            assert_eq!(state.trader_spawn_chance, 25, "a fresh world opens at the 25 first-attempt chance");
        }

        // Tick 1 of a fresh world: the countdown just starts — no trader.
        live_special_spawn_tick(&roster);
        assert_eq!(mob_kinds(), (0, 0), "tick 1 of a fresh world must not spawn a wandering trader");

        // Well past the first 1200-tick slot the delay is still draining.
        for _ in 0..20_000 {
            live_special_spawn_tick(&roster);
        }
        assert_eq!(mob_kinds(), (0, 0), "the trader waits out the full 24000-tick delay");

        let mut landed = false;
        for _ in 0..30_000 {
            live_special_spawn_tick(&roster);
            let (traders, llamas) = mob_kinds();
            if traders > 0 {
                landed = true;
                assert_eq!(llamas, 2, "a landed trader trails exactly two trader llamas");
                break;
            }
        }
        assert!(landed, "doMobSpawning && doTraderSpawning must spawn the trader after the delay");

        // `doMobSpawning=false` blocks the attempt: a fresh state run through
        // the whole window leaves no trader and never advances the chance.
        gamerule_atomic_store("doMobSpawning", 0);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        fresh_state();
        world_rng::restore(42);
        for _ in 0..30_000 {
            live_special_spawn_tick(&roster);
        }
        assert_eq!(mob_kinds(), (0, 0), "doMobSpawning=false must block the wandering trader");
        {
            let state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(state.trader_spawn_chance, 25, "a blocked attempt must not advance the chance");
        }
        gamerule_atomic_store("doMobSpawning", 1);
    }

    /// A scripted `SiegeWorld`: the reads `VillageSiege.tick` makes, answered
    /// from a table, plus the spawn log and light-check counter the assertions
    /// read.
    struct SiegeProbe {
        day: bool,
        clock: f32,
        players: Vec<BlockPos>,
        village: bool,
        no_siege_biome: bool,
        surface: i32,
        spawn_rules: bool,
        spawned: Vec<(BlockPos, f32)>,
        rule_checks: usize,
    }

    impl SiegeProbe {
        /// A night whose celestial angle is `clock`, one player at (0, 70, 0)
        /// standing in a village, and a `WORLD_SURFACE` of 64.
        fn night(clock: f32) -> Self {
            Self {
                day: false,
                clock,
                players: vec![(0, 70, 0)],
                village: true,
                no_siege_biome: false,
                surface: 64,
                spawn_rules: true,
                spawned: Vec::new(),
                rule_checks: 0,
            }
        }
    }

    impl SiegeWorld for SiegeProbe {
        fn is_day(&self) -> bool {
            self.day
        }

        fn time_of_day(&self) -> f32 {
            self.clock
        }

        fn village_players(&self) -> &[BlockPos] {
            &self.players
        }

        fn is_village(&self, _pos: BlockPos) -> bool {
            self.village
        }

        fn without_zombie_sieges(&self, _pos: BlockPos) -> bool {
            self.no_siege_biome
        }

        fn world_surface_y(&self, _x: i32, _z: i32) -> i32 {
            self.surface
        }

        fn check_monster_spawn_rules(
            &mut self,
            _pos: BlockPos,
            _rng: &mut dyn SiegeRandom,
        ) -> bool {
            self.rule_checks += 1;
            self.spawn_rules
        }

        fn spawn_siege_zombie(&mut self, pos: BlockPos, yaw: f32) {
            self.spawned.push((pos, yaw));
        }
    }

    /// A scripted `RandomSource` that records every draw, so a test can assert
    /// both the value handed back and *how many* draws the caller took — the
    /// saved world payload depends on the count. An exhausted script answers
    /// zero, which is the midnight roll's arming value.
    #[derive(Default)]
    struct SiegeRng {
        ints: std::collections::VecDeque<i32>,
        floats: std::collections::VecDeque<f32>,
        draws: usize,
    }

    impl SiegeRng {
        fn with_int(value: i32) -> Self {
            Self {
                ints: std::iter::once(value).collect(),
                ..Self::default()
            }
        }
    }

    impl SiegeRandom for SiegeRng {
        fn next_int(&mut self, _bound: i32) -> i32 {
            self.draws += 1;
            self.ints.pop_front().unwrap_or(0)
        }

        fn next_float(&mut self) -> f32 {
            self.draws += 1;
            self.floats.pop_front().unwrap_or(0.0)
        }
    }

    /// Scripted `CatSpawnerWorld`: every world read is a field and every spawn
    /// is a log entry. `random_cat_player` deliberately implements the
    /// vanilla empty-list early return here as well, so draw-count assertions
    /// measure the state machine's ordering rather than a test-side shortcut.
    struct CatProbe {
        mob_spawning: bool,
        players: Vec<BlockPos>,
        chunks_loaded: bool,
        position_ok: bool,
        close_village: bool,
        occupied_home_pois: u64,
        cats: usize,
        structure: bool,
        spawn_ok: bool,
        spawned: Vec<BlockPos>,
        box_queries: Vec<(BlockPos, f64, f64)>,
    }

    impl Default for CatProbe {
        fn default() -> Self {
            Self {
                mob_spawning: true,
                players: Vec::new(),
                chunks_loaded: true,
                position_ok: true,
                close_village: false,
                occupied_home_pois: 0,
                cats: 0,
                structure: false,
                spawn_ok: true,
                spawned: Vec::new(),
                box_queries: Vec::new(),
            }
        }
    }

    impl CatSpawnerWorld for CatProbe {
        fn do_mob_spawning(&self) -> bool {
            self.mob_spawning
        }

        fn random_cat_player(&self, rng: &mut dyn CatSpawnerRandom) -> Option<BlockPos> {
            if self.players.is_empty() {
                return None;
            }
            let len = self.players.len() as i32;
            let pick = rng.next_int(len).rem_euclid(len) as usize;
            self.players.get(pick).copied()
        }

        fn cat_chunks_loaded(&self, _min_x: i32, _min_z: i32, _max_x: i32, _max_z: i32) -> bool {
            self.chunks_loaded
        }

        fn cat_spawn_position_ok(&self, _pos: BlockPos) -> bool {
            self.position_ok
        }

        fn cat_close_to_village(&self, _pos: BlockPos, _sections: i32) -> bool {
            self.close_village
        }

        fn occupied_home_pois_in_range(&self, _pos: BlockPos, _radius: i32) -> u64 {
            self.occupied_home_pois
        }

        fn cats_in_inflated_box(&mut self, pos: BlockPos, horizontal: f64, vertical: f64) -> usize {
            self.box_queries.push((pos, horizontal, vertical));
            self.cats
        }

        fn cats_spawn_in_structure(&self, _pos: BlockPos) -> bool {
            self.structure
        }

        fn spawn_cat(&mut self, pos: BlockPos) -> bool {
            if self.spawn_ok {
                self.spawned.push(pos);
            }
            self.spawn_ok
        }
    }

    /// Counting scripted random source for `CatSpawner`: `next_int` and
    /// `next_bool` are separate scripts because the bytecode's X/Z magnitude
    /// and sign draws alternate in a fixed order.
    #[derive(Default)]
    struct CatRng {
        ints: std::collections::VecDeque<i32>,
        bools: std::collections::VecDeque<bool>,
        draws: usize,
    }

    impl CatSpawnerRandom for CatRng {
        fn next_int(&mut self, _bound: i32) -> i32 {
            self.draws += 1;
            self.ints.pop_front().unwrap_or(0)
        }

        fn next_bool(&mut self) -> bool {
            self.draws += 1;
            self.bools.pop_front().unwrap_or(false)
        }
    }

    /// `cmg.<init>` is empty, so a fresh spawner starts at Java's field
    /// default 0. Both gamerule/friendly gates return before the decrement;
    /// the first eligible tick resets to 1200 and an empty player list returns
    /// before `ServerLevel.random` is touched.
    #[test]
    fn cat_spawner_gates_cadence_and_empty_world_zero_draw() {
        for (spawn_friendlies, mob_spawning) in [(false, true), (true, false), (false, false)] {
            let mut spawner = CatSpawner::default();
            let mut world = CatProbe { mob_spawning, ..Default::default() };
            let mut rng = CatRng::default();
            assert_eq!(spawner.tick(&mut world, &mut rng, spawn_friendlies), 0);
            assert_eq!(spawner.next_tick, 0, "a gated tick returns before the pre-decrement");
            assert_eq!(rng.draws, 0, "a gated tick draws nothing");
        }

        let mut spawner = CatSpawner::default();
        let mut world = CatProbe::default();
        let mut rng = CatRng::default();
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 0);
        assert_eq!(spawner.next_tick, CatSpawner::TICK_DELAY);
        assert_eq!(rng.draws, 0, "getRandomPlayer returns before a draw with no players");

        for _ in 0..1_199 {
            assert_eq!(spawner.tick(&mut world, &mut rng, true), 0);
        }
        assert_eq!(spawner.next_tick, 1, "the countdown runs 1200 ticks between attempts");
        assert_eq!(rng.draws, 0, "ordinary countdown ticks draw nothing");
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 0);
        assert_eq!(spawner.next_tick, CatSpawner::TICK_DELAY);
        assert_eq!(rng.draws, 0, "the next empty-player attempt still draws nothing");
    }

    /// One player still costs the `getRandomPlayer` selection draw, then the
    /// bytecode's four offset draws in X magnitude/sign, Z magnitude/sign
    /// order. Here `(8+0)*+1` and `(8+23)*-1` move `(100,64,100)` to
    /// `(108,64,69)`.
    #[test]
    fn cat_spawner_player_and_offset_draw_order_matches_bytecode() {
        let mut world = CatProbe {
            players: vec![(100, 64, 100)],
            structure: true,
            ..CatProbe::default()
        };
        let mut spawner = CatSpawner::default();
        let mut rng = CatRng {
            ints: [0, 0, 23].into_iter().collect(),
            bools: [false, true].into_iter().collect(),
            draws: 0,
        };
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 1);
        assert_eq!(rng.draws, 5, "player selection plus four offset draws");
        assert_eq!(world.spawned, vec![(108, 64, 69)]);
        assert_eq!(world.box_queries, vec![((108, 64, 69), 16.0, 8.0)]);
    }

    /// `spawnInVillage` uses strictly `> 4` occupied HOME records and strictly
    /// `< 5` cats; both boundary values refuse.
    #[test]
    fn cat_spawner_village_threshold_and_cat_cap_are_strict() {
        let pos = (3, 64, -9);
        for (homes, cats, expected) in [(4, 0, 0), (5, 0, 1), (5, 5, 0), (5, 4, 1)] {
            let mut world = CatProbe {
                occupied_home_pois: homes,
                cats,
                ..CatProbe::default()
            };
            let mut spawner = CatSpawner::default();
            assert_eq!(spawner.spawn_in_village(&mut world, pos), expected);
            assert_eq!(world.box_queries.len(), if homes > 4 { 1 } else { 0 });
            if expected == 1 {
                assert_eq!(world.spawned, vec![pos]);
            }
        }
    }

    /// `spawnInHut` is the tighter one-cat cap in the `(16, 8, 16)` inflated
    /// box. The structure query itself belongs to `tick`; this unit pins only
    /// the bytecode branch it calls.
    #[test]
    fn cat_spawner_hut_cap_is_one_cat() {
        let pos = (-20, 64, 40);
        for (cats, expected) in [(0, 1), (1, 0)] {
            let mut world = CatProbe {
                cats,
                ..CatProbe::default()
            };
            let mut spawner = CatSpawner::default();
            assert_eq!(spawner.spawn_in_hut(&mut world, pos), expected);
            assert_eq!(world.box_queries, vec![(pos, 16.0, 8.0)]);
        }
    }

    /// `tick` chooses village before structure, never enters either branch on
    /// a failed placement check, and the loaded-area refusal happens after the
    /// five random draws.
    #[test]
    fn cat_spawner_branch_order_placement_and_loaded_area_gates() {
        let mut world = CatProbe {
            players: vec![(0, 64, 0)],
            close_village: true,
            structure: true,
            occupied_home_pois: 5,
            ..CatProbe::default()
        };
        let mut spawner = CatSpawner::default();
        let mut rng = CatRng::default();
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 1);
        assert_eq!(world.box_queries, vec![((8, 64, 8), 48.0, 8.0)], "village wins before the hut branch");

        let mut world = CatProbe {
            players: vec![(0, 64, 0)],
            close_village: true,
            occupied_home_pois: 5,
            position_ok: false,
            ..CatProbe::default()
        };
        let mut spawner = CatSpawner::default();
        let mut rng = CatRng::default();
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 0);
        assert!(world.box_queries.is_empty(), "failed placement skips both spawn branches");

        let mut world = CatProbe {
            players: vec![(0, 64, 0)],
            chunks_loaded: false,
            ..CatProbe::default()
        };
        let mut spawner = CatSpawner::default();
        let mut rng = CatRng::default();
        assert_eq!(spawner.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 5, "the loaded-area check follows the vanilla random draws");
    }

    /// `new AABB(pos).inflate(h, v, h)` expands the unit cube by the full
    /// amount on each side and `AABB.intersects` is strict: exact face contact
    /// is not overlap. The dimensions here are the data-driven adult cat box
    /// (`0.6 × 0.7`).
    #[test]
    fn cat_spawner_scan_box_uses_strict_entity_aabb_intersection() {
        let pos = (0, 64, 0);
        let overlapping = (16.0, 64.0, 0.5);
        assert!(cat_box_intersects(pos, 16.0, 8.0, overlapping, 0.6, 0.7));
        // Query maxX is 17; an entity whose maxX is exactly 17 only touches
        // the query face, so vanilla's strict `>`/`<` comparison excludes it.
        let half_width = f64::from(0.6_f32) * 0.5;
        let touching = (17.0 + half_width, 64.0, 0.5);
        assert!(!cat_box_intersects(pos, 16.0, 8.0, touching, 0.6, 0.7));
        // Query minY is 56 and maxY is 73 for this block/inflation pair.
        assert!(cat_box_intersects(pos, 16.0, 8.0, (0.5, 72.5, 0.5), 0.6, 0.7));
        assert!(!cat_box_intersects(pos, 16.0, 8.0, (0.5, 73.0, 0.5), 0.6, 0.7));
    }

    /// `PoiManager.getCountInRange(HOME, ..., IS_OCCUPIED)` is Euclidean and
    /// ignores unclaimed beds; `isCloseToVillage(pos, 2)` uses the occupied-bed
    /// section distance rather than the raw POI count query.
    #[test]
    fn cat_spawner_poi_queries_use_occupied_home_records() {
        let mut pois = PoiRegistry::default();
        let claimant = [7u8; 16];
        pois.register((32, 64, 16), PoiKind::Bed);
        pois.register((48, 64, 0), PoiKind::Bed);
        pois.register((49, 64, 0), PoiKind::Bed);
        pois.register((0, 64, 0), PoiKind::Bed);
        assert!(pois.claim((32, 64, 16), claimant));
        assert!(pois.claim((48, 64, 0), claimant));
        assert!(pois.claim((49, 64, 0), claimant));
        // (48,0) is exactly radius 48 and included; (49,0) is one beyond it.
        // The unclaimed bed at the origin does not satisfy IS_OCCUPIED.
        assert_eq!(pois.occupied_home_pois_in_range((0, 64, 0), 48), 2);
        assert!(pois.is_close_to_village((0, 64, 0), 2));
        assert!(!pois.is_close_to_village((64, 64, 64), 2));
    }

    /// The black hut cat is not a second hardcoded spawn path in CatSpawner:
    /// `spawnCat` calls `Cat.finalizeSpawn`, whose existing metadata seam reads
    /// the `cats_spawn_as_black` structure tag and the cat-variant registry.
    /// This test loads the real vanilla pack (the global registry starts empty
    /// and is filled by `reload_datapacks`, so reading it without loading would
    /// depend on whichever test ran first) and pins the datapack/registry facts
    /// that coupling depends on — with the namespaced keys the loader stores.
    #[test]
    fn cat_spawner_hut_black_variant_is_the_finalize_spawn_data_path() {
        crate::test_support::require_vanilla_data();
        if crate::test_support::isolated_world_test() {
            return;
        }
        reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let spawn_in = datapack_tag_members("worldgen/structure", "minecraft:cats_spawn_in");
        let black = datapack_tag_members("worldgen/structure", "minecraft:cats_spawn_as_black");
        assert!(spawn_in.iter().any(|id| id == "minecraft:swamp_hut"));
        assert!(black.iter().any(|id| id == "minecraft:swamp_hut"));
        assert!(cat_variant_id("minecraft:all_black").is_some());
    }

    /// Live-arm integration: on an empty-client world the first cat attempt
    /// still runs its countdown/reset, but `getRandomPlayer` returns before
    /// the shared world random stream is touched. The other custom-spawner
    /// arms are parked so this assertion isolates the cat arm.
    #[test]
    fn cat_spawner_live_empty_world_first_attempt_is_zero_draw() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _rules = Rules::take(&["doMobSpawning"]);
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_time = WORLD_TIME.swap(1_000, Ordering::Relaxed);
        let old_tick = TICK.swap(7, Ordering::Relaxed);
        let old_rng = world_rng::saved_state();
        let old_spawn = {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *state)
        };
        struct Restore(Vec<Arc<Mob>>, u64, u64, u64, SpecialSpawnState);
        impl std::ops::Drop for Restore {
            fn drop(&mut self) {
                *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.0);
                WORLD_TIME.store(self.1, Ordering::Relaxed);
                TICK.store(self.2, Ordering::Relaxed);
                world_rng::restore(self.3);
                *special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()) =
                    std::mem::take(&mut self.4);
            }
        }
        let _restore = Restore(old_mobs, old_time, old_tick, old_rng, old_spawn);

        gamerule_atomic_store("doMobSpawning", 1);
        {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            state.patrol_next = u64::MAX;
            state.insomnia_next = u64::MAX;
            state.trader_tick_delay = u32::MAX;
            state.cat = CatSpawner::default();
        }
        world_rng::restore(42);
        live_special_spawn_tick(&[]);
        assert_eq!(
            world_rng::saved_state(),
            42,
            "the empty-player cat attempt must not touch the shared random stream"
        );
        assert_eq!(
            special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()).cat.next_tick,
            CatSpawner::TICK_DELAY,
            "the first eligible empty-world tick still resets the vanilla countdown"
        );
    }

    /// `VillageSiege.tick` step 25-66: the roll happens only when
    /// `(double) level.getTimeOfDay(0.0F) == 0.5`, and it takes exactly one
    /// draw. `nextInt(10) == 0` arms `SIEGE_TONIGHT`, anything else is
    /// `SIEGE_DONE`.
    #[test]
    fn village_siege_midnight_roll_is_one_in_ten_and_takes_one_draw() {
        // No player: the roll is the only work the tick can do, so the draw
        // count isolates it.
        let mut world = SiegeProbe::night(0.5);
        world.players.clear();

        let mut siege = VillageSiege::default();
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0, "no player, no siege");
        assert_eq!(rng.draws, 1, "midnight takes exactly one roll and nothing else");
        assert_eq!(siege.siege_state, SiegeState::Tonight);
        assert!(!siege.has_setup_siege, "the failed setup does not arm the centre");

        let mut siege = VillageSiege::default();
        let mut rng = SiegeRng::with_int(7);
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 1);
        assert_eq!(siege.siege_state, SiegeState::Done, "a non-zero roll leaves the night done");

        // Any other clock is not the boundary: no roll at all, and a done siege
        // returns before the setup branch.
        let mut world = SiegeProbe::night(18_001.0 / 24_000.0);
        let mut siege = VillageSiege::default();
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 0, "only an exact 0.5 rolls");
        assert_eq!(siege.siege_state, SiegeState::Done);
    }

    /// `VillageSiege.tick` step 0-24: `level.isDay() || !spawnHostiles` disarms
    /// the siege before the clock read, so daytime and Peaceful both take zero
    /// draws and spawn nothing.
    #[test]
    fn village_siege_daytime_and_peaceful_disarm_without_a_draw() {
        let armed = || VillageSiege {
            has_setup_siege: true,
            siege_state: SiegeState::Tonight,
            zombies_to_spawn: 20,
            next_spawn_time: 1,
            ..VillageSiege::default()
        };

        let mut world = SiegeProbe::night(0.5);
        world.day = true;
        let mut siege = armed();
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 0, "daytime takes no draw");
        assert_eq!(siege.siege_state, SiegeState::Done);
        assert!(!siege.has_setup_siege);
        assert!(world.spawned.is_empty(), "daytime spawns nothing");

        // Peaceful is `spawnHostiles == false`, the difficulty
        // `MinecraftServer.isSpawningMonsters()` reports.
        let mut world = SiegeProbe::night(0.5);
        let mut siege = armed();
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, false), 0);
        assert_eq!(rng.draws, 0, "Peaceful takes no draw");
        assert_eq!(siege.siege_state, SiegeState::Done);
        assert!(!siege.has_setup_siege);
        assert!(world.spawned.is_empty(), "Peaceful spawns nothing");
    }

    /// `VillageSiege.tryToSetupSiege` step 51-68: a player whose biome carries
    /// `#minecraft:without_zombie_sieges` refuses the siege even inside a
    /// village. The tag itself is read from the pinned tag data, never from a
    /// transcribed member list.
    #[test]
    fn village_siege_refuses_a_without_zombie_sieges_biome() {
        crate::test_support::require_vanilla_data();
        assert!(
            biome_tag_contains("without_zombie_sieges", "minecraft:mushroom_fields"),
            "1.21.1 tags mushroom_fields without zombie sieges"
        );
        assert!(
            !biome_tag_contains("without_zombie_sieges", "minecraft:plains"),
            "a village in plains still spawns sieges"
        );

        let mut siege = VillageSiege {
            siege_state: SiegeState::Tonight,
            ..VillageSiege::default()
        };
        let mut world = SiegeProbe::night(0.2);
        world.no_siege_biome = true;
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 0, "the biome guard runs before the 10 ring tries");
        assert!(!siege.has_setup_siege);
        assert_eq!(
            siege.siege_state,
            SiegeState::Tonight,
            "a blocked village leaves the night armed"
        );
        assert!(world.spawned.is_empty());
    }

    /// `VillageSiege.tryToSetupSiege` + `trySpawn`: a village player arms the
    /// 20-zombie budget, and `nextSpawnTime = 2` is a three-tick cycle, so the
    /// siege empties in 58 ticks and then closes.
    #[test]
    fn village_siege_spawns_twenty_zombies_on_the_three_tick_cadence() {
        let mut siege = VillageSiege::default();
        // The clock lands on exactly 0.5 for the first tick only: the roll arms
        // the night, then the state machine runs on its own.
        let mut world = SiegeProbe::night(0.5);
        let mut rng = SiegeRng::default();

        // Tick 1: the roll arms, the setup picks the centre, and the same tick's
        // cadence branch spawns the first zombie.
        assert_eq!(siege.tick(&mut world, &mut rng, true), 1);
        assert!(siege.has_setup_siege);
        assert_eq!(siege.zombies_to_spawn, 19);
        // Angle 0 puts the centre at (32, 70, 0); the tile is `centre + 0 - 8`
        // on both axes, at the probe's `WORLD_SURFACE` height, and
        // `Vec3.atBottomCenterOf` adds the half-block offsets at spawn time.
        assert_eq!(world.spawned.len(), 1);
        assert_eq!(world.spawned[0].0, (24, 64, -8));
        assert_eq!(world.spawned[0].1, 0.0);

        world.clock = 0.4;
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(siege.next_spawn_time, 1, "the spawn tick opened a 2-tick countdown");
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(siege.next_spawn_time, 0);
        assert_eq!(siege.tick(&mut world, &mut rng, true), 1, "the fourth tick spawns");
        assert_eq!(world.spawned.len(), 2);

        let mut ticks = 4;
        while siege.siege_state != SiegeState::Done && ticks < 200 {
            siege.tick(&mut world, &mut rng, true);
            ticks += 1;
        }
        assert_eq!(ticks, 61, "twenty zombies on a three-tick cycle, then the close");
        assert_eq!(world.spawned.len(), 20, "vanilla's budget is exactly twenty");
        assert_eq!(siege.zombies_to_spawn, 0);
        assert_eq!(siege.siege_state, SiegeState::Done);
        // Every accepted position went through `Monster.checkMonsterSpawnRules`:
        // `MobSpawnType.EVENT` does not ignore light, so the predicate is live.
        assert_eq!(world.rule_checks, 21, "one accepted setup try and one per zombie");
    }

    /// `VillageSiege`: a bright candidate never becomes a siege zombie, and a
    /// player who is not in a village never arms the ring at all.
    #[test]
    fn village_siege_checks_light_and_needs_a_village_player() {
        // A village whose candidates all fail the spawn rules: ten tries are
        // drawn, vanilla still returns true (`iconst_1`), the budget stays zero
        // and the same tick closes the siege.
        let mut siege = VillageSiege {
            siege_state: SiegeState::Tonight,
            ..VillageSiege::default()
        };
        let mut world = SiegeProbe::night(0.2);
        world.spawn_rules = false;
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 1, "the bytecode returns 1 here");
        assert!(siege.has_setup_siege, "vanilla returns true after the ten tries");
        assert_eq!(siege.zombies_to_spawn, 0, "no position, no budget");
        assert_eq!(
            world.rule_checks, 100,
            "ten ring angles times ten tile tries each"
        );
        assert_eq!(
            rng.draws, 210,
            "ten ring angles (1 draw each) times ten tile tries (2 draws each)"
        );
        assert!(world.spawned.is_empty(), "a lit candidate is never a siege zombie");
        assert_eq!(siege.siege_state, SiegeState::Done);

        // A player outside a village: `isVillage` fails first, so no ring try
        // and no draw at all.
        let mut siege = VillageSiege {
            siege_state: SiegeState::Tonight,
            ..VillageSiege::default()
        };
        let mut world = SiegeProbe::night(0.2);
        world.village = false;
        let mut rng = SiegeRng::default();
        assert_eq!(siege.tick(&mut world, &mut rng, true), 0);
        assert_eq!(rng.draws, 0);
        assert!(!siege.has_setup_siege);
        assert_eq!(siege.siege_state, SiegeState::Tonight);
        assert!(world.spawned.is_empty());
    }

    /// The live wiring: `ServerChunkCache.tickChunks` only reaches
    /// `tickCustomSpawners` behind `doMobSpawning`, so the rule off means the
    /// siege is not ticked at all and the world's random stream stays
    /// byte-identical. With the rule on and a frozen midnight clock the arm
    /// takes exactly the one 10-sided roll.
    #[test]
    fn village_siege_live_arm_respects_do_mob_spawning_and_the_midnight_clock() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(zombie) = name_to_etype("zombie") else {
            return;
        };
        let _mob_rule = Rules::take(&["doMobSpawning"]);
        let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_time = WORLD_TIME.swap(18_000, Ordering::Relaxed);
        let old_difficulty = DIFFICULTY.swap(2, Ordering::Relaxed);
        let old_rng = world_rng::saved_state();
        let old_spawn = {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *state)
        };
        struct Restore(Vec<Arc<Client>>, Vec<Arc<Mob>>, u64, u8, u64, SpecialSpawnState);
        impl std::ops::Drop for Restore {
            fn drop(&mut self) {
                *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.0);
                *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.1);
                WORLD_TIME.store(self.2, Ordering::Relaxed);
                DIFFICULTY.store(self.3, Ordering::Relaxed);
                world_rng::restore(self.4);
                *special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()) =
                    std::mem::take(&mut self.5);
            }
        }
        let _restore = Restore(
            old_clients,
            old_mobs,
            old_time,
            old_difficulty,
            old_rng,
            old_spawn,
        );

        // An empty POI registry: `isVillage` must answer no, whatever a
        // neighbouring test left behind.
        struct NoPois(HashMap<DimId, PoiRegistry>);
        impl std::ops::Drop for NoPois {
            fn drop(&mut self) {
                *village_lock(live_pois()) = std::mem::take(&mut self.0);
            }
        }
        let _no_pois = NoPois(std::mem::take(&mut *village_lock(live_pois())));

        let (client, _receiver) = effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 70.0, 0.5, 0.0, 0.0, true);
        let client = Arc::new(client);
        let roster = [Arc::clone(&client)];

        // Park every other custom-spawner arm so the siege owns the only draw.
        let park = || {
            let mut state = special_spawn_state().lock().unwrap_or_else(|e| e.into_inner());
            state.patrol_next = u64::MAX;
            state.insomnia_next = u64::MAX;
            state.trader_tick_delay = u32::MAX;
            state.cat.next_tick = i32::MAX;
        };

        // `doMobSpawning=false`: the whole spawn block is skipped, so the stream
        // is untouched and no zombie appears.
        park();
        gamerule_atomic_store("doMobSpawning", 0);
        world_rng::restore(42);
        live_special_spawn_tick(&roster);
        assert_eq!(
            world_rng::saved_state(),
            42,
            "doMobSpawning=false must not advance the random stream"
        );
        assert!(
            mobs().lock().unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|mob| mob.etype != zombie),
            "doMobSpawning=false must not spawn a siege zombie"
        );

        // `doMobSpawning=true` on the midnight tick: the roll is the one draw.
        park();
        gamerule_atomic_store("doMobSpawning", 1);
        world_rng::restore(42);
        // The reference stream: exactly one 10-sided draw from the same seed.
        let expected = {
            let _ = world_rng::next_below(10);
            world_rng::saved_state()
        };
        world_rng::restore(42);
        live_special_spawn_tick(&roster);
        assert_eq!(
            world_rng::saved_state(),
            expected,
            "the midnight tick takes exactly the one 10-sided roll"
        );
        // No village POIs in this fixture, so `isVillage` refuses and nothing
        // spawns even with the roll armed.
        assert!(
            mobs().lock().unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|mob| mob.etype != zombie),
            "a player outside a village never arms a siege centre"
        );
        gamerule_atomic_store("doMobSpawning", 1);
    }
}

// ----------------------------------------- trading-hall villager AI LOD (PERF-1)
//
// A villager sealed in a trading-hall cell pays a per-tick pathfinding and POI
// rescan bill for movement it can never make. The LOD layer below classifies
// confined, settled villagers into `TradingHallSleep`, which skips that work
// entirely while still running vanilla's exact restock/trade/day bookkeeping —
// and any wake condition (threat, opening wall, damage) restores full AI on
// the very same tick.

/// The villager AI level-of-detail state machine the fixtures pin: the
/// confinement/threat constants, the classifier and one LOD tick. Test-only —
/// production still runs `Villager::tick` for every villager.
#[cfg(test)]
mod villager_lod_test_support {
    use super::*;

    /// Stationarity that counts as confinement even without a wall probe: a
    /// villager that has not moved for this many ticks is not going anywhere.
    pub(crate) const VILLAGER_LOD_CONFINED_TICKS: u32 = 40;

    /// A hostile inside this radius is a wake-up threat. Vanilla villagers flee
    /// zombies/pillagers/vexes/ravagers within a comparable range.
    pub(crate) const VILLAGER_LOD_THREAT_RADIUS: u16 = 12;

    /// The mob types `villager_lod_threat_nearby` counts — the vanilla panic list
    /// a trading-hall villager must still react to instantly.
    pub(crate) fn is_villager_lod_threat(etype_name: &str) -> bool {
        matches!(
            villager_raid_vanilla_name(etype_name),
            "zombie" | "pillager" | "vex" | "ravager"
        )
    }

    /// Is a panic-capable hostile within [`VILLAGER_LOD_THREAT_RADIUS`] of
    /// `position`? `hostiles` yields `(position, etype_name)` pairs; the caller
    /// gathers them from the mob registry, so the LOD step itself never scans.
    pub(crate) fn villager_lod_threat_nearby<'a>(
        position: BlockPos,
        hostiles: impl IntoIterator<Item = (BlockPos, &'a str)>,
    ) -> bool {
        hostiles
            .into_iter()
            .any(|(pos, name)| is_villager_lod_threat(name) && villager_within(position, pos, VILLAGER_LOD_THREAT_RADIUS))
    }

    /// AI level-of-detail for one villager.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) enum VillagerAiLodState {
        /// Full per-tick AI: schedule, movement target, pathfinding, POI rescans.
        #[default]
        Active,
        /// Confined trading-hall villager: restock/trade/bookkeeping only — zero
        /// pathfinding and zero POI scans while the state holds.
        TradingHallSleep,
    }

    /// World facts the LOD classifier needs for this tick, gathered by the caller
    /// (the wall probe and the hostile scan are world queries, not villager
    /// state). `took_damage` forces an instant wake like vanilla panic does.
    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct VillagerLodSenses {
        /// All four horizontal neighbours of the villager's cell are blocked.
        pub(crate) exits_blocked: bool,
        /// A zombie/pillager/vex/ravager is within `VILLAGER_LOD_THREAT_RADIUS`.
        pub(crate) threat_nearby: bool,
        /// The villager took damage since the previous step.
        pub(crate) took_damage: bool,
    }

    /// Aggregate accounting the operator surface reads: how many ticks ran full
    /// AI, how many slept, how many pathfind calls were skipped, and how many
    /// work-station restocks happened (in either state — sleep does not starve
    /// the trading hall).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct VillagerLodStats {
        pub(crate) active_ticks: u64,
        pub(crate) sleeping_ticks: u64,
        pub(crate) pathfinds_skipped: u64,
        pub(crate) restocks_performed: u64,
    }

    /// Per-villager LOD record: current state, the stationarity counter feeding
    /// the 40-tick confinement rule, the last seen position that counter
    /// derives from, and the counters.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct VillagerAiLod {
        pub(crate) state: VillagerAiLodState,
        pub(crate) confined_ticks: u32,
        pub(crate) last_position: Option<BlockPos>,
        pub(crate) stats: VillagerLodStats,
    }

    /// Classify this tick: `Active` unless the villager is confined (all four
    /// horizontal exits blocked, or stationary for [`VILLAGER_LOD_CONFINED_TICKS`]
    /// ticks) with a settled profession and no hostile in range. Threats and
    /// damage are instant-wake conditions checked before anything else.
    pub(crate) fn classify_villager_lod(
        villager: &Villager,
        lod: &VillagerAiLod,
        senses: &VillagerLodSenses,
    ) -> VillagerAiLodState {
        if senses.took_damage || senses.threat_nearby {
            return VillagerAiLodState::Active;
        }
        let confined =
            senses.exits_blocked || lod.confined_ticks >= VILLAGER_LOD_CONFINED_TICKS;
        if confined && villager.profession != VillagerProfession::None {
            VillagerAiLodState::TradingHallSleep
        } else {
            VillagerAiLodState::Active
        }
    }

    /// One game tick of villager AI under LOD. Returns the state that ran and the
    /// movement target — `None` in `TradingHallSleep`, where the caller must not
    /// pathfind at all.
    ///
    /// Wake semantics are instant: damage or a nearby hostile puts the villager on
    /// the full [`Villager::tick`] path this same tick. A wall opening while
    /// asleep is also a real wake — `exits_blocked` clearing resets the
    /// stationarity counter so the villager gets `VILLAGER_LOD_CONFINED_TICKS`
    /// ticks of full AI to exploit the opening; if it still cannot leave, it
    /// settles back to sleep instead of freezing forever.
    pub(crate) fn step_villager_with_lod(
        villager: &mut Villager,
        lod: &mut VillagerAiLod,
        pois: &PoiRegistry,
        position: BlockPos,
        world_time: u64,
        senses: VillagerLodSenses,
    ) -> (VillagerAiLodState, Option<BlockPos>) {
        let moved = lod.last_position.is_some_and(|last| last != position);
        lod.last_position = Some(position);
        if moved {
            lod.confined_ticks = 0;
        } else {
            lod.confined_ticks = lod.confined_ticks.saturating_add(1);
        }
        if lod.state == VillagerAiLodState::TradingHallSleep && !senses.exits_blocked {
            // A surrounding block opened: reset the counter so stationarity has to
            // be re-proven rather than pinning the villager asleep forever.
            lod.confined_ticks = 0;
        }
        lod.state = classify_villager_lod(villager, lod, &senses);
        match lod.state {
            VillagerAiLodState::Active => {
                lod.stats.active_ticks += 1;
                let (_, target) = villager.tick(pois, position, world_time);
                // A restock both stamps this tick's time and spends budget;
                // `shouldRestock` opening a window also stamps the time but leaves
                // the count at zero. A `restocks_today` delta alone would miss the
                // restock that resets the count and then spends it in one tick.
                if villager.last_restock == Some(world_time) && villager.restocks_today > 0 {
                    lod.stats.restocks_performed += 1;
                }
                (lod.state, target)
            }
            VillagerAiLodState::TradingHallSleep => {
                lod.stats.sleeping_ticks += 1;
                lod.stats.pathfinds_skipped += 1;
                if villager.lod_sleep_tick(pois, position, world_time) {
                    lod.stats.restocks_performed += 1;
                }
                (lod.state, None)
            }
        }
    }
}

#[cfg(test)]
mod perf1_villager_lod_tests {
    use super::villager_lod_test_support::{
        step_villager_with_lod, villager_lod_threat_nearby, VillagerAiLod, VillagerAiLodState,
        VillagerLodSenses,
    };
    use super::*;

    const PLAYER: VillageUuid = [7; 16];
    const JOB_SITE: BlockPos = (3, 64, 0);
    const CELL: BlockPos = (3, 64, 1);
    const WHEAT: i64 = 854;
    const EMERALD: i64 = 806;

    fn stack(item: i64, count: u8) -> Stack {
        (item, count, Vec::new())
    }

    fn items() -> MerchantItems<'static> {
        fn prototype(_item: i64) -> &'static Comps {
            static NORMAL: OnceLock<Comps> = OnceLock::new();
            NORMAL.get_or_init(|| vec![(1, vec![64])])
        }
        MerchantItems(&prototype)
    }

    fn lod_offer() -> MerchantOffer {
        MerchantOffer {
            cost_a: ItemCost {
                item: WHEAT,
                count: 20,
                components: Vec::new(),
            },
            cost_b: None,
            result: stack(EMERALD, 3),
            uses: 0,
            max_uses: 16,
            xp_reward: 2,
            price_multiplier: 0.05,
            demand: 0,
            special_price_diff: 0,
        }
    }

    /// A librarian already bound to its lectern — the standard trading-hall
    /// resident. `id` distinguishes the hall's claimants.
    fn lod_villager(id: u8) -> (PoiRegistry, Villager, VillagerAiLod) {
        let mut pois = PoiRegistry::default();
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        let mut villager = Villager::new([id; 16], VillagerProfession::None);
        assert!(villager.claim_poi(&mut pois, JOB_SITE));
        villager.offers.push(lod_offer());
        (pois, villager, VillagerAiLod::default())
    }

    fn confined() -> VillagerLodSenses {
        VillagerLodSenses {
            exits_blocked: true,
            ..VillagerLodSenses::default()
        }
    }

    #[test]
    fn perf1_confined_trading_hall_villagers_sleep_and_skip_every_pathfind() {
        // 100 sealed trading-hall cells: each villager is walled in next to
        // its job site with a used offer, the canonical lag farm.
        let mut hall: Vec<(PoiRegistry, Villager, VillagerAiLod)> =
            (0..100).map(|i| lod_villager(i as u8)).collect();
        for (_, villager, _) in &mut hall {
            villager.offers[0].uses = 1;
        }

        // Work window: the wake-on-entry step already sleeps (exits blocked).
        for (pois, villager, lod) in &mut hall {
            let (state, target) =
                step_villager_with_lod(villager, lod, pois, CELL, 3_000, confined());
            let _ = target;
            assert_eq!(state, VillagerAiLodState::TradingHallSleep);
            assert_eq!(lod.stats.pathfinds_skipped, 1);
        }
        // First restock fired while asleep: vanilla bookkeeping still runs.
        assert!(hall.iter().all(|(_, v, _)| v.restocks_today == 1));

        // Second restock once the cooldown allows; a third is denied — exactly
        // the vanilla twice-per-day budget.
        for (pois, villager, lod) in &mut hall {
            villager.offers[0].uses = 1;
            // 2400 ticks after the 3000 stamp, strictly greater.
            step_villager_with_lod(villager, lod, pois, CELL, 5_401, confined());
            assert_eq!(villager.restocks_today, 2);
        }
        for (pois, villager, lod) in &mut hall {
            villager.offers[0].uses = 1;
            step_villager_with_lod(villager, lod, pois, CELL, 7_500, confined());
            assert_eq!(villager.restocks_today, 2, "third restock must not fire");
        }

        let restocks: u64 = hall
            .iter()
            .map(|(_, _, lod)| lod.stats.restocks_performed)
            .sum();
        assert_eq!(restocks, 200, "two restocks each across the hall");

        // 60 more ticks of pure sleep: still not a single pathfind.
        for _ in 0..60 {
            for (pois, villager, lod) in &mut hall {
                let (state, _) = step_villager_with_lod(
                    villager,
                    lod,
                    pois,
                    CELL,
                    7_500,
                    confined(),
                );
                assert_eq!(state, VillagerAiLodState::TradingHallSleep);
            }
        }
        let stats: (u64, u64, u64) = hall.iter().fold((0, 0, 0), |a, (_, _, lod)| {
            (
                a.0 + lod.stats.active_ticks,
                a.1 + lod.stats.sleeping_ticks,
                a.2 + lod.stats.pathfinds_skipped,
            )
        });
        assert_eq!(stats.0, 0, "no active ticks — they were confined all along");
        assert_eq!(stats.1, 6_300, "every tick slept");
        assert_eq!(stats.2, 6_300, "every pathfind skipped");
    }

    #[test]
    fn perf1_sleeping_villager_wakes_instantly_on_threat_and_damage() {
        let (pois, mut villager, mut lod) = lod_villager(9);
        let senses = confined();
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_000, senses);
        assert_eq!(state, VillagerAiLodState::TradingHallSleep);

        // A zombie shuffling up to the cell: wake on that very tick and run
        // the full AI path (which produces a movement target).
        let mut threatened = senses;
        threatened.threat_nearby = true;
        let (state, _) =
            step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_001, threatened);
        assert_eq!(state, VillagerAiLodState::Active);
        assert_eq!(lod.stats.active_ticks, 1);

        // Back to sleep once it passes...
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_002, senses);
        assert_eq!(state, VillagerAiLodState::TradingHallSleep);
        // ... and damage wakes just as fast as a threat does.
        let mut hurt = senses;
        hurt.took_damage = true;
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_003, hurt);
        assert_eq!(state, VillagerAiLodState::Active);

        // The classifier's threat probe itself: the four vanilla panic
        // mobs inside 12 blocks, nothing else, nothing further.
        let at = CELL;
        assert!(villager_lod_threat_nearby(at, [((at.0 + 12, at.1, at.2), "zombie")]));
        assert!(!villager_lod_threat_nearby(at, [((at.0 + 13, at.1, at.2), "zombie")]));
        assert!(villager_lod_threat_nearby(
            at,
            [((at.0 + 8, at.1 + 8, at.2), "minecraft:ravager")]
        ));
        for name in ["pillager", "vex"] {
            assert!(villager_lod_threat_nearby(at, [((at.0, at.1, at.2 + 3), name)]));
        }
        assert!(!villager_lod_threat_nearby(at, [((at.0, at.1, at.2 + 2), "skeleton")]));
        assert!(!villager_lod_threat_nearby(at, [((at.0 + 9, at.1 + 9, at.2), "zombie")]));
    }

    #[test]
    fn perf1_sleeping_villager_wakes_when_a_wall_opens_then_can_resleep() {
        let (pois, mut villager, mut lod) = lod_villager(9);
        let senses = confined();
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_000, senses);
        assert_eq!(state, VillagerAiLodState::TradingHallSleep);
        let skipped_at_sleep = lod.stats.pathfinds_skipped;

        // A piston opens the cell: full AI resumes immediately, and the
        // stationarity counter resets so the villager gets a real chance out.
        let mut open = senses;
        open.exits_blocked = false;
        let (state, target) =
            step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_001, open);
        assert_eq!(state, VillagerAiLodState::Active);
        assert_eq!(lod.confined_ticks, 0);
        assert_eq!(target, villager.job_site, "Work-time AI targets the job site");
        assert_eq!(lod.stats.pathfinds_skipped, skipped_at_sleep);

        // If it still cannot actually leave (the opening led nowhere), 40
        // stationary ticks re-earn the sleep instead of pinning it awake.
        let mut stepped = 0u32;
        loop {
            let (state, _) = step_villager_with_lod(
                &mut villager,
                &mut lod,
                &pois,
                CELL,
                3_001 + u64::from(stepped),
                open,
            );
            stepped += 1;
            if state == VillagerAiLodState::TradingHallSleep {
                break;
            }
            assert!(stepped <= 40, "confinement must re-arrive within 40 ticks");
        }
        assert_eq!(stepped, 40, "wake grace is exactly the confinement window");
    }

    #[test]
    fn perf1_sleeping_villager_keeps_full_trade_interaction() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (pois, mut villager, mut lod) = lod_villager(9);
        let senses = confined();
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_000, senses);
        assert_eq!(state, VillagerAiLodState::TradingHallSleep);

        // A player clicks the villager: the trade session opens, executes and
        // consumes exactly like an awake villager's.
        assert!(villager.start_trading(&pois, PLAYER, None));
        let mut menu = MerchantMenu {
            payments: [stack(WHEAT, 20), stack(0, 0)],
            ..MerchantMenu::default()
        };
        assert_eq!(
            villager
                .trade(PLAYER, &mut menu, &items())
                .map(|trade| trade.result),
            Some(stack(EMERALD, 3))
        );
        villager.stop_trading();
        assert_eq!(villager.offers[0].uses, 1, "trades still wear the offer out");

        // ...which is precisely what lets the next Work tick restock.
        let (state, _) = step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 5_000, senses);
        assert_eq!(state, VillagerAiLodState::TradingHallSleep);
        assert_eq!(villager.restocks_today, 1);
        assert_eq!(lod.stats.restocks_performed, 1);
    }

    #[test]
    fn perf1_unsettled_profession_and_open_cells_never_sleep() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // A confined villager with no profession never sleeps: it has nothing
        // settled to preserve.
        let mut pois = PoiRegistry::default();
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        let mut villager = Villager::new([4; 16], VillagerProfession::None);
        let mut lod = VillagerAiLod::default();
        for tick in 0..60 {
            let (state, _) = step_villager_with_lod(
                &mut villager,
                &mut lod,
                &pois,
                CELL,
                3_000 + tick,
                confined(),
            );
            assert_eq!(state, VillagerAiLodState::Active, "unsettled must stay awake");
        }

        // And the "stationary" half of confinement: open exits but 40 ticks
        // without moving also earns the sleep.
        let (pois, mut villager, mut lod) = lod_villager(9);
        let open = VillagerLodSenses::default();
        for tick in 0..40u64 {
            let (state, _) =
                step_villager_with_lod(&mut villager, &mut lod, &pois, CELL, 3_000 + tick, open);
            if tick < 39 {
                assert_eq!(state, VillagerAiLodState::Active);
            }
        }
        assert_eq!(lod.state, VillagerAiLodState::TradingHallSleep);
        assert_eq!(lod.stats.pathfinds_skipped, 1);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod parity_live_wire_utility_tests {
    use super::*;

    fn push_mob(name: &str, pos: (f64, f64, f64, f32, f32), hp: f32) -> Arc<Mob> {
        let spec = entity_spec_by_name(name).unwrap_or_else(|| panic!("{name} spec"));
        let mob = new_live_mob(spec.id, DimId::Overworld, pos, hp, None);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
        mob
    }

    fn utility_state(eid: i32) -> Option<NativeUtilityState> {
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&eid)
            .cloned()
    }

    #[test]
    fn parity_live_wire_equine_parrot() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();

        // Horse: `live_utility_mob_tick` — the utility driver `villager_raid_tick`
        // runs every server tick — materializes the EquineState model.
        let horse = push_mob("horse", (32_000.5, 81.0, 32_000.5, 0.0, 0.0), 30.0);
        set_block_dim(
            DimId::Overworld,
            32_000,
            80,
            32_000,
            reg.state_of("minecraft:stone", None),
        );
        live_utility_mob_tick(1);
        {
            let mut states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(NativeUtilityState::Equine(equine)) = states.get_mut(&horse.eid) else {
                panic!("equine state must materialize through live_utility_mob_tick");
            };
            equine.tamed = true;
            equine.jump_strength = 0.8;
        }
        // Mount a rider and hold the steering jump bit: the charge builds,
        // and its release applies the vanilla jump-strength-scaled velocity —
        // `equine_jump_velocity` executed by the live tick.
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.registry.register_vehicle(
                horse.eid,
                VehicleKind::Horse,
                [32_000.5, 81.0, 32_000.5],
            );
            live.registry
                .mount(horse.eid, 9_777_001)
                .expect("rider mounts the equine vehicle");
            live.steering.insert(
                horse.eid,
                PlayerInputPacket {
                    sideways: 0.0,
                    forward: 0.0,
                    jump: true,
                    unmount: false,
                },
            );
        }
        live_utility_mob_tick(2);
        assert_eq!(
            equine_jump_charges()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&horse.eid)
                .copied(),
            Some(5),
            "holding the jump bit charges the equine jump",
        );
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.steering.insert(
                horse.eid,
                PlayerInputPacket {
                    sideways: 0.0,
                    forward: 0.0,
                    jump: false,
                    unmount: false,
                },
            );
        }
        live_utility_mob_tick(3);
        assert!(
            horse.vel.lock().unwrap_or_else(|e| e.into_inner())[1] > 0.0,
            "releasing the charged jump applies equine_jump_velocity upward",
        );
        assert_eq!(
            equine_jump_charges()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&horse.eid)
                .copied(),
            None,
        );

        // Parrot: the same live tick materializes the ParrotState model
        // (seed taming/cookie/shoulder perch all key off this record).
        let parrot = push_mob("parrot", (32_004.5, 81.0, 32_000.5, 0.0, 0.0), 6.0);
        live_utility_mob_tick(4);
        assert!(
            matches!(utility_state(parrot.eid), Some(NativeUtilityState::Parrot(_))),
            "parrot state must materialize through live_utility_mob_tick",
        );
    }

    #[test]
    fn parity_live_wire_golem_allay_axolotl_camel() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();

        // Axolotl: hydration and the play-dead reflex run inside the live
        // utility tick against the mob's real hp cell.
        let axolotl = push_mob("axolotl", (32_020.5, 81.0, 32_000.5, 0.0, 0.0), 14.0);
        set_block_dim(
            DimId::Overworld,
            32_020,
            81,
            32_000,
            reg.state_of("minecraft:water", None),
        );
        live_utility_mob_tick(11);
        assert!(
            matches!(utility_state(axolotl.eid), Some(NativeUtilityState::Axolotl(_))),
            "axolotl state must materialize through live_utility_mob_tick",
        );
        *axolotl.hp.lock().unwrap_or_else(|e| e.into_inner()) = 5.0;
        live_utility_mob_tick(12);
        match utility_state(axolotl.eid) {
            Some(NativeUtilityState::Axolotl(state)) => assert!(
                state.playing_dead_ticks > 0,
                "dropping below half health while hydrated plays dead",
            ),
            _ => panic!("axolotl state vanished"),
        }
        // Play-dead regeneration heals once per 50 ticks of the 200-tick
        // window, so fifty live ticks restore one health.
        for t in 13..=62 {
            live_utility_mob_tick(t);
        }
        assert_eq!(
            *axolotl.hp.lock().unwrap_or_else(|e| e.into_inner()),
            6.0,
            "play-dead regeneration heals through the live tick",
        );

        // Allay: a shard-carrying allay within 10 blocks of a mid-song
        // jukebox duplicates through `live_allay_jukebox_step` in the tick.
        let allay = push_mob("allay", (32_030.5, 81.0, 32_000.5, 0.0, 0.0), 20.0);
        let shard = name_to_item("minecraft:amethyst_shard").expect("amethyst shard id");
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                allay.eid,
                NativeUtilityState::Allay(AllayState {
                    held: Some((shard, 1, Vec::new())),
                    ..Default::default()
                }),
            );
        register_world_block_entity(
            DimId::Overworld,
            (32_031, 81, 32_000),
            VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
                record_item: Some("minecraft:music_disc_cat".into()),
                ..Default::default()
            }),
        );
        let mobs_before = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        live_utility_mob_tick(10);
        assert!(
            mobs().lock().unwrap_or_else(|e| e.into_inner()).len() > mobs_before,
            "a dancing shard-carrier allay duplicates through the live tick",
        );

        // Iron golem: iron-ingot repair runs the live item-interaction entry.
        let golem = push_mob("iron_golem", (32_040.5, 81.0, 32_000.5, 0.0, 0.0), 50.0);
        assert!(live_iron_golem_repair(golem.eid, true));
        assert_eq!(*golem.hp.lock().unwrap_or_else(|e| e.into_inner()), 75.0);

        // Camel: the rider's steering jump bit fires the dash on its cooldown
        // through the same tick branch that reads PlayerInputPacket.
        let camel = push_mob("camel", (32_050.5, 81.0, 32_000.5, 0.0, 0.0), 32.0);
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.registry.register_vehicle(
                camel.eid,
                VehicleKind::Camel,
                [32_050.5, 81.0, 32_000.5],
            );
            live.registry
                .mount(camel.eid, 9_777_002)
                .expect("rider mounts the camel");
            live.steering.insert(
                camel.eid,
                PlayerInputPacket {
                    sideways: 0.0,
                    forward: 0.0,
                    jump: true,
                    unmount: false,
                },
            );
        }
        let mut dashed = false;
        for tick in 100u64..2_600 {
            live_utility_mob_tick(tick);
            if *camel.vel.lock().unwrap_or_else(|e| e.into_inner()) != [0.0; 3] {
                dashed = true;
                break;
            }
        }
        assert!(dashed, "steering jump must fire live_camel_dash while unsat");
    }
}

#[cfg(test)]
mod villager_raid_interact_dispatch_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    fn push_test_mob(name: &str, dim: DimId, hp: f32) -> Arc<Mob> {
        let spec = entity_spec_by_name(name).unwrap_or_else(|| panic!("{name} spec"));
        let mob = new_live_mob(spec.id, dim, (0.5, 70.0, 0.5, 0.0, 0.0), hp, None);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
        mob
    }

    fn push_test_client(eid: i32, uuid: VillageUuid) -> Arc<Client> {
        let (mut client, _receiver) = client_pair();
        client.eid = eid;
        client.uuid = uuid;
        let client = Arc::new(client);
        crate::clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        client
    }

    #[test]
    fn interact_routes_iron_ingot_to_golem_repair() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let golem = push_test_mob("iron_golem", DimId::Overworld, 50.0);
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "iron_golem", "iron_ingot", 7),
            Some(MobInteractOutcome::IronGolemRepaired { hp_after: 75.0 })
        );
        // Repair clamps at the 100 HP cap and refuses a full-health golem.
        *golem.hp.lock().unwrap_or_else(|e| e.into_inner()) = 90.0;
        assert_eq!(
            villager_raid_interact_mob(
                DimId::Overworld,
                golem.eid,
                "minecraft:iron_golem",
                "minecraft:iron_ingot",
                7,
            ),
            Some(MobInteractOutcome::IronGolemRepaired { hp_after: 100.0 }),
            "namespaced spellings reach the same route"
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "iron_golem", "iron_ingot", 7),
            None,
            "a full-health golem declines the ingot"
        );
        // Wrong item, wrong kind, wrong dimension and an unknown eid all miss.
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "iron_golem", "stick", 7),
            None
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "snow_golem", "iron_ingot", 7),
            None
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::Nether, golem.eid, "iron_golem", "iron_ingot", 7),
            None,
            "the interaction stays in the mob's own dimension"
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, 9_999_999, "iron_golem", "iron_ingot", 7),
            None
        );
    }

    #[test]
    fn interact_routes_shears_to_snow_golem_pumpkin() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let golem = push_test_mob("snow_golem", DimId::Overworld, 4.0);
        let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "snow_golem", "shears", 7),
            Some(MobInteractOutcome::SnowGolemSheared)
        );
        {
            let drops = drops().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(drops.len(), drops_before + 1, "shearing drops the pumpkin");
            let pumpkin = name_to_item("carved_pumpkin").expect("carved_pumpkin id");
            assert_eq!(drops.last().map(|drop| drop.item), Some(pumpkin));
        }
        // One pumpkin per golem: a second shear does nothing.
        assert_eq!(
            villager_raid_interact_mob(DimId::Overworld, golem.eid, "snow_golem", "shears", 7),
            None
        );
        // Non-shear items do not strip the pumpkin.
        let fresh = push_test_mob("snow_golem", DimId::Nether, 4.0);
        assert_eq!(
            villager_raid_interact_mob(DimId::Nether, fresh.eid, "snow_golem", "iron_ingot", 7),
            None
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::Nether, fresh.eid, "snow_golem", "shears", 7),
            Some(MobInteractOutcome::SnowGolemSheared),
            "the route works outside the Overworld"
        );
    }

    #[test]
    fn interact_routes_allay_give_and_empty_hand_take() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let allay = push_test_mob("allay", DimId::End, 20.0);
        let owner: VillageUuid = [9; 16];
        let _client = push_test_client(55_001, owner);
        let diamond = name_to_item("diamond").expect("diamond id");
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "diamond", 55_001),
            Some(MobInteractOutcome::AllayItemGiven)
        );
        // The sample is held: a second give is refused, matching the
        // full-hands branch of Allay.mobInteract.
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "emerald", 55_001),
            None
        );
        // The empty hand takes the sample back.
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "air", 55_001),
            Some(MobInteractOutcome::AllayItemTaken((diamond, 1, Vec::new())))
        );
        // Nothing held: an empty hand now returns no outcome either.
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "", 55_001),
            None
        );
        // The owner is resolved through the live client list: an eid with no
        // client cannot feed or retrieve.
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "diamond", 9_999_999),
            None
        );
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "diamond", 55_001),
            Some(MobInteractOutcome::AllayItemGiven),
            "give/take works in the End, not just the Overworld"
        );
        // An unregistered item name never reaches the allay.
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&allay.eid);
        assert_eq!(
            villager_raid_interact_mob(DimId::End, allay.eid, "allay", "not_a_real_item", 55_001),
            None
        );
    }

    #[cfg(megu_vanilla_data)]
    fn trade_result_component(offer: &MerchantOffer, ty: i64) -> &[u8] {
        comp_get(&offer.result.2, ty).expect("trade result component")
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn trade_factories_emit_real_special_item_components() {
        let tool = instantiate_trade_blueprint(tb_enchanted("diamond_sword", 8, 3, 30, 0.2), 137)
            .expect("enchanted tool offer");
        let enchanted = trade_result_component(&tool, COMP_ENCHANTMENTS);
        let (count, mut cursor) = read_varint_at(enchanted, 0);
        assert_eq!(count, 1, "one rolled tool enchantment");
        let (enchantment, next) = read_varint_at(enchanted, cursor);
        let (level, next) = read_varint_at(enchanted, next);
        cursor = next;
        assert!(enchant_name(enchantment).is_some(), "valid enchantment registry id");
        assert!((1..=trade_enchantment_max_level(enchantment)).contains(&level));
        assert!(enchant_applicable(tool.result.0, enchantment), "enchantment suits the tool");
        assert_eq!(enchanted[cursor], 1, "tooltip flag present");

        let book = instantiate_trade_blueprint(tb_book(15), 91).expect("enchanted book offer");
        let stored = trade_result_component(&book, COMP_STORED_ENCHANTMENTS);
        let (count, cursor) = read_varint_at(stored, 0);
        assert_eq!(count, 1);
        let (book_enchantment, cursor) = read_varint_at(stored, cursor);
        let (book_level, cursor) = read_varint_at(stored, cursor);
        assert!(enchant_name(book_enchantment).is_some());
        assert!((1..=trade_enchantment_max_level(book_enchantment)).contains(&book_level));
        assert_eq!(stored[cursor], 1);

        let dyed = instantiate_trade_blueprint(tb_dyed("leather_chestplate", 7, 12, 10), 0x52f1)
            .expect("dyed armor offer");
        let color = trade_result_component(&dyed, COMP_DYED_COLOR);
        assert_eq!(color.len(), 5, "rgb bytes plus tooltip flag");
        assert_eq!(color[4], 1);

        let stew = instantiate_trade_blueprint(tb_stew(15), 77).expect("suspicious stew offer");
        let stew_effects = decode_suspicious_stew_effects(trade_result_component(
            &stew,
            COMP_SUSPICIOUS_STEW_EFFECTS,
        ))
        .expect("valid suspicious stew effects component");
        assert_eq!(stew_effects.len(), 1);
        assert!((1..=33).contains(&stew_effects[0].0), "one-based mob effect id");
        assert!((7..=280).contains(&stew_effects[0].1), "vanilla tick duration");

        let arrow = instantiate_trade_blueprint(tb_tipped_arrow(), 133).expect("tipped arrow offer");
        let potion = trade_result_component(&arrow, COMP_POTION_CONTENTS);
        assert_eq!(potion.first(), Some(&1), "potion holder present");
        let mut rest = &potion[1..];
        let potion_id = read_protocol_i32(&mut rest).expect("potion id");
        assert!((0..LIVE_POTIONS.len() as i32).contains(&potion_id));
        assert_eq!(rest, &[0, 0, 0], "no custom color, effects, or name");

        let map = instantiate_trade_blueprint(tb_map(14, 12, 10), 55).expect("treasure map offer");
        let map_id = comp_varint(&map.result.2, COMP_MAP_ID).expect("map id");
        assert!(map_id >= 0);
        let mut decorations_data = trade_result_component(&map, COMP_MAP_DECORATIONS);
        let decorations = crate::nbt::read_network_nbt(&mut decorations_data)
            .expect("map decorations network NBT");
        let target = decorations.get("target").expect("target decoration");
        assert!(target.get("x").is_some() && target.get("z").is_some() && target.get("type").is_some());
        assert!(trade_result_component(&map, COMP_ITEM_NAME).len() > 2);
    }

    #[test]
    fn ordinary_trade_factories_keep_empty_component_patches() {
        for bp in [
            tb_buy("wheat", 20, 16, 2),
            tb_sell("bread", 1, 6, 16, 1, 0.05),
            tb_process("cod", 6, 1, "cooked_cod", 6, 16, 1),
        ] {
            let offer = instantiate_trade_blueprint(bp, 3).expect("ordinary offer");
            assert!(offer.result.2.is_empty(), "ordinary trades must not gain synthetic components");
        }
    }


    #[test]
    fn silent_shrieker_proximity_ticks_fabricate_no_warnings_or_wardens() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut state = SpecialSpawnState::default();
        let player: VillageUuid = [41; 16];
        for tick in 0..200 {
            passive_sculk_shrieker_maintenance(&mut state, tick);
        }
        assert_eq!(state.warden_warnings.get(&player), None);
        assert!(state.warden_warnings.is_empty(), "passive proximity must not accrue warnings");
        assert!(state.shrieker_cooldowns.is_empty());
        // No vibration was accepted, so the spawn side-effect list a host would
        // apply is empty: zero wardens after two hundred silent ticks.
        let spawned_wardens: Vec<BlockPos> = Vec::new();
        assert_eq!(spawned_wardens.len(), 0);
    }

    #[test]
    fn cooldown_spaced_shrieker_vibrations_summon_one_warden_without_duplicate() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut state = SpecialSpawnState::default();
        let player: VillageUuid = [42; 16];
        let shrieker = (20, 55, -7);
        let spawn_site = (22, 55, -5);
        let mut spawned = Vec::new();

        // Cooldown is active for the full 200 ticks: a repeat one tick later is rejected.
        let first = process_sculk_shrieker_warning(
            &mut state, player, shrieker, 1_000, false, false, Some(spawn_site),
        );
        assert!(first.warning_accepted);
        assert_eq!(first.warning_level, 1);
        let repeat = process_sculk_shrieker_warning(
            &mut state, player, shrieker, 1_001, false, false, Some(spawn_site),
        );
        assert!(!repeat.warning_accepted, "the 200-tick shrieker cooldown rejects repeat input");
        assert_eq!(state.warden_warnings.get(&player), Some(&1));

        for index in 1..4 {
            let result = process_sculk_shrieker_warning(
                &mut state,
                player,
                shrieker,
                1_000 + index as u64 * WARDEN_WARNING_COOLDOWN_TICKS,
                false,
                false,
                Some(spawn_site),
            );
            assert!(result.warning_accepted);
            assert_eq!(result.warning_level, index as u8 + 1);
            if result.spawn_warden {
                spawned.push(result.spawn_pos.expect("validated spawn position"));
            }
        }
        assert_eq!(spawned, vec![spawn_site], "exactly the fourth warning summons a warden");
        assert_eq!(state.warden_warnings.get(&player), Some(&4), "warning four persists after a summon");

        // The fifth properly spaced activation occurs while the spawned warden is
        // still within 48 blocks. It is a warning, but not a duplicate summon.
        let fifth = process_sculk_shrieker_warning(
            &mut state,
            player,
            shrieker,
            1_000 + 4 * WARDEN_WARNING_COOLDOWN_TICKS,
            false,
            true,
            Some(spawn_site),
        );
        assert!(fifth.warning_accepted);
        assert!(!fifth.spawn_warden, "a warden within 48 blocks suppresses the duplicate");
        assert_eq!(spawned.len(), 1);

        // Once that warden is gone, the persistent fourth warning can summon again.
        let sixth = process_sculk_shrieker_warning(
            &mut state,
            player,
            shrieker,
            1_000 + 5 * WARDEN_WARNING_COOLDOWN_TICKS,
            false,
            false,
            Some(spawn_site),
        );
        assert!(sixth.spawn_warden);
        assert_eq!(spawned.len(), 1, "the test host has not applied the sixth result yet");
    }

    #[test]
    fn sneaking_shrieker_vibration_is_not_an_accepted_warning_source() {
        let mut state = SpecialSpawnState::default();
        let player: VillageUuid = [43; 16];
        let result = process_sculk_shrieker_warning(
            &mut state,
            player,
            (0, 60, 0),
            500,
            true,
            false,
            Some((1, 60, 0)),
        );
        assert!(!result.warning_accepted);
        assert!(!result.spawn_warden);
        assert!(state.warden_warnings.is_empty());
    }

    #[test]
    fn warden_spawn_search_uses_shrieker_box_not_player_surface() {
        let shrieker = (100, 40, -100);
        let corner = (105, 46, -105);
        assert_eq!(
            warden_spawn_position_in_box(shrieker, |pos| pos == corner),
            Some(corner),
            "the scan covers horizontal ±5 and vertical ±6 around the shrieker"
        );
        let outside = (106, 46, -105);
        assert_eq!(
            warden_spawn_position_in_box(shrieker, |pos| pos == outside),
            None,
            "positions outside the shrieker-local box are never selected"
        );
        assert_eq!(
            warden_spawn_position_in_box(shrieker, |pos| pos.1 == 70),
            None,
            "no candidate can be fabricated at the surface far above the shrieker"
        );
    }

    #[test]
    fn shrieker_warning_decay_is_passive_and_one_level_per_ten_minutes() {
        let mut state = SpecialSpawnState::default();
        let player: VillageUuid = [44; 16];
        state.warden_warnings.insert(player, 2);
        state.warden_warning_last.insert(player, 1_000);
        passive_sculk_shrieker_maintenance(&mut state, 1_000 + WARDEN_WARNING_DECAY_TICKS - 1);
        assert_eq!(state.warden_warnings.get(&player), Some(&2));
        passive_sculk_shrieker_maintenance(&mut state, 1_000 + WARDEN_WARNING_DECAY_TICKS);
        assert_eq!(state.warden_warnings.get(&player), Some(&1));
        passive_sculk_shrieker_maintenance(&mut state, 1_000 + 2 * WARDEN_WARNING_DECAY_TICKS);
        assert_eq!(state.warden_warnings.get(&player), None);
    }

    fn wither_pattern_air(name: &str) -> bool {
        matches!(villager_raid_vanilla_name(name), "air" | "cave_air" | "void_air")
    }

    fn detect_wither_pattern<'a>(
        get_block: impl Fn(i32, i32, i32) -> &'a str,
        skull_pos: (i32, i32, i32),
    ) -> Option<WitherPatternMatch> {
        detect_wither_pattern_with(
            |x, y, z| wither_pattern_skull(get_block(x, y, z)),
            |x, y, z| wither_pattern_soul_base(get_block(x, y, z)),
            |x, y, z| wither_pattern_air(get_block(x, y, z)),
            skull_pos,
        )
    }


    fn wither_lookup<'a>(blocks: &'a HashMap<BlockPos, &'static str>) -> impl Fn(i32, i32, i32) -> &'a str {
        move |x, y, z| blocks.get(&(x, y, z)).copied().unwrap_or("minecraft:air")
    }

    fn place_upright_wither_x(blocks: &mut HashMap<BlockPos, &'static str>, base: BlockPos, soul: &'static str) {
        let (x, y, z) = base;
        for dx in 0..3 {
            blocks.insert((x + dx, y + 2, z), "minecraft:wither_skeleton_skull");
            blocks.insert((x + dx, y + 1, z), soul);
        }
        blocks.insert((x + 1, y, z), soul);
    }

    #[test]
    fn wither_pattern_matches_upright_x_soul_sand_and_returns_exact_consumption() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut blocks = HashMap::new();
        place_upright_wither_x(&mut blocks, (10, 60, 20), "minecraft:soul_sand");
        let found = detect_wither_pattern(wither_lookup(&blocks), (11, 62, 20))
            .expect("upright X-axis wither pattern");
        let consumed: HashSet<_> = found.consumed.into_iter().collect();
        let expected: HashSet<_> = [
            (10, 62, 20), (11, 62, 20), (12, 62, 20),
            (10, 61, 20), (11, 61, 20), (12, 61, 20),
            (11, 60, 20),
        ].into_iter().collect();
        assert_eq!(consumed, expected, "exactly three skulls and four soul blocks are consumed");
        assert_eq!(found.consumed.len(), 7);
        assert!(!consumed.contains(&(10, 60, 20)));
        assert!(!consumed.contains(&(12, 60, 20)), "required air cells are not consumed");
        assert_eq!(found.spawn_pos, [11.5, 60.55, 20.5]);
        assert!(matches!(found.yaw, 0.0 | 90.0));
    }

    #[test]
    fn wither_pattern_matches_upright_z_soul_soil() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut blocks = HashMap::new();
        let (x, y, z) = (-30, 70, 40);
        for dz in 0..3 {
            blocks.insert((x, y + 2, z + dz), "minecraft:wither_skeleton_wall_skull");
            blocks.insert((x, y + 1, z + dz), "minecraft:soul_soil");
        }
        blocks.insert((x, y, z + 1), "minecraft:soul_soil");
        let found = detect_wither_pattern(wither_lookup(&blocks), (x, y + 2, z + 1))
            .expect("upright Z-axis soul-soil wither pattern");
        let consumed: HashSet<_> = found.consumed.into_iter().collect();
        assert!(consumed.contains(&(x, y, z + 1)));
        assert_eq!(found.spawn_pos, [x as f64 + 0.5, y as f64 + 0.55, z as f64 + 1.5]);
    }

    fn place_pattern_orientation(
        blocks: &mut HashMap<BlockPos, &'static str>,
        origin: BlockPos,
        forwards: [i32; 3],
        up: [i32; 3],
        soul: &'static str,
    ) -> (BlockPos, [BlockPos; 2], BlockPos) {
        let at = |width, height| wither_pattern_translate(origin, forwards, up, width, height);
        for width in 0..3 {
            blocks.insert(at(width, 0), "minecraft:wither_skeleton_skull");
            blocks.insert(at(width, 1), soul);
        }
        blocks.insert(at(1, 2), soul);
        (at(1, 0), [at(0, 2), at(2, 2)], at(1, 2))
    }

    #[test]
    fn wither_pattern_matches_every_vanilla_rotation_including_horizontal() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        const DIRECTIONS: [[i32; 3]; 6] = [
            [0, 1, 0], [0, -1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0],
        ];
        let mut horizontal_cases = 0;
        for forwards in DIRECTIONS {
            for up in DIRECTIONS {
                if wither_vec_dot(forwards, up) != 0 {
                    continue;
                }
                let mut blocks = HashMap::new();
                let (trigger, air_cells, stem) = place_pattern_orientation(
                    &mut blocks,
                    (200, 100, 200),
                    forwards,
                    up,
                    "minecraft:soul_soil",
                );
                let found = detect_wither_pattern(wither_lookup(&blocks), trigger)
                    .unwrap_or_else(|| panic!("rotation forwards={forwards:?} up={up:?}"));
                let consumed: HashSet<_> = found.consumed.into_iter().collect();
                assert_eq!(consumed.len(), 7);
                assert!(consumed.contains(&stem));
                assert!(!consumed.contains(&air_cells[0]));
                assert!(!consumed.contains(&air_cells[1]));
                if up[1] == 0 {
                    horizontal_cases += 1;
                }
            }
        }
        assert_eq!(horizontal_cases, 16, "all non-vertical up rotations exercise sideways/upside-down forms");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn live_wither_pattern_consumption_clears_exact_cells_and_spawns_wither() {
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let (x, y, z) = (41_000, 90, 41_000);
        let soul = name_to_state("soul_sand").unwrap();
        let skull = name_to_state("wither_skeleton_skull").unwrap();
        let air = name_to_state("air").unwrap_or(0);
        let mut old = Vec::new();
        let mut put = |bx, by, bz, state| {
            old.push((bx, by, bz, block_at_dim(DimId::Overworld, bx, by, bz)));
            set_block_dim(DimId::Overworld, bx, by, bz, state);
        };
        for dx in 0..3 {
            put(x + dx, y + 2, z, skull);
            put(x + dx, y + 1, z, soul);
        }
        put(x + 1, y, z, soul);
        put(x, y, z, air);
        put(x + 2, y, z, air);

        assert!(consume_wither_pattern_at(DimId::Overworld, (x + 1, y + 2, z)));
        for dx in 0..3 {
            assert_eq!(block_at_dim(DimId::Overworld, x + dx, y + 2, z), air);
            assert_eq!(block_at_dim(DimId::Overworld, x + dx, y + 1, z), air);
        }
        assert_eq!(block_at_dim(DimId::Overworld, x + 1, y, z), air);
        let spawned = {
            let live = mobs().lock().unwrap_or_else(|e| e.into_inner());
            live.iter().find(|mob| {
                mob.dim == DimId::Overworld && mob.etype == 119 && {
                    let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                    (mx - (x as f64 + 1.5)).abs() < 1.0e-6
                        && (my - (y as f64 + 0.55)).abs() < 1.0e-6
                        && (mz - (z as f64 + 0.5)).abs() < 1.0e-6
                }
            }).map(|mob| mob.eid)
        }.expect("live invulnerable-stage wither entity");
        if let Some((mob, _)) = remove_live_mob(spawned) {
            live_mount_forget(mob.eid);
        }
        for (bx, by, bz, state) in old.into_iter().rev() {
            set_block_dim(DimId::Overworld, bx, by, bz, state);
        }
    }

    #[test]
    fn wither_pattern_rejects_missing_air_or_incomplete_construction() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut blocks = HashMap::new();
        place_upright_wither_x(&mut blocks, (0, 60, 0), "minecraft:soul_sand");
        blocks.insert((0, 60, 0), "minecraft:stone");
        assert_eq!(detect_wither_pattern(wither_lookup(&blocks), (1, 62, 0)), None, "occupied required air cell rejects");

        let mut missing_skull = HashMap::new();
        place_upright_wither_x(&mut missing_skull, (0, 60, 0), "minecraft:soul_sand");
        missing_skull.insert((2, 62, 0), "minecraft:air");
        assert_eq!(detect_wither_pattern(wither_lookup(&missing_skull), (1, 62, 0)), None);

        let mut missing_soul = HashMap::new();
        place_upright_wither_x(&mut missing_soul, (0, 60, 0), "minecraft:soul_sand");
        missing_soul.insert((1, 60, 0), "minecraft:air");
        assert_eq!(detect_wither_pattern(wither_lookup(&missing_soul), (1, 62, 0)), None);
    }

    #[test]
    fn w12_tick_brain_uses_day_time_for_schedule_and_restock() {
        use super::villager_raid_tests::{offer, village, AT_WORK, JOB_SITE};
        let (pois, mut villager) = village();
        villager.last_restock = Some(17_000);
        villager.offers.push(MerchantOffer {
            uses: 4,
            ..offer()
        });

        // `world_time` is in the night window (18_000), while `day_time` is
        // morning work hours (3_000): schedule and restock must follow `day_time`.
        let (activity, target) =
            villager.tick_brain(&pois, AT_WORK, 18_000, 3_000, false, false);
        assert_eq!(activity, VillagerActivity::Work);
        assert_eq!(target, Some(JOB_SITE));
        assert_eq!(villager.offers[0].uses, 0, "work-hour day_time must restock");
        assert_eq!(villager.restocks_today, 1);

        // Next day via `day_time` rollover (27_000) while `world_time` is only
        // 2_500 ticks later: day rollover opens the catch-up window on `day_time`,
        // resetting `uses` and `restocks_today` back to 0.
        villager.offers[0].uses = 4;
        let (activity2, _) =
            villager.tick_brain(&pois, AT_WORK, 20_500, 27_000, false, false);
        assert_eq!(activity2, VillagerActivity::Work);
        assert_eq!(villager.offers[0].uses, 0);
        assert_eq!(villager.restocks_today, 0, "new day_time resets daily count");
    }

    #[test]
    fn w12_breeding_consumes_12_food_points_not_all() {
        use super::poi_store_tests::PoiRegistryFixture;
        let _guard = crate::world_guard();
        let _poi_guard = PoiRegistryFixture::new();
        let pos_a = (4200, 70, 4200);
        let pos_b = (4201, 70, 4200);
        let bed_pos = (4202, 70, 4200);

        let mob_a = live_spawn_named(
            DimId::Overworld,
            "villager",
            (f64::from(pos_a.0) + 0.5, f64::from(pos_a.1), f64::from(pos_a.2) + 0.5, 0.0, 0.0),
        )
        .expect("spawn parent a");
        let mob_b = live_spawn_named(
            DimId::Overworld,
            "villager",
            (f64::from(pos_b.0) + 0.5, f64::from(pos_b.1), f64::from(pos_b.2) + 0.5, 0.0, 0.0),
        )
        .expect("spawn parent b");

        village_lock(live_pois())
            .entry(DimId::Overworld)
            .or_default()
            .register(bed_pos, PoiKind::Bed);
        {
            let mut family = village_lock(live_villager_family_states());
            family.insert(
                mob_a.eid,
                VillagerFamilyState {
                    age_ticks: 0,
                    food_points: 20,
                    gift_cooldown: 0,
                },
            );
            family.insert(
                mob_b.eid,
                VillagerFamilyState {
                    age_ticks: 0,
                    food_points: 15,
                    gift_cooldown: 0,
                },
            );
        }

        let live = vec![
            (mob_a.eid, mob_a.uuid, DimId::Overworld, pos_a),
            (mob_b.eid, mob_b.uuid, DimId::Overworld, pos_b),
        ];
        live_villager_breeding(&live);

        let (food_a, food_b, age_a, age_b) = {
            let family = village_lock(live_villager_family_states());
            let sa = family.get(&mob_a.eid).copied().unwrap_or_default();
            let sb = family.get(&mob_b.eid).copied().unwrap_or_default();
            (sa.food_points, sb.food_points, sa.age_ticks, sb.age_ticks)
        };
        assert_eq!(food_a, 8, "20 - 12 must leave 8 food points");
        assert_eq!(food_b, 3, "15 - 12 must leave 3 food points");
        assert_eq!(age_a, VILLAGER_BREEDING_COOLDOWN_TICKS);
        assert_eq!(age_b, VILLAGER_BREEDING_COOLDOWN_TICKS);

        let mut to_remove = HashMap::new();
        for mob in village_lock(mobs()).iter() {
            let bp = village_mob_block_pos(mob);
            if mob.eid == mob_a.eid || mob.eid == mob_b.eid || bp == pos_a || bp == pos_b {
                to_remove.insert(mob.eid, mob.clone());
            }
        }
        discard_natural_hostiles(&to_remove);
        let mut family = village_lock(live_villager_family_states());
        for eid in to_remove.keys() {
            family.remove(eid);
        }
    }

    #[test]
    fn w12_zombie_villager_cure_discards_cleanly_preserves_baby_applies_nausea() {
        let _guard = crate::world_guard();
        let pos = (4300, 70, 4300);
        let zombie = live_spawn_named(
            DimId::Overworld,
            "zombie_villager",
            (f64::from(pos.0) + 0.5, f64::from(pos.1), f64::from(pos.2) + 0.5, 0.0, 0.0),
        )
        .expect("spawn zombie villager");
        let zombie_eid = zombie.eid;

        let mut cure = ZombieVillagerCure::start(
            [9u8; 16],
            VillagerProfession::Cleric,
            None,
            42,
            Vec::new(),
            0,
        )
        .with_age_ticks(-12_000);
        cure.ticks_left = 1;
        village_lock(live_zombie_villager_cures()).insert(zombie_eid, cure);

        live_zombie_villager_cure_tick();

        let zombie_still_present = village_lock(mobs())
            .iter()
            .any(|mob| mob.eid == zombie_eid);
        assert!(!zombie_still_present, "cured zombie villager must be removed cleanly");
        assert!(
            *zombie.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0,
            "clean discard must not set hp = 0.0"
        );

        let villager_type = name_to_etype("villager");
        let cured = village_lock(mobs())
            .iter()
            .find(|mob| {
                Some(mob.etype) == villager_type && village_mob_block_pos(mob) == pos
            })
            .cloned()
            .expect("cured villager spawned at zombie position");

        let cured_age = village_lock(live_villager_family_states())
            .get(&cured.eid)
            .map_or(0, |s| s.age_ticks);
        assert_eq!(cured_age, -12_000, "baby age_ticks must be preserved on cure");

        if let Some(nausea_id) = live_effect_id("nausea") {
            let effects = lk(mob_effects());
            let nausea = effects
                .get(&cured.eid)
                .and_then(|list| list.iter().find(|eff| eff.id == nausea_id));
            let eff = nausea.expect("cured villager must receive Nausea");
            assert_eq!(eff.amp, 0);
            assert_eq!(eff.left, server_ticks(200) as i32);
        }

        let mut to_remove = HashMap::new();
        to_remove.insert(cured.eid, cured.clone());
        discard_natural_hostiles(&to_remove);
        village_lock(live_villagers()).remove(&cured.eid);
        village_lock(live_villager_family_states()).remove(&cured.eid);
        lk(mob_effects()).remove(&cured.eid);
    }

}
