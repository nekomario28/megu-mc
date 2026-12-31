# SPDX-License-Identifier: LGPL-3.0-or-later
"""Warm persistent Vanilla 1.21.1 JVM GUI Oracle launcher & NDJSON client.

Resolves all Mojang official class/field/method names directly from the local
1.21.1 ProGuard mappings into a runtime `mappings.properties`, compiles
`VanillaGuiOracle.java` once (in its own `dev.megu.guiparity` package — zero
signer conflict with Mojang's signed 1.21.1.jar), and keeps one warm JVM alive
for ~1-3 ms/case differential execution.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[3]
JAVA_SRC = Path(__file__).resolve().parent / "VanillaGuiOracle.java"
CACHE_ROOT = Path("/data/tmp/megu-gui-parity-oracle")

CLASS_KEYS: dict[str, str] = {
    "SharedConstants": "net.minecraft.SharedConstants",
    "Bootstrap": "net.minecraft.server.Bootstrap",
    "ItemStack": "net.minecraft.world.item.ItemStack",
    "Item": "net.minecraft.world.item.Item",
    "ItemLike": "net.minecraft.world.level.ItemLike",
    "BuiltInRegistries": "net.minecraft.core.registries.BuiltInRegistries",
    "Registry": "net.minecraft.core.Registry",
    "ResourceLocation": "net.minecraft.resources.ResourceLocation",
    "Inventory": "net.minecraft.world.entity.player.Inventory",
    "Player": "net.minecraft.world.entity.player.Player",
    "ServerPlayer": "net.minecraft.server.level.ServerPlayer",
    "Abilities": "net.minecraft.world.entity.player.Abilities",
    "InventoryMenu": "net.minecraft.world.inventory.InventoryMenu",
    "MenuType": "net.minecraft.world.inventory.MenuType",
    "AbstractContainerMenu": "net.minecraft.world.inventory.AbstractContainerMenu",
    "Slot": "net.minecraft.world.inventory.Slot",
    "ClickType": "net.minecraft.world.inventory.ClickType",
    "GuiGraphics": "net.minecraft.client.gui.GuiGraphics",
    "PoseStack": "com.mojang.blaze3d.vertex.PoseStack",
    "MultiBufferSource": "net.minecraft.client.renderer.MultiBufferSource",
    "MultiBufferSource$BufferSource": "net.minecraft.client.renderer.MultiBufferSource$BufferSource",
    "ByteBufferBuilder": "com.mojang.blaze3d.vertex.ByteBufferBuilder",
    "BufferBuilder": "com.mojang.blaze3d.vertex.BufferBuilder",
    "MeshData": "com.mojang.blaze3d.vertex.MeshData",
    "RenderType": "net.minecraft.client.renderer.RenderType",
    "RenderStateShard": "net.minecraft.client.renderer.RenderStateShard",
    "AbstractContainerScreen": "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen",
    "InventoryScreen": "net.minecraft.client.gui.screens.inventory.InventoryScreen",
    "TooltipRenderUtil": "net.minecraft.client.gui.screens.inventory.tooltip.TooltipRenderUtil",
    "Window": "com.mojang.blaze3d.platform.Window",
    "Entity": "net.minecraft.world.entity.Entity",
    "ClientLevel": "net.minecraft.client.multiplayer.ClientLevel",
    "ClientPacketListener": "net.minecraft.client.multiplayer.ClientPacketListener",
    "FeatureFlags": "net.minecraft.world.flag.FeatureFlags",
    "Level": "net.minecraft.world.level.Level",
    "RegistryAccess": "net.minecraft.core.RegistryAccess",
    "RegistryAccess$ImmutableRegistryAccess": "net.minecraft.core.RegistryAccess$ImmutableRegistryAccess",
    "MappedRegistry": "net.minecraft.core.MappedRegistry",
    "Registries": "net.minecraft.core.registries.Registries",
    "ResourceKey": "net.minecraft.resources.ResourceKey",
    "RecipeManager": "net.minecraft.world.item.crafting.RecipeManager",
    "DeathScreen": "net.minecraft.client.gui.screens.DeathScreen",
    "Screen": "net.minecraft.client.gui.screens.Screen",
    "HeaderAndFooterLayout": "net.minecraft.client.gui.layouts.HeaderAndFooterLayout",
    "GridLayout": "net.minecraft.client.gui.layouts.GridLayout",
    "GridLayout$RowHelper": "net.minecraft.client.gui.layouts.GridLayout$RowHelper",
    "LinearLayout": "net.minecraft.client.gui.layouts.LinearLayout",
    "LayoutSettings": "net.minecraft.client.gui.layouts.LayoutSettings",
    "LayoutElement": "net.minecraft.client.gui.layouts.LayoutElement",
    "SpacerElement": "net.minecraft.client.gui.layouts.SpacerElement",
}

MEMBER_KEYS: list[tuple[str, str, str, tuple[str, ...] | None]] = [
    ("SharedConstants.tryDetectVersion", "net.minecraft.SharedConstants", "tryDetectVersion", ()),
    ("Bootstrap.bootStrap", "net.minecraft.server.Bootstrap", "bootStrap", ()),
    ("ItemStack.EMPTY", "net.minecraft.world.item.ItemStack", "EMPTY", None),
    ("ItemStack.isEmpty", "net.minecraft.world.item.ItemStack", "isEmpty", ()),
    ("ItemStack.getItem", "net.minecraft.world.item.ItemStack", "getItem", ()),
    ("ItemStack.getCount", "net.minecraft.world.item.ItemStack", "getCount", ()),
    ("ItemStack.copyWithCount", "net.minecraft.world.item.ItemStack", "copyWithCount", ("int",)),
    ("BuiltInRegistries.ITEM", "net.minecraft.core.registries.BuiltInRegistries", "ITEM", None),
    ("BuiltInRegistries.MENU", "net.minecraft.core.registries.BuiltInRegistries", "MENU", None),
    ("MenuType.create", "net.minecraft.world.inventory.MenuType", "create", ("int", "net.minecraft.world.entity.player.Inventory")),
    ("Registry.get", "net.minecraft.core.Registry", "get", ("net.minecraft.resources.ResourceLocation",)),
    ("Registry.getKey", "net.minecraft.core.Registry", "getKey", ("java.lang.Object",)),
    ("ResourceLocation.parse", "net.minecraft.resources.ResourceLocation", "parse", ("java.lang.String",)),
    ("Player.abilities", "net.minecraft.world.entity.player.Player", "abilities", None),
    ("Player.inventory", "net.minecraft.world.entity.player.Player", "inventory", None),
    ("AbstractContainerMenu.slots", "net.minecraft.world.inventory.AbstractContainerMenu", "slots", None),
    ("AbstractContainerMenu.getCarried", "net.minecraft.world.inventory.AbstractContainerMenu", "getCarried", ()),
    ("AbstractContainerMenu.setCarried", "net.minecraft.world.inventory.AbstractContainerMenu", "setCarried", ("net.minecraft.world.item.ItemStack",)),
    ("AbstractContainerMenu.clicked", "net.minecraft.world.inventory.AbstractContainerMenu", "clicked", ("int", "int", "net.minecraft.world.inventory.ClickType", "net.minecraft.world.entity.player.Player")),
    ("AbstractContainerMenu.getStateId", "net.minecraft.world.inventory.AbstractContainerMenu", "getStateId", ()),
    ("AbstractContainerMenu.canItemQuickReplace", "net.minecraft.world.inventory.AbstractContainerMenu", "canItemQuickReplace", ("net.minecraft.world.inventory.Slot", "net.minecraft.world.item.ItemStack", "boolean")),
    ("AbstractContainerMenu.getQuickCraftPlaceCount", "net.minecraft.world.inventory.AbstractContainerMenu", "getQuickCraftPlaceCount", ("java.util.Set", "int", "net.minecraft.world.item.ItemStack")),
    ("Slot.index", "net.minecraft.world.inventory.Slot", "index", None),
    ("Slot.x", "net.minecraft.world.inventory.Slot", "x", None),
    ("Slot.y", "net.minecraft.world.inventory.Slot", "y", None),
    ("Slot.getItem", "net.minecraft.world.inventory.Slot", "getItem", ()),
    ("Slot.set", "net.minecraft.world.inventory.Slot", "set", ("net.minecraft.world.item.ItemStack",)),
    ("Slot.hasItem", "net.minecraft.world.inventory.Slot", "hasItem", ()),
    ("Slot.isActive", "net.minecraft.world.inventory.Slot", "isActive", ()),
    ("Slot.isHighlightable", "net.minecraft.world.inventory.Slot", "isHighlightable", ()),
    ("GuiGraphics.pose", "net.minecraft.client.gui.GuiGraphics", "pose", None),
    ("GuiGraphics.poseMethod", "net.minecraft.client.gui.GuiGraphics", "pose", ()),
    ("GuiGraphics.bufferSource", "net.minecraft.client.gui.GuiGraphics", "bufferSource", None),
    ("GuiGraphics.managed", "net.minecraft.client.gui.GuiGraphics", "managed", None),
    ("GuiGraphics.fill_iiiii", "net.minecraft.client.gui.GuiGraphics", "fill", ("int", "int", "int", "int", "int")),
    ("GuiGraphics.fill_rt_iiiii", "net.minecraft.client.gui.GuiGraphics", "fill", ("net.minecraft.client.renderer.RenderType", "int", "int", "int", "int", "int")),
    ("GuiGraphics.fillGradient_6", "net.minecraft.client.gui.GuiGraphics", "fillGradient", ("int", "int", "int", "int", "int", "int")),
    ("RenderType.guiTextHighlight", "net.minecraft.client.renderer.RenderType", "guiTextHighlight", ()),
    ("DeathScreen.renderDeathBackground", "net.minecraft.client.gui.screens.DeathScreen", "renderDeathBackground", ("net.minecraft.client.gui.GuiGraphics", "int", "int")),
    ("Screen.width", "net.minecraft.client.gui.screens.Screen", "width", None),
    ("Screen.height", "net.minecraft.client.gui.screens.Screen", "height", None),
    ("HeaderAndFooterLayout.addToHeader", "net.minecraft.client.gui.layouts.HeaderAndFooterLayout", "addToHeader", ("net.minecraft.client.gui.layouts.LayoutElement",)),
    ("HeaderAndFooterLayout.addToContents", "net.minecraft.client.gui.layouts.HeaderAndFooterLayout", "addToContents", ("net.minecraft.client.gui.layouts.LayoutElement",)),
    ("HeaderAndFooterLayout.addToFooter", "net.minecraft.client.gui.layouts.HeaderAndFooterLayout", "addToFooter", ("net.minecraft.client.gui.layouts.LayoutElement",)),
    ("HeaderAndFooterLayout.arrangeElements", "net.minecraft.client.gui.layouts.HeaderAndFooterLayout", "arrangeElements", ()),
    ("GridLayout.defaultCellSetting", "net.minecraft.client.gui.layouts.GridLayout", "defaultCellSetting", ()),
    ("GridLayout.createRowHelper", "net.minecraft.client.gui.layouts.GridLayout", "createRowHelper", ("int",)),
    ("GridLayout$RowHelper.addChild", "net.minecraft.client.gui.layouts.GridLayout$RowHelper", "addChild", ("net.minecraft.client.gui.layouts.LayoutElement",)),
    ("LinearLayout.horizontal", "net.minecraft.client.gui.layouts.LinearLayout", "horizontal", ()),
    ("LinearLayout.vertical", "net.minecraft.client.gui.layouts.LinearLayout", "vertical", ()),
    ("LinearLayout.spacing", "net.minecraft.client.gui.layouts.LinearLayout", "spacing", ("int",)),
    ("LinearLayout.addChild", "net.minecraft.client.gui.layouts.LinearLayout", "addChild", ("net.minecraft.client.gui.layouts.LayoutElement",)),
    ("LayoutSettings.paddingHorizontal", "net.minecraft.client.gui.layouts.LayoutSettings", "paddingHorizontal", ("int",)),
    ("LayoutSettings.paddingBottom", "net.minecraft.client.gui.layouts.LayoutSettings", "paddingBottom", ("int",)),
    ("LayoutSettings.alignHorizontallyCenter", "net.minecraft.client.gui.layouts.LayoutSettings", "alignHorizontallyCenter", ()),
    ("LayoutElement.getX", "net.minecraft.client.gui.layouts.LayoutElement", "getX", ()),
    ("LayoutElement.getY", "net.minecraft.client.gui.layouts.LayoutElement", "getY", ()),
    ("LayoutElement.getWidth", "net.minecraft.client.gui.layouts.LayoutElement", "getWidth", ()),
    ("LayoutElement.getHeight", "net.minecraft.client.gui.layouts.LayoutElement", "getHeight", ()),
    ("PoseStack.pushPose", "com.mojang.blaze3d.vertex.PoseStack", "pushPose", ()),
    ("PoseStack.popPose", "com.mojang.blaze3d.vertex.PoseStack", "popPose", ()),
    ("PoseStack.translate", "com.mojang.blaze3d.vertex.PoseStack", "translate", ("float", "float", "float")),
    ("MultiBufferSource.immediate", "net.minecraft.client.renderer.MultiBufferSource", "immediate", ("com.mojang.blaze3d.vertex.ByteBufferBuilder",)),
    ("BufferSource.startedBuilders", "net.minecraft.client.renderer.MultiBufferSource$BufferSource", "startedBuilders", None),
    ("BufferSource.lastSharedType", "net.minecraft.client.renderer.MultiBufferSource$BufferSource", "lastSharedType", None),
    ("BufferBuilder.build", "com.mojang.blaze3d.vertex.BufferBuilder", "build", ()),
    ("MeshData.vertexBuffer", "com.mojang.blaze3d.vertex.MeshData", "vertexBuffer", ()),
    ("RenderStateShard.name", "net.minecraft.client.renderer.RenderStateShard", "name", None),
    ("AbstractContainerScreen.imageWidth", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "imageWidth", None),
    ("AbstractContainerScreen.imageHeight", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "imageHeight", None),
    ("AbstractContainerScreen.leftPos", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "leftPos", None),
    ("AbstractContainerScreen.topPos", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "topPos", None),
    ("AbstractContainerScreen.isHovering", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "isHovering", ("int", "int", "int", "int", "double", "double")),
    ("AbstractContainerScreen.renderSlotHighlight", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen", "renderSlotHighlight", ("net.minecraft.client.gui.GuiGraphics", "int", "int", "int")),
    ("TooltipRenderUtil.renderTooltipBackground", "net.minecraft.client.gui.screens.inventory.tooltip.TooltipRenderUtil", "renderTooltipBackground", ("net.minecraft.client.gui.GuiGraphics", "int", "int", "int", "int", "int")),
    ("Window.framebufferWidth", "com.mojang.blaze3d.platform.Window", "framebufferWidth", None),
    ("Window.framebufferHeight", "com.mojang.blaze3d.platform.Window", "framebufferHeight", None),
    ("Window.calculateScale", "com.mojang.blaze3d.platform.Window", "calculateScale", ("int", "boolean")),
    ("Entity.level", "net.minecraft.world.entity.Entity", "level", None),
    ("Level.isClientSide", "net.minecraft.world.level.Level", "isClientSide", None),
    ("Level.registryAccess", "net.minecraft.world.level.Level", "registryAccess", None),
    ("ClientLevel.connection", "net.minecraft.client.multiplayer.ClientLevel", "connection", None),
    ("ClientPacketListener.enabledFeatures", "net.minecraft.client.multiplayer.ClientPacketListener", "enabledFeatures", None),
    ("FeatureFlags.VANILLA_SET", "net.minecraft.world.flag.FeatureFlags", "VANILLA_SET", None),
    ("ClientPacketListener.registryAccess", "net.minecraft.client.multiplayer.ClientPacketListener", "registryAccess", None),
    ("ClientPacketListener.recipeManager", "net.minecraft.client.multiplayer.ClientPacketListener", "recipeManager", None),
    ("RegistryAccess.EMPTY", "net.minecraft.core.RegistryAccess", "EMPTY", None),
    ("RegistryAccess.freeze", "net.minecraft.core.RegistryAccess", "freeze", ()),
    ("Registries.BANNER_PATTERN", "net.minecraft.core.registries.Registries", "BANNER_PATTERN", None),
    ("MappedRegistry.freeze", "net.minecraft.core.MappedRegistry", "freeze", ()),
    ("RecipeManager.byType", "net.minecraft.world.item.crafting.RecipeManager", "byType", None),
    ("RecipeManager.byName", "net.minecraft.world.item.crafting.RecipeManager", "byName", None),
]


def parse_proguard_subset(mappings_path: Path) -> tuple[dict[str, str], dict[tuple[str, str], str], dict[tuple[str, str, tuple[str, ...]], str]]:
    wanted_classes = set(CLASS_KEYS.values()) | {m[1] for m in MEMBER_KEYS}
    cls_map: dict[str, str] = {}
    field_map: dict[tuple[str, str], str] = {}
    method_map: dict[tuple[str, str, tuple[str, ...]], str] = {}

    cur_mojang: str | None = None
    in_wanted = False
    m_re = re.compile(r"^\s+(?:\d+:\d+:)?\S+\s+([A-Za-z0-9_$<>]+)\(([^)]*)\)\s*->\s*(\S+)$")
    f_re = re.compile(r"^\s+\S+\s+([A-Za-z0-9_$]+)\s*->\s*(\S+)$")

    with mappings_path.open("r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            if not line or line.startswith("#"):
                continue
            if not line[0].isspace():
                s = line.strip()
                if s.endswith(":") and " -> " in s:
                    mojang, obf = s[:-1].split(" -> ", 1)
                    cur_mojang = mojang
                    in_wanted = mojang in wanted_classes
                    if in_wanted:
                        cls_map[mojang] = obf
                else:
                    cur_mojang = None
                    in_wanted = False
                continue
            if not in_wanted or cur_mojang is None:
                continue
            mm = m_re.match(line)
            if mm:
                mname, params_raw, obf = mm.group(1), mm.group(2).strip(), mm.group(3)
                params = tuple(p.strip() for p in params_raw.split(",") if p.strip()) if params_raw else ()
                method_map[(cur_mojang, mname, params)] = obf
                continue
            fm = f_re.match(line)
            if fm:
                fname, obf = fm.group(1), fm.group(2)
                field_map[(cur_mojang, fname)] = obf

    return cls_map, field_map, method_map


def build_mappings_properties(mappings_path: Path) -> str:
    cls_map, field_map, method_map = parse_proguard_subset(mappings_path)
    lines: list[str] = []
    for key, mojang in CLASS_KEYS.items():
        if mojang not in cls_map:
            raise RuntimeError(f"ProGuard mapping missing class: {mojang}")
        lines.append(f"class.{key}={cls_map[mojang]}")
    for tok, mojang, member, params in MEMBER_KEYS:
        if params is None:
            obf = field_map.get((mojang, member))
            if obf is None:
                raise RuntimeError(f"ProGuard mapping missing field: {mojang}.{member}")
            lines.append(f"member.{tok}={obf}")
        else:
            obf = method_map.get((mojang, member, params))
            if obf is None:
                raise RuntimeError(f"ProGuard mapping missing method: {mojang}.{member}({','.join(params)})")
            lines.append(f"member.{tok}={obf}")
    return "\n".join(lines) + "\n"


def discover_vanilla_runtime() -> dict[str, Any]:
    sys.path.insert(0, str(REPO_ROOT / "tools"))
    import vanilla_ref as vref  # type: ignore

    paths = vref.Paths()
    if not paths.jar or not paths.mappings or not paths.assets:
        raise RuntimeError(f"Vanilla 1.21.1 inputs incomplete:\n{paths.describe()}")

    ver_json = Path.home() / ".minecraft/versions/1.21.1/1.21.1.json"
    libs_dir = Path.home() / ".minecraft/libraries"
    if not ver_json.is_file() or not libs_dir.is_dir():
        raise RuntimeError("Missing 1.21.1.json or ~/.minecraft/libraries")

    ver_data = json.loads(ver_json.read_text(encoding="utf-8"))
    cp_jars: list[str] = [str(paths.jar)]
    for lib in ver_data.get("libraries", []):
        rules = lib.get("rules")
        if rules:
            allowed = False
            for r in rules:
                os_name = r.get("os", {}).get("name")
                if os_name is None or os_name == "linux":
                    allowed = r.get("action") == "allow"
            if not allowed:
                continue
        art = lib.get("downloads", {}).get("artifact")
        if art and art.get("path"):
            p = libs_dir / art["path"]
            if p.is_file():
                cp_jars.append(str(p))

    java_bin = "/usr/lib/jvm/java-21-openjdk/bin/java"
    javac_bin = "/usr/lib/jvm/java-21-openjdk/bin/javac"
    if not Path(java_bin).is_file():
        java_bin = "java"
        javac_bin = "javac"

    return {
        "java": java_bin,
        "javac": javac_bin,
        "client_jar": Path(paths.jar),
        "mappings": Path(paths.mappings),
        "assets_dir": Path(paths.assets),
        "asset_index": paths.index,
        "classpath": os.pathsep.join(cp_jars),
    }


def ensure_compiled(rt: dict[str, Any]) -> tuple[Path, Path]:
    src_text = JAVA_SRC.read_text(encoding="utf-8")
    props_text = build_mappings_properties(rt["mappings"])
    digest = hashlib.sha256((src_text + "|" + props_text).encode("utf-8")).hexdigest()[:16]
    build_dir = CACHE_ROOT / digest
    classes_dir = build_dir / "classes"
    props_path = build_dir / "mappings.properties"
    stamp = build_dir / "compiled.ok"
    if stamp.is_file() and props_path.is_file():
        return classes_dir, props_path

    classes_dir.mkdir(parents=True, exist_ok=True)
    props_path.write_text(props_text, encoding="utf-8")
    proc = subprocess.run(
        [rt["javac"], "-proc:none", "-cp", rt["classpath"], "-d", str(classes_dir), str(JAVA_SRC)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"VanillaGuiOracle javac failed:\n{proc.stderr}\n{proc.stdout}")
    stamp.write_text("ok\n", encoding="utf-8")
    return classes_dir, props_path


class WarmVanillaDaemon:
    """Persistent warm JVM client speaking NDJSON TraceRequest -> CanonicalGuiTrace."""

    def __init__(self) -> None:
        self.rt = discover_vanilla_runtime()
        self.classes_dir, self.props_path = ensure_compiled(self.rt)
        self.proc: subprocess.Popen[str] | None = None
        self.ready_info: dict[str, Any] = {}

    def start(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            return
        cp = str(self.classes_dir) + os.pathsep + self.rt["classpath"]
        self.proc = subprocess.Popen(
            [
                self.rt["java"],
                "-Xmx512m",
                "-cp",
                cp,
                "dev.megu.guiparity.VanillaGuiOracle",
                str(self.props_path),
                str(self.rt["client_jar"]),
                str(self.rt["assets_dir"]),
                str(self.rt["asset_index"]),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        assert self.proc.stdout is not None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"VanillaGuiOracle exited before ready:\n{err}")
            s = line.strip()
            if s.startswith("{") and '"ready"' in s:
                self.ready_info = json.loads(s)
                break

    def query(self, req: dict[str, Any]) -> dict[str, Any]:
        self.start()
        assert self.proc is not None and self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(req, separators=(",", ":")) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"VanillaGuiOracle EOF:\n{err}")
            s = line.strip()
            if s.startswith("{"):
                return json.loads(s)

    def close(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                assert self.proc.stdin is not None
                self.proc.stdin.write('{"cmd":"quit"}\n')
                self.proc.stdin.flush()
                self.proc.wait(timeout=3)
            except Exception:
                self.proc.kill()
        self.proc = None

    def __enter__(self) -> "WarmVanillaDaemon":
        self.start()
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()


if __name__ == "__main__":
    import time

    t0 = time.perf_counter()
    with WarmVanillaDaemon() as d:
        t_boot = time.perf_counter() - t0
        sample = {
            "case_id": "smoke_hover",
            "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "ja_jp", "force_unicode": False},
            "initial_state": {"screen": "inventory", "slots": {"36": {"item": "minecraft:oak_log", "count": 16}}},
            "steps": [
                {
                    "type": "mouse_move",
                    "slot_offset_from": 36,
                    "dx": 8,
                    "dy": 8,
                    "hit_probes": [
                        {"slot_offset_from": 36, "dx": -1, "dy": 8},
                        {"slot_offset_from": 36, "dx": 16, "dy": 8},
                        {"slot_offset_from": 36, "dx": 17, "dy": 8},
                    ],
                }
            ],
        }
        t1 = time.perf_counter()
        resp = d.query(sample)
        dt_ms = (time.perf_counter() - t1) * 1000.0
        # Run 2nd warm query to measure steady-state latency
        t2 = time.perf_counter()
        resp2 = d.query(sample)
        dt2_ms = (time.perf_counter() - t2) * 1000.0
        st = resp["steps"][0]
        print(f"boot={t_boot:.2f}s q1={dt_ms:.2f}ms q2={dt2_ms:.2f}ms ready={d.ready_info}")
        print(f"hovered={st['hovered_slot']} ops={len(st['draw_ops'])} tooltip={st['tooltip_lines']}")
        for op in st["draw_ops"]:
            print(" ", op["order"], op["kind"], op["role"], op["rect"], op["layer"], op["blend"], op["color"])
        print("hit_probes:", st["hit_probes"])
