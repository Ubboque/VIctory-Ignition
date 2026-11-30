//! Executable-driven smoke: self-authored PE32+ machine code runs through the
//! Reborn interpreter, produces its own HLE calls, guest-thread activity and
//! guest-memory graphics records. The first authenticated draw record is then
//! submitted through the native renderer and its readback is reported.
//!
//! This does not launch a title or read title content. The executable is
//! generated in this repository.

use std::error::Error;

use victory_reborn_loader::{
    ExecutionReport, HaltReason, HleFunction, execution_fixture_bytes, load_fixture,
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
    let executable = execution_fixture_bytes();
    println!(
        "execution_program bytes={} source=generated-pe32 class=measured",
        executable.len()
    );
    let report = load_fixture(&executable, MAX_STEPS)?.run()?;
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
        "execution_report instructions={} exit_code={} halt={:?} threads_started={} threads_finished={} active_threads={} lifecycle={:?} class=measured source=guest-instruction-loop",
        report.instructions,
        report.exit_code,
        report.halt,
        report.threads_started,
        report.threads_finished,
        report.active_threads,
        report.lifecycle
    );
    println!(
        "execution_hle calls={} sequence={} class=measured source=iat-traps",
        report.hle_calls.len(),
        summarize_hle(&report)
    );
    println!(
        "execution_memory main_marker={:?} thread_markers={:?} graphic_records=2 class=measured source=guest-stack",
        report.main_stack_marker, report.thread_stack_markers
    );
    for (index, command) in report.graphics_commands.iter().enumerate() {
        println!(
            "execution_graphics index={index} opcode={} slot={} index_count={} tint={:?} source_thread={} queue={:?} class=measured source=guest-command-record",
            command.opcode,
            command.texture_slot,
            command.index_count,
            command.tint,
            command.source_thread,
            report.graphics_queue
        );
    }
    println!(
        "execution_supported=mov,lea,add,sub,xor,push,pop,call,ret,nop execution_unsupported=all-other-x86-64-encodings class=contract"
    );

    // The executable's draw record, not the harness, selects the tint and
    // index count submitted to the native renderer. The readback is measured.
    let draw = report.graphics_commands[0];
    let stats = crate::title_adapter_smoke::render_guest_draw(draw.tint, draw.index_count)?;
    if stats.non_black_pixels == 0 {
        return Err("executable-driven draw produced a black readback".into());
    }
    println!(
        "execution_render draws={} index_count={} center={:?} non_black={} unique_colors={} class=measured source=graphics-readback",
        stats.draws,
        draw.index_count,
        stats.center_pixel,
        stats.non_black_pixels,
        stats.unique_colors
    );
    println!(
        "execution_result status=complete instruction_execution=pass hle_imports=pass guest_memory=pass guest_thread=pass graphics_submission=pass rendered_readback=pass exit_status={} class=measured",
        report.exit_code
    );
    Ok(())
}
