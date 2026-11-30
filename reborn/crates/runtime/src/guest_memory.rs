#![forbid(unsafe_code)]
//! Portable guest-memory view used by runtime adapters before registry upload.
//!
//! A title adapter can implement [`GuestMemory`] over its authorised mapping.
//! The synthetic fixture uses [`GuestMemoryMap`], which is bounds-checked and
//! rejects overlapping regions. No raw pointer or unsafe mapping is exposed.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GuestAddress(pub u64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GuestMemoryError {
    EmptyRead,
    OutOfRange { address: u64, length: u64 },
    StraddlesRegion { address: u64, length: u64 },
    OverlappingRegion { address: u64, length: u64 },
    RegionLimit,
}

impl core::fmt::Display for GuestMemoryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::EmptyRead => write!(f, "guest read length must be nonzero"),
            Self::OutOfRange { address, length } => {
                write!(f, "guest range {address:#x}+{length} is unmapped")
            }
            Self::StraddlesRegion { address, length } => {
                write!(
                    f,
                    "guest range {address:#x}+{length} crosses a region boundary"
                )
            }
            Self::OverlappingRegion { address, length } => {
                write!(
                    f,
                    "guest region {address:#x}+{length} overlaps an existing region"
                )
            }
            Self::RegionLimit => write!(f, "guest memory region limit reached"),
        }
    }
}

impl std::error::Error for GuestMemoryError {}

pub trait GuestMemory {
    fn read(&self, address: GuestAddress, length: usize) -> Result<&[u8], GuestMemoryError>;
}

#[derive(Clone, Debug)]
struct Region {
    address: u64,
    bytes: Vec<u8>,
}

/// Bounded synthetic guest mapping. Regions are copied into this map so title
/// memory cannot change underneath a pending registry upload.
#[derive(Clone, Debug, Default)]
pub struct GuestMemoryMap {
    regions: BTreeMap<u64, Region>,
    total_bytes: u64,
    max_bytes: u64,
}

impl GuestMemoryMap {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            regions: BTreeMap::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    pub fn insert(&mut self, address: u64, bytes: Vec<u8>) -> Result<(), GuestMemoryError> {
        let length = bytes.len() as u64;
        if length == 0 {
            return Err(GuestMemoryError::EmptyRead);
        }
        if self.total_bytes.saturating_add(length) > self.max_bytes {
            return Err(GuestMemoryError::RegionLimit);
        }
        let end = address
            .checked_add(length)
            .ok_or(GuestMemoryError::OverlappingRegion { address, length })?;
        for (start, region) in &self.regions {
            let other_end = start.saturating_add(region.bytes.len() as u64);
            if address < other_end && *start < end {
                return Err(GuestMemoryError::OverlappingRegion { address, length });
            }
        }
        self.regions.insert(address, Region { address, bytes });
        self.total_bytes = self.total_bytes.saturating_add(length);
        Ok(())
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Copies a caller-owned slice into an existing region. No region is
    /// created and a write may not straddle two mappings.
    pub fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), GuestMemoryError> {
        if bytes.is_empty() {
            return Err(GuestMemoryError::EmptyRead);
        }
        let length = bytes.len() as u64;
        let end = address
            .checked_add(length)
            .ok_or(GuestMemoryError::OutOfRange { address, length })?;
        for (start, region) in &mut self.regions {
            let region_end = start.saturating_add(region.bytes.len() as u64);
            if address < region_end && *start < end {
                if address < *start || end > region_end {
                    return Err(GuestMemoryError::StraddlesRegion { address, length });
                }
                let offset = (address - *start) as usize;
                region.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
                return Ok(());
            }
        }
        Err(GuestMemoryError::OutOfRange { address, length })
    }

    /// Returns the longest contiguous prefix up to `max` bytes. This keeps
    /// instruction fetch to one region lookup without requiring a full
    /// decoder-sized read at the end of a mapping.
    pub fn read_prefix(
        &self,
        address: u64,
        max: usize,
    ) -> Result<&[u8], GuestMemoryError> {
        if max == 0 {
            return Err(GuestMemoryError::EmptyRead);
        }
        let (region, offset) = self.region(address).ok_or(GuestMemoryError::OutOfRange {
            address,
            length: max as u64,
        })?;
        let start = offset as usize;
        let end = start.saturating_add(max).min(region.bytes.len());
        if end == start {
            return Err(GuestMemoryError::StraddlesRegion {
                address,
                length: max as u64,
            });
        }
        Ok(&region.bytes[start..end])
    }

    fn region(&self, address: u64) -> Option<(&Region, u64)> {
        let (start, region) = self.regions.range(..=address).next_back()?;
        let offset = address.checked_sub(*start)?;
        if offset < region.bytes.len() as u64 {
            Some((region, offset))
        } else {
            None
        }
    }
}

impl GuestMemory for GuestMemoryMap {
    fn read(&self, address: GuestAddress, length: usize) -> Result<&[u8], GuestMemoryError> {
        if length == 0 {
            return Err(GuestMemoryError::EmptyRead);
        }
        let (region, offset) = self.region(address.0).ok_or(GuestMemoryError::OutOfRange {
            address: address.0,
            length: length as u64,
        })?;
        let start = offset as usize;
        let end = start
            .checked_add(length)
            .ok_or(GuestMemoryError::OutOfRange {
                address: address.0,
                length: length as u64,
            })?;
        if end > region.bytes.len() {
            return Err(GuestMemoryError::StraddlesRegion {
                address: region.address + offset,
                length: length as u64,
            });
        }
        Ok(&region.bytes[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_within_a_region_and_rejects_straddles() {
        let mut map = GuestMemoryMap::new(64);
        map.insert(0x1000, vec![1, 2, 3, 4]).unwrap();
        assert_eq!(map.read(GuestAddress(0x1001), 2).unwrap(), &[2, 3]);
        assert!(map.read(GuestAddress(0x1003), 2).is_err());
        assert!(map.read(GuestAddress(0x2000), 1).is_err());
        assert!(map.read(GuestAddress(0x1000), 0).is_err());
    }

    #[test]
    fn writes_stay_within_one_region() {
        let mut map = GuestMemoryMap::new(64);
        map.insert(0x1000, vec![0; 8]).unwrap();
        map.write(0x1002, &[9, 8, 7]).unwrap();
        assert_eq!(map.read(GuestAddress(0x1000), 8).unwrap(), &[0, 0, 9, 8, 7, 0, 0, 0]);
        assert!(map.write(0x1006, &[1, 2, 3, 4]).is_err());
        assert!(map.write(0x2000, &[1]).is_err());
        assert!(map.write(0x1000, &[]).is_err());
        assert_eq!(map.read_prefix(0x1006, 16).unwrap(), &[0, 0]);
        assert!(map.read_prefix(0x2000, 1).is_err());
    }

    #[test]
    fn overlapping_regions_and_budget_are_rejected() {
        let mut map = GuestMemoryMap::new(8);
        map.insert(0x1000, vec![0; 4]).unwrap();
        assert!(map.insert(0x1002, vec![0; 4]).is_err());
        assert!(map.insert(0x2000, vec![0; 5]).is_err());
        assert_eq!(map.total_bytes(), 4);
    }
}
