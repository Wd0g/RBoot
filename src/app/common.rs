//! 各页面共用的界面片段：镜像来源步骤（本地 / 在线）、设备行、底部操作条与进度面板。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use gpuikit::elements::button::button;
use gpuikit::elements::progress::progress;
use gpuikit::icons::Icons;
use gpuikit::layout::{h_stack, v_stack};

use super::{JobKind, RBoot};
use crate::pipeline;
use crate::theme::{c, pal};
use crate::usb::{UsbDisk, human_size};
use crate::widgets::*;

/// 当前用户 Downloads 下的一个 ISO 条目（按修改时间倒序展示）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IsoEntry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: SystemTime,
}

/// 扫描目录中的 `.iso` 文件（大小写不敏感，忽略目录/隐藏非 ISO 文件），按修改时间倒序。
pub(crate) fn scan_iso_dir(dir: &Path) -> Vec<IsoEntry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(md) = ent.metadata() else { continue };
        if !md.is_file() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.to_ascii_lowercase().ends_with(".iso") {
            continue;
        }
        out.push(IsoEntry { path, name, size: md.len(), modified: md.modified().unwrap_or(SystemTime::UNIX_EPOCH) });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
    out
}

impl RBoot {
    /// 重新扫描当前用户 Downloads 中的 ISO（启动盘 / 一键重装的本地镜像默认列表）。
    pub(crate) fn refresh_local_isos(&mut self, cx: &mut Context<Self>) {
        self.local_isos = scan_iso_dir(&super::default_download_dir());
        cx.notify();
    }

    /// 任务错误是否来自用户取消（用于把“失败”显示为“已取消”，避免误导）。
    pub(super) fn is_cancel_error(e: &str) -> bool {
        e.contains("取消")
    }

    pub(crate) fn panel() -> Div {
        v_stack()
            .gap_3()
            .p(px(18.))
            .rounded(px(8.))
            .bg(c(pal::SURFACE))
            .border_1()
            .border_color(c(pal::BORDER_SOFT))
    }

    /// 统一的磁盘身份描述：磁盘号 · 型号 · 容量 · 盘符（确认框、摘要、Ready 共用）。
    pub(crate) fn disk_identity(d: &UsbDisk) -> String {
        let name = format!("{} {}", d.vendor, d.product).trim().to_string();
        let name = if name.is_empty() { "存储设备".to_string() } else { name };
        let letters = if d.letters.is_empty() {
            String::new()
        } else {
            format!(" · {}", d.letters.iter().map(|l| format!("{l}:")).collect::<Vec<_>>().join(" "))
        };
        format!("磁盘 {} · {} · {}{}", d.number, name, human_size(d.size), letters)
    }

}

impl RBoot {
    /// 单选一行 ISO（设备/镜像列表共用样式）。
    fn iso_choice_row(
        &self,
        id: (&'static str, usize),
        name: String,
        meta: Option<String>,
        size: Option<u64>,
        badge: Option<&'static str>,
        selected: bool,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let radio = div()
            .w(px(16.))
            .h(px(16.))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(c(if selected { pal::ACCENT } else { pal::BORDER_STRONG }))
            .flex()
            .items_center()
            .justify_center()
            .children(selected.then(|| div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(c(pal::ACCENT))));
        let mut row = h_stack()
            .id(id)
            .w_full()
            .items_center()
            .gap(px(10.))
            .min_h(px(52.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .border_1()
            .border_color(if selected { c(pal::ACCENT) } else { c(pal::BORDER_SOFT) })
            .bg(if selected { c(pal::SELECTED_ACTIVE) } else { c(pal::SURFACE) })
            .child(radio)
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                    .text_color(c(pal::FG))
                                    .child(name),
                            )
                            .children(badge.map(|b| chip(b, pal::FG_MUTED, 0x5B6470))),
                    )
                    .children(meta.map(|m| div().truncate().text_size(px(11.)).text_color(c(pal::FG_MUTED)).child(m))),
            )
            .children(size.map(|s| chip(human_size(s), pal::FG_MUTED, 0x5B6470)));
        if !selected {
            row = row.hover(|s| s.bg(c(pal::HOVER)).border_color(c(pal::BORDER_STRONG)));
        }
        row.on_click(cx.listener(move |this, _, _, cx| this.set_iso_path(path.clone(), cx)))
    }

    /// 本地 ISO 选择器：Downloads 列表 + 当前外部 ISO 单行 + 浏览其他目录 / 去下载。
    pub(crate) fn render_local_iso_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let dir = super::default_download_dir();
        let selected_path = self.iso_path.as_deref();
        let selected_in_list = selected_path.is_some_and(|p| self.local_isos.iter().any(|e| e.path == p));

        let mut list = v_stack().gap(px(4.)).w_full();
        if let Some(p) = selected_path.filter(|_| !selected_in_list) {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string());
            let size = self.iso_size.or_else(|| std::fs::metadata(p).ok().map(|m| m.len()));
            let meta = if p.parent().is_some_and(|par| par == dir) { None } else { Some(p.display().to_string()) };
            list = list.child(self.iso_choice_row(("iso-external", 0), name, meta, size, Some("其他位置"), true, p.to_path_buf(), cx));
        }
        for (i, e) in self.local_isos.iter().enumerate() {
            let is_selected = selected_path == Some(e.path.as_path());
            list = list.child(self.iso_choice_row(("iso-row", i), e.name.clone(), None, Some(e.size), None, is_selected, e.path.clone(), cx));
        }
        if !selected_in_list && selected_path.is_none() && self.local_isos.is_empty() {
            list = list.child(
                h_stack()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(16.))
                    .child(icon(Icons::info_circled(), 16., pal::FG_DISABLED))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("还没有 ISO 镜像。用下面的按钮从其他目录选择，或去下载一个。")),
            );
        }

        let header = h_stack()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(field_label("下载目录中的 ISO"))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(c(pal::FG_MUTED))
                            .child(format!("{} · {} 个", dir.display(), self.local_isos.len())),
                    ),
            )
            .child(
                h_stack()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        button("iso-open-dir", "打开目录")
                            .on_click(cx.listener(|_this, _, _, _| crate::logging::open_path(&super::default_download_dir()))),
                    )
                    .child(button("iso-refresh", "刷新").on_click(cx.listener(|this, _, _, cx| this.refresh_local_isos(cx)))),
            );

        let actions = h_stack()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(c(pal::FG_MUTED))
                    .child("也可以把 ISO 拖入窗口"),
            )
            .child(
                h_stack()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(button("iso-browse", "从其他目录选择 ISO…").on_click(cx.listener(|this, _, _, cx| this.browse_iso(cx))))
                    .child(
                        button("iso-download", "去下载 ISO")
                            .on_click(cx.listener(|this, _, _, cx| this.set_page(super::Page::Download, cx))),
                    ),
            );

        v_stack()
            .gap(px(8.))
            .child(header)
            .child(
                div()
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(pal::BORDER_SOFT))
                    .bg(c(pal::SURFACE_ALT))
                    .p(px(6.))
                    .child(list),
            )
            .child(actions)
            .into_any_element()
    }

    /// 步骤“选择系统镜像”：默认列出 Downloads 中的 ISO，并支持浏览其他目录。启动盘与一键重装两页共用。
    pub(crate) fn render_image_step(&self, num: u32, cx: &mut Context<Self>) -> Div {
        v_stack().gap(px(10.)).child(step_header(num, "Windows 镜像", None)).child(self.render_image_body(cx))
    }

    /// 镜像来源主体（本地 ISO 选择 + 可折叠的 SHA-256），不含步骤标题。
    pub(crate) fn render_image_body(&self, cx: &mut Context<Self>) -> Div {
        let mut body = v_stack().gap(px(8.)).child(self.render_local_iso_picker(cx));
        let toggle = div()
            .id("toggle-sha")
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(c(pal::LINK))
            .hover(|s| s.text_color(c(pal::ACCENT_HOVER)))
            .child(if self.show_sha { "收起 SHA-256 校验" } else { "SHA-256 校验（可选）" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_sha = !this.show_sha;
                cx.notify();
            }));
        body = body.child(h_stack().items_center().gap(px(4.)).child(icon(if self.show_sha { Icons::chevron_down() } else { Icons::chevron_right() }, 12., pal::FG_MUTED)).child(toggle));
        if self.show_sha {
            body = body.child(
                v_stack()
                    .gap(px(4.))
                    .child(field_label("填写官网 SHA-256，制作前会自动核对；留空则不校验"))
                    .child(gpuikit::elements::text_field::text_field(&self.sha_input, cx).placeholder("64 位十六进制").full_width(true)),
            );
        }
        Self::panel().child(body)
    }

    /// 镜像是否已就绪；返回缺少的内容。
    pub(crate) fn image_missing(&self) -> Option<&'static str> {
        match &self.iso_path {
            None => Some("选择 Windows 镜像"),
            Some(p) if !p.is_file() => Some("重新选择 Windows 镜像（文件不存在）"),
            _ => None,
        }
    }

    pub(crate) fn build_source(&self) -> Result<pipeline::Source, String> {
        let p = self.iso_path.clone().ok_or("请先选择 ISO 镜像")?;
        if !p.is_file() {
            return Err(format!("找不到 ISO 文件：{}", p.display()));
        }
        Ok(pipeline::Source::Local(p))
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
        self.iso_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    }

    pub(crate) fn empty_devices(&self, title: &str, hint: &str) -> Div {
        v_stack()
            .items_center()
            .gap_2()
            .px_4()
            .py(px(22.))
            .child(icon(Icons::info_circled(), 20., pal::FG_DISABLED))
            .child(div().text_size(px(13.)).text_color(c(pal::FG)).child(title.to_string()))
            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).text_center().child(hint.to_string()))
    }

    /// 设备行：单选圈 + 型号 + 容量/总线/盘符/磁盘号；整行可选择。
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
        let bus = if show_bus { format!(" · {}", crate::diskinfo::bus_name(d.bus)) } else { String::new() };
        let mut tags = h_stack().items_center().gap(px(6.)).child(chip(human_size(d.size), pal::FG_MUTED, 0x5B6470));
        if let Some((text, color)) = badge {
            tags = tags.child(chip(text.to_string(), pal::FG_MUTED, color));
        }
        let radio = div()
            .w(px(16.))
            .h(px(16.))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(c(if selected { pal::ACCENT } else { pal::BORDER_STRONG }))
            .flex()
            .items_center()
            .justify_center()
            .children(selected.then(|| div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(c(pal::ACCENT))));
        let mut row = h_stack()
            .id((id, no as usize))
            .w_full()
            .items_center()
            .gap(px(10.))
            .min_h(px(58.))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(6.))
            .cursor_pointer()
            .border_1()
            .border_color(if selected { c(pal::ACCENT) } else { c(pal::BORDER_SOFT) })
            .bg(if selected { c(pal::SELECTED_ACTIVE) } else { c(pal::SURFACE) })
            .child(radio)
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                    .text_color(c(pal::FG))
                                    .child(name),
                            )
                            .child(tags),
                    )
                    .child(div().truncate().text_size(px(11.)).text_color(c(pal::FG_MUTED)).child(format!("磁盘 {no} · {letters}{bus}")))
                    .children(mini),
            );
        if !selected {
            row = row.hover(|s| s.bg(c(pal::HOVER)).border_color(c(pal::BORDER_STRONG)));
        }
        row.on_click(cx.listener(move |this, _, _, cx| {
            if !this.busy() {
                on_select(this, cx);
            }
        }))
    }

    /// 统一提示条：浅色 tint 底 + 图标 + 标题/完整正文（不截断）。
    pub(crate) fn banner(&self, svg: gpui::Svg, color: u32, title: &str, text: &str) -> AnyElement {
        self.notice(svg, color, title, text, None)
    }

    /// 可带操作按钮的统一提示条。
    pub(crate) fn notice(&self, svg: gpui::Svg, color: u32, title: &str, text: &str, action: Option<AnyElement>) -> AnyElement {
        let (fg, bg, border) = if color == pal::ERROR || color == pal::DANGER {
            (pal::DANGER, pal::DANGER_TINT, pal::DANGER_BORDER)
        } else if color == pal::WARNING {
            (pal::WARNING, pal::WARN_TINT, pal::WARN_BORDER)
        } else if color == pal::SUCCESS {
            (pal::SUCCESS, pal::SUCCESS_TINT, pal::SUCCESS_BORDER)
        } else {
            (pal::ACCENT, pal::INFO_TINT, pal::ACCENT_BORDER)
        };
        h_stack()
            .w_full()
            .items_start()
            .gap(px(9.))
            .p(px(11.))
            .rounded(px(6.))
            .bg(c(bg))
            .border_1()
            .border_color(c(border))
            .child(div().mt(px(1.)).child(icon(svg, 16., fg)))
            .child(
                v_stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(c(fg)).child(title.to_string()))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(text.to_string())),
            )
            .children(action)
            .into_any_element()
    }

    /// 底部决策栏：左摘要/缺项，右唯一主按钮。
    pub(crate) fn action_bar(&self, left: AnyElement, hero: Stateful<Div>) -> AnyElement {
        h_stack()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_4()
            .px(px(28.))
            .min_h(px(76.))
            .py(px(12.))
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
        let cancelable = self.job_kind != JobKind::Format && job.is_cancelable();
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
                        .child(if cancelable {
                            button("cancel", "取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(j) = &this.job {
                                        j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                        j.log("正在取消…");
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        } else {
                            div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("此阶段不可取消").into_any_element()
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_iso_dir_filters_iso_and_ignores_other_entries() {
        let dir = std::env::temp_dir().join(format!("rboot-iso-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.iso"), b"aa").unwrap();
        std::fs::write(dir.join("b.ISO"), b"bbb").unwrap();
        std::fs::write(dir.join("note.txt"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("dir.iso")).unwrap();

        let list = scan_iso_dir(&dir);
        let mut names: Vec<String> = list.iter().map(|e| e.name.to_ascii_lowercase()).collect();
        names.sort();
        assert_eq!(names, vec!["a.iso", "b.iso"]);
        assert!(list.iter().any(|e| e.name == "a.iso" && e.size == 2));
        assert!(list.iter().any(|e| e.name == "b.ISO" && e.size == 3));
        assert!(scan_iso_dir(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
