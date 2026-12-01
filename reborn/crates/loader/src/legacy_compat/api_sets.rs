//! Name-only adaptation of victory-hle/src/host.rs and modules/kernel.rs.
//! Unlike the legacy native pass-through, this resolves only implemented
//! symbolic Reborn calls. No host DLL, pointer or GPU dependency is imported.
pub fn kernel_alias(dll: &str, symbol: &str) -> bool {
    let dll = dll.to_ascii_lowercase();
    if dll == "kernelbase.dll" {
        return true;
    }
    let family = match symbol {
        "GetCurrentProcessId" | "GetCurrentThreadId" | "CreateThread" | "ExitProcess" => {
            "api-ms-win-core-processthreads-"
        }
        "WaitForSingleObject" | "Sleep" => "api-ms-win-core-synch-",
        "QueryPerformanceCounter" | "QueryPerformanceFrequency" => "api-ms-win-core-profile-",
        "CloseHandle" => "api-ms-win-core-handle-",
        _ => return false,
    };
    // Accept known contracts only. A similarly named DLL is not a contract.
    dll.strip_prefix(family).is_some_and(|version| {
        matches!(
            version,
            "l1-1-0.dll" | "l1-1-1.dll" | "l1-1-2.dll" | "l1-2-0.dll"
        )
    })
}

pub fn crt_alias(dll: &str) -> bool {
    matches!(
        dll.to_ascii_lowercase().as_str(),
        "msvcrt.dll"
            | "vcruntime140.dll"
            | "vcruntime140_1.dll"
            | "api-ms-win-crt-string-l1-1-0.dll"
    )
}

#[cfg(test)]
mod tests {
    use crate::{HleCatalog, HleFunction};
    use victory_pe::ImportSymbol;
    #[test]
    fn known_aliases_resolve_only_existing_symbolic_services() {
        let catalog = HleCatalog::standard();
        let symbol = |name: &str| ImportSymbol::Name {
            hint: 0,
            name: name.into(),
        };
        assert_eq!(
            catalog.resolve(
                "api-ms-win-core-profile-l1-1-0.dll",
                &symbol("QueryPerformanceCounter")
            ),
            Some(HleFunction::QueryPerformanceCounter)
        );
        assert_eq!(
            catalog.resolve("kernelbase.dll", &symbol("GetCurrentThreadId")),
            Some(HleFunction::GetCurrentThreadId)
        );
        assert!(
            !catalog
                .resolve("api-ms-win-core-synch-l1-2-0.dll", &symbol("Sleep"))
                .unwrap()
                .is_execution_supported()
        );
    }
    #[test]
    fn fake_contracts_wrong_families_and_fixture_exports_do_not_alias() {
        let catalog = HleCatalog::standard();
        let symbol = |name: &str| ImportSymbol::Name {
            hint: 0,
            name: name.into(),
        };
        for dll in [
            "api-ms-win-core-profile-evil.dll",
            "api-ms-win-core-synch-l1-1-0.dll",
            "title.dll",
        ] {
            assert!(
                catalog
                    .resolve(dll, &symbol("QueryPerformanceCounter"))
                    .is_none()
            );
        }
        assert!(
            catalog
                .resolve("kernelbase.dll", &symbol("SubmitGraphics"))
                .is_none()
        );
    }
}
