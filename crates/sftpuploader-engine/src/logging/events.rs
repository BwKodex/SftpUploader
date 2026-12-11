//! Run events and progress as log lines, shared by every surface.

use std::time::Duration;

use crate::{FileOutcome, Phase, ProgressSnapshot, ProgressWatch, RunEvent, RunMode};

/// Logs one Run event: per-file lines under [`super::TARGET_FILE`] (failures
/// at warn, the rest at debug), the key exchange under
/// [`super::TARGET_KEX`], the rest under [`super::TARGET_RUN`].
pub fn log_run_event(event: &RunEvent) {
    match event {
        RunEvent::Started { run_id, mode, .. } => {
            let mode = match mode {
                RunMode::Upload => "upload".to_owned(),
                RunMode::DryRun => "dry run".to_owned(),
                RunMode::Retry { retry_of } => format!("retry of {retry_of}"),
                other => format!("{other:?}").to_lowercase(),
            };
            tracing::info!(target: "sftpuploader::run", "run {run_id} started ({mode})");
        }
        RunEvent::Phase { source, phase } => match source {
            Some(source) => tracing::debug!(target: "sftpuploader::run", "{source}: {phase:?}"),
            None => tracing::debug!(target: "sftpuploader::run", "{phase:?}"),
        },
        RunEvent::Scanned {
            source,
            files,
            bytes,
        } => {
            tracing::info!(target: "sftpuploader::run", "{source}: scanned {files} files, {} bytes", bytes)
        }
        RunEvent::FileOutcome {
            source,
            path,
            outcome,
            reason,
            ..
        } => match outcome {
            FileOutcome::Failed => tracing::warn!(
                target: "sftpuploader::file",
                "{source}/{path} failed: {}",
                reason.as_deref().unwrap_or("no reason given")
            ),
            other => tracing::debug!(
                target: "sftpuploader::file",
                "{source}/{path}: {}{}",
                format!("{other:?}").to_lowercase(),
                reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default()
            ),
        },
        RunEvent::ArchiveBuilt {
            source,
            path,
            members,
            bytes,
        } => tracing::debug!(
            target: "sftpuploader::file",
            "{source}/{path}: Archive built ({members} files, {bytes} bytes)"
        ),
        RunEvent::ToolFile {
            source,
            name,
            outcome,
            reason,
        } => match outcome {
            FileOutcome::Failed => tracing::error!(
                target: "sftpuploader::run",
                "{source}: {name} failed: {}",
                reason.as_deref().unwrap_or("no reason given")
            ),
            other => tracing::info!(
                target: "sftpuploader::run",
                "{source}: {name} {}",
                format!("{other:?}").to_lowercase()
            ),
        },
        RunEvent::KexNegotiated {
            algorithm,
            post_quantum,
        } => tracing::info!(
            target: "sftpuploader::kex",
            "key exchange: {algorithm} ({})",
            if *post_quantum {
                "post-quantum hybrid"
            } else {
                "classical"
            }
        ),
        RunEvent::Warning { source, message } => match source {
            Some(source) => tracing::warn!(target: "sftpuploader::run", "{source}: {message}"),
            None => tracing::warn!(target: "sftpuploader::run", "{message}"),
        },
        RunEvent::SourcePlanned { source, files } => tracing::info!(
            target: "sftpuploader::run",
            "{source}: planned {} files",
            files.len()
        ),
        RunEvent::HostKeyPrompt {
            host, port, sha256, ..
        } => tracing::warn!(
            target: "sftpuploader::run",
            "unknown host key for {host}:{port} ({sha256}); waiting for a decision"
        ),
        RunEvent::HostKeyDecided { accepted } => tracing::info!(
            target: "sftpuploader::run",
            "host key {}",
            if *accepted { "trusted" } else { "rejected" }
        ),
        RunEvent::PlanSummary { .. } => {
            tracing::debug!(target: "sftpuploader::run", "Plan Summary ready")
        }
        RunEvent::Finished { result } => tracing::info!(
            target: "sftpuploader::run",
            "run {} finished: succeeded={} skipped={} failed={} exit={}",
            result.run_id,
            result.totals.succeeded,
            result.totals.skipped,
            result.totals.failed,
            result.exit_code.code()
        ),
    }
}

/// The 10-second file line: counts, bytes, speed and ETA, no names.
pub fn progress_line(snapshot: &ProgressSnapshot) -> String {
    format!(
        "progress: files {}/{} bytes {}/{} speed {} eta {}",
        snapshot.files_done,
        snapshot.files_total,
        snapshot.bytes_acked,
        snapshot.bytes_total,
        snapshot
            .total_speed
            .map_or_else(|| "-".to_owned(), |s| format!("{}B/s", s.round() as u64)),
        eta(snapshot).map_or_else(|| "-".to_owned(), clock_time),
    )
}

/// The live status line of an interactive terminal (uncut): phase, Source,
/// counts, bytes, speed, ETA.
pub fn status_text(snapshot: &ProgressSnapshot) -> String {
    let mut text = format!("{:?}", snapshot.phase).to_lowercase();
    if let Some(source) = &snapshot.source {
        text.push(' ');
        text.push_str(source);
    }
    if snapshot.files_total > 0 || snapshot.phase == Phase::Uploading {
        text.push_str(&format!(
            "  {}/{} files  {} / {}",
            snapshot.files_done,
            snapshot.files_total,
            human_bytes(snapshot.bytes_acked),
            human_bytes(snapshot.bytes_total)
        ));
    }
    if let Some(speed) = snapshot.total_speed {
        text.push_str(&format!("  {}/s", human_bytes(speed.round() as u64)));
    }
    if let Some(eta) = eta(snapshot) {
        text.push_str(&format!("  ETA {}", clock_time(eta)));
    }
    text
}

/// Logs [`progress_line`] under [`super::TARGET_PROGRESS`] every `every`
/// while the Run uploads; returns when the Run ends. Spawn it next to the
/// event loop.
pub async fn log_progress(mut watch: ProgressWatch, every: Duration) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let snapshot = watch.latest();
                if snapshot.phase == Phase::Uploading {
                    tracing::info!(target: "sftpuploader::progress", "{}", progress_line(&snapshot));
                }
            }
            changed = watch.changed() => if changed.is_none() { return },
        }
    }
}

fn eta(snapshot: &ProgressSnapshot) -> Option<u64> {
    let speed = snapshot.total_speed.filter(|s| *s > 0.0)?;
    let left = snapshot.bytes_total.saturating_sub(snapshot.bytes_acked);
    Some((left as f64 / speed).ceil() as u64)
}

fn clock_time(seconds: u64) -> String {
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
