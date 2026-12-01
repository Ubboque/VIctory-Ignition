//! Standalone application launch interface.
//!
//! This is the Reborn equivalent of the legacy host runner: validate and hash
//! an operator-authorised application image, load it through Reborn's PE
//! loader, initialise the runtime, execute it through the cached CPU backend,
//! and create one persistent renderer/registry/transfer session before guest
//! code runs.
//!
//! A supplied digest is an operator attestation that the exact image is
//! authorised. It is not a signature and does not establish a licence. The
//! launcher refuses any other bytes and never substitutes the generated
//! integration fixture for the requested application.

use crate::sha256;
use crate::scene::SHADER;
use std::collections::BTreeSet;
use std::error::Error;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;
use victory_reborn_d3d12::scene::SceneRenderer;
use victory_reborn_d3d12::transfer::TransferQueue;
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device,
};
use victory_reborn_loader::{
    CatalogResolver, GuestMachine, HleCatalog, LoadConfig, TitleRuntime, load, review_executable,
};
use victory_reborn_memory::UnifiedRegistry;
use victory_reborn_runtime::{
    AudioFormat, AudioFrame, AudioSink, ControllerSource, NullAudioSink, SyntheticController,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchOutcome {
    Help,
    ReviewOnly { unsupported_imports: usize },
    CompletedNoFrame {
        session_created: bool,
        graphics_commands: usize,
    },
}

const MAX_IMAGE_BYTES: usize = 512 << 20;
const DEFAULT_MAX_STEPS: u64 = 50_000_000;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

fn value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let index = args.iter().position(|arg| arg == name)?;
    args.get(index + 1).map(String::as_str)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn takes_value(name: &str) -> bool {
    matches!(
        name,
        "--launch"
            | "--title"
            | "--game-dir"
            | "--authorised-sha256"
            | "--max-steps"
            | "--width"
            | "--height"
            | "--console"
    )
}

const HELP: &str = "usage: victory-reborn [play|run] <application.exe> --authorised-sha256 <64-hex-digest> [options]\n\
\n\
Options:\n\
--launch <path>       application executable to validate and launch\n\
--title <path>        alias for --launch\n\
--game-dir <dir>      resolve <dir>/game_scarlett_master.exe\n\
--review-only         validate, hash and classify imports without mapping or executing\n\
--max-steps N         guest instruction limit (default 50000000)\n\
--width N             persistent session width (default 1280)\n\
--height N            persistent session height (default 720)\n\
--no-present          create the persistent session without presenting\n\
--console NAME        accepted from the legacy host workflow; console emulation is unavailable\n\
--execute             accepted from the legacy host workflow; it does not bypass the digest gate\n\
\n\
The digest is an operator attestation for the exact bytes. It is not a\n\
signature and does not establish a licence. No generated fixture is\n\
substituted for the requested executable.";

pub fn print_help() {
    println!("{HELP}");
}

/// One dispatch contract for both the CLI entry point and direct launch calls.
/// This keeps launch options from being silently handled by the foundation demo.
pub fn is_launch_invocation(args: &[String]) -> bool {
    args.is_empty()
        || args.first().is_some_and(|arg| arg == "play" || arg == "run")
        || args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "--launch"
                    | "--title"
                    | "--game-dir"
                    | "--authorised-sha256"
                    | "--max-steps"
                    | "--width"
                    | "--height"
                    | "--review-only"
                    | "--no-present"
                    | "--console"
                    | "--execute"
            )
        })
}

fn check_options(args: &[String]) -> Result<()> {
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if takes_value(arg) {
            let Some(option_value) = args.get(index + 1) else {
                return fail(format!("{arg} requires a value"));
            };
            if option_value.starts_with("--") {
                return fail(format!("{arg} requires a value"));
            }
            index += 2;
            continue;
        }
        match arg.as_str() {
            "play" | "run" | "--review-only" | "--no-present" | "--execute" | "--help"
            | "-h" => index += 1,
            _ if arg.starts_with('-') => return fail(format!("unrecognised option {arg}")),
            _ => index += 1,
        }
    }
    Ok(())
}

fn positional_path(args: &[String]) -> Option<&str> {
    if args.first().is_none_or(|arg| arg != "play" && arg != "run") {
        return None;
    }
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if takes_value(arg) {
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        return Some(arg);
    }
    None
}

fn number(args: &[String], name: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let Some(raw) = value(args, name) else {
        return Ok(default);
    };
    let parsed = raw
        .parse::<u64>()
        .map_err(|_| format!("{name} requires an integer"))?;
    if !(min..=max).contains(&parsed) {
        return fail(format!("{name} must be in {min}..={max}"));
    }
    Ok(parsed)
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest_matches(expected: &str, actual: &str) -> bool {
    expected.eq_ignore_ascii_case(actual)
}

fn launch_path(args: &[String]) -> Option<PathBuf> {
    if let Some(path) = value(args, "--launch").or_else(|| value(args, "--title")) {
        return Some(PathBuf::from(path));
    }
    if let Some(directory) = value(args, "--game-dir") {
        return Some(Path::new(directory).join("game_scarlett_master.exe"));
    }
    if let Some(path) = positional_path(args) {
        return Some(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("VICTORY_TITLE_EXE") {
        return Some(PathBuf::from(path));
    }
    if let Ok(directory) = std::env::var("VICTORY_GAME_DIR") {
        return Some(Path::new(&directory).join("game_scarlett_master.exe"));
    }
    let beside_launcher = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .map(|parent| parent.join("game_scarlett_master.exe"))
    });
    if beside_launcher
        .as_ref()
        .is_some_and(|candidate| candidate.is_file())
    {
        return beside_launcher;
    }
    let local = Path::new("game_scarlett_master.exe");
    local.is_file().then(|| local.to_path_buf())
}

fn read_image(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return fail(format!("{} is not a regular file", path.display()));
    }
    if metadata.len() > MAX_IMAGE_BYTES as u64 {
        return fail(format!(
            "{} is {} bytes, above the {}-byte launch limit",
            path.display(),
            metadata.len(),
            MAX_IMAGE_BYTES
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return fail(format!(
            "{} grew above the {}-byte launch limit while it was read",
            path.display(),
            MAX_IMAGE_BYTES
        ));
    }
    Ok(bytes)
}

fn is_host_module(dll: &str) -> bool {
    let name = dll.to_ascii_lowercase();
    name.starts_with("api-ms-win-")
        || name.starts_with("ext-ms-")
        || matches!(
            name.as_str(),
            "kernel32.dll"
                | "kernelbase.dll"
                | "ntdll.dll"
                | "ucrtbase.dll"
                | "vcruntime140.dll"
                | "vcruntime140_1.dll"
                | "msvcp140.dll"
                | "msvcrt.dll"
                | "xgameruntime.dll"
                | "d3d12.dll"
                | "dxgi.dll"
                | "user32.dll"
                | "gdi32.dll"
                | "advapi32.dll"
                | "shell32.dll"
                | "ole32.dll"
                | "ws2_32.dll"
        )
}

fn report_companion_dependencies(path: &Path, review: &victory_reborn_loader::ExecutableReview) {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let modules: BTreeSet<&str> = review
        .unsupported_imports()
        .map(|entry| entry.dll.as_str())
        .collect();
    for module in modules {
        if is_host_module(module) {
            println!(
                "cp41_dependency dll={module} origin=host companion_loader=not-required class=unavailable"
            );
            continue;
        }
        let candidate = directory.join(module);
        println!(
            "cp41_dependency dll={module} origin=title file={} present={} companion_loader=unavailable class=unavailable",
            candidate.display(),
            candidate.is_file()
        );
    }
}

pub fn run(args: &[String]) -> Result<LaunchOutcome> {
    if flag(args, "--help") || flag(args, "-h") {
        print_help();
        return Ok(LaunchOutcome::Help);
    }
    check_options(args)?;

    if let Some(console) = value(args, "--console") {
        println!("cp41_legacy_console={console} emulation=unavailable class=unavailable");
    }
    if flag(args, "--execute") {
        println!("cp41_legacy_execute=accepted digest_gate_still_required=true class=contract");
    }

    let path = launch_path(args);
    let Some(path) = path else {
        println!("cp41_launch_scope=standalone-application class=contract");
        println!("cp41_launch_blocker=no_authorised_application_binary_supplied class=unavailable");
        println!("cp41_launch_result=blocked level=0 reason=no_path no_fixture_substitution=true");
        return fail(
            "no application binary supplied; pass --launch <path> and the operator-authorised SHA-256",
        );
    };
    let review_only = flag(args, "--review-only");
    let max_steps = number(args, "--max-steps", DEFAULT_MAX_STEPS, 1, 1_000_000_000)?;
    let width = number(args, "--width", 1280, 640, 3840)? as u32;
    let height = number(args, "--height", 720, 360, 2160)? as u32;
    let no_present = flag(args, "--no-present");

    println!("cp41_launch_scope=standalone-application class=contract");
    println!("cp41_launch_path={} class=contract", path.display());
    println!(
        "cp41_launch_claim=no-fixture-substitution no-drm-bypass no-host-code-pointer class=contract"
    );

    let started = Instant::now();
    let bytes = read_image(&path)?;
    let actual_digest = sha256::digest_hex(&bytes);
    println!(
        "cp41_milestone level=0 status=executable_read bytes={} sha256={} elapsed_ms={:.3} class=measured source=sha256",
        bytes.len(),
        actual_digest,
        started.elapsed().as_secs_f64() * 1000.0
    );

    let expected = value(args, "--authorised-sha256")
        .map(str::to_owned)
        .or_else(|| std::env::var("VICTORY_AUTHORISED_SHA256").ok());
    let expected = expected.as_deref();
    if let Some(expected) = expected {
        if !valid_digest(expected) {
            return fail("--authorised-sha256 must be exactly 64 hexadecimal characters");
        }
        if !digest_matches(expected, &actual_digest) {
            return fail(format!(
                "authorised digest mismatch: expected {expected}, image is {actual_digest}"
            ));
        }
        println!("cp41_authorisation=operator-attested-sha256-match class=contract");
    } else {
        println!(
            "cp41_authorisation=missing class=unavailable; review is allowed, execution is not"
        );
    }

    let catalog = HleCatalog::standard();
    let review = match review_executable(&bytes, &catalog) {
        Ok(review) => review,
        Err(error) => {
            println!("cp41_milestone level=0 status=executable_rejected error={error}");
            return Err(error.into());
        }
    };
    println!(
        "cp41_milestone level=1 status=pe_validated machine={:#x} image_base={:#x} entry_rva={:#x} image_bytes={} tls_callbacks={} class=measured source=reborn-loader",
        review.machine,
        review.image_base,
        review.entry_rva,
        review.size_of_image,
        review.tls_callbacks
    );
    for import in &review.imports {
        println!(
            "cp41_import dll={} symbol={} delay={} supported={} class=contract",
            import.dll, import.symbol, import.delay, import.supported
        );
    }
    let supported = review.supported_imports().count();
    let unsupported: Vec<_> = review.unsupported_imports().collect();
    println!(
        "cp41_import_summary supported={} unsupported={} class=measured",
        supported,
        unsupported.len()
    );
    report_companion_dependencies(&path, &review);
    if review_only {
        println!(
            "cp41_launch_result=review_only level=1 unsupported={} execution=false",
            unsupported.len()
        );
        return Ok(LaunchOutcome::ReviewOnly {
            unsupported_imports: unsupported.len(),
        });
    }
    if expected.is_none() {
        println!(
            "cp41_launch_result=blocked level=1 reason=missing_authorisation_digest execution=false"
        );
        return fail(
            "execution requires --authorised-sha256 for the exact image; review-only is available",
        );
    }
    if !unsupported.is_empty() {
        for import in &unsupported {
            println!(
                "cp41_missing_dependency dll={} symbol={} delay={} class=unavailable",
                import.dll, import.symbol, import.delay
            );
        }
        println!(
            "cp41_launch_result=blocked level=1 reason=unsupported_imports count={}",
            unsupported.len()
        );
        return fail(format!(
            "{} imported functions are not provided by Reborn's symbolic runtime",
            unsupported.len()
        ));
    }

    let resolver = CatalogResolver::new(&catalog);
    let config = LoadConfig {
        max_image_bytes: MAX_IMAGE_BYTES as u64,
        max_guest_bytes: 2 << 30,
        stack_bytes: 8 << 20,
        ..LoadConfig::default()
    };
    let image = match load(&bytes, &config, &resolver) {
        Ok(image) => image,
        Err(error) => {
            println!("cp41_milestone level=1 status=guest_image_rejected error={error}");
            return Err(error.into());
        }
    };
    println!(
        "cp41_milestone level=1 status=guest_image_loaded image_base={:#x} entry={:#x} mapped_bytes={} imports={} tls_callbacks={} class=measured source=reborn-loader",
        image.image_base,
        image.entry_va,
        image.mapped_bytes,
        image.import_count(),
        image.tls_callbacks.len()
    );

    // Runtime initialisation happens before the entry point. The generated
    // fixture path uses the same loader/runtime/CPU objects.
    let mut runtime = TitleRuntime::new(image, 8).map_err(|error| error.to_string())?;
    runtime.initialize().map_err(|error| error.to_string())?;
    runtime.mark_ready().map_err(|error| error.to_string())?;
    println!(
        "cp41_milestone level=3 status=runtime_initialized lifecycle={:?} tls_callbacks_executed={} class=measured source=reborn-runtime",
        runtime.lifecycle, runtime.tls_callbacks_run
    );

    // One persistent session. It is created before guest code runs and is not
    // recreated per draw. No generated fixture is loaded in this path.
    let device = detect_device()?;
    for line in device.info.report_lines() {
        println!("cp41_device {line}");
    }
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, SHADER, 2)?;
    renderer.set_present_enabled(!no_present);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let mut audio = NullAudioSink::new();
    audio.submit(&AudioFrame {
        format: AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        },
        samples: vec![0; 480],
    })?;
    let mut controller = SyntheticController::default();
    let control = controller.poll(0)?;
    println!(
        "cp41_session status=created devices=1 graphics_queues=1 swapchains=1 renderers=1 shader=scene-probe title_shader_translation=unavailable registries=1 transfer_queues=1 command_buffers=persistent audio=null-sink controller=synthetic buttons={} class=measured source=session-construction",
        control.buttons
    );

    let mut machine = GuestMachine::new(runtime, max_steps).map_err(|error| error.to_string())?;
    machine.enable_block_backend();
    let guest_started = Instant::now();
    let report = match machine.run() {
        Ok(report) => report,
        Err(error) => {
            return Err(error.into());
        }
    };
    let guest_seconds = guest_started.elapsed().as_secs_f64();
    println!(
        "cp41_milestone level=2 status=entry_executed instructions={} halt={:?} exit_code={} block_backend={} cache_hits={} cache_misses={} guest_ms={:.3} class=measured source=guest-cpu",
        report.instructions,
        report.halt,
        report.exit_code,
        report.block_backend,
        report.block_cache_hits,
        report.block_cache_misses,
        guest_seconds * 1000.0
    );
    println!(
        "cp41_runtime hle_calls={} threads_started={} threads_finished={} tls_callbacks_executed={} lifecycle={:?} class=measured source=reborn-runtime",
        report.hle_calls.len(),
        report.threads_started,
        report.threads_finished,
        report.tls_callbacks_run,
        report.lifecycle
    );
    if !report.graphics_commands.is_empty() {
        println!(
            "cp41_milestone level=4 status=application_graphics_commands_received count={} source_threads={:?} class=measured source=guest-command-stream",
            report.graphics_commands.len(),
            report
                .graphics_commands
                .iter()
                .map(|command| command.source_thread)
                .collect::<Vec<_>>()
        );
        println!(
            "cp41_renderer_commands=received translation=unsupported title_asset_binding=unavailable; no synthetic frame is presented"
        );
    } else {
        println!("cp41_renderer_commands=none class=measured");
    }
    let transfer_stats = transfers.stats();
    println!(
        "cp41_registry live_resources={} uploads_verified={} upload_backlog={} class=measured source=unified-registry",
        registry.live_count()?,
        transfer_stats.items_verified,
        transfer_stats.peak_queued_bytes
    );
    println!(
        "cp41_launch_result=completed_no_frame level=3 frame_presented=false reason=title_graphics_pipeline_and_asset_binding_not_implemented class=unavailable"
    );
    Ok(LaunchOutcome::CompletedNoFrame {
        session_created: true,
        graphics_commands: report.graphics_commands.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        LaunchOutcome, check_options, digest_matches, is_host_module, is_launch_invocation,
        launch_path, valid_digest,
    };

    #[test]
    fn only_a_full_hex_digest_is_accepted() {
        assert!(valid_digest(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        ));
        assert!(!valid_digest("e3b0"));
        assert!(!valid_digest(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85z"
        ));
        assert!(digest_matches(
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        ));
    }

    #[test]
    fn explicit_and_play_paths_are_resolved_without_environment_state() {
        let args = vec!["--launch".to_owned(), "title.exe".to_owned()];
        assert_eq!(
            launch_path(&args).unwrap(),
            std::path::PathBuf::from("title.exe")
        );
        let args = vec!["play".to_owned(), "title.exe".to_owned()];
        assert_eq!(
            launch_path(&args).unwrap(),
            std::path::PathBuf::from("title.exe")
        );
        let args = vec![
            "play".to_owned(),
            "--review-only".to_owned(),
            "title.exe".to_owned(),
        ];
        assert_eq!(
            launch_path(&args).unwrap(),
            std::path::PathBuf::from("title.exe")
        );
        let args = vec![
            "play".to_owned(),
            "--width".to_owned(),
            "1280".to_owned(),
            "title.exe".to_owned(),
        ];
        assert_eq!(
            launch_path(&args).unwrap(),
            std::path::PathBuf::from("title.exe")
        );
    }

    #[test]
    fn unknown_options_and_missing_values_are_rejected() {
        assert!(check_options(&["--launch".to_owned(), "title.exe".to_owned()]).is_ok());
        assert!(check_options(&["--unknown".to_owned()]).is_err());
        assert!(check_options(&["--width".to_owned()]).is_err());
        assert!(
            check_options(&[
                "--console".to_owned(),
                "series-s".to_owned(),
                "--execute".to_owned(),
            ])
            .is_ok()
        );
    }

    #[test]
    fn environment_and_authorisation_options_still_select_the_launcher() {
        assert!(is_launch_invocation(&[
            "--authorised-sha256".to_owned(),
            "00".repeat(32),
        ]));
        assert!(is_launch_invocation(&[
            "--max-steps".to_owned(),
            "100".to_owned(),
        ]));
        assert!(!is_launch_invocation(&["--unknown".to_owned()]));
    }

    #[test]
    fn system_modules_are_not_reported_as_missing_title_companions() {
        assert!(is_host_module("KERNEL32.dll"));
        assert!(is_host_module("api-ms-win-crt-runtime-l1-1-0.dll"));
        assert!(is_host_module("xgameruntime.dll"));
        assert!(!is_host_module("title_content.dll"));
    }

    #[test]
    #[ignore = "requires a D3D12 device and a desktop window; run manually"]
    fn launches_a_compatible_fixture_through_the_persistent_session() {
        let bytes = victory_reborn_loader::execution_fixture_bytes();
        let path = std::env::temp_dir().join("victory-reborn-launch-fixture.exe");
        std::fs::write(&path, &bytes).unwrap();
        let args = vec![
            "--launch".to_owned(),
            path.display().to_string(),
            "--authorised-sha256".to_owned(),
            crate::sha256::digest_hex(&bytes),
            "--max-steps".to_owned(),
            "1000000".to_owned(),
            "--no-present".to_owned(),
        ];
        let result = super::run(&args);
        let _ = std::fs::remove_file(path);
        assert_eq!(
            result.unwrap(),
            LaunchOutcome::CompletedNoFrame {
                session_created: true,
                graphics_commands: 2,
            }
        );
    }
}
