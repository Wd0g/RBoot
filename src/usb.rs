//! USB 设备枚举与“系统盘防误删”安全检查。
//!
//! 规则（缺一不可）：
//! 1. 仅列出总线类型为 USB 的物理磁盘；
//! 2. 永远排除承载系统盘（%SystemDrive%）、Windows 目录、本程序自身所在卷的磁盘；
//! 3. 写入前由 [`verify_target`] 以磁盘号 + 容量 + 型号 + 序列号重新校验一次。

use std::ffi::c_void;

use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::System::Ioctl::{
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_QUERY_PROPERTY,
};

/// CTL_CODE(IOCTL_VOLUME_BASE 'V', 0, METHOD_BUFFERED, FILE_ANY_ACCESS)
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

use crate::winutil::{Handle, Result, wide};

const BUS_TYPE_USB: u32 = 7;
const BUS_TYPE_FILE_BACKED_VIRTUAL: u32 = 15;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// 最小可用容量（FAT32 + Windows 安装文件）。
pub const MIN_DISK_BYTES: u64 = 7 * 1000 * 1000 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct UsbDisk {
    pub number: u32,
    pub vendor: String,
    pub product: String,
    pub serial: String,
    pub size: u64,
    pub sector_size: u32,
    pub removable_flag: bool,
    pub letters: Vec<char>,
    /// STORAGE_BUS_TYPE（7 = USB，17 = NVMe …）
    pub bus: u32,
    /// 承载系统盘 / Windows 目录 / 本程序的磁盘（绝不允许写入）
    pub is_protected: bool,
}

impl UsbDisk {
    pub fn path(&self) -> String {
        format!(r"\\.\PhysicalDrive{}", self.number)
    }

    pub fn display_name(&self) -> String {
        let name = format!("{} {}", self.vendor, self.product).trim().to_string();
        let name = if name.is_empty() { "USB 存储设备".to_string() } else { name };
        let letters = if self.letters.is_empty() {
            "无盘符".to_string()
        } else {
            self.letters.iter().map(|c| format!("{c}:")).collect::<Vec<_>>().join(" ")
        };
        format!("{} · {} · {} · 磁盘 {}", name, human_size(self.size), letters, self.number)
    }
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// 是否允许把“文件虚拟磁盘（VHD）”当作目标，仅用于开发自测：设置环境变量 RBOOT_ALLOW_VHD=1。
fn allow_vhd() -> bool {
    // 仅调试版支持把文件虚拟磁盘当作目标（开发自测）；发布版永远不允许
    cfg!(debug_assertions) && std::env::var("RBOOT_ALLOW_VHD").map(|v| v == "1").unwrap_or(false)
}

/// 只读打开物理磁盘（IOCTL_DISK_GET_LENGTH_INFO 需要读权限，不会改动任何数据）。
fn open_phys_ro(path: &str) -> Result<Handle> {
    Handle::open(path, windows_sys::Win32::Foundation::GENERIC_READ, 0)
}

fn read_cstr(buf: &[u8], off: u32) -> String {
    if off == 0 || off as usize >= buf.len() {
        return String::new();
    }
    let s = &buf[off as usize..];
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).trim().to_string()
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub(crate) struct Raw {
    bus: u32,
    removable: bool,
    vendor: String,
    product: String,
    serial: String,
}

pub(crate) fn query_descriptor(h: &Handle) -> Result<Raw> {
    // STORAGE_PROPERTY_QUERY { PropertyId=0 (StorageDeviceProperty), QueryType=0 (Standard), 1 byte }
    let query = [0u8; 12];
    let mut out = vec![0u8; 1024];
    let n = h.ioctl_raw(
        IOCTL_STORAGE_QUERY_PROPERTY,
        query.as_ptr() as *const c_void,
        query.len() as u32,
        out.as_mut_ptr() as *mut c_void,
        out.len() as u32,
    )?;
    if n < 36 {
        return Err("存储描述符过短".into());
    }
    // STORAGE_DEVICE_DESCRIPTOR: Version,Size,DeviceType(1),Modifier(1),Removable(1),CmdQueue(1),
    // VendorIdOffset, ProductIdOffset, ProductRevisionOffset, SerialNumberOffset, BusType
    Ok(Raw {
        removable: out[10] != 0,
        vendor: read_cstr(&out, u32_at(&out, 12)),
        product: read_cstr(&out, u32_at(&out, 16)),
        serial: read_cstr(&out, u32_at(&out, 24)),
        bus: u32_at(&out, 28),
    })
}

pub(crate) fn disk_length(h: &Handle) -> Result<u64> {
    let mut len = 0i64;
    h.ioctl_out(IOCTL_DISK_GET_LENGTH_INFO, &mut len)?;
    Ok(len.max(0) as u64)
}

pub(crate) fn sector_size(h: &Handle) -> u32 {
    let mut out = vec![0u8; 256];
    match h.ioctl_raw(
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        std::ptr::null(),
        0,
        out.as_mut_ptr() as *mut c_void,
        out.len() as u32,
    ) {
        Ok(_) => {
            let s = u32_at(&out, 20);
            if s.is_power_of_two() && (512..=4096).contains(&s) { s } else { 512 }
        }
        Err(_) => 512,
    }
}

/// 卷（盘符）所在的磁盘号与分区偏移；跨多个磁盘的卷返回全部范围。
pub fn volume_extents(h: &Handle) -> Result<Vec<(u32, u64, u64)>> {
    let mut out = vec![0u8; 4096];
    h.ioctl_raw(
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        std::ptr::null(),
        0,
        out.as_mut_ptr() as *mut c_void,
        out.len() as u32,
    )?;
    let count = u32_at(&out, 0) as usize;
    let mut v = Vec::new();
    for i in 0..count.min(100) {
        let base = 8 + i * 24;
        if base + 24 > out.len() {
            break;
        }
        v.push((u32_at(&out, base), u64_at(&out, base + 8), u64_at(&out, base + 16)));
    }
    Ok(v)
}

/// 盘符 -> 所在磁盘号列表（严格版）：打开卷或读取 extents 失败即返回 Err，调用方必须 fail-closed。
pub fn letter_disks_checked(letter: char) -> Result<Vec<u32>> {
    let h = Handle::open_query(&format!(r"\\.\{letter}:"))?;
    let mut v: Vec<u32> = volume_extents(&h)?.into_iter().map(|x| x.0).collect();
    v.sort_unstable();
    v.dedup();
    Ok(v)
}

/// 盘符 -> 所在磁盘号列表（宽松版，仅用于显示；失败返回空）。
pub fn letter_disks(letter: char) -> Vec<u32> {
    letter_disks_checked(letter).unwrap_or_default()
}

/// 某块磁盘上的所有盘符（宽松版，仅用于显示）。
pub fn disk_letters(disk: u32) -> Vec<char> {
    let mut v: Vec<char> = all_letters()
        .into_iter()
        .filter(|l| {
            let root = wide(&format!("{l}:\\"));
            let t = unsafe { GetDriveTypeW(root.as_ptr()) };
            (t == DRIVE_REMOVABLE || t == DRIVE_FIXED) && letter_disks(*l).contains(&disk)
        })
        .collect();
    v.sort_unstable();
    v
}

fn all_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).collect()
}

const DRIVE_REMOTE: u32 = 4;

/// 路径所在的物理磁盘号（严格版）：
/// - `Ok(空)`：位于网络位置，不在任何本地磁盘上；
/// - `Err`：无法解析（相对路径无法转绝对、`subst`/挂载点等无法识别），调用方必须按“可能在目标盘上”处理。
/// 先 canonicalize（解析符号链接、`subst`、`\\?\` 前缀），再按盘符或卷 GUID 路径映射。
pub fn path_disks(p: &std::path::Path) -> Result<Vec<u32>> {
    let abs = std::fs::canonicalize(p)
        .or_else(|_| std::path::absolute(p))
        .map_err(|e| format!("无法解析路径 {}：{e}", p.display()))?;
    let full = abs.to_string_lossy().to_string();
    let s = full.strip_prefix(r"\\?\").unwrap_or(&full);
    if let Some(rest) = s.strip_prefix("UNC\\") {
        let _ = rest;
        return Ok(Vec::new());
    }
    if s.starts_with(r"\\") {
        return Ok(Vec::new());
    }
    // \\?\Volume{GUID}\...
    if let Some(vol) = s.strip_prefix("Volume{") {
        let guid_end = vol.find('}').ok_or_else(|| format!("无法解析卷路径 {full}"))?;
        let dev = format!(r"\\?\Volume{{{}}}", &vol[..guid_end]);
        let h = Handle::open_query(&dev)?;
        let mut v: Vec<u32> = volume_extents(&h)?.into_iter().map(|x| x.0).collect();
        v.sort_unstable();
        v.dedup();
        return Ok(v);
    }
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(l), Some(':')) if l.is_ascii_alphabetic() => {
            let l = l.to_ascii_uppercase();
            let root = wide(&format!("{l}:\\"));
            if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_REMOTE {
                return Ok(Vec::new());
            }
            letter_disks_checked(l)
        }
        _ => Err(format!("无法确定路径 {full} 所在的磁盘")),
    }
}

static PROTECT_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 最近一次“受保护磁盘判定失败”的原因（失败时所有磁盘都会被当作受保护）。
pub fn protection_error() -> Option<String> {
    PROTECT_ERROR.lock().map(|g| g.clone()).unwrap_or(None)
}

fn set_protection_error(e: Option<String>) {
    if let Ok(mut g) = PROTECT_ERROR.lock() {
        *g = e;
    }
}

fn has_boot_partition(l: &crate::diskinfo::DiskLayout) -> bool {
    l.parts.iter().any(|p| p.kind.contains("EFI 系统分区") || p.bootable)
}

/// 被保护（绝不允许写入）的磁盘号集合。**fail-closed**：任何一项无法解析就返回 Err，
/// 此时 `enumerate_all` 会把所有磁盘标为受保护，`verify_disk` 也会拒绝写入。
/// 保护范围：Windows 目录所在盘、`%SystemDrive%`、本程序所在盘，以及（引导分区不在系统盘上时）承载 ESP / 活动分区的其它非 USB 磁盘。
pub fn protected_disks() -> Result<Vec<u32>> {
    let r = protected_disks_inner();
    set_protection_error(r.as_ref().err().cloned());
    r
}

fn protected_disks_inner() -> Result<Vec<u32>> {
    use std::path::PathBuf;
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    let mut protected: Vec<u32> = Vec::new();
    let mut push = |v: Vec<u32>| {
        for d in v {
            if !protected.contains(&d) {
                protected.push(d);
            }
        }
    };

    // 1) Windows 目录（API 取得，不信任环境变量）——必须能解析到至少一块磁盘
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("无法确定 Windows 系统目录所在的磁盘，已拒绝所有写入操作".into());
    }
    let win = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    let sys = path_disks(&win).map_err(|e| format!("无法确定系统盘（{e}），已拒绝所有写入操作"))?;
    if sys.is_empty() {
        return Err("无法确定系统盘所在的物理磁盘，已拒绝所有写入操作".into());
    }
    let sys_clone = sys.clone();
    push(sys);

    // 2) %SystemDrive%（若与上面不同也一并保护）
    if let Ok(sd) = std::env::var("SystemDrive") {
        let root = PathBuf::from(format!("{}\\", sd.trim_end_matches('\\')));
        if let Ok(v) = path_disks(&root) {
            push(v);
        }
    }

    // 3) 本程序所在盘（网络位置返回空，视为不在本地磁盘上）
    let exe = std::env::current_exe().map_err(|e| format!("无法确定程序所在位置（{e}），已拒绝所有写入操作"))?;
    push(path_disks(&exe).map_err(|e| format!("无法确定程序所在的磁盘（{e}），已拒绝所有写入操作"))?);

    // 4) 系统盘本身必须是普通物理磁盘；VHD 启动 / 文件虚拟盘无法可靠识别宿主盘，一律拒绝
    for d in &sys_clone {
        let h = open_phys_ro(&format!(r"\\.\PhysicalDrive{d}"))?;
        let raw = query_descriptor(&h)?;
        if raw.bus == BUS_TYPE_FILE_BACKED_VIRTUAL {
            return Err("当前系统运行在虚拟磁盘文件（VHD/VHDX）中，无法可靠识别宿主磁盘，已拒绝所有写入操作".into());
        }
    }

    // 5) 引导分区（ESP / 活动分区）若不在系统盘上，则保护承载它的其它非 USB 磁盘
    let sys_has_boot = sys_clone.iter().any(|d| crate::diskinfo::read_layout(*d).map(|l| has_boot_partition(&l)).unwrap_or(true));
    if !sys_has_boot {
        for n in 0..64u32 {
            if protected.contains(&n) {
                continue;
            }
            let Ok(h) = open_phys_ro(&format!(r"\\.\PhysicalDrive{n}")) else { continue };
            let Ok(raw) = query_descriptor(&h) else { continue };
            if raw.bus == BUS_TYPE_USB {
                continue;
            }
            if crate::diskinfo::read_layout(n).map(|l| has_boot_partition(&l)).unwrap_or(false) {
                protected.push(n);
            }
        }
    }
    Ok(protected)
}

pub fn bus_allowed(bus: u32) -> bool {
    bus == BUS_TYPE_USB || (allow_vhd() && bus == BUS_TYPE_FILE_BACKED_VIRTUAL)
}

/// 枚举全部物理磁盘（任意总线）。`include_protected = false` 时排除系统盘 / 程序所在盘。
/// 受保护判定失败时所有磁盘都标为受保护（fail-closed）。
pub fn enumerate_all(include_protected: bool) -> Vec<UsbDisk> {
    let protected = protected_disks();
    let all_protected = protected.is_err();
    let protected = protected.unwrap_or_default();
    let mut letters_by_disk: Vec<(u32, char)> = Vec::new();
    for l in all_letters() {
        let root = wide(&format!("{l}:\\"));
        let t = unsafe { GetDriveTypeW(root.as_ptr()) };
        if t != DRIVE_REMOVABLE && t != DRIVE_FIXED {
            continue;
        }
        for d in letter_disks(l) {
            letters_by_disk.push((d, l));
        }
    }

    let mut result = Vec::new();
    for n in 0..64u32 {
        let path = format!(r"\\.\PhysicalDrive{n}");
        let Ok(h) = open_phys_ro(&path) else { continue };
        let Ok(raw) = query_descriptor(&h) else { continue };
        let is_protected = all_protected || protected.contains(&n);
        if is_protected && !include_protected {
            continue;
        }
        let Ok(size) = disk_length(&h) else { continue };
        if size == 0 {
            continue; // 读卡器空槽位
        }
        let mut letters: Vec<char> = letters_by_disk.iter().filter(|x| x.0 == n).map(|x| x.1).collect();
        letters.sort();
        letters.dedup();
        result.push(UsbDisk {
            number: n,
            vendor: raw.vendor,
            product: raw.product,
            serial: raw.serial,
            size,
            sector_size: sector_size(&h),
            removable_flag: raw.removable,
            letters,
            bus: raw.bus,
            is_protected,
        });
    }
    result
}

/// 枚举可作为启动盘目标的 USB 磁盘。
#[allow(dead_code)]
pub fn enumerate() -> Vec<UsbDisk> {
    enumerate_all(false).into_iter().filter(|d| bus_allowed(d.bus)).collect()
}

/// 写入前的最终校验（启动盘：必须是 USB）。
pub fn verify_target(expected: &UsbDisk, extra_paths: &[std::path::PathBuf]) -> Result<UsbDisk> {
    verify_disk(expected, extra_paths, true)
}

/// 用已打开的句柄核对磁盘身份：仍是同一块设备（厂商 / 型号 / 序列号 / 容量一致），总线符合要求。
/// 注意：`lock_disk` 会在最终的读写句柄上再调用一次，避免“校验与写入之间设备被替换”。
pub fn check_identity(h: &Handle, expected: &UsbDisk, require_usb: bool) -> Result<()> {
    let raw = query_descriptor(h)?;
    if require_usb && !bus_allowed(raw.bus) {
        return Err("安全检查失败：目标磁盘不是 USB 设备，已拒绝操作。".into());
    }
    if raw.bus != expected.bus {
        return Err("安全检查失败：目标磁盘的总线类型已变化，请重新选择。".into());
    }
    let size = disk_length(h)?;
    if size != expected.size || raw.product != expected.product || raw.vendor != expected.vendor || raw.serial != expected.serial {
        return Err("安全检查失败：目标磁盘信息已变化（可能已更换设备），请重新选择。".into());
    }
    Ok(())
}

/// 写入前的最终校验：磁盘仍是同一块设备，且不是系统盘/程序所在盘/源文件所在盘。
/// `require_usb` 为 true 时还要求总线类型为 USB。**任何一项无法确认都拒绝（fail-closed）。**
pub fn verify_disk(expected: &UsbDisk, extra_paths: &[std::path::PathBuf], require_usb: bool) -> Result<UsbDisk> {
    let protected = protected_disks()?;
    if protected.contains(&expected.number) {
        return Err("安全检查失败：目标磁盘承载系统或本程序，已拒绝操作。".into());
    }
    let h = open_phys_ro(&expected.path()).map_err(|e| format!("目标磁盘已不可用（{e}）"))?;
    check_identity(&h, expected, require_usb)?;
    for p in extra_paths {
        let disks = path_disks(p).map_err(|e| format!("无法确认 {} 不在目标磁盘上（{e}），已拒绝操作。", p.display()))?;
        if disks.contains(&expected.number) {
            return Err(format!("{} 位于目标磁盘上，写入会将其一并清除，请先把它移到其他磁盘。", p.display()));
        }
    }
    // 临时目录（拆分 install.wim 用）尽力检查
    if let Ok(d) = path_disks(&std::env::temp_dir())
        && d.contains(&expected.number)
    {
        return Err("系统临时目录位于目标磁盘上，写入会将其清除，请先更改 TEMP 位置。".into());
    }
    let mut cur = expected.clone();
    cur.sector_size = sector_size(&h);
    cur.letters = disk_letters(expected.number);
    cur.is_protected = false;
    Ok(cur)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 只读枚举自测：cargo test live_enumerate -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_enumerate() {
        println!("protected: {:?}", protected_disks());
        for n in 0..8u32 {
            let path = format!(r"\\.\PhysicalDrive{n}");
            match Handle::open_query(&path) {
                Ok(h) => match query_descriptor(&h) {
                    Ok(r) => println!("disk {n}: bus={} removable={} {} {} serial={:?}", r.bus, r.removable, r.vendor, r.product, r.serial),
                    Err(e) => println!("disk {n}: descriptor error {e}"),
                },
                Err(e) => println!("disk {n}: {e}"),
            }
        }
        for d in enumerate() {
            println!("{}", d.display_name());
        }
    }
}