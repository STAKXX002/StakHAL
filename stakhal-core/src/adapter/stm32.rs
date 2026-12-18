use crate::adapter::plans::{
    BannerSpec, BuildPlan, CommandSpec, FlashPlan, GpioAction, LogicalLine, Parity, Step,
};
use crate::adapter::traits::{
    AdapterError, AdapterProfile, Confidence, DetectionResult, HardwareModel, ProjectAdapter,
};
use crate::ioc::discovery::discover_project_files;
use crate::ir::schema::load_project;
use crate::target::{detect_target_from_project_dir, Target};
use std::fs;
use std::path::{Path, PathBuf};

/// Base flash address for STM32 internal flash memory over SWD (`st-flash`).
pub const STM32_FLASH_BASE_ADDR: &str = "0x08000000";

/// Detected STM32 build system metadata for UI/toolchain consumption without duplicating parser code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stm32BuildSystem {
    Makefile {
        makefile_path: PathBuf,
        target: Option<String>,
        build_dir: PathBuf,
    },
    CMake {
        cmake_file: PathBuf,
        build_dir: PathBuf,
        target: Option<String>,
    },
    Ninja {
        ninja_file: PathBuf,
        build_dir: PathBuf,
    },
}

/// STM32CubeMX project adapter wrapping existing target detection, `.ioc` parsing,
/// and Make/CMake/Ninja + SWD (`st-flash`) / UART ROM bootloader (`stm32flash`) plans.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stm32CubeAdapter;

impl Stm32CubeAdapter {
    pub const ID: &'static str = "stm32-cube";
    pub const DISPLAY_NAME: &'static str = "STM32CubeMX Firmware";

    /// Parse `TARGET` and `BUILD_DIR` variables from a CubeMX-generated Makefile.
    pub fn parse_makefile_variables(makefile_content: &str) -> (Option<String>, String) {
        let mut target = None;
        let mut build_dir = None;

        for line in makefile_content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            let content = if let Some(idx) = trimmed.find('#') {
                &trimmed[..idx]
            } else {
                trimmed
            };

            if let Some((key, val)) = content.split_once('=') {
                let key = key.trim();
                let val = val.trim();
                if key == "TARGET" && !val.is_empty() && target.is_none() {
                    target = Some(val.to_string());
                } else if key == "BUILD_DIR" && !val.is_empty() && build_dir.is_none() {
                    build_dir = Some(val.to_string());
                }
            }
        }

        let resolved_build_dir = build_dir.unwrap_or_else(|| "build".to_string());
        (target, resolved_build_dir)
    }

    /// Parse target name from a `CMakeLists.txt` file.
    pub fn parse_cmake_target_name(cmake_file: &Path) -> Option<String> {
        let content = fs::read_to_string(cmake_file).ok()?;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("set(") {
                let inner = rest.trim_end_matches(')').trim();
                let mut parts = inner.split_whitespace();
                if let (Some(var), Some(val)) = (parts.next(), parts.next()) {
                    if var == "CMAKE_PROJECT_NAME" {
                        return Some(val.trim_matches('"').to_string());
                    }
                }
            }
            if let Some(rest) = trimmed.strip_prefix("project(") {
                let inner = rest.trim_end_matches(')').trim();
                if let Some(proj_name) = inner.split_whitespace().next() {
                    let name = proj_name.trim_matches('"');
                    if !name.starts_with('$') && !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
            if let Some(rest) = trimmed.strip_prefix("add_executable(") {
                let inner = rest.trim_end_matches(')').trim();
                if let Some(exe_name) = inner.split_whitespace().next() {
                    let name = exe_name.trim_matches('"');
                    if !name.starts_with('$') && !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
        None
    }

    /// Resolve the configured or preset build directory for CMake.
    pub fn resolve_cmake_build_dir(project_dir: &Path) -> PathBuf {
        let candidates = [
            project_dir.join("build").join("Debug"),
            project_dir.join("build").join("Release"),
            project_dir.join("build"),
            project_dir.join("cmake-build-debug"),
            project_dir.join("cmake-build-release"),
        ];

        for c in &candidates {
            if c.join("build.ninja").is_file() || c.join("CMakeCache.txt").is_file() {
                return c.clone();
            }
        }

        if project_dir.join("build").is_dir() {
            if project_dir.join("build").join("Debug").is_dir() {
                return project_dir.join("build").join("Debug");
            }
            return project_dir.join("build");
        }

        if project_dir.join("CMakePresets.json").is_file() {
            return project_dir.join("build").join("Debug");
        }

        project_dir.join("build")
    }

    /// Detect the active build system inside an STM32 project directory.
    pub fn detect_build_system(project_dir: &Path) -> Option<Stm32BuildSystem> {
        if !project_dir.is_dir() {
            return None;
        }

        let makefile_candidate = if project_dir.join("Makefile").is_file() {
            Some(project_dir.join("Makefile"))
        } else if project_dir.join("makefile").is_file() {
            Some(project_dir.join("makefile"))
        } else {
            None
        };

        if let Some(makefile_path) = makefile_candidate {
            let (target, build_dir_name) = if let Ok(content) = fs::read_to_string(&makefile_path) {
                Self::parse_makefile_variables(&content)
            } else {
                (None, "build".to_string())
            };
            return Some(Stm32BuildSystem::Makefile {
                makefile_path,
                target,
                build_dir: project_dir.join(build_dir_name),
            });
        }

        let cmake_file = project_dir.join("CMakeLists.txt");
        if cmake_file.is_file() {
            let target = Self::parse_cmake_target_name(&cmake_file);
            let build_dir = Self::resolve_cmake_build_dir(project_dir);
            return Some(Stm32BuildSystem::CMake {
                cmake_file,
                build_dir,
                target,
            });
        }

        let root_ninja = project_dir.join("build.ninja");
        if root_ninja.is_file() {
            return Some(Stm32BuildSystem::Ninja {
                ninja_file: root_ninja,
                build_dir: project_dir.to_path_buf(),
            });
        }

        let build_ninja = project_dir.join("build").join("build.ninja");
        if build_ninja.is_file() {
            return Some(Stm32BuildSystem::Ninja {
                ninja_file: build_ninja,
                build_dir: project_dir.join("build"),
            });
        }

        None
    }
}

fn format_artifact_patterns(
    build_dir: &Path,
    project_dir: &Path,
    target: Option<&str>,
) -> Vec<String> {
    let rel_prefix = build_dir
        .strip_prefix(project_dir)
        .ok()
        .map(|p| p.display().to_string())
        .filter(|s| !s.is_empty());

    let join_pat = |file: &str| match &rel_prefix {
        Some(dir) => format!("{dir}/{file}"),
        None => file.to_string(),
    };

    if let Some(t) = target {
        vec![join_pat(&format!("{t}.bin")), join_pat(&format!("{t}.elf"))]
    } else {
        vec![join_pat("*.bin"), join_pat("*.elf")]
    }
}

impl ProjectAdapter for Stm32CubeAdapter {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn display_name(&self) -> &'static str {
        Self::DISPLAY_NAME
    }

    fn detect(&self, project_dir: &Path) -> Option<DetectionResult> {
        if !project_dir.is_dir() {
            return None;
        }

        let mut evidence = Vec::new();
        let target = detect_target_from_project_dir(project_dir);
        let target_hint = target.as_ref().map(|t| t.name().to_string());

        let mut ioc_files = Vec::new();
        if let Ok(entries) = fs::read_dir(project_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("ioc"))
                {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        ioc_files.push(name.to_string());
                    }
                }
            }
        }
        ioc_files.sort();
        evidence.extend(ioc_files.iter().cloned());

        let main_c_rel = if project_dir
            .join("Core")
            .join("Src")
            .join("main.c")
            .is_file()
        {
            Some("Core/Src/main.c")
        } else if project_dir.join("Src").join("main.c").is_file() {
            Some("Src/main.c")
        } else {
            None
        };
        if let Some(rel) = main_c_rel {
            evidence.push(rel.to_string());
        }

        if let Some(ref t) = target {
            evidence.push(format!("target:{}", t.name()));
            let aa_config = project_dir.join("Core").join("Inc").join("aa_config.h");
            if aa_config.is_file() {
                evidence.push("Core/Inc/aa_config.h".to_string());
            }
        }

        if !ioc_files.is_empty() && (main_c_rel.is_some() || target.is_some()) {
            return Some(DetectionResult {
                adapter_id: Self::ID.to_string(),
                display_name: Self::DISPLAY_NAME.to_string(),
                confidence: Confidence::Certain,
                evidence,
                target_hint,
            });
        }

        if !ioc_files.is_empty() || target.is_some() {
            if project_dir.join("CMakeLists.txt").is_file() && target.is_some() {
                evidence.push("CMakeLists.txt".to_string());
            }
            return Some(DetectionResult {
                adapter_id: Self::ID.to_string(),
                display_name: Self::DISPLAY_NAME.to_string(),
                confidence: Confidence::Likely,
                evidence,
                target_hint,
            });
        }

        for candidate in ["CMakeLists.txt", "Makefile", "makefile"] {
            let p = project_dir.join(candidate);
            if let Ok(content) = fs::read_to_string(&p) {
                let upper = content.to_ascii_uppercase();
                if upper.contains("STM32") || upper.contains("ARM-NONE-EABI") {
                    evidence.push(candidate.to_string());
                    return Some(DetectionResult {
                        adapter_id: Self::ID.to_string(),
                        display_name: Self::DISPLAY_NAME.to_string(),
                        confidence: Confidence::Weak,
                        evidence,
                        target_hint,
                    });
                }
            }
        }

        None
    }

    fn load_hardware_model(&self, project_dir: &Path) -> Result<HardwareModel, AdapterError> {
        let (ioc_path, main_c_path) = discover_project_files(project_dir)?;
        let project = load_project(&ioc_path, &main_c_path)?;
        Ok(HardwareModel {
            adapter_id: Self::ID.to_string(),
            display_name: Self::DISPLAY_NAME.to_string(),
            ioc_path: Some(ioc_path),
            main_c_path: Some(main_c_path),
            project,
        })
    }

    fn build_plan(&self, project_dir: &Path, profile: &AdapterProfile) -> BuildPlan {
        let Some(build_sys) = Self::detect_build_system(project_dir) else {
            return BuildPlan::default();
        };

        match build_sys {
            Stm32BuildSystem::Makefile {
                target, build_dir, ..
            } => {
                let jobs = profile.jobs.unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(1)
                });
                let artifact_patterns =
                    format_artifact_patterns(&build_dir, project_dir, target.as_deref());
                BuildPlan {
                    configure_commands: Vec::new(),
                    commands: vec![CommandSpec::new(
                        "make",
                        vec![format!("-j{jobs}")],
                        project_dir,
                    )],
                    artifact_patterns,
                    build_dir: Some(build_dir),
                    target_name: target,
                    build_system_name: Some("Makefile".to_string()),
                }
            }
            Stm32BuildSystem::CMake {
                build_dir, target, ..
            } => {
                let mut configure_commands = Vec::new();
                if project_dir.join("CMakeLists.txt").is_file()
                    && !build_dir.join("build.ninja").is_file()
                    && !build_dir.join("CMakeCache.txt").is_file()
                {
                    if project_dir.join("CMakePresets.json").is_file() {
                        configure_commands.push(CommandSpec::new(
                            "cmake",
                            vec!["--preset".to_string(), "Debug".to_string()],
                            project_dir,
                        ));
                    } else {
                        configure_commands.push(CommandSpec::new(
                            "cmake",
                            vec!["-B".to_string(), build_dir.display().to_string()],
                            project_dir,
                        ));
                    }
                }

                let rel_or_abs = if let Ok(rel) = build_dir.strip_prefix(project_dir) {
                    rel.to_path_buf()
                } else {
                    build_dir.clone()
                };
                let artifact_patterns =
                    format_artifact_patterns(&build_dir, project_dir, target.as_deref());

                BuildPlan {
                    configure_commands,
                    commands: vec![CommandSpec::new(
                        "cmake",
                        vec!["--build".to_string(), rel_or_abs.display().to_string()],
                        project_dir,
                    )],
                    artifact_patterns,
                    build_dir: Some(build_dir),
                    target_name: target,
                    build_system_name: Some("CMake".to_string()),
                }
            }
            Stm32BuildSystem::Ninja { build_dir, .. } => {
                let artifact_patterns = format_artifact_patterns(&build_dir, project_dir, None);
                BuildPlan {
                    configure_commands: Vec::new(),
                    commands: vec![CommandSpec::new(
                        "ninja",
                        vec!["-C".to_string(), build_dir.display().to_string()],
                        project_dir,
                    )],
                    artifact_patterns,
                    build_dir: Some(build_dir),
                    target_name: None,
                    build_system_name: Some("Ninja".to_string()),
                }
            }
        }
    }

    fn flash_plan(
        &self,
        project_dir: &Path,
        profile: &AdapterProfile,
        artifact: &Path,
    ) -> FlashPlan {
        let method = profile
            .flash_method
            .as_deref()
            .unwrap_or("swd")
            .trim()
            .to_ascii_lowercase();

        let baud = profile.serial_baud.unwrap_or(115_200);
        let expect_prefix = match detect_target_from_project_dir(project_dir) {
            Some(t) => t.serial_prefix().to_string(),
            None => "AA_BUILD:".to_string(),
        };
        let post_timeout_ms = profile.banner_timeout_ms.unwrap_or(5000);

        if method == "uart-bootloader" {
            let port = profile
                .serial_port
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("/dev/serial0");
            let flash_timeout_s = profile.flash_timeout_s.unwrap_or(60);

            return FlashPlan {
                steps: vec![
                    Step::SerialConfig {
                        baud: 115_200,
                        data_bits: 8,
                        parity: Parity::None,
                        stop_bits: 1,
                    },
                    Step::PollCommand {
                        send: "BUILD".to_string(),
                        expect_prefix: expect_prefix.clone(),
                        timeout_ms: 2000,
                        interval_ms: 300,
                    },
                    Step::SerialSend {
                        text: "STOP".to_string(),
                    },
                    Step::SerialRelease,
                    Step::Gpio {
                        line: LogicalLine::Boot0,
                        action: GpioAction::DriveHigh,
                    },
                    Step::Gpio {
                        line: LogicalLine::Nrst,
                        action: GpioAction::DriveLow,
                    },
                    Step::Delay { ms: 100 },
                    Step::Gpio {
                        line: LogicalLine::Nrst,
                        action: GpioAction::ReleaseInput,
                    },
                    Step::Delay { ms: 500 },
                    Step::Command(
                        CommandSpec::new(
                            "stm32flash",
                            vec![
                                "-b".to_string(),
                                baud.to_string(),
                                "-w".to_string(),
                                artifact.display().to_string(),
                                "-v".to_string(),
                                port.to_string(),
                            ],
                            project_dir,
                        )
                        .with_timeout_s(flash_timeout_s),
                    ),
                    Step::Gpio {
                        line: LogicalLine::Boot0,
                        action: GpioAction::DriveLow,
                    },
                    Step::Gpio {
                        line: LogicalLine::Nrst,
                        action: GpioAction::DriveLow,
                    },
                    Step::Delay { ms: 100 },
                    Step::Gpio {
                        line: LogicalLine::Nrst,
                        action: GpioAction::ReleaseInput,
                    },
                    Step::SerialConfig {
                        baud: 115_200,
                        data_bits: 8,
                        parity: Parity::None,
                        stop_bits: 1,
                    },
                    Step::PollCommand {
                        send: "BUILD".to_string(),
                        expect_prefix,
                        timeout_ms: post_timeout_ms,
                        interval_ms: 300,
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
            };
        }

        let programmer = profile
            .flash_programmer
            .as_deref()
            .unwrap_or("st-flash")
            .trim()
            .to_ascii_lowercase();

        let cmd = match programmer.as_str() {
            "openocd-stlink" => {
                let timeout_s = profile.flash_timeout_s.unwrap_or(60);
                CommandSpec::new(
                    "openocd",
                    vec![
                        "-f".to_string(),
                        "interface/stlink.cfg".to_string(),
                        "-f".to_string(),
                        "target/stm32f4x.cfg".to_string(),
                        "-c".to_string(),
                        format!(
                            "program {} verify reset exit {}",
                            artifact.display(),
                            STM32_FLASH_BASE_ADDR
                        ),
                    ],
                    project_dir,
                )
                .with_timeout_s(timeout_s)
            }
            "openocd-gpio" => {
                let timeout_s = profile.flash_timeout_s.unwrap_or(180);
                let gpio = profile.swd_gpio.unwrap_or_default();
                CommandSpec::new(
                    "openocd",
                    vec![
                        "-c".to_string(),
                        "adapter driver linuxgpiod".to_string(),
                        "-c".to_string(),
                        format!("adapter gpio swclk {} -chip {}", gpio.swclk, gpio.chip),
                        "-c".to_string(),
                        format!("adapter gpio swdio {} -chip {}", gpio.swdio, gpio.chip),
                        "-c".to_string(),
                        format!("adapter gpio srst {} -chip {}", gpio.srst, gpio.chip),
                        "-c".to_string(),
                        "transport select swd".to_string(),
                        "-f".to_string(),
                        "target/stm32f4x.cfg".to_string(),
                        "-c".to_string(),
                        "reset_config srst_only srst_open_drain".to_string(),
                        "-c".to_string(),
                        format!(
                            "program {} verify reset exit {}",
                            artifact.display(),
                            STM32_FLASH_BASE_ADDR
                        ),
                    ],
                    project_dir,
                )
                .with_timeout_s(timeout_s)
            }
            _ => {
                let timeout_s = profile.flash_timeout_s.unwrap_or(60);
                let mut args = Vec::new();
                if let Some(ref serial) = profile.probe_serial {
                    if !serial.is_empty() {
                        args.push("--serial".to_string());
                        args.push(serial.clone());
                    }
                }
                args.push("--reset".to_string());
                args.push("write".to_string());
                args.push(artifact.display().to_string());
                args.push(STM32_FLASH_BASE_ADDR.to_string());
                CommandSpec::new("st-flash", args, project_dir).with_timeout_s(timeout_s)
            }
        };

        FlashPlan {
            steps: vec![
                Step::SerialConfig {
                    baud: 115_200,
                    data_bits: 8,
                    parity: Parity::None,
                    stop_bits: 1,
                },
                Step::PollCommand {
                    send: "BUILD".to_string(),
                    expect_prefix: expect_prefix.clone(),
                    timeout_ms: 2000,
                    interval_ms: 300,
                },
                Step::SerialSend {
                    text: "STOP".to_string(),
                },
                Step::SerialRelease,
                Step::Command(cmd),
                Step::SerialConfig {
                    baud: 115_200,
                    data_bits: 8,
                    parity: Parity::None,
                    stop_bits: 1,
                },
                Step::PollCommand {
                    send: "BUILD".to_string(),
                    expect_prefix,
                    timeout_ms: post_timeout_ms,
                    interval_ms: 300,
                },
            ],
            cleanup: Vec::new(),
            ..Default::default()
        }
    }

    fn banner_spec(&self) -> BannerSpec {
        BannerSpec::new(
            vec!["AA_BUILD:".to_string(), "STAKHAL_BUILD:".to_string()],
            r"(AA_BUILD|STAKHAL_BUILD):\s+\S+",
            5000,
        )
    }
}
