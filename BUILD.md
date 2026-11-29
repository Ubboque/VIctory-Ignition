# Building VIctory-Ignition

This tutorial builds the launcher/exe **before you touch the game dump**. You do not need the game files to build. The build output goes into `target\`; it never modifies your game folder.

## 1. Prerequisites

Install these on Windows x64:

1. **Git** — <https://git-scm.com/download/win>
2. **Rustup** — <https://rustup.rs/>
3. **Visual Studio Build Tools 2022**
   - Workload: **Desktop development with C++**
   - Include **MSVC v143**
   - Include **Windows 11 SDK**

The repo pins Rust `1.98.1` in `rust-toolchain.toml`, so Cargo/rustup will select it automatically.

Optional but recommended:

```powershell
rustup toolchain install 1.98.1 --profile minimal --component rustfmt,clippy --target x86_64-pc-windows-msvc
```

## 2. Clone the repo

```powershell
git clone https://github.com/Ubboque/VIctory-Ignition.git
cd VIctory-Ignition
```

## 3. Build the exact candidate exe

```powershell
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

The committed artifact in `artifacts\victory.exe` has this hash:

```text
E45737511430E6175109E43E9774CBA23008837E74DD151A2CCD6769B0FB2146
```

If your rebuild hash differs, check that you used Rust `1.98.1`, the `x86_64-pc-windows-msvc` target, and the exact build command above.

## 4. Plain release build

If you do not want diagnostics:

```powershell
cargo build --locked --release -p victory
```

Output:

```powershell
.\target\release\victory.exe
```

## 5. Tests

```powershell
cargo test -p victory-gpu --lib --features diagnostics --quiet
cargo test -p victory --quiet
```

At the committed candidate:

- `victory-gpu`: **549 passed, 0 failed**
- `victory`: **31 + 2 passed, 0 failed**

## 6. Before you touch the untouched game dump

Do this **before** copying anything beside the game:

1. Build in the cloned repo.
2. Verify the exe hash.
3. Run the tests.
4. Leave the game dump untouched.
5. Do **not** overwrite the deployed rollback exe.

The rollback exe hash that must stay untouched is:

```text
CD4D8A9BDC0F1E2D1AC8FF49C60EA099DBF560C039DDABABADE1B4B9ED4149C0
```

Only after you deliberately choose to test a candidate should you copy `victory.exe` beside a copy of the game. Do not replace the deployed rollback.

## 7. Running the built exe later

Put the built `victory.exe` beside your own game dump containing:

```text
game_scarlett_master.exe
```

Then run either:

```powershell
.\victory.exe play
```

or double-click `victory.exe` to open the console launcher.

Settings, logs, caches, and NVIDIA/AMD helper files are kept under `%LOCALAPPDATA%\victory`; the game dump itself is not rewritten by the launcher.

For all commands:

```powershell
.\victory.exe --help
```

## Notes

- The uploaded `artifacts\victory.exe` is a **candidate**, not an approved deployment.
- Stability and Project 10GB gates are still pending measured dense-city evidence.
- NVIDIA DLSS/frame-generation files and AMD FSR files are not part of this source tree; the first run can fetch them from their vendors if needed.
