#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Bytecode-grounded 1.21.1 combat, explosion, food, effect and leash spec gate.

The rules this gate holds are the numbers and orderings the 1.21.1 server class
files actually state. Every invariant carries two halves:

  vanilla  a `javap` probe over the pinned server jar
           (`META-INF/versions/1.21.1/server-1.21.1.jar`, sha1
           `59353fb40c36d304f2035d51e7d6e6baa98dc05c`), resolved to official
           names through the pinned Mojang mappings: a `static final` constant
           read from its `ConstantValue` attribute, or an in-order token
           sequence inside one method's instruction stream.
  megu     the production source and a regression test that must both carry the
           rule.

`--extract` re-derives the vanilla half and fails closed (exit 2) when a pinned
value no longer describes the pinned jar: the gate is a claim about *that* jar,
so a drifted pin is an input error, not a pass. `--audit` is the CI mode and
needs no jar at all: it checks the Megu half only, which is why the numbers are
pinned here rather than read at audit time.

Four corrections to the brief this gate was written from, each taken from the
bytecode rather than from the expectation:

* Creeper goal arbitration is `FloatGoal` 1, `SwellGoal` 2, `AvoidEntityGoal`
  (ocelot) 3, `AvoidEntityGoal` (cat) 3, `MeleeAttackGoal` 4 — the *swell* goal
  is the higher priority, and the cat/ocelot flight wins only because a fleeing
  creeper loses its target. `CREEPER_GOALS` in `src/mob_ai.rs` matches that
  table, and `SwellGoal::aborted_by` models the resulting fuse abort.
* Explosions do not carry one global "drop decay" boolean. `Explosion` has a
  four-value `BlockInteraction` (KEEP, DESTROY, DESTROY_WITH_DECAY,
  TRIGGER_BLOCK) and `Level.explode` maps the *cause* to one of them under
  `blockExplosionDropDecay` / `mobExplosionDropDecay` /
  `tntExplosionDropDecay`, with `mobGriefing` narrowing only the MOB arm to
  KEEP. The defaults are true, true and false.
* `FoodData.tick`'s healing gates are not `LivingEntity.isHurt()`; the call is
  `Player.gj()` (`getHealth() > 0 && getHealth() < getMaxHealth()`).
* `Leashable`'s elastic impulse is `0.4 * d * d` per axis with the sign of that
  axis' delta (`Math.copySign`), and its two thresholds are the `static final`
  doubles `LEASH_TOO_FAR_DIST = 10.0` / `LEASH_ELASTIC_DIST = 6.0`.

`TRACKED_GAPS` is the shrink-only ledger for rules the specification has and the
tree does not. An entry is a *failure*, not a waiver, the moment its invariant
starts passing: a ledger that only ever grows is how a gate stops measuring.

Usage: python3 tools/combat_survival_spec_gate.py --extract [--jar PATH]
                                                    [--mappings PATH] [--json]
       python3 tools/combat_survival_spec_gate.py --audit [--root DIR] [--json]
Exit: 0 every invariant holds (or is a declared gap), 1 at least one FAIL,
      2 fail-closed input error (unusable jar, mappings, javap or --root).
"""

import argparse
from dataclasses import dataclass
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = "megu-combat-survival-spec/1"
JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
NESTED_JAR = "META-INF/versions/1.21.1/server-1.21.1.jar"
MAPPINGS_ENV = "MEGU_VANILLA_MAPPINGS"
DEFAULT_JAR = Path.home() / ".cache/mc-spine-audit/load/vanilla/server.jar"

GROUPS = ("explosions", "combat", "food", "leash", "effects")

_CLASS_LINE = re.compile(r"^(\S+)\s+->\s+([^:\s]+):$")
_MEMBER_LINE = re.compile(r"^\s+(?:\d+:\d+:)?(\S+)\s+(\S+?)(\(.*?\))?\s+->\s+(\S+)$")
_METHOD_HEADER = re.compile(r"^ {2}\S.*;$")
_CONSTANT_LINE = re.compile(r"^\s+[\w<>\[\].$ ]*?\b(?P<name>[A-Za-z_$][\w$]*)\s*=\s*(?P<value>.+);$")


class SpecError(Exception):
    """A fail-closed input error: the answer is unknown, not clean."""


def class_token(named):
    """A `javap` `// class <obf>` token for an official class name."""
    return ("class", named)


def field_token(named, member):
    """A `javap` `// Field <obf>.<obf>:<type>` token for an official field."""
    return ("field", named, member)


def method_token(named, member):
    """A `javap` `// Method <obf>.<obf>:` token for an official method."""
    return ("method", named, member)


# ---------- the specification ----------


@dataclass(frozen=True)
class Evidence:
    """One `(path, regex)` anchor the audited tree has to carry."""

    path: str
    pattern: str


@dataclass(frozen=True)
class FieldProbe:
    """A `static final` field's `ConstantValue`, as `javap -p -constants` prints it."""

    cls: str
    member: str
    value: str


@dataclass(frozen=True)
class SequenceProbe:
    """Tokens that must appear, in order, inside one method of one class.

    `member` is an official method name, or `<init>` / `<clinit>` for the
    constructor and static initialiser. Overloads are not distinguished: the
    first block whose header carries the resolved obfuscated name and whose body
    carries every token wins, which is what makes an obfuscation-insensitive
    probe out of a name that the mappings already resolved.
    """

    cls: str
    member: str
    tokens: tuple


@dataclass(frozen=True)
class Invariant:
    """One vanilla rule, its bytecode probe, and where Megu has to carry it.

    `probe` is one probe, or a tuple of them when the rule spans several methods
    (the exhaustion threshold lives in `FoodData.tick`, its cap in
    `FoodData.addExhaustion`).
    """

    id: str
    group: str
    rule: str
    vanilla: str
    probe: object
    prod: tuple
    tests: tuple


def probes_of(inv):
    """The probes of one invariant, as a tuple."""
    return inv.probe if isinstance(inv.probe, tuple) else (inv.probe,)


@dataclass(frozen=True)
class Gap:
    """A declared, documented hole: the rule is known and the tree lacks it."""

    detail: str
    kind: str = "implementation"


PRIMED_TNT = "net.minecraft.world.entity.item.PrimedTnt"
CREEPER = "net.minecraft.world.entity.monster.Creeper"
EXPLOSION_INTERACTION = "net.minecraft.world.level.Level$ExplosionInteraction"
LEVEL = "net.minecraft.world.level.Level"
GAME_RULES = "net.minecraft.world.level.GameRules"
COMBAT_RULES = "net.minecraft.world.damagesource.CombatRules"
LIVING = "net.minecraft.world.entity.LivingEntity"
PLAYER = "net.minecraft.world.entity.player.Player"
FOOD = "net.minecraft.world.food.FoodData"
LEASHABLE = "net.minecraft.world.entity.Leashable"
KNOT = "net.minecraft.world.entity.decoration.LeashFenceKnotEntity"
GOAL_SWELL = "net.minecraft.world.entity.ai.goal.SwellGoal"
GOAL_AVOID = "net.minecraft.world.entity.ai.goal.AvoidEntityGoal"
OCELOT = "net.minecraft.world.entity.animal.Ocelot"
CAT = "net.minecraft.world.entity.animal.Cat"
BLOCK_TAGS = "net.minecraft.tags.BlockTags"
DAMAGE_TYPE_TAGS = "net.minecraft.tags.DamageTypeTags"
EFFECTS = "net.minecraft.world.effect.MobEffects"
HUNGER_EFFECT = "net.minecraft.world.effect.HungerMobEffect"

SPEC = (
    Invariant(
        id="explosion.tnt.fuse",
        group="explosions",
        rule="A primed TNT block burns 80 game ticks before it detonates.",
        vanilla="PrimedTnt.DEFAULT_FUSE_TIME = 80; the constructor and "
                "readAdditionalSaveData both push 80",
        probe=FieldProbe(PRIMED_TNT, "DEFAULT_FUSE_TIME", "80"),
        prod=(Evidence("src/main.rs", r"const TNT_FUSE_GT: u64 = 80;"),),
        tests=(Evidence("src/tick_tests.rs", r"assert_eq!\(TNT_FUSE_GT, 80\);"),),
    ),
    Invariant(
        id="explosion.tnt.power",
        group="explosions",
        rule="PrimedTnt detonates with power 4.0 and the TNT interaction.",
        vanilla="PrimedTnt.explode: `float 4.0f` then "
                "Level.explode(...ExplosionInteraction.TNT)",
        probe=SequenceProbe(
            PRIMED_TNT,
            "explode",
            ("float 4.0f", field_token(EXPLOSION_INTERACTION, "TNT")),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"explode_at_dim\(pdim, p\.x, p\.y, p\.z, 4\.0\);"),
            Evidence("src/menus_and_items.rs",
                     r"explode_at_dim\(tnt\.dim, tnt\.x, tnt\.y, tnt\.z, 4\.0\);"),
        ),
        tests=(Evidence("src/explode_owner_tests.rs",
                        r"explode_tnt\(dim, origin, 4\.0\);"),),
    ),
    Invariant(
        id="explosion.creeper.radius",
        group="explosions",
        rule="Creeper.explosionRadius is 3, and a charged creeper doubles it to 6.",
        vanilla="Creeper.<init> stores `iconst_3` in explosionRadius; "
                "explodeCreeper multiplies it by 2.0F when powered",
        probe=SequenceProbe(
            CREEPER,
            "<init>",
            ("iconst_3", field_token(CREEPER, "explosionRadius")),
        ),
        prod=(
            Evidence("src/combat_and_health.rs", r"fn creeper_explosion_power\("),
            Evidence("src/combat_and_health.rs",
                     r"if powered \{\s*6\.0\s*\} else \{\s*3\.0"),
        ),
        tests=(Evidence("src/mob_ai.rs",
                        r"fn alpha5_creeper_fuse_flint_charge_cancel_and_charged_head_rules\(\)"),),
    ),
    Invariant(
        id="explosion.creeper.fuse",
        group="explosions",
        rule="A creeper's swell fuse is 30 game ticks (1.5 s).",
        vanilla="Creeper.<init> stores `bipush 30` in maxSwell",
        probe=SequenceProbe(
            CREEPER,
            "<init>",
            ("bipush        30", field_token(CREEPER, "maxSwell")),
        ),
        prod=(
            Evidence("src/main.rs", r"const CREEPER_IGNITE_GT: u64 = 30;"),
            Evidence("src/mob_ai.rs", r"pub const FUSE_TICKS: i32 = 30;"),
        ),
        tests=(Evidence("src/mob_ai.rs", r"fn swell_goal_ignites_inside_three_and_disarms"),),
    ),
    Invariant(
        id="explosion.creeper.goals",
        group="explosions",
        rule="Creeper goals: SwellGoal 2, AvoidEntityGoal(Ocelot) 3, "
             "AvoidEntityGoal(Cat) 3, each at 6.0 blocks with 1.0/1.2 speeds.",
        vanilla="Creeper.registerGoals: `iconst_2` SwellGoal, then two "
                "`iconst_3` AvoidEntityGoal(Class, 6.0F, 1.0, 1.2) for Ocelot "
                "and Cat",
        probe=SequenceProbe(
            CREEPER,
            "registerGoals",
            (
                "iconst_2", class_token(GOAL_SWELL),
                "iconst_3", class_token(GOAL_AVOID), class_token(OCELOT),
                "float 6.0f", "dconst_1", "double 1.2d",
                "iconst_3", class_token(GOAL_AVOID), class_token(CAT),
                "float 6.0f", "dconst_1", "double 1.2d",
            ),
        ),
        prod=(
            Evidence("src/mob_ai.rs", r"\(2, MobGoalKind::Swell\),"),
            Evidence("src/mob_ai.rs", r"\(3, MobGoalKind::AvoidEntity\(AVOID_OCELOT\)\),"),
            Evidence("src/mob_ai.rs", r"\(3, MobGoalKind::AvoidEntity\(AVOID_CAT\)\),"),
            Evidence("src/mob_ai.rs", r"max_dist: 6\.0,"),
            Evidence("src/mob_ai.rs", r"walk_speed: 1\.0,"),
            Evidence("src/mob_ai.rs", r"sprint_speed: 1\.2,"),
            Evidence("src/mob_ai.rs", r"\.aborted_by\(&\[72, 15\], 6\.0\)"),
        ),
        tests=(Evidence("src/mob_ai.rs", r"fn creeper_flees_cat_and_ocelot_and_aborts_swell\(\)"),),
    ),
    Invariant(
        id="explosion.gamerules",
        group="explosions",
        rule="mobGriefing and the three explosion drop-decay rules keep their "
             "vanilla defaults: true, true, true, false.",
        vanilla="GameRules.<clinit>: mobGriefing true, "
                "blockExplosionDropDecay true, mobExplosionDropDecay true, "
                "tntExplosionDropDecay false",
        probe=SequenceProbe(
            GAME_RULES,
            "<clinit>",
            (
                "String mobGriefing", "iconst_1",
                "String blockExplosionDropDecay", "iconst_1",
                "String mobExplosionDropDecay", "iconst_1",
                "String tntExplosionDropDecay", "iconst_0",
            ),
        ),
        prod=(
            Evidence("src/commands_core.rs", r'\("mobGriefing", true, 1\),'),
            Evidence("src/commands_core.rs", r'\("blockExplosionDropDecay", true, 1\),'),
            Evidence("src/commands_core.rs", r'\("mobExplosionDropDecay", true, 1\),'),
            Evidence("src/commands_core.rs", r'\("tntExplosionDropDecay", true, 0\),'),
            Evidence("src/world_mechanisms.rs", r"fn explosion_drop_decay_enabled\("),
        ),
        tests=(Evidence("src/world_mechanisms.rs",
                        r"fn p2_parity_explosion_drop_decay_rules_and_roll\(\)"),),
    ),
    Invariant(
        id="explosion.drop_decay.mapping",
        group="explosions",
        rule="Level.explode maps the cause to a BlockInteraction: NONE/TRIGGER "
             "never destroy, MOB is KEEP when mobGriefing is off, and the other "
             "arms pick DESTROY_WITH_DECAY from their own rule.",
        vanilla="Level.explode's tableswitch: BLOCK -> the block rule, MOB -> "
                "mobGriefing ? the mob rule : KEEP, TNT -> the TNT rule, "
                "TRIGGER -> TRIGGER_BLOCK",
        probe=SequenceProbe(
            LEVEL,
            "explode",
            (
                "tableswitch",
                field_token(GAME_RULES, "RULE_BLOCK_EXPLOSION_DROP_DECAY"),
                field_token(GAME_RULES, "RULE_MOBGRIEFING"),
                field_token(GAME_RULES, "RULE_MOB_EXPLOSION_DROP_DECAY"),
                field_token(GAME_RULES, "RULE_TNT_EXPLOSION_DROP_DECAY"),
            ),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn block_interaction\(self\) -> ExplosionBlockInteraction"),
            Evidence("src/combat_and_health.rs",
                     r"ExplosionInteraction::Mob if GR_MOB_GRIEFING\.load\(Ordering::Relaxed\) == 0"),
            Evidence("src/combat_and_health.rs", r"ExplosionBlockInteraction::DestroyWithDecay"),
            Evidence("src/combat_and_health.rs", r"ExplosionBlockInteraction::Keep"),
            Evidence("src/combat_and_health.rs", r"ExplosionBlockInteraction::TriggerBlock"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn explosion_live_mob_blast_never_breaks_obsidian_or_ancient_debris\(\)"),),
    ),
    Invariant(
        id="combat.invulnerable.duration",
        group="combat",
        rule="LivingEntity.invulnerableDuration is 20 game ticks.",
        vanilla="LivingEntity.<init> stores `bipush 20` in invulnerableDuration",
        probe=SequenceProbe(
            LIVING,
            "<init>",
            ("bipush        20", field_token(LIVING, "invulnerableDuration")),
        ),
        prod=(Evidence("src/combat_and_health.rs",
                       r"\*invulnerable = server_ticks\(20\) as i32;"),),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn typed_magic_damage_drains_absorption_and_respects_invulnerability\(\)"),),
    ),
    Invariant(
        id="combat.invulnerable.half",
        group="combat",
        rule="While invulnerableTime > 10 a hit only lands the part above "
             "lastHurt, so a half-elapsed window absorbs the smaller hit.",
        vanilla="LivingEntity.hurt: `invulnerableTime > 10.0f` guards the "
                "lastHurt difference; an accepted hit resets it to 20",
        probe=SequenceProbe(
            LIVING,
            "hurt",
            ("float 10.0f", field_token(LIVING, "lastHurt")),
        ),
        prod=(Evidence("src/combat_and_health.rs",
                       r"if \*invulnerable > 10 \{\n\s*if amount <= \*last_hurt \{"
                       r"\n\s*return None;"),),
        tests=(Evidence("src/entity_push.rs",
                        r"const ENTITY_HURT_INVULNERABLE_TICKS: u64 = 10;"),),
    ),
    Invariant(
        id="combat.crit.multiplier",
        group="combat",
        rule="A critical hit multiplies the charge-scaled base by 1.5.",
        vanilla="Player.attack: `ldc 1.5f` applied to the charge-scaled damage "
                "before the enchantment bonus is added",
        probe=SequenceProbe(PLAYER, "attack", ("float 1.5f",)),
        prod=(Evidence("src/combat_and_health.rs",
                       r"scaled_base \* if critical \{ 1\.5 \} else \{ 1\.0 \} \+ scaled_bonus"),),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn p5a_parity_crit_multiplies_scaled_base_only\(\)"),),
    ),
    Invariant(
        id="combat.crit.gate",
        group="combat",
        rule="A crit needs attackStrengthScale > 0.9, a fall, no water/climb, "
             "no blindness, no passenger, a living target and no sprint.",
        vanilla="Player.attack: `float 0.9f` charge gate, fallDistance > 0, "
                "`!onGround`, `!onClimbable`, `!isInWater`, `!hasEffect("
                "BLINDNESS)`, `!isPassenger`, target instanceof LivingEntity, "
                "`!isSprinting`",
        probe=SequenceProbe(PLAYER, "attack", ("float 0.9f", "float 1.5f")),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn is_vanilla_critical_hit\(ctx: &CritContext\) -> bool"),
            Evidence("src/combat_and_health.rs", r"charge > 0\.9"),
            Evidence("src/combat_and_health.rs", r"!ctx\.is_sprinting"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn p5a_parity_vanilla_critical_hit_all_gates\(\)"),),
    ),
    Invariant(
        id="combat.armor.formula",
        group="combat",
        rule="Armor points are clamp(defense - damage/(2 + toughness/4), "
             "defense/5, 20).",
        vanilla="CombatRules.getDamageAfterAbsorb: BASE_ARMOR_TOUGHNESS 2.0f, "
                "NUM_ARMOR_ITEMS 4, MIN_ARMOR_RATIO 0.2f, MAX_ARMOR 20.0f",
        probe=SequenceProbe(
            COMBAT_RULES,
            "getDamageAfterAbsorb",
            ("fconst_2", "float 4.0f", "float 0.2f", "float 20.0f"),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn combat_armored_points\(armor: f64, toughness: f64, raw: f32\) -> f64"),
            Evidence("src/combat_and_health.rs", r"let f = 2\.0 \+ toughness / 4\.0;"),
            Evidence("src/combat_and_health.rs", r"let lo = armor \* 0\.2;"),
            Evidence("src/combat_and_health.rs", r"v\.min\(20\.0\)"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn p1_combat_armor_points_floor_instead_of_rounding\(\)"),),
    ),
    Invariant(
        id="combat.armor.divider",
        group="combat",
        rule="The armored fraction is g/25, so 20 armor points stop 80%.",
        vanilla="CombatRules.ARMOR_PROTECTION_DIVIDER = 25.0f",
        probe=FieldProbe(COMBAT_RULES, "ARMOR_PROTECTION_DIVIDER", "25.0f"),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"1\.0 - player_armored_points\(c, raw\) / 25\.0"),
            Evidence("src/combat_and_health.rs", r"armored_points / 25\.0"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn damage_source_mitigated_skips_armor_only_for_bypassing_sources\(\)"),),
    ),
    Invariant(
        id="combat.enchant.epf_cap",
        group="combat",
        rule="Protection-family EPF is clamped to 20 and each point removes 4% "
             "(1/25), so the enchantment stage stops at 80%.",
        vanilla="CombatRules.getDamageAfterMagicAbsorb: clamp(epf, 0.0f, 20.0f), "
                "then damage * (1 - f/25)",
        probe=SequenceProbe(
            COMBAT_RULES,
            "getDamageAfterMagicAbsorb",
            ("float 20.0f", "float 25.0f"),
        ),
        prod=(
            Evidence("src/combat_and_health.rs", r"epf\.min\(20\)"),
            Evidence("src/combat_and_health.rs", r"1\.0 - 0\.04 \*"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn damage_source_magic_absorb_applies_resistance_then_epf_unless_bypassed\(\)"),),
    ),
    Invariant(
        id="combat.shield.block",
        group="combat",
        rule="A raised shield blocks a frontal hit in the 180 degree arc and "
             "ignores sources tagged BYPASSES_SHIELD and piercing projectiles.",
        vanilla="LivingEntity.isDamageSourceBlocked: BYPASSES_SHIELD, "
                "isBlocking(), the projectile pierce-level escape, then the "
                "view-vector dot product tested with `dcmpg` against 0",
        probe=SequenceProbe(
            LIVING,
            "isDamageSourceBlocked",
            (
                field_token(DAMAGE_TYPE_TAGS, "BYPASSES_SHIELD"),
                method_token(LIVING, "isBlocking"),
                "dcmpg",
            ),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn evaluate_shield_block\(ctx: &ShieldAttackCtx\) -> ShieldBlock"),
            Evidence("src/combat_and_health.rs", r"let dot = ctx\.look\[0\] \* ctx\.to_attacker\[0\]"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn vanilla_combat2_shield_arc_front_180\(\)"),),
    ),
    Invariant(
        id="combat.shield.disable",
        group="combat",
        rule="An axe hit that disables a shield arms a 100-tick shield cooldown.",
        vanilla="Player.disableShield: "
                "getCooldowns().addCooldown(Items.SHIELD, 100), then the "
                "entity-status 30 swing reset",
        probe=SequenceProbe(PLAYER, "disableShield", ("bipush        100",)),
        prod=(
            Evidence("src/combat_and_health.rs", r"const SHIELD_DISABLE_GT: u32 = 100;"),
            Evidence("src/combat_and_health.rs", r"ctx\.attacker_can_disable\.then_some\(SHIELD_DISABLE_GT\)"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn p1_combat_pvp_shield_blocks_on_the_raising_tick\(\)"),),
    ),
    Invariant(
        id="combat.sweep.gate",
        group="combat",
        rule="A sweep needs attackStrengthScale > 0.9, the ground, no sprint "
             "and a non-critical hit, and hits every other living entity within "
             "9.0 blocks squared for 1.0 + SWEEPING_DAMAGE_RATIO times the "
             "charge-scaled damage with 0.4 knockback.",
        vanilla="Player.attack: the sweep branch at `float 0.9f`, the "
                "`dconst_0`/`isSprinting` gates, distanceToSqr < 9.0, "
                "`1.0f +` SWEEPING_DAMAGE_RATIO, `double 0.4` knockback",
        probe=SequenceProbe(
            PLAYER,
            "attack",
            ("float 0.9f", "double 9.0d", "double 0.4000000059604645d"),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn sweeping_attack_gate\(charge: f32, on_ground: bool, sprinting: bool,"
                     r" critical: bool\) -> bool"),
            Evidence("src/combat_and_health.rs",
                     r"charge > 0\.9 && on_ground && !sprinting && !critical"),
            Evidence("src/combat_and_health.rs",
                     r"fn player_sweeping_damage_ratio\(c: &Client\) -> f32"),
            Evidence("src/play_protocol_combat.rs",
                     r"sweep_ratio: player_sweeping_damage_ratio\(me\),"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn p5a_parity_sweeping_gate_speed_and_knockback\(\)"),),
    ),
    Invariant(
        id="food.max",
        group="food",
        rule="foodLevel saturates at 20, and a new FoodData starts full at 20 "
             "with 5.0 saturation.",
        vanilla="FoodData.<init> stores foodLevel 20, lastFoodLevel 20 and "
                "saturationLevel 5.0f; add() clamps to [0, 20]",
        probe=SequenceProbe(FOOD, "<init>", ("bipush        20", "float 5.0f")),
        prod=(
            Evidence("src/player_mechanisms.rs", r"food_level: 20,"),
            Evidence("src/player_mechanisms.rs", r"saturation: 5\.0,"),
            Evidence("src/player_mechanisms.rs",
                     r"food_level\.wrapping_add\(nutrition\)\.clamp\(0, 20\)"),
        ),
        tests=(Evidence("src/player_mechanisms.rs",
                        r"fn eating_clamps_saturation_to_the_updated_food_level\(\)"),),
    ),
    Invariant(
        id="food.exhaustion",
        group="food",
        rule="Exhaustion above 4.0 spends a saturation point first, and only "
             "then a food point on any non-Peaceful difficulty; exhaustion "
             "itself caps at 40.",
        vanilla="FoodData.tick: `float 4.0f` threshold, then saturation-- or "
                "food-- unless difficulty == PEACEFUL; addExhaustion caps at "
                "`float 40.0f`",
        probe=(
            SequenceProbe(FOOD, "tick", ("float 4.0f",)),
            SequenceProbe(FOOD, "addExhaustion", ("float 40.0f",)),
        ),
        prod=(
            Evidence("src/player_mechanisms.rs", r"if self\.exhaustion > 4\.0 \{"),
            Evidence("src/player_mechanisms.rs",
                     r"\} else if difficulty != HungerDifficulty::Peaceful \{"),
            Evidence("src/player_mechanisms.rs", r"self\.exhaustion = 40\.0;"),
        ),
        tests=(Evidence("src/player_mechanisms.rs",
                        r"fn hunger_consumes_one_exhaustion_chunk_with_saturation_first\(\)"),),
    ),
    Invariant(
        id="food.regen.fast",
        group="food",
        rule="At food 20 with any saturation and a damaged player, healing runs "
             "every 10 ticks for min(saturation, 6)/6 health and charges the "
             "same amount as exhaustion.",
        vanilla="FoodData.tick: foodLevel >= 20 && saturationLevel > 0 && "
                "gj(), tickTimer >= 10, `float 6.0f` heal cap",
        probe=SequenceProbe(
            FOOD,
            "tick",
            ("bipush        20", "bipush        10", "float 6.0f"),
        ),
        prod=(
            Evidence("src/player_mechanisms.rs",
                     r"if can_heal && self\.food_level >= 20 && self\.saturation > 0\.0 \{"),
            Evidence("src/player_mechanisms.rs", r"if self\.tick_timer >= 10 \{"),
            Evidence("src/player_mechanisms.rs", r"let spent = self\.saturation\.min\(6\.0\);"),
            Evidence("src/player_mechanisms.rs", r"FoodTick::Heal\(spent / 6\.0\)"),
        ),
        tests=(Evidence("src/player_mechanisms.rs",
                        r"fn hunger_regenerates_at_ten_or_eighty_ticks_and_adds_exhaustion\(\)"),),
    ),
    Invariant(
        id="food.regen.normal",
        group="food",
        rule="At food 18 or more a damaged player heals 1.0 every 80 ticks at "
             "a cost of 6.0 exhaustion.",
        vanilla="FoodData.tick: foodLevel >= 18 && gj(), tickTimer >= 80, "
                "heal(1.0F), addExhaustion(6.0F)",
        probe=SequenceProbe(FOOD, "tick", ("bipush        18", "bipush        80")),
        prod=(
            Evidence("src/player_mechanisms.rs",
                     r"\} else if can_heal && self\.food_level >= 18 \{"),
            Evidence("src/player_mechanisms.rs", r"if self\.tick_timer >= 80 \{"),
            Evidence("src/player_mechanisms.rs",
                     r"self\.add_exhaustion\(6\.0\);\n\s*self\.tick_timer = 0;\n"
                     r"\s*return FoodTick::Heal\(1\.0\);"),
        ),
        tests=(Evidence("src/player_mechanisms.rs",
                        r"fn hunger_uses_post_exhaustion_saturation_and_requests_unclipped_healing\(\)"),),
    ),
    Invariant(
        id="food.starvation",
        group="food",
        rule="At food 0 the player takes 1.0 starve damage every 80 ticks, "
             "gated by difficulty: Easy needs health > 10, Normal health > 1, "
             "Hard always.",
        vanilla="FoodData.tick: foodLevel <= 0, tickTimer >= 80, then "
                "getHealth() > 10.0f || HARD || (getHealth() > 1.0f && NORMAL)",
        probe=SequenceProbe(
            FOOD,
            "tick",
            ("bipush        80", "float 10.0f", "fconst_1"),
        ),
        prod=(
            Evidence("src/player_mechanisms.rs", r"\} else if self\.food_level <= 0 \{"),
            Evidence("src/player_mechanisms.rs", r"if health > 10\.0"),
            Evidence("src/player_mechanisms.rs",
                     r"\|\| difficulty == HungerDifficulty::Hard"),
            Evidence("src/player_mechanisms.rs",
                     r"\|\| \(health > 1\.0 && difficulty == HungerDifficulty::Normal\)"),
        ),
        tests=(Evidence("src/player_mechanisms.rs",
                        r"fn hunger_starves_every_eighty_ticks_with_difficulty_limits\(\)"),),
    ),
    Invariant(
        id="leash.snap",
        group="leash",
        rule="A leash snaps past 10.0 blocks and drops a lead item.",
        vanilla="Leashable.LEASH_TOO_FAR_DIST = 10.0d, the `dcmpl 10.0d` branch "
                "that calls leashTooFarBehaviour()",
        probe=FieldProbe(LEASHABLE, "LEASH_TOO_FAR_DIST", "10.0d"),
        prod=(
            Evidence("src/main.rs",
                     r"fn vanilla_lead_tether\(target_eid: i32, anchor: TetherAnchor\) ->"
                     r" EntityTether \{[\s\S]{0,300}?max_length: 10\.0,"),
            Evidence("src/main.rs", r"if dist > tether\.max_length \{"),
            Evidence("src/main.rs", r"drop_item_on_break: name_to_item\(\"lead\"\)"),
        ),
        tests=(Evidence("src/main.rs", r"fn vanilla_leash_attach_pull_snap_and_drop\(\)"),),
    ),
    Invariant(
        id="leash.elastic",
        group="leash",
        rule="Between 6.0 and 10.0 blocks a leash pulls elastically.",
        vanilla="Leashable.LEASH_ELASTIC_DIST = 6.0d, the `dcmpl 6.0d` branch "
                "that calls elasticRangeLeashBehaviour()",
        probe=FieldProbe(LEASHABLE, "LEASH_ELASTIC_DIST", "6.0d"),
        prod=(
            Evidence("src/main.rs",
                     r"fn vanilla_lead_tether\(target_eid: i32, anchor: TetherAnchor\) ->"
                     r" EntityTether \{[\s\S]{0,300}?elastic_start: 6\.0,"),
            Evidence("src/main.rs",
                     r"\} else if dist > tether\.elastic_start && dist > f64::EPSILON \{"),
            Evidence("src/main.rs",
                     r"assert_eq!\(\(t\.max_length, t\.elastic_start\), \(10\.0, 6\.0\)\);"),
        ),
        tests=(Evidence("src/main.rs", r"fn vanilla_leash_chain_tether_clamps_at_max_length\(\)"),),
    ),
    Invariant(
        id="leash.impulse",
        group="leash",
        rule="The elastic pull is 0.4 * d * d per axis, signed by that axis' "
             "delta.",
        vanilla="Leashable.legacyElasticRangeLeashBehaviour: dx/distance, then "
                "Math.copySign(0.4d * dx * dx, dx) folded into a Vec3 move",
        probe=SequenceProbe(
            LEASHABLE,
            "legacyElasticRangeLeashBehaviour",
            ("double 0.4d", "Math.copySign"),
        ),
        prod=(Evidence("src/main.rs", r"let impulse = \|d: f64\| 0\.4 \* d \* d \* d\.signum\(\);"),),
        tests=(Evidence("src/main.rs", r"fn vanilla_leash_attach_pull_snap_and_drop\(\)"),),
    ),
    Invariant(
        id="leash.cross_dimension",
        group="leash",
        rule="A leash never crosses dimensions: a holder in another dimension "
             "snaps it.",
        vanilla="Leashable.tickLeash reads level() on both the leashed entity "
                "and its holder and only pulls while they are equal "
                "(`if_acmpne` past the whole pull block)",
        probe=SequenceProbe(
            LEASHABLE,
            "tickLeash",
            (
                method_token("net.minecraft.world.entity.Entity", "level"),
                method_token("net.minecraft.world.entity.Entity", "level"),
                "if_acmpne",
            ),
        ),
        prod=(
            Evidence("src/main.rs", r"if adim != tdim \{"),
            Evidence("src/main.rs",
                     r"// Vanilla leashes never cross dimensions; the same snap applies\."),
        ),
        tests=(Evidence("src/main.rs", r"fn vanilla_leash_fence_hitch_reanchors_and_knot_break_detaches\(\)"),),
    ),
    Invariant(
        id="leash.knot.survives",
        group="leash",
        rule="A fence knot dies the tick its fence block is gone, detaching "
             "every leash it held.",
        vanilla="LeashFenceKnotEntity.survives: "
                "`level.getBlockState(pos).is(BlockTags.FENCES)`",
        probe=SequenceProbe(
            KNOT,
            "survives",
            (
                method_token("net.minecraft.world.entity.Entity", "level"),
                field_token(BLOCK_TAGS, "FENCES"),
            ),
        ),
        prod=(
            Evidence("src/main.rs", r"fn leash_knot_survival_tick\(\)"),
            Evidence("src/main.rs", r"break_leash_knot\(eid\);"),
        ),
        tests=(Evidence("src/main.rs",
                        r"fn vanilla_leash_fence_hitch_reanchors_and_knot_break_detaches\(\)"),),
    ),
    Invariant(
        id="leash.knot.fence_tag_owner",
        group="leash",
        rule="The knot's survival predicate is the `minecraft:fences` block tag, "
             "not a block-id name shape.",
        vanilla="LeashFenceKnotEntity.survives reads BlockTags.FENCES through "
                "BlockState.is(TagKey)",
        probe=SequenceProbe(KNOT, "survives", (field_token(BLOCK_TAGS, "FENCES"),)),
        prod=(Evidence("src/main.rs", r"is_tag\(|blocks_in_tag"),),
        tests=(Evidence("src/main.rs", r"fn leash_knot_uses_the_fence_tag\(\)"),),
    ),
    Invariant(
        id="effects.resistance",
        group="effects",
        rule="Resistance reduces damage by 20% per (amplifier + 1), floored at "
             "zero: (25 - 5*(amp+1)) / 25.",
        vanilla="LivingEntity.getDamageAfterMagicAbsorb: hasEffect("
                "MobEffects.DAMAGE_RESISTANCE) -> i = (amplifier + 1) * 5, "
                "j = 25 - i, damage * j / 25",
        probe=SequenceProbe(
            LIVING,
            "getDamageAfterMagicAbsorb",
            (field_token(EFFECTS, "DAMAGE_RESISTANCE"), "iconst_5", "bipush        25"),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"fn resistance_damage_factor\(c: &Client\) -> f64 \{"
                     r"[\s\S]{0,500}?\(25\.0 - 5\.0 \* \(amp as f64 \+ 1\.0\)\) / 25\.0"),
        ),
        tests=(Evidence("src/combat_and_health.rs",
                        r"fn damage_source_magic_absorb_applies_resistance_then_epf_unless_bypassed\(\)"),),
    ),
    Invariant(
        id="effects.hunger_exhaustion",
        group="effects",
        rule="The Hunger effect charges 0.005 exhaustion per (amplifier + 1) "
             "each tick.",
        vanilla="HungerMobEffect.applyEffectTick: "
                "`ldc 0.005f`, `amplifier + 1`, `fmul`, then "
                "Player.causeFoodExhaustion",
        probe=SequenceProbe(
            HUNGER_EFFECT,
            "applyEffectTick",
            (
                "float 0.005f",
                "iconst_1",
                "fmul",
                method_token(PLAYER, "causeFoodExhaustion"),
            ),
        ),
        prod=(
            Evidence("src/combat_and_health.rs",
                     r"\.map_or\(0\.0, \|effect\| 0\.005 \* \(effect\.amp as f32 \+ 1\.0\)\);"),
            Evidence("src/effects.rs", r"fn hunger_exhaustion_per_tick\(amplifier: i32\) -> f32"),
        ),
        tests=(Evidence("src/effect_tests.rs",
                        r"assert_eq!\(hunger_exhaustion_per_tick\(0\), 0\.005\);"),),
    ),
)

#: Shrink-only: every entry here is a FAIL today. When its invariant starts
#: passing the audit reports a stale entry, because a ledger that cannot shrink
#: is a waiver rather than a measurement.
TRACKED_GAPS = {
    "leash.knot.fence_tag_owner": Gap(
        detail="src/main.rs judges knot survival with "
               "`!reg.name_of(block).ends_with(\"_fence\")`, a block-id name "
               "shape, while vanilla's LeashFenceKnotEntity.survives is "
               "`getBlockState(pos).is(BlockTags.FENCES)`. The two agree on the "
               "built-in fence blocks, but a pack-added block in the "
               "`minecraft:fences` tag, or a vanilla block whose id is not a "
               "fence, moves the predicate. Owning it needs the `minecraft:fences` "
               "tag exposed through the block registry the way the other tags "
               "are, so this waits on that accessor rather than on a second "
               "name check.",
        kind="implementation",
    ),
}


# ---------- the pinned mappings and the jar ----------


class Mappings:
    """Pinned Mojang mappings, official name -> obfuscated name and back."""

    def __init__(self, path):
        self.path = Path(path)
        if not self.path.is_file():
            raise SpecError(f"mappings absent: {self.path}")
        try:
            text = self.path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:
            raise SpecError(f"mappings unreadable: {error}") from None
        self.classes = {}
        self.fields = {}
        self.methods = {}
        owner = None
        for line in text.splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            match = _CLASS_LINE.match(line)
            if match:
                owner = match.group(2)
                self.classes[match.group(1)] = owner
                continue
            if owner is None:
                continue
            match = _MEMBER_LINE.match(line)
            if not match:
                continue
            _type, name, args, obf = match.groups()
            table = self.methods if args is not None else self.fields
            table.setdefault(owner, {}).setdefault(name, set()).add(obf)
        self._by_named = dict(self.classes)
        self.sha256 = hashlib.sha256(text.encode("utf-8", "replace")).hexdigest()

    def names_class(self, named):
        """Whether this mapping set names `named` at all."""
        return named in self._by_named

    def obf_class(self, named):
        obf = self._by_named.get(named)
        if obf is None:
            raise SpecError(f"pinned mappings do not name the class {named}")
        return obf

    def obf_field(self, named, member):
        obf = self.obf_class(named)
        names = sorted(self.fields.get(obf, {}).get(member, ()))
        if len(names) != 1:
            raise SpecError(
                f"pinned mappings resolve {named}.{member} to {names or 'nothing'}; "
                "a field probe needs exactly one obfuscated name"
            )
        return names[0]

    def obf_methods(self, named, member):
        obf = self.obf_class(named)
        names = sorted(self.methods.get(obf, {}).get(member, ()))
        if not names:
            raise SpecError(f"pinned mappings resolve {named}.{member} to nothing")
        return names


def sha1_of(path):
    digest = hashlib.sha1()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def find_mappings(explicit):
    """The pinned mappings file: `--mappings`, then env, then a local cache.

    A discovered file only counts when it names every class the spec probes: a
    client-only or truncated mapping set resolves `Level` but not `PrimedTnt`,
    and taking it anyway would turn a wrong input into a bytecode "drift".
    """
    if explicit is not None:
        return Path(explicit)
    override = os.environ.get(MAPPINGS_ENV)
    if override:
        return Path(override)
    needed = sorted({probe.cls for inv in SPEC for probe in probes_of(inv)})
    candidates = [
        Path.home() / ".cache/megu-audit/server-1.21.1.txt",
        Path.home() / ".cache/megu-audit/client-1.21.1.txt",
    ]
    candidates.extend(sorted((Path.home() / ".cache").glob("*/mc121/server.txt")))
    candidates.extend(sorted((Path.home() / ".cache").glob("*/mc121/client.txt")))
    seen = []
    for candidate in candidates:
        if not candidate.is_file():
            continue
        try:
            mappings = Mappings(candidate)
        except SpecError as error:
            seen.append(f"{candidate} ({error})")
            continue
        missing = [name for name in needed if not mappings.names_class(name)]
        if not missing:
            return candidate
        seen.append(f"{candidate} (no {missing[0]})")
    raise SpecError(
        "no usable Mojang mappings found; pass --mappings PATH or set "
        f"{MAPPINGS_ENV}. The mappings are a user-supplied local input, so the "
        "jar's obfuscated names cannot be resolved without them. Tried: "
        + (", ".join(seen) if seen else "nothing")
    )


class Oracle:
    """`javap` over the pinned jar's nested server jar, read-only."""

    def __init__(self, jar, mappings):
        self.jar = Path(jar)
        if not self.jar.is_file():
            raise SpecError(f"pinned jar absent: {self.jar}")
        digest = sha1_of(self.jar)
        if digest != JAR_SHA1:
            raise SpecError(
                f"{self.jar} is not the pinned 1.21.1 server jar: sha1 {digest}, "
                f"expected {JAR_SHA1}"
            )
        self.sha1 = digest
        self.mappings = mappings
        if shutil.which("javap") is None:
            raise SpecError("javap is not on PATH; the bytecode probes need a JDK")
        self._work = tempfile.TemporaryDirectory(prefix="megu-combat-spec-")
        self._cache = {}
        self._constant_cache = {}
        try:
            with zipfile.ZipFile(io.BytesIO(self.jar.read_bytes())) as outer:
                if NESTED_JAR not in outer.namelist():
                    raise SpecError(f"{self.jar} has no {NESTED_JAR} member")
                payload = outer.read(NESTED_JAR)
        except (OSError, zipfile.BadZipFile) as error:
            raise SpecError(f"{self.jar} is unreadable: {error}") from None
        self.inner = Path(self._work.name) / "server-game.jar"
        self.inner.write_bytes(payload)

    def close(self):
        self._work.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.close()
        return False

    def _javap(self, obf, flags):
        command = ["javap", *flags, "-cp", str(self.inner), obf]
        try:
            result = subprocess.run(command, capture_output=True, text=True, timeout=180)
        except (OSError, subprocess.SubprocessError) as error:
            raise SpecError(f"javap failed on {obf}: {error}") from None
        if result.returncode != 0:
            raise SpecError(
                f"javap could not read {obf}: {result.stderr.strip() or 'no stderr'}"
            )
        return result.stdout

    def disassembly(self, obf):
        if obf not in self._cache:
            self._cache[obf] = self._javap(obf, ("-c", "-p"))
        return self._cache[obf]

    def constants(self, obf):
        if obf not in self._constant_cache:
            self._constant_cache[obf] = self._javap(obf, ("-p", "-constants"))
        return self._constant_cache[obf]


# ---------- bytecode reading ----------


def method_blocks(text):
    """`[(header, [instruction line])]` for every method `javap -c` printed.

    A header is a two-space-indented line ending in `;` that names a method:
    a declaration with an argument list, or `static {};`.
    """
    blocks = []
    header = None
    for line in text.splitlines():
        if _METHOD_HEADER.match(line) and ("(" in line or line.strip() == "static {};"):
            header = line.strip()
            blocks.append((header, []))
            continue
        if header is None or not blocks:
            continue
        if re.match(r"^\s+\d+:", line) or line.strip().startswith("Code:"):
            blocks[-1][1].append(line)
    return blocks


def constant_fields(text):
    """`{obf name: value}` for every `static final` field with a ConstantValue."""
    values = {}
    for line in text.splitlines():
        match = _CONSTANT_LINE.match(line)
        if match and "static" in line and "=" in line:
            values[match.group("name")] = match.group("value").strip()
    return values


def _literal(text):
    """A regex for a literal `javap` fragment, tolerant of column padding."""
    return r"\s+".join(re.escape(part) for part in text.split())


def token_regex(oracle, token, home):
    """Resolve a probe token to a regex over one method's `javap` text.

    `javap` prints a member reference with or without the owner prefix — `Field
    ce:I` and `Field dcw$a.d:Ldcw$a` are both normal, and which one appears
    depends on how javac emitted the constant-pool entry rather than on whether
    the member is inherited. The prefix is therefore optional in the pattern.
    """
    if isinstance(token, str):
        return _literal(token)
    kind = token[0]
    if kind == "class":
        return rf"class\s+{re.escape(oracle.mappings.obf_class(token[1]))}\b"
    if kind == "field":
        obf_cls = oracle.mappings.obf_class(token[1])
        obf = oracle.mappings.obf_field(token[1], token[2])
        return rf"Field\s+(?:{re.escape(obf_cls)}\.)?{re.escape(obf)}:"
    if kind == "method":
        obf_cls = oracle.mappings.obf_class(token[1])
        obf = oracle.mappings.obf_methods(token[1], token[2])[0]
        return rf"Method\s+(?:{re.escape(obf_cls)}\.)?{re.escape(obf)}:"
    raise SpecError(f"unknown probe token {token!r}")


def run_probe(oracle, probe):
    """Re-derive one invariant's vanilla half from bytecode, fail closed."""
    obf_cls = oracle.mappings.obf_class(probe.cls)
    if isinstance(probe, FieldProbe):
        fields = constant_fields(oracle.constants(obf_cls))
        obf = oracle.mappings.obf_field(probe.cls, probe.member)
        if obf not in fields:
            raise SpecError(
                f"{probe.cls}.{probe.member} ({obf}) carries no ConstantValue in "
                f"{oracle.inner.name}; the pin names a field the jar does not "
                "state as a compile-time constant"
            )
        found = fields[obf]
        if found != probe.value:
            raise SpecError(
                f"{probe.cls}.{probe.member} is {found!r} in the pinned jar, not "
                f"the pinned {probe.value!r}"
            )
        return {"probe": "constant", "class": probe.cls, "member": probe.member,
                "obf": obf, "value": found}

    if probe.member in ("<init>", "<clinit>"):
        needles = [f" {obf_cls}(" if probe.member == "<init>" else "static {};"]
    else:
        needles = [f" {obf}(" for obf in oracle.mappings.obf_methods(probe.cls, probe.member)]
    patterns = [token_regex(oracle, token, probe.cls) for token in probe.tokens]
    wanted = ", ".join(patterns)
    for header, body in method_blocks(oracle.disassembly(obf_cls)):
        if not any(needle in header for needle in needles):
            continue
        text = "\n".join(body)
        cursor = 0
        matched = []
        for pattern in patterns:
            found = re.search(pattern, text[cursor:])
            if found is None:
                break
            matched.append(found.group(0))
            cursor += found.end()
        else:
            return {
                "probe": "sequence",
                "class": probe.cls,
                "member": probe.member,
                "header": header,
                "tokens": [token if isinstance(token, str) else token[0]
                           for token in probe.tokens],
                "matched": matched,
            }
    raise SpecError(
        f"{probe.cls}.{probe.member} ({', '.join(needles)}) does not carry the "
        f"pinned token sequence [{wanted}]; either the pin or the jar is wrong"
    )


# ---------- the audit ----------


def read_source(root, rel):
    path = Path(root) / rel
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None


def check(root, evidence):
    """Every `(path, pattern)` anchor that the tree does not carry."""
    missing = []
    for item in evidence:
        text = read_source(root, item.path)
        if text is None:
            missing.append(f"{item.path}: file is missing")
        elif not re.search(item.pattern, text, re.MULTILINE):
            missing.append(f"{item.path}: /{item.pattern}/ did not match")
    return missing


def audit(root, spec=SPEC, gaps=None):
    """Audit Megu's source and tests. Returns `(report, failed)`."""
    gaps = TRACKED_GAPS if gaps is None else gaps
    root = Path(root)
    if not root.is_dir():
        raise SpecError(f"--root is not a directory: {root}")
    by_id = {inv.id: inv for inv in spec}
    problems = []
    declared = []
    counts = {group: 0 for group in GROUPS}
    for inv in spec:
        counts[inv.group] = counts.get(inv.group, 0) + 1
        missing = check(root, inv.prod)
        if missing:
            blocked = ("implementation", missing)
        else:
            missing = check(root, inv.tests)
            blocked = ("regression test", missing) if missing else None
        if blocked is None:
            continue
        if inv.id in gaps:
            declared.append((inv.id, blocked[0], gaps[inv.id].detail))
        else:
            problems.append((inv.id, *blocked))
    for identifier, gap in sorted(gaps.items()):
        if identifier not in by_id:
            problems.append((identifier, "ledger",
                             [f"TRACKED_GAPS names no invariant; the ledger and "
                              f"the {len(spec)} entry spec have drifted"]))
            continue
        inv = by_id[identifier]
        if not check(root, inv.prod) and not check(root, inv.tests):
            problems.append((identifier, "stale ledger", [
                f"the invariant now holds ({gap.kind}), so this entry is a "
                "waiver instead of a measurement; remove it from TRACKED_GAPS"
            ]))
    report = {
        "schema": SCHEMA,
        "mode": "audit",
        "root": root.name,
        "invariants": len(spec),
        "groups": {group: counts[group] for group in GROUPS if counts.get(group)},
        "gaps": [{"id": identifier, "kind": kind, "detail": detail}
                 for identifier, kind, detail in declared],
        "findings": [{"id": identifier, "kind": kind, "reasons": reasons}
                     for identifier, kind, reasons in problems],
    }
    return report, bool(problems)


def extract(jar, mappings_path):
    """Re-derive every invariant's vanilla half from the pinned jar."""
    mappings = Mappings(mappings_path)
    with Oracle(jar, mappings) as oracle:
        evidence = []
        for inv in SPEC:
            derived = [run_probe(oracle, probe) for probe in probes_of(inv)]
            evidence.append({
                "id": inv.id,
                "group": inv.group,
                "rule": inv.rule,
                "evidence": derived,
            })
        report = {
            "schema": SCHEMA,
            "mode": "extract",
            "jar_sha1": oracle.sha1,
            "nested": NESTED_JAR,
            "mappings_sha256": mappings.sha256,
            "invariants": len(SPEC),
            "groups": {group: sum(1 for inv in SPEC if inv.group == group)
                       for group in GROUPS
                       if any(inv.group == group for inv in SPEC)},
            "derived": sorted(evidence, key=lambda row: row["id"]),
        }
    return report


def render(report, as_json):
    if as_json:
        return json.dumps(report, indent=2, sort_keys=True) + "\n"
    lines = []
    if report["mode"] == "extract":
        lines.append(
            f"combat/survival spec: {report['invariants']} invariant(s) re-derived "
            f"from server.jar sha1 {report['jar_sha1']}"
        )
        for row in report["derived"]:
            details = ", ".join(
                item.get("value") or item.get("header") or "?" for item in row["evidence"]
            )
            lines.append(f"  OK   {row['id']}  <- {details}")
        return "\n".join(lines) + "\n"
    lines.append(
        f"combat/survival spec: {report['invariants']} invariant(s) audited in "
        f"{report['root']}"
    )
    for row in report["gaps"]:
        lines.append(f"  GAP  {row['id']} ({row['kind']}) {row['detail']}")
    for row in report["findings"]:
        lines.append(f"  FAIL {row['id']} ({row['kind']})")
        lines.extend(f"         {reason}" for reason in row["reasons"])
    if not report["findings"]:
        held = report["invariants"] - len(report["gaps"])
        lines.append(f"  {held}/{report['invariants']} invariants hold")
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--extract", action="store_true",
                      help="re-derive the invariant set from the pinned server jar")
    mode.add_argument("--audit", action="store_true",
                      help="check Megu's source and tests (hermetic, no jar)")
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR,
                        help=f"pinned 1.21.1 server jar (default: {DEFAULT_JAR})")
    parser.add_argument("--mappings", type=Path, default=None,
                        help=f"Mojang mappings (default: ${MAPPINGS_ENV} or a local cache)")
    parser.add_argument("--root", type=Path, default=ROOT,
                        help="tree to audit (default: this repository)")
    parser.add_argument("--json", action="store_true", help="machine-readable report")
    args = parser.parse_args(argv)
    try:
        if args.extract:
            report = extract(args.jar, find_mappings(args.mappings))
        else:
            report, failed = audit(args.root)
    except SpecError as error:
        print(f"combat/survival spec: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(render(report, args.json))
    return 1 if report.get("findings") else 0


if __name__ == "__main__":
    raise SystemExit(main())
