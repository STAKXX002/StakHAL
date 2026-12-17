use clap::{Parser, Subcommand};
use stakhal_cli::{detect_command, plan_command, PlanKind, PlanOverrides};
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "stakhal-cli", version, about = "Headless StakHAL CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Detect which adapter matches a project directory.
    Detect {
        /// Path to the firmware project directory.
        project: PathBuf,
        /// Write machine-readable JSON events to stdout and human text to stderr.
        #[arg(long)]
        json: bool,
    },
    /// Resolve and print a validated build or flash plan without touching hardware.
    Plan {
        /// Plan kind (`flash` or `build`).
        #[arg(value_enum)]
        kind: PlanKind,
        /// Path to the firmware project directory.
        project: PathBuf,
        /// Override firmware binary artifact path.
        #[arg(long)]
        artifact: Option<PathBuf>,
        /// Flash programmer override (`st-flash`, `openocd-stlink`, `openocd-gpio`).
        #[arg(long)]
        programmer: Option<String>,
        /// Flash method override (`swd`, `uart-bootloader`).
        #[arg(long)]
        method: Option<String>,
        /// Write machine-readable JSON events to stdout and human text to stderr.
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    let code = match cli.command {
        Commands::Detect { project, json } => {
            detect_command(&project, json, &mut stdout, &mut stderr)
        }
        Commands::Plan {
            kind,
            project,
            artifact,
            programmer,
            method,
            json,
        } => {
            let overrides = PlanOverrides {
                artifact,
                programmer,
                method,
            };
            plan_command(kind, &project, &overrides, json, &mut stdout, &mut stderr)
        }
    };

    ExitCode::from(code.as_i32() as u8)
}
