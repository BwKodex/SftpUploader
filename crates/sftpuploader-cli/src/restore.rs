//! `sftpuploader restore --from <dir> --to <dir> [--dry-run]`: the CLI face
//! of [`sftpuploader_core::restore::restore`] (docs/spec/packaging.md).
//!
//! stdout gets one summary line
//! (`restored=N present=N verified=N failed=N exit=N`); stderr names the
//! Manifest used and every file that failed. Exit codes as for every command.

use std::io::Write;
use std::path::PathBuf;

use sftpuploader_core::restore::{RestoreEvent, RestoreRequest, RestoreStatus, restore};

const USAGE: &str = "Usage: sftpuploader restore --from <dir> --to <dir> [--dry-run]";

/// Runs the subcommand; `args` are the arguments after `restore`.
pub fn restore_command(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let Some(request) = parse(args) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 2;
    };
    let report = restore(&request, &mut |event| match event {
        RestoreEvent::ManifestChosen {
            manifest, complete, ..
        } => {
            let _ = writeln!(stderr, "restore: using Manifest {}", manifest.display());
            if !complete {
                let _ = writeln!(
                    stderr,
                    "restore: the Manifest is incomplete; its failed and deferred files are not on the server"
                );
            }
        }
        RestoreEvent::Item(item) if item.status == RestoreStatus::Failed => {
            let from = item
                .archive
                .as_deref()
                .map(|archive| format!(" (from {archive})"))
                .unwrap_or_default();
            let _ = writeln!(
                stderr,
                "restore: failed {}{from}: {}",
                item.path,
                item.reason.as_deref().unwrap_or("")
            );
        }
        RestoreEvent::Item(_) => {}
    });
    if let Some(error) = &report.error {
        let _ = writeln!(stderr, "restore: {error}");
    }
    let code = report.exit_code.code();
    let _ = writeln!(
        stdout,
        "restored={} present={} verified={} failed={} exit={code}",
        report.restored, report.already_present, report.verified, report.failed
    );
    code
}

fn parse(args: &[String]) -> Option<RestoreRequest> {
    let (mut from, mut to, mut dry_run) = (None, None, false);
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--from" => from = Some(PathBuf::from(iter.next()?)),
            "--to" => to = Some(PathBuf::from(iter.next()?)),
            "--dry-run" => dry_run = true,
            _ => return None,
        }
    }
    Some(RestoreRequest {
        from: from?,
        to: to?,
        dry_run,
    })
}
