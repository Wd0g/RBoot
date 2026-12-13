<p align="center"><img src="assets/logo_128.png" width="96" alt="RBoot logo"></p>

# RBoot

> Logo 源文件：assets/logo.svg；重新生成 PNG / ICO：cargo run --example make_icon --features icongen

基于 Rust 的轻量级、单文件 Windows 启动盘制作工具。界面使用 [gpui](https://crates.io/crates/gpui-unofficial) + [gpuikit](https://crates.io/crates/gpuikit)。

## 三大功能

| 页面 | 作用 |
|---|---|
| 启动盘 | 制作 Windows 安装 U 盘（本地 / 在线 ISO，MBR / GPT，FAT32，自动拆分 install.wim） |
| 一键重装 | 制作带应答文件的重装 U 盘，然后一键重启并从 U 盘自动清盘重装 |
| 磁盘工具 | 列出全部本地磁盘（系统盘标记为“受保护”，仅可查看，每块盘带分区占比小条）；整盘重建分区表（默认 GPT）并格式化（NTFS / exFAT / FAT32），或只格式化某个分区 |

### 一键全盘重装（unattend_gen + reboot_hijack）

1. **unattend_gen**（`src/unattend.rs`）：U 盘制作完成后，在根目录写入 `autounattend.xml` 与 `rboot\guard.cmd`。
   - `WillWipeDisk=true`，自动分区 EFI 300MB + MSR 16MB + 系统分区（UEFI），或 系统保留 500MB + 系统分区（Legacy BIOS）；
   - 跳过 Win11 的 TPM / 安全启动 / 内存 / CPU 检查（`LabConfig`），并跳过联网与微软账户（`BypassNRO` + 本地账户）；
   - 版本由微软公布的通用安装密钥 + `/IMAGE/INDEX` 选择（制作时读取 install.wim 元数据解析，镜像里没有所选版本则在碰任何磁盘前报错）；
   - **可调整的新分区方案**（页面“② 磁盘与分区”标签）：系统分区可“占满整盘”，或“自定义分区”——滑块 + 100/200/300 GB、50%、80% 快捷设置 C: 大小（下限 50 GB），再**添加任意多个新分区**（UEFI/GPT 最多 10 个，Legacy BIOS/MBR 最多 2 个）。每个新分区可设置卷标、盘符（D–Z，自动避开其它磁盘已占用的盘符）、大小（GB）或“占满剩余”（仅最后一个）；添加时自动把末行的剩余空间对半拆分；带实时预览分区条，容量超出、盘符重复、大小无效会就地报错并禁止制作。系统盘固定为 C:（由 Windows 安装程序决定）。新分区盘符在安装阶段通过 `<Letter>` 设置，并在首次启动时用 `Set-Partition` 按分区号再补一次。
   - **精确锁定目标硬盘**：用 Rust 取得系统盘所在的物理磁盘号与 Disk ID（MBR 签名 / GPT GUID），把 `DiskID` 写死进 XML，只对这一块盘清盘，其它硬盘不出现在应答文件中。
   - **磁盘身份守卫**：WinPE 里的磁盘编号不保证与旧系统一致（从 U 盘启动时 U 盘常被编为 Disk 0）。因此在 windowsPE 阶段、磁盘配置之前先运行 `guard.cmd`，用 diskpart 核对该编号磁盘的 Disk ID 是否等于制作时记录的值、且不是 USB 设备。不一致或找不到守卫脚本时，不改动任何数据，提示后 `wpeutil reboot` 回到原系统。
   - 重装后的 specialize 阶段会把盘根的 `autounattend.xml` 改名为 `.done`，避免遗留 U 盘再次触发清盘。
2. **reboot_hijack**（`src/reboot.rs`，仅 UEFI）：启用 `SeSystemEnvironmentPrivilege`，向 NVRAM 写入新的 `Boot####`（短格式设备路径：HD(分区 GUID 或 MBR 签名) + `\EFI\BOOT\BOOTx64.EFI`），再设置 `BootNext`——只对下一次重启生效，不改动 BootOrder；随后 `InitiateSystemShutdownExW` 倒计时重启，倒计时内可取消（`AbortSystemShutdownW` 并撤销 BootNext）。Legacy BIOS 无法由软件切换启动项，界面会提示手动选择 U 盘。
   - **已有启动盘可直接沿用**：在“① 镜像与 U 盘”里选“使用已有的 Windows 启动 U 盘（不清空）”，工具只检测该盘是否是 Windows 安装盘（`sources\boot.wim`、安装映像、`\EFI\BOOT`），列出其中的版本，然后只写入 `autounattend.xml` 与 `rboot\guard.cmd`，不清除 U 盘；原有的 `autounattend.xml` 会备份为 `.rboot-bak`。Ventoy 这类镜像引导盘暂不支持。
   - **系统外观选项**（“③ 系统设置”，默认关闭）：① 删除桌面快捷方式左下角的箭头；② 显示文件扩展名与隐藏文件。采用两层互为兜底的实现：
     - `sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd`：Setup 会把 `\$OEM$\$$` 拷到 `%WINDIR%`，该脚本以 SYSTEM 权限在首次登录前执行——写 HKLM 的 `Shell Icons\29` 指向 `%WINDIR%\blank.ico`（透明图标），并把 `HideFileExt=0` / `Hidden=1` 写入 Default 用户及已有用户的 NTUSER.DAT，因此对所有用户生效；
     - `autounattend.xml` 的 `FirstLogonCommands`：首次登录时改当前用户的 HKCU，并重启资源管理器、清图标缓存，让效果立刻可见。
     - 已有的 SetupComplete.cmd 不会被覆盖，只合并 / 替换 RBoot 自己的片段（关闭选项时会清理）。执行日志：`%windir%\Setup\Scripts\rboot-setupcomplete.log`。
3. 流程：先制作 U 盘（该阶段不会碰系统盘）→ 勾选“已备份数据”→ 再次弹窗确认 → 重启前再核对一次系统盘身份。

## 功能（启动盘）

- **双模式 ISO 来源**
  - 在线下载：走微软官方 `software-download-connector` 接口，获取 `software.download.prss.microsoft.com` 官方直链，支持版本 / 语言 / 架构选择、进度与速度、断点续传（`.part`）、下载长度校验与 SHA-256 计算（可填写期望哈希比对）。
  - 本地 ISO：浏览选择，或直接把文件拖进窗口。
- **USB 安全防护**
  - 只列出总线类型为 USB 的磁盘；永远排除系统盘、`%SystemRoot%` 所在盘、本程序所在盘；镜像文件位于目标 U 盘时拒绝写入。
  - 写入前用 磁盘号 + 容量 + 型号 + 序列号 二次校验，并弹出不可跳过的确认框。
  - 写入前锁定（`FSCTL_LOCK_VOLUME`）并卸载（`FSCTL_DISMOUNT_VOLUME`）所有卷，独占访问物理磁盘。
- **底层写入**
  - 清除旧分区表（含 GPT 备份），自写 MBR / GPT（CRC32、保护性 MBR），1 MiB 对齐。
  - 自写 FAT32 格式化器（不受 Windows 32 GB 限制，数据区 1 MiB 对齐，已通过 `chkdsk` 验证）。
  - ISO 通过 Windows 自带 `virtdisk` API 只读挂载（UDF / ISO9660 全由系统驱动解析），逐文件拷贝，4 MiB 缓冲、分段 `sync` 保证进度真实。
  - `install.wim` 超过 4 GB 时用系统自带 `wimgapi.dll` 拆分为 `install.swm`…（动态加载，无链接依赖）。
  - UEFI：镜像内 `efi\boot` 即可引导；Legacy BIOS：MBR 方案下调用镜像自带的微软 `boot\bootsect.exe /nt60 X: /force /mbr` 写入 MBR 与 NT6 引导扇区。
- **单文件**：`cargo build --release` 得到静态 CRT 的单个 `rboot.exe`；发布版启动时自动通过 UAC 请求管理员权限。


## 下载与发布

- 在 [Releases](https://github.com/Wd0g/RBoot/releases) 下载 `rboot.exe`（单文件，静态 CRT，约 10 MB），对照 `SHA256SUMS.txt` 校验。双击运行，会自动请求管理员权限。
- 推送形如 `v0.1.0` 的标签会触发 GitHub Actions（`.github/workflows/release.yml`）：构建 → 校验版本资源 → 打包 `rboot.exe` / `zip` / `SHA256SUMS.txt` → 创建 Release。`ci.yml` 在每次推送 / PR 上运行单元测试与 release 构建。
- **实机重装前请阅读 [docs/REINSTALL_GUIDE.md](docs/REINSTALL_GUIDE.md)。**
- 可执行文件未做代码签名，首次运行时 SmartScreen 可能提示，属正常现象。

## 安全设计摘要

- **fail-closed 的受保护磁盘判定**：系统盘（以 `GetSystemWindowsDirectoryW` 取得）、本程序所在盘、引导分区所在的其它磁盘一律受保护；任何一项无法解析（盘符→物理盘映射失败等）就把**所有**磁盘视为受保护并拒绝写入，界面显示红色提示。
- **写前二次核对且在最终写句柄上再核对**：型号 / 序列号 / 容量 / 总线 + 保护状态，在卸载卷之前（只读句柄）和写入之前（最终读写句柄）各核对一次；跨多块磁盘的动态卷 / 存储空间直接拒绝；非 USB 磁盘要求干净锁定卷，绝不强制卸载。
- **镜像所在盘 / 临时目录检测**：路径经 canonicalize、卷 GUID、UNC 处理，无法确认时拒绝。
- **任务期间禁止关闭窗口**，且不扫描磁盘 / 不改选中项；worker 异常会给出结果而不是卡死；崩溃写日志并弹窗。
- 磁盘工具对非 USB 磁盘还需要额外勾选确认。
## 界面设计

参考「大白菜」类启动盘工具的单窗口工作流（设备选择 → 镜像 → 一键制作），并采用 VS Code **Dark+** 配色，统一通过 gpuikit 主题注入（`src/theme.rs`）：

| 层级 | 颜色 | 用途 |
|---|---|---|
| 标题栏 | `#3c3c3c` | 自绘标题栏，保留原生拖动/最小化/最大化/关闭命中区 |
| 侧边栏 | `#252526` | USB 设备列表、安全防护说明 |
| 编辑区 | `#1e1e1e` | 两步式工作区：选择镜像（本地 / 在线）→ 写入选项 |
| 强调色 | `#007acc` / `#0e639c` | 仅用于「已选中 / 可操作 / 进行中」 |
| 状态栏 | `#007acc`（未提权时 `#cc6633`） | 权限、运行状态、设备数、分区方案、版本 |

原则：靠明度分层而非阴影/渐变；一种强调色；红色只用于破坏性操作与错误；底部操作条始终展示“即将写入 X → Y”，并在缺少条件时明确提示缺什么。

## 构建

```powershell
cargo build --release      # target\release\rboot.exe
cargo test                 # 单元测试（FAT32 / GPT CRC / 下载解析）
```

要求：Windows + MSVC 工具链 + Windows SDK。依赖固定为 `gpui-unofficial =1.14.2`（与 gpuikit 0.9.0 匹配）。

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

- **一键重装的 WinPE 部分未能在真实安装环境中端到端验证**（开发机无法用虚拟机重启演练）：XML 已通过结构校验，守卫脚本与启动项设备路径已用真实磁盘 / 虚拟盘做过只读验证；但固件是否接受短格式启动项、Setup 是否按预期执行 RunSynchronous，取决于具体主板与镜像版本。若重启后仍进入原系统，请手动从 U 盘启动（安装仍会自动进行）。
- 守卫在编号不一致时会**安全中止**而不是自动改号，此时请改用手动选盘安装；这是有意的取舍：宁可不装，也不误删其它硬盘。
- 重装后 NVRAM 中会残留一个未加入启动顺序的 `Boot0B07` 项，无副作用，可用 bcdedit 或固件设置清除。
- 密码以明文保存在应答文件中（Windows 应答文件机制所限）。

- Legacy BIOS 引导码依赖镜像内的 `boot\bootsect.exe`（微软官方 Windows 安装镜像均自带）；缺失时仅给出警告，UEFI 引导不受影响。GPT 方案仅支持 UEFI。
- 微软下载接口有反滥用限制（频繁请求 / 代理 / VPN 可能被拒绝，错误会明确提示）；`ProductEditionId` 随版本更新变化，维护点在 `src/download.rs` 的 `PRODUCTS`。
- 微软不公布 ISO 的 SHA-256 接口，在线下载的完整性依据为 Content-Length 校验 + 计算并显示哈希；如需比对请填写官网公布的哈希。
- `install.wim` 拆分阶段（`WIMSplitFile`）不可取消。
