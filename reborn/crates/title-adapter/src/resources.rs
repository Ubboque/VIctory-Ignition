//! Title identity to Reborn-handle mapping.
//!
//! Exactly one row exists per live title resource. The table never allocates,
//! copies or owns a GPU backing; it records the single `ResourceHandle` that
//! Reborn's registry owns. Removing a row is only legal after the fence-safe
//! registry retirement path has completed.

use std::collections::BTreeMap;

use victory_reborn_memory::ResourceHandle;

use crate::error::AdapterError;
use crate::format::{TitleResourceDesc, TitleResourceId};

#[derive(Clone, Copy, Debug)]
pub struct ResourceEntry {
    pub handle: ResourceHandle,
    pub desc: TitleResourceDesc,
}

#[derive(Clone, Debug, Default)]
pub struct ResourceTable {
    entries: BTreeMap<TitleResourceId, ResourceEntry>,
    retired_generations: BTreeMap<u64, u32>,
}

impl ResourceTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn register(
        &mut self,
        id: TitleResourceId,
        handle: ResourceHandle,
        desc: TitleResourceDesc,
    ) -> Result<(), AdapterError> {
        if self.entries.contains_key(&id) {
            return Err(AdapterError::DuplicateResource(id.address));
        }
        if self.entries.keys().any(|other| other.address == id.address) {
            return Err(AdapterError::ResourceAddressInUse(id.address));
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
        self.entries.insert(id, ResourceEntry { handle, desc });
        Ok(())
    }

    pub fn get(&self, id: TitleResourceId) -> Result<ResourceEntry, AdapterError> {
        self.entries
            .get(&id)
            .copied()
            .ok_or(AdapterError::UnknownResource(id.address))
    }

    pub fn handle(&self, id: TitleResourceId) -> Result<ResourceHandle, AdapterError> {
        Ok(self.get(id)?.handle)
    }

    /// Removes a row after the registry has completed fence-safe retirement.
    pub fn remove(&mut self, id: TitleResourceId) -> Result<ResourceEntry, AdapterError> {
        let entry = self
            .entries
            .remove(&id)
            .ok_or(AdapterError::UnknownResource(id.address))?;
        self.retired_generations
            .entry(id.address)
            .and_modify(|generation| *generation = (*generation).max(id.generation))
            .or_insert(id.generation);
        Ok(entry)
    }

    pub fn contains(&self, id: TitleResourceId) -> bool {
        self.entries.contains_key(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_core::{Generation, ResourceId};

    fn handle(id: u64) -> ResourceHandle {
        ResourceHandle {
            id: ResourceId::new(id),
            generation: Generation::FIRST,
        }
    }

    fn desc() -> TitleResourceDesc {
        TitleResourceDesc::Buffer(crate::format::TitleBufferDesc {
            bytes: 16,
            usage: crate::format::BufferUsage::Vertex,
        })
    }

    #[test]
    fn one_identity_maps_to_one_handle_and_rejects_duplicates() {
        let mut table = ResourceTable::new();
        table
            .register(TitleResourceId::new(1), handle(10), desc())
            .unwrap();
        assert_eq!(
            table.handle(TitleResourceId::new(1)).unwrap().id,
            ResourceId::new(10)
        );
        assert!(matches!(
            table.register(TitleResourceId::new(1), handle(11), desc()),
            Err(AdapterError::DuplicateResource(1))
        ));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_live_address_cannot_have_two_generations() {
        let mut table = ResourceTable::new();
        let first = TitleResourceId::new(3);
        table.register(first, handle(13), desc()).unwrap();
        assert!(matches!(
            table.register(first.next(), handle(14), desc()),
            Err(AdapterError::ResourceAddressInUse(3))
        ));
        assert_eq!(table.handle(first).unwrap().id, ResourceId::new(13));
    }

    #[test]
    fn removal_is_explicit_and_unknown_identity_is_rejected() {
        let mut table = ResourceTable::new();
        let id = TitleResourceId::new(2);
        table.register(id, handle(12), desc()).unwrap();
        table.remove(id).unwrap();
        assert!(table.get(id).is_err());
        assert!(table.remove(id).is_err());
    }

    #[test]
    fn a_reused_address_requires_a_new_generation() {
        let mut table = ResourceTable::new();
        let first = TitleResourceId::new(2);
        table.register(first, handle(12), desc()).unwrap();
        table.remove(first).unwrap();
        assert!(matches!(
            table.register(first, handle(12), desc()),
            Err(AdapterError::StaleResourceGeneration { .. })
        ));
        let second = first.next();
        table.register(second, handle(13), desc()).unwrap();
        assert!(matches!(
            table.get(first),
            Err(AdapterError::UnknownResource(2))
        ));
        assert_eq!(table.handle(second).unwrap().id, ResourceId::new(13));
        assert_eq!(first.generation + 1, second.generation);
    }
}
