use clap::{Parser, Subcommand};
use stakhal_agent::config::{github_token_from_env, AgentConfig, DEFAULT_CONFIG_PATH};
use stakhal_agent::engine::{
    cmd_adopt, cmd_apply, cmd_check, cmd_clear_failed, cmd_status, cmd_verify_release, run_daemon,
    AdoptRequest, AgentExitCode, ApplyOptions, DaemonOptions,
};
use stakhal_agent::traits::{ProcessCliRunner, SystemClock, UreqHttpTransport};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

#[derive(Parser)]
#[command(name = "stakhal-agent", version, about = "Headless StakHAL OTA agent")]
struct Cli {
    /// Path to TOML configuration file.
    #[arg(long, global = true, default_value = DEFAULT_CONFIG_PATH)]
    config: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the OTA polling/staging/installation daemon loop.
    Run {
        /// Perform exactly one poll cycle (stage or install per policy mode) and exit.
        #[arg(long)]
        once: bool,
        /// Override `source.poll_interval_s` from config.
        #[arg(long)]
        poll_interval_s: Option<u64>,
    },
    /// Poll once, verify the highest eligible release, and print what would happen.
    Check {
        /// Print machine-readable JSON output.
        #[arg(long)]
        json: bool,
        /// Ignore any cached ETag and fetch fresh release metadata.
        #[arg(long)]
        refresh: bool,
    },
    /// Install a staged release (or poll, verify, and stage the latest if none is staged).
    Apply {
        /// Optional strict release tag expected (for example `v0.2.0`).
        #[arg(long)]
        tag: Option<String>,
        /// Skip the interactive confirmation prompt and flash immediately.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Seed last-good with a verified firmware binary confirmed against the connected board.
    Adopt {
        /// Path to the trusted firmware binary.
        #[arg(long)]
        artifact: PathBuf,
        /// Strict semver release tag reported by the board (for example `v0.1.0`).
        #[arg(long)]
        tag: String,
        /// Optional path to `manifest.json` for cryptographic + sha256 verification.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Optional path to `manifest.json.minisig` (required when `--manifest` is passed).
        #[arg(long)]
        signature: Option<PathBuf>,
    },
    /// Show current agent state and last-good/staged metadata.
    Status {
        /// Print machine-readable JSON status.
        #[arg(long)]
        json: bool,
    },
    /// Remove a release tag from the failed list and reset blocked status.
    ClearFailed {
        /// Tag to clear (for example `v0.2.0`).
        tag: String,
    },
    /// Verify a downloaded directory containing manifest.json, manifest.json.minisig, and firmware.bin.
    VerifyRelease {
        /// Directory holding the release assets.
        dir: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    let mut cfg = match AgentConfig::from_file(&cli.config) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "error loading config '{}': {e}",
                cli.config.display()
            );
            return ExitCode::from(AgentExitCode::Error.as_i32() as u8);
        }
    };

    let runner = ProcessCliRunner;
    let transport = UreqHttpTransport;
    let clock = SystemClock::new();
    let token = github_token_from_env();

    let code = match cli.command {
        Commands::Run {
            once,
            poll_interval_s,
        } => {
            if let Some(secs) = poll_interval_s {
                if secs == 0 {
                    let _ = writeln!(stderr, "error: --poll-interval-s must be greater than 0");
                    return ExitCode::from(AgentExitCode::Error.as_i32() as u8);
                }
                cfg.source.poll_interval_s = secs;
            }
            let stop = AtomicBool::new(false);
            run_daemon(
                &transport,
                &runner,
                &clock,
                &cfg,
                &DaemonOptions {
                    github_token: token.as_deref(),
                    stop: &stop,
                    max_ticks: if once { Some(1) } else { None },
                },
                &mut stderr,
            )
        }
        Commands::Check { json, refresh } => cmd_check(
            &transport,
            &runner,
            &cfg,
            token.as_deref(),
            json,
            refresh,
            &mut stdout,
            &mut stderr,
        ),
        Commands::Apply { tag, yes } => {
            let stdin = io::stdin();
            let is_interactive = stdin.is_terminal();
            let mut stdin_lock = stdin.lock();
            cmd_apply(
                &transport,
                &runner,
                &clock,
                &cfg,
                &ApplyOptions {
                    tag_filter: tag.as_deref(),
                    yes,
                    is_interactive,
                    github_token: token.as_deref(),
                },
                &mut stdin_lock,
                &mut stdout,
                &mut stderr,
            )
        }
        Commands::Adopt {
            artifact,
            tag,
            manifest,
            signature,
        } => cmd_adopt(
            &runner,
            &cfg,
            &AdoptRequest {
                artifact: &artifact,
                tag: &tag,
                manifest: manifest.as_deref(),
                signature: signature.as_deref(),
            },
            &mut stdout,
            &mut stderr,
        ),
        Commands::Status { json } => cmd_status(&cfg, json, &mut stdout, &mut stderr),
        Commands::ClearFailed { tag } => cmd_clear_failed(&cfg, &tag, &mut stdout, &mut stderr),
        Commands::VerifyRelease { dir } => cmd_verify_release(&dir, &cfg, &mut stdout, &mut stderr),
    };

    ExitCode::from(code.as_i32() as u8)
}
