//! 硬盘格式工具：整盘重建分区表并格式化，或仅格式化某个分区。
//! 与启动盘制作共用同一套锁定 / 分区表 / FAT32 底层代码；系统盘与本程序所在盘永远被拒绝。

use std::sync::Arc;
use std::time::Duration;

use crate::disk::{self, Scheme};
use crate::fmt::{self, Fs};
use crate::usb::{self, UsbDisk, human_size};
use crate::winutil::Result;
use crate::writer::{Finished, Shared};

#[derive(Clone, Debug)]
pub enum FormatMode {
    /// 清空整块磁盘：重建分区表并建立一个占满磁盘的分区。
    Whole { scheme: Scheme },
    /// 仅格式化已有分区（按盘符），不动分区表。
    Partition { letter: char },
}

#[derive(Clone, Debug)]
pub struct FormatOptions {
    pub disk: UsbDisk,
    pub mode: FormatMode,
    pub fs: Fs,
    pub label: String,
    /// 快速格式化（NTFS / exFAT 有效；整盘 FAT32 恒为快速）
    pub quick: bool,
}

pub fn run(opts: FormatOptions, sh: Arc<Shared>) {
    let r = run_inner(&opts, &sh);
    if let Err(e) = &r {
        sh.log(&format!("失败：{e}"));
    }
    sh.finish(r);
}

fn check_cancel(sh: &Shared) -> Result<()> {
    if sh.is_cancelled() { Err("操作已取消。".into()) } else { Ok(()) }
}

fn run_inner(o: &FormatOptions, sh: &Shared) -> Result<Finished> {
    let label = fmt::sanitize_label(o.fs, &o.label);
    sh.set("正在校验目标磁盘", 0.02, "");
    // 任意总线都允许，但系统盘 / 本程序所在盘一律拒绝
    let disk = usb::verify_disk(&o.disk, &[std::env::current_exe().map_err(|e| e.to_string())?], false)?;
    if disk.is_protected {
        return Err("该磁盘承载系统或本程序，已拒绝格式化。".into());
    }
    match &o.mode {
        FormatMode::Whole { scheme } => whole(&disk, *scheme, o.fs, &label, o.quick, sh),
        FormatMode::Partition { letter } => partition(&disk, *letter, o.fs, &label, o.quick, sh),
    }
}

fn whole(disk: &UsbDisk, scheme: Scheme, fs: Fs, label: &str, quick: bool, sh: &Shared) -> Result<Finished> {
    if fs == Fs::Fat32 && scheme == Scheme::Mbr && disk.size > 2 * 1024 * 1024 * 1024 * 1024 {
        sh.log("提示：磁盘超过 2TB，MBR 只能使用前 2TB。");
    }
    sh.set("正在锁定并卸载磁盘上的所有卷", 0.05, "");
    let mut log = |m: &str| sh.log(m);
    let locked = disk::lock_disk(disk, false, &mut log)?;
    check_cancel(sh)?;

    sh.set("正在清除旧分区表并重建", 0.12, "");
    locked.wipe_edges()?;
    let (start, sectors) = locked.write_partition_table(scheme, fs.mbr_type())?;
    sh.log(&format!(
        "分区表（{}）已写入：起始 {} MiB，大小 {}",
        if scheme == Scheme::Mbr { "MBR" } else { "GPT" },
        start * disk.sector_size as u64 / 1024 / 1024,
        human_size(sectors * disk.sector_size as u64)
    ));

    if fs == Fs::Fat32 {
        sh.set("正在格式化为 FAT32", 0.2, "");
        locked.format_fat32(start, sectors, label, |f| sh.progress(0.2 + f * 0.6, ""))?;
    }
    locked.flush();
    locked.refresh();
    drop(locked);
    check_cancel(sh)?;

    sh.set("等待系统挂载新分区", 0.82, "");
    let root = disk::mount_partition(disk.number, start * disk.sector_size as u64, Duration::from_secs(40), fs == Fs::Fat32)?;
    if fs != Fs::Fat32 {
        format_with_progress(&root, fs, label, quick, sh, 0.85, 0.13)?;
    }
    sh.set("完成", 1.0, "");
    Ok(Finished { drive: root, warnings: vec![] })
}

fn partition(disk: &UsbDisk, letter: char, fs: Fs, label: &str, quick: bool, sh: &Shared) -> Result<Finished> {
    use windows_sys::Win32::System::Ioctl::FSCTL_LOCK_VOLUME;
    let letter = letter.to_ascii_uppercase();
    // 该盘符必须只位于所选磁盘上（跨盘的动态卷 / 存储空间不允许）
    let on = usb::letter_disks_checked(letter).map_err(|e| format!("无法确认 {letter}: 所在的磁盘（{e}），已拒绝。"))?;
    if on != [disk.number] {
        return Err(format!("{letter}: 不是仅位于所选磁盘上的卷，已拒绝。"));
    }
    let root = format!("{letter}:\\");
    if fs == Fs::Fat32 {
        // 以分区长度判断（RAW 卷读不到卷容量）
        let size = crate::diskinfo::read_layout(disk.number)
            .ok()
            .and_then(|l| l.parts.iter().find(|p| p.letter == Some(letter)).map(|p| p.length))
            .unwrap_or_else(|| volume_size(&root));
        if size == 0 || size > 32 * 1024 * 1024 * 1024 {
            return Err("Windows 自带格式化不支持 32GB 以上的 FAT32（或无法确认分区大小）。请改用“整盘重建”（本工具自带 FAT32 格式化器），或选择 NTFS / exFAT。".into());
        }
    }
    // 预检：卷必须能被独占锁定（没有程序在使用、不是分页文件 / 系统卷），否则不格式化
    {
        let h = crate::winutil::Handle::open_rw(&format!(r"\\.\{letter}:")).map_err(|e| format!("无法独占 {letter}:（{e}）"))?;
        if h.ioctl_none(FSCTL_LOCK_VOLUME).is_err() {
            return Err(format!("{letter}: 正在被其他程序使用，无法安全格式化。请关闭占用该卷的程序后重试。"));
        }
    }
    check_cancel(sh)?;
    sh.set(&format!("正在格式化 {letter}: 为 {}", fs.name()), 0.1, "");
    format_with_progress(&root, fs, label, quick, sh, 0.1, 0.88)?;
    sh.set("完成", 1.0, "");
    Ok(Finished { drive: root, warnings: vec![] })
}
fn volume_size(root: &str) -> u64 {
    use crate::winutil::wide;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(wide(root).as_ptr(), &mut avail, &mut total, &mut free) };
    total
}

/// 在后台线程里跑 FormatEx，同时把回调中的百分比映射到进度条。
fn format_with_progress(root: &str, fs: Fs, label: &str, quick: bool, sh: &Shared, base: f32, span: f32) -> Result<()> {
    sh.set(&format!("正在格式化 {root} 为 {}{}", fs.name(), if quick { "（快速）" } else { "（完整）" }), base, "");
    std::thread::scope(|s| {
        let h = s.spawn(|| fmt::format_volume(root, fs, label, quick, 0));
        while !h.is_finished() {
            sh.progress(base + span * (fmt::current_percent() as f32 / 100.0), &format!("{}%", fmt::current_percent()));
            std::thread::sleep(Duration::from_millis(200));
        }
        h.join().unwrap_or_else(|_| Err("格式化线程异常退出".into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 端到端自测（会清空目标磁盘！）。仅允许 Msft 虚拟磁盘。
    /// RBOOT_ALLOW_VHD=1 RBOOT_TEST_DISK=<n> RBOOT_TEST_FS=ntfs|exfat|fat32 RBOOT_TEST_SCHEME=gpt|mbr
    /// cargo test fmt_vhd -- --ignored --nocapture
    #[test]
    #[ignore]
    fn fmt_vhd() {
        let no: u32 = std::env::var("RBOOT_TEST_DISK").unwrap().parse().unwrap();
        let disk = usb::enumerate_all(false).into_iter().find(|d| d.number == no).expect("disk not listed");
        assert!(disk.vendor.to_lowercase().contains("msft"), "refusing: not a virtual disk: {disk:?}");
        let fs = match std::env::var("RBOOT_TEST_FS").as_deref() {
            Ok("exfat") => Fs::ExFat,
            Ok("fat32") => Fs::Fat32,
            _ => Fs::Ntfs,
        };
        let scheme = if std::env::var("RBOOT_TEST_SCHEME").as_deref() == Ok("mbr") { Scheme::Mbr } else { Scheme::Gpt };
        let mode = match std::env::var("RBOOT_TEST_LETTER") {
            Ok(l) => FormatMode::Partition { letter: l.chars().next().unwrap() },
            Err(_) => FormatMode::Whole { scheme },
        };
        let sh = Shared::new();
        run(FormatOptions { disk, mode, fs, label: "RB_FMT".into(), quick: true }, sh.clone());
        let s = sh.snapshot();
        for l in &s.logs {
            println!("LOG: {l}");
        }
        match s.finished.unwrap() {
            Ok(f) => println!("DONE drive={}", f.drive),
            Err(e) => panic!("failed: {e}"),
        }
    }
}
