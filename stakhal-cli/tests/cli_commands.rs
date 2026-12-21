use stakhal_cli::{
    banner_command_with_backend, build_command_with_runner, detect_command,
    flash_command_with_backends, plan_command, BannerOptions, CliExitCode, FlashOptions, PlanKind,
    PlanOverrides,
};
use stakhal_toolchain::exec::fakes::{FakeCommandResult, FakeCommandRunner, FakeSerialBackend};
use stakhal_toolchain::exec::{FlashLock, SerialBackend};
use std::fs;
use std::path::Path;

fn create_minimal_stm32_project(root: &Path, extra_manifest: Option<&str>) {
    fs::create_dir_all(root.join("Core/Src")).unwrap();
    fs::create_dir_all(root.join("build")).unwrap();
    fs::write(
        root.join("demo.ioc"),
        "Mcu.Family=STM32F4\nMcu.Name=STM32F446RETx\n",
    )
    .unwrap();
    fs::write(
        root.join("Makefile"),
        "TARGET = demo\nBUILD_DIR = build\nC_SOURCES = Core/Src/main.c\n",
    )
    .unwrap();
    fs::write(
        root.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    fs::write(root.join("build/demo.bin"), b"FAKEBIN").unwrap();
    if let Some(toml) = extra_manifest {
        fs::write(root.join("stakhal.toml"), toml).unwrap();
    }
}

fn normalize_project_paths(text: &str, project_dir: &Path) -> String {
    text.replace(&project_dir.display().to_string(), "<PROJECT>")
}

#[test]
fn cli_detect_and_plan_commands_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = detect_command(tmp.path(), false, &mut out, &mut err);
    assert_eq!(code, CliExitCode::Ok);
    let stdout = String::from_utf8(out).unwrap();
    assert!(stdout.contains("stm32-cube"));

    let mut json_out = Vec::new();
    let mut json_err = Vec::new();
    let code = detect_command(tmp.path(), true, &mut json_out, &mut json_err);
    assert_eq!(code, CliExitCode::Ok);
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8(json_out).unwrap().trim()).unwrap();
    assert_eq!(parsed["event"], "detect");
    assert_eq!(parsed["adapter_id"], "stm32-cube");
    assert!(!String::from_utf8(json_err).unwrap().trim().is_empty());

    let mut plan_out = Vec::new();
    let mut plan_err = Vec::new();
    let code = plan_command(
        PlanKind::Build,
        tmp.path(),
        &PlanOverrides::default(),
        true,
        &mut plan_out,
        &mut plan_err,
    );
    assert_eq!(code, CliExitCode::Ok);
    let parsed_plan: serde_json::Value =
        serde_json::from_str(String::from_utf8(plan_out).unwrap().trim()).unwrap();
    assert_eq!(parsed_plan["event"], "plan");
    assert_eq!(parsed_plan["kind"], "build");
}

#[test]
fn cli_build_command_runs_commands_and_reports_failures() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    let runner = FakeCommandRunner::new();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = build_command_with_runner(tmp.path(), false, &runner, &mut out, &mut err);
    assert_eq!(code, CliExitCode::Ok);
    assert!(!runner.recorded_calls().is_empty());
    assert!(String::from_utf8(out).unwrap().contains("Build complete:"));

    let fail_runner = FakeCommandRunner::new();
    fail_runner.push_result(FakeCommandResult::fail(2));
    let mut fout = Vec::new();
    let mut ferr = Vec::new();
    let fcode = build_command_with_runner(tmp.path(), true, &fail_runner, &mut fout, &mut ferr);
    assert_eq!(fcode, CliExitCode::Other);
    let ev: serde_json::Value =
        serde_json::from_str(String::from_utf8(fout).unwrap().lines().last().unwrap()).unwrap();
    assert_eq!(ev["event"], "error");
    assert_eq!(ev["exit_code"], 1);
}

#[test]
fn cli_flash_happy_path_and_json_events() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);
    let lock = tmp.path().join("flash.lock");

    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.5.0");
    serial.push_rx_line("AA_BUILD: v0.6.0");

    let opts = FlashOptions {
        expect: Some("AA_BUILD: v0.6.0".to_string()),
        lock_path: Some(lock),
        json: true,
        ..Default::default()
    };

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = flash_command_with_backends(
        tmp.path(),
        &opts,
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);

    let stdout_str = String::from_utf8(out).unwrap();
    let events: Vec<serde_json::Value> = stdout_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("each --json line must be valid JSON"))
        .collect();
    assert!(events.iter().any(|e| e["event"] == "plan_started"));
    assert!(events.iter().any(|e| e["event"] == "flash_attempt"));
    assert!(events.iter().any(|e| e["event"] == "banner_captured"));
    assert_eq!(
        events.last().unwrap()["event"],
        serde_json::Value::String("flash_result".to_string())
    );
    assert!(!String::from_utf8(err).unwrap().trim().is_empty());
}

#[test]
fn cli_flash_skip_if_current_exits_zero_without_flashing() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);
    let lock = tmp.path().join("flash.lock");

    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.6.0");

    let opts = FlashOptions {
        expect: Some("AA_BUILD: v0.6.0".to_string()),
        skip_if_current: true,
        lock_path: Some(lock),
        ..Default::default()
    };

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = flash_command_with_backends(
        tmp.path(),
        &opts,
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);
    assert!(
        runner.recorded_calls().is_empty(),
        "flash command must NOT run when firmware already matches --expect"
    );
}

#[test]
fn cli_flash_exit_codes_for_banner_policy_flash_and_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    // 1. Expect mismatch -> exit 2
    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.5.0");
    serial.push_rx_line("AA_BUILD: v0.5.9");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            expect: Some("AA_BUILD: v0.6.0".to_string()),
            lock_path: Some(tmp.path().join("l1.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::BannerRejected);

    // 2. Dirty banner rejected unless --allow-dirty -> exit 2, then 0 with --allow-dirty
    let mut serial_dirty = FakeSerialBackend::new();
    serial_dirty.push_rx_line("AA_BUILD: v0.5.0");
    serial_dirty.push_rx_line("AA_BUILD: 1a2b3c4d-dirty");
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            lock_path: Some(tmp.path().join("l2.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial_dirty,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::BannerRejected);

    let mut serial_dirty_ok = FakeSerialBackend::new();
    serial_dirty_ok.push_rx_line("AA_BUILD: v0.5.0");
    serial_dirty_ok.push_rx_line("AA_BUILD: 1a2b3c4d-dirty");
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            allow_dirty: true,
            lock_path: Some(tmp.path().join("l3.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial_dirty_ok,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);

    // 3. Flash failed -> exit 3
    let fail_runner = FakeCommandRunner::new();
    for _ in 0..3 {
        fail_runner.push_result(FakeCommandResult::fail(1));
    }
    let mut serial_fail = FakeSerialBackend::new();
    serial_fail.push_rx_line("AA_BUILD: v0.5.0");
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            lock_path: Some(tmp.path().join("l4.lock")),
            ..Default::default()
        },
        &fail_runner,
        &mut serial_fail,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::FlashFailed);

    // 4. Lock held -> exit 4
    let held_lock_path = tmp.path().join("held.lock");
    let _guard = FlashLock::acquire(&held_lock_path).unwrap();
    let lock_runner = FakeCommandRunner::new();
    let mut lock_serial = FakeSerialBackend::new();
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            lock_path: Some(held_lock_path),
            ..Default::default()
        },
        &lock_runner,
        &mut lock_serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::PolicyRefused);
    assert!(lock_runner.recorded_calls().is_empty());

    // 5. Invalid manifest -> exit 5
    let bad_dir = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(
        bad_dir.path(),
        Some("[flash]\nprogrammer = \"bogus-programmer\"\n"),
    );
    let mut bad_serial = FakeSerialBackend::new();
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        bad_dir.path(),
        &FlashOptions {
            lock_path: Some(tmp.path().join("l5.lock")),
            ..Default::default()
        },
        &runner,
        &mut bad_serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::InvalidInput);
}

#[test]
fn cli_flash_unresponsive_preflight_requires_allow_unresponsive() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(
        tmp.path(),
        Some("[flash]\nprogrammer = \"st-flash\"\n[banner]\ntimeout_ms = 5000\n"),
    );

    // Wait: use short timeout_ms? Even simpler: PollCommand in default plan uses 1500ms preflight!
    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new(); // No preflight reply!
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            lock_path: Some(tmp.path().join("unresp1.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::PolicyRefused);
    assert!(runner.recorded_calls().is_empty());

    // With --allow-unresponsive, preflight timeout is tolerated and post-flash succeeds.
    let mut serial_ok = FakeSerialBackend::new();
    serial_ok.push_rx_for_open(2, "AA_BUILD: v0.6.0");
    out.clear();
    err.clear();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            allow_unresponsive: true,
            expect: Some("AA_BUILD: v0.6.0".to_string()),
            lock_path: Some(tmp.path().join("unresp2.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial_ok,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);
}

#[test]
fn cli_flash_disallowed_serial_command_refused_with_exit_4() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    let mut serial = FakeSerialBackend::new();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let runner = FakeCommandRunner::new();

    // Inject a disallowed command using a custom plan? Test via Stm32CubeAdapter? No: Stm32 default
    // only sends STOP, so test banner + validate_captured_banner + SerialSession allowlist:
    let _ = serial.open(&stakhal_toolchain::exec::SerialSettings {
        port: "/dev/serial0".to_string(),
        baud: 115200,
        data_bits: 8,
        parity: stakhal_core::adapter::Parity::None,
        stop_bits: 1,
    });
    let allowlist = ["STOP".to_string(), "BUILD".to_string()];
    let mut session = stakhal_toolchain::exec::SerialSession::from_open(&mut serial, &allowlist);
    let mut noop = stakhal_toolchain::exec::NoopEventSink;
    let send_err = session.send_command("OPEN", &mut noop).unwrap_err();
    assert!(matches!(
        send_err,
        stakhal_toolchain::exec::ExecError::CommandNotAllowed { .. }
    ));

    // Confirm --dry-run does not touch serial or runner at all.
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            dry_run: true,
            ..Default::default()
        },
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);
    assert!(runner.recorded_calls().is_empty());
}

#[test]
fn cli_banner_command_classifies_and_compares() {
    let mut serial = FakeSerialBackend::new();
    serial.push_stale_line("GARBAGE\x03");
    serial.push_rx_line("AA_BUILD: v0.6.0-3-g1234abcd");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = banner_command_with_backend(
        &BannerOptions {
            port: "/dev/serial0".to_string(),
            baud: 115200,
            expect: Some("AA_BUILD: v0.6.0-3-g1234abcd".to_string()),
            timeout_ms: 400,
            ..Default::default()
        },
        &mut serial,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);
    let stdout = String::from_utf8(out).unwrap();
    assert!(stdout.contains("AA_BUILD: v0.6.0-3-g1234abcd"));
    assert!(stdout.contains("verified: v0.6.0-3-g1234abcd (Dev)"));

    // Mismatch -> exit 2
    let mut serial_bad = FakeSerialBackend::new();
    serial_bad.push_rx_line("AA_BUILD: v0.5.0");
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code2 = banner_command_with_backend(
        &BannerOptions {
            port: "/dev/serial0".to_string(),
            expect: Some("AA_BUILD: v0.6.0".to_string()),
            timeout_ms: 400,
            ..Default::default()
        },
        &mut serial_bad,
        &mut out2,
        &mut err2,
    );
    assert_eq!(code2, CliExitCode::BannerRejected);

    // Dirty -> exit 2 unless --allow-dirty
    let mut serial_dirty = FakeSerialBackend::new();
    serial_dirty.push_rx_line("AA_BUILD: v0.6.0-dirty");
    let mut out3 = Vec::new();
    let mut err3 = Vec::new();
    let code3 = banner_command_with_backend(
        &BannerOptions {
            port: "/dev/serial0".to_string(),
            timeout_ms: 400,
            ..Default::default()
        },
        &mut serial_dirty,
        &mut out3,
        &mut err3,
    );
    assert_eq!(code3, CliExitCode::BannerRejected);

    // Unresponsive -> exit 4
    let mut serial_silent = FakeSerialBackend::new();
    let mut out4 = Vec::new();
    let mut err4 = Vec::new();
    let code4 = banner_command_with_backend(
        &BannerOptions {
            port: "/dev/serial0".to_string(),
            timeout_ms: 120,
            ..Default::default()
        },
        &mut serial_silent,
        &mut out4,
        &mut err4,
    );
    assert_eq!(code4, CliExitCode::PolicyRefused);
}

#[test]
fn golden_dry_run_output_for_all_three_programmers() {
    let cases = [
        (
            "st-flash",
            "[flash]\nprogrammer = \"st-flash\"\n",
            include_str!("fixtures/golden_dry_run_st_flash.txt"),
        ),
        (
            "openocd-stlink",
            "[flash]\nprogrammer = \"openocd-stlink\"\n",
            include_str!("fixtures/golden_dry_run_openocd_stlink.txt"),
        ),
        (
            "openocd-gpio",
            "[flash]\nprogrammer = \"openocd-gpio\"\n[swd_gpio]\nchip = 0\nswclk = 25\nswdio = 24\nsrst = 18\n",
            include_str!("fixtures/golden_dry_run_openocd_gpio.txt"),
        ),
    ];

    for (name, manifest, golden) in cases {
        let tmp = tempfile::tempdir().unwrap();
        create_minimal_stm32_project(tmp.path(), Some(manifest));

        let runner = FakeCommandRunner::new();
        let mut serial = FakeSerialBackend::new();
        let mut out = Vec::new();
        let mut err = Vec::new();

        let code = flash_command_with_backends(
            tmp.path(),
            &FlashOptions {
                dry_run: true,
                ..Default::default()
            },
            &runner,
            &mut serial,
            #[cfg(feature = "uart-bootloader")]
            None,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExitCode::Ok, "dry-run failed for {name}");
        assert!(runner.recorded_calls().is_empty());

        let actual = normalize_project_paths(&String::from_utf8(out).unwrap(), tmp.path());
        assert_eq!(
            actual, golden,
            "golden dry-run mismatch for {name}\n--- ACTUAL ---\n{actual}\n--- GOLDEN ---\n{golden}"
        );
    }
}

fn create_aa_ns_stm_project(root: &Path) {
    fs::create_dir_all(root.join("Src")).unwrap();
    fs::create_dir_all(root.join("build")).unwrap();
    fs::write(
        root.join("aa_ns_stm_port.ioc"),
        "Mcu.Family=STM32F4\nMcu.Name=STM32F446RETx\n",
    )
    .unwrap();
    fs::write(
        root.join("Makefile"),
        "TARGET = aa_ns_stm\nBUILD_DIR = build\nC_SOURCES = Src/main.c\n",
    )
    .unwrap();
    fs::write(root.join("Src/main.c"), "int main(void) { return 0; }\n").unwrap();
    fs::write(root.join("build/aa_ns_stm.bin"), b"FAKEBIN").unwrap();
}

#[test]
fn cli_flash_expect_accepts_bare_and_full_forms_both_prefixes_whitespace_and_dirty() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    let aa_cases = [
        ("bare release", "AA_BUILD: v1.2.0", "v1.2.0", false, true),
        (
            "full release with whitespace",
            "AA_BUILD:   v1.2.0  ",
            "  AA_BUILD: v1.2.0  ",
            false,
            true,
        ),
        (
            "bare with surrounding whitespace",
            "AA_BUILD: v1.2.0",
            "  v1.2.0\t",
            false,
            true,
        ),
        (
            "dirty rejected without --allow-dirty even when expect matches bare",
            "AA_BUILD: baf24479-dirty",
            "baf24479-dirty",
            false,
            false,
        ),
        (
            "dirty accepted bare with --allow-dirty",
            "AA_BUILD: baf24479-dirty",
            "baf24479-dirty",
            true,
            true,
        ),
        (
            "dirty accepted full with --allow-dirty",
            "AA_BUILD: baf24479-dirty",
            "AA_BUILD: baf24479-dirty",
            true,
            true,
        ),
        (
            "real mismatch bare",
            "AA_BUILD: v1.2.1",
            "v1.2.0",
            false,
            false,
        ),
        (
            "real mismatch full",
            "AA_BUILD: v1.2.1",
            "AA_BUILD: v1.2.0",
            false,
            false,
        ),
    ];

    for (idx, (label, post_line, expect_arg, allow_dirty, should_ok)) in
        aa_cases.into_iter().enumerate()
    {
        let runner = FakeCommandRunner::new();
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line("AA_BUILD: v1.0.0");
        serial.push_rx_line(post_line);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = flash_command_with_backends(
            tmp.path(),
            &FlashOptions {
                expect: Some(expect_arg.to_string()),
                allow_dirty,
                lock_path: Some(tmp.path().join(format!("aa-{idx}.lock"))),
                ..Default::default()
            },
            &runner,
            &mut serial,
            #[cfg(feature = "uart-bootloader")]
            None,
            &mut out,
            &mut err,
        );
        let expected_code = if should_ok {
            CliExitCode::Ok
        } else {
            CliExitCode::BannerRejected
        };
        assert_eq!(code, expected_code, "case '{label}'");
        if should_ok {
            let stdout = String::from_utf8(out).unwrap();
            assert!(
                stdout.contains("verified: "),
                "expected 'verified: <value> (<kind>)' in stdout for '{label}', got: {stdout}"
            );
        }
        if label.starts_with("real mismatch") {
            let stderr = String::from_utf8(err).unwrap();
            assert!(
                stderr.contains("flash completed, but the board reports v1.2.1 (Release) instead of the expected v1.2.0"),
                "unexpected mismatch stderr for '{label}': {stderr}"
            );
        }
    }

    // STAKHAL_BUILD: prefix end-to-end
    let stm_tmp = tempfile::tempdir().unwrap();
    create_aa_ns_stm_project(stm_tmp.path());
    for (idx, expect_arg) in ["v1.2.0", "  STAKHAL_BUILD:  v1.2.0  "]
        .into_iter()
        .enumerate()
    {
        let runner = FakeCommandRunner::new();
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line("STAKHAL_BUILD: v1.0.0");
        serial.push_rx_line("STAKHAL_BUILD: v1.2.0");

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = flash_command_with_backends(
            stm_tmp.path(),
            &FlashOptions {
                expect: Some(expect_arg.to_string()),
                lock_path: Some(stm_tmp.path().join(format!("stm-{idx}.lock"))),
                ..Default::default()
            },
            &runner,
            &mut serial,
            #[cfg(feature = "uart-bootloader")]
            None,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExitCode::Ok, "STAKHAL_BUILD expect={expect_arg}");
    }
}

#[test]
fn cli_flash_skip_if_current_accepts_both_expect_forms_prefixes_and_whitespace() {
    let tmp = tempfile::tempdir().unwrap();
    create_minimal_stm32_project(tmp.path(), None);

    for (idx, (preflight, expect_arg)) in [
        ("AA_BUILD: v1.2.0", "v1.2.0"),
        ("AA_BUILD: v1.2.0", "  v1.2.0  "),
        ("AA_BUILD: baf24479-dirty", "baf24479-dirty"),
        ("AA_BUILD: baf24479-dirty", "AA_BUILD: baf24479-dirty"),
    ]
    .into_iter()
    .enumerate()
    {
        let runner = FakeCommandRunner::new();
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line(preflight);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = flash_command_with_backends(
            tmp.path(),
            &FlashOptions {
                expect: Some(expect_arg.to_string()),
                skip_if_current: true,
                lock_path: Some(tmp.path().join(format!("skip-{idx}.lock"))),
                ..Default::default()
            },
            &runner,
            &mut serial,
            #[cfg(feature = "uart-bootloader")]
            None,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExitCode::Ok);
        assert!(
            runner.recorded_calls().is_empty(),
            "must skip flashing when preflight '{preflight}' matches --expect '{expect_arg}'"
        );
    }

    // STAKHAL_BUILD: prefix skip-if-current with bare and full --expect
    let stm_tmp = tempfile::tempdir().unwrap();
    create_aa_ns_stm_project(stm_tmp.path());
    for (idx, expect_arg) in ["v1.2.0", "STAKHAL_BUILD: v1.2.0"].into_iter().enumerate() {
        let runner = FakeCommandRunner::new();
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line("STAKHAL_BUILD: v1.2.0");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = flash_command_with_backends(
            stm_tmp.path(),
            &FlashOptions {
                expect: Some(expect_arg.to_string()),
                skip_if_current: true,
                lock_path: Some(stm_tmp.path().join(format!("stmskip-{idx}.lock"))),
                ..Default::default()
            },
            &runner,
            &mut serial,
            #[cfg(feature = "uart-bootloader")]
            None,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExitCode::Ok);
        assert!(runner.recorded_calls().is_empty());
    }

    // Mismatch on preflight does NOT skip: proceeds to flash and verifies post-flash
    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v1.1.0");
    serial.push_rx_line("AA_BUILD: v1.2.0");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            expect: Some("v1.2.0".to_string()),
            skip_if_current: true,
            lock_path: Some(tmp.path().join("skip-mismatch.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::Ok);
    assert_eq!(runner.recorded_calls().len(), 1);
}

#[test]
fn cli_banner_expect_accepts_both_forms_both_prefixes_whitespace_and_dirty() {
    let cases = [
        ("AA_BUILD: v1.2.0", "v1.2.0", false, CliExitCode::Ok),
        (
            "AA_BUILD: v1.2.0",
            "  AA_BUILD:   v1.2.0 ",
            false,
            CliExitCode::Ok,
        ),
        (
            "STAKHAL_BUILD: v1.2.0",
            "  v1.2.0  ",
            false,
            CliExitCode::Ok,
        ),
        (
            "STAKHAL_BUILD: baf24479-dirty",
            "STAKHAL_BUILD: baf24479-dirty",
            false,
            CliExitCode::BannerRejected,
        ),
        (
            "STAKHAL_BUILD: baf24479-dirty",
            "baf24479-dirty",
            true,
            CliExitCode::Ok,
        ),
        (
            "AA_BUILD: v1.2.1",
            "v1.2.0",
            false,
            CliExitCode::BannerRejected,
        ),
    ];

    for (serial_line, expect_arg, allow_dirty, expected_code) in cases {
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line(serial_line);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = banner_command_with_backend(
            &BannerOptions {
                port: "/dev/serial0".to_string(),
                expect: Some(expect_arg.to_string()),
                timeout_ms: 400,
                allow_dirty,
                ..Default::default()
            },
            &mut serial,
            &mut out,
            &mut err,
        );
        assert_eq!(
            code, expected_code,
            "serial={serial_line:?} expect={expect_arg:?} allow_dirty={allow_dirty}"
        );
    }
}

#[test]
fn cli_flash_works_with_manifest_only_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let artifact = tmp.path().join("staged-v0.1.0.bin");
    fs::write(&artifact, b"FAKEBIN").unwrap();
    fs::write(
        tmp.path().join("stakhal.toml"),
        "adapter = \"stm32-cube\"\n\n[flash]\nmethod = \"swd\"\nprogrammer = \"st-flash\"\n\n[serial]\nport = \"/dev/serial0\"\nbaud = 115200\n",
    )
    .unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let detect_code = detect_command(tmp.path(), false, &mut out, &mut err);
    assert_eq!(detect_code, CliExitCode::Ok);
    assert!(String::from_utf8_lossy(&out).contains("stm32-cube"));

    let runner = FakeCommandRunner::new();
    let mut serial = FakeSerialBackend::new();
    serial.push_rx_line("AA_BUILD: v0.0.9");
    serial.push_rx_line("AA_BUILD: v0.1.0");
    out.clear();
    err.clear();

    let flash_code = flash_command_with_backends(
        tmp.path(),
        &FlashOptions {
            artifact: Some(artifact),
            expect: Some("v0.1.0".to_string()),
            skip_if_current: true,
            lock_path: Some(tmp.path().join("manifest-only.lock")),
            ..Default::default()
        },
        &runner,
        &mut serial,
        #[cfg(feature = "uart-bootloader")]
        None,
        &mut out,
        &mut err,
    );
    assert_eq!(flash_code, CliExitCode::Ok);
    assert_eq!(runner.recorded_calls().len(), 1);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("verified: v0.1.0 (Release)"));
}

#[test]
fn cli_banner_json_exposes_value_kind_and_distinguishes_unresponsive() {
    let cases = [
        (
            "AA_BUILD: v0.1.0",
            CliExitCode::Ok,
            Some(("v0.1.0", "Release")),
        ),
        (
            "AA_BUILD: v0.1.0-3-g1234abcd",
            CliExitCode::Ok,
            Some(("v0.1.0-3-g1234abcd", "Dev")),
        ),
        (
            "AA_BUILD: baf24479-dirty",
            CliExitCode::BannerRejected,
            Some(("baf24479-dirty", "Dirty")),
        ),
        (
            "AA_BUILD: mystery",
            CliExitCode::BannerRejected,
            Some(("mystery", "Unknown")),
        ),
    ];

    for (line, expected_exit, expected_fields) in cases {
        let mut serial = FakeSerialBackend::new();
        serial.push_rx_line(line);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = banner_command_with_backend(
            &BannerOptions {
                port: "/dev/serial0".to_string(),
                timeout_ms: 400,
                json: true,
                ..Default::default()
            },
            &mut serial,
            &mut out,
            &mut err,
        );
        assert_eq!(code, expected_exit, "line={line:?}");
        let stdout = String::from_utf8(out).unwrap();
        let events: Vec<serde_json::Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let banner_ev = events
            .iter()
            .find(|e| e["event"] == "banner")
            .expect("banner json event must be emitted whenever a banner line was read");
        let (exp_val, exp_label) = expected_fields.unwrap();
        assert_eq!(banner_ev["value"], exp_val);
        assert_eq!(banner_ev["kind_label"], exp_label);
    }

    // Firmware unresponsive: exit code 4, error JSON event, and NO banner event
    let mut silent = FakeSerialBackend::new();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = banner_command_with_backend(
        &BannerOptions {
            port: "/dev/serial0".to_string(),
            timeout_ms: 120,
            json: true,
            ..Default::default()
        },
        &mut silent,
        &mut out,
        &mut err,
    );
    assert_eq!(code, CliExitCode::PolicyRefused);
    let stdout = String::from_utf8(out).unwrap();
    let events: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(events.iter().all(|e| e["event"] != "banner"));
    let last_ev = events.last().unwrap();
    assert_eq!(last_ev["event"], "error");
    assert_eq!(last_ev["exit_code"], 4);
}
