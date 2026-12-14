use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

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
    pub banner: ManifestBannerConfig,
}

/// Result of parsing `stakhal.toml`, preserving unknown-key warnings cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManifest {
    pub manifest: ProjectManifest,
    pub warnings: Vec<String>,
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
    "banner",
];
const KNOWN_BUILD_KEYS: &[&str] = &["commands", "artifact_glob"];
const KNOWN_FLASH_KEYS: &[&str] = &["method", "commands", "probe_serial", "artifact_glob"];
const KNOWN_SERIAL_KEYS: &[&str] = &["port", "baud"];
const KNOWN_GPIO_KEYS: &[&str] = &["chip", "boot0", "nrst", "motor_power"];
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
