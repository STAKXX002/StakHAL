use crate::config::{AgentConfig, PolicyMode, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES};
use crate::decision::{decide_update, query_board_banner, BoardBannerStatus, UpdateDecision};
use crate::install::{install_staged_release, InstallError, InstallOutcome};
use crate::release::{
    poll_latest_release, PollReleasesOutcome, SelectedRelease, ASSET_FIRMWARE, ASSET_MANIFEST,
    ASSET_SIGNATURE,
};
use crate::state::{
    cleanup_old_images, load_state, save_state_and_status, stage_release_files,
    store_last_good_image, AgentPhase, AgentStatus, AttemptRecord, CachedCandidate,
};
use crate::traits::{validate_release_tag, CliRunner, Clock, HttpTransport};
use crate::verify::{
    download_and_verify_release, sha256_hex, verify_release_bytes, verify_release_dir, VerifyError,
};
use semver::Version;
use serde::Serialize;
use std::fs::{self, File};
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum AgentExitCode {
    Ok = 0,
    Error = 1,
    VerificationFailed = 2,
    RolledBack = 3,
    TerminalFailed = 70,
}

impl AgentExitCode {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

pub fn compute_backoff_duration(
    poll_interval_s: u64,
    consecutive_errors: u32,
    monotonic_ms: u64,
) -> Duration {
    let cap_s = poll_interval_s.max(1);
    let base_s = 5u64.min(cap_s).max(1);
    let shift = consecutive_errors.saturating_sub(1).min(10);
    let raw_s = base_s.saturating_mul(1u64 << shift).min(cap_s);
    let raw_ms = raw_s.saturating_mul(1000);
    let jitter_range = (raw_ms / 5).max(1);
    let mixed = monotonic_ms
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let offset = (mixed % (jitter_range * 2)) as i64 - (jitter_range as i64);
    let final_ms = (raw_ms as i64 + offset).clamp(1000, cap_s.saturating_mul(1000) as i64) as u64;
    Duration::from_millis(final_ms)
}

pub fn cmd_verify_release(
    dir: &Path,
    config: &AgentConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    let pk = match config.load_public_key() {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    match verify_release_dir(dir, &pk, &config.trust) {
        Ok(v) => {
            let _ = writeln!(
                out,
                "PASS: {} ({} bytes, sha256={})",
                v.manifest.tag, v.manifest.size_bytes, v.computed_sha256
            );
            AgentExitCode::Ok
        }
        Err(e) => {
            let _ = writeln!(err, "FAIL: {e}");
            AgentExitCode::VerificationFailed
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CheckOutcome {
    NotModified,
    NoEligibleReleases,
    Evaluated {
        candidate: String,
        mode: PolicyMode,
        #[serde(flatten)]
        decision: UpdateDecision,
    },
}

pub fn format_status_human(status: &AgentStatus) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Phase: {}", status.phase.as_human_str()));
    lines.push(format!(
        "Installed: {}",
        status.installed_tag.as_deref().unwrap_or("none")
    ));
    match status.staged_tag.as_deref() {
        Some(tag) => lines.push(format!(
            "Staged: {tag} (run `stakhal-agent apply` to install)"
        )),
        None => lines.push("Staged: none".to_string()),
    }
    match status.last_good.as_ref() {
        Some(lg) => {
            let short_sha: String = lg.sha256.chars().take(12).collect();
            lines.push(format!("Last good: {} (sha256: {short_sha}...)", lg.tag));
        }
        None => lines.push("Last good: none".to_string()),
    }
    lines.push(format!(
        "ETag cached: {}",
        if status.etag_cached { "yes" } else { "no" }
    ));
    match (
        status.last_poll_time.as_deref(),
        status.last_poll_result.as_deref(),
    ) {
        (Some(t), Some(r)) => lines.push(format!("Last poll: {t} ({r})")),
        (Some(t), None) => lines.push(format!("Last poll: {t}")),
        (None, Some(r)) => lines.push(format!("Last poll: {r}")),
        (None, None) => lines.push("Last poll: never".to_string()),
    }
    if status.blocked_count > 0 {
        lines.push(format!("Blocked count: {}", status.blocked_count));
    }
    if !status.failed_tags.is_empty() {
        lines.push(format!("Failed tags: {}", status.failed_tags.join(", ")));
    }
    if let Some(attempt) = status.last_attempt.as_ref() {
        lines.push(format!(
            "Last attempt: {} ({} at {})",
            attempt.tag, attempt.outcome, attempt.time
        ));
    }
    lines.join("\n")
}

pub fn cmd_status(
    config: &AgentConfig,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    let state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    let status: AgentStatus = (&state).into();
    if json {
        match serde_json::to_string_pretty(&status) {
            Ok(text) => {
                let _ = writeln!(out, "{text}");
            }
            Err(e) => {
                let _ = writeln!(err, "error serializing status: {e}");
                return AgentExitCode::Error;
            }
        }
    } else {
        let _ = writeln!(out, "{}", format_status_human(&status));
    }
    AgentExitCode::Ok
}

pub fn cmd_clear_failed(
    config: &AgentConfig,
    tag: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    if let Err(e) = validate_release_tag(tag) {
        let _ = writeln!(err, "error: {e}");
        return AgentExitCode::Error;
    }
    let mut state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    let before = state.failed_tags.len();
    state.failed_tags.retain(|t| t != tag);
    let removed = before != state.failed_tags.len();

    state.blocked_count = 0;
    if matches!(state.phase, AgentPhase::Blocked | AgentPhase::RolledBack) {
        state.phase = AgentPhase::Idle;
    }

    if let Err(e) = save_state_and_status(&config.paths.state_dir, &state) {
        let _ = writeln!(err, "error: {e}");
        return AgentExitCode::Error;
    }
    if removed {
        let _ = writeln!(out, "cleared '{tag}' from failed list");
    } else {
        let _ = writeln!(out, "'{tag}' was not in failed list (cleared counters)");
    }
    AgentExitCode::Ok
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if meta.len() > max_bytes {
        return Err(format!(
            "'{}' exceeds limit of {max_bytes} bytes",
            path.display()
        ));
    }
    let mut f = File::open(path).map_err(|e| format!("cannot open '{}': {e}", path.display()))?;
    let mut buf = Vec::new();
    (&mut f)
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "'{}' exceeds limit of {max_bytes} bytes",
            path.display()
        ));
    }
    Ok(buf)
}

pub struct AdoptRequest<'a> {
    pub artifact: &'a Path,
    pub tag: &'a str,
    pub manifest: Option<&'a Path>,
    pub signature: Option<&'a Path>,
}

pub fn cmd_adopt(
    runner: &dyn CliRunner,
    config: &AgentConfig,
    req: &AdoptRequest<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    let artifact = req.artifact;
    let tag = req.tag;
    let manifest = req.manifest;
    let signature = req.signature;
    if let Err(e) = validate_release_tag(tag) {
        let _ = writeln!(err, "error: {e}");
        return AgentExitCode::Error;
    }
    if manifest.is_some() ^ signature.is_some() {
        let _ = writeln!(
            err,
            "error: --manifest and --signature must be provided together"
        );
        return AgentExitCode::Error;
    }

    let fw_bytes = match read_bounded_file(artifact, config.trust.max_firmware_bytes) {
        Ok(b) => b,
        Err(msg) => {
            let _ = writeln!(err, "error: {msg}");
            return AgentExitCode::Error;
        }
    };
    let computed_sha = sha256_hex(&fw_bytes);

    if let (Some(man_path), Some(sig_path)) = (manifest, signature) {
        let pk = match config.load_public_key() {
            Ok(k) => k,
            Err(e) => {
                let _ = writeln!(err, "error: {e}");
                return AgentExitCode::Error;
            }
        };
        let man_bytes = match read_bounded_file(man_path, MAX_MANIFEST_BYTES) {
            Ok(b) => b,
            Err(msg) => {
                let _ = writeln!(err, "error: {msg}");
                return AgentExitCode::VerificationFailed;
            }
        };
        let sig_bytes = match read_bounded_file(sig_path, MAX_SIGNATURE_BYTES) {
            Ok(b) => b,
            Err(msg) => {
                let _ = writeln!(err, "error: {msg}");
                return AgentExitCode::VerificationFailed;
            }
        };
        if let Err(e) = verify_release_bytes(
            &pk,
            Some(tag),
            &config.trust,
            man_bytes,
            sig_bytes,
            fw_bytes.clone(),
        ) {
            let _ = writeln!(err, "verification failed: {e}");
            return AgentExitCode::VerificationFailed;
        }
    }

    let board = match query_board_banner(runner, config) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    match board {
        BoardBannerStatus::Release {
            tag: ref board_tag, ..
        } if board_tag == tag => {}
        other => {
            let _ = writeln!(
                err,
                "error: board does not confirm adopted release '{tag}' (got {other:?})"
            );
            return AgentExitCode::VerificationFailed;
        }
    }

    let mut state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };

    let lg = match store_last_good_image(&config.paths.state_dir, tag, &fw_bytes, &computed_sha) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    state.last_good = Some(lg);
    state.installed_tag = Some(tag.to_string());
    state.blocked_count = 0;
    state.phase = AgentPhase::Idle;
    state.failed_tags.retain(|t| t != tag);
    cleanup_old_images(&config.paths.state_dir, &state);
    if let Err(e) = save_state_and_status(&config.paths.state_dir, &state) {
        let _ = writeln!(err, "error: {e}");
        return AgentExitCode::Error;
    }

    let _ = writeln!(out, "adopted: {tag} (sha256={computed_sha})");
    AgentExitCode::Ok
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_check(
    transport: &dyn HttpTransport,
    runner: &dyn CliRunner,
    config: &AgentConfig,
    github_token: Option<&str>,
    json: bool,
    refresh: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    let pk = match config.load_public_key() {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    let state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };

    // `check` is read-only and must NOT overwrite the ETag or cached candidate used by `run`.
    // `--refresh` ignores any cached ETag completely.
    let etag_hint = if refresh { None } else { state.etag.as_deref() };
    let poll = match poll_latest_release(transport, &config.source, etag_hint, github_token) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error polling releases: {e}");
            return AgentExitCode::Error;
        }
    };

    let selected = match poll {
        PollReleasesOutcome::NotModified { .. } => {
            if let Some(cached) = state.cached_candidate.as_ref().filter(|c| c.verified) {
                if let Some(ref desc) = cached.last_decision {
                    if json {
                        let v = serde_json::json!({
                            "outcome": "not_modified",
                            "candidate": cached.tag,
                            "verified": cached.verified,
                            "summary": desc,
                        });
                        if let Ok(text) = serde_json::to_string_pretty(&v) {
                            let _ = writeln!(out, "{text}");
                        }
                    } else {
                        let _ = writeln!(out, "no changes (304 Not Modified); last result: {desc}");
                    }
                    return AgentExitCode::Ok;
                }
            }
            if json {
                if let Ok(text) = serde_json::to_string_pretty(&CheckOutcome::NotModified) {
                    let _ = writeln!(out, "{text}");
                }
            } else {
                let _ = writeln!(out, "no changes since the last check (304 Not Modified)");
            }
            return AgentExitCode::Ok;
        }
        PollReleasesOutcome::Selected { release, .. } => match release {
            Some(r) => r,
            None => {
                if json {
                    if let Ok(text) =
                        serde_json::to_string_pretty(&CheckOutcome::NoEligibleReleases)
                    {
                        let _ = writeln!(out, "{text}");
                    }
                } else {
                    let _ = writeln!(out, "no eligible releases found");
                }
                return AgentExitCode::Ok;
            }
        },
    };

    let verified = match download_and_verify_release(
        transport,
        &config.source,
        &config.trust,
        &pk,
        &selected,
        github_token,
    ) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "verification failed for {}: {e}", selected.tag);
            return AgentExitCode::VerificationFailed;
        }
    };

    let board = match query_board_banner(runner, config) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(err, "error querying board banner: {e}");
            return AgentExitCode::Error;
        }
    };

    let decision = decide_update(
        &verified.manifest.tag,
        &selected.version,
        &board,
        &config.policy,
        &state,
    );

    if json {
        let payload = CheckOutcome::Evaluated {
            candidate: verified.manifest.tag,
            mode: config.policy.mode,
            decision,
        };
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                let _ = writeln!(out, "{text}");
            }
            Err(e) => {
                let _ = writeln!(err, "error serializing check output: {e}");
                return AgentExitCode::Error;
            }
        }
    } else {
        let _ = writeln!(
            out,
            "{}",
            decision.format_human(&verified.manifest.tag, config.policy.mode)
        );
    }

    AgentExitCode::Ok
}

pub struct ApplyOptions<'a> {
    pub tag_filter: Option<&'a str>,
    pub yes: bool,
    pub is_interactive: bool,
    pub github_token: Option<&'a str>,
}

fn format_current_board_version(board: &BoardBannerStatus, fallback: Option<&str>) -> String {
    match board {
        BoardBannerStatus::Release { tag, .. } => tag.clone(),
        BoardBannerStatus::NonRelease { kind_label, value } => {
            if value.is_empty() {
                kind_label.clone()
            } else {
                format!("{kind_label} ({value})")
            }
        }
        _ => fallback.unwrap_or("unknown").to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_apply(
    transport: &dyn HttpTransport,
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    opts: &ApplyOptions<'_>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> AgentExitCode {
    let pk = match config.load_public_key() {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };
    let mut state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    };

    if state.phase == AgentPhase::Failed {
        let _ = writeln!(
            err,
            "error: agent is in terminal failed state; manual recovery required"
        );
        return AgentExitCode::TerminalFailed;
    }

    if let Some(req_tag) = opts.tag_filter {
        if let Err(e) = validate_release_tag(req_tag) {
            let _ = writeln!(err, "error: {e}");
            return AgentExitCode::Error;
        }
    }

    let mut cached_board: Option<BoardBannerStatus> = None;

    let staged = if let Some(existing) = state.staged.clone() {
        if let Some(req_tag) = opts.tag_filter {
            if existing.tag != req_tag {
                let _ = writeln!(
                    err,
                    "error: requested tag '{req_tag}' does not match staged tag '{}'",
                    existing.tag
                );
                return AgentExitCode::Error;
            }
        }
        existing
    } else {
        // Nothing staged: perform one fresh poll (bypassing ETag so a prior `check` cannot mask
        // an available release with 304 Not Modified), verify, and stage the best candidate.
        let poll = match poll_latest_release(transport, &config.source, None, opts.github_token) {
            Ok(p) => p,
            Err(e) => {
                let _ = writeln!(err, "error polling releases: {e}");
                return AgentExitCode::Error;
            }
        };
        let selected = match poll {
            PollReleasesOutcome::NotModified { .. } => {
                let _ = writeln!(out, "no eligible releases found");
                return AgentExitCode::Ok;
            }
            PollReleasesOutcome::Selected { release, etag } => {
                if etag != state.etag {
                    state.etag = etag;
                }
                match release {
                    Some(r) => r,
                    None => {
                        let _ = save_state_and_status(&config.paths.state_dir, &state);
                        let _ = writeln!(out, "no eligible releases found");
                        return AgentExitCode::Ok;
                    }
                }
            }
        };
        if let Some(req_tag) = opts.tag_filter {
            if selected.tag != req_tag {
                let _ = writeln!(
                    err,
                    "error: requested tag '{req_tag}' does not match latest eligible release '{}'",
                    selected.tag
                );
                return AgentExitCode::Error;
            }
        }
        let verified = match download_and_verify_release(
            transport,
            &config.source,
            &config.trust,
            &pk,
            &selected,
            opts.github_token,
        ) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(err, "verification failed for {}: {e}", selected.tag);
                return AgentExitCode::VerificationFailed;
            }
        };
        let board = match query_board_banner(runner, config) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(err, "error querying board banner: {e}");
                return AgentExitCode::Error;
            }
        };
        let mut eval_state = state.clone();
        if eval_state.phase == AgentPhase::Blocked {
            eval_state.phase = AgentPhase::Idle;
        }
        let decision = decide_update(
            &verified.manifest.tag,
            &selected.version,
            &board,
            &config.policy,
            &eval_state,
        );
        match decision {
            UpdateDecision::ProceedToUpdate => {}
            UpdateDecision::UpToDate { ref running_tag } => {
                let _ = writeln!(
                    out,
                    "{}",
                    decision.format_human(&verified.manifest.tag, config.policy.mode)
                );
                state.installed_tag = Some(running_tag.clone());
                let _ = save_state_and_status(&config.paths.state_dir, &state);
                return AgentExitCode::Ok;
            }
            _ => {
                let _ = writeln!(
                    err,
                    "refusing apply: {}",
                    decision.format_human(&verified.manifest.tag, config.policy.mode)
                );
                return AgentExitCode::Error;
            }
        }
        let staged_rec = match stage_release_files(
            &config.paths.state_dir,
            &verified.manifest.tag,
            &verified.manifest_raw,
            &verified.signature_raw,
            &verified.firmware,
            &verified.computed_sha256,
        ) {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(err, "error staging release: {e}");
                return AgentExitCode::Error;
            }
        };
        state.staged = Some(staged_rec.clone());
        state.phase = AgentPhase::Staged;
        cleanup_old_images(&config.paths.state_dir, &state);
        if let Err(e) = save_state_and_status(&config.paths.state_dir, &state) {
            let _ = writeln!(err, "error persisting staged state: {e}");
            return AgentExitCode::Error;
        }
        cached_board = Some(board);
        staged_rec
    };

    let staged_dir = staged
        .firmware_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let verified = match verify_release_dir(staged_dir, &pk, &config.trust) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "staged release verification failed: {e}");
            return AgentExitCode::VerificationFailed;
        }
    };

    let cand_ver = match Version::parse(&verified.manifest.tag[1..]) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "error parsing staged semver: {e}");
            return AgentExitCode::VerificationFailed;
        }
    };

    let board = match cached_board {
        Some(b) => b,
        None => match query_board_banner(runner, config) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(err, "error querying board banner: {e}");
                return AgentExitCode::Error;
            }
        },
    };

    // Allow manual `apply` to proceed even if previous poll hit `Blocked`, after operator review.
    let mut eval_state = state.clone();
    if eval_state.phase == AgentPhase::Blocked {
        eval_state.phase = AgentPhase::Staged;
    }
    let decision = decide_update(
        &verified.manifest.tag,
        &cand_ver,
        &board,
        &config.policy,
        &eval_state,
    );
    match decision {
        UpdateDecision::ProceedToUpdate => {}
        UpdateDecision::UpToDate { ref running_tag } => {
            let _ = writeln!(
                out,
                "{}",
                decision.format_human(&verified.manifest.tag, config.policy.mode)
            );
            state.staged = None;
            state.installed_tag = Some(running_tag.clone());
            if let Ok(lg) = store_last_good_image(
                &config.paths.state_dir,
                &verified.manifest.tag,
                &verified.firmware,
                &verified.computed_sha256,
            ) {
                state.last_good = Some(lg);
            }
            state.phase = AgentPhase::Idle;
            cleanup_old_images(&config.paths.state_dir, &state);
            let _ = save_state_and_status(&config.paths.state_dir, &state);
            return AgentExitCode::Ok;
        }
        _ => {
            let _ = writeln!(
                err,
                "refusing apply: {}",
                decision.format_human(&verified.manifest.tag, config.policy.mode)
            );
            return AgentExitCode::Error;
        }
    }

    let current_ver = format_current_board_version(&board, state.installed_tag.as_deref());
    let programmer = config.resolve_flash_programmer();
    let (serial_port, serial_baud) = config.resolve_serial_target();

    let _ = writeln!(out, "Ready to flash firmware:");
    let _ = writeln!(out, "  Current version: {current_ver}");
    let _ = writeln!(out, "  Candidate tag:   {}", verified.manifest.tag);
    let _ = writeln!(out, "  SHA-256:         {}", verified.computed_sha256);
    let _ = writeln!(out, "  Programmer:      {programmer}");
    let _ = writeln!(out, "  Serial port:     {serial_port} ({serial_baud} baud)");

    if !opts.yes {
        if !opts.is_interactive {
            let _ = writeln!(
                err,
                "refusing to flash in a non-interactive context without --yes"
            );
            return AgentExitCode::Error;
        }
        let _ = write!(out, "Flash now? [y/N] ");
        let _ = out.flush();
        let mut answer = String::new();
        if let Err(e) = input.read_line(&mut answer) {
            let _ = writeln!(err, "error reading confirmation: {e}");
            return AgentExitCode::Error;
        }
        let norm = answer.trim().to_ascii_lowercase();
        if !matches!(norm.as_str(), "y" | "yes") {
            let _ = writeln!(out, "cancelled: firmware was not flashed");
            return AgentExitCode::Ok;
        }
    }

    match install_staged_release(runner, clock, config, &mut state, &staged) {
        Ok(InstallOutcome::Installed { tag }) => {
            let _ = writeln!(out, "installed: {tag}");
            AgentExitCode::Ok
        }
        Ok(InstallOutcome::RolledBack {
            failed_tag,
            restored_tag,
        }) => {
            let _ = writeln!(
                err,
                "install of {failed_tag} failed; rolled back to {restored_tag}"
            );
            AgentExitCode::RolledBack
        }
        Ok(InstallOutcome::DeferredGate { exit_code, detail }) => {
            let _ = writeln!(err, "deferred by gate (exit {exit_code}): {detail}");
            AgentExitCode::Error
        }
        Ok(InstallOutcome::DeferredBlocked {
            blocked_count,
            now_blocked,
            detail,
        }) => {
            let _ = writeln!(
                err,
                "deferred by safety policy (count={blocked_count}, blocked={now_blocked}): {detail}"
            );
            AgentExitCode::Error
        }
        Ok(InstallOutcome::DeferredUnknown { exit_code, detail }) => {
            let _ = writeln!(err, "deferred on CLI exit {exit_code}: {detail}");
            AgentExitCode::Error
        }
        Err(InstallError::TerminalRollbackFailed { message }) => {
            let _ = writeln!(err, "{message}");
            AgentExitCode::TerminalFailed
        }
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            AgentExitCode::Error
        }
    }
}

struct PollLogSummary {
    timestamp: String,
    http_status: String,
    candidate: String,
    decision: String,
}

fn daemon_tick_inner(
    transport: &dyn HttpTransport,
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    github_token: Option<&str>,
    net_errors: &mut u32,
    err: &mut dyn Write,
) -> (Result<bool, Duration>, PollLogSummary) {
    let ts = clock.info_timestamp();
    let mut summary = PollLogSummary {
        timestamp: ts.clone(),
        http_status: "skipped".to_string(),
        candidate: "none".to_string(),
        decision: "none".to_string(),
    };

    let pk = match config.load_public_key() {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(err, "fatal public key error: {e}");
            summary.decision = "fatal_public_key_error".to_string();
            return (Ok(true), summary);
        }
    };
    let mut state = match load_state(&config.paths.state_dir) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error loading state: {e}");
            *net_errors = net_errors.saturating_add(1);
            summary.decision = "state_load_error".to_string();
            return (
                Err(compute_backoff_duration(
                    config.source.poll_interval_s,
                    *net_errors,
                    clock.monotonic_ms(),
                )),
                summary,
            );
        }
    };

    if state.phase == AgentPhase::Failed {
        let _ = writeln!(
            err,
            "agent is in terminal failed state; exiting with status 70"
        );
        summary.decision = "terminal_failed".to_string();
        return (Ok(true), summary);
    }

    if state.phase == AgentPhase::Blocked {
        let _ = writeln!(
            err,
            "agent is blocked after {} attempts; waiting for operator intervention",
            state.blocked_count
        );
        summary.decision = format!("blocked({})", state.blocked_count);
        state.last_poll_time = Some(ts);
        state.last_poll_result = Some(summary.decision.clone());
        let _ = save_state_and_status(&config.paths.state_dir, &state);
        return (Ok(false), summary);
    }

    let poll = match poll_latest_release(
        transport,
        &config.source,
        state.etag.as_deref(),
        github_token,
    ) {
        Ok(p) => {
            *net_errors = 0;
            p
        }
        Err(e) => {
            *net_errors = net_errors.saturating_add(1);
            let wait = compute_backoff_duration(
                config.source.poll_interval_s,
                *net_errors,
                clock.monotonic_ms(),
            );
            summary.http_status = "error".to_string();
            summary.decision = format!("poll_error({e})");
            state.last_poll_time = Some(ts);
            state.last_poll_result = Some(summary.decision.clone());
            let _ = save_state_and_status(&config.paths.state_dir, &state);
            return (Err(wait), summary);
        }
    };

    let (selected_opt, response_etag, from_304) = match poll {
        PollReleasesOutcome::NotModified { .. } => {
            summary.http_status = "304".to_string();
            let reused = state.cached_candidate.as_ref().and_then(|c| {
                if !c.verified {
                    return None;
                }
                let ver = Version::parse(c.tag.strip_prefix('v')?).ok()?;
                Some(SelectedRelease {
                    tag: c.tag.clone(),
                    version: ver,
                    manifest_url: c.manifest_url.clone(),
                    signature_url: c.signature_url.clone(),
                    firmware_url: c.firmware_url.clone(),
                    firmware_asset_size: c.firmware_asset_size,
                })
            });
            (reused, state.etag.clone(), true)
        }
        PollReleasesOutcome::Selected { release, etag } => {
            summary.http_status = "200".to_string();
            (release, etag, false)
        }
    };

    state.last_poll_time = Some(ts);

    if !from_304 && selected_opt.is_none() {
        // 200 OK with no eligible releases: safe to store ETag and clear any cached candidate.
        state.etag = response_etag;
        state.cached_candidate = None;
        summary.decision = "no_eligible_releases".to_string();
        state.last_poll_result = Some(format!(
            "HTTP {} candidate=none {}",
            summary.http_status, summary.decision
        ));
        let _ = save_state_and_status(&config.paths.state_dir, &state);
    } else if let Some(selected) = selected_opt {
        summary.candidate = selected.tag.clone();
        let already_staged = state.staged.as_ref().is_some_and(|s| s.tag == selected.tag)
            && !state.failed_tags.contains(&selected.tag);

        if already_staged {
            summary.decision = "already_staged".to_string();
            if !from_304 {
                // 200 OK confirmed the already-staged release is still the best candidate.
                state.etag = response_etag;
                state.cached_candidate = Some(CachedCandidate {
                    tag: selected.tag.clone(),
                    verified: true,
                    manifest_url: selected.manifest_url.clone(),
                    signature_url: selected.signature_url.clone(),
                    firmware_url: selected.firmware_url.clone(),
                    firmware_asset_size: selected.firmware_asset_size,
                    last_decision: Some("staged".to_string()),
                });
            }
            state.last_poll_result = Some(format!(
                "HTTP {} candidate={} {}",
                summary.http_status, summary.candidate, summary.decision
            ));
            let _ = save_state_and_status(&config.paths.state_dir, &state);
        } else if !state.failed_tags.contains(&selected.tag) {
            match download_and_verify_release(
                transport,
                &config.source,
                &config.trust,
                &pk,
                &selected,
                github_token,
            ) {
                Ok(verified) => {
                    // Persist ETag + verified best candidate only AFTER verification succeeds.
                    if !from_304 {
                        state.etag = response_etag;
                    }
                    let mut cached = CachedCandidate {
                        tag: selected.tag.clone(),
                        verified: true,
                        manifest_url: selected.manifest_url.clone(),
                        signature_url: selected.signature_url.clone(),
                        firmware_url: selected.firmware_url.clone(),
                        firmware_asset_size: selected.firmware_asset_size,
                        last_decision: None,
                    };

                    let board = match query_board_banner(runner, config) {
                        Ok(b) => b,
                        Err(e) => {
                            let desc = format!("banner_query_error: {e}");
                            cached.last_decision = Some(desc.clone());
                            state.cached_candidate = Some(cached);
                            summary.decision = desc;
                            state.last_poll_result = Some(format!(
                                "HTTP {} candidate={} {}",
                                summary.http_status, summary.candidate, summary.decision
                            ));
                            let _ = save_state_and_status(&config.paths.state_dir, &state);
                            return (Ok(false), summary);
                        }
                    };
                    let decision = decide_update(
                        &verified.manifest.tag,
                        &selected.version,
                        &board,
                        &config.policy,
                        &state,
                    );
                    let human_decision =
                        decision.format_human(&verified.manifest.tag, config.policy.mode);
                    cached.last_decision = Some(human_decision.clone());
                    state.cached_candidate = Some(cached);
                    summary.decision = human_decision.clone();
                    state.last_poll_result = Some(format!(
                        "HTTP {} candidate={} {}",
                        summary.http_status, summary.candidate, summary.decision
                    ));
                    match decision {
                        UpdateDecision::ProceedToUpdate => {
                            match stage_release_files(
                                &config.paths.state_dir,
                                &verified.manifest.tag,
                                &verified.manifest_raw,
                                &verified.signature_raw,
                                &verified.firmware,
                                &verified.computed_sha256,
                            ) {
                                Ok(staged) => {
                                    state.staged = Some(staged);
                                    state.phase = AgentPhase::Staged;
                                    summary.decision = format!("staged {}", verified.manifest.tag);
                                    state.last_poll_result = Some(format!(
                                        "HTTP {} candidate={} {}",
                                        summary.http_status, summary.candidate, summary.decision
                                    ));
                                    cleanup_old_images(&config.paths.state_dir, &state);
                                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                                }
                                Err(e) => {
                                    summary.decision = format!("stage_error: {e}");
                                    state.last_poll_result = Some(format!(
                                        "HTTP {} candidate={} {}",
                                        summary.http_status, summary.candidate, summary.decision
                                    ));
                                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                                    return (Ok(false), summary);
                                }
                            }
                        }
                        UpdateDecision::DeferUnresponsive { reason }
                        | UpdateDecision::DeferCliError { reason } => {
                            state.blocked_count = state.blocked_count.saturating_add(1);
                            if state.blocked_count >= config.policy.max_blocked_retries {
                                state.phase = AgentPhase::Blocked;
                            }
                            state.last_attempt = Some(AttemptRecord {
                                tag: verified.manifest.tag,
                                outcome: format!("deferred_banner: {reason}"),
                                cli_exit_code: None,
                                time: clock.info_timestamp(),
                            });
                            let _ = save_state_and_status(&config.paths.state_dir, &state);
                            return (Ok(false), summary);
                        }
                        _ => {
                            let _ = save_state_and_status(&config.paths.state_dir, &state);
                        }
                    }
                }
                Err(VerifyError::Http(e)) => {
                    *net_errors = net_errors.saturating_add(1);
                    let wait = compute_backoff_duration(
                        config.source.poll_interval_s,
                        *net_errors,
                        clock.monotonic_ms(),
                    );
                    summary.decision = format!("download_error: {e}");
                    state.last_poll_result = Some(format!(
                        "HTTP {} candidate={} {}",
                        summary.http_status, summary.candidate, summary.decision
                    ));
                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                    return (Err(wait), summary);
                }
                Err(e) => {
                    // Verification failed: deliberately do NOT store the new ETag.
                    summary.decision = format!("rejected: {e}");
                    state.last_poll_result = Some(format!(
                        "HTTP {} candidate={} {}",
                        summary.http_status, summary.candidate, summary.decision
                    ));
                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                }
            }
        } else {
            summary.decision = "skipped_failed_tag".to_string();
            if !from_304 {
                state.etag = response_etag;
                state.cached_candidate = Some(CachedCandidate {
                    tag: selected.tag.clone(),
                    verified: true,
                    manifest_url: selected.manifest_url.clone(),
                    signature_url: selected.signature_url.clone(),
                    firmware_url: selected.firmware_url.clone(),
                    firmware_asset_size: selected.firmware_asset_size,
                    last_decision: Some("skipped_failed_tag".to_string()),
                });
            }
            state.last_poll_result = Some(format!(
                "HTTP {} candidate={} {}",
                summary.http_status, summary.candidate, summary.decision
            ));
            let _ = save_state_and_status(&config.paths.state_dir, &state);
        }
    } else {
        summary.decision = "no_cached_candidate".to_string();
        state.last_poll_result = Some(format!(
            "HTTP {} candidate=none {}",
            summary.http_status, summary.decision
        ));
        let _ = save_state_and_status(&config.paths.state_dir, &state);
    }

    if config.policy.mode == PolicyMode::Auto {
        if let Some(staged) = state.staged.clone() {
            match install_staged_release(runner, clock, config, &mut state, &staged) {
                Ok(InstallOutcome::Installed { tag }) => {
                    summary.decision = format!("installed {tag}");
                    state.last_poll_result = Some(format!(
                        "HTTP {} candidate={} {}",
                        summary.http_status, summary.candidate, summary.decision
                    ));
                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                }
                Ok(InstallOutcome::RolledBack {
                    failed_tag,
                    restored_tag,
                }) => {
                    summary.decision = format!("rolled_back {failed_tag}->{restored_tag}");
                    state.last_poll_result = Some(format!(
                        "HTTP {} candidate={} {}",
                        summary.http_status, summary.candidate, summary.decision
                    ));
                    let _ = save_state_and_status(&config.paths.state_dir, &state);
                }
                Ok(other) => {
                    summary.decision = format!("auto_install: {other:?}");
                }
                Err(InstallError::TerminalRollbackFailed { message }) => {
                    let _ = writeln!(err, "{message}");
                    summary.decision = "terminal_rollback_failed".to_string();
                    return (Ok(true), summary);
                }
                Err(e) => {
                    summary.decision = format!("auto_install_error: {e}");
                }
            }
        }
    }

    let _ = (ASSET_MANIFEST, ASSET_SIGNATURE, ASSET_FIRMWARE);
    (Ok(false), summary)
}

/// Run a single daemon poll/stage/install iteration cleanly.
/// Returns `Ok(true)` if terminal failure (`exit 70`) has been entered and daemon must stop.
pub fn daemon_tick(
    transport: &dyn HttpTransport,
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    github_token: Option<&str>,
    net_errors: &mut u32,
    err: &mut dyn Write,
) -> Result<bool, Duration> {
    let (result, summary) = daemon_tick_inner(
        transport,
        runner,
        clock,
        config,
        github_token,
        net_errors,
        err,
    );
    let next_s = match &result {
        Ok(true) => 0,
        Ok(false) => config.source.poll_interval_s,
        Err(backoff) => backoff.as_secs(),
    };
    let _ = writeln!(
        err,
        "{} http={} candidate={} decision=\"{}\" next_poll_s={}",
        summary.timestamp, summary.http_status, summary.candidate, summary.decision, next_s
    );
    result
}

pub struct DaemonOptions<'a> {
    pub github_token: Option<&'a str>,
    pub stop: &'a AtomicBool,
    pub max_ticks: Option<usize>,
}

pub fn run_daemon(
    transport: &dyn HttpTransport,
    runner: &dyn CliRunner,
    clock: &dyn Clock,
    config: &AgentConfig,
    opts: &DaemonOptions<'_>,
    err: &mut dyn Write,
) -> AgentExitCode {
    if let Err(e) = config.load_public_key() {
        let _ = writeln!(err, "refusing to start: {e}");
        return AgentExitCode::Error;
    }

    let mut net_errors = 0u32;
    let mut ticks = 0usize;
    while !opts.stop.load(Ordering::SeqCst) {
        if let Some(limit) = opts.max_ticks {
            if ticks >= limit {
                break;
            }
        }
        ticks += 1;

        let (result, summary) = daemon_tick_inner(
            transport,
            runner,
            clock,
            config,
            opts.github_token,
            &mut net_errors,
            err,
        );
        let exiting = matches!(result, Ok(true)) || opts.max_ticks.is_some_and(|l| ticks >= l);
        let next_s = if exiting {
            0
        } else {
            match &result {
                Ok(false) => config.source.poll_interval_s,
                Ok(true) => 0,
                Err(backoff) => backoff.as_secs(),
            }
        };
        let _ = writeln!(
            err,
            "{} http={} candidate={} decision=\"{}\" next_poll_s={}",
            summary.timestamp, summary.http_status, summary.candidate, summary.decision, next_s
        );

        match result {
            Ok(true) => return AgentExitCode::TerminalFailed,
            Ok(false) => {
                if exiting {
                    break;
                }
                clock.sleep(Duration::from_secs(config.source.poll_interval_s));
            }
            Err(backoff) => {
                if exiting {
                    break;
                }
                clock.sleep(backoff);
            }
        }
    }
    AgentExitCode::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::{releases_api_url, GitHubAsset, GitHubRelease};
    use crate::state::AgentState;
    use crate::traits::fakes::{FakeCliRunner, FakeClock, FakeHttpEntry, FakeHttpTransport};
    use crate::traits::HttpError;
    use crate::verify::ReleaseManifest;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::io::Cursor;

    fn sign_release_bundle(kp: &KeyPair, tag: &str, firmware: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let manifest = serde_json::to_vec_pretty(&ReleaseManifest {
            tag: tag.to_string(),
            commit: "0123456789abcdef".to_string(),
            expected_banner: format!("AA_BUILD: {tag}"),
            mcu: "STM32F446RET6".to_string(),
            preset: "Release".to_string(),
            size_bytes: firmware.len() as u64,
            sha256: sha256_hex(firmware),
            created_at: "2026-12-19T00:00:00Z".to_string(),
        })
        .unwrap();
        let sig = minisign::sign(
            Some(&kp.pk),
            &kp.sk,
            Cursor::new(&manifest),
            Some("timestamp:1\tfile:manifest.json\thashed"),
            None,
        )
        .unwrap()
        .to_string()
        .into_bytes();
        (manifest, sig)
    }

    fn publish_to_fake_http(
        http: &FakeHttpTransport,
        repo: &str,
        kp: &KeyPair,
        tag: &str,
        firmware: &[u8],
        etag: &str,
    ) {
        let (man, sig) = sign_release_bundle(kp, tag, firmware);
        let rel = GitHubRelease {
            tag_name: tag.to_string(),
            draft: false,
            prerelease: false,
            assets: vec![
                GitHubAsset {
                    name: ASSET_MANIFEST.to_string(),
                    browser_download_url: format!("https://github.com/{repo}/{tag}/manifest.json"),
                    size: man.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_SIGNATURE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{repo}/{tag}/manifest.json.minisig"
                    ),
                    size: sig.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_FIRMWARE.to_string(),
                    browser_download_url: format!("https://github.com/{repo}/{tag}/firmware.bin"),
                    size: firmware.len() as u64,
                },
            ],
        };
        http.push_response(
            releases_api_url(repo),
            Ok(FakeHttpEntry {
                status: 200,
                etag: Some(etag.to_string()),
                location: None,
                body: serde_json::to_vec(&vec![rel]).unwrap(),
            }),
        );
        http.push_ok(
            format!("https://github.com/{repo}/{tag}/manifest.json.minisig"),
            sig,
        );
        http.push_ok(
            format!("https://github.com/{repo}/{tag}/manifest.json"),
            man,
        );
        http.push_ok(
            format!("https://github.com/{repo}/{tag}/firmware.bin"),
            firmware.to_vec(),
        );
    }

    fn banner_json_release(tag: &str) -> String {
        format!(
            r#"{{"event":"banner","port":"/dev/serial0","baud":115200,"banner":"AA_BUILD: {tag}","value":"{tag}","kind":{{"Release":"{tag}"}},"kind_label":"Release","matched_expect":null}}"#
        )
    }

    fn setup_agent_env(tmp: &Path) -> (AgentConfig, KeyPair) {
        let kp = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let pub_path = tmp.join("minisign.pub");
        fs::write(&pub_path, kp.pk.to_box().unwrap().to_string()).unwrap();

        let state_dir = tmp.join("state");
        let project_dir = tmp.join("project");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join("stakhal.toml"),
            "adapter = \"stm32-cube\"\n[serial]\nport = \"/dev/serial0\"\nbaud = 115200\n",
        )
        .unwrap();

        let mut cfg = AgentConfig::default();
        cfg.trust.public_key_file = pub_path;
        cfg.paths.state_dir = state_dir;
        cfg.paths.project_dir = project_dir;
        (cfg, kp)
    }

    #[test]
    fn end_to_end_cycle_adopt_stage_apply_and_rollback_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut out = Vec::new();
        let mut err = Vec::new();

        // 1. Seed v0.1.0 via adopt (with manifest + sig)
        let fw_010 = b"fw-v0.1.0".to_vec();
        let (man_010, sig_010) = sign_release_bundle(&kp, "v0.1.0", &fw_010);
        let fw_path_010 = tmp.path().join("fw010.bin");
        let man_path_010 = tmp.path().join("man010.json");
        let sig_path_010 = tmp.path().join("man010.json.minisig");
        fs::write(&fw_path_010, &fw_010).unwrap();
        fs::write(&man_path_010, &man_010).unwrap();
        fs::write(&sig_path_010, &sig_010).unwrap();

        runner.push_cli_ok(banner_json_release("v0.1.0"));
        assert_eq!(
            cmd_adopt(
                &runner,
                &cfg,
                &AdoptRequest {
                    artifact: &fw_path_010,
                    tag: "v0.1.0",
                    manifest: Some(&man_path_010),
                    signature: Some(&sig_path_010),
                },
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );

        // 2. Publish v0.2.0, run one manual poll tick -> stages v0.2.0
        let fw_020 = b"fw-v0.2.0".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw_020, "etag-2");
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        let stop = AtomicBool::new(false);
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        let st_after_stage = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st_after_stage.phase, AgentPhase::Staged);
        assert_eq!(st_after_stage.staged.as_ref().unwrap().tag, "v0.2.0");

        // 3. Apply v0.2.0 -> banner query (v0.1.0) + flash (exit 0) -> installed v0.2.0
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        runner.push_cli_ok("verified: v0.2.0 (Release)\n");
        let mut empty_in = std::io::Cursor::new(Vec::<u8>::new());
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: Some("v0.2.0"),
                    yes: true,
                    is_interactive: false,
                    github_token: None,
                },
                &mut empty_in,
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );
        let st_after_020 = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st_after_020.installed_tag.as_deref(), Some("v0.2.0"));
        assert_eq!(st_after_020.last_good.as_ref().unwrap().tag, "v0.2.0");
        assert_eq!(st_after_020.phase, AgentPhase::Idle);

        // 4. Publish v0.3.0 in auto mode -> install returns exit 2 -> rolls back to v0.2.0
        let mut auto_cfg = cfg.clone();
        auto_cfg.policy.mode = PolicyMode::Auto;
        let fw_030 = b"fw-v0.3.0-bad".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.3.0", &fw_030, "etag-3");
        runner.push_cli_ok(banner_json_release("v0.2.0")); // decision banner check
        runner.push_cli_exit(2, "", "banner mismatch"); // flash v0.3.0 fails verify
        runner.push_cli_ok("verified: v0.2.0 (Release)\n"); // rollback succeeds

        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &auto_cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        let st_final = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st_final.phase, AgentPhase::RolledBack);
        assert_eq!(st_final.installed_tag.as_deref(), Some("v0.2.0"));
        assert_eq!(st_final.failed_tags, vec!["v0.3.0".to_string()]);
    }

    #[test]
    fn check_does_not_modify_state_or_etag() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let mut out = Vec::new();
        let mut err = Vec::new();

        let fw = b"fw-0.2.0".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw, "etag-check");
        runner.push_cli_ok(banner_json_release("v0.1.0"));

        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, false, false, &mut out, &mut err),
            AgentExitCode::Ok
        );
        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert!(st.etag.is_none(), "check must NOT overwrite run's ETag");
        assert!(st.cached_candidate.is_none());
        assert!(st.staged.is_none());
        assert!(st.installed_tag.is_none());
        assert_eq!(st.phase, AgentPhase::Idle);
    }

    #[test]
    fn not_modified_304_with_known_unstaged_candidate_still_stages() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut net_errors = 0;
        let mut err = Vec::new();

        // Tick 1: 200 OK with v0.2.0, verification passes, but board is unresponsive -> not staged.
        let fw = b"fw-0.2.0".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw, "etag-2");
        runner.push_cli_exit(
            4,
            r#"{"event":"error","exit_code":4,"message":"timeout"}"#,
            "",
        );

        assert_eq!(
            daemon_tick(
                &http,
                &runner,
                &clock,
                &cfg,
                None,
                &mut net_errors,
                &mut err
            ),
            Ok(false)
        );
        let st1 = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st1.etag.as_deref(), Some("etag-2"));
        assert_eq!(st1.cached_candidate.as_ref().unwrap().tag, "v0.2.0");
        assert!(st1.cached_candidate.as_ref().unwrap().verified);
        assert!(st1.staged.is_none());

        // Tick 2: 304 Not Modified, board now responds v0.1.0 -> must reuse cached candidate & stage.
        let (man, sig) = sign_release_bundle(&kp, "v0.2.0", &fw);
        http.push_response(
            releases_api_url(&cfg.source.repo),
            Ok(FakeHttpEntry::not_modified("etag-2")),
        );
        http.push_ok(
            format!(
                "https://github.com/{}/v0.2.0/manifest.json.minisig",
                cfg.source.repo
            ),
            sig,
        );
        http.push_ok(
            format!(
                "https://github.com/{}/v0.2.0/manifest.json",
                cfg.source.repo
            ),
            man,
        );
        http.push_ok(
            format!("https://github.com/{}/v0.2.0/firmware.bin", cfg.source.repo),
            fw,
        );
        runner.push_cli_ok(banner_json_release("v0.1.0"));

        assert_eq!(
            daemon_tick(
                &http,
                &runner,
                &clock,
                &cfg,
                None,
                &mut net_errors,
                &mut err
            ),
            Ok(false)
        );
        let st2 = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st2.phase, AgentPhase::Staged);
        assert_eq!(st2.staged.as_ref().unwrap().tag, "v0.2.0");
    }

    #[test]
    fn check_followed_by_run_still_stages() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut out = Vec::new();
        let mut err = Vec::new();

        let fw = b"fw-0.2.0".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw, "etag-chk");
        runner.push_cli_ok(banner_json_release("v0.1.0"));

        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, false, false, &mut out, &mut err),
            AgentExitCode::Ok
        );
        assert!(load_state(&cfg.paths.state_dir).unwrap().etag.is_none());

        // `run` next still sends no stale ETag and stages v0.2.0.
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw, "etag-run");
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        let stop = AtomicBool::new(false);
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st.phase, AgentPhase::Staged);
        assert_eq!(st.staged.as_ref().unwrap().tag, "v0.2.0");
        assert_eq!(st.etag.as_deref(), Some("etag-run"));
    }

    #[test]
    fn response_200_after_list_changed_replaces_stored_candidate() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut net_errors = 0;
        let mut err = Vec::new();

        // First 200: v0.2.0 (deferred because board unresponsive).
        publish_to_fake_http(
            &http,
            &cfg.source.repo,
            &kp,
            "v0.2.0",
            b"fw-0.2.0",
            "etag-a",
        );
        runner.push_cli_exit(
            4,
            r#"{"event":"error","exit_code":4,"message":"timeout"}"#,
            "",
        );
        assert_eq!(
            daemon_tick(
                &http,
                &runner,
                &clock,
                &cfg,
                None,
                &mut net_errors,
                &mut err
            ),
            Ok(false)
        );
        assert_eq!(
            load_state(&cfg.paths.state_dir)
                .unwrap()
                .cached_candidate
                .unwrap()
                .tag,
            "v0.2.0"
        );

        // Second 200: v0.3.0 appears -> replaces stored candidate & ETag and stages v0.3.0.
        publish_to_fake_http(
            &http,
            &cfg.source.repo,
            &kp,
            "v0.3.0",
            b"fw-0.3.0",
            "etag-b",
        );
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        assert_eq!(
            daemon_tick(
                &http,
                &runner,
                &clock,
                &cfg,
                None,
                &mut net_errors,
                &mut err
            ),
            Ok(false)
        );
        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st.etag.as_deref(), Some("etag-b"));
        assert_eq!(st.cached_candidate.as_ref().unwrap().tag, "v0.3.0");
        assert_eq!(st.staged.as_ref().unwrap().tag, "v0.3.0");
    }

    #[test]
    fn failed_verification_does_not_store_etag() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut net_errors = 0;
        let mut err = Vec::new();

        // Publish v0.2.0 with tampered firmware bytes.
        let fw = b"fw-0.2.0".to_vec();
        let (man, sig) = sign_release_bundle(&kp, "v0.2.0", &fw);
        let mut tampered_fw = fw.clone();
        tampered_fw[0] ^= 0xFF;
        let rel = GitHubRelease {
            tag_name: "v0.2.0".to_string(),
            draft: false,
            prerelease: false,
            assets: vec![
                GitHubAsset {
                    name: ASSET_MANIFEST.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/manifest.json",
                        cfg.source.repo
                    ),
                    size: man.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_SIGNATURE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/manifest.json.minisig",
                        cfg.source.repo
                    ),
                    size: sig.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_FIRMWARE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/firmware.bin",
                        cfg.source.repo
                    ),
                    size: tampered_fw.len() as u64,
                },
            ],
        };
        http.push_response(
            releases_api_url(&cfg.source.repo),
            Ok(FakeHttpEntry {
                status: 200,
                etag: Some("etag-bad".to_string()),
                location: None,
                body: serde_json::to_vec(&vec![rel]).unwrap(),
            }),
        );
        http.push_ok(
            format!(
                "https://github.com/{}/v0.2.0/manifest.json.minisig",
                cfg.source.repo
            ),
            sig,
        );
        http.push_ok(
            format!(
                "https://github.com/{}/v0.2.0/manifest.json",
                cfg.source.repo
            ),
            man,
        );
        http.push_ok(
            format!("https://github.com/{}/v0.2.0/firmware.bin", cfg.source.repo),
            tampered_fw,
        );

        assert_eq!(
            daemon_tick(
                &http,
                &runner,
                &clock,
                &cfg,
                None,
                &mut net_errors,
                &mut err
            ),
            Ok(false)
        );
        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert!(
            st.etag.is_none(),
            "failed verification must NOT store the new ETag"
        );
        assert!(st.cached_candidate.is_none());
        assert!(st.staged.is_none());
    }

    #[test]
    fn check_and_status_print_human_readable_and_json_output() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let mut out = Vec::new();
        let mut err = Vec::new();

        // Seed last-good v0.1.0 so ProceedToUpdate triggers for v0.1.1.
        let fw010 = b"fw-0.1.0";
        let lg = store_last_good_image(&cfg.paths.state_dir, "v0.1.0", fw010, &sha256_hex(fw010))
            .unwrap();
        save_state_and_status(
            &cfg.paths.state_dir,
            &AgentState {
                installed_tag: Some("v0.1.0".to_string()),
                last_good: Some(lg),
                phase: AgentPhase::RolledBack,
                failed_tags: vec!["v0.0.9".to_string()],
                blocked_count: 2,
                last_attempt: Some(AttemptRecord {
                    tag: "v0.0.9".to_string(),
                    outcome: "rolled_back".to_string(),
                    cli_exit_code: Some(2),
                    time: "2026-12-20T00:00:00Z".to_string(),
                }),
                ..Default::default()
            },
        )
        .unwrap();

        // status human-readable uses friendly phase label, not Rust Debug name
        cmd_status(&cfg, false, &mut out, &mut err);
        let status_human = String::from_utf8(out.clone()).unwrap();
        assert!(status_human.contains("Phase: rolled back"));
        assert!(status_human.contains("Installed: v0.1.0"));
        assert!(status_human.contains("Staged: none"));
        assert!(status_human.contains("Blocked count: 2"));
        assert!(status_human.contains("Failed tags: v0.0.9"));
        assert!(status_human.contains("Last attempt: v0.0.9 (rolled_back at 2026-12-20T00:00:00Z)"));
        assert!(!status_human.contains("RolledBack"));

        // status --json keeps machine representation
        out.clear();
        cmd_status(&cfg, true, &mut out, &mut err);
        let status_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status_json["phase"], "rolled_back");
        assert_eq!(status_json["installed_tag"], "v0.1.0");

        // Reset to Idle for check tests
        let mut st = load_state(&cfg.paths.state_dir).unwrap();
        st.phase = AgentPhase::Idle;
        st.blocked_count = 0;
        save_state_and_status(&cfg.paths.state_dir, &st).unwrap();

        // check human-readable: up to date
        let fw = b"fw-0.1.0".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.1.0", &fw, "etag-up");
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        out.clear();
        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, false, false, &mut out, &mut err),
            AgentExitCode::Ok
        );
        assert_eq!(
            String::from_utf8(out.clone()).unwrap().trim(),
            "up to date: the board runs v0.1.0"
        );

        // check --json: up to date machine form
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.1.0", &fw, "etag-up2");
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        out.clear();
        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, true, false, &mut out, &mut err),
            AgentExitCode::Ok
        );
        let check_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(check_json["outcome"], "evaluated");
        assert_eq!(check_json["candidate"], "v0.1.0");
        assert_eq!(check_json["decision"], "up_to_date");
        assert_eq!(check_json["running_tag"], "v0.1.0");

        // check human-readable: update available in manual mode
        let fw_next = b"fw-0.1.1".to_vec();
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.1.1", &fw_next, "etag-new");
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        out.clear();
        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, false, false, &mut out, &mut err),
            AgentExitCode::Ok
        );
        assert_eq!(
            String::from_utf8(out.clone()).unwrap().trim(),
            "v0.1.1 is available and verified (signature, sha256, mcu, preset). Mode is manual: run `stakhal-agent apply`"
        );
    }

    #[test]
    fn network_error_triggers_exponential_backoff_without_crashing() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, _) = setup_agent_env(tmp.path());
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut err = Vec::new();

        http.push_response(
            releases_api_url(&cfg.source.repo),
            Err(HttpError::Transport("dns failed".to_string())),
        );
        http.push_response(
            releases_api_url(&cfg.source.repo),
            Err(HttpError::Transport("dns failed again".to_string())),
        );

        let stop = AtomicBool::new(false);
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(2),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        assert_eq!(clock.sleeps.borrow().len(), 1);
        assert!(clock.sleeps.borrow()[0] <= Duration::from_secs(cfg.source.poll_interval_s));
    }

    #[test]
    fn clear_failed_and_verify_release_work_on_good_and_tampered_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut cfg, kp) = setup_agent_env(tmp.path());
        cfg.trust.public_key_file = Path::new("tests/fixtures/v0.1.0/minisign.pub").to_path_buf();
        let _ = kp;
        let mut out = Vec::new();
        let mut err = Vec::new();

        // Good v0.1.0 fixture dir
        assert_eq!(
            cmd_verify_release(Path::new("tests/fixtures/v0.1.0"), &cfg, &mut out, &mut err),
            AgentExitCode::Ok
        );
        assert!(String::from_utf8_lossy(&out).contains("PASS: v0.1.0"));

        // Tampered copy
        let bad_dir = tmp.path().join("tampered");
        fs::create_dir_all(&bad_dir).unwrap();
        fs::copy(
            "tests/fixtures/v0.1.0/manifest.json",
            bad_dir.join("manifest.json"),
        )
        .unwrap();
        fs::copy(
            "tests/fixtures/v0.1.0/manifest.json.minisig",
            bad_dir.join("manifest.json.minisig"),
        )
        .unwrap();
        let mut fw = fs::read("tests/fixtures/v0.1.0/firmware.bin").unwrap();
        fw[0] ^= 0xFF;
        fs::write(bad_dir.join("firmware.bin"), fw).unwrap();
        assert_eq!(
            cmd_verify_release(&bad_dir, &cfg, &mut out, &mut err),
            AgentExitCode::VerificationFailed
        );

        // clear-failed restores Idle from RolledBack and removes tag
        let st = AgentState {
            failed_tags: vec!["v0.3.0".to_string()],
            blocked_count: 5,
            phase: AgentPhase::RolledBack,
            ..Default::default()
        };
        save_state_and_status(&cfg.paths.state_dir, &st).unwrap();
        assert_eq!(
            cmd_clear_failed(&cfg, "v0.3.0", &mut out, &mut err),
            AgentExitCode::Ok
        );
        let reloaded = load_state(&cfg.paths.state_dir).unwrap();
        assert!(reloaded.failed_tags.is_empty());
        assert_eq!(reloaded.phase, AgentPhase::Idle);
        assert_eq!(reloaded.blocked_count, 0);
    }

    #[test]
    fn terminal_failed_state_returns_exit_70_immediately() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, _) = setup_agent_env(tmp.path());
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut err = Vec::new();

        save_state_and_status(
            &cfg.paths.state_dir,
            &AgentState {
                phase: AgentPhase::Failed,
                ..Default::default()
            },
        )
        .unwrap();

        let stop = AtomicBool::new(false);
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::TerminalFailed
        );
        assert!(http.recorded_requests.borrow().is_empty());
    }

    #[test]
    fn adopt_works_without_manifest_and_rejects_mismatched_board_banner() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, _) = setup_agent_env(tmp.path());
        let runner = FakeCliRunner::new();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let fw_path = tmp.path().join("adopted.bin");
        fs::write(&fw_path, b"adopted-fw").unwrap();

        // Board reports wrong tag -> VerificationFailed
        runner.push_cli_ok(banner_json_release("v0.0.9"));
        assert_eq!(
            cmd_adopt(
                &runner,
                &cfg,
                &AdoptRequest {
                    artifact: &fw_path,
                    tag: "v0.1.0",
                    manifest: None,
                    signature: None,
                },
                &mut out,
                &mut err
            ),
            AgentExitCode::VerificationFailed
        );

        // Board reports matching tag -> Ok
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        assert_eq!(
            cmd_adopt(
                &runner,
                &cfg,
                &AdoptRequest {
                    artifact: &fw_path,
                    tag: "v0.1.0",
                    manifest: None,
                    signature: None,
                },
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );
        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st.last_good.unwrap().tag, "v0.1.0");
    }

    #[test]
    fn failed_tag_is_never_retried_across_subsequent_daemon_ticks() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut cfg, kp) = setup_agent_env(tmp.path());
        cfg.policy.mode = PolicyMode::Auto;
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut err = Vec::new();

        // Seed v0.1.0 as last-good.
        let fw_010 = b"fw-0.1.0";
        let lg = store_last_good_image(&cfg.paths.state_dir, "v0.1.0", fw_010, &sha256_hex(fw_010))
            .unwrap();
        save_state_and_status(
            &cfg.paths.state_dir,
            &AgentState {
                installed_tag: Some("v0.1.0".to_string()),
                last_good: Some(lg),
                ..Default::default()
            },
        )
        .unwrap();

        // Tick 1: v0.2.0 flashes (exit 2) and rolls back to v0.1.0 -> v0.2.0 recorded in failed_tags.
        let fw_020 = b"fw-0.2.0-bad";
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", fw_020, "etag-2");
        runner.push_cli_ok(banner_json_release("v0.1.0")); // decision banner query
        runner.push_cli_exit(2, "", "banner mismatch"); // flash v0.2.0 fails
        runner.push_cli_ok("verified: v0.1.0 (Release)\n"); // rollback succeeds

        let stop = AtomicBool::new(false);
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        let calls_after_tick1 = runner.cli_calls.borrow().len();
        assert_eq!(calls_after_tick1, 3);
        let http_after_tick1 = http.recorded_requests.borrow().len();
        assert_eq!(http_after_tick1, 4);

        // Ticks 2 & 3: API still returns v0.2.0 (only API JSON queued; NO assets or CLI flashes).
        let (man_020, sig_020) = sign_release_bundle(&kp, "v0.2.0", fw_020);
        let rel_020 = GitHubRelease {
            tag_name: "v0.2.0".to_string(),
            draft: false,
            prerelease: false,
            assets: vec![
                GitHubAsset {
                    name: ASSET_MANIFEST.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/manifest.json",
                        cfg.source.repo
                    ),
                    size: man_020.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_SIGNATURE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/manifest.json.minisig",
                        cfg.source.repo
                    ),
                    size: sig_020.len() as u64,
                },
                GitHubAsset {
                    name: ASSET_FIRMWARE.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{}/v0.2.0/firmware.bin",
                        cfg.source.repo
                    ),
                    size: fw_020.len() as u64,
                },
            ],
        };
        for etag in ["etag-2b", "etag-2c"] {
            http.push_response(
                releases_api_url(&cfg.source.repo),
                Ok(FakeHttpEntry {
                    status: 200,
                    etag: Some(etag.to_string()),
                    location: None,
                    body: serde_json::to_vec(&vec![rel_020.clone()]).unwrap(),
                }),
            );
        }

        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(2),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        // Zero new CLI calls and only the 2 API polls (no asset downloads or flash retries).
        assert_eq!(runner.cli_calls.borrow().len(), calls_after_tick1);
        assert_eq!(http.recorded_requests.borrow().len(), http_after_tick1 + 2);

        let st = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(st.failed_tags, vec!["v0.2.0".to_string()]);
        assert!(st.staged.is_none());
        assert_eq!(st.phase, AgentPhase::RolledBack);
    }

    fn seed_last_good_v010(cfg: &AgentConfig) {
        let fw_010 = b"fw-0.1.0";
        let lg = store_last_good_image(&cfg.paths.state_dir, "v0.1.0", fw_010, &sha256_hex(fw_010))
            .unwrap();
        save_state_and_status(
            &cfg.paths.state_dir,
            &AgentState {
                installed_tag: Some("v0.1.0".to_string()),
                last_good: Some(lg),
                ..Default::default()
            },
        )
        .unwrap();
    }

    fn stage_v020(cfg: &AgentConfig, kp: &KeyPair) -> Vec<u8> {
        let fw = b"fw-v0.2.0".to_vec();
        let (man, sig) = sign_release_bundle(kp, "v0.2.0", &fw);
        let staged = stage_release_files(
            &cfg.paths.state_dir,
            "v0.2.0",
            &man,
            &sig,
            &fw,
            &sha256_hex(&fw),
        )
        .unwrap();
        let mut st = load_state(&cfg.paths.state_dir).unwrap();
        st.staged = Some(staged);
        st.phase = AgentPhase::Staged;
        save_state_and_status(&cfg.paths.state_dir, &st).unwrap();
        fw
    }

    #[test]
    fn apply_nothing_staged_polls_verifies_stages_prompts_and_flashes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut cfg, kp) = setup_agent_env(tmp.path());
        cfg.gate.command = vec!["gate-check".to_string()];
        seed_last_good_v010(&cfg);

        // Even with a stale ETag from an earlier `check`, `apply` must poll cleanly.
        let mut st = load_state(&cfg.paths.state_dir).unwrap();
        st.etag = Some("etag-from-check".to_string());
        save_state_and_status(&cfg.paths.state_dir, &st).unwrap();

        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let fw = b"fw-v0.2.0-self-contained".to_vec();
        let expected_sha = sha256_hex(&fw);
        publish_to_fake_http(&http, &cfg.source.repo, &kp, "v0.2.0", &fw, "etag-apply");

        runner.push_cli_ok(banner_json_release("v0.1.0"));
        runner.push_gate_exit(0);
        runner.push_cli_ok("verified: v0.2.0 (Release)\n");

        let mut input = std::io::Cursor::new(b"y\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: None,
                    yes: false,
                    is_interactive: true,
                    github_token: None,
                },
                &mut input,
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );

        let stdout = String::from_utf8(out).unwrap();
        assert!(stdout.contains("Current version: v0.1.0"));
        assert!(stdout.contains("Candidate tag:   v0.2.0"));
        assert!(stdout.contains(&expected_sha));
        assert!(stdout.contains("Programmer:      st-flash"));
        assert!(stdout.contains("Serial port:     /dev/serial0 (115200 baud)"));
        assert!(stdout.contains("Flash now? [y/N] "));
        assert!(stdout.contains("installed: v0.2.0"));
        assert_eq!(runner.gate_calls.borrow().len(), 1);
        assert_eq!(http.recorded_requests.borrow().len(), 4);

        let after = load_state(&cfg.paths.state_dir).unwrap();
        assert_eq!(after.installed_tag.as_deref(), Some("v0.2.0"));
        assert!(after.staged.is_none());
    }

    #[test]
    fn apply_already_staged_does_not_poll_and_honors_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut cfg, kp) = setup_agent_env(tmp.path());
        cfg.gate.command = vec!["gate-check".to_string()];
        seed_last_good_v010(&cfg);
        stage_v020(&cfg, &kp);

        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();

        runner.push_cli_ok(banner_json_release("v0.1.0"));
        runner.push_gate_exit(1);

        let mut input = std::io::Cursor::new(b"yes\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: None,
                    yes: false,
                    is_interactive: true,
                    github_token: None,
                },
                &mut input,
                &mut out,
                &mut err
            ),
            AgentExitCode::Error
        );
        assert!(http.recorded_requests.borrow().is_empty());
        assert!(String::from_utf8(err).unwrap().contains("deferred by gate"));
        assert_eq!(runner.gate_calls.borrow().len(), 1);
        assert_eq!(runner.cli_calls.borrow().len(), 1); // only banner, NO flash
    }

    #[test]
    fn apply_declined_aborts_without_flashing_and_keeps_staged() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        stage_v020(&cfg, &kp);

        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        runner.push_cli_ok(banner_json_release("v0.1.0"));

        let mut input = std::io::Cursor::new(b"n\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: None,
                    yes: false,
                    is_interactive: true,
                    github_token: None,
                },
                &mut input,
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );
        let stdout = String::from_utf8(out).unwrap();
        assert!(stdout.contains("Flash now? [y/N] "));
        assert!(stdout.contains("cancelled: firmware was not flashed"));
        assert_eq!(runner.cli_calls.borrow().len(), 1); // banner only
        assert_eq!(
            load_state(&cfg.paths.state_dir)
                .unwrap()
                .staged
                .unwrap()
                .tag,
            "v0.2.0"
        );
    }

    #[test]
    fn apply_yes_skips_prompt_even_when_non_interactive() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        stage_v020(&cfg, &kp);

        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        runner.push_cli_ok("verified: v0.2.0 (Release)\n");

        let mut input = std::io::Cursor::new(Vec::<u8>::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: None,
                    yes: true,
                    is_interactive: false,
                    github_token: None,
                },
                &mut input,
                &mut out,
                &mut err
            ),
            AgentExitCode::Ok
        );
        let stdout = String::from_utf8(out).unwrap();
        assert!(!stdout.contains("Flash now? [y/N]"));
        assert!(stdout.contains("installed: v0.2.0"));
        assert_eq!(runner.cli_calls.borrow().len(), 2); // banner + flash
    }

    #[test]
    fn apply_non_interactive_without_yes_refuses_and_keeps_staged() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        stage_v020(&cfg, &kp);

        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        runner.push_cli_ok(banner_json_release("v0.1.0"));

        let mut input = std::io::Cursor::new(b"y\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cmd_apply(
                &http,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: None,
                    yes: false,
                    is_interactive: false,
                    github_token: None,
                },
                &mut input,
                &mut out,
                &mut err
            ),
            AgentExitCode::Error
        );
        let stderr = String::from_utf8(err).unwrap();
        assert!(stderr.contains("non-interactive"));
        assert!(stderr.contains("--yes"));
        assert_eq!(runner.cli_calls.borrow().len(), 1); // banner only
        assert_eq!(
            load_state(&cfg.paths.state_dir)
                .unwrap()
                .staged
                .unwrap()
                .tag,
            "v0.2.0"
        );
    }

    #[test]
    fn check_refresh_ignores_cached_etag_and_run_logs_poll_and_updates_status() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, kp) = setup_agent_env(tmp.path());
        seed_last_good_v010(&cfg);
        let http = FakeHttpTransport::new();
        let runner = FakeCliRunner::new();
        let clock = FakeClock::default();
        let mut out = Vec::new();
        let mut err = Vec::new();

        // Seed a cached ETag in state.json.
        let mut st = load_state(&cfg.paths.state_dir).unwrap();
        st.etag = Some("etag-cached".to_string());
        save_state_and_status(&cfg.paths.state_dir, &st).unwrap();

        // `check --refresh` must NOT send If-None-Match.
        publish_to_fake_http(
            &http,
            &cfg.source.repo,
            &kp,
            "v0.2.0",
            b"fw-0.2.0",
            "etag-new",
        );
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        assert_eq!(
            cmd_check(&http, &runner, &cfg, None, false, true, &mut out, &mut err),
            AgentExitCode::Ok
        );
        {
            let reqs = http.recorded_requests.borrow();
            assert!(!reqs[0].1.iter().any(|(k, _)| k == "If-None-Match"));
        }
        assert_eq!(
            load_state(&cfg.paths.state_dir).unwrap().etag.as_deref(),
            Some("etag-cached")
        );

        // `run --once` (max_ticks: Some(1)) logs one line to stderr and populates last_poll_* + etag_cached.
        http.recorded_requests.borrow_mut().clear();
        publish_to_fake_http(
            &http,
            &cfg.source.repo,
            &kp,
            "v0.2.0",
            b"fw-0.2.0",
            "etag-run",
        );
        runner.push_cli_ok(banner_json_release("v0.1.0"));
        let stop = AtomicBool::new(false);
        err.clear();
        assert_eq!(
            run_daemon(
                &http,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: None,
                    stop: &stop,
                    max_ticks: Some(1),
                },
                &mut err
            ),
            AgentExitCode::Ok
        );
        let log_line = String::from_utf8(err.clone()).unwrap();
        assert!(log_line.contains("http=200"), "log: {log_line}");
        assert!(log_line.contains("candidate=v0.2.0"), "log: {log_line}");
        assert!(log_line.contains("staged v0.2.0"), "log: {log_line}");
        assert!(log_line.contains("next_poll_s=0"), "log: {log_line}");

        out.clear();
        err.clear();
        cmd_status(&cfg, false, &mut out, &mut err);
        let status_txt = String::from_utf8(out.clone()).unwrap();
        assert!(status_txt.contains("ETag cached: yes"), "{status_txt}");
        assert!(status_txt.contains("Last poll:"), "{status_txt}");
        assert!(status_txt.contains("staged v0.2.0"), "{status_txt}");

        out.clear();
        cmd_status(&cfg, true, &mut out, &mut err);
        let status_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status_json["etag_cached"], true);
        assert!(status_json["last_poll_time"].is_string());
        assert!(status_json["last_poll_result"]
            .as_str()
            .unwrap()
            .contains("staged v0.2.0"));
    }
}
