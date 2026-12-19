use crate::config::AgentConfig;
use crate::state::{
    cleanup_old_images, save_state_and_status, store_last_good_image, AgentPhase, AgentState,
    AttemptRecord, StagedRecord,
};
use crate::traits::{
    validate_release_tag, validate_state_artifact_path, CliError, CliRunner, Clock,
};
use crate::verify::sha256_hex;
use std::fs;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InstallError {
    #[error("CLI invocation failed: {0}")]
    Cli(#[from] CliError),
    #[error("state persistence failed: {0}")]
    State(#[from] crate::state::StateError),
    #[error("staged firmware integrity check failed: {0}")]
    Integrity(String),
    #[error("configuration/plan error from stakhal-cli (exit 5): {message}")]
    InvalidPlanOrManifest { message: String },
    #[error("terminal failure during rollback: {message}")]
    TerminalRollbackFailed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    Allowed,
    Deferred { exit_code: i32, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed {
        tag: String,
    },
    DeferredGate {
        exit_code: i32,
        detail: String,
    },
    DeferredBlocked {
        blocked_count: u32,
        now_blocked: bool,
        detail: String,
    },
    DeferredUnknown {
        exit_code: i32,
        detail: String,
    },
    RolledBack {
        failed_tag: String,
        restored_tag: String,
    },
}

pub fn run_gate_check(
    runner: &dyn CliRunner,
    config: &AgentConfig,
) -> Result<GateOutcome, InstallError> {
    if config.gate.command.is_empty() {
        return Ok(GateOutcome::Allowed);
    }
    let res = runner.run_gate(&config.gate.command)?;
    if res.exit_code == 0 {
        Ok(GateOutcome::Allowed)
    } else {
        Ok(GateOutcome::Deferred {
            exit_code: res.exit_code,
            detail: first_non_empty(&res.stderr, &res.stdout)
                .unwrap_or_else(|| format!("gate exited with code {}", res.exit_code)),
        })
    }
}

/// Install a staged firmware artifact using `stakhal-cli flash`, enforcing gate checks,
/// argument validation, exit code mapping, and automatic rollback on destructive failures.
pub fn install_staged_release(
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    state: &mut AgentState,
    staged: &StagedRecord,
) -> Result<InstallOutcome, InstallError> {
    if state.phase == AgentPhase::Failed {
        return Err(InstallError::TerminalRollbackFailed {
            message: "agent is already in terminal failed state; refusing install".to_string(),
        });
    }

    validate_release_tag(&staged.tag)?;
    let validated_artifact =
        validate_state_artifact_path(&config.paths.state_dir, &staged.firmware_path)?;

    let firmware_bytes = fs::read(&validated_artifact).map_err(|e| {
        InstallError::Integrity(format!(
            "failed to read staged firmware '{}': {e}",
            validated_artifact.display()
        ))
    })?;
    let actual_sha = sha256_hex(&firmware_bytes);
    if actual_sha != staged.sha256.to_ascii_lowercase() {
        return Err(InstallError::Integrity(format!(
            "staged firmware sha256 mismatch: expected {}, got {actual_sha}",
            staged.sha256
        )));
    }

    match run_gate_check(runner, config)? {
        GateOutcome::Allowed => {}
        GateOutcome::Deferred { exit_code, detail } => {
            return Ok(InstallOutcome::DeferredGate { exit_code, detail });
        }
    }

    let args = vec![
        "flash".to_string(),
        config.paths.project_dir.display().to_string(),
        "--artifact".to_string(),
        validated_artifact.display().to_string(),
        "--expect".to_string(),
        staged.tag.clone(),
        "--skip-if-current".to_string(),
    ];

    let res = runner.run_cli(&config.paths.cli, &args)?;
    let detail = first_non_empty(&res.stderr, &res.stdout)
        .unwrap_or_else(|| format!("stakhal-cli exited with code {}", res.exit_code));
    let now = clock.info_timestamp();

    match res.exit_code {
        0 => {
            let last_good = store_last_good_image(
                &config.paths.state_dir,
                &staged.tag,
                &firmware_bytes,
                &staged.sha256,
            )?;
            state.installed_tag = Some(staged.tag.clone());
            state.last_good = Some(last_good);
            state.staged = None;
            state.blocked_count = 0;
            state.phase = AgentPhase::Idle;
            state.last_attempt = Some(AttemptRecord {
                tag: staged.tag.clone(),
                outcome: "installed".to_string(),
                cli_exit_code: Some(0),
                time: now,
            });
            cleanup_old_images(&config.paths.state_dir, state);
            save_state_and_status(&config.paths.state_dir, state)?;
            Ok(InstallOutcome::Installed {
                tag: staged.tag.clone(),
            })
        }
        2 | 3 => perform_rollback(
            runner,
            clock,
            config,
            state,
            &staged.tag,
            res.exit_code,
            &detail,
        ),
        4 => {
            state.blocked_count = state.blocked_count.saturating_add(1);
            let now_blocked = state.blocked_count >= config.policy.max_blocked_retries;
            if now_blocked {
                state.phase = AgentPhase::Blocked;
            }
            state.last_attempt = Some(AttemptRecord {
                tag: staged.tag.clone(),
                outcome: if now_blocked {
                    "blocked".to_string()
                } else {
                    "policy_deferred".to_string()
                },
                cli_exit_code: Some(4),
                time: now,
            });
            save_state_and_status(&config.paths.state_dir, state)?;
            Ok(InstallOutcome::DeferredBlocked {
                blocked_count: state.blocked_count,
                now_blocked,
                detail,
            })
        }
        5 => {
            state.last_attempt = Some(AttemptRecord {
                tag: staged.tag.clone(),
                outcome: "invalid_plan_or_manifest".to_string(),
                cli_exit_code: Some(5),
                time: now,
            });
            save_state_and_status(&config.paths.state_dir, state)?;
            Err(InstallError::InvalidPlanOrManifest { message: detail })
        }
        other => {
            if cli_output_mentions_flash(&res.stdout, &res.stderr) {
                perform_rollback(runner, clock, config, state, &staged.tag, other, &detail)
            } else {
                state.last_attempt = Some(AttemptRecord {
                    tag: staged.tag.clone(),
                    outcome: "unknown_deferred".to_string(),
                    cli_exit_code: Some(other),
                    time: now,
                });
                save_state_and_status(&config.paths.state_dir, state)?;
                Ok(InstallOutcome::DeferredUnknown {
                    exit_code: other,
                    detail,
                })
            }
        }
    }
}

pub fn cli_output_mentions_flash(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    combined.contains("flash attempt")
        || combined.contains("flashing")
        || combined.contains("st-flash")
        || combined.contains("openocd")
        || combined.contains("stm32flash")
        || combined.contains("write to memory")
        || combined.contains("flash step")
}

/// Attempt recovery by flashing the recorded `last_good` artifact WITHOUT `--skip-if-current`.
pub fn perform_rollback(
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    state: &mut AgentState,
    failed_tag: &str,
    trigger_exit: i32,
    trigger_detail: &str,
) -> Result<InstallOutcome, InstallError> {
    let now = clock.info_timestamp();
    if !state.failed_tags.iter().any(|t| t == failed_tag) {
        state.failed_tags.push(failed_tag.to_string());
    }
    state.staged = None;

    let Some(last_good) = state.last_good.clone() else {
        state.phase = AgentPhase::Failed;
        state.last_attempt = Some(AttemptRecord {
            tag: failed_tag.to_string(),
            outcome: format!("rollback_unavailable: {trigger_detail}"),
            cli_exit_code: Some(trigger_exit),
            time: now,
        });
        cleanup_old_images(&config.paths.state_dir, state);
        save_state_and_status(&config.paths.state_dir, state)?;
        return Err(InstallError::TerminalRollbackFailed {
            message: format!(
                "install of {failed_tag} failed (exit {trigger_exit}) and no last-good image is available for rollback"
            ),
        });
    };

    validate_release_tag(&last_good.tag)?;
    let validated_lg_path = validate_state_artifact_path(&config.paths.state_dir, &last_good.path)?;
    let lg_bytes = match fs::read(&validated_lg_path) {
        Ok(b) => b,
        Err(e) => {
            state.phase = AgentPhase::Failed;
            state.last_attempt = Some(AttemptRecord {
                tag: failed_tag.to_string(),
                outcome: format!("rollback_io_error: {e}"),
                cli_exit_code: Some(trigger_exit),
                time: now,
            });
            cleanup_old_images(&config.paths.state_dir, state);
            save_state_and_status(&config.paths.state_dir, state)?;
            return Err(InstallError::TerminalRollbackFailed {
                message: format!(
                    "cannot read last-good image '{}': {e}",
                    validated_lg_path.display()
                ),
            });
        }
    };
    let lg_sha = sha256_hex(&lg_bytes);
    if lg_sha != last_good.sha256.to_ascii_lowercase() {
        state.phase = AgentPhase::Failed;
        state.last_attempt = Some(AttemptRecord {
            tag: failed_tag.to_string(),
            outcome: "rollback_sha256_mismatch".to_string(),
            cli_exit_code: Some(trigger_exit),
            time: now,
        });
        cleanup_old_images(&config.paths.state_dir, state);
        save_state_and_status(&config.paths.state_dir, state)?;
        return Err(InstallError::TerminalRollbackFailed {
            message: format!(
                "last-good image '{}' sha256 corrupted (expected {}, got {lg_sha})",
                validated_lg_path.display(),
                last_good.sha256
            ),
        });
    }

    let rollback_args = vec![
        "flash".to_string(),
        config.paths.project_dir.display().to_string(),
        "--artifact".to_string(),
        validated_lg_path.display().to_string(),
        "--expect".to_string(),
        last_good.tag.clone(),
    ];

    let rb_res = runner.run_cli(&config.paths.cli, &rollback_args)?;
    if rb_res.exit_code == 0 {
        state.installed_tag = Some(last_good.tag.clone());
        state.phase = AgentPhase::RolledBack;
        state.blocked_count = 0;
        state.last_attempt = Some(AttemptRecord {
            tag: failed_tag.to_string(),
            outcome: "rolled_back".to_string(),
            cli_exit_code: Some(trigger_exit),
            time: now,
        });
        cleanup_old_images(&config.paths.state_dir, state);
        save_state_and_status(&config.paths.state_dir, state)?;
        Ok(InstallOutcome::RolledBack {
            failed_tag: failed_tag.to_string(),
            restored_tag: last_good.tag,
        })
    } else {
        let rb_err = first_non_empty(&rb_res.stderr, &rb_res.stdout)
            .unwrap_or_else(|| format!("rollback exited with code {}", rb_res.exit_code));
        state.phase = AgentPhase::Failed;
        state.last_attempt = Some(AttemptRecord {
            tag: failed_tag.to_string(),
            outcome: format!("rollback_failed: {rb_err}"),
            cli_exit_code: Some(rb_res.exit_code),
            time: now,
        });
        cleanup_old_images(&config.paths.state_dir, state);
        save_state_and_status(&config.paths.state_dir, state)?;
        Err(InstallError::TerminalRollbackFailed {
            message: format!(
                "CRITICAL: update to {failed_tag} failed (exit {trigger_exit}: {trigger_detail}) AND rollback to {} failed (exit {}: {rb_err})",
                last_good.tag, rb_res.exit_code
            ),
        })
    }
}

fn first_non_empty(a: &str, b: &str) -> Option<String> {
    a.lines()
        .chain(b.lines())
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::stage_release_files;
    use crate::traits::fakes::{FakeCliRunner, FakeClock};
    use std::path::Path;

    fn test_config(state_dir: &Path) -> AgentConfig {
        let mut cfg = AgentConfig::default();
        cfg.paths.state_dir = state_dir.to_path_buf();
        cfg.paths.cli = Path::new("/usr/local/bin/stakhal-cli").to_path_buf();
        cfg.paths.project_dir = state_dir.join("project");
        cfg
    }

    fn seed_last_good(state_dir: &Path, tag: &str) -> crate::state::LastGoodRecord {
        let bytes = b"good-firmware";
        store_last_good_image(state_dir, tag, bytes, &sha256_hex(bytes)).unwrap()
    }

    fn stage_candidate(state_dir: &Path, tag: &str) -> StagedRecord {
        let bytes = b"new-firmware";
        stage_release_files(state_dir, tag, b"{}", b"sig", bytes, &sha256_hex(bytes)).unwrap()
    }

    #[test]
    fn install_success_updates_state_last_good_and_clears_blocked() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let clock = FakeClock::default();
        let runner = FakeCliRunner::new();
        runner.push_cli_ok("verified: v0.2.0 (Release)\n");

        let mut state = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            blocked_count: 3,
            ..Default::default()
        };
        let staged = stage_candidate(tmp.path(), "v0.2.0");
        state.staged = Some(staged.clone());

        let outcome = install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap();
        assert_eq!(
            outcome,
            InstallOutcome::Installed {
                tag: "v0.2.0".to_string()
            }
        );
        assert_eq!(state.installed_tag.as_deref(), Some("v0.2.0"));
        assert_eq!(state.last_good.as_ref().unwrap().tag, "v0.2.0");
        assert_eq!(state.blocked_count, 0);
        assert_eq!(state.phase, AgentPhase::Idle);
        assert!(state.staged.is_none());

        let calls = runner.cli_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1.contains(&"--skip-if-current".to_string()));
        assert!(!calls[0].1.contains(&"--allow-dirty".to_string()));
        assert!(!calls[0].1.contains(&"--allow-unresponsive".to_string()));
    }

    #[test]
    fn exit_2_and_3_trigger_rollback_without_skip_if_current() {
        for exit_code in [2, 3] {
            let tmp = tempfile::tempdir().unwrap();
            let cfg = test_config(tmp.path());
            let clock = FakeClock::default();
            let runner = FakeCliRunner::new();
            runner.push_cli_exit(exit_code, "", "flash problem");
            runner.push_cli_ok("verified: v0.1.0 (Release)\n");

            let mut state = AgentState {
                installed_tag: Some("v0.1.0".to_string()),
                last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
                ..Default::default()
            };
            let staged = stage_candidate(tmp.path(), "v0.2.0");
            state.staged = Some(staged.clone());

            let outcome =
                install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap();
            assert_eq!(
                outcome,
                InstallOutcome::RolledBack {
                    failed_tag: "v0.2.0".to_string(),
                    restored_tag: "v0.1.0".to_string()
                }
            );
            assert_eq!(state.phase, AgentPhase::RolledBack);
            assert_eq!(state.installed_tag.as_deref(), Some("v0.1.0"));
            assert_eq!(state.failed_tags, vec!["v0.2.0".to_string()]);

            let calls = runner.cli_calls.borrow();
            assert_eq!(calls.len(), 2);
            assert!(
                !calls[1].1.contains(&"--skip-if-current".to_string()),
                "rollback flash MUST NOT pass --skip-if-current"
            );
        }
    }

    #[test]
    fn rollback_failure_enters_terminal_failed_state() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let clock = FakeClock::default();
        let runner = FakeCliRunner::new();
        runner.push_cli_exit(3, "", "flash write error");
        runner.push_cli_exit(3, "", "stlink gone");

        let mut state = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let staged = stage_candidate(tmp.path(), "v0.2.0");

        let err = install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap_err();
        assert!(matches!(err, InstallError::TerminalRollbackFailed { .. }));
        assert_eq!(state.phase, AgentPhase::Failed);
        assert_eq!(state.failed_tags, vec!["v0.2.0".to_string()]);
    }

    #[test]
    fn exit_4_defers_without_rollback_and_hits_blocked_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = test_config(tmp.path());
        cfg.policy.max_blocked_retries = 2;
        let clock = FakeClock::default();
        let runner = FakeCliRunner::new();
        runner.push_cli_exit(4, "", "lock held");
        runner.push_cli_exit(4, "", "lock held");

        let mut state = AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let staged = stage_candidate(tmp.path(), "v0.2.0");

        let out1 = install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap();
        assert!(matches!(
            out1,
            InstallOutcome::DeferredBlocked {
                blocked_count: 1,
                now_blocked: false,
                ..
            }
        ));
        assert_eq!(state.phase, AgentPhase::Idle);

        let out2 = install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap();
        assert!(matches!(
            out2,
            InstallOutcome::DeferredBlocked {
                blocked_count: 2,
                now_blocked: true,
                ..
            }
        ));
        assert_eq!(state.phase, AgentPhase::Blocked);
        assert_eq!(runner.cli_calls.borrow().len(), 2);
    }

    #[test]
    fn exit_5_fails_without_rollback_and_other_checks_flash_mention() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let clock = FakeClock::default();

        // Exit 5 -> InvalidPlanOrManifest, no rollback
        let r5 = FakeCliRunner::new();
        r5.push_cli_exit(5, "", "invalid manifest");
        let mut s5 = AgentState {
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let staged = stage_candidate(tmp.path(), "v0.2.0");
        let err = install_staged_release(&r5, &clock, &cfg, &mut s5, &staged).unwrap_err();
        assert!(matches!(err, InstallError::InvalidPlanOrManifest { .. }));
        assert_eq!(r5.cli_calls.borrow().len(), 1);

        // Exit 1 WITHOUT flash mention -> defer, no rollback
        let r1_defer = FakeCliRunner::new();
        r1_defer.push_cli_exit(1, "", "serial port permission denied");
        let mut s1 = AgentState {
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let out = install_staged_release(&r1_defer, &clock, &cfg, &mut s1, &staged).unwrap();
        assert!(matches!(
            out,
            InstallOutcome::DeferredUnknown { exit_code: 1, .. }
        ));
        assert_eq!(r1_defer.cli_calls.borrow().len(), 1);

        // Exit 1 WITH flash mention -> rollback
        let r1_rb = FakeCliRunner::new();
        r1_rb.push_cli_exit(1, "Flash attempt 1/3 (swd)\n", "killed mid-step");
        r1_rb.push_cli_ok("verified: v0.1.0 (Release)\n");
        let mut s1_rb = AgentState {
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let out = install_staged_release(&r1_rb, &clock, &cfg, &mut s1_rb, &staged).unwrap();
        assert!(matches!(out, InstallOutcome::RolledBack { .. }));
        assert_eq!(r1_rb.cli_calls.borrow().len(), 2);
    }

    #[test]
    fn gate_nonzero_defers_before_calling_cli() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = test_config(tmp.path());
        cfg.gate.command = vec!["/usr/local/bin/check-idle".to_string()];
        let clock = FakeClock::default();
        let runner = FakeCliRunner::new();
        runner.push_gate_exit(1);

        let mut state = AgentState {
            last_good: Some(seed_last_good(tmp.path(), "v0.1.0")),
            ..Default::default()
        };
        let staged = stage_candidate(tmp.path(), "v0.2.0");

        let out = install_staged_release(&runner, &clock, &cfg, &mut state, &staged).unwrap();
        assert!(matches!(
            out,
            InstallOutcome::DeferredGate { exit_code: 1, .. }
        ));
        assert!(runner.cli_calls.borrow().is_empty());
        assert_eq!(runner.gate_calls.borrow().len(), 1);
    }
}
