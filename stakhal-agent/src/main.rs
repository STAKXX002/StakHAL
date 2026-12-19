use std::process::ExitCode;

fn main() -> ExitCode {
    let _ = stakhal_agent::agent_version();
    ExitCode::SUCCESS
}
