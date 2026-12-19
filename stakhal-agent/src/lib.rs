//! Headless OTA firmware update agent for STM32 targets managed by `stakhal-cli`.

pub fn agent_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_builds_and_reports_version() {
        assert!(!agent_version().is_empty());
    }
}
