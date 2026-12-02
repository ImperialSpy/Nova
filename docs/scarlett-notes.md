# Scarlett performance branch: what changed after VIctory-NVIDIA, and how to run it fastest

This tree is VIctory-NVIDIA (upstream `main` at `5fabb46e`, 2026-11-30) plus a dozen commits that
take the Series X build of the title from ~14 FPS to ~34-36 FPS on one PC. Everything here is a
runtime switch; the defaults are the fastest settings we found. This file says how to run it,
what each change does, what we measured, what did not work, and where the time goes now.

Measured on: RTX 5080 (16 GB, driver 621.40), i9-13900K, 32 GB RAM, Windows 11
(BCPack install, CPU streaming), Series X profile, a fixed spawn (a save in a house) replayed by
a recorded pad route. Your numbers will differ; the deltas should hold.

No game files, SDK headers or SDK tools are in this tree (see `docs/asset-policy.md`).

## Build

    cargo build --release --locked -p victory

(Rust 1.98.1, from `rust-toolchain.toml`.) The diagnostics build adds timelines and the D3D12
debug layer (`VICTORY_D3D12_DEBUG=1`):

    cargo build --locked --profile diag -p victory --features diagnostics

## Run it fastest

    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\capture-victory-waits.ps1 -Build release `
        -Game 'X:\path\to' -Res 1440 -Dlss off `
        -GpuTextureDetile -GpuFillGather -VramUpload Both -RefreshPrefilter -NativeTitlePatches `
        -GpuBufferRefresh -IndirectBindingCache -ResourceContracts

- `-Res 1440 -Dlss off`: native 2560x1440, ~29 ms a frame (~34 FPS). `-Res 4k -Dlss quality`
  renders 1440p and outputs 4K; DLSS adds card time (~32 ms a frame).
- Frame generation stays off (the script passes `NoFrameGenReady`). No driver upscaling (NIS/RSR).
- Ray tracing is off (`VICTORY_NATIVE_RT=0`, `VICTORY_BVH_BUILDER=0`): reflections are smeared.
- Choices saved in the F1 menu override the script's options; leave resolution and DLSS alone there.
- The first run after a translator change re-translates every shader (minutes to the world).
- Any switch: `-Set 'NAME=value,NAME2=value'` (play-foxhound clears `VICTORY_*` from the environment).
- Unattended: `-InputReplay scripts\measure\start-press-a.pad -ExitAfterWorldSeconds 45`.

## Results (Series X, native 1440p, DLSS off, same spawn)

| Step | Frame | Notes |
|---|---:|---|
| Upstream as is | 71.3 ms | submitting thread 74 ms: buffer data moved on the CPU |
| + title heap twin | 59.0 ms | |
| + landed lists aside, title threads not pinned | 53.7 ms | |
| + submit split, present queue | 45.1 ms | with the block twin (since removed) |
| without the block twin | 32.5 ms | card 26.7 ms |
| defaults commit (`1922c43a`) | 31.7 ms | submitting thread 23.5 ms, card 28.6 ms |
| + HDR alias pairs share one texture (`8f26794e`) | ~29.0 ms | card ~25.6 ms; 36 FPS in play |

"Card" is upstream's card meter (`cardmeter.rs`): GPU time of the title's lists per frame.

## What we changed (all switches; defaults as shipped here)

**The title's graphics heap as watched memory with a write-only GPU twin** (`twin.rs`,
`victory-hle` `xmem.rs`, `VICTORY_HEAP_TWIN`, on). The title's 185 MB graphics heap is made
private `MEM_WRITE_WATCH` memory; its upper parts get a twin in GPU upload memory, kept in step
from the write journal before each host submission and by a thread ahead of it. Shaders read
the twin in place, so the submitting thread stops copying ranges every submission.
Never let the CPU read card memory (a heap placed in VRAM directly ran at 155 ms frames).

**Constant buffers at 256 bytes** (`victory-loader` `cbv_align.rs`, `VICTORY_CBV_ALIGN=2`, on).
The title aligns constants at 16 bytes (fine on the console); D3D12 needs 256, so every draw
made a fresh table and fill. The loader patches the title's allocator to 256; constants inside
the twin are then read in place (`descriptor/host.rs` `make_twinned`) and tables mirrored.

**Flag stores look first** (`victory-loader` `write_sites.rs`, on for this build's image;
`VICTORY_WRITE_SITES=off`). Two hot title stores (+0x4e9d2ae, +0x4e9d821), `or byte [object+n],
bit` raising flags that are nearly always set already, become a jump to code that reads the byte
and writes only if it would change: no write fault, block copy and re-guard for an unchanged byte.

**Upstream switches turned on by default**: `VICTORY_SUBMIT_SPLIT` (a sending thread),
`VICTORY_PRESENT_QUEUE` (the swap chain on its own queue), `VICTORY_LAND_ASIDE` (landed lists
reset by a helper), `VICTORY_NONCOHERENT_NO_BACK`, and title threads no longer pinned to
P-cores (`VICTORY_TITLE_AFFINITY` defaults to free; `fast` pins them as before).

**HDR alias pairs share one texture** (`resource.rs` `alias_share`, `VICTORY_ALIAS_SHARE`, on;
needs relaxed format casting). The title packs HDR light (sky, probes, bounced light, cloud
tables) as R9G9B9E5_SHAREDEXP into R32_UINT textures with compute shaders and samples the same
memory through R9G9B9E5 views. Upstream kept two host textures and copied between them through a
buffer: 260 copies, 2.0 ms of card time a frame. The written texture is now made with
`CreateCommittedResource3` and those formats castable, in the common layout; the view's title
texture takes that host copy (list states are kept per host copy, so barriers follow both), and
`descriptor/host.rs` `fits` keeps a castable view's format. `examples/cast_probe.rs` checks the
casting on a card, debug layer included.

**Diagnostics and measurement** (all off): `VICTORY_COPY_MARKS=1` (named GPU events around every
copy: who copies what, in a GPU trace), `VICTORY_BARRIER_TEST=groups|indirect|both` (release;
leaves barriers out for timing, the picture is wrong), `VICTORY_EXIT_AFTER_WORLD_S`, an Nsight
Graphics hook (`NGFX_CAPTURE`) and an Nsight Systems hook (`NSYS_CAPTURE`) in
`play-foxhound.ps1`, `VICTORY_RAM_MB` (a working-set budget, from XCL; not needed here).

**Tried, kept off**: `VICTORY_STRIDE_HOIST=1` (translator: read each heap slot's stride word once,
early; -0.6 ms card), `VICTORY_PRECISE_BARRIERS=1` (ReVIctory's barrier planner; no gain here,
see below).

## How we measured

- `scripts/measure/ab-sets.ps1`: unattended runs, one per switch set, same spawn.
  `scripts/measure/card.sh <run dirs>`: card time per window of 256 frames and the frame median;
  `chains.sh`: the submitting thread, translators, refreshes. Three base runs agreed within
  0.3 ms of card time.
- Nsight Graphics GPU Trace from the command line (`NGFX_CAPTURE=<dir> NGFX_AFTER_MS=60000`).
  Timing mode: `NGFX_MODE=timing`. For shader samples pass
  `NGFX_ARGS='--pm-bandwidth-limit 1000'` and keep the game alive past the capture
  (`-WorldSeconds 90`): without the limit the profiler drops its samples, and a trace that keeps
  only the oldest ones shows the start of the frame only (culling and the neural-network passes),
  which looks like a few hot shaders. `scripts/measure/ngfx-mcp.sh` queries a trace through
  Nsight's MCP server (`ngfx-mcp.exe`, protocol 2026-07-28: `server/discover`, `_meta` on every
  request).
- Nsight Systems (`NSYS_CAPTURE`) for GPU metrics: SM activity and issue.
- The diagnostics build's timeline (`capture-victory-waits.ps1 -Build diag -At 60+70 -Frames 4`):
  `waits.<s>.txt` gives each frame's critical path by cause.

## Where the time goes now (native 1440p)

- **The card is the limit**: ~25.6 ms of the title's lists plus our own work, in a ~29 ms frame.
  The submitting thread works ~23.5 ms.
- **Half the GPU idles**: graphics engine busy 93 % but SMs active 52 % (Nsight Systems); the
  card draws ~160 W of its ~350 W in play. ~1,330 barrier groups a frame are full waits:
  leaving them out (`VICTORY_BARRIER_TEST=groups`) takes the card from 25.6 to 22.0 ms.
  Our indirect-argument waits cost nothing measurable.
- **Shaders**: 945 run in a frame, none above ~3.3 %; the top 10 are 21 %, the top 200 are 83 %
  (lighting gather, final gather, TAA, mesh-shader geometry, screen-probe resolve, tiled shadows).
  Stalls: memory loads 44 %, fixed-latency chains 13 %, issuing 11 %, shared memory and special
  math 8 %, instruction-cache misses 7 % (some translated shaders are 85-96k DXIL lines).
- **CPU**: eight list translators run ~180 ms of CPU a frame; two driver background threads
  (shader re-optimizing) run flat out; the title's workers 8-17 ms each.

## What did not work (so you need not try)

- **Narrower barriers on NVIDIA**: upstream's `VICTORY_NARROW_BARRIERS` made the card ~1 ms
  slower; ReVIctory's `VICTORY_PRECISE_BARRIERS` (ported in `list/groups.rs`: 50 groups need
  nothing, ~1,020 become scoped global barriers, ~270 drain) gave nothing. On this card a scoped
  barrier waits as long as a full drain: the cost is the number of waits (~2.6 us of idle card
  each), not their scope.
- **Hoisting the stride lookup** of heap-picked buffers (`VICTORY_STRIDE_HOIST`): -0.6 ms. The
  lookup and the data load mostly sit in one block with little to overlap.
- **The block twin** (the whole 2.2 GB title memory twinned, write-combined): +11 ms of card time,
  VRAM pressure, a device hang, water flashing.
- **The title heap in VRAM** (the CPU reading card memory): 155 ms frames.

## Leads, best first

1. **The title's compute queues on a host compute queue.** The title sends ~10 compute
   submissions a frame (14 lists); they run on the one direct queue, so their barrier waits add
   to graphics instead of overlapping. `host/two_queues.rs` (`VICTORY_ASYNC_QUEUE=plan`) places
   all 10, but only ~1.5 without a wait on the other queue: ~13.5 cross-queue waits a frame,
   mostly ours (copies in card memory 3.3, card steps 3.0, state hand-offs ~5.6, flight-written
   memory values 1.8). Build the compute lists and fences, then remove our own reasons to wait.
   Nobody has built this queue yet.
2. **Translator overhead across all shaders**: code size (instruction-cache misses), the
   console's packed 16-bit math done in 32-bit with conversions, typed buffer loads converted
   twice (float and integer paths selected at run time by the slot's format word).
3. **Stride guessing**: read the data with the stride a site always sees while the slot's word
   is read, check, read again if wrong.
4. **The CPU chain** once the card is faster: refreshes (~8 ms of the submitting thread, ~6,500
   requests a frame) and the write watch (~3.5 ms); the title's waits for GPU fences limit
   Series S already.
5. Hand-rewriting single shaders pays little (the profile is flat). The two neural-network
   passes (`CS_VecMatMulAlignedOperation`, `CS_TransposeVecMatMulAlignedOperation`) are small,
   self-contained and exactly checkable if you want a first one.

## Known issues (upstream's, seen with every switch here off too)

Foliage alpha flicker with a white fringe; occasional flicker on static objects, faces, signs and
road decals; flickering shadows under bridges and from foliage; smeared reflections (ray tracing
off).
