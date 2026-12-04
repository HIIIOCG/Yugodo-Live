//! How long pulses (and optionally single nodes) take, measured on the
//! workflow thread with `std::time::Instant`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

/// Default number of recent pulses the averages and maxima cover.
pub const DEFAULT_WINDOW: usize = 120;
/// Largest accepted window.
pub const MAX_WINDOW: usize = 10_000;

/// Timing figures in a [`crate::Snapshot`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timing {
    /// Wall-clock time of the most recent pulse: from the clock tick or
    /// button press until every event of that pulse was handled (pulling,
    /// computing, writing). Publishing the snapshot is not included.
    pub last: Duration,
    /// Mean over the last `samples` pulses.
    pub average: Duration,
    /// Longest of the last `samples` pulses.
    pub max: Duration,
    /// Pulses currently in the window (at most `window`).
    pub samples: usize,
    /// Window size N (see `Engine::set_timing_window`).
    pub window: usize,
    /// Clock ticks skipped because the thread fell more than one period behind.
    pub skipped_ticks: u64,
    /// Whether per-node timing is on.
    pub node_timing: bool,
    /// Per node id, only while per-node timing is on (empty otherwise).
    pub nodes: Arc<BTreeMap<String, NodeTiming>>,
}

/// Time spent inside one node's own code (`compute`, `on_event`, `on_tick`,
/// `on_external`). Pulling its inputs is not included: that time is counted
/// on the upstream nodes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeTiming {
    /// Total time in the most recent pulse in which the node ran.
    pub last: Duration,
    /// Mean per pulse over the last `samples` pulses in which the node ran.
    pub average: Duration,
    /// Largest per-pulse total over the same pulses.
    pub max: Duration,
    pub samples: usize,
    /// How many calls the node got in its most recent pulse.
    pub calls: u32,
}

/// Fixed-size window of durations with a running sum.
#[derive(Debug, Clone)]
pub(crate) struct Ring {
    buf: VecDeque<Duration>,
    cap: usize,
    sum: Duration,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Ring { buf: VecDeque::with_capacity(cap), cap: cap.max(1), sum: Duration::ZERO }
    }

    pub fn push(&mut self, d: Duration) {
        if self.buf.len() == self.cap
            && let Some(old) = self.buf.pop_front()
        {
            self.sum -= old;
        }
        self.buf.push_back(d);
        self.sum += d;
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn last(&self) -> Duration {
        self.buf.back().copied().unwrap_or_default()
    }

    pub fn average(&self) -> Duration {
        if self.buf.is_empty() { Duration::ZERO } else { self.sum / self.buf.len() as u32 }
    }

    pub fn max(&self) -> Duration {
        self.buf.iter().copied().max().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_window_average_and_max() {
        let ms = Duration::from_millis;
        let mut r = Ring::new(3);
        assert_eq!((r.len(), r.average(), r.max(), r.last()), (0, Duration::ZERO, Duration::ZERO, Duration::ZERO));
        for v in [9, 1, 2, 3] {
            r.push(ms(v));
        }
        // 9 has left the window.
        assert_eq!(r.len(), 3);
        assert_eq!(r.average(), ms(2));
        assert_eq!(r.max(), ms(3));
        assert_eq!(r.last(), ms(3));
    }
}
