//! DXBC container compatibility probe.
//!
//! The legacy `victory-shader` parser was studied as a reference: a `DXBC`
//! header, a bounded part table, then FourCC-tagged payloads. This parser is an
//! independent, read-only validation boundary. It identifies the container and
//! its native parts, but it does not pretend to translate GFX10/DXIL code.

use crate::error::AdapterError;

const HEADER_SIZE: usize = 0x20;
const MAX_PARTS: usize = 256;
pub const MAX_SHADER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderPart {
    pub fourcc: [u8; 4],
    pub offset: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderKind {
    /// A DXBC/DXIL container with no native code seen.
    Container,
    /// The container carries a `DXIL` part; translation is still required.
    Dxil,
    /// The container carries Xbox native code in `ACCC`; translation is still
    /// required.
    XboxNative,
    /// Header is valid but no recognised executable part was present.
    Unknown,
}

impl ShaderKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Dxil => "dxil",
            Self::XboxNative => "xbox-native",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShaderContainer {
    pub digest: [u8; 16],
    pub version: (u16, u16),
    pub parts: Vec<ShaderPart>,
    pub kind: ShaderKind,
}

impl ShaderContainer {
    pub fn has_part(&self, fourcc: &[u8; 4]) -> bool {
        self.parts.iter().any(|part| &part.fourcc == fourcc)
    }

    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    pub fn kind_label(&self) -> &'static str {
        self.kind.label()
    }
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, AdapterError> {
    data.get(at..at + 2)
        .map(|bytes| u16::from_le_bytes(bytes.try_into().expect("two bytes")))
        .ok_or(AdapterError::InvalidShader("truncated header"))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, AdapterError> {
    data.get(at..at + 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
        .ok_or(AdapterError::InvalidShader("truncated header"))
}

/// Parses and bounds-checks a DXBC container without translating its code.
pub fn parse_dxbc(data: &[u8]) -> Result<ShaderContainer, AdapterError> {
    if data.len() > MAX_SHADER_BYTES {
        return Err(AdapterError::ShaderTooLarge(data.len()));
    }
    if data.len() < HEADER_SIZE || &data[0..4] != b"DXBC" {
        return Err(AdapterError::InvalidShader("missing DXBC signature"));
    }
    let digest: [u8; 16] = data[4..20]
        .try_into()
        .expect("header digest is sixteen bytes");
    let version = (u16_at(data, 0x14)?, u16_at(data, 0x16)?);
    let total = u32_at(data, 0x18)? as usize;
    if total < HEADER_SIZE || total > data.len() {
        return Err(AdapterError::InvalidShader(
            "container size disagrees with payload",
        ));
    }
    let count = u32_at(data, 0x1C)? as usize;
    if count > MAX_PARTS {
        return Err(AdapterError::InvalidShader("implausible part count"));
    }
    let table_end = HEADER_SIZE
        .checked_add(count * 4)
        .ok_or(AdapterError::InvalidShader("part table overflow"))?;
    if table_end > total {
        return Err(AdapterError::InvalidShader("part table exceeds container"));
    }
    let mut parts = Vec::with_capacity(count);
    for index in 0..count {
        let header_at = HEADER_SIZE + index * 4;
        let offset = u32_at(data, header_at)? as usize;
        if offset < table_end {
            return Err(AdapterError::InvalidShader(
                "part header overlaps the container table",
            ));
        }
        let fourcc: [u8; 4] = data
            .get(offset..offset + 4)
            .ok_or(AdapterError::InvalidShader("part tag out of bounds"))?
            .try_into()
            .expect("four-byte tag");
        let size = u32_at(data, offset + 4)? as usize;
        let body_at = offset
            .checked_add(8)
            .ok_or(AdapterError::InvalidShader("part offset overflow"))?;
        let body_end = body_at
            .checked_add(size)
            .ok_or(AdapterError::InvalidShader("part size overflow"))?;
        if body_end > total {
            return Err(AdapterError::InvalidShader("part body out of bounds"));
        }
        parts.push(ShaderPart {
            fourcc,
            offset: offset as u32,
            size: size as u32,
        });
    }
    let mut ranges = parts
        .iter()
        .map(|part| {
            let start = part.offset as usize;
            let end = start + 8 + part.size as usize;
            (start, end)
        })
        .collect::<Vec<_>>();
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(AdapterError::InvalidShader("part bodies overlap"));
        }
    }
    let kind = if parts.iter().any(|part| &part.fourcc == b"ACCC") {
        ShaderKind::XboxNative
    } else if parts.iter().any(|part| &part.fourcc == b"DXIL") {
        ShaderKind::Dxil
    } else if parts
        .iter()
        .any(|part| &part.fourcc == b"SHDR" || &part.fourcc == b"SHEX")
    {
        ShaderKind::Container
    } else {
        ShaderKind::Unknown
    };
    Ok(ShaderContainer {
        digest,
        version,
        parts,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_container(parts: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let table_end = HEADER_SIZE + parts.len() * 4;
        let total = table_end + parts.iter().map(|(_, body)| 8 + body.len()).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"DXBC");
        out.extend_from_slice(&[0xAB; 16]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&5u16.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
        let mut offset = table_end;
        for (_, body) in parts {
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += 8 + body.len();
        }
        for (tag, body) in parts {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(body);
        }
        out
    }

    #[test]
    fn recognises_dxbc_dxil_and_native_parts() {
        let parsed = parse_dxbc(&build_container(&[(b"SHDR", &[1, 2, 3])])).unwrap();
        assert_eq!(parsed.kind, ShaderKind::Container);
        assert_eq!(parsed.part_count(), 1);
        assert!(parsed.has_part(b"SHDR"));

        let dxil = parse_dxbc(&build_container(&[(b"DXIL", &[0; 8])])).unwrap();
        assert_eq!(dxil.kind, ShaderKind::Dxil);
        let native = parse_dxbc(&build_container(&[(b"ACCC", &[0; 8])])).unwrap();
        assert_eq!(native.kind, ShaderKind::XboxNative);
    }

    #[test]
    fn rejects_bad_headers_offsets_and_sizes() {
        assert!(parse_dxbc(b"not-dxbc").is_err());
        let mut bytes = build_container(&[(b"SHDR", &[0; 4])]);
        let declared = bytes.len() as u32 + 1;
        bytes[0x18..0x1C].copy_from_slice(&declared.to_le_bytes());
        assert!(parse_dxbc(&bytes).is_err());

        let mut bytes = build_container(&[(b"SHDR", &[0; 4])]);
        bytes[0x20..0x24].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert!(parse_dxbc(&bytes).is_err());
    }

    #[test]
    fn rejects_parts_inside_the_table_and_overlapping_parts() {
        let mut bytes = build_container(&[(b"SHDR", &[0; 4])]);
        bytes[0x20..0x24].copy_from_slice(&0x20u32.to_le_bytes());
        assert!(parse_dxbc(&bytes).is_err());

        let mut bytes = build_container(&[(b"SHDR", &[0; 4]), (b"STAT", &[0; 4])]);
        let second = 0x24;
        let first_offset = u32::from_le_bytes(bytes[0x20..0x24].try_into().unwrap());
        bytes[second..second + 4].copy_from_slice(&first_offset.to_le_bytes());
        assert!(parse_dxbc(&bytes).is_err());
    }

    #[test]
    fn rejects_oversized_containers_before_allocation() {
        let bytes = vec![0u8; MAX_SHADER_BYTES + 1];
        assert!(matches!(
            parse_dxbc(&bytes),
            Err(AdapterError::ShaderTooLarge(_))
        ));
    }
}
