use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// 默认的 GitHub Releases 最新更新清单地址。
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/lzt-T/PaneDesk/releases/latest/download/latest.json";

/// 更新日志无有效面向用户条目时的默认兜底文案。
const DEFAULT_RELEASE_NOTE_TEXT: &str = "常规体验优化与问题修复";

/// 面向用户的更新日志条目类别（用于渲染柔和语义色圆点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseNoteKind {
    Feature,
    Fix,
    Improvement,
    General,
}

/// 清洗后的单条面向用户更新说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNoteItem {
    pub kind: ReleaseNoteKind,
    pub text: String,
}

/// 允许的更新源 HTTPS 域名白名单（含子域名匹配）。
const ALLOWED_UPDATE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "raw.githubusercontent.com",
];

/// GitHub Release 发布的 `latest.json` 更新清单结构。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub installer_url: String,
    pub installer_sha256: String,
    #[serde(default)]
    pub portable_url: String,
    #[serde(default)]
    pub portable_sha256: String,
}

/// 精简语义化版本号（`major.minor.patch` 及预发布标识）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimpleVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_prerelease: bool,
}

/// 解析形如 `v1.2.3`、`1.2.3-rc.1+build.4` 的版本号字符串。
pub fn parse_semver(raw: &str) -> Option<SimpleVersion> {
    let trimmed = raw.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // 先剥离构建元数据 `+...`，再区分预发布标识 `-...`
    let core_and_pre = without_prefix.split('+').next()?;
    let (core, is_prerelease) = match core_and_pre.split_once('-') {
        Some((c, pre)) => (c, !pre.is_empty()),
        None => (core_and_pre, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SimpleVersion {
        major,
        minor,
        patch,
        is_prerelease,
    })
}

/// 判断候选版本是否严格高于当前版本（同版本号时正式版高于预发布版）。
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let cur_key = (cur.major, cur.minor, cur.patch, !cur.is_prerelease);
    let cand_key = (cand.major, cand.minor, cand.patch, !cand.is_prerelease);
    cand_key > cur_key
}

/// 校验更新地址是否为受信任的 GitHub HTTPS 地址。
pub fn validate_update_url(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    ALLOWED_UPDATE_HOSTS.iter().any(|allowed| {
        host == *allowed || host.ends_with(&format!(".{allowed}"))
    })
}

/// 规范化 SHA-256 十六进制摘要（去除首尾空白并转小写），非 64 位十六进制返回 `None`。
pub fn normalize_sha256_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// 格式化更新说明预览：为空时返回默认文案，超长时按字符边界截断并追加省略号。
pub fn format_notes_preview(notes: &str, max_chars: usize) -> String {
    let trimmed = notes.trim();
    if trimmed.is_empty() {
        return DEFAULT_RELEASE_NOTE_TEXT.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

/// 将原始 Release 说明或 commit 列表清洗为面向用户的结构化条目。
pub fn parse_user_release_notes(notes: &str) -> Vec<ReleaseNoteItem> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for raw_line in notes.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_noise_line(trimmed) {
            continue;
        }
        let body = strip_github_pr_suffix(strip_list_marker(trimmed)).trim();
        if body.is_empty() {
            continue;
        }
        let (kind, cleaned) = match classify_commit_prefix(body) {
            // 显式过滤掉 chore/docs/ci/test 等开发流水提交
            Some((None, _)) => continue,
            Some((Some(k), rest)) => (k, rest.trim()),
            None => (ReleaseNoteKind::General, body),
        };
        if cleaned.is_empty() {
            continue;
        }
        if seen.insert(cleaned.to_string()) {
            items.push(ReleaseNoteItem {
                kind,
                text: cleaned.to_string(),
            });
        }
    }

    if items.is_empty() {
        items.push(ReleaseNoteItem {
            kind: ReleaseNoteKind::General,
            text: DEFAULT_RELEASE_NOTE_TEXT.to_string(),
        });
    }
    items
}

fn is_noise_line(line: &str) -> bool {
    if line.starts_with('#') {
        return true;
    }
    if line.len() >= 3 && line.chars().all(|c| matches!(c, '-' | '*' | '_')) {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    lower.starts_with("full changelog:")
        || lower.starts_with("merge pull request")
        || lower.starts_with("merge branch")
}

fn strip_list_marker(line: &str) -> &str {
    let mut s = line.trim_start();
    if matches!(s, "-" | "*" | "+" | "•" | "·") {
        return "";
    }
    for prefix in ["- ", "* ", "+ ", "• ", "· "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    // 处理 `1. xxx` / `2) xxx` 形式的有序列标记
    let digit_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len > 0 {
        let after_digits = &s[digit_len..];
        if let Some(rest) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            s = rest.trim_start();
        }
    }
    s
}

fn strip_github_pr_suffix(line: &str) -> &str {
    let mut s = line.trim_end();
    if let Some(idx) = s.find(" by @") {
        let tail = &s[idx + 5..];
        if tail.contains(" in https://") {
            s = s[..idx].trim_end();
        }
    }
    if let Some(stripped) = s.strip_suffix(')') {
        if let Some(open_idx) = stripped.rfind(" (#") {
            let num_part = &stripped[open_idx + 3..];
            if !num_part.is_empty() && num_part.bytes().all(|b| b.is_ascii_digit()) {
                s = stripped[..open_idx].trim_end();
            }
        }
    }
    s
}

/// 解析行首 Conventional Commit 前缀；返回 `None` 表示普通用户文案。
fn classify_commit_prefix(line: &str) -> Option<(Option<ReleaseNoteKind>, &str)> {
    let type_end = line.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    if type_end == 0 {
        return None;
    }
    let commit_type = &line[..type_end];
    let mut rest = &line[type_end..];
    // 跳过可选作用域 `(scope)`
    if let Some(after_open) = rest.strip_prefix('(') {
        let close = after_open.find(')')?;
        rest = &after_open[close + 1..];
    }
    // 跳过可选破坏性变更标记 `!`
    rest = rest.strip_prefix('!').unwrap_or(rest);
    let body = rest
        .strip_prefix(':')
        .or_else(|| rest.strip_prefix('：'))?;

    let kind = match commit_type.to_ascii_lowercase().as_str() {
        "feat" | "feature" => Some(ReleaseNoteKind::Feature),
        "fix" | "bugfix" | "hotfix" => Some(ReleaseNoteKind::Fix),
        "perf" | "refactor" | "improve" | "opt" => Some(ReleaseNoteKind::Improvement),
        "chore" | "docs" | "doc" | "ci" | "build" | "test" | "tests" | "style" | "release" => None,
        _ => return None,
    };
    Some((kind, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_semver_handles_prefix_and_prerelease() {
        assert_eq!(
            parse_semver("v0.2.1"),
            Some(SimpleVersion {
                major: 0,
                minor: 2,
                patch: 1,
                is_prerelease: false,
            })
        );
        assert_eq!(
            parse_semver("1.0.0-rc.1+build.9"),
            Some(SimpleVersion {
                major: 1,
                minor: 0,
                patch: 0,
                is_prerelease: true,
            })
        );
        assert_eq!(parse_semver("1.2"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("abc"), None);
    }

    #[test]
    fn is_newer_version_compares_correctly() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.9", "0.2.0-rc.1"));
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.2.0", "invalid"));
    }

    #[test]
    fn manifest_serde_roundtrip_and_defaults() {
        let json = r#"{
            "version": "0.2.0",
            "installer_url": "https://github.com/lzt-T/PaneDesk/releases/download/v0.2.0/PaneDesk-Setup-0.2.0.exe",
            "installer_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        }"#;
        let parsed: UpdateManifest = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.notes, "");
        assert_eq!(parsed.portable_url, "");
        assert_eq!(parsed.portable_sha256, "");
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert_eq!(serde_json::from_str::<UpdateManifest>(&serialized).unwrap(), parsed);
    }

    #[test]
    fn validate_update_url_enforces_https_and_allowlist() {
        assert!(validate_update_url(
            "https://github.com/lzt-T/PaneDesk/releases/download/v0.2.0/PaneDesk-Setup-0.2.0.exe"
        ));
        assert!(validate_update_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        ));
        assert!(!validate_update_url("http://github.com/lzt-T/PaneDesk"));
        assert!(!validate_update_url("https://evil.example.com/github.com/file.exe"));
        assert!(!validate_update_url("https://github.com.evil.example/file.exe"));
        assert!(!validate_update_url("https://user@github.com/file.exe"));
    }

    #[test]
    fn normalize_sha256_validates_length_and_hex() {
        let upper = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert_eq!(
            normalize_sha256_hex(&format!("  {upper}\n")),
            Some(upper.to_ascii_lowercase())
        );
        assert_eq!(normalize_sha256_hex("deadbeef"), None);
        assert_eq!(
            normalize_sha256_hex("zz7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            None
        );
    }

    #[test]
    fn format_notes_preview_handles_empty_and_utf8_truncation() {
        assert_eq!(format_notes_preview("  ", 20), "常规体验优化与问题修复");
        assert_eq!(format_notes_preview("修复多屏布局", 10), "修复多屏布局");
        assert_eq!(format_notes_preview("一二三四五六", 4), "一二三四...");
    }

    #[test]
    fn parse_user_release_notes_filters_dev_commits_and_maps_kinds() {
        let raw = r#"
## 更新内容
---
- chore: 发布 v0.2.1
- docs: 新增项目 README 说明文档
- ci(release): 调整构建流水线
- test: 补充布局单测
- feat(ui): 新增图标大小切换菜单 (#12)
- fix: 修复盒子失焦或操作后图标选中态残留问题 by @alice in https://github.com/lzt-T/PaneDesk/pull/15
* perf: 优化拖拽时重绘性能
+ refactor!: 重构配置快照结构
1. 支持开机自动启动
2) 支持开机自动启动
•
Full Changelog: https://github.com/lzt-T/PaneDesk/compare/v0.2.0...v0.2.1
Merge pull request #18 from lzt-T/main
Merge branch 'dev'
"#;
        let items = parse_user_release_notes(raw);
        assert_eq!(
            items,
            vec![
                ReleaseNoteItem {
                    kind: ReleaseNoteKind::Feature,
                    text: "新增图标大小切换菜单".to_string(),
                },
                ReleaseNoteItem {
                    kind: ReleaseNoteKind::Fix,
                    text: "修复盒子失焦或操作后图标选中态残留问题".to_string(),
                },
                ReleaseNoteItem {
                    kind: ReleaseNoteKind::Improvement,
                    text: "优化拖拽时重绘性能".to_string(),
                },
                ReleaseNoteItem {
                    kind: ReleaseNoteKind::Improvement,
                    text: "重构配置快照结构".to_string(),
                },
                ReleaseNoteItem {
                    kind: ReleaseNoteKind::General,
                    text: "支持开机自动启动".to_string(),
                },
            ]
        );
    }

    #[test]
    fn parse_user_release_notes_falls_back_when_empty_or_all_filtered() {
        let fallback = vec![ReleaseNoteItem {
            kind: ReleaseNoteKind::General,
            text: "常规体验优化与问题修复".to_string(),
        }];
        assert_eq!(parse_user_release_notes("   \n\n"), fallback);
        assert_eq!(
            parse_user_release_notes("- chore: bump version\n- docs: fix typo\n"),
            fallback
        );
    }
}
