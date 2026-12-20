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

/// 桌面分组盒的自动归类规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoGroupRule {
    /// 快捷方式、可执行程序与脚本。
    Apps,
    /// 文件夹。
    Folders,
    /// 文档、压缩包、图片等普通文件。
    Files,
    /// 兜底接收所有未被其他规则命中的桌面条目。
    #[default]
    CatchAll,
    /// 仅接收用户手动拖入的条目。
    ManualOnly,
}

/// 盒子的数据承载模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FenceKind {
    /// 托管 Windows 桌面虚拟分组（不移动物理文件）。
    DesktopGroup {
        #[serde(default)]
        rule: AutoGroupRule,
    },
    /// 直接映射任意本地目录。
    FolderPortal { folder_path: String },
}

/// 单个桌面分区盒子的持久化配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceConfig {
    pub id: String,
    pub title: String,
    pub kind: FenceKind,
    pub rect: FenceRect,
    pub collapsed: bool,
    /// 背景不透明度（0~255），默认 140（约 55%）。
    #[serde(default = "default_opacity")]
    pub opacity: u8,
}

impl FenceConfig {
    /// 判断是否为桌面虚拟分组盒。
    pub fn is_desktop_group(&self) -> bool {
        matches!(self.kind, FenceKind::DesktopGroup { .. })
    }

    /// 若为文件夹映射盒，返回其映射目录路径。
    pub fn portal_path(&self) -> Option<&str> {
        match &self.kind {
            FenceKind::FolderPortal { folder_path } => Some(folder_path.as_str()),
            FenceKind::DesktopGroup { .. } => None,
        }
    }
}

fn default_opacity() -> u8 {
    140
}

fn default_true() -> bool {
    true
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

/// 桌面盒子内的图标尺寸档位（96 DPI 基准，实际按显示器 DPI 等比缩放）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconSize {
    /// 小图标（32px，高密度收纳）。
    Small,
    /// 中图标（36px，默认平衡档）。
    #[default]
    Medium,
    /// 大图标（48px，适合大屏或预览缩略图）。
    Large,
}

/// 应用级持久化配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub version: u32,
    #[serde(default)]
    pub hidden_all: bool,
    /// 是否隐藏 Windows 原生桌面图标并由 PaneDesk 统一接管展示。
    #[serde(default = "default_true")]
    pub host_native_desktop: bool,
    /// 全局图标尺寸档位，默认为 `IconSize::Medium`。
    #[serde(default)]
    pub icon_size: IconSize,
    #[serde(default)]
    pub fences: Vec<FenceConfig>,
    /// 手动归类映射表：规范化小写完整路径 -> 目标桌面分组盒 ID。
    #[serde(default)]
    pub desktop_assignments: BTreeMap<String, String>,
    /// 各盒子内的自定义图标顺序：键为盒子 ID，值为规范化小写完整路径列表。
    #[serde(default)]
    pub item_orders: BTreeMap<String, Vec<String>>,
    /// 键为显示器拓扑签名，值为对应拓扑下各盒子的布局快照。
    #[serde(default)]
    pub snapshots: BTreeMap<String, Vec<FenceLayoutSnapshot>>,
}

impl AppConfig {
    /// 当前配置文件格式版本号。
    pub const CURRENT_VERSION: u32 = 2;

    /// 创建空配置。
    pub fn empty() -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            hidden_all: false,
            host_native_desktop: true,
            icon_size: IconSize::default(),
            fences: Vec::new(),
            desktop_assignments: BTreeMap::new(),
            item_orders: BTreeMap::new(),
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
