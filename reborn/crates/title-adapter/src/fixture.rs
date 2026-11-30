//! Generated console-shader fixture for the translation boundary.
//!
//! The bytes are an authorised synthetic FSSM/XBCH program (a vertex shader
//! containing only `s_endpgm`), not a title asset. It exercises the same
//! container/native-program path as a title shader without reading or launching
//! any game content.

use zlib_rs::ReturnCode;

const ABSENT: u64 = 0xDEAD_BEEF_DEAD_BEEF;
const RECORD_SIZE: usize = 0x54;
const STAGE_DATA: usize = 0x14c + 8 * (4 + 10 * 10 * 4);

fn xbch(unpacked: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; zlib_rs::compress_bound(unpacked.len())];
    let (stream, rc) = zlib_rs::compress_slice(&mut buf, unpacked, zlib_rs::DeflateConfig::new(6));
    assert_eq!(rc, ReturnCode::Ok);
    let mut out = b"XBCH".to_vec();
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&(stream.len() as u64).to_le_bytes());
    out.extend_from_slice(&(unpacked.len() as u64).to_le_bytes());
    out.extend_from_slice(stream);
    out
}

/// Minimal VS with no IO and an immediate `s_endpgm`.
pub fn synthetic_console_container() -> Vec<u8> {
    let code = 0xBF81_0000u32.to_le_bytes();
    let mut payload = 6u64.to_le_bytes().to_vec();
    payload.resize(0x68, 0);
    for at in [0x08, 0x10, 0x18, 0x20, 0x28, 0x30, 0x48, 0x60] {
        payload[at..at + 8].copy_from_slice(&ABSENT.to_le_bytes());
    }
    let record = payload.len() as u64;
    payload[0x28..0x30].copy_from_slice(&record.to_le_bytes());
    let code_at = record + RECORD_SIZE as u64 + STAGE_DATA as u64;
    payload.extend_from_slice(&code_at.to_le_bytes());
    payload.extend_from_slice(&(code.len() as u64).to_le_bytes());
    payload.extend_from_slice(&[0; 4]);
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.resize(record as usize + 0x50, 0);
    payload.extend_from_slice(&(28u32 | 31 << 20).to_le_bytes());
    payload.extend_from_slice(&vec![0; STAGE_DATA]);
    payload.extend_from_slice(&code);
    let mut fssm = b"FSSM".to_vec();
    fssm.extend_from_slice(&0x101u32.to_le_bytes());
    fssm.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    fssm.extend_from_slice(&payload);
    let native = xbch(&fssm);
    let mut part = vec![0u8; 0x18];
    part.extend_from_slice(b"XDAT");
    part.extend_from_slice(&1u32.to_le_bytes());
    part.extend_from_slice(&0x24u32.to_le_bytes());
    part.extend_from_slice(&0x0du32.to_le_bytes());
    let offset = (part.len() + 8) as u32;
    part.extend_from_slice(&offset.to_le_bytes());
    part.extend_from_slice(&(native.len() as u32).to_le_bytes());
    part.extend_from_slice(&native);
    let table = 0x20 + 4;
    let total = table + 8 + part.len();
    let mut out = b"DXBC".to_vec();
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(table as u32).to_le_bytes());
    out.extend_from_slice(b"DXIL");
    out.extend_from_slice(&(part.len() as u32).to_le_bytes());
    out.extend_from_slice(&part);
    out
}
