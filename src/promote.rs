use crate::cli::PromoteArgs;
use crate::EXIT_ERROR;

pub fn run_promote(_args: &PromoteArgs) -> u8 {
    eprintln!("bitelock promote: stub awaiting T03 implementation");
    EXIT_ERROR
}
