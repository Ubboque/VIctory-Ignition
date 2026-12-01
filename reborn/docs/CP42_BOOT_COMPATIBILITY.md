# CP42 — boot compatibility and live application integration

## Actual requested-application milestone

**Game boot is incomplete. No game frame, main menu or interactive session has
been reached.** The supplied `game_scarlett_master.exe` was reviewed read-only;
it was not mapped into the guest, executed or replaced with generated content.

The exact image contains 120,181,760 file bytes and SHA-256
`E95020B2FA4A721DB3DF59FDECF75621730AC559D8835252F6C3B658D5A08993`.
This is a measured identity, not an approved execution digest, signature or
licence. The existing operator digest gate remains in place. No integrity,
licensing or platform-security check was patched or bypassed.

| Stage | Supplied application |
|---|---|
| File read, hashed, PE/import metadata parsed | Reached |
| Dependencies resolved | Blocked: 575 unsupported imports across 68 imported modules |
| Guest entry executing | Not reached |
| Guest runtime initialised / TLS executed | Not reached; two callbacks parsed only |
| Live graphics / first genuine game frame | Not reached |
| Main menu / interactive session | Not reached |

CP41 classified all 587 imports unsupported. CP42 classifies 12 implemented and
575 unsupported. The complete symbol-by-symbol result, including delay status,
provider class and file presence, is [CP42_IMPORTS.csv](CP42_IMPORTS.csv).
File presence is not implementation, trust or permission to execute. API sets
are contracts, and console services may be HLE providers rather than files;
neither should be reported as an ordinary missing companion DLL.

## Compatibility implemented from actual requirements

- Narrow API-set aliases resolve seven existing symbolic services: CreateThread,
  GetCurrentProcessId, GetCurrentThreadId, QueryPerformanceCounter/Frequency,
  CloseHandle and WaitForSingleObject. Unknown contracts and fixture exports do
  not acquire broad host pass-through. Existing thread services remain a
  bounded cooperative subset, not a complete Win32 scheduler/handle model.
- `memcpy`, `memmove`, `memset`, `memcmp` and `strlen` implement five actual
  unresolved VCRUNTIME/CRT-string imports. Addresses stay inside checked guest
  memory. Copies/fills/comparisons are bounded to 16 MiB; strings stop at a NUL,
  the mapping boundary or that bound. Overlapping memcpy is rejected; memmove
  snapshots its source. Writes use `LoadedImage::write`, preserving cached-code
  invalidation. No host pointer or fabricated success is returned.
- Main-image PROCESS_ATTACH TLS callbacks execute in PE order through the
  selected checked CPU backend before entry, sharing its instruction budget.
  Callback errors stop entry. This does not implement static TLS storage,
  GS/TEB access, dependency DLL callbacks, DllMain or thread attach/detach.
- Finite nonzero waits fail explicitly rather than running a thread to exit as
  if a timeout had been honoured. Unknown and closed completed-thread handles
  are rejected. Zero-time polls and existing cooperative infinite waits remain.
- CPU and runtime-dispatch HLE traces are bounded at 4,096 records while the
  CPU retains an exact total. Legacy unconsumed graphics records are bounded.

## Remaining runtime requirements and legacy comparison

| Required service | Legacy implementation/reference | Reborn status / next legitimate adaptation |
|---|---|---|
| Companion load, static/delay exports, late LoadLibrary/GetProcAddress, unload | `victory-loader/src/windows.rs`, `resolve.rs`, `victory-hle/src/modules/kernel.rs` | Unimplemented. Need checked guest mappings, relocation/export binding, dependency order, module handles and failure rollback. Native LoadLibrary addresses cannot be inserted into guest IATs. |
| DLL/TLS lifecycle | Legacy TLS/DllMain attach/detach and native thread notifications | Only main PROCESS_ATTACH callbacks implemented. Need dependency initialisation order, static per-thread TLS and guest callbacks. Legacy code rewriting and host TLS patches are not imported. |
| CRT/C++ runtime | `victory-hle/src/host.rs` forwards native CRT; native companion DLLs | Five checked byte/string services added. MSVCP object layout, exceptions, heap, locale, stdio, math and wider CRT still absent. Native pointers cannot be forwarded. |
| XMem (12 imports) | `modules/xmem.rs` uses host mappings and legacy GPU/page hooks | Unimplemented. Pure alignment/flag/address-range calculations are reusable; guest allocation/page aliasing and ownership need explicit adapters. No standard-memory backing is substituted for a physical-page contract. |
| Graphics device/root signatures (3 imports) | `modules/d3d12x.rs` calls `victory-gpu` and installs its allocators | Unimplemented guest D3D12.X object translation. Reborn keeps its own device, renderer, registry and shader translator. Copying that native device provider would replace the architecture. |
| XG layout/computer (2 imports) | `modules/xg.rs`, pure `victory-formats::texture` | Format/layout math is reusable; guest objects/vtables, tiling and checked buffers must be adapted. No host COM pointer returned. |
| XApu (5 imports) | `modules/apu.rs`, pure Opus decoder, host events/queues | Guest connection/command/result and synchronization model absent. Decoder is a future reuse candidate; no silent output is called successful audio. |
| Events/mutex/semaphore/SRW/critical sections | Native Windows handle/wait wrappers | Need guest handle state, wakeups and scheduler semantics. Success stubs would be incorrect. |
| Storage/input/media/network/runtime dynamic APIs | Native module wrappers and provider objects | Need checked buffers, explicit storage roots, actual service state and guest interfaces. Existing native platform boundaries are preserved but not advertised as a title protocol. |
| CPU instruction coverage | Legacy executes native x86 plus console fault patches | Reborn retains cached blocks and interpreter reference. No supplied-title opcode has been executed, so there is no measured next unsupported instruction. SSE4/AVX/YMM, general arithmetic families, GS/TLS and SEH remain partial/unsupported. No instruction was skipped to force boot. |

The legacy checkout's three parked GPU fixes were left untouched. No legacy
GPU/HLE/native-loader crate was linked into Reborn, and no proprietary DLL or
game data was copied into this repository.

Required console-service symbols still unsupported:

- `d3d12_xs.dll`: D3D12ConfigureVirtualMemoryX,
  D3D12SerializeVersionedRootSignature, D3D12XboxCreateDevice.
- `xg_xs.dll`: XGCreateTextureComputer, XGSuggestSwizzleMode.
- `xapu.dll`: XApuConnect, XApuDequeueResult, XApuDisconnect,
  XApuEnqueueCommand, XApuGetResultCount.
- `xmem.dll`: XMemAlloc, XMemAllocDefault, XMemAllocatePhysicalPages,
  XMemFree, XMemFreeDefault, XMemFreePhysicalPages,
  XMemGetWorkingSetStatistics, XMemIsToolsMemAvailable,
  XMemMapPhysicalPages, XMemMapPhysicalPagesScatter, XMemTransferMemory,
  XMemVirtualAlloc.

Four named companions are present beside the requested image but remain
unresolved: `amd_fidelityfx_loader_xbox.dll` (4 imports), `Bink2Scarlett.dll`
(23), `libHttpClient.GDK.dll` (38), `XboxBvhBuilder.dll` (7). Their presence
does not supply guest module lifecycle or implement their transitive APIs.

## Execution-to-rendering gap closed for the explicit Reborn ABI

CP41 created a renderer but consumed `GuestMachine::run()` before examining
graphics records; no upload/draw followed. CP40 used fixture addresses and
replayed commands after guest exit. Neither could render an arbitrary supplied
application correctly.

The standalone launcher now attaches one live execution host before entry.
`reborn.dll!SubmitFrame` v1 reads explicit guest resource/draw descriptions,
validates them, uploads new immutable resources through the existing verified
COPY queue, validates title-adapter usage state, draws and presents through
the persistent Reborn renderer, then resumes guest execution. It uses
`CommandTranslator`, `ResourceTable` and `UnifiedRegistry`, not another resource
owner. Source digests only enforce immutable declarations; they do not prove
GPU deduplication. Required uploads observe producing fences before publication.

The application rendering path shares the existing draw implementation and
fence safety but injects **zero diagnostic marker draws**. A visible window
has bounded event service, including while the CPU executes between frame
calls. No guest framebuffer is inferred from a placeholder window or fixture
offset. No fixture is substituted when a path is supplied.

This ABI is an explicitly limited compatible-application interface, **not
Xbox D3D12.X translation** and not a route the supplied game currently uses.
It supports a fixed textured pipeline, vertex36/index32 layout, one typed mip,
1–16 declarations and 1–64 draws/frame, eight consistent texture slots,
64 immutable resource identities/session, 16 MiB/resource and 64 MiB/frame.
Packet version, flags, pointers, counts, indices, finite constants, identity,
source mutation and descriptor aliases fail closed. Copy batches also account
for 512-byte alignment and pitched rows, not just tightly packed bytes.
Dynamic replacement/destruction, title PSOs, input, storage and audio protocol
remain unsupported in this profile. Existing broader subsystems are retained.

## Verification and limits

259 default workspace tests pass, three tests remain opt-in, and all three
opt-in GPU regressions passed separately. Strict Clippy is clean. An independent
agent audit identified state-transition, descriptor-alias, source-immutability,
error-precedence and padded-copy issues; fixes and regressions precede this
checkpoint. The rebuilt release also passed the existing CP40 integration
regression.

The live launch regression is explicitly self-authored fixture coverage:
two guest calls, two different frames, 376 bytes uploaded/readback verified,
three registry resources, changed centre pixels `[38,51,53,255]` to
`[38,5,5,255]`. It passed both no-present and actual Present. This proves the
live wiring without proving game boot. Its one frame interval is insufficient
for any sustained FPS, P99, Project 10GB or main-menu claim. No new standalone
benchmark mode was introduced.

Release executable SHA-256:
`280162866B085256BCDDC64D6555C238135C7E69DBF0B0CFFAD381F1425C6FB1`.
Build/artifacts remain outside the source tree in
`D:\VIctory-Reborn-evidence\2026-12-01-cp42\candidate`.
The [machine report](../../memory-investigation/reborn-cp42.md) records identity,
ownership and evidence limits. CP41 rollback `cp41-checkpoint` is preserved at
`ec111b5244fc2f781d90dabd0a3d0ca64b306f45`. Commit is local only.

## Complete module breakdown

`File beside application` is a read-only directory observation. A false value
for a platform contract or console service is not proof a redistributable DLL
should be obtained. The unsupported count means that Reborn currently lacks a
valid execution binding, even when a file exists.
| Module | Imports | Implemented | Unsupported | File beside application | Provider class |
|---|---:|---:|---:|---|---|
| `AcpHal.dll` | 9 | 0 | 9 | False | console-service |
| `ADVAPI32.dll` | 3 | 0 | 3 | False | platform-contract |
| `amd_fidelityfx_loader_xbox.dll` | 4 | 0 | 4 | True | companion-library |
| `api-ms-win-core-com-l1-1-0.dll` | 7 | 0 | 7 | False | platform-contract |
| `api-ms-win-core-datetime-l1-1-1.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-debug-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-errorhandling-l1-1-0.dll` | 3 | 0 | 3 | False | platform-contract |
| `api-ms-win-core-file-l1-1-0.dll` | 22 | 0 | 22 | False | platform-contract |
| `api-ms-win-core-file-l2-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-handle-l1-1-0.dll` | 1 | 1 | 0 | False | platform-contract |
| `api-ms-win-core-heap-l2-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-interlocked-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-libraryloader-l1-2-0.dll` | 8 | 0 | 8 | False | platform-contract |
| `api-ms-win-core-libraryloader-l1-2-1.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-localization-l1-2-0.dll` | 3 | 0 | 3 | False | platform-contract |
| `api-ms-win-core-localization-l1-2-3.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-memory-l1-1-0.dll` | 3 | 0 | 3 | False | platform-contract |
| `api-ms-win-core-namedpipe-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-processenvironment-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-processthreads-l1-1-0.dll` | 12 | 3 | 9 | False | platform-contract |
| `api-ms-win-core-processthreads-l1-1-1.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-processthreads-l1-1-2.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-processtopology-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-profile-l1-1-0.dll` | 2 | 2 | 0 | False | platform-contract |
| `api-ms-win-core-psm-appnotify-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-psm-appnotify-l1-1-1.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-rtlsupport-l1-1-0.dll` | 3 | 0 | 3 | False | platform-contract |
| `api-ms-win-core-string-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-string-obsolete-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-synch-l1-1-0.dll` | 17 | 1 | 16 | False | platform-contract |
| `api-ms-win-core-synch-l1-2-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-synch-l1-2-1.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-sysinfo-l1-1-0.dll` | 6 | 0 | 6 | False | platform-contract |
| `api-ms-win-core-sysinfo-l1-2-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-core-timezone-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-core-windowserrorreporting-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `api-ms-win-crt-convert-l1-1-0.dll` | 12 | 0 | 12 | False | platform-contract |
| `api-ms-win-crt-filesystem-l1-1-0.dll` | 4 | 0 | 4 | False | platform-contract |
| `api-ms-win-crt-heap-l1-1-0.dll` | 5 | 0 | 5 | False | platform-contract |
| `api-ms-win-crt-locale-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `api-ms-win-crt-math-l1-1-0.dll` | 41 | 0 | 41 | False | platform-contract |
| `api-ms-win-crt-runtime-l1-1-0.dll` | 25 | 0 | 25 | False | platform-contract |
| `api-ms-win-crt-stdio-l1-1-0.dll` | 29 | 0 | 29 | False | platform-contract |
| `api-ms-win-crt-string-l1-1-0.dll` | 31 | 1 | 30 | False | platform-contract |
| `api-ms-win-crt-time-l1-1-0.dll` | 9 | 0 | 9 | False | platform-contract |
| `api-ms-win-crt-utility-l1-1-0.dll` | 4 | 0 | 4 | False | platform-contract |
| `bcrypt.dll` | 3 | 0 | 3 | False | platform-contract |
| `Bink2Scarlett.dll` | 23 | 0 | 23 | True | companion-library |
| `chad.dll` | 5 | 0 | 5 | False | console-service |
| `d3d12_xs.dll` | 3 | 0 | 3 | False | console-service |
| `ext-ms-win-rtcore-ntuser-message-ansi-l1-1-0.dll` | 2 | 0 | 2 | False | platform-contract |
| `ext-ms-win-rtcore-ntuser-message-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `ext-ms-win-rtcore-ntuser-window-ansi-l1-1-0.dll` | 3 | 0 | 3 | False | platform-contract |
| `ext-ms-win-rtcore-ntuser-window-l1-1-0.dll` | 1 | 0 | 1 | False | platform-contract |
| `GameInput.dll` | 1 | 0 | 1 | False | platform-contract |
| `libHttpClient.GDK.dll` | 38 | 0 | 38 | True | companion-library |
| `MFPlat.DLL` | 6 | 0 | 6 | False | platform-contract |
| `MFReadWrite.dll` | 1 | 0 | 1 | False | platform-contract |
| `MSVCP140.dll` | 113 | 0 | 113 | True | platform-contract |
| `VCRUNTIME140_1.dll` | 1 | 0 | 1 | True | platform-contract |
| `VCRUNTIME140.dll` | 23 | 4 | 19 | True | platform-contract |
| `WINHTTP.dll` | 15 | 0 | 15 | False | platform-contract |
| `WS2_32.dll` | 25 | 0 | 25 | False | platform-contract |
| `xapu.dll` | 5 | 0 | 5 | False | console-service |
| `XboxBvhBuilder.dll` | 7 | 0 | 7 | True | companion-library |
| `XCRDAPI.dll` | 1 | 0 | 1 | False | console-service |
| `xg_xs.dll` | 2 | 0 | 2 | False | console-service |
| `xmem.dll` | 12 | 0 | 12 | False | console-service |
