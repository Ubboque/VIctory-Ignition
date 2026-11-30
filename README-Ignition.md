# Victory Ignition Reborn

**A continued rebuild of Victory-Ignition, focused on safe GPU resource management, smoother frame pacing and bounded memory use.**

Victory Ignition Reborn is an experimental Windows compatibility-layer project built on Victory and Victory-NVIDIA. Development targets consumer hardware, with particular attention to the Intel i5-12400F, NVIDIA RTX 3060 12 GB and 16 GB RAM development machine.

**Status: active development.** The Reborn name marks the next development phase of the existing Ignition source line. The launcher is still named `victory.exe`. Stable gameplay, Project 10GB memory targets and the native-FPS milestones remain unverified.

## Latest rebuild checkpoint

The first Reborn checkpoint hardens fence completion in the main GPU submission, late-submission, relay, copy-back and diagnostic replay paths:

- Event-registration errors propagate instead of allowing settlement to continue.
- Only a successful Windows event wait is accepted.
- A fence reporting device removal cannot be treated as completed work.
- The fence is checked again after wake-up, so a stale event cannot authorise resource reuse.
- Submission failures stop through the existing GPU failure reporter before results are merged or lists recycled.
- Eight regression tests cover completion, registration failure, wait failure, stale events, device removal and Windows wait statuses.

This is a source checkpoint. The previously uploaded executable does not contain these changes. Auxiliary GPU paths and measured gameplay validation remain open. See [checkpoint details and validation](docs/REBORN_CHECKPOINT.md).

## Build from source

No game files are needed to compile. Use Windows x64 with Git, Rustup and Visual Studio Build Tools with **Desktop development with C++**, MSVC v143 and the Windows 11 SDK. The repository pins Rust `1.98.1`.

```powershell
git clone https://github.com/Ubboque/VIctory-Ignition.git
cd VIctory-Ignition
cargo build --locked --profile diag -p victory --features diagnostics
```

Output: `target\diag\victory.exe`.

```powershell
Get-FileHash .\target\diag\victory.exe -Algorithm SHA256
```

For a release build without diagnostics:

```powershell
cargo build --locked --release -p victory
```

See [the complete build guide](BUILD.md) for prerequisites, output paths and candidate testing.

## Run the checks

```powershell
cargo test --locked -p victory-gpu --lib --features diagnostics --quiet -- --test-threads=1
cargo test --locked -p victory --quiet
```

The diagnostic timeline tests use process-wide instrumentation and real thread scheduling. This checkpoint records both the initial parallel-suite failure and the serial validation result in [the validation notes](docs/REBORN_CHECKPOINT.md). Tests do not establish gameplay performance or final memory gates.

## Run your own build

Use your own legally obtained title dump. When you choose to test a candidate, put the built `victory.exe` beside a test copy containing `game_scarlett_master.exe`, then run:

```powershell
.\victory.exe play
```

Double-clicking `victory.exe` opens the console launcher. Available commands:

```powershell
.\victory.exe --help
```

- **F1:** settings menu.
- **F3:** performance and memory panel.
- Settings, caches and logs live under `%LOCALAPPDATA%\victory`.
- Keep the existing deployed rollback executable available when testing a new candidate.

The first run may offer to download optional NVIDIA or AMD helper files from their vendors. Those files are separate from this project.

## Source features and candidate status

| Area | Current status |
|---|---|
| Predictive zone streaming and inactive-resource unloading | Implemented in the existing Ignition source; gameplay validation remains open |
| Asynchronous residency and budget-triggered reclamation | Implemented; dense-city stability and pressure tests pending |
| GPU texture detiling and shader/pipeline readiness | Implemented; supported workloads and visual regressions need validation |
| Host/BAR backing pools, shared exact views and progressive mip residency | Implemented in the earlier candidate; long-session correctness and memory gates pending |
| Readback generation tickets and descriptor lifetime fixes | Included in the earlier candidate; dense-city validation pending |
| Native GameInput keyboard and Raw Input mouse | In source after the earlier executable; gameplay smoke testing pending |
| Main submission, relay, copy-back and replay fence validation | Added in this Reborn source checkpoint; auxiliary paths remain open |
| Memory audit ledger, duplicate-backing audit and A/B tooling | Existing investigation tools; measurements require matching scenes, settings and hardware |

Implemented code is not a guarantee of measured savings. Features inherited from Ignition have not all been independently revalidated in this checkpoint.

## Executable identity

The historical diagnostic candidate at `artifacts/victory.exe` is from source commit `47275f5`:

```text
SHA-256 E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146
```

It predates the native-input source changes and the Reborn fence checkpoint. Building current `main` produces a newer source build; do not use the historical hash to identify that build. [BUILD_INFO.md](BUILD_INFO.md) keeps the source and uploaded executable status separate.

## Rebuild roadmap

| Next work | Intended outcome | Validation needed |
|---|---|---|
| Finish strict waits in auxiliary upload, residency, detile, indirect and texture paths | Prevent premature reuse or reads following failed GPU waits | Error-path tests and hardware smoke tests |
| Bound the buffer-view heap pass and incremental span joins | Reduce long submit-thread stalls | Preserved baseline and the same scene/settings for A/B |
| Normalise placed-view descriptor padding and bound ownerless views | Control descriptor growth without dropping live views | Long-session ownership and GPU-retirement evidence |
| Pool texture readback and upload blocks; share zero-source buffers | Reduce allocation and mapping churn | Allocation/lifetime accounting and corruption checks |
| Improve pool block selection, small-texture separation and growth locking | Reclaim sparse blocks and reduce lock contention | Committed-memory, residency and visual validation |
| Add exact-view quarantine with GPU retirement | Reuse backing only after GPU completion | Fence/lifetime stress tests |
| Validate fault-page recycling as a complete bundle | Keep later shaders able to fault in | Shader correctness and page-budget evidence |
| Skip unchanged plane fills and recheck partial mips | Reduce repeated work and stale streamed content | Video and streamed-texture visual tests |
| Validate native input and optional sensitivity/invert controls | Improve mouse-look and keyboard behaviour | Focus, menu, wheel and gameplay smoke tests |
| Validate AMD Ryzen/EPYC CPU paths | Check SIMD fallback, TSC/topology and scheduling assumptions | Per-machine inventories and equivalent scenarios |
| Complete loading, water/reflection and frame-generation validation | Improve visual correctness and transition stability | Repeatable rendering and gameplay evidence |

The earlier traces motivate these investigations; they are not current Reborn benchmark results. No settings-only workaround, artificial working-set trimming, shader recolouring or frame-cap change is presented as a rebuild fix.

## Performance targets

- Initial milestone: **15 native FPS**, then **30 native FPS**.
- Lower frame-time spikes and better tail latency.
- Lower committed RAM and shared GPU memory without losing live resources.
- Correct rendering, responsive input and stable long sessions.
- Project 10GB and stability gates supported by repeatable measurements.

These are targets. No new FPS, memory-saving or freeze-reduction claim is made by the fence checkpoint. Displayed/generated FPS must be reported separately from native FPS.

## Hardware and known limitations

The primary development target is Windows x64, Intel Core i5-12400F, NVIDIA RTX 3060 12 GB and 16 GB DDR4. This identifies the development rig, not a validated minimum-memory requirement.

- Performance and memory use vary by scene; dense-city gates remain open.
- Shader compilation and streaming may still cause hitches.
- Lighting, water, reflections and streamed textures may show visual faults.
- Frame-generation stability requires separate validation.
- AMD CPU validation is planned; no Ryzen or EPYC result is claimed here.
- Other GPU configurations require their own compatibility evidence.
- The diagnostic suite has ignored hardware-dependent tests; a passing source suite is not full hardware coverage.

## Report a problem

Include the exact source commit and executable SHA-256, Windows version, CPU, RAM, GPU/driver, settings and a repeatable scenario. Attach the play log from `%LOCALAPPDATA%\victory\logs` and the crash log, if present, from `%LOCALAPPDATA%\VIctory\data\7952987A\crashes.log`.

For memory findings, distinguish process commit/working set from dedicated/shared GPU memory, preserve raw evidence outside the repository and label measured values separately from estimates. Do not upload game files, large dumps, credentials or personal data.

## Credits and licence

Built upon Victory, Victory-NVIDIA and their contributors. Ignition continues their compatibility-layer work and preserves the upstream licence and copyright notices. The upstream project README is retained in [docs/VICTORY-NVIDIA-README.md](docs/VICTORY-NVIDIA-README.md).

Independent experimental project; not affiliated with Microsoft, NVIDIA, Rockstar Games or Take-Two Interactive. No proprietary game files or assets are distributed. See [LICENSE](LICENSE) and [the asset policy](docs/asset-policy.md).

Community video: [Dogjetski](https://www.youtube.com/watch?v=Wmue3W9r230).
