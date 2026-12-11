//! The `sftpuploader` binary: the subcommands, then exactly one action of
//! [`Args`] (docs/spec/parity-and-cli.md).

use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;

use sftpuploader_cli::args::{Args, USAGE};
use sftpuploader_cli::dry_run::DryRunOptions;
use sftpuploader_cli::{DataDir, HeadlessOptions};
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::logging::{self, LogSetup, Redactor, Surface};
use sftpuploader_engine::secrets::LayeredSecrets;
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, RunId, RunMode};

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;

fn main() -> ExitCode {
    // Before any thread starts: the local offset is unreadable afterwards.
    logging::capture_local_offset();
    logging::install_panic_hook(logging::panic_masker(&|name| std::env::var(name).ok()));
    let code = sftpuploader_cli::run_guarded(run);
    if code == sftpuploader_core::run::ExitCode::Internal.code() {
        eprintln!("sftpuploader: internal error (exit 70); details are in the log");
    }
    ExitCode::from(code)
}

fn run() -> u8 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => {
            println!("{}", sftpuploader_core::TOOL_VERSION);
            return 0;
        }
        [] | ["--help"] => {
            println!("{USAGE}");
            return 0;
        }
        ["print-scheduler-sample", ..] => {
            return sftpuploader_cli::scheduler_samples::print_scheduler_sample(
                &args[1..],
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            );
        }
        ["diagnostics", ..] => {
            return sftpuploader_cli::diagnostics::diagnostics_command(
                &args[1..],
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            );
        }
        ["restore", ..] => {
            return sftpuploader_cli::restore::restore_command(
                &args[1..],
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            );
        }
        _ => {}
    }
    let parsed = match Args::parse(&args) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("sftpuploader: {e}");
            eprintln!("{USAGE}");
            return EXIT_CONFIG;
        }
    };
    let inputs = parsed.config_inputs();
    if parsed.tui || parsed.configure {
        let redactor = tui_logging(&inputs);
        // `--configure` opens Settings directly.
        let page = if parsed.configure {
            sftpuploader_cli::tui::PageId::Settings
        } else {
            sftpuploader_cli::tui::PageId::Upload
        };
        // The terminal UI owns the terminal: nothing goes to stdout.
        let code = sftpuploader_cli::tui::run_tui(
            inputs,
            deps(),
            LayeredSecrets::from_process().0,
            redactor,
            page,
            &mut std::io::stderr(),
        );
        return code;
    }
    if let Some(code) = secrets_action(&parsed, &inputs) {
        return code;
    }
    let (stdout, stderr) = (&mut std::io::stdout().lock(), &mut std::io::stderr().lock());
    let options = HeadlessOptions {
        sources: parsed.sources.clone(),
        report: parsed.report.clone(),
    };
    if parsed.list_runs {
        sftpuploader_cli::list_runs_with(&inputs, parsed.limit, stdout, stderr)
    } else if let Some(id) = &parsed.export_run {
        sftpuploader_cli::export_run(&inputs, id, parsed.report.as_deref(), stdout, stderr)
    } else if parsed.check_connection {
        sftpuploader_cli::check_connection(&inputs, deps(), stdout, stderr)
    } else if parsed.init_data_dir {
        sftpuploader_cli::init_data_dir(&inputs, stdout, stderr)
    } else if let Some(id) = &parsed.retry_failed {
        match RunId::parse_str(id) {
            Ok(retry_of) => sftpuploader_cli::headless_run(
                &inputs,
                RunMode::Retry { retry_of },
                &options,
                deps(),
                DataDir::FromConfig,
                stdout,
                stderr,
            ),
            Err(_) => {
                let _ = writeln!(
                    stderr,
                    "sftpuploader: {id} is not a run id (see --list-runs)"
                );
                EXIT_CONFIG
            }
        }
    } else if parsed.dry_run {
        let options = DryRunOptions {
            sources: parsed.sources.clone(),
            strict: parsed.strict,
            report: parsed.report.clone(),
        };
        sftpuploader_cli::dry_run::dry_run(&inputs, &options, deps(), stdout, stderr)
    } else if parsed.validate_config {
        sftpuploader_cli::validate_config(&inputs, stdout)
    } else {
        sftpuploader_cli::headless_run(
            &inputs,
            RunMode::Upload,
            &options,
            deps(),
            DataDir::FromConfig,
            stdout,
            stderr,
        )
    }
}

fn deps() -> EngineDeps {
    EngineDeps {
        remote: Arc::new(SftpRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(LayeredSecrets::from_process().0),
    }
}

/// `--set-secret`, `--clear-secret` or `--list-secrets`; None for other actions.
fn secrets_action(parsed: &Args, inputs: &ConfigInputs) -> Option<u8> {
    use sftpuploader_cli::secrets;
    let (layered, problem) = LayeredSecrets::from_process();
    let (out, err) = (&mut std::io::stdout().lock(), &mut std::io::stderr().lock());
    Some(if let Some(name) = &parsed.set_secret {
        secrets::set_secret(
            &layered,
            problem.as_ref(),
            name,
            &mut secrets::read_value,
            out,
            err,
        )
    } else if let Some(name) = &parsed.clear_secret {
        secrets::clear_secret(&layered, problem.as_ref(), name, out, err)
    } else if parsed.list_secrets {
        // The config only adds the S3 Sources' names; a broken one is not fatal.
        let loaded = sftpuploader_core::config::load(inputs);
        secrets::list_secrets(&layered, problem.as_ref(), loaded.config(), out, err)
    } else {
        return None;
    })
}

/// The terminal UI logs to its file only (never stdout or stderr); its pane
/// shows the Run events itself. A broken configuration leaves the defaults.
fn tui_logging(inputs: &ConfigInputs) -> Option<Redactor> {
    let loaded = sftpuploader_core::config::load(inputs);
    let default = sftpuploader_core::config::Config::default();
    let config = loaded.config().unwrap_or(&default);
    let env = |name: &str| std::env::var(name).ok();
    let redactor = Redactor::for_secrets(&LayeredSecrets::from_process().0, loaded.config());
    let setup = LogSetup::from_config(Surface::Tui, config, &env)
        .redactor(redactor.clone())
        .no_pane();
    if let Ok(logging) = setup.build() {
        let _ = logging.install_global();
    }
    Some(redactor)
}
