use crate::config::SourceConfig;
use crate::traits::{http_get_checked, is_strict_release_tag, HttpError, HttpTransport};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

pub const MAX_RELEASES_API_BYTES: u64 = 1024 * 1024;
pub const ASSET_MANIFEST: &str = "manifest.json";
pub const ASSET_SIGNATURE: &str = "manifest.json.minisig";
pub const ASSET_FIRMWARE: &str = "firmware.bin";

#[derive(Debug, Error)]
pub enum ReleaseError {
    #[error("HTTP error while querying releases: {0}")]
    Http(#[from] HttpError),
    #[error("failed to parse GitHub releases JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("release '{tag}' is missing required asset '{asset}'")]
    MissingAsset { tag: String, asset: &'static str },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedRelease {
    pub tag: String,
    pub version: Version,
    pub manifest_url: String,
    pub signature_url: String,
    pub firmware_url: String,
    pub firmware_asset_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollReleasesOutcome {
    NotModified {
        etag: Option<String>,
    },
    Selected {
        release: Option<SelectedRelease>,
        etag: Option<String>,
    },
}

pub fn releases_api_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{repo}/releases?per_page=30")
}

/// Poll GitHub releases using `If-None-Match` when an ETag is cached, then choose the highest
/// eligible semver release matching strict `vMAJOR.MINOR.PATCH` rules.
pub fn poll_latest_release(
    transport: &dyn HttpTransport,
    source: &SourceConfig,
    cached_etag: Option<&str>,
    github_token: Option<&str>,
) -> Result<PollReleasesOutcome, ReleaseError> {
    let url = releases_api_url(&source.repo);
    let mut headers = vec![
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];
    if let Some(etag) = cached_etag {
        if !etag.trim().is_empty() {
            headers.push(("If-None-Match", etag));
        }
    }

    let resp = http_get_checked(
        transport,
        &url,
        &headers,
        github_token,
        &source.allowed_hosts,
        Duration::from_secs(source.request_timeout_s),
        MAX_RELEASES_API_BYTES,
    )?;

    if resp.status == 304 {
        return Ok(PollReleasesOutcome::NotModified {
            etag: resp.etag.or_else(|| cached_etag.map(ToString::to_string)),
        });
    }

    let releases: Vec<GitHubRelease> = serde_json::from_slice(&resp.body)?;
    let selected = select_highest_release(&releases, source.allow_prerelease)?;
    Ok(PollReleasesOutcome::Selected {
        release: selected,
        etag: resp.etag,
    })
}

/// Select the highest semver release (never newest by array position or publish date) from
/// `releases`, ignoring drafts, disallowed prereleases, and non-matching tags.
pub fn select_highest_release(
    releases: &[GitHubRelease],
    allow_prerelease: bool,
) -> Result<Option<SelectedRelease>, ReleaseError> {
    let mut best: Option<(Version, &GitHubRelease)> = None;

    for rel in releases {
        if rel.draft {
            continue;
        }
        if rel.prerelease && !allow_prerelease {
            continue;
        }
        if !is_strict_release_tag(&rel.tag_name) {
            continue;
        }
        let Ok(ver) = Version::parse(&rel.tag_name[1..]) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((cur_ver, _)) => ver > *cur_ver,
        };
        if replace {
            best = Some((ver, rel));
        }
    }

    let Some((version, rel)) = best else {
        return Ok(None);
    };

    let find_asset = |name: &'static str| -> Result<&GitHubAsset, ReleaseError> {
        rel.assets
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| ReleaseError::MissingAsset {
                tag: rel.tag_name.clone(),
                asset: name,
            })
    };

    let manifest = find_asset(ASSET_MANIFEST)?;
    let signature = find_asset(ASSET_SIGNATURE)?;
    let firmware = find_asset(ASSET_FIRMWARE)?;

    Ok(Some(SelectedRelease {
        tag: rel.tag_name.clone(),
        version,
        manifest_url: manifest.browser_download_url.clone(),
        signature_url: signature.browser_download_url.clone(),
        firmware_url: firmware.browser_download_url.clone(),
        firmware_asset_size: firmware.size,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::fakes::{FakeHttpEntry, FakeHttpTransport};

    fn make_release(tag: &str, draft: bool, prerelease: bool) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_string(),
            draft,
            prerelease,
            assets: vec![
                GitHubAsset {
                    name: ASSET_MANIFEST.to_string(),
                    browser_download_url: format!(
                        "https://github.com/STAKXX002/AA_NS_STM32/releases/download/{tag}/manifest.json"
                    ),
                    size: 311,
                },
                GitHubAsset {
                    name: ASSET_SIGNATURE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/STAKXX002/AA_NS_STM32/releases/download/{tag}/manifest.json.minisig"
                    ),
                    size: 308,
                },
                GitHubAsset {
                    name: ASSET_FIRMWARE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/STAKXX002/AA_NS_STM32/releases/download/{tag}/firmware.bin"
                    ),
                    size: 29248,
                },
            ],
        }
    }

    #[test]
    fn selects_highest_semver_ignoring_drafts_prereleases_and_bad_tags() {
        // Put v0.10.0 AFTER v0.2.0 and include higher-looking drafts/prereleases/bad tags first.
        let list = vec![
            make_release("v9.9.9", true, false),      // draft -> ignored
            make_release("v8.0.0", false, true),      // prerelease -> ignored
            make_release("v7.0.0-rc1", false, false), // non-strict tag -> ignored
            make_release("nightly", false, false),    // bad tag -> ignored
            make_release("v0.2.0", false, false),     // lower semver, listed first
            make_release("v0.10.0", false, false),    // highest valid semver!
            make_release("v0.9.9", false, false),
        ];

        let selected = select_highest_release(&list, false).unwrap().unwrap();
        assert_eq!(selected.tag, "v0.10.0");
        assert_eq!(selected.version, Version::new(0, 10, 0));

        // When allow_prerelease is true, v8.0.0 becomes eligible.
        let selected_pre = select_highest_release(&list, true).unwrap().unwrap();
        assert_eq!(selected_pre.tag, "v8.0.0");
    }

    #[test]
    fn poll_handles_304_not_modified_and_etag() {
        let source = SourceConfig::default();
        let fake = FakeHttpTransport::new();
        let url = releases_api_url(&source.repo);

        let body = serde_json::to_vec(&vec![make_release("v0.1.0", false, false)]).unwrap();
        fake.push_response(
            &url,
            Ok(FakeHttpEntry {
                status: 200,
                etag: Some("W/\"etag-1\"".to_string()),
                location: None,
                body,
            }),
        );
        let first = poll_latest_release(&fake, &source, None, None).unwrap();
        let PollReleasesOutcome::Selected { release, etag } = first else {
            panic!("expected Selected");
        };
        assert_eq!(release.unwrap().tag, "v0.1.0");
        assert_eq!(etag.as_deref(), Some("W/\"etag-1\""));

        fake.push_response(&url, Ok(FakeHttpEntry::not_modified("W/\"etag-1\"")));
        let second = poll_latest_release(&fake, &source, etag.as_deref(), None).unwrap();
        assert!(matches!(second, PollReleasesOutcome::NotModified { .. }));

        let reqs = fake.recorded_requests.borrow();
        assert!(reqs[1]
            .1
            .iter()
            .any(|(k, v)| k == "If-None-Match" && v == "W/\"etag-1\""));
    }

    #[test]
    fn missing_asset_returns_typed_error() {
        let mut rel = make_release("v0.1.0", false, false);
        rel.assets.retain(|a| a.name != ASSET_SIGNATURE);
        let err = select_highest_release(&[rel], false).unwrap_err();
        assert!(matches!(
            err,
            ReleaseError::MissingAsset {
                asset: ASSET_SIGNATURE,
                ..
            }
        ));
    }
}
