use crate::adapter::plans::{BannerSpec, BuildPlan, CommandSpec, FlashPlan, Step};
use crate::adapter::registry::{AdapterRegistry, DetectionOutcome};
use crate::adapter::traits::{
    AdapterProfile, Confidence, DetectionResult, ProjectAdapter, SwdGpioConfig,
};
use crate::adapter::validate::validate_regex_pattern;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Standard project manifest filename located at a project root.
pub const MANIFEST_FILENAME: &str = "stakhal.toml";

/// Declarative command override entry inside `[build]` or `[flash]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// `[build]` section of `stakhal.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestBuildConfig {
    #[serde(default)]
    pub commands: Vec<ManifestCommand>,
    #[serde(default)]
    pub artifact_glob: Option<String>,
}

/// `[flash]` section of `stakhal.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestFlashConfig {
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub programmer: Option<String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
    #[serde(default)]
    pub commands: Vec<ManifestCommand>,
    #[serde(default)]
    pub probe_serial: Option<String>,
    #[serde(default)]
    pub artifact_glob: Option<String>,
}

/// `[serial]` section of `stakhal.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestSerialConfig {
    #[serde(default)]
    pub port: Option<String>,
    #[serde(default)]
    pub baud: Option<u32>,
}

/// `[gpio]` section of `stakhal.toml` assigning chip and physical line offsets.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestGpioConfig {
    #[serde(default)]
    pub chip: Option<String>,
    #[serde(default)]
    pub boot0: Option<u32>,
    #[serde(default)]
    pub nrst: Option<u32>,
    #[serde(default)]
    pub motor_power: Option<u32>,
}

/// `[swd_gpio]` section of `stakhal.toml` assigning chip and GPIO line numbers for `openocd-gpio`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestSwdGpioConfig {
    #[serde(default)]
    pub chip: Option<i64>,
    #[serde(default)]
    pub swclk: Option<u32>,
    #[serde(default)]
    pub swdio: Option<u32>,
    #[serde(default)]
    pub srst: Option<u32>,
}

/// Declarative hook command entry inside `[hooks].before` or `[hooks].after`.
/// Accepts either a command-line string (e.g. `"systemctl stop nest-api"`) or a `ManifestCommand` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ManifestHookEntry {
    CommandLine(String),
    Spec(ManifestCommand),
}

/// `[hooks]` section of `stakhal.toml` for pre-flash and post-flash host commands.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestHooksConfig {
    #[serde(default)]
    pub before: Vec<ManifestHookEntry>,
    #[serde(default)]
    pub after: Vec<ManifestHookEntry>,
}

/// `[banner]` section of `stakhal.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestBannerConfig {
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub prefixes: Vec<String>,
    #[serde(default)]
    pub regex: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u32>,
}

/// Optional per-repository project manifest (`stakhal.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectManifest {
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub artifact_glob: Option<String>,
    #[serde(default)]
    pub header_path: Option<String>,
    #[serde(default, alias = "gitignore_entries")]
    pub extra_gitignore: Vec<String>,
    #[serde(default)]
    pub build: ManifestBuildConfig,
    #[serde(default)]
    pub flash: ManifestFlashConfig,
    #[serde(default)]
    pub serial: ManifestSerialConfig,
    #[serde(default)]
    pub gpio: ManifestGpioConfig,
    #[serde(default)]
    pub swd_gpio: ManifestSwdGpioConfig,
    #[serde(default)]
    pub hooks: ManifestHooksConfig,
    #[serde(default)]
    pub banner: ManifestBannerConfig,
}

/// Result of parsing `stakhal.toml`, preserving unknown-key warnings cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManifest {
    pub manifest: ProjectManifest,
    pub warnings: Vec<String>,
}

/// Typed validation errors for `stakhal.toml` in the style of `ConfigValidationError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestValidationError {
    EmptyProgram {
        field: String,
    },
    NonexistentAbsolutePath {
        field: String,
        value: String,
    },
    InvalidRegex {
        field: String,
        value: String,
        reason: String,
    },
    UnknownAdapter {
        field: &'static str,
        value: String,
        expected: Vec<String>,
    },
    InvalidFlashMethod {
        field: &'static str,
        value: String,
    },
    InvalidFlashProgrammer {
        field: &'static str,
        value: String,
    },
    ZeroTimeout {
        field: &'static str,
    },
    MissingUartBootloaderField {
        field: &'static str,
    },
    MissingSwdGpioField {
        field: &'static str,
    },
    InvalidSwdGpioChip {
        field: &'static str,
        value: i64,
    },
    DuplicateGpioLine {
        field: &'static str,
        line_offset: u32,
    },
}

impl fmt::Display for ManifestValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestValidationError::EmptyProgram { field } => {
                write!(
                    f,
                    "invalid value for field '{field}': command program must not be empty"
                )
            }
            ManifestValidationError::NonexistentAbsolutePath { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': absolute path does not exist '{value}'"
                )
            }
            ManifestValidationError::InvalidRegex {
                field,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid value for field '{field}': regex '{value}' does not compile ({reason})"
                )
            }
            ManifestValidationError::UnknownAdapter {
                field,
                value,
                expected,
            } => {
                write!(
                    f,
                    "invalid value for field '{field}': unknown adapter '{value}', expected one of {}",
                    expected.join(", ")
                )
            }
            ManifestValidationError::InvalidFlashMethod { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': unsupported flash method '{value}', expected 'swd' or 'uart-bootloader'"
                )
            }
            ManifestValidationError::InvalidFlashProgrammer { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': unsupported flash programmer '{value}', expected 'st-flash', 'openocd-stlink', or 'openocd-gpio'"
                )
            }
            ManifestValidationError::ZeroTimeout { field } => {
                write!(
                    f,
                    "invalid value for field '{field}': timeout must be greater than 0"
                )
            }
            ManifestValidationError::MissingUartBootloaderField { field } => {
                write!(
                    f,
                    "missing required field '{field}' for flash.method 'uart-bootloader'"
                )
            }
            ManifestValidationError::MissingSwdGpioField { field } => {
                write!(
                    f,
                    "missing required field '{field}' for flash.programmer 'openocd-gpio'"
                )
            }
            ManifestValidationError::InvalidSwdGpioChip { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': GPIO chip index {value} must be a non-negative integer"
                )
            }
            ManifestValidationError::DuplicateGpioLine { field, line_offset } => {
                write!(
                    f,
                    "invalid value for field '{field}': GPIO line offset {line_offset} duplicates another assigned pin"
                )
            }
        }
    }
}

impl Error for ManifestValidationError {}

fn check_absolute_glob_or_path(field: &str, raw: &str) -> Result<(), ManifestValidationError> {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Ok(());
    }
    let has_glob = raw.contains('*') || raw.contains('?') || raw.contains('[');
    if has_glob {
        let prefix_str = raw.split(['*', '?', '[']).next().unwrap_or(raw);
        let check_path = if prefix_str.ends_with('/') {
            Path::new(prefix_str)
        } else {
            Path::new(prefix_str)
                .parent()
                .unwrap_or_else(|| Path::new(prefix_str))
        };
        if !check_path.exists() {
            return Err(ManifestValidationError::NonexistentAbsolutePath {
                field: field.to_string(),
                value: raw.to_string(),
            });
        }
    } else if !path.exists() {
        return Err(ManifestValidationError::NonexistentAbsolutePath {
            field: field.to_string(),
            value: raw.to_string(),
        });
    }
    Ok(())
}

fn split_hook_command_line(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in raw.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' if !in_single => {
                escape = true;
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn hook_entry_to_manifest_command(entry: &ManifestHookEntry) -> ManifestCommand {
    match entry {
        ManifestHookEntry::CommandLine(raw) => {
            let mut tokens = split_hook_command_line(raw);
            if tokens.is_empty() {
                ManifestCommand::default()
            } else {
                let program = tokens.remove(0);
                ManifestCommand {
                    program,
                    args: tokens,
                    cwd: None,
                    env: BTreeMap::new(),
                }
            }
        }
        ManifestHookEntry::Spec(cmd) => cmd.clone(),
    }
}

fn validate_hook_list(
    section: &str,
    entries: &[ManifestHookEntry],
) -> Result<(), ManifestValidationError> {
    let cmds: Vec<ManifestCommand> = entries.iter().map(hook_entry_to_manifest_command).collect();
    validate_command_list(section, &cmds)
}

fn validate_command_list(
    section: &str,
    commands: &[ManifestCommand],
) -> Result<(), ManifestValidationError> {
    for (idx, cmd) in commands.iter().enumerate() {
        let prog_field = format!("{section}.commands[{idx}].program");
        if cmd.program.trim().is_empty() {
            return Err(ManifestValidationError::EmptyProgram { field: prog_field });
        }
        let prog_path = Path::new(&cmd.program);
        if prog_path.is_absolute() && !prog_path.exists() {
            return Err(ManifestValidationError::NonexistentAbsolutePath {
                field: prog_field,
                value: cmd.program.clone(),
            });
        }
        if let Some(ref cwd) = cmd.cwd {
            if cwd.is_absolute() && !cwd.exists() {
                return Err(ManifestValidationError::NonexistentAbsolutePath {
                    field: format!("{section}.commands[{idx}].cwd"),
                    value: cwd.display().to_string(),
                });
            }
        }
    }
    Ok(())
}

impl ProjectManifest {
    /// Validate manifest fields against the built-in `AdapterRegistry`.
    pub fn validate(&self) -> Result<(), ManifestValidationError> {
        self.validate_with_registry(&AdapterRegistry::with_builtins())
    }

    /// Validate manifest fields against a provided `AdapterRegistry`.
    pub fn validate_with_registry(
        &self,
        registry: &AdapterRegistry,
    ) -> Result<(), ManifestValidationError> {
        if let Some(ref adapter_id) = self.adapter {
            let trimmed = adapter_id.trim();
            if trimmed.is_empty() || registry.get(trimmed).is_none() {
                return Err(ManifestValidationError::UnknownAdapter {
                    field: "adapter",
                    value: adapter_id.clone(),
                    expected: registry
                        .registered_ids()
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                });
            }
        }

        validate_command_list("build", &self.build.commands)?;
        validate_command_list("flash", &self.flash.commands)?;
        validate_hook_list("hooks.before", &self.hooks.before)?;
        validate_hook_list("hooks.after", &self.hooks.after)?;

        if let Some(ref header_path) = self.header_path {
            let p = Path::new(header_path);
            if p.is_absolute() && !p.exists() {
                return Err(ManifestValidationError::NonexistentAbsolutePath {
                    field: "header_path".to_string(),
                    value: header_path.clone(),
                });
            }
        }

        if let Some(ref g) = self.artifact_glob {
            check_absolute_glob_or_path("artifact_glob", g)?;
        }
        if let Some(ref g) = self.build.artifact_glob {
            check_absolute_glob_or_path("build.artifact_glob", g)?;
        }
        if let Some(ref g) = self.flash.artifact_glob {
            check_absolute_glob_or_path("flash.artifact_glob", g)?;
        }

        if let Some(ref pattern) = self.banner.regex {
            validate_regex_pattern(pattern).map_err(|reason| {
                ManifestValidationError::InvalidRegex {
                    field: "banner.regex".to_string(),
                    value: pattern.clone(),
                    reason,
                }
            })?;
        }
        if self.banner.timeout_ms == Some(0) {
            return Err(ManifestValidationError::ZeroTimeout {
                field: "banner.timeout_ms",
            });
        }

        if let (Some(boot0), Some(nrst)) = (self.gpio.boot0, self.gpio.nrst) {
            if boot0 == nrst {
                return Err(ManifestValidationError::DuplicateGpioLine {
                    field: "gpio.nrst",
                    line_offset: nrst,
                });
            }
        }
        if let Some(motor) = self.gpio.motor_power {
            if self.gpio.boot0 == Some(motor) || self.gpio.nrst == Some(motor) {
                return Err(ManifestValidationError::DuplicateGpioLine {
                    field: "gpio.motor_power",
                    line_offset: motor,
                });
            }
        }

        if self.flash.timeout_s == Some(0) {
            return Err(ManifestValidationError::ZeroTimeout {
                field: "flash.timeout_s",
            });
        }

        if let Some(chip) = self.swd_gpio.chip {
            if chip < 0 {
                return Err(ManifestValidationError::InvalidSwdGpioChip {
                    field: "swd_gpio.chip",
                    value: chip,
                });
            }
        }
        if let (Some(swclk), Some(swdio)) = (self.swd_gpio.swclk, self.swd_gpio.swdio) {
            if swclk == swdio {
                return Err(ManifestValidationError::DuplicateGpioLine {
                    field: "swd_gpio.swdio",
                    line_offset: swdio,
                });
            }
        }
        if let Some(srst) = self.swd_gpio.srst {
            if self.swd_gpio.swclk == Some(srst) || self.swd_gpio.swdio == Some(srst) {
                return Err(ManifestValidationError::DuplicateGpioLine {
                    field: "swd_gpio.srst",
                    line_offset: srst,
                });
            }
        }

        if let Some(ref prog) = self.flash.programmer {
            let norm_prog = prog.trim().to_ascii_lowercase();
            if norm_prog != "st-flash"
                && norm_prog != "openocd-stlink"
                && norm_prog != "openocd-gpio"
            {
                return Err(ManifestValidationError::InvalidFlashProgrammer {
                    field: "flash.programmer",
                    value: prog.clone(),
                });
            }
            if norm_prog == "openocd-gpio" {
                if self.swd_gpio.chip.is_none() {
                    return Err(ManifestValidationError::MissingSwdGpioField {
                        field: "swd_gpio.chip",
                    });
                }
                if self.swd_gpio.swclk.is_none() {
                    return Err(ManifestValidationError::MissingSwdGpioField {
                        field: "swd_gpio.swclk",
                    });
                }
                if self.swd_gpio.swdio.is_none() {
                    return Err(ManifestValidationError::MissingSwdGpioField {
                        field: "swd_gpio.swdio",
                    });
                }
                if self.swd_gpio.srst.is_none() {
                    return Err(ManifestValidationError::MissingSwdGpioField {
                        field: "swd_gpio.srst",
                    });
                }
            }
        }

        if let Some(ref method) = self.flash.method {
            let norm = method.trim().to_ascii_lowercase();
            if norm != "swd" && norm != "uart-bootloader" && self.flash.commands.is_empty() {
                return Err(ManifestValidationError::InvalidFlashMethod {
                    field: "flash.method",
                    value: method.clone(),
                });
            }
            if norm == "uart-bootloader" {
                let port_ok = self
                    .serial
                    .port
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty());
                if !port_ok {
                    return Err(ManifestValidationError::MissingUartBootloaderField {
                        field: "serial.port",
                    });
                }
                if self.gpio.boot0.is_none() {
                    return Err(ManifestValidationError::MissingUartBootloaderField {
                        field: "gpio.boot0",
                    });
                }
                if self.gpio.nrst.is_none() {
                    return Err(ManifestValidationError::MissingUartBootloaderField {
                        field: "gpio.nrst",
                    });
                }
            }
        }

        Ok(())
    }
}

/// Errors that can occur when reading or parsing `stakhal.toml`.
#[derive(thiserror::Error, Debug)]
pub enum ManifestParseError {
    #[error("failed to read manifest '{}': {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse TOML manifest: {0}")]
    Toml(#[from] toml::de::Error),
}

const KNOWN_TOP_KEYS: &[&str] = &[
    "adapter",
    "artifact_glob",
    "header_path",
    "extra_gitignore",
    "gitignore_entries",
    "build",
    "flash",
    "serial",
    "gpio",
    "swd_gpio",
    "hooks",
    "banner",
];
const KNOWN_BUILD_KEYS: &[&str] = &["commands", "artifact_glob"];
const KNOWN_FLASH_KEYS: &[&str] = &[
    "method",
    "programmer",
    "timeout_s",
    "commands",
    "probe_serial",
    "artifact_glob",
];
const KNOWN_SERIAL_KEYS: &[&str] = &["port", "baud"];
const KNOWN_GPIO_KEYS: &[&str] = &["chip", "boot0", "nrst", "motor_power"];
const KNOWN_SWD_GPIO_KEYS: &[&str] = &["chip", "swclk", "swdio", "srst"];
const KNOWN_HOOKS_KEYS: &[&str] = &["before", "after"];
const KNOWN_BANNER_KEYS: &[&str] = &["prefix", "prefixes", "regex", "timeout_ms"];
const KNOWN_COMMAND_KEYS: &[&str] = &["program", "args", "cwd", "env"];

fn check_table_keys(
    table: &toml::map::Map<String, toml::Value>,
    section: Option<&str>,
    known: &[&str],
    warnings: &mut Vec<String>,
) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            let qualified = match section {
                Some(sec) => format!("{sec}.{key}"),
                None => key.clone(),
            };
            warnings.push(format!(
                "unknown key '{qualified}' in stakhal.toml (ignored)"
            ));
        }
    }
}

fn check_command_array_keys(val: &toml::Value, section: &str, warnings: &mut Vec<String>) {
    if let Some(arr) = val.as_array() {
        for (idx, item) in arr.iter().enumerate() {
            if let Some(tbl) = item.as_table() {
                let prefix = format!("{section}[{idx}]");
                check_table_keys(tbl, Some(&prefix), KNOWN_COMMAND_KEYS, warnings);
            }
        }
    }
}

fn collect_unknown_key_warnings(root: &toml::Value) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some(root_table) = root.as_table() else {
        return warnings;
    };

    check_table_keys(root_table, None, KNOWN_TOP_KEYS, &mut warnings);

    if let Some(build_tbl) = root_table.get("build").and_then(|v| v.as_table()) {
        check_table_keys(build_tbl, Some("build"), KNOWN_BUILD_KEYS, &mut warnings);
        if let Some(cmds) = build_tbl.get("commands") {
            check_command_array_keys(cmds, "build.commands", &mut warnings);
        }
    }
    if let Some(flash_tbl) = root_table.get("flash").and_then(|v| v.as_table()) {
        check_table_keys(flash_tbl, Some("flash"), KNOWN_FLASH_KEYS, &mut warnings);
        if let Some(cmds) = flash_tbl.get("commands") {
            check_command_array_keys(cmds, "flash.commands", &mut warnings);
        }
    }
    if let Some(serial_tbl) = root_table.get("serial").and_then(|v| v.as_table()) {
        check_table_keys(serial_tbl, Some("serial"), KNOWN_SERIAL_KEYS, &mut warnings);
    }
    if let Some(gpio_tbl) = root_table.get("gpio").and_then(|v| v.as_table()) {
        check_table_keys(gpio_tbl, Some("gpio"), KNOWN_GPIO_KEYS, &mut warnings);
    }
    if let Some(swd_gpio_tbl) = root_table.get("swd_gpio").and_then(|v| v.as_table()) {
        check_table_keys(
            swd_gpio_tbl,
            Some("swd_gpio"),
            KNOWN_SWD_GPIO_KEYS,
            &mut warnings,
        );
    }
    if let Some(hooks_tbl) = root_table.get("hooks").and_then(|v| v.as_table()) {
        check_table_keys(hooks_tbl, Some("hooks"), KNOWN_HOOKS_KEYS, &mut warnings);
        if let Some(before) = hooks_tbl.get("before") {
            check_command_array_keys(before, "hooks.before", &mut warnings);
        }
        if let Some(after) = hooks_tbl.get("after") {
            check_command_array_keys(after, "hooks.after", &mut warnings);
        }
    }
    if let Some(banner_tbl) = root_table.get("banner").and_then(|v| v.as_table()) {
        check_table_keys(banner_tbl, Some("banner"), KNOWN_BANNER_KEYS, &mut warnings);
    }

    warnings
}

/// Parse a `stakhal.toml` string into `ProjectManifest` plus warnings for unknown keys.
pub fn parse_manifest_str(source: &str) -> Result<ParsedManifest, ManifestParseError> {
    let value: toml::Value = toml::from_str(source)?;
    let warnings = collect_unknown_key_warnings(&value);
    let manifest: ProjectManifest = toml::from_str(source)?;
    Ok(ParsedManifest { manifest, warnings })
}

/// Attempt to load `<project_dir>/stakhal.toml`.
/// Returns `Ok(None)` cleanly if no manifest file exists.
pub fn load_manifest_from_dir(
    project_dir: &Path,
) -> Result<Option<ParsedManifest>, ManifestParseError> {
    let path = project_dir.join(MANIFEST_FILENAME);
    if !path.is_file() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path).map_err(|source| ManifestParseError::Io {
        path: path.clone(),
        source,
    })?;
    parse_manifest_str(&content).map(Some)
}

/// Resolved adapter selection taking an optional `stakhal.toml` `adapter` override into account.
#[derive(Clone)]
pub struct ResolvedAdapterSelection {
    pub adapter: Option<Arc<dyn ProjectAdapter>>,
    pub outcome: DetectionOutcome,
    pub from_manifest_override: bool,
}

/// Resolve the active adapter for `project_dir` applying precedence:
/// `stakhal.toml` (`adapter` override) -> registered adapter detection -> none.
pub fn resolve_adapter_with_manifest(
    registry: &AdapterRegistry,
    project_dir: &Path,
    manifest: Option<&ProjectManifest>,
) -> ResolvedAdapterSelection {
    if let Some(m) = manifest {
        if let Some(ref adapter_id) = m.adapter {
            let trimmed = adapter_id.trim();
            if let Some(adapter) = registry.get(trimmed) {
                let det = adapter
                    .detect(project_dir)
                    .unwrap_or_else(|| DetectionResult {
                        adapter_id: adapter.id().to_string(),
                        display_name: adapter.display_name().to_string(),
                        confidence: Confidence::Certain,
                        evidence: vec![MANIFEST_FILENAME.to_string()],
                        target_hint: None,
                    });
                return ResolvedAdapterSelection {
                    adapter: Some(adapter),
                    outcome: DetectionOutcome::Unique(det),
                    from_manifest_override: true,
                };
            }
        }
    }

    let outcome = registry.detect_outcome(project_dir);
    let adapter = match &outcome {
        DetectionOutcome::Unique(res) => registry.get(&res.adapter_id),
        DetectionOutcome::Ambiguous { .. } | DetectionOutcome::NoneFound => None,
    };

    ResolvedAdapterSelection {
        adapter,
        outcome,
        from_manifest_override: false,
    }
}

/// Merge manifest configuration values onto a caller `AdapterProfile`.
/// Precedence: `stakhal.toml` > caller/adapter defaults.
pub fn merge_profile_with_manifest(
    base: &AdapterProfile,
    manifest: Option<&ProjectManifest>,
) -> AdapterProfile {
    let Some(m) = manifest else {
        return base.clone();
    };

    let manifest_swd_gpio = match (
        m.swd_gpio.chip.and_then(|c| u32::try_from(c).ok()),
        m.swd_gpio.swclk,
        m.swd_gpio.swdio,
        m.swd_gpio.srst,
    ) {
        (Some(chip), Some(swclk), Some(swdio), Some(srst)) => Some(SwdGpioConfig {
            chip,
            swclk,
            swdio,
            srst,
        }),
        _ => None,
    };

    AdapterProfile {
        flash_method: m.flash.method.clone().or_else(|| base.flash_method.clone()),
        flash_programmer: m
            .flash
            .programmer
            .clone()
            .or_else(|| base.flash_programmer.clone()),
        flash_timeout_s: m.flash.timeout_s.or(base.flash_timeout_s),
        swd_gpio: manifest_swd_gpio.or(base.swd_gpio),
        probe_serial: m
            .flash
            .probe_serial
            .clone()
            .or_else(|| base.probe_serial.clone()),
        serial_port: m.serial.port.clone().or_else(|| base.serial_port.clone()),
        serial_baud: m.serial.baud.or(base.serial_baud),
        banner_timeout_ms: m.banner.timeout_ms.or(base.banner_timeout_ms),
        banner_pattern: m
            .banner
            .regex
            .clone()
            .or_else(|| base.banner_pattern.clone()),
        jobs: base.jobs,
        target_override: base.target_override.clone(),
    }
}

fn expand_manifest_arg(
    raw: &str,
    project_dir: &Path,
    artifact: Option<&Path>,
    profile: &AdapterProfile,
) -> String {
    let jobs = profile.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    });
    let mut s = raw
        .replace("{PROJECT_DIR}", &project_dir.display().to_string())
        .replace("{JOBS}", &jobs.to_string());
    if let Some(art) = artifact {
        s = s.replace("{ARTIFACT}", &art.display().to_string());
    }
    if let Some(ref port) = profile.serial_port {
        s = s.replace("{SERIAL_PORT}", port);
    }
    if let Some(baud) = profile.serial_baud {
        s = s.replace("{SERIAL_BAUD}", &baud.to_string());
    }
    if let Some(ref serial) = profile.probe_serial {
        s = s.replace("{PROBE_SERIAL}", serial);
    }
    s
}

fn manifest_cmd_to_spec(
    cmd: &ManifestCommand,
    project_dir: &Path,
    artifact: Option<&Path>,
    profile: &AdapterProfile,
) -> CommandSpec {
    let cwd = match &cmd.cwd {
        Some(p) if p.is_absolute() => p.clone(),
        Some(p) => project_dir.join(p),
        None => project_dir.to_path_buf(),
    };
    let args = cmd
        .args
        .iter()
        .map(|arg| expand_manifest_arg(arg, project_dir, artifact, profile))
        .collect();
    CommandSpec {
        program: cmd.program.clone(),
        args,
        cwd,
        env: cmd.env.clone(),
        timeout_s: None,
    }
}

/// Apply `stakhal.toml` overrides on top of an adapter's base `BuildPlan`.
pub fn apply_manifest_to_build_plan(
    mut base: BuildPlan,
    manifest: Option<&ProjectManifest>,
    project_dir: &Path,
    profile: &AdapterProfile,
) -> BuildPlan {
    let Some(m) = manifest else {
        return base;
    };

    if !m.build.commands.is_empty() {
        base.configure_commands.clear();
        base.commands = m
            .build
            .commands
            .iter()
            .map(|c| manifest_cmd_to_spec(c, project_dir, None, profile))
            .collect();
        base.build_system_name = Some("Manifest".to_string());
    }

    if let Some(glob) = m
        .artifact_glob
        .as_ref()
        .or(m.build.artifact_glob.as_ref())
        .or(m.flash.artifact_glob.as_ref())
    {
        base.artifact_patterns = vec![glob.clone()];
    }

    base
}

/// Apply `stakhal.toml` overrides on top of an adapter's base `FlashPlan`.
pub fn apply_manifest_to_flash_plan(
    mut base: FlashPlan,
    manifest: Option<&ProjectManifest>,
    project_dir: &Path,
    artifact: &Path,
    profile: &AdapterProfile,
) -> FlashPlan {
    let Some(m) = manifest else {
        return base;
    };

    let before_hooks: Vec<CommandSpec> = m
        .hooks
        .before
        .iter()
        .map(hook_entry_to_manifest_command)
        .map(|c| manifest_cmd_to_spec(&c, project_dir, Some(artifact), profile))
        .collect();
    let after_hooks: Vec<CommandSpec> = m
        .hooks
        .after
        .iter()
        .map(hook_entry_to_manifest_command)
        .map(|c| manifest_cmd_to_spec(&c, project_dir, Some(artifact), profile))
        .collect();

    if !m.flash.commands.is_empty() {
        let default_timeout = if profile
            .flash_programmer
            .as_deref()
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("openocd-gpio"))
        {
            180
        } else {
            60
        };
        let timeout_s = profile.flash_timeout_s.unwrap_or(default_timeout);
        let steps = m
            .flash
            .commands
            .iter()
            .map(|c| {
                let mut spec = manifest_cmd_to_spec(c, project_dir, Some(artifact), profile);
                spec.timeout_s = Some(timeout_s);
                Step::Command(spec)
            })
            .collect();
        return FlashPlan {
            steps,
            cleanup: Vec::new(),
            before_hooks,
            after_hooks,
        };
    }

    base.before_hooks = before_hooks;
    base.after_hooks = after_hooks;
    base
}

/// Apply `stakhal.toml` `[banner]` overrides on top of an adapter's base `BannerSpec`.
pub fn apply_manifest_to_banner_spec(
    mut base: BannerSpec,
    manifest: Option<&ProjectManifest>,
) -> BannerSpec {
    let Some(m) = manifest else {
        return base;
    };

    let mut prefixes = Vec::new();
    if let Some(ref p) = m.banner.prefix {
        if !p.trim().is_empty() {
            prefixes.push(p.clone());
        }
    }
    for p in &m.banner.prefixes {
        if !p.trim().is_empty() && !prefixes.contains(p) {
            prefixes.push(p.clone());
        }
    }
    if !prefixes.is_empty() {
        base.prefixes = prefixes;
    }

    if let Some(ref regex) = m.banner.regex {
        base.pattern = regex.clone();
    }
    if let Some(timeout_ms) = m.banner.timeout_ms {
        base.default_timeout_ms = timeout_ms;
    }

    base
}

/// Resolve the build-info header output path with manifest precedence (`header_path` > default).
pub fn resolve_header_path(
    default_path: PathBuf,
    manifest: Option<&ProjectManifest>,
    project_dir: &Path,
) -> PathBuf {
    if let Some(ref rel_or_abs) = manifest.and_then(|m| m.header_path.as_ref()) {
        let p = Path::new(rel_or_abs);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            project_dir.join(p)
        }
    } else {
        default_path
    }
}

/// Append manifest `extra_gitignore` entries without removing adapter defaults.
pub fn resolve_gitignore_entries(
    mut default_entries: Vec<String>,
    manifest: Option<&ProjectManifest>,
) -> Vec<String> {
    if let Some(m) = manifest {
        for entry in &m.extra_gitignore {
            if !entry.trim().is_empty() && !default_entries.contains(entry) {
                default_entries.push(entry.clone());
            }
        }
    }
    default_entries
}

/// Convenience helper computing effective `BuildPlan`, `FlashPlan`, and `BannerSpec`
/// with precedence `stakhal.toml` > adapter defaults > built-ins.
pub fn resolve_effective_plans(
    adapter: &dyn ProjectAdapter,
    project_dir: &Path,
    profile: &AdapterProfile,
    artifact: &Path,
    manifest: Option<&ProjectManifest>,
) -> (BuildPlan, FlashPlan, BannerSpec) {
    let eff_profile = merge_profile_with_manifest(profile, manifest);
    let base_build = adapter.build_plan(project_dir, &eff_profile);
    let base_flash = adapter.flash_plan(project_dir, &eff_profile, artifact);
    let base_banner = adapter.banner_spec();

    (
        apply_manifest_to_build_plan(base_build, manifest, project_dir, &eff_profile),
        apply_manifest_to_flash_plan(base_flash, manifest, project_dir, artifact, &eff_profile),
        apply_manifest_to_banner_spec(base_banner, manifest),
    )
}
