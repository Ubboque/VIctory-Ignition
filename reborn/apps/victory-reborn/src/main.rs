#![forbid(unsafe_code)]

mod bench;
mod execution_smoke;
mod integrated_boot;
mod loader_smoke;
mod live_frame;
mod live_session;
mod runtime_bridge;
mod scene;
mod scene_textures;
mod shader_stress;
mod sha256;
mod stress_scene;
mod title_launch;
mod title_adapter_smoke;

use victory_reborn_core::{config::Preset, hw::HardwareProfile};
use victory_reborn_gpu::{descriptor::DescriptorTable, sync::SyncPlan};
use victory_reborn_memory::{PressureController, SyntheticBacking, UnifiedRegistry};
use victory_reborn_runtime::scheduler::WorkerBudget;

use victory_reborn_core::{FenceSerial, FrameId, ResourceId, id::Range64, state::ResourceClass};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.first().is_some_and(|arg| arg == "--help" || arg == "-h") {
        if let Err(error) = title_launch::run(&args) {
            eprintln!("cp41_launch_failure={error}");
            std::process::exit(1);
        }
        return;
    }
    if args
        .iter()
        .any(|arg| arg == "--render-scene" || arg == "--render-textured-scene")
    {
        if let Err(error) = scene::run(&args) {
            eprintln!("scene_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--execution-bench") {
        if let Err(error) = execution_smoke::bench() {
            eprintln!("interpreter_bench_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--execution-smoke") {
        if let Err(error) = execution_smoke::run(&args) {
            eprintln!("execution_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--integrated-boot") {
        if let Err(error) = integrated_boot::run(&args) {
            eprintln!("cp40_boot_result=cp40_failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if title_launch::is_launch_invocation(&args) {
        if let Err(error) = title_launch::run(&args) {
            eprintln!("cp41_launch_failure={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--loader-smoke") {
        if let Err(error) = loader_smoke::run(&args) {
            eprintln!("loader_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--title-adapter-smoke") {
        if let Err(error) = title_adapter_smoke::run(&args) {
            eprintln!("title_adapter_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--runtime-smoke") {
        if let Err(error) = runtime_bridge::run(&args) {
            eprintln!("runtime_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--stress-benchmark") {
        if let Err(error) = stress_scene::run(&args) {
            eprintln!("stress_result=failed error={error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|arg| arg == "--version") {
        println!("victory-reborn phase1");
        return;
    }
    if args.iter().any(|arg| arg == "--bench-phase1") {
        bench::run_phase1();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-adapter") {
        bench::run_adapter();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-stream") {
        bench::run_stream();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-submission") {
        bench::run_submission();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-present") {
        bench::run_present();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-autotune") {
        bench::run_autotune();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-frame-loop") {
        bench::run_frame_loop();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-launcher") {
        bench::run_launcher();
        return;
    }
    if args.iter().any(|arg| arg == "--bench-run-id") {
        bench::run_run_identity();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-device") {
        bench::run_hw_device();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-memory") {
        bench::run_hw_memory();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-heap") {
        bench::run_hw_heap();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-registry") {
        bench::run_hw_registry();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-queues") {
        bench::run_hw_queues();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-upload") {
        bench::run_hw_upload();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-swapchain") {
        bench::run_hw_swapchain();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-present") {
        bench::run_hw_present();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-registry-gpu") {
        bench::run_hw_registry_gpu();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-runtime") {
        bench::run_hw_runtime();
        return;
    }
    if args.iter().any(|arg| arg == "--hw-runtime-present") {
        bench::run_hw_runtime_present();
        return;
    }

    if !args.is_empty() {
        eprintln!("unrecognised option {}", args[0]);
        std::process::exit(1);
    }

    let profile = HardwareProfile::primary_target();
    let config = victory_reborn_core::config::RebuildConfig::recommended(&profile);
    let budget = WorkerBudget::from_config(&config);
    let registry = UnifiedRegistry::new(8, SyntheticBacking::default());
    let pressure = PressureController::default();

    println!("VICTORY-IGNITION REBORN — Phase 0 foundation");
    println!(
        "preset={} budget=10GB native_cap={:?} displayed={:?}",
        config.preset.label(),
        config.native_cap_fps,
        config.displayed_fps()
    );
    println!(
        "workers: shader={} stream={} reclaim={} total={}",
        budget.shader,
        budget.stream,
        budget.reclaim,
        budget.total()
    );
    println!(
        "registry shards=8 descriptors={} sync-plan-safe={}",
        DescriptorTable::new(16).capacity(),
        SyncPlan::for_wait(
            FrameId::new(1),
            ResourceId::new(1),
            victory_reborn_core::id::Generation::FIRST,
            FenceSerial::new(1),
        )
        .has_safe_lock_order()
    );

    let resource = registry
        .declare_with_id(
            ResourceId::new(1),
            Range64::new(0, 4096),
            ResourceClass::Buffer,
        )
        .expect("declare");
    let _ = registry
        .materialise(resource, FrameId::new(1))
        .expect("materialise");
    registry.observe_frame(FrameId::new(1), &pressure);
    println!(
        "ledger committed={} reserved={}",
        registry.ledger(0).committed,
        registry.ledger(0).reserved
    );

    if args.iter().any(|arg| arg == "--dog-shit") {
        let dog = victory_reborn_core::config::RebuildConfig::for_preset(&profile, Preset::DogShit);
        println!(
            "dog-shit heap block={} upload ring={}",
            dog.heap_block_bytes, dog.upload_ring_bytes
        );
    }
}
