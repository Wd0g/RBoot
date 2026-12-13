//! 页面三：硬盘格式工具（整盘重建 / 仅格式化分区；NTFS · exFAT · FAT32）。
//! 列表只包含“非系统盘、非本程序所在盘”的物理磁盘，包括内置副硬盘与移动硬盘。

use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Subscription, Window, div, prelude::*, px,
};
use gpuikit::elements::checkbox::{Checkbox, checkbox};
use gpuikit::elements::dialog::{DialogState, dialog};
use gpuikit::elements::text_field::text_field;
use gpuikit::elements::toggle_group::{ToggleGroup, ToggleGroupChanged, toggle_group, toggle_option};
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use super::{JobKind, RBoot};
use crate::disk::Scheme;
use crate::diskinfo::{self, DiskLayout, PartStyle};
use crate::fmt::Fs;
use crate::formatter::{self, FormatMode, FormatOptions};
use crate::theme::{c, pal};
use crate::usb::{UsbDisk, human_size};
use crate::widgets::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FmMode {
    Whole,
    Partition,
}

pub(super) struct FormatState {
    pub(super) disks: Vec<UsbDisk>,
    selected: Option<u32>,
    layout: Option<Result<DiskLayout, String>>,
    layouts: Vec<(u32, DiskLayout)>,
    mode: FmMode,
    mode_group: Entity<ToggleGroup<FmMode>>,
    fs: Fs,
    fs_group: Entity<ToggleGroup<Fs>>,
    scheme: Scheme,
    scheme_group: Entity<ToggleGroup<Scheme>>,
    label: Entity<InputState>,
    quick: Entity<Checkbox>,
    /// 非 USB 磁盘（内置硬盘 / 外置硬盘）需要额外勾选确认
    ack: Entity<Checkbox>,
    part_letter: Option<char>,
}

impl FormatState {
    pub(super) fn new(cx: &mut Context<RBoot>, subs: &mut Vec<Subscription>) -> Self {
        let mode_group = cx.new(|_| {
            toggle_group("fm-mode", vec![toggle_option(FmMode::Whole, "整盘重建（清空并重新分区）"), toggle_option(FmMode::Partition, "仅格式化所选分区")])
                .selected_value(FmMode::Whole)
        });
        subs.push(cx.subscribe(&mode_group, |this, _, ev: &ToggleGroupChanged<FmMode>, cx| {
            if let Some(m) = ev.selected.first() {
                this.fm.mode = *m;
                cx.notify();
            }
        }));
        let fs_group = cx.new(|_| {
            toggle_group("fm-fs", vec![toggle_option(Fs::Ntfs, "NTFS"), toggle_option(Fs::ExFat, "exFAT"), toggle_option(Fs::Fat32, "FAT32")])
                .selected_value(Fs::Ntfs)
        });
        subs.push(cx.subscribe(&fs_group, |this, _, ev: &ToggleGroupChanged<Fs>, cx| {
            if let Some(f) = ev.selected.first() {
                this.fm.fs = *f;
                cx.notify();
            }
        }));
        let scheme_group = cx.new(|_| {
            toggle_group("fm-scheme", vec![toggle_option(Scheme::Gpt, "GPT"), toggle_option(Scheme::Mbr, "MBR")]).selected_value(Scheme::Gpt)
        });
        subs.push(cx.subscribe(&scheme_group, |this, _, ev: &ToggleGroupChanged<Scheme>, cx| {
            if let Some(s) = ev.selected.first() {
                this.fm.scheme = *s;
                cx.notify();
            }
        }));
        let label = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            s.set_content("Data", cx);
            s
        });
        let ack = cx.new(|_| checkbox("fm-ack", false).label("我确认所选磁盘不是当前使用的系统 / 引导盘，其中数据已备份或可丢弃"));
        let quick = cx.new(|_| checkbox("fm-quick", true).label("快速格式化（取消勾选将执行完整格式化，耗时较长）"));
        FormatState {
            disks: Vec::new(),
            selected: None,
            layout: None,
            layouts: Vec::new(),
            mode: FmMode::Whole,
            mode_group,
            fs: Fs::Ntfs,
            fs_group,
            scheme: Scheme::Gpt,
            scheme_group,
            label,
            quick,
            ack,
            part_letter: None,
        }
    }

    /// 刷新磁盘列表（含受保护的系统盘）与各盘分区布局缓存。
    pub(super) fn on_disks_changed(&mut self, all: &[UsbDisk], layouts: &[(u32, DiskLayout)]) {
        self.disks = all.to_vec();
        self.layouts = layouts.to_vec();
        if self.selected.is_some_and(|n| !self.disks.iter().any(|d| d.number == n)) {
            self.selected = None;
            self.part_letter = None;
        }
        // 默认选中第一块可操作（非受保护）的磁盘；没有则选第一块供查看
        if self.selected.is_none() {
            self.selected = self.disks.iter().find(|d| !d.is_protected).or(self.disks.first()).map(|d| d.number);
        }
        self.layout = self.selected.and_then(|n| self.layouts.iter().find(|(no, _)| *no == n).map(|(_, l)| Ok(l.clone())));
        self.fix_part_letter();
    }

    /// 重新读取所选磁盘的分区布局（格式化完成后调用）。
    pub(super) fn reload_layout(&mut self) {
        self.layout = self.selected.map(diskinfo::read_layout);
        if let (Some(n), Some(Ok(l))) = (self.selected, &self.layout) {
            if let Some(slot) = self.layouts.iter_mut().find(|(no, _)| *no == n) {
                slot.1 = l.clone();
            }
        }
        self.fix_part_letter();
    }

    fn fix_part_letter(&mut self) {
        if let Some(Ok(l)) = &self.layout
            && self.part_letter.is_some_and(|c| !l.parts.iter().any(|p| p.letter == Some(c)))
        {
            self.part_letter = None;
        }
    }
    fn selected_disk(&self) -> Option<&UsbDisk> {
        self.selected.and_then(|n| self.disks.iter().find(|d| d.number == n))
    }

    fn layout_ok(&self) -> Option<&DiskLayout> {
        self.layout.as_ref().and_then(|r| r.as_ref().ok())
    }
}

impl RBoot {
    pub(crate) fn render_format_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = v_stack().gap(px(2.)).px(px(8.));
        if self.fm.disks.is_empty() {
            list = list.child(self.empty_devices("没有检测到磁盘", "点击右上角刷新重新扫描。"));
        }
        for d in &self.fm.disks {
            let no = d.number;
            let selected = self.fm.selected == Some(no);
            let mini = self.fm.layouts.iter().find(|(n, _)| *n == no).map(|(_, l)| {
                let bars: Vec<(u64, u32)> = l.parts.iter().map(|p| (p.length, kind_color(&p.kind))).collect();
                partition_bar_h(&bars, d.size, 5.).into_any_element()
            });
            let badge = if d.is_protected { Some(("受保护", 0x8a2d2d)) } else { None };
            list = list.child(self.device_row(
                "fm-disk",
                d,
                selected,
                true,
                badge,
                mini,
                move |this, cx| {
                    this.fm.selected = Some(no);
                    this.fm.part_letter = None;
                    this.fm.ack.update(cx, |a, cx| a.set_checked(false, cx));
                    this.fm.layout = this.fm.layouts.iter().find(|(n, _)| *n == no).map(|(_, l)| Ok(l.clone()));
                    cx.notify();
                },
                cx,
            ));
        }
        let protected = self.fm.disks.iter().filter(|d| d.is_protected).count();
        let footer = v_stack()
            .gap(px(6.))
            .p(px(16.))
            .border_t_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(section_label("安全防护"))
            .child(
                h_stack()
                    .items_start()
                    .gap(px(6.))
                    .child(div().pt(px(2.)).child(icon(Icons::lock_closed(), 12., pal::SUCCESS)))
                    .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!(
                        "共 {} 块本地磁盘；其中 {protected} 块（系统盘 / 本程序所在盘）标记为“受保护”，只能查看，不能格式化",
                        self.fm.disks.len()
                    ))),
            );
        let tool = icon_button("refresh-fm", Icons::reload()).on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx)));
        self.sidebar_frame("本地磁盘", tool.into_any_element(), list.into_any_element(), footer.into_any_element()).into_any_element()
    }
    pub(crate) fn render_format_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = c(pal::FG_MUTED);
        let mut col = v_stack().gap(px(18.)).p(px(22.)).child(
            v_stack()
                .gap(px(4.))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child("硬盘格式工具"))
                .child(div().text_color(muted).child("重建分区表并格式化，或只格式化某个分区。支持 NTFS / exFAT / FAT32（FAT32 不受 32GB 限制）。")),
        );
        if !self.elevated {
            col = col.child(self.admin_warning());
        }
        if let Some(b) = self.protection_banner() {
            col = col.child(b);
        }
        let Some(disk) = self.fm.selected_disk() else {
            col = col.child(Self::panel().child(
                v_stack().items_center().gap_2().py(px(30.)).child(icon(Icons::database(), 28., pal::FG_DISABLED)).child(div().text_color(muted).child("请在左侧选择要操作的磁盘")),
            ));
            return self.scroll_wrap(col);
        };

        // ① 磁盘概览
        let internal = disk.bus != 7 && !disk.removable_flag;
        let mut overview = v_stack().gap(px(10.)).child(
            h_stack()
                .items_center()
                .gap(px(8.))
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(format!("{} {}", disk.vendor, disk.product).trim().to_string()))
                .child(chip(human_size(disk.size), pal::FG_BRIGHT, 0x4d4d4d))
                .child(chip(diskinfo::bus_name(disk.bus), pal::FG_BRIGHT, if disk.bus == 7 { 0x2d7d46 } else { 0x6a4c93 }))
                .child(div().text_size(px(12.)).text_color(muted).child(format!("磁盘 {}", disk.number))),
        );
        match &self.fm.layout {
            Some(Ok(l)) => {
                let style = match l.style {
                    PartStyle::Gpt => "GPT",
                    PartStyle::Mbr => "MBR",
                    PartStyle::Raw => "未初始化",
                };
                overview = overview
                    .child(div().text_size(px(12.)).text_color(muted).child(format!("分区表：{style}")))
                    .child(self.partition_overview(disk.size, l, if self.fm.mode == FmMode::Partition { self.fm.part_letter } else { None }));
            }
            Some(Err(e)) => overview = overview.child(div().text_size(px(12.)).text_color(c(pal::WARNING)).child(format!("无法读取分区信息：{e}"))),
            None => {}
        }
        let step1 = v_stack().gap(px(10.)).child(step_header(1, "目标磁盘", None)).child(Self::panel().child(overview));

        // 受保护的磁盘（系统盘 / 本程序所在盘）：只读查看
        if disk.is_protected {
            col = col.child(step1).child(
                h_stack()
                    .items_start()
                    .gap_3()
                    .p(px(12.))
                    .border_l_2()
                    .border_color(c(pal::WARNING))
                    .bg(c(0x352a05))
                    .child(div().pt(px(1.)).child(icon(Icons::lock_closed(), 16., pal::WARNING)))
                    .child(
                        v_stack()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::WARNING)).child("受保护的磁盘 · 仅供查看"))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(
                                "该磁盘承载当前 Windows 系统或本程序，为防止误操作已禁止格式化。如需重装系统，请使用“一键重装”功能。",
                            )),
                    ),
            );
            return self.scroll_wrap(col);
        }

        // ② 格式化选项
        let mut opts = Self::panel().gap(px(14.)).child(v_stack().gap(px(6.)).child(field_label("操作模式")).child(div().child(self.fm.mode_group.clone())));
        if self.fm.mode == FmMode::Partition {
            let mut chips = h_stack().gap(px(8.)).flex_wrap();
            let mut any = false;
            if let Some(l) = self.fm.layout_ok() {
                for p in l.parts.iter().filter(|p| p.letter.is_some()) {
                    any = true;
                    let letter = p.letter.unwrap();
                    let sel = self.fm.part_letter == Some(letter);
                    let mut chip_el = div()
                        .id(("fm-part", letter as usize))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .h(px(30.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if sel { c(pal::ACCENT) } else { c(pal::BORDER) })
                        .bg(if sel { c(pal::SELECTED_ACTIVE) } else { c(pal::EDITOR) })
                        .text_color(c(if sel { pal::FG_BRIGHT } else { pal::FG }))
                        .child(format!("{letter}:  {}", if p.label.is_empty() { "（无卷标）" } else { &p.label }))
                        .child(div().text_size(px(12.)).text_color(muted).child(format!("{} · {}", if p.fs.is_empty() { "RAW" } else { &p.fs }, human_size(p.length))));
                    if !sel {
                        chip_el = chip_el.hover(|s| s.bg(c(pal::HOVER)));
                    }
                    chips = chips.child(chip_el.on_click(cx.listener(move |this, _, _, cx| {
                        this.fm.part_letter = Some(letter);
                        cx.notify();
                    })));
                }
            }
            opts = opts.child(v_stack().gap(px(6.)).child(field_label("选择分区")).child(if any {
                chips.into_any_element()
            } else {
                div().text_size(px(12.)).text_color(c(pal::WARNING)).child("该磁盘上没有已分配盘符的分区；请改用“整盘重建”。").into_any_element()
            }));
        }
        let mut row = h_stack().gap_4().items_end().child(v_stack().gap(px(6.)).child(field_label("文件系统")).child(div().child(self.fm.fs_group.clone())));
        if self.fm.mode == FmMode::Whole {
            row = row.child(v_stack().gap(px(6.)).child(field_label("分区表")).child(div().child(self.fm.scheme_group.clone())));
        }
        row = row.child(v_stack().flex_1().gap(px(6.)).child(field_label("卷标")).child(text_field(&self.fm.label, cx).full_width(true)));
        opts = opts.child(row).child(self.fm.quick.clone());
        if disk.bus != 7 {
            opts = opts.child(self.fm.ack.clone());
        }
        if self.fm.mode == FmMode::Partition && self.fm.fs == Fs::Fat32 {
            opts = opts.child(div().text_size(px(12.)).text_color(muted).child("提示：Windows 自带的分区格式化不支持 32GB 以上的 FAT32；如需请使用“整盘重建”。"));
        }
        let step2 = v_stack().gap(px(10.)).child(step_header(2, "格式化选项", None)).child(opts);

        col = col.child(step1).child(step2);
        if internal {
            col = col.child(
                h_stack()
                    .items_center()
                    .gap_2()
                    .p(px(10.))
                    .border_l_2()
                    .border_color(c(pal::ERROR))
                    .bg(c(0x3a1a17))
                    .child(icon(Icons::exclamation_triangle(), 14., pal::ERROR))
                    .child(div().text_color(c(pal::FG)).child("这是一块非 USB 的内置/固定磁盘，格式化后其中所有数据将永久丢失。请再三确认磁盘编号与容量。")),
            );
        }
        self.scroll_wrap(col)
    }

    fn format_missing(&self, cx: &gpui::App) -> Option<&'static str> {
        if let Some(d) = self.fm.selected_disk()
            && d.bus != 7
            && !d.is_protected
            && !self.fm.ack.read(cx).is_checked()
        {
            return Some("这是非 USB 磁盘：请先勾选下方的确认项");
        }
        if self.fm.selected_disk().is_none() {
            return Some("请在左侧选择要操作的磁盘");
        }
        if self.fm.selected_disk().is_some_and(|d| d.is_protected) {
            return Some("受保护的磁盘（系统盘 / 本程序所在盘）只能查看，不能格式化");
        }
        if self.fm.mode == FmMode::Partition && self.fm.part_letter.is_none() {
            return Some("请选择要格式化的分区");
        }
        None
    }

    pub(crate) fn render_format_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = self.render_progress_panel(cx) {
            return p;
        }
        let missing = self.format_missing(cx);
        let left: AnyElement = if let Some(e) = &self.form_error {
            self.banner(Icons::cross_circled(), pal::ERROR, "无法开始", e)
        } else {
            match &self.last_result {
                Some(Ok(f)) => self.banner(Icons::check_circled(), pal::SUCCESS, "格式化完成", &format!("新卷已挂载为 {}。", f.drive)),
                Some(Err(e)) => self.banner(Icons::cross_circled(), pal::ERROR, "格式化失败", e),
                None => match missing {
                    Some(m) => self.banner(Icons::info_circled(), pal::INFO, "准备就绪前还差一步", m),
                    None => {
                        let d = self.fm.selected_disk().unwrap();
                        let what = match self.fm.mode {
                            FmMode::Whole => format!("清空整盘并格式化为 {}", self.fm.fs.name()),
                            FmMode::Partition => format!("格式化 {}: 为 {}", self.fm.part_letter.unwrap_or('?'), self.fm.fs.name()),
                        };
                        v_stack()
                            .gap(px(2.))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("即将执行"))
                            .child(div().truncate().text_color(c(pal::FG_BRIGHT)).child(format!("磁盘 {}（{} {}）· {what}", d.number, d.vendor, d.product)))
                            .into_any_element()
                    }
                },
            }
        };
        let hero = hero_button_c("format-now", "格式化", Icons::trash(), missing.is_none(), true).on_click(cx.listener(|this, _, window, cx| {
            if this.format_missing(cx).is_none() {
                this.ask_confirm_format(window, cx);
            }
        }));
        self.action_bar(left, hero)
    }

    fn ask_confirm_format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.form_error = None;
        self.last_result = None;
        let Some(disk) = self.fm.selected_disk().cloned() else { return };
        if disk.is_protected {
            return;
        }
        let mode = match self.fm.mode {
            FmMode::Whole => FormatMode::Whole { scheme: self.fm.scheme },
            FmMode::Partition => FormatMode::Partition { letter: self.fm.part_letter.unwrap_or('?') },
        };
        let label = self.fm.label.read(cx).content().to_string();
        let opts = FormatOptions { disk: disk.clone(), mode: mode.clone(), fs: self.fm.fs, label, quick: self.fm.quick.read(cx).is_checked() };
        let desc = match &mode {
            FormatMode::Whole { scheme } => {
                let mut parts = String::new();
                if let Some(l) = self.fm.layout_ok() {
                    for p in &l.parts {
                        parts.push_str(&format!(
                            "\n  · {} {} {}",
                            p.letter.map(|c| format!("{c}:")).unwrap_or_else(|| "—".into()),
                            if p.label.is_empty() { p.kind.clone() } else { p.label.clone() },
                            human_size(p.length)
                        ));
                    }
                }
                format!(
                    "磁盘 {}：{}\n将删除下列所有分区，并重建为一个 {} 的 {} 分区：{parts}\n\n此操作不可撤销。",
                    disk.number,
                    disk.display_name(),
                    self.fm.fs.name(),
                    if *scheme == Scheme::Gpt { "GPT" } else { "MBR" }
                )
            }
            FormatMode::Partition { letter } => format!("分区 {letter}: 上的所有数据将被永久删除，并格式化为 {}。\n\n此操作不可撤销。", self.fm.fs.name()),
        };
        let weak = cx.entity().downgrade();
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-format")
                    .confirm("确认格式化？", desc)
                    .confirm_label("确认格式化")
                    .cancel_label("取消")
                    .on_confirm(move |_w, cx| {
                        let opts = opts.clone();
                        weak.update(cx, |app, cx| app.start_job(JobKind::Format, cx, move |sh| formatter::run(opts, sh))).ok();
                    }),
            )
        });
        dlg.update(cx, |d, cx| d.open(window, cx));
        self.confirm = Some(dlg);
        cx.notify();
    }
}
