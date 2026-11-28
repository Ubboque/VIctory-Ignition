//! Live CPU-visible D3D12 buffer telemetry by call site (`upload_buffer`,
//! `shared_buffer`, `mapped_card_buffer`), counted via `ID3DDestructionNotifier`
//! until D3D12 destroys each resource.

use std::panic::Location;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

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

/// Logs the process memory and D3D12 buffer breakdown at most every 15 seconds.
pub(crate) fn log_due() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 15_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut pmc = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: current process handle and sized struct.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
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
    let det = crate::detile::memory();
    let host_tex = [0, 1].map(|i| crate::resource::HOST_TEXTURES[i].load(Relaxed));
    let host_alive: Vec<u64> = crate::host::ALIVE.iter().map(|a| a.load(Relaxed)).collect();
    let sites: Vec<String> = by_site().iter().take(14).map(|(s, b, n)| format!("{s} {} MB/{n}", mb(*b))).collect();

    tracing::info!(
        "memory minute: private {} MB, working set {} MB, PC free {} MB, commit_left {} MB; \
         card {} of {} MB, shared {} MB; host_tex {} ({} MB), pool_tex {} MB, pool_stage {} MB; \
         staging {} ({} MB, {} kept); detile raw {}/{} MB card {}/{} MB (cpu {}); \
         scratch {} chunks ({} MB, spare {} chunks {} MB), list_other {} MB; \
         our_d3d12: {} MB upload ({}) + {} MB shared ({}) + {} MB gpu_upload ({}), untracked_shared {} MB",
        mb(pmc.PagefileUsage as u64),
        mb(pmc.WorkingSetSize as u64),
        mb(mem.ullAvailPhys),
        mb(mem.ullAvailPageFile),
        mb(card[1]),
        mb(card[0]),
        mb(card[3]),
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
    );
    if !sites.is_empty() {
        tracing::info!("memory minute: our buffers by site: {}", sites.join(", "));
    }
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
}
