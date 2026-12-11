//! The `sftpuploader` binary. Walking skeleton: `--version`, `--help`,
//! `--validate-config`, a `--headless` Run, `--list-runs` and
//! `--init-data-dir`, `--retry-failed <run-id>`, `--dry-run` (with
//! `--strict` and `--report <path>`), `--source <name>[=<path>]`, with
//! `--config <path>`, `--data-dir <path>` and `--log-level <level>`; the full flag set (docs/spec/parity-and-cli.md) comes
//! with the CLI ticket.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use sftpuploader_cli::dry_run::{DryRunOptions, SourceArg};
use sftpuploader_core::config::{ConfigInputs, FlagSetting};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::logging::{self, LogSetup, Redactor, Surface};
use sftpuploader_engine::secrets::LayeredSecrets;
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, RunId};

/// Configuration or environment error (docs/spec/parity-and-cli.md).
const EXIT_CONFIG: u8 = 2;
const USAGE: &str = "Usage: sftpuploader [--version] [--help] \
                     [--headless | --dry-run [--strict] [--report <path>] | --tui | --configure \
                     | --retry-failed <run-id> | --validate-config | --list-runs \
                     | --init-data-dir | --list-secrets | --set-secret <name> | --clear-secret <name>] \
                     [--source <name>[=<path>]]... \
                     [--config <path>] [--data-dir <path>] [--log-level <level>]\n       \
                     sftpuploader print-scheduler-sample <systemd|cron|launchd|task-scheduler|wrapper>\n       \
                     sftpuploader restore --from <dir> --to <dir> [--dry-run]\n       \
                     sftpuploader diagnostics --out <file> [--config <path>] [--data-dir <path>]";

/// The flags the walking skeleton understands (the CLI ticket replaces this).
#[derive(Default)]
struct Args {
    headless: bool,
    dry_run: bool,
    strict: bool,
    report: Option<PathBuf>,
    sources: Vec<SourceArg>,
    retry_failed: Option<String>,
    tui: bool,
    configure: bool,
    validate_config: bool,
    list_runs: bool,
    init_data_dir: bool,
    list_secrets: bool,
    set_secret: Option<String>,
    clear_secret: Option<String>,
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
            "--dry-run" => parsed.dry_run = true,
            "--strict" => parsed.strict = true,
            "--report" => parsed.report = Some(iter.next()?.into()),
            "--source" => parsed.sources.push(SourceArg::parse(iter.next()?)),
            "--retry-failed" => parsed.retry_failed = Some(iter.next()?.clone()),
            "--tui" => parsed.tui = true,
            "--configure" => parsed.configure = true,
            "--validate-config" => parsed.validate_config = true,
            "--list-runs" => parsed.list_runs = true,
            "--init-data-dir" => parsed.init_data_dir = true,
            "--list-secrets" => parsed.list_secrets = true,
            // The value never comes from argv: only the name follows.
            "--set-secret" => parsed.set_secret = Some(iter.next()?.clone()),
            "--clear-secret" => parsed.clear_secret = Some(iter.next()?.clone()),
            "--config" => parsed.config = Some(iter.next()?.into()),
            "--data-dir" => parsed.data_dir = Some(iter.next()?.into()),
            "--log-level" => parsed.log_level = Some(iter.next()?.clone()),
            _ => return None,
        }
    }
    // `--headless --dry-run` is a Dry Run; `--strict` and `--report` belong
    // to it, `--source` to a Run of any kind.
    let headless = parsed.headless && !parsed.dry_run;
    if (parsed.strict || parsed.report.is_some()) && !parsed.dry_run {
        return None;
    }
    if !parsed.sources.is_empty() && !(parsed.dry_run || headless || parsed.retry_failed.is_some())
    {
        return None;
    }
    let actions = [
        headless,
        parsed.dry_run,
        parsed.retry_failed.is_some(),
        parsed.tui,
        parsed.configure,
        parsed.validate_config,
        parsed.list_runs,
        parsed.init_data_dir,
        parsed.list_secrets,
        parsed.set_secret.is_some(),
        parsed.clear_secret.is_some(),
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
    if args.iter().any(|a| a == "--retry-failed") && args.iter().any(|a| a == "--dry-run") {
        eprintln!("sftpuploader: --retry-failed cannot be combined with --dry-run");
        return EXIT_CONFIG;
    }
    let Some(parsed) = parse(&args) else {
        eprintln!("sftpuploader: unsupported arguments: {}", args.join(" "));
        eprintln!("{USAGE}");
        return EXIT_CONFIG;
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
    if parsed.list_runs {
        sftpuploader_cli::list_runs_with(&inputs, stdout, stderr)
    } else if parsed.init_data_dir {
        sftpuploader_cli::init_data_dir(&inputs, stdout, stderr)
    } else if let Some(id) = &parsed.retry_failed {
        match RunId::parse_str(id) {
            Ok(retry_of) => sftpuploader_cli::retry_failed_shared(
                &inputs,
                retry_of,
                &parsed.sources,
                deps(),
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
        sftpuploader_cli::run_headless_shared(&inputs, &parsed.sources, deps(), stdout, stderr)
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
