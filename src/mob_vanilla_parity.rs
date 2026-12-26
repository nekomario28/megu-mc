// Vanilla 1.21.1 mob-parity helpers spliced into `mob_ai.rs`/`main.rs` so the
// composition root stays at its module/line budget while the bytecode-verified
// behavior lives in one reviewable owner.

/// `Mob.DEFAULT_ATTACK_REACH` (`btp.<clinit>`): `sqrt(2.0399999618530273) -
/// 0.6000000238418579`.
fn default_attack_reach() -> f64 {
    2.0399999618530273_f64.sqrt() - 0.6000000238418579
}

/// Whether `mob`'s `getAttackBoundingBox()` intersects `target`'s hitbox:
/// `Mob.isWithinMeleeAttackRange` (`btp.i(btn)`). `AttackBoundingBox` is the
/// mob AABB inflated by `(DEFAULT_ATTACK_REACH, 0, DEFAULT_ATTACK_REACH)`.
pub(crate) fn melee_attack_reaches(
    mob_pos: (f64, f64, f64),
    mob_width: f32,
    mob_height: f64,
    target_pos: (f64, f64, f64),
    target_width: f32,
    target_height: f64,
) -> bool {
    let reach = default_attack_reach();
    let mh = f64::from(mob_width) * 0.5;
    let th = f64::from(target_width) * 0.5;
    let (mx0, my0, mz0) = (mob_pos.0 - mh - reach, mob_pos.1, mob_pos.2 - mh - reach);
    let (mx1, my1, mz1) = (
        mob_pos.0 + mh + reach,
        mob_pos.1 + mob_height,
        mob_pos.2 + mh + reach,
    );
    let (tx0, ty0, tz0) = (target_pos.0 - th, target_pos.1, target_pos.2 - th);
    let (tx1, ty1, tz1) = (
        target_pos.0 + th,
        target_pos.1 + target_height,
        target_pos.2 + th,
    );
    mx0 < tx1 && mx1 > tx0 && my0 < ty1 && my1 > ty0 && mz0 < tz1 && mz1 > tz0
}

/// The target's `getBbHeight()`: protocol entity height when the perception
/// names a type, otherwise the player spec (the live player snapshot leaves
/// `etype = -1`).
pub(crate) fn perception_target_height(target: &AiEntityPerception) -> f64 {
    if target.etype >= 0 {
        entity_spec_by_id(target.etype).map_or(1.8, |spec| f64::from(spec.height))
    } else {
        entity_spec_by_name("player").map_or(1.8, |spec| f64::from(spec.height))
    }
}

/// `LevelReader.getLightLevelDependentMagicValue` (`dcz.x`):
/// `f2 = raw / 15; f3 = f2 / (4 - 3*f2); lerp(ambient, f3, 1)`.
pub(crate) fn light_level_dependent_magic_value(raw: i32, ambient: f32) -> f32 {
    let f2 = raw as f32 / 15.0;
    let f3 = f2 / (4.0 - 3.0 * f2);
    f3 + ambient * (1.0 - f3)
}

/// `Mob.isSunBurnTick` (`btp.ge()`) after `getLightLevelDependentMagicValue`,
/// `canSeeSky` and the water/powder-snow check are resolved by the caller.
/// `roll` is `Entity.random.nextFloat()`.
pub(crate) fn sun_burn_roll_passes(
    daytime: bool,
    sky_visible: bool,
    magic: f32,
    wet_or_powder_snow: bool,
    roll: f32,
) -> bool {
    daytime
        && sky_visible
        && !wet_or_powder_snow
        && magic > 0.5
        && roll * 30.0 < (magic - 0.4) * 2.0
}

fn dimension_ambient_light(dim: DimId) -> f32 {
    if let Some(spec) = worldgen::dimension_spec(dim) {
        return spec.ambient_light;
    }
    if dim == DimId::Nether {
        0.1
    } else {
        0.0
    }
}

fn live_light_nibbles(dim: DimId, x: i32, y: i32, z: i32) -> (i32, i32) {
    let (cx, cz) = (x >> 4, z >> 4);
    let sources = GenSources::new();
    let block = nibble_at_dim(
        &block_light_sections_dim(dim, cx, cz, &sources),
        dim,
        x,
        y,
        z,
    );
    let sky = if dim.has_skylight() {
        nibble_at_dim(&sky_light_sections_dim(dim, cx, cz), dim, x, y, z)
    } else {
        0
    };
    (block, sky)
}

/// `BlockAndTintGetter.getRawBrightness` (`dbz.b`): `max(block, sky - skyDarken)`.
pub(crate) fn live_raw_brightness_at(dim: DimId, x: i32, y: i32, z: i32) -> i32 {
    let (block, sky) = live_light_nibbles(dim, x, y, z);
    block.max((sky - current_sky_darken()).max(0))
}

/// `Entity.getLightLevelDependentMagicValue` (`bsr.bu`): the eye block's
/// `getLightLevelDependentMagicValue` over the live raw brightness.
pub(crate) fn live_magic_light_at(dim: DimId, x: i32, y: i32, z: i32) -> f32 {
    light_level_dependent_magic_value(
        live_raw_brightness_at(dim, x, y, z),
        dimension_ambient_light(dim),
    )
}

/// The eye cell's `(canSeeSky, getLightLevelDependentMagicValue)` sampled from
/// one live light-section read.
pub(crate) fn live_sky_and_magic_at(dim: DimId, x: i32, y: i32, z: i32) -> (bool, f32) {
    let (block, sky) = live_light_nibbles(dim, x, y, z);
    let raw = block.max((sky - current_sky_darken()).max(0));
    let magic = light_level_dependent_magic_value(raw, dimension_ambient_light(dim));
    (dim.has_skylight() && sky >= 15, magic)
}

/// The live `Heightmap.Types.MOTION_BLOCKING` top cell for a column, walking
/// from the build ceiling down through the published/edited block view.
pub(crate) fn live_motion_blocking_top(dim: DimId, reg: &BReg, x: i32, z: i32) -> i32 {
    let min_y = dim.min_y();
    let max_y = min_y + dim.height() - 1;
    heightmap_scan_top(
        Some(reg),
        min_y,
        max_y,
        max_y,
        crate::block_registry::HeightmapKind::MotionBlocking,
        |yy| block_at_cached_dim(dim, x, yy, z),
    )
}

/// `Level.isRainingAt`'s motion-blocking half: `getHeight(MOTION_BLOCKING) <= y`.
pub(crate) fn live_sky_exposed_above_motion_blocking(
    dim: DimId,
    reg: &BReg,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    dim.has_skylight() && y > live_motion_blocking_top(dim, reg, x, z)
}

fn load_biome_precipitation_rows() -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let bytes = if let Some(dir) = std::env::var_os("MEGU_ASSETS_DIR") {
        if !dir.is_empty() {
            std::fs::read(std::path::PathBuf::from(dir).join("vanilla_world_facts_1211.json"))
                .ok()
        } else {
            crate::structure_transform::pinned_data_bytes(
                "assets/vanilla_world_facts_1211.json",
            )
        }
    } else {
        crate::structure_transform::pinned_data_bytes("assets/vanilla_world_facts_1211.json")
    };
    let Some(bytes) = bytes else {
        return out;
    };
    let Some(root) = jparse(&bytes) else {
        return out;
    };
    let Some(J::Obj(entries)) = root
        .get("biome_visuals")
        .and_then(|visuals| visuals.get("entries"))
    else {
        return out;
    };
    for (id, entry) in entries {
        let Some(precip) = entry.get("has_precipitation") else {
            continue;
        };
        out.push((id.clone(), precip.num() != 0.0));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn biome_has_precipitation(name: &str) -> Option<bool> {
    static ROWS: OnceLock<Vec<(String, bool)>> = OnceLock::new();
    let rows = ROWS.get_or_init(load_biome_precipitation_rows);
    rows.binary_search_by(|(id, _)| id.as_str().cmp(name))
        .ok()
        .map(|index| rows[index].1)
}

/// `Biome.getPrecipitationAt(pos) == Precipitation.RAIN`:
/// `hasPrecipitation() && !coldEnoughToSnow(pos)`. A biome the artifact does
/// not name logs the missing fact once and uses the thermal answer, which is
/// the fallback the generator's biome weather already carries.
fn biome_precipitation_rain(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let cold = cold_biome_at(dim, x, y, z);
    let name = worldgen::biome_name_at_dim_lockfree(dim, x, y, z);
    let precip = name.as_deref().and_then(biome_has_precipitation);
    match precip {
        Some(has) => has && !cold,
        None => {
            static WARNED: OnceLock<()> = OnceLock::new();
            if WARNED.set(()).is_ok() {
                let label = name.as_deref().unwrap_or("<no-biome-source>");
                eprintln!(
                    "megu-server: biome precipitation: {label} is absent from \
                     assets/vanilla_world_facts_1211.json#biome_visuals; using thermal \
                     precipitation until the artifact is regenerated"
                );
            }
            !cold
        }
    }
}

/// `Level.isRainingAt(pos)` (`dcw.r`): raining, `canSeeSky(pos)`, the
/// MOTION_BLOCKING height not above `pos.y`, and biome precipitation RAIN.
pub(crate) fn live_is_raining_at(dim: DimId, reg: &BReg, x: i32, y: i32, z: i32) -> bool {
    dim == DimId::Overworld
        && RAINING.load(Ordering::Relaxed) != 0
        && live_sky_exposed_above_motion_blocking(dim, reg, x, y, z)
        && biome_precipitation_rain(dim, x, y, z)
}

/// `Entity.isInRain` (`bsr.w()`): `isRainingAt(blockPosition()) ||
/// isRainingAt(BlockPos.containing(x, bb.maxY, z))`.
pub(crate) fn live_entity_in_rain(
    dim: DimId,
    reg: &BReg,
    x: f64,
    y: f64,
    z: f64,
    height: f64,
) -> bool {
    let bx = x.floor() as i32;
    let by = y.floor() as i32;
    let bz = z.floor() as i32;
    let top_y = (y + height).floor() as i32;
    live_is_raining_at(dim, reg, bx, by, bz) || live_is_raining_at(dim, reg, bx, top_y, bz)
}

/// `Zombie.aiStep`/`AbstractSkeleton.aiStep`'s helmet wear: after
/// `Mob.isSunBurnTick()` succeeds, a non-empty HEAD stack suppresses ignite
/// that tick; a damageable stack takes `random.nextInt(2)` durability damage
/// and breaks/clears at `getMaxDamage()`. Returns `true` when the ignite is
/// suppressed.
pub(crate) fn damage_sun_burning_helmet(eid: i32) -> bool {
    let mut equipment = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eq) = equipment.get_mut(&eid) else {
        return false;
    };
    let head = eq.get(EquipmentSlot::Head).clone();
    if head.1 == 0 {
        return false;
    }
    let max_damage = comp_varint(&head.2, COMP_MAX_DAMAGE)
        .or_else(|| item_to_name(head.0).and_then(item_max_durability).map(i64::from));
    let Some(max_damage) = max_damage else {
        return true;
    };
    if comp_get(&head.2, COMP_UNBREAKABLE).is_some() {
        return true;
    }
    let before = eq.clone();
    let mut damaged = head;
    let damage = comp_varint(&damaged.2, COMP_DAMAGE)
        .unwrap_or(0)
        .saturating_add(i64::from(world_rng::next_below(2)))
        .clamp(0, max_damage);
    let broke = damage >= max_damage;
    if broke {
        eq.set(EquipmentSlot::Head, (0, 0, Vec::new()));
    } else {
        comp_set_varint(&mut damaged.2, COMP_DAMAGE, damage);
        eq.set(EquipmentSlot::Head, damaged);
    }
    let packet = encode_set_equipment_changes(eid, &before, eq);
    drop(equipment);
    if let Some(packet) = packet {
        broadcast_seen_packet(eid, 0x5b, &packet);
    }
    if broke {
        broadcast_seen_packet(eid, 0x1f, &entity_event_pkt(eid, 49));
    }
    true
}

/// Vanilla `Zombie.supportsBreakDoorGoal`: true for the zombie family except
/// `Drowned`, whose override answers `false`.
pub(crate) fn zombie_supports_break_door_goal(etype: i64) -> bool {
    entity_spec_by_id(etype).is_some_and(|spec| {
        ZOMBIE_FAMILY.contains(&spec.name) && spec.name != "minecraft:drowned"
    })
}

/// `Zombie.finalizeSpawn`'s `setCanBreakDoors(random.nextFloat() <
/// specialMultiplier * 0.1F)` roll.
pub(crate) fn zombie_break_door_roll(draw: f64, special_multiplier: f32) -> bool {
    draw < f64::from(special_multiplier) * 0.1
}

fn can_break_doors_override(eid: i32) -> Option<bool> {
    with_entity_key(eid, |key| {
        data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .and_then(|tag| tag.get("CanBreakDoors"))
            .and_then(data_nbt_f64)
            .map(|value| value != 0.0)
    })
}

/// `/summon`/NBT supplies `CanBreakDoors` explicitly and skips
/// `finalizeSpawn`, so that value is the entity's actual door flag.
pub(crate) fn record_spawn_can_break_doors(mob: &Mob, tag: &ExecTag) {
    if !zombie_supports_break_door_goal(mob.etype) {
        return;
    }
    let enabled = tag
        .get("CanBreakDoors")
        .and_then(data_nbt_f64)
        .is_some_and(|value| value != 0.0);
    with_entity_key(mob.eid, |key| {
        let mut extras = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = extras
            .entry(key.to_owned())
            .or_insert_with(|| ExecTag::Compound(Default::default()));
        if let ExecTag::Compound(fields) = entry {
            fields.insert(
                crate::nbt::NbtString::text("CanBreakDoors"),
                ExecTag::Byte(i8::from(enabled)),
            );
        }
    });
}

/// Apply the spawn-time `canBreakDoors` roll to a live zombie profile: the
/// default plan registers `BreakDoor` for a supporting zombie, so a failed
/// roll rebuilds the selector without it (and without door-opening village
/// movement).
pub(crate) fn roll_live_mob_break_door_goal(profile: &mut MobAiProfile, mob: &Mob) {
    if !zombie_supports_break_door_goal(mob.etype) {
        return;
    }
    let enabled = match can_break_doors_override(mob.eid) {
        Some(explicit) => explicit,
        None => zombie_break_door_roll(world_rng::next_f64(), mob_spawn_special_multiplier()),
    };
    if enabled {
        return;
    }
    let Some(plan) = MobGoalPlan::for_entity(
        mob.etype,
        MobGoalSettings {
            skeleton_has_bow: true,
            zombie_can_break_doors: false,
        },
    ) else {
        return;
    };
    let seed = (mob.etype as u64) ^ 0x9e3779b97f4a7c15;
    profile.selector = plan.build_selector(seed);
    profile.selector.add_goal(Box::new(FloatGoal { priority: 0 }));
}

/// `AbstractArrow.setBaseDamageFromMob` (`cnd.a(F)`): `power * 2.0 +
/// random.triangle(difficulty.getId() * 0.11, 0.57425)`, where `triangle(mean,
/// spread)` is `mean + (nextDouble() - nextDouble()) * spread`.
pub(crate) fn mob_arrow_base_damage(
    power: f32,
    difficulty_id: u8,
    d1: f64,
    d2: f64,
) -> f64 {
    f64::from(power) * 2.0
        + (f64::from(difficulty_id) * 0.11 + (d1 - d2) * 0.57425)
}

/// The live `setBaseDamageFromMob(1.0F)` draw (a full bow draw).
pub(crate) fn live_mob_arrow_base_damage(power: f32) -> f64 {
    mob_arrow_base_damage(
        power,
        DIFFICULTY.load(Ordering::Relaxed),
        world_rng::next_f64(),
        world_rng::next_f64(),
    )
}

fn tipped_arrow_effect(name: &str) -> Option<(&'static str, i32)> {
    match name.trim_start_matches("minecraft:") {
        "slowness" => Some(("slowness", 600)),
        "poison" => Some(("poison", 100)),
        _ => None,
    }
}

/// `Arrow.addEffect(new MobEffectInstance(effect, duration))` writes one
/// `PotionContents.customEffects` entry into the arrow's `potion_contents`
/// component; `Arrow.doPostHurtEffects` applies custom effects at full
/// duration.
pub(crate) fn tipped_arrow_components(tipped: Option<&str>) -> Comps {
    let Some(effect_name) = tipped else {
        return Vec::new();
    };
    let Some((effect, duration)) = tipped_arrow_effect(effect_name) else {
        return Vec::new();
    };
    let Some(effect_id) = effects::effect_registry_id(effect).map(|id| id - 1) else {
        return Vec::new();
    };
    let entry = CustomPotionEffect {
        effect: effect_id,
        amplifier: 0,
        duration,
        ambient: false,
        visible: true,
        show_icon: true,
        hidden: None,
    };
    vec![(
        COMP_POTION_CONTENTS,
        encode_potion_contents_payload(None, None, &[entry]),
    )]
}

/// The skeleton arrow launch: `AbstractSkeleton.performRangedAttack`
/// (`cjl.a(btn,F)`). Spawns at `(x, y + eyeHeight - 0.1, z)`, aims at
/// `target.y + targetHeight / 3.0` plus `horizontalDistance * 0.2`, and
/// shoots at speed `1.6` with inaccuracy `14 - difficulty * 4`; a goal-supplied
/// `RangedProjectileAction::Arrow.velocity` replaces that launch vector.
pub(crate) fn skeleton_arrow_launch(
    mob: &Mob,
    pos: [f64; 3],
    target: (f64, f64, f64),
    action: Option<RangedProjectileAction>,
) -> Arrow {
    let spec = entity_spec_by_id(mob.etype);
    let eye_height = spec.map_or(1.53, |spec| f64::from(spec.eye_height));
    let [x, y, z] = [pos[0], pos[1] + eye_height - 0.1, pos[2]];
    let target_height =
        entity_spec_by_name("player").map_or(1.8, |spec| f64::from(spec.height));
    let (dx, dy, dz, action_tipped) = match action {
        Some(RangedProjectileAction::Arrow {
            velocity: (vx, vy, vz),
            tipped,
            ..
        }) => (vx, vy, vz, tipped),
        _ => {
            let d3 = (target.0 - pos[0]).hypot(target.2 - pos[2]);
            let vx = target.0 - pos[0];
            let vy = target.1 + target_height / 3.0 - y + d3 * 0.2;
            let vz = target.2 - pos[2];
            let inaccuracy =
                (14 - i32::from(DIFFICULTY.load(Ordering::Relaxed)) * 4) as f64;
            let [vx, vy, vz] = projectile_launch_velocity([vx, vy, vz], 1.6, inaccuracy);
            (vx, vy, vz, None)
        }
    };
    let mob_name = spec.map_or("", |spec| spec.name);
    let tipped = action_tipped.or_else(|| skeleton_tipped_arrow(mob_name));
    let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    set_entity_dim(eid, mob.dim);
    let skeleton = !etype_is(mob.etype, "pillager");
    let (dmg, dmg_base) = if skeleton {
        (0.0, live_mob_arrow_base_damage(1.0) as f32)
    } else {
        // Pillager crossbow arrows keep their raw base here; `Player.hurt`'s
        // difficulty scaling applies once to the living non-player source.
        (3.0, 0.0)
    };
    Arrow {
        eid,
        owner: mob.eid,
        x,
        y,
        z,
        dx,
        dy,
        dz,
        ttl: server_ticks(MOB_ARROW_TTL_GT) as i32,
        dmg,
        dmg_base,
        fire: 0,
        punch: 0,
        kind: 0,
        loy: 0,
        ret_item: 0,
        ret_comps: tipped_arrow_components(tipped),
        pierce: 0,
        last_hit: -1,
        stuck: false,
        crit: false,
        shake: 0,
        pickup: 0,
    }
}

/// Vanilla `Arrow.doPostHurtEffects`: base potion effects have their duration
/// divided by 8 (`mapDuration(i -> i / 8)`, minimum 1), custom effects apply at
/// full duration, and instantaneous effects resolve immediately.
fn apply_one_arrow_effect_to_mob(
    m: &Mob,
    mx: f64,
    my: f64,
    mz: f64,
    effect: &CustomPotionEffect,
    base_potion: bool,
    mob_dead: &mut Vec<(i32, i64, f64, f64, f64)>,
) {
    let facts = potion_facts();
    let Some(row) = usize::try_from(effect.effect)
        .ok()
        .and_then(|id| facts.mob_effects.get(id))
    else {
        return;
    };
    if row.is_instantenous {
        let is_harm = match row.name {
            "instant_damage" => true,
            "instant_health" => false,
            _ => return,
        };
        let delta = effects::instant_effect_health_delta(
            is_harm,
            effect.amplifier,
            enchantment_targets_undead(m.etype),
            1.0,
        )
        .round();
        if delta > 0.0 {
            let max_hp = entity_spec_by_id(m.etype).map_or(20.0, |spec| spec.max_health);
            let next_hp = {
                let mut hp = lk(&m.hp);
                *hp = (*hp + delta).min(max_hp);
                *hp
            };
            broadcast_mob_meta(m.eid, 9, MetaValue::Float(next_hp));
        } else if delta < 0.0 {
            let next_hp = {
                let mut hp = lk(&m.hp);
                *hp = (*hp + delta).max(0.0);
                *hp
            };
            broadcast_mob_meta(m.eid, 9, MetaValue::Float(next_hp));
            if next_hp <= 0.0 && !mob_dead.iter().any(|(id, ..)| *id == m.eid) {
                mob_dead.push((m.eid, m.etype, mx, my, mz));
            }
        }
    } else {
        let duration = if base_potion {
            (effect.duration / 8).max(1)
        } else {
            effect.duration.max(1)
        };
        if let Some(eff_id) = live_effect_id(row.name) {
            let mut ce = mob_effects().lock().unwrap_or_else(|e| e.into_inner());
            let list = ce.entry(m.eid).or_default();
            list.retain(|e| e.id != eff_id);
            list.push(Eff {
                id: eff_id,
                amp: effect.amplifier,
                left: server_ticks(duration as u64) as i32,
            });
        }
    }
}

/// The `Arrow.doPostHurtEffects` tail for a mob victim.
pub(crate) fn apply_arrow_potion_effects_to_mob(
    a: &Arrow,
    m: &Mob,
    mx: f64,
    my: f64,
    mz: f64,
    hp_after: f32,
    mob_dead: &mut Vec<(i32, i64, f64, f64, f64)>,
) {
    if a.kind != 0 || a.ret_comps.is_empty() || hp_after <= 0.0 {
        return;
    }
    let synth_potion = (name_to_item("potion").unwrap_or(0), 1, a.ret_comps.clone());
    let Some(contents) = live_potion_contents(&synth_potion) else {
        return;
    };
    if let Some(pkind) = contents.kind {
        for effect in potion_effect_specs(pkind) {
            apply_one_arrow_effect_to_mob(m, mx, my, mz, effect, true, mob_dead);
        }
    }
    for effect in &contents.custom_effects {
        apply_one_arrow_effect_to_mob(m, mx, my, mz, effect, false, mob_dead);
    }
}

/// The same `Arrow.doPostHurtEffects` tail for a player victim: base potion
/// effects use the /8 duration scale, custom effects the full duration.
pub(crate) fn apply_arrow_potion_effects_to_player(c: &Client, comps: &Comps) {
    if comps.is_empty() {
        return;
    }
    let Some(potion_item) = name_to_item("potion") else {
        return;
    };
    let synth = (potion_item, 1, comps.clone());
    let Some(contents) = live_potion_contents(&synth) else {
        return;
    };
    if let Some(pkind) = contents.kind {
        for effect in potion_effect_specs(pkind) {
            potion_apply_effect(c, effect, 0.125, 1.0, false);
        }
    }
    for effect in &contents.custom_effects {
        potion_apply_effect(c, effect, 1.0, 1.0, false);
    }
}

/// `Player.hurt`'s difficulty scaling for an arrow-family source:
/// `DamageSource.scalesWithDifficulty()` is true only for a living non-player
/// cause (the live mob owner), and then Easy/Hard reshape the hit before armor.
pub(crate) fn arrow_player_difficulty_damage(
    owner_eid: i32,
    damage_type: &str,
    amount: f32,
    players: &[Arc<Client>],
) -> f32 {
    let living_non_player =
        owner_eid >= 0 && !players.iter().any(|p| p.eid == owner_eid);
    if !living_non_player {
        return amount;
    }
    if !damage_scaling_of(damage_type, None).scales_with_difficulty(true) {
        return amount;
    }
    diff_mob_dmg(amount)
}

/// Consume the live AI's block-output channels: broadcast `BlockDestruction`
/// for a changed door crack stage, and remove a finished door (or stomped egg)
/// block with its block update and vanilla level events 1021/2001.
pub(crate) fn consume_live_mob_ai_outputs(
    mob_eid: i32,
    dim: DimId,
    result: &MobAiStepResult,
) {
    if let Some((cell, stage)) = result.door_break_progress {
        broadcast_block_destroy(&client_snapshot(), dim, cell, mob_eid, stage as i8);
    }
    if let Some((x, y, z)) = result.destroy_block {
        let state = block_at_cached_dim(dim, x, y, z);
        if state != 0 {
            set_block_dim(dim, x, y, z, 0);
            note_block_update_dim(dim, x, y, z, 0);
            sync_local_world_event(dim, x, y, z, 1021, 0, -1);
            sync_local_world_event(dim, x, y, z, 2001, state as i32, -1);
        }
    }
}

/// Whether the goal plan is the spider attack goal that reads the real
/// `getLightLevelDependentMagicValue()` in `canContinueToUse`, resolved once
/// per registry entity from the same goal plan the selector installs.
fn goal_uses_spider_magic_light(etype: i64) -> bool {
    static CACHE: OnceLock<Vec<bool>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        entity_registry_1211()
            .iter()
            .map(|spec| {
                MobGoalPlan::for_entity(spec.id, MobGoalSettings::default()).is_some_and(|plan| {
                    plan.goals
                        .iter()
                        .any(|&(_, kind)| matches!(kind, MobGoalKind::SpiderAttack))
                })
            })
            .collect()
    });
    usize::try_from(etype)
        .ok()
        .and_then(|index| cache.get(index))
        .copied()
        .unwrap_or(false)
}

/// The eye-cell `getLightLevelDependentMagicValue()` for a live mob's goal
/// context; zero for every non-spider plan so the common mob tick does not pay
/// a light-section sample.
pub(crate) fn goal_magic_light(etype: i64, dim: DimId, pos: (f64, f64, f64)) -> f32 {
    if !goal_uses_spider_magic_light(etype) {
        return 0.0;
    }
    let eye_height = entity_spec_by_id(etype).map_or(1.53, |spec| f64::from(spec.eye_height));
    let x = pos.0.floor() as i32;
    let y = (pos.1 + eye_height).floor() as i32;
    let z = pos.2.floor() as i32;
    live_magic_light_at(dim, x, y, z)
}

/// Legacy six-argument test harness signature (the old helmet parameter);
/// production decisions call `sun_burn_roll_passes` with the helmet step split
/// into `damage_sun_burning_helmet`.
#[cfg(test)]
pub(crate) fn mob_is_sun_burn_tick(
    daytime: bool,
    sky_visible: bool,
    brightness: f32,
    wet_or_powder_snow: bool,
    helmet: bool,
    roll: f32,
) -> bool {
    !helmet && sun_burn_roll_passes(daytime, sky_visible, brightness, wet_or_powder_snow, roll)
}

/// `Spider.SpiderAttackGoal.canContinueToUse` (`cko$a.c`): in magic light
/// `>= 0.5` a `nextInt(100) == 0` roll drops the target and ends the goal;
/// otherwise `super.canContinueToUse()` holds.
pub(crate) fn spider_attack_continue(magic_light: f32, roll_100: u32, super_continues: bool) -> bool {
    if magic_light >= 0.5 && roll_100 == 0 {
        return false;
    }
    super_continues
}

#[cfg(test)]
mod mob_vanilla_parity_tests {
    use super::*;

    #[test]
    fn melee_reach_uses_inflated_aabb_intersection() {
        // Two 0.6-wide mobs intersect horizontally iff |dx| < 0.3 + (sqrt(2.04)-0.6) + 0.3 ≈ 1.4283.
        assert!(melee_attack_reaches(
            (0.0, 0.0, 0.0),
            0.6,
            1.8,
            (1.4, 0.0, 0.0),
            0.6,
            1.8,
        ));
        assert!(!melee_attack_reaches(
            (0.0, 0.0, 0.0),
            0.6,
            1.8,
            (1.5, 0.0, 0.0),
            0.6,
            1.8,
        ));
        // Spider (1.4 wide) vs player (0.6 wide): max horizontal center gap ≈ 0.7 + 0.8283 + 0.3 = 1.8283.
        assert!(melee_attack_reaches(
            (0.0, 0.0, 0.0),
            1.4,
            0.9,
            (1.8, 0.0, 0.0),
            0.6,
            1.8,
        ));
        assert!(!melee_attack_reaches(
            (0.0, 0.0, 0.0),
            1.4,
            0.9,
            (1.9, 0.0, 0.0),
            0.6,
            1.8,
        ));
        // Vertical overlap matters: a target four blocks above is outside.
        assert!(!melee_attack_reaches(
            (0.0, 0.0, 0.0),
            0.6,
            1.8,
            (0.0, 4.0, 0.0),
            0.6,
            1.8,
        ));
    }

    #[test]
    fn magic_light_and_sun_burn_roll_match_vanilla_formulas() {
        assert_eq!(light_level_dependent_magic_value(15, 0.0), 1.0);
        assert_eq!(light_level_dependent_magic_value(0, 0.0), 0.0);
        assert!((light_level_dependent_magic_value(0, 0.1) - 0.1).abs() < 1e-6);
        let f2 = 12.0_f32 / 15.0;
        let f3 = f2 / (4.0 - 3.0 * f2);
        assert!((light_level_dependent_magic_value(12, 0.0) - f3).abs() < 1e-6);
        // At brightness 1.0, (1.0 - 0.4) * 2 / 30 = 0.04.
        assert!(sun_burn_roll_passes(true, true, 1.0, false, 0.039));
        assert!(!sun_burn_roll_passes(true, true, 1.0, false, 0.041));
        assert!(!sun_burn_roll_passes(true, true, 1.0, true, 0.0));
        assert!(!sun_burn_roll_passes(true, false, 1.0, false, 0.0));
        assert!(!sun_burn_roll_passes(false, true, 1.0, false, 0.0));
    }

    #[test]
    fn zombie_break_door_roll_and_drowned_exclusion() {
        assert!(zombie_break_door_roll(0.09, 1.0));
        assert!(!zombie_break_door_roll(0.11, 1.0));
        assert!(!zombie_break_door_roll(0.05, 0.5));
        let zombie = entity_spec_by_name("zombie").unwrap().id;
        let drowned = entity_spec_by_name("drowned").unwrap().id;
        assert!(zombie_supports_break_door_goal(zombie));
        assert!(!zombie_supports_break_door_goal(drowned));
        let plan = MobGoalPlan::for_entity(
            drowned,
            MobGoalSettings {
                zombie_can_break_doors: true,
                ..MobGoalSettings::default()
            },
        )
        .unwrap();
        assert!(!plan
            .goals
            .iter()
            .any(|&(_, kind)| kind == MobGoalKind::BreakDoor));
    }

    #[test]
    fn skeleton_arrow_base_damage_and_tripped_payload_match_vanilla() {
        let base = mob_arrow_base_damage(1.0, 2, 0.75, 0.25);
        assert!((base - (2.0 + 0.22 + 0.5 * 0.57425)).abs() < 1e-9);
        let slowness = tipped_arrow_components(Some("minecraft:slowness"));
        assert_eq!(slowness.len(), 1);
        let synth = (name_to_item("potion").unwrap(), 1, slowness);
        let contents = live_potion_contents(&synth).expect("slowness contents decode");
        assert_eq!(contents.custom_effects.len(), 1);
        assert_eq!(contents.custom_effects[0].duration, 600);
        assert_eq!(contents.custom_effects[0].amplifier, 0);
        let poison = tipped_arrow_components(Some("minecraft:poison"));
        let synth = (name_to_item("potion").unwrap(), 1, poison);
        let contents = live_potion_contents(&synth).expect("poison contents decode");
        assert_eq!(contents.custom_effects[0].duration, 100);
    }

    #[test]
    fn spider_attack_continue_rolls_target_drop_in_bright_light() {
        assert!(!spider_attack_continue(0.5, 0, true));
        assert!(spider_attack_continue(0.5, 1, true));
        assert!(!spider_attack_continue(0.49, 0, false));
        assert!(spider_attack_continue(0.49, 0, true));
    }
}
