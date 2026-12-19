use clap::ValueEnum;
use serde::Serialize;
use stakhal_core::adapter::{
    banner_values_match, classify_banner_with_prefixes, extract_banner_value,
    load_manifest_from_dir, merge_profile_with_manifest, resolve_adapter_with_manifest,
    resolve_effective_plans, validate_flash_plan, AdapterProfile, AdapterRegistry, BannerKind,
    BannerSpec, BuildPlan, DetectionOutcome, FlashPlan, Parity, ProjectAdapter, ProjectManifest,
    ResolvedAdapterSelection, Step,
};
use stakhal_toolchain::builder::{detect_build_system, resolve_artifact_for_build_plan};
use stakhal_toolchain::exec::{
    default_serial_allowlist, execute_flash_plan, split_command_output_lines, CancelToken,
    CommandRunner, EventSink, ExecEnv, ExecError, ExecEvent, ExecReport, OutputStream,
    RealCommandRunner, SerialBackend, SerialSession, SerialSettings, SerialportBackend,
};
#[cfg(feature = "uart-bootloader")]
use stakhal_toolchain::exec::{GpioBackend, GpioCdevBackend, GpioLineMap};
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

/// Options for [`flash_command`] / [`flash_command_with_backends`].
#[derive(Debug, Default, Clone)]
pub struct FlashOptions {
    pub artifact: Option<PathBuf>,
    pub programmer: Option<String>,
    pub method: Option<String>,
    pub expect: Option<String>,
    pub skip_if_current: bool,
    pub allow_unresponsive: bool,
    pub allow_dirty: bool,
    pub dry_run: bool,
    pub lock_path: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Serialize)]
struct BuildStepJsonEvent {
    event: &'static str,
    phase: &'static str,
    command: String,
    stream: Option<OutputStream>,
    line: Option<String>,
}

#[derive(Debug, Serialize)]
struct BuildDoneJsonEvent {
    event: &'static str,
    adapter_id: String,
    artifact: String,
}

#[derive(Debug, Serialize)]
struct FlashResultJsonEvent {
    event: &'static str,
    adapter_id: String,
    artifact: String,
    skipped_as_current: bool,
    preflight_banner: Option<String>,
    post_flash_banner: Option<String>,
    post_flash_banner_kind: Option<BannerKind>,
    flash_attempts: u32,
    elapsed_ms: u64,
}

struct CliEventSink<'a> {
    json: bool,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
}

impl<'a> CliEventSink<'a> {
    fn human_target(&mut self) -> &mut dyn Write {
        if self.json {
            self.err
        } else {
            self.out
        }
    }
}

impl EventSink for CliEventSink<'_> {
    fn emit(&mut self, event: ExecEvent) {
        if self.json {
            emit_json_line(self.out, &event);
        }
        let target = self.human_target();
        match &event {
            ExecEvent::PlanStarted { total_steps, .. } => {
                let _ = writeln!(target, "Starting flash plan ({total_steps} steps)...");
            }
            ExecEvent::StepStarted {
                index,
                in_cleanup,
                description,
            } => {
                let label = if *in_cleanup { "cleanup" } else { "step" };
                let _ = writeln!(target, "[{label}:{index}] {description}");
            }
            ExecEvent::StepFinished {
                index,
                in_cleanup,
                success,
                elapsed_ms,
                ..
            } => {
                if !*success {
                    let label = if *in_cleanup { "cleanup" } else { "step" };
                    let _ = writeln!(target, "[{label}:{index}] FAILED ({elapsed_ms} ms)");
                }
            }
            ExecEvent::HookStarted { phase, command, .. } => {
                let _ = writeln!(target, "[hook:{phase:?}] {command}");
            }
            ExecEvent::FlashAttempt {
                attempt,
                max_attempts,
                method,
            } => {
                let _ = writeln!(target, "Flash attempt {attempt}/{max_attempts} ({method})");
            }
            ExecEvent::CommandOutput { stream, line } => {
                let prefix = match stream {
                    OutputStream::Stdout => "out",
                    OutputStream::Stderr => "err",
                };
                let _ = writeln!(target, "  [{prefix}] {line}");
            }
            ExecEvent::BannerCaptured { line, kind } => {
                let _ = writeln!(target, "Captured banner ({kind:?}): {line}");
            }
            ExecEvent::FlashSkippedAsCurrent { banner } => {
                let _ = writeln!(target, "Firmware already matches expected banner: {banner}");
            }
            ExecEvent::PlanFinished {
                success,
                elapsed_ms,
            } => {
                let _ = writeln!(
                    target,
                    "Flash plan finished (success={success}, {elapsed_ms} ms)"
                );
            }
            _ => {}
        }
    }
}

pub fn build_command(
    project: &Path,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let runner = RealCommandRunner;
    build_command_with_runner(project, json, &runner, out, err)
}

pub fn build_command_with_runner(
    project: &Path,
    json: bool,
    runner: &dyn CommandRunner,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let loaded = match load_project(project, &PlanOverrides::default(), json, out, err) {
        Ok(l) => l,
        Err(code) => return code,
    };

    let profile = AdapterProfile::default();
    let placeholder_art = loaded.project_dir.join("build/firmware.bin");
    let (build_plan, _, _) = resolve_effective_plans(
        loaded.adapter.as_ref(),
        &loaded.project_dir,
        &profile,
        &placeholder_art,
        loaded.manifest.as_ref(),
    );

    let cancel = CancelToken::new();
    let mut cmds: Vec<(&'static str, _)> = build_plan
        .configure_commands
        .iter()
        .map(|c| ("configure", c.clone()))
        .collect();
    for c in &build_plan.commands {
        cmds.push(("build", c.clone()));
    }

    if cmds.is_empty() {
        return emit_error(
            CliExitCode::InvalidInput,
            "resolved build plan has no commands",
            json,
            out,
            err,
        );
    }

    for (phase, spec) in cmds {
        let cmd_str = spec.display_command();
        if json {
            emit_json_line(
                out,
                &BuildStepJsonEvent {
                    event: "build_command_started",
                    phase,
                    command: cmd_str.clone(),
                    stream: None,
                    line: None,
                },
            );
            let _ = writeln!(err, "[{phase}] {cmd_str}");
        } else {
            let _ = writeln!(out, "[{phase}] {cmd_str}");
        }

        let mut on_line = |stream: OutputStream, raw: &str| {
            for line in split_command_output_lines(raw) {
                if json {
                    emit_json_line(
                        out,
                        &BuildStepJsonEvent {
                            event: "build_output",
                            phase,
                            command: cmd_str.clone(),
                            stream: Some(stream),
                            line: Some(line.to_string()),
                        },
                    );
                    let _ = writeln!(err, "  {line}");
                } else {
                    let _ = writeln!(out, "  {line}");
                }
            }
        };

        match runner.run(&spec, &cancel, &mut on_line) {
            Ok(status) if status.success => {}
            Ok(status) => {
                return emit_error(
                    CliExitCode::Other,
                    &format!(
                        "build command '{cmd_str}' exited with code {:?}",
                        status.code
                    ),
                    json,
                    out,
                    err,
                );
            }
            Err(e) => {
                return emit_error(
                    CliExitCode::Other,
                    &format!("build command '{cmd_str}' failed: {e}"),
                    json,
                    out,
                    err,
                );
            }
        }
    }

    let artifact = resolve_artifact_path(
        &loaded.project_dir,
        loaded.adapter.as_ref(),
        loaded.manifest.as_ref(),
        None,
    );
    if json {
        emit_json_line(
            out,
            &BuildDoneJsonEvent {
                event: "build_finished",
                adapter_id: loaded.adapter.id().to_string(),
                artifact: artifact.display().to_string(),
            },
        );
        let _ = writeln!(err, "Build complete: {}", artifact.display());
    } else {
        let _ = writeln!(out, "Build complete: {}", artifact.display());
    }

    CliExitCode::Ok
}

pub fn flash_command(
    project: &Path,
    opts: &FlashOptions,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let runner = RealCommandRunner;
    let mut serial = SerialportBackend::new();
    #[cfg(feature = "uart-bootloader")]
    {
        let parsed_gpio = load_manifest_from_dir(project).ok().flatten();
        let mut gpio_opt = parsed_gpio.as_ref().map(|p| {
            let lines = GpioLineMap {
                boot0: p.manifest.gpio.boot0,
                nrst: p.manifest.gpio.nrst,
                motor_power: p.manifest.gpio.motor_power,
            };
            let chip = p
                .manifest
                .gpio
                .chip
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("/dev/gpiochip0");
            if let Ok(idx) = chip.parse::<u32>() {
                GpioCdevBackend::from_chip_index(idx, lines)
            } else if chip.starts_with('/') {
                GpioCdevBackend::new(chip, lines)
            } else {
                GpioCdevBackend::new(format!("/dev/{chip}"), lines)
            }
        });
        let gpio_ref = gpio_opt.as_mut().map(|g| g as &mut dyn GpioBackend);
        flash_command_with_backends(project, opts, &runner, &mut serial, gpio_ref, out, err)
    }
    #[cfg(not(feature = "uart-bootloader"))]
    {
        flash_command_with_backends(project, opts, &runner, &mut serial, out, err)
    }
}

pub fn flash_command_with_backends<'a>(
    project: &Path,
    opts: &FlashOptions,
    runner: &'a dyn CommandRunner,
    serial: &'a mut dyn SerialBackend,
    #[cfg(feature = "uart-bootloader")] gpio: Option<&'a mut dyn GpioBackend>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    if opts.skip_if_current && opts.expect.is_none() {
        return emit_error(
            CliExitCode::InvalidInput,
            "--skip-if-current requires --expect BANNER",
            opts.json,
            out,
            err,
        );
    }

    let overrides = PlanOverrides {
        artifact: opts.artifact.clone(),
        programmer: opts.programmer.clone(),
        method: opts.method.clone(),
    };
    let loaded = match load_project(project, &overrides, opts.json, out, err) {
        Ok(l) => l,
        Err(code) => return code,
    };

    let artifact = resolve_artifact_path(
        &loaded.project_dir,
        loaded.adapter.as_ref(),
        loaded.manifest.as_ref(),
        opts.artifact.as_deref(),
    );
    let profile = AdapterProfile::default();
    let (_, flash_plan, banner_spec) = resolve_effective_plans(
        loaded.adapter.as_ref(),
        &loaded.project_dir,
        &profile,
        &artifact,
        loaded.manifest.as_ref(),
    );

    if let Err(e) = validate_flash_plan(&flash_plan) {
        return emit_error(
            CliExitCode::InvalidInput,
            &format!("invalid flash plan: {e}"),
            opts.json,
            out,
            err,
        );
    }

    if opts.dry_run {
        let formatted = format_flash_plan_steps(&flash_plan, loaded.adapter.id(), &artifact);
        if opts.json {
            emit_json_line(
                out,
                &PlanJsonEvent {
                    event: "dry_run_plan",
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
        return CliExitCode::Ok;
    }

    let eff_profile = merge_profile_with_manifest(&profile, loaded.manifest.as_ref());
    let serial_port = eff_profile
        .serial_port
        .unwrap_or_else(|| "/dev/serial0".to_string());

    let mut env = ExecEnv {
        command_runner: runner,
        serial_backend: serial,
        #[cfg(feature = "uart-bootloader")]
        gpio_backend: gpio,
        serial_port,
        serial_allowlist: default_serial_allowlist(),
        banner_prefixes: banner_spec.prefixes.clone(),
        allow_unresponsive: opts.allow_unresponsive,
        skip_if_banner_equals: if opts.skip_if_current {
            opts.expect.clone()
        } else {
            None
        },
        cancel: CancelToken::new(),
        lock_path: opts.lock_path.clone(),
    };

    let mut sink = CliEventSink {
        json: opts.json,
        out,
        err,
    };

    let report: ExecReport = match execute_flash_plan(&flash_plan, &mut env, &mut sink) {
        Ok(r) => r,
        Err(exec_err) => {
            let code = map_exec_error_to_exit(&exec_err);
            return emit_error(code, &exec_err.to_string(), opts.json, out, err);
        }
    };

    let prefixes_ref: Vec<&str> = banner_spec.prefixes.iter().map(String::as_str).collect();
    let mut verified_summary: Option<(String, BannerKind)> = None;
    if report.skipped_as_current {
        if let Some(ref pre_banner) = report.preflight_banner {
            let val = extract_banner_value(pre_banner, &prefixes_ref).to_string();
            let kind = classify_banner_with_prefixes(pre_banner, &prefixes_ref);
            verified_summary = Some((val, kind));
        }
    } else {
        match &report.post_flash_banner {
            Some(actual_banner) => {
                match validate_captured_banner(
                    actual_banner,
                    &prefixes_ref,
                    opts.expect.as_deref(),
                    opts.allow_dirty,
                    "flash completed, but the board reports",
                ) {
                    Ok((val, kind)) => {
                        verified_summary = Some((val, kind));
                    }
                    Err((code, msg)) => {
                        return emit_error(code, &msg, opts.json, out, err);
                    }
                }
            }
            None => {
                if let Some(ref expected) = opts.expect {
                    let expected_val = extract_banner_value(expected, &prefixes_ref);
                    return emit_error(
                        CliExitCode::BannerRejected,
                        &format!(
                            "flash completed, but the board reports no banner instead of the expected {expected_val}"
                        ),
                        opts.json,
                        out,
                        err,
                    );
                }
            }
        }
    }

    if let Some((ref val, ref kind)) = verified_summary {
        let target: &mut dyn Write = if opts.json { err } else { out };
        let _ = writeln!(target, "verified: {val} ({})", banner_kind_label(kind));
    }

    if opts.json {
        emit_json_line(
            out,
            &FlashResultJsonEvent {
                event: "flash_result",
                adapter_id: loaded.adapter.id().to_string(),
                artifact: artifact.display().to_string(),
                skipped_as_current: report.skipped_as_current,
                preflight_banner: report.preflight_banner.clone(),
                post_flash_banner: report.post_flash_banner.clone(),
                post_flash_banner_kind: report.post_flash_banner_kind.clone(),
                flash_attempts: report.flash_attempts,
                elapsed_ms: report.elapsed_ms,
            },
        );
    }

    CliExitCode::Ok
}

/// Options for [`banner_command`] / [`banner_command_with_backend`].
#[derive(Debug, Clone)]
pub struct BannerOptions {
    pub port: String,
    pub baud: u32,
    pub expect: Option<String>,
    pub prefix: Option<String>,
    pub timeout_ms: u32,
    pub allow_dirty: bool,
    pub json: bool,
}

impl Default for BannerOptions {
    fn default() -> Self {
        Self {
            port: "/dev/serial0".to_string(),
            baud: 115_200,
            expect: None,
            prefix: None,
            timeout_ms: 5_000,
            allow_dirty: false,
            json: false,
        }
    }
}

#[derive(Debug, Serialize)]
struct BannerJsonEvent {
    event: &'static str,
    port: String,
    baud: u32,
    banner: String,
    value: String,
    kind: BannerKind,
    kind_label: &'static str,
    matched_expect: Option<bool>,
}

pub fn banner_kind_label(kind: &BannerKind) -> &'static str {
    match kind {
        BannerKind::Release(_) => "Release",
        BannerKind::Dev(_) => "Dev",
        BannerKind::Dirty => "Dirty",
        BannerKind::Unknown => "Unknown",
    }
}

pub fn validate_captured_banner(
    actual_banner: &str,
    prefixes: &[&str],
    expect: Option<&str>,
    allow_dirty: bool,
    mismatch_lead: &str,
) -> Result<(String, BannerKind), (CliExitCode, String)> {
    let kind = classify_banner_with_prefixes(actual_banner, prefixes);
    let actual_val = extract_banner_value(actual_banner, prefixes).to_string();
    let kind_label = banner_kind_label(&kind);
    if matches!(kind, BannerKind::Dirty) && !allow_dirty {
        return Err((
            CliExitCode::BannerRejected,
            format!(
                "rejected dirty firmware banner '{actual_val}' ({kind_label}) (pass --allow-dirty to override)"
            ),
        ));
    }
    if matches!(kind, BannerKind::Unknown) {
        return Err((
            CliExitCode::BannerRejected,
            format!("unrecognized firmware banner '{actual_banner}'"),
        ));
    }
    if let Some(expected) = expect {
        if !banner_values_match(actual_banner, expected, prefixes) {
            let expected_val = extract_banner_value(expected, prefixes);
            return Err((
                CliExitCode::BannerRejected,
                format!(
                    "{mismatch_lead} {actual_val} ({kind_label}) instead of the expected {expected_val}"
                ),
            ));
        }
    }
    Ok((actual_val, kind))
}

pub fn banner_command(
    opts: &BannerOptions,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let mut serial = SerialportBackend::new();
    banner_command_with_backend(opts, &mut serial, out, err)
}

pub fn banner_command_with_backend(
    opts: &BannerOptions,
    serial: &mut dyn SerialBackend,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> CliExitCode {
    let settings = SerialSettings {
        port: opts.port.clone(),
        baud: opts.baud,
        data_bits: 8,
        parity: Parity::None,
        stop_bits: 1,
    };
    let allowlist = default_serial_allowlist();
    let cancel = CancelToken::new();
    let mut prefixes: Vec<&str> = Vec::new();
    if let Some(p) = opts.prefix.as_deref() {
        prefixes.push(p);
    }
    for p in ["AA_BUILD:", "STAKHAL_BUILD:"] {
        if !prefixes.contains(&p) {
            prefixes.push(p);
        }
    }
    let poll_prefixes: Vec<&str> = if let Some(p) = opts.prefix.as_deref() {
        vec![p]
    } else {
        prefixes.clone()
    };
    let mut sink = CliEventSink {
        json: opts.json,
        out,
        err,
    };

    let poll_res = {
        let mut session = match SerialSession::open(serial, &settings, &allowlist) {
            Ok(s) => s,
            Err(e) => {
                let code = map_exec_error_to_exit(&e);
                return emit_error(code, &e.to_string(), opts.json, out, err);
            }
        };
        session.poll_command_any_prefix(
            "BUILD",
            &poll_prefixes,
            opts.timeout_ms,
            300,
            &cancel,
            &mut sink,
        )
    };
    if serial.is_open() {
        let _ = serial.close();
    }

    let banner = match poll_res {
        Ok(line) => line,
        Err(e) => {
            let code = map_exec_error_to_exit(&e);
            return emit_error(code, &e.to_string(), opts.json, out, err);
        }
    };

    let classification = validate_captured_banner(
        &banner,
        &prefixes,
        opts.expect.as_deref(),
        opts.allow_dirty,
        "the board reports",
    );

    let kind_for_report = classify_banner_with_prefixes(&banner, &prefixes);
    let value_for_report = extract_banner_value(&banner, &prefixes).to_string();
    let kind_label = banner_kind_label(&kind_for_report);
    let matched_expect = opts
        .expect
        .as_deref()
        .map(|exp| banner_values_match(&banner, exp, &prefixes));

    if opts.json {
        emit_json_line(
            out,
            &BannerJsonEvent {
                event: "banner",
                port: opts.port.clone(),
                baud: opts.baud,
                banner: banner.clone(),
                value: value_for_report,
                kind: kind_for_report.clone(),
                kind_label,
                matched_expect,
            },
        );
        let _ = writeln!(err, "Banner: {banner} ({kind_for_report:?})");
    } else {
        let _ = writeln!(out, "Banner: {banner}");
        let _ = writeln!(out, "Kind: {kind_for_report:?}");
    }

    match classification {
        Ok((val, kind)) => {
            let target: &mut dyn Write = if opts.json { err } else { out };
            let _ = writeln!(target, "verified: {val} ({})", banner_kind_label(&kind));
            CliExitCode::Ok
        }
        Err((code, msg)) => emit_error(code, &msg, opts.json, out, err),
    }
}

fn map_exec_error_to_exit(err: &ExecError) -> CliExitCode {
    match err {
        ExecError::InvalidPlan(_) => CliExitCode::InvalidInput,
        ExecError::CommandNotAllowed { .. }
        | ExecError::LockHeld { .. }
        | ExecError::FirmwareUnresponsive { .. } => CliExitCode::PolicyRefused,
        ExecError::FlashFailed { .. } | ExecError::FlashInterrupted { .. } => {
            CliExitCode::FlashFailed
        }
        ExecError::Cancelled
        | ExecError::FeatureDisabled { .. }
        | ExecError::CommandFailed { .. }
        | ExecError::HookFailed { .. }
        | ExecError::StepTimeout { .. }
        | ExecError::SerialError(_)
        | ExecError::GpioError(_)
        | ExecError::Io(_) => CliExitCode::Other,
    }
}
