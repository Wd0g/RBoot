# 07 · gpui 界面状态机、并发与交互流程审计

- 审计对象：RBoot v0.1.3（`D:\Github\RBoot`）
- 审计域：`src/app.rs`、`src/app/common.rs`、`src/app/boot.rs`、`src/app/reinstall.rs`、`src/app/format_page.rs`、`src/app/layout_editor.rs`、`src/widgets.rs`、`src/theme.rs`；为确认交互契约，交叉阅读了 `writer.rs`、`pipeline.rs`、`formatter.rs`、`unattend.rs`、`reboot.rs`、`usb.rs`、`diskinfo.rs`、`logging.rs`、`main.rs`、`Cargo.toml` 与 `docs/*`。
- 审计日期：2026-12-15
- 性质：只读静态审计；未修改任何源码，只新增本报告。
- 构建状态：`cargo` 不在当前 PATH（工具链实际位于 `%USERPROFILE%\.cargo\bin`，`cargo.exe`/`rustc.exe` 存在）；本机未发现 Visual Studio/MSVC 链接环境（`link.exe` 不在 PATH，`C:\Program Files\Microsoft Visual Studio` 与 `C:\Program Files (x86)\Microsoft Visual Studio` 均不存在；与任务说明"本机缺 MSVC"一致）；按任务约束未运行 `cargo build` / `cargo test`。文中"确认"指源码/依赖源码与文档层面的确定结论；涉及真实固件、Windows 会话管理、UIPI、UI 焦点的结论另标"待实测"。
- 依赖对照：`Cargo.toml` 固定 `gpui-unofficial = 1.14.2`、`gpui-platform-gpui-unofficial = 1.14.2`、`gpuikit = 0.9.0`；`gpuikit 0.9.0` 的 `Cargo.toml` 要求 `gpui-unofficial 1.14.2`；`Cargo.lock` 中 `gpui-unofficial` 只有 1.14.2 一个版本，无版本错配。依赖源码取自 Cargo registry 缓存：
  - `gpuikit-0.9.0`（https://crates.io/crates/gpuikit/0.9.0 ，https://docs.rs/gpuikit/0.9.0/gpuikit/ ，https://github.com/iamnbutler/gpuikit ）
  - `gpui-unofficial-1.14.2` 与 `gpui-windows-gpui-unofficial-1.14.2`（https://crates.io/crates/gpui-unofficial/1.14.2 ，https://github.com/iamnbutler/gpui-unofficial ）
  - 下文用 `[gpuikit]`、`[gpui]`、`[gpui-win]` 指代这些依赖源码中的文件。

---

## 0. 结论速览

| 编号 | 级别 | 结论 | 主要位置 |
|---|---|---|---|
| WF-01 | **高** | 重启倒计时没有纳入全局 busy/模态：可切页隐藏倒计时并取消入口，20 秒内还能启动其他写盘任务，到点强制重启会中断正在进行的写盘 | `app.rs:280-297, 378-398, 400-420, 330-332`；`reinstall.rs:655-668, 902-930` |
| WF-02 | **高** | 一次性启动项（BootNext/Boot####）的取消与清理不完整：`shutdown /a`、程序被杀、`disarm` 失败都会留下 BootNext；下次普通重启可能直接进入清盘重装 | `reboot.rs:225-252`；`reinstall.rs:917-921, 932-944`；`main.rs:35-42`；`REINSTALL_GUIDE.md:45` |
| SF-1 | 中（偏高） | `settings_fingerprint` 漏掉数据分区卷标；Ready 后改卷标不提示"设置已更改"，重启仍按旧卷标安装 | `layout_editor.rs:129-157`；`reinstall.rs:367-385, 680-692` |
| SF-2 | 中 | 漏掉亚 GB 分区大小与"占满剩余↔固定大小"切换：`layout_text` 只保留整数 GB 与有效 GB 数，改 100.5→100.9 GB 或切换 fill 不改变指纹，但应答文件改变 | `layout_editor.rs:56-63, 129-157, 238-254`；`reinstall.rs:367-385` |
| SF-3 | 中 | 漏掉镜像/来源：Ready 后更换 ISO 或在线版本/语言/来源不提示，仍从旧 U 盘安装旧镜像；Ready/确认框也不显示将安装的镜像身份 | `common.rs:203-225`；`app.rs:314-319, 490-496, 621-628`；`writer.rs:286-329` |
| SF-4 | 中 | 漏掉系统盘身份/容量、UEFI 模式、时区；且 Ready 的系统盘身份取自任务结束时的重新读取，与写进应答文件的开始前快照可能不一致 | `reinstall.rs:252-267, 722-758, 902-930`；`diskinfo.rs:246-258` |
| WF-03 | 中 | 发布版自动提权后，Windows UIPI 会阻止从资源管理器拖放到高完整性窗口；gpui-windows 用 OLE `RegisterDragDrop` 且未做过滤，界面却仍宣传"拖入 ISO" | `main.rs:27-34`；`boot.rs:72`；`common.rs:86`；`app.rs:621-628` |
| WF-04 | 中 | Ready 只绑定盘符字符串，不校验 U 盘物理身份/内容：换盘同号同盘符、盘符变化、被其他页面重新制作/格式化都不会使 Ready 失效，`target_for_drive` 仅按盘符找盘 | `reinstall.rs:38-48, 655-717, 902-915`；`reboot.rs:162-190`；`format_page.rs:154-178` |
| WF-05 | 中 | 已有启动盘若为 NTFS 或无 `\EFI\BOOT`，UEFI 主机上预检提示"需手动选 U 盘"，但 Ready 栏/确认框/`do_reboot` 仍按自动启动项处理；`Finished.warnings` 在重装页被丢弃 | `writer.rs:508-541, 567-571`；`reinstall.rs:551-554, 694-717, 881-884, 910-915`；`reboot.rs:162-190` |
| WF-07 | 中 | 关闭受阻提示复用 `form_error`：任务进行中提示不可见，任务结束后旧提示反而盖住成功/失败结果；倒计时时在 Reinstall 页也不可见 | `app.rs:285-297`；`boot.rs:155-156`；`format_page.rs:368-369`；`reinstall.rs:615-616, 655-717` |
| WF-10 | 中 | 格式化页的"取消"按钮在真正的格式化阶段无效；整盘 FAT32 在格式化完成后才响应取消，返回"已取消"但磁盘已被清空/格式化且未挂载 | `formatter.rs:57-92, 94-125, 135-145`；`common.rs:430-436` |

> 多数结论为确定性代码逻辑；`WF-02/WF-03/WF-06/WF-08` 依赖 OS/固件行为，已给出外部依据并列入"需实测"。详细证据、修复建议见后文。
>
> **与 `docs/audit/06-reboot-hijack.md` 的交叉核对**（lead 请求，2026-12-15）：H-1 的触发链确认成立，但"窗口卡死"应校准为"关闭被拒/软锁，点一次取消重启可退出 Counting"；单实例/多实例竞态、`Ready` 缺 `uefi_boot`/U 盘身份、`settings_fingerprint` 是否遗漏 ISO/源，以及"确认 bug vs UX 风险"的分类见 **§6**。对应关系：06-H-1 ↔ 本报告 WF-02/WF-24/WF-01；06-M-1 ↔ WF-05；06-M-2 ↔ WF-04；06-M-4/M-6 ↔ WF-02；06-L-5 ↔ WF-06；06-L-8 ↔ §6.2；06-L-9 ↔ SF-4/WF-09；06-V-7 ↔ WF-08。

---

## 1. `settings_fingerprint` 专项核查（任务重点）

### 1.1 机制回顾

- Ready 结构：`reinstall.rs:38-48`，字段为 `drive / usb_name / sys_no / sys_id / sys_name / layout_text / fingerprint`。
- 写入路径：`build_reinstall_cfg`（`reinstall.rs:722-758`）从**当前 UI 状态**构造 `UnattendConfig`；`ask_confirm_make_usb`（`828-866`）/`ask_confirm_inject`（`779-827`）在弹窗确认时把 `Plan`/`InjectOptions` 克隆进后台线程；应答文件由 `writer.rs:286-329`（`prepare_unattend`）补全镜像相关字段后，经 `unattend::generate`（`unattend.rs:407+`）生成。
- 完成路径：`on_tick`（`app.rs:299-333`）在任务结束时**重新从当前 UI 状态**计算 `layout_text` 与 `settings_fingerprint`，交给 `on_prepared`（`reinstall.rs:252-267`）存入 Ready。
- 过期检测：`render_ready_bar`（`reinstall.rs:680-692`）仅在 `RebootPhase::Idle` 下比较 `settings_fingerprint(cx) != r.fingerprint`；不相等才显示"设置已更改 / 重新写入"。
- 指纹实现（`reinstall.rs:367-385`）是一个 `|` 拼接字符串：
  `edition_idx | lang_idx | user | pass | pc | bypass | skipnet | hide_arrow | show_ext | layout_text | selected_disk`。
- 关键：`layout_text`（`layout_editor.rs:146-157`）只包含：C: 大小（Custom 时）、各新分区的**盘符+整数 GB**、≥1GB 时的未分配 GB。它**不包含卷标，也不包含精确 MB 值或 fill/fixed 标志**。

### 1.2 指纹覆盖矩阵（应答文件/安装行为实际依赖 vs 指纹）

| 依赖项 | 写入位置（源码） | 是否在指纹 | 说明 |
|---|---|---|---|
| 磁盘号 `DiskID` | `reinstall.rs:733` → `unattend.rs:401, 451` | ❌ | 取 `re.sys.disk.number`（页面快照） |
| Disk ID（MBR 签名/GPT GUID） | `reinstall.rs:733` → `unattend.rs:722`（guard） | ❌ | Ready 里另有 `sys_id`，但来自任务结束时的重读（SF-4） |
| 系统盘容量 `disk_size` | `reinstall.rs:746` → `unattend.rs:197-238` | ❌（仅 Custom 时经 `layout_text` 间接） | Full 模式 `layout_text` 恒定"占满整块磁盘" |
| UEFI/BIOS 模式 | `reinstall.rs:733` → `unattend.rs:377-391`；`layout_editor.rs:112`；`reinstall.rs:770-773` | ❌ | 运行期通常不变，但属于应答文件内容 |
| 版本 `edition` | `reinstall.rs:734` → `unattend.rs` 通用密钥/`/IMAGE/INDEX` | ✅ `edition_idx` | — |
| 镜像序号 / EDITIONID / 默认语言 / 架构 | `writer.rs:286-329`（由 ISO 读取） | ❌ | **由镜像决定**（SF-3） |
| 安装/输入语言 `ui_language` | `reinstall.rs:735` → `unattend.rs:410-413` | ✅ `lang_idx` | 实际 `<UILanguage>` 常被镜像默认语言覆盖（见 WF-19） |
| 时区 | `reinstall.rs:736`（`diskinfo::default_timezone()`） | ❌ | 改系统时区后不提示 |
| 用户名 / 密码 / 计算机名 | `reinstall.rs:737-740` | ✅（原始文本） | 大小写/首尾空白会误报（轻微） |
| 绕过检查 / 跳过联网 / 外观 4 项 | `reinstall.rs:741-744` | ✅ | — |
| 系统分区大小（Custom） | `reinstall.rs:751-752` ← `layout_calc.system`（`sys_gb` 整数 GB） | ✅（`layout_text` 含 C: GB） | `sys_gb` 由滑块 step=1/`round()` 得到整数（`reinstall.rs:229-233`；`[gpuikit] elements/slider.rs:100-107` 会按 1 GB 取整并 clamp） |
| 新分区：数量/顺序/盘符 | `layout_editor.rs:129-144` → `unattend.rs:392-399` | ✅（`layout_text`） | — |
| 新分区：精确大小（MB） | `layout_editor.rs:139` → `unattend.rs:342-347` | ⚠️ 仅整数 GB | 100.5→100.9 GB 不可见（SF-2） |
| 新分区：`<Extend>true</Extend>`（fill）vs 固定大小 | `layout_editor.rs:139` → `unattend.rs:345` | ⚠️ 仅有效 GB 数 | 切换 fill 可能不改变指纹（SF-2） |
| 新分区：卷标 | `layout_editor.rs:141` → `unattend.rs:396-398`（`sanitize_data_label`） | ❌ | **完全未覆盖**（SF-1） |
| 镜像/来源（本地 ISO 路径、在线版本+语言+架构、下载目录） | `common.rs:203-225`；`pipeline.rs:12-27`；`writer.rs:286-329` | ❌ | Ready 后更改不会提示（SF-3） |
| 目标 U 盘（磁盘号） | 不在应答文件内容中；只影响写到哪块盘 | ✅ `selected_disk` | 误报：选盘变化会触发"设置已更改"；且磁盘号不足以标识 U 盘（SF-5 / WF-04） |
| `use_existing` / 已有启动盘根卷 | 影响写入位置，不改变 XML 内容 | ❌ | 一般无影响；但与 Ready 绑定盘符共同构成 WF-04 |
| `re.ack` / `re.tab` / `sha_input` | 不影响应答文件 | ❌ | 合理不纳入 |
| 系统盘分区布局 | 仅影响 `WillWipeDisk` 清盘，不影响 XML 的分区表（固定重建） | ❌ | 确认框列出的"被清除分区"取自 `re.sys`（`reinstall.rs:871-880`），可能过期 |

### 1.3 已确认的具体问题与场景

#### SF-1（中偏高）数据分区卷标不在指纹，改卷标后仍按旧卷标安装

- 代码链：`extra_partitions`（`layout_editor.rs:129-144`）把 `r.label.read(cx).content()` 放进 `ExtraPartition.label`；`build_reinstall_cfg`（`reinstall.rs:753`）拷入 `cfg.extra`；`unattend::generate` 的 `disk_configuration`（`unattend.rs:392-399`）调用 `sanitize_data_label(&e.label)` 并写入 `<Label>`。
- 指纹链：`layout_text`（`layout_editor.rs:146-157`）只拼 `r.letter` 与 `o.size_mb / 1024`，**完全没有 label**；`settings_fingerprint`（`reinstall.rs:368-385`）只拼 `layout_text`。
- 场景：
  1. Custom 模式，D: 卷标"软件"、E: 卷标"数据"；完成制作，Ready 就绪（U 盘上的 `autounattend.xml` 已是 `<Label>软件</Label>` / `<Label>数据</Label>`）。
  2. 用户回到"② 磁盘与分区"，把 D: 卷标改成"备份"，把 E: 改成"影音"（或只改一个）。
  3. 因为 `layout_text` 不变，`settings_fingerprint(cx) == r.fingerprint`，Ready 栏**不出现**"设置已更改"，"重新写入"按钮也不出现；用户直接点"立即重启并全自动重装"。
  4. 重启后应答文件仍写入旧卷标；新系统里 D:/E: 卷标与界面当前显示不一致。最终确认框（`reinstall.rs:881-884`）只展示 `r.layout_text`，也不含卷标，用户没有第二次发现机会。
- 影响：纯粹"所见非所得"；不会误删盘，但用户认为改过的卷标/规划未生效，且没有过期提示。属于 `settings_fingerprint` 最直接、最确定的遗漏。
- 证据：上述行号；R6 要求"每个新分区可设置卷标、盘符、大小"（`docs/REQUIREMENTS.md:33`），R7 要求最终确认框列出新分区方案（`docs/REQUIREMENTS.md:34`）。
- 修复建议：
  - 不再用展示字符串当指纹；构造结构化 `ReadySnapshot`（实现 `PartialEq`），至少包含：`edition_idx`、`lang_idx`、`user/pass/pc`（按实际规范化后的值）、4 个复选框、`size_mode`、`sys_gb`、按顺序的 `ExtraPartition { size_mb, letter, sanitized_label }`、系统盘 `(number, disk_id, size)`、`uefi`、`timezone`、镜像身份、目标 U 盘身份。
  - Ready 保存该快照；渲染/重启前直接用 `current_snapshot() == ready.snapshot` 判定，而不是字符串比较。
  - 生成应答文件时使用同一个快照（避免"写的时候用 A、比较的时候用 B"）。
  - 同步修改最终确认框，把卷标也列出（或者至少标注"卷标见分区编辑器"）。

#### SF-2（中）亚 GB 大小与"占满剩余↔固定"切换不在指纹

- 代码链：`parse_gb`（`layout_editor.rs:56-63`）用 `f64` 解析后 `(v * 1024.0) as u64` 得到 MB；`extra_partitions`（`129-144`）把 `o.size_mb` 原样写入 `ExtraPartition.size_mb`；`unattend::create_partition`（`unattend.rs:342-347`）写 `<Size>{s}</Size>`；fill 行写 `<Extend>true</Extend>`。而 `layout_text`（`layout_editor.rs:149-151`）用 `o.size_mb / 1024`（整数整除）且不记录 fill。
- 场景 A（亚 GB）：
  1. Ready 时 D: 填 `100.5` GB（`102912` MB，`layout_text` 显示 `100 GB`）。
  2. Ready 后改为 `100.9` GB（`103321` MB，`layout_text` 仍 `100 GB`）。
  3. 指纹不变，无"设置已更改"；重启后按 `102912` MB 分区，而行输入框显示 `100.9`。两者相差约 0.4 GB（极端情况下接近 1 GB）。
- 场景 B（fill 切换）：
  1. D: 固定 100 GB，E: 占满剩余（实际剩余 200.6 GB；`layout_text` 显示 `E: 200 GB`，应答文件写 `<Extend>true</Extend>`，实际 200.6 GB）。
  2. Ready 后点 E 的"占满剩余"取消按钮：`toggle_fill`（`layout_editor.rs:238-254`）把输入框设成 `eff_gb = size_mb/1024 = 200`，`fill=false`；`layout_text` 仍 `E: 200 GB`。
  3. 指纹不变；重启后应答文件变成固定 `<Size>204800</Size>`，E: 少了约 0.6 GB。反向（固定 200 → fill）同样可能文字不变而 XML 改变。
- 影响：与 SF-1 同类，但会实际改变新分区容量；用户以为容量已调整。系统分区大小不受影响（`sys_gb` 是整数 GB，已在指纹内）。
- 修复：同 SF-1 的结构化快照；另外 `layout_text` 只用于展示，不应作为比较依据。建议快照里存 `Option<u64>` 的 `size_mb` 与 `fill` 语义（`None` 表示 Extend）。

#### SF-3（中）镜像/来源不在 Ready 快照或指纹；"修改 ISO/源"不触发过期

- 应答文件确由镜像决定：`prepare_unattend`（`writer.rs:286-329`）从镜像读取架构（289-295）、`/IMAGE/INDEX` 与 EDITIONID（300-322）、默认语言（311-316）；`unattend::generate` 把 `image_index` 写进 `<InstallFrom>`（`unattend.rs:450-455`），把 `image_language` 写进 `<UILanguage>`（`unattend.rs:411-412`）。U 盘上安装文件本身也来自该镜像。
- 来源由共享状态决定：`build_source`（`common.rs:203-225`）读取 `source_mode`、`iso_path`、`product_index`、`lang_index`、`download_dir`；`product_select` 的 `on_change`（`app.rs:264-276`）修改 `product_index` 并重载语言；在线 `arch` 取 `PRODUCTS[product_index].arch`（`common.rs:220`）；`set_iso_path`（`app.rs:490-496`）把来源切到 Local；根元素 `on_drop`（`app.rs:621-628`）也直接改 ISO。
- 指纹只含 `re.edition_idx` 与 `re.lang_idx`（`reinstall.rs:371-372`），**不含** `source_mode`/`iso_path`/`product_index`/`lang_index`/`download_dir`；Ready（`reinstall.rs:38-48`）没有任何镜像身份字段；最终确认框（`881-884`）也只显示布局。
- 场景：
  1. 用 ISO A（Win11 24H2）完成重装 U 盘，Ready 就绪。
  2. 用户回到"① 镜像与 U 盘"（或把另一个 ISO 拖进窗口）选择 ISO B（Win10 22H2）；界面没有"设置已更改"（`edition_idx` 没动，或用户只在系统设置里改版本才会触发），也没有"重新写入/重新制作"入口。
  3. 点"立即重启并全自动重装"：U 盘里仍是 ISO A + 针对 A 的应答文件，所以安装的是 A；界面当前却显示 ISO B。确认框只写"重装后的分区方案"，不显示版本/镜像，用户无法在最后一步发现。
  4. 同理：在线模式下切到另一个产品/架构/语言（只影响下次下载的 ISO），或改变下载目录，都不会使 Ready 过期；如果此前不是 Ready 而是之后点"制作"，则会按新源做。若用户先改变某个已在指纹内的设置以触发"重新写入"，重新制作才会用新镜像。
- 语义辨析：这不是"U 盘上的应答文件与 U 盘上的镜像不匹配"（它们彼此仍匹配），而是"用户当前选择的来源"与"Ready 声称将执行的安装"脱节；而 `settings_fingerprint` 的注释（`reinstall.rs:367`）写的是"影响应答文件内容的**全部**设置"，镜像确实影响应答文件内容（image_index/image_language/arch），所以它属于该机制未覆盖的字段。
- 修复：
  - 在 Ready 中保存镜像身份：Local 用 `(path, size, mtime)` 或文件哈希；Online 用 `(product_index/arch, sku/语言, 下载文件路径/哈希)`；同时在指纹/快照比较中包含。
  - 重启确认与 Ready 栏显示"将安装：<镜像名> · <版本>"，避免只显示布局。
  - 更简单的替代：在 `set_iso_path`/`set_source`/产品或语言变更处，如果 `re.ready.is_some()`，直接清空 Ready 并提示"镜像已更改，需重新制作 U 盘"。

#### SF-4（中）系统盘身份/容量、UEFI 模式、时区不在指纹；Ready 的系统盘基线来自任务结束时的重读，而非写入应答文件的快照

- 写入侧：`build_reinstall_cfg`（`reinstall.rs:722-758`）使用 `self.re.sys`（`system_disk()` 的页面快照）取 `disk_number`、`disk_id`、`disk_size`、`uefi`、`timezone`（`733, 736, 746`）；`system_disk()`（`diskinfo.rs:246-258`）由 `%SystemDrive%` 映射到物理盘。
- Ready 侧：`on_prepared`（`reinstall.rs:252-267`）在任务结束时**重新**调用 `diskinfo::system_disk()`，把新的 `number`/`disk_id` 写进 Ready（`sys_no/sys_id`）；`layout_text`/`fingerprint` 在 `app.rs:314-319` 也是在任务结束时按当前状态计算的。
- 指纹不含 `re.sys`、`is_uefi()`、`default_timezone()`；`layout_text` 对 Full 模式恒为"系统分区 C: 占满整块磁盘"，对系统盘容量不敏感；Custom 模式才可能因容量变化改变 C: 大小文本。
- 重启侧：`ask_confirm_reboot`（`reinstall.rs:868-900`）列出的"将被清除的分区"取自**当前** `re.sys`（871-880），而非应答文件里的 `cfg.disk_number`；`do_reboot`（`902-930`）只比对当前系统盘与 Ready 的 `sys_no/sys_id`（905-909），通过后由 `target_for_drive`/`boot` 按 `r.drive` 设置启动项；WinPE 守卫按 `cfg.disk_number + cfg.disk_id`（`unattend.rs:722, 760-783`）核对。
- 场景（低概率、高影响）：
  1. 打开重装页时 `re.sys` = 磁盘 0 / Disk ID X；用户停留一段时间（或任务运行数分钟）期间系统盘身份发生变化（磁盘重排、热插拔/存储控制器变化、`%SystemDrive%` 指向变化等；更常见的是 `re.sys` 未随 `set_disks` 刷新而陈旧）。
  2. 制作 U 盘时 `build_reinstall_cfg` 用**旧**磁盘 0/X 写了应答文件；任务结束时 `on_prepared` 读到**新**系统盘（如磁盘 1/Y），Ready 记录 1/Y，`layout_text`/指纹也基于新盘。
  3. 回到 Ready：指纹比较的是当前状态与"新盘"快照（若容量/布局不同则可能提示；Full 且容量未变时可能不提示）；最终确认框列出新盘 1 的分区；`do_reboot` 比对当前 1/Y 与 Ready 1/Y → **通过**。
  4. 重启后 WinPE 守卫按旧 `RB_NO=0` 找盘；若旧盘 0 仍在且 ID 仍为 X（这正是它被写进 XML 的原因），守卫会认为"身份一致且不是 USB"→ **放行并清空旧盘 0**；若 0 号已是别的盘或找不到，则安全中止。也就是说，界面/确认框/重启前复核都指向盘 1，实际应答文件却指向盘 0。
- 影响：在罕见的状态变化下可能清空错误磁盘；常规情况下（系统盘不变）不会触发。概率低，但一旦触发后果严重，且现有 `do_reboot` 复核并不能防住，因为它比较的是"新基线"。
- 其它遗漏：
  - **时区**：`default_timezone()` 写入应答文件（`reinstall.rs:736`），用户在 Windows 设置里改时区后 Ready 不提示；重装后仍用旧时区。影响小但属于"影响应答文件内容"。
  - **UEFI 模式**：`cfg.uefi` 决定 EFI+MSR 还是系统保留以及 MBR/GPT（`unattend.rs:377-391`；`reinstall.rs:770-773`）；同一会话内通常不变。
  - **确认框"被清除的分区"**：取自 `re.sys`（可能已过期/已被刷新成另一块盘），不是 cfg 的目标盘；与上面场景叠加时会列错盘。R7（`docs/REQUIREMENTS.md:34`）要求列出被清除的分区。
- 修复：
  - Ready/`ReadySnapshot` 保存**生成应答文件时**使用的 `(disk_number, disk_id, disk_size, uefi, timezone)`（可直接从 `cfg` 回填或让 `Plan`/`Finished` 携带）。
  - `do_reboot` 复查当前系统盘必须等于快照身份（而不是任务结束时的重读值）；不相等直接拒绝并提示"系统盘信息已变化，请重新制作 U 盘"，绝不允许用新身份放行旧应答文件。
  - 触发 `refresh_system_disk` 的时机扩大到磁盘列表变化（`set_disks`）以及构建计划前；在 `build_reinstall_cfg` 内重新取一次系统盘或校验快照仍成立。
  - 指纹/快照比较纳入系统盘身份、UEFI、时区；或者更简单：Ready 生成时记录，后续任何系统盘/UEFI/时区变化即失效。
  - 最终确认框的分区列表使用快照中的目标盘信息（与 `do_reboot` 校验一致）。

#### SF-5（中低）`selected_disk` 纳入指纹是误报，同时又不构成 U 盘身份

- 指纹末项 `selected_disk`（`reinstall.rs:381-383`）是左侧当前选中的 U 盘磁盘号，不属于应答文件内容；Ready 的 `drive` 是盘符字符串（`reinstall.rs:252-263, 902-915`）。
- 场景 A（误报）：Ready 就绪后，用户切到"启动盘"页选了另一块 U 盘，再回到"一键重装"：`selected_disk` 变化 → 显示"设置已更改：U 盘上的应答文件是按旧设置生成的"，并只有"重新写入"按钮；但原 U 盘的应答文件完全没变，用户只需重新选中原 U 盘即可恢复（`set_disks` 的选中保持逻辑在 `app.rs:366-367`）。提示原因与实际不符，容易让用户以为 U 盘坏了或设置真的被改。
- 场景 B（识别力不足）：把 U 盘换成另一块（Windows 可能复用同一个磁盘号与盘符）时，`selected_disk` 不变、`layout_text` 不变 → 指纹不变，Ready 仍显示就绪；`do_reboot` 只按 `r.drive` 找盘（`reboot.rs:162-190`），可能把 BootNext 指向新 U 盘。详见 WF-04。
- 修复：从"应答文件指纹"中移除 `selected_disk`；另设 `Ready.media` 身份（U 盘 `number + serial + vendor/product/size` 或至少 `number + serial`、分区 GUID/签名、盘符、EFI 文件/应答文件内容标记），在重启前重新枚举并核对；媒体变化时提示"U 盘已更换/盘符变化，请重新写入"；不要只比较磁盘号或盘符。
- 交叉引用：WF-04 描述了 Ready 不随其他作业/换盘失效的完整链路。

### 1.4 指纹修复的总体建议

1. **不要用展示字符串当指纹**。`layout_text` 是给用户看的（会截断、丢字段），实现 `ReadySnapshot` 结构体并用 `PartialEq`，生成应答文件与比较都用它。
2. **快照来源统一**：`Plan` 在确认时冻结全部输入（包括镜像身份、系统盘身份、目标 U 盘身份）；任务完成后 Ready 保存"实际执行的 Plan 快照"，不要在 `on_tick` 里重新取当前 UI 状态。
3. **指纹范围**：所有会改变 `autounattend.xml`/`guard.cmd`/安装介质内容的输入 + 目标磁盘身份；不含纯导航/展示状态（`selected_disk`、`tab`、`ack`、`sha_input` 若不是本次制作校验的输入则可单列）。
4. **测试**：为指纹写表驱动单测（见 §5），至少覆盖卷标、100.5→100.9 GB、fill 切换、ISO 切换、系统盘身份变化、selected_disk 变化不应误报。

---

## 2. 问题清单（其他领域）

> 级别：**高** = 可能造成数据丢失/误清盘/系统级误操作；**中** = 明确逻辑/功能错误、误导、可恢复的状态卡死；**低** = 体验/边界/健壮性。  
> 类型：**确认缺陷**（代码逻辑确定）、**风险**（依赖故障/外部条件）、**待实测**（需运行/OS/固件验证）。

### A. 任务生命周期、关闭保护与重启接管

#### WF-01（高｜确认缺陷）重启倒计时不是全局忙碌/模态状态：可切页隐藏倒计时、可启动其他写盘任务

- 位置：`app.rs:280-297`（`busy()` 只等于 `job.is_some()`；`try_close` 才检查 counting）、`378-398`（`set_page` 只拦 `busy()`；倒计时期间切页成功，`re.reboot` 保留但新页面不显示）、`400-420`（`start_job` 不检查 counting）、`330-332`（`on_tick` 在 `job` 存在时仍执行 `re.tick()`，倒计时继续）；`reinstall.rs:292-294`（`tick()` 只判断 Counting）、`655-668`（倒计时 UI 仅在 Reinstall 页渲染）；`boot.rs:180-184`、`format_page.rs:391-395`（开始按钮只检查 `boot_missing`/`format_missing`，不检查 counting）；`common.rs:347-351`（设备行选中只检查 busy）；`app.rs:562`（状态栏：`busy` 才显示"正在执行…"，倒计时时仍显示"就绪"）；`reboot.rs:255-260`（`InitiateSystemShutdownExW(..., 1, 1, ...)` 强制关闭应用）。
- 场景：
  1. 用户完成重装 U 盘、勾选已备份、点"立即重启并全自动重装"并确认；`RebootPhase::Counting` 开始，20 秒倒计时。
  2. 用户趁倒计时切到"启动盘"或"磁盘工具"页（活动栏 `set_page` 允许，因为 `busy()` 为 false；`render_activity_bar` 在 `app.rs:546-558` 无倒计时禁用态）。倒计时横幅与"取消重启"按钮从界面消失；状态栏显示"就绪"。
  3. 用户甚至可以在这 20 秒内启动"一键制作启动盘"或"格式化"：`ask_confirm_boot`/`ask_confirm_format` 只检查 `busy()`（`boot.rs:210-212`、`format_page.rs:400-402`）；确认后 `start_job` 开始写盘。倒计时到点后，Windows 强制重启/关机，正在写的 U 盘/磁盘被中断（`force_apps=1`）。若此时 U 盘已开始被改写，重装 U 盘可能半成品，重启后 BootNext 指向的介质状态不确定；若格式化的是另一块盘则是正常重启进入重装流程，但用户以为只是"先干点别的"。
  4. 即使用户只是切页忘记回来，也会在没有任何可见倒计时/取消入口的情况下重启。
- 影响：潜在数据丢失（中断写盘）；倒计时这一破坏性动作缺乏全局可见性与可取消性；状态栏信息错误。这是本次审计最应优先修复的流程问题。
- 证据：上述行号；R4/R7（`docs/REQUIREMENTS.md:31, 34`）要求可取消与三次确认；`REINSTALL_GUIDE.md:20` 说明 20 秒内可取消——前提是用户能看到并点到。
- 修复建议：
  - 引入全局 `locked()`/`modal()`：`busy() || matches!(re.reboot, Counting{..})` 用于 `set_page`、设备选择、刷新、开始新任务（`ask_confirm_*` 与 `start_job` 双重检查）、`on_drop`。
  - 倒计时期间在所有页面顶部/底部显示全局倒计时条与"取消重启"按钮；`render_status_bar` 显示"将在 N 秒后重启"。
  - 或者让倒计时只作为最终确认的延续，期间禁用所有导航/编辑，只留取消。
  - 到期后 `on_tick` 处理状态（见 WF-24）。
  - 增加"开始新任务前若 counting 则拒绝"的防御性检查，而不只依赖 UI 禁用。

#### WF-02（高｜风险，代码路径确定）遗留 BootNext / 一次性令牌清理不完整，取消后下次普通重启可能直接进入清盘重装

- 位置：
  - `reboot.rs:192-220`：`arm_next_boot` 写入 `Boot####` + `BootNext` 并读回校验；`226-244`：`cleanup_stale` 只在 RBoot 启动时运行（`main.rs:35-42`，且要求 `is_elevated()`）；`247-252`：`disarm` **忽略所有错误**（`enable_privilege` 失败、`SetFirmwareEnvironmentVariableExW` 失败都静默）；`254-267`：`reboot_now`/`cancel_reboot`。
  - `reinstall.rs:902-930`：`do_reboot` 在 `arm_next_boot` 成功而 `reboot_now` 失败时调用 `disarm(slot)`，但忽略 disarm 结果，状态为 `Failed`（可关闭窗口）。
  - `reinstall.rs:932-944`：`cancel_countdown` 先 `cancel_reboot()` 再 `disarm(slot)`，**同样忽略 disarm 结果**；只要 `cancel_reboot` 返回 Ok 就进入 `Idle`，界面显示已取消。
  - `REINSTALL_GUIDE.md:45` 建议替代取消方式"命令行 `shutdown /a`（下次启动 RBoot 会自动清理遗留的一次性启动项）"；README `27` 也说明 `disarm` 只在应用内取消时发生。`shutdown /a` 只中止关机，不会清除 UEFI `BootNext`（`shutdown` 文档：`/a` 只中止挂起的关机；`/fw` 才是清固件启动相关，见 https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown ）。
  - `unattend.rs:722, 760-783`：守卫只核对 `armed.flag`、固件模式、Disk ID、非 USB，不区分"用户已取消"；取消/崩溃不会消耗 `armed.flag`（它在制作/注入时写入，`writer.rs:337-340`）。
- 场景（任选其一）：
  1. 倒计时期间用户按指南用 `shutdown /a` 取消（而不是点界面按钮）；BootNext 仍指向重装 U 盘、`armed.flag` 仍在。用户没有再次启动 RBoot（或再次启动时未提权导致 cleanup 跳过），然后正常重启电脑 → 固件读取 BootNext → 从 U 盘启动 → 守卫核对通过 → 清盘重装。用户明确取消过，却发生清盘。
  2. 倒计时期间 RBoot 崩溃/被任务管理器结束；若关机仍会执行，则按预期进入重装；若用户随后 `shutdown /a`，同上。
  3. 界面内取消：`AbortSystemShutdownW` 成功但 `disarm` 因权限/固件写入失败；UI 进入 `Idle` 并显示正常；下一次重启自动进入清盘重装。`cancel_countdown` 没有任何错误提示。
  4. `arm_next_boot` 成功、`reboot_now` 失败、`disarm` 失败：界面显示"无法重启接管"（用户可关闭窗口），但 BootNext 仍在；日后正常重启会进入重装。
- 影响：高——用户以为已取消或重装未启动，实际下次重启会清空系统盘。守卫的 10 秒"断电可中止"（`unattend.rs:785-787`）是最后防线，但不是用户可预期的取消语义。
- 证据：上述行号；`shutdown /a` 文档；`reboot.rs` 注释 `222-224` 自己承认"倒计时期间程序被杀/崩溃后用 shutdown /a 取消"的遗留场景，仅靠下次启动清理。
- 修复建议：
  - `disarm` 返回 `Result<()>`；写入后用 `get_efi_var("BootNext")` 读回确认已清除（必要时重试/报错）。`cancel_countdown`/`do_reboot` 失败分支若未能清除 BootNext，必须保持阻塞状态并明确告警"一次性启动项未能撤销，请勿重启，先运行 RBoot 清理/手动删除启动项"；不要显示为普通 Idle/Failed。
  - 在取消/失败时清除 `armed.flag`（或写入 `cancelled` 标记），使守卫在 U 盘侧也拒绝，即使 BootNext 残留也不会清盘；这是双重保险（需注意再次重用 U 盘时重新上膛）。
  - `cleanup_stale` 不只在应用启动时做：可考虑注册一个一次性启动任务/计划任务/服务在下次开机时清 BootNext；或提供明显的"清理一次性启动项"入口并支持 CLI；至少把指南改为"取消后必须重新打开 RBoot 并等待清理完成"。
  - `cleanup_stale` 在未提权时也给出提示（当前静默跳过）。
  - 启动时如果 `cleanup_stale` 失败，应在界面显著提示而不是只写 notes 日志（`main.rs:38-40` 仅 `logging::note`）。
- **与 06 报告 H-1 的关系（交叉核对见 §6.1）**：H-1 的触发链与本条一致。需强调：应用内"取消重启"会执行 `disarm`（即使 `cancel_reboot` 返回 Err），因此**不是所有取消路径都会留下 BootNext**；H-1 的真实触发是"没有点应用内取消"（按指南 `shutdown /a`、外部中止、进程被杀）或 `disarm` 本身失败（06-M-6）。另外，第二实例启动时的 `cleanup_stale` 也是一条"外部清除"路径（见 §6.2）。

#### WF-03（中｜确认缺陷+OS 机制，待发布版实测）自动提权使"拖入 ISO"在发布版不可用

- 位置：`main.rs:27-34`（发布版非管理员时自动 `runas` 重启）；`app.rs:621-628`（根元素 `on_drop` 是唯一拖放入口）；`boot.rs:72`（界面文案"将 Windows ISO 拖入此处"）；`common.rs:86`（`drag_over::<ExternalPaths>`）；`README.md:39`（宣传"直接把文件拖进窗口"）。`[gpui-win] window.rs:1091-1230, 1460-1468` 使用 OLE `RegisterDragDrop` 注册 `IDropTarget`；全 crate 未调用 `ChangeWindowMessageFilterEx`/`WM_DROPFILES` 等 UIPI 规避。
- 机制：Windows UIPI 阻止低/中完整性进程（普通 Explorer）向高完整性（提权）窗口投递拖放消息；以管理员身份运行的程序不能作为从资源管理器拖放的目标。微软官方博客明确说明"drag and drop from Windows Explorer will not work if your application is elevated"，且 `ChangeWindowMessageFilterEx` 因拖放所需消息而不被推荐作为安全方案（https://learn.microsoft.com/en-us/archive/blogs/patricka/q-why-doesnt-drag-and-drop-work-when-my-application-is-running-elevated-a-mandatory-integrity-control-and-uipi ；相关讨论 https://stackoverflow.com/questions/1171474/drag-drop-between-medium-high-integrity-level-processes-in-windows-vista 、https://helgeklein.com/blog/how-to-enable-drag-and-drop-for-an-elevated-mfc-application-on-vistawindows-7/ ）。OLE `RegisterDragDrop` 目标同样受此限制。
- 场景：用户双击发布版 `rboot.exe` → UAC 提权 → 从资源管理器拖 ISO 到窗口 → 没有任何 `Entered/Submit` 事件，`on_drop` 不触发，虚线下框不会高亮，ISO 无法设置；用户只能点"选择文件"。仅当以非管理员运行（写入会失败）或 Explorer 也提权时才可能工作。
- 影响：B1 明确要求的"拖入"在发布版（目标使用方式）失效，且界面/README 承诺了该行为；不造成数据损失，但核心交互之一不可用。
- 修复建议：
  - 架构上拆分：主 UI 以普通完整性运行以接收拖放，把需要特权的磁盘/写盘操作交给提权子进程/服务（UAC 只在真正写盘时触发）；或
  - 若坚持整个进程提权：检测 `is_elevated()`，在提权时**隐藏/改写**拖入文案与 `on_drop`，明确提示"以管理员运行时 Windows 不允许从资源管理器拖放，请点击选择文件"；不要显示虚假的可拖入提示。`ChangeWindowMessageFilterEx` 对 OLE/完整拖放并不可靠，不建议单独采用。
  - 在发布版实机验证；如不能修复，应在 README/需求文档中标注"拖入仅非管理员模式可用"。

#### WF-04（中｜风险，代码逻辑确定）Ready 未绑定 U 盘物理身份与内容：换盘/重写/盘符变化后仍显示就绪

- 位置：Ready 结构 `reinstall.rs:38-48`（无 U 盘号/序列号/分区签名/内容哈希）；`do_reboot` `902-915` 只用 `r.drive`（盘符字符串）与 `r.sys_no/sys_id`；`target_for_drive` `reboot.rs:162-190` 按 `letter_disks(letter)` 找盘，再找该盘上带该盘符的分区，**不校验**它是否是当初写入的那块 U 盘、也不校验文件系统类型（见 WF-05）；`on_tick` 重装完成 `app.rs:313-319` 只传 `f.drive`；`set_disks` `app.rs:357-373` 按磁盘号重建列表；`set_disks` 的选中保持只按磁盘号（`366-367`）；`render_ready_bar` `reinstall.rs:680-692` 只看指纹；`set_page` `378-398` 可在 Ready 时切页；`on_tick` 对其他两类任务完成后（`313-325`）不触碰 `re.ready`。
- 场景 A（其他页面改写同一 U 盘）：
  1. Reinstall Ready（U 盘 F: 上有 `autounattend.xml`、`rboot\guard.cmd`、EFI 文件）。
  2. 用户切到"启动盘"页，用同一 U 盘做普通启动盘（`build_boot_plan` 只要求选择 U 盘；`usb_list` 使用共享 `selected_disk`；不会清 `re.ready`）。制作过程会清空并重建 U 盘；完成后 `re.ready` 仍为 Some，指纹（`selected_disk` 不变、`layout_text` 不变）也不变 → 回到 Reinstall 仍显示"重装 U 盘已就绪"。此时 U 盘上已无应答文件（或只有普通安装盘），`target_for_drive` 仍可能找到 EFI\BOOT 并设置 BootNext；重启后进入普通 Windows 安装界面，而不是自动清盘重装。用户界面没有任何"U 盘内容已被改动"的提示。
  3. 同理，切到"磁盘工具"格式化这块 U 盘（它在格式页列表中且未受保护）：格式化后 `re.ready` 不变；若盘符/EFI 文件已消失，`do_reboot` 报"找不到重装 U 盘"进入 `Failed`；用户点"重试"只是回到 Idle（`reinstall.rs:669-676`），`r.drive` 仍是旧值，继续点仍失败。唯一出路是触发指纹变化后"重新写入"或重新制作。
  4. 若格式化后盘符/EFI 文件被 Windows 重新分配为同一盘符且仍有 EFI 文件（另一块启动盘），BootNext 会指向它。
- 场景 B（换 U 盘，同号同盘符）：
  1. Ready 后拔出 U 盘，插入另一块 U 盘；Windows 可能复用相同磁盘号（如 disk 2）与相同盘符（F:）。`set_disks` 看到 `all` 变了，但 `selected_disk` 仍是 2 → 指纹不变；Ready 仍"就绪"，`usb_name/drive` 还是旧的。
  2. `do_reboot` 只核对系统盘（`r.sys_no/sys_id`，系统盘未变）→ 通过；`target_for_drive(F:)` 找到新 U 盘 → 设置 BootNext 指向它。
  3. 结果取决于新 U 盘：若是另一块本工具制作的重装 U 盘且针对同一系统盘，守卫的 `armed.flag` 与 Disk ID 都通过 → 实际按**新 U 盘里**的旧设置清盘重装，界面/确认框展示的是旧 U 盘设置；若是普通 Windows 安装盘 → 进入手动安装；若是无 EFI 文件的盘 → `target_for_drive` 失败。
- 场景 C（盘符变化）：U 盘拔出后重插，磁盘号不变但盘符从 F: 变 G:。`set_disks` 中 `selected_disk` 仍是该磁盘号，指纹（磁盘号）不变 → 无"设置已更改"；`r.drive` 仍是 F:；`do_reboot` → `target_for_drive("F:")` 找不到 → `Failed`；"重试"只回到 Idle，仍用旧 `r.drive`；没有更新 Ready 盘符的路径（只能改某个指纹内设置触发"重新写入"或重新制作）。Ready 进入不可用状态。
- 影响：用户可能从错误的介质启动/安装，或界面声称就绪但实际无法自动重装；不会直接误删（守卫对系统盘 Disk ID 有核对），但具有误导性与状态卡死。
- 修复建议：
  - Ready 保存媒体身份：`disk.number` + `serial/vendor/product/size`（`UsbDisk` 已有）、分区签名/GUID、盘符、`uefi_boot`、以及写入后的应答文件/守卫文件哈希或 `armed.flag` 内容；`do_reboot` 重新枚举并匹配该身份，重新计算盘符（按分区签名/盘符匹配），找不到/不一致则拒绝并提示重新写入，而不是继续按旧盘符。
  - 任何非 Reinstall 作业若目标磁盘 == Ready 媒体，清空 `re.ready` 并提示；`set_disks` 中媒体身份变化（序列号/磁盘号/盘符/EFI 文件/应答文件存在性）时使 Ready 失效；Media 消失时不要用"设置已更改"文案，应显示"U 盘已移除/更换"。
  - 接收 Ready 的 `usb_name` 仅用于展示，不能替代身份校验。
  - 把 `Finished.warnings` 传入 Ready 并在 Ready 栏展示（特别是 Legacy BIOS bootsect 失败、已有盘无 EFI 文件等，见 WF-05）。
  - 提供"重新写入"入口覆盖媒体身份/盘符变化（当前只在指纹不匹配时出现）。

#### WF-05（中｜确认缺陷）已有启动盘为 NTFS 或无 `\EFI\BOOT` 时，UEFI 主机上自动重启链路自相矛盾

- 预检：`probe_existing_usb`（`writer.rs:508-541`）定义 `uefi_boot = is_fat && [bootx64.efi,...].any(exists)`（529-532），并说明"NTFS 启动盘（如 Rufus 的 UEFI:NTFS）上的 `\EFI\BOOT` 固件读不到，不能作为一次性启动目标"（530）。面板对 `uefi_boot=false` 显示"没有 UEFI 启动文件：无法自动设置一次性启动项，重启时需手动选择 U 盘"（`reinstall.rs:551-554`）；注入时也 push 同样的 warning（`writer.rs:568-571`）。
- 但后续链路只按主机固件判断：`render_ready_bar`（`reinstall.rs:655-717`）用 `let uefi = diskinfo::is_uefi()`，UEFI 主机一律提示"点击后设置一次性 UEFI 启动项并倒计时重启"（694-698），按钮"立即重启并全自动重装"（710）；`ask_confirm_reboot` 一律写"直接从 U 盘引导"（881-884）；`do_reboot`（`reinstall.rs:910-915`）在 UEFI 下总是 `target_for_drive(&r.drive)` + `arm_next_boot`，**没有读取** `re.existing.uefi_boot` 或卷文件系统。
- `target_for_drive`（`reboot.rs:162-190`）仅检查 `\EFI\BOOT` 文件是否存在（178-182），不校验分区是否为 FAT；对 NTFS 上的 EFI 文件会照常构造设备路径并设置 BootNext，但 UEFI 固件通常无法读取 NTFS 分区上的启动文件 → BootNext 启动失败（回退到原系统/其他项）。若连 EFI 文件都没有，`target_for_drive` 直接 Err → `RebootPhase::Failed`。
- 结果：
  - NTFS 且带 `\EFI\BOOT` 的已有盘（Rufus UEFI:NTFS 等）：面板说"需手动"，Ready 说"自动"；重启后无法从该盘引导，回到原系统；用户不知道是"固件读不了 NTFS"还是别的。BootNext/Boot#### 可能残留（见 WF-02）。
  - FAT 但无 `\EFI\BOOT` 的盘：面板警告需手动；点"立即重启"直接 `Failed`，界面无法走"手动重启"路径（只能自己从开始菜单重启并选盘）。
  - `Finished.warnings`（`writer.rs:568-571`）在 Reinstall 完成后被丢弃（`app.rs:314-319` 只传 `drive/name/layout/fp`；`render_reinstall_bottom` 只显示 `Err`，`reinstall.rs:618-620`），所以即便面板之前提示过，Ready 阶段也看不到。
- 修复建议：
  - Ready 保存 `boot_mode = Auto | Manual`（由主机固件 + 媒体 `uefi_boot`/FAT 决定）；`render_ready_bar` 的文案/按钮、`ask_confirm_reboot` 的描述、`do_reboot` 的路径都按 `boot_mode` 分支：Manual 时只倒计时重启并显示手动选盘指引（与 Legacy BIOS 一致），不要调用 `target_for_drive/arm_next_boot`；Auto 时才 arm。
  - `target_for_drive` 增加卷文件系统检查（必须 FAT），与 `probe_existing_usb` 的 `is_fat` 判定同源。
  - 在 `reinstall_missing` 或确认框中对"UEFI 主机 + 已有盘不可自动启动"给出明确说明；允许以手动模式继续。
  - 把警告（含 Legacy BIOS bootsect 失败）纳入 Ready 展示与日志提示；`Finished.warnings` 不应丢弃。
  - 对 `use_existing` 且 U 盘为 NTFS 的常见情况，考虑在注入阶段直接把 U 盘看作"必须手动选盘"。

#### WF-06（中｜确认缺陷）Legacy BIOS 下确认框/重启提示仍声称"自动从 U 盘引导/全自动重装"

- 位置：`reinstall.rs:881-884`：`ask_confirm_reboot` 的描述固定为"电脑将在 20 秒后重启，直接从 U 盘引导，并清空…"；`reinstall.rs:658-665`：Counting 横幅的说明也固定写"重启后电脑会直接从 U 盘引导并清空系统盘"（06 报告 L-5 已列出）；`reinstall.rs:916`：`do_reboot` 传给 `InitiateSystemShutdownExW` 的提示固定为"即将重启并从 U 盘全自动重装 Windows…"；`reinstall.rs:910-915`：Legacy 下 `slot=None`，没有 BootNext；`render_ready_bar` 的 note/按钮其实正确区分了 Legacy（694-698, 700-710："本机为 Legacy BIOS 模式，需重启后手动选择 U 盘启动" / "重启电脑（手动选 U 盘）"）。README `27`/`REINSTALL_GUIDE.md:9, 20` 也写明 Legacy 需手动。
- 场景：Legacy 主机用户看到确认框"直接从 U 盘引导"、倒计时横幅"重启后电脑会直接从 U 盘引导并清空系统盘"、关机提示"全自动重装"，点确认；20 秒后电脑重启，若未按启动菜单键（F12/F9/Esc 等）则回到原系统。用户可能误以为重装失败/程序无效；实际上只是手动引导没做。
- 影响：误导用户对流程的预期（非数据损失）；与产品自身 Ready 栏/文档矛盾。
- 修复：`ask_confirm_reboot`、Counting 横幅、`do_reboot` 的消息均按 `is_uefi()` 分支；Legacy 明确写"重启后需立即按启动菜单键选择 U 盘；不会自动进入安装"；确认框内列出该提示；可考虑在倒计时前给出更醒目的手动引导步骤。

#### WF-07（中｜确认缺陷）关闭受阻提示复用 `form_error`：busy 时不可见，结束后盖住任务结果

- 位置：`app.rs:285-297`（`try_close` 把提示写进 `self.form_error` 并 `notify`）；渲染处：`boot.rs:155-156`、`format_page.rs:368-369`、`reinstall.rs:615-616`；但这些页面在 `job.is_some()` 时优先返回进度面板（`boot.rs:151-153`、`format_page.rs:364-366`、`reinstall.rs:607-609`），不看 `form_error`；`render_ready_bar`（`reinstall.rs:655-691`）也不看 `form_error`；`on_tick` 任务结束（`app.rs:310-326`）不清理 `form_error`；仅 `start_job`（`402`）、`ask_confirm_*`（`boot.rs:213`、`format_page.rs:403`、`reinstall.rs:783, 832`）、`set_iso_path`（`494`）、`set_page`（`384`）会清空。
- 场景：
  1. 启动"一键制作启动盘"或"格式化"（busy=true）；点关闭窗口 → `try_close` 返回 false，设置 `form_error`；此时底栏是进度面板，提示不可见，用户以为关闭按钮没反应（窗口未关）。
  2. 任务成功/失败/取消结束；`on_tick` 清掉 `job`、写入 `last_result`；底栏恢复为普通操作条，但 `if let Some(e)=form_error` 优先于 `last_result` → 显示"无法开始：任务正在进行，关闭窗口会让 U 盘 / 磁盘停在半成品状态…"而不是"制作完成"或真实失败/取消原因。Boot/Format 都会。
  3. 倒计时期间在 Reinstall 页点关闭：`try_close` 设置"重启倒计时进行中…"，但 `render_ready_bar` 的 Counting 分支不显示 `form_error`，用户看不到提示（只能看到倒计时/取消按钮）；在 Boot/Format 页则能显示，但文案让用户"点击取消重启"而该页没有取消按钮（需切回重装页）。
- 影响：阻断关闭的反馈在关键时刻不可见；任务结果（尤其是失败原因）被旧错误覆盖，用户可能误判任务失败/成功。属于"信息误导"与状态残留。
- 修复：不要把关闭阻断写进 `form_error`；新增独立的 `close_blocked: Option<String>`（或临时通知），在进度面板/Ready 栏/倒计时横幅/所有页面的全局区域显示，并在 `on_tick` 任务结束、取消、页面切换时清除；`try_close` 失败时最好同时闪烁/提示关闭按钮附近。错误/结果展示应以 `last_result` 为本，`form_error` 只用于"本次点击无法开始"。
- 附带：`try_close` 文案称"格式化与 install.wim 拆分阶段无法取消，请耐心等待完成"，但进度面板在所有阶段都显示"取消"按钮（`common.rs:430-436`），参见 WF-10。

#### WF-10（中｜确认缺陷）格式化页的"取消"语义有误：不可取消阶段仍显示取消；FAT32 整盘取消后磁盘已清空却报"已取消"

- 位置：`formatter.rs:57-92`（整盘）：`check_cancel` 在锁盘后（64）、格式化之后（83）；`format_fat32`（`disk.rs:317-334`）与 `format_with_progress`（`formatter.rs:135-145`）内部**不检查**取消；`FAT32` 整盘：`format_fat32` 完成后执行 `check_cancel`（83），若此前点了取消 → 返回 `Err("操作已取消。")`，但分区表已重建、FAT32 已写入且**未执行** `mount_partition`（86），磁盘没有盘符/未挂载；`NTFS/exFAT` 整盘与分区模式：`format_with_progress` 期间取消被忽略，函数返回 `Ok`（整盘还会计入 `check_cancel` 之前的差异：整盘 NTFS 在 `format_with_progress` 之后没有 `check_cancel`，所以取消被完全忽略并显示成功；分区模式同样只在格式化前检查，120）。`try_close`（`app.rs:291`）声称"格式化…无法取消"；但进度面板对所有任务都渲染取消按钮（`common.rs:430-436`），点击后只是把 `cancel=true` 并记录"正在取消…"，任务阶段不变。
- 场景：
  1. 整盘重建 → FAT32，进度条进入"正在格式化为 FAT32"后点"取消"：界面长时间仍显示"正在取消…"；格式化实际继续跑完；随后 `check_cancel` 触发，底栏显示"格式化失败：操作已取消。"，但磁盘已被清空并格式化为 FAT32、没有盘符。用户以为"取消=什么都没发生"，实际数据已丢失。
  2. 整盘重建 → NTFS/exFAT，在格式化中点"取消"：`format_with_progress` 不检查取消，格式化完成后直接返回成功；底栏"格式化完成"，取消按钮没起作用（用户可能以为已取消但实际完成，反过来误导）。
  3. 分区模式格式化中点取消：同样被忽略并成功。
  4. 整盘 FAT32 在写分区表后、格式化前点取消：`check_cancel`（83）在格式化后才检查；若更早点取消（64 之后、格式化返回前）则行为同 1；若在锁盘/擦除前取消，可能已 `wipe_edges`/写分区表，错误文案仍只是"操作已取消"，未告知磁盘状态。
- 影响：取消语义与界面承诺不一致；最坏情况是用户以为取消成功，数据已被清空且分区未挂载/无盘符；需要手动再格式化/分配盘符。属于误操作/信息误导。
- 修复建议：
  - 在 `Shared` 中增加当前阶段是否可取消的标记（或 `cancellable` 状态），进度面板据此禁用/隐藏取消按钮并显示"此阶段无法取消"；`try_close` 提示与实际一致。
  - 对不可取消阶段不要再在完成后用 `check_cancel` 把成功转成"已取消"；若允许"标记取消、完成后停止"，应明确报告"磁盘已被清空/格式化，但后续挂载已取消"；FAT32 整盘若已格式化，应继续挂载并返回成功（或明确部分完成）。
  - 在 `format_with_progress` 内若确实要支持取消，需要能中止 FormatEx（较难）；否则在进入格式化前提示"开始后不可取消"。
  - 统一 Boot/Format 的取消完成文案：Boot 的 `check_cancel` 返回"操作已取消，U 盘内容不完整，请重新制作"（`writer.rs:98-100`）比 Format 的"操作已取消。"更清楚。

#### WF-08（中｜风险/机制，待实测）系统关机/注销不经过 `try_close`，任务进行中可被系统终止

- 位置：`main.rs:62-66` 只注册 `window.on_window_should_close`；`[gpui-win] events.rs:109` 仅处理 `WM_CLOSE`，`315-320` 调用 `should_close`；全 crate 未处理 `WM_QUERYENDSESSION`/`WM_ENDSESSION`（搜索无匹配）。`[gpui]` 的 `on_window_should_close` 文档（`window.rs:5760-5771`）只针对窗口关闭；Windows 会话结束走 `WM_QUERYENDSESSION`（参见 https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-queryendsession ），应用可返回 FALSE 或使用 `ShutdownBlockReasonCreate` 阻止关机。
- 场景：写盘/格式化任务进行中（或倒计时期间），用户从开始菜单选择"关机/重启/注销"或按电源键触发系统关机。RBoot 不会显示"任务进行中无法关闭"的确认，也不会阻止关机；系统会结束进程（`InitiateSystemShutdownExW` 的 `force_apps=1` 也会强制关闭）。写盘半成品；若此前已 arm BootNext 且系统正在关机，行为取决于是否已进入固件阶段。
- 影响：与"任务期间禁止关闭窗口"的承诺有差距（仅覆盖窗口关闭，不覆盖会话结束）。概率中低；可通过 `ShutdownBlockReasonCreate`/`WM_QUERYENDSESSION` 阻塞或至少在关机时取消任务并提示（需 gpui 暴露 HWND 或原生子类钩子；当前未暴露）。
- 修复建议：评估 gpui 是否可取得 HWND 并注册 `ShutdownBlockReasonCreate`/子类化处理 `WM_QUERYENDSESSION`；若不可行，在 README/需求中明确限制，并在关机前尽量让任务可快速取消（或缩短不可取消阶段）。此项需实机验证。

#### WF-09（中｜确认缺陷，条件触发）`on_prepared` 重新读取系统盘失败会丢掉 Ready；成功结果也无处显示

- 位置：`app.rs:313-324`：任务完成先 `self.job = None`，Reinstall 分支调用 `self.re.on_prepared(f.drive.clone(), name, layout, fp, cx)`，然后 `self.last_result = Some(res)`；`reinstall.rs:252-267`：`on_prepared` 先 `self.sys = Some(diskinfo::system_disk())`，仅当 `sys_ok()` 为 Some 才 `self.ready = Some(...)`；`reinstall.rs:618-620`：`render_reinstall_bottom` 只在 `Some(Err(e))` 显示失败，`Some(Ok)` 落入 `_` 分支；`610-641` 在 Ready 为 None 时展示 `missing`，而 `reinstall_missing`（597-599）会因 `sys_ok().is_none()` 返回"无法识别系统盘，不能制作重装 U 盘"。
- 场景：制作/注入 U 盘成功；任务结束时 `diskinfo::system_disk()`（`diskinfo.rs:246-258`，内部 `enumerate_all(true)`，逐个打开物理盘/读卷 extent）因瞬时失败（卷被占用、WMI/IOCTL 失败、环境异常等）返回 Err。此时：
  - U 盘已经写好，但 `re.ready` 仍为 None（`ask_confirm_*` 在启动前已清空它，`reinstall.rs:817, 856`）；
  - `last_result=Ok` 被忽略；底栏显示"准备就绪前还差一步：无法识别系统盘，不能制作重装 U 盘"；
  - 之后即使 `refresh-re` 让 `sys` 恢复，也**没有任何代码**重新构造 Ready（只有 `on_prepared`/调试 `preview_ready` 会）；用户只能重新制作整个 U 盘。
- 影响：一次瞬时读取失败导致已完成的制作失去 Ready 状态，必须重做（耗时较长且再次清空 U 盘）；成功结果不可见。若注入模式，用户还可能误以为没有写入而重复操作。
- 修复建议：Ready 的系统盘/媒体身份应来自 `build_reinstall_cfg` 的快照，而不是任务结束时的重读；若必须在结束时刷新，刷新失败不应丢弃完成结果——可保留 Ready 并标记"系统盘信息待复核，重启前会再次校验"，或在失败时给出"重新读取系统盘"按钮并允许从已写好的 U 盘重建 Ready；`last_result=Ok` 至少要显示"已写入 U 盘"并附警告。

#### WF-24（低｜确认缺陷）倒计时到期后状态不会自愈；外部中止关机后界面可能永远停在"1 秒"

- 位置：`reinstall.rs:292-294`（`tick` 只在 Counting 返回 true）、`655-668`（`left` 只由 `ends` 计算；不检查是否已超时）、`app.rs:330-332`（`re.tick()` 只用于 notify）；`try_close`（`app.rs:286-295`）在 Counting 期间一直拒绝关闭。
- 场景：`do_reboot` 成功调用 `InitiateSystemShutdownExW` 后，另一个进程/用户执行 `shutdown /a` 中止了关机（或系统策略阻止/关机被取消）。`RebootPhase` 仍为 Counting；20 秒后界面持续显示"将在 1 秒后重启并开始重装"；`on_tick` 每 200ms 重绘；窗口关闭被拒绝直到用户点"取消重启"（`cancel_reboot` 可能返回 Err → Failed）。如果用户离开，界面一直停在"1 秒"。
- **"窗口卡死"的准确表述（与 06-H-1 交叉核对，详见 §6.1）**：点 X/Alt+F4 会被 `try_close` 拒绝，但"取消重启"按钮仍渲染在 Counting 栏（`reinstall.rs:666`）；点击一次 `cancel_countdown`（`932-944`）后，无论 `cancel_reboot()` 成功（→ Idle）还是失败（→ Failed），都会执行 `disarm(slot)`，`RebootPhase` 离开 Counting，`try_close` 随即放行，窗口可关闭。因此这是"**关闭被拒 + 倒计时停在 1 秒**"的软锁，不是不可恢复的死锁；Reinstall 页还不显示拒绝原因（WF-07），且可切页丢失取消入口（WF-01）。若用户误以为卡死而结束进程，才落入 06-H-1 的外部中止路径。
- 修复：`on_tick` 在 `now >= ends` 时转入 `Expired`（已自动 disarm 并提示"关机未发生/已取消，可重新武装"）或 `Failed`；`try_close` 此时不应继续按 Counting 拒绝；`cancel_reboot` 失败时若已确认关机被中止，可转为提示而非"失败"；同时按 WF-07 把关闭被拒原因显示在倒计时栏（含"点击取消重启可退出"），并在倒计时期间保持取消入口全局可见。

### B. 页面状态、残留与误导

#### WF-11（中｜确认缺陷）格式化页分区布局读取失败被吞掉：确认框"零分区"，Partition 模式提示误导，甚至可沿用旧盘符

- 位置：`app.rs:342-349`：后台扫描把 `read_layout_with` 失败直接 `filter_map` 掉，`layouts` 只含 Ok；`app.rs:357-373` `set_disks` 传入；`format_page.rs:106-119` `on_disks_changed`：`self.layout = self.selected.and_then(|n| layouts.iter().find(...).map(|(_,l)| Ok(l.clone())))`——找不到时是 `None`（不是 `Some(Err(...))`）；`format_page.rs:231-244`：`None` 分支什么都不显示；`format_page.rs:274-311`：Partition 模式在 `layout_ok()` 为 None 时显示"该磁盘上没有已分配盘符的分区；请改用‘整盘重建’"（实际是没读到，不是没有）；`format_page.rs:415-437`：整盘确认框遍历 `self.fm.layout_ok()`，读不到则 `parts` 为空，描述变成"将删除下列所有分区："但列不出任何分区；`fix_part_letter`（`132-138`）只在布局为 Ok 时清理盘符——布局从 Ok 变为 None 时旧 `part_letter` 会保留。
- 场景：
  1. 某块非系统盘因 IOCTL 失败/盘被占用/驱动异常导致分区表读取失败：侧边栏仍显示该盘与"未初始化"？——`fm.layout` 为 None，不显示"无法读取分区信息"；整盘确认框没有任何被清除分区的列表（违反 F4 "操作前展示将被清除的分区"：`docs/REQUIREMENTS.md:45`）；用户仍可确认整盘重建。
  2. 先选中一块盘并选好分区 F:（`part_letter=Some('F')`），随后一次扫描中该盘布局读取失败：`layout=None`，`selected` 保持，`part_letter` 因 `fix_part_letter` 不执行而保留；`format_missing`（`343-361`）只检查 `part_letter.is_none()` → 不报缺；页面显示"没有已分配盘符的分区"（误导），但"格式化"按钮启用，确认框写"分区 F: 上的所有数据将被永久删除…"；`formatter::partition`（`formatter.rs:94-101`）只检查"F: 仅位于所选磁盘上"，若 F: 仍在该盘（可能已是另一个分区）就会直接格式化。也就是说，在一次读取失败后，可能在**看不到分区布局**的情况下格式化一个盘符对应的分区。
- 影响：违反"所见即所得"与 F4；极端情况下误格式化非预期分区（若盘符被重新分配）；信息误导（"没有分区"vs"读不到"）。
- 修复建议：
  - 把布局结果改为 `Vec<(u32, Result<DiskLayout, String>)>` 或在 `FormatState.layouts` 中保留错误；`on_disks_changed` 将读取失败映射为 `Some(Err(msg))`，在概览显示"无法读取分区信息"；整盘确认框在布局未知时明确写"无法读取该磁盘现有分区，仍将清空整盘"并要求额外确认（或直接禁止 Partition 模式直到读取成功）。
  - 布局从 Ok 变为 Err/None 或选中盘变化时清空 `part_letter`（`fix_part_letter` 处理 Err 分支）；`format_missing` 在布局未知时阻止 Partition 模式。
  - 确认框的 `parts` 列表应区分"无分区"和"读取失败"。

#### WF-12（中低｜确认缺陷+风险）自定义分区校验/盘符可用性存在缺口

1. **`layout_calc` 错误 ≠ `UnattendConfig::validate`**：
   - `layout_calc`（`layout_editor.rs:109-126`）只调用 `compute_rows` 检查新分区；不检查系统分区下限 `MIN_SYSTEM_MB = 50GB`、`overhead+sys+margin > total`（`unattend.rs:229-238`），也不检查 `extra` 与系统大小的组合（`unattend.rs:240-267`）。
   - 当系统盘较小（`build_reinstall_cfg` 最低允许 40GB，`reinstall.rs:730`，但自定义区间要求 max ≥ 50GB；`refresh_system_disk` 在 `max_gb > min_gb` 才创建滑块，`reinstall.rs:226-238`），或滑块不存在/`sys_gb` 是旧值时，`layout_calc` 仍返回 `system = Some(sys_gb*1024)`（默认 `sys_gb=100`，`reinstall.rs:201`）、`error=None`（无新分区时），于是：
     - "② 磁盘与分区"标签显示 ✓（`layout_ok` 只看 `calc.error`，`reinstall.rs:459-462`）；
     - 预览显示 C: 100 GB（可能超过整盘）、未分配 0；
     - `reinstall_missing` 不报错（`600-602`），hero 可点；
     - 点"制作重装 U 盘"后才在 `build_reinstall_cfg` → `validate()` 得到"系统分区大小超过了磁盘容量"或"系统分区至少需要 50 GB"（`reinstall.rs:756`）。
   - 场景：40–50GB 系统盘（Windows 11 实际不够，但代码允许 ≥40GB；或旧值残留）选 Custom；标签 ✓、按钮可用，点击才报错。另 `render_layout_tab` 在 `slider=None` 时虽有"磁盘容量太小，无法自定义分区大小"（`layout_editor.rs:386-388`），但仍渲染 C: 行与预览，且 `layout_ok` 为真。
   - 修复：抽一个只依赖快照的 `validate_plan()`，让 `layout_calc`/`layout_ok`/`reinstall_missing`/`build_reinstall_cfg`/确认框共用；`slider=None` 时禁止 Custom（或 `layout_calc` 返回 error）；在标签与按钮上提前反映所有 `validate()` 约束。
2. **自由盘符快照过期，且生成应答文件前不复核**：
   - `free_letters` 仅在 `refresh_system_disk` 中计算（`reinstall.rs:239-246`），调用时机为 `set_page(Reinstall)`（`app.rs:388`）、刷新按钮（`reinstall.rs:323-328`）、以及 `on_prepared`？——`on_prepared` 只重设 `sys`，**不重算** `free_letters`；`set_disks`（`app.rs:357-373`）只调用 `refresh_existing`，不调用 `refresh_system_disk`。
   - 每行的 `letter_select` 选项在 `make_row` 时从当时的 `free_letters` 生成（`layout_editor.rs:188-199`），之后不重建；`validate()` 只检查字母是 D–Z 且行内不重复（`unattend.rs:248-255`），不检查其他磁盘当前占用；真正设置盘符是安装后 PowerShell `Set-Partition -NewDriveLetter`（`unattend.rs:318-333`），失败被 `catch { }; exit 0` 静默吞掉。
   - 场景：进入重装页后（free_letters 含 D、E、…），插入/连接一块带 E: 的磁盘/网络盘/光驱；再添加新分区并选 E:（或原已选 E:）。`refresh-re` 后 `free_letters` 会排除 E:，但已有行仍选 E:（HTML/选择器选项未重建，且校验不查占用）。生成的应答文件把 E: 分给新分区；首次启动时 E: 已被占用，`Set-Partition` 失败 → 新分区没有盘符，或者系统盘挂载时出现盘符冲突。另 `letter_disks` 对映射网络盘/无介质光驱可能返回空（`usb.rs:178-190` 附近），也会被当成"空闲"。
   - 还有：`add_row` 在 `next_free_letter()` 为 None 时直接返回（`layout_editor.rs:167-169, 204-231`），而"添加分区"按钮的 `can_add`（`504-509`）只检查数量与剩余空间，不检查空闲盘符；D–Z 全被占用时按钮可点但无反应（较少见）。
   - 修复：在 `build_reinstall_cfg`/`ask_confirm_*` 时按当前 `usb::letter_disks` 重新校验所有行盘符（并对比当前空闲集合）；`set_disks`/`on_disks_changed` 时重算空闲盘符并同步重建/禁用已失效的行选择；`can_add` 纳入 `next_free_letter().is_some()`；安装后补设盘符失败时应向用户可见（新系统首次登录日志/SetupComplete 提示），或改用 `diskpart`/分区号方式更可靠。
3. **卷标/盘符在最终确认框不显示**（低）：`layout_text` 只有字母+GB；R7 要求列出新分区方案；建议确认框加入卷标（与 SF-1 一起做）。

#### WF-13（中低｜确认缺陷）标签完成状态与真实可执行性不一致

- 位置：`render_reinstall_content`（`reinstall.rs:454-463`）：
  - `settings_ok = !self.re.user.read(cx).content().trim().is_empty()`——只检查用户名非空；用户名超 20 字符、含非法字符、使用保留名、计算机名非法/与用户名相同等（`unattend.rs:204-225`）仍显示 ✓。
  - `layout_ok` 只看 `layout_calc().error`，不覆盖 `validate()`（见 WF-12）。
  - `image_ok` 对新 U 盘只看 `image_missing().is_none() && selected_disk_info().is_some()`，不检查 U 盘容量下限（`build_boot_plan`/`build_reinstall_cfg` 的 `MIN_DISK_BYTES`/40GB）、不检查 SHA 格式（`expected_sha`）。`reinstall_missing`（`576-604`）同样不含用户名校验、SHA、容量；hero 仍可点。
- 场景：③ 设置里计算机名填 `bad_name`（下划线）或用户名填 `a@b`；③ 标签显示绿色 ✓、hero"制作重装 U 盘"可点；点击后才显示"无法开始：计算机名只能包含字母、数字和连字符…"/"用户名不能超过 20 个字符…"（`form_error` 覆盖）。用户按标签提示以为已就绪。
- 修复：把 `build_reinstall_cfg` 的校验（不含副作用）抽成 `validate_current()`，同时用于三个标签的 ✓/⚠、`reinstall_missing` 与最终构建；错误可直接在对应标签页内联显示（如用户名/计算机名输入框下方），而不只在底部。

#### WF-14（中低｜确认缺陷）`last_result` 不随选择/输入变化清理，旧结果盖住当前"即将执行/还差一步"

- 位置：`last_result` 仅在 `set_page`（`app.rs:385`）、`start_job`（`401`）、`ask_confirm_*`（`boot.rs:214`、`format_page.rs:404`、`reinstall.rs:784, 833`）清理；`usb_list` 选中设备（`boot.rs:56-60`）、`set_iso_path`（`app.rs:493-495`，只清 `form_error`）、`set_source`（`462-471`）、格式页选盘（`format_page.rs:169-175`）/切换模式/文件系统/分区表/文件系统选项（订阅回调 `55-79`）均不清理。渲染：`boot.rs:158-166`、`format_page.rs:371-373` 在 `form_error` 之后优先显示 `last_result`，**不再显示 `missing` 或"即将执行"**。
- 场景：
  - 格式化 U 盘 A 完成，底栏"格式化完成：新卷已挂载为 F:\"；用户选中另一块磁盘 B（或切到整盘/分区模式），底栏仍是"格式化完成（F:\）"，不显示 B 的"即将执行"/缺条件提示；若 B 不满足条件（如非 USB 未勾选 ack），"准备就绪前还差一步"也被旧成功覆盖。
  - 启动盘页：制作 A 成功后选择 B，仍显示"制作完成：已写入 F:\"；若 B 容量过小，仍显示成功。
  - 制作失败后更换 ISO/源/磁盘，旧的"制作失败：…"仍在，直到再次点击开始；用户可能以为新设置仍失败。
  - 另外 `last_result` 成功/失败只显示当前选中盘还是旧盘的信息，容易让人以为当前选中的盘已完成。
- 修复：任何改变目标磁盘、镜像来源、模式、文件系统、卷标等操作参数的动作都清空 `last_result`（或把结果改成"上次结果"卡片，与"即将执行/缺条件"并列显示而非覆盖）。`set_iso_path` 应同时清 `last_result`；`form_error` 也应在相关选择变化时清理。

#### WF-16（中低｜确认缺陷+风险）标签页/版本信息之外的"进度/语言"小问题（合并）

- **Online 语言加载失败时底部仍写"正在等待微软返回可用语言"**：`image_missing`（`common.rs:195-201`）对 `SourceMode::Online` 只要不是 `Ready` 就返回该文案，包含 `LangLoad::Failed`。面板内可见错误+重试（`common.rs:102-112`），但底部（与 Reinstall 的非 Image 标签页）显示"还差一步：正在等待…"，让用户干等。应区分 `Idle/Loading` 与 `Failed`（Failed 提示去重试/显示错误）。
- **系统语言选项的实际效果有限**：`prepare_unattend` 把镜像默认语言设为 `image_language`（`writer.rs:311-316`）；`generate` 在 `image_language` 有值时用其作为 `<UILanguage>`（`unattend.rs:411-412`），而用户选的 `ui_language` 只用于 InputLocale/SystemLocale/UserLocale（`413` 起 `input_locale_for`）。界面 label 是"系统语言 / 输入法"（`reinstall.rs:395`），但用户通常理解为安装界面语言；对单语言 ISO（大多数消费者镜像）改语言不会改变 UI 语言，只在作业日志里有一行说明（`writer.rs:312-315`），界面不提示。建议在设置页直接提示"安装界面语言由镜像决定；此处影响区域/输入法"，或在 `prepare_unattend` 无法满足所选 UI 语言时于确认框/结果中明确告知。
- **整盘 FAT32 的"快速格式化"复选框无效**：`FormatOptions` 注释写明"整盘 FAT32 恒为快速"（`formatter.rs:27`），`whole` 中 FAT32 分支不传 `quick`（`formatter.rs:76-79`）；但界面仍显示"快速格式化（取消勾选将执行完整格式化）"（`format_page.rs:86, 317`）。用户取消勾选以为会做完整格式化，实际仍快速。建议整盘+FAT32 时禁用/隐藏该复选框或改文案。
- **拖放/浏览接受目录或非 ISO 文件并在界面上显示为"就绪"**：`app.rs:621-628` 直接 `set_iso_path`；`set_iso_path`（`490-496`）只取 `metadata.len()`；`image_missing`（`common.rs:195-201`）只看 `iso_path.is_some()`；直到构建计划时 `build_source`（`203-211`）才检查 `p.is_file()`。场景：拖入一个文件夹/非 ISO 文件，界面显示图标+名称+大小（目录也有大小），底部不提示"还差一步"；点开始才报"找不到 ISO 文件"/"不是 Windows 安装镜像"。建议在 `set_iso_path` 时校验 `is_file()`、扩展名（`.iso`）并立即报错/保留旧值，至少 `image_missing` 应检查 `is_file` 并提示"不是有效 ISO 文件"。
- **`banner` 截断长错误**：`common.rs:354-368` 文本 `max_h(px(36.)).overflow_hidden()`（365）；多行错误如 SHA-256 校验失败（`pipeline.rs:112-114`，4 行：期望/实际/可能损坏）或"镜像中不包含…可用版本：…"在第 2 行后即被裁剪且无省略号/展开入口；用户看不到关键原因，只看到"制作失败/无法开始"。完整原因只在作业日志。建议允许更多行/可滚动/提供"查看日志"链接，或在对话框内展示完整错误。
- **密码输入框明文显示**：`reinstall.rs:410` 使用普通 `InputState`（`gpuikit 0.9.0` 无密码/掩码模式，检索无 mask/password API）；界面提示"密码以明文写入 U 盘"（`428`）只说明落盘，不说明屏幕上明文可见。存在肩窥/截屏风险。建议：gpuikit 增加掩码输入；或在 RBoot 内用 `InputState` 内容+自定义掩码显示（不直接渲染明文）；至少注明。
- **"重新写入"按钮只清 Ready，不直接重做**：`render_ready_bar` 的不匹配分支点击只 `self.re.ready = None`（`reinstall.rs:687-690`），之后仍需用户再点"制作重装 U 盘/写入应答文件"并过确认框。文案"请重新写入"暗示一步完成；可改名"重新制作…"或确认后自动进入对应确认框。
- **状态栏"就绪"与倒计时/忙**：见 WF-01（`app.rs:562`）。
- **`last_log` 保存但未展示**：`app.rs:308` 写入 `last_log`，全仓未读取；用户不知道作业日志文件已保存（只有状态栏"日志"目录入口）。低。
- **卷标超 11 字符静默截断**：`boot.rs:89` 提示最多 11 英文字符，`sanitize_label` 截断到 11（`fat32.rs:108-117`），无实时计数/提示；用户输入中文会被整段过滤（`is_ascii`），可能得到默认 `WINDOWS_USB`。低。
- **`image_summary` 在线来源不显示语言/架构**：`common.rs:238-243` 只显示产品名；"即将写入"缺少语言信息。低。
- **`re.ack` 复选框标签不可点**：`reinstall.rs:703-708` 复选框本身无 label，文字是兄弟节点；勾选区域仅小方块。安全确认项应整行可点、更醒目。低。

#### WF-15（中低｜风险/性能）多处同步重活在 UI 线程执行，可能卡住界面

- 位置：
  - `diskinfo::system_disk()`（`diskinfo.rs:246-258`）→ `usb::enumerate_all(true)`（`usb.rs:353-399`，循环 `PhysicalDrive0..64`，逐个打开/查询描述符/长度）。调用于：
    - `set_page(Reinstall)` → `reinstall::refresh_system_disk`（`reinstall.rs:388` 经 `app.rs:388`）；
    - 重装页刷新按钮（`reinstall.rs:323-328`）；
    - `on_tick` 任务完成 → `on_prepared`（`reinstall.rs:253`，`app.rs:318`），即每 200ms tick 处理完成时；
    - `do_reboot`（`reinstall.rs:906`，确认重启时）；
    - `on_prepared`/`build` 等。
  - `probe_existing_usb`（`writer.rs:509-541`）同步调用 `validate_windows_iso`（文件检查）、`volume_fs`（`diskinfo.rs:191`）、`wim::list_images`（`wim.rs:115-144`，动态加载 `wimgapi.dll` + `WIMCreateFile`/`WIMGetImageInformation` 读取 XML，慢速 U 盘/ESD 可能耗时明显）。调用于：
    - `refresh_existing`（`reinstall.rs:523-525`）← `set_disks`（`app.rs:371`，每次 3 秒轮询结果变化时在 UI 线程应用）、`boot.rs:58`（**启动盘页**选设备也会调用，只要 `re.use_existing` 曾为 true）、`reinstall.rs:177`（切换来源）、`app.rs:389`（进入重装页）。
  - `logging::save_job_log`（`app.rs:308`）在 UI tick 内做文件创建/写入/`sync_all`/prune（`logging.rs:49-66`）。
  - 3 秒全盘轮询（`app.rs:327-329` → `refresh_disks_async`）在后台线程，但每 3 秒打开全部物理盘；可能唤醒空闲 HDD、对慢设备造成 IO；结果应用时仍会触发 `fm.on_disks_changed`/`refresh_existing`。
- 场景：点击进"一键重装"或点刷新 → 主线程枚举/读取所有物理盘（含已休眠 HDD）→ 界面无响应数百 ms 至数秒；`use_existing` 下在启动盘页点选一个 Windows 安装 U 盘 → 主线程打开/解析其 `install.wim/esd` → 卡顿；锁盘/杀毒软件占用时更久。任务完成瞬间 tick 内调用 `system_disk` 也会延迟结果展示。
- 修复：把 `system_disk`/`probe_existing_usb` 移到 `background_executor().spawn`，UI 显示"正在读取…"并带 generation/取消；仅在需要时探测（`use_existing` 且选中变化/显式刷新/内容标记变化）；缓存结果；`save_job_log` 可在后台或延后；轮询间隔可放宽/按设备变化事件触发（Windows 设备通知）或至少减少打开句柄。最低限度：避免在 Boot 页选择设备时触发 WIM 探测。

### C. 异常与健壮性

#### WF-17（中｜确认缺陷+风险）worker panic 兜底与全局 panic hook 冲突；UI 侧异步任务无兜底；无心跳/超时

- 位置：`app.rs:400-420`：`start_job` 用 `std::thread::Builder::spawn` + `catch_unwind(AssertUnwindSafe(move || run(sh_worker)))`，panic 时 `sh_panic.finish(Err("内部错误…"))`；`logging.rs:68-78`：`install_panic_hook` 是**全局** hook，任何线程 panic 都会 `write_file` + `MessageBoxW("RBoot 崩溃", "...并将退出...")`；`Cargo.toml:57` 为 `panic = "unwind"`（与 `logging.rs:68` 注释"release 使用 panic=abort"不符）。
- 行为：worker `run` panic 时，hook 先被执行（在工作线程弹模态消息框，阻塞该线程直到用户点确定），然后 unwind 被 `catch_unwind` 捕获，UI 收到 `Err`；应用**不会退出**，但消息框告诉用户"并将退出"。用户点掉后应用继续、底栏显示任务内部错误。若 panic 发生在 UI 线程（`on_tick`/`on_prepared`/事件回调等），gpui 未捕获，很可能直接导致进程退出（与 hook 文案一致）。`start_job` 的兜底只覆盖 worker 主体，不覆盖 hook 行为与 UI 侧。
- UI 侧/异步任务无兜底：
  - `on_tick`（`app.rs:299-333`）在 tick 循环任务内运行；若其中任何调用 panic（`diskinfo::system_disk`、`layout_text`、`compute_rows` 等），tick 任务终止/进程退出；tick 是唯一的任务完成检测与倒计时驱动，若任务终止而进程未退出，将永远停在 busy、无法关闭（`try_close` 检查 busy）且取消无效。
  - `refresh_disks_async`（`app.rs:335-356`）：`flag.store(false)` 在后台任务完成后执行（352）；若后台 futures panic/被取消，`refreshing` 可能永久为 true → 之后所有刷新静默失效。`load_languages`（`app.rs:421-458`）同理，若 panic 则 `lang_state` 停在 `Loading`，无"重试"（重试只在 Failed）。
  - worker 无 watchdog/超时/线程句柄：`spawned` 的 `JoinHandle` 被丢弃；若线程在 IO/驱动调用中永久阻塞（或 wimgapi/FormatEx 挂起），`Shared.finished` 永不置位，`busy()` 永远为 true，窗口无法关闭、取消只能置 flag 但无人检查。`cleanup_stale` 也无法在运行中帮助。
- 证据与修复：
  - 让 panic hook 区分"已被兜底的 worker panic"（thread-local 标记或 `panic::catch_unwind` 外层设置）与真正崩溃；worker 兜底时不要弹"将退出"模态框，改为把 panic 摘要/backtrace 写入作业日志并在 UI 显示"内部错误，详见日志"。
  - 为 UI tick/任务完成处理加 `catch_unwind`（至少保证 job 能被终止并提示、窗口可关闭）；为 `refresh_disks_async`/`load_languages` 使用 guard 确保 `refreshing`/`lang_state` 复位。
  - 为后台任务加超时/心跳（`Shared` 记录 `last_progress` 时间，tick 检测长期无进展可提示"任务可能卡住"并提供强制结束/仅关闭窗口的选项）；或保留 `JoinHandle` 并允许"放弃等待"（需明确半成品风险）。
  - 修正 `logging.rs:68` 注释或 `Cargo.toml` 的 panic 策略，保持二者一致。
- 该 worker 异常兜底本身（catch_unwind + `finish(Err)` + spawn 失败处理 + `Shared::lock` poison 恢复）是**正确**的；问题在 hook 与 UI 侧。

#### WF-21（低｜确认缺陷，仅调试版）`RBOOT_PREVIEW=job` 造成永久 busy/无法关闭；`RBOOT_PREVIEW=ready` 的假 Ready 可触发真实 arm/重启

- 位置：`app.rs:203-262`（`apply_dev_preview`，仅 `debug_assertions`）；`239-251`：`mode == "job"` 时只 `self.job = Some(Shared::new())`，没有任何 worker 会写 `finished`；`254-259`：`mode == "ready"` 时设置 `last_result=Ok` 并调用 `re.preview_ready(lt, fp)`；`reinstall.rs:269-283`：`preview_ready` 构造 `Ready { drive: "F:\\", usb_name: "VendorC ProductCode", sys_no/sys_id: 真实 system_disk(), .. }`；`do_reboot`（`reinstall.rs:902-930`）不知道这是预览。
- 场景：
  1. `set RBOOT_PREVIEW=job` 启动调试版：`on_tick` 每 200ms 看到 `snap.finished=None`，`busy()` 永远为 true；进度面板的"取消"只对假 `Shared` 置 `cancel=true` 并写"正在取消…"，无人检查；`try_close` 因 busy 永远拒绝关闭窗口；只能任务管理器结束进程。预览文案"不会执行任何写入"（`app.rs:203`）成立，但界面卡死。
  2. `RBOOT_PREVIEW=ready` 启动调试版：Ready 就绪，`drive` 硬编码为 `F:\\`；勾选"已备份"→"立即重启并全自动重装"→确认框→`do_reboot` 真实执行：核对真实系统盘后，若 `F:` 恰好是一块真实的、含 `\EFI\BOOT` 的 U 盘，会真实调用 `arm_next_boot` 与 `InitiateSystemShutdownExW` 并在 20 秒后重启；若该 U 盘有 `armed.flag`/应答文件，可能真实进入清盘重装。这违背了"不会执行任何写入"的预览承诺（虽然仅调试版）。
- 影响：调试/验收时可能误触发真实重启或半清盘；`job` 预览导致状态机永久锁死。仅影响 `debug_assertions` 构建，不进入发布版。
- 修复：用显式的 `preview_mode` 标志把预览状态与真实状态隔离：预览 Ready 的按钮应禁用 `do_reboot`（或使用一个只展示确认框、确认后仅关闭的空操作）；预览 job 使用不会阻塞 `busy()/try_close` 的假数据（或只覆盖进度面板的渲染函数）；至少把 `RBOOT_PREVIEW` 移到独立 cargo feature，而不是所有调试版默认可用；`preview_ready` 不应使用真实 `system_disk`/真实盘符 `F:` 作为可执行 Ready。

#### WF-18（中低｜风险，跨模块）已有启动盘反复注入会覆盖原始 `autounattend.xml.rboot-bak`，且 UI 可能不提示

- 位置：`writer.rs:577-583`：若根目录已有 `autounattend.xml`，先 `let _ = fs::remove_file(&bak); fs::rename(&old, &bak)`——第二次注入时 `old` 已是 RBoot 自己生成的 XML，`bak` 是用户原始文件，**先删原始备份再重命名**，原始备份被覆盖。`inject_inner` 不校验已有 `.rboot-bak` 是否应保留。
- UI：`ask_confirm_inject` 的 `has_old` 来自 `self.re.existing.has_old_unattend`（`reinstall.rs:800`）；`re.existing` 只在切换来源/选盘/`set_disks` 变化/`set_page` 时刷新（`reinstall.rs:523-525`、`app.rs:371`、`boot.rs:58`、`app.rs:389`），注入成功后 `on_prepared` **不刷新** `existing`；因此第二次注入时可能仍显示 `has_old_unattend=false`，确认框不提示"会覆盖原备份"，也不提示已有 `.rboot-bak`。
- 场景：用户沿用已有启动盘（根目录有自己原来的 `autounattend.xml`）→ 第一次注入：原文件备份为 `.rboot-bak`；修改设置 → 触发"设置已更改" → "重新写入" → 第二次注入：当前 RBoot 的 `autounattend.xml` 被改名为 `.rboot-bak`，**原备份被删除**；用户原始应答文件永久丢失。UI 可能没有提示。
- 影响：R9 承诺"原有同名文件自动备份"（`docs/REQUIREMENTS.md:36`），但只保证第一次；原始备份可能被覆盖。跨模块（writer 审计范围），但交互流程/提示由 UI 决定，故在此记录。
- 修复：备份文件名带时间戳或加序号，不覆盖已有 `.rboot-bak`；若已存在 `.rboot-bak`，保留并在 UI 中提示；注入成功后刷新 `existing`（或把备份状态写回）；`ask_confirm_inject` 明确列出将创建/保留的备份。

### D. 滚动条、拖放、对话框与输入（交互细节）

#### WF-19（低｜确认缺陷）滚动条 canvas 无遮挡，侧边栏设备行与滚动条重叠，点击滑块可能同时选中设备

- 位置：`widgets.rs:250-323`：`Scrollbar::element()` 用 `canvas` 绝对定位在 `right_0().w(px(12.)).h_full()`，内部 `window.on_mouse_event` 监听；`canvas` 未调用 `.occlude()`/`hitbox`，也不消费事件（`on_mouse_event` 是根级监听，事件仍会到达下面的元素）。`common.rs:246-274`（sidebar 列表：`div().id("device-list").absolute().size_full()` + `.px(8)` 列表）；`common.rs:314-352`（`device_row` 整行 `.on_click`，`.pr(px(12.))`，行 hitbox 覆盖左右 padding）。
- 几何：侧边栏宽 272；列表左右 padding 8 → 行右边缘约 x=264；滚动条覆盖右 12px（x≈260..272），与行重叠约 4px。`device_row` 的 `on_click` 在鼠标抬起且行 hitbox 仍 hover 时触发（`[gpui] elements/div.rs:2857-2904`）；滚动条在 `mousedown` 时设置 drag 并立即按轨道位置跳转（`widgets.rs:276-286`）。
- 场景：用户在设备列表右侧点/拖滚动条，若按下点落在行与滚动条重叠的 4px 内（滑块左侧或轨道左缘），鼠标抬起时该行仍可能 hover → 触发 `on_click` 选中设备（即使只是点滚动条/从滚动条起始拖拽）；同时拖动滚动条时，行内容在滚动，可能选中错误设备。滚动条区域 hover 也会让下方行显示 hover 高亮。主内容区因 `p(22)` 左右留白，12px 滚动条位于 padding 内，通常不会压到控件（但若未来内容延伸到右缘会有同类问题）。
- 其他细节：`Scrollbar::reset()`（`widgets.rs:244-246`）只设 offset，不清 `drag`/`hover`；页面切换/标签切换时若正处于拖拽（理论上难触发）状态残留；`hover` 只在鼠标移动时更新，指针移出窗口后可能保持高亮；无键盘滚动/焦点；无 cursor 变化。`drag` 依赖 `ev.dragging()` 在移动时清理，未收到 mouseup 时（移出窗口）不会清除。
- 修复：给滚动条 canvas 加 `occlude()` 或显式 hitbox 并在 `mousedown` 时 `stop_propagation`，或把滚动条移至列表右侧不重叠的 12px 槽（减小行宽/增大 padding）；`reset()` 清 drag/hover；对 `on_click` 增加"当前是否在拖滚动条"的共享标记或使用 capture phase 拦截；可考虑键盘可达性。
- 另：需求要求"工作区内容超出时必须有可见、可拖动的滚动条"（`docs/REQUIREMENTS.md:51`）；当前只有纵向滚动，无横向滚动。最小窗口 900×600 时内容区约 562px，部分固定宽度行（如分区表行约 494px + 面板/页面 padding）在 900 宽下可能横向超出并被裁剪，且没有横向滚动条（未实测，见 §4）。

#### WF-20（低｜待实测）模态对话框焦点陷阱与根元素拖放绕过

- 位置：`[gpuikit] elements/dialog.rs:533-763`：`DialogState` 只设置 `focus_handle` + `track_focus` + `Escape/Close` action，确认按钮（`721-758`）与取消按钮；没有焦点陷阱/Tab 循环限制；`Escape` 经 `gpuikit::init` 绑定（`[gpuikit] lib.rs:187`）。RBoot 根 `on_drop`（`app.rs:621-628`）只判断 `!busy && page != Format`，不判断对话框是否打开；`busy` 遮罩（`app.rs:522-545`）只对内容区鼠标 `occlude()`，不处理键盘焦点。
- 可能场景（需实测）：
  1. 打开"清除 U 盘并开始制作？"确认框后按 Tab 移出对话框/或直接拖入另一个 ISO：若拖放事件到达根元素，`set_iso_path` 会静默替换"① 镜像"；确认框的 `plan` 已在 `ask_confirm_boot` 生成并捕获（`boot.rs:215-238`），所以任务仍按旧 ISO；但任务完成后 `layout_text`/`fingerprint` 从当前状态重新计算（`app.rs:314-319`），若期间有状态改变，Ready 基线可能与实际写入不符（参见 SF 专项）；同理 Busy 遮挡期间键盘若能到达被遮挡输入框，也会造成"制作时快照 vs 结束基线"不一致。
  2. 模态框打开时切换了底层复选框/选择（Tab+Space），`plan` 已冻结但结束基线为新状态。
- 说明：RBoot 当前 `Select`/`Checkbox`/`Button` 是 gpuikit 可聚焦控件，对话框内焦点顺序/是否逃逸取决于 gpui 的 focus path 与 deferred 子树顺序；未运行无法确认。建议实测并修复：给 Dialog 加焦点陷阱（在 deferred 层处理 Tab 循环）、对话框打开时在根 `on_drop` 中忽略拖放、busy 时把被遮挡内容设为不可聚焦/`inert`；同时采用 §1.4 的"Plan 快照"修复，使结束基线不依赖当前 UI 状态。

---

## 3. 确认无误项（降低重复排查成本）

1. **依赖/API 兼容性**：`Cargo.toml:10-12`、`gpuikit 0.9.0 Cargo.toml` 与 `Cargo.lock` 一致；RBoot 用到的 `DialogState::confirm/on_confirm/open`、`window.on_window_should_close`、`WindowControlArea`、`PathPromptOptions`、`ExternalPaths::paths`、`Slider::set_value`、`canvas`/`on_mouse_event` 等均在锁定的依赖源码中存在；未发现版本 API 不匹配。`gpui_platform::current_platform(false)` 存在（`gpui-platform-gpui-unofficial-1.14.2/src/gpui_platform.rs:46`）。
2. **对话框确认语义**（`[gpuikit] dialog.rs:444-479, 487-493, 584-760`）：确认先 `close()` 再 emit/执行 handler；`is_open` 守卫使重复点击只执行一次；Escape/背景点击/关闭按钮都走 `cancel`/`dismiss`，不会误确认；确认框打开时焦点在"取消"；面板阻止背景点击；`deferred` + priority 10 位于最上层。RBoot 的 `ask_confirm_*` 在确认时克隆 `plan`/`opts`，后台线程使用快照（`boot.rs:234-237`、`format_page.rs:445-448`、`reinstall.rs:814-820, 853-859`）。
3. **单一任务 + busy 互斥（不含倒计时）**：`ask_confirm_*` 检查 `busy()`；`set_page`/`set_source`/设备选中/刷新在 busy 时拒绝（`app.rs:337, 379, 463`；`common.rs:347-351`）；`refresh_disks_async` 任务期间不扫描、只允许一个扫描（`app.rs:335-356`），`set_disks` 在 busy 时丢弃过期结果（`358-361`）；任务结束 `refresh_disks_async` 补扫（`324`）。`start_job` 线程创建失败会恢复 `job=None` 并给出错误（`415-418`）。
4. **磁盘扫描/选中竞态**：`set_disks` 仅在列表/布局变化时更新；选中项若仍存在则保留，仅在"恰好一块盘"时自动选中（`app.rs:362-369`）；busy 期间不改变选中项；语言加载用 `lang_generation` 丢弃过期响应（`app.rs:421-458`），产品切换会重载并重建选择器；`refreshing` 单飞。
5. **Worker panic 兜底存在**：`catch_unwind` + `finish(Err)`（`app.rs:407-414`）、`Shared::lock` 对 poison 的恢复（`writer.rs:61-63`）、`spawn` 失败处理。问题仅在与全局 hook/UI 侧配合（WF-17）。
6. **200ms tick 基本逻辑**：`app.rs:186-196` 弱引用 + 200ms；任务存在时每 tick 取快照、完成即清理 `job`、保存日志一次、通知刷新；无任务时每 15 tick（≈3s）扫描（`327-329`）；倒计时时 `re.tick()` 通知（`330-332`）。未发现重复完成处理/重复日志（`last_log` 未被读取属小问题）。
7. **受保护磁盘 fail-closed**：`protected_disks` 解析失败时 `enumerate_all` 把所有盘标为 protected（`usb.rs:270-277, 353-356, 374-377`）；启动盘列表过滤、重装/格式页显示红色 banner（`common.rs`/`boot.rs:123-136`）；`verify_disk` 再次检查 protected 与身份（`usb.rs:431-455`）；格式页默认选中非受保护盘，受保护盘内容只读并禁用按钮（`format_page.rs:112-116, 248-270, 343-361`）；写入/格式化在 worker 侧仍会拒绝。
8. **盘符/分区计算核心（`compute_rows`）**：`layout_editor.rs:66-106` 逻辑正确并通过现有单测（`567-612`）：fill 仅允许最后一个、固定大小合计溢出、盘符重复、非法/空输入、MIN_DATA_MB；`add_row` 对半拆分（`204-231`）、`toggle_fill`（`238-254`）行为与界面一致；UEFI/GPT 上限 10、MBR 上限 2（`unattend.rs:137-140`）；`UnattendConfig::validate`（`204-267`）覆盖用户/计算机名/系统分区下限/总容量/盘符重复/fill 位置等。
9. **滑块边界**：`[gpuikit] slider.rs:100-114` `set_value` 会 clamp 到 `[min,max]` 并按 step 取整；快捷 50%/80% 与 100/200/300 预设即使超过范围也会被夹紧；`sys_gb` 从事件 JSON 取整（`layout_editor.rs:230-233`）；滑块不存在时 `set_sys_gb` 不 panic。
10. **格式化页基础安全**：系统盘/本程序盘只读并有说明；非 USB 盘需额外勾选（`format_missing` 343-350；`render_format_content:318-320`）；整盘确认列出分区（布局可读时）与文件系统/分区表；确认框默认 destructive；取消/确认语义正确；FAT32 分区 >32GB 的提示与后端拒绝（`formatter.rs:103-111`）一致。已验证 fail-closed 下无盘可格式化。
11. **重装三道确认链**：制作/注入前确认（描述目标 U 盘、会清空/只写应答文件）→ Ready 后必须勾选"已备份"（`reinstall.rs:693-708`，hero 由 `acked` 控制且点击时复查）→ 最终确认框列出当前分区与 `layout_text`（`868-900`）；`on_prepared` 重置 `ack=false`（`266`）；`do_reboot` 前再次核对系统盘号/Disk ID（`905-909`）；`arm_next_boot` 失败/`reboot_now` 失败会尝试 disarm（`917-921`），应用内取消先 abort 再 disarm（`932-944`，但错误被吞，见 WF-02）。
12. **已有启动盘探测逻辑**：`probe_existing_usb` 检查 `sources\boot.wim`、`validate_windows_iso`、`efi\boot`（含 FAT 判定）、`install.wim/esd/swm` 与版本列表、旧 `autounattend.xml` 标记（`writer.rs:508-541`）；版本不在盘内时 `existing_edition_problem` 阻止（`reinstall.rs:508-520, 586-588`）；面板列出可用版本与问题；`inject_inner` 在写前 `verify_target` + 卷仍在所选盘（`writer.rs:562-566`）；不会清空 U 盘（只写应答/守卫/OEM）。失败提示可见（`form_error`/作业错误）。
13. **盘符/签名计算与引导**（超出本域但核对过交互契约）：`reboot::target_for_drive` 按盘符找到唯一物理盘、读取布局、取分区号/起始 LBA/大小/签名、查 EFI 文件（`reboot.rs:162-190`）；`arm_next_boot` 写 Boot#### + BootNext 并读回（`192-220`）；设备路径测试存在（`269-320`）。`target_for_drive` 未校验 FAT 与 U 盘身份的问题见 WF-05/WF-04。
14. **UI 状态与控件同步**：`scheme_group`/`fm.mode_group`/`fm.fs_group`/`fm.scheme_group`/`size_group`/`usb_group` 的初始选中值与结构体字段一致（`app.rs:126-143`；`format_page.rs:51-86`；`reinstall.rs:154-180`），订阅回调更新字段；`product_select`/`edition_select`/`lang_select`/行盘符 select 初始 `selected` 与索引字段一致；`Checkbox` 初值与 `ack`/`quick`/`legacy_bios` 使用一致；`schema`/`scheme` 切换时 `legacy_bios` 仅 MBR 写入（`boot.rs:204`）。`apply_dev_preview` 仅 debug 生效。
15. **根视图重绘与派生状态实时性（源码级）**：gpui-unofficial 1.14.2 的 `ViewElement` 在未使用 `.cached()` 时每次父级绘制都会重新 `render`（`[gpui] view.rs:314-360, 386-415`）；`window.root` 为未缓存的 `AnyView`（`window.rs:1995`、`draw_roots` 2987+），所以 RBoot 在窗口变脏（输入、hover、notify 等）时会重算 `settings_fingerprint`/`layout_calc`/预览。未发现"输入改了但派生状态/提示不刷新"的问题（前提是窗口被标脏，输入时会）。因此 SF-1/SF-2 的问题不是渲染滞后，而是指纹字段本身缺失。
16. **关闭按钮链路**：标题栏自绘关闭按钮通过 `WindowControlArea::Close` → `HTCLOSE` → `PostMessageW(WM_CLOSE)`（`[gpui-win] events.rs:1129-1134`）→ `handle_close_msg`（`315-320`）→ `on_should_close`；Alt+F4/任务栏关闭同样走 `WM_CLOSE`。`main.rs:62-66` 正确注册；`try_close` 返回 false 阻止关闭；`Return true` 允许。窗口关闭保护覆盖窗口关闭路径（不含系统会话结束，见 WF-08）。
17. **资源/所有权**：`_subs` 持有各 ToggleGroup 订阅；`slider_sub` 在重建滑块时替换（旧订阅随旧滑块释放）；`WeakEntity` 用于避免循环；`logo_mark` 用 `OnceLock<Arc<Image>>`；tick 循环持弱引用并在实体消失时 `break`；`Scrollbar` 的 `Rc<Cell>` 仅在闭包内共享；`confirm` 保留最后一个已关闭的 Dialog 实体（小量、无功能影响，可清）；`last_log` 写入但未读（见 WF-16）。未发现明显泄漏或跨线程共享非 Send 状态（后台线程只持 `Arc<Shared>`/`Plan`/`UsbDisk` 等 Send 数据）。
18. **`on_drop` 基础防护**：`!busy` 与 `page != Format`（`app.rs:623-624`）；`busy` 时不会接受拖放；格式页不响应拖放；`browse_iso`/`browse_download_dir` 只处理 `Ok(Ok(Some(paths)))`；`prompt_for_paths` 取消时无副作用。
19. **主题/样式**：`theme.rs` 通过 `GlobalTheme` 注入；`pal` 与 README 的 VS Code Dark+ 表一致；`ControlScale` 尺寸与 iOS/要点一致；未发现逻辑问题（本审计不评价视觉风格）。`title_bar` 保留拖动/最小化/最大化/关闭命中区。
20. **`partition_bar`/`partition_overview`**：有效数据下按比例绘制、颜色分类、空分区提示、未分配灰色段；`partition_overview` 高亮分区按盘符；`min_w`/`max(0.015)` 在有效布局下不会溢出；错误布局下预览条可能超 100%（有错误提示，低风险）。

---

## 4. 无法验证项 / 需实测清单

1. **构建与测试**：`cargo` 不在 PATH（工具链在 `%USERPROFILE%\.cargo\bin`），且未发现 MSVC/VS 链接环境，未运行 `cargo build/test`；所有"确认"均为静态阅读 + 依赖源码核对。`compute_rows` 单测为阅读确认，未实际执行。建议在 CI/开发机（具备 MSVC）跑 `cargo test` 并在实机/虚拟机验证。
2. **UIPI 拖放**（WF-03）：结论依据微软官方博客与 OLE/UIPI 机制；需在发布版（自动提权）实机确认"拖入无反应"。非管理员/调试版可作对照。
3. **系统会话结束**（WF-08）：gpui-windows 未处理 `WM_QUERYENDSESSION` 已由源码确认；实际关机/注销时 RBoot 是否会被要求保存/是否被强制结束、以及 `ShutdownBlockReasonCreate` 可行性需在 Windows 上测试。
4. **BootNext 清理/固件行为**（WF-02）：`disarm` 失败路径、`cleanup_stale`、`shutdown /a` 后 BootNext 是否保留、不同主板固件对短格式设备路径/`BootNext` 的处理均需真实 UEFI 机器验证（README 已承认 WinPE 阶段未端到端验证）。
5. **系统盘身份变化**（SF-4/WF-09）：Windows 运行中磁盘号是否可能变化、`system_disk()` 瞬时失败概率、`%SystemDrive%` 与 `GetSystemWindowsDirectoryW` 不一致的实际影响，需在特定环境（多盘/VHD/存储空间/热插拔）验证。
6. **UI 卡顿**（WF-15）：`enumerate_all`、`wim::list_images`（尤其 ESD/慢速 U 盘）在目标硬件上的实际耗时未测；需在慢 U 盘/多盘/休眠 HDD 上观察点击重装页、选择已有盘、任务完成瞬间的响应时间。
7. **焦点/键盘/模态**（WF-20）：Dialog 是否焦点陷阱、Tab 是否可逃逸到被遮挡控件、对话框打开时根 `on_drop` 是否仍被触发、busy 遮挡下键盘编辑是否可能——需 gpui TestAppContext/实机按键与拖放测试。
8. **滚动条几何重叠**（WF-19）：4px 重叠依赖实际布局/边框/DPI；需实机点击/拖拽侧边栏滚动条与设备行确认是否误选中；同时验证最小窗口 900×600 下横向内容是否被裁剪、纵向滚动条是否覆盖控件。
9. **WinPE 守卫 / 自动安装**：`autounattend.xml` 的 `<Extend>`、`Set-Partition` 盘符补设、`guard.cmd` 的 Disk ID 核对、`armed.flag` 消费与旧 `autounattend.xml` 清理（`.done`）均需 Hyper-V 第二代/实机验证（README 已知限制）。
10. **异常路径**：worker panic 在 release（`panic=unwind`）下 hook 弹窗行为、UI 线程 panic 是否导致进程退出、异步任务 panic 后 `refreshing`/`lang_state` 是否卡住、worker 死锁/IO 挂起时的 UI——需故障注入/单元测试（如 mock panic）验证。
11. **已有 U 盘备份覆盖**（WF-18）：实际重复注入后 `.rboot-bak` 内容按代码确定会被覆盖；需确认用户流程是否常见、以及是否有其他审计域覆盖；建议与 writer 审计结论合并。
12. **`layout_calc` 小盘场景**（WF-12）：40–50GB 系统盘（或更小的测试虚拟盘）下滑块缺失/`sys_gb` 旧值导致标签 ✓、点击才报错；可用单元/模拟测试构造。
13. **`dialog` 多行描述渲染/长文本换行**、`banner` 截断的实际像素截断位置：未做视觉测试。
14. **工作区横向溢出**：最小窗口宽度下 Boot 选项行（ToggleGroup + 220px 卷标）、分区表行固定宽度是否超出；无横向滚动条；需截图/实测确认是否为真实问题（本报告未将其列为确认缺陷）。
15. **`Settings` 语言效果**：不同镜像（单语言/多语言）下 `prepare_unattend` 的 `image_language` 覆盖行为需用真实 ISO 验证；代码路径已确认。

---

## 5. 建议修复优先级与测试补充

### 5.1 优先级建议（P0 → P2）

**P0（先修，涉及误清盘/中断写盘/取消语义）**
1. WF-01：倒计时纳入全局锁定；全局倒计时条与取消入口；禁止倒计时期间切页/开始任务。
2. WF-02：`disarm` 错误必须处理并读回校验；取消/失败时清除 `armed.flag`；`shutdown /a` 路径的指南与清理机制；启动时清理失败要显著提示。
3. SF-1/SF-2/SF-4：用结构化 `ReadySnapshot` 取代字符串指纹；覆盖卷标、精确 MB、fill、系统盘身份、UEFI、时区、镜像身份；Ready 记录实际写入的 Plan 快照；`do_reboot` 按快照复核。
4. WF-10：取消按钮与阶段可取消性一致；FAT32 整盘取消后不得误报"已取消"；`check_cancel` 不得把已完成的不可逆操作说成取消。
5. WF-07：关闭阻断提示独立于 `form_error`，进度面板/倒计时可见；任务结束清理；不覆盖结果。
6. WF-11：布局读取失败显式化；未知布局禁止 Partition/禁止确认框空白；清空旧 `part_letter`。
7. 06-H-1 的"到期自检 + 提交令牌"与 §6.2 的单实例/活动武装锁：到期自动 disarm 并进入 `Expired`；第二实例不得清理活动倒计时；`disarm` 仅清自己的 BootNext slot。

**P1（功能/误导/恢复）**
8. WF-04/WF-05/WF-06：Ready 媒体身份、UEFI/手动分支、Legacy 文案、warnings 展示。
9. WF-03：提权与拖放的架构/文案处理（至少在提权时不要承诺拖入）。
10. WF-12/WF-13：统一校验（标签/按钮/构建）；盘符占用实时校验。
11. WF-14：清除残留 `last_result`/`form_error`。
12. WF-08：评估系统会话结束阻塞/提示。
13. WF-09：Ready 丢失/成功结果不可见。
14. WF-15：把 WIM/磁盘枚举移出 UI 线程，避免 Boot 页选盘触发 WIM 探测。
15. WF-17：panic hook 与 catch_unwind 协调、UI/异步任务兜底、任务心跳/超时。

**P2（体验/边界）**
16. WF-16（文案/信息/密码/截断等）、WF-18（备份覆盖）、WF-19（滚动条重叠）、WF-20（焦点陷阱/拖放绕过）、WF-24（倒计时超时自愈）、WF-21（调试预览隔离）。
17. 横向滚动条/最小窗口布局、a11y（活动栏/图标按钮不可键盘聚焦）。

### 5.2 建议新增测试

- **指纹表驱动测试**（纯函数优先）：把 `ReadySnapshot` 构造与比较拆成无 UI 依赖结构，测试：
  - 改卷标 → 快照不等；
  - `100.5`→`100.9` GB → 不等（MB 精确值）；
  - fill↔fixed（有小数余量）→ 不等；
  - 改 ISO/在线产品/语言 → 不等（若纳入镜像身份）；
  - 改系统盘号/Disk ID/容量/UEFI/时区 → 不等；
  - 改 `selected_disk`（仅选盘）→ 相等（不应误报）；
  - 改用户/密码/计算机名/4 复选框/版本/语言/分区方案 → 不等。
- **`layout_calc` + `validate` 一致性测试**：对 40/45/50/64/128/256GB 虚拟盘、Custom/Full、有/无滑块、无/有行，断言 `layout_calc.error` 与 `validate()` 的错误集合一致（或 `layout_ok` 同时检查二者）。
- **盘符占用测试**：构造 `free_letters` 快照与当前 `letter_disks` 不一致的场景，断言计划构建被拒绝/选择器更新；`next_free_letter=None` 时 `can_add=false`。
- **`formatter` 取消测试**：在模拟 `Shared` 中于 FAT32/NTFS 格式化期间置 `cancel`，断言返回结果与磁盘状态一致（不要"已取消"但已格式化无挂载）；UI 层测试取消按钮在不可取消阶段禁用。
- **`Ready` 状态机测试**：`on_prepared` 时 `system_disk` 失败/成功；验证失败不丢 Ready（或给出可恢复入口）、`last_result=Ok` 可见、warnings 传播；`do_reboot` 对 sys 快照不一致/媒体不一致/`uefi_boot=false` 的分支行为。
- **定时器/状态测试**：用 gpui `TestAppContext`/逻辑层抽象测试 Counting 期间 `set_page`/`start_job` 被拒；到期超时转 Failed；`cancel_countdown` 在 `cancel_reboot` 失败/`disarm` 失败时的 UI 状态。
- **UI 冒烟（手动/自动化）**：
  - 发布版拖 ISO（提权）与调试版对照；
  - 倒计时中切页、点 X、启动其他任务；
  - `shutdown /a` 取消后不重开 RBoot 直接重启（验证 BootNext 清理/守卫）；
  - 多实例：倒计时中再启动一个 RBoot（验证第二实例清理不会静默取消第一实例；单实例修复后第二实例应提示/退出）；
  - 调试预览：`RBOOT_PREVIEW=job` 的关闭/取消；`RBOOT_PREVIEW=ready` 不应触发真实 arm/重启；
  - 已有 NTFS U 盘 / 无 EFI U 盘注入并重启；
  - 换 U 盘（同号/异号、同盘符/异盘符）、拔插后点重启；
  - 格式化时取消（FAT32/NTFS，各阶段）；
  - 最小窗口 900×600 下滚动条/布局；
  - 密码框、banner 长错误、语言切换后的实际安装语言。

---

## 6. 与《06-reboot-hijack》的交叉核对（lead 请求，2026-12-15）

> 交叉核对对象：`docs/audit/06-reboot-hijack.md`（reboot-audit，644 行）。以下只从 UI/状态机/交互流程视角确认、校准与补充，不重复其 UEFI 字节层与固件结论。06 报告的问题编号沿用（H-1、M-1、M-2、M-4、M-6、L-5、L-8、L-9、V-7 等）。

### 6.1 H-1：触发链确认与"窗口卡死"措辞校准

| 06 报告 H-1 论点 | 本报告核对结论 |
|---|---|
| `RebootPhase::Counting` 无到期迁移，`left` 到期恒为 1 | ✅ **准确**。`reinstall.rs:292-294` 的 `tick()` 只返回 bool；`app.rs:299-333` 的 `on_tick` 不检查 `ends`；`reinstall.rs:659` 的 `ends.saturating_duration_since(now).as_secs() + 1` 到期后恒为 1。 |
| 外部中止（`shutdown /a`、其它应用/服务/系统取消）不会撤销 `BootNext`/`Boot####` | ✅ **准确**。`shutdown /a` 只中止挂起的关机，不动 NVRAM；`BootNext` 只在 `cancel_countdown`、`do_reboot` 失败分支、`disarm`、`cleanup_stale` 中被清除。 |
| 到期后 `try_close` 因 Counting 拒绝关闭 | ✅ **准确**（`app.rs:286-295`）。补充：Reinstall 页不渲染 `try_close` 写入的 `form_error`（ready bar 的 Counting 分支忽略它，见 WF-07），所以点 X 在界面上**完全没有反馈**，看起来像"关不掉/卡死"。 |
| "倒计时 UI 永久停在 1 秒且窗口无法正常关闭" | ✅ 前半句准确；⚠️ "窗口卡死"建议校准：**不是不可恢复死锁**。 |
| "取消按钮仍可点击但会调用 Abort 失败后 disarm" | ✅ **准确**，而且是关键补充：点击一次 `cancel_countdown`（`reinstall.rs:932-944`）后，无论 `cancel_reboot()` 成功（→ `Idle`）还是失败（→ `Failed`），代码都会执行 `disarm(slot)`，`RebootPhase` 离开 Counting；`try_close` 随即放行，窗口可关闭。 |
| `armed.flag` 不随 NVRAM 清除而撤销（06-M-4） | ✅ **准确**；守卫只认 U 盘上的 `armed.flag`（`unattend.rs:733, 789-790`）。 |
| `cleanup_stale` 只在下次启动 RBoot 时执行（且需提权） | ✅ **准确**（`main.rs:35-42`、`reboot.rs:225-244`）。 |
| "窗口卡死 → 用户任务管理器结束 RBoot → 下次重启误入重装" | ✅ **行为链成立**：用户不点应用内取消而杀进程，确实落入 H-1 的外部中止路径；若此前关机已被取消，BootNext 保留。 |

**"窗口卡死"的精确描述**（建议 06 报告采用）：

1. 外部中止/到期未重启后，`RebootPhase` 仍是 Counting：倒计时停在"1 秒"；`try_close` 拒绝 X/Alt+F4/任务栏关闭。
2. 但界面不是死锁：`取消重启` 按钮仍显示在 Counting 栏（`reinstall.rs:666`）；点一次后，`cancel_reboot` 无论成功或失败都会 `disarm(slot)`，状态变为 `Idle` 或 `Failed`；`Failed` 下 `try_close` 不再拦截，窗口可关闭。
3. 之所以看起来像"卡死"：Reinstall 页点 X 无任何提示（WF-07）；而且倒计时期间**可以切到其它页面**（`set_page` 只查 `busy()`，`app.rs:378-381`），切页后倒计时与"取消重启"入口都消失；此时点 X 虽然会在 Boot/Format 页显示"请先点击取消重启"的错误，但该页没有取消按钮（需切回重装页），状态栏还显示"就绪"（`app.rs:562`）。用户很可能选择杀进程，从而进入 H-1 的外部中止路径。
4. 因此 H-1 的触发条件应表述为：**没有点应用内"取消重启"**（按指南用 `shutdown /a`、其它程序/服务/系统取消关机、进程被杀）**或 `disarm` 本身失败（06-M-6）**；不应表述为"点了应用内取消仍会留下 BootNext"——应用内取消路径会 disarm（除非 disarm 失败）。06 报告 H-1 的"取消按钮仍可点击但会调用 Abort 失败后 disarm"与 06 报告第 27 条（"应用内取消路径安全"）已经体现了这一点，建议在摘要/影响处明确区分，避免读者误读。

**补充的 UI 侧影响（H-1 未覆盖）**：

- 倒计时期间切页/启动其他任务（WF-01）：切页丢失取消入口；20 秒内可以点"一键制作启动盘"或"格式化"（`ask_confirm_*` 只查 `busy()`，`boot.rs:210-212`、`format_page.rs:400-402`），到点强制重启会中断写盘。即使关机已被外部中止，用户也会在"倒计时已停 1 秒 + 别的任务在跑"的状态中困惑；若关机未被中止，则数据风险叠加。
- 关窗被拒的提示在 busy 时也不可见（WF-07）；`try_close` 文案让用户"点击取消并等待结束"，但不可取消阶段按钮无效（WF-10）。
- 到期后的"取消重启"失败提示是"取消重启失败（可能已经开始关机）"（`reboot.rs:263-267` 生成文案，`reinstall.rs:669-676, 939-942` 显示）。若关机其实已被外部中止、`Abort` 仅因"无挂起关机"失败，这个文案与状态有误导；建议 H-1 的状态机区分 `Idle` / `Expired(已 disarm)` / `Failed(撤销失败)`。

**结论**：H-1 的触发链、根因、后果（BootNext 残留 + U 盘仍 armed + 下次重启误清盘）与严重性判断**准确**；唯一需要校准的是"窗口卡死"——应写成"关闭被拒 + 倒计时停在 1 秒 + Reinstall 页无提示 + 可切页丢失取消入口；点一次取消重启可退出 Counting 并恢复关窗；不点取消而杀进程才会触发外部中止路径"。修复上本报告补充：到期自检 + 防切页/新任务（WF-01）+ 关闭/取消入口可见性（WF-07）+ 取消时撤销 U 盘令牌（06-M-4）+ disarm 读回（06-M-6）。

### 6.2 单实例/多实例问题（补充）

**确认：全仓没有单实例保护**。grep 全仓无 `CreateMutexW`/`OpenMutexW`/命名互斥量/锁文件（仅 `disk.rs` 的 `FILE_FLAG_*`）；`main.rs:35-45` 每个进程启动即起 `cleanup_stale` 线程，`main.rs:50-68` 无条件开窗；`release` 自动提权也不会阻止第二实例（每次都会再弹 UAC）。因此下列竞态成立：

1. **第二实例的 `cleanup_stale` 静默取消第一实例的重装（06-L-8，确认并补充）**
   - 第一实例：Ready → 确认 → `arm_next_boot`（Boot0B07 + BootNext）→ `reboot_now` 倒计时 20 秒。
   - 第二实例启动（重复双击、快捷方式、另一用户会话/RDP）：若该实例已提权（发布版通常会再弹一次 UAC 并提权；若 UAC 被拒，`is_elevated()` 为 false，`main.rs:36` 会跳过清理），其 `cleanup_stale` 线程读到 BootNext 指向描述含 `RBoot` 的 Boot#### → 删除 `BootNext` 与 `Boot####`（`reboot.rs:229-243`），日志写"已清除上次遗留…"。
   - 第一实例：关机仍会执行（`InitiateSystemShutdownExW` 已发起）；重启后回到原系统，重装未发生。第一实例 UI 仍是 Counting，`try_close` 拒绝关闭；用户点"取消重启"后 `cancel_reboot` 可能失败 → `Failed`，`disarm` 无害，可关窗；不点则一直"1 秒"。用户可能杀进程——进入了"外部中止"的既成事实，但这次是第二实例造成的。
   - 代码无法区分"当前有活动倒计时"与"陈旧遗留项"（06-L-8 已指出）。
2. **两个实例同时武装/取消的槽位与 BootNext 交叉竞态（06-L-8 未展开）**
   - A 武装：选 `0B07`、写 `Boot####`、`BootNext=0B07`。B 启动清理：删 `BootNext`、删 `Boot0B07`。B 再武装：槽位扫描发现 `0B07` 空闲 → 又选 `0B07`、`BootNext=0B07`。随后 A 点取消或 `do_reboot` 失败：`disarm(0B07)` **无条件** `set_efi_var("BootNext", &[])` 并删 `Boot0B07`（`reboot.rs:247-252`）→ 把 B 刚设置的启动项清掉；B 的倒计时仍会重启，但回到原系统，自动重装被静默取消。
   - 若 A/B 同时 `arm_next_boot`：各自 `get_efi_var` 扫描可能都认为 `0B07` 空闲 → 都写 `0B07`/`BootNext`；`BootNext` 读回只校验槽号，两边都"成功"；实际只有一个 `Boot####`（最后写入者），重启进入哪块 U 盘取决于写入顺序；两个 `InitiateSystemShutdownExW` 各自倒计时，先到者重启。无跨进程锁。
   - `arm_next_boot` 的槽位选择在 06-L-3/L-2 已有其自身问题；多实例进一步放大。
3. **两个实例都进入 Ready/重启流程**
   - 两个窗口可各自 Ready（可针对同一或不同 U 盘、不同设置）；各自 `do_reboot` 都只核对系统盘（`reinstall.rs:905-909`），可能都通过；随后互相覆盖/递增 BootNext/Boot####；任一实例的取消/失败 `disarm` 会清掉另一个实例的 BootNext；最终重启进入哪块介质不确定。
   - 一个实例在启动盘页/磁盘工具页重新制作/格式化另一实例 Ready 的 U 盘时，不会使对方 Ready 失效（WF-04）；没有跨进程的媒体占用/版本号。
4. **并发写盘与设备占用**
   - 同一物理盘同时写：`disk::lock_disk` 以独占/无共享方式打开物理盘与卷并加 `FSCTL_LOCK_VOLUME`，第二实例通常会在确认之后、作业开始后以共享冲突/锁失败退出（安全失败，但用户先看到确认框、再看到错误）；`formatter::partition` 也做卷独占打开。这不能替代进程级单实例/设备占用设计。
   - 不同磁盘：两实例可并行写/格式化不同盘；`Shared`、`refreshing`、`selected_disk`、`Ready` 均是进程内状态，无全局设备表；对同一 U 盘的 Ready/内容互不可见。
5. **日志与清理线程**
   - `logging::save_job_log` 用 `job-{timestamp}-{kind}.log`（`logging.rs:65`）；两实例同一秒完成同类任务可能同名覆盖；`prune` 可能删掉另一实例刚写的日志（低概率）。
   - `cleanup_stale` 在 detached 线程中运行（`main.rs:36-42`）；第二实例若快速退出可能未完成清理；第一实例也不等待；清理结果只写 notes 日志（06-L-11）。
6. **调试预览叠加（仅调试版，见 WF-21）**：`RBOOT_PREVIEW=job` 会永久 busy 且 `try_close` 永远拒绝；`RBOOT_PREVIEW=ready` 的硬编码 `F:\\` 可触发真实 `arm`/`reboot`。多实例/开发验收时注意。

**修复建议（与 06-L-8 合并）**：

- **单实例**：`CreateMutexW("Local\\RBoot-SingleInstance")`（同会话）或 `Global\\`（跨 RDP/快速用户切换；需 `SeCreateGlobalPrivilege`，release 提权通常具备；debug/拒绝 UAC 时退回 `Local\\`/锁文件）。`GetLastError()==ERROR_ALREADY_EXISTS` 时提示"RBoot 已在运行"并退出或激活第一实例；**第二实例绝不能执行 `cleanup_stale`**。
- **活动武装锁**：武装时在 `%LOCALAPPDATA%\RBoot\` 写 `armed.lock`（PID + 启动时间 + slot + 过期时间）；取消/到期/disarm 后删除。`cleanup_stale` 启动时若锁未过期且 PID 仍存活 → 跳过清理；崩溃遗留锁用 PID 存活检测或超时（如 10 分钟）判定陈旧（06-L-8 建议 #2）。
- **`disarm` 所有权**：先读 `BootNext`，仅当仍等于自己的 `slot` 时才清 `BootNext`；删除 `Boot####` 前同样校验 slot/描述（可结合 06-L-10 的记录 slot+哈希）。这样 A 不会误清 B 的启动项。
- **倒计时读回**：第一实例在 Counting 期间周期读 `BootNext`；若发现被清除/改变，立即离开 Counting 并提示"一次性启动项已被其它实例/程序清除"（06-H-1 修复建议 #4 的 UI 侧）。
- **设备占用/Ready 版本**：至少用全局互斥量避免两实例同时操作同一 U 盘；如坚持允许并行，需把 Ready 媒体身份/内容哈希与"其它实例改写"检测纳入状态（WF-04）。

### 6.3 `Ready` 缺 `uefi_boot`/U 盘身份：确认 bug 还是 UX 风险

| 项 | 06 编号 | 本报告 | 判定 | 说明 |
|---|---|---|---|---|
| 已有盘面板按 `uefi_boot` 提示"手动"，Ready 栏/确认框/`do_reboot` 只按主机 UEFI 走"全自动" | M-1 | WF-05 | **确认缺陷** | 同一状态给出相反结论，代码确定；与固件是否真能读 NTFS 无关。`Finished.warnings` 在 Reinstall 被丢弃（`app.rs:314-319`；`render_reinstall_bottom` 只显示 Err，`reinstall.rs:618-620`）使问题更隐蔽。 |
| `target_for_drive` 只查 `\EFI\BOOT` 文件存在，不查 FAT/总线/身份 | M-1/M-2 | WF-05/WF-04 | **确认缺陷（缺校验）** | 代码确定。NTFS 上的实际引导结果多数失败、少数固件可能成功 → 结果层为风险。 |
| `Ready` 不保存 U 盘身份，`do_reboot` 只按盘符重解析 | M-2 | WF-04 | **确认缺陷（缺校验）** + **风险（触发条件）** | 无身份/FAT/bus 校验是确定的；实际错盘需换盘、盘符被占或重插等条件。 |
| Ready 后其它页面重新制作/格式化同一 U 盘，Ready 不失效 | M-2 周边 | WF-04 | **确认缺陷（状态未失效，可稳定复现）** | 无需环境条件：Ready → 启动盘页用同一 U 盘制作 → 回重装页仍"就绪"；指纹（`selected_disk`/`layout_text`）不变；若 U 盘已变成普通启动盘，BootNext 可能引导到普通安装界面。 |
| U 盘盘符变化后 Ready 卡在 `Failed`；"重试"只回 `Idle`，`r.drive` 不更新 | M-2 周边 | WF-04 | **确认缺陷（可复现的状态问题）** | 盘符变化时 `selected_disk` 仍按磁盘号保留 → 指纹不变 → 无"重新写入"入口；只有改指纹内字段或重新制作。 |
| 旧盘符被另一块可引导盘占用 → `target_for_drive` 指向它 | M-2 | WF-04 | **风险** | 需盘符被复用；结果取决于新介质；系统盘/守卫有核对；不保证不误导。 |
| Legacy BIOS 文案（确认框、关机消息、Counting 横幅） | L-5 | WF-06 | **确认缺陷（文本）** | 不损失数据；Counting 横幅（`reinstall.rs:660-665`）已并入 WF-06。 |
| `Ready` 缺 `uefi_boot` 对新制作 U 盘的影响 | — | — | 一般不触发 | `writer::run` 的 GPT/FAT32 路径在制作前校验 `efi\boot`（`writer.rs:183-185`）；主要影响"已有启动盘"模式（M-1 场景）。仍建议 Ready 显式记录，避免异常/被外部修改的镜像。 |
| `usb_name` 只用于展示 | — | — | 不是 bug（设计如此） | 但不应被当作身份字段。 |

**分类结论**：

- **确认 bug（代码逻辑/状态）**：`uefi_boot` 在面板/Ready/确认框/`do_reboot` 间矛盾；`target_for_drive` 不校验 FAT/bus/身份；Ready 不因其它页面改写 U 盘而失效；盘符变化后 Ready 不可恢复；Reinstall 丢弃 `Finished.warnings`（含 Legacy BIOS bootsect 失败、已有盘无 EFI 文件警告）。
- **UX/环境风险**：换盘同号同盘符、盘符被占、NTFS 固件真实引导表现、`BootNext` 被固件忽略（06-M-3）、多实例、`uefi_boot` 对异常镜像的漏判。

### 6.4 `settings_fingerprint` 是否还遗漏影响应答文件的设置（含 ISO/源）

完整字段矩阵见 §1.2。按"是否确认 bug / 是否 UX 风险"分类：

1. **确认 bug（无需外部条件；修改设置后仍按旧值安装，且无"设置已更改"提示）**
   - **数据分区卷标**（SF-1）：`<Label>` 由 `extra_partitions` 的 `label` 写入（`layout_editor.rs:129-144` → `unattend.rs:392-399`），但 `layout_text` 完全不含 label（`146-157`）。
   - **亚 GB 大小 / "占满剩余↔固定"**（SF-2）：`<Size>`/`<Extend>` 随之改变，`layout_text` 只保留整数 GB 与有效 GB 数（`149-151`）；`toggle_fill`（`238-254`）可能在不改变展示文本的情况下改变 XML。
   - **`selected_disk` 误报**（SF-5）：U 盘选择不属于应答文件却进指纹（`reinstall.rs:381-383`）；仅选盘变化即误报"设置已更改"，提示原因与事实不符。
2. **确认遗漏 + 信息/期望风险：ISO/来源（SF-3）**
   - 镜像决定应答文件的 `image_index`、`image_edition_id`、`image_language` 与架构校验，以及 U 盘上的安装文件（`writer.rs:286-329`、`unattend.rs:411-455`）；`source_mode`/`iso_path`/`product_index`/`lang_index`/`download_dir` 均不在 Ready/指纹。
   - 场景：Ready（ISO A）后在"① 镜像与 U 盘"换 ISO B（或拖入、或在线切版本/语言）→ 无"设置已更改"；重启仍安装 U 盘上的 A；最终确认框不显示镜像/版本；界面当前选择与将安装内容不一致。
   - **判定**：**确认缺陷（机制/信息一致性）**，不属于"U 盘上的应答文件与 U 盘上的镜像不匹配"（它们仍匹配）；也不是"清错盘"级别。它违反了 `settings_fingerprint` 注释"影响应答文件内容的全部设置"（`reinstall.rs:367`）——镜像确实影响应答文件内容。若产品明确"Ready 只代表 U 盘已按某镜像制作完成，之后改变来源仅用于下次制作且本次不生效"，则至少应在 Ready/确认框显著显示"将安装的镜像/版本"，并把改变来源视作明显的状态变更（当前没有任何提示，故仍应判为缺陷）。建议直接纳入快照/或让来源变更使 Ready 失效。
   - `sha_input` 不是应答文件字段；`download_dir` 不是；`re.ack`/`re.tab` 不是；`use_existing`/已有盘根卷不改变 XML 内容但决定写入位置（属于 WF-04 的媒体身份问题）。
3. **确认遗漏（字段确实影响应答文件），但低概率/部分被守卫兜底：系统盘身份、UEFI 模式、时区**（SF-4）
   - `disk_number`/`disk_id`/`disk_size`、`uefi`、`timezone` 由 `build_reinstall_cfg` 写入（`reinstall.rs:733, 736, 746`）；指纹不含。（`layout_text` 仅 Custom 时反映系统盘容量，Full 恒为"占满整块磁盘"。）
   - Ready 的 `sys_no`/`sys_id` 来自 `on_prepared` 重读（`reinstall.rs:252-263`），不是 `cfg`；`do_reboot` 与确认框使用新基线（06-L-9 亦指出）。
   - **对 06-L-9 的校准**：守卫不是绝对兜底。守卫核对的是 `cfg` 的 `RB_NO`+`RB_ID`（`unattend.rs:722, 760-783`）；若旧 cfg 目标盘在 WinPE 中仍位于原编号且 ID 匹配，守卫会**放行并清空旧盘**，即使此时 UI/Ready/确认框显示的是另一块盘。只有在旧目标盘不再满足 `(RB_NO, RB_ID)`（被移除、重编号或 ID 变化）时才安全停止。因此 L-9 的"守卫会因 Disk ID 不匹配而安全停止"应加条件；影响仍是低概率但后果高（清错盘）。
   - **`on_prepared` 重读失败会丢 Ready**（WF-09）：06-L-9 未覆盖；这是独立的状态丢失问题（成功写入后 `last_result=Ok` 不可见、Ready 不建立、需重新制作）。
4. **不属于"应答文件字段"但必须纳入 `Ready` 并在重启前复核的媒体/状态**
   - `uefi_boot`、U 盘 `number/serial/vendor/product/size/bus`、分区 GUID/MBR 签名/盘符、`armed.flag`/应答文件是否仍在；这些不必进 `settings_fingerprint`，但必须进 `Ready.media` 并在 `do_reboot` 前比对（06-M-1/M-2 + WF-04/WF-05）。
   - 另：`ready.media` 变化（U 盘被拔插/盘符变/被其它页面重写）应使 Ready 失效或提示重新写入，而不只是改指纹。
5. **误报/边界（低）**
   - `user`/`pc` 用原始输入比较（`reinstall.rs:373-375`），但写入时 `trim()`（`737-740`）→ 首尾空格会误报；`selected_disk` 见上；`layout_text` 不显示 <1GB 的未分配空间（不影响 XML）。`edition_idx`/`lang_idx` 已覆盖版本/语言，但实际 `<UILanguage>` 可能被镜像默认语言覆盖（WF-19）。

**给 lead 的简短回答**：

- `settings_fingerprint` **确实还漏了 ISO/源**（以及卷标、亚 GB/fill、系统盘身份/UEFI/时区）；其中**卷标/亚 GB/fill 是确定的 bug**（改完不提示、按旧值装）；**ISO/源是确定的机制遗漏**，实际后果是"装的是旧 U 盘上的旧镜像/当前选择的镜像不会生效"，属误导/期望不符，不是清错盘；**系统盘身份/UEFI/时区**是字段遗漏，低概率、守卫非绝对兜底；**`selected_disk` 反而多算了**，造成误报。
- `Ready` 缺 `uefi_boot` 与 U 盘身份：**代码层缺校验/自相矛盾是确认 bug**；实际错盘/引导失败是否发生取决于固件与换盘/盘符变化，属**风险**；Ready 不因其它页面改写 U 盘而失效、盘符变化后卡死是**可复现的确认缺陷**。

### 6.5 与 06 其它条目的对应/补充

| 06 条目 | 本报告对应 | 核对/补充 |
|---|---|---|
| H-1 | WF-02、WF-24、WF-01、WF-07 | 触发链准确；"窗口卡死"=关闭被拒/软锁，点取消可退出；切页丢取消入口、关窗提示不可见是 UI 侧叠加。 |
| M-1 | WF-05 | 确认；补充 `Finished.warnings` 丢弃、面板/Ready/确认框三处矛盾、`target_for_drive` 无 FAT/bus 校验。 |
| M-2 | WF-04 | 确认；补充"其它页面重写/格式化 Ready U 盘不失效"与"盘符变化后卡死、重试无效"两个可复现的 UI 状态缺陷；补充 `Ready` 记录媒体身份/内容标记的建议。 |
| M-4 | WF-02 | 同意；补充 `armed.flag` 在"写入应答文件"时即生成，未点重启也已上膛；取消时清/改令牌或采用 H-1 的提交令牌；UI 应在 Ready/制作完成时提示"已上膛"。 |
| M-6 | WF-02 | 同意；`disarm` 无返回值、无读回是应用内取消/失败路径的唯一破口；`cancel_countdown` 即使 `cancel_reboot` 失败也应把 disarm 失败作为阻塞错误。 |
| L-5 | WF-06 | 同意；补充 Counting 横幅（`reinstall.rs:660-665`）也固定写"直接从 U 盘引导"。 |
| L-8 | §6.2 | 确认无单实例；补充第二实例清理 → 再武装被第一实例 `disarm` 无条件清掉的槽位/BootNext 交叉竞态、两个实例互相覆盖 BootNext、日志/清理线程等。 |
| L-9 | SF-4、WF-09 | 同意基准不一致；校准"守卫必停"为条件式；补充 `on_prepared` 重读失败丢 Ready。 |
| L-11 | WF-02、WF-03 | **更正一处**：06-L-11 写"用户拒绝 UAC 时应用直接退出、不清理"；按 `main.rs:27-34` 与 `winutil.rs:180-195`，`relaunch_as_admin()` 在 ShellExecuteW 返回 ≤32 时为 false，整个 `if` 条件不成立，程序**继续以非管理员运行**（`elevated=false`，仅显示 admin_warning），不会退出。结果是 cleanup 被跳过、BootNext 未清理，且用户仍可操作（写盘会失败；提权后拖放/权限提示也按非管理员路径）。建议 06 修正该句；RBoot 可考虑 UAC 被拒后直接退出或明确提示"未以管理员运行，历史启动项未清理"。 |
| V-7（WM_QUERYENDSESSION） | WF-08 | 本报告从 gpui-windows 源码确认：仅处理 `WM_CLOSE`（`events.rs:109, 315-320`），无 `WM_QUERYENDSESSION`/`WM_ENDSESSION`；RBoot 的关窗保护不拦截系统关机/注销；`bForceAppsClosed=TRUE` 时关机流程可终止 RBoot。 |
| M-3（BootNext 被固件忽略） | WF-05、WF-06、WF-24 | UI 应提前提示"部分固件忽略 BootNext，需手动选 U 盘"；到期自检（WF-24）在固件忽略 BootNext 时也应 disarm 并提示手动。 |
| H-1 的"提交令牌" | WF-02、§6.2 | 同意为根治方案；UI 侧需 `Expired/Failed` 状态、到期自检、读回 BootNext、取消时清 U 盘令牌；单实例锁防第二实例清理。 |

### 6.6 建议对 06 报告的文本修订（供 lead 合并；不代改 06 文件）

1. **H-1**："窗口无法正常关闭/卡死" → "关闭被拒绝（X/Alt+F4 无效）、倒计时停在 1 秒；点一次'取消重启'可退出 Counting（随后可关闭）；Reinstall 页无拒绝提示、切页后取消入口消失；若用户杀进程则落入外部中止路径"。并注明"应用内取消会 disarm（除 disarm 失败外）"。
2. **L-9**："WinPE 守卫会因 Disk ID 不匹配而安全停止（不清盘）" → 加条件："仅当旧 cfg 目标盘在 WinPE 中不再位于 `(RB_NO, RB_ID)` 时；若旧盘仍在原编号且 ID 匹配，守卫会按设计放行并清空旧盘"。
3. **M-2**：补充 UI 侧可复现后果（其它页面重写/格式化 Ready U 盘不失效；盘符变化后 Ready 卡在 Failed、"重试"无效），以及 `Finished.warnings` 丢弃。
4. **L-8**：补充槽位/BootNext 交叉竞态（第二实例清理后第一实例 `disarm` 误清第二实例启动项）与单实例修复建议；注意 `disarm` 需校验 BootNext 仍是自己的 slot。
5. **V-7**：可由本报告 WF-08 回答——gpui-windows 不处理 `WM_QUERYENDSESSION`，RBoot 关窗保护不覆盖系统关机/注销。
6. 交叉引用：本报告 WF-01/WF-02/WF-04/WF-05/WF-06/WF-07/WF-24/WF-21、SF-1..5 与 06 的 H-1/M-1/M-2/M-4/M-6/L-5/L-8/L-9/V-7 对应（见 §6.5）。

---

## 附录 A：关键证据 URL 与源码路径

**外部依据（Microsoft / 社区）**
- UIPI 与提权拖放：[Q: Why Doesn’t Drag-and-Drop work when my Application is Running Elevated? – Mandatory Integrity Control and UIPI](https://learn.microsoft.com/en-us/archive/blogs/patricka/q-why-doesnt-drag-and-drop-work-when-my-application-is-running-elevated-a-mandatory-integrity-control-and-uipi)
- UIPI 提权拖放讨论：https://stackoverflow.com/questions/1171474/drag-drop-between-medium-high-integrity-level-processes-in-windows-vista ；https://helgeklein.com/blog/how-to-enable-drag-and-drop-for-an-elevated-mfc-application-on-vistawindows-7/
- `ChangeWindowMessageFilterEx`：https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-changewindowmessagefilterex
- 会话结束消息：https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-queryendsession （及 `WM_ENDSESSION`、`ShutdownBlockReasonCreate`）
- `shutdown /a` 仅中止挂起关机：https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown

**依赖源码（本地 Cargo registry，版本见 §0）**
- `gpuikit-0.9.0/src/elements/dialog.rs`：确认/取消/焦点/overlay（444-479, 487-493, 584-763）
- `gpuikit-0.9.0/src/elements/slider.rs`：`set_value` clamp/step（100-114）
- `gpuikit-0.9.0/src/elements/text_field.rs` / `src/input/state.rs` / `src/elements/input.rs`：输入与通知；无密码掩码 API
- `gpuikit-0.9.0/src/lib.rs`：`init` 绑定 Escape/Tab 等（178-201）
- `gpui-unofficial-1.14.2/src/window.rs`：`on_window_should_close`（5760-5771）、`on_mouse_event`（4710-4728）、根/`draw_roots`（2811+、2987+）
- `gpui-unofficial-1.14.2/src/view.rs`：`ViewElement` 重新渲染条件（314-360, 386-415）
- `gpui-unofficial-1.14.2/src/elements/div.rs`：`on_click` 触发时机（2857-2904）
- `gpui-windows-gpui-unofficial-1.14.2/src/events.rs`：仅 `WM_CLOSE`（109、315-320）；标题栏关闭 `HTCLOSE→PostMessage WM_CLOSE`（1129-1134）
- `gpui-windows-gpui-unofficial-1.14.2/src/window.rs`：`WindowsDragDropHandler`/`RegisterDragDrop`（1091-1230, 1460-1468）
- `gpuikit-0.9.0/CHANGELOG.md`（0.9.0 变更：Dialog 确认模式、ToggleGroup/Slider 尺寸等）

**仓库内既有文档**
- `README.md`（39 拖入、27 倒计时/取消、65 关闭保护等）
- `docs/REINSTALL_GUIDE.md`（9、20、45）
- `docs/REQUIREMENTS.md`（B1/B6、R4/R6/R7/R9、F4、界面 51-54、安全 58-61）

## 附录 B：关键行号索引（快速定位）

- 状态/生命周期：`app.rs:67-115`（字段）、`280-297`（busy/try_close）、`299-333`（on_tick）、`335-373`（扫描/set_disks）、`378-398`（set_page）、`400-420`（start_job）、`421-458`（load_languages）、`462-517`（来源/浏览/ISO）、`522-545`（scroll_wrap）、`546-604`（activity/status）、`607-645`（render/on_drop）
- 重装：`reinstall.rs:38-110`（状态结构）、`113-211`（new）、`214-246`（refresh_system_disk）、`252-267`（on_prepared）、`299-330`（sidebar）、`334-365`（tabs）、`367-385`（fingerprint）、`387-431`（settings）、`433-506`（content）、`508-573`（existing/edition）、`576-653`（missing/bottom）、`655-717`（ready bar）、`722-776`（cfg/plan）、`779-900`（三确认）、`902-930`（do_reboot）、`932-945`（cancel）
- 分区编辑：`layout_editor.rs:56-63`（parse）、`66-106`（compute_rows）、`109-126`（layout_calc）、`129-144`（extra_partitions）、`146-157`（layout_text）、`161-254`（slider/rows）、`258-401`（render）、`403-524`（rows table）、`526-561`（preview）、`567-612`（tests）
- 格式页：`format_page.rs:31-146`（state）、`149-198`（sidebar）、`199-341`（content）、`343-361`（missing）、`363-397`（bottom）、`399-454`（confirm）
- 启动盘：`boot.rs:41-75`（usb_list/missing）、`77-148`（content/banner）、`150-207`（bottom/plan）、`209-243`（confirm）
- 公共：`common.rs:47-89`（dropzone）、`91-159`（online）、`165-243`（image/source/summary）、`246-352`（sidebar/device row）、`354-440`（banner/progress/cancel）、`444-487`（partition overview）
- 控件：`widgets.rs:85-117`（title bar）、`129-172`（buttons）、`211-230`（partition bar）、`231-330`（Scrollbar）、`332-339`（logo）
- 引导/清理：`reboot.rs:162-190`（target）、`192-220`（arm）、`225-244`（cleanup_stale）、`247-252`（disarm）、`254-267`（reboot/cancel）
- 写盘/注入：`writer.rs:142-283`（run_inner）、`286-329`（prepare_unattend）、`508-541`（probe）、`550-588`（inject）
- 格式化：`formatter.rs:43-55`、`57-92`、`94-125`、`135-145`
- 应答文件：`unattend.rs:120-154`（字段/常量）、`163-267`（new/validate）、`318-333`（盘符补设）、`370-404`（disk config）、`407-455`（generate）
- 保护/磁盘：`usb.rs:253-345`（protected_disks）、`347-399`（busy_allowed/enumerate）、`408-455`（verify）；`diskinfo.rs:233-258`（is_uefi/system_disk）、`279-321`（edition/语言/时区）
- 入口/日志：`main.rs:24-75`；`logging.rs:49-78`；`Cargo.toml:9-12, 52-57`

---

*本报告仅基于只读静态审计与依赖源码/公开资料；未对 RBoot 源码做任何修改。所有外部链接为写作时（2026-12-15）可访问的参考；固件/WinPE/UIPI/关机等运行期行为需按 §4 实测确认。*
