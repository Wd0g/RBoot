//! 纯 Rust FAT32 格式化器。
//!
//! 不依赖 format.com / fmifs，因此不受 Windows“FAT32 最大 32GB”限制，
//! 同时按 1MiB 对齐数据区，以获得更好的闪存写入性能。
//! 所有写入都通过 [`SectorSink`] 抽象完成，方便在内存中做单元测试。

use crate::winutil::Result;

pub trait SectorSink {
    /// 在分区内的第 `sector` 个扇区处写入 `data`（长度必为扇区整数倍）。
    fn write_sectors(&mut self, sector: u64, data: &[u8]) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct Params {
    /// 分区总扇区数。
    pub total_sectors: u64,
    pub sector_size: u32,
    /// 分区在整盘上的起始 LBA（写入 BPB 的 HiddenSectors）。
    pub hidden_sectors: u32,
    pub label: String,
    pub volume_id: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub sectors_per_cluster: u32,
    pub reserved_sectors: u32,
    pub fat_sectors: u32,
    pub clusters: u32,
    pub data_start: u32,
}

const NUM_FATS: u32 = 2;
/// Windows 文档要求 FAT32 卷至少有 65,527 簇（"A FAT32 volume must have at least 65,527 clusters"）。
/// 采用 65,525 会让 65,525/65,526 簇的边界卷可能被 Windows 当作 FAT16 或拒绝挂载。
const MIN_CLUSTERS: u32 = 65527;
const MAX_CLUSTERS: u32 = 0x0FFF_FFF5;
const ALIGN_BYTES: u64 = 1024 * 1024;

pub fn cluster_bytes_for(total_bytes: u64) -> u32 {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    match total_bytes {
        b if b <= 260 * MB => 512,
        b if b <= 8 * GB => 4096,
        b if b <= 16 * GB => 8192,
        b if b <= 32 * GB => 16384,
        // 首选 32KB 簇（Microsoft 建议 FAT32 最大推荐簇大小为 32KB）。512e 下 FAT32 最多约 2TiB，
        // 4Kn 下 3–8TB 也用 32KB；只有 > 约 8.8TB（8.0TiB）的 4Kn 卷才会在 plan() 中因超过
        // MAX_CLUSTERS 自动升到 64KB 簇。
        _ => 32768,
    }
}

pub fn plan(p: &Params) -> Result<Layout> {
    let s = p.sector_size as u64;
    if !(512..=4096).contains(&p.sector_size) || !p.sector_size.is_power_of_two() {
        return Err(format!("不支持的扇区大小 {}", p.sector_size));
    }
    if p.total_sectors > u32::MAX as u64 {
        return Err("FAT32 分区扇区数超过 32 位上限".into());
    }
    let total = p.total_sectors as u32;
    let mut spc = (cluster_bytes_for(p.total_sectors * s) / p.sector_size).max(1);
    let reserved = 32u32;
    loop {
        if total <= reserved + 64 {
            return Err("分区过小，无法创建 FAT32".into());
        }
        let est_clusters = (total - reserved) / spc;
        let mut fat = ((est_clusters as u64 + 2) * 4).div_ceil(s) as u32;
        let mut clusters;
        loop {
            clusters = (total - reserved - NUM_FATS * fat) / spc;
            if (clusters as u64 + 2) * 4 <= fat as u64 * s {
                break;
            }
            fat += 1;
        }
        if clusters < MIN_CLUSTERS {
            if spc > 1 {
                spc /= 2;
                continue;
            }
            return Err("分区过小，无法创建 FAT32".into());
        }
        if clusters > MAX_CLUSTERS {
            spc *= 2;
            continue;
        }
        // 让数据区在整盘上按 1MiB 对齐（通过增加保留扇区实现）。
        let align = (ALIGN_BYTES / s).max(1);
        let abs = p.hidden_sectors as u64 + reserved as u64 + (NUM_FATS * fat) as u64;
        let pad = ((align - abs % align) % align) as u32;
        let reserved = reserved + pad;
        let clusters = (total - reserved - NUM_FATS * fat) / spc;
        if clusters < MIN_CLUSTERS {
            return Err("分区过小，无法创建 FAT32".into());
        }
        return Ok(Layout {
            sectors_per_cluster: spc,
            reserved_sectors: reserved,
            fat_sectors: fat,
            clusters,
            data_start: reserved + NUM_FATS * fat,
        });
    }
}

/// 规整为合法的 FAT 卷标（大写、≤11 字符、去除非法字符）。
pub fn sanitize_label(label: &str) -> String {
    let bad = "\"*+,./:;<=>?[\\]|";
    let s: String = label
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control() && !bad.contains(*c))
        .map(|c| c.to_ascii_uppercase())
        .take(11)
        .collect();
    s.trim().to_string()
}

fn label_bytes(label: &str) -> [u8; 11] {
    let l = sanitize_label(label);
    if l.is_empty() {
        // BPB 中用 "NO NAME" 表示无卷标（与 Windows 约定一致）。
        let mut out = [b' '; 11];
        out[..7].copy_from_slice(b"NO NAME");
        out
    } else {
        padded_label(&l)
    }
}

/// 根目录卷标项：空卷标时返回 None（不能写 `NO NAME`，否则 Windows 会把 "NO NAME" 当成真实卷标）。
fn root_label_bytes(label: &str) -> Option<[u8; 11]> {
    let l = sanitize_label(label);
    if l.is_empty() { None } else { Some(padded_label(&l)) }
}

fn padded_label(l: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    for (i, b) in l.bytes().take(11).enumerate() {
        out[i] = b;
    }
    out
}

pub fn boot_sector(p: &Params, l: &Layout) -> Vec<u8> {
    let mut b = vec![0u8; p.sector_size as usize];
    b[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    b[3..11].copy_from_slice(b"MSDOS5.0");
    b[11..13].copy_from_slice(&(p.sector_size as u16).to_le_bytes());
    b[13] = l.sectors_per_cluster as u8;
    b[14..16].copy_from_slice(&(l.reserved_sectors as u16).to_le_bytes());
    b[16] = NUM_FATS as u8;
    // 17..19 RootEntCnt = 0, 19..21 TotSec16 = 0
    b[21] = 0xF8;
    // 22..24 FATSz16 = 0
    b[24..26].copy_from_slice(&63u16.to_le_bytes());
    b[26..28].copy_from_slice(&255u16.to_le_bytes());
    b[28..32].copy_from_slice(&p.hidden_sectors.to_le_bytes());
    b[32..36].copy_from_slice(&(p.total_sectors as u32).to_le_bytes());
    b[36..40].copy_from_slice(&l.fat_sectors.to_le_bytes());
    // 40..42 ExtFlags = 0 (两份 FAT 镜像), 42..44 FSVer = 0
    b[44..48].copy_from_slice(&2u32.to_le_bytes()); // 根目录起始簇
    b[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo
    b[50..52].copy_from_slice(&6u16.to_le_bytes()); // 备份引导扇区
    b[64] = 0x80;
    b[66] = 0x29;
    b[67..71].copy_from_slice(&p.volume_id.to_le_bytes());
    b[71..82].copy_from_slice(&label_bytes(&p.label));
    b[82..90].copy_from_slice(b"FAT32   ");
    // 占位引导代码：cli; hlt; jmp $-1（真正的 BIOS 引导码由后续步骤写入）
    b[90..94].copy_from_slice(&[0xFA, 0xF4, 0xEB, 0xFD]);
    let n = b.len();
    b[510] = 0x55;
    b[511] = 0xAA;
    if n > 512 {
        b[n - 2] = 0x55;
        b[n - 1] = 0xAA;
    }
    b
}

pub fn fsinfo_sector(p: &Params, l: &Layout) -> Vec<u8> {
    let mut b = vec![0u8; p.sector_size as usize];
    b[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    b[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    b[488..492].copy_from_slice(&(l.clusters - 1).to_le_bytes()); // 根目录占 1 簇
    b[492..496].copy_from_slice(&3u32.to_le_bytes());
    b[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    b
}

fn write_zeros<S: SectorSink>(
    sink: &mut S,
    first: u64,
    count: u64,
    sector_size: u32,
    cancel: &mut impl FnMut() -> bool,
) -> Result<()> {
    const CHUNK_BYTES: u64 = 4 * 1024 * 1024;
    let per = (CHUNK_BYTES / sector_size as u64).max(1);
    let zero = vec![0u8; (per * sector_size as u64) as usize];
    let mut done = 0u64;
    while done < count {
        if cancel() {
            return Err("操作已取消：格式化已中断，分区可能处于 RAW 或部分格式化状态，请重新格式化。".into());
        }
        let n = per.min(count - done);
        sink.write_sectors(first + done, &zero[..(n * sector_size as u64) as usize])?;
        done += n;
    }
    Ok(())
}

/// 完整写出一个空 FAT32 文件系统（快速格式化：只清除文件系统元数据），返回布局。
#[allow(dead_code)] // 兼容旧调用/单测；生产路径使用 format_ex / format_with_progress。
pub fn format<S: SectorSink>(sink: &mut S, p: &Params, mut progress: impl FnMut(f32)) -> Result<Layout> {
    format_ex(sink, p, true, || false, &mut progress)
}

/// 写出一个空 FAT32 文件系统，返回布局。
///
/// - `quick = true`：只清零保留区、两份 FAT 与根目录簇（元数据），与旧行为一致；
/// - `quick = false`：先清零整个分区（数据区 + 元数据），再写入文件系统结构；
/// - `cancel`：在清零过程中定期检查，返回 true 时中止并返回明确错误（磁盘可能已被部分清除）。
pub fn format_ex<S: SectorSink>(
    sink: &mut S,
    p: &Params,
    quick: bool,
    mut cancel: impl FnMut() -> bool,
    mut progress: impl FnMut(f32),
) -> Result<Layout> {
    let l = plan(p)?;
    let ss = p.sector_size;
    let sz = ss as u64;
    progress(0.0);

    // 1) 清零：快速格式化只清元数据；完整格式化清零整个分区。
    if quick {
        // 保留区 + 两份 FAT + 根目录簇
        let meta_sectors = l.data_start as u64 + l.sectors_per_cluster as u64;
        let step = (meta_sectors / 20).max(1);
        let mut pos = 0u64;
        while pos < meta_sectors {
            let n = step.min(meta_sectors - pos);
            write_zeros(sink, pos, n, ss, &mut cancel)?;
            pos += n;
            progress(pos as f32 / meta_sectors as f32 * 0.9);
        }
    } else {
        // 完整格式化：清零整个分区（数据区 + 元数据），每 4MiB 检查一次取消。
        let chunk = (4 * 1024 * 1024 / sz).max(1);
        let zero = vec![0u8; (chunk * sz) as usize];
        let mut done = 0u64;
        while done < p.total_sectors {
            if cancel() {
                return Err("操作已取消：完整格式化已中断，分区可能仅被部分清除，请重新格式化。".into());
            }
            let n = chunk.min(p.total_sectors - done);
            sink.write_sectors(done, &zero[..(n * sz) as usize])?;
            done += n;
            progress(done as f32 / p.total_sectors as f32 * 0.9);
        }
    }

    // 2) 引导扇区、FSInfo 及其备份
    let boot = boot_sector(p, &l);
    let fsinfo = fsinfo_sector(p, &l);
    sink.write_sectors(0, &boot)?;
    sink.write_sectors(1, &fsinfo)?;
    sink.write_sectors(6, &boot)?;
    sink.write_sectors(7, &fsinfo)?;

    // 3) 两份 FAT 的前三项：介质描述符、EOC、根目录簇 EOC
    let mut fat0 = vec![0u8; ss as usize];
    fat0[0..4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
    fat0[4..8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    fat0[8..12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    sink.write_sectors(l.reserved_sectors as u64, &fat0)?;
    sink.write_sectors((l.reserved_sectors + l.fat_sectors) as u64, &fat0)?;

    // 4) 根目录首个簇：仅当卷标非空时写入卷标目录项（空卷标保持 0x00 结束标记）
    let mut root = vec![0u8; ss as usize];
    if let Some(lbl) = root_label_bytes(&p.label) {
        root[0..11].copy_from_slice(&lbl);
        root[11] = 0x08;
    }
    sink.write_sectors(l.data_start as u64, &root)?;

    progress(1.0);
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemSink {
        data: Vec<u8>,
        ss: usize,
    }
    impl SectorSink for MemSink {
        fn write_sectors(&mut self, sector: u64, data: &[u8]) -> Result<()> {
            let off = sector as usize * self.ss;
            self.data[off..off + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    fn params(total: u64, ss: u32, hidden: u32) -> Params {
        Params { total_sectors: total, sector_size: ss, hidden_sectors: hidden, label: "win_usb".into(), volume_id: 0x1234_5678 }
    }

    #[test]
    fn plan_values_are_consistent() {
        for (gb, ss) in [(8u64, 512u32), (16, 512), (32, 512), (64, 512), (128, 512), (256, 4096), (1000, 512)] {
            let hidden = (1024 * 1024 / ss) as u32;
            let total = gb * 1000 * 1000 * 1000 / ss as u64 - hidden as u64;
            let p = params(total, ss, hidden);
            let l = plan(&p).unwrap();
            assert!(l.clusters >= MIN_CLUSTERS && l.clusters <= MAX_CLUSTERS, "{gb}GB clusters={}", l.clusters);
            assert!((l.clusters as u64 + 2) * 4 <= l.fat_sectors as u64 * ss as u64);
            assert!(l.data_start as u64 + l.clusters as u64 * l.sectors_per_cluster as u64 <= total);
            assert_eq!((hidden as u64 + l.data_start as u64) * ss as u64 % ALIGN_BYTES, 0, "data area aligned");
            assert!(l.reserved_sectors >= 32);
        }
    }

    #[test]
    fn too_small_is_rejected() {
        assert!(plan(&params(1000, 512, 2048)).is_err());
    }

    #[test]
    fn min_clusters_boundary_matches_windows_docs() {
        // 512e、1MiB 起始：65,525 / 65,526 簇的边界卷（约 34.1MiB）必须被拒绝，65,527 簇才接受。
        assert!(plan(&params(67_573, 512, 2048)).is_err());
        assert!(plan(&params(67_574, 512, 2048)).is_err());
        let l = plan(&params(67_575, 512, 2048)).unwrap();
        assert_eq!(l.clusters, MIN_CLUSTERS);
        assert_eq!(l.clusters, 65_527);
    }

    #[test]
    fn four_kn_large_volumes_prefer_32k_clusters() {
        // 4Kn 3TB/8TB 使用 32KB 簇；只有超过约 8.8TB 才会升到 64KB 簇（而不是按 2TiB 字节阈值直接跳到 64KB）。
        for (gb, expect_spc) in [(3000u64, 8u32), (8000, 8), (16000, 16)] {
            let ss = 4096u32;
            let total = gb * 1000 * 1000 * 1000 / ss as u64;
            let p = params(total, ss, 256);
            let l = plan(&p).unwrap();
            assert_eq!(l.sectors_per_cluster, expect_spc, "{gb}GB 4Kn");
            assert!(l.clusters >= MIN_CLUSTERS && l.clusters <= MAX_CLUSTERS, "{gb}GB clusters={}", l.clusters);
            assert_eq!((p.hidden_sectors as u64 + l.data_start as u64) * ss as u64 % ALIGN_BYTES, 0, "{gb}GB 4Kn aligned");
        }
    }

    #[test]
    fn format_writes_valid_structures() {
        let total = 64 * 1024 * 1024 / 512; // 64MiB 镜像，簇 512B
        let mut sink = MemSink { data: vec![0xAA; total as usize * 512], ss: 512 };
        let p = params(total, 512, 2048);
        let l = format(&mut sink, &p, |_| {}).unwrap();
        let d = &sink.data;
        assert_eq!(&d[510..512], &[0x55, 0xAA]);
        assert_eq!(&d[82..90], b"FAT32   ");
        assert_eq!(&d[71..82], b"WIN_USB    ");
        assert_eq!(u32::from_le_bytes(d[36..40].try_into().unwrap()), l.fat_sectors);
        assert_eq!(u32::from_le_bytes(d[28..32].try_into().unwrap()), 2048);
        // 备份
        assert_eq!(&d[0..512], &d[6 * 512..7 * 512]);
        assert_eq!(&d[512..1024], &d[7 * 512..8 * 512]);
        // FAT 前三项与其余清零
        let f0 = l.reserved_sectors as usize * 512;
        let f1 = (l.reserved_sectors + l.fat_sectors) as usize * 512;
        assert_eq!(&d[f0..f0 + 4], &0x0FFF_FFF8u32.to_le_bytes());
        assert_eq!(&d[f0..f0 + 12], &d[f1..f1 + 12]);
        assert!(d[f0 + 12..f0 + 512 * l.fat_sectors as usize].iter().all(|&b| b == 0));
        // 根目录
        let r = l.data_start as usize * 512;
        assert_eq!(d[r + 11], 0x08);
        assert!(d[r + 32..r + 512 * l.sectors_per_cluster as usize].iter().all(|&b| b == 0));
    }

    #[test]
    fn empty_label_keeps_root_entry_empty_but_bpb_no_name() {
        let total = 64 * 1024 * 1024 / 512;
        let mut sink = MemSink { data: vec![0xAA; total as usize * 512], ss: 512 };
        let p = Params { total_sectors: total, sector_size: 512, hidden_sectors: 2048, label: String::new(), volume_id: 0x1234_5678 };
        let l = format(&mut sink, &p, |_| {}).unwrap();
        let d = &sink.data;
        // BPB 卷标为 "NO NAME"（无卷标约定）
        assert_eq!(&d[71..82], b"NO NAME    ");
        // 根目录不应出现真实的 "NO NAME" 卷标项：首个目录项保持 0x00 结束标记
        let r = l.data_start as usize * 512;
        assert_eq!(d[r], 0x00);
        assert!(d[r..r + 512 * l.sectors_per_cluster as usize].iter().all(|&b| b == 0));
    }

    #[test]
    fn full_format_clears_whole_partition() {
        let total = 64 * 1024 * 1024 / 512;
        let mut sink = MemSink { data: vec![0xAA; total as usize * 512], ss: 512 };
        let p = params(total, 512, 2048);
        let l = format_ex(&mut sink, &p, false, || false, |_| {}).unwrap();
        let d = &sink.data;
        assert_eq!(&d[510..512], &[0x55, 0xAA]);
        assert_eq!(&d[71..82], b"WIN_USB    ");
        // 数据区（元数据之后）也必须被完整清零
        let after_meta = (l.data_start as usize + l.sectors_per_cluster as usize) * 512;
        assert!(d[after_meta..].iter().all(|&b| b == 0), "full format must clear data area");
    }

    #[test]
    fn cancelled_format_reports_explicit_error() {
        let total = 64 * 1024 * 1024 / 512;
        let mut sink = MemSink { data: vec![0xAA; total as usize * 512], ss: 512 };
        let p = params(total, 512, 2048);
        let e = format_ex(&mut sink, &p, false, || true, |_| {}).unwrap_err();
        assert!(e.contains("取消"), "unexpected error: {e}");
        let e = format_ex(&mut sink, &p, true, || true, |_| {}).unwrap_err();
        assert!(e.contains("取消"), "unexpected error: {e}");
    }

    #[test]
    fn label_sanitizing() {
        assert_eq!(sanitize_label("my usb*disk.v1"), "MY USBDISKV");
        assert_eq!(sanitize_label("中文"), "");
        assert_eq!(sanitize_label("  win  "), "WIN");
    }
}
