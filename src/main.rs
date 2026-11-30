mod cli;
mod git;
mod policy;
mod templates;

use clap::Parser;
use cli::{Cli, Commands};
use std::process::ExitCode;

#[allow(dead_code)] // Stage 2 handlers return 0/1/2 per exit code contract
const EXIT_PASS: u8 = 0;
#[allow(dead_code)]
const EXIT_BLOCK: u8 = 1;
const EXIT_ERROR: u8 = 2;

fn stub_stage2(command_name: &str) -> u8 {
    eprintln!("bitelock {command_name}: not implemented yet (scheduled for Stage 2)");
    EXIT_ERROR
}

fn run(cli: Cli) -> u8 {
    match cli.command {
        Commands::Init(_) => stub_stage2("init"),
        Commands::Gate(_) => stub_stage2("gate"),
        Commands::Check(_) => stub_stage2("check"),
        Commands::Eval(_) => stub_stage2("eval"),
        Commands::Promote(_) => stub_stage2("promote"),
        Commands::Doctor(_) => stub_stage2("doctor"),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    ExitCode::from(run(cli))
}
