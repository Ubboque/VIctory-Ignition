//! Live CPU-visible D3D12 buffer telemetry by call site (`upload_buffer`,
//! `shared_buffer`, `mapped_card_buffer`), counted via `ID3DDestructionNotifier`
//! until D3D12 destroys each resource.

use std::panic::Location;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::ID3DDestructionNotifier;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

/// Upload heaps (write-combined system RAM).
pub(crate) const UPLOAD: usize = 0;
/// Custom write-back heaps in system RAM (`Host::shared_buffer`).
pub(crate) const SHARED: usize = 1;
/// GPU upload heaps (CPU-visible VRAM through Resizable BAR).
pub(crate) const GPU_UPLOAD: usize = 2;

/// Bytes alive by kind (rounded up to 64 KiB alignment) and buffer counts.
pub(crate) static ALIVE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
pub(crate) static BUFFERS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

const SITES: usize = 256;
static SITE_ALIVE: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static SITE_BUFFERS: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static SITE_NAMES: Mutex<Vec<&'static Location<'static>>> = Mutex::new(Vec::new());

fn site_index(site: &'static Location<'static>) -> usize {
    let mut names = SITE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = names.iter().position(|s| s.file() == site.file() && s.line() == site.line()) {
        return at;
    }
    if names.len() < SITES {
        names.push(site);
    }
    names.len() - 1
}

/// Counts `resource` of `kind` (`bytes` rounded up to 64 KiB) until D3D12 destroys it.
pub(crate) fn track(resource: &ID3D12Resource, kind: usize, bytes: u64, site: &'static Location<'static>) {
    let Ok(notifier) = resource.cast::<ID3DDestructionNotifier>() else {
        return;
    };
    let bytes = bytes.max(1).next_multiple_of(64 << 10);
    let at = site_index(site);
    let data = (bytes << 10) | ((at as u64) << 2) | kind as u64;
    ALIVE[kind].fetch_add(bytes, Relaxed);
    BUFFERS[kind].fetch_add(1, Relaxed);
    SITE_ALIVE[at].fetch_add(bytes, Relaxed);
    SITE_BUFFERS[at].fetch_add(1, Relaxed);
    // SAFETY: `resource` is live; callback receives packed scalar `data`, not a pointer.
    if unsafe { notifier.RegisterDestructionCallback(Some(destroyed), data as usize as *const _) }.is_err() {
        ALIVE[kind].fetch_sub(bytes, Relaxed);
        BUFFERS[kind].fetch_sub(1, Relaxed);
        SITE_ALIVE[at].fetch_sub(bytes, Relaxed);
        SITE_BUFFERS[at].fetch_sub(1, Relaxed);
    }
}

unsafe extern "system" fn destroyed(data: *mut core::ffi::c_void) {
    let data = data as usize as u64;
    let kind = (data & 3) as usize;
    let at = ((data >> 2) & 0xff) as usize;
    let bytes = data >> 10;
    if kind < ALIVE.len() {
        ALIVE[kind].fetch_sub(bytes, Relaxed);
        BUFFERS[kind].fetch_sub(1, Relaxed);
        SITE_ALIVE[at].fetch_sub(bytes, Relaxed);
        SITE_BUFFERS[at].fetch_sub(1, Relaxed);
    }
}

/// Live tracked bytes by kind (`[UPLOAD, SHARED, GPU_UPLOAD]`).
pub(crate) fn alive() -> [u64; 3] {
    [0, 1, 2].map(|k| ALIVE[k].load(Relaxed))
}

/// Live tracked bytes and buffer counts by call site (`file:line`), largest first.
pub(crate) fn by_site() -> Vec<(String, u64, u64)> {
    let names = SITE_NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut out: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(at, s)| {
            let file = s.file().rsplit(['/', '\\']).next().unwrap_or(s.file());
            (format!("{file}:{}", s.line()), SITE_ALIVE[at].load(Relaxed), SITE_BUFFERS[at].load(Relaxed))
        })
        .filter(|s| s.1 > 0)
        .collect();
    out.sort_unstable_by_key(|s| std::cmp::Reverse(s.1));
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProcessMemSnapshot {
    /// OS Committed Memory (`PROCESS_MEMORY_COUNTERS_EX::PrivateUsage`) in bytes.
    pub committed_bytes: u64,
    /// Physical RAM Working Set (`PROCESS_MEMORY_COUNTERS_EX::WorkingSetSize`) in bytes.
    pub working_set_bytes: u64,
    /// Cumulative OS page faults (`PageFaultCount`).
    pub page_faults: u32,
    /// Delta page faults since previous snapshot.
    pub page_fault_delta: u32,
    /// Page fault rate (`faults/sec`) over the elapsed window.
    pub page_faults_per_sec: u64,
}

fn compute_fault_delta(prev_faults: Option<u32>, cur_faults: u32, elapsed_ms: u64) -> (u32, u64) {
    let Some(prev) = prev_faults else {
        return (0, 0);
    };
    let delta = cur_faults.wrapping_sub(prev);
    let rate = if elapsed_ms > 0 {
        u64::from(delta).saturating_mul(1000) / elapsed_ms
    } else {
        0
    };
    (delta, rate)
}

pub(crate) fn query_process_mem(prev_faults: Option<u32>, elapsed_ms: u64) -> ProcessMemSnapshot {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: zeroed POD struct with `cb` initialized to `PROCESS_MEMORY_COUNTERS_EX`.
    let mut pmc_ex: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    pmc_ex.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: current process handle and sized struct cast to base `PROCESS_MEMORY_COUNTERS`.
    unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc_ex as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            pmc_ex.cb,
        );
    }
    let committed = if pmc_ex.PrivateUsage != 0 {
        pmc_ex.PrivateUsage as u64
    } else {
        pmc_ex.PagefileUsage as u64
    };
    let (delta, rate) = compute_fault_delta(prev_faults, pmc_ex.PageFaultCount, elapsed_ms);
    ProcessMemSnapshot {
        committed_bytes: committed,
        working_set_bytes: pmc_ex.WorkingSetSize as u64,
        page_faults: pmc_ex.PageFaultCount,
        page_fault_delta: delta,
        page_faults_per_sec: rate,
    }
}

/// Counters for the future first-access fault path. A handler calls the
/// `note_*` helpers below; until then they stay at zero. No helper takes a
/// lock or waits, and the log's snapshot is the only reader that resets the
/// "since last log" maxima.
static FIRST_FAULTS: AtomicU64 = AtomicU64::new(0);
static FIRST_FAULTS_SEEN: AtomicU64 = AtomicU64::new(0);
static BACKING_AVOIDED: AtomicU64 = AtomicU64::new(0);
static READBACKS: AtomicU64 = AtomicU64::new(0);
static READBACK_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
static READBACK_MAX_NS: AtomicU64 = AtomicU64::new(0);
static HANDLER_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
static HANDLER_MAX_NS: AtomicU64 = AtomicU64::new(0);
static HANDLER_CONTENTION: AtomicU64 = AtomicU64::new(0);
static COMMITS: AtomicU64 = AtomicU64::new(0);
static DECOMMITS: AtomicU64 = AtomicU64::new(0);
static NET_COMMITTED: AtomicI64 = AtomicI64::new(0);
static REENTRANT_FAULTS: AtomicU64 = AtomicU64::new(0);
static OVERLAPPING_FIXUPS: AtomicU64 = AtomicU64::new(0);
static CONFLICTS: AtomicU64 = AtomicU64::new(0);
static GENERATION_MISMATCHES: AtomicU64 = AtomicU64::new(0);

/// Raises `at` to `value` if needed, without a lock.
fn bump_max(at: &AtomicU64, value: u64) {
    let mut seen = at.load(Relaxed);
    while value > seen {
        match at.compare_exchange_weak(seen, value, Relaxed, Relaxed) {
            Ok(_) => return,
            Err(actual) => seen = actual,
        }
    }
}

/// A first access to a cold range was taken by a fault instead of a copy.
#[allow(dead_code)]
pub(crate) fn note_first_access_fault() {
    FIRST_FAULTS.fetch_add(1, Relaxed);
}

/// `bytes` of CPU backing were not allocated because the range stayed cold.
#[allow(dead_code)]
pub(crate) fn note_cpu_backing_avoided(bytes: u64) {
    BACKING_AVOIDED.fetch_add(bytes, Relaxed);
}

/// A GPU readback for the fault path took `ns`.
#[allow(dead_code)]
pub(crate) fn note_gpu_readback(ns: u64) {
    READBACKS.fetch_add(1, Relaxed);
    READBACK_TOTAL_NS.fetch_add(ns, Relaxed);
    bump_max(&READBACK_MAX_NS, ns);
}

/// Time spent in the future fault handler, in ns.
#[allow(dead_code)]
pub(crate) fn note_fault_handler(ns: u64) {
    HANDLER_TOTAL_NS.fetch_add(ns, Relaxed);
    bump_max(&HANDLER_MAX_NS, ns);
}

/// The handler found its lock held (or a fixup already in progress).
#[allow(dead_code)]
pub(crate) fn note_fault_handler_contention() {
    HANDLER_CONTENTION.fetch_add(1, Relaxed);
}

/// `bytes` were committed by the fault path.
#[allow(dead_code)]
pub(crate) fn note_commit(bytes: u64) {
    COMMITS.fetch_add(1, Relaxed);
    NET_COMMITTED.fetch_add(bytes as i64, Relaxed);
}

/// `bytes` were decommitted by the fault path.
#[allow(dead_code)]
pub(crate) fn note_decommit(bytes: u64) {
    DECOMMITS.fetch_add(1, Relaxed);
    NET_COMMITTED.fetch_sub(bytes as i64, Relaxed);
}

/// A fault arrived while another fault for the same thread/range was live.
#[allow(dead_code)]
pub(crate) fn note_reentrant_fault() {
    REENTRANT_FAULTS.fetch_add(1, Relaxed);
}

/// Two fixups for one range overlapped.
#[allow(dead_code)]
pub(crate) fn note_overlapping_fixup() {
    OVERLAPPING_FIXUPS.fetch_add(1, Relaxed);
}

/// A concurrent access was detected as conflicting and left untouched.
#[allow(dead_code)]
pub(crate) fn note_conflict() {
    CONFLICTS.fetch_add(1, Relaxed);
}

/// A handler released locks for a fence wait and, on resuming, found the
/// range's backing generation had changed: the fixup must be abandoned and
/// retried against the new generation. No handler is implemented here.
#[allow(dead_code)]
pub(crate) fn note_generation_mismatch() {
    GENERATION_MISMATCHES.fetch_add(1, Relaxed);
}

/// One snapshot of the demand-driven counters. Cumulative fields are read
/// without resetting; window fields are swapped out once at log time.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DemandSnapshot {
    pub first_access_faults: u64,
    pub first_access_faults_delta: u64,
    pub cpu_backing_avoided_bytes: u64,
    pub gpu_readbacks: u64,
    pub gpu_readback_total_ns: u64,
    pub gpu_readback_max_ns: u64,
    pub fault_handler_total_ns: u64,
    pub fault_handler_max_ns: u64,
    pub fault_handler_lock_contention: u64,
    pub commit_count: u64,
    pub decommit_count: u64,
    /// Signed bytes, commits minus decommits recorded through the helpers.
    pub net_committed_delta_bytes: i64,
    pub reentrant_fault_count: u64,
    pub overlapping_fixup_count: u64,
    pub conflict_count: u64,
    pub generation_mismatches: u64,
}

/// Reads the demand-driven counters, closing the current window for the
/// readback and handler totals and maxima. Called only by the 30 s audit.
#[allow(dead_code)]
pub(crate) fn demand_snapshot() -> DemandSnapshot {
    let faults = FIRST_FAULTS.load(Relaxed);
    let seen = FIRST_FAULTS_SEEN.swap(faults, Relaxed);
    DemandSnapshot {
        first_access_faults: faults,
        first_access_faults_delta: faults.saturating_sub(seen),
        cpu_backing_avoided_bytes: BACKING_AVOIDED.load(Relaxed),
        gpu_readbacks: READBACKS.swap(0, Relaxed),
        gpu_readback_total_ns: READBACK_TOTAL_NS.swap(0, Relaxed),
        gpu_readback_max_ns: READBACK_MAX_NS.swap(0, Relaxed),
        fault_handler_total_ns: HANDLER_TOTAL_NS.swap(0, Relaxed),
        fault_handler_max_ns: HANDLER_MAX_NS.swap(0, Relaxed),
        fault_handler_lock_contention: HANDLER_CONTENTION.swap(0, Relaxed),
        commit_count: COMMITS.load(Relaxed),
        decommit_count: DECOMMITS.load(Relaxed),
        net_committed_delta_bytes: NET_COMMITTED.load(Relaxed),
        reentrant_fault_count: REENTRANT_FAULTS.load(Relaxed),
        overlapping_fixup_count: OVERLAPPING_FIXUPS.load(Relaxed),
        conflict_count: CONFLICTS.load(Relaxed),
        generation_mismatches: GENERATION_MISMATCHES.load(Relaxed),
    }
}

/// Logs the process memory and D3D12 buffer breakdown at most every 15 seconds.
/// Reports OS Committed Memory, Physical Working Set, Dedicated VRAM, and Shared
/// GPU Memory strictly separately without double-counting system-RAM D3D12 heaps.
pub(crate) fn log_due() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static PREV_FAULTS: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 15_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let elapsed_ms = if last == 0 { 0 } else { now.saturating_sub(last) };
    let prev_f = {
        let raw = PREV_FAULTS.load(Relaxed);
        (raw != u64::MAX).then_some(raw as u32)
    };
    let snap = query_process_mem(prev_f, elapsed_ms);
    PREV_FAULTS.store(u64::from(snap.page_faults), Relaxed);

    // SAFETY: sized struct.
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: sized struct.
    unsafe { GlobalMemoryStatusEx(&mut mem) };

    let mb = |v: u64| v >> 20;
    let card = crate::host::host().and_then(|h| h.video_memory()).unwrap_or_default();
    let d3d = alive();
    let untracked = card[3].saturating_sub(d3d[0] + d3d[1]);
    let staged = crate::texture::memory();
    let [pool_tex, pool_stage] = crate::pool::memory();
    let [pool_shared, pool_shared_used, pool_mapped, pool_mapped_used] = crate::pool::buffer_memory();
    let det = crate::detile::memory();
    let host_tex = [0, 1].map(|i| crate::resource::HOST_TEXTURES[i].load(Relaxed));
    let host_alive: Vec<u64> = crate::host::ALIVE.iter().map(|a| a.load(Relaxed)).collect();
    let sites: Vec<String> = by_site().iter().take(14).map(|(s, b, n)| format!("{s} {} MB/{n}", mb(*b))).collect();

    tracing::info!(
        "memory minute [non-additive]: os_committed {} MB, phys_working_set {} MB, page_faults {} (+{} delta, {}/s), PC_free_ram {} MB, commit_headroom {} MB | \
         dedicated_vram {} / {} MB, shared_gpu_mem {} / {} MB (subset of os_committed) | \
         subsystems: host_tex {} ({} MB), pool_tex {} MB, pool_stage {} MB; \
         staging {} ({} MB, {} kept); detile raw {}/{} MB card {}/{} MB (cpu {}); \
         scratch {} chunks ({} MB, spare {} chunks {} MB), list_other {} MB; \
         our_d3d12: {} MB upload ({}) + {} MB shared ({}) + {} MB gpu_upload ({}), driver_shared {} MB; \
          buffer blocks: {} allocated / {} occupied MB in PC, {} allocated / {} occupied MB on card",
        mb(snap.committed_bytes),
        mb(snap.working_set_bytes),
        snap.page_faults,
        snap.page_fault_delta,
        snap.page_faults_per_sec,
        mb(mem.ullAvailPhys),
        mb(mem.ullAvailPageFile),
        mb(card[1]),
        mb(card[0]),
        mb(card[3]),
        mb(card[2]),
        host_tex[0],
        mb(host_tex[1]),
        pool_tex,
        pool_stage,
        staged[0],
        mb(staged[1]),
        staged[2],
        mb(det[0]),
        mb(det[2]),
        mb(det[1]),
        mb(det[3]),
        det[4],
        host_alive[1],
        mb(host_alive[2]),
        host_alive[3],
        mb(host_alive[4]),
        mb(host_alive[6]),
        mb(d3d[0]),
        BUFFERS[0].load(Relaxed),
        mb(d3d[1]),
        BUFFERS[1].load(Relaxed),
        mb(d3d[2]),
        BUFFERS[2].load(Relaxed),
        mb(untracked),
        pool_shared,
        pool_shared_used,
        pool_mapped,
        pool_mapped_used,
    );
    if !sites.is_empty() {
        tracing::info!("memory minute: our buffers by site: {}", sites.join(", "));
    }
    // Runs on this 15 s gate but self-throttles to 30 s; all of its inputs
    // are cheap snapshots, no extra walks or waits.
    #[cfg(feature = "diagnostics")]
    crate::memory_audit::log_due();
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::*;

    #[test]
    fn warp_a_tracked_buffer_counts_until_it_is_destroyed() {
        // SAFETY: plain object creation on the software adapter.
        let device = unsafe {
            let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)) else { return };
            let Ok(adapter) = factory.EnumWarpAdapter::<IDXGIAdapter>() else { return };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
                return;
            }
            device.unwrap()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 100_000,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer).unwrap() };
        let buffer = buffer.unwrap();
        let before = ALIVE[GPU_UPLOAD].load(Relaxed);
        track(&buffer, GPU_UPLOAD, 100_000, Location::caller());
        assert_eq!(ALIVE[GPU_UPLOAD].load(Relaxed), before + (128 << 10), "rounded up to whole 64 KiB");
        let held = buffer.clone();
        drop(buffer);
        assert_eq!(ALIVE[GPU_UPLOAD].load(Relaxed), before + (128 << 10), "another reference holds it");
        drop(held);
        assert_eq!(ALIVE[GPU_UPLOAD].load(Relaxed), before, "taken off as D3D12 destroys it");
    }

    #[test]
    fn process_mem_snapshot_reports_commit_working_set_and_fault_delta_separately() {
        let snap1 = query_process_mem(None, 0);
        assert!(snap1.committed_bytes > 0, "OS committed memory must be non-zero");
        assert!(snap1.working_set_bytes > 0, "Physical working set must be non-zero");
        assert_eq!(snap1.page_fault_delta, 0);
        assert_eq!(snap1.page_faults_per_sec, 0);

        let (delta, rate) = compute_fault_delta(Some(1_000), 1_300, 15_000);
        assert_eq!(delta, 300);
        assert_eq!(rate, 20);
    }
}
