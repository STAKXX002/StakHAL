use serde::{Deserialize, Serialize};
use stakhal_core::adapter::{BannerKind, Parity, PlanError, DEFAULT_SERIAL_ALLOWLIST};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Thread-safe cooperative cancellation token for plan execution.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Exit status returned by a [`super::traits::CommandRunner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandExitStatus {
    pub success: bool,
    pub code: Option<i32>,
}

impl CommandExitStatus {
    pub fn ok() -> Self {
        Self {
            success: true,
            code: Some(0),
        }
    }

    pub fn failed(code: Option<i32>) -> Self {
        Self {
            success: false,
            code,
        }
    }
}

/// Serial port configuration passed to [`super::traits::SerialBackend::open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialSettings {
    pub port: String,
    pub baud: u32,
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: u8,
}

/// Physical voltage level driven on a GPIO line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpioLevel {
    Low,
    High,
}

/// Output stream source for command output events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// Hook lifecycle phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPhase {
    Before,
    After,
}

/// Serial traffic direction for structured log events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SerialDirection {
    Tx,
    Rx,
}

/// Structured execution event emitted to an [`EventSink`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ExecEvent {
    PlanStarted {
        total_steps: usize,
        cleanup_steps: usize,
        before_hooks: usize,
        after_hooks: usize,
    },
    HookStarted {
        phase: HookPhase,
        index: usize,
        command: String,
    },
    HookFinished {
        phase: HookPhase,
        index: usize,
        command: String,
        success: bool,
        elapsed_ms: u64,
    },
    StepStarted {
        index: usize,
        in_cleanup: bool,
        description: String,
    },
    StepFinished {
        index: usize,
        in_cleanup: bool,
        description: String,
        success: bool,
        elapsed_ms: u64,
    },
    CommandOutput {
        stream: OutputStream,
        line: String,
    },
    SerialLine {
        direction: SerialDirection,
        line: String,
    },
    FlashAttempt {
        attempt: u32,
        max_attempts: u32,
        method: String,
    },
    BannerCaptured {
        line: String,
        kind: BannerKind,
    },
    FlashSkippedAsCurrent {
        banner: String,
    },
    PlanFinished {
        success: bool,
        elapsed_ms: u64,
    },
}

/// Receiver for structured execution events.
pub trait EventSink {
    fn emit(&mut self, event: ExecEvent);
}

/// Event sink that discards all events.
#[derive(Debug, Default)]
pub struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit(&mut self, _event: ExecEvent) {}
}

/// Event sink that records all emitted events in order.
#[derive(Debug, Default)]
pub struct VecEventSink {
    pub events: Vec<ExecEvent>,
}

impl EventSink for VecEventSink {
    fn emit(&mut self, event: ExecEvent) {
        self.events.push(event);
    }
}

/// Event sink backed by a caller closure.
pub struct FnEventSink<F>(pub F);

impl<F: FnMut(ExecEvent)> EventSink for FnEventSink<F> {
    fn emit(&mut self, event: ExecEvent) {
        (self.0)(event);
    }
}

/// Typed errors returned by the headless flash plan executor and serial/GPIO helpers.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    #[error("invalid flash plan: {0}")]
    InvalidPlan(#[from] PlanError),

    #[error("serial command '{command}' is not allowed by safety policy")]
    CommandNotAllowed { command: String },

    #[error("flash lock '{path}' is already held by another process: {message}")]
    LockHeld { path: PathBuf, message: String },

    #[error("flashing failed after {attempts} attempt(s) (target may be unbootable: {may_be_unbootable}): {message}")]
    FlashFailed {
        may_be_unbootable: bool,
        attempts: u32,
        message: String,
    },

    #[error("UART bootloader flash interrupted after write started (must not retry): {message}")]
    FlashInterrupted { message: String },

    #[error("firmware did not answer '{command}' within {timeout_ms} ms")]
    FirmwareUnresponsive { command: String, timeout_ms: u64 },

    #[error("step '{step}' timed out after {timeout_ms} ms")]
    StepTimeout { step: String, timeout_ms: u64 },

    #[error("execution cancelled")]
    Cancelled,

    #[error("required cargo feature '{feature}' is disabled: {message}")]
    FeatureDisabled {
        feature: &'static str,
        message: String,
    },

    #[error("command '{program}' failed (exit code {code:?}): {message}")]
    CommandFailed {
        program: String,
        code: Option<i32>,
        message: String,
    },

    #[error("hook ({phase:?}) '{command}' failed: {message}")]
    HookFailed {
        phase: HookPhase,
        command: String,
        message: String,
    },

    #[error("serial error: {0}")]
    SerialError(String),

    #[error("GPIO error: {0}")]
    GpioError(String),

    #[error("I/O error: {0}")]
    Io(String),
}

/// Summary report returned when `execute_flash_plan` completes successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecReport {
    pub steps_executed: usize,
    pub cleanup_executed: usize,
    pub before_hooks_executed: usize,
    pub after_hooks_executed: usize,
    pub flash_attempts: u32,
    pub preflight_banner: Option<String>,
    pub post_flash_banner: Option<String>,
    pub post_flash_banner_kind: Option<BannerKind>,
    pub skipped_as_current: bool,
    pub elapsed_ms: u64,
}

/// Default serial command allowlist (`STOP`, `BUILD`, `STAGE`, `POS`).
pub fn default_serial_allowlist() -> Vec<String> {
    DEFAULT_SERIAL_ALLOWLIST
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}
