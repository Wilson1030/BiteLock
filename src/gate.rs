use crate::cli::GateArgs;
use crate::EXIT_ERROR;

pub fn run_gate(_args: &GateArgs) -> u8 {
    eprintln!("bitelock gate: stub awaiting T02 implementation");
    EXIT_ERROR
}
