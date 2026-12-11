//! The `sftpuploader` binary. Walking skeleton: `--version`, `--help`, a
//! `--headless --config <path>` Run and `--list-runs`, each optionally with
//! `--data-dir <path>`; the full flag set (docs/spec/parity-and-cli.md) comes
//! with the CLI ticket.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::FakeRemote;
use sftpuploader_engine::secrets::EnvSecrets;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::state::default_data_dir;

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;
const USAGE: &str = "Usage: sftpuploader [--version] [--help] \
                     [--headless --config <path>] [--list-runs] [--data-dir <path>]";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--data-dir <path>` may come anywhere.
    let data_dir = match args.iter().position(|a| a == "--data-dir") {
        Some(i) if i + 1 < args.len() => {
            let path = PathBuf::from(args.remove(i + 1));
            args.remove(i);
            Some(path)
        }
        Some(_) => return unsupported(&args),
        None => None,
    };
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
            headless(PathBuf::from(path), data_dir)
        }
        ["--list-runs"] => ExitCode::from(sftpuploader_cli::list_runs(
            &data_dir.unwrap_or_else(default_data_dir),
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        )),
        _ => unsupported(&args),
    }
}

fn unsupported(args: &[String]) -> ExitCode {
    eprintln!("sftpuploader: unsupported arguments: {}", args.join(" "));
    eprintln!("{USAGE}");
    ExitCode::from(EXIT_CONFIG)
}

fn headless(config: PathBuf, data_dir: Option<PathBuf>) -> ExitCode {
    // An explicit Data Directory must exist. The default one is created by
    // an administrator (`--init-data-dir`, ticket #26); until it exists a Run
    // keeps no Upload State and uploads every file.
    let data_dir = match data_dir {
        Some(dir) if !dir.is_dir() => {
            eprintln!("sftpuploader: no Data Directory at {}", dir.display());
            return ExitCode::from(EXIT_CONFIG);
        }
        Some(dir) => Some(dir),
        None => {
            let dir = default_data_dir();
            if dir.is_dir() {
                Some(dir)
            } else {
                eprintln!(
                    "warning: no Data Directory at {}; this Run keeps no Upload State",
                    dir.display()
                );
                None
            }
        }
    };
    // No SFTP adapter yet (ticket #27): Runs go to an in-memory stand-in.
    eprintln!("warning: no SFTP adapter yet; uploading to an in-memory stand-in remote");
    let deps = EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(EnvSecrets),
    };
    let code = sftpuploader_cli::run_headless_in(
        &config,
        deps,
        data_dir.as_deref(),
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    ExitCode::from(code)
}
