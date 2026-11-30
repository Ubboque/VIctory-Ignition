//! Standalone integrated renderer stress benchmark.
//!
//! This path uses the real registry, D3D12 backing provider, asynchronous COPY
//! queue and the multi-object stress pipeline. It deliberately does not render
//! an empty draw: every object has indexed geometry, a material texture, depth
//! testing and a deterministic object transform. Textures are uploaded as a
//! coarse mip chain during warm-up and refined over the measured run through the
//! bounded COPY queue, so the draw stream runs concurrently with streaming.

use crate::scene::SHADER;
use crate::shader_stress::{
    AsyncCompiler, ShaderCompileStats, ShaderVariant, compile_library, generate_variants,
};
use std::collections::VecDeque;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use victory_reborn_core::resource::Texture2d;
use victory_reborn_core::{FrameId, Range64, ResourceClass, ResourceId};
use victory_reborn_d3d12::scene::{SceneRenderer, StressDraw};
use victory_reborn_d3d12::transfer::{MAX_ITEMS, SLOTS, TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device, process_memory,
};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};

type Registry = UnifiedRegistry<D3dBackingProvider>;
type Result<T> = std::result::Result<T, Box<dyn Error>>;

const GEOMETRY_BASE: u64 = 100_000;
const INDEX_BASE: u64 = 120_000;
const VIEW_GEOMETRY_BASE: u64 = 180_000;
const VIEW_INDEX_BASE: u64 = 190_000;
const TEXTURE_BASE: u64 = 300_000;
const RECLAIM_BASE: u64 = 400_000;
const RECLAIM_BYTES: u64 = 1 << 20;
const MESHES: usize = 24;
const DUPLICATE_MESHES: usize = 4;
const MAX_MEMORY_BYTES: u64 = 10_000_000_000;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

fn arg(args: &[String], name: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let Some(at) = args.iter().position(|arg| arg == name) else {
        return Ok(default);
    };
    let value = args
        .get(at + 1)
        .ok_or_else(|| format!("missing {name} value"))?
        .parse::<u64>()
        .map_err(|_| format!("invalid {name} value"))?;
    if !(min..=max).contains(&value) {
        return Err(format!("{name} must be {min}..={max}").into());
    }
    Ok(value)
}

#[derive(Clone, Copy)]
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

fn model(position: [f32; 3], scale: f32, yaw: f32, pitch: f32) -> Mat4 {
    let (s, c) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let scale_m = Mat4([
        scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);
    let yaw_m = Mat4([
        c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);
    let pitch_m = Mat4([
        1.0, 0.0, 0.0, 0.0, 0.0, cp, sp, 0.0, 0.0, -sp, cp, 0.0, 0.0, 0.0, 0.0, 1.0,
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
    scale_m.mul(yaw_m).mul(pitch_m).mul(translate)
}

fn vertex(out: &mut Vec<u8>, position: [f32; 3], uv: [f32; 2], color: [f32; 4]) {
    for value in position {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in uv {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in color {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn make_grid(subdivisions: u32, color: [f32; 4]) -> (Vec<u8>, Vec<u8>, u32) {
    let mut vertices = Vec::new();
    let side = subdivisions + 1;
    for y in 0..side {
        for x in 0..side {
            let u = x as f32 / subdivisions as f32;
            let v = y as f32 / subdivisions as f32;
            vertex(
                &mut vertices,
                [u * 2.0 - 1.0, v * 2.0 - 1.0, 0.0],
                [u, v],
                color,
            );
        }
    }
    let mut indices = Vec::new();
    for y in 0..subdivisions {
        for x in 0..subdivisions {
            let i = y * side + x;
            for index in [i, i + side, i + 1, i + 1, i + side, i + side + 1] {
                indices.extend_from_slice(&index.to_le_bytes());
            }
        }
    }
    let count = indices.len() as u32 / 4;
    (vertices, indices, count)
}

fn make_cube(color: [f32; 4]) -> (Vec<u8>, Vec<u8>, u32) {
    // Six independent faces keep UVs and face colours explicit.
    let faces = [
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (face, (normal, tangent, bitangent)) in faces.iter().enumerate() {
        let base = (face * 4) as u32;
        let face_color = [
            (color[0] * (0.8 + face as f32 * 0.03)).min(1.0),
            (color[1] * (0.8 + face as f32 * 0.03)).min(1.0),
            (color[2] * (0.8 + face as f32 * 0.03)).min(1.0),
            color[3],
        ];
        for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            let position = [
                normal[0] + tangent[0] * (u - 0.5) * 2.0 + bitangent[0] * (v - 0.5) * 2.0,
                normal[1] + tangent[1] * (u - 0.5) * 2.0 + bitangent[1] * (v - 0.5) * 2.0,
                normal[2] + tangent[2] * (u - 0.5) * 2.0 + bitangent[2] * (v - 0.5) * 2.0,
            ];
            vertex(&mut vertices, position, [u, v], face_color);
        }
        for index in [0, 1, 2, 0, 2, 3] {
            indices.extend_from_slice(&(base + index).to_le_bytes());
        }
    }
    let count = indices.len() as u32 / 4;
    (vertices, indices, count)
}

#[derive(Clone, Copy)]
pub(crate) struct Mesh {
    pub(crate) vertex: ResourceHandle,
    pub(crate) index: ResourceHandle,
    pub(crate) index_count: u32,
    pub(crate) triangles: u32,
}

pub(crate) struct Texture {
    pub(crate) handle: ResourceHandle,
    pub(crate) shape: Texture2d,
    pub(crate) first_mip: u32,
}

pub(crate) struct Assets {
    pub(crate) meshes: Vec<Mesh>,
    pub(crate) textures: Vec<Texture>,
    pub(crate) texture_bytes: u64,
    pub(crate) shared_views: u64,
}

struct Object {
    mesh: usize,
    texture: usize,
    model: Mat4,
    position: [f32; 3],
    transparent: bool,
    tint: [f32; 4],
    pipeline: u32,
}

pub(crate) fn texture_shape(index: usize) -> Texture2d {
    let width = [32u32, 64, 128, 64][index % 4];
    Texture2d {
        width,
        height: width,
        mip_levels: width.ilog2() + 1,
        format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
    }
}

pub(crate) fn texture_mip_bytes(index: usize, mip: u32, shape: Texture2d) -> Vec<u8> {
    let (width, height) = shape.dimensions(mip).expect("valid mip");
    let mut bytes = Vec::with_capacity(shape.mip_bytes(mip).expect("bounded mip") as usize);
    for y in 0..height {
        for x in 0..width {
            let seed = index as u32;
            bytes.extend_from_slice(&[
                ((x * 7 + y * 3 + seed * 13 + mip * 31) & 0xFF) as u8,
                ((x * 3 + y * 11 + seed * 7 + mip * 17) & 0xFF) as u8,
                ((x ^ y) + seed * 5 + mip * 23) as u8,
                255,
            ]);
        }
    }
    bytes
}

pub(crate) fn upload_batch(
    transfers: &mut TransferQueue,
    registry: &Registry,
    requests: Vec<TransferRequest>,
) -> Result<()> {
    for chunk in requests.chunks(MAX_ITEMS) {
        while transfers.in_flight() >= SLOTS {
            transfers.wait_for_capacity(registry)?;
        }
        let batch = chunk
            .iter()
            .map(|request| TransferRequest {
                handle: request.handle,
                frame: request.frame,
                mip: request.mip,
                bytes: request.bytes.clone(),
            })
            .collect::<Vec<_>>();
        if transfers.try_submit(registry, batch)?.is_none() {
            return fail("unexpected upload backpressure for a free COPY slot");
        }
        transfers.poll(registry)?;
    }
    transfers.drain(registry)?;
    Ok(())
}

pub(crate) fn build_assets(
    registry: &Registry,
    transfers: &mut TransferQueue,
    texture_count: usize,
    frame: FrameId,
) -> Result<(Assets, Duration)> {
    let started = Instant::now();
    let mut requests = Vec::new();
    let mut meshes = Vec::with_capacity(MESHES);
    for index in 0..MESHES {
        let (vertices, indices, index_count) = make_mesh(index);
        let vertex = registry.declare_with_id(
            ResourceId::new(GEOMETRY_BASE + index as u64),
            Range64::new(0, vertices.len() as u64),
            ResourceClass::Buffer,
        )?;
        let index_handle = registry.declare_with_id(
            ResourceId::new(INDEX_BASE + index as u64),
            Range64::new(0, indices.len() as u64),
            ResourceClass::Buffer,
        )?;
        requests.push(TransferRequest {
            handle: vertex,
            frame,
            mip: None,
            bytes: vertices,
        });
        requests.push(TransferRequest {
            handle: index_handle,
            frame,
            mip: None,
            bytes: indices,
        });
        meshes.push(Mesh {
            vertex,
            index: index_handle,
            index_count,
            triangles: index_count / 3,
        });
    }
    upload_batch(transfers, registry, requests)?;
    // Shared immutable geometry views. These are separate registry identities
    // that point at the same verified backing; objects reference both the
    // owners and the views, so draw binding and lifetime checks exercise the
    // shared path without copying the mesh bytes again.
    let mut shared_views = 0u64;
    for index in 0..DUPLICATE_MESHES {
        let source = meshes[index];
        let vertex = registry.declare_with_id(
            ResourceId::new(VIEW_GEOMETRY_BASE + index as u64),
            Range64::new(0, registry.record(source.vertex)?.size),
            ResourceClass::Buffer,
        )?;
        registry.publish_view(vertex, source.vertex, 0, frame)?;
        let index_handle = registry.declare_with_id(
            ResourceId::new(VIEW_INDEX_BASE + index as u64),
            Range64::new(0, registry.record(source.index)?.size),
            ResourceClass::Buffer,
        )?;
        registry.publish_view(index_handle, source.index, 0, frame)?;
        meshes.push(Mesh {
            vertex,
            index: index_handle,
            index_count: source.index_count,
            triangles: source.triangles,
        });
        shared_views += 2;
    }

    let mut textures = Vec::with_capacity(texture_count);
    let mut coarse = Vec::with_capacity(texture_count);
    let mut texture_bytes = 0u64;
    for index in 0..texture_count {
        let shape = texture_shape(index);
        let handle = registry
            .declare_texture_with_id(ResourceId::new(TEXTURE_BASE + index as u64), shape)?;
        let coarse_mip = shape.mip_levels - 1;
        coarse.push(TransferRequest {
            handle,
            frame,
            mip: Some(coarse_mip),
            bytes: texture_mip_bytes(index, coarse_mip, shape),
        });
        texture_bytes =
            texture_bytes.saturating_add(shape.logical_bytes().ok_or("texture byte overflow")?);
        textures.push(Texture {
            handle,
            shape,
            first_mip: coarse_mip,
        });
    }
    // Coarse mips first. Every batch contains different texture owners.
    upload_batch(transfers, registry, coarse)?;
    Ok((
        Assets {
            meshes,
            textures,
            texture_bytes,
            shared_views,
        },
        started.elapsed(),
    ))
}

/// One bounded allocation/upload/reclaim cycle. This exercises the real
/// registry backing release path during the measured loop without changing the
/// visible asset set or the draw stream. The transfer claim is released by the
/// verified COPY completion before the backing is reclaimed.
fn reclaim_cycle(
    registry: &Registry,
    transfers: &mut TransferQueue,
    cycle: u64,
    frame: FrameId,
) -> Result<u64> {
    let handle = registry.declare_with_id(
        ResourceId::new(RECLAIM_BASE + cycle),
        Range64::new(0, RECLAIM_BYTES),
        ResourceClass::Buffer,
    )?;
    while transfers.in_flight() >= SLOTS {
        transfers.wait_for_capacity(registry)?;
    }
    let request = TransferRequest {
        handle,
        frame,
        mip: None,
        bytes: vec![0x5A; RECLAIM_BYTES as usize],
    };
    if transfers.try_submit(registry, vec![request])?.is_none() {
        return fail("unexpected reclamation upload backpressure");
    }
    transfers.drain(registry)?;
    // Cool only the scratch identity, then reclaim it. This never runs a global
    // temperature pass that could make live draw assets look evictable.
    registry.mark_cold(handle)?;
    let reclaimed = registry.reclaim(handle)?;
    if reclaimed < RECLAIM_BYTES {
        return fail(format!(
            "reclamation released {reclaimed} bytes, expected at least {RECLAIM_BYTES}"
        ));
    }
    Ok(reclaimed)
}

pub(crate) fn update_first_mips(registry: &Registry, textures: &mut [Texture]) -> Result<()> {
    for texture in textures {
        let mask = registry.texture_mips(texture.handle)?;
        texture.first_mip = (0..texture.shape.mip_levels)
            .find(|mip| mask & (1 << mip) != 0)
            .ok_or("texture has no initialized mip")?;
    }
    Ok(())
}

fn make_mesh(index: usize) -> (Vec<u8>, Vec<u8>, u32) {
    let color = [
        0.35 + (index % 5) as f32 * 0.13,
        0.3 + (index % 7) as f32 * 0.09,
        0.4 + (index % 3) as f32 * 0.2,
        1.0,
    ];
    if index < 16 {
        make_grid((index % 16 + 1) as u32, color)
    } else {
        make_cube(color)
    }
}

fn build_objects(count: usize, meshes: usize, textures: usize) -> Vec<Object> {
    let side = (count as f32).sqrt().ceil() as usize;
    let spacing = 0.85f32;
    let mut objects = Vec::with_capacity(count);
    for index in 0..count {
        let x = (index % side) as f32 - side as f32 * 0.5;
        let y = (index / side % side) as f32 - side as f32 * 0.5;
        let z = ((index * 37 % 1000) as f32 / 1000.0) * 6.0 - 3.0;
        let position = [x * spacing, y * spacing, z];
        let yaw = (index as f32 * 0.71).sin() * 0.8;
        let pitch = (index as f32 * 0.37).cos() * 0.35;
        let scale = 0.22 + (index * 17 % 100) as f32 / 100.0 * 0.25;
        let transparent = index % 17 == 0;
        let hue = (index * 29 % 255) as f32 / 255.0;
        let tint = [
            0.55 + hue * 0.35,
            0.45 + (hue * 1.7).fract() * 0.35,
            0.5 + (hue * 2.3).fract() * 0.3,
            if transparent { 0.35 } else { 1.0 },
        ];
        objects.push(Object {
            mesh: (index * 7) % meshes,
            texture: (index * 13) % textures,
            model: model(position, scale, yaw, pitch),
            position,
            transparent,
            tint,
            pipeline: if transparent { 1 } else { 0 },
        });
    }
    objects
}

fn camera(frame: u64, side: usize, aspect: f32) -> ([f32; 3], Mat4) {
    let t = frame as f32;
    let cut = if (frame / 1_500).is_multiple_of(2) {
        0.0
    } else {
        1.35
    };
    let burst = if frame % 900 < 90 {
        (frame % 900) as f32 * 0.02
    } else {
        0.0
    };
    let angle = t * 0.018 + cut + burst;
    let radius = side as f32 * 0.82 + (t * 0.01).sin() * 2.0;
    let eye = [
        angle.cos() * radius,
        side as f32 * 0.12 + (t * 0.02).sin() * side as f32 * 0.05,
        angle.sin() * radius,
    ];
    let target = [
        (t * 0.006).sin() * 3.0,
        (t * 0.009).cos() * (side as f32 * 0.03).min(0.6),
        (t * 0.004).sin() * 2.0,
    ];
    let view = look_at(eye, target, [0.0, 1.0, 0.0]);
    let projection = perspective(60.0f32.to_radians(), aspect, 0.1, 500.0);
    (eye, view.mul(projection))
}

fn build_draws(
    objects: &[Object],
    textures: &[Texture],
    assets: &Assets,
    view_proj: Mat4,
    eye: [f32; 3],
    out: &mut Vec<StressDraw>,
) {
    out.clear();
    let mut transparent = Vec::new();
    for object in objects {
        let mvp = object.model.mul(view_proj);
        let draw = StressDraw {
            vertex: assets.meshes[object.mesh].vertex,
            index: assets.meshes[object.mesh].index,
            texture: textures[object.texture].handle,
            texture_slot: object.texture as u32,
            first_mip: textures[object.texture].first_mip,
            index_count: assets.meshes[object.mesh].index_count,
            mvp: mvp.0,
            tint: object.tint,
            transparent: object.transparent,
            pipeline: object.pipeline,
        };
        if object.transparent {
            let dx = object.position[0] - eye[0];
            let dy = object.position[1] - eye[1];
            let dz = object.position[2] - eye[2];
            transparent.push((dx * dx + dy * dy + dz * dz, draw));
        } else {
            out.push(draw);
        }
    }
    out.sort_by_key(|draw| draw.pipeline);
    transparent.sort_by(|a, b| {
        a.1.pipeline
            .cmp(&b.1.pipeline)
            .then_with(|| b.0.total_cmp(&a.0))
    });
    out.extend(transparent.into_iter().map(|(_, draw)| draw));
}

#[derive(Default)]
struct PipelineTotals {
    created: u64,
    batches: u64,
    total_ms: f64,
    max_batch_ms: f64,
}

fn add_pipeline_batches(
    renderer: &mut SceneRenderer,
    variants: &[ShaderVariant],
    bytecode: &[Vec<u8>],
    batch_size: usize,
) -> Result<PipelineTotals> {
    let mut totals = PipelineTotals::default();
    for start in (0..variants.len()).step_by(batch_size.max(1)) {
        let end = (start + batch_size).min(variants.len());
        let batch = (start..end)
            .map(|index| (bytecode[index].clone(), variants[index].blend))
            .collect::<Vec<_>>();
        let started = Instant::now();
        let result = renderer.add_stress_pipelines(&batch)?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        if result.created != batch.len() as u32 {
            return fail("pipeline creation returned an unexpected count");
        }
        totals.created += u64::from(result.created);
        totals.batches += 1;
        totals.total_ms += elapsed;
        totals.max_batch_ms = totals.max_batch_ms.max(elapsed);
    }
    Ok(totals)
}

/// Assign representative active pipeline variants to the frame's objects. The
/// active window rotates by `active_count` every frame, so all library entries
/// are used over a sustained run without executing the whole library each frame.
fn assign_shader_pipelines(
    objects: &mut [Object],
    variants: &[ShaderVariant],
    ready: &[bool],
    active_count: usize,
    frame: u64,
    seen: &mut [bool],
) -> usize {
    if variants.is_empty() {
        return 0;
    }
    let count = variants.len();
    let active_count = active_count.clamp(1, count).min(64);
    let base = (frame as usize * active_count) % count;
    let active = (0..active_count)
        .map(|offset| (base + offset) % count)
        .collect::<Vec<_>>();
    let transparent_variant = active
        .iter()
        .copied()
        .find(|id| variants[*id].blend && ready[*id]);
    let mut bound = 0usize;
    for (index, object) in objects.iter_mut().enumerate() {
        let selected = if object.transparent {
            transparent_variant
        } else {
            Some(active[index % active.len()])
        };
        if let Some(variant) = selected.filter(|id| ready[*id]) {
            object.pipeline = 2 + variant as u32;
            seen[variant] = true;
            bound += 1;
        } else if object.transparent {
            object.pipeline = 1;
        } else {
            object.pipeline = 0;
        }
    }
    bound
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn low_average(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let count = ((sorted.len() as f64 * fraction).ceil() as usize).max(1);
    let sum: f64 = sorted[sorted.len() - count..].iter().sum();
    sum / count as f64
}

#[derive(Default)]
struct Totals {
    frames: u64,
    active_ms: f64,
    loop_ms: f64,
    bind_ms: f64,
    record_ms: f64,
    submit_ms: f64,
    gpu_wait_ms: f64,
    gpu_timestamp_ms: f64,
    present_ms: f64,
    readback_ms: f64,
    pacing_ms: f64,
    draw_count: u64,
    opaque_draws: u64,
    transparent_draws: u64,
    triangles: u64,
    frame_ms: Vec<f64>,
    active: Vec<f64>,
    sampled_peak_private_commit: u64,
    sampled_peak_working_set: u64,
    os_peak_private_commit: u64,
    os_peak_working_set: u64,
    peak_dedicated: u64,
    peak_shared: u64,
    copy_busy_frames: u64,
    reclaim_cycles: u64,
    reclaim_bytes: u64,
    reclaim_ms: f64,
    pipeline_switches: u64,
    pipeline_switch_ms: f64,
    build_ms: f64,
}

impl Totals {
    fn push(&mut self, active_ms: f64, loop_ms: f64) {
        self.frames += 1;
        self.active_ms += active_ms;
        self.loop_ms += loop_ms;
        self.active.push(active_ms);
        self.frame_ms.push(loop_ms);
    }
}

fn mean(total: f64, frames: u64) -> f64 {
    if frames == 0 {
        0.0
    } else {
        total / frames as f64
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let objects = arg(args, "--objects", 500, 1, 20_000)? as usize;
    let textures = arg(args, "--textures", 128, 1, 2048)? as usize;
    let width = arg(args, "--width", 512, 64, 3840)? as u32;
    let height = arg(args, "--height", 512, 64, 2160)? as u32;
    let shader_count = arg(args, "--shader-count", 0, 0, 26_000)? as usize;
    let shader_workers = arg(args, "--shader-workers", 8, 1, 8)? as usize;
    let shader_active = arg(args, "--shader-active", 24, 1, 64)? as usize;
    let shader_pipeline_batch = arg(args, "--shader-pipeline-batch", 64, 1, 256)? as usize;
    let shader_scenario = args
        .iter()
        .position(|arg| arg == "--shader-scenario")
        .and_then(|position| args.get(position + 1))
        .map(String::as_str)
        .unwrap_or("off");
    if !matches!(shader_scenario, "off" | "cold" | "warm" | "async") {
        return fail("--shader-scenario must be off, cold, warm or async");
    }
    if shader_scenario != "off" && shader_count == 0 {
        return fail("--shader-scenario requires a nonzero --shader-count");
    }
    let frames = arg(args, "--frames", 2_000, 1, 100_000)?;
    let warmup = arg(args, "--warmup", 240, 0, 20_000)?;
    let fps_cap = arg(args, "--fps", 0, 0, 240)?;
    let uncapped = args.iter().any(|arg| arg == "--uncapped");
    let no_present = args.iter().any(|arg| arg == "--no-present");
    if !uncapped && fps_cap == 0 {
        return fail("stress benchmark requires --uncapped or --fps 30|60");
    }
    let present_sync = if uncapped { 0 } else { 1 };
    let presentation = if no_present { "disabled" } else { "enabled" };
    let mode = if uncapped {
        if no_present {
            "uncapped-no-present"
        } else {
            "uncapped-present"
        }
    } else {
        if fps_cap == 30 {
            "capped-30"
        } else if fps_cap == 60 {
            "capped-60"
        } else {
            "capped"
        }
    };
    let side = (objects as f32).sqrt().ceil() as usize;
    let target_frame_ms = if fps_cap == 0 {
        0.0
    } else {
        1000.0 / fps_cap as f64
    };
    println!("stress_scope=integrated-renderer-synthetic class=contract");
    println!(
        "stress_workload objects={objects} draws_per_frame={objects} unique_textures={textures} meshes={MESHES} render_width={width} render_height={height} frames={frames} warmup={warmup} mode={mode} present_sync={present_sync} presentation={presentation} class=policy-input"
    );
    println!("stress_claim=not-gameplay-not-title-translation class=contract");
    println!(
        "stress_unsupported=depth_prepass,shadow_maps,lighting,material_pipeline_cache,reusable_heap_pool,index_buffer_pool,multiple_render_passes,visible_asset_eviction,separate_compute_queue,authentic_normal_maps,shadow_map_sampling class=unavailable"
    );
    let device = detect_device()?;
    for line in device.info.report_lines() {
        println!("stress_{line}");
    }
    let initial_video = device.query_video_memory()?;
    for line in initial_video.report_lines() {
        println!("stress_before_{line}");
    }
    let initial_process = process_memory()?;
    for line in initial_process.report_lines("stress_before_") {
        println!("{line}");
    }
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
        "stress_render_target width={} height={} depth_format=D32_FLOAT color_format=R8G8B8A8_UNORM source=dxgi_swap_chain_getbuffer upscaled=false class=measured",
        actual.back_buffer_width, actual.back_buffer_height
    );
    let aspect = width as f32 / height as f32;
    let mut renderer =
        SceneRenderer::new_stress(&device.device, queue, &swap, SHADER, textures as u32)?;
    renderer.set_present_sync(present_sync)?;
    renderer.set_present_enabled(!no_present);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let (mut assets, upload_elapsed) =
        build_assets(&registry, &mut transfers, textures, FrameId::new(1))?;
    println!(
        "stress_upload_elapsed_seconds={:.3} texture_payload_bytes={} staging_bytes={} copy_stats={:?} class=measured source=copy-queue-readback",
        upload_elapsed.as_secs_f64(),
        assets.texture_bytes,
        transfers.staging_bytes(),
        transfers.stats()
    );
    update_first_mips(&registry, &mut assets.textures)?;
    let mut objects = build_objects(objects, assets.meshes.len(), textures);
    let mut draws = Vec::with_capacity(objects.len());
    let (_, initial_view_proj) = camera(0, side, aspect);
    build_draws(
        &objects,
        &assets.textures,
        &assets,
        initial_view_proj,
        camera(0, side, aspect).0,
        &mut draws,
    );
    let triangles_per_frame: u64 = objects
        .iter()
        .map(|object| u64::from(assets.meshes[object.mesh].triangles))
        .sum();
    println!(
        "stress_scene resident_objects={} resident_textures={} resident_meshes={} shared_views={} dedup_proof=unavailable class=unavailable draw_records={} triangles_per_frame={triangles_per_frame} side={side} class=derived source=generated-assets",
        objects.len(),
        assets.textures.len(),
        assets.meshes.len(),
        assets.shared_views,
        draws.len(),
    );

    // Optional shader-variant scenarios. The object, texture, streaming and
    // draw-count contract is unchanged; only the material pipeline changes.
    let mut variants: Option<Arc<Vec<ShaderVariant>>> = None;
    let mut pipeline_ready: Vec<bool> = Vec::new();
    let mut variant_seen: Vec<bool> = Vec::new();
    let mut async_compiler: Option<AsyncCompiler> = None;
    let mut async_pending: Vec<Option<Vec<u8>>> = Vec::new();
    let mut next_async_id = 0usize;
    let mut compile_stats: Option<ShaderCompileStats> = None;
    let pipeline_totals: PipelineTotals;
    let mut async_pipeline_ms = 0.0f64;
    let mut async_pipeline_max_ms = 0.0f64;
    let mut async_pipeline_batches = 0u64;
    let mut async_pipeline_stall_frames = 0u64;
    if shader_scenario != "off" {
        let generated = Arc::new(generate_variants(shader_count));
        let source_bytes: u64 = generated
            .iter()
            .map(|variant| variant.source.len() as u64)
            .sum();
        let blend_variants = generated.iter().filter(|variant| variant.blend).count();
        println!(
            "stress_shader_library variants={} source_bytes={} blend_variants={} feature_bits=15 class=derived source=generated-hlsl",
            generated.len(),
            source_bytes,
            blend_variants
        );
        if shader_scenario == "async" {
            let initial = shader_count.min(256);
            let (bytes, stats) = compile_library(&generated[..initial], shader_workers)?;
            println!(
                "stress_shader_compile phase=async-initial variants={} compiled={} workers={} wall_seconds={:.3} avg_ms={:.3} max_ms={:.3} bytecode_bytes={} unique_bytecodes={} class=measured source=d3dcompile",
                stats.variants,
                stats.compiled,
                stats.workers,
                stats.wall_seconds,
                stats.avg_ms,
                stats.max_ms,
                stats.bytecode_bytes,
                stats.unique_bytecodes
            );
            compile_stats = Some(stats);
            pipeline_totals = add_pipeline_batches(
                &mut renderer,
                &generated[..initial],
                &bytes,
                shader_pipeline_batch,
            )?;
            pipeline_ready = vec![false; shader_count];
            pipeline_ready[..initial].fill(true);
            variant_seen = vec![false; shader_count];
            next_async_id = initial;
            async_pending = vec![None; shader_count];
            async_compiler = Some(AsyncCompiler::start(
                generated.clone(),
                initial,
                shader_workers,
            ));
        } else {
            let (bytes, stats) = compile_library(&generated, shader_workers)?;
            println!(
                "stress_shader_compile phase={} variants={} compiled={} workers={} wall_seconds={:.3} avg_ms={:.3} max_ms={:.3} bytecode_bytes={} unique_bytecodes={} class=measured source=d3dcompile",
                shader_scenario,
                stats.variants,
                stats.compiled,
                stats.workers,
                stats.wall_seconds,
                stats.avg_ms,
                stats.max_ms,
                stats.bytecode_bytes,
                stats.unique_bytecodes
            );
            compile_stats = Some(stats);
            pipeline_totals =
                add_pipeline_batches(&mut renderer, &generated, &bytes, shader_pipeline_batch)?;
            pipeline_ready = vec![true; shader_count];
            variant_seen = vec![false; shader_count];
            if shader_scenario == "cold" {
                println!(
                    "stress_shader_pipeline_creation phase=cold created={} batches={} total_ms={:.3} max_batch_ms={:.3} first_slot=2 class=measured source=d3d12-create-graphics-pipeline-state",
                    pipeline_totals.created,
                    pipeline_totals.batches,
                    pipeline_totals.total_ms,
                    pipeline_totals.max_batch_ms
                );
                let compile = compile_stats.as_ref().expect("cold compile stats");
                let process_end = process_memory()?;
                let video_end = device.query_video_memory()?;
                println!(
                    "stress_shader_cache variants={} source_bytes={} bytecode_bytes={} compiled={} unique_bytecodes={} pipelines={} class=measured source=process-owned",
                    generated.len(),
                    source_bytes,
                    compile.bytecode_bytes,
                    compile.compiled,
                    compile.unique_bytecodes,
                    pipeline_totals.created
                );
                println!(
                    "stress_cold_memory scope=process os_peak_private_commit_bytes={} os_peak_working_set_bytes={} final_private_commit_bytes={} final_working_set_bytes={} peak_dedicated_vram_usage_bytes={} peak_shared_gpu_usage_bytes={} class=measured source=getprocessmemoryinfo+dxgi",
                    process_end.peak_pagefile_bytes,
                    process_end.peak_working_set_bytes,
                    process_end.committed_bytes,
                    process_end.working_set_bytes,
                    video_end.dedicated.current_usage,
                    video_end.shared.current_usage
                );
                println!("stress_shader_scenario=complete scenario=cold class=measured");
                return Ok(());
            }
        }
        println!(
            "stress_shader_pipeline_creation phase={} created={} batches={} total_ms={:.3} max_batch_ms={:.3} first_slot=2 class=measured source=d3d12-create-graphics-pipeline-state",
            shader_scenario,
            pipeline_totals.created,
            pipeline_totals.batches,
            pipeline_totals.total_ms,
            pipeline_totals.max_batch_ms
        );
        variants = Some(generated);
        let setup_process = process_memory()?;
        let setup_video = device.query_video_memory()?;
        println!(
            "stress_shader_setup_memory scope=process private_commit_bytes={} working_set_bytes={} dedicated_vram_bytes={} dedicated_budget_bytes={} class=measured source=getprocessmemoryinfo+dxgi",
            setup_process.committed_bytes,
            setup_process.working_set_bytes,
            setup_video.dedicated.current_usage,
            setup_video.dedicated.budget
        );
        if setup_process.committed_bytes > MAX_MEMORY_BYTES
            || setup_video.dedicated.current_usage * 100
                > setup_video.dedicated.budget.saturating_sub(1) * 95
        {
            return fail(format!(
                "shader setup exceeded memory budget: committed={} dedicated={} budget={}",
                setup_process.committed_bytes,
                setup_video.dedicated.current_usage,
                setup_video.dedicated.budget
            ));
        }
    }

    let mut warmup_total = 0.0;
    let mut warmup_max = 0.0f64;
    for frame in 0..warmup {
        if let Some(library) = &variants {
            assign_shader_pipelines(
                &mut objects,
                library,
                &pipeline_ready,
                shader_active,
                frame,
                &mut variant_seen,
            );
        }
        let (eye, view_proj) = camera(frame, side, aspect);
        build_draws(
            &objects,
            &assets.textures,
            &assets,
            view_proj,
            eye,
            &mut draws,
        );
        let started = Instant::now();
        renderer.draw_stress(&registry, &swap, &draws, Some([255, 0, 255, 255]))?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        warmup_total += elapsed;
        warmup_max = warmup_max.max(elapsed);
    }
    println!(
        "stress_warmup frames={warmup} included=false scope=draw-active-only avg_ms={:.3} max_ms={:.3} class=measured source=draw-call-wall",
        mean(warmup_total, warmup),
        warmup_max
    );
    // Coarse mips are resident; the measured run starts refinement through the
    // bounded COPY queue. No required upload wait is inserted before a draw.
    let coarse_verified = transfers.stats().texture_items_verified;
    let mut pending_refine: VecDeque<Vec<TransferRequest>> = VecDeque::new();
    let mut refinement_items = 0usize;
    {
        // A batch may contain only one mip of each physical texture owner.
        // Group by mip level so an owner's finer mips never share a batch
        // with its coarser mip.
        let mut by_mip: std::collections::BTreeMap<u32, Vec<TransferRequest>> =
            std::collections::BTreeMap::new();
        for index in 0..textures {
            let shape = texture_shape(index);
            let first = shape.mip_levels - 1;
            for mip in (0..first).rev() {
                by_mip.entry(mip).or_default().push(TransferRequest {
                    handle: assets.textures[index].handle,
                    frame: FrameId::new(2),
                    mip: Some(mip),
                    bytes: texture_mip_bytes(index, mip, shape),
                });
                refinement_items += 1;
            }
        }
        for (_, requests) in by_mip.into_iter().rev() {
            for chunk in requests.chunks(MAX_ITEMS) {
                pending_refine.push_back(
                    chunk
                        .iter()
                        .map(|request| TransferRequest {
                            handle: request.handle,
                            frame: request.frame,
                            mip: request.mip,
                            bytes: request.bytes.clone(),
                        })
                        .collect(),
                );
            }
        }
    }
    println!(
        "stress_streaming coarse_texture_items={coarse_verified} refinement_items_queued={refinement_items} refinement_batches={} streaming_during_measurement=true class=measured source=copy-queue",
        pending_refine.len()
    );

    let mut totals = Totals::default();
    let mut min_available_dedicated = initial_video.dedicated.available_for_reservation;
    let measured_start = Instant::now();
    for frame in 0..frames {
        let frame_started = Instant::now();
        // New shader bytecode was compiled by bounded workers. Only contiguous
        // id slots are promoted to pipeline slots here, so the app's slot map
        // stays stable even when worker completion order differs.
        if let Some(compiler) = &async_compiler {
            let received = compiler.poll(shader_pipeline_batch.saturating_mul(2))?;
            for (id, bytes) in received {
                if let Some(slot) = async_pending.get_mut(id) {
                    *slot = Some(bytes);
                }
            }
            let mut batch: Vec<(usize, Vec<u8>)> = Vec::new();
            while next_async_id < shader_count
                && batch.len() < shader_pipeline_batch
                && async_pending[next_async_id].is_some()
            {
                let id = next_async_id;
                let bytes = async_pending[id].take().expect("pending shader bytes");
                batch.push((id, bytes));
                next_async_id += 1;
            }
            if !batch.is_empty() {
                let shaders = batch
                    .iter()
                    .map(|(id, bytes)| {
                        (
                            bytes.clone(),
                            variants.as_ref().expect("variant library")[*id].blend,
                        )
                    })
                    .collect::<Vec<_>>();
                let started = Instant::now();
                let created = renderer.add_stress_pipelines(&shaders)?;
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                if created.created != shaders.len() as u32 {
                    return fail("async pipeline creation returned an unexpected count");
                }
                for (id, _) in &batch {
                    pipeline_ready[*id] = true;
                }
                async_pipeline_ms += elapsed;
                async_pipeline_max_ms = async_pipeline_max_ms.max(elapsed);
                async_pipeline_batches += 1;
                async_pipeline_stall_frames += u64::from(elapsed > 0.0);
            }
        }
        if let Some(library) = &variants {
            assign_shader_pipelines(
                &mut objects,
                library,
                &pipeline_ready,
                shader_active,
                frame,
                &mut variant_seen,
            );
        }
        // Refinement never samples a resource while a COPY owns it. The wait
        // is admitted before the draw, after the previous frame's Present, and
        // is reported as required backpressure rather than hidden.
        if transfers.in_flight() > 0 {
            transfers.drain(&registry)?;
        }
        // Keep a real allocation/release cycle in the measured loop. It is
        // bounded to one 1 MiB buffer per 1,000 frames and never alters the
        // visible textures, draw count or render target contents.
        if frame.is_multiple_of(1_000) {
            let started = Instant::now();
            let reclaimed = reclaim_cycle(
                &registry,
                &mut transfers,
                frame / 1_000,
                FrameId::new(frame + 1),
            )?;
            totals.reclaim_ms += started.elapsed().as_secs_f64() * 1000.0;
            totals.reclaim_bytes += reclaimed;
            totals.reclaim_cycles += 1;
        }
        if frame % 30 == 0 {
            update_first_mips(&registry, &mut assets.textures)?;
        }
        transfers.poll(&registry)?;
        let (eye, view_proj) = camera(frame, side, aspect);
        let build_started = Instant::now();
        build_draws(
            &objects,
            &assets.textures,
            &assets,
            view_proj,
            eye,
            &mut draws,
        );
        totals.build_ms += build_started.elapsed().as_secs_f64() * 1000.0;
        let started = Instant::now();
        renderer.draw_stress(&registry, &swap, &draws, Some([255, 0, 255, 255]))?;
        let active_ms = started.elapsed().as_secs_f64() * 1000.0;
        // Submit one bounded refinement batch after the draw. Presentation (or
        // the intentional cap sleep) overlaps this COPY work; the next draw
        // waits only if it is not already complete.
        if !pending_refine.is_empty() && transfers.in_flight() == 0 {
            let batch = pending_refine
                .pop_front()
                .expect("nonempty refinement queue");
            if transfers.try_submit(&registry, batch)?.is_none() {
                return fail("unexpected streaming backpressure with a free COPY slot");
            }
            transfers.poll(&registry)?;
        }
        if transfers.in_flight() > 0 {
            totals.copy_busy_frames += 1;
        }
        // Pace against the complete frame wall, not just the draw call. The
        // earlier draw-only pacing overshot 30 FPS once preparation, PSO
        // binding, queue submission and refinement were included.
        let mut loop_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        if target_frame_ms > 0.0 && loop_ms < target_frame_ms {
            let sleep = Duration::from_secs_f64((target_frame_ms - loop_ms) / 1000.0);
            std::thread::sleep(sleep);
            loop_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        }
        let timings = renderer.last_draw_timings();
        let stress = renderer.last_stress();
        totals.bind_ms += timings.bind_ms;
        totals.record_ms += timings.record_ms;
        totals.submit_ms += timings.submit_ms;
        totals.gpu_wait_ms += timings.gpu_execute_ms;
        totals.present_ms += timings.present_ms;
        totals.readback_ms += timings.readback_ms;
        totals.gpu_timestamp_ms += stress.gpu_timestamp_ms;
        totals.pipeline_switches += stress.pipeline_switches;
        totals.pipeline_switch_ms += stress.pipeline_switch_ms;
        totals.draw_count += stress.draws;
        totals.opaque_draws += stress.opaque_draws;
        totals.transparent_draws += stress.transparent_draws;
        totals.triangles += triangles_per_frame;
        totals.pacing_ms += (loop_ms - active_ms).max(0.0);
        if frame % 1_000 == 0 || frame + 1 == frames {
            let memory = process_memory()?;
            let video = device.query_video_memory()?;
            totals.sampled_peak_private_commit = totals
                .sampled_peak_private_commit
                .max(memory.committed_bytes);
            totals.sampled_peak_working_set = totals
                .sampled_peak_working_set
                .max(memory.working_set_bytes);
            totals.os_peak_private_commit = totals
                .os_peak_private_commit
                .max(memory.peak_pagefile_bytes);
            totals.os_peak_working_set = totals
                .os_peak_working_set
                .max(memory.peak_working_set_bytes);
            totals.peak_dedicated = totals.peak_dedicated.max(video.dedicated.current_usage);
            totals.peak_shared = totals.peak_shared.max(video.shared.current_usage);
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
        // Full measured frame wall: pre-draw streaming admission, command
        // recording, GPU fence, Present, pacing, and the periodic memory probe.
        // The render-only active wall is retained separately below.
        let frame_wall_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        totals.push(active_ms, frame_wall_ms);
    }
    let loop_seconds = measured_start.elapsed().as_secs_f64();
    let cleanup_started = Instant::now();
    transfers.drain(&registry)?;
    let cleanup_seconds = cleanup_started.elapsed().as_secs_f64();
    let process_end = process_memory()?;
    totals.os_peak_private_commit = totals
        .os_peak_private_commit
        .max(process_end.peak_pagefile_bytes);
    totals.os_peak_working_set = totals
        .os_peak_working_set
        .max(process_end.peak_working_set_bytes);
    let video_end = device.query_video_memory()?;
    let ledger = registry.ledger(0);
    let stats = transfers.stats();
    let stress = renderer.last_stress();
    let active_sorted = {
        let mut sorted = totals.active.clone();
        sorted.sort_by(f64::total_cmp);
        sorted
    };
    let loop_sorted = {
        let mut sorted = totals.frame_ms.clone();
        sorted.sort_by(f64::total_cmp);
        sorted
    };
    let avg_active = mean(totals.active_ms, totals.frames);
    let avg_loop = mean(totals.loop_ms, totals.frames);
    let over = |sorted: &[f64], threshold: f64| sorted.iter().filter(|ms| **ms > threshold).count();
    let mut full_textures = 0u64;
    let mut full_mips = 0u64;
    for texture in &assets.textures {
        let mask = registry.texture_mips(texture.handle)?;
        let wanted = if texture.shape.mip_levels == 32 {
            u32::MAX
        } else {
            (1u32 << texture.shape.mip_levels) - 1
        };
        if mask & wanted == wanted {
            full_textures += 1;
            full_mips += u64::from(texture.shape.mip_levels);
        }
    }
    println!(
        "stress_result mode={mode} frames={} warmup={warmup} loop_seconds={loop_seconds:.3} cleanup_drain_seconds={cleanup_seconds:.3} fps_loop={:.3} fps_render_active_only={:.3} frame_active_avg_ms={avg_active:.3} frame_loop_avg_ms={avg_loop:.3} frame_active_min_ms={:.3} frame_active_max_ms={:.3} frame_loop_min_ms={:.3} frame_loop_max_ms={:.3} fps_definition=frames/loop_seconds",
        totals.frames,
        totals.frames as f64 / loop_seconds.max(1e-9),
        1000.0 / avg_active.max(1e-9),
        active_sorted.first().copied().unwrap_or(0.0),
        active_sorted.last().copied().unwrap_or(0.0),
        loop_sorted.first().copied().unwrap_or(0.0),
        loop_sorted.last().copied().unwrap_or(0.0),
    );
    println!(
        "stress_percentiles_ms scope=frame_wall p50={:.3} p95={:.3} p99={:.3} p99_9={:.3} one_percent_low={:.3} point_one_percent_low={:.3} avg_pacing_ms={:.3} active_p50={:.3} active_p99={:.3} active_peak={:.3}",
        percentile(&loop_sorted, 0.50),
        percentile(&loop_sorted, 0.95),
        percentile(&loop_sorted, 0.99),
        percentile(&loop_sorted, 0.999),
        low_average(&loop_sorted, 0.01),
        low_average(&loop_sorted, 0.001),
        mean(totals.pacing_ms, totals.frames),
        percentile(&active_sorted, 0.50),
        percentile(&active_sorted, 0.99),
        active_sorted.last().copied().unwrap_or(0.0),
    );
    println!(
        "stress_over_threshold_ms scope=frame_wall over_33_33={} over_50={} over_100={} over_150={} frames={}",
        over(&loop_sorted, 33.33),
        over(&loop_sorted, 50.0),
        over(&loop_sorted, 100.0),
        over(&loop_sorted, 150.0),
        totals.frames,
    );
    println!(
        "stress_cpu_ms build_avg={:.3} bind_avg={:.3} record_avg={:.3} submit_avg={:.3} gpu_wait_avg={:.3} gpu_timestamp_avg={:.3} present_avg={:.3} readback_avg={:.3}",
        mean(totals.build_ms, totals.frames),
        mean(totals.bind_ms, totals.frames),
        mean(totals.record_ms, totals.frames),
        mean(totals.submit_ms, totals.frames),
        mean(totals.gpu_wait_ms, totals.frames),
        mean(totals.gpu_timestamp_ms, totals.frames),
        mean(totals.present_ms, totals.frames),
        mean(totals.readback_ms, totals.frames),
    );
    println!(
        "stress_draw_counts executed_scene_draws={} expected_scene_draws={} opaque_draws={} transparent_draws={} verification_marker_draws_per_frame={} verification_marker_draws_total={} actual_gpu_draws={} submitted_triangles_per_frame={triangles_per_frame} submitted_triangles_total={} rasterized_triangles=unavailable last_texture_binds={} center_pixel={:?} coverage_non_black_pixels={} coverage_unique_colors={}",
        totals.draw_count,
        objects.len() as u64 * totals.frames,
        totals.opaque_draws,
        totals.transparent_draws,
        stress.verification_draws,
        totals.frames * u64::from(stress.verification_draws),
        totals.draw_count + totals.frames * u64::from(stress.verification_draws),
        totals.triangles,
        stress.texture_binds,
        stress.center_pixel,
        stress.non_black_pixels,
        stress.unique_colors,
    );
    println!(
        "stress_copy_stats items_submitted={} items_verified={} bytes_submitted={} bytes_verified={} batches={} batches_completed={} copy_busy_frames={} copy_busy_fraction={:.3} required_waits={} required_wait_ms={:.3} capacity_waits={} capacity_wait_ms={:.3} peak_in_flight={} peak_queued_bytes={}",
        stats.items_submitted,
        stats.items_verified,
        stats.bytes_submitted,
        stats.bytes_verified,
        stats.batches_submitted,
        stats.batches_completed,
        totals.copy_busy_frames,
        totals.copy_busy_frames as f64 / totals.frames.max(1) as f64,
        stats.required_waits,
        stats.required_wait_ms(),
        stats.capacity_waits,
        stats.capacity_wait_ms(),
        stats.peak_in_flight,
        stats.peak_queued_bytes,
    );
    if let Some(library) = &variants {
        let executed = variant_seen.iter().filter(|seen| **seen).count();
        let compile = compile_stats.as_ref().expect("shader compile stats");
        let async_added =
            next_async_id.saturating_sub(if shader_scenario == "async" { 256 } else { 0 });
        println!(
            "stress_shader_scenario scenario={} variants={} pipelines_ready={} variants_executed={} variants_bound={} compile_workers={} initial_compile_seconds={:.3} async_pipeline_added={} async_compiled_total={} async_wall_seconds={:.3} async_pipeline_batches={} async_pipeline_ms={:.3} async_pipeline_max_ms={:.3} async_pipeline_stall_frames={} active_per_frame={} pipeline_switches={} pipeline_switch_ms={:.3} class=measured source=generated-hlsl+d3dcompile",
            shader_scenario,
            library.len(),
            pipeline_ready.iter().filter(|ready| **ready).count(),
            executed,
            executed,
            compile.workers,
            compile.wall_seconds,
            async_added,
            next_async_id,
            async_compiler
                .as_ref()
                .map(|compiler| compiler.elapsed().as_secs_f64())
                .unwrap_or(0.0),
            async_pipeline_batches,
            async_pipeline_ms,
            async_pipeline_max_ms,
            async_pipeline_stall_frames,
            shader_active,
            totals.pipeline_switches,
            totals.pipeline_switch_ms
        );
        if executed != library.len() || pipeline_ready.iter().any(|ready| !ready) {
            return fail(format!(
                "shader exercise incomplete: {executed}/{} variants executed, {}/{} pipelines ready",
                library.len(),
                pipeline_ready.iter().filter(|ready| **ready).count(),
                library.len()
            ));
        }
    }
    println!(
        "stress_verification full_textures={full_textures} full_mips={full_mips} expected_full_textures={textures} generation_checks=per-slot copy_readback_items={} pixel_readback_per_frame=true fence_scope=graphics-queue-local upload_verification_seconds={:.3} fps_accounting=frames/loop_seconds",
        stats.texture_items_verified,
        upload_elapsed.as_secs_f64(),
    );
    println!(
        "stress_reclamation cycles={} bytes_released={} wall_ms={:.3} active_during_measurement=true resource=buffer generation_checked=true class=measured",
        totals.reclaim_cycles, totals.reclaim_bytes, totals.reclaim_ms
    );
    println!(
        "stress_registry committed={} occupied={} duplicate={} reclaimed={} heap_capacity={} committed_slack={} safely_reclaimable={} reusable_blocks={} reused_blocks={} unattributed=measured-separately",
        ledger.committed,
        ledger.occupied,
        ledger.duplicate,
        ledger.reclaimed,
        ledger.heap_capacity,
        ledger.committed_slack,
        ledger.safely_reclaimable,
        ledger.reusable_blocks,
        ledger.reused_blocks,
    );
    println!(
        "stress_memory scope=process sampled_peak_private_commit_bytes={} sampled_peak_working_set_bytes={} os_peak_private_commit_bytes={} os_peak_working_set_bytes={} final_private_commit_bytes={} final_working_set_bytes={} peak_dedicated_vram_usage_bytes={} peak_shared_gpu_usage_bytes={} min_dedicated_available_bytes={} page_faults={} hard_page_faults=unavailable source=getprocessmemoryinfo+dxgi",
        totals.sampled_peak_private_commit,
        totals.sampled_peak_working_set,
        totals.os_peak_private_commit,
        totals.os_peak_working_set,
        process_end.committed_bytes,
        process_end.working_set_bytes,
        totals.peak_dedicated,
        totals.peak_shared,
        min_available_dedicated,
        process_end.page_fault_count,
    );
    for line in process_end.report_lines("stress_end_") {
        println!("{line}");
    }
    for line in video_end.report_lines() {
        println!("stress_end_{line}");
    }
    if full_textures != textures as u64 {
        return fail(format!(
            "texture refinement incomplete: {full_textures}/{textures} full chains after {frames} frames"
        ));
    }
    if totals.draw_count != objects.len() as u64 * totals.frames {
        return fail("executed draw count differs from the requested draw stream");
    }
    println!("stress_result_status=complete class=measured");
    Ok(())
}
