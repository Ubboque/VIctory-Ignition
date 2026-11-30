# Victory Ignition Reborn: checked fence completion

Date: 30 November 2026.

## Baseline and scope

Repository: `Ubboque/VIctory-Ignition`, branch `main`, baseline
`f3bcd84a0f8fbfbe7c2264a6764ec7bde0014551`. Work began in a separate checkout
with a clean baseline. The previous local `rebuild-from-scratch` workspace and
its uncommitted changes were preserved.

This is the next source checkpoint in the existing Ignition project. It is not
a claim that the architectural rebuild or the performance roadmap is complete.
The project page now uses the name Victory Ignition Reborn; the repository URL
and launcher filename remain compatible with existing links and commands.

## Problem and resulting behaviour

Some main submission paths registered fence events or called
`WaitForSingleObject` without checking failure. They could proceed to settle
flights, merge readback or reuse lists without proof of GPU completion.
Polling could also treat `u64::MAX` as a very high completed fence value.

The shared [`gpu_sync` helper](../crates/victory-gpu/src/gpu_sync.rs) now:

1. Rejects the device-removal sentinel as a target or completed value.
2. Returns immediately for valid, already-completed work.
3. Propagates event-registration errors without entering a wait.
4. Accepts only `WAIT_OBJECT_0`; preserves the Windows error for `WAIT_FAILED`.
5. Reads the fence again after wake-up and rejects incomplete/stale events.

The caller must have successfully signalled the target and own an exclusive,
live event. The helper retains the existing infinite timeout. Timeout policy,
cancellation and fence-value rollover are outside this checkpoint.

The main [`host`](../crates/victory-gpu/src/host.rs) paths use the helper for
mapped-memory synchronisation, card-clock observation, late submission waits,
relay waits, direct/copy-queue readback and immediate submissions. Main-host
completion polling also checks the removal sentinel before retirement.
Failures in paths without a `Result` return stop through the existing GPU
failure reporter before settlement continues.

The diagnostic [`replay worker`](../crates/victory-gpu/src/replay/gpu.rs) uses
checked completion before allocator reuse and checked waiting before consuming
results. Existing submission order and wait attribution are retained.

## Validation performed

Toolchain: Cargo/Rust 1.98.1, Windows x64 MSVC; existing repository CPU build
flags retained. Tests use the development/test profile, with diagnostics enabled
where specified. These are source correctness checks, not performance runs.

| Check | Observed result |
|---|---|
| Initial baseline GPU library suite | 549 passed, 0 failed, 39 ignored |
| Modified GPU suite with default parallelism | 556 passed, 1 failed, 39 ignored |
| Modified GPU suite with one test thread | 557 passed, 0 failed, 39 ignored |
| Launcher tests | 31 unit + 2 integration tests passed, 0 failed |
| New helper `rustfmt --check` | Passed |
| `git diff --check` | Passed |

Commands for the passing source suites:

```powershell
cargo test --locked -p victory-gpu --lib --features diagnostics --quiet -- --test-threads=1
cargo test --locked -p victory --quiet
rustfmt --edition 2024 --check crates/victory-gpu/src/gpu_sync.rs
git diff --check
```

Eight new tests cover already-completed work, registration failure, wait-error
propagation, stale/signalled events, device removal before/during waiting,
invalid targets, unexpected wait statuses and a real invalid Windows handle.

The initial parallel run failed
`timeline::report::tests::real_waits_are_recorded_with_who_ended_them` at
`timeline/report.rs:958`, with a missing entry in its recorded-waits map. This
pre-existing test relies on real thread scheduling and process-wide hooks; it
passed in the serial suite. The exact cause of the parallel failure has not
been established, and the failure is not hidden or claimed fixed here.

Existing compiler warnings remain in unrelated code. The 39 ignored tests and
tests that skip unavailable hardware do not provide full hardware coverage.
There was no game launch, release/diagnostic-profile executable build,
performance measurement, settings change or deployed-executable replacement.
The historical uploaded executable remains unchanged.

## Remaining work

- Migrate auxiliary fence waits/polling in residency, texture, descriptor,
  detile, indirect, inplace, tile and other helper paths. This checkpoint does
  not mark repository-wide strict wait validation complete.
- Validate failure reporting and resource retirement under hardware/device-loss
  scenarios and the D3D12 debug layer.
- Build a new diagnostic executable and record its source commit/hash before
  distributing it as a new candidate.
- Run equivalent gameplay A/B scenarios for freezes, corruption, committed RAM,
  shared GPU memory, submission time and frame-time percentiles.
- Continue the bounded heap-pass, descriptor-growth and backing-pool roadmap.

No measured FPS improvement, memory saving or final stability gate is claimed.

## API references

- Microsoft: [GetCompletedValue and its device-removal sentinel](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12fence-getcompletedvalue).
- Microsoft: [WaitForSingleObject return values](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitforsingleobject).
