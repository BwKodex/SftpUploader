//! The `sftpuploader` binary. Walking skeleton: `--version`, `--help` and a
//! first `--headless --config <path>` Run; the full flag set
//! (docs/spec/parity-and-cli.md) comes with the CLI ticket.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::FakeRemote;
use sftpuploader_engine::secrets::EnvSecrets;
use sftpuploader_engine::source::DefaultSourceFactory;

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;
const USAGE: &str = "Usage: sftpuploader [--version] [--help] [--headless --config <path>]";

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
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["--headless", "--config", path] | ["--config", path, "--headless"] => {
            headless(PathBuf::from(path))
        }
        _ => {
            eprintln!("sftpuploader: unsupported arguments: {}", args.join(" "));
            eprintln!("{USAGE}");
            ExitCode::from(EXIT_CONFIG)
        }
    }
}

fn headless(config: PathBuf) -> ExitCode {
    // No SFTP adapter yet (ticket #27): Runs go to an in-memory stand-in.
    eprintln!("warning: no SFTP adapter yet; uploading to an in-memory stand-in remote");
    let deps = EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(EnvSecrets),
    };
    let code = sftpuploader_cli::run_headless(
        &config,
        deps,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    ExitCode::from(code)
}
