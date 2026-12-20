use windows::core::w;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_SUBKEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: windows::core::PCWSTR = w!("PaneDesk");

/// 查询当前用户登录开机自启项是否已开启。
pub fn is_autostart_enabled() -> bool {
    let mut hkey = HKEY::default();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return false;
    }
    let mut data_len: u32 = 0;
    let query_status =
        unsafe { RegQueryValueExW(hkey, VALUE_NAME, None, None, None, Some(&mut data_len)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    query_status == ERROR_SUCCESS && data_len > 2
}

/// 写入或移除当前用户注册表 `HKCU\...\Run\PaneDesk` 开机自启项。
pub fn set_autostart_enabled(enable: bool) -> bool {
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }

    let ok = if enable {
        let Ok(exe) = std::env::current_exe() else {
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            return false;
        };
        let command = format!("\"{}\"", exe.to_string_lossy());
        let wide = crate::to_wide_null(&command);
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        let set_status = unsafe { RegSetValueExW(hkey, VALUE_NAME, 0, REG_SZ, Some(bytes)) };
        set_status == ERROR_SUCCESS
    } else {
        let del_status = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
        del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    ok
}

/// 通过可执行文件同级是否存在 `unins000.exe` 判断当前是否运行于 Inno Setup 安装模式。
pub fn is_installed_mode() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}
