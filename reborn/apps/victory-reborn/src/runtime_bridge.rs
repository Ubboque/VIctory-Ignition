//! Runtime integration fixture for the authorised-runtime boundary.
//!
//! This is not the title runtime. It exercises the parts Reborn must own once
//! an authorised adapter supplies commands and assets: guest-memory reads,
//! registry-owned resource creation, verified COPY uploads, readiness gates,
//! controller/audio submission boundaries, scene transitions, fence-safe
//! retirement, pacing and rendered-frame verification.
//!
//! The fixture deliberately uses generated geometry and textures. Missing
//! title assets, title command translation, a real audio device/backend and a
//! real controller backend remain explicit blockers; nothing here is labelled
//! gameplay.

use crate::scene::SHADER;
use crate::stress_scene::{
    Assets, build_assets, texture_mip_bytes, update_first_mips, upload_batch,
};
use std::collections::VecDeque;
use std::error::Error;
use std::time::{Duration, Instant};
use victory_reborn_core::FrameId;
use victory_reborn_core::resource::Texture2d;
use victory_reborn_d3d12::scene::{SceneRenderer, StressDraw};
use victory_reborn_d3d12::transfer::{SLOTS, TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device, process_memory,
};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};
use victory_reborn_runtime::{
    AudioFormat, AudioFrame, AudioSink, ControllerFrame, ControllerSource, GuestAddress,
    GuestMemory, GuestMemoryMap, NullAudioSink, ReadinessSet, ResourceKey, ResourceKind,
    SyntheticController,
};

type Registry = UnifiedRegistry<D3dBackingProvider>;
type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MAX_MEMORY_BYTES: u64 = 10_000_000_000;
const OBJECTS_PER_ENVIRONMENT: usize = 8;
const AUDIO_SAMPLES_PER_FRAME: usize = 480;
const AUDIO_EVERY_FRAMES: u64 = 30;

#[derive(Clone, Copy, Debug, Default)]
struct Mat4([f32; 16]);

impl Mat4 {
    fn mul(self, rhs: Self) -> Self {
        let mut out = [0.0; 16];
        for row in 0..4 {
            for col in 0..4 {
                let mut value = 0.0;
                for k in 0..4 {
                    value += self.0[row * 4 + k] * rhs.0[k * 4 + col];
                }
                out[row * 4 + col] = value;
            }
        }
        Self(out)
    }
}

fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    let q = far / (far - near);
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = f;
    m[10] = q;
    m[11] = 1.0;
    m[14] = -q * near;
    Mat4(m)
}

fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let normalize = |v: [f32; 3]| {
        let length = dot(v, v).sqrt().max(1e-6);
        [v[0] / length, v[1] / length, v[2] / length]
    };
    let z = normalize(sub(target, eye));
    let x = normalize(cross(up, z));
    let y = cross(z, x);
    Mat4([
        x[0],
        y[0],
        z[0],
        0.0,
        x[1],
        y[1],
        z[1],
        0.0,
        x[2],
        y[2],
        z[2],
        0.0,
        -dot(x, eye),
        -dot(y, eye),
        -dot(z, eye),
        1.0,
    ])
}

fn model(position: [f32; 3], scale: f32, yaw: f32) -> Mat4 {
    let (s, c) = yaw.sin_cos();
    let scale_m = Mat4([
        scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);
    let yaw_m = Mat4([
        c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);
    let translate = Mat4([
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        position[0],
        position[1],
        position[2],
        1.0,
    ]);
    scale_m.mul(yaw_m).mul(translate)
}

fn camera(radius: f32, yaw: f32, pitch: f32, aspect: f32) -> ([f32; 3], Mat4) {
    let eye = [
        yaw.cos() * radius,
        5.0 + pitch.sin() * radius * 0.35,
        yaw.sin() * radius,
    ];
    let view = look_at(eye, [0.0, 0.4, 0.0], [0.0, 1.0, 0.0]);
    let projection = perspective(0.85, aspect, 0.1, 200.0);
    (eye, view.mul(projection))
}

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

fn full_mip_mask(shape: Texture2d) -> u32 {
    if shape.mip_levels >= 32 {
        u32::MAX
    } else {
        (1u32 << shape.mip_levels) - 1
    }
}

fn upload_full_texture(
    registry: &Registry,
    transfers: &mut TransferQueue,
    texture_index: usize,
    texture: &crate::stress_scene::Texture,
    frame: FrameId,
) -> Result<()> {
    // build_assets() already uploaded the coarse tail mip; immutable mip
    // contents cannot be uploaded twice.
    for mip in 0..texture.shape.mip_levels - 1 {
        upload_batch(
            transfers,
            registry,
            vec![TransferRequest {
                handle: texture.handle,
                frame,
                mip: Some(mip),
                bytes: texture_mip_bytes(texture_index, mip, texture.shape),
            }],
        )?;
    }
    Ok(())
}

fn submit_preload(
    registry: &Registry,
    transfers: &mut TransferQueue,
    queue: &mut VecDeque<TransferRequest>,
) -> Result<bool> {
    if queue.is_empty() {
        return Ok(false);
    }
    if transfers.in_flight() >= SLOTS {
        transfers.poll(registry)?;
        return Ok(false);
    }
    let Some(request) = queue.pop_front() else {
        return Ok(false);
    };
    let retry = TransferRequest {
        handle: request.handle,
        frame: request.frame,
        mip: request.mip,
        bytes: request.bytes.clone(),
    };
    if transfers.try_submit(registry, vec![request])?.is_none() {
        // The owner may still be claimed by the previous COPY. Retain the
        // request and retry after polling; a rejected batch is not accepted.
        queue.push_front(retry);
        return Ok(false);
    }
    transfers.poll(registry)?;
    Ok(true)
}

fn build_draws(
    assets: &Assets,
    environment: usize,
    object_count: usize,
    view_proj: Mat4,
    phase: f32,
    tint: [f32; 4],
) -> Vec<StressDraw> {
    let side = (object_count as f32).sqrt().ceil() as usize;
    let spacing = 1.25;
    let mut draws = Vec::with_capacity(object_count);
    for index in 0..object_count {
        let x = (index % side) as f32 * spacing - side as f32 * spacing * 0.5;
        let z = (index / side) as f32 * spacing - side as f32 * spacing * 0.5;
        let mesh_index = environment * OBJECTS_PER_ENVIRONMENT + index % OBJECTS_PER_ENVIRONMENT;
        let mesh = &assets.meshes[mesh_index];
        let texture = &assets.textures[environment];
        let mvp = model(
            [x, 0.4 + (index % 3) as f32 * 0.15, z],
            0.55,
            phase + index as f32 * 0.17,
        )
        .mul(view_proj);
        draws.push(StressDraw {
            vertex: mesh.vertex,
            index: mesh.index,
            texture: texture.handle,
            texture_slot: 0,
            first_mip: texture.first_mip,
            index_count: mesh.index_count,
            mvp: mvp.0,
            tint,
            transparent: false,
            pipeline: 0,
        });
    }
    draws
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).ceil() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

struct FrameStats {
    frame_wall: Vec<f64>,
    active: Vec<f64>,
    bind_ms: f64,
    record_ms: f64,
    submit_ms: f64,
    gpu_ms: f64,
    present_ms: f64,
    readback_ms: f64,
    timestamp_ms: f64,
    draws: u64,
    triangles: u64,
}

impl FrameStats {
    fn new() -> Self {
        Self {
            frame_wall: Vec::new(),
            active: Vec::new(),
            bind_ms: 0.0,
            record_ms: 0.0,
            submit_ms: 0.0,
            gpu_ms: 0.0,
            present_ms: 0.0,
            readback_ms: 0.0,
            timestamp_ms: 0.0,
            draws: 0,
            triangles: 0,
        }
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let frames = arg(args, "--frames", 1_200, 30, 100_000)?;
    let objects = arg(args, "--objects", 128, 1, 4_096)? as usize;
    let fps_cap = arg(args, "--fps", 30, 0, 240)?;
    let width = arg(args, "--width", 1920, 640, 3840)? as u32;
    let height = arg(args, "--height", 1080, 360, 2160)? as u32;
    let transition_frame = arg(args, "--transition-frame", 300, 30, 100_000)?;
    let menu_frame = arg(args, "--menu-frame", 90, 1, 100_000)?;
    let accept_frame = arg(args, "--accept-frame", 180, 2, 100_000)?;
    let gate_timeout_frames = arg(args, "--gate-timeout-frames", 900, 1, 100_000)?;
    let no_present = args.iter().any(|arg| arg == "--no-present");
    let uncapped = args.iter().any(|arg| arg == "--uncapped");
    if fps_cap == 0 && !uncapped {
        return fail("--fps 0 requires --uncapped");
    }
    if accept_frame <= menu_frame {
        return fail("--accept-frame must be after --menu-frame");
    }
    let target_ms = if fps_cap == 0 {
        0.0
    } else {
        1000.0 / fps_cap as f64
    };
    let side = (objects as f32).sqrt().ceil() as usize;
    let camera_radius = 8.0 + side as f32 * 0.62;

    // Synthetic command ingress: the adapter must read a bounds-checked guest
    // record before it can describe a frame. This is deliberately not the
    // title's D3D12.X packet translator, which is a separate missing adapter.
    let mut guest = GuestMemoryMap::new(1 << 16);
    let mut command = Vec::with_capacity(16);
    command.extend_from_slice(b"RBGV");
    command.extend_from_slice(&1u32.to_le_bytes());
    command.extend_from_slice(&(objects as u32).to_le_bytes());
    command.extend_from_slice(&(transition_frame as u32).to_le_bytes());
    guest.insert(0x1000, command)?;
    let ingress = guest.read(GuestAddress(0x1000), 16)?;
    if &ingress[0..4] != b"RBGV"
        || u32::from_le_bytes(ingress[4..8].try_into()?) != 1
        || u32::from_le_bytes(ingress[8..12].try_into()?) != objects as u32
        || u32::from_le_bytes(ingress[12..16].try_into()?) != transition_frame as u32
    {
        return fail("synthetic guest command ingress did not validate");
    }
    println!(
        "runtime_guest_ingress adapter=synthetic-mapped address=0x1000 bytes=16 objects={objects} transition_frame={transition_frame} status=validated class=measured source=guest-read"
    );

    println!("runtime_scope=integrated-runtime-fixture class=contract");
    println!(
        "runtime_claim=not-title-not-gameplay class=contract render_width={width} render_height={height} objects={objects} frames={frames} fps_cap={fps_cap} present={}",
        !no_present
    );
    println!(
        "runtime_unsupported=title_command_translation,title_assets,character_vehicle_environment_assets,menu_ui,loading_ui,audio_device,title_controller,shadow_maps,reflections_water,interiors,world_streaming,motion_vectors,frame_generation class=unavailable"
    );

    let device = detect_device()?;
    for line in device.info.report_lines() {
        println!("runtime_{line}");
    }
    let initial_process = process_memory()?;
    let initial_video = device.query_video_memory()?;
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let actual = swap.report();
    if actual.back_buffer_width != u64::from(width)
        || actual.back_buffer_height != height
        || actual.width != width
        || actual.height != height
    {
        return fail(format!(
            "swap chain did not provide the requested native targets: requested {width}x{height}, desc {}x{}, buffer {}x{}",
            actual.width, actual.height, actual.back_buffer_width, actual.back_buffer_height
        ));
    }
    println!(
        "runtime_target width={} height={} depth_format=D32_FLOAT color_format=R8G8B8A8_UNORM upscaled=false class=measured",
        actual.back_buffer_width, actual.back_buffer_height
    );

    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, SHADER, 2)?;
    renderer.set_present_sync(if target_ms > 0.0 { 1 } else { 0 })?;
    renderer.set_present_enabled(!no_present);

    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let upload_started = Instant::now();
    let (mut assets, _) = build_assets(&registry, &mut transfers, 2, FrameId::new(1))?;
    // Environment 0 is the complete outdoor fixture. Environment 1 begins
    // with only its coarse mip resident and is completed predictively.
    upload_full_texture(
        &registry,
        &mut transfers,
        0,
        &assets.textures[0],
        FrameId::new(2),
    )?;
    update_first_mips(&registry, &mut assets.textures)?;
    let texture0_mask = registry.texture_mips(assets.textures[0].handle)?;
    if texture0_mask & full_mip_mask(assets.textures[0].shape)
        != full_mip_mask(assets.textures[0].shape)
    {
        return fail("environment 0 did not receive a complete verified mip chain");
    }
    println!(
        "runtime_upload elapsed_seconds={:.3} staging_bytes={} copy_items_verified={} class=measured source=copy-queue-readback",
        upload_started.elapsed().as_secs_f64(),
        transfers.staging_bytes(),
        transfers.stats().items_verified
    );

    let shader_key = ResourceKey::new(ResourceKind::Shader, 0);
    let pipeline_key = ResourceKey::new(ResourceKind::Pipeline, 0);
    let audio_key = ResourceKey::new(ResourceKind::Audio, 0);
    let texture0_key = ResourceKey::new(ResourceKind::Texture, 0);
    let texture1_key = ResourceKey::new(ResourceKind::Texture, 1);
    let mesh_key = |index: usize| ResourceKey::new(ResourceKind::Geometry, index as u64);

    let mut readiness = ReadinessSet::new();
    readiness.require_many((0..OBJECTS_PER_ENVIRONMENT * 2).map(mesh_key));
    readiness.require(texture0_key);
    readiness.require(shader_key);
    readiness.require(pipeline_key);
    readiness.require(audio_key);
    for index in 0..OBJECTS_PER_ENVIRONMENT * 2 {
        readiness.mark_ready(mesh_key(index))?;
    }
    readiness.mark_ready(texture0_key)?;
    readiness.mark_ready(shader_key)?;
    readiness.mark_ready(pipeline_key)?;

    let mut audio = NullAudioSink::new();
    let audio_format = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    audio.submit(&AudioFrame {
        format: audio_format,
        samples: vec![0; AUDIO_SAMPLES_PER_FRAME],
    })?;
    readiness.mark_ready(audio_key)?;
    let mut audio_frames = 1u64;

    let mut controller = SyntheticController {
        menu_frame,
        accept_frame,
    };
    let mut controller_frames = 0u64;
    let mut menus_opened = 0u64;
    let mut accepts_seen = 0u64;

    // Texture 1's coarse mip was uploaded by build_assets. Its finer mips are
    // submitted through the real COPY queue before the transition and become
    // visible only after readback verification and the full-mask check.
    let mut preload: VecDeque<TransferRequest> = (0..assets.textures[1].shape.mip_levels - 1)
        .map(|mip| TransferRequest {
            handle: assets.textures[1].handle,
            frame: FrameId::new(2),
            mip: Some(mip),
            bytes: texture_mip_bytes(1, mip, assets.textures[1].shape),
        })
        .collect();
    let preload_items = preload.len();
    let mut preload_submitted = 0u64;
    let mut preload_complete_frame = 0u64;
    let mut texture1_ready = false;

    let mut stage_first_frame = false;
    let mut stage_continuous = false;
    let mut stage_transition = false;
    let mut stage_dense = false;
    let mut stage_menu = false;
    let mut gate_blocked_frames = 0u64;
    let mut gate_blocked_ms = 0.0f64;
    let mut transition_started = false;
    let mut transitioned = false;
    let mut environment = 0usize;
    let mut retired_texture: Option<ResourceHandle> = None;
    let mut reclaimed_texture_bytes = 0u64;
    let mut frame_stats = FrameStats::new();
    let mut sampled_peak_commit = initial_process.committed_bytes;
    let mut sampled_peak_ws = initial_process.working_set_bytes;
    let mut os_peak_commit = initial_process.peak_pagefile_bytes;
    let mut os_peak_ws = initial_process.peak_working_set_bytes;
    let mut peak_dedicated = initial_video.dedicated.current_usage;
    let mut peak_shared = initial_video.shared.current_usage;
    let mut min_available_dedicated = initial_video.dedicated.available_for_reservation;
    let mut yaw = 0.35f32;
    let mut pitch = 0.12f32;
    let mut last_marker = [0u8; 4];
    let mut last_non_black = 0u32;
    let mut last_unique_colors = 0u32;
    let mut last_readback_checked = false;

    println!(
        "runtime_readiness_initial required={} ready={} missing={} class=measured source=readiness",
        readiness.snapshot().required,
        readiness.snapshot().ready,
        readiness.snapshot().missing.len()
    );
    println!(
        "runtime_interface graphics_command_translation=synthetic-adapter resource_create_destroy=registry guest_memory=synthetic-mapped descriptors=fixed-slots shader_pipeline=generated-hlsl texture_geometry_upload=copy-queue sync_order=graphics-copy-fences swapchain=native audio=null-sink controller=synthetic-source framegen=unavailable class=contract"
    );
    println!("runtime_stage=startup status=ready class=measured");

    let loop_started = Instant::now();
    for frame in 0..frames {
        let frame_started = Instant::now();
        if preload.is_empty() && !texture1_ready && transfers.in_flight() == 0 {
            let mask = registry.texture_mips(assets.textures[1].handle)?;
            if mask & full_mip_mask(assets.textures[1].shape)
                == full_mip_mask(assets.textures[1].shape)
            {
                update_first_mips(&registry, &mut assets.textures)?;
                texture1_ready = true;
                preload_complete_frame = frame;
                readiness.mark_ready(texture1_key)?;
                println!(
                    "runtime_streaming_preload status=complete frame={frame} items={preload_items} submitted={preload_submitted} bytes_verified={} first_mip={} class=measured source=copy-queue-readback",
                    assets.textures[1].shape.logical_bytes().unwrap_or(0),
                    assets.textures[1].first_mip
                );
            }
        } else if !texture1_ready
            && !preload.is_empty()
            && submit_preload(&registry, &mut transfers, &mut preload)?
        {
            preload_submitted += 1;
        }
        transfers.poll(&registry)?;

        if frame >= transition_frame && !transition_started {
            transition_started = true;
            // The new environment is not required before its transition. Once
            // required, the same gate as first use blocks drawing until the
            // complete verified chain is ready.
            readiness.require(texture1_key);
            println!(
                "runtime_stage=transition status=requested frame={frame} required={} missing={} class=measured",
                readiness.snapshot().required,
                readiness.snapshot().missing.len()
            );
        }

        if !readiness.is_fully_ready() {
            gate_blocked_frames += 1;
            let gate_started = Instant::now();
            // Keep predictive work moving while the loading gate is closed.
            if !texture1_ready
                && !preload.is_empty()
                && submit_preload(&registry, &mut transfers, &mut preload)?
            {
                preload_submitted += 1;
            }
            transfers.poll(&registry)?;
            if gate_blocked_frames == 1 || gate_blocked_frames.is_multiple_of(30) {
                let mask = registry.texture_mips(assets.textures[1].handle)?;
                println!(
                    "runtime_gate_probe frame={frame} blocked={gate_blocked_frames} texture={:#x} full={:#x} preload={} in_flight={} submitted={preload_submitted} class=diagnostic",
                    mask,
                    full_mip_mask(assets.textures[1].shape),
                    preload.len(),
                    transfers.in_flight(),
                );
            }
            if gate_blocked_frames > gate_timeout_frames {
                return fail(format!(
                    "runtime readiness gate remained blocked for {gate_blocked_frames} frames: {:?}",
                    readiness.snapshot()
                ));
            }
            gate_blocked_ms += gate_started.elapsed().as_secs_f64() * 1000.0;
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }

        if transition_started && !transitioned {
            transitioned = true;
            environment = 1;
            retired_texture = Some(assets.textures[0].handle);
            println!(
                "runtime_stage=transition status=active frame={frame} environment=generated-b texture_ready={texture1_ready} class=measured"
            );
            stage_transition = true;
        }

        let control: ControllerFrame = controller.poll(frame)?;
        controller_frames += 1;
        let menu_open = control.buttons & victory_reborn_runtime::input_audio::BUTTON_MENU != 0
            && control.buttons & victory_reborn_runtime::input_audio::BUTTON_ACCEPT == 0;
        if menu_open && !stage_menu {
            stage_menu = true;
            menus_opened += 1;
            println!(
                "runtime_stage=menu status=open frame={frame} source=synthetic-controller class=measured"
            );
        }
        if control.buttons & victory_reborn_runtime::input_audio::BUTTON_ACCEPT != 0
            && accepts_seen == 0
        {
            accepts_seen += 1;
            println!(
                "runtime_stage=menu status=accept frame={frame} source=synthetic-controller class=measured"
            );
        }
        if !menu_open {
            yaw += control.left_x as f32 / 32_768.0 * 0.035;
            pitch = (pitch + control.left_y as f32 / 32_768.0 * 0.02).clamp(-0.5, 0.5);
        }

        if frame.is_multiple_of(AUDIO_EVERY_FRAMES) {
            audio.submit(&AudioFrame {
                format: audio_format,
                samples: vec![0; AUDIO_SAMPLES_PER_FRAME],
            })?;
            audio_frames += 1;
        }

        let (_, view_proj) = camera(camera_radius, yaw, pitch, width as f32 / height as f32);
        let tint = if environment == 0 {
            if menu_open {
                [0.55, 0.6, 0.75, 1.0]
            } else {
                [0.82, 0.9, 1.0, 1.0]
            }
        } else if menu_open {
            [0.75, 0.55, 0.45, 1.0]
        } else {
            [1.0, 0.78, 0.55, 1.0]
        };
        let draws = build_draws(
            &assets,
            environment,
            objects,
            view_proj,
            frame as f32 * 0.013,
            tint,
        );
        let triangles = draws
            .iter()
            .map(|draw| {
                assets
                    .meshes
                    .iter()
                    .find(|mesh| mesh.index == draw.index)
                    .map(|mesh| u64::from(mesh.triangles))
                    .unwrap_or(0)
            })
            .sum::<u64>();
        let active_started = Instant::now();
        renderer.draw_stress(&registry, &swap, &draws, Some([255, 0, 255, 255]))?;
        let active_ms = active_started.elapsed().as_secs_f64() * 1000.0;
        let stress = renderer.last_stress();
        if stress.center_pixel != [255, 0, 255, 255] {
            return fail(format!(
                "frame {frame}: verification marker mismatch: {:?}",
                stress.center_pixel
            ));
        }
        if stress.non_black_pixels == 0 || stress.unique_colors < 2 {
            return fail(format!(
                "frame {frame}: frame is not visibly rendered: non_black={} unique_colors={}",
                stress.non_black_pixels, stress.unique_colors
            ));
        }
        last_marker = stress.center_pixel;
        last_non_black = stress.non_black_pixels;
        last_unique_colors = stress.unique_colors;
        last_readback_checked = true;
        let timings = renderer.last_draw_timings();
        frame_stats.bind_ms += timings.bind_ms;
        frame_stats.record_ms += timings.record_ms;
        frame_stats.submit_ms += timings.submit_ms;
        frame_stats.gpu_ms += timings.gpu_execute_ms;
        frame_stats.present_ms += timings.present_ms;
        frame_stats.readback_ms += timings.readback_ms;
        frame_stats.timestamp_ms += stress.gpu_timestamp_ms;
        frame_stats.draws += stress.draws;
        frame_stats.triangles += triangles;

        // The old environment's last draw has fenced. Retire it if the
        // registry has no outstanding reader; never bypass a live pin.
        if let Some(handle) = retired_texture {
            match registry
                .mark_cold(handle)
                .and_then(|_| registry.reclaim(handle))
            {
                Ok(bytes) => {
                    reclaimed_texture_bytes += bytes;
                    retired_texture = None;
                    readiness.retire(texture0_key)?;
                    println!(
                        "runtime_resource status=retired kind=texture environment=0 bytes={bytes} fence=completed class=measured"
                    );
                }
                Err(error) => {
                    println!(
                        "runtime_resource status=retire-pending kind=texture environment=0 error={error} class=deferred"
                    );
                }
            }
        }

        if !stage_first_frame {
            stage_first_frame = true;
            println!(
                "runtime_stage=first_frame status=verified frame={frame} marker={last_marker:?} non_black={last_non_black} unique_colors={last_unique_colors} draws={} class=measured",
                stress.draws
            );
        }
        if frame >= 100 && !stage_continuous {
            stage_continuous = true;
            println!(
                "runtime_stage=continuous status=running frame={frame} gated_frames={gate_blocked_frames} class=measured"
            );
        }
        if objects >= 512 && !stage_dense {
            stage_dense = true;
            println!(
                "runtime_stage=dense status=running frame={frame} objects={objects} draws={} class=measured",
                stress.draws
            );
        }

        let mut wall_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        if target_ms > 0.0 && wall_ms < target_ms {
            std::thread::sleep(Duration::from_secs_f64((target_ms - wall_ms) / 1000.0));
            wall_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        }
        frame_stats.frame_wall.push(wall_ms);
        frame_stats.active.push(active_ms);

        if frame.is_multiple_of(100) || frame + 1 == frames {
            let memory = process_memory()?;
            let video = device.query_video_memory()?;
            sampled_peak_commit = sampled_peak_commit.max(memory.committed_bytes);
            sampled_peak_ws = sampled_peak_ws.max(memory.working_set_bytes);
            os_peak_commit = os_peak_commit.max(memory.peak_pagefile_bytes);
            os_peak_ws = os_peak_ws.max(memory.peak_working_set_bytes);
            peak_dedicated = peak_dedicated.max(video.dedicated.current_usage);
            peak_shared = peak_shared.max(video.shared.current_usage);
            min_available_dedicated =
                min_available_dedicated.min(video.dedicated.available_for_reservation);
            if memory.committed_bytes > MAX_MEMORY_BYTES
                || video.dedicated.current_usage * 100
                    > video.dedicated.budget.saturating_sub(1) * 95
            {
                return fail(format!(
                    "critical memory pressure: committed={} dedicated={} budget={}",
                    memory.committed_bytes, video.dedicated.current_usage, video.dedicated.budget
                ));
            }
        }
    }

    let loop_seconds = loop_started.elapsed().as_secs_f64();
    transfers.drain(&registry)?;
    let process_end = process_memory()?;
    let video_end = device.query_video_memory()?;
    os_peak_commit = os_peak_commit.max(process_end.peak_pagefile_bytes);
    os_peak_ws = os_peak_ws.max(process_end.peak_working_set_bytes);
    let readiness_snapshot = readiness.snapshot();
    if !readiness_snapshot.missing.is_empty() {
        return fail(format!(
            "runtime ended with required resources missing: {:?}",
            readiness_snapshot.missing
        ));
    }
    if !last_readback_checked {
        return fail("runtime rendered no verified frame");
    }
    let mut sorted_wall = frame_stats.frame_wall.clone();
    sorted_wall.sort_by(f64::total_cmp);
    let mut sorted_active = frame_stats.active.clone();
    sorted_active.sort_by(f64::total_cmp);
    let drawn = frame_stats.frame_wall.len() as u64;
    let native_fps = drawn as f64 / loop_seconds.max(1e-9);
    let avg_wall = mean(&frame_stats.frame_wall);
    let p99 = percentile(&sorted_wall, 0.99);
    let p99_9 = percentile(&sorted_wall, 0.999);
    let max_wall = sorted_wall.last().copied().unwrap_or(0.0);
    let over_40 = frame_stats
        .frame_wall
        .iter()
        .filter(|value| **value > 40.0)
        .count();
    let over_50 = frame_stats
        .frame_wall
        .iter()
        .filter(|value| **value > 50.0)
        .count();
    let projection = format!(
        "runtime_result status=complete frames_requested={frames} frames_drawn={drawn} loop_seconds={loop_seconds:.3} native_fps={native_fps:.3} avg_frame_ms={avg_wall:.3} p99_ms={p99:.3} p99_9_ms={p99_9:.3} max_frame_ms={max_wall:.3} over_40ms={over_40} over_50ms={over_50} gate_blocked_frames={gate_blocked_frames} gate_blocked_ms={gate_blocked_ms:.3} "
    );
    print!("{projection}");
    println!(
        "class=measured source=full-frame-wall presentation={}",
        if no_present { "disabled" } else { "enabled" }
    );
    println!(
        "runtime_cpu_ms bind_avg={:.3} record_avg={:.3} submit_avg={:.3} gpu_execute_avg={:.3} present_avg={:.3} readback_avg={:.3} timestamp_avg={:.3} class=measured source=d3d12-timestamps",
        frame_stats.bind_ms / drawn.max(1) as f64,
        frame_stats.record_ms / drawn.max(1) as f64,
        frame_stats.submit_ms / drawn.max(1) as f64,
        frame_stats.gpu_ms / drawn.max(1) as f64,
        frame_stats.present_ms / drawn.max(1) as f64,
        frame_stats.readback_ms / drawn.max(1) as f64,
        frame_stats.timestamp_ms / drawn.max(1) as f64,
    );
    println!(
        "runtime_memory sampled_peak_private_commit_bytes={sampled_peak_commit} sampled_peak_working_set_bytes={sampled_peak_ws} os_peak_private_commit_bytes={os_peak_commit} os_peak_working_set_bytes={os_peak_ws} final_private_commit_bytes={} final_working_set_bytes={} peak_dedicated_vram_usage_bytes={peak_dedicated} peak_shared_gpu_usage_bytes={peak_shared} min_dedicated_available_bytes={min_available_dedicated} hard_page_faults=unavailable source=getprocessmemoryinfo+dxgi",
        process_end.committed_bytes, process_end.working_set_bytes
    );
    println!(
        "runtime_validation first_frame=verified continuous={stage_continuous} menu_input={stage_menu} menu_ui=unavailable accepts={accepts_seen} transition={stage_transition} transition_content=generated-variant dense={stage_dense} camera=rotating_orbit readback_each_frame={last_readback_checked} marker={last_marker:?} non_black={last_non_black} unique_colors={last_unique_colors} reclaimed_texture_bytes={reclaimed_texture_bytes} class=measured"
    );
    println!(
        "runtime_streaming final_preload_complete_frame={preload_complete_frame} preload_items={preload_items} submitted={preload_submitted} texture1_ready={texture1_ready} copy_stats={:?} class=measured source=copy-queue-readback",
        transfers.stats()
    );
    println!(
        "runtime_audio sink=null frames_submitted={audio_frames} samples_per_frame={AUDIO_SAMPLES_PER_FRAME} controller_frames={controller_frames} menus={menus_opened} class=measured source=synthetic-boundary"
    );
    println!(
        "runtime_readiness_final required={} ready={} pending={} failed={} failures={:?} class=measured",
        readiness_snapshot.required,
        readiness_snapshot.ready,
        readiness_snapshot.pending,
        readiness_snapshot.failed,
        readiness_snapshot.failures
    );
    println!(
        "runtime_framegen status=unavailable reason=motion_vectors_presentation_history_and_actual_title_backend_not_integrated class=unavailable"
    );
    println!(
        "runtime_display output_fps=not-generated native_present={} hidden_dwm_limitation=true class=measured",
        !no_present
    );
    println!(
        "runtime_memory_budget project_limit_bytes={MAX_MEMORY_BYTES} headroom_bytes={} dedicated_headroom_bytes={} class=derived",
        MAX_MEMORY_BYTES.saturating_sub(os_peak_commit),
        video_end.dedicated.budget.saturating_sub(peak_dedicated)
    );
    println!("runtime_stage=sustained status=complete class=measured");
    println!("runtime_result_status=complete class=measured");
    Ok(())
}
