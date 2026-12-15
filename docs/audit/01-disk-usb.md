# 01 · USB / 磁盘安全与分区表审计

- 审计对象：`D:\Github\RBoot`（提交 `8986468`，2026-12-15）
- 范围：`src/usb.rs`、`src/disk.rs`、`src/diskinfo.rs`、`src/winutil.rs` 中与磁盘相关部分；并沿调用链核对 `src/writer.rs`、`src/formatter.rs`、`src/fat32.rs`、`src/fmt.rs`、`src/reboot.rs`、`src/unattend.rs`、`src/app.rs`、`src/app/*`、`src/main.rs`
- 方式：纯静态阅读 + 只读系统探测（不写盘、不格式化、不锁卷、不改 NVRAM、不重启、不修改任何源码或其它文件；只在 `docs/audit/01-disk-usb.md` 写本报告）
- 说明：本报告区分「代码/文档已证实」「按规范推导」「需实机验证」。无法确认的结论均显式标注，不臆测。

---

## 0. 结论速览（Top findings）

**未发现 Critical 级问题。** 保护盘判定、锁定/卸载顺序、写前身份核对、GPT 头/CRC/备份表/保护性 MBR 等核心实现整体正确，且 `DRIVE_LAYOUT_INFORMATION_EX` / `PARTITION_INFORMATION_EX` 的偏移与 144 字节步长经实测确认无误。主要问题集中在容量边界、系统盘识别、ARM64 架构识别与若干 fail-closed 缺口：

| 编号 | 级别 | 置信度 | 摘要 | 代码位置 |
|---|---|---|---|---|
| D-01 | **High** | 高 | GPT 分区长度被 `u32::MAX` 扇区截断：>2TiB 磁盘（512e）只建 2TiB 分区，**NTFS/exFAT 也受影响**；无告警；截断后分区尾失去 1MiB 对齐 | `src/disk.rs:252`（关联 `src/fat32.rs:57-59`、`src/formatter.rs:58-60`） |
| D-02 | **Medium** | 高 | 一键重装的「系统盘」取自可被进程/用户环境改写的 `%SystemDrive%`，而非受信任 API；环境被改写/异常时可导致**清错盘**，且 WinPE 守卫按同一错误 ID 校验，无法发现 | `src/diskinfo.rs:246-258`、`src/app/reinstall.rs:722-733, 902-908` |
| D-03 | **Medium** | 高 | `native_arch()` 用 `GetNativeSystemInfo()`；x64 版在 ARM64 上被仿真时返回 x64，导致 **ARM64 镜像被拒、x64 镜像被放行**（ARM64 UEFI 实际无法引导 x64 安装介质） | `src/diskinfo.rs:296-305`、`src/writer.rs:285-299`、`src/reboot.rs:150-159` |
| D-04 | Low | 高 | 引导分区保护仅在「系统盘本身没有引导分区」时扫描；`read_layout` 失败被当作「有引导分区」而跳过；USB 上的引导盘被排除；与 README「一律受保护」不符 | `src/usb.rs:266-268, 328-343` |
| D-05 | Low | 高 | 临时目录检测为 `if let Ok(...)` 尽力而为；无法解析时忽略，与 README「无法确认时拒绝」不符 | `src/usb.rs:444-449` |
| D-06 | Low | 中 | 格式化完成、`LockedDisk` 释放后才定位新卷；`mount_partition` 仅按「磁盘号 + 1MiB 偏移」匹配，后续文件拷贝/FormatEx 前未再核对设备身份 | `src/writer.rs:214-226, 232-259`、`src/disk.rs:392-398` |
| D-07 | Low | 高 | `mount_partition` 静默吞掉 `volumes_on_disk` 错误、忽略 `SetVolumeMountPointW` 返回值、只尝试一次盘符；超时提示归因不准 | `src/disk.rs:396, 409-421` |
| D-08 | Low | 中 | `query_descriptor` 固定 1024 字节缓冲且不检查 `STORAGE_DESCRIPTOR_HEADER.Size`/返回长度；描述符超长时可能截断（身份字段变空）或 `ERROR_MORE_DATA` | `src/usb.rs:107-130` |
| D-09 | Low | 中 | 身份校验依赖的序列号可能为空/通用；未纳入卷 GUID、设备实例 ID 等；同型号同容量且序列号为空的设备互换可能通过校验 | `src/usb.rs:414-427` |
| D-10 | Low | 高 | 最终读写句柄只复核身份，未再核对「受保护盘」；README 称最终句柄会核对「保护状态」 | `src/disk.rs:122-129, 154-164` |
| D-11 | Low | 高 | 保护性 MBR 的 EndingCHS 恒为 `0xFFFFFF`；UEFI 规范要求「可表示时填最后一个 LBA 的 CHS」，≤约 8.4GiB（512e）磁盘不完全符合（7GB 下限使其可能发生） | `src/disk.rs:255-263` |
| D-12 | Low | 高 | 4Kn 磁盘上 MBR 的 CHS 仍按 512 字节扇区计算 LBA；4Kn 上 Legacy BIOS 不可引导但界面未阻止；`sector_size` 查询失败时静默退回 512 | `src/disk.rs:224-242, 357-367`、`src/usb.rs:138-153` |
| D-13 | Low（兼容性风险，非确认缺陷） | 中 | GPT 启动盘使用 Basic Data 而非 ESP GUID：与 Rufus 标准 GPT+FAT32 Windows 安装盘一致，UEFI 可移动介质路径通常可引导；但规范/部分固件（如 InsydeH2O）存在兼容性风险；改 ESP 需同步改造卷发现/挂载逻辑 | `src/disk.rs:268-282` |
| D-14 | Low | 高 | 已有启动盘若 `uefi_boot=false`（非 FAT / 无 `\EFI\BOOT`），界面提示手动启动，但 `do_reboot` 仍走 `target_for_drive`（要么报「找不到重装 U 盘」，要么把 BootNext 指向 NTFS 分区） | `src/writer.rs:529-532`、`src/reboot.rs:162-190`、`src/app/reinstall.rs:904-915` |
| D-15 | Low | 高 | 启动盘页在 Legacy BIOS 主机上仍默认 GPT，且无警告/自动回落；REQUIREMENTS 状态表称「Legacy BIOS 主机自动回落 MBR」（仅重装页实现） | `src/app.rs:126-129, 167`、`src/app/boot.rs:93-97`、`docs/REQUIREMENTS.md:73` |
| D-16 | Low | 高 | 可预见的「磁盘过小 / FAT32 布局失败」在 `wipe_edges()` 之后才检测，失败时已破坏首尾 4MiB 数据 | `src/writer.rs:196-197`、`src/formatter.rs:67-68`、`src/disk.rs:214-222`、`src/fat32.rs:52-105` |
| D-17 | Low | 高 | 磁盘工具「整盘重建 GPT」只建一个 Basic Data 分区，未创建 MSR；微软 GPT 文档要求每个 GPT 盘包含 MSR（16MB） | `src/disk.rs:268-282`、`src/formatter.rs:66-74` |

> D-02 若把「进程环境变量可被父进程/脚本注入」纳入威胁模型，应升为 High；D-13 若目标主板包含严格固件，实机失败时应升为 Medium。

**经核查确认无误的关键点（详见第 2 节）：**

- `DRIVE_LAYOUT_INFORMATION_EX` / `PARTITION_INFORMATION_EX` 的字段偏移与 144 字节步长**正确**；实测本机 GPT 系统盘 4 个分区正好位于 48/192/336/480，返回 624 字节；GPT `DiskId`、分区 `PartitionId`、类型 GUID 与 `Get-Disk`/`Get-Partition` 逐项吻合。
- `STORAGE_DEVICE_DESCRIPTOR`（Vendor/Product/Serial/BusType/Removable）与 `DISK_GEOMETRY_EX.BytesPerSector`、`VOLUME_DISK_EXTENTS` 的偏移**正确**（实测 NVMe：BusType=17，BytesPerSector@20=512）。
- GPT 头全部字段（签名/版本/HeaderSize/MyLBA/AlternateLBA/FirstUsable=34/LastUsable/PartitionEntryLBA/条目数/条目大小/CRC）与保护性 MBR 的起始 CHS、类型 0xEE、起始 LBA=1、Size=min(total-1, 0xFFFFFFFF) 与 UEFI 规范一致；CRC32 实现为标准 IEEE，测试向量正确。
- MBR 的 disk signature、0x80 活动标志、类型字节、起始/结束 CHS（255/63 几何）、起始 LBA 与扇区数均正确；MBR 自身的 2TiB 限制由 LBA 字段宽度决定，属固有限制。
- 锁定顺序（只读核对 → 保护检查 → 枚举/拒绝跨盘卷 → 锁卷 → 卸载 → 打开最终读写句柄 → 再核对身份 → 整盘锁）正确；非 USB 盘 strict 模式绝不强制卸载；USB 盘锁失败才强制卸载。
- `path_disks` 对盘符、`\\?\Volume{GUID}`、UNC、网络映射盘、`canonicalize` 的处理方向正确；源镜像路径解析失败会 fail-closed。
- 枚举仅允许 USB 总线（发布版不启用 VHD 例外）；受保护盘判定失败时 `enumerate_all` 全部标为受保护、`verify_disk` 直接拒绝。
- 卷目录：实测 `FindFirstVolumeW` 会列出 ESP（即使无盘符）；`\\?\Volume{GUID}`（去尾部反斜杠）可打开并返回 extents；带尾部反斜杠以 access=0 打开失败（`ERROR_PATH_NOT_FOUND`），因此代码 `trim_end_matches('\\')` 的做法**正确**。

---

## 1. 方法、环境与只读实测

### 1.1 静态审计

逐行阅读上述源码与 README/REQUIREMENTS，沿调用链核对：`app.rs`（磁盘列表/任务启动）→ `formatter.rs` / `writer.rs` → `usb.rs`（枚举/保护/校验）→ `disk.rs`（锁/分区表/FAT32/挂载）→ `diskinfo.rs`（布局/系统盘/固件/架构）→ `winutil.rs`（句柄/IOCTL/对齐缓冲）→ `reboot.rs` / `unattend.rs`（Boot#### / DiskID 使用）。

### 1.2 只读系统探测（未写盘、未提权）

本机为非管理员会话，仅有一块物理盘：`Samsung SSD 980 PRO 1TB`，NVMe，GPT，分区 1=ESP(300MB, 无盘符)、2=MSR(16MB)、3=C:、4=D:。以 `CreateFileW(..., access=0)` 只读句柄调用查询类 IOCTL，结果如下（原始数据见附录 B）：

| 探测 | 结果 | 对审计的意义 |
|---|---|---|
| `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`（0x00070050） | 成功，返回 624 字节；`PartitionStyle=1`、`PartitionCount=4`；分区项位于 **48 / 192 / 336 / 480**；`num=1..4`、偏移、长度、类型 GUID、`PartitionId` 与 `Get-Partition` 完全一致；`DiskId` 字节按 `fmt_guid` 输出 `{4D88C5AA-C104-45A0-AC32-5F0F084FB543}`，与 `Get-Disk.Guid` 一致 | 证实 `DRIVE_LAYOUT_INFORMATION_EX` 的 48 字节头、GPT 联合体偏移（`DiskId@8`、`StartingUsableOffset@24`、`UsableLength@32`、`MaxPartitionCount@40`）与 **144 字节步长**；证实 `fmt_guid` 混合端序正确 |
| `Get-Partition` | 偏移/大小/GUID：C: 332398592/499289948160、D: 499622346752/500581793792；ESP GUID `{6112C0DC-AF21-4F3F-9902-79A3693BBF9D}`、MSR GUID `{14746525-...}` 等 | 与上文 IOCTL 解析逐项对照 |
| `IOCTL_STORAGE_QUERY_PROPERTY`（0x002D1400） | 成功，返回 396 字节；`Size=396`、`Version=40`、`Removable@10=0`、`VendorIdOffset@12=0`、`ProductIdOffset@16=57`、`SerialNumberOffset@24=139`、`BusType@28=17`；按偏移读出 product=`Samsung SSD 980 `、serial=`0025_38B3_11B0_BD53.` | 证实 `query_descriptor` 的 `out[10]`、`u32_at(12/16/24/28)` 偏移与 BusType 枚举正确；本机描述符 396 字节 < 1024 |
| `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX`（0x00070060） | 成功，返回 112 字节；`BytesPerSector@20=512`、`DiskSize@24=1000204886016` | 证实 `sector_size` 读取偏移 20 正确，磁盘长度 64 位无截断 |
| `FindFirstVolumeW` + `GetVolumePathNamesForVolumeNameW` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` | ESP 卷 `\\?\Volume{6112C0DC-...}\` 被 `FindFirstVolumeW` 列出；`GetVolumePathNamesForVolumeNameW` 返回空（无盘符，ret=1）；以 `\\?\Volume{GUID}`（无尾 `\`）打开成功，extents：`num=1, disk=0, start=1048576, len=314572800`；带尾 `\` 以 access=0 打开失败（err=3） | 证实 ESP 会出现在 `volumes_on_disk` 的枚举中；证实 `trim_end_matches('\\')` 后打开卷 GUID 的方式可行；ESP 确实没有盘符 |
| `IOCTL_DISK_GET_LENGTH_INFO`（access=0） | 失败（需读权限/管理员） | 只读探测限制；`disk_length` 用 `GENERIC_READ`，应用以管理员运行；本次未实测 |
| `diskpart` | 非管理员无法运行；未能获得 `uniqueid disk` / `detail disk` 的真实输出 | `disk_id` 输出格式（大小写/花括号/前导零）与总线文本本地化列入「需实机验证」 |

### 1.3 审计限制

- 未运行 `cargo test` / e2e VHD 测试（避免产生构建与测试文件，也避免任何写盘/锁卷行为）；测试代码仅作静态核对。
- 无第二块物理盘、无 USB 盘、无 >2TB 盘、无 4Kn 盘、无 ARM64 主机，相关结论为代码/规范推导，已列入第 4 节。
- 未在真实 WinPE / UEFI 固件中运行；守卫脚本、BootNext、真实 UEFI 引导未实测。

---

## 2. 检查过的操作与结论（含确认无误项）

### 2.1 设备枚举与受保护盘 fail-closed（`src/usb.rs`）

| 检查项 | 结论 | 依据 |
|---|---|---|
| 枚举范围 | `enumerate_all` 扫描 `PhysicalDrive0..63`，只读打开；`disk_length==0` 的空读卡器跳过；枚举结果含总线/可移动标志/盘符/扇区大小 | `src/usb.rs:353-399`；`enumerate` 仅保留 `bus_allowed`（USB=7；VHD=15 仅调试版且 `RBOOT_ALLOW_VHD=1`）`src/usb.rs:72-76, 347-349, 403-405` |
| 受保护盘 | 1) `GetSystemWindowsDirectoryW` 取得 Windows 目录 → `path_disks` 映射物理盘，解析不到至少一块盘即 `Err`；2) `%SystemDrive%`（尽力）；3) 当前 exe 所在盘（解析失败即 `Err`）；4) 系统盘若为文件虚拟盘（bus=15）则 `Err`；5) 系统盘不含 ESP/活动分区时，扫描非 USB 盘保护承载引导分区的盘 | `src/usb.rs:279-345`。使用 API 而非环境变量取 Windows 目录（第 292-304 行）这一点正确，与 `diskinfo::system_disk` 形成对比（见 D-02） |
| fail-closed | `protected_disks()` 失败时 `enumerate_all` 把所有盘标成 `is_protected=true`（`include_protected=false` 时全部不列出）；`verify_disk` 直接 `?` 拒绝；`lock_disk` 再次 `protected_disks()?` 并拒绝 | `src/usb.rs:273-277, 354-356, 374-377, 431-435`；`src/disk.rs:127-129`；UI 横幅 `src/app/boot.rs:123-136` |
| 启动盘列表过滤 | `self.disks = all.iter().filter(!is_protected && bus_allowed)`；系统盘不出现；格式化页则展示全部磁盘并给受保护盘打标记 | `src/app.rs:365`；`src/app/format_page.rs:106-119, 154-178` |
| 保护检查时点 | `verify_disk`（写前）→ `lock_disk` 起始（只读句柄前）→ 最终读写句柄（仅身份）；见 D-10 | `src/disk.rs:122-129, 154-164` |
| 盘符→盘 | `letter_disks_checked` 打开 `\\.\X:`，`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`；失败即 `Err` | `src/usb.rs:178-184, 156-175` |
| 跨盘卷/动态卷 | `volumes_on_disk` 若某卷同时在目标盘与其它盘有 extent → `Err`；`system_disk` 要求系统盘唯一 | `src/disk.rs:91-108`；`src/diskinfo.rs:246-258`；`src/usb.rs:299-304` |
| 路径→盘 | `canonicalize` 优先，失败回退 `std::path::absolute`；处理 `\\?\Volume{GUID}`、`\\?\UNC`、`\\`（网络）、`DRIVE_REMOTE`；无法判定返回 `Err` | `src/usb.rs:216-251` |

**保留意见（D-04）**：第 5 步只在系统盘没有引导分区时执行，且 `read_layout` 失败经 `unwrap_or(true)` 被当作「系统盘已有引导分区」而跳过；扫描还显式跳过 USB。这使「引导分区在其它盘」的保护并不像 README 第 62 行声称的那样无条件。详见 D-04。

**确认无误**：枚举/日志/列表不会对受保护盘发起写操作；保护判定失败时不会「放行全部」，而是「拒绝全部」。

### 2.2 路径→物理盘映射与卷 extents（`src/usb.rs:156-251`）

- `VOLUME_DISK_EXTENTS` 布局：`NumberOfDiskExtents@0`、`DISK_EXTENT` 从偏移 8 开始、每项 24 字节（`DiskNumber@0`、`StartingOffset@8`、`ExtentLength@16`）。代码 `base = 8 + i*24`、`u32@base`、`u64@base+8`、`u64@base+16` 正确；实测返回 32 字节、1 个 extent，解析得到 disk=0/start=1048576/len=314572800 与 `Get-Partition` 一致。
- `path_disks` 的保护语义正确：解析失败返回 `Err`，调用方（`verify_disk` 的 `extra_paths`、`protected_disks` 的 Windows/exe 路径）会拒绝；UNC/网络映射返回 `Ok(空)`（视为不在本地盘）；`\\?\Volume{GUID}` 通过卷 GUID 打开取 extents（实测可行）。
- `canonicalize` 会解析符号链接/junction/subst，并把普通路径变成 `\\?\C:\...`；`\\?\UNC\...` 会被识别为 UNC。对「卷挂载到文件夹（无盘符）」时是否返回 `\\?\Volume{GUID}\...`，代码有对应分支，但本机无此类挂载点，**未实测**（列入第 4 节）。
- 潜在 fail-open 细节：
  - 把任何 `\\` 开头（除 `\\?\` 已剥离）的路径当作网络位置；若 `\\.\...` 设备路径无法被 `canonicalize` 且回退 `absolute` 后仍以 `\\.\` 开头，会被视为「不在本地盘」而非 `Err`（`src/usb.rs:226-228`）。实际 ISO/临时目录是普通文件路径时 `canonicalize` 通常成功，风险低；建议对 `\\.\` 明确拒绝。
  - 临时目录检测见 D-05。
- `letter_disks`（宽松版）只用于显示/候选盘符；安全判定使用 `_checked` 版，合理。`disk_letters` 对每个盘符反复打开卷，属性能问题，不影响安全。

### 2.3 设备身份校验与写前复核（`src/usb.rs:414-455`、`src/disk.rs:117-166`）

- `query_descriptor` 的 `STORAGE_DEVICE_DESCRIPTOR` 偏移经 windows-sys 结构定义与实测双重确认：
  - `Version@0, Size@4, DeviceType@8, Modifier@9, Removable@10, CmdQueue@11, VendorIdOffset@12, ProductIdOffset@16, ProductRevisionOffset@20, SerialNumberOffset@24, BusType@28`（`src/usb.rs:121-129` 使用 10/12/16/24/28，正确）。
  - 实测本机：`BusType=17`（NVMe）、`ProductIdOffset=57`、`SerialNumberOffset=139`，字符串按偏移读出正确。
- `check_identity` 比较：总线、容量（`IOCTL_DISK_GET_LENGTH_INFO`，64 位）、vendor、product、serial；`require_usb=true` 时要求 `bus_allowed`。在 `verify_disk`（只读句柄）与 `lock_disk`（卸载后最终读写句柄）各调用一次，满足「写前二次核对」。`lock_disk` 起始还再做一次保护检查。
- `verify_disk`：受保护盘列表失败即拒绝；`extra_paths` 解析失败即拒绝；目标盘上的路径拒绝；临时目录尽力检查（D-05）；返回更新后的 `sector_size`/`letters`。
- 保留意见：
  - 序列号可能为空/通用；同型号同容量且序列号相同的设备互换时，身份校验可能通过（D-09）。
  - `query_descriptor` 缓冲固定 1024 且不校验 `Size`（D-08）。
  - 最终读写句柄不再检查受保护列表（D-10）。

### 2.4 卷锁定、卸载与 strict 行为（`src/disk.rs:91-166`）

| 步骤 | 结论 |
|---|---|
| 严格模式定义 | `strict = disk.bus != 7 && !(debug_assertions && bus == 15)`：USB 盘允许在锁失败时强制卸载；其它盘（内置/外置硬盘、VHD 发布版）锁失败即中止，绝不强制卸载。符合 README「非 USB 磁盘要求干净锁定卷，绝不强制卸载」 |
| 卷枚举 | `volumes_on_disk` 用 `FindFirstVolumeW` 遍历所有卷；`open_query`/`volume_extents` 失败则跳过；若某卷 extents 同时含目标盘与其它盘 → `Err`，在任何锁定/写之前中止（防动态卷/存储空间被拆散） |
| 锁定 | `FSCTL_LOCK_VOLUME` 重试：strict 30 次×500ms，USB 10 次×500ms；strict 失败直接返回错误；USB 失败仅记录后继续强制卸载。随后 `FSCTL_DISMOUNT_VOLUME`（失败向上返回错误） |
| 卷句柄保持 | `_volumes: Vec<Handle>` 持有到 `LockedDisk` 释放，保持锁/卸载状态 |
| 最终句柄 | 所有卷卸载后才以 `GENERIC_READ|GENERIC_WRITE` + `FILE_FLAG_NO_BUFFERING|FILE_FLAG_WRITE_THROUGH` 打开物理盘；再 `check_identity`；再尝试整盘 `FSCTL_LOCK_VOLUME`（忽略失败，部分驱动不支持） |
| 顺序正确性 | 正确：先只读核对，再卸载，再开最终句柄并复核，避免「核对后设备被替换」。Rufus 同样把最终 RW 句柄放在清理/重读之后；本实现的顺序是安全的 |
| 边界 | `volumes_on_disk` 对打不开/取不到 extents 的卷直接跳过，因此「跨盘卷」检测可能漏掉这类卷；属低概率（`src/disk.rs:96-97`）。ESP 卷会被枚举（实测）并能以 `\\?\Volume{GUID}` 打开；Windows 11 对 ESP/MSR 的锁行为更积极，若目标盘上存在 ESP（例如磁盘工具处理带 ESP 的副盘），strict 锁可能因 ESP 被占用而中止；这是保守行为，但需实机验证（第 4 节） |

**确认无误**：写操作期间 `LockedDisk` 独占物理盘；卷句柄保持；路径/镜像/临时目录/身份/保护均在写前核对。

### 2.5 MBR 写入（`src/disk.rs:224-242`、`src/disk.rs:357-367`）

| 字段 | 代码 | 结论 |
|---|---|---|
| 磁盘签名 | `mbr[440..444] = random_bytes::<4>()` | 正确；随机 4 字节，理论上可为 0（概率极低），无功能问题 |
| 分区项位置 | `446..462` | 正确 |
| 活动标志 | `e[0] = 0x80` | 正确（Legacy BIOS 需要；UEFI 忽略） |
| 起始 CHS | `lba_to_chs(start)`，`start=2048` → `[32,33,0]` | 正确（255 头/63 扇区几何；测试 `disk.rs:436-439` 也验证 2048 与 u32::MAX） |
| 类型 | `e[4] = mbr_type`（启动盘恒 0x0C；磁盘工具 FAT32=0x0C、NTFS/exFAT=0x07） | 正确；启动盘用 0x0C 与微软安装 U 盘一致 |
| 结束 CHS | `lba_to_chs(start + count - 1)`；超过 1023 柱面返回 `[FE,FF,FF]` | 正确（标准最大 CHS） |
| 起始 LBA / 扇区数 | `start as u32`、`count as u32` | 正确；`count` 已向下按 1MiB 对齐且 ≤ `u32::MAX`，`start=2048`，`start+count-1 ≤ 0xFFFFFFFF`，无溢出（4TB 盘：start 2048 + count 4,294,965,248 → 结束 LBA 0xFFFFFFFF） |
| 容量上限 | `max_sectors = (total - start).min(u32::MAX)` | MBR 固有限制（结束 LBA 32 位）；只使用前 2TiB。FAT32+MBR 超 2TiB 时 `formatter.rs:58-60` 有日志提示；**MBR+NTFS/exFAT 无提示**（并入 D-01 的告警缺口） |

### 2.6 GPT 写入（`src/disk.rs:243-313`）——逐字段核对

对照 UEFI 规范 2.11 §5.2.3（保护性 MBR）与 §5.3（GPT 头/条目/备份）：

| 项 | 规范/要求 | 代码 | 结论 |
|---|---|---|---|
| 保护性 MBR | 位于 LBA0；单分区；OSType=0xEE；StartLBA=1；Size=磁盘扇区数-1，过大则 0xFFFFFFFF；StartingCHS=0x000200；EndingCHS=最后 LBA 的 CHS 或 0xFFFFFF；55AA | `disk.rs:255-266`：`e[1..4]=00 02 00`；`e[4]=0xEE`；`e[5..8]=FF FF FF`；`e[8..12]=1`；`e[12..16]=min(total-1, u32::MAX)`；`510=55h,511=AAh`；`e[0]` 保持 0（不活动） | **正确**，仅 EndingCHS 恒 0xFFFFFF 的规范细节见 D-11；0xEE 活动标志为 0 符合 gptfdisk 警告要求 |
| GPT 头位置 | 主表 LBA1；备份表最后 LBA | `last_lba=total-1`；主头写 LBA1，备份头写 `last_lba` | 正确 |
| 签名/版本/头大小 | `EFI PART`；0x00010000；92 字节 | `h[0..8]`、`h[8..12]`、`h[12..16]` | 正确 |
| HeaderCRC32 | 置 0 后对 HeaderSize（92）字节 CRC32 | `h[16..20]` 先为 0；`crc32(&h[0..92])` 写入 `h[16..20]` | 正确 |
| MyLBA / AlternateLBA | 互指 | 主 `(1, last_lba)`；备份 `(last_lba, 1)` | 正确 |
| FirstUsable / LastUsable | 主表后第一个可用；备份表前一个可用 | `first_usable=2+table_sectors`（512e=34，4Kn=6）；`last_usable=last_lba-table_sectors-1`（512e=total-34，4Kn=total-6） | **正确**；与 Rufus 的 34/33 预留一致 |
| DiskGUID | 16 字节 | `random_bytes::<16>()` | 正确（唯一性足够，非密码学随机；见信息项） |
| PartitionEntryLBA | 主=2；备份=最后 LBA-table_sectors | `make_header(1,last_lba,2)`；`make_header(last_lba,1,last_lba-table_sectors)` | 正确 |
| 条目数/条目大小 | 128 / 128 | 128 / 128 | 正确 |
| 条目数组 CRC | 对 128×128=16384 字节 | `crc32(&entries)`（16384 字节，未用条目为 0） | 正确；备份数组写同样字节 |
| 条目字段 | PartitionTypeGUID@0、UniqueGUID@16、StartingLBA@32、EndingLBA@40、Attributes@48、Name@56..128（UTF-16LE，72 字节） | `entries[0..16]`、`16..32`、`32..40`、`40..48`、`48..56`（0）、`56..` 写 `"Windows USB"` | 正确；`PartitionId` 随机 16 字节；名称 UTF-16LE 无 BOM |
| 分区类型 | Basic Data `EBD0A0A2-B9E5-4433-87C0-68B6B72699C7` 字节序 `A2 A0 D0 EB E5 B9 33 44 87 C0 68 B6 B7 26 99 C7` | `disk.rs:272-275` 完全一致 | 字节序正确；是否应为 ESP 见 2.11 与 D-13 |
| 对齐 | 1MiB 起始；结束按 1MiB 向下对齐 | `start=ALIGN/ss`（512e=2048）；`part_end=((last_usable+1)/align*align)-1`；`count` 截断后 `part_end` 重算 | 正常容量下正确；**截断后丢失对齐（D-01）** |
| 写入顺序 | 先备份、再主表、最后 PMBR | 备份条目 → 备份头 → 主条目 → 主头 → PMBR | 正确；注释「看起来仍是空盘」在写完备份头后并不严格成立（信息项） |
| 4Kn | 表 16KiB=4 扇区；FirstUsable=6；LastUsable=total-6；条目 LBA 2；备份表在 last_lba-4 | 代码以 `table_sectors=16384/ss` 计算，全部按 `ss` 写入 | **按代码推导正确**；无 4Kn 实机 |
| 备份表位置 | 末 LBA 之前 table_sectors 个扇区；备份头在末 LBA | `last_lba - table_sectors` 写 entries；`last_lba` 写 header | 正确 |

**结论**：GPT 头、CRC、备份表、保护性 MBR（除 EndingCHS 细节）、4Kn 推导均正确；**唯一实质性缺陷是分区长度 `min(u32::MAX)` 截断（D-01）**。此外，磁盘工具「整盘重建 GPT」未创建 MSR（D-17）；启动盘/安装介质不建 MSR 与 Rufus 及微软安装介质实践一致（D-13）。

### 2.7 容量边界：>2TB、4Kn 与 FAT32 上限

- **>2TiB（512e）**：`write_partition_table` 的 GPT 分支在 `src/disk.rs:252` 将 `count` 上限设为 `u32::MAX` 扇区，即 `4,294,967,295 × 512 = 2,199,023,255,040 B = 2TiB − 512B`。4TB 盘（约 3.64TiB）上实际得到约 2TiB 分区；剩余约 1.64TiB（约 1.8TB 十进制）未分配；同时 `part_end` 被重算为 `start+count-1`，**不再满足 1MiB 尾对齐**。NTFS/exFAT 也走同一分支，因此同样被截断，而 UI/日志没有提示（日志只显示 2.2TB 大小）。这是 D-01。
- **MBR 的 2TiB 上限**是 32 位 LBA 的固有限制；4KB 扇区时 LBA 可表示到 16TiB。`formatter.rs:58-60` 仅在 `FAT32 + MBR` 时打印日志，`MBR + NTFS/exFAT` 在 >2TB 时没有提示（告警缺口并入 D-01）。
- **4Kn**：`sector_size` 接受 4096（`src/usb.rs:149`），GPT 布局、条目、备份、FAT32 参数均按 4096 计算；`fat32::plan` 接受 4096。**但**：MBR 的 CHS 仍按 LBA 当 512 字节扇区计算（`lba_to_chs`）；4Kn 上 Legacy BIOS 本身不可引导，而界面没有阻止；`sector_size` 查询失败时静默取 512（D-12）。
- **FAT32 上限**：`fat32::plan` 在 `src/fat32.rs:57-59` 明确拒绝 `total_sectors > u32::MAX`。因此 GPT 的 `u32::MAX` 截断与 FAT32 的 32 位 `TotSec32` 上限一致；但把该限制强加给 NTFS/exFAT 没有依据。且 4Kn 下 `u32::MAX` 扇区对应 16TiB，与 FAT32 实际可寻址范围也不同，说明当前实现没有区分「文件系统上限」与「GPT 上限」。
- **2TiB FAT32 在 Windows 上的可挂载性**：FAT32 理论最大 2TB 来自 32 位扇区计数（512e）；Windows 传统上只能**格式化** ≤32GB，但可挂载更大的 FAT32（微软旧文档；Windows 11 2026 预览版已将命令行格式化上限提到 2TB）。RBoot 自写 FAT32 生成 2TiB 卷后，Windows 是否能挂载/`mount_partition` 是否成功，**需实机验证**（第 4 节）。
- **FAT32 最小簇数**：`format_fat32` 使用 `MIN_CLUSTERS=65525`；在 4Kn 上最小簇为 4096B，约需 ≥268MB 才可能满足；`write_partition_table` 的 64MiB 下限不足；但启动盘 7GB 下限和磁盘工具常规盘不受影响（小 4Kn 盘会在写完分区表后格式化失败，见 D-16）。

### 2.8 `write_lba` / `wipe_edges` / 边界检查

- `write_lba`（`src/disk.rs:173-186`）：校验长度按扇区对齐、`lba*ss` 溢出、`off+len ≤ disk.size`；用 4096 对齐缓冲；`FILE_FLAG_NO_BUFFERING` 要求偏移/长度/缓冲对齐，当前所有调用（PMBR 512/4096、GPT 头 512/4096、条目 16384、FAT32 元数据、4MiB 零块）均满足。**正确**。
- `zero_range`（`src/disk.rs:188-199`）没有显式上界检查，但唯一调用方 `wipe_edges` 以 `edge=min(4MiB/ss, total/2)` 计算，`first+done ≤ total`，`total*ss ≤ size`，不会越界；建议仍加防御性检查。
- `wipe_edges`（`src/disk.rs:206-211`）：清零首尾各 4MiB。覆盖旧 MBR/GPT 主表（512e 下 LBA0-33）、旧 GPT 备份（512e 末 33 扇区；4Kn 末 5 扇区）以及旧 VBR/文件系统头；对 4Kn 同样覆盖。**正确**。若旧 GPT 备份不在磁盘末尾（非标准/曾被调整过），4MiB 不保证清除，但不影响新表识别；属边界信息。
- 4MiB 首部清零可覆盖 `EDGE_ZERO_BYTES=4*1024*1024`；`wipe_edges` 在 `write_partition_table` 之前调用（`writer.rs:196-197`、`formatter.rs:67-68`），保证旧表不会残留。

### 2.9 FAT32 格式化接入、挂载与盘符分配（`src/disk.rs:318-424`）

| 项 | 结论 |
|---|---|
| `format_fat32` 参数 | `total_sectors=分区扇区数`；`sector_size` 取 `LockedDisk.disk.sector_size`（verify 时由磁盘查询更新）；`hidden_sectors=part_start as u32`；分区起始 1MiB → 2048（512e）/256（4Kn），`u32` 足够；BPB `HiddenSectors` 正确 |
| 数据区对齐 | `fat32::plan` 计算 `pad` 使 `(hidden + reserved + 2*fat) % align == 0`（1MiB）；测试覆盖 512/4096（`fat32.rs:253-266`） |
| 写入路径 | `PartitionSink` → `write_lba(start+sector)`，偏移为物理绝对 LBA；有上界检查；`flush`+`refresh` 后释放 |
| `mount_partition` 匹配 | 遍历 `volumes_on_disk(disk)`，按 `off == part_start_bytes` 精确匹配；`part_start_bytes = start*ss`（1MiB）；实测卷 extents 可提供该偏移 |
| 等待盘符 | 已有盘符时等待根目录可读（`require_fs=true`）；无盘符时 4 秒后从 Z→C 找 `GetLogicalDrives()` 空闲位，`SetVolumeMountPointW("X:\\", "\\\\?\\Volume{...}\\")`；超时 40s |
| 问题 | 见 D-07：`volumes_on_disk(...).unwrap_or_default()` 吞错；`SetVolumeMountPointW` 未检查返回值；只尝试一次；候选盘符仅依据 `GetLogicalDrives`；超时信息归因 `mountvol /E` |
| ESP 场景 | 实测 ESP 无盘符、`GetVolumePathNamesForVolumeNameW` 返回空、`FindFirstVolumeW` 仍列出。若未来把 GPT 分区改成 ESP，`mount_partition` 会走 4 秒后手动分配盘符的路径；`SetVolumeMountPointW` 对 ESP 是否成功、是否被 Windows 11 拒绝，**需实机验证**（Rufus 对 ESP 使用 `DefineDosDevice` + `\\?\GLOBALROOT\Device\HarddiskVolumeN`，并注释「Windows 不提供除 DefineDosDevice 外的挂载 ESP 方式」） |
| 自动卸载/重读 | `locked.refresh()` 调 `IOCTL_DISK_UPDATE_PROPERTIES` 后丢弃句柄；Rufus 注释认为该 IOCTL 对缓存布局往往不足，需配合清分区/重扫/重插。RBoot 在 VHD e2e 上可用，但真实 USB（尤其可移动介质）上「不重插即识别新分区」需实机验证（第 4 节） |
| 盘符分配安全性 | `mount_partition` 只匹配磁盘号+偏移，返回盘符根；未返回卷 GUID。若格式化后、挂载前 U 盘被拔换（或磁盘号被复用），另一块盘的 1MiB 分区可能被匹配；见 D-06 |

### 2.10 系统盘 / 固件 / 架构识别（`src/diskinfo.rs`）

| 项 | 结论 |
|---|---|
| `is_uefi()` | `GetFirmwareType`，`t==2` 为 UEFI；失败/Unknown → false（按 Legacy 处理，回落 MBR；对「UEFI+Legacy 兼容」是安全方向）`diskinfo.rs:233-236` |
| `read_layout_with` | 32KB 缓冲、`PartitionCount` 取 `min(128)`；实测 GPT 4 分区返回 624 字节，布局解析正确；`offset@o+8`、`length@o+16`、`number@o+24`、GPT 类型 `@o+32..48`、`PartitionId@o+48..64`、MBR 类型 `@o+32`、活动 `@o+33` 全部正确（实测 + 结构体推导） |
| `disk_id` | MBR：`{sig:08X}`；GPT：`fmt_guid(DiskId)`（混合端序、大写、花括号）。实测 GPT 与本机 `Get-Disk` 一致；`diskpart uniqueid disk` 的真实字符串（大小写/前导零/花括号）**需 WinPE 验证**；若不一致守卫会安全中止（fail-closed） |
| `gpt_kind` / `mbr_kind` | 常量核对：ESP `C12A7328-...`、MSR `E3C9E316-...`、Basic `EBD0A0A2-...`、Recovery `DE94BBA4-...`、MBR 方案 `024DEE41-...`、Linux `0FC63DAF-...` 均正确；MBR 0xEF/0xEE/0x07/0x27/0x0C 等正确 |
| `has_boot_partition` | GPT 认 ESP 类型；MBR 认活动标志；用于保护引导盘。合理，但见 D-04 的条件 |
| `system_disk()` | 取 `%SystemDrive%` 首字母 → `letter_disks_checked` → 必须唯一盘 → `enumerate_all(true)` 找盘 → `read_layout`。**环境变量信任问题见 D-02**；动态卷/跨盘卷拒绝这一点正确 |
| `native_arch()` | `GetNativeSystemInfo` → 12=ARM64、0=X86、其余=X64。**ARM64 仿真场景误判见 D-03** |
| `bus_name` | 1/3/7/8/10/11/12/13/14/15/16/17 有名称；2(ATAPI)/4(1394)/5/6/9/18/19 落到「其他」；仅显示问题（信息项） |
| 布局缓存 | `LetterIndex::build` 一次性收集盘符/卷标/文件系统/extents；`read_layout_with` 复用；匹配分区按 `(disk, offset)`，对跨盘卷/多盘符卷安全（仅匹配同盘同偏移） |

### 2.11 UEFI 可启动性、GPT 分区类型与引导链

#### （1）启动盘（`Page::Boot`）
- 写入内容：ISO 根目录全部文件（`walk`）、`efi\boot` 检查（仅 GPT：目录存在即可，`writer.rs:183-185`）、GPT/MBR 分区表、FAT32 格式化、挂载为盘符、拷贝；MBR+legacy 时运行镜像内 `boot\bootsect.exe /nt60 X: /force /mbr`（`writer.rs:269-278, 465-482`）。
- UEFI 引导依赖固件「可移动介质默认路径」：`\EFI\BOOT\BOOT{machine}.EFI`（UEFI 2.10 §3.5.1.1）。UEFI 2.11 §13.3.4.1 明确可移动介质可以是 FAT12/16/32；§13.3.1（System Partition，及相关小节）要求可移动介质只有一个 UEFI 兼容系统分区并含 `\EFI` 目录；第 5 章 GPT 分区类型 GUID 表定义 ESP 类型 `C12A7328-...`。**规范层面**：GPT 的 ESP 类型是 `C12A7328-...`；**实践层面**：微软安装 U 盘（MBR 0x0C）与 Rufus 的 GPT+FAT32 标准 Windows 安装 U 盘都使用**非 ESP 的 Basic Data** 分区，固件按 FAT 分区扫描 `\EFI\BOOT` 引导（见 D-13 证据）。
- 因此 **RBoot 的 GPT+Basic Data 不是确认缺陷**：它与 Rufus 对标准 Windows 安装介质的布局一致；Rufus `CreatePartition` 对 GPT 主分区默认 `PARTITION_MICROSOFT_DATA`，只有 ISO→ESP 混合用或 Windows To Go 才用 `PARTITION_ESP`/MSR（`src/drive.c`、`src/format.c`、`src/rufus.c`）。但部分固件（例如 Debian #1128432 中 Acer/InsydeH2O 对非标准 GPT/ESP 类型的敏感）可能不识别；且 UEFI 规范对 ESP 的措辞更严格。结论：**保持 Basic Data 可接受；应在真实多品牌固件上验证；如为兼容性改 ESP，必须同步修改挂载逻辑（见 D-13）**。
- MBR 方案：0x0C + 活动标志 + FAT32 与微软官媒一致；grub-devel 讨论也指向部分固件对「外部盘第一个 MBR 分区、类型 0x0B/0x0C、活动、FAT32、`/EFI/BOOT/BOOTX64.EFI`」的 UEFI 引导；UEFI 规范允许 MBR。**可接受**；Legacy 引导由 `bootsect` 写入。
- `bootsect` 在 MBR+legacy 下于文件拷贝后执行；UEFI 不受影响；失败仅警告。**需实机验证** `/mbr` 是否保留 RBoot 的分区表与磁盘签名（bootsect 文档与惯例是保留，但本报告未实测）。
- 检查缺口（信息/低）：GPT 只检查 `efi\boot` 目录存在，不校验其中是否有可执行文件（`bootx64.efi`/`bootaa64.efi`）；MBR 方案完全不检查；ISO 架构与目标固件架构也未校验（`writer.rs:183-185`、`prepare_unattend` 仅对一键重装做主机架构校验）。建议至少检查存在任一 `boot*.efi`，并在 UEFI 方案下提示。

#### （2）一键重装与 Boot####
- `reboot::target_for_drive`（`reboot.rs:162-190`）：从盘符 → 物理盘 → `read_layout`；在分区表里按盘符找到分区；GPT 用 `part.part_guid`（= `PARTITION_INFORMATION_EX.Gpt.PartitionId`，即**分区唯一 GUID**）；MBR 用 `layout.mbr_signature`；`start_lba=offset/ss`、`size_lba=length/ss`；HD 节点为 42 字节（PartitionNumber/Start/Size/Signature/Format/SignatureType），符合 UEFI 设备路径；文件取 `\EFI\BOOT\BOOT*.EFI`。**与规范一致**；实测已验证 `PartitionId` 读取位置（`o+48..64`）正确、与 `Get-Partition` 一致。
- `arm_next_boot`：写 `Boot####`（Attributes=ACTIVE）与 `BootNext`，读回校验，失败回滚；仅 UEFI；`cleanup_stale` 只清理描述含 "RBoot" 的项；`disarm` 撤销。未修改 `BootOrder`，符合 README。
- 风险（需实机验证）：固件是否接受指向 **Basic Data** 分区的短格式 `HD()` 启动项并加载 `BOOTX64.EFI`；Secure Boot 下 `BOOTX64.EFI` 签名校验；BOOT#### 残留/编号冲突。README 已注明 WinPE 部分未端到端验证；本次审计无法实测。
- 已有启动盘：`probe_existing_usb` 通过 `volume_fs` 判断 FAT 且 `\EFI\BOOT\boot*.efi` 存在才置 `uefi_boot=true`；但 `do_reboot` 未使用该标志（D-14）。

#### （3）Bootmgr/Windows 安装介质与 FAT32
- 启动盘固定 FAT32（`writer.rs` 全程），`install.wim > 4GiB` 用 `wimgapi` 拆分 `.swm`；`fat32` 自写实现不受 32GB 限制；UEFI 固件可读 FAT32。**方向正确**。
- `wim::split` 使用 `%TEMP%` 作为 wimgapi 临时目录（`wim.rs:62-63`），故 `verify_disk` 的临时目录检测有实际意义（D-05）。

### 2.12 `formatter` / `writer` 串联与销毁顺序

- 启动盘：容量预检（`writer.rs:175-182`）→ 镜像/e2e 校验 → `verify_target`（只读）→ `lock_disk` → `wipe_edges` → `write_partition_table` → `format_fat32` → 校验 clusters → `flush`/`refresh`/释放 → `mount_partition(require_fs=true)` → 拷贝文件/拆 WIM → 写应答文件 → `bootsect`（仅 MBR+legacy）→ `flush_volume`。
- 磁盘工具整盘：`verify_disk` → `lock_disk` → `wipe_edges` → `write_partition_table` → FAT32 自写（或 NTFS/exFAT 用 `FormatEx`）→ `flush`/`refresh`/释放 → `mount_partition`（FAT32 等根目录可读；NTFS/exFAT 只要有盘符）→ `FormatEx`。
- 磁盘工具分区：校验盘符仅位于所选盘 → 预锁卷 → 释放 → `FormatEx(X:\)`；FAT32 >32GB 拒绝（分区模式），提示用整盘重建。**逻辑正确**；分区模式窗口期（预锁后释放再格式化）有极小竞态，见信息项。
- 校验 `is_protected` 死代码：`formatter.rs:48-50` 在 `verify_disk` 之后再次判断 `disk.is_protected`，而 `verify_disk` 返回时恒为 false；无害（信息项）。
- 失败发生在破坏性步骤之后：D-16。
- NTFS/exFAT 路径的分区表由 RBoot 先写、随后由 `fmifs!FormatEx` 格式化；Rufus 明确记录 `FormatEx` 会改写 MBR 并去掉 FAT32 的 LBA 属性（`0x0C` 可能变 `0x0B`），RBoot 在 `FormatEx` 后不回读/修正 MBR 或 GPT 类型。该点由 `docs/audit/02-fat32-format.md` M-3 详细覆盖，本报告不重复定级；但它意味着「RBoot 写入的分区表字段在 NTFS/exFAT 路径上不保证保持」，已列入第 4 节实机验证。整盘 FAT32 走自写路径，不受此影响。

### 2.13 与 README / REQUIREMENTS 对照（差异汇总见第 5 节）

- README 第 62-65 行的「fail-closed / 一律受保护 / 最终句柄再核对保护状态 / 临时目录无法确认时拒绝」与代码存在 3 处窄差异（D-04、D-05、D-10）。
- REQUIREMENTS 第 73 行「Legacy BIOS 主机自动回落 MBR」在启动盘页/格式工具页未实现（仅重装页按 `is_uefi()` 选 MBR）；见 D-15。
- README「只列出 USB 磁盘」仅指启动盘页；磁盘工具页按 F1 列出全部本地盘并在 UI 上标「受保护」，与需求一致。

---

## 3. 问题清单

> 严重级别：Critical = 正常使用下直接误删/绕过安全；High = 较严重功能/安全缺陷；Medium = 有限条件下或需额外步骤的缺陷/安全弱点；Low = 边界、兼容性或防御纵深问题；Info = 无害的观察/建议。置信度指「该结论本身」的可信度；「需实机验证」项另有第 4 节。

### 3.1 汇总表

| 编号 | 级别 | 置信度 | 问题 | 位置 |
|---|---|---|---|---|
| D-01 | High | 高 | GPT >2TiB 分区被截断、无告警、尾对齐失效 | `src/disk.rs:252` 等 |
| D-02 | Medium | 高 | 一键重装用 `%SystemDrive%` 识别系统盘，可清错盘 | `src/diskinfo.rs:247`、`src/app/reinstall.rs:733, 906` |
| D-03 | Medium | 高 | ARM64 上前述 x64 兼容层下 `native_arch` 误判 | `src/diskinfo.rs:296-305` |
| D-04 | Low | 高 | 引导分区保护有条件且读失败 fail-open；README 过述 | `src/usb.rs:266-268, 328-343` |
| D-05 | Low | 高 | 临时目录检测失败被忽略 | `src/usb.rs:444-449` |
| D-06 | Low | 中 | 格式化后仅按偏移匹配挂载，未复核设备身份 | `src/writer.rs:214-226`、`src/disk.rs:392-398` |
| D-07 | Low | 高 | `mount_partition` 吞错/忽略返回值/单次分配 | `src/disk.rs:396, 409-421` |
| D-08 | Low | 中 | 存储描述符 1024 定长缓冲未校验 `Size` | `src/usb.rs:107-130` |
| D-09 | Low | 中 | 身份校验对空序列号/同型号设备退化 | `src/usb.rs:414-427` |
| D-10 | Low | 高 | 最终句柄未再核对受保护列表 | `src/disk.rs:122-129, 154-164` |
| D-11 | Low | 高 | 保护性 MBR EndingCHS 恒 0xFFFFFF | `src/disk.rs:261` |
| D-12 | Low | 高 | 4Kn MBR CHS 单位/legacy 未限制/扇区查询退回 512 | `src/disk.rs:233-235, 357-367`、`src/usb.rs:138-153` |
| D-13 | Low | 中 | GPT 启动盘 Basic Data 而非 ESP 的固件兼容性风险 | `src/disk.rs:268-282` |
| D-14 | Low | 高 | 已有非 FAT 启动盘仍走自动 BootNext 流程 | `src/writer.rs:529-532`、`src/app/reinstall.rs:910-912` |
| D-15 | Low | 高 | 启动盘页在 Legacy 主机不自动回落 MBR | `src/app.rs:126-129, 167`、`docs/REQUIREMENTS.md:73` |
| D-16 | Low | 高 | 小盘/布局失败在 wipe 之后才检测 | `src/writer.rs:196-197`、`src/disk.rs:214-222` |

### 3.2 详细条目

#### D-01（High / 高置信度）GPT 分区长度被 `u32::MAX` 截断（>2TiB 盘）

- **代码位置**：`src/disk.rs:250-253`（核心第 252 行）；关联 `src/fat32.rs:57-59`、`src/formatter.rs:58-60`、`src/writer.rs:197-206`、`src/app/format_page.rs:428-434`、`docs/REQUIREMENTS.md:44`。
- **问题**：
  ```rust
  // src/disk.rs:251-253
  let part_end = ((part_end_raw + 1) / align * align).saturating_sub(1).max(start);
  let count = (part_end - start + 1).min(u32::MAX as u64);
  let part_end = start + count - 1;
  ```
  GPT 的 `EndingLBA` 是 64 位，但代码把分区扇区数硬性限制为 `u32::MAX`。512 字节扇区下即 2,199,023,255,040 字节（2TiB − 512B）；4TB 盘（约 3.64TiB）只创建约 2TiB 分区，剩余约 1.64TiB（约 1.8TB 十进制）未分配。`count` 被截断后 `part_end` 被重算，**结束 LBA 不再 1MiB 对齐**（`src/disk.rs:251` 的对齐逻辑失效）。
- **影响范围**：
  - 磁盘工具 GPT + NTFS/exFAT：无需任何理由截断，用户得到半块盘容量；**无任何告警**。
  - 磁盘工具 GPT + FAT32：FAT32 的 `TotSec32` 确实上限为 `u32::MAX` 扇区（`src/fat32.rs:57-59`），此截断与 FAT32 限制吻合，但应作为 FAT32 的限制显式处理/提示，而非全局。
  - 启动盘制作：>2TiB U 盘/移动硬盘同样只格式化 2TiB；日志 `human_size` 仅显示 2.2TB，不提示截断；若 Windows 无法挂载 2TiB FAT32，将在写完 2TiB 后于 `mount_partition` 超时失败。
  - MBR 的 2TiB 限制是 32 位 LBA 固有；但 `formatter.rs:58-60` 只在 `FAT32 + MBR` 时提示，`MBR + NTFS/exFAT` 同样有容量损失却无提示。
  - 启动盘页的 MBR 方案在 >2TiB 盘上也没有任何容量提示（`writer.rs` 无对应告警），与 `formatter.rs` 的提示不一致。
  - 4Kn 下 `u32::MAX` 扇区 = 16TiB，与 512e 不同；说明限制被错误地表述为通用 GPT 限制。
- **证据**：
  - UEFI 2.11 §5.3：GPT 头 `FirstUsableLBA/LastUsableLBA`、条目 `StartingLBA/EndingLBA` 均为 64 位（8 字节），最大支持远超 2TiB。https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html
  - FAT32 32 位扇区计数导致 512e 下理论 2TB 上限（Raymond Chen）：https://learn.microsoft.com/en-us/previous-versions/technet-magazine/cc160978(v=msdn.10)
  - 微软 FAT32 旧文档「Maximum Volume Sizes」：https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10)
  - 代码：`src/disk.rs:252`。
- **修复建议**：
  1. 将「文件系统约束」从 `write_partition_table` 中解耦：为 NTFS/exFAT 的 GPT 使用整盘可用空间（`last_usable` 对齐后的结束 LBA），不设 `u32::MAX`。
  2. FAT32 路径单独计算上限：GPT 分区 `count` 不超过 `u32::MAX` 扇区（4Kn 可放宽到 2^32 扇区但需核对 FAT32/Windows 支持）；若磁盘可用空间超过该上限，要么只建 FAT32 可寻址大小并**在 UI/日志明确告知剩余未分配容量**，要么在启动盘页对 >2TiB 盘给出清晰错误/替代方案（如不支持）。
  3. 截断后重新做 1MiB 尾对齐，并保证 `part_end ≤ last_usable`。
  4. 告警补齐：MBR 超 2TiB 对**所有文件系统**提示；GPT 超限也提示；在格式化确认框显示实际将创建的分区大小。
  5. 增加单元测试：`disk_size = 4TB` 时 NTFS/exFAT 的 `part_end` 接近 `last_usable`、FAT32 被限制；4Kn 4TB 不被截断；`part_end` 对齐。
  6. 实机验证 2TiB FAT32 的 Windows 挂载性（第 4 节）。

#### D-02（Medium / 高置信度）一键重装「系统盘」取自 `%SystemDrive%` 环境变量

- **代码位置**：`src/diskinfo.rs:246-258`（第 247 行 `std::env::var("SystemDrive")`）；使用方：`src/app/reinstall.rs:722-733`（`build_reinstall_cfg`）、`src/app/reinstall.rs:902-908`（`do_reboot` 复核）、`src/unattend.rs:401, 451, 722`（写入 XML/守卫的 DiskID）；对照受信任实现 `src/usb.rs:292-304`（`GetSystemWindowsDirectoryW`，注释明确「不信任环境变量」）。
- **问题**：一键重装的唯一清盘目标 = `system_disk()`，而它用 `%SystemDrive%` 首字母解析磁盘；`SystemDrive` 是普通环境变量，可被用户级环境变量、父进程/脚本注入或在非标准环境（如 WinPE/自定义外壳）中指向非系统盘。`system_disk()` 没有用 `GetSystemWindowsDirectoryW` 校验该盘是否真承载 Windows，也没有与 `protected_disks` 的结果交叉核对。随后 `UnattendConfig::new(..., sys.layout.disk_id)` 把该盘的 DiskID 写死；WinPE 守卫只核对「编号 RB_NO 的盘 ID 等于记录值」且「不是 USB」，同一错误来源自然通过校验；Setup 就会清空那块错误的盘（例如数据盘）。
- **影响**：正常环境下无害；若 `SystemDrive` 被改/异常，最坏结果是对**另一块内置磁盘**执行 `WillWipeDisk=true` 全盘清空并尝试安装 Windows，真正系统盘毫发无损；数据不可恢复。UI 会显示「将被完全清空的系统盘」的名称/容量，用户有机会察觉（尤其容量/型号不同），这是主要缓解。若将环境变量篡改纳入威胁模型，应升为 High。
- **证据**：
  - 代码：`src/diskinfo.rs:247`、`src/app/reinstall.rs:733, 906-908`、`src/unattend.rs:722`；守卫 `src/unattend.rs:745-758`。
  - 微软 `GetSystemWindowsDirectoryW`：https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getsystemwindowsdirectoryw
  - 微软「SystemDrive」是系统/用户环境变量（用户变量可覆盖机器变量），属于环境配置；同一仓库的 `protected_disks` 已因不信任环境变量而改用 API。
  - README 第 24 行、第 62 行声称「用 Rust 取得系统盘所在物理磁盘号与 Disk ID」/「系统盘（以 GetSystemWindowsDirectoryW 取得）」。
- **修复建议**：
  1. `system_disk()` 改为由 `GetSystemWindowsDirectoryW`（或 `GetSystemDirectoryW`）取得真实 Windows 目录 → `path_disks` → 要求唯一磁盘；`%SystemDrive%` 仅作补充/校验（若其解析结果与 Windows 目录不一致，拒绝或警告）。
  2. 在 `build_reinstall_cfg` 中显式断言：`sys` 对应的盘同时属于 `protected_disks()`，且不是 USB；若不一致报错。
  3. 可选加强：WinPE 守卫在匹配 DiskID 之外，额外检查该盘存在旧 Windows 的关键路径/卷标（若可访问），或至少把「Disk ID 来源」写入日志。
  4. 加测试：模拟 `SystemDrive` 指向另一盘，确认被拒绝/被忽略；真实环境测试（第 4 节）。

#### D-03（Medium / 高置信度）ARM64 主机上 `native_arch()` 误判

- **代码位置**：`src/diskinfo.rs:296-305`（`GetNativeSystemInfo`，`wProcessorArchitecture` 12→Arm64、0→X86、其余→X64）；使用方：`src/writer.rs:285-299`（`prepare_unattend` 主机架构核对）；同类 `src/reboot.rs:150-159`（`native_boot_file`）。
- **问题**：微软文档明确：在 ARM64 上运行的 x64 应用，`GetNativeSystemInfo` 会返回「as if x64」的信息（`PROCESSOR_ARCHITECTURE_AMD64`），而不是 ARM64。RBoot 官方发布是 x64 构建，在 ARM64 Windows 上通过 x64 仿真运行时，`native_arch()` 得到 `X64`：
  - `prepare_unattend` 中 `host = X64`；镜像为 ARM64（`bootaa64.efi`）时被判为「架构不一致」而拒绝——ARM64 镜像无法用于一键重装（与 README「兼顾 ARM64 镜像识别」矛盾）；
  - 镜像为 x64 时却通过校验（`cfg.arch == host`），但 ARM64 UEFI 固件无法执行 x64 的 `bootx64.efi`/x64 安装介质，最终无法安装；
  - `native_boot_file()` 会选 `bootx64.efi`（`target_for_drive` 有回退到 `bootaa64.efi`，影响较小）。
- **影响**：ARM64 设备（Surface Pro X、Snapdragon X 等）上的一键重装功能失效/误判；不会直接导致错盘清空（错误架构的安装介质通常无法被 ARM64 固件引导），但会浪费时间与操作步骤，且 ARM64 用户被明确拒绝。若用户选择 x64 镜像并通过了架构检查，USB 将是 x64 安装盘；在 ARM64 上引导失败后不会进入 WinPE 守卫，故不会清盘——但仍属功能与安全预期不符。
- **证据**：
  - 微软 `GetNativeSystemInfo`：https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo（原文：x86/x64 应用在无 Intel64/x64 处理器的 64 位系统（如 ARM64）上，若支持 x64 仿真，则返回 as if x64）
  - 微软 Arm 仿真文档：https://raw.githubusercontent.com/MicrosoftDocs/windows-dev-docs/refs/heads/docs/landing/arm-docs/apps-on-arm-x86-emulation.md （应用在仿真下查询处理器信息得到仿真处理器；检测宿主应使用 `IsWow64Process2`）
  - Wine 修复补丁（说明真实 Windows 行为）：https://list.winehq.org/hyperkitty/list/wine-gitlab@list.winehq.org/thread/7VUFKZKU4DH2IIGOHMRCAGUNACNZZBU2/
  - `IsWow64Process2`：https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2
- **修复建议**：用 `IsWow64Process2(GetCurrentProcess(), &ProcessMachine, &NativeMachine)` 获取 `NativeMachine`（`IMAGE_FILE_MACHINE_ARM64` = 0xAA64 → Arm64；`IMAGE_FILE_MACHINE_AMD64` → X64；`IMAGE_FILE_MACHINE_I386` → X86）；`native_arch` 与 `native_boot_file` 都改用它；在没有该 API 的老系统上再回退 `GetNativeSystemInfo`。在 ARM64 实机验证：ARM64 镜像应被接受、x64 镜像应被拒绝（或明确提示需 x64 主机）。

#### D-04（Low / 高置信度）引导分区保护的条件性与 fail-open

- **代码位置**：`src/usb.rs:266-268`（`has_boot_partition`）、`src/usb.rs:327-343`（第 5 步）、`src/usb.rs:336-338`（跳过 USB）；README 第 62 行。
- **问题**：
  ```rust
  let sys_has_boot = sys_clone.iter().any(|d| read_layout(*d).map(|l| has_boot_partition(&l)).unwrap_or(true));
  if !sys_has_boot { /* 扫描其它非 USB 盘并保护含 ESP/活动分区的盘 */ }
  ```
  1. 仅当系统盘**没有** ESP/活动分区时才保护其它盘；若系统盘自身有 ESP，另一个内置盘上的 ESP/活动分区（双系统、旧 Windows、Linux ESP）不被保护，磁盘工具可将其选中并清空（会破坏另一系统的引导）。
  2. `read_layout` 失败被 `unwrap_or(true)` 视为「系统盘已有引导分区」，直接跳过第 5 步（本应更保守地保护未知盘）。
  3. 扫描显式跳过 `BUS_TYPE_USB`；若 Windows 在内部盘、而引导文件（ESP/活动分区）放在某个 USB 盘，该 USB 盘不受保护，启动盘页/磁盘工具均可能清掉它。
  4. README 第 62 行称「引导分区所在的其它磁盘一律受保护」，与上述条件不符。
- **影响**：低概率但真实的数据/引导丢失场景（双系统、非典型引导布局、盘读失败）；不影响正常单盘 Windows。
- **证据**：代码如上；`has_boot_partition` 只识别 GPT ESP 类型与 MBR 活动标志；UEFI/GPT 的 ESP 定义（`C12A7328-...`）见 UEFI 2.11 第 5 章（GPT 分区类型 GUID 表）。README：`README.md:62`。
- **修复建议**：明确产品策略并让代码与文档一致：
  - 方案 A（推荐）：无论系统盘是否有引导分区，都扫描所有**非 USB** 盘上的 ESP/活动分区；命中即保护（或至少标红提示）；`read_layout` 失败按「无法确认」fail-closed 处理（保护或拒绝写该盘）。
  - 方案 B：保留现有“仅保护当前引导所需盘”的策略，但修改 README，并提示双系统 ESP 风险。
  - USB 引导盘场景：磁盘工具/启动盘页至少对“含 ESP 或活动分区且非目标系统盘”的 USB 给出警告；或在 `protected_disks` 中把非系统盘的 ESP 也纳入保护（但会限制把旧安装盘当目标，需产品权衡）。

#### D-05（Low / 高置信度）临时目录检测为尽力而为

- **代码位置**：`src/usb.rs:444-449`；使用方 `src/wim.rs:62-63`（`WIMSetTemporaryPath` 用 `%TEMP%`）；README 第 64 行。
- **问题**：`if let Ok(d) = path_disks(&std::env::temp_dir()) && d.contains(...)` —— 解析失败时直接忽略；README 称「临时目录检测：路径经 canonicalize、卷 GUID、UNC 处理，无法确认时拒绝」。实际只有 `extra_paths`（ISO 路径）是失败即拒绝。
- **影响**：若 `TEMP` 指向目标盘且恰好无法解析（相对路径/异常 cwd/设备路径等），拆分 `install.wim` 的临时文件会写到即将被清空的盘上；概率低。也与 README 的 fail-closed 声明不一致。
- **证据**：代码；`std::env::temp_dir()` 在 Windows 取 `TMP`/`TEMP`/`USERPROFILE`/Windows 目录；`path_disks` 对普通绝对路径通常能解析（`canonicalize` → `absolute`）。微软文档（`GetFinalPathNameByHandle`/`GetFullPathName` 语义）与 `std::path::absolute`。
- **修复建议**：与 `extra_paths` 一致，`path_disks(temp_dir)` 返回 `Err` 时拒绝写入或至少明确警告并让用户确认；也可在 `lock_disk` 前统一解析并记录。若产品上认为 TEMP 不在目标盘即可，更新 README 措辞。

#### D-06（Low / 中置信度）格式化后挂载/写文件阶段缺少设备身份复核

- **代码位置**：`src/writer.rs:214-226`（`locked.flush(); locked.refresh(); drop(locked);` 后 `mount_partition`）、`src/writer.rs:232-259`（拷贝文件）、`src/disk.rs:392-398`（仅按 `disk_number + offset` 匹配）、`src/formatter.rs:80-89`（NTFS/exFAT 路径）。
- **问题**：写分区表/FAT32 时持有独占物理句柄；但挂载与后续文件写入阶段已释放 `LockedDisk`。`mount_partition` 仅用「传入的磁盘号」+「分区起始偏移」匹配卷；如果格式化完成后、挂载前 U 盘被拔出并换入另一块盘（或磁盘号被系统复用），另一块盘上恰好有 1MiB 起始的分区时会被匹配，RBoot 随后会把文件拷贝到那块盘，或对其执行 `FormatEx`。`verify_disk` 不会在这个阶段重跑。
- **影响**：需要物理换盘/磁盘号复用且时间窗口很短；正常使用极低概率；但属于「写前二次核对」链条在复制阶段的空档。若换入盘是 NTFS/exFAT 且带盘符，`require_fs=true` 仍可能通过；`FormatEx` 模式下更危险。
- **证据**：代码如上；`mount_partition` 无卷 GUID/卷标/设备身份校验；`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 只给出磁盘号/偏移（实测）。Rufus 的 `RefreshDriveLayout`/`MountVolume` 同样按偏移定位，但会在同一流程中持锁；其 `ClearMBRGPT` 也针对旧缓存。
- **修复建议**：`mount_partition` 返回卷 GUID（而不是仅盘符），调用方在拷贝前用 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 复核该卷仍位于目标磁盘、且目标磁盘当前身份与 `verify_disk` 记录一致（重新 `query_descriptor`/`disk_length`）；或至少校验刚创建的卷标/文件系统与预期一致。`FormatEx` 前同样校验卷 GUID 仍属于目标盘。将 `verify_target` 重跑一次作为额外防线。

#### D-07（Low / 高置信度）`mount_partition` 的错误处理与盘符分配

- **代码位置**：`src/disk.rs:392-424`（`volumes_on_disk(...).unwrap_or_default()` 第 396 行；`SetVolumeMountPointW` 第 415 行无返回值检查；仅一次 `assigned_attempt` 第 409-417 行；超时错误第 419-421 行）。
- **问题**：
  1. `volumes_on_disk` 返回 `Err`（检测到跨盘卷）时被 `unwrap_or_default()` 吞掉，循环空转至 40s 超时，错误提示却是「等待系统挂载新分区超时（请检查是否禁用了自动挂载）」，误导排障。
  2. `SetVolumeMountPointW` 失败（盘符在枚举后被占用、挂载被策略拒绝、ESP 不被允许分配盘符等）不检查；`assigned_attempt` 已置 true，不会再尝试其它盘符。
  3. 候选盘符仅基于 `GetLogicalDrives()`；对 `subst`/未挂载卷/特殊保留盘符是否可能出现冲突未验证；若冲突则静默失败。
  4. `drive_letter_of` 中 `GetVolumePathNamesForVolumeNameW` 失败返回 `None`，随后进入分配逻辑；若卷已有盘符但 API 暂时失败，可能重复分配/失败。
- **影响**：挂载偶发超时/失败，错误信息不准确；盘符分配失败不会损坏数据，但会导致启动盘制作/格式化在写完数据后失败（用户需重试或换盘符环境）。实测本机 ESP 无盘符、`FindFirstVolumeW` 可见，若改 ESP 则此路径更关键（D-13）。
- **证据**：代码；`GetLogicalDrives` https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getlogicaldrives ；`SetVolumeMountPointW` https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setvolumemountpointw ；`GetVolumePathNamesForVolumeNameW` https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumepathnamesforvolumenamew ；Rufus 对 ESP 用 `DefineDosDevice` 与重试逻辑（`src/drive.c` `AltMountVolume`、`MountVolume`）。
- **修复建议**：传播 `volumes_on_disk` 错误；检查 `SetVolumeMountPointW` 返回值并在失败时尝试下一个空闲盘符（记录最后错误）；区分「未找到卷」「盘符分配失败」「文件系统未就绪」三类错误；必要时使用 `\\?\GLOBALROOT\Device\HarddiskVolumeN` + `DefineDosDeviceW` 或 `mountvol` 作为 ESP/特殊卷的回退。

#### D-08（Low / 中置信度）`query_descriptor` 固定 1024 字节且不校验 `Size`

- **代码位置**：`src/usb.rs:107-130`（`let mut out = vec![0u8; 1024]`；`if n < 36`；按固定偏移读取）。
- **问题**：`STORAGE_DEVICE_DESCRIPTOR` 是变长结构；微软文档建议先取 `STORAGE_DESCRIPTOR_HEADER.Size` 或检查返回的 `Size`。代码固定 1024 字节，不检查 `out[4..8]` 的 `Size` 与 `n`（IOCTL 返回字节数），也不验证字符串偏移 `< Size`。若某设备（长 vendor/product/serial、多 raw properties）需要 >1024 字节：
  - 驱动返回 `ERROR_MORE_DATA` 时：`ioctl_raw` 返回 `Err`，`enumerate_all` 跳过该盘，`verify_disk` 失败（fail-closed，但设备不可用）；
  - 驱动返回截断成功时：偏移越界的字符串被 `read_cstr` 视为空，`check_identity` 比较空 vendor/serial（两侧都空则仍相等），身份校验弱化。
- **影响**：低概率；常见 USB 描述符远小于 1024（实测 NVMe 396 字节）。但属规范使用不当。
- **证据**：代码；微软 `IOCTL_STORAGE_QUERY_PROPERTY`（「Cast the structure returned to a STORAGE_DESCRIPTOR_HEADER and check its Size member」）https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddstor/ni-ntddstor-ioctl_storage_query_property ；`STORAGE_DEVICE_DESCRIPTOR` https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-storage_device_descriptor 。
- **修复建议**：先以 `STORAGE_DESCRIPTOR_HEADER`（8 字节）查询 `Size`，再按 `Size` 分配（设上限，如 4096/8192）；或初次失败时按 `ERROR_MORE_DATA` 重试；校验每个 offset 落在 `[0, Size)` 且字符串有 NUL；若 `n < Size` 则该次描述符不可信（报错/重试），不要用空字符串继续比对。

#### D-09（Low / 中置信度）身份校验对空序列号/同型号设备的退化

- **代码位置**：`src/usb.rs:414-427`（比较 `raw.product/vendor/serial/size` 与 `expected.*`）。
- **问题**：身份 = 总线 + 容量 + vendor + product + serial。部分 U 盘/读卡器/桥接芯片的 serial 为空或为通用字符串；同型号、同容量的两块盘在该情况下互换可以同时通过 `verify_disk` 与 `lock_disk` 的两次核对（只要其占据同一磁盘号）。`enumerate_all` 的 `UsbDisk` 也只保存这些字段。
- **影响**：需要「同型号同容量且序列号相同/为空」的替换；误删同型号盘的风险低但非零；正常用户场景不受影响。
- **证据**：代码；`STORAGE_DEVICE_DESCRIPTOR` serial 并非所有设备都唯一/存在（USB 规范/描述符可选）；windows-sys 结构与实测（NVMe 有 serial，USB 未测）。
- **修复建议**：在 `UsbDisk` 与 `check_identity` 中加入更稳定的标识：卷 GUID（`GetVolumeNameForVolumeMountPoint`/`FindFirstVolume` 对应目标分区）、磁盘签名/GPT DiskGUID（`read_layout` 可读，虽然写入前可能变）、设备实例 ID（`SetupDiGetDeviceInstanceId`）；或取 `IOCTL_STORAGE_GET_DEVICE_NUMBER` 的 DeviceNumber + 设备路径/PDO 名。至少对 serial 为空时在 UI 显示警告。

#### D-10（Low / 高置信度）最终读写句柄不再核对受保护盘列表

- **代码位置**：`src/disk.rs:122-129`（起始只读核对 + 保护检查）、`src/disk.rs:154-164`（最终句柄只 `check_identity`）；README 第 63 行。
- **问题**：`lock_disk` 的最终 RW 句柄在**卸载卷之后**打开；此时只调用 `check_identity`，没有再次调用 `protected_disks()`。README 说「型号 / 序列号 / 容量 / 总线 + 保护状态，在卸载卷之前（只读句柄）和写入之前（最终读写句柄）各核对一次」；实际「保护状态」只在只读句柄阶段核对。
- **影响**：若在两次核对之间发生磁盘号重排/设备替换，且新设备与旧设备在总线、容量、型号、序列号上全部相同（例如同型号同序列号的克隆盘/虚拟盘），最终句柄可能指向一块受保护盘并被写入。极低概率；属防御纵深缺口。
- **证据**：代码；README 第 63 行。
- **修复建议**：最终句柄打开后调用 `protected_disks()` 并拒绝 `disk.number`；或至少再次核对系统盘/程序盘列表；同时对 `disk.path()` 的当前设备做 `protected_disks` 重算并比较。与 D-09 的身份加强配合。

#### D-11（Low / 高置信度）保护性 MBR 的 EndingCHS 恒为 `0xFFFFFF`

- **代码位置**：`src/disk.rs:255-263`（第 261 行）。
- **问题**：UEFI 2.11 §5.2.3 Table 5.4：`EndingCHS` 应「Set to the CHS address of the last logical block on the disk. Set to 0xFFFFFF if it is not possible to represent the value in this field.」代码恒写 `FF FF FF`。对 512e 磁盘，CHS 最大可表示到 LBA 16,450,559（约 8.42GB）；RBoot 的最小磁盘 7GB（`MIN_DISK_BYTES = 7_000_000_000`）使 7–8.4GB 盘落入「可表示却填了 0xFFFFFF」的范围。4Kn 下可表示范围更大（约 64GB），更多小盘受影响。保护性 MBR 的其余字段（StartingCHS=0x000200、OSType=0xEE、StartLBA=1、Size=min(total-1,0xFFFFFFFF)、55AA、活动标志=0）均正确。
- **影响**：绝大多数固件/工具不检查保护性 MBR 的 EndingCHS；gptfdisk 等通常只警告活动标志/大小等。实际影响可忽略；属规范符合性细节。
- **证据**：UEFI 2.11 §5.2.3（HTML/PDF：https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html ；PDF 搜索结果同文）；代码 `src/disk.rs:261`。
- **修复建议**：若最后一个 LBA 的 CHS 可表示（按 255 头/63 扇区或磁盘报告的几何），写入其 CHS，否则写 0xFFFFFF；或在注释中记录这是有意与常见实现一致的简化。

#### D-12（Low / 高置信度）4Kn 下 MBR CHS 单位、Legacy 限制与扇区大小回退

- **代码位置**：`src/disk.rs:224-242`（MBR CHS 用 `lba_to_chs(start)`、`lba_to_chs(start+count-1)`）；`src/disk.rs:357-367`（固定 255/63、以 LBA 当 512B 扇区）；`src/usb.rs:138-153`（`sector_size` 查询失败默认 512）；`src/app/boot.rs:93-97`、`src/disk.rs:19-24`（界面/注释称 MBR 支持 Legacy）。
- **问题**：
  1. 4Kn 磁盘的 LBA 单位是 4096 字节；`lba_to_chs` 却把 LBA 当作 512 字节扇区，写出的 CHS 与真实几何不符。UEFI 引导一般忽略 MBR CHS；但 Legacy BIOS 在 4Kn 上本来就无法引导，二者叠加使 MBR+Legacy 在 4Kn 上无意义。
  2. 界面在 4Kn 盘上仍提供 MBR/Legacy 组合，不阻止也不警告；只会在目标机 Legacy 引导失败时暴露。
  3. `sector_size` 在 `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` 失败时静默返回 512；对实际 4Kn 盘会导致读写偏移/长度假设错误（大概率写入失败而非静默损坏，但应是 fail-closed）。
- **影响**：4Kn 盘 + MBR/Legacy 的用户无法引导（功能失败）；4Kn 盘常规 GPT/UEFI 路径按代码推导正确（需实机验证）；`sector_size` 回退属极端错误路径。
- **证据**：代码；微软 `DISK_GEOMETRY_EX.BytesPerSector`（https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-disk_geometry_ex ）；4Kn 涉及的高级格式/逻辑扇区说明（微软存储文档）；UEFI 规范允许 GPT 4Kn（§5.3）。
- **修复建议**：`lba_to_chs` 接受 `sector_size`，按 `lba * ss / 512` 计算 legacy CHS；在检测到 4Kn 时禁用/警告 MBR+Legacy 选项；`sector_size` 查询失败返回 `Result` 并中止（或至少校验 `BytesPerSector` 与 `IOCTL_STORAGE_QUERY_PROPERTY` 的 logical sector 一致性）。

#### D-13（Low / 中置信度，兼容性风险）GPT 启动盘使用 Basic Data 而非 ESP GUID

- **代码位置**：`src/disk.rs:268-282`（类型 GUID 第 272-275 行）；关联 `src/writer.rs:183-185, 197`、`src/disk.rs:392-424`、`src/reboot.rs:162-190`。
- **问题**：GPT 启动盘只建一个 FAT32 分区，类型为 Basic Data（`EBD0A0A2-...`），不是 ESP（`C12A7328-...`），也没有 MSR。UEFI 规范（第 5 章 GPT 分区类型 GUID 表；§13.3.1 可移动介质系统分区）把 ESP 定义为 UEFI 系统分区并建议 GPT 启动盘使用 ESP；但实际 Windows 安装介质传统上依赖固件对 FAT 分区的 `\EFI\BOOT` 扫描：
  - **Rufus（当前 master）**：标准 Windows ISO + GPT + FAT32（非 Windows To Go、非 ISO→ESP 选项）时 `extra_partitions=0`，主分区名 `Main Data Partition`，GPT 类型为 `PARTITION_MICROSOFT_DATA`；仅 Windows To Go（GPT/UEFI）或用户选择 ISO→ESP 时才用 ESP/MSR；NTFS/exFAT 时用额外的 `UEFI:NTFS` 分区。即 **Rufus 对同类场景同样使用 Basic Data**。
  - 微软官方 Media Creation Tool 的 U 盘为 MBR + 0x0C + FAT32，也能 UEFI 引导；grub-devel 讨论提到部分固件对「外部盘第一个 MBR 分区、类型 0x0B/0x0C、活动、FAT32、`/EFI/BOOT/BOOTX64.EFI`」的 UEFI 引导；说明「按 FAT 分区找 `\EFI\BOOT`」是事实标准。
  - 反例：Debian #1128432 中 Acer/InsydeH2O 固件对不合法/混合 GPT 不识别，报道者把 ESP 类型从 Basic Data 改为 EFI SP 单独并未解决（还有其它 GPT 结构问题），而一个干净的单 GPT 分区可引导；评论者称部分固件会扫描任何 FAT 分区，但也有固件更严格。因此 Basic Data 存在固件兼容性风险。
- **影响**：大多数固件下可正常 UEFI 引导 Windows 安装介质；少数严格/有 bug 的固件可能不识别（尤其未来若启用 Boot#### 短格式启动项指向 Basic Data 分区）。不是已确认缺陷，但属于需要实机矩阵验证的兼容性风险。
- **证据**：
  - Rufus `src/drive.c` `CreatePartition`（GPT 主分区 `PARTITION_MICROSOFT_DATA`，仅 `write_as_esp`/UEFI:NTFS/ESP 名称用 ESP；`AltMountVolume` 注释「ESPs are not listed by Windows / Can't format ESPs unless we mount them ourselves」）：https://github.com/pbatard/rufus/blob/master/src/drive.c
  - Rufus `src/format.c` `FormatThread`（Windows ISO + GPT + FAT32 时 `extra_partitions=0`；`write_as_esp` 分支用 `AltMountVolume`）：https://github.com/pbatard/rufus/blob/master/src/format.c
  - Rufus `src/rufus.c`（`write_as_esp` 仅由 ISO→ESP/Windows To Go 路径设置）：https://github.com/pbatard/rufus/blob/master/src/rufus.c
  - UEFI 2.11 §3.5.1.1 可移动介质默认路径、第 5 章 GPT 分区类型 GUID、§13.3.1/§13.3.4.1：https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html#removable-media-boot-behavior 、https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html 、https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html
  - Debian #1128432：https://bugs.debian.org/cgi-bin/bugreport.cgi?bug=1128432
  - ArchWiki ESP（「mandatory for UEFI booting」；3.5.1.1/13.3.1.1 引用）：https://wiki.archlinux.org/title/EFI_system_partition
  - 微软 UEFI/GPT 分区要求（ESP/FAT32，针对引导盘）：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/configure-uefigpt-based-hard-drive-partitions
- **修复建议**：
  - 如果实测证明多品牌固件都能引导 Basic Data：保持现状，在 README 记录该选择与依据，并把「严格固件兼容性」列为已知限制；在启动盘/重装流程中实机验证 InsydeH2O/AMI/Phoenix/Apple 等。
  - 若要改用 ESP GUID：**必须同步改造**：
    1. 挂载：ESP 不会自动获得盘符（实测 `GetVolumePathNamesForVolumeNameW` 返回空）；`mount_partition` 需验证 `SetVolumeMountPointW` 对 ESP 是否可用，必要时用 `DefineDosDeviceW` + `\\?\GLOBALROOT\Device\HarddiskVolumeN` 或 `mountvol X: /S`（Rufus 的做法）；将 `format_fat32` 写入与挂载分开处理（分区为 ESP 时 Windows 11 也可能锁 ESP，需注意 `lock_disk` 的 strict/卷锁行为）。
    2. `volumes_on_disk`/`lock_disk`：实测 `FindFirstVolumeW` 会列出 ESP，`volumes_on_disk` 会打开并尝试锁/卸载；在真实 USB 上验证 ESP 卷的打开/锁/卸载行为。
    3. 一键重装的 Boot#### 短格式路径与 WinPE 识别不受类型影响，但需与 ESP 一起验证。
    4. 不建议只改 GUID 常量而不改挂载链路；`flush(drive_root)` 与文件拷贝依赖盘符路径。
  - 也可考虑保留 Basic Data，但在 `reboot` 的 Boot#### 路径上验证固件是否接受非 ESP 分区（见第 4 节）。

#### D-14（Low / 高置信度）已有启动盘 `uefi_boot=false` 仍走自动 BootNext 流程

- **代码位置**：`src/writer.rs:529-532`（`is_fat` 且存在 `boot*.efi` 才 `uefi_boot=true`）、`src/app/reinstall.rs:552-554`（仅 UI 提示「无法自动设置一次性启动项，重启时需手动选择 U 盘」）、`src/app/reinstall.rs:904-915`（`do_reboot` 仍调用 `target_for_drive` + `arm_next_boot`，不检查 `uefi_boot`）、`src/reboot.rs:162-190`（`target_for_drive` 只找 `\EFI\BOOT\boot*.efi` 文件，不校验文件系统是否为 FAT/ESP）。
- **问题**：已有启动盘若是 Rufus 的 UEFI:NTFS 结构（主分区 NTFS + 小 FAT 引导分区），`probe_existing_usb` 会把 `uefi_boot=false`，UI 也提示「无法自动设置一次性启动项，重启时需手动选择 U 盘」；但 `do_reboot` 不检查该标志，仍调用 `target_for_drive`：
  - 若主卷根目录没有 `\EFI\BOOT\boot*.efi`（UEFI:NTFS 主卷的典型情形），`target_for_drive` 直接报「U 盘上找不到 EFI\BOOT 下的 UEFI 启动文件」，最终 `RebootPhase::Failed`——用户按 UI 提示选择「手动选盘」也无法继续，因为按钮走的是同一个 `do_reboot`；
  - 若主卷根目录恰好有 `\EFI\BOOT\bootx64.efi`（或 Windows 能看到），则会写入指向 NTFS 分区的 `Boot####` + `BootNext`；UEFI 固件通常不能读 NTFS（除非 Rufus 的 UEFI:NTFS 驱动），本次 BootNext 引导失败/回到原系统，且 BootNext 一次性消耗。
  两种分支都与 UI 的「需手动选择」提示矛盾。
- **影响**：已有 NTFS/非 FAT 启动盘的一键重装自动重启流程失效或误导（BootNext 消耗、Boot#### 残留；用户按提示操作仍无法继续）；不会直接清错盘（守卫未执行）。属功能一致性问题。跨 reboot/unattend 域，供该域复核。
- **证据**：代码；UEFI 固件仅保证 FAT12/16/32（UEFI 2.11 §13.3.1 文件系统格式相关小节/§13.3.4.1）；`probe_existing_usb` 自身注释「UEFI 固件只能读 FAT 分区：NTFS 启动盘（如 Rufus 的 UEFI:NTFS）上的 \EFI\BOOT 固件读不到，不能作为一次性启动目标」（`writer.rs:530`）。
- **修复建议**：`do_reboot` 在 UEFI 下仅当 `probe_existing_usb`/`Ready` 记录 `uefi_boot=true` 时才写 BootNext；否则按 Legacy 路径提示手动选盘并重启（或直接不自动重启）。`Ready` 增加 `uefi_boot` 字段；`target_for_drive` 增加卷文件系统为 FAT 的校验并拒绝非 FAT 分区。对已有启动盘显示「自动启动项不可用，请手动选择 U 盘」并与实际行为一致。

#### D-15（Low / 高置信度）启动盘页在 Legacy BIOS 主机上默认 GPT，无自动回落/警告

- **代码位置**：`src/app.rs:126-129, 167`（默认 `Scheme::Gpt`）；`src/app/boot.rs:93-97`（GPT 时隐藏 Legacy BIOS 选项，仅提示「GPT 方案仅支持 UEFI 启动」）；`src/app/boot.rs:150-180`；`docs/REQUIREMENTS.md:73`（「B3/F3 默认 GPT…已实现；Legacy BIOS 主机自动回落 MBR」）；对照 `src/app/reinstall.rs:771`（重装页按 `is_uefi()` 选 MBR）。
- **问题**：启动盘页默认 GPT，且不读取 `diskinfo::is_uefi()` 自动改选 MBR 或警告。若当前主机是 Legacy BIOS 且用户要给自己做启动盘，默认产物 GPT 只能 UEFI 引导，USB 在本机无法启动；界面仅在用户手动切到 MBR 后才出现 Legacy 选项。需求状态表声称「Legacy BIOS 主机自动回落 MBR」，启动盘页未实现。
- **影响**：Legacy 主机用户可能制作出无法在本机启动的 U 盘；属于可用性/需求符合性问题。也可以辩称启动盘可能给其它机器用，默认 GPT 合理；但至少应提示当前固件模式。
- **证据**：代码；`docs/REQUIREMENTS.md:20, 73`；`README.md` 第 13 行等未说明启动盘页自动回落。微软/UEFI 对 GPT+Legacy 的约束：UEFI 规范；Legacy BIOS 不读 GPT（需要 MBR）。
- **修复建议**：初始化时若 `!is_uefi()` 则默认 MBR 或显示警告（「当前为 Legacy BIOS，GPT 启动盘无法在本机引导」）；或保留默认 GPT 但加显著提示/状态栏固件模式；同步 REQUIREMENTS 描述。

#### D-16（Low / 高置信度）可预见失败在破坏性 `wipe_edges` 之后才检测

- **代码位置**：`src/writer.rs:196-197` 与 `src/formatter.rs:67-68`（先调用 `wipe_edges`）；`src/disk.rs:214-222`（`min_sectors` 在 `wipe_edges` 之后才由 `write_partition_table` 检查）；`src/disk.rs:206-211`（`wipe_edges` 本身无容量预检）；`src/fat32.rs:52-105`（FAT32 布局失败在 `format_fat32` 中才检查）；`src/disk.rs:219` 的 64MiB 下限对 4Kn FAT32 不足（4Kn FAT32 最小约 268MB 以上）。
- **问题**：`wipe_edges()` 先清零首尾 4MiB，然后 `write_partition_table` 才判断容量是否足够；`format_fat32` 的 `plan` 失败（如小 4Kn 盘、簇数不足）也会在分区表写入之后发生。结果是：操作返回错误，但磁盘已被破坏；对磁盘工具的小容量 4Kn 盘或异常容量盘，用户看到「失败」却已丢数据。
- **影响**：低容量/异常盘上的失败路径；无提示的破坏性副作用。常规 ≥7GB 启动盘与常见磁盘不会触发。
- **证据**：代码；`fat32::MIN_CLUSTERS`/`MAX_CLUSTERS`（`fat32.rs:35-36`）。
- **修复建议**：在 `wipe_edges()` 之前做纯计算的预检：`min_sectors`（按扇区大小）、目标文件系统的最小容量、GPT/FAT32 `plan` 是否可满足（`fat32::plan` 是纯函数，可先调用验证）；对 4Kn 提高最小容量/给明确错误；确认无误后再开始破坏性写入。对启动盘，`writer` 已有 `needed` 预检，但 4Kn/分区上限仍应纳入。

#### D-17（Low / 高置信度）磁盘工具「整盘重建 GPT」未创建 MSR

- **代码位置**：`src/disk.rs:268-282`（GPT 只写 1 个 Basic Data 条目）；`src/formatter.rs:66-74`（整盘重建调用）；`src/app/format_page.rs:428-434`（确认框只列一个分区）；对照 `src/unattend.rs` 的重装分区方案会创建 MSR（R2：EFI + MSR + 系统）。
- **问题**：磁盘工具整盘重建选 GPT 时只创建一个 Basic Data 分区，没有 Microsoft Reserved Partition（MSR）。微软当前文档要求 "Add an MSR to each GPT drive to help with partition management"，MSR 大小 16MB；"Windows and GPT FAQ" 更明确："Every GPT disk must contain an MSR"、"Each data drive must contain at least an MSR and one basic data partition"、"The MSR must be created when disk-partitioning information is first written... After the disk is partitioned, there will be no free space left to create an MSR"。RBoot 写完分区表后无法再补建 MSR（除非重新分区）。启动盘/安装介质不需要 MSR（Rufus 标准 GPT+FAT32 安装盘同样没有 MSR；微软 Media Creation Tool 为 MBR），因此本项只针对磁盘工具的整盘 GPT 数据盘；一键重装目标盘由 Windows Setup 自行创建 MSR，不受影响。
- **影响**：Windows 通常仍能挂载该 Basic Data 分区；但该盘不符合 Windows 原生 GPT 数据盘布局，后续转换为动态磁盘（需要 MSR 存放 LDM 数据库）、Storage Spaces、恢复/管理工具可能失败或受限，且分区后无法自动补建。属于兼容性/布局规范问题，不是直接数据丢失。`docs/audit/02-fat32-format.md` L-4 也独立发现此点。
- **证据**：
  - 微软 "UEFI/GPT-based hard drive partitions"（MSR 16MB；"Add an MSR to each GPT drive"；GPT 最多 128 分区、单分区最大 18EB）：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/configure-uefigpt-based-hard-drive-partitions
  - 微软 "Windows and GPT FAQ"（"Every GPT disk must contain an MSR"；MSR 必须在首次写分区信息时创建；小于 16GB 盘 32MB、≥16GB 盘 128MB 的旧版描述）：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq
  - Rufus 标准 GPT 安装介质同样无 MSR（`extra_partitions` 仅在 Windows To Go 等情况加 MSR）：https://github.com/pbatard/rufus/blob/master/src/format.c 、https://github.com/pbatard/rufus/blob/master/src/drive.c
- **修复建议**：整盘重建选择 GPT 时（仅磁盘工具的整盘路径，不影响启动盘/重装 U 盘），在 1MiB 后创建 16MB MSR（GUID `E3C9E316-0B5C-4DB8-817D-F92DF00215AE`，无文件系统、无盘符，类型 GUID 正确、Attributes=0），再把 Basic Data 分区放到其后并保持 1MiB 对齐；更新分区数、`last_usable`/对齐计算、确认框与日志（显示 MSR + 数据分区）；增加测试。若产品希望保持与 Rufus/安装盘一致的最小单分区，则至少在 README 说明磁盘工具 GPT 数据盘不含 MSR 的限制。

### 3.3 信息级观察（Info）

> 以下条目均为 **Info** 级（置信度：高，除行内另注外）；证据以所列代码位置与第 6.3 节对应官方文档为准；影响/建议见各行。

| 编号 | 观察 | 位置 | 建议 |
|---|---|---|---|
| I-01 | `read_layout_with` 用 32KB 固定缓冲并 `min(count, 128)`，不检查 `ioctl_raw` 返回字节数；Windows 最大 128 GPT 条目/MBR 4 项，当前足够（实测 624 字节）。若未来支持 >128 分区，会静默截断 | `src/diskinfo.rs:115, 128, 143` | 可用 `returned`/`count` 校验缓冲是否足够；对 `ERROR_INSUFFICIENT_BUFFER` 重试或报错 |
| I-02 | 枚举/保护扫描硬编码 `0..64`（PhysicalDrive0..63）；>63 号盘（罕见，多盘位/存储阵列）不会被列出或参与引导盘保护 | `src/usb.rs:330, 370` | 改为按设备接口/IOCTL 动态枚举，或提高上限并处理失败；至少记录跳过 |
| I-03 | `bus_name` 缺 BusType 2/4/5/6/9/18/19；显示为「其他」 | `src/diskinfo.rs:260-276` | 补全（ATAPI/1394/SSA/Fibre/iSCSI/SCM/UFS） |
| I-04 | GPT DiskGUID、分区 UniqueGUID、MBR 磁盘签名用 `RandomState`+时间生成（非 CSPRNG）；对唯一性足够，非安全令牌 | `src/disk.rs:37-56, 276, 284` | 无需修改；如要形式合规可用 `BCryptGenRandom`/`CoCreateGuid` |
| I-05 | GPT 写入顺序注释称失败时「磁盘看起来仍是空盘」；但写完备份头后备份 GPT 已完整，固件/Windows 可能从备份恢复出「有分区但无文件系统」的视图 | `src/disk.rs:305-311` | 更准确描述；不影响目标盘用户意图 |
| I-06 | 磁盘工具的 GPT 分区名固定为 `"Windows USB"`，与卷标/用途无关 | `src/disk.rs:279-281` | 可按标签/用途命名或保持简单；仅美观/可识别性 |
| I-07 | `formatter.rs:48-50` 在 `verify_disk` 之后检查 `disk.is_protected`，恒为 false（死代码） | `src/formatter.rs:47-50` | 可删除或改为断言；不影响安全 |
| I-08 | `verify_disk` 返回的 `is_protected` 被强制置 false；调用方不应再依赖该字段 | `src/usb.rs:450-454` | 文档化；或返回 `VerifiedDisk` 类型 |
| I-09 | `check_identity` 即使 `require_usb=false` 也要求总线与 `expected.bus` 相同；USB 桥接设备重枚举后总线变化会被拒绝（安全但可能误拒） | `src/usb.rs:419-421` | 可接受；如遇误拒，记录并允许重新选择 |
| I-10 | `enumerate_all` 在非管理员下无法打开物理盘，启动盘页列表为空；UI 只提示「写入磁盘将会失败」，未直接说明「看不到磁盘是因为未提权」 | `src/usb.rs:370-377`、`src/app/boot.rs:138-148` | 可优化提示文案 |
| I-11 | `format_page` 的非 USB 确认 `ack` 仅按 `bus != 7` 显示；SD 卡/USB 桥接为其它总线时行为不同；内置盘 `removable_flag` 仅用于红色提示 | `src/app/format_page.rs:221, 318-320, 343-350` | 可接受；按总线类型判断与需求一致 |
| I-12 | 分区模式 FAT32 用系统 `FormatEx`（≤32GB），整盘用自写 FAT32；两套实现/限制不同，UI 已有提示；分区模式 >32GB 提示「用整盘重建」，但整盘重建在 >2TiB 盘上受 D-01 影响 | `src/formatter.rs:58-60, 103-112, 321-323` | 见 D-01 修复 |
| I-13 | `iso::mount` 挂载 ISO 为只读 CDROM；ISO 在光驱（DRIVE_CDROM）上时 `path_disks` 对 `\\.\X:` 取 extents 可能失败 → fail-closed 拒绝（把 ISO 放光驱的场景会被拒） | `src/usb.rs:239-250` | 可接受；如要支持光驱，将 CDROM 视为「非目标盘」（但需谨慎） |
| I-14 | `volumes_on_disk` 对打不开/无 extents 的卷直接跳过；跨盘卷检测可能漏掉这类卷 | `src/disk.rs:96-97` | 低概率；可改为对「打开失败但存在」的卷 fail-closed 或记录日志 |
| I-15 | `read_layout` 对每个盘都重建 `LetterIndex`（`protected_disks` 第 5 步）；多盘时可能较慢 | `src/usb.rs:339`、`src/diskinfo.rs:89-90` | 性能优化：`protected_disks` 使用一次 `LetterIndex` |
| I-16 | `system_disk()` / `layout_editor` 使用 `%SystemDrive%` 取默认盘符；`layout_editor` 仅 UI 默认值，不决定清盘目标 | `src/diskinfo.rs:247`、`src/app/layout_editor.rs:265` | 随 D-02 一起改为受信任来源 |

---

## 4. 需实机验证 / 无法验证项

以下结论本报告无法在只读、单盘、非管理员、非 ARM64、无 USB/无 4Kn/无 >2TB 的环境中确认；在验收/发布前应逐项实测并记录固件/系统版本：

1. **真实 USB（非 VHD）上「写分区表 → 自写 FAT32 → `IOCTL_DISK_UPDATE_PROPERTIES` → 不重插即挂载」**：Windows 10/11 对可移动介质缓存旧布局的行为；分别验证启动盘 GPT/FAT32、MBR/FAT32，磁盘工具 GPT+NTFS/exFAT/FAT32。Rufus 的注释显示该 IOCTL 有时不足，需配合清分区/重扫/重插。
2. **UEFI 引导 Basic Data + FAT32 + `\EFI\BOOT\BOOT*.EFI`**：覆盖 AMI/InsydeH2O/Phoenix/Apple/微软 Surface 等固件；Secure Boot 开/关；GPT 与 MBR(0x0C) 两种；验证 InsydeH2O 是否如 Debian #1128432 那样拒识（并在必要时评估 ESP）。
3. **一键重装 Boot#### 短格式路径**：固件是否接受 `HD(PartitionId)` 指向 Basic Data 分区并加载 `\EFI\BOOT\BOOTX64.EFI`；`BootNext` 一次性生效、取消、`cleanup_stale`、残留 Boot####；Secure Boot；README 已声明未端到端验证。
4. **>2TiB 磁盘/USB**：修复后验证 3TB/4TB/20TB（512e 与 4Kn）GPT 分区覆盖整盘；NTFS/exFAT 可用容量；FAT32 的 2TiB 分区在 Windows 上的挂载、`chkdsk`、读写、`mount_partition`；>2TB 启动盘实际行为。
5. **4Kn 设备**：`sector_size` 识别 4096、GPT 头/条目/备份位置、FAT32 4Kn 格式化与 Windows 挂载、MBR/legacy（预期失败）、`hidden_sectors`/1MiB 对齐、`wipe_edges`。
6. **系统盘识别（D-02）**：在当前用户/系统环境设置 `SystemDrive` 指向其它盘，确认 `system_disk()` 行为（应修复后拒绝/忽略）；在 WinPE/非标准外壳下运行行为。
7. **ARM64（D-03）**：ARM64 主机用 x64 构建运行，验证 `native_arch`、镜像架构选择、`reboot::native_boot_file`；再以 ARM64 构建验证正常路径。
8. **`diskpart` 输出格式**（WinPE 实际语言/版本）：
   - `uniqueid disk`：GPT 是否带花括号、大小写、是否前导零；MBR 是否 8 位十六进制、大小写/前导零；`read_layout` 的 `disk_id` 是否可被守卫脚本子串匹配（否则守卫会安全中止，但不该误拒）。
   - `detail disk`：`Type:`/`Bus Type:` 的值在中文 WinPE 中是否仍为 `USB` 等英文；若本地化导致 `RB_ISUSB` 无法置 1，需评估「守卫不误清安装盘」的兜底（DiskID 仍可保护，但若系统盘本身是 USB 桥接非 USB 总线则例外）。
   - 建议在 zh-CN 与 en-US WinPE 各测一次。
9. **`mount_partition` / 盘符**：`SetVolumeMountPointW` 对普通 FAT32 卷与 **ESP** 的成功率；`GetLogicalDrives` 对 `subst`/网络盘/保留盘符的覆盖；`GetVolumePathNamesForVolumeNameW` 暂时失败；自动挂载关闭（`mountvol /N`）；ESP 在 Windows 11 被锁时的 `lock_disk` 行为。
10. **`canonicalize` 路径边界**：卷挂载到文件夹（无盘符）时返回 `\\?\Volume{GUID}\...` 还是宿主盘路径；`subst` 盘；映射网络盘；`\\?\UNC`；`\\.\` 设备路径；文件尚不存在（下载中/临时）时的 `absolute` 回退；ISO 路径与 TEMP 在目标盘的检测是否真的拒绝。
11. **`bootsect /nt60 X: /force /mbr`**：在 RBoot 写好的 MBR 表中运行后，分区表、磁盘签名、活动标志是否保留；Legacy BIOS 实机能否从该 U 盘启动；`bootsect` 是否失败但 UEFI 不受影响。
12. **FAT32 细节**：>32GB FAT32 在 Windows 10/11 的挂载/`chkdsk`；2TiB 边界；4Kn；数据区 1MiB 对齐；`hidden_sectors`；`FSInfo` 空闲簇（`clusters-1`）与根目录占 1 簇的假设；Windows 11 2026 的 2TB 格式化上限变化对兼容性的影响。
13. **`query_descriptor` 超长描述符**：寻找 vendor/product/serial 较长或带大量 raw properties 的 USB 设备，确认 1024 字节是否被截断/`ERROR_MORE_DATA`。
14. **跨盘动态卷/存储空间**：在动态卷、Storage Spaces、ReFS 卷上验证 `volumes_on_disk` 的 extents 行为、`system_disk()` 拒绝、`protected_disks` 是否覆盖全部成员盘；`volumes_on_disk` 跳过的卷是否可能绕过跨盘检测。
15. **磁盘号重排/热插拔**：WinPE 中 U 盘占用 Disk 0 时守卫的安全中止路径；旧系统与 WinPE 盘号变化；格式化后换盘/BootNext 目标盘被拔；`enumerate_all` 在热插拔时的缓存一致性。
16. **双系统/多 ESP**：系统盘有 ESP 且另一内置盘有 ESP/活动分区时，磁盘工具是否应保护（D-04 的产品决策）；Windows 装在内部盘、引导在 USB 盘的情形。
17. **`format_fat32` 失败路径**：小 4Kn 盘、极小盘、`plan` 失败时 `wipe_edges` 已执行的实际结果（D-16）。
18. **`read_layout` 与 `diskpart`/`Get-Partition` 对 MBR 扩展分区、动态卷、MSR/恢复分区的枚举差异**；`has_boot_partition` 对 GPT 的识别。
19. **`GetNativeSystemInfo` 的实测**（ARM64）与 `IsWow64Process2` 修复验证。
20. **`WinPE/Setup` 守卫端到端**：README 已声明未验证；建议在虚拟机（UEFI + 真实/虚拟磁盘 + 真实 WinPE）完整跑一遍「制作 → 重启 → 守卫 → 清盘 → 安装 → 首次启动」。
21. **`FormatEx` 后的分区表回读**（与 `docs/audit/02-fat32-format.md` M-3 对应）：MBR 盘分区模式/整盘 NTFS/exFAT 格式化后，读回 MBR 分区类型（FAT32 是否仍为 `0x0C`、NTFS/exFAT 是否 `0x07`、活动标志/磁盘签名是否保留）；GPT 盘读回 Basic Data GUID 与保护性 MBR 是否被 `FormatEx` 改写；若被改写，需要按 02 报告建议在格式化后校正。

---

## 5. 与 README / REQUIREMENTS 的差异

| 文档表述 | 代码实际 | 结论 |
|---|---|---|
| README 第 62 行：系统盘（`GetSystemWindowsDirectoryW`）、本程序盘、**引导分区所在的其它磁盘一律受保护** | 仅当系统盘本身无 ESP/活动分区时扫描非 USB 盘；读失败跳过；USB 引导盘排除 | 部分符合；D-04；建议改代码或文档 |
| README 第 62 行：任何一项无法解析就**把所有磁盘视为受保护** | `extra_paths`、Windows 目录、exe、系统盘/保护列表符合；`%SystemDrive%`、boot 分区 `read_layout`、临时目录为尽力/fail-open | 部分符合；D-04/D-05；README 过度承诺 |
| README 第 63 行：型号/序列号/容量/总线 **+ 保护状态**，在只读句柄和最终读写句柄各核对一次 | 保护状态在只读句柄前核对；最终 RW 句柄只复核身份（未再核对保护列表） | 部分符合；D-10 |
| README 第 64 行：镜像所在盘/临时目录检测，**无法确认时拒绝** | 镜像 `extra_paths` 失败即拒绝；临时目录失败被忽略 | 部分符合；D-05 |
| README 第 41-49 行 / B2：只列出 USB 磁盘、排除系统盘/程序盘、镜像在目标盘拒绝、写前二次校验、锁定卸载所有卷 | 启动盘页符合；磁盘工具页按 F1 展示全部盘并标保护；`allow_vhd` 仅调试版；临时目录为尽力 | 基本符合 |
| README 第 45-46 行 / B3：GPT 支持 UEFI，MBR 支持 UEFI+Legacy；1MiB 对齐；GPT 备份；保护性 MBR | 字段/CRC/备份/PMBR 正确；>2TiB 截断（D-01）；4Kn MBR CHS（D-12）；对齐在截断时失效 | 基本符合，存在 D-01/D-12 |
| REQUIREMENTS 第 20/73 行：B3/F3 默认 GPT；**Legacy BIOS 主机自动回落 MBR** | 重装页按 `is_uefi()` 回落；启动盘页/格式工具页默认 GPT，无自动判断/警告 | 部分符合；D-15 |
| REQUIREMENTS 第 42 行 / F1：展示全部本地磁盘，系统盘/程序盘标记受保护、只读查看 | 符合；另外引导分区保护有条件（D-04）；非 USB 盘细化为 `bus != 7` 需勾选 | 基本符合 |
| REQUIREMENTS 第 44 行 / F3：整盘重建/分区格式化；FAT32 不受 32GB 限制 | 整盘自写 FAT32 不受 32GB 限制；分区模式仍用系统 FormatEx（>32GB 拒绝并提示）；>2TiB 受影响（D-01） | 基本符合 |
| REQUIREMENTS 第 44 行 / F3：整盘重建 GPT；Windows 原生 GPT 数据盘布局 | 只建 Basic Data，不建 MSR（D-17）；启动盘/安装盘无 MSR 合理 | 与 Windows 原生 GPT 布局有差异（低） |
| README 第 104-107 行：一键重装 WinPE 部分未实测、守卫安全中止等 | 与代码一致；另有 D-02（SystemDrive）与 D-14（BootNext）风险 | 与文档一致 |
| README 第 62-63 行「跨多块磁盘的动态卷/存储空间直接拒绝」 | `volumes_on_disk` 跨盘检测；打不开/无 extents 的卷被跳过（可能漏检，I-14）；`system_disk` 唯一盘；`protected_disks` 保护所有 extents | 基本符合，存在低概率缺口 |

---

## 6. 附录

### 6.1 结构体偏移推导（x64，MSVC 默认 8 字节对齐；x86 默认对齐下亦同）

#### `PARTITION_INFORMATION_EX`（144 字节）

| 偏移 | 大小 | 字段 | 代码读取 |
|---|---|---|---|
| 0 | 4 | `PartitionStyle`（PARTITION_STYLE 枚举） | `o+0` |
| 4 | 2 | `PartitionOrdinal`（winioctl.h/ntdddisk.h 当前定义；旧文档可能没有） | —（不读） |
| 6 | 2 | 填充（使 `StartingOffset` 对齐到 8） | — |
| 8 | 8 | `StartingOffset`（LARGE_INTEGER） | `u64_at(o+8)` |
| 16 | 8 | `PartitionLength` | `u64_at(o+16)` |
| 24 | 4 | `PartitionNumber` | `u32_at(o+24)` |
| 28 | 1 | `RewritePartition` | — |
| 29 | 1 | `IsServicePartition` | — |
| 30 | 2 | 填充 | — |
| 32 | 24 / 112 | 联合 `Mbr` / `Gpt` | 见下 |
| 144 | | 结构大小 | 步长 144 |

- `PARTITION_INFORMATION_MBR`（联合体偏移 32）：`PartitionType@+0` → 32；`BootIndicator@+1` → 33；`RecognizedPartition@+2` → 34；填充；`HiddenSectors@+4` → 36；`PartitionId@+8` → 40..56。代码读 `buf[o+32]`（类型）、`buf[o+33]`（活动）**正确**。
- `PARTITION_INFORMATION_GPT`（联合体偏移 32）：`PartitionType@+0` → 32..48；`PartitionId@+16` → 48..64；`Attributes@+32` → 64..72；`Name[36]@+40` → 72..144。代码读 `o+32..48`（类型）、`o+48..64`（分区 GUID）**正确**。
- 关键点：`PartitionOrdinal` 为 **2 字节**（WORD/USHORT），即使存在，也只占 4..6，后接 2 字节填充；`StartingOffset` 仍在 8。若按不含该字段的旧定义，`StartingOffset` 同样在 8（4 字节 style + 4 字节填充）。两种定义下其余偏移与 144 字节大小一致。windows-sys 0.61.2 的生成结构没有 `PartitionOrdinal`，不影响本代码。

#### `DRIVE_LAYOUT_INFORMATION_EX`

| 偏移 | 大小 | 字段 | 代码读取 |
|---|---|---|---|
| 0 | 4 | `PartitionStyle` | `u32_at(0)`（0=MBR,1=GPT,2=RAW） |
| 4 | 4 | `PartitionCount` | `u32_at(4)` |
| 8 | 8 / 40 | 联合 `Mbr`（Signature@+0→8, CheckSum@+4→12） / `Gpt`（DiskId@+0→8..24, StartingUsableOffset@+16→24, UsableLength@+24→32, MaxPartitionCount@+32→40） | MBR：`u32_at(8)`；GPT：`buf[8..24]` |
| 48 | 144×n | `PartitionEntry[]` | `o = 48 + i*144` |

- 联合体大小由 GPT 成员决定：40 字节，故 `PartitionEntry` 位于 8+40=48。实测 4 个分区正好在 48/192/336/480，返回 624=48+4×144。

### 6.2 只读实测原始数据（本机）

```
Get-Disk:
  Number 0  Samsung SSD 980 PRO 1TB  NVMe  GPT  Guid {4d88c5aa-c104-45a0-ac32-5f0f084fb543}  Size 1000204886016

Get-Partition:
  Disk 0 #1  Type System    Guid {6112c0dc-af21-4f3f-9902-79a3693bbf9d}  Offset 1048576      Size 314572800
  Disk 0 #2  Type Reserved  Guid {14746525-0cbb-4480-b5d9-9c1507b6f6b0}  Offset 315621376    Size 16777216
  Disk 0 #3  C: Basic       Guid {7b2c64f4-a9b0-433e-a8ab-dd8044f55188}  Offset 332398592    Size 499289948160
  Disk 0 #4  D: Basic       Guid {64b2119b-1773-4685-a717-60fb4f2edfd6}  Offset 499622346752 Size 500581793792

IOCTL_DISK_GET_DRIVE_LAYOUT_EX (access=0):
  ok=True ret=624
  style=1 count=4
  DiskId bytes 8..24 = AAC5884D 04C1 45A0 AC32 5F0F084FB543
    -> fmt_guid = {4D88C5AA-C104-45A0-AC32-5F0F084FB543}  (matches Get-Disk)
  usableOff@24=17408  usableLen@32=1000204851712  maxPart@40=128
  entry[0] @48  style=1 num=1 start=1048576      len=314572800     type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B (ESP)
  entry[1] @192 style=1 num=2 start=315621376    len=16777216      type=E3C9E316-0B5C-4DB8-817D-F92DF00215AE (MSR)
  entry[2] @336 style=1 num=3 start=332398592    len=499289948160  type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 (Basic)
  entry[3] @480 style=1 num=4 start=499622346752 len=500581793792  type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 (Basic)
  partIds match Get-Partition

IOCTL_STORAGE_QUERY_PROPERTY (access=0):
  ok=True ret=396  Size@4=396 Version@0=40 Removable@10=0
  VendorIdOffset@12=0 ProductIdOffset@16=57 SerialNumberOffset@24=139 BusType@28=17
  product="Samsung SSD 980 "  serial="0025_38B3_11B0_BD53."

IOCTL_DISK_GET_DRIVE_GEOMETRY_EX (access=0):
  ok=True ret=112  BytesPerSector@20=512  DiskSize@24=1000204886016

FindFirstVolumeW:
  \\?\Volume{7b2c64f4-...}\  (C:)
  \\?\Volume{64b2119b-...}\  (D:)
  \\?\Volume{6112c0dc-...}\  (ESP; no drive letter)
GetVolumePathNamesForVolumeNameW(ESP) -> empty
CreateFileW("\\?\Volume{6112c0dc-...}", access=0) -> OK; extents num=1 disk=0 start=1048576 len=314572800
CreateFileW("\\?\Volume{6112c0dc-...}\", access=0) -> FAIL err=3
```

### 6.3 主要参考

**规范 / 微软文档**

- UEFI Specification 2.11（GPT / 保护性 MBR / 可移动介质引导 / ESP）：
  - GPT 布局：https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html
  - Boot Manager（3.5.1.1 Removable Media Boot Behavior）：https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html
  - 13. Protocols – Media Access（13.3.1/13.3.4）：https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html
  - PDF：https://uefi.org/sites/default/files/resources/UEFI_Spec_Final_2.11.pdf
- `DRIVE_LAYOUT_INFORMATION_EX`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-drive_layout_information_ex
- `PARTITION_INFORMATION_EX`（Win32）：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-partition_information_ex ；WDK（含 `PartitionOrdinal`）：https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntdddisk/ns-ntdddisk-_partition_information_ex ；NtDoc 对照：https://ntdoc.m417z.com/partition_information_ex
- `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-ioctl_disk_get_drive_layout_ex
- `DISK_GEOMETRY_EX`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-disk_geometry_ex
- `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` / `VOLUME_DISK_EXTENTS`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-ioctl_volume_get_volume_disk_extents
- `STORAGE_DEVICE_DESCRIPTOR`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-storage_device_descriptor
- `IOCTL_STORAGE_QUERY_PROPERTY`：https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddstor/ni-ntddstor-ioctl_storage_query_property
- `FSCTL_LOCK_VOLUME`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume ；`FSCTL_DISMOUNT_VOLUME`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_dismount_volume
- `IOCTL_DISK_UPDATE_PROPERTIES`：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-ioctl_disk_update_properties
- `GetFinalPathNameByHandleW`：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getfinalpathnamebyhandlew
- `GetSystemWindowsDirectoryW`：https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getsystemwindowsdirectoryw
- `GetNativeSystemInfo`：https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo
- `IsWow64Process2`：https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2
- `GetFirmwareType`：https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getfirmwaretype
- `GetLogicalDrives`：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getlogicaldrives
- `SetVolumeMountPointW`：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setvolumemountpointw
- `GetVolumePathNamesForVolumeNameW`：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumepathnamesforvolumenamew
- `uniqueid`（diskpart）：https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/uniqueid
- UEFI/GPT-based hard drive partitions：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/configure-uefigpt-based-hard-drive-partitions
- Windows and GPT FAQ：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq
- FAT32 2TB 理论上限（Raymond Chen）：https://learn.microsoft.com/en-us/previous-versions/technet-magazine/cc160978(v=msdn.10)
- FAT32 Maximum Volume Sizes：https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10)
- Arm 上 x86/x64 仿真与检测：https://raw.githubusercontent.com/MicrosoftDocs/windows-dev-docs/refs/heads/docs/landing/arm-docs/apps-on-arm-x86-emulation.md

**开源参考**

- Rufus 源码：
  - `src/drive.c`（`CreatePartition`、`AltMountVolume`、`MountVolume`、`ClearPartition`）：https://github.com/pbatard/rufus/blob/master/src/drive.c
  - `src/format.c`（`FormatThread`、`extra_partitions`、`write_as_esp`、`AltMountVolume`）：https://github.com/pbatard/rufus/blob/master/src/format.c
  - `src/rufus.c`（`write_as_esp` 设置、ISO→ESP 选项）：https://github.com/pbatard/rufus/blob/master/src/rufus.c
- Debian Bug #1128432（InsydeH2O / GPT / ESP 类型）：https://bugs.debian.org/cgi-bin/bugreport.cgi?bug=1128432
- ArchWiki EFI system partition（ESP 必需性、3.5.1.1/13.3.1.1 引用）：https://wiki.archlinux.org/title/EFI_system_partition
- grub-devel 关于外部盘 MBR 0x0B/0x0C + FAT32 UEFI 引导的讨论：http://yhbt.net/lore/grub-devel/13693678472684223855@scdbackup.webframe.org/T/
- Wine MR（ARM64 下 x64 进程 `GetNativeSystemInfo` 行为）：https://list.winehq.org/hyperkitty/list/wine-gitlab@list.winehq.org/thread/7VUFKZKU4DH2IIGOHMRCAGUNACNZZBU2/

**本仓库**

- `README.md`、`docs/REQUIREMENTS.md`
- `src/usb.rs`、`src/disk.rs`、`src/diskinfo.rs`、`src/winutil.rs`
- `src/writer.rs`、`src/formatter.rs`、`src/fat32.rs`、`src/fmt.rs`、`src/wim.rs`、`src/iso.rs`、`src/reboot.rs`、`src/unattend.rs`
- `src/app.rs`、`src/app/boot.rs`、`src/app/format_page.rs`、`src/app/reinstall.rs`、`src/app/layout_editor.rs`、`src/main.rs`

---

*报告完。所有代码行号基于审计时工作区（提交 `8986468`）；如后续提交修改，请以 `git diff` 为准重新核对。*
