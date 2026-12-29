// Lane S3-BE-STORE (Phase 1 of BlockEntity unification): the canonical unified
// block-entity store. Included from `block_entity.rs` (which is itself spliced
// into the crate root by `player_mechanisms.rs`), so every domain struct and
// NBT helper lives in the same flat crate-root scope.
//
// The unified `BlockEntity` enum owns one typed payload per Vanilla 1.21.1
// block-entity family, and `BlockEntityStore` keeps entries in one map plus a
// chunk index maintained by the store's own mutators. The legacy per-family
// maps remain live until Wave S4 switches their callers over to
// `unified_block_entities()`; `VanillaBlockEntity` bridges through this file so
// the two representations share one codec seam.

// ---------- Trait impls on existing payload owners ----------

impl Clone for Banner {
    fn clone(&self) -> Self {
        Self {
            patterns: self.patterns.clone(),
            custom_name: self.custom_name.clone(),
        }
    }
}

impl Clone for SkullProfile {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            id: self.id,
            properties: self.properties.clone(),
        }
    }
}

impl Clone for Skull {
    fn clone(&self) -> Self {
        Self {
            note_block_sound: self.note_block_sound.clone(),
            profile: self.profile.clone(),
            custom_name: self.custom_name.clone(),
        }
    }
}

impl Clone for JigsawBlock {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            target: self.target.clone(),
            pool: self.pool.clone(),
            final_state: self.final_state.clone(),
            joint: self.joint.clone(),
            placement_priority: self.placement_priority,
            selection_priority: self.selection_priority,
        }
    }
}

impl Clone for Brushable {
    fn clone(&self) -> Self {
        Self {
            item: self.item.clone(),
            loot_table: self.loot_table.clone(),
            hit_direction: self.hit_direction,
            brushes: self.brushes,
            next_brush_at: self.next_brush_at,
            decay_at: self.decay_at,
            completed: self.completed,
        }
    }
}

impl Clone for TrialSpawner {
    fn clone(&self) -> Self {
        Self {
            normal_config: self.normal_config.clone(),
            ominous_config: self.ominous_config.clone(),
            spawn_data: self.spawn_data.clone(),
            ejecting_loot_table: self.ejecting_loot_table.clone(),
            registered_players: self.registered_players.clone(),
            current_mobs: self.current_mobs.clone(),
            cooldown_ends_at: self.cooldown_ends_at,
            next_mob_spawns_at: self.next_mob_spawns_at,
            total_mobs_spawned: self.total_mobs_spawned,
            target_cooldown_length: self.target_cooldown_length,
            required_player_range: self.required_player_range,
            spawn_data_inferred: self.spawn_data_inferred,
            inferred_spawn_data_ominous: self.inferred_spawn_data_ominous,
        }
    }
}

impl Clone for VaultConfig {
    fn clone(&self) -> Self {
        Self {
            loot_table: self.loot_table.clone(),
            activation_range: self.activation_range,
            deactivation_range: self.deactivation_range,
            key_item: self.key_item.clone(),
            override_loot_table_to_display: self.override_loot_table_to_display.clone(),
        }
    }
}

impl Clone for Vault {
    fn clone(&self) -> Self {
        Self {
            phase: self.phase,
            config: self.config.clone(),
            rewarded_players: self.rewarded_players.clone(),
            connected_players: self.connected_players.clone(),
            display_item: self.display_item.clone(),
            connected_particles_range: self.connected_particles_range,
            state_updating_resumes_at: self.state_updating_resumes_at,
            items_to_eject: self.items_to_eject.clone(),
            total_ejections_needed: self.total_ejections_needed,
        }
    }
}

impl Clone for Furnace {
    fn clone(&self) -> Self {
        Self {
            input: self.input.clone(),
            fuel: self.fuel.clone(),
            output: self.output.clone(),
            burn_left: self.burn_left,
            lit_duration: self.lit_duration,
            progress: self.progress,
            cook_total: self.cook_total,
            dirty: self.dirty,
            xp: self.xp,
            recipe_cache: CachedLookup::default(),
            fuel_cache: CachedLookup::default(),
        }
    }
}

impl std::fmt::Debug for Furnace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Furnace")
            .field("input", &self.input)
            .field("fuel", &self.fuel)
            .field("output", &self.output)
            .field("burn_left", &self.burn_left)
            .field("lit_duration", &self.lit_duration)
            .field("progress", &self.progress)
            .field("cook_total", &self.cook_total)
            .field("dirty", &self.dirty)
            .field("xp", &self.xp)
            .finish()
    }
}

impl PartialEq for Furnace {
    fn eq(&self, other: &Self) -> bool {
        // `lit_duration` and `dirty` are derived/runtime-only: Vanilla
        // re-derives the banked burn length from the fuel stack on load and
        // never persists either field.
        self.input == other.input
            && self.fuel == other.fuel
            && self.output == other.output
            && self.burn_left == other.burn_left
            && self.progress == other.progress
            && self.cook_total == other.cook_total
            && self.xp.to_bits() == other.xp.to_bits()
    }
}

impl std::fmt::Debug for SignSideMeta {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignSideMeta")
            .field("color", &self.color)
            .field("has_glowing_text", &self.has_glowing_text)
            .finish()
    }
}

impl PartialEq for SignSideMeta {
    fn eq(&self, other: &Self) -> bool {
        self.color == other.color && self.has_glowing_text == other.has_glowing_text
    }
}

impl Eq for SignSideMeta {}

impl std::fmt::Debug for SignBlockMeta {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignBlockMeta")
            .field("front", &self.front)
            .field("back", &self.back)
            .field("is_waxed", &self.is_waxed)
            .finish()
    }
}

impl PartialEq for SignBlockMeta {
    fn eq(&self, other: &Self) -> bool {
        self.front == other.front && self.back == other.back && self.is_waxed == other.is_waxed
    }
}

impl Eq for SignBlockMeta {}

impl Default for CommandBlockRecord {
    fn default() -> Self {
        Self::new(DimId::Overworld, (0, 0, 0))
    }
}

impl PartialEq for CommandBlockRecord {
    fn eq(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.facing == other.facing
            && self.command == other.command
            && self.track_output == other.track_output
            && self.last_output == other.last_output
            && self.conditional == other.conditional
            && self.automatic == other.automatic
            && self.powered == other.powered
            && self.prev_powered == other.prev_powered
            && self.last_execution == other.last_execution
            && self.success_count == other.success_count
            && self.condition_met == other.condition_met
            && self.update_last_execution == other.update_last_execution
    }
}

// ---------- Owned payload wrappers ----------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContainerBeKind {
    #[default]
    Chest,
    TrappedChest,
    Barrel,
    Dispenser,
    Dropper,
    Hopper,
    ShulkerBox,
}

impl ContainerBeKind {
    pub(crate) fn from_block_name(name: &str) -> Self {
        match name.strip_prefix("minecraft:").unwrap_or(name) {
            "trapped_chest" => Self::TrappedChest,
            "barrel" => Self::Barrel,
            "dispenser" => Self::Dispenser,
            "dropper" => Self::Dropper,
            "hopper" => Self::Hopper,
            n if n == "shulker_box" || n.ends_with("_shulker_box") => Self::ShulkerBox,
            _ => Self::Chest,
        }
    }

    pub(crate) fn from_block_state(state: u32) -> Self {
        breg().map(|reg| Self::from_block_name(reg.name_of(state))).unwrap_or(Self::Chest)
    }
    pub(crate) fn from_live_block(pos: DimBlockPos) -> Self {
        Self::from_block_state(block_at_cached_dim(pos.0, pos.1, pos.2, pos.3))
    }

    pub(crate) fn vanilla_id(self) -> &'static str {
        match self {
            Self::Chest => "minecraft:chest",
            Self::TrappedChest => "minecraft:trapped_chest",
            Self::Barrel => "minecraft:barrel",
            Self::Dispenser => "minecraft:dispenser",
            Self::Dropper => "minecraft:dropper",
            Self::Hopper => "minecraft:hopper",
            Self::ShulkerBox => "minecraft:shulker_box",
        }
    }

    fn to_gen_kind(self) -> crate::generation_payload::ContainerKind {
        use crate::generation_payload::ContainerKind;
        match self {
            Self::Chest | Self::TrappedChest => ContainerKind::Chest,
            Self::Barrel | Self::ShulkerBox => ContainerKind::BlockContainer(27),
            Self::Dispenser | Self::Dropper => ContainerKind::BlockContainer(9),
            Self::Hopper => ContainerKind::BlockContainer(5),
        }
    }
}

/// Container payload state: either materialized live `Items` or an unrolled
/// `LootTable` + optional `LootTableSeed`. Carrying both at once is
/// unrepresentable by construction.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ContainerContents {
    Items(SlotMap),
    PendingLoot {
        kind: crate::generation_payload::ContainerKind,
        table: String,
        seed: Option<i64>,
    },
}

impl Default for ContainerContents {
    fn default() -> Self {
        Self::Items(SlotMap::default())
    }
}

/// One container block entity: chest/trapped chest/barrel/dispenser/dropper/
/// hopper/shulker box.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnifiedContainerBe {
    pub(crate) kind: ContainerBeKind,
    pub(crate) contents: ContainerContents,
}

impl UnifiedContainerBe {
    fn decode_payload(tag: &Tag, kind: ContainerBeKind) -> Option<Self> {
        let contents = if let Some(items) = tag.get("Items") {
            ContainerContents::Items(items_nbt_to_stacks(items).ok()?)
        } else if let Some(Tag::String(value)) = tag.get("LootTable") {
            let table = value.to_utf8().ok()?.to_string();
            let seed = tag.get("LootTableSeed").and_then(nbt_int_val);
            ContainerContents::PendingLoot {
                kind: kind.to_gen_kind(),
                table,
                seed,
            }
        } else if tag.get("LootTable").is_some() {
            return None;
        } else {
            ContainerContents::Items(SlotMap::default())
        };
        Some(Self { kind, contents })
    }

    fn encode_payload(&self) -> Tag {
        let mut fields = BlockEntityNbtFields::new();
        match &self.contents {
            ContainerContents::Items(items) => {
                block_entity_put(&mut fields, "Items", stacks_to_items_nbt(items));
            }
            ContainerContents::PendingLoot { table, seed, .. } => {
                block_entity_put(&mut fields, "LootTable", block_entity_string(table));
                if let Some(seed) = seed {
                    block_entity_put(&mut fields, "LootTableSeed", Tag::Long(*seed));
                }
            }
        }
        Tag::Compound(fields)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FurnaceBeKind {
    #[default]
    Furnace,
    BlastFurnace,
    Smoker,
}

/// One furnace-family block entity: the live `Furnace` state plus the
/// per-recipe smelt ledger that used to ride the separate `FURNACE_XP_USED`
/// side map.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnifiedFurnaceBe {
    pub(crate) kind: FurnaceBeKind,
    pub(crate) furnace: Furnace,
    pub(crate) xp_used: Vec<(u64, u32, f32)>,
}

impl UnifiedFurnaceBe {
    fn decode_payload(tag: &Tag, kind: FurnaceBeKind) -> Option<Self> {
        let slots = match tag.get("Items") {
            None => SlotMap::default(),
            Some(items) => items_nbt_to_stacks(items).ok()?,
        };
        let input = slots.get(&0).cloned().unwrap_or_default();
        let fuel = slots.get(&1).cloned().unwrap_or_default();
        let output = slots.get(&2).cloned().unwrap_or_default();
        let burn_left = i32::try_from(be_num(tag, "BurnTime", 0)?).ok()?;
        let progress = i32::try_from(be_num(tag, "CookTime", 0)?).ok()?;
        let cook_total = i32::try_from(be_num(tag, "CookTimeTotal", 0)?).ok()?;
        let lit_duration = if fuel.1 > 0 {
            fuel_ticks(fuel.0)
        } else {
            burn_left
        };
        let xp = block_entity_float(tag, "Xp").unwrap_or(0.0);
        let mut xp_used = Vec::new();
        if let Some(entries) = tag.get("MeguXpUsed") {
            let list = entries.list()?;
            for entry in list {
                if !matches!(entry, Tag::Compound(_)) {
                    return None;
                }
                let key = nbt_int_val(entry.get("k")?)? as u64;
                let count = u32::try_from(nbt_int_val(entry.get("count")?)?).ok()?;
                let xp_per = entry
                    .get("xp")
                    .and_then(|value| match value {
                        Tag::Float(bits) => Some(f32::from_bits(*bits)),
                        Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
                        other => nbt_int_val(other).map(|n| n as f32),
                    })
                    .filter(|value| value.is_finite())?;
                xp_used.push((key, count, xp_per));
            }
        }
        Some(Self {
            kind,
            furnace: Furnace {
                input,
                fuel,
                output,
                burn_left,
                lit_duration,
                progress,
                cook_total,
                dirty: false,
                xp,
                recipe_cache: CachedLookup::default(),
                fuel_cache: CachedLookup::default(),
            },
            xp_used,
        })
    }

    fn encode_payload(&self) -> Tag {
        let f = &self.furnace;
        let mut slots = SlotMap::default();
        for (slot, stack) in [(0i16, &f.input), (1, &f.fuel), (2, &f.output)] {
            if stack.1 > 0 {
                slots.insert(slot, stack.clone());
            }
        }
        let mut fields = BlockEntityNbtFields::new();
        block_entity_put(&mut fields, "Items", stacks_to_items_nbt(&slots));
        block_entity_put(&mut fields, "BurnTime", Tag::Short(clamp_i16(f.burn_left)));
        block_entity_put(&mut fields, "CookTime", Tag::Short(clamp_i16(f.progress)));
        block_entity_put(
            &mut fields,
            "CookTimeTotal",
            Tag::Short(clamp_i16(f.cook_total)),
        );
        if f.xp > 0.0 {
            block_entity_put(&mut fields, "Xp", Tag::Float(f.xp.to_bits()));
        }
        if !self.xp_used.is_empty() {
            let entries = self
                .xp_used
                .iter()
                .map(|&(key, count, xp)| {
                    block_entity_compound([
                        ("k", Tag::Long(key as i64)),
                        ("count", Tag::Int(count as i32)),
                        ("xp", Tag::Float(xp.to_bits())),
                    ])
                })
                .collect();
            block_entity_put(&mut fields, "MeguXpUsed", block_entity_list(10, entries));
        }
        Tag::Compound(fields)
    }
}

/// One sign block entity: both `SignText` sides plus the dye/glow/wax metadata
/// that legacy storage split between `SIGNS` (lines) and `SIGN_META`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UnifiedSignBe {
    pub(crate) hanging: bool,
    pub(crate) front_lines: SignLines,
    pub(crate) back_lines: SignLines,
    pub(crate) meta: SignBlockMeta,
}

impl UnifiedSignBe {
    pub(crate) fn is_empty_default(&self) -> bool {
        self.front_lines.iter().all(String::is_empty)
            && self.back_lines.iter().all(String::is_empty)
            && sign_meta_is_default(&self.meta)
    }

    fn decode_payload(tag: &Tag, hanging: bool) -> Option<Self> {
        let mut sign = Self {
            hanging,
            ..Self::default()
        };
        for (name, is_front) in [("front_text", true), ("back_text", false)] {
            let Some((lines, meta)) = sign_side_from_nbt(tag, name) else {
                continue;
            };
            if is_front {
                sign.front_lines = lines;
                sign.meta.front = meta;
            } else {
                sign.back_lines = lines;
                sign.meta.back = meta;
            }
        }
        if let Some(waxed) = tag.get("is_waxed") {
            sign.meta.is_waxed = nbt_int_val(waxed)? != 0;
        }
        Some(sign)
    }

    fn encode_payload(&self) -> Tag {
        let mut fields = BlockEntityNbtFields::new();
        block_entity_put(
            &mut fields,
            "front_text",
            sign_side_tag(
                &self.front_lines,
                &self.meta.front.color,
                self.meta.front.has_glowing_text,
            ),
        );
        block_entity_put(
            &mut fields,
            "back_text",
            sign_side_tag(
                &self.back_lines,
                &self.meta.back.color,
                self.meta.back.has_glowing_text,
            ),
        );
        block_entity_put(
            &mut fields,
            "is_waxed",
            Tag::Byte(i8::from(self.meta.is_waxed)),
        );
        Tag::Compound(fields)
    }
}

fn sign_side_tag(lines: &SignLines, color: &str, has_glowing_text: bool) -> Tag {
    let messages = lines
        .iter()
        .map(|line| block_entity_string(&json_text(line)))
        .collect();
    let mut fields = BlockEntityNbtFields::new();
    block_entity_put(&mut fields, "color", block_entity_string(color));
    block_entity_put(
        &mut fields,
        "has_glowing_text",
        Tag::Byte(i8::from(has_glowing_text)),
    );
    block_entity_put(&mut fields, "messages", block_entity_list(8, messages));
    Tag::Compound(fields)
}

/// One brewing stand: the five live menu slot stacks plus the live
/// `BrewingStand` state (`BrewTime`/`Fuel`/active ingredient).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnifiedBrewingBe {
    pub(crate) menu: BrewingMenu,
    pub(crate) stand: BrewingStand,
}

impl UnifiedBrewingBe {
    fn stand_from_slots(slots: &[Stack; 5], brew_time: u16, fuel: u8) -> BrewingStand {
        let bottles: [Option<BrewingPotion>; 3] = std::array::from_fn(|index| {
            let stack = &slots[index];
            (stack.1 > 0).then(|| live_potion_stack(stack)).flatten()
        });
        let ingredient: Option<(BrewingIngredient, u8)> = if slots[3].1 > 0 {
            item_to_name(slots[3].0)
                .and_then(BrewingIngredient::from_item)
                .map(|item| (item, slots[3].1))
        } else {
            None
        };
        let active_ingredient: Option<BrewingIngredient> = if brew_time > 0 {
            ingredient.map(|(item, _)| item)
        } else {
            None
        };
        BrewingStand {
            bottles,
            ingredient,
            blaze_powder: slots[4].1,
            fuel,
            brew_time,
            active_ingredient,
        }
    }

    pub(crate) fn tick(&mut self) -> (bool, bool, bool) {
        let [first, second, third, ingredient, powder] = &mut self.menu.slots;
        self.stand.bottles = [first, second, third].map(|stack| live_potion_stack(stack));
        self.stand.ingredient = item_to_name(ingredient.0)
            .and_then(BrewingIngredient::from_item)
            .map(|item| (item, ingredient.1));
        self.stand.blaze_powder = powder.1;
        let before = (self.stand.brew_time, self.stand.fuel, powder.1);
        let tick = self.stand.tick();
        consume_menu_stack(powder, powder.1 - self.stand.blaze_powder);
        let mut slots_changed = before.2 != powder.1;
        let mut eject = false;
        if let BrewingTick::Completed {
            ejected_glass_bottle,
        } = tick
        {
            for (stack, potion) in self.menu.slots[..3].iter_mut().zip(self.stand.bottles) {
                if let Some(potion) = potion.filter(|p| Some(*p) != live_potion_stack(stack)) {
                    update_live_potion(stack, potion);
                }
            }
            let ingredient = &mut self.menu.slots[3];
            consume_menu_stack(ingredient, 1);
            if self
                .stand
                .ingredient
                .is_some_and(|(item, _)| item == BrewingIngredient::GlassBottle)
            {
                if let Some(glass) = cached_item_id!("glass_bottle") {
                    *ingredient = (glass, 1, Vec::new());
                }
            }
            slots_changed = true;
            eject = ejected_glass_bottle;
        }
        let properties_changed = (before.0, before.1) != (self.stand.brew_time, self.stand.fuel);
        (slots_changed, properties_changed, eject)
    }

    fn decode_payload(tag: &Tag) -> Option<Self> {
        let slots = match tag.get("Items") {
            None => SlotMap::default(),
            Some(items) => items_nbt_to_stacks(items).ok()?,
        };
        let mut merged: [Stack; 5] = std::array::from_fn(|_| (0, 0, Vec::new()));
        for (slot, stack) in slots {
            let index = usize::try_from(slot).ok()?;
            if let Some(target) = merged.get_mut(index) {
                *target = stack;
            }
        }
        let brew_time = u16::try_from(be_num(tag, "BrewTime", 0)?).ok()?;
        let fuel = u8::try_from(be_num(tag, "Fuel", 0)?).ok()?;
        let stand = Self::stand_from_slots(&merged, brew_time, fuel);
        Some(Self {
            menu: BrewingMenu { slots: merged },
            stand,
        })
    }

    fn encode_payload(&self) -> Tag {
        let mut slots = SlotMap::default();
        for (index, stack) in self.menu.slots.iter().enumerate() {
            if stack.1 > 0 {
                slots.insert(index as i16, stack.clone());
            }
        }
        let mut fields = BlockEntityNbtFields::new();
        block_entity_put(&mut fields, "Items", stacks_to_items_nbt(&slots));
        block_entity_put(&mut fields, "BrewTime", Tag::Short(self.stand.brew_time as i16));
        block_entity_put(&mut fields, "Fuel", Tag::Byte(self.stand.fuel as i8));
        Tag::Compound(fields)
    }
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// One lectern block entity: the vanilla `Lectern` state plus the runtime
/// page-turn pulse deadline (not persisted in NBT).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnifiedLecternBe {
    pub(crate) lectern: Lectern,
    pub(crate) pulse_end: Option<i64>,
}

/// One crafter block entity: the boxed vanilla `Crafter` state plus the runtime
/// 4-tick craft scheduling deadline (not persisted in NBT).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnifiedCrafterBe {
    pub(crate) crafter: Box<Crafter>,
    pub(crate) craft_due: Option<i64>,
}

// ---------- Unified BlockEntity enum ----------

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BlockEntity {
    Container(UnifiedContainerBe),
    Furnace(UnifiedFurnaceBe),
    Sign(UnifiedSignBe),
    BrewingStand(UnifiedBrewingBe),
    Crafter(UnifiedCrafterBe),
    Campfire(Campfire),
    Jukebox(Jukebox),
    MobSpawner(MobSpawnerBlockEntity),
    Lectern(UnifiedLecternBe),
    ChiseledBookshelf(ChiseledBookshelf),
    DecoratedPot(DecoratedPot),
    Beacon(Beacon),
    Conduit(ConduitState),
    Beehive(BeehiveState),
    Banner(Banner),
    Skull(Skull),
    Brushable(Brushable),
    TrialSpawner(TrialSpawner),
    Vault(Vault),
    Jigsaw(JigsawBlock),
    StructureBlock(StructureBlock),
    CommandBlock(CommandBlockRecord),
    Bell(BellBlockEntity),
    SculkCatalyst(SculkCatalystBlockEntity),
}

impl BlockEntity {
    pub(crate) fn vanilla_id(&self) -> &'static str {
        match self {
            Self::Container(container) => container.kind.vanilla_id(),
            Self::Furnace(furnace) => match furnace.kind {
                FurnaceBeKind::Furnace => "minecraft:furnace",
                FurnaceBeKind::BlastFurnace => "minecraft:blast_furnace",
                FurnaceBeKind::Smoker => "minecraft:smoker",
            },
            Self::Sign(sign) => {
                if sign.hanging {
                    "minecraft:hanging_sign"
                } else {
                    "minecraft:sign"
                }
            }
            Self::BrewingStand(_) => "minecraft:brewing_stand",
            Self::Crafter(_) => "minecraft:crafter",
            Self::Campfire(_) => "minecraft:campfire",
            Self::Jukebox(_) => "minecraft:jukebox",
            Self::MobSpawner(_) => "minecraft:mob_spawner",
            Self::Lectern(_) => "minecraft:lectern",
            Self::ChiseledBookshelf(_) => "minecraft:chiseled_bookshelf",
            Self::DecoratedPot(_) => "minecraft:decorated_pot",
            Self::Beacon(_) => "minecraft:beacon",
            Self::Conduit(_) => "minecraft:conduit",
            Self::Beehive(_) => "minecraft:beehive",
            Self::Banner(_) => "minecraft:banner",
            Self::Skull(_) => "minecraft:skull",
            Self::Brushable(_) => "minecraft:brushable_block",
            Self::TrialSpawner(_) => "minecraft:trial_spawner",
            Self::Vault(_) => "minecraft:vault",
            Self::Jigsaw(_) => "minecraft:jigsaw",
            Self::StructureBlock(_) => "minecraft:structure_block",
            Self::CommandBlock(_) => "minecraft:command_block",
            Self::Bell(_) => "minecraft:bell",
            Self::SculkCatalyst(_) => "minecraft:sculk_catalyst",
        }
    }

    pub(crate) fn to_payload_nbt(&self) -> Tag {
        match self {
            Self::Container(container) => container.encode_payload(),
            Self::Furnace(furnace) => furnace.encode_payload(),
            Self::Sign(sign) => sign.encode_payload(),
            Self::BrewingStand(stand) => stand.encode_payload(),
            Self::Crafter(be) => be.crafter.to_nbt(),
            Self::Campfire(be) => be.to_nbt(),
            Self::Jukebox(be) => be.to_nbt(),
            Self::MobSpawner(be) => be.to_nbt(),
            Self::Lectern(be) => be.lectern.to_nbt(),
            Self::ChiseledBookshelf(be) => be.to_nbt(),
            Self::DecoratedPot(be) => be.to_nbt(),
            Self::Beacon(be) => be.to_nbt(),
            Self::Conduit(be) => be.to_nbt(),
            Self::Beehive(be) => be.to_nbt(),
            Self::Banner(be) => be.to_nbt(),
            Self::Skull(be) => be.to_nbt(),
            Self::Brushable(be) => be.to_nbt(),
            Self::TrialSpawner(be) => be.to_nbt(),
            Self::Vault(be) => vault_encode_payload(be),
            Self::Jigsaw(be) => be.to_nbt(),
            Self::StructureBlock(be) => be.to_nbt(),
            Self::CommandBlock(be) => command_block_encode_payload(be),
            Self::Bell(be) => bell_encode_payload(be),
            Self::SculkCatalyst(be) => sculk_catalyst_encode_payload(be),
        }
    }

    pub(crate) fn to_anvil_nbt(&self, x: i32, y: i32, z: i32) -> Tag {
        be_with_header(self.vanilla_id(), x, y, z, self.to_payload_nbt())
    }

    pub(crate) fn load_live(reg: &BReg, state: u32, id: &str, tag: &Tag) -> Option<Self> {
        Some(match live_block_entity_family(id)? {
            LiveBlockEntityFamily::Beacon => Self::Beacon(Beacon::from_nbt(tag)),
            LiveBlockEntityFamily::Campfire => Self::Campfire(Campfire::from_nbt(tag)),
            LiveBlockEntityFamily::Lectern => Self::Lectern(UnifiedLecternBe {
                lectern: Lectern::from_nbt(tag),
                pulse_end: None,
            }),
            LiveBlockEntityFamily::ChiseledBookshelf => {
                Self::ChiseledBookshelf(ChiseledBookshelf::from_nbt(tag))
            }
            LiveBlockEntityFamily::DecoratedPot => Self::DecoratedPot(DecoratedPot::from_nbt(tag)),
            LiveBlockEntityFamily::Crafter => Self::Crafter(UnifiedCrafterBe {
                crafter: Box::new(Crafter::from_nbt(tag)),
                craft_due: None,
            }),
            LiveBlockEntityFamily::Jukebox => {
                Self::Jukebox(Jukebox::from_nbt(tag, jukebox_song_for))
            }
            LiveBlockEntityFamily::Banner => Self::Banner(Banner::from_nbt(tag)),
            LiveBlockEntityFamily::Skull => Self::Skull(Skull::from_nbt(tag)),
            LiveBlockEntityFamily::Brushable => Self::Brushable(Brushable::from_nbt(tag)),
            LiveBlockEntityFamily::TrialSpawner => Self::TrialSpawner(TrialSpawner::from_nbt(tag)),
            LiveBlockEntityFamily::Jigsaw => Self::Jigsaw(JigsawBlock::from_nbt(tag)),
            LiveBlockEntityFamily::StructureBlock => {
                if matches!(tag, Tag::End) {
                    let mut sb = StructureBlock::default();
                    if let Some(mode) = reg.get_prop(state, "mode") {
                        sb.mode = mode.to_ascii_uppercase();
                    }
                    Self::StructureBlock(sb)
                } else {
                    Self::StructureBlock(StructureBlock::from_nbt(tag))
                }
            }
            LiveBlockEntityFamily::Vault => {
                let phase = match reg.get_prop(state, "vault_state").as_deref() {
                    Some("active") => VaultPhase::Active,
                    Some("unlocking") => VaultPhase::Unlocking,
                    Some("ejecting") => VaultPhase::Ejecting,
                    _ => VaultPhase::Inactive,
                };
                let mut vault = Vault::from_nbt(tag, phase);
                if tag.get("config").is_none()
                    && reg.get_prop(state, "ominous").as_deref() == Some("true")
                {
                    vault.config.key_item = BlockEntityItem::new("ominous_trial_key", 1);
                    if let Ok(loot_table) =
                        ResourceLocation::parse("minecraft:chests/trial_chambers/reward_ominous")
                    {
                        vault.config.loot_table = loot_table;
                    }
                }
                Self::Vault(vault)
            }
        })
    }

    pub(crate) fn is_live_be_family(&self) -> bool {
        matches!(
            self,
            Self::Beacon(_)
                | Self::Campfire(_)
                | Self::Lectern(_)
                | Self::ChiseledBookshelf(_)
                | Self::DecoratedPot(_)
                | Self::Crafter(_)
                | Self::Jukebox(_)
                | Self::Banner(_)
                | Self::Skull(_)
                | Self::Brushable(_)
                | Self::TrialSpawner(_)
                | Self::Vault(_)
                | Self::Jigsaw(_)
                | Self::StructureBlock(_)
        )
    }

    pub(crate) fn from_anvil_nbt(tag: &Tag) -> Option<Self> {
        let Tag::Compound(_) = tag else {
            return None;
        };
        let raw_id = block_entity_str_field(tag, "id")?;
        let id = canonical_be_id(&raw_id);
        match id.as_str() {
            "minecraft:chest" => {
                UnifiedContainerBe::decode_payload(tag, ContainerBeKind::Chest).map(Self::Container)
            }
            "minecraft:trapped_chest" => {
                UnifiedContainerBe::decode_payload(tag, ContainerBeKind::TrappedChest)
                    .map(Self::Container)
            }
            "minecraft:barrel" => UnifiedContainerBe::decode_payload(tag, ContainerBeKind::Barrel)
                .map(Self::Container),
            "minecraft:dispenser" => {
                UnifiedContainerBe::decode_payload(tag, ContainerBeKind::Dispenser)
                    .map(Self::Container)
            }
            "minecraft:dropper" => {
                UnifiedContainerBe::decode_payload(tag, ContainerBeKind::Dropper)
                    .map(Self::Container)
            }
            "minecraft:hopper" => UnifiedContainerBe::decode_payload(tag, ContainerBeKind::Hopper)
                .map(Self::Container),
            "minecraft:shulker_box" => {
                UnifiedContainerBe::decode_payload(tag, ContainerBeKind::ShulkerBox)
                    .map(Self::Container)
            }
            "minecraft:furnace" => {
                UnifiedFurnaceBe::decode_payload(tag, FurnaceBeKind::Furnace).map(Self::Furnace)
            }
            "minecraft:blast_furnace" => {
                UnifiedFurnaceBe::decode_payload(tag, FurnaceBeKind::BlastFurnace)
                    .map(Self::Furnace)
            }
            "minecraft:smoker" => {
                UnifiedFurnaceBe::decode_payload(tag, FurnaceBeKind::Smoker).map(Self::Furnace)
            }
            "minecraft:sign" => UnifiedSignBe::decode_payload(tag, false).map(Self::Sign),
            "minecraft:hanging_sign" => UnifiedSignBe::decode_payload(tag, true).map(Self::Sign),
            "minecraft:brewing_stand" => {
                UnifiedBrewingBe::decode_payload(tag).map(Self::BrewingStand)
            }
            "minecraft:crafter" => Some(Self::Crafter(UnifiedCrafterBe {
                crafter: Box::new(Crafter::from_nbt(tag)),
                craft_due: None,
            })),
            "minecraft:campfire" => Some(Self::Campfire(Campfire::from_nbt(tag))),
            "minecraft:jukebox" => Some(Self::Jukebox(Jukebox::from_nbt(tag, jukebox_song_for))),
            "minecraft:mob_spawner" => MobSpawnerBlockEntity::from_nbt(tag).map(Self::MobSpawner),
            "minecraft:lectern" => Some(Self::Lectern(UnifiedLecternBe {
                lectern: Lectern::from_nbt(tag),
                pulse_end: None,
            })),
            "minecraft:chiseled_bookshelf" => {
                Some(Self::ChiseledBookshelf(ChiseledBookshelf::from_nbt(tag)))
            }
            "minecraft:decorated_pot" => Some(Self::DecoratedPot(DecoratedPot::from_nbt(tag))),
            "minecraft:beacon" => Some(Self::Beacon(Beacon::from_nbt(tag))),
            "minecraft:conduit" => ConduitState::from_nbt(tag).map(Self::Conduit),
            "minecraft:beehive" => BeehiveState::from_nbt(tag).map(Self::Beehive),
            "minecraft:banner" => Some(Self::Banner(Banner::from_nbt(tag))),
            "minecraft:skull" => Some(Self::Skull(Skull::from_nbt(tag))),
            "minecraft:brushable_block" => Some(Self::Brushable(Brushable::from_nbt(tag))),
            "minecraft:trial_spawner" => Some(Self::TrialSpawner(TrialSpawner::from_nbt(tag))),
            "minecraft:vault" => Some(Self::Vault(vault_decode_payload(tag))),
            "minecraft:jigsaw" => Some(Self::Jigsaw(JigsawBlock::from_nbt(tag))),
            "minecraft:structure_block" => {
                Some(Self::StructureBlock(StructureBlock::from_nbt(tag)))
            }
            "minecraft:command_block" => {
                Some(Self::CommandBlock(command_block_decode_payload(tag)))
            }
            "minecraft:bell" => Some(Self::Bell(bell_decode_payload(tag)?)),
            "minecraft:sculk_catalyst" => {
                Some(Self::SculkCatalyst(sculk_catalyst_decode_payload(tag)?))
            }
            other => {
                let _ = other;
                None
            }
        }
    }

    pub(crate) fn is_world_be_family(&self) -> bool {
        matches!(
            self,
            Self::BrewingStand(_)
                | Self::Crafter(_)
                | Self::Campfire(_)
                | Self::Jukebox(_)
                | Self::MobSpawner(_)
                | Self::Lectern(_)
                | Self::ChiseledBookshelf(_)
                | Self::DecoratedPot(_)
                | Self::Beacon(_)
                | Self::Conduit(_)
                | Self::Beehive(_)
        )
    }

    pub(crate) fn break_spill_items(&self) -> Vec<Stack> {
        match self {
            Self::Container(container) => {
                let ContainerContents::Items(items) = &container.contents else {
                    return Vec::new();
                };
                let mut slots: Vec<(i16, Stack)> = items
                    .iter()
                    .filter(|(_, stack)| stack.1 > 0)
                    .map(|(&slot, stack)| (slot, stack.clone()))
                    .collect();
                slots.sort_by_key(|(slot, _)| *slot);
                slots.into_iter().map(|(_, stack)| stack).collect()
            }
            Self::Furnace(furnace) => {
                let f = &furnace.furnace;
                [f.input.clone(), f.fuel.clone(), f.output.clone()]
                    .into_iter()
                    .filter(|stack| stack.1 > 0)
                    .collect()
            }
            Self::BrewingStand(stand) => stand
                .menu
                .slots
                .iter()
                .filter(|stack| stack.1 > 0)
                .cloned()
                .collect(),
            Self::Campfire(campfire) => campfire
                .slots
                .iter()
                .flatten()
                .filter_map(BlockEntityItem::to_stack)
                .collect(),
            Self::ChiseledBookshelf(shelf) => shelf
                .slots
                .iter()
                .flatten()
                .filter_map(BlockEntityItem::to_stack)
                .collect(),
            Self::DecoratedPot(pot) => pot
                .item
                .as_ref()
                .and_then(BlockEntityItem::to_stack)
                .into_iter()
                .collect(),
            Self::Jukebox(jukebox) => jukebox
                .record
                .as_ref()
                .and_then(BlockEntityItem::to_stack)
                .into_iter()
                .collect(),
            Self::Lectern(lectern) => lectern
                .lectern
                .book
                .as_ref()
                .and_then(BlockEntityItem::to_stack)
                .into_iter()
                .collect(),
            Self::Crafter(crafter) => crafter
                .crafter
                .slots()
                .iter()
                .flatten()
                .filter_map(BlockEntityItem::to_stack)
                .collect(),
            Self::Sign(_)
            | Self::MobSpawner(_)
            | Self::Beacon(_)
            | Self::Conduit(_)
            | Self::Beehive(_)
            | Self::Banner(_)
            | Self::Skull(_)
            | Self::Brushable(_)
            | Self::TrialSpawner(_)
            | Self::Vault(_)
            | Self::Jigsaw(_)
            | Self::StructureBlock(_)
            | Self::CommandBlock(_)
            | Self::Bell(_)
            | Self::SculkCatalyst(_) => Vec::new(),
        }
    }

    pub(crate) fn break_stored_xp(&self) -> f32 {
        match self {
            Self::Furnace(furnace) => furnace.furnace.xp.max(0.0),
            Self::Container(_)
            | Self::Sign(_)
            | Self::BrewingStand(_)
            | Self::Crafter(_)
            | Self::Campfire(_)
            | Self::Jukebox(_)
            | Self::MobSpawner(_)
            | Self::Lectern(_)
            | Self::ChiseledBookshelf(_)
            | Self::DecoratedPot(_)
            | Self::Beacon(_)
            | Self::Conduit(_)
            | Self::Beehive(_)
            | Self::Banner(_)
            | Self::Skull(_)
            | Self::Brushable(_)
            | Self::TrialSpawner(_)
            | Self::Vault(_)
            | Self::Jigsaw(_)
            | Self::StructureBlock(_)
            | Self::CommandBlock(_)
            | Self::Bell(_)
            | Self::SculkCatalyst(_) => 0.0,
        }
    }
}

fn canonical_be_id(raw: &str) -> String {
    if raw.contains(':') {
        raw.to_string()
    } else {
        format!("minecraft:{raw}")
    }
}

fn be_with_header(id: &str, x: i32, y: i32, z: i32, payload: Tag) -> Tag {
    match payload {
        Tag::Compound(mut fields) => {
            block_entity_put(&mut fields, "id", block_entity_string(id));
            block_entity_put(&mut fields, "x", Tag::Int(x));
            block_entity_put(&mut fields, "y", Tag::Int(y));
            block_entity_put(&mut fields, "z", Tag::Int(z));
            Tag::Compound(fields)
        }
        other => other,
    }
}

// ---------- Command block / bell / sculk catalyst payload codecs ----------

fn command_mode_name(mode: CommandBlockMode) -> &'static str {
    match mode {
        CommandBlockMode::Sequence => "sequence",
        CommandBlockMode::Auto => "auto",
        CommandBlockMode::Redstone => "redstone",
    }
}

fn command_mode_from_name(name: &str) -> Option<CommandBlockMode> {
    match name {
        "sequence" => Some(CommandBlockMode::Sequence),
        "auto" => Some(CommandBlockMode::Auto),
        "redstone" => Some(CommandBlockMode::Redstone),
        other => {
            let _ = other;
            None
        }
    }
}

fn command_facing_name(facing: CommandBlockFacing) -> &'static str {
    match facing {
        CommandBlockFacing::Down => "down",
        CommandBlockFacing::Up => "up",
        CommandBlockFacing::North => "north",
        CommandBlockFacing::South => "south",
        CommandBlockFacing::West => "west",
        CommandBlockFacing::East => "east",
    }
}

fn command_facing_from_name(name: &str) -> Option<CommandBlockFacing> {
    match name {
        "down" => Some(CommandBlockFacing::Down),
        "up" => Some(CommandBlockFacing::Up),
        "north" => Some(CommandBlockFacing::North),
        "south" => Some(CommandBlockFacing::South),
        "west" => Some(CommandBlockFacing::West),
        "east" => Some(CommandBlockFacing::East),
        other => {
            let _ = other;
            None
        }
    }
}

fn command_block_encode_payload(record: &CommandBlockRecord) -> Tag {
    let mut fields = BlockEntityNbtFields::new();
    block_entity_put(&mut fields, "Command", block_entity_string(&record.command));
    block_entity_put(&mut fields, "SuccessCount", Tag::Int(record.success_count));
    block_entity_put(
        &mut fields,
        "TrackOutput",
        Tag::Byte(i8::from(record.track_output)),
    );
    if record.track_output && !record.last_output.is_empty() {
        block_entity_put(
            &mut fields,
            "LastOutput",
            block_entity_string(&json_text(&record.last_output)),
        );
    }
    block_entity_put(
        &mut fields,
        "UpdateLastExecution",
        Tag::Byte(i8::from(record.update_last_execution)),
    );
    if record.update_last_execution && record.last_execution > 0 {
        block_entity_put(
            &mut fields,
            "LastExecution",
            Tag::Long(record.last_execution),
        );
    }
    block_entity_put(&mut fields, "powered", Tag::Byte(i8::from(record.powered)));
    block_entity_put(
        &mut fields,
        "conditionMet",
        Tag::Byte(i8::from(record.condition_met)),
    );
    block_entity_put(&mut fields, "auto", Tag::Byte(i8::from(record.automatic)));
    // Blockstate/runtime fields the unified store also owns: write only when
    // they differ from `CommandBlockRecord::new` defaults so a default record
    // serialises to the pure vanilla key set.
    let defaults = CommandBlockRecord::new(DimId::Overworld, (0, 0, 0));
    if record.mode != defaults.mode {
        block_entity_put(
            &mut fields,
            "MeguMode",
            block_entity_string(command_mode_name(record.mode)),
        );
    }
    if record.facing != defaults.facing {
        block_entity_put(
            &mut fields,
            "MeguFacing",
            block_entity_string(command_facing_name(record.facing)),
        );
    }
    if record.conditional != defaults.conditional {
        block_entity_put(
            &mut fields,
            "MeguConditional",
            Tag::Byte(i8::from(record.conditional)),
        );
    }
    if record.prev_powered != defaults.prev_powered {
        block_entity_put(
            &mut fields,
            "MeguPrevPowered",
            Tag::Byte(i8::from(record.prev_powered)),
        );
    }
    Tag::Compound(fields)
}

fn command_block_decode_payload(tag: &Tag) -> CommandBlockRecord {
    let x = block_entity_int(tag, "x");
    let y = block_entity_int(tag, "y");
    let z = block_entity_int(tag, "z");
    let mut record = CommandBlockRecord::new(DimId::Overworld, (x, y, z));
    if let Some(command) = block_entity_str_field(tag, "Command") {
        record.command = command;
    }
    record.success_count = block_entity_int(tag, "SuccessCount");
    if let Some(value) = tag.get("TrackOutput").and_then(nbt_int_val) {
        record.track_output = value != 0;
    }
    record.last_output = if record.track_output {
        block_entity_str_field(tag, "LastOutput")
            .map(|raw| sign_message_text(&raw))
            .unwrap_or_default()
    } else {
        String::new()
    };
    if let Some(value) = tag.get("UpdateLastExecution").and_then(nbt_int_val) {
        record.update_last_execution = value != 0;
    }
    record.last_execution = if record.update_last_execution {
        tag.get("LastExecution").and_then(nbt_int_val).unwrap_or(-1)
    } else {
        -1
    };
    if let Some(value) = tag.get("powered").and_then(nbt_int_val) {
        record.powered = value != 0;
    }
    if let Some(value) = tag.get("conditionMet").and_then(nbt_int_val) {
        record.condition_met = value != 0;
    }
    if let Some(value) = tag.get("auto").and_then(nbt_int_val) {
        record.automatic = value != 0;
    }
    if let Some(mode) = block_entity_str_field(tag, "MeguMode")
        .as_deref()
        .and_then(command_mode_from_name)
    {
        record.mode = mode;
    }
    if let Some(facing) = block_entity_str_field(tag, "MeguFacing")
        .as_deref()
        .and_then(command_facing_from_name)
    {
        record.facing = facing;
    }
    if let Some(value) = tag.get("MeguConditional").and_then(nbt_int_val) {
        record.conditional = value != 0;
    }
    if let Some(value) = tag.get("MeguPrevPowered").and_then(nbt_int_val) {
        record.prev_powered = value != 0;
    }
    record
}

fn bell_encode_payload(bell: &BellBlockEntity) -> Tag {
    let mut fields = BlockEntityNbtFields::new();
    block_entity_put(&mut fields, "ticks", Tag::Int(bell.ticks as i32));
    block_entity_put(&mut fields, "shaking", Tag::Byte(i8::from(bell.shaking)));
    block_entity_put(
        &mut fields,
        "resonating",
        Tag::Byte(i8::from(bell.resonating)),
    );
    block_entity_put(
        &mut fields,
        "resonation_ticks",
        Tag::Int(bell.resonation_ticks as i32),
    );
    Tag::Compound(fields)
}

fn bell_decode_payload(tag: &Tag) -> Option<BellBlockEntity> {
    Some(BellBlockEntity {
        ticks: u32::try_from(be_num(tag, "ticks", 0)?).ok()?,
        shaking: be_num(tag, "shaking", 0)? != 0,
        resonating: be_num(tag, "resonating", 0)? != 0,
        resonation_ticks: u32::try_from(be_num(tag, "resonation_ticks", 0)?).ok()?,
    })
}

fn sculk_catalyst_encode_payload(catalyst: &SculkCatalystBlockEntity) -> Tag {
    let mut fields = BlockEntityNbtFields::new();
    if catalyst.bloom_ticks != 0 {
        block_entity_put(
            &mut fields,
            "bloom_ticks",
            Tag::Int(catalyst.bloom_ticks as i32),
        );
    }
    let cursors = catalyst
        .cursors
        .iter()
        .map(|cursor| {
            block_entity_compound([
                (
                    "pos",
                    Tag::IntArray(vec![cursor.pos.0, cursor.pos.1, cursor.pos.2]),
                ),
                ("charge", Tag::Int(cursor.charge as i32)),
                ("update_delay", Tag::Int(cursor.update_delay as i32)),
            ])
        })
        .collect();
    block_entity_put(&mut fields, "cursors", block_entity_list(10, cursors));
    Tag::Compound(fields)
}

fn sculk_catalyst_decode_payload(tag: &Tag) -> Option<SculkCatalystBlockEntity> {
    let bloom_ticks = u32::try_from(be_num(tag, "bloom_ticks", 0)?).ok()?;
    let mut cursors = Vec::new();
    if let Some(entries) = tag.get("cursors") {
        let list = entries.list()?;
        for entry in list {
            if !matches!(entry, Tag::Compound(_)) {
                return None;
            }
            let Tag::IntArray(pos) = entry.get("pos")? else {
                return None;
            };
            if pos.len() != 3 {
                return None;
            }
            cursors.push(SculkChargeCursor {
                pos: (pos[0], pos[1], pos[2]),
                charge: u32::try_from(nbt_int_val(entry.get("charge")?)?).ok()?,
                update_delay: u32::try_from(nbt_int_val(entry.get("update_delay")?)?).ok()?,
            });
        }
    }
    Some(SculkCatalystBlockEntity {
        bloom_ticks,
        cursors,
    })
}

fn vault_encode_payload(vault: &Vault) -> Tag {
    let mut tag = vault.to_nbt();
    if vault.phase != VaultPhase::Inactive {
        if let Tag::Compound(fields) = &mut tag {
            let phase = match vault.phase {
                VaultPhase::Inactive => "inactive",
                VaultPhase::Active => "active",
                VaultPhase::Unlocking => "unlocking",
                VaultPhase::Ejecting => "ejecting",
            };
            block_entity_put(fields, "MeguVaultPhase", block_entity_string(phase));
        }
    }
    tag
}

fn vault_decode_payload(tag: &Tag) -> Vault {
    let phase = match block_entity_str_field(tag, "MeguVaultPhase").as_deref() {
        Some("active") => VaultPhase::Active,
        Some("unlocking") => VaultPhase::Unlocking,
        Some("ejecting") => VaultPhase::Ejecting,
        other => {
            let _ = other;
            VaultPhase::Inactive
        }
    };
    Vault::from_nbt(tag, phase)
}

// ---------- BlockEntityStore ----------

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RetiredBlockEntity {
    pub(crate) entity: BlockEntity,
    pub(crate) spill_items: Vec<Stack>,
    pub(crate) stored_xp: f32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BlockEntityStore {
    entries: HashMap<DimBlockPos, BlockEntity>,
    /// Live block-container inventories stored out-of-line from `BlockEntity`
    /// so every chest/barrel/hopper avoids giant-enum padding and hot tick
    /// loops skip static storage. Mutually exclusive with `entries` at any
    /// `pos` (including `ContainerContents::PendingLoot`), indexed together in
    /// `chunk_index`.
    containers: HashMap<DimBlockPos, (ContainerBeKind, SlotMap)>,
    /// Optional owning block id for entries materialized through `at()` /
    /// `insert_with_block()`. Same-block property writes preserve the entry;
    /// block-identity changes evict it on sight or during `discover()`.
    block_ids: HashMap<DimBlockPos, i32>,
    /// `entries` + `containers` positions bucketed by chunk.
    chunk_index: HashMap<DimChunkKey, Vec<DimBlockPos>>,
    chunk_versions: HashMap<DimChunkKey, u64>,
    scanned_at: u64,
    version: u64,
}

impl BlockEntityStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len() + self.containers.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.containers.is_empty()
    }

    pub(crate) fn get(&self, pos: DimBlockPos) -> Option<&BlockEntity> {
        self.entries.get(&pos)
    }

    pub(crate) fn block_id_of(&self, pos: DimBlockPos) -> Option<i32> {
        self.block_ids.get(&pos).copied()
    }

    pub(crate) fn get_mut(&mut self, pos: DimBlockPos) -> Option<&mut BlockEntity> {
        if self.entries.contains_key(&pos) {
            self.version = self.version.wrapping_add(1);
            self.entries.get_mut(&pos)
        } else {
            None
        }
    }

    fn take_any(&mut self, pos: DimBlockPos) -> Option<BlockEntity> {
        self.entries.remove(&pos).or_else(|| {
            self.containers.remove(&pos).map(|(kind, items)| {
                BlockEntity::Container(UnifiedContainerBe {
                    kind,
                    contents: ContainerContents::Items(items),
                })
            })
        })
    }

    pub(crate) fn insert(&mut self, pos: DimBlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.block_ids.remove(&pos);
        let previous = self.take_any(pos);
        match entity {
            BlockEntity::Container(UnifiedContainerBe {
                kind,
                contents: ContainerContents::Items(items),
            }) => {
                self.containers.insert(pos, (kind, items));
            }
            other => {
                self.entries.insert(pos, other);
            }
        }
        self.index_add(pos);
        self.version = self.version.wrapping_add(1);
        previous
    }

    pub(crate) fn insert_with_block(
        &mut self,
        pos: DimBlockPos,
        block_id: i32,
        entity: BlockEntity,
    ) -> Option<BlockEntity> {
        let previous = self.insert(pos, entity);
        if block_id != 0 {
            self.block_ids.insert(pos, block_id);
        }
        previous
    }

    pub(crate) fn remove(&mut self, pos: DimBlockPos) -> Option<BlockEntity> {
        let removed = self.take_any(pos)?;
        self.block_ids.remove(&pos);
        self.index_drop(pos);
        self.version = self.version.wrapping_add(1);
        Some(removed)
    }

    pub(crate) fn drop_chunk_version(&mut self, dim: DimId, cx: i32, cz: i32) {
        self.chunk_versions.remove(&(dim, cx, cz));
    }

    pub(crate) fn at(&mut self, reg: &BReg, key: DimBlockPos, state: u32) -> Option<&mut BlockEntity> {
        let block = reg.block_id_of(state)?;
        let id = live_block_entity_id(reg.name_of(state))?;
        let stale = match self.entries.get(&key) {
            Some(existing) => {
                existing.vanilla_id() != id
                    || self.block_ids.get(&key).is_some_and(|&stored| stored != block)
            }
            None => false,
        };
        if stale {
            self.remove(key);
        }
        if !self.entries.contains_key(&key) {
            let entity = BlockEntity::load_live(reg, state, id, &Tag::End)?;
            self.insert_with_block(key, block, entity);
        } else {
            self.block_ids.entry(key).or_insert(block);
        }
        self.version = self.version.wrapping_add(1);
        self.entries.get_mut(&key)
    }

    pub(crate) fn discover(&mut self, reg: &BReg) {
        let sequence = CHUNK_VERSION_SEQ.load(Ordering::Relaxed);
        if self.scanned_at == sequence {
            return;
        }
        let first_scan = self.scanned_at == 0;
        self.scanned_at = sequence;
        let mut changed = chunk_versions()
            .lock_unpoison()
            .iter()
            .filter_map(|(&key, &version)| {
                (self.chunk_versions.insert(key, version) != Some(version)).then_some(key)
            })
            .collect::<HashSet<_>>();
        let placements = {
            let edits = world().read_all();
            if first_scan {
                changed.extend(edits.keys().copied());
            }
            let mut placements = Vec::new();
            for &(dim, cx, cz) in &changed {
                let Some(cells) = edits.get(&(dim, cx, cz)) else {
                    continue;
                };
                placements.extend(cells.iter().filter_map(|(&index, &state)| {
                    live_block_entity_id(reg.name_of(state))?;
                    let key = (
                        dim,
                        (cx << 4) + (index & 15) as i32,
                        MIN_Y + (index >> 8) as i32,
                        (cz << 4) + ((index >> 4) & 15) as i32,
                    );
                    Some((key, state))
                }));
            }
            placements
        };
        let mut drop_positions = Vec::new();
        for (&pos @ (dim, x, y, z), entity) in &self.entries {
            if !entity.is_live_be_family() || !changed.contains(&(dim, x >> 4, z >> 4)) {
                continue;
            }
            if let Some(&tracked_block) = self.block_ids.get(&pos) {
                if reg.block_id_of(block_at_dim(dim, x, y, z)) != Some(tracked_block) {
                    drop_positions.push(pos);
                }
            }
        }
        for pos in drop_positions {
            self.remove(pos);
        }
        for (key, state) in placements {
            self.at(reg, key, state);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&DimBlockPos, &BlockEntity)> {
        self.entries.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (&DimBlockPos, &mut BlockEntity)> {
        if !self.entries.is_empty() {
            self.version = self.version.wrapping_add(1);
        }
        self.entries.iter_mut()
    }

    pub(crate) fn chunk_keys(&self) -> impl Iterator<Item = DimChunkKey> + '_ {
        self.chunk_index.keys().copied()
    }

    pub(crate) fn has_in_chunk(&self, dim: DimId, cx: i32, cz: i32) -> bool {
        self.chunk_index
            .get(&(dim, cx, cz))
            .is_some_and(|positions| !positions.is_empty())
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&DimBlockPos, &mut BlockEntity) -> bool) {
        let before = self.entries.len();
        let mut removed = Vec::new();
        self.entries.retain(|pos, entity| {
            if keep(pos, entity) {
                true
            } else {
                removed.push(*pos);
                false
            }
        });
        if self.entries.len() != before {
            for pos in removed {
                self.block_ids.remove(&pos);
                self.index_drop(pos);
            }
            self.version = self.version.wrapping_add(1);
        }
    }

    pub(crate) fn iter_in_chunk(
        &self,
        dim: DimId,
        cx: i32,
        cz: i32,
    ) -> impl Iterator<Item = (DimBlockPos, &BlockEntity)> + '_ {
        self.chunk_index
            .get(&(dim, cx, cz))
            .into_iter()
            .flatten()
            .filter_map(move |&pos| self.entries.get(&pos).map(|entity| (pos, entity)))
    }

    pub(crate) fn iter_containers_in_chunk(
        &self,
        dim: DimId,
        cx: i32,
        cz: i32,
    ) -> impl Iterator<Item = (DimBlockPos, ContainerBeKind, &SlotMap)> + '_ {
        self.chunk_index
            .get(&(dim, cx, cz))
            .into_iter()
            .flatten()
            .filter_map(move |&pos| {
                self.containers
                    .get(&pos)
                    .map(|(kind, items)| (pos, *kind, items))
            })
    }

    pub(crate) fn remove_chunk(
        &mut self,
        dim: DimId,
        cx: i32,
        cz: i32,
    ) -> Vec<(DimBlockPos, BlockEntity)> {
        let Some(positions) = self.chunk_index.remove(&(dim, cx, cz)) else {
            return Vec::new();
        };
        let mut removed = Vec::with_capacity(positions.len());
        for pos in positions {
            self.block_ids.remove(&pos);
            if let Some(entity) = self.take_any(pos) {
                removed.push((pos, entity));
            }
        }
        if !removed.is_empty() {
            self.version = self.version.wrapping_add(1);
        }
        removed
    }

    pub(crate) fn clear(&mut self) {
        if !self.entries.is_empty()
            || !self.containers.is_empty()
            || !self.chunk_index.is_empty()
            || !self.block_ids.is_empty()
        {
            self.entries.clear();
            self.containers.clear();
            self.block_ids.clear();
            self.chunk_index.clear();
            self.chunk_versions.clear();
            self.scanned_at = 0;
            self.version = self.version.wrapping_add(1);
        }
    }

    pub(crate) fn reconcile_world_entity(
        &mut self,
        pos: DimBlockPos,
        default: Option<BlockEntity>,
    ) -> Option<BlockEntity> {
        use std::mem::discriminant;
        match (self.entries.get(&pos), default) {
            (None, Some(default)) => {
                self.insert(pos, default);
                None
            }
            (Some(existing), Some(default))
                if discriminant(existing) != discriminant(&default) =>
            {
                self.insert(pos, default)
            }
            (Some(existing), None) if existing.is_world_be_family() => self.remove(pos),
            _ => None,
        }
    }

    pub(crate) fn reconcile_bell(&mut self, pos: DimBlockPos, present: bool) {
        let is_bell = matches!(self.entries.get(&pos), Some(BlockEntity::Bell(_)));
        if present && !is_bell { self.insert(pos, BlockEntity::Bell(BellBlockEntity::default())); }
        else if !present && is_bell { self.remove(pos); }
    }

    pub(crate) fn with_bell_mut(&mut self, pos: DimBlockPos, f: impl FnOnce(&mut BellBlockEntity)) {
        self.reconcile_bell(pos, true);
        if let Some(BlockEntity::Bell(bell)) = self.entries.get_mut(&pos) { f(bell); }
    }

    pub(crate) fn reconcile_sculk_catalyst(&mut self, pos: DimBlockPos, present: bool) {
        let is_cat = matches!(self.entries.get(&pos), Some(BlockEntity::SculkCatalyst(_)));
        if present && !is_cat { self.insert(pos, BlockEntity::SculkCatalyst(SculkCatalystBlockEntity::default())); }
        else if !present && is_cat { self.remove(pos); }
    }

    pub(crate) fn with_sculk_catalyst_mut(&mut self, pos: DimBlockPos, f: impl FnOnce(&mut SculkCatalystBlockEntity)) {
        self.reconcile_sculk_catalyst(pos, true);
        if let Some(BlockEntity::SculkCatalyst(catalyst)) = self.entries.get_mut(&pos) { f(catalyst); }
    }

    pub(crate) fn command_block(&self, pos: DimBlockPos) -> Option<&CommandBlockRecord> {
        match self.entries.get(&pos) { Some(BlockEntity::CommandBlock(rec)) => Some(rec), _ => None }
    }

    pub(crate) fn command_block_mut(&mut self, pos: DimBlockPos) -> Option<&mut CommandBlockRecord> {
        match self.entries.get_mut(&pos) { Some(BlockEntity::CommandBlock(rec)) => Some(rec), _ => None }
    }

    pub(crate) fn with_command_block_mut(&mut self, pos: DimBlockPos, f: impl FnOnce(&mut CommandBlockRecord)) {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::CommandBlock(_))) {
            self.insert(pos, BlockEntity::CommandBlock(CommandBlockRecord::new(pos.0, (pos.1, pos.2, pos.3))));
        }
        if let Some(BlockEntity::CommandBlock(rec)) = self.entries.get_mut(&pos) { f(rec); }
    }

    pub(crate) fn remove_command_block(&mut self, pos: DimBlockPos) -> Option<CommandBlockRecord> {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::CommandBlock(_))) { return None; }
        match self.remove(pos) { Some(BlockEntity::CommandBlock(rec)) => Some(rec), _ => None }
    }

    pub(crate) fn sign(&self, pos: DimBlockPos) -> Option<&UnifiedSignBe> {
        match self.entries.get(&pos) {
            Some(BlockEntity::Sign(sign)) => Some(sign),
            _ => None,
        }
    }

    pub(crate) fn with_sign_mut(
        &mut self,
        pos: DimBlockPos,
        hanging: bool,
        f: impl FnOnce(&mut UnifiedSignBe),
    ) {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::Sign(_))) {
            self.insert(
                pos,
                BlockEntity::Sign(UnifiedSignBe {
                    hanging,
                    ..UnifiedSignBe::default()
                }),
            );
        }
        let drop_empty = if let Some(BlockEntity::Sign(sign)) = self.entries.get_mut(&pos) {
            f(sign);
            sign.is_empty_default()
        } else {
            false
        };
        if drop_empty {
            self.remove(pos);
        }
    }

    pub(crate) fn remove_sign(&mut self, pos: DimBlockPos) -> Option<UnifiedSignBe> {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::Sign(_))) {
            return None;
        }
        match self.remove(pos) {
            Some(BlockEntity::Sign(sign)) => Some(sign),
            _ => None,
        }
    }

    pub(crate) fn signs_in_chunk(&self, dim: DimId, cx: i32, cz: i32) -> Vec<(DimBlockPos, UnifiedSignBe)> {
        self.iter_in_chunk(dim, cx, cz)
            .filter_map(|(pos, entity)| match entity {
                BlockEntity::Sign(sign) => Some((pos, sign.clone())),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn sign_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entity| matches!(entity, BlockEntity::Sign(_)))
            .count()
    }

    pub(crate) fn brewing_stand(&self, pos: DimBlockPos) -> Option<&UnifiedBrewingBe> {
        match self.entries.get(&pos) {
            Some(BlockEntity::BrewingStand(stand)) => Some(stand),
            _ => None,
        }
    }

    pub(crate) fn brewing_stand_mut(&mut self, pos: DimBlockPos) -> Option<&mut UnifiedBrewingBe> {
        match self.entries.get_mut(&pos) {
            Some(BlockEntity::BrewingStand(stand)) => Some(stand),
            _ => None,
        }
    }

    pub(crate) fn with_brewing_stand_mut<R>(
        &mut self,
        pos: DimBlockPos,
        f: impl FnOnce(&mut UnifiedBrewingBe) -> R,
    ) -> Option<R> {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::BrewingStand(_))) {
            self.insert(pos, BlockEntity::BrewingStand(UnifiedBrewingBe::default()));
        }
        match self.entries.get_mut(&pos) {
            Some(BlockEntity::BrewingStand(stand)) => Some(f(stand)),
            _ => None,
        }
    }

    pub(crate) fn furnace(&self, pos: DimBlockPos) -> Option<&Furnace> {
        match self.entries.get(&pos) {
            Some(BlockEntity::Furnace(entry)) => Some(&entry.furnace),
            _ => None,
        }
    }

    pub(crate) fn furnace_mut(&mut self, pos: DimBlockPos) -> Option<&mut Furnace> {
        match self.entries.get_mut(&pos) {
            Some(BlockEntity::Furnace(entry)) => Some(&mut entry.furnace),
            _ => None,
        }
    }

    pub(crate) fn furnace_entry(&self, pos: DimBlockPos) -> Option<&UnifiedFurnaceBe> {
        match self.entries.get(&pos) {
            Some(BlockEntity::Furnace(entry)) => Some(entry),
            _ => None,
        }
    }

    pub(crate) fn furnace_entry_mut(&mut self, pos: DimBlockPos) -> Option<&mut UnifiedFurnaceBe> {
        match self.entries.get_mut(&pos) {
            Some(BlockEntity::Furnace(entry)) => Some(entry),
            _ => None,
        }
    }

    pub(crate) fn with_furnace_entry_mut<R>(
        &mut self,
        pos: DimBlockPos,
        f: impl FnOnce(&mut UnifiedFurnaceBe) -> R,
    ) -> Option<R> {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::Furnace(_))) {
            self.insert(pos, BlockEntity::Furnace(UnifiedFurnaceBe::default()));
        }
        match self.entries.get_mut(&pos) {
            Some(BlockEntity::Furnace(entry)) => Some(f(entry)),
            _ => None,
        }
    }

    pub(crate) fn with_furnace_mut<R>(
        &mut self,
        pos: DimBlockPos,
        f: impl FnOnce(&mut Furnace) -> R,
    ) -> Option<R> {
        self.with_furnace_entry_mut(pos, |entry| f(&mut entry.furnace))
    }

    pub(crate) fn insert_furnace(&mut self, pos: DimBlockPos, furnace: Furnace) {
        self.insert(
            pos,
            BlockEntity::Furnace(UnifiedFurnaceBe {
                kind: FurnaceBeKind::Furnace,
                furnace,
                xp_used: Vec::new(),
            }),
        );
    }

    pub(crate) fn remove_furnace(&mut self, pos: DimBlockPos) -> Option<Furnace> {
        if !matches!(self.entries.get(&pos), Some(BlockEntity::Furnace(_))) {
            return None;
        }
        match self.remove(pos) {
            Some(BlockEntity::Furnace(entry)) => Some(entry.furnace),
            _ => None,
        }
    }

    pub(crate) fn furnace_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entity| matches!(entity, BlockEntity::Furnace(_)))
            .count()
    }

    pub(crate) fn container_items(&self, pos: DimBlockPos) -> Option<&SlotMap> {
        self.containers.get(&pos).map(|(_, items)| items)
    }

    pub(crate) fn container_items_mut(&mut self, pos: DimBlockPos) -> Option<&mut SlotMap> {
        let (_, items) = self.containers.get_mut(&pos)?;
        self.version = self.version.wrapping_add(1);
        Some(items)
    }

    pub(crate) fn container_items_or_insert(&mut self, pos: DimBlockPos) -> &mut SlotMap {
        self.container_items_or_insert_with_kind(pos, None)
    }
    pub(crate) fn container_items_or_insert_with_state(&mut self, pos: DimBlockPos, state: u32) -> &mut SlotMap {
        self.container_items_or_insert_with_kind(pos, Some(ContainerBeKind::from_block_state(state)))
    }
    fn container_items_or_insert_with_kind(&mut self, pos: DimBlockPos, kind: Option<ContainerBeKind>) -> &mut SlotMap {
        self.version = self.version.wrapping_add(1);
        let prev_kind = match self.entries.remove(&pos) {
            Some(BlockEntity::Container(existing)) => Some(existing.kind),
            _ => None,
        };
        if !self.containers.contains_key(&pos) {
            self.block_ids.remove(&pos);
            self.index_add(pos);
        }
        &mut self.containers.entry(pos).or_insert_with(|| {
            (prev_kind.or(kind).unwrap_or_else(|| ContainerBeKind::from_live_block(pos)), SlotMap::default())
        }).1
    }

    pub(crate) fn insert_container_items(&mut self, pos: DimBlockPos, items: SlotMap) -> Option<SlotMap> {
        let kind = ContainerBeKind::from_live_block(pos);
        match self.insert(pos, BlockEntity::Container(UnifiedContainerBe { kind, contents: ContainerContents::Items(items) })) {
            Some(BlockEntity::Container(UnifiedContainerBe { contents: ContainerContents::Items(prev), .. })) => Some(prev),
            _ => None,
        }
    }

    pub(crate) fn remove_container_items(&mut self, pos: DimBlockPos) -> Option<SlotMap> {
        let (_, items) = self.containers.remove(&pos)?;
        self.block_ids.remove(&pos);
        self.index_drop(pos);
        self.version = self.version.wrapping_add(1);
        Some(items)
    }

    pub(crate) fn set_pending_loot_with_state(&mut self, pos: DimBlockPos, state: u32, kind: crate::generation_payload::ContainerKind, table: String, seed: Option<i64>) {
        let be_kind = ContainerBeKind::from_block_state(state);
        self.insert(pos, BlockEntity::Container(UnifiedContainerBe { kind: be_kind, contents: ContainerContents::PendingLoot { kind, table, seed } }));
    }

    pub(crate) fn has_pending_loot(&self, pos: DimBlockPos) -> bool {
        matches!(self.entries.get(&pos), Some(BlockEntity::Container(UnifiedContainerBe { contents: ContainerContents::PendingLoot { .. }, .. })))
    }

    pub(crate) fn take_pending_loot(&mut self, pos: DimBlockPos) -> Option<(crate::generation_payload::ContainerKind, String, Option<i64>)> {
        if !self.has_pending_loot(pos) { return None; }
        match self.remove(pos) {
            Some(BlockEntity::Container(UnifiedContainerBe { contents: ContainerContents::PendingLoot { kind, table, seed }, .. })) => Some((kind, table, seed)),
            _ => None,
        }
    }

    pub(crate) fn container_count(&self) -> usize {
        self.containers.len()
    }

    pub(crate) fn retire_at(&mut self, pos: DimBlockPos) -> Option<RetiredBlockEntity> {
        let entity = self.remove(pos)?;
        let spill_items = entity.break_spill_items();
        let stored_xp = entity.break_stored_xp();
        Some(RetiredBlockEntity { entity, spill_items, stored_xp })
    }

    fn chunk_of(pos: DimBlockPos) -> DimChunkKey {
        (pos.0, pos.1.div_euclid(16), pos.3.div_euclid(16))
    }

    fn index_add(&mut self, pos: DimBlockPos) {
        let bucket = self.chunk_index.entry(Self::chunk_of(pos)).or_default();
        if !bucket.contains(&pos) {
            bucket.push(pos);
        }
    }

    fn index_drop(&mut self, pos: DimBlockPos) {
        let chunk = Self::chunk_of(pos);
        let Some(bucket) = self.chunk_index.get_mut(&chunk) else { return; };
        bucket.retain(|&indexed| indexed != pos);
        if bucket.is_empty() {
            self.chunk_index.remove(&chunk);
        }
    }
}

pub(crate) fn unified_block_entities() -> &'static std::sync::Mutex<BlockEntityStore> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<BlockEntityStore>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(BlockEntityStore::new()))
}

// Compile-time production reachability for the unified store surface.
fn block_entity_store_production_surface(store: &mut BlockEntityStore, pos: DimBlockPos) {
    let _ = (store.version(), store.len(), store.is_empty(), store.get(pos));
    let _ = store.get_mut(pos);
    let _ = (store.insert(pos, BlockEntity::Beacon(Beacon::default())), store.remove(pos));
    let _ = (store.iter().count(), store.iter_mut().count(), store.chunk_keys().count());
    let _ = (store.has_in_chunk(pos.0, 0, 0), store.iter_in_chunk(pos.0, 0, 0).count(), store.remove_chunk(pos.0, 0, 0));
    store.retain(|_, _| true);
    let _ = store.retire_at(pos).map(|RetiredBlockEntity { entity, spill_items, stored_xp }| (entity, spill_items, stored_xp));
    store.clear();
    let e = BlockEntity::Beacon(Beacon::default());
    let _ = (e.vanilla_id(), e.to_anvil_nbt(0, 0, 0), BlockEntity::from_anvil_nbt(&Tag::End), e.break_spill_items(), e.break_stored_xp());
}
const _: fn(&mut BlockEntityStore, DimBlockPos) = block_entity_store_production_surface;

// ---------- Tests ----------

#[cfg(test)]
mod block_entity_store_tests {
    use super::*;

    fn stack(name: &str, count: u8) -> Stack {
        (
            name_to_item(name).unwrap_or_else(|| panic!("item registry has {name}")),
            count,
            Vec::new(),
        )
    }

    fn roundtrip(entity: BlockEntity, pos: (i32, i32, i32)) -> BlockEntity {
        let nbt = entity.to_anvil_nbt(pos.0, pos.1, pos.2);
        let bytes = nbt::write_named(&NbtString::text("be"), &nbt).unwrap();
        let (_, decoded) = nbt::read_named(&bytes).unwrap();
        let restored = BlockEntity::from_anvil_nbt(&decoded).expect("unified block entity decodes");
        assert_eq!(
            decoded
                .get("id")
                .and_then(Tag::string)
                .and_then(|id| id.to_utf8().ok())
                .as_deref(),
            Some(entity.vanilla_id()),
            "vanilla id survives the header"
        );
        restored
    }

    fn sample_entities() -> Vec<BlockEntity> {
        let mut container_items = SlotMap::default();
        container_items.insert(0i16, stack("chest", 1));
        container_items.insert(5i16, stack("diamond", 12));
        let mut furnace = Furnace::empty();
        furnace.input = stack("iron_ore", 4);
        furnace.fuel = stack("coal", 2);
        furnace.output = stack("iron_ingot", 3);
        furnace.burn_left = 120;
        furnace.lit_duration = 1600;
        furnace.progress = 45;
        furnace.cook_total = 200;
        furnace.dirty = true;
        furnace.xp = 1.5;

        let mut sign_meta = SignBlockMeta::default();
        sign_meta.front.color = "red".to_string();
        sign_meta.front.has_glowing_text = true;
        sign_meta.back.color = "blue".to_string();
        sign_meta.is_waxed = true;

        let mut command = CommandBlockRecord::new(DimId::Overworld, (7, 8, 9));
        command.command = "say unified".to_string();
        command.track_output = true;
        command.last_output = "done".to_string();
        command.success_count = 1;
        command.condition_met = true;
        command.automatic = true;
        command.powered = true;
        command.last_execution = 42;

        let mut brewing_slots: [Stack; 5] = std::array::from_fn(|_| (0, 0, Vec::new()));
        brewing_slots[0] = stack("potion", 1);
        brewing_slots[3] = stack("nether_wart", 5);
        brewing_slots[4] = stack("blaze_powder", 2);

        let mut banner = Banner::default();
        banner.custom_name = Some("Megu Banner".to_string());

        let mut skull = Skull::default();
        skull.custom_name = Some("Megu Skull".to_string());

        let mut brushable = Brushable::default();
        brushable.item = BlockEntityItem::new("minecraft:diamond", 1);

        let mut jigsaw = JigsawBlock::default();
        jigsaw.name = "minecraft:test".to_string();
        jigsaw.target = "minecraft:test_target".to_string();

        let mut structure = StructureBlock::default();
        structure.name = "test:structure".to_string();
        structure.author = "megu".to_string();
        structure.size = (3, 4, 5);
        structure.seed = 99;

        vec![
            BlockEntity::Container(UnifiedContainerBe {
                kind: ContainerBeKind::Chest,
                contents: ContainerContents::Items(container_items),
            }),
            BlockEntity::Container(UnifiedContainerBe {
                kind: ContainerBeKind::Chest,
                contents: ContainerContents::PendingLoot {
                    kind: crate::generation_payload::ContainerKind::Chest,
                    table: "minecraft:chests/simple_dungeon".to_string(),
                    seed: Some(77),
                },
            }),
            BlockEntity::Container(UnifiedContainerBe {
                kind: ContainerBeKind::ShulkerBox,
                contents: ContainerContents::Items(SlotMap::default()),
            }),
            BlockEntity::Furnace(UnifiedFurnaceBe {
                kind: FurnaceBeKind::Furnace,
                furnace,
                xp_used: vec![(11, 2, 0.5)],
            }),
            BlockEntity::Sign(UnifiedSignBe {
                hanging: false,
                front_lines: [
                    "one".to_string(),
                    "two".to_string(),
                    "three".to_string(),
                    "four".to_string(),
                ],
                back_lines: Default::default(),
                meta: sign_meta,
            }),
            BlockEntity::BrewingStand(UnifiedBrewingBe {
                stand: UnifiedBrewingBe::stand_from_slots(&brewing_slots, 250, 7),
                menu: BrewingMenu { slots: brewing_slots },
            }),
            BlockEntity::Crafter({
                let mut crafter = Crafter::default();
                crafter.set_slot(0, BlockEntityItem::new("minecraft:stick", 3));
                crafter.set_slot(3, BlockEntityItem::new("minecraft:iron_ingot", 2));
                crafter.set_slot_disabled(4, true);
                crafter.triggered = true;
                UnifiedCrafterBe {
                    crafter: Box::new(crafter),
                    craft_due: None,
                }
            }),
            BlockEntity::Campfire(Campfire {
                slots: [
                    BlockEntityItem::new("minecraft:beef", 1),
                    None,
                    BlockEntityItem::new("minecraft:cod", 1),
                    None,
                ],
                cooking_times: [10, 0, 2, 0],
                cooking_total_times: [30, 0, 30, 0],
            }),
            BlockEntity::Jukebox({
                let mut jb = Jukebox::default();
                let mut disc = BlockEntityItem::new("minecraft:music_disc_cat", 1);
                jb.insert(&mut disc, jukebox_song_for);
                if let Some((ticks, _)) = &mut jb.playback {
                    *ticks = 33;
                }
                jb
            }),
            BlockEntity::MobSpawner(MobSpawnerBlockEntity {
                entity_id: "minecraft:zombie".to_string(),
                ..MobSpawnerBlockEntity::default()
            }),
            BlockEntity::Lectern({
                let mut book = BlockEntityItem::new("minecraft:written_book", 1).unwrap();
                book.components.insert(
                    NbtString::text("minecraft:written_book_content"),
                    block_entity_compound([(
                        "pages",
                        block_entity_list(8, (0..5).map(|i| block_entity_string(&format!("p{i}"))).collect()),
                    )]),
                );
                let mut lectern = Lectern::default();
                let mut held = Some(book);
                lectern.place(&mut held);
                lectern.set_page(2);
                UnifiedLecternBe {
                    lectern,
                    pulse_end: None,
                }
            }),
            BlockEntity::ChiseledBookshelf({
                let mut shelf = ChiseledBookshelf::default();
                let mut b0 = BlockEntityItem::new("minecraft:book", 1);
                let mut b2 = BlockEntityItem::new("minecraft:writable_book", 1);
                shelf.insert_book(0, &mut b0);
                shelf.insert_book(2, &mut b2);
                shelf
            }),
            BlockEntity::DecoratedPot(DecoratedPot {
                sherds: [
                    None,
                    ResourceLocation::parse("minecraft:archer_pottery_sherd").ok(),
                    ResourceLocation::parse("minecraft:prize_pottery_sherd").ok(),
                    None,
                ],
                item: BlockEntityItem::new("minecraft:diamond", 9),
                loot_table: None,
            }),
            BlockEntity::Beacon(Beacon {
                levels: 3,
                primary: Some(BeaconEffect::Haste),
                ..Beacon::default()
            }),
            BlockEntity::Conduit(ConduitState {
                active: true,
                hunting: false,
                frame_blocks: 24,
                target: Some("minecraft:zombie".to_string()),
            }),
            BlockEntity::Beehive(BeehiveState {
                occupants: vec![BeeOccupant {
                    entity_id: "minecraft:bee".to_string(),
                    min_occupation_ticks: 600,
                    ticks_in_hive: 12,
                    has_nectar: true,
                }],
                honey_level: 3,
            }),
            BlockEntity::Banner(banner),
            BlockEntity::Skull(skull),
            BlockEntity::Brushable(brushable),
            BlockEntity::TrialSpawner(TrialSpawner::default()),
            BlockEntity::Vault(Vault::default()),
            BlockEntity::Jigsaw(jigsaw),
            BlockEntity::StructureBlock(structure),
            BlockEntity::CommandBlock(command),
            BlockEntity::Bell(BellBlockEntity {
                ticks: 17,
                shaking: true,
                resonating: false,
                resonation_ticks: 0,
            }),
            BlockEntity::SculkCatalyst(SculkCatalystBlockEntity {
                bloom_ticks: 6,
                cursors: vec![SculkChargeCursor {
                    pos: (4, 5, 6),
                    charge: 9,
                    update_delay: 1,
                }],
            }),
        ]
    }

    #[test]
    fn unified_block_entity_nbt_roundtrip_covers_every_variant() {
        let entities = sample_entities();
        // Every enum variant is represented at least once.
        for entity in entities {
            let decoded = roundtrip(entity.clone(), (1, 2, 3));
            assert_eq!(decoded, entity, "roundtrip {}", entity.vanilla_id());
        }
    }

    #[test]
    fn chunk_index_tracks_negative_chunks_overwrites_and_pruning() {
        let mut store = BlockEntityStore::new();
        assert!(store.is_empty());
        let overworld_a = (DimId::Overworld, -1, 64, -17);
        let overworld_b = (DimId::Overworld, -16, 64, -32);
        let nether = (DimId::Nether, -1, 64, -17);
        // -1.div_euclid(16) == -1, -17.div_euclid(16) == -2.
        assert_eq!(
            BlockEntityStore::chunk_of(overworld_a),
            (DimId::Overworld, -1, -2)
        );
        assert_eq!(
            BlockEntityStore::chunk_of(overworld_b),
            (DimId::Overworld, -1, -2)
        );
        let make = |level: i32| {
            BlockEntity::Beacon(Beacon {
                levels: level,
                ..Beacon::default()
            })
        };
        assert!(store.insert(overworld_a, make(1)).is_none());
        assert!(store.insert(overworld_b, make(2)).is_none());
        assert!(store.insert(nether, make(3)).is_none());
        assert_eq!(store.len(), 3);
        assert_eq!(store.iter_in_chunk(DimId::Overworld, -1, -2).count(), 2);
        assert_eq!(store.iter_in_chunk(DimId::Nether, -1, -2).count(), 1);

        let before_overwrite = store.version();
        let replaced = store.insert(overworld_a, make(4));
        assert_eq!(replaced, Some(make(1)));
        assert!(store.version() > before_overwrite);
        assert_eq!(
            store.iter_in_chunk(DimId::Overworld, -1, -2).count(),
            2,
            "overwrite must not duplicate the chunk index entry"
        );
        assert!(matches!(
            store.get(overworld_a),
            Some(BlockEntity::Beacon(Beacon { levels: 4, .. }))
        ));

        assert!(store.remove(overworld_a).is_some());
        assert!(store.get(overworld_a).is_none());
        assert_eq!(store.iter_in_chunk(DimId::Overworld, -1, -2).count(), 1);

        let before_remove_chunk = store.version();
        let removed = store.remove_chunk(DimId::Overworld, -1, -2);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].0, overworld_b);
        assert!(store.version() > before_remove_chunk);
        assert!(
            !store.chunk_index.contains_key(&(DimId::Overworld, -1, -2)),
            "empty chunk bucket is pruned"
        );
        assert_eq!(store.iter_in_chunk(DimId::Overworld, -1, -2).count(), 0);
        assert_eq!(store.len(), 1);

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert!(store.chunk_index.is_empty());
    }

    #[test]
    fn retire_at_spills_inventories_and_stored_xp() {
        let mut store = BlockEntityStore::new();
        let mut items = SlotMap::default();
        items.insert(0i16, stack("stone", 16));
        items.insert(3i16, stack("apple", 2));
        let container_pos = (DimId::Overworld, 10, 64, 10);
        store.insert(
            container_pos,
            BlockEntity::Container(UnifiedContainerBe {
                kind: ContainerBeKind::Barrel,
                contents: ContainerContents::Items(items),
            }),
        );
        let mut furnace = Furnace::empty();
        furnace.input = stack("iron_ore", 2);
        furnace.fuel = stack("coal", 1);
        furnace.output = stack("iron_ingot", 2);
        furnace.xp = 2.5;
        let furnace_pos = (DimId::Overworld, 11, 64, 10);
        store.insert(
            furnace_pos,
            BlockEntity::Furnace(UnifiedFurnaceBe {
                kind: FurnaceBeKind::Furnace,
                furnace,
                xp_used: vec![(7, 2, 0.625)],
            }),
        );
        let pot_pos = (DimId::Overworld, 12, 64, 10);
        store.insert(
            pot_pos,
            BlockEntity::DecoratedPot(DecoratedPot {
                item: BlockEntityItem::new("minecraft:diamond", 5),
                ..DecoratedPot::default()
            }),
        );
        let mut brewing_slots: [Stack; 5] = std::array::from_fn(|_| (0, 0, Vec::new()));
        brewing_slots[0] = stack("potion", 1);
        brewing_slots[3] = stack("nether_wart", 4);
        let brew_pos = (DimId::Overworld, 13, 64, 10);
        store.insert(
            brew_pos,
            BlockEntity::BrewingStand(UnifiedBrewingBe {
                stand: UnifiedBrewingBe::stand_from_slots(&brewing_slots, 0, 5),
                menu: BrewingMenu { slots: brewing_slots },
            }),
        );
        let campfire_pos = (DimId::Overworld, 14, 64, 10);
        store.insert(
            campfire_pos,
            BlockEntity::Campfire(Campfire {
                slots: [BlockEntityItem::new("minecraft:beef", 1), None, None, None],
                cooking_times: [0; 4],
                cooking_total_times: [30, 0, 0, 0],
            }),
        );
        let jukebox_pos = (DimId::Overworld, 15, 64, 10);
        store.insert(
            jukebox_pos,
            BlockEntity::Jukebox(Jukebox {
                record: BlockEntityItem::new("minecraft:music_disc_cat", 1),
                playback: None,
            }),
        );
        let lectern_pos = (DimId::Overworld, 16, 64, 10);
        store.insert(
            lectern_pos,
            BlockEntity::Lectern(UnifiedLecternBe {
                lectern: Lectern {
                    book: BlockEntityItem::new("minecraft:written_book", 1),
                    page: 0,
                },
                pulse_end: None,
            }),
        );
        let shelf_pos = (DimId::Overworld, 17, 64, 10);
        store.insert(
            shelf_pos,
            BlockEntity::ChiseledBookshelf(ChiseledBookshelf {
                slots: [BlockEntityItem::new("minecraft:book", 1), None, None, None, None, None],
                last_interacted_slot: Some(0),
            }),
        );
        let crafter_pos = (DimId::Overworld, 18, 64, 10);
        let mut crafter = Crafter::default();
        crafter.set_slot(0, BlockEntityItem::new("minecraft:stick", 3));
        store.insert(
            crafter_pos,
            BlockEntity::Crafter(UnifiedCrafterBe {
                crafter: Box::new(crafter),
                craft_due: None,
            }),
        );
        let beacon_pos = (DimId::Overworld, 19, 64, 10);
        store.insert(beacon_pos, BlockEntity::Beacon(Beacon::default()));

        let container = store.retire_at(container_pos).expect("container");
        assert_eq!(container.spill_items.len(), 2);
        assert_eq!(container.stored_xp, 0.0);
        assert!(store.get(container_pos).is_none());

        let furnace = store.retire_at(furnace_pos).expect("furnace");
        assert_eq!(furnace.spill_items.len(), 3);
        assert_eq!(furnace.stored_xp, 2.5);

        let pot = store.retire_at(pot_pos).expect("pot");
        assert_eq!(pot.spill_items.len(), 1);
        assert_eq!(pot.spill_items[0].1, 5);

        let brew = store.retire_at(brew_pos).expect("brewing");
        assert_eq!(brew.spill_items.len(), 2);

        let campfire = store.retire_at(campfire_pos).expect("campfire");
        assert_eq!(campfire.spill_items.len(), 1);

        let jukebox = store.retire_at(jukebox_pos).expect("jukebox");
        assert_eq!(jukebox.spill_items.len(), 1);

        let lectern = store.retire_at(lectern_pos).expect("lectern");
        assert_eq!(lectern.spill_items.len(), 1);

        let shelf = store.retire_at(shelf_pos).expect("shelf");
        assert_eq!(shelf.spill_items.len(), 1);

        let crafter = store.retire_at(crafter_pos).expect("crafter");
        assert_eq!(crafter.spill_items.len(), 1);
        assert_eq!(crafter.spill_items[0].1, 3);

        let beacon = store.retire_at(beacon_pos).expect("beacon");
        assert!(beacon.spill_items.is_empty());
        assert_eq!(beacon.stored_xp, 0.0);
        assert!(store.is_empty());
    }
}
