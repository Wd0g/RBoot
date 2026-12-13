//! 通过 Windows 自带的 virtdisk API 只读挂载 ISO（无需任何第三方程序），
//! 这样 UDF / ISO9660 / Joliet 的解析全部交给系统驱动，兼容所有官方 Windows 镜像。

use std::mem::zeroed;
use std::path::Path;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::Storage::Vhd::{
    ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY, ATTACH_VIRTUAL_DISK_PARAMETERS, AttachVirtualDisk, DetachVirtualDisk,
    GetVirtualDiskPhysicalPath, OPEN_VIRTUAL_DISK_FLAG_NONE, OPEN_VIRTUAL_DISK_PARAMETERS, OpenVirtualDisk,
    VIRTUAL_DISK_ACCESS_ATTACH_RO, VIRTUAL_DISK_ACCESS_GET_INFO, VIRTUAL_STORAGE_TYPE,
    VIRTUAL_STORAGE_TYPE_DEVICE_ISO, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};
use windows_sys::Win32::System::Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER};

use crate::winutil::{Handle, Result, from_wide, wide};

const DRIVE_CDROM: u32 = 5;

pub struct MountedIso {
    handle: HANDLE,
    /// 如 `F:\`
    pub root: String,
}

unsafe impl Send for MountedIso {}

impl Drop for MountedIso {
    fn drop(&mut self) {
        unsafe {
            DetachVirtualDisk(self.handle, 0, 0);
            CloseHandle(self.handle);
        }
    }
}

fn device_number(path: &str) -> Option<(u32, u32)> {
    let h = Handle::open_query(path).ok()?;
    let mut n: STORAGE_DEVICE_NUMBER = unsafe { zeroed() };
    h.ioctl_out(IOCTL_STORAGE_GET_DEVICE_NUMBER, &mut n).ok()?;
    Some((n.DeviceType, n.DeviceNumber))
}

pub fn mount(iso: &Path) -> Result<MountedIso> {
    let path = wide(&iso.to_string_lossy());
    let mut vst: VIRTUAL_STORAGE_TYPE = unsafe { zeroed() };
    vst.DeviceId = VIRTUAL_STORAGE_TYPE_DEVICE_ISO;
    vst.VendorId = VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT;

    let mut open_params: OPEN_VIRTUAL_DISK_PARAMETERS = unsafe { zeroed() };
    open_params.Version = 1; // OPEN_VIRTUAL_DISK_VERSION_1
    open_params.Anonymous.Version1.RWDepth = 1; // OPEN_VIRTUAL_DISK_RW_DEPTH_DEFAULT

    let mut handle: HANDLE = std::ptr::null_mut();
    let rc = unsafe {
        OpenVirtualDisk(
            &vst,
            path.as_ptr(),
            VIRTUAL_DISK_ACCESS_ATTACH_RO | VIRTUAL_DISK_ACCESS_GET_INFO,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            &open_params,
            &mut handle,
        )
    };
    if rc != 0 {
        return Err(format!("无法打开 ISO 镜像（错误码 {rc}），请确认文件有效且未被占用"));
    }

    let mut attach: ATTACH_VIRTUAL_DISK_PARAMETERS = unsafe { zeroed() };
    attach.Version = 1;
    let rc = unsafe {
        AttachVirtualDisk(handle, std::ptr::null_mut(), ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY, 0, &attach, std::ptr::null())
    };
    if rc != 0 {
        unsafe { CloseHandle(handle) };
        return Err(format!("无法挂载 ISO 镜像（错误码 {rc}）"));
    }
    let mounted = MountedIso { handle, root: String::new() };

    // 取得 \\.\CDROMn 并匹配到盘符
    let mut buf = [0u16; 260];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe { GetVirtualDiskPhysicalPath(handle, &mut size, buf.as_mut_ptr()) };
    if rc != 0 {
        return Err(format!("无法获取镜像设备路径（错误码 {rc}）"));
    }
    let phys = from_wide(&buf);
    let target = device_number(&phys).ok_or("无法识别已挂载的镜像设备")?;

    let begin = Instant::now();
    loop {
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let w = wide(&root);
            if unsafe { GetDriveTypeW(w.as_ptr()) } != DRIVE_CDROM {
                continue;
            }
            if device_number(&format!(r"\\.\{letter}:")) == Some(target) {
                // 确认卷已就绪（可读取根目录）
                if std::fs::read_dir(&root).is_ok() {
                    let mut m = mounted;
                    m.root = root;
                    return Ok(m);
                }
            }
        }
        if begin.elapsed() > Duration::from_secs(30) {
            return Err("镜像已挂载，但等待系统分配盘符超时".into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
