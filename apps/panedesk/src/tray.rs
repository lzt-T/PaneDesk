use crate::app_state::AppState;
use crate::fence_window::FenceWindow;
use panedesk_core::model::{FenceConfig, FenceRect};
use panedesk_win32::desktop_layer::{attach_to_desktop, taskbar_created_message};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::desktop_folder_path;
use panedesk_win32::shell_ops::pick_folder_dialog;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    GetWindowLongPtrW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TrackPopupMenuEx, GWLP_USERDATA,
    HWND_MESSAGE, IDI_APPLICATION, MF_STRING, SW_HIDE, SW_SHOWNA, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_APP, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSEXW,
};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_COMMAND: u32 = WM_APP + 2;
pub const WM_APP_REMOVE_FENCE: u32 = WM_APP + 3;

pub const CMD_TOGGLE_ALL: usize = 1001;
pub const CMD_NEW_FOLDER_FENCE: usize = 1002;
pub const CMD_NEW_DESKTOP_FENCE: usize = 1003;
pub const CMD_REFRESH_ALL: usize = 1004;
pub const CMD_EXIT: usize = 1005;

const TRAY_CLASS_NAME: PCWSTR = w!("PaneDeskTrayHostClass");

/// 系统托盘及应用级消息宿主状态。
pub struct TrayHost {
    pub hwnd: HWND,
    hinstance: HINSTANCE,
    taskbar_created_msg: u32,
    app: Rc<RefCell<AppState>>,
    fences: Vec<Rc<RefCell<FenceWindow>>>,
}

/// 创建隐藏宿主窗口与系统托盘图标，并拉起所有持久化盒子窗口。
pub fn create_tray_host(
    hinstance: HINSTANCE,
    app: Rc<RefCell<AppState>>,
) -> Option<Rc<RefCell<TrayHost>>> {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance,
        lpszClassName: TRAY_CLASS_NAME,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            TRAY_CLASS_NAME,
            w!("PaneDeskHost"),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    app.borrow_mut().set_host_hwnd(hwnd);

    let host = Rc::new(RefCell::new(TrayHost {
        hwnd,
        hinstance,
        taskbar_created_msg: taskbar_created_message(),
        app,
        fences: Vec::new(),
    }));

    let raw = Rc::into_raw(host.clone()) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw);
    }

    add_tray_icon(hwnd);
    host.borrow_mut().spawn_all_fences();
    Some(host)
}

impl TrayHost {
    /// 按当前配置创建全部盒子窗口。
    pub fn spawn_all_fences(&mut self) {
        let (configs, hidden) = {
            let app = self.app.borrow();
            (app.config.fences.clone(), app.config.hidden_all)
        };
        for cfg in &configs {
            if let Some(win) = crate::fence_window::create_fence_window(
                self.hinstance,
                self.app.clone(),
                cfg,
                !hidden,
            ) {
                self.fences.push(win);
            }
        }
    }

    /// 切换所有盒子的显示/隐藏状态。
    pub fn toggle_all(&self) {
        let hidden = self.app.borrow_mut().toggle_hidden_all();
        let cmd = if hidden { SW_HIDE } else { SW_SHOWNA };
        for fence in &self.fences {
            unsafe {
                let _ = ShowWindow(fence.borrow().hwnd, cmd);
            }
        }
    }

    /// 刷新所有盒子中的文件条目。
    pub fn refresh_all(&self) {
        for fence in &self.fences {
            fence.borrow_mut().refresh_entries();
        }
    }

    /// 通过原生对话框选择目录并创建新的文件夹映射盒（先释放借用避免模态消息循环重入）。
    pub fn add_folder_fence(host_ref: &RefCell<Self>) {
        let hwnd = match host_ref.try_borrow() {
            Ok(host) => host.hwnd,
            Err(_) => return,
        };
        let Some(folder) = pick_folder_dialog(hwnd) else {
            return;
        };
        let title = std::path::Path::new(&folder)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "文件夹".to_string());
        if let Ok(mut host) = host_ref.try_borrow_mut() {
            host.add_fence_with_path(title, folder);
        }
    }

    /// 快速新建一个指向当前用户桌面的盒子。
    pub fn add_desktop_fence(&mut self) {
        let Some(folder) = desktop_folder_path() else {
            return;
        };
        self.add_fence_with_path("桌面".to_string(), folder);
    }

    fn add_fence_with_path(&mut self, title: String, folder_path: String) {
        let work = primary_work_area();
        let offset = (self.fences.len() as i32) * 28;
        let rect = FenceRect::new(
            (work.x + 80 + offset).min(work.right() - 360),
            (work.y + 80 + offset).min(work.bottom() - 420),
            360,
            420,
        );
        let id = format!(
            "fence-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(1)
        );
        let cfg = FenceConfig {
            id,
            title,
            folder_path,
            rect,
            collapsed: false,
            opacity: 140,
        };
        let hidden = self.app.borrow().config.hidden_all;
        self.app.borrow_mut().add_fence_config(cfg.clone());
        if let Some(win) =
            crate::fence_window::create_fence_window(self.hinstance, self.app.clone(), &cfg, !hidden)
        {
            self.fences.push(win);
        }
    }

    /// 根据 ID 移除并销毁指定盒子。
    pub fn remove_fence(&mut self, id: &str) {
        if let Some(pos) = self.fences.iter().position(|f| f.borrow().id == id) {
            let win = self.fences.remove(pos);
            win.borrow().destroy();
            self.app.borrow_mut().remove_fence_config(id);
        }
    }

    /// 处理显示器拓扑变化并恢复对应的布局快照。
    fn handle_display_change(&self) {
        let monitors = enumerate_monitors();
        let restored = self.app.borrow_mut().on_displays_changed(&monitors);
        if restored {
            let configs = self.app.borrow().config.fences.clone();
            for cfg in configs {
                if let Some(win) = self.fences.iter().find(|w| w.borrow().id == cfg.id) {
                    crate::fence_window::apply_layout(win, cfg.rect, cfg.collapsed);
                }
            }
        }
    }

    /// `explorer.exe` 重启后重建托盘图标并重新将盒子挂载至新桌面。
    fn handle_taskbar_created(&self) {
        add_tray_icon(self.hwnd);
        for fence in &self.fences {
            let _ = attach_to_desktop(fence.borrow().hwnd);
        }
    }

    /// 关闭所有窗口并清理托盘图标。
    pub fn shutdown(&mut self) {
        for fence in self.fences.drain(..) {
            fence.borrow().destroy();
        }
        remove_tray_icon(self.hwnd);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<TrayHost>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let host_ref = &*ptr;
    let taskbar_msg = host_ref
        .try_borrow()
        .map(|h| h.taskbar_created_msg)
        .unwrap_or(0);

    if taskbar_msg != 0 && msg == taskbar_msg {
        if let Ok(host) = host_ref.try_borrow() {
            host.handle_taskbar_created();
        }
        return LRESULT(0);
    }

    match msg {
        WM_APP_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => {
                    if let Ok(host) = host_ref.try_borrow() {
                        host.toggle_all();
                    }
                }
                WM_RBUTTONUP => show_tray_menu(hwnd, host_ref),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_COMMAND => {
            execute_command(wparam.0, host_ref);
            LRESULT(0)
        }
        WM_APP_REMOVE_FENCE => {
            let id_box = Box::from_raw(lparam.0 as *mut String);
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.remove_fence(&id_box);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            if let Ok(host) = host_ref.try_borrow() {
                host.handle_display_change();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_tray_menu(hwnd: HWND, host_ref: &RefCell<TrayHost>) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let hidden = host_ref.borrow().app.borrow().config.hidden_all;
    let toggle_label = if hidden {
        w!("显示所有盒子")
    } else {
        w!("隐藏所有盒子")
    };
    let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_ALL, toggle_label);
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER_FENCE, w!("新建文件夹盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_DESKTOP_FENCE, w!("新建桌面盒子"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_REFRESH_ALL, w!("刷新全部"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("退出"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenuEx(
        menu,
        (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
        pt.x,
        pt.y,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    let _ = PostMessageW(hwnd, 0, WPARAM(0), LPARAM(0));
    execute_command(cmd.0 as usize, host_ref);
}

fn execute_command(cmd: usize, host_ref: &RefCell<TrayHost>) {
    match cmd {
        CMD_TOGGLE_ALL => {
            if let Ok(host) = host_ref.try_borrow() {
                host.toggle_all();
            }
        }
        CMD_NEW_FOLDER_FENCE => TrayHost::add_folder_fence(host_ref),
        CMD_NEW_DESKTOP_FENCE => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.add_desktop_fence();
            }
        }
        CMD_REFRESH_ALL => {
            if let Ok(host) = host_ref.try_borrow() {
                host.refresh_all();
            }
        }
        CMD_EXIT => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.shutdown();
            }
            unsafe {
                PostQuitMessage(0);
            }
        }
        _ => {}
    }
}

fn add_tray_icon(hwnd: HWND) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() },
        ..Default::default()
    };
    let tip = "PaneDesk 桌面整理";
    for (i, ch) in tip.encode_utf16().take(data.szTip.len() - 1).enumerate() {
        data.szTip[i] = ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}
