use std::path::{Path, PathBuf};

/// Resolve an external project directory from `env_var` if set, otherwise fall back
/// to the vendored `default_fixture` unless `STAKHAL_REQUIRE_EXTERNAL=1` demands the env var.
#[allow(dead_code)]
pub fn resolve_external_or_fixture(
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
