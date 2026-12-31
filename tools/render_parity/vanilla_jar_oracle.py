# SPDX-License-Identifier: LGPL-3.0-or-later
"""Vanilla 1.21.1 JAR ground-truth extractor for 2D textures, 9-slice sprites, and ALL blockstates.

Reads Mojang's local signed 1.21.1 client JAR directly (stdlib zipfile + struct)
with zero hardcoded block/texture tables.
"""
from __future__ import annotations

import json
import re
import struct
import zipfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
VANILLA_SRC = Path("/data/mcaudit/vanilla-1.21.1-src")


def find_vanilla_1211_jar_and_assets() -> tuple[Path, Path]:
    """Locate the pinned Vanilla 1.21.1 client JAR and assets directory."""
    from tools.gui_parity.vanilla_oracle.vanilla_daemon import discover_vanilla_runtime

    rt = discover_vanilla_runtime()
    return Path(rt["client_jar"]), Path(rt["assets_dir"])


def _png_dimensions(data: bytes) -> tuple[int, int] | None:
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    w, h = struct.unpack(">II", data[16:24])
    return int(w), int(h)


def _resolve_model_has_elements(
    model_id: str,
    raw_models: dict[str, dict[str, Any]],
    cache: dict[str, tuple[bool, list[str]]],
    stack: set[str] | None = None,
) -> tuple[bool, list[str]]:
    """Follow `parent` chain in Mojang's `models/*.json` to check if the model has `elements`."""
    norm = model_id.removeprefix("minecraft:")
    if norm in cache:
        return cache[norm]
    stack = stack or set()
    if norm in stack or norm not in raw_models:
        return False, []
    stack.add(norm)
    doc = raw_models[norm]
    has_elems = bool(doc.get("elements"))
    textures: dict[str, str] = {}
    parent = doc.get("parent")
    if isinstance(parent, str):
        p_has, p_tex = _resolve_model_has_elements(parent, raw_models, cache, stack)
        has_elems = has_elems or p_has
        for t in p_tex:
            textures[t] = t
    raw_tex = doc.get("textures")
    if isinstance(raw_tex, dict):
        for k, v in raw_tex.items():
            if isinstance(v, str) and not v.startswith("#"):
                textures[k] = v.removeprefix("minecraft:")
    res = (has_elems, sorted(set(textures.values())))
    cache[norm] = res
    return res


def _extract_blocks_field_to_id() -> dict[str, str]:
    """Map Vanilla 1.21.1 `Blocks.<FIELD>` -> registered block id from `Blocks.java`."""
    p = VANILLA_SRC / "net/minecraft/world/level/block/Blocks.java"
    if not p.is_file():
        return {}
    txt = p.read_text(encoding="utf-8", errors="replace")
    out: dict[str, str] = {}
    for m in re.finditer(
        r'public static final Block ([A-Z0-9_]+)\s*=\s*Blocks\.register\(\s*"([a-z0-9_]+)"',
        txt,
    ):
        out[m.group(1)] = m.group(2)
    return out


def _extract_item_block_render_types() -> dict[str, str]:
    """Parse Vanilla 1.21.1 `ItemBlockRenderTypes.java` for every non-solid block render layer."""
    p = VANILLA_SRC / "net/minecraft/client/renderer/ItemBlockRenderTypes.java"
    if not p.is_file():
        return {}
    txt = p.read_text(encoding="utf-8", errors="replace")
    field_to_id = _extract_blocks_field_to_id()
    out: dict[str, str] = {}
    mapping = {"$$1": "tripwire", "$$2": "cutout_mipped", "$$3": "cutout", "$$4": "translucent"}
    for m in re.finditer(r"\$\$0\.put\(Blocks\.([A-Z0-9_]+),\s*(\$\$[1234])\)", txt):
        field = m.group(1)
        bid = field_to_id.get(field, field.lower())
        out[bid] = mapping[m.group(2)]
    return out


def _extract_solid_render_facts() -> dict[str, bool]:
    """Load Mojang-extracted `isSolidRender` per block from `assets/block_behaviour_facts_1211.json`."""
    p = REPO_ROOT / "assets/block_behaviour_facts_1211.json"
    if not p.is_file():
        return {}
    data = json.loads(p.read_text(encoding="utf-8"))
    return {
        b["name"]: bool(b.get("isSolidRender", False))
        for b in data.get("blocks", [])
        if isinstance(b, dict) and isinstance(b.get("name"), str)
    }


def _collect_all_variant_states(block_name: str, bs_doc: dict[str, Any]) -> list[tuple[str, list[str]]]:
    """Enumerate EVERY concrete `variants` key (or default multipart state) for exhaustive baking."""
    variants = bs_doc.get("variants")
    if isinstance(variants, dict) and variants:
        out: list[tuple[str, list[str]]] = []
        for key in sorted(variants.keys()):
            entry = variants[key]
            if isinstance(entry, list) and entry:
                entry = entry[0]
            models = [entry["model"]] if isinstance(entry, dict) and isinstance(entry.get("model"), str) else []
            state = f"minecraft:{block_name}" if not key else f"minecraft:{block_name}[{key}]"
            out.append((state, models))
        return out
    state, models = _pick_default_state_str(block_name, bs_doc)
    return [(state, models)]


def _pick_default_state_str(block_name: str, bs_doc: dict[str, Any]) -> tuple[str, list[str]]:
    """Build one concrete state string (`minecraft:foo[k=v,...]`) and its model IDs from blockstate JSON."""
    variants = bs_doc.get("variants")
    if isinstance(variants, dict) and variants:
        key = "" if "" in variants else sorted(variants.keys())[0]
        entry = variants[key]
        if isinstance(entry, list) and entry:
            entry = entry[0]
        models = [entry["model"]] if isinstance(entry, dict) and isinstance(entry.get("model"), str) else []
        state = f"minecraft:{block_name}" if not key else f"minecraft:{block_name}[{key}]"
        return state, models

    multipart = bs_doc.get("multipart")
    if isinstance(multipart, list) and multipart:
        props: dict[str, str] = {}
        models: list[str] = []
        for part in multipart:
            if not isinstance(part, dict):
                continue
            when = part.get("when")
            if isinstance(when, dict):
                if "OR" in when and isinstance(when["OR"], list) and when["OR"]:
                    first_branch = when["OR"][0]
                    if isinstance(first_branch, dict):
                        for pk, pv in first_branch.items():
                            props.setdefault(pk, str(pv).split("|")[0])
                elif "AND" in when and isinstance(when["AND"], list):
                    for branch in when["AND"]:
                        if isinstance(branch, dict):
                            for pk, pv in branch.items():
                                props.setdefault(pk, str(pv).split("|")[0])
                else:
                    for pk, pv in when.items():
                        props.setdefault(pk, str(pv).split("|")[0])
            apply = part.get("apply")
            if isinstance(apply, list) and apply:
                apply = apply[0]
            if isinstance(apply, dict) and isinstance(apply.get("model"), str):
                models.append(apply["model"])
        if props:
            prop_str = ",".join(f"{k}={v}" for k, v in sorted(props.items()))
            state = f"minecraft:{block_name}[{prop_str}]"
        else:
            state = f"minecraft:{block_name}"
        return state, models

    return f"minecraft:{block_name}", []


def extract_vanilla_render_truth(jar_path: Path) -> dict[str, Any]:
    """Extract complete Vanilla 1.21.1 texture, sprite, 9-slice, and blockstate ground truth."""
    block_textures: dict[str, dict[str, Any]] = {}
    item_textures: dict[str, dict[str, Any]] = {}
    gui_sprites: dict[str, dict[str, Any]] = {}
    env_misc_textures: dict[str, dict[str, Any]] = {}
    jar_entity_textures: list[str] = []
    mcmetas: dict[str, dict[str, Any]] = {}
    raw_blockstates: dict[str, dict[str, Any]] = {}
    raw_models: dict[str, dict[str, Any]] = {}

    with zipfile.ZipFile(jar_path, "r") as zf:
        for name in sorted(zf.namelist()):
            if name.startswith("assets/minecraft/textures/") and name.endswith(".png.mcmeta"):
                try:
                    mcmetas[name[:-7]] = json.loads(zf.read(name).decode("utf-8"))
                except Exception:
                    pass
            elif name.startswith("assets/minecraft/blockstates/") and name.endswith(".json"):
                bname = name[len("assets/minecraft/blockstates/") : -5]
                try:
                    raw_blockstates[bname] = json.loads(zf.read(name).decode("utf-8"))
                except Exception:
                    pass
            elif name.startswith("assets/minecraft/models/") and name.endswith(".json"):
                mname = name[len("assets/minecraft/models/") : -5]
                try:
                    raw_models[mname] = json.loads(zf.read(name).decode("utf-8"))
                except Exception:
                    pass

        for name in sorted(zf.namelist()):
            if not (name.startswith("assets/minecraft/textures/") and name.endswith(".png")):
                continue
            rel = name[len("assets/minecraft/textures/") :]
            dims = _png_dimensions(zf.read(name))
            if dims is None:
                continue
            w, h = dims
            meta = mcmetas.get(name) or {}
            info: dict[str, Any] = {"w": w, "h": h}
            if isinstance(meta.get("animation"), dict):
                anim = meta["animation"]
                info["animated"] = True
                info["frametime"] = int(anim.get("frametime", 1))
                info["interpolate"] = bool(anim.get("interpolate", False))
            if rel.startswith("block/"):
                block_textures[rel[:-4]] = info
            elif rel.startswith("item/"):
                item_textures[rel[:-4]] = info
            elif rel.startswith("gui/sprites/"):
                gui_meta = meta.get("gui") if isinstance(meta.get("gui"), dict) else None
                scaling = gui_meta.get("scaling") if isinstance(gui_meta, dict) else None
                if isinstance(scaling, dict) and scaling.get("type") == "nine_slice":
                    b = scaling.get("border")
                    if isinstance(b, int):
                        info["nine_slice"] = {"left": b, "top": b, "right": b, "bottom": b}
                    elif isinstance(b, dict):
                        info["nine_slice"] = {
                            "left": int(b.get("left", 0)),
                            "top": int(b.get("top", 0)),
                            "right": int(b.get("right", 0)),
                            "bottom": int(b.get("bottom", 0)),
                        }
                gui_sprites[rel[len("gui/sprites/") : -4]] = info
            elif rel.startswith(("colormap/", "environment/", "misc/")):
                env_misc_textures[rel[:-4]] = info
            elif rel.startswith("entity/"):
                jar_entity_textures.append(name)

    model_cache: dict[str, tuple[bool, list[str]]] = {}
    blockstates: list[dict[str, Any]] = []
    all_variant_states: list[dict[str, Any]] = []
    for bname, bs_doc in sorted(raw_blockstates.items()):
        state_str, models = _pick_default_state_str(bname, bs_doc)
        expects_quads = False
        refs: set[str] = set()
        for mid in models:
            has_el, texs = _resolve_model_has_elements(mid, raw_models, model_cache)
            if has_el:
                expects_quads = True
            refs.update(texs)
        blockstates.append(
            {
                "block": bname,
                "state": state_str,
                "models": models,
                "expects_quads": expects_quads,
                "textures": sorted(refs),
            }
        )
        for v_state, v_models in _collect_all_variant_states(bname, bs_doc):
            v_expects = False
            for mid in v_models:
                has_el, _ = _resolve_model_has_elements(mid, raw_models, model_cache)
                if has_el:
                    v_expects = True
            all_variant_states.append(
                {
                    "block": bname,
                    "state": v_state,
                    "expects_quads": v_expects,
                }
            )

    item_models: dict[str, list[str]] = {}
    for mname in sorted(raw_models.keys()):
        if not mname.startswith("item/"):
            continue
        _, texs = _resolve_model_has_elements(mname, raw_models, model_cache)
        item_models[mname[len("item/") :]] = texs

    render_types = _extract_item_block_render_types()
    solid_render = _extract_solid_render_facts()

    return {
        "schema": "megu-vanilla-render-truth/1",
        "vanilla_version": "1.21.1",
        "jar_path": str(jar_path),
        "counts": {
            "block_textures": len(block_textures),
            "item_textures": len(item_textures),
            "item_models": len(item_models),
            "gui_sprites": len(gui_sprites),
            "gui_nine_slice": sum(1 for v in gui_sprites.values() if "nine_slice" in v),
            "env_misc_textures": len(env_misc_textures),
            "blockstates_total": len(blockstates),
            "blockstate_variants_total": len(all_variant_states),
            "blockstates_with_elements": sum(1 for b in blockstates if b["expects_quads"]),
            "render_types_non_solid": len(render_types),
            "solid_render_facts": len(solid_render),
        },
        "block_textures": block_textures,
        "item_textures": item_textures,
        "item_models": item_models,
        "gui_sprites": gui_sprites,
        "env_misc_textures": env_misc_textures,
        "jar_entity_textures": jar_entity_textures,
        "blockstates": blockstates,
        "all_variant_states": all_variant_states,
        "render_types": render_types,
        "solid_render": solid_render,
    }
