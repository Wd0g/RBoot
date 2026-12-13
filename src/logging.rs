//! 轻量日志：任务日志与崩溃报告写入 `%LOCALAPPDATA%\RBoot\logs`，便于实机出问题后排查。

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::writer::JobState;

const KEEP: usize = 30;

pub fn log_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("RBoot").join("logs")
}

fn timestamp() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}

fn prune(dir: &PathBuf) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "log")).collect();
    if files.len() <= KEEP {
        return;
    }
    files.sort_by_key(|e| e.file_name());
    for e in &files[..files.len() - KEEP] {
        let _ = fs::remove_file(e.path());
    }
}

fn write_file(name: &str, body: &str) -> Option<PathBuf> {
    let dir = log_dir();
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(name);
    let mut f = fs::File::create(&path).ok()?;
    f.write_all(body.as_bytes()).ok()?;
    let _ = f.sync_all();
    prune(&dir);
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

/// 安装崩溃钩子：release 使用 panic=abort，没有钩子时程序会无声消失。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let body = format!("RBoot {} 崩溃\r\n{info}\r\n\r\n{bt}\r\n", env!("CARGO_PKG_VERSION"));
        let path = write_file(&format!("crash-{}.log", timestamp()), &body);
        // 窗口程序没有控制台：用系统消息框告知，并给出日志位置
        let text = format!("RBoot 遇到内部错误并将退出。\n\n{}\n\n详细信息已保存到：\n{}", info, path.map(|p| p.display().to_string()).unwrap_or_else(|| "（保存失败）".into()));
        message_box("RBoot 崩溃", &text);
    }));
}

fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let t = crate::winutil::wide(title);
    let m = crate::winutil::wide(text);
    unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// 用资源管理器打开日志目录。
pub fn open_dir() {
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
}

/// 无控制台的窗口程序里报告致命错误。
pub fn fatal_message(text: &str) {
    message_box("RBoot", text);
}
/// 记录一条启动期说明（写入 notes 日志）。
pub fn note(msg: &str) {
    let _ = write_file(&format!("note-{}.log", timestamp()), &format!("{msg}\r\n"));
}