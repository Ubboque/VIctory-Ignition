//! Integrated generated scene: predictive transfers -> registry geometry ->
//! native shader pipeline -> draw/pixel verification -> Present -> reclamation.
//! This is a renderer workload, not title shader translation or a game launch.

use crate::scene_textures::{SHAPE, TextureAssets};
use std::{collections::HashSet, time::Instant};
use victory_reborn_core::{FenceSerial, FrameId, QueueId, Range64, ResourceClass, ResourceId};
use victory_reborn_core::{config::Preset, hw::HardwareProfile};
use victory_reborn_d3d12::scene::TexturedDraw;
use victory_reborn_d3d12::scene::{SceneRenderer, VERTEX_STRIDE};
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

const SHADER: &str = r#"
struct Input { float2 position : POSITION; float4 color : COLOR; };
struct Varying { float4 position : SV_Position; float4 color : COLOR; };
Varying vs_main(Input v) { Varying o; o.position = float4(v.position, 0, 1); o.color = v.color; return o; }
float4 ps_main(Varying v) : SV_Target { return v.color; }
"#;
const ZONES: usize = 16;
const ZONE_FRAMES: u64 = 24;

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
    let texture_bytes = if textured {
        SHAPE.logical_bytes().expect("valid texture")
    } else {
        0
    };
    let max_resident = (bytes + texture_bytes) * 8;
    println!("scene_scope=generated-integrated-mesh class=contract");
    println!(
        "scene_frames={frames} grid={grid} zones={ZONES} bytes_per_zone={bytes} resident_cap_bytes={max_resident} class=policy-input"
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
    let mut renderer = SceneRenderer::new(
        &device.device,
        queue,
        &swap,
        bytes,
        if textured {
            crate::scene_textures::SHADER
        } else {
            SHADER
        },
    )?;
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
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
                ResourceId::new(50_000 + zone as u64),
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
    // FrameStats rejects non-finite input. The first previous-frame duration
    // is absent, not a nominal-cap estimate disguised as a measurement.
    let mut last_ms = f64::NAN;
    println!(
        "scene_native_timing=previous-measured-wall first-sample=unavailable-excluded class=contract"
    );
    let started = Instant::now();
    for frame in 1..=frames {
        let frame_started = Instant::now();
        let id = FrameId::new(frame);
        let zone = ((frame - 1) / ZONE_FRAMES) as usize % ZONES;
        let next_zone = (zone + 1) % ZONES;
        registry.observe_frame(id, &pressure);
        if (frame - 1) % ZONE_FRAMES >= ZONE_FRAMES - 3 {
            planner.observe(handles[next_zone], bytes, StreamClass::Geometry, id);
        }
        let memory = device.query_video_memory()?;
        let budget = ResidencyBudget {
            dxgi_local_budget: memory.dedicated.budget,
            fg_reserve: 256 << 20,
            upscale_reserve: 128 << 20,
            render_target_reserve: 64 << 20,
            transient_reserve: 64 << 20,
        };
        let decisions = planner
            .plan(id, budget, memory.dedicated.current_usage)
            .map_err(|e| format!("stream budget: {e:?}"))?;
        let deloads: HashSet<_> = decisions
            .iter()
            .filter(|d| d.action == StreamAction::DeloadCandidate)
            .map(|d| d.handle.id)
            .collect();
        // Zone pairs reference the same immutable asset by identity. Sharing
        // these views does not assert content equality between separate heaps.
        for handle in &handles {
            if deloads.contains(&handle.id) && registry.record(*handle)?.backing_owner.is_some() {
                registry.withdraw_view(*handle)?;
                aliases_withdrawn += 1;
            }
        }
        if let Some(assets) = &mut textures {
            for (index, handle) in assets.handles.iter().enumerate() {
                if deloads.contains(&handles[index].id)
                    && registry.record(*handle)?.backing_owner.is_some()
                {
                    registry.withdraw_view(*handle)?;
                    assets.withdrawals += 1;
                }
            }
        }
        for claim in registry.claim_reclaim(&pressure, ZONES * 2) {
            let is_texture = claim.handle.id.get() >= 60_000;
            let index = (claim.handle.id.get() - if is_texture { 60_000 } else { 50_000 }) as usize;
            if index >= ZONES || !deloads.contains(&handles[index].id) {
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
        let mut requested = vec![(zone, false)];
        for decision in decisions {
            if matches!(decision.action, StreamAction::Prefetch { .. }) {
                let index = (decision.handle.id.get() - 50_000) as usize;
                if index != zone && decision.handle == handles[index] {
                    requested.push((index, true));
                }
            }
        }
        let texture_requests = requested.clone();
        for (index, predicted) in requested {
            let handle = handles[index];
            if registry.record(handle)?.backing.is_some() {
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
                    (record.backing.is_some() && record.backing_owner.is_none())
                        .then_some(candidate)
                });
            if let Some(canonical) = canonical {
                registry.publish_view(handle, canonical, 0, id)?;
                alias_bindings += 1;
                println!(
                    "scene_asset_view_frame={frame} zone={index} canonical={} bytes={bytes} class=measured source=explicit-immutable-asset-view-not-content-dedup",
                    canonical.id.get()
                );
                continue;
            }
            if registry.ledger(0).committed + bytes > max_resident {
                if predicted {
                    continue;
                }
                return Err(
                    "resident geometry cap reached with no safely reclaimable backing".into(),
                );
            }
            if budget.available_for_streaming(memory.dedicated.current_usage) < bytes {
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
            let payload = geometry(grid, index);
            renderer.upload(&registry, handle, id, &payload)?;
            if predicted {
                planner.release(handle.id)?;
                prefetches += 1;
            }
            uploads += 1;
            println!(
                "scene_upload_frame={frame} zone={index} predicted={predicted} verified_bytes={bytes} class=measured source=real-upload-readback-comparison"
            );
        }
        if let Some(assets) = &mut textures {
            for (index, _) in texture_requests {
                let current_memory = device.query_video_memory()?;
                assets.advance(
                    &registry,
                    &mut renderer,
                    index,
                    id,
                    max_resident,
                    budget.available_for_streaming(current_memory.dedicated.current_usage),
                )?;
            }
            let texture = assets.handles[zone];
            registry.touch(texture, id, registry.record(texture)?.authority)?;
        }
        planner.observe(handles[zone], bytes, StreamClass::Geometry, id);
        registry.touch(handles[zone], id, registry.record(handles[zone])?.authority)?;
        // Explicitly exercise fail-closed hardware deduplication. The provider
        // has no external equality proof, even for known identical CPU assets.
        let duplicate = (zone + ZONES - 2) % ZONES;
        if frame % ZONE_FRAMES == 0
            && registry.record(handles[duplicate])?.backing.is_some()
            && registry.record(handles[duplicate])?.backing_owner.is_none()
            && registry.record(handles[zone])?.backing_owner.is_none()
        {
            match registry.share_identical_backing(handles[duplicate], handles[zone], id) {
                Err(reason @ (MemoryError::ContentMismatch | MemoryError::BusyReferences)) => {
                    dedup_rejected += 1;
                    println!(
                        "scene_dedup_attempt_rejected_frame={frame} reason={reason} class=measured source=registry-sharing-proof-and-lifetime-guards"
                    );
                }
                other => {
                    return Err(format!("unexpected hardware equality result: {other:?}").into());
                }
            }
        }
        let serial = renderer.next_serial();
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
        runtime.settle_head(outcome.batch.fence)?;
        assert!(matches!(
            runtime.evaluate_gate(None),
            GateStatus::Unavailable
        ));
        last_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        let ledger = registry.ledger(0);
        peak_committed = peak_committed.max(ledger.committed);
        pressure.update(ledger.committed, max_resident);
        if frame.is_multiple_of(120) || frame == frames {
            let os = device.query_video_memory()?;
            println!(
                "scene_frame={frame} committed={} authoritative={} reclaimed_total={reclaimed} dxgi_local={} dxgi_shared={} native_frame_wall_ms={last_ms:.3} class=measured source=registry-dxgi-standalone-wall",
                ledger.committed,
                ledger.authoritative,
                os.dedicated.current_usage,
                os.shared.current_usage
            );
            println!(
                "scene_frame={frame} heap_capacity_bytes={} class=derived source=provider-layout-sum",
                registry.with_backing(|p| p.stats().heap_capacity)?
            );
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
