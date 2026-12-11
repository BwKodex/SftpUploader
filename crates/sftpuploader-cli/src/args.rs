//! The command line of the `sftpuploader` binary (docs/spec/parity-and-cli.md):
//! exactly one action, flags in any order. Subcommands (`restore`,
//! `diagnostics`, `print-scheduler-sample`) are dispatched before this.

use std::path::PathBuf;

use sftpuploader_core::config::{ConfigInputs, FlagSetting};

use crate::dry_run::SourceArg;

/// The usage text (`--help`, and after an argument error).
pub const USAGE: &str = "\
Usage: sftpuploader <action> [options]

Actions (exactly one):
  --headless                   upload every enabled Source (the scheduled Run)
  --dry-run                    plan offline and print the Plan Summary
  --retry-failed <run-id>      upload again the files that failed in a past Run
  --export-run <run-id>        write the Report of a past Run
  --list-runs                  list the Run History, newest first
  --check-connection           connect to the Destination once and report how
  --validate-config            check the configuration
  --init-data-dir              create the shared Data Directory (administrator)
  --list-secrets               list the Secrets and where they come from
  --set-secret <name>          store a Secret (the value is read from stdin)
  --clear-secret <name>        remove a stored Secret
  --tui                        open the terminal UI
  --configure                  open the terminal UI's Settings
  --version                    print the version
  --help                       print this text

Options:
  --config <path>              the Machine Config file
  --data-dir <path>            the Data Directory (sets state.path)
  --log-level <level>          error, warn, info, debug or trace
  --source <name>[=<path>]     limit a Run to this Source (repeatable); =<path>
                               plans a copy elsewhere (--dry-run only)
  --report <path>              where the Report goes (--headless, --retry-failed,
                               --export-run) or the per-file plan (--dry-run)
  --report-format <json|csv>   the Report's format (sets report.format)
  --rehash-all                 hash every same-size file to detect changes
                               (sets upload.rehash_all)
  --strict                     plan warnings exit 1 (--dry-run)
  --limit <n>                  list the newest n Runs only (--list-runs)

Subcommands:
  sftpuploader restore --from <dir> --to <dir> [--dry-run]
  sftpuploader diagnostics --out <file> [--config <path>] [--data-dir <path>]
  sftpuploader print-scheduler-sample <systemd|cron|launchd|task-scheduler|wrapper>";

/// The parsed command line.
#[derive(Debug, Default, Clone)]
pub struct Args {
    pub headless: bool,
    pub dry_run: bool,
    pub strict: bool,
    pub report: Option<PathBuf>,
    pub report_format: Option<String>,
    pub sources: Vec<SourceArg>,
    pub retry_failed: Option<String>,
    pub export_run: Option<String>,
    pub limit: Option<usize>,
    pub rehash_all: bool,
    pub check_connection: bool,
    pub tui: bool,
    pub configure: bool,
    pub validate_config: bool,
    pub list_runs: bool,
    pub init_data_dir: bool,
    pub list_secrets: bool,
    pub set_secret: Option<String>,
    pub clear_secret: Option<String>,
    pub config: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub log_level: Option<String>,
}

impl Args {
    /// Parses the arguments after the program name. The error says what is
    /// wrong (exit 2 with the usage text).
    pub fn parse(args: &[String]) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let mut value = || {
                iter.next()
                    .cloned()
                    .ok_or_else(|| format!("{arg} needs a value"))
            };
            match arg.as_str() {
                "--headless" => parsed.headless = true,
                "--dry-run" => parsed.dry_run = true,
                "--strict" => parsed.strict = true,
                "--report" => parsed.report = Some(value()?.into()),
                "--report-format" => parsed.report_format = Some(value()?),
                "--source" => parsed.sources.push(SourceArg::parse(&value()?)),
                "--retry-failed" => parsed.retry_failed = Some(value()?),
                "--export-run" => parsed.export_run = Some(value()?),
                "--limit" => {
                    let text = value()?;
                    parsed.limit = Some(
                        text.parse()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or_else(|| format!("--limit {text}: not a positive number"))?,
                    );
                }
                "--rehash-all" => parsed.rehash_all = true,
                "--check-connection" => parsed.check_connection = true,
                "--tui" => parsed.tui = true,
                "--configure" => parsed.configure = true,
                "--validate-config" => parsed.validate_config = true,
                "--list-runs" => parsed.list_runs = true,
                "--init-data-dir" => parsed.init_data_dir = true,
                "--list-secrets" => parsed.list_secrets = true,
                // The value never comes from argv: only the name follows.
                "--set-secret" => parsed.set_secret = Some(value()?),
                "--clear-secret" => parsed.clear_secret = Some(value()?),
                "--config" => parsed.config = Some(value()?.into()),
                "--data-dir" => parsed.data_dir = Some(value()?.into()),
                "--log-level" => parsed.log_level = Some(value()?),
                other => return Err(format!("unknown argument {other}")),
            }
        }
        parsed.check()?;
        Ok(parsed)
    }

    /// `--headless --dry-run` is a Dry Run.
    fn is_headless_run(&self) -> bool {
        self.headless && !self.dry_run
    }

    fn check(&self) -> Result<(), String> {
        let run = self.is_headless_run() || self.retry_failed.is_some();
        if self.retry_failed.is_some() && self.dry_run {
            return Err("--retry-failed cannot be combined with --dry-run".into());
        }
        let only = |flag: &str, given: bool, allowed: bool, with: &str| {
            if given && !allowed {
                Err(format!("{flag} works only with {with}"))
            } else {
                Ok(())
            }
        };
        only("--strict", self.strict, self.dry_run, "--dry-run")?;
        only(
            "--report",
            self.report.is_some(),
            run || self.dry_run || self.export_run.is_some(),
            "--headless, --retry-failed, --export-run or --dry-run",
        )?;
        only(
            "--report-format",
            self.report_format.is_some(),
            run || self.export_run.is_some(),
            "--headless, --retry-failed or --export-run",
        )?;
        only(
            "--rehash-all",
            self.rehash_all,
            run,
            "--headless or --retry-failed",
        )?;
        only(
            "--limit",
            self.limit.is_some(),
            self.list_runs,
            "--list-runs",
        )?;
        only(
            "--source",
            !self.sources.is_empty(),
            run || self.dry_run,
            "--headless, --retry-failed or --dry-run",
        )?;
        if let Some(arg) = self.sources.iter().find(|a| a.path.is_some())
            && !self.dry_run
        {
            return Err(format!(
                "--source {}=<path> overrides a Source path only for --dry-run",
                arg.name
            ));
        }
        let actions = [
            self.is_headless_run(),
            self.dry_run,
            self.retry_failed.is_some(),
            self.export_run.is_some(),
            self.check_connection,
            self.tui,
            self.configure,
            self.validate_config,
            self.list_runs,
            self.init_data_dir,
            self.list_secrets,
            self.set_secret.is_some(),
            self.clear_secret.is_some(),
        ];
        match actions.iter().filter(|a| **a).count() {
            1 => Ok(()),
            0 => Err("no action given".into()),
            _ => Err("give exactly one action".into()),
        }
    }

    /// The configuration layers, with the flags that set a setting
    /// (`--data-dir`, `--log-level`, `--report-format`, `--rehash-all`) as
    /// Locked Settings.
    pub fn config_inputs(&self) -> ConfigInputs {
        let mut inputs = ConfigInputs::from_process(self.config.clone(), self.data_dir.clone());
        self.add_flags(&mut inputs);
        inputs
    }

    /// Adds the setting flags to `inputs`.
    pub fn add_flags(&self, inputs: &mut ConfigInputs) {
        let mut flag = |flag: &str, key: &str, value: &str| {
            inputs.flags.push(FlagSetting {
                flag: flag.into(),
                key: key.into(),
                value: value.into(),
            });
        };
        if let Some(level) = &self.log_level {
            flag("--log-level", "logging.level", level);
        }
        if let Some(format) = &self.report_format {
            flag("--report-format", "report.format", format);
        }
        if self.rehash_all {
            flag("--rehash-all", "upload.rehash_all", "true");
        }
    }
}
