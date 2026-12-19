//! Headless OTA firmware update agent for STM32 targets managed by `stakhal-cli`.

pub mod config;
pub mod decision;
pub mod engine;
pub mod install;
pub mod release;
pub mod state;
pub mod traits;
pub mod verify;

pub fn agent_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
