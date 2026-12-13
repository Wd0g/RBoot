//! 与业务无关的界面小部件：统一的间距、字号、颜色都在这里取值，避免界面各处各写各的。

use gpui::{
    Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Svg, WindowControlArea, div, px,
};
use gpuikit::icons::Icons;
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

/// 小节标题：11px 加粗，弱化色（对应 VS Code 资源管理器的分区标题）。
pub fn section_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::BOLD).text_color(c(pal::FG_MUTED)).child(text.into())
}

/// 表单字段标签。
pub fn field_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(text.into())
}

/// 带编号的步骤标题。
pub fn step_header(num: u32, title: &str, hint: Option<&str>) -> Div {
    let mut row = h_stack().items_center().gap_2().child(
        div()
            .w(px(20.))
            .h(px(20.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .bg(c(pal::ACCENT))
            .text_size(px(11.))
            .font_weight(FontWeight::BOLD)
            .text_color(c(pal::FG_BRIGHT))
            .child(num.to_string()),
    );
    row = row.child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(title.to_string()));
    if let Some(h) = hint {
        row = row.child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(h.to_string()));
    }
    row
}

/// 小标签（胶囊）。
pub fn chip(text: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(3.))
        .bg(c(bg))
        .text_size(px(11.))
        .text_color(c(fg))
        .child(text.into())
}

/// 用纯色块拼出的 U 盘图标（接口在上，机身在下）。
pub fn usb_glyph(color: u32) -> Div {
    v_stack()
        .items_center()
        .flex_none()
        .child(
            h_stack()
                .gap(px(2.))
                .child(div().w(px(2.)).h(px(4.)).bg(c(color)))
                .child(div().w(px(2.)).h(px(4.)).bg(c(color))),
        )
        .child(div().w(px(12.)).h(px(3.)).bg(c(color)))
        .child(div().w(px(14.)).h(px(15.)).rounded_b(px(3.)).border_2().border_color(c(color)))
}

/// 通栏标题栏：自绘并保留原生拖动 / 最小化 / 最大化 / 关闭命中区域。
pub fn title_bar(title: &str) -> impl IntoElement {
    let win_btn = |area: WindowControlArea, svg: Svg, hover: u32, hover_fg: u32| {
        div()
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .window_control_area(area)
            .hover(move |s| s.bg(c(hover)).text_color(c(hover_fg)))
            .child(icon(svg, 12., pal::TITLEBAR_FG))
    };
    h_stack()
        .h(px(34.))
        .w_full()
        .flex_none()
        .bg(c(pal::TITLEBAR))
        .text_color(c(pal::TITLEBAR_FG))
        .child(
            h_stack()
                .flex_1()
                .h_full()
                .items_center()
                .gap_2()
                .px_3()
                .window_control_area(WindowControlArea::Drag)
                .child(logo_mark(18.))
                .child(div().text_size(px(12.)).child(title.to_string())),
        )
        .child(win_btn(WindowControlArea::Min, Icons::minus(), 0x505050, pal::FG_BRIGHT))
        .child(win_btn(WindowControlArea::Max, Icons::square(), 0x505050, pal::FG_BRIGHT))
        .child(win_btn(WindowControlArea::Close, Icons::cross_2(), 0xe81123, pal::FG_BRIGHT))
}

/// 底部状态栏中的一项。
pub fn status_item(svg: Option<Svg>, text: impl Into<SharedString>) -> Div {
    let mut d = h_stack().items_center().gap(px(5.)).px(px(8.)).h_full();
    if let Some(s) = svg {
        d = d.child(icon(s, 12., pal::STATUSBAR_FG));
    }
    d.child(div().text_size(px(12.)).text_color(c(pal::STATUSBAR_FG)).child(text.into()))
}

/// Dabaicai 式的“一键制作”大按钮，配色取 VS Code 主按钮。
pub fn hero_button(id: &'static str, label: &str, svg: Svg, enabled: bool) -> Stateful<Div> {
    hero_button_c(id, label, svg, enabled, false)
}

/// danger = true 使用 VS Code 的危险红（用于清盘/格式化/重装等不可逆操作）。
pub fn hero_button_c(id: &'static str, label: &str, svg: Svg, enabled: bool, danger: bool) -> Stateful<Div> {
    let base = if danger { pal::ERROR_BG } else { pal::BUTTON };
    let hov = if danger { 0xe0401f } else { pal::BUTTON_HOVER };
    let (bg, fg) = if enabled { (base, pal::FG_BRIGHT) } else { (0x3a3d41, pal::FG_DISABLED) };
    let mut d = div()
        .id(id)
        .h(px(42.))
        .px(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded(px(3.))
        .bg(c(bg))
        .text_color(c(fg))
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(icon(svg, 16., fg))
        .child(label.to_string());
    if enabled {
        d = d.cursor_pointer().hover(move |s| s.bg(c(hov))).active(move |s| s.bg(c(base)));
    }
    d
}

/// 图标按钮（用于刷新等工具栏操作）。
pub fn icon_button(id: &'static str, svg: Svg) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(24.))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|s| s.bg(c(0x3a3d41)))
        .child(icon(svg, 14., pal::FG))
}

/// 按分区类型给占比条上色（EFI 紫 / MSR 灰 / 恢复 橙 / 数据 绿）。
pub fn kind_color(kind: &str) -> u32 {
    if kind.contains("EFI") {
        0x8c6bc8
    } else if kind.contains("保留") {
        0x5a5a5a
    } else if kind.contains("恢复") {
        0xcc6633
    } else {
        0x2d7d46
    }
}

/// 活动栏条目（VS Code 最左侧竖条）：图标 + 小号文字，选中时左侧有强调色竖线。
pub fn activity_item(id: &'static str, svg: Svg, label: &str, active: bool) -> Stateful<Div> {
    let fg = if active { pal::FG_BRIGHT } else { pal::FG_MUTED };
    let mut d = div()
        .id(id)
        .w_full()
        .h(px(62.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .cursor_pointer()
        .border_l_2()
        .border_color(if active { c(pal::FG_BRIGHT) } else { gpui::transparent_black() })
        .child(icon(svg, 22., fg))
        .child(div().text_size(px(11.)).text_color(c(fg)).child(label.to_string()));
    if !active {
        d = d.hover(|s| s.bg(c(0x3a3a3a)));
    }
    d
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
            row = row.child(div().h_full().w(gpui::relative(w)).bg(c(0x333333)));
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
                let color = if active { c(0x797979) } else { c(0x4e4e4e) };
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