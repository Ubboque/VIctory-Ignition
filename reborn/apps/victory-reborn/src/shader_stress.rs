//! Synthetic shader-variant library for the integrated stress benchmark.
//!
//! Every variant is generated from a deterministic feature mask and is compiled
//! from local, self-contained HLSL with the public `ps_5_1` profile. No title
//! shader, external include, cache file or legacy backend is read or modified.
//! The variants deliberately cover PBR-style shading, normal perturbation,
//! several texture samples, point lights, a synthetic shadow sample,
//! reflection, transparency, water/caustic shading, branching and compute-style
//! arithmetic. Shadow and normal data are sampled from generated material
//! textures rather than authored shadow/normal maps; that limitation is
//! reported separately.

use std::collections::HashSet;
use std::error::Error;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ShaderVariant {
    pub id: u32,
    pub source: String,
    pub blend: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ShaderCompileStats {
    pub variants: u64,
    pub compiled: u64,
    pub workers: u32,
    pub wall_seconds: f64,
    pub avg_ms: f64,
    pub max_ms: f64,
    pub bytecode_bytes: u64,
    pub unique_bytecodes: u64,
}

/// Fifteen independent feature bits. The feature mask equals the variant id,
/// so the 26,000-variant library covers 26,000 distinct structural masks rather
/// than padding a small set with duplicate constants.
const FEATURE_PBR: u32 = 1 << 0;
const FEATURE_NORMAL: u32 = 1 << 1;
const FEATURE_MULTI: u32 = 1 << 2;
const FEATURE_LIGHT: u32 = 1 << 3;
const FEATURE_SHADOW: u32 = 1 << 4;
const FEATURE_REFLECT: u32 = 1 << 5;
const FEATURE_WATER: u32 = 1 << 6;
const FEATURE_BRANCH: u32 = 1 << 7;
const FEATURE_FOG: u32 = 1 << 8;
const FEATURE_CAUSTIC: u32 = 1 << 9;
const FEATURE_SPECULAR: u32 = 1 << 10;
const FEATURE_BLEND: u32 = 1 << 11;
const FEATURE_COMPUTE: u32 = 1 << 12;
const FEATURE_RIM: u32 = 1 << 13;
const FEATURE_DETAIL: u32 = 1 << 14;

fn source(id: u32) -> String {
    // Rotate the 15 feature bits so even the 256-variant validation library
    // spans PBR, normal, lighting, shadow, reflection, transparency and compute
    // features instead of exposing only the low-id feature combinations.
    let mask = ((id << 5) | (id >> 10)) & 0x7FFF;
    let pbr = mask & FEATURE_PBR != 0;
    let normal = mask & FEATURE_NORMAL != 0;
    let multi = mask & FEATURE_MULTI != 0;
    let light = mask & FEATURE_LIGHT != 0;
    let shadow = mask & FEATURE_SHADOW != 0;
    let reflect = mask & FEATURE_REFLECT != 0;
    let water = mask & FEATURE_WATER != 0;
    let branch = mask & FEATURE_BRANCH != 0;
    let fog = mask & FEATURE_FOG != 0;
    let caustic = mask & FEATURE_CAUSTIC != 0;
    let specular = mask & FEATURE_SPECULAR != 0;
    let blend = mask & FEATURE_BLEND != 0;
    let compute = mask & FEATURE_COMPUTE != 0;
    let rim = mask & FEATURE_RIM != 0;
    let detail = mask & FEATURE_DETAIL != 0;
    let lights = 2 + (id % 3);
    let branch_scale = 3.0 + (id % 7) as f32;
    let alpha = if blend {
        0.35 + (id % 5) as f32 * 0.1
    } else {
        1.0
    };
    let phase = (id % 31) as f32 * 0.1;
    format!(
        r#"
// Reborn synthetic stress variant {id}; generated HLSL, no external includes.
#define VARIANT_ID {id}
#define USE_PBR {pbr}
#define USE_NORMAL {normal}
#define USE_MULTI {multi}
#define USE_LIGHT {light}
#define USE_SHADOW {shadow}
#define USE_REFLECT {reflect}
#define USE_WATER {water}
#define USE_BRANCH {branch}
#define USE_FOG {fog}
#define USE_CAUSTIC {caustic}
#define USE_SPECULAR {specular}
#define USE_BLEND {blend}
#define USE_COMPUTE {compute}
#define USE_RIM {rim}
#define USE_DETAIL {detail}
#define LIGHT_COUNT {lights}

cbuffer Params : register(b0) {{ row_major float4x4 mvp; float4 tint; }};
Texture2D<float4> albedo : register(t0);
SamplerState pointSampler : register(s0);

struct Input {{ float3 position : POSITION; float2 uv : TEXCOORD0; float4 color : COLOR; }};
struct Varying {{ float4 position : SV_Position; float2 uv : TEXCOORD0; float4 color : COLOR; }};

Varying vs_main(Input v) {{
    Varying o;
    o.position = mul(float4(v.position, 1.0), mvp);
    o.uv = v.uv;
    o.color = v.color;
    return o;
}}

float4 ps_main(Varying v) : SV_Target {{
    float2 uv = v.uv * (0.92 + 0.00003 * VARIANT_ID);
    float4 s0 = albedo.Sample(pointSampler, uv);
    float4 s1 = albedo.Sample(pointSampler, uv * 1.17 + float2({phase}, 0.07));
    float4 s2 = albedo.Sample(pointSampler, uv + float2(0.11, {phase}));
    float3 base = s0.rgb * v.color.rgb * tint.rgb;
    float3 n = normalize(float3(s1.r - 0.5, s1.g - 0.5, 1.0));

#if USE_NORMAL
    n = normalize(n + (s2.rgb * 2.0 - 1.0) * 0.35);
#endif

    float3 light = float3(0.0, 0.0, 0.0);

#if USE_LIGHT
    [unroll]
    for (int i = 0; i < LIGHT_COUNT; ++i) {{
        float3 direction = normalize(float3(0.25 + i * 0.19, 0.8 - i * 0.09, 0.35));
        float ndl = saturate(dot(n, direction));
        float3 radiance = float3(0.55 + i * 0.08, 0.48 + i * 0.05, 0.62);
        light += radiance * ndl * (0.55 + 0.1 * VARIANT_ID % 3);
    }}
#endif

#if USE_SHADOW
    // A real texture sample used as a synthetic occlusion/shadow factor. This
    // is not a shadow-map lookup; the stress scene has no shadow pass.
    float shadow = saturate(s2.r * 1.7 - 0.2);
    light *= lerp(0.35, 1.0, shadow);
#endif

#if USE_PBR
    float roughness = saturate(0.18 + s0.a * 0.7);
    float ndh = saturate(dot(n, normalize(float3(0.3, 0.8, 0.5))));
    float spec = pow(ndh, 8.0 + (1.0 - roughness) * 48.0);
    light += float3(spec, spec, spec) * (0.12 + (1.0 - roughness) * 0.25);
#endif

#if USE_SPECULAR
    float3 halfway = normalize(float3(0.0, 0.0, 1.0) + n);
    float highlight = pow(saturate(dot(n, halfway)), 24.0);
    base += highlight * float3(0.12, 0.11, 0.09);
#endif

#if USE_MULTI
    base *= 0.72 + 0.45 * s2.rgb;
#endif

#if USE_REFLECT
    float3 reflected = reflect(-n, float3(0.0, 0.0, 1.0));
    float4 mirror = albedo.Sample(pointSampler, saturate(uv + reflected.xy * 0.22));
    base += mirror.rgb * 0.18;
#endif

#if USE_WATER
    float ripple = sin(uv.x * 21.0 + uv.y * 13.0 + {phase}) * 0.5 + 0.5;
    base = lerp(base, float3(0.08, 0.27, 0.42), 0.22);
    base += ripple * float3(0.025, 0.05, 0.07);
#endif

#if USE_CAUSTIC
    float caustic = sin(uv.x * 37.0 + {phase}) * sin(uv.y * 29.0 - {phase});
    base += saturate(caustic) * 0.06;
#endif

#if USE_FOG
    base = lerp(base, float3(0.55, 0.60, 0.68), saturate(uv.y * 0.25));
#endif

#if USE_BRANCH
    if (frac(uv.x * {branch_scale}) > 0.5) {{
        base *= 1.08;
    }} else {{
        base *= 0.92;
    }}
#endif

#if USE_COMPUTE
    // Compute-style bounded arithmetic inside the pixel shader. There is no
    // separate compute queue/dispatch in this renderer; this is shader ALU
    // pressure, not a claimed compute pipeline.
    float accumulator = 0.0;
    [unroll]
    for (int k = 0; k < 8; ++k) {{
        accumulator += sin(dot(uv, float2(k + 1.0, 2.0 - k)) * {branch_scale}) * 0.013;
    }}
    base += accumulator;
#endif

#if USE_RIM
    float rim = pow(1.0 - saturate(n.z), 2.0);
    base += rim * float3(0.10, 0.12, 0.16);
#endif

#if USE_DETAIL
    base *= 0.78 + 0.44 * s1.a;
#endif

    float alpha = {alpha};
#if USE_BLEND
    alpha *= s0.a;
#endif
    return float4(saturate(base + light), alpha);
}}
"#
    )
}

/// Generates `count` unique structural variants. `count` is capped at 26,000
/// by the caller; each id is a distinct 15-bit feature mask.
pub fn generate_variants(count: usize) -> Vec<ShaderVariant> {
    (0..count as u32)
        .map(|id| {
            let feature = ((id << 5) | (id >> 10)) & 0x7FFF;
            ShaderVariant {
                id,
                source: source(id),
                blend: feature & FEATURE_BLEND != 0,
            }
        })
        .collect()
}

fn compile_range(
    variants: &[ShaderVariant],
    indices: std::ops::Range<usize>,
) -> Result<Vec<(usize, Vec<u8>, f64)>, String> {
    let mut out = Vec::with_capacity(indices.len());
    for index in indices {
        let variant = variants
            .get(index)
            .ok_or_else(|| format!("shader variant index {index} out of range"))?;
        let started = Instant::now();
        let bytes = victory_reborn_d3d12::scene::compile_pixel_shader(&variant.source).map_err(
            |error| format!("shader variant {} compilation failed: {error}", variant.id),
        )?;
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        if bytes.is_empty() {
            return Err(format!(
                "shader variant {} compiled to empty bytecode",
                variant.id
            ));
        }
        out.push((index, bytes, elapsed_ms));
    }
    Ok(out)
}

fn bounded_workers(requested: usize) -> usize {
    requested.clamp(1, 8).min(
        thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1)
            .max(1),
    )
}

pub type CompiledLibrary = (Vec<Vec<u8>>, ShaderCompileStats);

/// Compiles a complete library with bounded worker concurrency. The returned
/// bytecode vector is index-aligned with `variants` and is suitable for the
/// cold and warm scenarios.
pub fn compile_library(
    variants: &[ShaderVariant],
    requested_workers: usize,
) -> Result<CompiledLibrary, Box<dyn Error>> {
    if variants.is_empty() {
        return Err("shader library is empty".into());
    }
    let workers = bounded_workers(requested_workers);
    let started = Instant::now();
    let mut bytecode: Vec<Vec<u8>> = vec![Vec::new(); variants.len()];
    let chunks: Vec<_> = (0..variants.len())
        .collect::<Vec<_>>()
        .chunks(variants.len().div_ceil(workers))
        .map(|chunk| chunk.to_vec())
        .collect();
    let results = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let start = *chunk.first().expect("nonempty shader chunk");
            let end = *chunk.last().expect("nonempty shader chunk") + 1;
            handles.push(scope.spawn(move || compile_range(variants, start..end)));
        }
        let mut all = Vec::with_capacity(handles.len());
        for handle in handles {
            all.push(
                handle
                    .join()
                    .map_err(|_| "shader compilation worker panicked".to_string())?,
            );
        }
        Ok::<_, String>(all)
    })?;
    let wall = started.elapsed();
    let mut total_ms = 0.0f64;
    let mut max_ms = 0.0f64;
    let mut bytecode_bytes = 0u64;
    let mut unique = HashSet::new();
    for result in results {
        let compiled = result?;
        for (index, bytes, elapsed_ms) in compiled {
            if !bytecode[index].is_empty() {
                return Err(format!("duplicate compilation result for variant {index}").into());
            }
            total_ms += elapsed_ms;
            max_ms = max_ms.max(elapsed_ms);
            bytecode_bytes = bytecode_bytes.saturating_add(bytes.len() as u64);
            unique.insert(hash_bytes(&bytes));
            bytecode[index] = bytes;
        }
    }
    if bytecode.iter().any(Vec::is_empty) {
        return Err("shader library compilation left an empty slot".into());
    }
    Ok((
        bytecode,
        ShaderCompileStats {
            variants: variants.len() as u64,
            compiled: variants.len() as u64,
            workers: workers as u32,
            wall_seconds: wall.as_secs_f64(),
            avg_ms: total_ms / variants.len() as f64,
            max_ms,
            bytecode_bytes,
            unique_bytecodes: unique.len() as u64,
        },
    ))
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Background compiler used by the third scenario. Results arrive in arbitrary
/// order; the caller must reorder and add only contiguous pipeline slots.
pub struct AsyncCompiler {
    receiver: Receiver<Result<(usize, Vec<u8>), String>>,
    pub total: usize,
    pub started: Instant,
}

impl AsyncCompiler {
    pub fn start(variants: Arc<Vec<ShaderVariant>>, first: usize, workers: usize) -> Self {
        let (sender, receiver) = mpsc::channel();
        let workers = bounded_workers(workers);
        for worker in 0..workers {
            let sender = sender.clone();
            let variants = variants.clone();
            thread::spawn(move || {
                for index in (first + worker..variants.len()).step_by(workers) {
                    let result = variants
                        .get(index)
                        .ok_or_else(|| format!("async shader variant {index} missing"))
                        .and_then(|variant| {
                            victory_reborn_d3d12::scene::compile_pixel_shader(&variant.source)
                                .map_err(|error| {
                                    format!(
                                        "async shader variant {} compilation failed: {error}",
                                        variant.id
                                    )
                                })
                                .map(|bytes| (index, bytes))
                        });
                    if sender.send(result).is_err() {
                        return;
                    }
                }
            });
        }
        Self {
            receiver,
            total: variants.len().saturating_sub(first),
            started: Instant::now(),
        }
    }

    /// Non-blocking drain of at most `max` completed shaders. An error from a
    /// worker is returned immediately and must fail the benchmark closed.
    pub fn poll(&self, max: usize) -> Result<Vec<(usize, Vec<u8>)>, String> {
        let mut out = Vec::with_capacity(max.min(self.total));
        for _ in 0..max {
            match self.receiver.try_recv() {
                Ok(Ok(item)) => out.push(item),
                Ok(Err(error)) => return Err(error),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        Ok(out)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_are_unique_and_cover_blend_and_features() {
        let variants = generate_variants(256);
        assert_eq!(variants.len(), 256);
        let sources: HashSet<_> = variants.iter().map(|variant| &variant.source).collect();
        assert_eq!(sources.len(), 256);
        assert!(variants.iter().any(|variant| variant.blend));
        assert!(variants.iter().any(|variant| !variant.blend));
        assert!(
            variants
                .iter()
                .any(|variant| variant.source.contains("USE_COMPUTE true"))
        );
        assert!(variants[0].source.contains("USE_PBR"));
        assert!(variants[0].source.contains("ps_main"));
    }

    #[test]
    fn full_library_has_26000_distinct_ids() {
        let variants = generate_variants(26_000);
        let ids: HashSet<_> = variants.iter().map(|variant| variant.id).collect();
        assert_eq!(ids.len(), 26_000);
        assert!(variants.iter().filter(|variant| variant.blend).count() > 10_000);
    }
}
