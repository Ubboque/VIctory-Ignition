//! Deterministic synthetic benchmarks and explicit standalone hardware probes.
//!
//! Synthetic entry points measure in-process counters only. Hardware entry
//! points are opt-in and never launch a game, deploy, or change settings.

use std::time::{Duration, Instant};

use victory_reborn_core::config::Preset;
use victory_reborn_core::hw::HardwareProfile;
use victory_reborn_core::run_identity::{LabeledValue, RunIdentity};
use victory_reborn_core::{Bytes, ResourceClass};
use victory_reborn_core::{Fence, FenceSerial, FrameId, QueueId, Range64, ResourceId};
use victory_reborn_d3d12::{
    D3dBackingProvider, FrameStatisticsSample, HeapKind, PresentFrameRequest, QueueKind,
    RegistryGpuFrameRequest, StandalonePresentSession, VideoMemorySample, create_buffer_heap,
    create_command_queue, create_probe_window, create_swap_chain, detect_device,
    present_clear_frames, submit_registry_gpu_frame, submit_registry_gpu_write, upload_and_verify,
};
use victory_reborn_gpu::{
    ResidencyBudget, ResidencyTracker, StreamAction, StreamClass, SyntheticGpuAdapter,
};
use victory_reborn_memory::{BackingProvider, PooledBacking, PressureController, UnifiedRegistry};
use victory_reborn_runtime::autotune::{plan_for_preset, recommend_preset, recommended_plan};
use victory_reborn_runtime::frame_loop::{FrameLoop, FrameLoopInput, GateStatus};
use victory_reborn_runtime::gate::{GateField, GateObservation};
use victory_reborn_runtime::launcher::{LaunchBlock, LaunchVerdict, LauncherModel};
use victory_reborn_runtime::measurement::{
    DisplaySample, DisplayWindow, QueueTimingSample, QueueTimingWindow,
};
use victory_reborn_runtime::present::{
    FramegenInput, PresentPlanner, PresentPolicy, PresentTiming,
};
use victory_reborn_runtime::present_boundary::{DisplayBoundary, DisplayKind};
use victory_reborn_runtime::submission::{SubmissionLimits, SubmissionQueue, SubmitItem};

type TestRegistry = UnifiedRegistry<PooledBacking>;
type RealRegistry = UnifiedRegistry<D3dBackingProvider>;

fn ms(elapsed: std::time::Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

fn print_video_memory_stage(stage: &str, sample: &VideoMemorySample) {
    for line in sample.report_lines() {
        println!("{stage}_{line}");
    }
}

fn delta_bytes(before: u64, after: u64) -> i128 {
    i128::from(after) - i128::from(before)
}

fn declare_owner(
    registry: &TestRegistry,
    id: u64,
    size: u64,
) -> victory_reborn_memory::ResourceHandle {
    registry
        .declare_with_id(
            ResourceId::new(id),
            Range64::new(0, size),
            ResourceClass::Buffer,
        )
        .expect("declare owner")
}

fn pressure() -> PressureController {
    let mut controller = PressureController::default();
    let _ = controller.update(1, 1);
    controller
}

fn budget() -> ResidencyBudget {
    ResidencyBudget {
        dxgi_local_budget: 12 * 1024 * 1024 * 1024,
        fg_reserve: 512 * 1024 * 1024,
        upscale_reserve: 256 * 1024 * 1024,
        render_target_reserve: 1024 * 1024 * 1024,
        transient_reserve: 512 * 1024 * 1024,
    }
}

/// Exercises bounded predictive streaming decisions and fence-safe deload.
pub fn run_stream() {
    println!("run_id=stream-synthetic-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-process streaming policy; no DXGI/D3D12 query; no game workload");
    println!("local_used_source=bench-proxy; not a hardware DXGI measurement");
    println!("os_committed=unavailable; ledger.unattributed is not attributed");

    let periodic = 8u64;
    let idle = 4u64;
    let size = 64 * 1024u64;
    let local_used_proxy = 512 * 1024 * 1024u64;
    let mut adapter = SyntheticGpuAdapter::new(
        8,
        Some(64 * 1024 * 1024),
        (periodic + idle) as usize,
        budget(),
    );
    adapter.set_local_used(local_used_proxy);

    let mut periodic_handles = Vec::new();
    for index in 0..periodic {
        let handle = declare_owner(&adapter.registry, 4000 + index, size);
        adapter
            .materialise(handle, FrameId::new(1))
            .expect("stream periodic materialise");
        adapter
            .make_resident(handle, size)
            .expect("stream periodic residency");
        adapter.observe_stream(handle, size, StreamClass::Texture, FrameId::new(10));
        adapter.observe_stream(handle, size, StreamClass::Texture, FrameId::new(13));
        adapter
            .submit_gpu_write(
                handle,
                Fence::new(QueueId::GRAPHICS, FenceSerial::new(300 + index)),
            )
            .expect("stream periodic in-flight fence");
        periodic_handles.push(handle);
    }

    let mut idle_handles = Vec::new();
    for index in 0..idle {
        let handle = declare_owner(&adapter.registry, 5000 + index, size);
        adapter
            .materialise(handle, FrameId::new(1))
            .expect("stream idle materialise");
        adapter
            .make_resident(handle, size)
            .expect("stream idle residency");
        adapter.observe_stream(handle, size, StreamClass::Geometry, FrameId::new(10));
        idle_handles.push(handle);
    }

    let prefetch_at = Instant::now();
    let decisions = adapter.plan_stream(FrameId::new(14)).unwrap();
    let prefetch_ms = ms(prefetch_at.elapsed());
    let prefetches = decisions
        .iter()
        .filter(|decision| matches!(decision.action, StreamAction::Prefetch { .. }))
        .count();
    assert_eq!(prefetches, periodic as usize);

    let deload_at = Instant::now();
    let decisions = adapter.plan_stream(FrameId::new(100)).unwrap();
    let deload_ms = ms(deload_at.elapsed());
    let deload_ids: Vec<_> = decisions
        .iter()
        .filter(|decision| decision.action == StreamAction::DeloadCandidate)
        .map(|decision| decision.handle.id)
        .collect();
    assert_eq!(deload_ids.len(), idle as usize);

    let before = adapter.stats(0);
    adapter.observe_frame(FrameId::new(200), &pressure());
    let claims = adapter.claim_reclaim(&pressure(), deload_ids.len());
    assert_eq!(claims.len(), deload_ids.len());
    for claim in &claims {
        assert!(deload_ids.contains(&claim.handle.id));
    }

    let mut reclaimed = 0u64;
    for claim in claims {
        reclaimed = reclaimed.saturating_add(
            adapter
                .finalize_reclaim(claim)
                .expect("stream finalize deload"),
        );
    }
    let after = adapter.stats(0);
    println!(
        "stream_resources periodic={} idle={} size={} local_used_proxy={}",
        periodic, idle, size, local_used_proxy
    );
    println!(
        "prefetch_plan_ms={:.3} prefetch_decisions={} speculative_cap={}",
        prefetch_ms,
        prefetches,
        adapter.planner.policy().max_predicted_bytes
    );
    println!(
        "deload_plan_ms={:.3} deload_candidates={} deload_claims={} reclaimed={}",
        deload_ms,
        deload_ids.len(),
        deload_ids.len(),
        reclaimed
    );
    println!(
        "stream_before history={} claims={} resident={} committed={} occupied={}",
        before.stream.history_entries,
        before.stream.active_claims,
        before.residency.resident_resources,
        before.ledger.committed,
        before.ledger.committed_occupied
    );
    println!(
        "stream_after history={} claims={} resident={} committed={} occupied={}",
        after.stream.history_entries,
        after.stream.active_claims,
        after.residency.resident_resources,
        after.ledger.committed,
        after.ledger.committed_occupied
    );
    assert_eq!(reclaimed, idle * size);
    assert_eq!(after.residency.resident_resources, periodic as usize);
    assert_eq!(after.ledger.committed_occupied, periodic * size);
    assert_eq!(after.stream.active_claims, 0);
    assert_eq!(
        periodic_handles.len() + idle_handles.len(),
        (periodic + idle) as usize
    );
}

/// Exercises the complete synthetic adapter boundary: declared resources,
/// on-demand backing, caller-supplied residency, generation-checked
/// descriptors, wait plans, fences, and fence-safe reclamation.
pub fn run_adapter() {
    println!("run_id=adapter-synthetic-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-process adapter boundary; no DXGI/D3D12 query; no game workload");
    println!("local_used_source=bench-proxy; not a hardware DXGI measurement");
    println!("os_committed=unavailable; ledger.unattributed is not attributed");

    let resources = 16u64;
    let size = 64 * 1024u64;
    let local_used_proxy = 512 * 1024 * 1024u64;
    let mut adapter =
        SyntheticGpuAdapter::new(8, Some(64 * 1024 * 1024), resources as usize, budget());
    adapter.set_local_used(local_used_proxy);

    let setup_at = Instant::now();
    let mut bindings = Vec::new();
    for index in 0..resources {
        let handle = declare_owner(&adapter.registry, 3000 + index, size);
        adapter
            .materialise(handle, FrameId::new(1))
            .expect("adapter materialise");
        adapter
            .make_resident(handle, size)
            .expect("adapter synthetic residency claim");
        let descriptor_generation = adapter
            .bind_descriptor(handle, index as usize)
            .expect("adapter descriptor bind");
        let serial = FenceSerial::new(100 + index);
        let plan = adapter.plan_wait(FrameId::new(2), handle, serial);
        assert!(plan.has_safe_lock_order());
        adapter
            .submit_gpu_write(handle, Fence::new(QueueId::GRAPHICS, serial))
            .expect("adapter gpu write");
        bindings.push((handle, index as usize, descriptor_generation));
    }
    let setup_ms = ms(setup_at.elapsed());
    let bound = adapter.stats(0);

    adapter.complete_fence(QueueId::GRAPHICS, FenceSerial::new(100 + resources));
    for (handle, index, descriptor_generation) in bindings {
        adapter
            .unbind_descriptor(handle, index, descriptor_generation)
            .expect("adapter descriptor unbind");
    }

    let unbound = adapter.stats(0);
    println!(
        "adapter_setup_ms={:.3} resources={} descriptors_bound={} wait_plans={} local_used_proxy={} resident_resources={} resident_bytes={} committed={} occupied={}",
        setup_ms,
        resources,
        bound.occupied_descriptors,
        bound.wait_plans,
        local_used_proxy,
        bound.residency.resident_resources,
        bound.residency.resident_bytes,
        bound.ledger.committed,
        bound.ledger.committed_occupied
    );
    assert_eq!(bound.occupied_descriptors, resources as usize);
    assert_eq!(bound.wait_plans, resources as usize);
    assert_eq!(bound.residency.resident_resources, resources as usize);
    assert_eq!(bound.residency.resident_bytes, resources * size);
    assert_eq!(bound.ledger.committed_occupied, resources * size);
    assert!(bound.ledger.committed >= bound.residency.resident_bytes);
    assert_eq!(unbound.occupied_descriptors, 0);

    adapter.observe_frame(FrameId::new(1000), &pressure());
    let claims = adapter.claim_reclaim(&pressure(), resources as usize);
    assert_eq!(claims.len(), resources as usize);

    let reclaim_at = Instant::now();
    let mut reclaimed = 0u64;
    for claim in claims {
        reclaimed = reclaimed.saturating_add(
            adapter
                .finalize_reclaim(claim)
                .expect("adapter finalize reclaim"),
        );
    }
    let reclaim_ms = ms(reclaim_at.elapsed());
    let empty_heap_bytes = adapter.registry.reclaim_empty_heaps();
    let after = adapter.stats(0);
    println!(
        "adapter_reclaim_ms={:.3} claims={} reclaimed={} empty_heap_bytes={} committed_after={} resident_after={} descriptors_after={} heap_capacity_after={}",
        reclaim_ms,
        resources,
        reclaimed,
        empty_heap_bytes,
        after.ledger.committed,
        after.residency.resident_resources,
        after.occupied_descriptors,
        after.ledger.heap_capacity
    );
    assert_eq!(reclaimed, resources * size);
    assert_eq!(after.ledger.committed, 0);
    assert_eq!(after.residency.resident_resources, 0);
    assert_eq!(after.occupied_descriptors, 0);
    assert_eq!(after.ledger.heap_capacity, 0);
}

/// Exercises the bounded synthetic frame-loop dispatcher. It connects the
/// existing submission, present/FG, AutoTune, native frame stats, and pure gate
/// contracts without applying settings or measuring a real device.
pub fn run_frame_loop() {
    println!("run_id=frame-loop-synthetic-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-process dispatcher; no DXGI/D3D12/Streamline/swap chain; no game workload");
    println!("timing_source=bench-injected-synthetic; not hardware frame timing");
    println!("gate_sample=unavailable; no gate result fabricated");

    let profile = HardwareProfile::primary_target();
    let plan = recommended_plan(&profile, true);
    let mut dispatcher = FrameLoop::new(&profile, plan, 64).unwrap();
    let total_frames = 16u64;
    let mut batches = Vec::with_capacity(total_frames as usize);

    let loop_at = Instant::now();
    for frame in 1..=total_frames {
        let outcome = dispatcher
            .run_native_frame(FrameLoopInput {
                frame: FrameId::new(frame),
                fence_queue: QueueId::GRAPHICS,
                fence_serial: FenceSerial::new(frame),
                items: vec![SubmitItem {
                    resource: ResourceId::new(8000 + frame),
                    queue: QueueId::GRAPHICS,
                    bytes: 4096,
                }],
                native_ms: 16.0 + (frame % 4) as f64 * 0.5,
                present_timing: PresentTiming {
                    present_to_record_us: Some(120 + frame),
                    present_to_submit_us: Some(240 + frame),
                    tail_us: Some(80 + frame),
                    card_wait_us: Some(8),
                },
            })
            .unwrap();
        assert!(outcome.present.framegen_active());
        assert_eq!(outcome.present.displayed_frames, 2);
        batches.push(outcome.batch);

        if dispatcher.submission_stats().in_flight >= dispatcher.submission_limits().max_in_flight {
            let head_frame = dispatcher.in_flight_frames()[0];
            let head = batches
                .iter()
                .find(|batch| batch.frame == head_frame)
                .expect("in-flight batch is recorded")
                .clone();
            dispatcher.settle_head(head.fence).unwrap();
        }
    }
    while dispatcher.submission_stats().in_flight > 0 {
        let head_frame = dispatcher.in_flight_frames()[0];
        let head = batches
            .iter()
            .find(|batch| batch.frame == head_frame)
            .expect("in-flight batch is recorded")
            .clone();
        dispatcher.settle_head(head.fence).unwrap();
    }
    let loop_ms = ms(loop_at.elapsed());

    assert_eq!(dispatcher.evaluate_gate(None), GateStatus::Unavailable);
    let stats = dispatcher.stats();
    let submit = dispatcher.submission_stats();
    let present = dispatcher.present_stats();
    let frames = dispatcher.frame_stats();
    let worker = dispatcher.worker_budget();
    let expected_displayed = total_frames * 2;

    println!(
        "frame_loop_run native_frames={} loop_ms={:.3} history_samples={}",
        total_frames,
        loop_ms,
        frames.len()
    );
    println!(
        "frame_loop_stats run={} rejected={} settled={} rejected_settlements={} recorded_samples={}",
        stats.run_native_frames,
        stats.rejected_native_frames,
        stats.settled_batches,
        stats.rejected_settlements,
        stats.recorded_native_samples
    );
    println!(
        "submission_stats submitted={} completed={} rejected={} peak_in_flight={} in_flight_after={}",
        submit.submitted_batches,
        submit.completed_batches,
        submit.rejected_submissions,
        dispatcher.peak_in_flight(),
        submit.in_flight
    );
    println!(
        "present_stats native={} displayed={} fg={} rejected_inputs={} pending={}",
        present.native_presents,
        present.displayed_frames,
        present.fg_presents,
        present.rejected_inputs,
        present.pending_inputs
    );
    println!(
        "native_frame_stats p50_ms={:.3} p99_ms={:.3} max_ms={:.3}",
        frames.p50(),
        frames.p99(),
        frames.max()
    );
    println!(
        "gate_status=unavailable evaluations={} gate_failures={} settings_applied=false",
        stats.gate_evaluations, stats.gate_failures
    );
    println!(
        "worker_budget shader={} stream={} reclaim={} total={}",
        worker.shader,
        worker.stream,
        worker.reclaim,
        worker.total()
    );

    assert_eq!(stats.run_native_frames, total_frames);
    assert_eq!(stats.rejected_native_frames, 0);
    assert_eq!(stats.settled_batches, total_frames);
    assert_eq!(stats.rejected_settlements, 0);
    assert_eq!(stats.recorded_native_samples, total_frames);
    assert_eq!(stats.gate_evaluations, 0);
    assert_eq!(stats.gate_unavailable, 1);
    assert_eq!(stats.gate_failures, 0);
    assert_eq!(submit.submitted_batches, total_frames);
    assert_eq!(submit.completed_batches, total_frames);
    assert_eq!(submit.rejected_submissions, 0);
    assert_eq!(submit.in_flight, 0);
    assert_eq!(present.native_presents, total_frames);
    assert_eq!(present.displayed_frames, expected_displayed);
    assert_eq!(present.fg_presents, total_frames);
    assert_eq!(present.rejected_inputs, 0);
    assert_eq!(present.pending_inputs, 0);
    assert_eq!(frames.len(), total_frames as usize);
}

/// Standalone real-D3D12 device probe. This is opt-in via `--hw-device` so no
/// test or synthetic benchmark creates a device. It creates a real device,
/// reads DXGI adapter facts, then drops the device. No game, swap chain,
/// settings, readiness marker, deployed file, or cache is touched.
pub fn run_hw_device() {
    println!("run_id=hw-device-probe-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=standalone device creation; no game/swapchain/settings/deploy");
    println!("memory_fields=adapter-capacities-not-current-usage");

    let started = Instant::now();
    let device = detect_device().expect("a real hardware D3D12 device");
    let create_ms = ms(started.elapsed());
    for line in device.info.report_lines() {
        println!("{line}");
    }
    println!("device_create=ok class=measured");
    println!("device_create_wall_ms={create_ms:.3} class=measured source=std_instant");
}

/// Standalone current video-memory accounting probe. It reports process-scoped
/// DXGI values only. These are not adapter capacities, total GPU usage, free
/// VRAM, FPS, or stutter measurements.
pub fn run_hw_memory() {
    println!("run_id=hw-memory-query-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=standalone process-scoped memory query; no game/deploy");
    println!("memory_fields=current-process-accounting-not-capacity-or-savings");

    let started = Instant::now();
    let device = detect_device().expect("a real hardware D3D12 device");
    let create_ms = ms(started.elapsed());

    let query_started = Instant::now();
    let sample = device.query_video_memory().expect("video memory query");
    let query_ms = ms(query_started.elapsed());

    for line in device.info.report_lines() {
        println!("{line}");
    }
    for line in sample.report_lines() {
        println!("{line}");
    }
    println!("device_create=ok class=measured");
    println!("device_create_wall_ms={create_ms:.3} class=measured source=std_instant");
    println!("video_memory_query_wall_ms={query_ms:.3} class=measured source=std_instant");
}

/// Standalone real heap-backed resource probe. It creates one real D3D12 heap,
/// places four buffers in it, and measures process-scoped DXGI usage before,
/// after, and after release. Heap sharing is not content deduplication.
pub fn run_hw_heap() {
    const BUFFER_BYTES: u64 = 1024 * 1024;
    const BUFFER_COUNT: usize = 4;

    println!("run_id=hw-heap-probe-v1");
    println!("classification=measured-hardware-and-derived-layout");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=standalone heap and placed buffers; no game/deploy");
    println!("backing_sharing=heap-placement-not-content-deduplication");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }

    let before = device.query_video_memory().expect("baseline memory query");
    print_video_memory_stage("before", &before);

    let heap_started = Instant::now();
    let heap = create_buffer_heap(
        &device.device,
        HeapKind::Default,
        BUFFER_BYTES,
        BUFFER_COUNT,
    )
    .expect("a real D3D12 buffer heap");
    let heap_create_ms = ms(heap_started.elapsed());
    for line in heap.report_lines() {
        println!("{line}");
    }
    println!("heap_create_wall_ms={heap_create_ms:.3} class=measured source=std_instant");

    let place_started = Instant::now();
    let mut buffers = Vec::with_capacity(BUFFER_COUNT);
    for index in 0..BUFFER_COUNT {
        let offset = (index as u64) * heap.layout.stride;
        buffers.push(
            heap.place_buffer(offset, BUFFER_BYTES)
                .expect("a placed D3D12 buffer"),
        );
    }
    let place_ms = ms(place_started.elapsed());
    println!(
        "placed_buffer_count={} class=measured source=successful_createplacedresource_calls",
        buffers.len()
    );
    println!(
        "heap_backing_share=one-heap-four-placed-resources class=measured source=api-placement"
    );
    println!("place_buffers_wall_ms={place_ms:.3} class=measured source=std_instant");

    let after = device
        .query_video_memory()
        .expect("after-heap memory query");
    print_video_memory_stage("after_heap", &after);
    println!(
        "dedicated_current_usage_delta_after_heap_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_after_heap_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );

    drop(buffers);
    drop(heap);
    let after_drop = device
        .query_video_memory()
        .expect("after-release memory query");
    print_video_memory_stage("after_release", &after_drop);
    println!(
        "dedicated_current_usage_delta_after_release_bytes={} class=derived source=after_release_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after_drop.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_after_release_bytes={} class=derived source=after_release_minus_before",
        delta_bytes(before.shared.current_usage, after_drop.shared.current_usage)
    );
}

/// Standalone registry-to-real-backing probe. `UnifiedRegistry` keeps sole
/// authority; the D3D12 provider creates one real heap and placed resource per
/// committed backing. No game, queue, fence wait, upload, or swap chain exists.
pub fn run_hw_registry() {
    const BUFFER_BYTES: u64 = 1024 * 1024;
    const BUFFER_COUNT: u64 = 4;

    println!("run_id=hw-registry-probe-v1");
    println!("classification=measured-hardware-and-derived-ledger");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=registry-authority-over-real-heaps; no game/deploy");
    println!("content_equality=fail-closed-without-verified-readback");
    println!("os_committed=unavailable; registry ledger is tracked bytes only");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }

    let before = device.query_video_memory().expect("baseline memory query");
    print_video_memory_stage("before", &before);

    let provider = D3dBackingProvider::new(&device.device);
    let registry = RealRegistry::new(4, provider);

    let commit_started = Instant::now();
    let mut handles = Vec::with_capacity(BUFFER_COUNT as usize);
    for index in 0..BUFFER_COUNT {
        let handle = registry
            .declare_with_id(
                ResourceId::new(6000 + index),
                Range64::new(0, BUFFER_BYTES),
                ResourceClass::Buffer,
            )
            .expect("declare real-backing owner");
        registry
            .materialise(handle, FrameId::new(1))
            .expect("registry materialise onto D3D12 heap");
        handles.push(handle);
    }
    let commit_ms = ms(commit_started.elapsed());

    let mut real_resources = 0usize;
    let mut equality_result: Option<bool> = None;
    let mut first_backing = None;
    for handle in &handles {
        let record = registry.record(*handle).expect("registry record snapshot");
        let backing = record.backing.expect("committed backing identity");
        if first_backing.is_none() {
            first_backing = Some(backing);
        }
        let found = registry
            .with_backing(|provider| provider.resource(backing.0, backing.1).is_ok())
            .expect("read-only provider access");
        if found {
            real_resources += 1;
        }
    }
    if let Some(first) = first_backing
        && let Some(second) = handles.get(1)
    {
        let second_backing = registry
            .record(*second)
            .expect("second record snapshot")
            .backing
            .expect("second committed backing");
        equality_result = Some(
            registry
                .with_backing(|provider| {
                    provider
                        .committed_bytes_equal(first, second_backing)
                        .expect("fail-closed equality query")
                })
                .expect("read-only provider access"),
        );
    }

    let provider_lines = registry
        .with_backing(|provider| provider.report_lines())
        .expect("provider report");
    for line in provider_lines {
        println!("backing_{line}");
    }
    println!(
        "registry_real_resources={real_resources} class=measured source=d3d12_resource_handles"
    );
    println!(
        "registry_content_equality={} class=policy-result source=fail-closed-no-readback",
        equality_result.expect("equality result")
    );
    println!("registry_commit_wall_ms={commit_ms:.3} class=measured source=std_instant");

    let ledger = registry.ledger(0);
    println!(
        "ledger_tracked_committed_bytes={} class=measured source=registry-ledger",
        ledger.committed
    );
    println!(
        "ledger_occupied_bytes={} class=measured source=registry-ledger",
        ledger.occupied
    );
    println!(
        "ledger_authoritative_bytes={} class=measured source=registry-ledger",
        ledger.authoritative
    );
    println!(
        "ledger_duplicate_bytes={} class=measured source=registry-ledger",
        ledger.duplicate
    );
    println!(
        "ledger_safely_reclaimable_bytes={} class=derived source=registry-ledger",
        ledger.safely_reclaimable
    );

    let after = device
        .query_video_memory()
        .expect("after-commit memory query");
    print_video_memory_stage("after_commit", &after);
    println!(
        "dedicated_current_usage_delta_after_commit_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_after_commit_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );

    registry.observe_frame(FrameId::new(300), &pressure());
    let claims = registry.claim_reclaim(&pressure(), handles.len());
    println!(
        "reclaim_claims={} class=measured source=registry-claim-phase",
        claims.len()
    );
    println!("external_fence_wait=not-required class=fact source=no-gpu-submission");
    let mut reclaimed = 0u64;
    for claim in claims {
        reclaimed = reclaimed.saturating_add(
            registry
                .finalize_reclaim(claim)
                .expect("fence-safe reclaim"),
        );
    }
    println!("registry_reclaimed_bytes={reclaimed} class=measured source=registry-finalize");

    let stale_rejected = handles
        .iter()
        .any(|handle| registry.reclaim(*handle).is_err());
    println!(
        "stale_handle_rejected={stale_rejected} class=measured source=generation-revalidation"
    );

    let after_release = device
        .query_video_memory()
        .expect("after-release memory query");
    print_video_memory_stage("after_release", &after_release);
    println!(
        "dedicated_current_usage_delta_after_release_bytes={} class=derived source=after_release_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after_release.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_after_release_bytes={} class=derived source=after_release_minus_before",
        delta_bytes(
            before.shared.current_usage,
            after_release.shared.current_usage
        )
    );

    let released_ledger = registry.ledger(0);
    println!(
        "ledger_tracked_committed_after_release_bytes={} class=measured source=registry-ledger",
        released_ledger.committed
    );
}

/// Standalone command-queue and fence probe. It creates one direct, one
/// compute, and one copy queue with one fence per queue. No command list is
/// recorded or submitted, and no game or swap chain is involved.
pub fn run_hw_queues() {
    const SIGNAL_VALUE: u64 = 1;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);

    println!("run_id=hw-queues-probe-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=command-queues-and-queue-local-fences; no game/deploy");
    println!("submitted_command_lists=0 class=fact");
    println!("fence_scope=one-fence-owned-by-each-queue");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }

    let mut queues = Vec::with_capacity(QueueKind::ALL.len());
    for kind in QueueKind::ALL {
        let queue = create_command_queue(&device.device, kind).expect("a real D3D12 command queue");
        for line in queue.report_lines() {
            println!("{line}");
        }
        queues.push(queue);
    }
    println!(
        "command_queue_count={} class=measured source=successful_createcommandqueue_calls",
        queues.len()
    );
    println!(
        "queue_fence_count={} class=measured source=successful_createfence_calls",
        queues.len()
    );

    let graphics = &queues[0];
    graphics
        .signal(SIGNAL_VALUE)
        .expect("graphics fence signal");
    let compute_before = queues[1]
        .completed_value()
        .expect("compute fence before isolation check");
    let copy_before = queues[2]
        .completed_value()
        .expect("copy fence before isolation check");
    let isolated = compute_before == 0 && copy_before == 0;
    println!(
        "fence_isolation={isolated} class=measured source=graphics-signal-did-not-advance-other-fences"
    );
    println!("compute_fence_before_own_signal={compute_before} class=measured");
    println!("copy_fence_before_own_signal={copy_before} class=measured");

    let wait_started = Instant::now();
    let mut ready = 0usize;
    for queue in &queues {
        if queue.kind() != QueueKind::Graphics {
            queue.signal(SIGNAL_VALUE).expect("queue fence signal");
        }
        let result = queue
            .wait_for(SIGNAL_VALUE, WAIT_TIMEOUT)
            .expect("bounded queue fence wait");
        for line in result.report_lines(queue.kind()) {
            println!("{line}");
        }
        if result.is_ready() {
            ready += 1;
        }
    }
    let probe_ms = ms(wait_started.elapsed());
    println!(
        "queue_fences_ready={ready}/{} class=measured source=queue-local-fence-waits",
        queues.len()
    );
    println!("queue_probe_wall_ms={probe_ms:.3} class=measured source=std_instant");
    assert_eq!(
        ready,
        queues.len(),
        "every queue-local fence must become ready"
    );
}

/// Standalone CPU-to-GPU upload probe with verified readback. It uses a real
/// copy queue, an upload heap, a default-heap placed buffer, and a readback
/// heap. No game, shader, swap chain, or presentation path is involved.
pub fn run_hw_upload() {
    const PAYLOAD_BYTES: usize = 64 * 1024;
    const FENCE_VALUE: u64 = 1;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);

    println!("run_id=hw-upload-probe-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=copy-queue-upload-and-readback; no game/deploy");
    println!("payload_source=deterministic-pattern-not-game-asset");
    println!("submitted_command_lists=1 class=fact");
    println!("command_list_type=copy class=policy-input");
    println!("upload_resources=probe-local; dropped-after-verify class=contract");
    println!("queue_and_device_still_live_during_after_query=true class=fact");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }

    let before = device.query_video_memory().expect("baseline memory query");
    print_video_memory_stage("before", &before);

    let queue =
        create_command_queue(&device.device, QueueKind::Copy).expect("a real copy command queue");
    for line in queue.report_lines() {
        println!("{line}");
    }

    let payload: Vec<u8> = (0..PAYLOAD_BYTES)
        .map(|index| (index % 251) as u8)
        .collect();
    let probe = upload_and_verify(&device.device, &queue, &payload, FENCE_VALUE, WAIT_TIMEOUT)
        .expect("a verified real D3D12 upload");
    for line in probe.report_lines() {
        println!("{line}");
    }

    let after = device
        .query_video_memory()
        .expect("after-upload memory query");
    print_video_memory_stage("after_upload_resources_queue_live", &after);
    println!(
        "dedicated_current_usage_delta_queue_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_queue_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");

    assert!(
        probe.equality,
        "readback bytes must match the uploaded payload"
    );
}

/// Standalone DXGI flip-discard swap-chain probe. It creates a hidden window,
/// a real swap chain on a graphics queue, and one held reference per back
/// buffer. It never presents, renders, records command lists, or calls into
/// Streamline/FSR or a game process.
pub fn run_hw_swapchain() {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    const BUFFER_COUNT: u32 = 2;

    println!("run_id=hw-swapchain-probe-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=dxgi-swap-chain-and-back-buffers; no game/deploy");
    println!("swap_chain_width={WIDTH} class=policy-input");
    println!("swap_chain_height={HEIGHT} class=policy-input");
    println!("swap_chain_buffer_count={BUFFER_COUNT} class=policy-input");
    println!("hidden_window_created=true class=fact");
    println!("window_visible=false class=fact");
    println!("streamline_fsr_attached=false class=fact");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }
    let queue = create_command_queue(&device.device, QueueKind::Graphics)
        .expect("a real graphics command queue");
    let window = create_probe_window(WIDTH, HEIGHT).expect("a hidden probe window");

    let before = device
        .query_video_memory()
        .expect("before-swap-chain memory query");
    print_video_memory_stage("before_swap_chain", &before);

    let probe = create_swap_chain(&window, &queue, WIDTH, HEIGHT, BUFFER_COUNT)
        .expect("a real DXGI flip-discard swap chain");
    for line in probe.report_lines() {
        println!("{line}");
    }
    let report = probe.report();
    assert_eq!(report.width, WIDTH);
    assert_eq!(report.height, HEIGHT);
    assert_eq!(report.buffer_count, BUFFER_COUNT);
    assert_eq!(
        report.back_buffer_count,
        usize::try_from(BUFFER_COUNT).unwrap()
    );
    assert!(report.current_back_buffer_index < report.buffer_count);

    let after_create = device
        .query_video_memory()
        .expect("after-swap-chain memory query");
    print_video_memory_stage("after_swap_chain_create", &after_create);
    println!(
        "dedicated_current_usage_delta_swap_chain_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after_create.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_swap_chain_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.shared.current_usage,
            after_create.shared.current_usage
        )
    );

    drop(probe);
    println!("back_buffer_handles_dropped=true class=fact");
    println!("queue_device_and_window_still_live_during_after_drop_query=true class=fact");
    let after_drop = device
        .query_video_memory()
        .expect("after-swap-chain-drop memory query");
    print_video_memory_stage("after_swap_chain_drop", &after_drop);
    println!(
        "dedicated_current_usage_delta_swap_chain_dropped_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after_drop.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_swap_chain_dropped_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after_drop.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");
}

/// Standalone render-target clear and real presentation probe. It creates RTVs
/// for a hidden flip-discard swap chain, clears the current back buffer through
/// one direct command list per frame, waits on the graphics queue's own fence,
/// and calls `Present`. It does not launch a game or attach Streamline/FSR.
pub fn run_hw_present() {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    const BUFFER_COUNT: u32 = 2;
    const FRAMES: usize = 30;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);
    const CLEAR_COLOR: [f32; 4] = [0.02, 0.04, 0.08, 1.0];

    println!("run_id=hw-present-probe-v1");
    println!("classification=measured-hardware");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=rtv-clear-and-real-present; no game/deploy");
    println!("swap_chain_width={WIDTH} class=policy-input");
    println!("swap_chain_height={HEIGHT} class=policy-input");
    println!("swap_chain_buffer_count={BUFFER_COUNT} class=policy-input");
    println!("present_frames_requested={FRAMES} class=policy-input");
    println!("clear_color_rgba={:?} class=policy-input", CLEAR_COLOR);
    println!("hidden_window_created=true class=fact");
    println!("window_visible=false class=fact");
    println!("streamline_fsr_attached=false class=fact");
    println!("gameplay_fps_claim=false class=contract");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }
    let queue = create_command_queue(&device.device, QueueKind::Graphics)
        .expect("a real graphics command queue");
    for line in queue.report_lines() {
        println!("{line}");
    }
    let window = create_probe_window(WIDTH, HEIGHT).expect("a hidden probe window");
    let swap_chain = create_swap_chain(&window, &queue, WIDTH, HEIGHT, BUFFER_COUNT)
        .expect("a real DXGI flip-discard swap chain");
    for line in swap_chain.report_lines() {
        println!("{line}");
    }

    let before = device
        .query_video_memory()
        .expect("before-present memory query");
    print_video_memory_stage("before_present", &before);

    let probe_started = Instant::now();
    let probe = present_clear_frames(
        &device.device,
        &queue,
        &swap_chain,
        FRAMES,
        CLEAR_COLOR,
        WAIT_TIMEOUT,
    )
    .expect("a real clear and present sequence");
    let probe_wall_ms = ms(probe_started.elapsed());
    for line in probe.report_lines() {
        println!("{line}");
    }
    println!(
        "present_sequence_wall_ms={:.3} class=measured source=std_instant",
        probe_wall_ms
    );
    println!(
        "derived_present_rate_hz_from_sequence={:.3} class=derived source=frames_over_total_wall",
        FRAMES as f64 / (probe_wall_ms / 1000.0)
    );

    assert_eq!(probe.frames_presented, FRAMES);
    assert_eq!(probe.command_lists_submitted, FRAMES);
    assert_eq!(probe.fence_value, FRAMES as u64);
    assert_eq!(probe.fence_observed, probe.fence_value);

    let after = device
        .query_video_memory()
        .expect("after-present memory query");
    print_video_memory_stage("after_present_resources_live", &after);
    println!(
        "dedicated_current_usage_delta_present_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_present_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");
}

/// Standalone registry-connected D3D12 GPU write. The registry commits a real
/// placed resource through `D3dBackingProvider`, records two copy-queue fences,
/// completes only that queue's serials, and reclaims through the generation-
/// checked claim/wait/finalize contract. No game, deploy, shader, or present is
/// involved.
pub fn run_hw_registry_gpu() {
    const BYTES: u64 = 65_536;
    const RESOURCE_ID: u64 = 10;
    const FRAME: u64 = 1;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);

    println!("run_id=hw-registry-gpu-probe-v1");
    println!("classification=measured-hardware-and-derived-ledger");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=registry-owned-gpu-write-and-queue-local-fence; no game/deploy");
    println!("payload_bytes={BYTES} class=policy-input");
    println!("payload_pattern=deterministic-synthetic class=policy-input");
    println!("content_equality_source=mapped-readback-after-queue-fence class=contract");
    println!("os_committed=unavailable; registry-ledger-is-tracked-bytes-only");
    println!("streamline_fsr_attached=false class=fact");
    println!("gameplay_fps_claim=false class=contract");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }

    let copy =
        create_command_queue(&device.device, QueueKind::Copy).expect("a real copy command queue");
    let graphics = create_command_queue(&device.device, QueueKind::Graphics)
        .expect("a real graphics command queue for fence isolation");
    let compute = create_command_queue(&device.device, QueueKind::Compute)
        .expect("a real compute command queue for fence isolation");
    for line in copy.report_lines() {
        println!("copy_{line}");
    }

    let graphics_before = graphics.completed_value().expect("graphics fence baseline");
    let compute_before = compute.completed_value().expect("compute fence baseline");
    let copy_before = copy.completed_value().expect("copy fence baseline");

    let before = device
        .query_video_memory()
        .expect("before-registry-gpu memory query");
    print_video_memory_stage("before_registry_gpu", &before);

    let provider = D3dBackingProvider::new(&device.device);
    let registry = UnifiedRegistry::new(8, provider);
    let payload: Vec<u8> = (0..BYTES)
        .map(|index| ((index.wrapping_mul(31).wrapping_add(17)) % 251) as u8)
        .collect();

    let probe = submit_registry_gpu_write(
        &device.device,
        &registry,
        &copy,
        RESOURCE_ID,
        &payload,
        FRAME,
        WAIT_TIMEOUT,
    )
    .expect("a registry-connected real GPU write");
    for line in probe.report_lines() {
        println!("{line}");
    }

    let graphics_after = graphics
        .completed_value()
        .expect("graphics fence after copy signals");
    let compute_after = compute
        .completed_value()
        .expect("compute fence after copy signals");
    let copy_after = copy
        .completed_value()
        .expect("copy fence after copy signals");
    println!(
        "graphics_fence_before={graphics_before} after={graphics_after} class=measured source=queue-local-fence"
    );
    println!(
        "compute_fence_before={compute_before} after={compute_after} class=measured source=queue-local-fence"
    );
    println!(
        "copy_fence_before={copy_before} after={copy_after} class=measured source=queue-local-fence"
    );
    println!(
        "other_queue_fences_unchanged={} class=measured source=queue-local-fence",
        graphics_before == graphics_after && compute_before == compute_after
    );

    let provider_lines = registry
        .with_backing(|provider| provider.report_lines())
        .expect("provider report");
    for line in provider_lines {
        println!("backing_{line}");
    }
    let ledger = registry.ledger(0);
    println!(
        "ledger_tracked_committed_bytes={} class=measured source=registry-ledger",
        ledger.committed
    );
    println!(
        "ledger_occupied_bytes={} class=measured source=registry-ledger",
        ledger.occupied
    );
    println!(
        "ledger_authoritative_bytes={} class=measured source=registry-ledger",
        ledger.authoritative
    );
    println!(
        "ledger_safely_reclaimable_bytes={} class=derived source=registry-ledger",
        ledger.safely_reclaimable
    );

    let after = device
        .query_video_memory()
        .expect("after-registry-gpu memory query");
    print_video_memory_stage("after_registry_gpu_resources_live", &after);
    println!(
        "dedicated_current_usage_delta_registry_gpu_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_registry_gpu_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");

    assert!(probe.equality);
    assert_eq!(probe.resource_bytes, BYTES);
    assert_eq!(probe.verified_bytes, BYTES);
    assert_eq!(probe.first_fence_observed, probe.first_fence_value);
    assert_eq!(probe.second_fence_observed, probe.second_fence_value);
    assert_eq!(probe.fences_before, 0);
    assert_eq!(probe.fences_after_submit, 2);
    assert_eq!(probe.fences_after_complete, 0);
    assert_eq!(probe.claim_count, 1);
    assert_eq!(probe.reclaimed_bytes, BYTES);
    assert!(probe.stale_reclaim_rejected);
    assert_eq!(graphics_before, graphics_after);
    assert_eq!(compute_before, compute_after);
    assert_eq!(copy_after, 2);
}

/// Standalone runtime integration of hardware-informed AutoTune, the native
/// frame loop, submission settlement, registry-owned GPU work, present policy,
/// measured previous-frame timing, and fail-closed gate sampling. No swap chain,
/// game process, FG proxy, settings write, readiness touch, or deploy is used.
pub fn run_hw_runtime() {
    const FRAMES: u64 = 32;
    const PAYLOAD_BYTES: Bytes = 4096;
    const HISTORY: usize = 64;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);

    println!("run_id=hw-runtime-probe-v1");
    println!("classification=measured-hardware-runtime-and-derived-policy");
    println!("authorization=explicit-standalone-real-d3d12");
    println!("scope=frame-loop-over-registry-owned-gpu-work; no game/deploy");
    println!("native_frames_requested={FRAMES} class=policy-input");
    println!("payload_bytes_per_frame={PAYLOAD_BYTES} class=policy-input");
    println!("native_ms_source=previous-measured-frame-wall-after-warmup class=contract");
    println!("present_timing_fields=unavailable class=unavailable");
    println!("fg_capability=false class=unavailable source=no-streamline-or-fsr-proxy");
    println!("streamline_fsr_attached=false class=fact");
    println!("displayed_fps_measured=unavailable class=unavailable");
    println!("gate_observation_rule=measured-or-derived-only; unavailable-fails-closed");
    println!("gameplay_fps_claim=false class=contract");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }
    let copy =
        create_command_queue(&device.device, QueueKind::Copy).expect("a real copy command queue");
    for line in copy.report_lines() {
        println!("copy_{line}");
    }

    let logical = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    let mut profile = HardwareProfile::conservative();
    profile.physical_cores = 0;
    profile.logical_threads = logical;
    profile.system_ram = 0;
    profile.gpu_name = device.info.adapter.description.clone();
    profile.gpu_architecture.clear();
    profile.dedicated_vram = device.info.adapter.dedicated_video_memory;
    profile.rebar = false;
    profile.shader_model.clear();
    profile.wave_size = 0;
    println!(
        "profile_logical_threads={} class=measured source=available_parallelism",
        profile.logical_threads
    );
    println!("profile_physical_cores=unavailable class=unavailable");
    println!("profile_system_ram=unavailable class=unavailable");
    println!(
        "profile_gpu_name={} class=measured source=dxgi_adapter_desc1",
        profile.gpu_name
    );
    println!(
        "profile_dedicated_vram_bytes={} class=measured source=dxgi-adapter-capacity-not-usage",
        profile.dedicated_vram
    );
    println!("profile_fg_capability=unavailable class=unavailable");

    let plan = recommended_plan(&profile, false);
    println!(
        "autotune_preset={} class=derived source=hardware-informed-policy",
        plan.preset.label()
    );
    println!(
        "autotune_console={} render_width={} display_width={} upscale={} class=derived source=policy",
        plan.console.label(),
        plan.render_width,
        plan.display_width,
        plan.upscale.label()
    );
    println!(
        "autotune_framegen={} native_cap_fps={} frame_multiplier={} displayed_target_fps={} class=derived source=policy-not-measurement",
        plan.framegen.label(),
        plan.native_cap_fps,
        plan.frame_multiplier,
        plan.displayed_fps()
    );
    println!(
        "autotune_committed_budget_bytes={} shared_budget_bytes={} upload_ring_bytes={} class=derived source=policy",
        plan.committed_budget, plan.shared_budget, plan.upload_ring_bytes
    );

    let mut frame_loop = FrameLoop::new(&profile, plan, HISTORY).expect("a bounded frame loop");
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let payload: Vec<u8> = (0u64..PAYLOAD_BYTES)
        .map(|index| ((index.wrapping_mul(37).wrapping_add(11)) % 251) as u8)
        .collect();

    let before = device
        .query_video_memory()
        .expect("before-runtime memory query");
    print_video_memory_stage("before_runtime", &before);

    let warmup = submit_registry_gpu_frame(
        &device.device,
        &registry,
        &copy,
        RegistryGpuFrameRequest {
            resource_id: 9000,
            payload: &payload,
            serial: 1,
            frame: 0,
            timeout: WAIT_TIMEOUT,
        },
    )
    .expect("a measured warm-up registry frame");
    assert!(warmup.equality);
    let mut last_native_ms = warmup.total_wall_ms;

    let mut real_frames = Vec::with_capacity(FRAMES as usize);
    let mut growth_samples = Vec::with_capacity(FRAMES as usize);
    let mut frame_wall_ms = Vec::with_capacity(FRAMES as usize);
    let mut cpu_prepare_ms = Vec::with_capacity(FRAMES as usize);
    for frame in 1..=FRAMES {
        let started = Instant::now();
        let serial = frame.saturating_add(1);
        let cpu_started = Instant::now();
        let outcome = frame_loop
            .run_native_frame(FrameLoopInput {
                frame: FrameId::new(frame),
                fence_queue: QueueId::COPY,
                fence_serial: FenceSerial::new(serial),
                items: vec![SubmitItem {
                    resource: ResourceId::new(8000 + frame),
                    queue: QueueId::COPY,
                    bytes: PAYLOAD_BYTES,
                }],
                native_ms: last_native_ms,
                present_timing: PresentTiming {
                    present_to_record_us: None,
                    present_to_submit_us: None,
                    tail_us: None,
                    card_wait_us: None,
                },
            })
            .expect("a native frame in the runtime model");
        assert_eq!(outcome.batch.frame, FrameId::new(frame));
        assert_eq!(
            outcome.batch.fence,
            Fence::new(QueueId::COPY, FenceSerial::new(serial))
        );
        assert_eq!(outcome.present.native_frame, FrameId::new(frame));
        assert_eq!(outcome.present.present_fence, outcome.batch.fence);
        assert!(outcome.present.timing.present_to_record_us.is_none());
        let frame_cpu_prepare_ms = ms(cpu_started.elapsed());
        cpu_prepare_ms.push(frame_cpu_prepare_ms);

        let real = submit_registry_gpu_frame(
            &device.device,
            &registry,
            &copy,
            RegistryGpuFrameRequest {
                resource_id: 8000 + frame,
                payload: &payload,
                serial,
                frame,
                timeout: WAIT_TIMEOUT,
            },
        )
        .expect("a registry-owned real GPU frame");
        assert!(real.equality);
        assert_eq!(real.fence_value, serial);
        assert_eq!(real.fence_observed, serial);
        assert_eq!(real.fences_after_complete, 0);
        assert_eq!(real.claim_count, 1);
        assert_eq!(real.reclaimed_bytes, PAYLOAD_BYTES);
        assert!(real.stale_reclaim_rejected);

        let settled = frame_loop
            .settle_head(outcome.batch.fence)
            .expect("head-of-flight settlement");
        assert_eq!(settled, outcome.batch);
        assert!(matches!(
            frame_loop.evaluate_gate(None),
            GateStatus::Unavailable
        ));

        let wall_ms = ms(started.elapsed());
        frame_wall_ms.push(wall_ms);
        last_native_ms = wall_ms;
        real_frames.push(real);
        let live = registry.ledger(0);
        growth_samples.push((live.committed, live.occupied, live.authoritative));
    }

    let loop_stats = frame_loop.stats();
    let submission = frame_loop.submission_stats();
    let present = frame_loop.present_stats();
    let frames = frame_loop.frame_stats().clone();
    let min_wall = frame_wall_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let max_wall = frame_wall_ms.iter().copied().fold(0.0_f64, f64::max);
    let equality_count = real_frames.iter().filter(|frame| frame.equality).count();
    let observed_count = real_frames
        .iter()
        .filter(|frame| frame.fence_observed == frame.fence_value)
        .count();
    let stale_rejected = real_frames
        .iter()
        .filter(|frame| frame.stale_reclaim_rejected)
        .count();
    let reclaimed: Bytes = real_frames
        .iter()
        .fold(0, |sum, frame| sum.saturating_add(frame.reclaimed_bytes));
    let min_gpu = real_frames
        .iter()
        .map(|frame| frame.gpu_wall_ms)
        .fold(f64::INFINITY, f64::min);
    let max_gpu = real_frames
        .iter()
        .map(|frame| frame.gpu_wall_ms)
        .fold(0.0_f64, f64::max);
    let min_total = real_frames
        .iter()
        .map(|frame| frame.total_wall_ms)
        .fold(f64::INFINITY, f64::min);
    let max_total = real_frames
        .iter()
        .map(|frame| frame.total_wall_ms)
        .fold(0.0_f64, f64::max);
    let min_copy_back = real_frames
        .iter()
        .map(|frame| frame.copy_back_wall_ms)
        .fold(f64::INFINITY, f64::min);
    let max_copy_back = real_frames
        .iter()
        .map(|frame| frame.copy_back_wall_ms)
        .fold(0.0_f64, f64::max);
    let max_live_committed = growth_samples
        .iter()
        .map(|sample| sample.0)
        .max()
        .unwrap_or(0);
    let max_live_occupied = growth_samples
        .iter()
        .map(|sample| sample.1)
        .max()
        .unwrap_or(0);
    let max_live_authoritative = growth_samples
        .iter()
        .map(|sample| sample.2)
        .max()
        .unwrap_or(0);
    let growth_observed = growth_samples.iter().enumerate().any(|(index, sample)| {
        let (committed, occupied, authoritative) = *sample;
        if committed > 0 || occupied > 0 || authoritative > 0 {
            return true;
        }
        if index == 0 {
            return false;
        }
        let previous = growth_samples[index - 1];
        committed > previous.0 || occupied > previous.1 || authoritative > previous.2
    });
    let max_cpu_prepare = cpu_prepare_ms.iter().copied().fold(0.0_f64, f64::max);
    let sum_wall_ms: f64 = frame_wall_ms.iter().sum();
    let derived_native_fps = if sum_wall_ms > 0.0 {
        (FRAMES as f64 * 1000.0 / sum_wall_ms).round() as u32
    } else {
        0
    };

    println!(
        "runtime_native_frames_run={} class=measured source=frame-loop-stats",
        loop_stats.run_native_frames
    );
    println!(
        "runtime_native_samples_recorded={} class=measured source=previous-frame-wall",
        loop_stats.recorded_native_samples
    );
    println!(
        "runtime_native_p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} class=measured source=previous-frame-wall",
        frames.p50(),
        frames.p95(),
        frames.p99(),
        frames.max()
    );
    println!(
        "runtime_frame_wall_range_ms={:.3}-{:.3} class=measured source=std_instant",
        min_wall, max_wall
    );
    println!(
        "runtime_long_frames_50ms={} 100ms={} 250ms={} 500ms={} 1000ms={} class=measured source=previous-frame-wall",
        frames.count_at_least(0),
        frames.count_at_least(1),
        frames.count_at_least(2),
        frames.count_at_least(3),
        frames.count_at_least(4)
    );
    println!(
        "runtime_submission_submitted={} completed={} in_flight={} rejected={} class=measured source=submission-stats",
        submission.submitted_batches,
        submission.completed_batches,
        submission.in_flight,
        submission.rejected_submissions
    );
    println!(
        "runtime_settled_batches={} rejected_settlements={} class=measured source=frame-loop-stats",
        loop_stats.settled_batches, loop_stats.rejected_settlements
    );
    println!(
        "runtime_present_native={} displayed_policy={} fg_inputs={} pending={} class=derived source=present-policy-not-measured-fg",
        present.native_presents,
        present.displayed_frames,
        present.fg_presents,
        present.pending_inputs
    );
    println!("runtime_actual_displayed_frames=unavailable class=unavailable");
    println!(
        "runtime_gpu_equality={}/{} observed_fences={}/{} stale_reclaims_rejected={}/{} class=measured source=mapped-readback-and-generation-revalidation",
        equality_count, FRAMES, observed_count, FRAMES, stale_rejected, FRAMES
    );
    println!(
        "runtime_reclaimed_bytes={} class=measured source=claim-finalize-not-os-release",
        reclaimed
    );
    println!(
        "runtime_gpu_wall_range_ms={:.3}-{:.3} total_wall_range_ms={:.3}-{:.3} class=measured source=std_instant",
        min_gpu, max_gpu, min_total, max_total
    );
    println!(
        "runtime_copy_back_wall_range_ms={:.3}-{:.3} class=measured source=std-instant-after-queue-fence",
        min_copy_back, max_copy_back
    );
    println!(
        "runtime_growth_window_samples={} max_live_committed={} max_live_occupied={} max_live_authoritative={} class=measured source=registry-ledger-per-frame",
        growth_samples.len(),
        max_live_committed,
        max_live_occupied,
        max_live_authoritative
    );
    println!(
        "runtime_growth_observed={} class=derived source=registry-live-window",
        growth_observed
    );

    let provider_lines = registry
        .with_backing(|provider| provider.report_lines())
        .expect("provider report");
    for line in provider_lines {
        println!("runtime_backing_{line}");
    }
    let ledger = registry.ledger(0);
    println!(
        "runtime_ledger_committed={} occupied={} authoritative={} class=measured source=registry-ledger",
        ledger.committed, ledger.occupied, ledger.authoritative
    );

    let after = device
        .query_video_memory()
        .expect("after-runtime memory query");
    print_video_memory_stage("after_runtime_resources_live", &after);
    println!(
        "dedicated_current_usage_delta_runtime_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_runtime_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");

    let observation = GateObservation {
        committed: GateField::measured(ledger.committed, "registry-ledger"),
        shared_gpu: GateField::measured(
            after.shared.current_usage,
            "dxgi-process-scoped-runtime-live",
        ),
        cpu_prepare_ms: GateField::derived(
            max_cpu_prepare.ceil() as u64,
            "std-instant-frame-loop-cpu-ceil",
        ),
        gpu_idle_ms: GateField::unavailable("no-gpu-timestamp-query"),
        native_fps: GateField::derived(derived_native_fps, "previous-frame-wall-derived"),
        displayed_fps: GateField::unavailable("no-streamline-or-fsr-proxy"),
        p99_ms: GateField::derived(frames.p99().ceil() as u64, "native-frame-stats-ceil"),
        p999_ms: GateField::derived(frames.p99_9().ceil() as u64, "native-frame-stats-ceil"),
        copy_back_ms: GateField::derived(
            max_copy_back.ceil() as u64,
            "mapped-readback-cpu-wall-after-fence-ceil",
        ),
        refresh_ms: GateField::unavailable("no-swap-chain-in-runtime-loop"),
        freezes: GateField::derived(frames.count_at_least(4), "native-1000ms-frame-count"),
        corruption: GateField::measured(
            equality_count != FRAMES as usize,
            "mapped-readback-equality",
        ),
        unbounded_growth: GateField::derived(growth_observed, "registry-live-ledger-window"),
    };
    for line in observation.report_lines() {
        println!("{line}");
    }
    let gate_result = frame_loop.evaluate_gate_observation(observation.clone());
    for line in gate_result.report_lines() {
        println!("{line}");
    }
    let gate_stats = frame_loop.stats();
    println!(
        "runtime_gate_evaluations={} unavailable={} incomplete={} failures={} class=measured source=frame-loop-gate",
        gate_stats.gate_evaluations,
        gate_stats.gate_unavailable,
        gate_stats.gate_incomplete_observations,
        gate_stats.gate_failures
    );

    assert_eq!(loop_stats.run_native_frames, FRAMES);
    assert_eq!(loop_stats.recorded_native_samples, FRAMES);
    assert_eq!(loop_stats.rejected_native_frames, 0);
    assert_eq!(submission.submitted_batches, FRAMES);
    assert_eq!(submission.completed_batches, FRAMES);
    assert_eq!(submission.in_flight, 0);
    assert_eq!(submission.rejected_submissions, 0);
    assert_eq!(loop_stats.settled_batches, FRAMES);
    assert_eq!(loop_stats.rejected_settlements, 0);
    assert_eq!(present.native_presents, FRAMES);
    assert_eq!(gate_stats.gate_evaluations, 0);
    assert_eq!(gate_stats.gate_unavailable, FRAMES.saturating_add(1));
    assert_eq!(gate_stats.gate_incomplete_observations, 1);
    assert_eq!(gate_stats.gate_failures, 0);
    assert!(!gate_result.complete);
    assert!(gate_result.sample.is_none());
    assert_eq!(
        gate_result.missing_fields,
        vec!["gpu_idle_ms", "displayed_fps", "refresh_ms"]
    );
    assert_eq!(equality_count, FRAMES as usize);
    assert_eq!(observed_count, FRAMES as usize);
    assert_eq!(stale_rejected, FRAMES as usize);
    assert_eq!(reclaimed, FRAMES.saturating_mul(PAYLOAD_BYTES));
    assert!(!growth_observed);
}

/// Standalone native/display boundary probe. It correlates one FrameLoop native
/// frame with one real hidden-window present, keeps proxy FG intents in memory,
/// and never claims a Streamline/FSR frame or a gameplay displayed frame.
pub fn run_hw_runtime_present() {
    const FRAMES: u64 = 32;
    const PAYLOAD_BYTES: Bytes = 4096;
    const HISTORY: usize = 64;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(2);
    const GRAPHICS_FENCE_BASE: u64 = 1000;
    const CLEAR_COLOR: [f32; 4] = [0.02, 0.04, 0.08, 1.0];

    println!("run_id=hw-runtime-present-probe-v1");
    println!("classification=measured-hardware-present-and-derived-policy");
    println!("authorization=explicit-standalone-real-d3d12-and-dxgi");
    println!("scope=frame-loop-over-registry-gpu-work-with-hidden-swap-chain; no game/deploy");
    println!("native_frames_requested={FRAMES} class=policy-input");
    println!("payload_bytes_per_frame={PAYLOAD_BYTES} class=policy-input");
    println!("native_ms_source=previous-measured-frame-wall-after-warmup class=contract");
    println!("present_timing_fields=unavailable class=unavailable");
    println!("fg_kind=policy-proxy-only class=contract");
    println!("streamline_fsr_attached=false class=fact");
    println!("displayed_fps_source=unavailable-without-game-proxy class=contract");
    println!("actual_displayed_frames=unavailable class=unavailable");
    println!("displayed_fps_measured=unavailable class=unavailable");
    println!("gate_observation_rule=measured-or-derived-only; unavailable-fails-closed");
    println!("gameplay_fps_claim=false class=contract");

    let device = detect_device().expect("a real hardware D3D12 device");
    for line in device.info.report_lines() {
        println!("{line}");
    }
    let copy =
        create_command_queue(&device.device, QueueKind::Copy).expect("a real copy command queue");
    let graphics = create_command_queue(&device.device, QueueKind::Graphics)
        .expect("a real graphics command queue");
    for line in copy.report_lines() {
        println!("copy_{line}");
    }
    for line in graphics.report_lines() {
        println!("graphics_{line}");
    }

    let logical = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    let mut profile = HardwareProfile::conservative();
    profile.physical_cores = 0;
    profile.logical_threads = logical;
    profile.system_ram = 0;
    profile.gpu_name = device.info.adapter.description.clone();
    profile.gpu_architecture.clear();
    profile.dedicated_vram = device.info.adapter.dedicated_video_memory;
    profile.rebar = false;
    profile.shader_model.clear();
    profile.wave_size = 0;
    println!(
        "profile_logical_threads={} class=measured source=available_parallelism",
        profile.logical_threads
    );
    println!("profile_physical_cores=unavailable class=unavailable");
    println!("profile_system_ram=unavailable class=unavailable");
    println!(
        "profile_gpu_name={} class=measured source=dxgi_adapter_desc1",
        profile.gpu_name
    );
    println!(
        "profile_dedicated_vram_bytes={} class=measured source=dxgi-adapter-capacity-not-usage",
        profile.dedicated_vram
    );
    println!("profile_fg_capability=unavailable class=unavailable");

    let plan = recommended_plan(&profile, false);
    println!(
        "autotune_preset={} class=derived source=hardware-informed-policy",
        plan.preset.label()
    );
    println!(
        "autotune_console={} render_width={} display_width={} upscale={} class=derived source=policy",
        plan.console.label(),
        plan.render_width,
        plan.display_width,
        plan.upscale.label()
    );
    println!(
        "autotune_framegen={} native_cap_fps={} frame_multiplier={} displayed_target_fps={} class=derived source=policy-not-measurement",
        plan.framegen.label(),
        plan.native_cap_fps,
        plan.frame_multiplier,
        plan.displayed_fps()
    );

    let mut frame_loop = FrameLoop::new(&profile, plan, HISTORY).expect("a bounded frame loop");
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let payload: Vec<u8> = (0u64..PAYLOAD_BYTES)
        .map(|index| ((index.wrapping_mul(37).wrapping_add(11)) % 251) as u8)
        .collect();

    let before = device
        .query_video_memory()
        .expect("before-runtime-memory-query");
    print_video_memory_stage("before_runtime_present", &before);

    let warmup = submit_registry_gpu_frame(
        &device.device,
        &registry,
        &copy,
        RegistryGpuFrameRequest {
            resource_id: 9000,
            payload: &payload,
            serial: 1,
            frame: 0,
            timeout: WAIT_TIMEOUT,
        },
    )
    .expect("a measured warm-up registry frame");
    assert!(warmup.equality);
    let mut last_native_ms = warmup.total_wall_ms;

    // The plan carries one display dimension; the hidden probe uses a square
    // window of that policy size. This is not a game display resolution claim.
    let window =
        create_probe_window(plan.display_width, plan.display_width).expect("a hidden probe window");
    let swap_chain = create_swap_chain(
        &window,
        &graphics,
        plan.display_width,
        plan.display_width,
        2,
    )
    .expect("a real standalone swap chain");
    for line in swap_chain.report_lines() {
        println!("runtime_{line}");
    }
    let mut present_session = StandalonePresentSession::new(&device.device, &swap_chain)
        .expect("a one-frame present session");
    for line in present_session.report_lines() {
        println!("runtime_{line}");
    }
    let mut display_boundary = DisplayBoundary::new();
    let mut gpu_timing = QueueTimingWindow::new(QueueId::GRAPHICS);
    let mut displayed_timing = DisplayWindow::default();
    let mut frame_stats_samples: Vec<(
        Instant,
        Result<FrameStatisticsSample, victory_reborn_d3d12::DeviceError>,
    )> = Vec::with_capacity(FRAMES as usize);

    let mut real_frames = Vec::with_capacity(FRAMES as usize);
    let mut growth_samples = Vec::with_capacity(FRAMES as usize);
    let mut receipts = Vec::with_capacity(FRAMES as usize);
    let mut frame_wall_ms = Vec::with_capacity(FRAMES as usize);
    let mut cpu_prepare_ms = Vec::with_capacity(FRAMES as usize);
    for frame in 1..=FRAMES {
        let started = Instant::now();
        let serial = frame.saturating_add(1);
        let cpu_started = Instant::now();
        let outcome = frame_loop
            .run_native_frame(FrameLoopInput {
                frame: FrameId::new(frame),
                fence_queue: QueueId::COPY,
                fence_serial: FenceSerial::new(serial),
                items: vec![SubmitItem {
                    resource: ResourceId::new(8000 + frame),
                    queue: QueueId::COPY,
                    bytes: PAYLOAD_BYTES,
                }],
                native_ms: last_native_ms,
                present_timing: PresentTiming {
                    present_to_record_us: None,
                    present_to_submit_us: None,
                    tail_us: None,
                    card_wait_us: None,
                },
            })
            .expect("a native frame in the runtime model");
        assert_eq!(outcome.batch.frame, FrameId::new(frame));
        assert_eq!(
            outcome.batch.fence,
            Fence::new(QueueId::COPY, FenceSerial::new(serial))
        );
        assert_eq!(outcome.present.native_frame, FrameId::new(frame));
        assert_eq!(outcome.present.present_fence, outcome.batch.fence);
        assert!(outcome.present.timing.present_to_record_us.is_none());
        cpu_prepare_ms.push(ms(cpu_started.elapsed()));

        let real = submit_registry_gpu_frame(
            &device.device,
            &registry,
            &copy,
            RegistryGpuFrameRequest {
                resource_id: 8000 + frame,
                payload: &payload,
                serial,
                frame,
                timeout: WAIT_TIMEOUT,
            },
        )
        .expect("a registry-owned real GPU frame");
        assert!(real.equality);
        assert_eq!(real.fence_value, serial);
        assert_eq!(real.fence_observed, serial);
        assert_eq!(real.fences_after_complete, 0);
        assert_eq!(real.claim_count, 1);
        assert_eq!(real.reclaimed_bytes, PAYLOAD_BYTES);
        assert!(real.stale_reclaim_rejected);

        let settled = frame_loop
            .settle_head(outcome.batch.fence)
            .expect("head-of-flight settlement");
        assert_eq!(settled, outcome.batch);
        assert!(matches!(
            frame_loop.evaluate_gate(None),
            GateStatus::Unavailable
        ));

        let submission_before = frame_loop.submission_stats();
        let intents = display_boundary
            .accept(outcome.present)
            .expect("accepted native/display boundary plan");
        let submission_after = frame_loop.submission_stats();
        assert_eq!(submission_after, submission_before);
        assert_eq!(
            intents.len(),
            usize::try_from(plan.frame_multiplier).unwrap_or(0)
        );
        assert_eq!(intents[0].kind, DisplayKind::Native);
        assert!(
            intents[1..]
                .iter()
                .all(|intent| intent.kind == DisplayKind::FramegenProxy)
        );
        assert!(
            intents
                .iter()
                .all(|intent| intent.fence == outcome.batch.fence)
        );

        let graphics_serial = GRAPHICS_FENCE_BASE.saturating_add(frame);
        let copy_before = copy.completed_value().expect("copy fence before present");
        let graphics_before = graphics
            .completed_value()
            .expect("graphics fence before present");
        assert!(graphics_before < graphics_serial);
        let receipt = present_session
            .present_one(
                &swap_chain,
                &graphics,
                PresentFrameRequest {
                    native_frame: frame,
                    fence_value: graphics_serial,
                    clear_color: CLEAR_COLOR,
                    timeout: WAIT_TIMEOUT,
                },
            )
            .expect("one standalone present correlated with this native frame");
        assert_eq!(receipt.native_frame, frame);
        assert_eq!(receipt.fence_value, graphics_serial);
        assert_eq!(receipt.fence_observed, graphics_serial);
        let copy_after = copy.completed_value().expect("copy fence after present");
        let graphics_after = graphics
            .completed_value()
            .expect("graphics fence after present");
        assert_eq!(copy_after, copy_before);
        assert_eq!(graphics_after, graphics_serial);

        let timestamps = receipt.gpu_timestamps.map(|sample| QueueTimingSample {
            frame: FrameId::new(frame),
            fence: Fence::new(QueueId::GRAPHICS, FenceSerial::new(receipt.fence_value)),
            begin: sample.begin,
            end: sample.end,
            frequency_hz: sample.frequency_hz,
        });
        if let Err(reason) = gpu_timing.observe(timestamps) {
            println!(
                "runtime_gpu_timestamp_unavailable_frame={frame} reason={reason} class=unavailable"
            );
        }
        if let Some(sample) = receipt.gpu_timestamps {
            println!(
                "runtime_gpu_timestamp_frame={frame} queue=graphics fence={} begin={} end={} frequency_hz={} class=measured source=d3d12-timestamp-query-after-queue-fence",
                receipt.fence_value, sample.begin, sample.end, sample.frequency_hz
            );
        }
        let statistics = swap_chain.frame_statistics();
        let display_sample = statistics.as_ref().ok().map(|sample| DisplaySample {
            present_id: sample.present_count,
            present_refresh: sample.present_refresh_count,
            sync_refresh: sample.sync_refresh_count,
            sync_qpc: sample.sync_qpc_time,
            qpc_frequency_hz: sample.qpc_frequency_hz,
        });
        // This entry point owns a hidden probe window, never a game/FG proxy.
        let _display_unavailable = displayed_timing.observe(display_sample, false);
        frame_stats_samples.push((Instant::now(), statistics));

        let wall_ms = ms(started.elapsed());
        frame_wall_ms.push(wall_ms);
        last_native_ms = wall_ms;
        real_frames.push(real);
        receipts.push(receipt);
        let live = registry.ledger(0);
        growth_samples.push((live.committed, live.occupied, live.authoritative));
    }

    let loop_stats = frame_loop.stats();
    let submission = frame_loop.submission_stats();
    let present = frame_loop.present_stats();
    let frames = frame_loop.frame_stats().clone();
    let display_stats = display_boundary.stats();
    let stats_sample_count = frame_stats_samples
        .iter()
        .filter(|(_, stats)| stats.is_ok())
        .count();
    for line in gpu_timing.report_lines() {
        println!("runtime_{line}");
    }
    println!(
        "runtime_display_observer_unavailable_samples={} class=measured source=hidden-window-display-observer",
        displayed_timing.unavailable
    );
    println!(
        "runtime_standalone_display_fps={} class=unavailable source=hidden-window-no-display-evidence",
        displayed_timing
            .standalone_fps()
            .map(|fps| fps.to_string())
            .unwrap_or_else(|| "unavailable".to_string())
    );
    let first_stats = frame_stats_samples
        .iter()
        .find_map(|(at, stats)| stats.as_ref().ok().map(|stats| (*at, *stats)));
    let last_stats = frame_stats_samples
        .iter()
        .rev()
        .find_map(|(at, stats)| stats.as_ref().ok().map(|stats| (*at, *stats)));
    // PresentCount identifies the last presented image; skipped present IDs
    // prevent its delta from proving a count of distinct displayed frames.
    // PresentRefreshCount is a vblank ordinal, not an image count. In addition,
    // this hidden standalone window is not the game/FG proxy required by the
    // interface contract. Neither rate is promoted into the displayed-FPS gate.
    let displayed_fps_source = "standalone-hidden-window-no-game-or-fg-proxy";
    let derived_presented_fps = match (first_stats, last_stats) {
        (Some((first_at, first)), Some((last_at, last)))
            if stats_sample_count == FRAMES as usize
                && last_at > first_at
                && last.present_count > first.present_count =>
        {
            let present_delta = last.present_count.saturating_sub(first.present_count);
            let elapsed = last_at.duration_since(first_at).as_secs_f64();
            let fps = (f64::from(present_delta) / elapsed).round() as u32;
            if fps > 0 {
                Some((present_delta, fps))
            } else {
                None
            }
        }
        _ => None,
    };
    println!(
        "runtime_dxgi_stats_samples={} class=measured source=dxgi-swap-chain-get-frame-statistics",
        stats_sample_count
    );
    println!(
        "runtime_dxgi_stats_errors={} class=measured source=dxgi-swap-chain-get-frame-statistics",
        frame_stats_samples.len() - stats_sample_count
    );
    for (_, stats) in &frame_stats_samples {
        if let Err(error) = stats {
            println!(
                "runtime_dxgi_stats_error={} class=measured source=dxgi-swap-chain-get-frame-statistics",
                error
            );
        }
    }
    if let Some((_, first)) = first_stats {
        for line in first.report_lines() {
            println!("runtime_dxgi_first_{line}");
        }
    }
    if let Some((_, last)) = last_stats {
        for line in last.report_lines() {
            println!("runtime_dxgi_last_{line}");
        }
    }
    match derived_presented_fps {
        Some((delta, _)) => println!(
            "runtime_dxgi_present_id_delta={} class=derived source=dxgi-swap-chain-get-frame-statistics",
            delta
        ),
        None => println!(
            "runtime_dxgi_present_id_delta=unavailable class=unavailable source=dxgi-statistics-missing-or-not-advancing"
        ),
    }
    match derived_presented_fps {
        Some((_, fps)) => println!(
            "runtime_observed_present_id_rate_hz={} class=derived source=dxgi-present-id-delta-over-observer-wall-not-displayed-fps",
            fps
        ),
        None => println!(
            "runtime_observed_present_id_rate_hz=unavailable class=unavailable source=dxgi-statistics-missing-or-not-advancing"
        ),
    }
    println!(
        "runtime_derived_displayed_fps=unavailable class=unavailable source={}",
        displayed_fps_source
    );
    let min_wall = frame_wall_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let max_wall = frame_wall_ms.iter().copied().fold(0.0_f64, f64::max);
    let equality_count = real_frames.iter().filter(|frame| frame.equality).count();
    let observed_count = real_frames
        .iter()
        .filter(|frame| frame.fence_observed == frame.fence_value)
        .count();
    let stale_rejected = real_frames
        .iter()
        .filter(|frame| frame.stale_reclaim_rejected)
        .count();
    let reclaimed: Bytes = real_frames
        .iter()
        .fold(0, |sum, frame| sum.saturating_add(frame.reclaimed_bytes));
    let min_present_wall = receipts
        .iter()
        .map(|receipt| receipt.present_wall_ms)
        .fold(f64::INFINITY, f64::min);
    let max_present_wall = receipts
        .iter()
        .map(|receipt| receipt.present_wall_ms)
        .fold(0.0_f64, f64::max);
    let min_copy_back = real_frames
        .iter()
        .map(|frame| frame.copy_back_wall_ms)
        .fold(f64::INFINITY, f64::min);
    let max_copy_back = real_frames
        .iter()
        .map(|frame| frame.copy_back_wall_ms)
        .fold(0.0_f64, f64::max);
    let max_live_committed = growth_samples
        .iter()
        .map(|sample| sample.0)
        .max()
        .unwrap_or(0);
    let max_live_occupied = growth_samples
        .iter()
        .map(|sample| sample.1)
        .max()
        .unwrap_or(0);
    let max_live_authoritative = growth_samples
        .iter()
        .map(|sample| sample.2)
        .max()
        .unwrap_or(0);
    let growth_observed = growth_samples.iter().enumerate().any(|(index, sample)| {
        let (committed, occupied, authoritative) = *sample;
        if committed > 0 || occupied > 0 || authoritative > 0 {
            return true;
        }
        if index == 0 {
            return false;
        }
        let previous = growth_samples[index - 1];
        committed > previous.0 || occupied > previous.1 || authoritative > previous.2
    });
    let max_cpu_prepare = cpu_prepare_ms.iter().copied().fold(0.0_f64, f64::max);
    let sum_wall_ms: f64 = frame_wall_ms.iter().sum();
    let derived_native_fps = if sum_wall_ms > 0.0 {
        (FRAMES as f64 * 1000.0 / sum_wall_ms).round() as u32
    } else {
        0
    };

    println!(
        "runtime_native_frames_run={} class=measured source=frame-loop-stats",
        loop_stats.run_native_frames
    );
    println!(
        "runtime_native_p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} class=measured source=previous-frame-wall",
        frames.p50(),
        frames.p95(),
        frames.p99(),
        frames.max()
    );
    println!(
        "runtime_frame_wall_range_ms={:.3}-{:.3} class=measured source=std_instant",
        min_wall, max_wall
    );
    println!(
        "runtime_submission_submitted={} completed={} in_flight={} rejected={} class=measured source=submission-stats",
        submission.submitted_batches,
        submission.completed_batches,
        submission.in_flight,
        submission.rejected_submissions
    );
    println!(
        "runtime_settled_batches={} rejected_settlements={} class=measured source=frame-loop-stats",
        loop_stats.settled_batches, loop_stats.rejected_settlements
    );
    println!(
        "runtime_present_native={} displayed_policy={} fg_inputs={} pending={} class=derived source=present-policy-not-measured-fg",
        present.native_presents,
        present.displayed_frames,
        present.fg_presents,
        present.pending_inputs
    );
    println!(
        "runtime_display_intents_native={} proxy={} rejected={} fence_mismatches={} class=measured source=display-boundary-counters",
        display_stats.native_intents,
        display_stats.proxy_intents,
        display_stats.rejected_frames,
        display_stats.fence_mismatches
    );
    println!(
        "runtime_display_intents_submitted=0 class=measured source=unchanged-submission-stats"
    );
    println!(
        "runtime_standalone_present_calls={} class=measured source=successful-present-calls",
        receipts.len()
    );
    println!(
        "runtime_present_wall_range_ms={:.3}-{:.3} class=measured source=std-instant-per-present",
        min_present_wall, max_present_wall
    );
    println!("runtime_fence_domains=submission=copy,present=graphics class=contract");
    println!("runtime_fence_cross_signal=none class=measured source=completed-value-comparison");
    println!("runtime_streamline_fsr_attached=false class=fact");
    println!("runtime_fg_kind=policy-proxy-only class=contract");
    println!("runtime_actual_displayed_frames=unavailable class=unavailable");
    println!("runtime_displayed_fps_measured=unavailable class=unavailable");
    println!("runtime_gameplay_fps_claim=false class=contract");
    println!(
        "runtime_gpu_equality={}/{} observed_fences={}/{} stale_reclaims_rejected={}/{} class=measured source=mapped-readback-and-generation-revalidation",
        equality_count, FRAMES, observed_count, FRAMES, stale_rejected, FRAMES
    );
    println!(
        "runtime_reclaimed_bytes={} class=measured source=claim-finalize-not-os-release",
        reclaimed
    );
    println!(
        "runtime_copy_back_wall_range_ms={:.3}-{:.3} class=measured source=std-instant-after-queue-fence",
        min_copy_back, max_copy_back
    );
    println!(
        "runtime_growth_window_samples={} max_live_committed={} max_live_occupied={} max_live_authoritative={} class=measured source=registry-ledger-per-frame",
        growth_samples.len(),
        max_live_committed,
        max_live_occupied,
        max_live_authoritative
    );
    println!(
        "runtime_growth_observed={} class=derived source=registry-live-window",
        growth_observed
    );

    let ledger = registry.ledger(0);
    println!(
        "runtime_ledger_committed={} occupied={} authoritative={} class=measured source=registry-ledger",
        ledger.committed, ledger.occupied, ledger.authoritative
    );

    let after = device
        .query_video_memory()
        .expect("after-runtime-memory-query");
    print_video_memory_stage("after_runtime_present_resources_live", &after);
    println!(
        "dedicated_current_usage_delta_runtime_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(
            before.dedicated.current_usage,
            after.dedicated.current_usage
        )
    );
    println!(
        "shared_current_usage_delta_runtime_live_bytes={} class=derived source=after_minus_before",
        delta_bytes(before.shared.current_usage, after.shared.current_usage)
    );
    println!("release_to_baseline_claimed=false class=contract");

    let observation = GateObservation {
        committed: GateField::measured(ledger.committed, "registry-ledger"),
        shared_gpu: GateField::measured(
            after.shared.current_usage,
            "dxgi-process-scoped-runtime-live",
        ),
        cpu_prepare_ms: GateField::derived(
            max_cpu_prepare.ceil() as u64,
            "std-instant-frame-loop-cpu-ceil",
        ),
        gpu_idle_ms: gpu_timing.gpu_idle_gate(),
        native_fps: GateField::derived(derived_native_fps, "previous-frame-wall-derived"),
        displayed_fps: displayed_timing.displayed_fps_gate(),
        p99_ms: GateField::derived(frames.p99().ceil() as u64, "native-frame-stats-ceil"),
        p999_ms: GateField::derived(frames.p99_9().ceil() as u64, "native-frame-stats-ceil"),
        copy_back_ms: GateField::derived(
            max_copy_back.ceil() as u64,
            "mapped-readback-cpu-wall-after-fence-ceil",
        ),
        refresh_ms: GateField::derived(
            max_present_wall.ceil() as u64,
            "dxgi-present-wall-after-gpu-fence-ceil",
        ),
        freezes: GateField::derived(frames.count_at_least(4), "native-1000ms-frame-count"),
        corruption: GateField::measured(
            equality_count != FRAMES as usize,
            "mapped-readback-equality",
        ),
        unbounded_growth: GateField::derived(growth_observed, "registry-live-ledger-window"),
    };
    for line in observation.report_lines() {
        println!("{line}");
    }
    let gate_result = frame_loop.evaluate_gate_observation(observation.clone());
    for line in gate_result.report_lines() {
        println!("{line}");
    }
    let gate_stats = frame_loop.stats();
    println!(
        "runtime_gate_evaluations={} unavailable={} incomplete={} failures={} class=measured source=frame-loop-gate",
        gate_stats.gate_evaluations,
        gate_stats.gate_unavailable,
        gate_stats.gate_incomplete_observations,
        gate_stats.gate_failures
    );

    assert_eq!(loop_stats.run_native_frames, FRAMES);
    assert_eq!(loop_stats.rejected_native_frames, 0);
    assert_eq!(submission.submitted_batches, FRAMES);
    assert_eq!(submission.completed_batches, FRAMES);
    assert_eq!(submission.in_flight, 0);
    assert_eq!(submission.rejected_submissions, 0);
    assert_eq!(loop_stats.settled_batches, FRAMES);
    assert_eq!(loop_stats.rejected_settlements, 0);
    assert_eq!(present.native_presents, FRAMES);
    assert_eq!(display_stats.native_intents, FRAMES);
    assert_eq!(
        display_stats.proxy_intents,
        FRAMES.saturating_mul(u64::from(plan.frame_multiplier.saturating_sub(1)))
    );
    assert_eq!(display_stats.rejected_frames, 0);
    assert_eq!(display_stats.fence_mismatches, 0);
    assert_eq!(receipts.len(), FRAMES as usize);
    assert_eq!(swap_chain.held_back_buffer_count(), 2);
    assert_eq!(gate_stats.gate_evaluations, 0);
    assert_eq!(gate_stats.gate_unavailable, FRAMES.saturating_add(1));
    assert_eq!(gate_stats.gate_incomplete_observations, 1);
    assert_eq!(gate_stats.gate_failures, 0);
    assert!(!gate_result.complete);
    assert!(gate_result.sample.is_none());
    assert_eq!(
        gate_result.missing_fields,
        vec!["gpu_idle_ms", "displayed_fps"]
    );
    assert_eq!(equality_count, FRAMES as usize);
    assert_eq!(observed_count, FRAMES as usize);
    assert_eq!(stale_rejected, FRAMES as usize);
    assert_eq!(reclaimed, FRAMES.saturating_mul(PAYLOAD_BYTES));
    assert!(!growth_observed);
}

/// Exercises the classified run-identity contract. The synthetic binary has no
/// external run context, so every field is explicitly `Unavailable`. No commit,
/// hash, settings, hardware, driver, workload, or gate config is invented.
pub fn run_run_identity() {
    println!("run_id=run-identity-contract-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-memory classification contract; no external context read");
    println!("identity_source=explicitly-unavailable; nothing fabricated");

    let empty = RunIdentity::default();
    println!(
        "run_identity_empty missing={} unavailable={} fully_identified=false",
        empty.missing_fields().len(),
        empty.unavailable_fields().len()
    );

    let source = "bench: no external run context";
    let identity = RunIdentity {
        commit: Some(LabeledValue::unavailable(source)),
        working_tree: Some(LabeledValue::unavailable(source)),
        executable_hash: Some(LabeledValue::unavailable(source)),
        settings: Some(LabeledValue::unavailable(source)),
        hardware: Some(LabeledValue::unavailable(source)),
        driver: Some(LabeledValue::unavailable(source)),
        workload: Some(LabeledValue::unavailable(source)),
        gate_config: Some(LabeledValue::unavailable(source)),
    };

    let counts = identity.class_counts();
    println!(
        "run_identity_unavailable missing={} unavailable={} fully_identified=false counts_total={} measured={} derived={} estimated={} inferred={} unavailable={}",
        identity.missing_fields().len(),
        identity.unavailable_fields().len(),
        counts.total(),
        counts.measured,
        counts.derived,
        counts.estimated,
        counts.inferred,
        counts.unavailable
    );

    assert_eq!(empty.missing_fields().len(), 8);
    assert!(identity.missing_fields().is_empty());
    assert_eq!(identity.unavailable_fields().len(), 8);
    assert!(!identity.is_fully_identified());
    assert_eq!(counts.total(), 8);
    assert_eq!(counts.unavailable, 8);
    assert_eq!(counts.measured, 0);
}

/// Exercises the pure synthetic launcher/handoff model. It consumes an in-process
/// AutoTune plan and frame-loop counters, then reports an in-memory verdict. It
/// never reads settings, changes readiness, starts a process, or deploys.
pub fn run_launcher() {
    println!("run_id=launcher-synthetic-v1");
    println!("classification=measured-synthetic");
    println!(
        "scope=in-memory policy verdict only; no settings/env/readiness/process/deploy writes"
    );
    println!("gate_source=caller-supplied; synthetic passing sample is not a measured gate pass");

    let profile = HardwareProfile::primary_target();
    let plan = recommended_plan(&profile, true);
    let mut dispatcher = FrameLoop::new(&profile, plan, 64).unwrap();
    let total_frames = 16u64;
    let mut batches = Vec::with_capacity(total_frames as usize);

    for frame in 1..=total_frames {
        let outcome = dispatcher
            .run_native_frame(FrameLoopInput {
                frame: FrameId::new(frame),
                fence_queue: QueueId::GRAPHICS,
                fence_serial: FenceSerial::new(frame),
                items: vec![SubmitItem {
                    resource: ResourceId::new(9000 + frame),
                    queue: QueueId::GRAPHICS,
                    bytes: 4096,
                }],
                native_ms: 16.5,
                present_timing: PresentTiming {
                    present_to_record_us: Some(120 + frame),
                    present_to_submit_us: Some(240 + frame),
                    tail_us: Some(80 + frame),
                    card_wait_us: Some(8),
                },
            })
            .unwrap();
        batches.push(outcome.batch);
        if dispatcher.submission_stats().in_flight >= dispatcher.submission_limits().max_in_flight {
            let head_frame = dispatcher.in_flight_frames()[0];
            let head = batches
                .iter()
                .find(|batch| batch.frame == head_frame)
                .expect("in-flight batch is recorded")
                .clone();
            dispatcher.settle_head(head.fence).unwrap();
        }
    }
    while dispatcher.submission_stats().in_flight > 0 {
        let head_frame = dispatcher.in_flight_frames()[0];
        let head = batches
            .iter()
            .find(|batch| batch.frame == head_frame)
            .expect("in-flight batch is recorded")
            .clone();
        dispatcher.settle_head(head.fence).unwrap();
    }

    let mut launcher = LauncherModel::new();
    launcher.expect_preset(plan.preset);
    launcher.select_plan(plan);
    launcher.observe_frame_loop(dispatcher.stats());
    launcher.observe_gate(GateStatus::Unavailable);

    let blocked = launcher.decide();
    assert_eq!(blocked.blocks(), &[LaunchBlock::GateUnavailable]);
    println!(
        "launcher_verdict_unavailable blocked=true blocks=1 gate=unavailable process_started=false"
    );

    // Caller-supplied synthetic gate sample only; not a measured gate pass.
    launcher.observe_gate(GateStatus::Evaluated(Vec::new()));
    let ready = launcher.decide();
    assert!(ready.is_synthetic_ready());
    let LaunchVerdict::SyntheticReady {
        preset,
        plan: ready_plan,
    } = ready
    else {
        panic!("expected synthetic-ready verdict");
    };
    println!(
        "launcher_verdict_synthetic_ready preset={} native_cap={} displayed_cap={} process_started=false settings_written=false readiness_touched=false",
        preset.label(),
        ready_plan.native_cap_fps,
        ready_plan.displayed_fps()
    );

    let stats = launcher.stats();
    println!(
        "launcher_stats decisions={} blocked={} synthetic_ready={} plan_selections={} gate_observations={} frame_observations={}",
        stats.decisions,
        stats.blocked_decisions,
        stats.synthetic_ready_decisions,
        stats.plan_selections,
        stats.gate_observations,
        stats.frame_observations
    );

    assert_eq!(stats.decisions, 2);
    assert_eq!(stats.blocked_decisions, 1);
    assert_eq!(stats.synthetic_ready_decisions, 1);
    assert_eq!(stats.frame_observations, 1);
}

/// Exercises the four-mode AutoTune policy model. This prints source-derived
/// plan values only; no game setting or environment variable is applied.
pub fn run_autotune() {
    println!("run_id=autotune-synthetic-v1");
    println!("classification=source-derived-policy");
    println!("scope=launcher/menu policy model; no settings applied; no game launch");
    println!("budgets=policy-bounds-not-measured-memory");
    println!("fg_capable_input=true");

    let profile = HardwareProfile::primary_target();
    let fg_capable = true;
    let presets = [
        Preset::Quality,
        Preset::Balanced,
        Preset::Performance,
        Preset::DogShit,
    ];

    let plan_at = Instant::now();
    for preset in presets {
        let plan = plan_for_preset(&profile, preset, fg_capable);
        println!(
            "autotune_mode label={} console={} render_width={} display_width={} upscale={} framegen={} native_cap={} displayed_cap={} committed_budget={} shared_budget={} upload_ring={}",
            plan.preset.label(),
            plan.console.label(),
            plan.render_width,
            plan.display_width,
            plan.upscale.label(),
            plan.framegen.label(),
            plan.native_cap_fps,
            plan.displayed_fps(),
            plan.committed_budget,
            plan.shared_budget,
            plan.upload_ring_bytes
        );
        assert_eq!(plan.preset, preset);
        assert_eq!(plan.native_cap_fps, 30);
        assert_eq!(plan.frame_multiplier, 2);
        assert_eq!(plan.displayed_fps(), 60);
    }
    let plan_ms = ms(plan_at.elapsed());

    let recommended = recommend_preset(&profile, fg_capable);
    let plan = recommended_plan(&profile, fg_capable);
    println!(
        "autotune_recommendation preset={} console={} upscale={} framegen={} native_cap={} displayed_cap={}",
        recommended.label(),
        plan.console.label(),
        plan.upscale.label(),
        plan.framegen.label(),
        plan.native_cap_fps,
        plan.displayed_fps()
    );
    println!(
        "autotune_contract modes={} plan_ms={:.3} settings_applied=false",
        presets.len(),
        plan_ms
    );

    assert_eq!(recommended, Preset::Performance);
    assert_eq!(plan.preset, recommended);
    assert_eq!(plan.native_cap_fps, 30);
    assert_eq!(plan.displayed_fps(), 60);
}

/// Exercises native present timing and FG-input separation. Displayed frames
/// are counted by the present planner only; they never open a submission frame.
pub fn run_present() {
    println!("run_id=present-synthetic-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-process present policy; no DXGI/Streamline/swap chain; no game workload");
    println!("timing_source=bench-injected-synthetic; not hardware present timing");
    println!("frame_scope=native_submissions_only; displayed_fg_frames_counted_not_submitted");

    let frames_with_fg = 16u64;
    let frames_without_fg = 1u64;
    let total_frames = frames_with_fg + frames_without_fg;
    let limits = SubmissionLimits::bounded_for_target(256 * 1024);
    let mut queue = SubmissionQueue::new(limits).unwrap();
    let mut planner = PresentPlanner::new(PresentPolicy::bounded_for_target()).unwrap();
    let mut batches = Vec::with_capacity(total_frames as usize);
    let mut peak_in_flight = 0usize;

    let loop_at = Instant::now();
    for frame in 1..=total_frames {
        queue.begin_frame(FrameId::new(frame)).unwrap();
        queue
            .push(SubmitItem {
                resource: ResourceId::new(5000 + frame),
                queue: QueueId::GRAPHICS,
                bytes: 4096,
            })
            .unwrap();
        let batch = queue
            .end_frame(QueueId::GRAPHICS, FenceSerial::new(frame))
            .unwrap();

        if frame <= frames_with_fg {
            planner
                .note_submitted(FramegenInput {
                    frame: FrameId::new(frame),
                    fence: batch.fence,
                })
                .unwrap();
        }
        let plan = planner
            .present_native(
                FrameId::new(frame),
                batch.fence,
                PresentTiming {
                    present_to_record_us: Some(120 + frame),
                    present_to_submit_us: Some(240 + frame),
                    tail_us: Some(80 + frame),
                    card_wait_us: Some(8),
                },
            )
            .unwrap();
        if frame <= frames_with_fg {
            assert!(plan.framegen_active());
            assert_eq!(plan.displayed_frames, 2);
            assert_eq!(
                plan.framegen_input,
                Some(FramegenInput {
                    frame: FrameId::new(frame),
                    fence: batch.fence,
                })
            );
        } else {
            assert!(!plan.framegen_active());
            assert!(plan.cleared_tags);
            assert_eq!(plan.displayed_frames, 1);
        }

        batches.push(batch);
        let queue_stats = queue.stats();
        peak_in_flight = peak_in_flight.max(queue_stats.in_flight);
        if queue_stats.in_flight >= limits.max_in_flight {
            let head_frame = queue.in_flight_frames()[0];
            let head_fence = batches
                .iter()
                .find(|batch| batch.frame == head_frame)
                .expect("in-flight batch is recorded")
                .fence;
            queue.complete(head_fence).unwrap();
        }
    }

    while queue.stats().in_flight > 0 {
        let head_frame = queue.in_flight_frames()[0];
        let head_fence = batches
            .iter()
            .find(|batch| batch.frame == head_frame)
            .expect("in-flight batch is recorded")
            .fence;
        queue.complete(head_fence).unwrap();
    }
    let loop_ms = ms(loop_at.elapsed());

    let fence_order_matched = batches.iter().enumerate().all(|(index, batch)| {
        let expected = index as u64 + 1;
        batch.id == expected
            && batch.frame == FrameId::new(expected)
            && batch.fence == Fence::new(QueueId::GRAPHICS, FenceSerial::new(expected))
    });
    let present_stats = planner.stats();
    let queue_stats = queue.stats();
    let expected_displayed = frames_with_fg * 2 + frames_without_fg;

    println!(
        "present_run native_frames={} fg_frames={} no_fg_frames={} loop_ms={:.3}",
        total_frames, frames_with_fg, frames_without_fg, loop_ms
    );
    println!(
        "present_stats native={} displayed={} fg={} stale_cleared={} rejected_inputs={} pending={}",
        present_stats.native_presents,
        present_stats.displayed_frames,
        present_stats.fg_presents,
        present_stats.stale_inputs_cleared,
        present_stats.rejected_inputs,
        present_stats.pending_inputs
    );
    println!(
        "submission_stats submitted={} completed={} rejected={} peak_in_flight={} in_flight_after={}",
        queue_stats.submitted_batches,
        queue_stats.completed_batches,
        queue_stats.rejected_submissions,
        peak_in_flight,
        queue_stats.in_flight
    );
    println!(
        "present_contract fence_order_matched={} fg_multiplier={} displayed_frames_excluded_from_submission=true",
        fence_order_matched,
        planner.policy().fg_multiplier
    );

    assert_eq!(present_stats.native_presents, total_frames);
    assert_eq!(present_stats.displayed_frames, expected_displayed);
    assert_eq!(present_stats.fg_presents, frames_with_fg);
    assert_eq!(present_stats.stale_inputs_cleared, 0);
    assert_eq!(present_stats.rejected_inputs, 0);
    assert_eq!(present_stats.pending_inputs, 0);
    assert_eq!(queue_stats.submitted_batches, total_frames);
    assert_eq!(queue_stats.completed_batches, total_frames);
    assert_eq!(queue_stats.rejected_submissions, 0);
    assert_eq!(queue_stats.in_flight, 0);
    assert_eq!(peak_in_flight, limits.max_in_flight);
    assert!(fence_order_matched);
}

/// Exercises bounded native-frame submission and submission-order fence
/// settlement. Displayed/FG frames are deliberately excluded: they are not
/// submission frames and never open a queue frame here.
pub fn run_submission() {
    println!("run_id=submission-synthetic-v1");
    println!("classification=measured-synthetic");
    println!("scope=in-process native submission model; no D3D12 device/queue; no game workload");
    println!("frame_scope=native_submissions_only; displayed_fg_frames_excluded");
    println!("fence_source=synthetic; not a hardware fence or DXGI present");

    let native_frames = 64u64;
    let items_per_frame = 4u64;
    let item_bytes = 4096u64;
    let limits = SubmissionLimits::bounded_for_target(256 * 1024);
    let mut queue = SubmissionQueue::new(limits).unwrap();
    let mut batches = Vec::with_capacity(native_frames as usize);
    let mut peak_in_flight = 0usize;

    let submit_at = Instant::now();
    for frame in 1..=native_frames {
        queue.begin_frame(FrameId::new(frame)).unwrap();
        for index in 0..items_per_frame {
            queue
                .push(SubmitItem {
                    resource: ResourceId::new(frame * 100 + index),
                    queue: QueueId::GRAPHICS,
                    bytes: item_bytes,
                })
                .unwrap();
        }
        let batch = queue
            .end_frame(QueueId::GRAPHICS, FenceSerial::new(frame))
            .unwrap();
        batches.push(batch);

        let stats = queue.stats();
        peak_in_flight = peak_in_flight.max(stats.in_flight);
        if stats.in_flight >= limits.max_in_flight {
            let head_frame = queue.in_flight_frames()[0];
            let head_fence = batches
                .iter()
                .find(|batch| batch.frame == head_frame)
                .expect("in-flight batch is recorded")
                .fence;
            queue.complete(head_fence).unwrap();
        }
    }

    while queue.stats().in_flight > 0 {
        let head_frame = queue.in_flight_frames()[0];
        let head_fence = batches
            .iter()
            .find(|batch| batch.frame == head_frame)
            .expect("in-flight batch is recorded")
            .fence;
        queue.complete(head_fence).unwrap();
    }
    let submit_ms = ms(submit_at.elapsed());

    let fence_order_matched = batches.iter().enumerate().all(|(index, batch)| {
        let expected = index as u64 + 1;
        batch.id == expected
            && batch.frame == FrameId::new(expected)
            && batch.fence == Fence::new(QueueId::GRAPHICS, FenceSerial::new(expected))
            && batch.bytes == items_per_frame * item_bytes
    });
    let stats = queue.stats();

    println!(
        "submission_limits max_in_flight={} max_items={} max_bytes={}",
        limits.max_in_flight, limits.max_items_per_frame, limits.max_bytes_per_frame
    );
    println!(
        "submission_run native_frames={} items_per_frame={} item_bytes={} submitted={} completed={} rejected={} peak_in_flight={} submit_ms={:.3}",
        native_frames,
        items_per_frame,
        item_bytes,
        stats.submitted_batches,
        stats.completed_batches,
        stats.rejected_submissions,
        peak_in_flight,
        submit_ms
    );
    println!(
        "submission_contract fence_order_matched={} in_flight_after={} fg_display_frames_excluded=true",
        fence_order_matched, stats.in_flight
    );

    assert_eq!(stats.submitted_batches, native_frames);
    assert_eq!(stats.completed_batches, native_frames);
    assert_eq!(stats.rejected_submissions, 0);
    assert_eq!(stats.in_flight, 0);
    assert_eq!(peak_in_flight, limits.max_in_flight);
    assert_eq!(batches.len() as u64, native_frames);
    assert!(fence_order_matched);
}

pub fn run_phase1() {
    println!("run_id=phase1-synthetic-v2");
    println!("classification=measured-synthetic");
    println!("scope=in-process allocator counters; no DXGI/D3D12 query; no game workload");
    println!("os_committed=unavailable; ledger.unattributed is not attributed");

    let limit = 256 * 1024 * 1024;
    let registry = UnifiedRegistry::new(8, PooledBacking::with_limit(Some(limit)));
    let pressure = pressure();
    let budget = ResidencyBudget {
        dxgi_local_budget: 12 * 1024 * 1024 * 1024,
        fg_reserve: 512 * 1024 * 1024,
        upscale_reserve: 256 * 1024 * 1024,
        render_target_reserve: 1024 * 1024 * 1024,
        transient_reserve: 512 * 1024 * 1024,
    };
    let mut residency = ResidencyTracker::default();

    let sizes = [64u64, 256, 1024, 4096, 65_536, 1024 * 1024];
    let mut owners = Vec::new();
    let declared_at = Instant::now();
    for index in 0..240u64 {
        let size = if index == 0 {
            1024 * 1024
        } else {
            sizes[index as usize % sizes.len()]
        };
        owners.push((declare_owner(&registry, index + 1, size), size));
    }
    let declared_ms = ms(declared_at.elapsed());
    let initial = registry.ledger(0);
    println!(
        "declared_resources={} declared_ms={:.3}",
        owners.len(),
        declared_ms
    );
    println!(
        "after_declare committed={} reserved={} heap_capacity={}",
        initial.committed, initial.reserved, initial.heap_capacity
    );
    assert_eq!(initial.committed, 0);

    let materialise_at = Instant::now();
    for (handle, _) in &owners {
        registry
            .materialise(*handle, FrameId::new(1))
            .expect("materialise owner");
    }
    let materialise_ms = ms(materialise_at.elapsed());
    let committed = registry.ledger(0);
    println!(
        "materialise_ms={:.3} committed={} committed_occupied={} heap_capacity={} slack={}",
        materialise_ms,
        committed.committed,
        committed.committed_occupied,
        committed.heap_capacity,
        committed.committed_slack
    );

    let local_used_proxy = committed.committed;
    for (handle, size) in &owners {
        residency
            .make_resident(handle.id, *size, budget, local_used_proxy)
            .expect("synthetic residency claim");
    }
    let resident = residency.stats();
    println!(
        "residency_resources={} residency_bytes={} local_used_proxy={}",
        resident.resident_resources, resident.resident_bytes, local_used_proxy
    );
    println!(
        "residency_budget mandatory={} streaming_available={}",
        budget.mandatory_reserve(),
        budget.available_for_streaming(local_used_proxy)
    );

    let owner = owners[0].0;
    let mut views = Vec::new();
    for index in 0..32u64 {
        let view = declare_owner(&registry, 1000 + index, 4096);
        registry
            .publish_view(view, owner, index * 4096, FrameId::new(2))
            .expect("publish alias view");
        views.push(view);
    }
    let aliased = registry.ledger(0);
    println!(
        "alias_views={} committed_after_views={} occupied_after_views={} duplicate={}",
        views.len(),
        aliased.committed,
        aliased.occupied,
        aliased.duplicate
    );
    assert_eq!(aliased.committed, committed.committed);
    assert_eq!(aliased.duplicate, 0);

    registry
        .mark_dirty(owner, Range64::new(0, 4096))
        .expect("mark dirty");
    let dirty = registry.take_dirty_for_upload(owner).expect("take dirty");
    registry
        .complete_upload(owner, FrameId::new(3))
        .expect("complete upload");
    println!("dirty_ranges_uploaded={} authority=Coherent", dirty.len());

    let mirror_handle = owners[1].0;
    let mirror_size = owners[1].1;
    let mirror_fence = Fence::new(QueueId::GRAPHICS, FenceSerial::new(1000));
    registry
        .submit_gpu_write(mirror_handle, mirror_fence)
        .expect("submit mirror fence");
    registry.complete_fence(mirror_fence.queue, mirror_fence.serial);
    let before_mirror = registry.ledger(0).committed;
    registry
        .cpu_read(
            mirror_handle,
            FrameId::new(4),
            Range64::new(0, mirror_size.min(16)),
        )
        .expect("cpu read materialises mirror");
    let mirrored = registry.ledger(0);
    println!(
        "cpu_mirror committed_delta={} duplicate={} readbacks=1",
        mirrored.committed.saturating_sub(before_mirror),
        mirrored.duplicate
    );
    assert_eq!(mirrored.duplicate, mirror_size);
    registry
        .release_cpu_mirror(mirror_handle)
        .expect("release cpu mirror");

    let dedup_size = 17 * 1024 * 1024;
    let mut deduped = Vec::new();
    let dedup_at = Instant::now();
    for pair in 0..4u64 {
        let canonical = declare_owner(&registry, 2000 + pair * 2, dedup_size);
        let duplicate = declare_owner(&registry, 2001 + pair * 2, dedup_size);
        registry
            .materialise(canonical, FrameId::new(5))
            .expect("materialise dedup canonical");
        registry
            .materialise(duplicate, FrameId::new(5))
            .expect("materialise dedup duplicate");
        residency
            .make_resident(canonical.id, dedup_size, budget, local_used_proxy)
            .expect("synthetic dedup residency claim");
        deduped.push((duplicate, canonical));
    }
    let before_dedup = registry.ledger(0);
    let mut dedup_released = 0u64;
    for (duplicate, canonical) in &deduped {
        dedup_released = dedup_released.saturating_add(
            registry
                .share_identical_backing(*duplicate, *canonical, FrameId::new(5))
                .expect("share identical backing"),
        );
    }
    let dedup_ms = ms(dedup_at.elapsed());
    let after_dedup = registry.ledger(0);
    println!(
        "dedup_pairs={} dedup_ms={:.3} dedup_released={} committed_before={} committed_after={} occupied_before={} occupied_after={}",
        deduped.len(),
        dedup_ms,
        dedup_released,
        before_dedup.committed,
        after_dedup.committed,
        before_dedup.committed_occupied,
        after_dedup.committed_occupied
    );
    assert_eq!(
        after_dedup.committed,
        before_dedup.committed.saturating_sub(dedup_released)
    );
    assert_eq!(
        after_dedup.committed_occupied,
        before_dedup
            .committed_occupied
            .saturating_sub(dedup_released)
    );
    assert_eq!(after_dedup.duplicate, 0);

    for (index, (handle, _)) in owners.iter().enumerate() {
        registry
            .submit_gpu_write(
                *handle,
                Fence::new(QueueId::GRAPHICS, FenceSerial::new(2000 + index as u64)),
            )
            .expect("submit gpu write");
    }
    registry.complete_fence(
        QueueId::GRAPHICS,
        FenceSerial::new(2000 + owners.len() as u64),
    );
    println!("gpu_writes_completed={} queue=GRAPHICS", owners.len());

    for view in &views {
        registry.withdraw_view(*view).expect("withdraw view");
    }
    for (duplicate, _) in &deduped {
        registry
            .withdraw_view(*duplicate)
            .expect("withdraw dedup view");
    }
    registry.observe_frame(FrameId::new(1000), &pressure);
    let claims = registry.claim_reclaim(&pressure, owners.len() + deduped.len());
    println!("reclaim_candidates={}", claims.len());

    let reclaim_at = Instant::now();
    let mut reclaimed = 0u64;
    for claim in &claims {
        reclaimed = reclaimed.saturating_add(
            registry
                .finalize_reclaim(*claim)
                .expect("finalize owner reclaim"),
        );
        residency
            .release(claim.handle.id)
            .expect("release synthetic residency claim");
    }
    let reclaim_ms = ms(reclaim_at.elapsed());
    let after_reclaim = registry.ledger(0);
    println!(
        "reclaim_ms={:.3} reclaimed={} committed_after={} reusable_blocks={} heap_capacity_pending={}",
        reclaim_ms,
        reclaimed,
        after_reclaim.committed,
        after_reclaim.reusable_blocks,
        after_reclaim.heap_capacity
    );
    assert_eq!(after_reclaim.committed, 0);
    assert_eq!(residency.stats().resident_resources, 0);

    let reuse_at = Instant::now();
    let mut reused = Vec::new();
    for index in 0..240u64 {
        let size = sizes[index as usize % sizes.len()];
        let handle = declare_owner(&registry, 10_000 + index, size);
        registry
            .materialise(handle, FrameId::new(2000))
            .expect("reuse materialise");
        reused.push(handle);
    }
    let reuse_ms = ms(reuse_at.elapsed());
    let reused_ledger = registry.ledger(0);
    println!(
        "reuse_ms={:.3} reused_blocks={} committed={} reserved={}",
        reuse_ms, reused_ledger.reused_blocks, reused_ledger.committed, reused_ledger.reserved
    );
    assert!(reused_ledger.reused_blocks > 0);

    registry.observe_frame(FrameId::new(3000), &pressure);
    let reuse_claims = registry.claim_reclaim(&pressure, reused.len());
    for claim in &reuse_claims {
        registry
            .finalize_reclaim(*claim)
            .expect("reclaim reused owner");
    }
    let heap_bytes = registry.reclaim_empty_heaps();
    let final_ledger = registry.ledger(0);
    println!(
        "heap_reclaimed={} heap_capacity_after={}",
        heap_bytes, final_ledger.heap_capacity
    );
    println!(
        "final committed={} duplicate={} reclaimed={} unattributed={}",
        final_ledger.committed,
        final_ledger.duplicate,
        final_ledger.reclaimed,
        final_ledger.unattributed
    );
    assert_eq!(final_ledger.committed, 0);
    assert_eq!(final_ledger.heap_capacity, 0);
}
