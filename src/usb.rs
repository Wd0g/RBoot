//! USB 设备枚举与“系统盘防误删”安全检查。
//!
//! 规则（缺一不可）：
//! 1. 仅列出总线类型为 USB 的物理磁盘；
//! 2. 永远排除承载系统盘（`%SystemDrive%`，与 Windows 目录交叉校验）、Windows 目录、本程序自身所在卷，
//!    以及承载 ESP / 活动分区的其它非 USB 磁盘；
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
const BUS_TYPE_VIRTUAL: u32 = 14;
const BUS_TYPE_FILE_BACKED_VIRTUAL: u32 = 15;
const BUS_TYPE_SPACES: u32 = 16;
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
    /// 承载系统盘 / Windows 目录 / 本程序 / 引导分区，或不可作为写入目标的磁盘（绝不允许写入）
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

/// 读取描述符内的 NUL 结尾字符串；偏移 0 表示无该字符串。偏移越界或缺少 NUL 终止符视为描述符不可信。
fn read_cstr(buf: &[u8], off: u32, end: usize) -> Result<String> {
    if off == 0 {
        return Ok(String::new());
    }
    let off = off as usize;
    if off >= end || end > buf.len() {
        return Err(format!("存储描述符字符串偏移 {off} 越界（描述符长度 {end}）"));
    }
    let s = &buf[off..end];
    let Some(pos) = s.iter().position(|&b| b == 0) else {
        return Err(format!("存储描述符字符串（偏移 {off}）缺少 NUL 终止符"));
    };
    Ok(String::from_utf8_lossy(&s[..pos]).trim().to_string())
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
    // STORAGE_DEVICE_DESCRIPTOR 是变长结构：先按 1024 字节查询，按其 `Size` 字段扩容重试
    // （上限 16KiB）；校验 Size、返回字节数与各字符串偏移，避免截断/越界被当成空字符串继续比对。
    const MAX_DESCRIPTOR: usize = 16 * 1024;
    let mut cap = 1024usize;
    loop {
        let mut out = vec![0u8; cap];
        let res = h.ioctl_raw(
            IOCTL_STORAGE_QUERY_PROPERTY,
            query.as_ptr() as *const c_void,
            query.len() as u32,
            out.as_mut_ptr() as *mut c_void,
            out.len() as u32,
        );
        let n = match res {
            Ok(n) => n as usize,
            Err(e) => {
                // ERROR_MORE_DATA = 234：缓冲不足时扩大后重试。
                let more = std::io::Error::last_os_error().raw_os_error() == Some(234);
                if more && cap < MAX_DESCRIPTOR {
                    cap = (cap * 2).min(MAX_DESCRIPTOR);
                    continue;
                }
                return Err(e);
            }
        };
        if n < 36 {
            return Err("存储描述符过短".into());
        }
        let size = u32_at(&out, 4) as usize;
        if size > cap || size > n {
            if size > cap && size <= MAX_DESCRIPTOR {
                cap = size.max(cap * 2).min(MAX_DESCRIPTOR);
                continue;
            }
            return Err(format!("存储描述符长度无效（Size={size}，返回 {n} 字节，缓冲 {cap} 字节）"));
        }
        if size < 32 {
            return Err(format!("存储描述符长度过短（Size={size}）"));
        }
        // STORAGE_DEVICE_DESCRIPTOR: Version,Size,DeviceType(1),Modifier(1),Removable(1),CmdQueue(1),
        // VendorIdOffset, ProductIdOffset, ProductRevisionOffset, SerialNumberOffset, BusType
        let end = size.min(n);
        return Ok(Raw {
            removable: out[10] != 0,
            vendor: read_cstr(&out, u32_at(&out, 12), end)?,
            product: read_cstr(&out, u32_at(&out, 16), end)?,
            serial: read_cstr(&out, u32_at(&out, 24), end)?,
            bus: u32_at(&out, 28),
        });
    }
}

pub(crate) fn disk_length(h: &Handle) -> Result<u64> {
    let mut len = 0i64;
    h.ioctl_out(IOCTL_DISK_GET_LENGTH_INFO, &mut len)?;
    Ok(len.max(0) as u64)
}

/// 读取逻辑扇区大小。查询失败或返回异常值时返回 `Err`（不再静默回退 512，4Kn 盘上静默回退会算错偏移）。
pub(crate) fn sector_size(h: &Handle) -> Result<u32> {
    let mut out = vec![0u8; 256];
    let n = h.ioctl_raw(
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        std::ptr::null(),
        0,
        out.as_mut_ptr() as *mut c_void,
        out.len() as u32,
    )?;
    if n < 24 {
        return Err("磁盘几何信息过短，无法读取扇区大小".into());
    }
    let s = u32_at(&out, 20);
    if s.is_power_of_two() && (512..=4096).contains(&s) {
        Ok(s)
    } else {
        Err(format!("磁盘报告了不支持的扇区大小 {s}"))
    }
}

/// 卷（盘符）所在的磁盘号与分区偏移；跨多个磁盘的卷返回全部范围。
pub fn volume_extents(h: &Handle) -> Result<Vec<(u32, u64, u64)>> {
    let mut out = vec![0u8; 4096];
    let n = h.ioctl_raw(
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        std::ptr::null(),
        0,
        out.as_mut_ptr() as *mut c_void,
        out.len() as u32,
    )?;
    if n < 8 {
        return Ok(Vec::new());
    }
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
    // 输入本身就是设备命名空间路径（如 `\\.\PhysicalDrive0`、`\\.\C:`）：不尝试解析，直接按无法确认拒绝。
    if p.to_string_lossy().starts_with(r"\\.\") {
        return Err(format!("路径 {} 是设备命名空间路径，无法确认其所在磁盘", p.display()));
    }
    let abs = std::fs::canonicalize(p)
        .or_else(|_| std::path::absolute(p))
        .map_err(|e| format!("无法解析路径 {}：{e}", p.display()))?;
    let full = abs.to_string_lossy().to_string();
    let s = full.strip_prefix(r"\\?\").unwrap_or(&full);
    // 设备命名空间（如 `\\.\PhysicalDrive0`、`\\.\C:`）无法按盘符/卷 GUID 可靠映射；
    // 不能当作网络路径放行，按“无法确认”拒绝（fail-closed）。
    if s.starts_with(r"\\.\") {
        return Err(format!("路径 {full} 是设备命名空间路径，无法确认其所在磁盘"));
    }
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
/// 保护范围：Windows 目录所在盘、`%SystemDrive%`、本程序所在盘，以及承载 ESP / 活动分区的其它非 USB 磁盘
/// （无论系统盘本身是否已有引导分区，都会扫描所有非 USB 盘）。
pub fn protected_disks() -> Result<Vec<u32>> {
    let r = protected_disks_inner();
    set_protection_error(r.as_ref().err().cloned());
    r
}

/// 只读打开一块可能存在的物理磁盘。
///
/// `0..64` 扫描中不存在的磁盘号（本机实测 `ERROR_FILE_NOT_FOUND=2`）与空读卡器/无介质设备
/// （`ERROR_NOT_READY=21`）返回 `Ok(None)`；其它错误（例如 `ERROR_ACCESS_DENIED=5`）无法确认该盘
/// 是否存在/受保护，按 fail-closed 返回 `Err`。
fn open_phys_ro_if_exists(n: u32) -> Result<Option<Handle>> {
    let path = format!(r"\\.\PhysicalDrive{n}");
    match open_phys_ro(&path) {
        Ok(h) => Ok(Some(h)),
        Err(e) => {
            let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if matches!(code, 2 | 3 | 15 | 21) {
                Ok(None)
            } else {
                Err(format!("无法读取物理磁盘 {n} 的保护状态（{e}）；无法确认其是否受保护，已拒绝所有写入操作"))
            }
        }
    }
}

fn protected_disks_inner() -> Result<Vec<u32>> {
    use std::path::PathBuf;

    let mut protected: Vec<u32> = Vec::new();
    let mut push = |v: Vec<u32>| {
        for d in v {
            if !protected.contains(&d) {
                protected.push(d);
            }
        }
    };

    // 1) Windows 目录（API 取得，不信任环境变量）——必须能解析到至少一块磁盘
    let win = crate::diskinfo::system_windows_directory()
        .map_err(|e| format!("无法确定 Windows 系统目录（{e}），已拒绝所有写入操作"))?;
    let sys = path_disks(&win).map_err(|e| format!("无法确定系统盘（{e}），已拒绝所有写入操作"))?;
    if sys.is_empty() {
        return Err("无法确定系统盘所在的物理磁盘，已拒绝所有写入操作".into());
    }
    let sys_clone = sys.clone();
    push(sys);

    // 2) %SystemDrive%：与 Windows 目录交叉校验；无法读取/为空/映射失败/为空结果都 fail-closed。
    //    （若其指向另一块盘，也一并保护；system_disk 则要求两者必须是同一物理盘。）
    let sd = std::env::var("SystemDrive")
        .map_err(|_| "无法读取 SystemDrive 环境变量，无法交叉校验系统盘，已拒绝所有写入操作".to_string())?;
    let sd_trim = sd.trim().trim_end_matches(['\\', '/']);
    if sd_trim.is_empty() {
        return Err("SystemDrive 环境变量为空，无法交叉校验系统盘，已拒绝所有写入操作".into());
    }
    let root = PathBuf::from(format!("{sd_trim}\\"));
    let sd_disks = path_disks(&root)
        .map_err(|e| format!("无法解析 SystemDrive={sd} 所在的磁盘（{e}），已拒绝所有写入操作"))?;
    if sd_disks.is_empty() {
        return Err(format!("无法确定 SystemDrive={sd} 所在的物理磁盘，已拒绝所有写入操作"));
    }
    push(sd_disks);

    // 3) 本程序所在盘（网络位置返回空，视为不在本地磁盘上）
    let exe = std::env::current_exe().map_err(|e| format!("无法确定程序所在位置（{e}），已拒绝所有写入操作"))?;
    push(path_disks(&exe).map_err(|e| format!("无法确定程序所在的磁盘（{e}），已拒绝所有写入操作"))?);

    // 4) 系统盘布局必须可读；且系统盘不能是虚拟盘 / 文件虚拟盘 / 存储空间（无法可靠识别宿主盘）。
    let idx = crate::diskinfo::LetterIndex::build();
    for d in &sys_clone {
        crate::diskinfo::read_layout_with(*d, &idx)
            .map_err(|e| format!("无法读取系统盘（磁盘 {d}）的分区布局（{e}），已拒绝所有写入操作"))?;
        let h = open_phys_ro(&format!(r"\\.\PhysicalDrive{d}"))?;
        let raw = query_descriptor(&h)?;
        if matches!(raw.bus, BUS_TYPE_VIRTUAL | BUS_TYPE_FILE_BACKED_VIRTUAL | BUS_TYPE_SPACES) {
            return Err(format!(
                "当前系统盘位于不支持的总线类型（{}，虚拟盘/VHD/存储空间），无法可靠识别宿主磁盘，已拒绝所有写入操作",
                crate::diskinfo::bus_name(raw.bus)
            ));
        }
    }

    // 5) 引导分区保护（fail-closed）：无论系统盘本身是否已有 ESP/活动分区，都扫描所有非 USB 磁盘。
    //    候选盘 open（非“不存在/无介质”错误）、描述符、布局读取任一失败都无法确认是否承载引导分区 → Err。
    for n in 0..64u32 {
        if protected.contains(&n) {
            continue;
        }
        let Some(h) = open_phys_ro_if_exists(n)? else { continue };
        let raw = query_descriptor(&h)
            .map_err(|e| format!("无法读取物理磁盘 {n} 的描述符（{e}），无法确认其是否承载引导分区，已拒绝所有写入操作"))?;
        // USB 不作为受保护引导盘扫描（允许用户把旧启动 U 盘作为目标）；
        // 虚拟盘/VHD/存储空间既不是常规物理盘、也不能作为写入目标（见 check_identity），无需扫描，
        // 避免一块不可读的虚拟盘让整个保护判定 fail-closed 而阻塞所有正常写入。
        if matches!(raw.bus, BUS_TYPE_USB | BUS_TYPE_VIRTUAL | BUS_TYPE_FILE_BACKED_VIRTUAL | BUS_TYPE_SPACES) {
            continue;
        }
        let layout = crate::diskinfo::read_layout_with(n, &idx)
            .map_err(|e| format!("无法读取物理磁盘 {n} 的分区布局（{e}），无法确认其是否承载引导分区，已拒绝所有写入操作"))?;
        if has_boot_partition(&layout) {
            protected.push(n);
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
        // 虚拟盘(14)/存储空间(16)/发布版 VHD(15) 不会被当作可写目标（check_identity 也会拒绝），
        // 在此一并标为受保护：磁盘工具页只读展示，不再让用户选中后才在写入前报错。
        let is_protected = all_protected || protected.contains(&n) || !bus_ok_for_target(raw.bus, false);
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
        let Ok(ss) = sector_size(&h) else {
            // 无法确认扇区大小的磁盘不列入候选（后续校验也会失败）。
            continue;
        };
        result.push(UsbDisk {
            number: n,
            vendor: raw.vendor,
            product: raw.product,
            serial: raw.serial,
            size,
            sector_size: ss,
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

/// 目标磁盘总线类型是否允许用于当前操作：
/// - `require_usb = true`（启动盘）：仅 USB；调试版 + `RBOOT_ALLOW_VHD=1` 时允许文件虚拟盘。
/// - `require_usb = false`（磁盘工具）：允许常规本地盘/USB，但显式拒绝虚拟盘(14)、存储空间(16)，
///   以及文件虚拟盘(15)（仅调试版 VHD 自测白名单放行），因为无法可靠识别/隔离其宿主或同池卷。
fn bus_ok_for_target(raw_bus: u32, require_usb: bool) -> bool {
    if require_usb {
        return bus_allowed(raw_bus);
    }
    if raw_bus == BUS_TYPE_VIRTUAL || raw_bus == BUS_TYPE_SPACES {
        return false;
    }
    if raw_bus == BUS_TYPE_FILE_BACKED_VIRTUAL {
        return allow_vhd();
    }
    true
}

/// 用已打开的句柄核对磁盘身份：仍是同一块设备（厂商 / 型号 / 序列号 / 容量一致），总线符合要求。
/// 注意：`lock_disk` 会在最终的读写句柄上再调用一次，避免“校验与写入之间设备被替换”。
pub fn check_identity(h: &Handle, expected: &UsbDisk, require_usb: bool) -> Result<()> {
    let raw = query_descriptor(h)?;
    if !bus_ok_for_target(raw.bus, require_usb) {
        return Err(if require_usb {
            "安全检查失败：目标磁盘不是 USB 设备，已拒绝操作。".into()
        } else {
            format!(
                "安全检查失败：不支持对总线类型为 {} 的磁盘执行破坏性操作（虚拟盘/存储空间无法可靠隔离），已拒绝。",
                crate::diskinfo::bus_name(raw.bus)
            )
        });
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

/// 把卷根路径（"E:\\"）转换为 `\\.\E:`；也接受 `\\?\Volume{GUID}\` 形式。
fn volume_device_path(root: &str) -> Result<String> {
    let t = root.trim_end_matches('\\');
    let b = t.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Ok(format!(r"\\.\{}", t));
    }
    if t.starts_with(r"\\?\Volume{") {
        return Ok(t.to_string());
    }
    Err(format!("无法解析卷根路径 {root}"))
}

fn single_extent_matches(ext: &[(u32, u64, u64)], disk: u32, offset: u64, length: Option<u64>) -> bool {
    ext.len() == 1 && ext[0].0 == disk && ext[0].1 == offset && length.is_none_or(|l| ext[0].2 == l)
}

/// 复核卷仍位于指定磁盘的指定起始偏移（单一 extent）。用于释放锁后的目标身份复核。
pub fn verify_volume_start(root: &str, disk: u32, offset: u64) -> Result<()> {
    let h = Handle::open_query(&volume_device_path(root)?)?;
    let ext = volume_extents(&h)?;
    if !single_extent_matches(&ext, disk, offset, None) {
        return Err(format!(
            "复核失败：卷 {root} 当前不在磁盘 {disk} 的偏移 {offset} 上（实际 extents：{ext:?}），目标可能已变化，已拒绝。"
        ));
    }
    Ok(())
}

/// 复核卷仍位于指定磁盘的指定起始偏移，且长度与分区表预期一致（单一 extent）。
pub fn verify_volume_layout(root: &str, disk: u32, offset: u64, length: u64) -> Result<()> {
    let h = Handle::open_query(&volume_device_path(root)?)?;
    let ext = volume_extents(&h)?;
    if !single_extent_matches(&ext, disk, offset, Some(length)) {
        return Err(format!(
            "复核失败：卷 {root} 的位置/长度与预期不符（预期磁盘 {disk} 偏移 {offset} 长度 {length}，实际 extents：{ext:?}），已拒绝。"
        ));
    }
    Ok(())
}

/// 写入前的最终校验：磁盘仍是同一块设备，且不是系统盘/程序所在盘/源文件所在盘。
/// `require_usb` 为 true 时还要求总线类型为 USB。**任何一项无法确认都拒绝（fail-closed）。**
pub fn verify_disk(expected: &UsbDisk, extra_paths: &[std::path::PathBuf], require_usb: bool) -> Result<UsbDisk> {
    let protected = protected_disks()?;
    if protected.contains(&expected.number) {
        return Err("安全检查失败：目标磁盘承载系统、本程序或引导分区（ESP/活动分区），已拒绝操作。".into());
    }
    let h = open_phys_ro(&expected.path()).map_err(|e| format!("目标磁盘已不可用（{e}）"))?;
    check_identity(&h, expected, require_usb)?;
    for p in extra_paths {
        let disks = path_disks(p).map_err(|e| format!("无法确认 {} 不在目标磁盘上（{e}），已拒绝操作。", p.display()))?;
        if disks.contains(&expected.number) {
            return Err(format!("{} 位于目标磁盘上，写入会将其一并清除，请先把它移到其他磁盘。", p.display()));
        }
    }
    // 临时目录（拆分 install.wim 用）：解析失败同样拒绝（fail-closed，README 明确承诺）。
    let temp = std::env::temp_dir();
    let temp_disks = path_disks(&temp)
        .map_err(|e| format!("无法确认系统临时目录 {} 不在目标磁盘上（{e}），已拒绝操作。", temp.display()))?;
    if temp_disks.contains(&expected.number) {
        return Err("系统临时目录位于目标磁盘上，写入会将其清除，请先更改 TEMP 位置。".into());
    }
    let mut cur = expected.clone();
    cur.sector_size = sector_size(&h)?;
    cur.letters = disk_letters(expected.number);
    cur.is_protected = false;
    Ok(cur)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_bus_policy() {
        assert!(bus_ok_for_target(BUS_TYPE_USB, true));
        assert!(!bus_ok_for_target(3, true)); // 启动盘必须是 USB
        assert!(bus_ok_for_target(BUS_TYPE_USB, false));
        assert!(bus_ok_for_target(3, false)); // 磁盘工具允许内置盘
        assert!(bus_ok_for_target(17, false)); // NVMe
        assert!(!bus_ok_for_target(BUS_TYPE_VIRTUAL, false));
        assert!(!bus_ok_for_target(BUS_TYPE_SPACES, false));
        // 文件虚拟盘仅在调试版 + RBOOT_ALLOW_VHD=1 时作为测试目标放行
        assert_eq!(bus_ok_for_target(BUS_TYPE_FILE_BACKED_VIRTUAL, false), allow_vhd());
    }

    #[test]
    fn device_namespace_path_is_not_treated_as_network() {
        // `\\.\` 无法映射到物理盘，必须按“无法确认”拒绝，而不是当作 UNC 返回空集合放行。
        assert!(path_disks(std::path::Path::new(r"\\.\PhysicalDrive0")).is_err());
        assert!(path_disks(std::path::Path::new(r"\\.\C:\Windows")).is_err());
    }

    #[test]
    fn volume_root_parsing_and_extent_matching() {
        assert_eq!(volume_device_path("E:\\").unwrap(), r"\\.\E:");
        assert_eq!(volume_device_path("e:").unwrap(), r"\\.\e:");
        assert!(volume_device_path("not-a-root").is_err());
        let one = [(2u32, 1024u64 * 1024, 4096u64 * 512)];
        assert!(single_extent_matches(&one, 2, 1024 * 1024, None));
        assert!(single_extent_matches(&one, 2, 1024 * 1024, Some(4096 * 512)));
        assert!(!single_extent_matches(&one, 2, 1024 * 1024, Some(1)));
        assert!(!single_extent_matches(&one, 3, 1024 * 1024, None));
        assert!(!single_extent_matches(&[], 2, 1024 * 1024, None));
        // 跨盘/多 extent 卷一律不接受
        let multi = [(2u32, 0u64, 100u64), (2, 200, 100)];
        assert!(!single_extent_matches(&multi, 2, 0, None));
    }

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
