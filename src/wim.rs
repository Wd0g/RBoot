//! 使用 Windows 自带的 wimgapi.dll（System32）把超过 4GB 的 install.wim 拆分为多个 .swm，
//! 以便放进 FAT32。运行时动态加载，因此不产生任何链接期依赖。

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{FreeLibrary, GENERIC_READ, HANDLE};
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

use crate::winutil::{Result, last_error, wide};

type WimCreateFile = unsafe extern "system" fn(*const u16, u32, u32, u32, u32, *mut u32) -> HANDLE;
type WimSetTemporaryPath = unsafe extern "system" fn(HANDLE, *const u16) -> i32;
type WimSplitFile = unsafe extern "system" fn(HANDLE, *const u16, *mut i64, u32) -> i32;
type WimCloseHandle = unsafe extern "system" fn(HANDLE) -> i32;

/// FAT32 单文件上限为 4GiB-1；留出余量（WIM 资源不可再分，分卷可能略超目标值）。
pub const DEFAULT_PART_BYTES: i64 = 3800 * 1024 * 1024;
pub const FAT32_FILE_LIMIT: u64 = 0xFFFF_FFFF;

/// WIMGAPI 未文档化标志：打开 ESD（solid/LZMS 压缩）或 solid WIM 时必须传入，
/// 否则 `WIMCreateFile` 会返回 `ERROR_BAD_FORMAT`。Rufus（`WIM_UNDOCUMENTED_BULLSHIT`）、
/// Microsoft Q&A 与 StackOverflow 的实测均使用该值；常规 WIM 传此标志同样可用。
const WIM_FLAG_OPEN_ESD: u32 = 0x2000_0000;

/// 单文件上限；仅开发自测时可用 RBOOT_TEST_FILE_LIMIT（字节）调低，以便用小文件演练拆分流程。
pub fn file_limit() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(v) = std::env::var("RBOOT_TEST_FILE_LIMIT").ok().and_then(|v| v.parse().ok()) {
        return v;
    }
    FAT32_FILE_LIMIT
}

/// 拆分分卷大小，同上可被 RBOOT_TEST_PART_BYTES 覆盖。
pub fn part_bytes() -> i64 {
    #[cfg(debug_assertions)]
    if let Some(v) = std::env::var("RBOOT_TEST_PART_BYTES").ok().and_then(|v| v.parse().ok()) {
        return v;
    }
    DEFAULT_PART_BYTES
}

/// 将 `src` 拆分为 `dest_dir\install.swm`, `install2.swm`, ...
pub fn split(src: &Path, dest_swm: &Path, part_bytes: i64) -> Result<()> {
    unsafe {
        let lib = crate::winutil::load_system_library("wimgapi.dll");
        if lib.is_null() {
            return Err("系统缺少 wimgapi.dll，无法拆分 install.wim".into());
        }
        let res = (|| {
            let get = |name: &[u8]| -> Result<*const c_void> {
                let p = GetProcAddress(lib, name.as_ptr());
                p.map(|f| f as *const c_void).ok_or_else(|| "wimgapi.dll 缺少所需函数".to_string())
            };
            let create: WimCreateFile = std::mem::transmute(get(b"WIMCreateFile\0")?);
            let set_tmp: WimSetTemporaryPath = std::mem::transmute(get(b"WIMSetTemporaryPath\0")?);
            let split_file: WimSplitFile = std::mem::transmute(get(b"WIMSplitFile\0")?);
            let close: WimCloseHandle = std::mem::transmute(get(b"WIMCloseHandle\0")?);

            let mut disposition = 0u32;
            // WIM_GENERIC_READ, WIM_OPEN_EXISTING(3), 打开 ESD/solid 所需标志, WIM_COMPRESS_NONE(0)
            let h = create(wide(&src.to_string_lossy()).as_ptr(), GENERIC_READ, 3, WIM_FLAG_OPEN_ESD, 0, &mut disposition);
            if h.is_null() {
                return Err(last_error("无法打开 install.wim"));
            }
            let tmp = std::env::temp_dir();
            let _ = std::fs::create_dir_all(&tmp);
            let tmp_w = wide(&tmp.to_string_lossy());
            if set_tmp(h, tmp_w.as_ptr()) == 0 {
                let e = last_error(&format!("设置 WIM 临时目录（{}）失败", tmp.display()));
                close(h);
                return Err(e);
            }
            let mut size = part_bytes;
            let ok = split_file(h, wide(&dest_swm.to_string_lossy()).as_ptr(), &mut size, 0);
            let err = if ok == 0 { Some(last_error("拆分 install.wim 失败")) } else { None };
            close(h);
            match err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        })();
        FreeLibrary(lib);
        res
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageInfo {
    pub index: u32,
    pub name: String,
    pub edition_id: String,
    /// 镜像默认语言，如 zh-CN
    pub language: String,
}

fn tag_text(block: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    match (block.find(&open), block.find(&close)) {
        (Some(a), Some(b)) if b > a => block[a + open.len()..b].trim().to_string(),
        _ => String::new(),
    }
}

/// 解析 WIM 的 XML 元数据，提取各映像的序号 / 名称 / EDITIONID。
pub fn parse_image_xml(xml: &str) -> Vec<ImageInfo> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<IMAGE INDEX=\"") {
        let after = &rest[i + "<IMAGE INDEX=\"".len()..];
        let end_idx = after.find('"').unwrap_or(0);
        let index: u32 = after[..end_idx].parse().unwrap_or(0);
        let block_end = after.find("</IMAGE>").unwrap_or(after.len());
        let block = &after[..block_end];
        if index > 0 {
            out.push(ImageInfo { index, name: tag_text(block, "NAME"), edition_id: tag_text(block, "EDITIONID"), language: tag_text(block, "DEFAULT") });
        }
        rest = &after[block_end..];
    }
    out
}

/// 通过 wimgapi 读取 WIM / ESD 内的映像列表（只读，不挂载）。
pub fn list_images(path: &Path) -> Result<Vec<ImageInfo>> {
    type GetInfo = unsafe extern "system" fn(HANDLE, *mut *mut c_void, *mut u32) -> i32;
    unsafe {
        let lib = crate::winutil::load_system_library("wimgapi.dll");
        if lib.is_null() {
            return Err("系统缺少 wimgapi.dll，无法读取映像信息".into());
        }
        let res = (|| {
            let get = |name: &[u8]| -> Result<*const c_void> {
                GetProcAddress(lib, name.as_ptr()).map(|f| f as *const c_void).ok_or_else(|| "wimgapi.dll 缺少所需函数".to_string())
            };
            let create: WimCreateFile = std::mem::transmute(get(b"WIMCreateFile\0")?);
            let get_info: GetInfo = std::mem::transmute(get(b"WIMGetImageInformation\0")?);
            let close: WimCloseHandle = std::mem::transmute(get(b"WIMCloseHandle\0")?);
            let mut disp = 0u32;
            // 传入未文档化标志以支持 ESD / solid WIM（否则会 ERROR_BAD_FORMAT，版本列表/预检失效）。
            let h = create(wide(&path.to_string_lossy()).as_ptr(), GENERIC_READ, 3, WIM_FLAG_OPEN_ESD, 0, &mut disp);
            if h.is_null() {
                return Err(last_error("无法打开安装映像"));
            }
            let mut buf: *mut c_void = std::ptr::null_mut();
            let mut size = 0u32;
            let ok = get_info(h, &mut buf, &mut size);
            let result = if ok == 0 || buf.is_null() {
                Err(last_error("读取映像信息失败"))
            } else {
                let units = std::slice::from_raw_parts(buf as *const u16, (size / 2) as usize);
                let text = String::from_utf16_lossy(units);
                windows_sys::Win32::Foundation::LocalFree(buf);
                let images = parse_image_xml(text.trim_start_matches('\u{feff}'));
                if images.is_empty() {
                    // 空列表按失败处理：让调用方回退到通用密钥，而不是误报“镜像中不包含所选版本（可用版本：）”。
                    Err("未能从安装映像的元数据中解析出版本列表".into())
                } else {
                    Ok(images)
                }
            };
            close(h);
            result
        })();
        FreeLibrary(lib);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_image_metadata() {
        let xml = r#"<WIM><IMAGE INDEX="1"><NAME>Windows 11 Home</NAME><WINDOWS><EDITIONID>Core</EDITIONID><LANGUAGES><LANGUAGE>en-US</LANGUAGE><DEFAULT>en-US</DEFAULT></LANGUAGES></WINDOWS></IMAGE><IMAGE INDEX="6"><NAME>Windows 11 Pro</NAME><WINDOWS><EDITIONID>Professional</EDITIONID></WINDOWS></IMAGE></WIM>"#;
        let v = parse_image_xml(xml);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1], ImageInfo { index: 6, name: "Windows 11 Pro".into(), edition_id: "Professional".into(), language: String::new() });
    }
}
