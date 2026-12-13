//! 只读的磁盘/系统信息：分区布局、盘符与卷标、系统盘识别、固件类型、默认语言与时区。
//! 本模块不会修改任何磁盘。

use std::ffi::c_void;
use std::mem::zeroed;

use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
use windows_sys::Win32::System::Ioctl::IOCTL_DISK_GET_DRIVE_LAYOUT_EX;
use windows_sys::Win32::System::SystemInformation::GetFirmwareType;
use windows_sys::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation};

use crate::usb::{self, UsbDisk};
use crate::winutil::{Handle, Result, from_wide, wide};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartStyle {
    Mbr,
    Gpt,
    Raw,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PartEntry {
    pub number: u32,
    pub offset: u64,
    pub length: u64,
    /// GPT 分区 GUID（MBR 为全 0）
    pub part_guid: [u8; 16],
    pub mbr_type: u8,
    pub bootable: bool,
    /// 人类可读的类型：EFI 系统分区 / 微软保留 / 基本数据 / 恢复 …
    pub kind: String,
    pub letter: Option<char>,
    pub label: String,
    pub fs: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskLayout {
    pub style: PartStyle,
    /// diskpart `uniqueid disk` 打印的形式：MBR 为 8 位十六进制，GPT 为 {GUID}（大写）。
    pub disk_id: String,
    /// MBR 磁盘签名（GPT 为 0）
    pub mbr_signature: u32,
    pub parts: Vec<PartEntry>,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// 按 Windows 习惯（前三段小端）格式化 GUID，大写并带花括号。
pub fn fmt_guid(g: &[u8; 16]) -> String {
    format!(
        "{{{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

fn gpt_kind(t: &[u8; 16]) -> &'static str {
    match fmt_guid(t).as_str() {
        "{C12A7328-F81F-11D2-BA4B-00A0C93EC93B}" => "EFI 系统分区",
        "{E3C9E316-0B5C-4DB8-817D-F92DF00215AE}" => "微软保留 (MSR)",
        "{EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}" => "基本数据",
        "{DE94BBA4-06D1-4D40-A16A-BFD50179D6AC}" => "Windows 恢复环境",
        "{024DEE41-33E7-11D3-9D69-0008C781F39F}" => "MBR 分区方案",
        "{0FC63DAF-8483-4772-8E79-3D69D8477DE4}" => "Linux 文件系统",
        _ => "其他",
    }
}

fn mbr_kind(t: u8) -> &'static str {
    match t {
        0x01 | 0x04 | 0x06 | 0x0B | 0x0C | 0x0E => "FAT",
        0x07 => "NTFS / exFAT",
        0x27 => "Windows 恢复环境",
        0xEE => "GPT 保护分区",
        0xEF => "EFI 系统分区",
        0x83 => "Linux",
        0x05 | 0x0F => "扩展分区",
        _ => "其他",
    }
}

/// 读取磁盘的分区布局（只读）。
pub fn read_layout(disk: u32) -> Result<DiskLayout> {
    read_layout_with(disk, &LetterIndex::build())
}

/// 盘符索引：一次性收集 A-Z 各卷的卷标、文件系统与所在磁盘范围，供多块磁盘共用。
pub struct LetterIndex {
    items: Vec<(char, String, String, Vec<(u32, u64, u64)>)>,
}

impl LetterIndex {
    pub fn build() -> Self {
        let mut items = Vec::new();
        for (l, label, fs) in letter_map() {
            let extents = match Handle::open_query(&format!(r"\\.\{l}:")) {
                Ok(h) => usb::volume_extents(&h).unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            items.push((l, label, fs, extents));
        }
        LetterIndex { items }
    }
}

/// 使用已有的盘符索引读取分区布局。
pub fn read_layout_with(disk: u32, idx: &LetterIndex) -> Result<DiskLayout> {
    let h = Handle::open(&format!(r"\\.\PhysicalDrive{disk}"), windows_sys::Win32::Foundation::GENERIC_READ, 0)?;
    let mut buf = vec![0u8; 32 * 1024];
    h.ioctl_raw(
        IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
        std::ptr::null(),
        0,
        buf.as_mut_ptr() as *mut c_void,
        buf.len() as u32,
    )?;
    let style = match u32_at(&buf, 0) {
        0 => PartStyle::Mbr,
        1 => PartStyle::Gpt,
        _ => PartStyle::Raw,
    };
    let count = (u32_at(&buf, 4) as usize).min(128);
    let (disk_id, mbr_signature) = match style {
        PartStyle::Mbr => {
            let sig = u32_at(&buf, 8);
            (format!("{sig:08X}"), sig)
        }
        PartStyle::Gpt => {
            let mut g = [0u8; 16];
            g.copy_from_slice(&buf[8..24]);
            (fmt_guid(&g), 0)
        }
        PartStyle::Raw => (String::new(), 0),
    };
    let mut parts = Vec::new();
    for i in 0..count {
        let o = 48 + i * 144;
        if o + 144 > buf.len() {
            break;
        }
        let pstyle = u32_at(&buf, o);
        let offset = u64_at(&buf, o + 8);
        let length = u64_at(&buf, o + 16);
        let number = u32_at(&buf, o + 24);
        if length == 0 {
            continue;
        }
        let mut e = PartEntry {
            number,
            offset,
            length,
            part_guid: [0; 16],
            mbr_type: 0,
            bootable: false,
            kind: String::new(),
            letter: None,
            label: String::new(),
            fs: String::new(),
        };
        if pstyle == 1 {
            let mut t = [0u8; 16];
            t.copy_from_slice(&buf[o + 32..o + 48]);
            e.part_guid.copy_from_slice(&buf[o + 48..o + 64]);
            e.kind = gpt_kind(&t).to_string();
        } else {
            e.mbr_type = buf[o + 32];
            e.bootable = buf[o + 33] != 0;
            e.kind = mbr_kind(e.mbr_type).to_string();
            if e.mbr_type == 0 {
                continue; // 空项
            }
        }
        if let Some((l, label, fs, _)) = idx.items.iter().find(|(_, _, _, ext)| ext.iter().any(|x| x.0 == disk && x.1 == offset)).cloned() {
            e.letter = Some(l);
            e.label = label;
            e.fs = fs;
        }
        parts.push(e);
    }
    parts.sort_by_key(|p| p.offset);
    Ok(DiskLayout { style, disk_id, mbr_signature, parts })
}

/// 卷的文件系统名称（如 "FAT32" / "NTFS"）。
pub fn volume_fs(root: &str) -> Option<String> {
    let w = wide(root);
    let mut fs = [0u16; 64];
    let ok = unsafe {
        GetVolumeInformationW(w.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), fs.as_mut_ptr(), fs.len() as u32)
    };
    if ok == 0 { None } else { Some(from_wide(&fs)) }
}

/// 所有已挂载盘符的 (盘符, 卷标, 文件系统)。
fn letter_map() -> Vec<(char, String, String)> {
    let mut v = Vec::new();
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    for l in 'A'..='Z' {
        let root = wide(&format!("{l}:\\"));
        // 只查本地固定 / 可移动盘：断开的网络盘、无盘光驱会让 GetVolumeInformationW 阻塞数十秒
        let t = unsafe { GetDriveTypeW(root.as_ptr()) };
        if t != 2 && t != 3 {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok != 0 {
            v.push((l, from_wide(&label), from_wide(&fs)));
        }
    }
    v
}

/// 当前是否以 UEFI 固件启动。
pub fn is_uefi() -> bool {
    let mut t = 0i32;
    unsafe { GetFirmwareType(&mut t) != 0 && t == 2 }
}

#[derive(Clone, Debug)]
pub struct SystemDisk {
    pub disk: UsbDisk,
    pub layout: DiskLayout,
    pub bus: u32,
}

/// 找到 %SystemDrive% 所在的唯一物理磁盘（动态卷/跨盘卷会被拒绝）。
pub fn system_disk() -> Result<SystemDisk> {
    let sd = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let letter = sd.chars().next().unwrap_or('C').to_ascii_uppercase();
    let disks = usb::letter_disks_checked(letter).map_err(|e| format!("无法识别系统盘：{e}"))?;
    if disks.len() != 1 {
        return Err(format!("无法确定系统盘 {letter}: 所在的唯一物理磁盘（检测到 {} 个，可能是动态卷或存储空间）", disks.len()));
    }
    let all = usb::enumerate_all(true);
    let disk = all.into_iter().find(|d| d.number == disks[0]).ok_or("读取系统盘信息失败")?;
    let layout = read_layout(disk.number)?;
    let bus = disk.bus;
    Ok(SystemDisk { disk, layout, bus })
}

pub fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "虚拟",
        15 => "文件虚拟盘",
        16 => "存储空间",
        17 => "NVMe",
        _ => "其他",
    }
}

/// 当前运行的 Windows 的 EditionID（如 "Professional" / "Core"）。
pub fn current_edition_id() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let sub = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let name = wide("EditionID");
    let mut buf = [0u16; 128];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut size)
    };
    if rc != 0 {
        return None;
    }
    let s = from_wide(&buf);
    if s.is_empty() { None } else { Some(s) }
}

/// 本机原生处理器架构。
pub fn native_arch() -> crate::unattend::Arch {
    use windows_sys::Win32::System::SystemInformation::{GetNativeSystemInfo, SYSTEM_INFO};
    let mut si: SYSTEM_INFO = unsafe { zeroed() };
    unsafe { GetNativeSystemInfo(&mut si) };
    match unsafe { si.Anonymous.Anonymous.wProcessorArchitecture } {
        12 => crate::unattend::Arch::Arm64,
        0 => crate::unattend::Arch::X86,
        _ => crate::unattend::Arch::X64,
    }
}

/// 系统默认界面语言，如 "zh-CN"。
pub fn default_ui_language() -> String {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if n > 1 { from_wide(&buf) } else { "zh-CN".into() }
}

/// 系统当前时区的 Windows 标识，如 "China Standard Time"。
pub fn default_timezone() -> String {
    let mut tz: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { zeroed() };
    unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    let s = from_wide(&tz.TimeZoneKeyName);
    if s.is_empty() { "China Standard Time".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_format_is_mixed_endian_uppercase() {
        let g = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
        assert_eq!(fmt_guid(&g), "{EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}");
    }

    /// 生成守卫脚本供手工验证（只读）：目标/guard_ok.cmd 与 guard_bad.cmd
    #[test]
    #[ignore]
    fn live_guard_files() {
        use crate::unattend::{UnattendConfig, guard_script};
        // 允许用环境变量指定（非管理员环境下 system_disk() 读不到磁盘信息）
        let id = std::env::var("RBOOT_TEST_DISKID").unwrap_or_else(|_| system_disk().expect("system disk").layout.disk_id);
        let mut c = UnattendConfig::new(true, 0, id);
        c.pe_reboot_cmd = "echo WOULD-REBOOT".into();
        c.pe_hold = false;
        c.pe_strict_env = false;
        std::fs::write("target/armed.flag", "x").unwrap();
        std::fs::write("target/guard_ok.cmd", guard_script(&c)).unwrap();
        c.pe_strict_env = true;
        std::fs::write("target/guard_strict.cmd", guard_script(&c)).unwrap();
        c.pe_strict_env = false;
        c.disk_id = "{00000000-0000-0000-0000-000000000000}".into();
        std::fs::write("target/guard_bad.cmd", guard_script(&c)).unwrap();
    }

    /// 只读自测：cargo test live_diskinfo -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_diskinfo() {
        println!("uefi={} lang={} tz={}", is_uefi(), default_ui_language(), default_timezone());
        let s = system_disk().expect("system disk");
        println!(
            "system disk {} {} {} bus={} id={} style={:?} size={}",
            s.disk.number, s.disk.vendor, s.disk.product, s.bus, s.layout.disk_id, s.layout.style, s.disk.size
        );
        for p in &s.layout.parts {
            println!("  #{} off={} len={} {} {:?} {:?} {}", p.number, p.offset, p.length, p.kind, p.letter, p.label, p.fs);
        }
        for d in usb::enumerate_all(true) {
            println!("disk {}: {} {} bus={} size={}", d.number, d.vendor, d.product, d.bus, d.size);
        }
    }
}
