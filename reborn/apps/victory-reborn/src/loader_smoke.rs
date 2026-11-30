//! Generated executable fixture through the portable loader, HLE catalog,
//! guest memory, bounded thread scheduler and lifecycle. No game content is
//! read, no host loader is called and no title code executes.

use std::error::Error;

use victory_reborn_loader::{
    CatalogResolver, HleCatalog, HleFunction, LoadConfig, ThreadState, TitleRuntime, fixture, load,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "--help") {
        println!(
            "usage: victory-reborn --loader-smoke\n\
             Generated PE32+ fixture only; no executable is launched."
        );
        return Ok(());
    }

    let bytes = fixture::fixture_bytes();
    let catalog = HleCatalog::default();
    let resolver = CatalogResolver::new(&catalog);
    let image = load(&bytes, &LoadConfig::default(), &resolver)?;
    let entry_byte = image.read(image.entry_va, 1)?[0];
    println!(
        "loader_scope=generated-pe-fixture class=contract no_game_launch=true no_host_loader=true"
    );
    println!(
        "loader_image bytes={} image_base={:#x} entry={:#x} sections={} imports={} image_bytes={} entry_byte={:#x} class=measured source=victory-pe",
        bytes.len(),
        image.image_base,
        image.entry_va,
        image.info.sections.len(),
        image.import_count(),
        image.info.size_of_image,
        entry_byte
    );
    for import in &image.imports {
        println!(
            "loader_import dll={} symbol={} iat_rva={:#x} binding={:?} class=measured source=hle-catalog",
            import.dll, import.symbol, import.iat_slot_rva, import.binding
        );
    }

    let mut runtime = TitleRuntime::new(image, 4)?;
    runtime.initialize()?;
    runtime.mark_ready()?;
    runtime.begin_frame()?;
    let pid = runtime.dispatch(HleFunction::GetCurrentProcessId.id(), [0; 4])?;
    let extra = runtime.start_thread(
        runtime.image.entry_va,
        runtime.image.stack_base + runtime.image.stack_size,
        0x1000,
    )?;
    runtime.scheduler.exit(extra)?;
    runtime.present()?;
    runtime.end_frame()?;
    let main_state = runtime
        .scheduler
        .state(1)
        .ok_or_else(|| std::io::Error::other("main guest thread is missing"))?;
    println!(
        "loader_guest mapped_bytes={} stack_bytes={} tls_callbacks={} class=measured source=loader",
        runtime.image.mapped_bytes, runtime.image.stack_size, runtime.image.tls_callbacks.len()
    );
    println!(
        "loader_threads main_state={:?} extra_threads=1 active={} limit={} class=measured source=scheduler",
        main_state,
        runtime.scheduler.active_count(),
        runtime.scheduler.limit()
    );
    println!(
        "loader_hle function={} result={:#x} calls={} class=measured source=hle-dispatch",
        HleFunction::GetCurrentProcessId.name(),
        pid,
        runtime.hle_calls().len()
    );
    runtime.stop()?;
    println!(
        "loader_lifecycle state={:?} main_state={:?} class=measured source=lifecycle",
        runtime.lifecycle, main_state
    );
    assert_eq!(main_state, ThreadState::Running);
    println!(
        "loader_result status=complete executable_loaded=true imports_bound=true guest_mapped=true threads_bounded=true hle_dispatched=true lifecycle_complete=true class=measured"
    );
    Ok(())
}
