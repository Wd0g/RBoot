//! 使用系统自带的 fmifs.dll（`FormatEx`，与资源管理器“格式化”同源）格式化已挂载卷：NTFS / exFAT / FAT32(≤32GB)。
//! 动态加载，无链接期依赖。FAT32 的整盘重建走自带的 `fat32.rs`，不受 32GB 限制。

use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

use crate::winutil::{Result, wide};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fs {
    Fat32,
    ExFat,
    Ntfs,
}

impl Fs {
    pub fn name(self) -> &'static str {
        match self {
            Fs::Fat32 => "FAT32",
            Fs::ExFat => "exFAT",
            Fs::Ntfs => "NTFS",
        }
    }

    /// MBR 分区类型字节。
    pub fn mbr_type(self) -> u8 {
        match self {
            Fs::Fat32 => 0x0C,
            Fs::ExFat | Fs::Ntfs => 0x07,
        }
    }
}

#[derive(Default)]
struct State {
    done: bool,
    ok: bool,
    percent: u32,
    output: Vec<String>,
    /// 回调报告的明确错误（错误命令/取消）；优先于 output 用于错误信息。
    error: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { done: false, ok: false, percent: 0, output: Vec::new(), error: None });
/// FormatEx 的回调没有用户参数，且同一时刻只允许一个格式化。
static SERIAL: Mutex<()> = Mutex::new(());
/// 取消请求：由 `cancel_current_format()` 设置，FormatEx 回调在下一次调用时返回 FALSE 中止。
static CANCEL: AtomicBool = AtomicBool::new(false);

type Callback = unsafe extern "system" fn(u32, u32, *mut c_void) -> u8;
type FormatEx = unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u8, u32, Callback);

const CB_PROGRESS: u32 = 0;
const CB_DONE_WITH_STRUCTURE: u32 = 1;
const CB_INCOMPATIBLE_FILE_SYSTEM: u32 = 3;
const CB_INSUFFICIENT_RIGHTS: u32 = 6;
const CB_MEDIA_WRITE_PROTECTED: u32 = 7;
const CB_VOLUME_IN_USE: u32 = 8;
const CB_CANT_QUICK_FORMAT: u32 = 9;
const CB_DONE: u32 = 11;
const CB_BAD_LABEL: u32 = 12;
const CB_OUTPUT: u32 = 14;
const CB_STRUCTURE_PROGRESS: u32 = 15;
const CB_CLUSTER_SIZE_TOO_SMALL: u32 = 16;
const CB_CLUSTER_SIZE_TOO_BIG: u32 = 17;
const CB_VOLUME_TOO_SMALL: u32 = 18;
const CB_VOLUME_TOO_BIG: u32 = 19;
const CB_NO_MEDIA_IN_DRIVE: u32 = 20;
const CB_DEVICE_NOT_READY: u32 = 24;
const CB_CHECKDISK_PROGRESS: u32 = 25;
const CB_READ_ONLY_MODE: u32 = 32;
const CB_ALIGNMENT_VIOLATION: u32 = 37;
const FMIFS_HARDDISK: u32 = 0x0C;

/// fmifs 的 `TEXTOUTPUT`：`{ ULONG Lines; PCHAR Output; }`（不是 `BOOLEAN Lines`）。
/// 用 `#[repr(C)]` 让编译器按平台指针宽度计算 `Output` 偏移（x64 为 8，x86 为 4），不再硬编码。
#[repr(C)]
struct TextOutput {
    lines: u32,
    output: *const c_char,
}

/// 把 fmifs 的 OEM/ANSI 文本（`PCHAR`）按系统 OEM 代码页转成 UTF-16/String；
/// 失败时回退 UTF-8 有损解码。之前直接按 UTF-8 解码会让中文错误信息乱码。
fn decode_oem_text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let bytes = unsafe { CStr::from_ptr(p) }.to_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    let wide_len = unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0) };
    if wide_len > 0 {
        let mut w = vec![0u16; wide_len as usize];
        let n = unsafe {
            MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), bytes.len() as i32, w.as_mut_ptr(), wide_len)
        };
        if n > 0 {
            return String::from_utf16_lossy(&w[..n as usize]);
        }
    }
    String::from_utf8_lossy(bytes).to_string()
}

/// FormatEx 回调命令 → 明确中文错误信息（已知错误命令；未知命令返回 None）。
fn callback_error_message(cmd: u32) -> Option<&'static str> {
    Some(match cmd {
        CB_INCOMPATIBLE_FILE_SYSTEM => "不支持的文件系统（fmifs 无法创建该文件系统）",
        CB_INSUFFICIENT_RIGHTS => "权限不足（请以管理员身份运行）",
        CB_MEDIA_WRITE_PROTECTED => "介质处于写保护状态",
        CB_VOLUME_IN_USE => "卷正在被其他程序使用",
        CB_CANT_QUICK_FORMAT => "该卷不支持快速格式化，请取消“快速格式化”后重试",
        CB_BAD_LABEL => "卷标不合法",
        CB_CLUSTER_SIZE_TOO_SMALL => "簇大小过小",
        CB_CLUSTER_SIZE_TOO_BIG => "簇大小过大",
        CB_VOLUME_TOO_SMALL => "卷容量过小",
        CB_VOLUME_TOO_BIG => "卷容量过大",
        CB_NO_MEDIA_IN_DRIVE => "驱动器中没有介质",
        CB_DEVICE_NOT_READY => "设备未就绪",
        CB_READ_ONLY_MODE => "介质已切换为只读",
        CB_ALIGNMENT_VIOLATION => "分区起始偏移未按簇大小对齐",
        _ => return None,
    })
}

unsafe extern "system" fn callback(cmd: u32, _sub: u32, info: *mut c_void) -> u8 {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    // 一旦请求取消或已记录错误，返回 FALSE 请求中止后续操作（与 Rufus/ReactOS 参考实现一致）。
    if CANCEL.load(Ordering::SeqCst) {
        if s.error.is_none() {
            s.error = Some("操作已取消".into());
        }
        return 0;
    }
    if s.error.is_some() {
        return 0;
    }
    match cmd {
        CB_PROGRESS if !info.is_null() => s.percent = unsafe { *(info as *const u32) },
        CB_DONE if !info.is_null() => {
            s.ok = unsafe { *(info as *const u8) } != 0;
            s.done = true;
        }
        CB_OUTPUT if !info.is_null() => {
            let t = unsafe { &*(info as *const TextOutput) };
            let _lines = t.lines; // 字段存在性/布局由 repr(C) 保证；文本按 NUL 终止读取
            let text = decode_oem_text(t.output);
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                s.output.push(line.to_string());
            }
        }
        // 这些命令在 info 为空时也不应被当作“未知命令”记录（保持旧行为：忽略）。
        CB_PROGRESS | CB_DONE | CB_OUTPUT => {}
        // 进度/结构进度/检查进度：良性命令，继续。
        CB_DONE_WITH_STRUCTURE | CB_STRUCTURE_PROGRESS | CB_CHECKDISK_PROGRESS => {}
        _ => {
            if let Some(msg) = callback_error_message(cmd) {
                s.error = Some(msg.to_string());
                return 0;
            }
            // 未识别的命令：不擅自中止（避免新系统新增的良性命令让格式化失败），仅记录。
            s.output.push(format!("未识别的 FormatEx 回调命令 {cmd}（已忽略）"));
        }
    }
    1
}

/// 格式化 `root`（如 `G:\`）。`cluster = 0` 为默认簇大小。
pub fn format_volume(root: &str, fs: Fs, label: &str, quick: bool, cluster: u32) -> Result<()> {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CANCEL.store(false, Ordering::SeqCst);
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
    unsafe {
        let lib = crate::winutil::load_system_library("fmifs.dll");
        if lib.is_null() {
            return Err("系统缺少 fmifs.dll，无法格式化".into());
        }
        let f = GetProcAddress(lib, c"FormatEx".as_ptr() as *const u8);
        let Some(f) = f else {
            FreeLibrary(lib);
            return Err("fmifs.dll 缺少 FormatEx".into());
        };
        let format_ex: FormatEx = std::mem::transmute(f);
        let root_w = wide(root);
        let fs_w = wide(fs.name());
        let label_w = wide(label);
        format_ex(root_w.as_ptr(), FMIFS_HARDDISK, fs_w.as_ptr(), label_w.as_ptr(), quick as u8, cluster, callback);
        FreeLibrary(lib);
    }
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if s.done && s.ok && s.error.is_none() {
        Ok(())
    } else {
        let last_output = s.output.iter().rev().find(|l| !l.is_empty());
        let detail = match (&s.error, last_output) {
            (Some(e), Some(o)) if o != e => format!("{e}（{o}）"),
            (Some(e), _) => e.clone(),
            (None, Some(o)) => o.clone(),
            (None, None) => String::new(),
        };
        Err(format!("格式化 {root} 为 {} 失败{}", fs.name(), if detail.is_empty() { String::new() } else { format!("：{detail}") }))
    }
}

/// 请求中止当前正在运行的 FormatEx。回调在下一次调用时返回 FALSE；调用方应在返回后
/// 按“可能已完成或部分完成”处理（磁盘状态可能已改变）。
pub fn cancel_current_format() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// 重置回调进度/状态。下一次格式化开始前调用，避免界面读到上一次的 100%。
pub fn reset_progress() {
    // 与 format_volume 的 SERIAL 互斥，避免在另一个格式化进行中重置其状态。
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut s) = STATE.lock() {
        *s = State::default();
    }
}

/// 当前格式化进度（0-100）。
pub fn current_percent() -> u32 {
    STATE.lock().map(|s| s.percent).unwrap_or(0)
}

/// 卷标规范化（按文件系统）：
/// - FAT32 与整盘 native 格式化共用同一规则（ASCII 大写、≤11 字节）；
/// - NTFS 最多 32 个 UTF-16 码元；exFAT 最多 11 个 UTF-16 码元。
pub fn sanitize_label(fs: Fs, label: &str) -> String {
    if fs == Fs::Fat32 {
        return crate::fat32::sanitize_label(label);
    }
    // NTFS 允许 + , ; = [ ] 等字符（仅禁止 " * / : < > ? \ | 及控制字符）；
    // exFAT/FAT 使用更严格的 FAT 非法字符集。
    let bad = match fs {
        Fs::Ntfs => "\"*/:<>?\\|",
        Fs::ExFat | Fs::Fat32 => "\"*+,./:;<=>?[\\]|",
    };
    let max_units = match fs {
        Fs::Ntfs => 32,
        Fs::ExFat | Fs::Fat32 => 11,
    };
    let mut out = String::new();
    let mut units = 0usize;
    for c in label.chars() {
        if c.is_control() || bad.contains(c) {
            continue;
        }
        let u = c.len_utf16();
        if units + u > max_units {
            break;
        }
        units += u;
        out.push(c);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_output_layout_matches_pointer_width() {
        // TEXTOUTPUT { ULONG Lines; PCHAR Output; }：x64 偏移 8，x86 偏移 4。
        let expect = if cfg!(target_pointer_width = "64") { 8 } else { 4 };
        assert_eq!(std::mem::offset_of!(TextOutput, output), expect);
    }

    #[test]
    fn label_rules_by_filesystem() {
        // FAT32 与 native 格式化统一：ASCII 大写、过滤非法字符。
        assert_eq!(sanitize_label(Fs::Fat32, "my usb*disk.v1"), "MY USBDISKV");
        assert_eq!(sanitize_label(Fs::Fat32, "中文"), "");
        assert_eq!(sanitize_label(Fs::Ntfs, "My Data"), "My Data");
        assert_eq!(sanitize_label(Fs::Ntfs, "A+B=C [x]"), "A+B=C [x]");
        assert_eq!(sanitize_label(Fs::Ntfs, "bad/name:?"), "badname");
        // NTFS：32 个 UTF-16 码元以内保留大小写。
        assert_eq!(sanitize_label(Fs::Ntfs, &"a".repeat(40)).chars().count(), 32);
        // exFAT：按 UTF-16 码元计数（表情占 2 个码元），不会超过 11。
        let emoji = sanitize_label(Fs::ExFat, "😀😀😀😀😀😀");
        assert!(emoji.encode_utf16().count() <= 11);
        assert_eq!(emoji.chars().count(), 5);
    }

    #[test]
    fn error_commands_are_mapped() {
        assert!(callback_error_message(CB_VOLUME_IN_USE).unwrap().contains("使用"));
        assert!(callback_error_message(CB_CANT_QUICK_FORMAT).unwrap().contains("快速格式化"));
        assert!(callback_error_message(CB_BAD_LABEL).is_some());
        assert!(callback_error_message(CB_CLUSTER_SIZE_TOO_SMALL).is_some());
        assert!(callback_error_message(CB_CLUSTER_SIZE_TOO_BIG).is_some());
        assert!(callback_error_message(CB_VOLUME_TOO_SMALL).is_some());
        assert!(callback_error_message(CB_VOLUME_TOO_BIG).is_some());
        assert!(callback_error_message(CB_MEDIA_WRITE_PROTECTED).is_some());
        assert!(callback_error_message(CB_INCOMPATIBLE_FILE_SYSTEM).is_some());
        assert!(callback_error_message(CB_NO_MEDIA_IN_DRIVE).is_some());
        assert!(callback_error_message(CB_DEVICE_NOT_READY).is_some());
        assert!(callback_error_message(CB_PROGRESS).is_none());
        assert!(callback_error_message(CB_DONE).is_none());
        assert!(callback_error_message(CB_OUTPUT).is_none());
    }

    #[test]
    fn callback_halts_on_error_and_keeps_success_behavior() {
        // 与 format_volume 的全局 STATE 互斥（避免 include-ignored 并行运行时互相干扰）。
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // 错误命令：记录明确错误并返回 FALSE(0)，请求 FormatEx 中止。
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
        CANCEL.store(false, Ordering::SeqCst);
        let mut dummy: u32 = 0;
        let r = unsafe { callback(CB_VOLUME_IN_USE, 0, &mut dummy as *mut u32 as *mut c_void) };
        assert_eq!(r, 0);
        assert!(STATE.lock().unwrap_or_else(|e| e.into_inner()).error.as_deref().unwrap().contains("使用"));

        // 正常序列：PROGRESS / DONE(true) 返回 TRUE(1)，且记录 done/ok、无 error。
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
        let mut pct: u32 = 42;
        assert_eq!(unsafe { callback(CB_PROGRESS, 0, &mut pct as *mut u32 as *mut c_void) }, 1);
        let mut done: u8 = 1;
        assert_eq!(unsafe { callback(CB_DONE, 0, &mut done as *mut u8 as *mut c_void) }, 1);
        {
            let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
            assert!(s.done && s.ok && s.error.is_none());
            assert_eq!(s.percent, 42);
        }

        // 取消请求：下一次回调返回 FALSE 并记录取消。
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
        CANCEL.store(true, Ordering::SeqCst);
        assert_eq!(unsafe { callback(CB_PROGRESS, 0, &mut pct as *mut u32 as *mut c_void) }, 0);
        assert!(STATE.lock().unwrap_or_else(|e| e.into_inner()).error.as_deref().unwrap().contains("取消"));
        CANCEL.store(false, Ordering::SeqCst);
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
    }
}
