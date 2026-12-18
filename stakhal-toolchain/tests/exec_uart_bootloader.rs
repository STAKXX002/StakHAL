#![cfg(feature = "uart-bootloader")]

use stakhal_core::adapter::{
    validate_flash_plan, AdapterProfile, BannerKind, CommandSpec, FlashPlan, LogicalLine,
    ProjectAdapter, Step, Stm32CubeAdapter,
};
use stakhal_toolchain::exec::fakes::{
    new_call_log, FakeCommandResult, FakeCommandRunner, FakeGpioBackend, FakeSerialBackend, GpioOp,
};
use stakhal_toolchain::exec::{
    execute_flash_plan, CancelToken, CommandExitStatus, ExecEnv, ExecError, ExecEvent, GpioLevel,
    VecEventSink,
};
use std::path::Path;
use std::time::Duration;

fn make_uart_plan(short_delays: bool) -> FlashPlan {
    let adapter = Stm32CubeAdapter;
    let profile = AdapterProfile {
        flash_method: Some("uart-bootloader".to_string()),
        ..Default::default()
    };
    let mut plan = adapter.flash_plan(
        Path::new("/tmp/proj"),
        &profile,
        Path::new("/tmp/proj/build/fw.bin"),
    );
    if short_delays {
        for step in &mut plan.steps {
            if let Step::Delay { ms } = step {
                *ms = (*ms).min(15);
            }
        }
    }
    plan.before_hooks = vec![CommandSpec::new(
        "systemctl",
        vec!["stop".into(), "nest-api".into()],
        "/tmp/proj",
    )];
    plan.after_hooks = vec![CommandSpec::new(
        "systemctl",
        vec!["start".into(), "nest-api".into()],
        "/tmp/proj",
    )];
    validate_flash_plan(&plan).expect("uart bootloader plan must validate");
    plan
}

fn default_env<'a>(
    cmd: &'a FakeCommandRunner,
    serial: &'a mut FakeSerialBackend,
    gpio: &'a mut FakeGpioBackend,
    lock_path: &Path,
) -> ExecEnv<'a> {
    ExecEnv {
        command_runner: cmd,
        serial_backend: serial,
        gpio_backend: Some(gpio),
        serial_port: "/dev/serial0".to_string(),
        serial_allowlist: stakhal_toolchain::exec::default_serial_allowlist(),
        banner_prefixes: vec!["AA_BUILD:".to_string()],
        allow_unresponsive: false,
        skip_if_banner_equals: None,
        cancel: CancelToken::new(),
        lock_path: Some(lock_path.to_path_buf()),
    }
}

#[test]
fn uart_bootloader_happy_path_order_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("flash.lock");
    let plan = make_uart_plan(true);

    let log = new_call_log();
    let cmd = FakeCommandRunner::with_trace(log.clone());
    let mut serial = FakeSerialBackend::with_trace(log.clone());
    serial.push_rx_line("AA_BUILD: v0.5.0");
    serial.push_rx_line("HATCH STOPPED");
    serial.push_rx_line("AA_BUILD: v0.5.1");
    let mut gpio = FakeGpioBackend::with_trace(log.clone());

    let mut events = VecEventSink::default();
    let mut env = default_env(&cmd, &mut serial, &mut gpio, &lock);
    let report = execute_flash_plan(&plan, &mut env, &mut events).expect("uart happy path");

    assert_eq!(report.steps_executed, plan.steps.len());
    assert_eq!(report.cleanup_executed, plan.cleanup.len());
    assert_eq!(report.flash_attempts, 1);
    assert_eq!(report.preflight_banner.as_deref(), Some("AA_BUILD: v0.5.0"));
    assert_eq!(
        report.post_flash_banner.as_deref(),
        Some("AA_BUILD: v0.5.1")
    );
    assert_eq!(
        report.post_flash_banner_kind,
        Some(BannerKind::Release("v0.5.1".to_string()))
    );

    let trace = log.lock().unwrap().clone();
    let idx_boot0_hi = trace
        .iter()
        .position(|s| s == "gpio:drive:Boot0:High")
        .unwrap();
    let idx_flash = trace
        .iter()
        .position(|s| s.starts_with("cmd:stm32flash "))
        .unwrap();
    let idx_boot0_lo = trace
        .iter()
        .position(|s| s == "gpio:drive:Boot0:Low")
        .unwrap();
    let idx_second_reset = trace
        .iter()
        .skip(idx_flash)
        .position(|s| s == "gpio:drive:Nrst:Low")
        .map(|p| idx_flash + p)
        .unwrap();

    // BOOT0 is driven high before flashing, then low BEFORE post-flash reset.
    assert!(idx_boot0_hi < idx_flash);
    assert!(idx_flash < idx_boot0_lo);
    assert!(idx_boot0_lo < idx_second_reset);
    assert_eq!(
        trace.last().map(String::as_str),
        Some("cmd:systemctl start nest-api")
    );
}

#[test]
fn uart_bootloader_sync_retry_drains_serial_and_reenters_bootloader() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("flash.lock");
    let plan = make_uart_plan(true);

    let log = new_call_log();
    let cmd = FakeCommandRunner::with_trace(log.clone());
    cmd.push_result(FakeCommandResult::ok()); // before hook
    cmd.push_result(FakeCommandResult::Exit {
        status: CommandExitStatus::failed(Some(1)),
        stdout: vec!["Failed to init device.".to_string()],
        stderr: vec![],
    }); // attempt 1 sync failure (before Write to memory)
    cmd.push_result(FakeCommandResult::ok()); // attempt 2 succeeds
    cmd.push_result(FakeCommandResult::ok()); // after hook

    let mut serial = FakeSerialBackend::with_trace(log.clone());
    serial.push_rx_line("AA_BUILD: v0.5.0");
    serial.push_rx_line("AA_BUILD: v0.5.1");
    let mut gpio = FakeGpioBackend::with_trace(log.clone());

    let mut events = VecEventSink::default();
    let mut env = default_env(&cmd, &mut serial, &mut gpio, &lock);
    let report = execute_flash_plan(&plan, &mut env, &mut events).expect("attempt 2 succeeds");

    assert_eq!(report.flash_attempts, 2);

    let trace = log.lock().unwrap().clone();
    let flash_positions: Vec<usize> = trace
        .iter()
        .enumerate()
        .filter(|(_, s)| s.starts_with("cmd:stm32flash "))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(flash_positions.len(), 2);

    let between = &trace[flash_positions[0]..flash_positions[1]];
    assert!(
        between.iter().any(|s| s == "serial:drain"),
        "sync retry must drain serial between attempts: {between:?}"
    );
    assert!(
        between.iter().any(|s| s == "gpio:drive:Boot0:High"),
        "sync retry must re-run bootloader entry GPIO sequence: {between:?}"
    );
    assert!(
        between.iter().any(|s| s == "gpio:drive:Nrst:Low"),
        "sync retry must pulse NRST low: {between:?}"
    );
}

#[test]
fn uart_bootloader_sync_exhausts_3_retries_returns_flash_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("flash.lock");
    let plan = make_uart_plan(true);

    let cmd = FakeCommandRunner::new();
    cmd.push_result(FakeCommandResult::ok()); // before hook
    for _ in 0..3 {
        cmd.push_result(FakeCommandResult::Exit {
            status: CommandExitStatus::failed(Some(1)),
            stdout: vec!["Failed to init device.".to_string()],
            stderr: vec![],
        });
    }
    cmd.push_result(FakeCommandResult::ok()); // after hook

    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.5.0");
    let mut gpio = FakeGpioBackend::new();

    let mut events = VecEventSink::default();
    let mut env = default_env(&cmd, &mut serial, &mut gpio, &lock);
    let err = execute_flash_plan(&plan, &mut env, &mut events).unwrap_err();
    match err {
        ExecError::FlashFailed {
            may_be_unbootable,
            attempts,
            ..
        } => {
            assert!(!may_be_unbootable);
            assert_eq!(attempts, 3);
        }
        other => panic!("expected FlashFailed, got {other:?}"),
    }

    assert!(events.events.iter().any(|ev| matches!(
        ev,
        ExecEvent::HookFinished {
            phase: stakhal_toolchain::exec::HookPhase::After,
            success: true,
            ..
        }
    )));
    assert_eq!(
        gpio.ops.last(),
        Some(&GpioOp::ReleaseInput(LogicalLine::Nrst))
    );
    assert!(gpio
        .ops
        .contains(&GpioOp::Drive(LogicalLine::Boot0, GpioLevel::Low)));
}

#[test]
fn uart_bootloader_never_retries_after_write_to_memory_started() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("flash.lock");
    let plan = make_uart_plan(true);

    let cmd = FakeCommandRunner::new();
    cmd.push_result(FakeCommandResult::ok()); // before hook
    cmd.push_result(FakeCommandResult::Exit {
        status: CommandExitStatus::failed(Some(1)),
        stdout: vec![
            "stm32flash 0.7".to_string(),
            "Write to memory at 0x08000000...".to_string(),
        ],
        stderr: vec!["ACK timeout mid-write".to_string()],
    });
    cmd.push_result(FakeCommandResult::ok()); // after hook

    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.5.0");
    let mut gpio = FakeGpioBackend::new();

    let mut events = VecEventSink::default();
    let mut env = default_env(&cmd, &mut serial, &mut gpio, &lock);
    let err = execute_flash_plan(&plan, &mut env, &mut events).unwrap_err();
    assert!(matches!(err, ExecError::FlashInterrupted { .. }));

    let flash_calls = cmd
        .recorded_calls()
        .into_iter()
        .filter(|c| c.program == "stm32flash")
        .count();
    assert_eq!(flash_calls, 1, "must NOT retry once Write to memory began");

    assert!(gpio
        .ops
        .contains(&GpioOp::Drive(LogicalLine::Boot0, GpioLevel::Low)));
    assert_eq!(
        gpio.ops.last(),
        Some(&GpioOp::ReleaseInput(LogicalLine::Nrst))
    );
}

#[test]
fn uart_bootloader_failure_injected_at_every_step_always_cleans_up_gpio_and_after_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let base_plan = make_uart_plan(true);

    for fail_idx in 0..base_plan.steps.len() {
        let lock = tmp.path().join(format!("flash-{fail_idx}.lock"));
        let mut plan = base_plan.clone();
        // Stretch delays when injecting cancellation on a delay step so cancel wins deterministically.
        if matches!(plan.steps[fail_idx], Step::Delay { .. }) {
            plan.steps[fail_idx] = Step::Delay { ms: 200 };
        }

        let log = new_call_log();
        let cmd = FakeCommandRunner::with_trace(log.clone());
        let mut serial = FakeSerialBackend::with_trace(log.clone());
        let mut gpio = FakeGpioBackend::with_trace(log.clone());
        let cancel = CancelToken::new();

        // Populate enough RX lines for earlier serial steps.
        serial.push_rx_line("AA_BUILD: v0.5.0");
        serial.push_rx_line("AA_BUILD: v0.5.1");

        let mut serial_opens_seen_before = 0usize;
        let mut serial_reads_seen_before = 0usize;
        let mut serial_writes_seen_before = 0usize;
        let mut gpio_calls_seen_before = 0usize;
        let mut cmd_results_needed = 1usize; // before_hook
        for (i, step) in plan.steps.iter().enumerate() {
            if i == fail_idx {
                break;
            }
            match step {
                Step::SerialConfig { .. } => {
                    serial_opens_seen_before += 1;
                }
                Step::PollCommand { .. } => {
                    serial_writes_seen_before += 2; // \n flush + cmd
                    serial_reads_seen_before += 1;
                }
                Step::SerialSend { .. } => {
                    serial_writes_seen_before += 1;
                }
                Step::Gpio { .. } => {
                    gpio_calls_seen_before += 1;
                }
                Step::Command(_) => {
                    cmd_results_needed += 1;
                }
                _ => {}
            }
        }
        for _ in 0..cmd_results_needed {
            cmd.push_result(FakeCommandResult::ok());
        }

        let mut delay_cancel_handle = None;
        match &plan.steps[fail_idx] {
            Step::SerialConfig { .. } => {
                serial.fail_open_on_call = Some(serial_opens_seen_before + 1);
            }
            Step::PollCommand { .. } => {
                // fail on next read
                serial.fail_read_on_call = Some(serial_reads_seen_before + 1);
            }
            Step::SerialSend { .. } => {
                serial.fail_write_on_call = Some(serial_writes_seen_before + 1);
            }
            Step::SerialRelease => {
                serial.fail_close = Some("injected close error".to_string());
            }
            Step::Gpio { .. } => {
                gpio.fail_on_call = Some(gpio_calls_seen_before + 1);
            }
            Step::Command(_) => {
                // Inject Write to memory + error so stm32flash fails immediately at this step.
                cmd.push_result(FakeCommandResult::Exit {
                    status: CommandExitStatus::failed(Some(1)),
                    stdout: vec!["Write to memory...".to_string()],
                    stderr: vec![],
                });
            }
            Step::Delay { .. } => {
                // Cancel mid-delay after earlier steps run.
                let cancel_clone = cancel.clone();
                let approx_delay_ms = (fail_idx as u64) * 2 + 25;
                delay_cancel_handle = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(approx_delay_ms));
                    cancel_clone.cancel();
                }));
            }
            Step::ExpectSerial { .. } => {}
        }
        cmd.push_result(FakeCommandResult::ok()); // after hook

        let mut events = VecEventSink::default();
        let mut env = ExecEnv {
            command_runner: &cmd,
            serial_backend: &mut serial,
            gpio_backend: Some(&mut gpio),
            serial_port: "/dev/serial0".to_string(),
            serial_allowlist: stakhal_toolchain::exec::default_serial_allowlist(),
            banner_prefixes: vec!["AA_BUILD:".to_string()],
            allow_unresponsive: false,
            skip_if_banner_equals: None,
            cancel,
            lock_path: Some(lock),
        };

        let res = execute_flash_plan(&plan, &mut env, &mut events);
        if let Some(h) = delay_cancel_handle {
            let _ = h.join();
        }
        assert!(res.is_err(), "step {fail_idx} should have failed");
        assert!(
            events.events.iter().any(|ev| matches!(
                ev,
                ExecEvent::StepFinished {
                    index,
                    in_cleanup: false,
                    success: false,
                    ..
                } if *index == fail_idx
            )),
            "expected StepFinished(index={fail_idx}, success=false)"
        );

        // Cleanup ALWAYS drives Boot0 low, releases Nrst, and runs after hooks.
        let trace = log.lock().unwrap().clone();
        assert!(
            trace.iter().any(|s| s == "gpio:drive:Boot0:Low"),
            "step {fail_idx} missing Boot0 DriveLow in cleanup: {trace:?}"
        );
        assert!(
            trace.iter().any(|s| s == "gpio:release:Nrst"),
            "step {fail_idx} missing Nrst ReleaseInput in cleanup: {trace:?}"
        );
        assert!(
            trace.iter().any(|s| s == "cmd:systemctl start nest-api"),
            "step {fail_idx} missing after hook: {trace:?}"
        );
    }
}
