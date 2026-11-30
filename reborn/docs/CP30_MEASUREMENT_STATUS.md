# CP30 — standalone timestamp and display observation status

## Source identity and scope

Continues local CP29 `45bc516fb2e41ad8d6946e634574df1f15812e9d`, on
`rebuild-from-scratch` in `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`.
CP28 `386c11539e8f00e8aec7ca32b809701c074d648d` remains an ancestor.
All implementation changes are inside `reborn/`. No legacy backend is modified.

At measurement the source was CP29 plus the nine source paths listed in
`D:\VIctory-Reborn-evidence\2026-11-30-cp30\inventory.json` (seven tracked files
and two new modules). Source snapshots and the tracked diff are alongside it.
Documentation was appended after validation. No pushed, deployed or existing
release executable was replaced; each release probe used a separate target dir.

## Implemented ownership and lifetime

- [`d3d12/src/timing.rs`](../crates/d3d12/src/timing.rs) owns a query heap with
  two timestamp slots and a readback resource of 16 logical bytes. Physical
  allocation/driver commitment is not inferred from that logical byte count.
  Both are local to one present session and released with that session. There
  is no timestamp cache, shader, pipeline, texture or descriptor cache added.
- [`d3d12/src/present.rs`](../crates/d3d12/src/present.rs) records queries in
  the existing command list. It waits only its existing graphics fence and
  maps resolved values after Present. The session retains its producing queue
  identity and rejects queue changes before allocator reset. Back buffers
  remain swap-chain owned; the registry remains authoritative for title data.
- [`d3d12/src/queue.rs`](../crates/d3d12/src/queue.rs) rejects `u64::MAX` from
  completed-value queries and as a signal/wait target. A removed device cannot
  be mistaken for completed timestamp or registry work.
- [`runtime/src/measurement.rs`](../crates/runtime/src/measurement.rs) keeps
  bounded previous-sample state and counters, without unsafe code, devices,
  allocations of backing, waits, threads or global mutable telemetry.
- [`bench.rs`](../apps/victory-reborn/src/bench.rs) translates queue-tagged
  hardware observations into the pure runtime collector. Its 32-frame hardware
  loop still performs one registry-owned copy frame and one clear/present per
  native iteration, with head-of-flight settlement and generation checks.

## Measurements and limits

**High-confidence measured facts:** three independent `--hw-runtime-present`
runs succeeded. Each captured 32 valid graphics timestamp samples and 31
consecutive timestamp gaps, with no unavailable timestamp samples. Every run
proved mapped-byte equality 32/32, observed producing fences 32/32 and rejected
stale reclaims 32/32. The graphics timestamp frequency was 1,000,000,000 Hz;
QPC frequency was 10,000,000 Hz in the sampled DXGI evidence.

**Derived from measured timestamps:** maximum bracketed graphics execution was
0.026624, 0.020480 and 0.026624 ms across runs 1–3. Maximum same-queue timestamp
gaps were 34.435072, 33.922048 and 33.662976 ms. These are the recorded runs,
not a statistically established improvement or gameplay result. Queue gaps
include intervals containing copy-queue work, CPU work, Present and scheduling;
idle GPU clocks may behave differently on other hardware. They do not prove
device-wide idle or CPU starvation. No idle upper bound is claimed.

**Unavailable:** actual game/FG displayed FPS, complete device-wide GPU idle,
long-session Project 10GB results, allocation stacks, allocation churn and
per-driver-object memory attribution. Source-traced probe ownership is not
allocation-stack coverage. The hidden-window observer rejects its samples as
display evidence even when DXGI present IDs advance. A visible-source positive
rate is covered by pure synthetic input tests only, not by a visible hardware
probe. No foreground/visible-window assumption is made.

**Fail-closed evidence:** all three present runs reported 0 gate evaluations,
33 unavailable results, 1 incomplete observation and 0 evaluated failures. The
two missing fields remained `gpu_idle_ms` and `displayed_fps`; no `GateSample`
or pass was produced. A runtime-only control probe also passed and retained
three missing fields (`gpu_idle_ms`, `displayed_fps`, `refresh_ms`).

## Checks

- 132 default workspace tests passed, 0 failed: core 14, d3d12 19, GPU 16,
  memory 32, runtime 51, app 0. Default tests create no device.
- Seven added tests cover the device-loss sentinel and pure timing/display
  validation: queue/fence identity, missing/stale/reversed/frequency-changing
  samples, hidden/disjoint/skipped/repeated display samples, rollover, and
  refusal to promote standalone results into game/device gate fields.
- `cargo fmt --all --check`, clippy with `-D warnings`, and `git diff --check`
  passed. Source checks are not hardware/performance measurements.
- Isolated `cargo build --release -p victory-reborn` succeeded. The resulting
  probe executable SHA-256 is
  `25DEBD0264A538514CCA4B7CF78E8DF68B8DCABC521E9C8B76568350313D4D60`.
- Hardware probes: three present runs and one runtime-only control, all exit 0.

## Machine and raw evidence

Raw artifacts remain outside the source tree:
`D:\VIctory-Reborn-evidence\2026-11-30-cp30\`.

| Artifact | SHA-256 |
|---|---|
| `present-1.log` | `5EAF06EC91FDCE446A4EC788D1144E9859FBBD1409D62B8D59B947733087E583` |
| `present-2.log` | `47A0A35D54AC39D1ECAA127964FE974DB954F3F4C0AB6B08752CE078EADC46A0` |
| `present-3.log` | `62752218ACBEB90026E930A03521543FCBED341176FFE005561E41DFA0E437D9` |
| `runtime-1.log` | `F0F4B41E3FB3CACC82D6177586D2645C0456EEFE5A292332DEE55E8D2986A502` |
| `inventory.json` | `C21912E6EF1E5C1A706D8DAF5365CAB192482DE1057999007AA51EAC6CD6C6CE` |

Inventory: Windows 11 Home 10.0.26200, i5-12400F (6 physical/12 logical),
16,617,616 KiB visible physical RAM, RTX 3060, driver 32.0.16.2101 dated
2026-10-19. Optimized release + debuginfo. Probe-only defaults, no settings
files/cache/game assets consumed or modified. The 32 native iterations use a
hidden 1440x1440 two-buffer swap chain. No game, FG proxy, deployment or push.

CP28 review evidence, including the original pending patch, baseline executable
and hardware identity, remains in `2026-11-30-cp28-review`; CP29 evidence remains
in `2026-11-30-cp29`. No raw artifact is rewritten to hide an API failure.

## Remaining integration requirements

Full GPU-idle and displayed-FPS gate paths are **not complete**. Next work needs
an attributable scheduler/device-idle source covering participating queues and
a real game/FG-proxy display source. Hidden Present calls, ID deltas, display
policy intents, nominal refresh rates and queue timestamp gaps must not fill
those fields. This scope limit follows the preserved contract, not a passing
measurement. Project 10GB validation remains open until the required equivalent
workloads and those observations exist. No gameplay launch is authorised here.

API basis: Microsoft's [D3D12 timing](https://learn.microsoft.com/en-us/windows/win32/direct3d12/timing)
and [DXGI frame statistics](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/ns-dxgi-dxgi_frame_statistics).
