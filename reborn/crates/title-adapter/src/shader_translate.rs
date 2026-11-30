//! Actual GFX10/DXIL translation, backed by the legacy shader translator as a
//! pure library.
//!
//! Reborn deliberately does not link the legacy GPU/runtime backend. The
//! `victory-shader` crate only parses a console container, discovers its native
//! program, lowers GFX10/LLVM-derived IR and emits host DXIL. This module is the
//! title-facing boundary around that translator; it never allocates a GPU
//! resource and never replays a legacy command list.

use victory_shader::emit::translate;
use victory_shader::native::HwStage;

use crate::error::AdapterError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleShaderStage {
    Vertex,
    Pixel,
    Compute,
    Mesh,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslatedTitleShader {
    pub stage: TitleShaderStage,
    /// Host DXIL container emitted by the legacy translator.
    pub dxil: Vec<u8>,
    /// DXIL container digest expected by D3D12.
    pub digest: [u8; 16],
    /// Root-constant dwords the translated shader reads.
    pub user_data_dwords: u32,
    /// Root CBV/SRV/UAV parameter indices, for pipeline layout construction.
    pub root_cbvs: Vec<u8>,
    pub root_srvs: Vec<u8>,
    pub root_uavs: Vec<u8>,
    pub sampler_count: usize,
    pub indexed_view_count: usize,
}

/// Translates an authorised console shader container. This is a pure function;
/// it does not run a title, bind a pipeline or allocate GPU resources.
pub fn translate_title_shader(container: &[u8]) -> Result<TranslatedTitleShader, AdapterError> {
    let host =
        translate(container).map_err(|error| AdapterError::ShaderTranslation(error.to_string()))?;
    let digest = host
        .dxil
        .get(4..20)
        .ok_or_else(|| AdapterError::ShaderTranslation("emitted DXIL has no digest".into()))?
        .try_into()
        .expect("sixteen-byte digest");
    let stage = match host.stage {
        HwStage::Vs => TitleShaderStage::Vertex,
        HwStage::Ps => TitleShaderStage::Pixel,
        HwStage::Cs => TitleShaderStage::Compute,
        HwStage::Ms => TitleShaderStage::Mesh,
        _ => TitleShaderStage::Other,
    };
    let user_data_dwords = host.user_data_dwords();
    Ok(TranslatedTitleShader {
        stage,
        dxil: host.dxil,
        digest,
        user_data_dwords,
        root_cbvs: host.root_cbvs,
        root_srvs: host.root_srvs,
        root_uavs: host.root_uavs,
        sampler_count: host.static_samplers.len(),
        indexed_view_count: host.root_indexed_views.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::synthetic_console_container;

    #[test]
    fn synthetic_console_program_translates_to_host_dxil() {
        let shader = translate_title_shader(&synthetic_console_container()).unwrap();
        assert_eq!(shader.stage, TitleShaderStage::Vertex);
        assert_eq!(shader.dxil.get(0..4), Some(&b"DXBC"[..]));
        assert!(shader.dxil.len() >= 20);
    }

    #[test]
    fn host_only_container_is_rejected_by_the_console_translator() {
        // A PC DXBC container has no Xbox XDAT/native program. The adapter
        // must report that through the translation boundary rather than
        // pretend a host shader is a translated title shader.
        let mut bytes = b"DXBC".to_vec();
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&(0x24u32).to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0x20u32.to_le_bytes());
        bytes.extend_from_slice(b"SHDR");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(matches!(
            translate_title_shader(&bytes),
            Err(AdapterError::ShaderTranslation(_))
        ));
    }
}
