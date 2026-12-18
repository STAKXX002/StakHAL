use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Pure description of an external process invocation.
/// No execution logic belongs in `stakhal-core::adapter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
}

impl CommandSpec {
    /// Construct a `CommandSpec` with empty environment overrides.
    pub fn new(program: impl Into<String>, args: Vec<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: cwd.into(),
            env: BTreeMap::new(),
            timeout_s: None,
        }
    }

    /// Attach a per-command execution timeout in seconds.
    pub fn with_timeout_s(mut self, timeout_s: u64) -> Self {
        self.timeout_s = Some(timeout_s);
        self
    }

    /// Return a human-readable shell-like preview string for console banners.
    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// Ordered pure-data plan describing how to configure and build a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BuildPlan {
    /// Optional pre-build configure invocations (for example unconfigured CMake projects).
    #[serde(default)]
    pub configure_commands: Vec<CommandSpec>,
    /// Ordered build commands to compile the firmware artifact.
    #[serde(default)]
    pub commands: Vec<CommandSpec>,
    /// Expected artifact path globs or concrete relative paths produced by the build.
    #[serde(default)]
    pub artifact_patterns: Vec<String>,
    /// Resolved output build directory, if known.
    #[serde(default)]
    pub build_dir: Option<PathBuf>,
    /// Resolved executable/firmware target name, if known.
    #[serde(default)]
    pub target_name: Option<String>,
    /// Short build system label for UI status/console messages (for example "CMake", "Makefile").
    #[serde(default)]
    pub build_system_name: Option<String>,
}

impl BuildPlan {
    /// Return all configure and build commands in execution order.
    pub fn all_commands_in_order(&self) -> impl Iterator<Item = &CommandSpec> {
        self.configure_commands.iter().chain(self.commands.iter())
    }
}

/// Boot banner matching configuration exposed by an adapter or manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannerSpec {
    /// Accepted serial prefixes (for example `["AA_BUILD:", "STAKHAL_BUILD:"]`).
    pub prefixes: Vec<String>,
    /// Regex pattern expected on the serial port after flash/reset.
    pub pattern: String,
    /// Default wait timeout in milliseconds when awaiting a boot banner.
    pub default_timeout_ms: u32,
}

impl BannerSpec {
    /// Construct a `BannerSpec` with prefixes, regex pattern, and timeout.
    pub fn new(prefixes: Vec<String>, pattern: impl Into<String>, default_timeout_ms: u32) -> Self {
        Self {
            prefixes,
            pattern: pattern.into(),
            default_timeout_ms,
        }
    }
}

/// Serial framing parity mode for `Step::SerialConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Parity {
    None,
    Even,
    Odd,
}

/// Logical control signal controlled during target programming or reset sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LogicalLine {
    Boot0,
    Nrst,
    MotorPower,
}

/// Action driven on a `LogicalLine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GpioAction {
    DriveHigh,
    DriveLow,
    ReleaseInput,
}

/// Single pure-data step inside a `FlashPlan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Command(CommandSpec),
    Gpio {
        line: LogicalLine,
        action: GpioAction,
    },
    Delay {
        ms: u32,
    },
    SerialConfig {
        baud: u32,
        data_bits: u8,
        parity: Parity,
        stop_bits: u8,
    },
    SerialRelease,
    SerialSend {
        text: String,
    },
    PollCommand {
        send: String,
        expect_prefix: String,
        timeout_ms: u32,
        interval_ms: u32,
    },
    ExpectSerial {
        pattern: String,
        timeout_ms: u32,
    },
}

/// Ordered pure-data plan describing how to flash firmware and safely restore target lines.
///
/// Executors MUST always run `cleanup` even when `steps` fails or is aborted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FlashPlan {
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub cleanup: Vec<Step>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before_hooks: Vec<CommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after_hooks: Vec<CommandSpec>,
}

impl FlashPlan {
    /// Return `true` when every step in `steps` and `cleanup` is a host `Step::Command`.
    pub fn is_command_only(&self) -> bool {
        !self.steps.is_empty()
            && self
                .steps
                .iter()
                .chain(self.cleanup.iter())
                .all(|s| matches!(s, Step::Command(_)))
    }

    /// Return `true` when any step in `steps` or `cleanup` drives GPIO hardware lines.
    pub fn has_gpio_steps(&self) -> bool {
        self.steps
            .iter()
            .chain(self.cleanup.iter())
            .any(|s| matches!(s, Step::Gpio { .. }))
    }
}
