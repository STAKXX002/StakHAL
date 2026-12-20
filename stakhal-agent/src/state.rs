use crate::traits::validate_state_artifact_path;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const STATE_FILENAME: &str = "state.json";
pub const STATUS_FILENAME: &str = "status.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentPhase {
    #[default]
    Idle,
    Staged,
    RolledBack,
    Blocked,
    Failed,
}

impl AgentPhase {
    pub fn as_human_str(self) -> &'static str {
        match self {
            AgentPhase::Idle => "idle",
            AgentPhase::Staged => "staged",
            AgentPhase::RolledBack => "rolled back",
            AgentPhase::Blocked => "blocked",
            AgentPhase::Failed => "failed (manual recovery required)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastGoodRecord {
    pub tag: String,
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedRecord {
    pub tag: String,
    pub firmware_path: PathBuf,
    pub manifest_path: PathBuf,
    pub signature_path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub tag: String,
    pub outcome: String,
    pub cli_exit_code: Option<i32>,
    pub time: String,
}

/// Cached metadata for the best release candidate seen on the last 200 poll.
/// Stored together with `etag` so a subsequent `304 Not Modified` can still stage
/// or install a verified candidate that was not yet acted upon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedCandidate {
    pub tag: String,
    pub verified: bool,
    pub manifest_url: String,
    pub signature_url: String,
    pub firmware_url: String,
    pub firmware_asset_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_decision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentState {
    pub installed_tag: Option<String>,
    pub last_good: Option<LastGoodRecord>,
    pub staged: Option<StagedRecord>,
    pub etag: Option<String>,
    #[serde(default)]
    pub cached_candidate: Option<CachedCandidate>,
    #[serde(default)]
    pub last_poll_time: Option<String>,
    #[serde(default)]
    pub last_poll_result: Option<String>,
    pub failed_tags: Vec<String>,
    pub blocked_count: u32,
    pub last_attempt: Option<AttemptRecord>,
    pub phase: AgentPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub phase: AgentPhase,
    pub installed_tag: Option<String>,
    pub staged_tag: Option<String>,
    pub last_good: Option<LastGoodRecord>,
    #[serde(default)]
    pub etag_cached: bool,
    #[serde(default)]
    pub last_poll_time: Option<String>,
    #[serde(default)]
    pub last_poll_result: Option<String>,
    pub failed_tags: Vec<String>,
    pub blocked_count: u32,
    pub last_attempt: Option<AttemptRecord>,
}

impl From<&AgentState> for AgentStatus {
    fn from(s: &AgentState) -> Self {
        Self {
            phase: s.phase,
            installed_tag: s.installed_tag.clone(),
            staged_tag: s.staged.as_ref().map(|r| r.tag.clone()),
            last_good: s.last_good.clone(),
            etag_cached: s.etag.as_deref().is_some_and(|e| !e.trim().is_empty()),
            last_poll_time: s.last_poll_time.clone(),
            last_poll_result: s.last_poll_result.clone(),
            failed_tags: s.failed_tags.clone(),
            blocked_count: s.blocked_count,
            last_attempt: s.last_attempt.clone(),
        }
    }
}

#[derive(Debug, Error)]
pub enum StateError {
    #[error("state I/O error at '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse state JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("simulated crash before rename")]
    SimulatedCrash,
    #[error("invalid path inside state_dir: {0}")]
    InvalidPath(#[from] crate::traits::CliError),
}

pub fn load_state(state_dir: &Path) -> Result<AgentState, StateError> {
    let path = state_dir.join(STATE_FILENAME);
    if !path.is_file() {
        return Ok(AgentState::default());
    }
    let raw = fs::read_to_string(&path).map_err(|source| StateError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn save_state_and_status(state_dir: &Path, state: &AgentState) -> Result<(), StateError> {
    let state_bytes = serde_json::to_vec_pretty(state)?;
    write_atomic(&state_dir.join(STATE_FILENAME), &state_bytes)?;
    let status: AgentStatus = state.into();
    let status_bytes = serde_json::to_vec_pretty(&status)?;
    write_atomic(&state_dir.join(STATUS_FILENAME), &status_bytes)?;
    Ok(())
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StateError> {
    write_atomic_with_hook(path, bytes, |_| Ok(()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncTarget {
    File,
    Dir,
}

/// Atomically persist `bytes` to `path` using temp write + fsync + rename + parent directory fsync.
pub fn write_atomic_with_hook<F>(
    path: &Path,
    bytes: &[u8],
    before_rename: F,
) -> Result<(), StateError>
where
    F: FnOnce(&Path) -> Result<(), StateError>,
{
    write_atomic_with_sync_observer(path, bytes, before_rename, &mut |_target, _p, file| {
        file.sync_all()
    })
}

pub fn write_atomic_with_sync_observer<F>(
    path: &Path,
    bytes: &[u8],
    before_rename: F,
    sync_fn: &mut dyn FnMut(SyncTarget, &Path, &File) -> std::io::Result<()>,
) -> Result<(), StateError>
where
    F: FnOnce(&Path) -> Result<(), StateError>,
{
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| StateError::Io {
        path: parent.display().to_string(),
        source,
    })?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));

    {
        let mut file = File::create(&tmp).map_err(|source| StateError::Io {
            path: tmp.display().to_string(),
            source,
        })?;
        file.write_all(bytes).map_err(|source| StateError::Io {
            path: tmp.display().to_string(),
            source,
        })?;
        sync_fn(SyncTarget::File, &tmp, &file).map_err(|source| StateError::Io {
            path: tmp.display().to_string(),
            source,
        })?;
    }

    before_rename(&tmp)?;

    fs::rename(&tmp, path).map_err(|source| StateError::Io {
        path: path.display().to_string(),
        source,
    })?;

    #[cfg(unix)]
    {
        let dir_handle = File::open(parent).map_err(|source| StateError::Io {
            path: parent.display().to_string(),
            source,
        })?;
        sync_fn(SyncTarget::Dir, parent, &dir_handle).map_err(|source| StateError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }

    Ok(())
}

/// Write a verified release into `<state_dir>/staging/<tag>/` atomically.
pub fn stage_release_files(
    state_dir: &Path,
    tag: &str,
    manifest_raw: &[u8],
    signature_raw: &[u8],
    firmware: &[u8],
    sha256: &str,
) -> Result<StagedRecord, StateError> {
    let tag_dir = validate_state_artifact_path(state_dir, &state_dir.join("staging").join(tag))?;
    fs::create_dir_all(&tag_dir).map_err(|source| StateError::Io {
        path: tag_dir.display().to_string(),
        source,
    })?;

    let manifest_path = tag_dir.join("manifest.json");
    let signature_path = tag_dir.join("manifest.json.minisig");
    let firmware_path = tag_dir.join("firmware.bin");

    write_atomic(&manifest_path, manifest_raw)?;
    write_atomic(&signature_path, signature_raw)?;
    write_atomic(&firmware_path, firmware)?;

    Ok(StagedRecord {
        tag: tag.to_string(),
        firmware_path,
        manifest_path,
        signature_path,
        sha256: sha256.to_string(),
    })
}

/// Copy a verified firmware binary into `<state_dir>/last-good/<tag>/firmware.bin`.
pub fn store_last_good_image(
    state_dir: &Path,
    tag: &str,
    firmware: &[u8],
    sha256: &str,
) -> Result<LastGoodRecord, StateError> {
    let dir = validate_state_artifact_path(state_dir, &state_dir.join("last-good").join(tag))?;
    fs::create_dir_all(&dir).map_err(|source| StateError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    let path = dir.join("firmware.bin");
    write_atomic(&path, firmware)?;
    Ok(LastGoodRecord {
        tag: tag.to_string(),
        path,
        sha256: sha256.to_string(),
    })
}

/// Remove old directories under `staging/` and `last-good/` so only the active staged release
/// and active `last_good` image are kept on disk.
pub fn cleanup_old_images(state_dir: &Path, state: &AgentState) {
    let keep_staging = state.staged.as_ref().map(|s| s.tag.as_str());
    cleanup_subdir(&state_dir.join("staging"), keep_staging);

    let keep_last_good = state.last_good.as_ref().map(|l| l.tag.as_str());
    cleanup_subdir(&state_dir.join("last-good"), keep_last_good);
}

fn cleanup_subdir(root: &Path, keep_name: Option<&str>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if keep_name == Some(name) {
                continue;
            }
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_crash_between_temp_write_and_rename_preserves_old_state() {
        let tmp = tempfile::tempdir().unwrap();
        let initial = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            ..Default::default()
        };
        save_state_and_status(tmp.path(), &initial).unwrap();

        let mut updated = initial.clone();
        updated.installed_tag = Some("v0.2.0".to_string());
        let bytes = serde_json::to_vec_pretty(&updated).unwrap();

        let err = write_atomic_with_hook(&tmp.path().join(STATE_FILENAME), &bytes, |tmp_file| {
            assert!(tmp_file.is_file());
            Err(StateError::SimulatedCrash)
        })
        .unwrap_err();
        assert!(matches!(err, StateError::SimulatedCrash));

        let loaded = load_state(tmp.path()).unwrap();
        assert_eq!(loaded.installed_tag.as_deref(), Some("v0.1.0"));
    }

    #[test]
    fn cleanup_keeps_only_active_last_good_and_staged_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        stage_release_files(tmp.path(), "v0.1.0", b"m1", b"s1", b"f1", &"1".repeat(64)).unwrap();
        let staged =
            stage_release_files(tmp.path(), "v0.2.0", b"m2", b"s2", b"f2", &"2".repeat(64))
                .unwrap();
        store_last_good_image(tmp.path(), "v0.0.9", b"old", &"0".repeat(64)).unwrap();
        let lg = store_last_good_image(tmp.path(), "v0.1.0", b"good", &"1".repeat(64)).unwrap();

        let state = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            last_good: Some(lg),
            staged: Some(staged),
            ..Default::default()
        };
        cleanup_old_images(tmp.path(), &state);

        assert!(!tmp.path().join("staging/v0.1.0").exists());
        assert!(tmp.path().join("staging/v0.2.0/firmware.bin").is_file());
        assert!(!tmp.path().join("last-good/v0.0.9").exists());
        assert!(tmp.path().join("last-good/v0.1.0/firmware.bin").is_file());
    }

    #[test]
    fn write_atomic_fsyncs_temp_file_and_parent_directory_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join(STATE_FILENAME);
        let initial = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            ..Default::default()
        };
        let bytes = serde_json::to_vec_pretty(&initial).unwrap();

        let mut events: Vec<(SyncTarget, PathBuf)> = Vec::new();
        let mut saw_target_before_rename = true;
        write_atomic_with_sync_observer(
            &target,
            &bytes,
            |_tmp_path| {
                saw_target_before_rename = target.exists();
                Ok(())
            },
            &mut |sync_target, path, file| {
                events.push((sync_target, path.to_path_buf()));
                if sync_target == SyncTarget::Dir {
                    assert!(target.exists(), "dir fsync must happen AFTER rename");
                }
                file.sync_all()
            },
        )
        .unwrap();

        assert!(!saw_target_before_rename);
        assert!(target.is_file());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, SyncTarget::File);
        assert_ne!(events[0].1, target);
        assert_eq!(events[1].0, SyncTarget::Dir);
        assert_eq!(events[1].1, tmp.path());
    }
}
