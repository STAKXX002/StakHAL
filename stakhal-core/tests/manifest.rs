use stakhal_core::adapter::{
    load_manifest_from_dir, parse_manifest_str, resolve_adapter_with_manifest,
    resolve_effective_plans, resolve_gitignore_entries, resolve_header_path, validate_flash_plan,
    AdapterProfile, AdapterRegistry, ManifestValidationError, ProjectAdapter, Stm32CubeAdapter,
};
use std::fs;
use std::path::{Path, PathBuf};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stakhal_manifest_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn valid_manifest_loads_and_validates() {
    let dir = temp_dir("valid");
    let toml_src = r#"
adapter = "stm32-cube"
header_path = "Core/Inc/custom_build_info.h"
extra_gitignore = ["build/", "*.bin"]

[build]
artifact_glob = "build/Debug/*.bin"

[[build.commands]]
program = "cmake"
args = ["--build", "build/Debug"]

[flash]
method = "uart-bootloader"

[serial]
port = "/dev/ttyAMA0"
baud = 115200

[gpio]
chip = "/dev/gpiochip0"
boot0 = 17
nrst = 27
motor_power = 22

[banner]
prefix = "AA_BUILD:"
regex = "(AA_BUILD|STAKHAL_BUILD):\\s+\\S+"
timeout_ms = 6000
"#;
    fs::write(dir.join("stakhal.toml"), toml_src).unwrap();

    let parsed = load_manifest_from_dir(&dir)
        .expect("parse should succeed")
        .expect("manifest must be present");
    assert!(parsed.warnings.is_empty());
    parsed
        .manifest
        .validate()
        .expect("valid manifest must validate cleanly");
    assert_eq!(parsed.manifest.gpio.boot0, Some(17));
    assert_eq!(parsed.manifest.gpio.nrst, Some(27));
    assert_eq!(parsed.manifest.gpio.motor_power, Some(22));
    assert_eq!(
        parsed.manifest.extra_gitignore,
        vec!["build/".to_string(), "*.bin".to_string()]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unknown_extra_keys_emit_warnings_without_failing() {
    let parsed = parse_manifest_str(
        r#"
adapter = "stm32-cube"
custom_top_note = "ignored cleanly"

[serial]
port = "/dev/ttyUSB0"
parity_note = "ignored too"
"#,
    )
    .expect("unknown keys must not fail TOML parsing");

    parsed
        .manifest
        .validate()
        .expect("unknown keys must not fail validation");
    assert_eq!(parsed.warnings.len(), 2);
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.contains("custom_top_note")));
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.contains("serial.parity_note")));
}

#[test]
fn typed_validation_errors_catch_all_invalid_configs() {
    // Empty program
    let empty_prog = parse_manifest_str(
        r#"
[[build.commands]]
program = "   "
"#,
    )
    .unwrap();
    assert!(matches!(
        empty_prog.manifest.validate(),
        Err(ManifestValidationError::EmptyProgram { ref field })
            if field == "build.commands[0].program"
    ));

    // Nonexistent absolute paths (program, cwd, header_path, artifact_glob)
    let bad_abs_prog = parse_manifest_str(
        r#"
[[flash.commands]]
program = "/nonexistent/stakhal_missing_tool_xyz"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_abs_prog.manifest.validate(),
        Err(ManifestValidationError::NonexistentAbsolutePath { ref field, .. })
            if field == "flash.commands[0].program"
    ));

    let bad_cwd = parse_manifest_str(
        r#"
[[build.commands]]
program = "make"
cwd = "/nonexistent/stakhal_missing_cwd_xyz"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_cwd.manifest.validate(),
        Err(ManifestValidationError::NonexistentAbsolutePath { ref field, .. })
            if field == "build.commands[0].cwd"
    ));

    let bad_header = parse_manifest_str(
        r#"
header_path = "/nonexistent/stakhal_missing_header_xyz.h"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_header.manifest.validate(),
        Err(ManifestValidationError::NonexistentAbsolutePath { ref field, .. })
            if field == "header_path"
    ));

    let bad_glob = parse_manifest_str(
        r#"
artifact_glob = "/nonexistent/stakhal_missing_dir_xyz/*.bin"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_glob.manifest.validate(),
        Err(ManifestValidationError::NonexistentAbsolutePath { ref field, .. })
            if field == "artifact_glob"
    ));

    // Invalid regex
    let bad_regex = parse_manifest_str(
        r#"
[banner]
regex = "[unclosed"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_regex.manifest.validate(),
        Err(ManifestValidationError::InvalidRegex { ref field, .. })
            if field == "banner.regex"
    ));

    // Zero banner timeout
    let zero_timeout = parse_manifest_str(
        r#"
[banner]
timeout_ms = 0
"#,
    )
    .unwrap();
    assert!(matches!(
        zero_timeout.manifest.validate(),
        Err(ManifestValidationError::ZeroTimeout {
            field: "banner.timeout_ms"
        })
    ));

    // Unknown adapter id
    let unknown_adapter = parse_manifest_str(
        r#"
adapter = "nonexistent-ecosystem"
"#,
    )
    .unwrap();
    assert!(matches!(
        unknown_adapter.manifest.validate(),
        Err(ManifestValidationError::UnknownAdapter {
            field: "adapter",
            ..
        })
    ));

    // Unsupported flash method without custom flash.commands
    let bad_method = parse_manifest_str(
        r#"
[flash]
method = "magic-wire"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_method.manifest.validate(),
        Err(ManifestValidationError::InvalidFlashMethod {
            field: "flash.method",
            ..
        })
    ));
}

#[test]
fn uart_bootloader_requires_serial_port_and_two_distinct_gpio_lines() {
    let missing_port = parse_manifest_str(
        r#"
[flash]
method = "uart-bootloader"
[gpio]
boot0 = 17
nrst = 27
"#,
    )
    .unwrap();
    assert_eq!(
        missing_port.manifest.validate(),
        Err(ManifestValidationError::MissingUartBootloaderField {
            field: "serial.port"
        })
    );

    let missing_boot0 = parse_manifest_str(
        r#"
[flash]
method = "uart-bootloader"
[serial]
port = "/dev/ttyAMA0"
[gpio]
nrst = 27
"#,
    )
    .unwrap();
    assert_eq!(
        missing_boot0.manifest.validate(),
        Err(ManifestValidationError::MissingUartBootloaderField {
            field: "gpio.boot0"
        })
    );

    let missing_nrst = parse_manifest_str(
        r#"
[flash]
method = "uart-bootloader"
[serial]
port = "/dev/ttyAMA0"
[gpio]
boot0 = 17
"#,
    )
    .unwrap();
    assert_eq!(
        missing_nrst.manifest.validate(),
        Err(ManifestValidationError::MissingUartBootloaderField { field: "gpio.nrst" })
    );

    let duplicate_gpio = parse_manifest_str(
        r#"
[flash]
method = "uart-bootloader"
[serial]
port = "/dev/ttyAMA0"
[gpio]
boot0 = 17
nrst = 17
"#,
    )
    .unwrap();
    assert_eq!(
        duplicate_gpio.manifest.validate(),
        Err(ManifestValidationError::DuplicateGpioLine {
            field: "gpio.nrst",
            line_offset: 17,
        })
    );
}

#[test]
fn manifest_precedence_overrides_adapter_and_builtin_defaults() {
    let dir = temp_dir("precedence");
    fs::write(
        dir.join("Makefile"),
        "TARGET = LegacyFw\nBUILD_DIR = build\n",
    )
    .unwrap();

    let manifest = parse_manifest_str(
        r#"
adapter = "stm32-cube"
header_path = "Core/Inc/override_info.h"
extra_gitignore = ["dist/*.bin"]

[[build.commands]]
program = "ninja"
args = ["-C", "out/custom"]

[build]
artifact_glob = "out/custom/app.bin"

[flash]
method = "uart-bootloader"

[serial]
port = "/dev/ttyUSB9"
baud = 57600

[gpio]
chip = "/dev/gpiochip4"
boot0 = 5
nrst = 6

[banner]
prefix = "CUSTOM_BOOT:"
regex = "CUSTOM_BOOT:\\s+v[0-9.]+"
timeout_ms = 9000
"#,
    )
    .unwrap()
    .manifest;

    let reg = AdapterRegistry::with_builtins();
    let selection = resolve_adapter_with_manifest(&reg, &dir, Some(&manifest));
    assert!(selection.from_manifest_override);
    let adapter = selection.adapter.expect("override adapter must resolve");

    let base_profile = AdapterProfile {
        jobs: Some(4),
        serial_baud: Some(115200),
        ..Default::default()
    };
    let artifact = dir.join("out/custom/app.bin");
    let (build, flash, banner) = resolve_effective_plans(
        adapter.as_ref(),
        &dir,
        &base_profile,
        &artifact,
        Some(&manifest),
    );

    // Manifest build command replaces adapter Makefile command
    assert_eq!(build.commands.len(), 1);
    assert_eq!(build.commands[0].program, "ninja");
    assert_eq!(build.commands[0].args, vec!["-C", "out/custom"]);
    assert_eq!(build.artifact_patterns, vec!["out/custom/app.bin"]);

    // Manifest flash/serial/banner settings override adapter defaults
    validate_flash_plan(&flash).expect("overridden flash plan validates");
    let has_custom_stm32flash = flash.steps.iter().any(|s| {
        matches!(
            s,
            stakhal_core::adapter::Step::Command(cmd)
                if cmd.program == "stm32flash"
                    && cmd.args.contains(&"57600".to_string())
                    && cmd.args.contains(&"/dev/ttyUSB9".to_string())
        )
    });
    assert!(has_custom_stm32flash);
    assert_eq!(banner.prefixes, vec!["CUSTOM_BOOT:"]);
    assert_eq!(banner.pattern, r"CUSTOM_BOOT:\s+v[0-9.]+");
    assert_eq!(banner.default_timeout_ms, 9000);

    let header_path = resolve_header_path(
        dir.join("Core/Inc/stakhal_build_info.h"),
        Some(&manifest),
        &dir,
    );
    assert_eq!(header_path, dir.join("Core/Inc/override_info.h"));

    let gitignore = resolve_gitignore_entries(
        vec!["Core/Inc/stakhal_build_info.h".to_string()],
        Some(&manifest),
    );
    assert_eq!(
        gitignore,
        vec![
            "Core/Inc/stakhal_build_info.h".to_string(),
            "dist/*.bin".to_string(),
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn manifest_driven_swd_plans_equal_builtin_stm32_plans() {
    let dir = temp_dir("swd_equiv");
    fs::write(dir.join("AA_STM.ioc"), "Mcu.Family=STM32F4\n").unwrap();
    fs::create_dir_all(dir.join("Core/Src")).unwrap();
    fs::write(
        dir.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    fs::write(dir.join("CMakeLists.txt"), "project(AA_STM)\n").unwrap();

    // Equivalent manifest matching built-in STM32 CMake + SWD behavior
    let manifest_declarative = parse_manifest_str(
        r#"
adapter = "stm32-cube"

[flash]
method = "swd"

[banner]
prefixes = ["AA_BUILD:", "STAKHAL_BUILD:"]
regex = "(AA_BUILD|STAKHAL_BUILD):\\s+\\S+"
timeout_ms = 5000
"#,
    )
    .unwrap()
    .manifest;
    manifest_declarative.validate().unwrap();

    let adapter = Stm32CubeAdapter;
    let profile = AdapterProfile {
        jobs: Some(4),
        ..Default::default()
    };
    let artifact = Path::new("/tmp/stakhal_manifest_swd_equiv/build/AA_STM.bin");

    let builtin_build = adapter.build_plan(&dir, &profile);
    let builtin_flash = adapter.flash_plan(&dir, &profile, artifact);
    let builtin_banner = adapter.banner_spec();

    let (decl_build, decl_flash, decl_banner) = resolve_effective_plans(
        &adapter,
        &dir,
        &profile,
        artifact,
        Some(&manifest_declarative),
    );

    assert_eq!(decl_build, builtin_build);
    assert_eq!(decl_flash, builtin_flash);
    assert_eq!(decl_banner, builtin_banner);

    // Explicit command-override manifest reproducing Makefile + st-flash SWD
    fs::remove_file(dir.join("CMakeLists.txt")).unwrap();
    fs::write(dir.join("Makefile"), "TARGET = AA_STM\nBUILD_DIR = build\n").unwrap();
    let explicit_manifest = parse_manifest_str(
        r#"
adapter = "stm32-cube"

[[build.commands]]
program = "make"
args = ["-j{JOBS}"]

[build]
artifact_glob = "build/AA_STM.bin"

[flash]
method = "swd"

[[flash.commands]]
program = "st-flash"
args = ["--reset", "write", "{ARTIFACT}", "0x08000000"]
"#,
    )
    .unwrap()
    .manifest;
    explicit_manifest.validate().unwrap();

    let make_builtin_build = adapter.build_plan(&dir, &profile);
    let make_builtin_flash = adapter.flash_plan(&dir, &profile, artifact);
    let (exp_build, exp_flash, _) =
        resolve_effective_plans(&adapter, &dir, &profile, artifact, Some(&explicit_manifest));

    assert_eq!(exp_build.commands, make_builtin_build.commands);
    let builtin_cmd = make_builtin_flash
        .steps
        .iter()
        .find(|s| matches!(s, stakhal_core::adapter::Step::Command(_)))
        .expect("builtin SWD plan must include Command step");
    assert_eq!(exp_flash.steps, vec![builtin_cmd.clone()]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn documented_example_manifest_validates_and_matches_builtin_stm32_swd() {
    let example_src = include_str!("../../examples/stakhal.toml");
    let parsed = parse_manifest_str(example_src).expect("examples/stakhal.toml must parse");
    assert!(
        parsed.warnings.is_empty(),
        "examples/stakhal.toml must have no unknown-key warnings: {:?}",
        parsed.warnings
    );
    parsed
        .manifest
        .validate()
        .expect("examples/stakhal.toml must validate cleanly");

    let dir = temp_dir("example_swd");
    fs::write(dir.join("AA_STM.ioc"), "Mcu.Family=STM32F4\n").unwrap();
    fs::create_dir_all(dir.join("Core/Src")).unwrap();
    fs::write(
        dir.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    fs::write(dir.join("CMakeLists.txt"), "project(AA_STM)\n").unwrap();

    let adapter = Stm32CubeAdapter;
    let profile = AdapterProfile {
        jobs: Some(4),
        ..Default::default()
    };
    let artifact = dir.join("build/AA_STM.bin");
    let (resolved_build, resolved_flash, resolved_banner) =
        resolve_effective_plans(&adapter, &dir, &profile, &artifact, Some(&parsed.manifest));

    assert_eq!(resolved_build, adapter.build_plan(&dir, &profile));
    assert_eq!(
        resolved_flash,
        adapter.flash_plan(&dir, &profile, &artifact)
    );
    assert_eq!(resolved_banner, adapter.banner_spec());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn programmer_timeout_and_swd_gpio_validation() {
    // Valid openocd-stlink with custom timeout
    let stlink = parse_manifest_str(
        r#"
[flash]
method = "swd"
programmer = "openocd-stlink"
timeout_s = 45
"#,
    )
    .unwrap();
    assert!(stlink.warnings.is_empty());
    stlink.manifest.validate().unwrap();

    // Valid openocd-gpio with all [swd_gpio] fields
    let gpio_ok = parse_manifest_str(
        r#"
[flash]
method = "swd"
programmer = "openocd-gpio"
timeout_s = 180

[swd_gpio]
chip = 0
swclk = 25
swdio = 24
srst = 18
"#,
    )
    .unwrap();
    assert!(gpio_ok.warnings.is_empty());
    gpio_ok.manifest.validate().unwrap();

    // Unknown programmer rejected
    let bad_prog = parse_manifest_str(
        r#"
[flash]
programmer = "jlink-magic"
"#,
    )
    .unwrap();
    assert!(matches!(
        bad_prog.manifest.validate(),
        Err(ManifestValidationError::InvalidFlashProgrammer {
            field: "flash.programmer",
            ..
        })
    ));

    // Zero flash timeout rejected
    let zero_to = parse_manifest_str(
        r#"
[flash]
timeout_s = 0
"#,
    )
    .unwrap();
    assert_eq!(
        zero_to.manifest.validate(),
        Err(ManifestValidationError::ZeroTimeout {
            field: "flash.timeout_s"
        })
    );

    // Negative chip rejected
    let neg_chip = parse_manifest_str(
        r#"
[flash]
programmer = "openocd-gpio"
[swd_gpio]
chip = -1
swclk = 25
swdio = 24
srst = 18
"#,
    )
    .unwrap();
    assert_eq!(
        neg_chip.manifest.validate(),
        Err(ManifestValidationError::InvalidSwdGpioChip {
            field: "swd_gpio.chip",
            value: -1
        })
    );

    // Missing swd_gpio fields rejected for openocd-gpio
    for (missing_toml, expected_field) in [
        (
            "[flash]\nprogrammer = \"openocd-gpio\"\n[swd_gpio]\nswclk = 25\nswdio = 24\nsrst = 18\n",
            "swd_gpio.chip",
        ),
        (
            "[flash]\nprogrammer = \"openocd-gpio\"\n[swd_gpio]\nchip = 0\nswdio = 24\nsrst = 18\n",
            "swd_gpio.swclk",
        ),
        (
            "[flash]\nprogrammer = \"openocd-gpio\"\n[swd_gpio]\nchip = 0\nswclk = 25\nsrst = 18\n",
            "swd_gpio.swdio",
        ),
        (
            "[flash]\nprogrammer = \"openocd-gpio\"\n[swd_gpio]\nchip = 0\nswclk = 25\nswdio = 24\n",
            "swd_gpio.srst",
        ),
    ] {
        let parsed = parse_manifest_str(missing_toml).unwrap();
        assert_eq!(
            parsed.manifest.validate(),
            Err(ManifestValidationError::MissingSwdGpioField {
                field: expected_field
            })
        );
    }

    // Duplicate swd_gpio lines rejected
    let dup_lines = parse_manifest_str(
        r#"
[flash]
programmer = "openocd-gpio"
[swd_gpio]
chip = 0
swclk = 25
swdio = 25
srst = 18
"#,
    )
    .unwrap();
    assert_eq!(
        dup_lines.manifest.validate(),
        Err(ManifestValidationError::DuplicateGpioLine {
            field: "swd_gpio.swdio",
            line_offset: 25
        })
    );

    let dup_srst = parse_manifest_str(
        r#"
[flash]
programmer = "openocd-gpio"
[swd_gpio]
chip = 0
swclk = 25
swdio = 24
srst = 25
"#,
    )
    .unwrap();
    assert_eq!(
        dup_srst.manifest.validate(),
        Err(ManifestValidationError::DuplicateGpioLine {
            field: "swd_gpio.srst",
            line_offset: 25
        })
    );
}

#[test]
fn manifest_hooks_before_and_after_resolve_and_validate() {
    let dir = temp_dir("hooks");
    let parsed = parse_manifest_str(
        r#"
[hooks]
before = ["systemctl stop nest-api", "echo 'stopping'"]
after = ["systemctl start nest-api"]
"#,
    )
    .unwrap();
    assert!(parsed.warnings.is_empty());
    parsed.manifest.validate().unwrap();

    let adapter = Stm32CubeAdapter;
    let profile = AdapterProfile::default();
    let artifact = dir.join("build/fw.bin");
    let (_, flash, _) =
        resolve_effective_plans(&adapter, &dir, &profile, &artifact, Some(&parsed.manifest));
    assert_eq!(flash.before_hooks.len(), 2);
    assert_eq!(flash.before_hooks[0].program, "systemctl");
    assert_eq!(flash.before_hooks[0].args, vec!["stop", "nest-api"]);
    assert_eq!(flash.before_hooks[1].program, "echo");
    assert_eq!(flash.before_hooks[1].args, vec!["stopping"]);
    assert_eq!(flash.after_hooks.len(), 1);
    assert_eq!(flash.after_hooks[0].program, "systemctl");
    assert_eq!(flash.after_hooks[0].args, vec!["start", "nest-api"]);

    // Empty hook string rejected
    let empty_hook = parse_manifest_str(
        r#"
[hooks]
before = ["   "]
"#,
    )
    .unwrap();
    assert!(matches!(
        empty_hook.manifest.validate(),
        Err(ManifestValidationError::EmptyProgram { ref field })
            if field == "hooks.before.commands[0].program"
    ));

    let _ = fs::remove_dir_all(&dir);
}
