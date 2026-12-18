use serde::{Deserialize, Serialize};

/// Classification of a firmware serial boot banner used by StakHAL and future OTA acceptance logic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BannerKind {
    Release(String),
    Dev(String),
    Dirty,
    Unknown,
}

const DEFAULT_BANNER_PREFIXES: &[&str] = &["AA_BUILD:", "STAKHAL_BUILD:"];

fn is_exact_semver_tag(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [major, minor, patch]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_git_describe_dev(token: &str) -> bool {
    let Some((before_g, hash)) = token.rsplit_once("-g") else {
        return false;
    };
    if !(4..=64).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some((tag, count)) = before_g.rsplit_once('-') else {
        return false;
    };
    !tag.is_empty() && !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit())
}

fn is_bare_commit_hash(token: &str) -> bool {
    (6..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Find a matching `BannerSpec` prefix inside `line` and return the trimmed trailing slice.
pub fn extract_banner_after_prefix<'a>(line: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let trimmed = line.trim();
    for prefix in prefixes {
        if prefix.is_empty() {
            continue;
        }
        if let Some(idx) = trimmed.find(prefix) {
            return Some(trimmed[idx + prefix.len()..].trim());
        }
    }
    None
}

/// Extract and trim the banner value after any matching `BannerSpec` prefix,
/// or return the trimmed input verbatim when no prefix is present (bare value form).
pub fn extract_banner_value<'a>(input: &'a str, prefixes: &[&str]) -> &'a str {
    let trimmed = input.trim();
    extract_banner_after_prefix(trimmed, prefixes).unwrap_or(trimmed)
}

/// Normalize both `actual` and `expected` by stripping any matching `BannerSpec` prefix
/// and surrounding whitespace, then compare the resulting banner values.
pub fn banner_values_match(actual: &str, expected: &str, prefixes: &[&str]) -> bool {
    let actual_val = extract_banner_value(actual, prefixes);
    let expected_val = extract_banner_value(expected, prefixes);
    !actual_val.is_empty() && actual_val == expected_val
}

/// Classify a serial line using custom banner prefixes (for example from `BannerSpec`).
pub fn classify_banner_with_prefixes(line: &str, prefixes: &[&str]) -> BannerKind {
    let extracted_token = extract_banner_after_prefix(line, prefixes)
        .and_then(|after| after.split_whitespace().next());

    let Some(token) = extracted_token else {
        return BannerKind::Unknown;
    };

    if token.is_empty() {
        return BannerKind::Unknown;
    }

    if token.ends_with("-dirty") {
        return BannerKind::Dirty;
    }

    if is_exact_semver_tag(token) {
        return BannerKind::Release(token.to_string());
    }

    if is_git_describe_dev(token) || is_bare_commit_hash(token) {
        return BannerKind::Dev(token.to_string());
    }

    BannerKind::Unknown
}

/// Classify a serial boot banner line (`AA_BUILD: <describe>` or `STAKHAL_BUILD: <describe>`).
pub fn classify_banner(line: &str) -> BannerKind {
    classify_banner_with_prefixes(line, DEFAULT_BANNER_PREFIXES)
}
