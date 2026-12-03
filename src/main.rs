//! bindex executable.

use std::process::ExitCode;

fn main() -> ExitCode {
    match bindex::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bindex: {error}");
            ExitCode::FAILURE
        }
    }
}
