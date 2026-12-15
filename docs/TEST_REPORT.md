# RBoot 本机测试报告

- **测试时间**：2026-12-15（Asia/Shanghai）
- **代码状态**：工作树（基于 `8986468`，版本 `0.1.4`，未提交/未打标签/未推送）
- **环境**：Windows 10 专业版 19045 x64；AMD Ryzen 7 9700X；显示 3840×2160 @150% DPI；账户 `Boss`
- **工具链**：Rust 1.100.1 `x86_64-pc-windows-msvc`；VS BuildTools 17.14.47（MSVC 14.44.35207）；Windows SDK 10.0.26100.0；`fxc.exe` / `rc.exe` / `mt.exe` 可用
- **Hyper-V**：`vmms` / `vmcompute` / `hvhost` 服务运行中，`HypervisorPresent=True`
- **权限**：DSH shell 为普通权限（UAC 过滤令牌）；管理员级测试通过 `scripts/run-admin-tests.ps1` 或 `target/vm-*.ps1` 请求 UAC 后以管理员运行
- **安全边界**：所有写盘测试只写新建的 `D:\RBootTest\*.vhdx`（VHD e2e 测试后删除；VM 测试保留 `installer.vhdx`/`system.vhdx` 与停止的 `RBootE2E` VM 供检查）；NVRAM 只做只读查询；**未写物理磁盘、未写物理机 NVRAM、未重启物理机**

## 结论摘要

| 项目 | 结果 |
|---|---|
| `cargo test --locked`（默认测试） | **67 passed / 0 failed / 11 ignored** |
| `cargo build --release --locked` | **成功**；无项目代码警告（仅第三方 proc-macro-error2 future-incompat 提示） |
| 本机 release 产物（统一界面重构后，Rust 1.100.1） | 11,005,952 字节；SHA-256 `967FA9FD58979E434BF9E96698DD27423E1244473AA4731E7E0BAEEB8818D971`；0.1.4.0 / x64 / 静态 CRT / `asInvoker` / 图标 32×32 / 未签名 |
| **GitHub Release v0.1.4（CI 构建并已发布）** | **已发布**：https://github.com/Wd0g/RBoot/releases/tag/v0.1.4 ；CI/Release 均为 success。资产：`rboot.exe` 11,009,024 字节 / SHA-256 `cc012a96c6de9f98537244d5a38f33948254a6cf55afecccd904f005e440b6e8`；`RBoot-v0.1.4-windows-x64.zip` 4,452,773 字节 / SHA-256 `37cfcad78f8a81997ca1a8aad8c44cf6a1dd0951c7be1d337c5a240b0a6d4f2b` |
| 守卫 + 令牌 mock 仿真 | **52 项断言全部通过**（14 个场景：UEFI/Legacy、错误 ID/USB/固件/令牌、缺失/空 guard、token_check、halt） |
| XML / 生成器 | 14 项 unattend 单测 + 3 项写盘产物测试通过；XML 良构；根 XSD 无 error；Path 解码 ≤259；CommandLine ≤1024 |
| GUI 冒烟 | 新界面（原生标题栏 1522×1106 @150% DPI）：非管理员与管理员两种状态下的启动盘 / 一键重装 / 下载 ISO / 磁盘工具均验证；保护/管理员阻断、ISO 选择、重装三步向导与 Ready、磁盘选择与内置盘确认、帮助弹层、下载进度/暂停/继续/取消/完成均已截图验证（第 8 节；第 7 节为重构前功能验证记录） |
| **管理员级 VHD e2e** | **已运行并通过**：writer MBR/GPT + unattend、inject、formatter NTFS/FAT32/exFAT、`reboot::live_readonly`、`diskinfo::live_diskinfo`、`live_guard_files`、`usb::live_enumerate` |
| 在线下载 live | 首条 Windows 11 x64 语言/链接成功；随后被微软 Sentinel `715-123130` 限流（外部原因，未重试，未下载 ISO） |
| **Hyper-V VM 端到端安装** | **已运行（Win10 Legacy BIOS 完整安装）**：WinPE 守卫通过、清盘安装、Recovery 分区、FirstLogon 延迟清理全部成功；UEFI/GPT 与 Win11 未在 VM 中验证；见第 5.3 节 |

## 1. 构建与单元测试

### 1.1 首次编译发现并修复的问题

`cargo test --locked` 首次编译在 `src/app/format_page.rs:184` 报错：

```
expected `Option<Result<DiskLayout, String>>`, found `Result<DiskLayout, String>`
this.fm.layout = diskinfo::read_layout(no);
```

已修复为 `Some(diskinfo::read_layout(no))`。该错误此前被隔离桩检查漏掉，说明完整 MSVC 构建是必要的。

### 1.2 全量单元/集成测试

```
call VsDevCmd.bat -arch=amd64 -host_arch=amd64
cargo test --locked --no-fail-fast
```

结果：`test result: ok. 67 passed; 0 failed; 11 ignored`（新功能新增 `download::tests::stream_body_pause_resume_and_cancel`、`app::common::tests::scan_iso_dir_filters_iso_and_ignores_other_entries`；架构选择测试移至 `download` 模块）。

覆盖模块：`app::layout_editor`、`disk`、`diskinfo`、`download`、`fat32`、`fmt`、`formatter`、`logging`、`pipeline`、`reboot`、`unattend`、`usb`、`wim`、`writer`。日志：`target/test-artifacts/cargo-test.log`。

唯一构建警告为第三方 `proc-macro-error2 v2.0.1` 的 future-incompat 提示，与本项目代码无关。

### 1.3 Release 构建与产物

```
call VsDevCmd.bat -arch=amd64 -host_arch=amd64
cargo build --release --locked
```

- 构建成功（含 LTO），无项目代码警告。
- 产物：`target\release\rboot.exe`，**11,005,952 字节**；SHA-256 `967FA9FD58979E434BF9E96698DD27423E1244473AA4731E7E0BAEEB8818D971`（含独立“下载 ISO”页与 2026-12-15 统一界面重构）。
- `FileVersion` / `ProductVersion` = `0.1.4.0`，`ProductName=RBoot`，`LegalCopyright=Copyright (C) 2026 RBoot contributors`。
- PE：`8664 machine (x64)`，Windows GUI 子系统；导入表无 `VCRUNTIME*` / `MSVCP*` / `ucrtbase` / `api-ms-win-crt-*`（静态 CRT）。
- 清单：`asInvoker` / `uiAccess=false`；PerMonitorV2；Common-Controls 6.0。
- 图标：32×32 提取成功；可执行文件 `NotSigned`（符合未签名发布预期）。
- 日志：`target/test-artifacts/cargo-release.log`；图标：`target/test-artifacts/release-icon.png`。

> 尚未在本机 Release 环境实跑 GitHub Actions 发布流程与 zip 打包；发布前应在 CI/带工具链机器按 `.github/workflows/release.yml` 复跑。

## 2. 守卫脚本与令牌生命周期仿真（mock WinPE）

使用当前 `src/unattend.rs` 生成真实 `guard.cmd` / `halt.cmd` / `guard_launcher` / `token_check_command`，在 `subst V:` 临时盘上以 mock EXE（`wpeutil` / `reg` / `diskpart` / `ping`）执行。日志：`target/test-artifacts/guard-sim.log`。

**14 个场景 / 52 项断言全部通过**：

- S1 UEFI 全通过：armed+commit+正确 Disk ID+SCSI+固件 0x2 → 退出 0，armed 消耗为 fired，commit 删除，10 秒倒计时（mock ping），`guard.log` 记录通过；token_check 不再调用 halt。
- S2 错误 Disk ID → SAFETY STOP、退出 1、armed/commit 保留、无 fired、失败路径 `wpeutil shutdown`。
- S3 目标为 USB → 拒绝。
- S4 固件不匹配（0x1 vs UEFI）→ 拒绝；`guard.log` 记录原因。
- S5 固件读不到 → 只警告并继续（armed+commit → fired）。
- S6 缺 `commit.flag` → `:stale` 安全停止，armed 保留、无 fired。
- S7 缺 `armed.flag` → `:stale`，commit 保留、无 fired。
- S8 Legacy BIOS（固件 0x1）全通过 → fired 生成，armed/commit 消耗。
- S9 `armed → fired` 改名失败（fired 为目录）→ 安全停止，armed/commit 保留。
- S10 空 `guard.cmd` + `token_check_command` → 调用 `halt.cmd`（fail-closed）。
- S11 缺 `guard.cmd`：launcher 走 `wpeutil shutdown & ping 10` 分支；token_check 再调 `halt.cmd`。
- S12 launcher 在 V: 找到并调用有效 guard；不触发缺失分支。
- S13 已有 `fired.flag` 时 token_check 不调用 halt。
- S14 `halt.cmd` 调用 `wpeutil shutdown` 后持续等待不返回（3 秒后强制结束）。

**限制**：这是宿主 cmd + mock，不是真实 WinPE/Setup；mock `ping` 让倒计时瞬间完成，真实 WinPE 中 `wpeutil` / `diskpart` / `reg` 输出格式、`start` 行为、Setup 是否等待 RunSynchronous 仍需真机/VM。

## 3. GUI 冒烟测试

非管理员运行 `target\debug\rboot.exe`，用 DPI-aware 截图（窗口实际 1522×1061 @150% DPI）：

- **启动盘页**：正常渲染；非管理员警告、保护 fail-closed 红色提示、ISO 拖放区、SHA-256 输入、写入选项、底部按钮禁用态均正确；长错误文案正常换行。
- **一键重装页**：正常渲染三标签、U 盘来源、ISO 区；非管理员/无法读取系统盘时显示 fail-closed 与错误，不误报“就绪”。
- **磁盘工具页**：正常渲染；非管理员时显示 0 块磁盘 + 保护提示；不会列出可操作物理盘。
- 关闭窗口：`CloseMainWindow` 正常退出（空闲状态）。
- 产物截图：`target/test-artifacts/ui-boot.png`、`ui-reinstall.png`、`ui-format.png`。

发现并处理：在非管理员状态，较长的保护错误文案原本会把内容列撑出窗口；已在 `scroll_wrap` / 主 `h_stack` 增加宽度约束。DPI-aware 完整截图中页面正常，不再裁剪。

## 4. 管理员级 VHD / NVRAM 测试（已运行）

通过 [scripts/run-admin-tests.ps1](../scripts/run-admin-tests.ps1) 请求 UAC 后以管理员运行；流程与结果见 `target/test-artifacts/admin-tests.log`（脚本退出码 0）。

| 测试 | 结果 | 说明 |
|---|---|---|
| `writer::e2e_vhd`（MBR + unattend + 外观选项） | **passed**（14.50s） | `DONE drive=F:\ warnings=[]`；真实挂载 Win10 22H2 ISO、写 VHD、FAT32、复制、拆分 install.wim 5.1GB→.swm、写入 autounattend/guard/halt/$OEM$、bootsect |
| `writer::e2e_inject`（已有启动盘注入） | **passed** | `PROBE: ok=true drive=F:\ uefi=true images=6`；注入成功 |
| `writer::e2e_vhd`（GPT + unattend） | **passed**（14.31s） | GPT/FAT32 分区表、EFI 校验、unattend 写入 |
| `formatter::fmt_vhd` NTFS 整盘 | **passed**（0.98s） | 挂载为 E:\ |
| `formatter::fmt_vhd` FAT32 MBR 整盘 | **passed**（0.58s） | 自写 FAT32 格式化器 |
| `formatter::fmt_vhd` exFAT GPT 整盘 | **passed**（0.76s） | FormatEx 路径 |
| `reboot::tests::live_readonly` | **passed** | 只读 NVRAM（BootCurrent/BootNext/Boot0B07）；未写 |
| `diskinfo::tests::live_diskinfo` | **passed** | 只读系统盘/固件信息 |
| `diskinfo::tests::live_guard_files` | **passed** | 使用真实系统盘 DiskID 生成守卫到 `target/`；未写盘 |
| `usb::tests::live_enumerate` | **passed** | 只读；`protected: Ok([0])`，VHD 显示 bus=15 |
| VHD 挂载/删除 | 成功 | `D:\RBootTest\rboot-e2e.vhdx` 16GB；测试后已解除并删除；无残留虚拟盘 |

### 4.1 首次运行的一次瞬时失败与处理

第一次整套管理员测试时，`writer::e2e_vhd`（MBR）在创建 `F:\autorun.inf` 时返回 `拒绝访问 (os error 5)`，随后 GPT 在写磁盘时也返回 `拒绝访问`；当次 `e2e_inject` 因 VHD 为空失败。

排查结论：

- 单独诊断确认新建 FAT32 卷本身可写（`write-test.txt`、`autorun.inf` 均成功）；`e2e_vhd` 单独复测 MBR 17.5s、GPT 14.75s 均通过；`fsutil dirty query` 显示卷未损坏。
- 根因表现为**新挂载卷首次写入时的瞬时占用/扫描**（Windows Defender/索引器/文件系统过滤驱动），不是 FAT32 结构或权限错误；后续整套运行连续通过。
- 已增加 `writer::copy_file` / 目录创建 / `write_unattend` / `$OEM$` / armed 写入的**短退避重试**（PermissionDenied/WouldBlock，最多 8 次 × 500ms），避免把瞬时占用直接当失败；重试修改后重新跑通全量 `cargo test` 与整套管理员测试。
- 管理员脚本第一版还因中文系统 `Win32_DiskDrive.Model` 显示为“Microsoft 虚拟磁盘”而找不到新 VHD；已改用 `Get-Disk` 的 `FriendlyName` + `BusType=File Backed Virtual` 并校验容量后通过。

### 4.2 管理员测试脚本

脚本保留在 [scripts/run-admin-tests.ps1](../scripts/run-admin-tests.ps1)，可重复运行；只操作新建的 `D:\RBootTest\rboot-e2e.vhdx`（`-KeepVhd` 可保留），不写系统盘/物理 U 盘/NVRAM。结果为 `target\admin-tests.log`。它只做 VHD 写盘/格式化与只读 NVRAM，未触发 BootNext/重启。

## 5. 在线与 Hyper-V VM 测试

### 5.1 在线下载 live

`download::tests::live_languages_and_links`：

- Windows 11 最新版 x64：取得 38 个语言和 `software.download.prss.microsoft.com` 直链；URL 白名单/解析链路正常。
- 随后 Arm64 获取链接被微软返回 `715-123130`（Sentinel 反滥用），错误分类文案清晰；属于外部限流，未反复重试。
- 未下载 GB 级 ISO 正文；D-06/D-08/D-09 等在线下载增强项仍需后续验证。

### 5.2 非管理员 live 测试

- `usb::live_enumerate` 非管理员同样通过（系统盘保护 fail-closed 报错，只读列出描述符）。
- `reboot::live_readonly` / `diskinfo::live_diskinfo` 非管理员失败（缺权限/无法打开 PhysicalDrive0），提权后通过（见第 4 节）。
- `unattend::tests::write_blank_ico` / `write_multi_xml` / `write_sc_block` 3 项通过；`live_guard_files` 使用 dummy DiskID 通过。

### 5.3 Hyper-V VM 端到端（已运行：Win10 Legacy BIOS 完整安装）

- 环境：Hyper-V 已启用；创建 **Gen1 VM `RBootE2E`**（Legacy BIOS，4GB RAM，2 vCPU），两块 IDE VHD：
  - 安装盘 `installer.vhdx`（16GB）：由当前代码 `writer::e2e_vhd` MBR + unattend 准备，含 `sources\boot.wim`、`bootmgr`、`rboot\guard.cmd`、`rboot\halt.cmd` 与 `$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd`。
  - 系统盘 `system.vhdx`（64GB，空 MBR，固定签名 `1A2B3C4D`）：留在 VM 中作为唯一目标盘。
  - 因 Hyper-V 无 USB 直通，按测试需要手工写入 `rboot\armed.flag` + `rboot\commit.flag` 模拟 `CommitWatcher`；`autounattend.xml` 由实际 `unattend::generate` 按 VM 内 `disk 1` / ID `1A2B3C4D` / Legacy 生成。**未修改宿主物理盘/NVRAM。**
- **WinPE 守卫（真实运行）**：`guard.log` 记录 `expect disk=1 id=1A2B3C4D firmware=1`、`PEFirmwareType=0x1`、`disk id match=1`、`Virtual HD ATA Device`、`is usb=0 known internal bus=1`、`all checks passed`、`token consumed`；`armed/commit` 被消耗并生成 `fired.flag`；随后 Setup 才开始清盘。日志：`target/test-artifacts/vm-guard.log`。
- **Setup / 布局 / Recovery**：Windows 10 Pro（映像 4）安装成功；系统盘分区为 **500MB System Reserved（类型 07、活动） + 62GB Windows（07） + 1024MB Recovery（类型 27、隐藏）**；`Windows\System32\ntoskrnl.exe` 存在；`C:\Users\RBootUser` 建立，`explorer.exe` 在会话 2 运行，`AutoLogonCount=0`。
- **FirstLogon 清理（发现并修复一个实际问题）**：
  - 第一/二次 VM：同步 `del`（即使先 `ping` 等待 40 秒）未删掉 `C:\Windows\Panther\unattend*.xml`；手动在首次登录约 2 分钟后执行同一命令可删除。结论：**FirstLogonCommands 尚在执行时 Panther 文件仍被 Setup/OOBE 占用**，命令内等待无效。
  - 修复：新增 `$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd`；`FirstLogonCommands` 仅用 `cmd.exe /c start "" /min "%windir%\Setup\Scripts\rboot-cleanup.cmd"` 异步启动；脚本等待约 20 秒后删除 Panther `unattend*.xml`、`Unattend\*.xml`、`UnattendGC\*.xml` 以及带盘符 U 盘上的 `autounattend.xml` / `.rboot-bak*`。
  - 第三次 VM（最终代码）：Panther 仅剩 `setupact.log` / `UnattendGC\setupact.log` 等日志，**无 `unattend*.xml`**；安装盘 `autounattend.xml` 已删除，`rboot\guard.log`、`halt.cmd`、`fired.flag` 保留；`vm-result.json`：`ok=true, recoveryOk=true, ntoskrnl=true, installerAnswer=false, guardPassed=true`。
- **观察**：VM 的 `RBootUser` 自动登录会话确实建立、`explorer` 运行且 FirstLogon 命令执行；但 vmconnect 控制台在首次登录后显示登录界面（同时存在 session 3 的 `LogonUI`）。未进一步归因，可能是 Windows 10 OOBE/自动登录的会话行为；不影响本次守卫/Setup/清理验证，但“自动登录后是否直接落到桌面”仍需在物理机/Win11 上确认。
- `vm-setuperr.log` 仅含常见非致命记录（IBSLIB BCD 非系统存储导出、CBS 会话加载失败）；安装完成且系统可启动。
- **未覆盖**：UEFI/GPT VM 启动与 Recovery（GPT 类型 GUID）、Win11 24H2+、物理 U 盘/真实重启（`CommitWatcher`/`ShutdownGuard` 运行时）、可选外观 `SetupComplete` 与盘符补设；VM 仅验证 Legacy BIOS/MBR。
- **证据**：`target/test-artifacts/vm-run.log`、`vm-result.json`、`vm-guard.log`、`vm-setupact.log`、`vm-setuperr.log`、`vm-system-diskpart-detail.txt`、`vm-setup.png`、`vm-bootmgr.png`、`vm-logon.png`、`vm-ready.png`。测试后 VM 已停止；`D:\RBootTest\installer.vhdx` / `system.vhdx` 保留供检查（未挂载到宿主）。

## 6. 仍需验证（诚实清单）

- 真实 WinPE/Setup、Win11 24H2/25H2/26H2 Recovery/WinRE、`RunSynchronous` 等待行为、FirstLogonCommands 盘符补设：**未实机**（Win10 Legacy BIOS 的 WinPE/Setup/Recovery/FirstLogon 已由 5.3 覆盖）。
- `CommitWatcher` 真实关机 `WM_ENDSESSION` 写 `commit.flag`、`ShutdownGuard` 阻止关机/注销的运行时行为：**未实机**（仅代码/类型/逻辑审查与 mock 守卫验证）。
- UEFI/GPT VM 完整安装流（固件默认引导或 BootNext 接管）：**未运行**（见 5.3 限制）。
- 可选外观 `SetupComplete`、盘符补设、自定义多分区布局在 VM 中的实际效果：**未在 VM 启用**。
- `FormatEx` 超时/取消、4Kn Legacy、空序列号设备身份等已知限制：未实机/未覆盖。
- 在线 API 当前被微软限流；未做自动 SHA 抓取与下载正文实测。
- 独立下载页的 **8.5GB ISO 完整下载** 未在当前网络下跑完（微软 CDN 实测约 0.2–0.3 MB/s，且接口触发反滥用 `715-123130`）；进度/暂停/继续/取消用调试直链（`RBOOT_DL_URL`，仅 debug 构建）验证，完成态用“目标 ISO 已存在”路径验证；真实完整下载的完成/哈希校验仍需在正常网络下复验。
- GitHub Release 工作流实跑/签名/zip：未在本机执行。

## 7. 本轮新增功能：独立 ISO 下载与本地 ISO 列表

**需求**：在线 ISO 下载从启动盘/一键重装中独立为单独功能点；默认保存当前用户 Downloads；启动盘/一键重装的本地 ISO 默认展示 Downloads 中的镜像文件，并支持从其他目录选择；下载需展示进度并支持暂停、继续、取消。

### 7.1 实现摘要

- 新增 `src/app/download_page.rs` 与活动栏“下载 ISO”页：版本/语言选择、保存位置（默认 `%USERPROFILE%\Downloads`，可更改/恢复默认）、进度/速度/日志、暂停/继续/取消、完成/失败/取消状态；下载任务独立于 `job`，可切页继续；未结束（运行或暂停）时阻止关闭窗口。
- `src/download.rs`：`download()` 增加 `pause: &AtomicBool` 参数（暂停停止读写、保留 `.part`，取消优先）；下载循环提取为 `stream_body` 以便单测；取消由调用方删除 `.part`，失败保留 `.part` 以便续传。
- `src/app/common.rs`：移除启动盘/一键重装的在线标签；本地 ISO 区域默认列出 `Downloads` 中 `.iso`（按修改时间倒序，单测覆盖过滤/目录忽略/大小写）；提供“刷新”“浏览其他目录…”“在线下载 ISO”入口；点击列表项选中；当前选择不在 Downloads 时提示但仍可使用；拖入仍支持。
- `src/app.rs` / `reinstall.rs` / `pipeline.rs`：`Page::Download`、移除 `SourceMode` 与页面内在线残留；`pipeline::Source` 仅本地 ISO，`pick_link` 移至 `download` 并保留“架构不匹配不回退”测试；`logging::open_path` 用于打开下载目录；debug 构建新增 `RBOOT_TEST_INSTANCE`（隔离 UI 冒烟）与 `RBOOT_DL_URL`（调试直链）。
- 文档：README / REINSTALL_GUIDE / REQUIREMENTS 已按“四大功能”和独立下载页更新；标题栏加入“下载 ISO”。

### 7.2 自动化测试与构建

- `cargo test --locked`：**67 passed / 0 failed / 11 ignored**；新增 `stream_body_pause_resume_and_cancel`（暂停阻塞、继续写完、暂停中取消唤醒并返回取消错误）与 `scan_iso_dir_filters_iso_and_ignores_other_entries`。
- `cargo build --release --locked`：成功；当时产物 11,016,192 字节；最终重构后的产物见第 8 节。
- 日志：`target/test-artifacts/cargo-test-feature.log`、`target/test-artifacts/cargo-release-feature.log`、`target/feature-test1.log`、`target/feature-release.log`。

### 7.3 UI 冒烟（非管理员，debug 构建，`RBOOT_TEST_INSTANCE=1`）

- **启动盘 / 一键重装本地 ISO**：`Downloads` 中的 Win10 ISO 默认出现在列表中；点击后选中卡片、列表高亮、底部从“请先选择 ISO 镜像”变为“请选择目标 U 盘”；一键重装页同样显示已选 ISO。截图：`feature-boot-local-iso-final.png`、`feature-boot-iso-selected-final.png`、`feature-reinstall-local-iso-final.png`。
- **其他目录**：以 `RBOOT_PREVIEW_ISO=D:\RBootTest\other-test.iso` 预览外部路径，选中卡片显示文件名/完整路径，并提示“当前选择的 ISO 不在下载目录中；仍可直接使用…”，Downloads 列表保持可见；另验证“浏览其他目录…”会打开系统文件选择对话框。截图：`feature-external-iso.png`。
- **下载页**（debug 直链指向微软官方 26H2 Eval ISO，避免接口反滥用；语言列表成功加载 Chinese Simplified）：
  - 进度：显示进度条、`已下载/总量`、速度、日志；状态栏“正在下载 ISO…”，版本/语言/保存位置控件禁用；`开始下载` 禁用；首次布局发现侧栏文字溢出，已修正为定宽换行并重建验证。截图 `feature-download-final.png`。
  - 暂停/继续：点击“暂停”后标题变为“已暂停”，按钮变为“继续下载/取消下载”，状态栏“ISO 下载已暂停”，底部提示暂停；点击“继续下载”后恢复“正在下载”且进度从约 1.7 MB 继续增长到约 2.2 MB。截图 `feature-download-final-paused.png`。
  - 取消：运行中取消与“暂停后取消”均已验证——暂停中点“取消下载”后唤醒等待循环、进入“已取消下载”，`.part` 被删除、下载目录无残留；版本/语言/保存位置恢复可用，`开始下载` 恢复可用。截图 `feature-download-final-cancelled.png`。
  - 完成：用已存在的目标文件触发“跳过重复下载”路径，显示“ISO 已就绪并自动选中”、文件大小、完整路径、打开下载目录/去制作启动盘/去一键重装按钮，并把该文件设为本地 ISO。截图 `feature-download-completed.png`。
  - 失败：一次网络 `Connection Failed (native_tls connect failed)` 时显示“下载未完成”并提示 `.part` 可续传（该次失败在建立连接前发生，无 `.part`）。截图 `feature-download-failed.png`。

### 7.4 未覆盖 / 限制

- **完整 8.5GB 下载未跑完**：当前网络对微软 CDN 约 0.2–0.3 MB/s，接口触发 `715-123130`；运行/暂停/继续/取消用调试直链验证，完成态用已存在文件路径验证；真实完整传输、完成后的 SHA-256 与断点续传实测需正常网络复验。
- 暂停保持当前 HTTP 连接；若网络在暂停期间断开，继续时可能报错，此时 `.part` 保留，重新开始会按现有 `.part` 续传（需正常网络复验）。
- 文件选择对话框使用 gpui 默认目录（本次打开在“文档”）；Downloads 由页面列表默认展示。下载目录可在下载页更改，更改后本地 ISO 列表仍默认展示当前用户 Downloads，完成后会自动选中下载好的文件。
- “浏览其他目录…”已验证会打开系统文件选择对话框；本轮用 `RBOOT_PREVIEW_ISO` 验证外部路径的选中卡片/提示，未自动在对话框中完成一次实际选取（选择回调沿用原有 `prompt_for_paths` 路径）。
- `RBOOT_TEST_INSTANCE`、`RBOOT_DL_URL` 仅 debug 构建有效，发布版不受影响。

## 8. 2026-12-15 统一界面重构

### 8.1 背景与设计

用户反馈“界面没有统一哲学、提示文本过多、ISO 选择看不出怎么操作”。本轮先整理需求点（见 `docs/UI_DESIGN.md` 第 1 节），再由 6 个分析角色（UX/信息架构、安全与信赖、视觉系统、代码审计、新手旅程、极简/Windows 原生挑战）分别评审，收敛为“**一块盘，一个决定 / 安静的安装向导**”：

- 一页一任务、一屏一个实心主按钮；说对象和后果，不讲原理；同一事实只说一次；危险按对象分级。
- 原生标题栏 + 顶部一层任务导航 + 单列内容 + 底部决策栏；移除活动栏、二级侧栏、彩色状态栏与 VS Code Dark+ 深色主题。
- 浅色配色、8px 卡片、6px 控件；Linux/安全/Windows 惯例与可访问性取舍写入 `UI_DESIGN.md`。
- 长解释移入应用内“帮助”；错误原文/日志从主界面移走；危险确认统一为目标 + 将删除/写入内容 + 后果 + 动词按钮。

### 8.2 实现摘要

- **外壳/主题**：`theme.rs` 重写为浅色语义 token + gpuikit 浅色主题；`main.rs` 使用原生标题栏与窗口标题“RBoot — Windows 装机工具”；`app.rs` 顶部导航（四个任务 + 帮助/日志）、单列居中、决策栏、帮助弹层、统一写入阻断（管理员不足 / 保护失败）、以管理员身份重启；去掉活动栏/侧栏/状态栏/自绘标题栏。
- **组件**：`widgets.rs` 的 `page_header`、`step_header`、浅色 tint `chip`、主按钮/危险按钮、`notice`/`banner`（完整换行，不再截断）；设备行改为单选圈 + 型号/容量/盘符/磁盘号；ISO 选择改为“Downloads/其他位置单行单选 + 从其他目录选择/去下载”。
- **启动盘**：目标 U 盘 → Windows 镜像 → 写入选项（GPT/MBR、卷标、MBR 时 Legacy、SHA-256 默认折叠）；主按钮“清空并制作启动盘”；确认框分别列出目标、ISO、格式与影响。
- **一键重装**：三标签改为三步向导（安装盘 → 磁盘与分区 → 系统设置），步骤条不可点击、用“上一步/下一步”前进；系统盘“重启后将清空”摘要；Ready 独立结果页（尚未清空、自动/手动引导、系统盘/布局/警告）+ 备份勾选 + 红色“重启并清空系统盘”；设置页长解释移除；确认框文案统一。状态机、Ready 快照、指纹、守卫/令牌、BootNext、20 秒撤销逻辑未改动。
- **下载 ISO**：去掉侧栏与重复状态；主按钮随阶段变“开始下载/暂停下载/继续下载/去制作启动盘/重试下载”；取消在进度面板；完成/失败/取消详情只在内容区出现一次；失败网络错误人话化。
- **磁盘工具**：目标磁盘列表进页面第 1 步；仅唯一可写 USB 自动选中（不自动选中内置数据盘）；受保护盘只读提示；内置盘需勾选、主按钮红色；确认框列出现有分区/重建结果/内置盘提醒。
- **帮助**：应用内帮助弹层（替换整个界面，避免底层导航误点）；点击遮罩或关闭按钮退出。
- **调试预览钩子（仅 debug）**：沿用 `RBOOT_PAGE` / `RBOOT_PREVIEW` / `RBOOT_RE_TAB` / `RBOOT_TEST_INSTANCE` / `RBOOT_DL_URL` / `RBOOT_USE_EXISTING` 等；新增 `RBOOT_FAKE_USB=1`、`RBOOT_FAKE_DATA_DISK=1` 注入假设备，仅用于无实体盘时的界面验证；发布版不包含这些分支。

### 8.3 自动化测试与构建

- `cargo test --locked --no-fail-fast`：**67 passed / 0 failed / 11 ignored**；`cargo check` 项目代码零警告（仅第三方 future-incompat 提示）。
- `cargo build --release --locked`：成功；**11,005,952 字节**；SHA-256 `967FA9FD58979E434BF9E96698DD27423E1244473AA4731E7E0BAEEB8818D971`。
- 日志：`target/test-artifacts/ui-redesign/cargo-test.log`、`cargo-release.log`；截图同目录。

### 8.3.1 CI / CD 修复与发布结果（2026-12-15）

- **首次 CI 失败原因**：CI/Release 仍固定 Rust 1.89.0，而锁定的 `gpui-util-gpui-unofficial 1.32.0` 使用 `slice::as_array`（Rust 1.93 稳定），随后 `gpui-macros-gpui-unofficial 1.32.0` 使用 `str::trim_prefix`（Rust 1.100 稳定）。用 Rust 1.93.0 实跑 `cargo check --locked` 复现第二个错误，确认最低工具链为 Rust 1.100。
- **修复**：`Cargo.toml` 的 `rust-version` 提升为 `1.100`；CI 与 Release 固定 Rust **1.100.1**（`dtolnay/rust-toolchain@be52e43a62bf64eb2a436df752ae83cd2f34e88b`）；README / REQUIREMENTS / FIX_REPORT 同步 MSRV 与说明；Release 说明补充“下载 ISO / UI 重构”。
- **验证**：
  - 本机 Rust 1.100.1：`cargo test --locked` 67 passed / 0 failed / 11 ignored；`cargo check --locked` 成功。
  - CI run `49532521331`（`f042516`）：**success**。
  - Release run `49533693361`（tag `v0.1.4`）：build / package / publish 全部 **success**；Release 已发布（非 draft / 非 prerelease）。
  - Release 资产与本机产物因构建环境差异字节略有不同，**以 Release 的 `SHA256SUMS.txt` 为准**：`rboot.exe` 11,009,024 字节 `cc012a96…b6e8`；zip 4,452,773 字节 `37cfcad7…4f2b`。

### 8.4 UI 验证（debug 构建，原生标题栏 1522×1106 @150% DPI）

- **非管理员**：Boot 页出现唯一“需要管理员权限”提示 + “以管理员身份重新启动”按钮；目标/镜像仍可浏览；决策栏“还差：管理员权限”，主按钮禁用；保护失败时写入禁用（不显示原始 `os error 5`）。截图 `boot-admin-required.png`。
- **管理员 + 假 U 盘/ISO**：目标 U 盘行单选（SanDisk Ultra USB 3.0 · 32.0 GB · 磁盘 9 · E:）；ISO 两行单选、外部“其他位置”逻辑沿用；选定后决策栏显示“将清空 磁盘 9 · SanDisk… · 32.0 GB · E: / 写入 Windows11…iso · GPT · FAT32”，主按钮启用；确认框列目标/写入/格式/影响，红色“清空并制作”，取消后无任何操作。截图 `boot-admin-empty.png`、`boot-admin-selected.png`、`boot-confirm.png`。
- **一键重装**：步骤 1 选 U 盘/来源/ISO；步骤 2 显示“将被清空的硬盘”（磁盘 0 Samsung 1TB、Disk ID、分区图例）+ 新布局（整块盘只留 C: / 分一个 D:、预览）；步骤 3 仅保留必要字段与两行说明；底部“制作重装 U 盘”确认框（目标/写入/同时写入/数据删除/现在不动系统盘）；Ready 页（绿色“已就绪”、手动引导警告、系统盘/布局/U 盘、备份勾选、红色按钮禁用直到勾选）。“重新设置”与帮助弹层可正常返回。截图 `reinstall-step1.png`、`reinstall-layout.png`、`reinstall-settings.png`、`reinstall-ready.png`、`reinstall-confirm.png`。
- **下载 ISO**（调试直链）：`开始下载` → 运行（1%、92MB/8.5GB、速度、取消按钮，主按钮“暂停下载”）→ 暂停（进度停在 113.8MB，主按钮“继续下载”）→ 继续 → 取消（`.part` 已清理，主按钮“重新下载”）；用已存在 ISO 触发完成态（“ISO 已就绪并选中”、文件名/9.1GB/路径/打开目录/去一键重装，主按钮“去制作启动盘”）。截图 `download-idle.png`、`download-running.png`、`download-paused.png`、`download-cancelled.png`、`download-completed.png`。
- **磁盘工具**：管理员下列出系统盘（受保护）与假内置数据盘；不自动选中；点击数据盘后出现清空方式/文件系统/分区表/卷标/快速格式化/非 USB 勾选；未勾选时决策栏“还差：勾选…”，勾选后主按钮变红；确认框列出 D:/E: 现有分区、将重建为 NTFS/GPT/卷标、内置盘提醒；取消不执行。受保护盘选中时显示“只能查看”且无步骤 2。截图 `format-selected.png`、`format-protected.png`。
- **帮助**：四页通用；顶部“帮助”打开后替换整个界面，底层导航不可点；点击遮罩或关闭按钮返回原页面/状态。截图 `help.png`。
- **确认框**：Boot、重装制作、磁盘整盘重建均使用统一结构；重装重启确认框未点击（避免真实重启），文案已更新为“重启并清空系统盘？”与倒计时/取消说明。

### 8.5 未覆盖 / 限制

- **没有确认真实写盘、格式化、重装重启**：本轮所有确认框均取消；假 U 盘/数据盘只用于界面验证，未向任何物理盘写入。真实任务仍依赖既有 VHD e2e / Win10 Legacy VM 验证。
- **倒计时/重启/Ready→重启流程**未在本轮做 UI 点击验证（会真实重启）；`do_reboot`、`cancel_countdown`、`tick` 未改动（除失败提示补充残留令牌处理建议），仍以既有测试与指南说明为准。
- **UEFI/GPT 与 Win11 24H2+ 的 VM 端到端安装仍未完成**；本轮只做界面与只读验证。
- 自绘列表行/设备行/步骤条未完整接入 Tab 焦点与键盘选择；帮助面板未绑定 Esc；文件选择对话框仍使用 gpui 默认目录。
- 界面验证依赖 `RBOOT_FAKE_USB` / `RBOOT_FAKE_DATA_DISK`（debug only）与 UAC 提权脚本；发布版没有假设备。
- 第 7 节的旧 UI 截图保留为功能验证历史，界面已由第 8 节取代。

> 修复与验证总表见 [FIX_REPORT.md](FIX_REPORT.md)。测试日志与截图在 `target/test-artifacts/`（构建产物目录，不进版本库）。
