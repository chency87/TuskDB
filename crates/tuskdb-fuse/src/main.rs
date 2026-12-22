//! Composition root for the FUSE mount.

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
    {
        Some("--version" | "-V") => println!("tuskdb-fuse {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => {
            println!("tuskdb-fuse [--help | --version]\nThe FUSE mount is not implemented yet.")
        }
        _ => {
            eprintln!("tuskdb-fuse: the FUSE mount is not implemented yet");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
