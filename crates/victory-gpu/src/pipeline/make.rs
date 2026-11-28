//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    foreground_pending: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<Omitted>,
}

fn named(shaders: &[Arc<Shader>], name: &[u8]) -> bool {
    shaders
        .iter()
        .any(|s| s.stage == "compute" && s.container.windows(name.len()).any(|w| w == name))
}

/// Shader hashes whose pipelines are left out in every build
/// (`VICTORY_LEAVE_OUT=<16 hex digits>[,..]`; `VICTORY_SKIP_PIPELINES` does
/// the same in diagnostics builds only). The decal heap's
/// `CS_DefragHeap_ComputeRelocations` (02384a60fda6f2d0), translatable for
/// 32-lane hosts through host waves that meet by spinning, took 11.85 ms of
/// the card a frame in the first gameplay area (timing run, 2026-11-26).
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        std::env::var("VICTORY_LEAVE_OUT")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect()
    })
}

/// The light in the water's volume, in tiles (`water_shading:CS_TransmissionVolumetrics_Tiled`
/// and `_Tiled_LocalLights`, GTA VI 1.0.2.1): programs of one 64-lane wave a group, which
/// a host of 32-lane waves gets in the wave-wide form (`victory_shader::emit`, 4 and 7
/// branches taken wave-wide). That form is slower and can leave dark tiles, which is why
/// they were omitted. The omission also leaves their transmission UAV unwritten: with no
/// light of its own depth, steep-angle water goes black when the sky's Fresnel reflection
/// fades. Correctness wins by default; `VICTORY_WATER_LIGHT=0` keeps the old omission as
/// an explicit performance experiment and must not be used to judge water visually.
const WATER_LIGHT: [&str; 2] = ["5dc3b25986622949", "6f225b641c5b0708"];

fn water_light_left_out(shaders: &[Arc<Shader>]) -> bool {
    static LEFT_OUT: OnceLock<bool> = OnceLock::new();
    water_light_left_out_with(
        *LEFT_OUT.get_or_init(|| std::env::var_os("VICTORY_WATER_LIGHT").is_some_and(|v| v == "0")),
        victory_shader::emit::host_settings()[0],
        shaders,
    )
}

/// The omission as a function of the two things that decide it, so a test can
/// check its scope without changing a process-wide switch or the host's wave
/// width. Only the two named programs, only on a host of 32-lane waves, and
/// only when `VICTORY_WATER_LIGHT=0` asks for the old behaviour.
fn water_light_left_out_with(left_out: bool, lanes: u32, shaders: &[Arc<Shader>]) -> bool {
    left_out
        && lanes == 32
        && shaders
            .iter()
            .any(|s| WATER_LIGHT.contains(&s.hash.as_str()))
}

#[derive(Clone, Copy)]
enum Omitted { Configured, WaterLight, RayResolve, RayActivation }

#[cfg(feature = "diagnostics")]
impl Omitted {
    fn reason(self) -> &'static str {
        match self {
            Self::Configured => "named in VICTORY_LEAVE_OUT, left out",
            Self::WaterLight => "the water's tiled light, left out by VICTORY_WATER_LIGHT=0 (zero transmission)",
            Self::RayResolve => "shades ray-tracing hits without BVH, left out",
            Self::RayActivation => "ray activation shader without BVH, left out",
        }
    }
}

fn left_out(shaders: &[Arc<Shader>]) -> Option<Omitted> {
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().contains(&s.hash)) {
        return Some(Omitted::Configured);
    }
    if water_light_left_out(shaders) {
        return Some(Omitted::WaterLight);
    }
    static SKIP_RT_RESOLVE: OnceLock<bool> = OnceLock::new();
    let skip_rt = *SKIP_RT_RESOLVE.get_or_init(|| {
        let builder = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        if builder {
            return false;
        }
        // Without BVH, ~1,000 CS_RaytracingResolve shaders shade no hits while
        // clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
        std::env::var_os("VICTORY_RT_RESOLVE").is_none_or(|v| v == "0")
    });
    if skip_rt && named(shaders, b"CS_RaytracingResolve") {
        return Some(Omitted::RayResolve);
    }
    static SKIP_ACTIVATE_RAYS: OnceLock<bool> = OnceLock::new();
    let skip_activate = *SKIP_ACTIVATE_RAYS.get_or_init(|| {
        let builder = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        if builder {
            return std::env::var_os("VICTORY_ACTIVATE_RAYS").is_some_and(|v| v == "0");
        }
        std::env::var_os("VICTORY_ACTIVATE_RAYS").is_none_or(|v| v == "0")
    });
    if skip_activate && named(shaders, b"CS_ScreenProbes_ActivateRays") {
        return Some(Omitted::RayActivation);
    }
    None
}

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        matches!(
            s.hash.as_str(),
            "970c4fbb3b017c0e"
                | "068c90badc86f1fd"
                | "e4a7e088c7780ce8"
                | "ebe4e53f031f5249"
                | "2cc4c197ee29e291"
                | "369cbe906ea72764"
        ) || crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
    })
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let left_out = left_out(&shaders);
        Pending {
            screen,
            scene_input,
            left_out,
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_slow: AtomicBool::new(false),
            made: OnceLock::new(),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
            foreground_pending: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn make(&self) {
        self.made.get_or_init(|| {
            let began = Instant::now();
            let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
            super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
            made
        });
        let (lock, done) = &DONE;
        let mut counts = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.foreground_pending.swap(false, Ordering::Relaxed) {
            counts.0 -= 1;
            counts.1 += u64::from(self.made.get().is_some_and(Option::is_some));
        }
        done.notify_all();
    }
}

/// Why a pipeline has no host pipeline (diagnostics): left out on purpose
/// ([`left_out`]), its shaders that do not translate, else "refused" or
/// "being made"; `None` if it has one. (A pipeline left out is never made:
/// it was counted as "being made" in every frame, some 630 indirect
/// ray-tracing resolves a frame in gameplay, while no pipeline was queued.)
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    if let Some(why) = p.left_out {
        return Some(format!("left out on purpose: {}", why.reason()));
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// Release-build classification of why `Pending` currently has no `HostPipeline`:
/// `0 = left_out`, `1 = compiling`, `2 = translate_failed`, `3 = host_refused`.
pub(crate) fn drop_category(p: &Pending) -> Option<usize> {
    if p.left_out.is_some() {
        return Some(0);
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some(1),
        Some(None) => {
            let translate_failed = p
                .shaders
                .iter()
                .any(|s| matches!(s.translated.get(), Some(None)));
            Some(if translate_failed { 2 } else { 3 })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
// Outstanding foreground requests and successful foreground completions.
// A worker claiming a request does not satisfy it.
static DONE: (Mutex<(usize, u64)>, Condvar) = (Mutex::new((0, 0)), Condvar::new());

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for confirmed opening-scene / bake producers (`VICTORY_SCENE_WAIT_MS`,
/// defaults to [`screen_budget`] when unset).
fn scene_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("VICTORY_SCENE_WAIT_MS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map_or_else(screen_budget, Duration::from_millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);
/// Microseconds recording threads spent waiting for pipelines since the last meter line.
pub(crate) static PIPELINE_WAIT_US: AtomicU64 = AtomicU64::new(0);

/// Draws and dispatches (direct and indirect) asked of a pipeline left out on
/// purpose ([`left_out`]), since the last [`take_left_out`].
static LEFT_OUT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// See [`LEFT_OUT`] (for the frame line).
pub(crate) fn take_left_out() -> [u64; 4] {
    std::array::from_fn(|i| LEFT_OUT[i].swap(0, Ordering::Relaxed))
}

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if let Some(reason) = p.left_out {
        LEFT_OUT[reason as usize].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        start(p, REQUESTED);
        wait(p, crate::frame::current());
    }
    p.made.get()?.as_ref()
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() {
        return false;
    }
    p.make();
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer.
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    if !p.key.is_empty() {
        let mut live = LIVE_BY_KEY.lock().unwrap_or_else(|e| e.into_inner());
        if live.len() >= 8192 {
            live.retain(|_, w| w.strong_count() > 0);
        }
        live.insert(p.key.clone(), Arc::downgrade(p));
    }
    if !p.shaders.is_empty() && (p.scene_input || super::library::wanted_early(&p.key)) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    }
}

pub(crate) fn key(p: &Pending) -> &str {
    &p.key
}

static LIVE_BY_KEY: std::sync::LazyLock<Mutex<std::collections::HashMap<String, std::sync::Weak<Pending>>>> =
    std::sync::LazyLock::new(Default::default);

/// Promotes pipelines associated with a predicted upcoming map zone ahead of
/// cold background `EARLY` shaders without preempting active `REQUESTED` draws.
pub(crate) fn promote_zone_keys(keys: &[String]) -> usize {
    if keys.is_empty() {
        return 0;
    }
    let found: Vec<Arc<Pending>> = {
        let live = LIVE_BY_KEY.lock().unwrap_or_else(|e| e.into_inner());
        keys.iter()
            .filter_map(|k| live.get(k)?.upgrade())
            .filter(|p| p.made.get().is_none() && p.left_out.is_none())
            .collect()
    };
    let mut promoted = 0;
    for p in found {
        if p.queue_state.load(Ordering::Relaxed) < ZONE {
            start(&p, ZONE);
            promoted += 1;
        }
    }
    promoted
}

/// Number of high-priority foreground pipelines (`scene + screen + requested`)
/// still queued for compilation.
pub(crate) fn foreground_waiting() -> usize {
    DONE.0.lock().unwrap_or_else(|e| e.into_inner()).0
}

/// Wait for foreground compilation. Zone predictions and other speculative
/// work continue asynchronously while the menu or loading screen is visible.
pub(crate) fn drain_foreground(budget: Duration) -> (usize, bool) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut counts = lock.lock().unwrap_or_else(|e| e.into_inner());
    let before = counts.1;
    while counts.0 != 0 && !crate::residency::pressured() && !crate::residency::critical_commit() {
        let left = budget.saturating_sub(started.elapsed()).min(Duration::from_millis(20));
        if left.is_zero() { break; }
        counts = done.wait_timeout(counts, left).unwrap_or_else(|e| e.into_inner()).0;
    }
    ((counts.1 - before) as usize, counts.0 == 0)
}
/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    let screen = p.screen && screens_first();
    let gameplay = crate::host::active_gameplay();
    let budget = if screen {
        if p.scene_input {
            if gameplay {
                scene_budget().min(Duration::from_millis(25))
            } else {
                scene_budget()
            }
        } else if gameplay {
            screen_budget().min(Duration::from_millis(20))
        } else {
            screen_budget()
        }
    } else if gameplay {
        wait_budget().min(Duration::from_millis(10))
    } else {
        wait_budget()
    };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed().min(left);
    if waited.as_millis() as u64 >= crate::stalls::TRACK_MS {
        crate::stalls::observe("pipeline wait", &hashes(p), waited);
    }
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    let elapsed_us = started.elapsed().as_micros() as u64;
    PIPELINE_WAIT_US.fetch_add(elapsed_us, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        elapsed_us,
    );
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
pub(crate) const ZONE: u8 = 2;
const REQUESTED: u8 = 3;
const MAKING: u8 = 4;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            (worker_count(None, std::thread::available_parallelism().map_or(2, |n| n.get())) / 4).max(1)
        }
    })
}

struct Queue {
    /// Requested passes over the screen: before all others, and drained
    /// first by [`SCREEN_WORKERS`].
    screen: VecDeque<Arc<Pending>>,
    scene: VecDeque<Arc<Pending>>,
    last_scene: bool,
    /// Predicted upcoming map-zone pipelines: drained ahead of cold `early`.
    zone: VecDeque<Arc<Pending>>,
    /// Early-warmed screen passes: drained by [`SCREEN_WORKERS`] when
    /// `screen` is empty so cutscene/gameplay transitions pre-compile them.
    early_screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            scene: VecDeque::new(),
            last_scene: false,
            zone: VecDeque::new(),
            early_screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            requested: VecDeque::new(),
        }
    }

    fn is_foreground_empty(&self) -> bool {
        self.scene.is_empty() && self.screen.is_empty() && self.requested.is_empty()
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.scene_input && screens_first() {
            self.scene.push_back(p.clone());
        } else if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if priority == ZONE {
            self.zone.push_back(p.clone());
        } else if p.screen && screens_first() {
            self.early_screen.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self, screens_only: bool, slow_limit: usize) -> Option<Arc<Pending>> {
        // An early or zone entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>, level: u8| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == level)
        };
        // Service known scene producers even behind a backlog of ordinary
        // screen passes. Alternate when both classes are ready.
        let mut p = if !self.scene.is_empty() && (!self.last_scene || self.screen.is_empty()) {
            self.last_scene = true;
            self.scene.pop_front()
        } else {
            self.last_scene = false;
            self.screen.pop_front()
        };
        if p.is_none() && screens_only {
            p = unclaimed(&mut self.early_screen, EARLY);
        }
        if p.is_none() && !screens_only {
            p = self
                .requested
                .pop_front()
                .or_else(|| unclaimed(&mut self.zone, ZONE))
                .or_else(|| unclaimed(&mut self.early, EARLY))
                .or_else(|| unclaimed(&mut self.early_screen, EARLY));
            if p.is_none() && self.slow_now < slow_limit {
                p = unclaimed(&mut self.slow, EARLY);
                if let Some(p) = &p {
                    p.was_slow.store(true, Ordering::Relaxed);
                    self.slow_now += 1;
                }
            }
        }
        let p = p?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if priority == REQUESTED && !p.foreground_pending.load(Ordering::Relaxed) {
        let mut counts = DONE.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.made.get().is_none() && !p.foreground_pending.swap(true, Ordering::Relaxed) {
            counts.0 += 1;
        }
    }
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(screens_only: bool) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let base_slow = slow_limit();
        let effective_slow = if base_slow == usize::MAX {
            usize::MAX
        } else if queue.is_foreground_empty() && !crate::residency::pressured() {
            (base_slow * 2).max(2)
        } else {
            base_slow
        };
        if let Some(p) = queue.pop(screens_only, effective_slow) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if processors == 12 => 6,
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count_for(
            std::env::var("VICTORY_PIPELINE_WORKERS")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            std::thread::available_parallelism().map_or(2, |n| n.get()),
            crate::residency::limited_host_ram(),
        );
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        for i in 0..workers + screens {
            let screens_only = i >= workers;
            let spawned = std::thread::Builder::new()
                .name(format!("victory-pipelines-{i}"))
                .spawn(move || {
                    // Below the title's own threads (loading, recording),
                    // and the streaming one, which is below normal itself
                    // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
                    let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
                    let mut last_priority = None;
                    loop {
                        let p = next(screens_only);
                        let speculative = !p.scene_input && !p.foreground_pending.load(Ordering::Relaxed);
                        let yield_cpu = lowest || (speculative && crate::queue::queued() > 1);
                        if last_priority != Some(yield_cpu) {
                            use windows::Win32::System::Threading::*;
                            let priority = if yield_cpu { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
                            // SAFETY: changes only the current worker's scheduling priority.
                            if unsafe { SetThreadPriority(GetCurrentThread(), priority) }.is_ok() {
                                last_priority = Some(yield_cpu);
                            }
                        }
                        p.make();
                        if p.was_slow.load(Ordering::Relaxed) {
                            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                            queue.slow_now -= 1;
                            AVAILABLE.notify_all();
                        }
                        if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
                            drained();
                        } else {
                            super::library::save(false);
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "no pipeline worker");
            } else {
                running = true;
            }
        }
        running
    })
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    super::library::save(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 12, false), 6);
        assert_eq!(worker_count_for(None, 12, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A pipeline left out on purpose (a ray-tracing resolve without the structure builder)
    /// is never queued, so never made: it is counted as left out, and named so, not as
    /// "being made" (some 630 indirect dispatches a frame were, in every gameplay frame).
    #[test]
    fn pipelines_left_out_are_counted_and_never_queued() {
        let mut p = Pending::new(Vec::new(), None);
        p.left_out = Some(Omitted::RayResolve);
        let p = Arc::new(p);
        let before = LEFT_OUT[Omitted::RayResolve as usize].load(Ordering::Relaxed);
        assert!(ready(&p).is_none());
        assert!(ready(&p).is_none());
        assert!(!now(&p));
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        assert!(p.made.get().is_none());
        assert!(LEFT_OUT[Omitted::RayResolve as usize].load(Ordering::Relaxed) >= before + 2);
        #[cfg(feature = "diagnostics")]
        assert_eq!(
            missing(&p).as_deref(),
            Some("left out on purpose: shades ray-tracing hits without BVH, left out")
        );
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &earlier));
        assert!(queue.pop(false, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &long));
        assert!(queue.pop(false, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(false, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &longer));
        assert!(queue.pop(false, 1).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &world));
    }

    #[test]
    fn scene_producers_and_requested_screen_passes_both_progress() {
        let mut queue = Queue::new();
        let add = |queue: &mut Queue, scene| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = true;
            p.scene_input = scene;
            let p = Arc::new(p);
            queue.push_as(&p, REQUESTED, false);
            p
        };
        let screen = add(&mut queue, false);
        let first = add(&mut queue, true);
        let second = add(&mut queue, true);
        for expected in [first, screen, second] {
            assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &expected));
        }
        assert!(queue.is_foreground_empty());
    }
    #[test]
    fn screen_workers_prewarm_early_screen_pipelines() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (early_world, early_screen, req_screen) = (of(false), of(true), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&early_world, EARLY), Some(true));
        assert_eq!(queue.push(&early_screen, EARLY), Some(true));
        assert_eq!(queue.push(&req_screen, REQUESTED), Some(true));
        // Requested screen goes first, then early screen, never non-screen work.
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &req_screen));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &early_screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &early_world));
    }

    #[cfg(windows)]
    fn hashed(hash: &str) -> Arc<Shader> {
        Arc::new(Shader {
            stage: "compute",
            hash: hash.to_owned(),
            container: vec![0; 16],
            ambient: None,
            translated: OnceLock::new(),
        })
    }

    /// The water's tiled light runs by default. The old omission needs an
    /// explicit opt-out, a host of 32-lane waves and one of the two named
    /// programs.
    #[cfg(windows)]
    #[test]
    fn water_light_omission_is_narrow_and_opt_in() {
        let water = WATER_LIGHT.iter().map(|h| hashed(h)).collect::<Vec<_>>();
        let other = hashed("0123456789abcdef");
        assert!(!water_light_left_out_with(false, 32, &water));
        assert!(water_light_left_out_with(true, 32, &water[..1]));
        assert!(water_light_left_out_with(true, 32, &water[1..]));
        assert!(water_light_left_out_with(
            true,
            32,
            &[other.clone(), water[0].clone()]
        ));
        assert!(!water_light_left_out_with(
            true,
            32,
            std::slice::from_ref(&other)
        ));
        assert!(!water_light_left_out_with(true, 64, &water));
        assert!(!water_light_left_out_with(true, 0, &water));
    }

    /// Synthetic UAV fixture: a tiled transmission kernel accumulates light
    /// into its UAV. When its pipeline is omitted nothing writes it, so the
    /// fixture stays zero and a steep view has only the fading sky reflection.
    #[cfg(windows)]
    #[test]
    fn water_transmission_uav_is_written_when_the_kernels_run() {
        let water = WATER_LIGHT.iter().map(|h| hashed(h)).collect::<Vec<_>>();
        let transmission = |omitted: bool| {
            let mut uav = [0.0f32; 4];
            if !omitted {
                for (tile, value) in [0.07, 0.12, 0.21, 0.08].into_iter().enumerate() {
                    uav[tile] += value;
                }
            }
            uav
        };
        let omitted = water_light_left_out_with(true, 32, &water);
        let default = water_light_left_out_with(false, 32, &water);
        assert!(transmission(omitted).iter().all(|v| *v == 0.0));
        assert!(transmission(default).iter().all(|v| *v > 0.0));
    }
}
