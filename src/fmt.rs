//! 使用系统自带的 fmifs.dll（`FormatEx`，与资源管理器“格式化”同源）格式化已挂载卷：NTFS / exFAT / FAT32(≤32GB)。
//! 动态加载，无链接期依赖。FAT32 的整盘重建走自带的 `fat32.rs`，不受 32GB 限制。

use std::ffi::c_void;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::FreeLibrary;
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
}

static STATE: Mutex<State> = Mutex::new(State { done: false, ok: false, percent: 0, output: Vec::new() });
/// FormatEx 的回调没有用户参数，且同一时刻只允许一个格式化。
static SERIAL: Mutex<()> = Mutex::new(());

type Callback = unsafe extern "system" fn(u32, u32, *mut c_void) -> u8;
type FormatEx = unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u8, u32, Callback);

const CB_PROGRESS: u32 = 0;
const CB_INSUFFICIENT_RIGHTS: u32 = 6;
const CB_VOLUME_IN_USE: u32 = 8;
const CB_DONE: u32 = 11;
const CB_OUTPUT: u32 = 14;
const FMIFS_HARDDISK: u32 = 0x0C;

unsafe extern "system" fn callback(cmd: u32, _sub: u32, info: *mut c_void) -> u8 {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match cmd {
        CB_PROGRESS if !info.is_null() => s.percent = unsafe { *(info as *const u32) },
        CB_DONE if !info.is_null() => {
            s.ok = unsafe { *(info as *const u8) } != 0;
            s.done = true;
        }
        CB_INSUFFICIENT_RIGHTS => s.output.push("权限不足".into()),
        CB_VOLUME_IN_USE => s.output.push("卷正在被其他程序使用".into()),
        CB_OUTPUT if !info.is_null() => {
            // TEXTOUTPUT { BOOLEAN Lines; PCHAR Output }
            let p = unsafe { *((info as *const u8).add(8) as *const *const u8) };
            if !p.is_null() {
                let c = unsafe { std::ffi::CStr::from_ptr(p as *const std::ffi::c_char) };
                s.output.push(c.to_string_lossy().trim().to_string());
            }
        }
        _ => {}
    }
    1
}

/// 格式化 `root`（如 `G:\`）。`cluster = 0` 为默认簇大小。
pub fn format_volume(root: &str, fs: Fs, label: &str, quick: bool, cluster: u32) -> Result<()> {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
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
    if s.done && s.ok {
        Ok(())
    } else {
        let detail = s.output.iter().rev().find(|l| !l.is_empty()).cloned().unwrap_or_default();
        Err(format!("格式化 {root} 为 {} 失败{}", fs.name(), if detail.is_empty() { String::new() } else { format!("：{detail}") }))
    }
}

/// 当前格式化进度（0-100）。
pub fn current_percent() -> u32 {
    STATE.lock().map(|s| s.percent).unwrap_or(0)
}

/// NTFS / exFAT 卷标限制。
pub fn sanitize_label(fs: Fs, label: &str) -> String {
    let bad = "\"*+,./:;<=>?[\\]|";
    let max = match fs {
        Fs::Ntfs => 32,
        Fs::ExFat => 11,
        Fs::Fat32 => 11,
    };
    label.chars().filter(|c| !c.is_control() && !bad.contains(*c)).take(max).collect::<String>().trim().to_string()
}
