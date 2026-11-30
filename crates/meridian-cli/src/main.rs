use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "meridian",
    version,
    about = "Rust-native control plane for coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the orchestration server.
    Serve,
    /// Open the desktop interface.
    Ui,
    /// Check provider and environment health.
    Doctor,
}

fn main() {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Ui) {
        Command::Serve => eprintln!("meridian serve: server runtime lands in the next increment"),
        Command::Ui => eprintln!("meridian ui: desktop runtime lands in the next increment"),
        Command::Doctor => eprintln!("meridian doctor: provider probes land in the next increment"),
    }
}
