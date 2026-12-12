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

/// Classify a serial line using custom banner prefixes (for example from `BannerSpec`).
pub fn classify_banner_with_prefixes(line: &str, prefixes: &[&str]) -> BannerKind {
    let mut extracted_token: Option<&str> = None;
    for prefix in prefixes {
        if prefix.is_empty() {
            continue;
        }
        if let Some(idx) = line.find(prefix) {
            let after = line[idx + prefix.len()..]
                .trim_matches(|c: char| c == '\r' || c == '\n')
                .trim();
            extracted_token = after.split_whitespace().next();
            break;
        }
    }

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
