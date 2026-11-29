# 🔥 Victory-Ignition

**Less stuttering. Smarter streaming. Better performance.**

Victory-Ignition is an experimental, performance-focused fork of Victory-NVIDIA, designed to improve resource management, rendering efficiency and frame pacing on consumer-grade hardware.

The project focuses on making the compatibility layer more efficient, particularly for systems with limited RAM and mid-range NVIDIA GPUs.

## 🚀 Key Features

- **Predictive Resource Streaming** — Uses position, direction and velocity to anticipate upcoming zones and prepare resources in the background.
- **Dynamic Resource Unloading** — Reclaims resources from inactive areas when safe.
- **Memory Optimisation** — Reduces unnecessary allocations, resource retention and memory pressure.
- **Improved Loading System** — Prepares rendering resources during loading transitions.
- **Asynchronous GPU Resource Management** — Reduces unnecessary blocking operations.
- **Reduced CPU Lock Contention** — Improves parallel resource processing.
- **Native GameInput Keyboard/Mouse** — Raw Input mouse movement and wheel axes, persistent mouse device and printable keyboard characters. Implemented in source; pending the next candidate exe.
- **GPU-Accelerated Texture Detiling** — Offloads supported texture conversion workloads to the GPU.
- **Shader and Pipeline Optimisation** — Improves compilation scheduling and cache utilisation.
- **Detailed Performance Telemetry** — Helps identify CPU, GPU, memory and synchronisation bottlenecks.

## 🧰 Build from source

Build the launcher before you touch the game dump. No game files are required to compile. Full step-by-step instructions are in [BUILD.md](BUILD.md).

Prerequisites: Windows x64, Git, Rustup, and Visual Studio Build Tools with **Desktop development with C++**, MSVC v143 and the Windows 11 SDK. The repo pins Rust `1.98.1` in `rust-toolchain.toml`.

```powershell
git clone https://github.com/Ubboque/VIctory-Ignition.git
cd VIctory-Ignition
cargo build --locked --profile diag -p victory --features diagnostics
```

Output:

```powershell
.\target\diag\victory.exe
```

Verify the hash:

```powershell
Get-FileHash .\target\diag\victory.exe -Algorithm SHA256
```

Committed candidate hash:

```text
E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146
```

Tests:

```powershell
cargo test -p victory-gpu --lib --features diagnostics --quiet
cargo test -p victory --quiet
```

For a plain release build:

```powershell
cargo build --locked --release -p victory
```

Leave the untouched game dump and deployed rollback alone until you intentionally decide to test a candidate. See [BUILD.md](BUILD.md#6-before-you-touch-the-untouched-game-dump) for the safety steps.

## 🖥️ Primary Development Hardware

| Component | Specification |
|---|---|
| CPU | Intel Core i5-12400F |
| GPU | NVIDIA GeForce RTX 3060 12GB |
| RAM | 16GB DDR4 |
| OS | Windows |

Development prioritises accessible consumer hardware rather than relying exclusively on high-end systems. The listed rig is the primary measurement machine, not the only target: an AMD CPU validation track is planned, and no Ryzen/EPYC result is claimed until it is measured on that hardware.

## 📊 Performance Goals

- Consistent 15 native FPS as an initial milestone.
- Long-term target of 30 native FPS.
- Reduced streaming-related freezes.
- Improved 1% lows and P95 frame times.
- Lower RAM and VRAM usage.
- Responsive menus and seamless transitions.
- Improved rendering accuracy.

These are development targets, not guaranteed performance figures.

## 🛠️ Development Status

**Early development — experimental.**

Ignition is actively being developed and is not currently considered a stable release.

Initial shader compilation may temporarily affect performance and rendering quality. Improvements have been observed in resource streaming and synchronisation overhead, but further validation is required.

## 📋 Roadmap

### In source, pending next candidate exe

These are implemented after the currently uploaded `artifacts/victory.exe`; they are not in that exe's hash yet.

- [x] Native GameInput mouse using Raw Input, with vertical/horizontal wheel axes and a persistent idle device
- [x] Native GameInput keyboard with scan codes, virtual keys and printable characters
- [x] Focus/menu-safe mouse deltas and `VICTORY_NATIVE_MOUSE=0` legacy fallback

### Tooling/docs applied locally

These do not change the uploaded `artifacts/victory.exe`. They make future A/B runs and reports reproducible.

- [x] **D3D12 delay-load** — `d3d12.dll` now loads after `main` sets the SDK version, so the exe picks up the Agility SDK folder instead of the old 1.614 default. Expected in-game effect: fewer Windows 10/SM 6.6 startup failures and black starts; no FPS claim.
- [x] **Build identity in F3** — the panel names the exact commit/tag/build, so screenshots and crash reports can be matched to one exe. Expected in-game effect: none; faster diagnosis.
- [x] **NVIDIA DLL signature check** — `get-nvidia-sdks.ps1` verifies Authenticode and rejects unsigned/tampered DLLs. Expected in-game effect: no visual/FPS change; fewer crashes from bad SDK downloads.
- [x] **Fault-book parser tests** — fixes frame-count and hot-block maths for memory-fault logs. Expected in-game effect: none; more accurate stall attribution.
- [x] **Low-spec audit script** — records CPU, GPU, RAM, pagefile, commit and paging samples. Expected in-game effect: none; reproducible OOM/VRAM evidence.
- [x] **Issue/PR templates and memory investigation standard** — require logs, build hash, settings and evidence/confidence levels. Expected in-game effect: none; reports become actionable.

### Included in this candidate build

These changes are present in the source and in `artifacts/victory.exe`. They are implemented features, not a claim that the final stability or memory gates have passed.

- [x] Predictive zone-based streaming
- [x] Asynchronous resource residency
- [x] GPU texture detiling
- [x] Initial loading-readiness system
- [x] Shader/pipeline readiness marker keyed to exe path, adapter, pipeline choices and `--set` extras
- [x] No-argument `victory play` path and double-click console launcher
- [x] Four-way graphics modes through `GRAPHICS_MODE`, `M` cycle, `T` AutoTune and `R` safe `Performance` restore
- [x] Safe `Dog Shit` opt-in mode using supported rendering settings only
- [x] Pooled host copies and mapped BAR windows from reusable 64 MiB heaps, with committed-resource fallback
- [x] Shared backing blocks for exact title resource views
- [x] Progressive mip residency and compact-mip eviction
- [x] D3D12 residency priority classification: `Critical`, `Active` and `Transient`
- [x] DXGI budget-change watcher feeding only the bounded reclaimer
- [x] Committed-memory audit ledger, duplicate-backing audit, VA cross-check and demand-risk counters
- [x] Card-copy hash-buffer accounting fix
- [x] Readback destination generation tickets for stale-buffer protection
- [x] Descriptor barrier lifetime fixes and hardened slot reset
- [x] Card-copy GPU wait moved outside the `CARD_WORK` lock
- [x] Memory A/B scripts and audit parser

### Implemented fixes still requiring measured validation

- [ ] Confirm no new stutters from the new residency-priority and budget paths
- [ ] Confirm no freeze/regression from pooled host copies, BAR windows and shared exact-view backing
- [ ] Confirm descriptor/readback lifetime fixes under dense-city gameplay
- [ ] Confirm `card_back()` lock release improves contention without breaking fences or lifetimes
- [ ] Prove committed RAM, shared GPU memory, CPU submission, GPU idle and frame-time gates

### Upcoming fixes (planned, not yet applied)

These are candidates from our stall traces and the external-repo audit. They are **not shipped** and are **not claimed as measured savings**. Each needs a preserved baseline, then a controlled A/B against the same scene and settings.

| Fix | What it fixes | Expected in-game improvement |
|---|---|---|
| Bounded/incremental `buffer-view heap pass` | The measured 3,369 ms single-call freeze and 114 s total across 6,422 calls | Removes multi-second camera/gameplay hitches; target P99.9 ≤150 ms, then ≤50 ms |
| Incremental span joins and moving card-copy compare off the submit path | `WHY_READ` / `WHY_MOST` settle stalls from the baseline | Smoother input and steadier frame pacing, not a higher fake FPS |
| Strict fence-wait validation | Waits that ignore bad event registration, non-`WAIT_OBJECT_0` status and `u64::MAX` device loss | Prevents settling on unsent/lost fences and stale GPU results |
| Placed-view descriptor padding normalisation | Raw D3D12 padding creating millions of distinct view shapes; external report: ~3.3 GB and doubled frame time after long play | Prevents long-session descriptor growth and late black/missing textures |
| Ownerless descriptor-view cap | Unbounded ownerless placed views; external report: 4.2 M entries, ~16.7 GB after 70 min, halved frame rate | Keeps long dense-city sessions stable without discarding live views |
| Pooled, persistently mapped texture readback buffers | Per-list committed buffer creation plus repeated Map/Unmap | Fewer CPU stalls on texture readback and less commit churn |
| Upload-buffer block pooling | 300–441 upload buffers per 5 s of play and 355–693 ms of waits in the external trace | Fewer allocation/residency waits on the submitting thread |
| Fullest-first pool block selection | First-fit leaving GB-scale texture blocks mostly empty | More sparse blocks become reclaimable; lower committed RAM after churn |
| Separate small-texture placement pool | Mixed 4 KiB and 64 KiB placements in one block; external saw black walls from frame one | Prevents page-size mixing regressions while small placement stays enabled |
| Shared zero-source texture buffer | Allocating, zero-filling, resident-waiting and uploading per-texture zero buffers | Faster texture creation and less upload/committed pressure |
| Exact-view quarantine pool with GPU-retirement | Host-buffer reuse racing GPU work and exact-view churn | Fewer view-allocation stalls without stale-buffer corruption |
| Pool growth outside the pool lock | `CreateHeap`/`MakeResident`/map waits while holding the pool mutex | Reduces thread pileups near the VRAM budget |
| Fault-page recycling bundle | Early shader faults consuming the one-time page budget | Later shaders can still fault in; only port as the full bundle |
| Plane-change skip and partial-mip recheck | Repeated unchanged plane fills; stale bytes lingering up to 30 frames | Lower submit-thread cost and fewer stale streamed-texture patches, with video visual tests |
| AMD CPU validation track | CPU-specific SIMD/TSC/topology assumptions on Ryzen/EPYC | Fewer CPU-side stalls or CPU-specific crashes on AMD systems; no visual/FG shortcut |
| Native input gameplay smoke and optional F1 sensitivity/invert | Raw Input mouse/keyboard is in source but not yet in a pushed exe | Correct mouse look and printable keys without changing frame rate |

Explicitly **not** planned as shortcuts: bitmap descriptor slots, `VICTORY_PLACED_FOLD`, full remap sync, FG/present timing changes, shader recolouring, frame-cap changes, settings-only workarounds, or any artificial working-set trimming.

### AMD CPU support track

Current source inspection shows AMD-aware instruction decoding (`SSE4a`/`extrq`/`insertq` paths), AVX/AVX2 feature gates around SIMD copy paths, and CPUID/TSC helpers. The planned work is validation plus targeted fixes, not a blind Intel-specific rewrite:

- [ ] Run the same committed/pacing/freeze gates on AMD Ryzen and EPYC systems with `memory-investigation/` inventories.
- [ ] Verify AVX2-gated `shadow`, `safecopy`, `indirect` and write-site paths fall back cleanly on CPUs without the feature.
- [ ] Verify `RDTSC`/TSC calibration and CPUID topology on Zen generations, including SMT and multi-CCD scheduling.
- [ ] Check whether affinity/core-parking behaviour changes submit-thread wait attribution or frame pacing.
- [ ] Record per-CPU results separately; never compare raw memory numbers across machines without GPU/RAM/driver/settings context.

No AMD CPU result is claimed yet. AMD GPUs remain a separate compatibility track.

### Still open

- [ ] Further CPU submission optimisation
- [ ] Reduced GPU fence contention
- [ ] Seamless menu transitions
- [ ] Complete loading-readiness validation
- [ ] Improved water and reflection rendering
- [ ] Improved frame-generation stability
- [ ] Consistent 15 native FPS
- [ ] Consistent 30 native FPS
- [ ] Wider hardware compatibility testing, including AMD CPU validation
- [ ] First stable release

## ⚠️ Known Issues

- Performance varies significantly depending on scene complexity.
- Initial shader and pipeline compilation can cause temporary rendering issues.
- Some lighting, reflections and materials may render incorrectly.
- Demanding workloads can still cause frame-time spikes.
- Memory usage requires further optimisation.
- AMD CPUs have not yet been validated with the full stability/memory gate set.
- Frame-generation artefacts may occur.

## 💡 Project Philosophy

Ignition prioritises consistency over inflated FPS figures.

Higher average FPS means little if the experience is interrupted by frequent freezes, excessive memory usage or incomplete rendering.

The goal is to deliver a smoother, more efficient and more accessible compatibility layer through measurable engineering improvements.

## 🤝 Credits

Built upon the work of the original Victory and Victory-NVIDIA developers and contributors.

Ignition extends their work with additional performance, streaming and memory-management improvements.

## 📜 Licence and Disclaimer

Victory-Ignition is an independent experimental compatibility-layer project and is not affiliated with Microsoft, NVIDIA, Rockstar Games or Take-Two Interactive.

This project is intended to contain only authorised compatibility-layer source code. No proprietary game files, leaked SDKs or copyrighted assets are distributed.

All upstream licence requirements and copyright notices must be preserved.

---

**Victory-Ignition — Built for efficiency. Driven by performance.**

-- Dogjetski Video

https://www.youtube.com/watch?v=Wmue3W9r230
