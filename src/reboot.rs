//! reboot_hijack：一次性重启引导接管。
//!
//! 做法（仅 UEFI）：
//! 1. 提升 `SeSystemEnvironmentPrivilege`；
//! 2. 在 NVRAM 写入一个新的 `Boot####` 加载项，设备路径为“U 盘分区（HD 节点：分区 GUID / MBR 签名）+ `\EFI\BOOT\BOOTx64.EFI`”，
//!    这是 UEFI 规范的“短格式设备路径”，固件会自行在所有块设备中按签名找到该分区；
//! 3. 把 `BootNext` 指向它——BootNext 只生效一次且**不改动 BootOrder**，所以下次重启直奔 U 盘，之后恢复原有顺序；
//! 4. `InitiateSystemShutdownExW` 触发带倒计时的重启，可随时 `AbortSystemShutdownW` 取消并撤销 BootNext。
//!
//! 传统 BIOS 没有 NVRAM 启动项概念，无法用软件一次性切换，调用方应提示用户手动选择 U 盘启动。

use std::ffi::c_void;
use std::mem::zeroed;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, LUID, WPARAM};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Shutdown::{
    AbortSystemShutdownW, InitiateSystemShutdownExW, ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::{GetFirmwareEnvironmentVariableW, SetFirmwareEnvironmentVariableExW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GWLP_WNDPROC, MSG, PostMessageW, PostQuitMessage,
    SetWindowLongPtrW, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_QUERYENDSESSION,
};

use crate::diskinfo::{self, PartStyle};
use crate::usb;
use crate::winutil::{Result, last_error, wide};

const EFI_GLOBAL_GUID: &str = "{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}";
const ATTR_NV_BS_RT: u32 = 0x07;
/// 选一个不太可能与厂商冲突的 Boot#### 编号。
const FIRST_SLOT: u16 = 0x0B07;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signature {
    Mbr(u32),
    Gpt([u8; 16]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbBootTarget {
    pub part_number: u32,
    pub start_lba: u64,
    pub size_lba: u64,
    pub sig: Signature,
    /// 如 `\EFI\BOOT\BOOTX64.EFI`
    pub file: String,
}

/// 构造 EFI_DEVICE_PATH：HD(...) / File(...) / End。
pub fn build_device_path(t: &UsbBootTarget) -> Vec<u8> {
    let mut p = Vec::new();
    // Media / Hard Drive (type 4, subtype 1), length 42
    p.extend_from_slice(&[0x04, 0x01]);
    p.extend_from_slice(&42u16.to_le_bytes());
    p.extend_from_slice(&t.part_number.to_le_bytes());
    p.extend_from_slice(&t.start_lba.to_le_bytes());
    p.extend_from_slice(&t.size_lba.to_le_bytes());
    match t.sig {
        Signature::Mbr(s) => {
            let mut g = [0u8; 16];
            g[..4].copy_from_slice(&s.to_le_bytes());
            p.extend_from_slice(&g);
            p.push(0x01); // PartitionFormat: MBR
            p.push(0x01); // SignatureType: MBR signature
        }
        Signature::Gpt(g) => {
            p.extend_from_slice(&g);
            p.push(0x02); // PartitionFormat: GPT
            p.push(0x02); // SignatureType: GUID
        }
    }
    // Media / File Path (type 4, subtype 4)
    let name: Vec<u8> = t.file.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect();
    p.extend_from_slice(&[0x04, 0x04]);
    p.extend_from_slice(&((4 + name.len()) as u16).to_le_bytes());
    p.extend_from_slice(&name);
    // End of hardware device path
    p.extend_from_slice(&[0x7F, 0xFF, 0x04, 0x00]);
    p
}

/// EFI_LOAD_OPTION：Attributes(ACTIVE) + FilePathListLength + Description + FilePathList。
pub fn build_load_option(description: &str, device_path: &[u8]) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(&1u32.to_le_bytes());
    o.extend_from_slice(&(device_path.len() as u16).to_le_bytes());
    for u in description.encode_utf16().chain(std::iter::once(0)) {
        o.extend_from_slice(&u.to_le_bytes());
    }
    o.extend_from_slice(device_path);
    o
}

fn enable_privilege(name: &str) -> Result<()> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return Err(last_error("无法打开进程令牌"));
        }
        let mut luid: LUID = zeroed();
        if LookupPrivilegeValueW(std::ptr::null(), wide(name).as_ptr(), &mut luid) == 0 {
            CloseHandle(token);
            return Err(last_error(&format!("无法查询权限 {name}")));
        }
        let mut tp: TOKEN_PRIVILEGES = zeroed();
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Luid = luid;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let ok = AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        let err = std::io::Error::last_os_error();
        CloseHandle(token);
        // AdjustTokenPrivileges 即使“部分成功”也返回非 0，需检查 ERROR_NOT_ALL_ASSIGNED(1300)
        if ok == 0 || err.raw_os_error() == Some(1300) {
            return Err(format!("无法启用权限 {name}（需要以管理员身份运行）"));
        }
    }
    Ok(())
}

fn set_efi_var(name: &str, data: &[u8]) -> Result<()> {
    let ok = unsafe {
        SetFirmwareEnvironmentVariableExW(
            wide(name).as_ptr(),
            wide(EFI_GLOBAL_GUID).as_ptr(),
            if data.is_empty() { std::ptr::null() } else { data.as_ptr() as *const c_void },
            data.len() as u32,
            ATTR_NV_BS_RT,
        )
    };
    if ok == 0 { Err(last_error(&format!("写入 UEFI 变量 {name} 失败"))) } else { Ok(()) }
}

fn get_efi_var(name: &str) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe {
        GetFirmwareEnvironmentVariableW(wide(name).as_ptr(), wide(EFI_GLOBAL_GUID).as_ptr(), buf.as_mut_ptr() as *mut c_void, buf.len() as u32)
    };
    if n == 0 {
        None
    } else {
        buf.truncate(n as usize);
        Some(buf)
    }
}

fn boot_name(n: u16) -> String {
    format!("Boot{n:04X}")
}

/// 本机原生架构对应的 UEFI 启动文件名。
pub fn native_boot_file() -> &'static str {
    match diskinfo::native_arch() {
        crate::unattend::Arch::Arm64 => "bootaa64.efi",
        crate::unattend::Arch::X86 => "bootia32.efi",
        crate::unattend::Arch::X64 => "bootx64.efi",
    }
}

/// 根据 U 盘盘符（如 `F:\`）计算 UEFI 启动目标。
pub fn target_for_drive(drive_root: &str) -> Result<UsbBootTarget> {
    let letter = drive_root.chars().next().ok_or("无效的盘符")?.to_ascii_uppercase();
    let root_path = format!("{letter}:\\");
    let fs = diskinfo::volume_fs(&root_path).unwrap_or_default();
    if !fs.to_ascii_uppercase().starts_with("FAT") {
        return Err("重装 U 盘不是 FAT 分区，UEFI 固件无法自动读取 \\EFI\\BOOT 下的启动文件，请手动选择 U 盘启动。".into());
    }
    let disks = usb::letter_disks(letter);
    if disks.len() != 1 {
        return Err("无法确定 U 盘所在的物理磁盘".into());
    }
    let disk = usb::enumerate_all(true).into_iter().find(|d| d.number == disks[0]).ok_or("读取 U 盘信息失败")?;
    if !usb::bus_allowed(disk.bus) {
        return Err("目标卷不在 U 盘上，已拒绝写入一次性启动项。".into());
    }
    let layout = diskinfo::read_layout(disk.number)?;
    let part = layout.parts.iter().find(|p| p.letter == Some(letter)).ok_or("在 U 盘分区表中找不到该盘符对应的分区")?;
    let ss = disk.sector_size as u64;
    let sig = match layout.style {
        PartStyle::Gpt => Signature::Gpt(part.part_guid),
        PartStyle::Mbr => Signature::Mbr(layout.mbr_signature),
        PartStyle::Raw => return Err("U 盘没有有效的分区表".into()),
    };
    // 选出 U 盘上实际存在的启动文件
    let root = std::path::PathBuf::from(format!("{letter}:\\EFI\\BOOT"));
    let file = [native_boot_file(), "bootx64.efi", "bootaa64.efi", "bootia32.efi"]
        .into_iter()
        .find(|f| root.join(f).exists())
        .ok_or("U 盘上找不到 EFI\\BOOT 下的 UEFI 启动文件")?;
    Ok(UsbBootTarget {
        part_number: part.number,
        start_lba: part.offset / ss,
        size_lba: part.length / ss,
        sig,
        file: format!("\\EFI\\BOOT\\{}", file.to_ascii_uppercase().replace(".EFI", ".EFI")),
    })
}

/// 写入一次性启动项并设置 BootNext，返回使用的 Boot#### 编号。
pub fn arm_next_boot(target: &UsbBootTarget, description: &str) -> Result<u16> {
    if !diskinfo::is_uefi() {
        return Err("当前电脑以传统 BIOS（Legacy）模式启动，无法通过软件设置一次性启动项。请重启时手动选择 U 盘启动。".into());
    }
    enable_privilege("SeSystemEnvironmentPrivilege")?;
    // 找一个空闲编号
    let mut slot = FIRST_SLOT;
    while get_efi_var(&boot_name(slot)).is_some() {
        slot += 1;
        if slot > FIRST_SLOT + 0x40 {
            return Err("找不到空闲的 UEFI 启动项编号".into());
        }
    }
    let opt = build_load_option(description, &build_device_path(target));
    set_efi_var(&boot_name(slot), &opt)?;
    if let Err(e) = set_efi_var("BootNext", &slot.to_le_bytes()) {
        let _ = set_efi_var(&boot_name(slot), &[]);
        return Err(e);
    }
    // 读回校验
    match get_efi_var("BootNext") {
        Some(v) if v.len() >= 2 && u16::from_le_bytes([v[0], v[1]]) == slot => Ok(slot),
        _ => {
            // 写入可能已生效但读回失败/被改写；BootNext 与 Boot#### 一起撤销，避免留下悬空启动项。
            let _ = set_efi_var("BootNext", &[]);
            let _ = set_efi_var(&boot_name(slot), &[]);
            Err("固件没有保存 BootNext（该主板可能不支持通过 Windows 修改启动项）".into())
        }
    }
}

/// 程序启动时调用：若上次的一次性启动项被遗留（倒计时期间程序被杀 / 崩溃后用 `shutdown /a` 取消），
/// 清除指向 RBoot 重装 U 盘的 BootNext 与对应 Boot####，避免日后某次普通重启意外进入重装流程。
/// 只会清除描述含 “RBoot” 的启动项；返回说明文字。
pub fn cleanup_stale() -> Option<String> {
    if !diskinfo::is_uefi() || enable_privilege("SeSystemEnvironmentPrivilege").is_err() {
        return None;
    }
    let bn = get_efi_var("BootNext")?;
    if bn.len() < 2 {
        return None;
    }
    let slot = u16::from_le_bytes([bn[0], bn[1]]);
    let opt = get_efi_var(&boot_name(slot))?;
    // EFI_LOAD_OPTION：Attributes(4) + FilePathListLength(2) + Description(UTF-16, NUL 结尾)
    let units: Vec<u16> = opt.get(6..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    let desc = String::from_utf16_lossy(&units);
    if !desc.contains("RBoot") {
        return None;
    }
    let a = set_efi_var("BootNext", &[]);
    let b = set_efi_var(&boot_name(slot), &[]);
    if a.is_err() || b.is_err() {
        Some(format!("清除上次遗留的一次性启动项 {} 失败（{desc}），请在固件启动菜单中选择正常系统启动。", boot_name(slot)))
    } else {
        Some(format!("已清除上次遗留的一次性启动项 {}（{desc}）", boot_name(slot)))
    }
}

/// 撤销：清除 BootNext 并删除我们创建的 Boot#### 项。
pub fn disarm(slot: u16) -> Result<()> {
    enable_privilege("SeSystemEnvironmentPrivilege")?;
    let mut err: Option<String> = None;
    if let Err(e) = set_efi_var("BootNext", &[]) {
        err.get_or_insert(e);
    }
    if let Err(e) = set_efi_var(&boot_name(slot), &[]) {
        err.get_or_insert(e);
    }
    match err {
        Some(e) => Err(format!("撤销一次性启动项失败：{e}")),
        None => Ok(()),
    }
}

/// 倒计时重启（强制关闭应用）。
pub fn reboot_now(message: &str, seconds: u32) -> Result<()> {
    enable_privilege("SeShutdownPrivilege")?;
    // SHTDN_REASON_MAJOR_OPERATINGSYSTEM | MINOR_RECONFIG | FLAG_PLANNED
    let reason = 0x8002_0004u32;
    let ok = unsafe { InitiateSystemShutdownExW(std::ptr::null(), wide(message).as_ptr(), seconds, 1, 1, reason) };
    if ok == 0 { Err(last_error("无法发起重启")) } else { Ok(()) }
}

pub fn cancel_reboot() -> Result<()> {
    enable_privilege("SeShutdownPrivilege")?;
    let ok = unsafe { AbortSystemShutdownW(std::ptr::null()) };
    if ok == 0 { Err(last_error("取消重启失败（可能已经开始关机）")) } else { Ok(()) }
}

/// 关机提交监听器：在 Windows 真正进入关机提交阶段（`WM_ENDSESSION` 且 wParam=TRUE）
/// 时才在 U 盘写入 `commit.flag`。仅发起关机/倒计时开始时不会写；`shutdown /a`、
/// 外部取消、进程被杀或关机未发生都不会留下提交标记，WinPE 守卫要求
/// `armed.flag` 与 `commit.flag` 同时存在才会清盘。
///
/// 使用一个隐藏的顶层窗口接收系统关机广播；窗口在独立线程中运行消息循环。
/// 只允许同时存在一个监听器（单实例锁 + 倒计时状态保证）。
pub struct CommitWatcher {
    hwnd: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

static COMMIT_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static COMMIT_WRITTEN: AtomicBool = AtomicBool::new(false);

fn clear_commit_path() {
    if let Ok(mut g) = COMMIT_PATH.lock() {
        *g = None;
    }
}

unsafe extern "system" fn commit_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            // ENDSESSION_LOGOFF（0x80000000）只是注销，不是关机；只有真正关机/重启才写提交令牌。
            if wparam != 0 && (lparam as u32 & 0x8000_0000) == 0 {
                if let Ok(g) = COMMIT_PATH.lock()
                    && let Some(path) = g.as_ref()
                {
                    if std::fs::write(path, b"committed\r\n").is_ok() {
                        COMMIT_WRITTEN.store(true, Ordering::SeqCst);
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl CommitWatcher {
    /// 创建隐藏关机监听窗口并等待其消息队列就绪。
    pub fn new(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("无法创建提交令牌目录：{e}"))?;
        }
        if let Ok(mut g) = COMMIT_PATH.lock() {
            if g.is_some() {
                return Err("已有提交监听器在运行".into());
            }
            *g = Some(path.to_path_buf());
        }
        COMMIT_WRITTEN.store(false, Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<isize, String>>();
        let thread = match std::thread::Builder::new().name("rboot-shutdown-watch".into()).spawn(move || {
            let class = crate::winutil::wide("STATIC");
            let title = crate::winutil::wide("RBootShutdownWatcher");
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                let _ = tx.send(Err(format!("无法创建关机监听窗口：{}", std::io::Error::last_os_error())));
                return;
            }
            let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, commit_wnd_proc as *const () as isize) };
            if prev == 0 {
                let _ = tx.send(Err(format!("无法挂接关机监听窗口：{}", std::io::Error::last_os_error())));
                unsafe { DestroyWindow(hwnd) };
                return;
            }
            let _ = tx.send(Ok(hwnd as isize));
            let mut msg = MSG::default();
            loop {
                let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if r <= 0 {
                    break;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }) {
            Ok(t) => t,
            Err(e) => {
                clear_commit_path();
                return Err(format!("无法启动关机监听线程：{e}"));
            }
        };
        match rx.recv() {
            Ok(Ok(hwnd)) => Ok(CommitWatcher { hwnd, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                clear_commit_path();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                clear_commit_path();
                Err("关机监听线程意外退出".into())
            }
        }
    }

    pub fn committed() -> bool {
        COMMIT_WRITTEN.load(Ordering::SeqCst)
    }

    pub fn stop(&mut self) {
        if self.hwnd != 0 {
            unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
            self.hwnd = 0;
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        clear_commit_path();
    }
}

impl Drop for CommitWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 任务进行期间的关机保护：创建隐藏顶层窗口并注册 `ShutdownBlockReason`。
/// 任务结束（guard 被 drop）后才允许系统关机/注销，避免写盘或格式化被系统关机打断。
pub struct ShutdownGuard {
    hwnd: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

unsafe extern "system" fn block_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // 任务仍在写盘：拒绝结束会话；ShutdownBlockReasonCreate 会告知用户原因。
        WM_QUERYENDSESSION => 0,
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl ShutdownGuard {
    pub fn new(reason: &str) -> Result<Self> {
        let reason_wide = crate::winutil::wide(reason);
        let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<isize, String>>();
        let thread = match std::thread::Builder::new().name("rboot-shutdown-guard".into()).spawn(move || {
            let class = crate::winutil::wide("STATIC");
            let title = crate::winutil::wide("RBootShutdownGuard");
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let hwnd = unsafe {
                CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), hinstance, std::ptr::null())
            };
            if hwnd.is_null() {
                let _ = tx.send(Err(format!("无法创建关机保护窗口：{}", std::io::Error::last_os_error())));
                return;
            }
            let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, block_wnd_proc as *const () as isize) };
            if prev == 0 {
                let _ = tx.send(Err(format!("无法挂接关机保护窗口：{}", std::io::Error::last_os_error())));
                unsafe { DestroyWindow(hwnd) };
                return;
            }
            if unsafe { ShutdownBlockReasonCreate(hwnd, reason_wide.as_ptr()) } == 0 {
                let _ = tx.send(Err(format!("无法注册关机保护原因：{}", std::io::Error::last_os_error())));
                unsafe { DestroyWindow(hwnd) };
                return;
            }
            let _ = tx.send(Ok(hwnd as isize));
            let mut msg = MSG::default();
            loop {
                let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if r <= 0 {
                    break;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }) {
            Ok(t) => t,
            Err(e) => return Err(format!("无法启动关机保护线程：{e}")),
        };
        match rx.recv() {
            Ok(Ok(hwnd)) => Ok(ShutdownGuard { hwnd, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err("关机保护线程意外退出".into())
            }
        }
    }

    pub fn stop(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                ShutdownBlockReasonDestroy(self.hwnd as HWND);
                PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            }
            self.hwnd = 0;
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpt_target() -> UsbBootTarget {
        UsbBootTarget {
            part_number: 1,
            start_lba: 2048,
            size_lba: 60_000_000,
            sig: Signature::Gpt([1; 16]),
            file: "\\EFI\\BOOT\\BOOTX64.EFI".into(),
        }
    }

    #[test]
    fn device_path_layout() {
        let p = build_device_path(&gpt_target());
        // HD 节点 42 字节
        assert_eq!(&p[0..4], &[0x04, 0x01, 42, 0]);
        assert_eq!(u32::from_le_bytes(p[4..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(p[8..16].try_into().unwrap()), 2048);
        assert_eq!(u64::from_le_bytes(p[16..24].try_into().unwrap()), 60_000_000);
        assert_eq!(&p[24..40], &[1u8; 16]);
        assert_eq!(&p[40..42], &[0x02, 0x02]);
        // 文件节点紧随其后
        assert_eq!(&p[42..44], &[0x04, 0x04]);
        let flen = u16::from_le_bytes(p[44..46].try_into().unwrap()) as usize;
        assert_eq!(flen, 4 + 2 * ("\\EFI\\BOOT\\BOOTX64.EFI".len() + 1));
        // 以 End 节点结尾
        assert_eq!(&p[p.len() - 4..], &[0x7F, 0xFF, 0x04, 0x00]);
        assert_eq!(p.len(), 42 + flen + 4);
    }

    #[test]
    fn mbr_signature_is_padded() {
        let mut t = gpt_target();
        t.sig = Signature::Mbr(0xAABBCCDD);
        let p = build_device_path(&t);
        assert_eq!(&p[24..28], &0xAABBCCDDu32.to_le_bytes());
        assert_eq!(&p[28..40], &[0u8; 12]);
        assert_eq!(&p[40..42], &[0x01, 0x01]);
    }

    #[test]
    fn load_option_header() {
        let dp = build_device_path(&gpt_target());
        let o = build_load_option("RBoot", &dp);
        assert_eq!(&o[0..4], &1u32.to_le_bytes());
        assert_eq!(u16::from_le_bytes(o[4..6].try_into().unwrap()) as usize, dp.len());
        assert_eq!(o.len(), 6 + 2 * ("RBoot".len() + 1) + dp.len());
        assert_eq!(&o[o.len() - dp.len()..], &dp[..]);
    }

    /// 只读自测：读取 BootCurrent，并用真实 U 盘计算启动目标（不写 NVRAM）。
    #[test]
    #[ignore]
    fn live_readonly() {
        enable_privilege("SeSystemEnvironmentPrivilege").expect("privilege");
        println!("BootCurrent = {:?}", get_efi_var("BootCurrent"));
        println!("BootNext    = {:?}", get_efi_var("BootNext"));
        println!("Boot0B07    = {:?}", get_efi_var("Boot0B07").map(|v| v.len()));
        if let Ok(root) = std::env::var("RBOOT_TEST_DRIVE") {
            let t = target_for_drive(&root).expect("target");
            println!("{t:?}");
            println!("device path bytes: {:02X?}", build_device_path(&t));
        }
    }
}
