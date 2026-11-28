//! Freeze attribution: the operation, thread, duration and resource behind
//! each long wait or sweep. Unlike the opt-in timeline this is always on, and
//! costs one duration comparison on the fast path: only operations of at
//! least [`TRACK_MS`] take a lock or allocate.
//!
//! Exact counters are kept even when the immediate log lines are throttled,
//! so a runaway cannot hide the number or length of real freezes. Nothing
//! here changes a frame's work: it only says where the time went.

use std::sync::Mutex;
use std::time::Duration;

/// Shorter operations are not frame-threatening and are not kept.
pub(crate) const TRACK_MS: u64 = 10;
/// A single operation this long can cost a whole frame.
pub(crate) const FREEZE_MS: u64 = 100;
const BAD_MS: u64 = 500;
const WORST_MS: u64 = 1_000;
/// At most this many immediate lines in a window; the rest stay in the ring
/// and in the exact counters below.
const LOG_WINDOW_MS: u64 = 15_000;
const LOG_LIMIT: u64 = 16;
const RING: usize = 24;

/// One measured operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stall {
    pub(crate) op: &'static str,
    pub(crate) thread: String,
    pub(crate) ms: u64,
    pub(crate) resource: String,
    pub(crate) at_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) calls: u64,
    pub(crate) total_ms: u64,
    pub(crate) max_ms: u64,
    pub(crate) freezes: u64,
    pub(crate) bad: u64,
    pub(crate) worst: u64,
}

impl Counts {
    fn add(&mut self, ms: u64) {
        self.calls += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        if ms >= TRACK_MS.max(FREEZE_MS) {
            self.freezes += 1;
        }
        if ms >= BAD_MS {
            self.bad += 1;
        }
        if ms >= WORST_MS {
            self.worst += 1;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) op: &'static str,
    pub(crate) counts: Counts,
    pub(crate) last: Option<Stall>,
}

struct Entry {
    summary: Summary,
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static RING_STALLS: Mutex<Vec<Stall>> = Mutex::new(Vec::new());
static LOG_WINDOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Records `elapsed` for `op` on the calling thread, naming what it worked
/// on. `resource` is a shader list, a submission, a subsystem, whatever the
/// caller can identify; it is copied only for operations worth keeping.
pub(crate) fn observe(op: &'static str, resource: &str, elapsed: Duration) {
    let ms = elapsed.as_millis() as u64;
    if ms < TRACK_MS {
        return;
    }
    let thread = std::thread::current();
    let stall = Stall {
        op,
        thread: thread.name().unwrap_or("unnamed").to_owned(),
        ms,
        resource: resource.to_owned(),
        at_ms: crate::host::now_ms(),
    };
    {
        let mut entries = lock(&ENTRIES);
        let at = entries
            .iter()
            .position(|e| e.summary.op == op)
            .unwrap_or_else(|| {
                entries.push(Entry {
                    summary: Summary {
                        op,
                        counts: Counts::default(),
                        last: None,
                    },
                });
                entries.len() - 1
            });
        let entry = &mut entries[at];
        entry.summary.counts.add(ms);
        if ms >= FREEZE_MS {
            entry.summary.last = Some(stall.clone());
        }
    }
    if ms >= FREEZE_MS {
        let ring = &mut *lock(&RING_STALLS);
        ring.insert(0, stall.clone());
        ring.truncate(RING);
        log(&stall);
    }
}

fn log(stall: &Stall) {
    use std::sync::atomic::Ordering::Relaxed;
    let now = crate::host::now_ms();
    let window = LOG_WINDOW.load(Relaxed);
    if now.saturating_sub(window) >= LOG_WINDOW_MS
        && LOG_WINDOW
            .compare_exchange(window, now, Relaxed, Relaxed)
            .is_ok()
    {
        LOGGED.store(0, Relaxed);
    }
    if LOGGED.fetch_add(1, Relaxed) < LOG_LIMIT {
        tracing::warn!(
            op = stall.op,
            thread = %stall.thread,
            ms = stall.ms,
            resource = %stall.resource,
            "major freeze attributed"
        );
    }
}

/// Exact counters and the worst recent instance of every tracked operation,
/// largest total first. Suitable for tests and for the periodic report.
pub(crate) fn snapshot() -> Vec<Summary> {
    let mut out: Vec<Summary> = lock(&ENTRIES).iter().map(|e| e.summary.clone()).collect();
    out.sort_unstable_by_key(|s| std::cmp::Reverse(s.counts.total_ms));
    out
}

/// The last major freezes, newest first, with their thread and resource.
pub(crate) fn recent() -> Vec<Stall> {
    lock(&RING_STALLS).clone()
}

/// Logs one summary per window. The counts are exact; only the number of
/// immediate lines is bounded.
pub(crate) fn log_due() {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(std::sync::atomic::Ordering::Relaxed);
    if now < last + LOG_WINDOW_MS
        || LAST
            .compare_exchange(
                last,
                now,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
    {
        return;
    }
    let summaries = snapshot();
    if !summaries.is_empty() {
        let lines: Vec<String> = summaries
            .iter()
            .map(|s| {
                let worst = s
                    .last
                    .as_ref()
                    .map(|w| format!("{}, {} on {}", w.ms, w.thread, w.resource))
                    .unwrap_or_else(|| "none".into());
                format!(
                    "{}: {} calls, {} ms total, max {} ms, {}+ ms {}, {}+ ms {}, {}+ ms {} (worst: {})",
                    s.op,
                    s.counts.calls,
                    s.counts.total_ms,
                    s.counts.max_ms,
                    FREEZE_MS,
                    s.counts.freezes,
                    BAD_MS,
                    s.counts.bad,
                    WORST_MS,
                    s.counts.worst,
                    worst
                )
            })
            .collect();
        tracing::warn!(
            "stalls [every operation >= {TRACK_MS} ms, exact counts]: {}",
            lines.join(" | ")
        );
    }
    let recent = recent();
    if !recent.is_empty() {
        let lines: Vec<String> = recent
            .iter()
            .take(8)
            .map(|s| format!("{} ms on {} in {} ({})", s.ms, s.thread, s.op, s.resource))
            .collect();
        tracing::warn!(
            "stalls: the most recent major freezes were {}",
            lines.join("; ")
        );
    }
}

#[cfg(test)]
pub(crate) fn clear() {
    lock(&ENTRIES).clear();
    lock(&RING_STALLS).clear();
    LOGGED.store(0, std::sync::atomic::Ordering::Relaxed);
    LOG_WINDOW.store(0, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_only_slow_operations_and_counts_every_instance() {
        // One test: the recorders are process-wide, and parallel tests would
        // clear each other's entries.
        clear();
        observe("sweep", "nothing", Duration::from_millis(9));
        assert!(snapshot().is_empty(), "a fast operation is not a freeze");
        observe("sweep", "texture copies", Duration::from_millis(12));
        observe("sweep", "texture copies", Duration::from_millis(120));
        observe("pipeline wait", "abc+def", Duration::from_millis(700));
        let all = snapshot();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].op, "pipeline wait", "largest total first");
        let sweep = all.iter().find(|s| s.op == "sweep").unwrap();
        assert_eq!(
            sweep.counts,
            Counts {
                calls: 2,
                total_ms: 132,
                max_ms: 120,
                freezes: 1,
                bad: 0,
                worst: 0
            }
        );
        let last = sweep.last.as_ref().unwrap();
        assert_eq!(last.ms, 120);
        assert_eq!(last.resource, "texture copies");
        assert!(!last.thread.is_empty());
        let pipeline = all.iter().find(|s| s.op == "pipeline wait").unwrap();
        assert_eq!(pipeline.counts.freezes, 1);
        assert_eq!(pipeline.counts.bad, 1);
        assert_eq!(pipeline.counts.worst, 0);

        let last_stalls = recent();
        assert_eq!(last_stalls.len(), 2, "both major freezes are kept");
        assert_eq!(last_stalls[0].op, "pipeline wait");
        assert_eq!(last_stalls[0].resource, "abc+def");
        assert_eq!(last_stalls[1].ms, 120);

        // More freezes than the immediate-log window still count exactly.
        clear();
        for _ in 0..LOG_LIMIT * 2 {
            observe("fence", "submission 7", Duration::from_millis(250));
        }
        let summary = snapshot();
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].counts.calls, LOG_LIMIT * 2);
        assert_eq!(summary[0].counts.freezes, LOG_LIMIT * 2);
        assert_eq!(summary[0].counts.total_ms, LOG_LIMIT * 2 * 250);
        assert_eq!(recent().len(), RING, "the ring holds the last freezes");
        clear();
    }
}
