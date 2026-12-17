#[cfg(feature = "uart-bootloader")]
use crate::exec::traits::GpioBackend;
use crate::exec::traits::{CommandRunner, SerialBackend};
use crate::exec::types::{
    default_serial_allowlist, CancelToken, EventSink, ExecError, ExecEvent, ExecReport, HookPhase,
    SerialDirection, SerialSettings,
};
use regex::Regex;
#[cfg(feature = "uart-bootloader")]
use stakhal_core::adapter::GpioAction;
use stakhal_core::adapter::{
    classify_banner_with_prefixes, validate_flash_plan, BannerKind, CommandSpec, FlashPlan, Step,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Runtime dependencies and policy configuration for [`execute_flash_plan`].
pub struct ExecEnv<'a> {
    pub command_runner: &'a dyn CommandRunner,
    pub serial_backend: &'a mut dyn SerialBackend,
    #[cfg(feature = "uart-bootloader")]
    pub gpio_backend: Option<&'a mut dyn GpioBackend>,
    pub serial_port: String,
    pub serial_allowlist: Vec<String>,
    pub banner_prefixes: Vec<String>,
    pub allow_unresponsive: bool,
    pub cancel: CancelToken,
    pub lock_path: Option<PathBuf>,
}

impl<'a> ExecEnv<'a> {
    pub fn new(
        command_runner: &'a dyn CommandRunner,
        serial_backend: &'a mut dyn SerialBackend,
        serial_port: impl Into<String>,
    ) -> Self {
        Self {
            command_runner,
            serial_backend,
            #[cfg(feature = "uart-bootloader")]
            gpio_backend: None,
            serial_port: serial_port.into(),
            serial_allowlist: default_serial_allowlist(),
            banner_prefixes: vec!["AA_BUILD:".to_string(), "STAKHAL_BUILD:".to_string()],
            allow_unresponsive: false,
            cancel: CancelToken::new(),
            lock_path: None,
        }
    }
}

pub(crate) fn describe_step(step: &Step) -> String {
    match step {
        Step::Command(cmd) => format!("Command({})", cmd.display_command()),
        Step::Gpio { line, action } => format!("Gpio({line:?}, {action:?})"),
        Step::Delay { ms } => format!("Delay({ms} ms)"),
        Step::SerialConfig {
            baud,
            data_bits,
            parity,
            stop_bits,
        } => format!("SerialConfig({baud} {data_bits}{parity:?}{stop_bits})"),
        Step::SerialRelease => "SerialRelease".to_string(),
        Step::SerialSend { text } => format!("SerialSend({text:?})"),
        Step::PollCommand {
            send,
            expect_prefix,
            timeout_ms,
            ..
        } => format!("PollCommand({send} -> {expect_prefix:?}, {timeout_ms} ms)"),
        Step::ExpectSerial {
            pattern,
            timeout_ms,
        } => format!("ExpectSerial({pattern:?}, {timeout_ms} ms)"),
    }
}

struct CleanupGuard<'a, 'e> {
    plan: &'a FlashPlan,
    env: &'a mut ExecEnv<'e>,
    events: &'a mut dyn EventSink,
    finished: bool,
    cleanup_executed: usize,
    after_hooks_executed: usize,
    plan_start: Instant,
}

impl<'a, 'e> CleanupGuard<'a, 'e> {
    fn new(
        plan: &'a FlashPlan,
        env: &'a mut ExecEnv<'e>,
        events: &'a mut dyn EventSink,
        plan_start: Instant,
    ) -> Self {
        Self {
            plan,
            env,
            events,
            finished: false,
            cleanup_executed: 0,
            after_hooks_executed: 0,
            plan_start,
        }
    }

    fn run_cleanup_and_hooks(&mut self, overall_success: bool) -> Result<(), ExecError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;

        let mut first_err: Option<ExecError> = None;

        for (idx, step) in self.plan.cleanup.iter().enumerate() {
            let desc = describe_step(step);
            let step_start = Instant::now();
            self.events.emit(ExecEvent::StepStarted {
                index: idx,
                in_cleanup: true,
                description: desc.clone(),
            });
            let res = run_non_flash_step(step, self.env, self.events);
            let elapsed_ms = step_start.elapsed().as_millis() as u64;
            self.events.emit(ExecEvent::StepFinished {
                index: idx,
                in_cleanup: true,
                description: desc,
                success: res.is_ok(),
                elapsed_ms,
            });
            if res.is_ok() {
                self.cleanup_executed += 1;
            } else if first_err.is_none() {
                first_err = res.err();
            }
        }

        if self.env.serial_backend.is_open() {
            let _ = self.env.serial_backend.close();
        }

        for (idx, hook) in self.plan.after_hooks.iter().enumerate() {
            let res = run_hook(
                HookPhase::After,
                idx,
                hook,
                self.env.command_runner,
                &CancelToken::new(),
                self.events,
            );
            if res.is_ok() {
                self.after_hooks_executed += 1;
            } else if first_err.is_none() {
                first_err = res.err();
            }
        }

        let final_ok = overall_success && first_err.is_none();
        self.events.emit(ExecEvent::PlanFinished {
            success: final_ok,
            elapsed_ms: self.plan_start.elapsed().as_millis() as u64,
        });

        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl Drop for CleanupGuard<'_, '_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.run_cleanup_and_hooks(false);
        }
    }
}

fn run_hook(
    phase: HookPhase,
    index: usize,
    spec: &CommandSpec,
    runner: &dyn CommandRunner,
    cancel: &CancelToken,
    events: &mut dyn EventSink,
) -> Result<(), ExecError> {
    let cmd_str = spec.display_command();
    let started = Instant::now();
    events.emit(ExecEvent::HookStarted {
        phase,
        index,
        command: cmd_str.clone(),
    });

    let mut on_line = |stream, line: &str| {
        events.emit(ExecEvent::CommandOutput {
            stream,
            line: line.to_string(),
        });
    };

    let run_res = runner.run(spec, cancel, &mut on_line);
    let elapsed_ms = started.elapsed().as_millis() as u64;

    match run_res {
        Ok(status) if status.success => {
            events.emit(ExecEvent::HookFinished {
                phase,
                index,
                command: cmd_str,
                success: true,
                elapsed_ms,
            });
            Ok(())
        }
        Ok(status) => {
            events.emit(ExecEvent::HookFinished {
                phase,
                index,
                command: cmd_str.clone(),
                success: false,
                elapsed_ms,
            });
            Err(ExecError::HookFailed {
                phase,
                command: cmd_str,
                message: format!("exited with code {:?}", status.code),
            })
        }
        Err(err) => {
            events.emit(ExecEvent::HookFinished {
                phase,
                index,
                command: cmd_str.clone(),
                success: false,
                elapsed_ms,
            });
            Err(ExecError::HookFailed {
                phase,
                command: cmd_str,
                message: err.to_string(),
            })
        }
    }
}

fn run_non_flash_step(
    step: &Step,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
) -> Result<(), ExecError> {
    match step {
        Step::Command(spec) => {
            let mut on_line = |stream, line: &str| {
                events.emit(ExecEvent::CommandOutput {
                    stream,
                    line: line.to_string(),
                });
            };
            let status = env.command_runner.run(spec, &env.cancel, &mut on_line)?;
            if !status.success {
                return Err(ExecError::CommandFailed {
                    program: spec.program.clone(),
                    code: status.code,
                    message: format!(
                        "'{}' exited with code {:?}",
                        spec.display_command(),
                        status.code
                    ),
                });
            }
            Ok(())
        }
        #[cfg(feature = "uart-bootloader")]
        Step::Gpio { line, action } => {
            let gpio = env.gpio_backend.as_deref_mut().ok_or_else(|| {
                ExecError::GpioError("no GPIO backend configured for GPIO step".to_string())
            })?;
            match action {
                GpioAction::DriveHigh => gpio.drive(*line, crate::exec::types::GpioLevel::High),
                GpioAction::DriveLow => gpio.drive(*line, crate::exec::types::GpioLevel::Low),
                GpioAction::ReleaseInput => gpio.release_input(*line),
            }
        }
        #[cfg(not(feature = "uart-bootloader"))]
        Step::Gpio { .. } => Err(ExecError::FeatureDisabled {
            feature: "uart-bootloader",
            message: "GPIO steps require the `uart-bootloader` cargo feature".to_string(),
        }),
        Step::Delay { ms } => {
            if env.cancel.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let total = Duration::from_millis(u64::from(*ms));
            let start = Instant::now();
            while start.elapsed() < total {
                if env.cancel.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                let rem = total.saturating_sub(start.elapsed());
                std::thread::sleep(rem.min(Duration::from_millis(20)));
            }
            Ok(())
        }
        Step::SerialConfig {
            baud,
            data_bits,
            parity,
            stop_bits,
        } => {
            if env.serial_backend.is_open() {
                env.serial_backend.close()?;
            }
            let settings = SerialSettings {
                port: env.serial_port.clone(),
                baud: *baud,
                data_bits: *data_bits,
                parity: *parity,
                stop_bits: *stop_bits,
            };
            env.serial_backend.open(&settings)?;
            Ok(())
        }
        Step::SerialRelease => {
            if env.serial_backend.is_open() {
                env.serial_backend.close()?;
            }
            Ok(())
        }
        Step::SerialSend { text } => {
            let trimmed = text.trim();
            if !env.serial_allowlist.iter().any(|a| a == trimmed) {
                return Err(ExecError::CommandNotAllowed {
                    command: text.clone(),
                });
            }
            let payload = format!("{trimmed}\n");
            events.emit(ExecEvent::SerialLine {
                direction: SerialDirection::Tx,
                line: trimmed.to_string(),
            });
            env.serial_backend.write(payload.as_bytes())
        }
        Step::PollCommand {
            send,
            expect_prefix,
            timeout_ms,
            interval_ms,
        } => {
            let trimmed = send.trim();
            if !env.serial_allowlist.iter().any(|a| a == trimmed) {
                return Err(ExecError::CommandNotAllowed {
                    command: send.clone(),
                });
            }
            let deadline = Instant::now() + Duration::from_millis(u64::from(*timeout_ms));
            let interval = Duration::from_millis(u64::from(*interval_ms));
            loop {
                if env.cancel.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                let payload = format!("{trimmed}\n");
                events.emit(ExecEvent::SerialLine {
                    direction: SerialDirection::Tx,
                    line: trimmed.to_string(),
                });
                env.serial_backend.write(payload.as_bytes())?;
                let attempt_end = Instant::now() + interval;
                while Instant::now() < attempt_end && Instant::now() < deadline {
                    let wait = attempt_end
                        .min(deadline)
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50));
                    if let Some(line) = env.serial_backend.read_line(wait)? {
                        let clean = line.trim_end_matches(&['\r', '\n'][..]).trim();
                        events.emit(ExecEvent::SerialLine {
                            direction: SerialDirection::Rx,
                            line: clean.to_string(),
                        });
                        if clean.starts_with(expect_prefix.as_str()) {
                            return Ok(());
                        }
                    } else {
                        break;
                    }
                }
                if Instant::now() >= deadline {
                    return Err(ExecError::FirmwareUnresponsive {
                        command: send.clone(),
                        timeout_ms: u64::from(*timeout_ms),
                    });
                }
            }
        }
        Step::ExpectSerial {
            pattern,
            timeout_ms,
        } => {
            let re = Regex::new(pattern)
                .map_err(|e| ExecError::SerialError(format!("invalid regex '{pattern}': {e}")))?;
            let deadline = Instant::now() + Duration::from_millis(u64::from(*timeout_ms));
            while Instant::now() < deadline {
                if env.cancel.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                let wait = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50));
                if let Some(line) = env.serial_backend.read_line(wait)? {
                    let clean = line.trim_end_matches(&['\r', '\n'][..]).trim();
                    events.emit(ExecEvent::SerialLine {
                        direction: SerialDirection::Rx,
                        line: clean.to_string(),
                    });
                    if re.is_match(clean) {
                        return Ok(());
                    }
                }
            }
            Err(ExecError::StepTimeout {
                step: format!("ExpectSerial({pattern})"),
                timeout_ms: u64::from(*timeout_ms),
            })
        }
    }
}

/// Validate and execute a [`FlashPlan`], always running `cleanup` and `after_hooks` on exit.
pub fn execute_flash_plan(
    plan: &FlashPlan,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
) -> Result<ExecReport, ExecError> {
    validate_flash_plan(plan)?;

    #[cfg(not(feature = "uart-bootloader"))]
    if plan.has_gpio_steps() {
        return Err(ExecError::FeatureDisabled {
            feature: "uart-bootloader",
            message: "plan contains GPIO steps requiring the `uart-bootloader` feature".to_string(),
        });
    }

    let plan_start = Instant::now();
    events.emit(ExecEvent::PlanStarted {
        total_steps: plan.steps.len(),
        cleanup_steps: plan.cleanup.len(),
        before_hooks: plan.before_hooks.len(),
        after_hooks: plan.after_hooks.len(),
    });

    let mut guard = CleanupGuard::new(plan, env, events, plan_start);

    let mut before_hooks_executed = 0usize;
    let mut steps_executed = 0usize;
    let mut flash_attempts = 0u32;
    let mut preflight_banner: Option<String> = None;
    let mut post_flash_banner: Option<String> = None;
    let mut post_flash_banner_kind: Option<BannerKind> = None;
    let mut seen_flash_cmd = false;

    let body_res: Result<(), ExecError> = (|| {
        for (idx, hook) in guard.plan.before_hooks.iter().enumerate() {
            if guard.env.cancel.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            run_hook(
                HookPhase::Before,
                idx,
                hook,
                guard.env.command_runner,
                &guard.env.cancel,
                guard.events,
            )?;
            before_hooks_executed += 1;
        }

        for (idx, step) in guard.plan.steps.iter().enumerate() {
            if guard.env.cancel.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let desc = describe_step(step);
            let step_start = Instant::now();
            guard.events.emit(ExecEvent::StepStarted {
                index: idx,
                in_cleanup: false,
                description: desc.clone(),
            });

            if matches!(step, Step::Command(_)) {
                seen_flash_cmd = true;
                flash_attempts += 1;
            }

            let step_res = match step {
                Step::PollCommand {
                    send,
                    expect_prefix,
                    timeout_ms,
                    interval_ms,
                } => {
                    let res = run_poll_and_capture(
                        send,
                        expect_prefix,
                        *timeout_ms,
                        *interval_ms,
                        guard.env,
                        guard.events,
                    );
                    match res {
                        Ok(captured) => {
                            let prefixes: Vec<&str> = if guard.env.banner_prefixes.is_empty() {
                                vec![expect_prefix.as_str()]
                            } else {
                                guard
                                    .env
                                    .banner_prefixes
                                    .iter()
                                    .map(String::as_str)
                                    .collect()
                            };
                            let kind = classify_banner_with_prefixes(&captured, &prefixes);
                            guard.events.emit(ExecEvent::BannerCaptured {
                                line: captured.clone(),
                                kind: kind.clone(),
                            });
                            if !seen_flash_cmd {
                                preflight_banner = Some(captured);
                            } else {
                                post_flash_banner = Some(captured);
                                post_flash_banner_kind = Some(kind);
                            }
                            Ok(())
                        }
                        Err(ExecError::FirmwareUnresponsive { .. })
                            if !seen_flash_cmd && guard.env.allow_unresponsive =>
                        {
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                other => run_non_flash_step(other, guard.env, guard.events),
            };

            let elapsed_ms = step_start.elapsed().as_millis() as u64;
            guard.events.emit(ExecEvent::StepFinished {
                index: idx,
                in_cleanup: false,
                description: desc,
                success: step_res.is_ok(),
                elapsed_ms,
            });

            step_res?;
            steps_executed += 1;
        }
        Ok(())
    })();

    match body_res {
        Ok(()) => {
            guard.run_cleanup_and_hooks(true)?;
            Ok(ExecReport {
                steps_executed,
                cleanup_executed: guard.cleanup_executed,
                before_hooks_executed,
                after_hooks_executed: guard.after_hooks_executed,
                flash_attempts,
                preflight_banner,
                post_flash_banner,
                post_flash_banner_kind,
                elapsed_ms: plan_start.elapsed().as_millis() as u64,
            })
        }
        Err(err) => {
            let _ = guard.run_cleanup_and_hooks(false);
            Err(err)
        }
    }
}

fn run_poll_and_capture(
    send: &str,
    expect_prefix: &str,
    timeout_ms: u32,
    interval_ms: u32,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
) -> Result<String, ExecError> {
    let trimmed = send.trim();
    if !env.serial_allowlist.iter().any(|a| a == trimmed) {
        return Err(ExecError::CommandNotAllowed {
            command: send.to_string(),
        });
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let interval = Duration::from_millis(u64::from(interval_ms));
    loop {
        if env.cancel.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let payload = format!("{trimmed}\n");
        events.emit(ExecEvent::SerialLine {
            direction: SerialDirection::Tx,
            line: trimmed.to_string(),
        });
        env.serial_backend.write(payload.as_bytes())?;
        let attempt_end = Instant::now() + interval;
        while Instant::now() < attempt_end && Instant::now() < deadline {
            let wait = attempt_end
                .min(deadline)
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            if let Some(line) = env.serial_backend.read_line(wait)? {
                let clean = line.trim_end_matches(&['\r', '\n'][..]).trim();
                events.emit(ExecEvent::SerialLine {
                    direction: SerialDirection::Rx,
                    line: clean.to_string(),
                });
                if clean.starts_with(expect_prefix) {
                    return Ok(clean.to_string());
                }
            } else {
                break;
            }
        }
        if Instant::now() >= deadline {
            return Err(ExecError::FirmwareUnresponsive {
                command: send.to_string(),
                timeout_ms: u64::from(timeout_ms),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::fakes::{
        new_call_log, FakeCommandResult, FakeCommandRunner, FakeSerialBackend,
    };
    use crate::exec::types::VecEventSink;

    #[test]
    fn invalid_plan_is_refused_before_any_backend_call() {
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        let mut sink = VecEventSink::default();

        let empty = FlashPlan::default();
        let err = execute_flash_plan(&empty, &mut env, &mut sink).unwrap_err();
        assert!(matches!(err, ExecError::InvalidPlan(_)));
        assert!(trace.lock().unwrap().is_empty());
        assert!(sink.events.is_empty());
    }

    #[test]
    fn happy_path_runs_before_hooks_steps_cleanup_and_after_hooks_in_order() {
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            before_hooks: vec![CommandSpec::new("systemctl", vec!["stop".into()], ".")],
            steps: vec![CommandSpec::new("st-flash", vec!["write".into()], ".")]
                .into_iter()
                .map(Step::Command)
                .collect(),
            cleanup: vec![Step::Command(CommandSpec::new("cleanup-cmd", vec![], "."))],
            after_hooks: vec![CommandSpec::new("systemctl", vec!["start".into()], ".")],
        };

        let report = execute_flash_plan(&plan, &mut env, &mut sink).unwrap();
        assert_eq!(report.before_hooks_executed, 1);
        assert_eq!(report.steps_executed, 1);
        assert_eq!(report.cleanup_executed, 1);
        assert_eq!(report.after_hooks_executed, 1);

        let recorded = trace.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                "cmd:systemctl stop",
                "cmd:st-flash write",
                "cmd:cleanup-cmd",
                "cmd:systemctl start",
            ]
        );
    }

    #[test]
    fn failure_mid_steps_still_runs_cleanup_and_after_hooks() {
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        runner.push_result(FakeCommandResult::ok()); // before hook
        runner.push_result(FakeCommandResult::fail(2)); // main step fails
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            before_hooks: vec![CommandSpec::new("before", vec![], ".")],
            steps: vec![Step::Command(CommandSpec::new("flash", vec![], "."))],
            cleanup: vec![Step::Command(CommandSpec::new("cleanup", vec![], "."))],
            after_hooks: vec![CommandSpec::new("after", vec![], ".")],
        };

        let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
        assert!(matches!(err, ExecError::CommandFailed { .. }));

        let recorded = trace.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["cmd:before", "cmd:flash", "cmd:cleanup", "cmd:after"]
        );
    }
}
