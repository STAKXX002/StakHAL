use serde::Deserialize;
use stakhal_ui::toolchain::{builder, flasher, runner};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, PartialEq, Eq)]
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
}

fn load_golden() -> GoldenStm32Commands {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../stakhal-core/tests/fixtures/golden_stm32_commands.json");
    let raw = fs::read_to_string(&path).expect("failed to read golden_stm32_commands.json");
    serde_json::from_str(&raw).expect("failed to parse golden_stm32_commands.json")
}

fn render_args(args: &[String], dir: &Path, artifact: Option<&Path>) -> Vec<String> {
    let jobs = runner::get_make_jobs_flag();
    let dir_str = dir.display().to_string();
    args.iter()
        .map(|arg| {
            let mut s = arg
                .replace("-j{JOBS}", &jobs)
                .replace("{PROJECT_DIR}", &dir_str);
            if let Some(art) = artifact {
                s = s.replace("{ARTIFACT}", &art.display().to_string());
            }
            s
        })
        .collect()
}

fn make_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "stakhal_golden_cmd_{}_{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_capture_golden_stm32_build_and_flash_commands() {
    let golden = load_golden();

    // 1. Makefile build
    let make_dir = make_temp_dir("make");
    fs::write(
        make_dir.join("Makefile"),
        "TARGET = MyApp\nBUILD_DIR = build\n",
    )
    .unwrap();
    let make_sys = builder::detect_build_system(&make_dir).expect("Makefile detected");
    assert!(builder::get_cmake_configure_command(&make_sys, &make_dir).is_none());
    let (prog, args, cwd) = builder::get_build_command(&make_sys, &make_dir).unwrap();
    assert_eq!(prog, golden.makefile_build.program);
    assert_eq!(
        args,
        render_args(&golden.makefile_build.args, &make_dir, None)
    );
    assert_eq!(cwd.display().to_string(), make_dir.display().to_string());
    let _ = fs::remove_dir_all(&make_dir);

    // 2. CMake + CMakePresets.json configure & build (aa_ns_stm_port_cmake layout)
    let preset_dir = make_temp_dir("cmake_preset");
    fs::write(preset_dir.join("CMakeLists.txt"), "project(AA_NS_STM)\n").unwrap();
    fs::write(preset_dir.join("CMakePresets.json"), "{}\n").unwrap();
    let preset_sys = builder::detect_build_system(&preset_dir).expect("CMake preset detected");
    let (cfg_prog, cfg_args, cfg_cwd) =
        builder::get_cmake_configure_command(&preset_sys, &preset_dir).expect("configure cmd");
    assert_eq!(cfg_prog, golden.cmake_preset_configure.program);
    assert_eq!(
        cfg_args,
        render_args(&golden.cmake_preset_configure.args, &preset_dir, None)
    );
    assert_eq!(cfg_cwd, preset_dir);

    let (bld_prog, bld_args, bld_cwd) =
        builder::get_build_command(&preset_sys, &preset_dir).unwrap();
    assert_eq!(bld_prog, golden.cmake_preset_build.program);
    assert_eq!(
        bld_args,
        render_args(&golden.cmake_preset_build.args, &preset_dir, None)
    );
    assert_eq!(bld_cwd, preset_dir);
    let _ = fs::remove_dir_all(&preset_dir);

    // 3. Plain CMake without presets (aa_ns_stm32 layout)
    let plain_dir = make_temp_dir("cmake_plain");
    fs::write(plain_dir.join("CMakeLists.txt"), "project(AA_STM)\n").unwrap();
    let plain_sys = builder::detect_build_system(&plain_dir).expect("Plain CMake detected");
    let (cfg_prog, cfg_args, cfg_cwd) =
        builder::get_cmake_configure_command(&plain_sys, &plain_dir).expect("configure cmd");
    assert_eq!(cfg_prog, golden.cmake_plain_configure.program);
    assert_eq!(
        cfg_args,
        render_args(&golden.cmake_plain_configure.args, &plain_dir, None)
    );
    assert_eq!(cfg_cwd, plain_dir);

    let (bld_prog, bld_args, bld_cwd) = builder::get_build_command(&plain_sys, &plain_dir).unwrap();
    assert_eq!(bld_prog, golden.cmake_plain_build.program);
    assert_eq!(
        bld_args,
        render_args(&golden.cmake_plain_build.args, &plain_dir, None)
    );
    assert_eq!(bld_cwd, plain_dir);
    let _ = fs::remove_dir_all(&plain_dir);

    // 4. Standalone Ninja
    let ninja_dir = make_temp_dir("ninja");
    fs::create_dir_all(ninja_dir.join("build")).unwrap();
    fs::write(ninja_dir.join("build").join("build.ninja"), "# ninja\n").unwrap();
    let ninja_sys = builder::detect_build_system(&ninja_dir).expect("Ninja detected");
    assert!(builder::get_cmake_configure_command(&ninja_sys, &ninja_dir).is_none());
    let (bld_prog, bld_args, bld_cwd) = builder::get_build_command(&ninja_sys, &ninja_dir).unwrap();
    assert_eq!(bld_prog, golden.ninja_build.program);
    assert_eq!(
        bld_args,
        render_args(&golden.ninja_build.args, &ninja_dir, None)
    );
    assert_eq!(bld_cwd, ninja_dir);
    let _ = fs::remove_dir_all(&ninja_dir);

    // 5. SWD st-flash commands
    let artifact = PathBuf::from("/tmp/firmware.bin");
    let (f_prog, f_args) = flasher::build_flash_command(None, &artifact);
    assert_eq!(f_prog, golden.swd_flash_default.program);
    assert_eq!(
        f_args,
        render_args(&golden.swd_flash_default.args, &artifact, Some(&artifact))
    );

    let (fs_prog, fs_args) =
        flasher::build_flash_command(Some("003800333433510937363934"), &artifact);
    assert_eq!(fs_prog, golden.swd_flash_with_serial.program);
    assert_eq!(
        fs_args,
        render_args(
            &golden.swd_flash_with_serial.args,
            &artifact,
            Some(&artifact)
        )
    );
}
