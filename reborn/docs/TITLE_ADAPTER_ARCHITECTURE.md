# Title adapter architecture — reuse, rewrite and remaining gates

This checkpoint adds a title-facing adapter boundary beside the legacy runtime.
The legacy backend is a **reference only**: Reborn does not link the legacy GPU
or game runtime, modify it, or create a second set of GPU resources. Existing
pure reuse is `victory-shader` (container/GFX10 lowering to host DXIL), the
pure `victory-pe` parser, and the CP39 adaptations of the console-instruction
decoder and manifest metadata parser. None owns a device, runtime or title
state. No title executable or data was opened or launched.

The implemented boundary is `victory-reborn-title-adapter`:

- `format`: title descriptors to Reborn RGBA8 or native BC1 texture shapes;
- `guest`: bounded guest ranges and copied upload payloads;
- `shader`: independent DXBC container parsing and native-part identification;
- `shader_translate`: actual container translation through `victory-shader`;
- `command`: validated create/upload/barrier/draw/batch/destroy/present state;
- `resources`: generation-bearing title tokens to one `ResourceHandle` each.

`victory-reborn-platform` adds native Windows XInput and winmm audio boundaries.
The generated fixture connects all of this to the real `UnifiedRegistry`,
`D3dBackingProvider`, COPY queue, graphics queue, native swap chain and
`SceneRenderer`.

## What is now implemented

### BC1 textures

`Texture2d` carries a typed `TextureFormat::{Rgba8Unorm, Bc1Unorm}`. BC1 uses
four-by-four blocks and eight bytes per block throughout:

- logical/mip byte counts and row/block counts;
- D3D12 resource creation as `DXGI_FORMAT_BC1_UNORM`;
- copyable footprints and row-wise COPY upload (including the final small mips);
- SRV creation with BC1 format;
- shader sampling and draw readback.

The generated fixture creates an 8x8 four-mip BC1 texture (56 compressed
bytes), verifies every mip through COPY readback, and draws with it. BC3, BC7,
BGRA, float, depth, arrays and multisampling still fail closed before a registry
row exists.

### Actual shader translation

`translate_title_shader` wraps `victory-shader::emit::translate` as a pure
function. It returns the host DXIL container, DXIL digest, stage, user-data
dword count, root CBV/SRV/UAV indices, sampler count and indexed-view count.

A generated synthetic console vertex program (FSSM/XBCH, `s_endpgm` only) is
translated in the smoke fixture to a 1,276-byte host DXIL container
(`digest=773387582835b73ae7a2d8a27ab20553`). A PC-only DXBC shader is rejected
through the translation boundary, so a host shader cannot be mistaken for a
translated title shader.

This is actual translation of a generated console container. It is not evidence
that an authorised title's full shader set translates, because no title shader
bytes or title compiler are present. The emitted DXIL is not yet consumed by a
title PSO/root-signature builder; the stress renderer still uses its generated
HLSL pipeline.

### Command coverage

The adapter now validates:

- `Create`, exact-size `Upload`, `Draw`, `DrawBatch`, `Barrier`, `Destroy`,
  `Present`;
- duplicate/unknown/destroyed token rejection;
- exact buffer and per-mip texture byte counts (RGBA8 and BC1);
- complete verified mip chains before a draw;
- index capacity, descriptor-kind and draw-limit checks;
- barrier before-state/current-state ordering (a declaration, not a replayed
  legacy barrier);
- multiple draws in one submission, each independently validated.

The fixture declares vertex/index/ShaderResource states with five barriers and
submits a two-draw batch (RGBA8 then BC1) plus a reused-generation draw. It does **not** implement title PSO creation, root constants,
descriptor tables, GPU-to-GPU copies, compute dispatch or indirect draws.

### Generation-safe identity

A `TitleResourceId` is `{ address, generation }`, not a bare address. Destroying
an identity invalidates that exact token. Reusing the address requires
`id.next()`; the old token remains rejected while the new token can be created
and drawn. `ResourceTable` is keyed by the full token and a unit test proves the
old generation cannot resolve after reuse. The registry's own generation
remains the stale-handle authority.

### Native controller and audio

`victory-reborn-platform` contains:

- `XInputController`: bounded slot 0..3, XInput state polling, button/stick/
  trigger mapping into the runtime `ControllerFrame`; no controller is
  synthesised when the probe fails.
- `WaveOutAudioSink`: winmm 16-bit PCM device output, format validation,
  prepared-header ownership, completion waiting, and safe close/leak-on-timeout
  behavior. It owns the device handle and sample buffer.

The smoke probes XInput slot 0 (this machine reported a zero-state device on
slot 0) and opens the native audio device (two devices reported). It submits one
silent 480-sample frame and verifies the native path opened. This is not title
audio: there is no mixer, sample-clock synchronization or title audio
submission, and the zero-state pad did not validate button mapping on hardware.

## Legacy reference audit

| Interface | Reusable from the legacy source | Rewritten in Reborn |
|---|---|---|
| Guest memory | Guest-address semantics, host-memory reads, read-only resource descriptions from `victory-loader`/`victory-hle` | Authorised title mapping, sparse/page backing, bounds policy; no second allocation |
| Command translation | D3D12.X call ordering, descriptor/barrier semantics, draw/copy/present state machine from `victory-gpu` | Capture at the title API boundary into typed Reborn commands; no legacy command-list replay |
| Resource descriptions | DXGI format numbers, dimensions/mips/array/sample fields, layout/detile concepts from `victory-formats` | Native RGBA8/RGBA16F/BC1/BC3/BC7 and sampled D32; arrays, planar and detiling still absent |
| Resource lifetime | Fence serials, ownership and retirement-after-reader concepts | Generation-bearing title tokens, single-owner registry records, transfer claims, publication gates |
| Shader containers | **Reused as a pure library**: `victory-shader` parses DXBC/Xbox extras and lowers GFX10/LLVM to host DXIL | Title-facing result type and validation; host PSO/root binding consumption is still missing |
| Pipelines/descriptors | Root-parameter types, sampler/resource ranges, PSO/cache concepts | Bindless/tiered heaps, material pipeline layout, title PSO promotion |
| Queues/fences | Fence ordering and queue-role concepts | Nonblocking COPY admission, bounded in-flight work, unified registry ownership |
| Loader/build identity | PE preparation, import resolution and build-hash lookup from `victory-loader`/`victory-game`; the pure console decoder and manifest parser are copied/adapted, while loader/import/thread code is Reborn-native | A safe PE32+ loader, symbolic import binding and bounded x86-64 interpreter for generated fixtures; real title execution and build identification remain absent |
| CPU execution | No reusable interpreter; the legacy loader executes x86-64 natively through Windows APIs | Reused pure console decoder plus a checked interpreter with a bounded branch loop; no native loader, no host execution |
| Threading/HLE | Raw host `CreateThread`/`WaitForSingleObject` and a raw-pointer HLE registry | A bounded guest scheduler and symbolic HLE dispatcher; unknown/host-required services fail closed |
| Controller | `victory-hle::modules::gameinput` contains real XInput/keyboard/mouse handling | A small native XInput boundary; no title action mapping or HID/PS5 support |
| Audio | `victory-hle::modules::audio` contains substantial WASAPI/audio-coprocessor work | A native winmm output sink; no title mixer/sample clock |
| Presentation | Native swap-chain and fence/present ordering | Title presentation policy, HDR/frame-generation pairing and displayed-60 validation |

## Validation

- Workspace: **224 tests passed, 1 ignored** (`cargo test --workspace --all-targets`):
  6 app, 17 core, 20 d3d12 (1 ignored), 18 gpu, 26 loader, 46 memory,
  2 platform, 61 runtime, 28 title-adapter.
- Execution smoke: 62 guest instructions, seven HLE calls, two guest threads,
  two executable-authored graphics records, exit code 42, and two native
  readbacks with 16,320 non-black pixels each. The guest-selected slots 1 and 0
  produce distinct whole-frame fingerprints (73 versus 185 unique colours) at
  identical tint. See [execution backend](EXECUTION_BACKEND.md) and the
  [legacy reuse audit](LEGACY_REUSE_AUDIT.md).
- Adapter tests cover format gating, exact uploads, DXBC bounds/overlap,
  command state, full mip readiness, index capacity, batch/barrier validation,
  generation reuse and synthetic console translation.
- Platform tests cover invalid audio formats and out-of-range controller slots.
- Generated GPU fixture:
  - 516 guest bytes mapped (RGBA8 and BC1 payloads);
  - 520-byte host DXBC container parsed, five parts;
  - 1,276-byte translated console DXIL;
  - BC1/BC3/BC7/RGBA16F/D32 accepted as native descriptors; BGRA rejected
    before a registry row is created;
  - four initial title identities → four registry handles, plus a fifth
    reused-generation handle;
  - RGBA8 340-byte and BC1 56-byte complete mip chains verified by COPY
    readback;
  - five barrier declarations and three draws; two distinct texture binds
    (RGBA8 and BC1) in the initial batch; 16,320 non-black samples, 335 unique
    colours, magenta marker;
  - index reclaimed after the graphics fence, same-generation recreation
    rejected; the new-generation token was registered, uploaded, barrier-
    declared and drawn through the real table/registry/renderer;
  - native XInput reported a zero-state device; native waveOut opened and
    accepted one silent frame;
  - three live registry resources and zero legacy duplicate allocations.
- Runtime harness re-run on the final binary: 3,000 frames at 1080p,
  29.709 FPS presented, avg 33.655 ms, P99 34.264 ms, P99.9 39.830 ms, max
  41.416 ms, **2 frames over 40 ms**, 0 over 50 ms, 0 gate-blocked frames.
  This corrects the earlier 0-over-40 claim; the presented path remains
  DWM-limited near 30 Hz.

Raw logs: `D:/VIctory-Reborn-evidence/2026-11-30-runtime/title-adapter-smoke.log`,
`execution-smoke-compat.log`, `execution-smoke.log` and
`runtime-1080p-30fps-3000-final.log`.

## What remains before an authorised title-screen smoke test

1. An authorised title executable and content path, plus build identification;
   none are present and `KNOWN_BUILDS` is empty.
2. A real guest-memory provider over the title's authorised mapping and page
   ownership, replacing the generated map.
3. A real command-capture adapter at the title's D3D12.X boundary, including
   resource creation/destruction, PSO/root state, copies, compute/indirect work
   and command ordering.
4. Array/planar/detiling support and title upload layouts; native sampled
   RGBA8/RGBA16F/BC1/BC3/BC7/D32 exist, but no depth attachment or array path.
5. A title pipeline builder that consumes translated DXIL and maps root
   signatures/descriptors to Reborn's bindless material path.
6. A title loader/HLE integration path and startup/menu presentation. The
   generated-executable instruction backend has bounded flags/branches, but it
   has no general SIMD, exceptions or real title image path yet.
7. Real title controller mapping and audio mixing/clock synchronization; native
   device boundaries exist but are not wired into a title session.
8. Frame-generation pairing (colour, depth, motion vectors, history) and
   presentation validation.

The generated fixture is ready to serve as the validation harness. The first
in-game milestone should be a title-screen smoke test, not gameplay.
