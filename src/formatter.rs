//! 硬盘格式工具：整盘重建分区表并格式化，或仅格式化某个分区。
//! 与启动盘制作共用同一套锁定 / 分区表 / FAT32 底层代码；系统盘与本程序所在盘永远被拒绝。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use windows_sys::Win32::Foundation::GENERIC_READ;

use crate::disk::{self, Scheme};
use crate::fmt::{self, Fs};
use crate::usb::{self, UsbDisk, human_size};
use crate::winutil::{Handle, Result};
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
    // 允许常规本地盘 / USB，但虚拟盘(14)/存储空间(16)/VHD(15) 由 verify_disk/check_identity 拒绝；
    // 系统盘 / 本程序所在盘一律拒绝。
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let disk = usb::verify_disk(&o.disk, &[exe.clone()], false)?;
    match &o.mode {
        FormatMode::Whole { scheme } => whole(&disk, *scheme, o.fs, &label, o.quick, &exe, sh),
        FormatMode::Partition { letter } => partition(&disk, *letter, o.fs, &label, o.quick, &exe, sh),
    }
}

/// 复核：格式化后卷的实际文件系统必须与请求一致（避免仅凭回调 DONE 就报告成功）。
fn verify_volume_fs(root: &str, fs: Fs) -> Result<()> {
    let actual = crate::diskinfo::volume_fs(root)
        .ok_or_else(|| format!("格式化后无法查询 {root} 的文件系统，无法确认结果。"))?;
    if !actual.eq_ignore_ascii_case(fs.name()) {
        return Err(format!(
            "格式化后复核失败：{root} 的实际文件系统为 {actual}，与预期的 {} 不一致。",
            fs.name()
        ));
    }
    Ok(())
}

/// 复核：磁盘布局中仍存在刚创建的分区（起始偏移与长度一致）。
fn verify_whole_partition(disk_number: u32, offset: u64, length: u64) -> Result<()> {
    let layout = crate::diskinfo::read_layout(disk_number)
        .map_err(|e| format!("无法复核目标磁盘（磁盘 {disk_number}）的分区表（{e}），已拒绝。"))?;
    if !layout.parts.iter().any(|p| p.offset == offset && p.length == length) {
        return Err(format!(
            "复核失败：目标磁盘上找不到偏移 {offset} 字节、长度 {length} 字节的分区（布局可能已变化），已拒绝。"
        ));
    }
    Ok(())
}

/// 格式化后检查 MBR 分区类型字节是否符合目标文件系统。
///
/// Rufus 记录到 `FormatEx` 会改写 MBR 并去掉 FAT16/FAT32 的 LBA 属性（0x0C 可能变 0x0B）。
/// 这里不冒险在释放锁后再写盘修正，但若发现不一致会记录明确警告（GPT 布局不做此检查）。
fn mbr_type_warning(disk_number: u32, offset: u64, length: u64, fs: Fs) -> Option<String> {
    let layout = crate::diskinfo::read_layout(disk_number).ok()?;
    if layout.style != crate::diskinfo::PartStyle::Mbr {
        return None;
    }
    let p = layout.parts.iter().find(|p| p.offset == offset && p.length == length)?;
    let expected = fs.mbr_type();
    if p.mbr_type != expected {
        Some(format!(
            "格式化已成功，但分区类型字节为 0x{:02X}，与预期的 0x{expected:02X} 不一致（Windows FormatEx 可能改写了 MBR）；如旧工具/系统识别异常，请用分区工具把类型改回 0x{expected:02X}。",
            p.mbr_type
        ))
    } else {
        None
    }
}

/// 整盘 GPT 重建后检查分区类型是否仍为“基本数据”（FormatEx 对 GPT 类型的改写无公开保证）。
fn gpt_basic_data_warning(disk_number: u32, offset: u64, length: u64) -> Option<String> {
    let layout = crate::diskinfo::read_layout(disk_number).ok()?;
    if layout.style != crate::diskinfo::PartStyle::Gpt {
        return None;
    }
    let p = layout.parts.iter().find(|p| p.offset == offset && p.length == length)?;
    if p.kind != "基本数据" {
        Some(format!(
            "格式化已成功，但 GPT 分区类型显示为“{}”，与预期的“基本数据”不一致（Windows FormatEx 可能改写了分区类型）；如系统/工具识别异常请检查该分区类型。",
            p.kind
        ))
    } else {
        None
    }
}

/// 分区模式的目标快照：盘符当时对应的分区起始偏移与长度。
#[derive(Clone, Copy, Debug)]
struct PartitionSnapshot {
    offset: u64,
    length: u64,
}

fn find_partition_for_letter(disk_number: u32, letter: char) -> Result<PartitionSnapshot> {
    let layout = crate::diskinfo::read_layout(disk_number)
        .map_err(|e| format!("无法读取磁盘 {disk_number} 的分区表以复核目标分区（{e}），已拒绝。"))?;
    let p = layout
        .parts
        .iter()
        .find(|p| p.letter == Some(letter))
        .ok_or_else(|| format!("无法在磁盘 {disk_number} 的分区表中确认盘符 {letter}: 对应的分区，已拒绝。"))?;
    if p.length == 0 {
        return Err(format!("盘符 {letter}: 对应的分区长度为 0，无法格式化。"));
    }
    Ok(PartitionSnapshot { offset: p.offset, length: p.length })
}

/// 分区模式：在释放预锁之后、调用 FormatEx 之前重新核验
/// 盘符→磁盘、盘符→分区 offset/length、卷 extents、磁盘身份与保护状态。
fn recheck_partition_target(disk: &UsbDisk, letter: char, expected: &PartitionSnapshot, exe: &Path) -> Result<()> {
    let root = format!("{letter}:\\");
    let on = usb::letter_disks_checked(letter)
        .map_err(|e| format!("无法再次确认 {letter}: 所在的磁盘（{e}），已拒绝。"))?;
    if on != [disk.number] {
        return Err(format!("复核失败：{letter}: 当前不在所选磁盘上（磁盘集合 {on:?}），已拒绝。"));
    }
    let now = find_partition_for_letter(disk.number, letter)?;
    if now.offset != expected.offset || now.length != expected.length {
        return Err(format!(
            "复核失败：盘符 {letter}: 对应的分区已变化（原偏移 {} 长度 {}，现偏移 {} 长度 {}），已拒绝格式化。",
            expected.offset, expected.length, now.offset, now.length
        ));
    }
    usb::verify_volume_layout(&root, disk.number, expected.offset, expected.length)?;
    // 再次核对保护集与设备身份（verify_disk 会重新计算 protected_disks 并比对目标）。
    let _ = usb::verify_disk(disk, &[exe.to_path_buf()], false)?;
    Ok(())
}

fn whole(disk: &UsbDisk, scheme: Scheme, fs: Fs, label: &str, quick: bool, exe: &Path, sh: &Shared) -> Result<Finished> {
    let ss = disk.sector_size as u64;
    if ss == 0 {
        return Err("目标磁盘的扇区大小无效，已拒绝。".into());
    }
    let total = disk.size / ss;
    // 纯计算预检（锁定/擦除之前）：分区范围 + FAT32 布局是否可行。
    let plan = disk::plan_partition(total, disk.sector_size, scheme, fs == Fs::Fat32)?;
    if fs == Fs::Fat32 {
        let params = crate::fat32::Params {
            total_sectors: plan.sector_count,
            sector_size: disk.sector_size,
            hidden_sectors: plan.start_lba as u32,
            label: label.to_string(),
            volume_id: 0,
        };
        crate::fat32::plan(&params)
            .map_err(|e| format!("无法在所选磁盘上创建 FAT32 分区（{e}），未执行任何写入。"))?;
    }

    // 容量/对齐告警：MBR 的 32 位 LBA 限制与文件系统无关；GPT+FAT32 另有 32 位扇区计数限制。
    let mut warnings: Vec<String> = Vec::new();
    let used_bytes = plan.sector_count * ss;
    let unused_bytes = disk.size.saturating_sub(used_bytes);
    match plan.cap {
        disk::CapReason::MbrLba32 => {
            let w = format!(
                "MBR 分区表仅支持 32 位 LBA：新分区约 {}，磁盘剩余约 {} 未分配（与文件系统无关）。",
                human_size(used_bytes),
                human_size(unused_bytes)
            );
            sh.log(&format!("提示：{w}"));
            warnings.push(w);
        }
        disk::CapReason::Fat32Sectors32 => {
            let w = format!(
                "FAT32 受 32 位扇区计数限制：新分区约 {}，磁盘剩余约 {} 未分配；如需使用全部容量请选择 NTFS/exFAT。",
                human_size(used_bytes),
                human_size(unused_bytes)
            );
            sh.log(&format!("提示：{w}"));
            warnings.push(w);
        }
        disk::CapReason::None => {}
    }

    sh.set("正在锁定并卸载磁盘上的所有卷", 0.05, "");
    let mut log = |m: &str| sh.log(m);
    let locked = disk::lock_disk(disk, false, &mut log)?;
    check_cancel(sh)?;
    // 锁定后再确认磁盘容量未变（身份已在 lock_disk 内复核）。
    if disk.size / ss != total {
        return Err("复核失败：目标磁盘容量在锁定后发生变化，已拒绝。".into());
    }

    sh.set("正在清除旧分区表并重建", 0.12, "");
    locked.wipe_edges()?;
    // 明确告知底层 FAT32 限制（writer.rs 仍使用兼容的 write_partition_table）。
    // 仅 USB 目标在 MBR 下写活动标志（可启动介质）；内置数据盘不写，避免被“活动分区保护”
    // 在写入后误判为引导盘。GPT 目标忽略该参数。
    let mbr_active = disk.bus == 7;
    let (start, sectors) = locked.write_partition_table_for(scheme, fs.mbr_type(), fs == Fs::Fat32, mbr_active)?;
    if start != plan.start_lba || sectors != plan.sector_count {
        return Err(format!(
            "内部复核失败：写入的分区范围（起始 {start}，{sectors} 扇区）与预检（起始 {}，{} 扇区）不一致，已中止后续操作。",
            plan.start_lba, plan.sector_count
        ));
    }
    sh.log(&format!(
        "分区表（{}）已写入：起始 {} MiB，大小 {}",
        if scheme == Scheme::Mbr { "MBR" } else { "GPT" },
        start * disk.sector_size as u64 / 1024 / 1024,
        human_size(sectors * disk.sector_size as u64)
    ));

    if fs == Fs::Fat32 {
        sh.set("正在格式化为 FAT32", 0.2, "");
        // 整盘 FAT32 走内置格式化器：界面明确说明“恒为快速、不适用完整格式化”，
        // 因此这里固定快速格式化（忽略切换模式前可能残留的 quick=false 状态）。
        // `format_fat32_opts` 仍支持 quick=false（完整清零）供未来/接口使用；取消检查贯穿清零过程。
        locked.format_fat32_opts(start, sectors, label, true, || sh.is_cancelled(), |f| {
            sh.progress(0.2 + f * 0.6, "")
        })?;
    }
    locked.flush();
    locked.refresh();
    drop(locked);
    // 此时分区表（FAT32 还包括文件系统）已经写入磁盘；取消不能声称“什么都没做”。
    if sh.is_cancelled() {
        return Err(if fs == Fs::Fat32 {
            "操作已取消：分区表与 FAT32 文件系统可能已写入，请检查磁盘状态后重试。".into()
        } else {
            "操作已取消：分区表已写入，但尚未格式化为目标文件系统；请重新执行格式化。".into()
        });
    }

    sh.set("等待系统挂载新分区", 0.82, "");
    let root = disk::mount_partition_verified(disk, start * ss, Duration::from_secs(40), fs == Fs::Fat32)?;
    // 复核返回盘符对应的卷仍位于目标盘的同一起始偏移与长度（防止挂载/释放锁后盘符被重映射）。
    usb::verify_volume_layout(&root, disk.number, start * ss, sectors * ss)?;
    if fs == Fs::Fat32 {
        // 整盘 FAT32 不经过 FormatEx，这里直接核对实际文件系统。
        verify_volume_fs(&root, fs)?;
    } else {
        // 整盘 NTFS/exFAT：FormatEx 发生在释放锁之后；调用前重新核对磁盘身份、保护集、
        // 分区表与卷位置，尽量收紧 TOCTOU 窗口。
        sh.log(&format!(
            "目标复核：{root} 位于磁盘 {}，偏移 {} 字节，长度 {} 字节",
            disk.number, start * ss, sectors * ss
        ));
        let _ = usb::verify_disk(disk, &[exe.to_path_buf()], false)?;
        verify_whole_partition(disk.number, start * ss, sectors * ss)?;
        usb::verify_volume_layout(&root, disk.number, start * ss, sectors * ss)?;
        format_with_progress(&root, fs, label, quick, sh, 0.85, 0.13)?;
        // 格式化后再确认目标分区仍在（FormatEx 可能改写分区表；若布局被破坏则明确报错）。
        verify_whole_partition(disk.number, start * ss, sectors * ss)?;
        usb::verify_volume_layout(&root, disk.number, start * ss, sectors * ss)?;
        if let Some(w) = mbr_type_warning(disk.number, start * ss, sectors * ss, fs) {
            sh.log(&w);
            warnings.push(w);
        }
        if scheme == Scheme::Gpt
            && let Some(w) = gpt_basic_data_warning(disk.number, start * ss, sectors * ss)
        {
            sh.log(&w);
            warnings.push(w);
        }
    }
    sh.set("完成", 1.0, "");
    Ok(Finished { drive: root, warnings })
}

fn partition(
    disk: &UsbDisk,
    letter: char,
    fs: Fs,
    label: &str,
    quick: bool,
    exe: &Path,
    sh: &Shared,
) -> Result<Finished> {
    use windows_sys::Win32::System::Ioctl::FSCTL_LOCK_VOLUME;
    let letter = letter.to_ascii_uppercase();
    if !letter.is_ascii_alphabetic() {
        return Err(format!("无效的盘符 {letter:?}，已拒绝。"));
    }
    // 该盘符必须只位于所选磁盘上（跨盘的动态卷 / 存储空间不允许）
    let on = usb::letter_disks_checked(letter).map_err(|e| format!("无法确认 {letter}: 所在的磁盘（{e}），已拒绝。"))?;
    if on != [disk.number] {
        return Err(format!("{letter}: 不是仅位于所选磁盘上的卷，已拒绝。"));
    }
    let root = format!("{letter}:\\");
    // 记录目标快照：盘符→分区 offset/length，并确认卷 extents 与分区表完全一致。
    let target = find_partition_for_letter(disk.number, letter)?;
    sh.log(&format!(
        "目标分区复核：{letter}: 位于磁盘 {}，偏移 {} 字节，长度 {} 字节",
        disk.number,
        target.offset,
        human_size(target.length)
    ));
    usb::verify_volume_layout(&root, disk.number, target.offset, target.length)?;

    if fs == Fs::Fat32 {
        // 分区长度取自分区表（RAW 分区也能读到；不依赖 GetDiskFreeSpaceExW）。
        let size = target.length;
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
        // 在锁定句柄上复核卷位置；并核对目标物理盘身份（预锁期间盘符可能已被重映射）。
        let ext = usb::volume_extents(&h).map_err(|e| format!("无法在锁定时复核 {letter}: 的位置（{e}），已拒绝。"))?;
        if !(ext.len() == 1 && ext[0].0 == disk.number && ext[0].1 == target.offset && ext[0].2 == target.length) {
            return Err(format!(
                "复核失败：锁定期间 {letter}: 的位置/长度与分区表不一致（实际 extents：{ext:?}），已拒绝格式化。"
            ));
        }
        let ro = Handle::open(&disk.path(), GENERIC_READ, 0).map_err(|e| format!("无法打开目标磁盘复核身份（{e}），已拒绝。"))?;
        usb::check_identity(&ro, disk, false)?;
    }
    check_cancel(sh)?;
    // 释放预锁后、调用 FormatEx 之前立即再次复核（尽量收紧窗口）。
    recheck_partition_target(disk, letter, &target, exe)?;
    check_cancel(sh)?;
    sh.set(&format!("正在格式化 {letter}: 为 {}", fs.name()), 0.1, "");
    format_with_progress(&root, fs, label, quick, sh, 0.1, 0.88)?;
    // 格式化后确认卷仍位于同一分区（位置/长度未变化）。
    usb::verify_volume_layout(&root, disk.number, target.offset, target.length)?;
    let mut warnings = Vec::new();
    if let Some(w) = mbr_type_warning(disk.number, target.offset, target.length, fs) {
        sh.log(&w);
        warnings.push(w);
    }
    sh.set("完成", 1.0, "");
    Ok(Finished { drive: root, warnings })
}

/// 在后台线程里跑 FormatEx，同时把回调中的百分比映射到进度条。
fn format_with_progress(root: &str, fs: Fs, label: &str, quick: bool, sh: &Shared, base: f32, span: f32) -> Result<()> {
    sh.set(&format!("正在格式化 {root} 为 {}{}", fs.name(), if quick { "（快速）" } else { "（完整）" }), base, "");
    fmt::reset_progress();
    let res = std::thread::scope(|s| {
        let h = s.spawn(|| fmt::format_volume(root, fs, label, quick, 0));
        while !h.is_finished() {
            // 用户取消：请求 FormatEx 回调返回 FALSE 中止；最终由下面的取消状态给出明确结果。
            if sh.is_cancelled() {
                fmt::cancel_current_format();
            }
            sh.progress(base + span * (fmt::current_percent() as f32 / 100.0), &format!("{}%", fmt::current_percent()));
            std::thread::sleep(Duration::from_millis(200));
        }
        h.join().unwrap_or_else(|_| Err("格式化线程异常退出".into()))
    });
    if sh.is_cancelled() {
        return Err("操作已取消：FormatEx 可能已部分完成或已完成，请检查该卷的文件系统状态后重试。".into());
    }
    res?;
    verify_volume_fs(root, fs)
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
