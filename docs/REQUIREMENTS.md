# RBoot 需求说明（整理版）

> 本文汇总项目至今的全部需求，并标注“本轮新增 / 调整”。实现状态见文末对照表（覆盖 B / R / F / 安全 / 界面 / 构建发布 / 文档，未逐条列出的界面细节见 README）。

## 1. 项目定位

基于 Rust 的轻量级、单文件 Windows 工具箱，围绕“装系统”提供四大功能（启动盘、一键重装、独立 ISO 下载、磁盘工具），界面使用 gpui + gpuikit，采用浅色“安静的安装向导”设计（详见 `docs/UI_DESIGN.md`）。

- 目标平台：Windows 10/11 x64（发布版仅构建 x64；ARM64 主机 / 镜像未支持、未验证；在线下载列表中的 ARM64 条目在 x64 主机上会被镜像架构校验拒绝）。
- 形态：单个 `rboot.exe`，静态 CRT，无外部运行时；发布版默认启动时自动请求管理员权限（取消 UAC 或设置 `RBOOT_NO_ELEVATE` 时以非管理员继续运行，写入类功能不可用；调试构建不自动提权）；同一时间只允许一个 RBoot 实例运行。
- 原则：**安全第一**（防误删本地硬盘）、**所见即所得**（操作前能看到会发生什么）、**可中断可取消**（仅限支持取消的阶段；整盘 NTFS / exFAT 格式化、`install.wim` 拆分等阶段无法可靠取消；`FormatEx` 无超时；重启倒计时以应用内“取消重启”为准；倒计时期间全局阻塞切页 / 新任务 / 拖入 ISO；ISO 下载独立任务，支持暂停/继续与取消）。

## 2. 功能需求

### 2.1 启动盘制作（页面：启动盘）
| 编号 | 需求 |
|---|---|
| B1 | 本地 ISO 来源：启动盘 / 一键重装的本地 ISO 默认列出当前用户 `Downloads` 中的 `.iso`（按修改时间倒序），点击即选；支持“从其他目录选择 ISO…”文件选择器与拖入；当前选择不在 Downloads 时以“其他位置”行显示但仍可使用。在线下载独立到“下载 ISO”页面（见 2.4），不再内嵌在本页 |
| B2 | 枚举 USB 设备，永远排除系统盘、本程序所在盘与承载引导分区的其它非 USB 磁盘（始终扫描所有非 USB 物理盘，USB / 虚拟盘 / VHD / 存储空间跳过；保护判定失败时所有磁盘受保护）；写入前锁定并卸载卷，二次核对设备身份，弹窗确认（物理盘非句柄独占，安全依赖卷锁 + 卸载） |
| B3 | 清除旧分区，重建分区表并格式化；**启动盘页 UEFI 默认 GPT、Legacy BIOS 默认 MBR**（可手动切换；GPT 仅支持 UEFI）；重装页同样按固件自动选；磁盘工具默认 GPT（数据盘） |
| B4 | FAT32 单文件 4GB 限制：自动拆分 `install.wim`（仅 `install.wim`；ESD / solid WIM 读取所需 flags 已补，但 `install.esd` 等其它 >4GB 文件直接报错、不支持拆分） |
| B5 | 完整释放 ISO，MBR 方案下写入 Legacy BIOS 引导码（调用镜像自带 `bootsect.exe`；失败记为警告并在结果栏显示） |
| B6 | 进度、速度、取消、失败提示；Boot / Format 结果栏显示全部警告（引导码失败、容量 32 位限制未分配、UEFI 启动文件缺失、`FormatEx` 改写 MBR 类型等）；缓冲区可控（WIM 拆分、整盘 NTFS / exFAT 格式化无法可靠取消；`FormatEx` 无超时） |

### 2.2 一键全盘重装（页面：一键重装）
| 编号 | 需求 |
|---|---|
| R1 | **unattend_gen**：U 盘制作 / 注入完成后写入 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd`，并删除旧的 `armed.flag` / `fired.flag` / `commit.flag`（prepared 状态；**制作阶段不写 `armed.flag`**，不改动系统盘） |
| R2 | 全盘清盘布局（全部使用显式 `<Size>`，不再使用 `<Extend>`）：UEFI = EFI 300MB + MSR 16MB + 系统分区 + 额外数据分区 + **Recovery 1024MB（最后）**；Legacy BIOS = 系统保留 500MB + 系统分区 + 额外数据分区 + **Recovery 1024MB（最后）**。Recovery 为 NTFS、卷标 `Recovery`、无盘符；GPT TypeID `de94bba4-06d1-4d40-a16a-bfd50179d6ac`，MBR TypeID `0x27`。系统分区“占满剩余”解析为 `总容量 - 引导/保留开销 - 1024MB Recovery - 64MB 尾余量`；最后一个“占满剩余”数据分区也解析为明确 MB。跳过 Win11 的 TPM / 联网限制（WinPE / Setup 端到端未验证，Win11 24H2+ 待实机验证） |
| R3 | **精确锁定目标硬盘 + 守卫**：在旧系统中取得系统盘的物理磁盘号与 Disk ID，写死进 XML；WinPE 中守卫检查 `armed.flag` 与 `commit.flag` 同时存在、固件模式（读不到只警告继续）、指定磁盘号 Disk ID、该磁盘不是 USB；全部通过后在**倒计时之前**消耗令牌（`armed`→`fired`、确认 `armed` 消失、删 `commit`），显示 10 秒倒计时后交 Setup；任一检查不通过则不动任何数据、显示 `RBoot SAFETY STOP`、约 60 秒后 `wpeutil shutdown` + 原地等待（不返回 Setup）；guard 缺失 / 空 / 损坏 / 未消耗令牌时由 windowsPE 第二条 `token_check_command` 调 `halt.cmd` 无限等待（fail-closed） |
| R4 | **reboot_hijack**：仅当 UEFI + U 盘为 FAT + 含 `\EFI\BOOT\boot*.efi` + Ready.auto_boot 时写一次性 `Boot####` + `BootNext`（不改 BootOrder）；Legacy BIOS / UEFI 非 FAT / 缺 EFI 文件不写 `BootNext`，提示手动选 U 盘（部分固件忽略 / 不持久 `BootNext` 时也需手动选盘）。最终确认后 `do_reboot` 复核系统盘号+DiskID、U 盘物理身份/盘符并重新定位应答文件/守卫/停止脚本；在发起关机前写 `armed.flag`；`InitiateSystemShutdownExW` 倒计时 20 秒；CommitWatcher 仅在 Windows 真正提交关机 / 重启的 `WM_ENDSESSION`（非注销）写 `commit.flag`。应用内取消撤销启动项与 U 盘令牌；倒计时结束 5 秒仍未观察提交时自动撤销启动项与 U 盘令牌并提示失败。外部中止（`shutdown /a`、杀进程、冷重启）无 commit → 守卫安全停止，但 `BootNext` / 启动项可能残留 |
| R5 | 分区方案可调整：系统分区“占满整盘”（扣除 Recovery 1024MB 与 64MB 尾余量）或自定义大小（C: 固定，下限 50GB）；Recovery 固定 1024MB 放最后 |
| R6 | **（本轮新增）自定义分区时支持添加任意多个新分区**：每个新分区可设置卷标、盘符（D–Z，自动避开已占用）、大小（GB）或“占满剩余”（仅最后一个数据分区）；可删除；实时预览与校验（容量、盘符重复、数量上限）。**上限：UEFI/GPT 10 个，Legacy/MBR 1 个**（Recovery 占一个主分区）。所有分区显式大小；安装阶段不写 `<Letter>`，盘符在进入新系统后由 specialize 与 FirstLogon 的 `Set-Partition` 按分区号补设（失败不影响安装） |
| R7 | 重装前三道确认：制作 U 盘 → 勾选已备份 → 最终确认框（列出被清除的分区与新布局，含恢复分区）；Ready 保存制作时 U 盘快照（盘号 / 型号 / 序列号 / 容量 / 总线 / 盘符）与系统盘号 + Disk ID + 容量、布局、镜像来源；重启前再次核对系统盘身份、复核 U 盘物理身份并重新定位 `autounattend.xml` / `guard.cmd` / `halt.cmd`（缺任一拒绝重启）；其它页面写盘 / 格式化同一 U 盘会清除 Ready；设置指纹（精确布局、镜像来源、系统盘身份、UEFI / 时区、目标 U 盘盘号等）变化须重新写入 |
| R10 | **系统外观选项**（一键重装 · 系统设置，默认关闭）：删除桌面快捷方式左下角的箭头；显示文件扩展名与隐藏文件。实现：安装介质 `sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd`（SYSTEM 权限，对所有用户生效）+ `autounattend.xml` 的 `FirstLogonCommands` 双重写入。`FirstLogonCommands` **始终生成**：含外观命令（如开启）、非空密码时的 `AutoLogonCount=0`，并异步启动 `sources\$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd`（等待约 20 秒后清理 Panther `unattend*.xml` / `Unattend\*.xml` / `UnattendGC\*.xml` 与带盘符 U 盘 `autounattend.xml` / `.rboot-bak*`；`Panther\*.log` 不删除）；specialize 也仅在同盘存在 `rboot\guard.cmd` 时删除盘根 `autounattend.xml` 及 `.rboot-bak*` |
| R9 | **（本轮新增）已有启动 U 盘可直接沿用**：若用户已有 Windows 安装 U 盘（本工具 / Rufus / 媒体创建工具制作），一键重装不必重新制作——只向其根目录注入 prepared 的 `autounattend.xml`、`rboot\guard.cmd`、`rboot\halt.cmd`（几秒，不清除 U 盘；按选项写入 `sources\$OEM$` 外观文件），并清除旧令牌；原有 `autounattend.xml` 备份为 `autounattend.xml.rboot-bak`（已存在则 `.rboot-bak.1` / `.2`…，不覆盖旧备份；RBoot 旧应答直接替换），`guard.cmd` 等由 RBoot 覆盖；检测 UEFI 启动文件与可用版本。NTFS / exFAT 或缺少 `\EFI\BOOT` 的已有盘在 UEFI 下警告并转手动引导（不写 `BootNext`）；Ventoy 等镜像引导盘不支持 |
| R8 | 无人值守设置：版本（当前系统 EditionID 属于所选大版本时优先同 EditionID 映像，Home 子版本不含时可能需重新激活）、语言（**安装界面语言由镜像决定**；系统语言 / 输入法只影响区域 / 输入法）、本地账户（**空密码不生成 AutoLogon**，非空密码一次性自动登录并清零 `AutoLogonCount`；密码 ≤127 字符且不含控制字符）、计算机名、是否绕过 Win11 检查 / 联网（`BypassNRO` 仅对旧版有效；另写 `HideOnlineAccountScreens` / `HideWirelessSetupInOOBE`） |

### 2.3 硬盘格式工具（页面：磁盘工具）
| 编号 | 需求 |
|---|---|
| F1 | **（本轮新增）展示全部本地磁盘**：内置硬盘、固态、USB 移动硬盘等一律列出，并显示容量、总线类型、分区占比小条；系统盘 / 本程序所在盘 / 承载引导分区（GPT ESP / MBR `0xEF` / 活动分区 `0x80`）的其它非 USB 盘以“受保护·只读”标记，可查看但不可格式化（保护判定失败时全部磁盘受保护）；这类内置盘会被拒绝整盘重建 / 分区格式化 |
| F2 | 整盘重建（清空并重新分区）或仅格式化某个分区；NTFS / exFAT / FAT32。整盘重建的 FAT32 使用自写格式化器，不受 32GB 限制且**恒为快速格式化**（不显示“完整格式化”选项）；仅格式化分区模式走 Windows `FormatEx`，FAT32 仍受 32GB 限制。GPT 整盘 NTFS / exFAT 可使用完整容量（含 >2TiB）；FAT32 受 32 位扇区计数限制（512e 约 2TiB、4Kn 约 16TiB），MBR 恒为 32 位 LBA（512e 约 2TiB、4Kn 约 16TiB），超出时告警且仅使用可表示范围。整盘重建 MBR 时仅 USB 目标写活动标志 `0x80`，内置数据盘写 `0x00`（GPT 忽略）；GPT 整盘重建不创建 MSR 分区；`FormatEx` 后 MBR 类型字节 / GPT 分区类型不符只告警、不自动改写；`FormatEx` 无超时、取消后可能“已完成或部分完成”。读取所选磁盘分区信息失败时阻止格式化并提示刷新 |
| F3 | **磁盘工具分区方案默认 GPT**，可选 MBR；卷标（FAT32 为 ASCII 大写 ≤11 字符；exFAT ≤11 个 UTF-16 码元；NTFS 仅过滤 `"*/:<>?\|` 与控制字符、≤32 码元）、快速格式化（整盘 FAT32 恒快速） |
| F4 | 操作前展示将被清除的分区并确认；非 USB 的内置盘有额外红色警示 |

### 2.4 在线 ISO 下载（页面：下载 ISO）
| 编号 | 需求 |
|---|---|
| D1 | 独立功能页面（顶部导航“下载 ISO”）：默认保存到当前用户 `Downloads`（`%USERPROFILE%\Downloads`），可更改下载目录或恢复默认；下载任务独立于启动盘/重装任务，可切换页面继续操作；下载未结束（运行或暂停）时阻止关闭窗口 |
| D2 | 微软官方在线下载：`software-download-connector` 接口，获取 `download.prss.microsoft.com` 及子域官方直链；仅允许 `https://`；重定向逐跳校验主机白名单；版本 / 语言 / 架构选择；断点续传；长度校验与 SHA-256；缺 `Content-Length` / 异常 206 / 416 未知总长 fail-closed；架构不匹配不回退；仅支持 `http://` 代理，SOCKS 等提前明确报错；错误 URL 脱敏；受微软接口反滥用限制 |
| D3 | 下载交互：进度与速度展示；底部主按钮随状态变化（开始下载 → 暂停下载 → 继续下载 → 完成后去制作启动盘）；**暂停/继续**（暂停停止读写并保留 `.part`，继续从当前任务恢复）；**取消**（进度面板内，停止下载并清理未完成的 `.part`）；失败保留 `.part`，点“重试下载”可续传；目标 ISO 已存在且无 `.part` 时直接使用不重复下载；完成后自动选中为启动盘/重装本地镜像、填入 SHA-256，并刷新 Downloads 列表 |

- 布局：**原生 Windows 标题栏** + 顶部一层任务导航（启动盘 / 一键重装 / 下载 ISO / 磁盘工具；右侧“帮助”“日志”）+ 单列内容 + 底部决策栏；不再使用活动栏 / 二级侧栏 / 彩色状态栏 / 窗口内功能枚举。
- 设计哲学（详见 `docs/UI_DESIGN.md`）：**一块盘，一个决定；一页一任务、一屏一个主按钮；说对象和后果，不讲原理；同一事实只说一次；危险按对象分级**。
- 配色：浅色“安静的安装向导”（画布 `#F4F6F8`、卡片 `#FFFFFF`、文字 `#1B1F24`、强调 `#0F6CBD`、危险 `#C42B1C`、警告 `#8A5A00`、成功 `#0F7B3E`）；一屏一个实心主按钮；U 盘目标用主色，系统盘/内置盘与阻断才用红色。
- 工作区内容超出时必须有可见、可拖动的滚动条，滚轮可用。
- **启动盘**：3 步（目标 U 盘 → Windows 镜像 → 写入选项）；U 盘列表进入页面第 1 步；ISO 默认 Downloads 列表（选中行单选高亮；外部 ISO 以“其他位置”行显示；SHA-256 默认折叠）；设备/镜像都选定后决策栏显示“将清空/将写入”。
- **一键重装**：两阶段三步向导（安装盘 → 磁盘与分区 → 系统设置；制作完成进入 Phase 2 Ready）；系统盘“重启后将清空”摘要常显（布局步骤由“将被清空的硬盘”面板承担）；Ready 显示“尚未清空任何东西”、引导方式、系统盘/布局/警告与备份勾选；主按钮“重启并清空系统盘”在勾选前禁用。
- **下载 ISO**：无侧栏；版本/语言 → 保存位置 → 进度/结果；主按钮随状态变化；完成/失败/取消只在内容区展示一次详情。
- **磁盘工具**：目标磁盘列表在页面第 1 步（系统盘/引导盘“受保护”只读；不自动选中内置数据盘；仅唯一可写 USB 可自动选中）；清空方式/文件系统/分区表/卷标/快速格式化；非 USB 内置盘需额外勾选，主按钮用红色；确认框列出现有分区与后果。
- **帮助**：顶部“帮助”打开应用内说明（原理、守卫/令牌、手动引导、下载校验、受保护盘、管理员与日志、已知限制）；主界面只保留当前可行动的信息；帮助打开时替换整个界面，点击遮罩或关闭按钮退出。
- 决策栏始终展示“将清空/将写入/还差什么”；缺项只在此处说一次；结果与全部警告由结果条显示，不截断。
- **倒计时全局阻塞**：倒计时期间禁止切换页面、启动新任务、拖入 ISO；内容区变暗并拦截鼠标；决策栏与 Ready 内容显示倒计时；关闭窗口被系统消息框拦截并提示先取消；倒计时内可点击“取消重启”；倒计时结束 5 秒仍无关机提交时自动撤销启动项与 U 盘令牌并显示失败提示。
- **任务期间保护**：任务进行中禁止关闭窗口；通过隐藏顶层窗口 + `ShutdownBlockReasonCreate` 拒绝 `WM_QUERYENDSESSION`，阻止系统关机 / 注销并在系统界面显示原因，任务结束（包括取消 / 失败）后自动释放；不扫描磁盘、不改选中项。
- **单实例**：同一时间只允许一个 RBoot 实例；第二个实例提示后退出。
- Boot / Format 结果栏显示全部警告。

## 4. 安全需求（不可妥协）

1. 系统盘 / 本程序所在盘 / 承载引导分区（GPT ESP / MBR `0xEF` / 活动分区 `0x80`）的其它非 USB 盘永不可写；始终扫描所有非 USB 物理盘；保护判定失败时所有磁盘受保护。
2. 所有破坏性操作先弹窗确认；写入前二次核对设备身份；打开最终写句柄后再次核对身份与保护集；释放锁并挂载后再次复核目标盘身份 / 保护集 / 卷起始偏移与分区表。
3. 一键重装的 WinPE 阶段必须先核对 `armed` + `commit` 令牌、固件模式、Disk ID 与“非 USB”；通过后在倒计时前消耗令牌；任何检查失败或守卫缺失 / 损坏时都不返回 Setup（`SAFETY STOP` 约 60 秒后 `wpeutil shutdown` + 原地等待，或 `halt.cmd` 无限等待）。
4. 令牌生命周期：制作 / 注入只写 prepared 文件并清除旧令牌；最终确认重启时（复核系统盘与 U 盘后）写 `armed.flag`；只有 Windows 真正提交关机 / 重启（非注销）时才写 `commit.flag`；应用内取消 / 失败 / 外部中止无 commit，守卫安全停止；取消时撤销 `BootNext` / `Boot####` 与 U 盘 `armed` / `commit`。
5. 错过启动 / 固件忽略 `BootNext` 时 U 盘可能保留 `armed` + `commit`：再次使用前必须重新写入应答文件（清旧令牌）或手动删除 `rboot\armed.flag` 与 `rboot\commit.flag`，否则下次手动引导仍可能清盘（文档已明确提示）；仅注销不写 `commit.flag`，不消耗令牌。
6. 单一实例、倒计时全局阻塞、Ready 快照 / 设置指纹失效、明文清理（成功安装后自动清理 Panther / U 盘备份；失败或提前拔盘需手动清理；空密码不自动登录）。

## 5. 非功能需求

- 单文件、静态链接；大文件读写使用受控缓冲；异常可中断并给出明确信息。
- 同一时间只允许一个 RBoot 实例（避免互相清理启动项 / 争用令牌）。
- 不依赖第三方运行时；仅使用 Windows 自带组件（virtdisk、wimgapi、fmifs、diskpart、bootsect 来自镜像）。

## 6. 实现状态对照

> 状态截至 0.1.4（2026-12-15）。Win10 Legacy BIOS 的 WinPE / Setup / Recovery / FirstLogon 已在 Hyper-V Gen1 VM 中端到端验证；UEFI/GPT、Win11 24H2+ 与真实物理 U 盘尚未实机验证。相关条目“已实现”指代码与单元测试层面，具体见 README / REINSTALL_GUIDE 的已知限制与 TEST_REPORT 5.3。

| 需求 | 状态 |
|---|---|
| B1 本地 ISO 来源（Downloads 默认列表 / 从其他目录选择 / 拖入） | 已实现（默认扫描当前用户 Downloads 的 `.iso`；列表点击选择；从其他目录选择与拖入；外部 ISO 以“其他位置”行显示；扫描有单测） |
| D1–D3 独立在线 ISO 下载（默认 Downloads、进度、暂停/继续、取消） | 已实现（独立“下载 ISO”页，主按钮随状态变化；默认/更改/恢复默认保存位置；进度/速度；暂停保留 `.part` 并可继续；取消清理 `.part`；失败保留 `.part` 可续传；完成自动选中并填 SHA-256；有暂停/取消循环单测与 UI 冒烟；真实 8GB 完整下载受网络限速/接口反滥用影响未跑完） |
| B2 USB 排除 / 卷锁卸载 / 二次核对 | 已实现（物理盘非句柄独占；保护判定 fail-closed；挂载后复核卷起始） |
| B3 分区方案默认按固件 | 已实现：启动盘页 UEFI→GPT、Legacy→MBR；重装 U 盘按固件自动；磁盘工具默认 GPT |
| B4 `install.wim` >4GB 拆分 | 已实现（仅 `install.wim`；ESD / solid WIM 读取 flags 已补；>4GB `install.esd` 不支持拆分） |
| B5 ISO 释放 / Legacy 引导码 | 已实现（依赖镜像内 `bootsect.exe`，未验签；失败警告在结果栏显示） |
| B6 进度 / 取消 / 错误提示 | 已实现；Boot / Format 结果栏显示全部警告；WIM 拆分、整盘 NTFS / exFAT 不可靠取消；`FormatEx` 无超时 |
| R1 unattend 生成与写入 | 已实现（写入 `autounattend.xml` / `guard.cmd` / `halt.cmd`，prepared 清旧令牌；259 字符上限有回归测试；无 XSD 校验脚本） |
| R2 全盘清盘布局（含 Recovery） | 已实现（显式 `<Size>`、不用 `<Extend>`、Recovery 1024MB 最后、Legacy/MBR 最多 1 数据分区；Win10 Legacy VM 已验证 Setup/Recovery；UEFI/GPT 与 Win11 24H2+ 未实机验证） |
| R3 守卫 / 令牌 / Disk ID | 已实现（armed+commit、固件未知仅警告、非 USB、倒计时前消耗令牌、10 秒清盘倒计时、失败约 60 秒 shutdown + hold、`token_check_command` + `halt.cmd` fail-closed；Win10 Legacy VM 已验证守卫/令牌；UEFI/Win11 未端到端验证） |
| R4 一次性启动项 + 倒计时重启 | 已实现（仅 UEFI + FAT + EFI 且 auto_boot 写 BootNext；CommitWatcher 仅真实关机 / 重启写 commit；20 秒内应用内取消 / 5 秒宽限清理；Legacy 手动选盘；外部中止无 commit 安全停止；CommitWatcher/ShutdownGuard 与 BootNext 接管未实机） |
| R5 分区方案可调整（含 Recovery） | 已实现（“占满整盘”扣除 Recovery 与尾余量） |
| R6 多分区编辑器 + 盘符 | 已实现（GPT 10 / MBR 1；显式大小；盘符进入新系统后按分区号补设） |
| R7 三道确认 + 重启前核对 | 已实现（Ready 快照 / 设置指纹；核对系统盘与 U 盘身份，重新定位应答文件 / guard / halt；其它页面写盘清除 Ready） |
| R9 已有启动盘注入 | 已实现（prepared 写入 + 清旧令牌；`.rboot-bak` 递增编号；NTFS / exFAT / 缺 EFI 警告并转手动；Ventoy 不支持） |
| R10 系统外观选项 | 已实现（FirstLogonCommands 始终生成，异步 `rboot-cleanup.cmd` 延迟清理 Panther / 备份 / 登录计数；Win10 Legacy VM 已验证延迟清理；外观 SetupComplete、UEFI/Win11 未实机验证） |
| R8 无人值守设置 | 已实现（EditionID 优先；界面语言由镜像决定；空密码不自动登录；密码校验；BypassNRO 仅旧版） |
| F1 磁盘工具展示全部磁盘（保护盘只读） | 已实现（承载 ESP / 活动分区的内置盘不可整盘重建 / 分区格式化；保护判定 fail-closed） |
| F2 整盘重建 / 仅格式化分区 | 已实现；分区模式 FAT32 受 32GB 限制，GPT NTFS / exFAT 支持 >2TiB；MBR 活动标志仅 USB 目标写 0x80；GPT 不创建 MSR；FormatEx 后 MBR 类型不符仅告警；整盘 FAT32 恒快速；布局读取失败阻止格式化；FormatEx 无超时 |
| F3 分区方案 / 卷标 / 快速格式化 | 已实现（磁盘工具默认 GPT；卷标按文件系统规范化；整盘 FAT32 恒快速） |
| F4 操作前确认与非 USB 警示 | 已实现 |
| 独立下载页与本地 ISO 列表（下载功能） | 已实现：顶部导航“下载 ISO”独立页面；启动盘/一键重装本地 ISO 默认列出 Downloads 并支持从其他目录选择；下载进度/暂停/继续/取消/完成/失败状态均有 UI 冒烟 |
| 安全需求 1–6 | 已实现（Win10 Legacy VM 已验证 WinPE 守卫/令牌/清盘/清理；CommitWatcher/ShutdownGuard 与 UEFI BootNext 未实机；Cancellation / 外部中止 / 残留令牌说明见指南；单实例、倒计时全局阻塞、Ready 失效已实现） |
| 界面按新需求重排（重装页分段标签、磁盘小条、倒计时阻塞、恢复分区预览） | 已被 2026-12-15 统一界面重构取代：见下一行与 `docs/UI_DESIGN.md` |
| **统一界面重构（本轮）**：浅色“安静的安装向导”、原生标题栏 + 顶部导航 + 单列 + 决策栏、应用内帮助、危险分层、ISO 单行选择、重装两阶段三步向导、磁盘工具不自动选中内置盘 | **已实现并完成 UI 冒烟**：67 项测试通过；管理态/非管理态、保护阻断、Boot/重装/下载/磁盘四页主要状态与确认框均已截图验证；详见 `TEST_REPORT.md` 第 8 节。未验证：倒计时/真实重启、真实写盘/格式化、UEFI/Win11 端到端、键盘完整可达性与帮助 Esc 关闭 |
| 构建与发布 | 已实现：MSRV Rust 1.100（锁定依赖 gpui 1.32 需要 1.93 + 1.100 的稳定 API；CI/Release 固定 1.100.1）、`--locked`、版本 / tag 一致性校验、发布前测试、zip 含指南与许可证、未签名提示、最小权限 |
| 文档一致性（README / 指南 / 需求） | 已按实现与实测修正；Win10 Legacy VM 已验证，UEFI/GPT 与 Win11 24H2+ 标注为未验证 |
