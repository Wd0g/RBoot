//! 页面二：一键全盘格式化重装（unattend_gen + reboot_hijack）。
//!
//! 流程：① 选镜像与 U 盘 → ② 制作“重装 U 盘”（含 autounattend.xml 与 WinPE 守卫脚本；此阶段不动系统盘）
//!       → ③ 用户明确确认后：写入一次性 UEFI 启动项并倒计时重启 → U 盘引导 → 守卫核对磁盘身份 → 清盘重装。
//! 页面分为三个标签：镜像 / 磁盘与分区 / 系统设置（分区编辑器见 `layout_editor.rs`）。

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Subscription,
    Window, div, prelude::*, px,
};
use gpuikit::elements::checkbox::{Checkbox, checkbox};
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

pub(super) struct Ready {
    pub drive: String,
    pub usb_name: String,
    pub sys_no: u32,
    pub sys_id: String,
    pub sys_name: String,
    /// 重装后的分区方案（用于最终确认框）
    pub layout_text: String,
    /// 制作时的设置指纹：之后设置若被修改，说明 U 盘上的应答文件已过期
    pub fingerprint: String,
}

pub(crate) enum RebootPhase {
    Idle,
    Counting { ends: Instant, slot: Option<u16> },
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
        let bypass = cx.new(|_| checkbox("re-bypass", true).label("绕过 Win11 的 TPM / 安全启动 / 内存 / CPU 检查"));
        let skipnet = cx.new(|_| checkbox("re-skipnet", true).label("跳过联网与微软账户（创建本地账户）"));
        let hide_arrow = cx.new(|_| checkbox("re-hide-arrow", false).label("删除桌面快捷方式左下角的小箭头"));
        let show_ext = cx.new(|_| checkbox("re-show-ext", false).label("显示文件扩展名与隐藏文件"));
        let ack = cx.new(|_| checkbox("re-ack", false));

        let size_group = cx.new(|_| {
            toggle_group("re-size-mode", vec![toggle_option(SizeMode::Full, "系统分区占满整盘"), toggle_option(SizeMode::Custom, "自定义分区（可添加多个）")])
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
            toggle_group("re-usb-src", vec![toggle_option(UsbSource::New, "制作新的重装 U 盘（清空 U 盘）"), toggle_option(UsbSource::Existing, "使用已有的 Windows 启动 U 盘（不清空）")])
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
        let max_gb = ((disk_mb.saturating_sub(overhead + unattend::TAIL_MARGIN_MB)) / 1024) as f32;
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

    pub(super) fn on_prepared(&mut self, drive: String, usb_name: Option<String>, layout_text: String, fingerprint: String, cx: &mut Context<RBoot>) {
        self.sys = Some(diskinfo::system_disk());
        if let Some(s) = self.sys_ok() {
            self.ready = Some(Ready {
                drive,
                usb_name: usb_name.unwrap_or_default(),
                sys_no: s.disk.number,
                sys_id: s.layout.disk_id.clone(),
                sys_name: s.disk.display_name(),
                layout_text,
                fingerprint,
            });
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
                sys_no: s.disk.number,
                sys_id: s.layout.disk_id.clone(),
                sys_name: s.disk.display_name(),
                layout_text,
                fingerprint,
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
        matches!(self.reboot, RebootPhase::Counting { .. })
    }
}
impl RBoot {
    // ------------------------------------------------------------ 侧边栏

    pub(crate) fn render_reinstall_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.usb_list(cx);
        let mut footer = v_stack().gap(px(8.)).p(px(16.)).border_t_1().border_color(c(pal::BORDER_SOFT)).child(
            h_stack().items_center().gap(px(6.)).child(icon(Icons::exclamation_triangle(), 13., pal::ERROR)).child(
                div().text_size(px(11.)).font_weight(FontWeight::BOLD).text_color(c(pal::ERROR)).child("将被完全清空的系统盘"),
            ),
        );
        footer = match &self.re.sys {
            Some(Ok(s)) => {
                let name = format!("{} {}", s.disk.vendor, s.disk.product);
                footer
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).text_color(c(pal::FG_BRIGHT)).child(name.trim().to_string()))
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(6.))
                            .child(chip(human_size(s.disk.size), pal::FG_BRIGHT, 0x4d4d4d))
                            .child(chip(diskinfo::bus_name(s.bus), pal::FG_BRIGHT, 0x6a4c93))
                            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(format!("磁盘 {}", s.disk.number))),
                    )
            }
            Some(Err(e)) => footer.child(div().text_size(px(12.)).text_color(c(pal::WARNING)).child(e.clone())),
            None => footer.child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("正在读取…")),
        };
        let tool = icon_button("refresh-re", Icons::reload()).on_click(cx.listener(|this, _, _, cx| {
            if !this.busy() {
                this.refresh_disks_async(cx);
                this.re.refresh_system_disk(cx);
            }
        }));
        self.sidebar_frame("目标 U 盘", tool.into_any_element(), list, footer.into_any_element()).into_any_element()
    }

    // ------------------------------------------------------------ 工作区

    fn re_tab(&self, id: &'static str, label: &str, svg: gpui::Svg, tab: ReTab, state: Option<bool>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = self.re.tab == tab;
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
        // 完成状态：true = 就绪，false = 有问题
        match state {
            Some(true) => t = t.child(icon(Icons::check_circled(), 13., pal::SUCCESS)),
            Some(false) => t = t.child(icon(Icons::exclamation_triangle(), 13., pal::WARNING)),
            None => {}
        }
        if !active {
            t = t.hover(|s| s.text_color(c(pal::FG_BRIGHT)).bg(c(pal::HOVER)));
        }
        t.on_click(cx.listener(move |this, _, _, cx| {
            this.re.tab = tab;
            this.content_scroll.reset();
            cx.notify();
        }))
    }

    /// 影响应答文件内容的全部设置的指纹。
    pub(crate) fn settings_fingerprint(&self, cx: &gpui::App) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.re.edition_idx,
            self.re.lang_idx,
            self.re.user.read(cx).content(),
            self.re.pass.read(cx).content(),
            self.re.pc.read(cx).content(),
            self.re.bypass.read(cx).is_checked(),
            self.re.skipnet.read(cx).is_checked(),
            self.re.hide_arrow.read(cx).is_checked(),
            self.re.show_ext.read(cx).is_checked(),
            self.layout_text(cx),
            self.selected_disk
                .map(|n| n.to_string())
                .unwrap_or_default()
        )
    }

    fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = |label: &str, body: AnyElement| v_stack().flex_1().gap(px(6.)).child(field_label(label.to_string())).child(body);
        Self::panel()
            .gap(px(14.))
            .child(
                h_stack()
                    .gap_4()
                    .child(field("Windows 版本", self.re.edition_select.clone().into_any_element()))
                    .child(field("系统语言 / 输入法", self.re.lang_select.clone().into_any_element())),
            )
            .children(self.re.current_edition.as_ref().map(|cur| {
                let same = Edition::from_edition_id(cur) == Some(Edition::ALL[self.re.edition_idx]);
                let (color, text) = if same {
                    (pal::FG_MUTED, format!("当前系统版本：{cur}（与所选一致，联网后通常可自动激活）"))
                } else {
                    (pal::WARNING, format!("当前系统版本：{cur}。所选版本与当前不同：数字许可证只对原版本生效，重装后可能需要重新激活。"))
                };
                div().text_size(px(12.)).text_color(c(color)).child(text)
            }))
            .child(
                h_stack()
                    .gap_4()
                    .child(field("本地账户用户名", text_field(&self.re.user, cx).full_width(true).into_any_element()))
                    .child(field("密码（可留空）", text_field(&self.re.pass, cx).full_width(true).into_any_element()))
                    .child(field("计算机名（留空自动生成）", text_field(&self.re.pc, cx).placeholder("例如 MY-PC").full_width(true).into_any_element())),
            )
            .child(h_stack().gap_6().child(self.re.bypass.clone()).child(self.re.skipnet.clone()))
            .child(div().h(px(1.)).w_full().bg(c(pal::BORDER_SOFT)))
            .child(
                v_stack()
                    .gap(px(8.))
                    .child(field_label("系统外观（安装完成后自动设置）"))
                    .child(h_stack().gap_6().child(self.re.hide_arrow.clone()).child(self.re.show_ext.clone()))
                    .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(
                        "通过安装介质的 $OEM$\\SetupComplete.cmd（系统权限，首次登录前执行，对所有用户生效）与首次登录命令双重写入；\"隐藏文件\"指显示隐藏的文件和文件夹。",
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(pal::FG_MUTED))
                    .child("密码以明文写入 U 盘上的 autounattend.xml；安装进入新系统后该文件会被自动删除，以防再次清盘并清除明文密码。"),
            )
            .into_any_element()
    }

    pub(crate) fn render_reinstall_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = c(pal::FG_MUTED);
        let sys_line: String = match self.re.sys_ok() {
            Some(s) => format!("磁盘 {}（{} {}，{}）", s.disk.number, s.disk.vendor, s.disk.product, human_size(s.disk.size)),
            None => "系统盘".into(),
        };
        let warn = h_stack()
            .items_start()
            .gap_3()
            .p(px(10.))
            .border_l_2()
            .border_color(c(pal::ERROR))
            .bg(c(0x3a1a17))
            .child(div().pt(px(1.)).child(icon(Icons::exclamation_triangle(), 15., pal::ERROR)))
            .child(
                div().flex_1().min_w_0().text_size(px(12.)).text_color(c(pal::FG)).child(format!(
                    "此功能会清空整块系统硬盘：重装时将抹掉 {sys_line} 上的所有分区（含 C 盘以外的数据盘分区）。其它硬盘不受影响。请先备份重要数据。"
                )),
            );

        // 各标签的完成状态
        let image_ok = if self.re.use_existing {
            self.re.existing.as_ref().is_some_and(|e| e.ok) && self.existing_edition_problem().is_none() && self.selected_disk_info().is_some()
        } else {
            self.image_missing().is_none() && self.selected_disk_info().is_some()
        };
        let layout_ok = match self.layout_calc(cx) {
            Some(calc) => calc.error.is_none(),
            None => false,
        };
        let settings_ok = !self.re.user.read(cx).content().trim().is_empty();

        let strip = h_stack()
            .w_full()
            .bg(c(pal::EDITOR))
            .border_b_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(self.re_tab("rt-image", "① 镜像与 U 盘", Icons::disc(), ReTab::Image, Some(image_ok), cx))
            .child(self.re_tab("rt-layout", "② 磁盘与分区", Icons::database(), ReTab::Layout, Some(layout_ok), cx))
            .child(self.re_tab("rt-settings", "③ 系统设置", Icons::gear(), ReTab::Settings, Some(settings_ok), cx));

        let body: AnyElement = match self.re.tab {
            ReTab::Image => {
                let mut b = v_stack().gap(px(12.)).child(
                    v_stack().gap(px(6.)).child(field_label("重装 U 盘来源")).child(div().child(self.re.usb_group.clone())),
                );
                if self.re.use_existing {
                    b = b.child(self.render_existing_panel());
                } else {
                    b = b
                        .child(div().text_size(px(12.)).text_color(muted).child("选择 Windows 镜像；在左侧选择用来制作重装盘的 U 盘（该 U 盘会被清空）。"))
                        .child(self.render_image_body(cx));
                }
                b.into_any_element()
            }
            ReTab::Layout => self.render_layout_tab(cx),
            ReTab::Settings => self.render_settings_tab(cx),
        };

        let mut col = v_stack().gap(px(14.)).p(px(22.)).child(
            v_stack()
                .gap(px(4.))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG_BRIGHT)).child("一键全盘格式化重装"))
                .child(div().text_color(muted).child("先制作带应答文件的重装 U 盘，再一键重启：自动从 U 盘引导 → 清空系统盘 → 重新分区 → 安装全新 Windows。")),
        );
        if !self.elevated {
            col = col.child(self.admin_warning());
        }
        if let Some(b) = self.protection_banner() {
            col = col.child(b);
        }
        col = col.child(warn).child(v_stack().child(strip).child(div().pt(px(14.)).child(body)));
        self.scroll_wrap(col)
    }
    /// 已有启动盘里没有所选版本时返回说明。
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
            "不重新制作 U 盘：只在所选启动盘的根目录写入 autounattend.xml 与 rboot\\guard.cmd（几秒完成），原有安装文件保持不变。适用于用本工具、Rufus 或微软 Media Creation Tool 做好的 Windows 安装 U 盘。",
        ));
        let Some(d) = self.selected_disk_info() else {
            return col.child(row(false, "请在左侧选择已有的 Windows 启动 U 盘".into())).into_any_element();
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
                    col = col.child(row(false, "U 盘根目录已有 autounattend.xml，写入前会备份为 autounattend.xml.rboot-bak".into()));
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
        if self.re.use_existing {
            if self.selected_disk_info().is_none() {
                return Some("请在左侧选择已有的 Windows 启动 U 盘");
            }
            match &self.re.existing {
                Some(e) if e.ok => {}
                Some(_) => return Some("所选 U 盘不是可用的 Windows 安装盘"),
                None => return Some("正在检测所选 U 盘"),
            }
            if self.existing_edition_problem().is_some() {
                return Some("该启动盘中没有所选的 Windows 版本，请到“③ 系统设置”更换");
            }
        } else {
            if let Some(m) = self.image_missing() {
                return Some(m);
            }
            if self.selected_disk_info().is_none() {
                return Some("请在左侧选择用来制作重装盘的 U 盘");
            }
        }
        if self.re.sys_ok().is_none() {
            return Some("无法识别系统盘，不能制作重装 U 盘");
        }
        if self.layout_calc(cx_ref).is_some_and(|c| c.error.is_some()) {
            return Some("分区方案有错误，请到“② 磁盘与分区”修正");
        }
        None
    }

    pub(crate) fn render_reinstall_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = self.render_progress_panel(cx) {
            return p;
        }
        // 重装 U 盘已就绪 → 第二阶段：重启接管
        if let Some(r) = &self.re.ready {
            return self.render_ready_bar(r, cx);
        }
        let missing = self.reinstall_missing(cx);
        let left: AnyElement = if let Some(e) = &self.form_error {
            self.banner(Icons::cross_circled(), pal::ERROR, "无法开始", e)
        } else {
            match &self.last_result {
                Some(Err(e)) => self.banner(Icons::cross_circled(), pal::ERROR, "制作失败", e),
                _ => match missing {
                    Some(m) => self.banner(Icons::info_circled(), pal::INFO, "准备就绪前还差一步", m),
                    None => {
                        let dev = self.selected_disk_info().map(|d| format!("{} {}", d.vendor, d.product)).unwrap_or_default();
                        if self.re.use_existing {
                            let drive = self.re.existing.as_ref().and_then(|e| e.drive.clone()).unwrap_or_default();
                            v_stack()
                                .gap(px(2.))
                                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("第一步：向已有启动盘写入应答文件（不清除 U 盘）"))
                                .child(div().truncate().text_color(c(pal::FG_BRIGHT)).child(format!("应答文件  →  {} ({})", dev.trim(), drive.trim_end_matches('\\'))))
                                .into_any_element()
                        } else {
                            v_stack()
                                .gap(px(2.))
                                .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child("第一步：先制作重装 U 盘（此时不会改动系统盘）"))
                                .child(div().truncate().text_color(c(pal::FG_BRIGHT)).child(format!("{}  →  {}", self.image_summary(), dev.trim())))
                                .into_any_element()
                        }
                    }
                },
            }
        };
        let label = if self.re.use_existing { "写入应答文件到所选 U 盘" } else { "制作重装 U 盘" };
        let hero = hero_button("make-reinstall", label, Icons::lightning_bolt(), missing.is_none()).on_click(cx.listener(|this, _, window, cx| {
            if this.reinstall_missing(cx).is_none() {
                if this.re.use_existing {
                    this.ask_confirm_inject(window, cx);
                } else {
                    this.ask_confirm_make_usb(window, cx);
                }
            }
        }));
        self.action_bar(left, hero)
    }

    fn render_ready_bar(&self, r: &Ready, cx: &mut Context<Self>) -> AnyElement {
        let uefi = diskinfo::is_uefi();
        match &self.re.reboot {
            RebootPhase::Counting { ends, .. } => {
                let left = ends.saturating_duration_since(Instant::now()).as_secs() + 1;
                let banner = self.banner(
                    Icons::update(),
                    pal::WARNING,
                    &format!("将在 {left} 秒后重启并开始重装"),
                    "重启后电脑会直接从 U 盘引导并清空系统盘。尚有疑问请立即取消。",
                );
                let hero = hero_button("cancel-reboot", "取消重启", Icons::cross_circled(), true).on_click(cx.listener(|this, _, _, cx| this.cancel_countdown(cx)));
                return self.action_bar(banner, hero);
            }
            RebootPhase::Failed(e) => {
                let banner = self.banner(Icons::cross_circled(), pal::ERROR, "无法重启接管", e);
                let hero = hero_button("retry-reboot", "重试", Icons::reload(), true).on_click(cx.listener(|this, _, _, cx| {
                    this.re.reboot = RebootPhase::Idle;
                    cx.notify();
                }));
                return self.action_bar(banner, hero);
            }
            RebootPhase::Idle => {}
        }
        // 设置在制作 U 盘之后被修改：U 盘上的应答文件已过期，必须重新写入
        if self.settings_fingerprint(cx) != r.fingerprint {
            let banner = self.banner(
                Icons::exclamation_triangle(),
                pal::WARNING,
                "设置已更改",
                "U 盘上的应答文件是按旧设置生成的。请重新写入后再重启，否则会按旧设置重装。",
            );
            let hero = hero_button("rewrite-usb", "重新写入", Icons::reload(), true).on_click(cx.listener(|this, _, _, cx| {
                this.re.ready = None;
                cx.notify();
            }));
            return self.action_bar(banner, hero);
        }
        let acked = self.re.ack.read(cx).is_checked();
        let note = if uefi {
            format!("重装 U 盘已就绪（{} · {}）· 点击后设置一次性 UEFI 启动项并倒计时重启", r.usb_name, r.drive)
        } else {
            format!("重装 U 盘已就绪（{} · {}）· 本机为 Legacy BIOS 模式，需重启后手动选择 U 盘启动", r.usb_name, r.drive)
        };
        let left = v_stack()
            .gap(px(4.))
            .child(div().text_size(px(12.)).text_color(c(pal::SUCCESS)).child(note))
            .child(
                h_stack()
                    .items_center()
                    .gap(px(6.))
                    .child(self.re.ack.clone())
                    .child(div().text_size(px(12.)).text_color(c(pal::FG)).child(format!("我已备份数据，确认清空并重装「磁盘 {}」", r.sys_no))),
            )
            .into_any_element();
        let label = if uefi { "立即重启并全自动重装" } else { "重启电脑（手动选 U 盘）" };
        let hero = hero_button_c("reboot-now", label, Icons::rocket(), acked, true).on_click(cx.listener(|this, _, window, cx| {
            if this.re.ack.read(cx).is_checked() {
                this.ask_confirm_reboot(window, cx);
            }
        }));
        self.action_bar(left, hero)
    }

    // ------------------------------------------------------------ 动作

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
            return Err(format!("U 盘容量过小（{}），至少需要 8GB 左右。", human_size(usb_disk.size)));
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
            "目标 U 盘：{}（{}）\n将在根目录写入 autounattend.xml 与 rboot\\guard.cmd，U 盘上原有的系统安装文件保持不变{}。\n本步骤不会改动系统盘；真正的清盘重装要等你在下一步再次确认并重启。",
            opts.disk.display_name(),
            opts.drive_root.trim_end_matches('\\'),
            if has_old { "；已有的 autounattend.xml 会备份为 autounattend.xml.rboot-bak" } else { "" }
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-inject")
                    .confirm("向已有启动盘写入应答文件？", desc)
                    .confirm_label("写入应答文件")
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
        let desc = format!(
            "目标 U 盘：{}\n该 U 盘上的所有数据将被删除，并写入 Windows 安装文件与无人值守应答文件。\n本步骤不会改动系统盘；真正的清盘重装要等你在下一步再次确认并重启。",
            plan.disk.display_name()
        );
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-make-usb")
                    .confirm("制作一键重装 U 盘？", desc)
                    .confirm_label("清除 U 盘并制作")
                    .cancel_label("取消")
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
        let desc = format!(
            "电脑将在 {COUNTDOWN_SECS} 秒后重启，直接从 U 盘引导，并清空「{}」上的全部分区：{parts}\n\n重装后的分区方案：{}\n\n此操作不可撤销。所有未保存的数据会丢失。\n（倒计时期间可以取消。）",
            r.sys_name, r.layout_text
        );
        let weak = cx.entity().downgrade();
        let dlg = cx.new(|_| {
            DialogState::new(
                dialog("confirm-reboot")
                    .confirm("立即重启并清空系统盘重装？", desc)
                    .confirm_label("重启并重装")
                    .cancel_label("先不重启")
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
        let Some(r) = &self.re.ready else { return };
        let res = (|| -> Result<Option<u16>, String> {
            // 再次核对系统盘身份：与制作 U 盘时记录的一致才继续
            let s = diskinfo::system_disk()?;
            if s.disk.number != r.sys_no || !s.layout.disk_id.eq_ignore_ascii_case(&r.sys_id) {
                return Err("系统盘信息与制作重装 U 盘时不一致（磁盘号或 Disk ID 已变化），请重新制作。".into());
            }
            let slot = if diskinfo::is_uefi() {
                let target = reboot::target_for_drive(&r.drive).map_err(|e| format!("找不到重装 U 盘：{e}"))?;
                Some(reboot::arm_next_boot(&target, "RBoot 一键重装 (USB)")?)
            } else {
                None
            };
            let msg = "RBoot：即将重启并从 U 盘全自动重装 Windows。如需取消请在 RBoot 中点击“取消重启”。";
            if let Err(e) = reboot::reboot_now(msg, COUNTDOWN_SECS as u32) {
                if let Some(sl) = slot {
                    reboot::disarm(sl);
                }
                return Err(e);
            }
            Ok(slot)
        })();
        self.re.reboot = match res {
            Ok(slot) => RebootPhase::Counting { ends: Instant::now() + Duration::from_secs(COUNTDOWN_SECS), slot },
            Err(e) => RebootPhase::Failed(e),
        };
        cx.notify();
    }

    fn cancel_countdown(&mut self, cx: &mut Context<Self>) {
        if let RebootPhase::Counting { slot, .. } = &self.re.reboot {
            let slot = *slot;
            let r = reboot::cancel_reboot();
            if let Some(s) = slot {
                reboot::disarm(s);
            }
            self.re.reboot = match r {
                Ok(()) => RebootPhase::Idle,
                Err(e) => RebootPhase::Failed(e),
            };
            cx.notify();
        }
    }
}
