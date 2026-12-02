param(
    # The dumped title's executable (or its install folder).
    [Parameter(Mandatory)][string]$Game,
    # One run per entry: a -Set value of comma-separated NAME=value pairs, or 'base' for none.
    [Parameter(Mandatory)][string[]]$Sets,
    # Seconds in the world before the run ends itself (more windows of the card meter; Nsight needs 60+).
    [int]$WorldSeconds = 25,
    # 1440 (native 2560x1440), 1080to1440, 4k.
    [ValidateSet('1440', '1080to1440', '4k')][string]$Res = '1440',
    [ValidateSet('off', 'dlaa', 'quality', 'balanced', 'performance')][string]$Dlss = 'off',
    [ValidateSet('diag', 'release')][string]$Build = 'release'
)
# Unattended A/B runs: launches the title once per entry of -Sets, replays a recorded pad route
# (press start, then A: spawns in the save's location), stays -WorldSeconds in the world, ends itself.
# Each run's folder (runtime.log) is printed; compare them with card.sh and chains.sh.
#
# Measure with native 1440p and DLSS off: DLSS adds its own card time, and Nsight's shader
# profiler dropped its samples at 4K with DLSS.
#
#   .\scripts\measure\ab-sets.ps1 -Game 'X:\path' -Sets @('base', 'VICTORY_STRIDE_HOIST=1') -WorldSeconds 45
$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$root = Join-Path $repo 'results'
$script = Join-Path $repo 'scripts\capture-victory-waits.ps1'
$pad = Join-Path $PSScriptRoot 'start-press-a.pad'
$common = @('-Build', $Build, '-Game', $Game, '-Res', $Res, '-Dlss', $Dlss, '-GpuTextureDetile', '-GpuFillGather',
    '-VramUpload', 'Both', '-RefreshPrefilter', '-NativeTitlePatches', '-GpuBufferRefresh', '-IndirectBindingCache',
    '-ResourceContracts', '-InputReplay', $pad, '-ExitAfterWorldSeconds', [string]$WorldSeconds, '-OutputRoot', $root)
$i = 0
foreach ($s in $Sets) {
    $i++
    $before = Get-Date
    $args2 = $common
    if ($s -and $s -ne 'base') { $args2 = $common + @('-Set', $s) }
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @args2 *> (Join-Path $env:TEMP "ab-sets-$i.out")
    $dir = Get-ChildItem $root -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.LastWriteTime -gt $before -and $_.Name -like 'queue-timeline-*' } |
        Sort-Object LastWriteTime | Select-Object -Last 1
    "set=$s run=$($dir.FullName)"
}
