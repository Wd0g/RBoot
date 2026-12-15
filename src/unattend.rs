//! unattend_gen：动态生成 `autounattend.xml` 与 WinPE 阶段的“磁盘身份守卫”脚本。
//!
//! 安全设计（重点）
//! 1. XML 中把“旧系统所在物理磁盘号”写死为 `DiskID`，只对这一块盘设置 `WillWipeDisk=true`，其它硬盘完全不出现在应答文件里。
//! 2. 但 WinPE 里的磁盘编号**不保证**与旧系统一致（从 U 盘启动时 U 盘常常被编为 Disk 0）。
//!    因此在 windowsPE 阶段、磁盘配置之前先运行 `guard.cmd`：用 diskpart 读取该编号磁盘的
//!    Disk ID（MBR 签名 / GPT GUID），与制作时记录的值比对，并确认它不是 USB 设备。
//!    不一致 / 缺令牌 / 守卫脚本缺失或损坏 → 不动任何数据，显示 `RBoot SAFETY STOP`，
//!    约 60 秒后关机并在原地等待（不返回 Setup）；令牌只在最终确认重启且真正提交关机后写入。

use crate::winutil::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Home,
    Pro,
    Education,
    Enterprise,
}

impl Edition {
    pub const ALL: [Edition; 4] = [Edition::Pro, Edition::Home, Edition::Education, Edition::Enterprise];

    pub fn label(self) -> &'static str {
        match self {
            Edition::Home => "家庭版 (Home)",
            Edition::Pro => "专业版 (Pro)",
            Edition::Education => "教育版 (Education)",
            Edition::Enterprise => "企业版 (Enterprise)",
        }
    }

    /// 微软公布的“通用安装密钥”：仅用于让安装程序选定版本，不会激活系统。
    pub fn generic_key(self) -> &'static str {
        match self {
            Edition::Home => "YTMG3-N6DKC-DKB77-7M9GH-8HVX7",
            Edition::Pro => "VK7JG-NPHTM-C97JM-9MPGT-3V66T",
            Edition::Education => "YNMGQ-8RYV3-4PGQ3-C8XTP-7CFBY",
            Edition::Enterprise => "NPPR9-FWDCX-D2C8J-H872K-2YT43",
        }
    }

    /// 按映像里实际的 EDITIONID 取通用密钥（Home 的单语言 / 国家特定版本密钥不同）。
    pub fn generic_key_for(self, edition_id: Option<&str>) -> &'static str {
        match edition_id {
            Some(id) if id.eq_ignore_ascii_case("CoreSingleLanguage") => "BT79Q-G7N6G-PGBYW-4YWX6-6F4BT",
            Some(id) if id.eq_ignore_ascii_case("CoreCountrySpecific") => "N2434-X9D7W-8PF6X-8DV9T-8TYMD",
            _ => self.generic_key(),
        }
    }

    /// 由 Windows 的 EditionID（如当前系统注册表里的值）反查版本。
    pub fn from_edition_id(id: &str) -> Option<Edition> {
        Edition::ALL.into_iter().find(|e| e.edition_ids().iter().any(|x| x.eq_ignore_ascii_case(id)))
    }

    /// install.wim 中 `<EDITIONID>` 可能出现的取值（按优先级）。
    pub fn edition_ids(self) -> &'static [&'static str] {
        match self {
            Edition::Home => &["Core", "CoreCountrySpecific", "CoreSingleLanguage"],
            Edition::Pro => &["Professional"],
            Edition::Education => &["Education"],
            Edition::Enterprise => &["Enterprise"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
    X86,
}

impl Arch {
    pub fn xml(self) -> &'static str {
        match self {
            Arch::X64 => "amd64",
            Arch::Arm64 => "arm64",
            Arch::X86 => "x86",
        }
    }
}

#[derive(Clone, Debug)]
pub struct UnattendConfig {
    /// 目标固件模式：true → GPT(EFI+MSR+系统)，false → MBR(系统保留+系统)
    pub uefi: bool,
    /// 旧系统中系统盘的物理磁盘号（写死进 DiskID）
    pub disk_number: u32,
    /// 该磁盘的 Disk ID（diskpart `uniqueid disk` 的形式）
    pub disk_id: String,
    pub arch: Arch,
    pub edition: Edition,
    /// 解析出的镜像序号（/IMAGE/INDEX）；None 时仅依赖通用密钥选版本
    pub image_index: Option<u32>,
    pub ui_language: String,
    /// 镜像的默认语言（从 install.wim 元数据读取）；有值时用作安装界面语言
    pub image_language: Option<String>,
    /// 所选映像的 EDITIONID（决定通用密钥）
    pub image_edition_id: Option<String>,
    /// 当前系统的 EditionID（例如 CoreSingleLanguage / CoreCountrySpecific）；
    /// prepare_unattend 会优先选与它一致的映像，避免 Home 子版本激活失败。
    pub preferred_edition_id: Option<String>,
    pub timezone: String,
    pub user_name: String,
    pub password: String,
    pub computer_name: Option<String>,
    /// 绕过 Win11 的 TPM / 安全启动 / 内存 / CPU / 磁盘检查
    pub bypass_win11_checks: bool,
    /// 跳过 OOBE 联网与微软账户要求
    pub skip_network: bool,
    /// WinPE 中守卫失败时执行的重启命令（测试时可替换）
    pub pe_reboot_cmd: String,
    /// 守卫失败后在重启命令之后原地等待（RunSynchronous 不返回，Setup 就无法继续往下执行清盘）
    pub pe_hold: bool,
    /// 守卫是否执行 WinPE 环境检查（固件模式核对、清盘前倒计时）；仅主机上测试脚本时关闭
    pub pe_strict_env: bool,
    /// 目标磁盘总容量（字节），用于校验分区大小；0 表示不校验
    pub disk_size: u64,
    /// 系统分区大小（MB）；None = 占满剩余空间
    pub system_size_mb: Option<u64>,
    /// 系统分区之后新增的分区（按顺序创建，仅当 `system_size_mb` 有值时有效）。
    /// 只有最后一个可以是 `size_mb = None`（占满剩余空间）。
    pub extra: Vec<ExtraPartition>,
    /// 删除桌面快捷方式图标左下角的小箭头
    pub hide_shortcut_arrow: bool,
    /// 显示文件扩展名与隐藏文件
    pub show_ext_hidden: bool,
}

/// 系统分区之后新增的一个 NTFS 分区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraPartition {
    /// None = 占满剩余空间（必须是最后一个）
    pub size_mb: Option<u64>,
    pub letter: char,
    pub label: String,
}

/// 新增分区数量上限：GPT 不受限（界面限制为 10），MBR 最多 4 个主分区
/// （系统保留 + 系统 + 1 个数据 + Recovery）。
pub fn max_extra(uefi: bool) -> usize {
    if uefi { 10 } else { 1 }
}

pub const EFI_MB: u64 = 300;
pub const MSR_MB: u64 = 16;
pub const RESERVED_MB: u64 = 500;
/// 恢复分区（WinRE）保留容量。Windows 11 24H2+ 的 Modern Setup 需要磁盘布局含 Recovery 分区。
pub const RECOVERY_MB: u64 = 1024;
/// GPT 恢复分区类型 GUID（Microsoft Recovery）。
pub const GPT_RECOVERY_GUID: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";
/// MBR 恢复分区类型（ModifyPartition TypeID）。
pub const MBR_RECOVERY_TYPE: &str = "0x27";
/// Windows 11 至少需要 64GB 存储；这里要求系统分区不少于 50GB，留给安装程序自行判断。
pub const MIN_SYSTEM_MB: u64 = 50 * 1024;
pub const MIN_DATA_MB: u64 = 1024;
/// 整盘末尾保留的余量（GPT 备份区 / 对齐 / 取整误差），避免清盘之后才发现空间不足。
pub const TAIL_MARGIN_MB: u64 = 64;

/// 系统分区之前的固定分区占用（MB）。
pub fn overhead_mb(uefi: bool) -> u64 {
    if uefi { EFI_MB + MSR_MB } else { RESERVED_MB }
}

/// 数据分区标签：去掉 NTFS 非法字符，最长 32。
pub fn sanitize_data_label(s: &str) -> String {
    let bad = "\"*+,./:;<=>?[\\]|";
    s.chars().filter(|c| !c.is_control() && !bad.contains(*c)).take(32).collect::<String>().trim().to_string()
}

impl UnattendConfig {
    pub fn new(uefi: bool, disk_number: u32, disk_id: String) -> Self {
        UnattendConfig {
            uefi,
            disk_number,
            disk_id,
            arch: Arch::X64,
            edition: Edition::Pro,
            image_index: None,
            ui_language: "zh-CN".into(),
            image_language: None,
            image_edition_id: None,
            preferred_edition_id: None,
            timezone: "China Standard Time".into(),
            user_name: "User".into(),
            password: String::new(),
            computer_name: None,
            bypass_win11_checks: true,
            skip_network: true,
            pe_reboot_cmd: "wpeutil shutdown".into(),
            pe_hold: true,
            pe_strict_env: true,
            disk_size: 0,
            system_size_mb: None,
            extra: Vec::new(),
            hide_shortcut_arrow: false,
            show_ext_hidden: false,
        }
    }

    /// 第 `i` 个新增分区在磁盘上的分区序号（UEFI：从 4 起，BIOS：从 3 起）。
    pub fn extra_partition_number(&self, i: usize) -> u32 {
        (if self.uefi { 4 } else { 3 }) + i as u32
    }

    /// 系统分区之后可分配的空间（MB）；磁盘容量未知或系统分区未限制大小时返回 None。
    pub fn available_after_system_mb(&self) -> Option<u64> {
        let sys = self.system_size_mb?;
        if self.disk_size == 0 {
            return None;
        }
        (self.disk_size / (1024 * 1024)).checked_sub(overhead_mb(self.uefi) + sys + RECOVERY_MB + TAIL_MARGIN_MB)
    }

    /// 系统分区实际写入 `<Size>` 的 MB 数。None（占满剩余）或需要为 Recovery/尾部留空间时，
    /// 在生成 XML 时解析成明确的数值，避免 `<Extend>` 把 Recovery 的空间也占掉。
    pub fn resolved_system_size_mb(&self) -> Option<u64> {
        if let Some(s) = self.system_size_mb {
            return Some(s);
        }
        if self.disk_size == 0 {
            return None;
        }
        let total = self.disk_size / (1024 * 1024);
        total.checked_sub(overhead_mb(self.uefi) + RECOVERY_MB + TAIL_MARGIN_MB)
    }
    pub fn validate(&self) -> Result<()> {
        if self.user_name.trim().is_empty() {
            return Err("用户名不能为空".into());
        }
        if self.user_name.chars().count() > 20 || self.user_name.ends_with('.') || self.user_name.chars().any(|c| c.is_control()) || self.user_name.chars().any(|c| "\"/\\[]:;|=,+*?<>@%".contains(c)) {
            return Err("用户名不能超过 20 个字符，且不能包含 \" / \\ [ ] : ; | = , + * ? < > @ %".into());
        }
        let reserved = ["administrator", "guest", "system", "defaultaccount"];
        if reserved.contains(&self.user_name.trim().to_ascii_lowercase().as_str()) {
            return Err("用户名不能使用系统保留名称".into());
        }
        if let Some(n) = &self.computer_name {
            if n.is_empty() || n.len() > 15 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err("计算机名只能包含字母、数字和连字符，且不超过 15 个字符".into());
            }
            if n.starts_with('-') || n.ends_with('-') || n.chars().all(|c| c.is_ascii_digit()) {
                return Err("计算机名不能以连字符开头或结尾，也不能全是数字".into());
            }
            if n.eq_ignore_ascii_case(self.user_name.trim()) {
                return Err("计算机名不能与用户名相同".into());
            }
        }
        if self.disk_id.trim().is_empty() {
            return Err("无法读取系统盘的 Disk ID，已拒绝生成重装配置".into());
        }
        if self.password.chars().count() > 127 {
            return Err("密码不能超过 127 个字符".into());
        }
        if self.password.chars().any(|c| c.is_control()) {
            return Err("密码不能包含控制字符".into());
        }
        if self.disk_size > 0 {
            let total = self.disk_size / (1024 * 1024);
            let fixed = overhead_mb(self.uefi).saturating_add(RECOVERY_MB).saturating_add(TAIL_MARGIN_MB);
            if fixed >= total {
                return Err("磁盘容量不足，无法为系统分区和恢复分区留出空间".into());
            }
        }
        if let Some(sys) = self.system_size_mb {
            if sys < MIN_SYSTEM_MB {
                return Err(format!("系统分区至少需要 {} GB", MIN_SYSTEM_MB / 1024));
            }
            if self.disk_size > 0 {
                let total = self.disk_size / (1024 * 1024);
                if overhead_mb(self.uefi).saturating_add(sys).saturating_add(RECOVERY_MB).saturating_add(TAIL_MARGIN_MB) > total {
                    return Err("系统分区大小超过了磁盘容量".into());
                }
            }
        } else if self.disk_size > 0 {
            // “占满剩余”模式也要保证系统分区不小于下限（Recovery 与尾部余量已扣除）。
            if self.resolved_system_size_mb().is_some_and(|sys| sys < MIN_SYSTEM_MB) {
                return Err(format!("系统分区至少需要 {} GB，请减小恢复/分区占用或改用更大的磁盘", MIN_SYSTEM_MB / 1024));
            }
        }
        if !self.extra.is_empty() {
            if self.system_size_mb.is_none() {
                return Err("要创建新分区，必须先限制系统分区的大小".into());
            }
            if self.extra.len() > max_extra(self.uefi) {
                return Err(format!("新增分区最多 {} 个（{}）", max_extra(self.uefi), if self.uefi { "GPT" } else { "MBR 主分区上限" }));
            }
            let mut seen = Vec::new();
            for (i, e) in self.extra.iter().enumerate() {
                if !e.letter.is_ascii_uppercase() || "ABC".contains(e.letter) {
                    return Err(format!("第 {} 个新分区的盘符必须是 D-Z", i + 1));
                }
                if seen.contains(&e.letter) {
                    return Err(format!("盘符 {}: 被重复使用", e.letter));
                }
                seen.push(e.letter);
                match e.size_mb {
                    None if i + 1 != self.extra.len() => return Err("只有最后一个新分区可以“占满剩余空间”".into()),
                    Some(s) if s < MIN_DATA_MB => return Err(format!("第 {} 个新分区至少需要 {} GB", i + 1, MIN_DATA_MB / 1024)),
                    _ => {}
                }
            }
            if let Some(avail) = self.available_after_system_mb() {
                let fixed: u64 = self.extra.iter().filter_map(|e| e.size_mb).fold(0u64, |a, b| a.saturating_add(b));
                if fixed > avail {
                    return Err(format!("新增分区合计 {} GB，超出了可用空间 {} GB", fixed / 1024, avail / 1024));
                }
                if self.extra.last().is_some_and(|e| e.size_mb.is_none()) && avail - fixed < MIN_DATA_MB {
                    return Err(format!("剩余空间不足 {} GB，无法创建“占满剩余”的分区", MIN_DATA_MB / 1024));
                }
            }
        }
        Ok(())
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            // XML 1.0 不允许的控制字符（粘贴时可能带入）：直接丢弃，避免应答文件无法解析
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => o.push(c),
        }
    }
    o
}

/// 界面语言 → 输入法区域标识（InputLocale）。
pub fn input_locale_for(lang: &str) -> &'static str {
    match lang.to_ascii_lowercase().as_str() {
        "zh-cn" => "0804:00000804",
        "zh-tw" => "0404:00000404",
        "zh-hk" => "0c04:00000409",
        "ja-jp" => "0411:00000411",
        "ko-kr" => "0412:00000412",
        "en-gb" => "0809:00000809",
        _ => "0409:00000409",
    }
}

pub const GUARD_CMD: &str = "guard.cmd";
pub const HALT_CMD: &str = "halt.cmd";
pub const COMMIT_FLAG: &str = "commit.flag";

/// 启动 guard.cmd 的 windowsPE 命令。找不到脚本时关机并稍等；随后紧跟的
/// token_check_command 会再次确认 fired.flag，避免缺失/损坏的守卫让 Setup 直接清盘。
pub fn guard_launcher(stop_cmd: &str) -> String {
    format!(
        "cmd.exe /v:on /c \"set RBG=&(for %d in (C D E F G H I J K L M N O P Q R S T U V W Y Z) do if not defined RBG if exist %d:\\rboot\\guard.cmd set RBG=%d:\\rboot\\guard.cmd)&if defined RBG (call !RBG!) else ({stop_cmd} & ping -n 10 127.0.0.1 >nul)\""
    )
}

/// 守卫启动后的第二道检查：只要存在应答文件但同一根目录没有 `fired.flag`，就说明 guard
/// 没有真正运行/未消耗令牌（缺失、空文件、语法错误、被篡改等），调用 `halt.cmd` 无限等待，
/// 不让 Setup 继续执行 DiskConfiguration。正常守卫会把 `armed.flag` 改名为 `fired.flag`。
pub fn token_check_command() -> String {
    "cmd.exe /c \"for %d in (C D E F G H I J K L M N O P Q R S T U V W Y Z) do if exist %d:\\autounattend.xml if not exist %d:\\rboot\\fired.flag call %d:\\rboot\\halt.cmd\""
        .to_string()
}

/// 守卫/启动检查失败后的无限等待脚本：先请求关机；若关机未立即生效则一直等待，
/// 保证 RunSynchronous 不返回，Setup 无法继续清盘。
pub fn halt_script() -> String {
    "@echo off\r\nwpeutil shutdown\r\n:hold\r\nping -n 31 127.0.0.1 >nul 2>&1\r\ngoto :hold\r\n".to_string()
}

/// 新增分区盘符的补设命令（PowerShell，按分区号；失败不影响安装）。
///
/// 每个新分区单独一条命令：应答文件的 `RunSynchronousCommand\Path` 最长 259 个字符，
/// 把所有分区写进一条命令（即使只有一个新分区也超过上限）会让 Windows Setup 在
/// specialize 阶段判定应答文件无效。
pub fn letter_fix_commands(cfg: &UnattendConfig) -> Vec<String> {
    if cfg.system_size_mb.is_none() || cfg.extra.is_empty() {
        return Vec::new();
    }
    cfg.extra
        .iter()
        .enumerate()
        .map(|(i, e)| {
            format!(
                "powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"try {{ Get-Partition -DiskNumber (Get-Partition -DriveLetter C).DiskNumber -PartitionNumber {} | Set-Partition -NewDriveLetter {} -ErrorAction Stop }} catch {{ }}; exit 0\"",
                cfg.extra_partition_number(i),
                e.letter
            )
        })
        .collect()
}
fn reg_cmd(order: u32, key_cmd: &str, indent: &str) -> String {
    format!(
        "{i}<RunSynchronousCommand wcm:action=\"add\">\n{i}  <Order>{order}</Order>\n{i}  <Path>{}</Path>\n{i}</RunSynchronousCommand>\n",
        xml_escape(key_cmd),
        i = indent
    )
}

fn create_partition(order: u32, kind: &str, size_mb: Option<u64>) -> String {
    let size = match size_mb {
        Some(s) => format!("<Size>{s}</Size>"),
        None => "<Extend>true</Extend>".to_string(),
    };
    format!("            <CreatePartition wcm:action=\"add\">\n              <Order>{order}</Order>\n              <Type>{kind}</Type>\n              {size}\n            </CreatePartition>\n")
}

fn modify_partition(
    order: u32,
    format: Option<&str>,
    label: Option<&str>,
    letter: Option<char>,
    active: bool,
    type_id: Option<&str>,
) -> String {
    let mut s = format!("            <ModifyPartition wcm:action=\"add\">\n              <Order>{order}</Order>\n              <PartitionID>{order}</PartitionID>\n");
    if let Some(f) = format {
        s.push_str(&format!("              <Format>{f}</Format>\n"));
    }
    if let Some(l) = label {
        s.push_str(&format!("              <Label>{}</Label>\n", xml_escape(l)));
    }
    if active {
        s.push_str("              <Active>true</Active>\n");
    }
    if let Some(l) = letter {
        s.push_str(&format!("              <Letter>{l}</Letter>\n"));
    }
    if let Some(t) = type_id {
        s.push_str(&format!("              <TypeID>{t}</TypeID>\n"));
    }
    s.push_str("            </ModifyPartition>\n");
    s
}

/// DiskConfiguration 片段与系统分区序号。
/// UEFI：EFI(300) + MSR(16) + 系统 [+ 数据] + Recovery；BIOS：系统保留(500) + 系统 [+ 数据] + Recovery。
/// Recovery 放在最后，保持数据分区号不变；所有分区使用显式 Size，避免 Extend 占掉 Recovery 空间。
fn disk_configuration(cfg: &UnattendConfig) -> Result<(String, u32)> {
    let n = cfg.disk_number;
    let mut create = String::new();
    let mut modify = String::new();
    let sys_part;
    let sys_size = cfg.resolved_system_size_mb().ok_or("无法读取磁盘容量，无法计算系统分区大小")?;
    // 解析“占满剩余”的最后一个数据分区；Recovery 固定占最后 1024MB，不能使用 Extend。
    let mut extra_sizes: Vec<u64> = Vec::new();
    let mut fixed_extra = 0u64;
    for e in &cfg.extra {
        let s = e.size_mb.unwrap_or(0);
        extra_sizes.push(s);
        fixed_extra = fixed_extra.saturating_add(s);
    }
    if cfg.extra.last().is_some_and(|e| e.size_mb.is_none()) {
        let avail = cfg.available_after_system_mb().ok_or("无法计算新增分区可用空间")?;
        let remain = avail.checked_sub(fixed_extra).ok_or("新增分区大小超出可用空间")?;
        if let Some(last) = extra_sizes.last_mut() {
            *last = remain;
        }
    }
    if cfg.uefi {
        sys_part = 3;
        create.push_str(&create_partition(1, "EFI", Some(EFI_MB)));
        create.push_str(&create_partition(2, "MSR", Some(MSR_MB)));
        create.push_str(&create_partition(3, "Primary", Some(sys_size)));
        modify.push_str(&modify_partition(1, Some("FAT32"), Some("System"), None, false, None));
        modify.push_str(&modify_partition(2, None, None, None, false, None));
        modify.push_str(&modify_partition(3, Some("NTFS"), Some("Windows"), None, false, None));
    } else {
        sys_part = 2;
        create.push_str(&create_partition(1, "Primary", Some(RESERVED_MB)));
        create.push_str(&create_partition(2, "Primary", Some(sys_size)));
        modify.push_str(&modify_partition(1, Some("NTFS"), Some("System Reserved"), None, true, None));
        modify.push_str(&modify_partition(2, Some("NTFS"), Some("Windows"), None, false, None));
    }
    if !cfg.extra.is_empty() {
        for (i, e) in cfg.extra.iter().enumerate() {
            let order = sys_part + 1 + i as u32;
            create.push_str(&create_partition(order, "Primary", extra_sizes.get(i).copied()));
            let label = sanitize_data_label(&e.label);
            let label = if label.is_empty() { "Data".to_string() } else { label };
            modify.push_str(&modify_partition(order, Some("NTFS"), Some(&label), None, false, None));
        }
    }
    let recovery_order = sys_part + 1 + cfg.extra.len() as u32;
    create.push_str(&create_partition(recovery_order, "Primary", Some(RECOVERY_MB)));
    modify.push_str(&modify_partition(
        recovery_order,
        Some("NTFS"),
        Some("Recovery"),
        None,
        false,
        Some(if cfg.uefi { GPT_RECOVERY_GUID } else { MBR_RECOVERY_TYPE }),
    ));
    let xml = format!(
        "      <DiskConfiguration>\n        <WillShowUI>OnError</WillShowUI>\n        <Disk wcm:action=\"add\">\n          <DiskID>{n}</DiskID>\n          <WillWipeDisk>true</WillWipeDisk>\n          <CreatePartitions>\n{create}          </CreatePartitions>\n          <ModifyPartitions>\n{modify}          </ModifyPartitions>\n        </Disk>\n      </DiskConfiguration>\n"
    );
    Ok((xml, sys_part))
}

/// 生成 autounattend.xml（UTF-8，LF 换行）。
pub fn generate(cfg: &UnattendConfig) -> Result<String> {
    cfg.validate()?;
    let arch = cfg.arch.xml();
    // 界面语言必须是镜像里已有的语言，否则 Setup 会拒绝应答文件；区域 / 输入法则按用户选择
    let lang = xml_escape(&cfg.ui_language);
    let ui_tag = cfg.image_language.as_deref().map(|l| format!("      <UILanguage>{}</UILanguage>\n", xml_escape(l))).unwrap_or_default();
    let input = input_locale_for(&cfg.ui_language);
    let comp = |name: &str| {
        format!("<component name=\"{name}\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">")
    };

    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    x.push_str("<!-- 由 RBoot 生成：将清空磁盘 ");
    x.push_str(&cfg.disk_number.to_string());
    x.push_str(" 并全自动安装 Windows。 -->\n");
    x.push_str("<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n");

    // ---------------- windowsPE ----------------
    x.push_str("  <settings pass=\"windowsPE\">\n");
    x.push_str(&format!("    {}\n", comp("Microsoft-Windows-International-Core-WinPE")));
    if let Some(l) = cfg.image_language.as_deref() {
        x.push_str(&format!("      <SetupUILanguage>\n        <UILanguage>{}</UILanguage>\n      </SetupUILanguage>\n", xml_escape(l)));
    }
    x.push_str(&format!("      <InputLocale>{input}</InputLocale>\n      <SystemLocale>{lang}</SystemLocale>\n{ui_tag}      <UserLocale>{lang}</UserLocale>\n"));
    x.push_str("    </component>\n");

    x.push_str(&format!("    {}\n", comp("Microsoft-Windows-Setup")));
    // 命令按顺序执行：先守卫，再放宽 Win11 检查
    x.push_str("      <RunSynchronous>\n");
    let mut order = 1;
    x.push_str(&reg_cmd(order, &guard_launcher(&cfg.pe_reboot_cmd), "        "));
    // 第二道检查：守卫若缺失/为空/语法错误而没有消耗令牌，立即 halt，绝不让 Setup 继续 DiskConfiguration。
    order += 1;
    x.push_str(&reg_cmd(order, &token_check_command(), "        "));
    if cfg.bypass_win11_checks {
        for v in ["BypassTPMCheck", "BypassSecureBootCheck", "BypassRAMCheck", "BypassCPUCheck", "BypassStorageCheck"] {
            order += 1;
            x.push_str(&reg_cmd(order, &format!("reg.exe add HKLM\\SYSTEM\\Setup\\LabConfig /v {v} /t REG_DWORD /d 1 /f"), "        "));
        }
    }
    x.push_str("      </RunSynchronous>\n");

    let n = cfg.disk_number;
    let (disk_xml, sys_part) = disk_configuration(cfg)?;
    x.push_str(&disk_xml);
    x.push_str("      <ImageInstall>\n        <OSImage>\n");
    x.push_str(&format!("          <InstallTo>\n            <DiskID>{n}</DiskID>\n            <PartitionID>{sys_part}</PartitionID>\n          </InstallTo>\n"));
    if let Some(idx) = cfg.image_index {
        x.push_str(&format!(
            "          <InstallFrom>\n            <MetaData wcm:action=\"add\">\n              <Key>/IMAGE/INDEX</Key>\n              <Value>{idx}</Value>\n            </MetaData>\n          </InstallFrom>\n"
        ));
    }
    x.push_str("          <WillShowUI>OnError</WillShowUI>\n        </OSImage>\n      </ImageInstall>\n");
    x.push_str(&format!(
        "      <UserData>\n        <AcceptEula>true</AcceptEula>\n        <ProductKey>\n          <Key>{}</Key>\n          <WillShowUI>OnError</WillShowUI>\n        </ProductKey>\n      </UserData>\n",
        cfg.edition.generic_key_for(cfg.image_edition_id.as_deref())
    ));
    x.push_str("    </component>\n  </settings>\n");

    // ---------------- specialize ----------------
    x.push_str("  <settings pass=\"specialize\">\n");
    x.push_str(&format!("    {}\n", comp("Microsoft-Windows-Shell-Setup")));
    if let Some(name) = &cfg.computer_name {
        x.push_str(&format!("      <ComputerName>{}</ComputerName>\n", xml_escape(name)));
    }
    x.push_str(&format!("      <TimeZone>{}</TimeZone>\n    </component>\n", xml_escape(&cfg.timezone)));
    x.push_str(&format!("    {}\n      <RunSynchronous>\n", comp("Microsoft-Windows-Deployment")));
    let mut o = 1;
    if cfg.skip_network {
        x.push_str(&reg_cmd(o, "reg.exe add HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OOBE /v BypassNRO /t REG_DWORD /d 1 /f", "        "));
        o += 1;
    }
    // 新增分区的盘符：安装阶段不指定盘符（WinPE 里的盘符与新系统无关，可能与 U 盘等冲突），
    // 进入新系统后再按分区号补设（失败不影响安装；首次登录会再补一次）。
    for cmd in letter_fix_commands(cfg) {
        x.push_str(&reg_cmd(o, &cmd, "        "));
        o += 1;
    }
    // 安全网：重装后删除所有盘根目录上的 autounattend.xml（其中含明文密码，也避免遗留的 U 盘再次触发清盘）。
    x.push_str(&reg_cmd(
        o,
        r#"cmd.exe /c "for %d in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if exist %d:\autounattend.xml if exist %d:\rboot\guard.cmd del /f /q %d:\autounattend.xml %d:\autounattend.xml.rboot-bak*""#,
        "        ",
    ));
    x.push_str("      </RunSynchronous>\n    </component>\n  </settings>\n");

    // ---------------- oobeSystem ----------------
    x.push_str("  <settings pass=\"oobeSystem\">\n");
    x.push_str(&format!("    {}\n", comp("Microsoft-Windows-International-Core")));
    x.push_str(&format!("      <InputLocale>{input}</InputLocale>\n      <SystemLocale>{lang}</SystemLocale>\n{ui_tag}      <UserLocale>{lang}</UserLocale>\n    </component>\n"));
    x.push_str(&format!("    {}\n", comp("Microsoft-Windows-Shell-Setup")));
    x.push_str("      <OOBE>\n        <HideEULAPage>true</HideEULAPage>\n        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>\n");
    if cfg.skip_network {
        x.push_str("        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n");
    }
    x.push_str("        <ProtectYourPC>3</ProtectYourPC>\n      </OOBE>\n");
    let user = xml_escape(cfg.user_name.trim());
    x.push_str(&format!("      <UserAccounts>\n        <LocalAccounts>\n          <LocalAccount wcm:action=\"add\">\n            <Name>{user}</Name>\n            <DisplayName>{user}</DisplayName>\n            <Group>Administrators</Group>\n"));
    if !cfg.password.is_empty() {
        x.push_str(&format!(
            "            <Password>\n              <Value>{}</Value>\n              <PlainText>true</PlainText>\n            </Password>\n",
            xml_escape(&cfg.password)
        ));
    }
    x.push_str("          </LocalAccount>\n        </LocalAccounts>\n      </UserAccounts>\n");
    // 空密码时 Windows 自动登录机制不可靠：不生成 AutoLogon，让用户在登录界面手动登录；
    // 非空密码时才生成一次性自动登录，并在 FirstLogon 中把 AutoLogonCount 清零（规避 Windows
    // 对 LogonCount 自动加 1 的已知行为）。
    if !cfg.password.is_empty() {
        x.push_str(&format!(
            "      <AutoLogon>\n        <Enabled>true</Enabled>\n        <LogonCount>1</LogonCount>\n        <Username>{user}</Username>\n        <Password>\n          <Value>{}</Value>\n          <PlainText>true</PlainText>\n        </Password>\n      </AutoLogon>\n",
            xml_escape(&cfg.password)
        ));
    }
    x.push_str(&first_logon_commands(cfg));
    x.push_str("    </component>\n  </settings>\n</unattend>\n");
    Ok(x)
}

// ----------------------------------------------------------------------
// 系统外观选项：删除快捷方式箭头 / 显示扩展名与隐藏文件
//
// 两层实现，互为兜底：
// 1. $OEM$ + SetupComplete.cmd（SYSTEM 权限，安装结束、首次登录前运行）：
//    Windows 安装程序会把安装介质 `sources\$OEM$\$$` 拷到 %WINDIR%，所以脚本与空白图标
//    在 U 盘拔掉之后依旧存在。它写 HKLM 的 Shell Icons，并把“显示扩展名/隐藏文件”写进
//    Default 用户及已存在用户的 NTUSER.DAT，之后新建的用户自动继承。
// 2. FirstLogonCommands（用户首次登录，已提升）：直接改当前用户的 HKCU，再重启资源管理器并
//    刷新图标缓存，让效果立刻可见。
// ----------------------------------------------------------------------

/// 安装介质上 SetupComplete.cmd 的相对路径（相对 U 盘根目录）。
pub const OEM_SETUP_COMPLETE_REL: &str = r"sources\$OEM$\$$\Setup\Scripts\SetupComplete.cmd";
/// 空白图标（装到 %WINDIR%\blank.ico）。
pub const OEM_BLANK_ICO_REL: &str = r"sources\$OEM$\$$\blank.ico";
/// 首次登录后延迟清理 Panther 缓存 / U 盘应答文件副本的脚本（装到 %WINDIR%\Setup\Scripts）。
pub const OEM_CLEANUP_REL: &str = r"sources\$OEM$\$$\Setup\Scripts\rboot-cleanup.cmd";
const SC_BEGIN: &str = "rem RBOOT-BEGIN (generated by RBoot, do not edit this block)";
const SC_END: &str = "rem RBOOT-END";
const ADV_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const SHELL_ICONS_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Shell Icons";

/// 是否需要任何外观调整。
pub fn wants_shell_tweaks(cfg: &UnattendConfig) -> bool {
    cfg.hide_shortcut_arrow || cfg.show_ext_hidden
}

fn wants_first_logon(_cfg: &UnattendConfig) -> bool {
    // 始终生成 FirstLogonCommands：清理 Panther 中的应答文件副本/U 盘备份，避免明文密码残留。
    true
}

/// 生成 SetupComplete.cmd 中属于 RBoot 的片段（CRLF，纯 ASCII）；无需调整时返回 None。
pub fn setup_complete_block(cfg: &UnattendConfig) -> Option<String> {
    if !wants_shell_tweaks(cfg) {
        return None;
    }
    let mut l: Vec<String> = vec![SC_BEGIN.into(), r#"set "RB_LOG=%windir%\Setup\Scripts\rboot-setupcomplete.log""#.into(), r#"echo [%date% %time%] RBoot SetupComplete>> "%RB_LOG%""#.into()];
    if cfg.hide_shortcut_arrow {
        l.push(format!(
            r#"if exist "%windir%\blank.ico" reg add "{SHELL_ICONS_KEY}" /v 29 /t REG_SZ /d "%windir%\blank.ico,0" /f >> "%RB_LOG%" 2>&1"#
        ));
    }
    if cfg.show_ext_hidden {
        l.push(r#"call :rb_apply "%SystemDrive%\Users\Default\NTUSER.DAT""#.into());
        l.push(r#"for /d %%U in ("%SystemDrive%\Users\*") do if exist "%%U\NTUSER.DAT" call :rb_apply "%%U\NTUSER.DAT""#.into());
        l.push("goto :rb_end".into());
        l.push(":rb_apply".into());
        l.push(r#"reg load HKU\RBootTmp %1 >> "%RB_LOG%" 2>&1 || goto :eof"#.into());
        l.push(format!(r#"reg add "HKU\RBootTmp\{ADV_KEY}" /v HideFileExt /t REG_DWORD /d 0 /f >> "%RB_LOG%" 2>&1"#));
        l.push(format!(r#"reg add "HKU\RBootTmp\{ADV_KEY}" /v Hidden /t REG_DWORD /d 1 /f >> "%RB_LOG%" 2>&1"#));
        l.push("ping -n 2 127.0.0.1 >nul".into());
        // 卸载偶尔因句柄未释放失败：重试几次，保证 Default 用户配置不被遗留加载
        l.push("set RB_TRY=0".into());
        l.push(":rb_unload".into());
        l.push(r#"reg unload HKU\RBootTmp >> "%RB_LOG%" 2>&1 && goto :eof"#.into());
        l.push("set /a RB_TRY+=1".into());
        l.push("if %RB_TRY% GEQ 6 goto :eof".into());
        l.push("ping -n 3 127.0.0.1 >nul".into());
        l.push("goto :rb_unload".into());
        l.push(":rb_end".into());
    }
    l.push(SC_END.into());
    Some(l.join("\r\n") + "\r\n")
}

/// 把 RBoot 片段合并进（可能已存在的）SetupComplete.cmd：先去掉旧的 RBoot 片段，再把新片段放在最前面
/// （避免用户脚本里的 exit 让我们的片段不执行）。返回 None 表示最终文件应当删除。
pub fn merge_setup_complete(existing: Option<&str>, block: Option<&str>) -> Option<String> {
    let mut rest = String::new();
    if let Some(e) = existing {
        let e = e.strip_prefix('\u{feff}').unwrap_or(e);
        let mut skipping = false;
        for line in e.lines() {
            if line.trim_start().starts_with("rem RBOOT-BEGIN") {
                skipping = true;
                continue;
            }
            if skipping {
                if line.trim() == SC_END {
                    skipping = false;
                }
                continue;
            }
            rest.push_str(line);
            rest.push_str("\r\n");
        }
    }
    let rest_trim = rest.trim();
    let only_header = rest_trim.eq_ignore_ascii_case("@echo off");
    match (block, rest_trim.is_empty()) {
        (None, true) => {
            // 只含 @echo off 的已有文件也可能来自用户；保留它，不擅自删除（若来自 RBoot 也只是无害的空壳）。
            if only_header { Some(rest) } else { None }
        }
        (None, false) => Some(rest),
        (Some(b), true) => Some(format!("@echo off\r\n{b}")),
        (Some(b), false) => {
            let body = if rest.trim_start().to_ascii_lowercase().starts_with("@echo off") {
                let mut it = rest.splitn(2, "\r\n");
                it.next();
                it.next().unwrap_or("").to_string()
            } else {
                rest
            };
            Some(format!("@echo off\r\n{b}{body}"))
        }
    }
}

/// 全透明的多尺寸 ICO（BMP 帧，无需任何压缩库）：用作“无箭头”的快捷方式叠加图标。
pub fn blank_icon() -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64];
    let frame = |s: u32| -> Vec<u8> {
        let mask_row = s.div_ceil(32) * 4;
        let mut f = Vec::new();
        f.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
        f.extend_from_slice(&s.to_le_bytes());
        f.extend_from_slice(&(s * 2).to_le_bytes()); // XOR + AND
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&32u16.to_le_bytes());
        f.extend_from_slice(&[0u8; 24]); // 压缩 / 大小 / 分辨率 / 调色板，均为 0
        f.extend(std::iter::repeat_n(0u8, (s * s * 4) as usize)); // 全透明像素
        f.extend(std::iter::repeat_n(0u8, (mask_row * s) as usize)); // AND 掩码
        f
    };
    let frames: Vec<Vec<u8>> = sizes.iter().map(|s| frame(*s)).collect();
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, f) in sizes.iter().zip(&frames) {
        ico.extend_from_slice(&[*s as u8, *s as u8, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(f.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += f.len() as u32;
    }
    for f in frames {
        ico.extend_from_slice(&f);
    }
    ico
}

/// 首次登录后由 `FirstLogonCommands` 异步启动：等 Setup/OOBE 释放 Panther 文件锁后再清理。
/// 直接在 FirstLogonCommands 里同步 `del` 实测会因文件仍被占用而静默失败（Win10 VM 验证）。
pub fn cleanup_script() -> String {
    let mut s = String::new();
    s.push_str("@echo off\r\n");
    s.push_str("rem RBoot: delayed cleanup after first logon (started asynchronously).\r\n");
    s.push_str("rem Panther files are still locked while FirstLogonCommands run; wait ~20s first.\r\n");
    s.push_str("ping -n 21 127.0.0.1 >nul\r\n");
    s.push_str("del /f /q \"%windir%\\Panther\\unattend*.xml\" 2>nul\r\n");
    s.push_str("del /f /q \"%windir%\\Panther\\Unattend\\*.xml\" 2>nul\r\n");
    s.push_str("del /f /q \"%windir%\\Panther\\UnattendGC\\*.xml\" 2>nul\r\n");
    s.push_str("for %%d in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if exist \"%%d:\\rboot\\guard.cmd\" del /f /q \"%%d:\\autounattend.xml\" \"%%d:\\autounattend.xml.rboot-bak*\" 2>nul\r\n");
    s.push_str("exit /b 0\r\n");
    s
}

fn first_logon_commands(cfg: &UnattendConfig) -> String {
    if !wants_first_logon(cfg) {
        return String::new();
    }
    let mut cmds: Vec<(&str, String)> = Vec::new();
    for c in letter_fix_commands(cfg) {
        cmds.push(("设置新分区盘符", c));
    }
    if cfg.show_ext_hidden {
        cmds.push(("显示文件扩展名", format!(r#"reg add "HKCU\{ADV_KEY}" /v HideFileExt /t REG_DWORD /d 0 /f"#)));
        cmds.push(("显示隐藏文件", format!(r#"reg add "HKCU\{ADV_KEY}" /v Hidden /t REG_DWORD /d 1 /f"#)));
    }
    if cfg.hide_shortcut_arrow {
        // 万一 SetupComplete 没有运行（例如被 OEM 密钥策略跳过），这里再补一次；图标文件缺失则不写
        cmds.push((
            "去除快捷方式箭头",
            format!(r#"cmd.exe /c "if exist %windir%\blank.ico reg add "{SHELL_ICONS_KEY}" /v 29 /t REG_SZ /d %windir%\blank.ico,0 /f""#),
        ));
    }
    // 重启资源管理器并刷新图标缓存，让效果立即可见（Windows 会自动重新拉起 Shell，不手动 start，避免得到提升权限的资源管理器）
    if wants_shell_tweaks(cfg) {
        cmds.push((
            "刷新资源管理器",
            r#"cmd.exe /c "taskkill /f /im explorer.exe & del /a /f /q %localappdata%\IconCache.db %localappdata%\Microsoft\Windows\Explorer\iconcache*""#.to_string(),
        ));
    }
    if !cfg.password.is_empty() {
        // Windows 会把 LogonCount 自动加 1；在首次登录后清零，避免第二次自动登录。
        cmds.push((
            "关闭后续自动登录",
            r#"reg.exe add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon" /v AutoLogonCount /t REG_DWORD /d 0 /f"#.to_string(),
        ));
    }
    // 清理应答文件的所有副本（含 Panther 缓存）和 U 盘上的旧备份，避免明文密码残留。
    // 必须异步启动：FirstLogonCommands 尚在执行时 Panther 文件仍被 Setup/OOBE 占用，
    // 同步 del（即使先 ping 等待）也会静默失败；由 cleanup_script() 在命令返回后延迟删除。
    cmds.push((
        "清理应答文件缓存与备份",
        r#"cmd.exe /c start "" /min "%windir%\Setup\Scripts\rboot-cleanup.cmd""#.to_string(),
    ));
    let mut s = String::from("      <FirstLogonCommands>\n");
    for (i, (desc, cmd)) in cmds.iter().enumerate() {
        s.push_str(&format!(
            "        <SynchronousCommand wcm:action=\"add\">\n          <Order>{}</Order>\n          <CommandLine>{}</CommandLine>\n          <Description>{}</Description>\n        </SynchronousCommand>\n",
            i + 1,
            xml_escape(cmd),
            xml_escape(desc)
        ));
    }
    s.push_str("      </FirstLogonCommands>\n");
    s
}
/// 一次性令牌文件名：最终确认重启时由 `do_reboot` 写 `rboot\armed.flag`，守卫放行清盘前把它改名为 `fired.flag`。
pub const ARMED_FLAG: &str = "armed.flag";
pub const FIRED_FLAG: &str = "fired.flag";

/// WinPE 阶段的磁盘身份守卫脚本（CRLF，纯 ASCII，避免 PE 代码页乱码）。
///
/// **只使用 cmd 内置命令以及 WinPE 一定带有的 reg / diskpart / wpeutil / ping。** 安装用 WinPE（boot.wim 第 2 个映像）
/// 里没有 `findstr.exe`（实机日志证实），所以所有文本匹配都用 `for /f` + 子串替换完成。
///
/// 放行清盘必须同时满足（任何一项不满足都 fail-closed：显示原因 → 关机 → 原地等待，绝不返回给 Setup）：
/// 0. U 盘上同时存在 `armed.flag` 与 `commit.flag`：armed 由 RBoot 在最终确认重启时写入，
///    commit 由 Windows 真正提交关机（WM_ENDSESSION）时由关机监听器写入。两者缺一即说明关机被取消/
///    未发生/被外部中止，绝不清盘。放行前把 armed 改名为 `fired.flag`、删除 commit；改名失败也视为不安全。
/// 1. 本次 WinPE 的固件模式与应答文件里的分区布局一致（读不到时只记警告：它只防“装不上”，不防数据丢失）。
/// 2. 指定编号磁盘的 Disk ID 等于制作时记录的值（WinPE 里磁盘编号可能与旧系统不同）。
/// 3. 该磁盘不是 USB 设备。
/// 通过后先消耗令牌，再给出 10 秒可见倒计时（期间关机中止后 U 盘已失效，需要重新写入）；每一步写入 U 盘 guard.log。
pub fn guard_script(cfg: &UnattendConfig) -> String {
    let fw = if cfg.uefi { 2 } else { 1 };
    let mut l: Vec<String> = Vec::new();
    let mut p = |s: &str| l.push(s.to_string());
    p("@echo off");
    p("setlocal enabledelayedexpansion");
    p(&format!("set RB_NO={}", cfg.disk_number));
    p(&format!("set RB_ID={}", cfg.disk_id.trim()));
    p(&format!("set RB_FW={fw}"));
    p("set RB_HERE=%~dp0");
    p("set RB_LOG=%RB_HERE%guard.log");
    p("set RB_T=%TEMP%");
    p("if \"%RB_T%\"==\"\" set RB_T=X:\\Windows\\Temp");
    p("if not exist \"%RB_T%\\\" mkdir \"%RB_T%\" >nul 2>&1");
    p("if not exist \"%RB_T%\\\" set RB_T=X:\\");
    p(">> \"%RB_LOG%\" echo ==== RBoot guard %date% %time% ====");
    p(">> \"%RB_LOG%\" echo expect disk=%RB_NO% id=%RB_ID% firmware=%RB_FW% here=%RB_HERE% temp=%RB_T%");
    p("rem --- 0. one-shot token: this USB must be armed and not yet used");
    p(&format!("if not exist \"%RB_HERE%{ARMED_FLAG}\" goto :stale"));
    p(&format!("if not exist \"%RB_HERE%{COMMIT_FLAG}\" goto :stale"));
    if cfg.pe_strict_env {
        p("rem --- 1. boot mode vs layout (1=BIOS, 2=UEFI). Only a KNOWN mismatch stops the run.");
        p("wpeutil UpdateBootInfo > \"%RB_T%\\rb_w.out\" 2>&1");
        p("type \"%RB_T%\\rb_w.out\" >> \"%RB_LOG%\"");
        p("set RB_PEFW=");
        p("reg query HKLM\\System\\CurrentControlSet\\Control /v PEFirmwareType > \"%RB_T%\\rb_f.out\" 2>&1");
        p("type \"%RB_T%\\rb_f.out\" >> \"%RB_LOG%\"");
        p("for /f \"usebackq tokens=1,2,3\" %%a in (\"%RB_T%\\rb_f.out\") do if /i \"%%a\"==\"PEFirmwareType\" set RB_PEFW=%%c");
        p(">> \"%RB_LOG%\" echo PEFirmwareType=%RB_PEFW%");
        p("if \"%RB_PEFW%\"==\"\" (>> \"%RB_LOG%\" echo WARNING: boot mode unknown, continuing) else if not \"%RB_PEFW%\"==\"0x%RB_FW%\" goto :fwbad");
    }
    p("rem --- 2. Disk ID of the disk with this number must equal the ID recorded when the USB was prepared");
    p("del \"%RB_T%\\rb_a.out\" >nul 2>&1");
    p("> \"%RB_T%\\rb_a.txt\" echo select disk %RB_NO%");
    p(">> \"%RB_T%\\rb_a.txt\" echo uniqueid disk");
    p("diskpart /s \"%RB_T%\\rb_a.txt\" > \"%RB_T%\\rb_a.out\" 2>&1");
    p("if not exist \"%RB_T%\\rb_a.out\" goto :bad");
    p("type \"%RB_T%\\rb_a.out\" >> \"%RB_LOG%\"");
    p("set RB_IDOK=0");
    p("for /f \"usebackq delims=\" %%L in (\"%RB_T%\\rb_a.out\") do (");
    p("  set \"RB_LINE=%%L\"");
    p("  if not \"!RB_LINE:%RB_ID%=!\"==\"!RB_LINE!\" set RB_IDOK=1");
    p(")");
    p(">> \"%RB_LOG%\" echo disk id match=%RB_IDOK%");
    p("if not \"%RB_IDOK%\"==\"1\" goto :bad");
    p("rem --- 3. it must not be a USB disk (never wipe the installer stick itself)");
    p("del \"%RB_T%\\rb_b.out\" >nul 2>&1");
    p("> \"%RB_T%\\rb_b.txt\" echo select disk %RB_NO%");
    p(">> \"%RB_T%\\rb_b.txt\" echo detail disk");
    p("diskpart /s \"%RB_T%\\rb_b.txt\" > \"%RB_T%\\rb_b.out\" 2>&1");
    p("if not exist \"%RB_T%\\rb_b.out\" goto :bad");
    p("type \"%RB_T%\\rb_b.out\" >> \"%RB_LOG%\"");
    p("set RB_ISUSB=0");
    p("set RB_TYPEFOUND=0");
    p("for /f \"usebackq tokens=1,* delims=:\" %%a in (\"%RB_T%\\rb_b.out\") do (");
    p("  set \"RB_V=%%b\"");
    p("  if not \"!RB_V!\"==\"\" (");
    p("    set \"RB_V=!RB_V: =!\"");
    p("    if /i \"!RB_V!\"==\"USB\" set RB_ISUSB=1");
    p("    if /i \"!RB_V!\"==\"NVMe\" set RB_TYPEFOUND=1");
    p("    if /i \"!RB_V!\"==\"SATA\" set RB_TYPEFOUND=1");
    p("    if /i \"!RB_V!\"==\"SAS\" set RB_TYPEFOUND=1");
    p("    if /i \"!RB_V!\"==\"RAID\" set RB_TYPEFOUND=1");
    p("    if /i \"!RB_V!\"==\"ATA\" set RB_TYPEFOUND=1");
    p("    if /i \"!RB_V!\"==\"SCSI\" set RB_TYPEFOUND=1");
    p("  )");
    p(")");
    p(">> \"%RB_LOG%\" echo is usb=%RB_ISUSB% known internal bus=%RB_TYPEFOUND%");
    p("if \"%RB_ISUSB%\"==\"1\" goto :bad");
    p(">> \"%RB_LOG%\" echo all checks passed");
    // 在任何倒计时/等待之前消耗令牌：这样即使倒计时期间长按电源中止，下一次引导也不会再自动清盘。
    p(&format!("ren \"%RB_HERE%{ARMED_FLAG}\" {FIRED_FLAG} >nul 2>&1"));
    p(&format!("if exist \"%RB_HERE%{ARMED_FLAG}\" goto :bad"));
    p(&format!("del \"%RB_HERE%{COMMIT_FLAG}\" >nul 2>&1"));
    if cfg.pe_strict_env {
        p("rem --- all checks passed and tokens consumed: visible countdown; power off to abort (requires re-arming)");
        p("start \"RBoot\" /wait cmd /c \"echo. & echo   RBoot: Disk %RB_NO% will be ERASED and Windows reinstalled. & echo   To ABORT, power off the PC now. Continuing in 10 seconds... & ping -n 11 127.0.0.1 >nul\"");
    }
    p(">> \"%RB_LOG%\" echo token consumed, handing over to Setup");
    p("exit /b 0");
    p(":stale");
    p("set \"RB_MSG=This reinstall USB is not armed, shutdown was not committed, or it was already used. Run RBoot again to prepare it.\"");
    p("goto :halt");
    p(":fwbad");
    p("set \"RB_MSG=The boot mode of this WinPE (%RB_PEFW%) does not match the layout prepared by RBoot (0x%RB_FW%).\"");
    p("goto :halt");
    p(":bad");
    p("set \"RB_MSG=Disk %RB_NO% is not the disk selected when this USB was prepared (or is a USB disk).\"");
    p(":halt");
    p(">> \"%RB_LOG%\" echo STOP: !RB_MSG!");
    p("> \"%RB_T%\\rb_l.txt\" echo list disk");
    p("diskpart /s \"%RB_T%\\rb_l.txt\" >> \"%RB_LOG%\" 2>&1");
    p("start \"RBoot\" /wait cmd /c \"echo. & echo   RBoot SAFETY STOP & echo. & echo   !RB_MSG! & echo. & echo   NOTHING was changed. Details: %RB_LOG% & echo   The PC powers off in 60 seconds. & ping -n 61 127.0.0.1 >nul\"");
    p(&cfg.pe_reboot_cmd);
    if cfg.pe_hold {
        // 停止命令即使没有立刻生效，这里也不返回：RunSynchronous 一直阻塞，Setup 就无法继续到磁盘配置
        p(":hold");
        p("call :sleep 30");
        p("goto :hold");
    }
    p("exit /b 1");
    p("rem --- sleep N seconds; falls back to a busy loop if ping.exe is unavailable");
    p(":sleep");
    p("set /a RB_N=%1+1");
    p("ping -n %RB_N% 127.0.0.1 >nul 2>&1");
    p("if errorlevel 1 for /l %%i in (1,1,%RB_N%00000) do rem");
    p("goto :eof");
    l.join("\r\n") + "\r\n"
}
#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> UnattendConfig {
        let mut c = UnattendConfig::new(true, 0, "{5E1B2C3D-0000-4444-8888-ABCDEF012345}".into());
        c.disk_size = 1_000_000_000_000;
        c
    }

    #[test]
    fn xml_pins_the_disk_and_wipes_only_it() {
        let x = generate(&cfg()).unwrap();
        assert_eq!(x.matches("<WillWipeDisk>true</WillWipeDisk>").count(), 1);
        assert_eq!(x.matches("<DiskID>0</DiskID>").count(), 2); // DiskConfiguration + InstallTo
        assert!(x.contains("<Type>EFI</Type>") && x.contains("<Type>MSR</Type>"));
        assert!(!x.contains("<Extend>true</Extend>"));
        assert!(x.contains("<TypeID>de94bba4-06d1-4d40-a16a-bfd50179d6ac</TypeID>"));
        assert!(x.contains("<Label>Recovery</Label>"));
        assert!(x.contains("<PartitionID>3</PartitionID>"));
        assert!(x.contains("BypassTPMCheck") && x.contains("BypassNRO"));
        assert!(x.contains("rboot\\guard.cmd"));
        assert_command_lines_within_limit(&x);
    }

    #[test]
    fn bios_layout_uses_two_mbr_partitions() {
        let mut c = cfg();
        c.uefi = false;
        c.disk_number = 2;
        let x = generate(&c).unwrap();
        assert!(!x.contains("<Type>EFI</Type>"));
        assert!(x.contains("<Active>true</Active>"));
        assert!(x.contains("<DiskID>2</DiskID>"));
        assert!(x.contains("<PartitionID>2</PartitionID>"));
    }

    fn ex(size_gb: Option<u64>, letter: char, label: &str) -> ExtraPartition {
        ExtraPartition { size_mb: size_gb.map(|g| g * 1024), letter, label: label.into() }
    }

    fn xml_decode(s: &str) -> String {
        s.replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    }

    /// 应答文件里所有 RunSynchronousCommand 的 Path 都必须不超过 schema 的 259 字符上限。
    /// schema 的 maxLength 作用在 XML 解码后的字符串上。
    fn assert_paths_within_limit(xml: &str) {
        let paths: Vec<&str> = xml.split("<Path>").skip(1).filter_map(|s| s.split("</Path>").next()).collect();
        assert!(!paths.is_empty());
        for p in paths {
            let decoded = xml_decode(p);
            assert!(decoded.chars().count() <= 259, "Path 超过 259 字符（{}）：{decoded}", decoded.chars().count());
        }
    }

    fn assert_command_lines_within_limit(xml: &str) {
        let cmds: Vec<&str> = xml.split("<CommandLine>").skip(1).filter_map(|s| s.split("</CommandLine>").next()).collect();
        for c in cmds {
            let decoded = xml_decode(c);
            assert!(decoded.chars().count() <= 1024, "FirstLogon CommandLine 超过 1024 字符（{}）", decoded.chars().count());
        }
    }

    #[test]
    fn custom_size_and_multiple_partitions() {
        let mut c = cfg();
        c.disk_size = 1_000_000_000_000;
        c.system_size_mb = Some(200 * 1024);
        c.extra = vec![ex(Some(100), 'D', "软件"), ex(Some(200), 'E', "数据&备份"), ex(None, 'F', "影音")];
        let x = generate(&c).unwrap();
        assert!(x.contains("<Size>204800</Size>"));
        // 系统分区 + 前两个新分区限定大小，最后一个占满
        assert!(x.contains("<Size>102400</Size>"));
        assert_eq!(x.matches("<Extend>true</Extend>").count(), 0);
        assert!(x.contains("<Size>440270</Size>"), "最后一个占满分区的显式大小（已扣除 1GB Recovery）");
        for (n, l) in [(4, 'D'), (5, 'E'), (6, 'F')] {
            assert!(x.contains(&format!("<Order>{n}</Order>")));
            assert!(!x.contains("<Letter>"), "letters are applied after install, not inside Setup");
            let _ = l;
        }
        assert!(x.contains("数据&amp;备份"));
        for (n, l) in [(4, 'D'), (5, 'E'), (6, 'F')] {
            assert!(x.contains(&format!("-PartitionNumber {n} | Set-Partition -NewDriveLetter {l} -ErrorAction Stop")));
        }
        assert_paths_within_limit(&x);
        assert_command_lines_within_limit(&x);
        assert_eq!(x.matches("<WillWipeDisk>true</WillWipeDisk>").count(), 1);
        assert_eq!(c.available_after_system_mb().unwrap() > 700_000, true);
    }

    #[test]
    fn fixed_sizes_leave_unallocated_space() {
        let mut c = cfg();
        c.disk_size = 1_000_000_000_000;
        c.system_size_mb = Some(100 * 1024);
        c.extra = vec![ex(Some(100), 'D', "A"), ex(Some(100), 'E', "B")];
        let x = generate(&c).unwrap();
        assert_eq!(x.matches("<Extend>true</Extend>").count(), 0);
    }

    #[test]
    fn bios_numbers_and_limit() {
        let mut c = cfg();
        c.uefi = false;
        c.disk_size = 500_000_000_000;
        c.system_size_mb = Some(100 * 1024);
        c.extra = vec![ex(Some(50), 'D', "A")];
        let x = generate(&c).unwrap();
        assert!(x.contains("-PartitionNumber 3 | Set-Partition -NewDriveLetter D"));
        assert_paths_within_limit(&x);
        assert!(x.contains("<PartitionID>2</PartitionID>"));
        assert!(x.contains("<TypeID>0x27</TypeID>"), "MBR recovery partition");
        c.extra = vec![ex(Some(50), 'D', "A"), ex(None, 'E', "B")];
        assert!(generate(&c).is_err(), "MBR: Reserved + System + Recovery leaves only one data partition");
    }

    #[test]
    fn every_letter_fix_command_fits_the_schema_path_limit() {
        let mut c = cfg();
        c.disk_size = 10_000_000_000_000;
        c.system_size_mb = Some(100 * 1024);
        c.extra = "DEFGHIJKLM".chars().map(|l| ex(Some(100), l, "Data")).collect();
        assert_eq!(c.extra.len(), max_extra(true));
        let x = generate(&c).unwrap();
        assert_paths_within_limit(&x);
        // 每个新分区在 specialize 与 FirstLogonCommands 中各有一条命令
        assert_eq!(x.matches("Set-Partition -NewDriveLetter").count(), 20);
    }

    #[test]
    fn size_letter_and_fill_validation() {
        let mut c = cfg();
        c.disk_size = 256_000_000_000;
        c.system_size_mb = Some(10 * 1024);
        assert!(generate(&c).is_err(), "too small system partition");
        c.system_size_mb = Some(300 * 1024);
        assert!(generate(&c).is_err(), "bigger than disk");
        c.system_size_mb = Some(240 * 1024);
        c.extra = vec![ex(None, 'D', "x")];
        assert!(generate(&c).is_err(), "no room left for the fill partition");
        c.system_size_mb = Some(100 * 1024);
        c.extra = vec![ex(Some(10), 'C', "x")];
        assert!(generate(&c).is_err(), "C is reserved");
        c.extra = vec![ex(Some(10), 'D', "x"), ex(Some(10), 'D', "y")];
        assert!(generate(&c).is_err(), "duplicate letters");
        c.extra = vec![ex(None, 'D', "x"), ex(Some(10), 'E', "y")];
        assert!(generate(&c).is_err(), "only the last may fill");
        c.extra = vec![ex(Some(200), 'D', "x")];
        assert!(generate(&c).is_err(), "exceeds available space");
        c.extra = vec![ex(Some(100), 'D', "x"), ex(None, 'E', "y")];
        assert!(generate(&c).is_ok());
        c.system_size_mb = None;
        assert!(generate(&c).is_err(), "extra partitions need a bounded system size");
    }
    /// 生成多分区 XML 供手工校验：target/multi.xml
    #[test]
    #[ignore]
    fn write_multi_xml() {
        let mut c = cfg();
        c.disk_size = 1_000_000_000_000;
        c.system_size_mb = Some(200 * 1024);
        c.extra = vec![ex(Some(100), 'D', "软件"), ex(Some(200), 'E', "数据&备份"), ex(None, 'F', "影音")];
        std::fs::write("target/multi.xml", generate(&c).unwrap()).unwrap();
    }
    #[test]
    fn shell_tweaks_generate_first_logon_and_setup_complete() {
        let mut c = cfg();
        let x0 = generate(&c).unwrap();
        assert!(x0.contains("FirstLogonCommands") && x0.contains("清理应答文件缓存与备份"), "always clean Panther/backup copies");
        assert!(x0.contains("rboot-cleanup.cmd"), "cleanup must be started asynchronously");
        let cs = cleanup_script();
        assert!(cs.contains("ping -n 21") && cs.contains("for %%d") && cs.contains(r"rboot\guard.cmd"));
        assert!(!x0.contains("HideFileExt"));
        assert!(setup_complete_block(&c).is_none());
        c.hide_shortcut_arrow = true;
        c.show_ext_hidden = true;
        let x = generate(&c).unwrap();
        assert!(x.contains("<FirstLogonCommands>") && x.contains("HideFileExt") && x.contains("/v Hidden"));
        assert!(x.contains("Shell Icons") && x.contains("taskkill /f /im explorer.exe &amp; del"));
        let b = setup_complete_block(&c).unwrap();
        assert!(b.is_ascii() && b.contains("\r\n"));
        assert!(b.contains("blank.ico,0") && b.contains("reg load HKU\\RBootTmp") && b.contains("%%U"));
        assert!(b.starts_with("rem RBOOT-BEGIN") && b.trim_end().ends_with("rem RBOOT-END"));
    }

    #[test]
    fn setup_complete_merge_is_idempotent_and_preserves_user_script() {
        let mut c = cfg();
        c.hide_shortcut_arrow = true;
        let block = setup_complete_block(&c).unwrap();
        let user = "@echo off\r\necho hello\r\nexit /b 0\r\n";
        let m1 = merge_setup_complete(Some(user), Some(&block)).unwrap();
        assert!(m1.contains("echo hello") && m1.find("RBOOT-BEGIN").unwrap() < m1.find("echo hello").unwrap());
        // 再次合并：不会重复
        let m2 = merge_setup_complete(Some(&m1), Some(&block)).unwrap();
        assert_eq!(m1, m2);
        assert_eq!(m2.matches("RBOOT-BEGIN").count(), 1);
        // 关闭选项：去掉我们的片段，保留用户脚本
        let m3 = merge_setup_complete(Some(&m2), None).unwrap();
        assert!(!m3.contains("RBOOT") && m3.contains("echo hello"));
        // 已有文件只含 RBoot 片段和 @echo off 时，关闭选项保留已有的 @echo off（不擅自删除用户文件）
        assert!(merge_setup_complete(Some(&merge_setup_complete(None, Some(&block)).unwrap()), None).is_some());
        assert!(merge_setup_complete(None, None).is_none());
    }

    #[test]
    fn blank_icon_is_a_valid_transparent_ico() {
        let ico = blank_icon();
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
        let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        assert_eq!(n, 5);
        for i in 0..n {
            let e = 6 + i * 16;
            let size = u32::from_le_bytes(ico[e + 8..e + 12].try_into().unwrap()) as usize;
            let off = u32::from_le_bytes(ico[e + 12..e + 16].try_into().unwrap()) as usize;
            assert!(off + size <= ico.len());
            assert!(ico[off + 40..off + size].iter().all(|b| *b == 0), "frame {i} must be fully transparent");
            assert_eq!(u32::from_le_bytes(ico[off..off + 4].try_into().unwrap()), 40);
        }
    }
    /// 输出 SetupComplete 片段供手工验证：target/sc_block.cmd
    #[test]
    #[ignore]
    fn write_sc_block() {
        let mut c = cfg();
        c.show_ext_hidden = true;
        std::fs::write("target/sc_block.cmd", merge_setup_complete(None, setup_complete_block(&c).as_deref()).unwrap()).unwrap();
    }
    #[test]
    #[ignore]
    fn write_blank_ico() {
        std::fs::write("target/blank.ico", blank_icon()).unwrap();
    }

    #[test]
    fn ui_language_follows_the_image() {
        let mut c = cfg();
        c.ui_language = "zh-CN".into();
        c.image_language = Some("en-US".into());
        let x = generate(&c).unwrap();
        // 界面语言取镜像语言；区域 / 输入法保留用户选择
        assert!(x.contains("<UILanguage>en-US</UILanguage>") && !x.contains("<UILanguage>zh-CN</UILanguage>"));
        assert!(x.contains("<UserLocale>zh-CN</UserLocale>") && x.contains("<InputLocale>0804:00000804</InputLocale>"));
        c.image_language = None;
        // 镜像语言未知时不写界面语言（让 Setup 用映像默认语言），而不是猜一个可能不存在的
        assert!(!generate(&c).unwrap().contains("<UILanguage>"));
    }
    #[test]
    fn escapes_user_input() {
        let mut c = cfg();
        c.password = "a&b<c>\"d'".into();
        let x = generate(&c).unwrap();
        assert!(x.contains("a&amp;b&lt;c&gt;&quot;d&apos;"));
        assert!(!x.contains("a&b"));
        assert!(x.contains("<AutoLogon>"));
        // 空密码不生成 AutoLogon（Windows 自动登录不支持空密码）
        let mut c2 = cfg();
        c2.password.clear();
        let x2 = generate(&c2).unwrap();
        assert!(!x2.contains("<AutoLogon>"));
        assert!(x2.contains("清理应答文件缓存与备份"));
    }

    #[test]
    fn rejects_bad_names_and_empty_disk_id() {
        let mut c = cfg();
        c.user_name = "ad/min".into();
        assert!(generate(&c).is_err());
        c.user_name = "Administrator".into();
        assert!(generate(&c).is_err());
        let mut c = cfg();
        c.disk_id.clear();
        assert!(generate(&c).is_err());
    }

    #[test]
    fn guard_script_embeds_identity_and_fails_safe() {
        let s = guard_script(&cfg());
        assert!(s.contains("set RB_NO=0"));
        assert!(s.contains("{5E1B2C3D-0000-4444-8888-ABCDEF012345}"));
        assert!(s.contains("goto :bad"));
        assert!(s.contains("wpeutil shutdown"));
        assert!(s.contains("armed.flag") && s.contains("fired.flag") && s.contains("PEFirmwareType"));
        assert!(s.contains("commit.flag"), "guard must require the commit token written at shutdown");
        assert!(s.contains("wpeutil UpdateBootInfo"), "PEFirmwareType needs UpdateBootInfo first");
        assert!(!s.to_ascii_lowercase().contains("findstr"), "findstr.exe does not exist in the Setup WinPE");
        assert!(s.contains("guard.log"), "guard must leave a log on the USB");
        assert!(s.contains("set RB_FW=2"), "uefi layout expects PE firmware type 2");
        assert!(s.contains(":hold") && s.contains("goto :hold"), "must block after reboot command");
        let mut c2 = cfg();
        c2.pe_hold = false;
        assert!(!guard_script(&c2).contains(":hold"));
        assert!(s.is_ascii() && s.contains("\r\n"));
        // 找不到守卫脚本时同样重启
        assert!(guard_launcher("wpeutil shutdown").contains("else (wpeutil shutdown & ping -n 10"));
        assert!(token_check_command().contains("fired.flag") && token_check_command().contains("halt.cmd"));
    }
}
