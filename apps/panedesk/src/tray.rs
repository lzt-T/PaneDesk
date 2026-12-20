use crate::app_state::AppState;
use crate::drag_session::{DragSession, DragStartPayload};
use crate::fence_hover::reset_hover_state;
use crate::fence_window::{apply_layout, create_fence_window, FenceKindExt, FenceWindow};
use crate::rename_dialog::prompt_rename;
use crate::tray_wnd::tray_wnd_proc;
use crate::updater::{
    confirm_update_dialog, launch_update_and_prepare_exit, show_info_box, show_warn_box,
    CheckOutcome, CheckUiAction, DownloadOutcome, DownloadUiAction, UpdateManager,
    TIMER_UPDATE_DAILY, TIMER_UPDATE_INIT, UPDATE_INIT_DELAY_MS,
};
use panedesk_core::model::{AutoGroupRule, FenceConfig, FenceKind, FenceRect, IconSize};
use panedesk_win32::autostart::{is_autostart_enabled, set_autostart_enabled};
use panedesk_win32::backdrop::allow_dark_mode_for_window;
use panedesk_win32::desktop_layer::{
    attach_to_desktop, set_native_desktop_icons_visible, taskbar_created_message,
    NativeDesktopGuard,
};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_ops::pick_folder_dialog;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DestroyMenu, DestroyWindow, GetCursorPos,
    GetSystemMetrics, KillTimer, LoadIconW, LoadImageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow,
    TrackPopupMenuEx, GWLP_USERDATA, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR,
    LR_SHARED, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SM_CXSMICON,
    SM_CYSMICON, SW_HIDE, SW_SHOWNA, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_COMMAND: u32 = WM_APP + 2;
pub const WM_APP_REMOVE_FENCE: u32 = WM_APP + 3;
pub const WM_APP_RENAME_FENCE: u32 = WM_APP + 4;
pub const WM_APP_REFRESH_ALL: u32 = WM_APP + 5;
pub const WM_APP_DRAG_START: u32 = WM_APP + 6;
pub const WM_APP_DRAG_MOVE: u32 = WM_APP + 7;
pub const WM_APP_DRAG_END: u32 = WM_APP + 8;
pub const WM_APP_DRAG_CANCEL: u32 = WM_APP + 9;

pub const CMD_TOGGLE_ALL: usize = 1001;
pub const CMD_TOGGLE_HOST_DESKTOP: usize = 1002;
pub const CMD_NEW_DESKTOP_FENCE: usize = 1003;
pub const CMD_NEW_FOLDER_FENCE: usize = 1004;
pub const CMD_RESET_SMART_GROUPS: usize = 1005;
pub const CMD_REFRESH_ALL: usize = 1006;
pub const CMD_EXIT: usize = 1007;
pub const CMD_TOGGLE_AUTOSTART: usize = 1008;
pub const CMD_UPDATE_ACTION: usize = 1009;
pub const CMD_ICON_SIZE_SMALL: usize = 1010;
pub const CMD_ICON_SIZE_MEDIUM: usize = 1011;
pub const CMD_ICON_SIZE_LARGE: usize = 1012;

const TRAY_CLASS_NAME: PCWSTR = w!("PaneDeskTrayHostClass");

/// 系统托盘、原生桌面托管守卫及应用级消息宿主状态。
pub struct TrayHost {
    pub hwnd: HWND,
    hinstance: HINSTANCE,
    pub(crate) taskbar_created_msg: u32,
    desktop_guard: NativeDesktopGuard,
    app: Rc<RefCell<AppState>>,
    fences: Vec<Rc<RefCell<FenceWindow>>>,
    drag_session: DragSession,
    pub(crate) updater: UpdateManager,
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

    // 使用隐藏的顶层工具窗口（而非 HWND_MESSAGE），以正常接收系统广播消息与 WM_CLOSE
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            TRAY_CLASS_NAME,
            w!("PaneDeskHost"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    allow_dark_mode_for_window(hwnd);
    app.borrow_mut().set_host_hwnd(hwnd);

    let host = Rc::new(RefCell::new(TrayHost {
        hwnd,
        hinstance,
        taskbar_created_msg: taskbar_created_message(),
        desktop_guard: NativeDesktopGuard::new(),
        app,
        fences: Vec::new(),
        drag_session: DragSession::new(hinstance),
        updater: UpdateManager::new(),
    }));

    let raw = Rc::into_raw(host.clone()) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw);
    }

    add_tray_icon(hwnd);
    unsafe {
        let _ = SetTimer(hwnd, TIMER_UPDATE_INIT, UPDATE_INIT_DELAY_MS, None);
    }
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

    /// 切换全局图标尺寸档位，并通知全部盒子清空旧尺寸缓存后重绘。
    pub fn set_icon_size(&self, size: IconSize) {
        if !self.app.borrow_mut().set_icon_size(size) {
            return;
        }
        for fence in &self.fences {
            if let Ok(mut win) = fence.try_borrow_mut() {
                win.on_icon_size_changed();
            }
        }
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

    /// 启动一次图标拖拽预览会话。
    pub fn handle_drag_start(&mut self, payload: DragStartPayload) -> isize {
        let app = self.app.borrow();
        let icon_size = app.icon_size();
        self.drag_session
            .start(&app.gfx, &self.fences, icon_size, payload)
    }

    /// 跟随鼠标更新拖拽预览浮层与目标高亮反馈。
    pub fn handle_drag_move(&mut self, screen_x: i32, screen_y: i32) -> isize {
        let app = self.app.borrow();
        let icon_size = app.icon_size();
        self.drag_session
            .update_move(&app.gfx, &self.fences, icon_size, screen_x, screen_y)
    }

    /// 结束拖拽并按最终落点执行同盒排序或跨盒移动。
    pub fn handle_drag_end(&mut self, screen_x: i32, screen_y: i32) {
        let need_refresh = self
            .drag_session
            .finish(&self.app, &self.fences, screen_x, screen_y);
        if need_refresh {
            self.refresh_all();
        }
    }

    /// 取消当前拖拽并清除预览浮层与高亮。
    pub fn handle_drag_cancel(&mut self) {
        self.drag_session.cancel(&self.fences);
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
            let hwnd = fence.borrow().hwnd;
            unsafe {
                reset_hover_state(hwnd, fence);
            }
            let _ = attach_to_desktop(hwnd);
        }
        self.desktop_guard.reapply();
    }

    /// 关闭所有窗口、恢复原生桌面图标并清理托盘图标。
    pub fn shutdown(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_UPDATE_INIT);
            let _ = KillTimer(self.hwnd, TIMER_UPDATE_DAILY);
        }
        self.drag_session.destroy();
        self.desktop_guard.restore();
        for fence in self.fences.drain(..) {
            fence.borrow().destroy();
        }
        remove_tray_icon(self.hwnd);
    }

    /// 响应托盘菜单中的更新项（先释放借用，防止模态确认框重入）。
    pub(crate) fn handle_update_menu_click(host_ref: &RefCell<Self>) {
        let snapshot = host_ref
            .try_borrow()
            .ok()
            .map(|h| (h.hwnd, h.updater.available_manifest()));
        let Some((hwnd, available)) = snapshot else {
            return;
        };
        if let Some(manifest) = available {
            Self::prompt_and_start_download(host_ref, hwnd, manifest);
        } else if let Ok(mut host) = host_ref.try_borrow_mut() {
            host.updater.trigger_check(hwnd, true);
        }
    }

    /// 响应点击托盘更新气泡通知。
    pub(crate) fn handle_balloon_click(host_ref: &RefCell<Self>) {
        let snapshot = host_ref
            .try_borrow()
            .ok()
            .and_then(|h| h.updater.available_manifest().map(|m| (h.hwnd, m)));
        if let Some((hwnd, manifest)) = snapshot {
            Self::prompt_and_start_download(host_ref, hwnd, manifest);
        }
    }

    /// 处理后台检查更新完成消息（在释放借用后弹出模态提示）。
    pub(crate) fn handle_update_check_done(host_ref: &RefCell<Self>, outcome: CheckOutcome) {
        let next = host_ref.try_borrow_mut().ok().map(|mut h| {
            let hwnd = h.hwnd;
            (hwnd, h.updater.handle_check_done(hwnd, outcome))
        });
        let Some((hwnd, action)) = next else {
            return;
        };
        match action {
            CheckUiAction::None => {}
            CheckUiAction::ConfirmUpdate(manifest) => {
                Self::prompt_and_start_download(host_ref, hwnd, manifest);
            }
            CheckUiAction::ShowInfo { title, message } => show_info_box(hwnd, title, &message),
            CheckUiAction::ShowWarn { title, message } => show_warn_box(hwnd, title, &message),
        }
    }

    /// 处理后台下载更新完成消息，成功后启动更新并优雅退出当前实例。
    pub(crate) fn handle_update_download_done(host_ref: &RefCell<Self>, outcome: DownloadOutcome) {
        let next = host_ref
            .try_borrow_mut()
            .ok()
            .map(|mut h| (h.hwnd, h.updater.handle_download_done(outcome)));
        let Some((hwnd, action)) = next else {
            return;
        };
        match action {
            DownloadUiAction::ShowWarn { title, message } => show_warn_box(hwnd, title, &message),
            DownloadUiAction::Apply {
                path,
                installer_mode,
            } => {
                if let Err(err) = launch_update_and_prepare_exit(&path, installer_mode) {
                    show_warn_box(
                        hwnd,
                        "应用更新失败",
                        &format!("无法启动更新安装或替换程序。\n\n详情：{err}"),
                    );
                    return;
                }
                graceful_exit(host_ref);
            }
        }
    }

    fn prompt_and_start_download(
        host_ref: &RefCell<Self>,
        hwnd: HWND,
        manifest: panedesk_core::update::UpdateManifest,
    ) {
        if !confirm_update_dialog(hwnd, &manifest) {
            return;
        }
        let err = host_ref
            .try_borrow_mut()
            .ok()
            .and_then(|mut h| h.updater.start_download(hwnd, manifest));
        if let Some(msg) = err {
            show_warn_box(hwnd, "下载更新失败", &msg);
        }
    }
}

pub(crate) unsafe fn show_tray_menu(hwnd: HWND, host_ref: &RefCell<TrayHost>) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let (hidden, host_desktop, icon_size, update_label, update_enabled) = host_ref
        .try_borrow()
        .map(|h| {
            let a = h.app.borrow();
            let (label, enabled) = h.updater.menu_item();
            (
                a.config.hidden_all,
                a.config.host_native_desktop,
                a.config.icon_size,
                label,
                enabled,
            )
        })
        .unwrap_or((false, true, IconSize::default(), "检查更新".to_string(), true));

    let toggle_label = if hidden {
        w!("显示所有盒子")
    } else {
        w!("隐藏所有盒子")
    };
    let host_flags = MF_STRING | if host_desktop { MF_CHECKED } else { MF_UNCHECKED };
    let autostart_flags = MF_STRING
        | if is_autostart_enabled() {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
    let update_flags = MF_STRING | if update_enabled { MF_UNCHECKED } else { MF_GRAYED };
    let update_label_w: Vec<u16> = update_label
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_ALL, toggle_label);
    let _ = AppendMenuW(
        menu,
        host_flags,
        CMD_TOGGLE_HOST_DESKTOP,
        w!("托管原生桌面（隐藏桌面原图标）"),
    );
    let _ = AppendMenuW(
        menu,
        autostart_flags,
        CMD_TOGGLE_AUTOSTART,
        w!("开机自动启动"),
    );
    crate::fence_menu::append_icon_size_submenu(
        menu,
        icon_size,
        CMD_ICON_SIZE_SMALL,
        CMD_ICON_SIZE_MEDIUM,
        CMD_ICON_SIZE_LARGE,
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_DESKTOP_FENCE, w!("新建桌面分组盒"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER_FENCE, w!("新建文件夹盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, CMD_RESET_SMART_GROUPS, w!("一键智能分类整理"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_REFRESH_ALL, w!("刷新全部"));
    let _ = AppendMenuW(
        menu,
        update_flags,
        CMD_UPDATE_ACTION,
        PCWSTR(update_label_w.as_ptr()),
    );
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
        CMD_TOGGLE_AUTOSTART => {
            let next = !is_autostart_enabled();
            let _ = set_autostart_enabled(next);
        }
        CMD_ICON_SIZE_SMALL => {
            if let Ok(host) = host_ref.try_borrow() {
                host.set_icon_size(IconSize::Small);
            }
        }
        CMD_ICON_SIZE_MEDIUM => {
            if let Ok(host) = host_ref.try_borrow() {
                host.set_icon_size(IconSize::Medium);
            }
        }
        CMD_ICON_SIZE_LARGE => {
            if let Ok(host) = host_ref.try_borrow() {
                host.set_icon_size(IconSize::Large);
            }
        }
        CMD_UPDATE_ACTION => TrayHost::handle_update_menu_click(host_ref),
        CMD_EXIT => graceful_exit(host_ref),
        _ => {}
    }
}

fn graceful_exit(host_ref: &RefCell<TrayHost>) {
    // 先释放 RefMut 再销毁窗口，避免 WM_DESTROY 重入借用冲突；借用失败时直接兜底恢复桌面
    let hwnd = if let Ok(mut host) = host_ref.try_borrow_mut() {
        host.shutdown();
        Some(host.hwnd)
    } else {
        let _ = set_native_desktop_icons_visible(true);
        None
    };
    unsafe {
        if let Some(hwnd) = hwnd {
            let _ = DestroyWindow(hwnd);
        } else {
            PostQuitMessage(0);
        }
    }
}

/// 从可执行文件嵌入资源（ID 1）加载适配系统小图标尺寸的共享托盘图标，失败时回退默认图标。
fn load_app_tray_icon() -> HICON {
    unsafe {
        if let Ok(hmodule) = GetModuleHandleW(None) {
            let cx = GetSystemMetrics(SM_CXSMICON);
            let cy = GetSystemMetrics(SM_CYSMICON);
            if let Ok(handle) = LoadImageW(
                hmodule,
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR | LR_SHARED,
            ) {
                return HICON(handle.0);
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

pub(crate) fn add_tray_icon(hwnd: HWND) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: load_app_tray_icon(),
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
