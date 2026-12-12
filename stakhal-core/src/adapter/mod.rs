pub mod plans;
pub mod stm32;
pub mod traits;
pub mod validate;

pub use plans::{
    BannerSpec, BuildPlan, CommandSpec, FlashPlan, GpioAction, LogicalLine, Parity, Step,
};
pub use stm32::Stm32CubeAdapter;
pub use traits::{
    AdapterError, AdapterProfile, Confidence, DetectionResult, HardwareModel, ProjectAdapter,
};
pub use validate::{validate_flash_plan, validate_regex_pattern, PlanError};
