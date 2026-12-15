# RBoot 审计报告 08：安全防护、平台辅助、构建发布与文档一致性

- 审计对象：`D:\Github\RBoot`，HEAD `8986468`（v0.1.3 + 1 个未发布修复）
- 审计日期：2026-12-15
- 审计范围：`src/winutil.rs`、`src/usb.rs` 保护逻辑、`src/logging.rs`、`src/main.rs`、`src/disk.rs`、`src/diskinfo.rs`、`src/reboot.rs`、`src/writer.rs`（保护/注入/引导部分）、`src/iso.rs`、`src/download.rs`、`src/fmt.rs`、`src/wim.rs`、`src/pipeline.rs`、`src/unattend.rs`（守卫/生成/清理）、`src/app.rs`、`src/app/boot.rs`、`src/app/reinstall.rs`、`src/app/format_page.rs`、`src/app/common.rs`、`build.rs`、`assets/rboot.rc`、`Cargo.toml`、`.cargo/config.toml`、`.github/workflows/*.yml`、`README.md`、`docs/REQUIREMENTS.md`、`docs/REINSTALL_GUIDE.md`、`.gitignore`
- 审计方法：只读源码审阅；用 `cargo metadata --locked`、`cargo tree --target x86_64-pc-windows-msvc` 核对依赖图与 MSRV；下载并只读检查 GitHub Release v0.1.3 的 `rboot.exe` / zip / `SHA256SUMS.txt`（版本资源、清单、图标、导入表、字符串、签名）；对照 Cargo / Rust / Microsoft Learn / GitHub Actions 官方文档。未修改源码，未运行任何写盘操作。
- 环境限制：本机只有 `stable-x86_64-pc-windows-gnu`（rustc 1.100.1），没有 MSVC 链接器、`fxc.exe` 与 Windows SDK，`target/` 中没有 HEAD 的 release 产物，因此 **HEAD 本身未重新构建/未运行测试**；v0.1.3 发布产物已实测。行号均指 HEAD `8986468`。

## 结论摘要（Top findings）

1. **已发布的 v0.1.3 不包含 HEAD 的应答文件修复**：标签 `v0.1.3` 指向 `c6bc839`，HEAD `8986468` 的 “split per-partition drive-letter commands” 未进入任何标签；v0.1.3 二进制中仍是 272 字符的单条 PowerShell 盘符命令（超过 `RunSynchronousCommand\Path` 的 259 字符上限），自定义新增分区的一键重装会在 specialize 阶段被 Setup 拒绝。`Cargo.toml`/`rboot.rc` 版本仍是 0.1.3，发布校验只验 `ProductName`，不验 tag 与版本资源是否一致。
2. **“fail-closed” 与 “二次核对保护状态” 的文档强于实现**：引导分区扫描是尽力而为（`unwrap_or(true/false)`、`continue`），读不到布局时不会置为受保护；最终读写句柄只复核设备身份，不再复核保护集；临时目录检测失败会放行。
3. **受保护机制的薄弱点**：重装目标盘取自 `%SystemDrive%` 环境变量且未与受保护集合交叉校验；`explorer.exe` 用无路径名启动（Rust 会先搜 rboot.exe 所在目录，存在同目录劫持/本地提权面）；UAC 重提权直接用 `format!("\"{a}\"")` 拼参数且 `env::args()` 遇非 Unicode 参数会 panic。
4. **BootNext 撤销失败被忽略，文档却建议 `shutdown /a`；清理只在 RBoot 启动时发生**：外部 `shutdown /a` 不会清除已写入的 `BootNext`，`cleanup_stale` 只在下次启动 RBoot（且已提权）时运行，之前任何一次重启都可能进入清盘流程。与 `docs/audit/06-reboot-hijack.md` 的 H-1 同源，本报告将其定为高（详见 S-05）。
5. **明文密码残留**：`autounattend.xml.rboot-bak` 不会在重装后清理；Windows Setup 会把应答文件缓存到 `%WINDIR%\Panther`（微软建议交付前删除），而指南/UI 文案称“已删除（含明文密码）”。
6. **构建/发布合规**：`rust-version = "1.88"` 但 Windows 依赖图中 `uuid 1.29.3` 与 `smol_str 0.3.7` 要求 Rust 1.89；README 未写 Rust 版本/`GPUI_FXC_PATH`。发布 zip 只有 `rboot.exe` + `README.md`，不含 README 要求先读的 `REINSTALL_GUIDE.md`；仓库与发布包均无 `LICENSE`/第三方声明；Release 正文没有未签名提示。发布版清单实际是 `asInvoker`，`release.yml` 注释所称“管理员清单”不成立。
7. **README 与代码三处相反**：新分区盘符并不通过 `<Letter>` 设置（测试明确断言无 `<Letter>`）；`autounattend.xml` 不是改名 `.done` 而是删除；守卫失败执行的是 `wpeutil shutdown`（关机并原地等待）而非 `wpeutil reboot`。
8. **日志裁剪按文件名排前缀**：`crash-*` < `job-*` < `note-*`；已有 30 个日志时，新写入的崩溃日志会被立即删掉，panic 钩子给出的路径随即失效。
9. **ARM64 声明与 x64-only 发布/仿真检测不一致**：`docs/REQUIREMENTS.md:9` 写“兼顾 ARM64 镜像识别”，但 Release 只构建 x64；x64 程序在 ARM64 上以仿真运行时 `GetNativeSystemInfo` 返回 AMD64，`native_arch()`/`native_boot_file()` 会把 ARM64 镜像拒绝、把 x64 启动文件当成“原生”文件；README 未说明 ARM64 不支持（详见 S-13）。

## 一、确认无误项

> 以下为经代码/产物核实、未发现问题的部分；与问题清单的交叉引用表示“主体正确但有边界问题”。

| 领域 | 确认结论 | 依据 |
|---|---|---|
| 受保护磁盘的顶层 fail-closed | Windows 目录用 `GetSystemWindowsDirectoryW`（不信任环境变量），映射失败、取不到目录、程序位置解析失败、系统盘是 VHD（bus 15）时 `protected_disks()` 返回 `Err`；`enumerate_all` 此时把全部磁盘标为受保护，`verify_disk` 直接拒绝；界面有红色 fail-closed 提示。 | `src/usb.rs:270-345`、`src/usb.rs:353-356`、`src/usb.rs:431-435`、`src/app/boot.rs:122-136`；边界见 S-01/S-02/S-09 |
| 跨多盘动态卷拒绝 | 卷→盘用 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 取全部 extent；`system_disk()` 要求唯一磁盘；`volumes_on_disk` 发现卷同时跨越目标盘与其它盘即报错；分区格式化要求 `letter_disks_checked == [目标盘]`。 | `src/usb.rs:155-184`、`src/disk.rs:90-108`、`src/diskinfo.rs:245-258`、`src/formatter.rs:97-101`；边界见 S-10 |
| 写入前身份校验与锁定 | `verify_disk` 先核对保护集；`lock_disk` 在卸载卷之前用只读句柄、在写入之前用最终读写句柄各做一次型号/序列号/容量/总线校验；卷逐一 `FSCTL_LOCK_VOLUME` + `FSCTL_DISMOUNT_VOLUME`；非 USB 盘锁定失败即中止，不强制卸载；发布版 `allow_vhd` 恒为 false。 | `src/usb.rs:414-455`、`src/disk.rs:117-166`；边界见 S-08 |
| 系统 DLL 安全加载 | `wimgapi.dll` / `fmifs.dll` 均以 `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` 加载，调用方检查空句柄，`GetProcAddress` 使用窄字符串，用后 `FreeLibrary`；本机 `C:\Windows\System32` 确认存在这两个 DLL。 | `src/winutil.rs:196-200`、`src/wim.rs:40-150`、`src/fmt.rs:83-110`；本机实测存在；残留风险见 S-03 |
| Win32 封装与 IOCTL 结构 | `Handle` RAII/有效性判断、`wide`、`write_all` 分块、4096 对齐缓冲、`FILE_FLAG_NO_BUFFERING\|WRITE_THROUGH` 下的扇区对齐检查与范围检查；按 `windows-sys 0.61.2` 核对 `STORAGE_DEVICE_DESCRIPTOR`、`VOLUME_DISK_EXTENTS`、`DRIVE_LAYOUT_INFORMATION_EX`、`DISK_GEOMETRY_EX` 的偏移与长度均正确。 | `src/winutil.rs:17-154`、`src/usb.rs:107-175`、`src/disk.rs:172-211`、`src/diskinfo.rs:113-188`；共享模式问题见 S-08 |
| MBR/GPT 与 FAT32 写入 | MBR 签名随机、活动分区、CHS；GPT 保护性 MBR、主/备份表与 CRC32、1 MiB 对齐、分区末尾向下取整、写入顺序（先备份后主表）；CRC32 有 known-answer 测试；FAT32 数据区对齐有单测。 | `src/disk.rs:213-334`、`src/fat32.rs:190-264` |
| 发布产物 v0.1.3（实测） | 下载的 `rboot.exe` 为 10,713,600 字节（约 10.2 MB，README “约 10 MB”属实）；SHA-256 与 `SHA256SUMS.txt` 及 GitHub 资产页一致；`ProductName=RBoot`、`FileVersion/ProductVersion=0.1.3.0`；图标为 RBoot logo（32×32 提取可见）；清单为 `asInvoker` + `PerMonitorV2` + `Common-Controls`；导入表 30 个 DLL 全为 Windows 系统 DLL，无 `VCRUNTIME140`/`MSVCP140`/`ucrtbase`/`api-ms-win-crt-*`；`Get-AuthenticodeSignature` 为 `NotSigned`，README 未签名提示属实。 | Release v0.1.3 资产与 `rboot.exe` 实测；`assets/rboot.rc:6-32`；`Cargo.toml:3` |
| 资源/图标/版本/清单关系 | `assets/rboot.ico` 含 16/24/32/48/64/128/256 共 7 帧，与 `make_icon` 输出尺寸一致；`rboot.rc` 的 `1 ICON` 与 gpui `load_icon()` 的 `LoadImageW(..., MAKEINTRESOURCE(1), IMAGE_ICON)` 对应；版本号与 `Cargo.toml`、UI 状态栏 `env!("CARGO_PKG_VERSION")` 一致；`build.rs` 对 rc/ico/build.rs 设了 rerun；gpui 默认 feature `windows-manifest` 已启用，清单由 gpui 提供（rboot.rc 无清单）。 | `assets/rboot.ico` 实测、`assets/rboot.rc:4-32`、`src/app.rs:38,602`、`build.rs:1-8`；gpui-unofficial 1.14.2 `build.rs`/`resources/windows/gpui.manifest.xml`；说明见 B-02 |
| Cargo 依赖锁定 | `gpui-unofficial =1.14.2`、`gpui-platform-gpui-unofficial =1.14.2`、`gpuikit =0.9.0` 均为精确固定；`Cargo.lock` 已提交；`cargo metadata --locked` 成功；`.cargo/config.toml` 为 Windows 设置 `+crt-static`；release 配置 `opt-level="s"`、`lto="fat"`、`codegen-units=1`、`strip=true`、`panic="unwind"`；edition 2024 与 Rust 1.88 匹配。 | `Cargo.toml:1-57`、`Cargo.lock`、`.cargo/config.toml:1-2`；MSRV 问题见 B-01 |
| CI 基础步骤 | `fxc.exe` 定位逻辑设置 `GPUI_FXC_PATH`，与 gpui-windows 的 `find_fxc_compiler()` 读取的变量名一致（也绕开了它 `where.exe` 多行输出问题）；`cargo test --locked` 不运行 `#[ignore]` 的磁盘/联网测试；随后 `cargo build --release --locked`；缓存用 Swatinem/rust-cache。 | `.github/workflows/ci.yml:20-41`；gpui-windows 1.14.2 `build.rs:114-140`；`#[ignore]` 清单已核对 |
| Release 基本机制 | `v*` 标签触发；`workflow_dispatch` 只产 artifact 不发布；`SHA256SUMS.txt` 同时覆盖 exe 与 zip；上传并发布 exe/zip/SHA；zip 名与 tag 对应。 | `.github/workflows/release.yml:3-10,42-90`；Release v0.1.3 实测 |
| 守卫/令牌（WinPE） | `armed.flag` 一次性令牌在检查通过并完成倒计时后才改名为 `fired.flag`，改名失败仍中止；Disk ID 子串匹配、`detail disk` 判 USB；找不到 guard 脚本时 `wpeutil shutdown` + 长等待且不返回 Setup；`wpeutil UpdateBootInfo` 在读取 `PEFirmwareType` 之前；无 `findstr`；每步写 `rboot\guard.log`；失败后 `:hold` 循环不返回。 | `src/unattend.rs:699-822`、测试 `1067-1086`；边界见 D-02 |
| unattend 生成/校验 | 只写一个 `DiskID` 且只对该盘 `WillWipeDisk=true`；用户输入/标签/路径经 `xml_escape` 与字符校验；无 `<Letter>`；盘符补设在 specialize 与 FirstLogonCommands 各一次；259 字符上限有回归测试；`$OEM$` 的 `SetupComplete.cmd` 合并幂等且保留用户脚本；`blank.ico` 为合法全透明多尺寸 ICO。 | `src/unattend.rs:276-291,406-520,661-698,858-867`、测试 `1004-1086`；文档偏差见 D-01 |
| 下载基本安全 | 初始 URL 强制 `https://` 且主机为 `microsoft.com`/`*.microsoft.com`/`*.azureedge.net`（拒绝 `microsoft.com.evil.com`）；native-tls；下载文件名只允许 `[A-Za-z0-9._-]`、必须 `.iso`、≤120、非点开头、排除保留设备名；续传校验 `Content-Range` 起点；416 有完成/重试分支；最终长度与 SHA-256；日志只打印去 query 的直链，不记录会话 ID；不含密码。 | `src/download.rs:280-304,353-453`、`src/pipeline.rs:76,91`；边界见 S-11 |
| 界面/退出保护 | `on_window_should_close` 在任务进行中或重启倒计时中返回 false 并提示；任务期间不重扫磁盘、`set_disks` 丢弃过期结果、禁止切页；worker 外层 `catch_unwind`；磁盘工具受保护盘仅查看、非 USB 盘额外勾选确认；启动盘/格式工具/重装默认 GPT，Legacy 重装用 MBR。 | `src/main.rs:63-67`、`src/app.rs:285-297,335-373,400-420`、`src/app/format_page.rs:248-270,318-320,343-361`；边界见 D-04 |
| 一次性启动项字节层（与 06 报告一致） | `EFI_LOAD_OPTION`、`HD/File/End` 设备路径、MBR 签名/GPT 分区 GUID 来源与字节序、`BootNext` 的 UINT16 LE、权限启用与 `ERROR_NOT_ALL_ASSIGNED` 检查、关机参数与原因字、以及“不写 BootOrder”均经 `docs/audit/06-reboot-hijack.md` 独立字节复算/规范核对确认正确；README 27 的“短格式设备路径 + BootNext、不改 BootOrder”与代码一致（边界/固件差异见 S-05/S-13/D-06）。 | `src/reboot.rs:28-267`；`docs/audit/06-reboot-hijack.md` §2、§3 |
| 仓库卫生 | `.gitignore` 仅忽略 `target/`；`Cargo.lock` 已跟踪；无日志/ISO/密钥入库；Release 产物只在 CI 生成。 | `.gitignore:1-2`、`git ls-files` |

## 二、问题清单

- 级别：高 = 发布/数据安全/提权等重大影响；中 = 明确缺陷或安全加固缺口；低 = 边界、健壮性、文档偏差。
- 置信度：高 = 代码/产物直接确认；中 = 依赖运行时/固件/环境假设；低 = 推测或未验证。
- 类型：确认问题 / 风险 / 文档偏差。

| ID | 类型 | 级别 | 置信度 | 位置 | 摘要 |
|---|---|---|---|---|---|
| S-01 | 确认问题 + 文档偏差 | 中 | 高 | `src/usb.rs:327-343`；`README.md:62` | 引导分区保护为尽力而为，非 fail-closed |
| S-02 | 风险 | 中 | 中 | `src/diskinfo.rs:246-258`；`src/app/reinstall.rs:722-758` | 重装目标盘信任 `%SystemDrive%`，未与保护集交叉校验 |
| S-03 | 风险 | 中 | 高 | `src/logging.rs:88-92`；`src/app.rs:593-601` | `explorer.exe` 无路径启动，可被应用目录同名文件劫持 |
| S-04 | 风险 + 文档偏差 | 低 | 高 | `src/winutil.rs:180-195`；`src/main.rs:27-34` | UAC 参数转义不合规、`args()` panic、`RBOOT_NO_ELEVATE` 注释不符 |
| S-05 | 确认问题 + 文档偏差 | 高 | 高 | `src/reboot.rs:246-252`；`src/app/reinstall.rs:902-945`；`src/main.rs:35-42`；`docs/REINSTALL_GUIDE.md:45` | 撤销 BootNext 的错误被忽略；指南建议的 `shutdown /a` 会留下 BootNext；清理只在启动时 |
| S-06 | 确认问题 + 文档偏差 | 中 | 高 | `src/writer.rs:577-584`；`src/unattend.rs:483-488`；`docs/REINSTALL_GUIDE.md:43,51` | 明文密码可残留在 `.rboot-bak`（及 Panther 缓存） |
| S-07 | 确认问题 | 中 | 高 | `src/writer.rs:529-532,568-571`；`src/app/reinstall.rs:655-716,902-915` | 已有 NTFS/exFAT UEFI 盘：提示“手动”，实际仍自动写 BootNext |
| S-08 | 文档偏差 + 风险 | 低 | 高 | `src/disk.rs:122-165`；`src/winutil.rs:44-51`；`README.md:43,63` | 最终句柄未复核保护集；物理盘共享模式并非“独占” |
| S-09 | 确认问题 + 文档偏差 | 低 | 高 | `src/usb.rs:222-228,444-449`；`README.md:64` | 临时目录检测失败即放行；`\\.\` 设备路径被当作网络路径 |
| S-10 | 文档偏差 + 风险 | 低 | 中 | `src/disk.rs:90-108`；`src/diskinfo.rs:245-258`；`src/app/reinstall.rs:724-726` | “存储空间直接拒绝”口径偏强，未显式拒绝 bus 16 |
| S-11 | 风险 | 中 | 高 | `src/writer.rs:464-482,269-277`；`src/pipeline.rs:96-117`；`src/download.rs:280-304` | ISO 信任链：无签名校验的 bootsect 以管理员运行；校验后按路径重开；重定向/白名单偏宽 |
| S-12 | 风险（加固） | 低 | 高 | `src/unattend.rs:226-228,721-722,753-755` | `disk_id` 未做格式校验即拼入 guard.cmd |
| S-13 | 确认问题 + 文档偏差 | 中 | 高 | `docs/REQUIREMENTS.md:9`；`src/diskinfo.rs:296-305`；`src/reboot.rs:150-159`；`.github/workflows/release.yml` | ARM64 声明 vs 仅 x64 发布 + 仿真下 `GetNativeSystemInfo` 误判 |
| B-01 | 确认问题 + 文档偏差 | 中 | 高 | `Cargo.toml:5`；`Cargo.lock:5172,5971`；`README.md:88` | 声明 MSRV 1.88，锁定依赖实际需要 1.89；README 无 Rust 要求 |
| B-02 | 确认问题 + 文档偏差 | 高 | 高 | `v0.1.3` 标签 / `HEAD 8986468`；`.github/workflows/release.yml:44-50` | 已发布 v0.1.3 缺 HEAD 修复；版本/tag 不联动；发布校验弱；“管理员清单”不成立 |
| B-03 | 确认问题 + 文档偏差 | 中 | 高 | `.github/workflows/release.yml:53,83-90`；`README.md:57-58`；`Cargo.toml:7` | 发布包缺 REINSTALL_GUIDE、LICENSE/第三方声明；Release 正文无未签名提示 |
| B-04 | 风险 | 低 | 高 | `.github/workflows/release.yml:9-10,20-24,65,76` | Actions 未固定 SHA；workflow 级 `contents: write` 过宽 |
| B-05 | 文档偏差 + 确认 | 低 | 高 | `.github/workflows/ci.yml:3-6`；`.github/workflows/release.yml:36-37`；`README.md:56` | “每次推送”不符；release 不跑测试；MSRV 未测 |
| L-01 | 确认问题 + 文档偏差 | 中 | 高 | `Cargo.toml:57`；`src/logging.rs:68-78`；`src/app.rs:407-413` | 注释称 release `panic=abort`，实际 `unwind`；钩子文案与 worker `catch_unwind` 矛盾 |
| L-02 | 确认问题 | 中 | 高 | `src/logging.rs:25-35,65,100` | 裁剪按文件名前缀排序，新 crash 日志可能被立即删除 |
| D-01 | 文档偏差 | 中 | 高 | `README.md:23,25,26`；`src/unattend.rs:477-488,180` | `<Letter>`、`.done`、`wpeutil reboot` 三处与代码相反 |
| D-02 | 文档偏差 | 低 | 高 | `src/unattend.rs:734-744,786-787,805-807`；`docs/REINSTALL_GUIDE.md:21,25,30,41` | 固件未知继续 vs “必须全部通过”；10 秒/60 秒时间描述偏差 |
| D-03 | 文档偏差 | 低 | 高 | `docs/REQUIREMENTS.md:36,68-75` | R9 行含控制字符损坏；“原有同名文件自动备份”过度；状态表不全 |
| D-04 | 文档偏差 | 低 | 高 | `docs/REQUIREMENTS.md:73`；`src/app.rs:126-128`；`src/app/format_page.rs:71-72` | “Legacy BIOS 自动回落 MBR” 只有重装实现 |
| D-05 | 文档偏差 | 低 | 高 | `docs/REQUIREMENTS.md:43`；`src/app/format_page.rs:205,321-323` | “FAT32 不受 32GB 限制”在“仅格式化分区”模式不成立 |
| D-06 | 文档偏差 | 低 | 高 | `README.md:102-112` | 已知限制未覆盖 ESD>4GB、USB 系统盘、NTFS 已有盘、备份明文、UAC 取消等 |
| D-07 | 文档偏差 | 中 | 高 | `README.md:27,33,104,106`；`docs/REQUIREMENTS.md:9,31` | 一次性启动项/清理/ARM64 的承诺与代码、06 报告不完全一致 |

### A. 安全防护与平台辅助

#### S-01 引导分区保护不是 fail-closed（中 / 高置信）

- **位置**：`src/usb.rs:327-343`（`328` 的 `unwrap_or(true)`、`334-340` 的 `continue`/`unwrap_or(false)`）；`src/usb.rs:270-272`；`README.md:62`。
- **问题**：第 5 步“引导分区所在的其它磁盘”只在系统盘布局成功读出且判定无引导分区时才扫描；系统盘布局读取失败被 `unwrap_or(true)` 当作“系统盘有引导分区”而跳过扫描；其它盘的打开/描述符/布局读取失败分别 `continue`/`unwrap_or(false)`，直接视为“无引导分区”。`%SystemDrive%` 映射失败也被忽略（`307-312`）。这与 `README.md:62` 和函数注释“任何一项无法解析就返回 Err、所有磁盘受保护”不符。
- **影响**：当某块承载 ESP/活动分区的非 USB 盘因 IOCTL 失败、布局不可读、磁盘忙等原因未被写入 `protected` 时，磁盘工具仍可能把它列为可格式化目标（`formatter::run_inner` 只依赖同一套 `protected_disks()`）；系统盘本身仍受保护，但“引导分区所在的其它磁盘”这一子规则实际是 best-effort。触发概率低，后果为误删引导盘/其它系统。
- **证据**：上述代码；`README.md:62`；`usb.rs:270-272` 注释（“任何一项无法解析就返回 Err”）。
- **修复建议**：把引导分区扫描改成 fail-closed：任一候选盘 `open_phys_ro`/`query_descriptor`/`read_layout` 失败时返回 `Err`（或至少让 `protected_disks` 返回聚合错误，使所有磁盘受保护）；系统盘布局读取失败直接 `Err`；`%SystemDrive%` 映射失败同样置错。同步修正 README（若坚持 best-effort，则必须删去“任何一项无法解析→所有磁盘受保护”）。

#### S-02 重装目标盘信任 `%SystemDrive%` 且未与保护集合交叉校验（中 / 中置信）

- **位置**：`src/diskinfo.rs:246-258`；`src/app/reinstall.rs:722-758`；对照 `src/usb.rs:292-304`。
- **问题**：`system_disk()` 用 `std::env::var("SystemDrive").unwrap_or("C:")` 取盘符（读不到则猜 C:），再取该盘符的唯一物理盘、`read_layout` 与 `DiskID`；它没有调用 `GetSystemWindowsDirectoryW`，也没有把结果与 `protected_disks()` 交叉校验。`build_reinstall_cfg` 只检查 `sys.bus == 7`、与所选 U 盘不同盘、容量 ≥40GB，未检查 `sys.disk.is_protected` 或该盘是否在受保护集合中。`do_reboot` 的二次核对也只是再次调用同一个 `system_disk()` 并比较盘号/Disk ID。
- **影响**：若 `SystemDrive` 被用户级环境变量/启动器改写，或系统环境异常（Windows 目录与 `SystemDrive` 不一致），重装配置会指向另一块内部盘；UI 会把它标为“系统盘”、最终确认框列出其分区，用户确认后 WinPE 会按该盘的 Disk ID 清盘。属于较低概率但后果严重的“目标选择未 fail-closed”问题。
- **证据**：上述代码；`README.md:24,62` 声称用 API/受保护判定保护系统盘；`GetSystemWindowsDirectoryW` 的语义见 <https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getsystemwindowsdirectoryw>。
- **修复建议**：`system_disk()` 优先用 `GetSystemWindowsDirectoryW`（与 `usb::protected_disks` 保持一致），仅在失败时回退；在 `build_reinstall_cfg` 中要求 `usb::protected_disks()?.contains(&sys.disk.number)`，否则拒绝；`do_reboot` 同样校验。UI 显示 Windows 目录所在盘与 `SystemDrive` 不一致时的警告。

#### S-03 `explorer.exe` 无路径启动 + 便携 exe 应用目录搜索残留（中 / 高置信）

- **位置**：`src/logging.rs:88-92`；`src/app.rs:593-601`（状态栏“日志”按钮调用 `logging::open_dir()`）；对照 `src/winutil.rs:196-200`（仅 wimgapi/fmifs 做了 System32 限定）。
- **问题**：`Command::new("explorer.exe").arg(dir).spawn()`。按 Rust 当前文档，Windows 上 `Command` 对非绝对路径的搜索顺序为：显式 PATH → **当前可执行文件所在目录** → System32 → Windows 目录 → 父进程 PATH；`explorer.exe` 位于 `C:\Windows`，因此只要 rboot.exe 同目录存在恶意 `explorer.exe`，点击“日志”就会以管理员身份执行它。Rust 已不搜索 cwd，但应用目录仍在第 2 位。此外 rboot.exe 的导入表 DLL（d3d11、dwrite 等）由 Windows 加载器按 SafeDllSearchMode 先搜应用目录；从 Downloads/Desktop 等用户可写目录运行未签名的便携 exe，本身存在 app-dir DLL 植入面；显式 System32 加载只覆盖 wimgapi/fmifs。
- **影响**：本地中完整性攻击者若能写入 rboot.exe 所在目录（例如用户把单文件放在 Downloads 后运行），可在 RBoot 提权后通过同目录 `explorer.exe` 获得高完整性代码执行（需用户点击“日志”）；同目录 DLL 植入则可能在启动/加载时触发。属于本地提权面，不是远程漏洞。
- **证据**：Rust `Command::new` 平台行为（<https://doc.rust-lang.org/stable/std/process/struct.Command.html#method.new>）；`CreateProcessW` 搜索顺序（<https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessw>）；DLL 搜索顺序（<https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order>）。
- **修复建议**：用 `GetSystemWindowsDirectoryW` 得到 `%SystemRoot%` 后以绝对路径启动 `explorer.exe`（或 `SHOpenFolderAndSelectItems`）；不要依赖 PATH/应用目录。针对便携形态：在 README/发布页明确建议放到管理员专用目录、升级为已签名安装包；评估在 `main` 早期调用 `SetDefaultDllDirectories`/`SetDllDirectory`（注意必须在导入 DLL 加载前生效，故需结合安装方式/签名）。至少不应把“系统 DLL 安全加载”表述为覆盖全部 DLL 加载面。

#### S-04 UAC 重提权参数拼接、非 Unicode 参数与 `RBOOT_NO_ELEVATE`（低 / 高置信）

- **位置**：`src/winutil.rs:180-195`；`src/main.rs:27-34`；`README.md:50,55`。
- **问题**：`relaunch_as_admin()` 用 `std::env::args().skip(1).map(|a| format!("\"{a}\""))`。Windows 命令行解析（`CommandLineToArgvW` 规则）要求对内嵌 `"` 用反斜杠转义、对结尾 `\` 加倍；直接包引号在参数含 `"` 或以 `\` 结尾时会错位。其次 `env::args()` 在任一参数不是合法 Unicode 时 panic；`current_exe().to_string_lossy()` 会把无法表示的 UTF-16 路径替换成 U+FFFD，导致 UAC 重启用错路径/失败。第三，`main.rs:27` 注释称“开发时可设 `RBOOT_NO_ELEVATE=1` 跳过”，实际判断只在 `!cfg!(debug_assertions)`（release）内生效；debug 构建无论是否设该变量都跳过自动提权，release 却会因该环境变量静默跳过提权，README 未记录。UAC 被取消时 `ShellExecuteW` 返回 ≤32，程序继续以非管理员运行，仅靠界面状态/警告提示。
- **影响**：RBoot 目前不消费命令行参数，故参数错位/注入的影响面主要是“重启后的参数被破坏或启动失败”；非 Unicode 路径下提权失败；隐藏环境变量可让发布版以非管理员运行（降低权限，不构成提权）；UAC 失败缺少明确错误提示。
- **证据**：Rust `env::args` 文档（“Panics if any argument is not valid Unicode”，<https://doc.rust-lang.org/std/env/fn.args.html>）；Rust Windows 参数 splitting（<https://doc.rust-lang.org/std/process/index.html#windows-argument-splitting>）；`ShellExecuteW` 返回值（<https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shellexecutew>）。
- **修复建议**：RBoot 不需要参数时直接不转发（或改用 `args_os` + 正确的 Windows 引号转义函数）；用 `OsStr` 直接构造宽字符串而非 `to_string_lossy()`；`RBOOT_NO_ELEVATE` 仅在 debug 生效（`cfg!(debug_assertions) && ...`）或明确文档化；`ShellExecuteW` 失败时弹窗说明“未获得管理员权限，写入功能不可用”，而非仅依赖状态栏。

#### S-05 撤销 BootNext 的错误被忽略；指南的 `shutdown /a` 会留下 BootNext；清理只在启动时（高 / 高置信）

- **位置**：`src/reboot.rs:246-252`（`disarm` 为无返回值、内部忽略错误）；`src/app/reinstall.rs:902-930`（`reboot_now` 失败时 `disarm(sl)` 忽略结果）；`src/app/reinstall.rs:932-945`（`cancel_countdown` 中 `disarm` 忽略结果）；`src/main.rs:35-42`（`cleanup_stale` 只在进程启动、且 `is_elevated()` 时运行）；`src/reboot.rs:222-244`（只清 `BootNext` 指向的、描述含 `RBoot` 的项）；`docs/REINSTALL_GUIDE.md:45`。
- **问题**：`disarm` 中 `enable_privilege` 失败或 `set_efi_var` 写失败都被忽略；`cancel_countdown` 只要 `cancel_reboot()` 成功就把 UI 置为 Idle，即使清除 `BootNext`/`Boot####` 失败；`do_reboot` 在 `InitiateSystemShutdownExW` 失败时也忽略 `disarm` 结果。更关键的是指南第 45 行把“命令行 `shutdown /a`”列为取消方式，并称“下次启动 RBoot 会自动清理遗留的一次性启动项”：`shutdown /a` 只中止关机，不会清除已写入的 `BootNext`；`cleanup_stale` 只在下次启动 RBoot **且进程为管理员** 时运行（`main.rs:36`；若 UAC 被取消/`RBOOT_NO_ELEVATE` 则不清理），且只清 `BootNext` 仍指向 RBoot 项的情形。用户中止后若直接从开始菜单重启（U 盘仍插着），固件会按 `BootNext` 进入重装 U 盘；此时守卫令牌仍为 `armed.flag`（取消只动 NVRAM，不动 U 盘令牌），Disk ID 校验通过，清盘流程照常进行。另：`RebootPhase::Counting` 不在 `ends` 后自动迁移，外部中止后 UI 永远显示“将在 1 秒后重启”，`try_close` 又阻止关窗，用户可能用任务管理器结束进程再重启，恰好避开唯一会清理的状态。
- **影响**：用户以为已取消，下一次重启却可能开始清盘（后果为全盘清空；触发需“外部中止 + 未重新打开 RBoot 即重启”，故定级高而非无条件 Critical）；与“倒计时内可取消”“可中断”的安全承诺冲突。`disarm` 静默失败本身也会让“取消重启”失效。与 `docs/audit/06-reboot-hijack.md` 的 H-1、M-4、M-6 一致。
- **证据**：上述代码；`docs/REINSTALL_GUIDE.md:45`；Windows `shutdown` 命令语义（<https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown>）；`InitiateSystemShutdownExW` 返回成功不代表关机一定发生（<https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw>）；`docs/audit/06-reboot-hijack.md` §3 H-1/M-4/M-6。
- **修复建议**：让 `disarm` 返回 `Result`，`cancel_countdown`/`do_reboot` 检查并显示失败（例如“BootNext 未清除，重启前请重新打开 RBoot 清理/手动 bcdedit 删除”）；在关闭窗口/退出时也尝试清理；倒计时到期后若进程仍在运行，自动 disarm 并读回确认，UI 不要停在“1 秒”；实现 06 报告建议的“关机提交令牌”（仅在真正进入关机流程时让守卫放行），从根本上覆盖 `shutdown /a`、外部中止和提前重启；指南删除或改写 `shutdown /a` 建议（例如“用 `shutdown /a` 中止后，必须回到 RBoot 点击取消重启/重新启动 RBoot 以清除 BootNext，否则下一次重启仍会进入重装”）。

#### S-06 明文密码残留：`.rboot-bak` 不清理；Panther 缓存未处理；文档称“已被删除”（中 / 高置信）

- **位置**：`src/writer.rs:577-584`（已有 `autounattend.xml` 时改名为 `autounattend.xml.rboot-bak`）；`src/unattend.rs:483-488`（specialize 只 `del` 各盘根的 `autounattend.xml`，且要求同盘存在 `rboot\guard.cmd`）；`src/app/reinstall.rs:428`、`docs/REINSTALL_GUIDE.md:43,51`。
- **问题**：`.rboot-bak` 备份内容可能是上一次 RBoot 生成的应答文件（含 `PlainText=true` 的本地账户与 AutoLogon 密码），重装后的清理命令不会删除它；如果安装失败在 specialize 之前（例如 Setup 拒绝应答文件），主 `autounattend.xml` 也会保留。另有微软文档明确说明应答文件会在安装期间缓存到 `%WINDIR%\Panther`，建议交付前删除；RBoot 未清理该缓存。指南称“应答文件在 U 盘已被删除（含明文密码）”“安装进入新系统后该文件会被自动删除”，对备份/失败路径/Panther 均不成立。
- **影响**：重装后明文密码仍可能留在 U 盘 `.rboot-bak`（容易随 U 盘流转/交付）以及本机 `C:\Windows\Panther` 缓存（取决于 Setup 对各字段的清理）；与文档的“已清除明文密码”承诺不符。
- **证据**：代码；微软 “Security Considerations”（应答文件缓存到 `%WINDIR%\panther`，建议交付前删除）<https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-7/dd799265(v=ws.10)>；Windows Setup Automation Overview（Setup 缓存应答文件、按 pass 清理敏感数据）<https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh824950(v=win.10)>；发布版 v0.1.3 二进制字符串也确认存在 `autounattend.xml.rboot-bak`。
- **修复建议**：在 specialize/FirstLogon 清理 `autounattend.xml.rboot-bak`（或把备份写到用户明确选择、安装后不保留的位置）；清理 `%WINDIR%\Panther\unattend*.xml`（至少 RBoot 生成的/含 PlainText 的）；在失败/取消路径明确告知 U 盘仍含明文文件；修正指南与 UI 文案。

#### S-07 已有 NTFS/exFAT UEFI 启动盘：提示“手动选择”，实际仍自动写 BootNext（中 / 高置信）

- **位置**：`src/writer.rs:509-541`（`uefi_boot = is_fat && EFI 文件存在`，`529-532`）；`src/writer.rs:558-571`（注入时仅按“EFI 文件是否存在”告警，不检查 FAT）；`src/app/reinstall.rs:38-48`（`Ready` 无 `uefi_boot`）、`548-556`（面板提示）、`655-716`（就绪栏只按主机是否 UEFI）、`902-915`（`do_reboot` 仍调用 `target_for_drive`+`arm_next_boot`）；`src/reboot.rs:162-189`（`target_for_drive` 只检查文件存在）。
- **问题**：`probe_existing_usb` 明确认为“UEFI 固件只能读 FAT 分区”，因此对 NTFS/exFAT 的 Rufus UEFI:NTFS 类盘给出“没有 UEFI 启动文件：无法自动设置一次性启动项，重启时需手动选择”的提示（且文案把原因误说成没有文件）。但该 `uefi_boot` 结果没有传入 `Ready`/`on_prepared`；用户写入应答文件后，若主机是 UEFI，就绪栏显示“点击后设置一次性 UEFI 启动项并倒计时重启”，`do_reboot` 仍会调用 `target_for_drive`（只看 `\EFI\BOOT\bootx64.efi` 存在）并写入 `BootNext` 指向 NTFS 分区。固件通常读不了 NTFS，结果可能是引导失败后回落原系统或启动项尝试失败；同时守卫令牌仍 armed，`Boot0B07` 残留。
- **影响**：Rufus UEFI:NTFS 等“已有启动盘”场景与界面承诺不一致；用户以为会自动/或以为需手动，实际行为相反；可能产生一次失败的重启与残留 NVRAM 项。数据安全仍由守卫（Disk ID/令牌）兜底，不会直接误清盘。
- **证据**：上述代码；`README.md:28` 声称已有盘可沿用（仅排除 Ventoy）；`docs/REINSTALL_GUIDE.md:16`。
- **修复建议**：把 `uefi_boot`（及盘是否 FAT）纳入 `Ready`/`on_prepared` 与就绪栏逻辑；非 FAT 或缺少 EFI 文件时跳过 `arm_next_boot`，明确提示“手动选择该 U 盘（固件需支持从该文件系统启动）”；或直接拒绝写入非 FAT 的已有盘；统一面板/日志文案（说明是分区文件系统不受固件支持，而非“没有 EFI 文件”）。

#### S-08 最终句柄未复核保护集；物理盘共享模式并非“独占”（低 / 高置信）

- **位置**：`src/disk.rs:122-129`（卸载前：RO 身份 + `protected_disks`）、`154-165`（卸载后：最终 RW 句柄只 `check_identity` + `FSCTL_LOCK_VOLUME` 结果忽略）；`src/winutil.rs:44-51`（`FILE_SHARE_READ|FILE_SHARE_WRITE`）；`README.md:43,63`；`src/usb.rs:450-454`（返回时 `is_protected=false`）。
- **问题**：README 称“型号/序列号/容量/总线 + 保护状态，在卸载卷之前和写入之前（最终读写句柄）各核对一次”，实际保护集只在 `verify_disk` 和 `lock_disk` 卸载前检查；最终 RW 句柄只复核身份，不再调用 `protected_disks()`。`Handle::open` 对物理盘始终使用共享读写，最终句柄也不是独占打开；“对整盘加锁”调用 `FSCTL_LOCK_VOLUME` 且结果被忽略（该 IOCTL 主要面向卷句柄）。`verify_disk` 返回的 `is_protected` 恒为 false，`formatter.rs:48` 的检查实际是死代码（真正的拒绝发生在 `verify_disk` 内）。
- **影响**：卸载卷到最终写句柄之间若保护集发生变化（极低概率）不会被发现；其它管理员进程可并发打开物理盘（正常工作依赖卷卸载/卷锁）。文档“独占”“保护状态在最终句柄再核对”属于过度声明。
- **证据**：上述代码；`CreateFileW` 共享模式语义 <https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew>；`README.md:43,63`。
- **修复建议**：在最终 RW 句柄打开后再次调用 `protected_disks()`；最终句柄考虑 `dwShareMode=0`（若驱动/挂载流程允许）或明确文档化“卷锁+卸载，非句柄独占”；修正 README 关于“保护状态在最终句柄核对”的表述；删掉或利用 `verify_disk` 的 `is_protected` 返回值。

#### S-09 临时目录检测 best-effort；`\\.\` 路径被当作网络位置（低 / 高置信）

- **位置**：`src/usb.rs:444-449`（`if let Ok(d) = path_disks(&temp_dir()) ...`，失败即放行）；`src/usb.rs:216-251`（`222-228`：任何以 `\\` 开头的路径返回 `Ok(vec![])`）；`README.md:64`。
- **问题**：README 称“镜像所在盘 / 临时目录检测：路径经 canonicalize、卷 GUID、UNC 处理，无法确认时拒绝”。实际 ISO 路径（`extra_paths`）解析失败会拒绝，但 `temp_dir` 解析失败被静默忽略；`path_disks` 把 `\\.\C:\...`、`\\.\PhysicalDriveN` 这类设备命名空间路径（也以 `\\` 开头）当作 UNC/网络位置返回空集合，而不是 `Err`；`canonicalize` 失败回退 `absolute` 时也不解析 symlink/subst。
- **影响**：若 TEMP 位于目标 U 盘且其路径无法被解析为本地盘（例如设备路径形式），或候选路径以 `\\.\` 表示，拆分 WIM 的临时文件可能落在将被清空的盘上；仅影响目标盘上的临时数据，概率低，但与“无法确认时拒绝”不符。
- **证据**：上述代码；Windows 文件/设备命名空间 <https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>。
- **修复建议**：把 `\\.\` 前缀视为无法确认（返回 `Err`）；`temp_dir` 映射失败时按 fail-closed 拒绝（或至少明确降级并在 README 标注 best-effort）；对 `canonicalize` 失败且路径不是已存在文件的场景不要仅靠盘符猜测。

#### S-10 存储空间/单盘虚拟盘口径偏强，未显式拒绝 bus 16（低 / 中置信）

- **位置**：`src/disk.rs:90-108`（仅跨盘 extent 报错）；`src/diskinfo.rs:245-258`（仅 `disks.len()!=1`）；`src/app/reinstall.rs:724-726`（仅拒绝 bus==7 USB）；`src/usb.rs:318-325`（仅拒绝 bus==15 VHD 启动）；`README.md:63`。
- **问题**：跨多块磁盘的动态卷/存储空间确实会被拒绝（确认无误）；但“存储空间直接拒绝”的实现只覆盖“extent 跨盘”和“系统盘为 VHD”。`protected_disks` 与 `build_reinstall_cfg` 均未显式拒绝 `STORAGE_BUS_TYPE::Spaces(16)` 或 `Virtual(14)`；单盘/简单存储空间、或某些虚拟盘若只呈现一个 extent 且 `read_layout` 能给出非空 `disk_id`，可能进入整盘格式化或重装目标流程。实际能否引导/读写取决于 Storage Spaces 驱动与固件，未实测。
- **影响**：若目标盘/系统盘是存储空间成员或虚拟盘，可能破坏同池其它卷，或产生无法完成的清盘流程；文档的绝对化描述会误导。属低概率、需特定环境的风险。
- **证据**：上述代码；`src/diskinfo.rs:260-276` 的 `bus_name` 已能识别 16=存储空间却未用于拒绝；`README.md:63`。
- **修复建议**：对破坏性目标显式拒绝 bus 14/15/16（或仅在明确测试/确认后放行）；`system_disk`/`build_reinstall_cfg` 增加总线检查并与 `protected_disks` 一致；README 精确表述“跨多盘动态卷/存储空间”或列出已实测支持范围。

#### S-11 ISO 信任链：管理员执行镜像内 `bootsect.exe`、校验后按路径重开、下载白名单/重定向偏宽（中 / 高置信）

- **位置**：`src/writer.rs:464-482`（`bootsect.exe` 来自 ISO，`/nt60 /force /mbr`，以当前管理员进程运行）、`269-277`（MBR+Legacy 调用）；`src/pipeline.rs:96-117`（哈希比较后返回路径）；`src/iso.rs:46-118`（按路径重新 `OpenVirtualDisk` 挂载）；`src/download.rs:85-102`（`redirects(5)`）、`280-304`（域名白名单）、`353-453`（下载/哈希）。
- **问题**：(a) 用户可任选本地 ISO；在 MBR + Legacy BIOS 模式下 RBoot 会以管理员权限执行镜像内 `boot\bootsect.exe`，没有任何 Authenticode/签名或来源校验——恶意 ISO 或篡改 ISO 可直接获得管理员代码执行。(b) 若填写期望 SHA-256，校验发生在 `pipeline::prepare_iso`，之后 `writer::run` 仍按路径重新挂载/读取；哈希与挂载之间的 TOCTOU 可被本地有写权限的攻击者利用（本地 ISO 默认不计算哈希）。(c) 下载 URL 仅校验初始 URL，允许任意 `*.azureedge.net`；ureq 自动跟随最多 5 次重定向，重定向目标不再校验；期望哈希是可选项，空哈希时只校验长度并显示计算出的哈希。
- **影响**：恶意/被替换的 ISO 可借 RBoot 提权执行；下载内容若被替换且用户未填哈希，仅靠长度无法发现；与 README 把 ISO 描述为普通输入、并强调“系统 DLL 安全加载”的威胁模型不匹配。
- **证据**：上述代码；`README.md:38,49,111`；`WinVerifyTrust` 可用于校验 Authenticode <https://learn.microsoft.com/en-us/windows/win32/api/wintrust/nf-wintrust-winverifytrust>；ureq 重定向配置 <https://docs.rs/ureq/2/ureq/struct.AgentBuilder.html#method.redirects>。
- **修复建议**：在运行 `bootsect.exe` 前用 `WinVerifyTrust` 校验其签名并检查签名者（Microsoft）；对 ISO 做签名/来源校验，或在挂载后对已打开句柄重新计算哈希（或先 `CreateFile` 持有句柄再校验）；本地 ISO 在未提供期望哈希时给出明显风险提示；下载白名单收窄到 `software.download.prss.microsoft.com`（及必要 MS 域），实现/配置重定向主机校验；文档明确 ISO 是信任边界。

#### S-12 `disk_id` 未做格式校验即拼入 guard.cmd（低 / 高置信，加固）

- **位置**：`src/unattend.rs:226-228`（`validate` 仅检查非空）；`721-722`（`set RB_NO=...`、`set RB_ID=...` 原样拼接）；`753-755`（子串匹配）；`src/diskinfo.rs:129-140`（生产来源是 `{GUID}`/8 位十六进制）；`338-350`（`RBOOT_TEST_DISKID` 可注入任意字符串到测试脚本）。
- **问题**：生产路径的 `disk_id` 由 `read_layout` 格式化，当前安全；但 `UnattendConfig` 是公开结构，`validate()` 只拒绝空值，guard 脚本把 `disk_id` 以未加引号的 `set RB_ID=` 写入批处理并参与 `!RB_LINE:%RB_ID%=!` 展开。任何未来调用方、环境变量测试入口或格式变更都可能把 `&`/换行/`%` 注入 WinPE 脚本（以 SYSTEM 运行）。
- **影响**：当前不可由普通输入触发；属纵深防御缺口。
- **证据**：上述代码；`live_guard_files` 测试对 `RBOOT_TEST_DISKID` 不做格式限制。
- **修复建议**：`validate()` 限制 `disk_id` 为 `^\{[0-9A-Fa-f-]{36}\}$` 或 `^[0-9A-Fa-f]{8}$`；或改为向 guard 传入单独校验过的参数/固定格式；测试入口同样走校验。

#### S-13 ARM64 声明与仅 x64 发布/仿真检测不一致（中 / 高置信）

- **位置**：`docs/REQUIREMENTS.md:9`（“x64 为主，兼顾 ARM64 镜像识别”）；`src/diskinfo.rs:296-305`（`native_arch()` 用 `GetNativeSystemInfo`）；`src/reboot.rs:150-159`（`native_boot_file()` 用 `GetNativeSystemInfo`）；`src/writer.rs:285-299`（镜像架构与本机架构不一致即拒绝；`Arm64` 需 host==Arm64）；`src/reboot.rs:177-182`（`target_for_drive` 以 `native_boot_file()` 优先选启动文件）；`src/download.rs:60`（在线下载提供 Windows 11 ARM64 产品）；`.github/workflows/release.yml`（仅 `windows-latest` x64，无 ARM64 构建）；`README.md`（未说明 ARM64 支持范围）。
- **问题**：发布产物只有 x64。微软文档明确：x86/x64 应用在 ARM64 上以仿真运行时，`GetNativeSystemInfo` 返回的是仿真处理器信息（x64 仿真下为 AMD64），要识别真正宿主需用 `IsWow64Process2` 等 API。因此在 ARM64 Windows 上以 x64 仿真运行 RBoot 时：
  - `native_arch()` 返回 X64；`prepare_unattend` 对 ARM64 镜像得出 `cfg.arch=Arm64`，与 host X64 不一致 → 报“镜像架构与本机架构不一致”拒绝；对 x64 镜像却放行，制作出的 x64 安装盘在 ARM64 UEFI 上无法原生引导（Windows on ARM 不支持从 x64 安装介质启动）。
  - `reboot::native_boot_file()` 返回 `bootx64.efi`；U 盘同时含 `bootx64.efi` 与 `bootaa64.efi` 时 `target_for_drive` 会优先指向 x64 文件，ARM64 固件无法加载。
  - 在线下载 UI 提供 Windows 11 ARM64 条目，但在仅发布的 x64 版本上（无论 x64 主机还是 ARM64 仿真）都会被架构校验拒绝；`README`/Release 未说明“无 ARM64 构建/镜像识别仅在原生 ARM64 构建下可用”。
- **影响**：ARM64 用户选择 ARM64 镜像会直接失败或（若选 x64 镜像）得到无法引导的介质；`REQUIREMENTS` 的“兼顾 ARM64 镜像识别”在现有发布产物上不成立；现有 Release 无 ARM64 资产，也没有在文档/下载页声明限制。
- **证据**：上述代码；微软 `GetNativeSystemInfo` 文档（“called from an x86 or x64 application running on ... ARM64 ... return information as if the system is x86 ... or x64 if x64 emulation is also supported”）<https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo>；`IsWow64Process2` <https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2>；“How emulation works on Arm”（仿真下查询处理器信息得到虚拟处理器信息，需用 `IsWow64Process2` 识别宿主）<https://learn.microsoft.com/en-us/windows/arm/apps-on-arm-x86-emulation>；`docs/audit/06-reboot-hijack.md` M-5。
- **修复建议**：二选一或并行：(a) 明确把 ARM64 列为不支持：从 REQUIREMENTS/在线下载列表移除或标注“仅原生 ARM64 构建支持”，README 已知限制补充；(b) 真正支持：发布 ARM64 构建，或在 x64 构建中用 `IsWow64Process2` 取 `NativeMachine` 判断宿主 ARM64、在 `native_arch()`/`native_boot_file()` 中使用宿主架构（并允许在 ARM64 宿主上制作 ARM64 介质）；`target_for_drive` 按宿主/镜像架构选择启动文件，不再固定优先 `bootx64.efi`；补充 ARM64 实机/VM 验证。

### B. 构建、发布与产物

#### B-01 声明的 MSRV 1.88 与锁定依赖实际需要 1.89 不符；README 未写 Rust 版本（中 / 高置信）

- **位置**：`Cargo.toml:4-5`（`edition = "2024"`、`rust-version = "1.88"`）；`Cargo.lock:5172`（`smol_str 0.3.7`）、`Cargo.lock:5971`（`uuid 1.29.3`）；`README.md:88`；`.github/workflows/ci.yml:22`（`dtolnay/rust-toolchain@stable`）。
- **问题**：`cargo metadata --locked` + `cargo tree --target x86_64-pc-windows-msvc` 显示 Windows 依赖图中 `uuid 1.29.3` 的 `rust-version = "1.89.0"`、`smol_str 0.3.7` 的 `rust-version = "1.89"`（路径：`gpui-windows → accesskit → uuid`、`gpui → gpui-shared-string → smol_str`）。Cargo 的 `rust-version` 字段是构建工具链的最低要求；以 1.88 构建时至少这两个依赖无法使用锁定版本（`--locked` 下必然失败，非 locked 也可能提示需升级工具链）。CI 用 `stable`（本机 1.100.1），不会暴露该问题。README 构建要求只写“Windows + MSVC + Windows SDK”，没有 Rust 版本、`--locked`，也没有说明 gpui 的 `where.exe` 多行 `fxc` 问题与 `GPUI_FXC_PATH` 规避。
- **影响**：按 Cargo.toml 声明使用 1.88 的开发者/CI 会构建失败或被 Cargo 拒绝；文档未列出真实前提；`stable` 浮动使工具链不可复现。
- **证据**：`cargo metadata`、`cargo tree` 实测；依赖源码 `uuid-1.29.3/Cargo.toml`（`rust-version = "1.89.0"`）、`smol_str-0.3.7/Cargo.toml`（`rust-version = "1.89"`）；Cargo `rust-version` 语义 <https://doc.rust-lang.org/cargo/reference/manifest.html#the-rust-version-field>、解析器行为 <https://doc.rust-lang.org/cargo/reference/resolver.html#rust-version>；crates.io `uuid` / `smol_str`。
- **修复建议**：把 `rust-version` 提升到 `1.89`（或回退/固定兼容 1.88 的依赖版本并重新生成 lock）；增加 `rust-toolchain.toml` 或在 CI 固定到具体版本（如 1.89.x），并加一个 `--locked` 的 MSRV 作业；README 写明 Rust 1.89+、MSVC/SDK、`--locked` 与 `GPUI_FXC_PATH`（多 SDK 时）。

#### B-02 已发布 v0.1.3 缺 HEAD 修复；版本/tag 不联动；发布校验弱；“管理员清单”不成立（高 / 高置信）

- **位置**：标签 `v0.1.3` → `c6bc839`（2026-12-13），HEAD `8986468`（2026-12-15）仅改 `src/unattend.rs`；`Cargo.toml:3` 与 `assets/rboot.rc:7-8,21,26` 仍为 `0.1.3`；`.github/workflows/release.yml:44-50`；`src/winutil.rs:180-195`；`build.rs:6-8`。
- **问题**：
  1. v0.1.3 已发布于 2026-12-13，资产 `rboot.exe` / zip / `SHA256SUMS.txt` 均可下载；HEAD 的修复未进入任何标签。实测 v0.1.3 二进制仍含旧模板 `try { $c = Get-Partition -DriveLetter C; foreach ($m in @(...)) ... }`，一个新增分区的命令长度即 272 字符（> 259），而 HEAD 已改为每分区一条短命令并加回归测试。v0.1.3 的 `README.md` 与 zip 也不含该修复。
  2. 已发布 v0.1.3 的版本资源是 0.1.3.0，与标签一致只是“当前恰好一致”；`release.yml` 只检查 `$vi.ProductName -ne 'RBoot'`（`47-50`），不检查 `FileVersion/ProductVersion` 与 tag/Cargo.toml、不检查图标、不检查是否静态 CRT/无动态运行库、不检查 exe 架构与大小。若从 HEAD 打 `v0.1.4` 而不 bump 版本，构建出的 exe 仍标 0.1.3，工作流不会报错。
  3. `release.yml:46` 注释称“必须是带管理员清单与图标 / 版本信息的单文件 exe”。实测 v0.1.3 的清单是 `requestedExecutionLevel level="asInvoker"` + `PerMonitorV2` + `Common-Controls`（来自 gpui 的 `windows-manifest` 默认 feature），**没有 requireAdministrator**；管理员权限完全由运行时 `ShellExecuteW("runas")` 自助提权。`build.rs:7` 的 `.manifest_required()` 只要求资源编译成功，并不会校验 rboot.rc 含有清单。
- **影响**：用户从 Releases 下载的“最新版” v0.1.3 对“自定义新增分区的一键重装”会在 specialize 阶段被 Setup 拒绝（README/需求却宣称该功能可用）；版本与标签、产物之间没有自动约束，后续发布可能再次版本错配；发布校验形同虚设（只验 ProductName）；“管理员清单”的错误认知会误导后续安全/发布改动。
- **证据**：Release v0.1.3 页面与资产 <https://github.com/Wd0g/RBoot/releases/tag/v0.1.3>；本地 `git tag`/`git log`；下载的 `rboot.exe` 字符串与 manifest 实测；`Cargo.toml:3`、`assets/rboot.rc:7-26`、`.github/workflows/release.yml:44-50`；gpui-unofficial 1.14.2 默认 feature 与 `resources/windows/gpui.manifest.xml`（<https://crates.io/crates/gpui-unofficial/1.14.2>）；Windows 清单 `requestedExecutionLevel` 语义 <https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests>；README 的“XML 已通过结构校验”与 v0.1.3 失配见 `README.md:104`。
- **修复建议**：修复后立即 bump 版本（Cargo.toml + rboot.rc 同步，或由 build.rs 从 `CARGO_PKG_VERSION` 生成 rc）并发布新 tag；release 增加：tag 与 `Cargo.toml`/`ProductVersion`/`FileVersion` 一致性断言；检查图标/清单/版本资源（`mt.exe` 或资源枚举）；用 `dumpbin /dependents`/PE 导入表断言无 `VCRUNTIME/UCRT/MSVCP` 等非系统 DLL、架构 x64；在 release 前运行 `cargo test --locked`；把 `release.yml` 注释改为“asInvoker 清单 + 运行时 runas 提权”，不要宣称管理员清单。

#### B-03 发布包缺安全指南与许可证；Release 正文无未签名提示（中 / 高置信）

- **位置**：`.github/workflows/release.yml:53`（zip 只含 `dist/rboot.exe, README.md`）、`83-90`（正文）；`README.md:57-58`；`Cargo.toml:7`；`git ls-files`（无 LICENSE/COPYING/NOTICE）。
- **问题**：`.github/workflows/release.yml:53` 打包时只放 `rboot.exe` 与 `README.md`；README 第 57 行要求“实机重装前请阅读 `docs/REINSTALL_GUIDE.md`”，但该文件不在 zip 也不在 Release 资产/正文（Release 页面实测无 `REINSTALL_GUIDE` 文本）；Release 正文只说“详见 README”，且没有 README 第 58 行的未签名/SmartScreen 提示。仓库没有任何 `LICENSE`/`COPYING`/`NOTICE`，而 `Cargo.toml` 声明 `license = "MIT OR Apache-2.0"`，发布包也不含任何许可证或第三方声明。
- **影响**：最危险的功能（清盘重装）的操作指南不随二进制分发，用户从 Release 下载 exe/zip 无法看到安全清单；MIT/Apache-2.0 及第三方依赖的许可证/版权声明未随分发提供，存在合规风险；未签名提示只在 README 内，下载独立 exe 的用户可能错过。
- **证据**：Release v0.1.3 资产页 <https://github.com/Wd0g/RBoot/releases/tag/v0.1.3>（zip 实测条目仅 `rboot.exe`、`README.md`；页面无 `REINSTALL_GUIDE`/`SmartScreen` 文本）；`git ls-files`；`README.md:57-58`；`Cargo.toml:7`；MIT/Apache 要求见 <https://opensource.org/license/mit>、<https://www.apache.org/licenses/LICENSE-2.0>；Cargo license 字段说明 <https://doc.rust-lang.org/cargo/reference/manifest.html#the-license-and-license-file-fields>。
- **修复建议**：zip 加入 `docs/REINSTALL_GUIDE.md`（及 `LICENSE`、第三方 `NOTICE`/`THIRD_PARTY_LICENSES`），Release 正文链接指南并写明“未签名，SmartScreen 可能提示”；仓库添加 LICENSE 文件；若提供独立 exe 下载，正文/资产旁也要有安全提示；检查依赖许可证清单。

#### B-04 GitHub Actions 未固定 SHA；workflow 级写权限过宽（低 / 高置信）

- **位置**：`.github/workflows/release.yml:9-10`（workflow 级 `permissions: contents: write`）、`20-24`（`actions/checkout@v4`、`dtolnay/rust-toolchain@stable`、`Swatinem/rust-cache@v2`）、`65`（`actions/upload-artifact@v4`）、`76`（`softprops/action-gh-release@v2`）；`.github/workflows/ci.yml:20-24`。
- **问题**：所有第三方 action 只用可变的主版本/分支标签，没有固定到完整 commit SHA；`contents: write` 在 workflow 级授予 checkout、缓存、构建、上传全部步骤；`actions/checkout` 默认 `persist-credentials: true` 会把凭据写入本地 git 配置。release job 中任何被构建脚本/依赖触碰的环节都在持有写 token 的上下文中运行。
- **影响**：供应链风险（tag 被移动/上游 action 被攻破时可在发布流程中执行任意代码并写入仓库/Release）；构建脚本可通过 `GITHUB_WORKSPACE/.git/config` 读取凭据并外传；权限过大扩大影响面。
- **证据**：上述 workflow；GitHub 安全加固建议（固定到完整 SHA、最小权限）<https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions>；`GITHUB_TOKEN` 权限控制 <https://docs.github.com/en/actions/writing-workflows/choosing-what-your-workflow-does/controlling-permissions-for-github_token>。
- **修复建议**：把 action 固定到完整 commit SHA；workflow/job 级设 `contents: read`，仅发布步骤（或独立 job）授 `contents: write`；checkout 设 `persist-credentials: false`；为 release 环境加 environment protection/required reviewers（可选）；启用 Dependabot 更新 SHA。

#### B-05 CI 触发与 README “每次推送”不符；release 不跑测试；MSRV 未测（低 / 高置信）

- **位置**：`.github/workflows/ci.yml:3-6`（`push.branches: [main]` + `pull_request`）、`:22`、`:36-41`；`.github/workflows/release.yml:4-7,36-37`；`README.md:56`。
- **问题**：README 写“`ci.yml` 在每次推送 / PR 上运行单元测试与 release 构建”，实际只有 push 到 `main` 与 PR 才触发；tag 推送不触发 CI。release 流程只 `cargo build --release --locked`，不运行测试，tag 可指向未经 CI 验证的提交。CI 用 `stable`，没有 MSRV 1.88/1.89 作业；release 无 concurrency，两个 tag 同时推送可能并发发布。
- **影响**：非 main 分支的推送没有 CI；发布回归只能靠人工；MSRV 声明与依赖漂移无法在 CI 被发现（B-01）；并发 tag 有发布竞争。
- **证据**：上述 workflow；GitHub `push` 事件的分支过滤 <https://docs.github.com/en/actions/writing-workflows/choosing-when-your-workflow-runs/events-that-trigger-workflows#push>；`README.md:56`。
- **修复建议**：把 README 改成“push 到 main / PR”；release job 增加 `cargo test --locked`（或要求 tag 对应提交的 CI 成功）；增加固定版本 MSRV 作业；为 release 增加 `concurrency`；考虑在 release 校验 `--locked` 与 `Cargo.lock` 差异。

### C. 日志与崩溃

#### L-01 `panic=unwind` 与“release 使用 panic=abort”注释矛盾；钩子文案与 worker `catch_unwind` 冲突（中 / 高置信）

- **位置**：`Cargo.toml:52-57`（`panic = "unwind"`）；`src/logging.rs:68`（注释“release 使用 panic=abort，没有钩子时程序会无声消失”）、`:69-78`（钩子弹窗文案“RBoot 遇到内部错误并将退出”）；`src/app.rs:407-413`（`catch_unwind` 后 `finish(Err(...))`）；`README.md:65`。
- **问题**：实际 release 配置是 `unwind`，不是 `abort`；`app.rs` 的 worker 回归依赖 `catch_unwind`，在 `panic=abort` 下不会生效。当前 build 下 worker panic 时：钩子先在 worker 线程弹“RBoot 崩溃…并将退出”的模态框（阻塞 worker，`finish` 尚未调用），用户关闭后 `catch_unwind` 捕获并给出“任务失败”结果，应用并不退出——与弹窗文案、注释均不一致；`try_close` 在模态框期间仍会阻止关窗。另外 `strip=true` 且 release 无 debuginfo，崩溃 backtrace 可读性有限。
- **影响**：维护者若按注释改成 `panic="abort"`，worker 异常会直接终止整个应用，README 的“worker 异常会给出结果而不是卡死”不再成立；当前行为下用户会看到“将退出”但程序继续，容易误判；模态框会暂时卡住任务结束。
- **证据**：`Cargo.toml:52-57`；Cargo profile `panic` 说明 <https://doc.rust-lang.org/cargo/reference/profiles.html#panic>；`std::panic::catch_unwind` 仅捕获 unwind，abort 无法捕获 <https://doc.rust-lang.org/std/panic/fn.catch_unwind.html>；`src/logging.rs:68-78`、`src/app.rs:407-413`。
- **修复建议**：明确策略：保留 `unwind`（为 `catch_unwind`），删除/更正 abort 注释与“将退出”文案；在钩子中区分 worker/main（或不在 worker panic 时弹模态框，只写 crash 日志/交给 UI 结果）；若改 abort，则移除 `catch_unwind` 依赖并更新 README/错误处理；可评估在 release 保留必要符号/生成 PDB 以利 crash 回溯。

#### L-02 日志裁剪按完整文件名排序，新 crash 日志可能被立即删除（中 / 高置信）

- **位置**：`src/logging.rs:12`（`KEEP=30`）、`:25-35`（`files.sort_by_key(|e| e.file_name())`，删除前 `files[..len-KEEP]`）、`:37-46`（写文件后立即 `prune`）、`:65`（`job-{timestamp}-{kind}.log`）、`:73`（`crash-{timestamp}.log`）、`:100`（`note-{timestamp}.log`）。
- **问题**：三类文件名分别以 `crash-`、`job-`、`note-` 开头，按 `OsString` 字典序排序时所有 `crash-*` 永远排在 `job-*`/`note-*` 前面，而不是按时间戳排序。`write_file` 创建新文件后立即 `prune`：若此前已有 30 个 `.log`（例如 30 个 job 日志），新增 `crash-2026...log` 后排序结果把它排在最前，`files[..1]` 正好把它删掉；panic 钩子紧接着把该（已不存在的）路径显示给用户。`note-*` 因前缀 `n` 排序最后，反而最不易被删。另有同秒同名覆盖（`File::create` 截断）与 `note` 可能挤占配额的问题。
- **影响**：README 宣称“崩溃写日志并弹窗”，但崩溃日志可能在最需要时被删；用户按提示找不到文件；诊断能力下降。属日志子系统的确定性缺陷。
- **证据**：`src/logging.rs:12,25-35,44,65,73,100`；`README.md:65`。
- **修复建议**：改为按文件名内的时间戳（或 mtime）排序，并让本次新写入的文件不被本轮删除（例如先 prune 再写，或排除当前路径）；统一用 `YYYYMMDD-HHMMSS-<kind>.log` 让时间戳在前；文件名加毫秒/UUID 或使用 `create_new` 防同秒覆盖；可对 crash/job/note 分目录或分别配额；写文件用临时文件+rename 原子替换。

### D. 文档一致性

#### D-01 README 对一键重装的三处描述与代码相反（中 / 高置信）

- **位置**：`README.md:23`（`<Letter>`）、`:25`（`wpeutil reboot`）、`:26`（改名为 `.done`）；代码：`src/unattend.rs:477-482`（安装阶段不指定盘符）、`:881`（测试 `assert!(!x.contains("<Letter>"))`）、`:483-488`（specialize `del` `autounattend.xml`）、`:180`（`pe_reboot_cmd: "wpeutil shutdown"`）、`:807`；另 `unattend.rs:6-8,109-111` 注释仍写“重启回到原系统”；`docs/REINSTALL_GUIDE.md:25,43`、`docs/REQUIREMENTS.md:30`。
- **问题**：
  1. 盘符：代码在 `disk_configuration` 中对新增分区传 `letter=None`，**没有任何 `<Letter>`**；盘符只在 specialize 与 FirstLogonCommands 通过 PowerShell `Set-Partition` 按分区号补设（`letter_fix_commands`、`wants_first_logon`）。README 的“安装阶段通过 `<Letter>` 设置”与测试断言直接矛盾。
  2. 清理：specialize 执行的是 `del /f /q` 删除各盘根 `autounattend.xml`（且同盘需有 `rboot\guard.cmd`），不是“改名为 `.done`”；指南第 43 行也写“已被删除”。仓库内无 `.done` 逻辑（发布版 v0.1.3 二进制字符串也确认无 `.done`）。
  3. 守卫失败：默认 `pe_reboot_cmd = "wpeutil shutdown"`（关机 + `:hold` 原地等待）；README 的 `wpeutil reboot` 与代码、指南（第 25/42 行“关机”）、Requirements（第 30 行“重启”）互相冲突。注释 `unattend.rs:6-8` 也仍写“重启回到原系统”。
- **影响**：读者/维护者按 README 预期会调试错方向；行为描述与实际（删除 vs 改名、关机 vs 重启、`<Letter>`）不一致；v0.1.3 及旧版用户尤其容易困惑。
- **证据**：上述代码与测试；v0.1.3 `rboot.exe` 字符串（`wpeutil shutdown` 存在、`wpeutil reboot`/`.done` 不存在）；`docs/REINSTALL_GUIDE.md:43`。
- **修复建议**：更新 README 第 23/25/26 行为当前实现：删除 `<Letter>` 说法（改为“进入新系统后由 Set-Partition 按分区号设置，失败不影响安装”）；说明“重装后的 specialize 阶段删除盘根 autounattend.xml（仅当同盘存在 rboot\guard.cmd）”；把 `wpeutil reboot` 改为“`wpeutil shutdown` 关机并原地等待”（或若确实要重启，则改代码并同步指南）；同步清理 `unattend.rs` 中“重启”注释与 REQUIREMENTS 第 30 行。

#### D-02 指南：固件检查并非“必须全部通过”；倒计时/关机时间描述偏差（低 / 高置信）

- **位置**：`src/unattend.rs:734-744`（`Only a KNOWN mismatch stops`；读不到 `PEFirmwareType` 只记 WARNING 并继续）、`:786-787`（显示 10 秒倒计时后再 `call :sleep 10`）、`:805-807`（失败时显示“60 秒后关机”再 `call :sleep 60`，随后 shutdown）；`docs/REINSTALL_GUIDE.md:21,25,30,41,42`。
- **问题**：指南第 25 行称“guard.cmd 必须全部通过”，表格第 30 行把“固件模式与分区布局一致”列为必须项；实现只在**已知**不匹配时中止，`PEFirmwareType` 读不到时仅警告继续（这是近期提交有意放宽）。倒计时：指南第 21 行称“显示 10 秒清盘倒计时”，实际显示 10 秒后再静默 `sleep 10` 秒（合计约 20 秒）；第 41 行称“出现几秒后自动关机”，实际显示约 60 秒（加 sleep 60）后才关机。
- **影响**：用户/支援人员对守卫何时拒绝、多久允许断电的预期不准；排查时可能误以为固件检查一定拦截。
- **证据**：代码 `unattend.rs:735,743,786-787,805-807`；指南对应行。
- **修复建议**：指南明确“固件模式读不到时只警告继续（只防装不上，不防数据丢失）”；把倒计时/关机等待时间写成实际值（或把代码改成真正 10 秒/立即关机）；README/指南统一“关机”表述（见 D-01）。

#### D-03 REQUIREMENTS 控制字符损坏、备份声明过度、状态表不完整（低 / 高置信）

- **位置**：`docs/REQUIREMENTS.md:36`（R9 行）；`src/writer.rs:333-340,367-386,577-584`；`docs/REQUIREMENTS.md:68-75`。
- **问题**：
  1. 第 36 行实际字节含 `0x07`（BEL）与行内 `0x0D`（CR）：`\autounattend.xml` 中的 `\a` 变成 BEL，显示为 `utounattend.xml`；`\rboot\guard.cmd` 的 `\r` 变成 CR，显示为 `boot\guard.cmd`。文档损坏。
  2. “只写入 `autounattend.xml` 与 `rboot\guard.cmd`（原有同名文件自动备份）”不成立：只有 `autounattend.xml` 会改名为 `autounattend.xml.rboot-bak`；`rboot\guard.cmd`、`rboot\armed.flag` 被覆盖，`SetupComplete.cmd` 只合并，`blank.ico` 可能覆盖已有文件。
  3. 第 68-75 行“实现状态对照”仅列 F1/B3/F3/R6/界面重排，未覆盖 R1-R10、F2/F4、安全/UAC 等，却称“汇总全部需求…实现状态见文末对照表”。
- **影响**：文档可读性/可信度；用户误以为 guard.cmd 等会被备份；状态表无法作为验收依据。
- **证据**：`docs/REQUIREMENTS.md:36` 字节检查（`0x07`、`0x0D`）；`writer.rs` 上述行；`docs/REQUIREMENTS.md:3,68-75`。
- **修复建议**：以纯文本（代码块/行内代码）修正 R9 的 `autounattend.xml` 与 `rboot\guard.cmd`；把“原有同名文件自动备份”改为“原有 autounattend.xml 备份为 autounattend.xml.rboot-bak；guard.cmd 覆盖；SetupComplete.cmd 合并”；补全或明确状态表范围。

#### D-04 “Legacy BIOS 主机自动回落 MBR”只有重装实现（低 / 高置信）

- **位置**：`docs/REQUIREMENTS.md:73`；`src/app.rs:126-128,167`；`src/app/format_page.rs:71-73,96`；`src/app/reinstall.rs:770-774`；`src/app/boot.rs:93-96`。
- **问题**：状态表写“B3/F3 分区方案默认 GPT（启动盘页、重装 U 盘、格式工具）… Legacy BIOS 主机自动回落 MBR”。实际：启动盘页 `scheme` 初始化为 `Scheme::Gpt`，没有根据 `is_uefi()` 自动切换（仅当用户手动选 MBR 才写 bootsect，GPT 时界面提示“仅支持 UEFI”）；格式工具默认 GPT，也不按固件切换；只有重装 U 盘按 `is_uefi()` 选 GPT/MBR。
- **影响**：Legacy BIOS 用户按默认在启动盘页制作 GPT 盘，可能得到一块在该机 BIOS 下不可引导的 U 盘（直到手动选 MBR）；与需求状态“自动回落”不符。
- **证据**：上述代码；`src/app/boot.rs:93-97` 仅为提示文本，无自动切换。
- **修复建议**：启动盘页在 `is_uefi()==false` 时默认选 MBR（或首次初始化时按固件设置）；或把 REQUIREMENTS 改为“重装 U 盘按固件自动选择；启动盘页默认 GPT，Legacy 主机需手动选 MBR（界面已提示）”。格式工具对数据盘用 GPT 是合理默认，可在文档中区分。

#### D-05 “FAT32 不受 32GB 限制”在“仅格式化分区”模式不成立（低 / 高置信）

- **位置**：`docs/REQUIREMENTS.md:43`（F2）；`src/app/format_page.rs:205`（页头“FAT32 不受 32GB 限制”）、`:321-323`（分区模式提示）；`src/formatter.rs:103-111`（分区模式 >32GB 拒绝）；`src/fmt.rs:1`（FMIFS FAT32 ≤32GB）；`README.md:46`（自写 FAT32 用于启动盘/整盘）。
- **问题**：“整盘重建”的 FAT32 走自写格式化器（不限 32GB）；“仅格式化所选分区”的 FAT32 仍走 FMIFS `FormatEx`，`formatter.rs:109-110` 对 >32GB 直接拒绝。REQUIREMENTS F2 与格式工具页头把它写成无条件能力；只有分区模式下的提示行才说明限制。
- **影响**：用户选择“仅格式化分区 + FAT32”处理 >32GB 分区时收到错误，与文档/页头矛盾；可能误以为工具故障。
- **证据**：上述代码；`src/fat32.rs` 的自写格式化器仅用于整盘；`Formatter` 分区模式走 `fmt::format_volume`（FMIFS）。
- **修复建议**：文档/页头改为“整盘重建 FAT32 不受 32GB 限制；仅格式化分区受 Windows 限制（>32GB 请用整盘重建或 NTFS/exFAT）”；或在分区模式也用自写 FAT32（需对分区内偏移实现格式化）。

#### D-06 已知限制清单不完整（低 / 高置信）

- **位置**：`README.md:102-112`；相关实现：`src/writer.rs:169-174`、`src/app/reinstall.rs:724-726,770-774`、`src/writer.rs:577-584`、`src/main.rs:27-34`、`src/app/reinstall.rs:548-556`。
- **问题**：README“已知限制”未列出：
  - 只有 `install.wim` 支持 >4GB 自动拆分；`install.esd` 或其它文件 >4GB 会直接报错（`writer.rs:169-174` 明确“只有 install.wim 支持自动拆分”）。
  - 系统盘在 USB（Windows To Go）时一键重装被拒（`reinstall.rs:724-726`）。
  - 已有 NTFS/exFAT UEFI 启动盘（Rufus UEFI:NTFS）的自动引导限制与 S-07 的行为。
  - 重新注入时旧 `autounattend.xml` 会以 `.rboot-bak` 形式保留明文密码（S-06）。
  - UAC 被取消/`RBOOT_NO_ELEVATE` 时以非管理员继续运行（S-04）。
  - README 第 28 行“只写入 autounattend.xml 与 rboot\guard.cmd”未提 `rboot\armed.flag` 与 `$OEM$` 文件。
- **影响**：用户在常见场景（MCT ESD、Windows To Go、Rufus NTFS 盘）遇到失败时缺少预期；文档与实现的“已知限制”承诺不完整。
- **证据**：对应代码；README 第 102-112 行。
- **修复建议**：在“已知限制”逐条补充；对可改进项（ESD 拆分/是否支持 UEFI:NTFS）在文档或功能上处理。

#### D-07 一次性启动项/清理/ARM64 的文档承诺与代码、06 报告不完全一致（中 / 高置信）

- **位置**：`README.md:27`（一次性启动项/取消）、`:33`（重启前核对系统盘）、`:104`（已知限制/结构校验）、`:106`（Boot0B07 残留）；`docs/REQUIREMENTS.md:9`（ARM64）、`:31`（R4 可取消）；`docs/REINSTALL_GUIDE.md:40,45`；相关代码 `src/main.rs:35-42`、`src/reboot.rs:198-220,222-252`、`src/app/reinstall.rs:655-717,902-945`、`src/app.rs:284-333`；`docs/audit/06-reboot-hijack.md` H-1/M-2/M-3/M-4/M-5/M-6。
- **问题**：
  1. **固件兼容性表述过窄**：README 27 写“BootNext 只对下一次重启生效，不改动 BootOrder”，104 只把风险归为“固件是否接受短格式启动项、Setup 是否执行 RunSynchronous”。`docs/audit/06-reboot-hijack.md` 的 M-3 以多份实机报告说明更常见的问题是固件忽略/不持久 `BootNext`、受幽灵 `BootOrder` 项影响；README/REQUIREMENTS 的“已知限制”未覆盖这类兼容性，指南 40 仅笼统写“固件没有接受一次性启动项”。
  2. **取消语义只覆盖应用内路径**：README 27 的“倒计时内可取消（AbortSystemShutdownW 并撤销 BootNext）”与 REQUIREMENTS R4“可取消”只在应用内 `cancel_countdown` 成立；指南 45 推荐的 `shutdown /a` 不会撤销 BootNext，且 `cleanup_stale` 只在下次启动 RBoot 且已提权时运行（`main.rs:35-42`），`RebootPhase::Counting` 到期也不自动清理（`app.rs:299-333`）。这是 S-05 的文档侧表现。
  3. **残留项名称/条件**：README 106 称“会残留一个 `Boot0B07` 项”。`FIRST_SLOT=0x0B07`（`reboot.rs:31`），若该槽已被占用会选择 `0x0B08`…；此外 `cleanup_stale` 仅在 `BootNext` 仍指向 RBoot 项时清理，固件消费掉 `BootNext` 后留下的 `Boot####` 不会被清（与“残留”一致，但文档应写明“若 0B07 空闲；否则为后续空槽”）。
  4. **“重启前核对身份”范围**：README 33 说“重启前再核对一次系统盘身份”，代码确实只核对系统盘（`reinstall.rs:905-909`），U 盘身份未复核（06 报告 M-2）。README 的表述本身没错，但“已知限制”未提示 U 盘被换/盘符变化的风险。
  5. **ARM64**：REQUIREMENTS 9 称“兼顾 ARM64 镜像识别”，但 Release 只有 x64；见 S-13。README/已知限制未说明 ARM64 不支持或仅原生 ARM64 构建可用。
  6. **“XML 已通过结构校验”**：README 104 此句与发布版 v0.1.3 的 272 字符 Path（B-02）及仓库内无 XSD 校验器的事实不符；应改为“RunSynchronous Path 259 字符有回归测试；未做完整 XSD 校验/真机 Setup 验证”。
- **影响**：用户对“自动重启接管一定成功”“取消一定安全”“ARM64 可用”的预期高于实现；故障时按 README 排查会遗漏 BootNext/固件兼容性/U 盘身份等主要因素。
- **证据**：上述行；`docs/audit/06-reboot-hijack.md`（H-1/M-2/M-3/M-4/M-5/M-6）；微软 `GetNativeSystemInfo`/`IsWow64Process2`（见 S-13）；`InitiateSystemShutdownExW` 语义（见 S-05）。README 27 的 `HD(...)+File`/`BootNext`/未改 `BootOrder` 与字节层实现一致（06 报告 §2），问题在兼容性与清理承诺的表述。
- **修复建议**：按 06 报告与 S-05/S-13 更新 README 27/33/104/106、REQUIREMENTS R4/line 9 与指南 40/45：明确“依赖固件采用 BootNext、部分主板会忽略”；写明取消仅应用内安全及外部中止清理条件（或实现提交令牌后改写）；注明 U 盘身份未在重启前复核；注明 ARM64 支持范围；修正 Boot0B07 条件与“结构校验”措辞。

## 三、无法验证项

1. **HEAD `8986468` 未构建、未运行测试**：本机只有 `stable-x86_64-pc-windows-gnu`，无 MSVC/`fxc.exe`/Windows SDK，`target/` 无 release 产物。v0.1.3 发布产物已实测，但 HEAD 仅比 v0.1.3 多 `src/unattend.rs` 的改动，不能替代完整构建/测试。
2. **v0.1.3 之后未发布新版本**：无法验证从 HEAD 打 tag 时 release 工作流的实际输出；`release.yml` 的 tag/版本一致性缺陷为静态分析 + 发布产物对照。
3. **WinPE/Setup 端到端**：守卫真实执行、`RunSynchronous` 时序、`FirstLogonCommands`、`Set-Partition` 在 specialize/首次登录的实效、`$OEM$`/`SetupComplete.cmd` 复制与注册表合并、Panther 缓存实际内容、Setup 对 HEAD 应答文件的接受度，均未在真实/虚拟 WinPE 环境复现。v0.1.3 的 272 字符命令会失败来自提交说明、schema 259 上限与 v0.1.3 二进制字符串交叉印证，但未在本次审计中重跑 Setup。
4. **Storage Spaces / 动态卷 / VHD / UEFI:NTFS / ARM64 固件行为**：S-10、S-07、S-13 涉及的总线类型、extent 呈现、固件对 NTFS 分区的读取能力、ARM64 仿真/原生引导未实测，相关结论以代码、Microsoft 文档与 06 报告推断，置信度中等（ARM64 的 `GetNativeSystemInfo` 行为有微软文档直接支持）。
5. **MSRV 1.89 实际构建**：未用 Rust 1.89 实际编译；结论来自锁定依赖的 `rust-version` 元数据与 Cargo 语义。依赖图仅核对 Windows 目标（`x86_64-pc-windows-msvc`）；非 Windows/`icongen` 等组合未核对。
6. **README 中不可复现的验证声明**：`README.md:104` 的“XML 已通过结构校验”“守卫脚本与启动项设备路径已用真实磁盘/虚拟盘做过只读验证”、`:46` 的“已通过 chkdsk 验证”、`unattend.rs` 注释“实机日志证实”均无仓库内脚本/报告可复现；仅存在 `#[ignore]` 自测与字符串断言，无 XSD/schema 校验器。
7. **GitHub Actions 运行历史**：未查看 Actions 运行日志/分支保护/仓库 Secrets 设置；仅静态分析 workflow。v0.1.3 资产存在说明该 tag 的工作流曾成功产出。
8. **第三方许可证清单**：未审计 gpui-unofficial/gpuikit 及传递依赖的许可证文本；B-03 仅确认仓库/发布包缺少 RBoot 自身 LICENSE 与第三方声明文件。
9. **安全复现**：UAC 取消路径、`explorer.exe` 同目录劫持、ISO 调包、`shutdown /a` 后的下一次重启行为未在目标环境实际攻击/复现；为代码级风险判断。
10. **系统组件存在性**：本机 `C:\Windows\System32\wimgapi.dll`、`fmifs.dll` 存在并已核对；未验证其它目标 Windows 版本/精简系统；缺失时 `wim.rs`/`fmt.rs` 会返回明确错误，属可接受降级。
11. **真实发布二进制在其它机器上的 SmartScreen/签名提示**：本机只验证 `Get-AuthenticodeSignature = NotSigned`；未验证浏览器下载后的 MOTW/SmartScreen 具体表现。

## 四、与 `06-reboot-hijack` 报告的交叉核对（回应 lead）

> 已只读阅读 `docs/audit/06-reboot-hijack.md`。两份报告独立结论一致、无冲突；06 在设备路径字节层/BootNext 语义/固件兼容性上更深入，本报告只补充文档/清理时点/发布/构建角度。

1. **`REINSTALL_GUIDE.md:45` 的 `shutdown /a` + “下次启动 RBoot 会自动清理”**：**结论成立——承诺不完整且有危险**。`main.rs:35-42` 的 `cleanup_stale` 只在 RBoot 进程启动时、且 `is_elevated()` 时运行（UAC 被拒/`RBOOT_NO_ELEVATE` 会跳过）；它只清理“`BootNext` 仍指向 RBoot 项”的情形（`reboot.rs:229-243`）。`shutdown /a` 只中止关机，不清 `BootNext`/`Boot####`；取消也不撤销 U 盘上的 `armed.flag`（`writer.rs:337-340`），因此中止后在重新启动 RBoot 之前进行任何一次重启（U 盘仍插着）都可能进入重装并在守卫倒计时（指南称 10 秒、实际约 20 秒，见 D-02）后清盘。`RebootPhase::Counting` 到期也不会自动 disarm，且 `try_close` 阻止关窗，用户可能杀进程后重启，正好避开清理。本报告定为 **S-05（高）**，与 06 的 H-1/M-4/M-6 一致；建议采纳 06 的“关机提交令牌”并改写指南第 45 行。
2. **`README.md:27`**：`HD(分区 GUID/MBR 签名)+File` 短格式设备路径、`BootNext` 编码与“不改 BootOrder”**与代码/UEFI 规范一致**（06 §2 已逐字节复核，本报告确认）；“仅 UEFI”与 `arm_next_boot`/`do_reboot` 分支一致。需要修正的是“倒计时内可取消（AbortSystemShutdownW 并撤销 BootNext）”只覆盖应用内路径（S-05），以及未说明固件可能忽略/不持久 `BootNext`（06 M-3，D-07）。
3. **`README.md:104` 的已知限制**：WinPE 未端到端、固件是否接受短格式/Setup 是否执行 RunSynchronous 的提醒**方向正确**，但：(a) “XML 已通过结构校验”无法复现，且 v0.1.3 发布包中的 272 字符 Path 会被 Setup 在 specialize 拒绝（B-02）；(b) 只提“短格式启动项”而未提固件忽略/不持久 BootNext、幽灵 BootOrder（06 M-3）；(c) 未提 ARM64 发布/仿真限制（S-13）；(d) “真实磁盘/虚拟盘只读验证”无记录可复现。
4. **`README.md:106` 的 Boot0B07 残留**：残留 `Boot####` 的设计事实成立（成功重装后 `BootNext` 被固件消费，`Boot####` 不清；`cleanup_stale` 也只在 `BootNext` 仍指向 RBoot 时清理）。但槽位从 `0x0B07` 起递增，0B07 被占用时实际为 `Boot0B08`…（`reboot.rs:31,198-205`）；README 应写“若 0B07 空闲”或“0B07/后续空槽”。与 06 的 L-4 一致。
5. **`README.md:33` 的“重启前再核对一次系统盘身份”**：代码只核对系统盘（`reinstall.rs:905-909`），表述准确；U 盘身份未复核属 06 的 M-2，建议同时写入“已知限制”（D-07）。
6. **`REQUIREMENTS.md:31` R4 与 `:9` 目标平台**：R4 的“可取消”只在应用内成立（S-05）；`:9` 的“兼顾 ARM64 镜像识别”在仅发布 x64、且 `GetNativeSystemInfo` 在 ARM64 仿真下返回 AMD64 的前提下不成立（S-13，与 06 M-5 一致）。
7. **`Cargo.toml` 的 `panic = "unwind"` vs `logging.rs` 注释“release 使用 panic=abort”**：**确认不一致**（L-01）。`Cargo.toml:57` 为 `unwind`；`logging.rs:68` 注释为 `abort`；`app.rs:407-413` 的 worker `catch_unwind` 依赖 `unwind`（若改 `abort` 则该保护与 README:65“worker 异常会给出结果”失效）；钩子弹窗文案“并将退出”在 worker panic 被 `catch_unwind` 后与事实不符。建议保留 `unwind` 并修正注释/文案；若改 `abort`，须移除 `catch_unwind` 并更新 README。

> 重叠项对应：06 的 H-1/M-6 → 本报告 S-05；06 的 M-1 → S-07；06 的 M-5 → S-13；06 的 L-4 → S-05/D-07。06 的 M-2、M-3 及 06 的其余 L 项未在本报告重复（详见 `docs/audit/06-reboot-hijack.md` §3），建议以 06 报告为准。本报告 S-01/S-02/S-03/S-04/S-06/S-08～S-12、B-01～B-05、L-01/L-02、D-01～D-06 为 06 未覆盖或仅间接涉及的平台/构建/文档问题。

## 五、建议修复顺序（供参考）

1. **发布阻断**：B-02（bump 版本并发布包含 259 修复的新 tag；release 校验 tag/版本/清单/导入表/测试），S-05（BootNext 撤销失败处理、清理时点与指南 `shutdown /a` 风险；配合 06 的提交令牌），S-06（备份/Panther 明文清理），B-03（在 zip/Release 中提供指南、LICENSE、未签名提示）。
2. **安全加固**：S-03（explorer 绝对路径/移植目录风险）、S-02（系统盘选择 fail-closed）、S-01（引导分区保护 fail-closed）、S-11（ISO 信任链/重定向校验）、S-04（参数与 Unicode）。
3. **正确性/一致性**：B-01（MSRV 与固定工具链）、S-07（已有 NTFS 盘的自动引导逻辑）、S-13（ARM64 支持范围/宿主架构识别）、L-01/L-02（panic 策略与日志裁剪）、D-01～D-07（README/指南/需求修正）、B-04/B-05（CI 加固）。

---

附：本次审计的证据主要来自 HEAD `8986468` 源码、Release v0.1.3 资产（<https://github.com/Wd0g/RBoot/releases/tag/v0.1.3>）、团队报告 `docs/audit/06-reboot-hijack.md` 与下列官方文档：Cargo Book（manifest/rust-version、config、profiles、resolver）、Rust std（`env::args`、`process::Command`、`catch_unwind`）、Microsoft Learn（CreateProcessW、CreateFileW、ShellExecuteW、LoadLibraryExW、应用清单、Windows 自动化安装安全、shutdown、GetNativeSystemInfo/IsWow64Process2、Arm 仿真）、GitHub Docs（Actions 安全加固、权限、事件触发）。本地发布产物只读分析保存在临时目录，未写入仓库。
