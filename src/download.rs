//! 微软官方服务器 ISO 在线获取：
//! 与微软“下载 Windows”网页相同的接口（softwaredownload connector），
//! 返回的是 `software.download.prss.microsoft.com` 上的官方直链。

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::winutil::Result;

const ORG_ID: &str = "y6jn8c31";
const PROFILE_ID: &str = "606624d44113";
const INSTANCE_ID: &str = "560dc9f3-1aa5-4a2f-b63c-9e18f8d0e175";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36 RBoot/0.1";
const REFERER: &str = "https://www.microsoft.com/software-download/windows11";
const LOCALE: &str = "en-US";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86,
    X64,
    Arm64,
}

impl Arch {
    pub fn from_download_type(t: i64) -> Option<Arch> {
        match t {
            0 => Some(Arch::X86),
            1 => Some(Arch::X64),
            2 => Some(Arch::Arm64),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Arch::X86 => "x86 (32 位)",
            Arch::X64 => "x64 (64 位)",
            Arch::Arm64 => "ARM64",
        }
    }
}

/// 一个可选的“系统版本 + 架构”条目。`edition_id` 是微软 ProductEditionId，
/// 微软调整发布时会变化，只需修改此表。
#[derive(Clone, Copy, Debug)]
pub struct Product {
    pub name: &'static str,
    pub edition_id: u32,
    pub arch: Arch,
}

pub const PRODUCTS: &[Product] = &[
    Product { name: "Windows 11 (最新版)", edition_id: 3813, arch: Arch::X64 },
    Product { name: "Windows 11 (最新版)", edition_id: 3816, arch: Arch::Arm64 },
    Product { name: "Windows 10 22H2", edition_id: 2618, arch: Arch::X64 },
    Product { name: "Windows 10 22H2", edition_id: 2618, arch: Arch::X86 },
];

#[derive(Clone, Debug, PartialEq)]
pub struct Lang {
    /// 微软内部英文名，例如 "Chinese Simplified"
    pub name: String,
    pub display: String,
    pub sku: String,
}

#[derive(Clone, Debug)]
pub struct LangList {
    pub session: String,
    pub langs: Vec<Lang>,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub arch: Arch,
    pub url: String,
}

fn agent() -> Result<ureq::Agent> {
    let tls = native_tls::TlsConnector::new().map_err(|e| format!("TLS 初始化失败：{e}"))?;
    let mut b = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .user_agent(UA)
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .redirects(5);
    for var in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY"] {
        if let Ok(p) = std::env::var(var) {
            if let Ok(proxy) = ureq::Proxy::new(&p) {
                b = b.proxy(proxy);
                break;
            }
        }
    }
    Ok(b.build())
}

fn new_guid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut b = [0u8; 16];
    for chunk in b.chunks_mut(8) {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0));
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("服务器返回 HTTP {code}"),
        ureq::Error::Transport(t) => format!("网络错误：{t}"),
    }
}

fn get_text(agent: &ureq::Agent, url: &str, referer: bool) -> Result<String> {
    let mut req = agent.get(url);
    if referer {
        req = req.set("Referer", REFERER);
    }
    let resp = req.call().map_err(http_err)?;
    resp.into_string().map_err(|e| format!("读取响应失败：{e}"))
}

/// 从 mdt.js 文本里提取 `w=XXXX` 与 `rticks="+123"`。
pub fn parse_mdt(js: &str) -> Option<(String, String)> {
    let w = {
        let mut found = None;
        for (i, _) in js.match_indices("w=") {
            if i == 0 || !matches!(js.as_bytes()[i - 1], b'?' | b'&') {
                continue;
            }
            let tail = &js[i + 2..];
            let hex: String = tail.chars().take_while(|c| c.is_ascii_digit() || ('A'..='F').contains(c)).collect();
            if !hex.is_empty() {
                found = Some(hex);
                break;
            }
        }
        found?
    };
    let r = {
        let i = js.find("rticks=\"")? + "rticks=\"".len();
        let tail = js[i..].trim_start_matches('+');
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        digits
    };
    Some((w, r))
}

fn whitelist_session(agent: &ureq::Agent, session: &str) -> Result<()> {
    // 微软的反滥用机制要求会话 ID 先经过 vlscppe / ov-df 登记。
    get_text(agent, &format!("https://vlscppe.microsoft.com/tags?org_id={ORG_ID}&session_id={session}"), false)?;
    let js = get_text(
        agent,
        &format!("https://ov-df.microsoft.com/mdt.js?instanceId={INSTANCE_ID}&PageId=si&session_id={session}"),
        false,
    )?;
    let (w, rticks) = parse_mdt(&js).ok_or("无法解析微软会话校验数据")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    get_text(
        agent,
        &format!(
            "https://ov-df.microsoft.com/?session_id={session}&CustomerId={INSTANCE_ID}&PageId=si&w={w}&mdt={now}&rticks={rticks}"
        ),
        false,
    )?;
    Ok(())
}

fn check_api_errors(v: &Value) -> Result<()> {
    if let Some(errs) = v.get("Errors").and_then(|e| e.as_array()) {
        if let Some(first) = errs.first() {
            if first.get("Type").and_then(|t| t.as_i64()) == Some(9) {
                return Err(
                    "微软拒绝了本次请求（代码 715-123130）：当前网络环境（如代理/VPN/IP 被限制）被判定为滥用。请更换网络后重试，或改用本地 ISO。"
                        .into(),
                );
            }
            let msg = first.get("Value").and_then(|v| v.as_str()).unwrap_or("未知错误");
            if msg.contains("Sentinel") {
                return Err("微软的反滥用机制拒绝了本次请求（请求过于频繁或当前网络被限制）。请等待几分钟后重试，或更换网络；也可改用本地 ISO。".into());
            }
            return Err(format!("微软服务器返回错误：{msg}"));
        }
    }
    Ok(())
}

pub fn fetch_languages(edition_id: u32) -> Result<LangList> {
    let agent = agent()?;
    let session = new_guid();
    whitelist_session(&agent, &session)?;
    let url = format!(
        "https://www.microsoft.com/software-download-connector/api/getskuinformationbyproductedition?profile={PROFILE_ID}&productEditionId={edition_id}&SKU=undefined&friendlyFileName=undefined&Locale={LOCALE}&sessionID={session}"
    );
    let mut last_err = String::from("未获取到语言列表");
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        let text = match get_text(&agent, &url, true) {
            Ok(t) => t,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析语言列表失败：{e}"))?;
        if let Err(e) = check_api_errors(&v) {
            last_err = e;
            continue;
        }
        let mut langs = Vec::new();
        for sku in v.get("Skus").and_then(|s| s.as_array()).into_iter().flatten() {
            let id = sku.get("Id").and_then(|x| x.as_str()).unwrap_or_default();
            let lang = sku.get("Language").and_then(|x| x.as_str()).unwrap_or_default();
            let disp = sku.get("LocalizedLanguage").and_then(|x| x.as_str()).unwrap_or(lang);
            if !id.is_empty() && !lang.is_empty() {
                langs.push(Lang { name: lang.to_string(), display: disp.to_string(), sku: id.to_string() });
            }
        }
        if langs.is_empty() {
            last_err = "微软未返回任何语言".into();
            continue;
        }
        return Ok(LangList { session, langs });
    }
    Err(last_err)
}

pub fn fetch_links(session: &str, sku: &str) -> Result<Vec<Link>> {
    let agent = agent()?;
    let url = format!(
        "https://www.microsoft.com/software-download-connector/api/GetProductDownloadLinksBySku?profile={PROFILE_ID}&productEditionId=undefined&SKU={sku}&friendlyFileName=undefined&Locale={LOCALE}&sessionID={session}"
    );
    let text = get_text(&agent, &url, true)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析下载链接失败：{e}"))?;
    check_api_errors(&v)?;
    let mut links = Vec::new();
    for o in v.get("ProductDownloadOptions").and_then(|s| s.as_array()).into_iter().flatten() {
        let uri = o.get("Uri").and_then(|x| x.as_str());
        let arch = o.get("DownloadType").and_then(|x| x.as_i64()).and_then(Arch::from_download_type);
        if let (Some(uri), Some(arch)) = (uri, arch) {
            links.push(Link { arch, url: uri.to_string() });
        }
    }
    if links.is_empty() {
        return Err("微软未返回任何下载链接".into());
    }
    Ok(links)
}

/// 优先选择中文（简体），其次英语（美国），否则第一项。
pub fn default_language_index(langs: &[Lang]) -> usize {
    let l = |s: &str| s.to_ascii_lowercase();
    langs
        .iter()
        .position(|x| l(&x.name).contains("chinese") && l(&x.name).contains("simplified"))
        .or_else(|| langs.iter().position(|x| x.name.eq_ignore_ascii_case("English")))
        .or_else(|| langs.iter().position(|x| l(&x.name).starts_with("english")))
        .unwrap_or(0)
}

/// 从 URL 提取安全的本地文件名：只保留 `[A-Za-z0-9._-]`，必须以 `.iso` 结尾，不得以点开头，限制长度。
/// （防止 URL 中夹带 `..` / `\` / `:` / 保留设备名造成路径穿越或备用数据流。）
pub fn file_name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let raw = path.rsplit('/').next().unwrap_or("");
    let ok = !raw.is_empty()
        && raw.len() <= 120
        && !raw.starts_with('.')
        && raw.to_ascii_lowercase().ends_with(".iso")
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let stem = raw.trim_end_matches(".iso").trim_end_matches(".ISO").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "LPT1", "LPT2", "LPT3"];
    if ok && !reserved.contains(&stem.as_str()) { raw.to_string() } else { "Windows.iso".to_string() }
}

/// 下载地址必须是微软官方 https 域名。
fn check_download_url(url: &str) -> Result<()> {
    let rest = url.strip_prefix("https://").ok_or("下载地址不是 https，已拒绝")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").split(':').next().unwrap_or("").to_ascii_lowercase();
    if host == "microsoft.com" || host.ends_with(".microsoft.com") || host.ends_with(".azureedge.net") {
        Ok(())
    } else {
        Err(format!("下载地址的域名 {host} 不是微软官方域名，已拒绝"))
    }
}

fn free_space(dir: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = crate::winutil::wide(&dir.to_string_lossy());
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok == 0 { None } else { Some(avail) }
}

/// 解析 `Content-Range: bytes START-END/TOTAL` 或 `bytes */TOTAL`，返回 (起点, 总长)。
fn parse_content_range(v: &str) -> Option<(Option<u64>, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let total = total.trim().parse::<u64>().ok();
    let start = if range.trim() == "*" { None } else { range.split('-').next()?.trim().parse::<u64>().ok() };
    Some((start, total))
}
pub struct Downloaded {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_existing(path: &Path, cancel: &AtomicBool, progress: &mut impl FnMut(u64, u64)) -> Result<Sha256> {
    let mut hasher = Sha256::new();
    let mut r = File::open(path).map_err(|e| e.to_string())?;
    let total = r.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消（已下载部分保留，可稍后继续）".into());
        }
        let n = r.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total);
    }
    Ok(hasher)
}

/// 下载并校验：支持断点续传（.part 文件）、取消、完成后核对长度并计算 SHA-256。
pub fn download(
    url: &str,
    dest_dir: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<Downloaded> {
    check_download_url(url)?;
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("无法创建下载目录：{e}"))?;
    let name = file_name_from_url(url);
    let final_path = dest_dir.join(&name);
    let part_path = dest_dir.join(format!("{name}.part"));
    let agent = agent()?;

    let mut existing = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    let mut req = agent.get(url).set("Referer", REFERER);
    if existing > 0 {
        req = req.set("Range", &format!("bytes={existing}-"));
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(416, r)) => {
            // 416：.part 已不小于文件大小。若恰好等于总长，说明下载其实已完成，只差改名；否则丢弃重来
            let complete = r
                .header("Content-Range")
                .and_then(parse_content_range)
                .is_some_and(|(_, total)| total == Some(existing) && existing > 0);
            if complete {
                let hasher = hash_existing(&part_path, cancel, &mut progress)?;
                let _ = std::fs::remove_file(&final_path);
                std::fs::rename(&part_path, &final_path).map_err(|e| format!("无法保存下载文件：{e}"))?;
                return Ok(Downloaded { path: final_path, sha256: hex(&hasher.finalize()), bytes: existing });
            }
            let _ = std::fs::remove_file(&part_path);
            existing = 0;
            agent.get(url).set("Referer", REFERER).call().map_err(http_err)?
        }
        Err(ureq::Error::Status(code @ (403 | 410), _)) => {
            return Err(format!("下载链接已过期或被拒绝（HTTP {code}）。直链有时效，请返回重新开始以获取新链接。"));
        }
        Err(e) => return Err(http_err(e)),
    };
    let status = resp.status();
    let content_len: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);

    // 206 必须从我们请求的位置开始，否则文件会错位损坏
    let resuming = status == 206 && existing > 0 && {
        match resp.header("Content-Range").and_then(parse_content_range) {
            Some((Some(start), _)) => start == existing,
            _ => false,
        }
    };
    // 磁盘空间：还需写入的字节数 + 余量
    let need = if resuming { content_len } else { content_len.max(1) };
    if let Some(avail) = free_space(dest_dir)
        && content_len > 0
        && avail < need + 256 * 1024 * 1024
    {
        return Err(format!("下载目录所在磁盘空间不足：还需约 {} MB，仅剩 {} MB。", (need + 256 * 1024 * 1024) >> 20, avail >> 20));
    }

    let (mut file, mut hasher, mut done, total) = if resuming {
        let f = OpenOptions::new().append(true).open(&part_path).map_err(|e| format!("无法续写下载文件：{e}"))?;
        // 重新计算已有部分的哈希（带进度与取消）
        let hasher = hash_existing(&part_path, cancel, &mut progress)?;
        (f, hasher, existing, existing + content_len)
    } else {
        let f = File::create(&part_path).map_err(|e| format!("无法创建下载文件：{e}"))?;
        (f, Sha256::new(), 0u64, content_len)
    };

    let mut reader = resp.into_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut last_report = std::time::Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消（已下载部分保留，可稍后继续）".into());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("下载中断：{e}（可重试以继续下载）"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("写入下载文件失败：{e}"))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_report.elapsed() > Duration::from_millis(150) {
            progress(done, total);
            last_report = std::time::Instant::now();
        }
    }
    file.flush().ok();
    file.sync_all().ok();
    drop(file);
    progress(done, total);
    if total > 0 && done != total {
        return Err(format!("下载不完整：已收到 {done} / {total} 字节（可重试以继续下载）"));
    }
    let _ = std::fs::remove_file(&final_path);
    std::fs::rename(&part_path, &final_path).map_err(|e| format!("无法保存下载文件：{e}"))?;
    Ok(Downloaded { path: final_path, sha256: hex(&hasher.finalize()), bytes: done })
}
/// 计算文件 SHA-256（用于本地 ISO 校验）。
pub fn sha256_file(path: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<String> {
    let mut f = File::open(path).map_err(|e| format!("无法读取文件：{e}"))?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消".into());
        }
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total);
    }
    Ok(hex(&hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdt_parsing() {
        let js = r#"var u="https://ov-df.microsoft.com/?session_id=x&w=1A2B3C4D&other=1"; var rticks="+637000123456";"#;
        assert_eq!(parse_mdt(js), Some(("1A2B3C4D".into(), "637000123456".into())));
        assert_eq!(parse_mdt("nothing"), None);
    }

    #[test]
    fn file_names() {
        assert_eq!(
            file_name_from_url("https://x.microsoft.com/a/Win11_Chinese_x64.iso?t=1&P1=2"),
            "Win11_Chinese_x64.iso"
        );
        assert_eq!(file_name_from_url("https://x/y"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/a\\..\\..\\evil.iso"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/C:evil.iso"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/CON.iso"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/.hidden.iso"), "Windows.iso");
        assert!(check_download_url("https://software.download.prss.microsoft.com/a/b.iso").is_ok());
        assert!(check_download_url("http://software.download.prss.microsoft.com/a.iso").is_err());
        assert!(check_download_url("https://evil.example.com/a.iso").is_err());
        assert!(check_download_url("https://microsoft.com.evil.com/a.iso").is_err());
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((Some(100), Some(200))));
        assert_eq!(parse_content_range("bytes */200"), Some((None, Some(200))));
    }

    #[test]
    fn language_default() {
        let mk = |n: &str| Lang { name: n.into(), display: n.into(), sku: "1".into() };
        let l = vec![mk("Arabic"), mk("English"), mk("Chinese Simplified")];
        assert_eq!(default_language_index(&l), 2);
    }

    /// 联网自测：cargo test -- --ignored live
    #[test]
    #[ignore]
    fn live_languages_and_links() {
        for p in PRODUCTS {
            let l = fetch_languages(p.edition_id).expect("languages");
            println!("{} {:?}: {} languages", p.name, p.arch, l.langs.len());
            let i = default_language_index(&l.langs);
            let links = fetch_links(&l.session, &l.langs[i].sku).expect("links");
            for k in &links {
                println!("  {:?} -> {}", k.arch, k.url.split('?').next().unwrap());
            }
        }
    }
}
