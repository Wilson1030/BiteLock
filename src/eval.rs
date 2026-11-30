use crate::cli::EvalArgs;
use crate::EXIT_ERROR;

pub fn run_eval(_args: &EvalArgs) -> u8 {
    eprintln!("bitelock eval: stub awaiting T03 implementation");
    EXIT_ERROR
}
