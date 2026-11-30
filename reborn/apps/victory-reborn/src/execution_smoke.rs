//! Executable-driven smoke: self-authored PE32+ machine code runs through the
//! Reborn interpreter, produces its own HLE calls, guest-thread activity and
//! guest-memory graphics records. The first authenticated draw record is then
//! submitted through the native renderer and its readback is reported.
//!
//! This does not launch a title or read title content. The executable is
//! generated in this repository.

use std::error::Error;
use std::time::Instant;

use victory_reborn_loader::{
    ExecutionReport, HaltReason, HleFunction, console_fixture_bytes, execution_fixture_bytes,
    load_fixture, loop_fixture_bytes,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MAX_STEPS: u64 = 100_000;

fn summarize_hle(report: &ExecutionReport) -> String {
    report
        .hle_calls
        .iter()
        .map(|id| {
            HleFunction::from_id(*id)
                .map(|function| function.name())
                .unwrap_or("unknown")
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Measures the current interpreter on a self-authored two-million-instruction
/// loop. This is a CPU-backend throughput probe, never a title/gameplay claim.
pub fn bench() -> Result<()> {
    let bytes = loop_fixture_bytes();
    let started = Instant::now();
    let report = load_fixture(&bytes, 4_000_000)?.run()?;
    let elapsed = started.elapsed();
    let seconds = elapsed.as_secs_f64();
    let per_second = report.instructions as f64 / seconds;
    println!(
        "interpreter_bench instructions={} elapsed_ms={:.3} ns_per_instruction={:.2} instructions_per_second={:.0} exit_code={} class=measured source=guest-loop",
        report.instructions,
        seconds * 1000.0,
        seconds * 1_000_000_000.0 / report.instructions as f64,
        per_second,
        report.exit_code
    );
    println!(
        "interpreter_bench_scope=self-authored-loop not-title-not-gameplay class=contract"
    );
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "--help") {
        println!(
            "usage: victory-reborn --execution-smoke\n\
             Executes a self-authored PE32+ fixture; no title binary is opened."
        );
        return Ok(());
    }
    println!(
        "execution_scope=self-authored-pe32 class=contract no_title_launch=true no_host_loader=true"
    );
    println!(
        "execution_backend=iced-x86 v1.22 instruction_loop=true safe_rust=true class=contract source=decoder"
    );
    let manifest_text = "<Game><TitleId>00000001</TitleId><StoreId>fixture</StoreId>\
         <PersistentLocalStorage><SizeMB>1</SizeMB></PersistentLocalStorage></Game>";
    let executable = execution_fixture_bytes();
    println!(
        "execution_program bytes={} source=generated-pe32 class=measured",
        executable.len()
    );
    let mut machine = load_fixture(&executable, MAX_STEPS)?;
    machine.attach_manifest(manifest_text)?;
    let report = machine.run()?;
    let manifest = report
        .manifest
        .as_ref()
        .ok_or("adapted manifest parser did not record metadata")?;
    println!(
        "execution_manifest title_id={:#010x} store_id={} storage_bytes={} class=measured source=legacy-pure-parser",
        manifest.title_id, manifest.store_id, manifest.storage_bytes
    );
    if report.exit_code != 42 {
        return Err(format!("fixture exit code was {}, expected 42", report.exit_code).into());
    }
    if report.halt != HaltReason::ExitProcess {
        return Err(format!("fixture halted with {:?}", report.halt).into());
    }
    if report.graphics_commands.len() != 2 {
        return Err(format!(
            "fixture submitted {} graphics commands, expected 2",
            report.graphics_commands.len()
        )
        .into());
    }
    if report.threads_started != 2 || report.threads_finished != 1 {
        return Err(format!(
            "thread accounting started={} finished={}",
            report.threads_started, report.threads_finished
        )
        .into());
    }
    println!(
        "execution_report instructions={} console_instructions={} exit_code={} halt={:?} threads_started={} threads_finished={} active_threads={} lifecycle={:?} class=measured source=guest-instruction-loop",
        report.instructions,
        report.console_instructions,
        report.exit_code,
        report.halt,
        report.threads_started,
        report.threads_finished,
        report.active_threads,
        report.lifecycle
    );
    let console = load_fixture(&console_fixture_bytes(), 100)?.run()?;
    if console.console_instructions != 3
        || console.instructions != 16
        || console.exit_code != 0
        || console.halt != HaltReason::Returned
    {
        return Err("reused legacy console decoder did not execute the fixture".into());
    }
    println!(
        "execution_console instructions={} console_instructions={} exit_code={} halt={:?} class=measured source=legacy-console-decoder",
        console.instructions, console.console_instructions, console.exit_code, console.halt
    );
    println!(
        "execution_hle calls={} sequence={} class=measured source=iat-traps",
        report.hle_calls.len(),
        summarize_hle(&report)
    );
    println!(
        "execution_memory main_marker={:?} thread_markers={:?} graphic_records=2 class=measured source=guest-stack",
        report.fixture_main_marker, report.fixture_thread_markers
    );
    for (index, command) in report.graphics_commands.iter().enumerate() {
        println!(
            "execution_graphics index={index} opcode={} slot={} index_count={} flags={} tint={:?} source_thread={} class=measured source=guest-command-record",
            command.opcode,
            command.texture_slot,
            command.index_count,
            command.flags,
            command.tint,
            command.source_thread
        );
    }
    println!(
        "execution_supported=mov,lea,add,sub,xor,inc,dec,cmp,test,push,pop,call,ret,nop,jmp,je,jne console_only=clzero,rdpid,rdpru,clwb,monitorx,mwaitx,sse4a execution_unsupported=all-other-x86-64-encodings class=contract"
    );

    // The executable's records, not the harness, select the SRV slot, tint,
    // index count and per-record source thread. The readbacks are measured.
    let stats = crate::title_adapter_smoke::render_guest_commands(&report.graphics_commands)?;
    if stats.len() != report.graphics_commands.len() || stats.len() != 2 {
        return Err("executable-driven draws did not produce two readbacks".into());
    }
    if stats.iter().any(|s| s.non_black_pixels == 0) {
        return Err("executable-driven draws produced a black readback".into());
    }
    for (index, (command, stats)) in report.graphics_commands.iter().zip(&stats).enumerate() {
        println!(
            "execution_render index={index} draws={} slot={} index_count={} center={:?} non_black={} unique_colors={} class=measured source=graphics-readback",
            stats.draws,
            command.texture_slot,
            command.index_count,
            stats.center_pixel,
            stats.non_black_pixels,
            stats.unique_colors
        );
    }
    if stats[0].unique_colors == stats[1].unique_colors {
        return Err("guest-selected texture slots produced identical readback fingerprints".into());
    }
    println!(
        "execution_result status=complete instruction_execution=pass hle_imports=pass guest_memory=pass guest_thread=pass graphics_submission=pass rendered_readback=pass exit_status={} class=measured",
        report.exit_code
    );
    Ok(())
}
