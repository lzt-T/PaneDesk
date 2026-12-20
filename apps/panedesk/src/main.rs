#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_state;
mod drag_overlay;
mod drag_overlay_draw;
mod drag_session;
mod fence_events;
mod fence_hover;
mod fence_input;
mod fence_menu;
mod fence_window;
mod rename_dialog;
mod renderer;
mod renderer_draw;
mod tray;
mod tray_wnd;
mod update_dialog;
mod update_dialog_draw;
mod update_dialog_layout;
mod updater;

use app_state::AppState;
use panedesk_core::grouping::partition_desktop_entries;
use panedesk_core::storage::create_default_config;
use panedesk_win32::backdrop::{enable_system_menu_theme, has_composition_attribute_api};
use panedesk_win32::desktop_layer::{
    find_desktop_listview, find_desktop_owner, install_console_ctrl_handler,
    is_native_desktop_icons_visible, set_native_desktop_icons_visible,
    uninstall_console_ctrl_handler,
};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::{
    desktop_folder_path, extract_file_icon, list_merged_desktop_entries, public_desktop_folder_path,
};
use panedesk_win32::{enable_per_monitor_dpi, init_com_sta};
use fence_window::{create_fence_window, register_fence_class};
use renderer::GraphicsContext;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::rc::Rc;
use tray::create_tray_host;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--restore-desktop") {
        let ok = set_native_desktop_icons_visible(true);
        println!("[restore-desktop] Restored native desktop icons: {ok}");
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--self-check") {
        std::process::exit(run_self_check());
    }

    // 发生未预期 panic 时立即尝试恢复 Windows 原生桌面图标，防止用户桌面变空
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = set_native_desktop_icons_visible(true);
        default_hook(info);
    }));

    let _ = enable_per_monitor_dpi();
    let _com = init_com_sta();
    let _ = enable_system_menu_theme();
    cleanup_stale_old_exe();

    // 单实例互斥锁：升级重启（--relaunch）时最多等待 5 秒以便旧实例完成桌面恢复并释放句柄
    let relaunch = args.iter().any(|a| a == "--relaunch");
    let Some(_mutex) = acquire_single_instance_mutex(relaunch) else {
        return;
    };

    let Ok(hmodule) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let hinstance = hmodule.into();
    let Ok(gfx) = GraphicsContext::new() else {
        return;
    };

    register_fence_class(hinstance);
    drag_overlay::register_drag_overlay_class(hinstance);
    update_dialog::register_update_dialog_class(hinstance);
    let app = Rc::new(RefCell::new(AppState::new(gfx)));
    let Some(tray) = create_tray_host(hinstance, app) else {
        return;
    };
    let _ = install_console_ctrl_handler(tray.borrow().hwnd);

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    uninstall_console_ctrl_handler();
}

/// 清理便携版原地更新留下的旧版本备份文件 `<exe>.old`。
fn cleanup_stale_old_exe() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// 获取单实例互斥锁；`wait_for_exit` 为真时最多重试 5 秒等待旧实例退出。
fn acquire_single_instance_mutex(wait_for_exit: bool) -> Option<HANDLE> {
    let attempts = if wait_for_exit { 50 } else { 1 };
    for i in 0..attempts {
        let Ok(handle) =
            (unsafe { CreateMutexW(None, false, w!("Local\\PaneDeskSingleInstanceMutex")) })
        else {
            return None;
        };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return Some(handle);
        }
        unsafe {
            let _ = CloseHandle(handle);
        }
        if i + 1 < attempts {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    None
}

/// 只读自检模式：验证桌面句柄、公共桌面合并、3 盒智能分组、异步图标提取与首帧渲染（不隐藏原桌面）。
fn run_self_check() -> i32 {
    let dpi_ok = enable_per_monitor_dpi();
    let _com = init_com_sta();
    let menu_theme_ok = enable_system_menu_theme();
    println!("[self-check] PerMonitorV2 DPI: {dpi_ok}");
    println!("[self-check] System menu dark theme API: {menu_theme_ok}");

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
    let listview = find_desktop_listview();
    let lv_visible = is_native_desktop_icons_visible();
    println!(
        "[self-check] Desktop owner: {:?} | ListView: {:?} | ListView visible: {:?}",
        owner.map(|h| h.0),
        listview.map(|h| h.0),
        lv_visible
    );
    if owner.is_none() || listview.is_none() {
        eprintln!("[self-check] ERROR: 未能探测到完整的桌面宿主或 SysListView32 句柄");
        return 1;
    }

    let comp_api = has_composition_attribute_api();
    println!("[self-check] SetWindowCompositionAttribute available: {comp_api}");

    let user_desktop = desktop_folder_path().unwrap_or_default();
    let public_desktop = public_desktop_folder_path().unwrap_or_default();
    let entries = list_merged_desktop_entries();
    println!(
        "[self-check] User desktop: {user_desktop} | Public desktop: {public_desktop} | Merged entries: {}",
        entries.len()
    );

    let dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);
    let default_cfg = create_default_config(work_area, dpi);
    let buckets = partition_desktop_entries(&entries, &default_cfg.fences, &BTreeMap::new());
    let summary: Vec<String> = default_cfg
        .fences
        .iter()
        .map(|f| format!("{}={}", f.title, buckets.get(&f.id).map(Vec::len).unwrap_or(0)))
        .collect();
    let grouped_total: usize = buckets.values().map(Vec::len).sum();
    println!("[self-check] Smart groups: {} | Total={grouped_total}", summary.join(", "));
    if grouped_total != entries.len() {
        eprintln!("[self-check] ERROR: 分组数量与桌面条目总数不一致");
        return 1;
    }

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
    } else if !user_desktop.is_empty() {
        icon_ok = extract_file_icon(&user_desktop, 48)
            .map(|i| i.bgra_premultiplied.iter().any(|&b| b != 0))
            .unwrap_or(false);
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
    drag_overlay::register_drag_overlay_class(hinstance);
    update_dialog::register_update_dialog_class(hinstance);

    let app = Rc::new(RefCell::new(AppState::new(gfx)));
    let Some(test_win) = create_fence_window(hinstance, app, &default_cfg.fences[0], false) else {
        eprintln!("[self-check] ERROR: 创建隐藏测试盒子窗口失败");
        return 1;
    };

    test_win.borrow_mut().paint();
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
