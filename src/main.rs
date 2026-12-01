mod adapters;
mod cli;
mod codemap; // CHANGED
mod dispatch;
mod doctor;
mod eval;
mod gate;
mod git;
mod merge;
mod policy;
mod process;
mod promote;
mod routing; // CHANGED
mod runner;
mod scout;
mod templates;

use clap::Parser;
use cli::{Cli, Commands};
use std::process::ExitCode;

pub const EXIT_PASS: u8 = 0;
pub const EXIT_BLOCK: u8 = 1;
pub const EXIT_ERROR: u8 = 2;

fn run(cli: Cli) -> u8 {
    match cli.command {
        Commands::Init(args) => adapters::run_init(&args),
        Commands::Gate(args) => gate::run_gate(&args),
        Commands::Check(args) => runner::run_check(&args),
        Commands::Eval(args) => eval::run_eval(&args),
        Commands::Promote(args) => promote::run_promote(&args),
        Commands::Doctor(args) => doctor::run_doctor(&args),
        Commands::Codemap(args) => codemap::run_codemap(&args), // CHANGED
        Commands::Scout(args) => dispatch::run_scout(&args),
        Commands::Dispatch(args) => dispatch::run_dispatch(&args),
        Commands::Merge(args) => merge::run_merge(&args),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    ExitCode::from(run(cli))
}
