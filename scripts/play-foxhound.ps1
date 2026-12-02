# Starts your own copy of the title on foxhound with the settings tested on an RTX 4070 SUPER (Series X profile,
# 2560x1440 output, DLSS Quality when NVIDIA Streamline is set up).
#
#   .\scripts\play-foxhound.ps1 -Exe 'D:\MyDump'
#   .\scripts\play-foxhound.ps1 -Exe ... -Dlss off            the title's own upscaling, no DLSS
#   .\scripts\play-foxhound.ps1 -Exe ... -Dlss balanced -FrameGen
#   .\scripts\play-foxhound.ps1 -Exe ... -SeriesS             Series S profile (1280x720 inside, faster, softer)
#   .\scripts\play-foxhound.ps1 -Exe ... -Build diag          diagnostics build (slower; captures, timelines)
#   .\scripts\play-foxhound.ps1 -Exe ... -More @{VICTORY_AMBIENT_SPECULAR='0'}   add or override switches
#
# In the game, F1 opens a settings menu (arrow keys pick and change, Enter does it). What it saves goes to
# victory-settings.txt in the repository's folder and is applied here at every start, over the options above;
# use -IgnoreSavedSettings to use the launch options for this run.
#
# Build first (README). Run from a normal window, not as administrator. Each run writes a log to
# %LOCALAPPDATA%\victory\logs. Every VICTORY_... switch is described in a comment where the code reads it.
param(
    [Parameter(Mandatory)][string]$Exe,
    [ValidateSet('diag', 'release')][string]$Build = 'release',
    [switch]$SeriesS,
    # 1440: output and scene 2560x1440 (Series X, the image is patched); 1080to1440: scene 1920x1080 upscaled by
    # the title; 4k: the stock Series X output (3840x2160).
    [ValidateSet('1440', '1080to1440', '4k')][string]$Res = '1440',
    # DLSS Super Resolution in place of the title's upscaling; needs NVIDIA Streamline (README).
    [ValidateSet('off', 'dlaa', 'quality', 'balanced', 'performance')][string]$Dlss = 'quality',
    # DLSS Frame Generation (RTX 40 or later, hardware-accelerated GPU scheduling on); needs DLSS.
    [switch]$FrameGen,
    # Frames shown for each one rendered with -FrameGen: 2 to 6 (more than 2 needs an RTX 50; the layer asks the
    # driver how many this card does and gives no more).
    [ValidateRange(2, 6)][int]$FrameGenX = 2,
    # Frame generation is made ready at every start with Streamline, on or off, so that the F1 menu switches it
    # and changes its amount while playing. Only with -FrameGenReady now: ready but off, Streamline's swap chain
    # held this PC's frames at 14 a second (20 without), so frame generation off is off unless asked.
    [switch]$FrameGenReady,
    # (The default now; still taken.)
    [switch]$NoFrameGenReady,
    # Which frame generation: auto (DLSS Frame Generation where it runs, else AMD's FSR 3), dlss, or fsr (FSR 3
    # even on an RTX 40/50; 2X only). FSR 3 needs AMD's FidelityFX DLLs (VICTORY_FIDELITYFX_DIR, else
    # amd-sdk\FidelityFX\bin here, where Get-AMD-FSR.cmd puts them) and, on Series X, DLSS for the upscaling (the title's own takes Series S sizes).
    [ValidateSet('auto', 'dlss', 'fsr')][string]$FgType = 'auto',
    # Frames begin every 1/Fps s whatever the title asks (it asks 1/30). 1000, the default: no cap, a frame
    # begins as soon as the last is done. 30: the title's own rate.
    [ValidateRange(1, 1000)][int]$Fps = 1000,
    # Every shader and the loading pipelines made first (`victory preload`), then the game; the F1 menu's
    # PRELOAD SHADERS starts this again with it.
    [switch]$Preload,
    [switch]$WarmOnly,
    [switch]$MenuRestart,
    [switch]$IgnoreSavedSettings,
    [switch]$RayTracingOff,
    [hashtable]$More = @{}
)
$repo = Split-Path $PSScriptRoot -Parent
. (Join-Path $PSScriptRoot 'find-title.ps1')
# A dump folder: the title's executable in it, found by what it is.
$found = Resolve-TitleExe $Exe
if ($found) { $Exe = $found }
# The F1 menu's "PRELOAD SHADERS" restarts this with -Preload (and VICTORY_PRELOAD=1, read here before the
# switches below are cleared).
$preload = $Preload -or $env:VICTORY_PRELOAD -eq '1'
# What the F1 menu saved: its own choices (VICTORY_MENU_...) stand in for this script's options, and its
# switches go over the settings below. An empty value unsets a switch.
$menuFile = Join-Path $repo 'victory-settings.txt'
$menu = [ordered]@{}
if ($MenuRestart) {
    foreach ($key in 'CONSOLE','RES','DLSS','FRAMEGEN','FG_TYPE','FPS') {
        $name = "VICTORY_MENU_$key"
        $value = [Environment]::GetEnvironmentVariable($name)
        if ($value) { $menu[$name] = $value }
    }
    foreach ($name in ($env:VICTORY_MENU_OVERRIDES -split ',')) {
        if ($name -match '^VICTORY_[A-Z0-9_]+$') {
            $More[$name] = [Environment]::GetEnvironmentVariable($name)
        }
    }
}
if (-not $IgnoreSavedSettings -and (Test-Path -LiteralPath $menuFile)) {
    foreach ($line in Get-Content -LiteralPath $menuFile) {
        if ($line -match '^\s*(VICTORY_[A-Z0-9_]+)\s*=(.*)$') { $menu[$Matches[1]] = $Matches[2].Trim() }
    }
}
$fpsWanted = $Fps
if ($menu.Contains('VICTORY_MENU_CONSOLE')) { $SeriesS = $menu['VICTORY_MENU_CONSOLE'] -eq 'series-s' }
if ($menu['VICTORY_MENU_RES'] -in '1440', '1080to1440', '4k') { $Res = $menu['VICTORY_MENU_RES'] }
if ($menu['VICTORY_MENU_DLSS'] -in 'off', 'dlaa', 'quality', 'balanced', 'performance') { $Dlss = $menu['VICTORY_MENU_DLSS'] }
$timesWanted = $FrameGenX
if ($menu.Contains('VICTORY_MENU_FRAMEGEN')) {
    # 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    $FrameGen = $menu['VICTORY_MENU_FRAMEGEN'] -match '^[1-6]$'
    if ($menu['VICTORY_MENU_FRAMEGEN'] -match '^[2-6]$') { $timesWanted = [int]$menu['VICTORY_MENU_FRAMEGEN'] }
}
if ($menu['VICTORY_MENU_FG_TYPE'] -in 'auto', 'dlss', 'fsr') { $FgType = $menu['VICTORY_MENU_FG_TYPE'] }
if ($menu['VICTORY_MENU_FPS'] -match '^\d+$' -and [int]$menu['VICTORY_MENU_FPS'] -ge 1 -and [int]$menu['VICTORY_MENU_FPS'] -le 1000) { $fpsWanted = [int]$menu['VICTORY_MENU_FPS'] }
$settings = @{
    # Submission and copy machinery
    VICTORY_THIN = '1'; VICTORY_JOIN_PARTS = '8'; VICTORY_RELAY = '2'; VICTORY_RELAY_COPY = '1'; VICTORY_WIDE_BACK = '1'
    VICTORY_CARD_REHASH_RUNS = '1'; VICTORY_JOIN_COPIES = '1'; VICTORY_CARD_STEPS = '2'
    # Not VICTORY_CARD_AWAKE (a compute job kept running between submissions): slower in the game, 17.4 fps against
    # 19.0 on an RTX 4070 Ti SUPER, and it held a menu back (#771). -More @{VICTORY_CARD_AWAKE='1'} turns it on.
    VICTORY_CARD_BUFFERS_MIN_KB = '64'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_INDIRECT_BATCH = '2'
    VICTORY_UPLOAD_AHEAD = '1'; VICTORY_SHOW_AFTER = '1'; VICTORY_MAP_THREADS = '1'
    # Shader writes into big write-combined copies stay on the card (-5 ms a frame)
    VICTORY_WC_NO_BACK = '1'; VICTORY_WC_NO_BACK_MIN_KB = '1024'
    # The title's page-mapping copies kept without Windows views (no cutscene freezes at scene cuts)
    VICTORY_SOFT_VIEWS = 'copies'
    # Textures: pool with no blocks made ahead, 16 ms a pass, no catch-up, levels not on demand (sharp)
    VICTORY_TEXTURE_POOL = '1'; VICTORY_RIPE_BLOCKS = '0'; VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_TEXTURE_CATCHUP = '0'
    VICTORY_TEXTURE_STAGE_MS = '16'; VICTORY_LEVELS_ON_DEMAND = '0'
    VICTORY_PRELUDE_UPLOADS = '1'; VICTORY_SHOW_NEW_LATER = '1'; VICTORY_POOL_SMALL = '1'; VICTORY_TABLED_REREAD = '1'
    VICTORY_QUEUE_HOST_TEXTURES = '0'
    # Descriptor heaps' records
    VICTORY_HEAP_SYNC_FIRST = '1'; VICTORY_SYNC_IN_PLACE = '1'; VICTORY_SPANS_QUICK = '1'; VICTORY_SYNC_FINE = '1'
    VICTORY_HEAP_SYNC_AT_SUBMIT = '1'
    # Light without the title's ray tracing: an estimate of indirect light and of reflections
    VICTORY_AMBIENT = '0.8'; VICTORY_AMBIENT_AIR = '1.5'; VICTORY_AMBIENT_SPECULAR = '1'
    # Pixel programs keep the console's early depth test
    VICTORY_EARLY_DEPTH = '1'
    # Left out: the decal heap's defragmentation (5.6 ms of GPU a frame) and the heat-haze pass (smeared blocks)
    VICTORY_LEAVE_OUT = '02384a60fda6f2d0,731a39171b568298'
    # Pipelines the title makes are written down, so `victory warm` can make them ahead
    VICTORY_PIPELINE_BOOK = '1'
    # Memory stack (skornuta): unused texture slots given back, old allocators taken anew, small buffers packed
    VICTORY_SLOT_EVICT = '1'
    VICTORY_ALLOCATOR_TRIM = '1'
    VICTORY_BUDGET_PACK = '1'
}
if (-not $SeriesS) {
    if ($Res -eq '1440') { $settings.VICTORY_NATIVE_1440P = '1' }
    elseif ($Res -eq '1080to1440') { $settings.VICTORY_RENDER_1080P = '1' }
}
if ($Dlss -ne 'off') {
    # NVIDIA's files: where VICTORY_STREAMLINE_DIR says, else where Get-NVIDIA-DLSS.cmd puts them.
    $sl = if ($env:VICTORY_STREAMLINE_DIR) { $env:VICTORY_STREAMLINE_DIR } else { Join-Path $repo 'nvidia-sdk\Streamline\bin\x64' }
    if (Test-Path (Join-Path $sl 'sl.interposer.dll')) {
        $settings.VICTORY_DLSS = '1'; $settings.VICTORY_DLSS_MODE = $Dlss; $settings.VICTORY_STREAMLINE_DIR = $sl
        if ($FrameGen) { $settings.VICTORY_FRAMEGEN = '1'; $settings.VICTORY_FRAMEGEN_X = [string]$timesWanted }
        elseif ($FrameGenReady -and -not $NoFrameGenReady) { $settings.VICTORY_FRAMEGEN = '1'; $settings.VICTORY_FRAMEGEN_X = '0' }   # ready, off
        # Frame generation takes 1.5 to 2 GB of the card's memory, which the layer otherwise fills with textures up
        # to nine tenths of its budget (on a 12 GB card it then ran out: no generated frames). On from the start, it
        # is left a fifth of the budget; ready but off, a little less is held back.
        if ($settings.VICTORY_FRAMEGEN -eq '1') { $settings.VICTORY_TEXTURE_ROOM_PERCENT = if ($FrameGen) { '80' } else { '86' } }
    } else {
        Write-Host "No NVIDIA files in ${sl}: running without DLSS and frame generation. Get-NVIDIA-DLSS.cmd in the"
        Write-Host "repository folder fetches them from NVIDIA once (about 70 MB); VICTORY_STREAMLINE_DIR names another folder."
    }
}
# AMD FSR 3 frame generation: made ready as DLSS Frame Generation is (on, or ready and off for the F1 menu).
# auto: the layer uses it only where DLSS Frame Generation does not run; fsr: DLSS Frame Generation is not asked.
if ($FgType -ne 'dlss' -and ($FrameGen -or ($FrameGenReady -and -not $NoFrameGenReady))) {
    $fx = if ($env:VICTORY_FIDELITYFX_DIR) { $env:VICTORY_FIDELITYFX_DIR } else { Join-Path $repo 'amd-sdk\FidelityFX\bin' }
    # Asked whatever is here: the layer checks the files and the card, and the start's notice (on the picture for
    # its first 30 s, and in this window) says what runs and why not. On Series X without DLSS it stays off: the
    # title's own upscaling, which it needs, takes the Series S sizes only.
    $settings.VICTORY_FSR_FRAMEGEN = '1'; $settings.VICTORY_FIDELITYFX_DIR = $fx
    if (-not (Test-Path (Join-Path $fx 'amd_fidelityfx_framegeneration_dx12.dll'))) {
        Write-Host "No AMD FSR 3 files in ${fx}: Get-AMD-FSR.cmd in the repository's folder fetches them from AMD (about"
        Write-Host '30 MB, once). Needed only on cards without DLSS frame generation, or with FSR 3 chosen in F1.'
    }
    if ($FgType -eq 'fsr') { $settings.Remove('VICTORY_FRAMEGEN') }
    if (-not $settings.VICTORY_FRAMEGEN_X) { $settings.VICTORY_FRAMEGEN_X = if ($FrameGen) { [string]$timesWanted } else { '0' } }
    if (-not $settings.VICTORY_TEXTURE_ROOM_PERCENT) { $settings.VICTORY_TEXTURE_ROOM_PERCENT = if ($FrameGen) { '80' } else { '86' } }
}
if ($RayTracingOff) { $settings.VICTORY_BVH_BUILDER = '0' }
if ($fpsWanted -gt 0) { $settings.VICTORY_FRAME_INTERVAL_US = [string][int][math]::Round(1000000 / $fpsWanted) }
foreach ($k in $menu.Keys) {
    if ($k -like 'VICTORY_MENU_*') { continue }
    if ($menu[$k]) { $settings[$k] = $menu[$k] } else { $settings.Remove($k) }
}
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }
$console = if ($SeriesS) { 'series-s' } else { 'series-x' }
# Keep runtime overrides on a menu restart. Capture paths belong to the
# original run and would otherwise overwrite its traces or append to its log.
$runOutputs = 'VICTORY_TIMELINE', 'VICTORY_LOG_FILE', 'VICTORY_DSTORAGE_LOG', 'VICTORY_SAMPLE', 'VICTORY_SAMPLE_ALL', 'VICTORY_XMA_DUMP', 'VICTORY_POP_WATCH', 'VICTORY_POP_FOLDER'
$settings.VICTORY_MENU_OVERRIDES = [string](($More.Keys | Where-Object { $_ -match '^VICTORY_[A-Z0-9_]+$' -and $_ -notin $runOutputs }) -join ',')
$settings.VICTORY_MENU_CONSOLE = $console
$settings.VICTORY_MENU_RES = $Res
$settings.VICTORY_MENU_DLSS = if ($settings.VICTORY_DLSS -eq '1') { $Dlss } else { 'off' }
$settings.VICTORY_MENU_FRAMEGEN = if ($settings.VICTORY_FRAMEGEN -eq '1' -or $settings.VICTORY_FSR_FRAMEGEN -eq '1') { [string]$settings.VICTORY_FRAMEGEN_X } else { '0' }
$settings.VICTORY_MENU_FG_TYPE = $FgType
$settings.VICTORY_MENU_FPS = [string]$fpsWanted
$settings.VICTORY_MENU_FILE = $menuFile
$settings.VICTORY_MENU_PLAY = $MyInvocation.MyCommand.Path
$settings.VICTORY_MENU_ARGS = "-Exe '$($Exe -replace "'", "''")' -Build $Build -MenuRestart$(if ($FrameGenReady -and -not $NoFrameGenReady) { ' -FrameGenReady' })$(if ($RayTracingOff) { ' -RayTracingOff' })"

$victory = Join-Path $repo "target\$Build\victory.exe"
if (-not (Test-Path $victory)) {
    # Not built yet: built here, once.
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Write-Host "No $victory, and no cargo to build it with: install Rust (README), then start this again."; return }
    Write-Host 'Building the layer (a few minutes the first time) ...'
    Push-Location $repo
    try {
        if ($Build -eq 'diag') { cargo build --locked --profile diag -p victory --features diagnostics }
        else { cargo build --release --locked -p victory }
    } finally { Pop-Location }
    if (-not (Test-Path $victory)) { Write-Host "The build did not make $victory."; return }
}
if (-not (Test-Path -LiteralPath $Exe)) { Write-Host "No $Exe."; return }
# Clear leftover gameplay switches, keeping paths and explicit logging and compiler settings.
$paths = 'VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR', 'VICTORY_STREAMLINE_DIR', 'VICTORY_FIDELITYFX_DIR', 'VICTORY_LOG', 'VICTORY_PRELOAD_JOBS'
Get-ChildItem Env:VICTORY_* -ErrorAction SilentlyContinue | Where-Object { $_.Name -notin $paths } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }

$log = $env:VICTORY_LOG_FILE
if (-not $log) {
    $logs = Join-Path $env:LOCALAPPDATA 'victory\logs'
    New-Item -ItemType Directory -Force $logs | Out-Null
    $log = Join-Path $logs ('victory-nvidia-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date))
}
$log = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($log)
$env:VICTORY_LOG_FILE = $log
$metadata = "# console=$console build=$Build preload=$preload switches: " + (($settings.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ' ')
$utf8 = [Text.UTF8Encoding]::new($false)
[IO.File]::AppendAllText($log, $metadata + [Environment]::NewLine, $utf8)
Write-Host "Log: $log"
Push-Location $repo   # victory.toml is read from here
try {
    if ($WarmOnly) {
        Write-Host 'Warming pipelines seen in earlier runs on this GPU.'
        & $victory warm --used --jobs 6
        return
    }
    if ($preload) {
        Write-Host 'Preloading shaders before the game starts. This takes a while (see the lines below).'
        $began = Get-Date
        $logFilter = $env:VICTORY_LOG
        $preloadJobs = $env:VICTORY_PRELOAD_JOBS
        try {
            if (-not $logFilter) {
                $defaultFilter = if ($env:RUST_LOG) { $env:RUST_LOG } else { 'info' }
                $env:VICTORY_LOG = "$defaultFilter,victory_gpu::copystat=warn"
            }
            if (-not $preloadJobs) { $env:VICTORY_PRELOAD_JOBS = '6' }
            & $victory preload ([IO.Path]::GetDirectoryName($Exe))
            $preloadExit = $LASTEXITCODE
        } finally {
            $env:VICTORY_LOG = $logFilter
            $env:VICTORY_PRELOAD_JOBS = $preloadJobs
        }
        $how = if ($preloadExit -eq 0) { 'done' } else { "failed with exit code $preloadExit" }
        $said = 'Preload {0} after {1:N1} min.' -f $how, ((Get-Date) - $began).TotalMinutes
        [IO.File]::AppendAllText($log, "# $said" + [Environment]::NewLine, $utf8)
        Write-Host $said
        if ($preloadExit -ne 0) { exit $preloadExit }
    }
    if ($env:VICTORY_UNDER_NSIGHT) {
        # Nsight Graphics starts the game instead of this script, and inherits every
        # VICTORY_* setting made above (they are this process's environment).
        $launchArgs = "run `"$Exe`" --console $console --execute"
        $note = Join-Path (Split-Path $log) 'nsight-launch.txt'
        @("Application executable: $victory", "Command line arguments: $launchArgs", "Working directory: $repo") |
            Set-Content -LiteralPath $note -Encoding utf8
        Write-Host ''
        Write-Host 'Nsight Graphics is starting with this run''s settings. In its Connect dialog, pick'
        Write-Host 'the "GPU Trace Profiler" activity and paste these three fields (also in nsight-launch.txt):'
        Write-Host "  Application executable: $victory"
        Write-Host "  Command line arguments: $launchArgs"
        Write-Host "  Working directory:      $repo"
        Start-Process -FilePath $env:VICTORY_UNDER_NSIGHT -WorkingDirectory $repo -Wait
        return
    }
    if ($env:NGFX_CAPTURE) {
        # Nsight Graphics GPU Trace of NGFX_FRAMES frames (1 unless given), NGFX_AFTER_MS ms after the
        # start, every action timed and the shaders sampled, exported into the folder NGFX_CAPTURE.
        $ngfx = Get-ChildItem 'C:\Program Files\NVIDIA Corporation' -Recurse -Depth 4 -Filter 'ngfx.exe' -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -like '*host*' } | Sort-Object FullName -Descending | Select-Object -First 1
        if (-not $ngfx) { throw 'ngfx.exe not found under C:\Program Files\NVIDIA Corporation' }
        $after = if ($env:NGFX_AFTER_MS) { $env:NGFX_AFTER_MS } else { '50000' }
        $frames = if ($env:NGFX_FRAMES) { $env:NGFX_FRAMES } else { '1' }
        New-Item -ItemType Directory -Force $env:NGFX_CAPTURE | Out-Null
        # NGFX_MODE=timing: every action timed (no metrics, no shader samples); else metrics and the
        # real-time shader profiler's samples (per-range occupancy, throughputs, stall reasons).
        $mode = if ($env:NGFX_MODE -eq 'timing') { @('--time-every-action') } else { @('--real-time-shader-profiler') }
        # NGFX_ARGS: more options as they are written on ngfx's command line (at 4K with DLSS the
        # profiler's samples were dropped for want of bandwidth: --pc-samples-per-pm-interval-per-sm 16384).
        if ($env:NGFX_ARGS) { $mode += @($env:NGFX_ARGS -split '\s+' | Where-Object { $_ }) }
        & $ngfx.FullName --activity 'GPU Trace Profiler' --no-timeout --exe $victory --dir $repo --args "run `"$Exe`" --console $console --execute" `
            --output-dir $env:NGFX_CAPTURE --start-after-ms $after --limit-to-frames $frames --max-duration-ms 2000 `
            @mode --auto-export
        return
    }
    if ($env:NSYS_CAPTURE) {
        # Nsight Systems around the game: D3D12 and WDDM queues and the card's metrics
        # (SM activity, issue, occupancy) from NSYS_DELAY s after the start for NSYS_DURATION s.
        $nsys = Get-ChildItem 'C:\Program Files\NVIDIA Corporation' -Recurse -Depth 4 -Filter 'nsys.exe' -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -like '*target-windows-x64*' } | Sort-Object FullName -Descending | Select-Object -First 1
        if (-not $nsys) { throw 'nsys.exe not found under C:\Program Files\NVIDIA Corporation' }
        $delay = if ($env:NSYS_DELAY) { $env:NSYS_DELAY } else { '55' }
        $duration = if ($env:NSYS_DURATION) { $env:NSYS_DURATION } else { '6' }
        & $nsys.FullName profile --trace=dx12,wddm --gpu-metrics-devices=0 --gpu-metrics-frequency=20000 --delay=$delay --duration=$duration --force-overwrite=true -o $env:NSYS_CAPTURE $victory run $Exe --console $console --execute
        return
    }
    & $victory run $Exe --console $console --execute
}
finally { Pop-Location }
