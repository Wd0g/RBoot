//! 轻量日志：任务日志与崩溃报告写入 `%LOCALAPPDATA%\RBoot\logs`，便于实机出问题后排查。

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::writer::JobState;

/// 日志目录中最多保留的 `.log` 数量（含本次新写入的日志）。
const KEEP: usize = 30;
const CRASH_PREFIX: &str = "crash-";

pub fn log_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("RBoot").join("logs")
}

/// 日志文件名中的时间戳（本地时间，精确到毫秒）：`YYYYMMDD-HHMMSS-mmm`。
fn timestamp() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

#[derive(Debug, Clone)]
struct LogFile {
    path: PathBuf,
    crash: bool,
    mtime: SystemTime,
    name: OsString,
}

/// 选出需要删除的日志（返回 `files` 的下标）。
///
/// `files` 是目录里已有的日志（不含本次刚写入的那一个；总配额仍会把它算进去），
/// 规则：
/// - 按修改时间从旧到新排序（时间相同再按文件名），只按时间决定去留，**不按文件名前缀排序**；
/// - 总数最多 `KEEP` 个；
/// - 超额时先删最旧的普通日志，删完仍超额才删最旧的崩溃日志——崩溃日志优先于普通日志保留。
fn plan_prune(files: &[LogFile]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|&a, &b| files[a].mtime.cmp(&files[b].mtime).then_with(|| files[a].name.cmp(&files[b].name)));

    let crash: Vec<usize> = order.iter().copied().filter(|&i| files[i].crash).collect();
    let other: Vec<usize> = order.iter().copied().filter(|&i| !files[i].crash).collect();

    let mut doomed: Vec<usize> = Vec::new();
    // 总配额（含本次新写入的 1 个文件）：先删最旧的普通日志
    let mut total = files.len() + 1;
    for &i in &other {
        if total <= KEEP {
            break;
        }
        doomed.push(i);
        total -= 1;
    }
    // 普通日志删完仍超额（例如目录里几乎全是崩溃日志）：再删最旧的崩溃日志
    if total > KEEP {
        for &i in &crash {
            if total <= KEEP {
                break;
            }
            doomed.push(i);
            total -= 1;
        }
    }
    doomed.sort_unstable();
    doomed.dedup();
    doomed
}

/// 裁剪日志目录：按修改时间保留最新；崩溃日志不会被前缀排序误删，且优先于普通日志保留。
/// `keep` 是本次刚写入的日志，无论其修改时间如何都不会在本轮被删除。
fn prune(dir: &Path, keep: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let files: Vec<LogFile> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .filter(|e| e.path().as_path() != keep)
        .map(|e| {
            let name = e.file_name();
            LogFile {
                crash: name.to_string_lossy().starts_with(CRASH_PREFIX),
                mtime: e.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH),
                path: e.path(),
                name,
            }
        })
        .collect();
    for i in plan_prune(&files) {
        let _ = fs::remove_file(&files[i].path);
    }
}

fn write_file(name: &str, body: &str) -> Option<PathBuf> {
    let dir = log_dir();
    fs::create_dir_all(&dir).ok()?;
    // 同一毫秒内重名时追加序号，避免 `File::create` 截断已有日志（尤其是崩溃日志）。
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "log"));
    let mut path = dir.join(name);
    let mut file = None;
    for n in 0..100u32 {
        path = if n == 0 { dir.join(name) } else { dir.join(format!("{stem}-{n}.{ext}")) };
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => {
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    let mut f = file?;
    if f.write_all(body.as_bytes()).and_then(|_| f.sync_all()).is_err() {
        let _ = fs::remove_file(&path);
        return None;
    }
    prune(&dir, &path);
    Some(path)
}

/// 保存一次任务的完整日志，返回日志文件路径。
pub fn save_job_log(kind: &str, state: &JobState) -> Option<PathBuf> {
    let mut s = format!("RBoot {} · 任务：{kind}\r\n", env!("CARGO_PKG_VERSION"));
    for l in &state.logs {
        s.push_str(l);
        s.push_str("\r\n");
    }
    match &state.finished {
        Some(Ok(f)) => {
            s.push_str(&format!("结果：成功 {}\r\n", f.drive));
            for w in &f.warnings {
                s.push_str(&format!("警告：{w}\r\n"));
            }
        }
        Some(Err(e)) => s.push_str(&format!("结果：失败 {e}\r\n")),
        None => s.push_str("结果：未完成\r\n"),
    }
    write_file(&format!("job-{}-{kind}.log", timestamp()), &s)
}

/// 安装崩溃钩子。
///
/// release 配置刻意保留 `panic = "unwind"`（见 `Cargo.toml` 的 `[profile.release]`）：
/// - 主线程 panic 时进程通常无法继续，写日志后弹窗提示用户重新启动；
/// - worker 线程（`rboot-worker`，见 `app.rs` 的 `start_job`）的 panic 会被 `catch_unwind`
///   捕获并转成“任务失败”的结果，程序继续运行——这里只写崩溃日志，不弹模态框，
///   避免阻塞 worker、也不显示与事实矛盾的“程序将退出”提示。
///
/// 因此**不要**把 release 改成 `panic = "abort"`，否则 `catch_unwind` 会失效，worker 异常将直接终止进程。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let body = format!("RBoot {} 崩溃（线程：{thread_name}）\r\n{info}\r\n\r\n{bt}\r\n", env!("CARGO_PKG_VERSION"));
        let path = write_file(&format!("crash-{}.log", timestamp()), &body);
        let where_is_log = path.map(|p| p.display().to_string()).unwrap_or_else(|| "（保存失败）".into());
        // 主线程 panic：程序通常随即退出，用系统消息框告知并给出日志位置。
        // 其它线程（worker / 启动清理等）不弹模态框：worker 的结果由 UI 显示为任务失败，日志可在状态栏“日志”中查看。
        if thread_name == "main" {
            let text = format!("RBoot 遇到内部错误，程序即将退出。\n\n{info}\n\n详细信息已保存到：\n{where_is_log}");
            message_box("RBoot 崩溃", &text);
        }
    }));
}

fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let t = crate::winutil::wide(title);
    let m = crate::winutil::wide(text);
    unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// 系统资源管理器的绝对路径（`%SystemRoot%\explorer.exe`）。
/// 不用 `Command::new("explorer.exe")`：Windows 会先搜索应用目录，可能执行同目录下的同名程序。
fn explorer_path() -> PathBuf {
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n > 0 && n < buf.len() {
        let root = String::from_utf16_lossy(&buf[..n]);
        return PathBuf::from(root).join("explorer.exe");
    }
    PathBuf::from(r"C:\Windows\explorer.exe")
}

/// 用资源管理器打开指定路径（目录或文件所在位置）。
pub fn open_path(path: &std::path::Path) {
    let _ = std::process::Command::new(explorer_path()).arg(path).spawn();
}

/// 用资源管理器打开日志目录。
pub fn open_dir() {
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);
    open_path(&dir);
}

/// 无控制台的窗口程序里报告致命错误。
pub fn fatal_message(text: &str) {
    message_box("RBoot", text);
}
/// 记录一条启动期说明（写入 notes 日志）。
pub fn note(msg: &str) {
    let _ = write_file(&format!("note-{}.log", timestamp()), &format!("{msg}\r\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn f(name: &str, secs: u64) -> LogFile {
        LogFile {
            path: PathBuf::from(name),
            crash: name.starts_with(CRASH_PREFIX),
            mtime: UNIX_EPOCH + Duration::from_secs(secs),
            name: OsString::from(name),
        }
    }

    /// 已有 30 个 job 日志时再写一个 crash 日志：删的是最旧的 job，不是新的 crash。
    #[test]
    fn new_crash_log_survives_prune() {
        let files: Vec<LogFile> = (0..30).map(|i| f(&format!("job-20260101-0000{i:02}-boot.log"), i)).collect();
        let doomed = plan_prune(&files);
        assert_eq!(doomed, vec![0], "only the oldest job log may be removed");
    }

    /// 崩溃日志不因文件名前缀靠前而被优先删除；先删更旧的普通日志。
    #[test]
    fn crash_logs_are_evicted_after_ordinary_logs() {
        let mut files: Vec<LogFile> = Vec::new();
        for i in 0..10 {
            files.push(f(&format!("crash-20260101-0000{i:02}.log"), i + 100)); // 崩溃日志较旧
        }
        for i in 0..20 {
            files.push(f(&format!("job-20260101-0100{i:02}-boot.log"), i)); // 普通日志较新
        }
        let doomed = plan_prune(&files);
        assert_eq!(doomed.len(), 1);
        assert!(!files[doomed[0]].crash, "an ordinary log must be evicted before any crash log");
    }

    /// 崩溃日志塞满配额时，再写普通日志：删最旧的崩溃日志，新写的普通日志不会被立即删掉。
    #[test]
    fn new_ordinary_log_survives_when_crash_logs_fill_quota() {
        let files: Vec<LogFile> = (0..30).map(|i| f(&format!("crash-20260101-0000{i:02}.log"), i)).collect();
        let doomed = plan_prune(&files);
        assert_eq!(doomed, vec![0], "only the oldest crash log may be removed; the new log is kept");
    }

    /// 目录里只有崩溃日志且严重超出总配额时，仍按时间删最旧的崩溃日志。
    #[test]
    fn crash_only_directory_still_respects_total_quota() {
        let files: Vec<LogFile> = (0..40).map(|i| f(&format!("crash-20260101-0000{i:02}.log"), i)).collect();
        let doomed = plan_prune(&files);
        // 40 个旧崩溃日志 + 新写入 1 个 = 41，需删最旧的 11 个
        assert_eq!(doomed, (0..11).collect::<Vec<_>>());
    }

    /// 修改时间相同则按文件名兜底，结果确定。
    #[test]
    fn equal_mtime_falls_back_to_file_name() {
        let files: Vec<LogFile> = (0..30).map(|i| f(&format!("job-{i:02}.log"), 5)).collect();
        let doomed = plan_prune(&files);
        assert_eq!(doomed, vec![0]);
        assert_eq!(files[doomed[0]].name, OsString::from("job-00.log"));
    }
}
