use anyhow::Result;
use cdx_wrapper::{ShellKind, droid_shell_init};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "droid-account")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    ShellInit { shell: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::ShellInit { shell } => {
            let shell = ShellKind::parse(&shell)?;
            print!("{}", droid_shell_init(shell));
        }
    }
    Ok(())
}
