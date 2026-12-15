//! 与业务无关的界面小部件：统一的间距、字号、颜色都在这里取值，避免界面各处各写各的。

use gpui::{
    Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Svg, div, px,
};
use gpuikit::layout::{h_stack, v_stack};

use crate::theme::{c, pal};

pub const UI_FONT: &str = "Microsoft YaHei UI";
pub const MONO_FONT: &str = "Consolas";

fn icon_sized(svg: Svg, size: f32, color: Hsla) -> Svg {
    svg.w(px(size)).h(px(size)).flex_none().text_color(color)
}

pub fn icon(svg: Svg, size: f32, color: u32) -> Svg {
    icon_sized(svg, size, c(color))
}

fn blend_white(hex: u32, t: f32) -> u32 {
    let r = ((hex >> 16) & 0xff) as f32;
    let g = ((hex >> 8) & 0xff) as f32;
    let b = (hex & 0xff) as f32;
    let mix = |v: f32| (v + (255.0 - v) * t).round().clamp(0.0, 255.0) as u32;
    (mix(r) << 16) | (mix(g) << 8) | mix(b)
}

/// 小节标题：11px 加粗，弱化色。
pub fn section_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::BOLD).text_color(c(pal::FG_MUTED)).child(text.into())
}

/// 表单字段标签。
pub fn field_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(text.into())
}

/// 页面标题区：22px 标题 + 一句说明；每页只出现一次。
pub fn page_header(title: &'static str, subtitle: &'static str) -> Div {
    v_stack()
        .gap(px(4.))
        .child(div().text_size(px(24.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(title))
        .child(div().text_size(px(13.)).text_color(c(pal::FG_MUTED)).child(subtitle))
}

/// 带编号的步骤标题（编号 22px 强调圆点 + 15px 标题 + 可选的一行说明）。
pub fn step_header(num: u32, title: &str, hint: Option<&str>) -> Div {
    let mut row = h_stack().items_center().gap_2().child(
        div()
            .w(px(22.))
            .h(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(11.))
            .bg(c(pal::ACCENT))
            .text_size(px(11.))
            .font_weight(FontWeight::BOLD)
            .text_color(c(pal::ON_ACCENT))
            .child(num.to_string()),
    );
    row = row.child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(title.to_string()));
    if let Some(h) = hint {
        row = row.child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(h.to_string()));
    }
    row
}

/// 小标签：浅色 tint 底 + 原色文字（忽略调用方传入的 fg，兼容旧调用）。
pub fn chip(text: impl Into<SharedString>, _fg: u32, bg: u32) -> Div {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(c(blend_white(bg, 0.86)))
        .border_1()
        .border_color(c(blend_white(bg, 0.68)))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(if bg == pal::FG_BRIGHT { pal::FG_MUTED } else { bg }))
        .child(text.into())
}

/// 决策栏中的主按钮。
pub fn hero_button(id: &'static str, label: &str, svg: Svg, enabled: bool) -> Stateful<Div> {
    hero_button_c(id, label, svg, enabled, false)
}

/// danger = true 使用危险红（仅用于系统盘/内置盘清空或最终重启确认）。
pub fn hero_button_c(id: &'static str, label: &str, svg: Svg, enabled: bool, danger: bool) -> Stateful<Div> {
    let base = if danger { pal::DANGER } else { pal::ACCENT };
    let hov = if danger { pal::DANGER_HOVER } else { pal::ACCENT_HOVER };
    let (bg, fg) = if enabled { (base, pal::ON_ACCENT) } else { (0xE5E8EC, 0x8A94A3) };
    let mut d = div()
        .id(id)
        .h(px(42.))
        .px(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded(px(6.))
        .bg(c(bg))
        .text_color(c(fg))
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(icon(svg, 16., fg))
        .child(label.to_string());
    if enabled {
        d = d.cursor_pointer().hover(move |s| s.bg(c(hov))).active(move |s| s.bg(c(hov)));
    }
    d
}

/// 按分区类型给占比条上色（EFI 紫 / MSR 灰 / 恢复 橙 / 数据 绿）。
pub fn kind_color(kind: &str) -> u32 {
    if kind.contains("EFI") {
        0x6B4FA8
    } else if kind.contains("保留") {
        0x7C8591
    } else if kind.contains("恢复") {
        0xB5651D
    } else {
        0x1F8A5B
    }
}

/// 分区占比条：按容量比例着色（EFI/MSR/系统/数据），与图例配合使用。
pub fn partition_bar(parts: &[(u64, u32)], total: u64) -> Div {
    partition_bar_h(parts, total, 26.)
}

/// 指定高度的分区占比条（侧边栏小条用 6px）。
pub fn partition_bar_h(parts: &[(u64, u32)], total: u64, height: f32) -> Div {
    let mut row = h_stack().w_full().h(px(height)).gap(px(2.)).rounded(px(3.)).overflow_hidden();
    let used: u64 = parts.iter().map(|p| p.0).sum();
    for (len, color) in parts {
        let w = (*len as f32 / total.max(1) as f32).max(0.015);
        row = row.child(div().h_full().w(gpui::relative(w)).min_w(px(6.)).bg(c(*color)));
    }
    if used < total {
        let w = ((total - used) as f32 / total.max(1) as f32).max(0.0);
        if w > 0.003 {
            row = row.child(div().h_full().w(gpui::relative(w)).bg(c(pal::BORDER_SOFT)));
        }
    }
    row
}
/// 滚动条状态：滚动句柄 + 拖动 / 悬停标记（可随视图克隆共享）。
#[derive(Clone)]
pub struct Scrollbar {
    pub handle: gpui::ScrollHandle,
    drag: std::rc::Rc<std::cell::Cell<Option<gpui::Pixels>>>,
    hover: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Scrollbar {
    pub fn new() -> Self {
        Scrollbar { handle: gpui::ScrollHandle::new(), drag: Default::default(), hover: Default::default() }
    }

    pub fn reset(&self) {
        self.handle.set_offset(gpui::point(px(0.), px(0.)));
    }

    /// 叠加在滚动区域右侧的滚动条：滑块位置/长度每帧按 ScrollHandle 绘制，
    /// 支持滚轮（由滚动区域自身处理）、拖动滑块、点击轨道跳转。内容不超出时不显示。
    pub fn element(&self) -> impl IntoElement {
        use gpui::{DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, canvas, fill, size};
        let handle = self.handle.clone();
        let drag = self.drag.clone();
        let hover = self.hover.clone();
        canvas(
            move |bounds, _, _| bounds,
            move |track, _, window, _cx| {
                let max = handle.max_offset().y;
                if max <= px(0.5) {
                    return;
                }
                let vp = handle.bounds().size.height;
                let th = track.size.height;
                let thumb_h = (th * (vp / (vp + max))).max(px(36.)).min(th);
                let travel = (th - thumb_h).max(px(1.));
                let off = (-handle.offset().y).clamp(px(0.), max);
                let top = travel * (off / max);
                let thumb = gpui::Bounds { origin: track.origin + gpui::point(px(0.), top), size: size(track.size.width, thumb_h) };
                let active = drag.get().is_some() || hover.get();
                let color = if active { c(0x8A94A3) } else { c(0xC5CCD6) };
                let inner = gpui::Bounds { origin: thumb.origin + gpui::point(px(3.), px(0.)), size: size(track.size.width - px(6.), thumb_h) };
                window.paint_quad(fill(inner, color).corner_radii(px(3.)));

                let h1 = handle.clone();
                let d1 = drag.clone();
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, _cx| {
                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left || !track.contains(&ev.position) {
                        return;
                    }
                    let grab = if thumb.contains(&ev.position) { ev.position.y - thumb.origin.y } else { thumb_h / 2.0 };
                    d1.set(Some(grab));
                    // 点击轨道：直接跳到该位置
                    let ratio = ((ev.position.y - track.origin.y - grab) / travel).clamp(0.0, 1.0);
                    h1.set_offset(gpui::point(h1.offset().x, -(max * ratio)));
                    window.refresh();
                });
                let h2 = handle.clone();
                let d2 = drag.clone();
                let hv = hover.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, _cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let now = thumb.contains(&ev.position);
                    if now != hv.get() {
                        hv.set(now);
                        window.refresh();
                    }
                    if let Some(grab) = d2.get() {
                        if !ev.dragging() {
                            d2.set(None);
                            return;
                        }
                        let ratio = ((ev.position.y - track.origin.y - grab) / travel).clamp(0.0, 1.0);
                        h2.set_offset(gpui::point(h2.offset().x, -(max * ratio)));
                        window.refresh();
                    }
                });
                let d3 = drag.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, _cx| {
                    if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left && d3.get().is_some() {
                        d3.set(None);
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .w(px(12.))
        .h_full()
    }
}

impl Default for Scrollbar {
    fn default() -> Self {
        Self::new()
    }
}
/// 程序 Logo（assets/logo_128.png，编译时内嵌），按给定边长显示。
pub fn logo_mark(size: f32) -> gpui::Img {
    use std::sync::{Arc, OnceLock};
    static LOGO: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    let image = LOGO
        .get_or_init(|| Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, include_bytes!("../assets/logo_128.png").to_vec())))
        .clone();
    gpui::img(image).w(px(size)).h(px(size)).flex_none()
}
