//! 后台工作线程：（可选）在线下载 / 校验 ISO，然后调用 writer 制作启动盘。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::disk::Scheme;
use crate::download::{self, Arch};
use crate::usb::{UsbDisk, human_size};
use crate::writer::{self, JobOptions, Shared};

#[derive(Clone)]
pub enum Source {
    Local(PathBuf),
    Online { session: String, sku: String, arch: Arch, dir: PathBuf },
}

#[derive(Clone)]
pub struct Plan {
    pub source: Source,
    pub expected_sha256: Option<String>,
    pub disk: UsbDisk,
    pub scheme: Scheme,
    pub label: String,
    pub legacy_bios: bool,
    pub unattend: Option<crate::unattend::UnattendConfig>,
}

pub fn normalize_sha(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if t.is_empty() { None } else { Some(t) }
}

pub fn run(plan: Plan, sh: Arc<Shared>) {
    match prepare_iso(&plan, &sh) {
        Ok(iso) => {
            if sh.is_cancelled() {
                sh.finish(Err("已取消".into()));
                return;
            }
            writer::run(
                JobOptions {
                    iso,
                    disk: plan.disk.clone(),
                    scheme: plan.scheme,
                    label: plan.label.clone(),
                    legacy_bios: plan.legacy_bios,
                    unattend: plan.unattend.clone(),
                },
                sh,
            );
        }
        Err(e) => {
            sh.log(&format!("失败：{e}"));
            sh.finish(Err(e));
        }
    }
}

fn prepare_iso(plan: &Plan, sh: &Shared) -> Result<PathBuf, String> {
    let (iso, sha) = match &plan.source {
        Source::Local(p) => {
            if !p.is_file() {
                return Err(format!("找不到 ISO 文件：{}", p.display()));
            }
            (p.clone(), None)
        }
        Source::Online { session, sku, arch, dir } => {
            sh.set("正在向微软服务器请求官方下载链接", 0.0, "");
            let links = download::fetch_links(session, sku)?;
            let link = links
                .iter()
                .find(|l| l.arch == *arch)
                .or_else(|| links.first())
                .ok_or("没有可用的下载链接")?;
            sh.log(&format!("官方直链：{}", link.url.split('?').next().unwrap_or("")));
            sh.set("正在下载 Windows ISO（微软官方服务器）", 0.0, "");
            let begin = Instant::now();
            let mut base: Option<u64> = None;
            let d = download::download(&link.url, dir, &sh.cancel, |done, total| {
                let base = *base.get_or_insert(done);
                let secs = begin.elapsed().as_secs_f64().max(0.001);
                let speed = (done.saturating_sub(base)) as f64 / secs;
                let f = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                sh.progress(
                    f,
                    &format!("{} / {} · {}/s", human_size(done), human_size(total), human_size(speed as u64)),
                );
            })?;
            sh.log(&format!("下载完成：{}（{}）", d.path.display(), human_size(d.bytes)));
            sh.log(&format!("SHA-256：{}", d.sha256));
            (d.path, Some(d.sha256))
        }
    };

    if let Some(expected) = &plan.expected_sha256 {
        let actual = match sha {
            Some(s) => s,
            None => {
                sh.set("正在校验 ISO 的 SHA-256", 0.0, "");
                let mut last = 0u64;
                let s = download::sha256_file(&iso, &sh.cancel, |done, total| {
                    if done - last > 64 << 20 || done == total {
                        last = done;
                        sh.progress(done as f32 / total.max(1) as f32, &format!("{} / {}", human_size(done), human_size(total)));
                    }
                })?;
                sh.log(&format!("SHA-256：{s}"));
                s
            }
        };
        if &actual != expected {
            return Err(format!("SHA-256 校验失败：\n期望 {expected}\n实际 {actual}\n镜像可能已损坏或被篡改。"));
        }
        sh.log("SHA-256 校验通过");
    }
    Ok(iso)
}
