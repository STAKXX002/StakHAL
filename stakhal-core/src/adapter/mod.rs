pub mod banner;
pub mod manifest;
pub mod plans;
pub mod registry;
pub mod stm32;
pub mod traits;
pub mod validate;

pub use banner::{
    banner_values_match, classify_banner, classify_banner_with_prefixes, extract_banner_value,
    BannerKind,
};
pub use manifest::{
    apply_manifest_to_banner_spec, apply_manifest_to_build_plan, apply_manifest_to_flash_plan,
    load_manifest_from_dir, merge_profile_with_manifest, parse_manifest_str,
    resolve_adapter_with_manifest, resolve_effective_plans, resolve_gitignore_entries,
    resolve_header_path, ManifestBannerConfig, ManifestBuildConfig, ManifestCommand,
    ManifestFlashConfig, ManifestGpioConfig, ManifestHookEntry, ManifestHooksConfig,
    ManifestParseError, ManifestSerialConfig, ManifestSwdGpioConfig, ManifestValidationError,
    ParsedManifest, ProjectManifest, ResolvedAdapterSelection, MANIFEST_FILENAME,
};
pub use plans::{
    BannerSpec, BuildPlan, CommandSpec, FlashPlan, GpioAction, LogicalLine, Parity, Step,
};
pub use registry::{AdapterRegistry, DetectionOutcome};
pub use stm32::{Stm32BuildSystem, Stm32CubeAdapter, STM32_FLASH_BASE_ADDR};
pub use traits::{
    AdapterError, AdapterProfile, Confidence, DetectionResult, HardwareModel, ProjectAdapter,
    SwdGpioConfig,
};
pub use validate::{
    command_uses_serial_port, validate_flash_plan, validate_flash_plan_with_allowlist,
    validate_regex_pattern, PlanError, DEFAULT_SERIAL_ALLOWLIST,
};
