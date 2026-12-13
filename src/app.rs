//! 基于 gpui + gpuikit 的主界面（VS Code Dark+ 风格工作台）。
//!
//! 布局：标题栏 / 活动栏（三大功能）/ 侧边栏（设备）/ 工作区 + 底部操作条 / 状态栏。
//! 三个页面：制作启动盘、一键全盘重装、硬盘格式工具。各页面代码在 `app/` 子模块中。

mod boot;
mod common;
mod format_page;
mod layout_editor;
mod reinstall;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpuikit::elements::checkbox::{Checkbox, checkbox};
use gpuikit::elements::dialog::DialogState;
use gpuikit::elements::select::{SelectState, select};
use gpuikit::elements::toggle_group::{ToggleGroup, ToggleGroupChanged, toggle_group, toggle_option};
use gpuikit::icons::Icons;
use gpuikit::input::InputState;
use gpuikit::layout::{h_stack, v_stack};

use crate::disk::Scheme;
use crate::diskinfo::{self, DiskLayout, LetterIndex};
use crate::download::{self, LangList, PRODUCTS};
use crate::logging;
use crate::theme::{c, pal};
use crate::usb::{self, UsbDisk};
use crate::widgets::*;
use crate::winutil;
use crate::writer::{Finished, Shared};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    Boot,
    Reinstall,
    Format,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum JobKind {
    Boot,
    Reinstall,
    Format,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SourceMode {
    Local,
    Online,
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

    // 镜像来源（启动盘 / 一键重装共用）
    source_mode: SourceMode,
    iso_path: Option<PathBuf>,
    iso_size: Option<u64>,
    sha_input: Entity<InputState>,
    product_select: Entity<SelectState<usize>>,
    product_index: usize,
    lang_state: LangLoad,
    lang_select: Option<Entity<SelectState<usize>>>,
    lang_index: usize,
    lang_generation: u64,
    download_dir: PathBuf,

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
    list_scroll: Scrollbar,

    // 任务
    job: Option<Arc<Shared>>,
    job_kind: JobKind,
    last_log: Option<PathBuf>,
    refreshing: Arc<std::sync::atomic::AtomicBool>,
    last_result: Option<Result<Finished, String>>,
    confirm: Option<Entity<DialogState>>,
    form_error: Option<String>,
    _subs: Vec<Subscription>,
}

fn default_download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(|| PathBuf::from("."))
}

impl RBoot {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        let mut subs = Vec::new();

        let scheme_group = cx.new(|_| {
            toggle_group("scheme", vec![toggle_option(Scheme::Gpt, "GPT  (UEFI，推荐)"), toggle_option(Scheme::Mbr, "MBR  (UEFI + Legacy BIOS)")])
                .selected_value(Scheme::Gpt)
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
            source_mode: SourceMode::Local,
            iso_path: None,
            iso_size: None,
            sha_input,
            product_select,
            product_index: 0,
            lang_state: LangLoad::Idle,
            lang_select: None,
            lang_index: 0,
            lang_generation: 0,
            download_dir: default_download_dir(),
            all_disks: Vec::new(),
            layouts: Vec::new(),
            disks: Vec::new(),
            selected_disk: None,
            scheme: Scheme::Gpt,
            scheme_group,
            label_input,
            legacy_bios,
            re,
            fm,
            content_scroll: Scrollbar::new(),
            list_scroll: Scrollbar::new(),
            job: None,
            job_kind: JobKind::Boot,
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
        #[cfg(debug_assertions)]
        this.apply_dev_preview(cx);
        this
    }

    /// 仅调试版：RBOOT_PAGE=reinstall|format、RBOOT_PREVIEW=iso|job|done|error 用于预览界面状态（不会执行任何写入）。
    #[cfg(debug_assertions)]
    fn apply_dev_preview(&mut self, cx: &mut Context<Self>) {
        match std::env::var("RBOOT_PAGE").as_deref() {
            Ok("reinstall") => self.set_page(Page::Reinstall, cx),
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
    pub(crate) fn try_close(&mut self, cx: &mut Context<Self>) -> bool {
        let counting = matches!(self.re.reboot, reinstall::RebootPhase::Counting { .. });
        if self.busy() || counting {
            self.form_error = Some(if counting {
                "重启倒计时进行中：请先点击“取消重启”，再关闭窗口。".to_string()
            } else {
                "任务正在进行，关闭窗口会让 U 盘 / 磁盘停在半成品状态。请先点击“取消”并等待结束；格式化与 install.wim 拆分阶段无法取消，请耐心等待完成。".to_string()
            });
            cx.notify();
            return false;
        }
        true
    }

    fn on_tick(&mut self, tick: u32, cx: &mut Context<Self>) {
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
                match (&res, kind) {
                    (Ok(f), JobKind::Reinstall) => {
                        let name = self.selected_disk_info().map(|d| d.display_name());
                        let layout = self.layout_text(cx);
                        let fp = self.settings_fingerprint(cx);
                        self.re.on_prepared(f.drive.clone(), name, layout, fp, cx)
                    },
                    (_, JobKind::Format) => self.fm.reload_layout(),
                    _ => {}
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
        if self.busy() || self.refreshing.swap(true, std::sync::atomic::Ordering::AcqRel) {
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
        self.fm.on_disks_changed(&self.all_disks, &self.layouts);
        self.refresh_existing();
        cx.notify();
    }
    pub(crate) fn selected_disk_info(&self) -> Option<&UsbDisk> {
        self.selected_disk.and_then(|n| self.disks.iter().find(|d| d.number == n))
    }

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.busy() || self.page == page {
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
            }
            Page::Format => self.fm.on_disks_changed(&self.all_disks, &self.layouts),
            Page::Boot => {}
        }
        if page != Page::Format && self.source_mode == SourceMode::Online && matches!(self.lang_state, LangLoad::Idle) {
            self.load_languages(cx);
        }
        cx.notify();
    }

    pub(crate) fn start_job(&mut self, kind: JobKind, cx: &mut Context<Self>, run: impl FnOnce(Arc<Shared>) + Send + 'static) {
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

    pub(crate) fn set_source(&mut self, mode: SourceMode, cx: &mut Context<Self>) {
        if self.source_mode == mode || self.busy() {
            return;
        }
        self.source_mode = mode;
        if mode == SourceMode::Online && matches!(self.lang_state, LangLoad::Idle) {
            self.load_languages(cx);
        }
        cx.notify();
    }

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
        self.iso_size = std::fs::metadata(&p).map(|m| m.len()).ok();
        self.iso_path = Some(p);
        self.source_mode = SourceMode::Local;
        self.form_error = None;
        cx.notify();
    }

    pub(crate) fn browse_download_dir(&mut self, cx: &mut Context<Self>) {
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
        let busy = self.busy();
        // 滚动区域绝对定位铺满外层，保证高度受限、内容超出时真正可滚动
        let mut wrap = div()
            .id("content")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.content_scroll.handle)
            .child(col);
        if busy {
            wrap = wrap.opacity(0.5);
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(wrap)
            .child(self.content_scroll.element())
            .children(busy.then(|| div().absolute().top_0().left_0().size_full().occlude()))
            .into_any_element()
    }
    fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, svg: gpui::Svg, label: &str, page: Page, cx: &mut Context<Self>| {
            activity_item(id, svg, label, self.page == page).on_click(cx.listener(move |this, _, _, cx| this.set_page(page, cx)))
        };
        v_stack()
            .w(px(66.))
            .h_full()
            .flex_none()
            .bg(c(pal::ACTIVITY))
            .child(item("act-boot", Icons::disc(), "启动盘", Page::Boot, cx))
            .child(item("act-reinstall", Icons::rocket(), "一键重装", Page::Reinstall, cx))
            .child(item("act-format", Icons::database(), "磁盘工具", Page::Format, cx))
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let bg = if self.elevated { pal::STATUSBAR } else { pal::STATUSBAR_WARN };
        let state = if self.busy() { "正在执行…" } else { "就绪" };
        let right = match self.page {
            Page::Boot => format!("FAT32 · {}", if self.scheme == Scheme::Mbr { "MBR" } else { "GPT" }),
            Page::Reinstall => {
                format!("{} · 全盘重装", if crate::diskinfo::is_uefi() { "UEFI" } else { "Legacy BIOS" })
            }
            Page::Format => format!("{} 块磁盘", self.fm.disks.len()),
        };
        h_stack()
            .h(px(24.))
            .w_full()
            .flex_none()
            .items_center()
            .justify_between()
            .bg(c(bg))
            .child(
                h_stack()
                    .h_full()
                    .items_center()
                    .child(status_item(
                        Some(if self.elevated { Icons::lock_closed() } else { Icons::lock_open_1() }),
                        if self.elevated { "管理员" } else { "非管理员" },
                    ))
                    .child(status_item(Some(Icons::activity_log()), state))
                    .child(status_item(Some(Icons::layers()), format!("{} 个 USB 设备", self.disks.len()))),
            )
            .child(
                h_stack()
                    .h_full()
                    .items_center()
                    .child(status_item(None, right))
                    .child(
                        div()
                            .id("open-logs")
                            .h_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(gpui::rgba(0xffffff26)))
                            .child(status_item(Some(Icons::file_text()), "日志"))
                            .on_click(|_, _, _| logging::open_dir()),
                    )
                    .child(status_item(None, format!("RBoot v{VERSION}"))),
            )
    }
}

impl Render for RBoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (sidebar, content, bottom) = match self.page {
            Page::Boot => (self.render_boot_sidebar(cx), self.render_boot_content(cx), self.render_boot_bottom(cx)),
            Page::Reinstall => (self.render_reinstall_sidebar(cx), self.render_reinstall_content(cx), self.render_reinstall_bottom(cx)),
            Page::Format => (self.render_format_sidebar(cx), self.render_format_content(cx), self.render_format_bottom(cx)),
        };
        let mut root = v_stack()
            .id("rboot-root")
            .size_full()
            .bg(c(pal::EDITOR))
            .text_color(c(pal::FG))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
                if let Some(p) = paths.paths().first()
                    && !this.busy()
                    && this.page != Page::Format
                {
                    this.set_iso_path(p.clone(), cx);
                }
            }))
            .child(title_bar("RBoot — Windows 启动盘 · 一键重装 · 磁盘工具"))
            .child(
                h_stack()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_activity_bar(cx))
                    .child(sidebar)
                    .child(v_stack().flex_1().min_w_0().h_full().child(content).child(bottom)),
            )
            .child(self.render_status_bar());
        if let Some(d) = &self.confirm {
            root = root.child(d.clone());
        }
        let _: Option<&App> = None;
        root
    }
}
