//! The `Clock` seam: wall-clock time.
//!
//! Wall-clock time (Manifest timestamps, `startedAt`, Too Recent ages, the
//! `{date}` placeholders) comes from a [`Clock`]. Elapsed time (progress
//! ticks, Upload Speed, Upload Time, retry delays) uses `tokio::time`, which
//! tests pause and advance (`#[tokio::test(start_paused = true)]`).

use time::OffsetDateTime;

pub trait Clock: Send + Sync {
    /// The current time in UTC.
    fn now(&self) -> OffsetDateTime;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}
