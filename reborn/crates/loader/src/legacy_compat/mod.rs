//! Pure compatibility code adapted from the legacy loader/HLE tree.
//!
//! Only host-independent modules are copied here. The legacy native loader
//! (`LoadLibrary`, `VirtualAlloc`, executable stubs), its Windows TLS rewrite
//! and `victory-hle`'s raw function-pointer registry are intentionally not
//! linked: they would introduce unsafe host execution and duplicate ownership.
//! `console_insn` and `manifest` have no Windows, GPU or allocation-owner
//! dependency.

pub mod console_insn;
pub mod manifest;
pub mod api_sets;
