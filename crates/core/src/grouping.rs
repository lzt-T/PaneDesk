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
}
