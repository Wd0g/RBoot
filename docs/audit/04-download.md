# RBoot 在线下载（微软官方 ISO）审计报告

- **审计任务**：task-4（微软官方 ISO 在线下载）
- **审计日期**：2026-12-15（Asia/Shanghai；实测时间约 01:55–03:15 +08）
- **审计范围**：`src/download.rs`、`src/pipeline.rs`（下载相关）、`src/app.rs`、`src/app/common.rs`、`src/app/boot.rs` / `src/app/reinstall.rs` 的调用点、`README.md`、`docs/REQUIREMENTS.md`、`Cargo.toml` / `Cargo.lock`
- **方法**：逐行静态审查 + 只读 HTTP 实测（仅 HEAD、`Range: bytes=0-0`、`Range: bytes=100-199`、越界 Range；**未下载任何 ISO 正文**）+ 对照 Microsoft 页面/文档、Fido v1.72、社区实现与问题记录
- **约束遵守**：未修改任何源码；仅新增本报告。实测只请求微软公开端点与直链，累计约 8 个 session、40+ 次 API 请求（含错误探测/重复探测）；触发风控后未继续大流量尝试。

---

## 0. 结论摘要（先看这里）

1. **接口在 2026 年仍然可用，但已不是稳定/可依赖的接口。** 2026-12-15 实测：
   - `getskuinformationbyproductedition` 与 `GetProductDownloadLinksBySku` 正常返回；`3813`（Windows 11 26H2 x64）、`3816`（Windows 11 26H2 ARM64）、`2618`（Windows 10 22H2 x86+x64）均返回 38 种语言和有效直链；
   - 直链域名与 `HEAD`/`206`/`416` 行为已实测（其中 416 无 `Content-Range`，见 D-04）；链接约 **24 小时**有效；
   - 完整白名单/反滥用流程（`vlscppe` → `mdt.js` → `ov-df`）实测可走通，且与 Fido v1.72 当前实现一致。
2. **但反滥用（Sentinel）是当前最大风险。** 本次实测在累计约 40 次 API 请求、8 个 session 后，`GetProductDownloadLinksBySku` 返回 `ErrorSettings.SentinelReject`（`Type: 8`、`Value: "Sentinel marked this request as rejected."`，即页面文案中的 715-123130）。这与 [Fido issue #106](https://github.com/pbatard/Fido/issues/106)（2026-02-13）、[Fido v1.68 发布说明](https://github.com/pbatard/Fido/releases/tag/v1.68)（2026-02-16）、[IT之家 2026-02-14 报道](https://m.ithome.com/html/921873.htm)、[BridgeVM 2026-08-17 spike](https://raw.githubusercontent.com/Ketchio-dev/bridgevm/main/docs/windows-arm/iso-download-spike-20260817.md) 相互印证。**不能用“2026 年还能用”推导出“用户可以稳定下载”**；VPN/代理/共享出口 IP 可能直接被过滤（Fido v1.68 备注）。
3. **`PRODUCTS` 四个条目在 2026-12-15 全部有效，架构映射正确**（`DownloadType` 0=x86、1=x64、2=ARM64 已实测确认）。但 `Windows 11 (最新版)` 实际是 **26H2（Build 26300.9457）**；edition ID 是按版本分配的（2026-08 社区记录 25H2 v2 = 3321/3324；当前 26H2 = 3813/3816，实测 3321 仍返回 25H2），27H2 发布后 `3813` 不会自动变成“最新版”，该标签会失真；同时未提供 25H2、中国版（3814/3815/3817/3818）与 Win10 Home China（2378），Win10 22H2 已 EOL 也无提示。
4. **未发现 Critical/High 级、可确定性导致文件损坏或任意代码执行的本地缺陷。** 主要问题集中在：错误分类误报（中）、URL 白名单可被 URL 语法绕过（中，防御纵深）、断点续传状态机在异常 206 下可接受损坏文件（中，低概率）、416 完整 `.part` 恢复路径在当前 CDN 上失效（中）、`sync_all` 错误被忽略（低）、默认不自动核对微软已公布的 SHA-256（低/改进）以及若干 UX/代理/并发问题。
5. **代码自带测试**覆盖了 `parse_mdt`、文件名、`check_download_url`、`Content-Range`、默认语言等；本次未执行 `cargo test`（避免写入构建产物），仅做静态核对；`#[ignore]` 的 `live_languages_and_links` 会顺序请求 4 个 PRODUCTS，维护时需注意风控。

---

## 1. 2026-12-15 实测记录（只读）

> 以下为在本机（出口在 CN，CDN 响应头 `X-CCC: CN`）实际观测到的结果；端点均省略会话参数。完整请求参数与代码一致（`profile=606624d44113`、`Locale=en-US`、`sessionID=<uuid>`、`Referer: https://www.microsoft.com/software-download/windows11`、UA 与程序相同）。

### 1.1 页面与产品选项

| 检查 | 结果 |
|---|---|
| `GET https://www.microsoft.com/en-us/software-download/windows11` | 200；`<option value="3813">Windows 11 (multi-edition ISO for x64 devices)</option>`；页面含 **38 行**“Hash values for the ISO files for Each Language”表；页面当前为 **26H2**，API 返回 Build 26300.9457 |
| `GET https://www.microsoft.com/en-us/software-download/windows11arm64` | 200；`<option value="3816">Windows 11 (multi-edition ISO for Arm64)</option>`；同样有 38 行哈希表 |
| `GET https://www.microsoft.com/zh-cn/software-download/windows11` | 200；选项 3813（x64 多版本）、3814（家庭版仅限中国）、3815（专业中文版） |
| `GET https://www.microsoft.com/en-us/software-download/windows10` | 200；**不再包含** `product-edition` ISO 下拉，只提供媒体创建工具；页面有 Windows 10 结束支持提示 |
| `GET https://www.microsoft.com/en-us/software-download/windows10ISO` | 200；`<option value="2618">Windows 10 (multi-edition ISO)</option>`；**无**哈希表；页面含 “October 14, 2025” 结束支持说明 |
| `GET https://www.microsoft.com/zh-cn/software-download/windows10ISO` | 200；`<option value="2618">Windows 10（多版本 ISO）</option>` |

### 1.2 会话/反滥用流程（以 3813 为例）

| 步骤 | 结果 |
|---|---|
| `GET https://vlscppe.microsoft.com/tags?org_id=y6jn8c31&session_id=<uuid>` | 200，762 B（`<title>empty</title>`） |
| `GET https://ov-df.microsoft.com/mdt.js?instanceId=560dc9f3-1aa5-4a2f-b63c-9e18f8d0e175&PageId=si&session_id=<uuid>` | 200，998 B；样本 `w=8DF5A1514FFF512`、`rticks="+1797275070303`；另一 session `w=8DF5A1542204648`、`rticks="+1797275146012`。`parse_mdt` 的 `[?&]w=([0-9A-F]+)` 与 `rticks="\+?(\d+)` 规则均可提取（与 Fido 当前正则一致） |
| `GET https://ov-df.microsoft.com/?session_id=<uuid>&CustomerId=...&PageId=si&w=...&mdt=<ms>&rticks=...` | 200，23,313 B |
| `getskuinformationbyproductedition?...&productEditionId=3813...` | 200，8,018 B；38 个 SKU；首项 `Windows 11 Client - Build 26300.9457 Arabic`；简体中文 `Id=27157`（`Language="Chinese (Simplified)"`、`LocalizedLanguage="Chinese Simplified"`）；English `Id=27160` |
| `GetProductDownloadLinksBySku?...&SKU=27157...` | 200，1,023 B；1 个 option：`DownloadType=1`，`/dbazure/Windows11_Client_x64_zh-cn_26300_9457.iso`；`DownloadExpirationDatetime=2026-12-15T19:05:57Z`（链接 `P1=1797361557` 即此时刻；距签发约 **24h**） |

### 1.3 三个 PRODUCTS 的返回与架构

| edition_id | 返回 SKU 示例 | 链接（使用 `Locale=en-US`，简体中文 SKU） | 架构字段 |
|---|---|---|---|
| **3813** | `Windows 11 Client - Build 26300.9457` | `Windows11_Client_x64_zh-cn_26300_9457.iso` | `DownloadType=1`（x64） |
| **3816** | `Windows 11 ARM 64 26H2 26300.9457` | `Windows11_Client_arm64_zh-cn_26300_9457.iso` | `DownloadType=2`（ARM64） |
| **2618** | `Windows 10`（页面：22H2） | `Win10_22H2_Chinese_Simplified_x32v1.iso`（type 0）与 `..._x64v1.iso`（type 1） | 同时返回 0 与 1 |
| 3321（对照，旧 25H2） | `Windows 11`（25H2） | `Win11_25H2_Chinese_Simplified_x64_v2.iso`（type 1） | 旧 edition ID 仍可用 |

- 用程序实际使用的 `Referer: .../windows11` 请求 **2618**，同样成功返回 38 个 SKU 与 x86/x64 两条链接 → **Referer 不要求与 Win10 页面匹配**（与 Fido 始终用 windows11 Referer 一致）。
- 3816 的 `getsku` 返回 38 个语言，简体中文 `Id=27198`。
- `GetProductDownloadLinksBySku` 在对 3813 英文 SKU（27160）用**新 session** 单独取链时，因当时已触发风控返回 `SentinelReject`，未取得英文直链；英文 *语言列表* 已确认存在。

### 1.4 直链（CDN）行为

- `HEAD`（不带 Referer）→ **200**；`Content-Length: 9112440832`（约 8.49 GiB）；`Accept-Ranges: bytes`；`ETag: "0x5210...E56"`；`Last-Modified: Tue, 29 Sep 2026 23:11:04 GMT`；`Content-Disposition: attachment; filename=Windows11_Client_x64_zh-cn_26300_9457.iso`；无 `Location`（无重定向）。
- `Range: bytes=0-0` → **206**，`Content-Length: 1`，`Content-Range: bytes 0-0/9112440832`。
- `Range: bytes=100-199` → **206**，`Content-Length: 100`，`Content-Range: bytes 100-199/9112440832`。
- `Range: bytes=99999999999-`（越界）→ **416**，`Content-Type: application/octet-stream`、`Content-Length: 0`，**没有 `Content-Range` 头**（此项直接导致 D-04）。
- 带 Referer 的 206 请求正常；`HEAD` 不带 Referer 也返回 200 → 至少 HEAD 不强制 Referer。

### 1.5 错误响应形态（HTTP 均 200，错误在 JSON 中）

| 触发 | 响应 |
|---|---|
| 非法 edition（`productEditionId=999999`） | `{"Errors":[{"Key":"ErrorSettings.UnsupportedProduct","Value":"No Skus in the SKU response.","Type":9}]}` |
| 非法 SKU（`SKU=99999999`） | `{"Errors":[{"Key":"ErrorSettings.GenericError","Value":"DomainContext.GetSkuBySkuIdLocale no results","Type":15}]}` |
| 风控触发（约 40 次请求后，`GetProductDownloadLinksBySku`） | `{"Errors":[{"Key":"ErrorSettings.SentinelReject","Value":"Sentinel marked this request as rejected.","Type":8}]}` |

### 1.6 其他实测观察

- **未做白名单的随机 session** 当时也能拿到 3813 的语言列表（38 个）；另用未做白名单的随机 GUID 取 27157 直链也成功过一次。说明当前“白名单”校验并非硬性门槛（可能按 IP/行为风控），但 Fido v1.68 的恢复正是依赖补上该握手，**不应据此删除**。
- 同一 session 先成功取过简体中文（27157）直链后，再取英文 SKU（27160）返回 **0 个 `ProductDownloadOptions`**（未捕获 Errors；随后新 session 即触发 `SentinelReject`，无法完全区分是“session/SKU 绑定”还是风控）→ 见 D-08。
- `Locale=zh-CN`：3813 返回 **37** 个 SKU（`en-US` 为 38），`LocalizedLanguage` 为中文（如 `简体中文`），但简体中文项的 `LocalizedProductDisplayName` 为空；`Locale` 固定 `en-US` 时语言下拉显示英文名 → 见 D-16。
- `w`/`rticks` 每次 session 会变化，`parse_mdt` 按动态值解析正常。
- 风控触发时，同一 session 的 `getsku` 此前已成功、仅 `GetProductDownloadLinksBySku` 被拒；这与“链接签发步骤是 Sentinel 主要目标”一致。

### 1.7 微软官方哈希表（页面公布，非 API）

Win11 x64 页面 38 行，与 38 个语言一一对应；ARM64 页面另有 38 行（同语言哈希不同）：

| 语言（页面标签） | 哈希（SHA-256） |
|---|---|
| English 64-bit（x64） | `BD4307DF32BC8AF33B39CCECB1174AEB345386630F89A2B86C7A4E36B55EA650` |
| Chinese Simplified 64-bit（x64） | `B795B52D598BF8FDEA5975844731F4A50C5713876CEFC513884354272B023AF0` |
| Chinese Simplified 64-bit（ARM64） | `CD573DF724862300895D0F5D0836E663756D22CC4E964C752EFDC05B4FC09E8B` |

- x64 English 的 `BD43...` 与 2026-09-30 发布的 26H2 x64 English 记录一致（[millcotw](https://millcotw.blogspot.com/2026/09/windows-11-consumer-editions-version.html)）；x64 简体中文 `B795...` 与 26H2 发布资料一致（[知乎 26H2 文章](https://zhuanlan.zhihu.com/p/2090197198566843467)，访问受限，仅作旁证）；ARM64 简体中文 `CD57...` 来自 ARM64 页面。
- 页面标签与 API `Language` 的映射有 3 个特例：`English (United Kingdom)` ↔ `English International 64-bit`；`Chinese (Simplified)` ↔ `Chinese Simplified 64-bit`；`Chinese (Traditional)` ↔ `Chinese Traditional 64-bit`（其余语言 = 原语言名 + ` 64-bit`，`English` ↔ `English 64-bit`）。Windows 10 ISO 页面**没有**哈希表。

---

## 2. 确认无误项

> 以下项经代码审阅与/或 2026-12-15 只读实测确认成立；括号内为对应代码位置与备注。

1. **端点与参数与当前页面一致**（`download.rs:205-211, 247-251`）
   - 页面 JS 当前构造的 URL 为 `.../api/<action>?profile=606624d44113&ProductEditionId=...&SKU=...&friendlyFileName=...&Locale=...&sessionID=...`；RBoot 的 `productEditionId` 小写、`SKU=undefined`、`friendlyFileName=undefined`、`Locale=en-US`、`sessionID=<uuid>` 与实测均被服务端接受（大小写不敏感）；`profile`、`org_id`、`instanceId` 与 Fido v1.72 相同。
   - `Referer` 固定 `https://www.microsoft.com/software-download/windows11`；实测对 2618（Win10）也成功，与 Fido 的固定 Referer 一致。
2. **反滥用握手与解析正确**（`download.rs:137-184`）
   - 顺序：`vlscppe.microsoft.com/tags` → `ov-df.microsoft.com/mdt.js`（取 `w`、`rticks`）→ `ov-df.microsoft.com/?...&w=&mdt=&rticks=`；与 Fido v1.72 的 `Get-Windows-Languages` 流程一致。
   - 当前 mdt.js 样本可被 `parse_mdt` 正确解析；`w` 为 15 位大写十六进制、`rticks` 带 `+` 前缀；解析规则与 Fido 的正则等价。`mdt` 使用当前毫秒时间戳，正确。
   - 当前页面 JS 的 `session.init` 只加载 mdt.js，且 `PageId=si` 大小写与页面 `pageId=si` 不同，但实测 `PageId=si` 可用；`vlscppe/tags` 是页面当前未显式调用、Fido 仍在调用的步骤，保留无害。
3. **`PRODUCTS` 当前正确且架构映射正确**（`download.rs:58-63, 31-39`）
   - 3813/3816 当前分别解析为 Win11 26H2 x64/ARM64（Build 26300.9457）；2618 解析为 Win10 22H2，且同时提供 x86（type 0）与 x64（type 1）；与 Fido v1.72 的 26H2 表（3813/3816）及 Win10 表（2618）一致。
   - `DownloadType` 0/1/2 与 x86/x64/ARM64 的映射由实测链接文件名、Fido `Get-Arch-From-Type` 与页面 `setDownloadTypeText`（0=32-bit、1=64-bit）共同确认。
   - 当前 `PRODUCTS` 四个条目在实测中均能拿到对应架构链接（简体中文），`pipeline.rs:71-75` 的 `find(arch)` 命中正确。
4. **语言列表与默认语言正确**（`download.rs:229-242, 270-278`；`app.rs:436-449`）
   - 3813/3816/2618 均返回 38 种语言；简体中文 `Chinese (Simplified)`、`English` 精确项均存在；`default_language_index` 优先“Chinese + Simplified”，其次精确 `English`，实测会选中简体中文（3813 的 SKU 27157）；`LocalizedLanguage`（如 `Chinese Simplified`）用于展示，正确。
   - 语言列表按当前 `product_index` 的 `edition_id` 请求；切换产品时重新加载并重置选择，`lang_generation` 丢弃过期结果，避免旧列表错配。
5. **直链解析与正常路径架构选择正确**（`download.rs:247-267`；`pipeline.rs:68-75`）
   - 读取 `ProductDownloadOptions[].Uri` 与 `DownloadType`；`Uri` 为 `https://software.download.prss.microsoft.com/dbazure/...`；当前所有测试链接均无重定向、直接可用。
   - 2618 单 SKU 返回两条 option，`find(arch)` 正确区分 x86/x64；3813/3816 各一条且类型正确。
6. **把 `Uri` 当“直接下载地址”是可行的**（实测）
   - `HEAD` 返回 200、`Content-Length` 存在、`Accept-Ranges: bytes`；`Range` 请求返回 206 且 `Content-Range` 起点正确；`Content-Disposition` 文件名与 URL 路径末段一致；没有需要额外鉴权/Cookie 的前置请求。
7. **断点续传的正常路径正确**（`download.rs:367-422, 447-452`）
   - 仅当 `.part` 存在且 >0 才发送 `Range: bytes=<existing>-`；只有 `206` 且 `Content-Range` 起点 == `existing` 才进入续写分支（`download.rs:399-404`）；服务器忽略 Range 返回 200 时会重新建文件（`resuming=false`），逻辑正确。
   - 续写前用 `hash_existing` 对已有 `.part` 重算 SHA-256（含取消/进度）；非续写新建哈希；下载过程中边写边算；最终 `total > 0 && done != total` 做长度校验；完成后先删旧最终文件再 `rename`；`.part` 在取消/失败时保留，可重试续传。
   - `416` 分支已实现“`.part` 已完整→重命名”的意图（详见 D-04：当前 CDN 缺 `Content-Range` 导致该路径失效）。
8. **磁盘空间检查合理**（`download.rs:306-312, 406-412`）
   - `GetDiskFreeSpaceExW` 取目标目录所在卷可用空间；续传时 `need=content_len`（仅剩余需写字节），非续传为完整大小；预留 256 MiB 余量；在创建/截断 `.part` 前检查；目录不存在时会先 `create_dir_all`。
9. **SHA-256 计算/比对正确**（`download.rs:328-351, 455-474`；`pipeline.rs:96-116`；`app/common.rs:227-235`）
   - 在线下载流式计算；续传重算已有部分；本地 ISO 用 `sha256_file` 按需计算；期望哈希经去空白/小写归一化并校验 64 位十六进制；比对在开始写 U 盘前完成；不匹配会中止并给出期望/实际值（但显示被截断，见 D-11）。
10. **取消与任务边界基本正确**（`download.rs:339-341, 427-431`；`pipeline.rs:34-58`；`app.rs:400-420`）
    - 取消标志在下载读循环、已有部分哈希、本地哈希中均被检查；取消后不执行 `writer::run`（`pipeline.rs:37-40`）；worker 用 `catch_unwind` 兜底，panic 时也会给出结果，避免 UI 卡死；任务期间 `busy()` 阻止切页/切源/关闭窗口/重扫磁盘。
11. **UI 语言加载状态机基本正确**（`app.rs:421-458`；`common.rs:91-159, 195-225`）
    - `lang_generation` 防竞态；加载中 `image_missing` 阻止开始；失败时面板显示错误与“重试”；`build_source` 再次校验 `LangLoad::Ready` 与所选语言；产品切换重置 `lang_select`；`lang_index` 在 Ready 后按默认语言设置。
12. **当前风控错误能被识别（部分正确）**（`download.rs:186-203`）
    - 当前 `SentinelReject` 为 `Type: 8`、`Value` 含 `Sentinel`；`check_api_errors` 的 `msg.contains("Sentinel")` 分支会返回反滥用提示，实测文案正确（注意 `Type==9` 分支存在误报，见 D-01）。
13. **文件名与路径安全的基本面正确**（`download.rs:282-304`；单测 `download.rs:487-503`）
    - 当前真实文件名（`Windows11_Client_x64_zh-cn_26300_9457.iso`、`Win10_22H2_Chinese_Simplified_x64v1.iso` 等）均通过白名单字符集、长度 ≤120、非点开头、`.iso` 结尾；路径穿越/反斜杠/冒号/隐藏文件/`CON.iso` 用例有单测；最终路径由 `dest_dir.join(name)` 生成，没有把 URL 查询串带入文件名。
    - 正常日志 `官方直链：{url without query}` 已剥离签名查询串（`pipeline.rs:76`）。
14. **直链有效期与过期处理**（`download.rs:390-392`；实测）
    - 链接约 24h 有效；初始请求遇到 403/410 会给出“直链已过期或被拒绝，请返回重新开始”的提示；每次开始任务都会重新 `fetch_links`，不是把旧链接长期缓存。
15. **TLS 与证书校验**（`download.rs:85-92`）
    - 使用 `native_tls::TlsConnector::new()`（Windows 上走 Schannel/系统信任库）默认校验服务端证书与主机名，未提供“跳过证书校验”选项；`check_download_url` 只接受 `https://`；`ureq` 仅启用 `native-tls`。未做证书固定（消费级 ISO 下载通常不必要）；企业 TLS 拦截/自定义根证书需实机验证（§4.2-14）。
16. **超时与重定向配置基本合理**（`download.rs:90-92`）
    - `timeout_connect(20s)`、`timeout_read(60s)`、`redirects(5)`；下载不设总超时（适合 9GB 文件）；读取超时同时限定了网络卡死时的取消延迟（见 D-09/D-12）；重定向目标未复验的风险见 D-02。

---

## 3. 问题清单

### 3.1 总览

| ID | 级别 | 置信度 | 位置 | 问题摘要 |
|---|---|---|---|---|
| D-01 | 中 | 高 | `src/download.rs:186-203, 213-243` | `Type==9` 一律判为 715-123130 滥用；实测 `UnsupportedProduct` 也是 Type 9，版本失效被误报为网络滥用并重试 3 次 |
| D-02 | 中 | 高 | `src/download.rs:296-304, 85-102` | 域名白名单可被 userinfo/反斜杠绕过；重定向目标不复验；`.azureedge.net` 过宽 |
| D-03 | 中 | 高（代码）/低（现场） | `src/download.rs:395-404, 414-422, 447-451` | 非预期 206（起点不符/缺 `Content-Range`）被当作“从零完整下载”，可把部分/错位文件改名成正式 ISO；缺 `Content-Length` 时长度校验被跳过 |
| D-04 | 中 | 高 | `src/download.rs:374-389` | 当前 CDN 的 416 响应没有 `Content-Range`，完整 `.part` 无法被识别，反被删除重下 |
| D-05 | 低 | 高 | `src/download.rs:443-451` | `flush()/sync_all()` 错误被 `.ok()` 吞掉后仍 rename 并报告成功 |
| D-06 | 低（改进） | 高 | `src/pipeline.rs:96-116`；`README.md:110-111` | 微软页面已按语言公布 SHA-256，程序未自动抓取/比对；默认完整性仅靠 HTTPS + Content-Length |
| D-07 | 中（可用性风险） | 高 | 整体 `src/download.rs:166-267`；`README.md:110` | 2026 年微软反滥用（Sentinel）主动限制；实测约 40 次请求后触发；VPN/代理被过滤；接口非公开、随时可变 |
| D-08 | 低 | 低 | `src/app.rs:421-458`；`src/app/common.rs:203-225`；`src/pipeline.rs:68-70` | session 在语言加载时创建并长期复用；换语言/长时间后取链可能因 session-SKU 绑定返回空 options（未完全验证） |
| D-09 | 低 | 高 | `src/download.rs:213-243, 247-267`；`src/app.rs:421-458` | 语言接口 3 次固定 2s 重试（含 Sentinel/Type 9）、链接接口 0 次；无 Retry-After/退避；API 请求不可取消，语言加载不可取消 |
| D-10 | 低 | 高 | `src/pipeline.rs:78-89`；`src/download.rs:332-350, 414-418` | 续传时先显示 100% 再回跳；速度基准包含哈希阶段，显示失真 |
| D-11 | 低 | 高 | `src/app/common.rs:354-368`；`src/pipeline.rs:113`；`src/app/boot.rs:166`；`src/app/reinstall.rs:619` | 失败横幅 `max_h(36px)+overflow_hidden` 截断长错误（含 SHA 期望/实际值、风控长文） |
| D-12 | 低 | 高 | `src/pipeline.rs:36-57`；`src/app/common.rs:430-436`；`src/download.rs:427-431` | 取消被显示为“制作失败”；取消不能打断 API 请求，阻塞读最长 60s；取消后无“继续”入口（需重走确认） |
| D-13 | 低 | 高 | `src/download.rs:93-100`；`Cargo.toml:34` | 仅支持环境变量代理；不读 Windows 系统代理/NO_PROXY；`ALL_PROXY=socks5://` 被接受但 `socks-proxy` feature 未启用，导致全部请求失败 |
| D-14 | 低 | 高 | `src/download.rs:58-63`；`src/app.rs:264-276`；`README.md:38,110` | `Windows 11 (最新版)` 实际固定 26H2，ID 按版本变化；缺 25H2/中国版/Win10 Home China；Win10 EOL 无提示；API 返回的 Build 未展示 |
| D-15 | 低 | 高 | `src/download.rs:282-293, 362-367, 420, 450-451`；`main.rs` | 无单实例/目标锁；已有最终 ISO 不检测复用；失败哈希文件残留；`.part` 孤儿；FAT32 4GB 限制未预检；保留名清单不全 |
| D-16 | 低 | 高 | `src/download.rs:22, 209-211, 240-241`；`src/app/common.rs:195-201, 238-243` | `Locale` 固定 en-US → 中文界面语言名是英文；`LangLoad::Failed` 仍显示“正在等待微软返回可用语言”；摘要缺架构/语言/Build |
| D-17 | 低 | 高 | `src/download.rs:121-126, 372-393`；`src/pipeline.rs:54` | `http_err` 直接格式化 ureq `Transport`；其 `Display` 含完整 URL（含 24h 签名参数），可能进入 UI 错误与任务日志 |
| D-18 | 低 | 高 | `src/pipeline.rs:71-75` | 找不到匹配架构时静默回退到 `links.first()`；未来版本表/接口变化时可能下载错误架构并沿用用户所选标签 |

> 级别按“影响 × 可能性”综合（本报告只出现 中=Medium、低=Low，未发现 High/Critical）；统计：**中 5 项、低 13 项**。D-07 虽非本地代码缺陷，但会直接决定核心功能是否可用，单列并给“中（可用性风险）”。D-08 置信度低、需实机验证。

---

### 3.2 详细说明

#### D-01（中 / 置信度高）Type 9 被一律当作 715-123130 滥用，真实错误被吞

- **位置**：`src/download.rs:186-203`（`check_api_errors`）；调用点 `src/download.rs:225-228`（语言接口）、`src/download.rs:254`（链接接口）；重试 `src/download.rs:213-243`。
- **问题**：
  - 代码：`if first.get("Type").and_then(|t| t.as_i64()) == Some(9) { return Err("...代码 715-123130...当前网络环境...滥用...") }`。
  - 实测（2026-12-15）：非法 edition `999999` 返回 `{"Errors":[{"Key":"ErrorSettings.UnsupportedProduct","Value":"No Skus in the SKU response.","Type":9}]}`；真正触发风控时返回的是 `{"Key":"ErrorSettings.SentinelReject","Value":"Sentinel marked this request as rejected.","Type":8}`。
  - 当前页面 JS 的错误处理按 **`Key`** 区分：`ErrorSettings.SentinelReject` → 显示 715-123130 文案；`ErrorSettings.GenericError` → 通用错误；其他 → 通用错误 + `Value`（`UnsupportedProduct` 属于此类）。代码完全忽略 `Key`。
  - 该函数同时用于 `fetch_languages`，而 `fetch_languages` 对 `check_api_errors` 返回的错误会重试 3 次（间隔 2s），所以一个版本 ID 失效会变成 3 次请求 + “你的网络被判定为滥用”。
  - 对照 Fido v1.72：Fido 只在 `Get-Windows-Download-Links` 分支把 `Type -eq 9` 映射为 715 文案；`getskuinformationbyproductedition` 分支直接抛出 `$r.Errors[0].Value`。RBoot 把该规则套用于语言接口，偏离了 Fido 的处理。
- **影响**：
  - edition ID 随版本退役/调整（见 D-14）或出现 `UnsupportedProduct` 时，用户被引导去“更换网络/VPN”，无法知道是版本表过期；即使换网络也永远失败。
  - 3 次重试额外消耗请求配额，风控环境下可能加重限流。
  - 真实错误 `Value` 被隐藏，排障困难；日志中只有误导性的反滥用文案。
- **证据**：
  - 2026-12-15 实测：`https://www.microsoft.com/software-download-connector/api/getskuinformationbyproductedition`（非法 edition 响应，见 §1.5）；`GetProductDownloadLinksBySku` 的 `SentinelReject` 样本。
  - [Microsoft Windows 11 下载页](https://www.microsoft.com/en-us/software-download/windows11) 当前 JS（`formatMessage` 按 `Key` 分支、`msg-01` 含 715-123130）。
  - [Fido v1.72](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)（语言分支 `throw $r.Errors[0].Value`；链接分支 `Type -eq 9` → 715 文案）。
- **修复建议**：
  1. 优先按 `Key` 分类：`ErrorSettings.SentinelReject` → 反滥用/715-123130；`ErrorSettings.UnsupportedProduct` → “微软未返回可用 SKU，`ProductEditionId` 可能已更新/下线，请更新 PRODUCTS 或改用本地 ISO”；`ErrorSettings.GenericError` → 显示 `Value`；其他 → `Value` + `Key`。
  2. `Type == 9` 仅作为兜底（且最好只用于链接接口），不要再无条件覆盖 `Value`。
  3. `fetch_languages` 对 `UnsupportedProduct` 不重试；只对传输错误/5xx 做有限重试。
  4. 为三种真实响应加单元测试夹具（见 §1.5）。

#### D-02（中 / 置信度高）URL 域名白名单可按 URL 语法绕过；重定向不复验；allowlist 过宽

- **位置**：`src/download.rs:296-304`（`check_download_url`）；`src/download.rs:360`（调用）；`src/download.rs:85-92`（`redirects(5)`）；`src/download.rs:299`（`ends_with(".azureedge.net")`）。
- **问题**：
  1. host 提取是字符串切分：`rest.split(['/', '?', '#']).next().split(':').next()`，不是按 URL 语法解析。
     - `https://software.download.prss.microsoft.com:443@evil.com/a.iso`：程序取到 `software.download.prss.microsoft.com`（冒号前），判定“官方”；而 WHATWG/rust-url 解析出的实际 host 是 `evil.com`（userinfo 为 `software.download.prss.microsoft.com:443`）。已用 WHATWG URL 解析器验证。
     - `https://evil.com\.microsoft.com/a.iso` 一类反斜杠写法也会通过字符串 `ends_with(".microsoft.com")`，而 WHATWG 解析会把它规范化为 `evil.com` 主机；是否可利用取决于 rust-url 2.5.9（ureq 2.12.1 使用）对反斜杠的处理，userinfo 冒号一例不依赖该细节。
  2. `ureq` 配置 `redirects(5)`；`check_download_url` 只校验初始 URL，不校验每一跳 `Location`。若微软链接或中间响应发生 302，下载可落到任意主机。
  3. `.azureedge.net` 是共享 Azure CDN 域名（非微软专属），允许它会使“只从微软官方域名下载”的承诺失效；当前链接均不使用 azureedge。
- **影响**：
  - 白名单是程序在“直链来自 API”之外唯一的下载目标约束。若 API 响应/重定向被篡改（企业 TLS 代理、微软端异常、未来迁移 CDN），可强制从非微软主机下载；由于默认不核对官方 SHA（D-06），用户可能把伪造/被替换的 ISO 写入启动盘。
  - 当前实际链接为 `software.download.prss.microsoft.com`、无重定向，未发现被利用；属防御纵深问题。
- **证据**：
  - 代码：`download.rs:298`、`:299`、`:92`。
  - WHATWG URL 解析（2026-12-15 本机 Node 验证）：`new URL("https://software.download.prss.microsoft.com:443@evil.com/a.iso").host === "evil.com"`；`https://evil.com\.microsoft.com/a.iso` 规范化后 host 为 `evil.com`。规范：[WHATWG URL](https://url.spec.whatwg.org/)。
  - [ureq 2.12.1 `AgentBuilder::redirects`](https://docs.rs/ureq/2.12.1/ureq/struct.AgentBuilder.html)；项目 `Cargo.lock`（ureq 2.12.1、url 2.5.9）。
- **修复建议**：
  1. 解析下载 URL 时使用 `url::Url`（已是 ureq 依赖）：要求 `scheme()=="https"`、`username()==""`、`password().is_none()`、端口为空或 443，`host_str()` **精确等于** `software.download.prss.microsoft.com`（如需未来 CDN，用明确后缀 `.download.prss.microsoft.com`）。
  2. 关闭 ureq 自动重定向（`redirects(0)`），手动跟随并对每一跳重跑上述校验，限制跳数。
  3. 移除 `.azureedge.net`（或单独列出微软实际使用的 CDN 主机）。
  4. 与 D-06 一起补齐官方 SHA-256 校验，使白名单不再是唯一防线。

#### D-03（中 / 置信度高；现场低概率）非预期 206 被当作完整文件接受；缺 `Content-Length` 时长度校验失效

- **位置**：`src/download.rs:395-404`（`resuming` 判定）；`:414-422`（分支与 `total`）；`:447-451`（长度检查与 rename）。
- **问题**：
  - 当 `existing > 0` 并发送 `Range: bytes=<existing>-` 后，若服务器返回 `206` 但 `Content-Range` 起点 ≠ `existing`（或没有 `Content-Range`），`resuming` 为 `false`；代码进入 `else` 分支：`File::create` 截断 `.part`，`hasher` 重置，`done=0`，`total=content_len`（只是该 206 响应体长度）。
  - 若该 206 只覆盖文件的一部分（或从非 0 起点开始），循环会完整读取 `content_len` 字节，`done == total`，长度检查通过，随后把只有这一段内容的 `.part` 改名为正式 ISO 并报告成功。
  - 若 206 从 0 开始且 `content_len == 全文件长度`（服务器忽略 Range 但回了 206），结果文件恰好完整，但会白费已下载部分；真正危险的是“起点既不是 0 也不是 existing”或“部分范围”。
  - 代码没有校验 `Content-Range` 的 `total` 与 `existing + content_len` 一致；`Content-Length` 缺失时 `content_len=0`、`total=0`，长度校验 `if total > 0` 被跳过，磁盘空间检查也被跳过。
  - 注释本身写了“206 必须从我们请求的位置开始，否则文件会错位损坏”，但实现只是把异常响应降级为“从零开始”，并未拒绝。
- **影响**：
  - 在异常 CDN/代理/故障注入场景下可能得到损坏或截断的 ISO，且应用显示“下载完成”；只有用户填写了期望 SHA-256 才能发现。
  - 当前 Microsoft CDN 表现正常（起点正确、`Content-Length` 齐全），因此现场概率低；但状态机不满足“拒绝不可信响应”的 fail-closed 原则。
- **证据**：
  - 代码：`download.rs:399-404`（只检查 start）、`:421`（`total = content_len`）、`:447`（`if total > 0`）。
  - 2026-12-15 直链实测：`Range: bytes=100-199` → `206`、`Content-Range: bytes 100-199/9112440832`，说明正常响应符合预期；异常响应需代理/故障注入才能复现（见 §4）。
- **修复建议**：
  1. `status == 206` 时要求 `existing > 0 && Content-Range.start == existing && Content-Range.total == existing + content_len`；不满足则报错（或丢弃并重新发起**不带 Range** 的 GET，且仅接受 200）。
  2. `Content-Length` 缺失时：从 `Content-Range` 的 total 推导；两者都缺失则报错（至少不要静默跳过长度校验）。
  3. 记录并校验远端总长（可写入 `.part.meta`），跨运行比对，防止远端文件更换后错误续传。

#### D-04（中 / 置信度高）416 响应无 `Content-Range`，当前 CDN 上“完整 `.part` 恢复”路径失效

- **位置**：`src/download.rs:374-389`。
- **问题**：
  - 416 分支通过 `Content-Range: bytes */TOTAL` 且 `total == existing && existing > 0` 判断“其实已下载完成，只差改名”。
  - 2026-12-15 实测 `Range: bytes=99999999999-` 的 416 响应头：`HTTP/1.1 416 Requested Range Not Satisfiable`、`Content-Type: application/octet-stream`、`Content-Length: 0`、`ETag`、`Last-Modified`，**没有 `Content-Range`**（HEAD 同样没有）。
  - 因此 `complete` 恒为 `false`，代码会 `remove_file(part_path)` 并重新完整下载。
- **影响**：
  - 当 `.part` 恰好达到远端总长但尚未改名时（例如：下载最后一块后、下一次循环检查 cancel 前用户点了取消；写入/校验过程中进程崩溃；磁盘错误恢复），下次会删除完整的 ~9 GB `.part`，从头重下。不产生损坏，但浪费巨大带宽/时间，且增加触发 Sentinel 的机会。
  - 若 `.part` 大于远端总长，删除重下是正确行为；问题只在“恰好等于”。
- **证据**：
  - 2026-12-15 实测 416 完整响应头（见 §1.4）；代码 `download.rs:374-389`。
  - 当前 CDN 响应带 `ETag`、`Last-Modified`，API 返回 `DownloadExpirationDatetime`，表明可用 `HEAD`/元数据判断完整与是否被替换。
- **修复建议**：
  1. 416 且无 `Content-Range` 时，先发 `HEAD`（或使用保存的元数据）获取 `Content-Length`；若等于 `.part` 长度，则 `hash_existing` + rename；否则再删除重下。
  2. 下载开始时把 `ETag`/`Last-Modified`/预期总长写入 `.part.meta`（或 sidecar），416 时优先比对；同时可防远端文件更换后错误续传。
  3. 注意：当前 416 响应有 `ETag`，但 `.part` 的 ETag 不匹配也应视为远端已变，应重下。

#### D-05（低 / 置信度高）`flush()/sync_all()` 错误被忽略，随后仍 rename 并报告成功

- **位置**：`src/download.rs:443-451`。
- **问题**：`file.flush().ok(); file.sync_all().ok(); drop(file); ... rename(...)`。`File::flush` 对无缓冲文件基本无操作；真正刷盘的是 `sync_all`（Windows 上为 `FlushFileBuffers`）。其错误被 `.ok()` 丢弃。
- **影响**：磁盘满（延迟分配）、可移动介质拔出/写保护、坏道等导致刷盘失败时，应用可能已读取完所有字节并 `done == total`，但数据未可靠落盘；随后 rename 并报告“下载完成”。若未填写期望哈希，用户不会发现。256 MiB 余量降低但未消除该风险。
- **证据**：代码 `download.rs:443-451`；[Rust `File::sync_all`](https://doc.rust-lang.org/std/fs/struct.File.html#method.sync_all)（错误应被检查）；`WriteFile` 成功不等于已落盘。
- **修复建议**：`flush`/`sync_all` 失败时返回错误、保留 `.part`、不要 rename；必要时失败后重新 `hash_existing` 校验/或提示重试；把同步失败写入日志。

#### D-06（低 / 改进 / 置信度高）微软页面已公布每语言 SHA-256，程序未自动抓取比对

- **位置**：`src/pipeline.rs:96-116`；`src/download.rs:353-453`；`README.md:110-111`。
- **问题**：
  - 在线下载只计算并显示 SHA-256；只有用户手工填写 64 位期望哈希时才比对。Windows 11 下载页（x64 与 ARM64 各 38 行）已公布每个语言的 SHA-256 表（§1.7）；页面 JS 不提供 API，但 HTML 表格可解析。
  - `README.md:111` 说“微软不公布 ISO 的 SHA-256 接口……如需比对请填写官网公布的哈希”：严格说“无 API”成立，但未说明页面有完整哈希表、也未提供一键填入/自动核对；用户容易忽略。
  - Windows 10 ISO 页面没有哈希表；若做自动校验，只能覆盖 Win11。
- **影响**：在未手填哈希时（默认），完整性只依赖 TLS + `Content-Length`；长度相同不能防内容替换。对“官方原版镜像”这一卖点，自动核对官方哈希是明显的纵深增强。
- **证据**：
  - [Windows 11 x64 页面](https://www.microsoft.com/en-us/software-download/windows11)（38 行哈希；English 64-bit `BD43...`、Chinese Simplified 64-bit `B795...`）。
  - [Windows 11 Arm64 页面](https://www.microsoft.com/en-us/software-download/windows11arm64)（Chinese Simplified 64-bit `CD57...`）。
  - 26H2 发布记录：[millcotw 2026-09-30](https://millcotw.blogspot.com/2026/09/windows-11-consumer-editions-version.html)（English x64 `BD43...`）；[知乎 26H2](https://zhuanlan.zhihu.com/p/2090197198566843467)（简体中文 `B795...`，访问受限仅旁证）。
  - 注意：未下载 9 GB ISO 验证直链文件实际哈希；仅确认页面表与 26H2 发布记录一致。
- **修复建议**：
  1. 在线下载 Win11 时，可选抓取对应架构页面，解析 `Hash values for the ISO files for Each Language` 表；按语言映射（`English (United Kingdom)`→`English International 64-bit`、`Chinese (Simplified)`→`Chinese Simplified 64-bit`、`Chinese (Traditional)`→`Chinese Traditional 64-bit`、`English`→`English 64-bit`、其他 `语言 + " 64-bit"`）。
  2. 下载完成后自动比对；失败时保留文件、提示期望/实际哈希（与 D-11 一起处理显示）；成功后显示“已通过微软官方 SHA-256 校验”。
  3. 页面无哈希的 Win10 保持可选手填；README 更新说明“无 API，但页面有哈希表”，并给链接。
  4. 抓取失败/页面改版时降级为仅显示，不要阻断下载；但必须明确告知“未自动校验”。

#### D-07（中 / 可用性风险 / 置信度高）2026 年反滥用封堵：接口“能用但不稳定”

- **位置**：整体 `src/download.rs:166-267`；`README.md:110`；`src/download.rs:213-243`（重试）。
- **事实与证据**：
  1. **2026-02 封堵与修复**：[Fido issue #106](https://github.com/pbatard/Fido/issues/106)（评论 2026-02-13）报告微软开始阻止 Fido 取链；作者称微软可能检测该开源脚本；[IT之家 2026-02-14](https://m.ithome.com/html/921873.htm) 报道用户收到 715-123130、Fido 无法下载。随后 [Fido v1.68（2026-02-16）](https://github.com/pbatard/Fido/releases/tag/v1.68) 发布说明：“Add workaround for latest Microsoft download restrictions”，并强调 **VPN 仍会被激进过滤**（无论脚本还是官方页面）。作者在 issue 中表示，补上新的 `ov-df.microsoft.com` 握手后在非 VPN IP 上可恢复取链（仍偶有 SKU 错误）。
  2. **RBoot 的流程与当前 Fido 一致**：`vlscppe` → `mdt.js` → `ov-df` → `getsku` → `links`；见 `download.rs:166-184` 与 [Fido v1.72](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)。这说明 RBoot 的反滥用握手不是多余代码，而是当前必需/推荐做法。
  3. **版本时间线**：Fido [v1.70（2026-09-30）](https://github.com/pbatard/Fido/releases/tag/v1.70) 加 25H2 v2；[v1.71（2026-09-30）](https://github.com/pbatard/Fido/releases/tag/v1.71) 加 26H2；[v1.72（2026-11-03）](https://github.com/pbatard/Fido/releases/tag/v1.72) 为当前最新（来源：[releases.atom](https://github.com/pbatard/Fido/releases.atom)）。
  4. **第三方 spike**：[BridgeVM 2026-08-17](https://raw.githubusercontent.com/Ketchio-dev/bridgevm/main/docs/windows-arm/iso-download-spike-20260817.md) 记录其纯 curl 流程在 `GetProductDownloadLinksBySku` 收到 `SentinelReject` 并判定不可行；但其列出的 4 步为“页面 → vlscppe → getsku → links”，**未列出 mdt.js/ov-df 握手**，因此不能据此认定“ov-df 无效”；这与 Fido v1.68 的结论并不矛盾，只能说明“不做完整握手会被拒”。
  5. **本次实测**：前几个 session 的语言列表、链接、直链 206/416 均正常；累计约 40 次 API 请求/8 个 session 后，`GetProductDownloadLinksBySku` 收到 `SentinelReject`（Type 8，Value “Sentinel marked this request as rejected.”，即 715-123130）。同一 session 中 `getsku` 已成功、仅 links 被拒。触发后未继续大量尝试。
  6. **未做白名单的随机 session 当时也能成功**（§1.6）→ 当前校验不是硬性门槛，风控按 IP/行为动态判定；这说明“有握手 ≠ 不会被封”，“无握手 ≠ 必然失败”。
- **影响**：
  - 在线下载在部分网络（VPN/代理/共享出口/高频）下会失败；用户可能反复点击重试，进一步延长封禁。
  - 接口无公开 SLA，微软可随时调整 `ov-df`/`mdt.js`/`w`/`rticks`/错误结构；应用层无法保证“2026 年可用”长期成立。
- **修复/产品建议**：
  1. 把本地 ISO 作为**主路径**，在线下载定位为 best-effort；在失败提示中直接引导“改用本地 ISO 或微软官方下载页”，而不是建议更换网络后反复重试。
  2. 对 `SentinelReject` **不要自动重试**（尤其 `fetch_languages` 的 3 次重试）；可给“我已经等待/更换网络，重试”用户手动按钮。`fetch_links` 目前无重试，方向正确。
  3. 减少请求数：缓存每个 edition 的语言列表；同一 edition 的 x64/x86（2618）共用；切换产品不要立刻重复请求；页面切换不重复加载（当前已按 Idle 控制）。
  4. 保留 `vlscppe`+`ov-df` 握手，不因“随机 session 可用”而删除；把当前 `mdt.js` 响应做成回归夹具（`w` 接受大小写十六进制），失败时记录脱敏原始响应。
  5. 按 Fido 的维护节奏定期核对版本表（见 D-14）；不要在 README 承诺稳定可用（当前表述“可能被拒绝”是准确的，可补充“2026-02 起微软主动封堵第三方脚本”）。
  6. **合规**：不建议引入浏览器指纹伪造/验证码绕过等规避手段；保持官方端点、低频率、明示用户。

#### D-08（低 / 置信度低）session 在语言加载时创建并长期复用，换语言/重试时可能不匹配

- **位置**：`src/app.rs:421-458`（`fetch_languages` 返回的 `LangList.session` 保存在 `LangLoad::Ready`）；`src/app/common.rs:203-225`（`build_source` 取 session）；`src/pipeline.rs:68-70`；`src/download.rs:247-267`。
- **问题**：
  - session 在用户首次打开“在线下载”/切换产品时生成，之后只要 `lang_state` 还是 `Ready` 就一直复用；失败/取消后重试、或很久以后再下载，仍用旧 session 请求 `GetProductDownloadLinksBySku`。
  - Fido 源码注释：“Can't reuse the same sessionId for x64 and ARM64. The Microsoft servers are purposefully designed to ever process one specific download request that matches the last SKUs retrieved.” Fido 为每个 edition 单独建 session 并只取一次链。
  - 本次观察：同一 session 先成功取过 27157（CN）直链，再取 27160（English）返回 **0 个 `ProductDownloadOptions`**；但当时未捕获该响应体的 `Errors`，且紧接着新 session 触发 `SentinelReject`，无法确定是 session-SKU 绑定还是风控；另一方面，未白名单的随机 session 当时也能取链，说明 session 校验不严格。
- **影响**：若确认存在绑定，则“失败/取消后换语言再开始下载”会得到“微软未返回任何下载链接”，用户需要重新加载语言（或重启应用）才能恢复；不损坏文件。正常“加载语言 → 选语言 → 一次下载”流程不受影响。
- **证据**：`Fido.ps1` 注释与 `Get-Windows-Download-Links`（每个 `Entry` 用对应 `SessionId`，取完即结束）；本次实测（见 §1.6，证据不充分）。
- **修复建议**：
  1. 在 `prepare_iso` 取链前刷新会话（新 GUID + `vlscppe` + `mdt.js` + `ov-df`；若服务端要求与 `getsku` 同 session，则重新 `getsku`）。或至少在“用户更改语言后”重新执行 `load_languages`。
  2. `fetch_links` 返回空 options 时，自动用新 session 重取一次，并提示“正在刷新微软会话”。
  3. 为 session 记录 `edition_id`/`sku`/创建时间；不匹配或超时（例如 >30 分钟）即刷新。
  4. 纳入实机验证（见 §4）。

#### D-09（低 / 置信度高）重试/超时策略不对称且可能加重风控

- **位置**：`src/download.rs:213-243`（语言 3 次、固定 2s、所有错误）；`:247-267`（链接无重试）；`src/download.rs:128-135`（`get_text` 不可取消）；`src/app.rs:421-458`（语言加载无取消）。
- **问题**：
  1. `fetch_languages` 对任意 `check_api_errors` 错误（包括 `SentinelReject`）与所有传输错误重试 3 次，固定 sleep 2s；没有指数退避/抖动；没有区分 4xx/5xx。
  2. `fetch_links` 完全不重试；`fetch_languages` 的 3 次重试与链接步骤的 0 次不一致。
  3. 不处理 `Retry-After`；`http_err` 对 429/503 只显示“服务器返回 HTTP xxx”。
  4. `vlscppe`/`mdt.js`/`ov-df` 三步各自无重试、无取消；`fetch_languages` 的最坏等待约为 3 次白名单 + 3 次 getsku ×（20s connect + 60s read），且 UI 无取消按钮（加载中只显示“正在向微软服务器获取可用语言…”）。
  5. 下载读循环的取消响应受 `timeout_read(60s)` 限制（连接卡住时最多 60s 才看到取消）。
- **影响**：风控时重试可能延长封禁/加剧（与 D-07 叠加）；临时 5xx 时链接步骤没有重试、任务直接失败；网络差时语言加载体验差；用户取消不立即生效。
- **证据**：代码；社区建议 Sentinel 后等待 10–30 分钟（[microsoft-iso-directlink README](https://github.com/caichengjie/microsoft-iso-directlink/blob/main/README.md)）；Fido v1.69（2026-02-27）仅“Add retry on some Windows server queries”。
- **修复建议**：仅对传输错误/5xx 做有限指数退避重试并尊重 `Retry-After`；`SentinelReject`/`UnsupportedProduct` 不重试；链接步骤可加 1 次极短重试或直接提示；给 API 请求传取消令牌；语言加载加取消/超时上限（如 45s）。

#### D-10（低 / 置信度高）续传时进度先 100% 再回跳，速度失真

- **位置**：`src/pipeline.rs:78-89`；`src/download.rs:332-350`（`hash_existing` 回调 `progress(done, total=existing)`）、`:414-418`（`total = existing + content_len`）。
- **问题**：续传开始先 `hash_existing`，`progress` 的 `total` 是 `existing`，UI 进度条从 0→100%；开始接收剩余数据后，`total` 变为 `existing+content_len`，进度立刻掉回 `existing/(existing+content_len)`。同时 `base = base.get_or_insert(done)` 在哈希阶段已固定，之后速度 `(done-base)/elapsed` 把哈希耗时/字节算进去，前几秒速度明显偏低；阶段名仍是“正在下载 Windows ISO”。
- **影响**：用户误以为重新下载/卡住，或对速度产生误判；不影响文件。断点续传是 README 宣传功能，显示准确性影响体验。
- **证据**：代码；本地可复现（需真实 `.part`，本次未下载大文件）。
- **修复建议**：把“校验已有部分”设为独立子阶段（`sh.set("正在校验已下载部分", existing/total)`），哈希回调使用 `existing+content_len` 作为 total；下载开始时重置速度基准；日志记录“从 X 字节续传”。

#### D-11（低 / 置信度高）失败横幅截断长错误，关键哈希/原因不可见

- **位置**：`src/app/common.rs:354-368`（`banner` 文本 `max_h(px(36.))` + `overflow_hidden`）；`src/pipeline.rs:113`（SHA 不匹配多行错误）；`src/app/boot.rs:166`、`src/app/reinstall.rs:619`（`last_result` → banner）。
- **问题**：`banner` 的正文限制最大高度 36px（12px 字号约 2 行）并隐藏溢出。以下下载错误都可能被截断：
  - `SHA-256 校验失败：\n期望 {expected}\n实际 {actual}\n镜像可能已损坏或被篡改。`（4 行，期望/实际哈希在后两行）；
  - 反滥用提示（长段落）；
  - `下载不完整：已收到 X / Y 字节...`、`下载目录所在磁盘空间不足：还需约 X MB，仅剩 Y MB...`（单行可能被宽度截断）。
  - 完整错误只出现在 `%LOCALAPPDATA%\RBoot\logs\job-*.log`（`logging.rs:49-66`），UI 未提示日志路径（状态栏有“日志”按钮）。
- **影响**：用户无法看到实际/期望哈希或完整失败原因，可能误判为网络问题；排障需自行找日志。不影响下载正确性。
- **证据**：代码；`logging.rs:49-66`（日志保存）。
- **修复建议**：banner 允许换行/自适应高度或使用可滚动区域；SHA 不匹配单独弹窗/详情（期望/实际/复制）；错误区显示“日志已保存到 …”与打开按钮；长文本保留完整值。

#### D-12（低 / 置信度高）取消被显示为“制作失败”，且取消响应不及时

- **位置**：`src/pipeline.rs:36-57`（取消返回 `Err`，`run` 记“失败”并 `finish(Err)`）；`src/app/common.rs:430-436`（取消按钮仅置位并 log）；`src/app/boot.rs:166` / `src/app/reinstall.rs:619`（`Some(Err(e))` 显示“制作失败”）；`src/download.rs:427-431`。
- **问题**：
  - 用户主动取消下载 → `download()` 返回 `Err("已取消（已下载部分保留，可稍后继续）")` → `pipeline::run` 记录“失败：…” → UI 横幅标题“制作失败”；对用户而言是误导（不是失败，是取消）。
  - 取消不能中断 `fetch_links`/`fetch_languages` 或正在阻塞的 `reader.read`（最多 60s 超时）；取消后没有“继续下载”按钮，必须重新点“一键制作启动盘/制作重装 U 盘”并再次确认（`.part` 会续传）。
  - 若用户在下载到最后一字节后取消，可能留下完整 `.part`，再叠加 D-04 会被删除重下。
- **影响**：UX/术语问题；取消延迟；无数据损坏（除 D-04 组合）。
- **证据**：代码；`writer::check_cancel` 的“操作已取消…”也同样被归入“制作失败”。
- **修复建议**：定义 `Cancelled` 与 `Failed` 两种结果；取消显示“已取消（已保留 .part）”并给“继续/删除已下载部分”按钮；取消令牌传递到 HTTP/读循环，或用更短 read timeout/分块读；取消后保留当前语言状态，允许一键续传。

#### D-13（低 / 置信度高）代理支持不完整；SOCKS 环境变量会导致所有请求直接失败

- **位置**：`src/download.rs:93-100`；`Cargo.toml:34`（`ureq = { version = "2", default-features = false, features = ["native-tls"] }`）。
- **问题**：
  1. 只检查 `HTTPS_PROXY`、`https_proxy`、`ALL_PROXY`；不读取 Windows 系统代理（WinINET/WinHTTP/IE 设置），不处理 `NO_PROXY`，不检查 `HTTP_PROXY`（https 场景一般用 HTTPS_PROXY，但系统代理场景缺失）。
  2. ureq 2.12.1 的 `Proxy::new` 会接受 `socks4://`、`socks4a://`、`socks5://`、`socks://` 并返回 `Ok`；但项目未启用 `socks-proxy` feature，`connect_socks` 在无 feature 时是返回错误的 stub（`stream.rs`）。因此若环境中 `ALL_PROXY=socks5://...`（常见于开发/VPN 工具），程序会选中它，随后所有请求失败——而不是回退直连或给出“不支持 SOCKS”的明确提示。
  3. 选择逻辑按 `HTTPS_PROXY` → `https_proxy` → `ALL_PROXY` 顺序，取第一个 `Proxy::new` 成功的；与 ureq 自带的 `try_from_system`（`ALL_PROXY` 优先）略有差异；不验证代理协议。
- **影响**：使用系统代理（国内常见）或 SOCKS 环境变量的用户可能完全无法在线下载；且失败发生在连接层，错误信息可能带完整 URL（D-17），难以理解。与 README“代理/VPN 可能被拒”不同，这里是客户端不支持 SOCKS。
- **证据**：代码；[ureq `Proxy` 文档](https://docs.rs/ureq/2.12.1/ureq/struct.Proxy.html)（socks 需 `socks-proxy` feature）；[ureq `proxy.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/proxy.rs)、[`stream.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/stream.rs)（`#[cfg(not(feature = "socks-proxy"))] fn connect_socks` 返回 Err）；`Cargo.toml:34`；`Cargo.lock`（ureq 2.12.1）。
- **修复建议**：
  1. 明确支持协议：启用 `socks-proxy` feature，或在选中前拒绝非 `http://`/`https://` 代理并给提示。
  2. 读取 Windows 系统代理（如 `InternetQueryOption(INTERNET_OPTION_PROXY)` / WinHTTP `WinHttpGetIEProxyConfigForCurrentUser`）并尊重 `NO_PROXY`；或至少文档说明只支持环境变量。
  3. 提供“不使用代理（直连）”开关；对代理错误给出可操作提示。
  4. 注意：代理/VPN 可能触发微软风控（D-07），提示用户。

#### D-14（低 / 置信度高）版本表/标签/覆盖与 Win10 EOL：当前正确但会过时

- **位置**：`src/download.rs:58-63`（`PRODUCTS`）；`src/app.rs:264-276`（下拉选项）；`src/app/common.rs:238-243`（摘要）；`README.md:38,110`。
- **问题**：
  1. `PRODUCTS`：`Windows 11 (最新版)` = 3813/3816，当前为 26H2（Build 26300.9457）；`Windows 10 22H2` = 2618。**当前四个条目全部有效**（实测）。
  2. edition ID 按版本分配：25H2 v2 使用 3321/3324（[2026-08 社区 README](https://github.com/caichengjie/microsoft-iso-directlink/blob/main/README.md)；[Fido v1.70](https://github.com/pbatard/Fido/releases/tag/v1.70) 发布说明称加入 25H2 v2）；26H2 使用 3813/3816（[Fido v1.71](https://github.com/pbatard/Fido/releases/tag/v1.71) 发布说明，当前源码与页面一致）。本次实测 3321 仍返回 25H2 链接（`Win11_25H2_...`）；从现有证据看，3813/3816 很可能固定在 26H2，不会自动指向 27H2。新版本发布后“最新版”标签会指向旧 26H2，直到代码更新。
  3. 未提供：25H2（仍可下载）、Windows 11 中国版（zh-cn 页面 3814/3815；Fido 另有 ARM64 3817/3818）、Win10 Home China（2378）、Win10 22H2 以外的旧版本；对中文用户可能缺少“家庭版仅限中国/专业中文版”。
  4. Windows 10 22H2 已于 **2025-10-14** 结束支持（[Microsoft release information](https://learn.microsoft.com/en-us/windows/release-health/release-information)；[Win10 ISO 页面](https://www.microsoft.com/en-us/software-download/windows10ISO) 也有提示），UI 无任何 EOL 提示，用户可能重装一个已停止安全更新的系统。
  5. API 已返回实际 build（`ProductDisplayName: "Windows 11 Client - Build 26300.9457"`），代码丢弃；UI 只显示静态名称，用户无法确认下载的是哪个月份版本。
- **影响**：版本认知偏差、可能下载到非最新版本；Win10 无 EOL 提示；维护需改代码重新发版；`README.md:110` 已声明该维护点，但 UI 标签“最新版”仍具误导性。
- **证据**：
  - [Fido v1.72 源码](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)（26H2：3813/3816、3814/3817、3815/3818；Win10 22H2：2618、2378）。
  - [Fido v1.70](https://github.com/pbatard/Fido/releases/tag/v1.70)、[v1.71](https://github.com/pbatard/Fido/releases/tag/v1.71) 发布说明；[2026-08 社区 README](https://github.com/caichengjie/microsoft-iso-directlink/blob/main/README.md)（25H2=3321/3324）。
  - 2026-12-15 实测 3321 → 25H2 链接；页面选项（§1.1）；Win10 页面 EOL 文案。
  - [Microsoft Windows 10 release information](https://learn.microsoft.com/en-us/windows/release-health/release-information)（2025-10-14 EOL）。
- **修复建议**：
  1. 从 SKU/链接响应中取 `ProductDisplayName`/`LocalizedProductDisplayName`，在 UI 显示“Windows 11 26H2 · Build 26300.9457 · x64”；将 `PRODUCTS` 名称改为明确版本（如 `Windows 11 26H2`），或每次发版更新并加“已是最新”校验。
  2. 增加 Win10 EOL 提示（“22H2 已于 2025-10-14 结束支持，仅供参考/离线安装”）。
  3. 可选增加 25H2、中国版（3814/3815/3817/3818）、Win10 Home China（2378）；或从下载页选项动态发现 edition ID/版本名（需处理页面结构变化）。
  4. README 维护说明中加“26H2=3813/3816、25H2=3321/3324”的对照与更新时间。

#### D-15（低 / 置信度高）并发、残留与文件系统限制

- **位置**：`src/download.rs:282-293`（保留名表）、`:362-367`（路径）、`:420`（`File::create`）、`:450-451`（删旧/改名）；`src/main.rs`（无单实例锁）；`src/app.rs:498-517`（下载目录）。
- **问题**：
  1. **无单实例/目标文件锁**：两个 RBoot 实例（或同一用户双击两次）可同时下载同一 ISO 到同一目录，共享同一 `.part`，一个 `File::create` 会截断另一个的续写、append 交错 → 文件损坏；两个都 rename 可能互相覆盖。
  2. **已存在最终 ISO 不检测/复用**：直接重新下载 ~9GB；完成后 `remove_file(final)` 再 `rename`。若旧 ISO 正在被挂载/占用，`remove_file` 失败被忽略，`rename` 失败 → 报“无法保存下载文件”，白下载。
  3. **失败哈希文件残留**：SHA 不匹配时文件留在最终路径；下次重新下载覆盖。用户可能误把失败文件当官方 ISO 使用（需看错误横幅，见 D-11）。
  4. **`.part` 孤儿**：版本更新后文件名变化（如 26300.9457 → 新 build），旧 `.part` 永远不会被续传/清理；无 UI 提示。
  5. **FAT32 目标**：下载目录若为 FAT32（如直接用 FAT32 U 盘保存），单文件 4 GiB 上限；当前只检查可用空间，写到 4GB 才失败（错误为 `写入下载文件失败`），`free_space` 检查通过但文件系统限制不满足。
  6. **保留名清单**：`download.rs:291` 只列 `CON/PRN/AUX/NUL/COM1-3/LPT1-3`；Windows 还保留 `COM4–COM9`、`LPT4–LPT9`（以及 `CONIN$`/`CONOUT$` 等，后者因 `$` 被字符集拒绝）。当前微软文件名均为安全名，属防御纵深。
  7. **fallback `Windows.iso`**：若 URL 文件名不合法（未来格式变化），不同链接都会落到 `Windows.iso` / `Windows.iso.part`，可能互相覆盖/误续传。
- **影响**：低概率的损坏/浪费/困惑；不涉及提权或远程攻击。
- **证据**：代码；[Windows 文件命名规则](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file)（保留名）；[FAT32 文件系统限制](https://learn.microsoft.com/en-us/windows/win32/fileio/filesystem-functionality-comparison)（4 GiB 单文件）；本次未做并发/FAT32 实测。
- **修复建议**：
  1. 单实例互斥（命名 Mutex）或为目标文件加独占锁（`CreateFile` 无共享/`LockFileEx`）；检测已有下载进程。
  2. 开始前若最终 ISO 已存在：可校验已有文件哈希（若已知期望值）并直接复用；否则提示“已存在，是否覆盖/重新下载”。
  3. 哈希失败时移到 `.bad` 或删除并提示；清理/提示孤儿 `.part`（可列出下载目录中的 `.part`）。
  4. 预检目标卷文件系统（如 `GetVolumeInformationW` 的 `lpFileSystemNameBuffer`）与单文件上限；至少检测 FAT32 并警告 4GiB 限制（`exFAT` 单文件可达 16EB，无需限制）。
  5. 补全保留名（COM1–9、LPT1–9），或更稳妥地使用 `GetFullPathName`+`\\?\` 并拒绝设备名；优先使用响应 `Content-Disposition` 的安全文件名。
  6. fallback 文件名加入短哈希/时间避免冲突，并在日志提示。

#### D-16（低 / 置信度高）语言名本地化、失败提示与摘要显示

- **位置**：`src/download.rs:22`（`LOCALE="en-US"`）、`:209-211, 249-251`（请求参数）、`:240-241`（语言字段）；`src/app/common.rs:93-117`（渲染）、`:195-201`（`image_missing`）、`:238-243`（摘要）；`src/app.rs:264-276`。
- **问题**：
  1. `Locale=en-US` 固定：中文界面的语言下拉显示 `Chinese Simplified`、`English (United Kingdom)` 等英文名；实测 `Locale=zh-CN` 会返回 `简体中文` 等中文 `LocalizedLanguage`（但 SKU 数 37、`LocalizedProductDisplayName` 为空，需核对缺失语言）。
  2. `image_missing` 只判断 `LangLoad::Ready`：加载失败（`LangLoad::Failed`）时也返回“正在等待微软返回可用语言”，与面板中的错误/重试并存，底部提示误导。
  3. `image_summary` 只显示 `PRODUCTS[..].name`，不含架构/语言/Build；x64 与 ARM64 名称相同（都是“Windows 11 (最新版)”），底部“即将写入”看不出架构。
  4. 失败语言列表在切页后不会自动重试（`set_page` 仅在 `Idle` 时自动加载）；切产品会触发 `load_languages` 重试；用户也可回面板点“重试”。
- **影响**：体验/一致性问题；可能让用户误以为还在加载或选错架构；不影响下载正确性。
- **证据**：2026-12-15 `Locale=zh-CN` 实测（§1.6）；代码；[Windows 11 zh-cn 页面](https://www.microsoft.com/zh-cn/software-download/windows11)。
- **修复建议**：中文界面请求 `Locale=zh-CN`（先核对 37 vs 38 的缺失项并在本地补映射；或仅对已知语言做中文显示映射，保持 en-US 请求）；`image_missing` 区分 `Failed` → “语言列表加载失败，请点击重试”；摘要显示实际的 `ProductDisplayName`、语言、架构；切回 Online 时若 Failed 不自动重试但提示明显。

#### D-17（低 / 置信度高）签名直链可能通过 ureq 传输错误进入 UI/日志

- **位置**：`src/download.rs:121-126`（`http_err`）；`:372-393`（`req.call()` 错误走 `http_err`）；`src/pipeline.rs:54`（`sh.log(&format!("失败：{e}"))`）；`:50-56`。
- **问题**：
  - ureq 2.12.1 的 `Transport` `Display` 在 `self.url` 存在时输出 `"{url}: {kind}: {message}"`；`request.rs:150` 在连接阶段为错误附上完整 URL（`map_err(|e| e.url(url))`）。
  - 下载 URL 的查询串含签名参数（`t=...&P1=...&P2=...&P3=...&P4=...`，约 24h 有效）；若连接/发送阶段失败，`http_err` 返回的字符串含完整 URL → 进入 `last_result`（横幅，虽截断但可能显示前段含签名）、`sh.log("失败：{e}")` → `job-*.log`（持久化）。
  - API 请求的 URL 含 `sessionID`（会话标识）也会进入错误文本/日志；风险低于下载签名。
  - 正常路径的“官方直链”日志已去掉 query（`pipeline.rs:76`），设计是好的；问题仅在错误路径。
- **影响**：本机日志、截图、排障输出可能泄露 24h 内可用的下载链接；链接有有效期且由微软签名，实际滥用风险有限；属隐私/凭据卫生问题。
- **证据**：代码；[ureq `Transport` 文档](https://docs.rs/ureq/2.12.1/ureq/struct.Transport.html)；[ureq `error.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/error.rs)（`impl Display for Transport` 写 `url`）；[`request.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/request.rs)（`e.url(url)`）。
- **修复建议**：`http_err` 不使用 `Transport` 的 Display，而用 `kind()`/`message()`/`source()` 组合；或对错误字符串中 `https?://\S+` 的查询串脱敏；下载相关错误与 API 错误分别处理；日志中不写签名 URL。可顺手把 `Transport` 的 URL 字段在出错时丢弃。

#### D-18（低 / 置信度高）架构不匹配时静默回退到第一个链接

- **位置**：`src/pipeline.rs:71-75`（`links.iter().find(|l| l.arch == *arch).or_else(|| links.first())`）。
- **问题**：用户选择的产品项带固定 `arch`（如 `2618` 的 x86 项或 x64 项、`3813` 的 x64、`3816` 的 ARM64）；若 API 未返回该架构（例如某语言不含 x86，或微软调整了 `DownloadType`），代码不会报错，而是取第一个链接继续下载。当前四个 PRODUCTS 的简体中文实测均命中正确架构（2618 同时返回 0/1），但回退逻辑会掩盖接口变化。
- **影响**：在接口/版本变化时，用户可能下载到与所选“x86/ARM64”不符的 ISO，启动盘仍按该镜像制作，UI 摘要却仍显示所选产品/架构（`image_summary` 只显示产品名，见 D-16），难以察觉。
- **证据**：代码 `pipeline.rs:71-75`；[Fido `Get-Arch-From-Type`](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1) 与本次实测（2618 返回 0/1，3813 返回 1，3816 返回 2）说明当前映射正确；`ProductDownloadOptions[].DownloadType` 是唯一架构依据。
- **修复建议**：找不到匹配架构时应返回明确错误（列出可选架构/让用户确认），或弹出确认“未找到 x86，是否改下 x64？”，不要静默使用 `links.first()`；同时把实际下载链接的 `DownloadType`/文件名记录到日志与 UI。

---

## 4. 需实机验证与无法验证项（未验证项）

> 本次未下载 GB 级 ISO、未运行 GUI、未执行 `cargo test`、未做代理/并发/故障注入；以下需在有网络与可写环境的实机上验证。

### 4.1 高优先级（与核心正确性/可用性相关）

1. **端到端 9 GB 下载**：使用真实链路下载一个完整 ISO（建议 Windows 11 26H2 简体中文 x64），验证：
   - 文件大小 == `Content-Length` / 官方页面/`HEAD`；
   - 计算 SHA-256 == 页面哈希 `B795...`（x64 简体中文）；若不一致，检查是页面表更新滞后还是实现问题；
   - 中文/英文语言名映射与哈希表映射（`English (United Kingdom)`→`English International 64-bit`、两个中文项等 3 个特例）；
   - 下载过程中取消 → 再继续 → 最终哈希正确；
   - 下载中断（断网/杀进程）→ 重试续传 → 最终哈希正确；
   - 任务日志中不出现完整签名 URL（修复 D-17 后）。
2. **416 完整 `.part` 路径**：在 `.part` 恰好等于远端总长时（可手工复制/截断构造）触发 Range 请求，验证 416 是否仍无 `Content-Range`，以及按 D-04 修复后能否正确识别/复用。当前实测 416 无 `Content-Range`（已确认服务端行为），但“恰好等于”场景需构造验证。
3. **Sentinel 阈值与重试行为**：在不同网络（家宽/公司/移动热点/VPN/代理）分别做 1 次正常下载与 2–3 次产品切换；记录首次触发 Sentinel 前的请求数；验证 `fetch_languages` 的 3 次重试是否加重封禁；验证冷却时间（社区称 10–30 分钟，未验证）。**建议使用独立测试 IP，避免污染常用出口。**
4. **session-SKU 绑定与换语言/长间隔重试**（D-08）：在同一 session 下成功取 CN 链接后，再取另一语言 SKU 的直链，捕获完整响应（含 `Errors`）；以及加载语言后等待 30–120 分钟再取链；确认是否需要刷新 session；验证 `prepare_iso` 在取消/失败后换语言重试的行为。
5. **当前代码未 sleep 紧跟 ov-df 的流程**：本次手工脚本在 ov-df 后加了约 500 ms 再请求 `getsku`；RBoot 代码没有该等待（Fido 也没有）。需在真实网络下验证 `whitelist_session` 返回后立即 `getsku` 是否稳定；若偶发失败，评估是否要加短延迟/重试（`fetch_languages` 已有 2s 重试可兜底）。
6. **代理/系统代理/VPN**（D-13）：在 Windows 系统代理（Clash 等）、`HTTPS_PROXY`、`ALL_PROXY=socks5://` 三种环境下运行 GUI 下载，确认是否失败及错误提示；验证 `NO_PROXY` 行为。
7. **异常 206 与 `Content-Length` 缺失**（D-03）：通过本地反向代理/故障注入模拟 206 起点不符、缺 `Content-Range`、无 `Content-Length`、`Content-Range total` 不一致、服务器忽略 Range 返回 200；断言应用拒绝或正确重下，而不是产出损坏文件。
8. **磁盘满 / `sync_all` 失败 / 可移动介质拔出**（D-05）：用小卷或 quota 模拟；确认失败时不 rename、不报成功、`.part` 保留且可续传。
9. **FAT32 目标与并发**（D-15）：把下载目录指向 FAT32 U 盘（>4GB ISO）验证失败行为与提示；同时运行两个 RBoot 实例下载同一文件，确认是否损坏/覆盖（修复后应被互斥/锁阻止）。
10. **Windows 10 22H2 全语言/架构**：2618 的 38 个语言是否都同时返回 x86/x64 链接；当前仅验证了 CN；验证 Win10 ISO 页面/API 的下架时间预期（EOL 后仍可用不代表长期可用）。

### 4.2 需观察/较低优先级

11. **版本更新（27H2）后的行为**：如 3813 保持 26H2 或返回 `UnsupportedProduct`，验证 D-01 修复后的错误提示与 D-14 的版本发现机制。
12. **`mdt.js`/`ov-df` 结构变化**：当前 `w` 为 15 位大写十六进制、`rticks` 带 `+`；若微软改为小写/JSON/不同字段，`parse_mdt` 会失败；需回归夹具与监控。当前 `PageId=si` 与页面 `pageId=si` 均可；未来若大小写敏感需对齐。
13. **`Locale=zh-CN` 的 37 vs 38**：确认缺少哪个语言、`LocalizedProductDisplayName` 为空的影响；如采用中文 Locale 需本地补全。
14. **TLS 拦截/企业根证书**：native-tls 使用系统信任库；若企业代理替换证书，需确认是否正常；如失败，错误提示是否清晰。
15. **重定向**：若未来微软改用 302 到 CDN，验证 D-02 的重定向校验逻辑与 Range/Referer 重发；当前链接无重定向（只验证了当前样本）。
16. **GUI 实测**：错误横幅截断（D-11）、取消横幅（D-12）、续传进度（D-10）、失败语言提示（D-16）需在真实窗口/字体缩放下确认；本次仅代码审查。
17. **运行 `cargo test` / `--ignored live_languages_and_links`**：本次未执行；后者会顺序请求 4 个 PRODUCTS，在风控环境下可能触发 Sentinel，建议低频运行并仅在需要时使用。
18. **Fido 当前版本（v1.72，2026-11-03）之后的更新**：如微软再次调整反滥用，需跟踪 Fido issue/Release 并核对 RBoot 的握手；本次以 2026-12-15 为基准。

---

## 5. 参考来源（访问/核对日期：2026-12-15，除非另注）

### 微软官方
- [Windows 11 下载页（en-US）](https://www.microsoft.com/en-us/software-download/windows11)：当前选项 `3813`；38 行各语言 SHA-256 表；页面标明 26H2。访问 2026-12-15。
- [Windows 11 Arm64 下载页（en-US）](https://www.microsoft.com/en-us/software-download/windows11arm64)：选项 `3816`；38 行哈希表。访问 2026-12-15。
- [Windows 11 下载页（zh-CN）](https://www.microsoft.com/zh-cn/software-download/windows11)：选项 3813/3814/3815；页面标明 26H2。访问 2026-12-15。
- [Windows 10 下载页（en-US）](https://www.microsoft.com/en-us/software-download/windows10)：仅媒体创建工具，无 ISO 下拉；有结束支持提示。访问 2026-12-15。
- [Windows 10 Disc Image (ISO) 页（en-US）](https://www.microsoft.com/en-us/software-download/windows10ISO)：选项 `2618`；无哈希表；含 2025-10-14 结束支持提示。访问 2026-12-15。
- [Windows 10 release information](https://learn.microsoft.com/en-us/windows/release-health/release-information)：Windows 10 于 2025-10-14 结束支持。访问 2026-12-15。
- API 端点（实测；参数略）：[getskuinformationbyproductedition](https://www.microsoft.com/software-download-connector/api/getskuinformationbyproductedition)、[GetProductDownloadLinksBySku](https://www.microsoft.com/software-download-connector/api/GetProductDownloadLinksBySku)。访问 2026-12-15。
- 反滥用端点（实测）：[vlscppe tags](https://vlscppe.microsoft.com/tags)、[ov-df mdt.js](https://ov-df.microsoft.com/mdt.js)、[ov-df](https://ov-df.microsoft.com/)。访问 2026-12-15。
- [Windows 文件命名规则](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file)（保留名 COM1–9/LPT1–9 等）；[文件系统功能比较](https://learn.microsoft.com/en-us/windows/win32/fileio/filesystem-functionality-comparison)（FAT32 4 GiB 限制）。访问 2026-12-15。

### Fido / Rufus 作者与社区
- [Fido v1.72 源码（master）](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)：26H2 = 3813/3816、3814/3817、3815/3818；Win10 22H2 = 2618、2378；会话/ov-df 流程；`Get-Arch-From-Type`（0/1/2）；`Type -eq 9` 仅链接分支映射 715。版本 2026-11-03。
- [Fido Releases Atom](https://github.com/pbatard/Fido/releases.atom)：v1.68（2026-02-16，workaround + VPN 说明）、v1.69（2026-02-27）、v1.70（2026-09-30，25H2 v2）、v1.71（2026-09-30，26H2）、v1.72（2026-11-03，UEFI Shell 26H2）。访问 2026-12-15。
- [Fido issue #106 “MSF now blocks the downloads from Fido”](https://github.com/pbatard/Fido/issues/106)：2026-02-13 起报告，含“ov-df 握手可恢复（非 VPN IP）”的评论。访问 2026-12-15。
- [IT之家：Rufus 指责微软堵死第三方 Win11 ISO 下载通道](https://m.ithome.com/html/921873.htm)，2026-02-14：715-123130、Fido 被检测/封堵、Windows 11 Canary 28020.1611/Server 29531。访问 2026-12-15。
- [BridgeVM 2026-08-17 spike](https://raw.githubusercontent.com/Ketchio-dev/bridgevm/main/docs/windows-arm/iso-download-spike-20260817.md)：纯 curl 第 4 步 `SentinelReject`，判定不可行；其列出的步骤未包含 mdt.js/ov-df。访问 2026-12-15。
- [microsoft-iso-directlink README](https://github.com/caichengjie/microsoft-iso-directlink/blob/main/README.md)：2026-08 实测可用；25H2 = 3321/3324；链接 24h；Sentinel 后等 10–30 分钟。访问 2026-12-15。

### 哈希旁证（26H2）
- [millcotw：Windows 11 (consumer editions), version 26H2（2026-09-30）](https://millcotw.blogspot.com/2026/09/windows-11-consumer-editions-version.html)：English x64 `BD4307DF...EA650`，发行 2026-09-29。访问 2026-12-15。
- [知乎：Win11 26H2 正式版发布（ISO、26300.9457）](https://zhuanlan.zhihu.com/p/2090197198566843467)：简体中文商业版 x64 `b795b52d...23af0`（搜索摘要；访问受限，仅旁证）。访问 2026-12-15。

### 依赖与规范
- [WHATWG URL Standard](https://url.spec.whatwg.org/)（userinfo/反斜杠解析；2026-12-15 本机 Node 验证）。
- [ureq 2.12.1 `Proxy`](https://docs.rs/ureq/2.12.1/ureq/struct.Proxy.html)、[`Transport`](https://docs.rs/ureq/2.12.1/ureq/struct.Transport.html)、[`proxy.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/proxy.rs)、[`error.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/error.rs)、[`request.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/request.rs)、[`stream.rs`](https://raw.githubusercontent.com/algesten/ureq/2.12.1/src/stream.rs)。访问 2026-12-15。
- 仓库自身：`Cargo.toml:34`、`Cargo.lock`（ureq 2.12.1、url 2.5.9）；[Rust `File::sync_all`](https://doc.rust-lang.org/std/fs/struct.File.html#method.sync_all)。

---

## 6. 审计限制与说明

- **未下载 ISO**：仅进行 `HEAD`、`Range: bytes=0-0`、`bytes=100-199`、越界 Range（416）等小请求；未验证 9 GB 实际内容、下载后哈希、磁盘写满、断点续传全过程（见 §4）。
- **未运行 GUI**：所有 UI/状态机问题为静态审查；未实际点击取消/重试/切换语言；错误横幅截断等依赖实际布局，需实机确认。
- **未执行 `cargo test`**：仓库有 `download::tests`（`parse_mdt`、`file_names`、`check_download_url`、`parse_content_range`、`language_default`）与 `#[ignore] live_languages_and_links`；本次仅静态核对测试内容，未运行（避免构建写入与触发风控）。
- **实测网络环境**：本机出口在 CN（CDN 响应 `X-CCC: CN`）；风控阈值/行为与 IP、地区、频率、代理/VPN 强相关；本次观察不代表所有用户。测试中触发了 Sentinel，之后未继续大流量探测。
- **时间基准**：本报告所有“当前/2026-12-15”结论均以 2026-12-15 为准；`ProductEditionId`、接口、页面哈希表、反滥用策略都可能变化。建议每次发版前运行受控的只读核验（1 个 session 的 `getsku`+`links`+HEAD），并在 README 记录核对日期。
- **外部内容**：网页/社区内容按不可信数据处理，仅作为证据引用；关键结论均以本机实测或 Microsoft 官方页面/文档为主。
