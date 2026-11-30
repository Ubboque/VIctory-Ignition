# Victory Ignition Reborn build information

## Current source checkpoint

Reborn continues the Ignition source line from `main` baseline
`f3bcd84a0f8fbfbe7c2264a6764ec7bde0014551`.

This checkpoint adds checked GPU fence completion to main submission,
late-submission, relay, copy-back and diagnostic replay paths. It also updates
the project documentation under the Victory Ignition Reborn name.

Validation on 30 November 2026:

- GPU diagnostic library suite, serial: **557 passed, 0 failed, 39 ignored**.
- Launcher suite: **31 unit tests + 2 integration tests passed**.
- The initial parallel GPU suite had one existing timeline-test failure;
  the serial run passed. See [the checkpoint report](docs/REBORN_CHECKPOINT.md).
- New helper formatting and Git whitespace checks passed.

No new executable is uploaded by this checkpoint. A current-source executable
must be built separately; the historical candidate below predates these changes.
Gameplay, release-profile validation and final Project 10GB gates remain open.

## Historical uploaded diagnostic candidate

- Source commit: `47275f5` (`Fix memory accounting, readback lifetime and descriptor retention`).
- Build command: `cargo build --locked --profile diag -p victory --features diagnostics`.
- File: `artifacts/victory.exe`.
- SHA-256: `E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146`.
- Recorded tests at that commit: GPU **549 passed, 0 failed, 39 ignored**;
  launcher **31 + 2 passed**.

That candidate also predates subsequent native GameInput keyboard/mouse work.
It remains a candidate, not an approved deployed build. The deployed rollback
executable is outside this checkpoint.

## Remaining validation

Dense-city evidence is still needed for committed RAM, shared GPU memory, CPU
submission time, GPU idle, frame-time percentiles, freezes and visual corruption.
The source test results do not establish those measurements.

`README.md` is the current project page, mirrored in `README-Ignition.md` for
existing links. The upstream README remains at
[`docs/VICTORY-NVIDIA-README.md`](docs/VICTORY-NVIDIA-README.md).
