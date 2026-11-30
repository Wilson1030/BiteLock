use crate::cli::InitArgs;
use crate::EXIT_ERROR;

pub fn run_init(_args: &InitArgs) -> u8 {
    eprintln!("bitelock init: stub awaiting T04 implementation");
    EXIT_ERROR
}
