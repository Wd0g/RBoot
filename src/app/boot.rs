//! 页面一：制作 Windows 启动盘。

use gpui::{AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px};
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
    pub(crate) fn render_boot_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.usb_list(cx);
        let safety = |text: &str| {
            h_stack()
                .items_center()
                .gap(px(6.))
                .child(icon(Icons::check(), 12., pal::SUCCESS))
                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(text.to_string()))
        };
        let footer = v_stack()
            .gap(px(6.))
            .p(px(16.))
            .border_t_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(section_label("安全防护"))
            .child(safety("自动排除系统盘与本程序所在盘"))
            .child(safety("写入前锁定并卸载所有卷"))
            .child(safety("写入前二次核对设备身份"))
            .child(safety("操作前必须手动确认"));
        let tool = icon_button("refresh", Icons::reload()).on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx)));
        self.sidebar_frame("USB 设备", tool.into_any_element(), list, footer.into_any_element()).into_any_element()
    }

    /// 启动盘 / 一键重装共用的 USB 设备列表。
    pub(crate) fn usb_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = v_stack().gap(px(2.)).px(px(8.));
        if self.disks.is_empty() {
            list = list.child(self.empty_devices("未检测到 USB 存储设备", "插入 U 盘后会自动识别；系统盘与内置硬盘不会出现在这里。"));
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
                    this.refresh_existing();
                    cx.notify();
                },
                cx,
            ));
        }
        list.into_any_element()
    }

    fn boot_missing(&self) -> Option<&'static str> {
        if let Some(m) = self.image_missing() {
            return Some(m);
        }
        if self.selected_disk_info().is_none() {
            return Some("请在左侧选择目标 U 盘");
        }
        None
    }

    pub(crate) fn render_boot_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let step1 = self.render_image_step(1, cx);

        let mut options = Self::panel().gap(px(14.)).child(
            h_stack()
                .gap_4()
                .child(v_stack().flex_1().gap(px(6.)).child(field_label("分区方案")).child(div().child(self.scheme_group.clone())))
                .child(
                    v_stack()
                        .w(px(220.))
                        .flex_none()
                        .gap(px(6.))
                        .child(field_label("卷标（最多 11 个英文字符）"))
                        .child(text_field(&self.label_input, cx).full_width(true)),
                ),
        );
        let bios_row: AnyElement = if self.scheme == Scheme::Mbr {
            self.legacy_bios.clone().into_any_element()
        } else {
            div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("GPT 方案仅支持 UEFI 启动，不写入 Legacy BIOS 引导码。").into_any_element()
        };
        options = options.child(
            h_stack().items_center().justify_between().gap_4().child(bios_row).child(
                h_stack().items_center().gap(px(8.)).flex_none().child(chip("FAT32", pal::FG_BRIGHT, pal::ACCENT)).child(
                    div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("大于 4GB 的 install.wim 自动拆分"),
                ),
            ),
        );
        let step2 = v_stack().gap(px(10.)).child(step_header(2, "写入选项", None)).child(options);

        let mut col = v_stack().gap(px(18.)).p(px(22.)).child(
            v_stack()
                .gap(px(4.))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child("制作 Windows 启动盘"))
                .child(div().text_color(c(pal::FG_MUTED)).child("选择镜像与目标 U 盘，确认后一键写入。支持 UEFI 与 Legacy BIOS 启动。")),
        );
        if !self.elevated {
            col = col.child(self.admin_warning());
        }
        if let Some(b) = self.protection_banner() {
            col = col.child(b);
        }
        self.scroll_wrap(col.child(step1).child(step2))
    }

    /// 受保护磁盘判定失败时的红色提示：此时所有磁盘都按“受保护”处理，任何写入都会被拒绝。
    pub(crate) fn protection_banner(&self) -> Option<gpui::Div> {
        let e = usb::protection_error()?;
        Some(
            h_stack()
                .items_start()
                .gap_2()
                .p(px(10.))
                .border_l_2()
                .border_color(c(pal::ERROR))
                .bg(c(0x3a1a17))
                .child(div().pt(px(1.)).child(icon(Icons::lock_closed(), 14., pal::ERROR)))
                .child(div().flex_1().min_w_0().text_size(px(12.)).child(format!("安全保护已启动（fail-closed）：{e}。为防止误操作，所有写入功能已被禁用。"))),
        )
    }

    pub(crate) fn admin_warning(&self) -> gpui::Div {
        h_stack()
            .items_center()
            .gap_2()
            .p(px(10.))
            .border_l_2()
            .border_color(c(pal::WARNING))
            .bg(c(0x352a05))
            .child(icon(Icons::exclamation_triangle(), 14., pal::WARNING))
            .child("当前未以管理员身份运行，写入磁盘将会失败。请右键“以管理员身份运行”。")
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
                    if let Some(w) = f.warnings.first() {
                        msg.push_str(&format!("\n注意：{w}"));
                    }
                    self.banner(Icons::check_circled(), pal::SUCCESS, "制作完成", &msg)
                }
                Some(Err(e)) => self.banner(Icons::cross_circled(), pal::ERROR, "制作失败", e),
                None => match missing {
                    Some(m) => self.banner(Icons::info_circled(), pal::INFO, "准备就绪前还差一步", m),
                    None => {
                        let dev = self.selected_disk_info().map(|d| format!("{} {}", d.vendor, d.product)).unwrap_or_default();
                        v_stack()
                            .gap(px(2.))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("即将写入"))
                            .child(div().truncate().text_color(c(pal::FG_BRIGHT)).child(format!("{}  →  {}", self.image_summary(), dev.trim())))
                            .into_any_element()
                    }
                },
            }
        };
        let hero = hero_button("start", "一键制作启动盘", Icons::lightning_bolt(), missing.is_none()).on_click(cx.listener(|this, _, window, cx| {
            if this.boot_missing().is_none() {
                this.ask_confirm_boot(window, cx);
            }
        }));
        self.action_bar(left, hero)
    }

    fn build_boot_plan(&self, cx: &gpui::App) -> Result<Plan, String> {
        let disk = self.selected_disk_info().cloned().ok_or("请先选择目标 U 盘")?;
        if disk.size < usb::MIN_DISK_BYTES {
            return Err(format!("U 盘容量过小（{}），至少需要 8GB 左右。", human_size(disk.size)));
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
        let desc = format!(
            "目标：{}\n该 U 盘上的所有分区和数据将被永久删除，且无法恢复。请确认这就是你要制作启动盘的 U 盘。",
            plan.disk.display_name()
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-write")
                    .confirm("清除 U 盘并开始制作？", desc)
                    .confirm_label("清除并开始")
                    .cancel_label("取消")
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
