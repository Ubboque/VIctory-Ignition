//! Typed texture transfers and fence-safe single-slot material binding. Shares
//! the renderer's bounded staging, command list and producing queue.
use super::*;
use std::time::Instant;

fn mip_barrier(
    resource: &ID3D12Resource,
    mip: u32,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    let mut transition = barrier(resource, before, after);
    // SAFETY: barrier() initialises the transition arm.
    unsafe {
        (*transition.Anonymous.Transition).Subresource = mip;
    }
    transition
}

impl SceneRenderer {
    pub fn upload_texture_mip(
        &mut self,
        registry: &Registry,
        handle: ResourceHandle,
        frame: FrameId,
        mip: u32,
        pixels: &[u8],
    ) -> Result<u64, DeviceError> {
        let record = registry.record(handle).map_err(error)?;
        let shape = record
            .texture
            .ok_or_else(|| error("texture shape is required"))?;
        let (width, height) = shape
            .dimensions(mip)
            .ok_or_else(|| error("invalid mip level"))?;
        if pixels.len() as u64 != shape.mip_bytes(mip).expect("validated mip")
            || record.backing_owner.is_some()
        {
            return Err(error("texture upload must match owner mip dimensions"));
        }
        if record.initialized_mips & (1 << mip) != 0 {
            return Err(error("immutable mip already initialized"));
        }
        self.begin(registry, handle, Some(frame))?;
        let result = (|| {
            let o = self.objects.as_ref().expect("live renderer");
            let target = o.geometry.as_ref().expect("pinned texture");
            let upload_buffer = o
                .upload
                .as_ref()
                .ok_or_else(|| error("graphics texture uploads disabled on streamed renderer"))?;
            let verify_buffer = o.verify.as_ref().ok_or_else(|| {
                error("graphics texture verification disabled on streamed renderer")
            })?;
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut rows = 0;
            let mut row_bytes = 0;
            let mut total = 0;
            // SAFETY: validated shape and mip index, valid output parameters.
            unsafe {
                o.device.GetCopyableFootprints(
                    &crate::backing::texture_desc(shape),
                    mip,
                    1,
                    0,
                    Some(&mut footprint),
                    Some(&mut rows),
                    Some(&mut row_bytes),
                    Some(&mut total),
                );
            }
            let expected_rows = shape.format.block_rows(height).expect("bounded height");
            let expected_row_bytes = shape.format.row_bytes(width).expect("bounded width");
            if total > self.capacity || row_bytes != expected_row_bytes || rows != expected_rows {
                return Err(error(
                    "texture footprint exceeds staging or mismatches shape",
                ));
            }
            registry
                .submit_gpu_write(
                    handle,
                    Fence::new(QueueId::GRAPHICS, FenceSerial::new(self.next_serial())),
                )
                .map_err(error)?;
            // SAFETY: footprint fits retained staging; complete texture remains
            // pinned. Only this mip transitions; all mips return to COMMON.
            unsafe {
                let mut mapped = std::ptr::null_mut();
                upload_buffer
                    .Map(0, None, Some(&mut mapped))
                    .map_err(error)?;
                for row in 0..expected_rows as usize {
                    std::ptr::copy_nonoverlapping(
                        pixels.as_ptr().add(row * row_bytes as usize),
                        mapped.cast::<u8>().add(
                            footprint.Offset as usize + row * footprint.Footprint.RowPitch as usize,
                        ),
                        row_bytes as usize,
                    );
                }
                upload_buffer.Unmap(0, None);
                let texture = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(target),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: mip,
                    },
                };
                let upload = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(upload_buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: footprint,
                    },
                };
                let verify = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(verify_buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: footprint,
                    },
                };
                o.list.ResourceBarrier(&[mip_barrier(
                    target,
                    mip,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
                o.list.CopyTextureRegion(&texture, 0, 0, 0, &upload, None);
                o.list.ResourceBarrier(&[mip_barrier(
                    target,
                    mip,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                o.list.CopyTextureRegion(&verify, 0, 0, 0, &texture, None);
                o.list.ResourceBarrier(&[mip_barrier(
                    target,
                    mip,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            let serial = self.execute(registry)?;
            let o = self.objects.as_ref().expect("live renderer");
            let verify_buffer = o.verify.as_ref().expect("graphics verification");
            let identical = unsafe {
                let mut mapped = std::ptr::null_mut();
                verify_buffer
                    .Map(
                        0,
                        Some(&D3D12_RANGE {
                            Begin: 0,
                            End: total as usize,
                        }),
                        Some(&mut mapped),
                    )
                    .map_err(error)?;
                let equal = (0..height as usize).all(|row| {
                    let actual = std::slice::from_raw_parts(
                        mapped.cast::<u8>().add(
                            footprint.Offset as usize + row * footprint.Footprint.RowPitch as usize,
                        ),
                        row_bytes as usize,
                    );
                    actual == &pixels[row * row_bytes as usize..(row + 1) * row_bytes as usize]
                });
                verify_buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                equal
            };
            if !identical {
                return Err(error("texture mip readback mismatch"));
            }
            registry
                .complete_texture_mip(handle, mip, frame)
                .map_err(error)?;
            Ok(serial)
        })();
        if !self.in_flight {
            self.release(registry, handle)?;
        }
        result
    }

    pub fn draw_textured(
        &mut self,
        registry: &Registry,
        swap: &SwapChainProbe,
        request: TexturedDraw,
    ) -> Result<u64, DeviceError> {
        let TexturedDraw {
            geometry,
            texture,
            first_mip,
            vertices,
            expected_pixel,
        } = request;
        let bind_started = Instant::now();
        if self.in_flight
            || self
                .objects
                .as_ref()
                .expect("live renderer")
                .material
                .is_some()
        {
            return Err(error("material slot is still in use"));
        }
        registry.reader_ready(texture).map_err(error)?;
        registry.bind_descriptor(texture).map_err(error)?;
        if let Err(e) = registry.bind_command(texture) {
            registry.unbind_descriptor(texture).map_err(error)?;
            return Err(error(e));
        }
        let result = (|| {
            let record = registry.record(texture).map_err(error)?;
            let shape = record
                .texture
                .ok_or_else(|| error("material requires a texture"))?;
            if first_mip >= shape.mip_levels {
                return Err(error("invalid material mip"));
            }
            let required = shape.all_mips() & !((1 << first_mip) - 1);
            if registry.texture_mips(texture).map_err(error)? & required != required {
                return Err(error("material would sample uninitialized mips"));
            }
            let backing = record
                .backing
                .ok_or_else(|| error("material is not backed"))?;
            let lease = registry
                .with_backing(|p| p.lease(backing.0, backing.1))
                .map_err(error)?
                .map_err(error)?;
            let resource = lease.resource.clone();
            let o = self.objects.as_mut().expect("live renderer");
            let old = o.descriptors.get(0).expect("material slot").generation;
            let generation = o.descriptors.publish(0, texture.id, old).map_err(error)?;
            unsafe {
                o.device.CreateShaderResourceView(
                    &resource,
                    Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: match shape.format {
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
                                MostDetailedMip: first_mip,
                                MipLevels: shape.mip_levels - first_mip,
                                ..Default::default()
                            },
                        },
                    }),
                    o.srv_heap.GetCPUDescriptorHandleForHeapStart(),
                );
            }
            o.material = Some(TextureBinding {
                resource,
                _lease: lease,
                handle: texture,
                generation,
            });
            registry
                .submit_gpu_read(
                    texture,
                    Fence::new(QueueId::GRAPHICS, FenceSerial::new(self.next_serial())),
                )
                .map_err(error)?;
            self.last_timings.bind_ms = bind_started.elapsed().as_secs_f64() * 1000.0;
            self.draw(registry, geometry, swap, vertices, expected_pixel)
        })();
        if !self.in_flight {
            let o = self.objects.as_mut().expect("live renderer");
            if let Some(binding) = o.material.take() {
                o.descriptors.clear(0, binding.generation).map_err(error)?;
            }
            registry.unbind_command(texture).map_err(error)?;
            registry.unbind_descriptor(texture).map_err(error)?;
        }
        result
    }
}
