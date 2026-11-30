# CP32 — integrated texture and material path

The native scene can now draw generated mesh assets with actual sampled RGBA8
textures. Texture identity, shape, initialized mips, views and lifetime remain
in the unified registry; physical D3D12 resources/heaps remain in its provider.
No legacy backend is imported.

```powershell
cd reborn
cargo run --release -p victory-reborn -- --render-textured-scene --frames 10000 --grid 128
```

This is a hidden 512x512 generated scene, with native HLSL and FG disabled.
The development target is sustained 30 FPS native in representative gameplay
alongside Project 10GB. This scene cannot establish that gameplay target.

## Implemented path

- Typed declaration validates RGBA8 dimensions and mip counts without committing
  memory. Concurrent first materialisation retains one typed backing.
- The provider creates a placed 2D texture in a real default heap, retaining
  resource and heap until checked reclaim. Full-chain allocation precedes mip
  initialization. Progressive content loading is not sparse physical residency.
- Uploads use actual D3D12 subresource footprints, row pitch, per-mip barriers,
  CopyTextureRegion and reusable upload/readback buffers. Every non-padding
  texel row is compared after the producing graphics fence completes.
- Only verified mips are published as initialized. A draw exposes a contiguous
  initialized mip suffix through a generation-checked SRV and real point sampler.
  Descriptor and command references pin the texture through its read fence.
- Sixteen zones use eight immutable 128x128, eight-mip texture assets. Known
  asset pairs share a registry view. Each full texture contains 87,380 logical
  bytes (derived), independent of the device's aligned heap allocation.
- Textures refine coarse to fine. Readiness resolves through the live backing
  owner, including when a shared view was created before refinement completed.
  Shape/offset mismatches and stale generations are rejected. Reclaim clears
  initialized bits; repeated zone cycles upload and verify fresh generations.
- The application composes texture and geometry items in one native runtime
  frame. Streaming requests cause real texture transfers; geometry retirement
  also drives texture-view withdrawal and checked physical reclamation.
- Expected center-pixel colors include the selected mip, point-sampled checker
  texel and vertex tint. Checks therefore exercise sampling/material binding,
  rather than merely confirming a clear color.

Source: [texture upload and draw boundary](../crates/d3d12/src/scene/texture.rs),
[generated material assets](../apps/victory-reborn/src/scene_textures.rs),
[registry](../crates/memory/src/registry.rs),
[physical provider](../crates/d3d12/src/backing.rs).

## Scope and remaining integration

Validation passed 145 workspace tests, strict clippy, formatting and ten
repeated concurrency runs. The release binary passed textured smoke, flat
regression, 1,500 textured frames and 10,000 sustained textured frames. The
long run verified 1,672 mip uploads and all 10,000 rendered center pixels,
with 205 texture-view withdrawals and matching geometry lifecycle churn.
Registry peak/end stayed at 9,786,704 logical bytes; this is not process RAM.
Full accounting and evidence limits are in the machine report below.

This path supports one texture/SRV and point sampler per draw, RGBA8, one array
slice and zero-offset texture views. Uploads and draws use one synchronous
graphics queue. Dedicated asynchronous copy scheduling, multi-material scenes,
depth/index/constant bindings, genuine Xbox shader translation and title
integration remain unfinished. General GPU content-equality deduplication
remains fail-closed; known asset views are not that proof. Physical heaps are
released on reclaim, not retained in a GPU heap pool.

Device-wide idle and actual displayed/FG FPS stay unavailable. No game launch,
push, deploy, existing executable replacement or legacy backend modification.
See the [machine report](../../memory-investigation/reborn-textures-cp32.md)
for completed validation, raw evidence and accounting limits.
