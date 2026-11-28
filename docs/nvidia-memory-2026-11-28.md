# NVIDIA memory and loading investigation, 28 November 2026

The starting revision was 60c66f0. Both that revision and e94e2ea remain in the history. All new measurements use repository code and generated inputs.

## Shadow allocation demand

The D3D12 test uses 16 disjoint regions on a 1 MiB window grid. Each pair of draws crosses a 4 MiB cell boundary and then reads 256 bytes covered by the first allocation. The baseline makes 32 committed shared buffers with 48 MiB of requested capacity. Looking for a covering window in the preceding cell makes 16 buffers with 32 MiB of capacity. The policy test repeats the pattern over 256 regions. This workload measures overlap reuse. The frequency of that pattern in gameplay and its effect on physical residency are unknown.

Run the device test with `cargo test --locked -p victory-gpu --lib crossing_cell_d3d12_allocation_benchmark -- --ignored`. It fails explicitly if a D3D12 device or shared allocation is unavailable.

Under host memory pressure the renderer also inspects up to 128 registered buffers per sweep. Reclamation requires 30 seconds and 30 frames of inactivity, sole ownership of the shadow and its buffer, and a plain CPU backing copy with no declared shader writes. The existing retirement queue handles release. Loose-window sweeps also use a rotating cursor with a maximum of 512 entries per sweep, or 1,024 under pressure. The log reports logical bytes retired. Physical bytes recovered and subsequent rebuild frequency still need measurement.

## Descriptor and scene preparation

The play profile enables `VICTORY_SLOT_EVICT=1` for dynamic slots owned by completed, detached command lists under memory pressure. The allocator clears the descriptor and its retained resource before making the slot available again. Title-owned bindless slots and lists that can be submitted again require different lifetime evidence. The shader translator can emit a sampled-slot mask into a caller-reserved raw UAV. Two compute fixtures read it back after dispatch and verify the exact masks for slots 0/1 and 31/32, with Microsoft DXIL validation enabled. The renderer still needs a binding on every heap path, including the fallback heap, fence-complete readback, and descriptor-generation tracking before this feedback can drive title-slot retention.

The pipeline scheduler gives known opening-scene and bake producers service alongside requested screen passes. Memory pressure suppresses extra speculative slow compiles. The bake pass accounts for time already spent settling uploads and applies the existing prefetch ceiling to general lookahead. Specific bake inputs still have their own preparation path. The upload readiness wait snapshots the jobs present at entry. Later speculative work cannot extend that batch, and timeout telemetry counts the unfinished original jobs. A loading-screen release gate across geometry, textures, pipeline readiness, uploads and audio remains outstanding.

## Rendering and audio

Earlier logs labelled every intentionally omitted pipeline as ray tracing. The source also counted configured shader hashes and water lighting in that total. New telemetry reports four separate rates. The old counters cannot identify which of those omissions contributed to a black character or missing geometry.

XMA diagnostics count requested output blocks beyond the readable ring depth at the time of each advance. A short request and an underrun are different events. The voice summary now records both. The ring-depth tests cover wraparound and equal read/write cursors. End-to-end cutscene drift remains unmeasured.

## Verification

The GPU library suite passed serially with 443 passed and 37 ignored. Two device tests passed when selected explicitly. The first allocated the shared buffers in the benchmark above. The second verified that an extra list reference, a descriptor resource reference, and a shader-write mark each protect a backing copy from reclamation. One parallel run failed the clean-page assertion in `watch::tests::faults_that_take_no_lock_tell_the_same`. That test passed in isolation and in the serial suite. The cause of the intermittent failure remains unresolved.

The audio-module tests and the shader waterfall tests passed. No gameplay FPS, frame-time, paging, image-completeness or audio-sync improvement has been measured for these revisions.
