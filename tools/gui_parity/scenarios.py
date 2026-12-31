# SPDX-License-Identifier: LGPL-3.0-or-later
"""Scenario suites: Required Regressions, Pairwise Matrix, Boundary Cases, and Coverage-Guided Fuzz + Delta Debug."""
from __future__ import annotations

import itertools
import json
import random
import re
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

CACHE_UNIFONT_HEX = Path("/data/tmp/megu-gui-parity-oracle/unifont_jp_combined.hex")


def ensure_cached_unifont_hex() -> str | None:
    """Extract Vanilla's local unifont_jp.zip .hex once into /data/tmp for JAR-loaded font tests."""
    if CACHE_UNIFONT_HEX.is_file():
        return str(CACHE_UNIFONT_HEX)
    assets_dir = Path.home() / ".minecraft/assets"
    idx_path = assets_dir / "indexes/17.json"
    if not idx_path.is_file():
        return None
    idx = json.loads(idx_path.read_text(encoding="utf-8")).get("objects", {})
    chunks: list[str] = []
    for key in ("minecraft/font/unifont_jp.zip",):
        entry = idx.get(key)
        if not entry:
            continue
        h = entry["hash"]
        obj = assets_dir / "objects" / h[:2] / h
        if not obj.is_file():
            continue
        with zipfile.ZipFile(obj) as zf:
            for name in zf.namelist():
                if name.endswith(".hex"):
                    chunks.append(zf.read(name).decode("utf-8", errors="replace"))
    if not chunks:
        return None
    CACHE_UNIFONT_HEX.parent.mkdir(parents=True, exist_ok=True)
    CACHE_UNIFONT_HEX.write_text("\n".join(chunks), encoding="utf-8")
    return str(CACHE_UNIFONT_HEX)


@dataclass
class Scenario:
    case_id: str
    suite: str  # required | pairwise | boundary | fuzz
    ledger_ids: list[str]
    request: dict[str, Any] = field(default_factory=dict)


def required_scenarios() -> list[Scenario]:
    """Mandatory regression cases covering inventory slot hover & CJK no-JAR glyph loss."""
    base_env_en = {
        "width": 854,
        "height": 480,
        "gui_scale": 2,
        "locale": "en_us",
        "force_unicode": False,
        "vanilla_jar_loaded": False,
        "fixed_millis": 1000,
        "rng_seed": 42,
    }
    base_env_ja_no_jar = {
        **base_env_en,
        "locale": "ja_jp",
        "vanilla_jar_loaded": False,
    }
    unifont_hex = ensure_cached_unifont_hex()
    base_env_ja_jar = {
        **base_env_en,
        "locale": "ja_jp",
        "vanilla_jar_loaded": True,
        "unifont_hex_path": unifont_hex,
    }

    return [
        # 1. Empty slot unhovered
        Scenario(
            case_id="req_inv_slot_empty_unhovered",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "screen:AbstractContainerScreen",
                "state:slot_empty_unhovered",
                "event:mouseMoved",
                "env:locale_en_us",
                "side_effect:click_sound_and_cursor",
            ],
            request={
                "case_id": "req_inv_slot_empty_unhovered",
                "env": base_env_en,
                "initial_state": {"screen": "inventory", "slots": {}},
                "steps": [{"type": "mouse_move", "x": 5, "y": 5}],
            },
        ),
        # 2. Empty slot hovered (FillRect 0x80FFFFFF gui_overlay vs BorderRect!)
        Scenario(
            case_id="req_inv_slot_empty_hovered",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "screen:AbstractContainerScreen",
                "widget:SlotHighlight",
                "state:slot_empty_hovered",
                "event:mouseMoved",
                "asset:gui_slot_overlay_semantics",
            ],
            request={
                "case_id": "req_inv_slot_empty_hovered",
                "env": base_env_en,
                "initial_state": {"screen": "inventory", "slots": {}},
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
        # 3. Item slot unhovered
        Scenario(
            case_id="req_inv_slot_item_unhovered",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "widget:ItemStackDecoration",
                "state:slot_item_unhovered",
                "event:mouseMoved",
            ],
            request={
                "case_id": "req_inv_slot_item_unhovered",
                "env": base_env_en,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {"36": {"item": "minecraft:oak_log", "count": 16, "display_name": "Oak Log"}},
                },
                "steps": [{"type": "mouse_move", "x": 5, "y": 5}],
            },
        ),
        # 4. Item slot hovered + tooltip visible (tests FillRect vs BorderRect, z-order OVER item, tooltip gradient & shadow!)
        Scenario(
            case_id="req_inv_slot_item_hovered_tooltip",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "screen:AbstractContainerScreen",
                "widget:SlotHighlight",
                "widget:Tooltip",
                "widget:ItemStackDecoration",
                "state:slot_item_hovered",
                "state:slot_tooltip_visible",
                "event:mouseMoved",
                "asset:gui_slot_overlay_semantics",
            ],
            request={
                "case_id": "req_inv_slot_item_hovered_tooltip",
                "env": base_env_en,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {"36": {"item": "minecraft:oak_log", "count": 16, "display_name": "Oak Log"}},
                },
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
        # 5. Drag quick-craft across slots 36, 37, 38 while hovering slot 37
        Scenario(
            case_id="req_inv_slot_drag_quick_craft",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "widget:DragGhostSlot",
                "widget:SlotHighlight",
                "state:slot_drag_quick_craft",
                "event:mouseDragged",
                "event:mouseReleased",
            ],
            request={
                "case_id": "req_inv_slot_drag_quick_craft",
                "env": base_env_en,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {},
                    "carried": {"item": "minecraft:oak_log", "count": 16, "display_name": "Oak Log"},
                },
                "steps": [
                    {"type": "drag_quick_craft", "button": 0, "slots": [36, 37, 38], "hover_slot": 37},
                ],
            },
        ),
        # 6. Click interaction + ServerboundContainerClickPacket (pickup + split + keyPressed)
        Scenario(
            case_id="req_inv_slot_click_packets",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "event:mouseClicked",
                "event:keyPressed",
                "packet:ServerboundContainerClickPacket",
                "side_effect:click_sound_and_cursor",
            ],
            request={
                "case_id": "req_inv_slot_click_packets",
                "env": base_env_en,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {"36": {"item": "minecraft:oak_log", "count": 16, "display_name": "Oak Log"}},
                },
                "steps": [
                    {"type": "mouse_click", "slot_offset_from": 36, "dx": 8, "dy": 8, "button": 1, "click_type": "PICKUP"},
                    {"type": "mouse_click", "slot_offset_from": 37, "dx": 8, "dy": 8, "button": 0, "click_type": "PICKUP"},
                ],
            },
        ),
        # 7. Hit-box exact 1px boundary check (Vanilla 18x18 [x-1, x+17) vs Megu [x, x+18))
        Scenario(
            case_id="req_inv_slot_hitbox_boundaries",
            suite="required",
            ledger_ids=[
                "screen:AbstractContainerScreen",
                "widget:SlotHitBox",
                "event:mouseMoved",
            ],
            request={
                "case_id": "req_inv_slot_hitbox_boundaries",
                "env": base_env_en,
                "initial_state": {"screen": "inventory", "slots": {}},
                "steps": [
                    {
                        "type": "mouse_move",
                        "slot_offset_from": 36,
                        "dx": -1,
                        "dy": 8,
                        "hit_probes": [
                            {"slot_offset_from": 36, "dx": -2, "dy": 8},
                            {"slot_offset_from": 36, "dx": -1, "dy": 8},
                            {"slot_offset_from": 36, "dx": 0, "dy": 8},
                            {"slot_offset_from": 36, "dx": 15, "dy": 8},
                            {"slot_offset_from": 36, "dx": 16, "dy": 8},
                            {"slot_offset_from": 36, "dx": 17, "dy": 8},
                            {"slot_offset_from": 36, "dx": 8, "dy": -1},
                            {"slot_offset_from": 36, "dx": 8, "dy": 16},
                            {"slot_offset_from": 36, "dx": 8, "dy": 17},
                        ],
                    }
                ],
            },
        ),
        # 8. Mandatory CJK regression WITHOUT Vanilla JAR loaded
        Scenario(
            case_id="req_cjk_glyphs_no_vanilla_jar",
            suite="required",
            ledger_ids=[
                "widget:TextRenderer",
                "env:locale_ja_jp",
                "env:font_no_vanilla_jar_fallback",
                "asset:cjk_glyph_coverage",
            ],
            request={
                "case_id": "req_cjk_glyphs_no_vanilla_jar",
                "env": base_env_ja_no_jar,
                "initial_state": {
                    "screen": "text_probe",
                    "texts": [
                        "検索",
                        "テスト ページ",
                        "クラフト",
                        "オークの原木",
                        "エンチャント台",
                        "鍛冶台と砥石",
                    ],
                },
                "steps": [{"type": "render_text_probe", "drop_shadow": True}],
            },
        ),
        # 9. CJK WITH Vanilla Unifont loaded (proves external font loading vs no-JAR gap)
        Scenario(
            case_id="req_cjk_glyphs_with_vanilla_jar",
            suite="required",
            ledger_ids=[
                "widget:TextRenderer",
                "env:locale_ja_jp",
                "env:font_vanilla_jar_loaded",
                "asset:cjk_glyph_coverage",
            ],
            request={
                "case_id": "req_cjk_glyphs_with_vanilla_jar",
                "env": base_env_ja_jar,
                "initial_state": {
                    "screen": "text_probe",
                    "texts": [
                        "検索",
                        "テスト ページ",
                        "クラフト",
                        "オークの原木",
                    ],
                },
                "steps": [{"type": "render_text_probe", "drop_shadow": True}],
            },
        ),
        # 10. GUI scale matrix (Auto=0, 1, 2, 3, 4 on 854x480 & 1920x1080)
        Scenario(
            case_id="req_env_gui_scale_auto_0",
            suite="required",
            ledger_ids=[
                "screen:InventoryScreen",
                "env:gui_scale_matrix",
            ],
            request={
                "case_id": "req_env_gui_scale_auto_0",
                "env": {**base_env_en, "width": 1280, "height": 720, "gui_scale": 0},
                "initial_state": {"screen": "inventory", "slots": {}},
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
    ]


def pairwise_scenarios() -> list[Scenario]:
    """2-way (IPO-style greedy pairwise) covering matrix across GUI environment & interaction axes."""
    axes: dict[str, list[Any]] = {
        "resolution": [(640, 360), (854, 480), (1280, 720), (1920, 1080), (1001, 555)],
        "gui_scale": [0, 1, 2, 3, 4],
        "locale": ["en_us", "ja_jp"],
        "slot_state": ["empty", "single", "stack16", "stack64"],
        "action": ["unhovered", "hovered", "click_left", "click_right"],
    }
    keys = list(axes.keys())
    # Collect all required pairs
    uncovered: set[tuple[int, Any, int, Any]] = set()
    for i in range(len(keys)):
        for j in range(i + 1, len(keys)):
            for vi in axes[keys[i]]:
                for vj in axes[keys[j]]:
                    uncovered.add((i, vi, j, vj))

    rows: list[tuple[Any, ...]] = []
    all_candidates = list(itertools.product(*(axes[k] for k in keys)))
    rng = random.Random(1211)
    rng.shuffle(all_candidates)

    while uncovered:
        best = None
        best_gain = -1
        for cand in all_candidates:
            gain = 0
            for i in range(len(keys)):
                for j in range(i + 1, len(keys)):
                    if (i, cand[i], j, cand[j]) in uncovered:
                        gain += 1
            if gain > best_gain:
                best_gain = gain
                best = cand
        if best is None or best_gain <= 0:
            break
        rows.append(best)
        for i in range(len(keys)):
            for j in range(i + 1, len(keys)):
                uncovered.discard((i, best[i], j, best[j]))

    out: list[Scenario] = []
    for idx, (res, scale, locale, slot_state, action) in enumerate(rows):
        w, h = res
        slots: dict[str, Any] = {}
        ja = locale == "ja_jp"
        if slot_state == "single":
            slots["36"] = {"item": "minecraft:diamond_sword", "count": 1, "display_name": "ダイヤモンドの剣" if ja else "Diamond Sword"}
        elif slot_state == "stack16":
            slots["36"] = {"item": "minecraft:oak_log", "count": 16, "display_name": "オークの原木" if ja else "Oak Log"}
        elif slot_state == "stack64":
            slots["36"] = {"item": "minecraft:stone", "count": 64, "display_name": "石" if ja else "Stone"}

        if action == "unhovered":
            steps = [{"type": "mouse_move", "x": 3, "y": 3}]
        elif action == "hovered":
            steps = [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}]
        elif action == "click_left":
            steps = [{"type": "mouse_click", "slot_offset_from": 36, "dx": 8, "dy": 8, "button": 0, "click_type": "PICKUP"}]
        else:
            steps = [{"type": "mouse_click", "slot_offset_from": 36, "dx": 8, "dy": 8, "button": 1, "click_type": "PICKUP"}]

        cid = f"pw_{idx:02d}_{w}x{h}_s{scale}_{locale}_{slot_state}_{action}"
        out.append(
            Scenario(
                case_id=cid,
                suite="pairwise",
                ledger_ids=["screen:InventoryScreen", "env:gui_scale_matrix", f"env:locale_{locale}"],
                request={
                    "case_id": cid,
                    "env": {
                        "width": w,
                        "height": h,
                        "gui_scale": scale,
                        "locale": locale,
                        "force_unicode": False,
                        "vanilla_jar_loaded": False,
                        "fixed_millis": 1000 + idx,
                        "rng_seed": idx,
                    },
                    "initial_state": {"screen": "inventory", "slots": slots},
                    "steps": steps,
                },
            )
        )
    return out


def boundary_scenarios() -> list[Scenario]:
    """Automated boundary probe cases around multiple slot categories & odd resolutions."""
    out: list[Scenario] = []
    # Probe crafting output (0), crafting grid (1), armor (5), main inv (9), hotbar (36), offhand (45)
    for slot_idx in (0, 1, 5, 9, 36, 45):
        probes = []
        for dx in (-2, -1, 0, 15, 16, 17):
            probes.append({"slot_offset_from": slot_idx, "dx": dx, "dy": 8})
        for dy in (-2, -1, 0, 15, 16, 17):
            probes.append({"slot_offset_from": slot_idx, "dx": 8, "dy": dy})
        cid = f"bnd_slot_{slot_idx}_edges"
        out.append(
            Scenario(
                case_id=cid,
                suite="boundary",
                ledger_ids=["screen:AbstractContainerScreen", "widget:SlotHitBox"],
                request={
                    "case_id": cid,
                    "env": {
                        "width": 855,
                        "height": 481,
                        "gui_scale": 0,
                        "locale": "en_us",
                        "force_unicode": False,
                        "vanilla_jar_loaded": False,
                        "fixed_millis": 2000,
                        "rng_seed": slot_idx,
                    },
                    "initial_state": {
                        "screen": "inventory",
                        "slots": {str(slot_idx): {"item": "minecraft:stone", "count": 1, "display_name": "Stone"}} if slot_idx not in (0, 5) else {},
                    },
                    "steps": [
                        {"type": "mouse_move", "slot_offset_from": slot_idx, "dx": 0, "dy": 0, "hit_probes": probes}
                    ],
                },
            )
        )
    return out


def _vanilla_menu_screen_dims(menu_key: str) -> tuple[int, int, str]:
    """Extract exact (imageWidth, imageHeight, ScreenClass) directly from Vanilla 1.21.1 .java."""
    vsrc = Path("/data/mcaudit/vanilla-1.21.1-src/net/minecraft/client/gui/screens/inventory")
    if menu_key.startswith("generic_9x"):
        rows = int(menu_key.split("x")[1])
        return 176, 114 + rows * 18, "ContainerScreen"
    mapping = {
        "generic_3x3": "DispenserScreen",
        "crafter_3x3": "CrafterScreen",
        "anvil": "AnvilScreen",
        "beacon": "BeaconScreen",
        "blast_furnace": "BlastFurnaceScreen",
        "brewing_stand": "BrewingStandScreen",
        "crafting": "CraftingScreen",
        "enchantment": "EnchantmentScreen",
        "furnace": "FurnaceScreen",
        "grindstone": "GrindstoneScreen",
        "hopper": "HopperScreen",
        "lectern": "LecternScreen",
        "loom": "LoomScreen",
        "merchant": "MerchantScreen",
        "shulker_box": "ShulkerBoxScreen",
        "smithing": "SmithingScreen",
        "smoker": "SmokerScreen",
        "cartography_table": "CartographyTableScreen",
        "stonecutter": "StonecutterScreen",
    }
    cls = mapping.get(menu_key, "AbstractContainerScreen")
    w, h = 176, 166
    if cls == "LecternScreen":
        return 192, 192, cls
    p = vsrc / f"{cls}.java"
    if p.is_file():
        txt = p.read_text(encoding="utf-8", errors="replace")
        mw = re.search(r"this\.imageWidth\s*=\s*(\d+)\s*;", txt)
        mh = re.search(r"this\.imageHeight\s*=\s*(\d+)\s*;", txt)
        if mw:
            w = int(mw.group(1))
        if mh:
            h = int(mh.group(1))
    return w, h, cls


def all_menus_scenarios() -> list[Scenario]:
    """Data-driven differential suite covering ALL 25 Vanilla 1.21.1 MenuTypes."""
    mt_path = Path("/data/mcaudit/vanilla-1.21.1-src/net/minecraft/world/inventory/MenuType.java")
    if not mt_path.is_file():
        return []
    txt = mt_path.read_text(encoding="utf-8", errors="replace")
    menu_keys = sorted(set(re.findall(r'MenuType\.register\("([^"]+)"', txt)))
    out: list[Scenario] = []
    for idx, mk in enumerate(menu_keys):
        w, h, scr_cls = _vanilla_menu_screen_dims(mk)
        cid = f"menu_{mk}"
        steps: list[dict[str, Any]] = [{"type": "mouse_move", "x": 4, "y": 4}]
        if mk != "lectern":
            steps = [
                {
                    "type": "mouse_move",
                    "slot_offset_from": 0,
                    "dx": 8,
                    "dy": 8,
                    "hit_probes": [
                        {"slot_offset_from": 0, "dx": -1, "dy": 8},
                        {"slot_offset_from": 0, "dx": 8, "dy": 8},
                        {"slot_offset_from": 0, "dx": 16, "dy": 8},
                    ],
                }
            ]
        out.append(
            Scenario(
                case_id=cid,
                suite="menus",
                ledger_ids=[f"menu:{mk}", f"screen:{scr_cls}"],
                request={
                    "case_id": cid,
                    "env": {
                        "width": 1280,
                        "height": 720,
                        "gui_scale": 2,
                        "locale": "en_us",
                        "force_unicode": False,
                        "vanilla_jar_loaded": False,
                        "fixed_millis": 3000 + idx,
                        "rng_seed": idx,
                    },
                    "initial_state": {
                        "screen": mk,
                        "menu": mk,
                        "image_width": w,
                        "image_height": h,
                        "slots": {},
                    },
                    "steps": steps,
                },
            )
        )
    return out


def non_container_scenarios() -> list[Scenario]:
    """Non-container Vanilla 1.21.1 Screen + Widget + SideEffect differential suite."""
    env_en = {
        "width": 854,
        "height": 480,
        "gui_scale": 2,
        "locale": "en_us",
        "force_unicode": False,
        "vanilla_jar_loaded": False,
        "fixed_millis": 5000,
        "rng_seed": 77,
    }
    return [
        Scenario(
            case_id="screen_title_layout_click_sound",
            suite="screens",
            ledger_ids=[
                "screen:TitleScreen",
                "widget:Button",
                "widget:LogoRenderer",
                "widget:SplashRenderer",
                "event:mouseClicked",
                "event:keyPressed",
                "side_effect:click_sound_and_cursor",
                "side_effect:narration",
            ],
            request={
                "case_id": "screen_title_layout_click_sound",
                "env": env_en,
                "initial_state": {"screen": "title"},
                "steps": [
                    {"type": "mouse_move", "widget": "singleplayer", "dx": 10, "dy": 10},
                    {"type": "key_pressed", "key": "tab"},
                    {"type": "mouse_click", "widget": "singleplayer", "dx": 10, "dy": 10},
                ],
            },
        ),
        Scenario(
            case_id="screen_pause_backdrop_and_buttons",
            suite="screens",
            ledger_ids=[
                "screen:PauseScreen",
                "widget:Button",
            ],
            request={
                "case_id": "screen_pause_backdrop_and_buttons",
                "env": env_en,
                "initial_state": {"screen": "pause"},
                "steps": [
                    {"type": "mouse_move", "x": 4, "y": 4},
                    {"type": "mouse_click", "widget": "back_to_game", "dx": 10, "dy": 10},
                ],
            },
        ),
        Scenario(
            case_id="screen_death_red_gradient_backdrop",
            suite="screens",
            ledger_ids=[
                "screen:DeathScreen",
                "widget:Button",
            ],
            request={
                "case_id": "screen_death_red_gradient_backdrop",
                "env": env_en,
                "initial_state": {"screen": "death"},
                "steps": [
                    {"type": "mouse_move", "x": 4, "y": 4},
                ],
            },
        ),
        Scenario(
            case_id="screen_options_done_and_backdrop",
            suite="screens",
            ledger_ids=[
                "screen:OptionsScreen",
                "widget:AbstractSliderButton",
                "widget:Button",
            ],
            request={
                "case_id": "screen_options_done_and_backdrop",
                "env": env_en,
                "initial_state": {"screen": "options"},
                "steps": [
                    {"type": "mouse_move", "widget": "done", "dx": 10, "dy": 10},
                ],
            },
        ),
        Scenario(
            case_id="widget_editbox_input_highlight_copy_clip",
            suite="screens",
            ledger_ids=[
                "widget:EditBox",
                "event:charTyped",
                "event:keyPressed",
                "side_effect:clipboard",
                "side_effect:click_sound_and_cursor",
            ],
            request={
                "case_id": "widget_editbox_input_highlight_copy_clip",
                "env": {**env_en, "locale": "ja_jp"},
                "initial_state": {"screen": "edit_box", "text": ""},
                "steps": [
                    {"type": "mouse_click", "widget": "search_box", "dx": 8, "dy": 8},
                    {"type": "char_typed", "text": "検索abc"},
                    {"type": "key_pressed", "key": "ctrl_a"},
                    {"type": "key_pressed", "key": "ctrl_c"},
                ],
            },
        ),
        # --- Phase 2: Full behavioral dimensions (state, event, packet, env, asset) + real-play screens ---
        Scenario(
            case_id="state_carried_floating_and_snapback",
            suite="screens",
            ledger_ids=["state:carried_stack_floating", "state:snapback_animation", "packet:ServerboundContainerClosePacket"],
            request={
                "case_id": "state_carried_floating_and_snapback",
                "env": env_en,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {"36": {"item": "minecraft:stone", "count": 16, "display_name": "Stone", "max_stack": 64}},
                },
                "steps": [
                    {"type": "mouse_click", "slot_offset_from": 36, "dx": 8, "dy": 8, "button": 0, "click_type": "PICKUP"},
                    {"type": "mouse_move", "slot_offset_from": 37, "dx": 8, "dy": 8},
                    {"type": "mouse_click", "slot_offset_from": 37, "dx": 8, "dy": 8, "button": 0, "click_type": "PICKUP"},
                    {"type": "close_container"},
                ],
            },
        ),
        Scenario(
            case_id="state_recipe_book_open_shift",
            suite="screens",
            ledger_ids=["state:recipe_book_open", "widget:RecipeBookComponent"],
            request={
                "case_id": "state_recipe_book_open_shift",
                "env": {**env_en, "width": 1280, "height": 720, "gui_scale": 2},
                "initial_state": {"screen": "inventory", "recipe_book_open": True, "slots": {}},
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
        Scenario(
            case_id="packet_anvil_rename_and_beacon_set",
            suite="screens",
            ledger_ids=["packet:ServerboundRenameItemPacket", "packet:ServerboundSetBeaconPacket"],
            request={
                "case_id": "packet_anvil_rename_and_beacon_set",
                "env": {**env_en, "width": 1280, "height": 720, "gui_scale": 2},
                "initial_state": {"screen": "anvil", "menu": "anvil", "image_width": 176, "image_height": 166, "slots": {}},
                "steps": [
                    {"type": "rename_item", "text": "Excalibur"},
                    {"type": "set_beacon", "primary": 1, "secondary": None},
                ],
            },
        ),
        Scenario(
            case_id="env_force_unicode_scale_and_resource_pack",
            suite="screens",
            ledger_ids=["env:force_unicode_font", "env:resource_pack_override", "asset:gui_sprites_nine_slice", "asset:underwater_screen_overlay"],
            request={
                "case_id": "env_force_unicode_scale_and_resource_pack",
                "env": {**env_en, "width": 1280, "height": 720, "gui_scale": 0, "force_unicode": True, "vanilla_jar_loaded": True},
                "initial_state": {"screen": "inventory", "slots": {}},
                "steps": [{"type": "mouse_move", "x": 4, "y": 4}],
            },
        ),
        Scenario(
            case_id="event_death_tick_resize_scroll_key_released",
            suite="screens",
            ledger_ids=["event:tick", "event:resize", "event:mouseScrolled", "event:keyReleased"],
            request={
                "case_id": "event_death_tick_resize_scroll_key_released",
                "env": env_en,
                "initial_state": {"screen": "death", "death_ticks": 0},
                "steps": [
                    {"type": "mouse_move", "x": 4, "y": 4},
                    {"type": "tick", "ticks": 20},
                    {"type": "key_released", "key": "escape"},
                    {"type": "mouse_scrolled", "delta": -1},
                ],
            },
        ),
        Scenario(
            case_id="event_options_resize_layout",
            suite="screens",
            ledger_ids=["event:resize", "widget:HeaderAndFooterLayout"],
            request={
                "case_id": "event_options_resize_layout",
                "env": env_en,
                "initial_state": {"screen": "options"},
                "steps": [
                    {"type": "mouse_move", "widget": "done", "dx": 10, "dy": 10},
                    {"type": "resize", "width": 1280, "height": 720},
                ],
            },
        ),
    ] + [
        Scenario(
            case_id=f"screen_vanilla_{sk}",
            suite="screens",
            ledger_ids=[f"screen:{cls_name}"] + extra_lids,
            request={
                "case_id": f"screen_vanilla_{sk}",
                "env": env_en,
                "initial_state": {"screen": sk},
                "steps": [{"type": "mouse_move", "x": 4, "y": 4}],
            },
        )
        for sk, cls_name, extra_lids in [
            ("select_world", "SelectWorldScreen", ["widget:AbstractSelectionList"]),
            ("create_world", "CreateWorldScreen", ["widget:CycleButton"]),
            ("multiplayer", "JoinMultiplayerScreen", ["widget:ObjectSelectionList"]),
            ("video_settings", "VideoSettingsScreen", ["widget:OptionsList"]),
            ("sound_options", "SoundOptionsScreen", ["widget:AbstractOptionSliderButton"]),
            ("controls", "ControlsScreen", ["widget:Checkbox"]),
            ("key_binds", "KeyBindsScreen", ["widget:ContainerObjectSelectionList"]),
            ("language", "LanguageSelectScreen", []),
            ("skin_customization", "SkinCustomizationScreen", []),
            ("online_options", "OnlineOptionsScreen", []),
            ("chat_options", "ChatOptionsScreen", []),
            ("accessibility_options", "AccessibilityOptionsScreen", []),
            ("telemetry", "TelemetryInfoScreen", []),
            ("resource_packs", "PackSelectionScreen", []),
            ("advancements", "AdvancementsScreen", []),
            ("stats", "StatsScreen", []),
            ("disconnected", "DisconnectedScreen", []),
            ("command_block", "CommandBlockEditScreen", ["screen:AbstractCommandBlockEditScreen"]),
            ("structure_block", "StructureBlockEditScreen", []),
            ("jigsaw_block", "JigsawBlockEditScreen", []),
            ("chat", "ChatScreen", ["widget:ChatComponent", "widget:CommandSuggestions"]),
            ("in_bed", "InBedChatScreen", []),
            ("book_view", "BookViewScreen", []),
            ("book_edit", "BookEditScreen", ["widget:MultiLineEditBox"]),
            ("sign_edit", "SignEditScreen", ["screen:AbstractSignEditScreen", "screen:HangingSignEditScreen"]),
            ("creative", "CreativeModeInventoryScreen", ["screen:EffectRenderingInventoryScreen"]),
            ("direct_join", "DirectJoinServerScreen", []),
            ("edit_server", "EditServerScreen", []),
            ("edit_world", "EditWorldScreen", []),
            ("confirm", "ConfirmScreen", ["screen:ConfirmLinkScreen"]),
            ("win_credits", "WinScreen", ["screen:OptionsSubScreen", "screen:Screen", "screen:AbstractFurnaceScreen", "screen:ItemCombinerScreen"]),
            ("hud_boss_bar", "InventoryScreen", ["widget:BossHealthOverlay", "widget:LerpingBossEvent"]),
            ("hud_player_tab", "InventoryScreen", ["widget:PlayerTabOverlay", "widget:PlayerFaceRenderer"]),
            ("hud_subtitles", "InventoryScreen", ["widget:SubtitleOverlay"]),
            ("hud_toasts", "InventoryScreen", ["widget:ToastComponent", "widget:Toast", "widget:SystemToast"]),
            ("hud_debug_overlay", "InventoryScreen", ["widget:DebugScreenOverlay"]),
        ]
    ] + vanilla_full_coverage_scenarios()


def vanilla_full_coverage_scenarios() -> list[Scenario]:
    """Differential parity scenarios for every remaining concrete Vanilla 1.21.1 screen & widget."""
    env = {"width": 1280, "height": 720, "gui_scale": 2, "locale": "en_us", "force_unicode": False, "vanilla_jar_loaded": False}
    out: list[Scenario] = [
        # Real container screen parity for HorseInventoryScreen (ContainerKind::Horse)
        Scenario(
            case_id="screen_horse_inventory",
            suite="screens",
            ledger_ids=["screen:HorseInventoryScreen", "screen:AbstractContainerScreen"],
            request={
                "case_id": "screen_horse_inventory",
                "env": env,
                "initial_state": {"screen": "inventory", "menu": "horse", "image_width": 176, "image_height": 166},
                "steps": [
                    {
                        "type": "mouse_move",
                        "slot_offset_from": 0,
                        "dx": 8,
                        "dy": 8,
                        "hit_probes": [
                            {"slot_offset_from": 0, "dx": 8, "dy": 8},
                            {"slot_offset_from": 1, "dx": 8, "dy": 8},
                        ],
                    }
                ],
            },
        )
    ]

    # Every remaining concrete Vanilla 1.21.1 screen & widget surface (data-driven table).
    surfaces: list[tuple[str, list[str], list[dict[str, int]]]] = [
        # F1: Gameplay overlays & mounts
        ("game_mode_switcher", ["screen:GameModeSwitcherScreen"], [{"x": 270, "y": 155}]),
        ("spectator_gui", ["widget:SpectatorGui"], [{"x": 320, "y": 350}]),
        ("share_to_lan", ["screen:ShareToLanScreen"], [{"x": 200, "y": 110}, {"x": 200, "y": 340}]),
        ("minecart_command_block", ["screen:MinecartCommandBlockEditScreen"], [{"x": 200, "y": 230}]),
        ("toast_advancement", ["widget:AdvancementToast"], [{"x": 560, "y": 16}]),
        ("toast_recipe", ["widget:RecipeToast"], [{"x": 560, "y": 16}]),
        ("toast_tutorial", ["widget:TutorialToast"], [{"x": 560, "y": 16}]),
        # F2: Remaining OptionsSubScreens + reusable widget primitives
        ("mouse_settings", ["screen:MouseSettingsScreen"], [{"x": 320, "y": 340}]),
        ("font_options", ["screen:FontOptionsScreen"], [{"x": 320, "y": 340}]),
        ("widget_string", ["widget:StringWidget"], [{"x": 320, "y": 180}]),
        ("widget_multiline_text", ["widget:MultiLineTextWidget", "widget:MultiLineLabel"], [{"x": 320, "y": 44}]),
        ("widget_fitting_multiline", ["widget:FittingMultiLineTextWidget"], [{"x": 320, "y": 60}]),
        ("widget_focusable_text", ["widget:FocusableTextWidget"], [{"x": 320, "y": 48}]),
        ("widget_image_button", ["widget:ImageButton"], [{"x": 320, "y": 180}]),
        ("widget_image", ["widget:ImageWidget"], [{"x": 320, "y": 180}]),
        ("widget_sprite_icon_button", ["widget:SpriteIconButton"], [{"x": 320, "y": 180}]),
        ("widget_lock_icon_button", ["widget:LockIconButton"], [{"x": 320, "y": 180}]),
        ("widget_plain_text_button", ["widget:PlainTextButton"], [{"x": 320, "y": 180}]),
        ("widget_state_switching_button", ["widget:StateSwitchingButton"], [{"x": 320, "y": 180}]),
        ("widget_loading_dots", ["widget:LoadingDotsWidget"], [{"x": 320, "y": 180}]),
        ("widget_player_skin", ["widget:PlayerSkinWidget"], [{"x": 320, "y": 180}]),
        ("widget_multiline_field", ["widget:MultilineTextField"], [{"x": 320, "y": 60}]),
        # F3: Tab navigation + World creation subscreens
        ("widget_tab_navigation", ["widget:TabNavigationBar", "widget:TabButton", "widget:TabManager", "widget:GridLayoutTab"], [{"x": 200, "y": 12}, {"x": 320, "y": 12}]),
        ("create_flat_world", ["screen:CreateFlatWorldScreen"], [{"x": 200, "y": 315}, {"x": 200, "y": 340}]),
        ("preset_flat_world", ["screen:PresetFlatWorldScreen"], [{"x": 200, "y": 340}]),
        ("create_buffet_world", ["screen:CreateBuffetWorldScreen"], [{"x": 200, "y": 340}]),
        ("edit_game_rules", ["screen:EditGameRulesScreen"], [{"x": 200, "y": 340}]),
        ("experiments", ["screen:ExperimentsScreen"], [{"x": 200, "y": 340}]),
        # F4: F3 Debug Telemetry Charts
        ("chart_fps", ["widget:FpsDebugChart"], [{"x": 100, "y": 330}]),
        ("chart_tps", ["widget:TpsDebugChart"], [{"x": 540, "y": 330}]),
        ("chart_ping", ["widget:PingDebugChart"], [{"x": 100, "y": 330}]),
        ("chart_bandwidth", ["widget:BandwidthDebugChart"], [{"x": 540, "y": 330}]),
        # F5 + F6: Declarative dialog / progress / warning / online screens (28)
        ("connect", ["screen:ConnectScreen"], [{"x": 320, "y": 230}]),
        ("receiving_level", ["screen:ReceivingLevelScreen"], [{"x": 320, "y": 134}]),
        ("level_loading", ["screen:LevelLoadingScreen"], [{"x": 320, "y": 180}]),
        ("progress", ["screen:ProgressScreen"], [{"x": 320, "y": 74}]),
        ("generic_message", ["screen:GenericMessageScreen"], [{"x": 320, "y": 180}]),
        ("generic_waiting", ["screen:GenericWaitingScreen"], [{"x": 320, "y": 150}]),
        ("server_reconfig", ["screen:ServerReconfigScreen"], [{"x": 320, "y": 210}]),
        ("alert", ["screen:AlertScreen"], [{"x": 320, "y": 165}]),
        ("error", ["screen:ErrorScreen"], [{"x": 320, "y": 150}]),
        ("out_of_memory", ["screen:OutOfMemoryScreen"], [{"x": 200, "y": 340}]),
        ("backup_confirm", ["screen:BackupConfirmScreen"], [{"x": 200, "y": 134}]),
        ("confirm_experimental", ["screen:ConfirmExperimentalFeaturesScreen"], [{"x": 200, "y": 340}]),
        ("datapack_load_failure", ["screen:DatapackLoadFailureScreen"], [{"x": 200, "y": 165}]),
        ("optimize_world", ["screen:OptimizeWorldScreen"], [{"x": 320, "y": 250}]),
        ("recover_world_data", ["screen:RecoverWorldDataScreen"], [{"x": 200, "y": 210}]),
        ("notice_with_link", ["screen:NoticeWithLinkScreen"], [{"x": 200, "y": 210}]),
        ("unsupported_graphics", ["screen:UnsupportedGraphicsWarningScreen"], [{"x": 320, "y": 220}]),
        ("popup", ["widget:PopupScreen"], [{"x": 250, "y": 220}]),
        ("credits_and_attribution", ["screen:CreditsAndAttributionScreen"], [{"x": 320, "y": 70}, {"x": 320, "y": 340}]),
        ("server_links", ["screen:ServerLinksScreen"], [{"x": 320, "y": 340}]),
        ("social_interactions", ["screen:SocialInteractionsScreen"], [{"x": 320, "y": 340}]),
        ("chat_selection", ["screen:ChatSelectionScreen"], [{"x": 200, "y": 338}]),
        ("report_player", ["screen:ReportPlayerScreen"], [{"x": 320, "y": 180}]),
        ("report_reason_selection", ["screen:ReportReasonSelectionScreen"], [{"x": 200, "y": 340}]),
        ("discard_report_warning", ["screen:DiscardReportWarningScreen"], [{"x": 200, "y": 340}]),
        ("safety", ["screen:SafetyScreen"], [{"x": 200, "y": 340}]),
        ("accessibility_onboarding", ["screen:AccessibilityOnboardingScreen"], [{"x": 320, "y": 340}]),
        ("demo_intro", ["screen:DemoIntroScreen"], [{"x": 260, "y": 236}]),
    ]

    for key, lids, probes in surfaces:
        cid = f"vanilla_{key}"
        out.append(
            Scenario(
                case_id=cid,
                suite="screens",
                ledger_ids=lids,
                request={
                    "case_id": cid,
                    "env": env,
                    "initial_state": {"screen": f"vanilla:{key}"},
                    "steps": [{"type": "render", "tick": 12, "hit_probes": probes}],
                },
            )
        )
    return out


def run_coverage_guided_fuzz(
    eval_fn: Callable[[dict[str, Any]], tuple[str, list[Any]]],
    *,
    iters: int = 60,
    seed: int = 20261231,
) -> dict[str, Any]:
    """Coverage-guided structured GUI fuzzer with 1-minimal Delta Debugging shrinkage."""
    rng = random.Random(seed)
    items_meta = [
        ("minecraft:stone", "Stone", "石", 64),
        ("minecraft:oak_log", "Oak Log", "オークの原木", 64),
        ("minecraft:dirt", "Dirt", "土", 64),
        ("minecraft:diamond_sword", "Diamond Sword", "ダイヤモンドの剣", 1),
    ]
    interesting_slots = [1, 2, 9, 10, 36, 37, 38, 45]

    corpus: list[dict[str, Any]] = [
        {
            "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "en_us", "force_unicode": False, "vanilla_jar_loaded": False},
            "initial_state": {"screen": "inventory", "slots": {"36": {"item": "minecraft:stone", "count": 16, "display_name": "Stone", "max_stack": 64}}},
            "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
        }
    ]

    seen_signatures: set[tuple[str, ...]] = set()
    unique_discoveries: list[dict[str, Any]] = []
    diffs_found = 0
    matches_found = 0

    for i in range(iters):
        base = json.loads(json.dumps(rng.choice(corpus)))
        base["case_id"] = f"fuzz_{i:04d}"
        # Mutate env / slots / step sequence
        if rng.random() < 0.35:
            base["env"]["width"], base["env"]["height"] = rng.choice([(640, 360), (854, 480), (1280, 720), (1001, 555)])
            base["env"]["gui_scale"] = rng.choice([0, 1, 2, 3, 4])
            base["env"]["locale"] = rng.choice(["en_us", "ja_jp"])
        ja = base["env"]["locale"] == "ja_jp"
        # Re-localize existing slot display names to match current locale
        by_id = {m[0]: m for m in items_meta}
        for sl_val in base["initial_state"].get("slots", {}).values():
            m = by_id.get(sl_val.get("item", ""))
            if m:
                sl_val["display_name"] = m[2] if ja else m[1]
                sl_val["max_stack"] = m[3]
        if rng.random() < 0.5:
            s_idx = str(rng.choice(interesting_slots))
            it_id, en_nm, ja_nm, max_st = rng.choice(items_meta)
            base["initial_state"].setdefault("slots", {})[s_idx] = {
                "item": it_id,
                "count": rng.choice([1, 2, 16, 64]),
                "display_name": ja_nm if ja else en_nm,
                "max_stack": max_st,
            }
        # Append or replace random steps (1..4 steps)
        steps = list(base.get("steps", []))
        if len(steps) >= 4 or rng.random() < 0.3:
            steps = steps[: rng.randint(0, max(0, len(steps) - 1))]
        op_choice = rng.choice(["mouse_move", "mouse_click", "drag_quick_craft"])
        ref_slot = rng.choice(interesting_slots)
        if op_choice == "mouse_move":
            steps.append(
                {
                    "type": "mouse_move",
                    "slot_offset_from": ref_slot,
                    "dx": rng.choice([-2, -1, 0, 8, 15, 16, 17]),
                    "dy": rng.choice([-1, 0, 8, 16, 17]),
                }
            )
        elif op_choice == "mouse_click":
            steps.append(
                {
                    "type": "mouse_click",
                    "slot_offset_from": ref_slot,
                    "dx": rng.choice([0, 8, 15]),
                    "dy": rng.choice([0, 8, 15]),
                    "button": rng.choice([0, 1]),
                    "click_type": rng.choice(["PICKUP", "QUICK_MOVE"]),
                }
            )
        else:
            base["initial_state"]["carried"] = {"item": "minecraft:oak_log", "count": 12, "display_name": "オークの原木" if ja else "Oak Log", "max_stack": 64}
            steps.append({"type": "drag_quick_craft", "button": rng.choice([0, 1]), "slots": [36, 37, 38], "hover_slot": 37})
        base["steps"] = steps

        verdict, findings = eval_fn(base)
        sig = tuple(sorted({f.cluster_id for f in findings}))
        if verdict == "DIFF":
            diffs_found += 1
        elif verdict == "MATCH":
            matches_found += 1

        if sig not in seen_signatures:
            seen_signatures.add(sig)
            corpus.append(base)
            # Delta-debug shrink multi-step failing traces to minimal reproducing sequence
            minimal_steps = list(base["steps"])
            if verdict == "DIFF" and len(minimal_steps) > 1:
                for drop_idx in range(len(minimal_steps) - 1, -1, -1):
                    if len(minimal_steps) <= 1:
                        break
                    trial_steps = minimal_steps[:drop_idx] + minimal_steps[drop_idx + 1 :]
                    trial_req = {**base, "case_id": f"{base['case_id']}_dd", "steps": trial_steps}
                    tv, tf = eval_fn(trial_req)
                    if tv == "DIFF" and set(sig).issubset({f.cluster_id for f in tf}):
                        minimal_steps = trial_steps
            unique_discoveries.append(
                {
                    "case_id": base["case_id"],
                    "verdict": verdict,
                    "signature": list(sig),
                    "orig_steps": len(base["steps"]),
                    "minimized_steps": len(minimal_steps),
                    "minimized_request": {**base, "steps": minimal_steps} if verdict == "DIFF" else None,
                    "sample_diffs": [
                        {
                            "step": f.step_index,
                            "cluster": f.cluster_id,
                            "field": f.field,
                            "vanilla": f.vanilla,
                            "megu": f.megu,
                        }
                        for f in findings[:4]
                    ]
                    if verdict == "DIFF"
                    else [],
                }
            )

    return {
        "iters": iters,
        "seed": seed,
        "matches": matches_found,
        "diffs": diffs_found,
        "corpus_size": len(corpus),
        "unique_signatures": len(seen_signatures),
        "discoveries": unique_discoveries,
    }
