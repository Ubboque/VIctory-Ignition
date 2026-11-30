//! Device-independent resource shape. No objects, bytes, locks or allocations.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Texture2d {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
}

impl Texture2d {
    /// Initial format is RGBA8 UNORM, one array slice. Other formats/layouts
    /// must be added explicitly rather than interpreted as byte buffers.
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
                    u64::from(width) * u64::from(height) * 4
                })
                .sum(),
        )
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
}
