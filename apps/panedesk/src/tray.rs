use crate::app_state::{AppState, DropItemPayload};
use crate::fence_window::{apply_layout, create_fence_window, FenceKindExt, FenceWindow};
use crate::rename_dialog::prompt_rename;
use crate::tray_wnd::tray_wnd_proc;
use panedesk_core::model::{AutoGroupRule, FenceConfig, FenceKind, FenceRect};
use panedesk_win32::desktop_layer::{
    attach_to_desktop, taskbar_created_message, NativeDesktopGuard,
};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::desktop_folder_path;
use panedesk_win32::shell_ops::{pick_folder_dialog, transfer_single_item};
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DestroyMenu, GetCursorPos, LoadIconW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW,
    ShowWindow, TrackPopupMenuEx, GWLP_USERDATA, HWND_MESSAGE, IDI_APPLICATION, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SW_HIDE, SW_SHOWNA, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_APP, WNDCLASSEXW,
};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_COMMAND: u32 = WM_APP + 2;
pub const WM_APP_REMOVE_FENCE: u32 = WM_APP + 3;
pub const WM_APP_RENAME_FENCE: u32 = WM_APP + 4;
pub const WM_APP_REFRESH_ALL: u32 = WM_APP + 5;
pub const WM_APP_DROP_ITEM: u32 = WM_APP + 6;

pub const CMD_TOGGLE_ALL: usize = 1001;
pub const CMD_TOGGLE_HOST_DESKTOP: usize = 1002;
pub const CMD_NEW_DESKTOP_FENCE: usize = 1003;
pub const CMD_NEW_FOLDER_FENCE: usize = 1004;
pub const CMD_RESET_SMART_GROUPS: usize = 1005;
pub const CMD_REFRESH_ALL: usize = 1006;
pub const CMD_EXIT: usize = 1007;

const TRAY_CLASS_NAME: PCWSTR = w!("PaneDeskTrayHostClass");

/// 系统托盘、原生桌面托管守卫及应用级消息宿主状态。
pub struct TrayHost {
    pub hwnd: HWND,
    hinstance: HINSTANCE,
    pub(crate) taskbar_created_msg: u32,
    desktop_guard: NativeDesktopGuard,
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
        desktop_guard: NativeDesktopGuard::new(),
        app,
        fences: Vec::new(),
    }));

    let raw = Rc::into_raw(host.clone()) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw);
    }

    add_tray_icon(hwnd);
    {
        let mut h = host.borrow_mut();
        h.spawn_all_fences();
        let should_host = h.app.borrow().config.host_native_desktop;
        h.desktop_guard.set_hidden(should_host);
    }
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
            if let Some(win) =
                create_fence_window(self.hinstance, self.app.clone(), cfg, !hidden)
            {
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

    /// 切换是否隐藏 Windows 原生桌面图标并由 PaneDesk 托管展示。
    pub fn toggle_host_native_desktop(&mut self) {
        let next = !self.app.borrow().config.host_native_desktop;
        self.app.borrow_mut().set_host_native_desktop(next);
        self.desktop_guard.set_hidden(next);
    }

    /// 恢复 Windows 原生桌面图标可见。
    pub(crate) fn restore_native_desktop(&mut self) {
        self.desktop_guard.restore();
    }

    /// 重新枚举桌面合并条目并刷新全部盒子。
    pub fn refresh_all(&self) {
        self.app.borrow_mut().reload_desktop_cache();
        for fence in &self.fences {
            if let Ok(mut win) = fence.try_borrow_mut() {
                win.refresh_entries();
            }
        }
    }

    /// 通过原生对话框选择目录并创建新的文件夹映射盒（先释放借用防止模态重入）。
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
            host.add_fence(title, FenceKind::FolderPortal { folder_path: folder });
        }
    }

    /// 快速新建一个仅接收手动拖入条目的桌面分组盒。
    pub fn add_desktop_group_fence(&mut self) {
        let index = self
            .fences
            .iter()
            .filter(|f| f.borrow().kind.is_desktop_group())
            .count()
            + 1;
        self.add_fence(
            format!("分组 {index}"),
            FenceKind::DesktopGroup {
                rule: AutoGroupRule::ManualOnly,
            },
        );
    }

    fn add_fence(&mut self, title: String, kind: FenceKind) {
        let work = primary_work_area();
        let offset = (self.fences.len() as i32) * 28;
        let rect = FenceRect::new(
            (work.x + 80 + offset).min(work.right() - 340),
            (work.y + 80 + offset).min(work.bottom() - 400),
            340,
            400,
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
            kind,
            rect,
            collapsed: false,
            opacity: 140,
        };
        let hidden = self.app.borrow().config.hidden_all;
        self.app.borrow_mut().add_fence_config(cfg.clone());
        if let Some(win) = create_fence_window(self.hinstance, self.app.clone(), &cfg, !hidden) {
            self.fences.push(win);
        }
    }

    /// 重命名指定盒子（弹出轻量模态输入框前先释放借用）。
    pub fn rename_fence_dialog(host_ref: &RefCell<Self>, id: &str) {
        let ctx = host_ref.try_borrow().ok().and_then(|host| {
            let win = host.fences.iter().find(|f| f.borrow().id == id)?;
            let f = win.borrow();
            Some((host.hinstance, f.hwnd, f.title.clone()))
        });
        let Some((hinstance, owner, current_title)) = ctx else {
            return;
        };
        let Some(new_title) = prompt_rename(hinstance, owner, &current_title) else {
            return;
        };
        if let Ok(host) = host_ref.try_borrow() {
            host.app.borrow_mut().rename_fence(id, &new_title);
            if let Some(win) = host.fences.iter().find(|f| f.borrow().id == id) {
                if let Ok(mut f) = win.try_borrow_mut() {
                    f.title = new_title;
                    crate::fence_window::request_repaint(f.hwnd);
                }
            }
        }
    }

    /// 处理跨盒拖放：桌面分组之间仅改虚拟归类，拖向文件夹映射盒则执行真实文件移动。
    pub fn handle_drop_item(&self, payload: DropItemPayload) {
        let target = self
            .fences
            .iter()
            .find(|f| f.borrow().hwnd == payload.target_hwnd)
            .cloned();
        let Some(target_win) = target else {
            return;
        };
        let (target_id, target_kind, target_hwnd) = {
            let f = target_win.borrow();
            (f.id.clone(), f.kind.clone(), f.hwnd)
        };
        if target_id == payload.source_fence_id {
            return;
        }

        match target_kind {
            FenceKind::DesktopGroup { .. } => {
                let source_is_group = self
                    .fences
                    .iter()
                    .find(|f| f.borrow().id == payload.source_fence_id)
                    .map(|f| f.borrow().kind.is_desktop_group())
                    .unwrap_or(false);
                if source_is_group {
                    self.app
                        .borrow_mut()
                        .assign_desktop_item(&payload.item_path, &target_id);
                } else if let Some(desktop_dir) = desktop_folder_path() {
                    if let Some(dest) =
                        transfer_single_item(target_hwnd, &payload.item_path, &desktop_dir, false)
                    {
                        self.app.borrow_mut().assign_desktop_item(&dest, &target_id);
                    }
                }
                self.refresh_all();
            }
            FenceKind::FolderPortal { folder_path } => {
                let _ = transfer_single_item(target_hwnd, &payload.item_path, &folder_path, false);
                self.refresh_all();
            }
        }
    }

    /// 一键重置桌面分组为默认 3 盒智能布局（保留文件夹映射盒）。
    pub fn reset_smart_groups(&mut self) {
        let monitors = enumerate_monitors();
        let work_area = primary_work_area();
        let dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);

        for fence in self.fences.drain(..) {
            fence.borrow().destroy();
        }
        self.app.borrow_mut().reset_smart_groups(work_area, dpi);
        self.spawn_all_fences();
        self.desktop_guard.set_hidden(true);
    }

    /// 根据 ID 移除并销毁指定盒子（刷新剩余桌面分组盒以承接回流条目）。
    pub fn remove_fence(&mut self, id: &str) {
        if !self.app.borrow_mut().remove_fence_config(id) {
            return;
        }
        if let Some(pos) = self.fences.iter().position(|f| f.borrow().id == id) {
            let win = self.fences.remove(pos);
            win.borrow().destroy();
        }
        self.refresh_all();
    }

    pub(crate) fn handle_display_change(&self) {
        let monitors = enumerate_monitors();
        let restored = self.app.borrow_mut().on_displays_changed(&monitors);
        if restored {
            let configs = self.app.borrow().config.fences.clone();
            for cfg in configs {
                if let Some(win) = self.fences.iter().find(|w| w.borrow().id == cfg.id) {
                    apply_layout(win, cfg.rect, cfg.collapsed);
                }
            }
        }
    }

    pub(crate) fn handle_taskbar_created(&self) {
        for fence in &self.fences {
            let _ = attach_to_desktop(fence.borrow().hwnd);
        }
        self.desktop_guard.reapply();
    }

    /// 关闭所有窗口、恢复原生桌面图标并清理托盘图标。
    pub fn shutdown(&mut self) {
        self.desktop_guard.restore();
        for fence in self.fences.drain(..) {
            fence.borrow().destroy();
        }
        remove_tray_icon(self.hwnd);
    }
}

pub(crate) unsafe fn show_tray_menu(hwnd: HWND, host_ref: &RefCell<TrayHost>) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let (hidden, host_desktop) = host_ref
        .try_borrow()
        .map(|h| {
            let a = h.app.borrow();
            (a.config.hidden_all, a.config.host_native_desktop)
        })
        .unwrap_or((false, true));

    let toggle_label = if hidden {
        w!("显示所有盒子")
    } else {
        w!("隐藏所有盒子")
    };
    let host_flags = MF_STRING | if host_desktop { MF_CHECKED } else { MF_UNCHECKED };

    let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_ALL, toggle_label);
    let _ = AppendMenuW(
        menu,
        host_flags,
        CMD_TOGGLE_HOST_DESKTOP,
        w!("托管原生桌面（隐藏桌面原图标）"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_DESKTOP_FENCE, w!("新建桌面分组盒"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER_FENCE, w!("新建文件夹盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, CMD_RESET_SMART_GROUPS, w!("一键智能分类整理"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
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

pub(crate) fn execute_command(cmd: usize, host_ref: &RefCell<TrayHost>) {
    match cmd {
        CMD_TOGGLE_ALL => {
            if let Ok(host) = host_ref.try_borrow() {
                host.toggle_all();
            }
        }
        CMD_TOGGLE_HOST_DESKTOP => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.toggle_host_native_desktop();
            }
        }
        CMD_NEW_DESKTOP_FENCE => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.add_desktop_group_fence();
            }
        }
        CMD_NEW_FOLDER_FENCE => TrayHost::add_folder_fence(host_ref),
        CMD_RESET_SMART_GROUPS => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.reset_smart_groups();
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

pub(crate) fn add_tray_icon(hwnd: HWND) {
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

pub(crate) fn remove_tray_icon(hwnd: HWND) {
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
