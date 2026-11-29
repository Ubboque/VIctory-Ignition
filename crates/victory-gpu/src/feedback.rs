//! Sampled descriptor-slot feedback and fence-safe cold texture reclamation
//! (Stage 2B production integration).
//!
//! When enabled (`VICTORY_SLOT_EVICT=1` with `VICTORY_SAMPLE_FEEDBACK != 0`, or
//! `VICTORY_SAMPLE_FEEDBACK=1`), reserves the final shader-visible view-heap
//! descriptor (`views - 1`, right past the clamped null SRV slot `views - 2`)
//! for a `128 KiB`–`256 KiB` raw `RWByteAddressBuffer` bitset.
//!
//! Every translated shader `Sample*` / `Gather*` instruction atomically sets bit
//! `slot` in that UAV buffer (`victory_shader::emit::translate_with_sample_feedback`).
//! Every `EPOCH_FRAMES` presented frames:
//! 1. On the GPU present command list, copies `gpu_uav -> readback[idx]` and
//!    clears `gpu_uav` from `zero_upload` behind explicit UAV/copy barriers,
//!    recording the exact submission fence.
//! 2. Strictly after `FINISHED >= submitted_fence`, reads `readback[idx]` on
//!    the CPU and advances `SlotTracker` with per-slot descriptor-generation
//!    tracking (`made_key`), ensuring rewritten slots reset their age and are
//!    never misattributed to an older descriptor generation.
//! 3. Evicts cold sampled read-only title-filled texture SRV slots (`unmake`)
//!    and wakes unmade slots that shaders begin sampling again.

use std::panic::Location;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Cumulative telemetry: `[epochs, last_live_made, last_sampled_live, cold_evicted, zeroed_evicted, woken_unmade]`.
pub(crate) static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

static FEEDBACK_SLOT: AtomicU32 = AtomicU32::new(u32::MAX);

/// Whether sampled descriptor-slot feedback is enabled for this run.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if let Some(v) = std::env::var_os("VICTORY_SAMPLE_FEEDBACK") {
            return v != "0";
        }
        std::env::var_os("VICTORY_SLOT_EVICT").is_some_and(|v| v == "1")
    })
}

/// Records the reserved view-heap descriptor index chosen by `probe_view_limit`.
pub(crate) fn set_slot(slot: u32) {
    FEEDBACK_SLOT.store(slot, Ordering::Release);
}

/// Returns the reserved view-heap descriptor index if feedback is active.
pub(crate) fn slot() -> Option<u32> {
    let s = FEEDBACK_SLOT.load(Ordering::Acquire);
    (s != u32::MAX).then_some(s)
}

fn epoch_frames() -> u64 {
    static FRAMES: OnceLock<u64> = OnceLock::new();
    *FRAMES.get_or_init(|| {
        std::env::var("VICTORY_FEEDBACK_EPOCH_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| (4..=600).contains(&n))
            .unwrap_or(30)
    })
}

fn configured_cold_epochs() -> Option<u32> {
    static EPOCHS: OnceLock<Option<u32>> = OnceLock::new();
    *EPOCHS.get_or_init(|| {
        std::env::var("VICTORY_FEEDBACK_COLD_EPOCHS")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|&n| (2..=1000).contains(&n))
    })
}

fn active_cold_epochs() -> u32 {
    if let Some(explicit) = configured_cold_epochs() {
        return explicit;
    }
    let vram_high = crate::host::host()
        .and_then(|h| h.video_memory())
        .is_some_and(|[budget, used, ..]| budget > 0 && used.saturating_mul(100) >= budget.saturating_mul(80));
    if crate::residency::pressured() || crate::residency::critical_commit() || vram_high {
        8
    } else if crate::residency::tight_host_ram() {
        24
    } else {
        40
    }
}

/// Output of one generation-tracked feedback epoch.
#[derive(Debug, Default)]
pub(crate) struct EpochPlan {
    pub live_made: usize,
    pub sampled_live: usize,
    /// `(slot, expected_made_key)` eligible for cold sampled-texture eviction.
    pub cold_candidates: Vec<(u32, u64)>,
    /// Unmade (`made_key == 0`) slots whose bit was set by a shader `Sample*`.
    pub wake_unmade: Vec<u32>,
}

/// Per-slot descriptor-generation and sample-age tracker.
pub(crate) struct SlotTracker {
    keys: Vec<u64>,
    first_epoch: Vec<u32>,
    last_sampled_epoch: Vec<u32>,
    epoch: u32,
    cursor: u32,
}

impl Default for SlotTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotTracker {
    pub(crate) const fn new() -> Self {
        Self {
            keys: Vec::new(),
            first_epoch: Vec::new(),
            last_sampled_epoch: Vec::new(),
            epoch: 0,
            cursor: 0,
        }
    }

    fn ensure_len(&mut self, count: usize) {
        if self.keys.len() < count {
            self.keys.resize(count, 0);
            self.first_epoch.resize(count, 0);
            self.last_sampled_epoch.resize(count, 0);
        }
    }

    /// Advances one feedback epoch from fence-completed `sampled_words` and
    /// live `made_keys`. Resets age tracking whenever a slot's `made_key`
    /// changes so newly bound or overwritten descriptors are never evicted
    /// based on a previous descriptor generation's idle history.
    pub(crate) fn step_epoch(
        &mut self,
        sampled_words: &[u32],
        made_keys: impl Fn(u32) -> u64,
        count: u32,
        cold_epochs: u32,
        max_evict: usize,
    ) -> EpochPlan {
        let n = count as usize;
        self.ensure_len(n);
        self.epoch = self.epoch.saturating_add(1).max(1);
        let epoch = self.epoch;
        let cold_epochs = cold_epochs.max(1);

        let mut plan = EpochPlan::default();
        if n == 0 {
            return plan;
        }

        let start = (self.cursor as usize) % n;
        let mut last_visited = start;
        for step in 0..n {
            let idx = (start + step) % n;
            let slot = idx as u32;
            let word = sampled_words.get(idx >> 5).copied().unwrap_or(0);
            let sampled = ((word >> (idx & 31)) & 1) != 0;
            let key = made_keys(slot);

            if key == 0 {
                self.keys[idx] = 0;
                if sampled && plan.wake_unmade.len() < 64 {
                    plan.wake_unmade.push(slot);
                }
                continue;
            }

            plan.live_made += 1;
            if self.keys[idx] != key {
                self.keys[idx] = key;
                self.first_epoch[idx] = epoch;
                self.last_sampled_epoch[idx] = epoch;
                continue;
            }

            if sampled {
                plan.sampled_live += 1;
                self.last_sampled_epoch[idx] = epoch;
                continue;
            }

            if plan.cold_candidates.len() < max_evict
                && epoch.saturating_sub(self.last_sampled_epoch[idx]) >= cold_epochs
                && epoch.saturating_sub(self.first_epoch[idx]) >= cold_epochs
            {
                plan.cold_candidates.push((slot, key));
                last_visited = (idx + 1) % n;
            }
        }
        self.cursor = if !plan.cold_candidates.is_empty() {
            last_visited as u32
        } else {
            ((start + 65_536) % n) as u32
        };
        plan
    }
}

struct ReadbackSlot {
    resource: ID3D12Resource,
    ptr: usize,
    /// `0`: free; `u64::MAX`: recorded on open present list; `1..u64::MAX`: GPU submission fence.
    submitted_fence: u64,
}

// SAFETY: `ID3D12Resource` is thread-safe and `ptr` is persistently mapped readback memory accessed under `Mutex`.
unsafe impl Send for ReadbackSlot {}

struct GpuFeedback {
    gpu_uav: ID3D12Resource,
    zero_upload: ID3D12Resource,
    readbacks: [ReadbackSlot; 2],
    bytes: u64,
    initialized: bool,
    last_copy_frame: u64,
    next_rb: usize,
    tracker: SlotTracker,
    last_log_ms: u64,
}

static STATE: OnceLock<Mutex<Option<GpuFeedback>>> = OnceLock::new();

fn state_lock() -> &'static Mutex<Option<GpuFeedback>> {
    STATE.get_or_init(|| Mutex::new(None))
}

#[track_caller]
fn make_readback_buffer(device: &ID3D12Device, bytes: u64) -> Option<(ID3D12Resource, usize)> {
    let site = Location::caller();
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: plain committed readback buffer creation + persistent CPU mapping.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut resource,
            )
            .ok()?;
        let resource = resource?;
        #[cfg(feature = "diagnostics")]
        crate::memory_dump::committed(device, &resource, site);
        let mut data = std::ptr::null_mut();
        if resource.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return None;
        }
        crate::memtel::track(&resource, crate::memtel::SHARED, bytes, site);
        crate::host::name(&resource, || "feedback: sampled slots readback".into());
        Some((resource, data as usize))
    }
}

/// Lazily allocates the device-local UAV bitset, zero-upload buffer, and
/// double-buffered readback buffers covering `max_slots` descriptors.
pub(crate) fn ensure_gpu(max_slots: u32) -> Option<(ID3D12Resource, u64)> {
    if !on() {
        return None;
    }
    let needed_bytes = (u64::from(max_slots).div_ceil(32) * 4)
        .max(4096)
        .next_multiple_of(65_536);
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.as_ref()
        && existing.bytes >= needed_bytes
    {
        return Some((existing.gpu_uav.clone(), existing.bytes));
    }
    let host = crate::host::host()?;
    let gpu_uav = host.uav_buffer(needed_bytes)?;
    crate::host::name(&gpu_uav, || "feedback: sampled slots uav".into());
    let (zero_upload, zero_ptr) = host.upload_buffer(needed_bytes)?;
    // SAFETY: `zero_ptr` covers `needed_bytes` of freshly mapped upload memory.
    unsafe {
        std::ptr::write_bytes(zero_ptr, 0, needed_bytes as usize);
    }
    crate::host::name(&zero_upload, || "feedback: zero upload".into());
    let (rb0, ptr0) = make_readback_buffer(&host.device, needed_bytes)?;
    let (rb1, ptr1) = make_readback_buffer(&host.device, needed_bytes)?;
    if crate::host::dirty_maps() {
        let _ = crate::host::flush_mapped(&host.device);
    }
    let ret = (gpu_uav.clone(), needed_bytes);
    *guard = Some(GpuFeedback {
        gpu_uav,
        zero_upload,
        readbacks: [
            ReadbackSlot {
                resource: rb0,
                ptr: ptr0,
                submitted_fence: 0,
            },
            ReadbackSlot {
                resource: rb1,
                ptr: ptr1,
                submitted_fence: 0,
            },
        ],
        bytes: needed_bytes,
        initialized: false,
        last_copy_frame: 0,
        next_rb: 0,
        tracker: SlotTracker::new(),
        last_log_ms: crate::host::now_ms(),
    });
    tracing::info!(
        bytes_kb = needed_bytes >> 10,
        feedback_slot = slot(),
        "feedback: Stage 2B sampled descriptor-slot UAV and fence-gated readback active"
    );
    Some(ret)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CopyTicket(usize);

fn transition_barrier(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

pub(crate) fn drop_transition_barriers(barriers: &mut [D3D12_RESOURCE_BARRIER]) {
    for b in barriers {
        if b.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
            // SAFETY: created with ManuallyDrop::new(Some(resource.clone())) above.
            unsafe {
                std::mem::ManuallyDrop::drop(&mut (*b.Anonymous.Transition).pResource);
            }
        }
    }
}

/// Records the periodic GPU `gpu_uav -> readback[idx]` snapshot and zero-clear
/// onto `copy` right before `present_planes` closes its command list.
pub(crate) fn record_present_copy(copy: &crate::host::HostList, frame: u64) -> Option<CopyTicket> {
    if !on() {
        return None;
    }
    let mut guard = state_lock().try_lock_or_skip()?;
    let fb = guard.as_mut()?;
    record_on_list(fb, &copy.list, Some(copy), frame)
}

trait TryLockExt<T> {
    fn try_lock_or_skip(&self) -> Option<std::sync::MutexGuard<'_, T>>;
}

impl<T> TryLockExt<T> for Mutex<T> {
    fn try_lock_or_skip(&self) -> Option<std::sync::MutexGuard<'_, T>> {
        match self.try_lock() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
}

fn record_on_list(
    fb: &mut GpuFeedback,
    list: &ID3D12GraphicsCommandList,
    keep_on: Option<&crate::host::HostList>,
    frame: u64,
) -> Option<CopyTicket> {
    if !fb.initialized {
        if let Some(host_list) = keep_on {
            host_list.keep(&fb.gpu_uav);
            host_list.keep(&fb.zero_upload);
        }
        // SAFETY: valid open command list and live buffers.
        unsafe {
            let mut b1 = [transition_barrier(
                &fb.gpu_uav,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )];
            list.ResourceBarrier(&b1);
            drop_transition_barriers(&mut b1);
            list.CopyBufferRegion(&fb.gpu_uav, 0, &fb.zero_upload, 0, fb.bytes);
            let mut b2 = [transition_barrier(
                &fb.gpu_uav,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )];
            list.ResourceBarrier(&b2);
            drop_transition_barriers(&mut b2);
        }
        fb.initialized = true;
        fb.last_copy_frame = frame;
        return None;
    }

    if frame.saturating_sub(fb.last_copy_frame) < epoch_frames() {
        return None;
    }

    let pick = (0..fb.readbacks.len())
        .map(|off| (fb.next_rb + off) % fb.readbacks.len())
        .find(|&i| fb.readbacks[i].submitted_fence == 0)?;
    fb.next_rb = (pick + 1) % fb.readbacks.len();
    fb.last_copy_frame = frame;
    fb.readbacks[pick].submitted_fence = u64::MAX;

    if let Some(host_list) = keep_on {
        host_list.keep(&fb.gpu_uav);
        host_list.keep(&fb.zero_upload);
        host_list.keep(&fb.readbacks[pick].resource);
    }

    // SAFETY: valid open command list, live buffers, and serialized UAV -> COPY_SOURCE -> COPY_DEST -> UAV transitions.
    unsafe {
        let mut b1 = [transition_barrier(
            &fb.gpu_uav,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )];
        list.ResourceBarrier(&b1);
        drop_transition_barriers(&mut b1);

        list.CopyBufferRegion(&fb.readbacks[pick].resource, 0, &fb.gpu_uav, 0, fb.bytes);

        let mut b2 = [transition_barrier(
            &fb.gpu_uav,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )];
        list.ResourceBarrier(&b2);
        drop_transition_barriers(&mut b2);

        list.CopyBufferRegion(&fb.gpu_uav, 0, &fb.zero_upload, 0, fb.bytes);

        let mut b3 = [transition_barrier(
            &fb.gpu_uav,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )];
        list.ResourceBarrier(&b3);
        drop_transition_barriers(&mut b3);
    }
    Some(CopyTicket(pick))
}

/// Attaches the GPU submission fence value to a previously recorded `CopyTicket`.
pub(crate) fn note_present_submitted(ticket: Option<CopyTicket>, fence: u64) {
    let Some(CopyTicket(idx)) = ticket else {
        return;
    };
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fb) = guard.as_mut()
        && idx < fb.readbacks.len()
    {
        fb.readbacks[idx].submitted_fence = fence.max(1);
    }
}

fn take_ready_words(fb: &mut GpuFeedback, finished_fence: u64) -> Option<Vec<u32>> {
    let ready_idx = (0..fb.readbacks.len()).find(|&i| {
        let f = fb.readbacks[i].submitted_fence;
        f != 0 && f != u64::MAX && f <= finished_fence
    })?;
    let words_len = (fb.bytes / 4) as usize;
    let mut words = vec![0u32; words_len];
    // SAFETY: `finished_fence >= submitted_fence` guarantees the GPU copy into `readbacks[ready_idx]` has retired.
    unsafe {
        std::ptr::copy_nonoverlapping(
            fb.readbacks[ready_idx].ptr as *const u32,
            words.as_mut_ptr(),
            words_len,
        );
    }
    fb.readbacks[ready_idx].submitted_fence = 0;
    Some(words)
}

/// Consumes any fence-completed sample feedback readback, updates generation
/// tracking, reclaims cold sampled texture slots, and wakes newly sampled slots.
pub(crate) fn tick_present(frame: u64) {
    if !on() {
        return;
    }
    let (_, finished) = crate::host::submissions();
    let Some(mut guard) = state_lock().try_lock_or_skip() else {
        return;
    };
    let Some(fb) = guard.as_mut() else {
        return;
    };
    let Some(words) = take_ready_words(fb, finished) else {
        return;
    };

    let cold_epochs = active_cold_epochs();
    let max_evict = if crate::residency::pressured() || crate::residency::critical_commit() {
        512
    } else {
        256
    };

    let mut total_live = 0usize;
    let mut total_sampled = 0usize;
    let mut cold_evicted = 0usize;
    let mut zeroed_evicted = 0usize;
    let mut woken = 0usize;

    crate::descriptor::with_all_view_heaps(|heap, host_heap| {
        let plan = fb.tracker.step_epoch(
            &words,
            |slot| host_heap.made_key(slot),
            host_heap.count(),
            cold_epochs,
            max_evict,
        );
        total_live += plan.live_made;
        total_sampled += plan.sampled_live;
        let [ce, ze, wk] = host_heap.reclaim_feedback_epoch(heap, &plan, frame);
        cold_evicted += ce;
        zeroed_evicted += ze;
        woken += wk;
    });

    let epoch_num = STATS[0].fetch_add(1, Ordering::Relaxed) + 1;
    STATS[1].store(total_live as u64, Ordering::Relaxed);
    STATS[2].store(total_sampled as u64, Ordering::Relaxed);
    STATS[3].fetch_add(cold_evicted as u64, Ordering::Relaxed);
    STATS[4].fetch_add(zeroed_evicted as u64, Ordering::Relaxed);
    STATS[5].fetch_add(woken as u64, Ordering::Relaxed);

    let now = crate::host::now_ms();
    if epoch_num == 1 || now >= fb.last_log_ms + 15_000 {
        fb.last_log_ms = now;
        tracing::info!(
            epochs = epoch_num,
            live_made = total_live,
            sampled_live = total_sampled,
            cold_epochs,
            cold_evicted_total = STATS[3].load(Ordering::Relaxed),
            zeroed_evicted_total = STATS[4].load(Ordering::Relaxed),
            woken_unmade_total = STATS[5].load(Ordering::Relaxed),
            "feedback: Stage 2B sampled descriptor-slot telemetry"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_change_resets_age_and_prevents_premature_eviction() {
        let mut tracker = SlotTracker::new();
        let mut keys = [100u64, 200u64, 300u64, 0u64];

        // Epoch 1: slots 0..3 registered at generation 100/200/300; slot 0 sampled, slot 3 unmade + sampled.
        let sampled_e1 = [0b1001u32];
        let p1 = tracker.step_epoch(&sampled_e1, |s| keys[s as usize], 4, 3, 16);
        assert_eq!(p1.live_made, 3);
        assert_eq!(p1.sampled_live, 0, "initial registration epoch initializes timestamps cleanly");
        assert!(p1.cold_candidates.is_empty());
        assert_eq!(p1.wake_unmade, vec![3], "sampled unmade slot must be woken");

        // Epoch 2 & 3: slot 0 sampled, slots 1 & 2 idle.
        let p2 = tracker.step_epoch(&[0b0001], |s| keys[s as usize], 4, 3, 16);
        assert_eq!(p2.sampled_live, 1);
        assert!(p2.cold_candidates.is_empty());

        // Rewrite slot 2 with a brand-new descriptor generation right before epoch 4!
        let _p3 = tracker.step_epoch(&[0b0001], |s| keys[s as usize], 4, 3, 16);
        keys[2] = 301;

        // Epoch 4: 3 epochs elapsed since epoch 1 -> slot 1 (still key 200) is cold,
        // while slot 0 (sampled) and slot 2 (rewritten to generation 301!) MUST NOT be evicted!
        let p4 = tracker.step_epoch(&[0b0001], |s| keys[s as usize], 4, 3, 16);
        assert_eq!(p4.cold_candidates, vec![(1, 200)]);
    }

    #[test]
    fn fence_gate_blocks_readback_until_submission_finishes() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let bytes = 65_536u64;
        let Some(gpu_uav) = host.uav_buffer(bytes) else {
            return;
        };
        let Some((zero_upload, zero_ptr)) = host.upload_buffer(bytes) else {
            return;
        };
        let Some((seed_upload, seed_ptr)) = host.upload_buffer(256) else {
            return;
        };
        let Some((rb0, ptr0)) = make_readback_buffer(&host.device, bytes) else {
            return;
        };
        let Some((rb1, ptr1)) = make_readback_buffer(&host.device, bytes) else {
            return;
        };
        if crate::host::dirty_maps() {
            let _ = crate::host::flush_mapped(&host.device);
        }
        unsafe {
            std::ptr::write_bytes(zero_ptr, 0, bytes as usize);
            std::ptr::write_bytes(seed_ptr, 0, 256);
            // Simulate shader setting slot 5 (word 0 bit 5) and slot 67 (word 2 bit 3).
            *(seed_ptr as *mut u32).add(0) = 1 << 5;
            *(seed_ptr as *mut u32).add(2) = 1 << 3;
        }

        let mut fb = GpuFeedback {
            gpu_uav,
            zero_upload,
            readbacks: [
                ReadbackSlot {
                    resource: rb0,
                    ptr: ptr0,
                    submitted_fence: 0,
                },
                ReadbackSlot {
                    resource: rb1,
                    ptr: ptr1,
                    submitted_fence: 0,
                },
            ],
            bytes,
            initialized: false,
            last_copy_frame: 0,
            next_rb: 0,
            tracker: SlotTracker::new(),
            last_log_ms: 0,
        };

        // 1. Initialize UAV on GPU, write simulated sample bits, and record epoch 1 copy.
        let list = host.new_list().expect("host list");
        assert!(record_on_list(&mut fb, &list.list, Some(&list), 1).is_none());
        unsafe {
            let mut b1 = [transition_barrier(
                &fb.gpu_uav,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )];
            list.list.ResourceBarrier(&b1);
            drop_transition_barriers(&mut b1);
            list.list.CopyBufferRegion(&fb.gpu_uav, 0, &seed_upload, 0, 256);
            let mut b2 = [transition_barrier(
                &fb.gpu_uav,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )];
            list.list.ResourceBarrier(&b2);
            drop_transition_barriers(&mut b2);
        }
        let ticket = record_on_list(&mut fb, &list.list, Some(&list), 1 + epoch_frames())
            .expect("epoch copy ticket");
        list.close();
        host.execute(&[&list]);
        let (fence, finished) = crate::host::submissions();
        let fence = fence.max(1);
        fb.readbacks[ticket.0].submitted_fence = fence;

        // Before fence completes (simulated finished = fence - 1), readback MUST be blocked!
        assert!(take_ready_words(&mut fb, fence.saturating_sub(1)).is_none());

        // Once finished >= fence, verify exact bits read back.
        assert!(finished >= fence);
        let words = take_ready_words(&mut fb, finished).expect("fence-completed readback");
        assert_eq!(words[0], 1 << 5);
        assert_eq!(words[2], 1 << 3);

        // 2. Verify record_on_list also zero-cleared `gpu_uav` for the next epoch!
        let list2 = host.new_list().expect("second host list");
        let ticket2 = record_on_list(&mut fb, &list2.list, Some(&list2), 1 + 2 * epoch_frames())
            .expect("second epoch ticket");
        list2.close();
        host.execute(&[&list2]);
        let (fence2, finished2) = crate::host::submissions();
        let fence2 = fence2.max(1);
        fb.readbacks[ticket2.0].submitted_fence = fence2;
        let words2 = take_ready_words(&mut fb, finished2).expect("second readback");
        assert_eq!(words2[0], 0, "gpu_uav must be cleared to zero after readback copy");
        assert_eq!(words2[2], 0, "gpu_uav must be cleared to zero after readback copy");
    }
}
