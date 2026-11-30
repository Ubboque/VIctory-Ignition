//! Title-facing resource descriptions and the conservative Reborn format map.
//!
//! The legacy console runtime describes textures with DXGI-format numbers,
//! dimensions, mip count, array size and swizzle. Reborn has native 2D paths
//! for RGBA8/RGBA16F, BC1/BC3/BC7 and sampled D32. Descriptions outside that
//! subset (including arrays, MSAA and BGRA) are rejected at the adapter
//! boundary instead of being silently reinterpreted.

use victory_reborn_core::resource::{Texture2d, TextureFormat};

use crate::error::AdapterError;

pub const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
pub const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
pub const DXGI_FORMAT_D32_FLOAT: u32 = 40;
pub const DXGI_FORMAT_BC1_UNORM: u32 = 71;
pub const DXGI_FORMAT_BC3_UNORM: u32 = 77;
pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub const DXGI_FORMAT_BC7_UNORM: u32 = 98;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleFormat {
    Rgba8Unorm,
    Bgra8Unorm,
    Bc1Unorm,
    Bc3Unorm,
    Bc7Unorm,
    Rgba16Float,
    D32Float,
    Unknown(u32),
}

impl TitleFormat {
    pub const fn from_dxgi(value: u32) -> Self {
        match value {
            DXGI_FORMAT_R8G8B8A8_UNORM => Self::Rgba8Unorm,
            DXGI_FORMAT_B8G8R8A8_UNORM => Self::Bgra8Unorm,
            DXGI_FORMAT_BC1_UNORM => Self::Bc1Unorm,
            DXGI_FORMAT_BC3_UNORM => Self::Bc3Unorm,
            DXGI_FORMAT_BC7_UNORM => Self::Bc7Unorm,
            DXGI_FORMAT_R16G16B16A16_FLOAT => Self::Rgba16Float,
            DXGI_FORMAT_D32_FLOAT => Self::D32Float,
            other => Self::Unknown(other),
        }
    }

    pub const fn dxgi(self) -> u32 {
        match self {
            Self::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
            Self::Bgra8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
            Self::Bc1Unorm => DXGI_FORMAT_BC1_UNORM,
            Self::Bc3Unorm => DXGI_FORMAT_BC3_UNORM,
            Self::Bc7Unorm => DXGI_FORMAT_BC7_UNORM,
            Self::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
            Self::D32Float => DXGI_FORMAT_D32_FLOAT,
            Self::Unknown(value) => value,
        }
    }

    /// Formats with a real typed upload and sample path. Block data stays
    /// native; nothing is silently decoded or relabelled. D32_FLOAT is a
    /// single-sample sampled depth resource, not a render-target attachment.
    pub const fn reborn_format(self) -> Option<TextureFormat> {
        match self {
            Self::Rgba8Unorm => Some(TextureFormat::Rgba8Unorm),
            Self::Rgba16Float => Some(TextureFormat::Rgba16Float),
            Self::Bc1Unorm => Some(TextureFormat::Bc1Unorm),
            Self::Bc3Unorm => Some(TextureFormat::Bc3Unorm),
            Self::Bc7Unorm => Some(TextureFormat::Bc7Unorm),
            Self::D32Float => Some(TextureFormat::Depth32Float),
            Self::Bgra8Unorm | Self::Unknown(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferUsage {
    Vertex,
    Index,
    Constant,
    Readback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TitleBufferDesc {
    pub bytes: u64,
    pub usage: BufferUsage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TitleTextureDesc {
    pub width: u32,
    pub height: u32,
    /// Zero means the full chain, matching the legacy description convention.
    pub mip_levels: u32,
    pub array_size: u32,
    pub samples: u32,
    pub format: TitleFormat,
}

impl TitleTextureDesc {
    pub fn validate(self) -> Result<Texture2d, AdapterError> {
        if self.width == 0 || self.height == 0 {
            return Err(AdapterError::InvalidDescriptor(
                "texture dimensions must be nonzero",
            ));
        }
        if self.array_size != 1 {
            return Err(AdapterError::InvalidDescriptor(
                "texture arrays are not supported by the current Reborn path",
            ));
        }
        if self.samples > 1 {
            return Err(AdapterError::InvalidDescriptor(
                "multisampled title textures are not supported",
            ));
        }
        let format = self
            .format
            .reborn_format()
            .ok_or(AdapterError::UnsupportedFormat(self.format.dxgi()))?;
        if self.width > 4096
            || self.height > 4096
            || self.width.max(self.height).max(1).leading_zeros() == 0
        {
            return Err(AdapterError::InvalidDescriptor(
                "texture dimensions exceed the current backend",
            ));
        }
        let mips = if self.mip_levels == 0 {
            32 - self.width.max(self.height).max(1).leading_zeros()
        } else {
            self.mip_levels
        };
        let shape = Texture2d {
            width: self.width,
            height: self.height,
            mip_levels: mips,
            format,
        };
        if !shape.validate() {
            return Err(AdapterError::InvalidDescriptor(
                "texture mip chain is not a valid Reborn texture",
            ));
        }
        Ok(shape)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleResourceDesc {
    Buffer(TitleBufferDesc),
    Texture2d(TitleTextureDesc),
}

impl TitleResourceDesc {
    pub fn validate(self) -> Result<(), AdapterError> {
        match self {
            Self::Buffer(buffer) => {
                if buffer.bytes == 0 || buffer.bytes > 256 * 1024 * 1024 {
                    return Err(AdapterError::InvalidDescriptor(
                        "buffer size is zero or exceeds the adapter limit",
                    ));
                }
            }
            Self::Texture2d(texture) => {
                texture.validate()?;
            }
        }
        Ok(())
    }

    pub fn texture_shape(self) -> Option<Texture2d> {
        match self {
            Self::Texture2d(texture) => texture.validate().ok(),
            Self::Buffer(_) => None,
        }
    }

    pub fn mip_count(self) -> Option<u32> {
        self.texture_shape().map(|shape| shape.mip_levels)
    }

    pub fn buffer_bytes(self) -> Option<u64> {
        match self {
            Self::Buffer(buffer) => Some(buffer.bytes),
            Self::Texture2d(_) => None,
        }
    }
}

/// A title resource token, not a bare address. A title may reuse a guest
/// address after retirement; the generation makes an old token stale even when
/// the address is live again.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TitleResourceId {
    pub address: u64,
    pub generation: u32,
}

impl TitleResourceId {
    pub const fn new(address: u64) -> Self {
        Self {
            address,
            generation: 0,
        }
    }

    pub const fn next(self) -> Self {
        Self {
            address: self.address,
            generation: self.generation.saturating_add(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(format: TitleFormat) -> TitleTextureDesc {
        TitleTextureDesc {
            width: 64,
            height: 32,
            mip_levels: 0,
            array_size: 1,
            samples: 1,
            format,
        }
    }

    #[test]
    fn rgba_texture_maps_to_an_existing_reborn_shape() {
        let shape = texture(TitleFormat::Rgba8Unorm).validate().unwrap();
        assert_eq!(
            shape,
            Texture2d {
                width: 64,
                height: 32,
                mip_levels: 7,
                format: TextureFormat::Rgba8Unorm
            }
        );
        assert_eq!(
            TitleResourceDesc::Texture2d(texture(TitleFormat::Rgba8Unorm))
                .mip_count()
                .unwrap(),
            7
        );
    }

    #[test]
    fn native_block_and_depth_formats_are_accepted_and_unknowns_fail_closed() {
        let bc1 = texture(TitleFormat::Bc1Unorm).validate().unwrap();
        assert_eq!(bc1.format, TextureFormat::Bc1Unorm);
        // 64x32 down to 1x1: 1024+256+64+16+8+8+8 block bytes.
        assert_eq!(bc1.logical_bytes(), Some(1384));
        assert_eq!(
            texture(TitleFormat::Bc3Unorm).validate().unwrap().format,
            TextureFormat::Bc3Unorm
        );
        assert_eq!(
            texture(TitleFormat::Bc7Unorm).validate().unwrap().format,
            TextureFormat::Bc7Unorm
        );
        assert_eq!(
            texture(TitleFormat::Rgba16Float).validate().unwrap().format,
            TextureFormat::Rgba16Float
        );
        assert_eq!(
            texture(TitleFormat::D32Float).validate().unwrap().format,
            TextureFormat::Depth32Float
        );
        for format in [TitleFormat::Bgra8Unorm, TitleFormat::Unknown(123)] {
            assert!(matches!(
                texture(format).validate(),
                Err(AdapterError::UnsupportedFormat(_))
            ));
        }
        let mut array = texture(TitleFormat::Rgba8Unorm);
        array.array_size = 2;
        assert!(array.validate().is_err());
        let mut msaa = texture(TitleFormat::Rgba8Unorm);
        msaa.samples = 4;
        assert!(msaa.validate().is_err());
    }

    #[test]
    fn buffer_limits_are_bounded() {
        assert!(
            TitleResourceDesc::Buffer(TitleBufferDesc {
                bytes: 0,
                usage: BufferUsage::Vertex
            })
            .validate()
            .is_err()
        );
        assert!(
            TitleResourceDesc::Buffer(TitleBufferDesc {
                bytes: 256 * 1024 * 1024 + 1,
                usage: BufferUsage::Index
            })
            .validate()
            .is_err()
        );
    }
}
