//! 页面三：硬盘格式工具（整盘重建 / 仅格式化分区；NTFS · exFAT · FAT32）。
//! 列表只包含“非系统盘、非本程序所在盘”的物理磁盘，包括内置副硬盘与移动硬盘。

use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Subscription, Window, div, prelude::*, px,
};
use gpuikit::elements::button::button;
use gpuikit::elements::checkbox::{Checkbox, checkbox};
use gpuikit::elements::dialog::{DialogState, dialog};
use gpuikit::elements::text_field::text_field;
use gpuikit::elements::toggle_group::{ToggleGroup, ToggleGroupChanged, toggle_group, toggle_option};
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use super::{JobKind, RBoot};
use crate::disk::Scheme;
use crate::diskinfo::{self, DiskLayout};
use crate::fmt::Fs;
use crate::formatter::{self, FormatMode, FormatOptions};
use crate::theme::{c, pal};
use crate::usb::{self, UsbDisk, human_size};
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
            toggle_group("fm-mode", vec![toggle_option(FmMode::Whole, "清空整块磁盘"), toggle_option(FmMode::Partition, "只清空一个分区")])
                .selected_value(FmMode::Whole)
        });
        subs.push(cx.subscribe(&mode_group, |this, _, ev: &ToggleGroupChanged<FmMode>, cx| {
            if let Some(m) = ev.selected.first() {
                this.fm.mode = *m;
                this.last_result = None;
                this.form_error = None;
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
                this.last_result = None;
                this.form_error = None;
                cx.notify();
            }
        }));
        let scheme_group = cx.new(|_| {
            toggle_group("fm-scheme", vec![toggle_option(Scheme::Gpt, "GPT"), toggle_option(Scheme::Mbr, "MBR")]).selected_value(Scheme::Gpt)
        });
        subs.push(cx.subscribe(&scheme_group, |this, _, ev: &ToggleGroupChanged<Scheme>, cx| {
            if let Some(s) = ev.selected.first() {
                this.fm.scheme = *s;
                this.last_result = None;
                this.form_error = None;
                cx.notify();
            }
        }));
        let label = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            s.set_content("Data", cx);
            s
        });
        let ack = cx.new(|_| checkbox("fm-ack", false).label("我已备份这块盘上的数据，确认清空"));
        let quick = cx.new(|_| checkbox("fm-quick", true).label("快速格式化（取消勾选将完整格式化，耗时较长）"));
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
        // 只有唯一可写 USB 时才自动选中；不自动选中内置数据盘，避免“还没选就已经有目标”。
        if self.selected.is_none() {
            let writable: Vec<&UsbDisk> = self.disks.iter().filter(|d| !d.is_protected && crate::usb::bus_allowed(d.bus)).collect();
            self.selected = if writable.len() == 1 { Some(writable[0].number) } else { None };
        }
        self.layout = self.selected.and_then(|n| {
            self.layouts
                .iter()
                .find(|(no, _)| *no == n)
                .map(|(_, l)| Ok(l.clone()))
                .or_else(|| Some(diskinfo::read_layout(n)))
        });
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
    pub(crate) fn render_format_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = v_stack()
            .gap(px(20.))
            .child(page_header("磁盘工具", "清空整块磁盘，或只格式化一个分区。"));
        if let Some(n) = self.write_notice(cx) {
            col = col.child(n);
        }

        let mut list = v_stack().gap(px(4.)).w_full();
        if self.fm.disks.is_empty() {
            list = list.child(self.empty_devices("没有检测到磁盘", "点击“刷新”重新扫描。"));
        }
        for d in &self.fm.disks {
            let no = d.number;
            let selected = self.fm.selected == Some(no);
            let mini = self.fm.layouts.iter().find(|(n, _)| *n == no).map(|(_, l)| {
                let bars: Vec<(u64, u32)> = l.parts.iter().map(|p| (p.length, kind_color(&p.kind))).collect();
                partition_bar_h(&bars, d.size, 5.).into_any_element()
            });
            let badge = d.is_protected.then_some(("受保护", pal::DANGER));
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
                    this.last_result = None;
                    this.form_error = None;
                    this.fm.ack.update(cx, |a, cx| a.set_checked(false, cx));
                    this.fm.layout = Some(diskinfo::read_layout(no));
                    this.fm.fix_part_letter();
                    cx.notify();
                },
                cx,
            ));
        }
        let step1 = v_stack()
            .gap(px(8.))
            .child(
                h_stack()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(step_header(1, "目标磁盘", None))
                    .child(button("fm-refresh", "刷新").on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx)))),
            )
            .child(Self::panel().p(px(6.)).gap(px(0.)).child(list));
        col = col.child(step1);

        let Some(disk) = self.fm.selected_disk().cloned() else {
            return self.scroll_wrap(col);
        };
        if disk.is_protected {
            col = col.child(self.notice(
                Icons::lock_closed(),
                pal::WARNING,
                "这块盘受保护，只能查看",
                "它正在运行 Windows、存放 RBoot，或包含开机引导文件。要重装当前系统，请用“一键重装”。",
                None,
            ));
            return self.scroll_wrap(col);
        }

        // ② 清空方式
        let mut opts = Self::panel().gap(px(14.)).child(v_stack().gap(px(6.)).child(field_label("清空方式")).child(div().child(self.fm.mode_group.clone())));
        if self.fm.mode == FmMode::Partition {
            let mut rows = h_stack().gap(px(8.)).flex_wrap();
            let mut any = false;
            if let Some(l) = self.fm.layout_ok() {
                for p in l.parts.iter().filter(|p| p.letter.is_some()) {
                    any = true;
                    let letter = p.letter.unwrap();
                    let sel = self.fm.part_letter == Some(letter);
                    let radio = div()
                        .w(px(14.))
                        .h(px(14.))
                        .flex_none()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(if sel { pal::ACCENT } else { pal::BORDER_STRONG }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(sel.then(|| div().w(px(6.)).h(px(6.)).rounded(px(3.)).bg(c(pal::ACCENT))));
                    let mut el = h_stack()
                        .id(("fm-part", letter as usize))
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .h(px(38.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if sel { c(pal::ACCENT) } else { c(pal::BORDER_SOFT) })
                        .bg(if sel { c(pal::SELECTED_ACTIVE) } else { c(pal::SURFACE) })
                        .child(radio)
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(format!(
                            "{letter}:  {}",
                            if p.label.is_empty() { "（无卷标）" } else { &p.label }
                        )))
                        .child(chip(if p.fs.is_empty() { "RAW".to_string() } else { p.fs.clone() }, pal::FG_MUTED, 0x5B6470))
                        .child(chip(human_size(p.length), pal::FG_MUTED, 0x5B6470));
                    if !sel {
                        el = el.hover(|s| s.bg(c(pal::HOVER)).border_color(c(pal::BORDER_STRONG)));
                    }
                    rows = rows.child(el.on_click(cx.listener(move |this, _, _, cx| {
                        this.fm.part_letter = Some(letter);
                        cx.notify();
                    })));
                }
            }
            opts = opts.child(v_stack().gap(px(6.)).child(field_label("选择分区")).child(if any {
                rows.into_any_element()
            } else {
                div().text_size(px(12.)).text_color(c(pal::WARNING)).child("这块盘上没有带盘符的分区；请改用“清空整块磁盘”。").into_any_element()
            }));
        }
        let mut row = h_stack().gap_4().items_end().child(v_stack().gap(px(6.)).child(field_label("文件系统")).child(div().child(self.fm.fs_group.clone())));
        if self.fm.mode == FmMode::Whole {
            row = row.child(v_stack().gap(px(6.)).child(field_label("分区表")).child(div().child(self.fm.scheme_group.clone())));
        }
        row = row.child(v_stack().flex_1().min_w(px(150.)).gap(px(6.)).child(field_label("卷标")).child(text_field(&self.fm.label, cx).full_width(true)));
        opts = opts.child(row);
        if self.fm.mode == FmMode::Whole && self.fm.fs == Fs::Fat32 {
            opts = opts.child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("整盘 FAT32 使用内置格式化器，恒为快速格式化。"));
        } else {
            opts = opts.child(self.fm.quick.clone());
        }
        if disk.bus != 7 {
            opts = opts.child(self.fm.ack.clone());
        }
        if self.fm.mode == FmMode::Partition
            && self.fm.fs == Fs::Fat32
            && let Some(part) = self.fm.part_letter.and_then(|letter| self.fm.layout_ok().and_then(|l| l.parts.iter().find(|p| p.letter == Some(letter))))
            && part.length > 32 * 1024 * 1024 * 1024
        {
            opts = opts.child(div().text_size(px(12.)).text_color(c(pal::WARNING)).child("分区模式 FAT32 受 32GB 限制；请改用“清空整块磁盘”。"));
        }
        let step2 = v_stack().gap(px(8.)).child(step_header(2, "格式化选项", None)).child(opts);
        col = col.child(step2);
        self.scroll_wrap(col)
    }

    fn format_missing(&self, cx: &gpui::App) -> Option<&'static str> {
        if !self.elevated {
            return Some("管理员权限");
        }
        if usb::protection_error().is_some() {
            return Some("写入已禁用（无法确认受保护磁盘）");
        }
        let Some(disk) = self.fm.selected_disk() else {
            return Some("选择要操作的磁盘");
        };
        if disk.is_protected {
            return Some("受保护，只能查看");
        }
        if disk.bus != 7 && !self.fm.ack.read(cx).is_checked() {
            return Some("勾选“我已备份这块盘上的数据”");
        }
        match &self.fm.layout {
            None => return Some("正在读取分区信息"),
            Some(Err(_)) => return Some("无法读取分区信息，请刷新重试"),
            Some(Ok(_)) => {}
        }
        if self.fm.mode == FmMode::Partition && self.fm.part_letter.is_none() {
            return Some("选择要清空的分区");
        }
        None
    }

    pub(crate) fn render_format_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = self.render_progress_panel(cx) {
            return p;
        }
        let missing = self.format_missing(cx);
        let internal = self.fm.selected_disk().is_some_and(|d| d.bus != 7 && !d.removable_flag);
        let left: AnyElement = if let Some(e) = &self.form_error {
            self.banner(Icons::cross_circled(), pal::ERROR, "无法开始", e)
        } else {
            match &self.last_result {
                Some(Ok(f)) => {
                    let mut msg = format!("新卷已挂载为 {}。", f.drive);
                    for w in &f.warnings {
                        msg.push_str(&format!(" 注意：{w}"));
                    }
                    self.banner(Icons::check_circled(), pal::SUCCESS, "格式化完成", &msg)
                }
                Some(Err(e)) if Self::is_cancel_error(e) => {
                    self.banner(Icons::info_circled(), pal::WARNING, "已取消", "已取消本次格式化；卷可能已完成或部分完成，请刷新检查。")
                }
                Some(Err(e)) => self.banner(Icons::cross_circled(), pal::ERROR, "格式化失败", e),
                None => match missing {
                    Some(m) => v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("还差"))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(m.to_string()))
                        .into_any_element(),
                    None => {
                        let d = self.fm.selected_disk().unwrap();
                        let target = match self.fm.mode {
                            FmMode::Whole => Self::disk_identity(d),
                            FmMode::Partition => {
                                let letter = self.fm.part_letter.unwrap_or('?');
                                let part = self.fm.layout_ok().and_then(|l| l.parts.iter().find(|p| p.letter == Some(letter)).cloned());
                                match part {
                                    Some(p) => format!(
                                        "磁盘 {} · 分区 {letter}: · {} · {}",
                                        d.number,
                                        if p.label.is_empty() { "（无卷标）" } else { &p.label },
                                        human_size(p.length)
                                    ),
                                    None => format!("磁盘 {} · 分区 {letter}:", d.number),
                                }
                            }
                        };
                        let action_line = match self.fm.mode {
                            FmMode::Whole => format!(
                                "整盘重建为 {} · {}（{}）{}",
                                self.fm.fs.name(),
                                if self.fm.scheme == Scheme::Gpt { "GPT" } else { "MBR" },
                                d.vendor.trim(),
                                if internal { " · 内置盘" } else { "" }
                            ),
                            FmMode::Partition => format!("格式化为 {} · 其它分区不受影响", self.fm.fs.name()),
                        };
                        v_stack()
                            .gap(px(2.))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将清空"))
                            .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(target))
                            .child(div().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(action_line))
                            .into_any_element()
                    }
                },
            }
        };
        let label = if self.fm.mode == FmMode::Partition { "清空分区并格式化" } else { "清空并格式化" };
        let hero = hero_button_c("format-now", label, Icons::trash(), missing.is_none(), internal).on_click(cx.listener(|this, _, window, cx| {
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
        let opts = FormatOptions { disk: disk.clone(), mode: mode.clone(), fs: self.fm.fs, label: label.clone(), quick: self.fm.quick.read(cx).is_checked() };
        let internal = disk.bus != 7 && !disk.removable_flag;
        let (title, desc, confirm_label) = match &mode {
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
                let existing = if parts.is_empty() { "（未读取到现有分区）".to_string() } else { format!("现有分区：{parts}") };
                let mut d = format!(
                    "目标：{}\n{existing}\n将重建为：{} · {} · 卷标 {}\n此操作不可撤销；其它磁盘不受影响。",
                    Self::disk_identity(&disk),
                    self.fm.fs.name(),
                    if *scheme == Scheme::Gpt { "GPT" } else { "MBR" },
                    if label.trim().is_empty() { "Data" } else { label.trim() }
                );
                if internal {
                    d.push_str("\n注意：这是一块内置/固定磁盘。");
                }
                (format!("清空磁盘 {} 并重建为 {}？", disk.number, self.fm.fs.name()), d, "清空并格式化")
            }
            FormatMode::Partition { letter } => {
                let part = self.fm.layout_ok().and_then(|l| l.parts.iter().find(|p| p.letter == Some(*letter)).cloned());
                let what = part
                    .map(|p| format!("{letter}: {}（{}）", if p.label.is_empty() { "（无卷标）" } else { &p.label }, human_size(p.length)))
                    .unwrap_or_else(|| format!("{letter}:"));
                let d = format!(
                    "目标：{}\n将清空分区：{what}\n格式化为：{}\n该分区上的所有数据将被永久删除；其它分区不受影响。",
                    Self::disk_identity(&disk),
                    self.fm.fs.name()
                );
                (format!("清空分区 {letter}: 并格式化为 {}？", self.fm.fs.name()), d, "格式化此分区")
            }
        };
        let weak = cx.entity().downgrade();
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-format")
                    .confirm(title, desc)
                    .confirm_label(confirm_label)
                    .cancel_label("取消")
                    .destructive(true)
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
