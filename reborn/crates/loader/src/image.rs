use std::collections::BTreeSet;

use victory_pe::{ImageInfo, ImportSymbol};
use victory_reborn_runtime::{GuestAddress, GuestMemory, GuestMemoryMap};

use crate::error::LoadError;
use crate::hle::HleId;

/// High bit marker for a symbolic HLE target written into an IAT slot. This is
/// deliberately not a host address: title memory never receives a Rust pointer.
pub const HLE_BINDING_TAG: u64 = 0x484C_4500_0000_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportBinding {
    Hle(HleId),
}

impl ImportBinding {
    pub const fn encoded(self) -> u64 {
        match self {
            Self::Hle(id) => HLE_BINDING_TAG | id.get() as u64,
        }
    }
}

/// Resolves `dll!symbol` to a symbolic runtime binding. Returning `None` is a
/// hard load failure: Reborn does not install silent no-op stubs.
pub trait ImportResolver {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Option<ImportBinding>;
}

#[derive(Clone, Debug)]
pub struct ResolvedImport {
    pub dll: String,
    pub symbol: ImportSymbol,
    pub iat_slot_rva: u32,
    pub binding: ImportBinding,
}

#[derive(Clone, Debug)]
pub struct LoadConfig {
    pub max_image_bytes: u64,
    pub max_guest_bytes: u64,
    pub stack_bytes: u64,
    /// Optional preferred stack base. `None` places the stack after the image.
    pub stack_base: Option<u64>,
}

impl Default for LoadConfig {
    fn default() -> Self {
        Self {
            max_image_bytes: 64 << 20,
            max_guest_bytes: 256 << 20,
            stack_bytes: 1 << 20,
            stack_base: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LoadedImage {
    pub info: ImageInfo,
    pub image_base: u64,
    pub entry_va: u64,
    pub stack_base: u64,
    pub stack_size: u64,
    pub imports: Vec<ResolvedImport>,
    pub tls_callbacks: Vec<u64>,
    pub mapped_bytes: u64,
    next_stack_base: u64,
    guest: GuestMemoryMap,
    code_ranges: Vec<(u64, u64)>,
    code_generation: u64,
}

impl LoadedImage {
    pub fn read(&self, address: u64, length: usize) -> Result<&[u8], LoadError> {
        self.guest
            .read(GuestAddress(address), length)
            .map_err(LoadError::Guest)
    }

    pub fn read_prefix(&self, address: u64, max: usize) -> Result<&[u8], LoadError> {
        self.guest
            .read_prefix(address, max)
            .map_err(LoadError::Guest)
    }

    pub fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), LoadError> {
        let result = self.guest
            .write(address, bytes)
            .map_err(LoadError::Guest);
        if result.is_ok() && !bytes.is_empty() {
            let end = address.saturating_add(bytes.len() as u64);
            if self
                .code_ranges
                .iter()
                .any(|(start, region_end)| address < *region_end && *start < end)
            {
                self.code_generation = self.code_generation.wrapping_add(1);
            }
        }
        result
    }

    pub fn code_generation(&self) -> u64 {
        self.code_generation
    }

    /// Adds a zeroed, non-overlapping guest stack for an executable-created
    /// thread. The region budget is enforced by `GuestMemoryMap`.
    pub fn allocate_stack(&mut self, bytes: u64) -> Result<(u64, u64), LoadError> {
        if bytes == 0 {
            return Err(LoadError::Unsupported("thread stack size must be nonzero"));
        }
        let base = align_up(self.next_stack_base, 0x10000);
        if base < self.next_stack_base {
            return Err(LoadError::Unsupported("thread stack address overflow"));
        }
        let end = base
            .checked_add(bytes)
            .ok_or(LoadError::Unsupported("thread stack size overflow"))?;
        let length = usize::try_from(bytes)
            .map_err(|_| LoadError::Unsupported("thread stack does not fit the host"))?;
        self.guest.insert(base, vec![0u8; length])?;
        self.next_stack_base = end;
        self.mapped_bytes = self.mapped_bytes.saturating_add(bytes);
        Ok((base, bytes))
    }

    pub fn import_count(&self) -> usize {
        self.imports.len()
    }

    pub fn hle_import_ids(&self) -> Vec<HleId> {
        self.imports
            .iter()
            .map(|import| match import.binding {
                ImportBinding::Hle(id) => id,
            })
            .collect()
    }
}

pub fn load(
    data: &[u8],
    config: &LoadConfig,
    resolver: &dyn ImportResolver,
) -> Result<LoadedImage, LoadError> {
    let info = ImageInfo::parse(data)?;
    if info.machine != victory_pe::MACHINE_AMD64 {
        return Err(LoadError::Unsupported("executable is not AMD64"));
    }
    if info.is_dll() {
        return Err(LoadError::Unsupported("a DLL is not an executable image"));
    }
    if info.entry_rva == 0 {
        return Err(LoadError::InvalidEntryPoint);
    }
    if info.size_of_image == 0 {
        return Err(LoadError::Unsupported("image has zero mapped size"));
    }
    if u64::from(info.size_of_image) > config.max_image_bytes {
        return Err(LoadError::ImageTooLarge {
            bytes: u64::from(info.size_of_image),
            limit: config.max_image_bytes,
        });
    }
    if info.image_base == 0 {
        // Reborn currently maps at the image's preferred base. A zero base
        // would make every RVA ambiguous.
        return Err(LoadError::InvalidImageBase(info.image_base));
    }

    let image_len = usize::try_from(info.size_of_image)
        .map_err(|_| LoadError::Unsupported("image size does not fit the host"))?;
    let mut image = vec![0u8; image_len];
    map_headers_and_sections(data, &info, &mut image)?;

    let imports = bind_imports(&mut image, &info, resolver)?;
    let tls_callbacks = validate_tls(&info)?;

    let stack_base = match config.stack_base {
        Some(base) => base,
        None => align_up(
            info.image_base
                .checked_add(u64::from(info.size_of_image))
                .and_then(|end| end.checked_add(0x10000))
                .ok_or(LoadError::Unsupported("image/stack address overflow"))?,
            0x10000,
        ),
    };
    if config.stack_bytes == 0 {
        return Err(LoadError::Unsupported("stack size must be nonzero"));
    }
    if stack_base < info.image_base.saturating_add(u64::from(info.size_of_image))
        && stack_base
            .checked_add(config.stack_bytes)
            .is_some_and(|end| end > info.image_base)
    {
        return Err(LoadError::Unsupported(
            "stack region overlaps the loaded image",
        ));
    }
    let required = u64::from(info.size_of_image)
        .checked_add(config.stack_bytes)
        .ok_or(LoadError::Unsupported("guest byte count overflow"))?;
    if required > config.max_guest_bytes {
        return Err(LoadError::GuestBudget {
            required,
            limit: config.max_guest_bytes,
        });
    }

    let mut guest = GuestMemoryMap::new(config.max_guest_bytes);
    guest.insert(info.image_base, image)?;
    guest.insert(stack_base, vec![0u8; usize::try_from(config.stack_bytes).map_err(|_| {
        LoadError::Unsupported("stack size does not fit the host")
    })?])?;

    let code_ranges = info
        .sections
        .iter()
        .filter(|section| section.characteristics & 0x2000_0000 != 0)
        .filter_map(|section| {
            let start = info.image_base.checked_add(u64::from(section.rva))?;
            let end = start.checked_add(u64::from(section.virtual_size.max(section.file_size)))?;
            (end > start).then_some((start, end))
        })
        .collect();

    Ok(LoadedImage {
        entry_va: info
            .image_base
            .checked_add(u64::from(info.entry_rva))
            .ok_or(LoadError::Unsupported("entry-point address overflow"))?,
        tls_callbacks,
        imports,
        mapped_bytes: required,
        image_base: info.image_base,
        stack_base,
        stack_size: config.stack_bytes,
        next_stack_base: stack_base.saturating_add(config.stack_bytes),
        info,
        guest,
        code_ranges,
        code_generation: 0,
    })
}

fn map_headers_and_sections(
    data: &[u8],
    info: &ImageInfo,
    image: &mut [u8],
) -> Result<(), LoadError> {
    if image.is_empty() {
        return Err(LoadError::Unsupported("empty mapped image"));
    }
    let header_limit = info
        .sections
        .iter()
        .map(|section| section.rva as usize)
        .min()
        .unwrap_or(0x400)
        .min(image.len())
        .min(data.len());
    if header_limit == 0 {
        return Err(LoadError::Unsupported("image has no file headers"));
    }
    image[..header_limit].copy_from_slice(&data[..header_limit]);

    let mut ranges = Vec::with_capacity(info.sections.len());
    for section in &info.sections {
        let span = if section.virtual_size == 0 {
            section.file_size
        } else {
            section.virtual_size
        };
        let start = section.rva as usize;
        let end = start
            .checked_add(span as usize)
            .ok_or_else(|| LoadError::InvalidSection {
                name: section.name.clone(),
                rva: section.rva,
                virtual_size: span,
            })?;
        if end > image.len() {
            return Err(LoadError::InvalidSection {
                name: section.name.clone(),
                rva: section.rva,
                virtual_size: span,
            });
        }
        let copy_len = section.file_size.min(span) as usize;
        let source_end = (section.file_offset as usize)
            .checked_add(copy_len)
            .ok_or_else(|| LoadError::InvalidSection {
                name: section.name.clone(),
                rva: section.rva,
                virtual_size: span,
            })?;
        if source_end > data.len() {
            return Err(LoadError::InvalidSection {
                name: section.name.clone(),
                rva: section.rva,
                virtual_size: span,
            });
        }
        if copy_len != 0 {
            image[start..start + copy_len]
                .copy_from_slice(&data[section.file_offset as usize..source_end]);
        }
        ranges.push((start, end, section.name.clone()));
    }
    ranges.sort_unstable_by_key(|range| range.0);
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(LoadError::OverlappingSection {
                first: pair[0].2.clone(),
                second: pair[1].2.clone(),
            });
        }
    }
    Ok(())
}

fn bind_imports(
    image: &mut [u8],
    info: &ImageInfo,
    resolver: &dyn ImportResolver,
) -> Result<Vec<ResolvedImport>, LoadError> {
    let mut resolved = Vec::new();
    let mut seen_slots = BTreeSet::new();
    for module in info.imports.iter().chain(info.delay_imports.iter()) {
        for entry in &module.entries {
            let slot = entry.iat_slot_rva;
            if slot.checked_add(8).is_none_or(|end| end as usize > image.len()) {
                return Err(LoadError::InvalidImportSlot {
                    dll: module.dll.clone(),
                    slot_rva: slot,
                });
            }
            if !seen_slots.insert(slot) {
                return Err(LoadError::DuplicateImport {
                    dll: module.dll.clone(),
                    symbol: entry.symbol.to_string(),
                });
            }
            let Some(binding) = resolver.resolve(&module.dll, &entry.symbol) else {
                return Err(LoadError::MissingImport {
                    dll: module.dll.clone(),
                    symbol: entry.symbol.to_string(),
                });
            };
            let encoded = binding.encoded().to_le_bytes();
            image[slot as usize..slot as usize + 8].copy_from_slice(&encoded);
            resolved.push(ResolvedImport {
                dll: module.dll.clone(),
                symbol: entry.symbol.clone(),
                iat_slot_rva: slot,
                binding,
            });
        }
    }
    Ok(resolved)
}

fn validate_tls(info: &ImageInfo) -> Result<Vec<u64>, LoadError> {
    let Some(tls) = &info.tls else {
        return Ok(Vec::new());
    };
    let mut callbacks = Vec::with_capacity(tls.callback_rvas.len());
    for rva in &tls.callback_rvas {
        let Some(end) = rva.checked_add(1) else {
            return Err(LoadError::InvalidTlsCallback(*rva));
        };
        if end > info.size_of_image {
            return Err(LoadError::InvalidTlsCallback(*rva));
        }
        callbacks.push(
            info.image_base
                .checked_add(u64::from(*rva))
                .ok_or(LoadError::InvalidTlsCallback(*rva))?,
        );
    }
    Ok(callbacks)
}

fn align_up(value: u64, alignment: u64) -> u64 {
    let mask = alignment - 1;
    value.saturating_add(mask) & !mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::hle::{CatalogResolver, HleCatalog};

    struct Missing;

    impl ImportResolver for Missing {
        fn resolve(&self, _dll: &str, _symbol: &ImportSymbol) -> Option<ImportBinding> {
            None
        }
    }

    #[test]
    fn loads_fixture_sections_imports_and_guest_memory() {
        let catalog = HleCatalog::default();
        let resolver = CatalogResolver::new(&catalog);
        let loaded = load(
            &fixture::fixture_bytes(),
            &LoadConfig::default(),
            &resolver,
        )
        .unwrap();
        assert_eq!(loaded.info.machine, victory_pe::MACHINE_AMD64);
        assert_eq!(loaded.entry_va, fixture::IMAGE_BASE + 0x1000);
        assert_eq!(loaded.import_count(), 1);
        assert_eq!(loaded.info.sections.len(), 2);
        assert_eq!(loaded.stack_size, 1 << 20);
        assert!(loaded.mapped_bytes >= u64::from(loaded.info.size_of_image) + loaded.stack_size);
        let first = loaded
            .read(loaded.entry_va, 1)
            .expect("entry is mapped");
        assert_eq!(first, [0xC3]);
        let slot = loaded.imports[0].iat_slot_rva as u64;
        let encoded = loaded
            .read(loaded.image_base + slot, 8)
            .expect("IAT slot is mapped");
        assert_eq!(
            u64::from_le_bytes(encoded.try_into().unwrap()) & HLE_BINDING_TAG,
            HLE_BINDING_TAG
        );
    }

    #[test]
    fn missing_import_fails_closed() {
        let error = load(
            &fixture::fixture_bytes(),
            &LoadConfig::default(),
            &Missing,
        )
        .unwrap_err();
        assert!(matches!(error, LoadError::MissingImport { .. }));
    }

    #[test]
    fn executable_writes_advance_code_generation_but_data_writes_do_not() {
        let catalog = HleCatalog::default();
        let resolver = CatalogResolver::new(&catalog);
        let mut loaded = load(
            &fixture::execution_fixture_bytes(),
            &LoadConfig::default(),
            &resolver,
        )
        .unwrap();
        let before = loaded.code_generation();
        loaded.write(loaded.entry_va, &[0x90]).unwrap();
        assert_eq!(loaded.code_generation(), before + 1);
        let data_section = loaded
            .info
            .sections
            .iter()
            .find(|section| section.name == ".data")
            .expect("fixture data section");
        let data = loaded.image_base + u64::from(data_section.rva);
        loaded.write(data, &[0x90]).unwrap();
        assert_eq!(loaded.code_generation(), before + 1);
    }

    #[test]
    fn guest_and_image_budgets_are_enforced() {
        let catalog = HleCatalog::default();
        let resolver = CatalogResolver::new(&catalog);
        let config = LoadConfig {
            max_image_bytes: 0x100,
            ..LoadConfig::default()
        };
        assert!(matches!(
            load(&fixture::fixture_bytes(), &config, &resolver),
            Err(LoadError::ImageTooLarge { .. })
        ));
        let config = LoadConfig {
            max_guest_bytes: 0x1000,
            ..LoadConfig::default()
        };
        assert!(matches!(
            load(&fixture::fixture_bytes(), &config, &resolver),
            Err(LoadError::GuestBudget { .. })
        ));
    }

    #[test]
    fn malformed_images_do_not_panic() {
        let catalog = HleCatalog::default();
        let resolver = CatalogResolver::new(&catalog);
        assert!(load(&[], &LoadConfig::default(), &resolver).is_err());
        let mut bytes = fixture::fixture_bytes();
        bytes.truncate(0x100);
        assert!(load(&bytes, &LoadConfig::default(), &resolver).is_err());
    }
}
