//! `print-scheduler-sample <kind>`: the scheduler samples built into the
//! binary. The files live once, in `docs/scheduler-samples/`, and are
//! embedded at build time; docs/scheduling.md explains them.

use std::io::Write;

/// The kinds `print-scheduler-sample` accepts, in usage order.
pub const KINDS: [&str; 5] = ["systemd", "cron", "launchd", "task-scheduler", "wrapper"];

/// One file of a sample: the name to save it as, and its text.
struct SampleFile {
    name: &'static str,
    text: &'static str,
}

macro_rules! sample_file {
    ($name:literal) => {
        SampleFile {
            name: $name,
            text: include_str!(concat!("../../../docs/scheduler-samples/", $name)),
        }
    };
}

fn files(kind: &str) -> Option<Vec<SampleFile>> {
    Some(match kind {
        "systemd" => vec![
            sample_file!("sftpuploader.service"),
            sample_file!("sftpuploader.timer"),
        ],
        "cron" => vec![sample_file!("sftpuploader.cron")],
        "launchd" => vec![sample_file!("io.github.bwkodex.sftpuploader.plist")],
        "task-scheduler" => vec![sample_file!("sftpuploader-task.xml")],
        "wrapper" => vec![
            sample_file!("sftpuploader-run.sh"),
            sample_file!("sftpuploader-run.ps1"),
        ],
        _ => return None,
    })
}

/// Prints the sample `kind` to `stdout` and returns the exit code: 0, or 2
/// (with a message on `stderr`) for an unknown or missing kind.
pub fn print_scheduler_sample(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let sample = match args {
        [kind] => files(kind),
        _ => None,
    };
    let Some(sample) = sample else {
        let _ = writeln!(
            stderr,
            "Usage: sftpuploader print-scheduler-sample <{}>",
            KINDS.join("|")
        );
        return 2;
    };
    for (i, file) in sample.iter().enumerate() {
        if sample.len() > 1 {
            let separator = if i == 0 { "" } else { "\n" };
            let _ = writeln!(stdout, "{separator}# ---- save as {} ----", file.name);
        }
        let _ = stdout.write_all(file.text.as_bytes());
    }
    0
}
