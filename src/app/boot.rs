//! 页面：制作 Windows 启动盘（单列向导：目标 U 盘 → Windows 镜像 → 写入选项 → 决策栏）。

use gpui::{AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px};
use gpuikit::elements::button::button;
use gpuikit::elements::dialog::{DialogState, dialog};
use gpuikit::elements::text_field::text_field;
use gpuikit::icons::Icons;
use gpuikit::layout::{h_stack, v_stack};

use super::{JobKind, RBoot};
use crate::disk::Scheme;
use crate::pipeline::{self, Plan};
use crate::theme::{c, pal};
use crate::usb::{self, human_size};
use crate::widgets::*;

impl RBoot {
    /// 启动盘 / 一键重装共用的 USB 设备单选列表。
    pub(crate) fn usb_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = v_stack().gap(px(4.)).w_full();
        if self.disks.is_empty() {
            list = list.child(self.empty_devices("未检测到 U 盘", "插入 U 盘后会自动识别；系统盘与内置硬盘不会出现在这里。"));
        }
        for d in &self.disks {
            let no = d.number;
            let selected = self.selected_disk == Some(no);
            list = list.child(self.device_row(
                "device",
                d,
                selected,
                false,
                None,
                None,
                move |this, cx| {
                    this.selected_disk = Some(no);
                    this.last_result = None;
                    this.form_error = None;
                    this.refresh_existing();
                    cx.notify();
                },
                cx,
            ));
        }
        list.into_any_element()
    }

    fn boot_missing(&self) -> Option<&'static str> {
        if !self.elevated {
            return Some("管理员权限");
        }
        if usb::protection_error().is_some() {
            return Some("写入已禁用（无法确认受保护磁盘）");
        }
        if self.selected_disk_info().is_none() {
            return Some("选择目标 U 盘");
        }
        if let Some(m) = self.image_missing() {
            return Some(m);
        }
        None
    }

    pub(crate) fn render_boot_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = v_stack().gap(px(20.)).child(page_header("制作启动盘", "把 Windows ISO 写入 U 盘，做成可启动安装盘。"));
        if let Some(n) = self.write_notice(cx) {
            col = col.child(n);
        }

        let target = v_stack()
            .gap(px(8.))
            .child(
                h_stack()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(step_header(1, "目标 U 盘", None))
                    .child(button("boot-refresh", "刷新").on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx)))),
            )
            .child(Self::panel().p(px(6.)).gap(px(0.)).child(self.usb_list(cx)));

        let image = self.render_image_step(2, cx);

        let options = Self::panel()
            .gap(px(14.))
            .child(
                h_stack()
                    .gap(px(16.))
                    .child(
                        v_stack()
                            .flex_1()
                            .gap(px(6.))
                            .child(field_label("分区方案"))
                            .child(div().child(self.scheme_group.clone())),
                    )
                    .child(
                        v_stack()
                            .w(px(220.))
                            .flex_none()
                            .gap(px(6.))
                            .child(field_label("卷标（最多 11 个字符）"))
                            .child(text_field(&self.label_input, cx).full_width(true)),
                    ),
            )
            .children((self.scheme == Scheme::Mbr).then(|| self.legacy_bios.clone()));
        let options = v_stack().gap(px(8.)).child(step_header(3, "写入选项", None)).child(options);

        col = col.child(target).child(image).child(options);
        self.scroll_wrap(col)
    }

    pub(crate) fn render_boot_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = self.render_progress_panel(cx) {
            return p;
        }
        let missing = self.boot_missing();
        let left: AnyElement = if let Some(e) = &self.form_error {
            self.banner(Icons::cross_circled(), pal::ERROR, "无法开始", e)
        } else {
            match &self.last_result {
                Some(Ok(f)) => {
                    let mut msg = format!("已写入 {}。重启并从该 U 盘启动即可安装 Windows。", f.drive);
                    for w in &f.warnings {
                        msg.push_str(&format!(" 注意：{w}"));
                    }
                    self.banner(Icons::check_circled(), pal::SUCCESS, "制作完成", &msg)
                }
                Some(Err(e)) if Self::is_cancel_error(e) => {
                    self.banner(Icons::info_circled(), pal::WARNING, "已取消", "已取消本次制作；U 盘内容可能不完整，请重新制作。")
                }
                Some(Err(e)) => self.banner(Icons::cross_circled(), pal::ERROR, "制作失败", e),
                None => match missing {
                    Some(m) => v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("还差"))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(m.to_string()))
                        .into_any_element(),
                    None => {
                        let dev = self.selected_disk_info().map(Self::disk_identity).unwrap_or_default();
                        let scheme = if self.scheme == Scheme::Mbr { "MBR" } else { "GPT" };
                        v_stack()
                            .gap(px(2.))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将清空"))
                            .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(dev))
                            .child(div().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!("写入 {} · {scheme} · FAT32", self.image_summary())))
                            .into_any_element()
                    }
                },
            }
        };
        let hero = hero_button("start", "清空并制作启动盘", Icons::lightning_bolt(), missing.is_none()).on_click(cx.listener(|this, _, window, cx| {
            if this.boot_missing().is_none() {
                this.ask_confirm_boot(window, cx);
            }
        }));
        self.action_bar(left, hero)
    }

    fn build_boot_plan(&self, cx: &gpui::App) -> Result<Plan, String> {
        let disk = self.selected_disk_info().cloned().ok_or("请先选择目标 U 盘")?;
        if disk.size < usb::MIN_DISK_BYTES {
            return Err(format!("U 盘容量过小（{}），至少需要 8GB；Windows 11 较新镜像通常需要 16GB。", human_size(disk.size)));
        }
        let source = self.build_source()?;
        let label = {
            let l = crate::fat32::sanitize_label(self.label_input.read(cx).content());
            if l.is_empty() { "WINDOWS_USB".to_string() } else { l }
        };
        Ok(Plan {
            source,
            expected_sha256: self.expected_sha(cx)?,
            disk,
            scheme: self.scheme,
            label,
            legacy_bios: self.scheme == Scheme::Mbr && self.legacy_bios.read(cx).is_checked(),
            unattend: None,
        })
    }

    pub(crate) fn ask_confirm_boot(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.form_error = None;
        self.last_result = None;
        let plan = match self.build_boot_plan(cx) {
            Ok(p) => p,
            Err(e) => {
                self.form_error = Some(e);
                cx.notify();
                return;
            }
        };
        let weak = cx.entity().downgrade();
        let scheme = if plan.scheme == Scheme::Mbr { "MBR" } else { "GPT" };
        let desc = format!(
            "目标：{}\n写入：{}\n格式：{scheme} · FAT32\n该 U 盘上的所有数据将被永久删除，无法恢复。\n其它磁盘不受影响。",
            Self::disk_identity(&plan.disk),
            self.image_summary()
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-write")
                    .confirm("清空 U 盘并制作启动盘？", desc)
                    .confirm_label("清空并制作")
                    .cancel_label("取消")
                    .destructive(true)
                    .on_confirm(move |_w, cx| {
                        let plan = plan.clone();
                        weak.update(cx, |app, cx| app.start_job(JobKind::Boot, cx, move |sh| pipeline::run(plan, sh))).ok();
                    }),
            )
        });
        dlg.update(cx, |d, cx| d.open(window, cx));
        self.confirm = Some(dlg);
        cx.notify();
    }
}
