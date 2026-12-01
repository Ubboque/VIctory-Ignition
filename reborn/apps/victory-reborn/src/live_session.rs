//! One persistent standalone Reborn session. Guest calls drive uploads, draws
//! and Present before the CPU resumes. No fixture addresses or replay loop.
use crate::live_frame::LiveFrame;
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    time::Instant,
};
use victory_reborn_core::{FrameId, Range64, ResourceClass, ResourceId};
use victory_reborn_d3d12::scene::{SceneRenderer, StressDraw};
use victory_reborn_d3d12::transfer::{TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, ProbeWindow, QueueKind, RealDevice, SwapChainProbe, create_command_queue,
    create_probe_window, create_swap_chain, detect_device, process_memory,
};
use victory_reborn_gpu::ResidencyBudget;
use victory_reborn_loader::{ExecutionHost, LoadedImage};
use victory_reborn_memory::UnifiedRegistry;
use victory_reborn_title_adapter::{
    BufferUsage, CommandTranslator, GuestRange, ResourceTable, TitleCommand, TitleResourceDesc,
    TitleResourceId, TitleResourceState,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const SLOT_CAPACITY: u64 = 64 << 20;

// Conservative D3D12 copy footprint: 512-byte subresource alignment and full
// 256-byte pitched rows. TransferQueue still verifies the actual device layout.
fn staging_bound(desc: TitleResourceDesc) -> u64 {
    match desc {
        TitleResourceDesc::Buffer(buffer) => buffer.bytes + 511,
        TitleResourceDesc::Texture2d(texture) => {
            let shape = texture.validate().expect("prevalidated frame texture");
            let row = shape
                .format
                .row_bytes(shape.width)
                .expect("validated format");
            ((row + 255) & !255)
                * u64::from(
                    shape
                        .format
                        .block_rows(shape.height)
                        .expect("validated dimensions"),
                )
                + 511
        }
    }
}
pub struct LiveSession {
    renderer: SceneRenderer,
    transfers: TransferQueue,
    registry: UnifiedRegistry<D3dBackingProvider>,
    swap: SwapChainProbe,
    _window: ProbeWindow,
    device: RealDevice,
    resources: ResourceTable,
    translator: CommandTranslator,
    // Bounded immutable-source guards, never backing/readiness ownership or
    // GPU content-deduplication proof. There are at most 64 live identities.
    source_guards: BTreeMap<TitleResourceId, (GuestRange, String)>,
    present_enabled: bool,
    pub frames_rendered: u64,
    pub frames_presented: u64,
    pub draws_processed: u64,
    pub last_fingerprint: [u8; 4],
    pub changed_frames: u64,
    pub peak_committed: u64,
    last_frame: Option<Instant>,
    frame_ms: VecDeque<f64>,
    boot_started: Instant,
}

impl LiveSession {
    pub fn new(width: u32, height: u32, present_enabled: bool) -> Result<Self> {
        let device = detect_device()?;
        for line in device.info.report_lines() {
            println!("cp42_device {line}");
        }
        let window = if present_enabled {
            victory_reborn_d3d12::create_application_window(width, height)?
        } else {
            create_probe_window(width, height)?
        };
        let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
        let swap = create_swap_chain(&window, &queue, width, height, 2)?;
        let mut renderer =
            SceneRenderer::new_stress(&device.device, queue, &swap, crate::scene::SHADER, 8)?;
        renderer.set_present_enabled(present_enabled);
        let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
        let transfers = TransferQueue::new(&device.device, 64 << 20)?;
        println!(
            "cp42_session status=created devices=1 graphics_queues=1 renderers=1 registries=1 transfer_queues=1 frame_source=live-guest-call gpu_backend=reborn audio=unavailable input=unavailable native_d3d12x_translation=unavailable class=contract"
        );
        Ok(Self {
            renderer,
            transfers,
            registry,
            swap,
            _window: window,
            device,
            resources: ResourceTable::new(),
            translator: CommandTranslator::new(usize::MAX),
            source_guards: BTreeMap::new(),
            present_enabled,
            frames_rendered: 0,
            frames_presented: 0,
            draws_processed: 0,
            last_fingerprint: [0; 4],
            changed_frames: 0,
            peak_committed: 0,
            last_frame: None,
            frame_ms: VecDeque::with_capacity(256),
            boot_started: Instant::now(),
        })
    }

    fn render(&mut self, image: &LoadedImage, args: [u64; 4], thread: u32) -> Result<u64> {
        if !self._window.poll_events() {
            return Err("application window was closed".into());
        }
        let frame = LiveFrame::read(image, args, self.frames_rendered)
            .map_err(|e| -> Box<dyn Error> { e.into() })?;
        let memory = self.device.query_video_memory()?;
        let budget = ResidencyBudget {
            dxgi_local_budget: memory.dedicated.budget,
            fg_reserve: 256 << 20,
            upscale_reserve: 128 << 20,
            render_target_reserve: 64 << 20,
            transient_reserve: 64 << 20,
        };
        let mut new_bytes = 0u64;
        let mut new_count = 0;
        let mut guards = Vec::with_capacity(frame.resources.len());
        for resource in &frame.resources {
            let digest = crate::sha256::digest_hex(
                image.read(resource.guest.offset, resource.guest.length as usize)?,
            );
            if let Some((source, old_digest)) = self.source_guards.get(&resource.id)
                && (*source != resource.guest || *old_digest != digest)
            {
                return Err(
                    "immutable resource source/content changed; a new identity is required".into(),
                );
            }
            guards.push((resource.id, (resource.guest, digest)));
            if self.resources.contains(resource.id) {
                if self.resources.get(resource.id)?.desc != resource.desc {
                    return Err(
                        "immutable live resource description changed without a new identity".into(),
                    );
                }
            } else {
                new_bytes += resource.guest.length;
                new_count += 1;
            }
        }
        // This profile is intentionally bounded. Existing streaming/budget
        // infrastructure remains authoritative; no title backend is replaced.
        if self.resources.len() + new_count > 64 {
            return Err("live ABI v1 resource table capacity (64 immutable identities) exhausted; resource destruction protocol is not implemented".into());
        }
        if new_bytes > budget.available_for_streaming(memory.dedicated.current_usage) {
            return Err(
                "DXGI budget after mandatory reserves cannot admit this frame's new resources"
                    .into(),
            );
        }
        self.transfers.poll(&self.registry)?;
        let mut upload = Vec::new();
        let mut queued_footprint = 0u64;
        let mut uploads = Vec::new();
        for resource in &frame.resources {
            if self.resources.contains(resource.id) {
                continue;
            }
            self.translator.translate(&TitleCommand::Create {
                id: resource.id,
                desc: resource.desc,
            })?;
            let handle = match resource.desc {
                TitleResourceDesc::Buffer(buffer) => self.registry.declare_with_id(
                    ResourceId::new(resource.id.address),
                    Range64::new(0, buffer.bytes),
                    ResourceClass::Buffer,
                ),
                TitleResourceDesc::Texture2d(texture) => self.registry.declare_texture_with_id(
                    ResourceId::new(resource.id.address),
                    texture.validate()?,
                ),
            }?;
            self.resources
                .register(resource.id, handle, resource.desc)?;
            let mip = resource.desc.texture_shape().map(|_| 0);
            self.translator.translate(&TitleCommand::Upload {
                id: resource.id,
                mip,
                guest: resource.guest,
            })?;
            let footprint = staging_bound(resource.desc);
            if !upload.is_empty()
                && (upload.len() == 8 || queued_footprint + footprint > SLOT_CAPACITY)
            {
                crate::stress_scene::upload_batch(
                    &mut self.transfers,
                    &self.registry,
                    std::mem::take(&mut upload),
                )?;
                queued_footprint = 0;
            }
            let payload = image
                .read(resource.guest.offset, resource.guest.length as usize)?
                .to_vec();
            upload.push(TransferRequest {
                handle,
                frame: FrameId::new(frame.serial),
                mip,
                bytes: payload,
            });
            queued_footprint += footprint;
            uploads.push((resource.id, mip));
            // TransferQueue's established eight-item batch bound is preserved.
            if upload.len() == 8 {
                crate::stress_scene::upload_batch(
                    &mut self.transfers,
                    &self.registry,
                    std::mem::take(&mut upload),
                )?;
                queued_footprint = 0;
            }
        }
        if !upload.is_empty() {
            crate::stress_scene::upload_batch(&mut self.transfers, &self.registry, upload)?;
        }
        for (id, guard) in guards {
            self.source_guards.insert(id, guard);
        }
        for (id, mip) in uploads {
            self.translator.mark_upload_complete(id, mip)?;
            let after = match self.resources.get(id)?.desc {
                TitleResourceDesc::Buffer(buffer) => {
                    if buffer.usage == BufferUsage::Vertex {
                        TitleResourceState::VertexBuffer
                    } else {
                        TitleResourceState::IndexBuffer
                    }
                }
                TitleResourceDesc::Texture2d(_) => TitleResourceState::ShaderResource,
            };
            self.translator.translate(&TitleCommand::Barrier {
                id,
                before: TitleResourceState::Common,
                after,
            })?;
        }
        self.translator.translate(&TitleCommand::DrawBatch {
            draws: frame.draws.clone(),
        })?;
        let draws = frame
            .draws
            .iter()
            .map(|draw| {
                Ok(StressDraw {
                    vertex: self.resources.handle(draw.vertex)?,
                    index: self.resources.handle(draw.index)?,
                    texture: self.resources.handle(draw.texture)?,
                    texture_slot: draw.texture_slot,
                    first_mip: 0,
                    index_count: draw.index_count,
                    mvp: draw.mvp,
                    tint: draw.tint,
                    transparent: draw.transparent,
                    pipeline: u32::from(draw.transparent),
                })
            })
            .collect::<std::result::Result<Vec<_>, victory_reborn_title_adapter::AdapterError>>()?;
        self.renderer
            .draw_application(&self.registry, &self.swap, &draws)?;
        if self.renderer.last_stress().verification_draws != 0 {
            return Err("application frame included diagnostic geometry".into());
        }
        self.translator.translate(&TitleCommand::Present)?;
        self.frames_rendered += 1;
        self.frames_presented += u64::from(self.present_enabled);
        self.draws_processed += draws.len() as u64;
        if self.frames_rendered > 1
            && self.last_fingerprint != self.renderer.last_stress().center_pixel
        {
            self.changed_frames += 1;
        }
        self.last_fingerprint = self.renderer.last_stress().center_pixel;
        let now = Instant::now();
        if let Some(previous) = self.last_frame {
            if self.frame_ms.len() == 256 {
                self.frame_ms.pop_front();
            }
            self.frame_ms
                .push_back(now.duration_since(previous).as_secs_f64() * 1000.0);
        }
        self.last_frame = Some(now);
        self.peak_committed = self.peak_committed.max(process_memory()?.committed_bytes);
        if self.frames_rendered == 1 {
            println!(
                "cp42_milestone status={} frames_rendered=1 frames_presented={} guest_thread={thread} draws={} non_black_pixels={} center={:?} elapsed_ms={:.3} frame_source=live-reborn-abi native_d3d12x_translation=false menu_operational=unverified class=measured",
                if self.present_enabled {
                    "first_live_application_frame_presented"
                } else {
                    "first_live_application_frame_rendered_no_present"
                },
                self.frames_presented,
                draws.len(),
                self.renderer.last_stress().non_black_pixels,
                self.last_fingerprint,
                self.boot_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(frame.serial)
    }

    pub fn report(&self) -> Result<()> {
        let process = process_memory()?;
        let video = self.device.query_video_memory()?;
        let mut sorted: Vec<_> = self.frame_ms.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        let p99 = if sorted.is_empty() {
            None
        } else {
            Some(sorted[((sorted.len() - 1) as f64 * 0.99).ceil() as usize])
        };
        let fps = if sorted.is_empty() || !self.present_enabled {
            None
        } else {
            Some(sorted.len() as f64 * 1000.0 / sorted.iter().sum::<f64>())
        };
        println!(
            "cp42_session_result rendered={} presented={} live_draws={} changed_center_pixels={} last_center={:?} native_fps_bounded_window={fps:?} p99_ms={p99:?} samples={} committed_bytes={} sampled_peak_committed={} dedicated_gpu_bytes={} shared_gpu_bytes={} resources_live={} copy_stats={:?} frame_generation=disabled displayed_fps=unavailable menu=unverified interactive=unverified class=measured source=live-session-readback-process-dxgi",
            self.frames_rendered,
            self.frames_presented,
            self.draws_processed,
            self.changed_frames,
            self.last_fingerprint,
            sorted.len(),
            process.committed_bytes,
            self.peak_committed,
            video.dedicated.current_usage,
            video.shared.current_usage,
            self.registry.live_count()?,
            self.transfers.stats()
        );
        Ok(())
    }
}

impl ExecutionHost for LiveSession {
    fn poll_events(&mut self) -> std::result::Result<(), String> {
        if self._window.poll_events() {
            Ok(())
        } else {
            Err("application window was closed".into())
        }
    }
    fn submit_frame(
        &mut self,
        image: &LoadedImage,
        args: [u64; 4],
        thread: u32,
    ) -> std::result::Result<u64, String> {
        self.render(image, args, thread).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_title_adapter::TitleBufferDesc;
    #[test]
    fn copy_admission_counts_alignment_not_only_logical_payload() {
        let vertex = TitleResourceDesc::Buffer(TitleBufferDesc {
            bytes: (16 << 20) - 28,
            usage: BufferUsage::Vertex,
        });
        let index = TitleResourceDesc::Buffer(TitleBufferDesc {
            bytes: 16 << 20,
            usage: BufferUsage::Index,
        });
        let raw = 2 * ((16 << 20) - 28) + 2 * (16 << 20) + 4;
        assert!(raw < SLOT_CAPACITY);
        assert!(2 * staging_bound(vertex) + 2 * staging_bound(index) + 4 > SLOT_CAPACITY);
        assert!(2 * staging_bound(vertex) + staging_bound(index) < SLOT_CAPACITY);
    }
}
