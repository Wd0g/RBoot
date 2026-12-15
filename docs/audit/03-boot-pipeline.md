# 03 · 启动盘制作流程（ISO 挂载 / 文件拷贝 / WIM 拆分 / 引导）审计报告

- **审计任务**：task-3（启动盘制作流程：ISO / WIM / 文件拷贝 / 引导）
- **审计领域**：`virtdisk` ISO 只读挂载、Windows ISO 校验、文件遍历与拷贝、`install.wim` 拆分、`install.esd`/`install.swm` 超 4GB、MBR/GPT 引导文件、`bootsect`、已有启动盘注入/备份/OEM 合并、容量与取消语义、worker 边界
- **审计对象**：`src/writer.rs`、`src/iso.rs`、`src/wim.rs`、`src/pipeline.rs`、`src/app/boot.rs`；兼看 `src/disk.rs`、`src/usb.rs`、`src/diskinfo.rs`、`src/fat32.rs`、`src/winutil.rs`、`src/app.rs`、`src/app/common.rs`、`src/app/reinstall.rs`、`src/reboot.rs`、`src/unattend.rs`、`README.md`、`docs/REQUIREMENTS.md`、`.github/workflows/*.yml`
- **审计日期**：2026-12-15（Asia/Shanghai）
- **方法**：逐行只读静态审查 + 本机只读实测（解析本地 Win10 22H2 ISO 的 UDF/文件布局与 WIM 头、核对本机 `wimgapi.dll` 导出、只读查询设备号）+ 对照 Microsoft Learn、UEFI 规范、Rufus 源码/提交、GitHub/论坛实机报告
- **只读声明**：未修改任何源码；未写 U 盘、未制作启动盘、未下载大文件、未挂载 ISO、未写 NVRAM；除本报告外未在工作区写入任何文件；未执行 `cargo build` / `cargo test`（本机缺 MSVC，且按约束不安装工具链）；已有单元测试仅作静态复核
- **同批报告**：`docs/audit/04-download.md`（在线下载）、`docs/audit/06-reboot-hijack.md`（UEFI 重启接管）。重叠处已交叉标注，建议汇总时合并

---

## 0. 结论摘要（Top findings）

**总体判断**：启动盘制作主流程的“骨架”是可靠的——ISO 用 `virtdisk` 只读挂载（而非自解析 ISO9660）是正确的技术选择；校验→容量→锁定→分区/格式化→拷贝→拆分→引导的顺序把最危险的破坏性操作放在所有预检之后；4 MiB 缓冲、分段 `sync`、按块取消、WIM 拆分参数、MBR/GPT 布局、`bootsect /nt60 /force /mbr` 参数均与文档/参考实现一致；`wimgapi.dll` 的五个导出在本机真实存在，`WIMCreateFile` 访问/打开方式/压缩参数与 MS 示例一致；FAT32 拆分 3800 MiB 留有余量，并对“单文件大于分卷目标”的文档化风险做了事后 4GB 复检。**未发现设备号匹配、分区表字节、WIM API 参数或 `bootsect` 参数层面的“必然错误”。**

主要问题集中在**失败/取消语义、校验完整性、ESD/solid WIM 兼容性、已有启动盘的自动引导承诺与备份**：

1. **H-1（High，确认）— “制作失败”后 U 盘仍可能处于已上膛（armed）状态，重启从该 U 盘引导会按新应答文件清盘。** `write_unattend` 先写 `autounattend.xml`、`rboot\guard.cmd`、`rboot\armed.flag`，最后才做 `$OEM$` 合并；若 OEM 合并失败（已有 `SetupComplete.cmd` 为 GBK/ANSI、标记不完整、写盘失败等），任务返回错误、UI 显示“制作失败”，但 U 盘上的应答文件与 `armed.flag` 已经完整生效（注入路径下原有 `autounattend.xml` 已被改名到 `.rboot-bak`）。用户若随后**在同一台机器上**从该 U 盘引导（守卫核对目标 Disk ID 匹配时），会按应答文件清空目标盘。**这不是单纯 UX 问题，而是安全边界问题。** 详见 §3 H-1。
2. **M-1（Medium，确认）— `validate_windows_iso` 漏查 `sources\boot.wim`；GPT 只查 `efi\boot` **目录**；MBR/Legacy 不查 `bootmgr` / `boot\bcd`。** 损坏/不完整或非标准镜像可通过校验并“制作完成”，但实际无法启动；向已有启动盘注入时 `inject_inner` 也只调用这个弱校验。详见 §3 M-1。
3. **M-2（Medium，确认）— `install.wim` 拆分阶段点击“取消”会被吞掉，最终返回“制作完成”。** 拆分本身不可取消（已文档化），但拆分结束后 `run_inner` 没有 `check_cancel`；用户已看到“正在取消…”，结果却是成功，且 U 盘仍在写入应答文件/引导码。详见 §3 M-2。
4. **M-3（Medium，确认）— 对同一已有启动盘第二次注入会删掉最初备份的 `autounattend.xml.rboot-bak`。** 第二次注入时“旧文件”已是 RBoot 自己写的 `autounattend.xml`，代码先删除 `.rboot-bak` 再改名覆盖，用户原始应答文件永久丢失。详见 §3 M-3。
5. **M-4（Medium，高置信；需实机复核）— `WIMGAPI` 未传未文档化标志 `0x20000000`，打不开 ESD / solid WIM。** `install.esd` 的版本列表/版本预检因此失效（代码有“通用密钥”兜底，但 README 宣称的“镜像里没有所选版本就报错”不成立）；solid 压缩的 `install.wim` 会在拆分时直接打不开。当前官方 24H2/25H2 的 `install.wim` 是常规 WIM（非 solid），所以拆分目前可用，但 ESD 介质（MCT ISO、旧 MCT U 盘）与未来的 solid WIM 是真实短板。详见 §3 M-4。
6. **M-5（Medium，确认）— 官方 Media Creation Tool 生成的 ISO（`install.esd` 约 4.4–5.1 GB > 4 GiB）会被直接拒绝，README/界面未说明。** 这不是崩溃，是明确的 fail-closed，但“支持官方原版 Windows 10/11 镜像”的文案会误导；同时 2026-12 的 Win11 26H2 ISO 已约 **9.11 GB**，界面的“至少需要 8GB 左右”已过时（8GB U 盘会在挂载/遍历后才报容量不足）。详见 §3 M-5。
7. **M-6（Medium，确认；与 06 报告 M-1 同源）— 已有 NTFS/exFAT 启动盘在 UEFI 主机上：`uefi_boot` 的正确判定没有进入 `Ready`，`Finished.warnings` 被丢弃，Ready 栏仍承诺“立即重启并全自动重装”；`target_for_drive` 只在 NTFS/exFAT 上找到 `bootx64.efi` 就写 `BootNext`。** 结果自动引导必失败（多数固件读不了 NTFS/exFAT），并留下 `BootNext`/`Boot####`。详见 §3 M-6。
8. **M-7（Medium，确认）— Reinstall 流程完全丢弃 `Finished.warnings`。** Legacy BIOS 主机上 `bootsect` 失败、ISO 无 UEFI 启动文件等警告都不会显示；Ready 栏仍称“就绪”。Legacy BIOS 重装 U 盘可能因此 BIOS 不可引导而用户无感。详见 §3 M-7。
9. **M-8（Low，确认需求不符）— 启动盘页在 Legacy BIOS 主机上仍默认 GPT。** `REQUIREMENTS.md:73` 的实现对照表写“Legacy BIOS 主机自动回落 MBR”，实际只有重装页（`reinstall.rs:771-773`）这么做；启动盘页默认值写死 GPT（`app.rs:126-129, 167`）。用户若按默认在 BIOS 机器上做盘，得到的是 UEFI-only 的盘。详见 §3 M-8。

其余为 Low/Info：架构/固件组合校验不足（与 06 的 M-5、L-7 重叠）、OEM 合并的 BOM/首行/备份缺陷、`DetachVirtualDisk` 缺 `VIRTUAL_DISK_ACCESS_DETACH`（靠隐式自动释放兜底）、非可取消阶段的取消语义、WIM 拆分产物完整性/临时目录/已拆分 WIM 边界、在线下载架构回退 `links.first()`、错误横幅截断与进度无速度、ISO 错误码诊断不足等。

> 定级口径：High＝明确路径可导致数据丢失/严重功能失效（H-1 需“失败后仍从该 U 盘引导”这一附加条件）；Medium＝功能失败、校验缺口或高影响兼容性；Low＝低概率/边界/健壮性/UX；Info＝建议或需实机确认项。

---

## 1. 审计范围、方法与实测记录

### 1.1 读过的代码

- 主流程：`src/writer.rs` 全文、`src/iso.rs` 全文、`src/wim.rs` 全文、`src/pipeline.rs` 全文、`src/app/boot.rs` 全文
- 相邻：`src/disk.rs`（`lock_disk` / `write_partition_table` / `format_fat32` / `mount_partition`）、`src/usb.rs`（`verify_target` / `verify_disk` / 枚举 / `MIN_DISK_BYTES`）、`src/diskinfo.rs`（`volume_fs` / `native_arch` / `disk_id`）、`src/fat32.rs`（标签/簇大小/布局）、`src/winutil.rs`（句柄/对齐缓冲/系统 DLL 加载）、`src/app.rs`（`start_job` / `on_tick` / `try_close` / 默认分区方案）、`src/app/common.rs`（进度面板/取消/banner）、`src/app/reinstall.rs`（已有盘注入/Ready/重启/创建计划）、`src/reboot.rs`（`target_for_drive` / `native_boot_file`）、`src/unattend.rs`（`generate` / `write_unattend` 的配套：`merge_setup_complete` / `setup_complete_block` / 守卫调用）
- 文档与 CI：`README.md`、`docs/REQUIREMENTS.md`、`.github/workflows/ci.yml`、`.github/workflows/release.yml`、`Cargo.toml`

### 1.2 本机只读实测（2026-12-15）

本机环境：Windows 10 22H2（10.0.19045），**非管理员**，**无光驱/无 CD-ROM 设备**，未挂载 ISO，未写任何磁盘。审计中使用的只读手段与结果：

| 手段 | 结果 | 用途 |
|---|---|---|
| 用只读 Python 脚本解析本地 ISO 的 UDF（不挂载、不写盘） | `C:\Users\Boss\Downloads\Win10_22H2_Chinese_Simplified_x64v1.iso`：6,096,424,960 字节；PVD 卷标 `CCCOMA_X64FRE_ZH-CN_DV9`；仅有 PVD + UDF（无 Joliet SVD、无 El Torito 相关解析）；UDF 根含 `boot`、`bootmgr`、`bootmgr.efi`、`efi`、`sources`、`setup.exe`、`autorun.inf`、`support`；共 **905 文件 / 85 目录 / 6,090,980,085 字节** | 校验“各版本布局”、容量、路径、文件名、4GB 文件 |
| `bsdtar -tvf <iso>` | 只列出 `README.TXT`（135 字节）——ISO9660 层仅为占位；真正内容在 UDF 层 | 印证“必须用 UDF 挂载/解析”，`virtdisk` 方案正确 |
| 读 ISO 根下关键文件大小 | `sources/install.wim` **5,070,442,732**；`sources/boot.wim` **744,403,287**；`bootmgr` 413,738；`boot/bcd` 16,384；`boot/bootsect.exe` 110,392；`efi/boot/bootx64.efi` 1,588,056；`bootmgr.efi` 1,572,208；无 `install.esd`、无 `install.swm` | 校验 `validate_windows_iso`、拆分触发、引导文件要求 |
| 检查 PE 机器类型（读文件头） | `boot/bootsect.exe` = **x64**；`efi/boot/bootx64.efi` = x64；`bootmgr.efi` = x64；`setup.exe` = x64 | 确认 x64 主机可执行镜像自带 `bootsect.exe` |
| 读 WIM 头（WIM 文件前 48 字节） | `install.wim`：magic `MSWIM\0\0\0`，header 208，**version `0x10D00`**，flags `0x40082`，part 1/1，**6 个映像**；`boot.wim`：`0x10D00`，2 个映像 | 确认常规（非 solid）WIM；`WIMCreateFile(flags=0)` 对当前官方 WIM 适用 |
| 遍历路径/文件名 | 最长相对路径 **147** 字符（目标 `X:\` + 相对 = **150**）；无 FAT32 非法名（`<>:"/\|?*`、尾点/尾空格、保留设备名）；唯一 >4GiB 文件是 `sources/install.wim` | 确认拷贝/长路径/FAT32 名称/4GB 检查 |
| 查询本机 `wimgapi.dll` 导出 | `C:\Windows\System32\wimgapi.dll`（10.0.19041.4522）导出 `WIMCreateFile`、`WIMSetTemporaryPath`、`WIMSplitFile`、`WIMCloseHandle`、`WIMGetImageInformation`、`WIMGetAttributes`、`WIMRegisterMessageCallback` 均为 True | 确认动态加载的 5 个函数在 Win10 上存在 |
| 只读设备号查询（`CreateFile(access=0)` + `IOCTL_STORAGE_GET_DEVICE_NUMBER`） | `\\.\C:` → type=7（磁盘）num=0 part=3；`\\.\D:` → type=7 num=0 part=4；`\\.\CDROM0..7` 打不开（err=2，本机无光驱） | 确认卷句柄可用该 IOCTL；**CD-ROM 设备号匹配未能端到端实测** |
| 未做 | 挂载 ISO、运行 `WIMCreateFile`/`WIMSplitFile`（无本地 ESD/可写测试 WIM，且不写盘）、写 U 盘/VHD、运行 `cargo test`/构建 | 见 §4 需实机验证 |

> 说明：ISO 挂载逻辑本机无法测试（非管理员无法 `AttachVirtualDisk`；且无 CD-ROM 设备）。因此“设备号匹配是否与真实 CD-ROM 卷返回的 `DeviceType/DeviceNumber` 完全一致”列为需实机验证；不过其方法本身有规范与 ReactOS 测试用例支持（见 §2.1）。

### 1.3 检查项覆盖矩阵

| 任务要求核查点 | 结论 | 详见 |
|---|---|---|
| `virtdisk` ISO 只读挂载参数 | 参数正确（ISO 类型、MS 厂商、`ATTACH_RO|GET_INFO`、`READ_ONLY`、不设永久生命周期） | §2.1 |
| 设备匹配 | 方法正确（`GetVirtualDiskPhysicalPath` → `IOCTL_STORAGE_GET_DEVICE_NUMBER` + `DRIVE_CDROM`）；本机未端到端验证 | §2.1、§4 |
| 盘符等待/释放 | 30s 轮询可用；`DetachVirtualDisk` 权限不足（显式调用失败），但 `CloseHandle` 触发隐式自动释放 | §2.1、§3 L-2 |
| ISO 校验（boot.wim/bootmgr/efi/install.*） | 漏查 `sources\boot.wim`、EFI 实际启动文件、`boot\bcd`；`install.swm` 后续分卷未校验 | §3 M-1 |
| 各 Win10/11 版本布局、ARM64/x86 | Win10 22H2 x64 实测；Win11 24H2/25H2/26H2 由外部数据核对；ARM64 布局需实机 | §1.2、§2.10、§4 |
| 文件遍历与拷贝（4MiB 缓冲、sync、取消、进度、容量/FAT32 余量） | 实现正确；路径/名称实测干净；进度无速度；取消在非拷贝阶段有缺口 | §2.3、§3 L-3/L-6 |
| `install.wim` >4GB 拆分 | 参数/命名/大小/事后复检正确；ESD/solid 打开问题；拆分期间取消失效；无完整性校验 | §2.4、§3 M-2/M-4/L-4 |
| `install.esd` / 已有 `install.swm` >4GB | fail-closed 正确；MCT ISO ESD >4GB 被硬拒且文档未说明；有 swm 的 ISO 原样拷贝/各卷≤4GB；未校验分卷完整 | §2.6、§3 M-5/L-4 |
| MBR/GPT 对 UEFI/BIOS 引导文件要求 | MBR 0x0C+active、GPT Basic Data 与 Rufus 一致；EFI 可移动介质启动路径正确；校验不足 | §2.5、§3 M-1/I-1 |
| `bootsect` 调用 | 路径/参数/架构/时机均正确；失败只警告；Reinstall 警告被丢弃 | §2.5、§3 M-7 |
| 已有启动盘检测/应答注入/备份/OEM 合并 | 探测与 FAT 判定正确；备份覆盖 bug；OEM 时序导致 armed 残留；BOM/首行/编码/无备份 | §2.7、§3 H-1/M-3/M-6/M-9 |
| 容量与取消语义 | 容量检查在锁之前；取消在拆分/收尾阶段被吞；8GB 提示过时 | §2.2、§3 M-2/M-5/L-3 |
| worker 边界 | `catch_unwind` + 单次 `finish` + UI 禁切页/禁关窗正确；取消检查点不全 | §2.7、§3 M-2/L-3 |
| 异常/失败后残留状态 | ISO/锁/句柄正确释放；U 盘半成品无回滚；失败后 armed 应答文件仍生效（H-1） | §2.7、§3 H-1 |

---

## 2. 确认无误项

### 2.1 ISO 只读挂载（`src/iso.rs`）

| 检查点 | 代码 | 结论 |
|---|---|---|
| 存储类型/厂商 | `iso.rs:47-50`：`VIRTUAL_STORAGE_TYPE_DEVICE_ISO` + `VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT` | 正确（MS Learn：ISO 需 `VIRTUAL_STORAGE_TYPE_DEVICE_ISO`；ISO 支持自 Win8/Server 2012） |
| 访问掩码 | `iso.rs:61`：`VIRTUAL_DISK_ACCESS_ATTACH_RO | VIRTUAL_DISK_ACCESS_GET_INFO` | 正确：只读挂载用 `ATTACH_RO`；`GetVirtualDiskPhysicalPath` 需要 `GET_INFO` |
| 打开参数 | `iso.rs:52-54`：`OPEN_VIRTUAL_DISK_PARAMETERS.Version = 1`，`RWDepth = 1`，`OPEN_VIRTUAL_DISK_FLAG_NONE` | 正确（ISO 忽略 RWDepth；没有异常的读写打开） |
| 挂载参数 | `iso.rs:71-75`：`ATTACH_VIRTUAL_DISK_PARAMETERS.Version = 1`；`ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY`；未设 `PERMANENT_LIFETIME` | 正确（Attach 文档要求 Version=1；Flags 合法；未设永久生命周期使关闭句柄时自动 detach） |
| 设备路径 | `iso.rs:83-90`：`GetVirtualDiskPhysicalPath` → `\\.\CDROMn`；再用 `IOCTL_STORAGE_GET_DEVICE_NUMBER` 取 `(DeviceType, DeviceNumber)` | 正确（MS Learn：返回 `\\.\CDROMn` / `\\.\PhysicalDriveN`；`STORAGE_DEVICE_NUMBER` 是同类设备唯一标识） |
| 盘符匹配 | `iso.rs:92-118`：遍历 `GetLogicalDrives`，`GetDriveTypeW == DRIVE_CDROM`，比较 `device_number("\\.\X:") == target`，再 `read_dir(root)` 就绪检查；30s 超时 | 方法正确。ReactOS `StorDeviceNumber` 测试专门对 `DRIVE_CDROM` 盘符调用该 IOCTL，并断言 `DeviceNumber.DeviceType == FileFsDeviceInformation.DeviceType`、`DeviceNumber` 可映射到 `\Device\CdRom<N>`，支持“卷句柄返回相同 CD-ROM 类型/编号”的前提（[测试源码](https://github.com/reactos/reactos/blob/master/modules/rostests/apitests/partmgr/StorDeviceNumber.c)）。本机无光驱，未实测 |
| 释放 | `iso.rs:30-37`：Drop 中 `DetachVirtualDisk(handle,0,0)` 后 `CloseHandle` | 见 §3 L-2：显式 `DetachVirtualDisk` 需要 `VIRTUAL_DISK_ACCESS_DETACH`，当前掩码未包含，故该调用会失败；但因未设 `PERMANENT_LIFETIME`，`CloseHandle` 会触发隐式自动 detach（[DetachVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-detachvirtualdisk)）。**ISO 不会泄漏是文档保证的隐式行为，不是这段显式调用保证的** |
| 错误路径释放 | `iso.rs:80` 之后任意 `return Err`（含 30s 超时）都会 Drop 同一个 `MountedIso` | 正确：挂载后失败也会关句柄/自动释放 |
| 选择 `virtdisk` 而非自解析 ISO9660 | 本机 ISO 实测：ISO9660 层仅 `README.TXT`，真正内容在 UDF；现代 Windows 11 25H2 ISO 同为 UDF，且 ISO9660 的 32 位 extent 无法表达 ≥4GiB 文件 | 正确且必要（参见 [Burnout layout spike](https://github.com/Stiven-Gjekaj/burnout/blob/main/docs/spike-layout.md) 的同类测量） |
| 错误信息 | `iso.rs:67-79` 只报数字错误码 | 不足：ISO 位于压缩/EFS 卷、SD 原生控制器时 Attach 会失败（Attach 文档明示），错误码 87 对用户无解释；见 §3 L-6 |

**结论**：挂载参数、设备匹配思路、盘符等待、错误路径释放均正确；唯一“纸面 bug”是显式 Detach 缺权限，但当前有隐式兜底（L-2）。端到端（真实 CD-ROM 卷 + 多光驱 + 非管理员/管理员权限、压缩/EFS 卷）需实机验证。

### 2.2 校验与容量顺序（“先预检、后碰盘”）

`run_inner` 的顺序为：挂载 ISO → `validate_windows_iso` →（重装时）`prepare_unattend` → `walk`/统计 → >4GB 检查 → 容量检查 → GPT 的 `efi\boot` 检查 → `usb::verify_target`（含 ISO 不在目标盘、TEMP 不在目标盘）→ `disk::lock_disk`（只读身份核对 → 锁定/卸载卷 → 最终读写句柄二次核对）→ `wipe_edges` → 分区表 → 格式化 → 挂载新分区 → 拷贝/拆分/应答/引导。

- 所有可能失败的**镜像内容类检查**（校验、>4GB、容量、GPT 文件检查、`prepare_unattend` 版本/架构检查）都在 `lock_disk` 之前；因此“ISO 不对/放不下/版本不存在”不会动 U 盘（`writer.rs:153-185`、`286-329`）。
- `verify_target` 在锁定前核对设备身份、ISO 位置、TEMP 位置；`lock_disk` 在最终读写句柄上再次核对（`usb.rs:407-455`、`disk.rs:117-166`）；这部分属于 usb/disk 审计，此处只确认与启动盘流程的衔接顺序正确。
- 容量：`needed = total_bytes + 64 MiB`；`o.disk.size < needed + 2 MiB` 拒绝；格式化后再以 `clusters * spc * sector_size < needed` 复核数据区（`writer.rs:175-182, 211-213`）。64 MiB 余量对 FAT32 元数据（8–16GB 盘通常 < 32 MiB）与拆分头开销足够；`total_bytes` 已含 `install.wim`，拆分后总大小与原始大小接近，余量可覆盖。对 26H2（内容约 9.1GB）16GB 盘足够。
- 本机 ISO：`total_bytes=6,090,980,085`；`needed≈6.158GB`；8GB 盘（名义约 7.4GiB=7.95GB）可通过容量检查；`install.wim` 5.07GB 拆成 2 卷后总大小变化很小。
- 处理顺序 `locked.flush(); locked.refresh(); drop(locked)` 后再 `mount_partition`（`writer.rs:214-226`），避免“句柄未释放导致新分区不可见/写保护”的常见问题；`mount_partition` 等根目录可读才算就绪（`disk.rs:392-424`）。

**结论**：安全顺序与容量计算正确；容量不足会在碰盘前拒绝（除“格式化后数据区不足”这一极窄情形，此时只格式化了 U 盘、未拷贝，错误信息明确）。8GB 提示过时见 M-5。

### 2.3 文件遍历与拷贝（`src/writer.rs`）

- **遍历**：`walk` 递归收集目录与文件；`sources\install.wim` 通过 `is_install_wim`（大小写不敏感、统一反斜杠）识别；其余文件按 `FileEntry` 记录大小（`writer.rs:102-127`、`242-253`）。
- **缓冲/同步**：`COPY_BUF = 4 MiB`；每 128 MiB `sync_data()`；每个文件结束 `sync_all()`（`writer.rs:20-21, 390-415`）。读/写都检查错误，错误信息含源/目标路径。
- **取消**：每个文件开始、以及拷贝循环的每个 4 MiB 块前调用 `check_cancel`（`writer.rs:243-244, 399-400`）；取消粒度约 4 MiB，符合预期；取消时返回“操作已取消，U 盘内容不完整，请重新制作”。
- **进度**：按真实已写字节累计（含跳过 `install.wim` 后先做其他文件、最后拆分的安排）；`report` 显示 `已写 / 总量 · 文件名`；`0.15→0.95` 映射正确；拆分阶段按 `install*.swm` 实际大小估算（`writer.rs:236-259, 417-462`）。**没有速度显示**（B6 要求“进度、速度、取消、失败提示”；速度只在下载阶段有，见 L-6）。
- **路径/名称**：本机 Win10 ISO 最长目标路径 150 字符（<260），无 FAT32 非法名；拷贝用 `fs::create_dir_all` + `OpenOptions`，未加 `\\?\` 前缀；对当前官方 Win10 媒体安全。Win11 26H2 的路径长度本次未实测（见 §4）。
- **目录与文件顺序**：先建所有目录，再拷文件；`walk` 顺序不定但无影响；符号链接/重解析点未特殊处理（官方 Windows 媒体无此类布局；UDF 挂载后的文件由 Windows 呈现为普通文件）。
- **不保留属性/时间戳**：对安装盘无影响（`bootmgr`、`boot\bcd`、`sources\*` 均不需要 hidden/system 属性）。

**结论**：拷贝实现正确、稳健；仅缺速度显示与长路径/未来镜像的实机验证。

### 2.4 `install.wim` 拆分（`src/wim.rs`、`src/writer.rs`）

**API 参数核对**（对照 [WIMCreateFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd851934(v=msdn.10)?view=windows-11)、[WIMSplitFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834958(v=msdn.10)?view=windows-11)、[Split a .wim File into Multiple Parts](https://learn.microsoft.com/en-us/previous-versions/msdn10/dd851951(v=msdn.10))）：

| 项 | RBoot | 文档/参考 | 结论 |
|---|---|---|---|
| 动态加载 | `LoadLibraryExW("wimgapi.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)` | 只用 System32，防 DLL 劫持 | 正确；本机导出 5 个函数均存在 |
| `WIMCreateFile` 签名 | 6 参数，返回 `HANDLE` | `WIMCreateFile(pszWimPath, dwDesiredAccess, dwCreationDisposition, dwFlagsAndAttributes, dwCompressionType, pdwCreationResult)` | 正确 |
| 访问/打开/压缩 | `GENERIC_READ`、`3`（`WIM_OPEN_EXISTING`）、flags `0`、compression `0`（`WIM_COMPRESS_NONE`） | MS 示例同样用 `WIM_GENERIC_READ`+`WIM_OPEN_EXISTING`+flags 0+0（Rufus 亦 `#define WIM_OPEN_EXISTING OPEN_EXISTING` = 3） | 正确（对常规 WIM；ESD/solid 见 M-4） |
| `WIMSetTemporaryPath` | 设到 `std::env::temp_dir()`，返回值忽略 | 可选；`WIMSetTemporaryPath` 存在于本机 wimgapi | 参数合理；返回值未检查（L-4）；`verify_disk` 已检查 TEMP 不在目标盘 |
| `WIMSplitFile` 签名 | `(HANDLE, *const u16, *mut i64, u32)` | `(hWim, pszPartPath, pliPartSize, dwFlags)`；`LARGE_INTEGER*` 与 `i64*` 对齐一致 | 正确 |
| 分卷大小 | `3800 * 1024 * 1024` = 3,984,588,800 B | FAT32 单文件上限 4 GiB−1 = 4,294,967,295 B；DISM 常用 3800 MB | 正确且留 7% 余量 |
| 分卷命名 | 目标 `sources\install.swm`；校验 `install*.swm` | DISM `/Split-Image`：`Install.swm`、`Install2.swm`…；WIMGAPI 默认为“原文件名的变体”（[WIM_MSG_SPLIT](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834959(v=msdn.10)?view=windows-11)）；Windows Setup 识别 `install.swm/install2.swm` | 命名约定与预期一致；需实机确认 WIMGAPI 默认产物确为 `install.swm/install2.swm`（§4） |
| “单文件大于分卷目标” | 文档明示：某分卷可能大于指定值；代码事后遍历所有 `install*.swm`，任一 > `0xFFFFFFFF` 即报错 | [WIMSplitFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834958(v=msdn.10)?view=windows-11) 与 DISM `/Split-Image` 均有该说明 | 代码正确地把“可能超 4GB”转成明确错误；但发生在拷贝之后，U 盘已半成品（L-4） |
| 拆分后校验 | 每个 `install*.swm` ≤ 4GB；`install.swm` 存在 | 无官方“必须校验”要求；但无内容完整性/分卷齐全性校验 | 最低限度正确；完整性见 L-4 |
| 进度 | 轮询 `swm_total` 求和 `install*.swm`；按 `done_before + written.min(f.size)` 映射 | — | 正确；`swm_total` 可能把 ISO 自带 `install*.swm` 计入（极端布局，L-4） |
| 退出/释放 | 无论成败 `close(h)`、`FreeLibrary`；线程 panic 转错误 | — | 正确；wimgapi 进程级崩溃无 SEH（L-4） |
| 本机数据 | `install.wim` 5,070,442,732 B、WIM 0x10D00、6 映像 | 3800MiB 拆分预计 **2 卷**（3.98GB + ~1.09GB），均 < 4GiB | 拆分触发与体积计算正确 |
| 26H2 预估 | 外部实测 `install.wim` 约 8.2GB（ISO 9,112,440,832 B） | 3800MiB 拆分预计 **3 卷**；16GB U 盘可容纳 | 需要实机验证（§4） |

**ESD/已有 SWM 的 4GB 行为（确认部分）**：

- `writer.rs:169-174`：任何 >`0xFFFFFFFF` 且不是 `sources\install.wim` 的文件，在**锁盘前**报错。因此 `install.esd` >4GiB、预分卷 `install.swm` >4GiB、`boot.wim` >4GiB 都会被明确拒绝；语义正确、fail-closed、不碰盘。
- `validate_windows_iso` 接受 `install.swm`；若 ISO 自带各卷 ≤4GiB，则原样拷贝（`is_install_wim` 仅匹配 `install.wim`，不会误拆）；已有启动盘注入不拷贝镜像，因此 `install.esd`/`install.swm` 再大也不受影响。
- 但：`validate_windows_iso` 只查 `install.swm` 存在，不查 `install2.swm...` 是否齐全；若 ISO 自带分卷缺卷，会被当作完整媒体拷贝（L-4）。

### 2.5 分区表与引导文件（MBR/GPT/UEFI/BIOS/`bootsect`）

**MBR（`disk.rs:224-242`）**：单分区，起始 1 MiB 对齐；类型 `0x0C`（FAT32 LBA）；活动标志 `0x80`；随机 4 字节磁盘签名；`0x55AA`。`bootsect /nt60 /force /mbr` 写 NT6 引导码与 MBR 引导码；`/mbr` 文档明确“不改变分区表”；活动分区 + `bootmgr` + `boot\bcd` 满足 BIOS 链。`bootsect /nt60` 适用于 Win8+ 的 Bootmgr 代码，本机 ISO 的 `bootsect.exe` 为 x64，与 x64 主机匹配。
- 与 Rufus 对照：Rufus 对 MBR 主分区同样用 `0x0c`（FAT32）并置 `BootIndicator`（active）；RBoot 一致。

**GPT（`disk.rs:243-313`）**：保护性 MBR（`0xEE`）、主/备 GPT 头与 128 项表、CRC32、备份表在末端、分区起始 1 MiB 对齐、类型为 **Microsoft Basic Data**（`EBD0A0A2-...`）；无 MSR/ESP 分区。UEFI 固件对**可移动介质**的启动规则是按 `FilePath` 的默认名 `\EFI\BOOT\BOOT{machine}.EFI` 查找（UEFI 2.8 §3.5.1.1 / 2.11 §13.3.4.1；如 [UEFI 2.8 PDF](https://uefi.org/sites/default/files/resources/UEFI_Spec_2_8_C_Jan_2021.pdf)、[UEFI 2.11 PDF](https://uefi.org/sites/default/files/resources/UEFI_Spec_Final_2.11.pdf)），并不要求可移动介质上的分区类型 GUID 必须是 ESP。**Rufus 当前 master 的 Windows ISO GPT 布局同样把主分区建为 `Main Data Partition`（`PARTITION_MICROSOFT_DATA`），仅 ISO→ESP 小镜像模式用 `PARTITION_GENERIC_ESP`**（[rufus/src/drive.c](https://raw.githubusercontent.com/pbatard/rufus/master/src/drive.c)；另见 [Rufus #2753](https://github.com/pbatard/rufus/issues/2753)）。因此 RBoot 的 GPT Basic Data 与主流参考实现一致；但个别固件可能只认 ESP 类型，**列为需实机验证（I-1）**。
- GPT 的 `part_end`、`count` 在 >2TiB 盘上被 `u32::MAX` 截断（`disk.rs:252-253`），只使用前 2TiB；对启动盘无影响（L-4/Info）。

**引导文件要求**：
- 官方 Win10 22H2 x64 实测：`bootmgr`、`bootmgr.efi`、`boot\bcd`、`boot\bootsect.exe`、`efi\boot\bootx64.efi`、`sources\boot.wim`、`sources\install.wim` 全部存在（§1.2）。Win11 24H2/25H2/26H2 公开布局同样含这些项（`bootmgr`、`efi\boot\bootx64.efi`、`sources\boot.wim`、`sources\install.wim`）；ARM64 媒体为 `efi\boot\bootaa64.efi`（x64/ARM64 布局差异见 §4）。
- GPT 方案只要求/校验 `efi\boot` 目录存在（`writer.rs:183-185`）；MBR 方案在 `legacy_bios=true` 时依赖 `boot\bootsect.exe`（缺失只警告）以及 `bootmgr`/`boot\bcd`（**不校验**）。对应问题见 M-1。

**`bootsect` 调用（`writer.rs:465-482`）**：
- 路径 `iso_root\boot\bootsect.exe`（官方媒体实际位置）；参数 `/nt60 <X:> /force /mbr`；`CREATE_NO_WINDOW`；退出码非 0 才报错；错误把 stdout 当详情（stderr 被忽略，L-4）。
- 时机：在拷贝完成后、`flush_volume` 前，此时 RBoot 已释放卷/物理盘句柄（`drop(locked)`），`/force` 用于在卷被其他程序占用时强制卸载。`/force` 的副作用是“使该卷上所有已打开句柄失效”；此处拷贝句柄均已关闭，因此安全。
- 失败处理：仅追加 warning，任务仍成功；UEFI 启动不受影响（若 `legacy_bios` 只是“同时支持 BIOS”）；这对“MBR + 勾选 Legacy”的用户意味着可能没有 BIOS 启动能力（M-7 指出 Reinstall 连警告都不显示）。
- MBR 的 active + `0x0C` + bootsect `/mbr` + `bootmgr`/`boot\bcd` 组合正确；GPT 不调用 bootsect（正确，BIOS 不能从 GPT 启动）。

### 2.6 已有启动盘：探测、注入、备份基础、OEM

- **探测**（`writer.rs:509-541`）：按 `disk.letters` 逐个找 `sources\boot.wim`；再 `validate_windows_iso`（bootmgr/efi + install.wim/esd/swm）；`uefi_boot` 要求卷文件系统以 `FAT` 开头且有 `bootx64/bootaa64/bootia32.efi`（`writer.rs:529-532`）——**这个判断本身是对的**（UEFI 固件按标准只读 FAT；NTFS/exFAT 需 shim）；`has_old_unattend`；读取映像列表（`install.wim`/`install.esd`/`install.swm` 首个存在者）。Ventoy 类无 `sources\boot.wim` 的盘被明确拒绝，说明合理。
- **注入前置检查**（`writer.rs:558-574`）：`verify_target` 核对同一 U 盘、非系统盘/程序盘；要求盘符仍在目标盘上；`validate_windows_iso`；EFI 文件缺失只加 warning；`prepare_unattend` 解析架构/版本/语言。
- **备份基础**（`writer.rs:577-583`）：首次注入会把旧 `autounattend.xml` 改名为 `autounattend.xml.rboot-bak`（不覆盖原文件内容）；第二次注入会覆盖该备份（M-3）；失败不回滚（H-1）。
- **应答/守卫写入**（`writer.rs:331-346`）：`autounattend.xml`、`rboot\guard.cmd`、移除 `fired.flag`、写入 `armed.flag`；每次写入都重新上膛，符合“一次性令牌”设计。`guard.cmd` 缺失时按设计 fail-safe（README:25）。
- **OEM 路径**（`unattend.rs:535-537`）：`sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd` 与 `sources\$OEM$\$$\blank.ico`；`$$` 映射 `%WINDIR%`，与 MS“Add a Custom Script to Windows Setup”的 `%WINDIR%\Setup\Scripts\SetupComplete.cmd` 一致（[MS Learn](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh825167(v=win.10))）。
- **OEM 合并基础**（`unattend.rs:588-623`）：先去除旧的 `RBOOT-BEGIN..RBOOT-END` 块，再把新块放在最前（避免用户脚本里的 `exit` 提前退出）；带用户脚本时保持内容；关闭选项时移除块；测试 `setup_complete_merge_is_idempotent_and_preserves_user_script` 覆盖了普通场景。**但编码/BOM/首行/备份有缺陷，见 M-9。**
- **`blank.ico`**：仅清理内容等于自己生成物的文件（`writer.rs:384-386`），不会误删用户图标；正确。
- **`write_oem_tweaks` 仅在 `unattend` 存在时调用**（重装流程）；启动盘页不写 `$OEM$`/应答文件；正确。

### 2.7 取消与 worker 边界（基础）

- `app.start_job` 在独立线程 `rboot-worker` 中运行，用 `catch_unwind` 捕获 panic 并 `finish(Err("内部错误：任务异常终止..."))`；避免 UI 永久卡在“正在执行”（`app.rs:400-420`）。
- `writer::run` / `pipeline::run` 都会且只会 `finish` 一次；`pipeline` 在调用 `writer::run` 前检查取消；`writer::run` 正常/错误路径都 `finish`（`writer.rs:142-148`、`pipeline.rs:34-58`）。
- UI：任务期间禁止切页、禁止关闭窗口、禁止重扫磁盘/改选设备（`app.rs:280-297, 335-373, 378-398`）；`render_progress_panel` 持续显示阶段/百分比/最近日志/取消按钮（`common.rs:388-439`）。
- `check_cancel` 覆盖：挂载/校验/遍历后、锁盘后、格式化后、每个文件与每 4 MiB、拆分前的循环检查（拆分本身不检查）；**未覆盖**：拆分结束后的尾段、`write_unattend`、`bootsect`、`flush_volume`、`set("完成")`（M-2/L-3）。
- 失败路径：分区表/格式化/拷贝/拆分/应答/引导任一步失败均返回 Err；`LockedDisk`/`MountedIso` 通过 Drop 释放；`check_cancel` 在格式化后返回 Err 时 U 盘已格式化（README/关闭提示已说明“格式化与拆分不可取消”）；其他错误信息多数未明确提示“U 盘可能已半成品”（L-3/L-6）。

### 2.8 已有 `install.swm` / `install.esd` / MCT 介质行为小结

| 输入 | 启动盘页（新建） | 已有盘注入 | 结论 |
|---|---|---|---|
| 常规 ISO（`install.wim` ≤4GiB） | 原样拷贝 | 不拷贝 | 正确 |
| 常规 ISO（`install.wim` >4GiB；如 Win10 22H2 5.07GB、Win11 25H2 7.58GB、26H2 ~8.2GB） | 拆分 `install.swm...`（3800MiB） | 不拷贝 | 正确（常规 WIM；solid 见 M-4） |
| ISO 自带 `install.swm`（各卷 ≤4GiB） | 原样拷贝（不拆） | 不拷贝 | 正确；未校验分卷齐全（L-4） |
| ISO 自带 `install.esd` ≤4GiB（如 Win10 MCT ISO 4.16GB） | 原样拷贝 | 不拷贝 | 正确；`list_images` 因 flags 失败 → 回退通用密钥（M-4） |
| ISO 自带 `install.esd` >4GiB（Win11 MCT ISO 约 4.4–5.1GB） | **锁盘前拒绝**（M-5） | 不拷贝（不受影响） | fail-closed，但官方 MCT ISO 不可用、文档未说明 |
| 已有 MCT/Rufus FAT32 U 盘（`install.swm`+`install2.swm`） | — | 探测/注入；`list_images(install.swm)` 需实机验证（§4） | 大概率可用；失败也有通用密钥兜底 |
| 已有 NTFS/exFAT U 盘（Rufus NTFS、UEFI:NTFS 数据分区） | — | 注入可成功；自动重启引导失败（M-6） | 需按 M-6 修复 |

### 2.9 其他确认

- 在线下载（`pipeline.rs` 的 `Source::Online`、`prepare_iso`）的架构映射与产品表已由 `04-download.md` 实测确认：`DownloadType` 0=x86、1=x64、2=ARM64；2026-12-15 的 3813/3816 = Win11 26H2 x64/ARM64，2618 = Win10 22H2 x86/x64。**注意 26H2 x64 ISO 实测 `Content-Length=9,112,440,832`（约 8.49GiB）**，与本报告的容量提示相关（M-5）。
- `Source::Online` 的 `arch` 选择在 `pipeline.rs:71-75` 失败时回退 `links.first()`；架构映射正确的前提下属于“静默错架构”风险（L-5）。
- 进度/日志/`logging::save_job_log` 在 UI tick 中保存；失败时 `run` 会写“失败：{e}”到日志；完整错误可在日志目录查看（但底部 banner 截断，见 L-6）。
- `app.rs` 默认 `scheme=Gpt`、`legacy_bios` 默认勾选、`label` 默认 `WINDOWS_USB` 并经 `sanitize_label` 处理；MBR 方案下 `legacy_bios` 才生效（`boot.rs:204`）。

---

## 3. 问题清单

### 3.1 总表

| 编号 | 级别 | 置信度 | 性质 | 位置（file:line） | 一句话 |
|---|---|---|---|---|---|
| H-1 | **High** | 高 | 确认 bug（安全性） | `src/writer.rs:331-346, 554-588` | 应答/守卫/armed 先写，OEM 检查最后；OEM 合并失败后任务报错，但 U 盘仍处于 armed 状态，之后从该盘引导会清盘 |
| M-1 | Medium | 高 | 确认 bug + 校验缺口 | `src/writer.rs:130-140, 183-185, 566` | 不校验 `sources\boot.wim`；GPT 只查 `efi\boot` 目录；MBR/legacy 不查 `bootmgr`/`boot\bcd`；`install.swm` 后续卷不查 |
| M-2 | Medium | 高 | 确认 bug（取消语义） | `src/writer.rs:254-282, 420-431` | 拆分阶段结束后无 `check_cancel`，取消被吞，最终“制作完成” |
| M-3 | Medium | 高 | 确认 bug（备份） | `src/writer.rs:577-583` | 第二次注入删除最初的 `autounattend.xml.rboot-bak`，用户原始应答文件永久丢失 |
| M-4 | Medium | 中高 | 确认 bug（兼容性；需实机） | `src/wim.rs:58, 130`；`src/writer.rs:300-326` | `WIMCreateFile` flags=0 打不开 ESD/solid WIM；ESD 版本列表/预检失效；solid `install.wim` 无法拆分 |
| M-5 | Medium | 高 | 功能/文档缺口 | `src/writer.rs:169-174`；`README.md:22, 47-48`；`src/app/common.rs:73` | 官方 Win11 MCT ISO（`install.esd` >4GiB）被拒绝且未说明；8GB 容量提示对 26H2（9.11GB）过时 |
| M-6 | Medium | 高 | 确认 bug（自动引导） | `src/writer.rs:529-532, 566-571`；`src/app/reinstall.rs:655-717, 902-915`；`src/reboot.rs:162-190`；`src/app.rs:313-322` | 已有 NTFS/exFAT 启动盘在 UEFI 主机仍被承诺“全自动重装”，BootNext 指向非 FAT 分区；与 06 M-1 同源 |
| M-7 | Medium | 高 | 确认 bug（信息丢失） | `src/app.rs:313-323`；`src/writer.rs:270-277, 568-571` | Reinstall 完全丢弃 `Finished.warnings`（如 Legacy BIOS 的 `bootsect` 失败、无 UEFI 启动文件） |
| M-8 | Low | 高 | 需求不符/UX | `src/app.rs:126-129, 167`；`src/app/boot.rs:188-207`；`docs/REQUIREMENTS.md:73` | 启动盘页在 Legacy BIOS 主机默认 GPT；“Legacy BIOS 自动回落 MBR”只在重装页实现 |
| M-9 | Low | 高 | 确认 bug + 风险 | `src/unattend.rs:588-623`；`src/writer.rs:350-363` | OEM 合并：UTF-8 BOM 残留中段；`@echo off & ...` 首行整行被替换导致用户命令丢失；非 UTF-8 直接中止；`SetupComplete.cmd` 原地重写无备份 |
| L-1 | Low | 中高 | 风险/需实机 | `src/writer.rs:286-299, 183-185`；`src/diskinfo.rs:296-305`；`src/reboot.rs:150-190` | 架构/固件组合校验不足（x86-on-x64 UEFI、ARM64 主机模拟、ARM64 ISO 的 bootsect、GPT 只查目录）；与 06 M-5/L-7 重叠 |
| L-2 | Low | 高 | 健壮性 | `src/iso.rs:30-37, 61` | 显式 `DetachVirtualDisk` 缺 `VIRTUAL_DISK_ACCESS_DETACH`，该调用必失败；当前靠 `CloseHandle` 隐式 detach |
| L-3 | Low | 高 | 确认/UX | `src/writer.rs:261-282, 467-488`；`src/app/common.rs:430-436`；`src/app.rs:285-297` | 拆分/格式化之外的尾段取消被忽略或延迟；取消按钮全程可用；错误信息不提示半成品状态 |
| L-4 | Low | 中高 | 风险/边界 | `src/wim.rs:56-65`；`src/writer.rs:434-446`；`src/pipeline.rs:68-93`（旁）；`src/writer.rs:566` | 无 `TotalParts==1` 预检、无拆分产物完整性校验、`WIMSetTemporaryPath` 返回值忽略、空映像列表硬报错、`inject` 不复查 boot.wim、SWM 后续卷不校验等 |
| L-5 | Low | 高 | 确认 bug（边缘） | `src/pipeline.rs:71-75` | 在线下载找不到所选架构时静默回退 `links.first()`，可能写入错架构 ISO |
| L-6 | Low | 高 | UX/健壮性 | `src/app/common.rs:354-367`；`src/writer.rs:238-241, 479-480, 484-488`；`src/iso.rs:67-79, 92-118` | 长错误被 36px 横幅截断；拷贝无速度；`bootsect` 忽略 stderr；`flush_volume` 失败被忽略；ISO 错误码无解释；30s 盘符等待无手动挂载兜底 |
| I-1 | Info | 中高 | 需实机确认 | `src/disk.rs:272-275` | GPT 主分区为 Microsoft Basic Data（非 ESP）；与 Rufus 当前 Windows ISO 布局一致；个别固件可能要求 ESP 类型 |
| I-2 | Info | 高 | 文档漂移 | `README.md:22, 47-48, 109-112`；`docs/REQUIREMENTS.md:73` | 文档/对照表与实现不一致（版本预检、ESD、8GB、Legacy 回退、速度、取消） |

### 3.2 详细说明

#### H-1 失败后 U 盘仍 armed：OEM 合并失败会让“制作失败”的 U 盘在下次引导时清盘

- **级别**：High（后果是清空目标系统盘；需“失败后仍从该 U 盘引导”这一附加条件）
- **置信度**：高（代码顺序确定；“会清盘”的链路已在 06 报告与守卫设计中验证；本次未实机执行清盘）
- **性质**：确认 bug（安全边界/失败原子性）
- **代码位置**：`src/writer.rs:331-346`（`write_unattend` 顺序：`autounattend.xml` → `rboot\guard.cmd` → 移除 `fired.flag` → `rboot\armed.flag` → `write_oem_tweaks`）；`src/writer.rs:350-363`（OEM 读取失败返回 Err）；`src/writer.rs:558-588`（`inject_inner` 备份旧应答后调用 `write_unattend`，Err 直接返回）；`src/writer.rs:261-265`（新建流程同样在拷贝后调用 `write_unattend`）
- **问题**：
  - `write_unattend` 先写完整触发链（应答文件 + 守卫 + armed），最后才做 `$OEM$` 合并。`write_oem_tweaks` 在以下情况会返回 Err：已有 `SetupComplete.cmd` 不是 UTF-8/ASCII（GBK/ANSI/UTF-16，`writer.rs:354-357`）；已有文件含 `RBOOT-BEGIN` 但无 `RBOOT-END`（`357-359`）；`create_dir_all`/`write` 失败（磁盘满、只读、权限、`$OEM$` 路径冲突）；读取错误被当成“文件不存在”后写入失败等。
  - 此时 `inject_run`/`writer::run` 返回 Err，UI 显示“制作失败”，`re.ready` 为空；但 `autounattend.xml`、`guard.cmd`、`armed.flag` 已经写在 U 盘上（注入路径下旧的 `autounattend.xml` 已被改名为 `.rboot-bak`）。用户很可能认为“失败=没改动”，拔出/重试；若随后**在同一台机器上**选择从该 U 盘引导（或 U 盘仍在启动顺序中），Windows Setup 会读取 `autounattend.xml`，`guard.cmd` 核对目标 Disk ID 匹配后执行清盘；若换到另一台机器/Disk ID 不匹配，守卫会安全中止（但仍已 armed，用户若把 U 盘插回原机器引导仍会触发）。
  - 因为 `inject_run` 是“不清除 U 盘、只注入”的路径，用户对“注入失败仍可能清盘”的预期更弱；这是本流程最需要优先修复的安全问题。
  - 触发概率中等偏低（需要已有非 UTF-8 的 `SetupComplete.cmd` 或写盘错误），但中文环境下旧脚本为 ANSI/GBK 并不罕见；后果为整盘清空。
- **影响**：目标系统盘可能被清空；用户对“失败”的认知与 U 盘实际状态相反；原 `autounattend.xml` 被改名/新文件生效；即使不引导，U 盘也处于 armed 状态（与 06 M-4 的“取消后仍 armed”相互呼应）。
- **证据**：
  - 代码顺序见上；`write_oem_tweaks` 拒绝非 UTF-8 的错误文本明确写着“已中止”，但中止发生在写入应答文件之后（`writer.rs:354-363`）。
  - `SetupComplete.cmd` 的媒体路径与执行机制：[MS Learn "Add a Custom Script to Windows Setup"](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh825167(v=win.10))；`autounattend.xml` + `windowsPE` 的 `RunSynchronous` 守卫会先于 `DiskConfiguration` 执行（`unattend.rs:407-462`、`715-800`）。
  - 06 报告 M-4 已确认“U 盘 armed 后取消清 NVRAM 不会撤销 `armed.flag`”；H-1 是另一种“UI 报失败但 armed 仍有效”的路径。
- **修复建议**：
  1. **事务化写入**：先把 `autounattend.xml`、`guard.cmd`、`SetupComplete.cmd` 合并结果、`blank.ico` 全部在内存中生成/校验；再按“守卫 → OEM → armed → 最后 `autounattend.xml`”的顺序写；任何一步失败则删除已写的 `autounattend.xml`/`armed.flag`/`guard.cmd`（或恢复 `.rboot-bak`），并明确告知用户“U 盘未上膛/已回滚”。
  2. **把 OEM 校验提前到一切写入之前**（至少提前到 `write_unattend` 开头、备份旧文件之前）；`write_oem_tweaks` 不应在 armed 之后执行。
  3. 失败时 UI/日志明确显示“U 盘上是否有 `rboot\armed.flag`”，并提供“一键清除应答文件/恢复备份”操作；`inject_inner` 失败时尝试恢复旧 `autounattend.xml`。
  4. 为“OEM 失败/写盘失败/中途杀进程”增加测试：失败后 U 盘应无 `autounattend.xml` 或至少无 `armed.flag`。

#### M-1 `validate_windows_iso` 校验缺口：boot.wim / EFI 实际文件 / bootmgr+BCD / SWM 分卷

- **级别**：Medium（不直接损坏数据；但会“制作完成”一个不可启动的盘，且是唯一的内容校验关口）
- **置信度**：高（官方布局与本机实测均显示 `boot.wim`、`boot\bcd`、`efi\boot\bootx64.efi` 是实际启动所需文件；`validate_windows_iso` 确实不检查它们）
- **性质**：确认 bug（false accept）+ 校验缺口
- **代码位置**：`src/writer.rs:130-140`（`validate_windows_iso`）；`src/writer.rs:183-185`（GPT 只查 `efi\boot` 目录）；`src/writer.rs:169-174`（>4GB 检查但非引导完整性）；`src/writer.rs:566`（`inject_inner` 只调用弱校验）；`src/writer.rs:519-526`（`probe_existing_usb` 额外检查了 `sources\boot.wim`，与新建路径不一致）
- **问题**：
  - 只检查 `sources` 存在、`bootmgr || efi` 存在、`install.wim || install.esd || install.swm` 存在。
  - **不检查 `sources\boot.wim`**：Windows Setup 的 Windows PE/安装程序在 `boot.wim` 中（本机 ISO 744MB；MS 文档亦以 `sources\boot.wim` 作为 Setup 映像）。缺失时 `bootmgr`/EFI 可启动但加载不到 WinPE，安装无法进行/启动失败。
  - `has("efi")` 只要求存在名为 `efi` 的文件或目录；GPT 方案只查 `efi\boot` 目录存在，不要求 `bootx64.efi` / `bootaa64.efi` / `bootia32.efi`；也不检查 `efi\microsoft\boot\bcd`。
  - MBR + `legacy_bios=true` 时，不要求 `bootmgr`、`boot\bcd`；若镜像只有 `efi`（如 UEFI-only 媒体/自制镜像），校验通过；`bootsect` 可能成功执行（若镜像带 `boot\bootsect.exe`）却没有 `bootmgr`，BIOS 启动静默失败；若 `bootsect` 缺失只给 warning，任务仍成功。
  - 接受 `install.swm` 但只查 `install.swm` 存在，不检查 `install2.swm...` 是否齐全；Windows Setup 无法从缺卷的 SWM 集安装。
  - `inject_inner` 仅调用 `validate_windows_iso`（`writer.rs:566`），没有像 `probe_existing_usb` 那样检查 `sources\boot.wim`；若探测后 USB 内容变化（或直接走注入接口），可能把应答文件注入到不可启动的盘。
- **影响**：
  - 对不完整/损坏/自制镜像：制作流程走完并报告“制作完成”，用户到真机启动才发现失败；响应中“UEFI/Legacy 启动”承诺落空。
  - 对 MBR+Legacy 用户：可能得到只有 UEFI 能力（或完全不可启动）的盘，且（在 Reinstall 中）连警告都看不到（M-7）。
  - 对 SWM 介质：缺卷时 Setup 失败；不会误写数据。
  - 对官方完整 Win10/11 ISO：不会触发（本机 Win10 实测具备全部文件；Win11 24H2/25H2/26H2 公开布局亦含 `bootmgr`/`efi\boot\BOOTX64.EFI`/`sources\boot.wim`/`sources\install.wim`）；因此实际触发概率为“损坏镜像/自制镜像/MCT 或 UUP 异常产物”，但校验器应 fail-closed。
- **证据**：
  - 本机 Win10 22H2 ISO：`boot/boot.wim` 744,403,287、`boot/bcd` 16,384、`efi/boot/bootx64.efi` 1,588,056、`bootmgr` 413,738（§1.2 实测）；MS 文档 `sources\boot.wim` 为 Windows Setup 映像（[Add languages to Windows Setup](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/add-multilingual-support-to-windows-setup?view=windows-11)、[Update Windows installation media with Dynamic Update](https://learn.microsoft.com/en-us/windows/deployment/update/media-dynamic-update)）。
  - UEFI 可移动介质默认启动路径为 `\EFI\BOOT\BOOT{machine}.EFI`（UEFI 2.8 §3.5.1.1 / 2.11 §13.3.4.1）；BIOS 链需要 `bootmgr` + `boot\bcd`，UEFI 链需要 `efi\microsoft\boot\bcd`；本机 ISO 实测前两者存在，UEFI 的 `bcd` 未在本次脚本输出中单列（按官方布局应在 `efi\microsoft\boot\bcd`，需实机/挂载复核）。
  - `validate_windows_iso` / GPT 检查的代码见上；`probe_existing_usb` 的 `sources\boot.wim` 检查（`writer.rs:519-521`）形成不一致。
- **修复建议**：
  1. `validate_windows_iso` 至少要求：`sources\boot.wim`、`sources\install.wim|install.esd|install.swm`；`install.swm` 时检查后续编号卷（或至少 `install2.swm` 存在性/对分卷头 `TotalParts` 的校验）。
  2. 按方案/目标做引导文件校验：GPT/UEFI 要求 `efi\boot\` 下与架构匹配的 `bootx64.efi`/`bootaa64.efi`/`bootia32.efi`（并检查 `efi\microsoft\boot\bcd`）；`legacy_bios=true` 要求 `bootmgr` + `boot\bcd`（`bootsect.exe` 缺失可在预检阶段就警告/拒绝）；可给出“此镜像仅支持 UEFI/仅支持 BIOS”的明确提示。
  3. `inject_inner` 复用 `probe_existing_usb` 的完整检查（至少 `sources\boot.wim` + 方案对应引导文件），避免 TOCTOU。
  4. 增加校验器单测：缺 boot.wim、缺 bootx64、缺 bootmgr/bcd、缺 install2.swm、`efi` 仅文件等用例。

#### M-2 `install.wim` 拆分期间取消被吞，最终仍“制作完成”

- **级别**：Medium（用户明确取消，却得到成功结果；U 盘实际被写完整/半成品；不直接清系统盘）
- **置信度**：高（代码路径确定；本次未实机点击）
- **性质**：确认 bug（取消语义）
- **代码位置**：`src/writer.rs:254-259`（拆分调用与之后仅 `report`）、`src/writer.rs:261-282`（之后无 `check_cancel`，直接 `set("完成",1.0)` 并返回 Ok）；`src/writer.rs:420-431`（拆分线程不可取消，符合 README:112）；`src/app/common.rs:430-436`（取消按钮始终可点并写 `cancel`/日志“正在取消…”）；`src/app.rs:288-292`（关闭提示称“格式化与 install.wim 拆分阶段无法取消”）
- **问题**：
  - 拆分 5–8GB 的 `install.wim` 可能需要数十秒到数分钟；期间 UI 仍显示“取消”按钮。用户点击后 `cancel=true`、日志“正在取消…”，但 `split_wim` 不检查取消；拆分结束后 `run_inner` 不再 `check_cancel`，继续 `write_unattend`/`write_bios_boot`/`flush_volume`，最后 `set("完成",1.0)` 返回 `Ok`，UI 显示“制作完成”。
  - 同类尾段取消缺口：`write_unattend`、`write_bios_boot`、`flush_volume` 之间无 `check_cancel`；在 `bootsect`/`flush` 期间取消也会被忽略并成功。格式化阶段有 `check_cancel`（`writer.rs:217`），会正确返回 Err。
  - 用户可能在看到“正在取消…”后立即拔盘/关机，而程序最后一次写入尚未完成，结果不确定；或看到成功但不再信任。
  - 与 README “install.wim 拆分阶段不可取消”并不矛盾的是“拆分本身不可打断”；但**拆分结束后应尊重已经发出的取消**，或 UI 在不可取消阶段禁用取消按钮并明确显示“此阶段不可取消（完成后生效）”。
- **影响**：误导性的成功结果；半成品/未完成的 U 盘；用户对取消语义失去信任；与 `try_close` 的提示不一致。
- **证据**：代码顺序见上；README:112 与 `app.rs:288-292` 的“不可取消”说明；`common.rs:430-436` 取消按钮没有禁用条件。
- **修复建议**：
  1. `split_wim` 返回后立即 `check_cancel(sh)?`；`set("完成")` 前再检查一次；`write_unattend`/`write_bios_boot` 前后各检查一次（`bootsect` 本身不可中断，可在其完成后检查）。
  2. 在不可取消阶段（格式化、拆分、`bootsect`）把取消按钮置灰并显示“此步骤不可取消”；或允许点击但改为“将在当前步骤结束后取消”，并在完成后返回 Err（附带“U 盘可能需要重新制作”）。
  3. 统一 `try_close`、README、进度面板的文案。

#### M-3 二次注入覆盖最初的 `autounattend.xml.rboot-bak`

- **级别**：Medium（用户原始文件丢失；不涉及系统盘）
- **置信度**：高（代码路径确定）
- **性质**：确认 bug（备份语义）
- **代码位置**：`src/writer.rs:577-583`（`if old.exists() { let bak=...; let _=remove_file(&bak); rename(old,bak) }`）；`src/app/reinstall.rs:565`、`805-806`（UI 承诺“原有的 autounattend.xml 会备份为 .rboot-bak”）；`src/writer.rs:533`（`has_old_unattend` 只判断存在）
- **问题**：
  - 第一次注入（盘上原本有用户的 `autounattend.xml`）：旧文件 → `autounattend.xml.rboot-bak`；写入 RBoot 的新文件。
  - 第二次注入（盘上现在是 RBoot 的 `autounattend.xml`，`.rboot-bak` 是用户原始文件）：代码先 `remove_file(".rboot-bak")`（**删除用户原始备份**），再把 RBoot 的旧文件改名为 `.rboot-bak`，写入新文件。用户最初的应答文件永久丢失。
  - `has_old_unattend`/UI 提示不区分“用户原文件”与“RBoot 上次写入的文件”；每次注入都重复覆盖。
  - 删除备份后若 `rename` 失败，原始备份已被删而旧文件仍在；错误信息只提“无法备份”，不回滚。
- **影响**：用户自定义 `autounattend.xml`（可能包含其离线部署配置）丢失；与 UI/README 的备份承诺不符；多次重试时每次都会丢失上一份。
- **证据**：代码见上；UI 文案见 `reinstall.rs:565`、`805-806`；README:28 仅称“原有的 autounattend.xml 会备份为 .rboot-bak”，未说明二次注入行为。
- **修复建议**：
  1. 仅当 `autounattend.xml.rboot-bak` 不存在时才创建备份；或使用时间戳/递增后缀（`.rboot-bak`, `.rboot-bak.1`…）保留所有历史。
  2. 识别 RBoot 生成的 `autounattend.xml`（文件头注释/标记）：若旧文件是 RBoot 生成的，不覆盖已有 `.rboot-bak`；若不存在备份则可保留一份 `.rboot-bak`。
  3. 先复制到临时名再原子替换，失败时保留旧文件；失败时给出备份路径。

#### M-4 `WIMGAPI` flags=0 打不开 ESD/solid WIM：版本列表/预检失效，solid `install.wim` 无法拆分

- **级别**：Medium（ESD：版本预检/版本列表退化，有通用密钥兜底；solid `install.wim`：拆分直接失败；当前官方常规 WIM 不受影响）
- **置信度**：中高（ESD 需未文档化 `0x20000000` 有 Rufus 提交 + MS Q&A + StackOverflow 三方证据；本机无法实测 WIMGAPI 打开 ESD；solid `install.wim` 的普遍性需实机/后续版本确认）
- **性质**：确认 bug（API 使用不完整）+ 兼容性风险
- **代码位置**：`src/wim.rs:58`（`WIMCreateFile(..., 0, 0, ...)`，flags=0）；`src/wim.rs:130`（`list_images` 同样 flags=0）；`src/wim.rs:67-70`（拆分错误路径）；`src/writer.rs:300-326`（`prepare_unattend` 在 `list_images` Err 时回退、在 Ok(空) 时报错）；`src/writer.rs:535`（`probe_existing_usb` 读版本列表）
- **问题**：
  - WIMGAPI 打开 ESD（solid/LZMS）或 solid 压缩 WIM 时，若 `dwFlagsAndAttributes=0`，会返回 `ERROR_BAD_FORMAT`（0x8007000B，`An attempt was made to load a program with an incorrect format`）；必须传入未文档化标志 `0x20000000`。Rufus 提交 `521034d` 明确记录（`WIM_UNDOCUMENTED_BULLSHIT 0x20000000`、`SPECIAL_WIM_VERSION 0x000E0000`，用于“newer install.wim + install.esd”）；Microsoft Q&A 499145 的回答同样指出需 `0x20000000u`；StackOverflow 79283638 报告 WIMCreateFile 对 ESD 返回 `ERROR_BAD_FORMAT`。
  - **ESD 后果**：`list_images(install.esd)` 失败 → `prepare_unattend` 走 `Err` 分支，仅日志“无法读取映像列表，将仅依靠通用密钥选择版本”，`image_index`/`image_language` 为空，`generate()` 不写 `<InstallFrom>`/`<UILanguage>`；`probe_existing_usb` 的 `images` 为空，UI 显示“无法读取安装映像的版本列表”。若所选版本不在该 ESD 中，`generate()` 不会在碰盘前报错——与 README:22 的“镜像里没有所选版本则在碰任何磁盘前报错”不符。注入/新建流程仍可能靠通用密钥成功。
  - **solid `install.wim` 后果**：`split_wim` 在 `WIMCreateFile` 直接失败 → “无法打开 install.wim”，U 盘此时已格式化并拷完其他文件（拆分在最后），任务失败；无法制作启动盘。
  - 当前官方 Win11 24H2/25H2 的 `install.wim` 在 Rufus 日志中显示为常规版本（24H2：`Install.wim (version 0.13.1)`；25H2：`Install.wim (version 0.1.13)`，均低于其 `0xE0000` 阈值），故**目前**能拆分；26H2 的 WIM 版本尚未见公开日志，是后续风险点。本机 Win10 22H2 `install.wim` 实测 `0x10D00`（常规）。
  - 另：即使传入 `0x20000000` 能打开 ESD，`WIMSplitFile` 能否拆分 solid/ESD 仍需实测（wimlib 明确“不支持拆分 solid WIM”，需先导出为非 solid；WIMGAPI 行为未文档化）；因此对 ESD >4GB 的修复不应只靠加 flag。
- **影响**：ESD 介质（Win10 MCT ISO 4.16GB、旧 MCT U 盘、部分 OEM/ESD ISO）的版本选择/预检/列表全部退化；solid `install.wim` 介质无法拆分；README 的版本存在性保证对 ESD 不成立；用户可能选到不存在的版本并在安装阶段失败。
- **证据**：
  - [Rufus commit 521034d](https://github.com/pbatard/rufus/commit/521034da991e0db4b0a77db9a6ea1c928a2eace8)（`WIM_UNDOCUMENTED_BULLSHIT 0x20000000`、“newer install.wim + install.esd”、“0x0000000B”错误）。
  - [Microsoft Q&A 499145](https://learn.microsoft.com/en-sg/answers/questions/499145/how-do-i-apply-an-esd-image-with-the-win32-api-wim)（“When you call WIMCreateFile, you have to use the undocumented flag 0x20000000u”）。
  - [StackOverflow 79283638](https://stackoverflow.com/questions/79283638/how-to-use-wimcreatefile-winapi)（WIMCreateFile 对 ESD 报 `ERROR_BAD_FORMAT`）。
  - [wimlib header](https://raw.githubusercontent.com/ebiggers/wimlib/master/include/wimlib/header.h)（`WIM_VERSION_DEFAULT 0x10d00`、`WIM_VERSION_SOLID 0xe00`）；wimlib 论坛称不支持拆分 solid WIM；[Rufus 日志 #2529](https://github.com/pbatard/rufus/issues/2529)（`Install.esd (version 0.14.0+)`）、[#2568](https://github.com/pbatard/rufus/issues/2568)（24H2 常规 WIM）、[#2815](https://github.com/pbatard/rufus/issues/2815)（25H2 常规 WIM）。
  - 本地 `install.wim` 头 `0x10D00`（§1.2）。
- **修复建议**：
  1. 读 WIM 头（前 48 字节）判断版本/是否 solid（`0xE00`/`0xE0000` 等），对 ESD/solid 传 `0x20000000`；对常规 WIM 保持 0（避免未文档化标志的未知副作用）；封装成 `open_wim(path)` 统一使用。
  2. **先判断能否处理，再动 U 盘**：若 `install.wim` 为 solid/ESD 且 `WIMSplitFile` 不可用，应在锁盘/格式化前给出明确错误（或提供“导出为非 solid WIM 再拆分”的路径，注意需要数 GB 临时空间与时间）。
  3. `list_images` 返回空列表时等同 Err（回退通用密钥并提示），不要报“镜像中不包含所选版本（可用版本：空）”；对 ESD 在 UI 明示“无法读取版本列表/无法预检所选版本”。
  4. 实机验证：Win10 MCT ESD、Win11 MCT ESD、MCT U 盘 `install.swm`、26H2 `install.wim`（拆分+Setup）、以及加 flag 后 ESD 能否被 WIMSplitFile 处理。

#### M-5 官方 MCT ISO（`install.esd` >4GiB）被拒绝；8GB 容量提示对 26H2 过时

- **级别**：Medium（常见官方来源不可用；无数据损坏；fail-closed 且锁盘前报错）
- **置信度**：高（代码 + 多处 MCT ISO 体积报告）；26H2 具体覆盖范围需以用户实际 ISO 为准
- **性质**：功能/文档缺口
- **代码位置**：`src/writer.rs:169-174`；`README.md:22, 47-48, 109-112`；`src/app/common.rs:73`（“支持官方原版 Windows 10 / 11 镜像”）；`src/usb.rs:26`（`MIN_DISK_BYTES = 7_000_000_000`）；`src/app/boot.rs:190-192`（“至少需要 8GB 左右”）
- **问题**：
  - Microsoft 的 Media Creation Tool（MCT）生成的 ISO 含 `sources\install.esd`，体积已超过 4GiB：23H2 MCT ISO 被报告 `install.esd` 已大于 4GiB；24H2/25H2 MCT ISO 有约 4.4GB / 5.1GB 的实测报告（约 4.4–5.1GB）。`install.esd` 过不了 `writer.rs:169` 的“非 `install.wim` 且 >4GiB”检查，直接报错“只有 install.wim 支持自动拆分”。WIMGAPI 的 `WIMSplitFile` 也不能可靠拆分 ESD（solid），所以不能简单放开；但 README/UI 没有说明“MCT ISO/ESD >4GB 不支持”，用户会认为“官方原版镜像”应当支持。
  - 2026-12-15 实测的 Win11 26H2 x64 zh-CN 官方直链 ISO 为 **9,112,440,832 字节（约 8.49GiB）**（见 `docs/audit/04-download.md` §1.4）；社区测量其 `install.wim` 约 8.2GB。`needed` 约 9.18GB，**8GB U 盘不够**；而界面仍写“至少需要 8GB 左右”、`MIN_DISK_BYTES` 仅 7GB。用户会在确认清除 U 盘后才在 worker 的容量检查处失败（锁盘前，不损坏 U 盘，但流程体验差）。
  - 注意：Win10 22H2 MCT ISO 的 `install.esd` 约 4.16GB（社区实测 4,164,077,935 B，<4GiB，见 [burnout roadmap](https://raw.githubusercontent.com/Stiven-Gjekaj/burnout/main/docs/roadmap.md)）可原样拷贝；本机 Win10 22H2 官方 ISO 则是 `install.wim` 5.07GB（拆分路径）。因此“ESD >4GB”主要是 Win11 23H2 及以后 MCT ISO 的问题。
- **影响**：使用 MCT ISO 的用户无法用启动盘页；错误信息会引导用户以为镜像有问题；8GB 用户被误导；文档与实现不一致。
- **证据**：
  - [MS Q&A：Windows 23H2 MCTs available…](https://learn.microsoft.com/en-us/answers/questions/2353450/windows-23h2-mcts-available-including-iso-for-rele)（“MCT creates an ISO which has an install.esd … bigger than 4GiB”）；[ElevenForum: Media Creation Tool Change](https://www.elevenforum.com/t/media-creation-tool-change.39868/)（“MCT … used install.esd but install.esd is c. 4.4 GB now”）；[Dell 社区 25H2](https://www.dell.com/community/en/conversations/optiplex-desktops/super-cool-way-to-install-windows-11-bypass-cputpmsecure-boot-on-unsupported-hardware/6746154be1560d043c425aba?commentId=674618f0cee81047490065b4)（“Install.ESD file from 25H2 Win 11 DVD.iso is 5.1GB”）。
  - 26H2 x64 ISO `Content-Length`：`docs/audit/04-download.md` §1.4 实测 9,112,440,832 B；26H2 `install.wim` 约 8.2GB 见 [tricksmode](https://tricksmode.org/2026/11/23/create-windows-11-bootable-usb-26h2/)、[computingforgeeks](https://computingforgeeks.com/create-bootable-windows-usb-install/) 与 MDL 讨论（社区测量）。
  - 本机 Win10 ISO：`install.wim` 5.07GB（§1.2），故 4GB 拆分路径是真实主路径。
- **修复建议**：
  1. 在 `validate_windows_iso`/启动前就识别 `install.esd` 大小；>4GiB 时给出可操作错误：“此 ISO 为 MCT ESD 且 install.esd >4GB；请下载含 install.wim 的完整 ISO，或使用 MCT 制作 U 盘后选择‘已有启动盘’；本工具暂不支持拆分 ESD”。
  2. 可选：提供“ESD → WIM 导出 + 拆分”路径（需评估 DISM/WIMGAPI 导出耗时与临时空间，默认关闭/需确认），或先导出非 solid WIM 再拆。
  3. 更新最小容量提示：24H2/25H2/26H2 建议 **16GB**；`MIN_DISK_BYTES` 至少 8GB 并可动态提示（`build_boot_plan` 阶段无法知道 ISO 内容大小，但可将默认/推荐文案改为 16GB，并在错误里明确“当前镜像内容 X，需要至少 Y”）。
  4. README/已知限制补充：MCT ISO（ESD >4GB）不支持、MCT U 盘（`install.swm`）可沿用、8GB 盘对 26H2 不够。

#### M-6 已有 NTFS/exFAT 启动盘 + UEFI 主机：自动重启承诺与 `BootNext` 目标不符

- **级别**：Medium（自动引导失败并留下 BootNext/`Boot####`；不直接清盘）
- **置信度**：高（代码路径；固件读不了 NTFS/exFAT 为行业前提，RBoot 自己的注释与 `uefi_boot` 检查也以此为前提）
- **性质**：确认 bug（与 06 M-1 同源；本报告补充 writer/inject/警告链路）
- **代码位置**：`src/writer.rs:529-532`（`uefi_boot` 要求 FAT）；`src/writer.rs:566-571`（`inject_inner` 仅检查 `efi\boot` 文件，不检查 FS）；`src/app.rs:313-322`（`on_prepared` 只传 drive/name/layout/fingerprint，未传 warnings/uefi_boot）；`src/app/reinstall.rs:38-48`（`Ready` 无 `uefi_boot`）；`src/app/reinstall.rs:655-717`（Ready 栏只用 `is_uefi()`）；`src/app/reinstall.rs:902-915`（`do_reboot` 调 `target_for_drive`）；`src/reboot.rs:162-190`（只按文件是否存在选启动文件、不校验 FS/总线/架构）
- **问题**：
  - `probe_existing_usb` 正确得出 `uefi_boot=false`（非 FAT 或没有 EFI 文件），已有盘面板也提示“无法自动设置一次性启动项”。但 `Ready` 不保存该值，`render_ready_bar` 只看宿主 `is_uefi()`；UEFI 主机上仍显示“点击后设置一次性 UEFI 启动项并倒计时重启”和“立即重启并全自动重装”。
  - `inject_inner` 的警告条件只查 `efi\boot` 下文件存在性（不查 FAT）：Rufus UEFI:NTFS 或 diskpart 建 NTFS 盘的 NTFS 数据分区通常也带 `efi\boot\bootx64.efi`，因此**连“没有 UEFI 启动文件”的 warning 都不会产生**；即使产生，`Finished.warnings` 也被 Reinstall 丢弃（M-7）。
  - `target_for_drive` 在 NTFS/exFAT 分区找到 `bootx64.efi` 就构造 HD 节点 + `BootNext`；多数 UEFI 固件没有 NTFS/exFAT 驱动，无法加载，固件回落到 BootOrder → 仍进旧系统；用户看到“已设置启动项”却无重装。
  - 在少数带 NTFS DXE 驱动的固件上，行为不确定：可能加载 NTFS 上的 bootx64，但 Windows Setup 对“boot 文件与 sources 同卷”的假设可能被打破。
  - 与 06 M-1 一致；本报告补充点：`inject_inner` 的 warning 条件与 `probe_existing_usb` 不一致（FAT 未检查），且 `Finished.warnings` 没有通路到 `Ready`。
- **影响**：自动重装失败并留下 BootNext/`Boot####`；U 盘仍 armed（若用户随后手动引导则仍会清盘，见 06 M-4 与 H-1 的联动）；与 UI/README 承诺不符。
- **证据**：代码见上；`writer.rs:530` 注释明确“UEFI 固件只能读 FAT 分区”；UEFI 3.5.1.1 要求可引导文件位于支持 `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` 的设备；06 报告 M-1 已给出完整论证与实机/规范依据。
- **修复建议**：
  1. `Ready` 增加 `boot_ready`/`uefi_boot` 与 `boot_file`（或直接存 `boot_fs`/架构），由 `inject_run`/`writer::run` 回传；Ready 栏在 `!boot_ready` 时明确显示“无法被固件自动引导（非 FAT 或无本机架构启动文件），需手动选 U 盘”，禁用“全自动”按钮或改成“重启电脑（手动选 U 盘）”。
  2. `target_for_drive` 增加 FAT 校验 + 总线/架构校验；不满足直接失败并提示手动启动；不要写 BootNext。
  3. `inject_inner` 复用 `uefi_boot` 判定（FAT + 文件 + 架构），而不是只查文件；`Finished.warnings` 进入 Ready/UI。
  4. 可选：识别同盘 FAT ESP/兼容分区并指向其启动文件（需确认其能加载同卷 `sources\boot.wim`）；对 UEFI:NTFS 不做半吊子支持。

#### M-7 Reinstall 丢弃 `Finished.warnings`：Legacy BIOS `bootsect` 失败、无 UEFI 启动文件等静默

- **级别**：Medium（用户被告知“就绪”，实际可能 BIOS 不可引导；不直接损坏数据）
- **置信度**：高（代码路径确定）
- **性质**：确认 bug（信息丢失）
- **代码位置**：`src/writer.rs:270-277`（`bootsect` 失败只 push 到 `warnings`）、`src/writer.rs:568-571`（注入 warning）；`src/writer.rs:46-49`（`Finished.warnings`）；`src/writer.rs:142-148`（`finish(Ok(Finished{warnings}))`）；`src/app.rs:313-322`（`on_tick` 的 `(Ok(f), JobKind::Reinstall)` 分支只取 `f.drive`，丢弃 `f.warnings`）；`src/app/reinstall.rs:606-653`（底部不显示 warnings，只按 `missing`/`last_result`）；对比 `src/app/boot.rs:158-165`（启动盘页显示第一条 warning）
- **问题**：
  - 重装页的 `JobKind::Reinstall` 成功后进入 `on_prepared` + Ready 栏；`Finished.warnings` 从未被读取/记录/显示。
  - Legacy BIOS 主机构建重装 U 盘时，`build_reinstall_plan` 用 MBR + `legacy_bios=true`；若镜像缺 `boot\bootsect.exe` 或 `bootsect` 执行失败（x64 主机上 ARM64 镜像的 bootsect 不可执行、杀软拦截、卷无法锁定等），`run_inner` 仍返回 `Ok`，只有 warning；UI 却显示“重装 U 盘已就绪 … 重启电脑（手动选 U 盘）”，用户手动选 U 盘后 BIOS 无法引导。
  - 已有盘注入时 `uefi_boot` 的警告（M-6）同样丢失；若 `prepare_unattend` 失败则走 Err，会显示失败；但 warning 路径静默。
  - 启动盘页只显示 warnings 的第一条（`boot.rs:161-163`），多条 warning 会被截断（属于 L-6）。
- **影响**：Legacy BIOS 重装盘可能 BIOS 不可引导而用户无感；已有盘自动引导不可用时无提示；排障只能看日志。
- **证据**：代码见上；`try_close` 文案（`app.rs:288-292`）承认格式化/拆分不可取消，但未提警告；README:109 称“缺失时仅给出警告”，但在重装页警告不显示。
- **修复建议**：
  1. `Ready` 保存 `warnings`；`render_ready_bar`/`on_prepared` 展示（至少显示全部/可展开）。`on_tick` 同时把 warnings 写入日志并传给 `on_prepared`。
  2. 对“致命警告”区分处理：Legacy BIOS 上 `bootsect` 失败应视为失败（或强提示“BIOS 无法启动，仅 UEFI 可用”，并禁用 BIOS 路径的“就绪”）；UEFI 主机上已有盘 `uefi_boot=false` 应禁用全自动（M-6）。
  3. 启动盘页显示全部 warnings（或“另 n 条见日志”）。

#### M-8 启动盘页在 Legacy BIOS 主机上仍默认 GPT（与需求对照表不符）

- **级别**：Low（不损坏数据；用户可手选 MBR；但默认值可能产出对目标机器不可引导的盘）
- **置信度**：高（代码确定；需求文档文字见下）
- **性质**：需求不符/UX
- **代码位置**：`src/app.rs:126-129`（`scheme_group` 默认 `Scheme::Gpt`）、`src/app.rs:167`（`scheme: Scheme::Gpt`）；`src/app/boot.rs:188-207`（`build_boot_plan` 直接使用 `self.scheme`，没有 `is_uefi()` 判断）；对比 `src/app/reinstall.rs:771-773`（`if diskinfo::is_uefi() { Gpt } else { Mbr }`）、`src/app/format_page.rs:72,96`（默认 GPT）；`docs/REQUIREMENTS.md:73`（“B3/F3 分区方案默认 GPT（启动盘页、重装 U 盘、格式工具）……已实现；Legacy BIOS 主机自动回落 MBR”）
- **问题**：
  - 启动盘页的“分区方案”默认恒为 GPT，与主机固件无关；Legacy BIOS 主机上也不会回落 MBR；“GPT 方案仅支持 UEFI 启动”的说明只在选项旁/切换后显示。
  - 若用户在当前 Legacy BIOS 机器上按默认制作并直接用它启动本机，会得到 BIOS 无法引导的 GPT 盘；若 U 盘是给别的 UEFI 机器用，则 GPT 合理。需求对照表声称启动盘页也“Legacy BIOS 自动回落”，与实现不符。
  - 注意：MBR 方案同时支持 UEFI 与 Legacy BIOS，因此在 Legacy BIOS 主机上默认 MBR 对两种目标都更安全（只是不是“GPT 默认”）。
- **影响**：BIOS 机器用户按默认流程可能做出不能启动的盘；需求/验收不一致；与 README“支持 UEFI 与 Legacy BIOS 启动”的表述产生落差。
- **证据**：代码与需求对照表见上；`boot.rs:96` 仅在选中 GPT 时显示“GPT 方案仅支持 UEFI 启动”；`boot.rs` 与 `format_page.rs` 均未调用 `is_uefi()`；`is_uefi()` 仅出现在重装页（`reinstall.rs`）、分区布局编辑器、状态栏等位置。
- **修复建议**：
  1. 启动盘页初始化/切换时按 `diskinfo::is_uefi()` 选择默认方案：Legacy BIOS → MBR（并保持 `legacy_bios` 勾选）；UEFI → GPT。或明确区分“目标机器”与“本机”，提供“本机 Legacy BIOS，已默认选 MBR”的提示。
  2. 若产品意图就是“启动盘页默认 GPT、目标自定”，则修正 `REQUIREMENTS.md:73` 的表述，并在 BIOS 主机上显示显式提示/默认 MBR 选项。
  3. 增加 boot 页的单元/界面测试：BIOS 主机默认 MBR、UEFI 主机默认 GPT。

#### M-9 OEM 合并：UTF-8 BOM 残留、`@echo off & …` 首行丢失、非 UTF-8 中止、`SetupComplete.cmd` 原地改写无备份

- **级别**：Low（低概率但会造成用户脚本内容/格式损失或命令失效；与 H-1 组合时后果放大）
- **置信度**：高（Rust 字符串/分支逻辑确定；未在 cmd.exe 实机执行）
- **性质**：确认 bug + 风险
- **代码位置**：`src/unattend.rs:588-623`（`merge_setup_complete`）；`src/writer.rs:350-363`（读取/UTF-8 检查）；`src/writer.rs:367-378`（写回/删除）；`README.md:30-32`（“已有的 SetupComplete.cmd 不会被覆盖，只合并 / 替换”）
- **问题**：
  1. **UTF-8 BOM**：`String::from_utf8(bytes)` 接受 BOM；`existing` 以 `\u{feff}` 开头；`trim_start()` 不剥离 U+FEFF（不是 `char::is_whitespace`），`starts_with("@echo off")` 判定失败；合并结果在 RBoot 块之后插入 `\u{feff}@echo off`，cmd.exe 会把 BOM 当作命令行首字符（`@echo off` 失效/报错；首行附加命令丢失）。Notepad 旧版“UTF-8”、PowerShell 5.1 `Out-File -Encoding UTF8` 会生成 BOM。
  2. **`@echo off & setlocal` 等首行附加命令丢失**：`unattend.rs:613-620` 在 `rest` 以 `@echo off` 开头时，用 `splitn(2,"\r\n")` **整行丢弃**，仅保留后续行并重写 `@echo off`；原首行上的 `& setlocal enabledelayedexpansion` 等被删。
  3. **非 UTF-8/UTF-16**：`from_utf8` 失败 → 直接错误“不是 UTF-8 / ASCII 编码，为避免破坏它，已中止”；对中文 ANSI/GBK 或 UTF-16 文件，用户无法直接合并；且中止发生在 H-1 描述的 armed 之后。
  4. **无备份/原地改写**：`SetupComplete.cmd` 被重写为 CRLF（LF 文件会改变行尾）、去除 BOM 与否不定；没有 `.rboot-bak`。README“不会被覆盖”只对“内容保留”成立，文件本身被改写；一旦合并逻辑有误，用户原脚本无法恢复。
  5. **读取失败被当成不存在**：`writer.rs:354-363` 的 `Err(_) => None` 把权限/共享/IO 错误当“没有文件”，随后可能写入覆盖（FAT32 上概率低）。
- **影响**：已有外观/部署脚本可能命令失效、行尾/编码变化或首行命令丢失；非 UTF-8 脚本无法注入（并触发 H-1 的 armed 残留）；缺少恢复手段。
- **证据**：代码见上；`unattend.rs` 测试只覆盖普通 UTF-8/CRLF 用户脚本（`984-1000`），未覆盖 BOM、UTF-16、`@echo off &`；[MS Learn SetupComplete.cmd](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh825167(v=win.10)) 说明其执行位置；Rust `str::trim_start`/`char::is_whitespace` 语义（U+FEFF 非空白）。
- **修复建议**：
  1. 写一个 `decode_script(bytes)`：识别 UTF-8 BOM（剥离）、UTF-16LE/BE BOM（完整转码或明确拒绝并提示）、无 BOM 时先严格 UTF-8、失败可尝试 GB18030/系统 ANSI 并明确提示（不要静默）；保留检测结果用于写回编码（建议统一输出 UTF-8 无 BOM 或纯 ASCII 的 RBoot 块，用户原内容保持原编码/行尾）。
  2. 只移除**完全等于** `@echo off`（忽略大小写/首尾空格）的首行；若首行是 `@echo off & ...`，保留该行内容（例如前置 `@echo off` 行而保留其它命令，或在块后原样保留）。
  3. 先写 `SetupComplete.cmd.rboot-bak`（仅首次或时间戳），再改写；失败恢复；`read` 错误不要当“不存在”。
  4. 增加测试：UTF-8 BOM、UTF-16、GBK、LF、`@echo off & setlocal`、空文件、只有 `@echo off`、RBOOT 标记不完整、重复合并。

#### L-1 架构/固件组合校验不足（与 06 M-5 / L-7 重叠）

- **级别**：Low（边界/需特定镜像或主机；06 报告对 ARM64/x86 另有 Medium/Low 定级）
- **置信度**：中高（代码确定；ARM64 镜像目录/固件行为需实机）
- **性质**：风险/部分确认
- **代码位置**：`src/writer.rs:288-299`（`prepare_unattend` 的架构识别与宿主比较）；`src/writer.rs:183-185`（GPT 只查 `efi\boot` 目录）；`src/diskinfo.rs:296-305`（`GetNativeSystemInfo`）；`src/reboot.rs:150-159`（`native_boot_file`）；`src/writer.rs:465-482`（`bootsect`）；`src/app/boot.rs:188-207`（启动盘页无架构/固件检查）
- **问题**：
  - **x86 镜像 + x64 UEFI 主机**：`prepare_unattend` 允许 `cfg.arch == X86 && host == X64`（为 Legacy BIOS 安装 32 位 Windows 留的口子）；但在 UEFI 主机上重装页固定 GPT/UEFI，x86 镜像只有 `bootia32.efi`，x64 固件通常不能运行；`target_for_drive` 会回退找到 `bootia32.efi` 并写 BootNext（详见 06 L-7）。
  - **ARM64 主机**：Release 只构建 x64（`release.yml`）；在 Windows 11 ARM64 上 x64 模拟运行，`GetNativeSystemInfo` 返回模拟架构（AMD64），`native_arch()`/`native_boot_file()` 错误（详见 06 M-5）；ARM64 镜像被误拒、x64 被误放行。
  - **ARM64 镜像布局/`bootsect`**：社区指南显示在 x64 电脑上制作 ARM64 启动盘时需从 x64 ISO 提取 `bootsect.exe`（暗示 ARM64 镜像的 `boot\bootsect.exe` 为 ARM64 或缺失；[gist](https://gist.github.com/mogzol/7be229cf541a795a856a6ff73ede214b)）。在 x64 主机上选 ARM64 镜像 + MBR + Legacy 时，`write_bios_boot` 会因无法运行/缺失 bootsect 只给 warning；UEFI 不受影响。但 `validate_windows_iso` 不会提前提醒“ARM64 镜像不支持 Legacy BIOS”。
  - **ARM64 架构识别**：`prepare_unattend` 在 `bootaa64.efi` 与 `bootx64.efi` 同时存在时会选 X64；官方 ARM64 媒体是否只含 `bootaa64.efi` 需实机确认（若同时存在会误判）。
  - **启动盘页无架构/固件校验**：x86 镜像 + GPT、ARM64 镜像 + MBR+Legacy、x64 镜像 + Legacy BIOS 等组合都能直接制作；用户可能给 32 位 UEFI 设备/ARM64 设备做出不可引导的盘（GPT 只查目录、不查架构对应文件）。
  - 这不是启动盘页必须“拒绝”的问题（启动盘可能给别的机器用），但应有明确警告；`GPT` 校验至少应检查实际 EFI 启动文件。
- **影响**：特定架构/固件组合下盘不可引导或一键重装失败；错误引导项残留（06 已详述）；用户缺少预检提示。
- **证据**：代码见上；[gist](https://gist.github.com/mogzol/7be229cf541a795a856a6ff73ede214b)；UEFI 可移动介质默认文件名按机器类型短名（UEFI 2.8 §3.5.1.1）；06 报告 M-5/L-7。
- **修复建议**：
  1. 用 `IsWow64Process2` 的 `pNativeMachine`（或 `GetMachineTypeAttributes`）统一判定宿主/固件原生架构（06 M-5 建议）；`native_arch`/`native_boot_file` 共用。
  2. `prepare_unattend`：仅 Legacy BIOS 分支允许 x86-on-x64；UEFI 分支禁止 X86；架构不匹配时提示“请使用与目标固件/镜像匹配的版本”。
  3. GPT 校验实际 EFI 文件（按镜像架构/目标架构）；启动盘页增加“镜像架构/目标固件”提示，不强制拒绝但明确警告。
  4. 实机验证官方 ARM64 ISO 的 `efi\boot`、`boot\` 目录与 `bootsect.exe`，以及 x64 主机上 MBR+Legacy 的行为。

#### L-2 `DetachVirtualDisk` 缺 `VIRTUAL_DISK_ACCESS_DETACH`：显式释放必失败，依赖隐式自动 detach

- **级别**：Low（当前不导致 ISO 泄漏；是健壮性/正确性问题）
- **置信度**：高（MS 文档明确；`OpenVirtualDisk` 掩码不含 `DETACH`；当前靠未设 `PERMANENT_LIFETIME` 的自动 detach）
- **性质**：健壮性/确认代码不严谨
- **代码位置**：`src/iso.rs:30-37`（Drop 调 `DetachVirtualDisk` 但不检查返回值）；`src/iso.rs:61`（mask 只有 `ATTACH_RO | GET_INFO`）；`src/iso.rs:74`（flags 只有 `READ_ONLY`，未设 `PERMANENT_LIFETIME`）
- **问题**：
  - [DetachVirtualDisk 文档](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-detachvirtualdisk)：“A handle to an open virtual disk, which must have been opened using the VIRTUAL_DISK_ACCESS_DETACH flag set in the VirtualDiskAccessMask parameter to OpenVirtualDisk.” 当前掩码无 `VIRTUAL_DISK_ACCESS_DETACH`，该调用会失败（返回被忽略）。
  - 文档同时说明：若未指定 `ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME`，则“the virtual disk will be automatically detached when the last open handle is closed”。因此 `CloseHandle` 后当前仍会 detach——这是隐式契约，不是显式释放。
  - 若未来有人加上 `PERMANENT_LIFETIME`、或系统在关闭句柄时仍有其它打开句柄（复制未结束/外部程序打开 ISO 文件），ISO 可能保持挂载，导致盘符残留、重新挂载失败/文件被占用；错误无日志。
  - 另：`DetachVirtualDisk` 要求“所有其它指向该虚拟磁盘的句柄已关闭”；拷贝句柄在 Drop 前均已关闭，当前满足。
- **影响**：当前低（自动 detach 生效）；未来改动或异常句柄下可能是挂载泄漏；排障被静默错误码掩盖。
- **证据**：MS 文档（Detach/Attach）；代码见上；MS 文档“Other open handles must be closed”与“auto-detached when last handle closed”。
- **修复建议**：`OpenVirtualDisk` 掩码加 `VIRTUAL_DISK_ACCESS_DETACH`；Drop 中检查 `DetachVirtualDisk` 返回值并记录；保留 `CloseHandle` 兜底；测试多次挂载/卸载同一 ISO 与异常退出后的盘符/句柄状态。

#### L-3 非可取消/尾段阶段的取消与提示不一致

- **级别**：Low（M-2 的扩展；不直接损坏数据）
- **置信度**：高（代码路径）
- **性质**：确认/UX
- **代码位置**：`src/writer.rs:261-282`（`write_unattend`/`write_bios_boot`/`flush_volume` 之间无 `check_cancel`；`set("完成")` 无条件）；`src/writer.rs:208-217`（格式化期间无取消，完成后有 `check_cancel`）；`src/writer.rs:467-488`（`bootsect`/`flush` 长操作不检查）；`src/app/common.rs:430-436`（取消按钮无禁用条件）；`src/app.rs:285-297`（`try_close` 提示“格式化与 install.wim 拆分阶段无法取消”）；`src/writer.rs:99`（取消文案）
- **问题**：
  - 除 M-2 的拆分外，`write_unattend`、`bootsect`、`flush` 期间取消也不会被检查；其中 `bootsect` 可能 1–3 秒、`flush` 可能更久；这些阶段结束后直接 `set("完成")` 返回 Ok。
  - 格式化期间取消要等格式化结束才在 `writer.rs:217` 返回 Err；这是有意的“不可取消”，但 UI 没有视觉区分，用户会以为取消无效。
  - 错误信息（如“创建目录失败”“拆分失败”“分卷仍超过 4GB”）不统一说明 U 盘已半成品、是否需要重新制作；用户可能直接拔盘。
  - `try_close` 文案与进度面板按钮不一致：关闭按钮说“不可取消”，取消按钮仍然可点。
- **影响**：取消结果与用户预期不一致；半成品 U 盘沟通不足；支持成本。
- **证据**：代码见上；README:112 与 `app.rs:288-292`。
- **修复建议**：在 `write_unattend` 前后、`bootsect` 后、`flush` 后增加 `check_cancel`；不可取消阶段禁用取消按钮/改文案；错误统一追加“U 盘可能需要重新制作”的提示（或在 `Finished` 中增加 `partial` 标志）；`try_close` 与面板文案统一。

#### L-4 WIM/校验边界：已拆分 WIM、临时目录、完整性、空列表、注入复查

- **级别**：Low（边界/健壮性；当前官方媒体不触发，或仅退化）
- **置信度**：中高（部分需实机）
- **性质**：风险/边界
- **代码位置**：`src/wim.rs:56-65`（无 `TotalParts` 检查）；`src/wim.rs:62-63`（`WIMSetTemporaryPath` 返回值忽略）；`src/wim.rs:40-76`（无 `WIM_FLAG_VERIFY`/产物校验）；`src/writer.rs:434-446`（仅大小/存在）；`src/writer.rs:300-326`（空 `images` 时 `None` → Err）；`src/writer.rs:566`（注入只调用弱校验）；`src/writer.rs:479-480`（bootsect 只用 stdout）；`src/writer.rs:484-488`（flush 失败忽略）；`src/writer.rs:125-127`（`is_install_wim` 只匹配 `install.wim`）；`src/writer.rs:130-140`（SWM 后续卷不查）；`src/disk.rs:252-253`（GPT >2TiB 截断）
- **问题**：
  - **已拆分/异常 WIM**：MS 示例要求在 `WIMSplitFile` 前用 `WIMGetAttributes` 检查 `TotalParts == 1`（已拆分 WIM 不能再次拆分，否则 `ERROR_INVALID_PARAMETER`）；RBoot 只在 `sources\install.wim` 上调用，但若该 `install.wim` 本身是某个分卷集的一部分（被重命名/异常媒体），会在拷贝完其余文件后才失败。建议预检。
  - **`WIMSetTemporaryPath` 返回值忽略**；TEMP 目录空间未检查（拆分/导出是否使用 TEMP、空间需求未验证；`verify_disk` 只检查 TEMP 不在目标盘）。
  - **无完整性校验**：拆分产物只查大小与 `install.swm` 存在；不检查分卷数量/编号连续、WIM 头/`TotalParts`、哈希/读回；WIMGAPI 返回成功但写盘错误/介质问题可能延迟暴露；无 `WIM_FLAG_VERIFY`（WIMSplitFile 没有该 flag；可在拆分前验证或拆分后检查分卷头）。拆分失败留下的半成品 `.swm` 不清理（重试会重新格式化）。
  - **空列表**：`WIMGetImageInformation` 返回非空 buf 但解析出 0 个 `<IMAGE>`（或 XML 形态变化）时，`prepare_unattend` 会报“镜像中不包含‘X’。可用版本：”（空），而不是按 `Err` 回退；`probe_existing_usb` 的 `images` 为空时 UI 只是提示“无法读取版本列表”，`existing_edition_problem` 返回 None（允许继续）。建议统一把空列表视为不可靠。
  - **注入 TOCTOU**：`inject_inner` 只调用 `validate_windows_iso`，不复查 `sources\boot.wim`/分卷；若探测后文件被删/盘被换卷（同一盘符），注入仍可进行（低概率）。
  - **bootsect 诊断**：错误信息只取 stdout；若错误在 stderr 会显示空字符串（`writer.rs:479-480`）。
  - **flush 失败**：`flush_volume` 打开/`FlushFileBuffers` 失败被忽略；拷贝数据已每文件 `sync_all`，但目录项/卷缓存失败无感知；建议至少记录日志。
  - **`is_install_wim` 精确匹配**：若官方未来/异常媒体把安装映像放在其他名字（如 `sources\install.wim` 以外的 `install*.wim`），不会拆分而是 >4GB 拒绝；当前官方布局无此问题。
  - **`swm_total`**：会把 ISO 自带的 `install*.swm`（若同时存在 `install.wim` >4GB 的异常布局）计入进度；极端布局下进度/校验可能误判。
  - **GPT >2TiB**：分区被截断到 2TiB；对启动盘无实际影响，但应记录为已知限制。
- **影响**：低概率失败/退化；错误提示不清；半成品残留。
- **证据**：MS 拆分示例（`WIMGetAttributes`/`TotalParts`）；[WIMSplitFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834958(v=msdn.10)?view=windows-11)；[wimlib split.c](https://sources.debian.org/src/wimlib/1.14.4-1.1/src/split.c/)；代码见上。
- **修复建议**：拆分前 `WIMGetAttributes`/校验头；`WIMSetTemporaryPath` 检查返回值与 TEMP 空间；拆分后校验分卷集（数量/头/大小）或调用可用的校验路径；失败清理半成品；空列表按 Err 处理；`inject_inner` 复用完整校验；bootsect 同时捕获 stderr；`flush_volume` 记录失败；对 `is_install_wim` 用更宽容的“sources 下 install.wim”规则并保持安全。

#### L-5 在线下载架构回退 `links.first()` 可能静默写错架构

- **级别**：Low（当前 04 实测架构映射正确、四个 PRODUCT 都有对应链接；仅异常/未来接口变化时触发）
- **置信度**：高（代码确定）
- **性质**：确认 bug（边缘）
- **代码位置**：`src/pipeline.rs:68-76`
- **问题**：`links.iter().find(|l| l.arch == *arch).or_else(|| links.first())`：若返回链接中没有所选架构（例如微软调整 `DownloadType`、产品 SKU 不含该架构、接口异常），会静默选第一条（通常 x64）。随后流程按该 ISO 制作；启动盘页的 GPT 检查可能通过（x64 也有 `efi\boot`），但目标 ARM64 机器无法启动；重装页若同一宿主架构则会制作错误架构介质；日志只显示直链，不显示架构回退。
- **影响**：错误架构 ISO 被下载/写入；与用户选择不符；浪费流量；无提示。
- **证据**：代码见上；`04-download.md` 确认 2026-12-15 架构映射与链接正常（当前不触发）；Rufus Fido 按架构筛选，未回退首项（[Fido.ps1](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)）。
- **修复建议**：找不到所选架构时返回明确错误（“微软未返回 <arch> 的下载链接”），不要回退；若为兼容性必须回退，至少日志/UI 明示实际架构并要求确认；下载完成后对 ISO 的 `efi\boot` 架构做一次预检。

#### L-6 错误展示/进度/诊断/性能等 UX 与健壮性问题

- **级别**：Low
- **置信度**：高（代码）
- **性质**：UX/健壮性
- **代码位置与问题**：
  1. **长错误被截断**：`src/app/common.rs:354-367` 的 `banner` 对正文设 `max_h(px(36.))` + `overflow_hidden`；`boot.rs:155-166`、`reinstall.rs:615-621` 用它显示 `form_error`/`last_result`/warning。SHA-256 不匹配（期望/实际两个 64 位哈希）、容量不足、长路径等错误会被裁掉；用户只能到日志目录找完整信息。建议取消 `max_h` 或允许换行/展开，或在错误区显示“查看日志”。
  2. **拷贝无速度**：`writer.rs:238-241` 只显示已写/总量/文件名；`REQUIREMENTS.md:23`（B6）要求“进度、速度、取消、失败提示”；下载阶段有速度（`pipeline.rs:85-88`），拷贝/拆分没有。建议按采样计算写入速度。
  3. **`bootsect` 只读 stdout**：`writer.rs:479-480`；stderr 诊断可能丢失。
  4. **`flush_volume` 忽略失败**：`writer.rs:484-488`；`bootsect /force` 后卷可能被强制卸载，flush 打开失败无日志。
  5. **ISO 错误码无解释**：`iso.rs:67-79` 只显示 Win32 错误码；AttachVirtualDisk 文档指出宿主机卷被压缩/EFS 加密、SD 原生控制器等会失败；建议映射为可操作提示（“请将 ISO 移到未压缩的本地磁盘”）。
  6. **30s 盘符等待无手动挂载兜底**：`iso.rs:92-118`；若自动挂载被禁用（`mountvol /E` 关闭）、盘符耗尽或系统延迟，会超时失败；可在超时前尝试 `SetVolumeMountPointW`/`DefineDosDevice` 或给出明确提示。挂载 U 盘时 `mount_partition` 已有手动分配逻辑（`disk.rs:408-417`），ISO 侧没有。
  7. **`probe_existing_usb` 在 UI 线程同步执行**：`writer.rs:509-541`（含 `sources\boot.wim` 检查、`validate_windows_iso`、`volume_fs`、`wim::list_images`）；由 `app.rs:371`、`reinstall.rs:177,524`、`boot.rs:58` 触发。慢 U 盘/坏道/大 install 映像可能卡住 UI；建议后台化 + 缓存/取消。
  8. **`banner`/logs 只显示最近 4 条**、启动盘页只显示首条 warning；长任务排障不便（建议“查看全部日志”）。
- **影响**：错误不可读/诊断困难；B6 速度要求未满足；慢盘 UI 卡顿；边缘挂载失败。
- **证据**：代码见上；[AttachVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-attachvirtualdisk)（压缩/EFS/SD 限制）；[GetVirtualDiskPhysicalPath](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-getvirtualdiskphysicalpath)。
- **修复建议**：放开错误区高度/支持多行；拷贝/拆分显示速度；捕获 bootsect stderr；flush 记录失败；映射 ISO 错误码；ISO 盘符超时兜底；探测后台化；统一 warnings 展示。

#### I-1 GPT 主分区类型为 Microsoft Basic Data（非 ESP）：与 Rufus 一致，但需实机覆盖

- **级别**：Info / 需实机
- **置信度**：中高（Rufus 当前源码对照；UEFI 规范可移动介质启动规则；个别固件行为无保证）
- **性质**：需实机确认/设计取舍
- **代码位置**：`src/disk.rs:270-282`（GPT 分区类型 `EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`）；`src/writer.rs:183-185`（只检查 `efi\boot` 目录）
- **说明**：
  - RBoot 的 GPT 盘只有一个 FAT32 分区（类型 Basic Data），把 ISO 的 `efi\boot\bootx64.efi` 等原样拷入。
  - UEFI 规范对**可移动介质**的自动启动：固件用默认文件名 `\EFI\BOOT\BOOT{machine}.EFI` 查找（UEFI 2.8 §3.5.1.1 / 2.11 §13.3.4.1）；UEFI 2.8 另有“removable media devices 必须只有一个 UEFI-compliant system partition，且根目录含 EFI”的表述，但未要求 GPT 类型 GUID 必须是 ESP。
  - Rufus 当前 master 对 Windows ISO 的 GPT 主分区也默认是 `Main Data Partition` → `PARTITION_MICROSOFT_DATA`，只有“ISO→ESP”小镜像模式才用 `PARTITION_GENERIC_ESP`；因此 RBoot 与主流实现一致。
  - 仍建议在真实固件（Dell/HP/Lenovo/ASUS/MSI，Secure Boot 开/关，UEFI 2.3–2.10）验证；若发现某固件只认 ESP 类型，可增加一个“把主分区类型改为 ESP（C12A7328-…）”的选项（Rufus 的 ALT-P 思路），或至少文档说明。
- **建议**：将“GPT Basic Data + `\EFI\BOOT\BOOTX64.EFI`”纳入实机矩阵；在 README/验证记录里注明；不要在没有实机证据时断言“必须用 ESP 类型”。

#### I-2 文档/需求对照表漂移

- **级别**：Info
- **置信度**：高
- **性质**：文档
- **位置与内容**：
  - `README.md:22`：“镜像里没有所选版本则在碰任何磁盘前报错”——对 ESD/solid WIM 不成立（`list_images` 失败回退；M-4）。
  - `README.md:47-48, 109-112` 只描述 `install.wim` 拆分与“不可取消”；未说明 MCT ISO 的 `install.esd >4GB`、MCT U 盘 `install.swm` 可沿用、8GB 盘对 26H2 不够（M-5）。
  - `README.md:30-32` “已有的 SetupComplete.cmd 不会被覆盖”——文件会被原地改写/换行规范化（M-9）。
  - `README.md:28` 备份描述未说明二次注入会覆盖 `.rboot-bak`（M-3）。
  - `docs/REQUIREMENTS.md:73` “Legacy BIOS 主机自动回落 MBR” 仅重装页实现（M-8）。
  - `docs/REQUIREMENTS.md:23`（B6）“进度、速度、取消、失败提示”——拷贝/拆分无速度（L-6）；“可中断可取消”（`REQUIREMENTS.md:11`）与不可取消阶段需说明。
  - `README.md:109` “缺失 bootsect 仅给警告”——Reinstall 不显示 warning（M-7）。
- **建议**：在修复代码后同步更新；若暂不修复，至少在 README/已知限制与界面文案中如实说明。

---

## 4. 需实机验证 / 无法静态验证项

> 按优先级排序；每项给出“怎么做/判定标准”。本机非管理员、无光驱、无真实 U 盘，且不运行构建，以下均未执行。

**A. 高优先级（直接决定核心可用性/安全性）**

1. **ISO 挂载与盘符匹配（`iso.rs`）**：在管理员权限、有真实 CD-ROM/无光驱两种机器上，用 Win10 22H2、Win11 24H2/25H2/26H2 官方 ISO（含 UDF、含 >4GB 文件）测试：挂载成功、`GetVirtualDiskPhysicalPath` 为 `\\.\CDROMn`、`device_number("\\.\X:")` 的 `DeviceType/DeviceNumber` 与 `\\.\CDROMn` 一致、盘符在 30s 内出现；同时挂载另一张光盘/两个 ISO；`GetDriveTypeW == DRIVE_CDROM` 成立。再测：ISO 在压缩 NTFS 文件夹/EFS 卷/网络位置/SD 卡（预期报错及错误信息是否可理解）；`mountvol /E` 关闭自动挂载时是否超时；卸载后盘符/句柄是否释放（连续挂载/卸载 10 次）。
2. **WIM 拆分（`wim.rs`/`split_wim`）**：用 Win11 24H2/25H2/26H2 的 `install.wim`（7.58GB/8.2GB）做真实拆分：确认产物名 `install.swm`、`install2.swm`、`install3.swm`；每卷 ≤4GiB；用 Windows Setup 从该 U 盘安装成功；确认 Win10 主机（wimgapi 19041）能拆分 26H2 WIM；拆分时间/进度显示；TEMP 盘空间不足时的行为；已有 `install.wim` 是已拆分 WIM（`TotalParts>1`）时的错误；`WIMSplitFile` 在 ISO 源（只读 UDF）到 FAT32 U 盘上的实际表现；拆分途中拔盘/失败的残留与下轮重试。
3. **H-1 失败后 armed 状态**：在已有启动盘上放置 GBK/ANSI 的 `SetupComplete.cmd`（以及 UTF-16、含不完整 RBOOT 标记版本），执行注入：确认是否 `autounattend.xml`/`guard.cmd`/`armed.flag` 已被写入；随后从该 U 盘在测试机（或 VHD 虚拟盘）引导，验证是否清盘（仅在隔离测试盘/VHD 上做）；确认修复后失败应无 `armed.flag` 或已回滚。
4. **已有启动盘自动引导（M-6/M-7）**：制作 Rufus NTFS（含 UEFI:NTFS）、Rufus FAT32、MCT USB（`install.swm`，Win11 24H2/25H2/26H2）、RBoot 自制盘、MCT Win10 ESD 盘；在 UEFI 主机上分别验证：探测结果、`uefi_boot`、注入、Ready 文案、`do_reboot` 的 `BootNext` 目标、重启后是否成功进入 Setup；Legacy BIOS 主机上验证 MBR+`bootsect`、bootmgr/bcd 引导；验证 `Finished.warnings` 是否显示（含 `bootsect` 失败场景）。
5. **GPT Basic Data UEFI 引导（I-1）**：在多种真实固件（Dell/HP/Lenovo/ASUS/MSI，UEFI 2.3–2.10，Secure Boot 开/关，CSM 开/关）上，以 RBoot GPT 盘 + 官方 Win10/11/26H2 ISO 启动，确认固件能自动找到 `\EFI\BOOT\BOOTX64.EFI` 并进入 Setup；如失败，记录机型/固件版本，评估是否需 ESP 类型选项（对照 Rufus 同盘行为）。
6. **MBR + UEFI 与 Legacy BIOS**：MBR（0x0C+active）在 UEFI 固件上的可移动介质启动；MBR + `bootsect /nt60 /force /mbr` 在 Legacy BIOS/CSM 机器上引导到 Setup；确认 `bootsect` 执行后分区表/活动标志/磁盘签名仍正确（`read_layout` 与 `diskpart`/`bcdedit` 观察）；`/force` 后 `flush_volume` 与立即拔盘的数据完整性；`bootsect` 失败（无 bootsect、ARM64 bootsect、杀软拦截）时的 UI/warning。
7. **ESD/solid WIM（M-4）**：准备 Win10 22H2 MCT ISO/USB（`install.esd` 4.16GB）、Win11 23H2/24H2/25H2 MCT ISO/USB（`install.esd` 4.4–5.1GB 或 `install.swm`）：验证当前 `list_images` 是否失败、`prepare_unattend` 是否回退、`probe_existing_usb` 的 `images`/UI、注入后 Setup 是否按通用密钥选中正确版本；按建议加 `0x20000000` 后复测 ESD 的 `WIMCreateFile`/`WIMGetImageInformation`，并确认 `WIMSplitFile` 对 solid/ESD 是否可用；若不可用，验证新错误路径在锁盘前触发。
8. **26H2（及未来）实际容量与流程**：用 26H2 x64 ISO（9,112,440,832 B）在 8GB/16GB/32GB U 盘上测试：8GB 应在 preflight 阶段明确提示不足（锁盘前）；16GB 实际可用容量（FAT32 元数据）是否足够 9.18GB 内容；拆分 3 卷；升级后 ISO 更大时的行为。验证 `MIN_DISK_BYTES`/UI 文案调整。

**B. 中优先级（语义/兼容性/数据完整性）**

9. **取消语义（M-2/L-3）**：在挂载、锁盘、格式化、拷贝（每 4MiB）、拆分、`write_unattend`、`bootsect`、`flush` 各阶段点击取消，记录最终 UI/`finished`/U 盘状态；确认拆分后取消是否按修复变为 Err；确认 `try_close` 与按钮禁用/文案一致；在拆分/拷贝期间关窗/杀进程/拔盘后的残留状态与下次重试。
10. **备份/OEM（M-3/M-9）**：已有 `autounattend.xml` 连续注入 3 次：确认 `.rboot-bak` 始终保留原始文件（修复后）；`SetupComplete.cmd` 的 UTF-8 BOM、UTF-16LE/BE、GBK/ANSI、LF、`@echo off & setlocal`、`@echo off` 后 `exit /b`、含不完整 RBOOT 标记等组合：合并结果与实际 cmd 执行；确认 `$OEM$\$$\Setup\Scripts\SetupComplete.cmd` 与 `blank.ico` 被 Setup 正确复制到 `%WINDIR%` 并执行（参考 README 的日志 `%windir%\Setup\Scripts\rboot-setupcomplete.log`）；关闭选项后旧块被清除且用户脚本保留。
11. **已有启动盘的 `install.swm` 版本列表**：对 MCT/Rufus FAT32 U 盘（`install.swm`+`install2.swm`）调用 `probe_existing_usb`/`inject_run`，确认 `WIMGetImageInformation` 是否能从首个 SWM 返回 XML（含 `EDITIONID`）；若失败，确认回退通用密钥后 Setup 是否能选到所选版本；若返回空列表，确认当前“硬报错”路径与修复后的回退行为。
12. **架构/固件（L-1）**：在 x64 UEFI、x64 Legacy、ARM64 主机（x64 模拟版 RBoot、以及假设的原生 ARM64 构建）上，分别用 x64/x86/ARM64 镜像测试：启动盘页（GPT/MBR+Legacy）与重装页（架构校验/启动文件选择/BootNext/`bootsect`）；确认官方 ARM64 ISO 的 `efi\boot` 是否只有 `bootaa64.efi`、`boot\` 是否有 `bootsect.exe` 及其架构；`GetNativeSystemInfo`/`IsWow64Process2` 行为。
13. **路径/文件名/长路径**：用 Win11 26H2 ISO 在目标 FAT32 U 盘上实际拷贝，记录最长路径是否 <260、是否存在 FAT32 不允许的名字/大小写冲突；含中文/特殊字符的 ISO 路径、USB 卷标；在未开启 `LongPathsEnabled` 的 Windows 10 上测试。
14. **多分区/异常 U 盘**：已有启动盘为多分区（如 Rufus UEFI:NTFS 的 FAT ESP + NTFS 数据）、盘符不连续/无盘符、读卡器多槽位、USB 移动硬盘（4K 扇区）；`probe_existing_usb`/`mount_partition`/`target_for_drive`/`bootsect` 的行为；目标 U 盘容量接近镜像大小（余量极小）时 FAT32 分配/拆分失败路径。
15. **在线下载 + 制作端到端（与 04 联合）**：从 26H2 在线直链下载（约 9.1GB）→ SHA-256 → 制作 16GB U 盘 → 真机启动；验证 `pipeline::prepare_iso` 到 `writer::run` 的进度/取消交接、预计总耗时、取消后 `.part` 清理/保留；确认 26H2 ISO 的 `install.wim` 拆分/Setup 成功。

**C. 低优先级/观察项**

16. **ISO 错误码/挂载异常**：压缩/EFS 卷、损坏 ISO、被占用 ISO、UNC 路径、SD 原生控制器；记录实际 Win32 错误码与用户提示。
17. **WIM 临时目录/完整性**：TEMP 空间不足、TEMP 与目标同盘（应拒绝（`verify_disk` 已检查））、拆分后断电/拔盘、分卷 `TotalParts` 头核对、`WIM_FLAG_VERIFY` 可行性。
18. **性能/UX**：`probe_existing_usb` 同步调用在慢 U 盘上的 UI 卡顿；`banner` 长错误显示；`bootsect` stderr；`flush_volume`；多 warning 展示；大 ISO 挂载/遍历耗时。
19. **安全边界（与 06 联合）**：H-1 修复后失败回滚；armed 状态与取消重启（06 M-4）；`autounattend.xml` 明文密码删除（specialize）；守卫脚本在真实 WinPE 中执行（README 已知未端到端验证）。

---

## 5. 跨领域关联

- **`docs/audit/04-download.md`**：已实测 2026-12-15 的 26H2 x64 ISO 为 9,112,440,832 B（约 8.49GiB）、PRODUCTS 3813/3816=26H2、架构映射 0/1/2 正确、3814/3815/3817/3818/2378 未提供。本报告 M-5 的“8GB/容量提示”和 L-5 的“架构回退”与之直接相关；`PRODUCTS` 的“最新版”标签失真、26H2 发布日期等细节以 04 报告为准。
- **`docs/audit/06-reboot-hijack.md`**：本报告 M-6 与 06 M-1（已有 NTFS/无 EFI 启动盘被承诺自动引导）同源，本报告补充 `inject_inner`/`Finished.warnings`/`probe` 的链路；L-1 与 06 M-5（ARM64 主机 `GetNativeSystemInfo`）、L-7（x86-on-x64 UEFI）重叠；H-1 与 06 M-4（取消重启不撤销 `armed.flag`）共同构成“U 盘 armed 状态与用户认知不一致”的安全面；`target_for_drive` 的 U 盘身份复核、BootNext 固件兼容性等以 06 报告为准。
- **`unattend` 领域**：本报告只审计了 `write_unattend` 的写入顺序、备份/OEM 路径与 `merge_setup_complete` 的编码/合并行为；守卫脚本（`guard.cmd`）的 diskpart 逻辑、`autounattend.xml` 的 XML 正确性、分区方案/多分区/驱动注入等，应以 `unattend` 专项审计为准（本报告未发现 `generate()` 与启动流程衔接的额外问题，除 M-4 的 ESD 回退导致 `image_index/image_language` 缺失外）。
- **`disk`/`usb`/`format` 领域**：本报告只确认了分区表/格式化/盘符挂载/设备身份校验与启动盘流程的衔接；`fat32.rs` 的簇大小/布局、`disk.rs` 的 GPT CRC/备份、`usb.rs` 的 fail-closed 保护逻辑细节以对应审计为准。

---

## 6. 修复优先级建议

**P0（安全/数据正确性，建议立即修）**
1. **H-1**：`write_unattend` 事务化（OEM 校验前置 + 最后写 `autounattend.xml`/armed + 失败回滚/恢复备份 + UI 明示 armed 状态）。
2. **M-2**：拆分后增加 `check_cancel`；不可取消阶段禁用/改写取消按钮与文案。
3. **M-3**：备份不覆盖原始 `.rboot-bak`（保留首份或时间戳），仅在完整成功后落盘；失败恢复。

**P1（核心功能/兼容性）**
4. **M-1**：补 `boot.wim`、按方案校验 EFI/`bootmgr`/`boot\bcd`、SWM 分卷完整性；`inject_inner` 复用完整校验。
5. **M-4**：按 WIM 头版本/ESD 传 `0x20000000`；solid 拆分不可行时锁盘前明确拒绝；空列表按 Err 回退。
6. **M-6 + M-7**：`Ready` 增加 `boot_ready/warnings`；`target_for_drive` 校验 FAT/架构；`inject` 用同一 `uefi_boot` 判定；Reinstall 展示 warnings/致命警告阻断“就绪”。
7. **M-5**：MCT ISO/ESD>4GB 的可操作错误与文档；最小容量/提示更新为 16GB（26H2）。
8. **M-8**：启动盘页按 `is_uefi()` 默认 MBR/GPT（或修正需求文档并在 BIOS 主机提示）。

**P2（健壮性/UX/文档）**
9. **M-9**：OEM 编码/BOM/首行/备份的完整处理（配合 H-1）。
10. **L-1**：统一原生架构判定（IsWow64Process2）、禁止 x86-on-x64 UEFI、GPT 实际 EFI 文件校验、ARM64 实机矩阵。
11. **L-2**：`Detach` 权限与返回值；**L-3** 取消检查点/文案；**L-4** WIM 边界校验/清理；**L-5** 架构回退改报错；**L-6** 错误展示/速度/诊断/后台探测。
12. **I-1/I-2**：实机矩阵记录；README/REQUIREMENTS 同步（版本预检、ESD、8GB、Legacy 回退、取消、速度、备份语义）。
13. **测试**：为 `validate_windows_iso` 增加缺失文件矩阵；为 `merge_setup_complete` 增加 BOM/UTF-16/GBK/`@echo off &`/LF 用例；为备份/取消增加可注入故障的测试；继续用 VHD e2e（`e2e_vhd`/`e2e_inject`）覆盖拆分/注入/取消（仅在允许的 VHD 上）。

---

## 7. 参考来源（访问/核对日期：2026-12-15）

### Microsoft Learn / 规范
- [DetachVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-detachvirtualdisk)（`VIRTUAL_DISK_ACCESS_DETACH` 要求；未设 permanent lifetime 时关闭句柄自动 detach）
- [AttachVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-attachvirtualdisk)（ISO 支持 Win8+；宿主机卷压缩/EFS、SD 原生模式限制；Parameters Version=1）
- [GetVirtualDiskPhysicalPath](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-getvirtualdiskphysicalpath)
- [STORAGE_DEVICE_NUMBER](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-storage_device_number)
- [WIMCreateFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd851934(v=msdn.10)?view=windows-11)、[WIMSplitFile](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834958(v=msdn.10)?view=windows-11)、[WIM_MSG_SPLIT](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834959(v=msdn.10)?view=windows-11)、[WIMGetImageInformation](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/dd834949(v=msdn.10)?view=windows-11)
- [Split a .wim File into Multiple Parts（示例）](https://learn.microsoft.com/en-us/previous-versions/msdn10/dd851951(v=msdn.10))（`WIMCreateFile` 用 `WIM_GENERIC_READ`/`WIM_OPEN_EXISTING`/flags 0；`TotalParts != 1` 不应再拆；`ERROR_MORE_DATA`）
- [DISM Image Management Command-Line Options](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/dism-image-management-command-line-options-s14?view=windows-11)（`/Split-Image` 命名 `Data.swm, Data2.swm…`；单文件大于 `/FileSize` 时某卷可更大）
- [Bootsect Command-Line Options](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/bootsect-command-line-options?view=windows-11)（`/nt60`、`/force`、`/mbr` 不改变分区表）
- [Add a Custom Script to Windows Setup](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-8.1-and-8/hh825167(v=win.10))（`%WINDIR%\Setup\Scripts\SetupComplete.cmd`）
- [Add languages to Windows Setup](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/add-multilingual-support-to-windows-setup?view=windows-11)（`sources\boot.wim` 为 Setup 映像）
- [Update Windows installation media with Dynamic Update](https://learn.microsoft.com/en-us/windows/deployment/update/media-dynamic-update)（`sources\boot.wim` / `install.wim`）
- [UEFI Specification 2.8](https://uefi.org/sites/default/files/resources/UEFI_Spec_2_8_C_Jan_2021.pdf)（§3.5.1.1 Removable Media Boot Behavior；可移动介质默认 `\EFI\BOOT\BOOT{machine}.EFI`）
- [UEFI Specification 2.11](https://uefi.org/sites/default/files/resources/UEFI_Spec_Final_2.11.pdf)（§13.3.4.1）
- [How emulation works on Arm](https://learn.microsoft.com/en-us/windows/arm/apps-on-arm-x86-emulation)（`GetNativeSystemInfo` 在模拟下返回模拟架构）
- [GetNativeSystemInfo](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getnativesysteminfo)、[IsWow64Process2](https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2)

### 参考实现与问题记录
- [Rufus `src/drive.c`](https://raw.githubusercontent.com/pbatard/rufus/master/src/drive.c)（GPT 主分区 `Main Data Partition` → `PARTITION_MICROSOFT_DATA`；MBR `0x0c` + `BootIndicator`；ISO→ESP 才用 `PARTITION_GENERIC_ESP`）
- [Rufus commit 521034d](https://github.com/pbatard/rufus/commit/521034da991e0db4b0a77db9a6ea1c928a2eace8)（`WIM_UNDOCUMENTED_BULLSHIT=0x20000000`、`SPECIAL_WIM_VERSION=0x000E0000`、0x8007000B）
- [Rufus #2529](https://github.com/pbatard/rufus/issues/2529)（`Install.esd (version 0.14.0+)`）、[#2568](https://github.com/pbatard/rufus/issues/2568)（24H2 常规 WIM）、[#2815](https://github.com/pbatard/rufus/issues/2815)（25H2 常规 WIM）、[#2753](https://github.com/pbatard/rufus/issues/2753)（GPT ESP/Basic Data 切换）
- [Microsoft Q&A 499145](https://learn.microsoft.com/en-sg/answers/questions/499145/how-do-i-apply-an-esd-image-with-the-win32-api-wim)（WIMCreateFile 打开 ESD 需 `0x20000000`）
- [StackOverflow 79283638](https://stackoverflow.com/questions/79283638/how-to-use-wimcreatefile-winapi)（WIMCreateFile 对 ESD 报 `ERROR_BAD_FORMAT`）
- [wimlib header.h](https://raw.githubusercontent.com/ebiggers/wimlib/master/include/wimlib/header.h)（`WIM_VERSION_DEFAULT 0x10d00`、`WIM_VERSION_SOLID 0xe00`）
- [wimlib split.c](https://sources.debian.org/src/wimlib/1.14.4-1.1/src/split.c/)（solid WIM 不支持拆分）
- [ReactOS `StorDeviceNumber.c`](https://github.com/reactos/reactos/blob/master/modules/rostests/apitests/partmgr/StorDeviceNumber.c)（CD-ROM 盘符的 `IOCTL_STORAGE_GET_DEVICE_NUMBER` 测试）
- [Fido.ps1](https://raw.githubusercontent.com/pbatard/Fido/master/Fido.ps1)（`DownloadType` 0=x86、2=ARM64；不静默回退）
- [Burnout layout spike](https://github.com/Stiven-Gjekaj/burnout/blob/main/docs/spike-layout.md)（Win11 25H2 x64/ARM64 ISO 的 `install.wim` 7.58GB/6.59GB；UDF 测量）；[burnout roadmap](https://raw.githubusercontent.com/Stiven-Gjekaj/burnout/main/docs/roadmap.md)（Win10 22H2 MCT `install.esd` 4,164,077,935 B）
- [MS Q&A：Windows 23H2 MCTs available…](https://learn.microsoft.com/en-us/answers/questions/2353450/windows-23h2-mcts-available-including-iso-for-rele)（MCT ISO 的 `install.esd` >4GiB）
- [ElevenForum: Media Creation Tool Change](https://www.elevenforum.com/t/media-creation-tool-change.39868/)（MCT ISO `install.esd` ≈4.4GB）
- [Dell 社区 25H2](https://www.dell.com/community/en/conversations/optiplex-desktops/super-cool-way-to-install-windows-11-bypass-cputpmsecure-boot-on-unsupported-hardware/6746154be1560d043c425aba?commentId=674618f0cee81047490065b4)（25H2 `install.ESD` 5.1GB）
- [gist：在 x64 上制作 ARM64 启动盘](https://gist.github.com/mogzol/7be229cf541a795a856a6ff73ede214b)（需从 x64 ISO 取 `bootsect.exe`）
- [tricksmode：26H2 8GB 不再够用](https://tricksmode.org/2026/11/23/create-windows-11-bootable-usb-26h2/)、[computingforgeeks](https://computingforgeeks.com/create-bootable-windows-usb-install/)（26H2 ISO 约 9GB、`install.wim` 约 8.2GB，社区测量）
- [MDL 26H2 讨论](https://forums.mydigitallife.net/threads/discussion-windows-11-build-26x00-pc-24-25-26h2-retail-ge-release.88220/page-344)（26H2 ISO 体积，社区数据）

### 本仓库内资料
- `docs/audit/04-download.md`（2026-12-15 实测 26H2 x64 ISO 9,112,440,832 B；PRODUCTS/架构映射）
- `docs/audit/06-reboot-hijack.md`（M-1/M-4/M-5/L-7 等跨领域结论）
- `README.md`、`docs/REQUIREMENTS.md`、`docs/REINSTALL_GUIDE.md`
- 本报告 §1.2 的本地 ISO/WIM/设备只读实测（脚本为临时只读解析，未写入工程）

---

## 附录 A：本机只读实测摘要

### A.1 本地 ISO
- 文件：`C:\Users\Boss\Downloads\Win10_22H2_Chinese_Simplified_x64v1.iso`（6,096,424,960 B，2023-05/06 时间戳；只读打开）
- PVD：卷标 `CCCOMA_X64FRE_ZH-CN_DV9`，2,976,770 个 2048B 扇区；仅有 PVD（类型 1）+ 终止符（类型 255）；**无 Joliet SVD**；内容为 **UDF**（AVDP@256；VDS@257；分区起始 304，长度 2,976,466；LVD 逻辑块 2048）
- ISO9660 层：`bsdtar -tvf` 仅见 `.` 与 `README.TXT`（135B）；全部实际文件经 UDF 解析
- UDF 根：`autorun.inf`(128)、`boot`、`bootmgr`(413,738)、`bootmgr.efi`(1,572,208)、`efi`、`setup.exe`(74,184)、`sources`、`support`
- 总文件/目录/字节：**905 / 85 / 6,090,980,085**
- 关键文件：`boot/bcd`(16,384)、`boot/bootsect.exe`(110,392, x64)、`sources/boot.wim`(744,403,287)、`sources/install.wim`(5,070,442,732)、`efi/boot/bootx64.efi`(1,588,056, x64)
- WIM 头：`install.wim` 0x10D00、flags 0x40082、part 1/1、6 映像；`boot.wim` 0x10D00、2 映像；total parts 1
- 路径/名称：最长相对路径 147（`sources/replacementmanifests/microsoft-windows-appx-deployment-server/...xml`）；目标最长 150；无 FAT32 非法名；唯一 >4GiB = `install.wim`
- 拆分预估：`install.wim` 5,070,442,732 / (3800 MiB=3,984,588,800) ⇒ 2 卷（3.98GB + ~1.09GB），均 <4GiB

### A.2 本机 `wimgapi.dll`
- `C:\Windows\System32\wimgapi.dll`，版本 10.0.19041.4522（Win10 19045）
- `GetProcAddress` 验证：`WIMCreateFile`、`WIMSetTemporaryPath`、`WIMSplitFile`、`WIMCloseHandle`、`WIMGetImageInformation`、`WIMGetAttributes`、`WIMRegisterMessageCallback` 均非空
- 未调用 `WIMCreateFile`/`WIMSplitFile`（无本地 ESD/测试 WIM；且避免写盘/大文件操作）

### A.3 设备号只读查询
- `CreateFileW(access=0, share=RW, OPEN_EXISTING)` + `DeviceIoControl(0x002D1080)`：
  - `\\.\C:` → `DeviceType=7`（FILE_DEVICE_DISK）、`DeviceNumber=0`、`PartitionNumber=3`
  - `\\.\D:` → `DeviceType=7`、`DeviceNumber=0`、`PartitionNumber=4`
  - `\\.\CDROM0..7` → 打开失败（err=2，无光驱）
- 结论：卷句柄支持该 IOCTL；CD-ROM 卷的 `DeviceType=2`/`DeviceNumber` 匹配需在有光驱/ISO 挂载的机器上验证（ReactOS 测试与 MS 文档支持该前提）。

### A.4 构建/测试
- 未执行 `cargo build`/`cargo test`（本机缺 MSVC；按约束不安装工具链）。`src/wim.rs`、`src/unattend.rs`、`src/disk.rs` 的现有测试仅作静态阅读；未运行任何会写盘的 `#[ignore]` e2e 测试。

---

## 附录 B：WIM/Create/Split 参数核对表（速查）

| 函数 | RBoot 传入 | 官方/参考 | 判定 |
|---|---|---|---|
| `WIMCreateFile` | `(pszWimPath, GENERIC_READ, 3, 0, 0, &mut disposition)` | `WIM_GENERIC_READ`、`WIM_OPEN_EXISTING`（=3）、flags 0、`WIM_COMPRESS_NONE`（=0） | 常规 WIM 正确；ESD/solid 需 `0x20000000`（M-4） |
| `WIMSetTemporaryPath` | `HANDLE, temp_dir` | 可选；成功返回非 0 | 返回忽略（L-4） |
| `WIMSplitFile` | `(h, "X:\sources\install.swm", &mut 3800*1024*1024, 0)` | 4 参数；`dwFlags=0`；`pliPartSize` 为字节；默认命名“原文件名变体” | 正确；命名/产物需实机确认 |
| `WIMGetImageInformation` | `(h, &mut buf, &mut size)`；`LocalFree(buf)` | 成功返回非 0；XML（UTF-16）；用 `LocalFree` 释放 | 正确；ESD 需 flag；SWM 需实机 |
| `WIMCloseHandle` | 总是调用 | 必须关闭 | 正确 |
| 动态加载 | `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` | 防劫持 | 正确；本机导出存在 |

---

*报告完。本文所有 URL 访问日期为 2026-12-15；外部社区数据已标注“社区测量/实机报告”，不代表本机实测。*
