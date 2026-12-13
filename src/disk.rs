//! 物理磁盘底层操作：锁定/卸载、写入 MBR/GPT 分区表、FAT32 格式化、挂载盘符。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose,
    GetLogicalDrives, GetVolumePathNamesForVolumeNameW, SetVolumeMountPointW,
};
use windows_sys::Win32::System::Ioctl::{FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_DISK_UPDATE_PROPERTIES};

use crate::fat32::{self, SectorSink};
use crate::usb::{self, UsbDisk, volume_extents};
use crate::winutil::{AlignedBuf, Handle, Result, from_wide, wide};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// MBR：同时支持 Legacy BIOS 与 UEFI。
    Mbr,
    /// GPT：仅 UEFI。
    Gpt,
}

const ALIGN_BYTES: u64 = 1024 * 1024;
const EDGE_ZERO_BYTES: u64 = 4 * 1024 * 1024;
const GPT_TABLE_BYTES: u64 = 16384;

/// 已锁定并独占的目标磁盘。
pub struct LockedDisk {
    pub disk: UsbDisk,
    phys: Handle,
    _volumes: Vec<Handle>,
}

fn random_u64() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        let r = random_u64().to_le_bytes();
        for b in r {
            if i < N {
                out[i] = b;
                i += 1;
            }
        }
    }
    out
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// 枚举系统内所有卷的 GUID 路径（带结尾反斜杠）。
fn all_volume_names() -> Vec<String> {
    let mut v = Vec::new();
    let mut buf = [0u16; 260];
    unsafe {
        let h = FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32);
        if h == INVALID_HANDLE_VALUE {
            return v;
        }
        loop {
            v.push(from_wide(&buf));
            if FindNextVolumeW(h, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(h);
    }
    v
}

/// 返回位于指定磁盘上的所有卷（GUID 路径，带结尾反斜杠）与其起始偏移。
/// 若某个卷同时跨越目标盘以外的磁盘（动态卷 / 存储空间），返回 Err：不能为了格式化 A 盘而卸载并破坏 B 盘上的数据。
fn volumes_on_disk(disk: u32) -> Result<Vec<(String, u64)>> {
    let mut out = Vec::new();
    for name in all_volume_names() {
        let trimmed = name.trim_end_matches('\\');
        // 无法打开 / 无介质的卷（光驱、空读卡器）不会位于任何磁盘上，跳过
        let Ok(h) = Handle::open_query(trimmed) else { continue };
        let Ok(ext) = volume_extents(&h) else { continue };
        if ext.iter().any(|e| e.0 == disk) && ext.iter().any(|e| e.0 != disk) {
            return Err(format!("卷 {name} 同时跨越多块磁盘（动态卷或存储空间），为避免破坏其它磁盘上的数据，已拒绝操作。"));
        }
        for (d, off, _) in ext {
            if d == disk {
                out.push((name.clone(), off));
            }
        }
    }
    Ok(out)
}

/// 锁定并卸载磁盘上的全部卷，然后独占打开物理磁盘。
///
/// 安全步骤（顺序重要）：
/// 1. 先用只读句柄核对设备身份与保护状态；
/// 2. 锁定并卸载目标盘上的所有卷；`strict`（非 USB 磁盘）时要求锁定必须成功，否则中止，绝不强制卸载正在使用的内置磁盘卷；
/// 3. 卷卸载之后再打开最终的读写句柄，并在**这个句柄**上再次核对身份——杜绝核对之后、写入之前设备被替换 / 磁盘号被重排；
/// 4. 对整盘加锁。
pub fn lock_disk(disk: &UsbDisk, require_usb: bool, log: &mut dyn FnMut(&str)) -> Result<LockedDisk> {
    // 非 USB（内置 / 外置硬盘等）磁盘：必须能干净地锁定，绝不强制卸载
    // （调试版的文件虚拟盘测试目标 bus=15 视同可移动盘处理；发布版 usb::allow_vhd 恒为 false，不会出现）
    let strict = disk.bus != 7 && !(cfg!(debug_assertions) && disk.bus == 15);

    // 第一次核对（只读句柄）：在卸载任何卷之前确认磁盘仍是预期的那一块，且不受保护
    {
        let ro = Handle::open(&disk.path(), GENERIC_READ, 0).map_err(|e| format!("无法打开目标磁盘：{e}"))?;
        usb::check_identity(&ro, disk, require_usb)?;
    }
    if usb::protected_disks()?.contains(&disk.number) {
        return Err("安全检查失败：目标磁盘承载系统或本程序，已拒绝操作。".into());
    }

    let mut locked = Vec::new();
    for (name, _) in volumes_on_disk(disk.number)? {
        let trimmed = name.trim_end_matches('\\');
        let h = Handle::open_rw(trimmed).map_err(|e| format!("无法独占卷 {name}：{e}"))?;
        let mut ok = false;
        // 内置磁盘：多等一会儿（索引 / 杀软偶尔短暂占用刚格式化的卷），仍失败则中止而不是强制卸载
        for _ in 0..(if strict { 30 } else { 10 }) {
            if h.ioctl_none(FSCTL_LOCK_VOLUME).is_ok() {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        if !ok {
            if strict {
                return Err(format!("卷 {name} 正被其他程序占用，无法安全锁定。请关闭占用该磁盘的程序后重试（内置磁盘不会被强制卸载）。"));
            }
            log(&format!("卷 {name} 正被其他程序占用，将强制卸载"));
        }
        h.ioctl_none(FSCTL_DISMOUNT_VOLUME)?;
        locked.push(h);
    }

    // 卷卸载之后才打开最终的读写句柄（之前打开的句柄会继续受已挂载卷的写保护，写入得到 ACCESS_DENIED）
    let phys = Handle::open(
        &disk.path(),
        GENERIC_READ | GENERIC_WRITE,
        FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
    )
    .map_err(|e| format!("无法独占打开磁盘（请关闭占用磁盘的程序）：{e}"))?;
    // 第二次核对（最终读写句柄）：杜绝第一次核对之后、写入之前设备被替换 / 磁盘号被重排
    usb::check_identity(&phys, disk, require_usb)?;
    // 对整盘加锁；部分驱动不支持，忽略失败。
    let _ = phys.ioctl_none(FSCTL_LOCK_VOLUME);
    Ok(LockedDisk { disk: disk.clone(), phys, _volumes: locked })
}
impl LockedDisk {
    fn ss(&self) -> u64 {
        self.disk.sector_size as u64
    }

    /// 在整盘的绝对扇区 `lba` 处写入（长度须为扇区整数倍）。
    pub fn write_lba(&self, lba: u64, data: &[u8]) -> Result<()> {
        let ss = self.ss() as usize;
        if data.len() % ss != 0 {
            return Err("内部错误：写入长度未按扇区对齐".into());
        }
        let off = lba.checked_mul(self.ss()).ok_or("内部错误：写入偏移溢出")?;
        if off.checked_add(data.len() as u64).is_none_or(|end| end > self.disk.size) {
            return Err("内部错误：写入超出磁盘范围，已中止".into());
        }
        let mut buf = AlignedBuf::new(data.len());
        buf.as_mut_slice().copy_from_slice(data);
        self.phys.seek(off)?;
        self.phys.write_all(buf.as_slice())
    }

    fn zero_range(&self, first_lba: u64, sectors: u64) -> Result<()> {
        let chunk = (4 * 1024 * 1024 / self.ss()).max(1);
        let zero = AlignedBuf::new((chunk * self.ss()) as usize);
        let mut done = 0;
        while done < sectors {
            let n = chunk.min(sectors - done);
            self.phys.seek((first_lba + done) * self.ss())?;
            self.phys.write_all(&zero.as_slice()[..(n * self.ss()) as usize])?;
            done += n;
        }
        Ok(())
    }

    fn total_sectors(&self) -> u64 {
        self.disk.size / self.ss()
    }

    /// 清除首尾区域（旧分区表、旧 GPT 备份）。
    pub fn wipe_edges(&self) -> Result<()> {
        let total = self.total_sectors();
        let edge = (EDGE_ZERO_BYTES / self.ss()).min(total / 2);
        self.zero_range(0, edge)?;
        self.zero_range(total - edge, edge)
    }

    /// 写入分区表并返回 (分区起始扇区, 分区扇区数)。
    pub fn write_partition_table(&self, scheme: Scheme, mbr_type: u8) -> Result<(u64, u64)> {
        let ss = self.ss();
        let total = self.total_sectors();
        let start = ALIGN_BYTES / ss;
        // 磁盘太小时下面的扇区算术会下溢；至少要容纳 1MiB 对齐头部 + GPT 备份区 + 一个可用的分区
        let min_sectors = start + 2 * (GPT_TABLE_BYTES / ss).max(1) + 4 + 64 * 1024 * 1024 / ss;
        if total < min_sectors {
            return Err("磁盘容量过小，无法建立分区表".into());
        }
        match scheme {
            Scheme::Mbr => {
                let max_sectors = (total - start).min(u32::MAX as u64);
                // 按 1MiB 向下取整
                let align = ALIGN_BYTES / ss;
                let count = max_sectors / align * align;
                let mut mbr = vec![0u8; ss as usize];
                mbr[440..444].copy_from_slice(&random_bytes::<4>());
                let e = &mut mbr[446..462];
                e[0] = 0x80; // 活动分区（Legacy BIOS 引导必需）
                e[1..4].copy_from_slice(&lba_to_chs(start));
                e[4] = mbr_type; // 0x0C = FAT32 (LBA)，0x07 = NTFS / exFAT
                e[5..8].copy_from_slice(&lba_to_chs(start + count - 1));
                e[8..12].copy_from_slice(&(start as u32).to_le_bytes());
                e[12..16].copy_from_slice(&(count as u32).to_le_bytes());
                mbr[510] = 0x55;
                mbr[511] = 0xAA;
                self.write_lba(0, &mbr)?;
                Ok((start, count))
            }
            Scheme::Gpt => {
                let table_sectors = (GPT_TABLE_BYTES / ss).max(1);
                let last_lba = total - 1;
                let first_usable = 2 + table_sectors;
                let last_usable = last_lba - table_sectors - 1;
                let part_end_raw = last_usable;
                let align = ALIGN_BYTES / ss;
                // 分区末尾对齐到 1MiB 边界（向下取整，再减 1 得最后一个扇区）。
                let part_end = ((part_end_raw + 1) / align * align).saturating_sub(1).max(start);
                let count = (part_end - start + 1).min(u32::MAX as u64);
                let part_end = start + count - 1;

                // 保护性 MBR
                let mut pm = vec![0u8; ss as usize];
                {
                    let e = &mut pm[446..462];
                    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
                    e[4] = 0xEE;
                    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
                    e[8..12].copy_from_slice(&1u32.to_le_bytes());
                    e[12..16].copy_from_slice(&((total - 1).min(u32::MAX as u64) as u32).to_le_bytes());
                }
                pm[510] = 0x55;
                pm[511] = 0xAA;

                // 分区项（128 项 × 128 字节）
                let mut entries = vec![0u8; GPT_TABLE_BYTES as usize];
                {
                    let e = &mut entries[0..128];
                    // EBD0A0A2-B9E5-4433-87C0-68B6B72699C7（基本数据分区）
                    e[0..16].copy_from_slice(&[
                        0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
                    ]);
                    e[16..32].copy_from_slice(&random_bytes::<16>());
                    e[32..40].copy_from_slice(&start.to_le_bytes());
                    e[40..48].copy_from_slice(&part_end.to_le_bytes());
                    for (i, u) in "Windows USB".encode_utf16().enumerate() {
                        e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
                    }
                }
                let entries_crc = crc32(&entries);
                let disk_guid = random_bytes::<16>();

                let make_header = |my: u64, alt: u64, entries_lba: u64| -> Vec<u8> {
                    let mut h = vec![0u8; ss as usize];
                    h[0..8].copy_from_slice(b"EFI PART");
                    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
                    h[12..16].copy_from_slice(&92u32.to_le_bytes());
                    h[24..32].copy_from_slice(&my.to_le_bytes());
                    h[32..40].copy_from_slice(&alt.to_le_bytes());
                    h[40..48].copy_from_slice(&first_usable.to_le_bytes());
                    h[48..56].copy_from_slice(&last_usable.to_le_bytes());
                    h[56..72].copy_from_slice(&disk_guid);
                    h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
                    h[80..84].copy_from_slice(&128u32.to_le_bytes());
                    h[84..88].copy_from_slice(&128u32.to_le_bytes());
                    h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
                    let crc = crc32(&h[0..92]);
                    h[16..20].copy_from_slice(&crc.to_le_bytes());
                    h
                };

                // 写入顺序：先备份、再主表、最后保护性 MBR。
                // 这样中途失败时磁盘看起来仍是空盘，而不是有主表无备份的半成品。
                self.write_lba(last_lba - table_sectors, &entries)?;
                self.write_lba(last_lba, &make_header(last_lba, 1, last_lba - table_sectors))?;
                self.write_lba(2, &entries)?;
                self.write_lba(1, &make_header(1, last_lba, 2))?;
                self.write_lba(0, &pm)?;
                Ok((start, count))
            }
        }
    }

    /// 在分区内格式化 FAT32。
    pub fn format_fat32(
        &self,
        part_start: u64,
        part_sectors: u64,
        label: &str,
        progress: impl FnMut(f32),
    ) -> Result<fat32::Layout> {
        let params = fat32::Params {
            total_sectors: part_sectors,
            sector_size: self.disk.sector_size,
            hidden_sectors: part_start as u32,
            label: label.to_string(),
            volume_id: random_u64() as u32,
        };
        let mut sink = PartitionSink { disk: self, start: part_start };
        fat32::format(&mut sink, &params, progress)
    }

    /// 通知系统重新读取分区表。
    pub fn refresh(&self) {
        let _ = self.phys.ioctl_none(IOCTL_DISK_UPDATE_PROPERTIES);
    }

    pub fn flush(&self) {
        self.phys.flush();
    }
}

struct PartitionSink<'a> {
    disk: &'a LockedDisk,
    start: u64,
}

impl SectorSink for PartitionSink<'_> {
    fn write_sectors(&mut self, sector: u64, data: &[u8]) -> Result<()> {
        self.disk.write_lba(self.start + sector, data)
    }
}

fn lba_to_chs(lba: u64) -> [u8; 3] {
    const HEADS: u64 = 255;
    const SPT: u64 = 63;
    let c = lba / (HEADS * SPT);
    if c > 1023 {
        return [0xFE, 0xFF, 0xFF];
    }
    let h = (lba / SPT) % HEADS;
    let s = lba % SPT + 1;
    [h as u8, ((s & 0x3F) | ((c >> 2) & 0xC0)) as u8, (c & 0xFF) as u8]
}

fn drive_letter_of(volume: &str) -> Option<String> {
    let w = wide(volume);
    let mut buf = vec![0u16; 1024];
    let mut ret = 0u32;
    let ok = unsafe { GetVolumePathNamesForVolumeNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, &mut ret) };
    if ok == 0 {
        return None;
    }
    // 多字符串，以 \0\0 结尾
    let mut i = 0;
    while i < buf.len() && buf[i] != 0 {
        let end = buf[i..].iter().position(|&c| c == 0).map(|p| i + p).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[i..end]);
        if s.len() == 3 && s.ends_with(":\\") {
            return Some(s);
        }
        i = end + 1;
    }
    None
}

/// 等待新分区被系统挂载，必要时手动分配盘符，返回如 "E:\\" 的根路径。
/// `require_fs`：要求文件系统已就绪（根目录可读）；对尚未格式化的 RAW 分区应传 false。
pub fn mount_partition(disk_number: u32, part_start_bytes: u64, timeout: Duration, require_fs: bool) -> Result<String> {
    let begin = Instant::now();
    let mut assigned_attempt = false;
    loop {
        for (name, off) in volumes_on_disk(disk_number).unwrap_or_default() {
            if off != part_start_bytes {
                continue;
            }
            if let Some(root) = drive_letter_of(&name) {
                // 盘符出现不代表文件系统已就绪：等根目录可读
                if !require_fs || std::fs::read_dir(&root).is_ok() {
                    return Ok(root.to_ascii_uppercase());
                }
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            // 给系统几秒自动分配盘符的时间，之后手动分配。
            if begin.elapsed() > Duration::from_secs(4) && !assigned_attempt {
                assigned_attempt = true;
                let used = unsafe { GetLogicalDrives() };
                if let Some(i) = (2..26).rev().find(|i| used & (1 << i) == 0) {
                    let mp = wide(&format!("{}:\\", (b'A' + i as u8) as char));
                    let vn = wide(&name);
                    unsafe { SetVolumeMountPointW(mp.as_ptr(), vn.as_ptr()) };
                }
            }
        }
        if begin.elapsed() > timeout {
            return Err("等待系统挂载新分区超时（请检查是否禁用了自动挂载：mountvol /E）".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn chs_conversion() {
        assert_eq!(lba_to_chs(2048), [32, 33, 0]);
        assert_eq!(lba_to_chs(u32::MAX as u64), [0xFE, 0xFF, 0xFF]);
    }
}
