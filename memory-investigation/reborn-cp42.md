# Reborn CP42 — boot compatibility machine and evidence report

Date: 1 December 2026. Repository
`D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main\reborn`, branch
`rebuild-from-scratch`. Parent and retained rollback `cp41-checkpoint`:
`ec111b5244fc2f781d90dabd0a3d0ca64b306f45`.

## Baseline and identity

The initially clean source identity, rollback and 244-test baseline are
preserved in `D:\VIctory-Reborn-evidence\2026-12-01-cp42\baseline`.
This is a compatibility campaign, not an optimization comparison. No allocator,
cache, renderer budget, resolution policy or trimming configuration changed.

Release artifacts remain in a separate external target directory:

`D:\VIctory-Reborn-evidence\2026-12-01-cp42\candidate\build\release\victory-reborn.exe`

SHA-256:
`280162866B085256BCDDC64D6555C238135C7E69DBF0B0CFFAD381F1425C6FB1`.
`inventory.json`, `source.patch` and new-source snapshots describe the parent
plus tested working tree; documentation/import tables followed validation.
The old executable was not overwritten. `cargo build --locked --release`
retained release LTO/debug information and repository `target-cpu=alderlake`.
Rust/Cargo 1.98.1. Machine inventory: Windows 11 Home 10.0.26200,
i5-12400F (6 physical/12 logical processors), 16,617,616 KiB visible RAM,
RTX 3060, driver 32.0.16.2101 dated 2026-10-19.

## Requested application outcome

The exact supplied image's SHA-256 and per-module/per-symbol review are in
[the compatibility report](../reborn/docs/CP42_BOOT_COMPATIBILITY.md) and
[import ledger](../reborn/docs/CP42_IMPORTS.csv). Read-only inspection observed
587 imports across 68 modules and two TLS callbacks. CP41 classified all imports
unsupported; this candidate classifies 12 implemented and 575 unsupported.
No application code or callback was executed, no title data archive opened and
no native game frame produced. File presence is not guest compatibility or
proof of authorization. The operator digest gate is unchanged.

The actual blocker is dependency/runtime coverage before guest mapping/entry:
companion mappings and module lifecycle, wide CRT/C++ and OS services,
synchronization/storage/media APIs and legitimate D3D12.X guest object/command
translation are absent. No missing CPU opcode can be measured before entry.
No game memory, native gameplay FPS, menu or interactive milestone is claimed.

## Source-traced ownership and bounds

| Owner | Allocation/lifetime | Accounting and release |
|---|---|---|
| LoadedImage | Bounded mapped guest image/stacks; lifetime of CPU execution | Guest address space, separate from GPU registry; drop at execution completion |
| Cached CPU | At most 16,384 decoded blocks; code-generation invalidation retained | Host metadata; exact allocation stacks unavailable |
| HLE diagnostics | At most 4,096 records in CPU and dispatcher; exact CPU total scalar | Bounded metadata; no per-frame append-only trace |
| Live ingress | At most 16 resource descriptions/64 draws and 64 MiB referenced payload/frame | Checked transient metadata; guest remains paused during upload/draw |
| ResourceTable / CommandTranslator | At most 64 immutable live resource identities in this ABI | Identity/usage metadata; no backing or second authority |
| Immutable source guards | At most 64 guest ranges/SHA-256 strings | No CPU payload cache; not GPU equality or dedup proof |
| UnifiedRegistry / D3dBackingProvider | GPU identities, claims, generations, physical resource/heaps | Existing materialise, fences and reclaim contracts retained |
| COPY queue | Existing two pooled slots, 64 MiB capacity per upload/readback buffer | Four staging buffers: 256 MiB requested capacity (derived), not OS commitment; transient verification payloads dropped after byte proof |
| Persistent SceneRenderer | One graphics queue/pipeline set, eight SRV slots, swapchain/depth/readback | Same native draw/pin/fence path; application path omits diagnostic marker |
| Window | One standalone visible target, bounded event processing | Native object; destroyed after session objects |
| CRT operation | At most 16 MiB transient guest-copy/fill buffer | Request scoped; writes invalidate guest code generation when applicable |

No new physical pooling, deduplication or gameplay saving is claimed. Existing
predictive streaming, adaptive budgets, shader translation and reclamation
remain in their original subsystems. This limited live ABI has no dynamic
resource-destruction/streaming protocol yet; a 65th immutable identity fails
before allocation. That limitation is not hidden by deleting required assets.

## Verification observations

259 default tests passed; three opt-in tests passed separately, strict Clippy
passed, changed Rust files were formatted and Git whitespace checked. Coverage
includes actual guest CRT memory semantics/faults/cache invalidation, live calls
on both CPU backends, TLS order/faults, trace bounds, finite/closed-handle waits,
packet bounds/types/indices/slots, descriptor aliases and padded upload bounds.
Independent review found no remaining P1/P2 issue after the recorded fixes.

The rebuilt release's live regression uses a self-authored 7,168-byte PE,
explicitly **not the supplied game**. It executes 23 guest instructions and two
live frame calls. COPY verification covers 376 bytes across three resources;
rendered centre pixels change `[38,51,53,255]` to `[38,5,5,255]` without marker
geometry. Both frames actually presented. The existing CP40 three-frame replay
regression also passed, labelled fixture-only. Neither run proves title boot.

Release live-regression process readings (measured): 395,976,704 B private
process commit at report; 404,381,696 B maximum of its per-frame private-commit
samples; DXGI local current usage 33,636,352 B and shared 301,744,128 B. These
are different scopes, not additive. Two frame samples are not guaranteed memory
peaks, a long-session bound or a Project 10GB result. No allocation stacks,
per-driver attribution, total GPU idle, genuine displayed FPS, meaningful
sustained P99/FPS, streaming-stall workload or game shader-failure rate exists
for this run. A single recorded interval is not a performance achievement.

Confidence is high for byte/pixel observations, dependency counts and test
results. Generalisation to the supplied game, missing services and extended
sessions is unverified. No complete performance-gate pass was produced.

## Raw evidence

Candidate directory contains `build.log`, `tests.log`, `clippy.log`,
`hardware-regression-tests.log`, `release-live-regression.log`,
`cp40-regression.log`, `application-review.log`, matching stderr files,
`dependency-summary.json`, `module-breakdown.csv`, `inventory.json`, source
patch/snapshots and the independently reviewed audit summary. The initial
read-only review remains in `baseline/application-review.log`; no evidence was
rewritten to hide development failures. Tool transcripts retain the first live
regression failure that exposed the always-on marker; the corrected regression
tests explicitly check changing application pixels.

Release live-regression log SHA-256:
`861AC48B3D1550F868DC657714987EDA44927AE1A5FD9F74DF5688F0224C1AD8`.

No game launch, push, deployment, executable replacement or legacy backend
modification occurred. CP42 is a local, incomplete boot-compatibility checkpoint.
