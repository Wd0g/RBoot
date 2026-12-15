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

/// 下载直链允许的主机（微软官方下载 CDN）。不含共享的 `*.azureedge.net`。
const DOWNLOAD_HOST: &str = "download.prss.microsoft.com";
const DOWNLOAD_HOST_SUFFIX: &str = ".download.prss.microsoft.com";
/// 手动跟随重定向的最大跳数（每一跳都会重新校验目标 URL）。
const MAX_REDIRECTS: usize = 5;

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

/// 把错误文本中的 URL 查询串/片段去掉，避免 24h 签名直链或 sessionID 进入日志与界面。
fn scrub_urls(s: &str) -> String {
    fn find_url_start(s: &str) -> Option<usize> {
        let b = s.as_bytes();
        for i in 0..b.len() {
            if b[i] != b'h' && b[i] != b'H' {
                continue;
            }
            let rest = &b[i..];
            if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://") {
                return Some(i);
            }
            if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://") {
                return Some(i);
            }
        }
        None
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = find_url_start(rest) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | '<')).unwrap_or(tail.len());
        let url = &tail[..end];
        let cut = url.find(['?', '#']).unwrap_or(url.len());
        out.push_str(&url[..cut]);
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// 隐藏代理地址中的用户名/密码，避免凭据进入日志或错误界面。
fn mask_proxy(raw: &str) -> String {
    let raw = raw.trim();
    match raw.rsplit_once('@') {
        Some((_, host)) => match raw.split_once("://") {
            Some((scheme, _)) => format!("{scheme}://***@{host}"),
            None => format!("***@{host}"),
        },
        None => raw.to_string(),
    }
}

/// 解析单个代理配置值。只接受 `http://` 代理（以及不带协议前缀的 `host:port`）。
/// 明确拒绝 SOCKS / https:// 代理：ureq 未启用 `socks-proxy` feature，若接受 SOCKS 地址会导致
/// 之后所有请求都在连接层失败且难以理解，因此这里提前给出可操作的错误。
fn proxy_value(raw: &str) -> Result<ureq::Proxy> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("代理地址为空".into());
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), Some(r)),
        None => (String::new(), None),
    };
    match scheme.as_str() {
        "http" => {}
        "https" => {
            return Err(format!(
                "当前版本仅支持 http:// 代理地址；检测到 https:// 代理（{}）。请把代理地址改为 http:// 形式，或移除对应的代理环境变量后重试。",
                mask_proxy(raw)
            ));
        }
        s if s.starts_with("socks") => {
            return Err(format!(
                "当前版本不支持 SOCKS 代理；检测到代理地址 {}。请改用 http:// 代理（例如 Clash 的 HTTP 端口），或移除对应的代理环境变量后重试。",
                mask_proxy(raw)
            ));
        }
        "" => {}
        other => {
            return Err(format!(
                "不支持的代理协议 {other}://（{}）；当前版本仅支持 http:// 代理。",
                mask_proxy(raw)
            ));
        }
    }
    let normalized = match rest {
        Some(r) => format!("http://{r}"),
        None => raw.to_string(),
    };
    ureq::Proxy::new(&normalized).map_err(|e| format!("代理地址无效（{}）：{e}", mask_proxy(raw)))
}

/// 从环境变量读取代理：HTTPS_PROXY / https_proxy / ALL_PROXY / all_proxy / HTTP_PROXY / http_proxy。
/// （保持原优先级：HTTPS_PROXY → ALL_PROXY；HTTP_PROXY 仅作为最后兜底。）
fn proxy_from_env() -> Result<Option<ureq::Proxy>> {
    for var in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "HTTP_PROXY", "http_proxy"] {
        let Ok(raw) = std::env::var(var) else { continue };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        return proxy_value(raw).map(Some).map_err(|e| format!("环境变量 {var}：{e}"));
    }
    Ok(None)
}

fn agent_builder() -> Result<ureq::AgentBuilder> {
    let tls = native_tls::TlsConnector::new().map_err(|e| format!("TLS 初始化失败：{e}"))?;
    let mut b = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .user_agent(UA)
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60));
    if let Some(proxy) = proxy_from_env()? {
        b = b.proxy(proxy);
    }
    Ok(b)
}

/// API 请求使用的 agent（有限自动重定向；目标固定为微软 API/反滥用端点）。
fn api_agent() -> Result<ureq::Agent> {
    Ok(agent_builder()?.redirects(5).build())
}

/// 下载使用的 agent：关闭 ureq 自动重定向，由 `follow_download_redirects` 逐跳校验目标主机。
fn download_agent() -> Result<ureq::Agent> {
    Ok(agent_builder()?.redirects(0).build())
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

/// HTTP 请求错误（API 与下载共用）。`message` 已脱敏（不含签名/会话查询串）。
#[derive(Debug, Clone)]
struct HttpError {
    message: String,
    /// 临时性错误（传输错误 / 408 / 429 / 5xx）才值得重试；反滥用、参数错误等不重试。
    retryable: bool,
    status: Option<u16>,
    /// 416 等响应携带的 Content-Range 原值。
    content_range: Option<String>,
}

impl HttpError {
    fn fatal(message: impl Into<String>) -> Self {
        HttpError { message: message.into(), retryable: false, status: None, content_range: None }
    }
}

fn transport_message(t: &ureq::Transport) -> String {
    // 不使用 `Transport` 的 Display：它会把完整 URL（含签名查询串）写进错误文本。
    let mut s = format!("网络错误：{}", t.kind());
    if let Some(m) = t.message() {
        let m = m.trim();
        if !m.is_empty() {
            s.push_str(&format!("（{m}）"));
        }
    }
    scrub_urls(&s)
}

fn http_failure(e: ureq::Error) -> HttpError {
    match e {
        ureq::Error::Status(code, resp) => HttpError {
            message: format!("服务器返回 HTTP {code}"),
            retryable: code == 408 || code == 429 || (500..=599).contains(&code),
            status: Some(code),
            content_range: resp.header("Content-Range").map(|s| s.to_string()),
        },
        ureq::Error::Transport(t) => HttpError { message: transport_message(&t), retryable: true, status: None, content_range: None },
    }
}

fn get_text(agent: &ureq::Agent, url: &str, referer: bool) -> std::result::Result<String, HttpError> {
    let mut req = agent.get(url);
    if referer {
        req = req.set("Referer", REFERER);
    }
    let resp = req.call().map_err(http_failure)?;
    resp.into_string().map_err(|e| HttpError {
        message: scrub_urls(&format!("读取响应失败：{e}")),
        retryable: true,
        status: None,
        content_range: None,
    })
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
    get_text(agent, &format!("https://vlscppe.microsoft.com/tags?org_id={ORG_ID}&session_id={session}"), false).map_err(|e| e.message)?;
    let js = get_text(
        agent,
        &format!("https://ov-df.microsoft.com/mdt.js?instanceId={INSTANCE_ID}&PageId=si&session_id={session}"),
        false,
    )
    .map_err(|e| e.message)?;
    let (w, rticks) = parse_mdt(&js).ok_or("无法解析微软会话校验数据")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    get_text(
        agent,
        &format!(
            "https://ov-df.microsoft.com/?session_id={session}&CustomerId={INSTANCE_ID}&PageId=si&w={w}&mdt={now}&rticks={rticks}"
        ),
        false,
    )
    .map_err(|e| e.message)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiProblem {
    Sentinel,
    UnsupportedProduct,
    Generic,
}

#[derive(Debug, Clone)]
struct ApiError {
    #[allow(dead_code)] // 供测试与未来按类型处理；当前调用方只消费 message
    problem: ApiProblem,
    message: String,
}

/// 按 `Key` 分类微软 connector API 的 `Errors`。
///
/// 注意：实测 `ErrorSettings.UnsupportedProduct` 的 `Type` 也是 9，因此**不能**把所有
/// `Type == 9` 都判成“反滥用 / 715-123130”；只有 `SentinelReject`（或文本含 Sentinel）才是反滥用。
fn classify_api_error(first: &Value) -> ApiError {
    let key = first.get("Key").and_then(|k| k.as_str()).unwrap_or("").trim();
    let value = first.get("Value").and_then(|v| v.as_str()).unwrap_or("").trim();
    let key_l = key.to_ascii_lowercase();
    let value_l = value.to_ascii_lowercase();
    if key_l.contains("sentinel") || value_l.contains("sentinel") {
        return ApiError {
            problem: ApiProblem::Sentinel,
            message: "微软的反滥用机制拒绝了本次请求（代码 715-123130）：当前网络环境或请求频率被判定为异常。请等待一段时间后再试，或改用本地 ISO；不建议立即反复重试。".into(),
        };
    }
    if key_l == "errorsettings.unsupportedproduct" || value_l.contains("no skus in the sku response") {
        return ApiError {
            problem: ApiProblem::UnsupportedProduct,
            message: format!(
                "微软未返回该版本的可用 SKU（{}）。ProductEditionId 可能已更新或下线；请更新 RBoot 的版本表后重试，或改用本地 ISO。这不是网络/代理问题，切换网络通常无效。",
                if value.is_empty() { "UnsupportedProduct" } else { value }
            ),
        };
    }
    let mut message = format!("微软服务器返回错误：{}", if value.is_empty() { "未知错误" } else { value });
    if !key.is_empty() {
        message.push_str(&format!("（{key}）"));
    }
    ApiError { problem: ApiProblem::Generic, message }
}

fn check_api_errors(v: &Value) -> std::result::Result<(), ApiError> {
    if let Some(errs) = v.get("Errors").and_then(|e| e.as_array()) {
        if let Some(first) = errs.first() {
            return Err(classify_api_error(first));
        }
    }
    Ok(())
}

pub fn fetch_languages(edition_id: u32) -> Result<LangList> {
    let agent = api_agent()?;
    let session = new_guid();
    whitelist_session(&agent, &session)?;
    let url = format!(
        "https://www.microsoft.com/software-download-connector/api/getskuinformationbyproductedition?profile={PROFILE_ID}&productEditionId={edition_id}&SKU=undefined&friendlyFileName=undefined&Locale={LOCALE}&sessionID={session}"
    );
    let mut last_err = String::from("未获取到语言列表");
    for attempt in 0..3u32 {
        if attempt > 0 {
            // 只对传输类/5xx 临时错误退避重试；反滥用或版本失效不重试，以免加重风控。
            std::thread::sleep(Duration::from_secs(2 * u64::from(attempt)));
        }
        let text = match get_text(&agent, &url, true) {
            Ok(t) => t,
            Err(e) => {
                if e.retryable {
                    last_err = e.message;
                    continue;
                }
                return Err(e.message);
            }
        };
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析语言列表失败：{e}"))?;
        if let Err(e) = check_api_errors(&v) {
            return Err(e.message);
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
            return Err("微软未返回任何语言（该版本可能已下线或接口已变化）；请更新版本表后重试，或改用本地 ISO。".into());
        }
        return Ok(LangList { session, langs });
    }
    Err(last_err)
}

pub fn fetch_links(session: &str, sku: &str) -> Result<Vec<Link>> {
    let agent = api_agent()?;
    let url = format!(
        "https://www.microsoft.com/software-download-connector/api/GetProductDownloadLinksBySku?profile={PROFILE_ID}&productEditionId=undefined&SKU={sku}&friendlyFileName=undefined&Locale={LOCALE}&sessionID={session}"
    );
    let text = get_text(&agent, &url, true).map_err(|e| e.message)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析下载链接失败：{e}"))?;
    check_api_errors(&v).map_err(|e| e.message)?;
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

/// 从微软返回的链接中选择与所选架构匹配的一项。
/// 找不到时返回明确错误（列出可用架构），绝不静默回退到 `links.first()`，避免写入错误架构的镜像。
pub fn pick_link<'a>(links: &'a [Link], arch: Arch) -> Result<&'a Link> {
    if let Some(l) = links.iter().find(|l| l.arch == arch) {
        return Ok(l);
    }
    let mut avail: Vec<&'static str> = Vec::new();
    for l in links {
        let label = l.arch.label();
        if !avail.contains(&label) {
            avail.push(label);
        }
    }
    Err(format!(
        "微软返回的下载链接中没有 {} 架构（可用：{}）。为避免下载并写入错误架构的镜像，已停止；请改选其它架构/版本，或改用本地 ISO。",
        arch.label(),
        if avail.is_empty() { "无".to_string() } else { avail.join("、") }
    ))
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
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3",
        "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if ok && !reserved.contains(&stem.as_str()) { raw.to_string() } else { "Windows.iso".to_string() }
}

fn host_allowed(host: &str) -> bool {
    host == DOWNLOAD_HOST || host.ends_with(DOWNLOAD_HOST_SUFFIX)
}

/// 严格解析并校验下载 URL。
///
/// 只接受：`https`、无 userinfo（`@`）、无端口或端口恰为 443、无 IP 字面量、无空白/控制字符/反斜杠、
/// 主机名语法有效且精确命中微软下载域名（`download.prss.microsoft.com` 及其子域名）。
/// 返回规范化（小写）后的主机名。
fn parse_download_url(url: &str) -> Result<String> {
    if url.is_empty() {
        return Err("下载地址为空，已拒绝".into());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return Err("下载地址包含非法字符（空白、控制字符或反斜杠），已拒绝".into());
    }
    let (scheme, rest) = url.split_once("://").ok_or("下载地址格式无效（缺少 https://），已拒绝")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(format!("下载地址不是 https（实际为 {scheme}://），已拒绝"));
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return Err("下载地址缺少主机名，已拒绝".into());
    }
    if authority.contains('@') {
        return Err("下载地址包含用户名/密码（userinfo），已拒绝".into());
    }
    if authority.contains('[') || authority.contains(']') {
        return Err("下载地址不允许使用 IP 字面量，已拒绝".into());
    }
    let (host_raw, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host_raw.is_empty() || host_raw.contains(':') {
        return Err("下载地址的主机名格式无效，已拒绝".into());
    }
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("下载地址的端口格式无效，已拒绝".into());
        }
        if p.parse::<u32>().ok() != Some(443) {
            return Err(format!("下载地址使用了非标准端口（{p}），已拒绝"));
        }
    }
    let host = host_raw.to_ascii_lowercase();
    let labels_ok = host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host.split('.').all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'));
    if !labels_ok {
        return Err(format!("下载地址的主机名 {host} 格式无效，已拒绝"));
    }
    if !host_allowed(&host) {
        return Err(format!(
            "下载地址的域名 {host} 不是微软官方下载域名（仅允许 {DOWNLOAD_HOST} 及其子域名），已拒绝"
        ));
    }
    Ok(host)
}

/// 下载地址必须是微软官方 https 域名。
fn check_download_url(url: &str) -> Result<()> {
    parse_download_url(url).map(|_| ())
}

/// 取 URL 的 `scheme://authority` 部分（不含路径/查询/片段）。
fn origin_of(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")? + 3;
    let rest = &url[scheme_end..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(&url[..scheme_end + auth_end])
}

/// 归一化 URL 路径中的 `.` / `..` 段（用于解析相对重定向），保留查询串与片段。
fn normalize_dot_segments(url: &str) -> String {
    let Some(scheme_end) = url.find("://").map(|i| i + 3) else { return url.to_string() };
    let rest = &url[scheme_end..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = &url[..scheme_end + auth_end];
    let tail = &rest[auth_end..];
    let split = tail.find(['?', '#']).unwrap_or(tail.len());
    let (path, suffix) = (&tail[..split], &tail[split..]);
    if path.is_empty() {
        return format!("{origin}/{suffix}");
    }
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    let mut out = origin.to_string();
    out.push('/');
    out.push_str(&segs.join("/"));
    if path.ends_with('/') && !segs.is_empty() {
        out.push('/');
    }
    out.push_str(suffix);
    out
}

/// 把 `Location` 解析为绝对 URL；只允许 https 绝对地址或相对引用（`/x`、`//host/x`、`x`、`?q`）。
fn resolve_redirect(base: &str, location: &str) -> Result<String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("重定向缺少 Location，已拒绝".into());
    }
    if loc.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return Err(format!("重定向目标包含非法字符，已拒绝：{}", scrub_urls(loc)));
    }
    let lower = loc.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(loc.to_string());
    }
    if lower.starts_with("http://") {
        return Err(format!("重定向目标不是 https，已拒绝：{}", scrub_urls(loc)));
    }
    // 带其它 scheme（ftp:/data:/javascript: 等）一律拒绝；仅允许相对引用。
    let first_sep = loc.find(['/', '?', '#']).unwrap_or(loc.len());
    if loc[..first_sep].contains(':') {
        return Err(format!("重定向目标使用了不支持的协议，已拒绝：{}", scrub_urls(loc)));
    }
    let origin = origin_of(base).ok_or("当前下载地址格式无效，无法解析重定向")?;
    if loc.starts_with("//") {
        return Ok(normalize_dot_segments(&format!("https:{loc}")));
    }
    if loc.starts_with('/') {
        return Ok(normalize_dot_segments(&format!("{origin}{loc}")));
    }
    if loc.starts_with('?') || loc.starts_with('#') {
        let base_no_frag = base.split('#').next().unwrap_or(base);
        let base_no_query = base_no_frag.split('?').next().unwrap_or(base_no_frag);
        return Ok(format!("{base_no_query}{loc}"));
    }
    let base_no_frag = base.split('#').next().unwrap_or(base);
    let base_no_query = base_no_frag.split('?').next().unwrap_or(base_no_frag);
    let path = &base_no_query[origin.len()..];
    let dir = match path.rfind('/') {
        Some(i) => &path[..=i],
        None => "/",
    };
    Ok(normalize_dot_segments(&format!("{origin}{dir}{loc}")))
}

/// 手动跟随下载重定向：每一跳都重新执行 `parse_download_url` 校验，避免 302 把下载带到任意主机。
/// `range_from` 仅对 GET 生效；重定向后仍保留 Range 与 Referer。
fn follow_download_redirects(
    agent: &ureq::Agent,
    url: &str,
    head: bool,
    range_from: Option<u64>,
) -> std::result::Result<ureq::Response, HttpError> {
    let mut current = url.to_string();
    let mut hops = 0usize;
    loop {
        parse_download_url(&current).map_err(|m| HttpError::fatal(if hops == 0 { m } else { format!("重定向目标被拒绝：{m}") }))?;
        let mut req = if head { agent.head(&current) } else { agent.get(&current) };
        req = req.set("Referer", REFERER);
        if !head {
            if let Some(from) = range_from {
                req = req.set("Range", &format!("bytes={from}-"));
            }
        }
        let resp = req.call().map_err(http_failure)?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hops >= MAX_REDIRECTS {
                return Err(HttpError::fatal(format!("重定向次数过多（超过 {MAX_REDIRECTS} 次），已拒绝")));
            }
            let location = resp
                .header("Location")
                .ok_or_else(|| HttpError::fatal(format!("服务器返回重定向（HTTP {status}）但缺少 Location，已拒绝")))?
                .to_string();
            let next = resolve_redirect(&current, &location).map_err(HttpError::fatal)?;
            hops += 1;
            current = next;
            continue;
        }
        return Ok(resp);
    }
}

fn free_space(dir: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = crate::winutil::wide(&dir.to_string_lossy());
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok == 0 { None } else { Some(avail) }
}

/// `Content-Range` 的完整解析结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    start: Option<u64>,
    end: Option<u64>,
    total: Option<u64>,
}

/// 解析 `Content-Range: bytes START-END/TOTAL`、`bytes */TOTAL`、`bytes START-END/*`。
fn parse_content_range_parts(v: &str) -> Option<ContentRange> {
    let s = v.trim();
    // 单位 "bytes" 按 RFC 7233 大小写不敏感。
    if !s.as_bytes().get(..5).is_some_and(|b| b.eq_ignore_ascii_case(b"bytes")) {
        return None;
    }
    let rest = s[5..].trim();
    let (range, total) = rest.split_once('/')?;
    let total = total.trim();
    let total = if total == "*" { None } else { Some(total.parse::<u64>().ok()?) };
    let range = range.trim();
    if range == "*" {
        return Some(ContentRange { start: None, end: None, total });
    }
    let (a, b) = range.split_once('-')?;
    let start = a.trim().parse::<u64>().ok()?;
    let end = b.trim().parse::<u64>().ok()?;
    if end < start {
        return None;
    }
    Some(ContentRange { start: Some(start), end: Some(end), total })
}

/// 解析 `Content-Range: bytes START-END/TOTAL` 或 `bytes */TOTAL`，返回 (起点, 总长)。
#[allow(dead_code)] // 内部逻辑使用带 end 的 parse_content_range_parts；此入口保留原签名供测试
fn parse_content_range(v: &str) -> Option<(Option<u64>, Option<u64>)> {
    parse_content_range_parts(v).map(|r| (r.start, r.total))
}

/// 416 恢复判定：
/// - `Complete`：本地 `.part` 长度恰为远端总长，可重新哈希后改名；
/// - `Restart`：长度不一致（过大或异常 416），应删除 `.part` 从头下载；
/// - `UnknownTotal`：既无 `Content-Range` 又无法从 HEAD 得到总长，**保留** `.part`（不盲删）；
/// - `EmptyRemote`：远端总长为 0，异常。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Range416Decision {
    Complete,
    Restart,
    UnknownTotal,
    EmptyRemote,
}

fn decide_416(existing: u64, content_range: Option<&str>, head_len: Option<u64>) -> Range416Decision {
    let remote_total = content_range.and_then(parse_content_range_parts).and_then(|r| r.total).or(head_len);
    match remote_total {
        None => Range416Decision::UnknownTotal,
        Some(0) => Range416Decision::EmptyRemote,
        Some(total) if total == existing => Range416Decision::Complete,
        Some(_) => Range416Decision::Restart,
    }
}

/// 把 403/410 映射为“直链过期”的友好提示；其它错误原样返回（已脱敏）。
fn download_error(e: HttpError) -> String {
    if let Some(code) = e.status {
        if code == 403 || code == 410 {
            return format!("下载链接已过期或被拒绝（HTTP {code}）。直链有时效，请返回重新开始以获取新链接。");
        }
    }
    e.message
}

/// 删除旧的 `.part`（不存在视为成功）。
fn remove_part(part_path: &Path) -> Result<()> {
    match std::fs::remove_file(part_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("无法删除旧的下载缓存 {}：{e}", part_path.display())),
    }
}

/// 把已完整的 `.part` 改名为最终文件：先移除旧文件（若存在）并检查错误，失败时保留 `.part`。
fn commit_part(part_path: &Path, final_path: &Path) -> Result<()> {
    match std::fs::remove_file(final_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "无法替换已有文件 {}：{e}。新下载的文件保留在 {}，请关闭占用它的程序后重试。",
                final_path.display(),
                part_path.display()
            ));
        }
    }
    std::fs::rename(part_path, final_path).map_err(|e| {
        format!(
            "无法保存下载文件：{e}。已下载部分保留在 {}，可重试（不会重新下载）。",
            part_path.display()
        )
    })
}

#[derive(Debug)]
pub struct Downloaded {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 计算已有 `.part` 的 SHA-256（用于续传/恢复）。`report_total` 是进度条使用的总长度：
/// 续传时传入完整文件总长，避免进度先到 100% 再回跳。
fn hash_existing(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
    report_total: u64,
) -> Result<Sha256> {
    let mut hasher = Sha256::new();
    let mut r = File::open(path).map_err(|e| format!("无法读取已下载部分：{e}"))?;
    let total = r.metadata().map(|m| m.len()).unwrap_or(0);
    let report_total = report_total.max(total);
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消（已下载部分保留，可稍后继续）".into());
        }
        let n = r.read(&mut buf).map_err(|e| format!("读取已下载部分失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, report_total);
    }
    Ok(hasher)
}

/// 处理 416（Range Not Satisfiable）。
///
/// 当前微软 CDN 的 416 不带 `Content-Range`（实测 2026-12），因此先用 HEAD 取远端总长；
/// 只有能确认本地 `.part` 长度 == 远端总长时才按“已下载完成”恢复（重新哈希 + 改名），
/// 否则才丢弃重下；无法确认总长时保留 `.part` 并报错，绝不盲删完整文件。
/// 返回 `Ok(Some(Downloaded))` 表示已恢复完成；`Ok(None)` 表示 `.part` 已被删除、需从头下载。
fn handle_range_not_satisfiable(
    agent: &ureq::Agent,
    url: &str,
    part_path: &Path,
    final_path: &Path,
    existing: u64,
    content_range: Option<&str>,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
) -> Result<Option<Downloaded>> {
    let cr_total = content_range.and_then(parse_content_range_parts).and_then(|r| r.total);
    let mut head_len: Option<u64> = None;
    if cr_total.is_none() {
        match follow_download_redirects(agent, url, true, None) {
            Ok(head) if head.status() == 200 => {
                head_len = head.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());
            }
            Ok(_) => {}
            Err(e) => {
                if matches!(e.status, Some(403) | Some(410)) {
                    return Err(download_error(e));
                }
                // HEAD 失败（网络/其它状态）：视为无法确定远端长度 → 保留 .part
            }
        }
    }
    match decide_416(existing, content_range, head_len) {
        Range416Decision::UnknownTotal => Err(format!(
            "服务器返回 HTTP 416，但无法确定远端文件总长度（响应无 Content-Range，HEAD 也未给出 Content-Length）。为避免误删已下载的 {existing} 字节，已保留 .part；请稍后重试，若持续失败请手动删除 .part 后重新下载。"
        )),
        Range416Decision::EmptyRemote => Err("服务器报告的远端文件长度为 0，已拒绝。".into()),
        Range416Decision::Complete => {
            // 本地 .part 恰为远端总长：它其实就是完整文件，只差改名（上次可能在收尾前被取消/中断）。
            let local = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
            if local != existing {
                remove_part(part_path)?;
                return Ok(None);
            }
            let hasher = hash_existing(part_path, cancel, progress, existing)?;
            commit_part(part_path, final_path)?;
            Ok(Some(Downloaded { path: final_path.to_path_buf(), sha256: hex(&hasher.finalize()), bytes: existing }))
        }
        Range416Decision::Restart => {
            // 远端长度与本地不一致：.part 不可信，删除后从头下载。
            remove_part(part_path)?;
            Ok(None)
        }
    }
}

enum Initial {
    Response { resp: ureq::Response, existing: u64 },
    Done(Downloaded),
}

/// 发起首次请求：有 `.part` 时带 Range 尝试续传；遇到 416 时按 `handle_range_not_satisfiable` 处理。
fn initial_request(
    agent: &ureq::Agent,
    url: &str,
    part_path: &Path,
    final_path: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
) -> Result<Initial> {
    let existing = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
    if existing == 0 {
        let resp = follow_download_redirects(agent, url, false, None).map_err(download_error)?;
        return Ok(Initial::Response { resp, existing: 0 });
    }
    match follow_download_redirects(agent, url, false, Some(existing)) {
        Ok(resp) => Ok(Initial::Response { resp, existing }),
        Err(e) if e.status == Some(416) => {
            if let Some(done) =
                handle_range_not_satisfiable(agent, url, part_path, final_path, existing, e.content_range.as_deref(), cancel, progress)?
            {
                return Ok(Initial::Done(done));
            }
            // `.part` 已判定无效并删除：重新发起不带 Range 的请求。
            let resp = follow_download_redirects(agent, url, false, None).map_err(download_error)?;
            Ok(Initial::Response { resp, existing: 0 })
        }
        Err(e) => Err(download_error(e)),
    }
}

const CANCELLED_MSG: &str = "已取消（已下载部分保留，可稍后继续）";

/// 暂停期间等待；取消优先于暂停。返回 Err 表示已取消。
fn wait_if_paused(cancel: &AtomicBool, pause: &AtomicBool) -> Result<()> {
    while pause.load(Ordering::Relaxed) {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_MSG.into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED_MSG.into());
    }
    Ok(())
}

/// 下载并校验：支持断点续传（.part 文件）、暂停、取消、完成后核对长度并计算 SHA-256。
/// `pause=true` 时暂停读取/写入，`false` 后从当前连接继续；取消优先于暂停。
/// 暂停期间会保留 `.part`，取消时的 `.part` 清理由调用方决定。
pub fn download(
    url: &str,
    dest_dir: &Path,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<Downloaded> {
    check_download_url(url)?;
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("无法创建下载目录：{e}"))?;
    let name = file_name_from_url(url);
    let final_path = dest_dir.join(&name);
    let part_path = dest_dir.join(format!("{name}.part"));
    let agent = download_agent()?;

    let (resp, existing) = match initial_request(&agent, url, &part_path, &final_path, cancel, &mut progress)? {
        Initial::Done(d) => return Ok(d),
        Initial::Response { resp, existing } => (resp, existing),
    };
    let status = resp.status();
    let content_len_header: Option<u64> = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());
    let content_range: Option<String> = resp.header("Content-Range").map(|s| s.trim().to_string());
    let cr = content_range.as_deref().and_then(parse_content_range_parts);

    // 判定响应是否可信。异常 206 / 缺 Content-Range / 缺 Content-Length 一律不放行，
    // 避免把“只含一段的 .part”改名成正式 ISO。
    let (resuming, total, body_len) = if status == 206 {
        let cr = cr.ok_or("服务器返回了 206 但缺少 Content-Range，无法确认续传范围，已拒绝；请重试（可删除 .part 后从头下载）。")?;
        if existing == 0 {
            return Err("服务器在未请求 Range 的情况下返回了 206（部分内容），已拒绝；请重试。".into());
        }
        let start = cr.start.ok_or("服务器返回的 Content-Range 缺少起始偏移，已拒绝；请重试。")?;
        if start != existing {
            return Err(format!(
                "服务器返回的续传起点（{start}）与本地 .part 长度（{existing}）不一致，已拒绝，避免写出错位文件；请重试（可删除 .part 后从头下载）。"
            ));
        }
        let total = cr.total.ok_or("服务器返回的 Content-Range 缺少文件总长度，已拒绝；请重试。")?;
        let derived_len = cr.end.map(|end| end.saturating_sub(start) + 1);
        let body_len = match (content_len_header, derived_len) {
            (Some(cl), Some(dl)) if cl != dl => {
                return Err(format!(
                    "服务器返回的 Content-Length（{cl}）与 Content-Range（{dl} 字节）不一致，已拒绝；请重试。"
                ));
            }
            (Some(cl), _) => cl,
            (None, Some(dl)) => dl,
            (None, None) => {
                return Err("服务器返回的 206 既缺少 Content-Length 也无法从 Content-Range 推导长度，已拒绝；请重试。".into());
            }
        };
        if body_len == 0 {
            return Err("服务器返回的续传数据长度为 0，已拒绝；请重试。".into());
        }
        let expected_total = existing.checked_add(body_len).ok_or("续传后的文件长度溢出，已拒绝")?;
        if total != expected_total {
            return Err(format!(
                "服务器返回的 Content-Range 总长度（{total}）与“已有 {existing} 字节 + 本次 {body_len} 字节”不一致，已拒绝，避免得到不完整/错位文件；请重试（可删除 .part 后从头下载）。"
            ));
        }
        (true, total, body_len)
    } else if status == 200 {
        let Some(len) = content_len_header else {
            return Err("服务器响应缺少 Content-Length，无法确认文件是否完整，已拒绝保存（.part 未改动）；请重试或更换网络。".into());
        };
        if len == 0 {
            return Err("服务器返回的文件长度为 0，已拒绝。".into());
        }
        (false, len, len)
    } else {
        return Err(format!("服务器返回了意外的 HTTP {status}，已拒绝保存。"));
    };

    // 磁盘空间：还需写入的字节数 + 余量（续传时 .part 已占用的部分无需再预留）
    let need = if resuming { body_len } else { total };
    if let Some(avail) = free_space(dest_dir)
        && avail < need.saturating_add(256 * 1024 * 1024)
    {
        return Err(format!(
            "下载目录所在磁盘空间不足：还需约 {} MB，仅剩 {} MB。",
            need.saturating_add(256 * 1024 * 1024) >> 20,
            avail >> 20
        ));
    }

    let (mut file, mut hasher, done) = if resuming {
        let f = OpenOptions::new().append(true).open(&part_path).map_err(|e| format!("无法续写下载文件：{e}"))?;
        let local = f.metadata().map(|m| m.len()).unwrap_or(0);
        if local != existing {
            return Err(format!(
                "下载缓存 {} 在续传前发生变化（预期 {existing} 字节，实际 {local} 字节），已拒绝续传；请重试。",
                part_path.display()
            ));
        }
        // 续传前重新计算已有部分的哈希（含取消与进度）；进度总量使用完整文件总长。
        let hasher = hash_existing(&part_path, cancel, &mut progress, total)?;
        (f, hasher, existing)
    } else {
        let f = File::create(&part_path).map_err(|e| format!("无法创建下载文件：{e}"))?;
        (f, Sha256::new(), 0u64)
    };

    let mut reader = resp.into_reader();
    let done = stream_body(&mut reader, &mut file, &mut hasher, done, total, cancel, pause, &mut progress)?;
    if done != total {
        return Err(format!("下载不完整：已收到 {done} / {total} 字节（可重试以继续下载）"));
    }
    // 刷盘/同步失败必须视为失败：不 rename、不报成功，保留 .part 供重试。
    file.flush().map_err(|e| format!("刷新下载文件失败：{e}（已下载部分保留，可重试）"))?;
    file.sync_all().map_err(|e| format!("将下载数据写入磁盘失败：{e}（已下载部分保留，可重试）"))?;
    drop(file);
    commit_part(&part_path, &final_path)?;
    Ok(Downloaded { path: final_path, sha256: hex(&hasher.finalize()), bytes: done })
}

/// 把响应体流式写入 `.part`；暂停时停止读取/写入（保留连接与 `.part`），取消优先。
fn stream_body(
    reader: &mut impl Read,
    file: &mut File,
    hasher: &mut Sha256,
    mut done: u64,
    total: u64,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
) -> Result<u64> {
    let mut buf = vec![0u8; 1 << 20];
    let mut last_report = std::time::Instant::now();
    loop {
        wait_if_paused(cancel, pause)?;
        let n = reader.read(&mut buf).map_err(|e| format!("下载中断：{e}（可重试以继续下载）"))?;
        if n == 0 {
            break;
        }
        let next = done.checked_add(n as u64).ok_or("下载长度溢出")?;
        if next > total {
            return Err(format!("服务器发送的数据超过了预期总长度（{} / {} 字节），已拒绝保存；请重试。", next, total));
        }
        file.write_all(&buf[..n]).map_err(|e| format!("写入下载文件失败：{e}"))?;
        hasher.update(&buf[..n]);
        done = next;
        if last_report.elapsed() > Duration::from_millis(150) {
            progress(done, total);
            last_report = std::time::Instant::now();
        }
    }
    progress(done, total);
    wait_if_paused(cancel, pause)?;
    Ok(done)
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
        assert_eq!(file_name_from_url("https://x/COM9.iso"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/LPT4.iso"), "Windows.iso");
        assert_eq!(file_name_from_url("https://x/.hidden.iso"), "Windows.iso");
        assert!(check_download_url("https://software.download.prss.microsoft.com/a/b.iso").is_ok());
        assert!(check_download_url("http://software.download.prss.microsoft.com/a.iso").is_err());
        assert!(check_download_url("https://evil.example.com/a.iso").is_err());
        assert!(check_download_url("https://microsoft.com.evil.com/a.iso").is_err());
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((Some(100), Some(200))));
        assert_eq!(parse_content_range("bytes */200"), Some((None, Some(200))));
    }

    #[test]
    fn download_url_validation() {
        // 合法：微软下载 CDN 及其子域名、标准 443 端口、带查询串
        assert!(check_download_url("https://software.download.prss.microsoft.com/dbazure/Win11.iso?t=1&P1=2").is_ok());
        assert!(check_download_url("https://software.download.prss.microsoft.com:443/a.iso").is_ok());
        assert!(check_download_url("https://download.prss.microsoft.com/a.iso").is_ok());
        // 微软 CDN 子域名（如 software-static.download.prss.microsoft.com）按明确后缀放行
        assert!(check_download_url("https://software-static.download.prss.microsoft.com/a.iso").is_ok());
        assert!(check_download_url("HTTPS://SOFTWARE.DOWNLOAD.PRSS.MICROSOFT.COM/a.iso").is_ok());
        // 非法：userinfo / 反斜杠 / 伪造主机 / 非标准端口 / 非 https / IP / 共享 CDN
        for bad in [
            "https://software.download.prss.microsoft.com:443@evil.com/a.iso",
            "https://user:pass@software.download.prss.microsoft.com/a.iso",
            "https://evil.com\\@software.download.prss.microsoft.com/a.iso",
            "https://software.download.prss.microsoft.com\\@evil.com/a.iso",
            "https://evil.com\\.download.prss.microsoft.com/a.iso",
            "https://evil.com/.download.prss.microsoft.com/a.iso",
            "https://software.download.prss.microsoft.com.evil.com/a.iso",
            "https://download.prss.microsoft.com.evil.com/a.iso",
            "https://software.download.prss.microsoft.com:8443/a.iso",
            "https://software.download.prss.microsoft.com:443:443/a.iso",
            "https://127.0.0.1/a.iso",
            "https://[::1]/a.iso",
            "http://software.download.prss.microsoft.com/a.iso",
            "ftp://software.download.prss.microsoft.com/a.iso",
            "https://software.download.prss.microsoft.com/a b.iso",
            "https://software.download.prss.microsoft.com/a\tb.iso",
            "https://software.download.prss.microsoft.com%2e.evil.com/a.iso",
            "https://x.azureedge.net/a.iso",
            "https://microsoft.com/a.iso",
            "https://www.microsoft.com/a.iso",
            "https://software.download.prss.microsoft.com./a.iso",
            "https://software.download.prss.microsoft.com..evil.com/a.iso",
        ] {
            assert!(check_download_url(bad).is_err(), "应拒绝：{bad}");
        }
    }

    #[test]
    fn redirect_resolution_and_validation() {
        let base = "https://software.download.prss.microsoft.com/dbazure/a.iso?t=1";
        assert_eq!(resolve_redirect(base, "/dbazure/b.iso").unwrap(), "https://software.download.prss.microsoft.com/dbazure/b.iso");
        assert_eq!(resolve_redirect(base, "b.iso?x=1").unwrap(), "https://software.download.prss.microsoft.com/dbazure/b.iso?x=1");
        assert_eq!(resolve_redirect(base, "../c.iso").unwrap(), "https://software.download.prss.microsoft.com/c.iso");
        assert_eq!(resolve_redirect(base, "?q=2").unwrap(), "https://software.download.prss.microsoft.com/dbazure/a.iso?q=2");
        assert_eq!(
            resolve_redirect(base, "//software.download.prss.microsoft.com/x.iso").unwrap(),
            "https://software.download.prss.microsoft.com/x.iso"
        );
        assert!(resolve_redirect(base, "http://software.download.prss.microsoft.com/a.iso").is_err());
        assert!(resolve_redirect(base, "ftp://software.download.prss.microsoft.com/a.iso").is_err());
        assert!(resolve_redirect(base, "javascript:alert(1)").is_err());
        assert!(resolve_redirect(base, "https://software.download.prss.microsoft.com/a\\b.iso").is_err());
        // 重定向目标仍需通过同一白名单校验
        assert!(check_download_url(&resolve_redirect(base, "https://evil.example.com/a.iso").unwrap()).is_err());
        assert!(check_download_url(&resolve_redirect(base, "//evil.example.com/a.iso").unwrap()).is_err());
    }

    #[test]
    fn content_range_parts() {
        assert_eq!(
            parse_content_range_parts("bytes 100-199/5000"),
            Some(ContentRange { start: Some(100), end: Some(199), total: Some(5000) })
        );
        assert_eq!(
            parse_content_range_parts("bytes */5000"),
            Some(ContentRange { start: None, end: None, total: Some(5000) })
        );
        assert_eq!(
            parse_content_range_parts("bytes 0-0/*"),
            Some(ContentRange { start: Some(0), end: Some(0), total: None })
        );
        assert_eq!(parse_content_range_parts("bytes 10-5/20"), None);
        assert_eq!(parse_content_range_parts("bytes 0-9"), None);
        assert_eq!(parse_content_range_parts("bytes 0-9/abc"), None);
        // 单位大小写不敏感
        assert_eq!(
            parse_content_range_parts("Bytes 0-9/20"),
            Some(ContentRange { start: Some(0), end: Some(9), total: Some(20) })
        );
        assert_eq!(parse_content_range_parts("bytesx 0-9/20"), None);
    }

    #[test]
    fn range_416_recovery_decisions() {
        // 无 Content-Range：用 HEAD 得到的远端总长判断
        assert_eq!(decide_416(100, None, Some(100)), Range416Decision::Complete);
        assert_eq!(decide_416(90, None, Some(100)), Range416Decision::Restart);
        assert_eq!(decide_416(110, None, Some(100)), Range416Decision::Restart);
        assert_eq!(decide_416(100, None, None), Range416Decision::UnknownTotal);
        // 有 Content-Range: bytes */TOTAL 时优先使用它
        assert_eq!(decide_416(100, Some("bytes */100"), None), Range416Decision::Complete);
        assert_eq!(decide_416(100, Some("bytes */90"), Some(100)), Range416Decision::Restart);
        assert_eq!(decide_416(100, Some("bytes */0"), None), Range416Decision::EmptyRemote);
        // 畸形 Content-Range 时退回到 HEAD 长度
        assert_eq!(decide_416(100, Some("garbage"), Some(100)), Range416Decision::Complete);
    }

    #[test]
    fn api_error_classification() {
        fn api_err(json: &str) -> ApiError {
            let v: Value = serde_json::from_str(json).unwrap();
            check_api_errors(&v).unwrap_err()
        }

        // 实测：UnsupportedProduct 的 Type 也是 9，不能判为反滥用/715-123130
        let e = api_err(r#"{"Errors":[{"Key":"ErrorSettings.UnsupportedProduct","Value":"No Skus in the SKU response.","Type":9}]}"#);
        assert_eq!(e.problem, ApiProblem::UnsupportedProduct);
        assert!(e.message.contains("ProductEditionId"));
        assert!(!e.message.contains("715-123130"));
        assert!(!e.message.contains("滥用"));
        assert!(!e.message.contains("更换网络"));

        let e = api_err(r#"{"Errors":[{"Key":"ErrorSettings.SentinelReject","Value":"Sentinel marked this request as rejected.","Type":8}]}"#);
        assert_eq!(e.problem, ApiProblem::Sentinel);
        assert!(e.message.contains("715-123130"));

        let e = api_err(r#"{"Errors":[{"Key":"ErrorSettings.GenericError","Value":"DomainContext.GetSkuBySkuIdLocale no results","Type":15}]}"#);
        assert_eq!(e.problem, ApiProblem::Generic);
        assert!(e.message.contains("DomainContext.GetSkuBySkuIdLocale no results"));

        // 未知 Key 的 Type 9 也不能直接当成反滥用
        let e = api_err(r#"{"Errors":[{"Key":"ErrorSettings.SomethingElse","Value":"weird","Type":9}]}"#);
        assert_eq!(e.problem, ApiProblem::Generic);
        assert!(e.message.contains("weird"));

        // 无 Errors 视为成功
        let v: Value = serde_json::from_str(r#"{"Skus":[]}"#).unwrap();
        assert!(check_api_errors(&v).is_ok());
    }

    #[test]
    fn proxy_schemes() {
        assert!(proxy_value("http://127.0.0.1:7890").is_ok());
        assert!(proxy_value("127.0.0.1:7890").is_ok());
        assert!(proxy_value("http://user:pass@127.0.0.1:7890").is_ok());
        for bad in [
            "socks5://127.0.0.1:1080",
            "socks4://127.0.0.1:1080",
            "socks://127.0.0.1:1080",
            "SOCKS5://127.0.0.1:1080",
            "https://127.0.0.1:7890",
            "ftp://127.0.0.1:21",
        ] {
            let e = proxy_value(bad).unwrap_err();
            assert!(e.contains("代理"), "应给出明确代理提示：{e}");
        }
        assert!(proxy_value("socks5://127.0.0.1:1080").unwrap_err().contains("SOCKS"));
        // 代理错误不得泄露用户名/密码
        let e = proxy_value("socks5://user:secret@127.0.0.1:1080").unwrap_err();
        assert!(e.contains("SOCKS"), "{e}");
        assert!(!e.contains("secret") && !e.contains("user:"), "代理凭据不得出现在错误中：{e}");
        let e = proxy_value("https://user:secret@127.0.0.1:7890").unwrap_err();
        assert!(!e.contains("secret") && !e.contains("user:"), "代理凭据不得出现在错误中：{e}");
    }

    #[test]
    fn error_text_scrubs_signed_urls() {
        let s = scrub_urls("网络错误：https://software.download.prss.microsoft.com/dbazure/x.iso?t=1&P1=abc 失败");
        assert!(s.contains("https://software.download.prss.microsoft.com/dbazure/x.iso"));
        assert!(!s.contains("P1=abc"));
        let s = scrub_urls("失败 https://www.microsoft.com/api?sessionID=secret#frag");
        assert_eq!(s, "失败 https://www.microsoft.com/api");
        assert_eq!(scrub_urls("普通错误信息"), "普通错误信息");
    }

    #[test]
    fn language_default() {
        let mk = |n: &str| Lang { name: n.into(), display: n.into(), sku: "1".into() };
        let l = vec![mk("Arabic"), mk("English"), mk("Chinese Simplified")];
        assert_eq!(default_language_index(&l), 2);
    }

    #[test]
    fn arch_selection_never_falls_back_to_other_arch() {
        let link = |arch: Arch, name: &str| Link { arch, url: format!("https://software.download.prss.microsoft.com/dbazure/{name}.iso") };
        // 像 2618 那样同时返回 x86/x64：必须精确命中
        let links = vec![link(Arch::X86, "x86"), link(Arch::X64, "x64")];
        assert_eq!(pick_link(&links, Arch::X64).unwrap().arch, Arch::X64);
        assert_eq!(pick_link(&links, Arch::X86).unwrap().arch, Arch::X86);

        // 只返回 x64 但用户选了 ARM64/x86：必须报错，不能回退到第一条链接
        let only_x64 = vec![link(Arch::X64, "x64")];
        let err = pick_link(&only_x64, Arch::Arm64).unwrap_err();
        assert!(err.contains("ARM64"), "{err}");
        assert!(err.contains("x64"), "{err}");
        assert!(err.contains("本地 ISO"), "{err}");
        let err = pick_link(&only_x64, Arch::X86).unwrap_err();
        assert!(err.contains("x86"), "{err}");
        assert!(pick_link(&[], Arch::X64).is_err());
    }

    #[test]
    fn stream_body_pause_resume_and_cancel() {
        use std::io::Cursor;
        use std::sync::Arc;

        let path = std::env::temp_dir().join(format!("rboot-stream-test-{}.part", std::process::id()));
        let data = vec![0x5Au8; 2 * 1024 * 1024];

        // 暂停期间不读取/写入；恢复后把剩余数据写完。
        let pause = Arc::new(AtomicBool::new(true));
        let cancel = Arc::new(AtomicBool::new(false));
        let p2 = pause.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(160));
            p2.store(false, Ordering::Relaxed);
        });
        let mut f = File::create(&path).unwrap();
        let mut h = Sha256::new();
        let started = std::time::Instant::now();
        let done =
            stream_body(&mut Cursor::new(&data), &mut f, &mut h, 0, data.len() as u64, &cancel, &pause, &mut |_, _| {}).unwrap();
        let elapsed = started.elapsed();
        t.join().unwrap();
        assert_eq!(done, data.len() as u64);
        assert!(elapsed >= Duration::from_millis(120), "暂停应阻塞读取，实际 {elapsed:?}");
        f.flush().unwrap();
        assert_eq!(f.metadata().unwrap().len(), data.len() as u64);
        drop(f);

        // 暂停中取消必须被唤醒并返回取消错误。
        let pause = Arc::new(AtomicBool::new(true));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            c2.store(true, Ordering::Relaxed);
        });
        let mut f = File::create(&path).unwrap();
        let mut h = Sha256::new();
        let started = std::time::Instant::now();
        let err =
            stream_body(&mut Cursor::new(&data), &mut f, &mut h, 0, data.len() as u64, &cancel, &pause, &mut |_, _| {}).unwrap_err();
        let elapsed = started.elapsed();
        t.join().unwrap();
        assert!(err.contains("取消"), "{err}");
        assert!(elapsed >= Duration::from_millis(90), "取消应唤醒暂停，实际 {elapsed:?}");
        let _ = std::fs::remove_file(&path);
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
