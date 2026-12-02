param(
    # The dumped title's executable, or its install folder.
    [Parameter(Mandatory)][string]$Game,
    # One folder per run (queue-timeline-<time>) is made under this.
    [string]$OutputRoot = (Join-Path (Split-Path $PSScriptRoot -Parent) 'results'),
    [ValidatePattern('^\d+(?:\+\d+)*$')][string]$At = '90+150',
    [ValidateRange(1, 20)][int]$Frames = 4,
    [switch]$SeriesS,
    # Scene size on Series X: 1440 (native 2560x1440), 1080to1440 (1920x1080 upscaled), 4k.
    [ValidateSet('1440', '1080to1440', '4k')][string]$Res = '1080to1440',
    [switch]$RtxIo,
    [ValidateRange(1, 2)][int]$RtxIoLanes = 2,
    [switch]$XmaDump,
    [switch]$RefreshPrefilter,
    [switch]$ExactDescriptorWrites,
    [switch]$NativeTitlePatches,
    [switch]$TraceDescriptorStores,
    [string]$HostTexturePack,
    [switch]$GpuTextureDetile,
    [switch]$GpuFillGather,
    [switch]$GpuBufferRefresh,
    [switch]$BufferWriteAudit,
    [switch]$IndirectBindingCache,
    [switch]$BuryAside,
    [switch]$WarmOnly,
    [switch]$CbvOnce,
    [switch]$SendBeside,
    [switch]$SnapshotBeside,
    [switch]$SampleThreads,
    [switch]$CpuProfile,
    [switch]$WaveWideFallback,
    [switch]$DirtyBitmap,
    [switch]$MergeSubmissions,
    [switch]$ResourceContracts,
    [switch]$LegacyRefreshJournal,
    [switch]$LazyLand,
    [switch]$PortConstants,
    [switch]$DirectConstants,
    [switch]$UnlockedFaults,
    # Defaults to Quality for Series S and Balanced for Series X.
    [ValidateSet('off', 'dlaa', 'quality', 'balanced', 'performance')][string]$Dlss,
    # Give Streamline present notifications while testing DLSS with frame generation off.
    [switch]$StreamlinePresent,
    [switch]$PlacedOrder,
    [switch]$SoftPool,
    [switch]$CardAwake,
    [switch]$LegacySubmissionPlan,
    [switch]$CoherentBuffers,
    [ValidateSet('Off','Constants','Textures','Both')][string]$VramUpload = 'Off',
    [ValidatePattern('^\d+(?:\.\d+)?-\d+(?:\.\d+)?(?:,\d+(?:\.\d+)?-\d+(?:\.\d+)?)*$')][string]$PopWatch,
    [ValidateRange(1, 24576)][int]$CardMaxSteps = 12288,
    # bare-metal plan, phase 0/1 switches.
    # diag: timelines and checkpoints; release: FPS comparisons (no wait captures).
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    # VICTORY_FAST_CORES: 3 also keeps the list translators on P-cores (default 2 leaves them ~64 % on E-cores).
    [ValidateRange(0, 3)][int]$FastCores = -1,
    # VICTORY_SUBMIT_FRAMES: presents the game may have queued ahead of our submit thread (default 1).
    [ValidateRange(0, 3)][int]$SubmitFrames = -1,
    # Any other switch, as NAME=value (play-foxhound clears VICTORY_* from the environment, so set them here).
    [string[]]$Set,
    # Pad record/replay (upstream 1082df39): record a route once, replay it for every A/B.
    [string]$InputRecord,
    [string]$InputReplay,
    # With -CpuProfile: also record Windows GPU queue activity (busy vs idle behind each wait).
    [switch]$GpuProfile,
    # VICTORY_THIN_THREADS: list-translating threads (default 8); fewer means less core contention.
    [ValidateRange(0, 32)][int]$ListThreads = 0,
    # Start the game under Nsight Graphics (GPU Trace) with this run's exact settings.
    [switch]$NsightGraphics,
    # Unattended runs: the game ends N seconds after the world is drawn (VICTORY_EXIT_AFTER_WORLD_S).
    [ValidateRange(0, 3600)][int]$ExitAfterWorldSeconds = 0,
    # Transient pool: report allocations and audit their coverage (needs -NativeTitlePatches).
    [switch]$TransientAudit,
    # Transient pool tracked by its allocations instead of the write watch (needs -NativeTitlePatches).
    [switch]$PoolAuthoritative
)

$repo = Split-Path $PSScriptRoot -Parent
$diag = Join-Path $repo "target\$Build\victory.exe"
if (-not (Test-Path -LiteralPath $diag -PathType Leaf)) { throw "Build the $Build profile first. See docs/replay.md." }
if ($InputRecord -and $InputReplay) { throw 'Use either -InputRecord or -InputReplay.' }
if ($InputReplay -and -not (Test-Path -LiteralPath $InputReplay -PathType Leaf)) { throw "Input replay file not found at $InputReplay" }
. (Join-Path $PSScriptRoot 'find-title.ps1')
$found = Resolve-TitleExe $Game
if (-not $found) { throw "No title executable at $Game" }
$Game = $found
if ($OutputRoot.Contains(',')) { throw 'The trace destination must not contain a comma.' }
if ($HostTexturePack) {
    if (-not $RtxIo) { throw 'Use -RtxIo with -HostTexturePack.' }
    $HostTexturePack = (Resolve-Path -LiteralPath $HostTexturePack -ErrorAction Stop).ProviderPath
    foreach ($name in 'index.tsv', 'guest.tsv', 'streams.bin') {
        if (-not (Test-Path -LiteralPath (Join-Path $HostTexturePack $name) -PathType Leaf)) {
            throw "Missing $name in $HostTexturePack"
        }
    }
}
$out = Join-Path $OutputRoot ('queue-timeline-' + (Get-Date -Format yyyyMMdd-HHmmss-fff))
New-Item -ItemType Directory -Path $out -Force -ErrorAction Stop | Out-Null
$trace = Join-Path $out 'waits.json'
$views = if ($SoftPool) { '1' } else { 'copies' }
$profile = if ($SeriesS) { 'Series S' } else { 'Series X' }
if (-not $Dlss) { $Dlss = if ($SeriesS) { 'quality' } else { 'balanced' } }
$switches = @{
    VICTORY_TIMELINE = "$At,$Frames,$trace"
    VICTORY_LOG_FILE = (Join-Path $out "runtime.log")
    VICTORY_DSTORAGE_LOG = (Join-Path $out "streaming.tsv")
    VICTORY_FRAMEGEN = '0'
    VICTORY_FSR_FRAMEGEN = '0'
    VICTORY_NATIVE_RT = '0'
    VICTORY_BVH_BUILDER = '0'
    VICTORY_PLACED_READS = '1'
    VICTORY_VRAM_UPLOAD = $VramUpload.ToLowerInvariant()
    VICTORY_GPU_FILL_GATHER = $(if ($GpuFillGather) { '1' } else { '0' })
    VICTORY_GPU_BUFFER_REFRESH = $(if ($GpuBufferRefresh) { '1' } else { '0' })
    VICTORY_GPU_TEXTURE_DETILE = $(if ($GpuTextureDetile) { '1' } else { '0' })
    VICTORY_CARD_AWAKE = $(if ($CardAwake) { '1' } else { '0' })
    VICTORY_CARD_MAX_STEPS = [string]$CardMaxSteps
    VICTORY_SOFT_VIEWS = $views
    VICTORY_MAP_THREADS = '1'
    VICTORY_LAZY_VIEWS = '0'
    VICTORY_PLACED_ORDER = $(if ($PlacedOrder) { '1' } else { '0' })
}
if ($RtxIo) {
    $rtx = Join-Path $repo 'target\rtx-io'
    if (-not (Test-Path -LiteralPath (Join-Path $rtx 'victory-rtx-io.dll') -PathType Leaf)) {
        throw 'Build the RTX IO bridge with scripts/build-rtx-io.ps1 first.'
    }
    $switches.VICTORY_RTX_IO_DIR = $rtx
    $switches.VICTORY_RTX_IO_LANES = [string]$RtxIoLanes
}
if ($XmaDump) { $switches.VICTORY_XMA_DUMP = Join-Path $out 'xma' }
if ($RefreshPrefilter) { $switches.VICTORY_REFRESH_PREFILTER = '1' }
if ($ExactDescriptorWrites) { $switches.VICTORY_EXACT_DESCRIPTOR_WRITES = '1' }
if ($NativeTitlePatches) { $switches.VICTORY_NATIVE_TITLE_PATCHES = '1' }
if ($TraceDescriptorStores) { $switches.VICTORY_TRACE_DESCRIPTOR_STORES = '1' }
if ($BufferWriteAudit) { $switches.VICTORY_BUFFER_WRITE_AUDIT = '1' }
if ($IndirectBindingCache) { $switches.VICTORY_INDIRECT_BINDING_CACHE = '1' }
if ($BuryAside) { $switches.VICTORY_BURY_ASIDE = '1' }
if ($CbvOnce) { $switches.VICTORY_CBV_ONCE = '1' }
if ($SendBeside) { $switches.VICTORY_SEND_BESIDE = '1' }
if ($SnapshotBeside) { $switches.VICTORY_SNAP_BESIDE = '1' }
if ($WaveWideFallback) { $switches.VICTORY_WAVE_WIDE_FALLBACK = '1' }
if ($DirtyBitmap) { $switches.VICTORY_DIRTY_BITMAP = '1' }
# Shared system-memory backing regressed gameplay on the RTX 5080.
# Keep it available for an explicit comparison with the VRAM-backed path.
if ($PortConstants) { $switches.VICTORY_PORT_CONSTANTS = '1' }
if ($PortConstants -and $DirectConstants) { $switches.VICTORY_DIRECT_CONSTANTS = '1' }
if ($LazyLand) { $switches.VICTORY_LAZY_LAND = '1' }
if ($LegacyRefreshJournal) { $switches.VICTORY_SPARSE_REFRESH = '0' }
if ($ResourceContracts) { $switches.VICTORY_RESOURCE_CONTRACTS = '1' }
if ($UnlockedFaults) { $switches.VICTORY_FAULT_UNLOCKED = '1' }
if ($MergeSubmissions) {
    $switches.VICTORY_MERGE_SUBMISSIONS = '1'
    $switches.VICTORY_JOIN_PARTS = '8'
}
if ($SampleThreads) {
    $switches.VICTORY_SAMPLE = Join-Path $out 'thread-samples.tsv'
    $switches.VICTORY_SAMPLE_ALL = '1'
}
if ($HostTexturePack) { $switches.VICTORY_HOST_TEXTURE_PACK = $HostTexturePack }
if ($StreamlinePresent) { $switches.VICTORY_STREAMLINE_PRESENT = '1' }
if ($LegacySubmissionPlan) { $switches.VICTORY_ACCESS_PACKET = '0' }
if ($CoherentBuffers) {
    $switches.VICTORY_WC_NO_BACK = '0'
    $switches.VICTORY_WC_BAR = '0'
}
if ($FastCores -ge 0) { $switches.VICTORY_FAST_CORES = "$FastCores" }
if ($ListThreads -gt 0) { $switches.VICTORY_THIN_THREADS = "$ListThreads" }
if ($ExitAfterWorldSeconds -gt 0) { $switches.VICTORY_EXIT_AFTER_WORLD_S = "$ExitAfterWorldSeconds" }
if ($TransientAudit) { $switches.VICTORY_TRANSIENT_AUDIT = "1" }
if ($PoolAuthoritative) { $switches.VICTORY_POOL_AUTHORITATIVE = "1" }
if ($SubmitFrames -ge 0) { $switches.VICTORY_SUBMIT_FRAMES = "$SubmitFrames" }
foreach ($kv in ($Set | ForEach-Object { $_ -split "," })) { $k, $v = $kv -split "=", 2; if ($k -and $null -ne $v) { $switches[$k.Trim()] = $v.Trim() } }
if ($InputRecord) { $switches.VICTORY_INPUT_RECORD = [IO.Path]::GetFullPath($InputRecord) }
if ($InputReplay) { $switches.VICTORY_INPUT_REPLAY = (Resolve-Path -LiteralPath $InputReplay).ProviderPath }
if ($PopWatch) {
    $switches.VICTORY_POP_WATCH = $PopWatch
    $switches.VICTORY_POP_FOLDER = Join-Path $out 'texture-flashes'
}
$noise = $env:RUST_LOG
$streamline = $env:VICTORY_STREAMLINE_DIR
if (-not $streamline) { $env:VICTORY_STREAMLINE_DIR = Join-Path $env:LOCALAPPDATA 'victory\nvidia-sdk\Streamline\bin\x64' }
$env:RUST_LOG = 'info'
Write-Host "Traces will be written to $out"
Write-Host "$profile with DLSS $Dlss, VRAM upload $VramUpload"
if ($PortConstants) { Write-Host 'Shared system-memory constants heap explicitly enabled' }
elseif ($DirectConstants) { Write-Host 'Using the VRAM-backed constants path. The shared-heap experiment requires -PortConstants.' }
if ($GpuFillGather) { Write-Host 'GPU fill gathering is enabled' }
if ($GpuBufferRefresh) { Write-Host 'GPU buffer refresh batching is enabled' }
if ($GpuTextureDetile) { Write-Host 'GPU texture detiling is enabled' }
if ($RtxIo) { Write-Host "RTX IO readback lanes $RtxIoLanes" }
if ($NativeTitlePatches) { Write-Host 'Verified native title patches are enabled' }
if ($HostTexturePack) { Write-Host "DirectStorage texture pack $HostTexturePack" }
if ($CoherentBuffers) { Write-Host 'Write-back for write-combined buffers is enabled' }
$smi = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
$telemetry = $null
$recordingCpu = $false
try {
    if ($CpuProfile -and -not $WarmOnly) {
        $wpr = (Get-Command wpr.exe -ErrorAction Stop).Source
        if ($GpuProfile) { & $wpr -start CPU -start GPU -filemode -recordtempto $out } else { & $wpr -start CPU -filemode -recordtempto $out }
        if ($LASTEXITCODE -ne 0) {
            throw 'Windows CPU recording could not start. If Windows reports access denied, run the launcher from an elevated PowerShell.'
        }
        $recordingCpu = $true
        Write-Host 'Recording system-wide CPU activity. Exit the game normally and leave this window open while the trace saves.'
    }
    if ($smi -and -not $WarmOnly) {
        $query = '--query-gpu=timestamp,index,name,power.draw,power.limit,utilization.gpu,utilization.memory,clocks.current.sm,clocks.current.memory,pstate'
        $telemetry = Start-Process -FilePath $smi.Source -ArgumentList $query,'--format=csv','--loop-ms=1000' -WindowStyle Hidden -RedirectStandardOutput (Join-Path $out 'gpu-samples.csv') -RedirectStandardError (Join-Path $out 'gpu-samples.err') -PassThru
    }
    $launch = @{
        Build = $Build
        Exe = $Game
        SeriesS = $SeriesS
        Res = $Res
        Dlss = $Dlss
        FgType = 'dlss'
        NoFrameGenReady = $true
        WarmOnly = $WarmOnly
        IgnoreSavedSettings = $true
        More = $switches
    }
    if ($NsightGraphics) {
        $ui = Get-ChildItem 'C:\Program Files\NVIDIA Corporation' -Recurse -Depth 5 -Filter 'ngfx-ui.exe' -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1
        if (-not $ui) { throw 'Nsight Graphics (ngfx-ui.exe) not found under C:\Program Files\NVIDIA Corporation. Install it first.' }
        $env:VICTORY_UNDER_NSIGHT = $ui.FullName
    }
    & (Join-Path $PSScriptRoot 'play-foxhound.ps1') @launch
    if ($WarmOnly -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    if ($telemetry -and -not $telemetry.HasExited) { Stop-Process -InputObject $telemetry -ErrorAction SilentlyContinue }
    if ($recordingCpu) {
        $gameExitCode = $LASTEXITCODE
        $cpuTrace = Join-Path $out 'cpu.etl'
        Write-Host "Saving Windows CPU trace to $cpuTrace"
        & $wpr -stop $cpuTrace
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "Windows could not save the CPU trace. Check wpr -status before starting another recording."
        }
        $global:LASTEXITCODE = $gameExitCode
    }
    $env:RUST_LOG = $noise
    Remove-Item Env:VICTORY_UNDER_NSIGHT -ErrorAction SilentlyContinue
    $env:VICTORY_STREAMLINE_DIR = $streamline
}
