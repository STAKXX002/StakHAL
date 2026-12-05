use std::path::PathBuf;

/// Resolve an external project directory from `env_var`, or fail loudly when `STAKHAL_REQUIRE_EXTERNAL=1`.
#[allow(dead_code)]
pub fn require_external_dir(test_name: &str, env_var: &str) -> Option<PathBuf> {
    let require = std::env::var("STAKHAL_REQUIRE_EXTERNAL").as_deref() == Ok("1");
    match std::env::var(env_var) {
        Ok(val) => {
            let path = PathBuf::from(&val);
            if path.is_dir() {
                return Some(path);
            }
            let msg = format!("{test_name}: {env_var} not set or path missing ({val})");
            if require {
                panic!("STAKHAL_REQUIRE_EXTERNAL=1: {msg}");
            }
            eprintln!("skipping {msg}");
            None
        }
        Err(_) => {
            let msg = format!("{test_name}: {env_var} not set or path missing");
            if require {
                panic!("STAKHAL_REQUIRE_EXTERNAL=1: {msg}");
            }
            eprintln!("skipping {msg}");
            None
        }
    }
}
