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
/// A presented frame slower than this is kept for P99 attribution, even when
/// no single measured operation crossed [`TRACK_MS`].
pub(crate) const HITCH_MS: u64 = 50;
/// At most this many immediate lines in a window; the rest stay in the ring
/// and in the exact counters below.
const LOG_WINDOW_MS: u64 = 15_000;
const LOG_LIMIT: u64 = 16;
const RING: usize = 24;
/// Recent presented frames and the measured operations inside each one. The
/// P99 line is computed over a longer history, so this ring keeps enough
/// frames to name the causes of the tail without allocating every frame.
const CAUSE_RING: usize = 128;

/// One measured operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stall {
    pub(crate) op: &'static str,
    pub(crate) thread: String,
    pub(crate) ms: u64,
    pub(crate) resource: String,
    pub(crate) at_ms: u64,
    /// The present this operation was preparing, not the thread's own idea
    /// of a frame: a stall can finish after the title has begun the next one.
    pub(crate) present: u64,
}

/// One cause inside a presented frame. `op` is the stable label; the strings
/// only identify the worst instance of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FrameCause {
    pub(crate) op: &'static str,
    pub(crate) ms: u64,
    pub(crate) max_ms: u64,
    pub(crate) calls: u64,
    pub(crate) resource: String,
    pub(crate) thread: String,
}

/// A presented frame and the measured work that explains its duration.
#[derive(Clone, Debug)]
pub(crate) struct FrameAttribution {
    /// The frame number the host presented.
    pub(crate) frame_id: u64,
    /// The internal present ordinal, counted at the meter.
    pub(crate) present: u64,
    pub(crate) ms: f64,
    pub(crate) causes: Vec<FrameCause>,
    /// Present-to-present time with no single operation over [`TRACK_MS`].
    pub(crate) gap_ms: u64,
}

#[derive(Default)]
struct FrameBucket {
    present: u64,
    causes: Vec<FrameCause>,
    gap_ms: u64,
}

impl FrameBucket {
    const fn new(present: u64) -> Self {
        Self { present, causes: Vec::new(), gap_ms: 0 }
    }

    fn add(&mut self, stall: &Stall) {
        if let Some(cause) = self.causes.iter_mut().find(|c| c.op == stall.op) {
            cause.ms += stall.ms;
            cause.calls += 1;
            if stall.ms > cause.max_ms {
                cause.max_ms = stall.ms;
                cause.resource = stall.resource.clone();
                cause.thread = stall.thread.clone();
            }
            return;
        }
        self.causes.push(FrameCause {
            op: stall.op,
            ms: stall.ms,
            max_ms: stall.ms,
            calls: 1,
            resource: stall.resource.clone(),
            thread: stall.thread.clone(),
        });
    }

    fn sorted(mut self) -> Vec<FrameCause> {
        self.causes.sort_unstable_by(|a, b| {
            b.ms.cmp(&a.ms)
                .then_with(|| b.max_ms.cmp(&a.max_ms))
                .then_with(|| a.op.cmp(b.op))
        });
        self.causes.truncate(4);
        self.causes
    }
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
/// Operations since the last presented frame, always accessed with `PRESENT`
/// under the same lock so an operation cannot land in a frame that has
/// already been attributed.
static CURRENT: Mutex<FrameBucket> = Mutex::new(FrameBucket::new(0));
static PRESENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ATTRIBUTIONS: Mutex<std::collections::VecDeque<FrameAttribution>> =
    Mutex::new(std::collections::VecDeque::new());
/// Exact presented-frame counts since the last frame line: `[HITCH_MS,
/// FREEZE_MS]` and over. An operation count cannot answer how many frames
/// were actually slow.
static FRAME_COUNTS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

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
    // Read the present ordinal while holding the current frame's bucket: the
    // meter swaps both under this lock, so a slow operation can only be
    // blamed on the frame it was actually preparing.
    let mut current = lock(&CURRENT);
    let present = PRESENT.load(std::sync::atomic::Ordering::Relaxed);
    if current.present != present {
        *current = FrameBucket::new(present);
    }
    let thread = std::thread::current();
    let stall = Stall {
        op,
        thread: thread.name().unwrap_or("unnamed").to_owned(),
        ms,
        resource: resource.to_owned(),
        at_ms: crate::host::now_ms(),
        present,
    };
    current.add(&stall);
    drop(current);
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

/// Records a long present-to-present gap that no single [`observe`] call
/// explains. It is kept beside the frame's causes instead of as a cause, so
/// it never hides the operations that were measured.
pub(crate) fn present_gap(ms: u64) {
    if ms < TRACK_MS {
        return;
    }
    let mut current = lock(&CURRENT);
    let present = PRESENT.load(std::sync::atomic::Ordering::Relaxed);
    if current.present != present {
        *current = FrameBucket::new(present);
    }
    current.gap_ms = current.gap_ms.saturating_add(ms);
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
            present = stall.present,
            "major freeze attributed"
        );
    }
}

/// Closes the current attribution bucket at a presented frame. The frame ID
/// comes from the host's present call; `present` is our own ordinal so frames
/// with the same title token can still be told apart after a restart.
pub(crate) fn frame_done(frame_id: u64, frame_ms: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let (present, bucket) = {
        let mut current = lock(&CURRENT);
        let present = PRESENT.fetch_add(1, Relaxed);
        let taken = std::mem::replace(&mut *current, FrameBucket::new(present + 1));
        (present, taken)
    };
    if frame_ms >= HITCH_MS as f64 {
        FRAME_COUNTS[0].fetch_add(1, Relaxed);
        if frame_ms >= FREEZE_MS as f64 {
            FRAME_COUNTS[1].fetch_add(1, Relaxed);
        }
    }
    if frame_ms < HITCH_MS as f64 && bucket.causes.is_empty() && bucket.gap_ms == 0 {
        return;
    }
    let gap_ms = bucket.gap_ms;
    let attribution = FrameAttribution {
        frame_id,
        present,
        ms: frame_ms,
        causes: bucket.sorted(),
        gap_ms,
    };
    let mut ring = lock(&ATTRIBUTIONS);
    ring.push_back(attribution);
    while ring.len() > CAUSE_RING {
        ring.pop_front();
    }
}

fn describe(attribution: &FrameAttribution) -> String {
    let causes = if attribution.causes.is_empty() {
        "no measured operation crossed the tracking threshold".to_owned()
    } else {
        attribution
            .causes
            .iter()
            .map(|c| {
                format!(
                    "{} {} ms in {} calls (worst {} ms, {} on {})",
                    c.op, c.ms, c.calls, c.max_ms, c.thread, c.resource
                )
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let gap = if attribution.gap_ms >= TRACK_MS {
        if attribution.causes.is_empty() {
            format!(
                "; no single operation crossed the {TRACK_MS} ms tracking threshold; {} ms present-to-present gap unattributed",
                attribution.gap_ms
            )
        } else {
            format!("; raw present-to-present gap {} ms", attribution.gap_ms)
        }
    } else {
        String::new()
    };
    format!(
        "frame {} (present {}) {:.1} ms: {}{}",
        attribution.frame_id, attribution.present, attribution.ms, causes, gap
    )
}

/// Logs exact slow-frame counts and names the measured causes of the most
/// recent frames in the P99 tail. Called with the same history as the frame
/// line, so one line explains the percentile beside it.
pub(crate) fn hitch_line(p99_ms: f64, p99_9_ms: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [slow, severe] = FRAME_COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let threshold = p99_ms.max(HITCH_MS as f64);
    let tail: Vec<String> = lock(&ATTRIBUTIONS)
        .iter()
        .rev()
        .filter(|a| a.ms >= threshold)
        .take(6)
        .map(describe)
        .collect();
    tracing::info!(
        "frame pacing attribution [p99 {p99_ms:.1} ms, p99.9 {p99_9_ms:.1} ms]: \
         {slow} frames >= {HITCH_MS} ms and {severe} frames >= {FREEZE_MS} ms since the last line; \
         causes of recent tail frames (milliseconds summed across threads): {}",
        tail.join("; ")
    );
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
    use std::sync::atomic::Ordering::Relaxed;
    lock(&ENTRIES).clear();
    lock(&RING_STALLS).clear();
    lock(&ATTRIBUTIONS).clear();
    *lock(&CURRENT) = FrameBucket::new(0);
    PRESENT.store(0, Relaxed);
    for count in &FRAME_COUNTS {
        count.store(0, Relaxed);
    }
    LOGGED.store(0, Relaxed);
    LOG_WINDOW.store(0, Relaxed);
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
        assert_eq!(last_stalls[0].present, 0, "both were preparing the first present");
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

        // Attribution is per presented frame, with causes summed on the
        // stable operation label rather than the changing resource string.
        clear();
        observe("pipeline wait", "abc", Duration::from_millis(40));
        observe("pipeline wait", "def", Duration::from_millis(20));
        observe("waiting for landings: a blocking fence wait", "fence 9", Duration::from_millis(90));
        frame_done(123, 142.5);
        {
            let ring = lock(&ATTRIBUTIONS);
            assert_eq!(ring.len(), 1);
            let a = ring.back().unwrap();
            assert_eq!(a.frame_id, 123);
            assert_eq!(a.present, 0);
            assert!((a.ms - 142.5).abs() < 0.01);
            assert_eq!(a.causes.len(), 2);
            assert_eq!(a.causes[0].op, "waiting for landings: a blocking fence wait");
            assert_eq!(a.causes[0].ms, 90);
            assert_eq!(a.causes[1].op, "pipeline wait");
            assert_eq!(a.causes[1].ms, 60, "both pipeline waits are one cause");
            assert_eq!(a.causes[1].calls, 2);
        }
        assert_eq!(FRAME_COUNTS[0].load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(FRAME_COUNTS[1].load(std::sync::atomic::Ordering::Relaxed), 1);

        // A quick frame with no measured work does not fill the tail ring;
        // one with a measured operation is kept even when it is quick.
        frame_done(124, 20.0);
        assert_eq!(lock(&ATTRIBUTIONS).len(), 1);
        observe("sweep", "queue", Duration::from_millis(12));
        frame_done(125, 12.0);
        {
            let ring = lock(&ATTRIBUTIONS);
            assert_eq!(ring.len(), 2);
            assert_eq!(ring.back().unwrap().frame_id, 125);
            assert_eq!(ring.back().unwrap().causes[0].op, "sweep");
        }
        assert_eq!(FRAME_COUNTS[0].load(std::sync::atomic::Ordering::Relaxed), 1);

        // A long frame with no measured operation keeps its raw gap, so a
        // freeze can be named even when nothing crossed the threshold.
        clear();
        present_gap(321);
        frame_done(126, 330.0);
        {
            let ring = lock(&ATTRIBUTIONS);
            let a = ring.back().unwrap();
            assert_eq!(a.gap_ms, 321);
            let described = describe(a);
            assert!(described.contains("321 ms present-to-present gap unattributed"), "{described}");
        }

        // A measured cause must not hide the rest of a long frame either: the
        // raw gap stays visible beside the operations that were timed.
        clear();
        observe("pipeline wait", "fence 12", Duration::from_millis(40));
        present_gap(322);
        frame_done(127, 330.0);
        {
            let ring = lock(&ATTRIBUTIONS);
            let a = ring.back().unwrap();
            assert_eq!(a.causes.len(), 1);
            assert_eq!(a.gap_ms, 322);
            let described = describe(a);
            assert!(described.contains("pipeline wait 40 ms"), "{described}");
            assert!(described.contains("raw present-to-present gap 322 ms"), "{described}");
        }
        clear();
    }
}
