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
            return Err(AdapterError::DuplicateResource(id.0));
        }
        self.entries.insert(id, ResourceEntry { handle, desc });
        Ok(())
    }

    pub fn get(&self, id: TitleResourceId) -> Result<ResourceEntry, AdapterError> {
        self.entries
            .get(&id)
            .copied()
            .ok_or(AdapterError::UnknownResource(id.0))
    }

    pub fn handle(&self, id: TitleResourceId) -> Result<ResourceHandle, AdapterError> {
        Ok(self.get(id)?.handle)
    }

    /// Removes a row after the registry has completed fence-safe retirement.
    pub fn remove(&mut self, id: TitleResourceId) -> Result<ResourceEntry, AdapterError> {
        self.entries
            .remove(&id)
            .ok_or(AdapterError::UnknownResource(id.0))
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
            .register(TitleResourceId(1), handle(10), desc())
            .unwrap();
        assert_eq!(
            table.handle(TitleResourceId(1)).unwrap().id,
            ResourceId::new(10)
        );
        assert!(matches!(
            table.register(TitleResourceId(1), handle(11), desc()),
            Err(AdapterError::DuplicateResource(1))
        ));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn removal_is_explicit_and_unknown_identity_is_rejected() {
        let mut table = ResourceTable::new();
        table
            .register(TitleResourceId(2), handle(12), desc())
            .unwrap();
        table.remove(TitleResourceId(2)).unwrap();
        assert!(table.get(TitleResourceId(2)).is_err());
        assert!(table.remove(TitleResourceId(2)).is_err());
    }
}
