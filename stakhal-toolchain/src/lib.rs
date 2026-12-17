//! GTK-free build, flash, probe, serial, git, and HIL runner toolchain for StakHAL.

pub mod builder;
pub mod exec;
pub mod flasher;
pub mod git;
pub mod hil_runner;
pub mod makefile;
pub mod probe;
pub mod runner;
pub mod serial;
pub mod traceability;

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};

    pub(crate) fn resolve_external_or_fixture(
        test_name: &str,
        env_var: &str,
        default_fixture: &Path,
    ) -> PathBuf {
        let require_external = std::env::var("STAKHAL_REQUIRE_EXTERNAL").as_deref() == Ok("1");
        if let Ok(val) = std::env::var(env_var) {
            let path = PathBuf::from(&val);
            assert!(
                path.is_dir(),
                "{test_name}: {env_var} points to missing directory ({val})"
            );
            return path;
        }

        assert!(
            !require_external,
            "STAKHAL_REQUIRE_EXTERNAL=1: {test_name}: {env_var} is not set"
        );

        assert!(
            default_fixture.is_dir(),
            "{test_name}: vendored fixture directory missing at {}",
            default_fixture.display()
        );
        default_fixture.to_path_buf()
    }

    pub(crate) fn require_external_tool(test_name: &str, tool: &str, available: bool) -> bool {
        if available {
            return true;
        }
        let require = std::env::var("STAKHAL_REQUIRE_EXTERNAL").as_deref() == Ok("1");
        let msg = format!("{test_name}: {tool} not on PATH");
        if require {
            panic!("STAKHAL_REQUIRE_EXTERNAL=1: {msg}");
        }
        eprintln!("skipping {msg}");
        false
    }
}
