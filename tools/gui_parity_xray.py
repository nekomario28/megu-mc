#!/usr/bin/env python3
"""Zero-quota Vanilla 1.21.1 GUI Parity X-ray.

Directly parses decompiled Vanilla 1.21.1 Java sources
(`/data/mcaudit/vanilla-1.21.1-src/net/minecraft/...`) and diffs numerical
geometry, slot coordinates, workstation controls, dedicated textures, HUD/death/
creative pixel metrics, and container click/drag/hotkey behavior against Megu's
`client-ui` and `client-gpu` implementations.

Usage:
  python3 tools/gui_parity_xray.py
  python3 tools/gui_parity_xray.py --strict
  python3 tools/gui_parity_xray.py --json
"""
from __future__ import annotations

import argparse
import json
import pathlib
import re
from dataclasses import dataclass, asdict
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
VANILLA_SRC = pathlib.Path("/data/mcaudit/vanilla-1.21.1-src")


@dataclass
class Finding:
    category: str
    screen: str
    field: str
    vanilla: Any
    megu: Any
    location: str
    severity: str = "ERROR"  # ERROR | WARN
    note: str = ""


def _read_vanilla(rel: str) -> str:
    p = VANILLA_SRC / rel
    if not p.is_file():
        raise FileNotFoundError(f"Vanilla 1.21.1 source missing: {p}")
    return p.read_text(encoding="utf-8", errors="replace")


def _read_megu(rel: str) -> str:
    return (REPO_ROOT / rel).read_text(encoding="utf-8", errors="replace")


def _find_line(text: str, pattern: str) -> int:
    for idx, line in enumerate(text.splitlines(), 1):
        if re.search(pattern, line):
            return idx
    return 1


# ---------------------------------------------------------------------------
# Vanilla 1.21.1 extractors (parsed directly from .java)
# ---------------------------------------------------------------------------

def _vanilla_screen_dims(screen_java: str, default_w: int = 176, default_h: int = 166) -> tuple[int, int]:
    txt = _read_vanilla(f"net/minecraft/client/gui/screens/inventory/{screen_java}")
    w, h = default_w, default_h
    mw = re.search(r"this\.imageWidth\s*=\s*(\d+)\s*;", txt)
    mh = re.search(r"this\.imageHeight\s*=\s*(\d+)\s*;", txt)
    if mw:
        w = int(mw.group(1))
    if mh:
        h = int(mh.group(1))
    return w, h


def _vanilla_screen_bg_texture(screen_java: str) -> str | None:
    txt = _read_vanilla(f"net/minecraft/client/gui/screens/inventory/{screen_java}")
    for m in re.finditer(r'withDefaultNamespace\("(textures/gui/[^"]+\.png)"\)', txt):
        return m.group(1).removeprefix("textures/gui/")
    return None


def _vanilla_player_inv_origin(menu_java: str) -> tuple[int, int] | None:
    """Extract standard 3x9 player inventory (x0, y0) from a *Menu.java file."""
    txt = _read_vanilla(f"net/minecraft/world/inventory/{menu_java}")
    # Pattern 0: HorseInventoryMenu uses `8 + $$10 * 18, 102 + $$9 * 18 + -18` -> 84 (must run before Pattern 1!)
    m = re.search(
        r"addSlot\(new Slot\([^,]+,\s*[^,]+\*\s*9\s*\+\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\s*\+\s*(-?\d+)",
        txt,
    )
    if m:
        return int(m.group(1)), int(m.group(2)) + int(m.group(3))
    # Pattern 1b: HopperMenu uses `8 + $$6 * 18, $$5 * 18 + 51` (swapped addends)
    m = re.search(
        r"addSlot\(new Slot\([^,]+,\s*[^,]+\*\s*9\s*\+\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*\$\$\d+\s*\*\s*18\s*\+\s*(\d+)",
        txt,
    )
    if m:
        return int(m.group(1)), int(m.group(2))
    # Pattern 1: addSlot(new Slot(..., x0 + col * 18, y0 + row * 18))
    m = re.search(
        r"addSlot\(new Slot\([^,]+,\s*[^,]+\*\s*9\s*\+\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18",
        txt,
    )
    if m:
        return int(m.group(1)), int(m.group(2))
    # Pattern 2: ItemCombinerMenu (AnvilMenu / SmithingMenu inherit from it)
    if menu_java in ("AnvilMenu.java", "SmithingMenu.java"):
        return _vanilla_player_inv_origin("ItemCombinerMenu.java")
    # Pattern 3: Furnace/BlastFurnace/Smoker inherit from AbstractFurnaceMenu
    if menu_java in ("FurnaceMenu.java", "BlastFurnaceMenu.java", "SmokerMenu.java"):
        return _vanilla_player_inv_origin("AbstractFurnaceMenu.java")
    # Pattern 4: InventoryMenu uses `8 + $$6 * 18, 84 + $$5 * 18`
    m = re.search(r"addSlot\(new Slot\([^,]+,\s*\$\$\d+\s*\+\s*\(\$\$\d+\s*\+\s*1\)\s*\*\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18", txt)
    if m:
        return int(m.group(1)), int(m.group(2))
    # Pattern 5: CrafterMenu uses `8 + ... * 18, 84 + ... * 18`
    m = re.search(r"8\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18", txt)
    if m:
        return 8, int(m.group(1))
    return None


def _vanilla_container_slots(menu_key: str) -> list[tuple[int, int, int]]:
    """Parse exact (slot_index, x, y) container slots directly from Vanilla 1.21.1 *Menu.java."""
    if menu_key.startswith("generic_9x"):
        rows = int(menu_key.split("x")[1])
        txt = _read_vanilla("net/minecraft/world/inventory/ChestMenu.java")
        m = re.search(r"addSlot\(new Slot\(\$\$\d+,\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)\)", txt)
        assert m, "ChestMenu slot formula not found"
        x0, y0 = int(m.group(1)), int(m.group(2))
        return [(r * 9 + c, x0 + c * 18, y0 + r * 18) for r in range(rows) for c in range(9)]

    if menu_key == "generic_3x3":
        txt = _read_vanilla("net/minecraft/world/inventory/DispenserMenu.java")
        m = re.search(r"addSlot\(new Slot\(\$\$\d+,\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*3,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)\)", txt)
        assert m, "DispenserMenu slot formula not found"
        x0, y0 = int(m.group(1)), int(m.group(2))
        return [(r * 3 + c, x0 + c * 18, y0 + r * 18) for r in range(3) for c in range(3)]

    if menu_key == "crafter_3x3":
        txt = _read_vanilla("net/minecraft/world/inventory/CrafterMenu.java")
        m = re.search(r"CrafterSlot\([^,]+,\s*[^,]+,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18", txt)
        assert m, "CrafterMenu grid slot formula not found"
        x0, y0 = int(m.group(1)), int(m.group(2))
        out = [(r * 3 + c, x0 + c * 18, y0 + r * 18) for r in range(3) for c in range(3)]
        mr = re.search(r"NonInteractiveResultSlot\([^,]+,\s*\d+,\s*(\d+),\s*(\d+)\)", txt)
        assert mr, "CrafterMenu result slot not found"
        # Result slot is added AFTER 9 crafter + 27 inv + 9 hotbar = index 45
        out.append((45, int(mr.group(1)), int(mr.group(2))))
        return out

    if menu_key in ("anvil", "smithing"):
        fname = "AnvilMenu.java" if menu_key == "anvil" else "SmithingMenu.java"
        txt = _read_vanilla(f"net/minecraft/world/inventory/{fname}")
        slots: list[tuple[int, int, int]] = []
        for m in re.finditer(r"with(?:Result)?Slot\((\d+),\s*(\d+),\s*(\d+)", txt):
            slots.append((int(m.group(1)), int(m.group(2)), int(m.group(3))))
        return slots

    if menu_key == "beacon":
        txt = _read_vanilla("net/minecraft/world/inventory/BeaconMenu.java")
        m = re.search(r"new PaymentSlot\(this,\s*this\.beacon,\s*(\d+),\s*(\d+),\s*(\d+)\)", txt)
        assert m, "BeaconMenu payment slot not found"
        return [(int(m.group(1)), int(m.group(2)), int(m.group(3)))]

    if menu_key in ("furnace", "blast_furnace", "smoker"):
        txt = _read_vanilla("net/minecraft/world/inventory/AbstractFurnaceMenu.java")
        slots = []
        for idx, pat in enumerate([
            r"addSlot\(new Slot\(\$\$\d+,\s*0,\s*(\d+),\s*(\d+)\)\)",
            r"addSlot\(new FurnaceFuelSlot\(this,\s*\$\$\d+,\s*1,\s*(\d+),\s*(\d+)\)\)",
            r"addSlot\(new FurnaceResultSlot\([^,]+,\s*\$\$\d+,\s*2,\s*(\d+),\s*(\d+)\)\)",
        ]):
            m = re.search(pat, txt)
            assert m, f"AbstractFurnaceMenu slot {idx} not found"
            slots.append((idx, int(m.group(1)), int(m.group(2))))
        return slots

    if menu_key == "brewing_stand":
        txt = _read_vanilla("net/minecraft/world/inventory/BrewingStandMenu.java")
        slots = []
        for m in re.finditer(r"addSlot\(new (?:Potion|Ingredients|Fuel)Slot\([^)]*?,\s*(\d+),\s*(\d+),\s*(\d+)\)\)", txt):
            slots.append((int(m.group(1)), int(m.group(2)), int(m.group(3))))
        return slots

    if menu_key == "crafting":
        txt = _read_vanilla("net/minecraft/world/inventory/CraftingMenu.java")
        mr = re.search(r"ResultSlot\([^,]+,\s*[^,]+,\s*[^,]+,\s*0,\s*(\d+),\s*(\d+)\)", txt)
        mg = re.search(r"addSlot\(new Slot\(this\.craftSlots,\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*3,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)\)", txt)
        assert mr and mg, "CraftingMenu slots not found"
        out = [(0, int(mr.group(1)), int(mr.group(2)))]
        x0, y0 = int(mg.group(1)), int(mg.group(2))
        for r in range(3):
            for c in range(3):
                out.append((1 + r * 3 + c, x0 + c * 18, y0 + r * 18))
        return out

    if menu_key == "enchantment":
        txt = _read_vanilla("net/minecraft/world/inventory/EnchantmentMenu.java")
        slots = []
        for m in re.finditer(r"addSlot\(new Slot\(this,\s*this\.enchantSlots,\s*(\d+),\s*(\d+),\s*(\d+)\)", txt):
            slots.append((int(m.group(1)), int(m.group(2)), int(m.group(3))))
        return slots

    if menu_key == "grindstone":
        txt = _read_vanilla("net/minecraft/world/inventory/GrindstoneMenu.java")
        slots = []
        for m in re.finditer(r"addSlot\(new Slot\((?:this,\s*)?this\.(?:repair|result)Slots,\s*(\d+),\s*(\d+),\s*(\d+)\)", txt):
            slots.append((len(slots), int(m.group(2)), int(m.group(3))))
        return slots

    if menu_key == "hopper":
        txt = _read_vanilla("net/minecraft/world/inventory/HopperMenu.java")
        m = re.search(r"addSlot\(new Slot\(\$\$\d+,\s*\$\$\d+,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\)\)", txt)
        assert m, "HopperMenu slot formula not found"
        x0, y0 = int(m.group(1)), int(m.group(2))
        return [(i, x0 + i * 18, y0) for i in range(5)]

    if menu_key == "lectern":
        return []

    if menu_key == "loom":
        txt = _read_vanilla("net/minecraft/world/inventory/LoomMenu.java")
        slots = []
        for m in re.finditer(r"new Slot\((?:this,\s*)?this\.(?:input|output)Container,\s*\d+,\s*(\d+),\s*(\d+)\)", txt):
            slots.append((len(slots), int(m.group(1)), int(m.group(2))))
        return slots

    if menu_key == "merchant":
        txt = _read_vanilla("net/minecraft/world/inventory/MerchantMenu.java")
        slots = []
        for m in re.finditer(r"addSlot\(new (?:MerchantResult)?Slot\([^)]*,\s*(\d+),\s*(\d+),\s*(\d+)\)\)", txt):
            slots.append((int(m.group(1)), int(m.group(2)), int(m.group(3))))
        return slots

    if menu_key == "shulker_box":
        txt = _read_vanilla("net/minecraft/world/inventory/ShulkerBoxMenu.java")
        m = re.search(r"ShulkerBoxSlot\(\$\$\d+,\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*9,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)", txt)
        assert m, "ShulkerBoxMenu slot formula not found"
        x0, y0 = int(m.group(1)), int(m.group(2))
        return [(r * 9 + c, x0 + c * 18, y0 + r * 18) for r in range(3) for c in range(9)]

    if menu_key == "cartography_table":
        txt = _read_vanilla("net/minecraft/world/inventory/CartographyTableMenu.java")
        slots = []
        for m in re.finditer(r"addSlot\(new Slot\((?:this,\s*)?this\.(?:container|resultContainer),\s*\d+,\s*(\d+),\s*(\d+)\)", txt):
            slots.append((len(slots), int(m.group(1)), int(m.group(2))))
        return slots

    if menu_key == "stonecutter":
        txt = _read_vanilla("net/minecraft/world/inventory/StonecutterMenu.java")
        slots = []
        for m in re.finditer(r"new Slot\((?:this,\s*)?this\.(?:container|resultContainer),\s*\d+,\s*(\d+),\s*(\d+)\)", txt):
            slots.append((len(slots), int(m.group(1)), int(m.group(2))))
        return slots

    if menu_key == "inventory":
        txt = _read_vanilla("net/minecraft/world/inventory/InventoryMenu.java")
        out: list[tuple[int, int, int]] = []
        mr = re.search(r"ResultSlot\([^,]+,\s*this\.craftSlots,\s*this\.resultSlots,\s*0,\s*(\d+),\s*(\d+)\)", txt)
        mg = re.search(r"addSlot\(new Slot\(this\.craftSlots,\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*2,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)\)", txt)
        ma = re.search(r"ArmorSlot\([^,]+,\s*[^,]+,\s*[^,]+,\s*[^,]+,\s*(\d+),\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18", txt)
        mo = re.search(r"addSlot\(new Slot\(this,\s*\$\$\d+,\s*40,\s*(\d+),\s*(\d+)\)", txt)
        assert mr and mg and ma and mo, f"InventoryMenu slots missing: {bool(mr)} {bool(mg)} {bool(ma)} {bool(mo)}"
        out.append((0, int(mr.group(1)), int(mr.group(2))))
        gx, gy = int(mg.group(1)), int(mg.group(2))
        for r in range(2):
            for c in range(2):
                out.append((1 + r * 2 + c, gx + c * 18, gy + r * 18))
        ax, ay = int(ma.group(1)), int(ma.group(2))
        for i in range(4):
            out.append((5 + i, ax, ay + i * 18))
        out.append((45, int(mo.group(1)), int(mo.group(2))))
        return out

    if menu_key.startswith("horse_"):
        cols = int(menu_key.split("_")[1])
        txt = _read_vanilla("net/minecraft/world/inventory/HorseInventoryMenu.java")
        m0 = re.search(r"addSlot\(new Slot\(this,\s*\$\$\d+,\s*0,\s*(\d+),\s*(\d+)\)", txt)
        m1 = re.search(r"addSlot\(new ArmorSlot\(this,\s*this\.armorContainer,\s*\$\$\d+,\s*EquipmentSlot\.BODY,\s*0,\s*(\d+),\s*(\d+)", txt)
        mc = re.search(r"addSlot\(new Slot\(\$\$\d+,\s*\d+\s*\+\s*\$\$\d+\s*\+\s*\$\$\d+\s*\*\s*\$\$\d+,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18,\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*18\)\)", txt)
        assert m0 and m1 and mc, "HorseInventoryMenu slots not found"
        out = [(0, int(m0.group(1)), int(m0.group(2))), (1, int(m1.group(1)), int(m1.group(2)))]
        cx, cy = int(mc.group(1)), int(mc.group(2))
        for r in range(3):
            for c in range(cols):
                out.append((2 + r * cols + c, cx + c * 18, cy + r * 18))
        return out

    raise ValueError(f"Unsupported menu_key: {menu_key}")


def _vanilla_beacon_buttons() -> dict[str, tuple[int, int, int, int]]:
    """Parse exact BeaconScreen.init() button rectangles (x, y, w, h)."""
    txt = _read_vanilla("net/minecraft/client/gui/screens/inventory/BeaconScreen.java")
    mc = re.search(r"new BeaconConfirmButton\(this\.leftPos\s*\+\s*(\d+),\s*this\.topPos\s*\+\s*(\d+)\)", txt)
    mx = re.search(r"new BeaconCancelButton\(this\.leftPos\s*\+\s*(\d+),\s*this\.topPos\s*\+\s*(\d+)\)", txt)
    ms = re.search(r"super\(\$\$\d+,\s*\$\$\d+,\s*(\d+),\s*(\d+),\s*CommonComponents\.EMPTY\)", txt)
    mp = re.search(r"new BeaconPowerButton\(this\.leftPos\s*\+\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*(\d+)\s*-\s*\$\$\d+\s*/\s*2,\s*this\.topPos\s*\+\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*(\d+)", txt)
    m2 = re.search(r"new BeaconPowerButton\(this\.leftPos\s*\+\s*(\d+)\s*\+\s*\$\$\d+\s*\*\s*(\d+)\s*-\s*\$\$\d+\s*/\s*2,\s*this\.topPos\s*\+\s*(\d+),", txt)
    assert mc and mx and ms and mp and m2, "BeaconScreen.init() button geometry not parsed"
    bw, bh = int(ms.group(1)), int(ms.group(2))
    out: dict[str, tuple[int, int, int, int]] = {
        "confirm": (int(mc.group(1)), int(mc.group(2)), bw, bh),
        "cancel": (int(mx.group(1)), int(mx.group(2)), bw, bh),
    }
    px0, px_step, py0, py_step = int(mp.group(1)), int(mp.group(2)), int(mp.group(3)), int(mp.group(4))
    # Tier counts in Vanilla BeaconBlockEntity.BEACON_EFFECTS: [2, 2, 1, 1(+1 upgrade)]
    tier_counts = [(1, ["speed", "haste"]), (2, ["resistance", "jump_boost"]), (3, ["strength"])]
    for row_idx, (tier, names) in enumerate(tier_counts):
        n = len(names)
        span = n * bw + (n - 1) * 2
        for col, name in enumerate(names):
            out[f"tier{tier}_{name}"] = (px0 + col * px_step - span // 2, py0 + row_idx * py_step, bw, bh)
    sx0, sx_step, sy0 = int(m2.group(1)), int(m2.group(2)), int(m2.group(3))
    n_sec = 2  # regeneration + primary-upgrade mirror
    span_sec = n_sec * bw + (n_sec - 1) * 2
    out["tier4_regeneration"] = (sx0 + 0 * sx_step - span_sec // 2, sy0, bw, bh)
    out["tier4_mirror"] = (sx0 + 1 * sx_step - span_sec // 2, sy0, bw, bh)
    return out


# ---------------------------------------------------------------------------
# Megu extractors
# ---------------------------------------------------------------------------

def _parse_megu_slot_tables(cs_text: str) -> dict[str, list[tuple[int, int, int]]]:
    tables: dict[str, list[tuple[int, int, int]]] = {}
    # grid::<N, COLS>(x0, y0)
    for m in re.finditer(r"(?:static|const)\s+(\w+)\s*:\s*\[SlotDef;\s*(\d+)\]\s*=\s*grid::<\d+,\s*(\d+)>\((\d+),\s*(\d+)\);", cs_text):
        name, n, cols, x0, y0 = m.group(1), int(m.group(2)), int(m.group(3)), int(m.group(4)), int(m.group(5))
        tables[name] = [(i, x0 + (i % cols) * 18, y0 + (i // cols) * 18) for i in range(n)]
    # slots([...])
    for m in re.finditer(r"static\s+(\w+)\s*:\s*\[SlotDef;\s*\d+\]\s*=\s*slots\(\[(.*?)\]\);", cs_text, re.S):
        name, body = m.group(1), m.group(2)
        entries = [(int(s.group(1)), int(s.group(2)), int(s.group(3))) for s in re.finditer(r"SlotDef::new\((\d+),\s*(\d+),\s*(\d+),", body)]
        tables[name] = entries
    # CRAFTER_SLOTS combines CRAFTER_GRID + out[9] = SlotDef::new(idx, x, y, ...)
    if "CRAFTER_GRID" in tables:
        mc = re.search(r"out\[9\]\s*=\s*SlotDef::new\((\d+),\s*(\d+),\s*(\d+),", cs_text)
        if mc:
            tables["CRAFTER_SLOTS"] = list(tables["CRAFTER_GRID"]) + [(int(mc.group(1)), int(mc.group(2)), int(mc.group(3)))]
    # HORSE_SLOTS_* via horse_slot_table::<N>()
    mh0 = re.search(r"out\[0\]\s*=\s*SlotDef::new\(0,\s*(\d+),\s*(\d+),", cs_text)
    mh1 = re.search(r"out\[1\]\s*=\s*SlotDef::new\(1,\s*(\d+),\s*(\d+),", cs_text)
    mhc = re.search(r"out\[2 \+ i\]\s*=\s*SlotDef::new\(\s*\(2 \+ i\) as i16,\s*(\d+)\s*\+\s*col as i32 \* SLOT_SIZE,\s*(\d+)\s*\+\s*row as i32 \* SLOT_SIZE", cs_text, re.S)
    if mh0 and mh1 and mhc:
        hx0, hy0 = int(mh0.group(1)), int(mh0.group(2))
        hx1, hy1 = int(mh1.group(1)), int(mh1.group(2))
        hcx, hcy = int(mhc.group(1)), int(mhc.group(2))
        for cols in range(6):
            lst = [(0, hx0, hy0), (1, hx1, hy1)]
            for i in range(cols * 3):
                r, c = divmod(i, cols)
                lst.append((2 + i, hcx + c * 18, hcy + r * 18))
            tables[f"HORSE_{cols}"] = lst
    return tables


def _parse_megu_all_menus(cs_text: str) -> dict[str, dict[str, Any]]:
    """Parse ALL_VANILLA_MENUS from client-ui/src/container_screen.rs."""
    menus: dict[str, dict[str, Any]] = {}
    # ChestSkinGeometry formulas
    m_ch_w = re.search(r"pub const SHEET_WIDTH:\s*u32\s*=\s*(\d+);", cs_text)
    m_ch_h = re.search(r"pub const fn panel_height\(rows:\s*u32\)\s*->\s*u32\s*\{\s*([^}]+)\}", cs_text)
    m_ch_iy = re.search(r"pub const fn inventory_origin_y\(rows:\s*u32\)\s*->\s*i16\s*\{\s*([^}]+)\}", cs_text)
    # Extract ALL_VANILLA_MENUS slice
    m_arr = re.search(r"pub static ALL_VANILLA_MENUS:.*?=\s*\[(.*?)\n\];", cs_text, re.S)
    assert m_arr, "ALL_VANILLA_MENUS not found in container_screen.rs"
    body = m_arr.group(1)

    # Split ALL_VANILLA_MENUS into top-level comma-separated items cleanly (respecting {} and ())
    items: list[str] = []
    buf: list[str] = []
    depth = 0
    for ch in body:
        if ch in "{([":
            depth += 1
            buf.append(ch)
        elif ch in "})]":
            depth -= 1
            buf.append(ch)
        elif ch == "," and depth == 0:
            item = "".join(buf).strip()
            if item:
                items.append(item)
            buf = []
        else:
            buf.append(ch)
    if "".join(buf).strip():
        items.append("".join(buf).strip())

    for item in items:
        mc = re.search(r'chest_schema\((\d+),\s*"minecraft:([^"]+)",\s*(\d+),\s*&(\w+)\)', item)
        if mc:
            mid, name, rows, slot_var = int(mc.group(1)), mc.group(2), int(mc.group(3)), mc.group(4)
            w = int(m_ch_w.group(1)) if m_ch_w else 176
            h = 114 + rows * 18
            inv_y = 31 + rows * 18
            if m_ch_h:
                expr = m_ch_h.group(1).strip()
                mh_c = re.search(r"(\d+)\s*\+\s*rows\s*\*\s*(\d+)", expr)
                if mh_c:
                    h = int(mh_c.group(1)) + rows * int(mh_c.group(2))
                else:
                    m_head = re.search(r"pub const HEADER_HEIGHT:\s*u32\s*=\s*(\d+);", cs_text)
                    m_foot = re.search(r"pub const FOOTER_HEIGHT:\s*u32\s*=\s*(\d+);", cs_text)
                    if m_head and m_foot:
                        h = int(m_head.group(1)) + rows * 18 + int(m_foot.group(1))
            if m_ch_iy:
                expr = m_ch_iy.group(1).strip()
                mi_c = re.search(r"(\d+)\s*\+\s*rows\s*as\s*i16\s*\*\s*(\d+)", expr)
                if mi_c:
                    inv_y = int(mi_c.group(1)) + rows * int(mi_c.group(2))
            menus[name] = {
                "menu_id": mid,
                "panel_w": w,
                "panel_h": h,
                "slot_var": slot_var,
                "inv_x": 8,
                "inv_y": inv_y,
                "buttons": "NO_BUTTONS",
                "bars": "NO_BARS",
            }
            continue
        ms = re.search(
            r'standard_schema\(\s*(\d+),\s*"minecraft:([^"]+)",\s*([\d.]+),\s*([\d.]+),\s*&(\w+|\[\]),\s*(-?\d+),\s*(\d+),?\s*\)',
            item,
            re.S,
        )
        if not ms:
            continue
        mid = int(ms.group(1))
        name = ms.group(2)
        pw = int(float(ms.group(3)))
        ph = int(float(ms.group(4)))
        slot_var = ms.group(5)
        inv_start = int(ms.group(6))
        slot_count = int(ms.group(7))
        inv_x, inv_y = 8, 84
        buttons, bars = "NO_BUTTONS", "NO_BARS"
        mx = re.search(r"s\.inventory_origin_x\s*=\s*(-?\d+);", item)
        my = re.search(r"s\.inventory_origin_y\s*=\s*(-?\d+);", item)
        mb = re.search(r"s\.buttons\s*=\s*(\w+);", item)
        mbar = re.search(r"s\.property_bars\s*=\s*(\w+);", item)
        if mx:
            inv_x = int(mx.group(1))
        if my:
            inv_y = int(my.group(1))
        if mb:
            buttons = mb.group(1)
        if mbar:
            bars = mbar.group(1)
        menus[name] = {
            "menu_id": mid,
            "panel_w": pw,
            "panel_h": ph,
            "slot_var": slot_var,
            "inv_start": inv_start,
            "slot_count": slot_count,
            "inv_x": inv_x,
            "inv_y": inv_y,
            "buttons": buttons,
            "bars": bars,
        }
    return menus


def _parse_megu_player_inventory(gpu_container_text: str) -> tuple[dict[str, Any], list[tuple[int, int, int]]]:
    m_slots = re.search(r"static PLAYER_INVENTORY_SLOTS:.*?=\s*\[(.*?)\];", gpu_container_text, re.S)
    assert m_slots, "PLAYER_INVENTORY_SLOTS not found"
    slots = [(int(s.group(1)), int(s.group(2)), int(s.group(3))) for s in re.finditer(r"SlotDef::new\((\d+),\s*(\d+),\s*(\d+),", m_slots.group(1))]
    m_sch = re.search(r"pub static PLAYER_INVENTORY_SCHEMA:\s*MenuScreenSchema\s*=\s*MenuScreenSchema\s*\{(.*?)\};", gpu_container_text, re.S)
    assert m_sch, "PLAYER_INVENTORY_SCHEMA not found"
    sb = m_sch.group(1)
    pw = int(float(re.search(r"panel_w:\s*([\d.]+)", sb).group(1)))
    ph = int(float(re.search(r"panel_h:\s*([\d.]+)", sb).group(1)))
    ix = int(re.search(r"inventory_origin_x:\s*(-?\d+)", sb).group(1))
    iy = int(re.search(r"inventory_origin_y:\s*(-?\d+)", sb).group(1))
    return {"panel_w": pw, "panel_h": ph, "inv_x": ix, "inv_y": iy}, slots


# ---------------------------------------------------------------------------
# Audit runner
# ---------------------------------------------------------------------------

SCREEN_MAP: list[tuple[str, str, str]] = [
    # (menu_key, VanillaMenu.java, VanillaScreen.java)
    ("generic_9x1", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_9x2", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_9x3", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_9x4", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_9x5", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_9x6", "ChestMenu.java", "ContainerScreen.java"),
    ("generic_3x3", "DispenserMenu.java", "DispenserScreen.java"),
    ("crafter_3x3", "CrafterMenu.java", "CrafterScreen.java"),
    ("anvil", "AnvilMenu.java", "AnvilScreen.java"),
    ("beacon", "BeaconMenu.java", "BeaconScreen.java"),
    ("blast_furnace", "BlastFurnaceMenu.java", "BlastFurnaceScreen.java"),
    ("brewing_stand", "BrewingStandMenu.java", "BrewingStandScreen.java"),
    ("crafting", "CraftingMenu.java", "CraftingScreen.java"),
    ("enchantment", "EnchantmentMenu.java", "EnchantmentScreen.java"),
    ("furnace", "FurnaceMenu.java", "FurnaceScreen.java"),
    ("grindstone", "GrindstoneMenu.java", "GrindstoneScreen.java"),
    ("hopper", "HopperMenu.java", "HopperScreen.java"),
    ("lectern", "LecternMenu.java", "BookViewScreen.java"),
    ("loom", "LoomMenu.java", "LoomScreen.java"),
    ("merchant", "MerchantMenu.java", "MerchantScreen.java"),
    ("shulker_box", "ShulkerBoxMenu.java", "ShulkerBoxScreen.java"),
    ("smithing", "SmithingMenu.java", "SmithingScreen.java"),
    ("smoker", "SmokerMenu.java", "SmokerScreen.java"),
    ("cartography_table", "CartographyTableMenu.java", "CartographyTableScreen.java"),
    ("stonecutter", "StonecutterMenu.java", "StonecutterScreen.java"),
]


def run_xray() -> dict[str, Any]:
    findings: list[Finding] = []
    checks_total = 0

    cs_rel = "client-ui/src/container_screen.rs"
    vm_rel = "client-ui/src/vanilla_metrics.rs"
    draw_rel = "client-ui/src/draw.rs"
    gpu_cs_rel = "client-gpu/src/window/screens/container.rs"
    hotbar_rel = "client-ui/src/layout/hotbar.rs"

    cs_text = _read_megu(cs_rel)
    vm_text = _read_megu(vm_rel)
    draw_text = _read_megu(draw_rel)
    gpu_cs_text = _read_megu(gpu_cs_rel)
    hotbar_text = _read_megu(hotbar_rel)

    slot_tables = _parse_megu_slot_tables(cs_text)
    megu_menus = _parse_megu_all_menus(cs_text)
    inv_meta, inv_slots = _parse_megu_player_inventory(gpu_cs_text)

    # ------------------------------------------------------------------
    # Cat A & B: 25 Vanilla menus + Inventory + Horse (dims, inv_origin, slots)
    # ------------------------------------------------------------------
    for key, menu_java, screen_java in SCREEN_MAP:
        checks_total += 3
        if key not in megu_menus:
            findings.append(Finding("A_PANEL", key, "schema_present", True, False, cs_rel))
            continue
        mm = megu_menus[key]
        if key.startswith("generic_9x"):
            rows = int(key.split("x")[1])
            vw, vh = 176, 114 + rows * 18
            v_inv = (8, 103 + (rows - 4) * 18)
        elif key == "lectern":
            vw, vh = 192, 192
            v_inv = (-1, -1)
        else:
            vw, vh = _vanilla_screen_dims(screen_java)
            v_inv = _vanilla_player_inv_origin(menu_java) or (8, 84)

        if (mm["panel_w"], mm["panel_h"]) != (vw, vh):
            findings.append(Finding("A_PANEL", key, "panel_size", (vw, vh), (mm["panel_w"], mm["panel_h"]), cs_rel))
        if (mm["inv_x"], mm["inv_y"]) != v_inv:
            findings.append(Finding("A_PANEL", key, "inventory_origin", v_inv, (mm["inv_x"], mm["inv_y"]), cs_rel))

        v_slots = _vanilla_container_slots(key)
        m_slots = [] if mm["slot_var"] == "[]" else slot_tables.get(mm["slot_var"], [])
        if m_slots != v_slots:
            # Report first differing slot(s) cleanly
            v_map = {idx: (x, y) for idx, x, y in v_slots}
            m_map = {idx: (x, y) for idx, x, y in m_slots}
            all_idx = sorted(set(v_map) | set(m_map))
            diffs = [(i, v_map.get(i), m_map.get(i)) for i in all_idx if v_map.get(i) != m_map.get(i)]
            findings.append(
                Finding(
                    "B_SLOTS",
                    key,
                    f"slots ({len(diffs)} mismatch)",
                    diffs[:4],
                    f"megu_len={len(m_slots)} vs vanilla_len={len(v_slots)}",
                    cs_rel,
                )
            )

    # Player InventoryScreen
    checks_total += 3
    v_inv_w, v_inv_h = _vanilla_screen_dims("InventoryScreen.java")
    v_inv_orig = _vanilla_player_inv_origin("InventoryMenu.java")
    v_inv_slots = _vanilla_container_slots("inventory")
    if (inv_meta["panel_w"], inv_meta["panel_h"]) != (v_inv_w, v_inv_h):
        findings.append(Finding("A_PANEL", "inventory", "panel_size", (v_inv_w, v_inv_h), (inv_meta["panel_w"], inv_meta["panel_h"]), gpu_cs_rel))
    if (inv_meta["inv_x"], inv_meta["inv_y"]) != v_inv_orig:
        findings.append(Finding("A_PANEL", "inventory", "inventory_origin", v_inv_orig, (inv_meta["inv_x"], inv_meta["inv_y"]), gpu_cs_rel))
    if inv_slots != v_inv_slots:
        findings.append(Finding("B_SLOTS", "inventory", "slots", v_inv_slots, inv_slots, gpu_cs_rel))

    # HorseInventoryScreen (0..5 chest cols)
    v_hw, v_hh = _vanilla_screen_dims("HorseInventoryScreen.java")
    v_hinv = _vanilla_player_inv_origin("HorseInventoryMenu.java")
    for cols in range(6):
        checks_total += 1
        v_hslots = _vanilla_container_slots(f"horse_{cols}")
        m_hslots = slot_tables.get(f"HORSE_{cols}", [])
        if m_hslots != v_hslots:
            findings.append(Finding("B_SLOTS", f"horse_cols_{cols}", "slots", v_hslots[:5], m_hslots[:5], cs_rel))
    checks_total += 2
    if (v_hw, v_hh) != (176, 166):
        findings.append(Finding("A_PANEL", "horse", "panel_size", (v_hw, v_hh), (176, 166), cs_rel))
    if v_hinv != (8, 84):
        findings.append(Finding("A_PANEL", "horse", "inventory_origin", v_hinv, (8, 84), cs_rel))

    # ------------------------------------------------------------------
    # Cat C: Workstation Interactive Controls & Progress Bars
    # ------------------------------------------------------------------
    # C1: BeaconScreen buttons (parsed from Vanilla BeaconScreen.init())
    v_beacon = _vanilla_beacon_buttons()
    checks_total += len(v_beacon)
    m_bx = int(re.search(r"pub const BEACON_CELL_X:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_by = int(re.search(r"pub const BEACON_CELL_Y:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_bcp = int(re.search(r"pub const BEACON_CELL_COL_PITCH:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_brp = int(re.search(r"pub const BEACON_CELL_ROW_PITCH:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_bw = int(re.search(r"pub const BEACON_CELL_W:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_bh = int(re.search(r"pub const BEACON_CELL_H:\s*i32\s*=\s*(\d+);", vm_text).group(1))
    m_conf = tuple(int(x) for x in re.search(r"pub const BEACON_CONFIRM_CELL:\s*\(i32,\s*i32,\s*i32,\s*i32\)\s*=\s*\((\d+),\s*(\d+),\s*(\d+),\s*(\d+)\);", vm_text).groups())
    m_canc = tuple(int(x) for x in re.search(r"pub const BEACON_CANCEL_CELL:\s*\(i32,\s*i32,\s*i32,\s*i32\)\s*=\s*\((\d+),\s*(\d+),\s*(\d+),\s*(\d+)\);", vm_text).groups())

    m_beacon_map = {
        "confirm": m_conf,
        "cancel": m_canc,
        "tier1_speed": (m_bx + m_bcp * 0, m_by + m_brp * 0, m_bw, m_bh),
        "tier1_haste": (m_bx + m_bcp * 1, m_by + m_brp * 0, m_bw, m_bh),
        "tier2_resistance": (m_bx + m_bcp * 0, m_by + m_brp * 1, m_bw, m_bh),
        "tier2_jump_boost": (m_bx + m_bcp * 1, m_by + m_brp * 1, m_bw, m_bh),
        "tier3_strength": (m_bx + m_bcp * 0, m_by + m_brp * 2, m_bw, m_bh),
        "tier4_regeneration": (m_bx + m_bcp * 0, m_by + m_brp * 3, m_bw, m_bh),
        "tier4_mirror": (m_bx + m_bcp * 1, m_by + m_brp * 3, m_bw, m_bh),
    }
    # If Megu switches to per-cell exact consts / beacon_cell_rect, also parse exact tuple if present
    m_exact_fn = re.search(r"pub const fn beacon_cell_origin\(.*?\)\s*->\s*\(i32,\s*i32\)\s*\{(.*?)\n\}", vm_text, re.S)
    if m_exact_fn and "match (tier, column)" in m_exact_fn.group(1):
        for tier, col, key_name in [
            (1, 0, "tier1_speed"), (1, 1, "tier1_haste"),
            (2, 0, "tier2_resistance"), (2, 1, "tier2_jump_boost"),
            (3, 0, "tier3_strength"),
            (4, 0, "tier4_regeneration"), (4, 1, "tier4_mirror"),
        ]:
            mm = re.search(rf"\({tier},\s*{col}\)\s*=>\s*\((\d+),\s*(\d+)\)", m_exact_fn.group(1))
            if mm:
                m_beacon_map[key_name] = (int(mm.group(1)), int(mm.group(2)), m_bw, m_bh)

    vm_beacon_line = _find_line(vm_text, r"BEACON_CELL_X|BEACON_CONFIRM_CELL")
    for k, vrect in v_beacon.items():
        if m_beacon_map.get(k) != vrect:
            findings.append(
                Finding(
                    "C_CONTROLS",
                    "beacon",
                    f"button_{k} (x,y,w,h)",
                    vrect,
                    m_beacon_map.get(k),
                    f"{vm_rel}:{vm_beacon_line}",
                    note="Vanilla BeaconScreen.init() places 22x22 icon buttons aligned to beacon.png",
                )
            )

    # C2: CrafterScreen has NO clickMenuButton widget in Vanilla (uses slotClicked toggle)
    checks_total += 1
    crafter_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/CrafterScreen.java")
    v_crafter_has_btn = bool(re.search(r"addRenderableWidget|clickMenuButton", crafter_java))
    m_crafter_btns = re.search(r"const CRAFTER_BUTTONS:\s*&\[MenuButtonDef\]\s*=\s*&\[([^\]]*)\];", cs_text)
    m_crafter_has_btn = bool(m_crafter_btns and m_crafter_btns.group(1).strip())
    if m_crafter_has_btn != v_crafter_has_btn:
        findings.append(
            Finding(
                "C_CONTROLS",
                "crafter_3x3",
                "clickMenuButton_widgets",
                v_crafter_has_btn,
                m_crafter_btns.group(1).strip() if m_crafter_btns else "?",
                f"{cs_rel}:{_find_line(cs_text, 'const CRAFTER_BUTTONS')}",
                note="Vanilla CrafterScreen has no 'auto' button; clicking empty crafting slots toggles disabled state via ServerboundContainerSlotStateChangedPacket",
            )
        )

    # C3: AnvilScreen EditBox + sprite + repair cost label
    anvil_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/AnvilScreen.java")
    checks_total += 3
    m_as = re.search(r"TEXT_FIELD_SPRITE\s*:\s*TEXT_FIELD_DISABLED_SPRITE,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+),\s*(\d+),\s*(\d+)", anvil_java)
    m_ae = re.search(r"new EditBox\(this\.font,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+),\s*(\d+),\s*(\d+),", anvil_java)
    m_ac = re.search(r"int \$\$\d+\s*=\s*(\d+);\s*\n\s*int \$\$\d+\s*=\s*this\.imageWidth\s*-\s*(\d+)\s*-", anvil_java)
    if m_as:
        v_as = tuple(int(x) for x in m_as.groups())
        m_as_m = tuple(int(x) for x in re.search(r"ANVIL_TEXT_FIELD_SPRITE:.*?=\s*\((\d+),\s*(\d+),\s*(\d+),\s*(\d+)\)", vm_text).groups())
        if m_as_m != v_as:
            findings.append(Finding("C_CONTROLS", "anvil", "text_field_sprite", v_as, m_as_m, vm_rel))
    if m_ae:
        v_ae = tuple(int(x) for x in m_ae.groups())
        m_ae_m = tuple(int(x) for x in re.search(r"ANVIL_TEXT_FIELD_EDIT:.*?=\s*\((\d+),\s*(\d+),\s*(\d+),\s*(\d+)\)", vm_text).groups())
        if m_ae_m != v_ae:
            findings.append(Finding("C_CONTROLS", "anvil", "text_field_edit", v_ae, m_ae_m, vm_rel))
    if m_ac:
        v_cy, v_cr = int(m_ac.group(1)), int(m_ac.group(2))
        m_cy = int(re.search(r"ANVIL_COST_LABEL_Y:\s*i32\s*=\s*(\d+);", vm_text).group(1))
        m_cr = int(re.search(r"ANVIL_COST_LABEL_RIGHT_INSET:\s*i32\s*=\s*(\d+);", vm_text).group(1))
        if (m_cy, m_cr) != (v_cy, v_cr):
            findings.append(Finding("C_CONTROLS", "anvil", "cost_label_y_right", (v_cy, v_cr), (m_cy, m_cr), vm_rel))

    # C4: EnchantmentScreen 3 offer rows
    ench_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/EnchantmentScreen.java")
    checks_total += 1
    m_eo = re.search(r"int \$\$\d+\s*=\s*\$\$\d+\s*\+\s*(\d+);\s*\n\s*int \$\$\d+\s*=\s*\$\$\d+\s*\+\s*20;\s*\n\s*int \$\$\d+\s*=\s*\$\$\d+\s*\+\s*(\d+)\s*\+\s*(\d+)\s*\*", ench_java)
    if m_eo:
        v_ench = (int(m_eo.group(1)), int(m_eo.group(2)), int(m_eo.group(3)))
        m_ench = (
            int(re.search(r"ENCHANT_OFFER_X:\s*i32\s*=\s*(\d+);", vm_text).group(1)),
            int(re.search(r"ENCHANT_OFFER_Y:\s*i32\s*=\s*(\d+);", vm_text).group(1)),
            int(re.search(r"ENCHANT_OFFER_PITCH:\s*i32\s*=\s*(\d+);", vm_text).group(1)),
        )
        if m_ench != v_ench:
            findings.append(Finding("C_CONTROLS", "enchantment", "offer_row_x_y_pitch", v_ench, m_ench, vm_rel))

    # C5: Furnace & BrewingStand progress bars
    furn_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/AbstractFurnaceScreen.java")
    brew_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/BrewingStandScreen.java")
    checks_total += 4
    m_fl = re.search(r"blitSprite\(this\.litProgressSprite,\s*(\d+),\s*(\d+),[^,]+,\s*[^,]+,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+)\s*\+", furn_java)
    m_ar = re.search(r"blitSprite\(this\.burnProgressSprite,\s*(\d+),\s*(\d+),[^,]+,\s*[^,]+,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+),", furn_java)
    m_bb = re.search(r"blitSprite\(BREW_PROGRESS_SPRITE,\s*(\d+),\s*(\d+),[^,]+,\s*[^,]+,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+),", brew_java)
    m_bf = re.search(r"blitSprite\(FUEL_LENGTH_SPRITE,\s*(\d+),\s*(\d+),[^,]+,\s*[^,]+,\s*\$\$\d+\s*\+\s*(\d+),\s*\$\$\d+\s*\+\s*(\d+),", brew_java)

    def _parse_bar(name: str, label: str) -> tuple[int, int, int, int] | None:
        mb = re.search(rf"const {name}:.*?=\s*&\[(.*?)\];", cs_text, re.S)
        if not mb:
            return None
        for m in re.finditer(r"x:\s*(\d+),\s*y:\s*(\d+),\s*w:\s*(\d+),\s*h:\s*(\d+),\s*label:\s*\"([^\"]+)\"", mb.group(1)):
            if m.group(5) == label:
                return int(m.group(1)), int(m.group(2)), int(m.group(3)), int(m.group(4))
        return None

    if m_fl:
        v = (int(m_fl.group(3)), int(m_fl.group(4)), int(m_fl.group(1)), int(m_fl.group(2)))
        got = _parse_bar("FURNACE_BARS", "flame")
        if got != v:
            findings.append(Finding("C_CONTROLS", "furnace", "flame_bar(x,y,w,h)", v, got, cs_rel))
    if m_ar:
        v = (int(m_ar.group(3)), int(m_ar.group(4)), int(m_ar.group(1)), int(m_ar.group(2)))
        got = _parse_bar("FURNACE_BARS", "cook")
        if got != v:
            findings.append(Finding("C_CONTROLS", "furnace", "cook_bar(x,y,w,h)", v, got, cs_rel))
    if m_bb:
        v = (int(m_bb.group(3)), int(m_bb.group(4)), int(m_bb.group(1)), int(m_bb.group(2)))
        got = _parse_bar("BREWING_BARS", "brew")
        if got != v:
            findings.append(Finding("C_CONTROLS", "brewing_stand", "brew_bubbles(x,y,w,h)", v, got, cs_rel))
    if m_bf:
        v = (int(m_bf.group(3)), int(m_bf.group(4)), int(m_bf.group(1)), int(m_bf.group(2)))
        got = _parse_bar("BREWING_BARS", "fuel")
        if got != v:
            findings.append(Finding("C_CONTROLS", "brewing_stand", "fuel_bar(x,y,w,h)", v, got, cs_rel))

    # C6: Loom pattern grid, Stonecutter recipe grid, Merchant trade list
    loom_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/LoomScreen.java")
    sc_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/StonecutterScreen.java")
    merch_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/MerchantScreen.java")
    checks_total += 3
    m_loom_xy = re.search(r"int \$\$\d+\s*=\s*this\.leftPos\s*\+\s*(\d+);\s*\n\s*int \$\$\d+\s*=\s*this\.topPos\s*\+\s*(\d+);", loom_java)
    if m_loom_xy:
        v_loom = (int(m_loom_xy.group(1)), int(m_loom_xy.group(2)))
        # Check Megu loom grid origin in container_screen.rs
        m_ml = re.search(r"const LOOM_GRID_X:\s*i32\s*=\s*(\d+);.*?const LOOM_GRID_Y:\s*i32\s*=\s*(\d+);", cs_text, re.S)
        if not m_ml:
            m_ml = re.search(r"LOOM_PATTERN_ORIGIN.*?=\s*\((\d+),\s*(\d+)\)", cs_text)
        if m_ml:
            got_loom = (int(m_ml.group(1)), int(m_ml.group(2)))
            if got_loom != v_loom:
                findings.append(Finding("C_CONTROLS", "loom", "pattern_grid_origin", v_loom, got_loom, cs_rel))
    m_sc_xy = re.search(r"RECIPES_X\s*=\s*(\d+);.*?RECIPES_Y\s*=\s*(\d+);.*?RECIPES_IMAGE_SIZE_WIDTH\s*=\s*(\d+);.*?RECIPES_IMAGE_SIZE_HEIGHT\s*=\s*(\d+);", sc_java, re.S)
    if m_sc_xy:
        v_sc = tuple(int(x) for x in m_sc_xy.groups())
        # Look for stonecutter origin in container_screen.rs (52, 14, 16, 18)
        m_msc = re.search(r"const STONECUTTER_GRID_X:\s*i32\s*=\s*(\d+);.*?const STONECUTTER_GRID_Y:\s*i32\s*=\s*(\d+);", cs_text, re.S)
        if m_msc:
            if (int(m_msc.group(1)), int(m_msc.group(2))) != (v_sc[0], v_sc[1]):
                findings.append(Finding("C_CONTROLS", "stonecutter", "recipe_grid_origin", (v_sc[0], v_sc[1]), (int(m_msc.group(1)), int(m_msc.group(2))), cs_rel))
    m_mb_h = re.search(r"TRADE_BUTTON_HEIGHT\s*=\s*(\d+);.*?TRADE_BUTTON_WIDTH\s*=\s*(\d+);", merch_java, re.S)
    if m_mb_h:
        # Merchant trade button dimensions (88x20 at x=5, y=18)
        v_mh, v_mw = int(m_mb_h.group(1)), int(m_mb_h.group(2))
        m_mbtn = re.search(r"MERCHANT_ROW_W.*?=\s*(\d+).*?MERCHANT_ROW_H.*?=\s*(\d+)", cs_text, re.S)
        if m_mbtn and (int(m_mbtn.group(1)), int(m_mbtn.group(2))) != (v_mw, v_mh):
            findings.append(Finding("C_CONTROLS", "merchant", "trade_button_w_h", (v_mw, v_mh), (int(m_mbtn.group(1)), int(m_mbtn.group(2))), cs_rel))

    # ------------------------------------------------------------------
    # Cat D: Dedicated Container Textures (VanillaContainerTextureId)
    # ------------------------------------------------------------------
    m_tex_paths = re.search(r"pub const fn path\(self\).*?match self \{(.*?)\n\s*\}", draw_text, re.S)
    m_tex_map = re.search(r"pub const fn for_menu_id\(menu_id:\s*u32\).*?match menu_id \{(.*?)\n\s*\}", draw_text, re.S)
    variant_to_path: dict[str, str] = {}
    if m_tex_paths:
        for m in re.finditer(r"Self::(\w+)\s*=>\s*\"([^\"]+)\"", m_tex_paths.group(1)):
            variant_to_path[m.group(1)] = m.group(2)
    id_to_variant: dict[int, str] = {}
    if m_tex_map:
        for m in re.finditer(r"(\d+)\.\.=(\d+)\s*=>\s*Some\(Self::(\w+)\)", m_tex_map.group(1)):
            for i in range(int(m.group(1)), int(m.group(2)) + 1):
                id_to_variant[i] = m.group(3)
        for m in re.finditer(r"^\s*(\d+)\s*=>\s*Some\(Self::(\w+)\)", m_tex_map.group(1), re.M):
            id_to_variant[int(m.group(1))] = m.group(2)
        if re.search(r"u32::MAX\s*=>\s*Some\(Self::(\w+)\)", m_tex_map.group(1)):
            id_to_variant[0xFFFFFFFF] = re.search(r"u32::MAX\s*=>\s*Some\(Self::(\w+)\)", m_tex_map.group(1)).group(1)
        # Check mount range mapping (1000..=1005)
        m_mount = re.search(
            r"(?:[\w:]+::)?MOUNT_MENU_ID_BASE\s*\.\.=\s*(?:[\w:]+::)?MOUNT_MENU_ID_MAX\s*=>\s*Some\(Self::(\w+)\)",
            m_tex_map.group(1),
            re.S,
        )
        if m_mount:
            for i in range(1000, 1006):
                id_to_variant[i] = m_mount.group(1)

    for key, _mjava, sjava in SCREEN_MAP:
        checks_total += 1
        if key == "lectern":
            continue
        v_tex = _vanilla_screen_bg_texture(sjava)
        if key in ("anvil", "smithing"):
            v_tex = _vanilla_screen_bg_texture(sjava)
        mm = megu_menus.get(key)
        if not mm or not v_tex:
            continue
        m_var = id_to_variant.get(mm["menu_id"])
        m_tex = variant_to_path.get(m_var, None) if m_var else None
        if m_tex != v_tex:
            findings.append(Finding("D_TEXTURES", key, "bg_texture", v_tex, m_tex, f"{draw_rel}:{_find_line(draw_text, 'fn for_menu_id')}"))

    # Check Horse (menu_id 1000..=1005) in VanillaContainerTextureId::for_menu_id
    checks_total += 1
    v_horse_tex = _vanilla_screen_bg_texture("HorseInventoryScreen.java")
    m_horse_var = id_to_variant.get(1000)
    m_horse_tex = variant_to_path.get(m_horse_var) if m_horse_var else None
    if m_horse_tex != v_horse_tex:
        findings.append(
            Finding(
                "D_TEXTURES",
                "horse (menu_id 1000..=1005)",
                "for_menu_id",
                v_horse_tex,
                m_horse_tex,
                f"{draw_rel}:{_find_line(draw_text, 'fn for_menu_id')}",
                note="VanillaContainerTextureId::for_menu_id omits mount sentinel range 1000..=1005 (Horse)",
            )
        )

    # ------------------------------------------------------------------
    # Cat E: HUD, Creative & Death Screen Geometry
    # ------------------------------------------------------------------
    gui_java = _read_vanilla("net/minecraft/client/gui/Gui.java")
    death_java = _read_vanilla("net/minecraft/client/gui/screens/DeathScreen.java")
    boss_java = _read_vanilla("net/minecraft/client/gui/components/BossHealthOverlay.java")
    creat_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/CreativeModeInventoryScreen.java")

    def _megu_const(text: str, name: str) -> int | None:
        m = re.search(rf"pub(?:\([^)]*\))?\s+const\s+{name}\s*:\s*(?:i32|u32|usize)\s*=\s*(-?\d+);", text)
        return int(m.group(1)) if m else None

    hud_checks: list[tuple[str, str, int | None, int | None, str]] = [
        ("hud", "HOTBAR_WIDTH", 182 if "182, 22" in gui_java else None, _megu_const(vm_text, "HOTBAR_WIDTH"), vm_rel),
        ("hud", "HOTBAR_HEIGHT", 22 if "182, 22" in gui_java else None, _megu_const(vm_text, "HOTBAR_HEIGHT"), vm_rel),
        ("hud", "HOTBAR_SELECT_W", 24 if "24, 23" in gui_java else None, _megu_const(vm_text, "HOTBAR_SELECT_W"), vm_rel),
        ("hud", "HOTBAR_SELECT_H", 23 if "24, 23" in gui_java else None, _megu_const(vm_text, "HOTBAR_SELECT_H"), vm_rel),
        ("hud", "OFFHAND_W", 29 if "29, 24" in gui_java else None, _megu_const(vm_text, "OFFHAND_W"), vm_rel),
        ("hud", "OFFHAND_H", 24 if "29, 24" in gui_java else None, _megu_const(vm_text, "OFFHAND_H"), vm_rel),
        ("hud", "VITALS_BOTTOM_ROW_Y_OFFSET", 39 if "guiHeight() - 39" in gui_java else None, _megu_const(vm_text, "VITALS_BOTTOM_ROW_Y_OFFSET"), vm_rel),
        ("hud", "XP_BAR_WIDTH", 182 if "182, 5" in gui_java else None, _megu_const(vm_text, "XP_BAR_WIDTH"), vm_rel),
        ("hud", "XP_BAR_HEIGHT", 5 if "182, 5" in gui_java else None, _megu_const(vm_text, "XP_BAR_HEIGHT"), vm_rel),
        ("hud", "XP_LEVEL_Y_OFFSET", 35 if "- 31 - 4" in gui_java else None, _megu_const(vm_text, "XP_LEVEL_Y_OFFSET"), vm_rel),
        ("hud", "ACTIONBAR_Y_FROM_BOTTOM", 68 if "- 68" in gui_java else None, _megu_const(hotbar_text, "ACTIONBAR_Y_FROM_BOTTOM"), hotbar_rel),
        ("bossbar", "BOSS_BAR_WIDTH", 182 if "182" in boss_java else None, _megu_const(vm_text, "BOSS_BAR_WIDTH"), vm_rel),
        ("bossbar", "BOSS_BAR_HEIGHT", 5 if "182, 5" in boss_java else None, _megu_const(vm_text, "BOSS_BAR_HEIGHT"), vm_rel),
        ("bossbar", "BOSS_BAR_START_Y", 12 if re.search(r"int \$\$\d+\s*=\s*12;", boss_java) else None, _megu_const(vm_text, "BOSS_BAR_START_Y"), vm_rel),
        ("bossbar", "BOSS_BAR_PITCH", 19 if "+= 10 + this.minecraft.font.lineHeight" in boss_java else None, _megu_const(vm_text, "BOSS_BAR_PITCH"), vm_rel),
        ("death", "DEATH_ENABLE_DELAY_TICKS", 20 if "delayTicker == 20" in death_java else None, _megu_const(vm_text, "DEATH_ENABLE_DELAY_TICKS"), vm_rel),
        ("death", "DEATH_BTN_W", 200 if "200, 20" in death_java else None, _megu_const(vm_text, "DEATH_BTN_W"), vm_rel),
        ("creative", "CREATIVE_IMAGE_W", 195 if "imageWidth = 195;" in creat_java else None, _megu_const(vm_text, "CREATIVE_IMAGE_W"), vm_rel),
        ("creative", "CREATIVE_IMAGE_H", 136 if "imageHeight = 136;" in creat_java else None, _megu_const(vm_text, "CREATIVE_IMAGE_H"), vm_rel),
    ]
    for scr, fld, v_val, m_val, loc in hud_checks:
        checks_total += 1
        if v_val is None or m_val != v_val:
            findings.append(Finding("E_HUD_SCREENS", scr, fld, v_val, m_val, loc))

    # ------------------------------------------------------------------
    # Cat F: Container Click / Drag / Hotkey Parity
    # ------------------------------------------------------------------
    acs_java = _read_vanilla("net/minecraft/client/gui/screens/inventory/AbstractContainerScreen.java")
    # F1: Double-click gather window (Vanilla: Util.getMillis() - this.lastClickTime < 250L)
    checks_total += 1
    m_vdc = re.search(r"this\.lastClickTime\s*<\s*(\d+)L", acs_java)
    m_mdc = re.search(r"last_container_click.*?Duration::from_millis\((\d+)\)", gpu_cs_text, re.S)
    if m_vdc and m_mdc:
        v_dc, m_dc = int(m_vdc.group(1)), int(m_mdc.group(1))
        if m_dc != v_dc:
            findings.append(
                Finding(
                    "F_INTERACTION",
                    "container_clicks",
                    "double_click_gather_window_ms",
                    v_dc,
                    m_dc,
                    f"{gpu_cs_rel}:{_find_line(gpu_cs_text, 'last_container_click')}",
                    note="Vanilla AbstractContainerScreen.mouseClicked uses < 250ms",
                )
            )

    # F2: All 7 ClickTypes (0..6) & hotkeys wired in container_screen.rs / window/screens/container.rs
    for label, pattern, text, rel in [
        ("click_mode_0_pickup", r"click_mode\([^)]*,\s*0\)|click_with_shift", gpu_cs_text, gpu_cs_rel),
        ("click_mode_1_quick_move", r"click_with_shift|mode\s*==\s*1", cs_text, cs_rel),
        ("click_mode_2_hotbar_swap", r"HotbarSwap", cs_text, cs_rel),
        ("click_mode_2_offhand_swap", r"OffhandSwap", cs_text, cs_rel),
        ("click_mode_3_clone", r"button_id == 2", gpu_cs_text, gpu_cs_rel),
        ("click_mode_4_drop", r"DropOne|DropStack", cs_text, cs_rel),
        ("click_mode_5_drag_split", r"drag_start\(", gpu_cs_text, gpu_cs_rel),
        ("click_mode_6_pickup_all", r"click_mode\(slot_index,\s*0,\s*6\)", gpu_cs_text, gpu_cs_rel),
        ("outside_panel_drop_-999", r"-999", gpu_cs_text, gpu_cs_rel),
        ("crafter_empty_slot_toggle", r"toggle_crafter_slot", gpu_cs_text, gpu_cs_rel),
    ]:
        checks_total += 1
        if not re.search(pattern, text):
            findings.append(Finding("F_INTERACTION", "container_clicks", label, True, False, rel))

    # ------------------------------------------------------------------
    # Cat G: Runtime Scale / Slot-Interior / Overlay Bounds Parity
    # ------------------------------------------------------------------
    hud_rel = "client-gpu/src/window/hud.rs"
    screens_mod_rel = "client-gpu/src/window/screens/mod.rs"
    env_rel = "client-gpu/src/world_env_pass.rs"
    hud_text = _read_megu(hud_rel)
    screens_mod_text = _read_megu(screens_mod_rel)
    env_text = _read_megu(env_rel)

    # G1: Container slot highlight must use 16x16 interior + GuiOverlay fill (not BorderRect)
    checks_total += 1
    if not re.search(r"fill_gradient_layer\(slot_inner,\s*highlight,\s*highlight,\s*UiRenderLayer::GuiOverlay\)", cs_text):
        findings.append(
            Finding(
                "G_SCALE_BOUNDS",
                "container_slots",
                "slot_highlight_interior_16x16",
                "16x16",
                "18x18_or_missing",
                cs_rel,
                note="Vanilla AbstractContainerScreen.renderSlotHighlight uses 16x16 interior at (slot.x, slot.y)",
            )
        )

    # G2: HudWidgetsRenderer::with_gui_scale must not receive raw settings.gui_scale (0=Auto)
    checks_total += 1
    if re.search(r"HudWidgetsRenderer::with_gui_scale\(\s*u32::from\(\s*self\.ui\.settings\.gui_scale", screens_mod_text):
        findings.append(
            Finding(
                "G_SCALE_BOUNDS",
                "hud_widgets",
                "effective_gui_scale_resolved",
                "self.ui.effective_scale(h)",
                "raw settings.gui_scale (0=Auto)",
                screens_mod_rel,
            )
        )

    # G3: ShaderPacksScreen overlay must project through GuiSpace, not raw physical (w, h)
    checks_total += 1
    if re.search(r"shader_packs\.render_with_atlas\(\s*w,\s*h,", hud_text):
        findings.append(
            Finding(
                "G_SCALE_BOUNDS",
                "shader_packs",
                "gui_space_projection",
                "space.logical_size() + space.project()",
                "raw physical (w, h)",
                hud_rel,
            )
        )

    # G4: Underwater overlay alpha must match Vanilla ScreenEffectRenderer.renderWater (0.1)
    checks_total += 1
    m_water_alpha = re.search(r"underwater\.a\s*\*\s*overlay\.effects_a\.z\s*\*\s*([0-9.]+)", env_text)
    if m_water_alpha and abs(float(m_water_alpha.group(1)) - 0.1) > 0.02:
        findings.append(
            Finding(
                "G_SCALE_BOUNDS",
                "screen_effects",
                "underwater_overlay_alpha",
                0.1,
                float(m_water_alpha.group(1)),
                f"{env_rel}:{_find_line(env_text, 'underwater.a')}",
                note="Vanilla ScreenEffectRenderer.renderWater uses alpha 0.1f",
            )
        )

    errors = [f for f in findings if f.severity == "ERROR"]
    warns = [f for f in findings if f.severity == "WARN"]
    return {
        "role": "auxiliary_static_lint",
        "is_parity_proof": False,
        "ok": len(errors) == 0,
        "checks_total": checks_total,
        "error_count": len(errors),
        "warn_count": len(warns),
        "findings": [asdict(f) for f in findings],
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--strict", action="store_true", help="Exit 1 when any ERROR finding is present")
    args = ap.parse_args(argv)

    rep = run_xray()
    if args.json:
        print(json.dumps(rep, indent=2))
    else:
        print(
            f"=== AUXILIARY STATIC GUI LINT (NOT parity proof; use `tools/megu gui-parity all`) | "
            f"checks={rep['checks_total']} errors={rep['error_count']} warns={rep['warn_count']} ==="
        )
        if not rep["findings"]:
            print("NO STATIC LINT FINDINGS (NOT A VANILLA PARITY PROOF — UNOBSERVED SEMANTICS/PIXELS ARE UNKNOWN)")
        else:
            for f in rep["findings"]:
                note = f"  ({f['note']})" if f.get("note") else ""
                print(
                    f"  [{f['severity']}] {f['category']} | {f['screen']}.{f['field']}: "
                    f"vanilla={f['vanilla']} vs megu={f['megu']}  @ {f['location']}{note}"
                )
    if args.strict and not rep["ok"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
