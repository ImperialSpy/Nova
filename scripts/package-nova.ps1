# Packs a prebuilt Nova for a release: nova.exe built from the current commit, Start-Nova.cmd, the
# licence and a short how-to, as target\package\Nova-<date>-<commit>.zip, and prints its SHA-256.
# The tree must be clean, so the zip is exactly that commit (its source is linked in the how-to). ASCII only.
#   .\scripts\package-nova.ps1            build (release, in target\package-build), then pack
#   .\scripts\package-nova.ps1 -NoBuild   pack the build that is there
# The build names the folders of its sources by short names instead of their paths on this PC (the
# packer's user name is in the cargo and rustup ones), and checks neither the user's folder nor name is left.
# (The checkout's own path stays: nvrt-core's repository guard keeps it, and it holds no user name.)
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (git status --porcelain --untracked-files=no) { throw 'Commit the changes first: the zip is built from a commit.' }
    $built = Join-Path $root 'target\package-build'
    if (-not $NoBuild) {
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
        $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $HOME '.rustup' }
        $saved = $env:RUSTFLAGS, $env:CARGO_TARGET_DIR
        $env:RUSTFLAGS = "--remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$rustupHome=rustup --remap-path-prefix=$root=nova"
        $env:CARGO_TARGET_DIR = $built
        try { cargo build --release --locked -p Nova } finally { $env:RUSTFLAGS, $env:CARGO_TARGET_DIR = $saved }
        if ($LASTEXITCODE) { throw "The build failed ($LASTEXITCODE)." }
    }
    $exe = Join-Path $built 'release\nova.exe'
    if (-not (Test-Path -LiteralPath $exe)) { throw "No build at $exe." }
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
    foreach ($local in @($HOME, $env:USERNAME) | Where-Object { $_ }) {
        if ($text.IndexOf($local, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "The build still holds '$local'." }
    }
    $commit = (git rev-parse HEAD).Trim()
    $name = 'Nova-{0}-{1}' -f (Get-Date -Format 'yyyy-MM-dd'), $commit.Substring(0, 7)
    $out = Join-Path $root 'target\package'
    $dir = Join-Path $out $name
    $zip = "$dir.zip"
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    Copy-Item -LiteralPath $exe, (Join-Path $root 'scripts\Start-Nova.cmd'), (Join-Path $root 'LICENSE') -Destination $dir
    $howTo = @"
$name

1. Put nova.exe and Start-Nova.cmd into the folder of your own dump of the title,
   next to the title's executable.
2. Double click Start-Nova.cmd: the game starts with the measured settings
   (2560x1440, no DLSS, no frame generation, ray tracing off). Double clicking
   nova.exe instead starts it with the F1 menu's settings.
3. The first start preloads the shaders in a window of its own (it can take a
   while; Play now starts the game at once, and what is done is kept).

Windows may say the publisher is unknown (the file is not signed): More info, Run anyway.
If it says VCRUNTIME140.dll is missing, install Microsoft's Visual C++ Redistributable (x64):
https://aka.ms/vs/17/release/vc_redist.x64.exe
On Windows 10, the first start offers to fetch Microsoft's newer Direct3D 12 runtime.

Logs, caches and settings: %LOCALAPPDATA%\Nova
Source of this build (GPL-3.0, see LICENSE):
https://github.com/ImperialSpy/Nova/tree/$commit
"@
    Set-Content -LiteralPath (Join-Path $dir 'README.txt') -Value ($howTo -replace "`r?`n", "`r`n") -Encoding Ascii
    Compress-Archive -Path (Join-Path $dir '*') -DestinationPath $zip
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    '{0}  {1:N1} MB' -f $zip, ((Get-Item -LiteralPath $zip).Length / 1MB)
    "SHA-256 $hash"
}
finally { Pop-Location }
