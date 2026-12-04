# Starts the title with the settings this fork is played with (README.md, "How to run it").
# It runs as the Series S, at 1280x720.
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Build        target\diag (the default, the build all measurements are of) or target\release
# -More         other settings: -More @{NVRT_PANEL='1'}
# Device-removed data keeps page faults only (NVRT_D3D12_DRED=faults): the runtime's breadcrumbs
# after every command (=light) cost an RTX 2080 Ti about 37 ms of card time a frame. For a device
# loss: -More @{NVRT_D3D12_DRED='light'}
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
# These are the settings docs\findings.md was measured with. scripts\play-nvidia.ps1 and nova.exe play set
# more since (the heaps' records at the submit, write-combined copies left on the card, the texture pool's): to
# compare with those, pass them with -More.
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Safe,
    [switch]$RayTracing,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{}
)
$settings = @{
    NVRT_TEXTURE_NO_WAIT = '1'; NVRT_RELAY = '2'; NVRT_WIDE_BACK = '1'; NVRT_CARD_REHASH_RUNS = '1'
    NVRT_JOIN_COPIES = '1'; NVRT_INDIRECT_WINDOW = '1'; NVRT_RELAY_COPY = '1'; NVRT_CARD_STEPS = '2'
    NVRT_INDIRECT_BATCH = '2'; NVRT_MAP_THREADS = '1'; NVRT_TITLE_PRIORITIES = '0'; NVRT_CARD_AWAKE = '0'
    NVRT_SHOW_AFTER = '1'; NVRT_AMBIENT = '0.8'; NVRT_D3D12_DRED = 'faults'; NVRT_SKIP_PIPELINES = 'none'
    NVRT_DISPLAY_MODE = '1280x720'
}
if ($Safe) {
    $settings.NVRT_UNDER_WIDE = '0'; $settings.NVRT_LAND_ECHO = '0'
} else {
    $settings.NVRT_THIN = '1'; $settings.NVRT_JOIN_PARTS = '8'; $settings.NVRT_UPLOAD_AHEAD = '1'
}
if ($RayTracing) { $settings.NVRT_BVH_BUILDER = '1' }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

$Nova = Join-Path $PSScriptRoot "..\target\$Build\nova.exe"
if (-not (Test-Path $Nova)) { Write-Host "No $Nova. Build it first (README.md)."; exit 1 }
if (-not (Test-Path $Exe)) { Write-Host "No $Exe."; exit 1 }
# (Other settings left over in this window go; where your files are, and which card, stay: the launcher's KEPT,
# apps\Nova\src\play.rs. Without NVRT_HOME here the files went to %LOCALAPPDATA%, #751.)
$paths = 'NVRT_MENU_PAD', 'NVRT_HOME', 'NVRT_ADAPTER', 'NVRT_CONFIG', 'NVRT_GAME_DIR', 'NVRT_CACHE_DIR', 'NVRT_DATA_DIR', 'NVRT_STREAMLINE_DIR', 'NVRT_FIDELITYFX_DIR', 'NVRT_LOG'
Get-ChildItem Env:NVRT_* | Where-Object { $_.Name -notin $paths } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$Exe = (Resolve-Path $Exe).Path
Push-Location (Join-Path $PSScriptRoot '..')   # Nova.toml is looked for here
try { & $Nova run $Exe --console series-s --execute } finally { Pop-Location }
exit $LASTEXITCODE
