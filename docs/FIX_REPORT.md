# RBoot 审计问题修复报告

- **修复日期**：2026-12-15
- **审计基线**：`docs/AUDIT_REPORT.md` 与 `docs/audit/01..08`（审计对象 HEAD `8986468`，最近发布标签 `v0.1.3` 仍在 `c6bc839`）
- **本轮工作树**：`Cargo.toml` / `Cargo.lock` / `assets/rboot.rc` 版本已升至 **0.1.4**；**尚未提交、未更新标签、未推送、未发布**
- **性质**：修复 + 本机验证。用户随后启用了 MSVC/SDK/fxc 与 Hyper-V；已实际完成全量 `cargo test`、release 构建、产物检查、非提权 GUI 冒烟、守卫 mock 仿真、提权后的 **VHD e2e / 格式化 / NVRAM 只读测试**，以及 **Hyper-V Win10 Legacy BIOS VM 的完整安装演练**（WinPE 守卫 → 清盘安装 → Recovery → FirstLogon 清理）。未在真实 U 盘 / 物理系统盘 / NVRAM 写入上演练；UEFI/GPT VM 与 Win11 24H2+ 尚未在 VM 中验证。**随后新增独立“下载 ISO”页面与本地 ISO 列表**（见 TEST_REPORT 第 7 节），并完成 **2026-12-15 统一界面重构**（浅色“安静的安装向导”、原生标题栏 + 顶部导航 + 单列 + 决策栏、应用内帮助、重装两阶段三步向导；见 `docs/UI_DESIGN.md` 与 TEST_REPORT 第 8 节）。详见 [TEST_REPORT.md](TEST_REPORT.md)

## 1. 修复摘要

| 领域 | 主要修复 |
|---|---|
| 磁盘 / USB / 分区表 | GPT 分区不再被 `u32::MAX` 截断（NTFS/exFAT 用满 64 位 LBA；GPT+FAT32 与 MBR 仍按 32 位容量限制并告警）；`system_disk` 改用 Windows 目录并交叉校验 `%SystemDrive%`；保护集 fail-closed（ESP / MBR `0xEF` / 活动分区 `0x80`、非 USB 常规盘扫描、USB/虚拟盘/VHD/存储空间策略）；临时目录/`\\.\` 路径 fail-closed；`verify_disk` 保护集复核；formatter 盘符→分区 offset/length、卷 extents、盘身份多轮回核；FormatEx 错误回调返回 FALSE 并映射错误；`native_arch` 改用 `IsWow64Process2`（ARM64 仿真不再误选 bootx64） |
| FAT32 / 格式化 | FAT32 大容量簇策略、`MIN_CLUSTERS`、4Kn CHS/结束 CHS、空卷标、标签规则、OEM 文本解码、整盘 FAT32 取消检查；整盘 GPT 不创建 MSR 的现状与告警在文档中明确；FormatEx 成功后校验实际文件系统；`FormatEx`/GPT 分区类型不符仅告警 |
| 启动盘制作 | ISO 校验改为要求 `sources\boot.wim`、安装映像与对应引导文件；GPT 必须 EFI、MBR Legacy 必须 `bootmgr`、MBR UEFI 必须 EFI；写入前取消检查；释放锁后改用 `mount_partition_verified` 复核盘身份/保护集/卷起始；GPT+FAT32/MBR 截断在结果栏告警；Legacy `bootsect` 失败保留警告；FAT32 格式化与 WIM 拆分期间禁止取消（按钮隐藏）；取消导致未完成时 UI 显示“已取消”而非“失败”；inject 备份改为 `.rboot-bak` / `.rboot-bak.1`… 不覆盖旧备份，RBoot 旧应答直接替换；新挂载卷创建/写入遇到瞬时占用（Defender/索引器）时短退避重试 |
| 下载 / WIM / ISO | Type 9 错误分类（SentinelReject / UnsupportedProduct / Generic）；下载 URL 仅 https + `download.prss.microsoft.com` 及子域、逐跳重定向校验；416 基于总长恢复/重下/保留 `.part`；206/200/缺 Content-Length fail-closed；`flush/sync/rename` 错误处理；仅 `http://` 代理，SOCKS 等明确报错；错误 URL 脱敏；架构不匹配不回退；WIMGAPI 两处 `0x20000000`；临时路径/空镜像列表报错；`DetachVirtualDisk` 检查并始终 `CloseHandle` |
| 一键重装 / unattend / 守卫 | 新增 Recovery 1024MB 分区（GPT `de94bba4-06d1-4d40-a16a-bfd50179d6ac` / MBR `0x27`，NTFS，`Recovery`，最后）；所有分区显式 `<Size>`，去掉 `<Extend>`；系统“占满整盘”解析为明确大小；Legacy/MBR 最多 1 个新数据分区；空密码不生成 `AutoLogon`；非空密码 `LogonCount=1` + 首次登录清零；密码长度/控制字符校验；FirstLogonCommands 始终生成，并**异步启动 `$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd`**（等待约 20 秒后清理 Panther 缓存、U 盘应答文件与 `.rboot-bak*`；同步 `del` 会因 Setup/OOBE 文件锁静默失败）；specialize 仅在同盘有 `guard.cmd` 时清理；Home 子版本优先当前 EditionID；守卫要求 armed+commit、倒计时前消耗令牌、10 秒成功倒计时 / 约 60 秒失败后 shutdown + hold；`token_check_command` + `halt.cmd` 兜底 fail-closed；`guard_launcher` 找不到守卫时 10 秒后二次检查 |
| 重启接管 / 令牌 | 写盘/注入阶段只 prepared（不写 armed，清旧 armed/fired/commit）；最终确认 `do_reboot` 复核系统盘 + U 盘身份/盘符、重新定位三文件、复核系统盘/上膛后盘符；仅 UEFI + FAT + EFI + `auto_boot` 写 BootNext/Boot####；`CommitWatcher` 隐藏顶层窗口只在非注销 `WM_ENDSESSION(TRUE)` 写 `commit.flag`；应用内取消/失败/倒计时到期 5 秒清理 BootNext、Boot####、U 盘 armed/commit；取消/清理错误显示在就绪栏；`arm_next_boot` 读回失败同时撤销 BootNext 与 Boot####；`disarm` 不再静默吞错；单实例锁；`ShutdownGuard` 在任务期间阻止系统关机/注销 |
| UI / 状态机 | 倒计时全局阻塞（禁切页/新任务/拖入 ISO、内容变暗拦截、状态栏、关闭窗口系统消息框）；`try_close` 不再用 `form_error`；Ready 保存 U 盘物理快照、系统盘号/DiskID、警告与 auto_boot；其它页面写盘/格式化同一盘清除 Ready；设置指纹覆盖精确布局、来源、系统盘身份/容量/EditionID、UEFI/时区、目标 U 盘；手动模式/非 FAT UEFI 明确警告并转手动引导；格式化页布局读取失败阻止格式化并清旧盘符；整盘 FAT32 隐藏无意义的“完整格式化”；结果栏显示全部 warnings；任务取消显示“已取消”；拖放 UIPI 提示；Boot 页 Legacy 默认 MBR、UEFI 默认 GPT |
| 平台 / 日志 / 发布 / 文档 | 日志裁剪按 mtime 且保留崩溃日志；panic 钩子区分主线程/worker；`explorer.exe` 绝对路径；MSRV 1.100（上游 gpui 1.32 依赖 `slice::as_array`/`str::trim_prefix`；CI/Release 固定 1.100.1）；版本 0.1.4；CI/Release 固定 action SHA、tag↔Cargo↔lock↔rc 一致性、发布前测试、产物版本/x64/静态 CRT/图标校验、zip 含指南与许可证；未签名提示；README / 指南 / REQUIREMENTS 按新行为重写；MIT/Apache 双许可与第三方声明 |
| 独立 ISO 下载 / 本地 ISO 列表（下载功能） | 新增“下载 ISO”页面（现顶部导航第四项）；默认保存 `%USERPROFILE%\Downloads`，可更改/恢复默认；进度/速度、暂停/继续（保留 `.part`）、取消（删除 `.part`）、失败保留 `.part` 续传、目标已存在时跳过；完成自动选中为本地 ISO 并填 SHA-256；下载独立任务可切页、未结束时阻止关闭。启动盘/一键重装的本地 ISO 默认列出 Downloads 中的 `.iso`，支持“从其他目录选择 ISO…”与拖入、外部 ISO“其他位置”行；移除页面内在线下载；`pipeline::Source` 收窄为本地 ISO |
| **统一界面重构（2026-12-15）** | 6 角色分析 + 设计文档 `docs/UI_DESIGN.md`；浅色主题、原生标题栏、顶部四任务导航 + 帮助/日志、单列内容 + 决策栏；移除活动栏/侧栏/状态栏；启动盘 3 步、一键重装两阶段三步向导 + Ready 页、下载主按钮随状态变化、磁盘工具不自动选中内置盘；统一阻断条与危险确认框；应用内帮助；移除满屏提示与原始错误；修复 ISO 双高亮/多入口、格式页自动选中内置盘、导航/标题/按钮命名不一致；debug 假设备预览钩子 |

## 2. 验证记录

**完整构建/测试（用户在 2026-12-15 启用 MSVC + SDK + fxc 后实跑，详见 [TEST_REPORT.md](TEST_REPORT.md)）**：

- **`cargo test --locked`**：**67 passed / 0 failed / 11 ignored**；首次编译发现并修复 `src/app/format_page.rs` 一个 `Option<Result<...>>` 类型错误；新增 ISO 列表扫描与下载暂停/取消循环单测。
- **`cargo build --release --locked`**：成功；本机构建产物 `target/release/rboot.exe` = **11,005,952 字节**，SHA-256 `967FA9FD58979E434BF9E96698DD27423E1244473AA4731E7E0BAEEB8818D971`；版本 0.1.4.0、x64、静态 CRT、`asInvoker`、图标 32×32、未签名。
- **CI/CD 修复与 GitHub Release v0.1.4**：首次 CI 因 Rust 1.89 无法编译 gpui-util 1.32（`slice::as_array`，1.93 稳定）及 gpui-macros 1.32（`str::trim_prefix`，1.100 稳定）失败；将 MSRV 提升为 1.100、CI/Release 固定 Rust 1.100.1（action SHA `be52e43…`）。CI run `49532521331` 与 Release run `49533693361` 均为 **success**。[v0.1.4](https://github.com/Wd0g/RBoot/releases/tag/v0.1.4) 已发布：`rboot.exe` 11,009,024 字节 / SHA-256 `cc012a96c6de9f98537244d5a38f33948254a6cf55afecccd904f005e440b6e8`，zip 4,452,773 字节 / SHA-256 `37cfcad78f8a81997ca1a8aad8c44cf6a1dd0951c7be1d337c5a240b0a6d4f2b`；与本机构建字节略有差异，以 Release 的 `SHA256SUMS.txt` 为准。
- **守卫/令牌 mock 仿真**：当前 `guard.cmd`/`halt.cmd`/launcher/token_check，14 场景 **52 项断言全过**（UEFI/Legacy 通过、错误 ID/USB/固件、缺 armed/commit、改名失败、空/缺 guard、halt 等待等）。
- **GUI 冒烟**：统一界面重构后（原生标题栏 1522×1106 @150% DPI）：非管理员/管理员两种状态四页、保护阻断、ISO 选择、重装三步向导/Ready、磁盘工具与确认框、帮助弹层、下载运行/暂停/继续/取消/完成均已验证（截图见 `target/test-artifacts/ui-redesign/`）；未确认真实写盘/格式化/重启，倒计时未点击。
- **管理员级测试（提权后通过 `scripts/run-admin-tests.ps1`）**：`writer::e2e_vhd` MBR/GPT + unattend、`e2e_inject`、`formatter::fmt_vhd` NTFS/FAT32/exFAT、`reboot::live_readonly`、`diskinfo::live_diskinfo`、`live_guard_files`、`usb::live_enumerate` **全部通过**；16GB VHD 测试后已解除并删除，无物理盘/NVRAM 写入。
- **Hyper-V Win10 VM 完整安装（Legacy BIOS）**：Gen1 VM（16GB 安装盘 VHD + 64GB 系统盘 VHD）从 RBoot 写入的 MBR 安装盘启动；WinPE 守卫 `all checks passed`（disk=1、DiskID `1A2B3C4D`、firmware=1、ATA、非 USB），令牌消耗并生成 `fired.flag`；Windows 10 Pro 安装成功，生成 500MB System Reserved（活动）、62GB Windows、1024MB Recovery（MBR 0x27，隐藏）；`FirstLogon` 延迟清理脚本清除了 `C:\Windows\Panther\unattend*.xml` 与安装盘 `autounattend.xml`（`Panther\*.log` 保留）；最终 `vm-result.json`：`ok=true, recoveryOk=true, ntoskrnl=true, installerAnswer=false, guardPassed=true`。详见 TEST_REPORT 5.3。
- **安全相关 ignored 测试（非管理员）**：`write_blank_ico` / `write_multi_xml` / `write_sc_block`、`live_guard_files`、`usb::live_enumerate` 通过；`reboot::live_readonly`、`diskinfo::live_diskinfo` 因非管理员失败（提权后通过）；在线下载 live 取得首条 Windows 11 x64 语言/链接后被微软 Sentinel `715-123130` 限流（外部原因，未重试）。
- **首次管理员运行的瞬时失败**：`e2e_vhd` 首次创建 `F:\autorun.inf` 返回 ACCESS_DENIED，随后 GPT 写入也被拒；诊断确认 FAT32 卷可写、单独复测 MBR/GPT 均通过。已加入创建/写入短退避重试（PermissionDenied/WouldBlock，8×500ms），修改后全量测试与整套管理员测试连续通过；详见 TEST_REPORT 4.1。

此前的隔离验证（保留为交叉证据）：

- **`src/unattend.rs` 独立 `rustc --test`**：**14 passed / 0 failed / 3 ignored**（含 Recovery、显式 Size、守卫 armed+commit、令牌顺序、259 字符解码上限、FirstLogon CommandLine 上限、空密码无 AutoLogon、Home 优先、清理/合并、密码校验）。
- **生成 XML 实测**：UEFI 1TB 自定义布局与 Legacy 500GB 布局均 XML 良构；根 `autounattend.xsd`（lax）校验无 error；全部 Path 解码 ≤259；FirstLogon 最长 CommandLine 受测试断言约束 ≤1024；`<Extend>` 为 0；Recovery 类型、大小、顺序正确；Legacy 无 AutoLogon。
- **`writer.rs` 桩类型检查**：真实 `writer.rs` + `unattend.rs` + `winutil.rs`，其余模块桩，`cargo check` 通过。
- **`reboot.rs` / `winutil.rs` 桩类型检查**：真实文件 + 桩 `diskinfo`/`usb`，`cargo check` 通过（含 CommitWatcher、ShutdownGuard、disarm、BootNext 读回清理）。
- **其它模块（各修复 agent 独立 harness 结果）**：
  - 磁盘/格式化 6 文件：**26 passed / 0 failed / 4 ignored**（含 GPT 4TB/18TB、MBR、FAT32 cap、system_disk、FormatEx 回调、4Kn CHS、标签）。
  - 下载：**10 单测 + 22 本地 HTTP 集成测试通过**（URL/重定向/206/416/缺 CL/代理/脱敏）。
  - pipeline：**12 单测 + 5 集成测试通过**；WIM/ISO 最小 harness 编译通过。
  - logging：**5 个新单测通过**（裁剪顺序/崩溃保留/本轮新日志保留）。
- **静态检查**：所有改动 `.rs` 通过 `rustfmt --edition 2024` 解析；`git diff --check` 干净；文档控制字符扫描无残留；YAML/Workflow 脚本由平台 agent 解析校验；`cargo metadata --locked --offline` 通过（0.1.4）。

**仍未做**：UEFI/GPT VM 安装与 Win11 24H2/25H2/26H2 Recovery 兼容性；真实物理 U 盘写盘、真实 WinPE/Setup 端到端（并非 VM/VHD）、真实 FormatEx 超时/取消；GitHub Release 工作流实跑与发布签名（未发布）。

## 3. 未修复 / 仍需实机验证 / 已知限制

- **发布前提**：本机已跑通全量 `cargo test --locked` / `cargo build --release --locked`、管理员 VHD e2e / 格式化 / NVRAM 只读与 Win10 Legacy VM 完整安装；仍需在 CI 复跑 Release 工作流，并进行 UEFI/GPT VM、Win11 24H2+ Recovery、默认/自定义布局、自动/手动引导、取消/外部中止与真实 WinPE/Setup 验证。
- **Win11 24H2/25H2/26H2**：Recovery/WinRE 布局、守卫与令牌时序、Modern Setup 行为均未实机验证；Win10 仍是最有把握的路径。
- **令牌残留**：手动引导模式（Legacy / UEFI 非 FAT）错过启动，或固件忽略 BootNext 回到原系统时，U 盘可能仍保留 `armed+commit`；再次手动引导仍可能清盘。需重新写入应答文件或手动删除两令牌（README/指南已提示）。`cleanup_stale` 只清 NVRAM，不清 U 盘令牌。
- **ESD**：`install.esd` 或其它 >4GB 文件仍不支持拆分；只支持 `install.wim` 自动拆分。ESD/solid WIM 的读取 flags 已补，但真实拆分未验证。
- **格式化**：`FormatEx` 无超时/挂起强制结束；取消后可能“已完成或部分完成”；分区模式 FAT32 仍受 32GB 限制；整盘重建 GPT 不创建 MSR；MBR/GPT 分区类型被 FormatEx 改写仅告警；格式化页分区模式只按盘符选择，UI 不保存 offset/length，极端重映射窗口仍依赖 formatter 执行时复核。
- **磁盘 / 安全低优先级**：空/同型号序列号设备身份弱化未加强；Legacy 4Kn 未在 UI 阻止；仍扫描 `PhysicalDrive0..63`；`volumes_on_disk` 对无法打开/取 extents 的卷跳过（极低概率跨盘卷漏检）；`bootsect.exe` 未验签；WIM 拆分完整性/分卷连续性、临时空间、半成品 `.swm` 清理未系统化；ISO 盘符等待 30 秒无手动兜底；`DetachVirtualDisk` 失败仅 stderr；`WIMGetAttributes TotalParts` 预检未做。
- **下载**：微软页面自动抓取/核对 SHA、session 刷新/SKU 绑定、Retry-After/API 取消/链接步骤重试、Windows 系统代理/NO_PROXY、版本表 EOL 维护、`.part` 的 ETag/Last-Modified 识别未做；下载域名白名单收紧后若微软更换 CDN 需更新 `download.rs`。
- **重启 / 固件**：BootNext 依赖固件；部分主板忽略/不持久；`Boot####` 残留（固件消费 BootNext 后需手动清理）；`WM_ENDSESSION` 在真实关机/注销路径的表现未实机。
- **UI 低优先级**：自定义分区校验/盘符可用性仍有次要缺口（WF-12）；标签完成状态与实际可执行性仍可能不一致（WF-13）；`last_result` 不随输入选择清理（WF-14）；部分同步重活在 UI 线程（WF-15）；标签/语言细节（WF-16）；异步 UI 任务无统一兜底（WF-17）；滚动条遮挡（WF-19）；模态焦点/根拖放绕过（WF-20）；调试用 `RBOOT_PREVIEW=job` 仍模拟永久 busy（WF-21）；拖放 UIPI 仅增加提示，未绕过 OS 限制（WF-03）。
- **WinPE 端到端**：Win10 Legacy BIOS VM 已验证守卫、RunSynchronous 顺序、Setup 清盘/Recovery、延迟 FirstLogon 清理；UEFI/GPT、Win11 24H2+、可选外观 `SetupComplete`/盘符补设、真实物理 U 盘与物理机重启仍未验证。Success 倒计时为 10 秒，失败 SAFETY STOP 约 60 秒后 shutdown + hold（不是 Legacy 成功 60 秒）。VM 中 AutoLogon 会话已建立（`RBootUser`/explorer，FirstLogon 执行），但 vmconnect 控制台同时出现登录界面；未进一步归因。

## 4. 主要修改文件

- 磁盘/格式化：`src/disk.rs`、`src/usb.rs`、`src/diskinfo.rs`、`src/fat32.rs`、`src/fmt.rs`、`src/formatter.rs`
- 镜像/下载/引导：`src/download.rs`、`src/wim.rs`、`src/iso.rs`、`src/pipeline.rs`、`src/writer.rs`、`src/reboot.rs`
- 重装/守卫：`src/unattend.rs`、`src/app/reinstall.rs`、`src/app/layout_editor.rs`
- UI/壳：`src/app.rs`、`src/app/common.rs`、`src/app/boot.rs`、`src/app/format_page.rs`、`src/main.rs`
- 平台/日志/构建：`src/logging.rs`、`src/winutil.rs`、`Cargo.toml`、`Cargo.lock`、`assets/rboot.rc`、`.github/workflows/*.yml`
- 文档与许可：`README.md`、`docs/REINSTALL_GUIDE.md`、`docs/REQUIREMENTS.md`、`LICENSE-MIT`、`LICENSE-APACHE`、`THIRD_PARTY_NOTICES.md`、`docs/FIX_REPORT.md`、`docs/TEST_REPORT.md`、`scripts/run-admin-tests.ps1`
- 审计原文：`docs/AUDIT_REPORT.md`、`docs/audit/*`（保留审计时快照，未按修复结果改写）
