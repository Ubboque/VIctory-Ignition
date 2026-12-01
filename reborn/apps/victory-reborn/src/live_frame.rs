//! Versioned Reborn application ingress. This is not D3D12.X command decoding.
//! All resource addresses and frame boundaries come from the running guest.
use victory_reborn_loader::LoadedImage;
use victory_reborn_title_adapter::{
    BufferUsage, GuestRange, TitleBufferDesc, TitleDraw, TitleFormat, TitleResourceDesc,
    TitleResourceId, TitleTextureDesc,
};

pub const HEADER_BYTES: usize = 48;
pub const RESOURCE_BYTES: usize = 48;
pub const DRAW_BYTES: usize = 144;
pub const MAX_RESOURCES: usize = 16;
pub const MAX_DRAWS: usize = 64;
pub const MAX_FRAME_BYTES: u64 = 64 << 20;
#[derive(Debug)]
pub struct FrameResource {
    pub id: TitleResourceId,
    pub desc: TitleResourceDesc,
    pub guest: GuestRange,
}
#[derive(Debug)]
pub struct LiveFrame {
    pub serial: u64,
    pub resources: Vec<FrameResource>,
    pub draws: Vec<TitleDraw>,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("validated record"))
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("validated record"))
}
fn token(bytes: &[u8], at: usize) -> Result<TitleResourceId, String> {
    if u64_at(bytes, at) == 0 || u32_at(bytes, at + 12) != 0 {
        return Err("resource token has zero identity or reserved bits".into());
    }
    Ok(TitleResourceId {
        address: u64_at(bytes, at),
        generation: u32_at(bytes, at + 8),
    })
}
fn read(image: &LoadedImage, pointer: u64, count: usize, stride: usize) -> Result<&[u8], String> {
    let length = count.checked_mul(stride).ok_or("record length overflow")?;
    pointer
        .checked_add(length as u64)
        .ok_or("guest record address overflow")?;
    image.read(pointer, length).map_err(|e| e.to_string())
}

impl LiveFrame {
    pub fn read(image: &LoadedImage, args: [u64; 4], last_serial: u64) -> Result<Self, String> {
        if args[1] != HEADER_BYTES as u64 || args[2] != 1 || args[3] != 0 {
            return Err("SubmitFrame requires header_size=48, ABI version=1, flags=0; native D3D12.X is unsupported".into());
        }
        let header = read(image, args[0], 1, HEADER_BYTES)?;
        if &header[..4] != b"RBF1" || u32_at(header, 4) != 1 || u64_at(header, 40) != 0 {
            return Err("invalid Reborn frame header/version/reserved bits".into());
        }
        let serial = u64_at(header, 8);
        if serial != last_serial.checked_add(1).ok_or("frame serial overflow")? {
            return Err(format!("frame serial {serial} must follow {last_serial}"));
        }
        let resource_count = u32_at(header, 16) as usize;
        let draw_count = u32_at(header, 20) as usize;
        if !(1..=MAX_RESOURCES).contains(&resource_count) || !(1..=MAX_DRAWS).contains(&draw_count)
        {
            return Err("frame requires 1..16 resource declarations and 1..64 draws".into());
        }
        let mut resources = Vec::with_capacity(resource_count);
        let mut total_bytes = 0u64;
        for record in read(image, u64_at(header, 24), resource_count, RESOURCE_BYTES)?
            .as_chunks::<RESOURCE_BYTES>()
            .0
        {
            let id = TitleResourceId {
                address: u64_at(record, 0),
                generation: u32_at(record, 8),
            };
            if id.address == 0
                || resources
                    .iter()
                    .any(|r: &FrameResource| r.id.address == id.address)
            {
                return Err("zero/duplicate resource identity in frame".into());
            }
            let guest = GuestRange::new(u64_at(record, 16), u64_at(record, 24));
            if guest.length == 0 || guest.length > 16 << 20 {
                return Err("resource payload must contain 1 byte..16 MiB".into());
            }
            total_bytes = total_bytes
                .checked_add(guest.length)
                .ok_or("frame byte count overflow")?;
            if total_bytes > MAX_FRAME_BYTES {
                return Err("frame payload exceeds 64 MiB".into());
            }
            let desc = match u32_at(record, 12) {
                kind @ (1 | 2) => {
                    if u64_at(record, 32) != 0 || u64_at(record, 40) != 0 {
                        return Err("buffer texture fields must be zero".into());
                    }
                    let stride = if kind == 1 { 36 } else { 4 };
                    if !guest.length.is_multiple_of(stride) {
                        return Err("buffer length does not match vertex36/index32 ABI".into());
                    }
                    TitleResourceDesc::Buffer(TitleBufferDesc {
                        bytes: guest.length,
                        usage: if kind == 1 {
                            BufferUsage::Vertex
                        } else {
                            BufferUsage::Index
                        },
                    })
                }
                3 => {
                    if u32_at(record, 40) != 1 {
                        return Err("live frame v1 supports one fully initialized texture mip; arrays and progressive multi-mip declarations require another protocol version".into());
                    }
                    let texture = TitleTextureDesc {
                        width: u32_at(record, 32),
                        height: u32_at(record, 36),
                        mip_levels: 1,
                        array_size: 1,
                        samples: 1,
                        format: TitleFormat::from_dxgi(u32_at(record, 44)),
                    };
                    let shape = texture.validate().map_err(|e| e.to_string())?;
                    if shape.logical_bytes() != Some(guest.length) {
                        return Err("texture byte count differs from typed layout".into());
                    }
                    TitleResourceDesc::Texture2d(texture)
                }
                kind => return Err(format!("unsupported live resource kind {kind}")),
            };
            desc.validate().map_err(|e| e.to_string())?;
            // Validate range before any registry mutation, including cached IDs.
            read(image, guest.offset, guest.length as usize, 1)?;
            resources.push(FrameResource { id, desc, guest });
        }
        let mut draws = Vec::with_capacity(draw_count);
        for record in read(image, u64_at(header, 32), draw_count, DRAW_BYTES)?
            .as_chunks::<DRAW_BYTES>()
            .0
        {
            let vertex = token(record, 0)?;
            let index = token(record, 16)?;
            let texture = token(record, 32)?;
            for id in [vertex, index, texture] {
                if !resources.iter().any(|r| r.id == id) {
                    return Err(format!("draw references undeclared resource {id:?}"));
                }
            }
            if u32_at(record, 60) != 0 || u32_at(record, 56) > 1 || u32_at(record, 52) >= 8 {
                return Err("unsupported pipeline/flags/texture slot: v1 requires built-in textured pipeline, blend flag 0|1 and slot<8".into());
            }
            if draws.iter().any(|draw: &TitleDraw| {
                draw.texture_slot == u32_at(record, 52) && draw.texture != texture
            }) {
                return Err(
                    "one descriptor slot cannot bind different textures in the same frame".into(),
                );
            }
            if !resources
                .iter()
                .any(|r| r.id == texture && matches!(r.desc, TitleResourceDesc::Texture2d(_)))
            {
                return Err("draw texture identity is not a texture".into());
            }
            let mvp = std::array::from_fn(|i| f32::from_bits(u32_at(record, 64 + i * 4)));
            let tint = std::array::from_fn(|i| f32::from_bits(u32_at(record, 128 + i * 4)));
            if mvp.iter().chain(&tint).any(|v| !v.is_finite()) {
                return Err("non-finite draw constants".into());
            }
            let index_count = u32_at(record, 48);
            if index_count == 0 || !index_count.is_multiple_of(3) {
                return Err("index count must contain complete nonempty triangles".into());
            }
            let vertex_resource = resources.iter().find(|r| r.id == vertex).expect("declared");
            let index_resource = resources.iter().find(|r| r.id == index).expect("declared");
            if !matches!(
                vertex_resource.desc,
                TitleResourceDesc::Buffer(TitleBufferDesc {
                    usage: BufferUsage::Vertex,
                    ..
                })
            ) || !matches!(
                index_resource.desc,
                TitleResourceDesc::Buffer(TitleBufferDesc {
                    usage: BufferUsage::Index,
                    ..
                })
            ) {
                return Err("draw vertex/index resource kinds mismatch".into());
            }
            if u64::from(index_count) * 4 > index_resource.guest.length {
                return Err("draw index count exceeds guest-owned index buffer".into());
            }
            for index in read(image, index_resource.guest.offset, index_count as usize, 4)?
                .as_chunks::<4>()
                .0
            {
                if u64::from(u32_at(index, 0)) >= vertex_resource.guest.length / 36 {
                    return Err(
                        "draw index references a vertex outside guest-owned geometry".into(),
                    );
                }
            }
            draws.push(TitleDraw {
                vertex,
                index,
                texture,
                texture_slot: u32_at(record, 52),
                index_count,
                mvp,
                tint,
                transparent: u32_at(record, 56) == 1,
            });
        }
        Ok(Self {
            serial,
            resources,
            draws,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> LoadedImage {
        victory_reborn_loader::load_fixture(
            &victory_reborn_loader::fixture::live_execution_fixture_bytes(),
            10000,
        )
        .unwrap()
        .runtime()
        .image
        .clone()
    }
    fn args(image: &LoadedImage) -> [u64; 4] {
        [image.image_base + 0x3000, 48, 1, 0]
    }
    #[test]
    fn explicit_guest_resources_and_draws_parse_without_fixture_address_inference() {
        let image = image();
        let frame = LiveFrame::read(&image, args(&image), 0).unwrap();
        assert_eq!(frame.serial, 1);
        assert_eq!(frame.resources.len(), 3);
        assert_eq!(frame.draws[0].index_count, 3);
    }
    #[test]
    fn malformed_headers_and_replayed_frames_fail_before_native_work() {
        let mut image = image();
        let a = args(&image);
        assert!(LiveFrame::read(&image, [a[0], 48, 2, 0], 0).is_err());
        assert!(LiveFrame::read(&image, a, 1).is_err());
        image.write(a[0] + 16, &u32::MAX.to_le_bytes()).unwrap();
        assert!(LiveFrame::read(&image, a, 0).is_err());
        image.write(a[0] + 16, &3u32.to_le_bytes()).unwrap();
        image.write(a[0] + 24, &u64::MAX.to_le_bytes()).unwrap();
        assert!(LiveFrame::read(&image, a, 0).is_err());
    }
    #[test]
    fn invalid_geometry_texture_kind_and_slot_fail_in_parser() {
        let mut image = image();
        let a = args(&image);
        let base = image.image_base;
        image
            .write(base + 0x3350 + 48, &6u32.to_le_bytes())
            .unwrap();
        assert!(
            LiveFrame::read(&image, a, 0)
                .unwrap_err()
                .contains("exceeds")
        );
        image
            .write(base + 0x3350 + 48, &3u32.to_le_bytes())
            .unwrap();
        image.write(base + 0x30b0, &99u32.to_le_bytes()).unwrap();
        assert!(
            LiveFrame::read(&image, a, 0)
                .unwrap_err()
                .contains("outside")
        );
        image.write(base + 0x30b0, &0u32.to_le_bytes()).unwrap();
        image
            .write(base + 0x3350 + 52, &8u32.to_le_bytes())
            .unwrap();
        assert!(LiveFrame::read(&image, a, 0).is_err());
        image
            .write(base + 0x3350 + 52, &0u32.to_le_bytes())
            .unwrap();
        image
            .write(base + 0x3350 + 32, &1u64.to_le_bytes())
            .unwrap();
        assert!(
            LiveFrame::read(&image, a, 0)
                .unwrap_err()
                .contains("not a texture")
        );
    }
    #[test]
    fn conflicting_descriptor_aliases_are_rejected_but_consistent_reuse_is_valid() {
        let mut image = image();
        let a = args(&image);
        let base = image.image_base;
        let mut resources = image.read(base + 0x32c0, 144).unwrap().to_vec();
        let mut another = resources[96..144].to_vec();
        another[..8].copy_from_slice(&4u64.to_le_bytes());
        resources.extend_from_slice(&another);
        let mut draws = image.read(base + 0x3350, 144).unwrap().repeat(2);
        let (storage, _) = image.allocate_stack(4096).unwrap();
        image.write(storage, &resources).unwrap();
        image.write(storage + 256, &draws).unwrap();
        image.write(a[0] + 16, &4u32.to_le_bytes()).unwrap();
        image.write(a[0] + 20, &2u32.to_le_bytes()).unwrap();
        image.write(a[0] + 24, &storage.to_le_bytes()).unwrap();
        image
            .write(a[0] + 32, &(storage + 256).to_le_bytes())
            .unwrap();
        assert!(LiveFrame::read(&image, a, 0).is_ok());
        draws[144 + 32..144 + 40].copy_from_slice(&4u64.to_le_bytes());
        image.write(storage + 256, &draws).unwrap();
        assert!(
            LiveFrame::read(&image, a, 0)
                .unwrap_err()
                .contains("descriptor slot")
        );
        draws[144 + 52..144 + 56].copy_from_slice(&1u32.to_le_bytes());
        image.write(storage + 256, &draws).unwrap();
        assert!(LiveFrame::read(&image, a, 0).is_ok());
    }
}
