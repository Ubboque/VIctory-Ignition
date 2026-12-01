//! Generated executable fixture used by loader/HLE tests and the loader smoke.
//! It contains no game code or data: one executable section with `ret`, one
//! import (`kernel32.dll!GetCurrentProcessId`) and a normal IAT.

pub const IMAGE_BASE: u64 = 0x1_4000_0000;
pub const IMAGE_SIZE: u32 = 0x3000;

const PE_OFFSET: usize = 0x80;
const OPTIONAL_OFFSET: usize = 0x98;
const OPTIONAL_SIZE: u16 = 240;
const SECTION_OFFSET: usize = OPTIONAL_OFFSET + OPTIONAL_SIZE as usize;
const TEXT_RVA: u32 = 0x1000;
const IDATA_RVA: u32 = 0x2000;
const TEXT_RAW: usize = 0x400;
const IDATA_RAW: usize = 0x600;

fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Builds a PE32+ fixture. The import descriptor is at RVA 0x2000, the DLL
/// name at 0x2060, the ILT at 0x2080, the IAT at 0x20A0 and the hint/name at
/// 0x20C0.
pub fn fixture_bytes() -> Vec<u8> {
    let mut bytes = vec![0u8; 0x800];
    bytes[0..2].copy_from_slice(b"MZ");
    put32(&mut bytes, 0x3C, PE_OFFSET as u32);
    bytes[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(b"PE\0\0");
    let coffee = PE_OFFSET + 4;
    put16(&mut bytes, coffee, 0x8664);
    put16(&mut bytes, coffee + 2, 2);
    put16(&mut bytes, coffee + 16, OPTIONAL_SIZE);

    put16(&mut bytes, OPTIONAL_OFFSET, 0x20B);
    put32(&mut bytes, OPTIONAL_OFFSET + 16, TEXT_RVA);
    put32(&mut bytes, OPTIONAL_OFFSET + 20, TEXT_RVA);
    put64(&mut bytes, OPTIONAL_OFFSET + 24, IMAGE_BASE);
    put32(&mut bytes, OPTIONAL_OFFSET + 32, 0x1000);
    put32(&mut bytes, OPTIONAL_OFFSET + 36, 0x200);
    put16(&mut bytes, OPTIONAL_OFFSET + 40, 6);
    put16(&mut bytes, OPTIONAL_OFFSET + 48, 6);
    put32(&mut bytes, OPTIONAL_OFFSET + 56, IMAGE_SIZE);
    put32(&mut bytes, OPTIONAL_OFFSET + 60, 0x400);
    put16(&mut bytes, OPTIONAL_OFFSET + 68, 3);
    put64(&mut bytes, OPTIONAL_OFFSET + 72, 1 << 20);
    put64(&mut bytes, OPTIONAL_OFFSET + 80, 1 << 12);
    put64(&mut bytes, OPTIONAL_OFFSET + 88, 1 << 20);
    put64(&mut bytes, OPTIONAL_OFFSET + 96, 1 << 12);
    put32(&mut bytes, OPTIONAL_OFFSET + 108, 16);
    // Data directory[IMPORT] = RVA 0x2000, size 0x100.
    put32(&mut bytes, OPTIONAL_OFFSET + 112 + 8, IDATA_RVA);
    put32(&mut bytes, OPTIONAL_OFFSET + 112 + 12, 0x100);

    // .text: one ret instruction, executable/readable.
    let text = SECTION_OFFSET;
    bytes[text..text + 5].copy_from_slice(b".text");
    put32(&mut bytes, text + 8, 0x10);
    put32(&mut bytes, text + 12, TEXT_RVA);
    put32(&mut bytes, text + 16, 0x200);
    put32(&mut bytes, text + 20, TEXT_RAW as u32);
    put32(&mut bytes, text + 36, 0x6000_0020);
    bytes[TEXT_RAW] = 0xC3;

    // .idata: descriptor, name, ILT, IAT and hint/name.
    let idata = SECTION_OFFSET + 40;
    bytes[idata..idata + 6].copy_from_slice(b".idata");
    put32(&mut bytes, idata + 8, 0x200);
    put32(&mut bytes, idata + 12, IDATA_RVA);
    put32(&mut bytes, idata + 16, 0x200);
    put32(&mut bytes, idata + 20, IDATA_RAW as u32);
    put32(&mut bytes, idata + 36, 0x4000_0040);

    let idata_base = IDATA_RAW;
    put32(&mut bytes, idata_base, 0x2080);
    put32(&mut bytes, idata_base + 12, 0x2060);
    put32(&mut bytes, idata_base + 16, 0x20A0);
    let name = b"kernel32.dll\0";
    bytes[idata_base + 0x60..idata_base + 0x60 + name.len()].copy_from_slice(name);
    let thunk = 0x2000_0000_0000_20C0u64;
    put64(&mut bytes, idata_base + 0x80, thunk);
    put64(&mut bytes, idata_base + 0xA0, thunk);
    // A two-byte hint precedes the NUL-terminated symbol name at 0x20C0.
    let hint_name = b"GetCurrentProcessId\0";
    bytes[idata_base + 0xC2..idata_base + 0xC2 + hint_name.len()].copy_from_slice(hint_name);

    bytes
}

/// Variant of the execution image whose entry point starts with console-only
/// Zen 2 instructions. It exercises the reused legacy decoder without HLE.
pub fn console_fixture_bytes() -> Vec<u8> {
    let mut bytes = execution_fixture_bytes();
    let code = [
        // lea rdi, [rsp-0x80]
        0x48, 0x8D, 0x7C, 0x24, 0x80, // mov rbx, 0x1122334455667788
        0x48, 0xBB, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, // mov [rdi], rbx
        0x48, 0x89, 0x1F, // mov rax, rdi
        0x48, 0x89, 0xF8, // clzero
        0x0F, 0x01, 0xFC, // mov rbx, [rdi]
        0x48, 0x8B, 0x1F, // test rbx, rbx; jne fail
        0x48, 0x85, 0xDB, 0x75, 0x14, // rdpid eax; test rax, rax; jne fail
        0xF3, 0x0F, 0xC7, 0xF8, 0x48, 0x85, 0xC0, 0x75, 0x0B,
        // rdpru; test rax, rax; je fail
        0x0F, 0x01, 0xFD, 0x48, 0x85, 0xC0, 0x74, 0x03, // xor eax, eax; ret
        0x31, 0xC0, 0xC3, // fail: mov eax, 1; ret
        0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    ];
    bytes[EXEC_TEXT_RAW..EXEC_TEXT_RAW + code.len()].copy_from_slice(&code);
    bytes
}

/// A bounded self-authored loop used only to measure interpreter throughput.
pub fn loop_fixture_bytes() -> Vec<u8> {
    let mut bytes = execution_fixture_bytes();
    let code = [
        // mov ecx, 1_000_000
        0xB9, 0x40, 0x42, 0x0F, 0x00, // dec ecx
        0xFF, 0xC9, // jnz -4 (back to dec)
        0x75, 0xFC, // mov eax, ecx (must be zero after the loop); ret
        0x89, 0xC8, 0xC3,
    ];
    bytes[EXEC_TEXT_RAW..EXEC_TEXT_RAW + code.len()].copy_from_slice(&code);
    bytes
}

// ---------------------------------------------------------------------------
// Execution fixture: a self-authored PE32+ program with real machine code.
// ---------------------------------------------------------------------------

const EXEC_IMAGE_SIZE: u32 = 0x4000;
const EXEC_FILE_SIZE: usize = 0x1C00;
const EXEC_TEXT_RAW: usize = 0x400;
const EXEC_TEXT_SIZE: usize = 0x200;
const EXEC_IDATA_RAW: usize = 0x1400;
const EXEC_IDATA_SIZE: usize = 0x400;
const EXEC_DATA_RAW: usize = 0x1800;
const EXEC_DATA_SIZE: usize = 0x400;
const EXEC_TEXT_RVA: u32 = 0x1000;
const EXEC_IDATA_RVA: u32 = 0x2000;
const EXEC_DATA_RVA: u32 = 0x3000;
const EXEC_IAT: u32 = 0x20C0;
const EXEC_ILT: u32 = 0x2080;
const EXEC_DLL_NAME: u32 = 0x2060;
const EXEC_COMMAND_1: u32 = 0x3000;
const EXEC_COMMAND_2: u32 = 0x3020;
pub const EXEC_GUEST_VERTICES: u32 = 0x3040;
pub const EXEC_GUEST_INDICES: u32 = 0x30B0;
pub const EXEC_GUEST_TEXTURE: u32 = 0x30C0;
pub const EXEC_GUEST_TEXTURE2: u32 = 0x31C0;
pub const EXEC_GUEST_VERTEX_BYTES: usize = 3 * 9 * 4;
pub const EXEC_GUEST_INDEX_BYTES: usize = 3 * 4;
pub const EXEC_GUEST_TEXTURE_BYTES: usize = 8 * 8 * 4;
pub const EXEC_GUEST_TEXTURE2_BYTES: usize = 8 * 8 * 4;

#[derive(Clone, Copy)]
enum Target {
    Label(&'static str),
    Rva(u32),
}

#[derive(Clone, Copy)]
struct Fixup {
    at: usize,
    target: Target,
    width: usize,
}

#[derive(Default)]
struct Assembler {
    bytes: Vec<u8>,
    labels: std::collections::BTreeMap<&'static str, usize>,
    fixups: Vec<Fixup>,
}

impl Assembler {
    fn label(&mut self, name: &'static str) {
        self.labels.insert(name, self.bytes.len());
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn rip_target(&mut self, prefix: &[u8], target: Target) {
        self.raw(prefix);
        let at = self.bytes.len();
        self.raw(&[0; 4]);
        self.fixups.push(Fixup {
            at,
            target,
            width: 4,
        });
    }

    fn sub_rsp(&mut self, value: u8) {
        self.raw(&[0x48, 0x83, 0xEC, value]);
    }

    fn add_rsp(&mut self, value: u8) {
        self.raw(&[0x48, 0x83, 0xC4, value]);
    }

    fn mov_rax_imm(&mut self, value: u64) {
        self.raw(&[0x48, 0xB8]);
        self.raw(&value.to_le_bytes());
    }

    fn mov_rcx_imm(&mut self, value: u64) {
        self.raw(&[0x48, 0xB9]);
        self.raw(&value.to_le_bytes());
    }

    fn lea_r8(&mut self, target: Target) {
        self.rip_target(&[0x4C, 0x8D, 0x05], target);
    }

    fn mov_r9_imm(&mut self, value: u32) {
        self.raw(&[0x41, 0xB9]);
        self.raw(&value.to_le_bytes());
    }

    fn mov_edx_imm(&mut self, value: u32) {
        self.raw(&[0xBA]);
        self.raw(&value.to_le_bytes());
    }

    fn xor_ecx(&mut self) {
        self.raw(&[0x31, 0xC9]);
    }

    fn xor_edx(&mut self) {
        self.raw(&[0x31, 0xD2]);
    }

    fn mov_ecx_imm(&mut self, value: u32) {
        self.raw(&[0xB9]);
        self.raw(&value.to_le_bytes());
    }

    fn mov_eax_imm(&mut self, value: u32) {
        self.raw(&[0xB8]);
        self.raw(&value.to_le_bytes());
    }

    fn mov_rax_iat(&mut self, slot: u32) {
        self.rip_target(&[0x48, 0x8B, 0x05], Target::Rva(slot));
    }

    fn lea_rdi(&mut self, rva: u32) {
        self.rip_target(&[0x48, 0x8D, 0x3D], Target::Rva(rva));
    }

    fn call_rax(&mut self) {
        self.raw(&[0xFF, 0xD0]);
    }

    fn mov_rbx_rax(&mut self) {
        self.raw(&[0x48, 0x89, 0xC3]);
    }

    fn mov_r12_rax(&mut self) {
        self.raw(&[0x49, 0x89, 0xC4]);
    }

    fn mov_rcx_rdi(&mut self) {
        self.raw(&[0x48, 0x89, 0xF9]);
    }

    fn mov_rcx_r12(&mut self) {
        self.raw(&[0x4C, 0x89, 0xE1]);
    }

    fn mov_rsp_rax(&mut self, disp: u8) {
        self.raw(&[0x48, 0x89, 0x44, 0x24, disp]);
    }

    fn mov_rsp_rcx(&mut self, disp: u8) {
        self.raw(&[0x48, 0x89, 0x4C, 0x24, disp]);
    }

    fn mov_rsp_rbx(&mut self, disp: u8) {
        self.raw(&[0x48, 0x89, 0x5C, 0x24, disp]);
    }

    fn mov_rsp_r12(&mut self, disp: u8) {
        self.raw(&[0x4C, 0x89, 0x64, 0x24, disp]);
    }

    fn mov_rdi_imm(&mut self, disp: u8, value: u32) {
        self.raw(&[0xC7, 0x47, disp]);
        self.raw(&value.to_le_bytes());
    }

    fn mov_rdi_eax(&mut self, disp: u8) {
        self.raw(&[0x89, 0x47, disp]);
    }

    fn xor_eax(&mut self) {
        self.raw(&[0x31, 0xC0]);
    }

    fn ret(&mut self) {
        self.raw(&[0xC3]);
    }

    fn write_command(&mut self, slot: u32, tint: [f32; 4]) {
        self.mov_rdi_imm(0, 1);
        self.mov_rdi_imm(4, slot);
        self.mov_rdi_imm(8, 3);
        self.mov_rdi_imm(12, 0);
        for (index, value) in tint.into_iter().enumerate() {
            self.mov_eax_imm(value.to_bits());
            self.mov_rdi_eax(16 + index as u8 * 4);
        }
    }

    fn finish(self) -> Vec<u8> {
        let mut output = self.bytes;
        for fixup in &self.fixups {
            let target = match fixup.target {
                Target::Label(name) => {
                    IMAGE_BASE + u64::from(EXEC_TEXT_RVA) + self.labels[name] as u64
                }
                Target::Rva(rva) => IMAGE_BASE + u64::from(rva),
            };
            if fixup.width == 4 {
                let next = IMAGE_BASE + u64::from(EXEC_TEXT_RVA) + fixup.at as u64 + 4;
                let displacement = (target as i64 - next as i64) as i32;
                output[fixup.at..fixup.at + 4].copy_from_slice(&displacement.to_le_bytes());
            } else {
                let bytes = target.to_le_bytes();
                output[fixup.at..fixup.at + 8].copy_from_slice(&bytes);
            }
        }
        output
    }
}

fn execution_code() -> Vec<u8> {
    let mut code = Assembler::default();
    code.label("main");
    code.sub_rsp(0x38);
    code.mov_rax_imm(0x1122_3344_5566_7788);
    code.mov_rsp_rax(0x20);
    code.mov_rax_iat(EXEC_IAT);
    code.call_rax();
    code.mov_rbx_rax();
    code.mov_rsp_rbx(0x28);
    code.xor_ecx();
    code.xor_edx();
    code.lea_r8(Target::Label("thread_entry"));
    code.mov_r9_imm(0xCAFE);
    code.mov_rax_iat(EXEC_IAT + 8);
    code.call_rax();
    code.mov_r12_rax();
    code.mov_rsp_r12(0x30);
    code.lea_rdi(EXEC_COMMAND_1);
    code.write_command(1, [1.0, 0.5, 0.25, 1.0]);
    code.mov_rcx_rdi();
    code.mov_edx_imm(1);
    code.mov_rax_iat(EXEC_IAT + 24);
    code.call_rax();
    code.mov_rcx_r12();
    code.mov_edx_imm(0xFFFF_FFFF);
    code.mov_rax_iat(EXEC_IAT + 16);
    code.call_rax();
    code.mov_ecx_imm(42);
    code.mov_rax_iat(EXEC_IAT + 32);
    code.call_rax();
    code.add_rsp(0x38);
    code.xor_eax();
    code.ret();

    code.label("thread_entry");
    code.sub_rsp(0x28);
    // Record the R9 parameter passed to CreateThread; if the ABI order is
    // wrong this marker changes and the execution test fails.
    code.mov_rsp_rcx(0x20);
    code.mov_rcx_imm(0xBEEF);
    code.mov_rax_iat(EXEC_IAT);
    code.call_rax();
    code.lea_rdi(EXEC_COMMAND_2);
    code.write_command(0, [1.0, 0.5, 0.25, 1.0]);
    code.mov_rcx_rdi();
    code.mov_edx_imm(1);
    code.mov_rax_iat(EXEC_IAT + 24);
    code.call_rax();
    code.add_rsp(0x28);
    code.ret();
    code.finish()
}

/// Geometry, indices and an RGBA8 texture live inside the generated guest
/// image. The integrated boot reads these bytes through the loader, never from
/// a benchmark scene generator.
pub fn guest_asset_bytes() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut vertices = Vec::with_capacity(EXEC_GUEST_VERTEX_BYTES);
    let points = [
        ([-0.8f32, -0.8, 0.0], [0.0f32, 1.0], [1.0f32, 0.2, 0.1, 1.0]),
        ([0.8, -0.8, 0.0], [1.0, 1.0], [0.1, 1.0, 0.2, 1.0]),
        ([0.0, 0.9, 0.0], [0.5, 0.0], [0.1, 0.3, 1.0, 1.0]),
    ];
    for (position, uv, color) in points {
        for value in position.into_iter().chain(uv).chain(color) {
            vertices.extend_from_slice(&value.to_le_bytes());
        }
    }
    let indices = (0u32..3).flat_map(u32::to_le_bytes).collect::<Vec<u8>>();
    let mut texture = Vec::with_capacity(EXEC_GUEST_TEXTURE_BYTES);
    for y in 0..8u32 {
        for x in 0..8u32 {
            texture.extend_from_slice(&[
                (32 + x * 20) as u8,
                (16 + y * 24) as u8,
                (96 + (x ^ y) * 12) as u8,
                255,
            ]);
        }
    }
    (vertices, indices, texture)
}

pub fn guest_texture_two_bytes() -> Vec<u8> {
    let mut texture = Vec::with_capacity(EXEC_GUEST_TEXTURE2_BYTES);
    for y in 0..8u32 {
        for x in 0..8u32 {
            texture.extend_from_slice(&[
                (16 + y * 22) as u8,
                (128 + x * 13) as u8,
                (48 + (x.wrapping_mul(3) ^ y) * 9) as u8,
                255,
            ]);
        }
    }
    texture
}

/// Builds a PE32+ executable whose code drives process/thread HLE calls,
/// stack memory writes and two guest graphics command records.
pub fn execution_fixture_bytes() -> Vec<u8> {
    execution_fixture_with_code(execution_code())
}

/// Builds the same validated PE container with caller-supplied text. This is
/// used by differential CPU tests; the import table remains the audited HLE
/// fixture table and no host code pointer is ever accepted.
pub fn execution_fixture_with_code(code: Vec<u8>) -> Vec<u8> {
    let mut bytes = vec![0u8; EXEC_FILE_SIZE];
    bytes[0..2].copy_from_slice(b"MZ");
    put32(&mut bytes, 0x3C, PE_OFFSET as u32);
    bytes[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(b"PE\0\0");
    let coffee = PE_OFFSET + 4;
    put16(&mut bytes, coffee, 0x8664);
    put16(&mut bytes, coffee + 2, 3);
    put16(&mut bytes, coffee + 16, OPTIONAL_SIZE);
    put16(&mut bytes, coffee + 18, 0x0022);

    put16(&mut bytes, OPTIONAL_OFFSET, 0x20B);
    put32(&mut bytes, OPTIONAL_OFFSET + 16, EXEC_TEXT_RVA);
    put32(&mut bytes, OPTIONAL_OFFSET + 20, EXEC_TEXT_RVA);
    put64(&mut bytes, OPTIONAL_OFFSET + 24, IMAGE_BASE);
    put32(&mut bytes, OPTIONAL_OFFSET + 32, 0x1000);
    put32(&mut bytes, OPTIONAL_OFFSET + 36, 0x200);
    put16(&mut bytes, OPTIONAL_OFFSET + 40, 6);
    put16(&mut bytes, OPTIONAL_OFFSET + 48, 6);
    put32(&mut bytes, OPTIONAL_OFFSET + 56, EXEC_IMAGE_SIZE);
    put32(&mut bytes, OPTIONAL_OFFSET + 60, 0x400);
    put16(&mut bytes, OPTIONAL_OFFSET + 68, 3);
    put64(&mut bytes, OPTIONAL_OFFSET + 72, 1 << 20);
    put64(&mut bytes, OPTIONAL_OFFSET + 80, 1 << 12);
    put64(&mut bytes, OPTIONAL_OFFSET + 88, 1 << 20);
    put64(&mut bytes, OPTIONAL_OFFSET + 96, 1 << 12);
    put32(&mut bytes, OPTIONAL_OFFSET + 108, 16);
    put32(&mut bytes, OPTIONAL_OFFSET + 112 + 8, EXEC_IDATA_RVA);
    put32(&mut bytes, OPTIONAL_OFFSET + 112 + 12, 0x100);

    let text = SECTION_OFFSET;
    bytes[text..text + 5].copy_from_slice(b".text");
    put32(&mut bytes, text + 8, EXEC_TEXT_SIZE as u32);
    put32(&mut bytes, text + 12, EXEC_TEXT_RVA);
    put32(&mut bytes, text + 16, EXEC_TEXT_SIZE as u32);
    put32(&mut bytes, text + 20, EXEC_TEXT_RAW as u32);
    put32(&mut bytes, text + 36, 0x6000_0020);

    let idata = SECTION_OFFSET + 40;
    bytes[idata..idata + 6].copy_from_slice(b".idata");
    put32(&mut bytes, idata + 8, EXEC_IDATA_SIZE as u32);
    put32(&mut bytes, idata + 12, EXEC_IDATA_RVA);
    put32(&mut bytes, idata + 16, EXEC_IDATA_SIZE as u32);
    put32(&mut bytes, idata + 20, EXEC_IDATA_RAW as u32);
    put32(&mut bytes, idata + 36, 0x4000_0040);

    let data = SECTION_OFFSET + 80;
    bytes[data..data + 5].copy_from_slice(b".data");
    put32(&mut bytes, data + 8, EXEC_DATA_SIZE as u32);
    put32(&mut bytes, data + 12, EXEC_DATA_RVA);
    put32(&mut bytes, data + 16, EXEC_DATA_SIZE as u32);
    put32(&mut bytes, data + 20, EXEC_DATA_RAW as u32);
    put32(&mut bytes, data + 36, 0xC000_0040);

    assert!(
        code.len() <= EXEC_TEXT_SIZE,
        "execution fixture code overflow"
    );
    bytes[EXEC_TEXT_RAW..EXEC_TEXT_RAW + code.len()].copy_from_slice(&code);

    let (vertices, indices, texture) = guest_asset_bytes();
    let data_start = EXEC_DATA_RAW + (EXEC_GUEST_VERTICES - EXEC_DATA_RVA) as usize;
    bytes[data_start..data_start + vertices.len()].copy_from_slice(&vertices);
    let index_start = EXEC_DATA_RAW + (EXEC_GUEST_INDICES - EXEC_DATA_RVA) as usize;
    bytes[index_start..index_start + indices.len()].copy_from_slice(&indices);
    let texture_start = EXEC_DATA_RAW + (EXEC_GUEST_TEXTURE - EXEC_DATA_RVA) as usize;
    bytes[texture_start..texture_start + texture.len()].copy_from_slice(&texture);
    let texture_two = guest_texture_two_bytes();
    let texture_two_start = EXEC_DATA_RAW + (EXEC_GUEST_TEXTURE2 - EXEC_DATA_RVA) as usize;
    bytes[texture_two_start..texture_two_start + texture_two.len()].copy_from_slice(&texture_two);

    let idata_base = EXEC_IDATA_RAW;
    put32(&mut bytes, idata_base, EXEC_ILT);
    put32(&mut bytes, idata_base + 12, EXEC_DLL_NAME);
    put32(&mut bytes, idata_base + 16, EXEC_IAT);
    let dll = b"kernel32.dll\0";
    bytes[idata_base + 0x60..idata_base + 0x60 + dll.len()].copy_from_slice(dll);
    let names = [
        "GetCurrentProcessId",
        "CreateThread",
        "WaitForSingleObject",
        "SubmitGraphics",
        "ExitProcess",
    ];
    for (index, name) in names.iter().enumerate() {
        let thunk = 0x2000_0000_0000_2100u64 + (index as u64 * 0x20);
        put64(&mut bytes, idata_base + 0x80 + index * 8, thunk);
        put64(&mut bytes, idata_base + 0xC0 + index * 8, thunk);
        // All five symbols are synthetic HLE services in this fixture. The
        // loader resolves them by catalog name, never by host address.
        let hint_at = idata_base + 0x100 + index * 0x20;
        put16(&mut bytes, hint_at, 0);
        bytes[hint_at + 2..hint_at + 2 + name.len()].copy_from_slice(name.as_bytes());
    }
    bytes
}

/// Regression-only self-authored application for the public live-frame ABI.
/// Each frame is submitted during guest execution, with a guest-written serial
/// and changed tint. No requested title is ever replaced with this image.
pub fn live_execution_fixture_bytes() -> Vec<u8> {
    let mut bytes = execution_fixture_bytes();
    bytes[EXEC_IDATA_RAW..EXEC_IDATA_RAW + EXEC_IDATA_SIZE].fill(0);
    put32(&mut bytes, EXEC_IDATA_RAW, EXEC_ILT);
    put32(&mut bytes, EXEC_IDATA_RAW + 12, EXEC_DLL_NAME);
    put32(&mut bytes, EXEC_IDATA_RAW + 16, EXEC_IAT);
    bytes[EXEC_IDATA_RAW + 0x60..EXEC_IDATA_RAW + 0x6b].copy_from_slice(b"reborn.dll\0");
    put64(&mut bytes, EXEC_IDATA_RAW + 0x80, 0x2100);
    put64(&mut bytes, EXEC_IDATA_RAW + 0xc0, 0x2100);
    bytes[EXEC_IDATA_RAW + 0x102..EXEC_IDATA_RAW + 0x10e].copy_from_slice(b"SubmitFrame\0");
    let header = EXEC_DATA_RAW;
    bytes[header..header + 4].copy_from_slice(b"RBF1");
    put32(&mut bytes, header + 4, 1);
    put64(&mut bytes, header + 8, 1);
    put32(&mut bytes, header + 16, 3);
    put32(&mut bytes, header + 20, 1);
    put64(&mut bytes, header + 24, IMAGE_BASE + 0x32c0);
    put64(&mut bytes, header + 32, IMAGE_BASE + 0x3350);
    put64(&mut bytes, header + 40, 0);
    for (n, kind, pointer, length) in [
        (0, 1, EXEC_GUEST_VERTICES, EXEC_GUEST_VERTEX_BYTES),
        (1, 2, EXEC_GUEST_INDICES, EXEC_GUEST_INDEX_BYTES),
        (2, 3, EXEC_GUEST_TEXTURE, EXEC_GUEST_TEXTURE_BYTES),
    ] {
        let record = EXEC_DATA_RAW + 0x2c0 + n * 48;
        bytes[record..record + 48].fill(0);
        put64(&mut bytes, record, n as u64 + 1);
        put32(&mut bytes, record + 12, kind);
        put64(&mut bytes, record + 16, IMAGE_BASE + u64::from(pointer));
        put64(&mut bytes, record + 24, length as u64);
        if kind == 3 {
            put32(&mut bytes, record + 32, 8);
            put32(&mut bytes, record + 36, 8);
            put32(&mut bytes, record + 40, 1);
            put32(&mut bytes, record + 44, 28);
        }
    }
    let draw = EXEC_DATA_RAW + 0x350;
    bytes[draw..draw + 144].fill(0);
    for n in 0..3 {
        put64(&mut bytes, draw + n * 16, n as u64 + 1);
    }
    put32(&mut bytes, draw + 48, 3);
    for n in 0..16 {
        put32(
            &mut bytes,
            draw + 64 + n * 4,
            if n % 5 == 0 { 1f32.to_bits() } else { 0 },
        );
    }
    for n in 0..4 {
        put32(&mut bytes, draw + 128 + n * 4, 1f32.to_bits());
    }
    let mut code = Assembler::default();
    code.sub_rsp(0x28);
    for serial in 1..=2 {
        code.lea_rdi(0x3000);
        code.mov_rdi_imm(8, serial);
        if serial == 2 {
            code.lea_rdi(0x33d0);
            code.mov_rdi_imm(4, 0.1f32.to_bits());
            code.mov_rdi_imm(8, 0.1f32.to_bits());
        }
        code.mov_rcx_imm(IMAGE_BASE + 0x3000);
        code.mov_edx_imm(48);
        code.mov_r9_imm(0);
        code.raw(&[0x41, 0xb8, 1, 0, 0, 0]);
        code.mov_rax_iat(EXEC_IAT);
        code.call_rax();
    }
    code.add_rsp(0x28);
    code.mov_eax_imm(42);
    code.ret();
    let code = code.finish();
    assert!(code.len() < EXEC_TEXT_SIZE);
    bytes[EXEC_TEXT_RAW..EXEC_TEXT_RAW + EXEC_TEXT_SIZE].fill(0);
    bytes[EXEC_TEXT_RAW..EXEC_TEXT_RAW + code.len()].copy_from_slice(&code);
    bytes
}

#[cfg(test)]
mod execution_tests {
    use super::*;
    use victory_pe::ImageInfo;

    #[test]
    fn execution_fixture_has_five_imports_and_two_sections() {
        let info = ImageInfo::parse(&execution_fixture_bytes()).unwrap();
        assert_eq!(info.entry_rva, EXEC_TEXT_RVA);
        assert_eq!(info.sections.len(), 3);
        assert_eq!(info.imports.len(), 1);
        assert_eq!(info.imports[0].entries.len(), 5);
        assert_eq!(
            info.imports[0].entries[0].symbol.to_string(),
            "GetCurrentProcessId"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_pe::ImageInfo;

    #[test]
    fn fixture_is_a_valid_pe64_with_one_import() {
        let info = ImageInfo::parse(&fixture_bytes()).unwrap();
        assert_eq!(info.machine, victory_pe::MACHINE_AMD64);
        assert!(!info.is_dll());
        assert_eq!(info.entry_rva, TEXT_RVA);
        assert_eq!(info.image_base, IMAGE_BASE);
        assert_eq!(info.imports.len(), 1);
        assert_eq!(info.imports[0].dll, "kernel32.dll");
        assert_eq!(info.imports[0].entries.len(), 1);
        assert_eq!(
            info.imports[0].entries[0].symbol.to_string(),
            "GetCurrentProcessId"
        );
    }

    #[test]
    fn guest_texture_slots_are_distinct_and_inside_the_image() {
        let bytes = execution_fixture_bytes();
        let first = guest_asset_bytes().2;
        let second = guest_texture_two_bytes();
        assert_eq!(first.len(), EXEC_GUEST_TEXTURE_BYTES);
        assert_eq!(second.len(), EXEC_GUEST_TEXTURE2_BYTES);
        assert_ne!(first, second);
        assert!(
            EXEC_GUEST_TEXTURE2 + EXEC_GUEST_TEXTURE2_BYTES as u32
                <= EXEC_DATA_RVA + EXEC_DATA_SIZE as u32
        );
        let offset = EXEC_DATA_RAW + (EXEC_GUEST_TEXTURE2 - EXEC_DATA_RVA) as usize;
        assert_eq!(&bytes[offset..offset + second.len()], second.as_slice());
    }
}
