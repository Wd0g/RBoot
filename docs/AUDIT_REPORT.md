# RBoot 全量功能审计总报告

- **审计日期**：2026-12-15
- **审计对象**：RBoot（工作区 `D:\Github\RBoot`），HEAD `8986468`，分支 `main`，最近标签 `v0.1.3`（`c6bc839`）
- **范围**：启动盘制作、一键全盘重装（unattend + WinPE 守卫 + UEFI 重启接管）、磁盘工具（FAT32/NTFS/exFAT）、在线 ISO 下载、安全防护、UI 状态机与工作流、构建/发布/文档
- **组织方式**：8 个并行领域审计智能体，各自产出 8 份详细报告（`docs/audit/01..08`），随后由 lead 汇总、去重并交叉核验高优先级结论；总数 164 条编号记录（含跨报告重复、低优先级与 Info/改进建议）
- **性质**：只读审计。未修改任何源码；未写盘、未格式化、未锁定卷、未写 NVRAM、未重启；未运行完整 cargo build（本机缺少 MSVC/SDK/fxc，仅有 GNU 工具链，见 [08 报告](D:/Github/RBoot/docs/audit/08-platform-build-docs.md)）

> **修复状态（2026-12-15 追加）**：本报告是审计时（HEAD `8986468`）的快照，正文保留当时的发现与证据。后续修复、验证结果与仍未完成/需实机验证项见 [FIX_REPORT.md](FIX_REPORT.md)；工作树版本已升至 0.1.4（未提交、未打标签/推送）。

---

## 0. 结论摘要

**总体判断**：RBoot 的底层字节级实现质量不错——分区表、FAT32 结构、FormatEx ABI、virtdisk/WIMGAPI/bootsect 参数、UEFI 设备路径与 `EFI_LOAD_OPTION`、BootNext 编码、IOCTL 结构偏移等大量细节经独立复算或本机只读实测确认正确（见第 4 节）。**真正的问题集中在生命周期、状态机、兼容性和发布/文档**，而不是底层格式写错。

最需要优先处理的是：

1. **“已上膛”U 盘与遗留 `BootNext` 的生命周期不安全**：写 U 盘时就生成 `armed.flag`；用 `shutdown /a`（指南第 45 行推荐）或其它外部方式中止关机、倒计时被中止、失败/OEM 步骤失败、守卫脚本缺失/损坏等情况下，`BootNext` 或令牌可能残留，之后普通重启/再次从该 U 盘启动可能进入清盘流程。已有实机风险的完整链路在 [06 报告](D:/Github/RBoot/docs/audit/06-reboot-hijack.md) H-1、[05 报告](D:/Github/RBoot/docs/audit/05-unattend-guard.md) A-2/A-3/A-4/A-6/A-9/A-17 中交叉确认。
2. **Windows 11 24H2/25H2/26H2 的磁盘布局缺少 Recovery/WinRE 分区**：生成的布局只有 EFI+MSR+系统（+数据），且数据分区常以 `Extend` 占满；多份 24H2/25H2 报告称 Modern Setup 需要 Recovery 分区/WinRE，否则会在 WinPE 阶段停止或拒绝 `DiskConfiguration`。现有实机证据只覆盖到 Windows 10 22H2（见 05 报告第 1 节推断），Win11 24H2+ 完全未验证；这是安装成败层面的高风险项。
3. **20 秒重启倒计时不是全局忙碌/模态状态**：倒计时期间可切换到其它页面隐藏倒计时和取消入口，甚至启动启动盘/格盘任务，到点强制重启会中断写盘（[07 报告](D:/Github/RBoot/docs/audit/07-ui-workflow.md) WF-01）。
4. **GPT 分区在 >2TiB 磁盘上被截断到 2TiB**：`src/disk.rs:252` 对 GPT 也使用了 `min(u32::MAX)` 扇区限制；4TB 512e 盘只建约 2TiB 分区，NTFS/exFAT/FAT32 都受影响，且无提示（[01 报告](D:/Github/RBoot/docs/audit/01-disk-usb.md) D-01、[02 报告](D:/Github/RBoot/docs/audit/02-fat32-format.md) H-1）。
5. **明文密码清除承诺不成立**：安全网只删除“仍插着且有盘符的 U 盘根目录 `autounattend.xml`”；`C:\Windows\Panther\unattend*.xml`、`unattend-original.xml`、已有 U 盘的 `autounattend.xml.rboot-bak`、以及安装时已拔出的 U 盘都会保留明文密码（[05 报告](D:/Github/RBoot/docs/audit/05-unattend-guard.md) A-2、[08 报告](D:/Github/RBoot/docs/audit/08-platform-build-docs.md) S-06）。
6. **已发布的 `v0.1.3` 不包含本次 259 字符修复**：标签 `v0.1.3` 指向 `c6bc839`；修复提交 `8986468` 只在 `main` 上。平台审计实测下载的 v0.1.3 exe 仍含旧 272 字符单条盘符命令，所以用 release 版做自定义分区仍会在 specialize 报同样的“应答文件无效”。同时版本号未 bump、Release 工作流只校验 `ProductName`（[08 报告](D:/Github/RBoot/docs/audit/08-platform-build-docs.md) B-02）。

**对刚才实机失败的说明**：上一轮实机 `pass [specialize]` 的错误，经 05 报告验证就是旧单条 PowerShell 盘符命令 272 字符超过 `RunSynchronousCommand\Path` 259 字符上限；`8986468` 的拆分修复本身正确（1 个新分区旧命令 272 → 新命令 225；2/3 个新分区旧 281/290），目前仓库中没有发现其它超过该字段限制的 `Path`。但**修复尚未发布**；同时本次审计发现了上述不依赖该 bug 的更高风险项，修复前不建议在 Windows 11 24H2+ 上继续用一键重装做真实安装（普通启动盘+手动安装可作为临时方案）。

---

## 1. 审计方法与验证覆盖

### 1.1 八个领域报告

| 报告 | 领域 | 记录数（报告自身编号） | 主要结论 |
|---|---|---:|---|
| [01-disk-usb.md](D:/Github/RBoot/docs/audit/01-disk-usb.md) | USB/磁盘安全、分区表、IOCTL | 17 | 1 High（GPT 截断）+ 2 Medium（SystemDrive 信任、ARM64 仿真）+ 14 Low |
| [02-fat32-format.md](D:/Github/RBoot/docs/audit/02-fat32-format.md) | FAT32、FormatEx、格盘流程 | 17 | 1 High（同 GPT 截断）+ 7 Medium + 9 Low |
| [03-boot-pipeline.md](D:/Github/RBoot/docs/audit/03-boot-pipeline.md) | ISO/WIM/拷贝/引导/已有 U 盘 | 18 | H-1（失败后仍 armed）+ M-1..M-9 + L/I |
| [04-download.md](D:/Github/RBoot/docs/audit/04-download.md) | 微软官方 ISO 在线下载 | 18 | 无 High；4 个 Medium + 可用性/安全/续传细节 |
| [05-unattend-guard.md](D:/Github/RBoot/docs/audit/05-unattend-guard.md) | unattend.xml 与 WinPE 守卫 | 22 | A-1 Win11 Recovery、A-2 明文残留、A-5 空密码、A-6 守卫 fail-open 等 |
| [06-reboot-hijack.md](D:/Github/RBoot/docs/audit/06-reboot-hijack.md) | UEFI 一次性启动项与重启接管 | 18 | H-1 外部中止残留 + M-1..M-6 + L-1..L-11 |
| [07-ui-workflow.md](D:/Github/RBoot/docs/audit/07-ui-workflow.md) | UI 状态机、并发、交互 | 27 | WF-01 倒计时非模态、SF 指纹缺口、多实例竞态等 |
| [08-platform-build-docs.md](D:/Github/RBoot/docs/audit/08-platform-build-docs.md) | 安全/平台/构建/发布/文档 | 27 | B-02 release 未修复、S-05 文档/清理、S-01/S-02 保护缺口、L-02 日志裁剪等 |

合计 164 条编号记录；其中很多是跨领域同源（已在下列合并章节去重）。

### 1.2 实际做了哪些验证

- **本机只读实测/复算**：FAT32 BPB/FSInfo/FAT 表大小与布局、GPT 4TB/18TB 容量复算、`DRIVE_LAYOUT_INFORMATION_EX`（Entry@48，步长 144，类型/GUID/分区号偏移）独立核验、ISO 文件布局只读检查（905 文件/85 目录/6.09 GB）、本机 wimgapi 导出函数检查、本机磁盘只读布局读取。
- **生成器验证**：把 `src/unattend.rs` 复制到临时目录单独编译，生成器测试 **14 passed / 0 failed / 3 ignored**；另用根 `autounattend.xsd` 对 5 份生成 XML 做了 `XmlSchema` 校验，全部 PASS。
- **守卫脚本验证**：用宿主 cmd + mock 的 `wpeutil`/`diskpart`/`reg`/`start`/`ping` 模拟了守卫的 pass、错 ID、USB、固件不符、固件未知、stale、MBR 大小写、空 guard、启动器 subst 等 9 个场景；确认空/损坏 guard 会 fail-open，以及 10/60 秒实际约 20/120 秒（两次 ping）。
- **2026-12-15 在线只读实测**：微软 connector API 的 session 握手、语言列表、下载链接、CDN Range/206/416 行为（累计 8 个 session/40+ 次 API 请求后遭遇 `SentinelReject`，见 04 报告）；未下载任何 GB 级 ISO 正文。
- **发布产物实测**：下载 GitHub Release v0.1.3 的 exe，检查大小/SHA-256/版本/图标/清单/导入表/签名；确认是静态 CRT 单文件、清单为 `asInvoker`（提权靠运行时 `runas`），且仍包含旧的 272 字符命令。
- **官方/社区资料**：Microsoft Learn、UEFI 规范、EDK2、ReactOS fmifs 头文件、Rufus/Fido、Windows 11 24H2/25H2/26H2 实机报告与 GitHub issue/论坛记录，各报告末尾有 URL 与日期。

### 1.3 审计限制

- **没有完整构建**：本机只有 `stable-x86_64-pc-windows-gnu` 工具链，没有 MSVC/SDK/fxc；`src/unattend.rs` 单独用 `rustc --test` 通过，但完整 release 构建未复验。
- **没有真机/VM 端到端**：未在真实 U 盘、真实系统盘、真实 UEFI NVRAM 上做一键重装；未写盘/NVRAM；所有“固件行为/Setup 行为”都需要实机验证。
- **现有实机证据可能只覆盖 Windows 10 22H2**：本机 Downloads 只有 `Win10_22H2_Chinese_Simplified_x64v1.iso`；旧命令长度 272 恰好对应 1 个新分区；因此 05 报告推断上次 specialize 失败是 Win10 22H2。没有发现 Windows 11 24H2/25H2/26H2 的实机证据；所有 Win11 结论为外部资料/静态推断。
- **组件级 XSD 未做**：只验证了根 XSD；ADK 的组件级 schema 不在本机。元素顺序的结论来自 Microsoft 文档/真实可用样本/上次 Win10 windowsPE 已接受本顺序，而非组件 XSD。

---

## 2. 高优先级问题（详细）

### 2.1 令牌与 BootNext 生命周期（合并 06-H-1、06-M-4、06-M-6、05-A-3/A-4/A-6/A-9/A-17、03-H-1、08-S-05、07-WF-02）

**级别：High（可能误清整块目标盘）**

**代码事实**：

- `armed.flag` 在**写重装 U 盘/写入应答文件时**就生成（`src/writer.rs:337-340`），而不是在用户最终确认重启时；就令牌而言，守卫只检查该文件存在（`src/unattend.rs:733`），不检查 BootNext 是否存在、系统盘身份是否刚被用户确认、令牌内容是否匹配。
- 应用内“取消重启”按钮：先 `AbortSystemShutdownW`，再 `disarm(slot)`（`src/app/reinstall.rs:932-944`）——**这条路径通常安全**；但它**不撤销 U 盘上的 `armed.flag`**。因此取消后如果手动从该 U 盘启动，或之后再次触发启动项，守卫仍会放行。
- 外部中止路径：`shutdown /a`（`docs/REINSTALL_GUIDE.md:45` 明确推荐）、其它管理员工具/服务/系统取消关机、倒计时到期但机器未重启、进程被杀、系统直接关机/注销时：应用没有机会/没有逻辑撤销 BootNext 和令牌（`src/main.rs:35-42` 清理只在下次启动 RBoot 且已提权时发生）。之后普通重启会进入 U 盘，守卫通过后清盘。MS 文档明确 `InitiateSystemShutdownEx` 的返回值不代表关机一定发生，关机可被应用/服务/系统取消。
- 倒计时到期后 `RebootPhase::Counting` 没有状态迁移：`left` 恒为“1 秒”，`try_close` 因 Counting 拒绝关闭窗口（`src/app.rs:285-297, 330-332`；`src/app/reinstall.rs:655-667`）。点一次应用内“取消重启”可以离开 Counting（即使 Abort 失败也会 disarm），所以不是永久死锁，但用户按指南用 `shutdown /a` 且不点应用内按钮时，风险成立。
- 失败路径：`write_unattend` 先写 `autounattend.xml`、`guard.cmd`、`armed.flag`，最后才做 `write_oem_tweaks`（`src/writer.rs:331-346`）；OEM 合并失败时任务报“失败”，但 U 盘已带完整应答文件 + 已上膛令牌（例如已有 `SetupComplete.cmd` 不是 UTF-8/ASCII）。`inject` 路径同样。
- 守卫启动器只 `call !RBG!`，不检查守卫是否消耗了令牌（`src/unattend.rs:307-311`）；宿主 mock 实验显示空/损坏的 `guard.cmd` 返回 0 且 `armed.flag` 仍在时，Setup 会继续按 `WillWipeDisk=true` 清盘（fail-open）。
- 守卫自己的 10 秒倒计时期间长按电源关机：令牌尚未用 `ren armed.flag fired.flag` 消耗（`src/unattend.rs:786-790`），下次再引导该 U 盘仍会清盘。
- `disarm`/`cleanup_stale` 忽略 NVRAM 删除失败、不读回确认（`src/reboot.rs:241-252`），却让 UI 回到“已取消”/日志写“已清除”。

**建议修复（整体方案，不能只改一处）**：

1. 将“准备（prepared）”与“上膛（armed/commit）”分离：只在真正确认重启、`arm_next_boot` 成功后写入 `armed`；或加 `commit` 哨兵，由关机提交阶段（`WM_ENDSESSION` 且 TRUE / 受信任 helper）写入；守卫要求 **armed + commit** 同时存在，并校验内容与内嵌 `RB_NO`/`RB_ID` 一致。
2. 应用内取消/失败/外部清理时同时撤销 NVRAM 与 U 盘令牌；启动清理覆盖 U 盘令牌（或记录 U 盘身份卷 GUID/序列号以便清理）；单实例互斥锁，避免第二实例启动时 `cleanup_stale` 删除第一实例的 BootNext。
3. 启动器在 `call !RBG!` 后检查 `armed.flag` 已消失/`fired.flag` 存在，否则 `wpeutil shutdown` 并无限等待；守卫放行后再消耗令牌，失败路径绝不改令牌。
4. 删除指南中“用 `shutdown /a` 安全取消”的表述；在修复前明确“取消后不要在重新打开 RBoot 并确认清理前重启/关机再开机”。
5. 对守卫在 Windows 11 24H2/25H2/Win11 WinPE 中是否仍在 `DiskConfiguration` 之前执行、RunSynchronous 是否被等待，做故意错误 Disk ID 的实机测试；这是该安全设计在 Win11 上的关键前提。

### 2.2 Windows 11 24H2/25H2/26H2 布局缺少 Recovery/WinRE 分区（05-A-1，High 风险）

**代码事实**：`disk_configuration`（`src/unattend.rs:370-404`）在 UEFI 下只创建 EFI(300MB)+MSR(16MB)+系统分区（+可选数据分区）；BIOS 下只有系统保留(500MB)+系统分区（+数据）。没有 Recovery 分区，也没有为 Recovery 留空间；系统分区或最后一个数据分区使用 `<Extend>true</Extend>` 时会把剩余空间占满。

**外部证据**：NTLite 版主 garlin 与开发者 nuhi 的多个帖子称 Modern Setup 在 WinPE 阶段会检查 Recovery/WinRE，没有 Recovery 分区会停止/拒绝 DiskConfiguration（如 NTLite 0x80300024 线程、W11 IoT LTSC 线程、2025-06/2025-08 帖子）；4sysops 的 autounattend 教程把 WinRE 放在最后；中文论坛有 24H2 手动分区安装被强制创建恢复分区的报告。另一方面，有 25H2/26H2 报告称省略 Recovery 时 Setup 会自动创建（通常约 950MB）；这取决于具体 build/是否 unattended/是否 `Extend` 占满，不能依赖。

**为什么不是“已在 Win11 证实必现”**：上次实机是 Win10 22H2（旧 Setup 不要求 Recovery），仓库没有 Win11 ISO/实机日志；因此这是**高风险兼容性问题 + 必须实机验证**，不是代码层面 100% 已证实的必现 bug。但因为它能让“已清盘后安装失败”发生，必须按 P0 处理。

**建议**：在 `DiskConfiguration` 中显式创建 Recovery 分区（NTFS，GPT TypeID `de94bba4-06d1-4d40-a16a-bfd50179d6ac`，GPT 属性建议 `0x8000000000000001`，无盘符；大小建议 750MB–1GB；BIOS 对应 MBR 类型 0x27），放到最后或保证可扩展；同步修改 `EFI_MB/MSR_MB/TAIL_MARGIN`、额外分区编号、`<Extend>`/占满计算、盘符补设的 PartitionNumber 假设、UI 预览和容量校验。并在 Win11 24H2/25H2/26H2（VM 即可）分别测试默认占满整盘、C:+1 个占满数据、C:+固定数据布局。

### 2.3 重启倒计时不是全局忙碌/模态状态（07-WF-01，High）

- 倒计时只在 `Reinstall` 页面底部渲染（`src/app/reinstall.rs:655-668`）；`set_page` 只检查 `busy()`（即后台 job）而不检查 `RebootPhase::Counting`（`src/app.rs:280-297, 378-398`），因此倒计时期间可切到启动盘/磁盘工具页，取消入口消失、状态栏仍显示“就绪”。
- `start_job` 也不检查倒计时（`src/app.rs:400-420`），20 秒内可启动启动盘制作/格式化；到点 `InitiateSystemShutdownExW` 强制关机，写盘/格式化被中断，U 盘或磁盘可能停在半成品。
- 推荐：把“关机倒计时”纳入全局状态/模态；倒计时期间禁止切页与 `start_job`（或取消/拒绝所有新任务），在所有页面固定显示倒计时与取消按钮，并在状态栏明确“即将重启”。

### 2.4 GPT 分区在 >2TiB 磁盘上被截断（01-D-01 / 02-H-1，High）

`src/disk.rs:252` 的 GPT 分支与 MBR 一样使用 `count = (part_end - start + 1).min(u32::MAX as u64)`。GPT 分区项使用 64 位 LBA，只有 FAT32 的 `BPB_TotSec32` 有 32 位扇区限制（`src/fat32.rs:57-59`），不应把它强加给 GPT 的 NTFS/exFAT/FAT32 分区。

- 512e 4TB 盘：只得到 `2,199,023,255,040` 字节（2.0TiB，约 54.98%），其余 1.8TB 未分配；
- 4Kn 18TB 盘：只到 16TiB（约 97.73%）；
- 截断后 `part_end` 也丢失末端的 1MiB 对齐；
- 无告警，磁盘工具确认框不显示新分区真实大小；与 `src/formatter.rs` 注释“占满磁盘”矛盾。
- 修复：MBR 仍按 u32 限制；GPT 用 64 位 `part_end`/`count`（磁盘容量与 UEFI 规范支持范围内），修正尾对齐；补充 2TiB+ 测试；UI 提示实际分区大小。

### 2.5 明文密码“自动清除”不成立（05-A-2 / 08-S-06，High 安全/文档）

- 密码以 `PlainText=true` 写入 `LocalAccount/Password` 与 `AutoLogon/Password`（`src/unattend.rs:502-515`）。
- specialize 安全网只执行 `if exist %d:\autounattend.xml && if exist %d:\rboot\guard.cmd del ...`（`src/unattend.rs:483-487`）：只有 U 盘仍插着且有盘符时才删除 U 盘根目录的 `autounattend.xml`；安装后/重启前拔掉 U 盘则明文仍在。
- `C:\Windows\Panther\unattend.xml`、24H2 上可能存在的 `unattend-original.xml` 以及 Panther 目录下的其它缓存**从未清理**；已有启动盘注入时的 `autounattend.xml.rboot-bak`（`src/writer.rs:577-584`）也不清理。安全网只删 `autounattend.xml`，不删备份。
- UI（`src/app/reinstall.rs:424-429`）、指南（`docs/REINSTALL_GUIDE.md:43`）和 README（`README.md:26,107`）声称“进入新系统后自动删除（含明文密码）”，与实现不符。
- 建议：在 oobeSystem 完成后的 FirstLogon 阶段（不要在 specialize 删除，因为 oobeSystem 仍需要应答文件）清理 `C:\Windows\Panther\unattend*.xml`、`C:\Windows\Panther\Unattend\*.xml` 等相关副本；清理/提示 `.rboot-bak`；要求重启前不拔 U 盘或在 UI 明示拔盘会保留文件；不要复用重要密码；修正所有文档/UI 承诺。

**根审补充（AutoLogon 文档已知问题）**：Microsoft 的 `LogonCount` 文档说明 Windows 会在 `LogonCount > 0` 时自动加 1（例如设置 1 会允许 2 次自动登录），并建议用 FirstLogonCommands 执行 `reg add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon" /v AutoLogonCount /t REG_DWORD /d 0 /f` 来限制为一次。[AutoLogon LogonCount 文档](https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-autologon-logoncount)。RBoot 固定设置 `LogonCount=1` 且不重置，可能多一次自动登录；建议实机确认并加入上述清理命令或调整 `LogonCount`。（此项为 lead 汇总阶段的补充，未包含在 05 报告编号中。）

### 2.6 已发布 `v0.1.3` 未包含 259 字符修复（08-B-02，High 运作风险）

- `git tag` 显示 `v0.1.3` 指向 `c6bc839`；HEAD `8986468` 在其之后；`Cargo.toml` 与 `assets/rboot.rc` 仍是 0.1.3/0.1.3.0。
- 平台审计下载 v0.1.3 exe 实测仍含旧的 272 字符单条盘符命令；用户从 Releases 下载、选择“自定义分区”仍会在 specialize 失败。Release 工作流只校验 `ProductName`，不校验版本号与 tag，也不在发布前运行测试。
- 建议：bump 版本（例如 0.1.4）并同步 `Cargo.toml`/`assets/rboot.rc`/README；完整构建产物后再打 tag 触发 Release；增加“禁止旧 Path 命令/产物特征检查”和至少一次 artifact 冒烟验证；发布内容带上 `REINSTALL_GUIDE.md` 与许可证/第三方声明（08-B-03）。

---

## 3. 按模块的中等问题（合并去重）

> 以下“编号”对应各领域报告中的原始编号；完整证据、URL、复现细节和低优先级项见对应报告。

### 3.1 磁盘/USB/分区表/安全边界

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 01-D-02 / 08-S-02 | 中 | `diskinfo::system_disk` 只取 `%SystemDrive%` 环境变量，未用 `GetSystemWindowsDirectoryW` 交叉校验；保护集合却用真实 Windows 目录 | 环境变量异常/被改时可能把“重装目标盘”指向另一块内部盘，守卫按同一错误 DiskID 也会放行。使用系统 API 解析 + 与保护集合交叉校验，失败则拒绝。 |
| 01-D-04 / 08-S-01 | 中 | 引导分区保护并非完整 fail-closed：系统盘布局读取失败时 `unwrap_or(true)` 直接假定已有引导分区；候选盘读取失败被跳过 | 独立 ESP 在无法读取的磁盘上时可能漏保护，README“一律受保护”过述。任何无法解析应按受保护处理。 |
| 01-D-03 / 06-M-5 / 08-S-13 | 中 | 仅发布 x64；ARM64 上以 x64 仿真运行时 `GetNativeSystemInfo` 返回 AMD64，`native_arch()`/`native_boot_file()` 误判 | ARM64 镜像被误拒、x64 镜像被误放行且 ARM64 固件无法加载 `bootx64.efi`。用 `IsWow64Process2` 的 `NativeMachine`；或明确不支持 ARM64 主机。 |
| 06-M-2 / 07-WF-04 | 中 | 重启前只复核系统盘，不复核 U 盘身份/总线/FAT；Ready 只存盘符，按当前盘符重新解析目标；Ready 不因其它页面重写/格式化 U 盘失效 | 换盘、盘符漂移、其它页面格式化 Ready U 盘可能导致启动项指向错误分区或“就绪”误导。保存 U 盘序列号/磁盘号/分区 GUID + LBA/FAT 并在 do_reboot 前复核。 |
| 06-M-3 | 中 | 固件可能忽略/不持久/不采用 `BootNext`（HP Insyde、Lenovo X1C5、ASUS、MSI GE62、Acer 等报告）；读回只证明变量写入，不证明固件采用 | 自动重装不执行、留下 BootNext/Boot####；需在 UI/确认框提示手动选 U 盘兜底，并尽量检测 BootOrder 幽灵项/固件限制。 |
| 06-M-6 | 中 | `disarm`/`cleanup_stale` 忽略删除失败、不读回确认，却显示“已取消/已清除” | 删除失败时下次重启仍进入重装；读回确认并报告失败，保留/重试清理。 |
| 08-S-03 | 中 | `explorer.exe` 以无路径方式启动（`logging::open_dir`） | Rust/Windows 搜索顺序可能先命中应用目录中的同名 exe；管理员进程存在本地劫持面。使用系统绝对路径 `%WINDIR%\explorer.exe`。 |
| 08-S-11 | 中 | 镜像内的 `bootsect.exe` 以管理员权限执行且未验签；镜像 SHA 校验后仍按路径重新打开；下载白名单/重定向校验偏宽 | 恶意/被污染的 ISO 可执行任意代码（用户已信任该 ISO 时仍有供应链风险）；使用内部实现/验签、哈希后使用同一句柄/重定向逐跳校验。 |
| 02-M-5 | 中 | 格式化目标身份 TOCTOU：分区模式只绑定盘符；整盘 NTFS/exFAT 在释放锁后 mount + FormatEx，不再复核设备身份 | 检查后设备/盘符变化可能格式化错误目标。在最终写句柄上重新核对设备身份/offset/长度；避免“释放锁后再操作”。 |
| 08-S-06 | 高/中 | `.rboot-bak` 保留旧明文密码；Panther 缓存未清 | 见 2.5。 |

### 3.2 FAT32 与格式化

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 02-M-1 | 中 | RAW 分区不在 `letter_map` 中（`GetVolumeInformationW` 失败），UI 不显示；容量回退 `GetDiskFreeSpaceExW` 也失败 | “仅格式化分区”无法处理 RAW 分区；改用分区表/卷 GUID 获取容量并允许 RAW。 |
| 02-M-2 | 中 | 分区模式 FAT32 硬编码 32GB 限制；Windows 11 Insider 2026-04 官方博客已把命令行 FAT32 放宽到 2TB（GUI 仍 32GB，`FormatEx` 是否跟随待验证） | 功能过时/文档“FAT32 不受 32GB 限制”仅整盘自带格式化器成立；验证 `FormatEx` 行为后放宽/提示。 |
| 02-M-3 | 中 | `FormatEx` 会改写 MBR，可能去除 FAT32 分区的 LBA 属性（Rufus 有对应修正注释）；RBoot 分区模式/整盘 NTFS/exFAT 后不重读/校正分区类型 | FAT32 可能变为 0x0B 等类型；格式化后重读并修正/校验 MBR/GPT 类型。 |
| 02-M-4 | 中 | 4Kn 分区 >2TiB 使用 64KB 簇（`cluster_bytes_for >2048GB → 65536`）；Microsoft 指出 64KB 簇有兼容问题，建议最大 32KB | 3–8TB 4Kn 本可用 32KB；调整簇大小策略并补 4Kn 实机测试。 |
| 02-M-6 | 中（中置信） | FormatEx 回调恒返回 TRUE；VOLUME_IN_USE/权限不足/命令 7/9/12/16–19 未处理或未中止 | 可能忽略错误；参考 Rufus/ReactOS 对错误命令返回 FALSE 并映射明确提示（FMIFS 语义未公开，需实测）。 |
| 02-M-7 / 07-WF-10 | 中 | 分区模式 FormatEx 期间取消被忽略并报“完成”；整盘 FAT32 取消后已格式化却报“已取消”；整盘 NTFS/exFAT 取消无效；`format_with_progress` 无超时 | 取消语义与用户预期不符；明确不可取消阶段/禁用按钮或让取消真正生效；加超时/进度校验。 |
| 02-L-2 | 低 | 整盘 FAT32 忽略“快速格式化”复选框（始终清元数据/快速） | UI 与行为不符；要么支持完整格式化，要么说明该路径恒为快速。 |
| 02-L-4 / 01-D-17 | 低 | 磁盘工具 GPT 整盘没有 MSR 分区（Microsoft GPT FAQ 称每个 GPT 磁盘应有 MSR；启动盘/安装介质无 MSR 合理） | 数据盘上可能影响后续转换/动态卷；评估为数据盘增加 MSR 或确认 Windows 可接受。 |
| 02-L-1/L-3/L-5/L-6/L-7/L-8 | 低 | OEM 输出按 UTF-8 解码（中文乱码）；空卷标写 `NO NAME`；最小簇数 65525 vs 文档 65527；无格式化后校验；挂载失败吞错；STATE 进度竞态 | 健壮性/体验问题，按报告逐条修。 |

### 3.3 启动盘、ISO/WIM 与在线下载

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 03-M-1 | 中 | `validate_windows_iso` 未检查 `sources\boot.wim`、实际 EFI 启动文件、`bootmgr`+`boot\bcd`、SWM 后续卷 | 不完整/损坏镜像可能“制作完成”却不可启动；补齐校验。 |
| 03-M-2 | 中 | `install.wim` 拆分期间取消被吞：拆分后无 `check_cancel`，继续写应答/引导并返回成功 | 用户已点取消但任务“完成”；拆分后与尾段都检查取消。 |
| 03-M-3 / 07-WF-18 | 中 | 二次注入删除最初的 `autounattend.xml.rboot-bak`，用 RBoot 自己的应答覆盖原始备份 | 用户原始应答文件丢失；改名/保留原始备份，不覆盖。 |
| 03-M-4 | 中 | WIMGAPI `WIMCreateFile` 未传未文档化 flags `0x20000000`（solid/ESD 需要）；`install.esd`/solid WIM 打不开 | 版本列表/预检失效并回退通用密钥；solid install.wim 拆分失败；用合适 flags 并实测 ESD/solid。 |
| 03-M-5 | 中 | 官方 MCT ISO 的 `install.esd` 约 4.4–5.1GB（>4GiB）被直接拒绝；Win11 26H2 官方 ISO 9.11GB，UI 仍提示“至少 8GB” | 不支持 MCT ESD 且容量建议过时；支持 ESD 拆分/转换或明确提示，UI 按镜像实际大小提示。 |
| 03-M-7 | 中 | Reinstall 丢弃 `Finished.warnings`（`src/app.rs:313-322`）；Legacy BIOS `bootsect` 失败、无 UEFI 文件等不显示 | 用户看不到关键警告，Ready 仍“就绪”；传递并显示 warnings。 |
| 04-D-01 | 中 | `check_api_errors` 把所有 `Type==9` 当作 715-123130 网络滥用（实测 `UnsupportedProduct` 也是 Type 9） | 用户被误导换网络；按 `Value`/错误类型区分并避免无意义重试。 |
| 04-D-02 / 08-S-11 | 中 | 域名白名单按字符串切分可被 URL 语法绕过（`https://...microsoft.com:443@evil.com/x.iso` 实际 host=evil.com）；ureq 跟随重定向不复验；`.azureedge.net` 过宽 | 修复为可靠的 URL host 解析（如 `url` crate），逐跳校验重定向，收窄域名。 |
| 04-D-03 | 中 | 非预期 206（起点不符/缺 Content-Range）会落入“从零下载”分支；缺 Content-Length 时长度校验与空间检查都跳过 | 可能把部分/错位文件 rename 成正式 ISO；校验 Range/Content-Range/长度，遇异常 206 拒绝或重下。 |
| 04-D-04 | 中 | 当前 CDN 的 416 响应无 Content-Range（2026-12-15 实测）；完整 `.part` 的“只差改名”恢复分支恒失效，反被删除重下 | 已完整下载的续传数据丢失；416 时用本地文件长度/哈希验证或 HEAD 请求判断，不要盲删。 |
| 04-D-07 / 04-D-09 | 中 | 2026 微软反滥用呈 `SentinelReject`（8 session/40+ 请求实测；Fido/社区印证）；fetch_languages 3 次重试可能加重风控；fetch_links 无重试、session 复用 | 在线下载只能 best-effort；SentinelReject 不自动重试、提示改用本地 ISO；合理刷新 session/退避。 |
| 04-D-13 | 低 | `ALL_PROXY=socks5://` 被接受但未启用 socks feature，导致所有请求失败 | 明确支持 HTTP 代理或忽略不支持的协议。 |
| 04-D-18 | 低 | 架构不匹配时静默回退到 `links.first()` | 可能写错架构；不匹配应报错。 |
| 04-D-05/L-1..L-17 | 低 | flush 错误忽略；官方 SHA 未自动抓取；续传进度回跳；失败横幅截断；取消显示“制作失败”；日志可能含签名 URL；并发残留等 | 见 04 报告；按级别修。 |

### 3.4 unattend 与 WinPE 守卫（除 2.1/2.2 外）

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 05-A-5 | 中 | UI 允许密码留空，但空密码时 `AutoLogon` 不含 `<Password>`；Windows 自动登录机制不支持空密码 | 机器会停在登录屏，FirstLogonCommands/外观/盘符补设不会自动及时执行；要求非空密码或禁用 AutoLogon 并说明。另见 2.5 的 LogonCount 已知问题。 |
| 05-A-6 | 中（安全条件） | 启动器只检查 guard 文件存在并 `call`，不检查是否真正消耗了令牌；空/损坏/被篡改的 guard 会返回 0，Setup 继续清盘（mock 已复现） | fail-open；启动器在返回后检查 `armed.flag` 消失/`fired.flag` 存在，否则 shutdown+无限等待。 |
| 05-A-7 | 中 | Home 固定按 `Core → CoreCountrySpecific → CoreSingleLanguage` 选映像；在同时含 Home 与 Home SL/Home China 的 ISO 上会选 Core | 中文 OEM Home SL/Home China 的数字许可证可能无法自动激活；优先当前系统 EditionID/固件 Key，UI 按 EDITIONID 提示。 |
| 05-A-10 | 中（兼容） | `BypassNRO` 在 24H2/25H2/26H2 的部分 build 已被移除/失效；RBoot 的可靠路径是 LocalAccount+HideOnlineAccountScreens+HideWirelessSetupInOOBE | UI/README 把 BypassNRO 当主机制会误导；降级为兼容尝试，实机验证 Win11 26H2。 |
| 05-A-12 | 中 | 盘符补设按 `Get-Partition -DriveLetter C` + 固定分区号；目标字母被 U 盘/其它卷占用、交换盘符、Recovery 自动插入导致分区号偏移、PowerShell 不可用时静默失败 | 新分区无盘符且无日志；先检查/交换盘符，失败写日志，适配 Recovery 分区编号。 |
| 05-A-8 | 低-中 | 守卫“10/60 秒”实际约 20/120 秒：`start /wait ... ping -n 11/61` 后又 `call :sleep 10/60`（mock 实测两次 ping） | 文案/指南/真实时长不一致；只保留一条等待路径。 |
| 05-A-13 | 低-中 | `UILanguage` 跟随镜像，而 InputLocale/SystemLocale/UserLocale 跟随 UI 选择；跨语言镜像可能没有对应 IME/资源 | UI“系统语言/输入法”易误解；在制作前提示实际 UILanguage，限制/校验跨语言选择。 |
| 05-A-15 | 低 | 密码无长度/控制字符校验；`xml_escape` 静默丢弃控制字符（≤127 字符是登录界面限制） | 可能输入与实际设置不一致；validate 拒绝控制字符/超长并提示。 |
| 05-A-16/A-17/A-18 | 低 | 守卫依赖 `start`/`ping` 可见性；守卫倒计时内关机后令牌仍在；启动器取字母最大的 guard（多 U 盘/残留 rboot 会选错） | 改为取同根/最近 guard，校验令牌内容；延长/统一失败保持；见 05 报告。 |
| 05-A-19 / 03-M-9 | 低 | `SetupComplete.cmd` 为 UTF-8 BOM/非 UTF-8 时 BOM 位置错误或整体中止；只含 `@echo off` 的文件可能被删；覆盖用户已有 `blank.ico`；OEM 合并失败反而留下 armed | 修复 BOM/备份策略；外观失败不应让整个制作返回失败或应先撤令牌。 |
| 05-A-20/A-22 | 低 | 不支持 Home N/Pro N/LTSC/SE 等 EDITIONID；当前 LTSC 默认选 Pro；Win11 的 PEFirmwareType/MBR uniqueid 输出格式未验证 | 明确不支持清单；Win11/MBR 实机验证解析。 |
| 05-A-14 / 08-D-01 | 低-中 | README/指南与实际相反：`<Letter>` 实际不写、`.done` 实际是 `del`、`wpeutil reboot` 实际是 `wpeutil shutdown + hold`、`shutdown /a` 取消承诺、10 秒实际 20 秒等 | 统一文档，优先修正危险/误导表述。 |

**已确认无误（unattend 重点）**：根 XSD 对 5 份生成 XML 全部 PASS；`8986468` 修复正确且无其它字段超限（新命令 225/226 字符，所有 Path 解码后 ≤229/254，`FirstLogonCommands` CommandLine ≤226）；空 MSR 的 `ModifyPartition` 合法（Microsoft 官方 UEFI 示例即如此）；依据真实可用样本/上次 Win10 windowsPE 已接受，组件元素顺序未造成问题；`input_locale_for("zh-hk")=0c04:00000409` 合法但 UI 未提供 zh-HK（死代码）；本地账户+HideOnlineAccountScreens 是比 BypassNRO 更可靠的 Win11 路径（仍需实机验证）。

### 3.5 UEFI 重启接管

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 06-M-1 / 03-M-6 / 07-WF-05 | 中 | 已有 NTFS/exFAT 启动盘（或无 `EFI\BOOT`）在面板被判“无法自动设置”，但注入不检查 FAT、Ready 栏仍显示“全自动”、`target_for_drive` 找到 `bootx64.efi` 就写 BootNext | 多数固件读不了 NTFS → 自动引导失败并留 BootNext/Boot####；统一判定并在写 BootNext 前校验 FAT/架构/启动文件。 |
| 06-M-3 | 中 | 固件兼容性（BootNext 不采用/不持久/幽灵 BootOrder） | 已有实机报告；UI 提前提示手动兜底，检测 BootOrder 幽灵项；读回≠生效。 |
| 06-L-1..L-11 | 低-中 | 预存 BootNext 覆盖不保存；失败回滚残留悬空 BootNext；get_efi_var 4096/错误当不存在；槽位不排除 BootOrder；成功重装后 Boot#### 残留；Legacy 文案误导；x86 镜像+x64 UEFI 回退选错；多实例互相清理；身份复核基准不是写入 cfg 的快照；描述含中文/靠“RBoot”子串；cleanup 线程不等待 | 见 06 报告逐条；其中多实例单实例锁在 2.1 已列；Boot#### 残留是 README 已知限制但仍可累积。 |

**已确认无误（reboot 重点）**：`EFI_LOAD_OPTION`、HD 42 字节/File/End 节点、MBR 签名前 4B LE+12 零、GPT 原始分区 GUID、BootNext UINT16 LE、EFI_GLOBAL_GUID、属性 0x07、权限与 ERROR_NOT_ALL_ASSIGNED 检查、关机参数/原因字、设备路径来源、IOCTL 偏移都经独立复算/本机只读确认正确；BootOrder 从未被写；`arm_next_boot` 失败回滚方向正确。

### 3.6 UI/工作流

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 07-SF-1 / SF-2 | 中-高 | `settings_fingerprint` 用 `layout_text`（仅盘符+整数 GB）代替真实布局；漏数据分区卷标、亚 GB 大小（如 100.5→100.9GB）、fill↔fixed 切换 | 改完标签/精确大小/占满切换后不提示“设置已更改”，重启仍按旧应答文件安装（旧分区方案/标签）。改为结构化快照并直接序列化真实字段。 |
| 07-SF-3 | 中 | ISO/来源不在 Ready/指纹；换 ISO/在线版本后不提示，确认框不显示镜像/版本 | 当前选择不生效但无提示（旧 U 盘、旧镜像、旧应答仍一致，不会清错盘）；纳入 Ready 快照或变更即失效。 |
| 07-SF-4 / SF-5 | 中/中低 | 指纹漏系统盘号/Disk ID/容量/UEFI/时区；`Ready` 系统盘基线来自任务结束重读而非写入 cfg 快照；`selected_disk` 进入指纹反而误报 | 低概率；与 06-L-9 一致；结构化 ReadySnapshot；区分“U 盘选择”与“应答文件设置”。 |
| 07-WF-03 | 中 | 发布版自动提权后 UIPI 阻止 Explorer 拖放（gpui-windows 用 OLE RegisterDragDrop，无 UIPI 过滤），界面仍宣传“拖入 ISO” | 拖入在发布版可能不可用；保留浏览按钮或使用 UIAccess/替代机制，实测发布版。 |
| 07-WF-07 | 中 | `try_close` 复用 `form_error`：busy 时提示不可见，任务结束后旧错误盖住成功/失败结果；Reinstall Counting 时也不可见 | 用户点 X 无反馈/结果被覆盖；独立的消息/提示状态或对话框。 |
| 07-WF-08 | 中（风险） | 系统关机/注销不经过 `try_close`（gpui-windows 只处理 WM_CLOSE），任务进行中可被系统终止 | 写盘任务可能被系统关机中断；可处理系统关机消息或至少说明。 |
| 07-WF-09 | 中 | `on_prepared` 重新读取系统盘失败会丢掉 Ready；成功结果也无处显示 | 成功后用户看不到就绪；使用写入 cfg 的快照并在失败时显示错误。 |
| 07-WF-11 | 中 | 格式化页分区布局读取失败被吞掉：确认框零分区、Partition 提示误导、可沿用旧 `part_letter` | 用户可能对错误磁盘/分区格式化；读取失败应阻止弹确认或明确错误。 |
| 07-WF-12/13/14/16 | 中低 | 自定义分区校验/盘符可用性、标签完成状态、旧 `last_result`、进度/语言小问题 | 见 07 报告；校验状态与标签状态应统一基于真实可执行条件。 |
| 07-WF-15/17/19/20 | 低-中 | UI 线程同步枚举/WIM 探测；worker panic 兜底与全局 panic hook 冲突；滚动条 canvas 无遮挡（4px 重叠）；模态焦点/拖放绕过 | 可能卡 UI/显示冲突；见 07 报告。 |
| 07-WF-21 | 低 | 调试版 `RBOOT_PREVIEW=job` 永久 busy/无法关闭；`RBOOT_PREVIEW=ready` 假 Ready 可触发真实 arm/重启 | 仅调试版；限制/隔离预览。 |
| 07-§6.2 | 中（风险） | 无单实例互斥；第二实例启动 `cleanup_stale` 会删除第一实例的 BootNext/Boot####；两实例槽位/取消互相影响 | 第二实例启动可静默取消正在倒计时的重装或清掉别人的启动项；加命名互斥量 + 活动武装锁。 |

### 3.7 平台、构建、发布与文档

| 编号 | 级别 | 问题 | 影响/建议 |
|---|---|---|---|
| 08-B-02 | 高 | 已发布 v0.1.3 不含 259 修复；tag/版本不联动；发布校验弱；“管理员清单”说法不成立（实际 `asInvoker`，提权靠 `runas`） | 见 2.6；修正发布流程与文案。 |
| 08-B-01 | 中 | `rust-version=1.88`，但锁定的 Windows 依赖（uuid 1.29.3、smol_str 0.3.7 等）需要 Rust 1.89 | 声明 MSRV 不成立；提高 MSRV 或降级依赖；CI 增加 MSRV 检查。 |
| 08-B-03 | 中 | 发布 zip 只有 `rboot.exe`+`README.md`，缺 `REINSTALL_GUIDE.md`、LICENSE/第三方声明；Release 正文无未签名提示 | 用户拿不到安全清单/许可证；补齐并加提示。 |
| 08-L-02 | 中 | 日志裁剪按完整文件名排序（`crash-*` < `job-*` < `note-*`）；已有 30 个日志时新 crash 日志会被立即删除 | panic 钩子显示的崩溃日志路径随即失效；按文件时间戳或组合键排序，保留 crash 日志。 |
| 08-L-01 | 中 | `Cargo.toml` 为 `panic="unwind"`，`logging.rs` 注释称 release 用 `panic=abort`；钩子文案称“并将退出”，但 worker panic 会被 `catch_unwind` 捕获 | 文档/提示矛盾；保留 unwind 并改注释/文案，或调整 catch 策略。 |
| 08-S-05 | 高 | 指南把 `shutdown /a` 推荐为取消方式、称下次启动 RBoot 自动清理 | 见 2.1；删除/改写该说明。 |
| 08-S-04/S-08/S-09/S-10/S-12 | 低 | UAC 参数转义、最终句柄未复核保护集/物理盘非独占、临时目录检测 best-effort/`\\.\` 路径当网络、存储空间/动态盘口径、disk_id 拼接做加固 | 见 08 报告逐条。 |
| 08-D-01..D-07 | 低-中 | README/指南/需求与实现多处不符（`<Letter>`、`.done`、`wpeutil reboot`、`shutdown /a`、10 秒、WinPE 验证声明、Legacy 自动回落 MBR、FAT32 32GB、ARM64、一次性项清理等） | 统一文档；优先修正安全/操作误导项；具体见 08 与 05 报告。 |

---

## 4. 确认无误 / 值得肯定的部分（抽样）

| 模块 | 已核对通过的关键点 |
|---|---|
| 磁盘结构 | `DRIVE_LAYOUT_INFORMATION_EX`：头 48 字节 + 每项 144 字节；MBR 签名@8、GPT 类型@o+32、分区 GUID@o+48、PartitionNumber@o+24 正确，已用 `windows-sys`+Python ctypes+本机 IOCTL 只读实测三方确认；`PartitionOrdinal` 只是 offset 4 的 padding，不改变偏移；`STORAGE_DEVICE_DESCRIPTOR`/`DISK_GEOMETRY_EX`/`VOLUME_DISK_EXTENTS` 偏移正确。 |
| 分区表/卷 | MBR/GPT 字段、保护性 MBR、GPT CRC、主/备表位置、1MiB 对齐、CHS 换算（常见 LBA）、GPT 原始 GUID 字节序正确；GPT 启动盘使用 Microsoft Basic Data 类型与 Rufus 当前标准 GPT+FAT32 Windows 安装盘一致（不是 ESP 类型错误），UEFI 可移动介质默认 `\EFI\BOOT\BOOT*.EFI` 路径不要求 ESP 类型；严格固件（如 InsydeH2O）仍属实机风险。 |
| FAT32 | BPB 全部字段/偏移、JumpBoot、FSInfo 签名/字段、备份引导扇区（1/6/7）、FAT[0..2]、双 FAT、FAT 大小迭代、簇数上下限、1MiB 数据区对齐、根目录 EOC、卷标处理（常规）均与 FAT32 规范/计算复算一致。FormatEx 7 参 `VOID NTAPI` 签名、`FMIFS_HARDDISK=0x0C`（同时是 `MediaType::FixedMedia`）、回调命令号 0/6/8/11/14、DONE=PBOOLEAN、PROGRESS=PDWORD、`TEXTOUTPUT.Output` x64 偏移 8 正确。 |
| 启动盘流程 | virtdisk 只读挂载参数正确（ISO 类型/ATTACH_RO\|GET_INFO/READ_ONLY/不设永久生命周期）；文件拷贝 4MiB 缓冲/128MiB sync/每文件 sync_all/取消检查；本机 Win10 ISO 实测 905 文件/85 目录/6.09GB、无 FAT32 非法名、唯一 >4GiB 为 install.wim；`WIMCreateFile`/`WIMSplitFile`/`WIMGetImageInformation` 签名/参数（除 0x20000000 flags 兼容性外）、3800MiB 分卷、DISM 文档分卷命名、事后 ≤4GiB 复检、`bootsect /nt60 X: /force /mbr` 均正确；已有盘探测 FAT+boot.wim、`$OEM$`/`$$` 映射、armed/fired 令牌设计、`blank.ico` 仅清理自己生成物等基础正确。 |
| UEFI 启动项 | `EFI_LOAD_OPTION`（Attributes=1、描述 UTF-16LE+NUL、路径列表）、HD(42B)/File/End 节点、MBR 签名 LE+12 零、GPT 原始分区 GUID 直写、BootNext UINT16 LE、EFI_GLOBAL_GUID `{8BE4DF61-...}`、属性 0x07、`SeSystemEnvironmentPrivilege`/`SeShutdownPrivilege` 与 `ERROR_NOT_ALL_ASSIGNED`、`InitiateSystemShutdownExW` 参数/原因字 `0x80020004`、`AbortSystemShutdownW`、BootOrder 从未被写、失败不重启/回滚方向正确。 |
| 在线下载 | 2026-12-15 只读实测：connector API 端点/参数、vlscppe→mdt.js→ov-df 握手流程走通；PRODUCTS 的 3813/3816/2618 当前有效；DownloadType 0/1/2=x86/x64/ARM64 实测正确；38 种语言列表；26H2 简体中文 x64 直链 9,112,440,832 字节；CDN HEAD 200/Range 206/越界 416 行为已记录；正常 206 续传/`.part` 哈希重算/空间检查/文件名校验正确；默认简体中文逻辑正确。 |
| unattend | 根 XSD 5 份 XML PASS；无其它 Path/CommandLine 超限；`8986468` 修复正确；空 MSR `ModifyPartition` 合法；组件元素顺序未造成问题（真实可用样本 + 上次 Win10 windowsPE 已接受）；`input_locale_for("zh-hk")=0c04:00000409` 合法但 UI 未提供 zh-HK；本地账户 + `HideOnlineAccountScreens`/`HideWirelessSetupInOOBE` 是 Win11 26H2 仍被报告可用的路径（BypassNRO 只是旧版兼容尝试）。 |
| UI/工程 | 页面 busy 互斥、关闭保护、200ms tick、磁盘扫描 `refreshing` 单次锁、语言加载 generation、任务结束/刷新、拖放中的 busy 检查、确认对话框、分区占比条等基础结构合理；gpui/gpuikit 版本已在 Cargo 中精确锁定（本次未重新完整构建）。 |
| 构建产物 | v0.1.3 exe 约 10.2MB、版本 0.1.3.0、图标/ProductName 正确、SHA256SUMS 一致、导入表只含系统 DLL（无 VCRUNTIME/UCRT，静态 CRT 单文件）、清单为 `asInvoker`（不是 `requireAdministrator`，管理员权限由运行时 `runas` 请求）、未签名（README 已说明）；CI 的 `GPUI_FXC_PATH` 定位逻辑正确；fxc 与 gpui 匹配。 |

---

## 5. 必须（或强烈建议）在真机/VM 上验证的项目

**P0（决定是否可继续用一键重装）**

1. **Windows 11 24H2/25H2/26H2（含最新累积更新）** 完整一键重装：默认“系统占满整盘”、自定义 C:+1 个占满数据分区、自定义 C:+固定数据分区三种布局；确认无 Recovery 布局是否被 Modern Setup 接受/自动创建/改变分区号；查看 `C:\Windows\Panther\setupact.log/setuperr.log`。
2. **Win11 WinPE 中守卫是否先于 DiskConfiguration 执行且 RunSynchronous 被等待**：故意错误 Disk ID/固件模式/USB 检查，确认目标盘完全未被改动、guard.log 完整；确认 `PEFirmwareType`、`diskpart uniqueid disk` 输出格式与本地化。
3. **修复 armed/BootNext 后的端到端取消测试**：`shutdown /a` 取消、外部中止、倒计时到期未重启、守卫倒计时内关机、OEM 合并失败、guard.cmd 损坏/缺失，确认不会再自动清盘。
4. **Windows 10 22H2 也重跑修复后的完整流程**（8986468 后的 specialize/oobeSystem/FirstLogon/外观/安全网/盘符补设尚未实机验证）。

**P1**

5. AutoLogon 空/非空密码、`LogonCount` 已知问题、Home/Home SL/Home China 激活、`$OEM$`/SetupComplete 在 24H2+ 是否执行、Panther 缓存/ACL 与密码残留。
6. `install.esd`/MCT ISO、solid WIM、ESD 拆分/版本列表、26H2 9.11GB ISO + 16GB U 盘容量提示。
7. 现有 NTFS/exFAT UEFI 启动盘、独立 ESP 布局、MBR 磁盘（BIOS/UEFI）、4Kn 磁盘、>2TiB GPT 整盘格式化、NTFS/exFAT/FAT32 格式化与盘符补设。
8. BootNext 在目标固件的采用/持久性、多系统预存 BootNext、4KB+ Boot####/HP 变量限制、Secure Boot/DBX、ARM64 仿真主机、多实例。
9. 在线下载：9GB 端到端哈希、完整 `.part`+416、异常 206/缺 Content-Length、Sentinel 阈值与冷却、系统代理/VPN、多线程/双实例。
10. `bootsect.exe` 签名/执行、受保护盘失败闭环、系统盘环境变量异常、格式化目标换盘/盘符重映射。

---

## 6. 建议修复顺序

**P0（发布/紧急；优先于新功能）**

1. **令牌/BootNext 生命周期重构**（2.1）：commit 哨兵或等价安全状态机、写入/取消/失败/清理联动、守卫启动器 fail-closed、单实例锁、文档先撤掉 `shutdown /a` 危险说明。
2. **Win11 Recovery 分区布局**（2.2）与 Win11 24H2/25H2/26H2 实机验证；在结论出来前将 Win11 一键重装标为未验证/实验性。
3. **倒计时全局模态/禁止切页与写盘**（2.3）。
4. **GPT >2TiB 容量截断修复**（2.4）与 2TiB/4Kn 测试。
5. **明文密码残留清理 + 文案修正**（2.5）。
6. **发布 `0.1.4`（或 `0.1.3.1`）**：版本/tag 联动，包含 `8986468` 与后续修复；补充 guide/LICENSE、未签名提示；artifact 冒烟与回归检查（2.6）。

**P1（高影响/兼容性/安全）**

7. `ReadySnapshot` 与 `settings_fingerprint` 结构化（卷标、精确 MB、fill、ISO/源、系统盘身份、UEFI、时区）——07 SF-1..SF-5。
8. U 盘身份/FAT/总线校验、Ready 失效联动、`target_for_drive` 校验；已有 NTFS/无 EFI 盘统一判定；`Finished.warnings` 显示——06-M-1/M-2、03-M-6/M-7、07-WF-04/WF-05。
9. `validate_windows_iso` 补齐 boot.wim/EFI/BMR/BCD/SWM；WIMGAPI flags 0x20000000；ESD/MCT ISO 支持与 26H2 容量提示——03-M-1/M-4/M-5。
10. AutoLogon 空密码/LogonCount、Home 子版本选择、守卫 token 校验与启动器加固——05-A-5/A-6/A-7。
11. 磁盘工具/格式化：RAW、取消/超时、FormatEx 回调与 MBR 类型复核、4Kn 簇策略、格式化后校验、TOCTOU——02-M-1..M-7、07-WF-10/WF-11。
12. 下载：Type 9 错误分类、URL/重定向白名单、异常 206 与 416 完整续传、Sentinel 不自动重试、代理/session/架构回退——04-D-01..D-04/D-07/D-13/D-18。
13. 安全边界：SystemDrive 交叉校验、引导分区保护 fail-closed、`explorer.exe` 绝对路径、`bootsect` 信任链、最终句柄复核保护集——01-D-02/D-04、08-S-01/S-02/S-03/S-11。
14. ARM64 仿真检测（`IsWow64Process2`）与发布/需求表述——06-M-5、08-S-13。
15. 构建/发布/日志/文档：MSRV 1.89、panic 注释、日志裁剪保留 crash 日志、README/指南全部对齐——08-B-01/L-01/L-02/D-01..D-07。

**P2**

16. 03/04/05/06/07/08 各报告中的 Low/Info 项：进度/速度、错误横幅、语言、代理、调试预览、滚动条、多语言等。

---

## 7. 报告索引

- [01 · USB/磁盘安全与分区表](D:/Github/RBoot/docs/audit/01-disk-usb.md)
- [02 · FAT32/FormatEx/格盘](D:/Github/RBoot/docs/audit/02-fat32-format.md)
- [03 · 启动盘制作/ISO/WIM/引导](D:/Github/RBoot/docs/audit/03-boot-pipeline.md)
- [04 · 微软官方 ISO 在线下载](D:/Github/RBoot/docs/audit/04-download.md)
- [05 · unattend.xml 与 WinPE 守卫](D:/Github/RBoot/docs/audit/05-unattend-guard.md)
- [06 · UEFI 一次性启动项与重启接管](D:/Github/RBoot/docs/audit/06-reboot-hijack.md)
- [07 · UI 状态机、并发与工作流](D:/Github/RBoot/docs/audit/07-ui-workflow.md)
- [08 · 安全/平台/构建/发布/文档](D:/Github/RBoot/docs/audit/08-platform-build-docs.md)

**关键外部依据（节选）**

- [RunSynchronousCommand Path 259 字符上限](https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-deployment-runsynchronous-runsynchronouscommand-path)
- [AutoLogon LogonCount 已知问题](https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-autologon-logoncount)
- [InitiateSystemShutdownExW：关机可被中止/可能不发生](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw)
- [GetNativeSystemInfo 与 ARM64 仿真说明](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo)
- [IsWow64Process2（获取 NativeMachine）](https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2)
- [NTLite：W11 24H2+ 无 Recovery 分区 / Modern Setup 行为](https://ntlite.com/community/threads/error-0x80300024-when-trying-to-automate-disk-wipe-and-partition-creation.5828/)
- [NTLite：Modern Setup requires WinRE + recovery partition if using disk layout](https://ntlite.com/community/threads/is-manual-setup-component-needed-when-installing-from-boot.5628/)
- [Fido（微软官方 ISO 下载接口/产品 ID 的社区实现，2026 年 v1.72）](https://github.com/pbatard/Fido)
- [Rufus（GPT+FAT32 Windows 安装盘、FormatEx/WIMGAPI 行为参考）](https://github.com/pbatard/rufus)

> 说明：以上结论基于 2026-12-15 可获取的资料与本机环境；Windows 11 24H2/25H2/26H2 的 Setup/WinPE/固件行为、4Kn/大容量磁盘、真实 U 盘与 NVRAM 行为仍需按第 5 节实机验证。
