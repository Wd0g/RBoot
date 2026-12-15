//! 后台工作线程：校验 ISO，然后调用 writer 制作启动盘 / 重装 U 盘。

use std::path::PathBuf;
use std::sync::Arc;

use crate::disk::Scheme;
use crate::download;
use crate::usb::{UsbDisk, human_size};
use crate::writer::{self, JobOptions, Shared};

#[derive(Clone)]
pub enum Source {
    Local(PathBuf),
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
    let iso = match &plan.source {
        Source::Local(p) => {
            if !p.is_file() {
                return Err(format!("找不到 ISO 文件：{}", p.display()));
            }
            p.clone()
        }
    };

    if let Some(expected) = &plan.expected_sha256 {
        sh.set("正在校验 ISO 的 SHA-256", 0.0, "");
        let mut last = 0u64;
        let actual = download::sha256_file(&iso, &sh.cancel, |done, total| {
            if done - last > 64 << 20 || done == total {
                last = done;
                sh.progress(done as f32 / total.max(1) as f32, &format!("{} / {}", human_size(done), human_size(total)));
            }
        })?;
        sh.log(&format!("SHA-256：{actual}"));
        if &actual != expected {
            return Err(format!("SHA-256 校验失败：\n期望 {expected}\n实际 {actual}\n镜像可能已损坏或被篡改。"));
        }
        sh.log("SHA-256 校验通过");
    }
    Ok(iso)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_sha_trims_and_lowercases() {
        assert_eq!(normalize_sha("  AB CD \n\t"), Some("abcd".into()));
        assert_eq!(normalize_sha(" \t\r\n "), None);
    }
}
