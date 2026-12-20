use crate::layout::dpi_scale;
use crate::model::{
    AppConfig, AutoGroupRule, DisplayMonitorInfo, FenceConfig, FenceKind, FenceLayoutSnapshot,
    FenceRect, IconSize,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 返回默认配置文件路径：`%APPDATA%\PaneDesk\config.json`。
pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("PaneDesk").join("config.json")
}

/// 生成首次启动时的默认 3 盒智能桌面布局（常用软件 / 文件夹 / 文件与资料）。
pub fn build_default_desktop_fences(work_area: FenceRect, dpi: u32) -> Vec<FenceConfig> {
    let scale = dpi_scale(dpi);
    let margin = (24.0 * scale).round() as i32;
    let gap = (16.0 * scale).round() as i32;
    let apps_w = (380.0 * scale).round() as i32;
    let apps_h = (480.0 * scale).round() as i32;
    let side_w = (320.0 * scale).round() as i32;
    let side_h = (apps_h - gap) / 2;
    let total_w = apps_w + gap + side_w;

    let origin_x = (work_area.right() - total_w - margin).max(work_area.x);
    let origin_y = work_area.y + margin;
    let right_x = origin_x + apps_w + gap;

    vec![
        FenceConfig {
            id: "group-apps".to_string(),
            title: "常用软件".to_string(),
            kind: FenceKind::DesktopGroup {
                rule: AutoGroupRule::Apps,
            },
            rect: FenceRect::new(origin_x, origin_y, apps_w, apps_h),
            collapsed: false,
            opacity: 140,
        },
        FenceConfig {
            id: "group-folders".to_string(),
            title: "文件夹".to_string(),
            kind: FenceKind::DesktopGroup {
                rule: AutoGroupRule::Folders,
            },
            rect: FenceRect::new(right_x, origin_y, side_w, side_h),
            collapsed: false,
            opacity: 140,
        },
        FenceConfig {
            id: "group-files".to_string(),
            title: "文件与资料".to_string(),
            kind: FenceKind::DesktopGroup {
                rule: AutoGroupRule::CatchAll,
            },
            rect: FenceRect::new(right_x, origin_y + side_h + gap, side_w, apps_h - side_h - gap),
            collapsed: false,
            opacity: 140,
        },
    ]
}

/// 生成首次启动时的默认配置（自动启用原生桌面托管与 3 盒智能分组）。
pub fn create_default_config(work_area: FenceRect, dpi: u32) -> AppConfig {
    let mut config = AppConfig::empty();
    config.host_native_desktop = true;
    config.fences = build_default_desktop_fences(work_area, dpi);
    config
}

/// 保留用户自定义文件夹映射盒，一键重置桌面分组为 3 盒智能分类布局并清空手动覆盖表。
pub fn reset_smart_desktop_layout(config: &mut AppConfig, work_area: FenceRect, dpi: u32) {
    let portals: Vec<FenceConfig> = config
        .fences
        .iter()
        .filter(|f| !f.is_desktop_group())
        .cloned()
        .collect();
    let mut next = build_default_desktop_fences(work_area, dpi);
    next.extend(portals);
    config.fences = next;
    config.desktop_assignments.clear();
    // 仅保留自定义文件夹映射盒的排序记录，重置桌面分组盒顺序
    config.item_orders.retain(|id, _| {
        config
            .fences
            .iter()
            .any(|f| f.id == *id && !f.is_desktop_group())
    });
    config.host_native_desktop = true;
}

/// 旧版 V1 配置结构，用于启动时无损迁移至 V2 智能多盒格式。
#[derive(Deserialize)]
struct LegacyFenceConfig {
    id: String,
    title: String,
    folder_path: String,
    rect: FenceRect,
    collapsed: bool,
    #[serde(default = "default_legacy_opacity")]
    opacity: u8,
}

#[derive(Deserialize)]
struct LegacyAppConfig {
    #[serde(default)]
    hidden_all: bool,
    #[serde(default)]
    fences: Vec<LegacyFenceConfig>,
    #[serde(default)]
    snapshots: BTreeMap<String, Vec<FenceLayoutSnapshot>>,
}

fn default_legacy_opacity() -> u8 {
    140
}

/// 从指定路径加载配置；兼容旧版 V1 格式并平滑迁移至 V2。
pub fn load_config(path: &Path, work_area: FenceRect, dpi: u32) -> io::Result<AppConfig> {
    let raw = fs::read_to_string(path)?;
    if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
        if cfg.version >= AppConfig::CURRENT_VERSION {
            return Ok(cfg);
        }
    }

    let legacy: LegacyAppConfig =
        serde_json::from_str(&raw).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let mut migrated = AppConfig {
        version: AppConfig::CURRENT_VERSION,
        hidden_all: legacy.hidden_all,
        host_native_desktop: true,
        icon_size: IconSize::default(),
        fences: build_default_desktop_fences(work_area, dpi),
        desktop_assignments: BTreeMap::new(),
        item_orders: BTreeMap::new(),
        snapshots: legacy.snapshots,
    };

    // 将旧版非默认“桌面”目录盒保留为文件夹映射盒
    for old in legacy.fences {
        if old.id == "desktop-main" {
            continue;
        }
        migrated.fences.push(FenceConfig {
            id: old.id,
            title: old.title,
            kind: FenceKind::FolderPortal {
                folder_path: old.folder_path,
            },
            rect: old.rect,
            collapsed: old.collapsed,
            opacity: old.opacity,
        });
    }
    Ok(migrated)
}

/// 使用原子替换方式保存配置：先写同目录 `.tmp` 文件再覆盖目标文件，避免断电/崩溃损坏配置。
pub fn save_config_atomic(path: &Path, config: &AppConfig) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(config)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    fs::write(&tmp_path, json)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path)
}

/// 基于显示器列表生成稳定的拓扑签名，用于区分单屏、双屏与不同分辨率布局。
pub fn build_display_signature(monitors: &[DisplayMonitorInfo]) -> String {
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|m| format!("{}:{}x{}@{},{}#{}", m.id, m.width(), m.height(), m.left, m.top, m.dpi))
        .collect();
    parts.sort();
    parts.join("|")
}

/// 将当前各盒子坐标写入指定显示器拓扑签名对应的快照中。
pub fn record_snapshot(config: &mut AppConfig, signature: &str) {
    if signature.is_empty() {
        return;
    }
    let items: Vec<FenceLayoutSnapshot> = config
        .fences
        .iter()
        .map(|f| FenceLayoutSnapshot {
            id: f.id.clone(),
            rect: f.rect,
            collapsed: f.collapsed,
        })
        .collect();
    config.snapshots.insert(signature.to_string(), items);
}

/// 若存在对应拓扑签名的快照，则恢复匹配盒子的位置与折叠状态，返回是否发生恢复。
pub fn apply_snapshot(config: &mut AppConfig, signature: &str) -> bool {
    let Some(items) = config.snapshots.get(signature) else {
        return false;
    };
    let mut restored = false;
    for snap in items {
        if let Some(fence) = config.fences.iter_mut().find(|f| f.id == snap.id) {
            fence.rect = snap.rect;
            fence.collapsed = snap.collapsed;
            restored = true;
        }
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path() -> (PathBuf, PathBuf) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("panedesk-test-{nonce}"));
        let path = dir.join("config.json");
        (dir, path)
    }

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let (dir, path) = temp_config_path();
        let config = create_default_config(FenceRect::new(0, 0, 1920, 1040), 96);
        assert_eq!(config.fences.len(), 3);
        assert!(config.host_native_desktop);

        save_config_atomic(&path, &config).unwrap();
        let loaded = load_config(&path, FenceRect::new(0, 0, 1920, 1040), 96).unwrap();
        assert_eq!(loaded, config);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v1_config_migrates_preserving_portals() {
        let (dir, path) = temp_config_path();
        fs::create_dir_all(&dir).unwrap();
        let legacy_json = r#"{
          "version": 1,
          "hidden_all": false,
          "fences": [
            { "id": "desktop-main", "title": "桌面", "folder_path": "D:\\desktop", "rect": { "x": 100, "y": 20, "width": 380, "height": 480 }, "collapsed": false, "opacity": 140 },
            { "id": "fence-1", "title": "下载", "folder_path": "D:\\Downloads", "rect": { "x": 20, "y": 20, "width": 360, "height": 420 }, "collapsed": false, "opacity": 150 }
          ],
          "snapshots": {}
        }"#;
        fs::write(&path, legacy_json).unwrap();

        let loaded = load_config(&path, FenceRect::new(0, 0, 1920, 1040), 96).unwrap();
        assert_eq!(loaded.version, AppConfig::CURRENT_VERSION);
        assert_eq!(loaded.fences.len(), 4);
        assert_eq!(loaded.fences[3].portal_path(), Some("D:\\Downloads"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_signature_and_snapshot_restore() {
        let single = vec![DisplayMonitorInfo {
            id: "M1".into(),
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
            dpi: 96,
        }];
        let dual = vec![
            DisplayMonitorInfo {
                id: "M2".into(),
                left: 1920,
                top: 0,
                right: 3840,
                bottom: 1040,
                dpi: 96,
            },
            single[0].clone(),
        ];

        let sig_single = build_display_signature(&single);
        let sig_dual = build_display_signature(&dual);
        assert_ne!(sig_single, sig_dual);

        let mut cfg = create_default_config(FenceRect::new(0, 0, 1920, 1040), 96);
        let original_rect = cfg.fences[0].rect;
        record_snapshot(&mut cfg, &sig_single);

        cfg.fences[0].rect = FenceRect::new(2200, 100, 380, 480);
        cfg.fences[0].collapsed = true;
        record_snapshot(&mut cfg, &sig_dual);

        assert!(apply_snapshot(&mut cfg, &sig_single));
        assert_eq!(cfg.fences[0].rect, original_rect);
        assert!(!cfg.fences[0].collapsed);
    }

    #[test]
    fn v2_config_without_icon_size_defaults_to_medium_and_roundtrips() {
        let (dir, path) = temp_config_path();
        fs::create_dir_all(&dir).unwrap();
        let old_v2_json = r#"{
          "version": 2,
          "hidden_all": false,
          "host_native_desktop": true,
          "fences": [],
          "desktop_assignments": {},
          "item_orders": {},
          "snapshots": {}
        }"#;
        fs::write(&path, old_v2_json).unwrap();

        let loaded = load_config(&path, FenceRect::new(0, 0, 1920, 1040), 96).unwrap();
        assert_eq!(loaded.icon_size, IconSize::Medium);

        for size in [IconSize::Small, IconSize::Large] {
            let mut cfg = create_default_config(FenceRect::new(0, 0, 1920, 1040), 96);
            cfg.icon_size = size;
            save_config_atomic(&path, &cfg).unwrap();
            let reloaded = load_config(&path, FenceRect::new(0, 0, 1920, 1040), 96).unwrap();
            assert_eq!(reloaded.icon_size, size);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
