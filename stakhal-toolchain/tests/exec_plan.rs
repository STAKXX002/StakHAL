use stakhal_core::adapter::{
    validate_flash_plan, AdapterProfile, BannerKind, CommandSpec, FlashPlan, ProjectAdapter, Step,
    Stm32CubeAdapter, SwdGpioConfig,
};
use stakhal_toolchain::exec::fakes::{
    new_call_log, FakeCommandResult, FakeCommandRunner, FakeSerialBackend,
};
use stakhal_toolchain::exec::{
    execute_flash_plan, CancelToken, ExecEnv, ExecError, ExecEvent, FlashLock, HookPhase,
    VecEventSink,
};
use std::path::Path;

fn make_swd_plan_with_hooks(programmer: &str) -> FlashPlan {
    let adapter = Stm32CubeAdapter;
    let profile = AdapterProfile {
        flash_programmer: Some(programmer.to_string()),
        swd_gpio: if programmer == "openocd-gpio" {
            Some(SwdGpioConfig {
                chip: 0,
                swclk: 25,
                swdio: 24,
                srst: 18,
            })
        } else {
            None
        },
        ..Default::default()
    };
    let mut plan = adapter.flash_plan(
        Path::new("/tmp/proj"),
        &profile,
        Path::new("/tmp/proj/build/fw.bin"),
    );
    plan.before_hooks = vec![CommandSpec::new(
        "systemctl",
        vec!["stop".into(), "nest-api".into()],
        "/tmp/proj",
    )];
    plan.cleanup = vec![Step::Command(CommandSpec::new(
        "cleanup-step",
        vec![],
        "/tmp/proj",
    ))];
    plan.after_hooks = vec![CommandSpec::new(
        "systemctl",
        vec!["start".into(), "nest-api".into()],
        "/tmp/proj",
    )];
    validate_flash_plan(&plan).expect("test SWD plan must validate");
    plan
}

#[test]
fn happy_path_order_for_all_three_swd_programmers() {
    for programmer in ["st-flash", "openocd-stlink", "openocd-gpio"] {
        let dir = tempfile::tempdir().unwrap();
        let plan = make_swd_plan_with_hooks(programmer);
        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());
        serial.push_stale_line("\x00stray_open_byte\n");
        serial.push_rx_line("UNKNOWN\n");
        serial.push_rx_line("AA_BUILD: v1.0.0\n");
        serial.push_rx_line("AA_BUILD: v1.0.1\n");

        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let report = execute_flash_plan(&plan, &mut env, &mut sink).unwrap();
        assert_eq!(report.before_hooks_executed, 1);
        assert_eq!(report.steps_executed, plan.steps.len());
        assert_eq!(report.cleanup_executed, 1);
        assert_eq!(report.after_hooks_executed, 1);
        assert_eq!(report.flash_attempts, 1);
        assert_eq!(report.preflight_banner.as_deref(), Some("AA_BUILD: v1.0.0"));
        assert_eq!(
            report.post_flash_banner.as_deref(),
            Some("AA_BUILD: v1.0.1")
        );
        assert_eq!(
            report.post_flash_banner_kind,
            Some(BannerKind::Release("v1.0.1".to_string()))
        );

        let recorded = trace.lock().unwrap().clone();
        let before_pos = recorded
            .iter()
            .position(|s| s == "cmd:systemctl stop nest-api")
            .unwrap();
        let preflight_open = recorded
            .iter()
            .position(|s| s == "serial:open:/dev/serial0:115200")
            .unwrap();
        let release_pos = recorded.iter().position(|s| s == "serial:close").unwrap();
        let flash_pos = recorded
            .iter()
            .position(|s| {
                if programmer == "st-flash" {
                    s.starts_with("cmd:st-flash ")
                } else {
                    s.starts_with("cmd:openocd ")
                }
            })
            .unwrap();
        let cleanup_pos = recorded
            .iter()
            .position(|s| s == "cmd:cleanup-step")
            .unwrap();
        let after_pos = recorded
            .iter()
            .position(|s| s == "cmd:systemctl start nest-api")
            .unwrap();

        assert!(before_pos < preflight_open);
        assert!(preflight_open < release_pos);
        assert!(release_pos < flash_pos);
        assert!(flash_pos < cleanup_pos);
        assert!(cleanup_pos < after_pos);
    }
}

#[test]
fn failure_injected_at_every_step_index_always_runs_cleanup_and_after_hooks() {
    let base_plan = make_swd_plan_with_hooks("openocd-stlink");

    for fail_idx in 0..base_plan.steps.len() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = base_plan.clone();
        // Ensure PollCommand timeouts run fast during test
        if let Step::PollCommand {
            timeout_ms,
            interval_ms,
            ..
        } = &mut plan.steps[fail_idx]
        {
            *timeout_ms = 40;
            *interval_ms = 10;
        }

        let trace = new_call_log();
        let runner = FakeCommandRunner::with_trace(trace.clone());
        let mut serial = FakeSerialBackend::with_trace(trace.clone());

        match &plan.steps[fail_idx] {
            Step::SerialConfig { .. } => {
                // Step 0 is preflight open; step 5 is post-flash reopen.
                if fail_idx == 0 {
                    serial.fail_open = Some("injected open failure".to_string());
                } else {
                    // Let preflight succeed quickly, then fail on reopen!
                    serial.push_rx_line("AA_BUILD: v1.0.0\n");
                    // FakeSerialBackend fails on open when fail_open is set, so use a short read failure or
                    // verify reopen via PollCommand/write failure. For step 5, inject write error on lone "\n":
                    // preflight writes: "\n"(1), "BUILD\n"(2), "STOP\n"(3); reopen writes "\n"(4)!
                    serial.fail_write_on_call = Some(4);
                }
            }
            Step::PollCommand { .. } => {
                if fail_idx == 1 {
                    // Leave rx_queue empty so preflight PollCommand times out
                } else {
                    // Preflight succeeds, post-flash PollCommand times out
                    serial.push_rx_line("AA_BUILD: v1.0.0\n");
                }
            }
            Step::SerialSend { .. } => {
                serial.push_rx_line("AA_BUILD: v1.0.0\n");
                // preflight writes "\n"(1), "BUILD\n"(2); SerialSend STOP is write 3
                serial.fail_write_on_call = Some(3);
            }
            Step::SerialRelease => {
                serial.push_rx_line("AA_BUILD: v1.0.0\n");
                serial.fail_close = Some("injected close failure".to_string());
            }
            Step::Command(_) => {
                serial.push_rx_line("AA_BUILD: v1.0.0\n");
                runner.set_program_result("openocd", FakeCommandResult::fail(1));
            }
            _ => {}
        }

        let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
        env.lock_path = Some(dir.path().join("flash.lock"));
        let mut sink = VecEventSink::default();

        let res = execute_flash_plan(&plan, &mut env, &mut sink);
        assert!(res.is_err(), "step {fail_idx} should have failed");

        let recorded = trace.lock().unwrap().clone();
        assert!(
            recorded.iter().any(|e| e == "cmd:cleanup-step"),
            "step {fail_idx}: cleanup must always run; trace: {recorded:?}"
        );
        assert!(
            recorded.iter().any(|e| e == "cmd:systemctl start nest-api"),
            "step {fail_idx}: after hook must always run; trace: {recorded:?}"
        );
        assert!(
            sink.events.iter().any(|e| matches!(
                e,
                ExecEvent::HookFinished {
                    phase: HookPhase::After,
                    success: true,
                    ..
                }
            )),
            "step {fail_idx}: after-hook finished event must be emitted"
        );
    }
}

#[test]
fn cancellation_mid_flash_stops_without_retry_and_runs_cleanup_and_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let plan = make_swd_plan_with_hooks("st-flash");
    let trace = new_call_log();
    let runner = FakeCommandRunner::with_trace(trace.clone());
    runner.push_result(FakeCommandResult::ok()); // before hook
    runner.push_result(FakeCommandResult::CancelTrigger); // st-flash cancelled mid-flight

    let mut serial = FakeSerialBackend::with_trace(trace.clone());
    serial.push_rx_line("AA_BUILD: v1.0.0\n");

    let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
    env.lock_path = Some(dir.path().join("flash.lock"));
    let mut sink = VecEventSink::default();

    let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
    assert_eq!(err, ExecError::Cancelled);

    // st-flash was attempted only once (no retry after cancellation)
    let st_flash_calls = runner
        .recorded_calls()
        .into_iter()
        .filter(|c| c.program == "st-flash")
        .count();
    assert_eq!(st_flash_calls, 1);

    let recorded = trace.lock().unwrap().clone();
    assert!(recorded.iter().any(|e| e == "cmd:cleanup-step"));
    assert!(recorded.iter().any(|e| e == "cmd:systemctl start nest-api"));
}

#[test]
fn disallowed_serial_command_is_refused_in_execution() {
    let dir = tempfile::tempdir().unwrap();
    let trace = new_call_log();
    let runner = FakeCommandRunner::with_trace(trace.clone());
    let mut serial = FakeSerialBackend::with_trace(trace.clone());
    let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
    env.lock_path = Some(dir.path().join("flash.lock"));
    let mut sink = VecEventSink::default();

    // Disallowed SerialSend ("OPEN") inside a valid plan structure
    let plan = FlashPlan {
        steps: vec![
            Step::SerialConfig {
                baud: 115200,
                data_bits: 8,
                parity: stakhal_core::adapter::Parity::None,
                stop_bits: 1,
            },
            Step::SerialSend {
                text: "OPEN".to_string(),
            },
        ],
        after_hooks: vec![CommandSpec::new("after-hook", vec![], ".")],
        ..Default::default()
    };

    let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
    assert_eq!(
        err,
        ExecError::CommandNotAllowed {
            command: "OPEN".to_string()
        }
    );
    // "OPEN\n" must NEVER be transmitted on serial
    assert!(!serial.tx_writes.iter().any(|w| w == b"OPEN\n"));
    // after_hooks still ran
    assert!(trace.lock().unwrap().iter().any(|e| e == "cmd:after-hook"));
}

#[test]
fn lock_contention_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let lock_path = dir.path().join("stakhal.lock");
    let _guard = FlashLock::acquire(&lock_path).unwrap();

    let plan = make_swd_plan_with_hooks("st-flash");
    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    let mut env = ExecEnv::new(&runner, &mut serial, "/dev/serial0");
    env.lock_path = Some(lock_path);
    let mut sink = VecEventSink::default();

    let err = execute_flash_plan(&plan, &mut env, &mut sink).unwrap_err();
    assert!(matches!(err, ExecError::LockHeld { .. }));
    assert!(runner.recorded_calls().is_empty());
}

#[test]
#[ignore = "requires connected hardware (enable with STAKHAL_HW_TEST=1)"]
fn hardware_smoke_probe_and_openocd_gpio_dry_check() {
    if std::env::var("STAKHAL_HW_TEST").as_deref() != Ok("1") {
        return;
    }
    let probes = stakhal_toolchain::probe::detect_stlink_probes();
    println!("Detected ST-Link probes: {probes:?}");
    let _ = CancelToken::new();
}
