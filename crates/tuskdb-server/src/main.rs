//! Composition root for the HTTP and MCP server.

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
    {
        Some("--version" | "-V") => println!("tuskdb-server {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!(
            "tuskdb-server [--help | --version]\nThe HTTP and MCP server is not implemented yet."
        ),
        _ => {
            eprintln!("tuskdb-server: the HTTP and MCP server is not implemented yet");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
