pub mod banner;
pub mod manifest;
pub mod plans;
pub mod registry;
pub mod stm32;
pub mod traits;
pub mod validate;

pub use banner::{classify_banner, classify_banner_with_prefixes, BannerKind};
pub use manifest::{
    load_manifest_from_dir, parse_manifest_str, ManifestBannerConfig, ManifestBuildConfig,
    ManifestCommand, ManifestFlashConfig, ManifestGpioConfig, ManifestParseError,
    ManifestSerialConfig, ManifestValidationError, ParsedManifest, ProjectManifest,
    MANIFEST_FILENAME,
};
pub use plans::{
    BannerSpec, BuildPlan, CommandSpec, FlashPlan, GpioAction, LogicalLine, Parity, Step,
};
pub use registry::{AdapterRegistry, DetectionOutcome};
pub use stm32::{Stm32BuildSystem, Stm32CubeAdapter, STM32_FLASH_BASE_ADDR};
pub use traits::{
    AdapterError, AdapterProfile, Confidence, DetectionResult, HardwareModel, ProjectAdapter,
};
pub use validate::{validate_flash_plan, validate_regex_pattern, PlanError};
