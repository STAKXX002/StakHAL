use crate::adapter::plans::{BannerSpec, BuildPlan, FlashPlan};
use crate::adapter::traits::{
    AdapterError, AdapterProfile, Confidence, DetectionResult, HardwareModel, ProjectAdapter,
};
use crate::ioc::discovery::discover_project_files;
use crate::ir::schema::load_project;
use crate::target::{detect_target_from_project_dir, Target};
use std::fs;
use std::path::Path;

/// STM32CubeMX project adapter wrapping existing target detection, `.ioc` parsing,
/// and Make/CMake/Ninja + SWD (`st-flash`) / UART ROM bootloader (`stm32flash`) plans.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stm32CubeAdapter;

impl Stm32CubeAdapter {
    pub const ID: &'static str = "stm32-cube";
    pub const DISPLAY_NAME: &'static str = "STM32CubeMX Firmware";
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

        // Weak signal: standalone Makefile or CMakeLists.txt referencing STM32 / arm-none-eabi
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

    fn build_plan(&self, _project_dir: &Path, _profile: &AdapterProfile) -> BuildPlan {
        BuildPlan::default()
    }

    fn flash_plan(
        &self,
        _project_dir: &Path,
        _profile: &AdapterProfile,
        _artifact: &Path,
    ) -> FlashPlan {
        FlashPlan::default()
    }

    fn banner_spec(&self) -> BannerSpec {
        BannerSpec::new(
            vec!["AA_BUILD:".to_string(), "STAKHAL_BUILD:".to_string()],
            r"(AA_BUILD|STAKHAL_BUILD):\s+\S+",
            5000,
        )
    }
}
