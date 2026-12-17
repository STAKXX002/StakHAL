use clap::ValueEnum;
use serde::Serialize;
use stakhal_core::adapter::{
    load_manifest_from_dir, resolve_adapter_with_manifest, resolve_effective_plans,
    validate_flash_plan, AdapterProfile, AdapterRegistry, BannerSpec, BuildPlan, DetectionOutcome,
    FlashPlan, ProjectAdapter, ProjectManifest, ResolvedAdapterSelection, Step,
};
use stakhal_toolchain::builder::{detect_build_system, resolve_artifact_for_build_plan};
use stakhal_toolchain::makefile::ArtifactResolution;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Stable process exit codes documented for headless automation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum CliExitCode {
    Ok = 0,
    Other = 1,
    BannerRejected = 2,
    FlashFailed = 3,
    PolicyRefused = 4,
    InvalidInput = 5,
}

impl CliExitCode {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Which plan to render for `stakhal-cli plan <kind> <project>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PlanKind {
    Flash,
    Build,
}

#[derive(Debug, Serialize)]
struct DetectJsonEvent<'a> {
    event: &'static str,
    project: String,
    status: &'static str,
    adapter_id: Option<&'a str>,
    display_name: Option<String>,
    confidence: Option<String>,
    from_manifest_override: bool,
    evidence: Vec<String>,
    warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PlanJsonEvent<'a> {
    event: &'static str,
    kind: &'static str,
    adapter_id: &'a str,
    artifact: String,
    build_plan: Option<&'a BuildPlan>,
    flash_plan: Option<&'a FlashPlan>,
    banner_spec: &'a BannerSpec,
}

#[derive(Debug, Serialize)]
pub struct ErrorJsonEvent {
    pub event: &'static str,
    pub exit_code: i32,
    pub message: String,
}

pub fn emit_json_line<T: Serialize>(out: &mut dyn Write, value: &T) {
    if let Ok(line) = serde_json::to_string(value) {
        let _ = writeln!(out, "{line}");
    }
}

pub fn emit_error(
    code: CliExitCode,
    message: &str,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    if json {
        emit_json_line(
            out,
            &ErrorJsonEvent {
                event: "error",
                exit_code: code.as_i32(),
                message: message.to_string(),
            },
        );
    }
    let _ = writeln!(err, "error: {message}");
    code
}

pub struct LoadedProject {
    pub project_dir: PathBuf,
    pub adapter: Arc<dyn ProjectAdapter>,
    pub selection: ResolvedAdapterSelection,
    pub manifest: Option<ProjectManifest>,
    pub warnings: Vec<String>,
}

/// Overrides supplied via CLI flags on top of `stakhal.toml` and adapter defaults.
#[derive(Debug, Default, Clone)]
pub struct PlanOverrides {
    pub artifact: Option<PathBuf>,
    pub programmer: Option<String>,
    pub method: Option<String>,
}

/// Load `stakhal.toml` (validating it if present) and resolve the project adapter.
pub fn load_project(
    project: &Path,
    overrides: &PlanOverrides,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<LoadedProject, CliExitCode> {
    if !project.exists() {
        return Err(emit_error(
            CliExitCode::InvalidInput,
            &format!("project directory '{}' does not exist", project.display()),
            json,
            out,
            err,
        ));
    }

    let parsed = match load_manifest_from_dir(project) {
        Ok(p) => p,
        Err(e) => {
            return Err(emit_error(
                CliExitCode::InvalidInput,
                &format!("failed to load stakhal.toml: {e}"),
                json,
                out,
                err,
            ));
        }
    };

    let (mut manifest, warnings) = match parsed {
        Some(p) => {
            if let Err(e) = p.manifest.validate() {
                return Err(emit_error(
                    CliExitCode::InvalidInput,
                    &format!("invalid stakhal.toml: {e}"),
                    json,
                    out,
                    err,
                ));
            }
            (Some(p.manifest), p.warnings)
        }
        None => (None, Vec::new()),
    };

    for w in &warnings {
        let _ = writeln!(err, "warning: {w}");
    }

    // Apply CLI programmer/method overrides on top of the loaded manifest (creating one if absent)
    // so validate() checks unknown programmers or missing [swd_gpio]/[gpio] consistently.
    if overrides.programmer.is_some() || overrides.method.is_some() {
        let m = manifest.get_or_insert_with(ProjectManifest::default);
        if let Some(ref p) = overrides.programmer {
            m.flash.programmer = Some(p.clone());
        }
        if let Some(ref method) = overrides.method {
            m.flash.method = Some(method.clone());
        }
        if let Err(e) = m.validate() {
            return Err(emit_error(
                CliExitCode::InvalidInput,
                &format!("invalid CLI flash configuration: {e}"),
                json,
                out,
                err,
            ));
        }
    }

    let registry = AdapterRegistry::with_builtins();
    let selection = resolve_adapter_with_manifest(&registry, project, manifest.as_ref());
    let adapter = match selection.adapter.clone() {
        Some(a) => a,
        None => {
            let msg = match &selection.outcome {
                DetectionOutcome::NoneFound => {
                    format!("no project adapter detected for '{}'", project.display())
                }
                DetectionOutcome::Ambiguous { candidates, .. } => {
                    let ids: Vec<&str> = candidates.iter().map(|c| c.adapter_id.as_str()).collect();
                    format!(
                        "multiple adapters matched '{}': {}",
                        project.display(),
                        ids.join(", ")
                    )
                }
                DetectionOutcome::Unique(_) => "resolved adapter missing from registry".to_string(),
            };
            return Err(emit_error(CliExitCode::InvalidInput, &msg, json, out, err));
        }
    };

    Ok(LoadedProject {
        project_dir: project.to_path_buf(),
        adapter,
        selection,
        manifest,
        warnings,
    })
}

pub fn resolve_artifact_path(
    project_dir: &Path,
    adapter: &dyn ProjectAdapter,
    manifest: Option<&ProjectManifest>,
    explicit: Option<&Path>,
) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    let profile = AdapterProfile::default();
    let (build_plan, _, _) = resolve_effective_plans(
        adapter,
        project_dir,
        &profile,
        &project_dir.join("build/firmware.bin"),
        manifest,
    );
    let found = resolve_artifact_for_build_plan(
        project_dir,
        Some(&build_plan),
        detect_build_system(project_dir).as_ref(),
    );
    match found {
        ArtifactResolution::Exact(path) => return path,
        ArtifactResolution::MultipleCandidates(paths) => {
            if let Some(first) = paths.into_iter().next() {
                return first;
            }
        }
        ArtifactResolution::NoneFound(_) | ArtifactResolution::ConversionFailed(_) => {}
    }
    if let Some(first_pat) = build_plan.artifact_patterns.first() {
        let stripped = first_pat.replace('*', "firmware");
        return project_dir.join(stripped);
    }
    project_dir.join("build/firmware.bin")
}

/// Format a validated [`FlashPlan`] as deterministic human-readable text.
pub fn format_flash_plan_steps(plan: &FlashPlan, adapter_id: &str, artifact: &Path) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Adapter: {adapter_id}"));
    lines.push(format!("Artifact: {}", artifact.display()));

    if !plan.before_hooks.is_empty() {
        lines.push("Before hooks:".to_string());
        for (i, h) in plan.before_hooks.iter().enumerate() {
            lines.push(format!("  [before:{i}] {}", h.display_command()));
        }
    }

    lines.push(format!("Steps ({}):", plan.steps.len()));
    for (i, step) in plan.steps.iter().enumerate() {
        lines.push(format!("  [{i}] {}", describe_step(step)));
    }

    if !plan.cleanup.is_empty() {
        lines.push(format!("Cleanup ({}):", plan.cleanup.len()));
        for (i, step) in plan.cleanup.iter().enumerate() {
            lines.push(format!("  [cleanup:{i}] {}", describe_step(step)));
        }
    }

    if !plan.after_hooks.is_empty() {
        lines.push("After hooks:".to_string());
        for (i, h) in plan.after_hooks.iter().enumerate() {
            lines.push(format!("  [after:{i}] {}", h.display_command()));
        }
    }

    lines.join("\n")
}

pub fn describe_step(step: &Step) -> String {
    match step {
        Step::Command(spec) => match spec.timeout_s {
            Some(t) => format!("Command: {} (timeout {t}s)", spec.display_command()),
            None => format!("Command: {}", spec.display_command()),
        },
        Step::Gpio { line, action } => format!("Gpio: {line:?} {action:?}"),
        Step::Delay { ms } => format!("Delay: {ms} ms"),
        Step::SerialConfig {
            baud,
            data_bits,
            parity,
            stop_bits,
        } => format!("SerialConfig: {baud} {data_bits}{parity:?}{stop_bits}"),
        Step::SerialRelease => "SerialRelease".to_string(),
        Step::SerialSend { text } => format!("SerialSend: {text:?}"),
        Step::PollCommand {
            send,
            expect_prefix,
            timeout_ms,
            interval_ms,
        } => format!(
            "PollCommand: send={send:?} expect_prefix={expect_prefix:?} timeout={timeout_ms}ms interval={interval_ms}ms"
        ),
        Step::ExpectSerial {
            pattern,
            timeout_ms,
        } => format!("ExpectSerial: pattern={pattern:?} timeout={timeout_ms}ms"),
    }
}

pub fn detect_command(
    project: &Path,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    if !project.exists() {
        return emit_error(
            CliExitCode::InvalidInput,
            &format!("project directory '{}' does not exist", project.display()),
            json,
            out,
            err,
        );
    }

    let parsed = match load_manifest_from_dir(project) {
        Ok(p) => p,
        Err(e) => {
            return emit_error(
                CliExitCode::InvalidInput,
                &format!("failed to load stakhal.toml: {e}"),
                json,
                out,
                err,
            );
        }
    };
    let (manifest, warnings) = match parsed {
        Some(p) => {
            if let Err(e) = p.manifest.validate() {
                return emit_error(
                    CliExitCode::InvalidInput,
                    &format!("invalid stakhal.toml: {e}"),
                    json,
                    out,
                    err,
                );
            }
            (Some(p.manifest), p.warnings)
        }
        None => (None, Vec::new()),
    };

    let registry = AdapterRegistry::with_builtins();
    let sel = resolve_adapter_with_manifest(&registry, project, manifest.as_ref());

    match (&sel.outcome, &sel.adapter) {
        (DetectionOutcome::Unique(det), Some(adapter)) => {
            if json {
                emit_json_line(
                    out,
                    &DetectJsonEvent {
                        event: "detect",
                        project: project.display().to_string(),
                        status: "unique",
                        adapter_id: Some(adapter.id()),
                        display_name: Some(det.display_name.clone()),
                        confidence: Some(format!("{:?}", det.confidence)),
                        from_manifest_override: sel.from_manifest_override,
                        evidence: det.evidence.clone(),
                        warnings: warnings.clone(),
                    },
                );
                let _ = writeln!(err, "detected {} ({})", adapter.id(), det.display_name);
            } else {
                let _ = writeln!(out, "Adapter: {} ({})", adapter.id(), det.display_name);
                let _ = writeln!(out, "Confidence: {:?}", det.confidence);
                if sel.from_manifest_override {
                    let _ = writeln!(out, "Source: stakhal.toml override");
                }
                if !det.evidence.is_empty() {
                    let _ = writeln!(out, "Evidence: {}", det.evidence.join(", "));
                }
                for w in &warnings {
                    let _ = writeln!(err, "warning: {w}");
                }
            }
            CliExitCode::Ok
        }
        (DetectionOutcome::Ambiguous { candidates, .. }, _) => {
            if json {
                emit_json_line(
                    out,
                    &DetectJsonEvent {
                        event: "detect",
                        project: project.display().to_string(),
                        status: "ambiguous",
                        adapter_id: None,
                        display_name: None,
                        confidence: None,
                        from_manifest_override: false,
                        evidence: candidates.iter().map(|c| c.adapter_id.clone()).collect(),
                        warnings,
                    },
                );
            }
            let _ = writeln!(err, "ambiguous project detection for {}", project.display());
            CliExitCode::InvalidInput
        }
        (DetectionOutcome::NoneFound, _) | (_, None) => {
            if json {
                emit_json_line(
                    out,
                    &DetectJsonEvent {
                        event: "detect",
                        project: project.display().to_string(),
                        status: "none",
                        adapter_id: None,
                        display_name: None,
                        confidence: None,
                        from_manifest_override: false,
                        evidence: Vec::new(),
                        warnings,
                    },
                );
            }
            let _ = writeln!(err, "no adapter matched {}", project.display());
            CliExitCode::InvalidInput
        }
    }
}

pub fn plan_command(
    kind: PlanKind,
    project: &Path,
    overrides: &PlanOverrides,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let loaded = match load_project(project, overrides, json, out, err) {
        Ok(l) => l,
        Err(code) => return code,
    };

    let artifact = resolve_artifact_path(
        &loaded.project_dir,
        loaded.adapter.as_ref(),
        loaded.manifest.as_ref(),
        overrides.artifact.as_deref(),
    );
    let profile = AdapterProfile::default();
    let (build_plan, flash_plan, banner_spec) = resolve_effective_plans(
        loaded.adapter.as_ref(),
        &loaded.project_dir,
        &profile,
        &artifact,
        loaded.manifest.as_ref(),
    );

    if matches!(kind, PlanKind::Flash) {
        if let Err(e) = validate_flash_plan(&flash_plan) {
            return emit_error(
                CliExitCode::InvalidInput,
                &format!("invalid flash plan: {e}"),
                json,
                out,
                err,
            );
        }
    }

    match kind {
        PlanKind::Build => {
            if json {
                emit_json_line(
                    out,
                    &PlanJsonEvent {
                        event: "plan",
                        kind: "build",
                        adapter_id: loaded.adapter.id(),
                        artifact: artifact.display().to_string(),
                        build_plan: Some(&build_plan),
                        flash_plan: None,
                        banner_spec: &banner_spec,
                    },
                );
                let _ = writeln!(err, "resolved build plan for {}", loaded.adapter.id());
            } else {
                let _ = writeln!(out, "Adapter: {}", loaded.adapter.id());
                if let Some(ref sys) = build_plan.build_system_name {
                    let _ = writeln!(out, "Build system: {sys}");
                }
                for (i, c) in build_plan.configure_commands.iter().enumerate() {
                    let _ = writeln!(out, "  [configure:{i}] {}", c.display_command());
                }
                for (i, c) in build_plan.commands.iter().enumerate() {
                    let _ = writeln!(out, "  [build:{i}] {}", c.display_command());
                }
                if !build_plan.artifact_patterns.is_empty() {
                    let _ = writeln!(
                        out,
                        "Artifact patterns: {}",
                        build_plan.artifact_patterns.join(", ")
                    );
                }
            }
        }
        PlanKind::Flash => {
            let formatted = format_flash_plan_steps(&flash_plan, loaded.adapter.id(), &artifact);
            if json {
                emit_json_line(
                    out,
                    &PlanJsonEvent {
                        event: "plan",
                        kind: "flash",
                        adapter_id: loaded.adapter.id(),
                        artifact: artifact.display().to_string(),
                        build_plan: None,
                        flash_plan: Some(&flash_plan),
                        banner_spec: &banner_spec,
                    },
                );
                let _ = writeln!(err, "{formatted}");
            } else {
                let _ = writeln!(out, "{formatted}");
            }
        }
    }

    CliExitCode::Ok
}
