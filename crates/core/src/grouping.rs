use crate::layout::sort_entries;
use crate::model::{AutoGroupRule, DesktopEntry, FenceConfig, FenceKind};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 默认识别为“常用软件”的扩展名列表。
const APP_EXTENSIONS: &[&str] = &[".lnk", ".exe", ".url", ".appref-ms", ".bat", ".cmd", ".msi"];

/// 将完整路径规范化为稳定的归类键（统一小写）。
pub fn normalize_entry_key(full_path: &str) -> String {
    full_path.to_lowercase()
}

/// 根据文件类型判定桌面条目的默认自动分组规则。
pub fn classify_default_rule(entry: &DesktopEntry) -> AutoGroupRule {
    if entry.is_dir {
        return AutoGroupRule::Folders;
    }
    let lower = entry.name.to_ascii_lowercase();
    if APP_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return AutoGroupRule::Apps;
    }
    AutoGroupRule::Files
}

/// 将合并后的桌面条目严格划分到唯一的桌面分组盒中，保证永不重复且永不遗漏。
pub fn partition_desktop_entries(
    entries: &[DesktopEntry],
    fences: &[FenceConfig],
    assignments: &BTreeMap<String, String>,
) -> HashMap<String, Vec<DesktopEntry>> {
    let mut result: HashMap<String, Vec<DesktopEntry>> = HashMap::new();
    let group_fences: Vec<(&str, AutoGroupRule)> = fences
        .iter()
        .filter_map(|f| match f.kind {
            FenceKind::DesktopGroup { rule } => {
                result.entry(f.id.clone()).or_default();
                Some((f.id.as_str(), rule))
            }
            FenceKind::FolderPortal { .. } => None,
        })
        .collect();

    if group_fences.is_empty() {
        return result;
    }

    let valid_ids: HashSet<&str> = group_fences.iter().map(|(id, _)| *id).collect();
    let catch_all_id = group_fences
        .iter()
        .find(|(_, rule)| *rule == AutoGroupRule::CatchAll)
        .map(|(id, _)| *id)
        .unwrap_or(group_fences[0].0);

    for entry in entries {
        let key = normalize_entry_key(&entry.full_path);
        let target_id = assignments
            .get(&key)
            .map(String::as_str)
            .filter(|id| valid_ids.contains(id))
            .or_else(|| {
                let desired = classify_default_rule(entry);
                group_fences
                    .iter()
                    .find(|(_, rule)| *rule == desired)
                    .map(|(id, _)| *id)
            })
            .unwrap_or(catch_all_id);

        if let Some(bucket) = result.get_mut(target_id) {
            bucket.push(entry.clone());
        }
    }

    for bucket in result.values_mut() {
        sort_entries(bucket);
    }
    result
}

/// 将指定桌面条目手动绑定到目标桌面分组盒。
pub fn assign_entry_to_fence(
    assignments: &mut BTreeMap<String, String>,
    full_path: &str,
    target_fence_id: &str,
) {
    assignments.insert(normalize_entry_key(full_path), target_fence_id.to_string());
}

/// 删除盒子后清理指向该盒子的手动绑定，使条目自动回流至默认分组或兜底盒。
pub fn cleanup_assignments_for_removed_fence(
    assignments: &mut BTreeMap<String, String>,
    removed_fence_id: &str,
) {
    assignments.retain(|_, fence_id| fence_id != removed_fence_id);
}

/// 按自定义顺序稳定排列条目；未出现在顺序表中的新条目保持默认顺序追加到末尾。
pub fn apply_custom_order(entries: &mut [DesktopEntry], custom_order: &[String]) {
    if custom_order.is_empty() {
        return;
    }
    let rank: HashMap<&str, usize> = custom_order
        .iter()
        .enumerate()
        .map(|(idx, key)| (key.as_str(), idx))
        .collect();
    entries.sort_by_key(|entry| {
        let key = normalize_entry_key(&entry.full_path);
        rank.get(key.as_str()).copied().unwrap_or(usize::MAX)
    });
}

/// 同盒拖拽重排：将 `from_index` 直接移动到最终目标槽位 `target_index`（`0..len`）。
pub fn reorder_fence_entries(
    item_orders: &mut BTreeMap<String, Vec<String>>,
    fence_id: &str,
    current_paths: &[String],
    from_index: usize,
    target_index: usize,
) -> bool {
    let len = current_paths.len();
    if from_index >= len || target_index >= len || from_index == target_index {
        return false;
    }

    let mut order: Vec<String> = current_paths
        .iter()
        .map(|p| normalize_entry_key(p))
        .collect();
    let moved = order.remove(from_index);
    order.insert(target_index, moved);
    item_orders.insert(fence_id.to_string(), order);
    true
}

/// 将新条目按指定槽位写入目标盒子的自定义顺序表。
pub fn insert_entry_into_order(
    item_orders: &mut BTreeMap<String, Vec<String>>,
    fence_id: &str,
    current_paths: &[String],
    new_path: &str,
    insert_index: Option<usize>,
) {
    let new_key = normalize_entry_key(new_path);
    let mut order: Vec<String> = current_paths
        .iter()
        .map(|p| normalize_entry_key(p))
        .filter(|k| k != &new_key)
        .collect();
    let pos = insert_index.unwrap_or(order.len()).min(order.len());
    order.insert(pos, new_key);
    item_orders.insert(fence_id.to_string(), order);
}

/// 从指定盒子的自定义顺序表中移除某个条目的归一化路径。
pub fn remove_entry_from_order(
    item_orders: &mut BTreeMap<String, Vec<String>>,
    fence_id: &str,
    removed_path: &str,
) {
    let key = normalize_entry_key(removed_path);
    if let Some(order) = item_orders.get_mut(fence_id) {
        order.retain(|k| k != &key);
        if order.is_empty() {
            item_orders.remove(fence_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FenceRect;

    fn make_group(id: &str, title: &str, rule: AutoGroupRule) -> FenceConfig {
        FenceConfig {
            id: id.into(),
            title: title.into(),
            kind: FenceKind::DesktopGroup { rule },
            rect: FenceRect::new(0, 0, 300, 300),
            collapsed: false,
            opacity: 140,
        }
    }

    #[test]
    fn auto_partition_routes_all_entries_without_duplicates() {
        let fences = vec![
            make_group("apps", "常用软件", AutoGroupRule::Apps),
            make_group("folders", "文件夹", AutoGroupRule::Folders),
            make_group("files", "文件与资料", AutoGroupRule::CatchAll),
            FenceConfig {
                id: "portal".into(),
                title: "下载".into(),
                kind: FenceKind::FolderPortal {
                    folder_path: "D:\\Downloads".into(),
                },
                rect: FenceRect::new(0, 0, 300, 300),
                collapsed: false,
                opacity: 140,
            },
        ];
        let entries = vec![
            DesktopEntry::new("Code.lnk".into(), "D:\\desktop\\Code.lnk".into(), false),
            DesktopEntry::new("tool.exe".into(), "D:\\desktop\\tool.exe".into(), false),
            DesktopEntry::new("Work".into(), "D:\\desktop\\Work".into(), true),
            DesktopEntry::new("notes.md".into(), "D:\\desktop\\notes.md".into(), false),
        ];

        let grouped = partition_desktop_entries(&entries, &fences, &BTreeMap::new());
        assert_eq!(grouped["apps"].len(), 2);
        assert_eq!(grouped["folders"].len(), 1);
        assert_eq!(grouped["files"].len(), 1);
        assert!(!grouped.contains_key("portal"));

        let total: usize = grouped.values().map(Vec::len).sum();
        assert_eq!(total, entries.len());
    }

    #[test]
    fn manual_assignment_overrides_rule_and_cleans_up_on_remove() {
        let fences = vec![
            make_group("apps", "常用软件", AutoGroupRule::Apps),
            make_group("files", "文件与资料", AutoGroupRule::CatchAll),
        ];
        let entries = vec![DesktopEntry::new(
            "App.lnk".into(),
            "D:\\desktop\\App.lnk".into(),
            false,
        )];
        let mut assignments = BTreeMap::new();
        assign_entry_to_fence(&mut assignments, "D:\\Desktop\\app.lnk", "files");

        let grouped = partition_desktop_entries(&entries, &fences, &assignments);
        assert!(grouped["apps"].is_empty());
        assert_eq!(grouped["files"].len(), 1);

        cleanup_assignments_for_removed_fence(&mut assignments, "files");
        let after = partition_desktop_entries(&entries, &fences, &assignments);
        assert_eq!(after["apps"].len(), 1);
        assert!(after["files"].is_empty());
    }

    #[test]
    fn custom_order_and_reorder_operations() {
        let mut entries = vec![
            DesktopEntry::new("a.txt".into(), "C:\\D\\a.txt".into(), false),
            DesktopEntry::new("b.txt".into(), "C:\\D\\b.txt".into(), false),
            DesktopEntry::new("c.txt".into(), "C:\\D\\c.txt".into(), false),
            DesktopEntry::new("d.txt".into(), "C:\\D\\d.txt".into(), false),
        ];
        // 未出现在顺序表中的 d.txt 应保持在末尾，a.txt 排在 c.txt 之后
        let custom = vec!["c:\\d\\c.txt".to_string(), "c:\\d\\a.txt".to_string()];
        apply_custom_order(&mut entries, &custom);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["c.txt", "a.txt", "b.txt", "d.txt"]);

        let mut orders = BTreeMap::new();
        let current = vec![
            "C:\\D\\a.txt".to_string(),
            "C:\\D\\b.txt".to_string(),
            "C:\\D\\c.txt".to_string(),
        ];

        // 原位移动或越界返回 false
        assert!(!reorder_fence_entries(&mut orders, "f1", &current, 1, 1));
        assert!(!reorder_fence_entries(&mut orders, "f1", &current, 1, 3));
        assert!(orders.is_empty());

        // 后移：0 -> 直接目标槽位 2（末尾）
        assert!(reorder_fence_entries(&mut orders, "f1", &current, 0, 2));
        assert_eq!(
            orders["f1"],
            vec!["c:\\d\\b.txt", "c:\\d\\c.txt", "c:\\d\\a.txt"]
        );

        // 前移：2 -> 直接目标槽位 0（最前）
        assert!(reorder_fence_entries(&mut orders, "f1", &current, 2, 0));
        assert_eq!(
            orders["f1"],
            vec!["c:\\d\\c.txt", "c:\\d\\a.txt", "c:\\d\\b.txt"]
        );

        // 跨盒按首/中/尾插入
        insert_entry_into_order(&mut orders, "f2", &current, "C:\\D\\X.txt", Some(0));
        assert_eq!(orders["f2"][0], "c:\\d\\x.txt");
        insert_entry_into_order(&mut orders, "f2", &current, "C:\\D\\Y.txt", Some(2));
        assert_eq!(orders["f2"][2], "c:\\d\\y.txt");
        insert_entry_into_order(&mut orders, "f2", &current, "C:\\D\\Z.txt", None);
        assert_eq!(orders["f2"].last().map(String::as_str), Some("c:\\d\\z.txt"));

        // 移除清理
        remove_entry_from_order(&mut orders, "f2", "C:\\D\\Z.txt");
        assert!(!orders["f2"].iter().any(|k| k == "c:\\d\\z.txt"));
        remove_entry_from_order(&mut orders, "f1", "C:\\D\\a.txt");
        remove_entry_from_order(&mut orders, "f1", "C:\\D\\b.txt");
        remove_entry_from_order(&mut orders, "f1", "C:\\D\\c.txt");
        assert!(!orders.contains_key("f1"));
    }
}
