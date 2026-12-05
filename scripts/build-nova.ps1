# This script allows you to build your own nova.exe
#
#   .\scripts\build-Nova.ps1 -Exe 'D:\MyDump\title.exe'
#   .\scripts\build-Nova.ps1 -Exe ... -Dlss off            the title's own upscaling, no DLSS
#   .\scripts\build-Nova.ps1 -Exe ... -Dlss balanced -FrameGen
#   .\scripts\build-Nova.ps1 -Exe ... -SeriesS             Series S profile (1280x720 inside, faster, softer)
#   .\scripts\build-Nova.ps1 -Exe ... -Build fast          Default - Rapidly builds the exe, with a noticable loss of performance.
#   .\scripts\build-Nova.ps1 -Exe ... -Build release       the optimised build (10-15 minutes to build)
#   .\scripts\build-Nova.ps1 -Exe ... -Build fullrelease   Build a full release (two stages, about 1 hour)
#   .\scripts\build-Nova.ps1 -Exe ... -Build fullrelease -Rebuild   the same from stage 1 again: the profile and exe deleted first
#   .\scripts\build-Nova.ps1 -Exe ... -Build diag          diagnostics build (slower; captures, timelines)
#   .\scripts\build-Nova.ps1 -Exe ... -FrameGen -ForceMfg   3x DLSS frame generation on an RTX 40 through MFG Unlocker (a mod)
#   .\scripts\build-Nova.ps1 -Exe ... -FgType fsr4 -FrameGen   AMD FSR 4 upscaling (quality) and FSR 4 frame generation (experimental)
#   .\scripts\build-Nova.ps1 -Exe ... -WarmUsed            warm pipelines seen in earlier runs, then exit
#   .\scripts\build-Nova.ps1 -Exe ... -More @{NVRT_AMBIENT_SPECULAR='0'}   add or override switches
#   .\scripts\build-Nova.ps1 -Exe ... -Preload             every shader and pipeline made first, with a progress
#                                                             window over the title's splash screen (-Splash <file or
#                                                             URL> for another picture, -NoPreloadWindow for none)
#   .\scripts\build-Nova.ps1 -Exe ... -Dlss off -NoMenu    as asked here, whatever the F1 menu saved (measuring runs)
#   .\scripts\build-Nova.ps1 -Exe ... -More NVRT_AMBIENT_SPECULAR=0     the same where a hashtable
#       cannot be written (Steam's launch options); several pairs, comma-separated, in one -More
#
# In the game, F1 opens a settings menu (arrow keys pick and change, Enter does it). What it saves goes to
# Nova-settings.txt under NVRT_HOME, or in the repository folder by default. The script reads it at each start.
#
# Build first (README). Run from a normal window, not as administrator. Each run writes a log to
# the logs folder under NVRT_HOME (default %LOCALAPPDATA%\Nova).
# Every NVRT_... switch is described in a comment where the code reads it.
param(
    [Parameter(Mandatory)][string]$Exe,
    # fast (the default): the fast build in target\fast, roughly 3 minutes from an empty build, but not optimised
    # as one unit; release: the fully optimised one, 10-15 minutes to build, for performance tests;
    # fullrelease: release with profile-guided optimisation (scripts\pgo.ps1) in target\fullrelease, made over two
    # starts: the first plays an instrumented build that records the profile, the next builds with it.
    [ValidateSet('diag', 'fast', 'release', 'fullrelease')][string]$Build = 'fast',
    # The build's nova.exe and Nova.pdb deleted before it is built; with fullrelease, also the recorded
    # profile (target\pgo-data), so stage 1 (the instrumented build and its recorded run) runs again.
    # Not passed on by the F1 menu's restart.
    [switch]$Rebuild,
    [switch]$SeriesS,
    # 1440: output and scene 2560x1440 (Series X, the image is patched); 1080to1440: scene 1920x1080 upscaled by
    # the title; 4k: the stock Series X output (3840x2160).
    [ValidateSet('1440', '1080to1440', '4k')][string]$Res = '1440',
    # DLSS Super Resolution in place of the title's upscaling; needs NVIDIA Streamline (README).
    [ValidateSet('off', 'dlaa', 'quality', 'balanced', 'performance', 'ultraperformance')][string]$Dlss = 'quality',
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
    # even on an RTX 40/50; 2X only). FSR 3 needs AMD's FidelityFX DLLs (NVRT_FIDELITYFX_DIR, else
    # amd-sdk\FidelityFX\bin here, where Get-AMD-FSR.cmd puts them) and DLSS for the upscaling, on either console.
    # fsr4 (experimental, as `Nova play --fg-type fsr4`): AMD's PC upscaler in place of DLSS (FSR 4 on RDNA 4,
    # NVRT_PC_FSR), its scene at -Dlss's size (quality where -Dlss is off), and with -FrameGen FSR 4 frame
    # generation (NVRT_FSR_FRAMEGEN=4, 2X). Same DLLs.
    [ValidateSet('auto', 'dlss', 'fsr', 'fsr4')][string]$FgType = 'auto',
    # Frames begin every 1/Fps s whatever the title asks (it asks 1/30). 1000, the default: no cap, a frame
    # begins as soon as the last is done. 30: the title's own rate.
    [ValidateRange(1, 1000)][int]$Fps = 1000,
    # -Fps also gives the title its own frame rate (NVRT_FRAME_INTERVAL_MS), so that its simulation steps by the
    # time that passed: with only our clock faster, each frame still moved game time 1/30 s and above 30 fps the game
    # ran fast. -FixedStep: our clock alone (NVRT_FRAME_INTERVAL_US), as before.
    [switch]$FixedStep,
    [switch]$ForceMfg,
    # Every shader and the loading pipelines made first (`Nova preload`), then the game; the F1 menu's
    # PRELOAD SHADERS starts this again with it.
    [switch]$Preload,
    # The preload shows its progress in a window (scripts\preload-window.ps1) over the title's own splash screen
    # (SplashScreenImage in MicrosoftGame.config beside -Exe), or over the picture -Splash names: a file, or an
    # http(s) URL fetched once into splash under NVRT_HOME (default %LOCALAPPDATA%\Nova). -NoPreloadWindow: in this window only.
    [string]$Splash = '',
    [switch]$NoPreloadWindow,
    [switch]$WarmUsed,
    # What the F1 menu saved (Nova-settings.txt) is left out: this call's options stand. For runs
    # that are compared with each other: a saved DLSS mode went over "-Dlss off" otherwise.
    [switch]$NoMenu,
    # Switches to add or override: a hashtable (`-More @{NVRT_X='1'}`), or, where a hashtable
    # cannot be written — Steam's launch options hand every argument over as it was typed, and
    # anything else starting this with -File does too, and no parameter can be given twice —
    # `NAME=VALUE`, several of them comma-separated in one `-More`; `NAME=` unsets a switch.
    [object[]]$More = @(),
    # Overrides the saved preload worker count for this start. Zero uses each tool's default.
    [ValidateRange(0, 2147483647)][int]$PrecompileJobs,
    [string]$Language
)
$repo = Split-Path $PSScriptRoot -Parent
. (Join-Path $PSScriptRoot 'preload-window.ps1')
$preloadWindow = $null
# The F1 menu's "PRELOAD SHADERS" restarts this with -Preload (and NVRT_PRELOAD=1, read here before the
# switches below are cleared).
$preload = $Preload -or $env:NVRT_PRELOAD -eq '1'
# Its "CLEAR SHADER CACHE" restarts this with NVRT_CLEAR_SHADERS=1 (read here too): the shaders and pipelines
# made so far are deleted before the game starts (`Nova clear-shaders`).
$clearShaders = $env:NVRT_CLEAR_SHADERS -eq '1'
# What the F1 menu saved: its own choices (NVRT_MENU_...) stand in for this script's options, and its
# switches go over the settings below. An empty value unsets a switch.
$homeDir = if ($env:NVRT_HOME) { $env:NVRT_HOME } else { Join-Path $env:LOCALAPPDATA 'Nova' }
$homeDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($homeDir)
# The child starts from the repository folder. Keep the profile relative to this invocation.
if ($env:NVRT_HOME) { $env:NVRT_HOME = $homeDir }
$menuDir = if ($env:NVRT_HOME) { $homeDir } else { $repo }
$menuFile = Join-Path $menuDir 'Nova-settings.txt'
$env:NVRT_MENU_FILE = $menuFile
if ($Language -and $Language.Trim()) { $env:NVRT_MENU_LANGUAGE = $Language.Trim() }
$NovaMessages = Get-NovaMessages (Get-NovaLanguage -SettingsFile $menuFile)
$menu = [ordered]@{}
if (-not $NoMenu -and (Test-Path -LiteralPath $menuFile)) {
    # F1 writes UTF-8 without a BOM. Keep compatibility with older local files.
    $settingsPath = (Get-Item -LiteralPath $menuFile).FullName
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    try {
        $text = $utf8.GetString([IO.File]::ReadAllBytes($settingsPath))
        $menuLines = $text.TrimStart([char]0xfeff) -split '\r\n|\n|\r'
    } catch [Text.DecoderFallbackException] {
        $menuLines = Get-Content -LiteralPath $menuFile
    }
    foreach ($line in $menuLines) {
        if ($line -match '^\s*(NVRT_[A-Z0-9_]+)\s*=(.*)$') { $menu[$Matches[1]] = $Matches[2].Trim() }
    }
}
$fpsWanted = $Fps
if ($menu.Contains('NVRT_MENU_CONSOLE')) { $SeriesS = $menu['NVRT_MENU_CONSOLE'] -eq 'series-s' }
if ($menu['NVRT_MENU_RES'] -in '1440', '1080to1440', '4k') { $Res = $menu['NVRT_MENU_RES'] }
$hasSavedDlss = $menu['NVRT_MENU_DLSS'] -in 'off', 'dlaa', 'quality', 'balanced', 'performance', 'ultraperformance'
if ($hasSavedDlss) { $Dlss = $menu['NVRT_MENU_DLSS'] }
$timesWanted = $FrameGenX
if ($menu.Contains('NVRT_MENU_FRAMEGEN')) {
    # 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    $FrameGen = $menu['NVRT_MENU_FRAMEGEN'] -match '^[1-6]$'
    if ($menu['NVRT_MENU_FRAMEGEN'] -match '^[2-6]$') { $timesWanted = [int]$menu['NVRT_MENU_FRAMEGEN'] }
}
if ($menu['NVRT_MENU_FG_TYPE'] -in 'auto', 'dlss', 'fsr', 'fsr4') { $FgType = $menu['NVRT_MENU_FG_TYPE'] }
# F1's FORCE 3X ON RTX 40: MFG Unlocker (github.com/dashdogy/MFG-Unlocker, someone else's MIT mod, fetched and
# checked by scripts\get-mfg-unlocker.ps1) loaded by nova.exe, and 3x where frame generation is on at 2x. The
# layer keeps 2x if the card still reports one generated frame at most.
if ($menu.Contains('NVRT_FORCE_MFG_RTX40')) { $ForceMfg = $menu['NVRT_FORCE_MFG_RTX40'] -eq '1' }
if ($ForceMfg -and $timesWanted -eq 2) { $timesWanted = 3 }
if ($menu['NVRT_MENU_FPS'] -match '^\d+$' -and [int]$menu['NVRT_MENU_FPS'] -ge 1 -and [int]$menu['NVRT_MENU_FPS'] -le 1000) { $fpsWanted = [int]$menu['NVRT_MENU_FPS'] }
# Pipeline workers raise shader-build throughput but also increase the startup memory peak.
# Use fewer on 16 GiB hosts; `-More` can still override this for a specific run.
$physicalRam = (Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction SilentlyContinue).TotalPhysicalMemory
$pipelineWorkers = '8'
if ($physicalRam) { $pipelineWorkers = if ($physicalRam -le 16GB) { '4' } else { '12' } }
$settings = @{
    # Submission and copy machinery
    # Left off: NVRT_RELAY=2, as fast as off on an RTX 5070 Ti (26.9 against 27.4 fps, the first cutscene's diner
    # and the prologue's cell, release, every pipeline warmed) with more frames over 50 ms, and the switch
    # fxceless/Nova-fork #89 found characters' skin missing with on an RTX 5070 Laptop.
    NVRT_THIN = '1'; NVRT_JOIN_PARTS = '8'; NVRT_RELAY_COPY = '1'; NVRT_WIDE_BACK = '1'
    NVRT_CARD_REHASH_RUNS = '1'; NVRT_JOIN_COPIES = '1'; NVRT_CARD_STEPS = '2'
    # Not NVRT_CARD_AWAKE (a compute job kept running between submissions): slower in the game, 17.4 fps against
    # 19.0 on an RTX 4070 Ti SUPER, and it held a menu back (#771). -More @{NVRT_CARD_AWAKE='1'} turns it on.
    NVRT_CARD_BUFFERS_MIN_KB = '64'; NVRT_INDIRECT_WINDOW = '1'; NVRT_INDIRECT_BATCH = '2'
    NVRT_UPLOAD_AHEAD = '1'; NVRT_SHOW_AFTER = '1'; NVRT_MAP_THREADS = '1'
    # Shader writes into big write-combined copies stay on the card (-5 ms a frame)
    NVRT_WC_NO_BACK = '1'; NVRT_WC_NO_BACK_MIN_KB = '1024'
    # The title's page-mapping copies kept without Windows views (no cutscene freezes at scene cuts)
    NVRT_SOFT_VIEWS = 'copies'
    # Textures: pool with no blocks made ahead, 24 ms a pass with catch-up, levels not on demand (as play mode, #205)
    NVRT_TEXTURE_POOL = '1'; NVRT_RIPE_BLOCKS = '0'; NVRT_TEXTURE_NO_WAIT = '1'; NVRT_TEXTURE_CATCHUP = '1'
    NVRT_TEXTURE_STAGE_MS = '24'; NVRT_LEVELS_ON_DEMAND = '0'
    # NVRT_POOL_SMALL=auto, as play mode: small textures at 4 KiB in blocks of their own with a discrete NVIDIA
    # card (about 2.4 GB less on the card at the bench); other cards keep 64 KiB steps until tested
    NVRT_PRELUDE_UPLOADS = '1'; NVRT_SHOW_NEW_LATER = '1'; NVRT_POOL_SMALL = 'auto'; NVRT_TABLED_REREAD = '1'
    NVRT_QUEUE_HOST_TEXTURES = '0'
    # Descriptor heaps' records
    NVRT_HEAP_SYNC_FIRST = '1'; NVRT_SYNC_IN_PLACE = '1'; NVRT_SPANS_QUICK = '1'; NVRT_SYNC_FINE = '1'
    NVRT_HEAP_SYNC_AT_SUBMIT = '1'
    # A frame's texture passes within 8 ms together; helpers woken at each submission's start (foxhound 0.2.0-pre.4,
    # from its PR #13); the layer's threads a frame waits for above normal priority (foxhound 0.2.0-pre.3). As `Nova play`.
    NVRT_TEXSPK_PASS_MS = '8'; NVRT_PASSES_HOT = '1'; NVRT_HELPER_PRIORITY = '1'
    # Light without the title's ray tracing: an estimate of indirect light and of reflections
    NVRT_AMBIENT = '0.8'
    # Pixel programs keep the console's early depth test
    NVRT_EARLY_DEPTH = '1'
    # 默认跳过人脸重定位和热浪；人脸重定位的新 Wave32 路径由 PLAY_FACES_FIX 启用。
    # Left out: the face-relocation compute and the heat-haze pass
    NVRT_LEAVE_OUT = '02384a60fda6f2d0,731a39171b568298'
    # Pipelines the title makes are written down, so `Nova warm` can make them ahead
    NVRT_PIPELINE_BOOK = '1'
    # Fewer makers on 16 GiB hosts reduce shader-build peak memory; `-More` can override.
    # Pipelines the library cannot hold are made again every start. The wait stays at 500 ms: at 50 ms a pass
    # a face needs is dropped.
    NVRT_PIPELINE_WORKERS = $pipelineWorkers
    # Memory stack (skornuta): unused texture slots given back, old allocators taken anew, small buffers packed
    NVRT_SLOT_EVICT = '1'
    NVRT_ALLOCATOR_TRIM = '1'
    NVRT_BUDGET_PACK = '1'
    # (Not NVRT_WAIT_RESIDENT, NVRT_AHEAD_CARD_PCT, NVRT_BUFFERS_KEPT or NVRT_AHEAD_NORMAL any more:
    # `Nova play` does not set them, and a player's GPU hang after 25 minutes had them on, #205.)
}
# PCs with 16 GB of RAM or less: the host copies of title memory are cut on a 1 MiB grid, and an ask without a
# length (a root view) takes its 4 MiB cell from its own 256 KiB step on, not from the cell's start. Measured on an
# RTX 5060 Laptop (8 GB) with 16 GB of RAM, Series S, the prison's day room (diagnostics build, memory line): the
# windows 3,400 -> 2,598 MB, of them those asked for without a length 2,732 -> 980 MB, the card's share of the PC's
# memory 6.0 -> 5.2 GB, and the slowest tenth of seconds 3.7 -> 11.9 fps (median 14.0 -> 14.4); release build,
# median 16.0 -> 16.4 fps. -More @{NVRT_WINDOW_KB='4096'} restores the 4 MiB grid.
$ramGb = try { (Get-CimInstance Win32_ComputerSystem -ErrorAction Stop).TotalPhysicalMemory / 1GB } catch { 0 }
if ($ramGb -gt 0 -and $ramGb -le 16.5) {
    $settings.NVRT_WINDOW_KB = '1024'; $settings.NVRT_WINDOW_TAILS = '1'
}
if (-not $SeriesS) {
    if ($Res -eq '1440') { $settings.NVRT_NATIVE_1440P = '1' }
    elseif ($Res -eq '1080to1440') { $settings.NVRT_RENDER_1080P = '1' }
}
# Where nova.exe keeps NVIDIA's and AMD's files (its get-dlss and get-fsr, and its first start): NVRT_HOME,
# else %LOCALAPPDATA%\Nova. Looked in after this repository's own folders, as nova.exe looks there before
# its own: without it, a PC set up with nova.exe ran this launcher without DLSS and said so only in this
# window (an RTX 5070 Ti, 2026-11-28: six measured runs with the title's own upscaling instead of DLSS Quality).
$NovaHome = if ($env:NVRT_HOME) { $env:NVRT_HOME } else { Join-Path $env:LOCALAPPDATA 'Nova' }
if ($Dlss -ne 'off' -and $FgType -ne 'fsr4') {
    # NVIDIA's files: where NVRT_STREAMLINE_DIR says, else where Get-NVIDIA-DLSS.cmd puts them, else nova.exe's.
    $sl = if ($env:NVRT_STREAMLINE_DIR) { $env:NVRT_STREAMLINE_DIR } else {
        @((Join-Path $repo 'nvidia-sdk\Streamline\bin\x64'), (Join-Path $NovaHome 'nvidia-sdk\Streamline\bin\x64')) |
        Where-Object { Test-Path -LiteralPath (Join-Path $_ 'sl.interposer.dll') } | Select-Object -First 1
    }
    if (-not $sl) { $sl = Join-Path $repo 'nvidia-sdk\Streamline\bin\x64' }
    if (Test-Path -LiteralPath (Join-Path $sl 'sl.interposer.dll')) {
        # Absolute: the title is started from the repository's folder, where a relative path is not found.
        $sl = (Resolve-Path -LiteralPath $sl).ProviderPath
        $settings.NVRT_DLSS = '1'; $settings.NVRT_DLSS_MODE = $Dlss; $settings.NVRT_STREAMLINE_DIR = $sl
        if ($FrameGen) { $settings.NVRT_FRAMEGEN = '1'; $settings.NVRT_FRAMEGEN_X = [string]$timesWanted }
        elseif ($FrameGenReady -and -not $NoFrameGenReady) { $settings.NVRT_FRAMEGEN = '1'; $settings.NVRT_FRAMEGEN_X = '0' }   # ready, off
        # Frame generation takes 1.5 to 2 GB of the card's memory, which the layer otherwise fills with textures up
        # to nine tenths of its budget (on a 12 GB card it then ran out: no generated frames). On from the start, it
        # is left a fifth of the budget; ready but off, a little less is held back.
        if ($settings.NVRT_FRAMEGEN -eq '1') {
            $settings.NVRT_TEXTURE_ROOM_PERCENT = if ($FrameGen -and $timesWanted -gt 2) { '74' } elseif ($FrameGen) { '80' } else { '86' }
            # (held back only when a frame-generation backend was made available on this adapter)
            $settings.NVRT_FRAMEGEN_ROOM_RESERVE = '1'
        }
    }
    else {
        Write-Host ((Get-NovaText 'launcher.sdk.nvidia_missing') -f $sl)
        Write-Host (Get-NovaText 'launcher.sdk.nvidia_fetch')
    }
}
# AMD's FidelityFX DLLs: where NVRT_FIDELITYFX_DIR says, else where Get-AMD-FSR.cmd puts them, else nova.exe's.
$fx = if ($env:NVRT_FIDELITYFX_DIR) { $env:NVRT_FIDELITYFX_DIR } else {
    @((Join-Path $repo 'amd-sdk\FidelityFX\bin'), (Join-Path $NovaHome 'amd-fidelityfx')) |
    Where-Object { Test-Path -LiteralPath (Join-Path $_ 'amd_fidelityfx_framegeneration_dx12.dll') } | Select-Object -First 1
}
if (-not $fx) { $fx = Join-Path $repo 'amd-sdk\FidelityFX\bin' }
if (Test-Path -LiteralPath $fx) { $fx = (Resolve-Path -LiteralPath $fx).ProviderPath }
# -FgType fsr4: AMD's PC upscaler takes the title's upscalings, as `Nova play --fg-type fsr4` sets it up
# (play.rs). Its scene at -Dlss's size, quality where that is off: with frame generation and no mode named the
# layer keeps the scene at the output's size, which on an RX 9070 XT (2026-11-29) rendered 2560x1440 with
# nothing upscaled and fell from about 22 to 3 fps once a save was loaded.
if ($FgType -eq 'fsr4') {
    $settings.NVRT_PC_FSR = '1'; $settings.NVRT_FIDELITYFX_DIR = $fx
    $settings.NVRT_DLSS_MODE = if ($Dlss -eq 'off') { 'quality' } else { $Dlss }
    if (-not (Test-Path -LiteralPath (Join-Path $fx 'amd_fidelityfx_upscaler_dx12.dll'))) {
        Write-Host ((Get-NovaText 'launcher.sdk.fsr_missing') -f $fx)
        Write-Host (Get-NovaText 'launcher.sdk.fsr_fetch')
    }
}
# AMD FSR 3 frame generation: made ready as DLSS Frame Generation is (on, or ready and off for the F1 menu).
# auto: the layer uses it only where DLSS Frame Generation does not run; fsr: DLSS Frame Generation is not asked;
# fsr4: FSR 4 frame generation on AMD's PC upscaler, without DLSS.
if ($FgType -ne 'dlss' -and ($FrameGen -or ($FrameGenReady -and -not $NoFrameGenReady))) {
    # Asked whatever is here: the layer checks the files and the card, and the start's notice (on the picture for
    # its first 30 s, and in this window) says what runs and why not. Without DLSS it stays off, on either
    # console: it needs DLSS for the upscaling.
    $settings.NVRT_FSR_FRAMEGEN = if ($FgType -eq 'fsr4') { '4' } else { '1' }; $settings.NVRT_FIDELITYFX_DIR = $fx
    if (-not (Test-Path -LiteralPath (Join-Path $fx 'amd_fidelityfx_framegeneration_dx12.dll'))) {
        Write-Host ((Get-NovaText 'launcher.sdk.fsr3_missing') -f $fx)
        Write-Host (Get-NovaText 'launcher.sdk.fsr3_fetch')
    }
    if ($FgType -in 'fsr', 'fsr4') { $settings.Remove('NVRT_FRAMEGEN') }
    if (-not $settings.NVRT_FRAMEGEN_X) { $settings.NVRT_FRAMEGEN_X = if ($FrameGen) { [string]$timesWanted } else { '0' } }
    if (-not $settings.NVRT_TEXTURE_ROOM_PERCENT) {
        $settings.NVRT_TEXTURE_ROOM_PERCENT = if ($FrameGen) { '80' } else { '86' }
        $settings.NVRT_FRAMEGEN_ROOM_RESERVE = '1'
    }
}
if ($FixedStep) { $settings.NVRT_FRAME_INTERVAL_US = [string][int][math]::Round(1000000 / $fpsWanted) }
elseif ($fpsWanted -ge 1000) {
    # No wait of ours, and the title told 59 (not its "no limit", which halves a per-frame scale of its own):
    # real speed from 15 to 59 rendered frames a second, measured 0.985x at 30-36.
    $settings.NVRT_FRAME_INTERVAL_MS = '0'; $settings.NVRT_TITLE_FPS = '59'
}
else { $settings.NVRT_FRAME_INTERVAL_MS = ([math]::Round(1000 / $fpsWanted, 3)).ToString([Globalization.CultureInfo]::InvariantCulture) }
if ($env:NVRT_PRELOAD_JOBS) { $settings.NVRT_PRELOAD_JOBS = $env:NVRT_PRELOAD_JOBS }
$asked = @{}   # switches the F1 menu or -More set: play mode's defaults never replace them
foreach ($k in $menu.Keys) {
    if ($k -like 'NVRT_MENU_*') { continue }
    if ($k -eq 'NVRT_FRAMEGEN_X' -and $menu.Contains('NVRT_MENU_FRAMEGEN')) { continue }
    $asked[$k] = $true
    if ($k -eq 'NVRT_TEXTURE_ROOM_PERCENT') { $settings.Remove('NVRT_FRAMEGEN_ROOM_RESERVE') }
    if ($menu[$k]) { $settings[$k] = $menu[$k] } else { $settings.Remove($k) }
}
# F1's RAY TRACING row, as nova.exe play does it (play.rs): one of the two switches, over older
# lines. Left out here, the choice never reached the game and the row showed nothing (#155).
if ($menu['NVRT_MENU_RT'] -in 'off', 'software', 'hardware') {
    $settings.Remove('NVRT_BVH_BUILDER'); $settings.Remove('NVRT_HW_RT')
    if ($menu['NVRT_MENU_RT'] -eq 'software') { $settings.NVRT_BVH_BUILDER = '1' }
    elseif ($menu['NVRT_MENU_RT'] -eq 'hardware') { $settings.NVRT_HW_RT = '1' }
}
# -More: a hashtable from a PowerShell window, or NAME=VALUE strings where one cannot be written
# (Steam's launch options, and anything else that starts this with -File, hand the arguments over
# as they were typed).
$moreSettings = [ordered]@{}
foreach ($item in $More) {
    if ($item -is [System.Collections.IDictionary]) {
        foreach ($k in $item.Keys) { $moreSettings["$k"] = "$($item[$k])" }
        continue
    }
    # A command line PowerShell did not split itself (Steam's, and -File's): the pairs may be
    # comma-separated there. A comma inside a value is left alone — NVRT_LEAVE_OUT has one —
    # so only a comma in front of another NAME= separates.
    foreach ($pair in ("$item" -split ',(?=\s*NVRT_[A-Z0-9_]+\s*=)')) {
        if ($pair -match '^\s*(NVRT_[A-Z0-9_]+)\s*=(.*)$') {
            $moreSettings[$Matches[1]] = $Matches[2].Trim()
        }
        elseif ("$pair") {
            Write-Host ((Get-NovaText 'launcher.args.invalid_more') -f $pair)
        }
    }
}
foreach ($k in $moreSettings.Keys) {
    $asked[$k] = $true
    if ($k -eq 'NVRT_TEXTURE_ROOM_PERCENT') { $settings.Remove('NVRT_FRAMEGEN_ROOM_RESERVE') }
    if ($moreSettings[$k]) { $settings[$k] = $moreSettings[$k] } else { $settings.Remove($k) }
}
if ($env:NVRT_MENU_LANGUAGE) { $settings.NVRT_MENU_LANGUAGE = $env:NVRT_MENU_LANGUAGE }
if ($PSBoundParameters.ContainsKey('PrecompileJobs')) { $settings.NVRT_PRELOAD_JOBS = [string]$PrecompileJobs }
# Use the same choice in the preload child, which would otherwise read its own settings file.
if (-not $settings.NVRT_PRELOAD_JOBS) { $settings.NVRT_PRELOAD_JOBS = '0' }
# A held mouse that is not put back in the middle stops at the window's edge, and with it the turning.
if ($settings.NVRT_MOUSE_CAPTURE -eq '1' -and -not $settings.Contains('NVRT_MOUSE_WARP')) { $settings.NVRT_MOUSE_WARP = '1' }
# Mouse and keyboard (F1, MOUSE AND KEYBOARD), as nova.exe play does it (play.rs): the keys and
# sensitivity in bindings.ini in %LOCALAPPDATA%\Nova (NVRT_HOME if set), written with the
# repository's defaults the first time, and the game started with it. Without that file named, the game
# had no mouse and keyboard however the menu was set, and KEY BINDINGS asked to turn them on (#1369).
# A NVRT_MNK_BINDINGS given with -More names another file.
if ($settings.NVRT_MNK -eq '1' -and -not $settings.NVRT_MNK_BINDINGS) {
    $mnkHome = if ($env:NVRT_HOME) { $env:NVRT_HOME } else { Join-Path $env:LOCALAPPDATA 'Nova' }
    $bindings = Join-Path $mnkHome 'bindings.ini'
    if (-not (Test-Path -LiteralPath $bindings)) {
        New-Item -ItemType Directory -Force -Path $mnkHome | Out-Null
        # A copy that fails when the file is there, so the player's own keys are never written over
        # (a file made since the check above, or one the check could not see); as play.rs does it.
        try { [System.IO.File]::Copy((Join-Path $repo 'bindings.ini'), $bindings, $false) } catch { }
    }
    if (Test-Path -LiteralPath $bindings) {
        $settings.NVRT_MNK_BINDINGS = $bindings
        Write-Host ((Get-NovaText 'launcher.input.bindings') -f $bindings)
    }
}
$console = if ($SeriesS) { 'series-s' } else { 'series-x' }
# For the menu: what it shows as the current choices, where it saves, and how it starts the game again
# (-More is not carried over a restart from the menu).
$settings.NVRT_MENU_CONSOLE = $console
$settings.NVRT_MENU_RES = $Res
$settings.NVRT_MENU_DLSS = if ($hasSavedDlss -or $settings.NVRT_DLSS -eq '1') { $Dlss } else { 'off' }
# F1's Series S PICTURE SIZE, as nova.exe play does it (play.rs `s_output_switches`): a larger output only
# with DLSS on, and the saved choice handed back to F1. Left out here, it never reached the game and F1
# showed 1920x1080 again after a restart (#22). A switch the settings file or -More names wins.
$sOut = $menu['NVRT_MENU_S_OUT']
if ($SeriesS -and $sOut -in '1440', '4k') {
    if ($settings.NVRT_DLSS -eq '1') {
        if (-not $asked.Contains('NVRT_NATIVE_1440P')) { $settings.NVRT_NATIVE_1440P = '1' }
        if ($sOut -eq '4k' -and -not $asked.Contains('NVRT_NATIVE_SIZE')) { $settings.NVRT_NATIVE_SIZE = '3840x2160' }
        $settings.NVRT_MENU_S_OUT = $sOut
    }
    else {
        Write-Host "PICTURE SIZE $sOut needs DLSS on: the game's 1920x1080 this start"
        $settings.NVRT_MENU_S_OUT = ''
    }
}
if ($ForceMfg -and $settings.NVRT_DLSS -eq '1') {
    $mfgDir = Join-Path $env:LOCALAPPDATA 'Nova\mfg-unlocker'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'get-mfg-unlocker.ps1') -To $mfgDir
    $mfgDll = Join-Path $mfgDir 'MFGUnlocker.dll'
    if (Test-Path -LiteralPath $mfgDll) {
        $settings.NVRT_MFG_UNLOCKER = '1'; $settings.NVRT_MFG_UNLOCKER_DLL = $mfgDll; $settings.NVRT_FORCE_MFG_RTX40 = '1'
    }
    else {
        Write-Warning (Get-NovaText 'launcher.sdk.mfg_missing')
    }
}
$settings.NVRT_MENU_FRAMEGEN = if ($settings.NVRT_FRAMEGEN -eq '1' -or $settings.NVRT_FSR_FRAMEGEN -in '1', '4') { [string]$settings.NVRT_FRAMEGEN_X } else { '0' }
$settings.NVRT_MENU_FG_TYPE = $FgType
$settings.NVRT_MENU_RT = if ($settings.NVRT_HW_RT -eq '1') { 'hardware' } elseif ($settings.NVRT_BVH_BUILDER -eq '1') { 'software' } else { 'off' }
$settings.NVRT_MENU_FPS = [string]$fpsWanted
$settings.NVRT_MENU_FILE = $menuFile
$settings.NVRT_MENU_PLAY = $MyInvocation.MyCommand.Path
$settings.NVRT_MENU_CWD = $PWD.ProviderPath
$settings.NVRT_MENU_ARGS = "-Exe `$env:NVRT_MENU_EXE -Build $Build$(if ($FrameGenReady -and -not $NoFrameGenReady) { ' -FrameGenReady' })$(if ($FixedStep) { ' -FixedStep' })" +
$(if ($Splash) { " -Splash '$($Splash -replace "'", "''")'" }) + $(if ($NoPreloadWindow) { ' -NoPreloadWindow' })

if ($Build -eq 'fast') {
    # Said at every start, so a frame rate or a report from this build is not taken for a release build's;
    # before the build, so it is read while cargo works and not lost above its output.
    Write-Host ('This is not a release build: This is a fast build (target/fast), which makes' + "`n" +
        'compiling much faster, at the cost of a slight performance penalty. If you are' + "`n" +
        'testing performance, or creating a release build, generate a fully optimized' + "`n" +
        'build using the -Build release parameter (10-15 minutes).' + "`n" +
        'If this is a release for public consumption, use the ''fullrelease'' build type,' + "`n" +
        'which can take over 1 hour to run') -ForegroundColor Yellow
} elseif ($Build -eq 'fullrelease') {
    # Said before the build, as its first start alone can be an hour of building and recording.
    Write-Host ('This is a fullrelease build (target/fullrelease): it generates a completely optimized' + "`n" +
        'build, laid out by how the game runs (profile-guided optimization), for releases' + "`n" +
        'for public consumption. It takes a long time: an instrumented build and a recorded' + "`n" +
        'run first, then a build that can take over 1 hour. For performance testing, use' + "`n" +
        'a release build (-Build release, 10-15 minutes); for normal development, use' + "`n" +
        'the fast build (the default, no -Build).') -ForegroundColor Yellow
}
# fullrelease has folders of its own, one per stage: each builds with other compiler flags (pgo.ps1's RUSTFLAGS),
# and in one folder each would rebuild everything the other made; in target\release, so would every -Build
# release start. Stage 1 (instrumented) in target\pgo-stage1, stage 2 (the optimised exe) in target\fullrelease.
$pgoStage1Dir = Join-Path $repo 'target\pgo-stage1'
$pgoStage2Dir = Join-Path $repo 'target\fullrelease'
$Nova = if ($Build -eq 'fullrelease') { Join-Path $pgoStage2Dir 'release\nova.exe' } else { Join-Path $repo "target\$Build\nova.exe" }
$pgoTraining = $false
$pgoStage2 = $false
# fullrelease's stage 2, run straight after stage 1's recorded run or at a start that finds the profile
# recorded: built with the profile, then where the exe is and a command to try it. The game is not
# started: a build for release is not played from here, it is the file to hand out (2026-12-04).
function Complete-FullRelease {
    # The game's switches from stage 1 are left in this window; the build reads none of them
    # (NVRT_BUILD_NAME only), but stage 2 is built as from a clean window all the same.
    Get-ChildItem Env:NVRT_* -ErrorAction SilentlyContinue | Where-Object { $_.Name -notin 'NVRT_HOME', 'NVRT_CONFIG' } |
        ForEach-Object { Remove-Item "Env:$($_.Name)" }
    Remove-Item Env:LLVM_PROFILE_FILE -ErrorAction SilentlyContinue
    # Before stage 2, whose own output is too long to find this in afterwards. rustc warns "function control
    # flow change detected (hash mismatch)" for each function changed since stage 1 recorded the profile,
    # and builds those without it.
    Write-Host (Get-NovaText 'launcher.build.pgo_hash_mismatch') -ForegroundColor Yellow
    $began = Get-Date
    $final = Join-Path $pgoStage2Dir 'release\nova.exe'
    Push-Location -LiteralPath $repo
    try { & (Join-Path $PSScriptRoot 'pgo.ps1') use -TargetDir $pgoStage2Dir; $built = $true }
    catch { Write-Host "$_"; $built = $false }
    finally { Pop-Location }
    if (-not $built) { Write-Host ((Get-NovaText 'launcher.build.failed') -f $final); exit 1 }
    if (-not (Test-Path -LiteralPath $final)) { Write-Host ((Get-NovaText 'launcher.build.output_missing') -f $final); exit 1 }
    # The command takes the game's exe, not its folder (Nova play does not look inside a folder).
    $game = $Exe
    if (Test-Path -LiteralPath $game -PathType Container) { . (Join-Path $PSScriptRoot 'find-title.ps1'); $game = Find-TitleExe $game }
    if (Test-Path -LiteralPath $game) { $game = (Resolve-Path -LiteralPath $game).ProviderPath }
    Write-Host ''
    Write-Host ((Get-NovaText 'launcher.build.pgo_done') -f $final, ((Get-Date) - $began).TotalMinutes) -ForegroundColor Green
    Write-Host "  & '$final' play '$game'"
    exit 0
}
if ($Rebuild) {
    # -Rebuild: this build's exe and pdb go first. With fullrelease, everything of it: both stages' folders
    # whole, the recorded profile (target\pgo-data: the game's world-*.profraw, the merged profile and the
    # helpers' others\) and target\pgo (both stages shared it until 2026-12-04), so stage 1 is built and
    # recorded again from nothing. For a profile the code has since moved away from (the "hash mismatch"
    # warnings of stage 2).
    $gone = if ($Build -eq 'fullrelease') {
        @($pgoStage1Dir, $pgoStage2Dir, (Join-Path $repo 'target\pgo-data'), (Join-Path $repo 'target\pgo'))
    } else { @($Nova, [IO.Path]::ChangeExtension($Nova, 'pdb')) }
    foreach ($item in $gone) {
        if (-not (Test-Path -LiteralPath $item)) { continue }
        try { Remove-Item -LiteralPath $item -Recurse -Force -ErrorAction Stop; Write-Host "Rebuild: deleted $item" }
        catch { Write-Host "Rebuild: can't delete $item (is the game still running?): close it, then start this again."; exit 1 }
    }
}
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    # cargo runs at every start, not only when nova.exe is missing: built once, the exe went on starting
    # after a git pull, and the game played was not the checkout's. Cargo rebuilds only what changed; with
    # nothing changed it compiles and links nothing (0.35 s for the release build, 2026-12-03).
    Write-Host (Get-NovaText 'launcher.build.building')
    Push-Location -LiteralPath $repo
    try {
        if ($Build -eq 'diag') { cargo build --locked --profile diag -p Nova --features diagnostics }
        elseif ($Build -eq 'fast') { cargo build --locked --profile fast -p Nova }
        elseif ($Build -eq 'release') { cargo build --release --locked -p Nova }
        else {
            # A profile of the game recorded (world-*.profraw, named below; pgo.ps1 keeps it until the next
            # instrument): built with it. None yet: the instrumented build, and this start records it. Any
            # *.profraw is not enough: the instrumented exe's quick runs here (play-defaults, shader-model)
            # write one each as they end, and a start whose game was closed early went on to the 45 to 70
            # minute build with that profile of a second's helper (2026-12-04).
            # pgo.ps1's merge needs llvm-profdata, which rustup ships as llvm-tools (not installed by default).
            # Asked for here, at the start: missing, the profile run went ahead and the merge failed after it.
            # From the repository's folder, so it goes to the toolchain rust-toolchain.toml pins.
            $sysroot = "$(& rustc --print sysroot)".Trim()
            if (-not (Get-ChildItem (Join-Path $sysroot 'lib\rustlib\*\bin\llvm-profdata.exe') -ErrorAction SilentlyContinue)) {
                if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) { throw 'no llvm-profdata and no rustup to add it with: install llvm-tools for this toolchain' }
                Write-Host 'fullrelease: adding llvm-tools (llvm-profdata, to merge the profile) ...'
                rustup component add llvm-tools
                if ($LASTEXITCODE -ne 0) { throw "rustup component add llvm-tools failed ($LASTEXITCODE)" }
            }
            $pgo = Join-Path $PSScriptRoot 'pgo.ps1'
            if (Get-ChildItem (Join-Path $repo 'target\pgo-data') -Filter 'world-*.profraw' -ErrorAction SilentlyContinue) {
                # Recorded already (stage 2 not done, or done and this start looks again): stage 2, below.
                $pgoStage2 = $true
            }
            else {
                & $pgo instrument -TargetDir $pgoStage1Dir
                # This start plays stage 1's instrumented exe; stage 2's is built after it.
                $Nova = Join-Path $pgoStage1Dir 'release\nova.exe'
                $pgoTraining = $true
            }
            $global:LASTEXITCODE = 0   # pgo.ps1 throws when a step fails
        }
    }
    catch {
        Write-Host "$_"; $global:LASTEXITCODE = 1
    }
    finally { Pop-Location }
    # A failed build leaves the last nova.exe in place: started anyway, it would play the old code.
    if ($LASTEXITCODE -ne 0) { Write-Host ((Get-NovaText 'launcher.build.failed') -f $Nova); exit 1 }
    if ($pgoStage2) { Complete-FullRelease }
    if (-not (Test-Path -LiteralPath $Nova -PathType Leaf)) { Write-Host ((Get-NovaText 'launcher.build.output_missing') -f $Nova); exit 1 }
}
elseif (-not (Test-Path -LiteralPath $Nova -PathType Leaf)) {
    Write-Host ((Get-NovaText 'launcher.build.rust_missing') -f $Nova); exit 1
}
if ($pgoTraining) {
    # The instrumented exe writes its profile only when NVRT_EXIT_AFTER_WORLD_S ends it (pgo.ps1), so this
    # start sets it unless -More or the F1 menu gave one; closing the window records nothing. It counts from
    # the first frame of the world, not from the start: the instrumented build took 3 min 5 s to get there
    # (Series S, 2026-12-04), and a window closed 8 minutes after the start was 24 s short.
    if (-not $asked.ContainsKey('NVRT_EXIT_AFTER_WORLD_S')) { $settings.NVRT_EXIT_AFTER_WORLD_S = '300' }
    # Unattended to the world as well: Enter (A on the stand-in pad) every 3 s from 10 s, for up to 15 minutes,
    # passes the start screens and continues the save, as scripts\bench.ps1 does; NVRT_KEYS_UNTIL=world
    # stops it at the world's first frame, where A would skip cutscenes and talk to people. Keys given with
    # -More are left alone.
    if (-not $asked.ContainsKey('NVRT_KEYS')) {
        $settings.NVRT_KEYS = ((10..900 | Where-Object { $_ % 3 -eq 1 }) | ForEach-Object { "${_}:Enter" }) -join ','
        $settings.NVRT_KEYS_UNTIL = 'world'
        $settings.Remove('NVRT_KEYS_FROM')
    }
    # The profile runtime writes where LLVM_PROFILE_FILE says. This exe's other runs here go to others\, which
    # pgo.ps1 does not read; the game's is named world-<pid> just before it starts (below).
    $pgoData = Join-Path $repo 'target\pgo-data'
    $env:LLVM_PROFILE_FILE = Join-Path $pgoData 'others\%p.profraw'
    Write-Host ((Get-NovaText 'launcher.build.pgo_training') -f $settings.NVRT_EXIT_AFTER_WORLD_S) -ForegroundColor Yellow
}
if (-not (Test-Path -LiteralPath $Exe)) { Write-Host ((Get-NovaText 'launcher.file_missing') -f $Exe); exit 1 }
# Absolute before the folder changes below: the title is started from the repository's folder, where a
# relative path would not be found (the check above looks from the folder the launcher was started in).
$Exe = (Resolve-Path -LiteralPath $Exe).ProviderPath
# If the dump's folder is provided, append the real exe to it, so it is used later (eg, with preloading
# shaders)
if (Test-Path -LiteralPath $Exe -PathType Container) {
    . (Join-Path $PSScriptRoot 'find-title.ps1')
    $inside = Find-TitleExe $Exe
    if (-not $inside) { Write-Host ((Get-NovaText 'launcher.game_exe_missing') -f $Exe); exit 1 }
    $Exe = $inside
}
# Every translated shader is SM 6.6. Windows 10's own Direct3D 12 stops at 6.5, and with no D3D12\D3D12Core.dll
# beside nova.exe it makes no device at all ("none"); `Nova get-d3d12` fetches Microsoft's newer runtime
# there, as `Nova play` does. Asked only while that folder is missing; nothing is fetched at 6.6 or above.
if (-not (Test-Path -LiteralPath (Join-Path (Split-Path -Parent $Nova) 'D3D12\D3D12Core.dll'))) {
    $model = "$(& $Nova shader-model 2>$null | Select-Object -Last 1)".Trim()
    if ($model -notmatch '^\d+\.\d+$' -or [version]$model -lt [version]'6.6') {
        $displayModel = if ($model -match '^\d+\.\d+$') { $model } else { Get-NovaText 'launcher.sdk.no_device' }
        Write-Host ((Get-NovaText 'launcher.sdk.shader_model_too_low') -f $displayModel)
        & $Nova get-d3d12
        if ($LASTEXITCODE -ne 0 -and $model -match '^\d+\.\d+$') {
            Write-Host ((Get-NovaText 'launcher.sdk.d3d12_fetch_failed') -f $Nova)
            exit 1
        }
    }
}
# Play mode's own defaults (`Nova play-defaults`, play.rs's SETTINGS) under this start's options, the F1 menu's
# choices and -More: the two ways in start the game alike and cannot drift apart again (#205).
$defaults = & $Nova play-defaults 2>$null
if ($LASTEXITCODE -ne 0 -or -not $defaults) { throw "$Nova play-defaults gave no settings: rebuild nova.exe" }
foreach ($line in $defaults) {
    if ("$line" -match '^(NVRT_[A-Z0-9_]+)=(.*)$' -and -not $asked.ContainsKey($Matches[1])) { $settings[$Matches[1]] = $Matches[2] }
}
$settings.NVRT_MENU_EXE = $Exe
# The optional ReShade host has its own application directory. DXGI and its
# add-ons are discovered next to that executable, including at process start.
# For an RTX 40, install the full add-on edition of ReShade and the optional
# mavismmg/MFGAdaUnlock-RenoDx add-on in target/<build>/ada-mfg. In a new
# PowerShell session set $env:NVIDIA_ADA_MFG='1' and $env:NVIDIA_FRAMEGEN_X='4',
# then run .\PLAY_FRAMEGEN.cmd 3. The multiplier override accepts 2 through 6.
if ($env:NVIDIA_ADA_MFG -eq '1') {
    $hostDir = Join-Path (Split-Path -Parent $Nova) 'ada-mfg'
    foreach ($file in 'dxgi.dll', 'renodx-mfgunlock.addon64') {
        if (-not (Test-Path -LiteralPath (Join-Path $hostDir $file) -PathType Leaf)) {
            throw ((Get-NovaText 'launcher.sdk.ada_host_file_missing') -f $file, $hostDir)
        }
    }
    $hostExe = Join-Path $hostDir 'nova.exe'
    if (-not (Test-Path -LiteralPath $hostExe) -or (Get-FileHash $Nova).Hash -ne (Get-FileHash $hostExe).Hash) {
        Copy-Item -LiteralPath $Nova -Destination $hostExe -Force -ErrorAction Stop
    }
    $Nova = $hostExe
}
# Switches left over in this window are cleared; path settings and the card stay, as the launcher's KEPT
# keeps them (apps\nova\src\play.rs; Nova.toml gives the paths otherwise). Cleared, NVRT_HOME sent
# the preload's and the game's caches to %LOCALAPPDATA% (#751).
$paths = 'NVRT_MENU_PAD', 'NVRT_HOME', 'NVRT_ADAPTER', 'NVRT_CONFIG', 'NVRT_GAME_DIR', 'NVRT_CACHE_DIR', 'NVRT_DATA_DIR', 'NVRT_STREAMLINE_DIR', 'NVRT_FIDELITYFX_DIR', 'NVRT_LOG'
Get-ChildItem Env:NVRT_* -ErrorAction SilentlyContinue | Where-Object { $_.Name -notin $paths } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
# Play mode's defaults that are part of the shader translation key (apps\nova\src\play.rs): without them
# a cache made by `Nova preload` is never hit and every shader is translated again in play (#4067).
foreach ($k in 'NVRT_BVH_MISS', 'NVRT_NAN_SCRUB', 'NVRT_SAMPLED_MARKS') { if (-not $settings.ContainsKey($k)) { $settings[$k] = '1' } }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }

$logs = Join-Path $homeDir 'logs'; New-Item -ItemType Directory -Force $logs | Out-Null
$log = Join-Path $logs ('Nova-nvidia-{0:yyyyMMdd-HHmmss}-{1}.log' -f (Get-Date), $PID)
$writer = [IO.StreamWriter]::new($log, $false, [Text.UTF8Encoding]::new($false)); $writer.AutoFlush = $true
$writer.WriteLine("# console=$console build=$Build preload=$preload warm-used=$WarmUsed switches: " + (($settings.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ' '))
Write-Host "Log: $log"
Push-Location -LiteralPath $repo   # Nova.toml is read from here
try {
    if ($clearShaders) {
        & $Nova clear-shaders 2>&1 | ForEach-Object { $line = "$_"; $writer.WriteLine("# clear-shaders: $line"); $line }
    }
    if ($WarmUsed) {
        $warmArgs = @('warm', '--used')
        $workers = [uint64]0
        if ([uint64]::TryParse($settings.NVRT_PRELOAD_JOBS, [ref]$workers) -and $workers -gt 0) {
            $warmArgs += @('--jobs', [string]$workers)
        }
        & $Nova @warmArgs 2>&1 | ForEach-Object { $line = "$_"; $writer.WriteLine($line); $line }
        exit $LASTEXITCODE
    }
    if ($preload) {
        # With this start's switches (the translations depend on them); its lines go to the log too.
        Write-Host (Get-NovaText 'launcher.preload.begin')
        $began = Get-Date
        if (-not $NoPreloadWindow) {
            $preloadWindow = Start-PreloadWindow -Splash (Get-SplashImage $Exe $Splash $homeDir) -Icon (Get-SplashIcon $Exe) `
                -StateFile (Join-Path $homeDir 'preload-last.txt') -Messages $NovaMessages
        }
        # (Split-Path -LiteralPath with -Parent: no such parameter set in Windows PowerShell 5.1.)
        & $Nova preload ([IO.Path]::GetDirectoryName($Exe)) 2>&1 | ForEach-Object {
            $line = "$_"; $writer.WriteLine("# preload: $line"); Update-PreloadWindow $preloadWindow $line; $line
        }
        $code = $LASTEXITCODE
        $minutes = ((Get-Date) - $began).TotalMinutes
        $how = if ($preloadWindow -and $preloadWindow.Skipped) { 'skipped (what it did is kept)' } elseif ($code -eq 0) { 'done' } else { "ended with code $code" }
        $said = 'Preload {0} after {1:N1} min. Starting the game.' -f $how, $minutes
        $writer.WriteLine("# $said")
        $displayHow = if ($preloadWindow -and $preloadWindow.Skipped) { Get-NovaText 'launcher.preload.result_skipped' }
        elseif ($code -eq 0) { Get-NovaText 'launcher.preload.result_done' }
        else { (Get-NovaText 'launcher.preload.result_failed') -f $code }
        Write-Host ((Get-NovaText 'launcher.preload.summary_with_start') -f $displayHow, $minutes)
        Complete-PreloadWindow $preloadWindow ((Get-NovaText 'launcher.preload.summary') -f $displayHow, $minutes) ($code -eq 0)
    }
    # DLSS Enabler (winmm.dll beside nova.exe) stays off in a process with a console window or console output,
    # so the layer runs without a window and its output comes through a pipe.
    if ($pgoTraining) { $env:LLVM_PROFILE_FILE = Join-Path $pgoData 'world-%p.profraw' }
    $env:VFG_BIN = $Nova; $env:VFG_EXE = $Exe
    $psi = [Diagnostics.ProcessStartInfo]::new('cmd.exe', ('/d /s /c ""%VFG_BIN%" run "%VFG_EXE%" --console {0} --execute 2>&1"' -f $console))
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
    $psi.StandardOutputEncoding = [Text.UTF8Encoding]::new($false); $psi.WorkingDirectory = $repo
    $p = [Diagnostics.Process]::Start($psi)
    # The NVRT_EXIT_AFTER_WORLD_S countdown in red, so a run that ends itself (fullrelease's profile run)
    # is not closed by hand just before its end. Its colour codes come off first: they would reset the red.
    $ansi = "$([char]27)\[[0-9;]*m"
    while ($null -ne ($line = $p.StandardOutput.ReadLine())) {
        $writer.WriteLine($line)
        if ($line -match 'scheduled exit') { Write-Host ($line -replace $ansi, '') -ForegroundColor Red } else { $line }
    }
    $p.WaitForExit()
    $global:LASTEXITCODE = $p.ExitCode
}
finally { Pop-Location; $writer.Dispose(); Close-PreloadWindow $preloadWindow }
if ($pgoTraining) {
    # Said either way, so a start that recorded nothing is not taken for one that did.
    if (Get-ChildItem $pgoData -Filter 'world-*.profraw' -ErrorAction SilentlyContinue) {
        # Stage 2 straight away: the run needed nobody, so the whole fullrelease needs nobody.
        Write-Host (Get-NovaText 'launcher.build.pgo_recorded') -ForegroundColor Yellow
        Complete-FullRelease
    }
    else {
        Write-Host (Get-NovaText 'launcher.build.pgo_not_recorded') -ForegroundColor Yellow
        exit 1
    }
}
# What `Nova run` returned: a title that failed is a failed start for whoever called this script.
exit $LASTEXITCODE
