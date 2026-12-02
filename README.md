![VIctory Reborn: palm trees at sunset](docs/banner.webp)

# VIctory-NVIDIA: the optimised branch

This branch, `reborn-hybrid`, is the **optimised version of
[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)**: the same
compatibility layer, measured and tuned for NVIDIA RTX cards, with **two engines
in one tree** — the VIctory engine this line started from, extended here, and
**Reborn, a graphics engine written from scratch in this repository** (below).

## What we achieved

| | |
|---|---|
| Opening rooms | **mostly 26–30 frames a second rendered** (33–38 ms a frame), at 2560x1440, Series X and DLSS Quality, on an RTX 5070 12 GB |
| Frame generation | **2x to 6x** on top of that, switched and changed while playing; by Streamline's own count exactly 2, 4 and 6 frames shown for each one rendered |
| Frame rate | **The 30 frames a second were the title's own frame interval**, not the layer's limit: found and lifted, with the frame rate at the top of the picture |
| Shaders | **Everything the game draws translates**: mesh 8,765 of 8,765; vertex and pixel 12,550 of 12,592; compute 2,579 of 2,637 |
| Stability | **No device loss and no crash** in the measured runs |
| Playing it | The **F1 menu** and the **F3 panel** in every build, the frame-rate line, the water light fix, keyboard and mouse play with no pad (**E is the console Y**, the mouse looks around), the one-command launcher and the NVIDIA file fetcher — this branch's own code |
| Audio | **An XMA voice whose read position is inside a frame resumes at the next**; a DSP convolution response is named in the log and can be dumped; a stream can be passed through dry |

The full list, with the run behind each line, is under
[What this fork brings](#what-this-fork-brings). Every line here was measured
on this PC; none of it is a forecast.

## Minimum specs

For the game — the layer the title runs through. These are the requirements the
runtime documents; the GPU figure is the one this build was tested on. The test
PC has more memory than the 32 GB required (see
[Where it stands](#where-it-stands)), and none of this is a promise.

| | Minimum | Notes |
|---|---|---|
| Windows | **Windows 10 or 11, 64-bit** | Windows 10 needs Microsoft's newer D3D12 runtime for shader model 6.6; the first start offers to fetch it (`D3D12Core.dll`, about 22 MB) |
| CPU | **x86-64 with AVX2** | |
| Memory | **32 GB of RAM** | the window scene commits about 18 GB, and host RAM, not VRAM, is the binding constraint |
| GPU | **NVIDIA GeForce RTX**, Direct3D 12 with **shader model 6.6 and mesh shaders**, 12 GB of VRAM, a recent driver | 12 GB is what was tested (an RTX 5070); less is untested. DLSS frame generation needs an RTX 40 or later (more than 2x: an RTX 50), or AMD's FSR 3 DLLs for 2x on an RTX 20/30 |
| Storage | **an SSD**, and **your own dump** of the title's Xbox Series build v1.0.2.1 | the folder with `game_scarlett_master.exe`; the dump, plus about 100 MB for NVIDIA's and AMD's run-time files, and `%LOCALAPPDATA%\victory` for derived caches (hundreds of MB) |
| To build it | [Rust](https://rustup.rs) (pinned by `rust-toolchain.toml`) and the Visual Studio Build Tools with "Desktop development with C++" | a release build takes about 4–5 minutes on this PC |

Reborn, the engine built from scratch, needs **Windows x64 with Direct3D 12**
and reads no game files. It has only been run on one machine — an i5-12400F,
16 GB of RAM and an RTX 3060 12 GB — so those are the tested figures, not a
measured floor.

## The graphics engine, written from scratch: Reborn

`reborn/` is a **second engine, written from scratch** in this repository: its
own Rust workspace (`victory-reborn-core`, `-memory`, `-gpu`, `-d3d12`,
`-runtime`), with its own resource registry, bounded streaming planner, D3D12
backend, native-HLSL renderer and generated mesh/frame loop. **It imports no
legacy GPU backend**; the old workspace and the deployed executable are
untouched, and it is not part of the main build — it is built and tested on its
own (`cd reborn`, then `cargo test --workspace --all-targets`).

What it has achieved, measured:

- **259 workspace tests pass** (3 ignored), and clippy is clean with
  `-D warnings` across all targets (the legacy-reuse checkpoint).
- **Four hardware runs rendered and showed the right pixel on every frame**:
  900 frames at grid 128 (twice), 900 at grid 256, and 3,000 frames extended.
- **26,000 generated HLSL variants and pipelines** were compiled, bound and
  executed: the 1080p Extreme baseline was **258.0 frames a second (3.875 ms)**,
  and with all 26,000 warm it was **207.5 (4.819 ms)** (CP34).
- Its cached CPU backend ran a two-million-instruction loop at
  **129.8–141.1M instructions a second**, against **9.4–9.6M/s** for the
  interpreter (CP40).
- The integrated boot fixture reaches **Level 5 — the first
  application-generated frame presented — at 30.2 frames a second** over 120
  frames (P50 33.330 ms, P99 33.977 ms) (CP40).

What it still needs:

- **The game, at entry.** **575 unsupported imports across 68 modules** block
  the title before its code runs, so no game frame, menu or interactive
  session is claimed (CP42).
- **The launch path.** No companion-DLL loader, no D3D12.X command and asset
  translation, no guest TLS callbacks and not the full AVX/SSE4 surface yet;
  `--launch` reports `frame_presented=false` rather than claiming a frame
  (CP41).
- **The renderer.** Index, texture and constant bindings beyond today's
  full-size, zero-offset ones; broader scene, depth and material support;
  asynchronous transfers with more than one frame in flight; a GPU
  content-equality proof; and real upscaling (Streamline or FSR) attached.
- **The frame loop.** Frame generation is unattached, the hidden Present path
  is compositor-paced near 30 Hz, and displayed FPS and the Project 10GB gate
  are not claimed from it.
- **The CPU.** The interpreter and block cache are a correctness path first;
  a sustained console workload is still ahead (the audit puts the interpreter
  at about 522,000–538,000 instructions per 30 Hz frame of room).

What was reused from the legacy tree, and what was deliberately not, is in
[the reuse audit](reborn/docs/LEGACY_REUSE_AUDIT.md): only the console
instruction decoder and the manifest parser were adapted; loading, symbolic
imports, guest threads, HLE dispatch and the renderer are Reborn's own.

> **Reporting a problem?** Please attach **both** logs from the run that went
> wrong. Without them we can only guess. Paste `%LOCALAPPDATA%` into the address
> bar of File Explorer to get there.
>
> 1. **The play log**, in `%LOCALAPPDATA%\victory\logs\`: the newest
>    `victory-nvidia-play-<date>-<time>-<number>.log` (from `victory.exe`) or
>    `victory-nvidia-<date>-<time>.log` (from the script launcher). The window
>    shows its path at the start, on the line `Log: ...`.
> 2. **The crash log**: `%LOCALAPPDATA%\VIctory\data\7952987A\crashes.log`, and,
>    if there is one from that run, the newest `victory-<date>-<time>-<number>.crash.log`
>    in `%LOCALAPPDATA%\VIctory\data\7952987A\temp\`.
>
> Also say which GPU, Windows version (10 or 11) and release you used.

## Frame generation: what your card supports

| Your card | Frame generation | Limits |
| --- | --- | --- |
| GeForce RTX 40 and RTX 50 | **DLSS frame generation** | 2x on RTX 40; more than 2x (up to 6x) needs an RTX 50 |
| GeForce RTX 20 and RTX 30 | **AMD FSR 3 frame generation** (DLSS frame generation needs an RTX 40 or later) | **2x at most**. DLSS upscaling still works on these cards, so the Series X profile is fine |
| Other cards (no DLSS) | **AMD FSR 3 frame generation** | **2x at most, Series S profile only** (F1 menu, CONSOLE): without DLSS the game's own upscaler, which FSR 3 needs, only takes the Series S sizes. Not tested here |

- **At every start the game tells you** which one your card runs, and why
  not if it can't, at the top of the picture for the first 30 seconds (and
  in the console window).
- **F1 menu, FRAME GEN TYPE**: AUTO (DLSS where the card has it, else FSR 3),
  DLSS, or FSR 3 (also on an RTX 40/50, if you prefer it). FRAME GENERATION
  switches it off or on.
- FSR 3 needs AMD's FidelityFX DLLs (`amd_fidelityfx_loader_dx12.dll` and
  `amd_fidelityfx_framegeneration_dx12.dll`, about 30 MB). They are AMD's and
  not part of this program. On a card without DLSS frame generation (or with
  FSR 3 chosen in F1) the first start of `victory.exe` asks once whether to
  download them from AMD's own GitHub (the FidelityFX SDK);
  `victory.exe get-fsr` does it later, and `Get-AMD-FSR.cmd` does it for the
  script launcher. Each file is checked against the copy this fork was tested
  with, and only loaded with AMD's valid signature. A `fidelityfx` folder next
  to `victory.exe`, or `VICTORY_FIDELITYFX_DIR`, works too.

## Quick start: how to run it

**Running the exe**

There is no prebuilt release of this fork: `victory.exe` is built from this tree
(under [Build it](#build-it), a few minutes) and never committed — the
[asset policy](docs/asset-policy.md) forbids binaries.

1. Put the built `victory.exe` into the folder of **your own dump** of the
   title's Xbox Series build v1.0.2.1, next to `game_scarlett_master.exe`.
2. Double-click it. Windows may say the publisher is unknown (the file is not
   signed): "More info", then "Run anyway".

- The first start asks once whether to download NVIDIA's DLSS and frame
  generation files (about 70 MB) from NVIDIA's own GitHub. They are NVIDIA's
  and are not part of this program; say no and the game still runs, with its
  own upscaling and no frame generation.
- Settings, saves, caches, logs and NVIDIA's and AMD's files are kept under
  `%LOCALAPPDATA%\victory`. The one exception is on Windows 10. Its own Direct3D 12
  stops at shader model 6.5, and the game's translated shaders need 6.6. Without
  6.6 the game shows a black screen and closes within seconds. So the first start
  there offers to fetch Microsoft's newer Direct3D 12 runtime (the D3D12 Agility
  SDK, `D3D12Core.dll`, about 22 MB from nuget.org). It goes into a `D3D12`
  folder beside `victory.exe`. `victory.exe get-d3d12` does the same by hand.
  The file is checked against Microsoft's signature and the tested SHA-256.
  Windows 11 keeps using its own runtime.
- What it needs is in [Minimum specs](#minimum-specs). This repository and its
  releases contain no game files.
- **The first start of each new version restarts by itself once.** A new
  `victory.exe` runs at about 14 fps on its first start, and normally from then
  on. So the first start plays about 20 seconds, says so at the top of the
  picture, and starts the game again. It doesn't happen again for that version
  (a mark is kept in `%LOCALAPPDATA%\victory\warmed`).
- RTX 20 and 30 cards can try DLSS frame generation with the
  [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) mod (not ours, and
  not tested with this fork, which was only run on an RTX 50). It is an option,
  off by default: **F1, MFG UNLOCKER, ON**, then restart. On, the next start
  downloads it by itself from the mod's own GitHub release (v1.7.2, about 5 MB,
  checked against the SHA-256 its author published) into
  `%LOCALAPPDATA%\victory\mfg-unlocker`, and every start loads it. Nothing is
  renamed or copied. On an RTX 20 or 30 the first start also asks once (No unless
  you type y). `victory.exe get-mfg` downloads it by hand. The mod writes its own
  `RTXMFG-...` logs and settings beside `victory.exe`, and Backspace opens its
  menu. The start's notice says "UNLOCKED BY A MOD" and the log says it was
  loaded. If the game crashes or frame generation fails, turn it off in F1 (or
  add `VICTORY_MFG_UNLOCKER=` to `%LOCALAPPDATA%\victory\victory-settings.txt`).
  FSR 3 frame generation (2x) is the supported way on those cards. A
  `winmm.dll` copy of the mod beside `victory.exe` still works too.

**In the game**

- **F1** brings up the settings menu (arrow keys pick and change, Enter does
  it): DLSS, frame generation, frame rate cap and more.
- **F3** shows the stats panel (frame rate, frame generation, draws, GPU and
  memory numbers).
- **With no pad connected**, the keyboard and mouse play it: W A S D and
  I J K L are the sticks, arrows the D-pad, Enter, Backspace and X are
  A, B and X, **E is Y**, R and Q the shoulders, Z and C the triggers,
  F and H the stick clicks, and Esc and Tab Menu and View. The mouse looks
  around; `VICTORY_MOUSE_LOOK=0` turns that off, `=2` looks twice as fast.

**Building it yourself instead**

Install [Rust](https://rustup.rs) and the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
with "Desktop development with C++", then from the root of this repository, in
PowerShell:

```powershell
.\Get-NVIDIA-DLSS.cmd
powershell -ExecutionPolicy Bypass -File scripts\play-nvidia.ps1 -Exe 'D:\Games\MyDump\game_scarlett_master.exe'
```

Put the path to **your** `game_scarlett_master.exe` in the last line. The first start builds the layer, which takes a few minutes.

Options, requirements in full and the details are under
[How to run it](#how-to-run-it).

## Build it

Both halves build with Rust (the toolchain is pinned in `rust-toolchain.toml`)
and the Visual Studio Build Tools with "Desktop development with C++".

### `victory.exe` — the layer the game runs through

```powershell
cargo build --release --locked -p victory     # target\release\victory.exe
cargo build --profile diag -p victory --features diagnostics  # target\diag\victory.exe: the F3 extras and the debugging aids
```

Run it on **your own dump** (the folder with `game_scarlett_master.exe`):

```powershell
target\release\victory.exe run "D:\Games\MyDump\game_scarlett_master.exe" --execute
```

or through the script launcher, which applies the F1 menu's saved settings and
fetches NVIDIA's files if needed:

```powershell
.\Get-NVIDIA-DLSS.cmd                        # once: about 70 MB from NVIDIA
scripts\play-nvidia.ps1 -Exe 'D:\Games\MyDump\game_scarlett_master.exe'
```

`Play-VIctory.cmd` runs the built exe from a double-click, preferring a
`victory-3d-rtx-pareto-residency.exe` beside it when there is one. It needs
`VICTORY_GAME_DIR` set, or a `GTA6.Xbox.v1.0.2.1` folder beside it with the dump.

`cargo test --workspace` needs no game data. The exe is git-ignored (`/target/`)
and never committed: the [asset policy](docs/asset-policy.md) forbids binaries.

### Reborn — the engine built from scratch

Reborn is a workspace of its own under `reborn/` with its own `Cargo.lock`; the
main workspace excludes it. Build, test and lint it from that folder:

```powershell
cd reborn
cargo build --release -p victory-reborn        # target\release\victory-reborn.exe
cargo test --workspace --all-targets           # 259 passed, 3 ignored
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

It reads no game files. Its entry points are generated scenes, run from
`reborn/`; they open a hidden window and need a Direct3D 12 device. The numbers
above are the runs recorded in [reborn/README.md](reborn/README.md):

```powershell
# a textured, streamed mesh scene, pixel-checked on every frame
cargo run --release -p victory-reborn -- --render-textured-scene --frames 1500 --grid 128

# 26,000 generated HLSL variants, cold then warm
cargo run --release -p victory-reborn -- --stress-benchmark --shader-count 26000

# the cached CPU backend against the interpreter on a two-million-instruction loop
cargo run --release -p victory-reborn -- --execution-bench
```

The title path is `victory-reborn.exe --launch <application.exe>
--authorised-sha256 <64-hex-digest>`: it verifies the exact image, reviews
every import, loads it, creates one persistent D3D12 session and runs the entry
through the cached CPU. Until the pieces above are in, it reports
`frame_presented=false` rather than claiming a title frame.

> `reborn/` is not in the release build and nothing there is deployed.

The optimised line of
[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA), itself a
fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer
that runs an Xbox Series title natively on Windows from files **you** supply,
measured and tuned for **NVIDIA RTX** cards.

> **This repository contains no game files, code or assets.** You need your
> own legally obtained copy of the title. It is not affiliated with or endorsed
> by the title's developer or publisher, nor by NVIDIA. See
> [docs/asset-policy.md](docs/asset-policy.md).

## Built from many projects, and from running every one of them

This repository did not come from one place, and the base it stands on today
is the end of a long comparison, not the start of the work. Over several weeks
we built, ran and measured a dozen forks and layers for the same title on the
same NVIDIA PC (the table below names them and what each one gave), ending with
foxhound. The upstream VIctory page itself no longer loads (a takedown), so the
build steps above use this repository's own tree. On each project we found what
stopped it on an RTX card, fixed or worked
around it, measured the result, and carried what we learned to the next. Every
pull request sent here was built and run on the same card before it was merged.
No single project got here alone, and choosing the base that runs best was
only one result of that work.

### Where it came from, and what each one gave

| Project | What came from it |
|---|---|
| [foxhound](https://github.com/readmet3xt-lab/foxhound) | the base since 2026-11-26 (`02fc18a`, GPL-3.0-or-later): the Series X profile at 2560x1440, DLSS and frame generation through Streamline, the light estimate in place of ray tracing, fewer stalls at scene cuts |
| [VIctory](https://github.com/Marvisak/VIctory) | the loader, the runtime services, the Direct3D 12 backend and the shader recompiler this line started from |
| [fxceless/victory-fork](https://github.com/fxceless/victory-fork) | the interface plane and the face network (PRs 1189 and 927), and the debugging switches its README documents |
| [codec-d/cool_fox](https://github.com/codec-d/cool_fox) | the renderer whose ray-tracing structure builder runs here; the draws it dropped went from thousands a frame to one |
| [avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX), [Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD), [DexNom/VIctory](https://github.com/DexNom/VIctory), Leonida, Neptune, Kelvaroq's fork, [xcl](https://github.com/ivall/xcl) | compared and measured on the same card; xcl (GPL-2.0-only) was the reference for how the same title behaves under another layer, and its lessons were written anew here |
| [myokex/victory-amd](https://github.com/myokex/victory-amd) | the page guard over every view of a memory page (its `c6dc4d8`), which adapts PR #115 by Spexivus, joroyt's correction and part of VIctory #1122 by tightfall |
| AnyXboxX's VIctory copy | the DualSense (PS5 pad) HID reading in `modules/gameinput/dualsense.rs` |
| NVIDIA Streamline, DLSS and Reflex | loaded at run time from NVIDIA's own files, under NVIDIA's licences; nothing of NVIDIA's is needed to build |
| AMD FidelityFX | the FSR 3 frame-generation DLLs, loaded at run time for cards without DLSS frame generation |
| [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker) | the optional MFG unlocker (off by default), downloaded from its own release when switched on |

### What this fork brings

Not one fix but a long line of them: days of work, much of it around the clock,
across every one of those codebases, more than 300 measured runs on the same
RTX PC, and each fault chased towards its cause before the next build. In rendering, in
speed, in the picture and in simply being able to play it:

**Rendering fixes**

- **Draws no longer skipped on NVIDIA.** NVIDIA caps the view heap below what
  the title asks for; thousands of draws a frame were dropped, the screen
  rarely updated and the character jumped from place to place. The pool of
  descriptor slots was reworked until almost none were.
- **Menus, loading screens and subtitles on Series S**, black until then (the
  interface plane laid over the game), and **faces that move** (their network
  carried through as integers): ported from fxceless's pull requests 1189 and
  927 and made to work on this card.
- **The intro video without flicker**: its frames came out of order.
- **Black blobs gone**: a single bad number from a shader, spread by blur and
  the upscaler into patches on faces and in the air, is caught where it is
  written.
- **White, hazy rooms explained and tamed**: the title's ray tracing was
  running with its structure builder off, so every ray missed. Which passes
  can be left out without filling the picture with rainbow glitter was worked
  out pass by pass.
- **The ray-tracing structure builder running on NVIDIA**, on CGBJ's renderer:
  the draws dropped for it went from thousands a frame to one.
- **White-outs with black holes further into the game** followed up in frames
  captured in play: thousands of draws a frame were being dropped there for
  that same missing structure.

**Speed**

- **Memory compares moved to the card**: 11 to about 22 frames a second on the
  base of the time.
- **Settings measured, not guessed**: one switch at a time, on the same scene,
  run after run.
- **The base itself chosen by measurement**: the same rooms went from 15-17
  frames a second to 26-30, at a higher resolution.
- **The 30 frames a second were the title's own frame interval**, not the
  layer's limit: found, and lifted.

**Picture and frames**

- **DLSS in place of the title's upscaler**, with its model and mode to choose.
- **DLSS frame generation with up to six frames shown for each one rendered**,
  switched and changed while playing, without a restart (foxhound's is 2x, set
  at the start). By Streamline's own count it shows exactly 2, 4 and 6.
- **Why frame generation showed nothing on a full 12 GB card**, found and
  fixed: the card's memory is now shared out so that it has room.
- **The frame rate at the top left of the picture**: frames rendered a second
  and, with frame generation, frames shown (`FPS: 28.4  FG: 170.4`).

**Playing it**

- **The F1 settings menu**, in every build: DLSS, frame generation, frame rate
  cap, console profile, picture size, the light estimates and the main speed
  switches, saved to `victory-settings.txt` and applied at the next start
  ("SAVE AND RESTART NOW" does that for you; lines marked LIVE change at once).
- **The F3 stats panel**, in every build: frame rate and frame time, frames
  shown with frame generation, draws, how busy the GPU and the submitting
  thread are, copies, RAM and VRAM. The menu switches it too.
- **Open water with its own light.** The two tiled water transmission programs
  run by default again. Leaving them out left their transmission UAV at zero,
  so steep-angle water went black when the sky's Fresnel reflection faded.
  Their wave-wide form is slower; the Wave32 tile-list slot overwrite that
  left dark rectangles is corrected on 32-lane hosts by
  `emit/water_tile_slots.rs` (`VICTORY_WATER_TILE_SLOTS=0` gives the old code).
  `VICTORY_WATER_LIGHT=0` restores the old omission for a performance
  experiment only.
- **One command to play**: the launcher builds the layer the first time and
  applies what the menu saved.
- **`Get-NVIDIA-DLSS.cmd`**: the eight NVIDIA files that are loaded, about
  70 MB, taken out of NVIDIA's 263 MB release without downloading the rest.
  NVIDIA's licence does not let a repository carry them, so they come from
  NVIDIA.

**Tested, not assumed**

- Every pull request sent here was read line by line and, where it touched the
  game, built and run on this card before it was merged: ten so far.

Where each of these is today: this fork's own code in this tree is the F1
menu, the stats panel in every build, the water light switch, frame
generation from 2x to 6x with its live switching and memory handling, the
lifted frame rate cap, the frame rate line, the launcher and the NVIDIA file
fetcher. The foxhound line carries the descriptor slots, the
compares on the card, the interface plane and the face network in its own
form. The black-blob scrub, the graphics card picker and the ray-tracing
builder path are in this repository's history, and come over as this base
turns out to need them.

### The base since 2026-11-26: foxhound

On 2026-11-26 this fork moved onto
[readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound)
(`02fc18a`, GPL-3.0-or-later). On the same PC it ran the same rooms at close to
twice the frame rate of what this fork had, at a higher resolution, so its
tree is now this one's, with its history kept, and this fork's own additions
are on top. What foxhound is and how it got there is in its own README, kept as
[docs/README-foxhound.md](docs/README-foxhound.md); its measurements are in
[docs/findings.md](docs/findings.md).

What foxhound brings:

- the Series X profile at a native 2560x1440;
- DLSS Super Resolution and DLSS Frame Generation through NVIDIA Streamline,
  loaded when the game runs (nothing of NVIDIA's is needed to build);
- an estimate of indirect light and of reflections in place of the title's ray
  tracing, and fewer stalls at scene cuts.

What this fork has on top of it is under
[What this fork brings](#what-this-fork-brings) above.

## Where it stands

Tested on one PC: Windows 11, Ryzen 7 9800X3D, 64 GB RAM, **GeForce RTX 5070
12 GB**; the title's Xbox Series build v1.0.2.1, Series X profile, 2560x1440
output, DLSS Quality. Frame rates are the layer's own count, in the opening
rooms.

| | |
|---|---|
| Opening rooms | mostly 26-30 frames a second rendered (33-38 ms a frame) |
| Frame generation | 2x to 6x on top of that: by Streamline's own count, exactly 2, 4 and 6 frames shown for each one rendered |
| Device losses, crashes | none in the measured runs |
| Before this base (Series S, 720p to 1080p by DLSS) | 15-17 frames a second in the same rooms |

foxhound's own measurements, on an RTX 4070 SUPER, are in its README.

What is known to be wrong:

- **No ray tracing.** The title's own is off (`VICTORY_BVH_BUILDER=1`, or the
  menu's RAY TRACING, turns it on: slow and with a broken picture on this
  base). An estimate stands in for indirect light and reflections.
- **Frame generation needs room in the card's memory.** The layer fills the
  card with textures up to its budget; with frame generation on from the start
  the launcher holds a fifth of the budget back (a little less while it is only
  ready), so a few more textures can come late. Switched on from the menu on a
  full 12 GB card it can still say that memory is past the budget; it then
  runs, perhaps unevenly.
- **Frames are only generated while the game's window has the focus**, and
  about a second passes after a change before they come.
- **The first run of every new build stutters** while the driver compiles
  pipelines (foxhound's README, *Warming up*, says how to make them ahead).
- "SAVE AND RESTART NOW" can leave the old game's process behind without a
  window; it goes when the PC restarts.
- What foxhound lists as wrong (the heat-haze pass left out, hitches in
  cutscenes) applies here too.

## How to run it

What it needs is under [Minimum specs](#minimum-specs). For running it, you
also need **your own dump** of the title's Xbox Series build v1.0.2.1 (the
folder with `game_scarlett_master.exe`), and for frame generation an RTX 40 or
later (RTX 50 for more than 2x) with hardware-accelerated GPU scheduling on.

From the root of this repository:

```powershell
copy victory.example.toml victory.toml      # then set game_dir to your dump's folder, outside this one
.\Get-NVIDIA-DLSS.cmd                        # once: NVIDIA's DLSS and frame generation files, about 70 MB
scripts\play-nvidia.ps1 -Exe 'D:\Games\MyDump\game_scarlett_master.exe'
```

The first start builds the layer (a few minutes). `Get-NVIDIA-DLSS.cmd` gets
NVIDIA's files from
[NVIDIA-RTX/Streamline](https://github.com/NVIDIA-RTX/Streamline) into
`nvidia-sdk\` (git-ignored). They are NVIDIA's, under NVIDIA's licences, which
are saved beside them; this repository does not carry them and may not. Nothing
is downloaded unless you run that file; `VICTORY_STREAMLINE_DIR` names another
folder if you have the Streamline SDK already.

`scripts\play-nvidia.ps1` is `scripts\play-foxhound.ps1` under the name this
fork has always had; its options:

| Option | What |
|---|---|
| *(none)* | Series X profile, 2560x1440, DLSS Quality, no frame rate cap, frame generation ready but off |
| `-FrameGen`, `-FrameGenX 4` | frame generation on from the start, 2 to 6 frames shown for each one rendered |
| `-Dlss off` / `dlaa` / `balanced` / `performance` | the title's own upscaling, or another DLSS mode |
| `-Fps 60` | a frame rate cap (30 is the title's own) |
| `-SeriesS` | the Series S profile: 1280x720 inside, faster, softer |
| `-Res 1080to1440` / `4k` | scene at 1080p upscaled by the title / the stock 3840x2160 output |
| `-NoFrameGenReady` | frame generation only with `-FrameGen` (it is otherwise made ready at every start, so the menu can switch it) |
| `-FgType auto` / `dlss` / `fsr` | which frame generation (see the top of this page); FSR 3's DLLs from `VICTORY_FIDELITYFX_DIR`, else `amd-sdk\FidelityFX\bin` here |
| `-Build diag` | the diagnostics build (slower; captures, timelines, recording time in the F3 panel) |
| `-More @{VICTORY_X='1'}` | add or override any switch |

What the F1 menu saved (`victory-settings.txt`) goes over these at every start;
delete that file to go back to them. Full screen: start the game, then run
`.\scripts\fullscreen.ps1` in another window. Logs go to
`%LOCALAPPDATA%\victory\logs`, saves to `%LOCALAPPDATA%\victory\data`.

## How it works, and the findings

- [docs/README-foxhound.md](docs/README-foxhound.md): foxhound's own README
  (set-up by hand, warming up, its switches).
- [docs/architecture.md](docs/architecture.md): the layer's parts.
- [docs/findings.md](docs/findings.md): measurements behind the choices.
- [docs/dlss.md](docs/dlss.md): DLSS and Frame Generation.
- [docs/fork-ray-tracing.md](docs/fork-ray-tracing.md): the title's ray tracing
  and the light estimate.
- [docs/asset-policy.md](docs/asset-policy.md): what may and may not be in this
  repository.

## Credits

A tree of other people's work with a little on top; the history is kept.

- **[foxhound](https://github.com/readmet3xt-lab/foxhound)** by
  readmet3xt-lab: the base of this fork since 2026-11-26, and through it:
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**,
  **[avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)**,
  **[codec-d/cool_fox](https://github.com/codec-d/cool_fox)**,
  **[DexNom/VIctory](https://github.com/DexNom/VIctory)**,
  **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**
  and the others foxhound's README names.
- Everyone who sent pull requests to this fork before the move; that work is
  in the history, on the branch that was `main` until then.
- NVIDIA Streamline, DLSS and Reflex are NVIDIA's; they are loaded at run time
  from a folder you supply.
- Much of this fork's code was written with
  [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory and foxhound. See [LICENSE](LICENSE); the one file
that is not covered is named in [docs/asset-policy.md](docs/asset-policy.md).
