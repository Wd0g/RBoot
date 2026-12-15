#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod disk;
mod diskinfo;
mod download;
mod fat32;
mod fmt;
mod formatter;
mod iso;
mod logging;
mod pipeline;
mod reboot;
mod theme;
mod unattend;
mod usb;
mod widgets;
mod wim;
mod winutil;
mod writer;

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};

fn main() {
    logging::install_panic_hook();
    winutil::disable_critical_error_dialogs();
    // 发布版双击即用：自动请求管理员权限（开发时可设 RBOOT_NO_ELEVATE=1 跳过）。
    if !cfg!(debug_assertions)
        && std::env::var_os("RBOOT_NO_ELEVATE").is_none()
        && !winutil::is_elevated()
        && winutil::relaunch_as_admin()
    {
        return;
    }
    // 单实例锁：防止两个实例互相清理 BootNext、覆盖启动项或争用同一个写入令牌。
    // 锁 Handle 必须活到进程退出，放在 main 的作用域里。
    let _single_instance = match winutil::acquire_single_instance() {
        Ok(h) => h,
        Err(e) => {
            logging::fatal_message(&e);
            return;
        }
    };
    // 清理上次遗留的一次性启动项（需要管理员权限；失败静默）
    if winutil::is_elevated() {
        std::thread::spawn(|| {
            if let Some(msg) = reboot::cleanup_stale() {
                logging::note(&msg);
            }
        });
    }
    Application::with_platform(gpui_platform::current_platform(false))
        .with_assets(gpuikit::assets())
        .run(|cx: &mut App| {
            gpuikit::init(cx);
            theme::install(cx);
            // 固定在屏幕左上附近，避免多显示器/缩放下居中计算偏出屏幕。
            let bounds = Bounds::new(point(px(80.), px(40.)), size(px(1000.), px(700.)));
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // 使用原生标题栏（含拖动 / 最小化 / 最大化 / 关闭），
                    // 不再自绘标题栏，也不再在窗口内重复功能列表。
                    titlebar: Some(TitlebarOptions {
                        title: Some("RBoot — Windows 装机工具".into()),
                        appears_transparent: false,
                        ..Default::default()
                    }),
                    window_min_size: Some(size(px(880.), px(600.))),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_window_title("RBoot — Windows 装机工具");
                    let view = cx.new(app::RBoot::new);
                    // 任务进行中（写盘 / 格式化 / 重启倒计时）禁止关闭窗口，避免写到一半被杀死留下半成品
                    let guard = view.clone();
                    window.on_window_should_close(cx, move |_w, cx| guard.update(cx, |app, cx| app.try_close(cx)));
                    view
                },
            );
            if let Err(e) = opened {
                logging::fatal_message(&format!("无法创建窗口：{e}\n\n可能是显卡驱动或远程桌面环境不支持 Direct3D 11。"));
                cx.quit();
                return;
            }
            cx.activate(true);
        });
}
