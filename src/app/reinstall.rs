//! 页面二：一键全盘格式化重装（unattend_gen + reboot_hijack）。
//!
//! 流程：① 选镜像与 U 盘 → ② 制作“重装 U 盘”（含 autounattend.xml 与 WinPE 守卫脚本；此阶段不动系统盘）
//!       → ③ 用户明确确认后：写入一次性 UEFI 启动项并倒计时重启 → U 盘引导 → 守卫核对磁盘身份 → 清盘重装。
//! 页面分为三个标签：镜像 / 磁盘与分区 / 系统设置（分区编辑器见 `layout_editor.rs`）。

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Subscription,
    Window, div, prelude::*, px,
};
use gpuikit::elements::checkbox::{Checkbox, checkbox};
use gpuikit::elements::button::button;
use gpuikit::elements::dialog::{DialogState, dialog};
use gpuikit::elements::select::{SelectState, select};
use gpuikit::elements::slider::{Slider, SliderChanged, slider};
use gpuikit::elements::text_field::text_field;
use gpuikit::elements::toggle_group::{ToggleGroup, ToggleGroupChanged, toggle_group, toggle_option};
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use super::layout_editor::PartRow;
use super::{JobKind, RBoot};
use crate::disk::Scheme;
use crate::diskinfo::{self, SystemDisk};
use crate::pipeline::{self, Plan};
use crate::reboot;
use crate::theme::{c, pal};
use crate::unattend::{self, Edition, UnattendConfig};
use crate::usb::{self, human_size};
use crate::writer::{self, ExistingUsb, InjectOptions};
use crate::widgets::*;

const LANGS: [(&str, &str); 4] = [("zh-CN", "简体中文 (zh-CN)"), ("zh-TW", "繁體中文 (zh-TW)"), ("en-US", "English (en-US)"), ("ja-JP", "日本語 (ja-JP)")];
const COUNTDOWN_SECS: u64 = 20;

/// UEFI 自动引导要求该卷是 FAT 且含 \EFI\BOOT\boot*.efi；否则只能手动选 U 盘启动。
fn auto_boot_ready(drive: &str) -> bool {
    diskinfo::is_uefi()
        && diskinfo::volume_fs(drive).is_some_and(|fs| fs.to_ascii_uppercase().starts_with("FAT"))
        && writer::has_efi_boot(Path::new(drive))
}

pub(super) struct Ready {
    pub drive: String,
    pub usb_name: String,
    /// 制作/写入时选中的 U 盘快照（序列号/容量/总线/磁盘号）；重启前复核，防止换盘。
    pub usb: Option<crate::usb::UsbDisk>,
    pub sys_no: u32,
    pub sys_id: String,
    pub sys_name: String,
    /// 重装后的分区方案（用于最终确认框）
    pub layout_text: String,
    /// 制作时的设置指纹：之后设置若被修改，说明 U 盘上的应答文件已过期
    pub fingerprint: String,
    /// 制作完成时记录的警告（例如 Legacy BIOS 引导码写入失败、已有盘不支持 UEFI 自动引导）
    pub warnings: Vec<String>,
    /// 主板 UEFI 且 U 盘为 FAT 并含 \EFI\BOOT\boot*.efi 时才自动写 BootNext
    pub auto_boot: bool,
}

pub(crate) enum RebootPhase {
    Idle,
    Counting { ends: Instant, slot: Option<u16>, watcher: Option<reboot::CommitWatcher>, drive: String },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SizeMode {
    /// 系统分区占满整盘
    Full,
    /// 自定义系统分区大小，并可添加任意多个新分区
    Custom,
}

/// 重装 U 盘的来源：新制作（清空 U 盘）或沿用已有的 Windows 启动盘（仅注入应答文件）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UsbSource {
    New,
    Existing,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReTab {
    Image,
    Layout,
    Settings,
}

pub(super) struct ReinstallState {
    pub tab: ReTab,
    pub use_existing: bool,
    pub usb_group: Entity<ToggleGroup<UsbSource>>,
    pub existing: Option<ExistingUsb>,
    pub edition_select: Entity<SelectState<usize>>,
    pub edition_idx: usize,
    /// 当前运行系统的 EditionID（用于默认选中同版本并提示激活风险）
    pub current_edition: Option<String>,
    pub lang_select: Entity<SelectState<usize>>,
    pub lang_idx: usize,
    pub user: Entity<InputState>,
    pub pass: Entity<InputState>,
    pub pc: Entity<InputState>,
    pub bypass: Entity<Checkbox>,
    pub skipnet: Entity<Checkbox>,
    pub hide_arrow: Entity<Checkbox>,
    pub show_ext: Entity<Checkbox>,
    pub ack: Entity<Checkbox>,
    // 新分区方案
    pub size_group: Entity<ToggleGroup<SizeMode>>,
    pub size_mode: SizeMode,
    pub sys_gb: f32,
    pub slider: Option<Entity<Slider>>,
    pub slider_sub: Option<Subscription>,
    /// D–Z 中没有被其它磁盘占用的盘符
    pub free_letters: Vec<char>,
    pub rows: Vec<PartRow>,
    pub next_row_id: usize,
    pub sys: Option<Result<SystemDisk, String>>,
    pub ready: Option<Ready>,
    pub reboot: RebootPhase,
}

impl ReinstallState {
    pub(super) fn new(cx: &mut Context<RBoot>, subs: &mut Vec<Subscription>) -> Self {
        let weak = cx.entity().downgrade();
        let w1 = weak.clone();
        let options: Vec<(usize, String)> = Edition::ALL.iter().enumerate().map(|(i, e)| (i, e.label().to_string())).collect();
        let current_edition = diskinfo::current_edition_id();
        let default_edition = current_edition.as_deref().and_then(Edition::from_edition_id).and_then(|e| Edition::ALL.iter().position(|x| *x == e)).unwrap_or(0);
        let edition_select = cx.new(|_| {
            SelectState::new(select("edition", "Windows 版本", options).selected(default_edition).full_width(true).on_change(move |v, _w, cx| {
                w1.update(cx, |this, cx| {
                    this.re.edition_idx = v;
                    cx.notify();
                })
                .ok();
            }))
        });
        let sys_lang = diskinfo::default_ui_language().to_ascii_lowercase();
        let lang_idx = LANGS.iter().position(|(c, _)| c.eq_ignore_ascii_case(&sys_lang)).unwrap_or(if sys_lang.starts_with("zh") { 0 } else { 2 });
        let lang_options: Vec<(usize, String)> = LANGS.iter().enumerate().map(|(i, (_, n))| (i, n.to_string())).collect();
        let w2 = weak;
        let lang_select = cx.new(|_| {
            SelectState::new(select("re-lang", "系统语言", lang_options).selected(lang_idx).full_width(true).on_change(move |v, _w, cx| {
                w2.update(cx, |this, cx| {
                    this.re.lang_idx = v;
                    cx.notify();
                })
                .ok();
            }))
        });
        let user = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            s.set_content("User", cx);
            s
        });
        let pass = cx.new(InputState::new_singleline);
        let pc = cx.new(InputState::new_singleline);
        let bypass = cx.new(|_| checkbox("re-bypass", true).label("绕过 Win11 的 TPM / 安全启动 / CPU 检查"));
        let skipnet = cx.new(|_| checkbox("re-skipnet", true).label("跳过联网与微软账户（本地账户）"));
        let hide_arrow = cx.new(|_| checkbox("re-hide-arrow", false).label("删除桌面快捷方式左下角的小箭头"));
        let show_ext = cx.new(|_| checkbox("re-show-ext", false).label("显示文件扩展名与隐藏文件"));
        let ack = cx.new(|_| checkbox("re-ack", false));

        let size_group = cx.new(|_| {
            toggle_group("re-size-mode", vec![toggle_option(SizeMode::Full, "整块盘只留 C:"), toggle_option(SizeMode::Custom, "分一个 D: 存数据")])
                .selected_value(SizeMode::Full)
        });
        subs.push(cx.subscribe(&size_group, |this, _, ev: &ToggleGroupChanged<SizeMode>, cx| {
            if let Some(m) = ev.selected.first() {
                this.re.size_mode = *m;
                // 首次进入自定义模式时给出一个“占满剩余”的数据分区作为起点
                if *m == SizeMode::Custom && this.re.rows.is_empty() {
                    if let Some(row) = this.make_row("Data", None, true, cx) {
                        this.re.rows.push(row);
                    }
                }
                cx.notify();
            }
        }));
        let usb_group = cx.new(|_| {
            toggle_group("re-usb-src", vec![toggle_option(UsbSource::New, "新做一个（会清空 U 盘）"), toggle_option(UsbSource::Existing, "使用已有启动盘（不清空）")])
                .selected_value(UsbSource::New)
        });
        subs.push(cx.subscribe(&usb_group, |this, _, ev: &ToggleGroupChanged<UsbSource>, cx| {
            if let Some(s) = ev.selected.first() {
                this.re.use_existing = *s == UsbSource::Existing;
                this.refresh_existing();
                cx.notify();
            }
        }));
        ReinstallState {
            tab: ReTab::Image,
            use_existing: false,
            usb_group,
            existing: None,
            edition_select,
            edition_idx: default_edition,
            current_edition,
            lang_select,
            lang_idx,
            user,
            pass,
            pc,
            bypass,
            skipnet,
            hide_arrow,
            show_ext,
            ack,
            size_group,
            size_mode: SizeMode::Full,
            sys_gb: 100.0,
            slider: None,
            slider_sub: None,
            free_letters: ('D'..='Z').collect(),
            rows: Vec::new(),
            next_row_id: 1,
            sys: None,
            ready: None,
            reboot: RebootPhase::Idle,
        }
    }

    /// 重新读取系统盘，并据此重建大小滑块与可用盘符（范围依赖磁盘容量与当前已占用的盘符）。
    pub(super) fn refresh_system_disk(&mut self, cx: &mut Context<RBoot>) {
        self.sys = Some(diskinfo::system_disk());
        let Some(s) = self.sys_ok() else {
            self.slider = None;
            self.slider_sub = None;
            return;
        };
        let sys_no = s.disk.number;
        let disk_mb = s.disk.size / (1024 * 1024);
        let overhead = unattend::overhead_mb(diskinfo::is_uefi());
        let min_gb = (unattend::MIN_SYSTEM_MB / 1024) as f32;
        let max_gb = ((disk_mb.saturating_sub(overhead + unattend::RECOVERY_MB + unattend::TAIL_MARGIN_MB)) / 1024) as f32;
        if max_gb > min_gb {
            let value = if self.sys_gb >= min_gb && self.sys_gb <= max_gb { self.sys_gb } else { (max_gb / 2.0).round().clamp(min_gb, max_gb) };
            self.sys_gb = value;
            let sl = cx.new(|_| slider("re-size-slider", value, min_gb..=max_gb).step(1.0).show_value(false));
            self.slider_sub = Some(cx.subscribe(&sl, |this, _, ev: &SliderChanged, cx| {
                this.re.sys_gb = ev.value.round();
                cx.notify();
            }));
            self.slider = Some(sl);
        } else {
            self.slider = None;
            self.slider_sub = None;
        }
        // 可选盘符：D-Z 中没有被其它磁盘上的卷占用的
        self.free_letters = ('D'..='Z')
            .filter(|l| {
                let d = usb::letter_disks(*l);
                d.is_empty() || d.iter().all(|n| *n == sys_no)
            })
            .collect();
    }

    pub(super) fn sys_ok(&self) -> Option<&SystemDisk> {
        self.sys.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub(super) fn on_prepared(
        &mut self,
        drive: String,
        usb: Option<crate::usb::UsbDisk>,
        usb_name: Option<String>,
        layout_text: String,
        fingerprint: String,
        warnings: Vec<String>,
        cx: &mut Context<RBoot>,
    ) {
        // 不再在这里重读 system_disk：Ready 的基线必须是生成 cfg 时使用的快照，否则制作期间
        // 磁盘号/DiskID 变化会被新快照掩盖，导致守卫与重启前复核基准不一致。
        let sys_snapshot = self.sys_ok().map(|s| (s.disk.number, s.layout.disk_id.clone(), s.disk.display_name()));
        if let Some((sys_no, sys_id, sys_name)) = sys_snapshot {
            let auto_boot = auto_boot_ready(&drive);
            let mut warnings = warnings;
            if diskinfo::is_uefi() && !auto_boot {
                warnings.push("UEFI 下该 U 盘不是 FAT 或缺少 \\EFI\\BOOT 启动文件，无法自动设置一次性启动项；多数固件也无法从 NTFS 启动 Windows 安装介质，请先确认可手动引导。".into());
            }
            if !auto_boot {
                warnings.push("手动引导模式：重启后请立即在启动菜单中选择该 U 盘；若错过而进入原系统，请重新写入应答文件或删除 U 盘 rboot\\armed.flag 与 commit.flag 后再使用。".into());
            }
            self.ready = Some(Ready {
                drive,
                usb_name: usb_name.unwrap_or_default(),
                usb,
                sys_no,
                sys_id,
                sys_name,
                layout_text,
                fingerprint,
                warnings,
                auto_boot,
            });
        } else {
            self.ready = None;
        }
        self.reboot = RebootPhase::Idle;
        self.ack.update(cx, |a, cx| a.set_checked(false, cx));
    }

    #[cfg(debug_assertions)]
    pub(super) fn preview_ready(&mut self, layout_text: String, fingerprint: String) {
        self.sys = Some(diskinfo::system_disk());
        if let Some(s) = self.sys_ok() {
            self.ready = Some(Ready {
                drive: "F:\\".into(),
                usb_name: "VendorC ProductCode".into(),
                usb: None,
                sys_no: s.disk.number,
                sys_id: s.layout.disk_id.clone(),
                sys_name: s.disk.display_name(),
                layout_text,
                fingerprint,
                warnings: Vec::new(),
                auto_boot: false,
            });
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn set_custom_for_preview(&mut self, cx: &mut Context<RBoot>) {
        self.size_mode = SizeMode::Custom;
        self.size_group.update(cx, |g, cx| g.set_selected(vec![SizeMode::Custom], cx));
    }

    /// 返回 true 表示界面需要刷新（倒计时中）。
    pub(super) fn tick(&mut self) -> bool {
        let mut changed = false;
        let mut cleanup: Option<(Option<u16>, String)> = None;
        if let RebootPhase::Counting { ends, slot, watcher, drive } = &mut self.reboot {
            if Instant::now() >= *ends + Duration::from_secs(5) && !reboot::CommitWatcher::committed() {
                if let Some(mut w) = watcher.take() {
                    w.stop();
                }
                cleanup = Some((*slot, drive.clone()));
            }
        }
        if let Some((slot, drive)) = cleanup {
            let mut problems = Vec::new();
            if let Some(s) = slot {
                if let Err(e) = reboot::disarm(s) {
                    problems.push(e);
                }
            }
            if let Err(e) = writer::disarm_usb_tokens(&drive) {
                problems.push(e);
            }
            self.reboot = RebootPhase::Failed(if problems.is_empty() {
                "关机未发生或已被取消；已自动撤销启动项和 U 盘令牌。".into()
            } else {
                format!(
                    "关机未发生或已被取消，但撤销未完全成功：{}。请不要手动引导该 U 盘；请重新写入 U 盘，或删除 U 盘上的 rboot\\armed.flag 与 commit.flag。",
                    problems.join("；")
                )
            });
            changed = true;
        }
        changed || matches!(self.reboot, RebootPhase::Counting { .. })
    }
}

impl RBoot {
    /// 第一步（安装盘）还缺什么；只看内容，不带管理员/保护阻断（由页面顶部提示统一说明）。
    fn image_step_missing(&self) -> Option<&'static str> {
        if !self.elevated {
            return Some("管理员权限");
        }
        if usb::protection_error().is_some() {
            return Some("写入已禁用（无法确认受保护磁盘）");
        }
        if self.re.use_existing {
            if self.selected_disk_info().is_none() {
                return Some("选择已有的 Windows 启动 U 盘");
            }
            match &self.re.existing {
                Some(e) if e.ok => {}
                Some(_) => return Some("所选 U 盘不是可用的 Windows 安装盘"),
                None => return Some("正在检测所选 U 盘"),
            }
            if self.existing_edition_problem().is_some() {
                return Some("该启动盘中没有所选版本，请到“系统设置”更换");
            }
        } else {
            if self.selected_disk_info().is_none() {
                return Some("选择目标 U 盘");
            }
            if let Some(m) = self.image_missing() {
                return Some(m);
            }
        }
        None
    }

    fn image_step_ok(&self) -> bool {
        self.image_step_missing().is_none()
    }

    fn layout_step_ok(&self, cx: &gpui::App) -> bool {
        self.re.sys_ok().is_some() && self.layout_calc(cx).is_some_and(|c| c.error.is_none())
    }

    /// 三步向导的步骤条（不可点击；用底部“上一步/下一步”前进）。
    fn re_step_bar(&self, _cx: &mut Context<Self>) -> Div {
        let idx = match self.re.tab {
            ReTab::Image => 1usize,
            ReTab::Layout => 2,
            ReTab::Settings => 3,
        };
        let item = |n: usize, label: &'static str| {
            let done = n < idx;
            let current = n == idx;
            let (bg, fg, border) = if current {
                (pal::ACCENT, pal::ON_ACCENT, pal::ACCENT)
            } else if done {
                (pal::SUCCESS_TINT, pal::SUCCESS, pal::SUCCESS_BORDER)
            } else {
                (pal::SURFACE, pal::FG_MUTED, pal::BORDER)
            };
            h_stack()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(22.))
                        .h(px(22.))
                        .flex_none()
                        .rounded(px(11.))
                        .bg(c(bg))
                        .border_1()
                        .border_color(c(border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(fg))
                        .child(if done { "✓".to_string() } else { n.to_string() }),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(c(if current { pal::FG } else if done { pal::FG_MUTED } else { pal::FG_DISABLED }))
                        .child(label),
                )
        };
        let line = |done: bool| div().flex_1().h(px(1.)).bg(c(if done { pal::SUCCESS_BORDER } else { pal::BORDER_SOFT }));
        h_stack()
            .w_full()
            .items_center()
            .gap(px(10.))
            .child(item(1, "安装盘"))
            .child(line(idx > 1))
            .child(item(2, "磁盘与分区"))
            .child(line(idx > 2))
            .child(item(3, "系统设置"))
    }

    /// 影响应答文件内容的全部设置的指纹。
    pub(crate) fn settings_fingerprint(&self, cx: &gpui::App) -> String {
        let layout = match self.re.size_mode {
            SizeMode::Full => format!("full|{}", self.re.sys_gb),
            SizeMode::Custom => {
                let mut s = format!("custom|{}", self.re.sys_gb);
                for r in &self.re.rows {
                    s.push_str(&format!(
                        "|{}:{}:{}:{}",
                        r.letter,
                        r.fill,
                        r.size.read(cx).content(),
                        r.label.read(cx).content()
                    ));
                }
                s
            }
        };
        let source = format!(
            "L|{}|{}",
            self.iso_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            self.iso_size.unwrap_or(0)
        );
        let sys = match &self.re.sys {
            Some(Ok(s)) => format!(
                "{}|{}|{}|{}",
                s.disk.number,
                s.layout.disk_id,
                s.disk.size,
                self.re.current_edition.as_deref().unwrap_or_default()
            ),
            Some(Err(_)) => "err".to_string(),
            None => "none".to_string(),
        };
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.re.edition_idx,
            self.re.lang_idx,
            self.re.user.read(cx).content(),
            self.re.pass.read(cx).content(),
            self.re.pc.read(cx).content(),
            self.re.bypass.read(cx).is_checked(),
            self.re.skipnet.read(cx).is_checked(),
            self.re.hide_arrow.read(cx).is_checked(),
            self.re.show_ext.read(cx).is_checked(),
            layout,
            source,
            sys,
            format!("{}|{}", diskinfo::is_uefi(), diskinfo::default_timezone()),
            self.selected_disk.map(|n| n.to_string()).unwrap_or_default()
        )
    }

    fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = |label: &str, body: AnyElement| v_stack().flex_1().gap(px(6.)).child(field_label(label.to_string())).child(body);
        let mismatch = self.re.current_edition.as_ref().and_then(|cur| {
            let selected = Edition::ALL[self.re.edition_idx];
            let exact = selected.edition_ids().iter().any(|id| id.eq_ignore_ascii_case(cur));
            if exact {
                None
            } else {
                let same = Edition::from_edition_id(cur) == Some(selected);
                Some(if same {
                    format!("当前系统是 {cur}（Home 子版本）；镜像若不含该子版本，重装后可能需要重新激活。")
                } else {
                    format!("当前系统是 {cur}；所选版本不同，重装后可能需要重新激活。")
                })
            }
        });
        Self::panel()
            .gap(px(14.))
            .child(
                h_stack()
                    .gap_4()
                    .child(field("Windows 版本", self.re.edition_select.clone().into_any_element()))
                    .child(field("系统语言 / 输入法", self.re.lang_select.clone().into_any_element())),
            )
            .children(mismatch.map(|m| div().text_size(px(12.)).text_color(c(pal::WARNING)).child(m)))
            .child(
                h_stack()
                    .gap_4()
                    .child(field("本地账户用户名", text_field(&self.re.user, cx).full_width(true).into_any_element()))
                    .child(field("密码（留空则不自动登录）", text_field(&self.re.pass, cx).full_width(true).into_any_element()))
                    .child(field("计算机名（留空自动生成）", text_field(&self.re.pc, cx).placeholder("例如 MY-PC").full_width(true).into_any_element())),
            )
            .child(h_stack().gap_6().child(self.re.bypass.clone()).child(self.re.skipnet.clone()))
            .child(div().h(px(1.)).w_full().bg(c(pal::BORDER_SOFT)))
            .child(
                v_stack()
                    .gap(px(8.))
                    .child(field_label("系统外观（可选，安装完成后生效）"))
                    .child(h_stack().gap_6().child(self.re.hide_arrow.clone()).child(self.re.show_ext.clone())),
            )
            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("密码会以明文写入 U 盘；安装成功后会由首次登录清理。"))
            .into_any_element()
    }

    pub(crate) fn render_reinstall_content(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(r) = &self.re.ready {
            return self.render_ready_content(r, cx);
        }
        let mut col = v_stack()
            .gap(px(20.))
            .child(page_header("一键重装", "两步：先制作重装 U 盘（不动系统盘）；重启确认后才清空系统盘并安装。"));
        if let Some(n) = self.write_notice(cx) {
            col = col.child(n);
        }

        let sys_line = match &self.re.sys {
            Some(Ok(s)) => format!("{}（含所有分区）", Self::disk_identity(&s.disk)),
            Some(Err(_)) if !self.elevated => "无法确认系统盘（需要管理员权限）".to_string(),
            Some(Err(_)) => "无法确认系统盘（写入已禁用）".to_string(),
            None => "正在读取系统盘信息…".to_string(),
        };
        if self.re.tab != ReTab::Layout {
            col = col.child(
                v_stack()
                    .gap(px(2.))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("重启后将清空"))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(sys_line))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("其它硬盘不受影响；现在只写 U 盘，不会改动系统盘。")),
            );
        }
        col = col.child(self.re_step_bar(cx));
        let body: AnyElement = match self.re.tab {
            ReTab::Image => self.render_re_image_step(cx),
            ReTab::Layout => self.render_layout_tab(cx),
            ReTab::Settings => self.render_settings_tab(cx),
        };
        col = col.child(body);
        self.scroll_wrap(col)
    }

    fn render_re_image_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = v_stack()
            .gap(px(14.))
            .child(
                v_stack()
                    .gap(px(6.))
                    .child(field_label("怎么准备这个 U 盘？"))
                    .child(div().child(self.re.usb_group.clone())),
            )
            .child(
                v_stack()
                    .gap(px(6.))
                    .child(
                        h_stack()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(pal::FG))
                                    .child(if self.re.use_existing { "已有的 Windows 启动 U 盘" } else { "目标 U 盘" }),
                            )
                            .child(button("re-refresh", "刷新").on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx)))),
                    )
                    .child(Self::panel().p(px(6.)).gap(px(0.)).child(self.usb_list(cx))),
            );
        if self.re.use_existing {
            col = col.child(self.render_existing_panel());
        } else {
            col = col.child(self.render_image_body(cx));
        }
        col.into_any_element()
    }

    fn existing_edition_problem(&self) -> Option<String> {
        let e = self.re.existing.as_ref()?;
        if !e.ok || e.images.is_empty() {
            return None;
        }
        let ed = Edition::ALL[self.re.edition_idx];
        if ed.edition_ids().iter().any(|id| e.images.iter().any(|i| i.edition_id.eq_ignore_ascii_case(id))) {
            None
        } else {
            let names: Vec<String> = e.images.iter().map(|i| i.name.clone()).collect();
            Some(format!("该启动盘不含“{}”，可用版本：{}", ed.label(), names.join("、")))
        }
    }

    /// 重新探测所选 U 盘是否是可直接沿用的 Windows 启动盘。
    pub(crate) fn refresh_existing(&mut self) {
        self.re.existing = if self.re.use_existing { self.selected_disk_info().cloned().map(|d| writer::probe_existing_usb(&d)) } else { None };
    }

    fn render_existing_panel(&self) -> AnyElement {
        let muted = c(pal::FG_MUTED);
        let row = |ok: bool, text: String| {
            h_stack()
                .items_start()
                .gap(px(8.))
                .child(div().pt(px(1.)).child(icon(if ok { Icons::check_circled() } else { Icons::exclamation_triangle() }, 14., if ok { pal::SUCCESS } else { pal::WARNING })))
                .child(div().flex_1().min_w_0().text_color(c(pal::FG)).child(text))
        };
        let mut col = Self::panel().gap(px(10.));
        col = col.child(div().text_size(px(12.)).text_color(muted).child(
            "不清空 U 盘：只写入自动安装设置与守卫脚本，原有 Windows 安装文件保留。",
        ));
        let Some(d) = self.selected_disk_info() else {
            return col.child(row(false, "请选择已有的 Windows 启动 U 盘".into())).into_any_element();
        };
        match &self.re.existing {
            None => col = col.child(row(false, "正在检测…".into())),
            Some(e) if !e.ok => {
                col = col.child(row(false, e.problem.clone().unwrap_or_else(|| "未检测到 Windows 安装文件".into())));
            }
            Some(e) => {
                col = col
                    .child(row(true, format!("检测到 Windows 安装文件（{} · {}）", d.display_name().split(" · ").next().unwrap_or(""), e.drive.clone().unwrap_or_default().trim_end_matches('\\'))))
                    .child(row(
                        e.uefi_boot,
                        if e.uefi_boot { "存在 UEFI 启动文件（\\EFI\\BOOT），可使用一次性启动项自动引导".into() } else { "没有 UEFI 启动文件：无法自动设置一次性启动项，重启时需手动选择 U 盘".to_string() },
                    ));
                if e.images.is_empty() {
                    col = col.child(row(false, "无法读取安装映像的版本列表，将仅依靠所选版本的通用密钥选择版本".into()));
                } else {
                    col = col.child(
                        v_stack().gap(px(6.)).child(field_label("U 盘内的 Windows 版本")).child(
                            h_stack().flex_wrap().gap(px(6.)).children(e.images.iter().map(|i| chip(format!("{} · {}", i.index, i.name), pal::FG_BRIGHT, 0x4d4d4d))),
                        ),
                    );
                }
                if e.has_old_unattend {
                    col = col.child(row(false, "U 盘根目录已有 autounattend.xml，写入前会备份为 autounattend.xml.rboot-bak（已有备份则递增编号，不覆盖）".into()));
                }
                if let Some(p) = self.existing_edition_problem() {
                    col = col.child(row(false, p));
                }
            }
        }
        col.into_any_element()
    }
    // ------------------------------------------------------------ 底部

    fn reinstall_missing(&self, cx_ref: &gpui::App) -> Option<&'static str> {
        if !self.elevated {
            return Some("管理员权限");
        }
        if usb::protection_error().is_some() {
            return Some("写入已禁用（无法确认受保护磁盘）");
        }
        if let Some(m) = self.image_step_missing() {
            return Some(m);
        }
        if self.re.sys_ok().is_none() {
            return Some("无法识别系统盘，不能制作重装 U 盘");
        }
        if self.layout_calc(cx_ref).is_some_and(|c| c.error.is_some()) {
            return Some("分区方案有错误，请返回“磁盘与分区”修正");
        }
        if self.re.user.read(cx_ref).content().trim().is_empty() {
            return Some("填写本地账户用户名");
        }
        None
    }

    fn render_ready_content(&self, r: &Ready, cx: &mut Context<Self>) -> AnyElement {
        let uefi = diskinfo::is_uefi();
        let mut col = v_stack()
            .gap(px(18.))
            .child(page_header("一键重装", "重装 U 盘已就绪；尚未清空任何东西。"))
            .child(self.notice(
                Icons::check_circled(),
                pal::SUCCESS,
                "重装 U 盘已就绪",
                "现在还没有改动系统盘。点右下角“重启并清空系统盘”后才会开始；倒计时内取消不会删除任何数据。",
                None,
            ));
        if r.auto_boot {
            col = col.child(self.notice(
                Icons::rocket(),
                pal::ACCENT,
                "引导方式：自动",
                "重启后会从该 U 盘启动，WinPE 核对磁盘与令牌后清空系统盘并安装。",
                None,
            ));
        } else {
            let why = if uefi { "该 U 盘不是 FAT 或缺少 UEFI 启动文件" } else { "本机是 Legacy BIOS 模式" };
            col = col.child(self.notice(
                Icons::exclamation_triangle(),
                pal::WARNING,
                "引导方式：手动选择 U 盘",
                &format!("{why}，无法自动设置一次性启动项。重启后在启动菜单选择“{}”（{}）；否则会回到当前系统。", r.usb_name, r.drive),
                None,
            ));
        }
        col = col.child(
            Self::panel()
                .gap(px(8.))
                .child(field_label("将被清空的系统盘"))
                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(format!("{}（含所有分区；其它硬盘不受影响）", r.sys_name)))
                .child(field_label("重装后的布局"))
                .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(r.layout_text.clone()))
                .child(field_label("重装 U 盘"))
                .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(format!("{}（{}）", r.usb_name, r.drive))),
        );
        for w in &r.warnings {
            col = col.child(self.notice(Icons::exclamation_triangle(), pal::WARNING, "注意", w, None));
        }
        if !matches!(self.re.reboot, RebootPhase::Counting { .. }) {
            col = col.child(
                h_stack().child(button("re-ready-back", "重新设置").on_click(cx.listener(|this, _, _, cx| {
                    this.re.ready = None;
                    this.re.reboot = RebootPhase::Idle;
                    this.re.ack.update(cx, |a, cx| a.set_checked(false, cx));
                    cx.notify();
                }))),
            );
        }
        self.scroll_wrap(col)
    }

    fn render_ready_bar(&self, r: &Ready, cx: &mut Context<Self>) -> AnyElement {
        let uefi = diskinfo::is_uefi();
        match &self.re.reboot {
            RebootPhase::Counting { ends, .. } => {
                let left = ends.saturating_duration_since(Instant::now()).as_secs() + 1;
                let desc = if r.auto_boot {
                    "重启后会自动从 U 盘引导并清空系统盘。"
                } else {
                    "重启后请手动选择 U 盘启动；守卫核对通过后会清空系统盘。"
                };
                let left = v_stack()
                    .gap(px(2.))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("即将重启"))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(format!("将在 {left} 秒后重启")))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!("{desc}取消不会删除任何数据。")))
                    .into_any_element();
                let hero = hero_button("cancel-reboot", "取消重启", Icons::cross_circled(), true)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_countdown(cx)));
                return self.action_bar(left, hero);
            }
            RebootPhase::Failed(e) => {
                let left = self.banner(Icons::cross_circled(), pal::ERROR, "无法重启接管", e);
                let hero = hero_button("retry-reboot", "重试重启", Icons::reload(), true).on_click(cx.listener(|this, _, _, cx| {
                    this.re.reboot = RebootPhase::Idle;
                    cx.notify();
                }));
                return self.action_bar(left, hero);
            }
            RebootPhase::Idle => {}
        }
        if self.settings_fingerprint(cx) != r.fingerprint {
            let left = self.banner(
                Icons::exclamation_triangle(),
                pal::WARNING,
                "设置已更改",
                "U 盘上的应答文件已过期，请重新写入后再重启。",
            );
            let hero = hero_button("rewrite-usb", "重新写入", Icons::reload(), true).on_click(cx.listener(|this, _, _, cx| {
                this.re.ready = None;
                this.re.ack.update(cx, |a, cx| a.set_checked(false, cx));
                cx.notify();
            }));
            return self.action_bar(left, hero);
        }
        let acked = self.re.ack.read(cx).is_checked();
        let left = h_stack()
            .items_start()
            .gap(px(8.))
            .child(div().mt(px(1.)).child(self.re.ack.clone()))
            .child(
                v_stack()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(format!("我已备份系统盘上的数据，确认重启后清空「磁盘 {}」", r.sys_no)))
                    .child(div().text_size(px(11.)).text_color(c(pal::FG_MUTED)).child("确认后开始 20 秒倒计时；倒计时内可取消，取消不会删除任何数据。")),
            )
            .into_any_element();
        let hero = hero_button_c("reboot-now", "重启并清空系统盘", Icons::rocket(), acked, true).on_click(cx.listener(|this, _, window, cx| {
            if this.re.ack.read(cx).is_checked() {
                this.ask_confirm_reboot(window, cx);
            }
        }));
        let _ = uefi;
        self.action_bar(left, hero)
    }

    pub(crate) fn render_reinstall_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = self.render_progress_panel(cx) {
            return p;
        }
        if let Some(r) = &self.re.ready {
            return self.render_ready_bar(r, cx);
        }
        let status: Option<AnyElement> = if let Some(e) = &self.form_error {
            Some(self.banner(Icons::cross_circled(), pal::ERROR, "无法开始", e))
        } else {
            match &self.last_result {
                Some(Err(e)) if Self::is_cancel_error(e) => {
                    Some(self.banner(Icons::info_circled(), pal::WARNING, "已取消", "已取消本次制作；U 盘可能处于半成品状态，请重新制作。"))
                }
                Some(Err(e)) => Some(self.banner(Icons::cross_circled(), pal::ERROR, "制作失败", e)),
                _ => None,
            }
        };
        let missing_line = |m: &'static str| {
            v_stack()
                .gap(px(2.))
                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("还差"))
                .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(m.to_string()))
                .into_any_element()
        };
        let next_tab = |this: &mut RBoot, tab: ReTab, cx: &mut Context<RBoot>| {
            this.re.tab = tab;
            this.content_scroll.reset();
            this.last_result = None;
            this.form_error = None;
            cx.notify();
        };
        match self.re.tab {
            ReTab::Image => {
                let missing = self.image_step_missing();
                let left: AnyElement = if let Some(s) = status {
                    s
                } else if let Some(m) = missing {
                    missing_line(m)
                } else if self.re.use_existing {
                    let drive = self.re.existing.as_ref().and_then(|e| e.drive.clone()).unwrap_or_default();
                    let name = self.selected_disk_info().map(Self::disk_identity).unwrap_or_default();
                    v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将写入"))
                        .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(format!("自动安装设置 → {name}")))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!("不清空 U 盘；原安装文件保留（{}）", drive.trim_end_matches('\\'))))
                        .into_any_element()
                } else {
                    let name = self.selected_disk_info().map(Self::disk_identity).unwrap_or_default();
                    v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将清空"))
                        .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(name))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("然后确认磁盘与分区"))
                        .into_any_element()
                };
                let ok = self.image_step_ok();
                let hero = hero_button("re-next-1", "下一步：磁盘与分区", Icons::arrow_right(), ok).on_click(cx.listener(move |this, _, _, cx| {
                    if this.image_step_ok() {
                        next_tab(this, ReTab::Layout, cx);
                    }
                }));
                self.action_bar(left, hero)
            }
            ReTab::Layout => {
                let missing = if self.re.sys_ok().is_none() {
                    Some("无法识别系统盘")
                } else if self.layout_calc(cx).is_some_and(|c| c.error.is_some()) {
                    Some("修正分区方案")
                } else {
                    None
                };
                let left: AnyElement = if let Some(s) = status {
                    s
                } else if let Some(m) = missing {
                    missing_line(m)
                } else {
                    v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("下一步"))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child("系统设置：版本、账户、外观"))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("默认值即可用"))
                        .into_any_element()
                };
                let ok = self.layout_step_ok(cx);
                let back = button("re-back-2", "上一步").on_click(cx.listener(move |this, _, _, cx| next_tab(this, ReTab::Image, cx)));
                let hero = hero_button("re-next-2", "下一步：系统设置", Icons::arrow_right(), ok).on_click(cx.listener(move |this, _, _, cx| {
                    if this.layout_step_ok(cx) {
                        next_tab(this, ReTab::Settings, cx);
                    }
                }));
                let wrap = h_stack().id("re-actions-2").items_center().gap(px(8.)).child(back).child(hero);
                self.action_bar(left, wrap)
            }
            ReTab::Settings => {
                let missing = self.reinstall_missing(cx);
                let left: AnyElement = if let Some(s) = status {
                    s
                } else if let Some(m) = missing {
                    missing_line(m)
                } else if self.re.use_existing {
                    let drive = self.re.existing.as_ref().and_then(|e| e.drive.clone()).unwrap_or_default();
                    v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将写入"))
                        .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(format!("自动安装设置 → {}", drive.trim_end_matches('\\'))))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("不清空 U 盘；现在不会改动系统盘"))
                        .into_any_element()
                } else {
                    let name = self.selected_disk_info().map(Self::disk_identity).unwrap_or_default();
                    v_stack()
                        .gap(px(2.))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("将清空 U 盘并写入"))
                        .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(format!("{} ← {}", name, self.image_summary())))
                        .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("现在不会改动系统盘；重启确认后才会清空"))
                        .into_any_element()
                };
                let label = if self.re.use_existing { "写入应答文件" } else { "制作重装 U 盘" };
                let back = button("re-back-3", "上一步").on_click(cx.listener(move |this, _, _, cx| next_tab(this, ReTab::Layout, cx)));
                let hero = hero_button("re-make", label, Icons::lightning_bolt(), missing.is_none()).on_click(cx.listener(|this, _, window, cx| {
                    if this.reinstall_missing(cx).is_none() {
                        if this.re.use_existing {
                            this.ask_confirm_inject(window, cx);
                        } else {
                            this.ask_confirm_make_usb(window, cx);
                        }
                    }
                }));
                let wrap = h_stack().id("re-actions-3").items_center().gap(px(8.)).child(back).child(hero);
                self.action_bar(left, wrap)
            }
        }
    }

    /// 由界面当前设置生成无人值守配置（系统盘信息、版本、账户、分区方案）。
    fn build_reinstall_cfg(&self, usb_disk: &crate::usb::UsbDisk, cx: &gpui::App) -> Result<UnattendConfig, String> {
        let sys = self.re.sys_ok().ok_or("无法识别系统盘")?;
        if sys.bus == 7 {
            return Err("系统装在 USB 设备上（如 Windows To Go），不支持一键重装。".into());
        }
        if sys.disk.number == usb_disk.number {
            return Err("所选 U 盘就是系统盘，已拒绝。".into());
        }
        if sys.disk.size < 40 * 1000 * 1000 * 1000 {
            return Err("系统盘容量不足 40GB，无法安装现代 Windows。".into());
        }
        let mut cfg = UnattendConfig::new(diskinfo::is_uefi(), sys.disk.number, sys.layout.disk_id.clone());
        cfg.edition = Edition::ALL[self.re.edition_idx];
        cfg.preferred_edition_id = self.re.current_edition.clone();
        cfg.ui_language = LANGS[self.re.lang_idx].0.to_string();
        cfg.timezone = diskinfo::default_timezone();
        cfg.user_name = self.re.user.read(cx).content().trim().to_string();
        cfg.password = self.re.pass.read(cx).content().to_string();
        let pc = self.re.pc.read(cx).content().trim().to_string();
        cfg.computer_name = if pc.is_empty() { None } else { Some(pc) };
        cfg.bypass_win11_checks = self.re.bypass.read(cx).is_checked();
        cfg.skip_network = self.re.skipnet.read(cx).is_checked();
        cfg.hide_shortcut_arrow = self.re.hide_arrow.read(cx).is_checked();
        cfg.show_ext_hidden = self.re.show_ext.read(cx).is_checked();
        // 新分区方案：磁盘容量、系统分区大小、任意多个新分区（卷标 / 盘符 / 大小）
        cfg.disk_size = sys.disk.size;
        if let Some(calc) = self.layout_calc(cx) {
            if let Some(e) = calc.error {
                return Err(e);
            }
            if let Some(sys_mb) = calc.system {
                cfg.system_size_mb = Some(sys_mb);
                cfg.extra = self.extra_partitions(cx);
            }
        }
        cfg.validate()?;
        Ok(cfg)
    }

    fn build_reinstall_plan(&self, cx: &gpui::App) -> Result<Plan, String> {
        let usb_disk = self.selected_disk_info().cloned().ok_or("请先选择 U 盘")?;
        if usb_disk.size < crate::usb::MIN_DISK_BYTES {
            return Err(format!("U 盘容量过小（{}），至少需要 8GB；Windows 11 较新镜像通常需要 16GB。", human_size(usb_disk.size)));
        }
        let cfg = self.build_reinstall_cfg(&usb_disk, cx)?;
        Ok(Plan {
            source: self.build_source()?,
            expected_sha256: self.expected_sha(cx)?,
            disk: usb_disk,
            // 默认 GPT（UEFI）；Legacy BIOS 主机只能用 MBR 并写入 BIOS 引导码
            scheme: if diskinfo::is_uefi() { Scheme::Gpt } else { Scheme::Mbr },
            label: "WIN_REINST".into(),
            legacy_bios: !diskinfo::is_uefi(),
            unattend: Some(cfg),
        })
    }

    /// 沿用已有启动盘：只写入应答文件与守卫脚本，不清除 U 盘。
    fn ask_confirm_inject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.form_error = None;
        self.last_result = None;
        let built = (|| -> Result<InjectOptions, String> {
            let disk = self.selected_disk_info().cloned().ok_or("请先选择 U 盘")?;
            let drive = self.re.existing.as_ref().and_then(|e| e.drive.clone()).ok_or("未检测到可用的 Windows 安装卷")?;
            let unattend = self.build_reinstall_cfg(&disk, cx)?;
            Ok(InjectOptions { disk, drive_root: drive, unattend })
        })();
        let opts = match built {
            Ok(o) => o,
            Err(e) => {
                self.form_error = Some(e);
                cx.notify();
                return;
            }
        };
        let weak = cx.entity().downgrade();
        let has_old = self.re.existing.as_ref().is_some_and(|e| e.has_old_unattend);
        let desc = format!(
            "目标 U 盘：{}（{}）\n将写入：autounattend.xml、rboot\\guard.cmd / halt.cmd；不清空 U 盘，原有安装文件保留{}。\n现在不会改动系统盘。",
            Self::disk_identity(&opts.disk),
            opts.drive_root.trim_end_matches('\\'),
            if has_old { "；已有的 autounattend.xml 会备份为 .rboot-bak" } else { "" }
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-inject")
                    .confirm("写入自动安装设置到已有启动盘？", desc)
                    .confirm_label("写入设置")
                    .cancel_label("取消")
                    .destructive(false)
                    .on_confirm(move |_w, cx| {
                        let opts = opts.clone();
                        weak.update(cx, |app, cx| {
                            app.re.ready = None;
                            app.start_job(JobKind::Reinstall, cx, move |sh| writer::inject_run(opts, sh));
                        })
                        .ok();
                    }),
            )
        });
        dlg.update(cx, |d, cx| d.open(window, cx));
        self.confirm = Some(dlg);
        cx.notify();
    }
    fn ask_confirm_make_usb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.form_error = None;
        self.last_result = None;
        let plan = match self.build_reinstall_plan(cx) {
            Ok(p) => p,
            Err(e) => {
                self.form_error = Some(e);
                cx.notify();
                return;
            }
        };
        let weak = cx.entity().downgrade();
        let image = self.image_summary();
        let desc = format!(
            "目标：{}\n写入：{image}\n同时写入：自动安装设置与守卫脚本\n该 U 盘上的所有数据将被永久删除。\n现在不会改动系统盘；重启确认后才会清空系统盘。",
            Self::disk_identity(&plan.disk)
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-make-usb")
                    .confirm("清空 U 盘并制作重装盘？", desc)
                    .confirm_label("清空并制作")
                    .cancel_label("取消")
                    .destructive(true)
                    .on_confirm(move |_w, cx| {
                        let plan = plan.clone();
                        weak.update(cx, |app, cx| {
                            app.re.ready = None;
                            app.start_job(JobKind::Reinstall, cx, move |sh| pipeline::run(plan, sh));
                        })
                        .ok();
                    }),
            )
        });
        dlg.update(cx, |d, cx| d.open(window, cx));
        self.confirm = Some(dlg);
        cx.notify();
    }

    fn ask_confirm_reboot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.re.ready else { return };
        let mut parts = String::new();
        if let Some(Ok(s)) = &self.re.sys {
            for p in &s.layout.parts {
                parts.push_str(&format!(
                    "\n  · {} {} {}",
                    p.letter.map(|l| format!("{l}:")).unwrap_or_else(|| "—".into()),
                    if p.label.is_empty() { p.kind.clone() } else { p.label.clone() },
                    human_size(p.length)
                ));
            }
        }
        let guide = if r.auto_boot { "自动从 U 盘引导" } else { "重启后需手动选择 U 盘启动" };
        let desc = format!(
            "目标系统盘：{}\n将删除分区：{parts}\n重启后：{guide}，进入 WinPE 核对通过后清空系统盘并安装。\n重装后的布局：{}\n确认后开始 {COUNTDOWN_SECS} 秒倒计时；倒计时内取消不会删除任何数据；取消会撤销 U 盘令牌与启动项。",
            r.sys_name, r.layout_text
        );
        let weak = cx.entity().downgrade();
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-reboot")
                    .confirm("重启并清空系统盘？", desc)
                    .confirm_label("重启并清空系统盘")
                    .cancel_label("先不重启")
                    .destructive(true)
                    .on_confirm(move |_w, cx| {
                        weak.update(cx, |app, cx| app.do_reboot(cx)).ok();
                    }),
            )
        });
        dlg.update(cx, |d, cx| d.open(window, cx));
        self.confirm = Some(dlg);
        cx.notify();
    }

    fn do_reboot(&mut self, cx: &mut Context<Self>) {
        let (sys_no, sys_id, preferred, usb_snapshot, ready_auto) = {
            let Some(r) = self.re.ready.as_ref() else { return };
            (r.sys_no, r.sys_id.clone(), r.drive.clone(), r.usb.clone(), r.auto_boot)
        };
        let mut slot: Option<u16> = None;
        let mut watcher: Option<reboot::CommitWatcher> = None;
        let mut drive_cleanup: Option<String> = None;
        let res: Result<(), String> = (|| {
            // 再次核对系统盘身份：与制作 U 盘时记录的一致才继续
            let s = diskinfo::system_disk()?;
            if s.disk.number != sys_no || !s.layout.disk_id.eq_ignore_ascii_case(&sys_id) {
                return Err("系统盘信息与制作重装 U 盘时不一致（磁盘号或 Disk ID 已变化），请重新制作。".into());
            }
            let usb = usb_snapshot.clone().ok_or("无法确认目标 U 盘（调试预览或设备列表为空），请重新选择 U 盘后再试")?;
            // 复核 U 盘物理身份与当前盘符；盘符变化时在它的卷里重新找 autounattend.xml + rboot\guard.cmd。
            let usb_now = usb::verify_target(&usb, &[])?;
            let drive = writer::find_prepared_drive(&usb_now, &preferred)?;
            drive_cleanup = Some(drive.clone());
            let is_uefi = diskinfo::is_uefi();
            let auto_boot = is_uefi && ready_auto && auto_boot_ready(&drive);
            if is_uefi && auto_boot {
                let target = reboot::target_for_drive(&drive).map_err(|e| format!("找不到重装 U 盘：{e}"))?;
                slot = Some(reboot::arm_next_boot(&target, "RBoot 一键重装 (USB)")?);
            }
            // 关机监听器必须在发起关机前就绪；它只在 Windows 真正提交关机时写 commit.flag。
            let token_path = Path::new(&drive).join("rboot").join(unattend::COMMIT_FLAG);
            watcher = Some(reboot::CommitWatcher::new(&token_path)?);
            // 只有真正开始重启倒计时时才在 U 盘写 armed；写盘/制作阶段始终是未上膛状态。
            writer::arm_usb_for_reboot(&drive, sys_no, &sys_id)?;
            // 上膛后再复核一次盘符仍属于同一 U 盘，尽量缩小“上膛后换盘”的窗口。
            let usb_after = usb::verify_target(&usb, &[])?;
            let drive_letter = drive.chars().next().ok_or("无效的 U 盘盘符")?;
            if !usb_after.letters.iter().any(|l| drive_letter.eq_ignore_ascii_case(l)) {
                return Err("U 盘在重启前发生了更换或盘符变化，已取消并撤销令牌。".into());
            }
            let msg = if auto_boot {
                "RBoot：即将重启并从 U 盘全自动重装 Windows。如需取消请在 RBoot 中点击“取消重启”。"
            } else {
                "RBoot：即将重启。重启后请手动选择该 U 盘启动，守卫核对通过后清空系统盘重装。"
            };
            reboot::reboot_now(msg, COUNTDOWN_SECS as u32)?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                self.re.reboot = RebootPhase::Counting {
                    ends: Instant::now() + Duration::from_secs(COUNTDOWN_SECS),
                    slot,
                    watcher,
                    drive: drive_cleanup.unwrap_or(preferred),
                };
            }
            Err(e) => {
                if let Some(mut w) = watcher.take() {
                    w.stop();
                }
                if let Some(sl) = slot {
                    let _ = reboot::disarm(sl);
                }
                if let Some(d) = drive_cleanup {
                    let _ = writer::disarm_usb_tokens(&d);
                }
                self.re.reboot = RebootPhase::Failed(e);
            }
        }
        cx.notify();
    }

    fn cancel_countdown(&mut self, cx: &mut Context<Self>) {
        let (slot, drive, watcher) = match &mut self.re.reboot {
            RebootPhase::Counting { slot, drive, watcher, .. } => (*slot, drive.clone(), watcher.take()),
            _ => return,
        };
        let r = reboot::cancel_reboot();
        if let Some(mut w) = watcher {
            w.stop();
        }
        let disarm_err = slot.and_then(|s| reboot::disarm(s).err());
        let token_err = writer::disarm_usb_tokens(&drive).err();
        let mut errors = Vec::new();
        if let Err(e) = r {
            errors.push(e);
        }
        if let Some(e) = disarm_err {
            errors.push(e);
        }
        if let Some(e) = token_err {
            errors.push(e);
        }
        self.re.reboot = if errors.is_empty() { RebootPhase::Idle } else { RebootPhase::Failed(errors.join("；")) };
        cx.notify();
    }
}
