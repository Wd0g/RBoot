# 一键重装 · 实机操作指南与安全清单

> 一键重装会**清空整块系统硬盘**（包括 C 盘以外同一块硬盘上的所有分区），并重建为“系统分区 + 数据分区 + 恢复分区（Recovery 1GB）”的布局。请按本清单操作。

## 上机前

- [ ] 备份系统盘上**所有**重要数据（含 D: 等同一块物理硬盘上的分区）。其它物理硬盘不受影响。
- [ ] 记下当前系统的激活情况：数字许可证只对**原版本**生效。工具会在“系统设置”步骤显示当前版本并在版本不同时提示；默认选中同版本；若当前是 Home 子版本（Core / CoreCountrySpecific / CoreSingleLanguage），会优先选择同一 EditionID 的映像，镜像不含该子版本时可能需要重新激活。
- [ ] 电脑接上电源（笔记本）。推荐 **UEFI** 启动；Legacy BIOS 也可用，但无法自动切换启动项：必须通过 RBoot 的“重启并清空系统盘”完成倒计时关机，Ready 页会醒目提示“引导方式：手动选择 U 盘”，再在开机时手动选择该 U 盘（详见“令牌与手动引导”）。
- [ ] 准备一个 U 盘（会被清空；建议 ≥ 16 GB，Windows 11 新版 ISO 可能接近 9 GB）和一份 Windows ISO（本地选择，或先在顶部导航“下载 ISO”页下载到当前用户 Downloads）。`install.esd` 或其它 >4 GB 文件不支持自动拆分，请改用含 `install.wim` 的 ISO。
- [ ] 若 BitLocker / 设备加密已开启：确认已保存恢复密钥（重装会清除加密盘）。

## 流程

1. 打开 RBoot（以管理员身份），进入“一键重装”。同一时间只允许一个 RBoot 实例。
2. “安装盘”步骤：选“新做一个（会清空 U 盘）”或“使用已有启动盘（不清空）”；在“目标 U 盘”中点选 U 盘，再选 ISO。本地 ISO 默认列出当前用户 Downloads 中的 `.iso`（按修改时间倒序），点击列表项即可选用；也可点“从其他目录选择 ISO…”从其它目录选择或直接拖入。需要在线下载时，先到顶部导航“下载 ISO”页（支持进度、暂停/继续、取消；完成后自动设为本地镜像）。使用已有启动盘时只写入 prepared 的 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd`（按选项写 `sources\$OEM$` 外观文件）并清除旧令牌，不清空 U 盘；原有 `autounattend.xml` 会备份为 `autounattend.xml.rboot-bak`（已存在则 `.rboot-bak.1` / `.2`…，不覆盖旧备份；RBoot 旧应答直接替换）。UEFI 下若该盘不是 FAT 或缺少 `\EFI\BOOT` 启动文件，Ready 页会以“引导方式：手动选择 U 盘”警告并转为手动引导（多数固件无法从 NTFS 启动安装介质）。启动盘页 UEFI 默认 GPT、Legacy BIOS 默认 MBR（可手动切换）；一键重装 U 盘按当前固件自动选。
3. “磁盘与分区”步骤：确认**将被清空的硬盘**（型号、容量、磁盘号、现有分区）；页面顶部同时显示“重启后将清空：磁盘 N · 型号 · 容量 · C: D:（含所有分区）”。新布局包含 **Recovery 恢复分区 1 GB（NTFS、卷标 `Recovery`、无盘符、放在最后）**：
   - UEFI：EFI 300MB + MSR 16MB + 系统分区 + 额外数据分区 + Recovery 1024MB；
   - Legacy BIOS：系统保留 500MB + 系统分区 + 额外数据分区 + Recovery 1024MB；
   - 全部使用显式 `<Size>`（不再用 `<Extend>`）；系统分区“占满整盘”解析为 `总容量 - 引导/保留开销 - 1024MB Recovery - 64MB 尾余量`，最后一个“占满剩余”数据分区也解析为明确大小；滑块与可用空间已扣除 Recovery 与尾余量。
   - 因 Recovery 占一个主分区，**Legacy/MBR 最多新增 1 个数据分区**（系统保留 + 系统 + 数据 + Recovery = 4 个主分区）；**UEFI/GPT 最多新增 10 个**。分区预览包含“恢复分区 1 GB”。安装阶段不写 `<Letter>`，进入新系统后由 specialize 与首次登录的 `Set-Partition` 按分区号补设盘符（失败不影响安装）。
4. “系统设置”步骤：版本、语言、本地账户、可选外观选项。**安装界面语言由镜像决定**；“系统语言 / 输入法”只影响区域与输入法，不改变显示语言。密码留空时**不生成自动登录**（安装后在登录界面手动登录，登录后执行 `FirstLogonCommands`）；非空密码会生成一次性自动登录（`LogonCount=1`，首次登录后清零）。密码 >127 字符或含控制字符会在制作前报错。`BypassNRO` 仅对旧版 Windows 有效，另写 `HideOnlineAccountScreens` / `HideWirelessSetupInOOBE` 并使用本地账户。
5. 点击“制作重装 U 盘”（或“写入应答文件”），在确认框中核对 U 盘身份、写入内容与“现在不会改动系统盘”。此阶段只写 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd` 并删除旧令牌（prepared）；**不写 `armed.flag`，也不会改动系统盘**。
6. 完成后进入 Ready 页：页面明确显示“重装 U 盘已就绪；尚未清空任何东西”，以及引导方式（自动/手动）、被清空的系统盘、新布局和警告。勾选“我已备份系统盘上的数据，确认重启后清空「磁盘 N」”，点击红色主按钮“重启并清空系统盘”，在确认框中再次核对被清除的分区与新布局（含恢复分区）。倒计时 20 秒内可在决策栏点击“取消重启”。`autounattend.xml` 的 `FirstLogonCommands` **始终生成**：含可选外观命令、非空密码时清零 `AutoLogonCount`，并异步启动 `$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd`；该脚本等待约 20 秒后清理 Panther 中的 `unattend*.xml` 缓存与带盘符 U 盘上的 `autounattend.xml` / `.rboot-bak*`（`Panther\*.log` 不删除）。specialize 也会删除盘根 `autounattend.xml` 及 `.rboot-bak*`（仅当同盘存在 `rboot\guard.cmd`）。
   - 此时 `do_reboot` 会重新核对系统盘号 + Disk ID、U 盘物理身份 / 当前盘符，并重新定位 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd`（缺任一即拒绝重启）；随后才写 `armed.flag` 并启动 20 秒倒计时。
   - 自动引导模式下，满足 UEFI + U 盘为 FAT + 含 `\EFI\BOOT\boot*.efi` 时，还会在写 `armed.flag` 之前写入一次性 `BootNext` / `Boot####`；否则不写 `BootNext`，只提示手动选 U 盘。
   - 只有 Windows 真正提交关机 / 重启（`WM_ENDSESSION` 且不是注销）时才写 `rboot\commit.flag`；仅注销不会写。
7. 电脑重启后：
   - **自动引导**：直接从 U 盘引导（若固件忽略 `BootNext` 而进入原系统，见“遇到问题”第 1 行）；
   - **手动引导**（Legacy BIOS，或 UEFI 下 U 盘非 FAT / 缺 EFI 启动文件）：重启后**立即**在固件启动菜单选择该 U 盘；
   - 守卫通过后，**在倒计时之前**消耗令牌（`armed.flag` → `fired.flag`、确认 `armed` 已消失、删除 `commit.flag`），然后显示 **10 秒**清盘倒计时（期间长按电源键关机可中止；中止后该 U 盘已失效，不会自动再清盘，需要重新在 RBoot 中准备并确认），随后自动清盘、分区、安装、进入桌面。

## 守卫（WinPE 内的最后一道保险）

清盘前，U 盘上的 `rboot\guard.cmd` 会逐项检查；除“固件模式读不到时只警告继续”外，任何一项不通过都**不清任何数据**，显示 `RBoot SAFETY STOP` 与原因，约 **60 秒**后执行 `wpeutil shutdown` 关机并在原地循环等待（不返回 Setup）：

| 检查 | 目的 |
|---|---|
| `armed.flag` **与** `commit.flag` 同时存在 | `armed` 只在最终确认重启时写入；`commit` 只在 Windows 真正提交关机 / 重启（非注销）时写入；缺任一即安全停止，防止取消 / 外部中止 / 反复引导导致误清盘 |
| WinPE 固件模式与分区布局一致（仅能读到明确不匹配时中止；读不到只警告并继续） | UEFI→GPT / BIOS→MBR，不一致装不上；固件模式未知时只防“装不上”，不防数据丢失 |
| 指定磁盘号的 **Disk ID** 与制作时一致 | WinPE 里磁盘编号可能与旧系统不同，防止清错盘 |
| 该磁盘不是 USB 设备 | 绝不清空安装 U 盘自己 |

全部通过后、在倒计时之前消耗令牌：`armed.flag` 改名为 `fired.flag` → 确认 `armed.flag` 不存在 → 删除 `commit.flag`；随后 10 秒倒计时并交给 Setup。`armed.flag` 在制作 / 写入应答文件时**不会**生成，只在最终确认重启时写；`commit.flag` 只在真正关机 / 重启时写（仅注销不写，也不消耗令牌）。

windowsPE 阶段还有第二条兜底命令 `token_check_command`：若发现带 `autounattend.xml` 但没有 `fired.flag` 的盘，就调用 `rboot\halt.cmd` 无限等待。因此守卫脚本缺失 / 为空 / 损坏 / 未消耗令牌时，Setup 仍无法继续清盘（fail-closed）。

**再次重装**：成功走完后令牌已被消耗（`fired.flag`，`commit.flag` 已删），同一张 U 盘直接引导只会 `SAFETY STOP`；需要在 RBoot 里重新准备（写入应答文件 / 制作）并再次确认重启，才会重新写入 `armed` / `commit`。若上次是“错过启动”而回到原系统，U 盘可能仍保留 `armed` + `commit`，请先按下一节清除，否则下次手动引导仍可能直接清盘。

## 令牌与手动引导（重要）

- 手动引导模式（Legacy BIOS，或 UEFI 下 U 盘非 FAT / 缺 EFI 文件）**必须先点“重启并清空系统盘”并确认**，让 RBoot 写入 `armed` 并创建关机监听器；关机后**立即**在固件启动菜单选择该 U 盘。
- 自动 UEFI 模式下若固件忽略 `BootNext` 而进入原系统，或手动模式下错过了启动菜单，U 盘上可能仍保留 `armed.flag` + `commit.flag`。**下次手动引导该 U 盘仍可能触发清盘**（守卫只校验令牌与磁盘身份）。再次使用该 U 盘前，请打开 RBoot 重新写入应答文件（会清除旧令牌），或手动删除 U 盘 `rboot\armed.flag` 与 `rboot\commit.flag`。
- 外部中止（`shutdown /a`、结束进程、冷重启 / 手动重启）没有 `commit.flag`，守卫会走 `:stale` 安全停止、**不会清盘**；但 `BootNext` / 启动项可能残留。重新打开 RBoot 会尝试清理 `BootNext` 仍指向 RBoot 的遗留项；若固件已消费 `BootNext`，残留的 `Boot####` 需手动清理。

## 遇到问题

| 现象 | 处理 |
|---|---|
| 重启后直接进入原系统（固件忽略 `BootNext` / 手动模式错过启动菜单） | 若仍要这次安装：重启并按启动菜单键（F12 / F9 / Esc / F8…）手动选择该 U 盘（U 盘可能仍保留 `armed` + `commit`，守卫通过后会清盘安装）。若想放弃或重新来：先按“令牌与手动引导”处理残留——打开 RBoot 重新写入应答文件（清除旧令牌）或手动删除 U 盘 `rboot\armed.flag`、`rboot\commit.flag`，再重新准备并确认。注意：错过一次启动后，若未清除令牌就手动引导该 U 盘，仍可能直接触发清盘 |
| 重装界面出现约 60 秒后自动关机、没有开始重装 | 守卫拒绝了并停止（没有改动任何数据）。回到原系统，打开 U 盘上的 `rboot\guard.log`：里面记录了 WinPE 看到的固件模式、各磁盘的编号与 Disk ID、`armed` / `commit` 检查与停止原因。把它发给开发者即可定位 |
| WinPE 提示 `RBoot SAFETY STOP` 并关机 | 守卫拒绝了：`armed` / `commit` 缺失（未授权、关机未提交或已用）/ 固件模式不符 / 磁盘编号或 ID 不符 / 目标磁盘是 USB 设备。**没有改动任何数据**。回到原系统，重新在 RBoot 里准备并确认后再试；磁盘编号不符时请改用手动选盘安装 |
| 提示未授权 / 已被使用 / 关机未提交（not armed / already used / shutdown was not committed） | 本次启动没有经过 RBoot 的最终确认（例如直接冷重启 / 手动重启），或 U 盘已被使用 / 取消 / 外部中止过。回到 RBoot 重新准备并确认后再重启；若之前错过过一次启动，先重新写入应答文件或手动删除 U 盘 `armed` / `commit` |
| 倒计时期间想取消 | 点决策栏的“取消重启”：会停止关机监听、`AbortSystemShutdownW`、删除 `BootNext` / `Boot####` 与 U 盘 `armed` / `commit`；失败错误显示在 Ready 页与决策栏。**不要用 `shutdown /a` 或结束进程等外部方式中止**：它们没有 `commit.flag`，守卫会安全停止但 `BootNext` / 启动项可能残留，请重新打开 RBoot 清理。倒计时结束 5 秒后仍无关机提交时，RBoot 会自动撤销启动项与 U 盘令牌并提示“关机未发生或已被取消” |
| 安装结束后进入的是 OOBE 而非桌面 | 查看 `C:\Windows\Panther\` 下日志。成功安装并首次登录后 RBoot 会异步启动清理脚本，延迟约 20 秒后删除 Panther 中的 `unattend*.xml` 与 U 盘应答文件 / 备份；但若安装失败、提前拔 U 盘、U 盘无盘符或未进入桌面，`autounattend.xml`、`.rboot-bak*` 与 Panther 缓存可能仍保留明文密码，请按“已知限制”检查并手动清理（`Panther\*.log` 日志不会删除） |
| 软件界面闪退 / 失败 | 日志在 `%LOCALAPPDATA%\RBoot\logs\`（顶部导航“日志”可直接打开） |
| 第二个 RBoot 窗口 | 同一时间只允许一个实例；提示“RBoot 已在运行，请先关闭已有窗口。”后退出 |

## 已知限制

- **Win10 Legacy BIOS（MBR）路径已在 Hyper-V Gen1 VM 中完成端到端安装验证**（守卫、Setup、Recovery 0x27、FirstLogon 延迟清理；见 [TEST_REPORT.md](TEST_REPORT.md) 5.3）。**UEFI/GPT 路径（含固件一次性启动项 `BootNext` 接管）、Win11 24H2+ 与真实物理 U 盘/物理机重启仍未实机验证**：固件是否采用一次性启动项、Setup 是否按预期执行应答文件、守卫在 Win11 WinPE 中是否先于 `DiskConfiguration` 执行、`RunSynchronous` 是否被等待、`armed` / `commit` 在真实关机 / 取消路径下的表现、`FormatEx` 超时等均未实机验证。首次使用前建议在 Hyper-V 第二代虚拟机里演练一遍 UEFI/GPT 路径（给虚拟机两块虚拟盘）。
- **Windows 11 24H2 / 25H2 / 26H2 的一键重装尚未实机验证**：新增的 **Recovery/WinRE 分区**是否符合各版本 Modern Setup 要求、守卫 / 令牌时序与 `FormatEx` 超时等均未实机；发布前请在 VM 中演练默认布局与自定义布局。
- **Recovery 分区**：固定 1 GB、NTFS、卷标 `Recovery`、无盘符、放在最后；GPT TypeID `de94bba4-06d1-4d40-a16a-bfd50179d6ac`，MBR TypeID `0x27`。因占一个主分区，Legacy/MBR 最多新增 1 个数据分区；UEFI/GPT 最多 10 个。
- 重启前会再次核对系统盘身份（磁盘号 + Disk ID）、U 盘物理身份并重新定位 `autounattend.xml`、`guard.cmd`、`halt.cmd`（缺任一即拒绝重启）；Ready 保存制作时的 U 盘快照与设置指纹，其它页面写盘 / 格式化同一 U 盘会清除 Ready；若期间换盘、重新格式化 U 盘、盘符变化或设置改动，会拒绝重启 / 显示“设置已更改”，请重新写入或重新制作。
- 自动引导依赖固件采用 `BootNext`；部分主板会忽略 / 不持久 `BootNext` 或受旧 `BootOrder` 项影响，此时请按“令牌与手动引导”处理令牌残留并手动选择 U 盘。
- 已有启动盘若为 NTFS / exFAT（如 Rufus UEFI:NTFS）或缺少 `\EFI\BOOT` 启动文件，UEFI 下 Ready 会警告并转为手动引导，不写 `BootNext`；多数固件读不了该分区，需手动选 U 盘启动。
- 应答文件使用微软公布的**通用安装密钥**选择版本，安装后不会自动激活；有数字许可证的机器联网后通常会自动激活；Home 子版本优先同 EditionID，镜像不含时可能需重新激活。
- 密码以**明文**写入应答文件（Windows 应答文件机制所限）。空密码不生成 `AutoLogon`（需手动登录）；成功安装并首次登录后会异步启动 `rboot-cleanup.cmd`，延迟约 20 秒后清理 `%windir%\Panther\unattend*.xml`、`Panther\Unattend\*.xml`、`Panther\UnattendGC\*.xml` 与带盘符 U 盘上的 `autounattend.xml` / `.rboot-bak*`（specialize 也会删除盘根 `autounattend.xml` 及 `.rboot-bak*`，仅当同盘存在 `rboot\guard.cmd`；`Panther\*.log` 日志不删除）。安装失败、提前拔 U 盘、U 盘无盘符或未进入桌面时仍可能保留明文密码，请手动检查 U 盘与 `C:\Windows\Panther` 并删除，且不要复用重要密码。
- 守卫在磁盘编号 / Disk ID 不一致时会安全中止而不是自动改号，此时请改用手动选盘安装；这是有意的取舍：宁可不装，也不误删其它硬盘。
- 只有 `install.wim` 支持 >4 GB 自动拆分；`install.esd` 或其它 >4 GB 文件会直接报错（请改用含 `install.wim` 的 ISO）。
- 仅发布 x64 构建；ARM64 主机 / 镜像未支持、未验证。
