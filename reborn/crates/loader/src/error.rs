use victory_pe::PeError;

use crate::hle::HleId;

#[derive(Debug)]
pub enum LoadError {
    Pe(PeError),
    ImageTooLarge {
        bytes: u64,
        limit: u64,
    },
    GuestBudget {
        required: u64,
        limit: u64,
    },
    Unsupported(&'static str),
    InvalidImageBase(u64),
    InvalidEntryPoint,
    InvalidSection {
        name: String,
        rva: u32,
        virtual_size: u32,
    },
    OverlappingSection {
        first: String,
        second: String,
    },
    InvalidImportSlot {
        dll: String,
        slot_rva: u32,
    },
    MissingImport {
        dll: String,
        symbol: String,
    },
    DuplicateImport {
        dll: String,
        symbol: String,
    },
    InvalidTlsCallback(u32),
    Guest(victory_reborn_runtime::GuestMemoryError),
    Thread(ThreadError),
}

impl core::fmt::Display for LoadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Pe(error) => write!(f, "PE parse failed: {error}"),
            Self::ImageTooLarge { bytes, limit } => {
                write!(f, "image is {bytes} bytes, above the {limit}-byte limit")
            }
            Self::GuestBudget { required, limit } => write!(
                f,
                "image and stack need {required} guest bytes, above the {limit}-byte limit"
            ),
            Self::Unsupported(reason) => write!(f, "unsupported executable: {reason}"),
            Self::InvalidImageBase(base) => write!(f, "invalid image base {base:#x}"),
            Self::InvalidEntryPoint => write!(f, "executable has no entry point"),
            Self::InvalidSection {
                name,
                rva,
                virtual_size,
            } => write!(
                f,
                "section {name} at {rva:#x}+{virtual_size:#x} is outside the image"
            ),
            Self::OverlappingSection { first, second } => {
                write!(f, "sections {first} and {second} overlap")
            }
            Self::InvalidImportSlot { dll, slot_rva } => {
                write!(f, "import from {dll} has invalid IAT slot {slot_rva:#x}")
            }
            Self::MissingImport { dll, symbol } => {
                write!(f, "unresolved import {dll}!{symbol}")
            }
            Self::DuplicateImport { dll, symbol } => {
                write!(f, "duplicate import {dll}!{symbol}")
            }
            Self::InvalidTlsCallback(rva) => {
                write!(f, "TLS callback RVA {rva:#x} is outside the image")
            }
            Self::Guest(error) => write!(f, "guest mapping failed: {error}"),
            Self::Thread(error) => write!(f, "thread setup failed: {error}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<PeError> for LoadError {
    fn from(error: PeError) -> Self {
        Self::Pe(error)
    }
}

impl From<victory_reborn_runtime::GuestMemoryError> for LoadError {
    fn from(error: victory_reborn_runtime::GuestMemoryError) -> Self {
        Self::Guest(error)
    }
}

impl From<ThreadError> for LoadError {
    fn from(error: ThreadError) -> Self {
        Self::Thread(error)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ThreadError {
    ZeroThreadLimit,
    ThreadLimit {
        limit: usize,
    },
    ZeroStack,
    UnknownThread(u32),
    DuplicateThread(u32),
    AlreadyInitialized,
    InvalidLifecycle {
        expected: &'static str,
        actual: &'static str,
    },
    UnknownHleFunction(HleId),
    HostServiceRequired(HleId),
}

impl core::fmt::Display for ThreadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ZeroThreadLimit => write!(f, "thread limit must be nonzero"),
            Self::ThreadLimit { limit } => write!(f, "thread limit of {limit} reached"),
            Self::ZeroStack => write!(f, "thread stack must be nonzero"),
            Self::UnknownThread(id) => write!(f, "unknown guest thread {id}"),
            Self::DuplicateThread(id) => write!(f, "duplicate guest thread {id}"),
            Self::AlreadyInitialized => write!(f, "runtime is already initialized"),
            Self::InvalidLifecycle { expected, actual } => {
                write!(f, "lifecycle is {actual}, expected {expected}")
            }
            Self::UnknownHleFunction(id) => write!(f, "unknown HLE function id {id:?}"),
            Self::HostServiceRequired(id) => {
                write!(f, "HLE function {id:?} requires the execution host")
            }
        }
    }
}

impl std::error::Error for ThreadError {}

#[derive(Debug)]
pub enum ExecutionError {
    HostService {
        service: &'static str,
        detail: String,
    },
    Load(LoadError),
    Thread(ThreadError),
    Guest(victory_reborn_runtime::GuestMemoryError),
    RuntimeNotReady(&'static str),
    InvalidInstruction {
        address: u64,
    },
    UnsupportedInstruction {
        address: u64,
        mnemonic: String,
    },
    UnsupportedOperand(u32),
    UnsupportedRegister(u32),
    UnsupportedWidth(usize),
    StepLimit {
        steps: u64,
        limit: u64,
    },
    StackBounds,
    AddressOverflow,
    InvalidThreadHandle(u64),
    UnknownGuestThread(u32),
    Deadlock {
        thread: u32,
        waiting_on: u32,
    },
    ThreadRequestedProcessExit(u32),
    InvalidGraphicsCount(u64),
    InvalidGraphicsCommand {
        opcode: u32,
        texture_slot: u32,
        index_count: u32,
    },
}

impl core::fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HostService { service, detail } => write!(f, "guest service {service}: {detail}"),
            Self::Load(error) => write!(f, "load failed: {error}"),
            Self::Thread(error) => write!(f, "thread/runtime failed: {error}"),
            Self::Guest(error) => write!(f, "guest memory fault: {error}"),
            Self::RuntimeNotReady(state) => {
                write!(f, "runtime lifecycle is {state}, expected ready")
            }
            Self::InvalidInstruction { address } => {
                write!(f, "invalid instruction at {address:#x}")
            }
            Self::UnsupportedInstruction { address, mnemonic } => {
                write!(f, "unsupported instruction {mnemonic} at {address:#x}")
            }
            Self::UnsupportedOperand(index) => {
                write!(f, "unsupported operand kind at index {index}")
            }
            Self::UnsupportedRegister(register) => {
                write!(f, "unsupported guest register encoding {register}")
            }
            Self::UnsupportedWidth(width) => {
                write!(f, "unsupported guest access width {width}")
            }
            Self::StepLimit { steps, limit } => {
                write!(f, "guest step limit reached: {steps}/{limit}")
            }
            Self::StackBounds => write!(f, "guest stack bounds overflow"),
            Self::AddressOverflow => write!(f, "guest address overflow"),
            Self::InvalidThreadHandle(handle) => {
                write!(f, "invalid guest thread handle {handle:#x}")
            }
            Self::UnknownGuestThread(id) => write!(f, "unknown guest thread {id}"),
            Self::Deadlock { thread, waiting_on } => write!(
                f,
                "guest deadlock: thread {thread} waits on itself or a waiting thread {waiting_on}"
            ),
            Self::ThreadRequestedProcessExit(id) => {
                write!(f, "guest thread {id} requested process exit")
            }
            Self::InvalidGraphicsCount(count) => {
                write!(f, "invalid graphics command count {count}")
            }
            Self::InvalidGraphicsCommand {
                opcode,
                texture_slot,
                index_count,
            } => write!(
                f,
                "invalid guest graphics command opcode={opcode} slot={texture_slot} indices={index_count}"
            ),
        }
    }
}

impl std::error::Error for ExecutionError {}

impl From<LoadError> for ExecutionError {
    fn from(error: LoadError) -> Self {
        Self::Load(error)
    }
}

impl From<ThreadError> for ExecutionError {
    fn from(error: ThreadError) -> Self {
        Self::Thread(error)
    }
}

impl From<victory_reborn_runtime::GuestMemoryError> for ExecutionError {
    fn from(error: victory_reborn_runtime::GuestMemoryError) -> Self {
        Self::Guest(error)
    }
}
