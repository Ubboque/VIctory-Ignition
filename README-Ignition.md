# 🔥 Victory-Ignition

**Less stuttering. Smarter streaming. Better performance.**

Victory-Ignition is an experimental, performance-focused fork of Victory-NVIDIA, designed to improve resource management, rendering efficiency and frame pacing on consumer-grade hardware.

The project focuses on making the compatibility layer more efficient, particularly for systems with limited RAM and mid-range NVIDIA GPUs.

## 🚀 Key Features

- **Predictive Resource Streaming** — Uses position, direction and velocity to anticipate upcoming zones and prepare resources in the background.
- **Dynamic Resource Unloading** — Reclaims resources from inactive areas when safe.
- **Memory Optimisation** — Reduces unnecessary allocations, resource retention and memory pressure.
- **Improved Loading System** — Prepares rendering resources during loading transitions.
- **Asynchronous GPU Resource Management** — Reduces unnecessary blocking operations.
- **Reduced CPU Lock Contention** — Improves parallel resource processing.
- **GPU-Accelerated Texture Detiling** — Offloads supported texture conversion workloads to the GPU.
- **Shader and Pipeline Optimisation** — Improves compilation scheduling and cache utilisation.
- **Detailed Performance Telemetry** — Helps identify CPU, GPU, memory and synchronisation bottlenecks.

## 🧰 Build from source

Build the launcher before you touch the game dump. No game files are required to compile. Full step-by-step instructions are in [BUILD.md](BUILD.md).

Prerequisites: Windows x64, Git, Rustup, and Visual Studio Build Tools with **Desktop development with C++**, MSVC v143 and the Windows 11 SDK. The repo pins Rust `1.98.1` in `rust-toolchain.toml`.

```powershell
git clone https://github.com/Ubboque/VIctory-Ignition.git
cd VIctory-Ignition
cargo build --locked --profile diag -p victory --features diagnostics
```

Output:

```powershell
.\target\diag\victory.exe
```

Verify the hash:

```powershell
Get-FileHash .\target\diag\victory.exe -Algorithm SHA256
```

Committed candidate hash:

```text
E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146
```

Tests:

```powershell
cargo test -p victory-gpu --lib --features diagnostics --quiet
cargo test -p victory --quiet
```

For a plain release build:

```powershell
cargo build --locked --release -p victory
```

Leave the untouched game dump and deployed rollback alone until you intentionally decide to test a candidate. See [BUILD.md](BUILD.md#6-before-you-touch-the-untouched-game-dump) for the safety steps.

## 🖥️ Primary Development Hardware

| Component | Specification |
|---|---|
| CPU | Intel Core i5-12400F |
| GPU | NVIDIA GeForce RTX 3060 12GB |
| RAM | 16GB DDR4 |
| OS | Windows |

Development prioritises accessible consumer hardware rather than relying exclusively on high-end systems.

## 📊 Performance Goals

- Consistent 15 native FPS as an initial milestone.
- Long-term target of 30 native FPS.
- Reduced streaming-related freezes.
- Improved 1% lows and P95 frame times.
- Lower RAM and VRAM usage.
- Responsive menus and seamless transitions.
- Improved rendering accuracy.

These are development targets, not guaranteed performance figures.

## 🛠️ Development Status

**Early development — experimental.**

Ignition is actively being developed and is not currently considered a stable release.

Initial shader compilation may temporarily affect performance and rendering quality. Improvements have been observed in resource streaming and synchronisation overhead, but further validation is required.

## 📋 Roadmap

- [x] Predictive zone-based streaming
- [x] Asynchronous resource residency
- [x] GPU texture detiling
- [x] Reduced descriptor lock contention
- [x] Initial loading-readiness system
- [ ] Further CPU submission optimisation
- [ ] Reduced GPU fence contention
- [ ] Seamless menu transitions
- [ ] Complete loading-readiness validation
- [ ] Improved water and reflection rendering
- [ ] Improved frame-generation stability
- [ ] Consistent 15 native FPS
- [ ] Consistent 30 native FPS
- [ ] Wider hardware compatibility testing
- [ ] First stable release

## ⚠️ Known Issues

- Performance varies significantly depending on scene complexity.
- Initial shader and pipeline compilation can cause temporary rendering issues.
- Some lighting, reflections and materials may render incorrectly.
- Demanding workloads can still cause frame-time spikes.
- Memory usage requires further optimisation.
- Frame-generation artefacts may occur.

## 💡 Project Philosophy

Ignition prioritises consistency over inflated FPS figures.

Higher average FPS means little if the experience is interrupted by frequent freezes, excessive memory usage or incomplete rendering.

The goal is to deliver a smoother, more efficient and more accessible compatibility layer through measurable engineering improvements.

## 🤝 Credits

Built upon the work of the original Victory and Victory-NVIDIA developers and contributors.

Ignition extends their work with additional performance, streaming and memory-management improvements.

## 📜 Licence and Disclaimer

Victory-Ignition is an independent experimental compatibility-layer project and is not affiliated with Microsoft, NVIDIA, Rockstar Games or Take-Two Interactive.

This project is intended to contain only authorised compatibility-layer source code. No proprietary game files, leaked SDKs or copyrighted assets are distributed.

All upstream licence requirements and copyright notices must be preserved.

---

**Victory-Ignition — Built for efficiency. Driven by performance.**

-- Dogjetski Video

https://www.youtube.com/watch?v=Wmue3W9r230
