<p align="center"><img src="assets/logo_128.png" width="96" alt="RBoot logo"></p>

# RBoot

> Logo 源文件：assets/logo.svg；重新生成 PNG / ICO：cargo run --example make_icon --features icongen

基于 Rust 的轻量级、单文件 Windows 装机工具。界面使用 [gpui](https://crates.io/crates/gpui-unofficial) + [gpuikit](https://crates.io/crates/gpuikit)，采用“安静的安装向导”设计：顶部一层任务导航、单列内容、底部唯一主按钮、原生标题栏；设计原则与线框见 [docs/UI_DESIGN.md](docs/UI_DESIGN.md)。

## 四大功能

| 页面 | 作用 |
|---|---|
| 启动盘 | 使用本地 ISO 制作 Windows 安装 U 盘（MBR / GPT，FAT32，自动拆分 install.wim） |
| 一键重装 | 两步：先制作带应答文件的重装 U 盘（不动系统盘），重启确认后清空系统盘并自动安装 |
| 下载 ISO | 独立下载微软官方 Windows ISO：默认保存到当前用户 Downloads，显示进度/速度，支持暂停/继续与取消；完成后自动设为本地镜像 |
| 磁盘工具 | 列出全部本地磁盘（系统盘/引导盘标记为“受保护”，仅可查看，每块盘带分区占比小条；不自动选中内置数据盘）；整盘重建分区表（默认 GPT）并格式化（NTFS / exFAT / FAT32），或只格式化某个分区 |

### 一键重装（unattend_gen + reboot_hijack）

1. **unattend_gen**（`src/unattend.rs`）：U 盘制作完成后，在根目录写入 `autounattend.xml`，并在 `rboot\` 下写入 `guard.cmd`、`halt.cmd`；同时删除旧的 `armed.flag` / `fired.flag` / `commit.flag`。此阶段只是“已准备（prepared）”，**不写 `armed.flag`，也不会改动系统盘**。
   - `WillWipeDisk=true`，自动分区全部使用显式 `<Size>`（不再使用 `<Extend>`）：
     - UEFI：EFI 300MB + MSR 16MB + 系统分区 + 额外数据分区 + **Recovery 1024MB（最后）**；
     - Legacy BIOS：系统保留 500MB + 系统分区 + 额外数据分区 + **Recovery 1024MB（最后）**；
     - Recovery 为 NTFS、卷标 `Recovery`、无盘符；GPT TypeID `de94bba4-06d1-4d40-a16a-bfd50179d6ac`，MBR TypeID `0x27`。系统分区“占满剩余”解析为 `总容量 - 引导/保留开销 - 1024MB Recovery - 64MB 尾余量`；最后一个“占满剩余”数据分区也解析为明确的 MB 数；滑块与可用空间均已扣除 Recovery 与尾余量。
     - 因 Recovery 占一个主分区，**Legacy/MBR 最多新增 1 个数据分区**（系统保留 + 系统 + 数据 + Recovery = 4 个主分区）；**UEFI/GPT 最多新增 10 个**。界面分区预览包含“恢复分区 1 GB”。
   - 跳过 Win11 的 TPM / 安全启动 / 内存 / CPU 检查（`LabConfig`）；跳过联网与微软账户：`BypassNRO` 仅对旧版 Windows 有效，另写 `HideOnlineAccountScreens` / `HideWirelessSetupInOOBE` 并使用本地账户。
   - 版本由微软公布的通用安装密钥 + `/IMAGE/INDEX` 选择（制作时读取 install.wim 元数据解析，镜像里没有所选版本则在碰任何磁盘前报错）。若当前系统的 EditionID 属于所选大版本（如 Home 的 Core / CoreCountrySpecific / CoreSingleLanguage），优先选择同一 EditionID 的映像；若镜像不含该子版本，可能需要重新激活。**安装界面语言由镜像决定**；“系统语言 / 输入法”只影响区域与输入法，不改变显示语言。
   - **磁盘与分区**（三步向导的“磁盘与分区”步骤）：系统分区可“整块盘只留 C:”（扣除 Recovery 与 64MB 尾余量后的剩余），或“分一个 D: 存数据”——滑块 + 100/200/300 GB、50%、80% 快捷设置 C: 大小（下限 50 GB）；再**添加任意多个新分区**（上限见上）。每个新分区可设置卷标、盘符（D–Z，自动避开其它磁盘已占用的盘符）、大小（GB）或“占满剩余”（仅最后一个数据分区；添加时自动把末行的剩余空间对半拆分）；带实时预览分区条，容量超出、盘符重复、大小无效会就地报错并禁止制作。系统盘固定为 C:（由 Windows 安装程序决定）。安装阶段**不写 `<Letter>`**；新分区盘符在进入新系统后由 specialize 与首次登录的 PowerShell `Set-Partition` 按分区号补设（失败不影响安装，可能只是没有盘符）。
   - **精确锁定目标硬盘**：用 Rust 取得系统盘所在的物理磁盘号与 Disk ID（MBR 签名 / GPT GUID），把 `DiskID` 写死进 XML，只对这一块盘清盘，其它硬盘不出现在应答文件中。
   - **磁盘身份守卫**：WinPE 里的磁盘编号不保证与旧系统一致（从 U 盘启动时 U 盘常被编为 Disk 0）。在 windowsPE 阶段、磁盘配置之前先运行 `guard.cmd` 检查：`armed.flag` 与 `commit.flag` 必须同时存在；读得到的固件模式必须与布局一致（读不到只警告继续）；指定磁盘号的 Disk ID 必须等于制作时记录的值；该磁盘不能是 USB 设备。全部通过后，在倒计时**之前**消耗令牌（`armed.flag` → `fired.flag`，确认 `armed.flag` 已消失，删除 `commit.flag`），再显示 **10 秒**清盘倒计时后交由 Setup 执行。任一检查不通过：不改动任何数据，显示 `RBoot SAFETY STOP` 与原因，约 **60 秒**后执行 `wpeutil shutdown` 关机并在原地循环等待（不返回 Setup）。守卫脚本缺失 / 为空 / 损坏 / 未消耗令牌时，windowsPE 的第二条 `token_check_command` 会发现“有 `autounattend.xml` 但没有 `fired.flag`”并调用 `halt.cmd` 无限等待，同样 fail-closed。每一步写入 U 盘 `rboot\guard.log`。
- **清理与自动登录**：`FirstLogonCommands` **始终生成**——包含可选的系统外观命令、非空密码时把 `AutoLogonCount` 清零（避免二次自动登录），以及异步启动 `$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd` 的命令。清理脚本在首次登录后等待约 20 秒（让 Setup/OOBE 释放 Panther 文件锁），再删除 `%windir%\Panther\unattend*.xml`、`Panther\Unattend\*.xml`、`Panther\UnattendGC\*.xml`，并对 C..Z 中带 `rboot\guard.cmd` 的盘删除 `autounattend.xml` 与 `autounattend.xml.rboot-bak*`；specialize 阶段也仅在同盘根存在 `rboot\guard.cmd` 时删除 `autounattend.xml` 及其 `.rboot-bak*` 备份。空密码不生成 `AutoLogon`（避免登录循环）；非空密码生成一次性 `AutoLogon`（`LogonCount=1`，并在首次登录后清零）。密码 >127 字符或含控制字符会在制作前报错。成功安装并首次登录后，明文应答文件 / 备份会被自动清理；`Panther\setupact.log` 等日志不会被删除。安装失败、提前拔 U 盘、U 盘无盘符或未进入桌面时仍可能残留，请手动清理。该延迟清理路径已在 Win10 Legacy VM 中验证（见 [TEST_REPORT.md](docs/TEST_REPORT.md) 5.3）。
2. **reboot_hijack**（`src/reboot.rs` + `src/app/reinstall.rs`）：
   - 最终确认后 `do_reboot` 重新核对系统盘号 + Disk ID，复核 U 盘物理身份（磁盘号 / 厂商 / 型号 / 序列号 / 容量 / 总线）与当前盘符，并重新定位 U 盘上的 `autounattend.xml`、`rboot\guard.cmd` 与 `rboot\halt.cmd`（三者缺任一即拒绝重启）；若期间换盘 / 格式化 / 找不到文件则拒绝重启。
   - **仅当**本机为 UEFI、U 盘为 FAT 且含 `\EFI\BOOT\boot*.efi`、且 Ready 的 `auto_boot` 成立时，才写入一次性 `Boot####`（短格式设备路径：HD(分区 GUID 或 MBR 签名) + `\EFI\BOOT\BOOTX64.EFI`）并设置 `BootNext`——只对下一次重启生效，不改动 BootOrder。Legacy BIOS、UEFI 下的非 FAT 盘或缺少 EFI 启动文件时不写 `BootNext`，界面提示“重启后手动选 U 盘”（多数固件无法从 NTFS 启动安装介质）。
   - 随后创建隐藏顶层窗口的关机监听器；在 `BootNext` / 监听器就绪之后、发起关机之前才写 `armed.flag`（制作 / 写盘阶段始终未上膛），并由 `InitiateSystemShutdownExW` 启动 20 秒倒计时。**只有 Windows 真正提交关机 / 重启**（收到 `WM_ENDSESSION` 且 `wParam=TRUE`、且不是注销 `ENDSESSION_LOGOFF`）时才写入 `rboot\commit.flag`；仅注销不会写 `commit.flag`（守卫不会因此放行，也不会消耗令牌）。失败时撤销 `BootNext` / `Boot####` 并清 `armed` / `commit`。因此取消、失败、进程被杀、外部 `shutdown /a` 等都不会留下 `commit.flag`。
   - **应用内取消**：停止关机监听、`AbortSystemShutdownW`、删除 `BootNext` / `Boot####`、删除 `armed` / `commit`；任一步失败的具体错误显示在就绪栏。倒计时结束 5 秒后仍未观察到关机提交时，也会自动撤销启动项与 U 盘令牌并把状态置为失败提示（如“关机未发生或已被取消；已自动撤销启动项和 U 盘令牌。”）。
   - **不要依赖外部中止**：`shutdown /a`、结束进程、冷重启 / 手动重启都不会产生 `commit.flag`；即使 `BootNext` / 启动项残留，WinPE 守卫也会因缺少 `commit.flag` 走 `:stale` 安全停止、不会清盘。重新打开 RBoot 时会清理 `BootNext` 仍指向 RBoot 的遗留启动项；建议始终使用界面上的“取消重启”。
   - **Legacy BIOS**：无法由软件切换启动项；Ready 页会醒目提示“手动选择 U 盘”，主按钮仍为“重启并清空系统盘”。必须先通过该按钮进入 RBoot 的倒计时关机流程（写 `armed` 并在 Windows 提交关机时写 `commit`），关机后在启动菜单手动选择 U 盘；直接冷重启 / 手动重启不会写 `armed+commit`，守卫会安全停止。
   - **单实例**：同一时间只允许一个 RBoot 实例运行；第二个实例会提示“RBoot 已在运行，请先关闭已有窗口。”后退出，避免互相清理启动项。
   - **已有启动盘可直接沿用**：在“安装盘”步骤选“使用已有启动盘（不清空）”，工具只检测该盘是否是 Windows 安装盘（`sources\boot.wim`、安装映像、`\EFI\BOOT`），列出其中的版本，然后只写入 prepared 的 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd`（按选项还会写入 `sources\$OEM$` 外观文件），并清除旧令牌，不清除 U 盘；原有的 `autounattend.xml` 会备份为 `autounattend.xml.rboot-bak`（已存在则 `.rboot-bak.1` / `.2`…，不覆盖旧备份；RBoot 自己生成的旧应答文件会被替换）。UEFI 下若该盘不是 FAT 或缺少 `\EFI\BOOT` 启动文件，Ready 页会以“手动选择 U 盘”警告提示（多数固件无法从 NTFS 启动安装介质）；Ventoy 这类镜像引导盘暂不支持。
   - **系统外观选项**（“系统设置”步骤，默认关闭）：① 删除桌面快捷方式左下角的箭头；② 显示文件扩展名与隐藏文件。采用两层互为兜底的实现：
     - `sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd`：Setup 会把 `\$OEM$\$$` 拷到 `%WINDIR%`，该脚本以 SYSTEM 权限在首次登录前执行——写 HKLM 的 `Shell Icons\29` 指向 `%WINDIR%\blank.ico`（透明图标），并把 `HideFileExt=0` / `Hidden=1` 写入 Default 用户及已有用户的 NTUSER.DAT，因此对所有用户生效；
     - `autounattend.xml` 的 `FirstLogonCommands`：首次登录时改当前用户的 HKCU，并重启资源管理器、清图标缓存，让效果立刻可见。
     - 已有的 SetupComplete.cmd 不会被覆盖，只合并 / 替换 RBoot 自己的片段（关闭选项时会清理）。执行日志：`%windir%\Setup\Scripts\rboot-setupcomplete.log`。
3. 流程：先制作 U 盘（只写 prepared，不碰系统盘）→ Ready 页勾选“我已备份系统盘上的数据，确认重启后清空「磁盘 N」”→ 最终确认框（列出被清除的分区与新布局，含恢复分区）→ 重启前复核系统盘与 U 盘身份、重新定位应答文件 / 守卫 / 停止脚本 → 写入 `armed` 并启动 20 秒倒计时 → Windows 提交关机时写 `commit` → 重启后自动（UEFI + FAT + EFI 启动文件）或手动（Legacy / 非 FAT）从 U 盘引导 → 守卫通过后显示 10 秒倒计时 → 清盘、分区、安装。

## 功能（启动盘）

- **镜像来源：本地 ISO**
  - 默认列出当前用户 `Downloads`（`%USERPROFILE%\Downloads`）中的 `.iso` 文件（按修改时间倒序），点击列表项即可选用；也可点“从其他目录选择 ISO…”通过文件选择器从其它目录选择，或直接把 ISO 拖入窗口。当前选择不在 Downloads 时以一行“其他位置”显示并仍可直接使用。
  - 在线下载已独立为顶部导航的“下载 ISO”页面（见下节）；启动盘页不再内嵌在线下载。
- **USB 安全防护**
  - 只列出总线类型为 USB 的磁盘；永远排除系统盘、`%SystemRoot%` 所在盘、本程序所在盘，以及承载引导分区的其它非 USB 磁盘。保护判定**始终扫描所有非 USB 物理盘**：凡承载 GPT ESP、MBR `0xEF` 或 MBR 活动分区（`0x80`）的非 USB 盘都加入保护集（USB、虚拟盘 / VHD / 存储空间跳过扫描）。因此磁盘工具会对这类内置盘直接拒绝整盘重建 / 分区格式化。镜像文件位于目标 U 盘时拒绝写入。系统盘在 USB（Windows To Go）或虚拟盘 / 存储空间时，一键重装会被拒绝。
  - 写入前用 磁盘号 + 厂商 / 型号 + 序列号 + 容量 + 总线 二次校验，并弹出不可跳过的确认框。
  - 写入前锁定（`FSCTL_LOCK_VOLUME`）并卸载（`FSCTL_DISMOUNT_VOLUME`）目标盘上的所有卷，再打开物理盘读写句柄；物理盘本身以共享读写方式打开（**不是句柄独占**），安全依赖卷锁 + 卸载以及随后的身份 / 保护集复核。非 USB 磁盘若有卷无法锁定，直接中止，不强制卸载。
- **底层写入**
  - 清除旧分区表（含 GPT 备份），自写 MBR / GPT（CRC32、保护性 MBR），1 MiB 对齐。GPT 整盘重建的 NTFS/exFAT 分区可使用整盘可用空间（含 >2 TiB）；FAT32 与 MBR 受 32 位扇区计数 / LBA 限制（超出时会告警且只使用可表示范围，见“已知限制”）。
  - 自写 FAT32 格式化器（整盘重建时不受 Windows 32 GB 限制，数据区 1 MiB 对齐）。
  - ISO 通过 Windows 自带 `virtdisk` API 只读挂载（UDF / ISO9660 全由系统驱动解析），逐文件拷贝，4 MiB 缓冲、分段 `sync` 保证进度真实。
  - `install.wim` 超过 4 GB 时用系统自带 `wimgapi.dll` 拆分为 `install.swm`…（动态加载，无链接依赖）。
  - UEFI：镜像内 `efi\boot` 即可引导；Legacy BIOS：MBR 方案下调用镜像自带的微软 `boot\bootsect.exe /nt60 X: /force /mbr` 写入 MBR 与 NT6 引导扇区。
  - MBR 活动分区标志：启动盘制作（含重装 U 盘）写 `0x80`；磁盘工具整盘重建 MBR 时仅 USB 目标（bus=7）写 `0x80`，内置数据盘写 `0x00`（GPT 忽略该字段），避免刚写入的活动分区被自身的引导盘保护逻辑拦截。
  - 格式化校验：自写 FAT32 与 `FormatEx` 路径在成功后都会核对实际文件系统；`FormatEx` 后若 MBR 分区类型字节与目标文件系统不符（如 FAT32 `0x0C` 被改写为 `0x0B`）只记录警告，不自动改写 MBR。
  - 分区方案：启动盘页 UEFI 默认 GPT、Legacy BIOS 默认 MBR（可手动切换；GPT 仅支持 UEFI，界面会提示）；重装页同样按固件自动选；磁盘工具默认 GPT（数据盘）。
  - 结果与警告：Boot / Format 结果栏显示全部警告（Legacy BIOS 引导码写入失败、容量受 32 位限制而未分配、UEFI 启动文件缺失、`FormatEx` 改写 MBR / GPT 分区类型等）；磁盘工具读取所选磁盘分区信息失败时会阻止格式化并提示刷新（不沿用旧盘符 / 旧分区）。
- **单文件**：`cargo build --release --locked` 得到静态 CRT 的单个 `rboot.exe`（嵌入的清单为 `asInvoker`，管理员权限由运行时 `ShellExecuteW("runas")` 请求）；发布版默认启动时通过 UAC 请求管理员权限（取消 UAC 或设置 `RBOOT_NO_ELEVATE` 时以非管理员继续运行）。


## 在线下载 ISO（独立页面）

- 顶部导航“下载 ISO”：选择 Windows 版本 / 架构与语言；默认保存到当前用户 `Downloads`（`%USERPROFILE%\Downloads`），可“更改…”或“恢复默认”。
- 下载接口与安全策略：微软官方 `software-download-connector`，获取 `download.prss.microsoft.com` 及其子域（如 `software.download.prss.microsoft.com`）的官方直链；仅允许 `https://`，重定向逐跳校验主机白名单；缺 `Content-Length`、异常 206、416 且无法确定远端总长时 fail-closed；返回链接无所选架构时明确报错，不回退到其它架构；代理仅支持 `http://`，错误文本会去掉 URL 查询串。
- 下载过程显示进度与速度；底部主按钮随状态变化：开始下载 → 暂停下载 → 继续下载 → 完成后去制作启动盘；取消按钮在进度面板内。**暂停/继续**：暂停停止读写并保留 `.part`，继续从当前任务恢复；**取消**：停止下载并清理未完成的 `.part`；失败时保留 `.part`，点“重试下载”可断点续传；目标 ISO 已存在且无 `.part` 时直接使用，不重复下载。
- 下载完成（或目标已存在）后自动设为启动盘/一键重装的本地 ISO，并把计算出的 SHA-256 填入校验框；也可在启动盘/一键重装页的“下载目录中的 ISO”列表中直接看到。
- 下载是独立任务：可以切换到其它页面继续操作；下载尚未结束（运行或暂停）时关闭窗口会被阻止，需先继续完成或取消。


## 下载与发布

- 在 [Releases](https://github.com/Wd0g/RBoot/releases) 下载 `rboot.exe`（单文件，静态 CRT，约 10 MB），对照 `SHA256SUMS.txt` 校验；或下载 `RBoot-vX.Y.Z-windows-x64.zip`（内含 `rboot.exe`、`README.md`、`REINSTALL_GUIDE.md`、`LICENSE-MIT`、`LICENSE-APACHE`、`THIRD_PARTY_NOTICES.md`）。双击运行，会自动请求管理员权限。
- 推送形如 `v0.1.4` 的标签（格式 `vX.Y.Z`）会触发 GitHub Actions（`.github/workflows/release.yml`）：校验 tag 与 `Cargo.toml` / `Cargo.lock` / `assets/rboot.rc` 版本一致 → `cargo test --locked` → `cargo build --release --locked` → 校验产物版本资源 / x64 / 静态 CRT → 打包并断言 zip 内容 → 创建 Release。`ci.yml` 在 push 到 `main` 或 PR 时用 Rust 1.100.1（当前 MSRV 1.100；锁定依赖 gpui 1.32 需要）运行单元测试与 release 构建；`workflow_dispatch` 只产出构建 artifact，不发布。
- **实机重装前请阅读 [docs/REINSTALL_GUIDE.md](docs/REINSTALL_GUIDE.md)**（发布 zip 内也包含同一份指南）。
- 可执行文件未做代码签名，首次运行时 SmartScreen 可能提示，属正常现象；请先核对 SHA-256，Release 正文也注明了未签名提示。

## 安全设计摘要

- **fail-closed 的受保护磁盘判定**：系统盘（以 `GetSystemWindowsDirectoryW` 取得）、本程序所在盘、承载引导分区（GPT ESP / MBR `0xEF` / 活动分区 `0x80`）的其它非 USB 磁盘一律受保护。**无论系统盘是否已有引导分区，都会扫描所有非 USB 物理盘**（USB、虚拟盘 / VHD / 存储空间跳过扫描；非 USB 常规盘的 open 仅把“不存在 / 无介质”类错误视为跳过）。任何一项无法解析（盘符→物理盘映射失败、布局 / 描述符读取失败、系统盘为 VHD / 虚拟盘 / 存储空间等）就把**所有**磁盘视为受保护并拒绝写入，界面显示红色提示。该保护也作用于磁盘工具：承载 ESP / 活动分区的内置盘会被拒绝整盘重建 / 分区格式化。重装目标还会与 `%SystemDrive%` 交叉校验，不一致或解析失败即拒绝；系统盘在 USB / 虚拟盘 / 存储空间上时拒绝一键重装。
- **写前核对**：厂商 / 型号 / 序列号 / 容量 / 总线在卸载卷之前（只读句柄）和打开最终读写句柄之后各核对一次；保护集在打开最终句柄后也会再次复核。跨多块磁盘的动态卷 / 存储空间直接拒绝；非 USB 磁盘要求卷锁定成功，绝不强制卸载。物理盘以共享读写方式打开，不是句柄独占（见上）。释放锁并挂载新分区后，还会再次复核目标盘身份 / 保护集与卷起始偏移（`mount_partition_verified` / `verify_volume_layout`），并校验新分区仍在分区表中；分区模式在 `FormatEx` 前也复核盘符对应的 offset / 长度。
- **镜像所在盘 / 临时目录检测**：镜像路径与系统临时目录的所在盘解析失败、或路径无法确认（如 `\\.\` 设备路径）时一律拒绝；UNC / 网络路径视为不在本地磁盘上。
- **重装 U 盘的 Ready 快照**：制作完成时保存 U 盘快照（磁盘号 / 型号 / 序列号 / 容量 / 总线 / 盘符）、系统盘号 + Disk ID + 容量、布局与镜像来源；重启前用 `usb::verify_target` 复核 U 盘并重新定位盘符 / 应答文件 / `guard.cmd` / `halt.cmd`（缺任一即拒绝重启）。其它页面写盘或格式化同一 U 盘会清除 Ready；任何影响应答文件的设置（精确布局、镜像来源、系统盘身份、UEFI / 时区、目标 U 盘磁盘号等）改动后，界面显示“设置已更改”，必须重新写入。
- **倒计时与任务期间的全局保护**：倒计时中禁止切换页面、启动新任务、拖入 ISO；内容区变暗并拦截鼠标；决策栏与 Ready 内容显示倒计时；关闭窗口会被系统消息框拦截（不再写入不可见的 `form_error`）。任务期间禁止关闭窗口，**并通过隐藏窗口 + `ShutdownBlockReasonCreate` 阻止系统关机 / 注销（Windows 会显示原因）**，直到任务结束；不扫描磁盘 / 不改选中项；worker 线程 panic 会被捕获并给出“任务失败”结果而不是卡死；崩溃写日志（主线程崩溃弹窗提示，worker 崩溃由任务结果提示）。**同一时间只允许一个 RBoot 实例**（第二实例提示后退出），避免互相清理启动项。
- 磁盘工具对非 USB 磁盘还需要额外勾选确认。

## 界面设计

设计哲学：**一块盘，一个决定。像安静的 Windows 安装向导：一页只做一件事，只给一个主按钮；动手前把“哪块盘、会发生什么”念给用户听；其余解释按需展开。** 完整设计文档（需求点、信息架构、四页线框、危险分层、组件与验收）见 [docs/UI_DESIGN.md](docs/UI_DESIGN.md)。

- **外壳**：原生 Windows 标题栏（拖动/最小化/最大化/关闭）+ 顶部一层任务导航（启动盘 / 一键重装 / 下载 ISO / 磁盘工具；右侧“帮助”“日志”）+ 单列内容 + 底部决策栏。去掉 VS Code 式活动栏、二级侧栏、彩色状态栏与窗口内功能枚举。
- **每页一件事**：启动盘 3 步（目标 U 盘 → Windows 镜像 → 写入选项）；一键重装为两阶段向导（安装盘 → 磁盘与分区 → 系统设置；制作完成进入 Ready，再单独确认重启清盘）；下载 ISO 2 步 + 进度/结果；磁盘工具 2 步。主按钮始终在右下角，缺什么就写“还差：…”。
- **对象与后果**：决策栏常显“将清空：磁盘 N · 型号 · 容量 · 盘符 / 将写入：ISO · 格式”；确认框重复对象、写入内容、删除范围与不可恢复；重装 Ready 页明说“尚未清空任何东西”。
- **危险分层**：L0 持续上下文（目标卡/决策栏）→ L1 就地限制（手动引导、FAT32、内置盘、传输/激活等）→ L2 统一确认框（动词按钮、默认取消、破坏性红色）→ L3 页面唯一阻断条（管理员/保护失败/布局错误，附修复动作）→ L4 应用内“帮助” → L5 结果与日志。红色只给系统盘/内置盘与阻断，U 盘目标用主色 + “清空并准备”动词 + 确认；静态“安全防护 ✓”与满屏黄红提示已移除。
- **视觉**：浅色（画布 `#F4F6F8`、卡片 `#FFFFFF`、文字 `#1B1F24`、强调 `#0F6CBD`、危险 `#C42B1C`、警告 `#8A5A00`、成功 `#0F7B3E`），Microsoft YaHei UI；卡片 8px 圆角、控件 6px 圆角、1px 边框；一屏一个实心主按钮，内容区不再放实心蓝按钮。
- **帮助**：顶部“帮助”打开应用内说明（启动盘原理、重装两阶段与守卫/令牌、手动引导、下载与校验、受保护磁盘、管理员与日志、已知限制）；主界面不再放解释性长文。点击遮罩或右上角关闭；帮助打开时替换整个界面，避免误点导航。
- **已知交互边界**：自绘列表行/设备行目前主要支持鼠标点击（未完整接入 Tab 焦点与键盘选择）；帮助面板未绑定 Esc（用关闭按钮或点击遮罩）；倒计时/任务期间仍按原有逻辑全局阻塞切页与关窗。

截图见 `target/test-artifacts/ui-redesign/`（构建产物目录，不入版本库）。

## 构建

```powershell
cargo build --release --locked   # target\release\rboot.exe
cargo test --locked              # 单元测试（不运行 #[ignore] 的磁盘 / 联网自测）
```

要求：Windows 10/11 x64；**Rust 1.100+**（MSRV；`Cargo.toml` 的 `rust-version = "1.100"`，CI / Release 固定 Rust 1.100.1；锁定依赖中的 gpui-util 1.32 需要 `slice::as_array`（1.93 稳定）、gpui-macros 1.32 需要 `str::trim_prefix`（1.100 稳定））与 MSVC 工具链 + Windows SDK。gpui 的着色器需要 Windows SDK 里的 `fxc.exe`（CI 会自动定位；本机有多个 SDK 或自动定位失败时，可手动设置 `GPUI_FXC_PATH` 指向 x64 版本的 `fxc.exe`）。静态 CRT 由 `.cargo/config.toml` 设置（`+crt-static`）。依赖固定为 `gpui-unofficial =1.14.2`（与 gpuikit 0.9.0 匹配）。

本机完整测试记录（Windows 10 + MSVC/SDK/fxc、cargo test、release 构建、守卫 mock 仿真、UI 冒烟）见 [docs/TEST_REPORT.md](docs/TEST_REPORT.md)。管理员级 VHD e2e / 系统只读测试可运行 `scripts/run-admin-tests.ps1`（会弹一次 UAC；只操作新建测试 VHD，不写物理盘/NVRAM）。

## 开发自测（不会碰真实 U 盘）

端到端测试只允许写入“文件虚拟磁盘（VHD）”，并要求厂商字段为 `Msft`：

```powershell
# 1. diskpart: create vdisk file=...\test.vhdx maximum=8192 type=expandable ; attach vdisk
# 2. 用 IMAPI2FS 生成含 bootmgr / efi\boot / sources\install.wim 的测试 ISO
$env:RBOOT_ALLOW_VHD = "1"; $env:RBOOT_TEST_DISK = "<VHD 磁盘号>"; $env:RBOOT_TEST_ISO = "...\fake.iso"
$env:RBOOT_TEST_FILE_LIMIT = "20000000"; $env:RBOOT_TEST_PART_BYTES = "15000000"   # 用小文件演练 WIM 拆分
cargo test e2e_vhd -- --ignored --nocapture
```

## 已知限制

- **Win10 Legacy BIOS（MBR）路径已在 Hyper-V Gen1 VM 中完成端到端安装验证**：WinPE 守卫通过、Setup 清盘安装、Recovery 0x27 分区与 FirstLogon 延迟清理均成功（详见 [TEST_REPORT.md](docs/TEST_REPORT.md) 5.3）。**UEFI/GPT 路径（含固件 `BootNext` 接管）、Win11 24H2+ 与真实物理 U 盘/物理机重启仍未实机验证**：仓库内没有 XSD 校验脚本；“根 XSD 校验”只在开发期离线做过，`RunSynchronousCommand\Path` 的 259 字符上限有单元测试。固件是否按 `BootNext` 进入 U 盘、Setup 是否按预期执行 `RunSynchronous` / `FirstLogonCommands` / 盘符补设，取决于具体主板与镜像版本；Recovery 分区在 Windows 11 24H2+ Modern Setup 中的行为、守卫在 Win11 WinPE 中是否先于 `DiskConfiguration` 执行、`RunSynchronous` 是否被等待、`armed` / `commit` 令牌在真实关机 / 取消路径下的表现、`FormatEx` 超时等也均未实机验证。首次使用前请在 Hyper-V 第二代虚拟机（两块虚拟盘）中演练 UEFI/GPT 路径。
- **Windows 11 24H2 / 25H2 / 26H2 的一键重装尚未实机验证**：新增的 Recovery/WinRE 分区是否符合各版本 Modern Setup 要求、守卫 / 令牌时序与 `FormatEx` 超时等均未实机验证；发布前请在 VM 中分别演练默认布局与自定义布局。
- 守卫在磁盘编号 / Disk ID 不一致时会**安全中止**而不是自动改号，此时请改用手动选盘安装；这是有意的取舍：宁可不装，也不误删其它硬盘。固件模式读不到时只警告并继续（只防“装不上”，不防数据丢失）。
- 一次性启动项依赖固件采用 `BootNext`：部分主板会忽略 / 不持久 `BootNext`，或受旧 `BootOrder` 项影响；此时重启后仍进入原系统，请手动从 U 盘启动（安装仍会自动进行）。`Boot####` 项从 `0x0B07` 起找空槽（0B07 被占用时为后续空槽），不加入启动顺序；成功重装后固件消费 `BootNext` 后该项可能残留；清理仅在 UEFI 下 RBoot 启动且已提权、且 `BootNext` 仍指向 RBoot 项时发生。
- 重装 U 盘的 Ready 保存制作时的 U 盘快照（磁盘号 / 厂商 / 型号 / 序列号 / 容量 / 总线 / 盘符）并绑定系统盘身份、精确布局、镜像来源与目标 U 盘；重启前会再次核对系统盘身份（磁盘号 + Disk ID）、U 盘物理身份并重新定位 `autounattend.xml`、`guard.cmd`、`halt.cmd`（缺任一即拒绝重启）。若期间换盘、重新格式化 U 盘、盘符漂移或设置改动，会拒绝重启 / 显示“设置已更改”，请重新写入或重新制作；其它页面写盘 / 格式化同一 U 盘会清除 Ready。
- 重启倒计时内请使用界面上的“取消重启”：会停止关机监听、`AbortSystemShutdownW`、删除 `BootNext` / `Boot####` 与 `armed` / `commit`；失败的具体错误显示在就绪栏。倒计时结束 5 秒后仍未观察到关机提交时，RBoot 会自动撤销并提示“关机未发生或已被取消”。外部方式（`shutdown /a`、结束进程、冷重启 / 手动重启）不会产生 `commit.flag`，守卫会安全停止、**不会清盘**，但 `BootNext` / 启动项可能残留，请重新打开 RBoot 清理。
- **错过启动 / 固件忽略 `BootNext` 时的令牌残留**：手动引导模式（Legacy BIOS，或 UEFI 下 U 盘非 FAT / 缺 EFI 启动文件）下若重启后未立即在固件启动菜单选择该 U 盘，或自动 UEFI 模式下固件忽略 `BootNext` 而进入原系统，U 盘上可能仍保留 `armed.flag` + `commit.flag`；下次手动引导该 U 盘仍可能触发清盘（守卫只校验令牌与磁盘身份）。再次使用前请打开 RBoot 重新写入应答文件（会清除旧令牌），或手动删除 U 盘 `rboot\armed.flag` 与 `rboot\commit.flag`；`cleanup_stale` 只清理 `BootNext` 仍指向 RBoot 的 NVRAM 项，不会清除 U 盘令牌。仅注销（`ENDSESSION_LOGOFF`）不会写 `commit.flag`，守卫不会因此放行。
- **已有启动盘若为 NTFS / exFAT（如 Rufus UEFI:NTFS）或缺少 `\EFI\BOOT` 启动文件**，UEFI 下 Ready 会警告并转为手动引导：多数固件无法读取该分区，不写 `BootNext`，重启后需手动选择 U 盘启动（固件需支持从该文件系统启动）。
- **Legacy BIOS**：无法自动切换启动项；必须通过 RBoot 的“重启并清空系统盘”完成倒计时关机（写 `armed`，Windows 提交关机时写 `commit`），Ready 页会以“引导方式：手动选择 U 盘”提示，再手动选择 U 盘启动。直接冷重启 / 手动重启不会写 `armed+commit`，守卫会安全停止（不清盘）。
- 密码以**明文**写入应答文件（Windows 应答文件机制所限）。空密码不生成 `AutoLogon`（需在登录界面手动登录）；密码 >127 字符或含控制字符会在制作前报错。成功安装并首次登录后，`FirstLogonCommands` 会异步启动 `rboot-cleanup.cmd`，延迟约 20 秒后清理 `%windir%\Panther\unattend*.xml`、`Panther\Unattend\*.xml`、`Panther\UnattendGC\*.xml` 与带盘符 U 盘上的 `autounattend.xml` / `.rboot-bak*`（`Panther\*.log` 日志不删除）；specialize 也会在同盘存在 `rboot\guard.cmd` 时删除盘根 `autounattend.xml` 及 `.rboot-bak*`。若安装失败、提前拔 U 盘、U 盘无盘符或未进入桌面，这些文件仍可能保留明文密码，请手动检查 U 盘与 `C:\Windows\Panther` 并删除，且不要复用重要密码。
- 只有 `install.wim` 支持 >4 GB 自动拆分；`install.esd` 或其它 >4 GB 文件会直接报错（微软媒体创建工具生成的 `install.esd` 通常约 4.4–5.1 GB，请改用含 `install.wim` 的 ISO）。
- 系统盘在 USB 设备上（Windows To Go）时一键重装被拒绝；目标盘为 USB 之外的虚拟盘 / 存储空间时也会被拒绝（VHD 仅用于开发自测）。
- 发布版默认自动请求管理员权限；取消 UAC 或设置 `RBOOT_NO_ELEVATE=1` 时会以非管理员继续运行（写入 / 格式化 / 重装不可用；页面顶部出现唯一“需要管理员权限”提示与“以管理员身份重新启动”按钮，决策栏显示“还差：管理员权限”）。`RBOOT_NO_ELEVATE` 仅对发布版生效，调试构建不会自动提权。
- **仅发布 x64 构建**：不提供 ARM64 版本，ARM64 主机 / 镜像未实机验证、不在支持范围；在线下载列表中的 ARM64 条目在 x64 主机上会被镜像架构校验拒绝，无法用于一键重装。
- **内置盘若承载 GPT ESP / MBR `0xEF` / 活动分区（`0x80`）会被保护**：磁盘工具会拒绝对其整盘重建或分区格式化（这是防误删系统 / 引导盘的预期行为）；如需清空旧系统盘或双系统盘，请先清除活动标志 / ESP，或改用其它工具。MBR 活动标志的写入规则见“底层写入”（启动盘写 `0x80`；磁盘工具整盘重建仅 USB 目标写 `0x80`、内置数据盘写 `0x00`）。
- 磁盘工具：整盘重建 GPT 不创建 MSR 分区；整盘 FAT32 恒为快速格式化（只清元数据）；“仅格式化分区”走 `FormatEx`（无超时；取消后可能“已完成或部分完成”），成功后若 MBR 分区类型字节或 GPT 分区类型与预期不符只记录警告、不自动改写；读取所选磁盘分区信息失败时会阻止格式化并提示刷新（不沿用旧盘符 / 旧分区）。卷标规则：FAT32 为 ASCII 大写且 ≤11 字符，exFAT ≤11 个 UTF-16 码元，NTFS 仅过滤 `"*/:<>?\|` 与控制字符（≤32 个 UTF-16 码元）。
- Legacy BIOS 引导码依赖镜像内的 `boot\bootsect.exe`（微软官方 Windows 安装镜像均自带）；该程序未验签且以管理员权限运行，请只使用可信来源的 ISO。缺失时仅给出警告，UEFI 引导不受影响。GPT 方案仅支持 UEFI。
- “仅格式化所选分区”模式走 Windows 自带 `FormatEx`，FAT32 仍受 32 GB 限制（>32 GB 请用“整盘重建”或 NTFS / exFAT）；整盘重建的 FAT32 使用自写格式化器，不受此限制。GPT 整盘重建的 NTFS / exFAT 可用满容量；FAT32 受 32 位扇区计数限制（512e 约 2 TiB、4Kn 约 16 TiB），MBR 恒为 32 位 LBA（512e 约 2 TiB、4Kn 约 16 TiB），超出时告警且仅使用可表示范围（其余未分配）。
- 微软下载接口有反滥用限制（频繁请求 / 代理 / VPN 可能被拒绝，错误会明确提示）；`ProductEditionId` 随版本更新变化，维护点在 `src/download.rs` 的 `PRODUCTS`。仅支持 `http://` 代理（SOCKS / `https://` 代理会提前明确报错）；下载域名白名单仅 `download.prss.microsoft.com` 及其子域名（不使用宽泛的 `*.microsoft.com` / `*.azureedge.net`）；仅 `https://`、重定向逐跳校验；缺少 `Content-Length`、异常 206、416 且无法确定远端总长时 fail-closed（保留 `.part`，不会把不完整文件保存为 ISO）；错误信息与日志中的 URL 查询串会脱敏。
- 微软不公布 ISO 的 SHA-256 接口，在线下载的完整性依据为 Content-Length 校验 + 计算并显示哈希；如需比对请填写官网公布的哈希。
- `install.wim` 拆分阶段（`WIMSplitFile`）不可取消；整盘 NTFS / exFAT 格式化阶段无法可靠取消；`FormatEx` 取消后可能已完成或部分完成（需检查卷状态）。

## 许可

RBoot 以 **MIT OR Apache-2.0** 双许可发布：

- [LICENSE-MIT](LICENSE-MIT)（Copyright (c) 2026 RBoot contributors）
- [LICENSE-APACHE](LICENSE-APACHE)

第三方 Rust 组件及其许可证标识见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)（随发布 zip 一同分发；只列组件、版本、SPDX 标识与上游仓库，不复制许可证全文）。使用 Apache-2.0 组件时同时适用本仓库的 `LICENSE-APACHE`。
