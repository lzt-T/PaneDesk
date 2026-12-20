use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 盒子窗口在屏幕坐标系中的矩形区域（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl FenceRect {
    /// 创建指定位置和尺寸的矩形。
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 返回右边界横坐标。
    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    /// 返回底边界纵坐标。
    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }
}

/// 单个桌面分区盒子的持久化配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceConfig {
    pub id: String,
    pub title: String,
    pub folder_path: String,
    pub rect: FenceRect,
    pub collapsed: bool,
    /// 背景不透明度（0~255），默认 140（约 55%）。
    #[serde(default = "default_opacity")]
    pub opacity: u8,
}

fn default_opacity() -> u8 {
    140
}

/// 单个显示器工作区信息，用于生成多屏拓扑签名与吸附边界。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMonitorInfo {
    pub id: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub dpi: u32,
}

impl DisplayMonitorInfo {
    /// 返回显示器工作区宽度。
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// 返回显示器工作区高度。
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// 某个显示器拓扑下保存的单个盒子布局快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceLayoutSnapshot {
    pub id: String,
    pub rect: FenceRect,
    pub collapsed: bool,
}

/// 应用级持久化配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub version: u32,
    #[serde(default)]
    pub hidden_all: bool,
    #[serde(default)]
    pub fences: Vec<FenceConfig>,
    /// 键为显示器拓扑签名，值为对应拓扑下各盒子的布局快照。
    #[serde(default)]
    pub snapshots: BTreeMap<String, Vec<FenceLayoutSnapshot>>,
}

impl AppConfig {
    /// 当前配置文件格式版本号。
    pub const CURRENT_VERSION: u32 = 1;

    /// 创建空配置。
    pub fn empty() -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            hidden_all: false,
            fences: Vec::new(),
            snapshots: BTreeMap::new(),
        }
    }
}

/// 盒子内展示的文件或文件夹条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub name: String,
    /// 面向界面展示的名称（快捷方式自动隐藏 `.lnk` 后缀）。
    pub display_name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_shortcut: bool,
}

impl DesktopEntry {
    /// 根据文件名和元数据构建条目并计算展示名。
    pub fn new(name: String, full_path: String, is_dir: bool) -> Self {
        let lower = name.to_ascii_lowercase();
        let is_shortcut = !is_dir && lower.ends_with(".lnk");
        let display_name = if is_shortcut {
            name[..name.len() - 4].to_string()
        } else {
            name.clone()
        };
        Self {
            name,
            display_name,
            full_path,
            is_dir,
            is_shortcut,
        }
    }
}
