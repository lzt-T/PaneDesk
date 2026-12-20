#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_state;
mod fence_events;
mod fence_window;
mod renderer;
mod renderer_draw;
mod tray;

use app_state::AppState;
use panedesk_core::storage::create_default_config;
use panedesk_win32::backdrop::has_composition_attribute_api;
use panedesk_win32::desktop_layer::find_desktop_owner;
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::{desktop_folder_path, extract_file_icon, list_folder_entries};
use panedesk_win32::{enable_per_monitor_dpi, init_com_sta};
use fence_window::{create_fence_window, register_fence_class};
use renderer::GraphicsContext;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use tray::create_tray_host;
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-check") {
        let code = run_self_check();
        std::process::exit(code);
    }

    let dpi_ok = enable_per_monitor_dpi();
    let _com = init_com_sta();
    let _ = dpi_ok;

    // 单实例互斥锁，防止用户重复双击启动多个托盘实例
    let _mutex = unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\PaneDeskSingleInstanceMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        handle
    };

    let Ok(hmodule) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let hinstance = hmodule.into();
    let Ok(gfx) = GraphicsContext::new() else {
        return;
    };

    register_fence_class(hinstance);
    let app = Rc::new(RefCell::new(AppState::new(gfx)));
    let Some(_tray) = create_tray_host(hinstance, app) else {
        return;
    };

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 无阻塞自检模式：验证 Win11 桌面挂载、持久亚克力 API、Shell 图标提取、Direct2D 首帧渲染及内存占用。
fn run_self_check() -> i32 {
    let dpi_ok = enable_per_monitor_dpi();
    let _com = init_com_sta();
    println!("[self-check] PerMonitorV2 DPI: {dpi_ok}");

    let monitors = enumerate_monitors();
    let work_area = primary_work_area();
    println!(
        "[self-check] Monitors: {} | Primary work area: {}x{} @ ({},{})",
        monitors.len(),
        work_area.width,
        work_area.height,
        work_area.x,
        work_area.y
    );

    let owner = find_desktop_owner();
    println!("[self-check] Desktop owner HWND: {:?}", owner.map(|h| h.0));
    if owner.is_none() {
        eprintln!("[self-check] ERROR: 未能探测到 Progman/WorkerW 桌面宿主句柄");
        return 1;
    }

    let comp_api = has_composition_attribute_api();
    println!("[self-check] SetWindowCompositionAttribute available: {comp_api}");

    let Some(desktop) = desktop_folder_path() else {
        eprintln!("[self-check] ERROR: 未能获取用户桌面目录");
        return 1;
    };
    let entries = list_folder_entries(&desktop);
    println!("[self-check] Desktop path: {desktop} | Entries: {}", entries.len());

    let mut icon_ok = false;
    if let Some(first) = entries.first() {
        if let Some(icon) = extract_file_icon(&first.full_path, 48) {
            let non_zero = icon.bgra_premultiplied.iter().any(|&b| b != 0);
            println!(
                "[self-check] Extracted icon for '{}': {}x{}, non_zero={non_zero}",
                first.display_name, icon.width, icon.height
            );
            icon_ok = non_zero;
        }
    } else if let Some(icon) = extract_file_icon(&desktop, 48) {
        let non_zero = icon.bgra_premultiplied.iter().any(|&b| b != 0);
        println!(
            "[self-check] Extracted desktop folder icon: {}x{}, non_zero={non_zero}",
            icon.width, icon.height
        );
        icon_ok = non_zero;
    }
    if !icon_ok {
        eprintln!("[self-check] ERROR: 图标提取失败或返回空像素");
        return 1;
    }

    let Ok(gfx) = GraphicsContext::new() else {
        eprintln!("[self-check] ERROR: Direct2D/DirectWrite 工厂创建失败");
        return 1;
    };
    let Ok(hmodule) = (unsafe { GetModuleHandleW(None) }) else {
        eprintln!("[self-check] ERROR: 获取模块句柄失败");
        return 1;
    };
    let hinstance = hmodule.into();
    register_fence_class(hinstance);

    let dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);
    let default_cfg = create_default_config(&desktop, work_area, dpi);
    let app = Rc::new(RefCell::new(AppState::new(gfx)));
    let Some(test_win) = create_fence_window(hinstance, app, &default_cfg.fences[0], false) else {
        eprintln!("[self-check] ERROR: 创建隐藏测试盒子窗口失败");
        return 1;
    };

    test_win.borrow_mut().paint();
    // 轮询短暂时间验证后台 STA 图标线程能成功回传并上传纹理
    let mut loaded = 0usize;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let mut win = test_win.borrow_mut();
        if win.consume_ready_icons() {
            win.paint();
            loaded += 1;
            break;
        }
    }
    let mem_mb = current_working_set_mb();
    println!(
        "[self-check] Direct2D first frame & async icon batch={loaded} rendered | Working set: {mem_mb:.2} MB"
    );
    test_win.borrow().destroy();
    0
}

fn current_working_set_mb() -> f64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            return pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
        }
    }
    0.0
}
