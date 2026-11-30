# Repository agent notes

## VERTEX MEMORY INVESTIGATION STANDARD

For any memory investigation in this repository:

1. Preserve the baseline before modifying code, build flags, allocator settings, cache limits, or rendering settings.
2. Distinguish individual allocations from outstanding bytes, cumulative allocation volume, churn, and retained memory.
3. Distinguish CPU virtual/reserved/committed/private bytes and working set from GPU dedicated/shared memory, D3D12 heaps, resources, and driver-managed memory.
4. Record the exact commit, working-tree state, build configuration, executable hash, runtime settings, OS, CPU, RAM, GPU, driver, and test scenario.
5. Capture allocation stacks whenever the instrumentation supports it; otherwise state the coverage limit.
6. Identify each significant allocation's owner, lifetime, deallocation path, and whether it is duplicated.
7. Inspect caches and resource cleanup, including command allocators, descriptors, readback, staging, textures, and shader/pipeline caches.
8. Use repeatable scenarios and compare equivalent application states, not unrelated points in time.
9. Never invent measurements. Classify every number as measured, derived, estimated, inferred, or unavailable.
10. Separate observed facts from hypotheses and assign confidence to every important finding.
11. Preserve raw logs and traces outside the source tree; do not rewrite evidence to make it look cleaner.
12. Do not commit huge traces, dumps, game assets, credentials, or personal data.
13. Do not make unverified optimization changes during the initial measurement campaign.
14. Link every important finding to a source location or measurement artifact.
15. Produce the standardized machine report under `memory-investigation/` when the campaign is complete.

No deploy, rollback replacement, or pushed exe is part of this standard.
