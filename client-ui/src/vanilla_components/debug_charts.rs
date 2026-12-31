// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Parameterized Vanilla 1.21.1 F3 Debug Telemetry Charts:
//! mirrors `AbstractDebugChart` + its 4 concrete subclasses:
//! `FpsDebugChart`, `TpsDebugChart`, `PingDebugChart`, `BandwidthDebugChart`
//! (`net.minecraft.client.gui.components.debugchart.*`).

use crate::draw::{text_width, UiColor, UiDrawList, UiRect, UiRenderLayer};
use crate::vanilla_metrics::FONT_LINE_HEIGHT;

/// Vanilla `AbstractDebugChart.CHART_HEIGHT = 60`.
pub const DEBUG_CHART_HEIGHT: u32 = 60;

/// Vanilla `AbstractDebugChart` backdrop color `-1873784752` (`0x90505050` ARGB).
pub const DEBUG_CHART_BG: UiColor = UiColor::rgba(0x50, 0x50, 0x50, 0x90);

/// Vanilla `AbstractDebugChart.COLOR_GREY = 0xE0E0E0`.
pub const DEBUG_CHART_TEXT: UiColor = UiColor::rgb(0xE0, 0xE0, 0xE0);

/// The 4 concrete Vanilla 1.21.1 `AbstractDebugChart` subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugChartKind {
    Fps,
    Tps,
    Ping,
    Bandwidth,
}

impl DebugChartKind {
    pub fn unit_label(self) -> &'static str {
        match self {
            Self::Fps => "ms",
            Self::Tps => "ms",
            Self::Ping => "ms",
            Self::Bandwidth => "B/s",
        }
    }

    pub fn top_scale(self) -> f64 {
        match self {
            // FpsDebugChart: CHART_TOP_FPS = 30 -> 33.33ms
            Self::Fps => 1000.0 / 30.0,
            // TpsDebugChart: 50ms tick budget * 2
            Self::Tps => 100.0,
            // PingDebugChart: CHART_TOP_VALUE = 500
            Self::Ping => 500.0,
            // BandwidthDebugChart: CHART_TOP_VALUE = 0x100000 (1 MiB/s)
            Self::Bandwidth => 1_048_576.0,
        }
    }

    /// Mirrors `AbstractDebugChart.getSampleColor(v, min, cMin, mid, cMid, max, cMax)`.
    pub fn sample_color(self, value: f64) -> UiColor {
        let (mid, max, c_min, c_mid, c_max) = match self {
            Self::Fps => (
                28.0,
                56.0,
                UiColor::rgb(0x00, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0x00, 0x00),
            ),
            Self::Tps => (
                50.0 * 1.125,
                50.0 * 1.25,
                UiColor::rgb(0x00, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0x00, 0x00),
            ),
            Self::Ping => (
                250.0,
                500.0,
                UiColor::rgb(0x00, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0xFF, 0x00),
                UiColor::rgb(0xFF, 0x00, 0x00),
            ),
            Self::Bandwidth => (
                8192.0,
                10_485_760.0,
                // Vanilla BandwidthDebugChart: MIN_COLOR = -16711681 (0xFF00FFFF), MID = -6250241 (0xFFA0A0FF), MAX = -65536
                UiColor::rgb(0x00, 0xFF, 0xFF),
                UiColor::rgb(0xA0, 0xA0, 0xFF),
                UiColor::rgb(0xFF, 0x00, 0x00),
            ),
        };
        if value <= 0.0 {
            c_min
        } else if value < mid {
            lerp_color(c_min, c_mid, (value / mid) as f32)
        } else if value < max {
            lerp_color(c_mid, c_max, ((value - mid) / (max - mid)) as f32)
        } else {
            c_max
        }
    }
}

fn lerp_color(a: UiColor, b: UiColor, t: f32) -> UiColor {
    let t = t.clamp(0.0, 1.0);
    UiColor::rgba(
        (a.r as f32 + (b.r as f32 - a.r as f32) * t) as u8,
        (a.g as f32 + (b.g as f32 - a.g as f32) * t) as u8,
        (a.b as f32 + (b.b as f32 - a.b as f32) * t) as u8,
        255,
    )
}

/// Shared Vanilla `AbstractDebugChart.drawChart(GuiGraphics, x, width)` renderer.
#[derive(Clone, Debug)]
pub struct DebugChartRenderer {
    pub kind: DebugChartKind,
    pub samples: Vec<f64>,
}

impl DebugChartRenderer {
    pub fn new(kind: DebugChartKind, samples: Vec<f64>) -> Self {
        Self { kind, samples }
    }

    /// Vanilla `AbstractDebugChart.getWidth(maxWidth) = min(240, maxWidth)`.
    pub fn chart_width(max_width: u32) -> u32 {
        max_width.min(240)
    }

    /// Returns the logical chart rectangle `(x, screen_h - 60, width, 60)` and draws
    /// the backdrop, 1px sample bars, and min/avg/max legend onto `list`.
    pub fn render(&self, x: i32, width: u32, screen_h: u32, list: &mut UiDrawList) -> UiRect {
        let bottom = screen_h as i32;
        let top = bottom - DEBUG_CHART_HEIGHT as i32;
        let rect = UiRect::new(x, top, width, DEBUG_CHART_HEIGHT);

        // Backdrop on GuiOverlay layer (`AbstractDebugChart.java:31`)
        list.fill_gradient_layer(rect, DEBUG_CHART_BG, DEBUG_CHART_BG, UiRenderLayer::GuiOverlay);

        let top_scale = self.kind.top_scale().max(1.0);
        let count = self.samples.len().min(width as usize);
        let mut min_v = f64::INFINITY;
        let mut max_v = 0.0_f64;
        let mut sum_v = 0.0_f64;

        for (i, &val) in self.samples.iter().rev().take(count).enumerate() {
            min_v = min_v.min(val);
            max_v = max_v.max(val);
            sum_v += val;
            let bar_h = ((val / top_scale) * DEBUG_CHART_HEIGHT as f64)
                .round()
                .clamp(1.0, DEBUG_CHART_HEIGHT as f64) as u32;
            let bx = x + i as i32;
            let color = self.kind.sample_color(val);
            list.fill_gradient_layer(
                UiRect::new(bx, bottom - bar_h as i32, 1, bar_h),
                color,
                color,
                UiRenderLayer::GuiOverlay,
            );
        }

        if count > 0 {
            let avg = sum_v / count as f64;
            let unit = self.kind.unit_label();
            let min_s = format!("{} min", min_v.round() as i64);
            let avg_s = format!("{} avg {}", avg.round() as i64, unit);
            let max_s = format!("{} max", max_v.round() as i64);
            let label_y = top - FONT_LINE_HEIGHT as i32;
            list.text_shadowed(x + 2, label_y, 1, DEBUG_CHART_TEXT, &min_s);
            let avg_w = text_width(&avg_s, 1) as i32;
            list.text_shadowed(x + (width as i32 - avg_w) / 2, label_y, 1, DEBUG_CHART_TEXT, &avg_s);
            let max_w = text_width(&max_s, 1) as i32;
            list.text_shadowed(x + width as i32 - max_w - 2, label_y, 1, DEBUG_CHART_TEXT, &max_s);
        }

        rect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_debug_charts_render_at_vanilla_60px_height() {
        for kind in [
            DebugChartKind::Fps,
            DebugChartKind::Tps,
            DebugChartKind::Ping,
            DebugChartKind::Bandwidth,
        ] {
            let r = DebugChartRenderer::new(kind, vec![16.0, 24.0, 48.0]);
            let mut dl = UiDrawList::new();
            let rect = r.render(0, 240, 360, &mut dl);
            assert_eq!(rect, UiRect::new(0, 300, 240, 60));
            assert!(dl.commands.len() >= 4);
        }
    }
}
