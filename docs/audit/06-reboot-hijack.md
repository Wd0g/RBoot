# 06 · UEFI 一次性启动项与重启接管（reboot_hijack）审计报告

- **审计领域**：UEFI 一次性启动项（`Boot####` + `BootNext`）与重启接管
- **审计对象**：`src/reboot.rs`、`src/app/reinstall.rs`（`do_reboot` / 倒计时 / 取消）、`src/main.rs`（`cleanup_stale` 调用）；并核对 `src/diskinfo.rs`、`src/usb.rs`、`src/disk.rs`、`src/writer.rs`、`src/unattend.rs`、`src/app.rs` 中与本流程直接相关的代码
- **审计日期**：2026-12-15
- **审计方式**：只读静态代码审计 + 独立字节级复算 + 对照 UEFI 规范、Microsoft Learn、EDK2/GRUB 等参考实现与 GitHub/论坛实机报告
- **只读声明**：本次审计未写入 NVRAM、未重启、未修改任何引导项、未修改任何源码；除本报告外未在工作区写入任何文件；已有单元测试仅作静态复核，未执行（原因见 §1.2）

---

## 0. 结论摘要（Top findings）

**总体判断**：`reboot_hijack` 的“字节层”实现质量较高——`EFI_LOAD_OPTION`、`HD/File/End` 设备路径、MBR 签名/GPT 分区 GUID 的来源与字节序、`BootNext` 的 UINT16 LE 编码、权限启用与 `ERROR_NOT_ALL_ASSIGNED` 检查、`InitiateSystemShutdownExW` 的参数与原因字，均与 UEFI 规范 / Microsoft Learn / EDK2 参考实现一致；**未发现设备路径结构偏移、字节序或 BootOrder 被改写的代码级错误**（IOCTL 结构偏移已用独立脚本核验，见附录 B）。主要缺陷集中在**生命周期与安全边界**：

1. **H-1（High）**：应用内“取消重启”是安全的，但**取消/中止并非只有这一条路径**。若用户按 `docs/REINSTALL_GUIDE.md:45` 推荐的方式用 `shutdown /a` 取消，或关机被其他应用/服务/系统取消、倒计时到期后机器并未重启，RBoot **不会撤销 `BootNext`/`Boot####`**，倒计时 UI 会永久停在“1 秒”且窗口无法正常关闭；此时任何一次普通重启都会再次进入重装 U 盘，而 U 盘上的 `armed.flag` 仍在，守卫会在 10 秒倒计时后**清空目标系统盘**。这是本领域最严重的安全问题。
2. **M-1（Medium）**：已有 NTFS 启动盘（如 diskpart 建 NTFS 分区后复制 ISO 的安装盘；Rufus UEFI:NTFS 的数据分区若含镜像的 `efi\boot` 亦然）在“已有启动盘”面板会被标为“无法自动设置”，但 `inject_run` 不告警、Ready 栏仍显示“全自动重装”；`target_for_drive` 只在 NTFS 分区里找到 `\EFI\BOOT\BOOTX64.EFI` 就照常写 `BootNext`，而绝大多数固件读不了 NTFS，导致自动引导失败并留下 BootNext/Boot####。
3. **M-2（Medium）**：重启前只复核**系统盘**身份，不复核**U 盘**身份；`Ready` 只保存盘符，重启时按当前盘符重新解析物理盘/分区。U 盘热插拔换盘符、被换成另一块可引导盘时，可能把启动项指向错误分区（或安全失败）。
4. **M-3（Medium）**：`BootNext` 在相当一部分固件上**不被采用、不持久或被 BootOrder 幽灵项影响**（HP Insyde F.14、Lenovo X1C5、ASUS、MSI AMI、Acer 等均有报告）；RBoot 的读回校验只能证明 NVRAM 写入成功，不能证明固件会引导它，应用也没有检测/回退（指南仅要求手动选 U 盘）。
5. **M-4（Medium）**：取消/外部中止只清 NVRAM，**不撤销 U 盘上的 `armed.flag`**（该令牌在“制作 / 写入应答文件”时就已生成）。用户取消后若日后手动从该 U 盘引导，仍会在无 RBoot 再次确认的情况下清空记录的目标盘。
6. **M-5（Medium）**：Release 只构建 x64；在 Windows 11 ARM64 上以 x64 模拟运行时，`GetNativeSystemInfo` 返回的是**模拟架构**（AMD64），`native_boot_file()`/`native_arch()` 均误判；ARM64 镜像会被错误拒绝，x64 镜像又会被错误放行，启动项可能指向 ARM64 固件无法加载的 `bootx64.efi`。
7. **M-6（Medium，触发概率低）**：`disarm` 与 `cleanup_stale` **忽略删除失败、不读回确认**，却让 UI 回到“已取消”/日志写“已清除”。若 `BootNext` 删除失败，用户以为已取消，下次重启仍会进入重装。
8. 其余为 Low/Info：预存 `BootNext` 被覆盖不恢复、读回失败留下悬空 `BootNext`、`get_efi_var` 把读取错误当“不存在”、槽位不排除 BootOrder 已引用编号、成功重装后 `Boot####` 永久残留、Legacy BIOS 文案误导、`Boot####` 不做内容读回、x86 镜像 + x64 UEFI 的回退选错架构、多实例竞态、系统盘身份复核基准不一致等（详见 §3）。

> 定级口径：Critical＝无需额外条件即可造成数据丢失/系统不可用；High＝明确路径可造成数据丢失或严重功能失效；Medium＝功能失败或高影响兼容性/边界；Low＝低概率/边界/健壮性；Info＝建议。H-1 的后果是全盘清空，但需要“外部中止后再重启且未重新打开 RBoot”这一附加条件，故定级 High（若只看影响可视为 Critical）。

---

## 1. 审计范围、方法与限制

### 1.1 读过的代码

| 文件 | 关注点 |
|---|---|
| `src/reboot.rs` | 常量、设备路径、`EFI_LOAD_OPTION`、权限、变量读写、目标分区解析、`arm_next_boot`、`cleanup_stale`、`disarm`、关机/取消、单元测试 |
| `src/app/reinstall.rs` | `Ready`、`RebootPhase`、倒计时 UI、`ask_confirm_reboot`、`do_reboot`、`cancel_countdown`、已有 U 盘面板、Legacy 文案 |
| `src/main.rs` | 提权与 `cleanup_stale` 启动线程 |
| `src/app.rs` | 200 ms tick、`try_close`、`on_tick`、`busy`、无单实例保护 |
| `src/diskinfo.rs` | `DRIVE_LAYOUT_INFORMATION_EX` 原始解析、盘符→分区、`is_uefi`、`system_disk`、`native_arch` |
| `src/usb.rs` | `sector_size`、`volume_extents`、盘符→物理盘、`enumerate_all` |
| `src/disk.rs` | MBR 签名 / GPT 分区 GUID 的生成、`IOCTL_DISK_UPDATE_PROPERTIES` |
| `src/writer.rs` | 重装 U 盘/已有 U 盘写入、架构判定、`uefi_boot`、`armed.flag` 写入 |
| `src/unattend.rs` | 守卫脚本的一次性令牌与 `armed.flag`/`fired.flag` 语义（跨领域关联） |
| `README.md`、`docs/REINSTALL_GUIDE.md`、`docs/REQUIREMENTS.md` | 功能承诺、取消方式、已知限制 |

另外用 `grep` 全仓确认：`BootOrder` 从未被任何代码写入；只有 `reboot.rs` 读写 `BootNext`/`Boot####`。

### 1.2 验证手段与限制

- **做了**：
  - 对照 Microsoft Learn 的 `Set/GetFirmwareEnvironmentVariableExW`、`GetFirmwareEnvironmentVariableW`、`AdjustTokenPrivileges`、`InitiateSystemShutdownExW`、`AbortSystemShutdownW`、`GetFirmwareType`、`GetNativeSystemInfo`、`IsWow64Process2`、关机原因码、`DRIVE_LAYOUT_INFORMATION_EX`/`PARTITION_INFORMATION_EX`/`DISK_GEOMETRY_EX`/`VOLUME_DISK_EXTENTS` 文档；
  - 对照 UEFI 规范（3.1.2 Load Option Processing、3.3 Globally Defined Variables、3.5.1.1 Removable Media Boot Behavior、10.3.5.1 Hard Drive）与 EDK2 `BmBoot.c`、`BdsEntry.c` 参考实现；
  - 用独立 Python 脚本复算 `build_device_path` / `build_load_option` 的字节布局与 `cleanup_stale` 的描述解析（附录 A）；
  - 用独立 Python `ctypes` 按 Windows C ABI 复算 `DRIVE_LAYOUT_INFORMATION_EX` / `PARTITION_INFORMATION_EX` 的字段偏移，并与 `windows-sys 0.61.2` 生成的结构体、Microsoft Learn 字段顺序互相核对（附录 B）；
  - 查阅 GitHub issue、内核邮件列表、发行版论坛与 OSDev 的实机固件兼容性报告（§7）。
- **未做 / 限制**：
  - 未在真机或虚拟机中演练“写入 NVRAM → 重启 → 短格式设备路径展开 → WinPE 守卫”的端到端流程（遵守只读约束；且 README:104 也承认该阶段未端到端验证）；
  - 未运行 `cargo test`：一方面审计约束为只读，另一方面 `cargo`/`rustc` 不在当前 `PATH`（工具链位于 `%USERPROFILE%\.cargo\bin`），运行构建会写入 `target/`。已有测试（`device_path_layout`、`mbr_signature_is_padded`、`load_option_header`、`live_readonly`）仅静态复核，并用附录 A 的独立复算替代；
  - `uefi.org` 的 2.10/2.11 HTML 与 PDF 直连在本环境返回 Cloudflare 403，规范原文通过 uefi.org PDF 的搜索摘录与 Red Hat Bugzilla #1189284 的逐字转录交叉核对（§7）；
  - 固件行为（是否采用 `BootNext`、是否展开短格式路径、是否接受非 ESP 类型 FAT 分区、是否读 NTFS、Secure Boot 对具体镜像的信任等）无法在静态审计中确认，统一列入 §4“需实机验证项”。

### 1.3 检查项覆盖矩阵

| 检查项 | 结论 | 说明 / 问题编号 |
|---|---|---|
| `SetFirmwareEnvironmentVariableExW` / `GetFirmwareEnvironmentVariableW` 用法 | ✅ 基本正确 | GUID、属性、空数据删除、临时宽字符串生命周期均正确；读取错误处理见 L-2 |
| EFI_GLOBAL_GUID 与属性 `0x07` | ✅ 正确 | `8BE4DF61-93CA-11D2-AA0D-00E098032B8C`；NV\|BS\|RT |
| `SeSystemEnvironmentPrivilege` / `SeShutdownPrivilege` 启用与错误处理 | ✅ 正确 | 检查 `ERROR_NOT_ALL_ASSIGNED`（1300）符合 MS 文档 |
| `EFI_LOAD_OPTION` 布局与属性 | ✅ 正确 | Attributes=1（ACTIVE）、FilePathListLength、UTF-16LE 描述、设备路径、无可选数据 |
| HD 节点（分区号/起始 LBA/大小/签名/格式/签名类型） | ✅ 正确 | 42 字节；字段、取值与字节序均正确；LBA 按逻辑扇区换算 |
| File Path 节点 / End 节点 | ✅ 正确 | UTF-16LE + NUL；`0x7F 0xFF 04 00` |
| MBR 签名 / GPT 分区 GUID 来源与字节序 | ✅ 正确 | `DRIVE_LAYOUT_INFORMATION_MBR.Signature` / `PARTITION_INFORMATION_GPT.PartitionId`，原始字节直接入节点 |
| IOCTL 结构偏移（`diskinfo`） | ✅ 正确 | 48 + 144·n；`o+32`/`o+48`；`PartitionOrdinal` 只占 padding（附录 B） |
| 启动文件名按架构选择 | ⚠️ 基本正确，边界有缺陷 | x64/x86/ARM64 常规路径正确；ARM64 模拟见 M-5；回退列表见 L-7 |
| `Boot####` 编号选择 / 空闲查找 | ⚠️ 有改进空间 | 范围内 0x0B07–0x0B47；不排除 BootOrder 引用（L-3）；读错误当空闲（L-2） |
| `BootNext` 写入 / 读回 / 失败回滚 | ⚠️ 不完整 | 读回 BootNext 正确；不回滚 BootNext（L-1）；不读回 Boot####（L-6）；不保存预存值 |
| 不改 BootOrder 的一次性语义 | ✅ 代码正确，⚠️ 固件兼容 | 代码确未写 BootOrder；固件可能忽略/持久化 BootNext（M-3、L-3） |
| `BootNext` 被固件消费与遗留 `Boot####` | ⚠️ 有遗留 | 成功重装后 `Boot####` 残留且无法自动清理（L-4） |
| `cleanup_stale` 描述解析与“只清 RBoot 项” | ✅ 设计正确，⚠️ 覆盖有限 | 解析偏移正确、仅清描述含 RBoot 的项；只覆盖 BootNext 仍指向的情形；删除失败不校验（M-6、L-4） |
| `disarm` | ⚠️ 有缺口 | 顺序正确；忽略错误、无读回（M-6）；不撤销 U 盘令牌（M-4） |
| `InitiateSystemShutdownExW` 参数 / 原因字 / 倒计时 | ✅ 正确 | 本地、强制关应用、重启、`0x80020004`＝PLANNED+OS+RECONFIG |
| `AbortSystemShutdownW` | ✅ 正确 | 本地、`SeShutdownPrivilege`、与取消顺序一致 |
| 重启前重新核对系统盘身份 | ✅ 基本正确 | 磁盘号 + Disk ID 复查；基准差异见 L-9 |
| UEFI 与 Legacy BIOS 分支 | ✅ 逻辑安全，⚠️ 文案缺陷 | Legacy 不写 NVRAM、提示手动；确认框/关机消息误导（L-5） |
| Secure Boot | ✅ 无代码层冲突 | 无需关闭 Secure Boot；NVRAM 写入不受 Secure Boot 影响；U 盘镜像仍需合法签名（需实机验证） |
| 常见固件兼容性 | ⚠️ 主要风险 | BootNext 不被采用/不持久；短格式路径、NTFS、大小写、非 ESP 分区（M-3、M-1、V 项） |
| 从 U 盘盘符到目标分区的映射 | ✅ 单分区场景正确 | 依赖“盘符→extents→偏移→分区→盘符”链路；身份不复核（M-2） |

---

## 2. 确认无误项

以下各项逐条对照了代码、Microsoft Learn 与 UEFI 规范/参考实现，**未发现问题**（或仅有与本项无关的改进建议）。

### 2.1 变量、GUID、属性与权限

1. **EFI 全局变量 GUID 正确**：`src/reboot.rs:28` 的 `{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}` 即 `EFI_GLOBAL_VARIABLE`，`Boot####`/`BootNext`/`BootOrder` 均在该命名空间。`SetFirmwareEnvironmentVariableExW`/`GetFirmwareEnvironmentVariableW` 的 `lpGuid` 需要 `{xxxxxxxx-...}` 字符串格式（[MS Learn SetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)、[GetFirmwareEnvironmentVariableW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariablew)，访问 2026-12-15），代码格式正确。
2. **属性 `0x07` 正确**：`ATTR_NV_BS_RT = 0x07`＝`NON_VOLATILE(1)|BOOTSERVICE_ACCESS(2)|RUNTIME_ACCESS(4)`；UEFI 规范 Table 3.3 规定 `Boot####` / `BootNext` 的属性为 **NV, BS, RT**（[UEFI 2.10 PDF](https://uefi.org/sites/default/files/resources/UEFI_Spec_2_10_Oct23.pdf)；2.11 HTML 同表：[03_Boot_Manager.html](https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html)，搜索摘录核对日期 2026-12-15）。`RUNTIME_ACCESS` 同时带 `BOOTSERVICE_ACCESS`，符合 MS 文档的约束。
3. **删除语义正确**：`set_efi_var(name, &[])` 以 `pValue = NULL`、`nSize = 0`、`dwAttributes = 0x07` 调用。MS 文档明确：“Unless the APPEND_WRITE/AUTHENTICATED_WRITE_ACCESS/TIME_BASED... attribute is set, setting nSize to zero will result in the deletion of this variable”；0x07 不含这些位，因此删除有效。UEFI `SetVariable` 也规定 `DataSize == 0` 即删除（MS Learn 与 UEFI 2.10 §8.2 摘录）。不存在“属性非 0 导致无法删除”的规范障碍。
4. **`BootNext` 载荷正确**：`BootNext` 是单个 **UINT16**，代码写 `slot.to_le_bytes()`（`src/reboot.rs:208`）；`Boot0B07` 对应字节 `07 0B`。读回只比较前两字节、允许更长的读取结果，属于合理的宽松处理（`src/reboot.rs:213-214`）。
5. **权限启用正确**：`OpenProcessToken(TOKEN_ADJUST_PRIVILEGES|TOKEN_QUERY)` → `LookupPrivilegeValueW(NULL, name, ...)` → `AdjustTokenPrivileges`，并在 `AdjustTokenPrivileges` 返回非 0 时**仍检查 `ERROR_NOT_ALL_ASSIGNED`（1300）**（`src/reboot.rs:94-118`）。这与 MS 文档“函数可能返回成功但并未分配全部权限，必须检查 `GetLastError` 是否为 `ERROR_SUCCESS` 或 `ERROR_NOT_ALL_ASSIGNED`”完全一致（[AdjustTokenPrivileges](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-adjusttokenprivileges)）；`last_os_error()` 在 `CloseHandle` 之前读取，顺序正确。
6. **写/读变量所需权限正确**：`SeSystemEnvironmentPrivilege` 用于 Set/Get firmware variables；`SeShutdownPrivilege` 用于 `InitiateSystemShutdownExW`/`AbortSystemShutdownW`（MS 文档明确本地关机/中止均需 `SE_SHUTDOWN_NAME`）。代码分别启用，无越权或漏权。
7. **`is_uefi()` 判定正确**：`GetFirmwareType` 返回 `FirmwareTypeUefi(2)` 才走 NVRAM（`src/diskinfo.rs:232-236`）；Legacy/CSM 下返回 BIOS(1) 或失败时安全地按 Legacy 处理（[GetFirmwareType](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwaretype)）。`SetFirmwareEnvironmentVariableEx` 在 Legacy 下本会 `ERROR_INVALID_FUNCTION`，代码不会走到该路径。

### 2.2 `EFI_LOAD_OPTION` 与设备路径

8. **`EFI_LOAD_OPTION` 布局正确**（`src/reboot.rs:83-92`）：`Attributes = 1 (LOAD_OPTION_ACTIVE)`、`FilePathListLength = device_path.len()`、`Description` 为 UTF-16LE 且以 `0x0000` 结尾、紧接 `FilePathList`，无 `OptionalData`。符合 UEFI 规范与 EDK2 `EfiBootManagerInitializeLoadOption` 的编码约定；Category 位为 0（`LOAD_OPTION_CATEGORY_BOOT`），会被启动管理器正常当作启动项。
9. **HD 节点 42 字节点布局正确**（`src/reboot.rs:50-71`）：`[04 01][2A 00]` 后依次为 `PartitionNumber(u32)`、`PartitionStart(u64)`、`PartitionSize(u64)`、`Signature(16)`、`PartitionFormat(u8)`、`SignatureType(u8)`，总长 42。逐字段对照 UEFI 2.10 §10.3.5.1（搜索摘录：“Partition Number | 4 | 4 | ... Valid partition numbers for a MBR partition are [1, 4]...”“Partition Start | 8 | 8 | Starting LBA...”“Partition Size ... in logical blocks”“Partition Signature ...SignatureType 0/1/2 ...”）与 EDK2 `HARDDRIVE_DEVICE_PATH` 定义一致。
10. **节点尾两字节取值与顺序无歧义**：代码先写 `PartitionFormat`（MBR=0x01 / GPT=0x02），再写 `SignatureType`（MBR 签名=0x01 / GUID=0x02），与 EDK2 `HARDDRIVE_DEVICE_PATH`（`MBRType` 后 `SignatureType`）一致；且每种格式下两字节取值相同（`01 01` 或 `02 02`），即使某实现对字段命名顺序理解不同也不会产生行为差异。单元测试 `mbr_signature_is_padded` 与 `device_path_layout` 已覆盖。
11. **MBR 签名编码正确**：`Signature::Mbr(s)` 写入 `s.to_le_bytes()` 到前 4 字节，其余 12 字节清零，`SignatureType=0x01`（`src/reboot.rs:58-65`、`302-310`）。这正是 UEFI 对 `SignatureType==1` 的要求（“MBR signature is stored in the first 4 bytes, the other 12 bytes are initialized with zeroes”，UEFI 2.10/2.11 §10.3.5.1 搜索摘录）。`layout.mbr_signature` 来自 `DRIVE_LAYOUT_INFORMATION_MBR.Signature`（IOCTL 偏移 8），即 MBR 扇区 440 处的 4 字节磁盘签名，两者字节序一致（LE→LE），没有多做一次字节交换。
12. **GPT 分区 GUID 编码正确**：`Signature::Gpt(g)` 把 `part.part_guid` 的 16 个**原始字节**直接写入节点，`SignatureType=0x02`（`src/reboot.rs:66-71`）。UEFI 规范要求把节点 `Signature` 与 GPT 分区项的 `UniquePartitionGuid` 字段比较（“the GUID in the hard drive media device path is compared with the UniquePartitionGuid field of the GUID Partition Entry”，UEFI 2.4A §3.1.2，经 [Red Hat Bugzilla #1189284](https://bugzilla.redhat.com/show_bug.cgi?id=1189284) comment 8 转录，2015-02-05）；Windows GUID 的内存二进制布局与 GPT 分区项字段布局相同（前 4/2/2 字节小端、后 8 字节原序），`PARTITION_INFORMATION_GPT.PartitionId` 返回的就是该原始 GUID，因此**不需要**按 `fmt_guid` 的文本形式做任何重排。若按文本 `EBD0A0A2-...` 逐字节写入反而会错；代码没有犯这个错。
13. **File Path / End 节点正确**（`src/reboot.rs:72-79`）：File Path 节点 length = `4 + 2*(路径字符数+1)`，内容为 UTF-16LE + NUL，路径使用 `\` 分隔；End 节点为 `[0x7F, 0xFF, 0x04, 0x00]`（Type 0x7F End of Hardware Device Path、SubType 0xFF End of Entire Device Path、Length 4），与 EDK2/efibootmgr 的整条设备路径结束节点一致。独立复算：`\EFI\BOOT\BOOTX64.EFI` 对应 File 节点 48 字节，整条设备路径 42+48+4=94 字节，`EFI_LOAD_OPTION`（描述 16 字符）134 字节（附录 A）。
14. **启动文件路径选择默认名**：使用 `\EFI\BOOT\BOOTX64.EFI`（以及 AA64/IA32）而非自定义路径，符合 UEFI 3.5.1.1 的 removable-media 默认文件名约定，也规避了部分“只认默认路径”的固件（OSDev 记录 MSI Z790 只引导 `/EFI/BOOT/BOOTx64.EFI` 并忽略/删除自定义路径条目；Dell Wyse 3040 同理，见 [Broken UEFI implementations](https://osdev.wiki/wiki/Broken_UEFI_implementations)，最后编辑 2025-10-20）。代码把路径节点写成大写（`\EFI\BOOT\BOOTX64.EFI`）；但 U 盘上的**实际文件大小写**取决于镜像（Windows 镜像常见小写 `bootx64.efi`），FAT 通常不区分大小写，已知有对大小写敏感的固件（§4 V-5）。

### 2.3 短格式设备路径语义与分区来源

15. **“短格式 HD + File”是规范要求的能力**：UEFI 2.4A §3.1.2（Red Hat BZ #1189284 转录）要求启动管理器支持“以 HD 媒体设备路径开头”的短格式路径：GPT 用分区 GUID 匹配 `UniquePartitionGuid`，MBR 用磁盘签名匹配 `UniqueMBRSignature`，签名匹配后再匹配分区号；EDK2 现行实现 `BmGetNextLoadOptionDevicePath` → `BmExpandPartitionDevicePath` → `BmMatchPartitionDevicePathNode` 正是如此（[EDK2 BmBoot.c](https://raw.githubusercontent.com/tianocore/edk2/master/MdeModulePkg/Library/UefiBootManagerLib/BmBoot.c)，访问 2026-12-15）。因此“不写完整硬件路径、只写 HD(签名/分区号)+File”在规范与主流参考实现上是成立的，不是不可移植的取巧。
16. **EDK2 实际匹配字段少于规范允许的集合**：`BmMatchPartitionDevicePathNode` 只比较 `PartitionNumber`、`MBRType`、`SignatureType`、`Signature`，不比较 `PartitionStart`/`PartitionSize`；这解释了为什么 README 的只读实测能通过，但也意味着**不能仅凭 EDK2 的行为推断所有固件都不检查 Start/Size**（部分实现会检查）。RBoot 的 Start/Size 取值经核对是正确的（见下条），因此两类固件都能满足。
17. **`PartitionStart`/`PartitionSize` 取值正确**（`src/reboot.rs:171-172, 184-186`）：`part.offset / sector_size`、`part.length / sector_size`，其中 `sector_size` 来自 `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` 的 `BytesPerSector`（`src/usb.rs:138-153`，结构偏移 20；`DISK_GEOMETRY_EX` 内嵌 `DISK_GEOMETRY`，[MS Learn DISK_GEOMETRY_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-disk_geometry_ex)）。`BytesPerSector` 是逻辑扇区大小（512e 盘为 512，4Kn 盘为 4096），与 UEFI `BlockIo` 的逻辑块大小及 GPT/MBR 的 LBA 单位一致；因此 `PartitionStart/Size` 是“逻辑块”单位，符合 UEFI“Starting LBA / size in logical blocks”的定义。4Kn 场景列入 §4 V-3。
18. **`diskinfo` 的 IOCTL 偏移全部正确**（`src/diskinfo.rs:123-187`）：`PartitionStyle`@0、`PartitionCount`@4、MBR `Signature`@8、GPT `DiskId`@8..24、`PartitionEntry`@48、每项 144 字节；GPT `PartitionType`@o+32..48、`PartitionId`@o+48..64；MBR `PartitionType`@o+32、`BootIndicator`@o+33。用 `windows-sys 0.61.2` 定义 + `ctypes` 独立复算得到完全相同的偏移（附录 B）。注意：Microsoft Learn 的 `PARTITION_INFORMATION_EX` 文档多出一个 `WORD PartitionOrdinal` 字段（位于 offset 4），但它落在 `PartitionStyle` 后的对齐 padding 中，不改变 `StartingOffset`(8)/`PartitionLength`(16)/`PartitionNumber`(24)/union(32) 的偏移，也不改变结构体 144 字节的大小；`windows-sys` 省略该字段不影响原始字节解析。**结论：不存在结构偏移 bug。**
19. **盘符→分区映射正确（正常单分区场景）**：`target_for_drive` 用 `letter_disks(letter)` 得物理盘号（`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`，`Number@0`、`Extents@8`、每项 24 字节：`DiskNumber@0/StartingOffset@8/ExtentLength@16`，`src/usb.rs:156-175`；[MS Learn VOLUME_DISK_EXTENTS](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-volume_disk_extents)），再以 `LetterIndex` 的 extents 起始偏移与 `PartitionEntry.StartingOffset` 精确匹配得到盘符（`src/diskinfo.rs:94-110, 179-183`），最后 `parts.find(letter)` 取分区号/偏移/长度。对于 RBoot 自己创建的“单 FAT32 分区 U 盘”和常见单分区安装盘，该链路正确。
20. **MBR 签名 / GPT GUID 来源是“实际写入后的分区表”**：`writer.rs` 写分区表后 `locked.refresh()` 调用 `IOCTL_DISK_UPDATE_PROPERTIES` 再释放（`src/disk.rs:336-339`、`src/writer.rs:214-216`），然后由系统重新挂载卷；`read_layout` 是在用户点击重启时（`do_reboot` → `target_for_drive`）重新读取的，晚于写入与挂载，能取到新签名/GUID。RBoot 生成的 MBR 签名（440..444）与 GPT 分区 GUID（分区项 16..32）都是随机字节（`src/disk.rs:37-56, 230, 276`），不会与系统盘/其它盘产生确定性冲突（4 字节碰撞概率可忽略）。
21. **系统盘身份复核正确执行**：`do_reboot` 在写 NVRAM 之前重新调用 `diskinfo::system_disk()`，比较物理盘号与 `disk_id`（`src/app/reinstall.rs:905-909`）；MBR 用磁盘签名、GPT 用磁盘 GUID（`src/diskinfo.rs:129-140`），与 `on_prepared` 记录的 `Ready.sys_no`/`sys_id` 比较。不一致则**不写 BootNext、不重启**，并进入 `Failed`。WinPE 守卫还会再次核对 Disk ID 与“非 USB”磁盘，形成第二道防线。基准不一致的极端窗口见 L-9。
22. **BootOrder 确实从未被改写**：全仓搜索只有 `reboot.rs` 访问 `BootNext`/`Boot####`；没有 `BootOrder` 读写。`cleanup_stale` 也只删 `BootNext` 与对应 `Boot####`。这与“一次性、不改默认顺序”的设计一致。
23. **一次性语义与消费行为（规范/EDK2 层面）正确**：UEFI 规范规定启动管理器在下一次启动优先尝试 `BootNext`，**在转移控制前删除 `BootNext`**，之后回到 `BootOrder`；EDK2 `BdsEntry.c` 在尝试 `BootNext` 前 `SetVariable(BootNext, 0, 0, NULL)`，若 `Boot####` 不存在/加载失败则继续 `BootOrder`（[EDK2 BdsEntry.c](https://raw.githubusercontent.com/tianocore/edk2/master/MdeModulePkg/Universal/BdsDxe/BdsEntry.c)，访问 2026-12-15；UEFI 2.7 §3.1.2 摘录与 2.11 HTML 同句）。GRUB 手册也概括为“boot that entry exactly once on the next boot, without altering BootOrder”（[GRUB bootnext](https://www.gnu.org/software/grub/manual/grub/html_node/bootnext.html)）。因此“`BootNext` + 不改 `BootOrder`”在规范上是正确的一次性方案；固件不遵守属于兼容性问题（M-3）。
24. **`Boot####` 命名与写入顺序正确**：`Boot{n:04X}`（`src/reboot.rs:146-148`）生成 `Boot0B07` 这类 4 位十六进制名；先写 `Boot####` 再写 `BootNext`（`src/reboot.rs:206-208`）——若中途崩溃，最多留下无人引用的孤儿 `Boot####`，不会出现 `BootNext` 指向不存在项（后者的唯一来源是读回失败回滚，见 L-1）。取消时先删 `BootNext` 再删 `Boot####`（`src/reboot.rs:249-250`），方向正确。
25. **写入失败时不重启**：`arm_next_boot` 任一步失败 → `do_reboot` 返回 `Err` → `Failed`，不会调用关机 API；`arm_next_boot` 成功但 `reboot_now` 失败 → `disarm(slot)` 后再返回失败（`src/app/reinstall.rs:910-922`）。主路径的“先武装、后关机”顺序与失败回滚方向正确。
26. **关机参数与原因字正确**（`src/reboot.rs:255-261`）：`InitiateSystemShutdownExW(NULL, msg, seconds, TRUE, TRUE, 0x80020004)` —— `lpMachineName=NULL` 表示本机；`bForceAppsClosed=TRUE`（UI 已明确提示未保存数据会丢失）；`bRebootAfterShutdown=TRUE`；`dwReason=0x80020004 = SHTDN_REASON_FLAG_PLANNED(0x80000000) | SHTDN_REASON_MAJOR_OPERATINGSYSTEM(0x00020000) | SHTDN_REASON_MINOR_RECONFIG(0x00000004)`，即“Operating System: Reconfiguration (Planned)”，且 PLAN 位避免被记为非计划关机（[System Shutdown Reason Codes](https://learn.microsoft.com/en-us/windows/win32/shutdown/system-shutdown-reason-codes)）。`AbortSystemShutdownW(NULL)`（`src/reboot.rs:263-267`）用于本机中止，需 `SeShutdownPrivilege`，与文档一致（[InitiateSystemShutdownExW](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw)、[AbortSystemShutdownW](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-abortsystemshutdownw)）。注意 MS 文档明确：`InitiateSystemShutdownEx` 返回非 0 只表示请求被接受，关机“可能很久以后发生，也可能根本不发生，且可被应用/服务/系统中止”——这正是 H-1 的规范依据。
27. **应用内取消路径安全**：`cancel_countdown` 先 `cancel_reboot()`，**无论中止是否成功都 `disarm(slot)`**（`src/app/reinstall.rs:932-945`）。若中止失败（已开始关机），删除 BootNext 会让随后发生的重启回到原系统而不是 U 盘，方向是安全的；若中止成功，则 BootNext/Boot#### 被清除。是现有设计中最好的路径。
28. **倒计时期间禁止关窗**：`try_close` 在 `busy()` 或 `Counting` 时拒绝关闭（`src/app.rs:285-297`），避免用户误关窗口后“关机照常发生但无法取消”；启动的 200 ms tick 持续刷新倒计时。该保护本身正确，但其与 H-1 的“外部中止”结合会产生窗口卡死（见 H-1）。
29. **守卫令牌与 NVRAM 撤销相互独立（理解正确但需要配合）**：`armed.flag` 由写应答文件时生成（`src/writer.rs:337-339`），守卫放行前改名为 `fired.flag`，改名失败即按不安全处理（`src/unattend.rs:733, 789-790`）；`cleanup_stale`/`disarm` 只操作 NVRAM。两者职责清晰；但取消时未联动（M-4）。
30. **`cleanup_stale` 的解析与所有权判定思路正确**：按 `EFI_LOAD_OPTION` 从偏移 6 解析 UTF-16LE 描述、遇到 NUL 停止（`src/reboot.rs:235-237`），只删除描述含 ASCII 子串 `"RBoot"` 的项（`238-240`）；不扫描/删除其它 Boot####，不触碰 BootOrder。RBoot 描述 `"RBoot 一键重装 (USB)"` 的 ASCII 前缀保证即使固件不支持中文显示/截断描述，`"RBoot"` 仍可匹配。独立复算确认解析结果正确（附录 A）。所有权判定偏宽松的问题见 L-10。
31. **Secure Boot 无代码层冲突**：`SetFirmwareEnvironmentVariableExW` 对 `Boot####`/`BootNext` 的写入不需要 Secure Boot 关闭；Secure Boot 只校验被加载的 PE 镜像签名。U 盘上的 `bootx64.efi` 来自 Windows 安装镜像（微软签名），RBoot 不修改它；因此“开启 Secure Boot 也能自动引导”在代码设计上成立。是否被目标固件的 DB/DBX 接受取决于镜像与固件证书（§4 V-6）。关闭 Secure Boot 也不是本流程的必要条件（unattend 的 `BypassSecureBootCheck` 只绕过 Windows 11 安装检查，不改变固件策略）。
32. **Legacy BIOS 分支不写 NVRAM**：`arm_next_boot` 首行检查 `is_uefi()`（`src/reboot.rs:194-196`），`do_reboot` 仅在 UEFI 下调用 `target_for_drive`/`arm_next_boot`（`src/app/reinstall.rs:910-915`），`cleanup_stale` 也先检查 `is_uefi()`（`src/reboot.rs:226`）。Legacy 下仅走 `reboot_now` 倒计时，行为是安全的（文案问题见 L-5）。
33. **已有单元测试覆盖了编码关键点**：`device_path_layout`（HD 42、File 长度、End 节点、总长）、`mbr_signature_is_padded`（前 4 字节 LE + 12 零 + `01 01`）、`load_option_header`（Attributes=1、FilePathListLength、描述长度）、`live_readonly`（只读读取 BootCurrent/BootNext/Boot0B07、用真实 U 盘计算目标）都在 `src/reboot.rs:269-335`。其中 `live_readonly` 是 `#[ignore]`，需要管理员+真实 U 盘，且不写 NVRAM。

---

## 3. 问题清单

> 说明：每条给出级别、置信度、代码位置（`file:line`）、问题、影响、证据 URL、修复建议。置信度指“该问题在代码/规范层面成立”的把握；固件行为的不确定性另见 §4。

### H-1 外部中止/倒计时到期未重启后，`BootNext` 仍指向重装 U 盘；随后普通重启会误入重装（可能清盘）

- **级别**：**High**（影响为全盘清空；若只看影响可视为 Critical；触发需“外部中止 + 未重新打开 RBoot 即重启”）
- **置信度**：高（代码路径与文档均明确；触发依赖外部中止或按指南使用 `shutdown /a`）
- **代码位置**：`src/app/reinstall.rs:655-667`（Counting 分支）、`src/app/reinstall.rs:932-945`（仅按钮可触发 disarm）、`src/app.rs:284-297`（Counting 时禁止关窗）、`src/app.rs:299-333`（tick 无到期处理）、`src/main.rs:35-42`（仅启动时清理）、`src/reboot.rs:222-244`（cleanup_stale 的设计前提）、`docs/REINSTALL_GUIDE.md:45`（文档推荐 `shutdown /a`）
- **问题**：
  1. 计时到期的处理缺失：`RebootPhase::Counting { ends, .. }` 只用于显示，`on_tick()` 在 `ends` 过后不做任何状态迁移或校验（`app.rs:330-332`）；`render_ready_bar` 的 `left = ends.saturating_duration_since(now).as_secs() + 1` 在到期后恒为 `1`，界面永久显示“将在 1 秒后重启”，同时 `try_close` 因仍处于 `Counting` 而拒绝关闭窗口。
  2. 无“关机被中止”检测：`AbortSystemShutdownW` 只在本应用按钮里调用；如果用户用 `shutdown /a`、或其它管理员工具/服务/系统自身取消了关机，RBoot 不会撤销 `BootNext`/`Boot####`，也不会更新 UI。MS 文档明确：`InitiateSystemShutdownEx` 返回成功不代表关机一定发生，“Even if the timeout value is zero, the shutdown can still be aborted by applications, services, or even the system”[E1]。
  3. 恢复依赖“下次启动 RBoot”：`cleanup_stale()` 只在进程启动时运行（`main.rs:35-42`），且只在 `BootNext` 仍指向描述含 `RBoot` 的 `Boot####` 时才会删除（`reboot.rs:229-243`）。`reboot.rs:222-224` 的注释与 `REINSTALL_GUIDE.md:45` 都明确把 `shutdown /a` 的清理寄希望于“下次启动 RBoot”。
- **影响**：
  - 用户按指南用 `shutdown /a` 取消后，若在重新打开 RBoot 之前重启/关机再开机（这是完全自然的行为），固件会消费 `BootNext` 并引导重装 U 盘；U 盘上的 `armed.flag` 仍在（取消只清 NVRAM，见 M-4），守卫会核对通过并在 10 秒提示后**清空记录的目标系统盘**（`unattend.rs:733-790`）。
  - 即使没有 `shutdown /a`，任何外部中止或“该关机最终未发生”的情况都让 BootNext 长期处于“已武装”状态，直到用户再次启动 RBoot；期间任何普通重启都可能误入重装。
  - 用户可能因“窗口卡在 1 秒且关不掉”而用任务管理器结束 RBoot，然后再重启——恰好避开唯一会清理的状态，触发上述误引导。
- **证据**：
  - [E1] [InitiateSystemShutdownExW（MS Learn）](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw)：非零返回值不代表关机一定发生；可被应用/服务/系统中止；对话框提示期间可由 `AbortSystemShutdown` 中止。
  - [E2] [AbortSystemShutdownW（MS Learn）](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-abortsystemshutdownw)：仅能停止已发起且在超时窗口内的关机。
  - [E3] UEFI 规范：启动管理器在下次启动优先尝试 `BootNext` 并在转移控制前删除它，之后回到 `BootOrder`（[UEFI 2.7 §3.1.2 摘录](https://uefi.org/sites/default/files/resources/UEFI%20Spec%202_7_B.pdf)、[UEFI 2.11 03_Boot_Manager](https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html)）；`BootNext` 会一直保留到被固件消费。
  - [E4] 项目文档：[docs/REINSTALL_GUIDE.md:45](https://github.com/Wd0g/RBoot/blob/main/docs/REINSTALL_GUIDE.md) 把 `shutdown /a` 列为取消方法，并称“下次启动 RBoot 会自动清理遗留的一次性启动项”；[README.md:27](https://github.com/Wd0g/RBoot/blob/main/README.md) 称“倒计时内可取消（AbortSystemShutdownW 并撤销 BootNext）”。
  - [E5] 守卫令牌逻辑：`src/unattend.rs:709-714, 733, 789-790`（`armed.flag` 不因 NVRAM 清除而消失；放行时改成 `fired.flag`）。
  - [E6] 同类项目把“BootNext 残留/误引导”视为需要显式状态机的风险：[tilo USB-free install design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)（2026-09-22）使用事务记录、`arm`/`remove` 动作，并只在明确失败/取消后由用户选择重试或移除。
- **修复建议**：
  1. **倒计时到期自检**：在 `ends + 宽限` 后若进程仍在运行，立即调用 `disarm(slot)` 并读回确认，把 UI 切到“关机已被取消/未发生，一次性启动项已撤销”的状态；不要让它永远停在“1 秒”。至少保证“到期仍未关机 ⇒ 撤销 BootNext”。
  2. **不能只靠到期自检**（用户可能在到期前就重启）：增加**关机提交令牌**——RBoot 在真正收到系统关机通知（如处理 `WM_QUERYENDSESSION`/`WM_ENDSESSION`，或由一个短生命周期助手/服务在关机流程中写入）时，才在 U 盘写入/删除一个“commit”哨兵；WinPE 守卫要求 `armed.flag` **与 commit 哨兵同时存在**才允许清盘。这样 `shutdown /a`、外部中止、提前重启都不会清盘（守卫安全停止），无需与操作系统“关机被取消”通知赛跑（Windows 没有该通知）。
  3. 在实现提交令牌前：**修改 `docs/REINSTALL_GUIDE.md:45`**，不要把 `shutdown /a` 描述成安全取消；若保留，必须写明“在重新打开 RBoot 并确认清理完成之前，不要重启/关机再开机”，并在应用内对“正在倒计时”状态做更醒目的警示。
  4. 增加**单实例保护**（见 L-8）与“倒计时活动锁”，避免第二实例/其他流程干扰；可选：在倒计时期间每 200 ms 读取 BootNext 是否仍等于我们的 slot，若被外部清除则立刻退出 Counting 并提示（能覆盖部分外部改动，但不能替代令牌）。
  5. 在 UI 上区分“关机已发起/已取消/已提交”，并保留“取消重启”按钮；外部中止后允许用户直接重试（重新武装前读回确认旧 slot 已清理）。
  6. 端到端测试：在 VM/真机中验证“`shutdown /a` 取消 → 不打开 RBoot → 直接重启”不会清盘（提交令牌生效）。

### M-1 已有 NTFS（或无 `EFI\BOOT`）启动盘会被当作“可自动引导”目标，自动引导失败并留下启动项

- **级别**：**Medium**
- **置信度**：高（代码路径与 UI 文案矛盾明确）；对“固件无法读 NTFS”这一具体行为为中高（绝大多数 UEFI 固件无 NTFS 驱动，RBoot 自己的注释与检测也以此为前提）
- **代码位置**：`src/app/reinstall.rs:38-48`（`Ready` 无 `uefi_boot` 字段）、`src/app/reinstall.rs:551-554`（已有盘面板按 `uefi_boot` 警告）、`src/app/reinstall.rs:655-717`（Ready 栏只按 `is_uefi()` 显示“全自动”）、`src/writer.rs:529-532`（`uefi_boot` 要求 FAT + 有 EFI 文件）、`src/writer.rs:566-571`（注入时只检查文件存在，不检查 FAT）、`src/reboot.rs:162-190`（`target_for_drive` 只检查文件存在）
- **问题**：
  - `probe_existing_usb` 正确地把“非 FAT 卷”判为 `uefi_boot=false`（并注释“UEFI 固件只能读 FAT 分区：NTFS 启动盘…\EFI\BOOT 固件读不到，不能作为一次性启动目标”，`writer.rs:529-532`），已有盘面板会提示“没有 UEFI 启动文件：无法自动设置一次性启动项，重启时需手动选择 U 盘”（`reinstall.rs:551-554`）。
  - 但 `on_prepared` 不保存 `uefi_boot`；Ready 栏只按 `diskinfo::is_uefi()` 判断，仍然显示“点击后设置一次性 UEFI 启动项并倒计时重启”，主按钮仍写“立即重启并全自动重装”（`reinstall.rs:655-717`）。
  - `inject_run` 在注入时只检查 `root\efi\boot` 下是否存在 boot*.efi（`writer.rs:566-571`），**不检查文件系统**；对于 NTFS 数据分区，如果镜像的 `efi\boot\bootx64.efi` 被一并复制到 NTFS 分区（典型如 diskpart 建 NTFS 安装盘；Rufus UEFI:NTFS 的数据分区是否包含该文件以实际布局为准，见 V-11），则连这条警告都不会触发。
  - `target_for_drive` 同样只看 `F:\EFI\BOOT\bootx64.efi` 是否存在（`reboot.rs:177-182`），不检查 FAT、不检查 `bus==USB`、不检查架构，于是会为 NTFS 分区构造 HD 节点并写入 `BootNext`。固件按短格式路径找到该 NTFS 分区后，多数固件没有 NTFS 文件系统驱动，无法加载 `\EFI\BOOT\BOOTX64.EFI`。
- **影响**：
  - 用户被 UI 承诺“全自动重装”，实际重启后仍进入原系统（固件引导 BootNext 项失败后回落到 BootOrder），重装没有发生；`BootNext` 被消费、`Boot0B07` 残留；U 盘仍处于 armed 状态；用户需按指南手动从 U 盘启动（`REINSTALL_GUIDE.md:40`）。功能失败而非直接数据损坏，但 UX 与文档承诺不符，并产生遗留项。
  - 在少数带 NTFS DXE 驱动的固件上，反而可能加载 NTFS 上的 `bootx64.efi`，使 `boot.wim`/autounattend 的“同卷”假设不成立（Windows Setup 通常期望 boot 文件与 sources 在可被固件访问的卷上），行为不确定。
- **证据**：[writer.rs 注释与 `uefi_boot` 判定](https://github.com/Wd0g/RBoot/blob/main/src/writer.rs)、`probe_existing_usb`/`inject_inner`/`target_for_drive` 代码；UEFI 3.5.1.1 要求可引导文件位于支持 `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` 的设备（UEFI 2.10 PDF）；OSDev 记录固件通常只支持 FAT/ESP 引导（[Broken UEFI implementations](https://osdev.wiki/wiki/Broken_UEFI_implementations)）。
- **修复建议**：
  1. `Ready` 增加 `uefi_boot`（或 `boot_ready`）与 `boot_file` 字段，由 `inject_run`/`writer::run` 回传；Ready 栏在 `!boot_ready` 时明确显示“该 U 盘无法被固件自动引导（非 FAT 或无本机架构启动文件），需手动选 U 盘”，并禁用“全自动”按钮或改为“重启电脑（手动选 U 盘）”。
  2. `target_for_drive` 增加 `volume_fs` 以 `FAT` 开头校验；不满足则返回明确错误（并建议手动启动），不要写 `BootNext`；同时校验 `disk.bus == USB`（或允许的 VHD 调试路径）与启动文件。
  3. 统一 `inject_run` 的警告条件与 `probe_existing_usb` 的 `uefi_boot` 判定（同一函数）。
  4. 可选增强：对“FAT 小分区 + NTFS 数据分区”的 U 盘，识别同盘上的 FAT 分区并指向其 `\EFI\BOOT\BOOTX64.EFI`（仅当其能加载同卷 `sources\boot.wim`，否则仍走手动）；对 UEFI:NTFS 这类依赖 shim 的布局不做半吊子支持。

### M-2 重启前只复核系统盘，不复核 U 盘身份；按当前盘符重新解析目标，可能指向错误分区

- **级别**：**Medium**
- **置信度**：高（代码层面确定；触发需要盘符变化/换盘）
- **代码位置**：`src/app/reinstall.rs:38-48`（`Ready` 仅存 `drive`/`usb_name`）、`src/app/reinstall.rs:252-267`（`on_prepared`）、`src/app/reinstall.rs:902-915`（`do_reboot` 只复核系统盘）、`src/reboot.rs:162-190`（`target_for_drive` 按盘符重解析）、`src/reboot.rs:183-189`（文件存在性检查）
- **问题**：
  - `Ready` 记录的是制作完成时的盘符字符串（`drive`），重启时 `target_for_drive(&r.drive)` 重新做 `letter_disks → enumerate_all → read_layout → parts.find(letter)`；**没有**把当前解析出的磁盘/分区与制作时的 U 盘（磁盘号、序列号、容量、型号、总线、分区 GUID/起始 LBA）做比较。`usb_name` 只用于显示，未参与校验。
  - `target_for_drive` 不要求 `disk.bus == 7 (USB)`；若原 U 盘被拔掉、其盘符被另一块盘（另一块可引导 U 盘，或带 `\EFI\BOOT\bootx64.efi` 的固定盘）占用，代码会“成功”解析到那块盘并写入启动项。若盘符被释放且未复用，则 `letter_disks` 为空 → 安全失败。
  - 系统盘复核（`reinstall.rs:905-909`）只覆盖 `sys_no`/`sys_id`，不覆盖 U 盘；`Ready` 也未保存 U 盘的分区 GUID/LBA（这些值只在点击重启时现场读取）。
  - 同类风险还存在于 `target_for_drive` 对“已有盘多分区/ESP 与数据分区分离”的处理：它只在 `sources\boot.wim` 所在卷查找 `EFI\BOOT`，若 EFI 文件在同盘另一个 FAT 分区（独立 ESP），会失败并提示“找不到…”（安全但不完整）。
- **影响**：
  - 若用户在制作完成后拔插过 U 盘（盘符可能从 F: 变为 G:，或另一设备先占用 F:），点击“重启并重装”可能：安全失败（找不到盘符/文件，不写 NVRAM、不重启），或把 `Boot####`/`BootNext` 指向**另一块可引导设备**。后者会让电脑从非预期设备启动：可能是另一张 Windows 安装盘（引导到 Setup 而不会自动清盘）、也可能是其它启动介质；重装不会按预期发生，并留下指向该设备的 Boot0B07。
  - 若系统盘复核通过但 U 盘已被换成另一块带 `autounattend.xml` 的盘，实际行为取决于那块盘上的应答文件与守卫令牌，存在与用户预期不符的未知行为。
- **证据**：代码路径见上；UEFI 短格式路径的匹配实体是“分区 GUID/签名 + 分区号”（[UEFI 2.4A §3.1.2，Red Hat BZ #1189284 转录](https://bugzilla.redhat.com/show_bug.cgi?id=1189284)；[EDK2 BmBoot.c](https://raw.githubusercontent.com/tianocore/edk2/master/MdeModulePkg/Library/UefiBootManagerLib/BmBoot.c)）；本项目在写盘阶段对 U 盘有严格身份校验（`usb::verify_target` / `verify_disk`，`src/usb.rs:407-455`），但重启接管阶段没有对等的 U 盘复核。
- **修复建议**：
  1. 制作完成时把 U 盘身份写入 `Ready`：`disk_number`、`serial`、`vendor/product`、`size`、`bus`，以及选定分区的 `part_guid`/`mbr_signature`/`start_lba`/`size_lba`/`fs`。
  2. `do_reboot` 在 `arm_next_boot` 之前用与写盘相同的身份校验（型号/序列号/容量/总线 + 分区 GUID/LBA）比对当前解析结果；不一致立即失败并提示“U 盘已更换或盘符变化，请重新写入/重新选择”。
  3. `target_for_drive` 改为接收期望身份（或在 `Ready` 中）并做 `bus` 白名单；只在 `drive` 仍对应原分区时继续。
  4. 处理“EFI 文件在独立 ESP、数据在同盘其它分区”的布局：要么在 `target_for_drive` 中定位同盘 ESP 并确认其 `bootx64.efi` 可用，要么在 UI 明确不支持；无论哪种都应先校验，不要等到 `do_reboot` 才报“找不到 U 盘”。

### M-3 固件可能不采用、不持久或延迟应用 `BootNext`；RBoot 无检测/回退，读回校验不等于生效

- **级别**：**Medium**（自动重装失败；数据不会被自动清空，但会产生遗留项与困惑；指南已把“手动选 U 盘”列为兜底）
- **置信度**：中高（多个独立实机报告 + 规范允许的固件差异；具体机型分布无法估算）
- **代码位置**：`src/reboot.rs:192-220`（arm + 读回）、`src/app/reinstall.rs:655-717`（UI 承诺）、`src/app/reinstall.rs:902-930`（无重试检测）、`docs/REINSTALL_GUIDE.md:40`（仅文档兜底）
- **问题**：
  - `arm_next_boot` 的读回只验证“`BootNext` 变量内容等于 slot”，无法证明固件在下次启动会采用它；`SetFirmwareEnvironmentVariableExW` 返回成功也不代表写入在冷重启后仍存在。
  - 存在多类已知固件行为：
    - **HP Envy x360（Insyde F.14）**：固件忽略 `BootNext`，回落到 `BootOrder` 第一项；且 `BootOrder` 含幽灵项（2001/2002/2004，没有对应 Boot####），`efibootmgr` 都会拒绝该 BootOrder[F1]。
    - **Lenovo ThinkPad X1 Carbon 5th**：需要走 EFI reboot 才会尊重 `BootNext`；普通重启只用 `BootOrder`[F2]。
    - **ASUS（社区报告）**：若 `BootOrder` 中存在不存在的 Boot####，`BootNext` 会被忽略[F3]。
    - **MSI GE62（AMI）**：efibootmgr 写入的变量不跨重启持久[F4]；**Acer** 多机型忽略新 EFI 启动项[F4]；更老的 Lenovo M92p 甚至只允许特定描述标签[F4]（历史极端案例）。
  - RBoot 只写 `BootNext`、不动 `BootOrder`，在上述固件上必然失败（回到原系统）；应用在重启前没有任何提示，重启后 RBoot 也不在运行，无法告知用户“是固件忽略了 BootNext”。指南第 40 行给出“手动选 U 盘”的兜底，但 Ready 栏与最终确认框仍以“全自动”表述。
  - 指南把 `shutdown /a` 的清理依赖“下次启动 RBoot”（H-1）；如果固件忽略 BootNext 且不删除它，重启后 BootNext 仍可能指向 Boot0B07；用户随后手动从 U 盘启动并完成重装，之后若新系统/固件再次尝试该 BootNext，可能落到守卫的“已使用”停止分支（`unattend.rs:794, 801-807`：提示后 60 秒关机）。
- **影响**：重装不自动发生；用户误以为工具失效或“重启后仍进原系统”；需要按键手动选择 U 盘；`Boot0B07` 残留；若固件把新 Boot#### 自动加入 BootOrder（部分固件可能），则可能出现后续带 U 盘启动时落到“已使用”安全停止甚至需要拔 U 盘才能启动 Windows。
- **证据**：
  - [F1] [omarchy issue #21794：HP Envy x360（Insyde F.14）忽略 BootNext、幽灵 BootOrder 项](https://github.com/omacom/omarchy/issues/21794)（2026-12-05，访问 2026-12-15）。
  - [F2] [LKML：[PATCH] x86/reboot: use EFI reboot on ThinkPad X1 Carbon 5th](https://lkml.iu.edu/hypermail/linux/kernel/2605.1/03118.html)（2026-05-10）：“This laptop needs EFI reboot to respect BootNext variable, otherwise it uses just BootOrder on reboot.”
  - [F3] [CachyOS 论坛帖](https://discuss.cachyos.org/t/cachyos-eac-setup-unclear-wording/39658/11)（2026-12-01）：“ASUS motherboards seem to have a known issue, where if BootOrder entry doesnt exist the NextBoot variable is ignored.”
  - [F4] [OSDev：Broken UEFI implementations](https://osdev.wiki/wiki/Broken_UEFI_implementations)（最后编辑 2025-10-20）：Acer 忽略新条目；MSI GE62 AMI 变量不持久；MSI Z790 只引导默认路径并忽略/删除自定义路径；Lenovo M92p 标签限制。
  - [F5] 规范/实现允许该差异：UEFI 规范要求 BootNext 只生效一次并回到 BootOrder，但未规定所有固件实现细节；EDK2 只是参考实现；GRUB 手册也提醒 BootNext 指向不存在项会“silently do nothing”（[GRUB bootnext](https://www.gnu.org/software/grub/manual/grub/html_node/bootnext.html)）[E3]。
  - [F6] 社区报告：HP 机型在 Secure Boot/BIOS Lock 下可能限制对 EFI 全局变量的访问，`GetFirmwareEnvironmentVariableW` 可能表现为 `ERROR_ENVVAR_NOT_FOUND`（[火山引擎：GetFirmwareEnvironmentVariableW 获取 BootOrder 失败原因排查](https://www.volcengine.com/article/2525050)，2026-08-17；非官方来源，仅作验证线索）。
- **修复建议**：
  1. **在 UI 与最终确认框中如实提示**：自动引导依赖固件采用 `BootNext`，部分主板会忽略；若重启后进入原系统，请按 F12/F9/F8/Esc 手动选 U 盘。把指南第 40 行的兜底提前到确认阶段。
  2. 读 `BootOrder` 并检测“引用的 Boot#### 不存在”的幽灵项；存在时提示“固件可能忽略 BootNext”，给出使用启动菜单的建议，不要静默假设成功。
  3. 长期方案：结合 H-1 的“提交令牌”，在固件不支持 BootNext 时可选地临时把本项置于 `BootOrder` 首位（并在 U 盘/新系统中恢复原 BootOrder）；这需要先解决“取消/误清盘”问题，不建议在无令牌前实施。
  4. 在 `cleanup_stale` 中处理“BootNext 指向不存在项”的悬空情况（见 L-1/L-4），并考虑清理 RBoot 自己的残留 Boot####。
  5. 增加“重启后自检”能力：新系统首次登录/Setup 阶段可读取 NVRAM 是否仍有 RBoot 条目并清理；但这属于新系统侧，需与 unattend/guard 协作。
  6. 实机验证矩阵至少覆盖：Insyde（HP）、AMI（MSI/ASUS）、Lenovo、Acer/Dell 各一台；记录 BootNext 是否被采用/删除。

### M-4 取消/清理只清 NVRAM，不撤销 U 盘的 `armed.flag`；取消后手动启动该 U 盘仍会清盘

- **级别**：**Medium**
- **置信度**：高（代码与守卫逻辑明确）
- **代码位置**：`src/writer.rs:337-339`（写应答文件即生成 `armed.flag`）、`src/reboot.rs:247-252`（`disarm` 只删 BootNext/Boot####）、`src/app/reinstall.rs:932-945`（取消只调 `cancel_reboot`+`disarm`）、`src/unattend.rs:709-714, 733, 789-790`（守卫只认 `armed.flag`）
- **问题**：
  - U 盘的“上膛”发生在**制作/写入应答文件**时（`writer.rs:337-339`，且会删除旧 `fired.flag` 再写 `armed.flag`），不是用户点击“立即重启并全自动重装”时。因此只要 U 盘制作完成，它就已经处于可清盘状态。
  - `disarm()`/`cleanup_stale()` 只操作 NVRAM；`cancel_countdown()` 不触碰 U 盘上的 `armed.flag`。`Ready` 中保存了盘符，具备删除该文件的条件，但没有做。
  - 守卫只要求 `armed.flag` 存在（以及固件模式、Disk ID、非 USB）；它不知道 NVRAM 中的 BootNext 是否已被取消。因此在“取消 → 之后某次手动/误选从该 U 盘启动”时，守卫会照常通过并清空目标盘（有 10 秒可见倒计时，长按电源键可中止）。
  - 用户没有“撤销 U 盘令牌”的 UI：重新“写入应答文件”会再次写 `armed.flag`（重新上膛），删除文件只能手动操作；指南也未提取消后 U 盘仍 armed。
- **影响**：取消操作并不能完全撤销“清盘意图”；U 盘在目标机器上仍是一枚“已上膛”的重装盘。若用户取消后把 U 盘插回或在启动菜单里选了它（尤其引导顺序中 USB 优先的机器），可能在没有 RBoot 再次确认的情况下清空系统盘。属于安全边界问题；10 秒守卫倒计时是现有唯一缓解。
- **证据**：代码见上；守卫令牌设计（`unattend.rs:699-714`）；指南第 20、34、45 行（取消/同一 U 盘再次重装需重新写入）；`REINSTALL_GUIDE.md:29` 将 `armed.flag` 描述为“防止同一块 U 盘被反复引导、反复清盘”，但没有覆盖“取消后再引导”。
- **修复建议**：
  1. 取消（`cancel_countdown` 成功或失败后）与取消外部中止后的清理流程，**同时撤销 U 盘令牌**（删除/改名 `armed.flag`），并把 `Ready` 清空或标记“需重新写入”；这样“重试”会自然走重新写入+重新上膛，语义一致。注意：`disarm` 的 U 盘令牌删除失败也要提示（与 M-6 一致）。
  2. 若保留“取消后可直接重试而无需重写 U 盘”，则必须引入 H-1 的提交令牌机制：守卫要求 `armed.flag` + 本次关机提交标记；取消后无提交标记，手动引导会被安全停止。
  3. 文档补充：“取消重启后，该 U 盘仍处于已上膛状态；在重新写入/在 RBoot 中取消之前，请勿从它启动。”并给出手动撤销方法（删除 `rboot\armed.flag`）。
  4. 建议 `cleanup_stale` 能定位并删除/改名对应 U 盘的 `armed.flag`（需要记录盘符/卷 GUID；盘符可能变化，可用卷序列号/卷 GUID 作为线索，失败时至少记录日志并提示）。

### M-5 ARM64 主机上 `GetNativeSystemInfo` 返回模拟架构，启动文件/目标架构判定错误

- **级别**：**Medium**
- **置信度**：高（MS 文档明确 + Release 仅 x64）；实际 ARM64 用户占比与影响面中等
- **代码位置**：`src/reboot.rs:150-159`（`native_boot_file`）、`src/diskinfo.rs:295-305`（`native_arch`）、`src/writer.rs:286-299`（`prepare_unattend` 的架构校验）、`src/reboot.rs:178-182`（回退列表）、`.github/workflows/release.yml`（仅构建 x64）
- **问题**：
  - 发布版只构建 x64（`release.yml` 的 job 名 “Build & publish (Windows x64)”，无 ARM64 目标）；在 Windows 11 ARM64 上运行的是 x64 模拟进程。Microsoft 文档明确：**“For compatibility reasons, the API GetNativeSystemInfo also returns emulated processor details when run from an app under emulation.”**[A1]（`GetNativeSystemInfo` 文档也说明在非 Intel64/x64 处理器上会按模拟能力返回相应信息[A2]）。
  - 因此 `GetNativeSystemInfo().wProcessorArchitecture` 在 ARM64 主机上返回 AMD64(9)（或 x86），而不是 ARM64(12)。`native_boot_file()` 返回 `bootx64.efi`，`native_arch()` 返回 `Arch::X64`。
  - 对 ARM64 Windows 镜像（只有 `\EFI\BOOT\BOOTAA64.EFI`）：`prepare_unattend` 算出 `cfg.arch=Arm64`，与本机 `X64` 比较 → 报“镜像架构（arm64）与本机处理器架构（amd64）不一致，无法一键重装”，直接拒绝；ARM64 机器无法使用一键重装（与 REQUIREMENTS“兼顾 ARM64 镜像识别”不符）。
  - 对 x64 镜像：`cfg.arch=X64` 与模拟的 `host=X64` 相等 → 通过；会制作 GPT/FAT32 的 x64 安装盘，`target_for_drive` 找到 `bootx64.efi` 并写入 `BootNext`；但 ARM64 固件无法加载 x64 的 `bootx64.efi`（Windows 11 ARM 不支持引导 x64 内核），自动引导失败（回退 BootOrder）；还会留下 BootNext/Boot####。
  - 即使绕过 `prepare_unattend`，`native_boot_file()` 在 ARM64 主机上也会把 x64 的 `bootx64.efi` 排在 `bootaa64.efi` 之前；若 U 盘同时含两种文件，会选错架构。
- **影响**：ARM64 机器上一键重装不可用（ARM64 镜像被误拒；x64 镜像被误放行但无法引导）；错误引导项被写入 NVRAM；无数据损坏，但功能失效并产生遗留项。属于“启动文件名按架构选择/跨域架构校验”的确认问题。
- **证据**：
  - [A1] [How emulation works on Arm（MS Learn，更新 2025-11-07）](https://learn.microsoft.com/en-us/windows/arm/apps-on-arm-x86-emulation)：“For compatibility reasons, the API GetNativeSystemInfo also returns emulated processor details when run from an app under emulation.”；建议用 `IsWow64Process2`（`pNativeMachine`）或 `GetMachineTypeAttributes`。
  - [A2] [GetNativeSystemInfo（MS Learn，更新 2024-02-22）](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo)。
  - [A3] [IsWow64Process2（MS Learn，更新 2026-01-15）](https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2)：可返回 `pNativeMachine`（宿主原生架构）。
  - [A4] [REQUIREMENTS.md:9](https://github.com/Wd0g/RBoot/blob/main/docs/REQUIREMENTS.md) 写“x64 为主，兼顾 ARM64 镜像识别”；`.github/workflows/release.yml` 仅 x64。
- **修复建议**：
  1. 用 `IsWow64Process2(GetCurrentProcess(), &processMachine, &nativeMachine)` 的 `nativeMachine`（或 `GetMachineTypeAttributes`）来判定**固件/宿主原生架构**，而不是 `GetNativeSystemInfo`；`native_boot_file()` 与 `native_arch()` 共用该函数。
  2. `prepare_unattend` 的宿主架构校验也应使用固件原生架构；若无法在 ARM64 上用 x64 模拟版正确支持，至少给出明确错误“请使用 ARM64 版 RBoot”而不是“镜像与本机架构不一致”。
  3. 发布 ARM64 原生构建（gpui/windows-sys 需验证），或在 README/UI 中明确“ARM64 主机暂不支持一键重装”。
  4. 启动文件选择不再“按宿主机架构猜”，优先以镜像 `efi\boot` 中的文件 + 固件架构共同决定；见 L-7。

### M-6 `disarm` / `cleanup_stale` 忽略删除失败、不读回确认，却对用户/日志宣称已取消/已清除

- **级别**：**Medium**（后果严重：取消后仍可能误入重装；但触发条件是删除失败，概率低）
- **置信度**：中（机制确定；触发概率低）
- **代码位置**：`src/reboot.rs:241-243`（cleanup 删除失败被忽略，仍返回 `Some("已清除…")`）、`src/reboot.rs:247-252`（`disarm` 返回 `()`，失败静默）、`src/app/reinstall.rs:932-945`（`disarm` 后直接切 `Idle`，不校验）、`src/main.rs:35-42`（仅写日志）
- **问题**：
  - `disarm` 先 `enable_privilege`，失败则直接返回（不删任何东西）；即使启用成功，两次 `set_efi_var` 的结果都被 `let _ =` 丢弃，没有任何读回确认（`BootNext` 是否真的消失）。函数无返回值，UI 无法知道失败。
  - `cancel_countdown`：`cancel_reboot()` 成功后，`disarm` 失败也会进入 `Idle`；用户看到“取消重启”成功，但 `BootNext` 可能仍在，且 U 盘 `armed.flag` 也还在。
  - `cleanup_stale`：两次删除都 `let _ =`，随后无条件返回 `Some("已清除…")`；`main.rs` 把它写入日志，造成“已清理”的假象。若删除失败，`BootNext` 仍指向 RBoot 项，下次重启会进入重装；下次再启动 RBoot 还会重复尝试清理。
  - 与 H-1 的 `shutdown /a` 路径叠加时，`cleanup_stale` 是唯一的自动恢复手段；它的静默失败会让“恢复路径”失效。
- **影响**：`BootNext` 删除失败（固件变量锁、权限/策略变化、临时错误等）时，用户以为取消/清理完成，实际下次重启仍会进入 U 盘；若 U 盘仍 armed（M-4），可能清盘。日志误导也会妨碍排障。
- **证据**：代码；MS 文档要求 Set/Get 的返回值和 `GetLastError` 要检查（[SetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)、[GetFirmwareEnvironmentVariableW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariablew)）；同类实现要求 “Every write is read back and compared byte-for-byte”（[tilo design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)）。
- **修复建议**：
  1. `disarm(slot) -> Result<()>`：删除 `BootNext`/`Boot####` 后重新读取两者，确认 `BootNext` 不存在（或至少不等于 slot）、`Boot####` 不存在；失败重试一次并返回 `Err`。`cancel_countdown` 收到 `Err` 时保持/切换到 `Failed` 并向用户显示“无法撤销一次性启动项，请勿重启，先手动清理”等明确指引，不要静默 `Idle`。
  2. `cleanup_stale` 同样读回确认；删除失败返回 `Err`/`None` 并记录明确错误，不得返回“已清除”。失败时可写入日志并（如 UI 可用）提示用户。
  3. 对 `enable_privilege` 失败也返回具体原因；`disarm` 即使权限启用失败，也应尝试报告而不是静默。
  4. 可选：在 `cancel_countdown` 后无论成功失败都保留“再次清理”按钮；或在窗口关闭前再次尝试清理。

### L-1 预存 `BootNext` 被无条件覆盖且不保存/恢复；读回失败时删除 `Boot####` 却留下悬空 `BootNext`

- **级别**：Low（多系统用户可能遇到；读回失败触发概率低）
- **置信度**：高（代码确定）
- **代码位置**：`src/reboot.rs:198-219`（无保存旧值；`212-219` 回读失败只删 Boot####）；`cleanup_stale` 不处理悬空 BootNext（`229-244`）
- **问题**：
  - 写入前不读取/保存已有的 `BootNext`；若用户/其它工具已设置一次性启动（如 Linux `efibootmgr -n`、`bcdedit /set {fwbootmgr} bootsequence`、OEM 工具），RBoot 会直接覆盖；成功、取消、失败都不会恢复。`cleanup_stale` 也只认 RBoot 自己的项，不会恢复。
  - 回读校验失败时：若 `BootNext` 实际写入成功但读回不一致/失败，代码仅删除 `Boot####`（`216`），**没有删除或恢复 `BootNext`** → 留下悬空 `BootNext`（指向不存在的 Boot####）。此时 `cleanup_stale` 因 `get_efi_var(Boot####)` 失败而无法识别/清理；按 EDK2/GRUB 描述，固件会删除/忽略该 BootNext 并回退 BootOrder（自动重装失败），但某些固件可能报错/进入恢复/停住。若预存 BootNext 被覆盖，原一次性启动意图也丢失。
- **影响**：多系统/多工具场景下丢失用户原有的一次性启动设置；读回失败时留下悬空 BootNext（下次启动不按预期引导，且无法被现有清理逻辑发现）。不会直接清盘。
- **证据**：UEFI 规范与 EDK2 `BdsEntry.c` 显示 BootNext 会在尝试前被删除；GRUB 手册：`BootNext` 指向未定义项“would silently do nothing on the next boot”，因此 GRUB 拒绝设置（[GRUB bootnext](https://www.gnu.org/software/grub/manual/grub/html_node/bootnext.html)）；同类设计在武装前要求 `BootNext` 必须不存在或属于自己，否则拒绝（`boot-next-busy`）并保存/恢复原固件状态（[tilo design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)）。
- **修复建议**：
  1. 武装前读取现有 `BootNext`：若存在且不是我们自己的项，按产品策略**拒绝武装**（`boot-next-busy`，提示用户先处理）或保存旧值并在取消/失败时恢复。
  2. 读回失败时：同时删除 `BootNext`（仅当写前为空或确认已被我们覆盖）并读回确认；若写了旧值则恢复旧值。先读回 `Boot####`、再写 BootNext，可减少此类情况（见 L-6）。
  3. `cleanup_stale` 遇到 `BootNext` 指向不存在的 `Boot####` 且长度/值合法时，考虑删除该悬空 `BootNext`（记录日志），避免它长期残留。

### L-2 `get_efi_var` 固定 4096 字节缓冲、把任何读取错误当“变量不存在”；槽位扫描/清理可能误判

- **级别**：Low（需要读取失败或 Boot#### 超过 4096 字节）
- **置信度**：中（错误码/缓冲语义有社区证据；触发条件稀有）
- **代码位置**：`src/reboot.rs:133-144`（固定 4096；失败返回 `None`）、`src/reboot.rs:199-205`（用 `is_some()` 判占用）、`src/reboot.rs:229-236`（cleanup 读取失败即放弃）
- **问题**：
  - `get_efi_var` 用栈外固定 `vec![0u8; 4096]`，不处理“缓冲区不足”，也不区分 `ERROR_ENVVAR_NOT_FOUND(203)` 与其它错误（`ERROR_INSUFFICIENT_BUFFER(122)`、权限、固件错误等），全部返回 `None`。
  - `arm_next_boot` 的槽位扫描把 `None` 当作“空闲”：若某个 `Boot0B07..Boot0B47` 实际存在但读取失败（例如超大 Boot####、临时固件错误），代码会把它当空闲并**覆盖已有启动项**；若后续读取/写入也异常，可能损坏厂商启动项。
  - `cleanup_stale` 在读 `BootNext` 或 `Boot####` 失败时直接返回 `None`，跳过清理；若 `BootNext` 实际仍指向 RBoot 项而读取失败，遗留状态无人处理。
  - 证据：社区文章记录“缓冲区过小通常返回 `ERROR_INSUFFICIENT_BUFFER`，但部分场景下会表现为找不到变量（203）”（[火山引擎文章](https://www.volcengine.com/article/2525050)，2026-08-17；非官方，仅作线索）；`GetFirmwareEnvironmentVariableW` 文档只说明“失败返回 0，用 GetLastError 取错误”，未承诺固定缓冲行为（[MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariablew)）。
- **影响**：极少数情况下覆盖已有 Boot####（丢失厂商/其它系统启动项）；清理失败时遗留 BootNext；常规 Boot#### 约 100–300 字节，4096 对绝大多数情况足够，故定 Low。
- **修复建议**：
  1. 区分错误码：`None` 仅用于 `ERROR_ENVVAR_NOT_FOUND`；其它错误应向上返回 `Err`，槽位扫描遇错时**中止**而不是当作空闲。
  2. 支持增长缓冲：按 `ERROR_INSUFFICIENT_BUFFER` 扩大重试（例如 4K→64K），或先以较大缓冲（如 64 KiB）读取；必要时改用 `GetFirmwareEnvironmentVariableExW`/内核态等价接口并检查返回长度与 `GetLastError`。`Boot####` 通常很小，但不应把“未知错误”当作“不存在”。
  3. `cleanup_stale` 对读取错误返回带原因的结果并写日志；必要时（如 BootNext 存在但 Boot#### 读取失败）不要在未确认前删除 BootNext。

### L-3 `Boot####` 槽位只检查变量是否存在，不排除 `BootOrder` 已引用的编号；可能把“一次性项”变成持久项

- **级别**：Low（需要 `0x0B07–0x0B47` 范围内存在 BootOrder 幽灵项，或固件把新建 Boot#### 自动加入 BootOrder）
- **置信度**：中
- **代码位置**：`src/reboot.rs:30-31`（`FIRST_SLOT=0x0B07`）、`src/reboot.rs:198-205`（只查变量存在）；`src/reboot.rs:225-244`（cleanup 只删变量，不处理 BootOrder）
- **问题**：
  - 槽位选择只遍历 `Boot0B07..Boot0B47` 的变量是否存在；如果 `BootOrder` 中已经引用了其中某个编号但对应的 Boot#### 不存在（幽灵项，HP/Insyde 的 2001/2002/2004 是著名例子[F1]），RBoot 会选中该编号并创建 Boot####——于是这个“一次性”项立刻成为 BootOrder 的持久成员，而不是只通过 BootNext 生效。
  - 部分固件可能在创建 Boot#### 时自动把它加入 BootOrder；RBoot 不读/不比较 BootOrder，因此无法发现。成功重装后守卫已把 `armed.flag` 改名为 `fired.flag`；若该条目仍排在 BootOrder 中且 U 盘仍插着，后续启动会引导到该条目 → 守卫进入“已使用”安全停止 → 60 秒后关机（`unattend.rs:794, 805-807`），用户需要拔掉 U 盘/进固件改顺序才能正常启动。
  - `cleanup_stale` 删除 Boot#### 时不检查/不修复 BootOrder；若 BootOrder 引用了被删的 RBoot 编号，会留下幽灵项（按 HP/ASUS 报告，幽灵 BootOrder 还可能影响 BootNext 处理）。
- **影响**：低概率但后果较烦人（一次性语义失效、带 U 盘启动时可能反复安全停止、BootOrder 幽灵项）；不会直接清盘（守卫会因 fired 令牌停止），但 `armed.flag` 仍存在的极端情况（如取消后）需结合 M-4。
- **证据**：
  - 幽灵 BootOrder 实机案例：[omarchy #21794](https://github.com/omacom/omarchy/issues/21794)。
  - 同类设计的硬性规则：“Boot number: the lowest free Boot#### ≥ 0x0100 that is not referenced by BootOrder and not present”“BootOrder is never written”（[tilo design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)）。
- **修复建议**：
  1. 读取 `BootOrder`，在选槽时排除被其引用的编号（即使对应 Boot#### 不存在）；或用“最小未使用且不在 BootOrder 中的编号”。
  2. 武装前后各读一次 `BootOrder` 做对比，若固件自动把本项加入 BootOrder，记录并在守卫/后续清理中处理（在提交令牌机制下可安全地恢复原 BootOrder；没有令牌时至少告警并在 UI 提示“固件将本项加入了启动顺序”）。
  3. `cleanup_stale` 可检查 BootOrder 中是否包含将被删除的编号；如包含，不要悄悄留下幽灵项（记录/提示；若确认是 RBoot 添加的，恢复保存的 BootOrder）。

### L-4 成功重装后 `Boot####` 永久残留、多次重装累积；`cleanup_stale` 只覆盖“BootNext 仍指向”的情形

- **级别**：Low（已由 README 承认为已知限制；影响以残留/菜单杂乱为主，极端情况下触发安全停止）
- **置信度**：高
- **代码位置**：`src/reboot.rs:222-244`（只在启动时且 BootNext 指向 RBoot 项时清理）、`README.md:104-106`、`docs/REINSTALL_GUIDE.md:34`
- **问题**：
  - 成功重启后，固件在转移控制前删除 `BootNext`（UEFI 规范/EDK2），`Boot0B07` 留在 NVRAM；重装后的新系统没有 RBoot，`cleanup_stale` 不会运行。之后即使用户再次运行 RBoot，启动时 `BootNext` 已不存在，`cleanup_stale` 直接返回 `None`，旧 Boot#### 永远不会被清理。
  - 每次重新制作/重装都会选下一个空闲槽（0B08、0B09…），残留累积。README:106 称“重装后 NVRAM 中会残留一个未加入启动顺序的 Boot0B07 项，无副作用，可用 bcdedit 或固件设置清除”。槽位是动态的，不一定是 Boot0B07；若固件把它自动加入 BootOrder（L-3），则并非“未加入启动顺序”。
  - 若固件在 `BootOrder` 里引用了该残留项，且 U 盘仍插着，后续启动可能落到守卫“已使用”分支（60 秒后关机）——不只是“无副作用”。
- **影响**：NVRAM 残留与启动菜单杂乱；多次重装累积；在特定固件（自动加 BootOrder）上可能造成启动时安全停止；不直接导致清盘（除非 `armed.flag` 因取消而仍在，见 M-4）。
- **证据**：代码；UEFI `BootNext` 消费语义[E3]；README:106；守卫 `:stale` 分支 `unattend.rs:793-807`；同类项目明确在安装/回收阶段删除自己的 Boot####（tilo design 的 `remove` 与 reclaim 流程）。
- **修复建议**：
  1. 在 PE 守卫完成清盘交接前后（或新系统首次登录时）清理自己的 `Boot####` 与 `BootNext`：把 `slot` 记录到 U 盘（武装/重启前写入一个小文件），守卫在 `ren armed.flag fired.flag` 后调用固件变量 API 删除 `Boot0B07`（PE 下以 SYSTEM 运行，具备 `SeSystemEnvironmentPrivilege`；若批处理不便，可为 U 盘附带一个极小 helper 或利用 `bcdedit`/PowerShell（若 PE 具备））。
  2. `cleanup_stale` 扩展为：除 BootNext 路径外，还扫描 `0x0B07..0x0B47` 中描述含 `RBoot` 的项，且仅删除能确认属于 RBoot 的条目（描述 + HD 节点签名与已知 U 盘/记录匹配；见 L-10 的所有权标识建议）。这样用户再次运行 RBoot 时可清理历史残留。
  3. 修正 README：槽位不一定是 Boot0B07；“无副作用”需限定在未进入 BootOrder 的情况；说明自动清理不覆盖成功重装后的残留，或补上清理机制。
  4. 可提供“清理 RBoot 遗留启动项”按钮/命令行（只清描述含 RBoot 且匹配的项）。

### L-5 Legacy BIOS 分支确认框与系统关机消息仍声称“直接从 U 盘引导 / 全自动重装”

- **级别**：Low（不直接损坏数据；但会让 Legacy 用户误以为会自动重装）
- **置信度**：高
- **代码位置**：`src/app/reinstall.rs:881-884`（`ask_confirm_reboot` 的 desc 固定写“电脑将在 20 秒后重启，直接从 U 盘引导，并清空…”）、`src/app/reinstall.rs:916`（`reboot_now` 的 msg 固定写“即将重启并从 U 盘全自动重装 Windows”）、`src/app/reinstall.rs:658-665`（Counting banner 固定写“重启后电脑会直接从 U 盘引导并清空系统盘”）、对照 `reinstall.rs:697-710`（Ready 栏已正确显示 Legacy 需手动选 U 盘）
- **问题**：Legacy 分支在 `do_reboot` 中不写启动项（正确），但确认对话框、系统关机提示、倒计时横幅仍使用与 UEFI 相同的“直接从 U 盘引导 / 全自动重装”文案；实际重启后若用户不按启动菜单键，会回到原系统，重装不会发生。`REINSTALL_GUIDE.md:9` 与 Ready 栏都说明 Legacy 需手动，但最终确认框和系统提示没有按 `is_uefi()` 分支。
- **影响**：Legacy 用户可能按提示等待“自动重装”而错过手动选盘；重启后回到原系统且无倒计时/取消（关机已执行）；不会造成数据损坏，但功能失败与困惑。也可能让用户误以为重启接管在 Legacy 下也生效。
- **证据**：代码；[REINSTALL_GUIDE.md:9](https://github.com/Wd0g/RBoot/blob/main/docs/REINSTALL_GUIDE.md) 与 `reinstall.rs:697-710` 的 Legacy 文案；MS 文档说明 Legacy 无 firmware variables（[SetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)：“Firmware variables are not supported on a legacy BIOS-based system… will fail with ERROR_INVALID_FUNCTION”）。
- **修复建议**：按 `diskinfo::is_uefi()` 生成确认框/关机消息/倒计时横幅：Legacy 下改为“重启后需在开机时按 F12/F9/F8/Esc 手动选择 U 盘；不选择将回到原系统，重装不会开始”；UEFI 下保留“全自动”但注明“部分固件可能忽略 BootNext，需手动选盘”。也可考虑 Legacy 下不自动重启，只提示用户手动重启（避免“重启后没人按键”的失败）。

### L-6 不读回校验 `Boot####` 内容，只读回 `BootNext`

- **级别**：Low（防御性；需要固件“接受写入但存储/解释异常”）
- **置信度**：中
- **代码位置**：`src/reboot.rs:206-219`（写 Boot#### 后无读回；只读回 BootNext）
- **问题**：`set_efi_var("Boot####", ...)` 返回成功后，代码不读取 `Boot####` 与写入字节比较；也不验证 `BootNext` 指向的 `Boot####` 是否完整/可解析。某些固件可能返回成功但截断/改写/丢弃条目（或存储空间不足时静默失败）；此时 BootNext 读回仍可能通过，重启后固件加载失败并回退 BootOrder，`Boot####` 残留，而 RBoot 认为已成功。
- **影响**：自动重装失败（回退旧系统）并留下残留；用户看到“已设置并重启”但实际未生效。不会直接清盘。
- **证据**：同类实现要求每次写后逐字节读回（[tilo design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)）；MS 文档仅保证 API 返回成功不等于固件语义正确（[SetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)）。
- **修复建议**：写完 Boot#### 后读取并与 `opt` 逐字节比较；不一致则删除并报错（不写 BootNext）。可选：解析读回的 `EFI_LOAD_OPTION` 校验描述、FilePathListLength 与设备路径尾部；在 UI/日志中记录读回长度与关键字段（不打印敏感信息）。

### L-7 x86 镜像在 x64 UEFI 主机上被允许，回退列表会选 `bootia32.efi`，x64 固件无法加载

- **级别**：Low（需要用户选 32 位镜像 + x64 UEFI 主机；Windows 10 x86 仍存在）
- **置信度**：高（代码路径确定；固件是否支持 IA32 取决于具体固件）
- **代码位置**：`src/writer.rs:289-299`（`cfg.arch == X86 && host == X64` 被允许）、`src/reboot.rs:178-182`（回退列表依次 `native`→`bootx64`→`bootaa64`→`bootia32`）
- **问题**：
  - `prepare_unattend` 允许 x86 镜像在 x64 主机上使用（可能是为 Legacy BIOS 安装 32 位 Windows 留的口子）。但在 UEFI 主机上，`build_reinstall_plan` 固定用 GPT/UEFI 布局；x86 Windows 10 ISO 的 `efi\boot` 只有 `bootia32.efi`，因此 `cfg.arch=X86`、UEFI 布局、x86 镜像被放行。
  - `target_for_drive` 在 x64 主机上找不到 `bootx64.efi` 后回退找到 `bootia32.efi`，构造的启动项指向该文件。x64 UEFI 固件通常不包含 IA32 支持（不能运行 32 位 EFI 应用），因此无法加载；且 x86 Windows 本身也不支持 x64 UEFI 安装。
  - 结果：BootNext 写入成功、重启后加载失败 → 回退 BootOrder → 旧系统；Boot0B07 残留；U 盘仍 armed。
- **影响**：自动重装失败并留下残留；用户可能误以为 UEFI 安装已开始。不会清盘（守卫不运行或固件加载失败）。
- **证据**：代码路径；UEFI 镜像类型与固件架构匹配要求（UEFI 2.10 §3.5.1.1 / Table 3.4）；Windows 对 UEFI 平台架构的支持限制（x86 Windows 仅支持 32 位 UEFI；公开常识/微软文档）；`REQUIREMENTS.md:9` 目标平台为 x64/ARM64。
- **修复建议**：
  1. 在 UEFI 模式下禁止 X86 镜像（`prepare_unattend` 的例外仅用于 Legacy BIOS 分支），并给出明确提示“32 位 Windows 无法在 64 位 UEFI 上安装”。
  2. `target_for_drive` 只接受与**固件原生架构**匹配的启动文件（`bootx64.efi`/`bootaa64.efi`/`bootia32.efi` 之一），不做跨架构回退；缺失则报错并建议手动/更换镜像。
  3. 与 M-5 的统一架构判定函数联动。

### L-8 多实例竞态：倒计时期间再次启动 RBoot，`cleanup_stale` 会静默取消重装

- **级别**：Low（不造成数据丢失；重装被取消，用户困惑；第一实例卡在倒计时）
- **置信度**：高（无单实例保护）
- **代码位置**：`src/main.rs:35-42`（每个实例启动即清理）、`src/reboot.rs:225-244`（见到 BootNext 指向 RBoot 项即删）
- **问题**：RBoot 没有单实例检测（全仓无 mutex/命名互斥）。第一实例武装并开始 20 秒倒计时后，若用户再次双击 RBoot（或另一个用户会话启动第二个实例），第二实例启动线程会运行 `cleanup_stale()`，看到 `BootNext` 指向 RBoot 项，删除 `BootNext` 与 `Boot####`。第一实例仍在倒计时、关机仍会发生（除非用户在其界面点“取消重启”），但重启后回到原系统，重装被静默取消；若用户点“取消重启”，`AbortSystemShutdownW` 仍会成功中止关机（BootNext 已删，重装同样不会发生），随后 disarm 无害。反过来，若第二实例在 `shutdown /a` 之后启动，其清理是符合预期的。
- **影响**：重装静默失败；用户需手动从 U 盘引导；第一实例状态卡住。不会误清盘（BootNext 已删除），但让“自动重装”不可靠。
- **证据**：代码；`cleanup_stale` 的注释明确其目的是清理“上次遗留”；但没有“当前是否有活动倒计时/其它实例”的判断。
- **修复建议**：
  1. 单实例：命名互斥量/锁文件（`CreateMutexW("Global\\RBoot...")` 或 `%LOCALAPPDATA%` 锁）；第二实例检测到已在运行则提示并退出（或唤起第一实例），绝不执行清理。
  2. `cleanup_stale` 只在“确认没有活动倒计时/未完成武装”时清；例如武装时写一个带 PID/时间戳的“进行中”锁文件，倒计时结束/ disarm 时删除；清理遇到未过期锁则跳过。注意进程崩溃会留下锁，需用 PID 存活检测或超时（如 10 分钟）判定陈旧。
  3. 若第二实例的清理确实发生，第一实例应能通过周期读回 BootNext 发现“已被清除”，退出 Counting 并提示用户。

### L-9 系统盘身份复核基准是 `on_prepared` 时重读的 `disk_id`，不是写入 U 盘应答文件的 `disk_id`

- **级别**：Low（极端时间窗；守卫会兜底安全停止）
- **置信度**：中
- **代码位置**：`src/app/reinstall.rs:252-267`（`on_prepared` 重新 `system_disk()` 并把新 `disk_id` 存入 `Ready`）、`src/app/reinstall.rs:722-757`（`build_reinstall_cfg` 使用 `self.re.sys` 的 `layout.disk_id` 写入应答文件/守卫）、`src/app/reinstall.rs:905-909`（`do_reboot` 比较当前 vs `Ready`）、`src/diskinfo.rs:246-258`（`system_disk` 依赖 `%SystemDrive%` 与盘符映射）
- **问题**：`Ready.sys_id`/`sys_no` 是“U 盘制作完成后”重新读取的值；而 U 盘上的 `autounattend.xml`/`guard.cmd` 里的 `DiskID`/磁盘号来自更早的 `build_reinstall_cfg`（`self.re.sys`，可能是页面打开时的缓存或制作前读取的值）。若在此窗口系统盘识别发生变化（如磁盘号漂移、`%SystemDrive%` 映射变化、系统盘被更换），`do_reboot` 比较的是“on_prepared 的新值 vs 现在的值”，会通过；但 U 盘里写死的是旧值，WinPE 守卫会因 Disk ID 不匹配而安全停止（不清盘）。反向的“U 盘里旧值恰好等于当前盘但 `Ready` 新值不同”则 `do_reboot` 会误拒。
- **影响**：极端情况下出现“重启并进入 WinPE 后被守卫拒绝并关机”或“在 RBoot 内被误拒需重做”；守卫兜底保证不误清盘，因此影响限于可用性/困惑。
- **证据**：代码路径；`REQUIREMENTS.md:34`（重启前再次核对系统盘身份）与 `REINSTALL_GUIDE.md:31`（守卫核对 Disk ID）。
- **修复建议**：`Ready` 保存**写进 U 盘应答文件/守卫的** `disk_number`/`disk_id`（即 `cfg` 中的值），`do_reboot` 同时核对“当前 == 写入 U 盘值”和“当前 == 制作时记录值”；并把 `cfg` 的 disk_id 也纳入 `settings_fingerprint` 或在 `on_prepared` 时校验两者一致，不一致直接报错要求重新写入。

### L-10 Info：启动项描述含中文、所有权判定仅靠 `"RBoot"` 子串；README 的 “Boot0B07” 为动态槽位

- **级别**：Info
- **置信度**：高
- **代码位置**：`src/app/reinstall.rs:912`（描述 `"RBoot 一键重装 (USB)"`）、`src/reboot.rs:238-240`（`desc.contains("RBoot")`）、`README.md:106`（写死 Boot0B07）
- **问题/观察**：
  - 描述含中文；UEFI 规范是 UTF-16LE，合规固件应可显示或至少保留 ASCII；但从兼容性角度，纯 ASCII 描述（如 `RBoot USB Reinstall`）在极端固件上更稳妥，且仍能被 `cleanup_stale` 匹配。当前 `"RBoot"` ASCII 前缀已经降低了风险。
  - 所有权判定仅凭描述子串 `"RBoot"`，未记录“创建了哪个 slot / 写入的 load option 字节哈希”。若用户/其它工具恰好创建了含 `"RBoot"` 的启动项并把 BootNext 指向它，`cleanup_stale` 会删除它（极低概率）；也无法区分同名但被他人重写的项。同类项目记录 owned slot + `load_option_sha256`，仅在字节仍一致时才删除（[tilo design](https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md)）。
  - README 写“残留一个未加入启动顺序的 Boot0B07 项”，但实际槽位由 `FIRST_SLOT` 起动态选择，多次运行会是 0B07/0B08/…。
- **建议**：使用纯 ASCII 描述（可选加随机/固定标记）或把唯一标识放进 `OptionalData`；在 `cleanup_stale`/`disarm` 中按“描述 + 记录 slot/哈希”判定所有权；README 改为“Boot0B07 起的一个空闲编号”。

### L-11 Info：`cleanup_stale` 在分离线程中运行、仅写日志；未提权时不运行

- **级别**：Info
- **置信度**：中
- **代码位置**：`src/main.rs:35-42`、`src/reboot.rs:225-244`
- **问题/观察**：清理线程 `detach` 后不等待；用户若在启动后很快关闭窗口，进程退出可能中断清理（顺序是先删 BootNext 再删 Boot####，最坏留下孤儿 Boot####）。仅 `is_elevated()` 时运行；release 会自动提权，但用户拒绝 UAC 时应用直接退出、不清理（此时 `BootNext` 残留的风险仍在 H-1 范围内）。清理结果只写日志，不提示用户；清理失败也因为返回值设计而被当作成功（M-6）。
- **建议**：可接受的启动路径可改为在创建窗口前同步完成（或等待线程/设置超时）；至少把清理失败通过日志级别明确标记；配合 M-6 的读回确认与 UI 提示。提权失败时若检测到存在 RBoot 遗留项，应在下次以管理员运行时提示。

### 3.1 问题汇总表

| 编号 | 级别 | 置信度 | 一句话 | 主要位置 |
|---|---|---|---|---|
| H-1 | **High** | 高 | 外部中止/到期未关机后 BootNext 残留，后续重启误入重装并可能清盘 | `reinstall.rs:655-667, 932-945`; `app.rs:284-333`; `main.rs:35-42`; `reboot.rs:222-244`; `REINSTALL_GUIDE.md:45` |
| M-1 | Medium | 高 | 已有 NTFS/无 EFI 启动盘被当可自动引导；自动引导失败并留 BootNext | `reinstall.rs:655-717`; `reboot.rs:162-190`; `writer.rs:529-532, 566-571` |
| M-2 | Medium | 高 | 重启前不复核 U 盘身份/总线/FAT；按盘符重解析可指向错误分区 | `reinstall.rs:38-48, 902-915`; `reboot.rs:162-190` |
| M-3 | Medium | 中高 | 固件忽略/不持久 BootNext；无检测/回退；读回≠生效 | `reboot.rs:192-220`; `reinstall.rs:655-717` |
| M-4 | Medium | 高 | 取消只清 NVRAM，U 盘 armed.flag 仍在；后续手动引导仍清盘 | `reboot.rs:247-252`; `writer.rs:337-339`; `reinstall.rs:932-945`; `unattend.rs:733, 789` |
| M-5 | Medium | 高 | ARM64 主机 GetNativeSystemInfo 返回模拟架构 → 架构/启动文件误判 | `reboot.rs:150-159`; `diskinfo.rs:295-305`; `writer.rs:286-299` |
| M-6 | Medium | 中 | disarm/cleanup_stale 忽略删除失败、不读回、仍报成功 | `reboot.rs:241-252`; `reinstall.rs:932-945` |
| L-1 | Low | 高 | 预存 BootNext 被覆盖不恢复；读回失败留悬空 BootNext | `reboot.rs:198-219` |
| L-2 | Low | 中 | get_efi_var 固定 4096、错误当不存在 → 误判空闲/漏清 | `reboot.rs:133-144, 199-205, 234-236` |
| L-3 | Low | 中 | 槽位不排除 BootOrder 引用编号；一次性项可能变持久项 | `reboot.rs:30-31, 198-205` |
| L-4 | Low | 高 | 成功重装后 Boot#### 永久残留、累积；README 已承认但清理不完整 | `reboot.rs:222-244`; `README.md:106` |
| L-5 | Low | 高 | Legacy BIOS 确认框/关机提示仍称自动从 U 盘引导 | `reinstall.rs:660-665, 881-884, 916` |
| L-6 | Low | 中 | 不读回校验 Boot#### 内容 | `reboot.rs:206-219` |
| L-7 | Low | 高 | x86 镜像 + x64 UEFI 被放行，回退选 bootia32.efi 无法加载 | `writer.rs:289-299`; `reboot.rs:178-182` |
| L-8 | Low | 高 | 多实例竞态：第二次启动 RBoot 会静默取消倒计时中的重装 | `main.rs:35-42`; `reboot.rs:225-244`; `app.rs:285-297` |
| L-9 | Low | 中 | 系统盘身份复核基准为 on_prepared 重读值，非写入 U 盘值 | `reinstall.rs:252-267, 722-757, 905-909` |
| L-10 | Info | 高 | 中文描述 + 仅按 “RBoot” 子串判所有权；README 写死 Boot0B07 | `reboot.rs:238-240`; `reinstall.rs:912`; `README.md:106` |
| L-11 | Info | 中 | cleanup 线程不等待/只写日志；未提权不运行 | `main.rs:35-42` |

---

## 4. 需实机验证 / 无法静态验证项

> 以下各项依赖具体固件、磁盘、镜像或 Windows 版本行为，本次只读审计**无法确认**；建议在 Hyper-V 第二代虚拟机 + 至少 2–3 台真实 UEFI 机器（不同厂商/固件）上逐项验证。

| 编号 | 验证项 | 为什么需要验证 / 建议方法 |
|---|---|---|
| V-1 | 目标固件是否**采用并消费** `BootNext`；是否跨重启持久 | HP/Insyde、Lenovo、ASUS、MSI、Acer 等报告显示差异（M-3）。测法：写入后冷重启，观察是否进 U 盘；重启前后读 `BootNext`/`BootOrder`/`Boot0B07`。 |
| V-2 | **短格式 HD+File 路径**是否被目标固件正确展开（尤其 GPT 分区 GUID / MBR 签名匹配、Start/Size 是否参与匹配） | UEFI 规范要求、EDK2 实现支持，但厂商固件可能不完整（README:104 也承认）；用 EFI Shell/bcdedit 导出 Boot#### 对照。 |
| V-3 | **4Kn U 盘**（逻辑扇区 4096）：`BytesPerSector` 与 UEFI `BlockIo` 逻辑块大小是否一致，Start/Size 是否被接受 | 代码按 `BytesPerSector` 换算 LBA；少数 USB 桥/固件可能报告不同逻辑块大小。用 4Kn U 盘或 VHD 验证。 |
| V-4 | FAT32 **“Microsoft Basic Data”类型分区**（RBoot 的 GPT U 盘）能否被固件作为短格式 HD 路径目标加载（而非仅 ESP 类型） | 代码写的是基本数据分区类型（`src/disk.rs:272-275`），不是 ESP；规范上按文件系统加载应可行，但部分固件可能只对 ESP 做特殊处理。 |
| V-5 | 启动文件**大小写**：U 盘实际文件名大小写取决于 ISO（Windows 镜像常见小写 `bootx64.efi`），RBoot 节点路径固定大写；目标固件是否大小写敏感 | FAT 正常不区分大小写，但存在“只认大写 `BOOTX64.EFI`”的固件案例（[Tails #12511](https://gitlab.tails.net/tails/tails/-/work_items/12511)：ISO 内小写 `bootx64.efi` 导致部分固件找不到；[grub-devel 2024-06 补丁](https://lists.gnu.org/archive/html/grub-devel/2024-06/msg00101.html)提到 buggy firmware）[S1][S2]。建议在 U 盘制作/写入时把实际启动文件规范为大写，并验证。 |
| V-6 | Secure Boot 开启时目标固件是否接受 Windows 镜像的 `bootx64.efi`（DB/DBX 中的 Windows UEFI CA 2011/2023；Win11 24H2/25H2 镜像） | 代码不触碰 Secure Boot；UEFI 启动文件来自微软镜像。测法：Secure Boot 开启、恢复默认密钥，分别用 Win10/Win11 24H2 镜像。 |
| V-7 | 关机对话框与取消：系统关机提示是否遮挡 RBoot、是否可关闭；`shutdown /a` 是否作为取消被用户使用；RBoot 的关窗保护是否影响 `WM_QUERYENDSESSION`/`WM_ENDSESSION` | MS 文档称对话框“可移动但不可关闭”，而 Win10 实机报告称有 Close 按钮（仅关闭提示不取消）[S3]；`bForceAppsClosed=TRUE` 下 RBoot 自身也会被关闭。验证取消可达性与 H-1 触发条件。 |
| V-8 | 固件/Windows 是否把 RBoot 的 `Boot####` 自动加入 `BootOrder`；成功后 `Boot0B07` 是否被 Windows Setup/固件清理或改写；残留项是否会被选为启动项 | 关系到 L-3/L-4 的“无副作用”结论；需在重装前后导出 `BootOrder`/`Boot####` 对比；带 U 盘重启观察是否落入守卫“已使用”分支。 |
| V-9 | NVRAM 写入限制：HP Secure Boot/BIOS Lock 等是否限制 `Set/GetFirmwareEnvironmentVariable*`；`Boot####` 变量大小上限（>4KB 的可能性）；读回错误码 | 社区报告提示 HP 可能限制 EFI 全局变量访问[S4]；L-2 的触发条件需实机确认。 |
| V-10 | **端到端流程**：短格式启动项 → 加载 `\EFI\BOOT\BOOTX64.EFI` → Windows Setup → 守卫核对 → 清盘 → 安装 → 首次启动 | README:104 承认未端到端验证；这是整个“一键重装”功能成立的核心，需在 VM（Hyper-V Gen2 + 两块虚拟盘）与真机各走一遍。 |
| V-11 | 已有 U 盘布局：MCT FAT32、Rufus GPT/FAT32、Rufus UEFI:NTFS（FAT 小分区 + NTFS 数据分区）、独立 ESP + 数据分区、MBR 扩展/逻辑分区 | 验证 M-1/M-2 与映射逻辑；确认 `probe_existing_usb`/`target_for_drive` 的判定是否符合预期；记录 `probe` 的 `uefi_boot`、`inject` 的警告、Ready 栏文案与实际引导结果。 |
| V-12 | Windows 11 ARM64 主机上以 x64 模拟运行 RBoot 的 `GetNativeSystemInfo`/`GetFirmwareType` 行为，以及 `prepare_unattend` 对 ARM64 镜像的拒绝 | 按 MS 文档应返回模拟架构；需实机确认（M-5）。同时确认 ARM64 固件对 x64 `bootx64.efi` 的行为（预期无法加载）。 |
| V-13 | 预存 `BootNext` 的多系统场景（Linux `efibootmgr -n`、`bcdedit /set {fwbootmgr} bootsequence`、OEM 工具）与 `BootOrder` 幽灵项对 RBoot 的影响 | 验证 L-1/L-3/M-3；确认 `cleanup_stale` 不会误删用户项、RBoot 覆盖 pre-existing BootNext 的影响。 |
| V-14 | 多实例/用户会话并发；UAC 拒绝/非管理员启动；服务/远程会话下 `InitiateSystemShutdownExW` 与对话框行为 | 验证 L-8、L-11；`InitiateSystemShutdownEx` 在 RDP/无控制台会话下的显示与权限。 |

**无法验证项（明确）**：本次没有真机/VM 启动、没有写入任何 NVRAM、没有运行 `cargo test` 或实际执行 `SetFirmwareEnvironmentVariableExW`；所有关于“固件是否采用/展开/持久/接受 NTFS/大小写/非 ESP 分区”的结论均来自规范、参考实现与公开实机报告，属于**待实机确认**而非已证实缺陷。代码级缺陷（H-1、M-1、M-2、M-4、M-5、M-6、L-1..L-9 的代码路径）则已由静态审计确认。

**次要观察（非缺陷/低价值）**：

- `target_for_drive` 中 `file.to_ascii_uppercase().replace(".EFI", ".EFI")` 的 `replace` 是 no-op（`src/reboot.rs:188`），无害；但说明启动文件名大小写处理缺乏测试。
- `BootNext` 读回只校验前两字节（`src/reboot.rs:214`），对 4 字节填充的固件宽容，合理。
- `get_efi_var` 的 4096 字节对常见 Boot#### 足够，属于防御性问题（L-2）。
- 现有单元测试未覆盖 `target_for_drive`（依赖真实磁盘）、`cleanup_stale` 描述解析（可用构造的 `EFI_LOAD_OPTION` 做纯函数测试）、`arm_next_boot` 回滚顺序（需 mock 变量层）；建议拆分出纯函数以便离线测试。

---

## 5. 跨领域关联（供汇总时去重/交叉核对）

1. **unattend/guard（task-5）**：`armed.flag`/`fired.flag` 令牌（`src/unattend.rs:699-790`）是 M-4/H-1 的核心关联点；建议“取消/提交令牌/守卫”三方一起设计（H-1 的 commit 令牌需要守卫配合）。守卫 `:stale` 分支的 60 秒后关机行为（`unattend.rs:793-807`）会放大 L-3/L-4 的“BootOrder 残留项”影响。
2. **writer/pipeline（task-3）**：`prepare_unattend` 的架构校验与 X86-on-X64 例外（`writer.rs:286-299`）、`uefi_boot` 判定（`writer.rs:529-532`）、`armed.flag` 写入（`writer.rs:337-339`）直接支撑 M-1/M-5/L-7/M-4。若 task-3 提出架构/布局问题，请与本报告 M-5/L-7 对照，避免重复。
3. **diskinfo/disk/usb（task-1）**：IOCTL 偏移（附录 B）与 MBR/GPT 生成（`disk.rs`）本报告已核对，结论为正确；盘符/extents 映射见 §2.3 第 19 条。若 task-1 对 `PartitionOrdinal` 或结构大小有不同结论，请以 MS 文档 + `windows-sys` + 附录 B 的独立复算为准。
4. **UI 状态机（task-7）**：`Counting` 无到期迁移、`try_close` 卡死、无单实例、`Ready` 缺 `uefi_boot`/身份字段、Legacy 文案等都属于 UI/状态层缺陷；本报告已给出触发链，task-7 可从状态机/用户流程角度补充交互层面的修复设计。
5. **文档一致性（task-8）**：`README.md:27,104,106`、`REINSTALL_GUIDE.md:40,45`、`REQUIREMENTS.md:9,31,34` 与实现的出入（`shutdown /a` 取消、Boot0B07 说明、ARM64“兼顾”、遗留项“无副作用”）已在 H-1/M-3/M-5/L-4/L-10 列出，供文档审计合并。

---

## 6. 修复优先级建议

1. **P0（安全，先于发布）**：
   - 处理 H-1：至少实现“倒计时到期未关机 → 自动 disarm + UI 提示”；强烈建议加“关机提交令牌”，让守卫只在“本次关机确实提交”后清盘；同时修正 `REINSTALL_GUIDE.md:45` 的 `shutdown /a` 描述。
   - 处理 M-6：`disarm`/`cleanup_stale` 读回确认、失败可见，不静默成功。
   - 处理 M-4：取消时撤销 U 盘 `armed.flag`（或与提交令牌一起解决），清空 `Ready` 并要求重新写入后再重试。
2. **P1（功能正确性）**：
   - M-1：Ready 状态纳入 `uefi_boot`/FAT 校验，`target_for_drive` 校验 FAT；统一三处判定。
   - M-2：记录并复核 U 盘身份（磁盘/序列号/容量/分区 GUID/LBA/总线）。
   - M-5/L-7：用 `IsWow64Process2`/固件原生架构统一判定；UEFI 下禁止 x86 镜像跨架构回退。
   - L-1/L-6：保存/恢复 pre-existing BootNext；Boot#### + BootNext 双读回。
3. **P2（兼容性与遗留）**：
   - M-3：UI/文档提前提示 BootNext 兼容性；检测 BootOrder 幽灵项；规划可选 BootOrder 回退（需提交令牌）。
   - L-3/L-4：选槽排除 BootOrder 引用；成功重装/守卫阶段清理 Boot####；扩展 `cleanup_stale` 扫描；修正 README。
   - L-5：Legacy 文案分支。
   - L-8：单实例 + 活动倒计时锁。
   - L-9：以写入 U 盘的 disk_id 为复核基准。
4. **P3（Info/加固）**：
   - L-10：ASCII 描述 + 唯一所有权标识/记录 slot+哈希；README 措辞。
   - L-11：清理同步化/结果提示。
   - 增加纯函数单测（target_for_drive 的映射/文件选择、cleanup 解析、读回/回滚顺序），并把“shutdown /a 后直接重启”“NTFS 已有盘”“U 盘换盘符”“ARM64 模拟”纳入自动化/手工回归清单。

---

## 7. 参考来源（访问日期：2026-12-15）

**UEFI 规范与参考实现**

- UEFI Specification 2.10（Oct 2023）：<https://uefi.org/sites/default/files/resources/UEFI_Spec_2_10_Oct23.pdf>（本环境直连 403；§3.3 Table 3.3、§3.5.1.1、§10.3.5.1 经 uefi.org PDF 搜索摘录核对；§3.1.2 短格式设备路径要求以 2.4A 原文（下方 Red Hat BZ 转录）为准，未能逐字复核 2.10/2.11 原文）。现行 HTML：<https://uefi.org/specs/UEFI/2.10/03_Boot_Manager.html>、<https://uefi.org/specs/UEFI/2.10/10_Protocols_Device_Path_Protocol.html>。
- UEFI Specification 2.11：<https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html>（BootNext 消费/删除语句摘录）、<https://uefi.org/sites/default/files/resources/UEFI_Spec_Final_2.11.pdf>（§3.3 表、§10.3.5.1）。
- UEFI 2.4A §3.1.2 短格式 HD 设备路径原文（Laszlo Ersek 转录）：Red Hat Bugzilla #1189284 comment 8，<https://bugzilla.redhat.com/show_bug.cgi?id=1189284>（2015-02-05）。
- UEFI 2.7 §3.1.2 Load Option Processing（BootNext 删除/回退）：<https://uefi.org/sites/default/files/resources/UEFI%20Spec%202_7_B.pdf>（p.25 摘录）。
- EDK2 `MdeModulePkg/Library/UefiBootManagerLib/BmBoot.c`（`BmGetNextLoadOptionDevicePath`、`BmExpandPartitionDevicePath`、`BmMatchPartitionDevicePathNode`、`BmExpandMediaDevicePath`）：<https://raw.githubusercontent.com/tianocore/edk2/master/MdeModulePkg/Library/UefiBootManagerLib/BmBoot.c>
- EDK2 `MdeModulePkg/Universal/BdsDxe/BdsEntry.c`（BootNext 读取、删除、回退 BootOrder）：<https://raw.githubusercontent.com/tianocore/edk2/master/MdeModulePkg/Universal/BdsDxe/BdsEntry.c>
- GRUB Manual 2.16 `bootnext`：<https://www.gnu.org/software/grub/manual/grub/html_node/bootnext.html>
- 同类 Windows/UEFI 一次性启动项设计（BootNext 必须为空/自有、逐字节读回、选号避开 BootOrder、记录/恢复原固件状态）：tilo，2026-09-22，<https://code.tilo.so/tilo/tilo/src/commit/dae8ba7dd4ae8da49801d3aded57fcd9dec17f1d/docs/superpowers/specs/2026-09-22-usb-free-install-design.md>

**Microsoft Learn**

- [SetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)（更新 2023-02-09）
- [GetFirmwareEnvironmentVariableW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariablew)（更新 2023-02-09）
- [GetFirmwareEnvironmentVariableExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariableexw)（更新 2023-02-09）
- [InitiateSystemShutdownExW](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw)（更新 2023-02-09）
- [AbortSystemShutdownW](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-abortsystemshutdownw)（更新 2023-02-09）
- [AdjustTokenPrivileges](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-adjusttokenprivileges)（更新 2021-10-13）
- [System Shutdown Reason Codes](https://learn.microsoft.com/en-us/windows/win32/shutdown/system-shutdown-reason-codes)（更新 2021-01-07）
- [GetFirmwareType](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwaretype)（更新 2024-02-22）
- [GetNativeSystemInfo](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo)（更新 2024-02-22）
- [IsWow64Process2](https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2)（更新 2026-01-15）
- [How emulation works on Arm](https://learn.microsoft.com/en-us/windows/arm/apps-on-arm-x86-emulation)（更新 2025-11-07）
- [DRIVE_LAYOUT_INFORMATION_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-drive_layout_information_ex)（更新 2022-09-01）
- [PARTITION_INFORMATION_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-partition_information_ex)（更新 2021-04-02；含 `PartitionOrdinal` 字段说明）
- [DISK_GEOMETRY_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-disk_geometry_ex)（更新 2022-09-01）、[VOLUME_DISK_EXTENTS](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-volume_disk_extents)（更新 2024-02-22）

**实机/社区兼容性报告**

- [F1] omarchy issue #21794：HP Envy x360（Insyde F.14）忽略 BootNext、幽灵 BootOrder 项（2026-12-05）：<https://github.com/omacom/omarchy/issues/21794>
- [F2] LKML：[PATCH] x86/reboot: use EFI reboot on ThinkPad X1 Carbon 5th（2026-05-10）：<https://lkml.iu.edu/hypermail/linux/kernel/2605.1/03118.html>
- [F3] CachyOS 论坛：ASUS 主板 BootOrder 幽灵项导致 NextBoot 被忽略（2026-12-01）：<https://discuss.cachyos.org/t/cachyos-eac-setup-unclear-wording/39658/11>
- [F4] OSDev：Broken UEFI implementations（最后编辑 2025-10-20）：<https://osdev.wiki/wiki/Broken_UEFI_implementations>
- [S1] Tails issue #12511：ISO 内小写 `bootx64.efi` 导致部分固件无法找到 `BOOTX64.EFI`：<https://gitlab.tails.net/tails/tails/-/work_items/12511>
- [S2] grub-devel：`util/grub-mkrescue: use capitalised paths for removable EFI`（2024-06）：<https://lists.gnu.org/archive/html/grub-devel/2024-06/msg00101.html>
- [S3] Microsoft Q&A：Win10 1903 关机提示带 Close 按钮、关闭不取消关机（2019-12-06）：<https://learn.microsoft.com/en-ie/answers/questions/3260085/different-shutdown-behavior-from-batch-file-than-u>
- [S4] 火山引擎：`GetFirmwareEnvironmentVariableW` 获取 BootOrder 失败（HP 限制/缓冲区等，2026-08-17；非官方，仅作线索）：<https://www.volcengine.com/article/2525050>

**仓库内部参考**

- 代码：`src/reboot.rs`、`src/app/reinstall.rs`、`src/main.rs`、`src/app.rs`、`src/diskinfo.rs`、`src/usb.rs`、`src/disk.rs`、`src/writer.rs`、`src/unattend.rs`
- 文档：`README.md`、`docs/REINSTALL_GUIDE.md`、`docs/REQUIREMENTS.md`（本次审计时工作区位于提交 `8986468`，`git status` 干净）

---

## 附录 A：设备路径 / `EFI_LOAD_OPTION` 独立字节级复算

使用独立 Python 脚本（仅内存计算，未写文件）按 `src/reboot.rs` 的算法复算（目标：GPT，分区号 1，Start LBA 2048，Size 60,000,000，签名取一个 16 字节 GUID 示例 `A2 A0 D0 EB E5 B9 33 44 87 C0 68 B6 B7 26 99 C7`；仅为字节布局示例，真实值应为该分区项的 `UniquePartitionGuid`，**不是**分区类型 GUID；文件 `\EFI\BOOT\BOOTX64.EFI`，描述 `RBoot 一键重装 (USB)`）：

```text
HD 节点（42 字节）：
04 01 2A 00 | 01 00 00 00 | 00 08 00 00 00 00 00 00 | 00 87 93 03 00 00 00 00 |
A2 A0 D0 EB E5 B9 33 44 87 C0 68 B6 B7 26 99 C7 | 02 02

File 节点（48 字节）：
04 04 30 00 | 5C 00 45 00 46 00 49 00 5C 00 42 00 4F 00 4F 00 54 00 5C 00
42 00 4F 00 4F 00 54 00 58 00 36 00 34 00 2E 00 45 00 46 00 49 00 00 00

End 节点：7F FF 04 00
整条设备路径：94 字节（42 + 48 + 4）；FilePathListLength = 94 (0x005E)
EFI_LOAD_OPTION：Attributes=1，描述 16 字符=32 字节（+NUL 共 34 字节），总长 134 字节
描述起始偏移 6，设备路径起始偏移 6+34 = 40
cleanup_stale 解析：从偏移 6 逐 u16 读到 0，得到 16 个 UTF-16 单元 = "RBoot 一键重装 (USB)"，包含 "RBoot" = true
MBR 变体（签名 0xAABBCCDD）：Signature 字段 = DD CC BB AA + 12×00，尾部 = 01 01，长度仍 94
BootNext(0x0B07) 字节 = 07 0B
```

结论：与 `src/reboot.rs:269-320` 的单元测试期望一致；`cleanup_stale` 的描述解析偏移与 NUL 处理正确。

## 附录 B：IOCTL 结构偏移独立核验

用 Python `ctypes`（`#[repr(C)]` 等价布局，64 位 Windows ABI）按 Microsoft Learn 字段顺序复算，并与 `windows-sys 0.61.2`（`src/Windows/Win32/System/Ioctl/mod.rs`）及 `src/diskinfo.rs` 的硬编码偏移对照：

```text
GUID = 16 字节
DRIVE_LAYOUT_INFORMATION_MBR = 8   (Signature@0, CheckSum@4)
DRIVE_LAYOUT_INFORMATION_GPT = 40  (DiskId@0, StartingUsableOffset@16, UsableLength@24, MaxPartitionCount@32)
DRIVE_LAYOUT_INFORMATION_EX_0 = 40
DRIVE_LAYOUT_INFORMATION_EX:
  PartitionStyle @0, PartitionCount @4, Anonymous(union) @8, PartitionEntry @48
PARTITION_INFORMATION_EX（144 字节）:
  PartitionStyle @0
  [MS 文档的 WORD PartitionOrdinal @4；落在 padding，windows-sys 省略]
  StartingOffset @8
  PartitionLength @16
  PartitionNumber @24
  RewritePartition @28
  IsServicePartition @29
  Anonymous(union) @32
    Mbr: PartitionType @32, BootIndicator @33, RecognizedPartition @34, HiddenSectors @36, PartitionId @40
    Gpt: PartitionType @32..48, PartitionId @48..64, Attributes @64..72, Name @72..112
```

对照 `src/diskinfo.rs`：

- `u32_at(&buf, 0)` = PartitionStyle ✔；`u32_at(&buf, 4)` = PartitionCount ✔
- MBR `Signature` = `u32_at(&buf, 8)` ✔；GPT `DiskId` = `buf[8..24]` ✔
- 分区项基址 `48 + i*144` ✔；`offset`@o+8 ✔；`length`@o+16 ✔；`number`@o+24 ✔
- GPT 类型 `buf[o+32..o+48]` ✔；GPT 分区 GUID `buf[o+48..o+64]` ✔
- MBR `mbr_type`=`buf[o+32]` ✔；`bootable`=`buf[o+33]` ✔
- 卷映射：`VOLUME_DISK_EXTENTS` `NumberOfDiskExtents@0`、`Extents@8`；`DISK_EXTENT`（24 字节）`DiskNumber@0`、`StartingOffset@8`、`ExtentLength@16`，与 `src/usb.rs:165-173` 一致 ✔
- 扇区大小：`DISK_GEOMETRY_EX` 的 `Geometry.BytesPerSector` 位于偏移 20，与 `src/usb.rs:148` 一致 ✔

**结论**：`diskinfo.rs` 中的 48/144 步长与 `o+32`、`o+48` 等偏移正确；`PartitionOrdinal` 只占 4→6 的 2 字节 padding，不造成任何偏移问题；`src/reboot.rs` 中 MBR 签名/GPT 分区 GUID 的来源字段与字节序均正确。

---

*报告完 · 审计员：reboot-audit · 2026-12-15*
