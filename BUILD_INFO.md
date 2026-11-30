# Build information

This repository mirrors the integrated local source line plus the built diagnostic candidate.

- Source commit: `47275f5` (`Fix memory accounting, readback lifetime and descriptor retention`)
- Build command: `cargo build --locked --profile diag -p victory --features diagnostics`
- Archived local candidate: `artifacts/victory.exe`. Git excludes the executable and its checksum.
- SHA-256: `E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146`
- Tests at this commit: `victory-gpu` 549 passed / 0 failed / 39 ignored; `victory` 31 + 2 passed / 0 failed.

## Status

To make a current diagnostics build on the Ryzen 7 3700X, run these commands from the repository root. To reproduce the historical source instead, use the source commit above in a separate checkout. Compare hashes only for matching toolchains, flags and source.

```powershell
$env:RUSTFLAGS = '-C target-cpu=znver2'
cargo build --locked --profile diag -p victory --features diagnostics --target-dir target/zen2-smoke
Get-FileHash -Algorithm SHA256 target/zen2-smoke/diag/victory.exe
```

This is a **candidate**, not a deployment. It has not been approved for the deployed build path.

Stability and Project 10GB final gates are still pending measured dense-city evidence: committed RAM, shared GPU memory, CPU submission time, GPU idle, frame-time percentiles, freezes, and corruption/regression checks. The deployed rollback exe is intentionally left untouched.

`README.md` is the Victory-Ignition project README. The upstream source README is kept at `docs/VICTORY-NVIDIA-README.md`.
