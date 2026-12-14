use std::path::{Path, PathBuf};
use std::process::Command;

use crate::toolchain::makefile::{find_bin_files_in_dir, ArtifactResolution};
use crate::toolchain::runner::{get_make_jobs_flag, is_executable_on_path};
use stakhal_core::adapter::{
    resolve_effective_plans, AdapterProfile, BuildPlan, CommandSpec, ProjectAdapter,
    ProjectManifest, Stm32BuildSystem, Stm32CubeAdapter,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildSystem {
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

impl BuildSystem {
    pub fn display_name(&self) -> &'static str {
        match self {
            BuildSystem::Makefile { .. } => "Makefile",
            BuildSystem::CMake { .. } => "CMake",
            BuildSystem::Ninja { .. } => "Ninja",
        }
    }

    pub fn target_name(&self) -> Option<&str> {
        match self {
            BuildSystem::Makefile { target, .. } => target.as_deref(),
            BuildSystem::CMake { target, .. } => target.as_deref(),
            BuildSystem::Ninja { .. } => None,
        }
    }

    pub fn build_directory(&self) -> &Path {
        match self {
            BuildSystem::Makefile { build_dir, .. } => build_dir,
            BuildSystem::CMake { build_dir, .. } => build_dir,
            BuildSystem::Ninja { build_dir, .. } => build_dir,
        }
    }
}

/// Detect the build system configured in a project directory via `Stm32CubeAdapter`.
pub fn detect_build_system(project_dir: &Path) -> Option<BuildSystem> {
    match Stm32CubeAdapter::detect_build_system(project_dir)? {
        Stm32BuildSystem::Makefile {
            makefile_path,
            target,
            build_dir,
        } => Some(BuildSystem::Makefile {
            makefile_path,
            target,
            build_dir,
        }),
        Stm32BuildSystem::CMake {
            cmake_file,
            build_dir,
            target,
        } => Some(BuildSystem::CMake {
            cmake_file,
            build_dir,
            target,
        }),
        Stm32BuildSystem::Ninja {
            ninja_file,
            build_dir,
        } => Some(BuildSystem::Ninja {
            ninja_file,
            build_dir,
        }),
    }
}

/// Compute an effective `BuildPlan` for a project using the resolved adapter and optional `stakhal.toml`.
pub fn build_plan_for_project(
    adapter: Option<&dyn ProjectAdapter>,
    manifest: Option<&ProjectManifest>,
    project_dir: &Path,
) -> BuildPlan {
    let profile = AdapterProfile::default();
    let stm32 = Stm32CubeAdapter;
    let active: &dyn ProjectAdapter = adapter.unwrap_or(&stm32);
    let (build_plan, _flash, _banner) = resolve_effective_plans(
        active,
        project_dir,
        &profile,
        Path::new("firmware.bin"),
        manifest,
    );
    build_plan
}

/// Verify that a `CommandSpec` program is runnable on `PATH`, preserving helpful hints.
pub fn check_command_on_path(spec: &CommandSpec) -> Result<(), String> {
    let prog_path = Path::new(&spec.program);
    if prog_path.is_absolute() {
        if prog_path.is_file() {
            return Ok(());
        }
        return Err(format!("Executable '{}' not found.", spec.program));
    }
    if is_executable_on_path(&spec.program) {
        return Ok(());
    }
    let hint = match spec.program.as_str() {
        "make" => {
            "'make' executable not found on PATH. Please install build-essential.".to_string()
        }
        "cmake" => "'cmake' executable not found on PATH. Please install cmake.".to_string(),
        "ninja" => "'ninja' executable not found on PATH. Please install ninja-build.".to_string(),
        other => format!("'{other}' executable not found on PATH."),
    };
    Err(hint)
}

/// Parse target name from a CMakeLists.txt file.
pub fn parse_cmake_target_name(cmake_file: &Path) -> Option<String> {
    Stm32CubeAdapter::parse_cmake_target_name(cmake_file)
}

/// Resolve the configured build directory for CMake.
/// Checks `build/Debug`, `build/Release`, `build`, etc.
pub fn resolve_cmake_build_dir(project_dir: &Path) -> PathBuf {
    Stm32CubeAdapter::resolve_cmake_build_dir(project_dir)
}

/// Return the `cmake` configure command `(cmd, args, cwd)` when a CMake project's build
/// directory has not yet been configured, or `None` if already configured or not CMake.
pub fn get_cmake_configure_command(
    build_sys: &BuildSystem,
    project_dir: &Path,
) -> Option<(String, Vec<String>, PathBuf)> {
    let BuildSystem::CMake { build_dir, .. } = build_sys else {
        return None;
    };
    if !is_executable_on_path("cmake") {
        return None;
    }
    if !project_dir.join("CMakeLists.txt").is_file()
        || build_dir.join("build.ninja").is_file()
        || build_dir.join("CMakeCache.txt").is_file()
    {
        return None;
    }
    if project_dir.join("CMakePresets.json").is_file() {
        Some((
            "cmake".to_string(),
            vec!["--preset".to_string(), "Debug".to_string()],
            project_dir.to_path_buf(),
        ))
    } else {
        Some((
            "cmake".to_string(),
            vec!["-B".to_string(), build_dir.display().to_string()],
            project_dir.to_path_buf(),
        ))
    }
}

/// Generate the executable command, args, and execution directory for the build.
pub fn get_build_command(
    build_sys: &BuildSystem,
    project_dir: &Path,
) -> Result<(String, Vec<String>, PathBuf), String> {
    match build_sys {
        BuildSystem::Makefile { .. } => {
            if !is_executable_on_path("make") {
                return Err(
                    "'make' executable not found on PATH. Please install build-essential."
                        .to_string(),
                );
            }
            let jobs_flag = get_make_jobs_flag();
            Ok((
                "make".to_string(),
                vec![jobs_flag],
                project_dir.to_path_buf(),
            ))
        }
        BuildSystem::CMake { build_dir, .. } => {
            if is_executable_on_path("cmake") {
                let rel_or_abs = if let Ok(rel) = build_dir.strip_prefix(project_dir) {
                    rel.to_path_buf()
                } else {
                    build_dir.clone()
                };
                Ok((
                    "cmake".to_string(),
                    vec!["--build".to_string(), rel_or_abs.display().to_string()],
                    project_dir.to_path_buf(),
                ))
            } else if is_executable_on_path("ninja") && build_dir.join("build.ninja").is_file() {
                Ok((
                    "ninja".to_string(),
                    vec!["-C".to_string(), build_dir.display().to_string()],
                    project_dir.to_path_buf(),
                ))
            } else {
                Err("'cmake' executable not found on PATH. Please install cmake.".to_string())
            }
        }
        BuildSystem::Ninja { build_dir, .. } => {
            if !is_executable_on_path("ninja") {
                return Err(
                    "'ninja' executable not found on PATH. Please install ninja-build.".to_string(),
                );
            }
            Ok((
                "ninja".to_string(),
                vec!["-C".to_string(), build_dir.display().to_string()],
                project_dir.to_path_buf(),
            ))
        }
    }
}

/// Convert an `.elf` file to `.bin` using `arm-none-eabi-objcopy` (or system `objcopy`).
pub fn convert_elf_to_bin(elf_path: &Path, bin_path: &Path) -> Result<(), String> {
    let objcopy_tool = if is_executable_on_path("arm-none-eabi-objcopy") {
        "arm-none-eabi-objcopy"
    } else if is_executable_on_path("objcopy") {
        "objcopy"
    } else {
        return Err("Neither 'arm-none-eabi-objcopy' nor 'objcopy' is found on PATH.".to_string());
    };

    let output = Command::new(objcopy_tool)
        .arg("-O")
        .arg("binary")
        .arg(elf_path)
        .arg(bin_path)
        .output()
        .map_err(|e| format!("Failed to execute '{}': {}", objcopy_tool, e))?;

    if output.status.success() && bin_path.is_file() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(format!(
                "'{}' exited with error code {:?}",
                objcopy_tool,
                output.status.code()
            ))
        } else {
            Err(format!(
                "'{}' failed ({:?}): {}",
                objcopy_tool,
                output.status.code(),
                stderr
            ))
        }
    }
}

/// Find all `.elf` files in the given directory (non-recursive).
pub fn find_elf_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let mut elfs = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(ext) = path.extension() {
                    if ext.eq_ignore_ascii_case("elf") {
                        elfs.push(path);
                    }
                }
            }
        }
    }
    elfs.sort();
    elfs
}

/// Resolve the build artifact from an adapter `BuildPlan` (or fallback `BuildSystem`).
pub fn resolve_artifact_for_build_plan(
    project_dir: &Path,
    plan: Option<&BuildPlan>,
    fallback_build_sys: Option<&BuildSystem>,
) -> ArtifactResolution {
    if let Some(bs) = fallback_build_sys {
        let res = resolve_artifact_for_build_system(project_dir, bs);
        if !matches!(res, ArtifactResolution::NoneFound(_)) {
            return res;
        }
    }

    if let Some(plan) = plan {
        for pat in &plan.artifact_patterns {
            if !pat.contains('*') && !pat.contains('?') && !pat.contains('[') {
                let candidate = if Path::new(pat).is_absolute() {
                    PathBuf::from(pat)
                } else {
                    project_dir.join(pat)
                };
                if candidate.is_file()
                    && candidate
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("bin"))
                {
                    return ArtifactResolution::Exact(candidate);
                }
            }
        }
        if let Some(ref bdir) = plan.build_dir {
            let bins = find_bin_files_in_dir(bdir);
            match bins.len() {
                1 => return ArtifactResolution::Exact(bins.into_iter().next().unwrap()),
                n if n > 1 => return ArtifactResolution::MultipleCandidates(bins),
                _ => {}
            }
        }
    }

    if let Some(bs) = fallback_build_sys {
        resolve_artifact_for_build_system(project_dir, bs)
    } else {
        let fallback_dir = plan
            .and_then(|p| p.build_dir.clone())
            .unwrap_or_else(|| project_dir.join("build"));
        ArtifactResolution::NoneFound(fallback_dir)
    }
}

/// Resolve the build artifact across any build system, automatically converting
/// `.elf` files to `.bin` if no `.bin` currently exists.
pub fn resolve_artifact_for_build_system(
    project_dir: &Path,
    build_sys: &BuildSystem,
) -> ArtifactResolution {
    let build_dir = build_sys.build_directory();

    // 1. If target name is known, check for target.bin directly
    if let Some(target) = build_sys.target_name() {
        let expected_bin = build_dir.join(format!("{}.bin", target));
        if expected_bin.is_file() {
            return ArtifactResolution::Exact(expected_bin);
        }

        // Check if target.elf exists, and convert it
        let expected_elf = build_dir.join(format!("{}.elf", target));
        if expected_elf.is_file() {
            match convert_elf_to_bin(&expected_elf, &expected_bin) {
                Ok(()) => return ArtifactResolution::Exact(expected_bin),
                Err(err) => {
                    eprintln!(
                        "[ARTIFACT ERROR] Failed to convert {} to {}: {}",
                        expected_elf.display(),
                        expected_bin.display(),
                        err
                    );
                    return ArtifactResolution::ConversionFailed(vec![(expected_elf, err)]);
                }
            }
        }
    }

    // 2. Search build_dir for existing .bin files
    let bin_candidates = find_bin_files_in_dir(build_dir);
    if bin_candidates.len() == 1 {
        return ArtifactResolution::Exact(bin_candidates.into_iter().next().unwrap());
    } else if bin_candidates.len() > 1 {
        return ArtifactResolution::MultipleCandidates(bin_candidates);
    }

    // 3. Search build_dir for .elf files to auto-convert
    let elf_candidates = find_elf_files_in_dir(build_dir);
    if elf_candidates.len() == 1 {
        let elf = elf_candidates.into_iter().next().unwrap();
        let bin = elf.with_extension("bin");
        match convert_elf_to_bin(&elf, &bin) {
            Ok(()) => return ArtifactResolution::Exact(bin),
            Err(err) => {
                eprintln!(
                    "[ARTIFACT ERROR] Failed to convert {} to {}: {}",
                    elf.display(),
                    bin.display(),
                    err
                );
                return ArtifactResolution::ConversionFailed(vec![(elf, err)]);
            }
        }
    } else if elf_candidates.len() > 1 {
        let mut converted_bins = Vec::new();
        let mut conversion_errors = Vec::new();
        for elf in &elf_candidates {
            let bin = elf.with_extension("bin");
            if bin.is_file() {
                converted_bins.push(bin);
            } else if let Err(err) = convert_elf_to_bin(elf, &bin) {
                eprintln!(
                    "[ARTIFACT ERROR] Failed to convert {} to {}: {}",
                    elf.display(),
                    bin.display(),
                    err
                );
                conversion_errors.push((elf.clone(), err));
            } else {
                converted_bins.push(bin);
            }
        }
        if !conversion_errors.is_empty() {
            return ArtifactResolution::ConversionFailed(conversion_errors);
        }
        if !converted_bins.is_empty() {
            return ArtifactResolution::MultipleCandidates(converted_bins);
        }
    }

    // 4. Fallback: check project_dir/build if different
    let default_build = project_dir.join("build");
    if default_build != build_dir && default_build.is_dir() {
        let fallback_bins = find_bin_files_in_dir(&default_build);
        if fallback_bins.len() == 1 {
            return ArtifactResolution::Exact(fallback_bins.into_iter().next().unwrap());
        }
    }

    let fallback_target = build_sys.target_name().unwrap_or("firmware");
    ArtifactResolution::NoneFound(build_dir.join(format!("{}.bin", fallback_target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cmake_target_name_set_project() {
        let cmake_content = r#"
cmake_minimum_required(VERSION 3.22)
set(CMAKE_PROJECT_NAME MyTestMcu)
project(${CMAKE_PROJECT_NAME})
"#;
        let temp_dir = std::env::temp_dir().join("stakhal_test_cmake_1");
        let _ = std::fs::create_dir_all(&temp_dir);
        let file_path = temp_dir.join("CMakeLists.txt");
        std::fs::write(&file_path, cmake_content).unwrap();

        let target = parse_cmake_target_name(&file_path);
        assert_eq!(target.as_deref(), Some("MyTestMcu"));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_parse_cmake_target_name_direct_project() {
        let cmake_content = r#"
cmake_minimum_required(VERSION 3.22)
project(DockingFirmware C ASM)
"#;
        let temp_dir = std::env::temp_dir().join("stakhal_test_cmake_2");
        let _ = std::fs::create_dir_all(&temp_dir);
        let file_path = temp_dir.join("CMakeLists.txt");
        std::fs::write(&file_path, cmake_content).unwrap();

        let target = parse_cmake_target_name(&file_path);
        assert_eq!(target.as_deref(), Some("DockingFirmware"));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_detect_cmake_project_with_debug_preset() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_cmake_preset");
        let debug_dir = temp_dir.join("build").join("Debug");
        let _ = std::fs::create_dir_all(&debug_dir);
        std::fs::write(temp_dir.join("CMakeLists.txt"), "project(AA_NS_STM_V1)\n").unwrap();
        std::fs::write(debug_dir.join("build.ninja"), "# ninja file\n").unwrap();

        let build_sys = detect_build_system(&temp_dir).expect("CMake project should be detected");
        match build_sys {
            BuildSystem::CMake {
                build_dir, target, ..
            } => {
                assert_eq!(build_dir, debug_dir);
                assert_eq!(target.as_deref(), Some("AA_NS_STM_V1"));
            }
            _ => panic!("Expected CMake build system"),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_detect_makefile_project() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_makefile_detect");
        let _ = std::fs::create_dir_all(&temp_dir);
        std::fs::write(
            temp_dir.join("Makefile"),
            "TARGET = MyFirmware\nBUILD_DIR = build\n",
        )
        .unwrap();

        let build_sys =
            detect_build_system(&temp_dir).expect("Makefile project should be detected");
        match build_sys {
            BuildSystem::Makefile {
                target, build_dir, ..
            } => {
                assert_eq!(target.as_deref(), Some("MyFirmware"));
                assert_eq!(build_dir, temp_dir.join("build"));
            }
            _ => panic!("Expected Makefile build system"),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_get_build_command_cmake() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_cmake_cmd");
        let debug_dir = temp_dir.join("build").join("Debug");
        let _ = std::fs::create_dir_all(&debug_dir);

        let build_sys = BuildSystem::CMake {
            cmake_file: temp_dir.join("CMakeLists.txt"),
            build_dir: debug_dir.clone(),
            target: Some("TestApp".to_string()),
        };

        let res = get_build_command(&build_sys, &temp_dir);
        assert!(res.is_ok());
        let (cmd, args, exec_dir) = res.unwrap();
        assert_eq!(cmd, "cmake");
        assert_eq!(args, vec!["--build", "build/Debug"]);
        assert_eq!(exec_dir, temp_dir);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_resolve_artifact_cmake_auto_convert_elf() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_artifact_convert");
        let debug_dir = temp_dir.join("build").join("Debug");
        let _ = std::fs::create_dir_all(&debug_dir);

        let elf_path = debug_dir.join("TestApp.elf");
        // Create an empty dummy file for testing resolution fallback when conversion tool fails or test mode
        std::fs::write(&elf_path, b"dummy elf").unwrap();

        let build_sys = BuildSystem::CMake {
            cmake_file: temp_dir.join("CMakeLists.txt"),
            build_dir: debug_dir.clone(),
            target: Some("TestApp".to_string()),
        };

        // If bin already exists, it resolves directly
        let expected_bin = debug_dir.join("TestApp.bin");
        std::fs::write(&expected_bin, b"firmware binary").unwrap();

        let resolution = resolve_artifact_for_build_system(&temp_dir, &build_sys);
        match resolution {
            ArtifactResolution::Exact(p) => assert_eq!(p, expected_bin),
            other => panic!("Expected Exact resolution, got {:?}", other),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_detect_aa_ns_stm_port_if_present() {
        let default_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/aa_ns_stm_port_cmake");
        let repo_path = crate::test_support::resolve_external_or_fixture(
            "test_detect_aa_ns_stm_port_if_present",
            "STAKHAL_TEST_AA_NS_STM_PORT",
            &default_fixture,
        );

        let detected = detect_build_system(&repo_path);
        assert!(
            detected.is_some(),
            "AA_NS_STM_PORT should be detected as a CMake project"
        );
        match detected.unwrap() {
            BuildSystem::CMake {
                target, build_dir, ..
            } => {
                assert_eq!(target.as_deref(), Some("AA_NS_STM_PORT"));
                assert!(build_dir.ends_with("build/Debug") || build_dir.ends_with("build"));
            }
            other => panic!(
                "Expected CMake build system for AA_NS_STM_PORT, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn test_build_command_aa_ns_stm_port_on_temp_copy_if_present() {
        let test_name = "test_build_command_aa_ns_stm_port_on_temp_copy_if_present";
        let default_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/aa_ns_stm_port_cmake");
        let repo_path = crate::test_support::resolve_external_or_fixture(
            test_name,
            "STAKHAL_TEST_AA_NS_STM_PORT",
            &default_fixture,
        );

        let live_cmake_configure =
            std::env::var("STAKHAL_TEST_CMAKE_CONFIGURE").as_deref() == Ok("1");
        if live_cmake_configure {
            if !crate::test_support::require_external_tool(
                test_name,
                "cmake",
                is_executable_on_path("cmake"),
            ) {
                return;
            }
            if !crate::test_support::require_external_tool(
                test_name,
                "ninja",
                is_executable_on_path("ninja"),
            ) {
                return;
            }
        }

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn copy_dir_recursive(src: &Path, dst: &Path, is_root: bool) -> std::io::Result<()> {
            std::fs::create_dir_all(dst)?;
            for entry in std::fs::read_dir(src)? {
                let entry = entry?;
                let file_name = entry.file_name();
                if is_root && (file_name == "build" || file_name == ".git") {
                    continue;
                }
                let file_type = entry.file_type()?;
                let src_path = entry.path();
                let dst_path = dst.join(&file_name);
                if file_type.is_symlink() {
                    #[cfg(unix)]
                    {
                        if let Ok(target) = std::fs::read_link(&src_path) {
                            let _ = std::os::unix::fs::symlink(&target, &dst_path);
                        }
                    }
                } else if file_type.is_dir() {
                    copy_dir_recursive(&src_path, &dst_path, false)?;
                } else {
                    std::fs::copy(&src_path, &dst_path)?;
                }
            }
            Ok(())
        }

        let temp_dir = std::env::temp_dir().join(format!(
            "stakhal_test_aa_ns_stm_port_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _guard = TempDirGuard(temp_dir.clone());

        copy_dir_recursive(&repo_path, &temp_dir, true)
            .expect("failed to copy project into temp directory");

        if !live_cmake_configure {
            let debug_dir = temp_dir.join("build").join("Debug");
            std::fs::create_dir_all(&debug_dir).expect("create build/Debug stub dir");
            std::fs::write(
                debug_dir.join("build.ninja"),
                "# vendored fixture ninja stub\n",
            )
            .expect("write build.ninja stub");
        }

        let detected = detect_build_system(&temp_dir);
        assert!(
            detected.is_some(),
            "temp copy should be detected as a CMake project"
        );
        let build_sys = detected.unwrap();
        match &build_sys {
            BuildSystem::CMake {
                target, build_dir, ..
            } => {
                assert_eq!(target.as_deref(), Some("AA_NS_STM_PORT"));
                assert_eq!(build_dir, &temp_dir.join("build/Debug"));
            }
            other => panic!(
                "Expected CMake build system for AA_NS_STM_PORT temp copy, got {:?}",
                other
            ),
        }

        if live_cmake_configure {
            let (cfg_cmd, cfg_args, cfg_dir) = get_cmake_configure_command(&build_sys, &temp_dir)
                .expect("unconfigured CMake repo must produce configure command");
            let status = std::process::Command::new(&cfg_cmd)
                .args(&cfg_args)
                .current_dir(&cfg_dir)
                .status()
                .expect("run cmake configure");
            assert!(status.success(), "live cmake configure failed");
        }

        let cmd_res = get_build_command(&build_sys, &temp_dir);
        assert!(
            cmd_res.is_ok(),
            "get_build_command should succeed on temp copy: {:?}",
            cmd_res.err()
        );
        let (cmd, args, exec_dir) = cmd_res.unwrap();
        if is_executable_on_path("cmake") {
            assert_eq!(cmd, "cmake");
            assert_eq!(args, vec!["--build", "build/Debug"]);
        } else {
            assert_eq!(cmd, "ninja");
            assert_eq!(
                args,
                vec![
                    "-C",
                    temp_dir.join("build/Debug").to_string_lossy().as_ref()
                ]
            );
        }
        assert_eq!(exec_dir, temp_dir);
        assert!(temp_dir.join("build/Debug/build.ninja").is_file());
    }

    #[test]
    fn test_get_cmake_configure_command_states() {
        if !is_executable_on_path("cmake") {
            return;
        }
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_cmake_cfg_cmd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("CMakeLists.txt"), "project(CfgTest)\n").unwrap();
        let build_dir = temp_dir.join("build").join("Debug");

        let build_sys = BuildSystem::CMake {
            cmake_file: temp_dir.join("CMakeLists.txt"),
            build_dir: build_dir.clone(),
            target: Some("CfgTest".to_string()),
        };

        // Without CMakePresets.json -> uses `-B <build_dir>`
        let (cmd, args, cwd) =
            get_cmake_configure_command(&build_sys, &temp_dir).expect("expected -B configure");
        assert_eq!(cmd, "cmake");
        assert_eq!(args, vec!["-B", build_dir.to_string_lossy().as_ref()]);
        assert_eq!(cwd, temp_dir);

        // With CMakePresets.json -> uses `--preset Debug`
        std::fs::write(temp_dir.join("CMakePresets.json"), "{}").unwrap();
        let (cmd, args, cwd) =
            get_cmake_configure_command(&build_sys, &temp_dir).expect("expected preset configure");
        assert_eq!(cmd, "cmake");
        assert_eq!(args, vec!["--preset", "Debug"]);
        assert_eq!(cwd, temp_dir);

        // Already configured -> None
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::write(build_dir.join("build.ninja"), "").unwrap();
        assert!(get_cmake_configure_command(&build_sys, &temp_dir).is_none());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_resolve_artifact_reports_failed_elf_to_bin_conversion() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_elf_convert_failure");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let debug_dir = temp_dir.join("build").join("Debug");
        std::fs::create_dir_all(&debug_dir).unwrap();

        let elf_path = debug_dir.join("BrokenApp.elf");
        std::fs::write(&elf_path, b"not a valid elf binary").unwrap();

        let build_sys = BuildSystem::CMake {
            cmake_file: temp_dir.join("CMakeLists.txt"),
            build_dir: debug_dir.clone(),
            target: Some("BrokenApp".to_string()),
        };

        match resolve_artifact_for_build_system(&temp_dir, &build_sys) {
            ArtifactResolution::ConversionFailed(failures) => {
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].0, elf_path);
                assert!(
                    !failures[0].1.is_empty(),
                    "conversion error should include diagnostic message"
                );
            }
            other => panic!("Expected ConversionFailed for invalid elf, got {:?}", other),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_resolve_artifact_reports_multiple_failed_elf_conversions() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_multi_elf_convert_failure");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let debug_dir = temp_dir.join("build").join("Debug");
        std::fs::create_dir_all(&debug_dir).unwrap();

        let elf_a = debug_dir.join("Alpha.elf");
        let elf_b = debug_dir.join("Beta.elf");
        std::fs::write(&elf_a, b"not an elf a").unwrap();
        std::fs::write(&elf_b, b"not an elf b").unwrap();

        let build_sys = BuildSystem::CMake {
            cmake_file: temp_dir.join("CMakeLists.txt"),
            build_dir: debug_dir,
            target: None,
        };

        match resolve_artifact_for_build_system(&temp_dir, &build_sys) {
            ArtifactResolution::ConversionFailed(failures) => {
                let paths: Vec<_> = failures.iter().map(|(p, _)| p.clone()).collect();
                assert_eq!(paths, vec![elf_a, elf_b]);
                assert!(failures.iter().all(|(_, msg)| !msg.is_empty()));
            }
            other => panic!(
                "Expected ConversionFailed for invalid elfs, got {:?}",
                other
            ),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
