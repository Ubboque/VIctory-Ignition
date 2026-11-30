//! Integrated generated scene: predictive transfers -> registry geometry ->
//! native shader pipeline -> draw/pixel verification -> Present -> reclamation.
//! This is a renderer workload, not title shader translation or a game launch.

use crate::scene_textures::{SHAPE, TextureAssets};
use std::fmt::Write as _;
use std::{collections::HashSet, time::Instant};
use victory_reborn_core::{FenceSerial, FrameId, QueueId, Range64, ResourceClass, ResourceId};
use victory_reborn_core::{config::Preset, hw::HardwareProfile};
use victory_reborn_d3d12::scene::TexturedDraw;
use victory_reborn_d3d12::scene::{SceneRenderer, VERTEX_STRIDE};
use victory_reborn_d3d12::transfer::{MAX_ITEMS, SLOTS, TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device,
};
use victory_reborn_gpu::{ResidencyBudget, StreamAction, StreamClass, StreamPlanner, StreamPolicy};
use victory_reborn_memory::{
    BackingProvider, MemoryError, PressureController, ResourceHandle, UnifiedRegistry,
};
use victory_reborn_runtime::autotune::plan_for_preset;
use victory_reborn_runtime::{FrameLoop, FrameLoopInput, GateStatus, PresentTiming, SubmitItem};

pub(crate) const SHADER: &str = r#"
struct Input { float2 position : POSITION; float4 color : COLOR; };
struct Varying { float4 position : SV_Position; float4 color : COLOR; };
Varying vs_main(Input v) { Varying o; o.position = float4(v.position, 0, 1); o.color = v.color; return o; }
float4 ps_main(Varying v) : SV_Target { return v.color; }
"#;
const ZONES: usize = 16;
const ZONE_FRAMES: u64 = 24;
pub(crate) const GEOMETRY_BASE: u64 = 50_000;
pub(crate) const TEXTURE_BASE: u64 = 60_000;

/// Per-frame phase walls. These are probe timing, not game frame pacing.
#[derive(Clone, Copy, Default)]
struct PhaseTimings {
    poll_ms: f64,
    observe_ms: f64,
    budget_ms: f64,
    plan_ms: f64,
    withdraw_ms: f64,
    reclaim_ms: f64,
    geometry_ms: f64,
    payload_ms: f64,
    texture_ms: f64,
    texture_query_ms: f64,
    texture_query_calls: u32,
    capacity_wait_ms: f64,
    submit_ms: f64,
    required_wait_ms: f64,
    touch_ms: f64,
    dedup_ms: f64,
    frame_open_ms: f64,
    ledger_ms: f64,
    log_print_ms: f64,
    log_ms: f64,
}

fn ms_since(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// Accumulated per-frame walls for capped/uncapped comparison. Averages are
/// diagnostic probe timing, not gameplay profiling.
#[derive(Default)]
struct FrameTotals {
    frames: u64,
    cpu_prepare_ms: f64,
    copy_wait_ms: f64,
    cpu_record_submit_ms: f64,
    gpu_execute_ms: f64,
    present_ms: f64,
    readback_ms: f64,
    post_ms: f64,
    ledger_log_ms: f64,
    other_ms: f64,
    wall_ms: f64,
}

/// Render-thread logging must not perform synchronous stdout I/O: a redirected
/// console write can block for hundreds of milliseconds and masquerade as a
/// streaming/GPU frame spike in the measurements.
#[derive(Default)]
struct ProbeLog {
    text: String,
    lines: u64,
    bytes: u64,
}

impl ProbeLog {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            text: String::with_capacity(capacity),
            lines: 0,
            bytes: 0,
        }
    }

    fn line(&mut self, args: std::fmt::Arguments<'_>) {
        let before = self.text.len();
        let _ = self.text.write_fmt(args);
        self.text.push('\n');
        self.lines += 1;
        self.bytes += (self.text.len() - before) as u64;
    }

    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if out.write_all(self.text.as_bytes()).is_ok() {
            let _ = out.flush();
        }
        self.text.clear();
    }
}

impl Drop for ProbeLog {
    fn drop(&mut self) {
        self.flush();
    }
}

fn color(zone: usize) -> [u8; 4] {
    match (zone / 2) % 8 {
        0 => [51, 102, 204, 255],
        1 => [204, 51, 102, 255],
        2 => [102, 204, 51, 255],
        3 => [204, 153, 51, 255],
        4 => [51, 204, 204, 255],
        5 => [153, 51, 204, 255],
        6 => [204, 102, 51, 255],
        _ => [102, 153, 204, 255],
    }
}

fn geometry(grid: u32, zone: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(grid as usize * grid as usize * 6 * VERTEX_STRIDE as usize);
    let c = color(zone).map(|v| f32::from(v) / 255.0);
    for y in 0..grid {
        for x in 0..grid {
            let lo = [
                -0.9 + 1.8 * x as f32 / grid as f32,
                -0.9 + 1.8 * y as f32 / grid as f32,
            ];
            let hi = [
                -0.9 + 1.8 * (x + 1) as f32 / grid as f32,
                -0.9 + 1.8 * (y + 1) as f32 / grid as f32,
            ];
            for [px, py] in [lo, [hi[0], lo[1]], hi, lo, hi, [lo[0], hi[1]]] {
                for value in [px, py, c[0], c[1], c[2], c[3]] {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    bytes
}

fn argument(args: &[String], name: &str, default: u64, min: u64, max: u64) -> Result<u64, String> {
    let Some(at) = args.iter().position(|arg| arg == name) else {
        return Ok(default);
    };
    let value = args
        .get(at + 1)
        .ok_or_else(|| format!("missing {name} value"))?
        .parse::<u64>()
        .map_err(|_| format!("invalid {name}"))?;
    if !(min..=max).contains(&value) {
        return Err(format!("{name} must be {min}..={max}"));
    }
    Ok(value)
}

pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let frames = argument(args, "--frames", 480, 1, 18_000)?;
    let grid = argument(args, "--grid", 128, 8, 256)? as u32;
    let vertices = grid * grid * 6;
    let bytes = u64::from(vertices) * u64::from(VERTEX_STRIDE);
    let textured = args.iter().any(|arg| arg == "--render-textured-scene");
    let uncapped = args.iter().any(|arg| arg == "--uncapped");
    let no_present = args.iter().any(|arg| arg == "--no-present");
    let present_sync = if uncapped { 0 } else { 1 };
    let presentation = if no_present { "disabled" } else { "enabled" };
    let texture_bytes = if textured {
        SHAPE.logical_bytes().expect("valid texture")
    } else {
        0
    };
    let max_resident = (bytes + texture_bytes) * 8;
    println!("scene_scope=generated-integrated-mesh class=contract");
    println!(
        "scene_frames={frames} grid={grid} zones={ZONES} bytes_per_zone={bytes} resident_cap_bytes={max_resident} present_sync={present_sync} uncapped={uncapped} presentation={presentation} class=policy-input"
    );
    println!("scene_shader_source=native-hlsl-not-xbox-translation class=contract");
    println!("streamline_fsr_attached=false gameplay_fps_claim=false class=contract");
    println!(
        "device_wide_gpu_idle_ms=unavailable displayed_fps=unavailable gate=unavailable class=unavailable"
    );
    let device = detect_device()?;
    for line in device.info.report_lines() {
        println!("scene_{line}");
    }
    let initial = device.query_video_memory()?;
    for line in initial.report_lines() {
        println!("scene_before_{line}");
    }
    let window = create_probe_window(512, 512)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, 512, 512, 2)?;
    let mut renderer = if textured {
        SceneRenderer::new_streamed(&device.device, queue, &swap, crate::scene_textures::SHADER)?
    } else {
        SceneRenderer::new(&device.device, queue, &swap, bytes, SHADER)?
    };
    renderer.set_present_sync(present_sync)?;
    renderer.set_present_enabled(!no_present);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = if textured {
        Some(TransferQueue::new(&device.device, bytes * 2 + (1 << 20))?)
    } else {
        None
    };
    let mut textures = if textured {
        Some(TextureAssets::new(&registry, ZONES)?)
    } else {
        None
    };
    println!(
        "scene_textures_enabled={textured} physical_sparse_mip_residency=false class=contract"
    );
    let mut handles: Vec<ResourceHandle> = (0..ZONES)
        .map(|zone| {
            registry.declare_with_id(
                ResourceId::new(GEOMETRY_BASE + zone as u64),
                Range64::new(0, bytes),
                ResourceClass::Buffer,
            )
        })
        .collect::<Result<_, _>>()?;
    let mut planner = StreamPlanner::new(StreamPolicy {
        max_history: ZONES,
        lookahead_frames: 3,
        max_predicted_bytes: bytes * 2,
        idle_frames: 120,
    })?;
    let mut pressure = PressureController::default();
    let profile = HardwareProfile::primary_target();
    let mut plan = plan_for_preset(&profile, Preset::Performance, false);
    plan.frame_multiplier = 1;
    let mut runtime = FrameLoop::new(&profile, plan, 256)?;
    let mut uploads = 0u64;
    let mut prefetches = 0u64;
    let mut reclaimed = 0u64;
    let mut stale_rejected = 0u64;
    let mut dedup_rejected = 0u64;
    let mut alias_bindings = 0u64;
    let mut aliases_withdrawn = 0u64;
    let mut peak_committed = 0;
    let mut draws_with_unretired_copy = 0u64;
    let mut refinement_requests_deferred = 0u64;
    let mut refinement_requests_submitted = 0u64;
    let mut refinement_fallback_waits = 0u64;
    let mut spikes_50ms = 0u64;
    let mut slow_prep_events = 0u64;
    let mut totals = FrameTotals::default();
    // FrameStats rejects non-finite input. The first previous-frame duration
    // is absent, not a nominal-cap estimate disguised as a measurement.
    let mut last_ms = f64::NAN;
    println!(
        "scene_native_timing=previous-measured-wall first-sample=unavailable-excluded class=contract"
    );
    let mut probe = ProbeLog::with_capacity(4 << 20);
    macro_rules! probe_line {
        ($($arg:tt)*) => {
            probe.line(format_args!($($arg)*))
        };
    }
    let started = Instant::now();
    for frame in 1..=frames {
        let frame_started = Instant::now();
        let mut phase = PhaseTimings::default();
        let id = FrameId::new(frame);
        let t = Instant::now();
        if let Some(transfers) = &mut transfers {
            transfers.poll(&registry)?;
        }
        phase.poll_ms = ms_since(t);
        let t = Instant::now();
        let zone = ((frame - 1) / ZONE_FRAMES) as usize % ZONES;
        let next_zone = (zone + 1) % ZONES;
        registry.observe_frame(id, &pressure);
        if (frame - 1) % ZONE_FRAMES >= ZONE_FRAMES - 3 {
            planner.observe(handles[next_zone], bytes, StreamClass::Geometry, id);
        }
        phase.observe_ms = ms_since(t);
        let t = Instant::now();
        let memory = device.query_video_memory()?;
        let budget = ResidencyBudget {
            dxgi_local_budget: memory.dedicated.budget,
            fg_reserve: 256 << 20,
            upscale_reserve: 128 << 20,
            render_target_reserve: 64 << 20,
            transient_reserve: 64 << 20,
        };
        phase.budget_ms = ms_since(t);
        let t = Instant::now();
        let decisions = planner
            .plan(id, budget, memory.dedicated.current_usage)
            .map_err(|e| format!("stream budget: {e:?}"))?;
        let deload_zones: HashSet<usize> = decisions
            .iter()
            .filter(|d| d.action == StreamAction::DeloadCandidate)
            .filter_map(|d| {
                d.handle
                    .id
                    .get()
                    .checked_sub(GEOMETRY_BASE)
                    .and_then(|index| usize::try_from(index).ok())
            })
            .filter(|index| *index < ZONES)
            .collect();
        phase.plan_ms = ms_since(t);
        let t = Instant::now();
        // Zone pairs reference the same immutable asset by identity. Sharing
        // these views does not assert content equality between separate heaps.
        for (index, handle) in handles.iter().enumerate() {
            if deload_zones.contains(&index) && registry.record(*handle)?.backing_owner.is_some() {
                registry.withdraw_view(*handle)?;
                aliases_withdrawn += 1;
            }
        }
        if let Some(assets) = &mut textures {
            for (index, handle) in assets.handles.iter().enumerate() {
                if deload_zones.contains(&index)
                    && registry.record(*handle)?.backing_owner.is_some()
                {
                    registry.withdraw_view(*handle)?;
                    assets.withdrawals += 1;
                }
            }
        }
        phase.withdraw_ms = ms_since(t);
        let t = Instant::now();
        let reclaimed_before = reclaimed;
        for claim in registry.claim_reclaim(&pressure, ZONES * 2) {
            let id = claim.handle.id.get();
            let (is_texture, index) = if id >= TEXTURE_BASE {
                (true, id - TEXTURE_BASE)
            } else if id >= GEOMETRY_BASE {
                (false, id - GEOMETRY_BASE)
            } else {
                continue;
            };
            let index = index as usize;
            if index >= ZONES || !deload_zones.contains(&index) {
                continue;
            }
            let old = claim.handle;
            reclaimed += registry.finalize_reclaim(claim)?;
            if registry.record(old).is_err() {
                stale_rejected += 1;
            }
            let next = if is_texture {
                &mut textures.as_mut().expect("texture handles").handles[index]
            } else {
                &mut handles[index]
            };
            next.generation = old.generation.next();
            registry.record(*next)?;
        }
        let reclaimed_this_frame = reclaimed.saturating_sub(reclaimed_before);
        phase.reclaim_ms = ms_since(t);
        let mut requested = vec![(zone, false)];
        for decision in decisions {
            if matches!(decision.action, StreamAction::Prefetch { .. }) {
                let Some(index) = decision
                    .handle
                    .id
                    .get()
                    .checked_sub(GEOMETRY_BASE)
                    .and_then(|index| usize::try_from(index).ok())
                else {
                    continue;
                };
                if index < ZONES && index != zone && decision.handle == handles[index] {
                    requested.push((index, true));
                }
            }
        }
        let mut texture_requests = requested.clone();
        // Refine the next independent asset while the current zone renders.
        // A pair mate is deliberately excluded: it will share the current
        // owner once that chain is complete instead of committing a duplicate.
        if textured
            && next_zone / 2 != zone / 2
            && !texture_requests
                .iter()
                .any(|(index, _)| *index == next_zone)
        {
            texture_requests.push((next_zone, true));
        }
        let mut transfer_requests = Vec::new();
        let mut queued_geometry = Vec::new();
        let mut queued_admission = 0u64;
        let t = Instant::now();
        for (index, predicted) in requested {
            let handle = handles[index];
            let current = registry.record(handle)?;
            if current.backing.is_some() && (current.backing_owner.is_some() || current.uploads > 0)
            {
                continue;
            }
            let canonical = handles
                .iter()
                .copied()
                .enumerate()
                .find_map(|(other, candidate)| {
                    if other / 2 != index / 2 || candidate == handle {
                        return None;
                    }
                    let record = registry.record(candidate).ok()?;
                    (record.backing.is_some()
                        && record.backing_owner.is_none()
                        && !record.transfer_claimed
                        && record.uploads > 0)
                        .then_some(candidate)
                });
            if let Some(canonical) = canonical {
                registry.publish_view(handle, canonical, 0, id)?;
                alias_bindings += 1;
                probe_line!(
                    "scene_asset_view_frame={frame} zone={index} canonical={} bytes={bytes} class=measured source=explicit-immutable-asset-view-not-content-dedup",
                    canonical.id.get()
                );
                continue;
            }
            if registry.ledger(0).committed + queued_admission + bytes > max_resident {
                if predicted {
                    continue;
                }
                return Err(
                    "resident geometry cap reached with no safely reclaimable backing".into(),
                );
            }
            if budget
                .available_for_streaming(memory.dedicated.current_usage)
                .saturating_sub(queued_admission)
                < bytes
            {
                if predicted {
                    continue;
                }
                return Err(
                    "DXGI budget cannot admit required geometry after mandatory reserves".into(),
                );
            }
            if predicted {
                planner.claim(handle.id)?;
            }
            let payload_started = Instant::now();
            let payload = geometry(grid, index);
            phase.payload_ms += ms_since(payload_started);
            if transfers.is_some() {
                queued_admission += bytes;
                transfer_requests.push(TransferRequest {
                    handle,
                    frame: id,
                    mip: None,
                    bytes: payload,
                });
                queued_geometry.push((index, predicted));
            } else {
                renderer.upload(&registry, handle, id, &payload)?;
                uploads += 1;
            }
            if predicted {
                planner.release(handle.id)?;
                if transfers.is_none() {
                    prefetches += 1;
                }
            }
            if transfers.is_none() {
                probe_line!(
                    "scene_upload_frame={frame} zone={index} predicted={predicted} verified_bytes={bytes} class=measured source=real-upload-readback-comparison"
                );
            }
        }
        phase.geometry_ms = ms_since(t);
        let texture_started = Instant::now();
        if let Some(assets) = &mut textures {
            for (index, _) in texture_requests {
                if index == zone
                    && registry
                        .texture_mips(assets.handles[index])
                        .is_ok_and(|mips| mips != 0)
                {
                    // Refinement is not needed by this frame's draw. It is
                    // submitted after Present so no whole-resource graphics
                    // barrier can overlap the copy queue's subresource write.
                    continue;
                }
                let query_started = Instant::now();
                let current_memory = device.query_video_memory()?;
                phase.texture_query_ms += ms_since(query_started);
                phase.texture_query_calls += 1;
                if let Some(request) = assets.prepare(
                    &registry,
                    transfers.as_ref().expect("textured transfers"),
                    index,
                    id,
                    max_resident.saturating_sub(queued_admission),
                    budget
                        .available_for_streaming(current_memory.dedicated.current_usage)
                        .saturating_sub(queued_admission),
                )? && !transfer_requests.iter().any(|r| r.handle == request.handle)
                {
                    if registry.record(request.handle)?.backing.is_none() {
                        queued_admission += texture_bytes;
                    }
                    transfer_requests.push(request);
                }
            }
        }
        phase.texture_ms = ms_since(texture_started);
        if let Some(transfers) = &mut transfers {
            if !transfer_requests.is_empty() {
                let geometry = registry.record(handles[zone])?;
                let mut mandatory = geometry.backing.is_none()
                    || (geometry.backing_owner.is_none() && geometry.uploads == 0);
                if let Some(assets) = &textures {
                    mandatory |= registry
                        .texture_mips(assets.handles[zone])
                        .map_or(true, |mips| mips == 0);
                }
                if mandatory {
                    let wait_started = Instant::now();
                    transfers.wait_for_capacity(&registry)?;
                    phase.capacity_wait_ms += ms_since(wait_started);
                }
                let submit_started = Instant::now();
                let submission = transfers.try_submit(&registry, transfer_requests)?;
                phase.submit_ms += ms_since(submit_started);
                match submission {
                    Some(serial) => {
                        for (index, predicted) in queued_geometry {
                            uploads += 1;
                            prefetches += u64::from(predicted);
                            probe_line!(
                                "scene_copy_upload_submitted_frame={frame} zone={index} predicted={predicted} copy_serial={serial} class=measured source=copy-queue-submission-not-yet-published"
                            );
                        }
                    }
                    None if mandatory => {
                        return Err("required geometry/texture copy batch was not admitted".into());
                    }
                    None => {}
                }
            }
            // Required first use completes before bindings and presentation.
            // A completed refinement is already visible through its verified
            // mip suffix; speculative work for other owners remains queued.
            let geometry = handles[zone];
            let geometry_owner = registry
                .record(geometry)?
                .backing_owner
                .and_then(|owner| handles.iter().copied().find(|h| h.id == owner))
                .unwrap_or(geometry);
            if transfers.pending(geometry_owner) {
                let wait_started = Instant::now();
                transfers.wait_for_resource(&registry, geometry_owner)?;
                phase.required_wait_ms += ms_since(wait_started);
            }
            if let Some(assets) = &textures {
                let texture = assets.handles[zone];
                let initialized = registry.texture_mips(texture).unwrap_or(0);
                let owner = registry
                    .record(texture)?
                    .backing_owner
                    .and_then(|owner| assets.handles.iter().copied().find(|h| h.id == owner))
                    .unwrap_or(texture);
                if transfers.pending(owner) {
                    if initialized != 0 {
                        refinement_fallback_waits += 1;
                    }
                    let wait_started = Instant::now();
                    transfers.wait_for_resource(&registry, owner)?;
                    phase.required_wait_ms += ms_since(wait_started);
                }
            }
        }
        let t = Instant::now();
        if let Some(assets) = &textures {
            let texture = assets.handles[zone];
            registry.touch(texture, id, registry.record(texture)?.authority)?;
        }
        planner.observe(handles[zone], bytes, StreamClass::Geometry, id);
        registry.touch(handles[zone], id, registry.record(handles[zone])?.authority)?;
        phase.touch_ms = ms_since(t);
        // Explicitly exercise fail-closed hardware deduplication. The provider
        // has no external equality proof, even for known identical CPU assets.
        let t = Instant::now();
        let duplicate = (zone + ZONES - 2) % ZONES;
        if frame % ZONE_FRAMES == 0
            && registry.record(handles[duplicate])?.backing.is_some()
            && registry.record(handles[duplicate])?.backing_owner.is_none()
            && registry.record(handles[zone])?.backing_owner.is_none()
        {
            match registry.share_identical_backing(handles[duplicate], handles[zone], id) {
                Err(reason @ (MemoryError::ContentMismatch | MemoryError::BusyReferences)) => {
                    dedup_rejected += 1;
                    probe_line!(
                        "scene_dedup_attempt_rejected_frame={frame} reason={reason} class=measured source=registry-sharing-proof-and-lifetime-guards"
                    );
                }
                other => {
                    return Err(format!("unexpected hardware equality result: {other:?}").into());
                }
            }
        }
        phase.dedup_ms = ms_since(t);
        let t = Instant::now();
        let serial = renderer.next_serial();
        let copy_in_flight_at_draw = transfers.as_ref().map(|t| t.in_flight()).unwrap_or(0);
        if copy_in_flight_at_draw > 0 {
            draws_with_unretired_copy += 1;
        }
        let mut items = vec![SubmitItem {
            resource: handles[zone].id,
            queue: QueueId::GRAPHICS,
            bytes,
        }];
        if let Some(assets) = &textures {
            items.push(SubmitItem {
                resource: assets.handles[zone].id,
                queue: QueueId::GRAPHICS,
                bytes: texture_bytes,
            });
        }
        let outcome = runtime.run_native_frame(FrameLoopInput {
            frame: id,
            fence_queue: QueueId::GRAPHICS,
            fence_serial: FenceSerial::new(serial),
            items,
            native_ms: last_ms,
            present_timing: PresentTiming::default(),
        })?;
        phase.frame_open_ms = ms_since(t);
        let draw_started = Instant::now();
        let prep_ms = draw_started.duration_since(frame_started).as_secs_f64() * 1000.0;
        let observed = if let Some(assets) = &textures {
            renderer.draw_textured(
                &registry,
                &swap,
                TexturedDraw {
                    geometry: handles[zone],
                    texture: assets.handles[zone],
                    first_mip: assets.first_mip(&registry, zone)?,
                    vertices,
                    expected_pixel: assets.expected_pixel(&registry, zone, color(zone))?,
                },
            )?
        } else {
            renderer.draw(&registry, handles[zone], &swap, vertices, color(zone))?
        };
        if observed != serial {
            return Err("renderer/runtime fence identity mismatch".into());
        }
        let draw_ms = draw_started.elapsed().as_secs_f64() * 1000.0;
        let draw_timings = renderer.last_draw_timings();
        let post_started = Instant::now();
        runtime.settle_head(outcome.batch.fence)?;
        assert!(matches!(
            runtime.evaluate_gate(None),
            GateStatus::Unavailable
        ));
        // Refinement is issued only after Present and the graphics fence, so a
        // whole-resource draw barrier cannot overlap the copy queue's write.
        // The next frame observes it nonblocking; an unfinished transfer is a
        // retained fallback wait, not a silent read of unverified content.
        let refinement = if let (Some(assets), Some(transfers)) = (&mut textures, &transfers) {
            let initialized = registry.texture_mips(assets.handles[zone]).unwrap_or(0);
            if initialized != 0 && initialized != SHAPE.all_mips() {
                assets.prepare(
                    &registry,
                    transfers,
                    zone,
                    id,
                    max_resident,
                    budget.available_for_streaming(memory.dedicated.current_usage),
                )?
            } else {
                None
            }
        } else {
            None
        };
        if let Some(request) = refinement {
            refinement_requests_deferred += 1;
            if let Some(transfers) = &mut transfers
                && transfers.try_submit(&registry, vec![request])?.is_some()
            {
                refinement_requests_submitted += 1;
            }
        }
        let post_ms = post_started.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let ledger = registry.ledger(0);
        phase.ledger_ms = ms_since(t);
        peak_committed = peak_committed.max(ledger.committed);
        pressure.update(ledger.committed, max_resident);
        let t = Instant::now();
        if frame.is_multiple_of(120) || frame == frames {
            let measured_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
            let print_started = Instant::now();
            // Reuse the frame-start budget sample: a second driver query here
            // can block and is not an independent observation of the frame.
            probe_line!(
                "scene_frame={frame} committed={} authoritative={} reclaimed_total={reclaimed} dxgi_local={} dxgi_shared={} native_frame_wall_ms={measured_ms:.3} class=measured source=registry-dxgi-standalone-wall",
                ledger.committed,
                ledger.authoritative,
                memory.dedicated.current_usage,
                memory.shared.current_usage
            );
            probe_line!(
                "scene_frame={frame} heap_capacity_bytes={} class=derived source=provider-layout-sum",
                registry.with_backing(|p| p.stats().heap_capacity)?
            );
            phase.log_print_ms = ms_since(print_started);
        }
        phase.log_ms = ms_since(t);
        last_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        let prep_accounted = phase.poll_ms
            + phase.observe_ms
            + phase.budget_ms
            + phase.plan_ms
            + phase.withdraw_ms
            + phase.reclaim_ms
            + phase.geometry_ms
            + phase.texture_ms
            + phase.capacity_wait_ms
            + phase.submit_ms
            + phase.required_wait_ms
            + phase.touch_ms
            + phase.dedup_ms
            + phase.frame_open_ms;
        let other_prep_ms = (prep_ms - prep_accounted).max(0.0);
        let draw_accounted = draw_timings.bind_ms
            + draw_timings.record_ms
            + draw_timings.execute_ms
            + draw_timings.present_ms
            + draw_timings.readback_ms;
        let other_draw_ms = (draw_ms - draw_accounted).max(0.0);
        let other_total_ms =
            (last_ms - (prep_ms + draw_ms + post_ms + phase.ledger_ms + phase.log_ms)).max(0.0);
        totals.frames += 1;
        totals.cpu_prepare_ms += prep_ms;
        totals.copy_wait_ms += phase.capacity_wait_ms + phase.required_wait_ms;
        totals.cpu_record_submit_ms +=
            draw_timings.bind_ms + draw_timings.record_ms + draw_timings.submit_ms;
        totals.gpu_execute_ms += draw_timings.gpu_execute_ms;
        totals.present_ms += draw_timings.present_ms;
        totals.readback_ms += draw_timings.readback_ms;
        totals.post_ms += post_ms;
        totals.ledger_log_ms += phase.ledger_ms + phase.log_ms;
        totals.other_ms += other_prep_ms + other_draw_ms + other_total_ms;
        totals.wall_ms += last_ms;
        if last_ms >= 50.0 || prep_ms >= 25.0 {
            let kind = if last_ms >= 50.0 {
                spikes_50ms += 1;
                "wall"
            } else {
                slow_prep_events += 1;
                "prep"
            };
            let (
                copy_in_flight_now,
                copy_required_waits,
                copy_last_materialise_ns,
                copy_last_map_copy_ns,
                copy_last_record_ns,
                copy_last_execute_ns,
            ) = transfers
                .as_ref()
                .map(|queue| {
                    let stats = queue.stats();
                    (
                        queue.in_flight(),
                        stats.required_waits,
                        stats.last_materialise_ns,
                        stats.last_map_copy_ns,
                        stats.last_record_ns,
                        stats.last_execute_ns,
                    )
                })
                .unwrap_or((0, 0, 0, 0, 0, 0));
            let PhaseTimings {
                poll_ms,
                observe_ms,
                budget_ms,
                plan_ms,
                withdraw_ms,
                reclaim_ms,
                geometry_ms,
                payload_ms,
                texture_ms,
                texture_query_ms,
                texture_query_calls,
                capacity_wait_ms,
                submit_ms,
                required_wait_ms,
                touch_ms,
                dedup_ms,
                frame_open_ms,
                ledger_ms,
                log_print_ms,
                log_ms,
            } = phase;
            let bind_ms = draw_timings.bind_ms;
            let record_ms = draw_timings.record_ms;
            let draw_submit_ms = draw_timings.submit_ms;
            let draw_gpu_execute_ms = draw_timings.gpu_execute_ms;
            let execute_ms = draw_timings.execute_ms;
            let present_ms = draw_timings.present_ms;
            let readback_ms = draw_timings.readback_ms;
            probe_line!(
                "scene_frame_spike kind={kind} frame={frame} zone={zone} wall_ms={last_ms:.3} prep_ms={prep_ms:.3} draw_ms={draw_ms:.3} post_ms={post_ms:.3} ledger_ms={ledger_ms:.3} log_print_ms={log_print_ms:.3} log_ms={log_ms:.3} other_total_ms={other_total_ms:.3} poll_ms={poll_ms:.3} observe_ms={observe_ms:.3} budget_ms={budget_ms:.3} plan_ms={plan_ms:.3} withdraw_ms={withdraw_ms:.3} reclaim_ms={reclaim_ms:.3} geometry_ms={geometry_ms:.3} payload_ms={payload_ms:.3} texture_ms={texture_ms:.3} texture_query_ms={texture_query_ms:.3} texture_query_calls={texture_query_calls} capacity_wait_ms={capacity_wait_ms:.3} submit_ms={submit_ms:.3} required_wait_ms={required_wait_ms:.3} touch_ms={touch_ms:.3} dedup_ms={dedup_ms:.3} frame_open_ms={frame_open_ms:.3} other_prep_ms={other_prep_ms:.3} bind_ms={bind_ms:.3} record_ms={record_ms:.3} draw_submit_ms={draw_submit_ms:.3} draw_gpu_execute_ms={draw_gpu_execute_ms:.3} execute_ms={execute_ms:.3} present_ms={present_ms:.3} readback_ms={readback_ms:.3} other_draw_ms={other_draw_ms:.3} copy_in_flight_at_draw={copy_in_flight_at_draw} copy_in_flight_now={copy_in_flight_now} copy_required_waits_total={copy_required_waits} copy_materialise_ms={:.3} copy_map_copy_ms={:.3} copy_record_ms={:.3} copy_execute_ms={:.3} reclaimed_this_frame={reclaimed_this_frame} committed={} uncapped={uncapped} presentation={presentation} class=measured source=frame-phase-and-subphase-wall-breakdown",
                copy_last_materialise_ns as f64 / 1_000_000.0,
                copy_last_map_copy_ns as f64 / 1_000_000.0,
                copy_last_record_ns as f64 / 1_000_000.0,
                copy_last_execute_ns as f64 / 1_000_000.0,
                ledger.committed
            );
        }
    }
    let loop_seconds = started.elapsed().as_secs_f64();
    let flush_started = Instant::now();
    probe.flush();
    let probe_flush_ms = ms_since(flush_started);
    println!(
        "scene_probe_log lines={} bytes={} flush_ms={probe_flush_ms:.3} class=measured source=deferred-render-thread-diagnostic-stdout",
        probe.lines, probe.bytes
    );
    let n = totals.frames.max(1) as f64;
    let cpu_prepare_avg_ms = totals.cpu_prepare_ms / n;
    let copy_wait_avg_ms = totals.copy_wait_ms / n;
    let cpu_prepare_net_avg_ms = (totals.cpu_prepare_ms - totals.copy_wait_ms).max(0.0) / n;
    let cpu_record_submit_avg_ms = totals.cpu_record_submit_ms / n;
    let gpu_execute_avg_ms = totals.gpu_execute_ms / n;
    let present_avg_ms = totals.present_ms / n;
    let readback_avg_ms = totals.readback_ms / n;
    let post_avg_ms = totals.post_ms / n;
    let ledger_log_avg_ms = totals.ledger_log_ms / n;
    let other_avg_ms = totals.other_ms / n;
    let frame_wall_avg_ms = totals.wall_ms / n;
    let fps = if loop_seconds > 0.0 {
        totals.frames as f64 / loop_seconds
    } else {
        f64::NAN
    };
    println!(
        "scene_frame_breakdown frames={} loop_seconds={loop_seconds:.3} fps={fps:.3} present_sync={present_sync} uncapped={uncapped} presentation={presentation} cpu_prepare_avg_ms={cpu_prepare_avg_ms:.3} copy_wait_avg_ms={copy_wait_avg_ms:.3} cpu_prepare_net_avg_ms={cpu_prepare_net_avg_ms:.3} cpu_record_submit_avg_ms={cpu_record_submit_avg_ms:.3} gpu_execute_avg_ms={gpu_execute_avg_ms:.3} present_avg_ms={present_avg_ms:.3} readback_avg_ms={readback_avg_ms:.3} post_avg_ms={post_avg_ms:.3} ledger_log_avg_ms={ledger_log_avg_ms:.3} other_avg_ms={other_avg_ms:.3} frame_wall_avg_ms={frame_wall_avg_ms:.3} class=derived source=per-frame-phase-accumulation",
        totals.frames
    );
    if let Some(transfers) = &mut transfers {
        transfers.drain(&registry)?;
        let stats = transfers.stats();
        println!(
            "scene_copy_config slots={SLOTS} max_batch_items={MAX_ITEMS} slot_capacity_bytes={} staging_bytes={} graphics_completion_clears_copy=false class=derived source=bounded-transfer-queue-configuration",
            transfers.slot_capacity(),
            transfers.staging_bytes()
        );
        println!(
            "scene_copy_queue submitted_batches={} completed_batches={} submitted_items={} verified_items={} buffer_items_verified={} texture_items_verified={} bytes_submitted={} bytes_verified={} buffer_bytes_verified={} texture_bytes_verified={} peak_in_flight={} peak_queued_bytes={} batches_submitted_while_pending={} no_slot_backpressure={} capacity_waits={} required_waits={} required_wait_ms={:.3} max_required_wait_ms={:.3} capacity_wait_ms={:.3} max_capacity_wait_ms={:.3} class=measured source=copy-queue-lifecycle",
            stats.batches_submitted,
            stats.batches_completed,
            stats.items_submitted,
            stats.items_verified,
            stats.buffer_items_verified,
            stats.texture_items_verified,
            stats.bytes_submitted,
            stats.bytes_verified,
            stats.buffer_bytes_verified,
            stats.texture_bytes_verified,
            stats.peak_in_flight,
            stats.peak_queued_bytes,
            stats.batches_submitted_while_pending,
            stats.backpressure,
            stats.capacity_waits,
            stats.required_waits,
            stats.required_wait_ms(),
            stats.max_required_wait_ms(),
            stats.capacity_wait_ms(),
            stats.max_capacity_wait_ms()
        );
        println!(
            "scene_copy_refinements deferred_from_critical_path={refinement_requests_deferred} submitted={refinement_requests_submitted} fallback_waits={refinement_fallback_waits} class=measured source=post-present-refinement-scheduling"
        );
        println!(
            "scene_draws_with_unretired_copy_batches={draws_with_unretired_copy} class=measured source=cpu-submission-lifecycle-not-proven-parallel-gpu-execution"
        );
        if uploads != stats.buffer_items_verified {
            return Err(format!(
                "geometry verification mismatch: submitted={uploads} verified={}",
                stats.buffer_items_verified
            )
            .into());
        }
        if let Some(assets) = &mut textures {
            assets.uploads = stats.texture_items_verified;
        }
    }
    let end = registry.ledger(0);
    if let Some(assets) = &textures {
        println!(
            "scene_texture_mip_uploads={} shared_texture_views={} texture_views_withdrawn={} class=measured source=texture-asset-lifecycle",
            assets.uploads, assets.views, assets.withdrawals
        );
    }
    println!(
        "scene_result=success rendered_frames={frames} pixel_checks={frames} uploads={uploads} prefetch_uploads={prefetches} asset_alias_bindings={alias_bindings} aliases_withdrawn={aliases_withdrawn} reclaimed_bytes={reclaimed} stale_handles_rejected={stale_rejected} dedup_without_proof_rejected={dedup_rejected} peak_registry_committed={peak_committed} end_registry_committed={} wall_seconds={:.3} class=measured source=integrated-scene-runtime",
        end.committed,
        started.elapsed().as_secs_f64()
    );
    println!(
        "scene_native_stats={:?} class=measured source=bounded-runtime-frame-stats",
        runtime.stats()
    );
    let timings = runtime.frame_stats();
    println!(
        "scene_native_history_samples={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} p999_ms={:.3} max_ms={:.3} class=derived source=bounded-previous-frame-wall-history-excludes-first-and-latest-frame",
        timings.len(),
        timings.p50(),
        timings.p95(),
        timings.p99(),
        timings.p99_9(),
        timings.max()
    );
    println!(
        "scene_native_long_frames_50ms={} 100ms={} 250ms={} 500ms={} 1000ms={} class=measured source=bounded-native-frame-stats",
        timings.count_at_least(0),
        timings.count_at_least(1),
        timings.count_at_least(2),
        timings.count_at_least(3),
        timings.count_at_least(4)
    );
    println!(
        "scene_frame_spikes_50ms_logged={spikes_50ms} slow_prep_events={slow_prep_events} class=measured source=frame-phase-wall-breakdown"
    );
    println!(
        "scene_dedup_savings=unavailable final_gate=unavailable gameplay_claim=false class=contract"
    );
    drop(registry);
    for line in device.query_video_memory()?.report_lines() {
        println!("scene_after_registry_drop_{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mesh_layout_is_bounded_and_uses_the_backend_stride() {
        let mesh = geometry(8, 0);
        assert_eq!(mesh.len(), 8 * 8 * 6 * VERTEX_STRIDE as usize);
        assert_eq!(&mesh[8..12], &(51.0f32 / 255.0).to_le_bytes());
        assert_eq!(geometry(8, 0), geometry(8, 1));
        assert_ne!(geometry(8, 0), geometry(8, 2));
    }
    #[test]
    fn workload_arguments_reject_unbounded_or_missing_values() {
        assert!(argument(&["--grid".into(), "10000".into()], "--grid", 128, 8, 256).is_err());
        assert!(argument(&["--frames".into()], "--frames", 480, 1, 18000).is_err());
    }
}
