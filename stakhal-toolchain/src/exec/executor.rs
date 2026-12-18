use crate::exec::lock::{FlashLock, DEFAULT_FLASH_LOCK_PATH};
use crate::exec::serial_session::SerialSession;
#[cfg(feature = "uart-bootloader")]
use crate::exec::traits::GpioBackend;
use crate::exec::traits::{split_command_output_lines, CommandRunner, SerialBackend};
use crate::exec::types::{
    default_serial_allowlist, CancelToken, EventSink, ExecError, ExecEvent, ExecReport, HookPhase,
    OutputStream, SerialSettings,
};
use stakhal_core::adapter::{
    banner_values_match, classify_banner_with_prefixes, validate_flash_plan, BannerKind,
    CommandSpec, FlashPlan, Step,
};
#[cfg(feature = "uart-bootloader")]
use stakhal_core::adapter::{GpioAction, Parity};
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
    pub skip_if_banner_equals: Option<String>,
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
            skip_if_banner_equals: None,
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
        let saved_cancel = std::mem::take(&mut self.env.cancel);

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

        self.env.cancel = saved_cancel;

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

fn emit_split_command_output(
    stream: OutputStream,
    raw: &str,
    events: &mut dyn EventSink,
    mut inspect: impl FnMut(&str),
) {
    for line in split_command_output_lines(raw) {
        inspect(line);
        events.emit(ExecEvent::CommandOutput {
            stream,
            line: line.to_string(),
        });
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

    let mut on_line = |stream, raw: &str| {
        emit_split_command_output(stream, raw, events, |_| {});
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

fn run_swd_flash_command(
    spec: &CommandSpec,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
    attempts_out: &mut u32,
) -> Result<(), ExecError> {
    const MAX_ATTEMPTS: u32 = 3;
    let mut last_reason = String::new();

    for attempt in 1..=MAX_ATTEMPTS {
        if env.cancel.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        *attempts_out = attempt;
        events.emit(ExecEvent::FlashAttempt {
            attempt,
            max_attempts: MAX_ATTEMPTS,
            method: "swd".to_string(),
        });

        let mut on_line = |stream, raw: &str| {
            emit_split_command_output(stream, raw, events, |_| {});
        };

        match env.command_runner.run(spec, &env.cancel, &mut on_line) {
            Ok(status) if status.success => return Ok(()),
            Ok(status) => {
                last_reason = format!(
                    "'{}' exited with code {:?}",
                    spec.display_command(),
                    status.code
                );
            }
            Err(ExecError::Cancelled) => return Err(ExecError::Cancelled),
            Err(ExecError::StepTimeout { step, timeout_ms }) => {
                last_reason = format!("'{step}' timed out after {timeout_ms} ms");
            }
            Err(err) => {
                last_reason = err.to_string();
            }
        }
    }

    Err(ExecError::FlashFailed {
        may_be_unbootable: true,
        attempts: MAX_ATTEMPTS,
        message: last_reason,
    })
}

#[cfg(feature = "uart-bootloader")]
fn run_uart_flash_command(
    spec: &CommandSpec,
    entry_steps: &[Step],
    serial_settings: Option<&SerialSettings>,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
    attempts_out: &mut u32,
) -> Result<(), ExecError> {
    const MAX_ATTEMPTS: u32 = 3;
    let mut last_reason = String::new();
    let drain_settings = serial_settings.cloned().unwrap_or_else(|| SerialSettings {
        port: env.serial_port.clone(),
        baud: 115_200,
        data_bits: 8,
        parity: Parity::None,
        stop_bits: 1,
    });

    for attempt in 1..=MAX_ATTEMPTS {
        if env.cancel.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        *attempts_out = attempt;
        events.emit(ExecEvent::FlashAttempt {
            attempt,
            max_attempts: MAX_ATTEMPTS,
            method: "uart-bootloader".to_string(),
        });

        let mut write_started = false;
        let mut on_line = |stream, raw: &str| {
            emit_split_command_output(stream, raw, events, |line| {
                if line.contains("Write to memory") {
                    write_started = true;
                }
            });
        };

        let attempt_err = match env.command_runner.run(spec, &env.cancel, &mut on_line) {
            Ok(status) if status.success => return Ok(()),
            Ok(status) => format!(
                "'{}' exited with code {:?}",
                spec.display_command(),
                status.code
            ),
            Err(ExecError::Cancelled) => return Err(ExecError::Cancelled),
            Err(ExecError::StepTimeout { step, timeout_ms }) => {
                format!("'{step}' timed out after {timeout_ms} ms")
            }
            Err(err) => err.to_string(),
        };

        if write_started {
            return Err(ExecError::FlashInterrupted {
                message: attempt_err,
            });
        }
        last_reason = attempt_err;

        if attempt < MAX_ATTEMPTS {
            // Drain stale serial bytes before re-entering the ROM bootloader so sync can succeed.
            env.serial_backend.open(&drain_settings)?;
            let drain_res = env.serial_backend.drain();
            let close_res = env.serial_backend.close();
            drain_res?;
            close_res?;

            for entry_step in entry_steps {
                if env.cancel.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                run_non_flash_step(entry_step, env, events)?;
            }
        }
    }

    Err(ExecError::FlashFailed {
        may_be_unbootable: false,
        attempts: MAX_ATTEMPTS,
        message: last_reason,
    })
}

fn run_non_flash_step(
    step: &Step,
    env: &mut ExecEnv<'_>,
    events: &mut dyn EventSink,
) -> Result<(), ExecError> {
    match step {
        Step::Command(spec) => {
            let mut on_line = |stream, raw: &str| {
                emit_split_command_output(stream, raw, events, |_| {});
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
            let settings = SerialSettings {
                port: env.serial_port.clone(),
                baud: *baud,
                data_bits: *data_bits,
                parity: *parity,
                stop_bits: *stop_bits,
            };
            let _ = SerialSession::open(env.serial_backend, &settings, &env.serial_allowlist)?;
            Ok(())
        }
        Step::SerialRelease => {
            if env.serial_backend.is_open() {
                env.serial_backend.close()?;
            }
            Ok(())
        }
        Step::SerialSend { text } => {
            let mut session = SerialSession::from_open(env.serial_backend, &env.serial_allowlist);
            session.send_command(text, events)
        }
        Step::PollCommand {
            send,
            expect_prefix,
            timeout_ms,
            interval_ms,
        } => {
            let mut session = SerialSession::from_open(env.serial_backend, &env.serial_allowlist);
            let _ = session.poll_command(
                send,
                expect_prefix,
                *timeout_ms,
                *interval_ms,
                &env.cancel,
                events,
            )?;
            Ok(())
        }
        Step::ExpectSerial {
            pattern,
            timeout_ms,
        } => {
            let mut session = SerialSession::from_open(env.serial_backend, &env.serial_allowlist);
            let _ = session.expect_serial(pattern, *timeout_ms, &env.cancel, events)?;
            Ok(())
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

    let lock_path = env
        .lock_path
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_FLASH_LOCK_PATH));
    let _flash_lock = FlashLock::acquire(&lock_path)?;

    let plan_start = Instant::now();
    events.emit(ExecEvent::PlanStarted {
        total_steps: plan.steps.len(),
        cleanup_steps: plan.cleanup.len(),
        before_hooks: plan.before_hooks.len(),
        after_hooks: plan.after_hooks.len(),
    });

    let mut guard = CleanupGuard::new(plan, env, events, plan_start);

    let is_uart_plan = plan.has_gpio_steps();
    let mut before_hooks_executed = 0usize;
    let mut steps_executed = 0usize;
    let mut flash_attempts = 0u32;
    let mut preflight_banner: Option<String> = None;
    let mut post_flash_banner: Option<String> = None;
    let mut post_flash_banner_kind: Option<BannerKind> = None;
    let mut skipped_as_current = false;
    let mut seen_flash_cmd = false;
    #[cfg(feature = "uart-bootloader")]
    let mut last_serial_release_idx: Option<usize> = None;
    #[cfg(feature = "uart-bootloader")]
    let mut last_serial_settings: Option<SerialSettings> = None;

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
            }
            #[cfg(feature = "uart-bootloader")]
            if let Step::SerialConfig {
                baud,
                data_bits,
                parity,
                stop_bits,
            } = step
            {
                last_serial_settings = Some(SerialSettings {
                    port: guard.env.serial_port.clone(),
                    baud: *baud,
                    data_bits: *data_bits,
                    parity: *parity,
                    stop_bits: *stop_bits,
                });
            }

            let step_res = match step {
                Step::Command(spec) if !is_uart_plan => {
                    run_swd_flash_command(spec, guard.env, guard.events, &mut flash_attempts)
                }
                #[cfg(feature = "uart-bootloader")]
                Step::Command(spec) if is_uart_plan => {
                    let entry_start = last_serial_release_idx.map_or(0, |i| i + 1);
                    let entry_steps = &guard.plan.steps[entry_start..idx];
                    run_uart_flash_command(
                        spec,
                        entry_steps,
                        last_serial_settings.as_ref(),
                        guard.env,
                        guard.events,
                        &mut flash_attempts,
                    )
                }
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

            #[cfg(feature = "uart-bootloader")]
            if matches!(step, Step::SerialRelease) && step_res.is_ok() {
                last_serial_release_idx = Some(idx);
            }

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

            if !seen_flash_cmd {
                if let (Some(expected), Some(actual)) = (
                    guard.env.skip_if_banner_equals.as_deref(),
                    preflight_banner.as_deref(),
                ) {
                    let prefixes: Vec<&str> = if guard.env.banner_prefixes.is_empty() {
                        vec!["AA_BUILD:", "STAKHAL_BUILD:"]
                    } else {
                        guard
                            .env
                            .banner_prefixes
                            .iter()
                            .map(String::as_str)
                            .collect()
                    };
                    if banner_values_match(actual, expected, &prefixes) {
                        skipped_as_current = true;
                        guard.events.emit(ExecEvent::FlashSkippedAsCurrent {
                            banner: actual.to_string(),
                        });
                        if guard.env.serial_backend.is_open() {
                            let _ = guard.env.serial_backend.close();
                        }
                        break;
                    }
                }
            }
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
                skipped_as_current,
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
    let mut session = SerialSession::from_open(env.serial_backend, &env.serial_allowlist);
    session.poll_command(
        send,
        expect_prefix,
        timeout_ms,
        interval_ms,
        &env.cancel,
        events,
    )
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
        let dir = tempfile::tempdir().unwrap();
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let empty = FlashPlan::default();
        let err = execute_flash_plan(&empty, &mut env, &mut sink).unwrap_err();
        assert!(matches!(err, ExecError::InvalidPlan(_)));
        assert!(trace.lock().unwrap().is_empty());
        assert!(sink.events.is_empty());
    }

    #[test]
    fn lock_contention_refuses_to_start_before_any_backend_call() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("flash.lock");
        let _held = FlashLock::acquire(&lock_path).unwrap();

        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(lock_path);
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            steps: vec![Step::Command(CommandSpec::new("st-flash", vec![], "."))],
            ..Default::default()
        };
        let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
        assert!(matches!(err, ExecError::LockHeld { .. }));
        assert!(trace.lock().unwrap().is_empty());
        assert!(sink.events.is_empty());
    }

    #[test]
    fn happy_path_runs_before_hooks_steps_cleanup_and_after_hooks_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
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
        let dir = tempfile::tempdir().unwrap();
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        runner.set_program_result("flash", FakeCommandResult::fail(2));
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            before_hooks: vec![CommandSpec::new("before", vec![], ".")],
            steps: vec![Step::Command(CommandSpec::new("flash", vec![], "."))],
            cleanup: vec![Step::Command(CommandSpec::new("cleanup", vec![], "."))],
            after_hooks: vec![CommandSpec::new("after", vec![], ".")],
        };

        let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
        assert!(matches!(
            err,
            ExecError::FlashFailed {
                may_be_unbootable: true,
                attempts: 3,
                ..
            }
        ));

        let recorded = trace.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                "cmd:before",
                "cmd:flash",
                "cmd:flash",
                "cmd:flash",
                "cmd:cleanup",
                "cmd:after",
            ]
        );
    }

    #[test]
    fn swd_retry_succeeds_on_attempt_two() {
        let dir = tempfile::tempdir().unwrap();
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        runner.push_result(FakeCommandResult::fail(1));
        runner.push_result(FakeCommandResult::ok());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            steps: vec![Step::Command(CommandSpec::new("st-flash", vec![], "."))],
            ..Default::default()
        };

        let report = execute_flash_plan(&plan, &mut env, &mut sink).unwrap();
        assert_eq!(report.flash_attempts, 2);
        assert_eq!(runner.recorded_calls().len(), 2);
    }

    #[test]
    fn swd_timeout_counts_as_attempt_and_real_runner_kills_process() {
        let dir = tempfile::tempdir().unwrap();
        let runner = crate::exec::RealCommandRunner;
        let mut serial = FakeSerialBackend::new();
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        // Single-attempt direct runner test: kills `sleep 10` after 1s
        let spec = CommandSpec::new("sleep", vec!["10".into()], ".").with_timeout_s(1);
        let cancel = CancelToken::new();
        let start = Instant::now();
        let mut lines = Vec::new();
        let err = runner
            .run(&spec, &cancel, &mut |_, l| lines.push(l.to_string()))
            .unwrap_err();
        assert!(matches!(err, ExecError::StepTimeout { .. }));
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "process should be killed promptly on timeout"
        );

        // FakeCommandRunner timeout inside execute_flash_plan counts toward 3 SWD attempts
        let fake_runner = FakeCommandRunner::new();
        fake_runner.set_program_result(
            "openocd",
            FakeCommandResult::Timeout {
                stdout: vec!["erasing...".into()],
                stderr: vec![],
            },
        );
        let mut env2 = ExecEnv::new(&fake_runner, &mut serial, "/dev/serial0");
        env2.lock_path = Some(dir.path().join("flash2.lock"));
        let plan = FlashPlan {
            steps: vec![Step::Command(
                CommandSpec::new("openocd", vec![], ".").with_timeout_s(180),
            )],
            ..Default::default()
        };
        let err2 = execute_flash_plan(&plan, &mut env2, &mut sink).unwrap_err();
        assert!(matches!(
            err2,
            ExecError::FlashFailed {
                may_be_unbootable: true,
                attempts: 3,
                ..
            }
        ));
        assert_eq!(fake_runner.recorded_calls().len(), 3);
    }

    #[test]
    fn command_output_splits_on_cr_and_lf() {
        let dir = tempfile::tempdir().unwrap();
        let runner = FakeCommandRunner::new();
        runner.push_result(FakeCommandResult::Exit {
            status: crate::exec::CommandExitStatus::ok(),
            stdout: vec!["a\rb\rc\n".to_string()],
            stderr: vec![],
        });
        let mut serial = FakeSerialBackend::new();
        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let plan = FlashPlan {
            steps: vec![Step::Command(CommandSpec::new("st-flash", vec![], "."))],
            ..Default::default()
        };

        execute_flash_plan(&plan, &mut env, &mut sink).unwrap();
        let lines: Vec<&str> = sink
            .events
            .iter()
            .filter_map(|ev| match ev {
                ExecEvent::CommandOutput { line, .. } => Some(line.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(lines, vec!["a", "b", "c"]);
    }
}
