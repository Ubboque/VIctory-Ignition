//! Multi-object stress path. It is deliberately built on the same graphics
//! queue, swap chain, command allocator/list, registry provider and COPY
//! validation as the single-object scene. It adds only the draw-stream
//! structures needed to measure many materials and instances; it does not
//! replace registry ownership, transfer verification or fence rules.

use super::*;
use crate::backing::BackingLease;
use crate::timing::TimestampProbe;
use std::collections::{HashMap, HashSet};
use victory_reborn_core::{Fence, FenceSerial, Generation, QueueId, ResourceClass};
use victory_reborn_memory::ResourceHandle;

pub const STRESS_VERTEX_STRIDE: u32 = 36;
const VERIFY_SHADER: &str = r#"
struct V { float4 position : SV_Position; float4 color : COLOR; };
V vs_main(uint id : SV_VertexID) {
    float2 p[3] = { float2(-1,-1), float2(3,-1), float2(-1,3) };
    V o;
    o.position = float4(p[id], 0, 1);
    o.color = float4(1, 0, 1, 1);
    return o;
}
float4 ps_main(V v) : SV_Target { return v.color; }
"#;
pub const STRESS_SHADER: &str = r#"
cbuffer Params : register(b0) { row_major float4x4 mvp; float4 tint; };
Texture2D<float4> albedo : register(t0);
SamplerState pointSampler : register(s0);
struct Input { float3 position : POSITION; float2 uv : TEXCOORD0; float4 color : COLOR; };
struct Varying { float4 position : SV_Position; float2 uv : TEXCOORD0; float4 color : COLOR; };
Varying vs_main(Input v) {
    Varying o;
    o.position = mul(float4(v.position, 1.0), mvp);
    o.uv = v.uv;
    o.color = v.color;
    return o;
}
float4 ps_main(Varying v) : SV_Target {
    return v.color * tint * albedo.Sample(pointSampler, v.uv);
}
"#;

/// One indexed draw. `mvp` is row-major model-view-projection; per-draw
/// constants keep the batch independent of scene graph state.
#[derive(Clone, Copy, Debug)]
pub struct StressDraw {
    pub vertex: ResourceHandle,
    pub index: ResourceHandle,
    pub texture: ResourceHandle,
    pub texture_slot: u32,
    pub first_mip: u32,
    pub index_count: u32,
    pub mvp: [f32; 16],
    pub tint: [f32; 4],
    pub transparent: bool,
    /// Index into the stress pipeline set. Slots 0 and 1 are the canonical
    /// opaque/blend pipelines; variant pipelines start at slot 2.
    pub pipeline: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct StressStats {
    pub draws: u64,
    pub opaque_draws: u64,
    pub transparent_draws: u64,
    pub texture_binds: u64,
    pub gpu_timestamp_ms: f64,
    pub timestamp_samples: u64,
    pub center_pixel: [u8; 4],
    pub non_black_pixels: u32,
    pub unique_colors: u32,
    pub verification_draws: u32,
    pub pipeline_switches: u64,
    pub pipeline_switch_ms: f64,
    pub timestamp_error: bool,
}

impl Default for StressStats {
    fn default() -> Self {
        Self {
            draws: 0,
            opaque_draws: 0,
            transparent_draws: 0,
            texture_binds: 0,
            gpu_timestamp_ms: 0.0,
            timestamp_samples: 0,
            center_pixel: [0; 4],
            non_black_pixels: 0,
            unique_colors: 0,
            verification_draws: 0,
            pipeline_switches: 0,
            pipeline_switch_ms: 0.0,
            timestamp_error: false,
        }
    }
}

struct SrvSlot {
    texture: Option<ResourceHandle>,
    generation: Generation,
    first_mip: u32,
    resource: Option<ID3D12Resource>,
    state_psr: bool,
}

impl Default for SrvSlot {
    fn default() -> Self {
        Self {
            texture: None,
            generation: Generation::FIRST,
            first_mip: 0,
            resource: None,
            state_psr: false,
        }
    }
}

pub(crate) struct StressObjects {
    root: ID3D12RootSignature,
    verify_root: ID3D12RootSignature,
    vertex: ID3DBlob,
    pipelines: Vec<ID3D12PipelineState>,
    pipeline_verify: ID3D12PipelineState,
    _depth: ID3D12Resource,
    _dsv_heap: ID3D12DescriptorHeap,
    dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    srv_heap: ID3D12DescriptorHeap,
    sampler_heap: ID3D12DescriptorHeap,
    srv_cpu_start: D3D12_CPU_DESCRIPTOR_HANDLE,
    srv_gpu_start: D3D12_GPU_DESCRIPTOR_HANDLE,
    srv_step: usize,
    slots: Vec<SrvSlot>,
    coverage: ID3D12Resource,
    timestamps: TimestampProbe,
}

impl StressObjects {
    #[allow(unused_assignments)]
    pub(crate) fn new(
        device: &ID3D12Device,
        swap: &SwapChainProbe,
        max_textures: u32,
    ) -> Result<Self, DeviceError> {
        if max_textures == 0 || max_textures > 8192 {
            return Err(error("stress texture capacity must be 1..=8192"));
        }
        let vertex = compile(STRESS_SHADER, s!("vs_main"), s!("vs_5_1"))?;
        let fragment = compile(STRESS_SHADER, s!("ps_main"), s!("ps_5_1"))?;
        let report = swap.report();
        let mut root: Option<ID3D12RootSignature> = None;
        let mut depth: Option<ID3D12Resource> = None;
        let mut dsv_heap: Option<ID3D12DescriptorHeap> = None;
        let mut srv_heap: Option<ID3D12DescriptorHeap> = None;
        let mut sampler_heap: Option<ID3D12DescriptorHeap> = None;
        // SAFETY: descriptors and shader bytecode remain live for creation.
        unsafe {
            let srv_range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 1,
                ..Default::default()
            };
            let sampler_range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
                NumDescriptors: 1,
                ..Default::default()
            };
            let parameters = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: &srv_range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: &sampler_range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Num32BitValues: 20,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            ];
            let mut signature = None;
            D3D12SerializeRootSignature(
                &D3D12_ROOT_SIGNATURE_DESC {
                    NumParameters: parameters.len() as u32,
                    pParameters: parameters.as_ptr(),
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
                    ..Default::default()
                },
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut signature,
                None,
            )
            .map_err(error)?;
            let signature = signature.ok_or_else(|| error("null stress root signature"))?;
            root = Some(
                device
                    .CreateRootSignature(
                        0,
                        std::slice::from_raw_parts(
                            signature.GetBufferPointer().cast::<u8>(),
                            signature.GetBufferSize(),
                        ),
                    )
                    .map_err(error)?,
            );
            let root_ref = root.as_ref().expect("created root signature");
            let input = [
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("POSITION"),
                    Format: DXGI_FORMAT_R32G32B32_FLOAT,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    ..Default::default()
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("TEXCOORD"),
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    AlignedByteOffset: 12,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    ..Default::default()
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("COLOR"),
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    AlignedByteOffset: 20,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    ..Default::default()
                },
            ];
            let make =
                |blend: bool, depth_write: bool| -> Result<ID3D12PipelineState, DeviceError> {
                    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                        pRootSignature: ManuallyDrop::new(Some(root_ref.clone())),
                        VS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: vertex.GetBufferPointer(),
                            BytecodeLength: vertex.GetBufferSize(),
                        },
                        PS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: fragment.GetBufferPointer(),
                            BytecodeLength: fragment.GetBufferSize(),
                        },
                        InputLayout: D3D12_INPUT_LAYOUT_DESC {
                            pInputElementDescs: input.as_ptr(),
                            NumElements: input.len() as u32,
                        },
                        RasterizerState: D3D12_RASTERIZER_DESC {
                            FillMode: D3D12_FILL_MODE_SOLID,
                            CullMode: D3D12_CULL_MODE_NONE,
                            DepthClipEnable: true.into(),
                            ..Default::default()
                        },
                        DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                            DepthEnable: true.into(),
                            DepthWriteMask: if depth_write {
                                D3D12_DEPTH_WRITE_MASK_ALL
                            } else {
                                D3D12_DEPTH_WRITE_MASK_ZERO
                            },
                            DepthFunc: D3D12_COMPARISON_FUNC_LESS_EQUAL,
                            StencilEnable: false.into(),
                            ..Default::default()
                        },
                        DSVFormat: DXGI_FORMAT_D32_FLOAT,
                        SampleMask: u32::MAX,
                        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                        NumRenderTargets: 1,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        ..Default::default()
                    };
                    desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
                    desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                        BlendEnable: blend.into(),
                        SrcBlend: if blend {
                            D3D12_BLEND_SRC_ALPHA
                        } else {
                            D3D12_BLEND_ONE
                        },
                        DestBlend: if blend {
                            D3D12_BLEND_INV_SRC_ALPHA
                        } else {
                            D3D12_BLEND_ZERO
                        },
                        BlendOp: D3D12_BLEND_OP_ADD,
                        SrcBlendAlpha: D3D12_BLEND_ONE,
                        DestBlendAlpha: if blend {
                            D3D12_BLEND_INV_SRC_ALPHA
                        } else {
                            D3D12_BLEND_ZERO
                        },
                        BlendOpAlpha: D3D12_BLEND_OP_ADD,
                        LogicOp: D3D12_LOGIC_OP_NOOP,
                        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                        ..Default::default()
                    };
                    let made = device.CreateGraphicsPipelineState(&desc);
                    ManuallyDrop::drop(&mut desc.pRootSignature);
                    made.map_err(error)
                };
            let pipeline_opaque = make(false, true)?;
            let pipeline_blend = make(true, false)?;

            let verify_vertex = compile(VERIFY_SHADER, s!("vs_main"), s!("vs_5_1"))?;
            let verify_fragment = compile(VERIFY_SHADER, s!("ps_main"), s!("ps_5_1"))?;
            let mut verify_signature = None;
            D3D12SerializeRootSignature(
                &D3D12_ROOT_SIGNATURE_DESC {
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
                    ..Default::default()
                },
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut verify_signature,
                None,
            )
            .map_err(error)?;
            let verify_signature =
                verify_signature.ok_or_else(|| error("null verification root signature"))?;
            let verify_root: ID3D12RootSignature = device
                .CreateRootSignature(
                    0,
                    std::slice::from_raw_parts(
                        verify_signature.GetBufferPointer().cast::<u8>(),
                        verify_signature.GetBufferSize(),
                    ),
                )
                .map_err(error)?;
            let mut verify_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(verify_root.clone())),
                VS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: verify_vertex.GetBufferPointer(),
                    BytecodeLength: verify_vertex.GetBufferSize(),
                },
                PS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: verify_fragment.GetBufferPointer(),
                    BytecodeLength: verify_fragment.GetBufferSize(),
                },
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: false.into(),
                    StencilEnable: false.into(),
                    ..Default::default()
                },
                SampleMask: u32::MAX,
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            verify_desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            verify_desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                SrcBlend: D3D12_BLEND_ONE,
                DestBlend: D3D12_BLEND_ZERO,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_ONE,
                DestBlendAlpha: D3D12_BLEND_ZERO,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            let verify_made = device.CreateGraphicsPipelineState(&verify_desc);
            ManuallyDrop::drop(&mut verify_desc.pRootSignature);
            let pipeline_verify = verify_made.map_err(error)?;

            let mut depth_resource = None;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_DEFAULT,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(report.width),
                        Height: report.height,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_D32_FLOAT,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                        Alignment: 0,
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                    },
                    D3D12_RESOURCE_STATE_DEPTH_WRITE,
                    Some(&D3D12_CLEAR_VALUE {
                        Format: DXGI_FORMAT_D32_FLOAT,
                        Anonymous: D3D12_CLEAR_VALUE_0 {
                            DepthStencil: D3D12_DEPTH_STENCIL_VALUE {
                                Depth: 1.0,
                                Stencil: 0,
                            },
                        },
                    }),
                    &mut depth_resource,
                )
                .map_err(error)?;
            depth = depth_resource;
            let depth_ref = depth.as_ref().expect("created depth");
            dsv_heap = Some(
                device
                    .CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                        NumDescriptors: 1,
                        ..Default::default()
                    })
                    .map_err(error)?,
            );
            let dsv_heap_ref = dsv_heap.as_ref().expect("created dsv heap");
            let dsv = dsv_heap_ref.GetCPUDescriptorHandleForHeapStart();
            device.CreateDepthStencilView(depth_ref, None, dsv);

            srv_heap = Some(
                device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: max_textures,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        ..Default::default()
                    })
                    .map_err(error)?,
            );
            let srv_heap_ref = srv_heap.as_ref().expect("created srv heap");
            sampler_heap = Some(
                device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                        NumDescriptors: 1,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        ..Default::default()
                    })
                    .map_err(error)?,
            );
            device.CreateSampler(
                &D3D12_SAMPLER_DESC {
                    Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
                    MinLOD: 0.0,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                sampler_heap
                    .as_ref()
                    .expect("created sampler heap")
                    .GetCPUDescriptorHandleForHeapStart(),
            );
            let srv_step = device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            // The sampler table is parameter 1; the SRV table lives at slot 0.
            // Both descriptor tables share one shader-visible heap so the
            // batch only switches one root descriptor table per draw.
            let srv_cpu_start = srv_heap_ref.GetCPUDescriptorHandleForHeapStart();
            let srv_gpu_start = srv_heap_ref.GetGPUDescriptorHandleForHeapStart();
            Ok(Self {
                root: root.expect("created root"),
                verify_root,
                vertex,
                pipelines: vec![pipeline_opaque, pipeline_blend],
                pipeline_verify,
                _depth: depth.expect("created depth"),
                _dsv_heap: dsv_heap.expect("created dsv heap"),
                dsv,
                srv_heap: srv_heap.expect("created srv heap"),
                sampler_heap: sampler_heap.expect("created sampler heap"),
                srv_cpu_start,
                srv_gpu_start,
                srv_step,
                slots: (0..max_textures).map(|_| SrvSlot::default()).collect(),
                coverage: buffer(
                    device,
                    128 * 128 * 4,
                    D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )?,
                timestamps: TimestampProbe::new(device)?,
            })
        }
    }
}

/// Result of creating one bounded batch of material pipelines.
#[derive(Clone, Copy, Debug, Default)]
pub struct StressPipelineBuild {
    pub first_slot: u32,
    pub created: u32,
    pub total_ms: f64,
    pub max_ms: f64,
}

impl StressObjects {
    /// Compiles the supplied pixel-shader bytecode into additional pipelines on
    /// the same root signature, vertex shader and input layout. The caller
    /// bounds the batch size and owns the bytecode cache. No device work is
    /// submitted here; pipeline creation is a CPU-side D3D12 operation.
    pub(crate) fn build_variant_pipelines(
        &mut self,
        device: &ID3D12Device,
        shaders: &[(Vec<u8>, bool)],
    ) -> Result<StressPipelineBuild, DeviceError> {
        if shaders.is_empty() {
            return Ok(StressPipelineBuild::default());
        }
        let first_slot = u32::try_from(self.pipelines.len())
            .map_err(|_| error("stress pipeline count overflow"))?;
        let started = Instant::now();
        let mut max_ms = 0.0f64;
        let input = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                ..Default::default()
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                Format: DXGI_FORMAT_R32G32_FLOAT,
                AlignedByteOffset: 12,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                ..Default::default()
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                AlignedByteOffset: 20,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                ..Default::default()
            },
        ];
        // SAFETY: the cached vertex blob is alive for the full pipeline batch.
        let (vertex_ptr, vertex_len) =
            unsafe { (self.vertex.GetBufferPointer(), self.vertex.GetBufferSize()) };
        for (bytes, blend) in shaders {
            if bytes.is_empty() {
                return Err(error("empty variant pixel shader bytecode"));
            }
            let one = Instant::now();
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(self.root.clone())),
                VS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: vertex_ptr,
                    BytecodeLength: vertex_len,
                },
                PS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                InputLayout: D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: input.as_ptr(),
                    NumElements: input.len() as u32,
                },
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: true.into(),
                    DepthWriteMask: if *blend {
                        D3D12_DEPTH_WRITE_MASK_ZERO
                    } else {
                        D3D12_DEPTH_WRITE_MASK_ALL
                    },
                    DepthFunc: D3D12_COMPARISON_FUNC_LESS_EQUAL,
                    StencilEnable: false.into(),
                    ..Default::default()
                },
                DSVFormat: DXGI_FORMAT_D32_FLOAT,
                SampleMask: u32::MAX,
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: blend.into(),
                SrcBlend: if *blend {
                    D3D12_BLEND_SRC_ALPHA
                } else {
                    D3D12_BLEND_ONE
                },
                DestBlend: if *blend {
                    D3D12_BLEND_INV_SRC_ALPHA
                } else {
                    D3D12_BLEND_ZERO
                },
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_ONE,
                DestBlendAlpha: if *blend {
                    D3D12_BLEND_INV_SRC_ALPHA
                } else {
                    D3D12_BLEND_ZERO
                },
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            // SAFETY: root, vertex and pixel bytecode outlive this call.
            let made = unsafe { device.CreateGraphicsPipelineState(&desc) };
            // SAFETY: the temporary root reference is not used after creation.
            unsafe { ManuallyDrop::drop(&mut desc.pRootSignature) };
            let pipeline = made.map_err(error)?;
            self.pipelines.push(pipeline);
            max_ms = max_ms.max(one.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(StressPipelineBuild {
            first_slot,
            created: shaders.len() as u32,
            total_ms: started.elapsed().as_secs_f64() * 1000.0,
            max_ms,
        })
    }
}

struct PinnedBuffer {
    resource: ID3D12Resource,
    _lease: BackingLease,
    size: u64,
}

fn handle_key(handle: ResourceHandle) -> u64 {
    handle.id.get()
}

fn pin_buffer(
    registry: &Registry,
    handle: ResourceHandle,
    fence: Fence,
    pinned: &mut HashMap<u64, PinnedBuffer>,
) -> Result<(), DeviceError> {
    if pinned.contains_key(&handle_key(handle)) {
        return Ok(());
    }
    registry.bind_command(handle).map_err(error)?;
    let result = (|| {
        let record = registry.record(handle).map_err(error)?;
        if record.class != ResourceClass::Buffer || record.backing_offset != 0 {
            return Err(error("stress buffers must be whole buffer resources"));
        }
        let backing = record
            .backing
            .ok_or_else(|| error("stress buffer is not materialised"))?;
        let lease = registry
            .with_backing(|p| p.lease(backing.0, backing.1))
            .map_err(error)?
            .map_err(error)?;
        registry.submit_gpu_read(handle, fence).map_err(error)?;
        pinned.insert(
            handle_key(handle),
            PinnedBuffer {
                resource: lease.resource.clone(),
                _lease: lease,
                size: record.size,
            },
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = registry.unbind_command(handle);
    }
    result
}

impl SceneRenderer {
    /// Records and submits one stress batch. All resource validity checks and
    /// registry pins happen before the GPU fence; no registry lock is held
    /// while waiting for the fence.
    pub fn draw_stress(
        &mut self,
        registry: &Registry,
        swap: &SwapChainProbe,
        draws: &[StressDraw],
        expected_pixel: Option<[u8; 4]>,
    ) -> Result<u64, DeviceError> {
        self.draw_batch(registry, swap, draws, expected_pixel, true)
    }

    /// Live application draws share all existing ownership/fence code, without
    /// injecting the stress workload's magenta verification geometry.
    pub fn draw_application(
        &mut self,
        registry: &Registry,
        swap: &SwapChainProbe,
        draws: &[StressDraw],
    ) -> Result<u64, DeviceError> {
        self.draw_batch(registry, swap, draws, None, false)
    }

    fn draw_batch(
        &mut self,
        registry: &Registry,
        swap: &SwapChainProbe,
        draws: &[StressDraw],
        expected_pixel: Option<[u8; 4]>,
        verification_marker: bool,
    ) -> Result<u64, DeviceError> {
        if draws.is_empty() {
            return Err(error("stress batch is empty"));
        }
        if self.in_flight {
            return Err(error("stress batch has no completion proof"));
        }
        let prep_started = Instant::now();
        let serial = self.next_serial();
        let fence = Fence::new(QueueId::GRAPHICS, FenceSerial::new(serial));
        let mut buffers = HashMap::new();
        let mut bound_textures: Vec<ResourceHandle> = Vec::new();
        let mut pinned_handles: Vec<ResourceHandle> = Vec::new();
        let mut seen_slots = HashSet::new();
        let mut srv_updates = 0u64;
        let mut pipeline_switches = 0u64;
        let mut pipeline_switch_ms = 0.0f64;
        let mut psr_barriers: Vec<ID3D12Resource> = Vec::new();

        {
            let stress = self
                .stress
                .as_mut()
                .ok_or_else(|| error("stress path not created"))?;
            let result = (|| {
                for draw in draws {
                    if !buffers.contains_key(&handle_key(draw.vertex)) {
                        pin_buffer(registry, draw.vertex, fence, &mut buffers)?;
                        pinned_handles.push(draw.vertex);
                    }
                    if !buffers.contains_key(&handle_key(draw.index)) {
                        pin_buffer(registry, draw.index, fence, &mut buffers)?;
                        pinned_handles.push(draw.index);
                    }
                    if !seen_slots.insert(draw.texture_slot) {
                        continue;
                    }
                    let slot_index = draw.texture_slot as usize;
                    let slot = stress
                        .slots
                        .get_mut(slot_index)
                        .ok_or_else(|| error("stress texture slot out of range"))?;
                    let record = registry.record(draw.texture).map_err(error)?;
                    let texture = record
                        .texture
                        .ok_or_else(|| error("stress draw texture has no texture shape"))?;
                    let generation = draw.texture.generation;
                    if slot.texture == Some(draw.texture)
                        && slot.generation == generation
                        && slot.first_mip == draw.first_mip
                        && slot.resource.is_some()
                    {
                        continue;
                    }
                    if draw.first_mip >= texture.mip_levels {
                        return Err(error("stress first mip is outside the texture"));
                    }
                    let mask = registry.texture_mips(draw.texture).map_err(error)?;
                    let wanted = if texture.mip_levels - draw.first_mip == 32 {
                        u32::MAX
                    } else {
                        ((1u32 << (texture.mip_levels - draw.first_mip)) - 1) << draw.first_mip
                    };
                    if mask & wanted != wanted {
                        return Err(error("stress texture mip suffix is not initialized"));
                    }
                    let backing = record
                        .backing
                        .ok_or_else(|| error("stress texture is not materialised"))?;
                    let lease = registry
                        .with_backing(|p| p.lease(backing.0, backing.1))
                        .map_err(error)?
                        .map_err(error)?;
                    let cpu = D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: stress.srv_cpu_start.ptr + slot_index * stress.srv_step,
                    };
                    unsafe {
                        let o = self.objects.as_ref().expect("live renderer");
                        o.device.CreateShaderResourceView(
                            &lease.resource,
                            Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                                Format: match texture.format {
                                    victory_reborn_core::resource::TextureFormat::Rgba8Unorm => {
                                        DXGI_FORMAT_R8G8B8A8_UNORM
                                    }
                                    victory_reborn_core::resource::TextureFormat::Rgba16Float => {
                                        DXGI_FORMAT_R16G16B16A16_FLOAT
                                    }
                                    victory_reborn_core::resource::TextureFormat::Bc1Unorm => {
                                        DXGI_FORMAT_BC1_UNORM
                                    }
                                    victory_reborn_core::resource::TextureFormat::Bc3Unorm => {
                                        DXGI_FORMAT_BC3_UNORM
                                    }
                                    victory_reborn_core::resource::TextureFormat::Bc7Unorm => {
                                        DXGI_FORMAT_BC7_UNORM
                                    }
                                    victory_reborn_core::resource::TextureFormat::Depth32Float => {
                                        DXGI_FORMAT_D32_FLOAT
                                    }
                                },
                                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                                    Texture2D: D3D12_TEX2D_SRV {
                                        MostDetailedMip: draw.first_mip,
                                        MipLevels: texture.mip_levels - draw.first_mip,
                                        ..Default::default()
                                    },
                                },
                            }),
                            cpu,
                        );
                    }
                    registry.bind_descriptor(draw.texture).map_err(error)?;
                    bound_textures.push(draw.texture);
                    if !slot.state_psr {
                        psr_barriers.push(lease.resource.clone());
                        slot.state_psr = true;
                    }
                    slot.texture = Some(draw.texture);
                    slot.generation = generation;
                    slot.first_mip = draw.first_mip;
                    slot.resource = Some(lease.resource);
                    srv_updates += 1;
                }
                Ok(())
            })();
            if let Err(error) = result {
                for handle in pinned_handles.iter().copied() {
                    let _ = registry.unbind_command(handle);
                }
                for handle in bound_textures.iter().copied() {
                    let _ = registry.unbind_descriptor(handle);
                }
                return Err(error);
            }
        }

        let record_started = Instant::now();
        let stress = self.stress.as_ref().expect("stress path");
        unsafe {
            let o = self.objects.as_ref().expect("live renderer");
            o.allocator.Reset().map_err(error)?;
            o.list.Reset(&o.allocator, None).map_err(error)?;
            let index = swap.swap_chain().GetCurrentBackBufferIndex() as usize;
            let back = o
                .buffers
                .get(index)
                .ok_or_else(|| error("swap chain buffer index out of range"))?;
            let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: o.rtv_start.ptr + index * o.rtv_step,
            };
            o.list.SetGraphicsRootSignature(&stress.root);
            o.list.SetDescriptorHeaps(&[
                Some(stress.srv_heap.clone()),
                Some(stress.sampler_heap.clone()),
            ]);
            o.list.SetGraphicsRootDescriptorTable(
                1,
                stress.sampler_heap.GetGPUDescriptorHandleForHeapStart(),
            );
            o.list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: self.width as f32,
                Height: self.height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            o.list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            }]);
            o.list.ResourceBarrier(&[barrier(
                back,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            o.list
                .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0], None);
            o.list
                .ClearDepthStencilView(stress.dsv, D3D12_CLEAR_FLAG_DEPTH, 1.0, 0, None);
            o.list
                .OMSetRenderTargets(1, Some(&rtv), false, Some(&stress.dsv));
            o.list
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            stress.timestamps.begin(&o.list);
            for resource in &psr_barriers {
                o.list.ResourceBarrier(&[barrier(
                    resource,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                )]);
            }
            // Registry buffers are COMMON after verified COPY upload and are
            // returned to COMMON after this pass. Key by resource id so a
            // vertex and index view cannot emit duplicate transitions for the
            // same underlying resource.
            let mut vertex_ids = HashSet::new();
            let mut index_ids = HashSet::new();
            for draw in draws {
                vertex_ids.insert(handle_key(draw.vertex));
                index_ids.insert(handle_key(draw.index));
            }
            let mut transitions: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
            for id in &vertex_ids {
                if let Some(buffer) = buffers.get(id) {
                    transitions.push(barrier(
                        &buffer.resource,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                    ));
                }
            }
            for id in &index_ids {
                if let Some(buffer) = buffers.get(id) {
                    transitions.push(barrier(
                        &buffer.resource,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_INDEX_BUFFER,
                    ));
                }
            }
            if !transitions.is_empty() {
                o.list.ResourceBarrier(&transitions);
            }

            let draw_one =
                |list: &ID3D12GraphicsCommandList, draw: &StressDraw| -> Result<(), DeviceError> {
                    let vertex = buffers
                        .get(&handle_key(draw.vertex))
                        .ok_or_else(|| error("missing pinned vertex buffer"))?;
                    let index = buffers
                        .get(&handle_key(draw.index))
                        .ok_or_else(|| error("missing pinned index buffer"))?;
                    list.IASetVertexBuffers(
                        0,
                        Some(&[D3D12_VERTEX_BUFFER_VIEW {
                            BufferLocation: vertex.resource.GetGPUVirtualAddress(),
                            SizeInBytes: vertex.size.min(u32::MAX as u64) as u32,
                            StrideInBytes: STRESS_VERTEX_STRIDE,
                        }]),
                    );
                    list.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: index.resource.GetGPUVirtualAddress(),
                        SizeInBytes: index.size.min(u32::MAX as u64) as u32,
                        Format: DXGI_FORMAT_R32_UINT,
                    }));
                    list.SetGraphicsRootDescriptorTable(
                        0,
                        D3D12_GPU_DESCRIPTOR_HANDLE {
                            ptr: stress.srv_gpu_start.ptr
                                + draw.texture_slot as u64 * stress.srv_step as u64,
                        },
                    );
                    list.SetGraphicsRoot32BitConstants(2, 16, draw.mvp.as_ptr().cast(), 0);
                    list.SetGraphicsRoot32BitConstants(2, 4, draw.tint.as_ptr().cast(), 16);
                    list.DrawIndexedInstanced(draw.index_count, 1, 0, 0, 0);
                    Ok(())
                };

            let mut bound_pipeline = u32::MAX;
            for draw in draws {
                if draw.pipeline != bound_pipeline {
                    let pipeline = stress
                        .pipelines
                        .get(draw.pipeline as usize)
                        .ok_or_else(|| error("stress pipeline slot out of range"))?;
                    let switch_started = Instant::now();
                    o.list.SetPipelineState(pipeline);
                    pipeline_switches += 1;
                    pipeline_switch_ms += switch_started.elapsed().as_secs_f64() * 1000.0;
                    bound_pipeline = draw.pipeline;
                }
                draw_one(&o.list, draw)?;
            }
            // Deterministic pixel oracle: an 8x8 magenta marker in the centre,
            // with depth disabled, so the readback can never be a stale clear.
            let cx = self.width / 2;
            let cy = self.height / 2;
            if verification_marker {
                o.list.SetGraphicsRootSignature(&stress.verify_root);
                o.list.SetPipelineState(&stress.pipeline_verify);
                o.list.RSSetScissorRects(&[RECT {
                    left: cx.saturating_sub(4) as i32,
                    top: cy.saturating_sub(4) as i32,
                    right: (cx + 4) as i32,
                    bottom: (cy + 4) as i32,
                }]);
                o.list.DrawInstanced(3, 1, 0, 0);
            }
            stress.timestamps.end(&o.list);

            let mut back_transitions: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
            for id in &vertex_ids {
                if let Some(buffer) = buffers.get(id) {
                    back_transitions.push(barrier(
                        &buffer.resource,
                        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                        D3D12_RESOURCE_STATE_COMMON,
                    ));
                }
            }
            for id in &index_ids {
                if let Some(buffer) = buffers.get(id) {
                    back_transitions.push(barrier(
                        &buffer.resource,
                        D3D12_RESOURCE_STATE_INDEX_BUFFER,
                        D3D12_RESOURCE_STATE_COMMON,
                    ));
                }
            }
            if !back_transitions.is_empty() {
                o.list.ResourceBarrier(&back_transitions);
            }
            o.list.ResourceBarrier(&[barrier(
                back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                ..Default::default()
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&stress.coverage),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: 128,
                            Height: 128,
                            Depth: 1,
                            RowPitch: 512,
                        },
                    },
                },
            };
            let x = self.width / 2 - 64;
            let y = self.height / 2 - 64;
            o.list.CopyTextureRegion(
                &to,
                0,
                0,
                0,
                &from,
                Some(&D3D12_BOX {
                    left: x,
                    top: y,
                    front: 0,
                    right: x + 128,
                    bottom: y + 128,
                    back: 1,
                }),
            );
            o.list.ResourceBarrier(&[barrier(
                back,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
        }
        self.last_timings.bind_ms = prep_started.elapsed().as_secs_f64() * 1000.0;
        self.last_timings.record_ms = record_started.elapsed().as_secs_f64() * 1000.0;

        let execution = self.execute(registry);
        for handle in pinned_handles {
            let _ = registry.unbind_command(handle);
        }
        for handle in bound_textures {
            let _ = registry.unbind_descriptor(handle);
        }
        execution?;

        let mut stats = StressStats {
            draws: draws.len() as u64,
            opaque_draws: draws.iter().filter(|d| !d.transparent).count() as u64,
            transparent_draws: draws.iter().filter(|d| d.transparent).count() as u64,
            texture_binds: srv_updates,
            pipeline_switches,
            pipeline_switch_ms,
            ..Default::default()
        };
        let stress = self.stress.as_ref().expect("stress path");
        match stress.timestamps.read_after(
            &self.objects.as_ref().expect("live renderer").queue,
            self.serial,
        ) {
            Ok(sample) => {
                stats.gpu_timestamp_ms =
                    (sample.end - sample.begin) as f64 * 1000.0 / sample.frequency_hz as f64;
                stats.timestamp_samples = 1;
            }
            Err(_) => {
                stats.timestamp_error = true;
            }
        }

        if self.present_enabled {
            let started = Instant::now();
            unsafe {
                swap.swap_chain()
                    .Present(self.present_sync, DXGI_PRESENT(0))
                    .ok()
                    .map_err(error)?;
            }
            self.last_timings.present_ms = started.elapsed().as_secs_f64() * 1000.0;
        } else {
            self.last_timings.present_ms = 0.0;
        }
        let pixel_started = Instant::now();
        let (pixel, non_black_pixels, unique_colors) = unsafe {
            let stress = self.stress.as_ref().expect("stress path");
            let mut mapped = std::ptr::null_mut();
            stress
                .coverage
                .Map(0, None, Some(&mut mapped))
                .map_err(error)?;
            let data = std::slice::from_raw_parts(mapped.cast::<u8>(), 128 * 512);
            let center_offset = 64 * 512 + 64 * 4;
            let pixel: [u8; 4] = data[center_offset..center_offset + 4]
                .try_into()
                .expect("four center bytes");
            let mut non_black = 0u32;
            let mut unique = std::collections::HashSet::new();
            for row in 0..128usize {
                for col in 0..128usize {
                    if verification_marker && (60..68).contains(&row) && (60..68).contains(&col) {
                        continue;
                    }
                    let at = row * 512 + col * 4;
                    let value = &data[at..at + 4];
                    if value[0] != 0 || value[1] != 0 || value[2] != 0 {
                        non_black += 1;
                        unique.insert(u32::from_le_bytes([value[0], value[1], value[2], value[3]]));
                    }
                }
            }
            stress
                .coverage
                .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            (pixel, non_black, unique.len() as u32)
        };
        self.last_timings.readback_ms = pixel_started.elapsed().as_secs_f64() * 1000.0;
        stats.center_pixel = pixel;
        stats.non_black_pixels = non_black_pixels;
        stats.unique_colors = unique_colors;
        stats.verification_draws = u32::from(verification_marker);
        self.last_stress = stats;
        if let Some(expected) = expected_pixel
            && pixel
                .iter()
                .zip(expected)
                .any(|(&got, want)| got.abs_diff(want) > 1)
        {
            return Err(error(format!(
                "stress center pixel {pixel:?}, expected {expected:?}"
            )));
        }
        Ok(self.serial)
    }
}
