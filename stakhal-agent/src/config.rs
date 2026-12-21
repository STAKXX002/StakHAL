use minisign_verify::PublicKey;
use serde::{Deserialize, Serialize};
use stakhal_core::adapter::load_manifest_from_dir;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/stakhal-agent/config.toml";
pub const GITHUB_TOKEN_ENV: &str = "STAKHAL_AGENT_GITHUB_TOKEN";

pub const DEFAULT_ALLOWED_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
pub const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
pub const DEFAULT_MAX_FIRMWARE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file '{}': {source}", path.display())]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("invalid config field '{field}': {message}")]
    Validation {
        field: &'static str,
        message: String,
    },
    #[error("failed to read public key file '{}': {source}", path.display())]
    PublicKeyIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("refusing to start with placeholder public key in '{}'", path.display())]
    PlaceholderPublicKey { path: PathBuf },
    #[error("failed to parse minisign public key '{}': {message}", path.display())]
    InvalidPublicKey { path: PathBuf, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub source: SourceConfig,
    pub trust: TrustConfig,
    pub paths: PathsConfig,
    pub policy: PolicyConfig,
    pub gate: GateConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceConfig {
    pub repo: String,
    pub poll_interval_s: u64,
    pub allow_prerelease: bool,
    pub allowed_hosts: Vec<String>,
    pub request_timeout_s: u64,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            repo: "STAKXX002/AA_NS_STM32".to_string(),
            poll_interval_s: 600,
            allow_prerelease: false,
            allowed_hosts: DEFAULT_ALLOWED_HOSTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            request_timeout_s: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrustConfig {
    pub public_key_file: PathBuf,
    pub mcu: String,
    pub preset: String,
    pub max_firmware_bytes: u64,
}

impl Default for TrustConfig {
    fn default() -> Self {
        Self {
            public_key_file: PathBuf::from("/etc/stakhal-agent/minisign.pub"),
            mcu: "STM32F446RET6".to_string(),
            preset: "Release".to_string(),
            max_firmware_bytes: DEFAULT_MAX_FIRMWARE_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PathsConfig {
    pub state_dir: PathBuf,
    pub cli: PathBuf,
    pub project_dir: PathBuf,
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from("/var/lib/stakhal-agent"),
            cli: PathBuf::from("/usr/local/bin/stakhal-cli"),
            project_dir: PathBuf::from("/etc/stakhal-agent/project"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PolicyMode {
    #[default]
    Manual,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    pub mode: PolicyMode,
    pub allow_downgrade: bool,
    pub replace_dev_builds: bool,
    pub require_last_good: bool,
    pub max_blocked_retries: u32,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            mode: PolicyMode::Manual,
            allow_downgrade: false,
            replace_dev_builds: false,
            require_last_good: true,
            max_blocked_retries: 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct GateConfig {
    pub command: Vec<String>,
}

impl AgentConfig {
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_str(&raw)
    }

    pub fn parse_str(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_repo(&self.source.repo)?;
        if self.source.poll_interval_s == 0 {
            return Err(ConfigError::Validation {
                field: "source.poll_interval_s",
                message: "must be greater than 0".to_string(),
            });
        }
        if self.source.request_timeout_s == 0 {
            return Err(ConfigError::Validation {
                field: "source.request_timeout_s",
                message: "must be greater than 0".to_string(),
            });
        }
        if self.source.allowed_hosts.is_empty() {
            return Err(ConfigError::Validation {
                field: "source.allowed_hosts",
                message: "must contain at least one allowed host".to_string(),
            });
        }
        for host in &self.source.allowed_hosts {
            validate_host(host)?;
        }

        require_non_empty("trust.mcu", &self.trust.mcu)?;
        require_non_empty("trust.preset", &self.trust.preset)?;
        require_non_empty_path("trust.public_key_file", &self.trust.public_key_file)?;
        if self.trust.max_firmware_bytes == 0 {
            return Err(ConfigError::Validation {
                field: "trust.max_firmware_bytes",
                message: "must be greater than 0".to_string(),
            });
        }

        require_non_empty_path("paths.state_dir", &self.paths.state_dir)?;
        require_non_empty_path("paths.cli", &self.paths.cli)?;
        require_non_empty_path("paths.project_dir", &self.paths.project_dir)?;

        if self.policy.max_blocked_retries == 0 {
            return Err(ConfigError::Validation {
                field: "policy.max_blocked_retries",
                message: "must be at least 1".to_string(),
            });
        }

        if let Some(program) = self.gate.command.first() {
            if program.trim().is_empty() {
                return Err(ConfigError::Validation {
                    field: "gate.command",
                    message: "command executable must not be empty".to_string(),
                });
            }
            for arg in &self.gate.command {
                if arg.contains('\0') {
                    return Err(ConfigError::Validation {
                        field: "gate.command",
                        message: "arguments must not contain NUL bytes".to_string(),
                    });
                }
            }
        }

        Ok(())
    }

    pub fn load_public_key(&self) -> Result<PublicKey, ConfigError> {
        load_public_key_file(&self.trust.public_key_file)
    }

    /// Resolve the board serial port and baud rate from `<project_dir>/stakhal.toml`,
    /// falling back to `/dev/serial0` at `115200`.
    pub fn resolve_serial_target(&self) -> (String, u32) {
        if let Ok(Some(parsed)) = load_manifest_from_dir(&self.paths.project_dir) {
            let port = parsed
                .manifest
                .serial
                .port
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("/dev/serial0")
                .to_string();
            let baud = parsed.manifest.serial.baud.unwrap_or(115_200);
            return (port, baud);
        }
        ("/dev/serial0".to_string(), 115_200)
    }

    /// Resolve the flash programmer from `<project_dir>/stakhal.toml`,
    /// falling back to `"st-flash"`.
    pub fn resolve_flash_programmer(&self) -> String {
        if let Ok(Some(parsed)) = load_manifest_from_dir(&self.paths.project_dir) {
            if let Some(prog) = parsed
                .manifest
                .flash
                .programmer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return prog.to_string();
            }
        }
        "st-flash".to_string()
    }
}

/// Load and validate a minisign public key from disk, refusing placeholder keys.
pub fn load_public_key_file(path: &Path) -> Result<PublicKey, ConfigError> {
    let raw = fs::read_to_string(path).map_err(|source| ConfigError::PublicKeyIo {
        path: path.to_path_buf(),
        source,
    })?;
    parse_public_key_str(path, &raw)
}

pub fn parse_public_key_str(path: &Path, raw: &str) -> Result<PublicKey, ConfigError> {
    if raw.to_ascii_uppercase().contains("PLACEHOLDER") {
        return Err(ConfigError::PlaceholderPublicKey {
            path: path.to_path_buf(),
        });
    }
    PublicKey::decode(raw.trim()).map_err(|e| ConfigError::InvalidPublicKey {
        path: path.to_path_buf(),
        message: e.to_string(),
    })
}

/// Read the optional GitHub token from `STAKHAL_AGENT_GITHUB_TOKEN` (never persisted or logged).
pub fn github_token_from_env() -> Option<String> {
    std::env::var(GITHUB_TOKEN_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn require_non_empty(field: &'static str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError::Validation {
            field,
            message: "must not be empty".to_string(),
        });
    }
    Ok(())
}

fn require_non_empty_path(field: &'static str, path: &Path) -> Result<(), ConfigError> {
    if path.as_os_str().is_empty() {
        return Err(ConfigError::Validation {
            field,
            message: "must not be empty".to_string(),
        });
    }
    Ok(())
}

fn validate_repo(repo: &str) -> Result<(), ConfigError> {
    let trimmed = repo.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        return Err(ConfigError::Validation {
            field: "source.repo",
            message: "must be in 'owner/repo' format".to_string(),
        });
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(name) || name.contains('/') {
        return Err(ConfigError::Validation {
            field: "source.repo",
            message: "invalid characters or extra '/' in 'owner/repo'".to_string(),
        });
    }
    Ok(())
}

fn validate_host(host: &str) -> Result<(), ConfigError> {
    let h = host.trim();
    if h.is_empty()
        || h.contains("://")
        || h.contains('/')
        || h.contains('*')
        || h.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(ConfigError::Validation {
            field: "source.allowed_hosts",
            message: format!("invalid host entry '{host}'"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_manual() {
        let cfg = AgentConfig::default();
        cfg.validate().unwrap();
        assert_eq!(cfg.policy.mode, PolicyMode::Manual);
        assert!(cfg.policy.require_last_good);
        assert!(!cfg.policy.allow_downgrade);
        assert!(!cfg.policy.replace_dev_builds);
        assert_eq!(cfg.trust.max_firmware_bytes, 524_288);
    }

    #[test]
    fn rejects_invalid_config_fields_with_typed_errors() {
        let bad_repo = "[source]\nrepo = \"not-a-repo\"\n";
        let err = AgentConfig::parse_str(bad_repo).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::Validation {
                field: "source.repo",
                ..
            }
        ));

        let bad_poll = "[source]\npoll_interval_s = 0\n";
        let err = AgentConfig::parse_str(bad_poll).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::Validation {
                field: "source.poll_interval_s",
                ..
            }
        ));

        let bad_host = "[source]\nallowed_hosts = [\"https://github.com\"]\n";
        let err = AgentConfig::parse_str(bad_host).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::Validation {
                field: "source.allowed_hosts",
                ..
            }
        ));

        let bad_mode = "[policy]\nmode = \"yolo\"\n";
        let err = AgentConfig::parse_str(bad_mode).unwrap_err();
        assert!(matches!(err, ConfigError::Toml(_)));

        let bad_gate = "[gate]\ncommand = [\"\"]\n";
        let err = AgentConfig::parse_str(bad_gate).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::Validation {
                field: "gate.command",
                ..
            }
        ));
    }

    #[test]
    fn refuses_placeholder_or_unparsable_public_key() {
        let tmp = tempfile::tempdir().unwrap();
        let placeholder = tmp.path().join("placeholder.pub");
        fs::write(
            &placeholder,
            "untrusted comment: PLACEHOLDER public key\nRWSM41FwTFaKiie69emQAEnmHXB6CC8LuQH+ALDrATJKMliW+h4qCyL0\n",
        )
        .unwrap();
        let err = load_public_key_file(&placeholder).unwrap_err();
        assert!(matches!(err, ConfigError::PlaceholderPublicKey { .. }));

        let corrupt = tmp.path().join("corrupt.pub");
        fs::write(&corrupt, "not a valid key").unwrap();
        let err = load_public_key_file(&corrupt).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidPublicKey { .. }));

        let fixture_pub = Path::new("tests/fixtures/v0.1.0/minisign.pub");
        assert!(load_public_key_file(fixture_pub).is_ok());
    }
}
