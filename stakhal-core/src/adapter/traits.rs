use crate::adapter::plans::{BannerSpec, BuildPlan, FlashPlan};
use crate::adapter::validate::PlanError;
use crate::ioc::discovery::DiscoveryError;
use crate::ir::schema::{Project, ProjectLoadError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Detection certainty level reported by a `ProjectAdapter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Confidence {
    Weak,
    Likely,
    Certain,
}

impl Confidence {
    /// Human-readable label for UI badges and logs.
    pub fn as_str(&self) -> &'static str {
        match self {
            Confidence::Weak => "Weak",
            Confidence::Likely => "Likely",
            Confidence::Certain => "Certain",
        }
    }
}

/// Detection outcome produced by `ProjectAdapter::detect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectionResult {
    pub adapter_id: String,
    pub display_name: String,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
    /// Optional platform/target variant hint resolved during detection (for example `AA_NS_STM32`).
    #[serde(default)]
    pub target_hint: Option<String>,
}

/// GPIO chip and line offsets for `openocd-gpio` bit-banged SWD programming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SwdGpioConfig {
    pub chip: u32,
    pub swclk: u32,
    pub swdio: u32,
    pub srst: u32,
}

/// Profile parameters supplied to pure-data `build_plan` and `flash_plan` builders.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AdapterProfile {
    /// Flash method selector (for STM32: `"swd"` default or `"uart-bootloader"`).
    pub flash_method: Option<String>,
    /// SWD programmer selector (`"st-flash"` default, `"openocd-stlink"`, or `"openocd-gpio"`).
    pub flash_programmer: Option<String>,
    /// Optional flash command timeout override in seconds.
    pub flash_timeout_s: Option<u64>,
    /// Optional GPIO pin mapping for `openocd-gpio`.
    pub swd_gpio: Option<SwdGpioConfig>,
    /// Optional SWD probe serial number (e.g. ST-Link `--serial`).
    pub probe_serial: Option<String>,
    /// Optional serial device path for UART bootloader flashing or banner verification.
    pub serial_port: Option<String>,
    /// Optional baud rate override.
    pub serial_baud: Option<u32>,
    /// Timeout in milliseconds for `Step::ExpectSerial`.
    pub banner_timeout_ms: Option<u32>,
    /// Override regex pattern for `Step::ExpectSerial`.
    pub banner_pattern: Option<String>,
    /// Optional explicit `-j<N>` job count for parallel make builds.
    pub jobs: Option<usize>,
    /// Optional target platform override (e.g. `"AA_NS_STM32"`).
    pub target_override: Option<String>,
}

/// Loaded hardware configuration and source IR returned by an adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareModel {
    pub adapter_id: String,
    pub display_name: String,
    pub ioc_path: Option<PathBuf>,
    pub main_c_path: Option<PathBuf>,
    pub project: Project,
}

/// Errors returned by adapter operations.
#[derive(thiserror::Error, Debug)]
pub enum AdapterError {
    #[error("project discovery failed: {0}")]
    Discovery(#[from] DiscoveryError),
    #[error("project load failed: {0}")]
    ProjectLoad(#[from] ProjectLoadError),
    #[error("unsupported flash method '{0}' for adapter '{1}'")]
    UnsupportedFlashMethod(String, String),
    #[error("adapter plan validation failed: {0}")]
    InvalidPlan(#[from] PlanError),
    #[error("{0}")]
    Message(String),
}

/// Ecosystem-agnostic project adapter interface producing pure-data build/flash plans.
pub trait ProjectAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn detect(&self, project_dir: &Path) -> Option<DetectionResult>;
    fn load_hardware_model(&self, project_dir: &Path) -> Result<HardwareModel, AdapterError>;
    fn build_plan(&self, project_dir: &Path, profile: &AdapterProfile) -> BuildPlan;
    fn flash_plan(
        &self,
        project_dir: &Path,
        profile: &AdapterProfile,
        artifact: &Path,
    ) -> FlashPlan;
    fn banner_spec(&self) -> BannerSpec;
}
