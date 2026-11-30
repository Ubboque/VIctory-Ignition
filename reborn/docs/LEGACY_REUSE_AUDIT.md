# Legacy loader/HLE reuse audit

Date: 2026-11-30. Scope: the legacy `victory-loader`, `victory-hle`,
`victory-pe` and their relationship to the Reborn execution path. No title
binary, title content or deployed executable was opened, and no access control
was bypassed.

## Result in one paragraph

The legacy tree has useful **pure decoding and metadata** code, but it has no
portable CPU interpreter. Its loader maps x86-64 images into the Windows host
and executes them directly, and its HLE is a raw-pointer registry coupled to the
legacy GPU backend. Reborn therefore **copied and adapted exactly two legacy
components in this checkpoint**: the console-only instruction decoder and the
manifest metadata parser. It retained the already-reused pure `victory-pe`
reader and `victory-shader` translator. Loading, symbolic import binding, guest
threads, HLE dispatch and renderer ownership are **Reborn-native
implementations**, not copies of legacy modules; the legacy import and thread
interfaces supplied design evidence only. Two generated fixtures validate the
adapted pieces: the execution image runs 62 instructions through seven symbolic
HLE traps and two guest threads, while the console image executes `clzero`,
`rdpid` and `rdpru` and checks the resulting memory/register values through the
adapted legacy decoder.

## Inventory

| Legacy area | What it actually is | Decision |
|---|---|---|
| `victory-loader/src/prepare.rs` | PE image preparation, native mapping, host permission changes | **Do not link.** It is a host mapper, not a portable loader. Reborn keeps its bounded `GuestMemoryMap` loader and PE32+ validation. |
| `victory-loader/src/resolve.rs` | Pure `ImportResolver` trait with `Provenance` and host-address `Resolution` | **Adapt the concept, not the host-address type.** Reborn resolves `dll!symbol` to a symbolic `HleId` binding and fails closed on unknown imports. |
| `victory-loader/src/tls.rs` | Unsafe Windows TLS directory patching and executable stubs | **Do not link.** Reborn has no host TLS rewrite and does not execute generated stubs. |
| `victory-loader/src/thunks.rs`, `stacks.rs` | Host executable thunks and thread setup through Windows APIs | **Do not link.** Reborn uses tagged IAT values and a bounded guest scheduler. |
| `victory-loader/src/console_insn_decode.rs` | Pure, safe byte decoder for console-only Zen 2 instructions and SSE4a bit fields | **Reused and adapted** into `crates/loader/src/legacy_compat/console_insn.rs`. |
| `victory-hle/src/runtime.rs` manifest parser | Pure text parsing of `Game/TitleId`, `Game/StoreId`, storage size | **Reused and adapted** into `crates/loader/src/legacy_compat/manifest.rs`; no path following or file access. |
| `victory-hle/src/host.rs`, `registry.rs` | Raw function-pointer tables, Windows host imports, legacy host ABI | **Do not link.** Reborn's dispatcher is symbolic and bounded; host-required IDs fail closed. |
| `victory-hle/src/modules/*` | OS/API compatibility implementations tied to host pointers and the legacy runtime | **Not imported wholesale.** Individual pure constants/name catalogs may be candidates later; no module currently meets the pure boundary. |
| `victory-pe` | Pure read-only PE parser | **Already reused** by the Reborn loader and title adapter. |
| `victory-gpu` | Legacy GPU backend | **Out of scope and not imported.** Reborn keeps `UnifiedRegistry`, generation-safe handles and its independent D3D12 renderer. |

## What was actually reused

### Console instruction decoder

Source:
`crates/victory-loader/src/console_insn_decode.rs`

Adapted copy:
`crates/loader/src/legacy_compat/console_insn.rs`

The module is self-contained safe Rust over a byte slice. It decodes:

- `clzero` and its bounded loop form;
- `clwb`;
- `rdpid` and `rdpru`;
- `monitorx`, `mwaitx`;
- SSE4a `extrq`, `insertq` and the bit-field helpers.

The legacy implementation used the decode result in a native exception handler.
Reborn instead handles the result in its checked interpreter:

- `clzero` zeroes one 64-byte guest line; the loop form is capped at 1 MiB;
- `clwb`, `monitorx` and `mwaitx` are safe no-ops;
- `rdpru` returns the interpreter's monotonic instruction count;
- `rdpid` writes zero to the selected guest register;
- SSE4a bit fields operate on the interpreter's XMM register file;
- `ud2` is a hard error, not a silent step-over.

Validation: `execution::tests::reused_console_decoder_executes_console_only_instructions`
loads a generated PE32+ image whose entry writes a nonzero 64-byte pattern,
executes `clzero`, reads the line back, and checks `rdpid` is zero and `rdpru`
is nonzero before returning. It reports 16 guest instructions, three console
decodes and exit status zero; a decoder-only implementation exits nonzero. A
direct test also executes SSE4a `extrq`/`insertq` and the bounded `clzero`-loop
form. The module's own decoder tests were copied with it and pass.

### Manifest metadata parser

Source: `crates/victory-hle/src/runtime.rs`

Adapted copy: `crates/loader/src/legacy_compat/manifest.rs`

The adapted parser returns only `TitleManifest { title_id, store_id,
storage_bytes }`. It does not resolve a package path, open a file or authorise a
title. Entity decoding and nested paths are preserved. `GuestMachine::attach_manifest`
records the metadata on `TitleRuntime` and `ExecutionReport`, with a missing
title id rejected; it never grants content access. Validation:
`legacy_compat::manifest::tests::parses_metadata_without_following_paths`, the
machine metadata test, and the `execution_manifest` line emitted by
`--execution-smoke`.

### Import resolution

The legacy resolver's useful idea is explicit provenance: HLE, host or title
DLL, with a missing import represented distinctly. Reborn's
`crates/loader/src/image.rs` keeps that shape but makes it safe:

- `ImportResolver::resolve` returns `Option<ImportBinding>`;
- the only current binding is `ImportBinding::Hle(HleId)`;
- the IAT contains `HLE_BINDING_TAG | id`, never a host address;
- a missing import is a hard `MissingImport` load failure, not a silent stub.

This is a deliberate adaptation of the proven resolution model rather than a
copy of `resolve.rs`, whose `Resolution::Found { address: usize }` is a host
address by design.

## What was not reusable

### Executable loading

`prepare.rs` prepares an image for `LoadLibrary`-style native execution. It
relies on host memory permissions and matching x86-64 semantics. Reusing it
would bypass Reborn's safe guest boundary and would not work for console code
that depends on HLE services. Reborn's loader instead parses PE32+, maps
sections into guest memory, applies bounded relocations and binds imports
symbolically.

### CPU execution

There is no legacy interpreter or reusable emulator core. The legacy path is the
host CPU. Reborn's current interpreter is a correctness bootstrap built on
`iced-x86` decoding plus checked operand helpers. It now supports a bounded
branch loop, which is enough for fixture validation but not for sustained title
performance; see the measured evidence below.

### Threading

Legacy `victory-hle` calls Windows `CreateThread` and waits on host handles.
That is not portable and would give guest threads host-side lifetime and stack
ownership. Reborn uses `GuestScheduler` and `CpuContext`: a bounded guest stack,
explicit activation, explicit sentinel return, idempotent completed waits and a
single owner for each context.

### OS/HLE compatibility

The legacy HLE registry stores raw function pointers and is coupled to legacy
GPU/resource state. Importing it would create a second ownership model and make
the independent renderer depend on legacy host objects. Reborn keeps symbolic
HLE IDs and a bounded dispatcher. Host-required services fail closed until a
safe, explicit implementation exists.

## Preserved Reborn constraints

- `UnifiedRegistry` remains the single owner of GPU resource records and
  generations.
- The independent D3D12 renderer and `SceneRenderer` continue to own their
  descriptor heaps, pipelines, buffers and textures.
- Asynchronous COPY transfers, streaming and generation-safe handles are
  unchanged.
- No legacy GPU backend, legacy command list or legacy device is linked.
- The loader crate is `#![forbid(unsafe_code)]`.
- No unverified title binary is opened or executed.

## Validation

Commands run in `reborn/`:

```
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo run -p victory-reborn -- --execution-smoke
cargo run --release -p victory-reborn -- --execution-bench
```

Results:

- Workspace: **224 passed, 1 ignored** (6 app, 17 core, 20 d3d12 with 1
  ignored, 18 gpu, 26 loader, 46 memory, 2 platform, 61 runtime, 28
  title-adapter).
- Loader: 26 tests, including the copied decoder/manifest tests, semantic
  console fixture (including SSE4a execution and cache-line zeroing), the
  two-million-instruction loop and the existing PE/import/thread checks.
- Strict Clippy: clean with `-D warnings` across all targets and features.
- Execution smoke: 62 instructions, seven HLE calls, two threads, two
  guest-selected texture slots, exit code 42; native readback fingerprints
  differ (83 versus 185 unique colours) with identical tint.
- Console fixture: 16 instructions, three console decodes, semantic exit
  status zero, clean return.
- Throughput: 2,000,003 instructions in 127.716 ms release = **15,659,818
  instructions/s**, 63.86 ns/instruction; a repeat run measured 16,136,513.
  Debug: 2,889,782 instructions/s.

The throughput number is a self-authored loop, not title or gameplay
performance. At 30 Hz it leaves room for roughly 522,000–538,000 instructions
per frame, far below a sustained console workload. The conclusion is that the
current interpreter is appropriate for correctness, not for sustained
execution, and that no legacy CPU component improves that safely.

## Next safe adoption candidates

These remain candidates only if they can be isolated as pure code:

- pure XGameRuntime constants/name catalogs from `victory-hle/src/modules`;
- package/manifest field mapping beyond the three metadata fields currently
  adapted;
- import-name normalization tables that do not carry host addresses;
- reference semantics for title DLL layering, implemented behind Reborn's
  symbolic resolver.

Anything that requires raw pointers, Windows execution, the legacy GPU registry
or a second resource owner stays out.
