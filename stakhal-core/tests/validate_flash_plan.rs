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
