//! 各页面共用的界面片段：镜像来源步骤（本地 / 在线）、设备行、底部操作条与进度面板。

use gpui::{
    AnyElement, Context, Div, ExternalPaths, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use gpuikit::elements::button::button;
use gpuikit::elements::progress::progress;
use gpuikit::icons::Icons;
use gpuikit::layout::{h_stack, v_stack};

use super::{LangLoad, RBoot, SourceMode};
use crate::download::PRODUCTS;
use crate::pipeline;
use crate::theme::{c, pal};
use crate::usb::{UsbDisk, human_size};
use crate::widgets::*;

impl RBoot {
    pub(crate) fn panel() -> Div {
        v_stack().gap_3().p(px(16.)).bg(c(pal::SIDEBAR)).border_1().border_color(c(pal::BORDER_SOFT))
    }

    pub(crate) fn source_tab(&self, id: &'static str, label: &str, svg: gpui::Svg, mode: SourceMode, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.source_mode == mode;
        let fg = if active { pal::FG_BRIGHT } else { pal::FG_MUTED };
        let mut t = div()
            .id(id)
            .h(px(36.))
            .px(px(16.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .border_t_2()
            .border_color(if active { c(pal::ACCENT) } else { gpui::transparent_black() })
            .bg(if active { c(pal::SIDEBAR) } else { c(pal::EDITOR) })
            .text_color(c(fg))
            .child(icon(svg, 14., fg))
            .child(label.to_string());
        if !active {
            t = t.hover(|s| s.text_color(c(pal::FG_BRIGHT)).bg(c(pal::HOVER)));
        }
        t.on_click(cx.listener(move |this, _, _, cx| this.set_source(mode, cx)))
    }

    pub(crate) fn render_iso_dropzone(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match &self.iso_path {
            Some(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                h_stack()
                    .items_center()
                    .gap(px(14.))
                    .child(icon(Icons::disc(), 30., pal::ACCENT))
                    .child(
                        v_stack()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(name))
                            .child(div().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(p.display().to_string())),
                    )
                    .children(self.iso_size.map(|s| chip(human_size(s), pal::FG_BRIGHT, 0x4d4d4d)))
                    .child(div().text_color(c(pal::LINK)).child("更换…"))
                    .into_any_element()
            }
            None => v_stack()
                .items_center()
                .gap(px(4.))
                .py(px(2.))
                .child(icon(Icons::upload(), 22., pal::FG_MUTED))
                .child(div().text_size(px(14.)).text_color(c(pal::FG)).child("将 Windows ISO 拖入此处，或点击选择文件"))
                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("支持官方原版 Windows 10 / 11 镜像"))
                .into_any_element(),
        };
        div()
            .id("iso-drop")
            .p(px(14.))
            .cursor_pointer()
            .rounded(px(3.))
            .border_1()
            .border_dashed()
            .border_color(c(0x5a5a5a))
            .bg(c(pal::EDITOR))
            .hover(|s| s.border_color(c(pal::ACCENT)))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(c(pal::ACCENT)).bg(c(pal::SELECTED_ACTIVE)))
            .child(body)
            .on_click(cx.listener(|this, _, _, cx| this.browse_iso(cx)))
    }

    pub(crate) fn render_online(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang_el: AnyElement = match &self.lang_state {
            LangLoad::Idle | LangLoad::Loading => div()
                .h(px(28.))
                .flex()
                .items_center()
                .gap_2()
                .text_color(c(pal::FG_MUTED))
                .child(icon(Icons::update(), 14., pal::FG_MUTED))
                .child("正在向微软服务器获取可用语言…")
                .into_any_element(),
            LangLoad::Failed(e) => v_stack()
                .gap_2()
                .child(
                    h_stack()
                        .items_start()
                        .gap_2()
                        .child(icon(Icons::exclamation_triangle(), 14., pal::WARNING))
                        .child(div().flex_1().text_size(px(12.)).text_color(c(pal::WARNING)).child(e.clone())),
                )
                .child(div().child(button("retry-lang", "重试").on_click(cx.listener(|this, _, _, cx| this.load_languages(cx)))))
                .into_any_element(),
            LangLoad::Ready(_) => match &self.lang_select {
                Some(s) => s.clone().into_any_element(),
                None => div().into_any_element(),
            },
        };
        v_stack()
            .gap_3()
            .child(
                h_stack()
                    .gap_4()
                    .child(v_stack().flex_1().gap(px(6.)).child(field_label("系统版本 / 架构")).child(self.product_select.clone()))
                    .child(v_stack().flex_1().gap(px(6.)).child(field_label("语言")).child(lang_el)),
            )
            .child(
                v_stack().gap(px(6.)).child(field_label("下载保存位置")).child(
                    h_stack()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .h(px(28.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .bg(c(pal::INPUT))
                                .rounded(px(2.))
                                .child(self.download_dir.display().to_string()),
                        )
                        .child(button("browse-dir", "更改…").on_click(cx.listener(|this, _, _, cx| this.browse_download_dir(cx)))),
                ),
            )
            .child(
                h_stack()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(Icons::check_circled(), 14., pal::SUCCESS))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(pal::FG_MUTED))
                            .child("镜像直接来自微软官方服务器 software.download.prss.microsoft.com，下载过程支持断点续传并计算 SHA-256。"),
                    ),
            )
    }

}

impl RBoot {
    /// 步骤“选择系统镜像”：本地 / 在线两个标签 + SHA-256 校验。启动盘与一键重装两页共用。
    pub(crate) fn render_image_step(&self, num: u32, cx: &mut Context<Self>) -> Div {
        v_stack().gap(px(10.)).child(step_header(num, "选择系统镜像", None)).child(self.render_image_body(cx))
    }

    /// 镜像来源主体（标签 + 面板 + SHA-256），不含步骤标题。
    pub(crate) fn render_image_body(&self, cx: &mut Context<Self>) -> Div {
        let source_panel = match self.source_mode {
            SourceMode::Local => self.render_iso_dropzone(cx).into_any_element(),
            SourceMode::Online => self.render_online(cx).into_any_element(),
        };
        let body = Self::panel().child(source_panel).child(
            v_stack()
                .gap(px(6.))
                .child(field_label("SHA-256 校验（可选，填写官网哈希，制作前自动比对）"))
                .child(gpuikit::elements::text_field::text_field(&self.sha_input, cx).placeholder("64 位十六进制").full_width(true)),
        );
        v_stack()
                .child(
                    h_stack()
                        .w_full()
                        .bg(c(pal::EDITOR))
                        .border_b_1()
                        .border_color(c(pal::BORDER_SOFT))
                        .child(self.source_tab("tab-local", "本地 ISO", Icons::file(), SourceMode::Local, cx))
                        .child(self.source_tab("tab-online", "在线下载（微软官方）", Icons::download(), SourceMode::Online, cx)),
                )
                .child(body)
    }

    /// 镜像是否已就绪；返回缺少的内容。
    pub(crate) fn image_missing(&self) -> Option<&'static str> {
        match self.source_mode {
            SourceMode::Local if self.iso_path.is_none() => Some("请先选择 ISO 镜像"),
            SourceMode::Online if !matches!(self.lang_state, LangLoad::Ready(_)) => Some("正在等待微软返回可用语言"),
            _ => None,
        }
    }

    pub(crate) fn build_source(&self) -> Result<pipeline::Source, String> {
        match self.source_mode {
            SourceMode::Local => {
                let p = self.iso_path.clone().ok_or("请先选择 ISO 镜像")?;
                if !p.is_file() {
                    return Err(format!("找不到 ISO 文件：{}", p.display()));
                }
                Ok(pipeline::Source::Local(p))
            }
            SourceMode::Online => {
                let LangLoad::Ready(list) = &self.lang_state else {
                    return Err("语言列表尚未加载完成，请稍候或点击“重试”".into());
                };
                let lang = list.langs.get(self.lang_index).ok_or("请选择语言")?;
                Ok(pipeline::Source::Online {
                    session: list.session.clone(),
                    sku: lang.sku.clone(),
                    arch: PRODUCTS[self.product_index].arch,
                    dir: self.download_dir.clone(),
                })
            }
        }
    }

    pub(crate) fn expected_sha(&self, cx: &gpui::App) -> Result<Option<String>, String> {
        let expected = pipeline::normalize_sha(self.sha_input.read(cx).content());
        if let Some(h) = &expected
            && (h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err("SHA-256 应为 64 位十六进制字符".into());
        }
        Ok(expected)
    }

    /// 镜像摘要（用于底部“即将写入 X → Y”）。
    pub(crate) fn image_summary(&self) -> String {
        match self.source_mode {
            SourceMode::Local => self.iso_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            SourceMode::Online => format!("{}（在线下载）", PRODUCTS[self.product_index].name),
        }
    }

    /// 侧边栏通用外框：标题 + 右侧工具按钮 + 列表区 + 底部说明。
    pub(crate) fn sidebar_frame(&self, title: &str, tool: AnyElement, list: AnyElement, footer: AnyElement) -> Div {
        v_stack()
            .w(px(272.))
            .h_full()
            .flex_none()
            .bg(c(pal::SIDEBAR))
            .border_r_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(h_stack().items_center().justify_between().px(px(16.)).h(px(35.)).child(section_label(title.to_string())).child(tool))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("device-list")
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll.handle)
                            .child(list),
                    )
                    .child(self.list_scroll.element()),
            )
            .child(footer)
    }

    pub(crate) fn empty_devices(&self, title: &str, hint: &str) -> Div {
        v_stack()
            .items_center()
            .gap_2()
            .px_4()
            .py(px(28.))
            .child(icon(Icons::info_circled(), 22., pal::FG_DISABLED))
            .child(div().text_color(c(pal::FG_MUTED)).child(title.to_string()))
            .child(div().text_size(px(12.)).text_color(c(pal::FG_DISABLED)).text_center().child(hint.to_string()))
    }

    /// 设备行：图标 + 型号 + 容量 / 总线标签 + 盘符。
    pub(crate) fn device_row(
        &self,
        id: &'static str,
        d: &UsbDisk,
        selected: bool,
        show_bus: bool,
        badge: Option<(&str, u32)>,
        mini: Option<AnyElement>,
        on_select: impl Fn(&mut RBoot, &mut Context<RBoot>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let no = d.number;
        let name = format!("{} {}", d.vendor, d.product).trim().to_string();
        let name = if name.is_empty() { "存储设备".to_string() } else { name };
        let letters = if d.letters.is_empty() {
            "无盘符".to_string()
        } else {
            d.letters.iter().map(|l| format!("{l}:")).collect::<Vec<_>>().join(" ")
        };
        let mut tags = h_stack().items_center().gap(px(6.)).child(chip(human_size(d.size), pal::FG_BRIGHT, 0x4d4d4d));
        if show_bus {
            tags = tags.child(chip(crate::diskinfo::bus_name(d.bus), pal::FG_BRIGHT, if d.bus == 7 { 0x2d7d46 } else { 0x6a4c93 }));
        }
        if let Some((text, color)) = badge {
            tags = tags.child(chip(text.to_string(), pal::FG_BRIGHT, color));
        }
        let mut row = div()
            .id((id, no as usize))
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(62.))
            .py(px(8.))
            .pl(px(10.))
            .pr(px(12.))
            .rounded(px(3.))
            .cursor_pointer()
            .border_l_2()
            .border_color(if selected { c(pal::ACCENT) } else { gpui::transparent_black() })
            .bg(if selected { c(pal::SELECTED_ACTIVE) } else { c(pal::SIDEBAR) })
            .child(div().w(px(32.)).flex_none().flex().justify_center().child(usb_glyph(if selected { pal::FG_BRIGHT } else { pal::FG_MUTED })))
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .truncate()
                            .text_color(c(if selected { pal::FG_BRIGHT } else { pal::FG }))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(tags.child(div().text_size(px(12.)).truncate().text_color(c(pal::FG_MUTED)).child(format!("{letters} · 磁盘 {no}"))))
                    .children(mini),
            );
        if !selected {
            row = row.hover(|s| s.bg(c(pal::HOVER)));
        }
        row.on_click(cx.listener(move |this, _, _, cx| {
            if !this.busy() {
                on_select(this, cx);
            }
        }))
    }

    pub(crate) fn banner(&self, svg: gpui::Svg, color: u32, title: &str, text: &str) -> AnyElement {
        h_stack()
            .items_start()
            .gap(px(10.))
            .child(div().pt(px(1.)).child(icon(svg, 16., color)))
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(color)).child(title.to_string()))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG)).max_h(px(36.)).overflow_hidden().child(text.to_string())),
            )
            .into_any_element()
    }

    /// 底部操作条：左摘要 / 结果，右大按钮。
    pub(crate) fn action_bar(&self, left: AnyElement, hero: Stateful<Div>) -> AnyElement {
        h_stack()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_6()
            .px(px(24.))
            .h(px(76.))
            .bg(c(pal::SIDEBAR))
            .border_t_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(div().flex_1().min_w_0().child(left))
            .child(hero)
            .into_any_element()
    }

    /// 任务进行中的进度面板（三个页面共用）。
    pub(crate) fn render_progress_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let job = self.job.as_ref()?;
        let s = job.snapshot();
        let logs: Vec<String> = s.logs.iter().rev().take(4).rev().cloned().collect();
        Some(
            v_stack()
                .flex_none()
                .gap(px(8.))
                .px(px(24.))
                .py(px(14.))
                .bg(c(pal::PANEL))
                .border_t_1()
                .border_color(c(pal::BORDER))
                .child(
                    h_stack()
                        .items_center()
                        .justify_between()
                        .child(
                            h_stack()
                                .items_center()
                                .gap_2()
                                .child(icon(Icons::update(), 14., pal::ACCENT))
                                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(SharedString::from(s.stage.clone()))),
                        )
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(format!("{:.0}%", s.fraction * 100.0))),
                )
                .child(progress(s.fraction).height(px(6.)))
                .child(
                    h_stack()
                        .items_start()
                        .justify_between()
                        .gap_4()
                        .child(
                            v_stack()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).truncate().child(SharedString::from(s.detail.clone())))
                                .children(logs.into_iter().map(|l| {
                                    div().font_family(MONO_FONT).text_size(px(11.)).text_color(c(pal::FG_DISABLED)).truncate().child(SharedString::from(l))
                                })),
                        )
                        .child(button("cancel", "取消").on_click(cx.listener(|this, _, _, cx| {
                            if let Some(j) = &this.job {
                                j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                j.log("正在取消…");
                            }
                            cx.notify();
                        }))),
                )
                .into_any_element(),
        )
    }
}
impl RBoot {
    /// 分区概览：占比条 + 明细表（盘符 / 卷标 / 文件系统 / 容量 / 类型）。
    pub(crate) fn partition_overview(
        &self,
        disk_size: u64,
        layout: &crate::diskinfo::DiskLayout,
        highlight: Option<char>,
    ) -> Div {
        let color_of = |p: &crate::diskinfo::PartEntry| -> u32 {
            if p.letter.is_some() && p.letter == highlight {
                pal::ACCENT
            } else if p.kind.contains("EFI") {
                0x8c6bc8
            } else if p.kind.contains("保留") {
                0x5a5a5a
            } else if p.kind.contains("恢复") {
                0xcc6633
            } else {
                0x2d7d46
            }
        };
        let bars: Vec<(u64, u32)> = layout.parts.iter().map(|p| (p.length, color_of(p))).collect();
        let mut table = v_stack().gap(px(1.));
        for p in &layout.parts {
            let name = match (p.letter, p.label.is_empty()) {
                (Some(l), false) => format!("{l}:  {}", p.label),
                (Some(l), true) => format!("{l}:"),
                (None, _) => "—".to_string(),
            };
            table = table.child(
                h_stack()
                    .items_center()
                    .gap_3()
                    .h(px(24.))
                    .child(div().w(px(10.)).h(px(10.)).flex_none().rounded(px(2.)).bg(c(color_of(p))))
                    .child(div().w(px(150.)).flex_none().truncate().text_color(c(pal::FG)).child(name))
                    .child(div().w(px(70.)).flex_none().text_color(c(pal::FG_MUTED)).child(if p.fs.is_empty() { "—".to_string() } else { p.fs.clone() }))
                    .child(div().w(px(80.)).flex_none().text_color(c(pal::FG)).child(human_size(p.length)))
                    .child(div().flex_1().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(p.kind.clone())),
            );
        }
        if layout.parts.is_empty() {
            table = table.child(div().text_color(c(pal::FG_MUTED)).child("没有分区（未初始化或未分配）"));
        }
        v_stack().gap(px(10.)).child(partition_bar(&bars, disk_size)).child(table)
    }
}