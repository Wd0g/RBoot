//! Windows 底层辅助：句柄 RAII、宽字符串、DeviceIoControl 封装、对齐缓冲区。

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, SetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SetFilePointerEx, WriteFile, FILE_BEGIN,
    FlushFileBuffers,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Threading::CreateMutexW;

pub type Result<T> = std::result::Result<T, String>;

/// 以 UTF-16 + NUL 结尾的宽字符串。
pub fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn last_error(ctx: &str) -> String {
    let e = std::io::Error::last_os_error();
    format!("{ctx}：{e}")
}

/// 自动关闭的 Win32 句柄。
pub struct Handle(pub HANDLE);

impl Handle {
    pub fn is_valid(&self) -> bool {
        self.0 != INVALID_HANDLE_VALUE && !self.0.is_null()
    }

    /// 打开设备/卷/文件（共享读写）。`access` 为 0 时仅用于查询。
    pub fn open(path: &str, access: u32, flags: u32) -> Result<Handle> {
        let w = wide(path);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(last_error(&format!("无法打开 {path}")));
        }
        Ok(Handle(h))
    }

    pub fn open_rw(path: &str) -> Result<Handle> {
        Self::open(path, GENERIC_READ | GENERIC_WRITE, 0)
    }

    pub fn open_query(path: &str) -> Result<Handle> {
        Self::open(path, 0, 0)
    }

    /// 无输入的 DeviceIoControl，返回输出字节数。
    pub fn ioctl_out<T>(&self, code: u32, out: &mut T) -> Result<u32> {
        self.ioctl_raw(code, ptr::null(), 0, out as *mut T as *mut c_void, size_of::<T>() as u32)
    }

    pub fn ioctl_none(&self, code: u32) -> Result<()> {
        self.ioctl_raw(code, ptr::null(), 0, ptr::null_mut(), 0).map(|_| ())
    }

    pub fn ioctl_raw(
        &self,
        code: u32,
        inp: *const c_void,
        in_len: u32,
        out: *mut c_void,
        out_len: u32,
    ) -> Result<u32> {
        let mut returned = 0u32;
        let ok = unsafe { DeviceIoControl(self.0, code, inp, in_len, out, out_len, &mut returned, ptr::null_mut()) };
        if ok == 0 {
            Err(last_error(&format!("DeviceIoControl 0x{code:08X} 失败")))
        } else {
            Ok(returned)
        }
    }

    pub fn seek(&self, pos: u64) -> Result<()> {
        let ok = unsafe { SetFilePointerEx(self.0, pos as i64, ptr::null_mut(), FILE_BEGIN) };
        if ok == 0 { Err(last_error("定位失败")) } else { Ok(()) }
    }

    pub fn write_all(&self, buf: &[u8]) -> Result<()> {
        let mut off = 0usize;
        while off < buf.len() {
            let chunk = (buf.len() - off).min(1 << 24) as u32;
            let mut written = 0u32;
            let ok = unsafe { WriteFile(self.0, buf[off..].as_ptr(), chunk, &mut written, ptr::null_mut()) };
            if ok == 0 || written == 0 {
                return Err(last_error("写入磁盘失败"));
            }
            off += written as usize;
        }
        Ok(())
    }

    pub fn flush(&self) {
        unsafe { FlushFileBuffers(self.0) };
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.is_valid() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// 按 4096 字节对齐的零初始化缓冲区（裸磁盘 I/O 要求扇区对齐）。
pub struct AlignedBuf {
    ptr: *mut u8,
    len: usize,
    layout: Layout,
}

impl AlignedBuf {
    pub fn new(len: usize) -> AlignedBuf {
        let layout = Layout::from_size_align(len.max(4096), 4096).expect("layout");
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "内存不足");
        AlignedBuf { ptr, len, layout }
    }
    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr, self.layout) };
    }
}

unsafe impl Send for AlignedBuf {}

/// 是否已提升为管理员。
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut _ as *mut c_void,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// 以管理员身份重新启动自身（UAC 提示）。返回 true 表示已成功拉起新进程，当前进程应退出。
pub fn relaunch_as_admin() -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| quote_arg(&a.to_string_lossy())).collect();
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            wide("runas").as_ptr(),
            wide(&exe.to_string_lossy()).as_ptr(),
            wide(&args.join(" ")).as_ptr(),
            ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    rc as usize > 32
}

/// 按 Windows CommandLineToArgvW 规则给一个参数加引号，避免参数内的引号/反斜杠破坏命令边界。
fn quote_arg(a: &str) -> String {
    if a.is_empty() {
        return "\"\"".into();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in a.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// 进程单实例锁。使用当前会话命名空间（`Local\\`），不同会话可各运行一份。
///
/// 第二个实例拿到 `ERROR_ALREADY_EXISTS` 时立即返回 Err；调用方应保留返回的 Handle
/// 直到进程退出，否则锁会被提前释放。这样两个 RBoot 实例不会互相清理 BootNext、
/// 覆盖启动项或争用同一个写入令牌。
pub fn acquire_single_instance() -> Result<Handle> {
    // 调试版允许用一个独立的测试互斥量做 UI 冒烟，避免与用户正在运行的正式实例冲突；
    // 发布版始终使用正式名称。
    #[cfg(debug_assertions)]
    let name_str = if std::env::var_os("RBOOT_TEST_INSTANCE").is_some() {
        "Local\\RBoot.SingleInstance.Test".to_string()
    } else {
        "Local\\RBoot.SingleInstance.7c1f2e4a".to_string()
    };
    #[cfg(not(debug_assertions))]
    let name_str = "Local\\RBoot.SingleInstance.7c1f2e4a".to_string();
    let name = wide(&name_str);
    unsafe { SetLastError(0) };
    let h = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
    if h.is_null() {
        return Err(last_error("无法创建 RBoot 单实例锁"));
    }
    let already = std::io::Error::last_os_error().raw_os_error() == Some(183);
    if already {
        unsafe { CloseHandle(h) };
        return Err("RBoot 已在运行，请先关闭已有窗口。".into());
    }
    Ok(Handle(h))
}
/// 只从 System32 加载系统 DLL（防止管理员权限下被同目录的同名 DLL 劫持）。
pub fn load_system_library(name: &str) -> windows_sys::Win32::Foundation::HMODULE {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    unsafe { LoadLibraryExW(wide(name).as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

/// 让缺盘的光驱 / 断开的网络盘不再弹出“请插入磁盘”并阻塞。
pub fn disable_critical_error_dialogs() {
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetErrorMode};
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
}
