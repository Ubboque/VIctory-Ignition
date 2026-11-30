#![forbid(unsafe_code)]
//! Read-only title-adapter architecture for Reborn.
//!
//! This crate translates the *description* of a console/title workload into
//! Reborn-owned identities. It deliberately does not link the legacy backend,
//! allocate a second GPU resource, submit synchronously, or run a title. The
//! real adapter must implement the same boundaries with authorised title data.
//!
//! Reference boundaries studied in the legacy runtime:
//! - `victory-gpu` resource/descriptor/list/pipeline/fence modules;
//! - `victory-shader` DXBC/DXIL/native resource metadata;
//! - `victory-loader` image preparation and import resolution;
//! - `victory-formats` texture dimensions, formats and layouts.
//!
//! The reusable ideas are the container format, resource identity, descriptor
//! validation and fence-owned retirement. The legacy host allocations and
//! direct synchronous submission are intentionally not reused.

pub mod command;
pub mod error;
pub mod fixture;
pub mod format;
pub mod guest;
pub mod resources;
pub mod shader;
pub mod shader_translate;

pub use command::{
    CommandTranslator, TitleCommand, TitleDraw, TitleResourceState, TranslatedCommand,
};
pub use error::AdapterError;
pub use format::{
    BufferUsage, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_BC3_UNORM,
    DXGI_FORMAT_BC7_UNORM, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, TitleBufferDesc, TitleFormat, TitleResourceDesc,
    TitleResourceId, TitleTextureDesc,
};
pub use guest::GuestRange;
pub use resources::{ResourceEntry, ResourceTable};
pub use shader::{ShaderContainer, ShaderKind, ShaderPart, parse_dxbc};
pub use shader_translate::{TitleShaderStage, TranslatedTitleShader, translate_title_shader};
