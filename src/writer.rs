//! 启动盘制作主流程：校验 → 锁定 → 分区/格式化 → 释放 ISO → 写入引导。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::disk::{self, Scheme};
use crate::iso;
use crate::unattend::{self, Arch, UnattendConfig};
use crate::usb::{self, UsbDisk, human_size};
use crate::wim;
use crate::winutil::{Handle, Result};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};

const COPY_BUF: usize = 4 * 1024 * 1024;
const SYNC_EVERY: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct JobOptions {
    pub iso: PathBuf,
    pub disk: UsbDisk,
    pub scheme: Scheme,
    pub label: String,
    /// 为 MBR 方案写入 Legacy BIOS 引导码（bootsect）。
    pub legacy_bios: bool,
    /// 一键重装：在 U 盘根目录写入 autounattend.xml 与 WinPE 守卫脚本。
    pub unattend: Option<UnattendConfig>,
}

#[derive(Default, Clone)]
pub struct JobState {
    pub stage: String,
    pub detail: String,
    /// 0.0 ~ 1.0
    pub fraction: f32,
    pub logs: Vec<String>,
    pub finished: Option<std::result::Result<Finished, String>>,
}

#[derive(Clone, Debug)]
pub struct Finished {
    pub drive: String,
    pub warnings: Vec<String>,
}

pub struct Shared {
    pub state: Mutex<JobState>,
    pub cancel: AtomicBool,
    /// 当前阶段是否可以取消；格式化 / install.wim 拆分期间置 false，UI 隐藏取消按钮。
    cancelable: AtomicBool,
}

impl Shared {
    pub fn new() -> Arc<Shared> {
        Arc::new(Shared { state: Mutex::new(JobState::default()), cancel: AtomicBool::new(false), cancelable: AtomicBool::new(true) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn snapshot(&self) -> JobState {
        self.lock().clone()
    }

    pub fn set(&self, stage: &str, fraction: f32, detail: &str) {
        let mut s = self.lock();
        if s.stage != stage {
            s.logs.push(stage.to_string());
        }
        s.stage = stage.to_string();
        s.fraction = fraction.clamp(0.0, 1.0);
        s.detail = detail.to_string();
    }

    pub fn progress(&self, fraction: f32, detail: &str) {
        let mut s = self.lock();
        s.fraction = fraction.clamp(0.0, 1.0);
        s.detail = detail.to_string();
    }

    pub fn log(&self, msg: &str) {
        self.lock().logs.push(msg.to_string());
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn set_cancelable(&self, v: bool) {
        self.cancelable.store(v, Ordering::Relaxed);
    }

    pub fn is_cancelable(&self) -> bool {
        self.cancelable.load(Ordering::Relaxed)
    }

    pub fn finish(&self, r: std::result::Result<Finished, String>) {
        self.lock().finished = Some(r);
    }
}

fn check_cancel(sh: &Shared) -> Result<()> {
    if sh.is_cancelled() { Err("操作已取消，U 盘内容不完整，请重新制作。".into()) } else { Ok(()) }
}

struct NonCancelable<'a>(&'a Shared);
impl Drop for NonCancelable<'_> {
    fn drop(&mut self) {
        self.0.set_cancelable(true);
    }
}

struct FileEntry {
    src: PathBuf,
    rel: PathBuf,
    size: u64,
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<FileEntry>, dirs: &mut Vec<PathBuf>) -> Result<()> {
    let rd = fs::read_dir(dir).map_err(|e| format!("读取镜像目录 {} 失败：{e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| e.to_string())?;
        let path = ent.path();
        let rel = path.strip_prefix(root).unwrap().to_path_buf();
        let md = ent.metadata().map_err(|e| e.to_string())?;
        if md.is_dir() {
            dirs.push(rel);
            walk(root, &path, files, dirs)?;
        } else {
            files.push(FileEntry { src: path, rel, size: md.len() });
        }
    }
    Ok(())
}

fn is_install_wim(rel: &Path) -> bool {
    rel.to_string_lossy().replace('/', "\\").eq_ignore_ascii_case("sources\\install.wim")
}

/// 镜像/U 盘上是否存在可被 UEFI 固件加载的默认启动文件（\\EFI\\BOOT\\boot*.efi）。
pub fn has_efi_boot(root: &Path) -> bool {
    let dir = root.join("efi").join("boot");
    ["bootx64.efi", "bootaa64.efi", "bootia32.efi"].iter().any(|f| dir.join(f).exists())
}

/// 校验这是一个 Windows 安装镜像，返回提示信息。
pub fn validate_windows_iso(root: &str) -> Result<()> {
    let r = Path::new(root);
    let has = |p: &str| r.join(p).exists();
    if !has("sources") {
        return Err("该镜像不是 Windows 安装镜像（缺少 sources 目录），RBoot 仅支持制作 Windows 启动盘。".into());
    }
    if !has("sources\\boot.wim") {
        return Err("镜像中找不到 sources\\boot.wim，不是完整的 Windows 安装镜像。".into());
    }
    if !(has("bootmgr") || has_efi_boot(r)) {
        return Err("该镜像缺少 Windows 启动文件（bootmgr 或 efi\\boot\\boot*.efi）。".into());
    }
    if !(has("sources\\install.wim") || has("sources\\install.esd") || has("sources\\install.swm")) {
        return Err("镜像中找不到 sources\\install.wim / install.esd / install.swm。".into());
    }
    Ok(())
}

pub fn run(opts: JobOptions, sh: Arc<Shared>) {
    let r = run_inner(&opts, &sh);
    if let Err(e) = &r {
        sh.log(&format!("失败：{e}"));
    }
    sh.finish(r);
}

fn run_inner(o: &JobOptions, sh: &Shared) -> Result<Finished> {
    let mut warnings: Vec<String> = Vec::new();

    // ① 挂载并校验镜像
    sh.set("正在挂载并校验 ISO 镜像", 0.0, &o.iso.display().to_string());
    let mounted = iso::mount(&o.iso)?;
    validate_windows_iso(&mounted.root)?;
    sh.log(&format!("镜像已挂载到 {}", mounted.root));
    let iso_root = PathBuf::from(&mounted.root);
    let unattend_cfg = match &o.unattend {
        Some(c) => Some(prepare_unattend(c, &iso_root, sh)?),
        None => None,
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk(&iso_root, &iso_root, &mut files, &mut dirs)?;
    let total_bytes: u64 = files.iter().map(|f| f.size).sum();
    check_cancel(sh)?;

    if let Some(big) = files.iter().find(|f| f.size > wim::file_limit() && !is_install_wim(&f.rel)) {
        return Err(format!(
            "镜像中的 {} 超过 4GB，FAT32 无法存放（只有 install.wim 支持自动拆分）。",
            big.rel.display()
        ));
    }
    let needed = total_bytes + 64 * 1024 * 1024;
    if o.disk.size < needed + 2 * 1024 * 1024 {
        return Err(format!(
            "U 盘容量不足：镜像内容约 {}，U 盘仅 {}。",
            human_size(total_bytes),
            human_size(o.disk.size)
        ));
    }
    if o.scheme == Scheme::Gpt && !has_efi_boot(&iso_root) {
        return Err("镜像不含 UEFI 引导文件（efi\\boot\\boot*.efi），无法制作 GPT/UEFI 启动盘。".into());
    }
    if o.scheme == Scheme::Mbr && o.legacy_bios && !iso_root.join("bootmgr").exists() {
        return Err("镜像缺少 bootmgr，无法写入 Legacy BIOS 引导。".into());
    }
    if o.scheme == Scheme::Mbr && !o.legacy_bios && !has_efi_boot(&iso_root) {
        return Err("镜像不含 UEFI 引导文件（efi\\boot\\boot*.efi），无法制作 UEFI 启动盘。".into());
    }

    // ② 安全校验 + 锁定
    sh.set("正在校验目标 U 盘并独占锁定", 0.03, "");
    let disk_info = usb::verify_target(&o.disk, &[o.iso.clone()])?;
    let mut log = |m: &str| sh.log(m);
    let locked = disk::lock_disk(&disk_info, true, &mut log)?;
    check_cancel(sh)?;

    // ③ 分区 + 格式化
    sh.set("正在清理旧分区并重建分区表", 0.06, "");
    locked.wipe_edges()?;
    let (pstart, psectors) = locked.write_partition_table(o.scheme, 0x0C)?;
    let used_bytes = psectors.saturating_mul(disk_info.sector_size as u64);
    if disk_info.size.saturating_sub(used_bytes) > 4 * 1024 * 1024 {
        warnings.push(format!(
            "所选分区方案（{} / FAT32）或 U 盘容量受 32 位限制，仅使用 {}，其余 {} 未分配。",
            match o.scheme {
                Scheme::Mbr => "MBR",
                Scheme::Gpt => "GPT",
            },
            human_size(used_bytes),
            human_size(disk_info.size.saturating_sub(used_bytes))
        ));
    }
    sh.log(&format!(
        "分区表（{}）已写入：起始 {} MiB，大小 {}",
        match o.scheme {
            Scheme::Mbr => "MBR",
            Scheme::Gpt => "GPT",
        },
        pstart * disk_info.sector_size as u64 / 1024 / 1024,
        human_size(psectors * disk_info.sector_size as u64)
    ));
    sh.set("正在格式化为 FAT32", 0.08, "");
    check_cancel(sh)?;
    let _non_cancelable = NonCancelable(sh);
    sh.set_cancelable(false);
    let layout = locked.format_fat32(pstart, psectors, &o.label, |f| {
        sh.progress(0.08 + f * 0.04, "");
    })?;
    if (layout.clusters as u64) * (layout.sectors_per_cluster as u64) * (disk_info.sector_size as u64) < needed {
        return Err("格式化后可用空间不足以存放镜像内容。".into());
    }
    locked.flush();
    locked.refresh();
    drop(locked);
    drop(_non_cancelable);
    check_cancel(sh)?;

    // ④ 等待系统挂载
    sh.set("等待系统挂载新分区", 0.12, "");
    let drive_root = disk::mount_partition_verified(
        &disk_info,
        pstart * disk_info.sector_size as u64,
        Duration::from_secs(40),
        true,
    )?;
    sh.log(&format!("U 盘已挂载为 {drive_root}"));
    let dest_root = PathBuf::from(&drive_root);

    // ⑤ 释放 ISO
    sh.set("正在写入系统文件", 0.15, "");
    for d in &dirs {
    create_dir_retry(&dest_root.join(d)).map_err(|e| format!("创建目录 {} 失败：{e}", d.display()))?;
    }
    // 先复制普通文件，最后处理需要拆分的 install.wim，进度更平滑。
    let mut done_bytes = 0u64;
    let mut buf = vec![0u8; COPY_BUF];
    let report = |done: u64, name: &str| {
        let f = if total_bytes == 0 { 1.0 } else { done as f32 / total_bytes as f32 };
        sh.progress(0.15 + f * 0.80, &format!("{} / {} · {}", human_size(done), human_size(total_bytes), name));
    };
    let mut wim_entry: Option<&FileEntry> = None;
    for f in &files {
        check_cancel(sh)?;
        if is_install_wim(&f.rel) && f.size > wim::file_limit() {
            wim_entry = Some(f);
            continue;
        }
        copy_file(&f.src, &dest_root.join(&f.rel), &mut buf, sh, |n| {
            done_bytes += n;
            report(done_bytes, &f.rel.to_string_lossy());
        })?;
    }
    if let Some(f) = wim_entry {
        sh.log(&format!("install.wim 大小 {}，超过 FAT32 单文件上限，开始拆分为 .swm", human_size(f.size)));
        split_wim(f, &dest_root, sh, done_bytes, total_bytes)?;
        done_bytes += f.size;
        report(done_bytes, "install.swm");
        check_cancel(sh)?;
    }
    check_cancel(sh)?;

    // ⑥ 无人值守应答文件（一键重装）
    if let Some(cfg) = &unattend_cfg {
        sh.set("正在生成无人值守应答文件", 0.955, "");
        write_unattend(cfg, &dest_root, sh)?;
    }
    check_cancel(sh)?;

    // ⑦ 引导
    sh.set("正在写入引导信息并刷新缓存", 0.96, "");
    if o.scheme == Scheme::Mbr && o.legacy_bios {
        match write_bios_boot(&iso_root, &drive_root) {
            Ok(()) => sh.log("Legacy BIOS 引导码已写入"),
            Err(e) => {
                let w = format!("Legacy BIOS 引导码写入失败（UEFI 启动不受影响）：{e}");
                sh.log(&w);
                warnings.push(w);
            }
        }
    }
    flush_volume(&drive_root);
    sh.set("完成", 1.0, "");
    drop(mounted);
    Ok(Finished { drive: drive_root, warnings })
}

/// 在碰任何磁盘之前完成：识别架构、核对本机架构、解析所选版本在镜像中的序号。
fn prepare_unattend(c: &UnattendConfig, iso_root: &Path, sh: &Shared) -> Result<UnattendConfig> {
    let mut cfg = c.clone();
    let efi = iso_root.join("efi").join("boot");
    cfg.arch = if efi.join("bootaa64.efi").exists() && !efi.join("bootx64.efi").exists() {
        Arch::Arm64
    } else if efi.join("bootx64.efi").exists() || !efi.join("bootia32.efi").exists() {
        Arch::X64
    } else {
        Arch::X86
    };
    let host = crate::diskinfo::native_arch();
    if cfg.arch != host && !(cfg.arch == Arch::X86 && host == Arch::X64) {
        return Err(format!("镜像架构（{}）与本机处理器架构（{}）不一致，无法一键重装。", cfg.arch.xml(), host.xml()));
    }
    let src = ["install.wim", "install.esd", "install.swm"].iter().map(|n| iso_root.join("sources").join(n)).find(|p| p.exists());
    if let Some(src) = src {
        match wim::list_images(&src) {
            Ok(images) => {
                let wanted = cfg.edition.edition_ids();
                // 优先选与当前系统相同的子版本（例如 Home 的 CoreSingleLanguage / CoreCountrySpecific），
                // 否则固定先选 Core 会让 OEM 家庭版/单语言版的数字许可证无法自动激活。
                let preferred = cfg.preferred_edition_id.as_deref().filter(|p| wanted.iter().any(|id| id.eq_ignore_ascii_case(p)));
                let found = preferred
                    .and_then(|p| images.iter().find(|i| i.edition_id.eq_ignore_ascii_case(p)))
                    .or_else(|| wanted.iter().find_map(|id| images.iter().find(|i| i.edition_id.eq_ignore_ascii_case(id))));
                match found {
                    Some(img) => {
                        sh.log(&format!("所选版本 → 映像 {}：{}", img.index, img.name));
                        cfg.image_index = Some(img.index);
                        cfg.image_edition_id = Some(img.edition_id.clone());
                        if !img.language.is_empty() {
                            if !img.language.eq_ignore_ascii_case(&cfg.ui_language) {
                                sh.log(&format!("镜像默认语言为 {}，安装界面将使用该语言（区域与输入法仍按所选设置）", img.language));
                            }
                            cfg.image_language = Some(img.language.clone());
                        }
                    }
                    None => {
                        let names: Vec<String> = images.iter().map(|i| i.name.clone()).collect();
                        return Err(format!("镜像中不包含“{}”。可用版本：{}", cfg.edition.label(), names.join("、")));
                    }
                }
            }
            Err(e) => sh.log(&format!("无法读取映像列表（{e}），将仅依靠通用密钥选择版本")),
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

fn write_unattend(cfg: &UnattendConfig, dest_root: &Path, sh: &Shared) -> Result<()> {
    let xml = unattend::generate(cfg)?;
    let dir = dest_root.join("rboot");
    create_dir_retry(&dir).map_err(|e| e.to_string())?;
    // 先清掉旧的一次性令牌，再写新应答文件；即使中途失败也不会留下“旧令牌 + 新应答文件”的组合。
    for f in [unattend::FIRED_FLAG, unattend::ARMED_FLAG, unattend::COMMIT_FLAG] {
        let _ = fs::remove_file(dir.join(f));
    }
    write_file_retry(&dest_root.join("autounattend.xml"), xml.as_bytes()).map_err(|e| format!("写入 autounattend.xml 失败：{e}"))?;
    write_file_retry(&dir.join("guard.cmd"), unattend::guard_script(cfg).as_bytes()).map_err(|e| format!("写入 guard.cmd 失败：{e}"))?;
    write_file_retry(&dir.join(unattend::HALT_CMD), unattend::halt_script().as_bytes()).map_err(|e| format!("写入 halt.cmd 失败：{e}"))?;
    // 写盘阶段只“准备”，不上膛：armed.flag 必须等用户在最后一步确认重启、系统盘/U 盘
    // 身份复核通过、BootNext 成功写入之后，由 do_reboot 写入；commit.flag 只在 Windows
    // 真正提交关机（WM_ENDSESSION）时由关机监听器写入。这样取消/失败/外部中止不会清盘。
    sh.log(&format!(
        "已写入 autounattend.xml：目标磁盘 {}（Disk ID {}），守卫脚本 rboot\\guard.cmd；尚未上膛，需在最后一步确认重启后激活",
        cfg.disk_number, cfg.disk_id
    ));
    write_oem_tweaks(cfg, dest_root, sh)
}

/// 找到已准备好的安装卷（根目录有 autounattend.xml 与 rboot\guard.cmd）。
/// 使用 U 盘当前枚举到的盘符；优先保留制作时的盘符。
pub fn find_prepared_drive(disk: &UsbDisk, preferred: &str) -> Result<String> {
    let mut roots: Vec<String> = Vec::new();
    if preferred.len() >= 2
        && preferred.as_bytes()[1] == b':'
        && disk.letters.iter().any(|l| l.eq_ignore_ascii_case(&preferred.chars().next().unwrap_or('?')))
    {
        roots.push(preferred.to_string());
    }
    for l in &disk.letters {
        let root = format!("{l}:\\");
        if !roots.iter().any(|r| r.eq_ignore_ascii_case(&root)) {
            roots.push(root);
        }
    }
    for root in roots {
        let p = Path::new(&root);
        if p.join("autounattend.xml").exists()
            && p.join("rboot").join(unattend::GUARD_CMD).exists()
            && p.join("rboot").join(unattend::HALT_CMD).exists()
        {
            return Ok(root);
        }
    }
    Err("找不到已写入应答文件的 U 盘卷（U 盘可能已更换或盘符已丢失）".into())
}

/// 最后确认重启时：在 U 盘写入 armed.flag（清除旧 fired/commit）。
pub fn arm_usb_for_reboot(drive_root: &str, disk_number: u32, disk_id: &str) -> Result<()> {
    let root = Path::new(drive_root);
    let dir = root.join("rboot");
    if !root.join("autounattend.xml").exists() || !dir.join(unattend::GUARD_CMD).exists() || !dir.join(unattend::HALT_CMD).exists() {
        return Err("U 盘上的应答文件、守卫脚本或停止脚本不存在，请重新写入后再重启".into());
    }
    create_dir_retry(&dir).map_err(|e| format!("无法创建 rboot 目录：{e}"))?;
    let _ = fs::remove_file(dir.join(unattend::FIRED_FLAG));
    let _ = fs::remove_file(dir.join(unattend::COMMIT_FLAG));
    write_file_retry(&dir.join(unattend::ARMED_FLAG), format!("armed for disk {disk_number} id {disk_id}\r\n").as_bytes())
        .map_err(|e| format!("写入一次性令牌失败：{e}"))?;
    Ok(())
}

/// 取消 / 失败 / 倒计时过期时撤掉 U 盘上的 armed/commit 令牌。
pub fn disarm_usb_tokens(drive_root: &str) -> std::result::Result<(), String> {
    let dir = Path::new(drive_root).join("rboot");
    let mut err = None;
    for f in [unattend::ARMED_FLAG, unattend::COMMIT_FLAG] {
        match fs::remove_file(dir.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => err = Some(format!("无法撤销 U 盘令牌 {f}：{e}")),
        }
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// 把 `$OEM$` 下的延迟清理脚本、外观选项的 SetupComplete.cmd 与空白图标写到安装介质
/// （Setup 会把它们拷进新系统的 %WINDIR%）。已有的 SetupComplete.cmd 不会被覆盖：
/// 只合并 / 替换 RBoot 自己的片段；关闭选项时会清理旧片段。
fn write_oem_tweaks(cfg: &UnattendConfig, dest_root: &Path, sh: &Shared) -> Result<()> {
    let sc = dest_root.join(unattend::OEM_SETUP_COMPLETE_REL);
    let ico = dest_root.join(unattend::OEM_BLANK_ICO_REL);
    let cleanup = dest_root.join(unattend::OEM_CLEANUP_REL);
    let block = unattend::setup_complete_block(cfg);
    let existing = match fs::read(&sc) {
        Ok(bytes) => {
            let s = String::from_utf8(bytes).map_err(|_| "安装介质上已有的 SetupComplete.cmd 不是 UTF-8 / ASCII 编码，为避免破坏它，已中止。请先手动处理该文件。".to_string())?;
            if s.contains("RBOOT-BEGIN") && !s.contains("RBOOT-END") {
                return Err("已有的 SetupComplete.cmd 含不完整的 RBoot 标记，无法安全合并。请先删除该文件后重试。".into());
            }
            Some(s)
        }
        Err(_) => None,
    };
    // 无论是否选择外观调整，都写入首次登录后的延迟清理脚本；FirstLogonCommands 会异步启动它。
    if let Some(dir) = cleanup.parent() {
        create_dir_retry(dir).map_err(|e| format!("创建 $OEM$ 目录失败：{e}"))?;
    }
    write_file_retry(&cleanup, unattend::cleanup_script().as_bytes()).map_err(|e| format!("写入 rboot-cleanup.cmd 失败：{e}"))?;
    sh.log("已写入 $OEM$ 的 rboot-cleanup.cmd（首次登录后延迟清理）");
    if block.is_none() && existing.is_none() && !ico.exists() {
        return Ok(()); // 没选、也没有旧文件：什么都不写
    }
    match unattend::merge_setup_complete(existing.as_deref(), block.as_deref()) {
        Some(content) => {
            if let Some(dir) = sc.parent() {
                create_dir_retry(dir).map_err(|e| format!("创建 $OEM$ 目录失败：{e}"))?;
            }
            write_file_retry(&sc, content.as_bytes()).map_err(|e| format!("写入 SetupComplete.cmd 失败：{e}"))?;
            sh.log("已写入 $OEM$ 的 SetupComplete.cmd（系统外观选项）");
        }
        None => {
            let _ = fs::remove_file(&sc);
        }
    }
    if cfg.hide_shortcut_arrow {
        if let Some(dir) = ico.parent() {
            create_dir_retry(dir).map_err(|e| format!("创建 $OEM$ 目录失败：{e}"))?;
        }
        write_file_retry(&ico, &unattend::blank_icon()).map_err(|e| format!("写入 blank.ico 失败：{e}"))?;
    } else if fs::read(&ico).is_ok_and(|b| b == unattend::blank_icon()) {
        let _ = fs::remove_file(&ico); // 只清理自己生成的
    }
    Ok(())
}

/// 刚挂载的新 FAT32 卷可能被 Windows Defender / 索引器短暂扫描，首次创建根文件偶发
/// ACCESS_DENIED / SHARING_VIOLATION；对可重试错误做短退避，避免把瞬时占用当成失败。
fn retry_io<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut last = None;
    for attempt in 0..8 {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::WouldBlock) && attempt < 7 => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("transient I/O error")))
}

fn create_dir_retry(path: &Path) -> std::io::Result<()> {
    retry_io(|| fs::create_dir_all(path))
}

fn open_create_retry(path: &Path) -> std::io::Result<File> {
    retry_io(|| OpenOptions::new().write(true).create(true).truncate(true).open(path))
}

fn write_file_retry(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    retry_io(|| fs::write(path, bytes))
}

fn copy_file(src: &Path, dst: &Path, buf: &mut [u8], sh: &Shared, mut on_bytes: impl FnMut(u64)) -> Result<()> {
    let mut r = File::open(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
    let mut w = open_create_retry(dst).map_err(|e| format!("创建 {} 失败：{e}", dst.display()))?;
    let mut since_sync = 0u64;
    loop {
        check_cancel(sh)?;
        let n = r.read(buf).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(|e| format!("写入 {} 失败：{e}", dst.display()))?;
        on_bytes(n as u64);
        since_sync += n as u64;
        if since_sync >= SYNC_EVERY {
            w.sync_data().map_err(|e| format!("同步 {} 失败：{e}", dst.display()))?;
            since_sync = 0;
        }
    }
    w.sync_all().map_err(|e| format!("同步 {} 失败：{e}", dst.display()))?;
    Ok(())
}

fn split_wim(f: &FileEntry, dest_root: &Path, sh: &Shared, done_before: u64, total_bytes: u64) -> Result<()> {
    check_cancel(sh)?;
    let _non_cancelable = NonCancelable(sh);
    sh.set_cancelable(false);
    let dest_dir = dest_root.join("sources");
    let swm = dest_dir.join("install.swm");
    let result = std::thread::scope(|s| {
        let h = s.spawn(|| wim::split(&f.src, &swm, wim::part_bytes()));
        while !h.is_finished() {
            let written = swm_total(&dest_dir);
            let fr = if total_bytes == 0 { 0.0 } else { (done_before + written.min(f.size)) as f32 / total_bytes as f32 };
            sh.progress(
                0.15 + fr * 0.80,
                &format!("拆分 install.wim：{} / {}（此步骤无法取消）", human_size(written), human_size(f.size)),
            );
            std::thread::sleep(Duration::from_millis(300));
        }
        h.join().unwrap_or_else(|_| Err("拆分线程异常退出".into()))
    });
    result?;
    // 校验每个分卷都能放进 FAT32
    for e in fs::read_dir(&dest_dir).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("install") && name.ends_with(".swm") {
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            if len > wim::file_limit() {
                return Err(format!("分卷 {name} 仍超过 4GB，拆分失败。"));
            }
        }
    }
    if !swm.exists() {
        return Err("拆分完成但未找到 install.swm。".into());
    }
    Ok(())
}

fn swm_total(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    n.starts_with("install") && n.ends_with(".swm")
                })
                .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
                .sum()
        })
        .unwrap_or(0)
}

/// 使用镜像自带的微软 bootsect.exe 写入 NT6 引导扇区与 MBR 引导码。
fn write_bios_boot(iso_root: &Path, drive_root: &str) -> Result<()> {
    let exe = iso_root.join("boot").join("bootsect.exe");
    if !exe.exists() {
        return Err("镜像中没有 boot\\bootsect.exe".into());
    }
    let drive = drive_root.trim_end_matches('\\');
    let out = std::process::Command::new(&exe)
        .args(["/nt60", drive, "/force", "/mbr"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|e| format!("无法运行 bootsect.exe：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&out.stdout);
        Err(format!("bootsect.exe 返回 {:?}：{}", out.status.code(), text.trim()))
    }
}

fn flush_volume(drive_root: &str) {
    if let Ok(h) = Handle::open(&format!(r"\\.\{}", drive_root.trim_end_matches('\\')), GENERIC_READ | GENERIC_WRITE, 0) {
        h.flush();
    }
}

// ======================================================================
// 使用已有的 Windows 启动 U 盘：只注入应答文件，不清除、不重新制作
// ======================================================================

/// 对已有启动 U 盘的探测结果。
#[derive(Clone, Debug, Default)]
pub struct ExistingUsb {
    /// 承载安装文件的卷根，如 `F:\`
    pub drive: Option<String>,
    /// 是否是可用的 Windows 安装盘（有 sources\boot.wim 与安装映像）
    pub ok: bool,
    /// 卷上是否有 UEFI 启动文件（用于一次性启动项）
    pub uefi_boot: bool,
    pub images: Vec<wim::ImageInfo>,
    pub has_old_unattend: bool,
    pub problem: Option<String>,
}

/// 在 U 盘的各个盘符里找 Windows 安装卷并读取版本列表（只读）。
pub fn probe_existing_usb(disk: &UsbDisk) -> ExistingUsb {
    let mut info = ExistingUsb::default();
    if disk.letters.is_empty() {
        info.problem = Some("该 U 盘没有已分配盘符的分区".into());
        return info;
    }
    let mut last_err = String::from("没有找到 Windows 安装文件");
    for l in &disk.letters {
        let root = format!("{l}:\\");
        let r = Path::new(&root);
        if !r.join("sources").join("boot.wim").exists() {
            last_err = "该 U 盘不是 Windows 安装盘（缺少 sources\\boot.wim；Ventoy 等镜像引导盘暂不支持直接注入）".into();
            continue;
        }
        if let Err(e) = validate_windows_iso(&root) {
            last_err = e;
            continue;
        }
        info.drive = Some(root.clone());
        info.ok = true;
        let efi = r.join("efi").join("boot");
        // UEFI 固件只能读 FAT 分区：NTFS 启动盘（如 Rufus 的 UEFI:NTFS）上的 \EFI\BOOT 固件读不到，不能作为一次性启动目标
        let is_fat = crate::diskinfo::volume_fs(&root).is_some_and(|f| f.to_ascii_uppercase().starts_with("FAT"));
        info.uefi_boot = is_fat && ["bootx64.efi", "bootaa64.efi", "bootia32.efi"].iter().any(|f| efi.join(f).exists());
        info.has_old_unattend = r.join("autounattend.xml").exists();
        if let Some(src) = ["install.wim", "install.esd", "install.swm"].iter().map(|n| r.join("sources").join(n)).find(|p| p.exists()) {
            info.images = wim::list_images(&src).unwrap_or_default();
        }
        return info;
    }
    info.problem = Some(last_err);
    info
}

#[derive(Clone)]
pub struct InjectOptions {
    pub disk: UsbDisk,
    pub drive_root: String,
    pub unattend: UnattendConfig,
}

pub fn inject_run(opts: InjectOptions, sh: Arc<Shared>) {
    let r = inject_inner(&opts, &sh);
    if let Err(e) = &r {
        sh.log(&format!("失败：{e}"));
    }
    sh.finish(r);
}

fn inject_inner(o: &InjectOptions, sh: &Shared) -> Result<Finished> {
    let root = PathBuf::from(&o.drive_root);
    sh.set("正在检查所选启动盘", 0.1, &o.drive_root);
    // 目标必须仍是同一块 U 盘，且不是系统盘 / 本程序所在盘
    let disk = usb::verify_target(&o.disk, &[])?;
    if !disk.letters.iter().any(|l| o.drive_root.starts_with(*l)) {
        return Err("所选卷已不在该 U 盘上，请重新选择。".into());
    }
    validate_windows_iso(&o.drive_root)?;
    let mut warnings = Vec::new();
    let efi = root.join("efi").join("boot");
    if !["bootx64.efi", "bootaa64.efi", "bootia32.efi"].iter().any(|f| efi.join(f).exists()) {
        warnings.push("该 U 盘没有 UEFI 启动文件（\\EFI\\BOOT），无法自动设置一次性启动项，重启时需手动选择 U 盘启动。".to_string());
    }
    sh.set("正在解析所选版本", 0.3, "");
    let cfg = prepare_unattend(&o.unattend, &root, sh)?;
    check_cancel(sh)?;

    sh.set("正在写入应答文件", 0.6, "");
    let old = root.join("autounattend.xml");
    if old.exists() {
        let rboot_generated = fs::read_to_string(&old).map(|s| s.contains("由 RBoot 生成")).unwrap_or(false);
        if rboot_generated {
            // 这是之前 RBoot 写入的应答文件；不拿它覆盖用户原始备份。
            let _ = fs::remove_file(&old);
        } else {
            let mut idx = 0u32;
            let bak = loop {
                let name = if idx == 0 { "autounattend.xml.rboot-bak".to_string() } else { format!("autounattend.xml.rboot-bak.{idx}") };
                let p = root.join(name);
                if !p.exists() {
                    break p;
                }
                idx += 1;
                if idx > 100 {
                    return Err("无法为原有的 autounattend.xml 找到可用的备份文件名".into());
                }
            };
            fs::rename(&old, &bak).map_err(|e| format!("无法备份原有的 autounattend.xml：{e}"))?;
            sh.log(&format!("原有的 autounattend.xml 已备份为 {}", bak.file_name().unwrap_or_default().to_string_lossy()));
        }
    }
    write_unattend(&cfg, &root, sh)?;
    flush_volume(&o.drive_root);
    sh.set("完成", 1.0, "");
    Ok(Finished { drive: o.drive_root.clone(), warnings })
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 端到端自测（会清空目标磁盘！）。仅允许“文件虚拟磁盘（VHD）”，绝不会写入真实 USB。
    /// RBOOT_ALLOW_VHD=1 RBOOT_TEST_DISK=<磁盘号> RBOOT_TEST_ISO=<iso> [RBOOT_TEST_SCHEME=gpt]
    /// cargo test e2e_vhd -- --ignored --nocapture
    #[test]
    #[ignore]
    fn e2e_vhd() {
        let no: u32 = std::env::var("RBOOT_TEST_DISK").expect("RBOOT_TEST_DISK").parse().unwrap();
        let iso = PathBuf::from(std::env::var("RBOOT_TEST_ISO").expect("RBOOT_TEST_ISO"));
        let scheme = if std::env::var("RBOOT_TEST_SCHEME").as_deref() == Ok("gpt") { Scheme::Gpt } else { Scheme::Mbr };
        let disk = usb::enumerate().into_iter().find(|d| d.number == no).expect("disk not listed");
        assert!(disk.vendor.to_lowercase().contains("msft"), "refusing: not a Microsoft virtual disk: {:?}", disk);
        // 一键重装演练：只会把“系统盘的磁盘号/Disk ID”以文本写进虚拟盘上的 autounattend.xml，不会碰系统盘。
        let unattend = if std::env::var("RBOOT_TEST_UNATTEND").as_deref() == Ok("1") {
            let s = crate::diskinfo::system_disk().expect("system disk");
            let mut c = UnattendConfig::new(crate::diskinfo::is_uefi(), s.disk.number, s.layout.disk_id.clone());
            c.disk_size = s.disk.size;
            c.user_name = "RBootTest".into();
            c.password = "p&ss<1>".into();
            c.computer_name = Some("RBOOT-PC".into());
            c.hide_shortcut_arrow = std::env::var("RBOOT_TEST_TWEAKS").is_ok();
            c.show_ext_hidden = std::env::var("RBOOT_TEST_TWEAKS").is_ok();
            Some(c)
        } else {
            None
        };
        let sh = Shared::new();
        run(JobOptions { iso, disk, scheme, label: "RBOOT_TEST".into(), legacy_bios: scheme == Scheme::Mbr, unattend }, sh.clone());
        let s = sh.snapshot();
        for l in &s.logs {
            println!("LOG: {l}");
        }
        match s.finished.expect("finished") {
            Ok(f) => println!("DONE drive={} warnings={:?}", f.drive, f.warnings),
            Err(e) => panic!("job failed: {e}"),
        }
    }

    /// 对已有启动盘注入应答文件的自测（不清盘；仅允许 Msft 虚拟磁盘）。
    /// 需要先用 e2e_vhd 制作好启动盘，并在盘上放一个 marker.txt。
    /// RBOOT_ALLOW_VHD=1 RBOOT_TEST_DISK=<n> cargo test e2e_inject -- --ignored --nocapture
    #[test]
    #[ignore]
    fn e2e_inject() {
        let no: u32 = std::env::var("RBOOT_TEST_DISK").expect("RBOOT_TEST_DISK").parse().unwrap();
        let disk = usb::enumerate_all(false).into_iter().find(|d| d.number == no).expect("disk not listed");
        assert!(disk.vendor.to_lowercase().contains("msft"), "refusing: not a virtual disk: {disk:?}");
        let info = probe_existing_usb(&disk);
        println!("PROBE: ok={} drive={:?} uefi={} old_unattend={} images={} problem={:?}", info.ok, info.drive, info.uefi_boot, info.has_old_unattend, info.images.len(), info.problem);
        assert!(info.ok);
        let drive = info.drive.clone().unwrap();
        let s = crate::diskinfo::system_disk().expect("system disk");
        let mut cfg = UnattendConfig::new(crate::diskinfo::is_uefi(), s.disk.number, s.layout.disk_id.clone());
        cfg.disk_size = s.disk.size;
        cfg.user_name = "InjectTest".into();
        cfg.hide_shortcut_arrow = std::env::var("RBOOT_TEST_TWEAKS").is_ok();
        cfg.show_ext_hidden = std::env::var("RBOOT_TEST_TWEAKS").is_ok();
        let sh = Shared::new();
        inject_run(InjectOptions { disk, drive_root: drive.clone(), unattend: cfg }, sh.clone());
        let st = sh.snapshot();
        for l in &st.logs {
            println!("LOG: {l}");
        }
        match st.finished.unwrap() {
            Ok(f) => println!("DONE drive={} warnings={:?}", f.drive, f.warnings),
            Err(e) => panic!("inject failed: {e}"),
        }
    }}
