#![forbid(unsafe_code)]
//! Safe, portable executable loading and HLE import resolution for Reborn.
//!
//! This is deliberately not the legacy native Windows loader. It parses an
//! authorised PE32+ image with the pure `victory-pe` reader, copies its headers
//! and sections into Reborn-owned guest memory, binds imports to symbolic HLE
//! IDs, creates the initial thread plan and drives a bounded lifecycle. It
//! never calls `LoadLibrary`, never executes title code and never links the
//! legacy GPU/runtime backend.
//!
//! The loader is the executable-facing half of the title adapter: a future CPU
//! interpreter or compatible host can dispatch the symbolic bindings through
//! [`hle::HleDispatcher`] without exposing raw host pointers to title memory.

mod error;
mod execution;
mod hle;
mod image;
mod legacy_compat;
mod review;
mod runtime;

pub mod fixture;

pub use error::{ExecutionError, LoadError, ThreadError};
pub use execution::{
    DEFAULT_MAX_STEPS, ExecutionReport, EXIT_SENTINEL, GRAPHICS_COMMAND_BYTES, GRAPHICS_OPCODE_DRAW,
    GraphicsCommand, GuestMachine, HaltReason, MAX_GRAPHICS_COMMANDS_PER_CALL, ExecutionHost,
    fixture_bytes as execution_fixture_bytes, load_fixture,
};
pub use hle::{CatalogResolver, HleCatalog, HleDispatcher, HleFunction, HleId};
pub use image::{
    HLE_BINDING_TAG, ImportBinding, ImportResolver, LoadConfig, LoadedImage, ResolvedImport, load,
};
pub use fixture::{console_fixture_bytes, loop_fixture_bytes};
pub use legacy_compat::console_insn::{ConsoleOnly as LegacyConsoleInstruction, decode as decode_legacy_console_instruction};
pub use legacy_compat::manifest::TitleManifest;
pub use review::{ExecutableReview, ImportReview, review_executable};
pub use runtime::{
    COMPATIBILITY_LEDGER, CompatibilityEntry, CompatibilityStatus, GuestScheduler, GuestThread,
    LifecycleState, ThreadState, TitleRuntime, compatibility_ledger,
};
