use crate::cli::DoctorArgs;
use crate::EXIT_ERROR;

pub fn run_doctor(_args: &DoctorArgs) -> u8 {
    eprintln!("bitelock doctor: stub awaiting T04 implementation");
    EXIT_ERROR
}
