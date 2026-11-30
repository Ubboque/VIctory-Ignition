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

use std::collections::BTreeMap;

use iced_x86::{
    Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register,
};
use crate::error::{ExecutionError, LoadError, ThreadError};
use crate::hle::{HleFunction, HleId};
use crate::legacy_compat::manifest::TitleManifest;
use crate::legacy_compat::console_insn::{
    ConsoleOnly, decode as decode_console, extrq as legacy_extrq, insertq as legacy_insertq,
};
use crate::image::{HLE_BINDING_TAG, LoadConfig, load};
use crate::runtime::{LifecycleState, ThreadState, TitleRuntime};
use crate::hle::{CatalogResolver, HleCatalog};

pub const EXIT_SENTINEL: u64 = 0xFFFF_FFFF_FFFF_0001;
pub const DEFAULT_MAX_STEPS: u64 = 1_000_000;
pub const GRAPHICS_COMMAND_BYTES: usize = 32;
pub const MAX_GRAPHICS_COMMANDS_PER_CALL: usize = 64;

const HLE_TAG_MASK: u64 = 0xFFFF_FFFF_0000_0000;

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
        let index = Self::slot(register)
            .ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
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
        let index = Self::slot(register)
            .ok_or(ExecutionError::UnsupportedRegister(register as u32))?;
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

}

fn mask(value: u64, size: usize) -> u64 {
    match size {
        1 => value & 0xFF,
        2 => value & 0xFFFF,
        4 => value & 0xFFFF_FFFF,
        _ => value,
    }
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
        })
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
        self.runtime
            .begin_frame()
            .map_err(ExecutionError::Thread)?;
        let image = &self.runtime.image;
        let entry = image.entry_va;
        let stack_top = image
            .stack_base
            .checked_add(image.stack_size)
            .ok_or(ExecutionError::StackBounds)?;
        let stack_top = stack_top & !0xF;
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
            manifest: self.runtime.manifest.clone(),
            lifecycle: self.runtime.lifecycle,
            halt: halt_reason,
        })
    }

    fn run_context(&mut self, context: &mut CpuContext) -> Result<HaltReason, ExecutionError> {
        loop {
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

    fn step(&mut self, context: &mut CpuContext) -> Result<Option<HaltReason>, ExecutionError> {
        // Fetch only mapped bytes in one region lookup. A short instruction at
        // the end of a code region must decode (or fail as invalid), not fail
        // a fixed 15-byte read.
        let prefix = self
            .runtime
            .image
            .read_prefix(context.registers.rip, 15)
            .map_err(|_| ExecutionError::InvalidInstruction {
                address: context.registers.rip,
            })?;
        let mut bytes = [0u8; 15];
        bytes[..prefix.len()].copy_from_slice(prefix);
        let bytes = &bytes[..prefix.len()];
        // Reused legacy decoder: console-only Zen 2 patterns are interpreted
        // here instead of being treated as illegal instructions.
        if let Some((console, length)) = decode_console(bytes) {
            let current = context.registers.rip;
            context.registers.rip = current
                .checked_add(length as u64)
                .ok_or(ExecutionError::AddressOverflow)?;
            self.execute_console(context, console, current)?;
            self.console_instructions = self.console_instructions.saturating_add(1);
            return Ok(None);
        }
        let mut decoder =
            Decoder::with_ip(64, bytes, context.registers.rip, DecoderOptions::NONE);
        let instruction = decoder.decode();
        let current = context.registers.rip;
        if instruction.is_invalid() {
            return Err(ExecutionError::InvalidInstruction { address: current });
        }
        let next = current
            .checked_add(instruction.len() as u64)
            .ok_or(ExecutionError::AddressOverflow)?;
        context.registers.rip = next;
        let mnemonic = instruction.mnemonic();
        match mnemonic {
            Mnemonic::Nop => {}
            Mnemonic::Mov => {
                let size = self
                    .operand_size(&instruction, 0)
                    .or_else(|| self.operand_size(&instruction, 1))
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let value = self.read_operand(context, &instruction, 1, size)?;
                self.write_operand(context, &instruction, 0, size, value)?;
            }
            Mnemonic::Lea => {
                let address = self.effective_address(context, &instruction)?;
                self.write_operand(context, &instruction, 0, 8, address)?;
            }
            Mnemonic::Sub | Mnemonic::Add => {
                let size = self
                    .operand_size(&instruction, 0)
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let left = self.read_operand(context, &instruction, 0, size)?;
                let right = self.read_operand(context, &instruction, 1, size)?;
                let value = mask(
                    if mnemonic == Mnemonic::Sub {
                        left.wrapping_sub(right)
                    } else {
                        left.wrapping_add(right)
                    },
                    size,
                );
                context.registers.zero_flag = value == 0;
                self.write_operand(context, &instruction, 0, size, value)?;
            }
            Mnemonic::Xor => {
                let size = self
                    .operand_size(&instruction, 0)
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let left = self.read_operand(context, &instruction, 0, size)?;
                let right = self.read_operand(context, &instruction, 1, size)?;
                let value = mask(left ^ right, size);
                context.registers.zero_flag = value == 0;
                self.write_operand(context, &instruction, 0, size, value)?;
            }
            Mnemonic::Dec | Mnemonic::Inc => {
                let size = self
                    .operand_size(&instruction, 0)
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let value = self.read_operand(context, &instruction, 0, size)?;
                let value = mask(
                    if mnemonic == Mnemonic::Dec {
                        value.wrapping_sub(1)
                    } else {
                        value.wrapping_add(1)
                    },
                    size,
                );
                context.registers.zero_flag = value == 0;
                self.write_operand(context, &instruction, 0, size, value)?;
            }
            Mnemonic::Cmp | Mnemonic::Test => {
                let size = self
                    .operand_size(&instruction, 0)
                    .ok_or(ExecutionError::UnsupportedInstruction {
                        address: current,
                        mnemonic: format!("{mnemonic:?}"),
                    })?;
                let left = self.read_operand(context, &instruction, 0, size)?;
                let right = self.read_operand(context, &instruction, 1, size)?;
                context.registers.zero_flag = if mnemonic == Mnemonic::Cmp {
                    left == right
                } else {
                    left & right == 0
                };
            }
            Mnemonic::Jmp => {
                context.registers.rip = self.direct_branch(&instruction, current, mnemonic)?;
            }
            Mnemonic::Jne => {
                if !context.registers.zero_flag {
                    context.registers.rip = self.direct_branch(&instruction, current, mnemonic)?;
                }
            }
            Mnemonic::Je => {
                if context.registers.zero_flag {
                    context.registers.rip = self.direct_branch(&instruction, current, mnemonic)?;
                }
            }
            Mnemonic::Push => {
                let value = self.read_operand(context, &instruction, 0, 8)?;
                context.registers.rsp = context.registers.rsp.wrapping_sub(8);
                self.write_u64(context.registers.rsp, value)?;
            }
            Mnemonic::Pop => {
                let value = self.read_u64(context.registers.rsp)?;
                context.registers.rsp = context.registers.rsp.wrapping_add(8);
                self.write_operand(context, &instruction, 0, 8, value)?;
            }
            Mnemonic::Call => {
                let target = self.call_target(context, &instruction)?;
                if target & HLE_TAG_MASK == HLE_BINDING_TAG {
                    // HLE is a host trap, not a guest callee: it has no return
                    // instruction, so the guest stack must stay unchanged.
                    let id = HleId((target & 0xFFFF_FFFF) as u32);
                    match self.dispatch_hle(context, id)? {
                        HleOutcome::Returned(value) => context.registers.rax = value,
                        HleOutcome::ProcessExit(code) => {
                            self.process_exit = Some(code);
                            return Ok(Some(HaltReason::ExitProcess));
                        }
                    }
                } else {
                    self.write_u64(
                        context.registers.rsp.wrapping_sub(8),
                        context.registers.rip,
                    )?;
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
                let value = legacy_insertq(
                    context.registers.xmm[dst] as u64,
                    source as u64,
                    len,
                    idx,
                );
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
        self.hle_calls.push(id);
        let args = [
            context.registers.rcx,
            context.registers.rdx,
            context.registers.r8,
            context.registers.r9,
        ];
        match function {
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
                let stack_top = base
                    .checked_add(size)
                    .ok_or(ExecutionError::StackBounds)?
                    & !0xF;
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
                self.run_thread(id)?;
                Ok(HleOutcome::Returned(0))
            }
            HleFunction::SubmitGraphics => {
                let pointer = args[0];
                let count = usize::try_from(args[1])
                    .map_err(|_| ExecutionError::InvalidGraphicsCount(args[1]))?;
                if count == 0 || count > MAX_GRAPHICS_COMMANDS_PER_CALL {
                    return Err(ExecutionError::InvalidGraphicsCount(args[1]));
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
            HleFunction::ExitProcess => {
                let code = args[0] as u32;
                self.process_exit = Some(code);
                Ok(HleOutcome::ProcessExit(code))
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

    fn run_thread(&mut self, id: u32) -> Result<(), ExecutionError> {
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
        let halt = self.run_context(&mut context)?;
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
            HaltReason::ExitProcess => {
                Err(ExecutionError::ThreadRequestedProcessExit(id))
            }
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
            OpKind::Register | OpKind::Memory => {
                self.read_operand(context, instruction, 0, 8)
            }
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
            address = address
                .wrapping_add(context.registers.get(index)?.wrapping_mul(scale));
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

    fn write_uint(
        &mut self,
        address: u64,
        size: usize,
        value: u64,
    ) -> Result<(), ExecutionError> {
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
        assert_eq!(
            report.fixture_main_marker,
            Some(0x1122_3344_5566_7788)
        );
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
    fn indirect_jump_fails_closed() {
        let mut bytes = fixture_bytes();
        // jmp rax
        bytes[0x400] = 0xFF;
        bytes[0x401] = 0xE0;
        let error = load_fixture(&bytes, 10).unwrap().run().unwrap_err();
        match error {
            ExecutionError::UnsupportedInstruction { address, mnemonic } => {
                assert_eq!(address, 0x1_4000_1000);
                assert!(mnemonic.contains("indirect"), "{mnemonic}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn zero_flag_is_computed_after_32_bit_masking() {
        let mut bytes = fixture_bytes();
        let code = [
            // mov eax, 0xFFFF_FFFF
            0xB8, 0xFF, 0xFF, 0xFF, 0xFF,
            // inc eax -> 0
            0xFF, 0xC0,
            // jne fail
            0x75, 0x03,
            // xor eax, eax; ret
            0x31, 0xC0, 0xC3,
            // fail: mov eax, 1; ret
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
            .execute_console(
                &mut context,
                ConsoleOnly::ClzeroLoop { end_reg: 1 },
                0,
            )
            .unwrap();
        assert_eq!(machine.runtime.image.read(base, 128).unwrap(), &[0; 128]);
        assert_eq!(context.registers.rax, base + 128);
    }
}
