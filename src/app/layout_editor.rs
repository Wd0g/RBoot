//! 一键重装 · “磁盘与分区”标签：当前硬盘概览 + 重装后分区方案编辑器。
//!
//! 方案 = [EFI + MSR | 系统保留] + C: 系统分区 + 数据分区（每个：卷标 / 盘符 / 大小或“占满剩余”）+ Recovery 1GB。

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::*, px,
};
use gpuikit::elements::button::button;
use gpuikit::elements::select::{SelectState, select};
use gpuikit::elements::text_field::text_field;
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use super::reinstall::SizeMode;
use super::RBoot;
use crate::diskinfo;
use crate::theme::{c, pal};
use crate::unattend::{self, ExtraPartition};
use crate::usb::human_size;
use crate::widgets::*;

/// 一行新分区的界面状态。
pub(super) struct PartRow {
    pub id: usize,
    pub label: Entity<InputState>,
    /// 大小（GB）；`fill` 为 true 时忽略
    pub size: Entity<InputState>,
    pub letter: char,
    pub letter_select: Entity<SelectState<char>>,
    pub fill: bool,
}

pub(super) struct RowInput {
    pub fill: bool,
    pub size_text: String,
    pub letter: char,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RowOut {
    pub size_mb: u64,
    pub err: Option<String>,
}

pub(super) struct LayoutCalc {
    pub total: u64,
    pub overhead: u64,
    pub system: Option<u64>,
    pub rows: Vec<RowOut>,
    pub free: u64,
    pub error: Option<String>,
}

fn parse_gb(s: &str) -> Option<u64> {
    let t = s.trim().trim_end_matches(|c: char| c == 'G' || c == 'g' || c == 'B' || c == 'b').trim();
    if t.is_empty() {
        return None;
    }
    // 上限 1 PiB：防止巨大数值在后续累加 / 乘法时溢出
    t.parse::<f64>().ok().filter(|v| *v >= 0.0 && v.is_finite() && *v <= 1_048_576.0).map(|v| (v * 1024.0) as u64)
}

/// 纯计算：在可用空间 `avail_mb` 内排布各行，返回每行大小 / 错误、剩余未分配空间与首个错误。
pub(super) fn compute_rows(avail_mb: u64, rows: &[RowInput]) -> (Vec<RowOut>, u64, Option<String>) {
    let mut outs: Vec<RowOut> = rows.iter().map(|_| RowOut { size_mb: 0, err: None }).collect();
    let mut fixed = 0u64;
    for (i, r) in rows.iter().enumerate() {
        if r.fill {
            continue;
        }
        match parse_gb(&r.size_text) {
            None => outs[i].err = Some("请输入大小（GB）".into()),
            Some(mb) if mb < unattend::MIN_DATA_MB => outs[i].err = Some(format!("至少 {} GB", unattend::MIN_DATA_MB / 1024)),
            Some(mb) => {
                outs[i].size_mb = mb;
                fixed = fixed.saturating_add(mb);
            }
        }
    }
    let rest = avail_mb.saturating_sub(fixed);
    let mut error = None;
    for (i, r) in rows.iter().enumerate() {
        if r.fill {
            if i + 1 != rows.len() {
                outs[i].err = Some("只有最后一个分区可以占满剩余".into());
            } else if rest < unattend::MIN_DATA_MB {
                outs[i].err = Some("剩余空间不足 1 GB".into());
            } else {
                outs[i].size_mb = rest;
            }
        }
        if rows[..i].iter().any(|p| p.letter == r.letter) && outs[i].err.is_none() {
            outs[i].err = Some(format!("盘符 {}: 重复", r.letter));
        }
    }
    if fixed > avail_mb {
        error = Some(format!("新分区合计 {} GB，超出可用空间 {} GB（超 {} GB）", fixed / 1024, avail_mb / 1024, (fixed - avail_mb) / 1024 + 1));
    }
    if error.is_none() {
        error = outs.iter().enumerate().find_map(|(i, o)| o.err.as_ref().map(|e| format!("第 {} 个新分区：{e}", i + 1)));
    }
    let used: u64 = outs.iter().filter(|o| o.err.is_none()).map(|o| o.size_mb).fold(0u64, |a, b| a.saturating_add(b));
    (outs, avail_mb.saturating_sub(used), error)
}

impl RBoot {
    pub(super) fn layout_calc(&self, cx: &App) -> Option<LayoutCalc> {
        let s = self.re.sys_ok()?;
        let total = s.disk.size / (1024 * 1024);
        let overhead = unattend::overhead_mb(diskinfo::is_uefi());
        if self.re.size_mode == SizeMode::Full {
            let sys = total.saturating_sub(overhead + unattend::RECOVERY_MB + unattend::TAIL_MARGIN_MB);
            let error = if sys < unattend::MIN_SYSTEM_MB {
                Some(format!("磁盘容量不足：系统分区至少需要 {} GB（已为恢复分区保留 1 GB）", unattend::MIN_SYSTEM_MB / 1024))
            } else {
                None
            };
            return Some(LayoutCalc { total, overhead, system: None, rows: Vec::new(), free: 0, error });
        }
        let system = (self.re.sys_gb as u64) * 1024;
        let avail = total.saturating_sub(
            overhead
                .saturating_add(system)
                .saturating_add(unattend::RECOVERY_MB)
                .saturating_add(unattend::TAIL_MARGIN_MB),
        );
        let inputs: Vec<RowInput> = self
            .re
            .rows
            .iter()
            .map(|r| RowInput { fill: r.fill, size_text: r.size.read(cx).content().to_string(), letter: r.letter })
            .collect();
        let (rows, free, error) = compute_rows(avail, &inputs);
        Some(LayoutCalc { total, overhead, system: Some(system), rows, free, error })
    }

    /// 转成 unattend 的新增分区列表（调用前应已通过 `layout_calc` 校验）。
    pub(super) fn extra_partitions(&self, cx: &App) -> Vec<ExtraPartition> {
        let Some(calc) = self.layout_calc(cx) else { return Vec::new() };
        if calc.system.is_none() {
            return Vec::new();
        }
        self.re
            .rows
            .iter()
            .zip(calc.rows.iter())
            .map(|(r, o)| ExtraPartition {
                size_mb: if r.fill { None } else { Some(o.size_mb) },
                letter: r.letter,
                label: r.label.read(cx).content().to_string(),
            })
            .collect()
    }

    pub(super) fn layout_text(&self, cx: &App) -> String {
        let Some(calc) = self.layout_calc(cx) else { return String::new() };
        let Some(sys) = calc.system else { return "系统分区 C: 占满剩余空间（另保留 1 GB 恢复分区）".into() };
        let mut s = format!("C: {} GB", sys / 1024);
        for (r, o) in self.re.rows.iter().zip(calc.rows.iter()) {
            s.push_str(&format!("；{}: {} GB", r.letter, o.size_mb / 1024));
        }
        if calc.free >= 1024 {
            s.push_str(&format!("；未分配 {} GB", calc.free / 1024));
        }
        s.push_str(&format!("；恢复分区 {} GB", unattend::RECOVERY_MB / 1024));
        s
    }

    // ---------------------------------------------------------------- 行操作

    pub(super) fn set_sys_gb(&mut self, v: f32, cx: &mut Context<Self>) {
        if let Some(sl) = &self.re.slider {
            sl.update(cx, |s, cx| s.set_value(v, cx));
        }
    }

    fn next_free_letter(&self) -> Option<char> {
        self.re.free_letters.iter().copied().find(|l| !self.re.rows.iter().any(|r| r.letter == *l))
    }

    pub(super) fn make_row(&mut self, label: &str, size_gb: Option<u64>, fill: bool, cx: &mut Context<Self>) -> Option<PartRow> {
        let letter = self.next_free_letter()?;
        let id = self.re.next_row_id;
        self.re.next_row_id += 1;
        let label_in = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            s.set_content(label.to_string(), cx);
            s
        });
        let size_in = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            if let Some(g) = size_gb {
                s.set_content(g.to_string(), cx);
            }
            s
        });
        let weak = cx.entity().downgrade();
        let options: Vec<(char, String)> = self.re.free_letters.iter().map(|l| (*l, format!("{l}:"))).collect();
        let letter_select = cx.new(|_| {
            SelectState::new(select(("re-row-letter", id), "盘符", options).selected(letter).full_width(true).on_change(move |v, _w, cx| {
                weak.update(cx, |this, cx| {
                    if let Some(r) = this.re.rows.iter_mut().find(|r| r.id == id) {
                        r.letter = v;
                    }
                    cx.notify();
                })
                .ok();
            }))
        });
        Some(PartRow { id, label: label_in, size: size_in, letter, letter_select, fill })
    }

    /// 添加一个新分区：若末行是“占满剩余”，把它的一半让给新分区。
    pub(super) fn add_row(&mut self, cx: &mut Context<Self>) {
        if self.re.rows.len() >= unattend::max_extra(diskinfo::is_uefi()) {
            return;
        }
        let calc = self.layout_calc(cx);
        let mut split_prev: Option<(usize, u64)> = None;
        if let (Some(calc), Some(last)) = (&calc, self.re.rows.last()) {
            if last.fill {
                let eff_gb = calc.rows.last().map(|o| o.size_mb / 1024).unwrap_or(0);
                if eff_gb >= 2 {
                    split_prev = Some((self.re.rows.len() - 1, eff_gb / 2));
                }
            }
        }
        let had_fill_last = self.re.rows.last().is_some_and(|r| r.fill);
        if had_fill_last && split_prev.is_none() {
            return; // 空间不足，无法再拆分
        }
        let n = self.re.rows.len() + 1;
        let Some(row) = self.make_row(&format!("Data{n}"), None, true, cx) else { return };
        if let Some((i, gb)) = split_prev {
            let prev = &mut self.re.rows[i];
            prev.fill = false;
            prev.size.update(cx, |s, cx| s.set_content(gb.to_string(), cx));
        }
        self.re.rows.push(row);
        cx.notify();
    }

    pub(super) fn remove_row(&mut self, id: usize, cx: &mut Context<Self>) {
        self.re.rows.retain(|r| r.id != id);
        cx.notify();
    }

    fn toggle_fill(&mut self, id: usize, cx: &mut Context<Self>) {
        let eff: Vec<(usize, u64)> = self
            .layout_calc(cx)
            .map(|c| self.re.rows.iter().zip(c.rows.iter()).map(|(r, o)| (r.id, o.size_mb / 1024)).collect())
            .unwrap_or_default();
        let last_id = self.re.rows.last().map(|r| r.id);
        if let Some(r) = self.re.rows.iter_mut().find(|r| r.id == id) {
            if r.fill {
                let gb = eff.iter().find(|(i, _)| *i == id).map(|(_, g)| *g).unwrap_or(1).max(1);
                r.size.update(cx, |s, cx| s.set_content(gb.to_string(), cx));
                r.fill = false;
            } else if last_id == Some(id) {
                r.fill = true;
            }
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- 渲染

    pub(super) fn render_layout_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = c(pal::FG_MUTED);
        let mut col = v_stack().gap(px(14.));

        // —— 当前硬盘（将被清空）——
        let current: AnyElement = match &self.re.sys {
            Some(Ok(s)) => {
                let sys_letter = std::env::var("SystemDrive").ok().and_then(|d| d.chars().next());
                let bars: Vec<(u64, u32)> = s
                    .layout
                    .parts
                    .iter()
                    .map(|p| {
                        let color = if p.letter.is_some() && p.letter == sys_letter {
                            pal::ACCENT
                        } else {
                            kind_color(&p.kind)
                        };
                        (p.length, color)
                    })
                    .collect();
                let legend = h_stack().flex_wrap().gap_x(px(14.)).gap_y(px(4.)).children(s.layout.parts.iter().zip(bars.iter()).map(|(p, (_, color))| {
                    let name = match p.letter {
                        Some(l) => format!("{l}: {} {}", if p.label.is_empty() { &p.kind } else { &p.label }, human_size(p.length)),
                        None => format!("{} {}", p.kind, human_size(p.length)),
                    };
                    h_stack()
                        .items_center()
                        .gap(px(6.))
                        .child(div().w(px(9.)).h(px(9.)).flex_none().rounded(px(2.)).bg(c(*color)))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(name))
                }));
                v_stack()
                    .gap(px(8.))
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(8.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(format!("{} {}", s.disk.vendor, s.disk.product).trim().to_string()))
                            .child(chip(human_size(s.disk.size), pal::FG_BRIGHT, 0x4d4d4d))
                            .child(chip(diskinfo::bus_name(s.bus), pal::FG_BRIGHT, 0x6a4c93))
                            .child(chip(if s.layout.style == diskinfo::PartStyle::Gpt { "GPT" } else { "MBR" }, pal::FG_BRIGHT, 0x4d4d4d))
                            .child(div().text_size(px(12.)).text_color(muted).child(format!("磁盘 {}", s.disk.number))),
                    )
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!("Disk ID {}", s.layout.disk_id)))
                    .child(partition_bar_h(&bars, s.disk.size, 14.))
                    .child(legend)
                    .into_any_element()
            }
            Some(Err(_)) => self.banner(
                Icons::lock_closed(),
                pal::DANGER,
                "无法确认系统盘，写入已禁用",
                "请以管理员身份运行，或点击“刷新”重试；仍失败时查看日志。",
            ),
            None => div().text_color(muted).child("正在读取系统盘信息…").into_any_element(),
        };
        let hide_current = cfg!(debug_assertions) && std::env::var_os("RBOOT_HIDE_CURRENT").is_some();
        if !hide_current {
        col = col.child(
            Self::panel()
                .border_l_2()
                .border_color(c(pal::ERROR))
                .child(section_label("将被清空的硬盘"))
                .child(current),
        );
        }

        // —— 新分区方案 ——
        let Some(calc) = self.layout_calc(cx) else { return col.into_any_element() };
        let uefi = diskinfo::is_uefi();
        let total_gb = calc.total.saturating_sub(calc.overhead + unattend::RECOVERY_MB + unattend::TAIL_MARGIN_MB) as f32 / 1024.0;
        let mut editor = Self::panel().gap(px(12.)).border_l_2().border_color(c(pal::ACCENT)).child(section_label("重装后的布局"));
        editor = editor.child(
            h_stack()
                .items_end()
                .gap_4()
                .child(v_stack().gap(px(6.)).child(field_label("系统分区大小")).child(div().child(self.re.size_group.clone())))
                .child(
                    h_stack()
                        .items_center()
                        .gap(px(6.))
                        .h(px(28.))
                        .child(chip("C:", pal::FG_BRIGHT, pal::ACCENT))
                        .child(div().text_size(px(12.)).text_color(muted).child("Windows 系统盘固定为 C:")),
                ),
        );

        if self.re.size_mode == SizeMode::Custom {
            match &self.re.slider {
                Some(sl) => {
                    let preset = |id: &'static str, label: &str, gb: f32, cx: &mut Context<Self>| {
                        div()
                            .id(id)
                            .px(px(10.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .bg(c(pal::SURFACE))
                            .border_1()
                            .border_color(c(pal::BORDER))
                            .text_size(px(12.))
                            .text_color(c(pal::FG))
                            .hover(|s| s.bg(c(pal::HOVER)))
                            .child(label.to_string())
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sys_gb(gb, cx)))
                    };
                    editor = editor.child(
                        v_stack()
                            .gap(px(8.))
                            .child(
                                h_stack().items_center().gap_4().child(div().flex_1().child(sl.clone())).child(
                                    div().w(px(96.)).flex_none().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child(format!("{} GB", self.re.sys_gb as u64)),
                                ),
                            )
                            .child(
                                h_stack()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().text_size(px(12.)).text_color(muted).child("快速设置："))
                                    .child(preset("pz-100", "100 GB", 100.0, cx))
                                    .child(preset("pz-200", "200 GB", 200.0, cx))
                                    .child(preset("pz-300", "300 GB", 300.0, cx))
                                    .child(preset("pz-50", "50%", (total_gb * 0.5).floor(), cx))
                                    .child(preset("pz-80", "80%", (total_gb * 0.8).floor(), cx)),
                            ),
                    );
                }
                None => {
                    editor = editor.child(div().text_size(px(12.)).text_color(c(pal::WARNING)).child("磁盘容量太小，无法自定义分区大小"));
                }
            }
            editor = editor.child(self.render_rows_table(&calc, cx));
        }

        // 预览
        editor = editor.child(self.render_preview(&calc, uefi));
        if let Some(e) = &calc.error {
            editor = editor.child(
                h_stack().items_start().gap(px(8.)).child(icon(Icons::exclamation_triangle(), 14., pal::ERROR)).child(div().flex_1().text_size(px(12.)).text_color(c(pal::ERROR)).child(e.clone())),
            );
        }
        col.child(editor).into_any_element()
    }

    fn render_rows_table(&self, calc: &LayoutCalc, cx: &mut Context<Self>) -> AnyElement {
        let muted = c(pal::FG_MUTED);
        let max = unattend::max_extra(diskinfo::is_uefi());
        let header = h_stack()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(10.)).flex_none())
            .child(div().w(px(150.)).flex_none().text_size(px(12.)).text_color(muted).child("卷标"))
            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(muted).child("盘符"))
            .child(div().flex_1().text_size(px(12.)).text_color(muted).child("大小"))
            .child(div().w(px(28.)).flex_none());
        let mut table = v_stack().gap(px(6.)).child(header);

        // 固定的 C: 行
        table = table.child(
            h_stack()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .child(div().w(px(10.)).h(px(10.)).flex_none().rounded(px(2.)).bg(c(pal::ACCENT)))
                .child(div().w(px(150.)).flex_none().text_color(c(pal::FG)).child("Windows（系统）"))
                .child(div().w(px(84.)).flex_none().child(chip("C:", pal::FG_BRIGHT, pal::ACCENT)))
                .child(div().flex_1().text_color(c(pal::FG)).child(if self.re.size_mode == SizeMode::Full {
                    "占满剩余空间（扣除 Recovery 1 GB 与 64 MB 尾余量）".to_string()
                } else {
                    format!("{} GB（由上方滑块设置）", self.re.sys_gb as u64)
                }))
                .child(div().w(px(28.)).flex_none()),
        );

        let n = self.re.rows.len();
        for (i, (row, out)) in self.re.rows.iter().zip(calc.rows.iter()).enumerate() {
            let is_last = i + 1 == n;
            let id = row.id;
            let size_el: AnyElement = if row.fill {
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .bg(c(pal::SUCCESS_TINT))
                    .rounded(px(4.))
                    .text_color(c(pal::SUCCESS))
                    .child(format!("占满剩余 · {} GB", out.size_mb / 1024))
                    .into_any_element()
            } else {
                h_stack()
                    .items_center()
                    .gap(px(6.))
                    .child(div().w(px(90.)).child(text_field(&row.size, cx).placeholder("GB").full_width(true)))
                    .child(div().text_size(px(12.)).text_color(muted).child("GB"))
                    .into_any_element()
            };
            let mut right = h_stack().flex_1().items_center().gap(px(8.)).child(div().flex_1().child(size_el));
            if is_last {
                let on = row.fill;
                right = right.child(
                    div()
                        .id(("pfill", id))
                        .px(px(8.))
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .bg(if on { c(pal::SELECTED_ACTIVE) } else { c(pal::SURFACE) })
                        .border_1()
                        .border_color(if on { c(pal::ACCENT) } else { c(pal::BORDER) })
                        .text_color(c(if on { pal::FG_BRIGHT } else { pal::FG }))
                        .hover(|s| s.bg(c(pal::HOVER)))
                        .child("占满剩余")
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_fill(id, cx))),
                );
            }
            let color = PART_COLORS[i % PART_COLORS.len()];
            table = table.child(
                v_stack()
                    .gap(px(3.))
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(8.))
                            .child(div().w(px(10.)).h(px(10.)).flex_none().rounded(px(2.)).bg(c(color)))
                            .child(div().w(px(150.)).flex_none().child(text_field(&row.label, cx).placeholder("卷标").full_width(true)))
                            .child(div().w(px(84.)).flex_none().child(row.letter_select.clone()))
                            .child(right)
                            .child(
                                div()
                                    .id(("pdel", id))
                                    .w(px(28.))
                                    .h(px(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(pal::DANGER_TINT)))
                                    .child(icon(Icons::cross_2(), 13., pal::FG_MUTED))
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_row(id, cx))),
                            ),
                    )
                    .children(out.err.as_ref().map(|e| div().pl(px(18.)).text_size(px(11.)).text_color(c(pal::ERROR)).child(e.clone()))),
            );
        }

        let can_add = n < max
            && match self.re.rows.last() {
                // 末行是“占满剩余”：至少还能再对半拆出 1GB
                Some(l) if l.fill => calc.rows.last().is_some_and(|o| o.size_mb >= 2 * 1024),
                _ => calc.free >= unattend::MIN_DATA_MB,
            };
        let hint = if n >= max {
            format!("已达到新分区数量上限（{max} 个）")
        } else if !can_add {
            "没有足够的剩余空间可再添加分区".to_string()
        } else {
            format!("还可添加 {} 个分区 · 未分配 {} GB", max - n, calc.free / 1024)
        };
        table
            .child(
                h_stack().items_center().gap_3().pt(px(4.)).child(
                    button("add-part", "＋ 添加分区").disabled(!can_add).on_click(cx.listener(|this, _, _, cx| this.add_row(cx))),
                ).child(div().text_size(px(12.)).text_color(muted).child(hint)),
            )
            .into_any_element()
    }

    fn render_preview(&self, calc: &LayoutCalc, uefi: bool) -> AnyElement {
        let mb = 1024 * 1024u64;
        let mut parts: Vec<(u64, u32)> = Vec::new();
        let mut legend: Vec<(u32, String)> = Vec::new();
        if uefi {
            parts.push((unattend::EFI_MB * mb, 0x6B4FA8));
            parts.push((unattend::MSR_MB * mb, 0x7C8591));
            legend.push((0x6B4FA8, format!("EFI {} MB", unattend::EFI_MB)));
            legend.push((0x7C8591, format!("MSR {} MB", unattend::MSR_MB)));
        } else {
            parts.push((unattend::RESERVED_MB * mb, 0x7C8591));
            legend.push((0x7C8591, format!("系统保留 {} MB", unattend::RESERVED_MB)));
        }
        let sys_mb = calc.system.unwrap_or(
            calc.total
                .saturating_sub(calc.overhead + unattend::RECOVERY_MB + unattend::TAIL_MARGIN_MB),
        );
        parts.push((sys_mb.saturating_mul(mb), pal::ACCENT));
        legend.push((pal::ACCENT, format!("C: 系统 {} GB", sys_mb / 1024)));
        for (i, (r, o)) in self.re.rows.iter().zip(calc.rows.iter()).enumerate() {
            if o.err.is_some() || o.size_mb == 0 {
                continue;
            }
            let color = PART_COLORS[i % PART_COLORS.len()];
            parts.push((o.size_mb.saturating_mul(mb), color));
            legend.push((color, format!("{}: {} GB", r.letter, o.size_mb / 1024)));
        }
        parts.push((unattend::RECOVERY_MB.saturating_mul(mb), 0xB5651D));
        legend.push((0xB5651D, format!("恢复分区 {} GB", unattend::RECOVERY_MB / 1024)));
        if calc.system.is_some() && calc.free >= 1024 {
            legend.push((0xD9DEE5, format!("未分配 {} GB", calc.free / 1024)));
        }
        let legend_row = h_stack().flex_wrap().gap_x(px(16.)).gap_y(px(4.)).children(legend.into_iter().map(|(color, text)| {
            h_stack()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(10.)).h(px(10.)).flex_none().rounded(px(2.)).bg(c(color)))
                .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(text))
        }));
        v_stack().gap(px(8.)).child(partition_bar(&parts, calc.total * mb)).child(legend_row).into_any_element()
    }
}

/// 新分区的配色循环。
pub(super) const PART_COLORS: [u32; 6] = [0x1F8A5B, 0xB5892E, 0x2F6FB0, 0xA45BA0, 0x2E8B8B, 0xB86B3A];

#[cfg(test)]
mod tests {
    use super::*;

    fn r(fill: bool, size: &str, letter: char) -> RowInput {
        RowInput { fill, size_text: size.into(), letter }
    }

    #[test]
    fn fills_rest_after_fixed_rows() {
        let (outs, free, err) = compute_rows(500 * 1024, &[r(false, "100", 'D'), r(false, "50", 'E'), r(true, "", 'F')]);
        assert!(err.is_none());
        assert_eq!(outs[0].size_mb, 100 * 1024);
        assert_eq!(outs[2].size_mb, 350 * 1024);
        assert_eq!(free, 0);
    }

    #[test]
    fn leftover_is_unallocated_without_fill() {
        let (_, free, err) = compute_rows(500 * 1024, &[r(false, "100", 'D'), r(false, "100", 'E')]);
        assert!(err.is_none());
        assert_eq!(free, 300 * 1024);
    }

    #[test]
    fn detects_overflow_duplicates_and_bad_input() {
        let (_, _, e) = compute_rows(100 * 1024, &[r(false, "80", 'D'), r(false, "40", 'E')]);
        assert!(e.unwrap().contains("超出"));
        let (_, _, e) = compute_rows(500 * 1024, &[r(false, "10", 'D'), r(false, "10", 'D')]);
        assert!(e.unwrap().contains("重复"));
        let (_, _, e) = compute_rows(500 * 1024, &[r(false, "abc", 'D')]);
        assert!(e.unwrap().contains("请输入"));
        let (_, _, e) = compute_rows(500 * 1024, &[r(true, "", 'D'), r(false, "10", 'E')]);
        assert!(e.unwrap().contains("只有最后一个"));
        let (_, _, e) = compute_rows(100 * 1024, &[r(false, "100", 'D'), r(true, "", 'E')]);
        assert!(e.is_some(), "no room for the fill row");
    }

    #[test]
    fn parses_gb_text() {
        assert_eq!(parse_gb("100"), Some(100 * 1024));
        assert_eq!(parse_gb(" 1.5 GB "), Some(1536));
        assert_eq!(parse_gb(""), None);
        assert_eq!(parse_gb("-3"), None);
    }
}
