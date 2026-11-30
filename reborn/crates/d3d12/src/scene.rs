//! Stateful native mesh renderer. Registry handles own geometry identity and
//! lifetime; this boundary owns bounded staging, pipeline and command objects.
//! No title shader translation or frame generation is implied by native HLSL.

use crate::{D3dBackingProvider, DeviceError, QueueKind, RealCommandQueue, SwapChainProbe};
use std::{
    mem::ManuallyDrop,
    time::{Duration, Instant},
};
use victory_reborn_core::{Fence, FenceSerial, FrameId, QueueId, Range64};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{Common::*, DXGI_PRESENT};
use windows::core::{Interface, PCSTR, s};

type Registry = UnifiedRegistry<D3dBackingProvider>;
mod stress;
mod texture;
pub use stress::{STRESS_VERTEX_STRIDE, StressDraw, StressPipelineBuild, StressStats};
const WAIT: Duration = Duration::from_secs(10);
pub const VERTEX_STRIDE: u32 = 24;

#[derive(Clone, Copy, Debug, Default)]
pub struct DrawTimings {
    pub bind_ms: f64,
    pub record_ms: f64,
    /// CPU close/ExecuteCommandLists/signal wall.
    pub submit_ms: f64,
    /// Blocking wait for the frame's GPU fence.
    pub gpu_execute_ms: f64,
    /// submit_ms + gpu_execute_ms, including command-list close.
    pub execute_ms: f64,
    pub present_ms: f64,
    pub readback_ms: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct TexturedDraw {
    pub geometry: ResourceHandle,
    pub texture: ResourceHandle,
    pub first_mip: u32,
    pub vertices: u32,
    pub expected_pixel: [u8; 4],
}

fn error(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::new("scene renderer", e)
}

pub(crate) fn buffer(
    device: &ID3D12Device,
    bytes: u64,
    kind: D3D12_HEAP_TYPE,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, DeviceError> {
    let mut resource = None;
    // SAFETY: local output and valid buffer descriptor.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: kind,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &crate::heap::buffer_desc(bytes),
            state,
            None,
            &mut resource,
        )
    }
    .map_err(error)?;
    resource.ok_or_else(|| error("null staging buffer"))
}

pub(crate) fn barrier(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed resource remains retained through fence completion.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    }
}

/// Compiles one synthetic pixel shader into bytecode that can be cached and
/// later turned into a pipeline on the shared stress root signature. This is a
/// CPU-only helper; it does not create a device or submit GPU work.
pub fn compile_pixel_shader(source: &str) -> Result<Vec<u8>, DeviceError> {
    let blob = compile(source, s!("ps_main"), s!("ps_5_1"))?;
    // SAFETY: the compiler-owned bytecode is valid for GetBufferSize bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    Ok(bytes.to_vec())
}

fn compile(source: &str, entry: PCSTR, profile: PCSTR) -> Result<ID3DBlob, DeviceError> {
    let mut code = None;
    let mut diagnostics: Option<ID3DBlob> = None;
    // SAFETY: source and strings remain live; no includes or external files.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("reborn-native-scene"),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &mut code,
            Some(&mut diagnostics),
        )
    };
    if let Err(e) = result {
        let message = diagnostics
            .map(|blob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_default();
        return Err(error(format!("shader compilation: {e}; {message}")));
    }
    code.ok_or_else(|| error("shader compiler returned no bytecode"))
}

struct Objects {
    device: ID3D12Device,
    srv_heap: ID3D12DescriptorHeap,
    sampler_heap: ID3D12DescriptorHeap,
    descriptors: victory_reborn_gpu::descriptor::DescriptorTable,
    material: Option<TextureBinding>,
    queue: RealCommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    command: ID3D12CommandList,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    _rtvs: ID3D12DescriptorHeap,
    rtv_start: D3D12_CPU_DESCRIPTOR_HANDLE,
    rtv_step: usize,
    buffers: Vec<ID3D12Resource>,
    upload: Option<ID3D12Resource>,
    verify: Option<ID3D12Resource>,
    pixel: ID3D12Resource,
    geometry: Option<ID3D12Resource>,
    geometry_lease: Option<crate::backing::BackingLease>,
}

struct TextureBinding {
    resource: ID3D12Resource,
    _lease: crate::backing::BackingLease,
    handle: ResourceHandle,
    generation: victory_reborn_core::Generation,
}

pub struct SceneRenderer {
    objects: Option<Objects>,
    capacity: u64,
    width: u32,
    height: u32,
    serial: u64,
    in_flight: bool,
    present_sync: u32,
    present_enabled: bool,
    stress: Option<stress::StressObjects>,
    last_timings: DrawTimings,
    last_stress: StressStats,
}

impl Drop for SceneRenderer {
    fn drop(&mut self) {
        if self.in_flight {
            // An unproven fence must never release resources the GPU may use.
            // Quarantine this bounded capsule until process exit on failure.
            if let Some(objects) = self.objects.take() {
                std::mem::forget(objects);
            }
        }
    }
}

impl SceneRenderer {
    pub fn new(
        device: &ID3D12Device,
        queue: RealCommandQueue,
        swap: &SwapChainProbe,
        capacity: u64,
        source: &str,
    ) -> Result<Self, DeviceError> {
        Self::create(device, queue, swap, Some(capacity), source)
    }

    /// The integrated copy queue owns staging; do not retain a redundant
    /// graphics upload/readback pair on this path.
    pub fn new_streamed(
        device: &ID3D12Device,
        queue: RealCommandQueue,
        swap: &SwapChainProbe,
        source: &str,
    ) -> Result<Self, DeviceError> {
        Self::create(device, queue, swap, None, source)
    }

    fn create(
        device: &ID3D12Device,
        queue: RealCommandQueue,
        swap: &SwapChainProbe,
        staging: Option<u64>,
        source: &str,
    ) -> Result<Self, DeviceError> {
        if queue.kind() != QueueKind::Graphics
            || staging.is_some_and(|capacity| capacity == 0 || capacity > 64 << 20)
        {
            return Err(error(
                "graphics queue and a 1..64 MiB transfer capacity required",
            ));
        }
        let vertex = compile(source, s!("vs_main"), s!("vs_5_1"))?;
        let pixel_shader = compile(source, s!("ps_main"), s!("ps_5_1"))?;
        let capacity = staging.map(|bytes| bytes.max(1 << 20)).unwrap_or(0);
        // SAFETY: all descriptors and bytecode remain valid through creation.
        unsafe {
            let mut signature = None;
            let ranges = [
                D3D12_DESCRIPTOR_RANGE {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                    NumDescriptors: 1,
                    ..Default::default()
                },
                D3D12_DESCRIPTOR_RANGE {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
                    NumDescriptors: 1,
                    ..Default::default()
                },
            ];
            let parameters = ranges.each_ref().map(|range| D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            });
            D3D12SerializeRootSignature(
                &D3D12_ROOT_SIGNATURE_DESC {
                    NumParameters: 2,
                    pParameters: parameters.as_ptr(),
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
                    ..Default::default()
                },
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut signature,
                None,
            )
            .map_err(error)?;
            let signature = signature.ok_or_else(|| error("null root signature blob"))?;
            let root: ID3D12RootSignature = device
                .CreateRootSignature(
                    0,
                    std::slice::from_raw_parts(
                        signature.GetBufferPointer().cast::<u8>(),
                        signature.GetBufferSize(),
                    ),
                )
                .map_err(error)?;
            let input = [
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("POSITION"),
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    ..Default::default()
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("COLOR"),
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    ..Default::default()
                },
            ];
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(root.clone())),
                VS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: vertex.GetBufferPointer(),
                    BytecodeLength: vertex.GetBufferSize(),
                },
                PS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: pixel_shader.GetBufferPointer(),
                    BytecodeLength: pixel_shader.GetBufferSize(),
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
            desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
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
            let made = device.CreateGraphicsPipelineState(&desc);
            ManuallyDrop::drop(&mut desc.pRootSignature);
            let pipeline = made.map_err(error)?;
            let report = swap.report();
            let rtvs = device
                .CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: report.buffer_count,
                    ..Default::default()
                })
                .map_err(error)?;
            let rtv_start = rtvs.GetCPUDescriptorHandleForHeapStart();
            let rtv_step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let mut buffers = Vec::new();
            for index in 0..report.buffer_count {
                let back: ID3D12Resource = swap.swap_chain().GetBuffer(index).map_err(error)?;
                device.CreateRenderTargetView(
                    &back,
                    None,
                    D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: rtv_start.ptr + index as usize * rtv_step,
                    },
                );
                buffers.push(back);
            }
            let allocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .map_err(error)?;
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .map_err(error)?;
            list.Close().map_err(error)?;
            let command = list.cast().map_err(error)?;
            let srv_heap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .map_err(error)?;
            let sampler_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .map_err(error)?;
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
                sampler_heap.GetCPUDescriptorHandleForHeapStart(),
            );
            Ok(Self {
                objects: Some(Objects {
                    device: device.clone(),
                    srv_heap,
                    sampler_heap,
                    descriptors: victory_reborn_gpu::descriptor::DescriptorTable::new(1),
                    material: None,
                    queue,
                    allocator,
                    list,
                    command,
                    root,
                    pipeline,
                    _rtvs: rtvs,
                    rtv_start,
                    rtv_step,
                    buffers,
                    upload: if staging.is_some() {
                        Some(buffer(
                            device,
                            capacity,
                            D3D12_HEAP_TYPE_UPLOAD,
                            D3D12_RESOURCE_STATE_GENERIC_READ,
                        )?)
                    } else {
                        None
                    },
                    verify: if staging.is_some() {
                        Some(buffer(
                            device,
                            capacity,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )?)
                    } else {
                        None
                    },
                    pixel: buffer(
                        device,
                        256,
                        D3D12_HEAP_TYPE_READBACK,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )?,
                    geometry: None,
                    geometry_lease: None,
                }),
                width: report.width,
                height: report.height,
                capacity,
                serial: 0,
                in_flight: false,
                present_sync: 1,
                present_enabled: true,
                stress: None,
                last_timings: DrawTimings::default(),
                last_stress: StressStats::default(),
            })
        }
    }

    pub fn next_serial(&self) -> u64 {
        self.serial + 1
    }

    /// Creates the multi-object stress path on the same graphics queue, swap
    /// chain, command allocator/list and registry provider. The existing
    /// single-object pipeline remains available.
    pub fn new_stress(
        device: &ID3D12Device,
        queue: RealCommandQueue,
        swap: &SwapChainProbe,
        source: &str,
        max_textures: u32,
    ) -> Result<Self, DeviceError> {
        let mut renderer = Self::create(device, queue, swap, None, source)?;
        renderer.stress = Some(stress::StressObjects::new(device, swap, max_textures)?);
        Ok(renderer)
    }

    pub fn last_stress(&self) -> StressStats {
        self.last_stress
    }

    /// Adds pixel-shader variants to the live stress pipeline set. Each vector
    /// entry is (compiled ps_5_1 bytecode, alpha-blended pipeline). The caller
    /// keeps the return-slot mapping and must bound the batch size.
    pub fn add_stress_pipelines(
        &mut self,
        shaders: &[(Vec<u8>, bool)],
    ) -> Result<StressPipelineBuild, DeviceError> {
        let device = self
            .objects
            .as_ref()
            .ok_or_else(|| error("live renderer missing"))?
            .device
            .clone();
        self.stress
            .as_mut()
            .ok_or_else(|| error("stress path not created"))?
            .build_variant_pipelines(&device, shaders)
    }

    /// Last completed draw's measured bind, command recording, queue/fence
    /// wait, Present and pixel-readback walls. Zero means not measured yet.
    pub fn last_draw_timings(&self) -> DrawTimings {
        self.last_timings
    }

    /// 0 disables synchronous presentation pacing for an explicit uncapped
    /// probe. 1 is the default vsync-paced path. Values above 4 are invalid.
    pub fn set_present_sync(&mut self, interval: u32) -> Result<(), DeviceError> {
        if interval > 4 {
            return Err(error("present sync interval must be 0..=4"));
        }
        self.present_sync = interval;
        Ok(())
    }

    /// The hidden-window probe can still be DWM-paced with Present(0). This
    /// opt-in removes the presentation call for a CPU/GPU-only uncapped loop;
    /// it is not a presented-frame measurement.
    pub fn set_present_enabled(&mut self, enabled: bool) {
        self.present_enabled = enabled;
    }

    fn begin(
        &mut self,
        registry: &Registry,
        handle: ResourceHandle,
        materialise: Option<FrameId>,
    ) -> Result<(), DeviceError> {
        if self.in_flight {
            return Err(error("previous GPU work has no completion proof"));
        }
        registry.bind_command(handle).map_err(error)?;
        let result = (|| {
            if let Some(frame) = materialise {
                registry.materialise(handle, frame).map_err(error)?;
            }
            let record = registry.record(handle).map_err(error)?;
            if record.backing_offset != 0 {
                return Err(error("subrange vertex views are not implemented"));
            }
            let backing = record
                .backing
                .ok_or_else(|| error("geometry is not materialised"))?;
            let lease = registry
                .with_backing(|p| p.lease(backing.0, backing.1))
                .map_err(error)?
                .map_err(error)?;
            let o = self.objects.as_mut().expect("live renderer");
            o.geometry = Some(lease.resource.clone());
            o.geometry_lease = Some(lease);
            unsafe {
                o.allocator.Reset().map_err(error)?;
                o.list.Reset(&o.allocator, None).map_err(error)?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.release(registry, handle)?;
        }
        result
    }

    fn release(&mut self, registry: &Registry, handle: ResourceHandle) -> Result<(), DeviceError> {
        self.objects.as_mut().expect("live renderer").geometry = None;
        self.objects.as_mut().expect("live renderer").geometry_lease = None;
        registry.unbind_command(handle).map_err(error)
    }

    fn execute(&mut self, registry: &Registry) -> Result<u64, DeviceError> {
        let started = Instant::now();
        let submit_started = Instant::now();
        let o = self.objects.as_ref().expect("live renderer");
        unsafe {
            o.list.Close().map_err(error)?;
        }
        self.serial = self
            .serial
            .checked_add(1)
            .filter(|s| *s < u64::MAX)
            .ok_or_else(|| error("fence serial exhausted"))?;
        self.in_flight = true;
        unsafe {
            o.queue
                .queue()
                .ExecuteCommandLists(&[Some(o.command.clone())]);
        }
        o.queue.signal(self.serial)?;
        self.last_timings.submit_ms = submit_started.elapsed().as_secs_f64() * 1000.0;
        let wait_started = Instant::now();
        let wait = o.queue.wait_for(self.serial, WAIT)?;
        self.last_timings.gpu_execute_ms = wait_started.elapsed().as_secs_f64() * 1000.0;
        if !wait.is_ready() {
            return Err(error("scene GPU fence timed out"));
        }
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(self.serial));
        self.in_flight = false;
        self.last_timings.execute_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(self.serial)
    }

    pub fn upload(
        &mut self,
        registry: &Registry,
        handle: ResourceHandle,
        frame: FrameId,
        bytes: &[u8],
    ) -> Result<u64, DeviceError> {
        if bytes.is_empty()
            || bytes.len() as u64 > self.capacity
            || registry.record(handle).map_err(error)?.size != bytes.len() as u64
        {
            return Err(error(
                "geometry upload must match resource size and fit staging",
            ));
        }
        self.begin(registry, handle, Some(frame))?;
        let result = (|| {
            registry
                .mark_dirty(handle, Range64::new(0, bytes.len() as u64))
                .map_err(error)?;
            let _ranges = registry.take_dirty_for_upload(handle).map_err(error)?;
            registry
                .submit_gpu_write(
                    handle,
                    Fence::new(QueueId::GRAPHICS, FenceSerial::new(self.next_serial())),
                )
                .map_err(error)?;
            let o = self.objects.as_ref().expect("live renderer");
            let target = o.geometry.as_ref().expect("pinned geometry");
            let upload = o
                .upload
                .as_ref()
                .ok_or_else(|| error("graphics uploads disabled on streamed renderer"))?;
            let verify = o
                .verify
                .as_ref()
                .ok_or_else(|| error("graphics verification disabled on streamed renderer"))?;
            unsafe {
                let mut mapped = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut mapped)).map_err(error)?;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.cast::<u8>(), bytes.len());
                upload.Unmap(0, None);
                o.list.ResourceBarrier(&[barrier(
                    target,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
                o.list
                    .CopyBufferRegion(target, 0, upload, 0, bytes.len() as u64);
                o.list.ResourceBarrier(&[barrier(
                    target,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                o.list
                    .CopyBufferRegion(verify, 0, target, 0, bytes.len() as u64);
                o.list.ResourceBarrier(&[barrier(
                    target,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            let serial = self.execute(registry)?;
            let o = self.objects.as_ref().expect("live renderer");
            let verify = o.verify.as_ref().expect("graphics verification");
            let identical = unsafe {
                let mut mapped = std::ptr::null_mut();
                verify.Map(0, None, Some(&mut mapped)).map_err(error)?;
                let equal = std::slice::from_raw_parts(mapped.cast::<u8>(), bytes.len()) == bytes;
                verify.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                equal
            };
            if !identical {
                return Err(error("GPU geometry readback differs from upload"));
            }
            registry.complete_upload(handle, frame).map_err(error)?;
            Ok(serial)
        })();
        if !self.in_flight {
            self.release(registry, handle)?;
        }
        result
    }

    pub fn draw(
        &mut self,
        registry: &Registry,
        handle: ResourceHandle,
        swap: &SwapChainProbe,
        vertices: u32,
        expected_pixel: [u8; 4],
    ) -> Result<u64, DeviceError> {
        let record_started = Instant::now();
        let bytes = u64::from(vertices) * u64::from(VERTEX_STRIDE);
        if vertices == 0
            || !vertices.is_multiple_of(3)
            || bytes > registry.record(handle).map_err(error)?.size
            || bytes > u32::MAX as u64
        {
            return Err(error("invalid triangle vertex binding"));
        }
        self.begin(registry, handle, None)?;
        let result = (|| {
            if registry.verified_buffer_uploads(handle).map_err(error)? == 0 {
                return Err(error("vertex buffer has no verified upload"));
            }
            registry
                .submit_gpu_read(
                    handle,
                    Fence::new(QueueId::GRAPHICS, FenceSerial::new(self.next_serial())),
                )
                .map_err(error)?;
            let o = self.objects.as_ref().expect("live renderer");
            let target = o.geometry.as_ref().expect("pinned geometry");
            unsafe {
                let index = swap.swap_chain().GetCurrentBackBufferIndex() as usize;
                let back = o
                    .buffers
                    .get(index)
                    .ok_or_else(|| error("swap-chain index out of bounds"))?;
                let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: o.rtv_start.ptr + index * o.rtv_step,
                };
                o.list.SetGraphicsRootSignature(&o.root);
                o.list.SetPipelineState(&o.pipeline);
                if let Some(material) = &o.material {
                    let slot = o
                        .descriptors
                        .get(0)
                        .ok_or_else(|| error("missing material descriptor"))?;
                    if slot.generation != material.generation
                        || slot.resource != Some(material.handle.id)
                    {
                        return Err(error("stale material descriptor generation"));
                    }
                    o.list.ResourceBarrier(&[barrier(
                        &material.resource,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    )]);
                    o.list.SetDescriptorHeaps(&[
                        Some(o.srv_heap.clone()),
                        Some(o.sampler_heap.clone()),
                    ]);
                    o.list.SetGraphicsRootDescriptorTable(
                        0,
                        o.srv_heap.GetGPUDescriptorHandleForHeapStart(),
                    );
                    o.list.SetGraphicsRootDescriptorTable(
                        1,
                        o.sampler_heap.GetGPUDescriptorHandleForHeapStart(),
                    );
                }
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
                o.list.ResourceBarrier(&[
                    barrier(
                        target,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                    ),
                    barrier(
                        back,
                        D3D12_RESOURCE_STATE_PRESENT,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    ),
                ]);
                o.list
                    .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0], None);
                o.list.OMSetRenderTargets(1, Some(&rtv), false, None);
                o.list
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                o.list.IASetVertexBuffers(
                    0,
                    Some(&[D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: target.GetGPUVirtualAddress(),
                        SizeInBytes: bytes as u32,
                        StrideInBytes: VERTEX_STRIDE,
                    }]),
                );
                o.list.DrawInstanced(vertices, 1, 0, 0);
                if let Some(material) = &o.material {
                    o.list.ResourceBarrier(&[barrier(
                        &material.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    )]);
                }
                o.list.ResourceBarrier(&[
                    barrier(
                        target,
                        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                    barrier(
                        back,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    ),
                ]);
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(back),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    ..Default::default()
                };
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&o.pixel),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                                Width: 1,
                                Height: 1,
                                Depth: 1,
                                RowPitch: 256,
                            },
                        },
                    },
                };
                let x = self.width / 2;
                let y = self.height / 2;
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
                        right: x + 1,
                        bottom: y + 1,
                        back: 1,
                    }),
                );
                o.list.ResourceBarrier(&[barrier(
                    back,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            }
            self.last_timings.record_ms = record_started.elapsed().as_secs_f64() * 1000.0;
            let serial = self.execute(registry)?;
            let o = self.objects.as_ref().expect("live renderer");
            if self.present_enabled {
                // No extra fence or wait is inserted before the one native Present.
                let present_started = Instant::now();
                unsafe {
                    swap.swap_chain()
                        .Present(self.present_sync, DXGI_PRESENT(0))
                        .ok()
                        .map_err(error)?;
                }
                self.last_timings.present_ms = present_started.elapsed().as_secs_f64() * 1000.0;
            } else {
                self.last_timings.present_ms = 0.0;
            }
            let readback_started = Instant::now();
            let pixel = unsafe {
                let mut mapped = std::ptr::null_mut();
                o.pixel.Map(0, None, Some(&mut mapped)).map_err(error)?;
                let pixel: [u8; 4] = std::slice::from_raw_parts(mapped.cast::<u8>(), 4)
                    .try_into()
                    .expect("four pixel bytes");
                o.pixel.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                pixel
            };
            self.last_timings.readback_ms = readback_started.elapsed().as_secs_f64() * 1000.0;
            if pixel
                .iter()
                .zip(expected_pixel)
                .any(|(&got, want)| got.abs_diff(want) > 1)
            {
                return Err(error(format!(
                    "rendered center pixel {pixel:?}, expected {expected_pixel:?}"
                )));
            }
            Ok(serial)
        })();
        if !self.in_flight {
            self.release(registry, handle)?;
        }
        result
    }
}
