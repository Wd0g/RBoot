# 05 · unattend.xml 生成与 WinPE 守卫脚本审计

> 审计领域：`src/unattend.rs`（重点，含提交 `8986468` 的 `letter_fix_commands` 修复）、`src/writer.rs` 的 `write_unattend` / `write_oem_tweaks` / `prepare_unattend`、`src/app/layout_editor.rs`、`src/app/reinstall.rs`；并核对 `docs/REINSTALL_GUIDE.md`、`README.md`、`src/diskinfo.rs`、`src/reboot.rs`、`src/app.rs` 中与本领域直接相关的部分。
>
> 审计方式：只读静态审计 + 独立复现生成器（把 `src/unattend.rs` 原样复制到临时目录、不改项目源码）+ .NET `XmlSchema` 根 schema 校验 + 宿主 cmd 模拟 WinPE 工具测试 + 对照 Microsoft Learn / Windows 11 24H2/25H2/26H2 的公开实机报告。**没有**写入真实磁盘、没有制作真实 U 盘、没有重启、没有修改源码。
>
> 审计日期：2026-12-15。仓库 HEAD：`8986468`（`Fix invalid specialize answer file: split per-partition drive-letter commands`）。

---

## 0. 结论摘要（Top Findings）

### 0.1 问题总览

| 编号 | 级别 | 置信度 | 定性 | 摘要 | 主要位置 |
|---|---|---|---|---|---|
| **A-1** | **High**（Win11 24H2+） | 高（风险） | 风险兼容性 / 需实机验证 | 磁盘布局只有 EFI+MSR+系统分区（+数据分区），**没有 Recovery/WinRE 分区**；大量 24H2/25H2 实机报告称 Modern Setup 会因缺 Recovery 分区在 WinPE 阶段停止/拒绝 DiskConfiguration。现有实机证据很可能只覆盖 Windows 10 22H2 | `src/unattend.rs:370-404` |
| **A-2** | **High**（安全/文档） | 高 | **已确认 bug** | “新系统会删除 autounattend.xml 并清除明文密码”只在 U 盘仍插着、有新盘符且 `rboot\guard.cmd` 同根时成立；`C:\Windows\Panther\unattend*.xml`（24H2 上尤其 `unattend-original.xml` 明文）从不清除；已有 U 盘备份 `.rboot-bak` 也不清除 | `src/unattend.rs:483-487, 535-537`; `src/writer.rs:350-388, 577-584`; `src/app/reinstall.rs:424-429`; `docs/REINSTALL_GUIDE.md:43,51`; `README.md:26,107` |
| **A-3** | **High**（跨领域） | 高 | **已确认 bug**（见 `06-reboot-hijack.md` H-1） | 从守卫令牌角度 **H-1 链路成立**：守卫只认 `armed.flag`，取消/外部中止/倒计时未重启都不会撤销令牌与 BootNext；之后任何一次从该 U 盘启动都会通过检查并自动清盘。守卫侧的“关机提交令牌”方案与现有 fail-closed 结构一致，但**必须在真正提交关机时写入** | `src/unattend.rs:699-790`; `src/writer.rs:337-340`; `src/app/reinstall.rs:902-945` |
| **A-4** | **Medium**（跨领域） | 高 | **已确认 bug**（见 `06-reboot-hijack.md` M-4） | 应用内取消只清 NVRAM，不撤 U 盘 `armed.flag`；之后手动启动该 U 盘仍会清盘。应同时改写入器/应用与守卫（见 4.2） | `src/app/reinstall.rs:932-945`; `src/writer.rs:337-340`; `src/unattend.rs:733, 789-790` |
| **A-5** | **Medium** | 高 | **已确认 bug** | UI 允许密码留空，但空密码生成的 `AutoLogon` 不含 `<Password>`；Windows 自动登录机制不支持空密码（会停在登录屏或静默失败），与“全自动进入桌面/FirstLogonCommands 立即执行”的承诺不符 | `src/app/reinstall.rs:409-410`; `src/unattend.rs:502-516` |
| **A-6** | **Medium**（安全，条件触发） | 高 | **已确认 bug** | 守卫启动器只检查 `guard.cmd` **存在**并 `call` 它，不检查它是否真正消耗了令牌；空/损坏/被替换为 `rem` 的 `guard.cmd` 会直接返回，Setup 随后继续按 `DiskConfiguration` 清盘。已用模拟实验复现 | `src/unattend.rs:307-311, 789-790` |
| **A-7** | **Medium**（激活） | 高 | **已确认 bug** | 选“家庭版 (Home)”时固定按 `Core → CoreCountrySpecific → CoreSingleLanguage` 顺序选映像；在同时含 Home 与 Home Single Language/Home China 的 ISO 上会选中 `Core`，而 `CoreSingleLanguage`/`CoreCountrySpecific` 的数字许可证是独立 SKU，重装后可能无法自动激活；UI 却显示“与所选一致，联网后通常可自动激活” | `src/unattend.rs:57-64`; `src/writer.rs:304-310`; `src/app/reinstall.rs:397-405` |
| **A-8** | **Low-Medium** | 高 | **已确认 bug** | 守卫“10 秒/60 秒”实际约为 **20 秒/120 秒**：`start /wait … ping -n 11/61` 与 `call :sleep 10/60` 各等一遍；已用模拟 ping 记录两次 `-n 11` / `-n 61` 证实。文案、指南与真实时长不一致 | `src/unattend.rs:786-787, 805-806, 815-820`; `docs/REINSTALL_GUIDE.md:21` |
| **A-9** | **Medium**（条件触发） | 高 | **已确认 bug** | `write_unattend` 先写 `armed.flag`，最后才写 `$OEM$` 外观文件；若 `write_oem_tweaks` 失败（如已有 SetupComplete.cmd 不是 UTF-8），任务报“失败”，但 U 盘其实已带应答文件 + 守卫 + 已上膛令牌，可能被误引导清盘 | `src/writer.rs:331-346, 350-388` |
| **A-10** | **Medium** | 中高 | 风险兼容性 | `BypassNRO` 在 24H2/25H2 的 2025–2026 更新中已被移除脚本、且多份 2025-10/2026 实测称注册表值也失效（build 相关）；RBoot 主要依赖它“跳过联网/微软账户”，但真正可靠的是 `UserAccounts/LocalAccount` + `HideOnlineAccountScreens` + `HideWirelessSetupInOOBE`，后者 RBoot 也有。未在 Win11 实机验证 | `src/unattend.rs:473-476, 496-498` |
| **A-11** | **High**（安全前提） | 中 | 风险 / 需实机验证 | 守卫在 `windowsPE` 的 `RunSynchronous` 中**先于磁盘配置**执行（Win10 22H2 实机与社区资料支持）；但 Modern Setup（24H2+）有“对部分 unattended Run 命令不按预期执行”的报告，且本项目从未在 Win11 上跑过守卫/Setup；安全前提未在 Win11 验证 | `src/unattend.rs:435-445` |
| **A-12** | **Medium** | 中高 | 风险兼容性 | 新分区盘符补设依赖“C: 盘符 + 分区号固定”；若 U 盘/其它卷占用了目标盘符、需要交换盘符、或 24H2 Setup 自动插入 Recovery 分区导致分区号偏移，`Set-Partition` 会失败且被 `catch {}` 静默吞掉；两次重试做的是同一件事，无日志 | `src/unattend.rs:318-333, 477-482, 666-668` |
| **A-13** | **Low-Medium** | 高 | 风险 / 文档/UX | `UILanguage` 跟随镜像默认语言，而 `InputLocale/SystemLocale/UserLocale` 跟随用户选择；UI 标签“系统语言 / 输入法”与 README 的“语言”会让人以为能改显示语言。跨语言选择时镜像可能没有对应 IME/语言资源 | `src/unattend.rs:410-431, 493`; `src/writer.rs:304-317`; `src/app/reinstall.rs:35, 395` |
| **A-14** | **Low-Medium** | 高 | **已确认 bug（文档）** | README/指南与实际实现多处不一致：安装阶段设 `<Letter>`（实际不设）、`autounattend.xml` 改名 `.done`（实际 `del`）、守卫失败 `wpeutil reboot`（实际 `wpeutil shutdown` + hold）、指南的 `shutdown /a` 取消与“下次启动 RBoot 自动清理”（H-1）、WinPE “未在真实环境验证”（已有实机运行但仅到 specialize） | `README.md:23,25,26,104-107`; `docs/REINSTALL_GUIDE.md:21,41-45,49`; `src/unattend.rs:6-8, 483-487, 807-812` |
| **A-15** | **Low** | 高 | **已确认 bug（校验缺口）** | 密码没有长度/控制字符校验：Windows 本地账户密码实际最长 127 字符（登录对话框限制），UI 无上限；`xml_escape` 会静默丢弃 XML 1.0 不允许的控制字符，可能造成“输入的密码”和“实际设置的密码”不一致 | `src/unattend.rs:276-291`; `src/app/reinstall.rs:738` |
| **A-16** | **Low-Medium** | 高 | 风险 / 需实机验证 | 守卫可见提示依赖 WinPE 的 `start`/`ping`；`ping` 缺失时提示窗口立即消失、60 秒等待变成无提示忙等；`start` 在 WinPE 是否可见未验证。启动器“找不到守卫”分支只等 1 小时（`ping -n 3600`），不像守卫失败分支那样无限 hold；若 `wpeutil shutdown` 返回而未关机，1 小时后 Setup 会继续清盘 | `src/unattend.rs:307-311, 786-787, 805-806, 815-820` |
| **A-17** | **Low** | 高 | 风险 / 需实机验证 | 在守卫倒计时期间长按电源关机，令牌**尚未消耗**（`armed.flag` 仍在）；下次再手动从该 U 盘启动仍会自动清盘。指南把它描述为“中止”，但中止不是持久的；与 H-1/M-4 同源 | `src/unattend.rs:733, 786-790`; `docs/REINSTALL_GUIDE.md:21` |
| **A-18** | **Low** | 高 | 风险 / 需实机验证 | 启动器按 C→Z **最后一个**包含 `rboot\guard.cmd` 的盘调用；多块已上膛 U 盘/残留 `rboot` 目录时，执行的可能不是与 `autounattend.xml` 同根的那份守卫（通常仍会被 ID 检查拦下，但会误停/误判） | `src/unattend.rs:307-311` |
| **A-19** | **Low** | 中高 | 风险 | 已有的 `SetupComplete.cmd` 若为 UTF-8 BOM/非 UTF-8，会分别出现 BOM 被插到脚本中间或直接中止；关闭外观选项时可能删掉只含 `@echo off` 的既有文件；会覆盖用户已有的 `blank.ico`；“OEM 密钥时 SetupComplete 被禁用”的兜底只覆盖当前用户/部分项目 | `src/unattend.rs:553-623`; `src/writer.rs:350-388` |
| **A-20** | **Low / 限制** | 高 | 兼容性限制 | 不支持 Home N / Pro N / ProfessionalSingleLanguage / EnterpriseS（LTSC）/ SE 等 EDITIONID；消费版 ISO 无 Enterprise（UI 仍可选，报错清晰）；当前系统为 LTSC 时会默认选中 Pro | `src/unattend.rs:33-64`; `src/writer.rs:304-322`; `src/app/reinstall.rs:117-119, 397-405` |
| **A-21** | **Info** | 高 | 确认无误（死代码） | `input_locale_for("zh-hk") = 0c04:00000409` 本身是合法组合（zh-HK + US 键盘），但 UI 的 `LANGS` 只有 zh-CN/zh-TW/en-US/ja-JP，`zh-hk` 分支不可达 | `src/unattend.rs:294-304`; `src/app/reinstall.rs:35` |
| **A-22** | **Low** | 中高 | 风险 / 需实机验证 | `PEFirmwareType` 读不到时守卫选择“继续”；该值在 Win11 24H2 WinPE 的解析未验证；MBR 磁盘 ID 的 `uniqueid disk` 输出格式/前导零未实机验证（GPT 在 Win10 实机已通过） | `src/unattend.rs:736-743, 749-758` |

### 0.2 与 lead 的交叉核对请求（H-1 / M-4 / 倒计时）

**（1）H-1 链路是否成立？——成立，且守卫侧证据充分。**

- `armed.flag` 在 **制作/写入应答文件时**就写入（`src/writer.rs:337-340`），不是用户点击“立即重启”时才写入。守卫的全部放行条件只有：`armed.flag` 存在（`:733`）、固件模式（`:736-743`）、指定磁盘号的 Disk ID（`:746-758`）、不是 USB（`:760-782`）。“用户是否真的提交了这次关机 / BootNext 是否仍然存在”**不在守卫的可见范围**。
- 因此，按 `docs/REINSTALL_GUIDE.md:45` 用 `shutdown /a` 取消、其它应用/服务中止关机、倒计时到期但系统未重启、甚至用户在应用 20 秒倒计时内直接长按电源关机——只要 `BootNext` 还在、`armed.flag` 还在，下一次普通重启（或之后任何一次从该 U 盘启动）都会进入重装 U 盘；守卫会正常通过并执行清盘。H-1 的链路在守卫侧**完全成立**。
- 另有两个同类变体：
  1. 用户在**守卫自己的倒计时**内关机“中止”：因为令牌是在倒计时**之后**才 `ren` 成 `fired.flag`（`:786-790`），此时 `armed.flag` 仍在；下次再从该 U 盘启动仍会清盘（A-17）。指南把“长按电源键关机”描述为中止，但该中止不持久。
  2. 若用户在应用倒计时内直接关机（非应用“取消重启”按钮），`BootNext` 未被撤，等同 H-1。
- **“关机提交令牌 / commit 哨兵”方案与守卫结构一致，但实现要点必须写对**：
  - 提交标记必须在**真正进入关机提交阶段**时写入（例如 `WM_ENDSESSION` 且 `wParam=TRUE`、或关机流程中由受信任 helper 写入），**不能**在倒计时开始时写。若在倒计时开始时写，`shutdown /a` 仍会留下标记，不能解决 H-1。
  - 守卫改为要求 `armed.flag` **且** `commit.flag` 同时存在才放行；放行后一并消耗（`armed→fired`，删除/改名 `commit`）。`commit` 建议带时间戳/随机数，并在下次启动 RBoot 时清理陈旧标记（或给一个短有效期）。
  - 应用内取消/外部清理路径要同时撤 `armed.flag`（或改为 `prepared` + 仅在确认重启时 `arm`），这样 M-4 也被一起解决。
  - 在提交令牌实现之前，**必须修改 `docs/REINSTALL_GUIDE.md:45`**：不要把 `shutdown /a` 描述为安全取消；至少说明“在重新打开 RBoot 并确认清理完成前，不要重启/关机再开机”。
  - 额外建议：启动器在 `call !RBG!` 返回后检查令牌是否被消耗（`armed.flag` 不存在/`fired.flag` 存在），否则立即 `wpeutil shutdown` 并无限 hold；这同时补上 A-6 的 fail-open 缺口。
  - 若暂时不做 commit 令牌，可作为过渡：守卫清盘前增加一次**必须的按键确认**（例如默认中止/需按 Y），而不是仅 20 秒倒计时自动继续；这样 BootNext 残留不会静默清盘（代价是放弃完全无人值守）。这与“安全第一”原则一致。

**（2）M-4：取消只清 NVRAM，不撤 `armed.flag`——应在写入器/应用与守卫两侧一起修。**

- **写入器/应用侧（根因）**：
  1. 把“准备”和“上膛”拆开：写 U 盘时只写 `prepared`（或不写令牌）；在 `do_reboot` 确认系统盘身份、`arm_next_boot` 成功之后才写 `armed.flag`（可写入本次 `disk_number`/`disk_id`/时间戳/nonce）。`Ready` 里已有 `drive`，具备写回条件；若盘符失效则报错并拒绝重启。
  2. `cancel_countdown` 成功后删除/改名 `armed.flag`，并清空 `Ready` 或要求“重新写入”后才能再次重启（否则 `do_reboot` 重新上膛也可以）。删除失败要提示，不能只写日志（与 06 的 M-6 一致）。
  3. `cleanup_stale`/启动清理：若进程记录了 U 盘卷 GUID/序列号/盘符，启动时在确认 BootNext 已撤销/无活动倒计时后，删除该 U 盘的 `armed.flag`/`commit.flag`；盘符可能变化时至少记录日志提示。
  4. 取消/失败/没有真正提交关机时，**不要**留下可清盘的 U 盘。
- **守卫侧（纵深防御）**：
  1. 要求 `armed.flag` + `commit.flag`（见上）；没有 commit 一律 `:stale` 安全停止。
  2. 校验 `armed.flag`/`commit.flag` 的内容与脚本内嵌的 `RB_NO`/`RB_ID` 一致（目前只检查存在性，见 `src/unattend.rs:733`）——能挡住“旧 U 盘/旧令牌/另一块盘”的误用。
  3. 放行后同时消耗两个令牌；失败路径绝不改名。
  4. 启动器在 guard 返回后复核令牌消耗（A-6）。
- **文档侧**：明确“取消重启后该 U 盘仍/已不再上膛”（取决于修复方案），以及手动撤销方式（删除 `rboot\armed.flag`/`commit.flag`）；不再推荐把 `shutdown /a` 当安全取消。
- **与我的其他发现的关系**：A-6（空/损坏 guard fail-open）、A-17（守卫倒计时中止仍 armed）、A-9（OEM 步骤失败留下已上膛 U 盘）都是同一个“令牌生命周期”问题的不同侧面，建议一起修。

**（3）倒计时 10s/60s 是否实际变成约 20s/120s？——属实，已证实。**

- 代码：`start "RBoot" /wait cmd /c "… & ping -n 11 127.0.0.1 >nul"` 后，又有 `call :sleep 10`（`src/unattend.rs:786-787`）；失败分支是 `ping -n 61` + `call :sleep 60`（`:805-806`）。`ping -n 11` 约 10 秒，`call :sleep 10` 里又 `ping -n 11` 约 10 秒。
- 实测：在宿主用记录参数的 mock `ping.exe` 运行生成的守卫，通过路径记录到两次 `-n 11 127.0.0.1`；失败路径记录到两次 `-n 61 127.0.0.1`（`get` 到 mock 的调用日志）。若 `ping.exe` 存在，实际等待约为 **20 秒 / 120 秒**。
- 补充：`start /wait` 的提示窗口只覆盖第一次 ping；窗口关闭后的第二次 `call :sleep` 没有可见提示。若 `ping` 缺失，`start` 的提示会立即消失，`call :sleep` 的忙等则变成无提示等待。
- 影响：实际中止窗口比文档更长（不是数据风险），但文案“Continuing in 10 seconds”“The PC powers off in 60 seconds”和指南“10 秒清盘倒计时”均不准确；对 H-1 来说，多出的 10 秒并不能解决自动继续清盘的根本问题。建议只保留一条等待路径（例如 `start /wait` 负责可见倒计时，去掉 `call :sleep`；同时为 ping 缺失保留一个无提示兜底，并在检测到 ping 缺失时改用 `echo`+忙等提示），或改成一个统一的 `:countdown` 子程序。

---

## 1. 实机验证覆盖范围（关键背景，先看这一节）

### 1.1 现有实机证据到底覆盖了什么

仓库没有保存实机日志；本节依据提交信息（`fb945cf`、`5712fda`、`c6bc839`、`8986468`）与本机环境推断，**不是**本次审计新做的实机实验：

- `fb945cf` / `5712fda` / `c6bc839` 的提交信息记录了 WinPE 中 `wpeutil UpdateBootInfo`、`reg query PEFirmwareType`、`diskpart uniqueid disk` / `detail disk` 的输出、`findstr.exe` 不存在、以及守卫停止时“没有改动任何数据”。这些说明：**守卫在 windowsPE 阶段、DiskConfiguration 之前运行**，且 `wpeutil`、`reg`、`diskpart` 在安装用 WinPE 中可用。
- `8986468` 的提交信息记录：`Windows Setup accepted windowsPE but rejected the answer file during specialize`，旧命令为 **272 字符**。旧版单条盘符命令长度：1 个新分区 = **272**、2 个 = **281**、3 个 = **290**（本审计用旧模板逐字计算；`272` 恰好对应 1 个新分区）。所以上次实机配置是“自定义 C: 大小 + 1 个新分区（D:）”，并且确实已经走到 specialize。
- 本机 `C:\Users\Boss\Downloads` 中只有 `Win10_22H2_Chinese_Simplified_x64v1.iso`（2026-12-14 02:27 下载）和 VMware 的 `windows.iso`；对 C:/D: 递归搜索未发现 Windows 11 ISO。本机当前系统为 Windows 10 19045（22H2），有 Samsung 980 PRO NVMe（与 `5712fda` 日志“Disk 0 = system NVMe”一致）。
- **高置信度推断**：上述实机验证使用的是 **Windows 10 22H2**。未发现 Windows 11 24H2/25H2 的实机证据。若 lead/开发者确认实际用的是 Win11 ISO，请以实机日志纠正；但“本机没有 Win11 ISO”“272 长度对应 1 个新分区”“commit 时间线”三条都指向 Win10 22H2。
- **没有证据表明提交 `8986468` 的修复后跑过实机**：该提交只加了单元测试；因此修复后的 specialize 路径（per-partition 命令、安全网、BypassNRO）、oobeSystem、FirstLogonCommands、AutoLogon/UserAccounts、OOBE、`$OEM$`/SetupComplete、外观调整、盘符补设的运行时行为，**全部未经实机验证**。
- 另一个重要结论：上次实机配置是 ESP+MSR+Windows（固定大小）+ Data（`add_row` 默认新增行是“占满剩余”，`src/app/layout_editor.rs:203-231`），**没有 Recovery 分区且没有为 Recovery 预留空间**。Windows 10 22H2（旧 Setup）接受了这个布局；这**不能**证明 Windows 11 24H2/25H2（Modern Setup）也会接受（见 A-1）。

### 1.2 结论表

| 项目 | 实机证据（Win10 22H2，推断） | 本次静态/模拟验证 | Win11 24H2/25H2 证据 |
|---|---|---|---|
| windowsPE XML 通过、守卫运行、DiskConfiguration 清盘/应用镜像 | ✅（到 specialize） | ✅ 根 XSD | ❌ 无 |
| 旧 272 字符 Path 在 specialize 被拒 | ✅ | ✅ 旧模板长度计算、259 文档 | ❌ 无 |
| 修复后 specialize/oobeSystem 全链路 | ❌ | ✅ 长度/结构 | ❌ 无 |
| 守卫各失败分支/令牌/日志 | ✅ 多次（Win10 WinPE） | ✅ mock 矩阵 | ❌ 无（Win11 WinPE 未测） |
| 守卫在 Win11 24H2 上是否先于 DiskConfiguration、Run 命令是否执行 | ❌ | 社区资料支持 | ❌ 无 |
| 无 Recovery 分区的布局在 24H2/25H2 是否被接受 | 未在 Win11 测；Win10 接受 | 多份 24H2/25H2 报告警告 | ❌ 无 |
| AutoLogon/UserAccounts/OOBE/BypassNRO | ❌（未到 oobe） | 文档/2026 报告 | ❌ 无 |
| `$OEM$`/SetupComplete/外观、安全网删除、盘符补设 | ❌ | 结构与长度 | ❌ 无 |

---

## 2. 确认无误项（逐项核查结论）

> 说明：标注“实机”的来自项目提交信息；标注“本次”的为本审计独立复现/模拟/校验；其余为文档核对。

### 2.1 XML 根结构、命名空间与 pass/组件合法性

- 根为 `<unattend xmlns="urn:schemas-microsoft-com:unattend">`；每个 `<component>` 都带 `name / processorArchitecture / publicKeyToken="31bf3856ad364e35" / language="neutral" / versionScope="nonSxS"`，并在组件上声明 `xmlns:wcm` 与 `xmlns:xsi`；`wcm:action="add"` 均在前缀作用域内。与 Windows SIM 生成的应答文件结构一致。✅
- 组件与 pass 对应关系全部正确：
  - `windowsPE`：`Microsoft-Windows-International-Core-WinPE`、`Microsoft-Windows-Setup`。
  - `specialize`：`Microsoft-Windows-Shell-Setup`（ComputerName/TimeZone）、`Microsoft-Windows-Deployment`（RunSynchronous）。
  - `oobeSystem`：`Microsoft-Windows-International-Core`、`Microsoft-Windows-Shell-Setup`（OOBE/UserAccounts/AutoLogon/FirstLogonCommands）。
- **本次根 XSD 校验**：从公开仓库取得 ADK 根 schema 副本（`autounattend.xsd`，[R44]），用 .NET `XmlSchemaSet` + `XmlReaderSettings.ValidationType=Schema` 校验了 5 份由独立复现生成器产出的 XML（默认 UEFI 单分区、UEFI 多分区+3 个额外分区+外观、BIOS+2 个额外分区、UEFI 最大 10 个额外分区、用户名 20 字符/密码 300 字符/计算机名 15 字符边界），**全部通过**。校验时只报 warning 级别“未找到元素 schema 信息”已按无 error 处理；根结构、pass 枚举、component 必需属性均通过。
- **组件级 XSD 未能获得**：本机没有安装 Windows ADK；从 ADK 10.1.26100.9457 的 `adksetup.exe` 解包检查了所有 MSI 的 File 表与 WSIM 内容（以及部分 cab），没有找到可独立使用的 `Microsoft-Windows-*.xsd`（unattend 组件校验逻辑在 `UnattendMgr.dll`/`unattend.dll` 等内部，非公开文件）。因此**没有做组件级 XSD 校验**；组件内部约束按 Microsoft Learn 文档 + 真实样本 + 根 XSD 的 `xsd:any processContents="lax"` 行为核对。这是本审计的主要验证限制之一。
- **pass/组件/设置的适用性**：`SetupUILanguage`、`InputLocale`、`SystemLocale`、`UILanguage`、`UserLocale` 在 `windowsPE` 与 `oobeSystem` 的合法组件中都存在；`RunSynchronous` 在 `Microsoft-Windows-Setup`（windowsPE）与 `Microsoft-Windows-Deployment`（specialize）中合法；`OOBE` 的 `HideOnlineAccountScreens`/`HideWirelessSetupInOOBE` 是 `oobeSystem` 设置（[R11][R12]）；`HideLocalAccountScreen` 仅适用于 Server（[R13]），RBoot 未写它，而 RBoot 创建了本地账户，按 AutoLogon 文档“UserAccounts 创建账户时跳过 OOBE 账户创建阶段”（[R5]），不写它是合理的。

### 2.2 元素顺序

- 根 XSD 对 component 内容使用 `xsd:any processContents="lax"`，不约束子元素顺序；公开可用的真实应答文件也普遍不按文档示例顺序排列：
  - `FirstLogonCommands`：微软文档示例顺序是 `CommandLine, Description, Order`（[R4]）；但真实可用的 `calabi`、`trycua` 等文件使用 `Order, CommandLine, Description`（与 RBoot 相同），`utmapp/spice-nsis` 使用 `CommandLine, Description, Order`；说明 Setup 不强制此顺序。
  - `DiskConfiguration`：微软示例常把 `<Disk>` 放前、`<WillShowUI>` 放后；RBoot 把 `<WillShowUI>` 放前；`bypass11/AutoUnattend.xml` 把 `UserData` 放在 `RunSynchronous`、`DiskConfiguration` 之前，仍是广泛使用的可用样本；`stschulte` 的可用样本也把 `UserData` 放在 `DiskConfiguration` 之前。**且上次 Win10 实机已经接受了 windowsPE 中的 RBoot 顺序**（`RunSynchronous` 在 `DiskConfiguration` 前、`WillShowUI` 在 `Disk` 前、`InstallTo` 在 `InstallFrom` 前），这直接证明该 ordering 在 Win10 Setup 上可接受。
  - `ModifyPartition`：RBoot 使用 `Order, PartitionID, Format, Label, Active/Letter`；微软 `ModifyPartition` 文档示例本身是 `Order, PartitionID, Label, Format, Active` 与 `Order, PartitionID, Label, Letter, Format`，即文档示例也并不统一（[R8][R10]）；真实可用样本 `stschulte` 使用 `Order, PartitionID, Format, Label`（与 RBoot 一致）。
- **结论**：没有证据表明 RBoot 的元素顺序会导致应答文件无效；不将其列为 bug。`oobeSystem` 的各组件顺序未在实机到过（上次在 specialize 被拒），但同样属于 lax/非强制范畴；建议首次 Win11 实机时用 WSIM 或 Setup 日志确认，风险低。
- 仍建议（非必须）把 `FirstLogonCommands` 的 `CommandLine/Description/Order` 调整成与微软示例一致，以降低未来严格化校验的风险；当前不阻塞。

### 2.3 长度、元素数量与 schema 约束（含 8986468 的复查）

**所有 `RunSynchronousCommand/Path` 与 `FirstLogonCommands/CommandLine` 长度（本次独立复现并逐条输出）：**

| 字段 | 位置 | schema 上限 | 当前最大值（解码/原文） | 备注 |
|---|---|---|---|---|
| `RunSynchronousCommand/Path` | windowsPE 守卫启动器 | 259 | 229 / 254 | 1 条，固定 |
| `Path` | windowsPE LabConfig ×5 | 259 | 78–85 | 固定 |
| `Path` | specialize BypassNRO | 259 | 97 | 固定 |
| `Path` | specialize 盘符补设 | 259 | **225（1 位分区号）/ 226（2 位分区号）** | 10 个新分区时 maximum 226 |
| `Path` | specialize 安全网 | 259 | 165 / 175 | 固定 |
| `CommandLine` | oobe FirstLogon 盘符补设 | 1024 | 225 / 226（原文 235/236） | 与 specialize 同命令 |
| `CommandLine` | oobe 外观/资源管理器 | 1024 | 151–181 / 137–161（原文最大 181） | 固定；最大为去箭头命令 |
| `Description` | oobe FirstLogon | 256 | 最长 8 字符 | 固定中文短句 |

- **旧命令长度（本审计逐字计算）**：1 个新分区 **272**、2 个 **281**、3 个 **290**——超过 259；上次实机报 272，正好对应 1 个新分区。`8986468` 的修复把“把所有分区写进一条 PowerShell”改成“每个分区一条短命令”，每条 225/226 字符，**修复方向与结果正确**；同时 FirstLogonCommands 也改为每分区一条（FirstLogon 的 CommandLine 上限是 1024，旧 272 字符本来不会超，但统一处理无副作用）。✅
- `assert_paths_within_limit`（`src/unattend.rs:858-866`）按**原始 XML 文本**计数；由于 `&`/`<`/`>`/`"`/`'` 被转义后原文更长，这是保守检查；本次实测**原文也全部 ≤259**（守卫 254、补设 236、安全网 175），所以即使按原文也不超。实际 schema 的 259 是**解码后字符串**长度（旧 272 是解码后的命令长度，见 [R46] 的 0x80220005/“Value is invalid”记录与 [R1]）。两种口径都安全。✅
- `Order` 全部从 1 连续递增、不重复：windowsPE 1–6；specialize 1–(1+1+新分区数+1)，最多 13；oobe 1–(新分区数+3+1)，最多 14。远低于任何上限。`CreatePartition`/`ModifyPartition` 的 `Order` 与 `PartitionID` 一致且连续；`DiskID`/`PartitionID` 用小整数，无溢出。✅
- **其他字段**：
  - `ComputerName` 代码限制 ≤15、仅字母数字和连字符、不以连字符开头/结尾、不全数字、与用户名不同（`src/unattend.rs:215-225`），与 Windows 15 字符限制一致。✅
  - 本地用户名：代码限制 20 字符及禁止字符（`src/unattend.rs:207-214`），比 `LocalAccount/Name` 文档的 256 上限保守（Windows 常见 NetBIOS/本地账户实际 20 限制），无 schema 超限问题。✅
  - `Label`：`sanitize_data_label` 去非法字符（含 `" * + , . / : ; < = > ? [ \ ] |`）、丢弃控制字符、`.take(32)`、trim，空则 `Data`（`src/unattend.rs:156-160, 396-397`）。NTFS 卷标上限 32 字符；满足。⚠️ 小边界：32 个 emoji 在 UTF-16 中可占 64 单元，实际可能被 Setup/文件系统截断或拒绝；见 A-15 同类校验缺口，不影响常见中文/ASCII 标签。
  - `TimeZone` 来自 `GetDynamicTimeZoneInformation().TimeZoneKeyName`（`src/diskinfo.rs:315-321`），是当前系统合法时区 ID；无超长/非法值风险。✅
  - `ProductKey` 固定 25 字符；`InputLocale` 固定 9–13 字符；`UILanguage` 来自 WIM `DEFAULT`；`SystemLocale/UserLocale` 来自 UI 四个固定值；`DiskID/PartitionID` 小整数；均无超限。✅
  - `Password`：见 A-15（无长度校验；Windows 实际最长 127 字符）。当前不是 259 类 schema 问题，但应补校验。
  - `Size` 以 MB 计；最大 10TB 磁盘约 10,485,760 MB，远低于常见 32 位上限；无现实溢出风险。✅
- **元素数量**：新分区最多 UEFI 10 / BIOS 2（`max_extra`，`src/unattend.rs:137-140`），对应 `CreatePartition` 最多 13 / 4 个；`RunSynchronousCommand` 最多 13、FirstLogonCommands 最多 14；远低于常见上限（例如 GPT 128 分区、RunSynchronous 数量上限）。✅
- **`Path` 非空**：所有 Path 都非空；`RunSynchronousCommand/Path` 文档要求非空（[R1]）。✅

### 2.4 磁盘配置（DiskConfiguration / CreatePartition / ModifyPartition）

- **UEFI 布局**：`CreatePartition` Order 1 EFI Size 300、Order 2 MSR Size 16、Order 3 Primary Size/Extend；`ModifyPartition` 1 为 FAT32/Label System，2 为仅 `Order+PartitionID`（MSR 无修改），3 为 NTFS/Windows；`InstallTo` DiskID+PartitionID 3。✅
  - **空 MSR ModifyPartition 合法**：微软官方“Configure UEFI/GPT-Based Hard Drive Partitions by Using Windows Setup”示例明确包含一个只有 `Order/PartitionID` 的 MSR `ModifyPartition`，并注释“MSR partition does not need to be modified”（[R9]）；`ModifyPartition` 文档同时说明 MSR/Extended 不能被修改（[R8]）——即“不要对它做修改”，空条目是 no-op，官方示例采用。**不构成 bug**。
  - EFI 300MB 满足 512e（≥100MB）与 4Kn（≥260MB）最小要求；MSR 16MB 是 Windows 10/11 标准大小（[R9] 旧文档的 128MB 是 Win8 时代的示例）；格式化/标签/隐藏均正确。✅
  - `ModifyPartition`/`CreatePartition` 的子元素顺序与官方示例、真实可用样本兼容（见 2.2）。✅
- **BIOS 布局**：Order 1 Primary 500MB（NTFS，Active，无盘符）、Order 2 Primary 系统（NTFS，无 Active）、`InstallTo` PartitionID 2；符合 MBR “System Reserved + Windows”布局与 Active 语义。✅
  - MBR 额外分区上限 2（主分区共 4 个），`max_extra(false)=2`；UEFI 10 个 GPT 基本数据分区不受 4 主分区限制。✅
  - 额外分区 `CreatePartition` Order/`ModifyPartition` PartitionID 为 4.. / 3..，与 `extra_partition_number`（`src/unattend.rs:191-194`）一致。✅
  - 只有最后一个额外分区可以 `Extend`（`validate` 与 `compute_rows` 都检查，`src/unattend.rs:256-260`；`src/app/layout_editor.rs:84-93`）；`Size` 最小值 1024MB；系统分区最小 50GB；可用空间扣除了 EFI+MSR（或 500MB 保留）+ 64MB 尾余量。✅
  - `WillWipeDisk=true` 只出现一次且仅针对 `DiskID`；`DiskConfiguration` 与 `InstallTo` 的 `DiskID` 都是写死的系统盘号；其它硬盘不出现在应答文件里。✅
- **没有 Recovery 分区**：这是 A-1 的主题；Win10 22H2 实机已接受，但 Windows 11 24H2/25H2 Modern Setup 存在高风险（见 4.1）。不属于“schema 非法”，但属于布局完整性/兼容性问题。
- **`WillShowUI=OnError`** 对 DiskConfiguration/OSImage/ProductKey 都是合法值；`AcceptEula=true` 合法；`/IMAGE/INDEX` 的 `MetaData wcm:action="add"` + `Key/Value` 结构正确；`InstallTo` 指向实际系统分区。✅

### 2.5 版本、映像索引、通用密钥

- **通用密钥全部核对正确**（[R42] 及 Microsoft Q&A）：
  - Home `YTMG3-N6DKC-DKB77-7M9GH-8HVX7`；Home Single Language `BT79Q-G7N6G-PGBYW-4YWX6-6F4BT`；Home Country Specific（Home China）`N2434-X9D7W-8PF6X-8DV9T-8TYMD`；Pro `VK7JG-NPHTM-C97JM-9MPGT-3V66T`；Education `YNMGQ-8RYV3-4PGQ3-C8XTP-7CFBY`；Enterprise `NPPR9-FWDCX-D2C8J-H872K-2YT43`。
  - `generic_key_for(image_edition_id)` 对 `CoreSingleLanguage`/`CoreCountrySpecific` 切换到对应密钥，其余走版本默认键；**密钥与“被 `/IMAGE/INDEX` 选中的映像 EDITIONID”一致**（`src/writer.rs:304-310`；`src/unattend.rs:452-461`）。✅
- **`/IMAGE/INDEX`** 来自 `wim::list_images` 解析 `install.wim/.esd/.swm` 的 `<EDITIONID>`；`prepare_unattend` 把匹配映像的 `index` 与 `edition_id` 写入配置；`InstallFrom/MetaData` 使用 `/IMAGE/INDEX`（正确 key）。若 WIM 元数据解析失败，则退化为仅靠 ProductKey 选择版本（日志提示），不会生成错误索引。✅
- **镜像语言**：`wim.rs` 解析 `<DEFAULT>`（`LANGUAGES/DEFAULT`）作为 `image_language`；`prepare_unattend` 记录并用于 `UILanguage/SetupUILanguage`；`UILanguage` 只在已知镜像语言时写入，避免猜测镜像中不存在的语言（`src/unattend.rs:410-431`、`src/writer.rs:311-316`）。这符合“Setup 界面语言必须属于镜像语言”的约束。✅
- **没有 `/IMAGE/INDEX` 时的行为**：ProductKey 通用密钥选版本；对多版本 ISO 也可用；若镜像只有某语言/某特殊版本，可能不匹配（见 A-20 的版本覆盖限制）。✅/⚠️
- **当前系统 EditionID 映射**：`Core/CoreCountrySpecific/CoreSingleLanguage → Home`、`Professional → Pro`、`Education → Education`、`Enterprise → Enterprise`；当前版本默认选中同版本，UI 会对“选不同版本”给出激活警告（`src/app/reinstall.rs:117-118, 397-405`）。**子版本（Home SL / Home China）问题见 A-7**；N/LTSC 等见 A-20。
- **架构**：`prepare_unattend` 按 ISO 的 `efi\boot\bootaa64/bootx64/bootia32` 判定 `Arch`，与原/本机架构校验（x86-on-x64 例外）；`Arch::xml()` 为 amd64/arm64/x86；合法。✅
- **`install.esd`/`install.swm`**：`prepare_unattend` 依次找 `install.wim`、`install.esd`、`install.swm`；`wim::list_images` 通过 wimgapi 读取；拆分后的 `.swm` 索引与原 WIM 一致。注意 `install.swm` 只在没有 wim/esd 时使用；正常拆分场景源 ISO 仍是 `install.wim`，索引来自原 WIM，正确。✅

### 2.6 International-Core-WinPE / International-Core

- `windowsPE` 的 `SetupUILanguage/UILanguage` 只在镜像默认语言已知时写；`UILanguage` 与之一致；`InputLocale`/`SystemLocale`/`UserLocale` 按 UI 选择（`src/unattend.rs:410-431`）。`oobeSystem` 同理（`:493`）。✅
- 四个 UI 选项的 `InputLocale` 映射核对：
  - zh-CN `0804:00000804`（Chinese Simplified - US Keyboard，经典合法 KLID；虽然新版默认输入配置表给的是 IME GUID 对，但 `0804:00000804` 是标准 `LCID:KLID` 形式，广泛用于 unattend）；zh-TW `0404:00000404`；ja-JP `0411:00000411`；ko-KR `0412:00000412`；en-GB `0809:00000809`；en-US `0409:00000409`；zh-HK `0c04:00000409`（zh-HK + US 键盘，公开资料中出现；[R14] 附近的输入配置表与 gist 示例均支持）。✅
- **zh-HK**：映射值 `0c04:00000409` 在多份公开输入法配置示例/恶意样本配置中出现（zh-HK + US 键盘）；微软默认输入配置表中 Hong Kong 行较特殊（“Chinese (Simplified, Hong Kong SAR)”映射到 en-US 0409:00000409，且“Chinese (Traditional, Hong Kong)”的默认输入配置未必是 0c04:00000409，见 [R14] 与 [R55]），因此该值**合法但需按目标 Windows 版本/镜像确认**；且 UI `LANGS` 没有 zh-HK（只有 zh-CN/zh-TW/en-US/ja-JP），所以该分支**不可达**。✅/A-21。
- **`UILanguage` 与镜像语言/区域设置关系**：当前实现把显示语言锁定为镜像默认语言，把区域/输入设为用户选择；这与“单语言镜像不能靠改 UILanguage 变成另一种显示语言”的现实一致，但 UI/README 没有说清楚（A-13）。跨语言选择时，`InputLocale` 对应的 IME/键盘布局在该镜像中未必存在（例如 en-US 镜像选 zh-CN 输入法），`SystemLocale` 也可能缺少相应资源；需实机确认。⚠️ 需实机验证。
- **`HideOnlineAccountScreens` / `HideWirelessSetupInOOBE`** 是合法的 oobeSystem OOBE 设置（[R11][R12]）；2026 年关于 26H2 的 Microsoft Q&A 仍描述“Autounattend 中的 HideOnlineAccountScreens + LocalAccount 会让 Setup 跳过消费者网络/MSA 界面”（[R31]）；`HideLocalAccountScreen` 仅 Server（[R13]）且 RBoot 不需要（因为创建了 LocalAccount）。✅（Win11 实机仍待验证，见 A-10/A-11）

### 2.7 守卫脚本（`guard_script` / `guard_launcher` / 令牌）

**结构与实机/模拟验证：**

- 守卫脚本纯 ASCII、CRLF；只依赖 cmd 内置 + `reg`/`diskpart`/`wpeutil`/`ping`（后二者有降级）；不依赖 `findstr`（Win10 安装 WinPE 实机确认无 findstr，[c6bc839]）。✅
- **本次 mock 实验**（宿主 cmd + EXE mock 的 `reg`/`diskpart`/`wpeutil`/`ping`，未用真实磁盘）结果：
  - 正常：Disk ID 匹配 + Type SATA + firmware 0x2 → `exit 0`、`armed.flag` 消失、`fired.flag` 出现、日志 `disk id match=1` / `all checks passed` / `token consumed`。
  - 错 ID：`Dialog ID` 不匹配 → STOP、`armed` 保留、`fired` 不存在、退出 1。
  - USB：Type USB → STOP、`armed` 保留。
  - 固件不符：firmware 0x1 vs UEFI 0x2 → STOP（`The boot mode … (0x1) does not match … (0x2)`）。
  - 固件未知：无 `PEFirmwareType` 行 → `WARNING: boot mode unknown, continuing` → 通过。
  - 令牌缺失：`armed` 不存在 → `:stale` STOP，不碰磁盘。
  - **MBR 大小写**：`Disk ID: 1a2b3c4d` vs 记录 `1A2B3C4D` → 通过；直接实验确认 cmd 的环境变量子串替换 `%VAR:str=repl%` **大小写不敏感**（`if` 等值比较才区分大小写），所以 c6bc839 从 `findstr /i` 换成纯批处理后**没有引入大小写回归**。✅
- **解析逻辑**：
  - `reg query` → `for /f "usebackq tokens=1,2,3"` 取 `PEFirmwareType` 的 `%%c`；实测 reg 输出格式（`PEFirmwareType    REG_DWORD    0x2`）可正确解析。`0x%RB_FW%` 比较 `0x2`/`0x1`；未知值只警告。✅（Win11 实机未验）
  - `diskpart /s` 的 `uniqueid disk` 输出用子串匹配；不依赖 locallization/键名；GPT GUID 在 Win10 实机通过；MBR 的 `uniqueid disk` 格式/前导零未实机验证（A-22）。✅/⚠️
  - `detail disk` 的 `Type   : USB` 用 `tokens=1,* delims=:` + 去空格 + `/i` 比较；值“USB”通常不本地化；模拟通过。`RB_TYPEFOUND` 只写日志、不参与判定（死变量，见次要观察）。✅
  - 失败原因/诊断：失败时追加 `list disk` 到日志，提示窗口显示 `RB_MSG`；日志在 U 盘 `rboot\guard.log`。✅
- **令牌与失败保持**：
  - `armed.flag` 缺失 → `:stale`；固件已知不符 → `:fwbad`；ID/USB 不符 → `:bad`；所有失败分支都打印提示、`call :sleep 60`、`wpeutil shutdown`，然后 `:hold` 无限 `call :sleep 30`；`pe_hold` 默认 true（`src/unattend.rs:180-182, 793-813`）。**Win10 实机日志显示失败时确实关机且未改数据**（`fb945cf`/`5712fda`/`c6bc839`）。✅
  - 成功路径先可见提示、再 `call :sleep 10`、最后才 `ren armed→fired`；改名失败（例如目标 `fired.flag` 已存在/只读）→ `:bad`，不会放行。✅
  - `fired.flag` 写入前由 `write_unattend` 删除（`src/writer.rs:338`），避免“已使用”残留导致无法上膛。✅
- **实机验证范围**：守卫当前逻辑（c6bc839 之后；8986468 未改守卫）在 Win10 22H2 实机上放行并走到 specialize；之前的失败路径也验证过关机/未改数据。**Win11 24H2/25H2 的 WinPE 行为未验证**（A-11）。✅/⚠️
- **启动器（`guard_launcher`）**：
  - 长度 229 解码/254 原文；`cmd.exe /v:on /c "set RBG=&(for %d in (C..Z 除 X) do if exist %d:\rboot\guard.cmd set RBG=…&if defined RBG (call !RBG!) else (wpeutil shutdown & ping -n 3600 …))"`。在 `cmd /c` 命令行环境用 `%d` 是**正确**的（宿主实测：`for %d` 输出 a/b；`for %%d` 报 `%%d was unexpected`；`%%d` 只在 batch 文件里用）。用 `subst W:` 模拟 U 盘后实测启动器：找到 `W:\rboot\guard.cmd` 并 `call`，`exit 0`；未映射的盘跳过；X 被排除（防 WinPE RAM 盘）。✅
  - `!RBG!` 延迟展开、`call` 带完整路径、无嵌套引号（Path 内只有一对引号，`&`/`(` 触发 `cmd /c` 去外层引号规则——实测 `cmd /c "echo first & echo second"`、嵌套引号 `if exist … echo "…"` 均按预期工作）。✅
  - 找不到 guard → `wpeutil shutdown & ping -n 3600`；`wpeutil shutdown` 在 Win10 WinPE 实机可用；但该分支只有 1 小时兜底，且不检查 `call` 后的令牌消耗（A-6/A-16）。⚠️
- **安全网删除**：`cmd.exe /c "for %d in (C..Z) do if exist %d:\autounattend.xml if exist %d:\rboot\guard.cmd del /f /q %d:\autounattend.xml"`，165 字符；在 specialize（SYSTEM）执行；只删“根目录同时有 `rboot\guard.cmd`”的盘上的 `autounattend.xml`。对已插入并分配盘符的 U 盘有效；不会碰没有 `rboot\guard.cmd` 的普通磁盘根目录；不删 `.rboot-bak`；不删 Panther（A-2）。命令是 `cmd /c` 命令行，`%d` 正确；无 `&`/括号问题（实测同类结构）。✅/⚠️

### 2.8 `$OEM$`、SetupComplete.cmd、blank.ico、外观逻辑

- **路径正确**：`sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd`（`src/unattend.rs:535`）在安装介质上对应 `%WINDIR%\Setup\Scripts\SetupComplete.cmd`；`$OEM$\$$` 映射到 `%WINDIR%`（[R16]），`sources\$OEM$` 是安装介质的标准位置（[R15] 与 Windows Setup 文档；Microsoft Q&A 也明确 `$OEM$\$$\Setup\Scripts\SetupComplete.cmd`）。✅
- **执行时机/权限**：Setup 在安装完成、登录屏出现前以 SYSTEM 权限查找并运行 `%WINDIR%\Setup\Scripts\SetupComplete.cmd`（[R15]）；不检查退出码；不应在其中重启。RBoot 片段不重启，只写注册表/加载 NTUSER.DAT，符合约束。✅
- **Windows 11 24H2 上**：公开的 2024/2025 测试（中文论坛“SetupComplete.cmd运行时机测试”，覆盖 Win10 1703/1909/22H2 与 **Win11 24H2**）称脚本在 OOBE 开始时执行；**使用 OEM 密钥时不会执行**；[R19] 也确认 OEM product key 会禁用 SetupComplete.cmd。RBoot 使用通用（Retail）密钥，通常不会触发 OEM 禁用；但若固件/OEM 介质导致使用 OEM key，则 SetupComplete 被跳过。⚠️ 需实机验证（Win11 + 实际密钥渠道）。
- **`$OEM$` 在 24H2 Modern Setup 的复制**：标准机制应在；但本项目未在 Win11 验证，且 Modern Setup 行为有变化报告。若 `$OEM$` 未被复制，SetupComplete 不会存在，`blank.ico` 也不会到 `%WINDIR%`；此时 FirstLogon 的箭头命令会 `if exist blank.ico` 跳过，扩展名/隐藏文件只对当前用户生效。⚠️ 需实机验证（A-19/A-11）。
- **`blank.ico`**：纯代码构造的多尺寸（16/24/32/48/64）32bpp 透明 ICO，带 AND mask；单元测试检查头/偏移/全零像素；结构合法。`$OEM$\$$\blank.ico` 映射到 `%WINDIR%\blank.ico`，正确。✅
- **Shell Icons 29 + 清除图标缓存**：`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Shell Icons` 值 29 指向 `%WINDIR%\blank.ico,0`；这是长期公开的“去快捷方式箭头”方法；Win11 24H2 仍常见使用，但本项目未在 Win11 验证。⚠️ 需实机验证。
- **`HideFileExt=0` / `Hidden=1`**：写入 Default 用户与现有用户的 NTUSER.DAT（SetupComplete），以及当前 HKCU（FirstLogon）；键/值路径正确（`Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`）。✅
- **合并逻辑**：
  - `merge_setup_complete` 删除旧的 `RBOOT-BEGIN..RBOOT-END` 块，把新块放最前（避免用户脚本的 `exit` 让我们不执行）；保留用户内容；幂等（单测验证）；关闭选项且无用户内容时删除文件（仅当剩下空/`@echo off`）。✅
  - `write_oem_tweaks` 读已有文件：必须是 UTF-8/ASCII，否则报错（避免破坏）；不完整标记报错；缺失时创建目录；`blank.ico` 只在 `hide_shortcut_arrow` 时写，关闭时仅删除与自身生成内容完全相同的文件。✅
  - 边界：UTF-8 BOM 会把 BOM 插到我们块之后（cmd 可能把 `ï»¿@echo` 当命令）；只含 `@echo off` 的用户文件可能被删除；用户已有的 `blank.ico` 会被覆盖；非 UTF-8 会使整个任务失败并留下已上膛 U 盘（A-9/A-19）。⚠️
- **Explorer 重启**：FirstLogon 用 `taskkill /f /im explorer.exe & del /a /f /q %localappdata%\IconCache.db %localappdata%\Microsoft\Windows\Explorer\iconcache*`；注释称“Windows 会自动重新拉起 Shell，不手动 start，避免提升权限的资源管理器”。`AutoRestartShell` 默认为 1 时通常会自动重启 explorer，但 `taskkill /f` 后是否必然重启、以及在 FirstLogon（桌面尚未完全起来）时机是否安全，需实机验证；若未重启，用户可能看到空桌面直到重启。⚠️ 需实机验证（A-19 关联）。

### 2.9 提交 8986468 的修复复核

- **问题确认**：旧单条 PowerShell 命令 1 个新分区 = 272 字符（2 个 281、3 个 290），超过 `RunSynchronousCommand/Path` 的 259 上限；旧代码注释/提交与 openQA 的实测记录（Path 超限 → `setuperr.log` 的 `Value is invalid`/`0x80220005`）一致（[R1][R46]），与上次实机“windowsPE 通过、specialize 拒绝”一致。**不是** XML 转义/格式问题，是值长度问题。
- **修复正确性**：
  - 新命令：`powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "try { Get-Partition -DiskNumber (Get-Partition -DriveLetter C).DiskNumber -PartitionNumber {n} | Set-Partition -NewDriveLetter {L} -ErrorAction Stop } catch { }; exit 0"`，每条 225（1 位分区号）/226（2 位），**远低于 259**；按分区号逐条设置，语义与原汇总命令等价，且把失败隔离到单个分区；`-ErrorAction Stop` + `catch {}` + `exit 0` 保证“失败不影响安装”。
  - 同时更新了 `wants_first_logon`、`first_logon_commands`、`custom_size`/`bios` 测试，并新增 `every_letter_fix_command_fits_the_schema_path_limit`（10 个分区，断言 20 条命令、全部 Path ≤259）。✅
  - **同类超长字段复查**：见 2.3 表；当前所有 `Path`/`CommandLine`/`Description` 均未超限；最大的是守卫启动器（229 解码/254 原文）与盘符补设（226），均有余量。**没有发现其他会超 259/1024/256 的用户可控字段**（密码见 A-15；非 259 问题）。
  - **注意 1**：修复后没有实机重跑；单元测试只验证长度/字符串，不验证 PowerShell 在 specialize 的运行时行为。首次 Win11/新配置实机时，应重点看 `C:\Windows\Panther\setupact.log/setuperr.log` 是否还有 `RunSynchronousCommand`/`Value is invalid`。
  - **注意 2**：`Set-Partition` 在 specialize 的可用性、目标盘符被占用/交换/分区号偏移时的行为、以及多次 PowerShell 启动的性能/超时未见实机验证（A-12）。
  - **注意 3**：旧 272 字符命令在 FirstLogonCommands 中并不超 1024；所以它只会在 specialize 被拒。把 FirstLogon 一并拆分是合理的一致性改进，不是 bug 修复的必要条件。

---

## 3. 已确认 bug（详细）

> 定级：High = 明确路径可造成数据丢失/严重功能失效/安全影响；Medium = 功能失败、激活失败、安全边界或高影响条件；Low = 边缘/健壮性/文档。跨领域 H-1/M-4 沿用 `06-reboot-hijack.md` 的级别。

### 3.1 A-2 · 明文密码清理与“新系统会删除”的声明不成立（High，安全/文档）

**现象/代码路径**

- `autounattend.xml` 中密码以 `PlainText=true` 写入两处：`LocalAccount/Password`（`src/unattend.rs:502-508`）与 `AutoLogon/Password`（`:509-515`）。`xml_escape` 只做 XML 转义，不是加密。
- 安全网（specialize）只做：
  `for %d in (C..Z) do if exist %d:\autounattend.xml if exist %d:\rboot\guard.cmd del /f /q %d:\autounattend.xml`（`src/unattend.rs:483-487`）。
  - 若安装时 U 盘仍在机上且有盘符，`%d:\rboot\guard.cmd` 存在 → 删除 U 盘根的 `autounattend.xml`。此时“U 盘上的明文”确实被清掉。
  - 若用户在安装完成后/重启前拔掉了 U 盘（常见），或 U 盘在 specialize 时没有盘符，**U 盘根的 `autounattend.xml` 仍然保留明文密码**；安全网无法触及已拔出的盘。
  - `autounattend.xml.rboot-bak`（已有 U 盘注入时的旧应答文件备份，`src/writer.rs:577-583`）**不在删除范围**；如果旧文件是 RBoot 之前生成的，可能也含明文密码。
  - **`C:\Windows\Panther\` 下的缓存副本从未清理**。Windows Setup 会把应答文件缓存到 `%WINDIR%\Panther`（[R17] 明确要求交付前删除）；24H2 上 `C:\Windows\Panther\unattend.xml` 与 `unattend-original.xml` 在安装后仍存在，且 `unattend-original.xml` 可能含明文本地管理员密码（[R20]；[R21] 的 ACL 观察也指出该路径可被 Users 读取，未收紧）。Microsoft 的 VMM 文档甚至专门说明“安装失败时可能不会删除临时 unattend.xml，建议手动删除”（[R17] 附近）。而 `AutoLogon` 文档虽说凭据在 Setup 完成后会从应答文件删除（[R5]），但 `LocalAccount/Password` 与原文件副本并不受此保证；24H2 的 `unattend-original.xml` 报告直接反证“全部清除”的假设。
- 因此，UI 文案“安装进入新系统后该文件会被自动删除，以防再次清盘并清除明文密码”（`src/app/reinstall.rs:424-429`）、README 的“改名为 `.done` / 密码明文”（`README.md:26,107`）与指南“应答文件在 U 盘已被删除（含明文密码）”（`docs/REINSTALL_GUIDE.md:43`）**都只描述了理想情况**。
- 另：即使 U 盘上的 `autounattend.xml` 被删，U 盘上的 `rboot\fired.flag` 仍可阻止再次清盘（守卫会 `:stale`），所以“防再次清盘”有令牌兜底；**但“清除明文密码”不成立**。

**影响**

- 新系统上任何能读 `C:\Windows\Panther\` 的本地用户（按 24H2 报告，可能包括普通用户）可读到本地管理员密码（若该机器密码被复用，风险扩散）。
- U 盘若被拔走/借出，明文密码随 U 盘保留；`.rboot-bak` 也可能残留。
- 用户/企业会基于“已被自动清除”的声明而放松后续清理。

**修复建议**

1. 在 `FirstLogonCommands` 的最后增加（在 oobeSystem 已处理完之后）删除 `C:\Windows\Panther\unattend*.xml`、`C:\Windows\Panther\Unattend\*.xml`、`C:\Windows\Panther\UnattendGC\*` 中相关应答文件（先确认当前 oobeSystem 已处理完；**不要**在 specialize 删除，因为 oobeSystem 还需要它，且 [R17] 有明确警告）。同时修正 ACL/日志。
2. 不要依赖“U 盘在 specialize 时仍插着”。要么在 UI/指南明确“完成后请格式化/销毁 U 盘”，要么默认要求重启前**不要拔 U 盘**，让安全网删掉；更好的是在 Microsoft 账号/密码策略上避免复用此密码。
3. 清理 `.rboot-bak`（或在注入时直接覆盖而不是保留？保留备份有用户价值，但应告知其含旧明文；可在新系统第一次登录时如果 U 盘在机上连 `.rboot-bak` 一并删除）。
4. 修正所有“自动清除明文密码”的文案；README 应明确 Panther 缓存与 U 盘条件。
5. 可选：用 `PlainText=false` + base64（仅防肉眼 grep，不是加密）仍不解决 Panther 问题；根本是“不要留文件 + 不要复用密码”。更好的产品方案是默认不设置密码（让用户在 OOBE 自设）或使用一次性随机密码并在首次登录强制修改；但会牺牲自动化。

**置信度**：高（代码路径 + 24H2 实机报告 + Microsoft 文档）。**无法验证项**：本机没有 24H2 实机，无法确认本项目新装系统上 Panther 文件的实际 ACL/是否含密码；需在 Win11 24H2/25H2 与 Win10 22H2 各做一次实机检查（`dir C:\Windows\Panther\unattend*`、`icacls`、查看内容）。

### 3.2 A-3 / A-4 · H-1 / M-4：令牌生命周期与“已上膛 U 盘”（High / Medium，跨领域；详见 `06-reboot-hijack.md`）

本报告从守卫/应答文件角度确认：

- H-1 链路成立；`armed.flag` 在写 U 盘时生成（`src/writer.rs:337-340`），守卫只认它（`src/unattend.rs:733`）；取消/外部中止不触碰它；BootNext 残留 + armed 残留 → 下次引导 USB → 守卫通过 → 清盘。**成立**。
- M-4：应用内取消只清 NVRAM（`src/app/reinstall.rs:932-945` → `reboot::disarm`），不删 `armed.flag`；之后手动启动该 U 盘仍会清盘。**成立**。
- 守卫侧的“commit 哨兵”方案与现有结构一致（详见 0.2）；**关键实现要求**：必须在真正提交关机时写、守卫要求 armed+commit、取消/失败撤 armed、启动清理 disarm U 盘、文档不要推荐 `shutdown /a`。若只把 commit 写成“倒计时开始时写”，无法修复 H-1。
- 守卫倒计时内关机（A-17）是第三个分支：令牌未消耗，U 盘仍 armed；应把令牌消耗移到倒计时之前，或把“中止”也视为需要重新上膛。
- 倒计时实际 20s/120s 已证实（A-8），但不改变 H-1 的结论。

**建议**：按 0.2 实施；在 `docs/audit/06-reboot-hijack.md` 的 H-1/M-4 修复中把守卫/写入器作为一个整体方案，避免只改 NVRAM 一侧。

### 3.3 A-5 · 空密码 + AutoLogon 不能自动登录（Medium）

**代码/行为**

- UI 字段“密码（可留空）”（`src/app/reinstall.rs:410`）；`cfg.password` 直接来自输入（`:738`）；`validate()` 不检查密码。
- 空密码时：
  - `LocalAccount` 不写 `<Password>`（`src/unattend.rs:502-508`），创建无密码账户；
  - `AutoLogon` 写 `Enabled=true, LogonCount=1, Username=...`，但 `al_pass` 为空，**不写 `<Password>`**（`:509-516`）。
- Windows 自动登录机制不支持空密码：多个公开资料称“空密码/无密码账户会静默破坏自动登录”；`unattend.xml` 中 `AutoLogon` 配置了无密码账户时系统会停在登录屏而不会自动登录（[R33]）；Broadcom 文档明确“密码为空且 autoLogon 开启时失败”（[R34]）；Atera 也指出“无密码账户会静默破坏自动登录”（[R35]）。AutoLogon 文档本身强调 `LogonCount` 必须指定、`Password` 可选（[R5]），但未保证空密码可用。
- 后果：用户点击“重启并重装”后，机器完成安装/OOBE 后停在登录屏，不会自动到桌面；`FirstLogonCommands` 不会在自动登录时立即执行（用户手动输入空密码登录后通常会执行，但“全自动”失效）；letter-fix 的 FirstLogon 重试、HKCU 外观、explorer 刷新等要等手动登录。若同时 OOBE 未跳过，用户还要先过 OOBE。
- 另一个安全问题：无密码的 Administrators 账户本身是弱安全配置（空密码管理员）。UI 并未警示。

**修复建议**

- 最简单：要求密码非空才能启用 AutoLogon；若用户坚持空密码，则不生成 `AutoLogon`/`LogonCount`，并明确提示“首次需手动登录、FirstLogon 命令不会自动立即执行”；或生成一个随机一次性密码并在 FirstLogon 中要求修改/显示给用户（避免复用）。
- 在 UI 上把“密码（可留空）”改为“密码（留空 = 无密码，无法自动登录到桌面）”并在 `validate()` 中提示/拒绝空密码 + 对外观/盘符补设承诺的“全自动”降级说明。
- 机器可读验证：在 Win10 22H2 + Win11 24H2/25H2 实机各做一次空密码 AutoLogon 测试，确认是否真的停在登录屏（当前证据为文档/社区，虽高置信但非本项目实机）。

### 3.4 A-6 · 启动器不校验守卫是否真正消耗令牌（Medium，条件触发，安全）

**代码**

`src/unattend.rs:307-311` 的启动器只做：

```
set RBG=&(for %d in (C..Z) do if exist %d:\rboot\guard.cmd set RBG=%d:\rboot\guard.cmd)
&if defined RBG (call !RBG!) else (wpeutil shutdown & ping -n 3600 127.0.0.1 >nul)
```

`call` 返回后**没有检查** `armed.flag` 是否仍在 / `fired.flag` 是否已生成 / 退出码。随后 Setup 继续执行 `DiskConfiguration`。

**本次实验（宿主模拟）**：将 `W:`（subst）下的 `rboot\guard.cmd` 设为 `rem empty/broken guard`，保留 `rboot\armed.flag`，运行真实启动器命令：`exit=0`、`armed_still=True`、`fired=False`。也就是说，**空/损坏/被替换/提前退出的 guard 会让 Setup 在没有完成守卫的情况下继续清盘**。

**触发条件与影响**

- U 盘文件系统损坏/写入不完整；用户/第三方修改了 `guard.cmd`；未来升级脚本时引入语法错误（cmd 的语法错误或 `goto` 到不存在标签常以非零/0 退出，但不一定改变令牌）；杀毒软件隔离/替换文件；`fs::write` 部分失败但未报错（较少）。
- 后果：本应 fail-closed 的守卫变成 fail-open；`WillWipeDisk=true` 会清掉目标盘；若 U 盘还残留旧应答文件/令牌，风险更大。
- 生产版守卫在失败路径会无限 `:hold`，所以“正常生成的 guard 正常运行”不会出现此问题；这是**条件触发的安全缺口**，但修复成本很低。

**修复建议**

- 启动器在 `call !RBG!` 后检查令牌：`set RBGTOK=!RBG:guard.cmd=armed.flag!`，`if exist !RBGTOK!` 则视为守卫未放行 → `wpeutil shutdown` 并无限 hold（或重复同一停机命令）。
- 更好：守卫在真正放行前写 `fired.flag`，启动器检查 `fired.flag` 存在且 `armed.flag` 不存在；并检查退出码（虽然当前成功/失败路径分别 exit 0/1，但失败路径不会返回）。
- 守卫脚本本身增加启动自检（例如先 `if not exist` 关键工具则走 :bad；虽然当前找不到工具也会走到 `if not exist rb_a.out` → :bad，但语法错误无法自检）；给 `guard.cmd` 计算/记录哈希并在启动器核对可防止篡改（可选）。
- 与 H-1 的 commit 方案合并：启动器同时要求 `commit` 消耗/`armed` 消失。

### 3.5 A-7 · Home 子版本（Core/CoreSingleLanguage/CoreCountrySpecific）选择与激活（Medium）

**代码**

- `Edition::Home.edition_ids()` 顺序是 `["Core", "CoreCountrySpecific", "CoreSingleLanguage"]`（`src/unattend.rs:57-64`）。
- `prepare_unattend` 选择逻辑：`wanted.iter().find_map(|id| images.iter().find(|i| i.edition_id.eq_ignore_ascii_case(id)))`（`src/writer.rs:304-310`）——**按该固定顺序选第一个存在的映像**，不参考当前系统 EditionID。
- UI 默认选中当前 EditionID 对应的“大版本”（`CoreSingleLanguage`/`CoreCountrySpecific` 都映射为 Home，`src/app/reinstall.rs:117-118`）；激活提示只比较 `Edition`（`same = Edition::from_edition_id(cur) == Some(Edition::ALL[idx])`，`:398`），因此对 `CoreSingleLanguage`/`CoreCountrySpecific` 会显示“与所选一致，联网后通常可自动激活”（`:400`）。
- **矛盾**：消费版中文 ISO 同时包含 Home（`Core`）与 Home Single Language（`CoreSingleLanguage`）（[R39] 等；部分中文 ISO 还含 Home China `CoreCountrySpecific`）；只要 ISO 同时有 `Core`，就会选 `Core`，而不是当前系统的单语言/中国版。`generic_key_for` 的 `CoreSingleLanguage`/`CoreCountrySpecific` 分支因此只在“ISO 没有 Core”时才会被用到。
- 公开的 Microsoft Q&A 表明：Home Single Language 与 Home 是独立 SKU，单语言许可证不能激活普通 Home（[R36][R38]）；Home China（CoreCountrySpecific）与 Home 也是独立 SKU，许可证不通用（[R37]）。也有说法称 Home/Home SL 可通用，但更多官方回答强调“安装版本必须与许可证匹配”（[R38][R39]）；至少存在高置信度激活风险。
- 另外，若 ISO 上同时有 `Professional` 与 `ProfessionalN`，Pro 选 `Professional` 正确；但 `ProfessionalSingleLanguage`（专业单语言版）不在支持列表，用户无从选择，当前 `from_edition_id` 会返回 None → 默认 Pro；在含 `ProfessionalSingleLanguage` 的 ISO 上选 Pro 会选 `Professional`，可能同样不激活（A-20）。

**影响**

- 家庭单语言版/家庭中文版 OEM 机器（尤其是中国区笔记本）选择“家庭版”重装后，可能装上 `Core`，联网后**不能自动激活**；UI 的“通常可自动激活”承诺不成立。对专门面向中文用户的 RBoot 来说影响面很大。
- 用户可能不知道可以选择子版本；工具也没有暴露子版本选择。

**修复建议**

- 给 `UnattendConfig` 增加 `preferred_edition_id: Option<String>`（来自当前系统 `current_edition`），`prepare_unattend` 在 `wanted` 列表中优先匹配 `preferred_edition_id`（如果它属于所选大版本），否则再按现有顺序；或让用户显式选择 Home 子版本。
- UI 激活提示按 **EditionID** 比较，而不是大版本；若当前为 `CoreSingleLanguage`/`CoreCountrySpecific` 而 ISO/选择会是 `Core`，应给出明确警告“该 ISO 没有匹配您许可证的家庭版子版本，重装后可能无法自动激活”，并在镜像版本列表中显示实际 EDITIONID。
- 如果 ISO 不包含当前子版本，考虑在 Home 选择下提供“仅使用固件 Key/不指定 ProductKey”模式，让 Setup 依赖固件 key 选择正确的 OEM 版本（注意：当前代码强制写通用密钥 + `/IMAGE/INDEX`，会覆盖固件 key 的自动选择；[R39] 也表明不指定 key 时 Setup 会从 BIOS 取 key 安装 Home SL）。这需要实机验证。
- 把 `ProfessionalSingleLanguage`/N 版本加入映射或明确不支持。

### 3.6 A-8 · 倒计时 20s/120s（Low-Medium）

见 0.2 第（3）点。代码/模拟证据充分；修复建议：只保留一条等待；让可见提示覆盖完整等待；失败提示文案与实际时长一致；指南同步。

### 3.7 A-9 · 外观步骤失败后 U 盘已上膛（Medium，条件触发）

- `write_unattend`（`src/writer.rs:331-346`）依次：写 `autounattend.xml` → 写 `guard.cmd` → 删除 `fired.flag` → 写 `armed.flag` → 日志 → `write_oem_tweaks`。若 `write_oem_tweaks` 返回 Err（例如已有 `SetupComplete.cmd` 不是 UTF-8/ASCII，`src/writer.rs:354-361`；或目录/权限/磁盘满导致 blank.ico 写失败），`run_inner()` 失败并可能弹出“制作失败”，但 U 盘已经有完整应答文件 + 守卫 + 已上膛的 `armed.flag`。
- 用户看到失败后可能重试或直接重启；若直接重启/引导，守卫会通过并按应答文件清盘，尽管工具报告失败。
- 对 `inject_inner`（已有 U 盘）同样：旧 `autounattend.xml` 已被改名 `.rboot-bak`，新文件与 token 已写，OEM 步骤失败后返回 Err。
- 修复建议：
  1. 把 `write_oem_tweaks` 移到写 `armed.flag` 之前；或在任何错误路径上删除/改名 `armed.flag`（并回到原来的 fired 状态）后再返回错误；或把 OEM 外观失败降级为 warning（不影响重装），不返回失败。
  2. 写入成功后做一次回读校验（至少 `autounattend.xml`/`guard.cmd`/`armed.flag` 存在），失败则不保留 token。
  3. 失败时在 UI 明确“U 盘上的应答文件已写入，但外观设置失败；未上膛/已撤销令牌”，并给出重新写入按钮。
- 与 A-2/U-19 的“非 UTF-8 SetupComplete 导致失败”是同一触发条件；建议同时改进为“保留原文件不合并，报告跳过外观，而不是让整个任务失败”。

### 3.8 A-15 · 密码长度/控制字符校验缺口（Low）

- `xml_escape`（`src/unattend.rs:276-291`）丢弃 `< 0x20` 且非 tab/LF/CR 的控制字符；若密码含这些字符（单行输入框通常不产生，但粘贴/程序化配置可能），**写入 XML 的密码与用户输入不一致**，自动登录/后续登录失败，且用户不知道。
- Windows 密码技术上最长 127 字符（登录对话框限制；[R18]）；`cfg.password` 无长度检查，UI 无限制；超过 127 字符时账户创建/自动登录可能异常（`PlainText=true` 原样写入；SAM 可存 256 UTF-16 但登录对话框 127）。至少应限制到 127 并提示。
- `validate()` 只校验用户名/计算机名/DiskID/分区方案（`src/unattend.rs:204-273`），没有校验密码、时区、标签的字节/字符边界（标签 32 已做）。
- 修复建议：`validate()` 增加密码长度上限（如 ≤127），拒绝或提示控制字符（或明确报错而不是静默丢弃）；UI 增加 max length。对 `xml_escape` 丢弃控制字符的行为可保留，但应在密码路径显式报错而不是静默改变；或对密码做单独校验。
- 同时：空密码问题见 A-5。

### 3.9 A-14 · 文档/实现不一致（Low-Medium，文档类）

| 文档说法 | 实际 | 位置 |
|---|---|---|
| README：新分区盘符“在安装阶段通过 `<Letter>` 设置” | 代码刻意不在安装阶段设 `<Letter>`（测试断言无 `<Letter>`）；只写“先不设、进系统后 PowerShell 按分区号补设” | `README.md:23` vs `src/unattend.rs:477-482`、`:881` |
| README：specialize 把根 `autounattend.xml` “改名为 `.done`” | 实际是 `del /f /q`，且仅在 `%d:\rboot\guard.cmd` 存在时 | `README.md:26` vs `src/unattend.rs:483-487` |
| README：守卫失败“提示后 `wpeutil reboot` 回到原系统”；`unattend.rs` 模块注释也用“重启” | 默认 `pe_reboot_cmd = "wpeutil shutdown"`；失败后关机 + `:hold`（`pe_hold=true`），不会返回原系统 | `README.md:25`、`src/unattend.rs:6-8, 180-182, 807-812` |
| README：跳过 Win11 检查（列出 TPM/Secure Boot/内存/CPU） | 代码还写了 `BypassStorageCheck`（五項） | `README.md:21` vs `src/unattend.rs:440-443` |
| README/UI/指南：“安装进入新系统后 autounattend.xml 会被自动删除并清除明文密码” | 条件删除；Panther 缓存与 `.rboot-bak` 不清理（A-2）；README 自身写的是“改名为 `.done`”（也不是加密/彻底清除） | `README.md:26,107`、`src/app/reinstall.rs:424-429`、`docs/REINSTALL_GUIDE.md:43` |
| 指南：取消重启可用 `shutdown /a`，下次启动 RBoot 自动清理 | NVRAM 清理存在但不撤 U 盘令牌；`shutdown /a` 后普通重启会进 U 盘（H-1）；下次 RBoot 也只清 NVRAM（M-4） | `docs/REINSTALL_GUIDE.md:45` vs `src/app/reinstall.rs:932-945`、`src/reboot.rs:225-252` |
| 指南：WinPE 阶段“无法在开发机上自动化验证” | 已有多次实机 WinPE 运行（到 specialize），但未完整；且本机无 Win11 ISO | `docs/REINSTALL_GUIDE.md:49` |
| 指南：守卫失败后“重新写入应答文件后再试”/“磁盘编号不符时改用手动选盘安装” | 若是 WinPE 磁盘编号/ID 不一致，重新写入仍是同一编号/ID，重试会再次失败；手动选盘仍需解决守卫/应答文件，应说明改用手动安装介质或按 guard.log 处理 | `docs/REINSTALL_GUIDE.md:42` vs `src/unattend.rs:746-758` |
| 指南：“10 秒清盘倒计时” | 实际约 20 秒（A-8） | `docs/REINSTALL_GUIDE.md:21` vs `src/unattend.rs:786-787` |
| `src/unattend.rs` 模块注释：“不一致 → 提示后重启回到原系统”“找不到守卫脚本同样视为不安全并重启” | 实际关机 + hold | `src/unattend.rs:6-8` vs `:180-182, 793-813` |

**修复建议**：统一以代码为准修订 README/指南/模块注释；其中 A-2/A-3/A-8/A-14 的文档修正应优先于功能修复，避免用户按错误说明操作。与 `08-platform-build-docs.md` 的文档审计合并处理。

### 3.10 A-19 · 合并/写入边界（Low）

- 既有 `SetupComplete.cmd` 含 UTF-8 BOM：`String` 保留 U+FEFF；若原文件以 `@echo off` 开头，`rest.trim_start().to_ascii_lowercase().starts_with("@echo off")` 因 BOM 而 false，导致 BOM 被夹在我们块之后（`merge_setup_complete` `src/unattend.rs:588-623`）；cmd 可能把 `ï»¿@echo` 当命令。建议用 `trim_start_matches('\u{feff}')` 或按字节处理 BOM，并保留原 BOM 只放在文件最前。
- 只含 `@echo off` 的用户文件：关闭外观选项时 `rest_trim.is_empty() || eq_ignore_ascii_case("@echo off")` → 返回 None → 删除该文件（`:608`）。若用户原本就有一个只含 `@echo off` 的文件，会被删；虽然内容几乎无价值，但应仅删除“我们创建的”文件或确认是空文件。
- 覆盖用户已有 `blank.ico`：`fs::write(&ico, blank_icon())`（`src/writer.rs:379-383`）不检查来源；若已有同名用户文件会被覆盖。可先比较或备份。
- 非 UTF-8/非 ASCII 的既有 `SetupComplete.cmd` 直接报错中止（`src/writer.rs:354-361`）——保护了用户文件，但会触发 A-9 的“失败但已上膛”问题；应改为 warning 或先写 token 后置。
- SetupComplete 被 OEM key 禁用时（[R19]），`show_ext_hidden` 的 Default/所有用户生效、`blank.ico` 的 Shell Icons 设置只能靠 FirstLogon 的当前用户兜底；`hide_shortcut_arrow` 若 `$OEM$` 未复制/blank.ico 不存在则不会生效。产品文案“对所有用户生效”在 OEM key 情况下不成立（A-18 附近）。

---

## 4. 风险/兼容性问题（含需实机验证）

### 4.1 A-1 · 没有 Recovery/WinRE 分区：Windows 11 24H2/25H2 的高风险

**代码事实**

- `disk_configuration`（`src/unattend.rs:370-404`）在 UEFI 下只创建 EFI+MSR+系统（+额外数据），BIOS 下只有系统保留+系统（+额外数据）；**没有 Recovery 分区，也没有 `TypeID` 为 `de94bba4-06d1-4d40-a16a-bfd50179d6ac` 的分区**。
- 即使“系统分区占满整盘”或“最后一个额外分区占满剩余”，磁盘尾部没有可供 Modern Setup 自动创建 Recovery 的空间（仅 `TAIL_MARGIN_MB=64` 的校验余量，`Extend` 实际会占用剩余空间）；`add_row` 默认让最后一行占满（`src/app/layout_editor.rs:203-231`），因此常见配置下确实没有空间。

**外部证据（Windows 11 24H2+ Modern Setup 对 Recovery 的要求）**

- NTLite 版主 garlin（2025-06）：“Legacy Setup doesn't care if you don't assign a Recovery partition… But the newer Setup will halt in WinPE, because it has logic to check for it.”（[R22]）
- 同人（2025-08）总结 Modern Setup 差异：“Requires WinRE.wim not be missing from your image, and **you must have a recovery partition if using a disk layout**.”（[R23]）
- NTLite 开发者 nuhi（2025-06）：“New/Modern setup is using winre to deploy Windows, so it cannot be skipped.”（[R22]）
- NTLite 2025-11 的 0x80300024 线程：“W11 24H2 and later requires a Recovery partition, unless you disable WinRE and use the legacy Setup client.”（[R24]）
- NTLite 2025-04 的 IoT LTSC 线程：“the new Setup client doesn't install Windows when you're missing the Recovery partition.”（[R25]）
- 4sysops 的 autounattend 教程把 WinRE 作为最后一个分区（`Extend=true`）并称“标准磁盘布局通常就是 WinRE”；同时指出 `<DiskConfiguration>` 的 `Extend` 只能用于最后一个分区（[R26]）。
- 中文论坛 24H2 手动分区安装“会强制创建恢复分区”，有人用 Windows SIM 验证过的 DiskConfiguration 在实机提示“DiskConfiguration 配置有问题”（[R27]）。
- 这些证据方向一致：**Modern Setup（24H2/25H2）要么要求显式 Recovery 分区，要么会尝试自动创建（可能失败/改变分区编号）；当前 RBoot 的布局没有为它留位置。**

**反证/保留意见**

- 本项目的上次实机（推断为 **Win10 22H2**）在无 Recovery 布局下成功到达 specialize；Win10 的旧 Setup 不要求 Recovery，因此不矛盾。
- 有报告称 Modern Setup 会在没有 Recovery 的磁盘上“自动创建” Recovery 分区（尤其是交互/非 unattended 分区时）——但这不能保证在 `<DiskConfiguration>` 固定了所有分区、且最后一个分区 `Extend`/占满时仍能成功；即便能创建，也可能改变分区编号，进而破坏 A-12 的盘符补设假设。
- 因此本项定性为 **高风险兼容性 + 必须实机验证**，而不是“已确认在 24H2 必现”。若 Lead/开发者确认上次实机其实是 Win11 24H2/25H2 且用的就是无 Recovery 布局，则需重新评估“必现”程度；即便如此，仍需在 25H2/26H2 上复测。

**影响**

- 若 Modern Setup 在 WinPE 阶段 halt/拒绝：守卫已通过（令牌已消耗），Setup 可能已执行 `WillWipeDisk`/部分创建分区（取决于 halt 时机），用户会面对“原系统已清、Windows 未装上”的最坏结果；且 U 盘令牌已 fired，需要重新写入才能重试。
- 若 Modern Setup 自动创建 Recovery：可能因无空间而失败，或占用/改变分区编号，导致额外分区的盘符补设作用到错误分区（A-12）；若放在最后且不影响编号，则可能成功但 `extra` 的“占满剩余”会被缩短。
- 即使在 Win10 22H2 上安装成功，缺少 Recovery 分区也意味着没有独立的 WinRE；`重置此电脑`/高级启动/部分 BitLocker 恢复路径可能不可用或退化（WinRE 可能只在 C: 内或缺失）；Win11 升级时也可能出现“恢复环境不可用”。（[R52] 的 24H2 重置失败案例、[R26] 的 BitLocker 说明）

**建议**

- **优先**：在 DiskConfiguration 中显式创建 Recovery 分区（NTFS、TypeID `de94bba4-06d1-4d40-a16a-bfd50179d6ac`、标签如 `Recovery`；UEFI 下建议 GPT 属性 `0x8000000000000001`、无盘符；大小建议 750MB–1GB，留足 WinRE 更新空间；BIOS 对应 `TypeID`/`ID=27` 或按官方 MBR 布局）。位置按微软建议放在最后（或在数据分区之前但确保可扩展性，需权衡）。
  - 需要同步修改：`EFI_MB/MSR_MB/RESERVED_MB/TAIL_MARGIN` 预算、`available_after_system_mb`、`extra` 编号（若 Recovery 放在额外分区之后且始终最后，额外分区编号不变；但“占满剩余”的最后一行的 Extend 必须改为固定大小或把 Recovery 放在它之后并预留空间）、`ModifyPartitions`、`InstallTo` 之外的 `Order/PartitionID`、`extra_partition_number`、UI 的分区条/预览、容量校验和测试。
  - 如果不想在 UI 中暴露 Recovery：可固定预留 750–1000MB 并放置为最后一个隐藏分区；但这会减少“占满剩余”的可用空间，应在 UI 说明。
- **同时**：在 README/指南/UI 明确“支持 Windows 10 与 Windows 11 的哪些版本”；在确定 24H2/25H2 行为前，考虑对 `Windows 11 (最新版)` 在线下载给出警告/要求实机验证；提供“使用旧版 Setup”或“允许无 Recovery（不推荐）”的选项不现实（需要改 boot.wim）；最稳妥是加 Recovery 分区并用 24H2/25H2 ISO 实机验证。
- **验证方法**：在 Hyper-V/VMware 中用 24H2/25H2（最好 25H2/26H2 最新累积更新）各跑一次：默认“系统占满整盘”、自定义 C:+1 个占满数据分区、自定义 C:+固定大小数据分区（留尾空间）三种；观察 Setup 是否在 WinPE 阶段报错、是否自动创建 Recovery、额外分区编号/盘符是否符合预期、`C:\Windows\Panther\setupact.log/setuperr.log` 的内容。

### 4.2 A-10 · BypassNRO 与本地账户/OOBE（Medium，Win11 未验证）

- **BypassNRO 已被移除/可能失效**：
  - `BypassNRO.cmd` 脚本在 2025-03-28 的 Insider build 26200.5516/26120 中被移除（[R28][R29]）；Microsoft 2025-10 的 Insider build 26220.6772 又屏蔽了 `start ms-cxh:localonly` 等“已知本地账户机制”（[R28][R29]）；Windows Latest 2025-10 的实测称 `oobe\bypassnro` 等均失效（[R28]）。
  - 2026-01/2026-11 的指南（arstech、admin365）称 24H2/25H2 上 `BypassNRO` 注册表值“通常/可能”仍可用，但“取决于 build/媒体”；`OOBE\BYPASSNRO`、`ms-cxh:localonly` 只适用于旧 build（[R29][R30]）；atmarkit 2026-02 称 25H2 零售版 ISO 中 `BypassNRO.cmd` 仍存在并可用，但部分预览 build 已移除（[R53]）。**结论**：build/媒体相关，不能依赖。
  - RBoot 在 specialize 写 `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE\BypassNRO=1`（`src/unattend.rs:473-476`）；在 24H2/25H2 上这条可能被忽略。它是无害的额外尝试，但不应作为主要机制。
- **真正可靠的路径**：`UserAccounts/LocalAccounts/LocalAccount` + `AutoLogon` + `HideOnlineAccountScreens` + `HideWirelessSetupInOOBE`。2026-10 的 Microsoft Q&A 对 Win11 Pro 26H2 的答复明确描述：Autounattend 中带 `HideOnlineAccountScreens` 与 `LocalAccount` 时，Setup 会执行这些管理指令、跳过消费者 OOBE 的网络/MSA 界面（[R31]）；2026-11 的指南也把 autounattend 列为 24H2/25H2 仍可用的方法（[R29][R30]）。RBoot 默认 `skip_network=true` 时正好生成这些（`src/unattend.rs:495-498`、`:500-516`）；`HideLocalAccountScreen` 不需要（Server-only，[R13]）。
- **风险点**：
  1. 如果 24H2/25H2 的某些更新进一步限制 OOBE，`HideOnlineAccountScreens`/LocalAccount 路径是否仍完全跳过网络/账户界面，需要实机确认（[R31] 是 Q&A 回答，不是 Microsoft 官方文档承诺）。
  2. RBoot 的 `skip_network` 关闭时不写 `HideOnlineAccountScreens`/`HideWirelessSetupInOOBE`，但 `UserAccounts/AutoLogon` 仍在；OOBE 可能显示网络界面，用户需手动。这不是错误，但 UI 文案“跳过联网与微软账户”默认勾选，需确保 Win11 上有效。
  3. 在 Windows 11 **Home** 上本地账户创建可能更受限制；2026 年的指南仍称 autounattend 可用（[R29]），但 Home 的 OOBE 更严格；需实机。
  4. **A-5 空密码** 会让自动登录/OOBE 体验更差；两者叠加时用户可能以为工具失败。
- **建议**：把 UI/README 中“跳过联网与微软账户（BypassNRO + 本地账户）”改为“通过无人值守本地账户跳过 OOBE（BypassNRO 仅兼容旧版本，可能不生效）”；在 Win11 24H2/25H2 实机分别测试 `skip_network=on/off`、Home/Pro、空/非空密码；如果发现 `BypassNRO` 无效但 LocalAccount+HideOnlineAccountScreens 有效，就把 `BypassNRO` 降为 best-effort 并注明。

### 4.3 A-11 · Windows 11 24H2/25H2 上守卫/Modern Setup 的未验证前提（High 安全前提）

- 守卫在 windowsPE 的 `RunSynchronous`（`src/unattend.rs:435-445`）中执行；Win10 22H2 实机与社区资料表明它在 DiskConfiguration 之前运行（[R47] 的注释与 `bypass11` 的 LabConfig 位置；[R40] 的 25H2 clean install 也把 LabConfig 放在 windowsPE）。
- 但 Modern Setup 已知“May not like some unattended Run commands, which are logged as executed, but don't exactly do what they're supposed to”（[R23]）。如果 24H2/25H2 对长时阻塞/嵌套 `cmd /c`/弹窗的 RunSynchronous 处理不同，最坏情况是：
  - 守卫仍在 DiskConfiguration 之前运行（大概率，因 LabConfig 命令同属 RunSynchronous，且 24H2 clean install 依赖它）；但**没有被本项目在 Win11 验证**。
  - 如果 Modern Setup 不等待/忽略 `call !RBG!` 的阻塞，守卫的“先核对再清盘”前提失效，`WillWipeDisk` 可能在守卫完成前执行——这是最严重的安全假设，必须实机验证。
  - `wpeutil shutdown` 在 24H2 WinPE 是否同样关机；`start`/`ping`/`reg`/`diskpart` 是否都在；`findstr` 虽然不再用，但其他工具行为/本地化输出是否一致；`PEFirmwareType` 是否可解析（24H2 WinPE）；`diskpart` 的 `Type` 是否仍为 `USB`；`uniqueid disk` 输出格式；`wpeutil UpdateBootInfo` 是否仍需要。均需验证。
- **建议**：在 Win11 24H2/25H2 实机（或 Hyper-V Gen2）上：
  1. 先只验证“守卫失败时是否在清盘前停止”：准备一个故意错误 Disk ID 的 U 盘，确认 24H2 下是否在 WinPE 阶段停止、目标盘是否未被改动、`guard.log` 是否完整。
  2. 再验证“正常守卫 + 无 Recovery 布局”是否进入 specialize，以及 `guard.log` 中 PEFirmwareType/USB/ID 是否解析正确。
  3. 验证 specialize 的 letter fix、安全网、BypassNRO 是否执行（看 `C:\Windows\Panther\setupact.log`/注册表/日志文件/盘符）。
  4. 验证 `$OEM$`/SetupComplete 是否在 24H2 执行（`C:\Windows\Setup\Scripts\SetupComplete.cmd` 是否存在、`rboot-setupcomplete.log`、Shell Icons 注册表、Default NTUSER.DAT）。
  5. 验证 OOBE/AutoLogon/FirstLogon（桌面是否自动进入、盘符是否正确、外观是否生效）。
- 在这些验证完成前，README/UI 不应声称 Win11 全自动重装已验证；建议把“支持 Windows 11 24H2/25H2”标注为实验性/待验证，或至少在“一键重装”页显示警告。

### 4.4 A-12 · 盘符补设的边界与静默失败（Medium）

- 命令按 `Get-Partition -DriveLetter C` 取盘号 + 固定 `PartitionNumber`（`src/unattend.rs:318-333`）。
- 失败场景：
  1. **目标盘符被占用**：U 盘/其它固定盘在新系统中的盘符可能与旧系统不同（UI 的 `free_letters` 只排除旧系统下其它磁盘已占用的盘符，`src/app/reinstall.rs:239-245`）；若 U 盘在新系统占用了用户选的数据分区盘符，`Set-Partition` 会报“访问路径已用”，被 `catch {}` 吞掉。两次（specialize + FirstLogon）做同一件事，仍失败。
  2. **交换/重排盘符**：默认自动分配的 D/E/F 与用户选择顺序可能不同；若用户把 D/E 互换，第一次设置目标字母被另一分区占用，失败；第二次同理。默认顺序通常与 Windows 自动分配一致，所以默认路径风险较低；自定义盘符顺序风险较高。
  3. **分区号偏移**：若 24H2 Modern Setup 自动创建 Recovery 分区（在系统分区之后/额外分区之前），`PartitionNumber = 4..` 会指向错误分区，可能给 Recovery/错误的数据分区设盘符；同时 `InstallTo` 已按原编号安装，偏移通常发生在 DiskConfiguration 之后，需实机确认。
  4. **C: 不为 Windows 分区**：极少见（其它卷占用 C:、或 Setup 行为异常），会导致取错磁盘；通常 Windows 分区会得到 C:。
  5. **PowerShell/Storage 模块在 specialize 不可用**：失败被吞；FirstLogon 可能可用，但同样无日志。
- 另：每个新分区在 specialize 与 FirstLogon 各启一个 PowerShell 进程；10 个分区 = 20 次启动，会拖慢首次登录（每次约 0.5–1s+）；无超时控制。
- 建议：
  - 先清除目标分区原有盘符/先给原占用者换字母，或根据“卷唯一 ID/DiskID+分区号”而非 C: 定位目标盘（`Get-Partition -DiskNumber <RB_NO> -PartitionNumber N`；但新系统盘号可能与旧系统不同，需在 specialize 用 `Get-Disk` 的 SerialNumber/GUID 或 `Get-Partition -DriveLetter C` 取盘号；当前用 C: 盘号是合理折中）。
  - 在 `Set-Partition` 前检查目标字母是否被占用（`Get-Partition -DriveLetter X`），若占用按旧持有者先换到临时字母，再交换；对 swap 做两阶段处理。
  - 失败时写日志到 `%WINDIR%\Logs\RBoot-letter.log` 或 `%TEMP%`，并在 FirstLogon 再试时记录；不要完全静默。
  - 与 A-1 的 Recovery 布局改造一起更新分区号假设；实机验证 1 个/多个/任意顺序盘符。
  - 不改 Default 自动分配的前提下，明确 UI 中“自定义盘符可能与新系统默认盘符冲突，若不生效请手动调整”。

### 4.5 A-13 · 显示语言/区域/输入法选择（Low-Medium）

- 用户选择 `ui_language` 会被用于 `InputLocale`、`SystemLocale`、`UserLocale`，但 `UILanguage` 来自镜像 `DEFAULT`（`src/unattend.rs:410-431, 493`；`src/writer.rs:311-316`）。例如 zh-CN 镜像选 en-US：Windows 显示语言仍是 zh-CN，只有区域/输入变为 en-US（且 en-US 键盘/输入法是否可用取决于镜像）。这与 UI 的“系统语言 / 输入法”和 README 的“语言”表述容易混淆。
- 跨语言时，镜像内未必安装对应 IME/语言资源；`InputLocale` 可能只是键盘布局而无 IME；`SystemLocale` 对非 Unicode 程序的支持也可能不完整。最坏情况是 Setup 接受这些值但用户输入中文/日文不可用，或某些区域设置不被镜像支持（需实机）。
- 建议：在 UI 的“系统语言 / 输入法”旁加提示“Windows 显示语言由镜像决定，此处只设置区域/输入法；若镜像不含该语言资源，输入法/显示可能不可用”；`prepare_unattend` 的镜像语言提示应显示在最终确认/日志之外，让用户在制作前看到；可将选项限制为“镜像语言 + 已确认支持的输入法”，或在最终确认中显示实际 `UILanguage`。
- 与 `image_language` 为空时（WIM 解析失败/无 DEFAULT）不写 UILanguage：合理；但 UI 没有提示“将使用镜像默认语言”。

### 4.6 A-16 / A-17 · 守卫提示/等待与中止语义（Low-Medium）

- 详见 0.2、3.1(A-8)；`start` 在 WinPE 可见性、`ping` 是否存在未验证（[c6bc839] 的提交说明“ping 可能缺失”的降级）；若缺失，提示窗口立即关闭，`call :sleep` 忙等，用户看不到倒计时/停止原因（日志仍在）。
- 启动器“找不到 guard”分支 `wpeutil shutdown & ping -n 3600` 只有 1 小时；若关机失败/被固件忽略，1 小时后 Setup 继续。守卫失败分支的 `:hold` 是无限，更安全；建议启动器同样 `goto :hold`/死循环。
- A-17：守卫倒计时内关机中止不消耗令牌；再次引导 USB 仍会清盘。指南说“期间长按电源键关机可中止”但未说明“U 盘仍是上膛状态”。建议把令牌消耗提前到倒计时前，或在提示中写明“本次中止后需重新写入 U 盘才能再次使用”；与 M-4/commit 方案一起处理。

### 4.7 A-18 · 多 U 盘/残留 `rboot` 目录（Low）

- 启动器循环 `C..Z`，每次 `if exist` 就 `set RBG=...`，因此最终使用**字母最大**的那个 `rboot\guard.cmd`。若机器上插着旧 U 盘（其 `rboot\guard.cmd` 仍在，但 `armed` 已变成 `fired`）并且它字母更大，而新 U 盘字母更小，守卫会用旧脚本 → `:stale` 停止（安全但困惑）。若两块都已上膛（例如用户在两次准备后没有清理），字母更大的那块守卫会按它记录的磁盘 ID 检查；若该盘在机上且 ID 匹配，就会清掉“旧配置”指定的盘，而 Setup 实际读取的是当前 U 盘根的 `autounattend.xml`。
- 该场景需要多块已上膛 U 盘 + 两台机器/同一机器，概率低；但修复简单：启动器取**第一个**匹配（`if not defined RBG`）而不是最后一个；并检查 `rboot\armed.flag` 与 `rboot\guard.cmd` 同根；更好是在 token 中写入 `DiskID`/`DiskNumber` 并由守卫校验内容。
- 清理旧 `rboot` 目录（至少 `fired.flag`/`guard.cmd`）不在安全网范围；如需保持“一次性”，可在新系统首次登录时提醒用户重新制作 U 盘（或自动删除 U 盘上的 rboot 目录；安全网目前只删 autounattend.xml）。这也能减少把 U 盘借出/再次误用的风险。

### 4.8 A-22 · 固件/磁盘 ID 解析的 Win11 与 MBR 未验证（Low）

- `PEFirmwareType` 仅通过 `wpeutil UpdateBootInfo` 后才可能由 `reg query` 写入；Win10 实机确认；Win11 24H2 WinPE 是否同样可读、`reg query` 输出格式（`0x2` vs `0x00000002`）是否一致未验证；若解析格式变化，会走“unknown → 继续”，固件检查失效（不直接丢数据，但可能装错布局）。
- MBR：`diskinfo` 把签名格式化为 8 位大写（`src/diskinfo.rs:41, 129-137`）；`uniqueid disk` 在 MBR 上是否总是 8 位、是否有前导零、是否大写，未实机验证。大小写已通过 cmd 实验排除（替换不区分大小写）；前导零/格式仍需 MBR 实机。
- 建议：在 Win11 24H2/25H2 WinPE 的 guard.log 中检查原始 `reg query` 输出；若值格式不是 `0x2`，调整比较（如兼容 `0x00000002` 或解析为整数）；MBR 实机测试。

### 4.9 A-20 · 版本/EDITIONID 覆盖（Low/限制）

- 支持：Home（Core/CoreCountrySpecific/CoreSingleLanguage）、Pro（Professional）、Education（Education）、Enterprise（Enterprise）。
- 不支持/未映射：Home N、Pro N、ProfessionalSingleLanguage、ProfessionalEducation、ProfessionalWorkstation、EnterpriseS/LTSC、SE、IoT Enterprise 等。当前系统 EditionID 不在列表中时会回退默认 Pro（`src/app/reinstall.rs:117-118`）；若 ISO 也不含 Pro 则不匹配/报错，且默认选择可能误导。
- 消费版 ISO 不含 Enterprise；UI 仍允许选择 Enterprise，最终在 `prepare_unattend` 报错并列出可用版本（清晰）。建议 UI 根据 ISO 的映像列表禁用不可用版本/显示 EDITIONID；对 LTSC/N 版本给出明确不支持提示。
- 相关：`generic_key_for` 仅对 `CoreSingleLanguage`/`CoreCountrySpecific` 切换；如果未来支持 N 版本，需补 N 的通用密钥与 EDITIONID。

---

## 5. 需实机验证项（按优先级）

| 优先级 | 验证项 | 目的/预期 | 关联 |
|---|---|---|---|
| P0 | 用 **Windows 11 24H2/25H2**（含最新累积更新）在 VM/真机跑完整流程：默认占满整盘、C:+1 个占满数据、C:+固定数据分区 三种 | 无 Recovery 布局是否被 Modern Setup 接受；是否自动创建 Recovery；是否在 WinPE 阶段 halt；是否清盘后失败 | A-1, A-11 |
| P0 | 在 Win11 WinPE 中运行守卫（先故意错 Disk ID，再正常），看 `guard.log`/`setupact.log` | 守卫是否仍先于 DiskConfiguration；RunSynchronous 是否被等待/执行；PEFirmwareType/USB/ID 解析 | A-11, A-22 |
| P0 | 修复 A-6 前，检查 guard 损坏时启动器行为（可用 VM 虚拟盘模拟） | 确认 fail-open 风险与修复 | A-6 |
| P1 | 修复后的 specialize/oobeSystem 全流程（Win10 22H2 也需重跑） | 补上 8986468 后从未实机验证的链路：盘符、安全网、BypassNRO、AutoLogon、FirstLogon、外观、SetupComplete | 全篇 |
| P1 | 空密码 vs 非空密码 AutoLogon 实机 | 确认空密码是否停登录屏；FirstLogon 是否手动登录后才执行 | A-5 |
| P1 | 当前 Home Single Language / Home China 机器 + 多版本 ISO | 选中 Core 后是否真的无法激活；是否应优先当前 EDITIONID/固件 Key | A-7 |
| P1 | `C:\Windows\Panther\unattend*.xml` 实机检查（Win10 22H2 与 Win11 24H2/25H2） | 确认残留文件、ACL、是否含明文密码；验证修复后的 FirstLogon 清理 | A-2 |
| P1 | 24H2/25H2 上 `$OEM$` 是否复制、SetupComplete 是否执行（通用密钥/OEM 固件 key） | 外观兜底是否成立；`rboot-setupcomplete.log` | A-18, A-19 |
| P2 | 多新分区/自定义盘符顺序（尤其是交换、U 盘占用目标字母） | 盘符补设是否静默失败；是否需要日志/两阶段 | A-12 |
| P2 | MBR 磁盘实机（BIOS/UEFI 各一） | MBR signature 的 `uniqueid disk` 格式；BIOS 布局与 Active | A-22 |
| P2 | 守卫倒计时内关机再引导 | 确认 `armed.flag` 仍在、再次清盘（A-17） | A-17 |
| P2 | 多 U 盘/旧 rboot 残留 | 启动器选错脚本的行为 | A-18 |
| P3 | 跨语言选择（zh-CN 镜像选 en-US/ja-JP；en-US 镜像选 zh-CN） | UILanguage/InputLocale/SystemLocale 实际效果与 IME 可用性 | A-13 |
| P3 | UEFI 自动启动项 BootNext 残留、取消等（06 报告范围） | H-1/M-4 修复后的端到端验证 | A-3/A-4 |

---

## 6. 无法验证项与限制（明确）

1. **组件级 XSD 校验**：ADK 10.1.26100.9457 未在本机安装；解包其 MSI/WSIM 未找到公开的组件 XSD（`Microsoft-Windows-*.xsd`），因此无法用 XSD 校验组件内部元素的顺序/类型/maxLength；仅验证了根 schema（`autounattend.xsd` 副本）与文档约束。若 Lead 能提供 ADK 安装后的 `Deployment Tools\Schemas`，建议补一次组件级 XSD 校验。
2. **无 Windows 11 实机**：本机无 Win11 ISO；上次实机推断为 Win10 22H2。A-1/A-10/A-11 等所有 Win11 行为均为外部资料/静态推断，**不是**本项目实机结论。
3. **无 8986468 之后的实机**：修复后的 specialize/oobeSystem/FirstLogon/外观/安全网/盘符补设均未在真实安装中执行。
4. **未运行真实 `wpeutil`/`diskpart`/`reg`/`start` 在 WinPE 中的组合**：mock 实验与宿主 cmd 实验验证了批处理语法/解析/令牌逻辑，但不能替代 WinPE 环境；`start` 新控制台可见性、`ping` 存在性、`wpeutil shutdown` Win11 行为均未验证。
5. **未验证 `Set-Partition` 在 specialize 的运行时行为**（Storage 模块/服务是否就绪、同字母/占用/交换/Recovery 偏移）；未验证 `Get-Partition -DriveLetter C` 在所有布局下指向 Windows 分区。
6. **未验证 Panther 文件的实际 ACL/内容**（A-2 的 24H2 报告来自外部；ACL 可能随版本/累积更新变化）。
7. **未验证 Home Single Language/Home China 的具体 ISO/映像列表与激活**：依赖公开 ISO 的 EDITIONID 列表与 Microsoft Q&A；不同来源对 Home/Home SL 是否“通用”说法不完全一致，需以目标机器/ISO 实测为准。
8. **未验证 `Shell Icons\29` 在 Win11 24H2/25H2 的显示效果**、explorer 自动重启行为、`$OEM$` 在 Modern Setup 的复制；均需实机。
9. **未验证 `LabConfig` 在 24H2/25H2（尤其 25H2/26H2 最新累积更新）clean install 的有效性**：有 2025/2026 来源支持（[R40][R41]），也有“MediaCreationTool.bat 改用 winsetup.dll patch”的说明；需用目标 ISO 实测。
10. **未验证 26H2/26H1**：任务要求 24H2/25H2，但当前已出现 26H2/26H1；工具“Windows 11 (最新版)”可能下载更新版本。所有结论对 26H2 需重测（[R31] 显示 26H2 上 unattend 本地账户路径仍被描述为可用，但非官方支持文档）。
11. **未验证 Windows 10 22H2 的 Recovery 缺失对 WinRE/重置的影响**；`WinRE` 是否在 C: 内/是否可用需实机。
12. **未运行项目测试套件**（`cargo test` 需要编译 gpui 依赖，耗时且非本任务必要）；只独立复现了 `unattend.rs` 的生成/守卫逻辑并编译运行了临时测试程序；未修改源码。

---

## 7. 修复建议（按优先级）

### P0（先做，影响数据安全/安装成败）

1. **处理 Recovery 分区**（A-1）：
   - UEFI/BIOS 布局显式创建 Recovery（NTFS、`de94bba4-06d1-4d40-a16a-bfd50179d6ac`、无盘符、建议 750MB–1GB、UEFI GPT 属性 `0x8000000000000001`），放在最后或与数据分区协调；同步调整容量预算/校验/UI/编号/`extra_partition_number`。
   - 用 Win11 24H2/25H2 实机验证三种布局；若决定不加 Recovery，则必须把 Win11 24H2/25H2 标为不支持/实验性，并在 UI/README 明确“仅保证 Windows 10（或旧版 Setup）”。
2. **令牌生命周期**（A-3/A-4/A-6/A-9/A-17）：
   - 拆分 prepared/armed：写 U 盘不直接上膛；在真正重启确认后/关机提交时上膛；取消/失败撤令牌；`cleanup_stale` 清 U 盘令牌。
   - 守卫要求 `armed + commit`；启动器复核令牌已消耗；令牌内容匹配 `RB_NO/RB_ID`；启动器改为取第一个匹配/同根校验。
   - 先修改指南，移除 `shutdown /a` 安全取消说法；倒计时内中止的语义写清。
3. **明文密码清理**（A-2）：
   - 新系统 FirstLogon（oobeSystem 处理完后）删除 `C:\Windows\Panther\unattend*.xml`、`Unattend\*.xml`、`UnattendGC\` 下相关应答；首次登录时若 U 盘在机上，连 `.rboot-bak` 一并处理；修正所有“自动清除明文密码”的文案。
   - 考虑默认不使用固定明文密码/提醒用户不要复用；或明确告知 U 盘需格式化。
4. **Win11 守卫/Modern Setup 验证**（A-11）：按第 5 节 P0 项实机；未通过前不要把 Win11 24H2/25H2 宣称为已验证支持。

### P1（高影响功能/兼容性）

5. **空密码 AutoLogon**（A-5）：要求非空密码，或空密码时不生成 AutoLogon 并明确提示无法自动到桌面；同步 UI 文案。
6. **Home 子版本选择/激活**（A-7）：优先当前 EditionID；UI 按 EditionID 提示；必要时利用固件 key/不指定 ProductKey 的路径；实机确认 Home SL/China。
7. **`write_oem_tweaks` 失败不留下已上膛 U 盘**（A-9）：OEM 步骤前移/失败撤 token；非 UTF-8 改为 warning 而非任务失败；修复 BOM/`@echo off`/覆盖边界（A-19）。
8. **BypassNRO/本地账户**（A-10）：文案改为“BypassNRO 兼容旧版本”；以 LocalAccount + HideOnlineAccountScreens/HideWirelessSetupInOOBE 为主；Win11 实机验证；如 `BypassNRO` 无效则降级为 best-effort。
9. **倒计时**（A-8）：单次等待；提示覆盖全程；文案 10/60 与实际一致；指南同步。
10. **盘符补设**（A-12）：占用/交换处理；失败日志；与 Recovery 分区号协调；实机测试。

### P2（低风险/文档/体验）

11. **文档**（A-14）：README/指南/模块注释按实际行为修订；与 08 报告合并；尤其 `<Letter>`、`.done`、`wpeutil reboot`、`shutdown /a`、密码清理、10 秒、WinPE 未验证。
12. **密码校验**（A-15）：≤127、控制字符显式报错、UI max length。
13. **语言 UI**（A-13）：说明显示语言由镜像决定；最终确认显示实际 UILanguage；跨语言 IME 提示/限制。
14. **启动器/提示**（A-16）：`ping` 缺失兜底、`start` 可见性验证、1 小时等待改无限 hold、`:bad` 复用于 token rename 失败时消息不准确（`src/unattend.rs:790, 799-800`）。
15. **版本覆盖**（A-20）：UI 按 ISO 映像列表禁用不可用版本；明确 N/LTSC/PSL 不支持；当前 EditionID 映射说明。
16. **多 U 盘/残留**（A-18）：启动器取首个匹配；清理或提示旧 U 盘 rboot；token 内容校验。
17. **固件/MBR 解析**（A-22）：Win11 实测；兼容 `0x00000002`；MBR 前导零/大小写实机确认。
18. **测试**：增加对 `guard_launcher`（mock/字符串）、`assert_paths_within_limit` 覆盖所有配置、`FirstLogonCommands` 长度、Home 子版本选择、空密码、`write_oem_tweaks` 失败回滚的测试；把守卫批处理在 Windows CI 的 cmd 中用 mock 跑一遍（可选）。

---

## 8. 证据与参考链接

> 外部链接为本次审计实际检索/读取的来源；部分论坛页面有反爬限制，故同时标注“检索摘要可见”。项目内证据用 `路径:行号` 与提交号表示。

**Microsoft Learn（unattend/schema/Setup）**

- [R1] Path (microsoft-windows-deployment-runsynchronous-runsynchronouscommand-path) — 259 字符、非空：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-deployment-runsynchronous-runsynchronouscommand-path>
- [R2] CommandLine (firstlogoncommands-synchronouscommand-commandline) — 1024 字符：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-firstlogoncommands-synchronouscommand-commandline>
- [R3] Description (firstlogoncommands-synchronouscommand-description) — 256 字符：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-firstlogoncommands-synchronouscommand-description>
- [R4] SynchronousCommand（FirstLogonCommands 子元素/示例）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-firstlogoncommands-synchronouscommand>
- [R5] AutoLogon（LogonCount required；Windows 10 跳过账户创建；凭据从应答文件删除）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-autologon>
- [R6] AutoLogon Password Value（支持空元素）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-autologon-password-value>
- [R7] LocalAccount / Name（Name 256 字符、禁止字符；Password 子元素）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-useraccounts-localaccounts-localaccount>；<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-useraccounts-localaccounts-localaccount-name>
- [R8] ModifyPartition（MSR/Extended 不能修改；子元素；示例）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-setup-diskconfiguration-disk-modifypartitions-modifypartition>
- [R9] Sample: Configure UEFI/GPT-Based Hard Drive Partitions by Using Windows Setup（官方示例含仅 Order+PartitionID 的 MSR ModifyPartition）：<https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh825702(v=win.10)>
- [R10] CreatePartition（Order/Type/Size/Extend）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-setup-diskconfiguration-disk-createpartitions-createpartition>
- [R11] HideOnlineAccountScreens：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-oobe-hideonlineaccountscreens>
- [R12] HideWirelessSetupInOOBE：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-oobe-hidewirelesssetupinoobe>
- [R13] HideLocalAccountScreen（仅 Server）：<https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-oobe-hidelocalaccountscreen>
- [R14] Default input profiles (input locales)：<https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/default-input-locales-for-windows-language-packs?view=windows-11>
- [R15] Add a Custom Script to Windows Setup（SetupComplete.cmd 位置/权限/OEM key 禁用）：<https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/add-a-custom-script-to-windows-setup?view=windows-11>
- [R16] Windows Setup command-line options（`$OEM$\$1`→%SYSTEMDRIVE%，`$OEM$\$$`→%WINDIR%）：<https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-setup-command-line-options?view=windows-11>
- [R17] Methods for Running Windows Setup（应答文件缓存到 %WINDIR%\Panther，交付前需删除）：<https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-vista/cc749415(v=ws.10)>
- [R18] Passwords technical overview（256 UTF-16 存储，登录框 127 字符）：<https://learn.microsoft.com/en-us/windows-server/security/kerberos/passwords-technical-overview>
- [R19] OS deployment task sequence doesn't continue — SetupComplete.cmd disabled with OEM product key：<https://learn.microsoft.com/en-us/troubleshoot/mem/configmgr/os-deployment/os-deployment-task-sequence-not-continue>
- [R44] 根 schema 副本（cschneegans/unattend-generator `resource/autounattend.xsd`）：<https://github.com/cschneegans/unattend-generator/blob/master/resource/autounattend.xsd>
- [R45] Download and install the Windows ADK（10.1.26100.9457，2026-09）：<https://learn.microsoft.com/en-us/windows-hardware/get-started/adk-install>

**24H2/25H2 Recovery / Modern Setup**

- [R22] NTLite: Prevent creation of Windows Recovery drive on 24H2 install?（garlin: newer Setup halts in WinPE；nuhi: winre cannot be skipped）：<https://ntlite.com/community/threads/prevent-creation-of-windows-recovery-drive-on-24h2-install.5491/>
- [R23] NTLite: Is Manual Setup component needed when installing from boot?（Modern Setup requires WinRE + recovery partition if using disk layout；may not like Run commands）：<https://ntlite.com/community/threads/is-manual-setup-component-needed-when-installing-from-boot.5628/>
- [R24] NTLite: Error 0x80300024（W11 24H2+ requires Recovery partition）：<https://ntlite.com/community/threads/error-0x80300024-when-trying-to-automate-disk-wipe-and-partition-creation.5828/>
- [R25] NTLite: Unattend error report situation (W11 IoT LTSC)（new Setup client doesn't install when missing Recovery）：<https://ntlite.com/community/threads/unattend-error-report-situation-w11-iot-ltsc.5347/>
- [R26] 4sysops: Automate Windows setup from WinPE using autounattend.xml（WinRE 作为最后分区/Extend；检索摘要可见，页面有反爬）：<https://4sysops.com/archives/automate-windows-setup-from-winpe-using-autounattendxml/>
- [R27] 远景论坛：[讨论] Windows 11 24H2 手动分区安装后会强制创建恢复分区（检索摘要可见；页面读取为空）：<https://bbs.pcbeta.com/viewthread-2035931-1-1.html>
- [R50] NTLite: Unattended install with a different NTFS cluster size?（259 字符限制；24H2 Recovery 讨论）：<https://ntlite.com/community/threads/unattended-install-with-a-different-ntfs-cluster-size.5076/>
- [R51] ElevenForum: Anyone playing with Sysprep and 24H2?（24H2 使用 diskpart 脚本创建 Recovery 最后；检索摘要可见）：<https://www.elevenforum.com/t/anyone-playing-with-sysprep-and-24h2.26941/>

**BypassNRO / 本地账户 / OOBE（2025–2026）**

- [R28] IT之家：Win11 装机将告别离线：不登录微软账户无法安装，现有变通方式均失效（2025-10-07）：<https://m.ithome.com/html/887801.htm>
- [R29] ARSTECH: How to Install Windows 11 Without a Microsoft Account (Methods That Still Work in 2026)（2026-01/11：autounattend 可用；BypassNRO 通常可用但不稳）：<https://arstech.net/install-windows-11-without-microsoft-account/>
- [R30] Admin365: Windows 11 Local Account on a New PC: What Still Works in 2026（2026-11）：<https://admin365.blog/2026/11/30/windows-11-local-account-on-a-new-pc-what-still-works-in-2026/>
- [R31] Microsoft Q&A: Windows 11 Pro 26H2: Is offline OOBE with Unattend.xml and no network adapter supported?（2026-10；HideOnlineAccountScreens + LocalAccount 路径的描述）：<https://learn.microsoft.com/en-sg/answers/questions/6040733/windows-11-pro-26h2-is-offline-oobe-with-unattend>
- [R32] Microsoft Q&A: Win11 24H2 sysprep OOBE can't Suppress "Who's going to use this Device?" screen：<https://learn.microsoft.com/en-us/answers/questions/2105735/win11-24h2-sysprep-oobe-cant-suppress-whos-going-t>
- [R53] @IT: Microsoft アカウントを回避してローカル アカウントでセットアップする3つの秘策【Windows 11 バージョン 25H2 対応】（2026-02；25H2 零售 ISO 中 BypassNRO.cmd 仍在，部分预览被移除）：<https://atmarkit.itmedia.co.jp/ait/articles/2602/18/news017.html>
- [R54] MEFMobile: Microsoft Removed Windows 11’s BypassNRO Script: What Still Works for a Local Account（2026-09）：<https://mefmobile.org/microsoft-removed-windows-11s-bypassnro-script-what-still-works-for-a-local-account/>
- [R55] 公开 zh-HK 输入配置示例（`0C04:00000409`，gist）与微软键盘页（“Chinese (Traditional, Hong Kong S.A.R.) - US Keyboard”，KLID 00000C04）：<https://gist.github.com/VeryCrazyDog/4cafad4183b5a684a4b9>；<https://learn.microsoft.com/en-us/globalization/keyboards/kbdus_5>
- [R40] jdggraaf/11_25H2-MediaCreationTool.bat（clean install: LabConfig in windowsPE pass；24H2+ 忽略 appraiserres.dll）：<https://github.com/jdggraaf/11_25H2-MediaCreationTool.bat>
- [R41] Starwind: How to Bypass TPM and Install Windows 11（测试到 25H2 的注册表方法）：<https://www.starwindsoftware.com/blog/bypass-tpm-and-install-windows-11-on-unsupported-hardware/>
- [R47] discobox-ai/vm `answers.go`（RunSynchronous 在 windowsPE、先于读取镜像；UEFI 示例；MSR 不写 ModifyPartition）：<https://github.com/discobox-ai/vm/blob/4f867d863f0e/pkg/machine/hcs/answers.go>
- [R48] stschulte/custom-windows-11-install Autounattend.xml（真实可用样本；`ModifyPartition` Format/Label 顺序等）：<https://github.com/stschulte/custom-windows-11-install/blob/main/Autounattend.xml>
- [R49] MediaCreationTool.bat bypass11 AutoUnattend.xml（windowsPE RunSynchronous LabConfig；specialize BypassNRO；UserData 在前等元素顺序样本）：<https://raw.gitcode.com/gh_mirrors/me/MediaCreationTool.bat/raw/2f1f304652175d1d8c9a3a2f8eff6bb0ff881b13/bypass11/AutoUnattend.xml>
- [R52] 远景论坛：[讨论] SetupComplete.cmd运行时机测试（Win10 1703/1909/22H2、Win11 24H2；OEM 密钥时不执行；检索摘要可见）：<https://bbs.pcbeta.com/viewthread-2043329-1-1.html>

**密码/残留/激活**

- [R20] Born's Tech and Windows World: Windows 11 24H2: Security issue caused by unattend.xml（Panther 留存 `unattend.xml`/`unattend-original.xml`，含明文密码；2025-09）：<https://borncity.com/win/2025/09/01/windows-11-24h2-security-issue-caused-by-unattend-xml/>
- [R21] Gerrrt/HomeLab Issue #1099（Panther 明文密码、ACL 未收紧）：<https://github.com/Gerrrt/HomeLab/issues/1099>
- [R33] Microsoft Q&A: Unattend.xml Auto Login Issue（无密码账户停在登录屏）：<https://learn.microsoft.com/en-nz/answers/questions/3231163/unattend-xml-auto-login-issue>
- [R34] Broadcom: CustomizationGuiUnattended（blank password + autoLogon fails）：<https://developer.broadcom.com/xapis/virtual-infrastructure-json-api/latest/data-structures/CustomizationGuiUnattended/>
- [R35] Atera: How to set up auto login on Windows 11（“A passwordless account will break auto login silently”）：<https://www.atera.com/blog/how-to-set-up-auto-login-on-windows-11/>
- [R36] Microsoft Q&A: Are Home Single Language and Home edition the same in Windows 11?（Home SL license won't activate Home）：<https://learn.microsoft.com/en-us/answers/questions/4369441/are-home-single-language-and-home-edition-the-same>
- [R37] Microsoft Q&A: Win 11 家庭中文版 能改成家庭英文版吗?（CoreCountrySpecific 与 Core 独立 SKU）：<https://learn.microsoft.com/zh-cn/answers/questions/4349421/win-11>
- [R38] Microsoft Q&A: 单语言版本如何更改语言（单语言版重装其他版本会未激活）：<https://learn.microsoft.com/zh-cn/answers/questions/3808835/question-3808835>
- [R39] Microsoft Q&A: Windows 10 RTM CoreSingleLanguage（BIOS key 自动选择 Home SL；ISO 版本列表）：<https://learn.microsoft.com/en-us/answers/questions/4201141/windows-10-rtm-coresinglelanguage>
- [R42] Windows default product keys（YTMG3/VK7JG/YNMGQ/NPPR9/BT79Q/N2434 等）：<https://www.gtopala.com/other/windows-default-product-key.php>；HWID keys 列表：<https://raw.githubusercontent.com/massgravel/massgrave.dev/c6583ccf707de4f2739eb3dced64a6a1e601a640/docs/hwid.md>
- [R43] Microsoft Q&A: Windows 10 Education won't activate（Education generic key YNMGQ…）；Windows 11 Enterprise generic key NPPR9…：<https://learn.microsoft.com/en-ie/answers/questions/3247677/windows-10-education-wont-activate>
- [R46] openQA #209745（RunSynchronousCommand Path 259 上限；`setuperr.log` 的 `Value is invalid`/`0x80220005`；检索摘要可见）：<https://progress.opensuse.org/issues/209745>

**项目内证据**

- 提交：`8986468`（per-partition 命令 + 路径测试）、`c6bc839`（移除 findstr、纯批处理）、`5712fda`（PEFirmwareType unknown 继续）、`fb945cf`（wpeutil UpdateBootInfo）。
- `src/unattend.rs`、`src/writer.rs`、`src/app/reinstall.rs`、`src/app/layout_editor.rs`、`src/reboot.rs`、`src/diskinfo.rs`、`src/wim.rs` 具体行号见各节。
- 本审计临时实验（未写入仓库）：独立复现生成器（生成 5 份 XML，.NET 根 XSD 校验全部 PASS；输出每条 Path/CommandLine 长度）；mock WinPE 工具（pass/wrong-id/usb/fw-mismatch/fw-unknown/stale/MBR 大写小写 7 组矩阵）；启动器 subst 正常/空 guard 两组；`cmd` `for` 变量/引号/大小写替换实验；ping 调用日志（两次 `-n 11`/`-n 61`）。

---

## 9. 附：本次审计的独立复现与模拟结果（摘要）

### 9.1 生成器与长度

- 独立编译 `src/unattend.rs` 副本（不改源码），生成默认 UEFI、UEFI+3 额外分区+外观、BIOS+2 额外分区、UEFI+10 额外分区、边界用户输入 5 份 XML。
- 长度：见 2.3 表；旧单条命令 272/281/290（1/2/3 额外分区）；新命令 225/226；守卫 229 解码/254 原文；全部通过 259；FirstLogon CommandLine 全部 < 1024；Description 全部 < 256。
- 根 XSD：5 份全部 PASS（`XmlSchemaSet` 以 `urn:schemas-microsoft-com:unattend` 为 target namespace；组件内部因无组件 XSD 为 lax）。

### 9.2 守卫模拟矩阵（EXE mock；未触碰真实磁盘）

| 用例 | 设定 | 结果 |
|---|---|---|
| 正常 | ID 匹配、Type=SATA、FW=0x2、armed | exit 0；armed→fired；日志匹配/放行/消耗 |
| 错 ID | Disk ID 不同 | 停止；armed 保留；fired 无；STOP 消息 |
| USB | Type=USB | 停止；armed 保留 |
| 固件不符 | FW=0x1 vs UEFI 0x2 | 停止；armed 保留 |
| 固件未知 | 无 PEFirmwareType | WARNING 后继续；通过 |
| 令牌缺失 | 无 armed | `:stale` 停止；armed 不存在 |
| MBR 大写/小写 | 记录 1A2B3C4D；输出 1a2b3c4d | 两者都通过（cmd 子串替换不区分大小写） |
| 空/损坏 guard（启动器） | `guard.cmd` 仅 `rem`；armed 在 | 启动器 exit 0，armed 仍在 → **fail-open**（A-6） |
| 正常 guard（启动器，subst W:） | 真实启动器命令 | 找到 W: 并调用；exit 0 |

### 9.3 倒计时/ping

- 通过路径：两次 `-n 11 127.0.0.1`；失败路径：两次 `-n 61 127.0.0.1`（`start /wait` 内的 ping + `call :sleep` 内的 ping）。在 ping 存在时约 20s/120s；与文案 10s/60s 不符（A-8）。

### 9.4 尚未验证

- 真实 Win11 24H2/25H2 上 Setup 是否接受无 Recovery 布局、守卫是否先于 DiskConfiguration、RunSynchronous/Modern Setup 行为、`$OEM$` 复制、SetupComplete 执行、OOBE/AutoLogon、Panther 残留内容、Home SL/China 激活、`Set-Partition` 运行时行为、MBR `uniqueid disk` 格式等——见第 5、6 节。
