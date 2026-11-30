//! Command validation at the title-adapter boundary.
//!
//! The real D3D12.X adapter records calls into a command list; Reborn cannot
//! replay legacy host calls. This compact stream captures the invariants that
//! must survive translation: resource identity, descriptor kind, exact upload
//! sizes, mip readiness, index capacity, draw references and destruction. It is
//! intentionally independent of the renderer so the GPU fixture can map
//! accepted commands onto Reborn handles.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::AdapterError;
use crate::format::{TitleResourceDesc, TitleResourceId};
use crate::guest::GuestRange;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleResourceState {
    Common,
    CopyDest,
    CopySource,
    ShaderResource,
    RenderTarget,
    DepthWrite,
    VertexBuffer,
    IndexBuffer,
    IndirectArgument,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleDraw {
    pub vertex: TitleResourceId,
    pub index: TitleResourceId,
    pub texture: TitleResourceId,
    /// Explicit SRV slot for this draw. Two draws that sample different
    /// textures must not silently share one binding slot.
    pub texture_slot: u32,
    pub index_count: u32,
    pub mvp: [f32; 16],
    pub tint: [f32; 4],
    pub transparent: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TitleCommand {
    Create {
        id: TitleResourceId,
        desc: TitleResourceDesc,
    },
    Upload {
        id: TitleResourceId,
        mip: Option<u32>,
        guest: GuestRange,
    },
    Draw {
        vertex: TitleResourceId,
        index: TitleResourceId,
        texture: TitleResourceId,
        texture_slot: u32,
        index_count: u32,
        mvp: [f32; 16],
        tint: [f32; 4],
        transparent: bool,
    },
    /// Multiple draws share one translated submission. Each draw is validated
    /// against its own resources; no draw can bypass lifetime or readiness.
    DrawBatch {
        draws: Vec<TitleDraw>,
    },
    /// Records a required state transition. Reborn's renderer owns the physical
    /// D3D12 barrier, so this validates the declared title state and ordering;
    /// it never injects a duplicate legacy barrier into the command list.
    Barrier {
        id: TitleResourceId,
        before: TitleResourceState,
        after: TitleResourceState,
    },
    Destroy {
        id: TitleResourceId,
    },
    Present,
}

/// A validated command is the same command shape; validation proves identity
/// and lifetime, it does not invent a second command language.
pub type TranslatedCommand = TitleCommand;

#[derive(Clone, Debug)]
pub struct CommandTranslator {
    live: BTreeMap<TitleResourceId, TitleResourceDesc>,
    destroyed: BTreeSet<TitleResourceId>,
    uploaded: BTreeMap<TitleResourceId, u32>,
    ready_buffers: BTreeSet<TitleResourceId>,
    retired_generations: BTreeMap<u64, u32>,
    states: BTreeMap<TitleResourceId, TitleResourceState>,
    max_draws: usize,
    draw_count: usize,
}

impl Default for CommandTranslator {
    fn default() -> Self {
        Self::new(100_000)
    }
}

impl CommandTranslator {
    pub fn new(max_draws: usize) -> Self {
        Self {
            live: BTreeMap::new(),
            destroyed: BTreeSet::new(),
            uploaded: BTreeMap::new(),
            ready_buffers: BTreeSet::new(),
            retired_generations: BTreeMap::new(),
            states: BTreeMap::new(),
            max_draws,
            draw_count: 0,
        }
    }

    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    pub fn draw_count(&self) -> usize {
        self.draw_count
    }

    pub fn is_live(&self, id: TitleResourceId) -> bool {
        self.live.contains_key(&id)
    }

    /// Removes an accepted create after a downstream registry/table failure.
    /// A failed create must not leave a translator-only live identity.
    pub fn rollback_create(&mut self, id: TitleResourceId) -> bool {
        if self.live.remove(&id).is_some() {
            self.states.remove(&id);
            self.uploaded.remove(&id);
            self.ready_buffers.remove(&id);
            self.destroyed.remove(&id);
            true
        } else {
            false
        }
    }

    fn live_desc(&self, id: TitleResourceId) -> Result<TitleResourceDesc, AdapterError> {
        self.live.get(&id).copied().ok_or_else(|| {
            if self.destroyed.contains(&id) {
                AdapterError::ResourceDestroyed(id.address)
            } else {
                AdapterError::UnknownResource(id.address)
            }
        })
    }

    /// Records a completed, verified subresource upload. Call only after the
    /// transfer queue's readback verification has completed. Translation of an
    /// upload does not itself prove GPU publication.
    pub fn mark_upload_complete(
        &mut self,
        id: TitleResourceId,
        mip: Option<u32>,
    ) -> Result<(), AdapterError> {
        let desc = self.live_desc(id)?;
        match desc {
            TitleResourceDesc::Buffer(_) => {
                if mip.is_some() {
                    return Err(AdapterError::InvalidMip {
                        resource: id.address,
                        mip: mip.unwrap_or_default(),
                    });
                }
                self.ready_buffers.insert(id);
            }
            TitleResourceDesc::Texture2d(texture) => {
                let shape = texture.validate()?;
                let mip = mip.ok_or(AdapterError::InvalidMip {
                    resource: id.address,
                    mip: 0,
                })?;
                if mip >= shape.mip_levels {
                    return Err(AdapterError::InvalidMip {
                        resource: id.address,
                        mip,
                    });
                }
                let mask = self.uploaded.entry(id).or_insert(0);
                *mask |= 1 << mip;
            }
        }
        Ok(())
    }

    fn validate_upload(
        &self,
        id: TitleResourceId,
        mip: Option<u32>,
        guest: GuestRange,
    ) -> Result<(), AdapterError> {
        let desc = self.live_desc(id)?;
        if guest.length == 0 {
            return Err(AdapterError::GuestRange {
                offset: guest.offset,
                length: guest.length,
            });
        }
        match desc {
            TitleResourceDesc::Buffer(buffer) => {
                if mip.is_some() {
                    return Err(AdapterError::InvalidMip {
                        resource: id.address,
                        mip: mip.unwrap_or_default(),
                    });
                }
                if guest.length != buffer.bytes {
                    return Err(AdapterError::InvalidDescriptor(
                        "buffer upload must cover exactly the declared immutable buffer",
                    ));
                }
            }
            TitleResourceDesc::Texture2d(texture) => {
                let mip = mip.ok_or(AdapterError::InvalidMip {
                    resource: id.address,
                    mip: 0,
                })?;
                let shape = texture.validate()?;
                let expected = shape.mip_bytes(mip).ok_or(AdapterError::InvalidMip {
                    resource: id.address,
                    mip,
                })?;
                if guest.length != expected {
                    return Err(AdapterError::InvalidDescriptor(
                        "texture upload size does not match the declared mip layout",
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_draw(&mut self, draw: &TitleDraw) -> Result<(), AdapterError> {
        if draw.texture_slot >= 8 {
            return Err(AdapterError::InvalidDescriptor(
                "draw texture slot is outside the bounded adapter range",
            ));
        }
        self.live_desc(draw.vertex)?;
        let index_desc = self.live_desc(draw.index)?;
        let texture_desc = self.live_desc(draw.texture)?;
        if !self.ready_buffers.contains(&draw.vertex) {
            return Err(AdapterError::BufferNotReady(draw.vertex.address));
        }
        if !self.ready_buffers.contains(&draw.index) {
            return Err(AdapterError::BufferNotReady(draw.index.address));
        }
        if self.states.get(&draw.vertex) != Some(&TitleResourceState::VertexBuffer)
            || self.states.get(&draw.index) != Some(&TitleResourceState::IndexBuffer)
            || self.states.get(&draw.texture) != Some(&TitleResourceState::ShaderResource)
        {
            return Err(AdapterError::InvalidResourceState(
                "draw requires declared vertex/index/shader-resource states",
            ));
        }
        if !matches!(index_desc, TitleResourceDesc::Buffer(_))
            || !matches!(texture_desc, TitleResourceDesc::Texture2d(_))
        {
            return Err(AdapterError::InvalidDescriptor(
                "draw resources have the wrong descriptor kind",
            ));
        }
        if draw.index_count == 0 {
            return Err(AdapterError::InvalidDescriptor(
                "draw index count must be nonzero",
            ));
        }
        let TitleResourceDesc::Buffer(index_buffer) = index_desc else {
            return Err(AdapterError::InvalidDescriptor(
                "index title identity is not a buffer",
            ));
        };
        if u64::from(draw.index_count)
            .checked_mul(4)
            .is_none_or(|bytes| bytes > index_buffer.bytes)
        {
            return Err(AdapterError::InvalidDescriptor(
                "draw index count exceeds the index buffer",
            ));
        }
        let TitleResourceDesc::Texture2d(texture_shape) = texture_desc else {
            return Err(AdapterError::InvalidDescriptor(
                "texture title identity is not a texture",
            ));
        };
        let shape = texture_shape.validate()?;
        let ready = self.uploaded.get(&draw.texture).copied().unwrap_or(0);
        if ready & shape.all_mips() != shape.all_mips() {
            return Err(AdapterError::TextureNotReady(draw.texture.address));
        }
        Ok(())
    }

    fn check_draw_capacity(&self, draws: usize) -> Result<(), AdapterError> {
        if draws == 0 || self.draw_count.saturating_add(draws) > self.max_draws {
            return Err(AdapterError::DrawLimit);
        }
        Ok(())
    }

    pub fn translate(&mut self, command: &TitleCommand) -> Result<TranslatedCommand, AdapterError> {
        match command {
            TitleCommand::Create { id, desc } => {
                desc.validate()?;
                if self.live.contains_key(id) {
                    return Err(AdapterError::DuplicateResource(id.address));
                }
                if self
                    .retired_generations
                    .get(&id.address)
                    .is_some_and(|retired| id.generation <= *retired)
                {
                    return Err(AdapterError::StaleResourceGeneration {
                        address: id.address,
                        generation: id.generation,
                        retired: *self
                            .retired_generations
                            .get(&id.address)
                            .expect("checked above"),
                    });
                }
                if self.live.keys().any(|other| other.address == id.address) {
                    return Err(AdapterError::ResourceAddressInUse(id.address));
                }
                // A destroyed identity may be recreated only under a newer
                // generation. The old token remains dead and table rows must
                // have been removed before registration.
                self.destroyed.remove(id);
                self.uploaded.remove(id);
                self.ready_buffers.remove(id);
                self.live.insert(*id, *desc);
                self.states.insert(*id, TitleResourceState::Common);
                Ok(command.clone())
            }
            TitleCommand::Upload { id, mip, guest } => {
                self.validate_upload(*id, *mip, *guest)?;
                Ok(command.clone())
            }
            TitleCommand::Draw {
                vertex,
                index,
                texture,
                texture_slot,
                index_count,
                mvp,
                tint,
                transparent,
            } => {
                self.check_draw_capacity(1)?;
                self.validate_draw(&TitleDraw {
                    vertex: *vertex,
                    index: *index,
                    texture: *texture,
                    texture_slot: *texture_slot,
                    index_count: *index_count,
                    mvp: *mvp,
                    tint: *tint,
                    transparent: *transparent,
                })?;
                self.draw_count += 1;
                Ok(command.clone())
            }
            TitleCommand::DrawBatch { draws } => {
                if draws.is_empty() {
                    return Err(AdapterError::InvalidDescriptor("draw batch is empty"));
                }
                self.check_draw_capacity(draws.len())?;
                for draw in draws {
                    self.validate_draw(draw)?;
                }
                self.draw_count += draws.len();
                Ok(command.clone())
            }
            TitleCommand::Barrier { id, before, after } => {
                let current = self
                    .states
                    .get(id)
                    .copied()
                    .ok_or(AdapterError::UnknownResource(id.address))?;
                if current != *before {
                    return Err(AdapterError::InvalidDescriptor(
                        "barrier before-state does not match the recorded title state",
                    ));
                }
                if before == after {
                    return Err(AdapterError::InvalidDescriptor(
                        "barrier has no state transition",
                    ));
                }
                self.states.insert(*id, *after);
                Ok(command.clone())
            }
            TitleCommand::Destroy { id } => {
                self.live_desc(*id)?;
                self.live.remove(id);
                self.destroyed.insert(*id);
                self.retired_generations
                    .entry(id.address)
                    .and_modify(|generation| *generation = (*generation).max(id.generation))
                    .or_insert(id.generation);
                self.uploaded.remove(id);
                self.ready_buffers.remove(id);
                self.states.remove(id);
                Ok(command.clone())
            }
            TitleCommand::Present => Ok(command.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{BufferUsage, TitleBufferDesc, TitleFormat, TitleTextureDesc};

    const VERTEX: TitleResourceId = TitleResourceId::new(10);
    const INDEX: TitleResourceId = TitleResourceId::new(11);
    const TEXTURE: TitleResourceId = TitleResourceId::new(12);
    const TEXTURE_BYTES: u64 = 8 * 8 * 4;

    fn texture() -> TitleResourceDesc {
        TitleResourceDesc::Texture2d(TitleTextureDesc {
            width: 8,
            height: 8,
            mip_levels: 4,
            array_size: 1,
            samples: 1,
            format: TitleFormat::Rgba8Unorm,
        })
    }

    fn buffer(usage: BufferUsage, bytes: u64) -> TitleResourceDesc {
        TitleResourceDesc::Buffer(TitleBufferDesc { bytes, usage })
    }

    fn create_stream(translator: &mut CommandTranslator) {
        for (id, desc) in [
            (VERTEX, buffer(BufferUsage::Vertex, 64)),
            (INDEX, buffer(BufferUsage::Index, 64)),
            (TEXTURE, texture()),
        ] {
            translator
                .translate(&TitleCommand::Create { id, desc })
                .unwrap();
        }
    }

    fn mark_buffers_ready(translator: &mut CommandTranslator) {
        translator.mark_upload_complete(VERTEX, None).unwrap();
        translator.mark_upload_complete(INDEX, None).unwrap();
    }

    fn mark_draw_states(translator: &mut CommandTranslator) {
        for (id, after) in [
            (VERTEX, TitleResourceState::VertexBuffer),
            (INDEX, TitleResourceState::IndexBuffer),
            (TEXTURE, TitleResourceState::ShaderResource),
        ] {
            translator
                .translate(&TitleCommand::Barrier {
                    id,
                    before: TitleResourceState::Common,
                    after,
                })
                .unwrap();
        }
    }

    fn mark_texture_ready(translator: &mut CommandTranslator) {
        for mip in 0..4 {
            translator.mark_upload_complete(TEXTURE, Some(mip)).unwrap();
        }
    }

    fn prepare_draw(translator: &mut CommandTranslator) {
        mark_buffers_ready(translator);
        mark_draw_states(translator);
        mark_texture_ready(translator);
    }

    fn draw(index: TitleResourceId) -> TitleCommand {
        TitleCommand::Draw {
            vertex: VERTEX,
            index,
            texture: TEXTURE,
            texture_slot: 0,
            index_count: 3,
            mvp: [0.0; 16],
            tint: [1.0; 4],
            transparent: false,
        }
    }

    #[test]
    fn accepts_create_upload_draw_destroy_and_present() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        translator
            .translate(&TitleCommand::Upload {
                id: TEXTURE,
                mip: Some(0),
                guest: GuestRange::new(0x1000, TEXTURE_BYTES),
            })
            .unwrap();
        prepare_draw(&mut translator);
        translator.translate(&draw(INDEX)).unwrap();
        translator
            .translate(&TitleCommand::Destroy { id: INDEX })
            .unwrap();
        assert!(!translator.is_live(INDEX));
        assert_eq!(translator.draw_count(), 1);
        assert_eq!(
            translator.translate(&TitleCommand::Present).unwrap(),
            TranslatedCommand::Present
        );
    }

    #[test]
    fn duplicate_and_unknown_resources_fail_closed() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        assert_eq!(
            translator
                .translate(&TitleCommand::Create {
                    id: VERTEX,
                    desc: buffer(BufferUsage::Vertex, 64)
                })
                .unwrap_err(),
            AdapterError::DuplicateResource(VERTEX.address)
        );
        assert_eq!(
            translator
                .translate(&draw(TitleResourceId::new(99)))
                .unwrap_err(),
            AdapterError::UnknownResource(99)
        );
    }

    #[test]
    fn destroyed_resource_cannot_be_drawn_or_destroyed_again() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        translator
            .translate(&TitleCommand::Destroy { id: INDEX })
            .unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.address)
        );
        assert_eq!(
            translator
                .translate(&TitleCommand::Destroy { id: INDEX })
                .unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.address)
        );
    }

    #[test]
    fn destroyed_identity_can_be_recreated_but_not_drawn_while_absent() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        translator
            .translate(&TitleCommand::Destroy { id: INDEX })
            .unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.address)
        );
        let next_index = INDEX.next();
        translator
            .translate(&TitleCommand::Create {
                id: next_index,
                desc: buffer(BufferUsage::Index, 64),
            })
            .unwrap();
        translator.mark_upload_complete(next_index, None).unwrap();
        translator
            .translate(&TitleCommand::Barrier {
                id: next_index,
                before: TitleResourceState::Common,
                after: TitleResourceState::IndexBuffer,
            })
            .unwrap();
        translator.translate(&draw(next_index)).unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.address)
        );
    }

    #[test]
    fn mip_and_draw_bounds_are_checked() {
        let mut translator = CommandTranslator::new(1);
        create_stream(&mut translator);
        assert!(matches!(
            translator.translate(&TitleCommand::Upload {
                id: TEXTURE,
                mip: Some(4),
                guest: GuestRange::new(0x1000, TEXTURE_BYTES)
            }),
            Err(AdapterError::InvalidMip { .. })
        ));
        prepare_draw(&mut translator);
        translator.translate(&draw(INDEX)).unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::DrawLimit
        );
    }

    #[test]
    fn resource_kind_empty_guest_and_exact_upload_sizes_are_enforced() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        assert!(matches!(
            translator.translate(&TitleCommand::Upload {
                id: VERTEX,
                mip: Some(0),
                guest: GuestRange::new(0x1000, 4)
            }),
            Err(AdapterError::InvalidMip { .. })
        ));
        assert!(matches!(
            translator.translate(&TitleCommand::Upload {
                id: TEXTURE,
                mip: Some(0),
                guest: GuestRange::new(0x1000, 0)
            }),
            Err(AdapterError::GuestRange { .. })
        ));
        assert!(matches!(
            translator.translate(&TitleCommand::Upload {
                id: TEXTURE,
                mip: Some(0),
                guest: GuestRange::new(0x1000, 4)
            }),
            Err(AdapterError::InvalidDescriptor(_))
        ));
        assert!(matches!(
            translator.translate(&TitleCommand::Upload {
                id: INDEX,
                mip: None,
                guest: GuestRange::new(0x1000, 4)
            }),
            Err(AdapterError::InvalidDescriptor(_))
        ));
    }

    #[test]
    fn draw_requires_the_entire_verified_texture_chain() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        mark_buffers_ready(&mut translator);
        mark_draw_states(&mut translator);
        translator.mark_upload_complete(TEXTURE, Some(0)).unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::TextureNotReady(TEXTURE.address)
        );
        mark_texture_ready(&mut translator);
        translator.translate(&draw(INDEX)).unwrap();
    }

    #[test]
    fn draw_batches_validate_every_draw_and_barriers_track_title_state() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        let one = TitleDraw {
            vertex: VERTEX,
            index: INDEX,
            texture: TEXTURE,
            texture_slot: 0,
            index_count: 3,
            mvp: [0.0; 16],
            tint: [1.0; 4],
            transparent: false,
        };
        translator
            .translate(&TitleCommand::DrawBatch {
                draws: vec![one, one],
            })
            .unwrap();
        assert_eq!(translator.draw_count(), 2);
        assert!(matches!(
            translator.translate(&TitleCommand::Barrier {
                id: TEXTURE,
                before: TitleResourceState::Common,
                after: TitleResourceState::Present,
            }),
            Err(AdapterError::InvalidDescriptor(_))
        ));
        assert!(matches!(
            translator.translate(&TitleCommand::DrawBatch { draws: vec![] }),
            Err(AdapterError::InvalidDescriptor(_))
        ));
    }

    #[test]
    fn a_destroyed_token_cannot_be_resurrected_without_a_new_generation() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        translator
            .translate(&TitleCommand::Destroy { id: INDEX })
            .unwrap();
        assert_eq!(
            translator
                .translate(&TitleCommand::Create {
                    id: INDEX,
                    desc: buffer(BufferUsage::Index, 64),
                })
                .unwrap_err(),
            AdapterError::StaleResourceGeneration {
                address: INDEX.address,
                generation: INDEX.generation,
                retired: INDEX.generation,
            }
        );
    }

    #[test]
    fn a_failed_downstream_create_can_be_rolled_back() {
        let mut translator = CommandTranslator::new(4);
        let id = TitleResourceId::new(90);
        translator
            .translate(&TitleCommand::Create {
                id,
                desc: buffer(BufferUsage::Vertex, 16),
            })
            .unwrap();
        assert!(translator.is_live(id));
        assert!(translator.rollback_create(id));
        assert!(!translator.is_live(id));
        translator
            .translate(&TitleCommand::Create {
                id,
                desc: buffer(BufferUsage::Vertex, 16),
            })
            .unwrap();
    }

    #[test]
    fn a_draw_requires_uploaded_geometry_and_declared_states() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        mark_texture_ready(&mut translator);
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::BufferNotReady(VERTEX.address)
        );
        mark_buffers_ready(&mut translator);
        assert!(matches!(
            translator.translate(&draw(INDEX)),
            Err(AdapterError::InvalidResourceState(_))
        ));
        mark_draw_states(&mut translator);
        translator.translate(&draw(INDEX)).unwrap();
    }

    #[test]
    fn texture_slots_are_explicit_and_bounded() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        let mut command = draw(INDEX);
        if let TitleCommand::Draw { texture_slot, .. } = &mut command {
            *texture_slot = 8;
        }
        assert!(matches!(
            translator.translate(&command),
            Err(AdapterError::InvalidDescriptor(_))
        ));
        if let TitleCommand::Draw { texture_slot, .. } = &mut command {
            *texture_slot = 1;
        }
        translator.translate(&command).unwrap();
    }

    #[test]
    fn draw_cannot_exceed_the_index_buffer() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        prepare_draw(&mut translator);
        let mut command = draw(INDEX);
        if let TitleCommand::Draw { index_count, .. } = &mut command {
            *index_count = 17;
        }
        assert!(matches!(
            translator.translate(&command),
            Err(AdapterError::InvalidDescriptor(_))
        ));
    }
}
