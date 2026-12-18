use clap::{Parser, Subcommand};
use stakhal_cli::{
    banner_command, build_command, detect_command, flash_command, plan_command, BannerOptions,
    FlashOptions, PlanKind, PlanOverrides,
};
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
    /// Build firmware according to the project's effective BuildPlan.
    Build {
        /// Path to the firmware project directory.
        project: PathBuf,
        /// Write machine-readable JSON events to stdout and human text to stderr.
        #[arg(long)]
        json: bool,
    },
    /// Validate and execute a FlashPlan with safety allowlist, lock file, and banner verification.
    Flash {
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
        /// Require running banner value match: accepts either the bare value (for example
        /// `v0.6.0` or `baf24479-dirty`) or the full prefixed line (for example `"AA_BUILD: v0.6.0"`).
        #[arg(long)]
        expect: Option<String>,
        /// Exit 0 without flashing if preflight BUILD already matches `--expect`.
        #[arg(long)]
        skip_if_current: bool,
        /// Continue flashing even if preflight BUILD receives no response.
        #[arg(long)]
        allow_unresponsive: bool,
        /// Accept a post-flash banner carrying `-dirty`.
        #[arg(long)]
        allow_dirty: bool,
        /// Print the validated plan and every step without acquiring locks or touching hardware.
        #[arg(long)]
        dry_run: bool,
        /// Override exclusive flash lock file path.
        #[arg(long)]
        lock_file: Option<PathBuf>,
        /// Write machine-readable JSON events to stdout and human text to stderr.
        #[arg(long)]
        json: bool,
    },
    /// Query and classify the running firmware banner over serial (`BUILD`).
    Banner {
        /// Serial device path (for example `/dev/serial0` or `/dev/ttyACM0`).
        #[arg(long)]
        port: String,
        /// Serial baud rate.
        #[arg(long, default_value_t = 115_200)]
        baud: u32,
        /// Require banner value match: accepts either the bare value (for example
        /// `v0.6.0` or `baf24479-dirty`) or the full prefixed line (for example `"AA_BUILD: v0.6.0"`).
        #[arg(long)]
        expect: Option<String>,
        /// Banner line prefix expected in reply to `BUILD`.
        #[arg(long)]
        prefix: Option<String>,
        /// Poll timeout in milliseconds.
        #[arg(long, default_value_t = 5_000)]
        timeout_ms: u32,
        /// Accept a banner carrying `-dirty`.
        #[arg(long)]
        allow_dirty: bool,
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
        Commands::Build { project, json } => {
            build_command(&project, json, &mut stdout, &mut stderr)
        }
        Commands::Flash {
            project,
            artifact,
            programmer,
            method,
            expect,
            skip_if_current,
            allow_unresponsive,
            allow_dirty,
            dry_run,
            lock_file,
            json,
        } => {
            let opts = FlashOptions {
                artifact,
                programmer,
                method,
                expect,
                skip_if_current,
                allow_unresponsive,
                allow_dirty,
                dry_run,
                lock_path: lock_file,
                json,
            };
            flash_command(&project, &opts, &mut stdout, &mut stderr)
        }
        Commands::Banner {
            port,
            baud,
            expect,
            prefix,
            timeout_ms,
            allow_dirty,
            json,
        } => {
            let opts = BannerOptions {
                port,
                baud,
                expect,
                prefix,
                timeout_ms,
                allow_dirty,
                json,
            };
            banner_command(&opts, &mut stdout, &mut stderr)
        }
    };

    ExitCode::from(code.as_i32() as u8)
}
