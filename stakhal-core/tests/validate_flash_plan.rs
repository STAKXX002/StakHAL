use stakhal_core::adapter::{
    validate_flash_plan, CommandSpec, FlashPlan, GpioAction, LogicalLine, Parity, PlanError, Step,
};
use std::path::PathBuf;

fn sample_swd_plan() -> FlashPlan {
    FlashPlan {
        steps: vec![Step::Command(CommandSpec::new(
            "st-flash",
            vec![
                "--reset".into(),
                "write".into(),
                "build/fw.bin".into(),
                "0x08000000".into(),
            ],
            PathBuf::from("/tmp/proj"),
        ))],
        cleanup: Vec::new(),
        ..Default::default()
    }
}

fn sample_uart_plan() -> FlashPlan {
    FlashPlan {
        steps: vec![
            Step::Gpio {
                line: LogicalLine::Boot0,
                action: GpioAction::DriveHigh,
            },
            Step::Gpio {
                line: LogicalLine::Nrst,
                action: GpioAction::DriveLow,
            },
            Step::Delay { ms: 50 },
            Step::Gpio {
                line: LogicalLine::Nrst,
                action: GpioAction::ReleaseInput,
            },
            Step::SerialConfig {
                baud: 115200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            },
            Step::ExpectSerial {
                pattern: r"(AA_BUILD|STAKHAL_BUILD):\s+\S+".to_string(),
                timeout_ms: 5000,
            },
        ],
        cleanup: vec![
            Step::Gpio {
                line: LogicalLine::Boot0,
                action: GpioAction::DriveLow,
            },
            Step::Gpio {
                line: LogicalLine::Nrst,
                action: GpioAction::ReleaseInput,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn valid_plans_pass() {
    assert_eq!(validate_flash_plan(&sample_swd_plan()), Ok(()));
    assert_eq!(validate_flash_plan(&sample_uart_plan()), Ok(()));
}

#[test]
fn empty_steps_fails() {
    let plan = FlashPlan {
        steps: Vec::new(),
        cleanup: Vec::new(),
        ..Default::default()
    };
    assert_eq!(validate_flash_plan(&plan), Err(PlanError::EmptySteps));
}

#[test]
fn boot0_high_without_cleanup_low_fails() {
    let mut plan = sample_uart_plan();
    plan.cleanup.clear();
    assert_eq!(
        validate_flash_plan(&plan),
        Err(PlanError::Boot0HighWithoutCleanupLow)
    );

    // Cleanup releasing Boot0 to input without driving low is also insufficient
    plan.cleanup = vec![Step::Gpio {
        line: LogicalLine::Boot0,
        action: GpioAction::ReleaseInput,
    }];
    assert_eq!(
        validate_flash_plan(&plan),
        Err(PlanError::Boot0HighWithoutCleanupLow)
    );
}

#[test]
fn nrst_drive_high_forbidden_in_steps_and_cleanup() {
    let mut plan = sample_uart_plan();
    plan.steps[1] = Step::Gpio {
        line: LogicalLine::Nrst,
        action: GpioAction::DriveHigh,
    };
    assert_eq!(
        validate_flash_plan(&plan),
        Err(PlanError::NrstDrivenHigh { in_cleanup: false })
    );

    let mut plan_cleanup = sample_uart_plan();
    plan_cleanup.cleanup[1] = Step::Gpio {
        line: LogicalLine::Nrst,
        action: GpioAction::DriveHigh,
    };
    assert_eq!(
        validate_flash_plan(&plan_cleanup),
        Err(PlanError::NrstDrivenHigh { in_cleanup: true })
    );
}

#[test]
fn expect_serial_zero_timeout_and_invalid_regex_fail() {
    let mut zero = sample_uart_plan();
    zero.steps.pop();
    zero.steps.push(Step::ExpectSerial {
        pattern: "AA_BUILD: .*".to_string(),
        timeout_ms: 0,
    });
    assert_eq!(
        validate_flash_plan(&zero),
        Err(PlanError::ZeroTimeout {
            pattern: "AA_BUILD: .*".to_string(),
        })
    );

    for bad in ["[unclosed", "(unclosed", "*leading", "a{3,1}", ""] {
        let mut bad_plan = sample_uart_plan();
        bad_plan.steps.pop();
        bad_plan.steps.push(Step::ExpectSerial {
            pattern: bad.to_string(),
            timeout_ms: 1000,
        });
        assert!(
            matches!(
                validate_flash_plan(&bad_plan),
                Err(PlanError::InvalidRegex { .. })
            ),
            "expected regex '{bad}' to be rejected"
        );
    }
}

#[test]
fn poll_command_allowlist_and_timeouts_enforced() {
    let mut plan = sample_swd_plan();
    plan.steps.insert(
        0,
        Step::PollCommand {
            send: "BUILD".to_string(),
            expect_prefix: "AA_BUILD:".to_string(),
            timeout_ms: 2000,
            interval_ms: 300,
        },
    );
    assert_eq!(validate_flash_plan(&plan), Ok(()));

    // Disallowed command rejected
    let mut disallowed = sample_swd_plan();
    disallowed.steps.insert(
        0,
        Step::PollCommand {
            send: "OPEN".to_string(),
            expect_prefix: "OK".to_string(),
            timeout_ms: 2000,
            interval_ms: 300,
        },
    );
    assert_eq!(
        validate_flash_plan(&disallowed),
        Err(PlanError::CommandNotAllowed {
            command: "OPEN".to_string()
        })
    );

    // Zero timeout_ms rejected
    let mut zero_timeout = sample_swd_plan();
    zero_timeout.steps.insert(
        0,
        Step::PollCommand {
            send: "BUILD".to_string(),
            expect_prefix: "AA_BUILD:".to_string(),
            timeout_ms: 0,
            interval_ms: 300,
        },
    );
    assert_eq!(
        validate_flash_plan(&zero_timeout),
        Err(PlanError::ZeroPollTimeout {
            command: "BUILD".to_string()
        })
    );

    // Zero interval_ms rejected
    let mut zero_interval = sample_swd_plan();
    zero_interval.steps.insert(
        0,
        Step::PollCommand {
            send: "BUILD".to_string(),
            expect_prefix: "AA_BUILD:".to_string(),
            timeout_ms: 2000,
            interval_ms: 0,
        },
    );
    assert_eq!(
        validate_flash_plan(&zero_interval),
        Err(PlanError::ZeroPollInterval {
            command: "BUILD".to_string()
        })
    );
}

#[test]
fn serial_using_command_requires_serial_release() {
    let stm32flash_cmd = CommandSpec::new(
        "stm32flash",
        vec![
            "-b".into(),
            "115200".into(),
            "-w".into(),
            "fw.bin".into(),
            "-v".into(),
            "/dev/serial0".into(),
        ],
        PathBuf::from("/tmp/proj"),
    );

    let bare_cmd = FlashPlan {
        steps: vec![Step::Command(stm32flash_cmd.clone())],
        cleanup: Vec::new(),
        ..Default::default()
    };
    assert_eq!(
        validate_flash_plan(&bare_cmd),
        Err(PlanError::SerialNotReleasedBeforeCommand {
            program: "stm32flash".to_string()
        })
    );

    let without_release = FlashPlan {
        steps: vec![
            Step::SerialConfig {
                baud: 115200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            },
            Step::Command(stm32flash_cmd.clone()),
        ],
        cleanup: Vec::new(),
        ..Default::default()
    };
    assert_eq!(
        validate_flash_plan(&without_release),
        Err(PlanError::SerialNotReleasedBeforeCommand {
            program: "stm32flash".to_string()
        })
    );

    let with_release = FlashPlan {
        steps: vec![
            Step::SerialConfig {
                baud: 115200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            },
            Step::SerialRelease,
            Step::Command(stm32flash_cmd),
        ],
        cleanup: Vec::new(),
        ..Default::default()
    };
    assert_eq!(validate_flash_plan(&with_release), Ok(()));
}
