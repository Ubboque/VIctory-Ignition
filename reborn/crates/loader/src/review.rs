//! Read-only executable review used by the standalone launch interface.
//!
//! This parses an application image and classifies every static and delay
//! import against Reborn's symbolic HLE catalog. It never maps guest memory,
//! executes title code or treats an unresolved import as a usable service.

use victory_pe::ImageInfo;

use crate::error::LoadError;
use crate::hle::HleCatalog;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportReview {
    pub dll: String,
    pub symbol: String,
    pub supported: bool,
    pub delay: bool,
}

#[derive(Clone, Debug)]
pub struct ExecutableReview {
    pub machine: u16,
    pub image_base: u64,
    pub entry_rva: u32,
    pub size_of_image: u32,
    pub tls_callbacks: usize,
    pub imports: Vec<ImportReview>,
}

impl ExecutableReview {
    pub fn supported_imports(&self) -> impl Iterator<Item = &ImportReview> {
        self.imports.iter().filter(|entry| entry.supported)
    }

    pub fn unsupported_imports(&self) -> impl Iterator<Item = &ImportReview> {
        self.imports.iter().filter(|entry| !entry.supported)
    }
}

/// Parses an image and classifies its imports without loading it. A parse error
/// is returned unchanged so the caller can print the exact PE diagnostic.
pub fn review_executable(data: &[u8], catalog: &HleCatalog) -> Result<ExecutableReview, LoadError> {
    let info = ImageInfo::parse(data).map_err(LoadError::Pe)?;
    let mut imports = Vec::new();
    for module in info.imports.iter() {
        collect_module(catalog, module, false, &mut imports);
    }
    for module in info.delay_imports.iter() {
        collect_module(catalog, module, true, &mut imports);
    }
    Ok(ExecutableReview {
        machine: info.machine,
        image_base: info.image_base,
        entry_rva: info.entry_rva,
        size_of_image: info.size_of_image,
        tls_callbacks: info
            .tls
            .as_ref()
            .map_or(0, |directory| directory.callback_rvas.len()),
        imports,
    })
}

fn collect_module(
    catalog: &HleCatalog,
    module: &victory_pe::ImportModule,
    delay: bool,
    out: &mut Vec<ImportReview>,
) {
    for entry in &module.entries {
        out.push(ImportReview {
            dll: module.dll.clone(),
            symbol: entry.symbol.to_string(),
            supported: catalog
                .resolve(&module.dll, &entry.symbol)
                .is_some_and(|function| function.is_execution_supported()),
            delay,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn reviews_the_generated_fixture_imports_without_loading_them() {
        let review =
            review_executable(&fixture::execution_fixture_bytes(), &HleCatalog::standard())
                .unwrap();
        assert_eq!(review.machine, victory_pe::MACHINE_AMD64);
        assert_eq!(review.imports.len(), 5);
        assert_eq!(review.supported_imports().count(), 5);
        assert_eq!(review.unsupported_imports().count(), 0);
        assert_eq!(review.tls_callbacks, 0);
    }

    #[test]
    fn a_non_pe_is_reported_as_a_parse_error() {
        assert!(matches!(
            review_executable(b"not a PE", &HleCatalog::standard()),
            Err(LoadError::Pe(_))
        ));
    }
}
