use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdapterError {
    InvalidDescriptor(&'static str),
    UnsupportedFormat(u32),
    DuplicateResource(u64),
    UnknownResource(u64),
    ResourceDestroyed(u64),
    ResourceAddressInUse(u64),
    StaleResourceGeneration {
        address: u64,
        generation: u32,
        retired: u32,
    },
    BufferNotReady(u64),
    InvalidResourceState(&'static str),
    GuestRange {
        offset: u64,
        length: u64,
    },
    GuestTooLarge(usize),
    InvalidShader(&'static str),
    ShaderTranslation(String),
    ShaderTooLarge(usize),
    InvalidMip {
        resource: u64,
        mip: u32,
    },
    TextureNotReady(u64),
    DrawLimit,
    EmptyCommand,
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDescriptor(reason) => write!(f, "invalid title descriptor: {reason}"),
            Self::UnsupportedFormat(format) => {
                write!(
                    f,
                    "title format {format} is not accepted by the Reborn backend"
                )
            }
            Self::DuplicateResource(id) => write!(f, "title resource {id} already exists"),
            Self::UnknownResource(id) => write!(f, "title resource {id} is not live"),
            Self::ResourceDestroyed(id) => write!(f, "title resource {id} was destroyed"),
            Self::ResourceAddressInUse(id) => {
                write!(
                    f,
                    "title address {id} is already live under another generation"
                )
            }
            Self::StaleResourceGeneration {
                address,
                generation,
                retired,
            } => write!(
                f,
                "title address {address} generation {generation} is not newer than retired generation {retired}"
            ),
            Self::BufferNotReady(id) => write!(f, "title buffer {id} has not completed upload"),
            Self::InvalidResourceState(what) => write!(f, "invalid title resource state: {what}"),
            Self::GuestRange { offset, length } => {
                write!(
                    f,
                    "guest range {offset:#x}+{length} is outside the provided mapping"
                )
            }
            Self::GuestTooLarge(length) => {
                write!(f, "guest read of {length} bytes exceeds the adapter limit")
            }
            Self::InvalidShader(reason) => write!(f, "invalid shader container: {reason}"),
            Self::ShaderTranslation(reason) => {
                write!(f, "title shader translation failed: {reason}")
            }
            Self::ShaderTooLarge(length) => {
                write!(
                    f,
                    "shader container of {length} bytes exceeds the adapter limit"
                )
            }
            Self::InvalidMip { resource, mip } => {
                write!(f, "title resource {resource} has no mip {mip}")
            }
            Self::TextureNotReady(id) => {
                write!(
                    f,
                    "title texture {id} does not have its complete verified mip chain"
                )
            }
            Self::DrawLimit => write!(f, "generated command stream exceeds the draw limit"),
            Self::EmptyCommand => write!(f, "empty title command"),
        }
    }
}

impl std::error::Error for AdapterError {}
