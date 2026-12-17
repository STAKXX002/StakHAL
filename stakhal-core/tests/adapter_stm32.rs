use serde::Deserialize;
use stakhal_core::adapter::{
    validate_flash_plan, AdapterProfile, Confidence, GpioAction, LogicalLine, Parity,
    ProjectAdapter, Step, Stm32CubeAdapter, SwdGpioConfig,
};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
struct GoldenCmd {
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GoldenStm32Commands {
    makefile_build: GoldenCmd,
    cmake_preset_configure: GoldenCmd,
    cmake_preset_build: GoldenCmd,
    cmake_plain_configure: GoldenCmd,
    cmake_plain_build: GoldenCmd,
    ninja_build: GoldenCmd,
    swd_flash_default: GoldenCmd,
    swd_flash_with_serial: GoldenCmd,
    openocd_stlink_flash: GoldenCmd,
    openocd_gpio_flash: GoldenCmd,
}

fn load_golden() -> GoldenStm32Commands {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden_stm32_commands.json");
    let raw = fs::read_to_string(&path).expect("failed to read golden_stm32_commands.json");
    serde_json::from_str(&raw).expect("failed to parse golden_stm32_commands.json")
}

fn render_args(args: &[String], dir: &Path, artifact: Option<&Path>, jobs: usize) -> Vec<String> {
    let dir_str = dir.display().to_string();
    args.iter()
        .map(|arg| {
            let mut s = arg
                .replace("-j{JOBS}", &format!("-j{jobs}"))
                .replace("{PROJECT_DIR}", &dir_str);
            if let Some(art) = artifact {
                s = s.replace("{ARTIFACT}", &art.display().to_string());
            }
            s
        })
        .collect()
}

fn temp_dir(label: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("stakhal_core_stm32_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn detect_aa_ns_stm32_legacy_and_non_stm32() {
    let adapter = Stm32CubeAdapter;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    let stm32_res = adapter
        .detect(&fixtures.join("aa_ns_stm32"))
        .expect("aa_ns_stm32 must detect");
    assert_eq!(stm32_res.adapter_id, Stm32CubeAdapter::ID);
    assert_eq!(stm32_res.confidence, Confidence::Certain);
    assert_eq!(stm32_res.target_hint.as_deref(), Some("AA_NS_STM32"));
    assert!(stm32_res.evidence.iter().any(|e| e == "AA_STM.ioc"));

    let legacy_res = adapter
        .detect(&fixtures.join("aa_ns_stm_port"))
        .expect("aa_ns_stm_port must detect");
    assert_eq!(legacy_res.adapter_id, Stm32CubeAdapter::ID);
    assert_eq!(legacy_res.confidence, Confidence::Certain);
    assert_eq!(legacy_res.target_hint.as_deref(), Some("AA_NS_STM"));

    let empty = temp_dir("non_stm32");
    fs::write(empty.join("README.md"), "# Generic Rust workspace\n").unwrap();
    assert!(adapter.detect(&empty).is_none());
    let _ = fs::remove_dir_all(&empty);
}

#[test]
fn load_hardware_model_wraps_ioc_and_source_ir() {
    let adapter = Stm32CubeAdapter;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aa_ns_stm32");
    let model = adapter
        .load_hardware_model(&fixture)
        .expect("should load aa_ns_stm32 model");
    assert_eq!(model.adapter_id, Stm32CubeAdapter::ID);
    assert_eq!(model.project.pins.len(), 35);
    assert!(model.ioc_path.is_some());
    assert!(model.main_c_path.is_some());
}

#[test]
fn swd_build_and_flash_plans_equal_captured_golden_commands() {
    let adapter = Stm32CubeAdapter;
    let golden = load_golden();
    let jobs = 4;
    let profile = AdapterProfile {
        jobs: Some(jobs),
        ..Default::default()
    };

    // Makefile
    let make_dir = temp_dir("make");
    fs::write(
        make_dir.join("Makefile"),
        "TARGET = MyApp\nBUILD_DIR = build\n",
    )
    .unwrap();
    let make_plan = adapter.build_plan(&make_dir, &profile);
    assert!(make_plan.configure_commands.is_empty());
    assert_eq!(make_plan.commands.len(), 1);
    assert_eq!(make_plan.commands[0].program, golden.makefile_build.program);
    assert_eq!(
        make_plan.commands[0].args,
        render_args(&golden.makefile_build.args, &make_dir, None, jobs)
    );
    assert_eq!(
        make_plan.commands[0].cwd.display().to_string(),
        golden
            .makefile_build
            .cwd
            .as_ref()
            .unwrap()
            .replace("{PROJECT_DIR}", &make_dir.display().to_string())
    );
    let _ = fs::remove_dir_all(&make_dir);

    // CMake Preset
    let preset_dir = temp_dir("cmake_preset");
    fs::write(preset_dir.join("CMakeLists.txt"), "project(AA_NS_STM)\n").unwrap();
    fs::write(preset_dir.join("CMakePresets.json"), "{}\n").unwrap();
    let preset_plan = adapter.build_plan(&preset_dir, &profile);
    assert_eq!(preset_plan.configure_commands.len(), 1);
    assert_eq!(
        preset_plan.configure_commands[0].program,
        golden.cmake_preset_configure.program
    );
    assert_eq!(
        preset_plan.configure_commands[0].args,
        render_args(&golden.cmake_preset_configure.args, &preset_dir, None, jobs)
    );
    assert_eq!(preset_plan.commands.len(), 1);
    assert_eq!(
        preset_plan.commands[0].program,
        golden.cmake_preset_build.program
    );
    assert_eq!(
        preset_plan.commands[0].args,
        render_args(&golden.cmake_preset_build.args, &preset_dir, None, jobs)
    );
    let _ = fs::remove_dir_all(&preset_dir);

    // CMake Plain
    let plain_dir = temp_dir("cmake_plain");
    fs::write(plain_dir.join("CMakeLists.txt"), "project(AA_STM)\n").unwrap();
    let plain_plan = adapter.build_plan(&plain_dir, &profile);
    assert_eq!(plain_plan.configure_commands.len(), 1);
    assert_eq!(
        plain_plan.configure_commands[0].program,
        golden.cmake_plain_configure.program
    );
    assert_eq!(
        plain_plan.configure_commands[0].args,
        render_args(&golden.cmake_plain_configure.args, &plain_dir, None, jobs)
    );
    assert_eq!(plain_plan.commands.len(), 1);
    assert_eq!(
        plain_plan.commands[0].program,
        golden.cmake_plain_build.program
    );
    assert_eq!(
        plain_plan.commands[0].args,
        render_args(&golden.cmake_plain_build.args, &plain_dir, None, jobs)
    );
    let _ = fs::remove_dir_all(&plain_dir);

    // Ninja
    let ninja_dir = temp_dir("ninja");
    fs::create_dir_all(ninja_dir.join("build")).unwrap();
    fs::write(ninja_dir.join("build").join("build.ninja"), "# ninja\n").unwrap();
    let ninja_plan = adapter.build_plan(&ninja_dir, &profile);
    assert!(ninja_plan.configure_commands.is_empty());
    assert_eq!(ninja_plan.commands.len(), 1);
    assert_eq!(ninja_plan.commands[0].program, golden.ninja_build.program);
    assert_eq!(
        ninja_plan.commands[0].args,
        render_args(&golden.ninja_build.args, &ninja_dir, None, jobs)
    );
    let _ = fs::remove_dir_all(&ninja_dir);

    fn assert_swd_plan_envelope(
        plan: &stakhal_core::adapter::FlashPlan,
    ) -> &stakhal_core::adapter::CommandSpec {
        assert!(plan.cleanup.is_empty());
        assert_eq!(plan.steps.len(), 7);
        assert_eq!(
            plan.steps[0],
            Step::SerialConfig {
                baud: 115_200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            }
        );
        assert_eq!(
            plan.steps[1],
            Step::PollCommand {
                send: "BUILD".to_string(),
                expect_prefix: "AA_BUILD:".to_string(),
                timeout_ms: 2000,
                interval_ms: 300,
            }
        );
        assert_eq!(
            plan.steps[2],
            Step::SerialSend {
                text: "STOP".to_string(),
            }
        );
        assert_eq!(plan.steps[3], Step::SerialRelease);
        assert_eq!(
            plan.steps[5],
            Step::SerialConfig {
                baud: 115_200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            }
        );
        assert_eq!(
            plan.steps[6],
            Step::PollCommand {
                send: "BUILD".to_string(),
                expect_prefix: "AA_BUILD:".to_string(),
                timeout_ms: 5000,
                interval_ms: 300,
            }
        );
        match &plan.steps[4] {
            Step::Command(cmd) => cmd,
            other => panic!("expected Command step at index 4, got {:?}", other),
        }
    }

    // SWD flash default & with serial
    let artifact = PathBuf::from("/tmp/firmware.bin");
    let proj_dir = PathBuf::from("/tmp/proj");
    let swd_default = adapter.flash_plan(&proj_dir, &profile, &artifact);
    validate_flash_plan(&swd_default).expect("swd default plan must validate");
    let cmd = assert_swd_plan_envelope(&swd_default);
    assert_eq!(cmd.program, golden.swd_flash_default.program);
    assert_eq!(
        cmd.args,
        render_args(
            &golden.swd_flash_default.args,
            &proj_dir,
            Some(&artifact),
            jobs
        )
    );
    assert_eq!(cmd.timeout_s, Some(60));

    let serial_profile = AdapterProfile {
        probe_serial: Some("003800333433510937363934".to_string()),
        ..profile.clone()
    };
    let swd_serial = adapter.flash_plan(&proj_dir, &serial_profile, &artifact);
    validate_flash_plan(&swd_serial).expect("swd serial plan must validate");
    let cmd = assert_swd_plan_envelope(&swd_serial);
    assert_eq!(cmd.program, golden.swd_flash_with_serial.program);
    assert_eq!(
        cmd.args,
        render_args(
            &golden.swd_flash_with_serial.args,
            &proj_dir,
            Some(&artifact),
            jobs
        )
    );
    assert_eq!(cmd.timeout_s, Some(60));

    // openocd-stlink
    let stlink_profile = AdapterProfile {
        flash_programmer: Some("openocd-stlink".to_string()),
        ..profile.clone()
    };
    let openocd_stlink = adapter.flash_plan(&proj_dir, &stlink_profile, &artifact);
    validate_flash_plan(&openocd_stlink).expect("openocd-stlink plan must validate");
    let cmd = assert_swd_plan_envelope(&openocd_stlink);
    assert_eq!(cmd.program, golden.openocd_stlink_flash.program);
    assert_eq!(
        cmd.args,
        render_args(
            &golden.openocd_stlink_flash.args,
            &proj_dir,
            Some(&artifact),
            jobs
        )
    );
    assert_eq!(cmd.timeout_s, Some(60));

    // openocd-gpio
    let gpio_profile = AdapterProfile {
        flash_programmer: Some("openocd-gpio".to_string()),
        swd_gpio: Some(SwdGpioConfig {
            chip: 0,
            swclk: 25,
            swdio: 24,
            srst: 18,
        }),
        ..profile
    };
    let openocd_gpio = adapter.flash_plan(&proj_dir, &gpio_profile, &artifact);
    validate_flash_plan(&openocd_gpio).expect("openocd-gpio plan must validate");
    let cmd = assert_swd_plan_envelope(&openocd_gpio);
    assert_eq!(cmd.program, golden.openocd_gpio_flash.program);
    assert_eq!(
        cmd.args,
        render_args(
            &golden.openocd_gpio_flash.args,
            &proj_dir,
            Some(&artifact),
            jobs
        )
    );
    assert_eq!(cmd.timeout_s, Some(180));
    assert!(
        !cmd.args.iter().any(|a| a.contains("adapter speed")),
        "linuxgpiod ignores adapter speed and must not pass it"
    );
    assert!(
        !cmd.args.iter().any(|a| a.contains("-open-drain")),
        "srst must not pass -open-drain flag"
    );
}

#[test]
fn uart_bootloader_flash_plan_validates_and_matches_sequence() {
    let adapter = Stm32CubeAdapter;
    let proj_dir = PathBuf::from("/tmp/stm32_proj");
    let artifact = PathBuf::from("/tmp/stm32_proj/build/Debug/AA_STM.bin");
    let profile = AdapterProfile {
        flash_method: Some("uart-bootloader".to_string()),
        serial_port: Some("/dev/ttyAMA0".to_string()),
        serial_baud: Some(230_400),
        banner_timeout_ms: Some(8_000),
        ..Default::default()
    };

    let plan = adapter.flash_plan(&proj_dir, &profile, &artifact);
    validate_flash_plan(&plan).expect("uart-bootloader plan must pass validate_flash_plan");

    assert_eq!(plan.steps.len(), 16);
    assert_eq!(
        plan.steps[0],
        Step::SerialConfig {
            baud: 115_200,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1,
        }
    );
    assert_eq!(
        plan.steps[1],
        Step::PollCommand {
            send: "BUILD".to_string(),
            expect_prefix: "AA_BUILD:".to_string(),
            timeout_ms: 2000,
            interval_ms: 300,
        }
    );
    assert_eq!(
        plan.steps[2],
        Step::SerialSend {
            text: "STOP".to_string(),
        }
    );
    assert_eq!(plan.steps[3], Step::SerialRelease);
    assert_eq!(
        plan.steps[4],
        Step::Gpio {
            line: LogicalLine::Boot0,
            action: GpioAction::DriveHigh,
        }
    );
    assert_eq!(
        plan.steps[5],
        Step::Gpio {
            line: LogicalLine::Nrst,
            action: GpioAction::DriveLow,
        }
    );
    assert_eq!(plan.steps[6], Step::Delay { ms: 100 });
    assert_eq!(
        plan.steps[7],
        Step::Gpio {
            line: LogicalLine::Nrst,
            action: GpioAction::ReleaseInput,
        }
    );
    assert_eq!(plan.steps[8], Step::Delay { ms: 500 });

    match &plan.steps[9] {
        Step::Command(cmd) => {
            assert_eq!(cmd.program, "stm32flash");
            assert!(
                !cmd.args.iter().any(|a| a == "-i"),
                "stm32flash must NOT use fragile sysfs -i GPIO option"
            );
            assert_eq!(
                cmd.args,
                vec![
                    "-b",
                    "230400",
                    "-w",
                    "/tmp/stm32_proj/build/Debug/AA_STM.bin",
                    "-v",
                    "/dev/ttyAMA0",
                ]
            );
            assert_eq!(cmd.timeout_s, Some(60));
        }
        other => panic!("expected stm32flash Command step, got {:?}", other),
    }

    assert_eq!(
        plan.steps[10],
        Step::Gpio {
            line: LogicalLine::Boot0,
            action: GpioAction::DriveLow,
        }
    );
    assert_eq!(
        plan.steps[11],
        Step::Gpio {
            line: LogicalLine::Nrst,
            action: GpioAction::DriveLow,
        }
    );
    assert_eq!(plan.steps[12], Step::Delay { ms: 100 });
    assert_eq!(
        plan.steps[13],
        Step::Gpio {
            line: LogicalLine::Nrst,
            action: GpioAction::ReleaseInput,
        }
    );
    assert_eq!(
        plan.steps[14],
        Step::SerialConfig {
            baud: 115_200,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1,
        }
    );
    assert_eq!(
        plan.steps[15],
        Step::PollCommand {
            send: "BUILD".to_string(),
            expect_prefix: "AA_BUILD:".to_string(),
            timeout_ms: 8_000,
            interval_ms: 300,
        }
    );

    assert_eq!(
        plan.cleanup,
        vec![
            Step::Gpio {
                line: LogicalLine::Boot0,
                action: GpioAction::DriveLow,
            },
            Step::Gpio {
                line: LogicalLine::Nrst,
                action: GpioAction::ReleaseInput,
            },
        ]
    );
}
