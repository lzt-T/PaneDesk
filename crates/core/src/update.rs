use serde::{Deserialize, Serialize};

/// 默认的 GitHub Releases 最新更新清单地址。
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/lzt-T/PaneDesk/releases/latest/download/latest.json";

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
        return "常规体验优化与问题修复".to_string();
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
}
