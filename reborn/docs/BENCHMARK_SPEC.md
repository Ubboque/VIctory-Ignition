# Project 10GB benchmark contract

No result is valid unless every field below comes from an instrumented run and
is accompanied by raw logs outside the source tree.

## Required run identity

- reference or rebuilt executable path and SHA-256
- game/workload path and SHA-256
- settings file SHA-256
- OS build, CPU, physical/logical cores, RAM, GPU, driver version
- D3D12 feature level, shader model, ReBAR state
- cache identity and warm/cold state
- exact launch arguments and scenario ID

## Required scenarios

1. cold startup
2. warm startup
3. loading transition
4. dense urban continuous run, at least 30 minutes when practical
5. rapid camera movement
6. high resource churn
7. indoor rendering
8. outdoor rendering
9. water rendering
10. extended continuous operation

## Measured fields

- process committed peak and end
- working-set peak and end
- dedicated GPU memory peak and end
- shared GPU memory peak and end
- hard page faults
- allocator reserved/committed/occupied/touched
- duplicate backing, idle retained, reclaimed bytes
- native FPS, displayed FPS
- P50/P95/P99/P99.9/max native frame time
- long-frame counts at 50/100/250/500/1000ms
- CPU submission preparation
- GPU execution and CPU-starvation idle
- copy-back and refresh overhead
- lock contention by subsystem
- dropped draws by exact cause
- corruption or missing-resource observations

## Gate evaluator

`victory_reborn_runtime::gate::evaluate` implements the numeric final and
milestone gates. It reports violations; it does not repair, estimate, or hide
them. A run with `freezes > 0`, `corruption == true`, or
`unbounded_growth == true` fails regardless of the memory result.
