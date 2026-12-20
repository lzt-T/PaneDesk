use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW,
    RegisterClassExW, SendMessageW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    BS_DEFPUSHBUTTON, ES_AUTOHSCROLL, GWLP_USERDATA, MSG, SW_SHOW, WM_CLOSE, WM_COMMAND,
    WM_KEYDOWN, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE,
};

const RENAME_CLASS_NAME: PCWSTR = w!("PaneDeskRenameDialogClass");
const ID_EDIT: usize = 2001;
const ID_OK: usize = 2002;
const ID_CANCEL: usize = 2003;

struct RenameState {
    edit: HWND,
    done: bool,
    result: Option<String>,
}

/// 弹出轻量原生模态重命名对话框，支持回车确认与 Esc 取消。
pub fn prompt_rename(hinstance: HINSTANCE, owner: HWND, current_title: &str) -> Option<String> {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(rename_wnd_proc),
        hInstance: hinstance,
        lpszClassName: RENAME_CLASS_NAME,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let mut owner_rc = RECT::default();
    unsafe {
        let _ = GetWindowRect(owner, &mut owner_rc);
    }
    let dlg_w = 340;
    let dlg_h = 152;
    let x = owner_rc.left + ((owner_rc.right - owner_rc.left) - dlg_w) / 2;
    let y = owner_rc.top + ((owner_rc.bottom - owner_rc.top) - dlg_h) / 2;

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            RENAME_CLASS_NAME,
            w!("重命名盒子"),
            WS_CAPTION | WS_SYSMENU,
            x.max(20),
            y.max(20),
            dlg_w,
            dlg_h,
            owner,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }

    let initial: Vec<u16> = current_title
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let edit = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(initial.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            18,
            24,
            288,
            28,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_EDIT as *mut _),
            hinstance,
            None,
        )
        .ok()?
    };
    let ok_btn = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("确定"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            142,
            68,
            76,
            28,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_OK as *mut _),
            hinstance,
            None,
        )
        .ok()
    };
    let cancel_btn = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("取消"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            230,
            68,
            76,
            28,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_CANCEL as *mut _),
            hinstance,
            None,
        )
        .ok()
    };

    unsafe {
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        if let Some(btn) = ok_btn {
            let _ = SendMessageW(btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        }
        if let Some(btn) = cancel_btn {
            let _ = SendMessageW(btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        }
        // 全选当前名称，方便直接键入替换
        let _ = SendMessageW(edit, 0x00B1 /* EM_SETSEL */, WPARAM(0), LPARAM(-1));
    }

    let mut state = RenameState {
        edit,
        done: false,
        result: None,
    };
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut state as *mut RenameState) as isize);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(edit);

        let mut msg = MSG::default();
        while !state.done && GetMessageW(&mut msg, None, 0, 0).into() {
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    state.done = true;
                    break;
                }
                if vk == VK_RETURN.0 {
                    confirm_rename(hwnd, &mut state);
                    break;
                }
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(hwnd);
    }
    state.result
}

unsafe fn confirm_rename(hwnd: HWND, state: &mut RenameState) {
    let len = GetWindowTextLengthW(state.edit);
    let mut buf = vec![0u16; len.max(0) as usize + 1];
    let copied = GetWindowTextW(state.edit, &mut buf);
    let text = String::from_utf16_lossy(&buf[..copied.max(0) as usize])
        .trim()
        .to_string();
    if !text.is_empty() {
        state.result = Some(text);
    }
    state.done = true;
    let _ = hwnd;
}

unsafe extern "system" fn rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;
    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id == ID_OK {
                confirm_rename(hwnd, state);
                return LRESULT(0);
            }
            if id == ID_CANCEL {
                state.done = true;
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            state.done = true;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
