//! Generated immutable material assets. Stores handles and counters, never a
//! second backing/authority registry or permanent CPU copies of textures.
use victory_reborn_core::{FrameId, ResourceId, resource::Texture2d};
use victory_reborn_d3d12::{D3dBackingProvider, scene::SceneRenderer};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};
type Registry = UnifiedRegistry<D3dBackingProvider>;
pub const SHAPE: Texture2d = Texture2d {
    width: 128,
    height: 128,
    mip_levels: 8,
};
pub const SHADER: &str = r#"
Texture2D<float4> albedo : register(t0);
SamplerState pointSampler : register(s0);
struct Input { float2 position : POSITION; float4 color : COLOR; };
struct Varying { float4 position : SV_Position; float4 color : COLOR; float2 uv : TEXCOORD; };
Varying vs_main(Input v) { Varying o; o.position = float4(v.position, 0, 1); o.color = v.color; o.uv = v.position * 0.5 + 0.5; return o; }
float4 ps_main(Varying v) : SV_Target { return v.color * albedo.SampleLevel(pointSampler, v.uv, 0); }
"#;

pub fn texel(zone: usize, mip: u32, x: u32, y: u32) -> [u8; 4] {
    let asset = (zone / 2) as u8;
    let mut pixel = [
        240 - asset * 16,
        112 + mip as u8 * 16,
        224 - mip as u8 * 16,
        255,
    ];
    if (x / 4 + y / 4) % 2 == 1 {
        for channel in &mut pixel[..3] {
            *channel /= 2;
        }
    }
    pixel
}

fn pixels(zone: usize, mip: u32) -> Vec<u8> {
    let (width, height) = SHAPE.dimensions(mip).expect("valid generated mip");
    let mut bytes = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            bytes.extend_from_slice(&texel(zone, mip, x, y));
        }
    }
    bytes
}

pub struct TextureAssets {
    pub handles: Vec<ResourceHandle>,
    pub uploads: u64,
    pub views: u64,
    pub withdrawals: u64,
}

impl TextureAssets {
    pub fn new(registry: &Registry, zones: usize) -> Result<Self, Box<dyn std::error::Error>> {
        let handles = (0..zones)
            .map(|index| {
                registry.declare_texture_with_id(ResourceId::new(60_000 + index as u64), SHAPE)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            handles,
            uploads: 0,
            views: 0,
            withdrawals: 0,
        })
    }

    pub fn advance(
        &mut self,
        registry: &Registry,
        renderer: &mut SceneRenderer,
        index: usize,
        frame: FrameId,
        resident_cap: u64,
        available: u64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let handle = self.handles[index];
        if registry.record(handle)?.backing.is_none() {
            let mate = self.handles[index ^ 1];
            let record = registry.record(mate)?;
            if record.backing.is_some()
                && record.backing_owner.is_none()
                && registry.texture_mips(mate)? != 0
            {
                registry.publish_view(handle, mate, 0, frame)?;
                self.views += 1;
            } else if registry.ledger(0).committed + SHAPE.logical_bytes().expect("valid shape")
                > resident_cap
                || available < SHAPE.logical_bytes().expect("valid shape")
            {
                return Err("texture cannot be admitted within memory/residency bounds".into());
            }
        }
        let record = registry.record(handle)?;
        let owner = record
            .backing_owner
            .and_then(|id| self.handles.iter().copied().find(|h| h.id == id))
            .unwrap_or(handle);
        let mask = if registry.record(owner)?.backing.is_some() {
            registry.texture_mips(owner)?
        } else {
            0
        };
        if let Some(mip) = (0..SHAPE.mip_levels)
            .rev()
            .find(|mip| mask & (1 << mip) == 0)
        {
            renderer.upload_texture_mip(registry, owner, frame, mip, &pixels(index, mip))?;
            self.uploads += 1;
            println!(
                "texture_mip_uploaded_frame={} resource={} mip={} logical_bytes={} class=measured source=verified-gpu-texture-upload",
                frame.get(),
                owner.id.get(),
                mip,
                pixels_len(mip)
            );
        }
        Ok(())
    }

    pub fn first_mip(
        &self,
        registry: &Registry,
        index: usize,
    ) -> Result<u32, Box<dyn std::error::Error>> {
        let mask = registry.texture_mips(self.handles[index])?;
        (0..SHAPE.mip_levels)
            .find(|mip| mask & (1 << mip) != 0)
            .ok_or_else(|| "texture has no initialized mip".into())
    }

    pub fn expected_pixel(
        &self,
        registry: &Registry,
        index: usize,
        tint: [u8; 4],
    ) -> Result<[u8; 4], Box<dyn std::error::Error>> {
        let mip = self.first_mip(registry, index)?;
        let (width, height) = SHAPE.dimensions(mip).expect("valid sampled mip");
        let sampled = texel(index, mip, width / 2, (height / 2).saturating_sub(1));
        Ok(std::array::from_fn(|i| {
            ((u32::from(tint[i]) * u32::from(sampled[i]) + 127) / 255) as u8
        }))
    }
}

fn pixels_len(mip: u32) -> usize {
    let (w, h) = SHAPE.dimensions(mip).expect("valid mip");
    w as usize * h as usize * 4
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_mips_match_shape_and_preserve_shared_asset_identity() {
        for mip in 0..SHAPE.mip_levels {
            assert_eq!(pixels(0, mip).len(), pixels_len(mip));
            assert_eq!(pixels(0, mip), pixels(1, mip));
            assert_ne!(pixels(0, mip), pixels(2, mip));
        }
        assert_ne!(texel(0, 0, 0, 0), texel(0, 0, 4, 0));
    }
}
