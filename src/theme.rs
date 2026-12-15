//! 设计令牌：RBoot「安静的装机向导」浅色主题，统一注入 gpuikit。
//!
//! 设计原则（详见 `docs/UI_DESIGN.md`）
//! - 一页一任务、一屏一个主按钮；说对象与后果，不讲原理。
//! - 浅色、克制、接近 Windows 安装向导：白卡 + 浅灰画布 + 单一强调蓝。
//! - 红色只给真正的不可逆或阻断；警告用琥珀，成功用绿色，不做满屏横幅。
//! - 间距 4px 栅格；正文 13px、辅助 12px；卡片 8px 圆角、控件 6px 圆角。

use std::sync::Arc;

use gpui::{App, Hsla, Rems, rgb};
use gpuikit::theme::{ControlMetrics, ControlScale, GlobalTheme, Theme, ThemeVariant};

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 语义调色板（浅色）。
///
/// 旧名保留为别名，便于逐步迁移；新代码应使用 CANVAS / SURFACE / BORDER_STRONG /
/// ON_ACCENT / DANGER_TINT 等语义名。
pub mod pal {
    // 表面
    pub const CANVAS: u32 = 0xF4F6F8;
    pub const SURFACE: u32 = 0xFFFFFF;
    pub const SURFACE_ALT: u32 = 0xF8FAFC;
    pub const HOVER: u32 = 0xEEF2F6;
    pub const SELECTED: u32 = 0xF1F4F8;
    pub const SELECTED_ACTIVE: u32 = 0xE8F2FC;

    pub const SIDEBAR: u32 = 0xFFFFFF;
    pub const PANEL: u32 = 0xFFFFFF;

    // 边框
    pub const BORDER: u32 = 0xD9DEE5;
    pub const BORDER_SOFT: u32 = 0xE8ECF1;
    pub const BORDER_STRONG: u32 = 0xC5CCD6;

    // 文字
    pub const FG: u32 = 0x1B1F24;
    pub const FG_BRIGHT: u32 = 0x1B1F24;
    pub const FG_MUTED: u32 = 0x5B6470;
    pub const FG_DISABLED: u32 = 0x7C8591;
    pub const ON_ACCENT: u32 = 0xFFFFFF;

    // 强调 / 交互
    pub const ACCENT: u32 = 0x0F6CBD;
    pub const ACCENT_HOVER: u32 = 0x0C5AA6;
    pub const ACCENT_TINT: u32 = 0xE8F2FC;
    pub const ACCENT_BORDER: u32 = 0xB9D7F2;
    pub const FOCUS: u32 = 0x0F6CBD;
    pub const LINK: u32 = 0x0F6CBD;

    // 状态
    pub const SUCCESS: u32 = 0x0F7B3E;
    pub const SUCCESS_TINT: u32 = 0xECF7F0;
    pub const SUCCESS_BORDER: u32 = 0xBDE4CD;
    pub const WARNING: u32 = 0x8A5A00;
    pub const WARN_TINT: u32 = 0xFFF7E8;
    pub const WARN_BORDER: u32 = 0xF1DDB8;
    pub const ERROR: u32 = 0xC42B1C;
    pub const DANGER: u32 = 0xC42B1C;
    pub const DANGER_HOVER: u32 = 0xA62417;
    pub const DANGER_TINT: u32 = 0xFDF1EF;
    pub const DANGER_BORDER: u32 = 0xF0B8B2;
    pub const INFO_TINT: u32 = 0xE8F2FC;
}

fn scale() -> ControlScale {
    let m = |h: f32, px: f32, gap: f32, r: f32, text: f32, line: f32, ink: f32| ControlMetrics {
        height: Rems(h / 16.0),
        padding_x: Rems(px / 16.0),
        gap: Rems(gap / 16.0),
        radius: Rems(r / 16.0),
        text_size: Rems(text / 16.0),
        line_height: Rems(line / 16.0),
        ink: Rems(ink / 16.0),
    };
    ControlScale {
        small: m(24.0, 8.0, 4.0, 4.0, 12.0, 16.0, 14.0),
        medium: m(32.0, 10.0, 6.0, 6.0, 13.0, 20.0, 16.0),
        large: m(36.0, 14.0, 8.0, 6.0, 13.0, 20.0, 16.0),
    }
}

pub fn light() -> Theme {
    let mut t = Theme::new(
        "RBoot Light",
        ThemeVariant::Light,
        c(pal::FG),
        c(pal::CANVAS),
        c(pal::SURFACE),
        c(pal::BORDER),
        c(pal::ACCENT),
    );
    t.fg_muted_color = Some(c(pal::FG_MUTED));
    t.fg_disabled_color = Some(c(pal::FG_DISABLED));
    t.surface_secondary_color = Some(c(pal::SURFACE_ALT));
    t.surface_tertiary_color = Some(c(pal::SELECTED));
    t.border_secondary_color = Some(c(pal::BORDER_STRONG));
    t.border_subtle_color = Some(c(pal::BORDER_SOFT));
    t.outline_color = Some(c(pal::FOCUS));
    t.accent_bg_color = Some(c(pal::ACCENT));
    t.accent_bg_hover_color = Some(c(pal::ACCENT_HOVER));
    t.info_color = Some(c(pal::ACCENT));
    t.success_color = Some(c(pal::SUCCESS));
    t.warning_color = Some(c(pal::WARNING));
    t.danger_color = Some(c(pal::DANGER));
    t.selection_color = Some(c(pal::ACCENT_TINT));

    // 次级按钮：浅灰填充，确保在白色卡片和浅灰画布上都清晰可见。
    t.button_bg_color = Some(c(0xEEF2F6));
    t.button_bg_hover_color = Some(c(0xE3E9F0));
    t.button_bg_active_color = Some(c(0xD8E1EB));
    t.button_border_color = Some(c(pal::BORDER));

    t.input_bg_color = Some(c(pal::SURFACE));
    t.input_border_color = Some(c(pal::BORDER));
    t.input_border_hover_color = Some(c(pal::BORDER_STRONG));
    t.input_border_focused_color = Some(c(pal::FOCUS));
    t.input_text_color = Some(c(pal::FG));
    t.input_placeholder_color = Some(c(pal::FG_DISABLED));
    t.input_selection_color = Some(c(pal::ACCENT_TINT));
    t.input_cursor_color = Some(c(pal::ACCENT));
    t.overlay_color = Some(Hsla { a: 0.35, ..c(0x0F172A) });

    t.badge_blue_color = Some(c(pal::ACCENT));
    t.badge_green_color = Some(c(pal::SUCCESS));
    t.badge_red_color = Some(c(pal::DANGER));
    t.badge_amber_color = Some(c(pal::WARNING));
    t.badge_gray_color = Some(c(pal::FG_MUTED));
    t.controls = scale();
    t
}

pub fn install(cx: &mut App) {
    cx.set_global(GlobalTheme(Arc::new(light())));
}
