//! `sftpuploader diagnostics --out <file> [--config <path>] [--data-dir <path>]`:
//! writes the masked Diagnostics Bundle (docs/spec/delivery.md) and lists
//! what it holds and what was left out. Nothing is sent anywhere.

use std::io::Write;
use std::path::PathBuf;

use sftpuploader_core::config::{Config, ConfigInputs, load};
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::diagnostics::{Bundle, DiagnosticsContext, collect};
use sftpuploader_engine::logging::{LogSetup, Redactor, Surface};
use sftpuploader_engine::secrets::LayeredSecrets;

const USAGE: &str =
    "Usage: sftpuploader diagnostics --out <file> [--config <path>] [--data-dir <path>]";

/// The subcommand; `args` follow `diagnostics`. Exits 0 once written, 2 on
/// unusable arguments or when the file cannot be written.
pub fn diagnostics_command(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let (mut out, mut config, mut data_dir) = (None, None, None);
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let slot = match arg.as_str() {
            "--out" => &mut out,
            "--config" => &mut config,
            "--data-dir" => &mut data_dir,
            _ => return usage(stderr),
        };
        match iter.next() {
            Some(value) => *slot = Some(PathBuf::from(value)),
            None => return usage(stderr),
        }
    }
    let Some(out) = out else {
        return usage(stderr);
    };
    let inputs = ConfigInputs::from_process(config, data_dir);
    let bundle = bundle_for(&inputs);
    if let Err(e) = bundle.write_to(&out) {
        let _ = writeln!(stderr, "sftpuploader: cannot write {}: {e}", out.display());
        return ExitCode::ConfigError.code();
    }
    let _ = write_listing(&bundle, stdout);
    let _ = writeln!(stdout, "wrote {}", out.display());
    ExitCode::Ok.code()
}

/// The bundle of this account for `inputs`: the log folder the
/// configuration selects, every Secret this process can read as values to
/// keep out.
pub fn bundle_for(inputs: &ConfigInputs) -> Bundle {
    let loaded = load(inputs);
    let config = loaded.config();
    let env = |name: &str| std::env::var(name).ok();
    let default = Config::default();
    let log_dir = LogSetup::from_config(Surface::Headless, config.unwrap_or(&default), &env)
        .log_dir()
        .map(PathBuf::from);
    let redactor = Redactor::for_secrets(&LayeredSecrets::from_process().0, config);
    collect(inputs, &DiagnosticsContext::from_process(log_dir, redactor))
}

/// One line per part: `included: <id>  <title>` or `omitted: <id>  <reason>`.
pub fn write_listing(bundle: &Bundle, out: &mut dyn Write) -> std::io::Result<()> {
    for part in &bundle.parts {
        writeln!(out, "included: {}  {}", part.id, part.title)?;
    }
    for part in &bundle.omitted {
        writeln!(out, "omitted: {}  {}", part.id, part.reason)?;
    }
    Ok(())
}

fn usage(stderr: &mut dyn Write) -> u8 {
    let _ = writeln!(stderr, "{USAGE}");
    ExitCode::ConfigError.code()
}
