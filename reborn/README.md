# VICTORY-IGNITION REBORN

Architectural rebuild branch for Project 10GB.

This directory is a **new Rust workspace** inside the existing repository. The
old workspace, reference commit `64f35bdec7c21f9a7b0dc7762299fdf242bc1333`,
tag `baseline-before-through-idle-reclaim`, and the deployed executable are
untouched. Nothing here is deployed or published without explicit approval.

## Primary target

- Intel Core i5-12400F, 6P/12T
- NVIDIA RTX 3060 12GB
- 16GB DDR4
- Windows x64, Direct3D 12
- 1080p–1440p with configurable upscaling and optional 2x frame generation

## Crates

| Crate | Owns | Does not own |
|---|---|---|
| `victory-reborn-core` | IDs, state axes, config, hardware profile, telemetry trait | allocations, locks, GPU objects |
| `victory-reborn-memory` | resource registry, demand-driven backing, dirty ranges, pressure and ledger | D3D12 objects, frame presentation |
| `victory-reborn-gpu` | sync/descriptor/residency contracts | global resource truth, speculative allocation |
| `victory-reborn-runtime` | bounded worker budgets, native frame stats, gate evaluator | rendering policy, hidden frame events |
| `victory-reborn` | composition/CLI only | subsystem internals |

See `docs/INTERFACE_CONTRACT.md` before adding subsystems. Build and test with:

```powershell
cd reborn
cargo test --workspace --all-targets
cargo run -p victory-reborn
```

## Current checkpoint

Phase 0 foundation: architecture contract, memory foundation, synchronization
plan, descriptor generation checks, bounded frame statistics, and gate
evaluator. No game rendering, no deployed build, and no measured performance
claim is part of this checkpoint.
