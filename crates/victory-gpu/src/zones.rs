//! Predictive open-world spatial zone preloading and fence-safe deloading.
//!
//! Divides the open world into compact `128 m x 128 m` cells (`VICTORY_ZONE_METERS`,
//! default 128). Once per frame, extracts the camera's world position from the
//! main G-buffer pass's orthonormal affine camera-to-world matrix (falling back
//! gracefully when no 3D G-buffer pass runs), tracks smoothed movement/driving
//! velocity `v`, and manages three spatial rings:
//! 1. **Resident ring (`3x3` cells around current zone):** keeps pipelines,
//!    textures, and buffers warm.
//! 2. **Predicted lookahead cells (`pos + v * t` ahead of movement):** promotes
//!    upcoming zone shader pipelines to `ZONE` worker priority and prefetches
//!    zone textures onto `texture::ahead` copy-queue threads *before* arrival.
//! 3. **Deloaded cells (past keep radius & completed GPU fence):** evicts cold
//!    bindless texture descriptors and read-only streaming buffer shadows from
//!    zones left behind, reclaiming gigabytes of 16 GB system RAM and 12 GB VRAM.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Cumulative stats: `[zone_transitions, predicted_zones, promoted_pipelines, promoted_slots, deloaded_zones, deloaded_slots, deloaded_buffers, deloaded_buffer_bytes]`.
pub(crate) static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

static OBSERVED_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ZONES").is_none_or(|v| v != "0"))
}

fn zone_meters() -> f32 {
    static METERS: OnceLock<f32> = OnceLock::new();
    *METERS.get_or_init(|| {
        std::env::var("VICTORY_ZONE_METERS")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 32.0 && *v <= 1024.0)
            .unwrap_or(128.0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ZoneCoord(pub i32, pub i32);

impl ZoneCoord {
    pub(crate) fn from_world(pos: [f32; 3], cell_meters: f32) -> Self {
        let inv = 1.0 / cell_meters.max(1.0);
        Self((pos[0] * inv).floor() as i32, (pos[1] * inv).floor() as i32)
    }

    pub(crate) fn chebyshev_distance(self, other: Self) -> i32 {
        (self.0 - other.0).abs().max((self.1 - other.1).abs())
    }
}

/// Extracts `[x, y, z]` world-space camera translation from a pass constant
/// buffer by locating a 64-byte-aligned 4x4 orthonormal affine inverse-view
/// matrix (supports both row-major and column-major layouts).
pub(crate) fn extract_camera_pos(bytes: &[u8]) -> Option<[f32; 3]> {
    let limit = bytes.len().min(512) & !63;
    for base in (0..limit).step_by(64) {
        let mut m = [0.0f32; 16];
        for (i, chunk) in bytes[base..base + 64].chunks_exact(4).enumerate() {
            m[i] = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        if !m.iter().all(|v| v.is_finite()) {
            continue;
        }
        // Check row-major 4x4 affine camera-to-world: rows 0..3 orthonormal,
        // col 3 == [0, 0, 0, 1], row 3 == [tx, ty, tz, 1].
        if (m[3].abs() < 1e-3 && m[7].abs() < 1e-3 && m[11].abs() < 1e-3 && (m[15] - 1.0).abs() < 1e-3)
            && is_orthonormal_3x3([m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]])
            && plausible_world_pos([m[12], m[13], m[14]])
        {
            return Some([m[12], m[13], m[14]]);
        }
        // Check column-major 4x4 affine camera-to-world: cols 0..3 orthonormal,
        // row 3 == [0, 0, 0, 1], col 3 == [tx, ty, tz, 1].
        if (m[12].abs() < 1e-3 && m[13].abs() < 1e-3 && m[14].abs() < 1e-3 && (m[15] - 1.0).abs() < 1e-3)
            && is_orthonormal_3x3([m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]])
            && plausible_world_pos([m[3], m[7], m[11]])
        {
            return Some([m[3], m[7], m[11]]);
        }
    }
    None
}

fn is_orthonormal_3x3(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> bool {
    let dot = |u: [f32; 3], v: [f32; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let (la, lb, lc) = (dot(a, a), dot(b, b), dot(c, c));
    (0.94..=1.06).contains(&la)
        && (0.94..=1.06).contains(&lb)
        && (0.94..=1.06).contains(&lc)
        && dot(a, b).abs() <= 0.06
        && dot(a, c).abs() <= 0.06
        && dot(b, c).abs() <= 0.06
}

fn plausible_world_pos(p: [f32; 3]) -> bool {
    let mag_sq = p[0] * p[0] + p[1] * p[1] + p[2] * p[2];
    mag_sq > 0.01 && p[0].abs() <= 32_768.0 && p[1].abs() <= 32_768.0 && p[2].abs() <= 8_192.0
}

/// Computes up to 4 predicted upcoming zones ahead of `pos` along `vel` (m/s)
/// that lie outside the immediate `3x3` resident neighborhood.
pub(crate) fn predict_ahead(pos: [f32; 3], vel: [f32; 2], cell_meters: f32) -> Vec<ZoneCoord> {
    let speed = (vel[0] * vel[0] + vel[1] * vel[1]).sqrt();
    if speed < 3.0 {
        return Vec::new();
    }
    let current = ZoneCoord::from_world(pos, cell_meters);
    let mut out = Vec::with_capacity(4);
    for lookahead_s in [0.75f32, 1.5, 2.4, 3.5] {
        let future = [pos[0] + vel[0] * lookahead_s, pos[1] + vel[1] * lookahead_s, pos[2]];
        let z = ZoneCoord::from_world(future, cell_meters);
        if z != current && !out.contains(&z) {
            out.push(z);
            if out.len() >= 4 {
                break;
            }
        }
    }
    // At highway driving speeds (>= 18 m/s), also include the zone immediately
    // ahead along the dominant movement axis even if still within radius 1, so
    // its assets jump to the front of the queue early.
    if out.is_empty() && speed >= 3.0 {
        let step_x = if vel[0].abs() >= vel[1].abs() * 0.5 { vel[0].signum() as i32 } else { 0 };
        let step_y = if vel[1].abs() >= vel[0].abs() * 0.5 { vel[1].signum() as i32 } else { 0 };
        if step_x != 0 || step_y != 0 {
            out.push(ZoneCoord(current.0 + step_x, current.1 + step_y));
        }
    }
    out
}

const MAX_ZONES: usize = 192;
const MAX_ZONE_PIPELINES: usize = 128;
const MAX_ZONE_SLOTS: usize = 256;
const MAX_ZONE_BUFFERS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct ZoneSlot {
    pub heap: u64,
    pub index: u32,
    pub key: u64,
}
#[derive(Default)]
struct ZoneRecord {
    pipelines: HashSet<String>,
    slots: HashSet<ZoneSlot>,
    buffers: Vec<(u64, u64)>,
    last_active_frame: u64,
    last_submission: u64,
    /// A candidate has been taken for this tick. It is not retired until the
    /// eviction result is known, so a tick without memory pressure does not
    /// silently make the zone ineligible forever.
    deload_pending: bool,
    /// All evictable assets of this zone have been retired. Reuse clears this.
    deloaded: bool,
}

struct ZoneManager {
    current: Option<ZoneCoord>,
    last_pos: Option<([f32; 3], u64)>,
    vel: [f32; 2],
    predicted: Vec<ZoneCoord>,
    lru: VecDeque<ZoneCoord>,
    zones: HashMap<ZoneCoord, ZoneRecord>,
    last_log_ms: u64,
}

impl ZoneManager {
    fn new() -> Self {
        Self {
            current: None,
            last_pos: None,
            vel: [0.0, 0.0],
            predicted: Vec::new(),
            lru: VecDeque::new(),
            zones: HashMap::new(),
            last_log_ms: 0,
        }
    }

    fn touch_zone(&mut self, z: ZoneCoord, frame: u64, submission: u64) -> &mut ZoneRecord {
        if !self.zones.contains_key(&z) {
            while self.zones.len() >= MAX_ZONES {
                let Some(oldest) = self.lru.pop_front() else { break };
                if Some(oldest) != self.current {
                    self.zones.remove(&oldest);
                }
            }
            self.lru.push_back(z);
        }
        let rec = self.zones.entry(z).or_default();
        rec.last_active_frame = frame;
        rec.last_submission = rec.last_submission.max(submission);
        rec.deload_pending = false;
        rec.deloaded = false;
        rec
    }

    fn update_camera(&mut self, pos: [f32; 3], now_ms: u64, frame: u64, submission: u64, cell_meters: f32) -> (bool, Vec<ZoneCoord>) {
        if let Some((prev_pos, prev_ms)) = self.last_pos {
            let dt = (now_ms.saturating_sub(prev_ms) as f32 / 1000.0).clamp(0.008, 1.0);
            let raw_vx = (pos[0] - prev_pos[0]) / dt;
            let raw_vy = (pos[1] - prev_pos[1]) / dt;
            // Reject camera-cut teleports (> 150 m/s) from poisoning velocity EMA.
            if raw_vx * raw_vx + raw_vy * raw_vy <= 150.0 * 150.0 {
                self.vel[0] = self.vel[0] * 0.65 + raw_vx * 0.35;
                self.vel[1] = self.vel[1] * 0.65 + raw_vy * 0.35;
            } else {
                self.vel = [0.0, 0.0];
            }
        }
        self.last_pos = Some((pos, now_ms));

        let next_zone = ZoneCoord::from_world(pos, cell_meters);
        let changed_zone = self.current != Some(next_zone);
        self.current = Some(next_zone);
        self.touch_zone(next_zone, frame, submission);

        let next_predicted = predict_ahead(pos, self.vel, cell_meters);
        let newly_predicted: Vec<ZoneCoord> = next_predicted
            .iter()
            .copied()
            .filter(|z| !self.predicted.contains(z))
            .collect();
        self.predicted = next_predicted;
        (changed_zone, newly_predicted)
    }

    /// Collects assets from zones that fell behind `keep_radius` and whose last
    /// GPU submission has completed (`last_submission <= finished_submission`).
    /// The record is only marked pending here; [`ZoneManager::finish_deload`]
    /// decides whether it is actually retired.
    fn collect_deloadable(
        &mut self,
        finished_submission: u64,
        keep_radius: i32,
    ) -> Vec<(ZoneCoord, Vec<ZoneSlot>, Vec<(u64, u64)>)> {
        let Some(cur) = self.current else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&coord, rec) in &mut self.zones {
            if rec.deloaded
                || rec.deload_pending
                || coord.chebyshev_distance(cur) <= keep_radius
                || self.predicted.contains(&coord)
                || rec.last_submission > finished_submission
            {
                continue;
            }
            let slots: Vec<ZoneSlot> = rec.slots.iter().copied().collect();
            let buffers = rec.buffers.clone();
            if !slots.is_empty() || !buffers.is_empty() {
                rec.deload_pending = true;
                out.push((coord, slots, buffers));
                if out.len() >= 4 {
                    break;
                }
            }
        }
        out
    }

    /// Closes one staged deload. A candidate that could not be evicted (no
    /// pressure, or assets still held by mappings/descriptors) stays eligible
    /// for a later tick; only completed work is counted as a deloaded zone.
    fn finish_deload(
        &mut self,
        coord: ZoneCoord,
        pressured: bool,
        slots_requested: usize,
        slots_evicted: usize,
        buffers_requested: usize,
        buffers_evicted: usize,
    ) -> bool {
        let Some(rec) = self.zones.get_mut(&coord) else {
            return false;
        };
        if !rec.deload_pending {
            return false;
        }
        rec.deload_pending = false;
        if !pressured {
            return false;
        }
        let slots_done = slots_requested == 0 || slots_evicted >= slots_requested;
        let buffers_done = buffers_requested == 0 || buffers_evicted >= buffers_requested;
        rec.deloaded = slots_done && buffers_done;
        rec.deloaded
    }
}

static MANAGER: OnceLock<Mutex<ZoneManager>> = OnceLock::new();

fn manager() -> &'static Mutex<ZoneManager> {
    MANAGER.get_or_init(|| Mutex::new(ZoneManager::new()))
}

#[inline]
pub(crate) fn needs_camera_sample(frame: u64) -> bool {
    on() && OBSERVED_FRAME.load(Ordering::Relaxed) != frame
}

/// Called once per frame on the first 4+ MRT depth-enabled G-buffer draw to
/// extract the live world camera position from the pass constant buffer.
pub(crate) fn observe_gbuffer_cbv(frame: u64, address: u64, size: u32) -> bool {
    if !on() || size < 64 {
        return false;
    }
    let len = (size as usize).min(512) & !63;
    if len < 64 {
        return false;
    }
    let mut buf = [0u8; 512];
    if !crate::host::read_into(address as *const u8, &mut buf[..len]) {
        return false;
    }
    let Some(pos) = extract_camera_pos(&buf[..len]) else {
        return false;
    };
    if OBSERVED_FRAME.swap(frame, Ordering::Relaxed) == frame {
        return true;
    }
    let now_ms = crate::host::now_ms();
    let started_sub = crate::host::submissions().0;
    let cell = zone_meters();

    let (changed, newly_predicted, promote_pipes, promote_slots) = {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let (changed, newly_predicted) = mgr.update_camera(pos, now_ms, frame, started_sub, cell);
        let mut pipes = Vec::new();
        let mut slots = Vec::new();
        // Preload assets for newly predicted upcoming zones, plus the zone just entered!
        let mut preload_targets = newly_predicted.clone();
        if changed && let Some(cur) = mgr.current && !preload_targets.contains(&cur) {
            preload_targets.push(cur);
        }
        for z in &preload_targets {
            if let Some(rec) = mgr.zones.get_mut(z) {
                rec.deload_pending = false;
                rec.deloaded = false;
                pipes.extend(rec.pipelines.iter().cloned());
                slots.extend(rec.slots.iter().copied());
            }
        }
        slots.sort_unstable();
        slots.dedup();
        (changed, newly_predicted, pipes, slots)
    };

    if changed {
        STATS[0].fetch_add(1, Ordering::Relaxed);
    }
    if !newly_predicted.is_empty() {
        STATS[1].fetch_add(newly_predicted.len() as u64, Ordering::Relaxed);
    }
    if !promote_pipes.is_empty() {
        let n = crate::pipeline::make::promote_zone_keys(&promote_pipes);
        STATS[2].fetch_add(n as u64, Ordering::Relaxed);
    }
    if !promote_slots.is_empty() {
        let mut promoted = 0usize;
        crate::descriptor::with_all_view_heaps(|heap, host_heap| {
            let indices: Vec<_> = promote_slots.iter().filter(|s| s.heap == host_heap.id()
                && heap.handle(s.index).is_some_and(|h| host_heap.slot_still_at(h, s.key)))
                .map(|s| s.index).collect();
            promoted += host_heap.promote_zone_slots(heap, &indices, frame);
        });
        STATS[3].fetch_add(promoted as u64, Ordering::Relaxed);
    }
    true
}

/// Associates a bound pipeline, texture slot, or streaming buffer span with the
/// currently active map zone (non-blocking `try_lock` so recording threads
/// never contend).
pub(crate) fn note_active_pipeline(pipeline: crate::object::This) {
    if !on() {
        return;
    }
    let Ok(mut mgr) = manager().try_lock() else {
        return;
    };
    let Some(cur) = mgr.current else {
        return;
    };
    let (started, _) = crate::host::submissions();
    let frame = crate::frame::current();
    let rec = mgr.touch_zone(cur, frame, started);
    if rec.pipelines.len() < MAX_ZONE_PIPELINES {
        crate::pipeline::with_key(pipeline, |key| {
            if !key.is_empty() && !rec.pipelines.contains(key) {
                rec.pipelines.insert(key.to_owned());
            }
        });
    }
}

pub(crate) fn note_active_slot(host: &crate::descriptor::host::HostHeap, index: u32) {
    if !on() {
        return;
    }
    let Ok(mut mgr) = manager().try_lock() else {
        return;
    };
    let Some(cur) = mgr.current else {
        return;
    };
    let (started, _) = crate::host::submissions();
    let frame = crate::frame::current();
    let rec = mgr.touch_zone(cur, frame, started);
    if rec.slots.len() < MAX_ZONE_SLOTS {
        if let key @ 1.. = host.made_key(index) {
            rec.slots.insert(ZoneSlot { heap: host.id(), index, key });
        }
    }
}

pub(crate) fn note_active_buffer(start: u64, len: u64) {
    if !on() || len < (256 << 10) {
        return;
    }
    let Ok(mut mgr) = manager().try_lock() else {
        return;
    };
    let Some(cur) = mgr.current else {
        return;
    };
    let (started, _) = crate::host::submissions();
    let frame = crate::frame::current();
    let rec = mgr.touch_zone(cur, frame, started);
    let end = start.saturating_add(len);
    if rec.buffers.len() < MAX_ZONE_BUFFERS && !rec.buffers.iter().any(|&(s, e)| s == start && e == end) {
        rec.buffers.push((start, end));
    }
}

/// Runs once per presented frame: deloads left-behind zones behind completed
/// GPU fences and logs concise zone streaming telemetry every 5 seconds.
pub(crate) fn tick_present(frame: u64) {
    if !on() {
        return;
    }
    let (_, finished) = crate::host::submissions();
    let pressured = crate::residency::pressured()
        || (crate::residency::tight_host_ram() && crate::residency::headroom().is_some_and(|h| h < 4 << 30));
    let keep_radius = if pressured { 2 } else { 3 };

    let (deloaded, log_snapshot) = {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let deloaded = mgr.collect_deloadable(finished, keep_radius);
        let now_ms = crate::host::now_ms();
        let snap = if mgr.current.is_some() && now_ms >= mgr.last_log_ms + 5000 {
            mgr.last_log_ms = now_ms;
            Some((mgr.current, mgr.vel, mgr.predicted.clone(), mgr.zones.len()))
        } else {
            None
        };
        (deloaded, snap)
    };

    for (coord, mut slots, mut spans) in deloaded {
        let slots_requested = slots.len();
        let buffers_requested = spans.len();
        let mut evicted_slots = 0usize;
        let mut evicted_buffers = 0usize;
        if pressured && slots_requested != 0 {
            slots.sort_unstable();
            slots.dedup();
            crate::descriptor::with_all_view_heaps(|heap, host_heap| {
                evicted_slots += host_heap.deload_zone_slots(heap, &slots, frame);
            });
            STATS[5].fetch_add(evicted_slots as u64, Ordering::Relaxed);
        }
        if pressured && buffers_requested != 0 {
            spans.sort_unstable();
            let (buffers, bytes) = crate::shadow::deload_zone_buffers(&spans, 64);
            evicted_buffers = buffers;
            STATS[6].fetch_add(buffers as u64, Ordering::Relaxed);
            STATS[7].fetch_add(bytes, Ordering::Relaxed);
        }
        let completed = {
            let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
            mgr.finish_deload(
                coord,
                pressured,
                slots_requested,
                evicted_slots,
                buffers_requested,
                evicted_buffers,
            )
        };
        if completed {
            STATS[4].fetch_add(1, Ordering::Relaxed);
        }
    }

    if let Some((Some(cur), vel, pred, tracked)) = log_snapshot {
        let speed = (vel[0] * vel[0] + vel[1] * vel[1]).sqrt();
        let stats = STATS.each_ref().map(|a| a.load(Ordering::Relaxed));
        tracing::info!(
            zone_x = cur.0,
            zone_y = cur.1,
            speed_mps = format_args!("{speed:.1}"),
            predicted = ?pred,
            tracked_zones = tracked,
            transitions = stats[0],
            promoted_pipelines = stats[2],
            promoted_slots = stats[3],
            deloaded_zones = stats[4],
            deloaded_slots = stats[5],
            deloaded_buffers = stats[6],
            deloaded_buffer_mb = stats[7] >> 20,
            "zones: predictive open-world streaming status"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_camera_pos_from_row_and_column_major_inverse_view() {
        let mut row_major = [0u8; 128];
        let rm_floats: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, -1.0, 0.0, 0.0,
            -1240.5, 3480.25, 42.0, 1.0,
        ];
        for (i, f) in rm_floats.iter().enumerate() {
            row_major[64 + i * 4..64 + (i + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        assert_eq!(extract_camera_pos(&row_major), Some([-1240.5, 3480.25, 42.0]));

        let mut col_major = [0u8; 64];
        let cm_floats: [f32; 16] = [
            0.0, 1.0, 0.0, 512.0,
            -1.0, 0.0, 0.0, -768.0,
            0.0, 0.0, 1.0, 18.5,
            0.0, 0.0, 0.0, 1.0,
        ];
        for (i, f) in cm_floats.iter().enumerate() {
            col_major[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        assert_eq!(extract_camera_pos(&col_major), Some([512.0, -768.0, 18.5]));

        // Arbitrary non-orthonormal constants never false-match.
        let garbage = [0x3fu8; 64];
        assert_eq!(extract_camera_pos(&garbage), None);
    }

    #[test]
    fn predicts_upcoming_driving_zones_and_deloads_only_after_fence() {
        let mut mgr = ZoneManager::new();
        let (_, _) = mgr.update_camera([10.0, 10.0, 5.0], 1000, 1, 10, 128.0);
        assert_eq!(mgr.current, Some(ZoneCoord(0, 0)));
        mgr.zones.get_mut(&ZoneCoord(0, 0)).unwrap().slots.insert(ZoneSlot { heap: 9, index: 42, key: 1 });
        mgr.zones.get_mut(&ZoneCoord(0, 0)).unwrap().buffers.push((0x1000_0000, 0x1010_0000));

        // Drive east at 40 m/s (144 km/h) across 5 zones (`0 -> 5` = 640m).
        for step in 1..=16u64 {
            let x = 10.0 + (step as f32) * 40.0;
            let _ = mgr.update_camera([x, 10.0, 5.0], 1000 + step * 1000, 1 + step, 10 + step, 128.0);
        }
        assert_eq!(mgr.current, Some(ZoneCoord(5, 0)));
        // Velocity points east -> predicted zones lie ahead (`x > 5`).
        assert!(mgr.predicted.iter().any(|z| z.0 > 5 && z.1 == 0), "predicted={:?}", mgr.predicted);

        // Before submission 10 finishes on the GPU fence, Zone(0, 0) MUST NOT deload!
        assert!(mgr.collect_deloadable(9, 3).is_empty());

        // Once submission 12 finishes, Zone(0, 0) (last seen at step 2 = sub 12) is 5 cells behind (> keep_radius 3) and can be staged.
        assert!(mgr.collect_deloadable(11, 3).is_empty());
        let staged = mgr.collect_deloadable(12, 3);
        assert!(staged.iter().any(|(z, slots, bufs)| *z == ZoneCoord(0, 0) && slots == &[ZoneSlot { heap: 9, index: 42, key: 1 }] && bufs.len() == 1));
        // A staged candidate is not retired twice in one tick.
        assert!(mgr.collect_deloadable(12, 3).is_empty());

        // No memory pressure: nothing was evicted, so the candidate stays retryable.
        assert!(!mgr.finish_deload(ZoneCoord(0, 0), false, 1, 0, 1, 0));
        assert!(!mgr.zones[&ZoneCoord(0, 0)].deloaded);
        assert!(mgr.collect_deloadable(12, 3).iter().any(|(z, _, _)| *z == ZoneCoord(0, 0)));

        // Under pressure, a complete eviction closes the zone.
        assert!(mgr.finish_deload(ZoneCoord(0, 0), true, 1, 1, 1, 1));
        assert!(mgr.zones[&ZoneCoord(0, 0)].deloaded);
        assert!(!mgr.collect_deloadable(12, 3).iter().any(|(z, _, _)| *z == ZoneCoord(0, 0)));

        // A sudden >150 m/s camera cut resets velocity instead of predicting wild zones.
        let _ = mgr.update_camera([8000.0, 8000.0, 5.0], 18_000, 20, 30, 128.0);
        assert_eq!(mgr.vel, [0.0, 0.0]);
    }
}
