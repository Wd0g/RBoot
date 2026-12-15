//! 页面：在线下载 Windows ISO（独立于启动盘 / 一键重装）。
//!
//! 默认保存到当前用户 Downloads；下载完成后自动设为启动盘/一键重装的本地 ISO。
//! 支持进度展示、暂停/继续与取消：暂停保留 `.part` 并停止读写；取消停止并清理 `.part`。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui::{AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px};
use gpuikit::elements::button::button;
use gpuikit::elements::progress::progress;
use gpuikit::icons::Icons;
use gpuikit::layout::{h_stack, v_stack};

use super::{LangLoad, Page, RBoot};
use crate::download::{self, Arch, PRODUCTS};
use crate::theme::{c, pal};
use crate::usb::human_size;
use crate::widgets::*;
use crate::writer::{Finished, Shared};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DownloadPhase {
    Idle,
    Running,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug)]
pub(crate) struct DownloadedInfo {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

pub(crate) struct DownloadUi {
    pub task: Option<Arc<Shared>>,
    pub pause: Arc<AtomicBool>,
    pub phase: DownloadPhase,
    pub cancel_requested: bool,
    pub completed: Option<DownloadedInfo>,
    pub error: Option<String>,
}

impl DownloadUi {
    pub(crate) fn new() -> Self {
        Self {
            task: None,
            pause: Arc::new(AtomicBool::new(false)),
            phase: DownloadPhase::Idle,
            cancel_requested: false,
            completed: None,
            error: None,
        }
    }
}

#[cfg(debug_assertions)]
fn debug_download_url() -> Option<String> {
    std::env::var("RBOOT_DL_URL").ok().filter(|s| !s.trim().is_empty())
}
#[cfg(not(debug_assertions))]
fn debug_download_url() -> Option<String> {
    None
}

impl RBoot {
    pub(crate) fn download_ready(&self) -> bool {
        self.download.task.is_none() && (debug_download_url().is_some() || matches!(self.lang_state, LangLoad::Ready(_)))
    }

    fn set_download_controls_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.product_select.update(cx, |s, cx| {
            s.set_disabled(disabled, cx);
        });
        if let Some(sel) = &self.lang_select {
            sel.update(cx, |s, cx| {
                s.set_disabled(disabled, cx);
            });
        }
    }

    fn download_dest_dir(&self) -> PathBuf {
        self.download_dir.clone()
    }

    /// 启动（或重新开始）下载。暂停由 `pause` 标志控制，不结束任务；取消会结束任务并清理 `.part`。
    pub(crate) fn start_download(&mut self, cx: &mut Context<Self>) {
        if self.download.task.is_some() {
            return;
        }
        let debug_url = debug_download_url();
        let (session, sku) = if debug_url.is_some() {
            (String::new(), String::new())
        } else {
            let LangLoad::Ready(list) = &self.lang_state else {
                self.download.error = Some("语言列表尚未加载完成，请稍候或点击“重试”".into());
                self.download.phase = DownloadPhase::Failed;
                cx.notify();
                return;
            };
            let Some(lang) = list.langs.get(self.lang_index) else {
                self.download.error = Some("请选择语言".into());
                self.download.phase = DownloadPhase::Failed;
                cx.notify();
                return;
            };
            (list.session.clone(), lang.sku.clone())
        };
        let product = PRODUCTS[self.product_index];
        let dir = self.download_dest_dir();
        let sh = Shared::new();
        sh.set("准备下载 Windows ISO", 0.0, "");
        self.download.pause.store(false, Ordering::Relaxed);
        self.download.cancel_requested = false;
        self.download.completed = None;
        self.download.error = None;
        self.download.phase = DownloadPhase::Running;
        self.download.task = Some(sh.clone());
        self.set_download_controls_disabled(true, cx);

        let pause = self.download.pause.clone();
        let name = product.name;
        let arch = product.arch;
        let spawned = std::thread::Builder::new().name("rboot-download".into()).spawn(move || {
            let sh_panic = sh.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                run_download(&sh, &pause, dir, name, session, sku, arch, debug_url)
            }));
            match r {
                Ok(res) => sh_panic.finish(res),
                Err(_) => sh_panic.finish(Err("内部错误：下载任务异常终止，已保留 .part 以便重试。".into())),
            }
        });
        if let Err(e) = spawned {
            self.download.task = None;
            self.download.phase = DownloadPhase::Failed;
            self.download.error = Some(format!("无法启动下载线程：{e}"));
            self.set_download_controls_disabled(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn pause_download(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = &self.download.task
            && self.download.phase == DownloadPhase::Running
            && !self.download.cancel_requested
        {
            self.download.pause.store(true, Ordering::Relaxed);
            self.download.phase = DownloadPhase::Paused;
            task.log("已暂停（保留 .part，可继续下载）");
            cx.notify();
        }
    }

    pub(crate) fn resume_download(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = &self.download.task
            && self.download.phase == DownloadPhase::Paused
            && !self.download.cancel_requested
        {
            self.download.pause.store(false, Ordering::Relaxed);
            self.download.phase = DownloadPhase::Running;
            task.log("继续下载");
            cx.notify();
        }
    }

    pub(crate) fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = &self.download.task {
            self.download.cancel_requested = true;
            self.download.pause.store(false, Ordering::Relaxed);
            task.cancel.store(true, Ordering::Relaxed);
            task.log("正在取消下载并清理未完成文件…");
            cx.notify();
        }
    }

    /// 轮询下载任务；完成时自动选中为本地镜像、填入 SHA-256，失败/取消进入对应状态。
    pub(crate) fn poll_download(&mut self, cx: &mut Context<Self>) {
        let Some(task) = &self.download.task else { return };
        let snap = task.snapshot();
        let Some(res) = snap.finished else { return };
        self.download.task = None;
        self.download.cancel_requested = false;
        self.download.pause.store(false, Ordering::Relaxed);
        self.set_download_controls_disabled(false, cx);
        match res {
            Ok(f) => {
                let path = PathBuf::from(&f.drive);
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let sha256 = f.warnings.first().cloned().unwrap_or_default();
                self.download.phase = DownloadPhase::Completed;
                self.download.error = None;
                self.download.completed = Some(DownloadedInfo { path: path.clone(), sha256: sha256.clone(), bytes });
                self.iso_path = Some(path);
                self.iso_size = Some(bytes);
                if !sha256.is_empty() {
                    self.sha_input.update(cx, |s, cx| s.set_content(sha256.clone(), cx));
                }
                self.refresh_local_isos(cx);
            }
            Err(e) => {
                self.download.completed = None;
                if Self::is_cancel_error(&e) {
                    self.download.phase = DownloadPhase::Cancelled;
                    self.download.error = None;
                } else {
                    self.download.phase = DownloadPhase::Failed;
                    self.download.error = Some(e);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn reset_download_dir(&mut self, cx: &mut Context<Self>) {
        if self.download.task.is_some() {
            return;
        }
        self.download_dir = super::default_download_dir();
        self.clear_download_result();
        cx.notify();
    }

    /// 更改版本/语言/目录或手动改选 ISO 后，清除已经过期的下载结果/错误，避免“完成”面板还指向旧文件。
    pub(crate) fn clear_download_result(&mut self) {
        if self.download.task.is_some() {
            return;
        }
        self.download.completed = None;
        self.download.error = None;
        if matches!(self.download.phase, DownloadPhase::Completed | DownloadPhase::Failed | DownloadPhase::Cancelled) {
            self.download.phase = DownloadPhase::Idle;
        }
    }

    pub(crate) fn render_download_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let lang_el: AnyElement = match &self.lang_state {
            LangLoad::Idle | LangLoad::Loading => div()
                .h(px(32.))
                .flex()
                .items_center()
                .gap_2()
                .text_color(c(pal::FG_MUTED))
                .child(icon(Icons::update(), 14., pal::FG_MUTED))
                .child("正在获取语言列表…")
                .into_any_element(),
            LangLoad::Failed(e) => v_stack()
                .gap(px(4.))
                .child(h_stack().items_start().gap_2().child(icon(Icons::exclamation_triangle(), 14., pal::WARNING)).child(div().flex_1().text_size(px(12.)).text_color(c(pal::WARNING)).child(e.clone())))
                .child(div().child(button("dl-retry-lang", "重试").on_click(cx.listener(|this, _, _, cx| this.load_languages(cx)))))
                .into_any_element(),
            LangLoad::Ready(_) => match &self.lang_select {
                Some(s) => s.clone().into_any_element(),
                None => div().into_any_element(),
            },
        };
        let active = self.download.task.is_some();
        let dir_panel = Self::panel().gap(px(8.)).child(
            v_stack()
                .gap(px(6.))
                .child(field_label("保存位置"))
                .child(
                    h_stack()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .h(px(32.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .border_1()
                                .border_color(c(pal::BORDER))
                                .rounded(px(6.))
                                .bg(c(pal::SURFACE))
                                .text_color(c(pal::FG))
                                .child(self.download_dir.display().to_string()),
                        )
                        .child(
                            button("dl-browse-dir", "更改…")
                                .disabled(active)
                                .on_click(cx.listener(|this, _, _, cx| this.browse_download_dir(cx))),
                        )
                        .child(
                            button("dl-reset-dir", "恢复默认")
                                .disabled(active || self.download_dir == super::default_download_dir())
                                .on_click(cx.listener(|this, _, _, cx| this.reset_download_dir(cx))),
                        ),
                ),
        );
        let version_panel = Self::panel().gap(px(12.)).child(
            h_stack()
                .gap_4()
                .child(v_stack().flex_1().gap(px(6.)).child(field_label("Windows 版本")).child(self.product_select.clone()))
                .child(v_stack().flex_1().gap(px(6.)).child(field_label("语言")).child(lang_el)),
        );

        let mut col = v_stack()
            .gap(px(20.))
            .child(page_header("下载 ISO", "从微软官方获取原版 Windows 镜像，完成后自动选中。"))
            .child(v_stack().gap(px(8.)).child(step_header(1, "版本与语言", None)).child(version_panel))
            .child(v_stack().gap(px(8.)).child(step_header(2, "保存位置", None)).child(dir_panel));

        if active {
            col = col.child(v_stack().gap(px(8.)).child(step_header(3, "下载进度", None)).child(self.render_download_progress(cx)));
        } else if let Some(info) = &self.download.completed {
            let name = info.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let mut result = Self::panel()
                .gap(px(8.))
                .child(
                    h_stack()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(Icons::check_circled(), 18., pal::SUCCESS))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child("ISO 已就绪并选中"))
                        .child(chip(human_size(info.bytes), pal::FG_MUTED, pal::SUCCESS)),
                )
                .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(name))
                .child(div().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(info.path.display().to_string()));
            if !info.sha256.is_empty() {
                result = result.child(div().text_size(px(11.)).font_family(MONO_FONT).text_color(c(pal::FG_MUTED)).child(format!("SHA-256  {}", info.sha256)));
            }
            result = result.child(
                h_stack()
                    .gap(px(6.))
                    .child(
                        button("dl-open-dir", "打开下载目录")
                            .on_click(cx.listener(|this, _, _, _| crate::logging::open_path(&this.download_dir))),
                    )
                    .child(
                        button("dl-go-reinstall", "去一键重装")
                            .on_click(cx.listener(|this, _, _, cx| this.set_page(Page::Reinstall, cx))),
                    ),
            );
            col = col.child(v_stack().gap(px(8.)).child(step_header(3, "下载完成", None)).child(result));
        } else if let Some(e) = &self.download.error {
            col = col.child(v_stack().gap(px(8.)).child(step_header(3, "下载状态", None)).child(self.notice(
                Icons::cross_circled(),
                pal::ERROR,
                "下载未完成",
                &format!("{} 未完成的部分会保留（如有），点右下角“重试下载”可续传。", friendly_download_error(e)),
                None,
            )));
        } else if self.download.phase == DownloadPhase::Cancelled {
            col = col.child(v_stack().gap(px(8.)).child(step_header(3, "下载状态", None)).child(self.notice(
                Icons::info_circled(),
                pal::WARNING,
                "已取消下载",
                "未完成的 .part 已清理；可以重新开始下载。",
                None,
            )));
        }
        self.scroll_wrap(col)
    }

    fn render_download_progress(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(job) = &self.download.task else {
            return div().into_any_element();
        };
        let s = job.snapshot();
        let paused = self.download.phase == DownloadPhase::Paused;
        let cancelling = self.download.cancel_requested;
        let title = if cancelling {
            "正在取消…".to_string()
        } else if paused {
            "已暂停".to_string()
        } else {
            s.stage.clone()
        };
        let pct = format!("{:.0}%", s.fraction * 100.0);
        Self::panel()
            .gap(px(10.))
            .child(
                h_stack()
                    .items_center()
                    .justify_between()
                    .child(
                        h_stack()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(if paused { Icons::pause() } else { Icons::update() }, 16., pal::ACCENT))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(SharedString::from(title))),
                    )
                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(pal::FG)).child(pct)),
            )
            .child(progress(s.fraction).height(px(6.)))
            .child(
                h_stack()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(SharedString::from(s.detail.clone())))
                    .child(
                        button("dl-cancel", if cancelling { "正在取消…" } else { "取消下载" })
                            .disabled(cancelling)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_download(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_download_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.download.task.is_some();
        let paused = self.download.phase == DownloadPhase::Paused;
        let cancelling = self.download.cancel_requested;
        let product = PRODUCTS[self.product_index];
        let dest = self.download_dir.display().to_string();

        let (headline, detail, label, icon, enabled): (String, String, &'static str, gpui::Svg, bool) = if active {
            if cancelling {
                ("正在取消".into(), "正在清理未完成文件…".into(), "正在取消…", Icons::update(), false)
            } else if paused {
                ("已暂停".into(), "点“继续下载”从当前进度恢复".into(), "继续下载", Icons::play(), true)
            } else {
                ("正在下载".into(), format!("{} → {dest}", product.name), "暂停下载", Icons::pause(), true)
            }
        } else if let Some(info) = &self.download.completed {
            let name = info.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            ("ISO 已就绪".into(), format!("{name} 已选中为本地镜像"), "去制作启动盘", Icons::rocket(), true)
        } else if self.download.error.is_some() {
            ("下载未完成".into(), "已下载的部分保留，可继续下载".into(), "重试下载", Icons::download(), self.download_ready())
        } else if self.download.phase == DownloadPhase::Cancelled {
            ("已取消".into(), "未完成的 .part 已清理".into(), "重新下载", Icons::download(), self.download_ready())
        } else if self.download_ready() {
            ("将下载".into(), format!("{} → {dest}", product.name), "开始下载", Icons::download(), true)
        } else if matches!(self.lang_state, LangLoad::Failed(_)) {
            ("无法开始".into(), "语言列表获取失败，请重试".into(), "开始下载", Icons::download(), false)
        } else {
            ("准备下载".into(), "正在获取语言列表…".into(), "开始下载", Icons::download(), false)
        };

        let left = v_stack()
            .gap(px(2.))
            .child(div().text_size(px(12.)).text_color(c(pal::FG_MUTED)).child(headline))
            .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(c(pal::FG)).child(detail))
            .into_any_element();
        let hero = hero_button("dl-primary", label, icon, enabled).on_click(cx.listener(|this, _, _, cx| {
            if this.download.task.is_some() {
                if this.download.cancel_requested {
                    return;
                }
                if this.download.phase == DownloadPhase::Paused {
                    this.resume_download(cx);
                } else {
                    this.pause_download(cx);
                }
            } else if this.download.completed.is_some() {
                this.set_page(Page::Boot, cx);
            } else if this.download_ready() {
                this.start_download(cx);
            }
        }));
        self.action_bar(left, hero)
    }
}

/// 把底层网络错误转成人话；原始错误仍在日志里。
fn friendly_download_error(e: &str) -> String {
    let low = e.to_ascii_lowercase();
    if low.contains("connection") || low.contains("native_tls") || low.contains("timed out") || low.contains("dns") || low.contains("网络") {
        "网络连接失败，请检查网络后重试。".into()
    } else if e.trim().is_empty() {
        "下载没有完成，请重试。".into()
    } else {
        e.to_string()
    }
}

fn run_download(
    sh: &Shared,
    pause: &AtomicBool,
    dir: PathBuf,
    product: &str,
    session: String,
    sku: String,
    arch: Arch,
    debug_url: Option<String>,
) -> Result<Finished, String> {
    let url = if let Some(u) = debug_url {
        sh.log("调试模式：使用 RBOOT_DL_URL 指定地址");
        u
    } else {
        sh.set("正在向微软服务器请求官方下载链接", 0.0, "");
        let links = download::fetch_links(&session, &sku)?;
        let link = download::pick_link(&links, arch)?;
        sh.log(&format!("官方直链：{}", link.url.split('?').next().unwrap_or("")));
        sh.log(&format!("实际下载架构：{}", link.arch.label()));
        link.url.clone()
    };
    if sh.is_cancelled() {
        return Err("已取消下载".into());
    }
    let name = download::file_name_from_url(&url);
    let final_path = dir.join(&name);
    let part_path = dir.join(format!("{name}.part"));
    let existed = final_path.is_file() && !part_path.exists();
    if existed {
        sh.log(&format!("目标 ISO 已存在：{}", final_path.display()));
        sh.set("ISO 已存在，直接使用", 1.0, &format!("{product} · {}", final_path.display()));
        return Ok(Finished { drive: final_path.to_string_lossy().to_string(), warnings: Vec::new() });
    }

    sh.set("正在下载 Windows ISO（微软官方服务器）", 0.0, product);
    let mut speed_begin = Instant::now();
    let mut speed_total = 0u64;
    let mut base: Option<u64> = None;
    let result = download::download(&url, &dir, &sh.cancel, pause, |done, total| {
        if total != speed_total {
            speed_total = total;
            speed_begin = Instant::now();
            base = None;
        }
        let base = *base.get_or_insert(done);
        let secs = speed_begin.elapsed().as_secs_f64().max(0.001);
        let speed = (done.saturating_sub(base)) as f64 / secs;
        let f = if total > 0 { done as f32 / total as f32 } else { 0.0 };
        sh.progress(f, &format!("{} / {} · {}/s", human_size(done), human_size(total), human_size(speed as u64)));
    });
    match result {
        Ok(d) => {
            sh.log(&format!("下载完成：{}（{}）", d.path.display(), human_size(d.bytes)));
            sh.log(&format!("SHA-256：{}", d.sha256));
            Ok(Finished { drive: d.path.to_string_lossy().to_string(), warnings: vec![d.sha256] })
        }
        Err(e) => {
            if sh.is_cancelled() {
                let _ = std::fs::remove_file(&part_path);
                Err("已取消下载（未完成的 .part 已清理）".into())
            } else {
                Err(e)
            }
        }
    }
}
