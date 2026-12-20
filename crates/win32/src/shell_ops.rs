use crate::to_wide_null;
use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::null_mut;
use windows::core::{w, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    DragFinish, DragQueryFileW, FileOpenDialog, IContextMenu, IContextMenu2, IContextMenu3,
    IFileOpenDialog, IShellFolder, SHBindToParent, SHFileOperationW, SHParseDisplayName,
    ShellExecuteW, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, FOF_ALLOWUNDO,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FO_COPY, FO_MOVE, HDROP, SHFILEOPSTRUCTW,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, TrackPopupMenuEx, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON,
};

/// 活动原生右键菜单的扩展接口，供窗口过程转发自绘子菜单消息。
pub struct ActiveContextMenu {
    cm2: Option<IContextMenu2>,
    cm3: Option<IContextMenu3>,
}

impl ActiveContextMenu {
    /// 转发 `WM_INITMENUPOPUP`/`WM_DRAWITEM`/`WM_MEASUREITEM`/`WM_MENUCHAR` 给活动菜单。
    pub fn handle_message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        unsafe {
            if let Some(ref cm3) = self.cm3 {
                let mut result = LRESULT(0);
                if cm3
                    .HandleMenuMsg2(msg, wparam, lparam, Some(&mut result))
                    .is_ok()
                {
                    return Some(result);
                }
            }
            if let Some(ref cm2) = self.cm2 {
                if cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                    return Some(LRESULT(0));
                }
            }
        }
        None
    }
}

/// 调用系统默认关联程序打开指定文件或目录。
pub fn open_path(path: &str) {
    let wide = to_wide_null(path);
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 在指定屏幕坐标弹出 Windows 原生文件右键菜单（完整保留 7-Zip、Git、属性等扩展项）。
pub fn show_native_context_menu(
    hwnd: HWND,
    path: &str,
    screen_x: i32,
    screen_y: i32,
    active_menu: &RefCell<Option<ActiveContextMenu>>,
) {
    let wide = to_wide_null(path);
    unsafe {
        let mut pidl_full = null_mut();
        if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl_full, 0, None).is_err()
            || pidl_full.is_null()
        {
            return;
        }

        let mut child_pidl = null_mut();
        let parent_res: windows::core::Result<IShellFolder> =
            SHBindToParent(pidl_full, Some(&mut child_pidl));
        if let Ok(parent_folder) = parent_res {
            let children = [child_pidl as *const _];
            if let Ok(cm) =
                parent_folder.GetUIObjectOf::<_, IContextMenu>(hwnd, &children, None)
            {
                let cm2 = cm.cast::<IContextMenu2>().ok();
                let cm3 = cm.cast::<IContextMenu3>().ok();
                *active_menu.borrow_mut() = Some(ActiveContextMenu { cm2, cm3 });

                if let Ok(hmenu) = CreatePopupMenu() {
                    if cm
                        .QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE)
                        .is_ok()
                    {
                        let cmd = TrackPopupMenuEx(
                            hmenu,
                            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                            screen_x,
                            screen_y,
                            hwnd,
                            None,
                        );
                        if cmd.0 > 0 {
                            let verb = (cmd.0 as u32 - 1) as usize;
                            let info = CMINVOKECOMMANDINFO {
                                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                                hwnd,
                                lpVerb: PCSTR(verb as *const u8),
                                nShow: SW_SHOWNORMAL.0,
                                ..Default::default()
                            };
                            let _ = cm.InvokeCommand(&info);
                        }
                    }
                    let _ = DestroyMenu(hmenu);
                }

                *active_menu.borrow_mut() = None;
            }
        }

        CoTaskMemFree(Some(pidl_full.cast()));
    }
}

/// 弹出 Windows 原生现代文件夹选择对话框。
pub fn pick_folder_dialog(owner: HWND) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(w!("选择要映射的文件夹")).ok()?;
        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

/// 处理从外部拖入盒子窗口的文件列表，执行支持撤销的移动或复制操作。
pub fn handle_dropped_files(hwnd: HWND, hdrop: HDROP, target_dir: &str, copy_mode: bool) -> usize {
    let mut from_buf: Vec<u16> = Vec::new();
    let mut count = 0usize;

    unsafe {
        let file_count = DragQueryFileW(hdrop, u32::MAX, None);
        for index in 0..file_count {
            let len = DragQueryFileW(hdrop, index, None);
            if len == 0 {
                continue;
            }
            let mut path_buf = vec![0u16; len as usize + 1];
            DragQueryFileW(hdrop, index, Some(&mut path_buf));
            from_buf.extend_from_slice(&path_buf);
            count += 1;
        }
        DragFinish(hdrop);

        if count == 0 {
            return 0;
        }

        // SHFileOperationW 要求源与目标列表均为双空字符结尾
        from_buf.push(0);
        let mut to_buf = to_wide_null(target_dir);
        to_buf.push(0);

        let mut op = SHFILEOPSTRUCTW {
            hwnd,
            wFunc: if copy_mode { FO_COPY } else { FO_MOVE },
            pFrom: PCWSTR(from_buf.as_ptr()),
            pTo: PCWSTR(to_buf.as_ptr()),
            fFlags: FOF_ALLOWUNDO.0 as u16,
            ..Default::default()
        };
        let _ = SHFileOperationW(&mut op);
    }

    count
}

/// 将单个本地文件或目录移动/复制到目标目录（支持撤销与系统冲突提示），返回操作后的目标路径。
pub fn transfer_single_item(
    hwnd: HWND,
    source_path: &str,
    target_dir: &str,
    copy_mode: bool,
) -> Option<String> {
    let mut from_buf = to_wide_null(source_path);
    from_buf.push(0);
    let mut to_buf = to_wide_null(target_dir);
    to_buf.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: if copy_mode { FO_COPY } else { FO_MOVE },
        pFrom: PCWSTR(from_buf.as_ptr()),
        pTo: PCWSTR(to_buf.as_ptr()),
        fFlags: FOF_ALLOWUNDO.0 as u16,
        ..Default::default()
    };
    let status = unsafe { SHFileOperationW(&mut op) };
    if status != 0 || op.fAnyOperationsAborted.as_bool() {
        return None;
    }
    let name = std::path::Path::new(source_path).file_name()?;
    Some(
        std::path::Path::new(target_dir)
            .join(name)
            .to_string_lossy()
            .to_string(),
    )
}

/// 解析 `HDROP` 中的全部文件路径列表并释放拖放句柄。
pub fn collect_dropped_paths(hdrop: HDROP) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let file_count = DragQueryFileW(hdrop, u32::MAX, None);
        for index in 0..file_count {
            let len = DragQueryFileW(hdrop, index, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            DragQueryFileW(hdrop, index, Some(&mut buf));
            let text = String::from_utf16_lossy(&buf[..len as usize]);
            if !text.is_empty() {
                paths.push(text);
            }
        }
        DragFinish(hdrop);
    }
    paths
}
