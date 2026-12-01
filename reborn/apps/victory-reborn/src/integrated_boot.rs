//! CP40 integrated authorised-fixture boot path.
//!
//! The executable is Reborn's generated, validated PE integration fixture. It
//! is not a game and no title binary is opened. The path nevertheless crosses
//! every production boundary once: validation, loader, runtime lifecycle,
//! import HLE, guest CPU execution, guest graphics command parsing, persistent
//! renderer/device/registry/swapchain creation, upload, draw, readback and
//! sustained presentation.

use crate::stress_scene::upload_batch;
use crate::title_adapter_smoke::GUEST_SHADER;
use std::error::Error;
use std::time::Instant;
use victory_reborn_core::{FrameId, Range64, ResourceClass, ResourceId};
use victory_reborn_core::resource::Texture2d;
use victory_reborn_d3d12::scene::{SceneRenderer, StressDraw};
use victory_reborn_d3d12::transfer::{TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device, process_memory,
};
use victory_reborn_loader::{GRAPHICS_OPCODE_DRAW, load_fixture};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};
use victory_reborn_runtime::{
    AudioFormat, AudioFrame, AudioSink, ControllerSource, NullAudioSink, SyntheticController,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const FIXTURE_ID: u64 = 40_000;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

fn arg(args: &[String], name: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let Some(index) = args.iter().position(|arg| arg == name) else {
        return Ok(default);
    };
    let value = args
        .get(index + 1)
        .ok_or_else(|| format!("{name} requires a value"))?
        .parse::<u64>()?;
    if !(min..=max).contains(&value) {
        return fail(format!("{name} must be in {min}..={max}"));
    }
    Ok(value)
}

fn identity() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).ceil() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn digest_bytes(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in parts {
        for byte in *part {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

pub fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "--help") {
        println!(
            "usage: victory-reborn --integrated-boot [--frames N] [--width N] [--height N] [--max-steps N] [--no-present]\n\
             Boots only the generated, authorised integration fixture; it never opens a title executable."
        );
        return Ok(());
    }
    let frames = arg(args, "--frames", 120, 1, 100_000)?;
    let width = arg(args, "--width", 1280, 640, 3840)? as u32;
    let height = arg(args, "--height", 720, 360, 2160)? as u32;
    let max_steps = arg(args, "--max-steps", 10_000, 100, 50_000_000)?;
    let no_present = args.iter().any(|arg| arg == "--no-present");
    let boot_started = Instant::now();

    println!("cp40_boot_scope=authorised-generated-integration-fixture class=contract");
    println!(
        "cp40_boot_claim=not-title-not-gameplay no_drm_bypass=true no_host_code_pointer=true class=contract"
    );
    println!(
        "cp40_blocker=no_supplied_authenticated_authorised_title_binary_or_dependencies class=unavailable"
    );
    for entry in victory_reborn_loader::compatibility_ledger() {
        println!(
            "cp40_compat service={} status={:?} note={} class=contract",
            entry.service, entry.status, entry.note
        );
    }

    // Level 0/1: Reborn's PE validator and loader produce the mapped guest image.
    let bytes = victory_reborn_loader::execution_fixture_bytes();
    let mut machine = load_fixture(&bytes, max_steps)?;
    machine.enable_block_backend();
    println!(
        "cp40_milestone level=0 status=executable_validated format=PE32+_AMD64 bytes={} source=generated-fixture class=measured",
        bytes.len()
    );
    println!(
        "cp40_milestone level=1 status=guest_image_loaded image_base={:#x} entry={:#x} mapped_bytes={} imports={} class=measured source=reborn-loader",
        machine.runtime().image.image_base,
        machine.runtime().image.entry_va,
        machine.runtime().image.mapped_bytes,
        machine.runtime().image.import_count()
    );

    let fixture = victory_reborn_loader::fixture::IMAGE_BASE;
    let guest_vertices = machine
        .runtime()
        .image
        .read(
            fixture + u64::from(victory_reborn_loader::fixture::EXEC_GUEST_VERTICES),
            victory_reborn_loader::fixture::EXEC_GUEST_VERTEX_BYTES,
        )?
        .to_vec();
    let guest_indices = machine
        .runtime()
        .image
        .read(
            fixture + u64::from(victory_reborn_loader::fixture::EXEC_GUEST_INDICES),
            victory_reborn_loader::fixture::EXEC_GUEST_INDEX_BYTES,
        )?
        .to_vec();
    let guest_texture = machine
        .runtime()
        .image
        .read(
            fixture + u64::from(victory_reborn_loader::fixture::EXEC_GUEST_TEXTURE),
            victory_reborn_loader::fixture::EXEC_GUEST_TEXTURE_BYTES,
        )?
        .to_vec();
    let guest_texture_two = machine
        .runtime()
        .image
        .read(
            fixture + u64::from(victory_reborn_loader::fixture::EXEC_GUEST_TEXTURE2),
            victory_reborn_loader::fixture::EXEC_GUEST_TEXTURE2_BYTES,
        )?
        .to_vec();
    println!(
        "cp40_guest_assets vertices_bytes={} index_bytes={} texture_bytes={} texture2_bytes={} source=guest-image-data class=measured",
        guest_vertices.len(),
        guest_indices.len(),
        guest_texture.len(),
        guest_texture_two.len()
    );
    let guest_digest = digest_bytes(&[
        &guest_vertices,
        &guest_indices,
        &guest_texture,
        &guest_texture_two,
    ]);
    if guest_texture == guest_texture_two {
        return fail("guest texture slots carry identical bytes; slot verification is not distinct");
    }

    // Level 2/3/4: execute the guest entry, lifecycle, imports, threads and
    // graphics submission through the real CPU backend and runtime.
    let guest_started = Instant::now();
    let report = machine.run()?;
    let guest_seconds = guest_started.elapsed().as_secs_f64();
    if report.halt != victory_reborn_loader::HaltReason::ExitProcess {
        return fail(format!(
            "fixture stopped at {:?}, expected its explicit process-exit boundary",
            report.halt
        ));
    }
    if report.graphics_commands.is_empty() {
        return fail("fixture produced no application graphics commands");
    }
    println!(
        "cp40_milestone level=2 status=entry_executed instructions={} block_backend={} cache_hits={} cache_misses={} instruction_rate={:.0}/s class=measured source=guest-cpu",
        report.instructions,
        report.block_backend,
        report.block_cache_hits,
        report.block_cache_misses,
        report.instructions as f64 / guest_seconds.max(1e-9)
    );
    println!(
        "cp40_milestone level=3 status=runtime_initialized lifecycle={:?} hle_calls={} threads_started={} threads_finished={} class=measured source=reborn-runtime",
        report.lifecycle,
        report.hle_calls.len(),
        report.threads_started,
        report.threads_finished
    );

    // The command stream is guest-authored data. Validate every field before it
    // reaches any native ownership or GPU API.
    let mut commands = Vec::with_capacity(report.graphics_commands.len());
    for command in &report.graphics_commands {
        if command.opcode != GRAPHICS_OPCODE_DRAW {
            return fail(format!(
                "unsupported guest graphics opcode {} at boot",
                command.opcode
            ));
        }
        if command.index_count == 0 || command.index_count > 64 {
            return fail(format!(
                "guest draw index count {} is outside the validated fixture range",
                command.index_count
            ));
        }
        if command.texture_slot > 1 {
            return fail(format!(
                "guest texture slot {} is outside the two persistent session slots",
                command.texture_slot
            ));
        }
        if command.tint.iter().any(|value| !value.is_finite()) {
            return fail("guest command contains a non-finite tint");
        }
        commands.push(*command);
    }
    println!(
        "cp40_milestone level=4 status=application_graphics_commands_received count={} source_threads={:?} class=measured source=guest-command-stream",
        commands.len(),
        commands.iter().map(|command| command.source_thread).collect::<Vec<_>>()
    );

    // One persistent session for the entire run. None of these objects are
    // recreated per command or per frame.
    let device = detect_device()?;
    for line in device.info.report_lines() {
        println!("cp40_device {line}");
    }
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, GUEST_SHADER, 2)?;
    renderer.set_present_sync(1)?;
    renderer.set_present_enabled(!no_present);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let mut audio = NullAudioSink::new();
    let audio_format = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    audio.submit(&AudioFrame {
        format: audio_format,
        samples: vec![0; 480],
    })?;
    let mut controller = SyntheticController::default();
    let control = controller.poll(0)?;
    println!(
        "cp40_session status=created devices_constructed=1 graphics_queues_constructed=1 swapchains_constructed=1 renderers_constructed=1 registries_constructed=1 transfer_queues_constructed=1 command_buffers=persistent audio=null-sink controller=synthetic buttons={} class=measured source=session-construction",
        control.buttons
    );

    let shader = victory_reborn_d3d12::scene::compile_pixel_shader(GUEST_SHADER)?;
    println!(
        "cp40_shader stage=pixel compiler=dxc bytes={} source=renderer-hlsl class=measured",
        shader.len()
    );

    let upload_started = Instant::now();
    let vertex = registry.declare_with_id(
        ResourceId::new(100),
        Range64::new(0, guest_vertices.len() as u64),
        ResourceClass::Buffer,
    )?;
    let index = registry.declare_with_id(
        ResourceId::new(101),
        Range64::new(0, guest_indices.len() as u64),
        ResourceClass::Buffer,
    )?;
    let texture_shape = Texture2d {
        width: 8,
        height: 8,
        mip_levels: 1,
        format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
    };
    let texture = registry.declare_texture_with_id(ResourceId::new(102), texture_shape)?;
    let texture_two = registry.declare_texture_with_id(ResourceId::new(103), texture_shape)?;
    upload_batch(
        &mut transfers,
        &registry,
        vec![
            TransferRequest {
                handle: vertex,
                frame: FrameId::new(FIXTURE_ID),
                mip: None,
                bytes: guest_vertices,
            },
            TransferRequest {
                handle: index,
                frame: FrameId::new(FIXTURE_ID),
                mip: None,
                bytes: guest_indices,
            },
            TransferRequest {
                handle: texture,
                frame: FrameId::new(FIXTURE_ID),
                mip: Some(0),
                bytes: guest_texture,
            },
            TransferRequest {
                handle: texture_two,
                frame: FrameId::new(FIXTURE_ID),
                mip: Some(0),
                bytes: guest_texture_two,
            },
        ],
    )?;
    let upload_time = upload_started.elapsed();
    let upload_stats = transfers.stats();
    let texture_mask = registry.texture_mips(texture)? & texture_shape.all_mips();
    let texture_two_mask = registry.texture_mips(texture_two)? & texture_shape.all_mips();
    if texture_mask == 0 || texture_two_mask == 0 {
        return fail("guest texture upload did not mark both texture slots ready");
    }
    println!(
        "cp40_upload elapsed_ms={:.3} staging_bytes={} copy_items_verified={} textures=2 meshes=1 vertex_bytes={} index_bytes={} texture_mask={:#x} texture2_mask={:#x} guest_digest={guest_digest:#018x} source=guest-image-data class=measured source=copy-queue-readback",
        upload_time.as_secs_f64() * 1000.0,
        transfers.staging_bytes(),
        upload_stats.items_verified,
        registry.record(vertex)?.size,
        registry.record(index)?.size,
        texture_mask,
        texture_two_mask,
    );

    let draws = guest_draws(vertex, index, [texture, texture_two], 3, &commands)?;
    let retired = registry.declare_with_id(
        ResourceId::new(90_001),
        Range64::new(0, 4096),
        ResourceClass::Buffer,
    )?;
    upload_batch(
        &mut transfers,
        &registry,
        vec![TransferRequest {
            handle: retired,
            frame: FrameId::new(FIXTURE_ID + 1),
            mip: None,
            bytes: vec![0; 4096],
        }],
    )?;
    registry.mark_cold(retired)?;
    let reclaimed = registry.reclaim(retired)?;
    let registry_live = registry.live_count()?;
    println!(
        "cp40_registry scratch_handle={} reclaimed_bytes={reclaimed} live_resources={registry_live} class=measured source=unified-registry",
        retired.id.get()
    );

    let mut frame_times = Vec::with_capacity(frames as usize);
    let mut first_frame_ms = 0.0;
    let mut last_stats = None;
    let mut draws_recorded = 0u64;
    let mut gpu_ms = 0.0;
    let mut present_ms = 0.0;
    let uploads_before_first = upload_stats.items_verified;
    let memory_before_frames = process_memory()?;
    let video_before_frames = device.query_video_memory()?;
    let total_started = Instant::now();
    for frame in 0..frames {
        let frame_started = Instant::now();
        renderer.draw_stress(&registry, &swap, &draws, None)?;
        let stats = renderer.last_stress();
        let timings = renderer.last_draw_timings();
        if frame == 0 {
            if stats.non_black_pixels == 0 || stats.unique_colors < 2 {
                return fail(format!(
                    "first application frame is not visibly rendered: non_black={} unique={}",
                    stats.non_black_pixels, stats.unique_colors
                ));
            }
            first_frame_ms = boot_started.elapsed().as_secs_f64() * 1000.0;
            println!(
                "cp40_milestone level=5 status=first_application_frame_presented frame=0 command_draws={} non_black={} unique_colors={} center={:?} time_to_first_frame_ms={first_frame_ms:.3} gpu_ms={:.3} class=measured source=guest-command-readback",
                stats.draws,
                stats.non_black_pixels,
                stats.unique_colors,
                stats.center_pixel,
                stats.gpu_timestamp_ms
            );
            println!(
                "cp40_session_ownership registry_live={registry_live} upload_items_before_first={uploads_before_first} class=measured source=registry-count"
            );
        }
        draws_recorded += stats.draws;
        gpu_ms += timings.gpu_execute_ms;
        present_ms += timings.present_ms;
        last_stats = Some(stats);
        frame_times.push(frame_started.elapsed().as_secs_f64() * 1000.0);
        std::thread::yield_now();
    }
    let elapsed = total_started.elapsed().as_secs_f64();
    let stats = last_stats.ok_or("integrated boot rendered no frame")?;
    if stats.non_black_pixels == 0 || stats.unique_colors < 2 {
        return fail("last application frame is not visibly rendered");
    }

    let mut sorted = frame_times.clone();
    sorted.sort_by(f64::total_cmp);
    let p50 = percentile(&sorted, 0.50);
    let p95 = percentile(&sorted, 0.95);
    let p99 = percentile(&sorted, 0.99);
    let p99_9 = percentile(&sorted, 0.999);
    let process = process_memory()?;
    let video = device.query_video_memory()?;
    println!(
        "cp40_telemetry frames_drawn={frames} native_fps={:.3} frame_ms_p50={p50:.3} p95={p95:.3} p99={p99:.3} p99_9={p99_9:.3} draws_recorded={draws_recorded} gpu_ms_avg={:.3} present_ms_avg={:.3} instruction_rate={:.0}/s cache_hits={} cache_misses={} hle_dispatch_ms={:.6} thread_schedule_ms={:.6} guest_seconds={guest_seconds:.6} first_frame_ms={first_frame_ms:.3} class=measured source=full-frame-wall",
        frames as f64 / elapsed.max(1e-9),
        gpu_ms / frames as f64,
        present_ms / frames as f64,
        report.instructions as f64 / guest_seconds.max(1e-9),
        report.block_cache_hits,
        report.block_cache_misses,
        report.hle_dispatch_ns as f64 / 1_000_000.0,
        report.thread_schedule_ns as f64 / 1_000_000.0
    );
    println!(
        "cp40_memory committed_bytes={} working_set_bytes={} peak_pagefile_bytes={} peak_working_set_bytes={} dedicated_vram_bytes={} shared_gpu_bytes={} committed_delta_bytes={} dedicated_delta_bytes={} hard_page_faults=unavailable class=measured source=getprocessmemoryinfo+dxgi",
        process.committed_bytes,
        process.working_set_bytes,
        process.peak_pagefile_bytes,
        process.peak_working_set_bytes,
        video.dedicated.current_usage,
        video.shared.current_usage,
        process.committed_bytes as i128 - memory_before_frames.committed_bytes as i128,
        video.dedicated.current_usage as i128 - video_before_frames.dedicated.current_usage as i128
    );
    println!(
        "cp40_lifetime resources_live={registry_live} uploads_verified={} reclaimed_bytes={reclaimed} class=measured source=unified-registry",
        upload_stats.items_verified
    );
    println!(
        "cp40_framegen status=disabled reason=motion_vectors_presentation_history_and_title_backend_absent class=unavailable"
    );
    println!(
        "cp40_upload_backlog peak_in_flight={} peak_queued_bytes={} backpressure={} capacity_waits={} items_submitted={} bytes_verified={} class=measured source=transfer-queue",
        upload_stats.peak_in_flight,
        upload_stats.peak_queued_bytes,
        upload_stats.backpressure,
        upload_stats.capacity_waits,
        upload_stats.items_submitted,
        upload_stats.bytes_verified
    );
    println!(
        "cp40_boot_result level=5 fixture_boot=true game_boot=false sustained_frames={frames} frame_source=guest-authored-command-replay class=measured"
    );
    println!(
        "cp40_remaining_blockers=title_binary_authorisation,title_assets,title_command_translation,guest_loop_frames,full_sse_avx,guest_tls_events_mutexes,real_audio_device,gameplay class=unavailable"
    );
    Ok(())
}

fn guest_draws(
    vertex: ResourceHandle,
    index: ResourceHandle,
    textures: [ResourceHandle; 2],
    index_count: u32,
    commands: &[victory_reborn_loader::GraphicsCommand],
) -> Result<Vec<StressDraw>> {
    let mut draws = Vec::with_capacity(commands.len());
    for command in commands {
        let index_count = command.index_count.min(index_count);
        if index_count == 0 {
            return fail("guest command maps to an empty mesh index range");
        }
        let texture = textures[command.texture_slot as usize];
        draws.push(StressDraw {
            vertex,
            index,
            texture,
            texture_slot: command.texture_slot,
            first_mip: 0,
            index_count,
            mvp: identity(),
            tint: command.tint,
            transparent: false,
            pipeline: 0,
        });
    }
    Ok(draws)
}
