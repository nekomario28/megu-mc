# SPDX-License-Identifier: LGPL-3.0-or-later
"""Canonical GUI differential schema: TraceRequest, CanonicalGuiTrace, and 3-valued Verdict.

Every comparison is strictly 3-valued:
  - MATCH   : Both Vanilla 1.21.1 Oracle and Megu executed the exact same deterministic
              trace and agreed across draw semantics, hit testing, focus, state, packets,
              font/glyph resolution, and side effects (and pixel tier when required).
  - DIFF    : Both sides executed and diverged on at least one concrete semantic/behavioral
              or pixel invariant.
  - UNKNOWN : Unobserved, uninstrumented, unimplemented, or missing required asset/oracle.
              Never reported as MATCH or "no diff".
"""
from __future__ import annotations

from dataclasses import asdict, dataclass, field
from typing import Any, Literal

SCHEMA_VERSION = "megu-gui-parity-trace/1"

Verdict = Literal["MATCH", "DIFF", "UNKNOWN"]
VERDICT_MATCH: Verdict = "MATCH"
VERDICT_DIFF: Verdict = "DIFF"
VERDICT_UNKNOWN: Verdict = "UNKNOWN"

# Canonical draw primitive kinds — FillRect, FillGradient, and BorderRect are
# strictly distinct even when they share the exact same bounding rectangle.
DRAW_OP_KINDS = (
    "FillRect",
    "FillGradient",
    "BorderRect",
    "BlitSprite",
    "BlitTexture",
    "TextRun",
    "ItemStack",
    "TooltipFrame",
    "EntityInGui",
    "ScreenEffectOverlay",
)


@dataclass
class Rect:
    x: int
    y: int
    w: int
    h: int


@dataclass
class Rgba:
    r: int
    g: int
    b: int
    a: int

    @classmethod
    def from_argb_u32(cls, argb: int) -> "Rgba":
        v = argb & 0xFFFFFFFF
        return cls(
            r=(v >> 16) & 0xFF,
            g=(v >> 8) & 0xFF,
            b=v & 0xFF,
            a=(v >> 24) & 0xFF,
        )

    def to_argb_hex(self) -> str:
        v = ((self.a & 0xFF) << 24) | ((self.r & 0xFF) << 16) | ((self.g & 0xFF) << 8) | (self.b & 0xFF)
        return f"0x{v:08X}"


@dataclass
class GlyphTrace:
    ch: str
    codepoint: int
    advance: float
    # "bitmap" | "unihex" | "ttf" | "builtin" | "missing"
    source: str
    missing: bool = False


@dataclass
class CanonicalDrawOp:
    """Lossless semantic draw primitive emitted in exact draw order (back-to-front)."""

    order: int
    kind: str  # one of DRAW_OP_KINDS
    role: str  # semantic role tag when known, e.g. "slot_highlight", "drag_ghost", "slot_item", "tooltip", "label", "panel"
    rect: Rect
    z: float = 0.0
    layer: str = "gui"  # "gui" | "gui_overlay" | "gui_text_highlight" | "world_overlay"
    blend: str = "src_over"  # "src_over" | "gui_overlay_no_depth" | "invert_highlight" | "opaque"
    depth_test: bool = True
    clip: Rect | None = None
    # Kind-specific payload (color / gradient / border thickness / sprite / text / item)
    color: Rgba | None = None
    color_bottom: Rgba | None = None
    thickness: int | None = None
    sprite_id: str | None = None
    texture_id: str | None = None
    text: str | None = None
    drop_shadow: bool | None = None
    glyphs: list[GlyphTrace] = field(default_factory=list)
    item_id: str | None = None
    item_count: int | None = None


@dataclass
class HitProbeResult:
    x: int
    y: int
    target_kind: str  # "slot" | "widget" | "outside" | "none"
    target_id: str
    hit_rect: Rect | None = None


@dataclass
class PacketTrace:
    kind: str  # e.g. "ServerboundContainerClickPacket"
    container_id: int
    state_id: int
    slot_num: int
    button_num: int
    click_type: str  # "PICKUP" | "QUICK_MOVE" | "SWAP" | "CLONE" | "THROW" | "QUICK_CRAFT" | "PICKUP_ALL"
    carried_item: str
    carried_count: int
    changed_slots: dict[str, dict[str, Any]] = field(default_factory=dict)


@dataclass
class SideEffectsTrace:
    sounds: list[dict[str, Any]] = field(default_factory=list)
    cursor_shape: str = "default"
    clipboard: str | None = None
    narration: list[str] = field(default_factory=list)


@dataclass
class StepTrace:
    step_index: int
    event: dict[str, Any]
    draw_ops: list[CanonicalDrawOp] = field(default_factory=list)
    hit_probes: list[HitProbeResult] = field(default_factory=list)
    focused_widget: str | None = None
    hovered_slot: int | None = None
    carried_item: str = ""
    carried_count: int = 0
    tooltip_lines: list[str] = field(default_factory=list)
    quick_craft_slots: list[int] = field(default_factory=list)
    slots_snapshot: dict[str, dict[str, Any]] = field(default_factory=dict)
    packets: list[PacketTrace] = field(default_factory=list)
    side_effects: SideEffectsTrace = field(default_factory=SideEffectsTrace)


@dataclass
class TraceEnvelope:
    schema: str
    engine: str  # "vanilla_1_21_1" | "megu"
    case_id: str
    env: dict[str, Any]
    steps: list[StepTrace] = field(default_factory=list)
    provenance: dict[str, Any] = field(default_factory=dict)
    error: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)
