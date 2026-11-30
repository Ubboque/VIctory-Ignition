//! Checked reads from an authorised guest mapping.
//!
//! A real adapter supplies the mapping; the fixture supplies `GuestMemoryMap`.
//! The adapter never keeps a borrowed guest slice across registry or queue
//! work: the bytes are copied only for the bounded upload request.

use victory_reborn_runtime::{GuestAddress, GuestMemory};

use crate::error::AdapterError;

pub const MAX_GUEST_READ: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GuestRange {
    pub offset: u64,
    pub length: u64,
}

impl GuestRange {
    pub const fn new(offset: u64, length: u64) -> Self {
        Self { offset, length }
    }

    pub fn read(&self, memory: &impl GuestMemory) -> Result<Vec<u8>, AdapterError> {
        if self.length == 0 || self.length > MAX_GUEST_READ as u64 {
            return Err(AdapterError::GuestRange {
                offset: self.offset,
                length: self.length,
            });
        }
        let bytes = memory
            .read(GuestAddress(self.offset), self.length as usize)
            .map_err(|_| AdapterError::GuestRange {
                offset: self.offset,
                length: self.length,
            })?;
        if bytes.len() != self.length as usize {
            return Err(AdapterError::GuestRange {
                offset: self.offset,
                length: self.length,
            });
        }
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_runtime::GuestMemoryMap;

    #[test]
    fn copies_only_the_declared_range() {
        let mut memory = GuestMemoryMap::new(64);
        memory.insert(0x1000, vec![9, 8, 7, 6]).unwrap();
        assert_eq!(
            GuestRange::new(0x1001, 2).read(&memory).unwrap(),
            vec![8, 7]
        );
    }

    #[test]
    fn rejects_empty_oversized_and_unmapped_ranges() {
        let memory = GuestMemoryMap::new(64);
        assert!(GuestRange::new(0x1000, 0).read(&memory).is_err());
        assert!(
            GuestRange::new(0x1000, MAX_GUEST_READ as u64 + 1)
                .read(&memory)
                .is_err()
        );
        assert!(GuestRange::new(0x1000, 1).read(&memory).is_err());
    }
}
