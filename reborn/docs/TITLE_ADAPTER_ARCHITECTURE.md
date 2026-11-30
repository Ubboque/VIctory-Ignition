# Title adapter architecture — reuse, rewrite and remaining gates

This checkpoint adds a title-facing adapter boundary beside the legacy runtime.
The legacy backend is a **reference only**: Reborn does not link it, modify it,
or create a second set of GPU resources. No title executable or data was opened
or launched.

The implemented boundary is `victory-reborn-title-adapter`:

- `format`: title descriptors to Reborn's conservative texture/buffer shape;
- `guest`: bounded guest ranges and copied upload payloads;
- `shader`: independent DXBC container parsing and native-part identification;
- `command`: validated create/upload/draw/destroy/present command semantics;
- `resources`: one title identity to one `ResourceHandle`, no duplicate backing.

The generated fixture connects those modules to the real `UnifiedRegistry`,
`D3dBackingProvider`, COPY queue, graphics queue, native swap chain and
`SceneRenderer`.

## Legacy reference audit

| Interface | Reusable from the legacy source | Must be rewritten in Reborn |
|---|---|---|
| Guest memory | Guest-address semantics, host-memory reads, read-only resource descriptions, page/range concepts from `victory-loader` and `victory-hle` | The authorised title mapping provider, sparse/page backing, bounds policy and adapter that exposes only declared ranges; no second allocation |
| Command translation | D3D12.X call ordering, descriptor/barrier semantics, draw/copy/present state machine from `victory-gpu` list/resource/queue modules | Capture at the title API boundary into typed Reborn commands; do not replay host D3D12 methods or retain legacy command lists |
| Resource descriptions | DXGI format numbers, texture dimensions/mips/array/sample fields and buffer classes from `victory-formats`/legacy resources | BCn, array/cube/depth/planar formats, detiling/swizzle, format reinterpretation, mip and subresource rules; current Reborn only accepts RGBA8 UNORM 2D |
| Resource lifetime | Fence serials, resource ownership, retirement-after-reader concepts | Single-owner registry records, transfer claims, publication gates and fence-safe retirement; legacy twin/host copies are not reusable |
| Shader containers | DXBC header/part table, `DXIL`/`ACCC`/`SHDR` identification, root/resource metadata concepts from `victory-shader` | GFX10/DXIL to host shader translation, resource binding mapping, pipeline-root layout and shader cache integration |
| Pipelines/descriptors | Root-parameter types, sampler/resource ranges, PSO/cache concepts | Bindless/tiered descriptor heaps, material pipeline layout, async promotion and Reborn pipeline ownership |
| Synchronization/queues | Fence ordering and queue-role concepts | Nonblocking COPY admission, bounded in-flight work, no synchronous submission in the title path; compute queue and title ordering remain |
| Loader/build identity | PE preparation, import resolution, build-hash lookup concepts from `victory-loader`/`victory-game` | Wiring an authorised title loader to Reborn; `KNOWN_BUILDS` is empty and no title image is present |
| Controller | Legacy input concepts and button mapping | A real XInput/raw-input/title backend; current fixture uses `SyntheticController` only |
| Audio | Legacy audio endpoint concepts | A real device graph, mixing, sample-clock synchronization and title submission; current fixture uses `NullAudioSink` only |
| Presentation | Native swap-chain and fence/present ordering | Title presentation policy, HDR/frame-generation pairing, history/motion vectors and the hidden-window verification limitation |

## Implemented interfaces

### Guest mapping

`GuestRange` is read through the `GuestMemory` trait, copies only its declared
bytes, rejects empty/unmapped/oversized ranges and never holds a borrowed slice
across registry or queue work. The fixture maps 460 bytes of generated vertex,
index and mip payloads.

### Command translation

`TitleCommand` and `TranslatedCommand` cover create, upload, draw, destroy and
present. The translator rejects duplicate IDs, unknown IDs, destroyed IDs,
wrong descriptor kinds, invalid mips, empty guest ranges and excessive draws.
It does not accept a title command without a live Reborn identity.

### Resource formats

The adapter maps a title texture descriptor to Reborn's `Texture2d` only when it
is a single-sample, non-array RGBA8 2D texture. BC1/BC3/BC7, BGRA, float, depth
and unknown formats are rejected before registry creation. This is intentionally
narrower than the legacy format table; accepting a format without a real upload
and render path would be a correctness bug.

### Shader containers

`parse_dxbc` independently checks the DXBC signature, declared total size,
part table, part bounds and digest, and identifies `DXIL`, `ACCC`, `SHDR` and
`SHEX` parts. It does not translate code. The fixture compiled the Reborn
pixel shader with `D3DCompile`; its 520-byte container has five parts and is
identified as a container. A title DXIL/native program still needs the real
translation path.

### Resource lifetimes

`ResourceTable` has one row per live title ID, each holding exactly one
`ResourceHandle`. The fixture creates three identities, uploads three resources
through verified COPY submissions, draws, destroys the index buffer only after
the draw's graphics fence, reclaims its 12 bytes, and confirms that the
translator refuses a later draw referencing the destroyed ID. There are no
legacy twin allocations or duplicate registrations.

## Validation

- Adapter unit tests: 15 passed (`cargo test -p victory-reborn-title-adapter`).
- Runtime-harness tests: 60 passed, including 10 repeated runs.
- Generated GPU fixture:
  - 520-byte shader container, five parts, `kind=container`;
  - 460 guest bytes mapped;
  - three title identities → three registry handles;
  - four verified texture mips plus vertex/index uploads;
  - one 1920×1080 Reborn draw, marker `[255, 0, 255, 255]`, 16,320 non-black
    coverage samples, 355 unique colours;
  - index destroyed/reclaimed after the graphics fence, then a later draw was
    rejected before binding;
  - two live resources remained after destruction, with zero duplicate title
    allocations.
- The existing runtime harness remains validated at 3,000 frames, 1080p,
  29.707 FPS presented, P99 34.342 ms, zero frames over 40 ms.

Raw adapter log: `D:/VIctory-Reborn-evidence/2026-11-30-runtime/title-adapter-smoke.log`.

## What remains before an authorised title-screen smoke test

1. An authorised title executable and content path, plus build identification;
   none are present and `KNOWN_BUILDS` is empty.
2. A real guest-memory provider over the title's authorised mapping and page
   ownership, replacing the generated map.
3. A real command capture adapter at the title's D3D12.X boundary, with
   resource creation/destruction and command ordering connected to Reborn.
4. BCn/array/depth/planar/detiling texture support and title upload layouts;
   the current backend accepts only RGBA8 2D.
5. GFX10/DXIL shader translation, root-signature/resource binding mapping and
   pipeline/PSO promotion.
6. A title loader/HLE integration path and startup/menu presentation; Reborn
   currently has no title launch route.
7. Real controller and audio backends with a shared clock.
8. Frame-generation pairing (colour, depth, motion vectors, history) and
   presentation validation; it is presently unavailable.

The first in-game milestone should be a title-screen smoke test, not gameplay.
It cannot be honestly scheduled until items 1–3 at minimum are supplied; the
generated adapter fixture is ready to serve as the validation harness.
