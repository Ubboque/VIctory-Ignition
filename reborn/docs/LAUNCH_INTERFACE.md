# Reborn standalone application launch interface

## CP42 current status

The same verified launch interface now connects an execution-host callback to
one persistent Reborn renderer. Explicit `reborn.dll!SubmitFrame` v1 calls
carry guest resources and frame boundaries; native Xbox D3D12.X translation
remains unsupported. Guest main-image PROCESS_ATTACH callbacks execute before
entry; static TLS and companion DLL lifecycle remain unfinished.

The supplied application's read-only review is **12 implemented / 575
unsupported imports across 68 modules**. It was not executed and has produced
no game frame or menu. See [CP42 compatibility and exact blockers](CP42_BOOT_COMPATIBILITY.md)
and the complete [import ledger](CP42_IMPORTS.csv). Baseline details below
describe **CP41 historically** and are superseded by that report where noted.

CP42 has 259 default passing tests and three opt-in regressions, all separately
passed. Legacy fixture-only graphics records now produce a missing-binding
diagnostic through the standalone live host; they are not counted as successful
rendering. The separate CP40 fixture entry remains available unchanged in scope.

## What the legacy host does

The original `victory.exe` is a console host, not the game renderer. Its
`play`/`run` workflow:

1. discovers `game_scarlett_master.exe` beside the program (or takes an
   explicit path);
2. prepares and maps the PE, identifies a known build by hash, loads the
   title's companion DLLs, and binds `dll!symbol` imports through the host/HLE
   resolvers, with a trap policy for missing imports;
3. creates the title's storage/temp mappings and console profile;
4. spawns the main image and runs its host-native entry point;
5. reports missing title DLLs and crashes explicitly.

The important interface shape is: **validate -> prepare/load -> bind imports ->
initialise runtime services -> execute the application main thread -> report
missing dependencies**. The legacy implementation also performs host-native
patching and title-DLL loading that Reborn does not copy.

## Reborn equivalent

Reborn already has a standalone release binary:

```powershell
cargo build --locked --release -p victory-reborn
# target\release\victory-reborn.exe
```

The launch interface is:

```powershell
victory-reborn.exe --launch <application.exe> `
  --authorised-sha256 <64-character-hex-digest> [--review-only] [--no-present]
```

or the legacy-shaped forms:

```powershell
victory-reborn.exe play <application.exe> --authorised-sha256 <digest>
victory-reborn.exe run <application.exe> --authorised-sha256 <digest>
```

Bare `victory-reborn.exe` is the legacy-shaped play entry: it looks for
`game_scarlett_master.exe` beside the launcher, then in the current directory,
and reports the same missing-path blocker when neither exists. `--help` prints
the launch interface. The legacy `--console <profile>` and `--execute` switches
are accepted and reported as compatibility switches; console emulation is still
unavailable and `--execute` never bypasses the digest gate.

`--game-dir <dir>` resolves `<dir>\game_scarlett_master.exe`; the launcher also
accepts `VICTORY_TITLE_EXE`, and `VICTORY_GAME_DIR` with
`game_scarlett_master.exe`. None of these paths activates an unauthorised image.

### Authorisation gate

`--authorised-sha256` is an operator attestation for the exact bytes. The
launcher computes SHA-256 itself and refuses a mismatch or malformed digest.
This is **not** a signature and does not establish a licence. It also never
falls back to the generated integration fixture when a path is supplied.

`--review-only` performs the read, digest check (if supplied), PE parse and
import classification without mapping or executing anything. It does not
require the digest, but it still never executes the image.

### What the launch path actually does

1. reads a bounded image (512 MiB limit), verifies the operator digest;
2. runs Reborn's read-only PE/import review and prints every import as
   `cp41_import ... supported=true|false`; `supported` means both catalogued and
   implemented by the execution host, so `Sleep` and `XGameRuntimeInitialize`
   are correctly reported unsupported even though they have symbolic IDs;
   it also reports each unresolved module as a `cp41_dependency` file probe
   (`present=true|false`) with `companion_loader=unavailable`; Windows/host
   modules are classified `origin=host` and are not presented as missing title
   companions. The probe does not load a DLL or treat its presence as support;
3. refuses execution if any import is not in Reborn's symbolic HLE catalog,
   printing each missing `dll!symbol`;
4. maps the image through Reborn's loader and initialises the runtime;
5. creates one persistent D3D12 device, queue, swapchain, renderer, transfer
   queue, `UnifiedRegistry`, null audio sink and synthetic controller;
6. executes the application entry through the cached CPU backend;
7. reports HLE calls, threads, instructions, graphics-command count and the
   live registry count, and stops explicitly at `completed_no_frame` when the
   title graphics/asset path is not available.

The image is opened and read through one bounded file handle, so a file that
grows after the size check cannot exceed the 512 MiB launch limit. No generated
fixture is substituted. No DRM, platform security, licensing
check or executable verification is bypassed. No host code pointer is placed
in guest memory.

## Current limits and exact blockers

A real title still cannot reach a rendered frame through this path:

- Reborn's loader is a single mapped PE image; the legacy title companion-DLL
  loader (`LoadLibrary`, DllMain, delay/late DLLs) is not imported.
- The HLE catalog covers the fixture-facing runtime services. A title's
  `d3d12_xs.dll`, `xgameruntime.dll` surface, CRT imports and title DLL imports
  are reported as unsupported, not silently stubbed.
- Xbox D3D12.X command capture/translation, title PSO/root-signature
  translation and title asset binding are not implemented.
- AVX/VEX/YMM, SSE4 and several general instruction families remain
  unsupported; a guest hitting one receives a precise
  `unsupported instruction <mnemonic> at <address>` error.
- Guest TLS callbacks are parsed/validated but not executed; the runtime
  reports zero callbacks executed rather than claiming them.
- Events, mutexes, semaphores, preemptive scheduling and title file storage are
  not implemented.

Those are the reasons the launcher reports `frame_presented=false` instead of
treating a blank or synthetic scene as a title frame.

## Source-level review example

```powershell
$hash = (Get-FileHash .\target\debug\victory-reborn.exe -Algorithm SHA256).Hash
.\target\debug\victory-reborn.exe --launch .\target\debug\victory-reborn.exe `
  --authorised-sha256 $hash --review-only
```

This prints the PE review and the exact unsupported imports for the selected
image. It is a dependency review, not evidence that the image is a game or that
it booted.

The workspace also has one ignored end-to-end check that writes the generated
compatible integration PE to a temporary file, passes it through the same
launch API with a matching digest, and verifies that the persistent session,
runtime and CPU path execute before the explicit no-frame result:

```powershell
cargo test -p victory-reborn launches_a_compatible_fixture `
  -- --ignored --nocapture
```

That check is a fixture-path regression test. It does not turn a fixture into a
game or prove title graphics translation.

## Diagnostics

The launch path prints:

- `cp41_milestone level=0` — read/digest/PE validation;
- `cp41_import` and `cp41_import_summary` — each import and its support state;
- `cp41_milestone level=1` — mapped image;
- `cp41_milestone level=3` — runtime initialised;
- `cp41_session` — persistent renderer/registry session construction;
- `cp41_milestone level=2` — entry execution result;
- `cp41_milestone level=4` — guest graphics commands received;
- `cp41_launch_result` — completed, blocked or failed, with the precise reason.
  Fatal errors that occur before a result is established use
  `cp41_launch_failure` on stderr, so there is only one result record per run.

Level 5 is never printed without an actual renderer frame from the launched
application. The generated fixture path remains available only through
`--integrated-boot` and is explicitly labelled `fixture_boot=true
game_boot=false`.

## Current checks

The CP41 workspace suite passes **244 tests with 2 ignored** (one ignored D3D12
probe and the ignored generated-fixture launch regression), and strict Clippy
passes with `-D warnings`. The ignored launch check now asserts
`LaunchOutcome::CompletedNoFrame { session_created: true, graphics_commands: 2 }`
rather than only asserting that `run` returned `Ok`.
