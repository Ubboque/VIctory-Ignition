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
    GetCurrentThreadId,
    QueryPerformanceCounter,
    QueryPerformanceFrequency,
    CloseHandle,
    SubmitFrame,
    Memcpy,
    Memmove,
    Memset,
    Memcmp,
    Strlen,
}

impl HleFunction {
    pub const ALL: [Self; 17] = [
        Self::GetCurrentProcessId,
        Self::Sleep,
        Self::XGameRuntimeInitialize,
        Self::CreateThread,
        Self::WaitForSingleObject,
        Self::SubmitGraphics,
        Self::ExitProcess,
        Self::GetCurrentThreadId,
        Self::QueryPerformanceCounter,
        Self::QueryPerformanceFrequency,
        Self::CloseHandle,
        Self::SubmitFrame,
        Self::Memcpy,
        Self::Memmove,
        Self::Memset,
        Self::Memcmp,
        Self::Strlen,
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
            Self::GetCurrentThreadId => 8,
            Self::QueryPerformanceCounter => 9,
            Self::QueryPerformanceFrequency => 10,
            Self::CloseHandle => 11,
            Self::SubmitFrame => 12,
            Self::Memcpy => 13,
            Self::Memmove => 14,
            Self::Memset => 15,
            Self::Memcmp => 16,
            Self::Strlen => 17,
        })
    }

    pub const fn dll(self) -> &'static str {
        match self {
            Self::SubmitFrame => "reborn.dll",
            Self::Memcpy | Self::Memmove | Self::Memset | Self::Memcmp | Self::Strlen => {
                "ucrtbase.dll"
            }
            Self::GetCurrentProcessId
            | Self::Sleep
            | Self::CreateThread
            | Self::WaitForSingleObject
            | Self::SubmitGraphics
            | Self::ExitProcess
            | Self::GetCurrentThreadId
            | Self::QueryPerformanceCounter
            | Self::QueryPerformanceFrequency
            | Self::CloseHandle => "kernel32.dll",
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
            Self::GetCurrentThreadId => "GetCurrentThreadId",
            Self::QueryPerformanceCounter => "QueryPerformanceCounter",
            Self::QueryPerformanceFrequency => "QueryPerformanceFrequency",
            Self::CloseHandle => "CloseHandle",
            Self::SubmitFrame => "SubmitFrame",
            Self::Memcpy => "memcpy",
            Self::Memmove => "memmove",
            Self::Memset => "memset",
            Self::Memcmp => "memcmp",
            Self::Strlen => "strlen",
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
                | Self::Sleep
                | Self::XGameRuntimeInitialize
                | Self::GetCurrentThreadId
                | Self::QueryPerformanceCounter
                | Self::QueryPerformanceFrequency
                | Self::CloseHandle
                | Self::SubmitFrame
                | Self::Memcpy
                | Self::Memmove
                | Self::Memset
                | Self::Memcmp
                | Self::Strlen
        )
    }

    /// Whether the execution host implements this symbolic service. Catalog
    /// membership alone is not enough: unresolved host services must be
    /// reported as unsupported before an image is mapped.
    pub const fn is_execution_supported(self) -> bool {
        !matches!(self, Self::Sleep | Self::XGameRuntimeInitialize)
    }

    pub fn call(self, _args: [u64; 4]) -> Result<u64, String> {
        match self {
            Self::GetCurrentProcessId => Ok(u64::from(std::process::id())),
            Self::Sleep | Self::XGameRuntimeInitialize => {
                Err("HLE function requires the execution host".into())
            }
            Self::CreateThread
            | Self::WaitForSingleObject
            | Self::SubmitGraphics
            | Self::ExitProcess
            | Self::GetCurrentThreadId
            | Self::QueryPerformanceCounter
            | Self::QueryPerformanceFrequency
            | Self::CloseHandle
            | Self::SubmitFrame
            | Self::Memcpy
            | Self::Memmove
            | Self::Memset
            | Self::Memcmp
            | Self::Strlen => Err("HLE function requires the execution host".into()),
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
        self.functions.iter().copied().find(|function| {
            function.name() == name.as_str()
                && (function.dll().eq_ignore_ascii_case(dll)
                    || (function.dll() == "kernel32.dll"
                        && *function != HleFunction::SubmitGraphics
                        && crate::legacy_compat::api_sets::kernel_alias(dll, name))
                    || (function.dll() == "ucrtbase.dll"
                        && crate::legacy_compat::api_sets::crt_alias(dll)))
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
        let function = HleFunction::from_id(id).ok_or(ThreadError::UnknownHleFunction(id))?;
        if function.needs_execution_host() {
            return Err(ThreadError::HostServiceRequired(id));
        }
        if self.calls.len() < 4096 {
            self.calls.push(id);
        }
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
        assert_eq!(
            catalog.resolve("kernel32.dll", &ImportSymbol::Ordinal(1)),
            None
        );
    }

    #[test]
    fn dispatcher_is_bounded_to_known_ids_and_returns_symbolic_results() {
        let mut dispatcher = HleDispatcher::new();
        let pid = dispatcher
            .dispatch(HleFunction::GetCurrentProcessId.id(), [0; 4])
            .unwrap();
        assert_eq!(pid, u64::from(std::process::id()));
        assert_eq!(dispatcher.calls(), &[HleFunction::GetCurrentProcessId.id()]);
        assert!(dispatcher.dispatch(HleId(999), [0; 4]).is_err());
        assert!(
            dispatcher
                .dispatch(HleFunction::Sleep.id(), [0; 4])
                .is_err()
        );
        assert!(
            dispatcher
                .dispatch(HleFunction::XGameRuntimeInitialize.id(), [0; 4])
                .is_err()
        );
    }

    #[test]
    fn host_support_excludes_services_that_fail_closed_at_dispatch() {
        assert!(HleFunction::GetCurrentProcessId.is_execution_supported());
        assert!(HleFunction::SubmitGraphics.is_execution_supported());
        assert!(!HleFunction::Sleep.is_execution_supported());
        assert!(!HleFunction::XGameRuntimeInitialize.is_execution_supported());
    }
}
