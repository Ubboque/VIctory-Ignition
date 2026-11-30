//! Deterministic synthetic Phase 1 benchmark.
//!
//! This measures in-process allocator counters and CPU wall time only. It does
//! not query DXGI/D3D12, launch a game, or claim any hardware improvement.

use std::time::Instant;

use victory_reborn_core::ResourceClass;
use victory_reborn_core::{Fence, FenceSerial, FrameId, QueueId, Range64, ResourceId};
use victory_reborn_gpu::{ResidencyBudget, ResidencyTracker};
use victory_reborn_memory::{PooledBacking, PressureController, UnifiedRegistry};

type TestRegistry = UnifiedRegistry<PooledBacking>;

fn ms(elapsed: std::time::Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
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
