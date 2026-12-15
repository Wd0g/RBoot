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

/// 分区范围因 32 位限制被截断的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapReason {
    /// 未被截断：分区覆盖全部可用空间（尾部只余 1MiB 对齐余量与分区表保留区）。
    None,
    /// MBR 分区表只有 32 位 LBA，只能使用前 2^32 个扇区。
    MbrLba32,
    /// GPT 分区表本身是 64 位，但 FAT32 的 `BPB_TotSec32` 只有 32 位扇区计数。
    Fat32Sectors32,
}

/// 一次分区表写入的分区范围（纯计算，不写盘；供预检、告警与单元测试使用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartitionPlan {
    pub scheme: Scheme,
    pub sector_size: u32,
    pub start_lba: u64,
    pub sector_count: u64,
    /// 分区最后一个 LBA（= `start_lba + sector_count - 1`）。
    pub last_lba: u64,
    /// 磁盘最后一个 LBA。
    pub disk_last_lba: u64,
    /// GPT 第一个可用 LBA（MBR 下等于起始 LBA）。
    pub first_usable_lba: u64,
    /// GPT 最后一个可用 LBA（MBR 下等于磁盘最后 LBA）。
    pub last_usable_lba: u64,
    /// GPT 分区条目表占用扇区数（MBR 为 0）。
    pub table_sectors: u64,
    pub cap: CapReason,
}

/// 计算分区范围（纯函数，不写盘）。
///
/// - MBR：恒受 32 位 LBA 限制（`sector_count <= u32::MAX`），按 1MiB 向下取整；
/// - GPT + FAT32：受 `BPB_TotSec32` 的 32 位扇区计数限制（`sector_count <= u32::MAX`），
///   截断后重新按 1MiB 向下取整，保证分区末尾仍对齐到 1MiB 边界；
/// - GPT + NTFS/exFAT：不设 32 位上限，分区尽量覆盖到 `last_usable_lba`（按 1MiB 对齐）。
///
/// `fat32` 只在 GPT 下有意义：为 true 时应用 FAT32 的 32 位扇区计数上限。
pub fn plan_partition(total_sectors: u64, sector_size: u32, scheme: Scheme, fat32: bool) -> Result<PartitionPlan> {
    if !(512..=4096).contains(&sector_size) || !sector_size.is_power_of_two() {
        return Err(format!("不支持的扇区大小 {sector_size}"));
    }
    let ss = sector_size as u64;
    let align = ALIGN_BYTES / ss;
    let start = align;
    let table_sectors = match scheme {
        Scheme::Mbr => 0,
        Scheme::Gpt => (GPT_TABLE_BYTES / ss).max(1),
    };
    // 与旧实现保持相同的最小容量预检：1MiB 对齐头 + GPT 主/备表 + 4 扇区保护 + 至少 64MiB 分区。
    let min_table = (GPT_TABLE_BYTES / ss).max(1);
    let min_sectors = start + 2 * min_table + 4 + 64 * 1024 * 1024 / ss;
    if total_sectors < min_sectors {
        return Err("磁盘容量过小，无法建立分区表".into());
    }

    match scheme {
        Scheme::Mbr => {
            let available = total_sectors - start;
            let capped = available > u32::MAX as u64;
            let count = available.min(u32::MAX as u64) / align * align;
            if count == 0 {
                return Err("磁盘容量过小，无法建立分区表".into());
            }
            let last_lba = start + count - 1;
            Ok(PartitionPlan {
                scheme,
                sector_size,
                start_lba: start,
                sector_count: count,
                last_lba,
                disk_last_lba: total_sectors - 1,
                first_usable_lba: start,
                last_usable_lba: total_sectors - 1,
                table_sectors: 0,
                cap: if capped { CapReason::MbrLba32 } else { CapReason::None },
            })
        }
        Scheme::Gpt => {
            let disk_last_lba = total_sectors - 1;
            let first_usable_lba = 2 + table_sectors;
            let last_usable_lba = disk_last_lba - table_sectors - 1;
            // 分区末尾对齐到 1MiB 边界（向下取整，再减 1 得最后一个扇区）。
            let aligned_end = ((last_usable_lba + 1) / align) * align;
            if aligned_end <= start {
                return Err("磁盘容量过小，无法建立分区表".into());
            }
            let mut count = aligned_end - start;
            let mut cap = CapReason::None;
            if fat32 && count > u32::MAX as u64 {
                // 只保留 32 位扇区计数可表示、且仍按 1MiB 对齐的整数倍。
                count = (u32::MAX as u64 / align) * align;
                cap = CapReason::Fat32Sectors32;
            }
            if count == 0 {
                return Err("磁盘容量过小，无法建立分区表".into());
            }
            let last_lba = start + count - 1;
            if last_lba > last_usable_lba {
                return Err("内部错误：分区结束 LBA 超出 GPT 可用范围".into());
            }
            Ok(PartitionPlan {
                scheme,
                sector_size,
                start_lba: start,
                sector_count: count,
                last_lba,
                disk_last_lba,
                first_usable_lba,
                last_usable_lba,
                table_sectors,
                cap,
            })
        }
    }
}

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
fn all_volume_names() -> Result<Vec<String>> {
    let mut v = Vec::new();
    let mut buf = [0u16; 260];
    unsafe {
        let h = FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32);
        if h == INVALID_HANDLE_VALUE {
            return Err(format!("无法枚举系统卷（{}），无法确认目标磁盘上的全部卷", std::io::Error::last_os_error()));
        }
        loop {
            v.push(from_wide(&buf));
            if FindNextVolumeW(h, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(h);
    }
    Ok(v)
}

/// 返回位于指定磁盘上的所有卷（GUID 路径，带结尾反斜杠）与其起始偏移。
/// 若某个卷同时跨越目标盘以外的磁盘（动态卷 / 存储空间），返回 Err：不能为了格式化 A 盘而卸载并破坏 B 盘上的数据。
fn volumes_on_disk(disk: u32) -> Result<Vec<(String, u64)>> {
    let mut out = Vec::new();
    for name in all_volume_names()? {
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
        return Err("安全检查失败：目标磁盘承载系统、本程序或引导分区（ESP/活动分区），已拒绝操作。".into());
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
    // 保护状态也在最终句柄上再核对一次（README 承诺；避免卸载卷期间保护集变化/设备替换被漏掉）。
    if usb::protected_disks()?.contains(&disk.number) {
        return Err("安全检查失败：目标磁盘承载系统、本程序或引导分区（ESP/活动分区），已拒绝操作。".into());
    }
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
        if first_lba.checked_add(sectors).is_none_or(|end| end > self.total_sectors()) {
            return Err("内部错误：清零范围超出磁盘范围，已中止".into());
        }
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
    ///
    /// 兼容旧调用：GPT 下根据 `mbr_type == 0x0C`（FAT32 LBA）推断是否应用 FAT32 的
    /// 32 位扇区计数上限；新代码可显式使用 [`Self::write_partition_table_for`]。
    pub fn write_partition_table(&self, scheme: Scheme, mbr_type: u8) -> Result<(u64, u64)> {
        // 旧调用方（启动盘制作）总是需要 MBR 活动分区标志。
        self.write_partition_table_for(scheme, mbr_type, mbr_type == 0x0C, true)
    }

    /// 写入分区表并返回 (分区起始扇区, 分区扇区数)。
    ///
    /// - MBR：始终受 32 位 LBA 限制；
    /// - GPT + FAT32：受 `BPB_TotSec32` 的 32 位扇区计数限制，截断后仍保持 1MiB 尾对齐；
    /// - GPT + NTFS/exFAT：使用 64 位 LBA 覆盖全部可用空间，不再截断到 2TiB。
    ///
    /// `mbr_active`（仅 MBR 有效）：是否把分区标记为活动（0x80）。启动盘/可移动介质需要；
    /// 磁盘工具整盘重建内置数据盘时不标记，避免刚创建的数据分区被“活动分区保护”误判为引导盘。
    pub fn write_partition_table_for(&self, scheme: Scheme, mbr_type: u8, fat32: bool, mbr_active: bool) -> Result<(u64, u64)> {
        let ss = self.ss();
        let total = self.total_sectors();
        let plan = plan_partition(total, self.disk.sector_size, scheme, fat32)?;
        let start = plan.start_lba;
        let count = plan.sector_count;
        match scheme {
            Scheme::Mbr => {
                let mut mbr = vec![0u8; ss as usize];
                mbr[440..444].copy_from_slice(&random_bytes::<4>());
                let e = &mut mbr[446..462];
                e[0] = if mbr_active { 0x80 } else { 0x00 }; // 活动分区（Legacy BIOS 引导必需）
                e[1..4].copy_from_slice(&lba_to_chs(start, ss));
                e[4] = mbr_type; // 0x0C = FAT32 (LBA)，0x07 = NTFS / exFAT
                e[5..8].copy_from_slice(&lba_to_chs(plan.last_lba, ss));
                e[8..12].copy_from_slice(&(start as u32).to_le_bytes());
                e[12..16].copy_from_slice(&(count as u32).to_le_bytes());
                mbr[510] = 0x55;
                mbr[511] = 0xAA;
                self.write_lba(0, &mbr)?;
                Ok((start, count))
            }
            Scheme::Gpt => {
                let table_sectors = plan.table_sectors;
                let disk_last_lba = plan.disk_last_lba;
                let first_usable = plan.first_usable_lba;
                let last_usable = plan.last_usable_lba;
                let part_end = plan.last_lba;

                // 保护性 MBR
                let mut pm = vec![0u8; ss as usize];
                {
                    let e = &mut pm[446..462];
                    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
                    e[4] = 0xEE;
                    // EndingCHS：可表示时填最后一个 LBA 的 CHS，否则 0xFFFFFF（UEFI 2.11 §5.2.3）。
                    e[5..8].copy_from_slice(&lba_to_chs(disk_last_lba, ss));
                    e[8..12].copy_from_slice(&1u32.to_le_bytes());
                    e[12..16].copy_from_slice(&(disk_last_lba.min(u32::MAX as u64) as u32).to_le_bytes());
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
                self.write_lba(disk_last_lba - table_sectors, &entries)?;
                self.write_lba(disk_last_lba, &make_header(disk_last_lba, 1, disk_last_lba - table_sectors))?;
                self.write_lba(2, &entries)?;
                self.write_lba(1, &make_header(1, disk_last_lba, 2))?;
                self.write_lba(0, &pm)?;
                Ok((start, count))
            }
        }
    }

    /// 在分区内格式化 FAT32（快速格式化：只清元数据）；兼容旧调用。
    pub fn format_fat32(
        &self,
        part_start: u64,
        part_sectors: u64,
        label: &str,
        progress: impl FnMut(f32),
    ) -> Result<fat32::Layout> {
        self.format_fat32_opts(part_start, part_sectors, label, true, || false, progress)
    }

    /// 在分区内格式化 FAT32。
    ///
    /// - `quick = true`：只清文件系统元数据；
    /// - `quick = false`：完整格式化（清零整个分区后再写文件系统结构）；
    /// - `cancel`：清零过程中的取消检查，返回 true 时中止并返回明确错误。
    pub fn format_fat32_opts(
        &self,
        part_start: u64,
        part_sectors: u64,
        label: &str,
        quick: bool,
        cancel: impl FnMut() -> bool,
        progress: impl FnMut(f32),
    ) -> Result<fat32::Layout> {
        let hidden_sectors = u32::try_from(part_start)
            .map_err(|_| format!("分区起始扇区 {part_start} 超出 FAT32 的 HiddenSectors 32 位范围"))?;
        let params = fat32::Params {
            total_sectors: part_sectors,
            sector_size: self.disk.sector_size,
            hidden_sectors,
            label: label.to_string(),
            volume_id: random_u64() as u32,
        };
        let mut sink = PartitionSink { disk: self, start: part_start };
        fat32::format_ex(&mut sink, &params, quick, cancel, progress)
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

/// LBA → 传统 CHS。CHS 以 512 字节扇区为单位，4Kn 盘需先把 LBA 换算为等效 512 字节扇区数。
fn lba_to_chs(lba: u64, sector_size: u64) -> [u8; 3] {
    const HEADS: u64 = 255;
    const SPT: u64 = 63;
    let lba512 = lba.saturating_mul(sector_size) / 512;
    let c = lba512 / (HEADS * SPT);
    if c > 1023 {
        return [0xFE, 0xFF, 0xFF];
    }
    let h = (lba512 / SPT) % HEADS;
    let s = lba512 % SPT + 1;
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

/// 手动为卷分配一个空闲盘符：从 Z 到 C 尝试，检查 `SetVolumeMountPointW` 返回值。
fn assign_drive_letter(volume_name: &str) -> std::result::Result<String, String> {
    if !volume_name.ends_with('\\') {
        return Err(format!("卷路径 {volume_name} 缺少结尾反斜杠，无法分配盘符"));
    }
    let used = unsafe { GetLogicalDrives() };
    let vn = wide(volume_name);
    let mut last_err = String::new();
    for i in (2..26).rev() {
        if used & (1u32 << i) != 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let mp = format!("{letter}:\\");
        let mpw = wide(&mp);
        let ok = unsafe { SetVolumeMountPointW(mpw.as_ptr(), vn.as_ptr()) };
        if ok != 0 {
            return Ok(mp);
        }
        last_err = format!("盘符 {letter}: 分配失败（{}）", std::io::Error::last_os_error());
    }
    if last_err.is_empty() {
        Err("没有可用的空闲盘符（C–Z 均已被占用）".into())
    } else {
        Err(format!("没有可用盘符或均分配失败（最后一次：{last_err}）"))
    }
}

fn mount_partition_inner(disk_number: u32, part_start_bytes: u64, timeout: Duration, require_fs: bool) -> Result<String> {
    let begin = Instant::now();
    let mut last_letter_attempt: Option<Instant> = None;
    let mut assign_error: Option<String> = None;
    let mut saw_volume = false;
    let mut saw_letter = false;
    let mut assigned_root: Option<String> = None;
    loop {
        if let Some(root) = &assigned_root
            && (!require_fs || std::fs::read_dir(root).is_ok())
        {
            return Ok(root.clone());
        }
        // 不再吞掉 volumes_on_disk 的错误（如跨盘卷/动态卷）：直接带上下文返回。
        let volumes = volumes_on_disk(disk_number).map_err(|e| format!("无法枚举磁盘 {disk_number} 上的卷：{e}"))?;
        let mut pending: Vec<String> = Vec::new();
        for (name, off) in volumes {
            if off != part_start_bytes {
                continue;
            }
            saw_volume = true;
            match drive_letter_of(&name) {
                Some(root) => {
                    saw_letter = true;
                    // 盘符出现不代表文件系统已就绪：等根目录可读
                    if !require_fs || std::fs::read_dir(&root).is_ok() {
                        return Ok(root.to_ascii_uppercase());
                    }
                }
                None => pending.push(name),
            }
        }
        // 给系统几秒自动分配盘符的时间；之后手动分配。分配失败会持续重试，而不是只尝试一次。
        if !pending.is_empty() && begin.elapsed() > Duration::from_secs(4) {
            let due = last_letter_attempt.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(true);
            if due {
                last_letter_attempt = Some(Instant::now());
                let mut errs = Vec::new();
                for name in &pending {
                    match assign_drive_letter(name) {
                        Ok(root) => {
                            saw_letter = true;
                            // require_fs 时盘符出现后仍需等待文件系统就绪，下一轮由 drive_letter_of 复核。
                            if !require_fs || std::fs::read_dir(&root).is_ok() {
                                return Ok(root);
                            }
                            assigned_root = Some(root);
                        }
                        Err(e) => errs.push(e),
                    }
                }
                if !errs.is_empty() {
                    assign_error = Some(errs.join("；"));
                }
            }
        }
        if begin.elapsed() > timeout {
            let mut details: Vec<String> = Vec::new();
            if !saw_volume {
                details.push(format!("未在磁盘 {disk_number} 上找到起始于字节偏移 {part_start_bytes} 的分区卷"));
            } else if saw_letter {
                details.push(if require_fs { "已发现盘符，但文件系统尚未就绪".to_string() } else { "已发现盘符".to_string() });
            } else {
                details.push("已找到目标分区卷，但尚未获得盘符".to_string());
            }
            if let Some(e) = assign_error {
                details.push(format!("手动分配盘符失败：{e}"));
            }
            details.push("如自动挂载被禁用请检查 mountvol /E，或手动执行 mountvol <盘符>: \\\\?\\Volume{...}\\ 挂载该卷后重试".to_string());
            return Err(format!("等待系统挂载新分区超时（{}）", details.join("；")));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// 等待新分区被系统挂载，必要时手动分配盘符，返回如 "E:\\" 的根路径。
/// `require_fs`：要求文件系统已就绪（根目录可读）；对尚未格式化的 RAW 分区应传 false。
pub fn mount_partition(disk_number: u32, part_start_bytes: u64, timeout: Duration, require_fs: bool) -> Result<String> {
    mount_partition_inner(disk_number, part_start_bytes, timeout, require_fs)
}

/// 与 [`mount_partition`] 相同，但在返回前复核：
/// 1) 目标物理盘身份仍是 `disk`（型号/序列号/容量/总线）；2) 目标盘当前不是受保护盘；
/// 3) 返回盘符对应的卷仍位于目标盘的同一起始偏移（只允许单一 extent）。
///
/// 用于释放锁之后的挂载/格式化阶段，尽量收紧 TOCTOU 窗口。
pub fn mount_partition_verified(disk: &UsbDisk, part_start_bytes: u64, timeout: Duration, require_fs: bool) -> Result<String> {
    let root = mount_partition(disk.number, part_start_bytes, timeout, require_fs)?;
    let h = Handle::open(&disk.path(), GENERIC_READ, 0).map_err(|e| format!("无法打开目标磁盘以复核身份：{e}"))?;
    usb::check_identity(&h, disk, false)?;
    if usb::protected_disks()?.contains(&disk.number) {
        return Err("复核失败：目标磁盘当前属于受保护磁盘，已拒绝继续操作。".into());
    }
    usb::verify_volume_start(&root, disk.number, part_start_bytes)?;
    Ok(root)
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
        assert_eq!(lba_to_chs(2048, 512), [32, 33, 0]);
        assert_eq!(lba_to_chs(u32::MAX as u64, 512), [0xFE, 0xFF, 0xFF]);
        // 4Kn 下 LBA 256 对应 1MiB，等效于 512e 的 LBA 2048。
        assert_eq!(lba_to_chs(256, 4096), [32, 33, 0]);
    }

    #[test]
    fn gpt_large_disk_not_truncated_for_non_fat32() {
        // 4TB 512e：NTFS/exFAT 的 GPT 分区必须覆盖几乎整盘，而不是被截到 u32::MAX 扇区（2TiB）。
        let ss = 512u32;
        let total = 4_000_000_000_000u64 / ss as u64;
        let gpt = plan_partition(total, ss, Scheme::Gpt, false).unwrap();
        assert_eq!(gpt.cap, CapReason::None);
        assert!(gpt.sector_count > u32::MAX as u64, "4TB GPT NTFS/exFAT must exceed 2TiB, got {}", gpt.sector_count);
        assert_eq!(gpt.start_lba, 2048);
        assert_eq!((gpt.last_lba + 1) % 2048, 0, "tail must stay 1MiB aligned");
        assert!(gpt.last_lba <= gpt.last_usable_lba);
        assert!(gpt.sector_count * ss as u64 > 3_900_000_000_000, "should use nearly the whole 4TB disk");

        // GPT + FAT32：仍受 32 位扇区计数限制，但截断后保持 1MiB 尾对齐。
        let fat = plan_partition(total, ss, Scheme::Gpt, true).unwrap();
        assert_eq!(fat.cap, CapReason::Fat32Sectors32);
        assert!(fat.sector_count <= u32::MAX as u64);
        assert_eq!((fat.last_lba + 1) % 2048, 0, "FAT32 tail must stay 1MiB aligned after cap");
        assert!(fat.last_lba <= fat.last_usable_lba);
        assert_eq!(fat.last_lba, u32::MAX as u64);

        // MBR：所有文件系统都受 32 位 LBA 限制。
        let mbr = plan_partition(total, ss, Scheme::Mbr, false).unwrap();
        assert_eq!(mbr.cap, CapReason::MbrLba32);
        assert!(mbr.sector_count <= u32::MAX as u64);
        assert_eq!(mbr.last_lba, u32::MAX as u64);
        assert_eq!((mbr.last_lba + 1) % 2048, 0);
    }

    #[test]
    fn gpt_4kn_large_disk_uses_64bit_lba() {
        let ss = 4096u32;
        let total = 18_000_000_000_000u64 / ss as u64;
        let gpt = plan_partition(total, ss, Scheme::Gpt, false).unwrap();
        assert_eq!(gpt.cap, CapReason::None);
        assert!(gpt.sector_count > u32::MAX as u64, "18TB 4Kn GPT NTFS/exFAT must not be capped at 16TiB");
        assert_eq!(gpt.start_lba, 256);
        assert_eq!((gpt.last_lba + 1) % 256, 0);
        assert!(gpt.last_lba <= gpt.last_usable_lba);
        let fat = plan_partition(total, ss, Scheme::Gpt, true).unwrap();
        assert_eq!(fat.cap, CapReason::Fat32Sectors32);
        assert!(fat.sector_count <= u32::MAX as u64);
        assert_eq!((fat.last_lba + 1) % 256, 0);
        assert_eq!(fat.last_lba, u32::MAX as u64);
    }

    #[test]
    fn gpt_2tb_boundary_not_capped() {
        let ss = 512u32;
        let total = 2 * 1024 * 1024 * 1024 * 1024u64 / ss as u64;
        let gpt = plan_partition(total, ss, Scheme::Gpt, true).unwrap();
        assert_eq!(gpt.cap, CapReason::None);
        assert!(gpt.sector_count <= u32::MAX as u64);
        assert_eq!((gpt.last_lba + 1) % 2048, 0);
        assert!(gpt.last_lba <= gpt.last_usable_lba);
    }

    #[test]
    fn small_disk_is_rejected_before_writing() {
        // 64MiB 512e 不满足最小分区表布局（约 65MiB 起）。
        assert!(plan_partition(64 * 1024 * 1024 / 512, 512, Scheme::Gpt, false).is_err());
        assert!(plan_partition(64 * 1024 * 1024 / 512, 512, Scheme::Mbr, false).is_err());
        // 7GB 512e 可用。
        assert!(plan_partition(7_000_000_000 / 512, 512, Scheme::Gpt, false).is_ok());
        // 4Kn 512MiB 的 GPT 布局本身可行（FAT32 的最小簇数由 fat32::plan 进一步校验）。
        assert!(plan_partition(512 * 1024 * 1024 / 4096, 4096, Scheme::Gpt, true).is_ok());
    }

    #[test]
    fn gpt_fat32_capped_layout_is_accepted_by_fat32_planner() {
        // formatter 在锁定/擦除前会用 fat32::plan 预检；截断后的 GPT+FAT32 分区必须仍可格式化。
        for (ss, total_bytes) in [(4096u32, 18_000_000_000_000u64), (512, 4_000_000_000_000)] {
            let total = total_bytes / ss as u64;
            let plan = plan_partition(total, ss, Scheme::Gpt, true).unwrap();
            let p = fat32::Params {
                total_sectors: plan.sector_count,
                sector_size: ss,
                hidden_sectors: plan.start_lba as u32,
                label: "WIN".into(),
                volume_id: 0,
            };
            let l = fat32::plan(&p).unwrap_or_else(|e| panic!("ss={ss}: {e}"));
            assert!(l.clusters >= 65527 && l.clusters <= 0x0FFF_FFF5, "ss={ss} clusters={}", l.clusters);
            assert!((p.hidden_sectors as u64 + l.data_start as u64) * ss as u64 % ALIGN_BYTES == 0);
        }
    }
}
