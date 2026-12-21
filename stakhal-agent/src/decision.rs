use crate::config::{AgentConfig, PolicyConfig, PolicyMode};
use crate::state::{AgentPhase, AgentState};
use crate::traits::{is_strict_release_tag, CliExecResult, CliRunner};
use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardBannerStatus {
    Release { version: Version, tag: String },
    NonRelease { kind_label: String, value: String },
    Unresponsive { reason: String },
    CliError { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum UpdateDecision {
    ProceedToUpdate,
    UpToDate {
        running_tag: String,
    },
    RefuseDowngrade {
        running_tag: String,
        candidate_tag: String,
    },
    RefuseNonRelease {
        kind_label: String,
        value: String,
    },
    DeferUnresponsive {
        reason: String,
    },
    DeferCliError {
        reason: String,
    },
    RefuseMissingLastGood,
    SkipFailedTag {
        tag: String,
    },
    BlockedUntilIntervention {
        blocked_count: u32,
    },
    TerminalFailed,
}

impl UpdateDecision {
    /// Format a decision as a concise, human-readable message for operators.
    pub fn format_human(&self, candidate_tag: &str, mode: PolicyMode) -> String {
        match self {
            UpdateDecision::ProceedToUpdate => match mode {
                PolicyMode::Manual => format!(
                    "{candidate_tag} is available and verified (signature, sha256, mcu, preset). Mode is manual: run `stakhal-agent apply`"
                ),
                PolicyMode::Auto => format!(
                    "{candidate_tag} is available and verified (signature, sha256, mcu, preset). Mode is auto: the daemon will install it"
                ),
            },
            UpdateDecision::UpToDate { running_tag } => {
                format!("up to date: the board runs {running_tag}")
            }
            UpdateDecision::RefuseDowngrade {
                running_tag,
                candidate_tag,
            } => format!(
                "refused: {candidate_tag} is older than running {running_tag} (allow_downgrade is off)"
            ),
            UpdateDecision::RefuseNonRelease { kind_label, value } => {
                let kind_desc = match kind_label.as_str() {
                    "Dev" => "a development build",
                    "Dirty" => "a dirty build",
                    _ => "an unrecognized build",
                };
                if value.is_empty() {
                    format!("refused: the board runs {kind_desc} (replace_dev_builds is off)")
                } else {
                    format!(
                        "refused: the board runs {kind_desc} [{value}] (replace_dev_builds is off)"
                    )
                }
            }
            UpdateDecision::DeferUnresponsive { reason } => {
                format!("deferred: the board did not respond ({reason})")
            }
            UpdateDecision::DeferCliError { reason } => {
                format!("deferred: could not query the board ({reason})")
            }
            UpdateDecision::RefuseMissingLastGood => {
                "refused: no last-good image is recorded for rollback (require_last_good is on; run `stakhal-agent adopt` first)".to_string()
            }
            UpdateDecision::SkipFailedTag { tag } => format!(
                "skipped: {tag} previously failed and will not be retried automatically (run `stakhal-agent clear-failed {tag}` to reset)"
            ),
            UpdateDecision::BlockedUntilIntervention { blocked_count } => format!(
                "blocked: stopped after {blocked_count} failed attempts; run `stakhal-agent apply` or `stakhal-agent clear-failed` after investigating"
            ),
            UpdateDecision::TerminalFailed => {
                "failed: terminal rollback failure; manual recovery required (inspect the board and run `stakhal-agent adopt`)".to_string()
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum BannerQueryError {
    #[error("failed to execute stakhal-cli banner: {0}")]
    Runner(#[from] crate::traits::CliError),
}

pub fn query_board_banner(
    runner: &dyn CliRunner,
    config: &AgentConfig,
) -> Result<BoardBannerStatus, BannerQueryError> {
    let (port, baud) = config.resolve_serial_target();
    let args = vec![
        "banner".to_string(),
        "--port".to_string(),
        port,
        "--baud".to_string(),
        baud.to_string(),
        "--json".to_string(),
    ];
    let res = runner.run_cli(&config.paths.cli, &args)?;
    Ok(parse_banner_cli_result(&res))
}

/// Parse `stakhal-cli banner --port DEV --json` output into a typed `BoardBannerStatus`.
/// Distinguishes an unresponsive board (exit 4, no `"banner"` event) from a readable non-release
/// banner (`"Dev"`, `"Dirty"`, `"Unknown"`).
pub fn parse_banner_cli_result(res: &CliExecResult) -> BoardBannerStatus {
    let mut banner_val: Option<(String, String)> = None;
    let mut err_msg: Option<String> = None;

    for line in res.stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        match v.get("event").and_then(|e| e.as_str()) {
            Some("banner") => {
                let kind_label = v
                    .get("kind_label")
                    .and_then(|k| k.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| infer_kind_label(&v["kind"]));
                let value = v
                    .get("value")
                    .and_then(|val| val.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        v.get("banner")
                            .and_then(|b| b.as_str())
                            .unwrap_or_default()
                            .to_string()
                    });
                banner_val = Some((kind_label, value));
            }
            Some("error") => {
                if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
                    err_msg = Some(msg.to_string());
                }
            }
            _ => {}
        }
    }

    if let Some((kind_label, value)) = banner_val {
        if kind_label == "Release" && is_strict_release_tag(&value) {
            if let Ok(version) = Version::parse(&value[1..]) {
                return BoardBannerStatus::Release {
                    version,
                    tag: value,
                };
            }
        }
        return BoardBannerStatus::NonRelease { kind_label, value };
    }

    let detail = err_msg.unwrap_or_else(|| {
        let s = res.stderr.trim();
        if s.is_empty() {
            format!("stakhal-cli banner exited with code {}", res.exit_code)
        } else {
            s.to_string()
        }
    });

    if res.exit_code == 4 {
        BoardBannerStatus::Unresponsive { reason: detail }
    } else {
        BoardBannerStatus::CliError { reason: detail }
    }
}

fn infer_kind_label(kind_val: &serde_json::Value) -> String {
    if let Some(s) = kind_val.as_str() {
        return s.to_string();
    }
    if let Some(obj) = kind_val.as_object() {
        if let Some(key) = obj.keys().next() {
            return key.clone();
        }
    }
    "Unknown".to_string()
}

/// Evaluate whether `candidate_tag` should be staged/installed given `board`, `policy`, and `state`.
pub fn decide_update(
    candidate_tag: &str,
    candidate_ver: &Version,
    board: &BoardBannerStatus,
    policy: &PolicyConfig,
    state: &AgentState,
) -> UpdateDecision {
    if state.phase == AgentPhase::Failed {
        return UpdateDecision::TerminalFailed;
    }
    if state.phase == AgentPhase::Blocked {
        return UpdateDecision::BlockedUntilIntervention {
            blocked_count: state.blocked_count,
        };
    }
    if state.failed_tags.iter().any(|t| t == candidate_tag) {
        return UpdateDecision::SkipFailedTag {
            tag: candidate_tag.to_string(),
        };
    }

    match board {
        BoardBannerStatus::Unresponsive { reason } => UpdateDecision::DeferUnresponsive {
            reason: reason.clone(),
        },
        BoardBannerStatus::CliError { reason } => UpdateDecision::DeferCliError {
            reason: reason.clone(),
        },
        BoardBannerStatus::Release { version, tag } => {
            if candidate_ver == version {
                return UpdateDecision::UpToDate {
                    running_tag: tag.clone(),
                };
            }
            if candidate_ver < version && !policy.allow_downgrade {
                return UpdateDecision::RefuseDowngrade {
                    running_tag: tag.clone(),
                    candidate_tag: candidate_tag.to_string(),
                };
            }
            if policy.require_last_good && state.last_good.is_none() {
                return UpdateDecision::RefuseMissingLastGood;
            }
            UpdateDecision::ProceedToUpdate
        }
        BoardBannerStatus::NonRelease { kind_label, value } => {
            if !policy.replace_dev_builds {
                return UpdateDecision::RefuseNonRelease {
                    kind_label: kind_label.clone(),
                    value: value.clone(),
                };
            }
            if policy.require_last_good && state.last_good.is_none() {
                return UpdateDecision::RefuseMissingLastGood;
            }
            UpdateDecision::ProceedToUpdate
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::LastGoodRecord;
    use std::path::PathBuf;

    fn state_with_last_good() -> AgentState {
        AgentState {
            last_good: Some(LastGoodRecord {
                tag: "v0.1.0".to_string(),
                path: PathBuf::from("/var/lib/stakhal-agent/last-good/v0.1.0/firmware.bin"),
                sha256: "a".repeat(64),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn parses_banner_json_and_distinguishes_unresponsive() {
        let rel = CliExecResult {
            exit_code: 0,
            stdout: r#"{"event":"banner","port":"/dev/serial0","baud":115200,"banner":"AA_BUILD: v0.1.0","value":"v0.1.0","kind":{"Release":"v0.1.0"},"kind_label":"Release","matched_expect":null}"#.to_string(),
            stderr: String::new(),
        };
        assert_eq!(
            parse_banner_cli_result(&rel),
            BoardBannerStatus::Release {
                version: Version::new(0, 1, 0),
                tag: "v0.1.0".to_string()
            }
        );

        let dirty = CliExecResult {
            exit_code: 2,
            stdout: "{\"event\":\"banner\",\"port\":\"/dev/serial0\",\"baud\":115200,\"banner\":\"AA_BUILD: 1a2b3c4d-dirty\",\"value\":\"1a2b3c4d-dirty\",\"kind\":\"Dirty\",\"kind_label\":\"Dirty\",\"matched_expect\":null}\n{\"event\":\"error\",\"exit_code\":2,\"message\":\"rejected\"}".to_string(),
            stderr: String::new(),
        };
        assert_eq!(
            parse_banner_cli_result(&dirty),
            BoardBannerStatus::NonRelease {
                kind_label: "Dirty".to_string(),
                value: "1a2b3c4d-dirty".to_string(),
            }
        );

        let unresp = CliExecResult {
            exit_code: 4,
            stdout: r#"{"event":"error","exit_code":4,"message":"firmware did not answer 'BUILD' within 5000 ms"}"#.to_string(),
            stderr: String::new(),
        };
        assert!(matches!(
            parse_banner_cli_result(&unresp),
            BoardBannerStatus::Unresponsive { .. }
        ));
    }

    #[test]
    fn covers_full_decision_table() {
        let v020 = Version::new(0, 2, 0);
        let policy = PolicyConfig::default();
        let state = state_with_last_good();

        // Equal -> UpToDate
        assert!(matches!(
            decide_update(
                "v0.2.0",
                &v020,
                &BoardBannerStatus::Release {
                    version: Version::new(0, 2, 0),
                    tag: "v0.2.0".to_string()
                },
                &policy,
                &state
            ),
            UpdateDecision::UpToDate { .. }
        ));

        // Higher candidate -> ProceedToUpdate
        assert_eq!(
            decide_update(
                "v0.2.0",
                &v020,
                &BoardBannerStatus::Release {
                    version: Version::new(0, 1, 0),
                    tag: "v0.1.0".to_string()
                },
                &policy,
                &state
            ),
            UpdateDecision::ProceedToUpdate
        );

        // Lower candidate -> RefuseDowngrade unless allow_downgrade
        let higher_board = BoardBannerStatus::Release {
            version: Version::new(0, 3, 0),
            tag: "v0.3.0".to_string(),
        };
        assert!(matches!(
            decide_update("v0.2.0", &v020, &higher_board, &policy, &state),
            UpdateDecision::RefuseDowngrade { .. }
        ));
        let mut downgrade_policy = policy.clone();
        downgrade_policy.allow_downgrade = true;
        assert_eq!(
            decide_update("v0.2.0", &v020, &higher_board, &downgrade_policy, &state),
            UpdateDecision::ProceedToUpdate
        );

        // NonRelease (Dev, Dirty, Unknown) -> Refuse unless replace_dev_builds
        for kind in ["Dev", "Dirty", "Unknown"] {
            let b = BoardBannerStatus::NonRelease {
                kind_label: kind.to_string(),
                value: "deadbeef".to_string(),
            };
            assert!(matches!(
                decide_update("v0.2.0", &v020, &b, &policy, &state),
                UpdateDecision::RefuseNonRelease { .. }
            ));
            let mut rep_policy = policy.clone();
            rep_policy.replace_dev_builds = true;
            assert_eq!(
                decide_update("v0.2.0", &v020, &b, &rep_policy, &state),
                UpdateDecision::ProceedToUpdate
            );
        }

        // Unresponsive -> DeferUnresponsive
        assert!(matches!(
            decide_update(
                "v0.2.0",
                &v020,
                &BoardBannerStatus::Unresponsive {
                    reason: "timeout".to_string()
                },
                &policy,
                &state
            ),
            UpdateDecision::DeferUnresponsive { .. }
        ));

        // require_last_good and no last_good -> RefuseMissingLastGood
        let empty_state = AgentState::default();
        assert_eq!(
            decide_update(
                "v0.2.0",
                &v020,
                &BoardBannerStatus::Release {
                    version: Version::new(0, 1, 0),
                    tag: "v0.1.0".to_string()
                },
                &policy,
                &empty_state
            ),
            UpdateDecision::RefuseMissingLastGood
        );

        // Failed tag -> never retried
        let mut failed_state = state.clone();
        failed_state.failed_tags.push("v0.2.0".to_string());
        assert!(matches!(
            decide_update(
                "v0.2.0",
                &v020,
                &BoardBannerStatus::Release {
                    version: Version::new(0, 1, 0),
                    tag: "v0.1.0".to_string()
                },
                &policy,
                &failed_state
            ),
            UpdateDecision::SkipFailedTag { .. }
        ));
    }

    #[test]
    fn formats_every_decision_outcome_human_readably() {
        let cases = [
            (
                UpdateDecision::ProceedToUpdate,
                PolicyMode::Manual,
                "v0.1.1 is available and verified (signature, sha256, mcu, preset). Mode is manual: run `stakhal-agent apply`",
            ),
            (
                UpdateDecision::ProceedToUpdate,
                PolicyMode::Auto,
                "v0.1.1 is available and verified (signature, sha256, mcu, preset). Mode is auto: the daemon will install it",
            ),
            (
                UpdateDecision::UpToDate {
                    running_tag: "v0.1.0".to_string(),
                },
                PolicyMode::Manual,
                "up to date: the board runs v0.1.0",
            ),
            (
                UpdateDecision::RefuseDowngrade {
                    running_tag: "v0.2.0".to_string(),
                    candidate_tag: "v0.1.1".to_string(),
                },
                PolicyMode::Manual,
                "refused: v0.1.1 is older than running v0.2.0 (allow_downgrade is off)",
            ),
            (
                UpdateDecision::RefuseNonRelease {
                    kind_label: "Dev".to_string(),
                    value: String::new(),
                },
                PolicyMode::Manual,
                "refused: the board runs a development build (replace_dev_builds is off)",
            ),
            (
                UpdateDecision::RefuseNonRelease {
                    kind_label: "Dev".to_string(),
                    value: "deadbeef".to_string(),
                },
                PolicyMode::Manual,
                "refused: the board runs a development build [deadbeef] (replace_dev_builds is off)",
            ),
            (
                UpdateDecision::RefuseNonRelease {
                    kind_label: "Dirty".to_string(),
                    value: "1a2b3c4d-dirty".to_string(),
                },
                PolicyMode::Manual,
                "refused: the board runs a dirty build [1a2b3c4d-dirty] (replace_dev_builds is off)",
            ),
            (
                UpdateDecision::RefuseNonRelease {
                    kind_label: "Unknown".to_string(),
                    value: "mystery".to_string(),
                },
                PolicyMode::Manual,
                "refused: the board runs an unrecognized build [mystery] (replace_dev_builds is off)",
            ),
            (
                UpdateDecision::DeferUnresponsive {
                    reason: "timeout".to_string(),
                },
                PolicyMode::Manual,
                "deferred: the board did not respond (timeout)",
            ),
            (
                UpdateDecision::DeferCliError {
                    reason: "permission denied".to_string(),
                },
                PolicyMode::Manual,
                "deferred: could not query the board (permission denied)",
            ),
            (
                UpdateDecision::RefuseMissingLastGood,
                PolicyMode::Manual,
                "refused: no last-good image is recorded for rollback (require_last_good is on; run `stakhal-agent adopt` first)",
            ),
            (
                UpdateDecision::SkipFailedTag {
                    tag: "v0.1.1".to_string(),
                },
                PolicyMode::Manual,
                "skipped: v0.1.1 previously failed and will not be retried automatically (run `stakhal-agent clear-failed v0.1.1` to reset)",
            ),
            (
                UpdateDecision::BlockedUntilIntervention { blocked_count: 5 },
                PolicyMode::Manual,
                "blocked: stopped after 5 failed attempts; run `stakhal-agent apply` or `stakhal-agent clear-failed` after investigating",
            ),
            (
                UpdateDecision::TerminalFailed,
                PolicyMode::Manual,
                "failed: terminal rollback failure; manual recovery required (inspect the board and run `stakhal-agent adopt`)",
            ),
        ];

        for (decision, mode, expected) in cases {
            let actual = decision.format_human("v0.1.1", mode);
            assert_eq!(actual, expected, "for decision {decision:?} ({mode:?})");
            assert!(
                !actual.contains('{') && !actual.contains('}'),
                "output must not look like Rust debug formatting: {actual}"
            );
        }
    }
}
