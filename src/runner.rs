use crate::cli::CheckArgs;
use crate::EXIT_ERROR;

pub fn run_check(_args: &CheckArgs) -> u8 {
    eprintln!("bitelock check: stub awaiting T02 implementation");
    EXIT_ERROR
}
