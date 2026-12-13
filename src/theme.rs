//! 设计令牌：基于 VS Code「Dark+」的配色，统一注入 gpuikit 主题。
//!
//! 设计原则
//! - **工具感而非营销感**：深灰分层（标题栏 → 侧边栏 → 编辑区 → 状态栏）靠明度区分层级，几乎不用阴影与渐变。
//! - **一种强调色**：只有 VS Code 蓝 `#007acc` 表示“可操作 / 已选中 / 进行中”；红色仅用于破坏性操作与错误。
//! - **状态栏即全局状态**：底部蓝色状态栏沿用 VS Code 的习惯，承载权限、运行状态与版本。
//! - **信息密度**：13px 正文、12px 辅助、11px 分区标题；控件高度 28px。

use std::sync::Arc;

use gpui::{App, Hsla, Rems, rgb};
use gpuikit::theme::{ControlMetrics, ControlScale, GlobalTheme, Theme, ThemeVariant};

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 调色板（VS Code Dark+ 原值）。
pub mod pal {
    pub const TITLEBAR: u32 = 0x3c3c3c;
    pub const TITLEBAR_FG: u32 = 0xcccccc;
    pub const ACTIVITY: u32 = 0x333333;
    pub const SIDEBAR: u32 = 0x252526;
    pub const EDITOR: u32 = 0x1e1e1e;
    pub const PANEL: u32 = 0x1e1e1e;
    pub const BORDER: u32 = 0x3c3c3c;
    pub const BORDER_SOFT: u32 = 0x2b2b2b;
    pub const WIDGET: u32 = 0x252526;
    pub const INPUT: u32 = 0x3c3c3c;

    pub const FG: u32 = 0xcccccc;
    pub const FG_BRIGHT: u32 = 0xffffff;
    pub const FG_MUTED: u32 = 0x9d9d9d;
    pub const FG_DISABLED: u32 = 0x6b6b6b;

    pub const ACCENT: u32 = 0x007acc;
    pub const BUTTON: u32 = 0x0e639c;
    pub const BUTTON_HOVER: u32 = 0x1177bb;
    pub const FOCUS: u32 = 0x007fd4;
    pub const LINK: u32 = 0x3794ff;

    pub const HOVER: u32 = 0x2a2d2e;
    pub const SELECTED: u32 = 0x37373d;
    pub const SELECTED_ACTIVE: u32 = 0x094771;

    pub const SUCCESS: u32 = 0x89d185;
    pub const WARNING: u32 = 0xcca700;
    pub const ERROR: u32 = 0xf14c4c;
    pub const ERROR_BG: u32 = 0xc72e0f;
    pub const INFO: u32 = 0x3794ff;

    pub const STATUSBAR: u32 = 0x007acc;
    pub const STATUSBAR_FG: u32 = 0xffffff;
    pub const STATUSBAR_WARN: u32 = 0xcc6633;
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
        small: m(22.0, 8.0, 4.0, 2.0, 12.0, 16.0, 14.0),
        medium: m(28.0, 10.0, 6.0, 2.0, 13.0, 18.0, 16.0),
        large: m(32.0, 14.0, 8.0, 2.0, 13.0, 18.0, 16.0),
    }
}

pub fn vscode_dark() -> Theme {
    let mut t = Theme::new("VS Code Dark+", ThemeVariant::Dark, c(pal::FG), c(pal::EDITOR), c(pal::WIDGET), c(pal::BORDER), c(pal::ACCENT));
    t.fg_muted_color = Some(c(pal::FG_MUTED));
    t.fg_disabled_color = Some(c(pal::FG_DISABLED));
    t.surface_secondary_color = Some(c(pal::HOVER));
    t.surface_tertiary_color = Some(c(pal::SELECTED));
    t.border_secondary_color = Some(c(0x454545));
    t.border_subtle_color = Some(c(pal::BORDER_SOFT));
    t.outline_color = Some(c(pal::FOCUS));
    t.accent_bg_color = Some(c(pal::BUTTON));
    t.accent_bg_hover_color = Some(c(pal::BUTTON_HOVER));
    t.info_color = Some(c(pal::INFO));
    t.success_color = Some(c(pal::SUCCESS));
    t.warning_color = Some(c(pal::WARNING));
    t.danger_color = Some(c(pal::ERROR));
    t.selection_color = Some(c(0x264f78));

    t.button_bg_color = Some(c(0x3a3d41));
    t.button_bg_hover_color = Some(c(0x45494e));
    t.button_bg_active_color = Some(c(0x4f545a));
    t.button_border_color = Some(c(0x3a3d41));

    t.input_bg_color = Some(c(pal::INPUT));
    t.input_border_color = Some(c(pal::INPUT));
    t.input_border_hover_color = Some(c(0x5a5a5a));
    t.input_border_focused_color = Some(c(pal::FOCUS));
    t.input_text_color = Some(c(pal::FG));
    t.input_placeholder_color = Some(c(0x808080));
    t.input_selection_color = Some(c(0x264f78));
    t.input_cursor_color = Some(c(0xaeafad));
    t.overlay_color = Some(Hsla { a: 0.55, ..c(0x000000) });

    t.badge_blue_color = Some(c(pal::ACCENT));
    t.badge_green_color = Some(c(0x2d7d46));
    t.badge_red_color = Some(c(pal::ERROR_BG));
    t.badge_amber_color = Some(c(0x9a6700));
    t.badge_gray_color = Some(c(0x4d4d4d));
    t.controls = scale();
    t
}

pub fn install(cx: &mut App) {
    cx.set_global(GlobalTheme(Arc::new(vscode_dark())));
}
