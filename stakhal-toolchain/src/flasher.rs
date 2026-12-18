use stakhal_core::adapter::{
    resolve_effective_plans, validate_flash_plan, AdapterProfile, FlashPlan, ProjectAdapter,
    ProjectManifest, Step, Stm32CubeAdapter,
};
use std::path::Path;

pub const STM32_FLASH_BASE_ADDR: &str = stakhal_core::adapter::STM32_FLASH_BASE_ADDR;

/// Resolve and validate the `FlashPlan` for a project using the active adapter + optional manifest.
pub fn build_flash_plan(
    adapter: Option<&dyn ProjectAdapter>,
    manifest: Option<&ProjectManifest>,
    project_dir: &Path,
    probe_serial: Option<&str>,
    artifact_path: &Path,
) -> Result<FlashPlan, String> {
    let profile = AdapterProfile {
        probe_serial: probe_serial.map(str::to_string),
        ..Default::default()
    };
    let stm32 = Stm32CubeAdapter;
    let active: &dyn ProjectAdapter = adapter.unwrap_or(&stm32);
    let (_build, flash, _banner) =
        resolve_effective_plans(active, project_dir, &profile, artifact_path, manifest);
    validate_flash_plan(&flash).map_err(|e| e.to_string())?;
    Ok(flash)
}

/// Construct the arguments for `st-flash write` by delegating to `Stm32CubeAdapter::flash_plan`.
/// Uses `--reset` prior to `write` so st-flash resets the MCU immediately after programming.
pub fn build_flash_command(
    probe_serial: Option<&str>,
    artifact_path: &Path,
) -> (String, Vec<String>) {
    let profile = AdapterProfile {
        probe_serial: probe_serial.map(str::to_string),
        ..Default::default()
    };
    let plan = Stm32CubeAdapter.flash_plan(Path::new("."), &profile, artifact_path);
    plan.steps
        .into_iter()
        .find_map(|s| match s {
            Step::Command(cmd) => Some((cmd.program, cmd.args)),
            _ => None,
        })
        .unwrap_or_else(|| ("st-flash".to_string(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_build_flash_command_without_serial() {
        let path = PathBuf::from("/path/to/build/firmware.bin");
        let (cmd, args) = build_flash_command(None, &path);
        assert_eq!(cmd, "st-flash");
        assert_eq!(
            args,
            vec![
                "--reset".to_string(),
                "write".to_string(),
                "/path/to/build/firmware.bin".to_string(),
                "0x08000000".to_string(),
            ]
        );
    }

    #[test]
    fn test_build_flash_command_with_serial() {
        let path = PathBuf::from("/path/to/build/firmware.bin");
        let (cmd, args) = build_flash_command(Some("003800333433510937363934"), &path);
        assert_eq!(cmd, "st-flash");
        assert_eq!(
            args,
            vec![
                "--serial".to_string(),
                "003800333433510937363934".to_string(),
                "--reset".to_string(),
                "write".to_string(),
                "/path/to/build/firmware.bin".to_string(),
                "0x08000000".to_string(),
            ]
        );
    }
}
