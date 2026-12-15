//! 基于 gpui + gpuikit 的主界面（VS Code Dark+ 风格工作台）。
//!
//! 布局：标题栏 / 活动栏（三大功能）/ 侧边栏（设备）/ 工作区 + 底部操作条 / 状态栏。
//! 三个页面：制作启动盘、一键全盘重装、硬盘格式工具。各页面代码在 `app/` 子模块中。

mod boot;
mod common;
mod download_page;
mod format_page;
mod layout_editor;
mod reinstall;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, ExternalPaths, FontWeight, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpuikit::elements::checkbox::{Checkbox, checkbox};
use gpuikit::elements::dialog::DialogState;
use gpuikit::elements::button::button;
use gpuikit::elements::select::{SelectState, select};
use gpuikit::elements::toggle_group::{ToggleGroup, ToggleGroupChanged, toggle_group, toggle_option};
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use crate::disk::Scheme;
use crate::diskinfo::{self, DiskLayout, LetterIndex};
use crate::download::{self, LangList, PRODUCTS};
use crate::logging;
use crate::reboot;
use crate::theme::{c, pal};
use crate::usb::{self, UsbDisk};
use crate::widgets::*;
use crate::winutil;
use crate::writer::{Finished, Shared};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    Boot,
    Reinstall,
    Download,
    Format,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum JobKind {
    Boot,
    Reinstall,
    Format,
}

pub(crate) enum LangLoad {
    Idle,
    Loading,
    Ready(LangList),
    Failed(String),
}

pub struct RBoot {
    elevated: bool,
    page: Page,

    // 本地镜像（启动盘 / 一键重装共用）
    iso_path: Option<PathBuf>,
    iso_size: Option<u64>,
    /// 当前用户 Downloads 下的 ISO 文件，供启动盘 / 一键重装默认展示。
    local_isos: Vec<common::IsoEntry>,
    sha_input: Entity<InputState>,
    /// SHA-256 高级输入是否展开（默认收起，减少主界面噪音）。
    show_sha: bool,
    /// 应用内帮助面板。
    help_open: bool,
    product_select: Entity<SelectState<usize>>,
    product_index: usize,
    lang_state: LangLoad,
    lang_select: Option<Entity<SelectState<usize>>>,
    lang_index: usize,
    lang_generation: u64,
    download_dir: PathBuf,
    download: download_page::DownloadUi,

    // 设备
    /// 全部本地磁盘（含受保护的系统盘）
    all_disks: Vec<UsbDisk>,
    layouts: Vec<(u32, DiskLayout)>,
    /// 可作为启动盘目标的 USB 磁盘
    disks: Vec<UsbDisk>,
    selected_disk: Option<u32>,

    // 启动盘页
    scheme: Scheme,
    scheme_group: Entity<ToggleGroup<Scheme>>,
    label_input: Entity<InputState>,
    legacy_bios: Entity<Checkbox>,

    // 其它页面
    re: reinstall::ReinstallState,
    fm: format_page::FormatState,

    // 滚动条
    content_scroll: Scrollbar,

    // 任务
    job: Option<Arc<Shared>>,
    job_kind: JobKind,
    /// 任务期间阻止系统关机/注销（隐藏窗口 + ShutdownBlockReason）；任务结束后自动释放。
    job_shutdown_guard: Option<reboot::ShutdownGuard>,
    last_log: Option<PathBuf>,
    refreshing: Arc<std::sync::atomic::AtomicBool>,
    last_result: Option<Result<Finished, String>>,
    confirm: Option<Entity<DialogState>>,
    form_error: Option<String>,
    _subs: Vec<Subscription>,
}

pub(crate) fn default_download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(|| PathBuf::from("."))
}

fn same_drive(a: &str, b: &str) -> bool {
    match (a.chars().next(), b.chars().next()) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(&y),
        _ => false,
    }
}

impl RBoot {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        let mut subs = Vec::new();

        let default_scheme = if crate::diskinfo::is_uefi() { Scheme::Gpt } else { Scheme::Mbr };
        let scheme_group = cx.new(|_| {
            toggle_group("scheme", vec![toggle_option(Scheme::Gpt, "GPT  (UEFI，推荐)"), toggle_option(Scheme::Mbr, "MBR  (UEFI + Legacy BIOS)")])
                .selected_value(default_scheme)
        });
        subs.push(cx.subscribe(&scheme_group, |this, _, ev: &ToggleGroupChanged<Scheme>, cx| {
            if let Some(s) = ev.selected.first() {
                this.scheme = *s;
                cx.notify();
            }
        }));

        let label_input = cx.new(|cx| {
            let mut s = InputState::new_singleline(cx);
            s.set_content("WINDOWS_USB", cx);
            s
        });
        let sha_input = cx.new(InputState::new_singleline);
        let legacy_bios = cx.new(|_| checkbox("legacy-bios", true).label("同时写入 Legacy BIOS 引导码（使用镜像内的微软 bootsect）"));
        let product_select = Self::make_product_select(weak, cx);
        let re = reinstall::ReinstallState::new(cx, &mut subs);
        let fm = format_page::FormatState::new(cx, &mut subs);

        #[allow(unused_mut)]
        let mut this = RBoot {
            elevated: winutil::is_elevated(),
            page: Page::Boot,
            iso_path: None,
            iso_size: None,
            local_isos: Vec::new(),
            sha_input,
            show_sha: false,
            help_open: false,
            product_select,
            product_index: 0,
            lang_state: LangLoad::Idle,
            lang_select: None,
            lang_index: 0,
            lang_generation: 0,
            download_dir: default_download_dir(),
            download: download_page::DownloadUi::new(),
            all_disks: Vec::new(),
            layouts: Vec::new(),
            disks: Vec::new(),
            selected_disk: None,
            scheme: default_scheme,
            scheme_group,
            label_input,
            legacy_bios,
            re,
            fm,
            content_scroll: Scrollbar::new(),
            job: None,
            job_kind: JobKind::Boot,
            job_shutdown_guard: None,
            last_log: None,
            refreshing: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_result: None,
            confirm: None,
            form_error: None,
            _subs: subs,
        };

        // 周期任务：进度刷新、倒计时与 U 盘热插拔检测
        cx.spawn(async move |this, cx| {
            let mut tick = 0u32;
            loop {
                let timer = cx.background_executor().timer(Duration::from_millis(200));
                timer.await;
                tick += 1;
                let Some(entity) = this.upgrade() else { break };
                entity.update(cx, |app, cx| app.on_tick(tick, cx));
            }
        })
        .detach();
        this.refresh_disks_async(cx);
        this.refresh_local_isos(cx);
        #[cfg(debug_assertions)]
        this.apply_dev_preview(cx);
        this
    }

    /// 仅调试版：RBOOT_PAGE / RBOOT_PREVIEW / RBOOT_RE_TAB 等用于预览界面状态；
    /// RBOOT_FAKE_USB / RBOOT_FAKE_DATA_DISK 注入假设备，仅用于没有实体盘时的界面验证，不会执行写入。
    #[cfg(debug_assertions)]
    fn apply_dev_preview(&mut self, cx: &mut Context<Self>) {
        match std::env::var("RBOOT_PAGE").as_deref() {
            Ok("reinstall") => self.set_page(Page::Reinstall, cx),
            Ok("download") => self.set_page(Page::Download, cx),
            Ok("format") => self.set_page(Page::Format, cx),
            _ => {}
        }
        if std::env::var_os("RBOOT_SIZE_CUSTOM").is_some() {
            self.re.set_custom_for_preview(cx);
        }
        if std::env::var_os("RBOOT_USE_EXISTING").is_some() {
            self.re.use_existing = true;
            self.re.usb_group.update(cx, |g, cx| g.set_selected(vec![reinstall::UsbSource::Existing], cx));
        }
        if let Ok(n) = std::env::var("RBOOT_ADD_ROWS") {
            for _ in 0..n.parse::<usize>().unwrap_or(0) {
                self.add_row(cx);
            }
        }
        match std::env::var("RBOOT_RE_TAB").as_deref() {
            Ok("layout") => self.re.tab = reinstall::ReTab::Layout,
            Ok("settings") => self.re.tab = reinstall::ReTab::Settings,
            _ => {}
        }
        let Ok(mode) = std::env::var("RBOOT_PREVIEW") else { return };
        if mode != "empty" {
            if let Ok(p) = std::env::var("RBOOT_PREVIEW_ISO") {
                self.iso_size = std::fs::metadata(&p).map(|m| m.len()).ok();
                self.iso_path = Some(PathBuf::from(p));
            } else {
                self.iso_size = Some(5_812_345_678);
                self.iso_path = Some(PathBuf::from(r"D:\Downloads\Win11_26H2_Chinese_Simplified_x64.iso"));
            }
        }
        match mode.as_str() {
            "job" => {
                let sh = Shared::new();
                sh.set("正在写入系统文件", 0.46, "2.7 GB / 5.8 GB · sources\\boot.wim");
                sh.log("镜像已挂载到 E:\\");
                sh.log("分区表（MBR）已写入：起始 1 MiB，大小 29.3 GB");
                sh.log("U 盘已挂载为 F:\\");
                self.job = Some(sh);
                self.job_kind = match self.page {
                    Page::Boot => JobKind::Boot,
                    Page::Reinstall => JobKind::Reinstall,
                    Page::Download => JobKind::Boot,
                    Page::Format => JobKind::Format,
                };
            }
            "done" => self.last_result = Some(Ok(Finished { drive: "F:\\".into(), warnings: vec![] })),
            "error" => self.last_result = Some(Err("U 盘容量不足：镜像内容约 5.8 GB，U 盘仅 4.0 GB。".into())),
            "ready" => {
                self.last_result = Some(Ok(Finished { drive: "F:\\".into(), warnings: vec![] }));
                let lt = self.layout_text(cx);
                let fp = self.settings_fingerprint(cx);
                self.re.preview_ready(lt, fp);
            }
            _ => {}
        }
    }

    fn make_product_select(weak: WeakEntity<RBoot>, cx: &mut Context<Self>) -> Entity<SelectState<usize>> {
        let options: Vec<(usize, String)> =
            PRODUCTS.iter().enumerate().map(|(i, p)| (i, format!("{} · {}", p.name, p.arch.label()))).collect();
        cx.new(|_| {
            SelectState::new(select("product", "Windows 版本", options).selected(0).full_width(true).on_change(move |v, _w, cx| {
                weak.update(cx, |this, cx| {
                    this.product_index = v;
                    this.clear_download_result();
                    this.load_languages(cx);
                })
                .ok();
            }))
        })
    }

    // ---------------------------------------------------------------- 状态

    pub(crate) fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 关闭窗口前的检查：任务或重启倒计时进行中不允许关闭。返回 true 表示可以关闭。
    pub(crate) fn try_close(&mut self, _cx: &mut Context<Self>) -> bool {
        let counting = matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. });
        if self.download.task.is_some() {
            let msg = "ISO 下载尚未结束：请先取消下载或等待完成后再关闭窗口（暂停后仍需继续或取消）。".to_string();
            logging::fatal_message(&msg);
            return false;
        }
        if self.busy() || counting {
            let msg = if counting {
                "重启倒计时进行中：请先点击“取消重启”，再关闭窗口。".to_string()
            } else {
                "任务正在进行，关闭窗口会让 U 盘 / 磁盘停在半成品状态。请先点击“取消”并等待结束；格式化与 install.wim 拆分阶段无法取消，请耐心等待完成。".to_string()
            };
            // 不写 form_error：busy/倒计时时错误区不可见，且旧错误会盖住任务结果。
            logging::fatal_message(&msg);
            return false;
        }
        true
    }

    fn on_tick(&mut self, tick: u32, cx: &mut Context<Self>) {
        let download_was_active = self.download.task.is_some();
        self.poll_download(cx);
        if download_was_active {
            cx.notify();
        }
        if let Some(job) = &self.job {
            let snap = job.snapshot();
            if snap.finished.is_some() {
                let kind_name = match self.job_kind {
                    JobKind::Boot => "boot",
                    JobKind::Reinstall => "reinstall",
                    JobKind::Format => "format",
                };
                self.last_log = logging::save_job_log(kind_name, &snap);
            }
            if let Some(res) = snap.finished {
                let kind = self.job_kind;
                self.job = None;
                self.job_shutdown_guard = None;
                match (&res, kind) {
                    (Ok(f), JobKind::Reinstall) => {
                        let name = self.selected_disk_info().map(|d| d.display_name());
                        let usb = self.selected_disk_info().cloned();
                        let layout = self.layout_text(cx);
                        let fp = self.settings_fingerprint(cx);
                        let warnings = f.warnings.clone();
                        self.re.on_prepared(f.drive.clone(), usb, name, layout, fp, warnings, cx)
                    },
                    (_, JobKind::Format) => self.fm.reload_layout(),
                    _ => {}
                }
                // 其它页面写盘/格式化若改动了 Ready 所指 U 盘，必须让 Ready 失效。
                if let Ok(f) = &res
                    && !matches!(kind, JobKind::Reinstall)
                    && self.re.ready.as_ref().is_some_and(|r| same_drive(&r.drive, &f.drive))
                {
                    self.re.ready = None;
                }
                self.last_result = Some(res);
                self.refresh_disks_async(cx);
            }
            cx.notify();
        } else if tick.is_multiple_of(15) {
            self.refresh_disks_async(cx);
        }
        if self.re.tick() {
            cx.notify();
        }
    }

    pub(crate) fn refresh_disks_async(&self, cx: &mut Context<Self>) {
        // 任务进行中不扫描磁盘（避免与写盘 / 锁盘并发，也避免选中项被改动）；同一时刻只允许一个扫描
        if self.busy()
            || matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. })
            || self.refreshing.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let flag = self.refreshing.clone();
        cx.spawn(async move |this, cx| {
            let (disks, layouts) = cx
                .background_executor()
                .spawn(async {
                    let all = usb::enumerate_all(true);
                    let idx = LetterIndex::build();
                    let layouts: Vec<(u32, DiskLayout)> =
                        all.iter().filter_map(|d| diskinfo::read_layout_with(d.number, &idx).ok().map(|l| (d.number, l))).collect();
                    (all, layouts)
                })
                .await;
            flag.store(false, std::sync::atomic::Ordering::Release);
            this.update(cx, |app, cx| app.set_disks(disks, layouts, cx)).ok();
        })
        .detach();
    }
    fn set_disks(&mut self, all: Vec<UsbDisk>, layouts: Vec<(u32, DiskLayout)>, cx: &mut Context<Self>) {
        // 任务期间结果过期且可能改变选中项：丢弃，结束后会重新扫描
        if self.busy() {
            return;
        }
        if all == self.all_disks && layouts == self.layouts {
            return;
        }
        self.disks = all.iter().filter(|d| !d.is_protected && usb::bus_allowed(d.bus)).cloned().collect();
        let prev = self.selected_disk.filter(|n| self.disks.iter().any(|d| d.number == *n));
        self.selected_disk = prev.or(if self.disks.len() == 1 { Some(self.disks[0].number) } else { None });
        self.all_disks = all;
        self.layouts = layouts;
        // 仅调试版：RBOOT_FAKE_USB=1 注入一块假 U 盘，用于没有实体 U 盘时预览目标选择/确认/向导界面。
        #[cfg(debug_assertions)]
        if std::env::var_os("RBOOT_FAKE_USB").is_some() && self.disks.is_empty() {
            self.disks.push(UsbDisk {
                number: 9,
                vendor: "SanDisk".into(),
                product: "Ultra USB 3.0".into(),
                serial: "PREVIEW".into(),
                size: 32_000_000_000,
                sector_size: 512,
                removable_flag: true,
                letters: vec!['E'],
                bus: 7,
                is_protected: false,
            });
            self.selected_disk = Some(9);
        }
        // 仅调试版：RBOOT_FAKE_DATA_DISK=1 追加一块假的内置数据盘（仅供磁盘工具界面预览；不会出现在 USB 列表）。
        #[cfg(debug_assertions)]
        if std::env::var_os("RBOOT_FAKE_DATA_DISK").is_some() && !self.all_disks.iter().any(|d| d.number == 10) {
            let fake = UsbDisk {
                number: 10,
                vendor: "ST".into(),
                product: "Data Disk".into(),
                serial: "PREVIEW".into(),
                size: 500_000_000_000,
                sector_size: 512,
                removable_flag: false,
                letters: vec!['D', 'E'],
                bus: 11,
                is_protected: false,
            };
            let mk = |number: u32, offset: u64, length: u64, letter: char, label: &str| crate::diskinfo::PartEntry {
                number,
                offset,
                length,
                part_guid: [0u8; 16],
                mbr_type: 0,
                bootable: false,
                kind: "基本数据".into(),
                letter: Some(letter),
                label: label.into(),
                fs: "NTFS".into(),
            };
            let layout = DiskLayout {
                style: crate::diskinfo::PartStyle::Gpt,
                disk_id: "{PREVIEW-DATA-DISK}".into(),
                mbr_signature: 0,
                parts: vec![
                    mk(1, 1_048_576, 200_000_000_000, 'D', "Data"),
                    mk(2, 200_000_000_000, 299_000_000_000, 'E', "Docs"),
                ],
            };
            self.all_disks.push(fake);
            self.layouts.push((10, layout));
        }
        self.fm.on_disks_changed(&self.all_disks, &self.layouts);
        self.refresh_existing();
        cx.notify();
    }
    pub(crate) fn selected_disk_info(&self) -> Option<&UsbDisk> {
        self.selected_disk.and_then(|n| self.disks.iter().find(|d| d.number == n))
    }

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.busy() || matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. }) || self.page == page {
            return;
        }
        self.page = page;
        self.content_scroll.reset();
        self.form_error = None;
        self.last_result = None;
        match page {
            Page::Reinstall => {
                self.re.refresh_system_disk(cx);
                self.refresh_existing();
                self.refresh_local_isos(cx);
            }
            Page::Format => self.fm.on_disks_changed(&self.all_disks, &self.layouts),
            Page::Boot => self.refresh_local_isos(cx),
            Page::Download => {
                if matches!(self.lang_state, LangLoad::Idle) {
                    self.load_languages(cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn start_job(&mut self, kind: JobKind, cx: &mut Context<Self>, run: impl FnOnce(Arc<Shared>) + Send + 'static) {
        if matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. }) {
            return;
        }
        self.last_result = None;
        self.form_error = None;
        let sh = Shared::new();
        self.job = Some(sh.clone());
        self.job_kind = kind;
        let sh_worker = sh.clone();
        let spawned = std::thread::Builder::new().name("rboot-worker".into()).spawn(move || {
            // worker 内部 panic 时也要给界面一个结果，否则界面会永远停在“正在执行”并锁死
            let sh_panic = sh_worker.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || run(sh_worker)));
            if r.is_err() {
                sh_panic.finish(Err("内部错误：任务异常终止，详情见日志。U 盘 / 磁盘可能处于半成品状态，请重新制作。".into()));
            }
        });
        if let Err(e) = spawned {
            self.job = None;
            self.last_result = Some(Err(format!("无法启动后台任务：{e}")));
        } else {
            let reason = match kind {
                JobKind::Boot => "RBoot 正在制作启动盘（写盘 / 复制文件），完成后才能安全关机。",
                JobKind::Reinstall => "RBoot 正在写入重装 U 盘 / 应答文件，完成后才能安全关机。",
                JobKind::Format => "RBoot 正在格式化磁盘，完成后才能安全关机。",
            };
            match reboot::ShutdownGuard::new(reason) {
                Ok(g) => self.job_shutdown_guard = Some(g),
                Err(e) => logging::note(&format!("无法启用任务期间关机保护：{e}")),
            }
        }
        cx.notify();
    }
    pub(crate) fn load_languages(&mut self, cx: &mut Context<Self>) {
        self.lang_generation += 1;
        let generation = self.lang_generation;
        self.lang_state = LangLoad::Loading;
        self.lang_select = None;
        let edition = PRODUCTS[self.product_index].edition_id;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { download::fetch_languages(edition) }).await;
            this.update(cx, |app, cx| {
                if app.lang_generation != generation {
                    return;
                }
                match res {
                    Ok(list) => {
                        let idx = download::default_language_index(&list.langs);
                        app.lang_index = idx;
                        let options: Vec<(usize, String)> = list.langs.iter().enumerate().map(|(i, l)| (i, l.display.clone())).collect();
                        let weak = cx.entity().downgrade();
                        app.lang_select = Some(cx.new(|_| {
                            SelectState::new(select("lang", "语言", options).selected(idx).full_width(true).on_change(move |v, _w, cx| {
                                weak.update(cx, |this, cx| {
                                    this.lang_index = v;
                                    this.clear_download_result();
                                    cx.notify();
                                })
                                .ok();
                            }))
                        }));
                        app.lang_state = LangLoad::Ready(list);
                    }
                    Err(e) => app.lang_state = LangLoad::Failed(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---------------------------------------------------------------- 动作

    pub(crate) fn browse_iso(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 Windows ISO 镜像".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |app, cx| app.set_iso_path(p, cx)).ok();
            }
        })
        .detach();
    }

    pub(crate) fn set_iso_path(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        if self.download.completed.as_ref().is_some_and(|i| i.path != p) {
            self.clear_download_result();
        }
        self.iso_size = std::fs::metadata(&p).map(|m| m.len()).ok();
        self.iso_path = Some(p);
        self.form_error = None;
        self.last_result = None;
        cx.notify();
    }

    pub(crate) fn browse_download_dir(&mut self, cx: &mut Context<Self>) {
        if self.download.task.is_some() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择 ISO 下载目录".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |app, cx| {
                    app.download_dir = p;
                    app.clear_download_result();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------- 渲染骨架

    /// 工作区外壳：可滚动；任务进行中变暗并拦截鼠标。
    pub(crate) fn scroll_wrap(&self, col: impl IntoElement) -> AnyElement {
        let busy = self.busy() || matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. });
        // 滚动区域绝对定位铺满外层，保证高度受限、内容超出时真正可滚动
        let mut wrap = div()
            .id("content")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.content_scroll.handle)
            // 约束内容宽度：否则较长的无权/保护错误文案会把整列撑出窗口，导致右侧被裁剪。
            .child(div().w_full().min_w_0().px(px(28.)).py(px(24.)).child(col));
        if busy {
            wrap = wrap.opacity(0.5);
        }
        div()
            .relative()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .child(wrap)
            .child(self.content_scroll.element())
            .children(busy.then(|| div().absolute().top_0().left_0().size_full().occlude()))
            .into_any_element()
    }
    /// 以管理员身份重新启动自己；当前有任务/下载时不允许（避免中断）。
    pub(crate) fn relaunch_elevated(&mut self, cx: &mut Context<Self>) {
        if self.busy() || self.download.task.is_some() {
            return;
        }
        if winutil::relaunch_as_admin() {
            cx.quit();
        } else {
            self.form_error = Some("无法以管理员身份重新启动，请右键 RBoot 选择“以管理员身份运行”。".into());
            cx.notify();
        }
    }

    /// 写入类页面共用的唯一阻断提示：管理员不足 / 保护判定失败。
    pub(crate) fn write_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.elevated {
            let action = (!self.busy() && self.download.task.is_none()).then(|| {
                button("elevate-now", "以管理员身份重新启动")
                    .on_click(cx.listener(|this, _, _, cx| this.relaunch_elevated(cx)))
                    .into_any_element()
            });
            let text = if usb::protection_error().is_some() {
                "写入磁盘、确认受保护磁盘需要管理员权限；当前可以浏览和下载 ISO。"
            } else {
                "写入磁盘需要管理员权限；当前可以浏览和下载 ISO。"
            };
            return Some(self.notice(Icons::lock_closed(), pal::WARNING, "需要管理员权限", text, action));
        }
        if usb::protection_error().is_some() {
            let action = h_stack()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .child(button("rescan-disks", "重新扫描").on_click(cx.listener(|this, _, _, cx| this.refresh_disks_async(cx))))
                .child(button("notice-logs", "查看日志").on_click(|_, _, _| logging::open_dir()))
                .into_any_element();
            return Some(self.notice(
                Icons::lock_closed(),
                pal::DANGER,
                "无法确认受保护磁盘，写入已禁用",
                "为保护数据，没有读取到系统盘/引导盘信息。请重新扫描；仍然失败时查看日志。",
                Some(action),
            ));
        }
        None
    }

    fn render_top_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |page: Page, label: &'static str, cx: &mut Context<Self>| {
            let active = self.page == page;
            div()
                .id(label)
                .h_full()
                .px(px(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(c(if active { pal::ACCENT } else { pal::FG_MUTED }))
                .border_b_2()
                .border_color(if active { c(pal::ACCENT) } else { gpui::transparent_black() })
                .hover(|s| s.text_color(c(if active { pal::ACCENT } else { pal::FG })))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_page(page, cx)))
        };
        let tool = |id: &'static str, svg: gpui::Svg, label: &'static str| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(10.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(c(pal::FG_MUTED))
                .hover(|s| s.bg(c(pal::HOVER)).text_color(c(pal::FG)))
                .child(icon(svg, 14., pal::FG_MUTED))
                .child(label)
        };
        h_stack()
            .h(px(48.))
            .w_full()
            .flex_none()
            .items_center()
            .px(px(24.))
            .gap(px(4.))
            .bg(c(pal::SURFACE))
            .border_b_1()
            .border_color(c(pal::BORDER_SOFT))
            .child(
                h_stack()
                    .items_center()
                    .gap(px(8.))
                    .mr(px(12.))
                    .child(logo_mark(22.))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child("RBoot")),
            )
            .child(div().w(px(1.)).h(px(22.)).bg(c(pal::BORDER_SOFT)).mr(px(8.)))
            .child(tab(Page::Boot, "启动盘", cx))
            .child(tab(Page::Reinstall, "一键重装", cx))
            .child(tab(Page::Download, "下载 ISO", cx))
            .child(tab(Page::Format, "磁盘工具", cx))
            .child(div().flex_1())
            .child(
                tool("open-help", Icons::question_mark_circled(), "帮助").on_click(cx.listener(|this, _, _, cx| {
                    this.help_open = true;
                    cx.notify();
                })),
            )
            .child(tool("open-logs", Icons::file_text(), "日志").on_click(|_, _, _| logging::open_dir()))
    }

    fn render_help(&self, cx: &mut Context<Self>) -> AnyElement {
        let topic = |title: &'static str, lines: &'static [&'static str]| {
            let mut col = v_stack()
                .gap(px(4.))
                .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(title));
            for line in lines {
                col = col.child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(*line));
            }
            col
        };
        div()
            .id("help-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x0F172A59))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                this.help_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("help-panel")
                    .w(px(700.))
                    .max_h(px(640.))
                    .flex()
                    .flex_col()
                    .bg(c(pal::SURFACE))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(c(pal::BORDER))
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_stack()
                            .items_center()
                            .justify_between()
                            .px(px(24.))
                            .h(px(56.))
                            .flex_none()
                            .border_b_1()
                            .border_color(c(pal::BORDER_SOFT))
                            .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child("使用帮助"))
                            .child(
                                div()
                                    .id("help-close")
                                    .cursor_pointer()
                                    .p(px(6.))
                                    .rounded(px(6.))
                                    .hover(|s| s.bg(c(pal::HOVER)))
                                    .child(icon(Icons::cross_2(), 16., pal::FG_MUTED))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.help_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("help-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(24.))
                            .py(px(18.))
                            .child(
                                v_stack()
                                    .gap(px(16.))
                                    .child(topic("快速上手", &[
                                        "每个页面只做一件事：先选对象（U 盘 / 磁盘 / ISO），再看底部“将清空 / 将写入”的摘要，最后点右下角唯一的主按钮。",
                                        "主界面只保留现在必须知道的信息；原理、边缘情况和失败处理放在这里。",
                                    ]))
                                    .child(topic("启动盘", &[
                                        "会把所选 U 盘上的所有分区和数据清空，再写入 Windows 镜像；不会碰其它磁盘。",
                                        "Windows 镜像默认列出 Downloads 中的 ISO；也可以从其他目录选择，或把 ISO 拖入窗口。",
                                        "默认 GPT + FAT32 适合 UEFI；Legacy BIOS 需要 MBR 并写入 Legacy 引导码（使用镜像内的微软 bootsect）。",
                                        "大于 4GB 的 install.wim 会自动拆分；超过 FAT32 容量限制时按提示换方案。",
                                    ]))
                                    .child(topic("一键重装", &[
                                        "分两个阶段：先制作重装 U 盘（只写 U 盘，不动系统盘）；重启确认后才会清空系统盘并安装。",
                                        "系统盘 = 当前运行 Windows 的那块磁盘。系统分区占满整盘时，同一块盘上的其它分区（如 D:）也会消失；其它硬盘不受影响。",
                                        "UEFI 且 U 盘为 FAT 时通常可自动引导；Legacy 或 U 盘不是 FAT 时，重启后需手动选择 U 盘启动。",
                                        "守卫与令牌：重装 U 盘里的 WinPE 会核对磁盘号、固件模式、U 盘身份和一次性令牌；任何一项不一致都会停止并保留现场。",
                                        "如果重装被中止或失败，不要手动引导该 U 盘；请重新制作 U 盘，或删除 U 盘上的 rboot\\armed.flag 与 commit.flag。",
                                        "重启倒计时 20 秒内可以点“取消重启”；取消不会删除任何数据。",
                                    ]))
                                    .child(topic("下载 ISO", &[
                                        "从微软官方渠道获取原版 ISO；只接受 HTTPS 与官方下载域名。",
                                        "下载先写入 .part：暂停会保留并从当前进度继续；取消会删除未完成的 .part；网络失败保留 .part，可以再次开始续传。",
                                        "完成后会自动选中为启动盘/重装的本地镜像，并填入 SHA-256。",
                                        "下载任务独立于其它页面；未结束（运行或暂停）时关闭窗口会被阻止。",
                                    ]))
                                    .child(topic("磁盘与受保护盘", &[
                                        "磁盘工具可以清空整块磁盘并重新分区，也可以只格式化一个分区。",
                                        "正在运行 Windows 的磁盘、RBoot 所在磁盘、承载开机引导文件（ESP/活动分区）的磁盘只读；保护判定失败时所有磁盘都只读。",
                                        "整盘重建成 GPT 时不会创建 MSR 分区；MBR 只对 U 盘写活动标志；FAT32 有容量与 32GB 限制（整盘重建 FAT32 恒为快速格式化）。",
                                        "要重装当前系统，请使用“一键重装”，不要在磁盘工具里清空系统盘。",
                                    ]))
                                    .child(topic("管理员、日志与错误", &[
                                        "写入磁盘、读取受保护磁盘信息需要管理员权限；未提权时仍可浏览和下载 ISO。",
                                        "主界面只显示可行动的摘要；原始错误、详细日志和守卫日志在“日志”目录：%LOCALAPPDATA%\\RBoot\\logs。",
                                        "失败时先看底部提示；需要更多信息再打开日志。",
                                    ]))
                                    .child(topic("已知限制", &[
                                        "UEFI/GPT 与 Win11 24H2+ 的完整安装流程尚未在 VM 中端到端验证；Win10 Legacy BIOS 已验证。",
                                        "不支持 Ventoy；已有启动盘仅适用于标准 Windows 安装 U 盘；install.esd 或含 >4GB 文件的 ESD 不支持自动拆分。",
                                        "U 盘/物理盘写入有风险，请先备份；RBoot 不会替你备份数据。",
                                    ])),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for RBoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 帮助是独立模态：直接替换整个界面，避免底层导航被点击。
        if self.help_open {
            return v_stack()
                .id("rboot-root")
                .relative()
                .size_full()
                .bg(c(pal::CANVAS))
                .text_color(c(pal::FG))
                .font_family(UI_FONT)
                .text_size(px(13.))
                .child(self.render_help(cx))
                .into_any_element();
        }
        let (content, bottom) = match self.page {
            Page::Boot => (self.render_boot_content(cx), self.render_boot_bottom(cx)),
            Page::Reinstall => (self.render_reinstall_content(cx), self.render_reinstall_bottom(cx)),
            Page::Download => (self.render_download_content(cx), self.render_download_bottom(cx)),
            Page::Format => (self.render_format_content(cx), self.render_format_bottom(cx)),
        };
        let mut root = v_stack()
            .id("rboot-root")
            .relative()
            .size_full()
            .bg(c(pal::CANVAS))
            .text_color(c(pal::FG))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
                if let Some(p) = paths.paths().first()
                    && !this.busy()
                    && !matches!(this.re.reboot, reinstall::RebootPhase::Counting { .. })
                    && matches!(this.page, Page::Boot | Page::Reinstall)
                {
                    this.set_iso_path(p.clone(), cx);
                }
            }))
            .child(self.render_top_nav(cx))
            .child(
                h_stack()
                    .flex_1()
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .justify_center()
                    .child(
                        v_stack()
                            .w_full()
                            .max_w(px(1040.))
                            .h_full()
                            .min_h_0()
                            .child(div().flex().flex_1().min_h_0().child(content))
                            .child(bottom),
                    ),
            );
        if let Some(d) = &self.confirm {
            root = root.child(d.clone());
        }
        root.into_any_element()
    }
}
