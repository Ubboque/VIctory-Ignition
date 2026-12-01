# CP43 — legacy-first hybrid baseline

Date: 1 December 2026. This is a local checkpoint. Nothing is pushed or
deployed, and no title is launched by this record.

## Decision

The Reborn-first integration plan is paused. The legacy implementation is the
**production candidate**; Reborn remains a separate architecture and test bed.
A Reborn improvement may be backported only after the legacy path has a measured
deficit and a single-owner adapter exists.

This follows from the actual compatibility surface, not from a preference for
native code:

- Legacy has a complete, shipped execution path: native application loading,
  companion modules, HLE runtime services, CPU/thread execution, storage,
  input/audio, D3D12.X translation, rendering and frame generation.
- Reborn is blocked before application entry: CP42 measured **575 unsupported
  imports across 68 modules**. It has no game frame, menu or interactive
  session.
- Reborn's performance evidence is synthetic or fixture-only. Legacy's published
  gameplay figures are real title runs, though not reproduced in this baseline.
- Reusing only pure helpers leaves the compatibility wall intact. A functioning
  baseline must own the complete execution lifecycle first.

The branch `reborn-hybrid` exists to test that controlled path. It is not a
claim that Reborn and legacy can run two renderers or two resource registries
at once. There is exactly one authoritative owner at any time. Its source tree
is unchanged from CP42; this checkpoint adds only the decision record and the
baseline capture tooling.

## Protected starting points

| Implementation | Ref | Commit |
|---|---|---|
| Legacy baseline | `master` | `64f35bdec7c21f9a7b0dc7762299fdf242bc1333` |
| Reborn baseline | `rebuild-from-scratch` | `a3dc43f7d15c9a5603854ce333b423512c40336f` |
| CP40 rollback | `cp40-checkpoint` | `23975242706f7f67aaf0d7d7548346c392d614ba` |
| CP41 rollback | `cp41-checkpoint` | `ec111b5244fc2f781d90dabd0a3d0ca64b306f45` |
| CP42 rollback | `cp42-checkpoint` | `a3dc43f7d15c9a5603854ce333b423512c40336f` |
| Hybrid branch start | `reborn-hybrid` | `a3dc43f7d15c9a5603854ce333b423512c40336f` |

Neither original implementation was overwritten. The legacy release executable
was rebuilt in `target/release`; no deployed executable was replaced.

## Baseline evidence actually observed

Machine: Windows 11 Home, Intel Core i5-12400F (6C/12T), 17,016,438,784 bytes
visible RAM, NVIDIA GeForce RTX 3060, driver 32.0.16.2101. Toolchain: Rust and
Cargo 1.98.1.

| Check | Result |
|---|---|
| `cargo test -p victory --quiet` | 31 passed, 0 failed |
| second application test binary | 2 passed, 0 failed |
| `cargo test -p victory-gpu --lib --features diagnostics --quiet` | 549 passed, 0 failed, 39 ignored |
| `cargo build --locked --release -p victory` | succeeded |
| `sha256sum target/release/victory.exe` | `0663f3c1ef6a21337c127f078a08237f4bd0dda169ef77cd03e12f4d3a63b30e` |
| `victory.exe --help` | lists `play`, `run`, `census`, `config` and the vendor-file commands |
| `victory.exe config` | no config file; `game_dir` not set |

This is a **build and component-test baseline**, not a title baseline. No
authorised executable path was supplied, no title was mapped or executed, and
no game frame, menu, input or audio path was observed. The release hash is a
local build of this branch, not the known-good deployed rollback binary.

The 16 GB / RTX 3060 target is the machine above, but legacy's README asks for
32 GB RAM and its published gameplay numbers came from a different machine.
The 16 GB stability and sub-10 GB committed-memory objectives remain
unverified.

## Subsystem ledger

Status means source/behaviour available in the implementation, not proof in a
title run during this checkpoint.

| Subsystem | Legacy | Reborn | Decision |
|---|---|---|---|
| Application loading | Native PE map, imports, TLS, delay imports | Checked single guest PE; no companion DLL lifecycle | Keep legacy |
| Module lifecycle | Companion/DLL mapping, exports, TLS/DllMain, unload | Missing | Keep legacy |
| Runtime services | Broad HLE, host pass-through, storage/input/audio/network/media | 12 of 587 imports classified executable | Keep legacy |
| CPU execution | Native x86-64 plus console fault patches | Bounded interpreter/block backend with partial ISA | Keep legacy |
| Threads | Native Windows threads and handles | Cooperative bounded scheduler; no full handle model | Keep legacy |
| Storage | Virtual drives over host folders | No title storage protocol | Keep legacy |
| Input/audio | XInput, winmm, audio capture/decoder paths | Probes/boundaries only | Keep legacy |
| D3D12.X / rendering | Full title GPU translation and rendering | Explicit Reborn ABI/fixture renderer only | Keep legacy |
| UnifiedRegistry | Legacy GPU resource/object tables already own resources | Reborn registry | **Do not link both**; legacy remains owner |
| Resource lifetime | Host pools, generations, fences, audits | Generation-checked registry | Port invariants only after measurement |
| Physical backing | Legacy heap/placed/committed allocation with audits | Reborn backing provider | No cross-link |
| Content deduplication | Texture sharing, descriptor/backing dedup paths | Immutable view reuse; not general GPU dedup | Legacy remains authority |
| Asynchronous GPU transfers | Copy queues, fences, staging | COPY queue with verified batches | No replacement without profile |
| Predictive streaming | Zones, texture-ahead, prefetch admission | Planner and prefetch policy | No replacement without profile |
| Adaptive memory budgets | `residency.rs`, pressure/hysteresis, pool/trim policy | Policy model and budget bounds | Reborn AutoTune may be a policy candidate only |
| Fence-safe reclamation | Legacy fence completion and pool reclamation | Registry retirement with fence proof | Port only if a measured legacy gap exists |
| Persistent rendering | Retail renderer | Persistent fixture renderer | Keep retail renderer |
| Frame pacing | Frame interval controls and present path | Synthetic frame loop | No replacement without profile |
| Performance telemetry | F1/F3 panel, memory audit, GPU stats | Synthetic native stats/gates | Keep legacy; add comparable baseline capture |
| AutoTune | Mode presets/menu | Pure four-mode policy | Candidate only; never control a GPU owner independently |

The pure components already shared or safely reusable are the PE reader,
`victory-shader` translation and `victory-formats` layouts. Reusing those does
not make Reborn an execution baseline.

## Legacy performance-regression review

These are audit targets, not claims that every issue is solved. Each has an
existing legacy implementation or instrumentation that must be measured before
being replaced:

| Risk | Where legacy addresses it | Baseline status |
|---|---|---|
| Excessive committed memory | `victory-gpu::residency`, pool/trim paths, memory audit | Unmeasured in this checkpoint |
| Duplicate resource backing | shadow duplicate audit, texture sharing/dedup paths | Code present; no title trace |
| Unbounded retention | bounded pools/caches and idle trimming | Code present; no long run |
| Excessive shared GPU memory | resource/video-memory accounting and budgets | Unmeasured |
| Synchronous residency | asynchronous copy/zone paths | Code present; no profile |
| Per-resource mapped-memory flushes | pooled staging and batched writes | Code present; no profile |
| Global lock contention | multiple subsystem locks; contention not instrumented as a gate | **Unverified** |
| Full-table texture sweeps | periodic host sweep with pressure policy | Code present; cost unmeasured |
| Pipeline compilation waits | cache, background compile and warm paths | Code present; cold-start unmeasured |
| Blocking uploads | copy queue/fence paths | Code present; no profile |
| Inefficient copyback | readback and fence accounting | Unmeasured |
| Thread oversubscription | worker limits and queue policy | Code present; no thread census |
| Frame-generation retention | frame-generation memory reserve paths | Code present; 16 GB run absent |
| Paging-related stalls | residency pressure, staging admission, host reclaim | Code present; no title trace |

No legacy performance code was changed merely to make a benchmark look better.

## Ownership and incompatibility constraints

- Legacy guest code receives native host addresses. Reborn guest memory is
  checked and symbolic. Host pointers must never cross into Reborn or vice
  versa.
- Legacy HLE and GPU objects are one ownership graph. Reborn's registry is a
  second ownership graph. Loading both in one process would create duplicate
  resource authority and is prohibited unless one is a read-only observer.
- Threading models differ: native host threads versus a cooperative guest
  scheduler. No shared locks or wait queues are safe without a typed adapter.
- Legacy allocations and GPU objects tie into D3D12.X translation and frame
  generation. A partial replacement can silently change resource lifetime,
  descriptor state and present ordering.
- Every candidate backport must keep the legacy backend as the sole owner and
  be default-off until measured.

## Licensing and reuse

The repository is GPL-3.0-or-later. `victory-formats` carries the MIT notice for
the addrlib-derived texture layout. The XMA decoder and shader translator carry
their documented upstream notices. No game assets, NVIDIA/AMD binaries,
credentials or proprietary DLLs are committed. Reborn's AutoTune is pure
source-derived policy and introduces no runtime dependency.

## First backport gate

Do not write integration code until all of the following are available:

1. An authorised title executable path and permission to execute it.
2. A clean legacy baseline run on the target 16 GB / RTX 3060 machine:
   startup, first frame, menu/input, audio, clean shutdown.
3. A sustained sample with native FPS, frame-time P50/P99/maximum, committed
   bytes, dedicated/shared GPU memory, and stall attribution.
4. A named hotspot with a measured legacy deficit, not a synthetic Reborn
   benchmark win.
5. A typed adapter with one owner, a bounded lifetime contract, and a
   default-off feature gate.
6. Regression coverage and a measured before/after comparison on the same
   title state.
7. A checkpoint commit and a documented rollback command.

Without those, the correct action is to keep the legacy path and make no
performance claim.

## Reproducible baseline capture

`scripts/hybrid-baseline.ps1` records commits, toolchain, executable hash,
machine identity, configuration and optional census/run output outside the
source tree. It does not launch a title unless `-Mode Run` is explicitly given.
It refuses a game path inside the repository, preserving the asset policy.

```powershell
# Build first.
cargo build --locked --release -p victory

# Metadata and component baseline only.
powershell -ExecutionPolicy Bypass -File scripts/hybrid-baseline.ps1

# Import census against an authorised dump (does not execute it).
powershell -ExecutionPolicy Bypass -File scripts/hybrid-baseline.ps1 `
  -Mode Census -GameExe 'D:\Games\MyDump\game_scarlett_master.exe'

# Explicit title run; only with authorisation.
powershell -ExecutionPolicy Bypass -File scripts/hybrid-baseline.ps1 `
  -Mode Run -GameExe 'D:\Games\MyDump\game_scarlett_master.exe'
```

The existing legacy logs still live under `%LOCALAPPDATA%\victory\logs`; the
script records their location but does not rewrite them.

## Rollback

All work is local. To return to the untouched Reborn checkpoint without moving
any branch:

```bash
git switch --detach cp42-checkpoint
```

`rebuild-from-scratch` already points at `a3dc43f7`; verify with
`git rev-parse rebuild-from-scratch` before relying on it. To inspect the
legacy baseline without changing it:

```bash
git switch master
```

`reborn-hybrid` can be deleted with `git branch -D reborn-hybrid` only after
confirming no local work on it is wanted. No tag, remote branch or deployed
executable is changed by this record.

## Remaining blockers

- No authorised application was executed in this checkpoint.
- No game frame, menu, input, audio or clean-shutdown evidence exists here.
- No sustained performance or memory measurement was taken.
- Target-hardware 16 GB behaviour and the <10 GB committed objective are
  unverified.
- Reborn remains unable to boot the supplied title (575 unsupported imports).
- The legacy README's 32 GB requirement conflicts with the 16 GB target and
  needs measurement before a support claim.

## Next action

Run the baseline capture against an authorised dump and target hardware. Only
then select one measured hotspot for a default-off backport. Until that exists,
there is no honest hybrid performance result to report.
