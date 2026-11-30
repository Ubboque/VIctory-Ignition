//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static AVAILABLE_PHYSICAL: AtomicU64 = AtomicU64::new(u64::MAX);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit(now: u64) -> u64 {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_PHYSICAL.store(status.ullAvailPhys, Ordering::Relaxed);
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
    }
    AVAILABLE_COMMIT.load(Ordering::Relaxed)
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

/// Leave commit for game allocations and submissions already in flight while
/// still letting bindless textures and one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_upload_reserve(sample_commit(now), bake)
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake)
}

fn has_speculative_physical_reserve(physical: u64, tight: bool) -> bool {
    !tight || physical >= 4 * GIB
}

/// Admission for a new speculative upload allocation, after pool reuse has
/// been attempted. Existing slices and required uploads have their own paths.
pub(crate) fn allow_speculative_staging_allocation() -> bool {
    // On small hosts, physical memory can run out while a large page file
    // leaves ample commit space. Keep space for required work at world entry.
    allow_staging_growth(false)
        && has_speculative_physical_reserve(
            AVAILABLE_PHYSICAL.load(Ordering::Relaxed),
            tight_host_ram(),
        )
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
}

pub(crate) fn tight_host_ram() -> bool {
    static TIGHT: OnceLock<bool> = OnceLock::new();
    *TIGHT.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 20 * GIB))
}

fn next_pressure_for(was: bool, physical: u64, commit: u64, tight: bool) -> bool {
    let (enter_phys, recover_phys, enter_commit, recover_commit) = if tight {
        (2 * GIB, 3 * GIB, 4 * GIB, 6 * GIB)
    } else {
        (3 * GIB, 5 * GIB, 4 * GIB, 6 * GIB)
    };
    if was {
        physical < recover_phys || commit < recover_commit
    } else {
        physical <= enter_phys || commit <= enter_commit
    }
}

#[cfg(test)]
fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    next_pressure_for(was, physical, commit, false)
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let (physical, commit) = (status.ullAvailPhys, status.ullAvailPageFile);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    let was = pressured();
    let pressure = next_pressure_for(was, physical, commit, tight_host_ram());
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
        }
    }
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

/// Host-RAM headroom at which idle copies held for VRAM's sake are reclaimed
/// anyway. The exit line is higher: a sweep must not toggle its policy while
/// headroom sits on one boundary.
const RECLAIM_ENTER: u64 = 6 * GIB;
const RECLAIM_EXIT: u64 = 8 * GIB;
static RECLAIM_HOST: AtomicBool = AtomicBool::new(false);

fn next_reclaim_host(was: bool, pressure: bool, tight: bool, headroom: Option<u64>) -> bool {
    if pressure {
        return true;
    }
    if !tight {
        return false;
    }
    match headroom {
        Some(h) if was => h < RECLAIM_EXIT,
        Some(h) => h < RECLAIM_ENTER,
        None => false,
    }
}

/// Whether this host is tight on RAM with little headroom, or in memory
/// pressure. Unlike [`pressured`], this keeps its state until headroom has
/// recovered to [`RECLAIM_EXIT`]: reclamation policy must not flip between
/// two idle limits at one boundary.
pub(crate) fn reclaim_host() -> bool {
    let was = RECLAIM_HOST.load(Ordering::Relaxed);
    let now = next_reclaim_host(was, pressured(), tight_host_ram(), headroom());
    RECLAIM_HOST.store(now, Ordering::Relaxed);
    now
}

/// True when OS commit headroom is critically low (< 512 MiB) or an allocation
/// just failed with `E_OUTOFMEMORY`, requiring emergency throttling.
/// (1536 MiB false-triggered throughout normal 16 GB gameplay and choked GPU-detiled
/// bindless texture uploads to 16 MiB/frame while 5+ GiB of VRAM sat free.)
pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) || sample_commit(now) < 512 * MIB
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn tight_hosts_defer_speculative_growth_when_physical_memory_runs_low() {
        assert!(!has_speculative_physical_reserve(4 * GIB - 1, true));
        assert!(has_speculative_physical_reserve(4 * GIB, true));
        assert!(has_speculative_physical_reserve(1 * GIB, false));
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
        assert!(next_pressure_for(false, 2 * GIB, 16 * GIB, true));
        assert!(!next_pressure_for(false, 3 * GIB, 8 * GIB, true));
        assert!(next_pressure_for(true, 3 * GIB - 1, 10 * GIB, true));
        assert!(next_pressure_for(true, 4 * GIB, 6 * GIB - 1, true));
        assert!(!next_pressure_for(true, 3 * GIB, 6 * GIB, true));
    }

    #[test]
    fn host_reclaim_waits_for_real_recovery() {
        assert!(next_reclaim_host(false, false, true, Some(6 * GIB - 1)));
        assert!(!next_reclaim_host(false, false, true, Some(6 * GIB)));
        // Once entered, a seven-GiB host is not enough to stop reclaiming.
        assert!(next_reclaim_host(true, false, true, Some(7 * GIB)));
        assert!(!next_reclaim_host(true, false, true, Some(8 * GIB)));
        // A roomy host is never reclaimed for host RAM's sake; pressure wins
        // on any host and holds until the pressure flag itself clears.
        assert!(!next_reclaim_host(false, false, false, Some(1 * GIB)));
        assert!(next_reclaim_host(false, true, false, Some(64 * GIB)));
        assert!(next_reclaim_host(true, true, false, None));
        assert!(!next_reclaim_host(false, false, true, None));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }
}
