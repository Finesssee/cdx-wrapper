use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use cdx_wrapper::{ShellKind, codex_shell_init, default_base_home};
use clap::{CommandFactory, Parser, Subcommand};

#[path = "codex_account/binaries.rs"]
mod binaries;
#[path = "codex_account/install.rs"]
mod install;

use install::{InstallArgs, install, uninstall};

pub(crate) const SOURCE_BLOCK_START: &str = "# >>> cdx-wrapper >>>";
pub(crate) const SOURCE_BLOCK_END: &str = "# <<< cdx-wrapper <<<";
pub(crate) const SPECIAL_FRONTDOOR_SHIMS: &[&str] = &["cdx", "cdxr"];

#[derive(Parser, Debug)]
#[command(name = "codex-account")]
#[command(about = "Internal cdx-wrapper installer and migration helper")]
#[command(disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    ShellInit {
        shell: String,
    },
    Install {
        #[arg(long)]
        shell: Option<String>,
        #[arg(long = "bin-dir")]
        bin_dir: Option<PathBuf>,
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long = "no-profile")]
        no_profile: bool,
    },
    Uninstall {
        #[arg(long)]
        shell: Option<String>,
        #[arg(long = "bin-dir")]
        bin_dir: Option<PathBuf>,
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long = "no-profile")]
        no_profile: bool,
    },
    Migrate,
}

#[derive(Clone, Debug)]
pub(crate) struct Env {
    pub(crate) base_home: PathBuf,
}

impl Env {
    fn new() -> Self {
        Self {
            base_home: default_base_home(),
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let env = Env::new();
    match cli.command {
        Some(Commands::ShellInit { shell }) => {
            let shell = ShellKind::parse(&shell)?;
            print!("{}", codex_shell_init(shell));
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Install {
            shell,
            bin_dir,
            profile,
            no_profile,
        }) => {
            install(
                &env,
                &InstallArgs {
                    shell,
                    bin_dir,
                    profile,
                    no_profile,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Uninstall {
            shell,
            bin_dir,
            profile,
            no_profile,
        }) => {
            uninstall(
                &env,
                &InstallArgs {
                    shell,
                    bin_dir,
                    profile,
                    no_profile,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Migrate) => {
            let report = cdx_wrapper::v2::migration::migrate(&cdx_wrapper::v2::Env::load())?;
            println!("migration complete");
            if !report.imported.is_empty() {
                println!("imported: {}", report.imported.join(", "));
            }
            if !report.refreshed.is_empty() {
                println!("refreshed: {}", report.refreshed.join(", "));
            }
            if !report.recovered.is_empty() {
                println!(
                    "recovered: {}",
                    report
                        .recovered
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            if !report.skipped.is_empty() {
                println!("skipped: {}", report.skipped.join(", "));
            }
            if let Some(marker) = report.legacy_marker {
                println!("legacy marker: {}", marker.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        None => {
            let mut cmd = Cli::command();
            cmd.print_help()?;
            println!();
            Ok(ExitCode::SUCCESS)
        }
    }
}
