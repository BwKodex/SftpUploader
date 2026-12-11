//! The progress meter behind `RunHandle::progress()`: shared counters, a
//! 250 ms ticker publishing snapshots, and the Upload Speed rule.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::remote::AckedBytes;
use crate::run::{ActiveTransfer, Phase, ProgressSnapshot};

/// The meter tick: about 4 snapshots a second.
pub(crate) const TICK: Duration = Duration::from_millis(250);
/// Upload Speed is smoothed over this window of acknowledgement samples.
const SPEED_WINDOW: Duration = Duration::from_secs(2);

struct Active {
    id: u64,
    source: String,
    path: String,
    total: u64,
    acked: Arc<AckedBytes>,
    samples: VecDeque<(Instant, u64)>,
}

impl Active {
    fn sample(&mut self) -> ActiveTransfer {
        let (bytes, at) = self.acked.sample();
        if self.samples.back().is_none_or(|&(_, b)| b != bytes) {
            self.samples.push_back((at, bytes));
        }
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|&(t, _)| at.duration_since(t) > SPEED_WINDOW)
        {
            self.samples.pop_front();
        }
        let speed = match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, b0)), Some(&(t1, b1))) if self.samples.len() >= 2 && t1 > t0 => {
                Some((b1 - b0) as f64 / t1.duration_since(t0).as_secs_f64())
            }
            _ => None,
        };
        ActiveTransfer {
            source: self.source.clone(),
            path: self.path.clone(),
            bytes_acked: bytes,
            bytes_total: self.total,
            speed,
        }
    }
}

struct State {
    snapshot: ProgressSnapshot,
    /// Bytes of finished files.
    bytes_done: u64,
    active: Vec<Active>,
    next_id: u64,
}

/// Cheap to clone; all clones feed one watch channel.
#[derive(Clone)]
pub(crate) struct Meter {
    state: Arc<Mutex<State>>,
    tx: Arc<watch::Sender<ProgressSnapshot>>,
    stop: CancellationToken,
}

/// Identifies one active transfer in the meter.
pub(crate) struct TransferId(u64);

impl Meter {
    /// Starts the ticker task.
    pub(crate) fn start(tx: watch::Sender<ProgressSnapshot>) -> Self {
        let snapshot = tx.borrow().clone();
        let meter = Self {
            state: Arc::new(Mutex::new(State {
                snapshot,
                bytes_done: 0,
                active: Vec::new(),
                next_id: 0,
            })),
            tx: Arc::new(tx),
            stop: CancellationToken::new(),
        };
        let ticker = meter.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = ticker.stop.cancelled() => break,
                    _ = interval.tick() => ticker.publish(),
                }
            }
        });
        meter
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self) {
        let snapshot = {
            let mut state = self.lock();
            let active: Vec<ActiveTransfer> = state.active.iter_mut().map(Active::sample).collect();
            let speeds: Vec<f64> = active.iter().filter_map(|a| a.speed).collect();
            state.snapshot.total_speed = if speeds.is_empty() {
                None
            } else {
                Some(speeds.iter().sum())
            };
            state.snapshot.bytes_acked =
                state.bytes_done + active.iter().map(|a| a.bytes_acked).sum::<u64>();
            state.snapshot.active = active;
            state.snapshot.clone()
        };
        self.tx.send_replace(snapshot);
    }

    pub(crate) fn phase(&self, phase: Phase, source: Option<&str>) {
        {
            let mut state = self.lock();
            state.snapshot.phase = phase;
            state.snapshot.source = source.map(str::to_owned);
        }
        self.publish();
    }

    pub(crate) fn add_planned(&self, files: u64, bytes: u64) {
        let mut state = self.lock();
        state.snapshot.files_total += files;
        state.snapshot.bytes_total += bytes;
    }

    pub(crate) fn begin(
        &self,
        source: &str,
        path: &str,
        total: u64,
        acked: Arc<AckedBytes>,
    ) -> TransferId {
        let id = {
            let mut state = self.lock();
            let id = state.next_id;
            state.next_id += 1;
            state.active.push(Active {
                id,
                source: source.to_owned(),
                path: path.to_owned(),
                total,
                acked,
                samples: VecDeque::new(),
            });
            id
        };
        self.publish();
        TransferId(id)
    }

    /// Ends a transfer; `delivered_bytes` count as done (0 when it failed).
    pub(crate) fn end(&self, transfer: TransferId, delivered_bytes: u64) {
        {
            let mut state = self.lock();
            state.active.retain(|a| a.id != transfer.0);
            state.bytes_done += delivered_bytes;
            state.snapshot.files_done += 1;
        }
        self.publish();
    }

    /// Drops a transfer that will be attempted again: neither its bytes nor
    /// the file count as done.
    pub(crate) fn abandon(&self, transfer: TransferId) {
        self.lock().active.retain(|a| a.id != transfer.0);
        self.publish();
    }

    /// Publishes the final, clearing snapshot and stops the ticker.
    pub(crate) fn finish(&self) {
        self.stop.cancel();
        {
            let mut state = self.lock();
            state.active.clear();
            state.snapshot.phase = Phase::Finished;
            state.snapshot.source = None;
        }
        self.publish();
    }
}
