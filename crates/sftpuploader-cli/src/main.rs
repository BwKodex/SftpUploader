//! The `sftpuploader` binary. Walking skeleton: only `--version` and `--help`
//! exist so far; the full flag set (docs/spec/parity-and-cli.md) comes later.

use std::process::ExitCode;

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => {
            println!("{}", sftpuploader_core::TOOL_VERSION);
            ExitCode::SUCCESS
        }
        [] | ["--help"] => {
            println!("Usage: sftpuploader [--version] [--help]");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("sftpuploader: unsupported arguments: {}", args.join(" "));
            eprintln!("Usage: sftpuploader [--version] [--help]");
            ExitCode::from(EXIT_CONFIG)
        }
    }
}
