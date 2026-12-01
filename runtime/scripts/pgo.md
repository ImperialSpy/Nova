# Profile-guided release builds on Windows

PGO is a local build experiment. Use the same Nova commit, Rust toolchain, target, features and CPU target for training and optimization. The commands below opt in to `x86-64-v3`. Run those executables only on hosts that support that CPU level. Use `x86-64` in both passes when training an executable for the baseline ISA.

Run the commands in a dedicated PowerShell session at the Nova `runtime` directory. They replace that session's Cargo rustflags. Supply an empty scratch directory outside the checkout for each training run. Keep profiles, binaries, game files, saves and caches outside Git.

```powershell
# Set this to an unused directory outside the checkout.
$pgoRoot = 'F:/VIctoryResearch/nova-pgo/interior-run-1'
$target = 'x86_64-pc-windows-msvc'
$cpu = 'x86-64-v3'
$raw = Join-Path $pgoRoot 'raw'
$build = Join-Path $pgoRoot 'build'
$profile = Join-Path $pgoRoot 'merged.profdata'

if (Test-Path -LiteralPath $pgoRoot) {
    throw 'Choose a new scratch directory to keep old samples out of training.'
}
New-Item -ItemType Directory -Path $raw -ErrorAction Stop | Out-Null

$env:CARGO_ENCODED_RUSTFLAGS = @("-Ctarget-cpu=$cpu", "-Cprofile-generate=$raw") -join [char]31
cargo build --locked --release -p victory --target $target --target-dir $build
if ($LASTEXITCODE -ne 0) { throw 'PGO instrumented build failed.' }

$env:LLVM_PROFILE_FILE = Join-Path $raw '%m-%p.profraw'
$victory = Join-Path $build "$target/release/victory.exe"
```

Train by running the instrumented executable at `$victory` with a representative scene and private data/cache paths. Record the scene, actual reached workload, renderer settings and cache state. Let the process exit normally so LLVM can write its counters. Windows paths that bypass CRT exit, including a forced stop, may leave no profile. Check that the run produced nonempty raw profiles before rebuilding. A startup-only profile is useful for startup experiments. Gameplay training needs a profile from the intended scene.

Use the `llvm-profdata` distributed with the pinned Rust compiler for merge compatibility. Install it once with `rustup component add llvm-tools` from `runtime` if needed.

```powershell
$sysroot = rustc --print sysroot
$profdata = Join-Path $sysroot "lib/rustlib/$target/bin/llvm-profdata.exe"
if (!(Test-Path -LiteralPath $profdata -PathType Leaf)) {
    throw 'Install llvm-tools for the pinned Rust toolchain.'
}
if (!(Get-ChildItem -LiteralPath $raw -Filter '*.profraw' -File | Where-Object Length -gt 0)) {
    throw 'The training workload emitted no usable raw profile.'
}
& $profdata merge -o $profile $raw
if ($LASTEXITCODE -ne 0) { throw 'PGO profile merge failed.' }
& $profdata show $profile
if ($LASTEXITCODE -ne 0) { throw 'PGO profile verification failed.' }

Remove-Item Env:LLVM_PROFILE_FILE
$env:CARGO_ENCODED_RUSTFLAGS = @("-Ctarget-cpu=$cpu", "-Cprofile-use=$profile", '-Cllvm-args=-pgo-warn-missing-function') -join [char]31
cargo build --locked --release -p victory --target $target --target-dir $build
if ($LASTEXITCODE -ne 0) { throw 'PGO optimized build failed.' }
```

Compare against a separate release build with only `-Ctarget-cpu=$cpu` in the same rustflags variable to isolate PGO from the ISA change. Hold the scene, adapter, cache state and alternate renderer settings fixed. Check visual correctness and frame-time tails before selecting either executable for deployment. [Rust compiler PGO guide](https://doc.rust-lang.org/rustc/profile-guided-optimization.html)
