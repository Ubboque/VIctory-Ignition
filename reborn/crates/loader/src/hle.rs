use victory_pe::ImportSymbol;

use crate::error::ThreadError;
use crate::image::{ImportBinding, ImportResolver};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HleId(pub u32);

impl HleId {
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Symbolic implementation targets. These are IDs, not host addresses, so
/// title guest memory never contains a Rust function pointer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HleFunction {
    GetCurrentProcessId,
    Sleep,
    XGameRuntimeInitialize,
    CreateThread,
    WaitForSingleObject,
    SubmitGraphics,
    ExitProcess,
}

impl HleFunction {
    pub const ALL: [Self; 7] = [
        Self::GetCurrentProcessId,
        Self::Sleep,
        Self::XGameRuntimeInitialize,
        Self::CreateThread,
        Self::WaitForSingleObject,
        Self::SubmitGraphics,
        Self::ExitProcess,
    ];

    pub const fn id(self) -> HleId {
        HleId(match self {
            Self::GetCurrentProcessId => 1,
            Self::Sleep => 2,
            Self::XGameRuntimeInitialize => 3,
            Self::CreateThread => 4,
            Self::WaitForSingleObject => 5,
            Self::SubmitGraphics => 6,
            Self::ExitProcess => 7,
        })
    }

    pub const fn dll(self) -> &'static str {
        match self {
            Self::GetCurrentProcessId
            | Self::Sleep
            | Self::CreateThread
            | Self::WaitForSingleObject
            | Self::SubmitGraphics
            | Self::ExitProcess => "kernel32.dll",
            Self::XGameRuntimeInitialize => "xgameruntime.dll",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::GetCurrentProcessId => "GetCurrentProcessId",
            Self::Sleep => "Sleep",
            Self::XGameRuntimeInitialize => "XGameRuntimeInitialize",
            Self::CreateThread => "CreateThread",
            Self::WaitForSingleObject => "WaitForSingleObject",
            Self::SubmitGraphics => "SubmitGraphics",
            Self::ExitProcess => "ExitProcess",
        }
    }

    /// These calls need the execution host to manipulate guest threads,
    /// graphics submission or process lifetime. They must never be reduced to
    /// a silent no-op by the bare dispatcher.
    pub const fn needs_execution_host(self) -> bool {
        matches!(
            self,
            Self::CreateThread
                | Self::WaitForSingleObject
                | Self::SubmitGraphics
                | Self::ExitProcess
        )
    }

    pub fn call(self, args: [u64; 4]) -> Result<u64, String> {
        match self {
            Self::GetCurrentProcessId => Ok(0x1234),
            Self::Sleep => {
                let _ = args;
                Ok(0)
            }
            Self::XGameRuntimeInitialize => Ok(0),
            Self::CreateThread
            | Self::WaitForSingleObject
            | Self::SubmitGraphics
            | Self::ExitProcess => Err("HLE function requires the execution host".into()),
        }
    }

    pub fn from_id(id: HleId) -> Option<Self> {
        Self::ALL.into_iter().find(|function| function.id() == id)
    }
}

#[derive(Clone, Debug)]
pub struct HleCatalog {
    functions: Vec<HleFunction>,
}

impl Default for HleCatalog {
    fn default() -> Self {
        Self::standard()
    }
}

impl HleCatalog {
    pub fn new(functions: impl IntoIterator<Item = HleFunction>) -> Self {
        Self {
            functions: functions.into_iter().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.functions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
    }

    pub fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Option<HleFunction> {
        let ImportSymbol::Name { name, .. } = symbol else {
            return None;
        };
        self.functions
            .iter()
            .copied()
            .find(|function| {
                function.dll().eq_ignore_ascii_case(dll) && function.name() == name.as_str()
            })
    }
}

impl FromIterator<HleFunction> for HleCatalog {
    fn from_iter<T: IntoIterator<Item = HleFunction>>(iter: T) -> Self {
        Self::new(iter)
    }
}

impl HleCatalog {
    pub fn standard() -> Self {
        Self::new(HleFunction::ALL)
    }
}

pub struct CatalogResolver<'a> {
    catalog: &'a HleCatalog,
}

impl<'a> CatalogResolver<'a> {
    pub fn new(catalog: &'a HleCatalog) -> Self {
        Self { catalog }
    }
}

impl ImportResolver for CatalogResolver<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Option<ImportBinding> {
        self.catalog
            .resolve(dll, symbol)
            .map(|function| ImportBinding::Hle(function.id()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct HleDispatcher {
    calls: Vec<HleId>,
}

impl HleDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> &[HleId] {
        &self.calls
    }

    pub fn dispatch(&mut self, id: HleId, args: [u64; 4]) -> Result<u64, ThreadError> {
        let function =
            HleFunction::from_id(id).ok_or(ThreadError::UnknownHleFunction(id))?;
        if function.needs_execution_host() {
            return Err(ThreadError::HostServiceRequired(id));
        }
        self.calls.push(id);
        function
            .call(args)
            .map_err(|_| ThreadError::HostServiceRequired(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_resolves_case_sensitive_symbol_and_case_insensitive_dll() {
        let catalog = HleCatalog::standard();
        let symbol = ImportSymbol::Name {
            hint: 0,
            name: "GetCurrentProcessId".into(),
        };
        assert_eq!(
            catalog.resolve("KERNEL32.DLL", &symbol),
            Some(HleFunction::GetCurrentProcessId)
        );
        assert_eq!(
            catalog.resolve(
                "xgameruntime.dll",
                &ImportSymbol::Name {
                    hint: 0,
                    name: "XGameRuntimeInitialize".into()
                }
            ),
            Some(HleFunction::XGameRuntimeInitialize)
        );
        assert_eq!(catalog.resolve("kernel32.dll", &ImportSymbol::Ordinal(1)), None);
    }

    #[test]
    fn dispatcher_is_bounded_to_known_ids_and_returns_symbolic_results() {
        let mut dispatcher = HleDispatcher::new();
        let pid = dispatcher
            .dispatch(HleFunction::GetCurrentProcessId.id(), [0; 4])
            .unwrap();
        assert_eq!(pid, 0x1234);
        assert_eq!(dispatcher.calls(), &[HleFunction::GetCurrentProcessId.id()]);
        assert!(dispatcher.dispatch(HleId(999), [0; 4]).is_err());
    }
}
