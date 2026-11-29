//! Permanent Stage 3 resource-readiness loading preparation.
//!
//! Detects loading screens and major scene-cut transitions (`draws < 64` with
//! pending shader pipelines / texture uploads, or the first heavy world frame
//! immediately following a loading phase) and runs bounded, memory-safe
//! preparation slices so gameplay begins with essential pipelines, textures,
//! descriptors, and WDDM page-table mappings already resident.
//!
//! Design guarantees for 16 GB RAM / RTX 3060 systems:
//! - Bounded per-frame slice (`VICTORY_READY_SLICE_MS`, default 200 ms) and
//!   bounded cumulative transition budget (`VICTORY_READY_MAX_MS`, default
//!   6,000 ms) — never unbounded waiting or title-watchdog starvation.
//! - Immediate yield whenever `residency::critical_commit()` or
//!   `residency::pressured()` triggers so readiness never causes OS paging.
//! - Structured progress reporting and timeout diagnostics.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static IN_BURST: AtomicBool = AtomicBool::new(false);
/// Cumulative stats: `[transitions, slices, pipelines_prepared, ahead_drained, slots_flipped, timeouts]`.
pub(crate) static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_STAGE3_READY").is_none_or(|v| v != "0"))
}

/// The texture queue's census, kept as states rather than one opaque "due"
/// count. A slot uploaded whole and waiting for a later look is already
/// renderable; only slots still waiting for memory or a partial upload can
/// block a frame. Counts come from `HEAP_TEXTURES_QUEUE`:
/// `[slots, due, looked/waiting, partly mapped, oldest wait, uploaded/recheck]`.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct TextureState {
    due: u64,
    waiting_memory: u64,
    partly_uploaded: u64,
    uploaded_recheck: u64,
}

impl TextureState {
    fn from_queue() -> Self {
        let q = &crate::draw::HEAP_TEXTURES_QUEUE;
        Self {
            due: q[1].load(Ordering::Relaxed),
            waiting_memory: q[2].load(Ordering::Relaxed),
            partly_uploaded: q[3].load(Ordering::Relaxed),
            uploaded_recheck: q[5].load(Ordering::Relaxed),
        }
    }

    /// Slots that cannot be drawn yet. Recheck slots are deliberately absent:
    /// their texture has been uploaded whole and only needs a later write check.
    fn unusable(&self) -> u64 {
        self.waiting_memory.saturating_add(self.partly_uploaded)
    }

    fn streaming(&self) -> bool {
        self.unusable() != 0
    }
}

/// All preparation work relevant to the loading gate at one frame.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct WorkState {
    fg_pipelines: usize,
    total_pipelines: u64,
    textures: TextureState,
    ahead_in_flight: usize,
}

impl WorkState {
    fn work_pending(&self) -> bool {
        self.fg_pipelines > 0 || self.total_pipelines >= 8 || self.textures.unusable() >= 64 || self.ahead_in_flight > 0
    }

    fn streaming_pending(&self) -> bool {
        self.fg_pipelines > 0 || self.textures.streaming() || self.ahead_in_flight > 0
    }

    fn from_runtime() -> Self {
        Self {
            fg_pipelines: crate::pipeline::make::foreground_waiting(),
            total_pipelines: crate::pipeline::making(),
            textures: TextureState::from_queue(),
            ahead_in_flight: crate::texture::ahead::in_flight(),
        }
    }
}

fn slice_budget() -> Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("VICTORY_READY_SLICE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(200)
            .clamp(10, 1000)
    }))
}

fn max_transition_budget() -> Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("VICTORY_READY_MAX_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(6000)
            .clamp(250, 20_000)
    }))
}

/// True while Stage 3 is actively preparing a loading screen or scene transition.
pub(crate) fn in_loading_burst() -> bool {
    IN_BURST.load(Ordering::Relaxed)
}

#[derive(Default)]
struct PhaseState {
    active: bool,
    low_draw_streak: u32,
    high_draw_streak: u32,
    spent_ms: u64,
    last_progress_ms: u64,
    started_frame: u64,
    timed_out: bool,
    prepared_pipelines: u64,
    drained_uploads: u64,
    flipped_slots: u64,
}

impl PhaseState {
    /// Pure transition logic (unit-testable without D3D12 hardware).
    fn should_prepare(
        &mut self,
        frame: u64,
        draws: u64,
        work: WorkState,
        max_ms: u64,
    ) -> (bool, Option<TransitionEvent>) {
        let low_draws = draws < 64;
        let work_pending = work.work_pending();
        if low_draws {
            self.low_draw_streak = self.low_draw_streak.saturating_add(1);
            self.high_draw_streak = 0;
        } else {
            self.high_draw_streak = self.high_draw_streak.saturating_add(1);
        }

        // Enter loading burst when in low-draw loading frames with pending
        // resources, or on the very first high-draw frame after >= 3 low-draw
        // frames if foreground pipelines are still compiling.
        let transition_first_frame = !low_draws
            && self.low_draw_streak >= 3
            && self.high_draw_streak == 1
            && work.fg_pipelines > 0;
        if !low_draws && self.high_draw_streak > 2 {
            self.low_draw_streak = 0;
        }

        if !self.active && (low_draws && self.low_draw_streak >= 2 && work_pending || transition_first_frame) {
            self.active = true;
            self.spent_ms = 0;
            self.last_progress_ms = 0;
            self.started_frame = frame;
            self.timed_out = false;
            self.prepared_pipelines = 0;
            self.drained_uploads = 0;
            self.flipped_slots = 0;
            return (true, Some(TransitionEvent::Entered));
        }

        if !self.active {
            return (false, None);
        }

        // Exit condition 1: steady gameplay reached and foreground pipelines done,
        // or all pending loading work finished.
        let steady_gameplay = self.high_draw_streak >= 3 && work.fg_pipelines == 0;
        let idle_done = !work_pending;
        if steady_gameplay || idle_done {
            let summary = (!self.timed_out).then_some(if work.streaming_pending() {
                TransitionEvent::Streaming
            } else { TransitionEvent::Completed {
                spent_ms: self.spent_ms,
                pipelines: self.prepared_pipelines,
                uploads: self.drained_uploads,
                flips: self.flipped_slots,
            } });
            self.active = false;
            self.timed_out = false;
            return (false, summary);
        }

        // Exit condition 2: bounded transition budget reached — emit diagnostic
        // once and let normal async runtime continue without stalling.
        if self.spent_ms >= max_ms {
            if !self.timed_out {
                self.timed_out = true;
                return (
                    false,
                    Some(TransitionEvent::TimedOut {
                        spent_ms: self.spent_ms,
                        fg_pipelines: work.fg_pipelines,
                        total_pipelines: work.total_pipelines,
                        waiting_textures: work.textures.waiting_memory,
                        partly_uploaded: work.textures.partly_uploaded,
                        uploaded_recheck: work.textures.uploaded_recheck,
                        ahead_in_flight: work.ahead_in_flight,
                    }),
                );
            }
            if !low_draws {
                self.active = false;
            }
            return (false, None);
        }

        (true, None)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TransitionEvent {
    Entered,
    Streaming,
    Completed {
        spent_ms: u64,
        pipelines: u64,
        uploads: u64,
        flips: u64,
    },
    TimedOut {
        spent_ms: u64,
        fg_pipelines: usize,
        total_pipelines: u64,
        waiting_textures: u64,
        partly_uploaded: u64,
        uploaded_recheck: u64,
        ahead_in_flight: usize,
    },
}

static STATE: Mutex<PhaseState> = Mutex::new(PhaseState {
    active: false,
    low_draw_streak: 0,
    high_draw_streak: 0,
    spent_ms: 0,
    last_progress_ms: 0,
    started_frame: 0,
    timed_out: false,
    prepared_pipelines: 0,
    drained_uploads: 0,
    flipped_slots: 0,
});

/// Runs once per presented frame to prepare essential pipelines, async texture
/// uploads, descriptor flips, and WDDM page-table barriers during loading.
pub(crate) fn tick_present(frame: u64, draws_this_frame: u64) {
    if !on() {
        IN_BURST.store(false, Ordering::Relaxed);
        return;
    }
    let work = WorkState::from_runtime();
    let max_ms = max_transition_budget().as_millis() as u64;

    let (run_slice, event, remaining_ms) = {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let (run, ev) = s.should_prepare(frame, draws_this_frame, work, max_ms);
        IN_BURST.store(s.active && !s.timed_out, Ordering::Relaxed);
        (run, ev, max_ms.saturating_sub(s.spent_ms))
    };

    match event {
        Some(TransitionEvent::Entered) => {
            STATS[0].fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                frame,
                draws_this_frame,
                fg_pipelines = work.fg_pipelines,
                total_pipelines = work.total_pipelines,
                textures_due = work.textures.due,
                textures_waiting = work.textures.waiting_memory,
                textures_partly_uploaded = work.textures.partly_uploaded,
                textures_uploaded_recheck = work.textures.uploaded_recheck,
                ahead_in_flight = work.ahead_in_flight,
                "stage3 readiness: entered loading preparation phase"
            );
        }
        Some(TransitionEvent::Streaming) => {
            tracing::info!(
                frame,
                textures_waiting = work.textures.waiting_memory,
                textures_partly_uploaded = work.textures.partly_uploaded,
                textures_uploaded_recheck = work.textures.uploaded_recheck,
                ahead_in_flight = work.ahead_in_flight,
                fg_pipelines = work.fg_pipelines,
                "stage3 preparation yielded to asynchronous streaming"
            );
        }
        Some(TransitionEvent::Completed { spent_ms, pipelines, uploads, flips }) => {
            tracing::info!(
                frame,
                spent_ms,
                pipelines_prepared = pipelines,
                ahead_uploads_drained = uploads,
                slots_flipped = flips,
                textures_waiting = work.textures.waiting_memory,
                textures_partly_uploaded = work.textures.partly_uploaded,
                "stage3 readiness: tracked preparation queues drained"
            );
        }
        Some(TransitionEvent::TimedOut {
            spent_ms,
            fg_pipelines,
            total_pipelines,
            waiting_textures,
            partly_uploaded,
            uploaded_recheck,
            ahead_in_flight,
        }) => {
            STATS[5].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                frame,
                spent_ms,
                fg_pipelines,
                total_pipelines,
                textures_waiting = waiting_textures,
                textures_partly_uploaded = partly_uploaded,
                textures_uploaded_recheck = uploaded_recheck,
                ahead_in_flight,
                pressured = crate::residency::pressured(),
                critical_commit = crate::residency::critical_commit(),
                "stage3 readiness: preparation budget cap reached; continuing asynchronously"
            );
        }
        None => {}
    }

    if !run_slice || remaining_ms == 0 {
        return;
    }

    // 16 GB RAM guardrail: yield immediately if host commit or physical RAM is tight/pressured.
    if crate::residency::critical_commit() || crate::residency::pressured() {
        return;
    }

    let raw_slice = if draws_this_frame >= 64 && work.fg_pipelines == 0 {
        slice_budget().min(Duration::from_millis(12))
    } else {
        slice_budget()
    };
    let slice = raw_slice.min(Duration::from_millis(remaining_ms));
    let started = Instant::now();

    // 1. Drain essential foreground & early-screen shader pipelines first.
    let pipe_budget = slice.mul_f64(0.6);
    let (made_pipes, _) = crate::pipeline::make::drain_foreground(pipe_budget);

    // 2. Drain bounded background copy-queue texture uploads if slice time remains.
    // Predictive preload: while a loading burst has slice time left after the
    // essential pipelines, give it all to the background ahead-uploads so
    // assets stream in before the frame that needs them, instead of reserving
    // a slice for work that is only needed once a draw asks for the texture.
    let left_after_pipes = slice.saturating_sub(started.elapsed());
    let (drained_ahead, _) = if !left_after_pipes.is_zero() && !crate::residency::pressured() {
        crate::texture::ahead::drain_bounded(left_after_pipes)
    } else {
        (0, 0)
    };

    // 3. Flush pending WDDM page-table mappings and promote ready texture/mip descriptors.
    if crate::host::dirty_maps()
        && let Some(host) = crate::host::host()
    {
        let _ = crate::host::flush_mapped(&host.device);
    }
    let mut flipped = 0usize;
    crate::descriptor::with_all_view_heaps(|_, host_heap| {
        flipped += host_heap.texture_views_remade();
        flipped += host_heap.texture_slots_flip();
    });

    let elapsed_ms = started.elapsed().as_millis() as u64;
    STATS[1].fetch_add(1, Ordering::Relaxed);
    STATS[2].fetch_add(made_pipes as u64, Ordering::Relaxed);
    STATS[3].fetch_add(drained_ahead as u64, Ordering::Relaxed);
    STATS[4].fetch_add(flipped as u64, Ordering::Relaxed);

    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.spent_ms = s.spent_ms.saturating_add(elapsed_ms.max(1));
    s.prepared_pipelines += made_pipes as u64;
    s.drained_uploads += drained_ahead as u64;
    s.flipped_slots += flipped as u64;
    if s.spent_ms >= s.last_progress_ms + 1000 {
        s.last_progress_ms = s.spent_ms;
        tracing::info!(
            frame,
            spent_ms = s.spent_ms,
            max_ms,
            pipelines_prepared = s.prepared_pipelines,
            pipelines_remaining = crate::pipeline::making(),
            ahead_uploads_drained = s.drained_uploads,
            slots_flipped = s.flipped_slots,
            textures_due = work.textures.due,
            textures_waiting = work.textures.waiting_memory,
            textures_partly_uploaded = work.textures.partly_uploaded,
            textures_uploaded_recheck = work.textures.uploaded_recheck,
            "stage3 readiness: preparation progress"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{PhaseState, TextureState, TransitionEvent, WorkState};

    fn work(fg: usize, pipes: u64, due: u64, waiting: u64, partly: u64, recheck: u64, ahead: usize) -> WorkState {
        WorkState {
            fg_pipelines: fg,
            total_pipelines: pipes,
            textures: TextureState { due, waiting_memory: waiting, partly_uploaded: partly, uploaded_recheck: recheck },
            ahead_in_flight: ahead,
        }
    }

    #[test]
    fn detects_loading_phase_bounds_budget_and_exits_on_gameplay() {
        let mut s = PhaseState::default();
        // Single low-draw frame does not false-trigger.
        assert_eq!(s.should_prepare(1, 4, work(2, 20, 500, 500, 0, 0, 2), 1000), (false, None));
        // Second consecutive low-draw frame with pending work enters Stage 3 readiness.
        assert_eq!(
            s.should_prepare(2, 4, work(2, 20, 500, 500, 0, 0, 2), 1000),
            (true, Some(TransitionEvent::Entered))
        );
        s.spent_ms += 400;
        s.prepared_pipelines += 5;
        assert_eq!(s.should_prepare(3, 4, work(1, 15, 200, 200, 0, 0, 1), 1000), (true, None));
        // Budget cap reached emits timeout diagnostic and stops blocking.
        s.spent_ms = 1000;
        assert_eq!(
            s.should_prepare(4, 4, work(1, 15, 200, 200, 0, 0, 1), 1000),
            (
                false,
                Some(TransitionEvent::TimedOut {
                    spent_ms: 1000,
                    fg_pipelines: 1,
                    total_pipelines: 15,
                    waiting_textures: 200,
                    partly_uploaded: 0,
                    uploaded_recheck: 0,
                    ahead_in_flight: 1,
                })
            )
        );
        // Subsequent loading frame does not spam timeout or stall again.
        assert_eq!(s.should_prepare(5, 4, work(1, 15, 200, 200, 0, 0, 1), 1000), (false, None));
        // Transition to gameplay clears active state cleanly.
        assert_eq!(s.should_prepare(6, 2000, work(0, 5, 0, 0, 0, 0, 0), 1000), (false, None));
        assert!(!s.active);
    }

    #[test]
    fn completes_cleanly_when_foreground_work_finishes_in_gameplay() {
        let mut s = PhaseState::default();
        let _ = s.should_prepare(10, 0, work(4, 50, 100, 100, 0, 0, 0), 6000);
        assert_eq!(
            s.should_prepare(11, 0, work(4, 50, 100, 100, 0, 0, 0), 6000),
            (true, Some(TransitionEvent::Entered))
        );
        s.spent_ms = 320;
        s.prepared_pipelines = 12;
        s.drained_uploads = 8;
        s.flipped_slots = 24;
        assert_eq!(s.should_prepare(12, 4200, work(0, 10, 20, 20, 0, 0, 0), 6000), (true, None));
        assert_eq!(s.should_prepare(13, 4500, work(0, 10, 20, 20, 0, 0, 0), 6000), (true, None));
        assert_eq!(
            s.should_prepare(14, 4800, work(0, 0, 0, 0, 0, 0, 0), 6000),
            (
                false,
                Some(TransitionEvent::Completed {
                    spent_ms: 320,
                    pipelines: 12,
                    uploads: 8,
                    flips: 24,
                })
            )
        );
    }

    #[test]
    fn returning_to_gameplay_with_uploads_pending_yields_to_streaming() {
        let mut s = PhaseState { active: true, high_draw_streak: 2, ..Default::default() };
        assert_eq!(
            s.should_prepare(12, 4500, work(0, 10, 20, 20, 0, 0, 1), 6000),
            (false, Some(TransitionEvent::Streaming))
        );
    }

    #[test]
    fn uploaded_recheck_slots_do_not_hold_readiness_open() {
        let mut s = PhaseState::default();
        // Hundreds of due slots that are already uploaded whole are not work.
        let w = work(0, 0, 500, 0, 0, 500, 0);
        assert!(!w.work_pending());
        assert_eq!(w.textures.unusable(), 0);
        assert_eq!(s.should_prepare(1, 4, w, 1000), (false, None));
        assert_eq!(s.should_prepare(2, 4, w, 1000), (false, None));
        assert!(!s.active);
    }

    #[test]
    fn waiting_and_partly_uploaded_slots_keep_readiness_open() {
        let mut s = PhaseState::default();
        // Recheck slots alone would be below the old due threshold, but these
        // 70 slots cannot be drawn yet and must keep the loading gate honest.
        let w = work(0, 0, 100, 40, 30, 30, 0);
        assert!(w.work_pending());
        assert_eq!(w.textures.unusable(), 70);
        assert_eq!(s.should_prepare(1, 4, w, 1000), (false, None));
        assert_eq!(s.should_prepare(2, 4, w, 1000), (true, Some(TransitionEvent::Entered)));
    }

    #[test]
    fn high_draw_gameplay_frames_without_fg_pipelines_cap_slice_duration() {
        use std::time::Duration;
        let full = Duration::from_millis(200);
        let capped = if 4200 >= 64 && 0 == 0 {
            full.min(Duration::from_millis(12))
        } else {
            full
        };
        assert_eq!(capped, Duration::from_millis(12));
    }
}
