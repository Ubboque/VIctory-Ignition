//! Interfaces for concrete D3D12 objects.
//!
//! No implementation here may perform a blocking fence wait while a registry,
//! descriptor, or submission lock is held. Implementations are added later as
//! thin adapters over these contracts.

use victory_reborn_core::{
    Bytes, FenceSerial,
    id::{BackingId, ResourceId},
};

pub trait GpuFence {
    fn serial(&self) -> FenceSerial;
    fn is_complete(&self) -> bool;
}

pub trait GpuBacking {
    fn backing_id(&self) -> BackingId;
    fn dedicated_bytes(&self) -> Bytes;
    fn shared_bytes(&self) -> Bytes;
}

pub trait ResidencyHandle {
    fn resource(&self) -> ResourceId;
    fn is_resident(&self) -> bool;
}
