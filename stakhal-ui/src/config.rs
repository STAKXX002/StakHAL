use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValidationError {
    InvalidTarget {
        field: &'static str,
        value: String,
        expected: &'static str,
    },
    InvalidProjectDir {
        field: &'static str,
        value: String,
    },
    InvalidBranch {
        field: &'static str,
        value: String,
    },
}

impl fmt::Display for ConfigValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigValidationError::InvalidTarget {
                field,
                value,
                expected,
            } => {
                write!(
                    f,
                    "invalid value for field '{field}': unknown target '{value}', expected one of {expected}"
                )
            }
            ConfigValidationError::InvalidProjectDir { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': project directory does not exist '{value}'"
                )
            }
            ConfigValidationError::InvalidBranch { field, value } => {
                write!(
                    f,
                    "invalid value for field '{field}': invalid git branch name '{value}'"
                )
            }
        }
    }
}

impl Error for ConfigValidationError {}

fn is_valid_branch_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('-')
        || name.starts_with('.')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
    {
        return false;
    }
    !name.chars().any(|c| {
        c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct AppConfig {
    pub project_dir: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_branches: BTreeMap<String, String>,
}

impl AppConfig {
    /// Validate config values, naming the offending field on error.
    pub fn validate(&self) -> Result<(), ConfigValidationError> {
        if let Some(ref tgt) = self.target {
            if stakhal_core::target::TargetDefinition::from_name(tgt).is_none() {
                return Err(ConfigValidationError::InvalidTarget {
                    field: "target",
                    value: tgt.clone(),
                    expected: "AA_NS_STM, AA_NS_STM32",
                });
            }
        }
        for (dir, branch) in &self.project_branches {
            if dir.trim().is_empty() {
                return Err(ConfigValidationError::InvalidProjectDir {
                    field: "project_branches",
                    value: dir.clone(),
                });
            }
            if !is_valid_branch_name(branch) {
                return Err(ConfigValidationError::InvalidBranch {
                    field: "project_branches",
                    value: branch.clone(),
                });
            }
        }
        Ok(())
    }
}

pub fn get_config_file_path() -> Option<PathBuf> {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(gtk4::glib::user_config_dir);
    Some(config_dir.join("stakhal").join("last_project.json"))
}

fn get_legacy_config_file_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|val| !val.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("stakhal")
            .join("last_project.json"),
    )
}

fn read_validated_config(path: &std::path::Path) -> Result<AppConfig, String> {
    let content = fs::read_to_string(path).map_err(|err| {
        format!(
            "Failed to read config '{}': {err}. Using defaults.",
            path.display()
        )
    })?;
    let config = serde_json::from_str::<AppConfig>(&content).map_err(|err| {
        format!(
            "Failed to parse config '{}': {err}. Using defaults.",
            path.display()
        )
    })?;
    config.validate().map_err(|err| {
        format!(
            "Saved config '{}' failed validation ({err}). Using defaults.",
            path.display()
        )
    })?;
    Ok(config)
}

fn write_config_to_path(path: &std::path::Path, config: &AppConfig) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(config) {
        let _ = fs::write(path, json);
    }
}

pub fn load_app_config_with_warning() -> (AppConfig, Option<String>) {
    let Some(config_path) = get_config_file_path() else {
        return (AppConfig::default(), None);
    };

    if config_path.exists() {
        return match read_validated_config(&config_path) {
            Ok(config) => (config, None),
            Err(warning) => {
                eprintln!("[CONFIG WARNING] {warning}");
                (AppConfig::default(), Some(warning))
            }
        };
    }

    if let Some(legacy_path) = get_legacy_config_file_path() {
        if legacy_path != config_path && legacy_path.exists() {
            return match read_validated_config(&legacy_path) {
                Ok(config) => {
                    // Migrate legacy config once so subsequent loads use the XDG path.
                    write_config_to_path(&config_path, &config);
                    (config, None)
                }
                Err(warning) => {
                    eprintln!("[CONFIG WARNING] {warning}");
                    (AppConfig::default(), Some(warning))
                }
            };
        }
    }

    (AppConfig::default(), None)
}

pub fn load_app_config() -> AppConfig {
    load_app_config_with_warning().0
}

pub fn save_app_config(dir: &str) {
    save_app_config_with_target(dir, None);
}

pub fn save_app_config_with_target(dir: &str, target: Option<String>) {
    if let Some(config_path) = get_config_file_path() {
        let mut config = if config_path.exists() {
            read_validated_config(&config_path).unwrap_or_default()
        } else {
            AppConfig::default()
        };
        config.project_dir = Some(dir.to_string());
        if target.is_some() {
            config.target = target;
        }
        write_config_to_path(&config_path, &config);
    }
}

/// Record the active git branch for `dir` in `AppConfig.project_branches` if valid.
pub fn save_project_branch(dir: &str, branch: &str) {
    let dir_trimmed = dir.trim();
    let branch_trimmed = branch.trim();
    if dir_trimmed.is_empty() || !is_valid_branch_name(branch_trimmed) {
        return;
    }
    if let Some(config_path) = get_config_file_path() {
        let mut config = if config_path.exists() {
            read_validated_config(&config_path).unwrap_or_default()
        } else {
            AppConfig::default()
        };
        config
            .project_branches
            .insert(dir_trimmed.to_string(), branch_trimmed.to_string());
        write_config_to_path(&config_path, &config);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_app_config_validation_valid_targets() {
        let mut config = AppConfig {
            project_dir: Some("/tmp/project".to_string()),
            target: Some("AA_NS_STM".to_string()),
            ..Default::default()
        };
        assert!(config.validate().is_ok());

        config.target = Some("AA_NS_STM32".to_string());
        assert!(config.validate().is_ok());

        config.target = None;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_app_config_validation_invalid_target_names_field() {
        let config = AppConfig {
            project_dir: Some("/tmp/project".to_string()),
            target: Some("NON_EXISTENT_TARGET".to_string()),
            ..Default::default()
        };
        let err = config.validate().unwrap_err();
        match err {
            ConfigValidationError::InvalidTarget {
                field, ref value, ..
            } => {
                assert_eq!(field, "target");
                assert_eq!(value, "NON_EXISTENT_TARGET");
            }
            _ => panic!("Expected InvalidTarget error variant"),
        }
        assert!(err.to_string().contains("field 'target'"));
    }

    #[test]
    fn test_app_config_serialization_roundtrip() {
        let config = AppConfig {
            project_dir: Some("/path/to/firmware".to_string()),
            target: Some("AA_NS_STM32".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let decoded: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config, decoded);
    }

    #[test]
    fn test_app_config_serialization_does_not_contain_easter_egg_unlocked() {
        let config = AppConfig {
            project_dir: Some("/path/to/project".to_string()),
            target: Some("AA_NS_STM32".to_string()),
            ..Default::default()
        };
        let serialized = serde_json::to_string(&config).unwrap();
        assert!(
            !serialized.contains("easter_egg"),
            "AppConfig serialization must not contain easter egg fields"
        );
        assert!(
            !serialized.contains("unlocked"),
            "AppConfig serialization must not contain unlock state"
        );

        let roundtrip: AppConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(config, roundtrip);
    }

    #[test]
    fn test_app_config_serialization_contains_no_skin_state() {
        let config = AppConfig {
            project_dir: Some("/path/to/project".to_string()),
            target: Some("AA_NS_STM32".to_string()),
            ..Default::default()
        };
        let serialized = serde_json::to_string_pretty(&config).unwrap();
        let lower = serialized.to_ascii_lowercase();
        for forbidden in [
            "skin",
            "stage",
            "palette",
            "theme",
            "easter_egg",
            "unlocked",
        ] {
            assert!(
                !lower.contains(forbidden),
                "AppConfig serialization must not contain skin/easter-egg field '{forbidden}'"
            );
        }

        let parsed: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        let obj = parsed.as_object().expect("AppConfig serializes as object");
        assert_eq!(obj.len(), 2);
        assert!(obj.contains_key("project_dir"));
        assert!(obj.contains_key("target"));
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, val: Option<&std::path::Path>) -> Self {
            let prev = std::env::var_os(key);
            match val {
                Some(path) => std::env::set_var(key, path),
                None => std::env::remove_var(key),
            }
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(val) => std::env::set_var(self.key, val),
                None => std::env::remove_var(self.key),
            }
        }
    }

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("stakhal_{prefix}_{}_{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_get_config_file_path_uses_xdg_config_home() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_xdg");
        let xdg_dir = tmp.path().join("custom_xdg");
        let home_dir = tmp.path().join("home_dir");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));
        let _home = EnvVarGuard::set("HOME", Some(&home_dir));

        let resolved = get_config_file_path().expect("config path should resolve");
        assert_eq!(resolved, xdg_dir.join("stakhal").join("last_project.json"));
    }

    #[test]
    fn test_load_app_config_falls_back_to_legacy_once_then_uses_xdg() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_legacy_fallback");
        let xdg_dir = tmp.path().join("xdg");
        let home_dir = tmp.path().join("home");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));
        let _home = EnvVarGuard::set("HOME", Some(&home_dir));

        let legacy_path = home_dir
            .join(".config")
            .join("stakhal")
            .join("last_project.json");
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        let legacy_cfg = AppConfig {
            project_dir: Some("/legacy/project".to_string()),
            target: Some("AA_NS_STM32".to_string()),
            ..Default::default()
        };
        fs::write(
            &legacy_path,
            serde_json::to_string_pretty(&legacy_cfg).unwrap(),
        )
        .unwrap();

        let loaded = load_app_config();
        assert_eq!(loaded, legacy_cfg);

        let xdg_path = xdg_dir.join("stakhal").join("last_project.json");
        assert!(
            xdg_path.is_file(),
            "legacy config should be migrated to XDG config path on first read"
        );

        // Removing the legacy file must not affect subsequent reads from XDG.
        fs::remove_file(&legacy_path).unwrap();
        let reloaded = load_app_config();
        assert_eq!(reloaded, legacy_cfg);
    }

    #[test]
    fn test_load_app_config_prefers_existing_xdg_over_legacy() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_xdg_priority");
        let xdg_dir = tmp.path().join("xdg");
        let home_dir = tmp.path().join("home");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));
        let _home = EnvVarGuard::set("HOME", Some(&home_dir));

        let legacy_path = home_dir
            .join(".config")
            .join("stakhal")
            .join("last_project.json");
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        let legacy_cfg = AppConfig {
            project_dir: Some("/legacy/project".to_string()),
            target: Some("AA_NS_STM".to_string()),
            ..Default::default()
        };
        fs::write(
            &legacy_path,
            serde_json::to_string_pretty(&legacy_cfg).unwrap(),
        )
        .unwrap();

        let xdg_path = xdg_dir.join("stakhal").join("last_project.json");
        fs::create_dir_all(xdg_path.parent().unwrap()).unwrap();
        let xdg_cfg = AppConfig {
            project_dir: Some("/xdg/project".to_string()),
            target: Some("AA_NS_STM32".to_string()),
            ..Default::default()
        };
        fs::write(&xdg_path, serde_json::to_string_pretty(&xdg_cfg).unwrap()).unwrap();

        let loaded = load_app_config();
        assert_eq!(loaded, xdg_cfg);
    }

    #[test]
    fn test_load_app_config_warns_visibly_when_saved_target_fails_validation() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_invalid_target_warn");
        let xdg_dir = tmp.path().join("xdg");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));

        let xdg_path = xdg_dir.join("stakhal").join("last_project.json");
        fs::create_dir_all(xdg_path.parent().unwrap()).unwrap();
        let invalid_cfg = AppConfig {
            project_dir: Some("/some/project".to_string()),
            target: Some("BOGUS_TARGET".to_string()),
            ..Default::default()
        };
        fs::write(
            &xdg_path,
            serde_json::to_string_pretty(&invalid_cfg).unwrap(),
        )
        .unwrap();

        let (loaded, warning) = load_app_config_with_warning();
        assert_eq!(loaded, AppConfig::default());
        let msg = warning.expect("invalid saved config must produce a visible warning");
        assert!(
            msg.contains("failed validation"),
            "unexpected warning: {msg}"
        );
        assert!(msg.contains("BOGUS_TARGET"), "unexpected warning: {msg}");
        assert!(msg.contains("Using defaults"), "unexpected warning: {msg}");
    }

    #[test]
    fn test_load_app_config_warns_visibly_when_saved_json_is_malformed() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_malformed_json_warn");
        let xdg_dir = tmp.path().join("xdg");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));

        let xdg_path = xdg_dir.join("stakhal").join("last_project.json");
        fs::create_dir_all(xdg_path.parent().unwrap()).unwrap();
        fs::write(&xdg_path, "{ not valid json").unwrap();

        let (loaded, warning) = load_app_config_with_warning();
        assert_eq!(loaded, AppConfig::default());
        let msg = warning.expect("malformed config must produce a visible warning");
        assert!(
            msg.contains("Failed to parse config"),
            "unexpected warning: {msg}"
        );
        assert!(msg.contains("Using defaults"), "unexpected warning: {msg}");
    }

    #[test]
    fn test_app_config_legacy_json_compatibility_and_branch_validation() {
        // Legacy last_project.json without project_branches must still parse and validate
        let legacy_json = r#"{"project_dir": "/tmp/aa_ns", "target": "AA_NS_STM32"}"#;
        let parsed: AppConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.project_dir.as_deref(), Some("/tmp/aa_ns"));
        assert!(parsed.project_branches.is_empty());
        assert!(parsed.validate().is_ok());

        // Invalid branch names fail validation cleanly naming 'project_branches'
        for bad_branch in ["", "feat bad", "a..b", "-rf", "foo.lock"] {
            let mut cfg = AppConfig::default();
            cfg.project_branches
                .insert("/tmp/repo".to_string(), bad_branch.to_string());
            let err = cfg.validate().unwrap_err();
            assert!(matches!(
                err,
                ConfigValidationError::InvalidBranch {
                    field: "project_branches",
                    ..
                }
            ));
            assert!(err.to_string().contains("field 'project_branches'"));
        }

        // Valid branch saves alongside project_dir
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TestTempDir::new("cfg_branch_persist");
        let xdg_dir = tmp.path().join("xdg");
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", Some(&xdg_dir));
        save_app_config("/tmp/repo_a");
        save_project_branch("/tmp/repo_a", "feat/uart5-pi-comm");
        let loaded = load_app_config();
        assert_eq!(loaded.project_dir.as_deref(), Some("/tmp/repo_a"));
        assert_eq!(
            loaded
                .project_branches
                .get("/tmp/repo_a")
                .map(String::as_str),
            Some("feat/uart5-pi-comm")
        );
    }
}
