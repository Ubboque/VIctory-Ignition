//! Device-independent resource shape. No objects, bytes, locks or allocations.

/// Formats the native 2D texture path can describe and upload. BC1/BC3/BC7
/// are four-by-four block formats; D32_FLOAT is a single-sample depth format.
/// Every other format is rejected before a registry row exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureFormat {
    Rgba8Unorm,
    Rgba16Float,
    Bc1Unorm,
    Bc3Unorm,
    Bc7Unorm,
    Depth32Float,
}

impl TextureFormat {
    pub const fn block_extent(self) -> (u32, u32) {
        match self {
            Self::Rgba8Unorm | Self::Rgba16Float | Self::Depth32Float => (1, 1),
            Self::Bc1Unorm | Self::Bc3Unorm | Self::Bc7Unorm => (4, 4),
        }
    }

    pub const fn bytes_per_block(self) -> u32 {
        match self {
            Self::Rgba8Unorm | Self::Depth32Float => 4,
            Self::Rgba16Float => 8,
            Self::Bc1Unorm => 8,
            Self::Bc3Unorm | Self::Bc7Unorm => 16,
        }
    }

    pub const fn is_block_compressed(self) -> bool {
        matches!(self, Self::Bc1Unorm | Self::Bc3Unorm | Self::Bc7Unorm)
    }

    pub const fn is_depth(self) -> bool {
        matches!(self, Self::Depth32Float)
    }

    pub fn row_bytes(self, width: u32) -> Option<u64> {
        let (block_width, _) = self.block_extent();
        let blocks = width.checked_add(block_width - 1)? / block_width;
        u64::from(blocks).checked_mul(u64::from(self.bytes_per_block()))
    }

    pub fn block_rows(self, height: u32) -> Option<u32> {
        let (_, block_height) = self.block_extent();
        height
            .checked_add(block_height - 1)
            .map(|v| v / block_height)
    }

    pub fn mip_bytes(self, width: u32, height: u32) -> Option<u64> {
        self.row_bytes(width)?
            .checked_mul(u64::from(self.block_rows(height)?))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Texture2d {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub format: TextureFormat,
}

impl Texture2d {
    pub fn validate(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.width <= 4096
            && self.height <= 4096
            && self.mip_levels > 0
            && self.mip_levels <= 13
            && self.mip_levels <= 32 - self.width.max(self.height).leading_zeros()
    }

    pub fn dimensions(self, mip: u32) -> Option<(u32, u32)> {
        if !self.validate() || mip >= self.mip_levels {
            return None;
        }
        Some(((self.width >> mip).max(1), (self.height >> mip).max(1)))
    }

    pub fn logical_bytes(self) -> Option<u64> {
        if !self.validate() {
            return None;
        }
        Some(
            (0..self.mip_levels)
                .map(|mip| {
                    let (width, height) = self.dimensions(mip).expect("validated mip");
                    self.format.mip_bytes(width, height).expect("bounded mip")
                })
                .sum(),
        )
    }

    pub fn mip_bytes(self, mip: u32) -> Option<u64> {
        let (width, height) = self.dimensions(mip)?;
        self.format.mip_bytes(width, height)
    }

    pub fn all_mips(self) -> u32 {
        if self.validate() {
            (1 << self.mip_levels) - 1
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mip_shapes_and_logical_bytes_are_bounded() {
        let texture = Texture2d {
            width: 8,
            height: 4,
            mip_levels: 4,
            format: TextureFormat::Rgba8Unorm,
        };
        assert_eq!(texture.logical_bytes(), Some((32 + 8 + 2 + 1) * 4));
        assert_eq!(texture.dimensions(3), Some((1, 1)));
        assert_eq!(texture.dimensions(4), None);
        assert!(
            !Texture2d {
                width: 0,
                ..texture
            }
            .validate()
        );
        assert!(
            !Texture2d {
                mip_levels: 5,
                ..texture
            }
            .validate()
        );
    }

    #[test]
    fn native_block_and_depth_formats_have_bounded_layouts() {
        let bc3 = Texture2d {
            width: 8,
            height: 8,
            mip_levels: 4,
            format: TextureFormat::Bc3Unorm,
        };
        assert_eq!(bc3.logical_bytes(), Some(112));
        assert_eq!(bc3.mip_bytes(0), Some(64));
        assert!(TextureFormat::Bc3Unorm.is_block_compressed());
        assert!(!TextureFormat::Bc3Unorm.is_depth());

        let bc7 = Texture2d {
            format: TextureFormat::Bc7Unorm,
            ..bc3
        };
        assert_eq!(bc7.logical_bytes(), Some(112));

        let depth = Texture2d {
            width: 8,
            height: 8,
            mip_levels: 4,
            format: TextureFormat::Depth32Float,
        };
        assert_eq!(depth.logical_bytes(), Some(340));
        assert_eq!(depth.mip_bytes(3), Some(4));
        assert!(TextureFormat::Depth32Float.is_depth());
    }

    #[test]
    fn bc1_uses_compressed_block_layouts() {
        let texture = Texture2d {
            width: 8,
            height: 8,
            mip_levels: 4,
            format: TextureFormat::Bc1Unorm,
        };
        assert_eq!(texture.mip_bytes(0), Some(32));
        assert_eq!(texture.mip_bytes(1), Some(8));
        assert_eq!(texture.mip_bytes(2), Some(8));
        assert_eq!(texture.mip_bytes(3), Some(8));
        assert_eq!(texture.logical_bytes(), Some(56));
        assert_eq!(TextureFormat::Bc1Unorm.row_bytes(5), Some(16));
        assert_eq!(TextureFormat::Bc1Unorm.block_rows(5), Some(2));
    }
}
