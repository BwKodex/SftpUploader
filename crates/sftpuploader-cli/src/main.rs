//! The `sftpuploader` binary. Walking skeleton: `--version`, `--help`,
//! `--validate-config`, a `--headless` Run, `--list-runs` and
//! `--init-data-dir`, with
//! `--config <path>`, `--data-dir <path>` and `--log-level <level>`; the full flag set (docs/spec/parity-and-cli.md) comes
//! with the CLI ticket.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use sftpuploader_core::config::{ConfigInputs, FlagSetting};
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::FakeRemote;
use sftpuploader_engine::secrets::EnvSecrets;
use sftpuploader_engine::source::DefaultSourceFactory;

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;
const USAGE: &str = "Usage: sftpuploader [--version] [--help] \
                     [--headless | --validate-config | --list-runs | --init-data-dir] \
                     [--config <path>] [--data-dir <path>] [--log-level <level>]";

/// The flags the walking skeleton understands (the CLI ticket replaces this).
#[derive(Default)]
struct Args {
    headless: bool,
    validate_config: bool,
    list_runs: bool,
    init_data_dir: bool,
    config: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    log_level: Option<String>,
}

/// Exactly one action, flags in any order; None for anything else.
fn parse(args: &[String]) -> Option<Args> {
    let mut parsed = Args::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--headless" => parsed.headless = true,
            "--validate-config" => parsed.validate_config = true,
            "--list-runs" => parsed.list_runs = true,
            "--init-data-dir" => parsed.init_data_dir = true,
            "--config" => parsed.config = Some(iter.next()?.into()),
            "--data-dir" => parsed.data_dir = Some(iter.next()?.into()),
            "--log-level" => parsed.log_level = Some(iter.next()?.clone()),
            _ => return None,
        }
    }
    let actions = [
        parsed.headless,
        parsed.validate_config,
        parsed.list_runs,
        parsed.init_data_dir,
    ];
    (actions.iter().filter(|a| **a).count() == 1).then_some(parsed)
}

impl Args {
    /// The configuration layers, with `--data-dir` and `--log-level` as
    /// flag settings (Locked Settings).
    fn config_inputs(&self) -> ConfigInputs {
        let mut inputs = ConfigInputs::from_process(self.config.clone(), self.data_dir.clone());
        if let Some(level) = &self.log_level {
            inputs.flags.push(FlagSetting {
                flag: "--log-level".into(),
                key: "logging.level".into(),
                value: level.clone(),
            });
        }
        inputs
    }
}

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
            return ExitCode::SUCCESS;
        }
        [] | ["--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let Some(parsed) = parse(&args) else {
        eprintln!("sftpuploader: unsupported arguments: {}", args.join(" "));
        eprintln!("{USAGE}");
        return ExitCode::from(EXIT_CONFIG);
    };
    let inputs = parsed.config_inputs();
    let (stdout, stderr) = (&mut std::io::stdout().lock(), &mut std::io::stderr().lock());
    let code = if parsed.list_runs {
        sftpuploader_cli::list_runs_with(&inputs, stdout, stderr)
    } else if parsed.init_data_dir {
        sftpuploader_cli::init_data_dir(&inputs, stdout, stderr)
    } else if parsed.validate_config {
        sftpuploader_cli::validate_config(&inputs, stdout)
    } else {
        sftpuploader_cli::run_headless_shared(&inputs, deps(), stdout, stderr)
    };
    ExitCode::from(code)
}

fn deps() -> EngineDeps {
    // No SFTP adapter yet (ticket #27): Runs go to an in-memory stand-in.
    eprintln!("warning: no SFTP adapter yet; uploading to an in-memory stand-in remote");
    EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(EnvSecrets),
    }
}
