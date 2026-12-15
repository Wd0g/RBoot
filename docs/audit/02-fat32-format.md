# 02 · FAT32 格式化、fmifs 与格盘流程审计

- **审计日期**：2026-12-15
- **审计对象**：`src/fat32.rs`、`src/fmt.rs`、`src/formatter.rs`，并核对直接相关的 `src/disk.rs`、`src/diskinfo.rs`、`src/usb.rs`、`src/app/format_page.rs`、`src/app.rs`、`src/app/common.rs`、`src/app/boot.rs`、`src/app/reinstall.rs`、`src/writer.rs`、`src/pipeline.rs`、`Cargo.toml`、`README.md`、`docs/REQUIREMENTS.md`、`docs/REINSTALL_GUIDE.md`、CI 配置。
- **方法**：静态代码阅读；对照 Microsoft Learn、Windows SDK 结构定义（winioctl.h 公开文档）、Microsoft FAT32 规范、ReactOS 的 `fmifs.h`（源自 Sysinternals 逆向）、Rufus 的 fmifs 使用代码；用 Python 在内存中复算 `fat32::plan` 与 `write_partition_table` 的算术（**未写任何磁盘、未运行 cargo test**）。
- **只读约束**：未修改任何源码；未执行格式化/写盘命令；只创建了本报告 `docs/audit/02-fat32-format.md`。
- **审计环境**：Windows 10 专业版 19045，单块 512e NVMe（GPT），无 FAT32/RAW/4Kn 卷；本机 PATH 无 rustc/cargo；未找到本机 Windows SDK 的 `fmifs.h`。
- **重要局限**：`fmifs!FormatEx` 没有 Microsoft 官方公开文档（Microsoft Learn 只提供 VDS 包装 `IVdsVolumeMF2::FormatEx` 和 `MEDIA_TYPE` 等定义）；本报告的签名/ABI/回调命令号依据 ReactOS 头文件与 Rufus 实际代码交叉验证，**不是**来自 Microsoft 官方头文件。需要真实 Windows 版本/真实磁盘才能确认的行为均列在第 4 节。

---

## 0. 结论摘要（Top findings）

| 编号 | 级别 | 置信度 | 位置 | 问题 |
|---|---|---|---|---|
| H-1 | **高** | 高 | `src/disk.rs:225,252`、`src/formatter.rs:58-60` | 所有文件系统的分区长度被截到 `u32::MAX` 扇区；4TB 512e GPT 整盘重建只能得到 2TiB 分区（仅覆盖 54.98%），NTFS/exFAT 也受影响；仅 FAT32+MBR 有提示 |
| M-1 | 中 | 中高 | `src/diskinfo.rs:201-230`、`src/app/format_page.rs:278`、`src/formatter.rs:103-108` | RAW 分区在“仅格式化分区”中不可选；即使选中，容量回退 `GetDiskFreeSpaceExW` 对 RAW 也读不到，会拒绝 |
| M-2 | 中 | 中 | `src/formatter.rs:103-112`、`src/app/format_page.rs:205,321-323`、`README.md:15,46`、`REQUIREMENTS.md:43,74` | 分区模式 FAT32 硬编码 32GB 上限；Windows 11 Insider 2026-04 起命令行 FAT32 已放宽到 2TB（GUI 仍 32GB；FormatEx 是否跟随待验证）；“FAT32 不受 32GB 限制”仅整盘重建路径成立 |
| M-3 | 中 | 中 | `src/formatter.rs:94-124`、`src/fmt.rs:83-110` | 参考实现表明 FormatEx 会改写 MBR 并去掉 FAT16/FAT32 的 LBA 属性；RBoot 在分区模式格式化后不重新校正 MBR 分区类型（FAT32 可能不是 0x0C） |
| M-4 | 中 | 高 | `src/fat32.rs:39-50`、`src/fat32.rs:61` | 4Kn 且卷 >2TiB 时 FAT32 使用 64KB 簇（Microsoft 建议最大 32KB）；4Kn 大容量/格式化路径无测试（仅 `plan` 有 256GB 4Kn 用例） |
| M-5 | 中 | 高 | `src/formatter.rs:80-88,94-101`、`src/app/format_page.rs:278-310,436` | 分区模式只绑定盘符、未绑定分区 offset/长度；整盘 NTFS/exFAT 在 `drop(locked)` 后才调用 FormatEx，目标身份存在 TOCTOU 缺口 |
| M-6 | 中 | 中 | `src/fmt.rs:52-57,59-80` | FormatEx 回调恒返回 TRUE；VolumeInUse/AccessDenied/不支持的 FS/簇大小等错误命令未返回 FALSE 中止，也未完整处理 |
| M-7 | 中 | 高 | `src/formatter.rs:64,83,120,137-144`、`src/fat32.rs:190-231` | 取消/进度/超时不一致：分区模式取消被忽略；整盘 FAT32 取消后报“已取消”但盘已格式化；FormatEx 无超时；清零过程不可取消 |
| L-1 | 低 | 高 | `src/fmt.rs:69-76` | fmifs 的 `TEXTOUTPUT.Output` 是 OEM/ANSI 代码页，代码按 UTF-8 解码，中文错误信息会乱码；`Lines` 字段实际是 ULONG/DWORD 而非 BOOLEAN（x64 偏移 8 才碰巧正确） |
| L-2 | 低 | 高 | `src/app/format_page.rs:86,317`、`src/formatter.rs:27-28,76-79` | 整盘 FAT32 恒为快速格式，UI 的“快速格式化”复选框取消勾选无效 |
| L-3 | 低 | 高 | `src/fat32.rs:119-127,222-226`、`src/fmt.rs:117-126`、`src/app/format_page.rs:80-84,316` | 空卷标会在根目录写入 `NO NAME` 卷标项，Windows 会把卷标显示为 “NO NAME”；native 与 FormatEx 路径的卷标规范化不一致（中文、大小写、长度） |
| L-4 | 低 | 高 | `src/disk.rs:243-282` | GPT 整盘布局只建 Basic Data，没有 MSR；Microsoft GPT FAQ 要求每个 GPT 磁盘包含 MSR |
| L-5 | 低 | 中 | `src/fat32.rs:35,77,94` | `MIN_CLUSTERS = 65,525` 与 Windows 文档的 65,527 不一致，65,525–65,526 簇的边界卷可能被 Windows 当作 FAT16/拒绝 |
| L-6 | 低 | 高 | `src/formatter.rs:83-91,100-109`、`src/fmt.rs:103-109` | 格式化成功只依据回调 DONE；未校验实际文件系统/卷标/容量 |
| L-7 | 低 | 高 | `src/disk.rs:392-424` | `mount_partition` 手动分配盘符只尝试一次且忽略 `SetVolumeMountPointW` 失败；`volumes_on_disk(...).unwrap_or_default()` 吞掉错误 |
| L-8 | 低 | 高 | `src/fmt.rs:45-47,112-115`、`src/formatter.rs:137-144` | `STATE`/`current_percent` 是全局的；第二次格式化开始前可能读到旧 100%，`SERIAL` 只保护 FormatEx 调用 |
| L-9 | 低 | 高 | `src/app/format_page.rs:72,96`、`src/app.rs:128,167`、`REQUIREMENTS.md:74` | 需求状态表称“Legacy BIOS 主机自动回落 MBR”，但启动盘页与磁盘工具页均无 `is_uefi` 判断，仅重装页自动选 MBR（跨模块） |

> 统计：高 1 项、中 7 项、低 9 项。另有 `format_page`/`fmt`/`fat32` 的若干设计取舍与验证项见第 2、4 节。

---

## 1. 确认无误项

以下各项均对照代码与资料核查，**未发现问题**（或仅存在不影响正确性的注释/边角问题，已在问题清单中单列）。证据 URL 见括号内链接与附录 A。

### 1.1 `FormatEx` 函数签名、调用约定与加载方式

1. **签名一致**。`src/fmt.rs:50` 定义为 `unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u8, u32, Callback)`，对应 ReactOS/Sysinternals 的 `VOID NTAPI FormatEx(PWCHAR DriveRoot, FMIFS_MEDIA_FLAG MediaFlag, PWCHAR Format, PWCHAR Label, BOOLEAN QuickFormat, ULONG ClusterSize, PFMIFSCALLBACK Callback)`（[ReactOS fmifs.h](https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h)）；Rufus 的 `FormatEx_t` 参数顺序相同，只是 QuickFormat 用 `BOOL`、MediaType 用 `MEDIA_TYPE`（[Rufus format.h](https://github.com/pbatard/rufus/blob/v4.15/src/format.h)）。
   - 7 个参数、返回 `VOID`、最后一个是回调指针，均正确；RBoot 忽略返回值，符合 `VOID`。
   - `extern "system"` 在 x86 上是 `stdcall`（与 `NTAPI`/`WINAPI` 一致），在 x64/ARM64 上统一为 Windows 64 位 ABI；本项目实际发布为 x64，x86 行为未验证但 ABI 形式正确。
   - `BOOLEAN`(1 字节) 与 `BOOL`(4 字节) 的差异对 `0/1` 传参在 x64 上无影响；x86 的 4 字节栈槽上也无影响（被调方只读低位）。属于“注释/资料差异”，不是 bug。
   - `FormatEx` 是未公开接口；本结论基于 ReactOS 头文件（源自 Sysinternals）与 Rufus 实际调用交叉验证，置信度高，但不是 Microsoft 官方文档。
2. **调用约定 OK**。`GetProcAddress(lib, c"FormatEx")` 取地址后 `transmute` 为上述类型（`src/fmt.rs:91-96`）；x64 上导出名为未修饰的 `FormatEx`，与 Rufus 一致。
3. **DLL 加载安全**。`load_system_library("fmifs.dll")` 使用 `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)`（`src/winutil.rs:197-200`），避免同目录 DLL 劫持；`FreeLibrary` 在 `FormatEx` 返回后调用（`src/fmt.rs:101`），FormatEx 为同步 API，无异步回调存活问题。
4. **drive root 带尾反斜杠是正确的**。RBoot 传 `"E:\\"`（`src/formatter.rs:102`、`src/disk.rs:400-403`）；ReactOS 的 Formatx 同样传 `"C:\\"` 并成功调用（[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c)）；Rufus 的“FormatEx 不接受尾反斜杠”注释针对的是 `\\?\Volume{GUID}\` 形式的卷路径（[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)），与盘符根路径不同。ShellcodeOfDeath 等示例也传 `"C:\\"`。
5. **`FMIFS_HARDDISK = 0x0C` 正确**。两种可能解释都落在 12：
   - `FMIFS_MEDIA_FLAG`：`FMIFS_FLOPPY = 8`、`FMIFS_REMOVABLE = 11`、`FMIFS_HARDDISK = 12`（[ReactOS fmifs.h](https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h)）。
   - `MEDIA_TYPE`（winioctl.h 官方枚举）：`Unknown=0, F5_1Pt2_512=1, F3_1Pt44_512=2, F3_2Pt88_512=3, F3_20Pt8_512=4, F3_720_512=5, F5_360_512=6, F5_320_512=7, F5_320_1024=8, F5_180_512=9, F5_160_512=10, RemovableMedia=11, FixedMedia=12`，故 `0x0C = FixedMedia`（[Microsoft Learn MEDIA_TYPE](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ne-winioctl-media_type)）。
   - 备注：对 USB 可移动介质硬编码 `FixedMedia`（0x0C）而非设备实际 `RemovableMedia`（0x0B）是否影响 FormatEx 行为，未见反例（ShellcodeOfDeath/常见示例也用 0x0C），列入“需实机验证”（V-15）。
6. **`exFAT`/`NTFS`/`FAT32` 名称与 quick/cluster 参数**。`fs.name()` 分别返回 `"FAT32"/"exFAT"/"NTFS"`（`src/fmt.rs:21-25`）；Rufus 对 exFAT 同样传 `"exFAT"`（[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c) 中 `FileSystemLabel[FS_EXFAT]`）；`QuickFormat` 传 `0/1`、`ClusterSize` 传 `0` 表示默认簇大小，均与参考实现一致。
7. **`LoadLibrary("fmifs.dll")` 的 locale 副作用无影响**。Rufus 注释称加载 fmifs 会改变 C locale；RBoot 是 Rust 程序，不依赖 C locale 格式化/大小写，因此无影响。

### 1.2 回调 ABI、命令常量与 ActionInfo

8. **回调 ABI 匹配**。`type Callback = unsafe extern "system" fn(u32, u32, *mut c_void) -> u8`（`src/fmt.rs:49`），对应 `BOOLEAN (NTAPI *)(CALLBACKCOMMAND Command, ULONG SubAction, PVOID ActionInfo)`（[ReactOS fmifs.h](https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h)；Rufus 用 `BOOLEAN __stdcall (FILE_SYSTEM_CALLBACK_COMMAND, DWORD, PVOID)`）。返回 `1` = TRUE，符合“继续”语义。
9. **命令号正确**：`CB_PROGRESS=0`、`CB_INSUFFICIENT_RIGHTS=6`、`CB_VOLUME_IN_USE=8`、`CB_DONE=11`、`CB_OUTPUT=14`（`src/fmt.rs:52-56`）与 ReactOS `CALLBACKCOMMAND` 枚举（0 PROGRESS、6 INSUFFICIENTRIGHTS、8 VOLUMEINUSE、11 DONE、14 OUTPUT）及 Rufus 的 `FCC_*`（0/6 ACCESS_DENIED/8 VOLUME_IN_USE/11 DONE/14 OUTPUT）一致。
10. **ActionInfo 类型正确**：
    - `PROGRESS`：`PDWORD` → 代码按 `u32` 读取（`src/fmt.rs:62`）；ReactOS formatx / Rufus 同样 `*(DWORD*)`。
    - `DONE`：`PBOOLEAN` → 代码按 `u8` 读取（`src/fmt.rs:64`）；ReactOS formatx `status = (PBOOLEAN)Argument`、Rufus `*(BOOLEAN*)pData` 均一致。
    - `OUTPUT`：`PTEXTOUTPUT` → 代码读结构体偏移 8 的指针（`src/fmt.rs:71`）。`TEXTOUTPUT` 在 ReactOS/Rufus 中为 `{ ULONG/DWORD Lines; PCHAR/CHAR* Output; }`；x64/ARM64 上 `Output` 恰在偏移 8（4 字节 `Lines` + 4 字节填充），故 **64 位下正确**。注释写成 `BOOLEAN Lines` 不准确，且 x86 下偏移应为 4；已列为 L-1。
11. **`DONE` 的 `s.done && s.ok` 判定**。成功判定与 ReactOS/Rufus 的 `*(BOOLEAN*)` 语义一致；若 DONE 未到达或 ok=false 则返回错误（`src/fmt.rs:103-109`）。失败时取最后一条非空输出作为详情，合理。

### 1.3 FAT32 BPB、FSInfo、备份引导扇区

12. **引导扇区与 BPB 偏移/取值与 Microsoft 文档一致**（[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))）：
    - 0x00 跳转 `EB 58 90`（跳至 0x5A，正是 boot code 起点 90；Microsoft FAT32 示例同为 `EB 58 90`）；0x03 OEM `MSDOS5.0`；0x0B–0x59 BPB/扩展 BPB；0x5A boot code；0x1FE `55 AA`。
    - 0x0B BytsPerSec = sector_size；0x0D SecPerClus；0x0E RsvdSecCnt；0x10 NumFATs=2；0x11 RootEntCnt=0；0x13 TotSec16=0；0x15 Media=0xF8；0x16 FATSz16=0；0x18 SecPerTrk=63；0x1A NumHeads=255；0x1C HiddSec；0x20 TotSec32；0x24 FATSz32；0x28 ExtFlags=0；0x2A FSVer=0；0x2C RootClus=2；0x30 FSInfo=1；0x32 BkBootSec=6；0x34–0x3F 保留=0；0x40 DrvNum=0x80；0x41=0；0x42 BootSig=0x29；0x43 VolID；0x47 VolLab 11 字节；0x52 `"FAT32   "`（`src/fat32.rs:129-164`）。
    - 所有字段均与 Microsoft 表逐项吻合；代码中 `b[64]=0x80`、`b[66]=0x29`、`b[67..71]`、`b[71..82]`、`b[82..90]` 的位置正确。
    - `b[510..512]` 与 4Kn 时 `b[n-2..n]` 均写 0x55AA；对 512 字节扇区完全符合；对 4Kn 额外在扇区末尾再写一次属于常见兼容做法，未发现冲突，列入 V-17 与 Windows 格式化结果比对。
13. **FSInfo 结构与备份位置正确**：LeadSig 0x41615252（偏移 0）、StrucSig 0x61417272（偏移 484）、Free_Count（488）、Nxt_Free（492）、TrailSig 0xAA550000（508）均符合 FAT32 规范；`Free_Count = clusters - 1`（根目录簇 2 已分配）、`Nxt_Free = 3` 正确（`src/fat32.rs:166-174`）。FSInfo 位于扇区 1，备份引导扇区位于扇区 6，备份 FSInfo 位于扇区 7（`src/fat32.rs:206-212`），与 Microsoft“FSInfo 在 1、BkBootSec 通常为 6”的说明一致。
14. **FAT 镜像与初始项正确**：两份 FAT 全零后写首扇区，FAT[0]=0x0FFFFFF8（介质 0xF8）、FAT[1]=0x0FFFFFFF、FAT[2]=0x0FFFFFFF（根目录 EOC）；`ExtFlags=0` 表示镜像启用；两份 FAT 内容一致（`src/fat32.rs:214-220`）。`FSInfo` 的 Free_Count/Nxt_Free 与根目录占 1 簇、簇 3 起空闲一致。
15. **根目录 EOC、卷标项与零填充正确**：根目录起始簇为 2，`data_start` 处首项为卷标项（属性 0x08），其余字节为 0（目录结束标记 0x00）；FAT[2]=EOC；符合“根目录簇 2 + 卷标特殊文件”的约定（`src/fat32.rs:222-226`）。空卷标写 `NO NAME` 在 BPB 是正确的，但根目录项应省略（见 L-3）。

### 1.4 FAT 布局、簇数、FAT 表大小算法与 1MiB 对齐

16. **FAT 表大小算法正确**。`src/fat32.rs:63-76` 先由 `est_clusters` 估 FAT 扇区数，再迭代 `clusters = (total - reserved - 2*fat)/spc`，直到 `(clusters+2)*4 <= fat*sector_size`；FAT 需要 `clusters + 2` 项（0、1 保留项 + 簇 2..clusters+1），判定正确；上界用 `u64` 计算，无溢出。
17. **簇数上下限与规范一致**：`MIN_CLUSTERS = 65,525`、`MAX_CLUSTERS = 0x0FFFFFF5`（`src/fat32.rs:35-36`）。FAT32 的最大簇数/最大簇号常引用为 `0x0FFFFFF5` 个簇（簇号 2..0x0FFFFFF6；busybox `MAX_CLUST_CNT32 0x0FFFFFF5`，[busybox commit](https://lists.busybox.net/pipermail/busybox-cvs/2026-November/042608.html)）。`MAX_CLUSTERS` 在本项目可达的盘容量下几乎不会触发（512e 2TiB → 约 6709 万簇；4Kn 16TiB → 约 2.44 亿簇），防御性检查正确。
18. **32 位扇区上限处理正确**：`plan()` 拒绝 `total_sectors > u32::MAX`（`src/fat32.rs:57-59`），与 `BPB_TotSec32` 为 32 位一致；512 字节扇区理论最大约 2TiB（4,294,967,295 扇区），4Kn 理论最大约 16TiB。`BPB_TotSec32` 写入 `total_sectors as u32`，与上限匹配。
19. **1MiB 对齐实现正确**：`abs = hidden_sectors + reserved + 2*fat`，`pad = (align - abs % align) % align`，`reserved += pad`；再重算 `clusters`，并检查是否仍 ≥ MIN（`src/fat32.rs:88-96`）。复算表明 512/4096 扇区、1MiB–2TiB 及 4Kn 3–16TB 各种尺寸下数据区绝对偏移均为 1MiB 的整数倍；单测 `plan_values_are_consistent`（`src/fat32.rs:254-266`）也断言了 `(hidden + data_start) * ss % 1MiB == 0`。
20. **数据布局自洽**：`data_start = reserved + 2*fat`；`clusters = (total - reserved - 2*fat)/spc`；FAT 容量 ≥ clusters+2；`data_start + clusters*spc <= total`（尾部不足一簇的扇区不使用，正常）；复算通过（见附录 B）。`reserved` 初值 32 足够容纳 0/1/6/7 号引导/FSInfo 扇区；对齐后 reserved 仍 < 65535，可写入 `BPB_RsvdSecCnt`。
21. **簇大小默认值（>260MB 部分）与 Windows 表一致**：>260MB–8GB → 4KB、8–16GB → 8KB、16–32GB → 16KB、32GB–2TB → 32KB（`src/fat32.rs:39-50`），与 [How FAT Works 的 FAT32 默认簇表](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10)) 的 33MB–2TB 各档一致（32GB 以上 Windows 自带格式化不提供，但 32KB 是第三方工具/规范常用默认）。≤260MB 档使用 512B（Windows 默认 65–128MB→1KB、129–256MB→2KB），见 M-4 附注。
22. **标签清洗（native 路径）基本正确**：`fat32::sanitize_label`（`src/fat32.rs:107-117`）过滤非 ASCII、控制字符和 FAT 非法字符 `"*+,./:;<=>?[\\]|`，大写化，截断到 11 字节并去尾部空格；`label_bytes` 空时填 `NO NAME` 并以空格补齐（`src/fat32.rs:119-127`）。对 FAT 卷标合法字符集是安全的（略严于实际允许的 OEM 扩展字符，但不会生成非法卷标）。

### 1.5 4Kn 扇区适配（除簇大小策略外）

23. **扇区大小识别正确**：`usb::sector_size` 从 `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` 的 `DISK_GEOMETRY.BytesPerSector`（偏移 20）读取（`src/usb.rs:138-153`），范围校验 512..4096 且为 2 的幂，失败回落 512。`verify_disk` 会用实际句柄刷新 `sector_size`（`src/usb.rs:450-452`），后续 `lock_disk`/`write_partition_table`/`format_fat32` 均使用刷新后的值。
24. **4Kn 下的写入/布局无 512 字节硬编码**（除 CHS/SPT/Heads 等 legacy 字段）：
    - 物理盘写入：`write_lba` 按 `disk.sector_size` 换算偏移并做范围检查；`AlignedBuf` 4KiB 对齐；`write_zeros`/`zero_range` 以扇区为单位分块（`src/disk.rs:173-199`、`src/disk.rs:346-355`、`src/winutil.rs:127-146`）。
    - GPT：`table_sectors = 16384/ss`（4096 → 4 扇区），`first_usable = 2 + table_sectors`，备份表位于 `last_lba - table_sectors`，头/表长度均按 `ss`（`src/disk.rs:243-313`）。4Kn 下 16KiB 表正好 4 扇区，写入长度满足扇区对齐。
    - MBR/保护性 MBR：缓冲区 `ss` 字节，签名在 510，条目偏移 446；CHS 仅作兼容字段（`src/disk.rs:224-241,255-266`）。
    - FAT32：`BPB_BytsPerSec` 写 4096；`BPB_HiddSec=part_start`（4Kn 下为 256）；`BPB_SecPerClus=spc`（4Kn 下 1..16）；引导/FSInfo/备份位置按扇区号 0/1/6/7；根目录/簇按 `spc*ss` 计算；卷标项位于 `data_start`。均正确（`src/fat32.rs` 全文）。
25. **4Kn 的 1MiB 起始与数据区对齐正确**：`ALIGN_BYTES/ss` = 256 扇区；`hidden=256`；`plan` 对齐复算通过（3TB/4TB/16TB 4Kn 均 `aligned=true`，见附录 B）。
26. **4Kn MBR 告警文本不准确**：`formatter.rs:58-60` 对所有 `disk.size > 2TiB` 的 FAT32+MBR 提示“MBR 只能使用前 2TB”，但 4Kn 下 MBR 的 32 位 LBA × 4096 = 16TiB；且该提示只在 FAT32+MBR 触发。已并入 H-1 的影响说明（不单列）。

### 1.6 分区表（MBR/GPT）与布局读取

27. **MBR 分区项正确**：起始 LBA=2048（1MiB）、按 1MiB 向下取整、类型字节 FAT32=0x0C / NTFS|exFAT=0x07、活动标志 0x80、CHS 由 255 头/63 扇区换算并在 >1023 柱面时饱和为 `FE FF FF`、LBA 起始/长度 32 位（`src/disk.rs:224-241,357-367`）。单测 `lba_to_chs` 覆盖 2048 与 u32::MAX（`src/disk.rs:435-439`）。`0x0C` 是 FAT32 LBA 的正确类型，`0x07` 是 NTFS/exFAT 的常用类型。
28. **GPT 结构正确**：保护性 MBR 为 0xEE、起始 CHS 0/0/2、大小 `total-1`（截到 32 位）；128×128 字节分区项（类型 GUID `EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`、随机唯一 GUID、起止 LBA、UTF-16 名称“Windows USB”）；entries CRC32 覆盖 16KiB、header CRC32 覆盖 92 字节、revision 1.0、header size 92、MyLBA/AlternateLBA、FirstUsable/LastUsable、DiskGUID、EntriesLBA、128/128、backup 副本；写入顺序为备份表→备份头→主表→主头→PMBR，中途失败时不会出现“有主表无备份”的半成品（`src/disk.rs:243-313`）。与 [Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq) 及 UEFI GPT 定义一致。
29. **GPT 分区末尾 1MiB 对齐正确**：`part_end = (floor((last_usable+1)/align)*align) - 1`，`max(start)` 保护；`count = part_end-start+1` 后再次重算 `part_end`（`src/disk.rs:249-253`）。在未触发 u32 上限时，起止均 1MiB 对齐。
30. **布局解析偏移正确**：`diskinfo::read_layout_with` 的 `DRIVE_LAYOUT_INFORMATION_EX` 头 48 字节、`PARTITION_INFORMATION_EX` 144 字节步长，字段偏移（style 0、StartingOffset 8、PartitionLength 16、PartitionNumber 24、GPT type 32、GPT GUID 48、MBR type 32、BootIndicator 33）与 Microsoft Learn 的 [PARTITION_INFORMATION_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-partition_information_ex) / [DRIVE_LAYOUT_INFORMATION_EX](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-drive_layout_information_ex) 定义一致（注意新版增加了 `WORD PartitionOrdinal`，使 union 位于 32）。
31. **盘符 ↔ 分区关联方式基本正确**：`LetterIndex::build` 从盘符取得卷标/文件系统和 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`，再用“磁盘号 + 起始偏移”与分区项匹配（`src/diskinfo.rs:93-110,179-183`）；对已格式化卷正确。RAW 卷问题见 M-1。

### 1.7 锁盘、安全校验与整体流程

32. **整盘锁定流程正确**：`verify_disk`（保护盘、设备身份、程序盘、临时目录）→ `lock_disk` 先用只读句柄核对身份 → 再检查 `protected_disks()` → 枚举目标盘上所有卷（跨盘卷直接拒绝）→ 以 `GENERIC_READ|GENERIC_WRITE`、`FILE_SHARE_READ|FILE_SHARE_WRITE` 打开卷并 `FSCTL_LOCK_VOLUME`（非 USB strict 失败中止；USB 最多重试 10 次后记录“将强制卸载”）→ `FSCTL_DISMOUNT_VOLUME` → 最后以 `GENERIC_READ|GENERIC_WRITE + FILE_FLAG_NO_BUFFERING + FILE_FLAG_WRITE_THROUGH` 打开物理盘，并在该最终句柄上再次 `check_identity` → 尝试对物理盘加锁（`src/disk.rs:117-166`）。与 [FSCTL_LOCK_VOLUME 文档](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume)（卷有打开文件/系统卷/页面文件时失败；锁需 share read/write 的卷句柄）一致；顺序与 README 的“写前二次核对且在最终写句柄上再核对”一致（整盘 FAT32 路径）。
33. **跨盘卷检查正确**：`volumes_on_disk` 只要发现某卷的 extents 同时涉及目标盘和另一块盘就返回 Err（`src/disk.rs:91-108`）；`lock_disk` 在卸载前调用，`partition()` 用 `letter_disks_checked` 要求盘符仅位于所选磁盘（`src/formatter.rs:98-101`），均 fail-closed。
34. **受保护盘判定 fail-closed 正确**：`protected_disks_inner` 解析 Windows 目录、`%SystemDrive%`、程序所在盘；任何一项无法解析则 `enumerate_all` 全部标为受保护、`verify_disk` 拒绝；系统盘为 VHD 时也拒绝；引导分区在其它非 USB 盘上时保护承载盘（`src/usb.rs:266-345,431-455`）。`formatter::run_inner` 与 `format_page` 均据此拒绝受保护盘（`src/formatter.rs:47-50`、`src/app/format_page.rs:248-270`）。
35. **整盘流程的 FAT32/非 FAT32 分支正确**：FAT32 走 native formatter（写分区表后立即格式化，不再调 FormatEx）；NTFS/exFAT 写分区表后等待系统挂载 RAW 新分区（`require_fs=false`），再对盘符根调用 FormatEx（`src/formatter.rs:76-89`）。FAT32 等待 `read_dir` 成功以确认文件系统就绪；`mount_partition` 在 4s 后手动用 `SetVolumeMountPointW` 分配盘符，40s 超时（`src/disk.rs:392-424`）。
36. **整盘/分区进度映射与 stage 设置合理**：FAT32 0.2–0.8、NTFS/exFAT 0.85–0.98、挂载 0.82；分区模式 0.1–0.98；`format_with_progress` 将回调百分比映射到进度条（`src/formatter.rs:76-91,121-124,135-145`）。
37. **分区模式预检合理**：盘符→磁盘检查 → FAT32 32GB 检查 → `Handle::open_rw("\\\\.\\X:")` + `FSCTL_LOCK_VOLUME` 预检（失败提示“正在被其他程序使用”）→ FormatEx（`src/formatter.rs:94-124`）。预检与 [FSCTL_LOCK_VOLUME 文档](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume) 的语义一致。
38. **UI 安全交互正确**：磁盘工具列出全部本地盘、受保护盘只读；非 USB 盘必须勾选确认；整盘确认框列出将被删除的所有分区；`format_missing` 在受保护/未勾选/未选分区时禁用按钮（`src/app/format_page.rs:154-198,247-270,318-320,343-361,399-454`）。整盘/分区/受保护/非 USB 的提示顺序核对无逻辑错误。
39. **单任务与 SERIAL 保护**：UI `busy()` 期间不允许开始新任务、不扫描磁盘、不允许关窗（`src/app.rs:280-297,335-373,400-420`）；`start_job` 同一时刻只有一个 worker；`fmt::SERIAL` 保证 FormatEx 不并发（`src/fmt.rs:46-47,84`）。`format_with_progress` 在工作线程跑 FormatEx，主线程轮询进度；回调只锁 `STATE`、不锁 `SERIAL`，无锁序反转/死锁（静态核对）。
40. **单元测试覆盖的方面**：`fat32::plan_values_are_consistent` 覆盖 8/16/32/64/128/256/1000GB、512/4096 扇区，断言簇数范围、FAT 容量、数据区边界、1MiB 对齐、reserved≥32；`format_writes_valid_structures` 覆盖 64MiB 镜像的 BPB 签名、FAT32 类型串、卷标、FAT 表位置、备份相等、FAT 前三项、根目录卷标项与零填充；`label_sanitizing` 覆盖非法字符与中文；GPT CRC32、CHS、GUID 格式化也有单测（`src/fat32.rs:253-304`、`src/disk.rs:430-439`、`src/diskinfo.rs:327-331`）。这些测试与静态核对结果一致。

---

## 2. 问题清单

> 级别：**高**=功能不可用/容量损失/数据风险/核心需求未达；**中**=明显功能缺陷、兼容性风险或安全边界缺口；**低**=体验、文档、边角或维护性问题。
> 置信度：高=代码/算术/官方资料可直接证明；中=有参考实现或间接证据，需实机确认；低=推测。
> 位置格式：`file:line`（行号以当前工作区文件为准）。

### H-1（高 / 高）：GPT 整盘重建在 >2TiB 磁盘上把所有文件系统分区截到 2TiB（512e）

- **位置**：`src/disk.rs:225`（MBR 的 `min(u32::MAX)`）、`src/disk.rs:252`（GPT 的 `count = (...).min(u32::MAX as u64)`）；`src/formatter.rs:58-60`（告警条件）；`src/disk.rs:243-253`；调用方 `src/formatter.rs:66-74`、`src/writer.rs:194-206`。
- **问题**：`write_partition_table` 与文件系统无关地把分区扇区数上限设为 `u32::MAX`。对 GPT 而言，分区表本身是 64 位 LBA（[GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)：GPT 理论可达 2^64 逻辑块），只有 FAT32 的 `BPB_TotSec32` 才需要 32 位扇区数。结果：
  - 4TB 512e 磁盘（总 7,812,500,000 扇区）做 GPT 整盘重建，`count = 4,294,967,295`，分区仅 **2,199,023,255,040 字节（约 2.0 TiB，占整盘 54.98%）**，末尾 1,800,975,696,384 字节（约 1.80 TB）**未分区**；**NTFS/exFAT 同样被截断**，并非只影响 FAT32。
  - 18TB 4Kn 磁盘：上限为 `u32::MAX` 扇区 × 4096 = 16TiB，仅覆盖 97.73%，余约 407.8 GB 未用。
  - 2TiB 及以下的 512e 盘（含 2TB 标称盘）不受影响。
  - 告警只在 `fs == Fat32 && scheme == Mbr && disk.size > 2TiB` 时输出（`src/formatter.rs:58-60`）：GPT+FAT32 >2TiB 无告警；MBR+NTFS/exFAT >2TiB 无告警；4Kn+MBR >2TiB 的“只能使用前 2TB”文本本身不准确（4Kn 下 MBR 可寻址 16TiB）。
  - 整盘确认框只说“重建为一个 {fs} 的 {GPT/MBR} 分区”，不显示实际新分区大小（`src/app/format_page.rs:428-434`），用户难以察觉只得到一半容量；日志虽打印分区大小，但不醒目。
- **影响**：常见 4TB/6TB/8TB 外置/内置 512e 盘“整盘重建”后容量大幅缩水且没有任何错误；NTFS/exFAT 用户本可拥有完整 4TB 单分区。删除所有旧分区后只建 2TiB 分区，剩余空间白白闲置；若用户按“整盘重建”理解，会误以为已用满磁盘。与 `formatter.rs:15` 注释“建立一个占满磁盘的分区”直接矛盾。属于核心功能缺陷，故定为高。
- **证据**：
  - 代码：`src/disk.rs:225,252`、`src/formatter.rs:58-60`；复算见附录 B。
  - MBR 2^32 扇区限制：[Maximum Volume Sizes](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10))（“partition tables are limited to 2^32 sectors”）；GPT 64 位 LBA：[Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)。
  - FAT32 `BPB_TotSec32` 为 32 位：[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))；FAT32 512e 上限 2TB、4Kn 上限 16TB：FAT32 规范/公开资料及 [Microsoft Insider 公告](https://blogs.windows.com/windows-insider/2026/04/10/announcing-windows-11-insider-preview-build-26300-8170-dev-channel/)。
- **修复建议**：
  1. 让 `write_partition_table` 接收“最大分区扇区数/文件系统”而非全局 `u32::MAX`：
     - MBR：始终 ≤ `u32::MAX` 扇区（32 位 LBA 硬限制）。
     - GPT + FAT32：≤ `u32::MAX` 扇区（`BPB_TotSec32`；512e 约 2TiB、4Kn 约 16TiB）。
     - GPT + NTFS/exFAT：不设 u32 上限，分区末尾只受 `last_usable`（u64）限制。
     - 若 FAT32 无法覆盖整盘：创建第二个分区覆盖余量（并说明），或给出明确错误/选项；至少在 GPT+FAT32 时也输出告警。
  2. 修正告警：MBR 的 2TiB 限制与文件系统无关（NTFS/exFAT 也受限），4Kn 下按 16TiB 表述；GPT+FAT32 超 2TiB 单独提示。
  3. 确认框显示“新分区实际大小/起始偏移”，并在日志中用 `human_size` 明确标出未分配空间。
  4. 增加测试：4TB 512e GPT（NTFS/exFAT/FAT32）、18TB 4Kn、2TiB 512e；断言 `part_end <= last_usable`、非 FAT32 覆盖整盘、FAT32 不超出 32 位扇区且余量有处理。

### M-1（中 / 中高）：RAW 分区在“仅格式化分区”中不可选/不可格式化

- **位置**：`src/diskinfo.rs:201-230`（`letter_map` 仅在 `GetVolumeInformationW` 成功时收录盘符）、`src/diskinfo.rs:179-183`（按 `LetterIndex` 匹配分区盘符）、`src/app/format_page.rs:278`（只列出 `p.letter.is_some()` 的分区）、`src/app/format_page.rs:296`（“RAW” 显示分支实际不可达）、`src/formatter.rs:103-108`（注释称“RAW 卷读不到卷容量”并回退 `volume_size`）。
- **问题**：
  - `letter_map()` 对每个盘符调用 `GetVolumeInformationW`，**仅在成功时**加入索引（`src/diskinfo.rs:213-227`）。RAW（未格式化/文件系统损坏）卷上该调用失败（ERROR_UNRECOGNIZED_VOLUME；ReactOS 的 format 克隆也专门处理该错误，[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c)），因此 RAW 分区在 `PartEntry` 中 `letter = None`。
  - UI 的分区芯片只遍历 `p.letter.is_some()`（`src/app/format_page.rs:278`），RAW 分区不会出现；页面只提示“该磁盘上没有已分配盘符的分区；请改用整盘重建”（`src/app/format_page.rs:306-310`）。
  - 即使绕过 UI 直接调用 `formatter::partition(letter)`，`size` 回退先查 `diskinfo::read_layout` 中该字母的分区长度（RAW 无 letter → 找不到），再回退 `volume_size()` 调 `GetDiskFreeSpaceExW`；RAW 卷通常也失败/返回 0 → 被 `size == 0` 拒绝（`src/formatter.rs:103-111,126-132`）。
  - 因此 `formatter.rs:104` 的“以分区长度判断（RAW 卷读不到卷容量）”意图落空；`format_page.rs:296` 的“RAW”显示也基本是死代码。
- **影响**：在“仅格式化某个分区”场景中，RAW 分区（新分区未格式化、意外掉电/文件系统损坏、第三方工具留下 RAW 分区）无法使用该工具恢复；用户只能“整盘重建”（会删除同盘其他分区），与需求 F2“只格式化某个分区”及产品定位冲突。对于修复损坏卷、保留其他分区数据的场景，这是明显功能缺口。
- **证据**：
  - 代码：上述位置。
  - `GetVolumeInformationW` 在未识别卷上失败：[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c) 对 `ERROR_UNRECOGNIZED_VOLUME` 的处理；[GetVolumeInformationW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationw) “未能取得全部信息时返回 0”。社区也有 RAW 卷上 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 返回 1005 的报告（[Microsoft Q&A](https://learn.microsoft.com/en-us/answers/questions/600061/how-to-list-all-physical-drives-and-find-there-dri)），说明不能只依赖单一 IOCTL。
  - 本机无 RAW 卷，未实测；置信度中高。
- **修复建议**：
  1. 将“卷枚举/盘符↔磁盘映射”与“文件系统识别”解耦：用 `FindFirstVolumeW`/`GetVolumePathNamesForVolumeNameW` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`（或 `GetVolumeNameForVolumeMountPointW` + extents）建立盘符与分区 offset 的映射，即使 `GetVolumeInformationW` 失败也保留该盘符，`fs` 留空显示 RAW。
  2. `PartEntry` 的 `length` 已有 `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` 数据，FAT32 32GB 检查直接用 `p.length`；若 layout 无该盘符，再用卷句柄的 `IOCTL_DISK_GET_LENGTH_INFO`/`IOCTL_DISK_GET_PARTITION_INFO_EX`，不要依赖 `GetDiskFreeSpaceExW`（RAW 下会失败）。
  3. UI 允许选择 RAW 分区并显示“RAW · 容量”，确认框显示大小/偏移；`format_page` 的 RAW 分支应真正可用。
  4. 增加 RAW 分区测试（可用 `diskpart` 建分区不格式化，或 VHD 手工写 MBR）。
  5. 注意：部分 RAW 介质上 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 也可能失败（社区报告）；需要 `GetVolumeNameForVolumeMountPointW`/`QueryDosDevice` 或直接按 `\\.\X:` 打开卷 + `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` 匹配 offset 的兜底方案；实机验证（V-2）。

### M-2（中 / 中）：分区模式 FAT32 的 32GB 硬编码已过时；需求/文档表述不准确

- **位置**：`src/formatter.rs:103-112`（`size > 32*1024^3` 直接拒绝）；`src/app/format_page.rs:205`（标题“FAT32 不受 32GB 限制”）、`src/app/format_page.rs:321-323`（提示“Windows 自带的分区格式化不支持 32GB 以上”）；`src/fmt.rs:1-2`（模块注释“FAT32(≤32GB)”）；`README.md:15,46`、`docs/REQUIREMENTS.md:43,74`。
- **问题**：
  - 代码把“Windows 自带格式化 32GB 上限”写死为分区模式的硬拒绝；只有整盘重建走 native `fat32.rs` 才能超过 32GB。
  - **2026-04-10** Microsoft 官方 Windows Insider 博客宣布：“We’re increasing the size limit for formatting FAT32 volumes **via the command line** from 32GB to 2TB”（Dev 26300.8170 / Beta 26220.8165；[官方博客](https://blogs.windows.com/windows-insider/2026/04/10/announcing-windows-11-insider-preview-build-26300-8170-dev-channel/)）。多家媒体指出 **GUI 仍保留 32GB 上限**（[StorageNewsletter](https://www.storagenewsletter.com/2026/06/19/microsoft-breaks-past-fat32s-32gb-barrier-extending-support-up-to-2tb/)）。截至 2026-12-15，公开资料仅确认 Insider 通道（另有更早 Canary 版本）的改动；是否已进入稳定版、以及 `fmifs!FormatEx`（而非 `format.com` 的检查层）是否同步放宽，均未确认。
  - 需求 F2 将“FAT32 不受 32GB 限制”作为磁盘工具的能力描述；README 第 46 行的“自写 FAT32 格式化器不受 32GB 限制”也只在整盘重建路径成立。用户选择“仅格式化分区”时会遇到 32GB 拒绝，并被建议改用“整盘重建”——在 >2TiB 盘上该建议还会触发 H-1（只得到 2TiB 分区）。
- **影响**：在已支持 >32GB FAT32 的 Windows 11 Insider（及未来稳定版）上，RBoot 仍拒绝用户合法的分区 FAT32 格式化；用户被迫使用破坏性更大的整盘重建，或改用第三方工具。文档/UI 的“FAT32 不受 32GB 限制”与实际行为不一致，降低可信度。另一方面，若 FormatEx 仍执行 32GB 限制，直接删除检查会得到不明确的 fmifs 错误；需要按版本策略处理。
- **证据**：
  - 代码位置如上；[Windows Insider 官方博客](https://blogs.windows.com/windows-insider/2026/04/10/announcing-windows-11-insider-preview-build-26300-8170-dev-channel/)；[StorageNewsletter 汇总（GUI 仍 32GB）](https://www.storagenewsletter.com/2026/06/19/microsoft-breaks-past-fat32s-32gb-barrier-extending-support-up-to-2tb/)。
  - 旧版限制与“可挂载他人创建的 >32GB FAT32”：[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))、[File Systems](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938921(v=technet.10))。
  - 本机 Windows 10 19045，无法测试新版本行为；置信度中（官方公告确认 CLI，FormatEx 是否跟随未确认）。
- **修复建议**：
  1. 不要仅凭固定 32GB 直接拒绝。可先判断系统版本/功能开关；更稳妥的是**尝试调用 FormatEx**，若因大小被拒绝再给出明确错误（并区分“Windows 版本不支持”与“FAT32 2TiB 硬限制”）。
  2. FAT32 的硬上限是 `BPB_TotSec32`（512e 约 2TiB；4Kn 约 16TiB），超过此值才应无条件拒绝。
  3. 更新 UI 提示与 README/REQUIREMENTS：区分“整盘重建（native，可 >32GB）”“仅格式化分区（FormatEx，取决于 Windows 版本）”；在确认框中显示实际限制。
  4. 实机验证 V-1：在 26300.8170+/26220.8165+（或后续稳定版）上，用 `format E: /fs:fat32`、Explorer、以及 RBoot 三种路径格式化 40GB/1TB 分区，比较结果；若 FormatEx 仍限 32GB，则保留检查但更新文案，并考虑对 >32GB 分区 FAT32 提供 native 单分区格式化路径（只写分区内数据、不动分区表）。

### M-3（中 / 中）：FormatEx 会改写 MBR 并可能去掉 FAT32 的 LBA 属性；RBoot 未校正分区类型

- **位置**：`src/formatter.rs:94-124`（分区模式调用 FormatEx 后未再读/改分区表）；`src/formatter.rs:86-89`（整盘 NTFS/exFAT 调 FormatEx 后未校验）；`src/fmt.rs:83-110`（FormatEx 封装）；`src/disk.rs:224-241`（仅整盘 FAT32 native 路径写 0x0C）。
- **问题**：
  - Rufus 在 `WriteMBR` 中明确注释：**“FormatEx rewrites the MBR and removes the LBA attribute of FAT16 and FAT32 partitions - we need to correct this in the MBR”**，并在格式化后读取 MBR，把 FAT32 分区类型强制改回 `0x0C`（FAT16 改 `0x0E`）（[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)，`WriteMBR` 约 785–817 行）。
  - RBoot 的**分区模式**在 FormatEx 之后不读 MBR、不修正类型：若把现有分区格式化为 FAT32，MBR 类型可能变成 `0x0B`（FAT32 CHS，无 LBA）或其他旧值，而不是 `0x0C`；若从 FAT32 格式化为 NTFS/exFAT，类型是否被 FormatEx 更新为 `0x07` 也未校验（VDS 文档称 NTFS 会把 OEM 分区类型改为 0x07，[IVdsVolumeMF2::FormatEx](https://learn.microsoft.com/en-us/windows/win32/api/vds/nf-vds-ivdsvolumemf2-formatex)，但 fmifs 直调不完全等同 VDS）。
  - **整盘 NTFS/exFAT** 也一样：`write_partition_table` 已写 `0x07`（MBR）或 Basic Data（GPT），随后 FormatEx 可能再次改写 MBR；RBoot 没有像 Rufus 那样在格式化后复查/修正。GPT 的 Basic Data 类型 GUID 是否被 FormatEx 改动也未验证。
  - 整盘 FAT32 走 native formatter，不经过 FormatEx，`0x0C` 是 RBoot 自己写的，无此问题。
- **影响**：分区模式 FAT32 的 MBR 类型可能不是 `0x0C`，导致其他操作系统/工具/旧固件误判（如把 >8GB 分区当成 CHS FAT32），或与 `diskinfo` 显示的“FAT”类型不一致；GPT 分区类型若被改写则更严重（但当前无证据，需验证）。也可能解释“格式化后盘符/属性变化”类问题。无直接数据丢失，但属于磁盘格式语义错误。
- **证据**：
  - [Rufus format.c `WriteMBR`](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)（注释与 0x0C/0x0E 修正）；[IVdsVolumeMF2::FormatEx](https://learn.microsoft.com/en-us/windows/win32/api/vds/nf-vds-ivdsvolumemf2-formatex) 备注（OEM 分区格式化后类型变化规则）。
  - 本机无真实格式化测试；置信度中。备注：Rufus 只修 MBR，不修 GPT，说明其经验中 FormatEx 对 GPT 的破坏不明显，但仍应验证。
- **修复建议**：
  1. FormatEx 返回成功后，重新读取物理盘分区表（MBR 扇区 0 或 `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`）：对 MBR，按目标文件系统强制设置分区类型 `FAT32→0x0C`、`NTFS/exFAT→0x07`，并保留其他分区项与活动标志；对 GPT，确认目标分区类型 GUID 仍为 Basic Data、保护性 MBR 仍为 0xEE，必要时恢复/修正。
  2. 在整盘 NTFS/exFAT 路径同样执行一次校验；失败则记录警告或报错（磁盘已格式化但分区表属性异常）。
  3. 在分区模式中，如果用户选中的是 MBR 分区且目标为 FAT32，也可考虑用 native `fat32` 逻辑只写分区内数据区（需扩展 `format_fat32` 支持“不重建分区表”的按分区格式化），从根源避免 FormatEx 改写 MBR；同时保留对 >32GB 的支持（与 M-2 相关）。
  4. 增加端到端测试：MBR 盘上 format FAT32/NTFS，读回 MBR 类型；GPT 盘上确认分区 GUID/PMBR。

### M-4（中 / 高）：4Kn >2TiB 的 FAT32 使用 64KB 簇；簇大小策略与 4Kn 边界不一致，且无 4Kn 测试

- **位置**：`src/fat32.rs:39-50`（`cluster_bytes_for`）、`src/fat32.rs:61`（`spc` 计算）、`src/fat32.rs:84-87`（超 MAX 时 `spc *= 2`）；测试 `src/fat32.rs:253-266` 仅 512/4096 的 8–1000GB。
- **问题**：
  - `cluster_bytes_for` 按“卷字节数 > 2048GB → 65536（64KB）”选择；512e 在 >2TiB 被 M-2/H-1 的 u32 限制挡住，但 **4Kn 3TB/4TB/8TB/16TB 卷会得到 `spc=16`、簇 64KB**（复算：3TB 4Kn → 64KB 簇、约 4577 万簇、FAT 约 183MB/份；16TB 4Kn → 64KB、约 2.44 亿簇、FAT 约 976MB/份）。
  - Microsoft 文档：FAT32 簇可为 1–128 扇区（512B–64KB），但 **“The use of 64 KB clusters in FAT32 can lead to compatibility problems with certain programs. The maximum recommended size cluster for a FAT32 volume is 32 KB.”**（[File Systems](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938921(v=technet.10))）；Windows 2000 的 Format 对 64KB 簇会告警（[Maximum Volume Sizes](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10))）。64KB 簇虽合法，但并非首选的兼容配置。
  - 在 4Kn 下，32KB 簇可支持到约 8.8TB（约 8.0TiB；268,435,445 簇 × 32KB）；3–8TB 4Kn 完全可以/应该用 32KB 簇，而当前按字节阈值直接跳到 64KB。只有 >约 8.8TB（8.0TiB）的 4Kn 卷才需要 64KB 才能不超最大簇数。
  - 其他策略差异（非错误，但值得记录）：65–260MB 的卷使用 512B 簇（Windows 默认 1–2KB，[How FAT Works 表](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))；当前实现会产生更多簇/更大 FAT，例如 260MiB 分区 522,240 簇、FAT 约 2.13MB/份）；4Kn 下因最小 4KB 簇，约 257MiB 以下的分区无法 FAT32（256MiB 分区 65,536 扇区 → 65,376 簇被拒；最小约 65,781 扇区 ≈ 256.96MiB；符合几何限制，但错误信息未解释最小容量）。
  - `plan` 仅有 256GB 4Kn 用例；native FAT32 格式化（引导扇区双签名、备份、FSInfo、1MiB 对齐）在 4Kn 下没有单测，也没有端到端验证；4Kn >2TiB 大容量路径完全未测。
- **影响**：4Kn 大容量 FAT32 卷在部分设备/工具/旧系统上可能出现兼容问题（64KB 簇）；FAT 表更大、元数据清零更慢（16TB 4Kn 需清零约 1.95GB）；用户无法选择 32KB 簇。对于 3–8TB 4Kn 盘，这是可避免的兼容性折中。
- **证据**：
  - [File Systems（64KB 簇兼容性、最大推荐 32KB）](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938921(v=technet.10))；[Maximum Volume Sizes（64KB 簇告警）](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10))；[How FAT Works 默认簇表](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))。
  - 簇数上限与 4Kn 换算：`MAX_CLUSTERS=0x0FFFFFF5`（见 1.4）与附录 B 复算；本机无 4Kn 盘，未实测。
- **修复建议**：
  1. 簇大小选择改为“以 32KB 为首选，按簇数上限决定是否升到 64KB”：例如先按卷大小选 ≤32KB 的 spc，若 `clusters > MAX_CLUSTERS` 再翻倍到 64KB；4Kn 3–8TB 使用 32KB（spc=8），>约 8.8TB（8.0TiB）才用 64KB（spc=16）。512e 保持 32KB。
  2. 可选：让用户显式指定簇大小（至少 FAT32 整盘路径），或在 UI/日志中显示实际簇大小与簇数。
  3. 对 65–260MB 档，考虑与 Windows 默认对齐（65–128MB→1KB、129–256MB→2KB）或至少在文档说明当前 512B 策略是性能/兼容取舍；对 <约 257MiB 的 4Kn 卷在错误信息中说明最小容量。
  4. 增加 4Kn 单测与 VHDX 端到端：3TB/4TB/16TB 4Kn，断言 spc/簇大小、簇数、FAT 大小、1MiB 对齐、Windows 挂载/chkdsk（V-5）。

### M-5（中 / 高）：格式化目标身份复核缺口（分区模式盘符重映射 + 整盘 NTFS/exFAT 释放锁后 FormatEx）

- **位置**：`src/app/format_page.rs:278-310`（分区选择仅 `part_letter: Option<char>`）、`src/app/format_page.rs:436`（确认框只显示盘符）、`src/formatter.rs:94-101`（只检查盘符当前所在磁盘集合）、`src/formatter.rs:113-122`（预锁句柄在 FormatEx 前释放）、`src/formatter.rs:80-88`（整盘 NTFS/exFAT 在 `drop(locked)` 后才 mount + FormatEx）。
- **问题**：
  - **分区模式**：UI 只保存盘符；`formatter::partition` 只验证 `letter_disks_checked(letter) == [disk.number]`，不验证该盘符当前对应的分区 **offset/长度/标签** 是否与用户在界面看到/确认的一致。确认框只有“分区 E: 上的所有数据将被永久删除”，不显示分区大小、偏移、标签（`format_page.rs:436`）。若在界面刷新与确认之间盘符被重新分配（例如另一进程/磁盘管理改变盘符，或同一磁盘上分区顺序变化），可能格式化到同盘上的另一个分区。两次检查之间还存在预锁句柄被丢弃的窗口（`formatter.rs:113-119`）。
  - **整盘 NTFS/exFAT**：`lock_disk` 在最终物理盘句柄上二次核对身份后，`whole()` 执行 `flush/refresh/drop(locked)`（`formatter.rs:80-82`）；随后 `mount_partition` 只按“磁盘号 + 起始偏移”找卷，并直接对返回的盘符根调用 FormatEx（`formatter.rs:86-89`）。从 drop 到 FormatEx 之间不再核对设备身份；若设备被拔出/替换且磁盘号被复用，存在格式化到非预期卷的理论窗口。整盘 FAT32 路径在该窗口后不再写盘，风险较低。
  - GPT FAQ 明确：“There is no inherent mapping between drive letter and partition... A basic data partition must be identified by its partition GUID.”（[Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)）当前实现仅用盘符/磁盘号，与这一原则有差距。
- **影响**：低概率但高后果（误格式化同盘其他分区或替换盘上的卷）；与项目“安全第一 / 写前二次核对”的承诺不完全一致，尤其是在 `try_close`/`README` 强调的最终句柄核对之外，FormatEx 发生在锁释放之后。
- **证据**：上述代码；[Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)；[FSCTL_LOCK_VOLUME](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume)（锁在句柄关闭后释放；预锁句柄在格式化前释放是参考实现常见做法，但应至少做身份复核）。置信度高（代码事实）；实际可利用性低，需 V-8 验证。
- **修复建议**：
  1. UI 选择分区时保存 `(disk, partition_offset, partition_length, part_guid/mbr_type, fs, label)`；确认框显示大小/偏移/标签。
  2. `FormatOptions::Partition` 携带期望 offset/length（或 GUID）；`formatter::partition` 在格式化前重新 `read_layout`、打开盘符卷取 extents，要求 offset/length 与选择一致，否则拒绝；最好在确认对话框弹出时生成“目标快照”，执行时比对。
  3. 整盘 NTFS/exFAT：`mount_partition` 返回后，重新以只读句柄打开目标物理盘并 `usb::check_identity`（型号/序列号/容量/总线），并校验新卷 extents 的起始偏移与分区表一致，再调用 FormatEx；若发现变化则中止并报告。
  4. 可选：对分区模式先打开卷句柄并记录 extents，在 FormatEx 前重新核对；与预锁检查合并以缩小窗口。
  5. 记录“最终写入目标”的盘符、GUID/offset、磁盘身份到日志，便于事后审计。

### M-6（中 / 中）：FormatEx 回调恒返回 TRUE，错误命令未中止/未完整处理

- **位置**：`src/fmt.rs:49-57`（只定义 5 个命令常量）、`src/fmt.rs:59-80`（`_ => {}`、末尾 `1`）、`src/fmt.rs:103-109`（仅按 `done && ok` 判定）。
- **问题**：
  - 回调对 `VOLUME_IN_USE (8)`、`INSUFFICIENT_RIGHTS (6)` 只 push 字符串，仍返回 `1`（TRUE）；`FCC_MEDIA_WRITE_PROTECTED (7)`、`FCC_CANT_QUICK_FORMAT (9)`、`FCC_BAD_LABEL (12)`、`FCC_CLUSTER_SIZE_TOO_SMALL/TOO_BIG (16/17)`、`FCC_VOLUME_TOO_SMALL/TOO_BIG (18/19)` 等错误命令完全忽略；`FSNOTSUPPORTED`（ReactOS 名）也忽略。
  - 参考实现：Rufus 的回调注释“Return FALSE to halt operations”，对所有错误命令设置错误并最终返回 FALSE；ReactOS 的 Formatx 对 `INSUFFICIENTRIGHTS`、`FSNOTSUPPORTED`、`VOLUMEINUSE`、`CLUSTERSIZETOOSMALL` 等明确 `return FALSE`（[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)、[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c)）。
  - RBoot 始终返回 TRUE 时，Windows fmifs 是否立即中止/继续重试/循环，未公开；但至少错误提示可能退化为“格式化失败 + 最后一条输出”，用户无法看到具体错误；某些错误（如 CANT_QUICK_FORMAT）本可降级为完整格式化或明确提示。
  - 命令 6 在 ReactOS 叫 INSUFFICIENTRIGHTS、Rufus 叫 ACCESS_DENIED，RBoot 映射为“权限不足”可接受；但 7/9/12/16-19 完全未处理。
- **影响**：错误路径行为不确定；可能出现重复回调、无谓等待或错误信息不明确；在卷被占用/写保护/标签非法等常见场景下用户体验与可靠性下降。无直接数据风险（格式化本身已失败）。
- **证据**：[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)（`FormatExCallback` 返回 FALSE、错误命令表）；[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c)；[ReactOS fmifs.h](https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h)（命令枚举）。置信度中（Windows fmifs 对返回值的确切处理未公开）。
- **修复建议**：
  1. 补全命令表（0..19，按 ReactOS/Rufus 命名），为每个错误命令记录明确中文信息与状态码。
  2. 错误命令返回 `0`（FALSE）请求中止；`DONE` 记录成功/失败；`PROGRESS`/`STRUCTUREPROGRESS`/`OUTPUT` 返回 TRUE。
  3. 对 `CANT_QUICK_FORMAT`（9）可提示用户“快速格式化不支持，是否完整格式化”；对 `BAD_LABEL`（12）提示标签非法；对 `VOLUME_TOO_*`/`CLUSTER_SIZE_*` 提示大小/簇不支持。
  4. 结合取消标志（M-7），在取消时返回 FALSE。
  5. 实机验证 V-6：卷占用、写保护、非法标签、显式簇大小等场景，抓取完整回调序列，比较返回 TRUE/FALSE 的行为。

### M-7（中 / 高）：取消、进度与超时不一致；长时间格式化不可取消/可能无限等待

- **位置**：`src/formatter.rs:64,83,120`（仅 3 处 `check_cancel`）、`src/formatter.rs:135-145`（`format_with_progress` 无取消/超时）、`src/fat32.rs:190-231`（清零/写入无取消检查）、`src/app.rs:284-297`（关窗提示“格式化…无法取消”）、`src/app/common.rs:430-436`（取消按钮始终可点）。
- **问题**：
  - `format_fat32` 在清零两份 FAT + 保留区 + 根目录簇时（2TiB 512e 约 538MB、16TB 4Kn 约 1.95GB，见附录 B）没有取消检查点；`format_with_progress` 在 FormatEx 运行期间也不检查取消，且没有超时/看门狗（`while !h.is_finished()` 无限等）。
  - 取消结果不一致：
    - **分区模式**：取消发生在 FormatEx 期间 → `format_with_progress` 返回成功，随后 `partition()` 直接 `sh.set("完成")` 并返回 Ok（`formatter.rs:120-124`）；UI 显示“格式化完成”，取消被静默忽略。
    - **整盘 FAT32**：取消发生在 native 格式化期间 → 格式化完成后 `check_cancel`（`formatter.rs:83`）返回 Err“操作已取消。”，但磁盘已经被完全格式化；用户若以为“取消=没动”，会误判数据状态。
    - **整盘 NTFS/exFAT**：`check_cancel` 在 line 83（mount 之前）之后不再检查；取消发生在 FormatEx 期间 → 返回 Ok，取消被忽略。
  - 取消按钮点击后仅设置 `sh.cancel=true` 并写日志“正在取消…”（`common.rs:430-436`），对格式阶段没有实际效果；`try_close` 又提示“格式化…无法取消”。用户看到“正在取消…”但最终“完成”或“已取消”均可能，语义混乱。
  - 整盘 FAT32 清零若取消后返回“已取消”，没有说明“磁盘已被清除”；与 README“可中断可取消”的总体原则部分冲突。
- **影响**：大容量/慢速盘上用户无法中止长时间操作（只能等待或强杀进程，强杀可能留下半格式化磁盘）；取消状态与实际磁盘状态可能相反，导致误操作/误判；FormatEx 若挂起（设备拔出、驱动异常），界面会永久停在进度条且无法关闭窗口（`try_close` 阻止关窗）。属于可靠性与安全可用性问题。
- **证据**：代码位置；[FSCTL_LOCK_VOLUME](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume) 不涉及；[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c) 的回调返回 FALSE 可用于取消（`CHECK_FOR_USER_CANCEL` 等）。置信度高（代码事实）。
- **修复建议**：
  1. 为 `fat32::format` 增加 `cancel: &AtomicBool`（或闭包）参数，在清零/写元数据循环（`write_zeros` 每 4MiB 块）检查；取消时返回明确的“已取消（磁盘可能已被清除/部分格式化）”错误。
  2. 将取消标志传入 FormatEx 回调：取消时返回 FALSE 中止（注意部分格式化的风险），或至少让 `format_with_progress` 在取消后不再等待并返回“已取消（格式化可能已完成/未完成）”的明确状态；不要静默返回 Ok。
  3. 增加超时/看门狗（如无进度超过 N 秒/总时长上限时提示“格式化无响应”，允许关闭或强制结束）；至少让窗口可响应。
  4. 统一取消语义：在取消发生且已开始写盘时，明确告知“已取消，但磁盘/分区已被清除或部分格式化，请重新格式化”；`try_close` 文案与按钮行为一致（可禁用取消或标注“无法取消”）。
  5. 进度状态改为每次调用独立（见 L-8），避免旧百分比干扰。

### L-1（低 / 高）：`TEXTOUTPUT.Output` 按 UTF-8 解码（实际为 OEM/ANSI）；`Lines` 类型注释错误、x86 偏移不安全

- **位置**：`src/fmt.rs:69-76`（注释 70、偏移 8 第 71 行、`CStr::from_ptr`/`to_string_lossy` 73-74 行）。
- **问题**：
  - fmifs 的 `TEXTOUTPUT.Output` 是 `PCHAR`/`CHAR*`，按系统 OEM 代码页（如中文 Windows 的 CP936）编码；Rufus 用 `MultiByteToWideChar(CP_OEMCP, ...)` 转 UTF-8（[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c) `OutputUTF8Message`），ReactOS formatx 用 `ConPrintf("%S", output->Output)` 按 ANSI 输出（[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c)）。RBoot 用 `CStr::to_string_lossy()` 把字节当 UTF-8，本地化文本会变成乱码/替换符。
  - `TEXTOUTPUT` 在 ReactOS/Rufus 中为 `{ ULONG/DWORD Lines; PCHAR/CHAR* Output; }`，注释写成 `BOOLEAN Lines` 不准确。64 位下 `Output` 偏移 8（4 字节 + 4 填充），与代码一致；32 位下应为偏移 4，当前硬编码 8 会在 x86 构建中读取错误指针（x86 非当前发布目标，但 Cargo 未锁定架构）。
- **影响**：中文/非英文 Windows 上 fmifs 输出的错误原因会乱码，用户/日志失去诊断价值；x86 构建（若未来支持）会崩溃/读错指针。不影响格式化主流程。
- **证据**：[ReactOS fmifs.h](https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h)（`ULONG Lines; PCHAR Output;`）；[Rufus format.h](https://github.com/pbatard/rufus/blob/v4.15/src/format.h)（`DWORD Lines; CHAR* Output;`）；[Rufus format.c](https://github.com/pbatard/rufus/blob/v4.15/src/format.c)（`CP_OEMCP` 转换）。置信度高。
- **修复建议**：
  1. 用 `MultiByteToWideChar(CP_OEMCP, 0, ...)` 转 UTF-16 再转 `String`（或按 `Lines` 信息处理多行）；去掉 CR/LF/尾部空格；`windows-sys` 已启用 `Win32_Globalization`，可直接调用。
  2. 用 `#[repr(C)] struct TextOutput { lines: u32, output: *const c_char }` + `std::mem::offset_of!` 编译期断言（64 位为 8）；或按 `cfg!(target_pointer_width = "64")` 选择偏移。修正注释。
  3. 若保留手动偏移，至少加 `debug_assert_eq!(offset_of!(TextOutput, output), 8)` 并在 x86 编译时拒绝/分支处理。

### L-2（低 / 高）：整盘 FAT32 忽略“快速格式化”复选框（恒为快速、只清元数据）

- **位置**：`src/app/format_page.rs:86`（`quick` 默认勾选、label 写“取消勾选将执行完整格式化”）、`src/app/format_page.rs:317`（始终渲染）；`src/formatter.rs:27-28`（注释承认整盘 FAT32 恒为快速）、`src/formatter.rs:76-79`（FAT32 分支不传 `quick`）。
- **问题**：`FormatOptions.quick` 只在整盘非 FAT32（`format_with_progress`）和分区模式中传给 FormatEx；整盘 FAT32 走 `format_fat32`，完全不使用 `quick`，仅清零保留区/两份 FAT/根目录簇（数据区不清零、不校验每个扇区）。UI 却显示“快速格式化（取消勾选将执行完整格式化）”，用户取消勾选后仍得到快速格式化。
- **影响**：用户以为做了完整格式化/坏扇区检查，实际没有；误导性 UI。对数据盘通常可接受（快速格式化是常见默认），但开关必须名副其实。
- **证据**：上述代码；[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10)) 关于完整/快速格式化的定义。置信度高。
- **修复建议**：
  1. 整盘 + FAT32 时禁用/隐藏 `quick` 复选框，或改为“仅清除文件系统元数据（快速）”说明；取消勾选时实现完整清零（或明确提示不支持）。
  2. 分区模式保持现有 FormatEx quick 行为；在 UI 中按模式动态调整标签（如“整盘 FAT32 始终快速”）。
  3. 若实现完整格式化，需注意对 2TiB+ 盘的数据区清零耗时/可取消（结合 M-7）。

### L-3（低 / 高）：空卷标写入根目录 `NO NAME` 项；native 与 FormatEx 卷标规范化不一致

- **位置**：`src/fat32.rs:119-127`（空标签 → `NO NAME`）、`src/fat32.rs:222-226`（总是写根目录卷标项）；`src/fmt.rs:117-126`（FormatEx 路径标签规则）；`src/app/format_page.rs:80-84,316`（无长度/字符提示）；`src/app/boot.rs:194-197`（boot 页用 `fat32::sanitize_label`，空则 `WINDOWS_USB`）。
- **问题**：
  - **空卷标**：`label_bytes` 把空标签替换为 `NO NAME`，随后 `format()` 在根目录写入 11 字节 `NO NAME` + 属性 0x08 的卷标项。按 Linux/Windows 对 FAT 卷标的处理，BPB 中的 `NO NAME` 表示“无卷标”，但根目录中的 `NO NAME` 是一个**真实的卷标名**；Windows 会把它显示为卷标 “NO NAME” 而不是空卷标（[util-linux 提交说明](https://kernel.googlesource.com/pub/scm/utils/util-linux/util-linux/+/f0ca7e80d7a171701d0d04a3eae22d97f15d0683)、[mkfs.fat 手册](https://manpages.debian.org/trixie/dosfstools/mkfs.fat.8.en.html)、[Linux FAT label 讨论](https://lore.kernel.org/all/20171016011243.zurh5jhb2y6mczx7@amos.fritz.box/)）。正确做法：BPB 写 `NO NAME`，根目录不写卷标项（保持 0x00），或写 0xE5 标记的空项。
  - **规范化不一致**：
    - 整盘 FAT32：`fmt::sanitize_label` 先执行（保留非 ASCII、不自动大写），再由 `fat32::sanitize_label` 去除非 ASCII、转大写 → 中文卷标会静默变成 `NO NAME`；例如 “中文” → 最终 “NO NAME”。
    - 分区模式 FAT32：只经 `fmt::sanitize_label`（保留中文、不自动大写）传给 FormatEx；FormatEx 可能按 OEM 代码页转换/截断/报 BAD_LABEL，行为与整盘路径不同。
    - `format_page` 卷标输入没有 11 字符/ASCII 提示（boot 页有“最多 11 个英文字符”）。
    - `fmt::sanitize_label` 对 NTFS 也过滤 `+ , ; = [ ]`（NTFS 实际允许），偏严；对 exFAT 用“字符数”而非 UTF-16 码元数，表情等可能超过 11 个 UTF-16 单元（FormatEx 可能拒绝）。
    - 前导空格未去除；FAT 卷标以空格开头可能不规范。
- **影响**：空卷标时卷标显示为 “NO NAME”，与用户预期“无卷标”不符；用户输入中文/长卷标时整盘与分区模式结果不一致，可能直接失败或静默丢失字符；UI 无提示。属体验/一致性问题，不破坏文件系统结构。
- **证据**：上述 Linux/util-linux 资料；`mkfs.fat` 手册（空串/“NO NAME”等价于不指定）；[ReactOS format.c](https://github.com/reactos/reactos/blob/master/base/system/format/format.c) 显示格式后还可 `SetVolumeLabelW`；代码位置。置信度高（空标签根目录项行为有公开资料支持；FormatEx 对中文的处理需 V-10 实测）。
- **修复建议**：
  1. 空标签时：BPB 写 `NO NAME`；根目录不写卷标项（或写 0xE5），保持根目录首字节 0x00。
  2. 统一卷标规范化函数（按 FS 分支）：
     - FAT32：转大写、仅 ASCII/OEM 可表示字符、最多 11 字节、去首尾空格、非法字符替换/拒绝；对丢弃字符给出 UI 提示或禁止确认。
     - NTFS：最多 32 UTF-16 单元，保留大小写与大部分字符，仅过滤 `\/:*?"<>|` 及控制字符。
     - exFAT：最多 11 UTF-16 单元，UTF-16 语义校验。
  3. `format_page` 增加与 boot 页一致的卷标提示；整盘/分区路径共用同一函数。
  4. 格式化后用 `GetVolumeInformationW` 核对实际卷标（见 L-6），避免静默差异。
  5. 实机验证 V-10：空标签、中文标签、11 字符、表情、前导空格在两种路径下的结果。

### L-4（低 / 高）：GPT 整盘布局缺少 MSR

- **位置**：`src/disk.rs:243-282`（只写一个 Basic Data 分区，起始 1MiB，到盘尾）、`src/formatter.rs:66-74`（无 MSR）、`src/app/format_page.rs:428-434`（确认框只描述一个分区）。
- **问题**：GPT 整盘重建只创建一个 Basic Data 分区（`EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`），未创建 Microsoft Reserved Partition（MSR）。Microsoft GPT FAQ 明确：“**Every GPT disk must contain an MSR**”、“Each data drive must contain at least an MSR and one basic data partition”、“The MSR must be created when disk-partitioning information is first written... After the disk is partitioned, there will be no free space left to create an MSR”（[Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)）。
- **影响**：Windows 通常仍能识别并挂载 Basic Data 分区；但该盘不符合 Microsoft 的 GPT 布局要求；后续转换为动态磁盘、Storage Spaces、某些恢复/管理功能或依赖 MSR 的工具可能失败，且磁盘已分区后无法自动补建 MSR。对“纯数据盘”影响有限，但与 Windows 原生“整盘 GPT”布局（MSR 16MB/128MB + 数据分区）不一致。对启动盘/可移动介质（boot 页/FAT32 U盘）通常不需要 MSR，本项主要针对磁盘工具的整盘重建。
- **证据**：[Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)（MSR 必需性、创建时机、分区顺序）；代码位置。置信度高；实际影响需 V-11 验证（如动态磁盘转换/Storage Spaces）。
- **修复建议**：
  1. 整盘 GPT 重建时，在 1MiB 之后分配 MSR（GUID `E3C9E316-0B5C-4DB8-817D-F92DF00215AE`，按 Windows 默认 16MB 或 GPT FAQ 的 128MB 初始值），再创建 Basic Data 分区；更新分区数、末 LBA/对齐计算、确认框与日志（显示 MSR + 数据分区）。
  2. 若产品定位是“单数据分区、与 Windows 布局不同”，在 UI/README 中明确说明“不创建 MSR”，并接受部分 Windows 功能不兼容；至少不要宣称“完整 GPT 布局”。
  3. 测试：GPT 盘在 Disk Management 查看、转换为动态磁盘/创建 Storage Spaces 的行为（V-11）。

### L-5（低 / 中）：FAT32 最小簇数 65,525 与 Windows 文档 65,527 不一致

- **位置**：`src/fat32.rs:35`（`MIN_CLUSTERS = 65525`）、`src/fat32.rs:77-83,94-96`（拒绝 <65,525 的卷）。
- **问题**：
  - Microsoft 的 FAT32 文档写“A FAT32 volume must have at least **65,527** clusters”（[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))、[File Systems](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938921(v=technet.10))、[Maximum Volume Sizes](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10))）；而 FAT 规范/维基按“< 65,525 为 FAT16，否则 FAT32”给出 65,525（[Wikipedia](https://en.wikipedia.org/wiki/Design_of_the_FAT_file_system)、FAT32 规范 fatgen103）。
  - 当前用 65,525，因此会接受 65,525 或 65,526 个簇的卷；这类边界卷可能被某些 Windows 版本/工具按 FAT16 处理或拒绝，且规范/文档本身建议远离边界（FAT 规范建议距 65,525 至少 16 个簇）。复算（512e）：最小可接受分区为 67,573 扇区（约 32.99MiB，恰为 65,525 簇）；67,574 扇区为 65,526 簇；67,572 扇区因 65,524 簇被拒；33MiB 分区为 65,536 簇（接受），32MiB 分区为 64,480 簇（拒绝）。因此 65,525/65,526 簇的窄区间约为 32.99–33.00MiB 的分区。
- **影响**：仅在约 33.0MiB（约 34.6MB）的极小 FAT32 卷上出现；可能造成 Windows 无法挂载/误判；正常 U 盘/硬盘不受影响。属边界正确性问题。
- **证据**：[How FAT Works](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10))（65,527）；[Wikipedia FAT](https://en.wikipedia.org/wiki/Design_of_the_FAT_file_system)（65,525 判定）；附录 B 复算。置信度中（两份权威数值不一致；未实测 Windows 对 65,525/65,526 簇卷的态度）。
- **修复建议**：
  1. 将 `MIN_CLUSTERS` 提高到 **65,527**（与 Windows 文档一致）或 65,525+16=65,541（按规范建议远离边界）；同时保留“选择簇大小/对齐后若低于最小值则重试或明确报错”的逻辑。
  2. 增加 65,524/65,525/65,526/65,527 簇边界单测，并在 V-12 中用真实 Windows 挂载/chkdsk 验证 65,525/65,526 的行为。
  3. 错误信息说明“FAT32 最小约 33.0MiB（约 34.6MB，512e）/约 257MiB（4Kn）”。

### L-6（低 / 高）：格式化成功仅凭回调 DONE，无后端文件系统/卷标/容量校验

- **位置**：`src/fmt.rs:103-109`（`done && ok` 即成功）、`src/formatter.rs:83-91`（整盘无校验）、`src/formatter.rs:100-109`（分区无校验）；`src/disk.rs:392-404`（仅 FAT32 整盘用 `read_dir` 间接确认）。
- **问题**：
  - FormatEx 返回且 `DONE` 为 TRUE 即视为成功；未用 `GetVolumeInformationW`/`GetDiskFreeSpaceExW`/读引导扇区核对实际文件系统名、卷标、容量、序列号是否与请求一致。
  - 整盘 FAT32 native 路径仅在挂载阶段用 `read_dir(&root).is_ok()` 间接验证根目录可读；未读回 BPB/FSInfo/备份扇区做自检；FAT32 路径无“格式化后 chkdsk/自检”代码。
  - 分区模式与整盘 NTFS/exFAT 若 FormatEx 实际创建了不同 FS、或标签被截断/替换、或卷大小不对，界面仍显示“格式化完成，新卷已挂载为 X:”。
  - README 宣称 native FAT32“已通过 chkdsk 验证”，但仓库/CI 中没有 chkdsk 步骤（CI 仅 `cargo test --locked` + release build，被 `#[ignore]` 的 e2e 不跑；见 `.github/workflows/ci.yml`）；该声明无法从代码/CI 复核。
- **影响**：错误成功报告会误导用户（以为已是 FAT32/NTFS、以为卷标正确）；出现底层异常时诊断困难；README 的可信度下降（无法复核的验证声明）。
- **证据**：上述代码；`.github/workflows/ci.yml`（仅单元/构建）；[GetVolumeInformationW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationw)。置信度高（代码事实；chkdsk 声明无法验证）。
- **修复建议**：
  1. 格式化后立即查询 `GetVolumeInformationW`（文件系统名、卷标、序列号）与容量（`GetDiskFreeSpaceExW` 或 `IOCTL_DISK_GET_LENGTH_INFO`/layout），与请求值比较（卷标按规范化后的期望比较；FS 名忽略大小写）；不一致则返回明确错误/警告并写日志。
  2. 对 native FAT32，读回分区首扇区（及备份/FSInfo），校验签名、`FAT32   `、BytsPerSec/SecPerClus/TotSec32/FATSz32、FAT[0..2]、根目录卷标；提供可选 `chkdsk`（通过系统组件）或至少自检。
  3. 把 chkdsk/e2e 纳入发布前手工/可选测试；README 的“已通过 chkdsk”注明测试版本、磁盘/容量、日期与命令，避免无法复核的绝对声明。

### L-7（低 / 高）：`mount_partition` 手动盘符分配失败被忽略、只尝试一次；错误被吞

- **位置**：`src/disk.rs:392-424`（`SetVolumeMountPointW` 返回值未检查，`assigned_attempt` 只尝试一次；`volumes_on_disk(disk_number).unwrap_or_default()`）。
- **问题**：
  - `SetVolumeMountPointW` 失败（盘符竞争、权限、卷尚未就绪）时无日志/重试，`assigned_attempt` 已置 true，之后只能等 40 秒超时；错误信息统一为“等待系统挂载新分区超时（请检查是否禁用了自动挂载：mountvol /E）”，掩盖真实原因。
  - `volumes_on_disk(...).unwrap_or_default()` 把跨盘卷错误等变成“空列表”，同样以超时结束；虽然整盘流程前面 `lock_disk` 已会拒绝跨盘卷，但 `mount_partition` 作为独立函数语义不严谨。
  - `(2..26).rev()` 从 Z 向 C 选空闲盘符；若 C-Z 全占用则无法分配（少见）；未考虑网络盘/已保留盘符（`GetLogicalDrives` 只反映本地/映射盘，基本够用）。
- **影响**：自动挂载被禁用或盘符竞争时，整盘格式化可能以“超时”失败，而磁盘已格式化；用户不知道新卷其实已存在或如何手动挂载；跨盘卷错误被掩盖。属错误处理/可诊断性问题。
- **证据**：代码位置；[FSCTL_LOCK_VOLUME](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume) 不直接涉及；`SetVolumeMountPointW` 文档（[SetVolumeMountPointW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setvolumemountpointw)）返回 BOOL。置信度高（代码事实）。
- **修复建议**：
  1. 记录 `SetVolumeMountPointW` 的 `GetLastError`，失败时重试（如每 1–2 秒最多 N 次），并允许换一个空闲盘符再试；成功后记录“手动分配 X:”。
  2. 把 `volumes_on_disk` 的 Err 向上传播（或至少记录），不要 `unwrap_or_default`；超时错误附上已观察到的卷/盘符状态。
  3. 超时后查询卷 GUID 路径并提示用户手动 `mountvol X: \\?\Volume{...}\`；不要只提示 `mountvol /E`。
  4. 测试 V-13：`diskpart` 禁用自动挂载 / 手工占用多个盘符后整盘格式化，验证手动分配与错误信息。

### L-8（低 / 高）：全局 `STATE`/`current_percent` 与进度归属

- **位置**：`src/fmt.rs:37-47,112-115`、`src/formatter.rs:135-145`。
- **问题**：`STATE` 是全局 Mutex；`format_volume` 在取得 SERIAL 后重置；`format_with_progress` 在工作线程启动后立刻轮询 `fmt::current_percent()`。若上一次格式化留下 `percent=100`，第二次格式化在 worker 真正重置 STATE 前可能读到 100，进度条瞬间跳到 base+span；随后再回到 0（小概率，取决于调度）。`SERIAL` 只序列化 FormatEx，不保护“当前进度属于哪个调用”；如果未来在别处（例如批量/并行操作）调用 `format_volume`，进度会互相污染。
- **影响**：UI 进度短暂跳变/不准确；当前单任务 UI 下影响很小（首次调用 STATE 为 0；后续通常 worker 很快重置），但属于维护性隐患。
- **证据**：代码位置。置信度高（代码事实）；实际观感需 V-9 观察。
- **修复建议**：
  1. 将百分比改为每次调用独立的 `Arc<AtomicU32>`；由于回调没有用户参数，可用受 `SERIAL` 保护的“当前调用”槽位（Mutex/OnceLock）保存该 `Arc`，`format_with_progress` 在 spawn 前重置并读取该槽位；或至少在 spawn 前把 STATE 重置为默认并在无活动调用时返回 0。
  2. 回调与进度读取都通过同一个每调用状态，避免跨调用串值。
  3. 若保留全局 STATE，至少记录调用序号/generation，`current_percent` 只在 generation 匹配时返回。

### L-9（低 / 高，跨模块）：需求称“Legacy BIOS 主机自动回落 MBR”，但启动盘/格式页未实现

- **位置**：`docs/REQUIREMENTS.md:74`（“B3/F3 分区方案默认 GPT（启动盘页、重装 U 盘、格式工具）| 已实现；Legacy BIOS 主机自动回落 MBR”）；`src/app/format_page.rs:72,96`（固定默认 GPT，无 `is_uefi`）；`src/app.rs:128,167`（启动盘页默认 GPT，无 `is_uefi`）；`src/app/reinstall.rs:771`（仅重装页按 `is_uefi` 自动选 GPT/MBR）。
- **问题**：只有“一键重装”页根据 `diskinfo::is_uefi()` 自动选 GPT/MBR；启动盘页和磁盘工具页始终默认 GPT。`format_page` 不读 `is_uefi`，`boot.rs` 也没在 Legacy BIOS 主机上自动切 MBR 或提示。
  - 对磁盘工具：GPT 数据盘在 Legacy BIOS Windows 上可读写，通常无需回落；但需求状态表的表述仍不准确。
  - 对启动盘页：Legacy BIOS 主机默认 GPT 方案会制作出仅 UEFI 可启动的 U 盘（GRUB/Windows 安装镜像的 UEFI 引导文件在 GPT 上可用，但 BIOS 无法从 GPT 启动），与需求状态表声称的“自动回落 MBR”不符（README 只写了“GPT 方案仅支持 UEFI”，并未承诺自动回落）；用户若未手动改 MBR，会得到无法 Legacy 启动的盘。启动盘页虽提供 MBR 选项和“GPT 仅支持 UEFI”说明，但默认/自动回落的承诺未兑现。
- **影响**：文档与实现不一致；Legacy BIOS 用户按默认操作可能得到不可启动的 U 盘（跨模块，属于 boot/writer 审计范围）；磁盘工具页不受直接影响。建议转给启动盘/重装模块负责人确认。
- **证据**：上述代码；`docs/REQUIREMENTS.md:74`（“Legacy BIOS 主机自动回落 MBR”）；`README.md:109`（“GPT 方案仅支持 UEFI”，但未承诺自动切换）。置信度高（代码中无相关分支）。
- **修复建议**：
  1. 启动盘页：`is_uefi()==false` 时默认 MBR（可允许用户改 GPT 但提示“Legacy BIOS 无法从 GPT 启动”），或至少在首次进入/刷新时按固件切换；与重装页逻辑一致。
  2. 若产品有意让用户手动选，更新 `docs/REQUIREMENTS.md` 状态表，明确“只有重装页自动回落；启动盘页需手动选 MBR”。
  3. 磁盘工具页是否回落可由产品决定（GPT 数据盘在 BIOS 下可用），但需求表应区分页面说明。

---

## 3. 需实机验证项

> 按优先级排序；每项给出建议方法。当前审计环境（Windows 10 19045、512e、单盘）无法覆盖大部分项目。

| 编号 | 关联 | 验证内容与方法 |
|---|---|---|
| V-1 | M-2 | **Windows 11 Insider 26300.8170+/26220.8165+（及后续稳定版）**：40GB/1TB 分区上分别用 `format E: /fs:fat32`、资源管理器、RBoot 分区模式/整盘模式格式化；确认 CLI 2TB 限制是否已落地、GUI 是否仍 32GB、**fmifs!FormatEx 是否跟随**（RBoot 直调的是 FormatEx，而非 format.com）；记录错误/成功与簇大小。 |
| V-2 | M-1 | 创建带盘符的 **RAW 分区**（diskpart 建分区不格式化，或用工具制造 RAW）；运行 RBoot 磁盘工具“仅格式化分区”，确认 RAW 分区是否出现；用 `GetVolumeInformationW`、`GetDiskFreeSpaceExW`、`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`、`GetVolumeNameForVolumeMountPointW` 分别探测 RAW 卷，确定可用兜底 API。 |
| V-3 | M-3 | MBR 盘：用 RBoot 分区模式把一个分区格式化为 FAT32（以及从 FAT32 格式化为 NTFS/exFAT），读出 MBR 扇区 0 的分区类型字节；确认是否为 `0x0C`/`0x07`，是否出现 Rufus 所述“去掉 LBA 属性”。GPT 盘：确认 FormatEx 后 Basic Data GUID、保护性 MBR 是否保持。 |
| V-4 | H-1 | 4TB 512e 盘或 VHDX（512e）：整盘重建 GPT，分别选 NTFS/exFAT/FAT32，检查分区大小/未分配空间；18TB 4Kn 检查 16TiB 截断；2TiB 512e 确认不截断；检查 MBR 告警文案/条件。 |
| V-5 | M-4 | 4Kn 3TB/4TB/16TB VHDX（LogicalSectorSize=4096）：整盘 FAT32，挂载、复制文件、`chkdsk`；记录实际簇大小；尝试在旧工具/系统上读取 64KB 簇卷。2TiB 512e 整盘 FAT32 同样挂载/chkdsk。 |
| V-6 | M-6 | 让 FormatEx 走错误路径：卷被占用（打开文件/资源管理器）、写保护 USB、非法标签、指定不支持的簇大小；抓取完整回调序列（命令号/ActionInfo/返回值），分别测试回调返回 TRUE 与 FALSE，观察是否中止/重试/挂起；确认 DONE 是否仍到达。 |
| V-7 | L-1 | 中文 Windows 上触发 fmifs Output 消息（如卷占用/错误标签），抓取 `TEXTOUTPUT.Output` 原始字节，确认编码（CP936/OEM vs UTF-8）及当前乱码；验证 `MultiByteToWideChar(CP_OEMCP)` 修复。同时确认 `TEXTOUTPUT` 实际 `Lines` 值/类型。 |
| V-8 | M-5 | 用 VHD/多分区盘：在 UI 选择分区后、确认前改变盘符/分区顺序/替换盘，观察 RBoot 行为；对整盘 NTFS/exFAT，在 `drop(locked)` 后/挂载期间尝试更换设备（VHD detach/attach 或改盘号），确认是否仍格式化预期盘。 |
| V-9 | M-7/L-8 | 对 2TB+ 盘整盘 FAT32，在清零阶段、FormatEx 阶段、分区模式分别点取消：观察最终 UI 结果与实际磁盘状态；制造 FormatEx 长时间运行/挂起，确认是否有超时/卡死；观察第二次格式化的进度条是否跳到 100%。 |
| V-10 | L-3 | 空卷标、中文（“中文”）、11 字符、表情、前导空格、含 `*?.,` 的标签：分别在整盘 FAT32、分区 FAT32、NTFS、exFAT 下格式化，用 `GetVolumeInformationW`/资源管理器查看实际卷标；确认空卷标是否显示 “NO NAME”、中文是否被丢/失败。 |
| V-11 | L-4 | GPT 整盘重建后在磁盘管理查看布局；尝试转换为动态磁盘、创建 Storage Spaces/镜像卷；确认缺少 MSR 是否导致失败或警告；对比 Windows 原生 GPT 布局。 |
| V-12 | L-5 | 构造/格式化约 33.0MiB（67,573/67,574 扇区）、簇数 65,525/65,526 的 FAT32 卷（可用 VHD 精确控制扇区数），在 Windows 10/11 上挂载、`chkdsk`，确认是否被接受；同时验证 65,527 边界。 |
| V-13 | L-7 | `diskpart` 禁用自动挂载（`automount disable`）或占满多数盘符后做整盘格式化，观察手动 `SetVolumeMountPointW` 分配/超时/错误信息；模拟分配失败。 |
| V-14 | 跨模块（boot/writer） | 在 native FAT32 整盘格式化的 U 盘上运行 `bootsect /nt60 X: /force /mbr`，对比扇区 0 与扇区 6（备份引导）是否同步更新；`chkdsk` 是否报备份不一致；Legacy BIOS 实机启动验证。 |
| V-15 | 1.1 备注 | USB 闪存盘（RemovableMedia）上分别用 `FMIFS_HARDDISK=0x0C` 和实际 `MEDIA_TYPE`（0x0B/0x0C）调 FormatEx（分区模式 FAT32/NTFS/exFAT），确认是否有行为差异；同时观察是否触发卷占用/写保护错误。 |
| V-16 | L-6 | 格式化后故意让卷标被 FormatEx 截断（如超长/中文），观察 RBoot 是否仍报成功；验证 `GetVolumeInformationW` 校验修复。 |
| V-17 | 4Kn 签名 | 用 Windows 原生格式化一个 4Kn FAT32 卷，读取引导扇区 510 与扇区末尾（4094）的 0x55AA 以及 BPB/FSInfo；与 RBoot native 格式化结果对比，确认双签名是否必要/兼容。 |
| V-18 | M-1/V-2 | 在目标 Windows 版本上验证 RAW 卷的 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 是否真的失败（社区报告 1005），以及 `GetVolumeNameForVolumeMountPointW`/`QueryDosDevice` 的可用性；决定 RAW 映射实现方案。 |

---

## 4. 无法验证项与资料局限

1. **`fmifs!FormatEx` 无官方公开文档/头文件**。Microsoft Learn 只有 VDS 的 `IVdsVolumeMF2::FormatEx`（COM 包装，参数/错误码与 fmifs 直调不完全相同）和 `MEDIA_TYPE`；本报告对 FormatEx 签名、回调命令、TEXTOUTPUT 布局的结论来自 **ReactOS 的 `fmifs.h`（Mark Russinovich/Sysinternals 1998，2006 增补）** 与 **Rufus 4.15 实际实现**；本机无 Windows SDK `fmifs.h` 可对照。无法确认 Windows 10/11 的 fmifs 二进制是否在所有细节上与 ReactOS 头文件一致。
2. **未执行任何写盘/格式化/测试**。按任务约束，本审计未运行 `cargo test`、未运行 `fmt_vhd`/`e2e_vhd`（`#[ignore]`）、未做任何 VHD/真实盘格式化、未运行 `chkdsk`；因此所有“成功/失败/挂载/兼容”行为均来自代码与资料推断。当前环境仅 Windows 10 19045 + 512e NVMe，无 4Kn、无 2TB+、无 RAW、无 FAT32 卷，无法实测。
3. **README“chkdsk 已验证”无法复核**：仓库/CI 无 chkdsk 步骤；e2e 测试被 `#[ignore]`，CI 只跑单测和 release 构建（`.github/workflows/ci.yml`）。无法确认测试时的容量、4Kn/2TB 场景、Windows 版本与结果；native FAT32 的 2TiB/16TiB、FSInfo、备份扇区、空卷标等未测。
4. **Windows 11 2026 FAT32 2TB 改动的稳定版状态未知**：截至 2026-12-15，官方公告为 Insider Dev 26300.8170 / Beta 26220.8165（2026-04-10）；是否进入稳定版、`FormatEx` 是否跟随、GUI 是否仍 32GB，只能据媒体/公告；本机 Windows 10 19045 不适用。
5. **`MEDIA_TYPE` vs `FMIFS_MEDIA_FLAG` 的参数类型歧义**：Rufus 按 MSDN VDS 注释使用 `MEDIA_TYPE`；ReactOS 用 `FMIFS_MEDIA_FLAG`；二者在 0x0C 上一致，无法仅凭资料确定 Windows 内部按哪种枚举解释，以及可移动介质传 0x0C 的精确行为。
6. **4Kn FAT32 引导扇区末尾签名**：未找到 Microsoft 官方规范对“扇区 >512 时 0xAA55 是否应同时出现在扇区末尾”的明确表述；RBoot 在 510 和末尾各写一次，通常兼容，但需与 Windows 原生 4Kn 格式化对比（V-17）。
7. **`TEXTOUTPUT.Lines` 语义**：ReactOS/Rufus 均定义为 ULONG/DWORD，但“Lines 是布尔/行数/其它”未在官方资料确认；当前代码只读 Output 指针，64 位偏移正确，不影响；`Lines` 语义未验证。
8. **“FormatEx 会改写 MBR”的精确行为**：来自 Rufus 的实际经验注释与代码；不同 Windows 版本/分区布局下是否总是去掉 FAT LBA 位、是否影响 GPT 保护性 MBR，未实测（V-3）。
9. **RAW 卷上的 API 行为**：`GetVolumeInformationW` 失败有 ReactOS/社区证据；`GetDiskFreeSpaceExW` 对 RAW 是否总是返回 0、`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 是否在特定 RAW 卷上失败，需 V-2/V-18 确认。
10. **TOCTOU 窗口的实际可利用性**：代码层面存在缺口，但真实场景下盘符重映射/设备替换的时间窗口与概率未评估；需 V-8。
11. **缺少 MSR 的实际影响**：Microsoft GPT FAQ 明确要求，但 Windows 基本数据分区仍可使用；对动态磁盘/Storage Spaces/恢复功能的具体影响未实测（V-11）。
12. **chkdsk 对 64KB 簇、2TiB 卷、空卷标、65,525 簇边界卷的行为**：均未实测（V-5/V-10/V-12）。
13. **`fmt::format_volume` 的异常路径**：FormatEx 不调用 DONE、回调返回 TRUE 导致重试/循环、FormatEx 长时间挂起等未实测（V-6/V-9）。
14. **`format_page`/`boot.rs` 的 Legacy BIOS 自动回落**：代码明确未实现，但产品是否要求磁盘工具页也回落、启动盘页是否应自动切换，需产品/模块负责人确认（V-14 相关；跨模块）。

---

## 5. 建议修复顺序

1. **先修 H-1**（>2TiB GPT 分区截断）：影响容量与“整盘重建”核心语义，改动集中在 `write_partition_table` 与调用方/测试。
2. **M-2 + M-4**（FAT32 簇大小/容量策略）：与 H-1 一起重做“FAT32 最大卷/簇大小”策略（32KB 优先、4Kn 约 8.8TB 阈值、>32GB 新版本支持）。
3. **M-1**（RAW 支持）：影响“仅格式化分区”这一核心功能，且是用户保留其他分区的唯一途径。
4. **M-3 + M-5**（分区类型/目标身份）：磁盘语义与安全边界；建议与真实 MBR/GPT 测试一起做。
5. **M-6 + M-7**（错误/取消/超时）：可靠性与用户信任；FormatEx 错误路径 + native 清零取消。
6. **L-1/L-3/L-6**（输出编码、卷标、格式化后校验）：用户体验与可诊断性，改动小、收益直接。
7. **L-2/L-4/L-5/L-7/L-8/L-9**：体验/边角/文档；可随相关模块迭代处理。
8. 补测试：4TB 512e / 18TB 4Kn / 2TiB 512e / 4Kn 3–16TB FAT32 / RAW / 空卷标 / 边界簇数 / MBR 类型回读 / GPT MSR；将 e2e（VHD）与 chkdsk 纳入可选发布前检查。

---

## 附录 A · 主要证据 URL

**Microsoft 官方**
- MEDIA_TYPE 枚举（winioctl.h）：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ne-winioctl-media_type
- How FAT Works（FAT32 BPB 表、默认簇大小、65,527 簇、>32GB 可挂载）：https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2003/cc776720(v=ws.10)
- File Systems（Windows 2000；64KB 簇兼容性、最大 32GB、127GB 挂载）：https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938921(v=technet.10)
- Maximum Volume Sizes（2^32 扇区、65,527 簇、64KB 簇告警）：https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938432(v=technet.10)
- Windows and GPT FAQ（GPT 2^64 逻辑块、保护性 MBR、MSR 要求、驱动号与分区无固有映射）：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq
- FSCTL_LOCK_VOLUME（卷锁语义/失败条件）：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume
- GetVolumeInformationW（返回 0 语义）：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationw
- IVdsVolumeMF2::FormatEx（VDS 包装、分区类型变化注释）：https://learn.microsoft.com/en-us/windows/win32/api/vds/nf-vds-ivdsvolumemf2-formatex
- PARTITION_INFORMATION_EX / DRIVE_LAYOUT_INFORMATION_EX：https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-partition_information_ex 、https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-drive_layout_information_ex
- SetVolumeMountPointW：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setvolumemountpointw
- Bootsect 命令行选项：https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/bootsect-command-line-options?view=windows-11
- Windows Insider Blog（2026-04-10，FAT32 命令行 32GB→2TB）：https://blogs.windows.com/windows-insider/2026/04/10/announcing-windows-11-insider-preview-build-26300-8170-dev-channel/
- Microsoft FAT32 File System Specification（fatgen103；镜像 PDF）：https://gist.nju.edu.cn/course-os/assets/FAT.pdf

**参考实现 / 社区资料**
- ReactOS `fmifs.h`（Sysinternals 逆向；TEXTOUTPUT、CALLBACKCOMMAND、FMIFS_MEDIA_FLAG、FormatEx 原型）：https://github.com/reactos/reactos/blob/master/sdk/include/reactos/libs/fmifs/fmifs.h
- ReactOS `format.c`（Formatx；FormatEx 调用、DONE/错误命令、RAW/ERROR_UNRECOGNIZED_VOLUME、C:\\ 传参）：https://github.com/reactos/reactos/blob/master/base/system/format/format.c
- Rufus `format.h`（FormatEx_t、TEXTOUTPUT、回调命令表）：https://github.com/pbatard/rufus/blob/v4.15/src/format.h
- Rufus `format.c`（FormatExCallback 返回 FALSE、CP_OEMCP 输出、MediaType 传参、尾反斜杠注释、WriteMBR 修正 FAT LBA 类型）：https://github.com/pbatard/rufus/blob/v4.15/src/format.c
- Busybox mkfs.vfat（`MAX_CLUST_CNT32 0x0FFFFFF5`、簇号规则）：https://lists.busybox.net/pipermail/busybox-cvs/2026-November/042608.html
- Wikipedia FAT（FAT32 2TB/4Kn 16TB、65,525/65,527、FSInfo）：https://en.wikipedia.org/wiki/Design_of_the_FAT_file_system
- util-linux libblkid vfat 卷标处理（根目录 “NO NAME” 不表示空卷标）：https://kernel.googlesource.com/pub/scm/utils/util-linux/util-linux/+/f0ca7e80d7a171701d0d04a3eae22d97f15d0683
- mkfs.fat 手册（空串/“NO NAME” 等价于无标签）：https://manpages.debian.org/trixie/dosfstools/mkfs.fat.8.en.html
- StorageNewsletter（2026-06-19，FAT32 2TB 改动、GUI 仍 32GB）：https://www.storagenewsletter.com/2026/06/19/microsoft-breaks-past-fat32s-32gb-barrier-extending-support-up-to-2tb/
- Microsoft Q&A（RAW 卷上 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 1005 报告）：https://learn.microsoft.com/en-us/answers/questions/600061/how-to-list-all-physical-drives-and-find-there-dri

---

## 附录 B · 关键复算数据（Python 在内存中按当前 `plan()` / GPT 代码复算）

### B.1 GPT 整盘分区上限（512e / 4Kn）

| 场景 | 扇区大小 | 分区扇区数上限 | 实际分区大小 | 占整盘 | 未分配 |
|---|---|---|---|---|---|
| 4TB（4e12 B）GPT | 512 | min(raw, 0xFFFFFFFF) = 4,294,967,295 | 2,199,023,255,040 B（约 2.0 TiB） | 54.98% | 约 1,800,975,696,384 B（约 1.80 TB） |
| 2TiB（2*1024^4 B）GPT | 512 | 4,294,963,200（对齐后，未触发上限） | 约 2TiB（尾部约 1MiB 对齐留空） | ~100% | 约 1MiB |
| 18TB（18e12 B）GPT | 4096 | 4,294,967,295 | 17,592,186,040,320 B（16TiB 少 4KiB） | 97.73% | 约 407.8 GB |
| 4TB（4e12 B）GPT | 4096 | 976,562,176（未触发上限） | 约 4TB | ~100% | 约 1MiB |

> 注：恰好 2TiB 的**分区**总扇区数为 4,294,967,296，超过 `u32::MAX`，`plan()` 会正确拒绝（`src/fat32.rs:57-59`）；2TiB 的**整盘**经 GPT 末尾对齐后分区为 4,294,963,200 扇区（≤ u32::MAX），可正常 FAT32 格式化，仅末尾约 1MiB 对齐留空。H-1 讨论的是“整盘重建时 GPT 分区被 `u32::MAX` 截断”，2TiB 及以下的整盘不受影响。

### B.2 FAT32 布局复算（按 `src/fat32.rs::plan` 逻辑）

| 输入（分区；或注明“盘 GPT”即整盘 GPT 生成的分区） | 扇区 | 隐藏扇区 | spc / 簇 | reserved | FAT 扇区/份 | FAT 字节/份 | clusters | 数据区起始扇区 | 1MiB 对齐 |
|---|---|---|---|---|---|---|---|---|---|
| 64MiB 分区（对应单测的量级） | 512 | 2048 | 1 / 512B | 2,048 | 1,024 | 524,288 | 126,976 | 4,096 | 是 |
| 33MiB 分区 | 512 | 2048 | 1 / 512B | 992 | 528 | 270,336 | 65,536 | 2,048 | 是 |
| 32MiB 分区 | 512 | 2048 | — | — | — | — | 拒绝（64,480 簇） | — | — |
| 260MiB 分区 | 512 | 2048 | 1 / 512B | 1,920 | 4,160 | 2,129,920 | 522,240 | 10,240 | 是 |
| 8GB 分区 | 512 | 2048 | 8 / 4KB | 2,048 | 16,384 | 8,388,608 | 2,092,800 | 34,816 | 是 |
| 32GB 分区 | 512 | 2048 | 32 / 16KB | 2,046 | 16,385 | 8,389,120 | 2,096,064 | 34,816 | 是 |
| 2TB（2e12）分区 | 512 | 2048 | 64 / 32KB | 692 | 476,838 | 244,141,056 | 61,020,244 | 954,368 | 是 |
| 2TiB 盘 GPT（分区 4,294,963,200 扇区） | 512 | 2048 | 64 / 32KB | 2,048 | 524,288 | 268,435,456 | 67,092,384 | 1,050,624 | 是 |
| 4TB 盘 GPT（分区被截到 4,294,967,295 扇区） | 512 | 2048 | 64 / 32KB | 2,046 | 524,289 | 268,435,968 | 67,092,447 | 1,050,624 | 是 |
| 3TB 盘 4Kn GPT（分区 732,421,376 扇区） | 4096 | 256 | 16 / 64KB | 192 | 44,704 | 183,107,584 | 45,770,736 | 89,600 | 是 |
| 4TB 盘 4Kn GPT（分区 976,562,176 扇区） | 4096 | 256 | 16 / 64KB | 86 | 59,605 | 244,142,080 | 61,027,680 | 119,296 | 是 |
| 8TB 盘 4Kn GPT（分区 1,953,124,608 扇区） | 4096 | 256 | 16 / 64KB | 172 | 119,210 | 488,284,160 | 122,055,376 | 238,592 | 是 |
| 16TB 盘 4Kn GPT（分区 3,906,249,728 扇区） | 4096 | 256 | 16 / 64KB | 90 | 238,419 | 976,564,224 | 244,110,800 | 476,928 | 是 |
| 2TB 盘 4Kn GPT（分区 488,280,832 扇区） | 4096 | 256 | 8 / 32KB | 86 | 59,605 | 244,142,080 | 61,020,192 | 119,296 | 是 |
| 1GB 盘 4Kn GPT（分区 261,632 扇区） | 4096 | 256 | 1 / 4KB | 256 | 256 | 1,048,576 | 260,864 | 768 | 是 |
| 256MiB 4Kn 分区 | 4096 | 256 | 1 / 4KB | — | — | — | 拒绝（65,376 簇） | — | — |

> 注：表中“盘 GPT”行使用 `write_partition_table` 实际生成的 GPT 分区扇区数（隐藏扇区分别为 2048 / 256）；分区行使用显式分区扇区数。`data_start` 为分区内相对扇区号；FAT 字节 = FAT 扇区 × 扇区大小。16TB 4Kn 的元数据清零量约 1.95GB（reserved + 2×FAT + 根目录簇），2TiB 512e 约 538MB。
>
> 2TiB 512e 盘的 67,092,384 簇、4TB 512e 截断分区的 67,092,447 簇、4Kn 16TB 的 244,110,800 簇均低于 `MAX_CLUSTERS` 0x0FFFFFF5（268,435,445）；4Kn 18TB 经 H-1 截到 16TiB 左右后同样使用 64KB 簇（约 2.68 亿簇），仍在 0x0FFFFFF5 内。
>
> 65,525 簇边界（512e）：最小可接受分区为 67,573 扇区（约 32.99MiB，恰为 65,525 簇）；67,574 扇区 → 65,526 簇；67,572 扇区因 65,524 簇被拒；33MiB 分区 → 65,536 簇；32MiB 分区 → 64,480 簇被拒。4Kn 下最小可接受分区为 65,781 扇区（约 256.96MiB，4KB 簇，恰为 65,525 簇）；256MiB（65,536 扇区）→ 65,376 簇被拒。与 L-5 对应。

---

*报告结束。本文仅作审计记录，未修改任何源码；需实机验证项完成前，相关结论按“置信度”列理解。*
