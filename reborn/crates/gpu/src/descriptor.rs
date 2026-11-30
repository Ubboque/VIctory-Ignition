use victory_reborn_core::{ResourceId, id::Generation};

/// Generation-checked descriptor slot. A stale publication cannot overwrite a
/// newer resource binding after asynchronous replacement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DescriptorSlot {
    pub index: u32,
    pub generation: Generation,
    pub resource: Option<ResourceId>,
}

/// A descriptor update failed closed. `StaleGeneration` means a concurrently
/// published newer generation won, so the caller must retry against the
/// current slot state instead of forcing a write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescriptorError {
    OutOfRange,
    StaleGeneration,
}

impl core::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::OutOfRange => write!(f, "descriptor index out of range"),
            Self::StaleGeneration => write!(f, "stale descriptor generation"),
        }
    }
}

impl std::error::Error for DescriptorError {}

#[derive(Clone, Debug)]
pub struct DescriptorTable {
    slots: Vec<DescriptorSlot>,
}

impl DescriptorTable {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0 && capacity <= u32::MAX as usize + 1);
        Self {
            slots: (0..capacity)
                .map(|index| DescriptorSlot {
                    index: index as u32,
                    generation: Generation::FIRST,
                    resource: None,
                })
                .collect(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn publish(
        &mut self,
        index: usize,
        resource: ResourceId,
        expected: Generation,
    ) -> Result<Generation, DescriptorError> {
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(DescriptorError::OutOfRange)?;
        if slot.generation != expected {
            return Err(DescriptorError::StaleGeneration);
        }
        slot.resource = Some(resource);
        slot.generation = slot.generation.next();
        Ok(slot.generation)
    }

    pub fn clear(
        &mut self,
        index: usize,
        expected: Generation,
    ) -> Result<Generation, DescriptorError> {
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(DescriptorError::OutOfRange)?;
        if slot.generation != expected {
            return Err(DescriptorError::StaleGeneration);
        }
        slot.resource = None;
        slot.generation = slot.generation.next();
        Ok(slot.generation)
    }

    pub fn occupied_slots(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.resource.is_some())
            .count()
    }

    pub fn get(&self, index: usize) -> Option<DescriptorSlot> {
        self.slots.get(index).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_descriptor_publication_is_rejected() {
        let mut table = DescriptorTable::new(4);
        let first = table
            .publish(1, ResourceId::new(7), Generation::FIRST)
            .unwrap();
        assert_eq!(table.get(1).unwrap().resource, Some(ResourceId::new(7)));
        assert!(
            table
                .publish(1, ResourceId::new(8), Generation::FIRST)
                .is_err()
        );
        let second = table.publish(1, ResourceId::new(8), first).unwrap();
        assert_eq!(table.get(1).unwrap().resource, Some(ResourceId::new(8)));
        assert_eq!(second, first.next());
    }
}
