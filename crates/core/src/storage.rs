use crate::layout::dpi_scale;
use crate::model::{AppConfig, DisplayMonitorInfo, FenceConfig, FenceLayoutSnapshot, FenceRect};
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

/// 生成首次启动时的默认配置（包含一个位于主屏右上区域的「桌面」盒子）。
pub fn create_default_config(desktop_path: &str, work_area: FenceRect, dpi: u32) -> AppConfig {
    let scale = dpi_scale(dpi);
    let width = (380.0 * scale).round() as i32;
    let height = (480.0 * scale).round() as i32;
    let margin = (24.0 * scale).round() as i32;
    let x = (work_area.right() - width - margin).max(work_area.x);
    let y = work_area.y + margin;

    let mut config = AppConfig::empty();
    config.fences.push(FenceConfig {
        id: "desktop-main".to_string(),
        title: "桌面".to_string(),
        folder_path: desktop_path.to_string(),
        rect: FenceRect::new(x, y, width, height),
        collapsed: false,
        opacity: 140,
    });
    config
}

/// 从指定路径加载配置；文件不存在或解析失败时返回错误供调用方决定回退默认配置。
pub fn load_config(path: &Path) -> io::Result<AppConfig> {
    let raw = fs::read_to_string(path)?;
    serde_json::from_str(&raw).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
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

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("panedesk-test-{nonce}"));
        let path = dir.join("config.json");

        let config = create_default_config(
            "C:\\Users\\Demo\\Desktop",
            FenceRect::new(0, 0, 1920, 1040),
            96,
        );
        save_config_atomic(&path, &config).unwrap();
        let loaded = load_config(&path).unwrap();
        assert_eq!(loaded, config);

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

        let mut cfg = create_default_config("C:\\Desktop", FenceRect::new(0, 0, 1920, 1040), 96);
        let original_rect = cfg.fences[0].rect;
        record_snapshot(&mut cfg, &sig_single);

        cfg.fences[0].rect = FenceRect::new(2200, 100, 380, 480);
        cfg.fences[0].collapsed = true;
        record_snapshot(&mut cfg, &sig_dual);

        assert!(apply_snapshot(&mut cfg, &sig_single));
        assert_eq!(cfg.fences[0].rect, original_rect);
        assert!(!cfg.fences[0].collapsed);
    }
}
