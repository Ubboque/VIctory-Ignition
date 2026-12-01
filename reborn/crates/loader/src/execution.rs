//! Bounded x86-64 execution for self-authored PE32+ fixtures.
//!
//! This is a real instruction loop, not a lifecycle simulation. The decoder is
//! `iced-x86`; only a deliberately small, explicitly listed instruction subset
//! is executed. Unsupported encodings stop with an address-bearing error.
//! Imported calls are symbolic IAT values: the loop recognises the HLE tag,
//! dispatches the ID through Reborn's HLE/thread/graphics boundaries and writes
//! only the integer result back to guest RAX. No host function pointer enters
//! guest memory.
//!
//! The interpreter owns no GPU objects and no registry rows. A graphics command
//! is decoded from guest memory and handed to the application-owned runtime
//! boundary, preserving the independent renderer and UnifiedRegistry.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use crate::error::{ExecutionError, LoadError, ThreadError};
use crate::hle::{CatalogResolver, HleCatalog};
use crate::hle::{HleFunction, HleId};
use crate::image::{HLE_BINDING_TAG, LoadConfig, load};
use crate::legacy_compat::console_insn::{
    ConsoleOnly, decode as decode_console, extrq as legacy_extrq, insertq as legacy_insertq,
};
use crate::legacy_compat::manifest::TitleManifest;
use crate::runtime::{LifecycleState, ThreadState, TitleRuntime};
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

pub const EXIT_SENTINEL: u64 = 0xFFFF_FFFF_FFFF_0001;
pub const DEFAULT_MAX_STEPS: u64 = 1_000_000;
pub const GRAPHICS_COMMAND_BYTES: usize = 32;
pub const MAX_GRAPHICS_COMMANDS_PER_CALL: usize = 64;

const HLE_TAG_MASK: u64 = 0xFFFF_FFFF_0000_0000;
const MAX_CACHED_BLOCKS: usize = 16_384;
const MAX_DIAGNOSTIC_RECORDS: usize = 4096;

#[cfg(test)]
#[path = "execution_live_tests.rs"]
mod live_tests;

/// Live application-owned boundary. No GPU object or resource ownership enters
/// the CPU backend. Calls finish (or fail) before guest execution resumes.
pub trait ExecutionHost {
    fn poll_events(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn submit_frame(
        &mut self,
        image: &crate::LoadedImage,
        args: [u64; 4],
        thread: u32,
    ) -> Result<u64, String>;
}

/// An executable-authored draw command. The interpreter only reads the
/// structure from guest memory; the application decides how to submit it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GraphicsCommand {
    pub opcode: u32,
    pub texture_slot: u32,
    pub index_count: u32,
    pub flags: u32,
    pub tint: [f32; 4],
    pub source_thread: u32,
}

/// A single guest graphics command stream record. Opcode 1 is a draw request.
pub const GRAPHICS_OPCODE_DRAW: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HaltReason {
    /// The entry point returned to the loader's sentinel return address.
    Returned,
    /// The executable called the supported `ExitProcess` HLE boundary.
    ExitProcess,
}

#[derive(Clone, Debug)]
pub struct ExecutionReport {
    pub total_hle_calls: u64,
    pub exit_code: u32,
    pub instructions: u64,
    pub hle_calls: Vec<HleId>,
    pub graphics_commands: Vec<GraphicsCommand>,
    pub threads_started: u32,
    pub threads_finished: u32,
    pub main_thread: u32,
    pub active_threads: usize,
    pub fixture_thread_markers: Vec<(u32, u64)>,
    pub fixture_main_marker: Option<u64>,
    pub console_instructions: u64,
    pub block_cache_hits: u64,
    pub block_cache_misses: u64,
    pub block_backend: bool,
    pub hle_dispatch_ns: u128,
    pub thread_schedule_ns: u128,
    pub tls_callbacks_run: usize,
    pub manifest: Option<TitleManifest>,
    pub lifecycle: LifecycleState,
    pub halt: HaltReason,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Registers {
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rbx: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub xmm: [u128; 16],
    zero_flag: bool,
    carry_flag: bool,
    sign_flag: bool,
    overflow_flag: bool,
    parity_flag: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Condition {
    Equal,
    NotEqual,
    Below,
    AboveOrEqual,
    BelowOrEqual,
    Above,
    Less,
    GreaterOrEqual,
    LessOrEqual,
    Greater,
    Sign,
    NotSign,
    Overflow,
    NotOverflow,
    Parity,
    NotParity,
}

impl Condition {
    fn holds(self, registers: &Registers) -> bool {
        match self {
            Self::Equal => registers.zero_flag,
            Self::NotEqual => !registers.zero_flag,
            Self::Below => registers.carry_flag,
            Self::AboveOrEqual => !registers.carry_flag,
            Self::BelowOrEqual => registers.carry_flag || registers.zero_flag,
            Self::Above => !registers.carry_flag && !registers.zero_flag,
            Self::Less => registers.sign_flag != registers.overflow_flag,
            Self::GreaterOrEqual => registers.sign_flag == registers.overflow_flag,
            Self::LessOrEqual => {
                registers.zero_flag || registers.sign_flag != registers.overflow_flag
            }
            Self::Greater => !registers.zero_flag && registers.sign_flag == registers.overflow_flag,
            Self::Sign => registers.sign_flag,
            Self::NotSign => !registers.sign_flag,
            Self::Overflow => registers.overflow_flag,
            Self::NotOverflow => !registers.overflow_flag,
            Self::Parity => registers.parity_flag,
            Self::NotParity => !registers.parity_flag,
        }
    }
}

fn condition_for(mnemonic: Mnemonic) -> Option<Condition> {
    Some(match mnemonic {
        Mnemonic::Je => Condition::Equal,
        Mnemonic::Jne => Condition::NotEqual,
        Mnemonic::Jb => Condition::Below,
        Mnemonic::Jae => Condition::AboveOrEqual,
        Mnemonic::Jbe => Condition::BelowOrEqual,
        Mnemonic::Ja => Condition::Above,
        Mnemonic::Jl => Condition::Less,
        Mnemonic::Jge => Condition::GreaterOrEqual,
        Mnemonic::Jle => Condition::LessOrEqual,
        Mnemonic::Jg => Condition::Greater,
        Mnemonic::Js => Condition::Sign,
        Mnemonic::Jns => Condition::NotSign,
        Mnemonic::Jo => Condition::Overflow,
        Mnemonic::Jno => Condition::NotOverflow,
        Mnemonic::Jp => Condition::Parity,
        Mnemonic::Jnp => Condition::NotParity,
        _ => return None,
    })
}

#[derive(Clone, Debug)]
enum CachedStep {
    Iced(Instruction),
    Fast(FastOp),
    Console {
        instruction: ConsoleOnly,
        length: u8,
    },
}

impl CachedStep {
    fn length(&self) -> u8 {
        match self {
            Self::Iced(instruction) => instruction.len() as u8,
            Self::Fast(op) => op.length(),
            Self::Console { length, .. } => *length,
        }
    }

    fn is_control_flow(&self) -> bool {
        match self {
            Self::Iced(instruction) => matches!(
                instruction.mnemonic(),
                Mnemonic::Jmp | Mnemonic::Je | Mnemonic::Jne | Mnemonic::Call | Mnemonic::Ret
            ),
            Self::Fast(op) => matches!(
                op,
                FastOp::Jmp { .. } | FastOp::Jcc { .. } | FastOp::Ret { .. }
            ),
            Self::Console { .. } => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum FastOp {
    MovRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    MovRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    AddRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    AddRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    SubRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    SubRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    XorRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    XorRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    AndRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    AndRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    OrRegImm {
        dst: u8,
        size: u8,
        value: u64,
        len: u8,
    },
    OrRegReg {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        len: u8,
    },
    IncDecReg {
        dst: u8,
        size: u8,
        dec: bool,
        len: u8,
    },
    NegReg {
        dst: u8,
        size: u8,
        len: u8,
    },
    NotReg {
        dst: u8,
        size: u8,
        len: u8,
    },
    XchgRegReg {
        lhs: u8,
        rhs: u8,
        size: u8,
        len: u8,
    },
    MovExtend {
        dst: u8,
        src: u8,
        dst_size: u8,
        src_size: u8,
        signed: bool,
        len: u8,
    },
    Leave {
        len: u8,
    },
    CmpRegImm {
        lhs: u8,
        size: u8,
        value: u64,
        test: bool,
        len: u8,
    },
    CmpRegReg {
        lhs: u8,
        rhs: u8,
        dst_size: u8,
        src_size: u8,
        test: bool,
        len: u8,
    },
    PushReg {
        src: u8,
        len: u8,
    },
    PopReg {
        dst: u8,
        len: u8,
    },
    Jmp {
        target: u64,
        len: u8,
    },
    Jcc {
        condition: Condition,
        target: u64,
        len: u8,
    },
    Ret {
        adjust: u64,
        len: u8,
    },
    Nop {
        len: u8,
    },
}

impl FastOp {
    fn length(&self) -> u8 {
        match self {
            Self::MovRegImm { len, .. }
            | Self::MovRegReg { len, .. }
            | Self::AddRegImm { len, .. }
            | Self::AddRegReg { len, .. }
            | Self::SubRegImm { len, .. }
            | Self::SubRegReg { len, .. }
            | Self::XorRegImm { len, .. }
            | Self::XorRegReg { len, .. }
            | Self::AndRegImm { len, .. }
            | Self::AndRegReg { len, .. }
            | Self::OrRegImm { len, .. }
            | Self::OrRegReg { len, .. }
            | Self::IncDecReg { len, .. }
            | Self::NegReg { len, .. }
            | Self::NotReg { len, .. }
            | Self::XchgRegReg { len, .. }
            | Self::MovExtend { len, .. }
            | Self::Leave { len }
            | Self::CmpRegImm { len, .. }
            | Self::CmpRegReg { len, .. }
            | Self::PushReg { len, .. }
            | Self::PopReg { len, .. }
            | Self::Jmp { len, .. }
            | Self::Jcc { len, .. }
            | Self::Ret { len, .. }
            | Self::Nop { len } => *len,
        }
    }
}

struct DecodedBlock {
    generation: u64,
    steps: Rc<Vec<CachedStep>>,
}

#[derive(Default)]
struct BlockCache {
    blocks: BTreeMap<u64, DecodedBlock>,
    hits: u64,
    misses: u64,
}

impl Registers {
    fn slot(register: Register) -> Option<usize> {
        Some(match register.full_register() {
            Register::RAX => 0,
            Register::RCX => 1,
            Register::RDX => 2,
            Register::RBX => 3,
            Register::RSP => 4,
            Register::RBP => 5,
            Register::RSI => 6,
            Register::RDI => 7,
            Register::R8 => 8,
            Register::R9 => 9,
            Register::R10 => 10,
            Register::R11 => 11,
            Register::R12 => 12,
            Register::R13 => 13,
            Register::R14 => 14,
            Register::R15 => 15,
            _ => return None,
        })
    }

    fn get(&self, register: Register) -> Result<u64, ExecutionError> {
        if Self::is_high_byte(register) {
            return Err(ExecutionError::UnsupportedRegister(register as u32));
        }
        let index =
            Self::slot(register).ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
        let value = match index {
            0 => self.rax,
            1 => self.rcx,
            2 => self.rdx,
            3 => self.rbx,
            4 => self.rsp,
            5 => self.rbp,
            6 => self.rsi,
            7 => self.rdi,
            8 => self.r8,
            9 => self.r9,
            10 => self.r10,
            11 => self.r11,
            12 => self.r12,
            13 => self.r13,
            14 => self.r14,
            _ => self.r15,
        };
        Ok(mask(value, register.size()))
    }

    /// Legacy decoder register order: rax, rcx, rdx, rbx, rsp, rbp, rsi,
    /// rdi, r8..r15.
    fn get_by_index(&self, index: u8) -> Result<u64, ExecutionError> {
        let register = Self::indexed_register(index)
            .ok_or(ExecutionError::UnsupportedRegister(u32::from(index)))?;
        self.get(register)
    }

    fn set_by_index(&mut self, index: u8, value: u64) -> Result<(), ExecutionError> {
        let register = Self::indexed_register(index)
            .ok_or(ExecutionError::UnsupportedRegister(u32::from(index)))?;
        self.set(register, value)
    }

    fn is_high_byte(register: Register) -> bool {
        matches!(
            register,
            Register::AH | Register::BH | Register::CH | Register::DH
        )
    }

    fn indexed_register(index: u8) -> Option<Register> {
        Some(match index {
            0 => Register::RAX,
            1 => Register::RCX,
            2 => Register::RDX,
            3 => Register::RBX,
            4 => Register::RSP,
            5 => Register::RBP,
            6 => Register::RSI,
            7 => Register::RDI,
            8 => Register::R8,
            9 => Register::R9,
            10 => Register::R10,
            11 => Register::R11,
            12 => Register::R12,
            13 => Register::R13,
            14 => Register::R14,
            15 => Register::R15,
            _ => return None,
        })
    }

    fn set(&mut self, register: Register, value: u64) -> Result<(), ExecutionError> {
        if Self::is_high_byte(register) {
            return Err(ExecutionError::UnsupportedRegister(register as u32));
        }
        let index =
            Self::slot(register).ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
        let size = register.size();
        let target = match index {
            0 => &mut self.rax,
            1 => &mut self.rcx,
            2 => &mut self.rdx,
            3 => &mut self.rbx,
            4 => &mut self.rsp,
            5 => &mut self.rbp,
            6 => &mut self.rsi,
            7 => &mut self.rdi,
            8 => &mut self.r8,
            9 => &mut self.r9,
            10 => &mut self.r10,
            11 => &mut self.r11,
            12 => &mut self.r12,
            13 => &mut self.r13,
            14 => &mut self.r14,
            _ => &mut self.r15,
        };
        if size == 8 {
            *target = value;
        } else if size == 4 {
            // x86-64 zero-extends a 32-bit GPR write.
            *target = value & 0xFFFF_FFFF;
        } else {
            let mask = mask(u64::MAX, size);
            *target = (*target & !mask) | (value & mask);
        }
        Ok(())
    }

    fn raw_get(&self, index: u8) -> u64 {
        match index {
            0 => self.rax,
            1 => self.rcx,
            2 => self.rdx,
            3 => self.rbx,
            4 => self.rsp,
            5 => self.rbp,
            6 => self.rsi,
            7 => self.rdi,
            8 => self.r8,
            9 => self.r9,
            10 => self.r10,
            11 => self.r11,
            12 => self.r12,
            13 => self.r13,
            14 => self.r14,
            _ => self.r15,
        }
    }

    fn raw_set(&mut self, index: u8, value: u64) {
        match index {
            0 => self.rax = value,
            1 => self.rcx = value,
            2 => self.rdx = value,
            3 => self.rbx = value,
            4 => self.rsp = value,
            5 => self.rbp = value,
            6 => self.rsi = value,
            7 => self.rdi = value,
            8 => self.r8 = value,
            9 => self.r9 = value,
            10 => self.r10 = value,
            11 => self.r11 = value,
            12 => self.r12 = value,
            13 => self.r13 = value,
            14 => self.r14 = value,
            _ => self.r15 = value,
        }
    }

    fn get_slot(&self, index: u8, size: u8) -> u64 {
        mask(self.raw_get(index), usize::from(size))
    }

    fn set_slot(&mut self, index: u8, size: u8, value: u64) {
        if size == 8 {
            self.raw_set(index, value);
        } else if size == 4 {
            self.raw_set(index, value & 0xFFFF_FFFF);
        } else {
            let bits = mask(u64::MAX, usize::from(size));
            self.raw_set(index, (self.raw_get(index) & !bits) | (value & bits));
        }
    }

    fn xmm_slot(register: Register) -> Option<usize> {
        Some(match register {
            Register::XMM0 => 0,
            Register::XMM1 => 1,
            Register::XMM2 => 2,
            Register::XMM3 => 3,
            Register::XMM4 => 4,
            Register::XMM5 => 5,
            Register::XMM6 => 6,
            Register::XMM7 => 7,
            Register::XMM8 => 8,
            Register::XMM9 => 9,
            Register::XMM10 => 10,
            Register::XMM11 => 11,
            Register::XMM12 => 12,
            Register::XMM13 => 13,
            Register::XMM14 => 14,
            Register::XMM15 => 15,
            _ => return None,
        })
    }
}

fn mask(value: u64, size: usize) -> u64 {
    match size {
        1 => value & 0xFF,
        2 => value & 0xFFFF,
        4 => value & 0xFFFF_FFFF,
        _ => value,
    }
}

fn sign_bit(size: usize) -> u64 {
    1u64 << (size * 8 - 1)
}

fn set_logic_flags(registers: &mut Registers, result: u64, size: usize) {
    let result = mask(result, size);
    registers.zero_flag = result == 0;
    registers.sign_flag = result & sign_bit(size) != 0;
    registers.parity_flag = (result as u8).count_ones().is_multiple_of(2);
    registers.carry_flag = false;
    registers.overflow_flag = false;
}

fn set_add_flags(registers: &mut Registers, left: u64, right: u64, result: u64, size: usize) {
    let result = mask(result, size);
    registers.zero_flag = result == 0;
    registers.sign_flag = result & sign_bit(size) != 0;
    registers.carry_flag = u128::from(left) + u128::from(right) > u128::from(mask(u64::MAX, size));
    registers.overflow_flag = (!(left ^ right) & (left ^ result) & sign_bit(size)) != 0;
    registers.parity_flag = (result as u8).count_ones().is_multiple_of(2);
}

fn set_sub_flags(registers: &mut Registers, left: u64, right: u64, result: u64, size: usize) {
    let result = mask(result, size);
    registers.zero_flag = result == 0;
    registers.sign_flag = result & sign_bit(size) != 0;
    registers.carry_flag = left < right;
    registers.overflow_flag = ((left ^ right) & (left ^ result) & sign_bit(size)) != 0;
    registers.parity_flag = (result as u8).count_ones().is_multiple_of(2);
}

fn set_incdec_flags(
    registers: &mut Registers,
    value: u64,
    result: u64,
    size: usize,
    decrement: bool,
) {
    let carry = registers.carry_flag;
    set_logic_flags(registers, result, size);
    registers.carry_flag = carry;
    registers.overflow_flag = if decrement {
        value == sign_bit(size)
    } else {
        value == mask(u64::MAX, size) - sign_bit(size)
    };
}

#[derive(Clone, Debug)]
struct CpuContext {
    id: u32,
    stack_top: u64,
    registers: Registers,
}

#[derive(Clone, Copy, Debug)]
enum HleOutcome {
    Returned(u64),
    ProcessExit(u32),
}

pub struct GuestMachine {
    execution_host: Option<Rc<RefCell<dyn ExecutionHost>>>,
    total_hle_calls: u64,
    runtime: TitleRuntime,
    contexts: BTreeMap<u32, CpuContext>,
    main_thread: u32,
    max_steps: u64,
    steps: u64,
    hle_calls: Vec<HleId>,
    graphics: Vec<GraphicsCommand>,
    threads_started: u32,
    threads_finished: u32,
    fixture_thread_markers: Vec<(u32, u64)>,
    console_instructions: u64,
    fixture_main_result: Option<u64>,
    fixture_thread_result_offset: Option<u64>,
    process_exit: Option<u32>,
    block_cache: BlockCache,
    block_backend: bool,
    running_threads: Vec<u32>,
    clock_start: Instant,
    hle_dispatch_ns: u128,
    thread_schedule_ns: u128,
}

impl GuestMachine {
    /// The runtime must have completed `initialize` and `mark_ready`.
    pub fn new(runtime: TitleRuntime, max_steps: u64) -> Result<Self, ExecutionError> {
        if runtime.lifecycle != LifecycleState::Ready {
            return Err(ExecutionError::RuntimeNotReady(runtime.lifecycle.as_str()));
        }
        let main_thread = runtime
            .scheduler
            .get(1)
            .ok_or(ThreadError::UnknownThread(1))?
            .id;
        Ok(Self {
            execution_host: None,
            total_hle_calls: 0,
            runtime,
            contexts: BTreeMap::new(),
            main_thread,
            max_steps: max_steps.max(1),
            steps: 0,
            hle_calls: Vec::new(),
            graphics: Vec::new(),
            threads_started: 1,
            threads_finished: 0,
            fixture_thread_markers: Vec::new(),
            console_instructions: 0,
            fixture_main_result: None,
            fixture_thread_result_offset: None,
            process_exit: None,
            block_cache: BlockCache::default(),
            block_backend: false,
            running_threads: Vec::new(),
            clock_start: Instant::now(),
            hle_dispatch_ns: 0,
            thread_schedule_ns: 0,
        })
    }

    /// Selects the cached basic-block backend while retaining the interpreter
    /// as the differential reference backend.
    pub fn enable_block_backend(&mut self) {
        self.block_backend = true;
    }

    pub fn set_execution_host(&mut self, host: Rc<RefCell<dyn ExecutionHost>>) {
        self.execution_host = Some(host);
    }

    /// The generated fixtures write diagnostics into fixed stack slots. The
    /// slot addresses are configured explicitly here; they are not part of a
    /// general guest ABI.
    fn configure_fixture_results(&mut self) {
        let top = self
            .runtime
            .image
            .stack_base
            .checked_add(self.runtime.image.stack_size)
            .map(|top| top & !0xF);
        self.fixture_main_result = top.map(|top| top.wrapping_sub(0x20));
        self.fixture_thread_result_offset = Some(0x10);
    }

    pub fn runtime(&self) -> &TitleRuntime {
        &self.runtime
    }

    /// Attaches title metadata parsed by the adapted legacy manifest parser.
    /// This records metadata only; it never opens a package or authorises a
    /// title binary.
    pub fn attach_manifest(&mut self, text: &str) -> Result<(), ExecutionError> {
        let manifest = TitleManifest::parse(text);
        if manifest.title_id == 0 {
            return Err(ExecutionError::Load(LoadError::Unsupported(
                "manifest title id is missing",
            )));
        }
        self.runtime.manifest = Some(manifest);
        Ok(())
    }

    pub fn run(mut self) -> Result<ExecutionReport, ExecutionError> {
        self.runtime.begin_frame().map_err(ExecutionError::Thread)?;
        let image = &self.runtime.image;
        let entry = image.entry_va;
        let stack_top = image
            .stack_base
            .checked_add(image.stack_size)
            .ok_or(ExecutionError::StackBounds)?;
        let stack_top = stack_top & !0xF;
        // Run the parsed guest callbacks through the same checked CPU backend,
        // in PE order, before the executable entry point. No host/native TLS
        // rewriting or Windows code pointers are used.
        for address in self.runtime.image.tls_callbacks.clone() {
            let mut callback = CpuContext {
                id: self.main_thread,
                stack_top,
                registers: Registers {
                    rip: address,
                    rsp: stack_top
                        .checked_sub(32)
                        .ok_or(ExecutionError::StackBounds)?,
                    rcx: self.runtime.image.image_base,
                    rdx: 1,
                    r8: 0,
                    ..Default::default()
                },
            };
            self.push_sentinel(&mut callback)?;
            if self.run_context(&mut callback)? != HaltReason::Returned {
                return Err(ExecutionError::HostService {
                    service: "TLS_PROCESS_ATTACH",
                    detail: format!("callback {address:#x} terminated the process before entry"),
                });
            }
            self.runtime.tls_callbacks_run += 1;
        }
        let mut main = CpuContext {
            id: self.main_thread,
            stack_top,
            registers: Registers {
                rip: entry,
                rsp: stack_top,
                ..Default::default()
            },
        };
        self.push_sentinel(&mut main)?;
        let halt = self.run_context(&mut main)?;
        self.contexts.insert(main.id, main);
        let main = self
            .contexts
            .get(&self.main_thread)
            .expect("main context retained");
        let fixture_main_marker = self
            .fixture_main_result
            .and_then(|address| self.read_u64(address).ok());
        let (exit_code, halt_reason) = match halt {
            HaltReason::ExitProcess => (self.process_exit.unwrap_or(0), HaltReason::ExitProcess),
            HaltReason::Returned => (main.registers.rax as u32, HaltReason::Returned),
        };
        self.runtime.stop().map_err(ExecutionError::Thread)?;
        self.runtime
            .scheduler
            .exit(self.main_thread)
            .map_err(ExecutionError::Thread)?;
        Ok(ExecutionReport {
            total_hle_calls: self.total_hle_calls,
            exit_code,
            instructions: self.steps,
            hle_calls: self.hle_calls,
            graphics_commands: self.graphics,
            threads_started: self.threads_started,
            threads_finished: self.threads_finished,
            main_thread: self.main_thread,
            active_threads: self.runtime.scheduler.active_count(),
            fixture_thread_markers: self.fixture_thread_markers,
            fixture_main_marker,
            console_instructions: self.console_instructions,
            block_cache_hits: self.block_cache.hits,
            block_cache_misses: self.block_cache.misses,
            block_backend: self.block_backend,
            hle_dispatch_ns: self.hle_dispatch_ns,
            thread_schedule_ns: self.thread_schedule_ns,
            tls_callbacks_run: self.runtime.tls_callbacks_run,
            manifest: self.runtime.manifest.clone(),
            lifecycle: self.runtime.lifecycle,
            halt: halt_reason,
        })
    }

    fn run_context(&mut self, context: &mut CpuContext) -> Result<HaltReason, ExecutionError> {
        if self.block_backend {
            return self.run_context_fast(context);
        }
        loop {
            self.poll_execution_host()?;
            if self.steps >= self.max_steps {
                return Err(ExecutionError::StepLimit {
                    steps: self.steps,
                    limit: self.max_steps,
                });
            }
            self.steps = self.steps.saturating_add(1);
            if let Some(halt) = self.step(context)? {
                return Ok(halt);
            }
        }
    }

    /// Reference interpreter path: decode and execute one instruction.
    fn step(&mut self, context: &mut CpuContext) -> Result<Option<HaltReason>, ExecutionError> {
        let current = context.registers.rip;
        let step = self.decode_step(current)?;
        self.execute_step(context, &step, current)
    }

    fn decode_step(&self, current: u64) -> Result<CachedStep, ExecutionError> {
        // Fetch only mapped bytes in one region lookup. A short instruction at
        // the end of a code region must decode (or fail as invalid), not fail
        // a fixed 15-byte read.
        let prefix = self
            .runtime
            .image
            .read_prefix(current, 15)
            .map_err(|_| ExecutionError::InvalidInstruction { address: current })?;
        let mut bytes = [0u8; 15];
        bytes[..prefix.len()].copy_from_slice(prefix);
        let bytes = &bytes[..prefix.len()];
        if let Some((instruction, length)) = decode_console(bytes) {
            return Ok(CachedStep::Console {
                instruction,
                length: length as u8,
            });
        }
        let mut decoder = Decoder::with_ip(64, bytes, current, DecoderOptions::NONE);
        let instruction = decoder.decode();
        if instruction.is_invalid() {
            return Err(ExecutionError::InvalidInstruction { address: current });
        }
        Ok(CachedStep::Iced(instruction))
    }

    fn execute_step(
        &mut self,
        context: &mut CpuContext,
        step: &CachedStep,
        current: u64,
    ) -> Result<Option<HaltReason>, ExecutionError> {
        let length = u64::from(step.length());
        let next = current
            .checked_add(length)
            .ok_or(ExecutionError::AddressOverflow)?;
        context.registers.rip = next;
        match step {
            CachedStep::Console { instruction, .. } => {
                self.execute_console(context, *instruction, current)?;
                self.console_instructions = self.console_instructions.saturating_add(1);
                Ok(None)
            }
            CachedStep::Iced(instruction) => {
                self.execute_instruction(context, instruction, current, next)
            }
            CachedStep::Fast(op) => self.execute_fast(context, op, next),
        }
    }

    fn fast_register(instruction: &Instruction, index: u32) -> Option<(u8, u8)> {
        let kind = match index {
            0 => instruction.op0_kind(),
            1 => instruction.op1_kind(),
            _ => return None,
        };
        if kind != OpKind::Register {
            return None;
        }
        let register = match index {
            0 => instruction.op0_register(),
            _ => instruction.op1_register(),
        };
        if matches!(
            register,
            Register::AH | Register::BH | Register::CH | Register::DH
        ) {
            return None;
        }
        Some((Registers::slot(register)? as u8, register.size() as u8))
    }

    fn fast_immediate(instruction: &Instruction, index: u32) -> Option<u64> {
        let kind = match index {
            0 => instruction.op0_kind(),
            1 => instruction.op1_kind(),
            _ => return None,
        };
        match kind {
            OpKind::Immediate8 => Some(u64::from(instruction.immediate8())),
            OpKind::Immediate8to16 => Some(u64::from(instruction.immediate8to16() as u16)),
            OpKind::Immediate8to32 => Some(u64::from(instruction.immediate8to32() as u32)),
            OpKind::Immediate8to64 => Some(instruction.immediate8to64() as u64),
            OpKind::Immediate16 => Some(u64::from(instruction.immediate16())),
            OpKind::Immediate32 => Some(u64::from(instruction.immediate32())),
            OpKind::Immediate32to64 => Some(instruction.immediate32to64() as u64),
            OpKind::Immediate64 => Some(instruction.immediate64()),
            _ => None,
        }
    }

    fn fast_op(&self, instruction: &Instruction) -> Option<FastOp> {
        let len = instruction.len() as u8;
        let target = || match instruction.op0_kind() {
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                Some(instruction.near_branch64())
            }
            _ => None,
        };
        match instruction.mnemonic() {
            Mnemonic::Nop => Some(FastOp::Nop { len }),
            Mnemonic::Mov => {
                let (dst, size) = Self::fast_register(instruction, 0)?;
                if let Some((src, src_size)) = Self::fast_register(instruction, 1) {
                    Some(FastOp::MovRegReg {
                        dst,
                        src,
                        dst_size: size,
                        src_size,
                        len,
                    })
                } else {
                    let value = Self::fast_immediate(instruction, 1)?;
                    Some(FastOp::MovRegImm {
                        dst,
                        size,
                        value,
                        len,
                    })
                }
            }
            Mnemonic::Add | Mnemonic::Sub | Mnemonic::Xor | Mnemonic::And | Mnemonic::Or => {
                let (dst, size) = Self::fast_register(instruction, 0)?;
                let mnemonic = instruction.mnemonic();
                if let Some((src, src_size)) = Self::fast_register(instruction, 1) {
                    Some(match mnemonic {
                        Mnemonic::Add => FastOp::AddRegReg {
                            dst,
                            src,
                            dst_size: size,
                            src_size,
                            len,
                        },
                        Mnemonic::Sub => FastOp::SubRegReg {
                            dst,
                            src,
                            dst_size: size,
                            src_size,
                            len,
                        },
                        Mnemonic::Xor => FastOp::XorRegReg {
                            dst,
                            src,
                            dst_size: size,
                            src_size,
                            len,
                        },
                        Mnemonic::And => FastOp::AndRegReg {
                            dst,
                            src,
                            dst_size: size,
                            src_size,
                            len,
                        },
                        _ => FastOp::OrRegReg {
                            dst,
                            src,
                            dst_size: size,
                            src_size,
                            len,
                        },
                    })
                } else {
                    let value = Self::fast_immediate(instruction, 1)?;
                    Some(match mnemonic {
                        Mnemonic::Add => FastOp::AddRegImm {
                            dst,
                            size,
                            value,
                            len,
                        },
                        Mnemonic::Sub => FastOp::SubRegImm {
                            dst,
                            size,
                            value,
                            len,
                        },
                        Mnemonic::Xor => FastOp::XorRegImm {
                            dst,
                            size,
                            value,
                            len,
                        },
                        Mnemonic::And => FastOp::AndRegImm {
                            dst,
                            size,
                            value,
                            len,
                        },
                        _ => FastOp::OrRegImm {
                            dst,
                            size,
                            value,
                            len,
                        },
                    })
                }
            }
            Mnemonic::Inc | Mnemonic::Dec => {
                let (dst, size) = Self::fast_register(instruction, 0)?;
                Some(FastOp::IncDecReg {
                    dst,
                    size,
                    dec: instruction.mnemonic() == Mnemonic::Dec,
                    len,
                })
            }
            Mnemonic::Cmp | Mnemonic::Test => {
                let (lhs, size) = Self::fast_register(instruction, 0)?;
                let test = instruction.mnemonic() == Mnemonic::Test;
                if let Some((rhs, src_size)) = Self::fast_register(instruction, 1) {
                    Some(FastOp::CmpRegReg {
                        lhs,
                        rhs,
                        dst_size: size,
                        src_size,
                        test,
                        len,
                    })
                } else {
                    let value = Self::fast_immediate(instruction, 1)?;
                    Some(FastOp::CmpRegImm {
                        lhs,
                        size,
                        value,
                        test,
                        len,
                    })
                }
            }
            Mnemonic::Neg => {
                let (dst, size) = Self::fast_register(instruction, 0)?;
                Some(FastOp::NegReg { dst, size, len })
            }
            Mnemonic::Not => {
                let (dst, size) = Self::fast_register(instruction, 0)?;
                Some(FastOp::NotReg { dst, size, len })
            }
            Mnemonic::Xchg => {
                let (lhs, size) = Self::fast_register(instruction, 0)?;
                let (rhs, rhs_size) = Self::fast_register(instruction, 1)?;
                if size != rhs_size {
                    return None;
                }
                Some(FastOp::XchgRegReg {
                    lhs,
                    rhs,
                    size,
                    len,
                })
            }
            Mnemonic::Movzx | Mnemonic::Movsx => {
                let (dst, dst_size) = Self::fast_register(instruction, 0)?;
                let (src, src_size) = Self::fast_register(instruction, 1)?;
                if src_size >= dst_size {
                    return None;
                }
                Some(FastOp::MovExtend {
                    dst,
                    src,
                    dst_size,
                    src_size,
                    signed: instruction.mnemonic() == Mnemonic::Movsx,
                    len,
                })
            }
            Mnemonic::Leave => Some(FastOp::Leave { len }),
            Mnemonic::Push => {
                let (src, _) = Self::fast_register(instruction, 0)?;
                Some(FastOp::PushReg { src, len })
            }
            Mnemonic::Pop => {
                let (dst, _) = Self::fast_register(instruction, 0)?;
                Some(FastOp::PopReg { dst, len })
            }
            Mnemonic::Jmp => Some(FastOp::Jmp {
                target: target()?,
                len,
            }),
            mnemonic @ (Mnemonic::Je
            | Mnemonic::Jne
            | Mnemonic::Jb
            | Mnemonic::Jae
            | Mnemonic::Jbe
            | Mnemonic::Ja
            | Mnemonic::Jl
            | Mnemonic::Jge
            | Mnemonic::Jle
            | Mnemonic::Jg
            | Mnemonic::Js
            | Mnemonic::Jns
            | Mnemonic::Jo
            | Mnemonic::Jno
            | Mnemonic::Jp
            | Mnemonic::Jnp) => Some(FastOp::Jcc {
                condition: condition_for(mnemonic)?,
                target: target()?,
                len,
            }),
            Mnemonic::Ret => {
                let adjust = if instruction.op_count() > 0
                    && instruction.op0_kind() == OpKind::Immediate16
                {
                    u64::from(instruction.immediate16())
                } else {
                    0
                };
                Some(FastOp::Ret { adjust, len })
            }
            _ => None,
        }
    }

    fn execute_fast(
        &mut self,
        context: &mut CpuContext,
        op: &FastOp,
        next: u64,
    ) -> Result<Option<HaltReason>, ExecutionError> {
        match *op {
            FastOp::MovRegImm {
                dst, size, value, ..
            } => context.registers.set_slot(dst, size, value),
            FastOp::MovRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            } => {
                let value = context.registers.get_slot(src, src_size);
                context.registers.set_slot(dst, dst_size, value);
            }
            FastOp::AddRegImm {
                dst, size, value, ..
            }
            | FastOp::SubRegImm {
                dst, size, value, ..
            }
            | FastOp::XorRegImm {
                dst, size, value, ..
            }
            | FastOp::AndRegImm {
                dst, size, value, ..
            }
            | FastOp::OrRegImm {
                dst, size, value, ..
            } => {
                let left = context.registers.get_slot(dst, size);
                let result = match *op {
                    FastOp::AddRegImm { .. } => left.wrapping_add(value),
                    FastOp::SubRegImm { .. } => left.wrapping_sub(value),
                    FastOp::XorRegImm { .. } => left ^ value,
                    FastOp::AndRegImm { .. } => left & value,
                    _ => left | value,
                };
                let result = mask(result, usize::from(size));
                match *op {
                    FastOp::AddRegImm { .. } => set_add_flags(
                        &mut context.registers,
                        left,
                        value,
                        result,
                        usize::from(size),
                    ),
                    FastOp::SubRegImm { .. } => set_sub_flags(
                        &mut context.registers,
                        left,
                        value,
                        result,
                        usize::from(size),
                    ),
                    _ => set_logic_flags(&mut context.registers, result, usize::from(size)),
                }
                context.registers.set_slot(dst, size, result);
            }
            FastOp::AddRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            }
            | FastOp::SubRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            }
            | FastOp::XorRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            }
            | FastOp::AndRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            }
            | FastOp::OrRegReg {
                dst,
                src,
                dst_size,
                src_size,
                ..
            } => {
                let left = context.registers.get_slot(dst, dst_size);
                let right = context.registers.get_slot(src, src_size);
                let result = match *op {
                    FastOp::AddRegReg { .. } => left.wrapping_add(right),
                    FastOp::SubRegReg { .. } => left.wrapping_sub(right),
                    FastOp::XorRegReg { .. } => left ^ right,
                    FastOp::AndRegReg { .. } => left & right,
                    _ => left | right,
                };
                let result = mask(result, usize::from(dst_size));
                match *op {
                    FastOp::AddRegReg { .. } => set_add_flags(
                        &mut context.registers,
                        left,
                        right,
                        result,
                        usize::from(dst_size),
                    ),
                    FastOp::SubRegReg { .. } => set_sub_flags(
                        &mut context.registers,
                        left,
                        right,
                        result,
                        usize::from(dst_size),
                    ),
                    _ => set_logic_flags(&mut context.registers, result, usize::from(dst_size)),
                }
                context.registers.set_slot(dst, dst_size, result);
            }
            FastOp::IncDecReg { dst, size, dec, .. } => {
                let original = context.registers.get_slot(dst, size);
                let value = mask(
                    if dec {
                        original.wrapping_sub(1)
                    } else {
                        original.wrapping_add(1)
                    },
                    usize::from(size),
                );
                set_incdec_flags(
                    &mut context.registers,
                    original,
                    value,
                    usize::from(size),
                    dec,
                );
                context.registers.set_slot(dst, size, value);
            }
            FastOp::NegReg { dst, size, .. } => {
                let value = context.registers.get_slot(dst, size);
                let result = mask(0u64.wrapping_sub(value), usize::from(size));
                set_sub_flags(&mut context.registers, 0, value, result, usize::from(size));
                context.registers.set_slot(dst, size, result);
            }
            FastOp::NotReg { dst, size, .. } => {
                let value = mask(!context.registers.get_slot(dst, size), usize::from(size));
                context.registers.set_slot(dst, size, value);
            }
            FastOp::XchgRegReg { lhs, rhs, size, .. } => {
                let left = context.registers.get_slot(lhs, size);
                let right = context.registers.get_slot(rhs, size);
                context.registers.set_slot(lhs, size, right);
                context.registers.set_slot(rhs, size, left);
            }
            FastOp::MovExtend {
                dst,
                src,
                dst_size,
                src_size,
                signed,
                ..
            } => {
                let source = context.registers.get_slot(src, src_size);
                let value = if signed {
                    let shift = 64 - u32::from(src_size) * 8;
                    ((source << shift) as i64 >> shift) as u64
                } else {
                    source
                };
                context.registers.set_slot(dst, dst_size, value);
            }
            FastOp::Leave { .. } => {
                context.registers.rsp = context.registers.rbp;
                let value = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                context.registers.rbp = value;
            }
            FastOp::CmpRegImm {
                lhs,
                size,
                value,
                test,
                ..
            } => {
                let left = context.registers.get_slot(lhs, size);
                if test {
                    set_logic_flags(&mut context.registers, left & value, usize::from(size));
                } else {
                    set_sub_flags(
                        &mut context.registers,
                        left,
                        mask(value, usize::from(size)),
                        left.wrapping_sub(mask(value, usize::from(size))),
                        usize::from(size),
                    );
                }
            }
            FastOp::CmpRegReg {
                lhs,
                rhs,
                dst_size,
                src_size,
                test,
                ..
            } => {
                let left = context.registers.get_slot(lhs, dst_size);
                let right = context.registers.get_slot(rhs, src_size);
                if test {
                    set_logic_flags(&mut context.registers, left & right, usize::from(dst_size));
                } else {
                    set_sub_flags(
                        &mut context.registers,
                        left,
                        right,
                        left.wrapping_sub(right),
                        usize::from(dst_size),
                    );
                }
            }
            FastOp::PushReg { src, .. } => {
                let value = context.registers.raw_get(src);
                context.registers.rsp = context.registers.rsp.wrapping_sub(8);
                self.write_u64(context.registers.rsp, value)?;
            }
            FastOp::PopReg { dst, .. } => {
                let value = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                context.registers.raw_set(dst, value);
            }
            FastOp::Jmp { target, .. } => context.registers.rip = target,
            FastOp::Jcc {
                condition, target, ..
            } => {
                if condition.holds(&context.registers) {
                    context.registers.rip = target;
                } else {
                    context.registers.rip = next;
                }
            }
            FastOp::Ret { adjust, .. } => {
                let target = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                context.registers.rsp = context.registers.rsp.wrapping_add(adjust);
                if target == EXIT_SENTINEL {
                    return Ok(Some(HaltReason::Returned));
                }
                context.registers.rip = target;
            }
            FastOp::Nop { .. } => {}
        }
        Ok(None)
    }

    fn execute_instruction(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        current: u64,
        next: u64,
    ) -> Result<Option<HaltReason>, ExecutionError> {
        let mnemonic = instruction.mnemonic();
        match mnemonic {
            Mnemonic::Nop => {}
            Mnemonic::Mov => {
                let size = self
                    .operand_size(instruction, 0)
                    .or_else(|| self.operand_size(instruction, 1))
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let value = self.read_operand(context, instruction, 1, size)?;
                self.write_operand(context, instruction, 0, size, value)?;
            }
            Mnemonic::Lea => {
                let address = self.effective_address(context, instruction)?;
                self.write_operand(context, instruction, 0, 8, address)?;
            }
            Mnemonic::Sub | Mnemonic::Add => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                let value = if mnemonic == Mnemonic::Sub {
                    left.wrapping_sub(right)
                } else {
                    left.wrapping_add(right)
                };
                if mnemonic == Mnemonic::Sub {
                    set_sub_flags(&mut context.registers, left, right, value, size);
                } else {
                    set_add_flags(&mut context.registers, left, right, value, size);
                }
                let value = mask(value, size);
                self.write_operand(context, instruction, 0, size, value)?;
            }
            Mnemonic::Xor => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                let value = mask(left ^ right, size);
                set_logic_flags(&mut context.registers, value, size);
                self.write_operand(context, instruction, 0, size, value)?;
            }
            Mnemonic::And | Mnemonic::Or => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                let value = mask(
                    if mnemonic == Mnemonic::And {
                        left & right
                    } else {
                        left | right
                    },
                    size,
                );
                set_logic_flags(&mut context.registers, value, size);
                self.write_operand(context, instruction, 0, size, value)?;
            }
            Mnemonic::Dec | Mnemonic::Inc => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let original = self.read_operand(context, instruction, 0, size)?;
                let value = mask(
                    if mnemonic == Mnemonic::Dec {
                        original.wrapping_sub(1)
                    } else {
                        original.wrapping_add(1)
                    },
                    size,
                );
                set_incdec_flags(
                    &mut context.registers,
                    original,
                    value,
                    size,
                    mnemonic == Mnemonic::Dec,
                );
                self.write_operand(context, instruction, 0, size, value)?;
            }
            Mnemonic::Cmp | Mnemonic::Test => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                if mnemonic == Mnemonic::Cmp {
                    set_sub_flags(
                        &mut context.registers,
                        left,
                        right,
                        left.wrapping_sub(right),
                        size,
                    );
                } else {
                    set_logic_flags(&mut context.registers, left & right, size);
                }
            }
            Mnemonic::Neg => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let value = self.read_operand(context, instruction, 0, size)?;
                let result = mask(0u64.wrapping_sub(value), size);
                set_sub_flags(&mut context.registers, 0, value, result, size);
                self.write_operand(context, instruction, 0, size, result)?;
            }
            Mnemonic::Not => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let value = self.read_operand(context, instruction, 0, size)?;
                self.write_operand(context, instruction, 0, size, mask(!value, size))?;
            }
            Mnemonic::Xchg => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                self.write_operand(context, instruction, 0, size, right)?;
                self.write_operand(context, instruction, 1, size, left)?;
            }
            Mnemonic::Xadd => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let left = self.read_operand(context, instruction, 0, size)?;
                let right = self.read_operand(context, instruction, 1, size)?;
                let result = mask(left.wrapping_add(right), size);
                set_add_flags(&mut context.registers, left, right, result, size);
                self.write_operand(context, instruction, 0, size, result)?;
                self.write_operand(context, instruction, 1, size, left)?;
            }
            Mnemonic::Cmpxchg => {
                let size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let accumulator = match size {
                    1 => Register::AL,
                    2 => Register::AX,
                    4 => Register::EAX,
                    _ => Register::RAX,
                };
                let current_value = context.registers.get(accumulator)?;
                let destination = self.read_operand(context, instruction, 0, size)?;
                let source = self.read_operand(context, instruction, 1, size)?;
                set_sub_flags(
                    &mut context.registers,
                    current_value,
                    destination,
                    current_value.wrapping_sub(destination),
                    size,
                );
                if current_value == destination {
                    self.write_operand(context, instruction, 0, size, source)?;
                } else {
                    context.registers.set(accumulator, destination)?;
                }
            }
            Mnemonic::Movzx | Mnemonic::Movsx => {
                let dst_size = self.operand_size(instruction, 0).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let src_size = self.operand_size(instruction, 1).ok_or(
                    ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    },
                )?;
                let source = self.read_operand(context, instruction, 1, src_size)?;
                let value = if mnemonic == Mnemonic::Movsx {
                    let shift = 64 - src_size * 8;
                    ((source << shift) as i64 >> shift) as u64
                } else {
                    source
                };
                self.write_operand(context, instruction, 0, dst_size, value)?;
            }
            Mnemonic::Leave => {
                context.registers.rsp = context.registers.rbp;
                let value = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                context.registers.rbp = value;
            }
            Mnemonic::Movd | Mnemonic::Movq => {
                let width = if mnemonic == Mnemonic::Movd { 4 } else { 8 };
                match instruction.op0_kind() {
                    OpKind::Memory => {
                        if let Some(slot) = Registers::xmm_slot(instruction.op1_register()) {
                            let value = context.registers.xmm[slot] as u64;
                            self.write_operand(context, instruction, 0, width, value)?;
                        } else {
                            let value = self.read_operand(context, instruction, 1, width)?;
                            self.write_operand(context, instruction, 0, width, value)?;
                        }
                    }
                    OpKind::Register => {
                        let dst_is_xmm = Registers::xmm_slot(instruction.op0_register()).is_some();
                        if dst_is_xmm {
                            let value = self.read_operand(context, instruction, 1, width)?;
                            self.simd_store(context, instruction, u128::from(value))?;
                        } else {
                            let slot = Registers::xmm_slot(instruction.op1_register()).ok_or(
                                ExecutionError::UnsupportedRegister(
                                    instruction.op1_register() as u32
                                ),
                            )?;
                            let value = context.registers.xmm[slot] as u64;
                            self.write_operand(context, instruction, 0, width, value)?;
                        }
                    }
                    _ => return Err(ExecutionError::UnsupportedOperand(0)),
                }
            }
            Mnemonic::Movdqu | Mnemonic::Movups | Mnemonic::Movaps => {
                let value = self.simd_operand(context, instruction, 1)?;
                self.simd_store(context, instruction, value)?;
            }
            Mnemonic::Pxor | Mnemonic::Por | Mnemonic::Pand => {
                let left = self.simd_operand(context, instruction, 0)?;
                let right = self.simd_operand(context, instruction, 1)?;
                let value = match mnemonic {
                    Mnemonic::Pxor => left ^ right,
                    Mnemonic::Por => left | right,
                    _ => left & right,
                };
                self.simd_store(context, instruction, value)?;
            }
            Mnemonic::Paddd | Mnemonic::Psubd => {
                let left = self.simd_operand(context, instruction, 0)?;
                let right = self.simd_operand(context, instruction, 1)?;
                let mut lanes = left.to_le_bytes();
                let rhs = right.to_le_bytes();
                for lane in 0..4 {
                    let offset = lane * 4;
                    let a = u32::from_le_bytes(lanes[offset..offset + 4].try_into().unwrap());
                    let b = u32::from_le_bytes(rhs[offset..offset + 4].try_into().unwrap());
                    let value = if mnemonic == Mnemonic::Paddd {
                        a.wrapping_add(b)
                    } else {
                        a.wrapping_sub(b)
                    };
                    lanes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
                self.simd_store(context, instruction, u128::from_le_bytes(lanes))?;
            }
            Mnemonic::Addss | Mnemonic::Subss | Mnemonic::Mulss | Mnemonic::Divss => {
                let left = self.simd_operand(context, instruction, 0)?;
                let right = self.simd_scalar_operand(context, instruction, 1)?;
                let a = f32::from_bits(left as u32);
                let b = f32::from_bits(right as u32);
                let value = match mnemonic {
                    Mnemonic::Addss => a + b,
                    Mnemonic::Subss => a - b,
                    Mnemonic::Mulss => a * b,
                    _ => a / b,
                };
                let merged = (left & !u128::from(u32::MAX)) | u128::from(value.to_bits());
                self.simd_store(context, instruction, merged)?;
            }
            Mnemonic::Addps | Mnemonic::Subps | Mnemonic::Mulps | Mnemonic::Divps => {
                let left = self.simd_operand(context, instruction, 0)?;
                let right = self.simd_operand(context, instruction, 1)?;
                let mut result = [0f32; 4];
                let left_bytes = left.to_le_bytes();
                let right_bytes = right.to_le_bytes();
                for (lane, output) in result.iter_mut().enumerate() {
                    let offset = lane * 4;
                    let a = f32::from_bits(u32::from_le_bytes(
                        left_bytes[offset..offset + 4].try_into().unwrap(),
                    ));
                    let b = f32::from_bits(u32::from_le_bytes(
                        right_bytes[offset..offset + 4].try_into().unwrap(),
                    ));
                    *output = match mnemonic {
                        Mnemonic::Addps => a + b,
                        Mnemonic::Subps => a - b,
                        Mnemonic::Mulps => a * b,
                        _ => a / b,
                    };
                }
                let mut bytes = [0u8; 16];
                for (lane, value) in result.iter().enumerate() {
                    bytes[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_bits().to_le_bytes());
                }
                self.simd_store(context, instruction, u128::from_le_bytes(bytes))?;
            }
            Mnemonic::Comiss | Mnemonic::Ucomiss => {
                let left = self.simd_operand(context, instruction, 0)?;
                let right = self.simd_scalar_operand(context, instruction, 1)?;
                let a = f32::from_bits(left as u32);
                let b = f32::from_bits(right as u32);
                if a.is_nan() || b.is_nan() {
                    context.registers.zero_flag = true;
                    context.registers.carry_flag = true;
                    context.registers.parity_flag = true;
                } else {
                    context.registers.zero_flag = a == b;
                    context.registers.carry_flag = a < b;
                    context.registers.parity_flag = false;
                }
            }
            Mnemonic::Jmp => {
                context.registers.rip = self.call_target(context, instruction)?;
            }
            mnemonic @ (Mnemonic::Je
            | Mnemonic::Jne
            | Mnemonic::Jb
            | Mnemonic::Jae
            | Mnemonic::Jbe
            | Mnemonic::Ja
            | Mnemonic::Jl
            | Mnemonic::Jge
            | Mnemonic::Jle
            | Mnemonic::Jg
            | Mnemonic::Js
            | Mnemonic::Jns
            | Mnemonic::Jo
            | Mnemonic::Jno
            | Mnemonic::Jp
            | Mnemonic::Jnp) => {
                let condition =
                    condition_for(mnemonic).ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                if condition.holds(&context.registers) {
                    context.registers.rip = self.direct_branch(instruction, current, mnemonic)?;
                }
            }
            Mnemonic::Push => {
                let value = self.read_operand(context, instruction, 0, 8)?;
                context.registers.rsp = context.registers.rsp.wrapping_sub(8);
                self.write_u64(context.registers.rsp, value)?;
            }
            Mnemonic::Pop => {
                let value = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                self.write_operand(context, instruction, 0, 8, value)?;
            }
            Mnemonic::Call => {
                let target = self.call_target(context, instruction)?;
                if target & HLE_TAG_MASK == HLE_BINDING_TAG {
                    // HLE is a host trap, not a guest callee: it has no return
                    // instruction, so the guest stack must stay unchanged.
                    let id = HleId((target & 0xFFFF_FFFF) as u32);
                    let dispatch_started = Instant::now();
                    let outcome = self.dispatch_hle(context, id)?;
                    self.hle_dispatch_ns = self
                        .hle_dispatch_ns
                        .saturating_add(dispatch_started.elapsed().as_nanos());
                    match outcome {
                        HleOutcome::Returned(value) => context.registers.rax = value,
                        HleOutcome::ProcessExit(code) => {
                            self.process_exit = Some(code);
                            return Ok(Some(HaltReason::ExitProcess));
                        }
                    }
                } else {
                    self.write_u64(context.registers.rsp.wrapping_sub(8), next)?;
                    context.registers.rsp = context.registers.rsp.wrapping_sub(8);
                    context.registers.rip = target;
                }
            }
            Mnemonic::Ret => {
                let target = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                if instruction.op_count() > 0 && instruction.op0_kind() == OpKind::Immediate16 {
                    context.registers.rsp = context
                        .registers
                        .rsp
                        .wrapping_add(u64::from(instruction.immediate16()));
                }
                if target == EXIT_SENTINEL {
                    return Ok(Some(HaltReason::Returned));
                }
                context.registers.rip = target;
            }
            _ => {
                return Err(ExecutionError::UnsupportedInstruction {
                    address: current,
                    mnemonic: format!("{mnemonic:?}"),
                });
            }
        }
        Ok(None)
    }

    /// A block is decoded once and reused until the guest writes executable
    /// memory. The loop is bounded, and control-flow ends a block so the next
    /// lookup starts at the real destination.
    fn run_context_fast(&mut self, context: &mut CpuContext) -> Result<HaltReason, ExecutionError> {
        loop {
            if self.steps >= self.max_steps {
                return Err(ExecutionError::StepLimit {
                    steps: self.steps,
                    limit: self.max_steps,
                });
            }
            let generation = self.runtime.image.code_generation();
            let block = self.block_for(context.registers.rip, generation)?;
            for step in block.iter() {
                self.poll_execution_host()?;
                if self.steps >= self.max_steps {
                    return Err(ExecutionError::StepLimit {
                        steps: self.steps,
                        limit: self.max_steps,
                    });
                }
                let current = context.registers.rip;
                self.steps = self.steps.saturating_add(1);
                if let Some(halt) = self.execute_step(context, step, current)? {
                    return Ok(halt);
                }
                if self.runtime.image.code_generation() != generation {
                    break;
                }
            }
        }
    }

    fn poll_execution_host(&self) -> Result<(), ExecutionError> {
        if self.steps.is_multiple_of(65536)
            && let Some(host) = &self.execution_host
        {
            host.try_borrow_mut()
                .map_err(|_| ExecutionError::HostService {
                    service: "desktop events",
                    detail: "reentrant callback".into(),
                })?
                .poll_events()
                .map_err(|detail| ExecutionError::HostService {
                    service: "desktop events",
                    detail,
                })?;
        }
        Ok(())
    }

    fn block_for(
        &mut self,
        start: u64,
        generation: u64,
    ) -> Result<Rc<Vec<CachedStep>>, ExecutionError> {
        if self
            .block_cache
            .blocks
            .values()
            .next()
            .is_some_and(|block| block.generation != generation)
        {
            self.block_cache.blocks.clear();
        }
        if let Some(block) = self.block_cache.blocks.get(&start) {
            self.block_cache.hits = self.block_cache.hits.saturating_add(1);
            return Ok(block.steps.clone());
        }
        self.block_cache.misses = self.block_cache.misses.saturating_add(1);
        if self.block_cache.blocks.len() >= MAX_CACHED_BLOCKS {
            // The cache is bounded: a guest that generates many distinct entry
            // addresses cannot grow host memory without limit.
            self.block_cache.blocks.clear();
        }
        let mut steps = Vec::with_capacity(32);
        let mut cursor = start;
        for _ in 0..32 {
            let step = match self.decode_step(cursor)? {
                CachedStep::Iced(instruction) => self
                    .fast_op(&instruction)
                    .map(CachedStep::Fast)
                    .unwrap_or(CachedStep::Iced(instruction)),
                other => other,
            };
            let length = u64::from(step.length());
            let control = step.is_control_flow();
            steps.push(step);
            cursor = cursor
                .checked_add(length)
                .ok_or(ExecutionError::AddressOverflow)?;
            if control {
                break;
            }
        }
        let steps = Rc::new(steps);
        self.block_cache.blocks.insert(
            start,
            DecodedBlock {
                generation,
                steps: steps.clone(),
            },
        );
        Ok(steps)
    }

    fn direct_branch(
        &self,
        instruction: &Instruction,
        address: u64,
        mnemonic: Mnemonic,
    ) -> Result<u64, ExecutionError> {
        match instruction.op0_kind() {
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                Ok(instruction.near_branch64())
            }
            _ => Err(ExecutionError::UnsupportedInstruction {
                address,
                mnemonic: format!("{mnemonic:?} indirect"),
            }),
        }
    }

    fn execute_console(
        &mut self,
        context: &mut CpuContext,
        instruction: ConsoleOnly,
        address: u64,
    ) -> Result<(), ExecutionError> {
        match instruction {
            ConsoleOnly::Clwb | ConsoleOnly::Monitorx | ConsoleOnly::Mwaitx => {}
            ConsoleOnly::Clzero => {
                self.zero_cache_line(context.registers.rax)?;
            }
            ConsoleOnly::ClzeroLoop { end_reg } => {
                let start = context.registers.rax;
                let end = context.registers.get_by_index(end_reg)?;
                if end <= start {
                    return Err(ExecutionError::InvalidInstruction { address });
                }
                if end - start > 1 << 20 {
                    return Err(ExecutionError::UnsupportedInstruction {
                        address,
                        mnemonic: "clzero-loop-span".into(),
                    });
                }
                let mut line = start;
                while line < end {
                    self.zero_cache_line(line)?;
                    line = line.wrapping_add(64);
                }
                context.registers.rax = end;
            }
            ConsoleOnly::Rdpru => {
                // A monotonic instruction-count performance counter. EDX:EAX.
                context.registers.rax = self.steps;
                context.registers.rdx = 0;
            }
            ConsoleOnly::Rdpid(register) => {
                context.registers.set_by_index(register, 0)?;
            }
            ConsoleOnly::Extrq { dst, src, len, idx } => {
                let dst = usize::from(dst);
                let (len, idx) = match src {
                    Some(src) => {
                        let value = context.registers.xmm[usize::from(src)] as u64;
                        ((value & 0x3F) as u8, ((value >> 8) & 0x3F) as u8)
                    }
                    None => (len, idx),
                };
                let value = legacy_extrq(context.registers.xmm[dst] as u64, len, idx);
                context.registers.xmm[dst] = u128::from(value);
            }
            ConsoleOnly::Insertq {
                dst,
                src,
                reg,
                len,
                idx,
            } => {
                let dst = usize::from(dst);
                let src = usize::from(src);
                let source = context.registers.xmm[src];
                let (len, idx) = if reg {
                    let high = (source >> 64) as u64;
                    ((high & 0x3F) as u8, ((high >> 8) & 0x3F) as u8)
                } else {
                    (len, idx)
                };
                let value =
                    legacy_insertq(context.registers.xmm[dst] as u64, source as u64, len, idx);
                context.registers.xmm[dst] =
                    (context.registers.xmm[dst] & !u128::from(u64::MAX)) | u128::from(value);
            }
            ConsoleOnly::Ud2 => {
                return Err(ExecutionError::InvalidInstruction { address });
            }
        }
        Ok(())
    }

    fn zero_cache_line(&mut self, address: u64) -> Result<(), ExecutionError> {
        self.runtime
            .image
            .write(address, &[0u8; 64])
            .map_err(ExecutionError::Load)
    }

    fn dispatch_hle(
        &mut self,
        context: &mut CpuContext,
        id: HleId,
    ) -> Result<HleOutcome, ExecutionError> {
        let function = HleFunction::from_id(id)
            .ok_or(ThreadError::UnknownHleFunction(id))
            .map_err(ExecutionError::Thread)?;
        self.total_hle_calls = self.total_hle_calls.saturating_add(1);
        if self.hle_calls.len() < MAX_DIAGNOSTIC_RECORDS {
            self.hle_calls.push(id);
        }
        let args = [
            context.registers.rcx,
            context.registers.rdx,
            context.registers.r8,
            context.registers.r9,
        ];
        match function {
            HleFunction::Memcpy
            | HleFunction::Memmove
            | HleFunction::Memset
            | HleFunction::Memcmp
            | HleFunction::Strlen => {
                let result = self.guest_crt(function, args)?;
                Ok(HleOutcome::Returned(result))
            }
            HleFunction::CreateThread => {
                // Win32 x64: RCX security attributes, RDX stack size, R8 start
                // address, R9 parameter. This synthetic HLE service keeps that
                // argument order so the fixture exercises the real ABI shape.
                let entry = args[2];
                let argument = args[3];
                let (base, size) = self
                    .runtime
                    .image
                    .allocate_stack(64 << 10)
                    .map_err(ExecutionError::Load)?;
                let id = self
                    .runtime
                    .start_thread(entry, base, size)
                    .map_err(ExecutionError::Thread)?;
                let stack_top = base.checked_add(size).ok_or(ExecutionError::StackBounds)? & !0xF;
                let mut child = CpuContext {
                    id,
                    stack_top,
                    registers: Registers {
                        rip: entry,
                        rsp: stack_top,
                        rcx: argument,
                        ..Default::default()
                    },
                };
                self.push_sentinel(&mut child)?;
                self.contexts.insert(id, child);
                self.threads_started = self.threads_started.saturating_add(1);
                Ok(HleOutcome::Returned(u64::from(id)))
            }
            HleFunction::WaitForSingleObject => {
                let id = u32::try_from(args[0])
                    .map_err(|_| ExecutionError::InvalidThreadHandle(args[0]))?;
                let timeout = u32::try_from(args[1])
                    .map_err(|_| ExecutionError::InvalidThreadHandle(args[1]))?;
                if self.runtime.scheduler.state(id).is_none() {
                    return Err(ExecutionError::InvalidThreadHandle(args[0]));
                }
                if self.runtime.scheduler.state(id) == Some(ThreadState::Exited) {
                    if !self.contexts.contains_key(&id) {
                        return Err(ExecutionError::InvalidThreadHandle(args[0]));
                    }
                    return Ok(HleOutcome::Returned(0));
                }
                if timeout == 0 {
                    // A poll never runs the target and reports the documented
                    // WAIT_TIMEOUT result when the thread is still live.
                    return Ok(HleOutcome::Returned(258));
                }
                if timeout != u32::MAX {
                    return Err(ExecutionError::HostService {
                        service: "WaitForSingleObject",
                        detail: format!(
                            "finite timeout {timeout} ms is unsupported by the cooperative guest scheduler"
                        ),
                    });
                }
                self.run_thread(id, context.id)?;
                Ok(HleOutcome::Returned(0))
            }
            HleFunction::SubmitGraphics => {
                if self.execution_host.is_some() {
                    return Err(ExecutionError::HostService { service: "SubmitGraphics", detail: "legacy fixture records have no asset bindings or frame boundary; use reborn.dll!SubmitFrame protocol v1; native D3D12.X translation is unavailable".into() });
                }
                let pointer = args[0];
                let count = usize::try_from(args[1])
                    .map_err(|_| ExecutionError::InvalidGraphicsCount(args[1]))?;
                if count == 0 || count > MAX_GRAPHICS_COMMANDS_PER_CALL {
                    return Err(ExecutionError::InvalidGraphicsCount(args[1]));
                }
                if self.graphics.len() + count > MAX_DIAGNOSTIC_RECORDS {
                    return Err(ExecutionError::HostService {
                        service: "SubmitGraphics",
                        detail: "unconsumed graphics record limit reached".into(),
                    });
                }
                for index in 0..count {
                    let address = pointer
                        .checked_add((index * GRAPHICS_COMMAND_BYTES) as u64)
                        .ok_or(ExecutionError::AddressOverflow)?;
                    let bytes = self
                        .runtime
                        .image
                        .read(address, GRAPHICS_COMMAND_BYTES)
                        .map_err(ExecutionError::Load)?;
                    let command = parse_graphics_command(bytes, context.id)?;
                    self.graphics.push(command);
                }
                Ok(HleOutcome::Returned(count as u64))
            }
            HleFunction::SubmitFrame => {
                let host =
                    self.execution_host
                        .as_ref()
                        .ok_or_else(|| ExecutionError::HostService {
                            service: "SubmitFrame",
                            detail: "no live renderer session is attached".into(),
                        })?;
                let value = host
                    .try_borrow_mut()
                    .map_err(|_| ExecutionError::HostService {
                        service: "SubmitFrame",
                        detail: "reentrant session submission rejected".into(),
                    })?
                    .submit_frame(&self.runtime.image, args, context.id)
                    .map_err(|detail| ExecutionError::HostService {
                        service: "SubmitFrame",
                        detail,
                    })?;
                Ok(HleOutcome::Returned(value))
            }
            HleFunction::ExitProcess => {
                let code = args[0] as u32;
                self.process_exit = Some(code);
                Ok(HleOutcome::ProcessExit(code))
            }
            HleFunction::GetCurrentThreadId => Ok(HleOutcome::Returned(u64::from(context.id))),
            HleFunction::QueryPerformanceCounter => {
                let ticks = self.clock_start.elapsed().as_nanos() as u64;
                self.write_u64(args[0], ticks)?;
                Ok(HleOutcome::Returned(1))
            }
            HleFunction::QueryPerformanceFrequency => {
                self.write_u64(args[0], 1_000_000_000)?;
                Ok(HleOutcome::Returned(1))
            }
            HleFunction::CloseHandle => {
                let id = u32::try_from(args[0])
                    .map_err(|_| ExecutionError::InvalidThreadHandle(args[0]))?;
                if id == context.id
                    || self.runtime.scheduler.state(id) == Some(ThreadState::Running)
                {
                    return Err(ExecutionError::InvalidThreadHandle(args[0]));
                }
                if self.contexts.remove(&id).is_none() {
                    return Err(ExecutionError::InvalidThreadHandle(args[0]));
                }
                Ok(HleOutcome::Returned(1))
            }
            _ => {
                let value = self
                    .runtime
                    .dispatch(id, args)
                    .map_err(ExecutionError::Thread)?;
                Ok(HleOutcome::Returned(value))
            }
        }
    }

    /// Portable counterpart to legacy host CRT forwarding. Every pointer stays
    /// a checked guest address and writes preserve code-cache invalidation.
    fn guest_crt(&mut self, function: HleFunction, args: [u64; 4]) -> Result<u64, ExecutionError> {
        let failure = |detail: &str| ExecutionError::HostService {
            service: function.name(),
            detail: detail.into(),
        };
        if function == HleFunction::Strlen {
            let bytes = self.runtime.image.read_prefix(args[0], 16 << 20)?;
            return bytes
                .iter()
                .position(|b| *b == 0)
                .map(|n| n as u64)
                .ok_or_else(|| failure("unterminated string or bounded guest mapping ended"));
        }
        let length =
            usize::try_from(args[2]).map_err(|_| failure("length exceeds addressability"))?;
        if length > 16 << 20 {
            return Err(failure(
                "operation exceeds bounded 16 MiB guest CRT transfer",
            ));
        }
        if length == 0 {
            return Ok(if function == HleFunction::Memcmp {
                0
            } else {
                args[0]
            });
        }
        let end = args[0]
            .checked_add(length as u64)
            .ok_or_else(|| failure("destination address overflow"))?;
        if function == HleFunction::Memcmp {
            let left = self.runtime.image.read(args[0], length)?;
            let right = self.runtime.image.read(args[1], length)?;
            let result = left
                .iter()
                .zip(right)
                .find(|(a, b)| a != b)
                .map(|(a, b)| i32::from(*a) - i32::from(*b))
                .unwrap_or(0);
            return Ok(result as u32 as u64);
        }
        let bytes = if function == HleFunction::Memset {
            vec![args[1] as u8; length]
        } else {
            let source_end = args[1]
                .checked_add(length as u64)
                .ok_or_else(|| failure("source address overflow"))?;
            if function == HleFunction::Memcpy && args[0] < source_end && args[1] < end {
                return Err(failure("overlapping memcpy ranges; use memmove"));
            }
            self.runtime.image.read(args[1], length)?.to_vec()
        };
        self.runtime.image.write(args[0], &bytes)?;
        Ok(args[0])
    }

    fn run_thread(&mut self, id: u32, caller: u32) -> Result<(), ExecutionError> {
        let schedule_started = Instant::now();
        if id == caller || self.running_threads.contains(&id) {
            return Err(ExecutionError::Deadlock {
                thread: caller,
                waiting_on: id,
            });
        }
        if self.runtime.scheduler.state(id) == Some(ThreadState::Exited) {
            // Wait handles are idempotent. Keep the exited context available
            // so a second wait reports success instead of UnknownGuestThread.
            return Ok(());
        }
        let Some(mut context) = self.contexts.remove(&id) else {
            return Err(ExecutionError::UnknownGuestThread(id));
        };
        self.runtime
            .scheduler
            .activate(id)
            .map_err(ExecutionError::Thread)?;
        self.running_threads.push(id);
        let halt = self.run_context(&mut context);
        self.running_threads.pop();
        self.thread_schedule_ns = self
            .thread_schedule_ns
            .saturating_add(schedule_started.elapsed().as_nanos());
        let halt = halt?;
        // The fixture's thread writes its result at `entry_rsp - 0x10` before
        // unwinding. Read that bounded slot after return, not a stale RSP.
        let marker = self
            .fixture_thread_result_offset
            .and_then(|offset| context.stack_top.checked_sub(offset))
            .and_then(|address| self.read_u64(address).ok());
        self.contexts.insert(id, context);
        self.runtime
            .scheduler
            .exit(id)
            .map_err(ExecutionError::Thread)?;
        self.threads_finished = self.threads_finished.saturating_add(1);
        if let Some(marker) = marker {
            self.fixture_thread_markers.push((id, marker));
        }
        match halt {
            HaltReason::Returned => Ok(()),
            HaltReason::ExitProcess => Err(ExecutionError::ThreadRequestedProcessExit(id)),
        }
    }

    fn call_target(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
    ) -> Result<u64, ExecutionError> {
        match instruction.op0_kind() {
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                Ok(instruction.near_branch64())
            }
            OpKind::Register | OpKind::Memory => self.read_operand(context, instruction, 0, 8),
            _ => Err(ExecutionError::UnsupportedInstruction {
                address: context.registers.rip,
                mnemonic: format!("{:?}", instruction.mnemonic()),
            }),
        }
    }

    fn operand_size(&self, instruction: &Instruction, index: u32) -> Option<usize> {
        let kind = match index {
            0 => instruction.op0_kind(),
            1 => instruction.op1_kind(),
            _ => return None,
        };
        match kind {
            OpKind::Register => Some(match index {
                0 => instruction.op0_register().size(),
                _ => instruction.op1_register().size(),
            }),
            OpKind::Memory => Some(instruction.memory_size().size()),
            _ => None,
        }
    }

    fn read_operand(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        index: u32,
        size: usize,
    ) -> Result<u64, ExecutionError> {
        let kind = match index {
            0 => instruction.op0_kind(),
            1 => instruction.op1_kind(),
            2 => instruction.op2_kind(),
            3 => instruction.op3_kind(),
            _ => return Err(ExecutionError::UnsupportedOperand(index)),
        };
        match kind {
            OpKind::Register => {
                let register = match index {
                    0 => instruction.op0_register(),
                    1 => instruction.op1_register(),
                    2 => instruction.op2_register(),
                    _ => instruction.op3_register(),
                };
                context.registers.get(register)
            }
            OpKind::Memory => {
                let address = self.effective_address(context, instruction)?;
                self.read_uint(address, size)
            }
            OpKind::Immediate8 => Ok(u64::from(instruction.immediate8())),
            OpKind::Immediate8to16 => Ok(instruction.immediate8to16() as u16 as u64),
            OpKind::Immediate8to32 => Ok(instruction.immediate8to32() as u32 as u64),
            OpKind::Immediate8to64 => Ok(instruction.immediate8to64() as u64),
            OpKind::Immediate16 => Ok(u64::from(instruction.immediate16())),
            OpKind::Immediate32 => Ok(u64::from(instruction.immediate32())),
            OpKind::Immediate32to64 => Ok(instruction.immediate32to64() as u64),
            OpKind::Immediate64 => Ok(instruction.immediate64()),
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                Ok(instruction.near_branch64())
            }
            _ => Err(ExecutionError::UnsupportedOperand(index)),
        }
    }

    fn write_operand(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        index: u32,
        size: usize,
        value: u64,
    ) -> Result<(), ExecutionError> {
        let kind = match index {
            0 => instruction.op0_kind(),
            1 => instruction.op1_kind(),
            _ => return Err(ExecutionError::UnsupportedOperand(index)),
        };
        match kind {
            OpKind::Register => {
                let register = if index == 0 {
                    instruction.op0_register()
                } else {
                    instruction.op1_register()
                };
                context.registers.set(register, value)
            }
            OpKind::Memory => {
                let address = self.effective_address(context, instruction)?;
                self.write_uint(address, size, value)
            }
            _ => Err(ExecutionError::UnsupportedOperand(index)),
        }
    }

    fn effective_address(
        &self,
        context: &CpuContext,
        instruction: &Instruction,
    ) -> Result<u64, ExecutionError> {
        if instruction.is_ip_rel_memory_operand() {
            return Ok(instruction.ip_rel_memory_address());
        }
        let base = instruction.memory_base();
        let index = instruction.memory_index();
        let address_bits = if base != Register::None {
            base.size() * 8
        } else if index != Register::None {
            index.size() * 8
        } else if instruction.memory_displ_size() >= 2 {
            instruction.memory_displ_size() as usize * 8
        } else {
            64
        };
        let mut address = instruction.memory_displacement64();
        if base != Register::None {
            address = address.wrapping_add(context.registers.get(base)?);
        }
        if index != Register::None {
            let scale = u64::from(instruction.memory_index_scale());
            address = address.wrapping_add(context.registers.get(index)?.wrapping_mul(scale));
        }
        if address_bits < 64 {
            address &= mask(u64::MAX, address_bits / 8);
        }
        Ok(address)
    }

    fn read_uint(&self, address: u64, size: usize) -> Result<u64, ExecutionError> {
        if !(1..=8).contains(&size) {
            return Err(ExecutionError::UnsupportedWidth(size));
        }
        let bytes = self
            .runtime
            .image
            .read(address, size)
            .map_err(ExecutionError::Load)?;
        let mut value = [0u8; 8];
        value[..size].copy_from_slice(bytes);
        Ok(u64::from_le_bytes(value))
    }

    fn write_uint(&mut self, address: u64, size: usize, value: u64) -> Result<(), ExecutionError> {
        if !(1..=8).contains(&size) {
            return Err(ExecutionError::UnsupportedWidth(size));
        }
        self.runtime
            .image
            .write(address, &value.to_le_bytes()[..size])
            .map_err(ExecutionError::Load)
    }

    fn read_u64(&self, address: u64) -> Result<u64, ExecutionError> {
        self.read_uint(address, 8)
    }

    fn read_m128(&self, address: u64) -> Result<u128, ExecutionError> {
        let bytes = self
            .runtime
            .image
            .read(address, 16)
            .map_err(ExecutionError::Load)?;
        Ok(u128::from_le_bytes(
            bytes.try_into().expect("16-byte SIMD read"),
        ))
    }

    fn write_m128(&mut self, address: u64, value: u128) -> Result<(), ExecutionError> {
        self.runtime
            .image
            .write(address, &value.to_le_bytes())
            .map_err(ExecutionError::Load)
    }

    fn simd_operand(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        index: u32,
    ) -> Result<u128, ExecutionError> {
        let kind = if index == 0 {
            instruction.op0_kind()
        } else {
            instruction.op1_kind()
        };
        match kind {
            OpKind::Register => {
                let register = if index == 0 {
                    instruction.op0_register()
                } else {
                    instruction.op1_register()
                };
                let slot = Registers::xmm_slot(register)
                    .ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
                Ok(context.registers.xmm[slot])
            }
            OpKind::Memory => {
                let address = self.effective_address(context, instruction)?;
                self.read_m128(address)
            }
            _ => Err(ExecutionError::UnsupportedOperand(index)),
        }
    }

    fn simd_scalar_operand(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        index: u32,
    ) -> Result<u128, ExecutionError> {
        if instruction.op1_kind() == OpKind::Memory {
            let address = self.effective_address(context, instruction)?;
            return Ok(u128::from(self.read_uint(address, 4)?));
        }
        self.simd_operand(context, instruction, index)
    }

    fn simd_store(
        &mut self,
        context: &mut CpuContext,
        instruction: &Instruction,
        value: u128,
    ) -> Result<(), ExecutionError> {
        match instruction.op0_kind() {
            OpKind::Register => {
                let register = instruction.op0_register();
                let slot = Registers::xmm_slot(register)
                    .ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
                context.registers.xmm[slot] = value;
                Ok(())
            }
            OpKind::Memory => {
                let address = self.effective_address(context, instruction)?;
                self.write_m128(address, value)
            }
            _ => Err(ExecutionError::UnsupportedOperand(0)),
        }
    }

    fn write_u64(&mut self, address: u64, value: u64) -> Result<(), ExecutionError> {
        self.write_uint(address, 8, value)
    }

    fn push_sentinel(&mut self, context: &mut CpuContext) -> Result<(), ExecutionError> {
        context.registers.rsp = context.registers.rsp.wrapping_sub(8);
        self.write_u64(context.registers.rsp, EXIT_SENTINEL)
    }
}

fn parse_graphics_command(
    bytes: &[u8],
    source_thread: u32,
) -> Result<GraphicsCommand, ExecutionError> {
    let word = |offset: usize| {
        u32::from_le_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .expect("fixed graphics command layout"),
        )
    };
    let float = |offset: usize| {
        f32::from_le_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .expect("fixed graphics command layout"),
        )
    };
    let command = GraphicsCommand {
        opcode: word(0),
        texture_slot: word(4),
        index_count: word(8),
        flags: word(12),
        tint: [float(16), float(20), float(24), float(28)],
        source_thread,
    };
    if command.opcode != GRAPHICS_OPCODE_DRAW
        || command.texture_slot > 15
        || command.index_count == 0
        || command.index_count > 64
        || command.flags != 0
        || command.tint.iter().any(|value| !value.is_finite())
    {
        return Err(ExecutionError::InvalidGraphicsCommand {
            opcode: command.opcode,
            texture_slot: command.texture_slot,
            index_count: command.index_count,
        });
    }
    Ok(command)
}

/// Loads a self-authored fixture and prepares its lifecycle for execution.
/// This is used by tests and the app smoke; it is not a path for unauthorised
/// title binaries.
pub fn load_fixture(data: &[u8], max_steps: u64) -> Result<GuestMachine, ExecutionError> {
    let catalog = HleCatalog::standard();
    let resolver = CatalogResolver::new(&catalog);
    let image = load(data, &LoadConfig::default(), &resolver).map_err(ExecutionError::Load)?;
    let mut runtime = TitleRuntime::new(image, 8).map_err(ExecutionError::Thread)?;
    runtime.initialize().map_err(ExecutionError::Thread)?;
    runtime.mark_ready().map_err(ExecutionError::Thread)?;
    let mut machine = GuestMachine::new(runtime, max_steps)?;
    machine.configure_fixture_results();
    Ok(machine)
}

/// A bounded guest program with a real import table and guest graphics
/// command records. It is generated here, not loaded from the host.
pub fn fixture_bytes() -> Vec<u8> {
    crate::fixture::execution_fixture_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hle::HleFunction;

    #[test]
    fn generated_program_executes_imports_memory_threads_and_graphics() {
        let machine = load_fixture(&fixture_bytes(), 10_000).unwrap();
        let report = machine.run().unwrap();
        assert_eq!(report.exit_code, 42);
        assert!(report.instructions > 20);
        assert_eq!(report.halt, HaltReason::ExitProcess);
        assert_eq!(
            report.hle_calls,
            vec![
                HleFunction::GetCurrentProcessId.id(),
                HleFunction::CreateThread.id(),
                HleFunction::SubmitGraphics.id(),
                HleFunction::WaitForSingleObject.id(),
                HleFunction::GetCurrentProcessId.id(),
                HleFunction::SubmitGraphics.id(),
                HleFunction::ExitProcess.id(),
            ]
        );
        assert_eq!(report.threads_started, 2);
        assert_eq!(report.threads_finished, 1);
        assert_eq!(report.graphics_commands.len(), 2);
        assert_eq!(report.graphics_commands[0].texture_slot, 1);
        assert_eq!(report.graphics_commands[0].tint[0], 1.0);
        assert_eq!(report.graphics_commands[1].texture_slot, 0);
        assert_eq!(report.graphics_commands[1].source_thread, 2);
        assert_eq!(report.fixture_main_marker, Some(0x1122_3344_5566_7788));
        assert_eq!(report.fixture_thread_markers, vec![(2, 0xCAFE)]);
        assert_eq!(report.active_threads, 0);
        assert_eq!(report.lifecycle, LifecycleState::Stopped);
    }

    #[test]
    fn adapted_manifest_metadata_is_recorded_by_the_machine() {
        let mut machine = load_fixture(&fixture_bytes(), 10_000).unwrap();
        machine
            .attach_manifest(
                "<Game><TitleId>00000001</TitleId><StoreId>fixture</StoreId>\
                 <PersistentLocalStorage><SizeMB>1</SizeMB></PersistentLocalStorage></Game>",
            )
            .unwrap();
        let report = machine.run().unwrap();
        let manifest = report.manifest.unwrap();
        assert_eq!(manifest.title_id, 1);
        assert_eq!(manifest.store_id, "fixture");
        assert_eq!(manifest.storage_bytes, 1 << 20);
    }

    #[test]
    fn reused_console_decoder_executes_console_only_instructions() {
        let report = load_fixture(&crate::fixture::console_fixture_bytes(), 100)
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(report.console_instructions, 3);
        assert_eq!(report.exit_code, 0, "clzero/rdpid/rdpru semantics failed");
        assert_eq!(report.halt, HaltReason::Returned);
        assert_eq!(report.instructions, 16);
        assert_eq!(report.lifecycle, LifecycleState::Stopped);
    }

    #[test]
    fn reused_console_decoder_executes_sse4a_and_rdpid() {
        let mut machine = load_fixture(&fixture_bytes(), 100).unwrap();
        let mut context = CpuContext {
            id: 1,
            stack_top: 0,
            registers: Registers {
                xmm: [0; 16],
                ..Default::default()
            },
        };
        context.registers.xmm[0] = 0xDEAD_BEEF;
        context.registers.xmm[1] = 16 | (8 << 8);
        machine
            .execute_console(
                &mut context,
                ConsoleOnly::Extrq {
                    dst: 0,
                    src: Some(1),
                    len: 0,
                    idx: 0,
                },
                0,
            )
            .unwrap();
        assert_eq!(context.registers.xmm[0] as u64, 0xADBE);

        machine
            .execute_console(
                &mut context,
                ConsoleOnly::Insertq {
                    dst: 0,
                    src: 1,
                    reg: false,
                    len: 16,
                    idx: 8,
                },
                0,
            )
            .unwrap();
        assert_eq!(context.registers.xmm[0] as u64, 0x810BE);

        context.registers.rax = 0xFFFF;
        machine
            .execute_console(&mut context, ConsoleOnly::Rdpid(0), 0)
            .unwrap();
        assert_eq!(context.registers.rax, 0);
    }

    #[test]
    fn bounded_loop_executes_one_million_iterations() {
        let report = load_fixture(&crate::fixture::loop_fixture_bytes(), 4_000_000)
            .unwrap()
            .run()
            .unwrap();
        assert!(report.instructions >= 2_000_000);
        assert_eq!(report.exit_code, 0, "loop counter did not reach zero");
        assert_eq!(report.halt, HaltReason::Returned);
        assert_eq!(report.hle_calls.len(), 0);
    }

    #[test]
    fn block_backend_matches_interpreter_on_generated_fixtures() {
        for (bytes, max_steps) in [
            (fixture_bytes(), 10_000),
            (crate::fixture::console_fixture_bytes(), 100),
            (crate::fixture::loop_fixture_bytes(), 4_000_000),
        ] {
            let reference = load_fixture(&bytes, max_steps).unwrap().run().unwrap();
            let mut machine = load_fixture(&bytes, max_steps).unwrap();
            machine.enable_block_backend();
            let fast = machine.run().unwrap();
            assert_eq!(fast.exit_code, reference.exit_code);
            assert_eq!(fast.instructions, reference.instructions);
            assert_eq!(fast.hle_calls, reference.hle_calls);
            assert_eq!(fast.graphics_commands, reference.graphics_commands);
            assert_eq!(fast.threads_started, reference.threads_started);
            assert_eq!(fast.threads_finished, reference.threads_finished);
            assert_eq!(fast.console_instructions, reference.console_instructions);
            assert_eq!(fast.fixture_main_marker, reference.fixture_main_marker);
            assert_eq!(
                fast.fixture_thread_markers,
                reference.fixture_thread_markers
            );
            assert!(fast.block_backend);
            assert!(fast.block_cache_misses > 0);
        }
    }

    fn run_text(code: &[u8], fast: bool) -> ExecutionReport {
        let bytes = crate::fixture::execution_fixture_with_code(code.to_vec());
        let mut machine = load_fixture(&bytes, 10_000).unwrap();
        if fast {
            machine.enable_block_backend();
        }
        machine.run().unwrap()
    }

    #[test]
    fn condition_flags_drive_branches_in_both_backends() {
        // add -1 + 1 => zero/carry, je skips the wrong return value.
        let zero = [
            0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0x83, 0xC0, 0x01, 0x74, 0x05, 0xB8, 0x07, 0x00, 0x00,
            0x00, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3,
        ];
        // sub 1 - 2 => borrow/sign, jb skips the wrong return value.
        let borrow = [
            0xB8, 0x01, 0x00, 0x00, 0x00, 0x83, 0xE8, 0x02, 0x72, 0x05, 0xB8, 0x07, 0x00, 0x00,
            0x00, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3,
        ];
        // The same subtraction is signed negative, so js must be taken.
        let sign = [
            0xB8, 0x01, 0x00, 0x00, 0x00, 0x83, 0xE8, 0x02, 0x78, 0x05, 0xB8, 0x07, 0x00, 0x00,
            0x00, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3,
        ];
        // push/pop preserve the full 64-bit stack value.
        let stack = [0xB8, 0x34, 0x12, 0x00, 0x00, 0x50, 0x59, 0x89, 0xC8, 0xC3];
        for code in [&zero, &borrow, &sign] {
            for fast in [false, true] {
                assert_eq!(run_text(code, fast).exit_code, 42);
            }
        }
        for fast in [false, true] {
            assert_eq!(run_text(&stack, fast).exit_code, 0x1234);
        }
    }

    #[test]
    fn executable_writes_invalidate_cached_blocks() {
        let bytes = crate::fixture::execution_fixture_with_code(vec![0xB8, 7, 0, 0, 0, 0xC3]);
        let mut machine = load_fixture(&bytes, 100).unwrap();
        machine.enable_block_backend();
        let entry = machine.runtime.image.entry_va;
        let generation = machine.runtime.image.code_generation();
        let first = machine.block_for(entry, generation).unwrap();
        let misses = machine.block_cache.misses;
        machine
            .runtime
            .image
            .write(entry, &[0xB8, 9, 0, 0, 0])
            .unwrap();
        let changed = machine.runtime.image.code_generation();
        assert_ne!(changed, generation);
        let second = machine.block_for(entry, changed).unwrap();
        assert_eq!(machine.block_cache.misses, misses + 1);
        assert!(!Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn sse_scalar_packed_and_move_ops_execute_in_both_backends() {
        // 1.0 + 1.0 through XMM0, then move the scalar result back to EAX.
        let scalar = [
            0xB8, 0x00, 0x00, 0x80, 0x3F, // mov eax, 1.0f32
            0x66, 0x0F, 0x6E, 0xC0, // movd xmm0, eax
            0xF3, 0x0F, 0x58, 0xC0, // addss xmm0, xmm0
            0x66, 0x0F, 0x7E, 0xC0, // movd eax, xmm0
            0xC3,
        ];
        // Packed integer add and a register/register 16-byte move.
        let packed = [
            0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
            0x66, 0x0F, 0x6E, 0xC0, // movd xmm0, eax
            0x66, 0x0F, 0xFE, 0xC0, // paddd xmm0, xmm0
            0xF3, 0x0F, 0x6F, 0xC8, // movdqu xmm1, xmm0
            0x66, 0x0F, 0x7E, 0xC8, // movd eax, xmm1
            0xC3,
        ];
        // PXOR zeroes all 128 bits; moving the low lane back must return zero.
        let zero = [
            0x66, 0x0F, 0xEF, 0xC0, // pxor xmm0, xmm0
            0x66, 0x0F, 0x7E, 0xC0, // movd eax, xmm0
            0xC3,
        ];
        for fast in [false, true] {
            assert_eq!(run_text(&scalar, fast).exit_code, 0x4000_0000);
            assert_eq!(run_text(&packed, fast).exit_code, 2);
            assert_eq!(run_text(&zero, fast).exit_code, 0);
        }
    }

    #[test]
    fn waiting_on_the_running_thread_is_reported_as_a_deadlock() {
        let mut machine = load_fixture(&fixture_bytes(), 100).unwrap();
        let error = machine.run_thread(1, 1).unwrap_err();
        assert!(matches!(error, ExecutionError::Deadlock { .. }));
    }

    #[test]
    fn integer_logic_atomic_and_stack_forms_are_not_silent_noops() {
        let and_or = [
            0xB8, 0xF0, 0x00, 0x00, 0x00, // mov eax, 0xF0
            0x25, 0x0F, 0x00, 0x00, 0x00, // and eax, 0x0F
            0x0D, 0x2A, 0x00, 0x00, 0x00, // or eax, 0x2A
            0xC3,
        ];
        let xadd = [
            0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
            0xB9, 0x02, 0x00, 0x00, 0x00, // mov ecx, 2
            0x0F, 0xC1, 0xC8, // xadd eax, ecx -> eax=3, ecx=1
            0xC3,
        ];
        let not = [
            0xB8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0
            0xF7, 0xD0, // not eax
            0xC3,
        ];
        for fast in [false, true] {
            assert_eq!(run_text(&and_or, fast).exit_code, 42);
            assert_eq!(run_text(&xadd, fast).exit_code, 3);
            assert_eq!(run_text(&not, fast).exit_code, u32::MAX);
        }
    }

    #[test]
    fn movd_memory_store_uses_the_xmm_source_and_a_four_byte_width() {
        let code = [
            0xB8, 0x2A, 0x00, 0x00, 0x00, // mov eax, 42
            0x66, 0x0F, 0x6E, 0xC0, // movd xmm0, eax
            0x66, 0x0F, 0x7E, 0x44, 0x24, 0xFC, // movd [rsp-4], xmm0
            0x8B, 0x44, 0x24, 0xFC, // mov eax, [rsp-4]
            0xC3,
        ];
        for fast in [false, true] {
            assert_eq!(run_text(&code, fast).exit_code, 42);
        }
    }

    #[test]
    fn unsupported_instruction_fails_with_its_guest_address() {
        let mut bytes = fixture_bytes();
        // Replace the first instruction with HLT, which the interpreter does
        // not implement. (UD2 is decoded by the reused console decoder and is
        // reported as an invalid instruction instead.)
        bytes[0x400] = 0xF4;
        let error = load_fixture(&bytes, 10).unwrap().run().unwrap_err();
        match error {
            ExecutionError::UnsupportedInstruction { address, .. } => {
                assert_eq!(address, 0x1_4000_1000)
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn indirect_jump_executes_through_a_guest_address() {
        // mov rax, entry+12; jmp rax; mov eax, 42; ret
        let target = 0x1_4000_1000u64 + 12;
        let mut code = vec![0x48, 0xB8];
        code.extend_from_slice(&target.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xE0, 0xB8, 0x2A, 0, 0, 0, 0xC3]);
        let report = run_text(&code, false);
        assert_eq!(report.exit_code, 42);
        assert_eq!(run_text(&code, true).exit_code, 42);
    }

    #[test]
    fn zero_flag_is_computed_after_32_bit_masking() {
        let mut bytes = fixture_bytes();
        let code = [
            // mov eax, 0xFFFF_FFFF
            0xB8, 0xFF, 0xFF, 0xFF, 0xFF, // inc eax -> 0
            0xFF, 0xC0, // jne fail
            0x75, 0x03, // xor eax, eax; ret
            0x31, 0xC0, 0xC3, // fail: mov eax, 1; ret
            0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
        ];
        bytes[0x400..0x400 + code.len()].copy_from_slice(&code);
        let report = load_fixture(&bytes, 100).unwrap().run().unwrap();
        assert_eq!(report.exit_code, 0);
    }

    #[test]
    fn high_byte_registers_fail_closed_instead_of_aliasing_low_bytes() {
        let mut bytes = fixture_bytes();
        // add al, ah
        bytes[0x400] = 0x00;
        bytes[0x401] = 0xE0;
        let error = load_fixture(&bytes, 10).unwrap().run().unwrap_err();
        assert!(matches!(error, ExecutionError::UnsupportedRegister(_)));
    }

    #[test]
    fn ret_immediate_pops_and_discards_stack_bytes() {
        let mut bytes = fixture_bytes();
        // ret 0x10
        bytes[0x400] = 0xC2;
        bytes[0x401] = 0x10;
        bytes[0x402] = 0x00;
        let report = load_fixture(&bytes, 10).unwrap().run().unwrap();
        assert_eq!(report.halt, HaltReason::Returned);
    }

    #[test]
    fn address_size_override_wraps_to_32_bits() {
        let bytes = [0x67, 0x48, 0x8B, 0x80, 0x00, 0x10, 0x00, 0x00];
        let mut decoder = Decoder::with_ip(64, &bytes, 0, DecoderOptions::NONE);
        let instruction = decoder.decode();
        assert_eq!(instruction.memory_base(), Register::EAX);
        let machine = load_fixture(&fixture_bytes(), 10).unwrap();
        let context = CpuContext {
            id: 1,
            stack_top: 0,
            registers: Registers {
                rax: 0xFFFF_F000,
                ..Default::default()
            },
        };
        assert_eq!(
            machine.effective_address(&context, &instruction).unwrap(),
            0
        );
    }

    #[test]
    fn console_clzero_loop_zeroes_each_cache_line() {
        let mut machine = load_fixture(&fixture_bytes(), 100).unwrap();
        let (base, size) = machine.runtime.image.allocate_stack(256).unwrap();
        assert!(size >= 128);
        machine.runtime.image.write(base, &[0xFF; 128]).unwrap();
        let mut context = CpuContext {
            id: 1,
            stack_top: 0,
            registers: Registers {
                rax: base,
                rcx: base + 128,
                ..Default::default()
            },
        };
        machine
            .execute_console(&mut context, ConsoleOnly::ClzeroLoop { end_reg: 1 }, 0)
            .unwrap();
        assert_eq!(machine.runtime.image.read(base, 128).unwrap(), &[0; 128]);
        assert_eq!(context.registers.rax, base + 128);
    }
}
