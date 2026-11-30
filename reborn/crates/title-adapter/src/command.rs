//! Command validation at the title-adapter boundary.
//!
//! The real D3D12.X adapter records calls into a command list; Reborn cannot
//! replay legacy host calls. This compact stream captures the invariants that
//! must survive translation: resource identity, descriptor kind, mip validity,
//! draw references and destruction. It is intentionally independent of the
//! renderer so the GPU fixture can map accepted commands onto Reborn handles.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::AdapterError;
use crate::format::{TitleResourceDesc, TitleResourceId};
use crate::guest::GuestRange;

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
        index_count: u32,
        mvp: [f32; 16],
        tint: [f32; 4],
        transparent: bool,
    },
    Destroy {
        id: TitleResourceId,
    },
    Present,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranslatedCommand {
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
        index_count: u32,
        mvp: [f32; 16],
        tint: [f32; 4],
        transparent: bool,
    },
    Destroy {
        id: TitleResourceId,
    },
    Present,
}

#[derive(Clone, Debug)]
pub struct CommandTranslator {
    live: BTreeMap<TitleResourceId, TitleResourceDesc>,
    seen: BTreeSet<TitleResourceId>,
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
            seen: BTreeSet::new(),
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

    pub fn translate(&mut self, command: &TitleCommand) -> Result<TranslatedCommand, AdapterError> {
        match command {
            TitleCommand::Create { id, desc } => {
                desc.validate()?;
                if self.seen.contains(id) {
                    return Err(AdapterError::DuplicateResource(id.0));
                }
                self.seen.insert(*id);
                self.live.insert(*id, *desc);
                Ok(TranslatedCommand::Create {
                    id: *id,
                    desc: *desc,
                })
            }
            TitleCommand::Upload { id, mip, guest } => {
                let desc = self
                    .live
                    .get(id)
                    .ok_or(AdapterError::UnknownResource(id.0))?;
                if guest.length == 0 {
                    return Err(AdapterError::GuestRange {
                        offset: guest.offset,
                        length: guest.length,
                    });
                }
                match desc {
                    TitleResourceDesc::Buffer(_) if mip.is_some() => {
                        return Err(AdapterError::InvalidMip {
                            resource: id.0,
                            mip: mip.unwrap_or_default(),
                        });
                    }
                    TitleResourceDesc::Texture2d(texture) => {
                        let mip = mip.ok_or(AdapterError::InvalidMip {
                            resource: id.0,
                            mip: 0,
                        })?;
                        let shape = texture.validate()?;
                        if mip >= shape.mip_levels {
                            return Err(AdapterError::InvalidMip {
                                resource: id.0,
                                mip,
                            });
                        }
                    }
                    TitleResourceDesc::Buffer(_) => {}
                }
                Ok(TranslatedCommand::Upload {
                    id: *id,
                    mip: *mip,
                    guest: *guest,
                })
            }
            TitleCommand::Draw {
                vertex,
                index,
                texture,
                index_count,
                mvp,
                tint,
                transparent,
            } => {
                for id in [vertex, index, texture] {
                    if !self.live.contains_key(id) {
                        return Err(if self.seen.contains(id) {
                            AdapterError::ResourceDestroyed(id.0)
                        } else {
                            AdapterError::UnknownResource(id.0)
                        });
                    }
                }
                if !matches!(self.live.get(vertex), Some(TitleResourceDesc::Buffer(_)))
                    || !matches!(self.live.get(index), Some(TitleResourceDesc::Buffer(_)))
                    || !matches!(
                        self.live.get(texture),
                        Some(TitleResourceDesc::Texture2d(_))
                    )
                {
                    return Err(AdapterError::InvalidDescriptor(
                        "draw resources have the wrong descriptor kind",
                    ));
                }
                if *index_count == 0 {
                    return Err(AdapterError::InvalidDescriptor(
                        "draw index count must be nonzero",
                    ));
                }
                if self.draw_count >= self.max_draws {
                    return Err(AdapterError::DrawLimit);
                }
                self.draw_count += 1;
                Ok(TranslatedCommand::Draw {
                    vertex: *vertex,
                    index: *index,
                    texture: *texture,
                    index_count: *index_count,
                    mvp: *mvp,
                    tint: *tint,
                    transparent: *transparent,
                })
            }
            TitleCommand::Destroy { id } => {
                if !self.live.contains_key(id) {
                    return Err(if self.seen.contains(id) {
                        AdapterError::ResourceDestroyed(id.0)
                    } else {
                        AdapterError::UnknownResource(id.0)
                    });
                }
                self.live.remove(id);
                Ok(TranslatedCommand::Destroy { id: *id })
            }
            TitleCommand::Present => Ok(TranslatedCommand::Present),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{BufferUsage, TitleBufferDesc, TitleFormat, TitleTextureDesc};

    const VERTEX: TitleResourceId = TitleResourceId(10);
    const INDEX: TitleResourceId = TitleResourceId(11);
    const TEXTURE: TitleResourceId = TitleResourceId(12);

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

    fn buffer(usage: BufferUsage) -> TitleResourceDesc {
        TitleResourceDesc::Buffer(TitleBufferDesc { bytes: 64, usage })
    }

    fn create_stream(translator: &mut CommandTranslator) {
        for (id, desc) in [
            (VERTEX, buffer(BufferUsage::Vertex)),
            (INDEX, buffer(BufferUsage::Index)),
            (TEXTURE, texture()),
        ] {
            translator
                .translate(&TitleCommand::Create { id, desc })
                .unwrap();
        }
    }

    fn draw(index: TitleResourceId) -> TitleCommand {
        TitleCommand::Draw {
            vertex: VERTEX,
            index,
            texture: TEXTURE,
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
                guest: GuestRange::new(0x1000, 4),
            })
            .unwrap();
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
                    desc: buffer(BufferUsage::Vertex)
                })
                .unwrap_err(),
            AdapterError::DuplicateResource(VERTEX.0)
        );
        assert_eq!(
            translator
                .translate(&draw(TitleResourceId(99)))
                .unwrap_err(),
            AdapterError::UnknownResource(99)
        );
    }

    #[test]
    fn destroyed_resource_cannot_be_drawn_or_destroyed_again() {
        let mut translator = CommandTranslator::new(4);
        create_stream(&mut translator);
        translator
            .translate(&TitleCommand::Destroy { id: INDEX })
            .unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.0)
        );
        assert_eq!(
            translator
                .translate(&TitleCommand::Destroy { id: INDEX })
                .unwrap_err(),
            AdapterError::ResourceDestroyed(INDEX.0)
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
                guest: GuestRange::new(0x1000, 4)
            }),
            Err(AdapterError::InvalidMip { .. })
        ));
        translator.translate(&draw(INDEX)).unwrap();
        assert_eq!(
            translator.translate(&draw(INDEX)).unwrap_err(),
            AdapterError::DrawLimit
        );
    }

    #[test]
    fn resource_kind_and_empty_guest_are_rejected() {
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
    }
}
