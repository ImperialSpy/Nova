# Asks for your paths, builds the layer if it is not built (or is older than the code), and starts the game
# with the settings that measured fastest on this branch: Series X profile, native 2560x1440, the title's own
# anti-aliasing (no DLSS), ray tracing and frame generation off, read-only host copies in BAR memory. README,
# "Build and run with the measured settings", says what each switch does and what it measured.
#
#   Play-Nova.cmd                         double click: asks, builds when needed, plays
#   .\scripts\play-nova.ps1               the same from PowerShell
#   .\scripts\play-nova.ps1 -Ask          asks for the paths again (they are remembered after the first time)
#   .\scripts\play-nova.ps1 -Rebuild      builds again even when the build looks current
#   .\scripts\play-nova.ps1 -Check        everything except starting the game
#
# The answers are kept in %LOCALAPPDATA%\Nova\play-nova.txt (outside the repository). Windows PowerShell 5.1
# and PowerShell 7 both run this.
param(
    [string]$Exe,
    [string]$DataDir,
    [switch]$Ask,
    [switch]$Rebuild,
    [switch]$Check
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$Nova = Join-Path $repo 'target\release\nova.exe'
$store = Join-Path $env:LOCALAPPDATA 'Nova\play-nova.txt'

function Read-Store {
    $saved = @{}
    if (Test-Path -LiteralPath $store) {
        foreach ($line in Get-Content -LiteralPath $store) {
            if ($line -match '^\s*([A-Za-z]+)\s*=(.*)$') { $saved[$Matches[1]] = $Matches[2].Trim() }
        }
    }
    return $saved
}

function Read-Answer([string]$Question, [string]$Default) {
    $prompt = if ($Default) { "$Question [$Default]" } else { $Question }
    $answer = ([string](Read-Host $prompt)).Trim().Trim('"')
    if ($answer) { return $answer }
    return $Default
}

function Read-YesNo([string]$Question, [bool]$Default) {
    $hint = if ($Default) { 'Y/n' } else { 'y/N' }
    $answer = ([string](Read-Host "$Question [$hint]")).Trim()
    if (-not $answer) { return $Default }
    return $answer -match '^[Yy]'
}

. (Join-Path $PSScriptRoot 'find-title.ps1')

# 1. Paths: the dump's executable, and where caches and saves go.
$saved = Read-Store
if (-not $Exe -and -not $Ask) { $Exe = $saved['Exe'] }
if (-not $PSBoundParameters.ContainsKey('DataDir') -and -not $Ask) { $DataDir = $saved['DataDir'] }
$game = Resolve-TitleExe $Exe
while (-not $game) {
    if ($Exe) { Write-Host "Not found: $Exe" -ForegroundColor Yellow }
    Write-Host 'Your own dump of the title: its folder (the executable in it is found by itself), or the'
    Write-Host 'executable. Keep it outside this repository.'
    $Exe = Read-Answer 'Game folder' $saved['Exe']
    $game = Resolve-TitleExe $Exe
}
if ($game.StartsWith($repo, [StringComparison]::OrdinalIgnoreCase)) {
    Write-Host 'The dump is inside the repository folder. Move it out: nothing from the game may be committed.' -ForegroundColor Red
    exit 2
}
if ($Ask -or -not $saved.ContainsKey('DataDir')) {
    Write-Host ''
    Write-Host 'Where should caches (translated shaders, pipelines; several GB) and saves go?'
    Write-Host "Leave it empty for the default, $env:LOCALAPPDATA\Nova. Use a fast SSD."
    $DataDir = Read-Answer 'Data folder (empty for the default)' $saved['DataDir']
}
if ($DataDir) {
    $DataDir = [IO.Path]::GetFullPath($DataDir)
    if ($DataDir.StartsWith($repo, [StringComparison]::OrdinalIgnoreCase)) {
        Write-Host 'Pick a data folder outside the repository.' -ForegroundColor Red
        exit 2
    }
}
New-Item -ItemType Directory -Force (Split-Path $store) | Out-Null
Set-Content -LiteralPath $store -Value @("Exe=$game", "DataDir=$DataDir") -Encoding UTF8
Write-Host ''
Write-Host "Game:  $game"
Write-Host "Data:  $(if ($DataDir) { $DataDir } else { "$env:LOCALAPPDATA\Nova (default)" })"

# 2. The build: made when missing, offered again when the code is newer than it.
$build = $Rebuild
if (-not (Test-Path -LiteralPath $Nova)) {
    Write-Host "Not built yet: $Nova"
    $build = $true
} elseif (-not $build) {
    $built = (Get-Item -LiteralPath $Nova).LastWriteTimeUtc
    $sources = @(Join-Path $repo 'Cargo.lock'; Join-Path $repo 'Cargo.toml'; Join-Path $repo 'rust-toolchain.toml')
    $sources += Get-ChildItem -LiteralPath (Join-Path $repo 'apps'), (Join-Path $repo 'crates') -Recurse -File |
        Where-Object { $_.FullName -notmatch '\\(target|tests?|benches)\\' } | ForEach-Object { $_.FullName }
    $newer = @($sources | Where-Object { (Test-Path -LiteralPath $_) -and (Get-Item -LiteralPath $_).LastWriteTimeUtc -gt $built })
    if ($newer.Count -gt 0) {
        $first = $newer[0].Substring($repo.Length + 1)
        Write-Host "Built $((Get-Item -LiteralPath $Nova).LastWriteTime), but $($newer.Count) source file(s) are newer (e.g. $first)."
        $build = Read-YesNo 'Build again now (a few minutes)?' $true
    } else {
        Write-Host "Already built and current: $Nova"
    }
}
if ($build) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host 'Rust is not installed. Install it from https://rustup.rs, plus the Visual Studio Build Tools with' -ForegroundColor Red
        Write-Host '"Desktop development with C++", open a new window and start this again. The pinned toolchain' -ForegroundColor Red
        Write-Host '(rust-toolchain.toml) is fetched by the first build.' -ForegroundColor Red
        exit 2
    }
    Write-Host 'Building the release layer (cargo build --release --locked -p Nova) ...'
    Push-Location $repo
    try { cargo build --release --locked -p Nova } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $Nova)) {
        Write-Host "The build failed (exit code $LASTEXITCODE). The lines above say why." -ForegroundColor Red
        exit 1
    }
    Write-Host "Built: $Nova"
}

# 3. Windows 10 only: its own Direct3D 12 stops at shader model 6.5; the translated shaders need 6.6.
$windowsBuild = [Environment]::OSVersion.Version.Build
$agility = Join-Path $repo 'target\release\D3D12\D3D12Core.dll'
if ($windowsBuild -lt 22000 -and -not (Test-Path -LiteralPath $agility)) {
    Write-Host ''
    Write-Host "Windows 10 (build $windowsBuild): Microsoft's newer Direct3D 12 runtime is needed (D3D12Core.dll,"
    Write-Host 'about 22 MB from nuget.org, checked against its signature). Without it the game shows a black screen.'
    if (Read-YesNo 'Download it into target\release\D3D12 now?' $true) {
        & (Join-Path $PSScriptRoot 'get-d3d12.ps1')
    }
}

# 4. The measured settings. play-foxhound.ps1 adds its base set (submission, copies, textures, memory) under
#    these; only what the measured runs had on top of that base is set here.
$measured = @{
    NVRT_READONLY_BAR = '1'    # read-only host copies in BAR memory: 32.1 -> 35.8 fps, worst frame 2,236 -> 307 ms
    NVRT_PLACED_READS = '1'    # small fills read from an earlier copy's source on the card, not waited for
    NVRT_PLACED_ORDER = '0'    # as measured: a copy inside a list holds back the whole submission
    NVRT_ALIAS_SHARE = '1'     # HDR alias pairs share one texture: 260 copies and 2.0 ms of card time a frame less
}
if ($DataDir) {
    $env:NVRT_CACHE_DIR = Join-Path $DataDir 'cache'
    $env:NVRT_DATA_DIR = Join-Path $DataDir 'data'
}
Write-Host ''
Write-Host 'Defaults: Series X profile, 2560x1440 native, no DLSS, ray tracing off, frame generation off,'
Write-Host '          read-only BAR copies, placed reads and shared HDR alias textures on.'
Write-Host 'The first start of a new build makes its shaders and stutters; later starts are smooth.'
Write-Host 'F1 in the game opens the settings menu. Saved choices apply on restart and future launches.'
if ($Check) {
    Write-Host ''
    Write-Host 'Check only: not starting the game.'
    exit 0
}
$launch = @{
    Exe = $game
    Build = 'release'
    Res = '1440'
    Dlss = 'off'
    FgType = 'dlss'
    NoFrameGenReady = $true
    RayTracingOff = $true
    More = $measured
}
& (Join-Path $PSScriptRoot 'play-foxhound.ps1') @launch
exit $LASTEXITCODE
