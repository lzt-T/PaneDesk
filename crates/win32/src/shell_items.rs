use crate::to_wide_null;
use panedesk_core::layout::{is_ignored_system_name, sort_entries};
use panedesk_core::model::DesktopEntry;
use std::collections::HashSet;
use std::fs;
use std::mem::size_of;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_PublicDesktop, IShellItemImageFactory, SHCreateItemFromParsingName,
    SHGetKnownFolderPath, KF_FLAG_DEFAULT, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

/// 预乘 Alpha 的 top-down BGRA 图标像素数据，可直接上传至 Direct2D 位图。
#[derive(Debug, Clone)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub bgra_premultiplied: Vec<u8>,
}

/// 获取当前用户的真实桌面目录路径。
pub fn desktop_folder_path() -> Option<String> {
    known_folder_path(&FOLDERID_Desktop)
}

/// 获取所有用户共享的公共桌面目录路径。
pub fn public_desktop_folder_path() -> Option<String> {
    known_folder_path(&FOLDERID_PublicDesktop)
}

/// 返回需要监听的桌面目录列表（当前用户桌面 + 公共桌面，仅包含存在的路径）。
pub fn desktop_watch_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    for candidate in [desktop_folder_path(), public_desktop_folder_path()]
        .into_iter()
        .flatten()
    {
        if Path::new(&candidate).is_dir()
            && !dirs
                .iter()
                .any(|d: &String| d.eq_ignore_ascii_case(&candidate))
        {
            dirs.push(candidate);
        }
    }
    dirs
}

/// 合并枚举用户桌面与公共桌面条目（按小写文件名去重，用户桌面优先）。
pub fn list_merged_desktop_entries() -> Vec<DesktopEntry> {
    let mut entries = Vec::new();
    let mut seen_names = HashSet::new();
    for dir in desktop_watch_dirs() {
        for entry in list_folder_entries(&dir) {
            if seen_names.insert(entry.name.to_ascii_lowercase()) {
                entries.push(entry);
            }
        }
    }
    sort_entries(&mut entries);
    entries
}

/// 判断给定路径是否位于用户桌面或公共桌面根目录下。
pub fn is_desktop_item_path(path: &str) -> bool {
    let Some(parent) = Path::new(path).parent() else {
        return false;
    };
    let parent_str = parent.to_string_lossy();
    desktop_watch_dirs()
        .iter()
        .any(|dir| parent_str.eq_ignore_ascii_case(dir))
}

fn known_folder_path(folder_id: &windows::core::GUID) -> Option<String> {
    unsafe {
        let raw = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text
    }
}

/// 枚举指定目录的可见条目，自动过滤隐藏/系统文件并按规则排序。
pub fn list_folder_entries(folder: &str) -> Vec<DesktopEntry> {
    let mut entries = Vec::new();
    let Ok(read_dir) = fs::read_dir(folder) else {
        return entries;
    };

    for item in read_dir.flatten() {
        let file_name = item.file_name().to_string_lossy().to_string();
        if is_ignored_system_name(&file_name) {
            continue;
        }
        let Ok(meta) = item.metadata() else {
            continue;
        };
        let attrs = meta.file_attributes();
        if (attrs & FILE_ATTRIBUTE_HIDDEN) != 0 || (attrs & FILE_ATTRIBUTE_SYSTEM) != 0 {
            continue;
        }
        let full_path = item.path().to_string_lossy().to_string();
        entries.push(DesktopEntry::new(file_name, full_path, meta.is_dir()));
    }

    sort_entries(&mut entries);
    entries
}

/// 通过 `IShellItemImageFactory` 提取高清文件图标或图片缩略图，并规范化为预乘 BGRA。
pub fn extract_file_icon(path: &str, size: i32) -> Option<IconImage> {
    let target = size.clamp(16, 256);
    let wide = to_wide_null(path);

    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbitmap = factory
            .GetImage(
                SIZE {
                    cx: target,
                    cy: target,
                },
                SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT,
            )
            // 部分特殊文件或损坏快捷方式获取缩略图失败时回退为纯图标
            .or_else(|_| {
                factory.GetImage(
                    SIZE {
                        cx: target,
                        cy: target,
                    },
                    SIIGBF_ICONONLY,
                )
            })
            .ok()?;

        let result = extract_hbitmap_bgra(hbitmap);
        let _ = DeleteObject(hbitmap);
        result
    }
}

unsafe fn extract_hbitmap_bgra(hbitmap: HBITMAP) -> Option<IconImage> {
    let mut bmp = BITMAP::default();
    if GetObjectW(
        hbitmap,
        size_of::<BITMAP>() as i32,
        Some((&mut bmp as *mut BITMAP).cast()),
    ) == 0
    {
        return None;
    }

    let width = bmp.bmWidth.max(0) as u32;
    let height = bmp.bmHeight.max(0) as u32;
    if width == 0 || height == 0 {
        return None;
    }

    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // 负高度确保返回的像素为 top-down 行序
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    if hdc.is_invalid() {
        return None;
    }

    let scanlines = GetDIBits(
        hdc,
        hbitmap,
        0,
        height,
        Some(pixels.as_mut_ptr().cast()),
        &mut info,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);

    if scanlines == 0 {
        return None;
    }

    normalize_bgra_alpha(&mut pixels);

    Some(IconImage {
        width,
        height,
        bgra_premultiplied: pixels,
    })
}

/// 处理部分旧图标返回非预乘或全零 Alpha 的情况，避免 Direct2D 渲染出黑边或全透明。
fn normalize_bgra_alpha(pixels: &mut [u8]) {
    let mut any_alpha = false;
    let mut needs_premultiply = false;
    for chunk in pixels.chunks_exact(4) {
        let a = chunk[3];
        if a > 0 {
            any_alpha = true;
        }
        if chunk[0] > a || chunk[1] > a || chunk[2] > a {
            needs_premultiply = true;
        }
    }

    if !any_alpha {
        for chunk in pixels.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
    } else if needs_premultiply {
        for chunk in pixels.chunks_exact_mut(4) {
            let a = chunk[3] as u32;
            chunk[0] = ((chunk[0] as u32 * a + 127) / 255) as u8;
            chunk[1] = ((chunk[1] as u32 * a + 127) / 255) as u8;
            chunk[2] = ((chunk[2] as u32 * a + 127) / 255) as u8;
        }
    }
}
