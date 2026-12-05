//! `nova play`, and `Nova` started with no command at all (a double
//! click): the title with the settings this fork plays with, so that the
//! program alone, put beside the title's executable, is all
//! there is to start. What `scripts\build-Nova.ps1` does, built in.
//!
//! Nothing is written beside the program or into the title's folder: the
//! settings the F1 menu saves (`Nova-settings.txt`), the logs and NVIDIA's
//! files are kept under `%LOCALAPPDATA%\Nova`, where the caches and the
//! saves already are.
//!
//! NVIDIA's DLSS and frame generation files are NVIDIA's and are not part of
//! this program. Where they are missing, the first start asks once whether to
//! fetch them from NVIDIA's own GitHub (`nova get-dlss` does it later);
//! without them the title runs with its own upscaling.
//!
//! AMD's FSR 3 frame generation files are AMD's, likewise: on a card without
//! DLSS Frame Generation (or with FSR 3 chosen in F1) the first start asks
//! once whether to fetch them from AMD's own GitHub (`nova get-fsr`).
//!
//! The one thing that goes beside the program: on a PC whose Direct3D 12 runs
//! no shader model 6.6 (Windows 10's own stops at 6.5), Microsoft's newer
//! runtime, `D3D12\D3D12Core.dll` from Microsoft's NuGet package, after asking
//! (`nova get-d3d12`). Windows loads it only from there (main.rs).
//!
//! MFG Unlocker, someone else's mod that unlocks DLSS Frame Generation on RTX
//! 20 and 30 cards, is an option (F1, MFG UNLOCKER; off by default, asked once
//! on such a card): on, it is fetched from its author's GitHub release into
//! `%LOCALAPPDATA%\Nova\mfg-unlocker` and loaded by this program at a start
//! with DLSS frame generation on or ready (`nova get-mfg` fetches it by
//! hand). It writes its own logs and settings beside the program.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use nvrt_core::i18n::{self, format as tr_format, text as tr};

/// Finds the title's executable in `dir`: an `.exe` that is an Xbox build (a PE
/// image with an `.xbld` section), not this program; the largest when there are
/// several. The dump's executable is found by what it is, not by its name.
pub(crate) fn find_title(dir: &Path) -> Option<PathBuf> {
    let me = std::env::current_exe().ok().and_then(|p| std::fs::canonicalize(p).ok());
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let is_exe = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        let Ok(meta) = entry.metadata() else { continue };
        if !is_exe || !meta.is_file() || std::fs::canonicalize(&path).ok() == me || !is_xbox_build(&path) {
            continue;
        }
        if best.as_ref().is_none_or(|(size, _)| meta.len() > *size) {
            best = Some((meta.len(), path));
        }
    }
    best.map(|(_, path)| path)
}

/// Whether the PE image at `path` has an `.xbld` section (an Xbox build).
fn is_xbox_build(path: &Path) -> bool {
    use std::io::Read;
    let mut head = vec![0u8; 4096];
    let Ok(read) = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)) else {
        return false;
    };
    let head = &head[..read];
    let u16_at = |at: usize| head.get(at..at + 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let u32_at = |at: usize| head.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if head.get(..2) != Some(b"MZ".as_slice()) {
        return false;
    }
    let Some(pe) = u32_at(0x3c) else { return false };
    if head.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
        return false;
    }
    let (Some(sections), Some(optional)) = (u16_at(pe + 6), u16_at(pe + 20)) else {
        return false;
    };
    let table = pe + 24 + optional;
    (0..sections).any(|i| head.get(table + i * 40..table + i * 40 + 8).is_some_and(|name| name.starts_with(b".xbld")))
}

/// `scripts\get-nvidia-sdks.ps1`, run by Windows PowerShell.
const FETCH: &str = include_str!("../../../scripts/get-nvidia-sdks.ps1");

/// `scripts\get-amd-fsr.ps1`, run by Windows PowerShell.
const FETCH_FSR: &str = include_str!("../../../scripts/get-amd-fsr.ps1");

/// `scripts\get-d3d12.ps1`, run by Windows PowerShell.
const FETCH_D3D12: &str = include_str!("../../../scripts/get-d3d12.ps1");

/// The two AMD files FSR 3 frame generation loads.
const FSR_FILES: [&str; 2] = ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_framegeneration_dx12.dll"];

/// The AMD PC upscaler DLL (FidelityFX SDK 2.x, used for FSR 4 / FSR 3.1).
const FSR_UPSCALER_FILE: &str = "amd_fidelityfx_upscaler_dx12.dll";

/// `NVRT_EXACT64` without ray tracing: the two programs issue 267 found right with it off.
const EXACT64_NO_RT: &str = "71883e40620a567a+7168dd781ca7efb9";
/// `NVRT_EXACT64` with ray tracing (F1 RAY TRACING software or hardware): all three. Left out,
/// 34992f2b65a789a5 (the census names it CS_TemporalResolve1_Alpha) takes the ray-traced
/// reflections off windows and other see-through surfaces (RTX 2080 Ti, hardware ray tracing,
/// 2026-12-03: none on the house's windows without it, there again with it).
const EXACT64_RT: &str = "1";

/// The settings the title is started with (`scripts\build-Nova.ps1` has
/// the same, with what each is for).
const SETTINGS: &[(&str, &str)] = &[
    // Submission and copy machinery
    ("NVRT_THIN", "1"),
    ("NVRT_JOIN_PARTS", "8"),
    ("NVRT_RELAY", "2"),
    ("NVRT_RELAY_COPY", "1"),
    ("NVRT_WIDE_BACK", "1"),
    ("NVRT_CARD_REHASH_RUNS", "1"),
    ("NVRT_JOIN_COPIES", "1"),
    ("NVRT_CARD_STEPS", "2"),
    // Not NVRT_CARD_AWAKE (a compute job kept running between the submissions): measured in
    // the game it was slower, 17.4 frames a second against 19.0 on an RTX 4070 Ti SUPER, and it
    // held a menu back (#771). `--set NVRT_CARD_AWAKE=1` turns it on.
    ("NVRT_CARD_BUFFERS_MIN_KB", "64"),
    ("NVRT_INDIRECT_WINDOW", "1"),
    ("NVRT_INDIRECT_BATCH", "2"),
    ("NVRT_UPLOAD_AHEAD", "1"),
    ("NVRT_SHOW_AFTER", "1"),
    // a slot written with another texture shows what it showed until the new one's upload has
    // run, not the neutral stand-in (discussion #4669, PR #4602); cam-city60: stand-in shown
    // 77,554 times a minute at the old default, 0 at 2, same fps
    ("NVRT_KEEP_SHOWN", "2"),
    // Windows (views of title memory outside buffers) are held page by page: only 64 KiB pages
    // that hold something take memory, and the CPU writes them in place. Downtown fly-through,
    // RTX 5070, 2026-12-01: commit 29.4-29.6 GB against 33.3 GB, same fps and card time.
    // USER TEST BUILD 2026-12-01: the texture park on (no small copies).
    ("NVRT_TEX_PARK", "1"),
    // While a slot waits for its texture it shows a tiny copy of that very texture, not the
    // gray stand-in and not another texture: leaves are drawn with the texture's alpha, and
    // either made trees blink or turn white for a frame (about 200,000 such slots in a
    // six-minute run, discussion #4986).
    // OFF again 2026-12-01: with it on by default the device was lost with "invalid call"
    // (0x887A0001) 3.6 s after the start, before the menu (the user's run, v2026.12.01.02).
    // ("NVRT_NO_NEUTRAL", "2"),
    // Shared render targets (NVRT_ALIAS_TARGETS=2, about 0.8 GB of the card) are off again:
    // in the 2026-12-01 test build ~25 testers saw streaked car paint and glass, colour fringes
    // and outlines, and uninitialised probe data in cutscenes. Mode 2 cannot show that a target
    // the title reads in a later frame still holds its texels (title reads of another target's
    // writes count as console_same, which the host leaves undefined; an activation discards the
    // whole texture where the console loses one page).
    // ("NVRT_ALIAS_TARGETS", "2"),
    // Page buffers mode 3: the windows' CPU side only reserved and their shader side held page by
    // page, not one buffer each in the PC's memory shared with the card. Off in the 2026-12-01
    // test build while its rainbow textures were bisected, then on for 20 GB PCs only. City
    // flights, RTX 5070, 2026-12-02, four runs: 15.8-16.3 fps against 15.7-16.0, commit 2.7-2.9 GB
    // and shared-with-card 1.9-2.3 GB lower, flicker counts no higher, recordings clean. #94
    // (96 GB PC) had 12.2 GB of these buffers in shared memory.
    ("NVRT_PAGE_BUFFERS", "3"),
    // Write-watch askings of one submission joined over the gap their measured cost gives, not a
    // fixed 512 KiB (only how ranges are grouped, not what is asked). City flights, RTX 5070,
    // 2026-12-02, three each: 15.89/16.45/15.80 fps against 15.56/16.04/15.77, the submitting
    // thread's asking 27.5 ms a frame against 30.1, flicker counts the same.
    ("NVRT_ASK_JOIN_COST", "1"),
    // The card-side hashes of copies share one buffer instead of 64 KiB each (196 MB -> 4 MB).
    // USER TEST BUILD 2026-12-01: off while the rainbow-texture fault is bisected.
    // ("NVRT_PACK_SMALL", "1"),
    // The card copies, the heaps' wait and the sending go to a second thread (mode 2 keeps the
    // submissions on the line's thread in the cases that could send one wrong frame): 5.5-7.5 ms
    // a frame off the busiest thread, 15.3-16.6 fps against 15.0 on the full route.
    // USER TEST BUILD 2026-12-01: off while the rainbow-texture fault is bisected.
    // ("NVRT_SUBMIT_SPLIT", "2"),
    // USER TEST BUILD 2026-12-01: off while the rainbow-texture fault is bisected.
    // ("NVRT_OFF_LINE", "1"),
    ("NVRT_MAP_THREADS", "1"),
    // A frame's texture passes within 8 ms together; helpers woken at each submission's start
    // (foxhound 0.2.0-pre.4, from its PR #13; its launcher sets 8 and 1)
    ("NVRT_TEXSPK_PASS_MS", "8"),
    ("NVRT_PASSES_HOT", "1"),
    // The layer's threads a frame waits for, above normal priority (foxhound: cutscene worst second 74.8 -> 63.8 ms)
    ("NVRT_HELPER_PRIORITY", "1"),
    // The title's "highest" job threads held at normal, below the submitting thread and those
    // helpers; time critical (audio) kept: frame time in the heavy part of the Series S bench
    // about 4 ms lower, p99 about 5 ms lower (#199)
    ("NVRT_TITLE_PRIORITY_MAX", "0"),
    // Shader writes into big write-combined copies stay on the card
    ("NVRT_WC_NO_BACK", "1"),
    ("NVRT_WC_NO_BACK_MIN_KB", "1024"),
    // The title's page-mapping copies kept without Windows views
    ("NVRT_SOFT_VIEWS", "copies"),
    // Textures
    ("NVRT_TEXTURE_POOL", "1"),
    ("NVRT_RIPE_BLOCKS", "0"),
    ("NVRT_TEXTURE_NO_WAIT", "1"),
    ("NVRT_TEXTURE_CATCHUP", "1"),
    ("NVRT_TEXTURE_STAGE_MS", "24"),
    // Off again (2026-11-28) while foliage flickers in play: was "auto".
    ("NVRT_LEVELS_ON_DEMAND", "0"),
    // Off while foliage flickers in the combined build (#1006 with wave 1, 2026-11-28).
    ("NVRT_PRELUDE_UPLOADS", "1"),
    ("NVRT_SHOW_NEW_LATER", "1"),
    // Small textures at 4 KiB in blocks of their own with a discrete NVIDIA card: about
    // 2.4 GB less on the card at the bench, twice as many textures kept while driving.
    // Other cards keep 64 KiB steps until tested ("1" puts them on any card, "0" off).
    ("NVRT_POOL_SMALL", "auto"),
    ("NVRT_TABLED_REREAD", "1"),
    ("NVRT_QUEUE_HOST_TEXTURES", "0"),
    // Descriptor heaps' records
    ("NVRT_HEAP_SYNC_FIRST", "1"),
    ("NVRT_SYNC_IN_PLACE", "1"),
    ("NVRT_SPANS_QUICK", "1"),
    ("NVRT_SYNC_FINE", "1"),
    ("NVRT_HEAP_SYNC_AT_SUBMIT", "1"),
    // Light without the title's ray tracing
    ("NVRT_AMBIENT", "0.8"),
    ("NVRT_AMBIENT_AIR", "1"),
    // (NVRT_AMBIENT_SPECULAR off: its stand-in reflections took garbage colours, whole
    // vehicles green or purple, 2026-11-28; F1 REFLECTION ESTIMATE turns it on)
    // Rays miss every node while the structure builder is off (no garbage
    // light from unbuilt structures: purple/magenta plants)
    ("NVRT_BVH_MISS", "1"),
    // NaN and infinity in written colours become 0 (no black blobs spread
    // by blur and the temporal upscaler)
    ("NVRT_NAN_SCRUB", "1"),
    // Pixel programs keep the console's early depth test
    ("NVRT_EARLY_DEPTH", "1"),
    // 默认跳过人脸重定位和热浪过程；启用人脸修复的启动器会只保留热浪跳过。
    // Left out: the face-relocation compute and the heat-haze pass
    ("NVRT_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
    // Pipelines the title makes are written down, for `nova warm`
    ("NVRT_PIPELINE_BOOK", "1"),
    // Memory stack (skornuta): texture slots left unused are given back, old command allocators
    // are taken anew, small buffers share card memory (off since .8; on again 2026-11-28)
    ("NVRT_SLOT_EVICT", "1"),
    // Off (2026-11-30): the marks are a read of their buffer, a branch and an atomic write
    // at every texture a shader picks from the heap, in 839 of a frame's 1231 shaders. On an
    // RTX 3090 at native 1440p a recorded frame took 62.8 ms on the card with them and 52.1
    // without (the same picture), and the opening's two steady stretches 47.6 -> 40.4 and
    // 42.3 -> 37.0 ms a frame (one run each). Without them every slot picked by index
    // counts as sampled lately (the order of uploads, first uploads over the room line);
    // slot eviction by them was off already. `NVRT_SAMPLED_MARKS=1` has them again.
    ("NVRT_SAMPLED_MARKS", "0"),
    // Off (2026-11-28): textures it let go flickered on foliage in play.
    ("NVRT_SAMPLED_EVICT", "0"),
    ("NVRT_ALLOCATOR_TRIM", "1"),
    ("NVRT_BUDGET_PACK", "1"),
    // The set the 2026-11-30 native 1440p route benches ran with (route2,
    // DLAA, every run recorded and checked frame by frame): 15.7 fps without
    // it, 17.4-18.4 with it (stack9), dips 12.7-15.7 instead of 8.8-10.
    ("NVRT_CARD_ALL", "1"),
    // Not NVRT_UAV_FOLD=1 (it was in v2026.11.30.03): with it a host list
    // fails to close (0x80070057, issue 4081) within minutes of play, three
    // times in 11 minutes on an RTX 5080, and never in 47 minutes without it.
    // Its own share of the gain above was not measured apart from the rest.
    ("NVRT_WAIT_SHARE", "1"),
    ("NVRT_QUIET_WAITS", "1"),
    // Not NVRT_COMPILE_MEMORY=0 (it was in v2026.11.30.01): without the
    // memory admission the warm-up's 8 processes compile at once on 16 GB PCs
    // (issue 4017 suspect); its gain here was within noise (16.2 vs 15.7 fps).
    ("NVRT_TEXTURE_SOFT_MB", "3000"),
    ("NVRT_LAZY_COMPARE_MB", "64"),
    ("NVRT_LAZY_NARROW", "1"),
    ("NVRT_TABLE_SAME", "1"),
    ("NVRT_CARD_CPU_FILE", "1"),
    // Not the #3838 copy-back classes (NVRT_UNIFIED_BACK with WC_PIECES=2,
    // WC_NO_BACK_PC=1, WC_NO_BACK_MIN_BYTES=1024; on in v2026.11.30.01): shader
    // writes left on the card in write-combined memory pulled faces and hair
    // to a point on every card, Series S and X, RT on and off (#4028 #4055
    // #4012 #4024 #4038 #4058; none on .29.05), the fault the UNIFIED_ALIAS
    // note in shadow.rs describes. Their gain was 1 fps.
    // A contributor's performance settings (CREDITS.md, the "scarlett" branch): the graphics-heap
    // twin, 256-byte constant buffers at level 1, the watched write sites and shared texture copies.
    // Native 1440p DLAA city flights, RTX 5070, 2026-12-02: 16.3 fps against 14.1 (+15 %), the
    // same flicker counts, no deaths in 8 runs. Level 2 of CBV_ALIGN stays off (two deaths: the
    // title's material heap ran out).
    ("NVRT_HEAP_TWIN", "1"),
    ("NVRT_CBV_ALIGN", "1"),
    ("NVRT_WRITE_SITES", "auto"),
    // NVRT_ALIAS_SHARE is not a default any more: it removed the device (0x887A0001) at load on
    // Windows 11 23H2 and on a 4080 SUPER on Windows 11 (#226, #230, #242; =0 reached the
    // world every time) for about 2 ms of card time a frame. Set it to 1 to try it.
    // The rest of the Scarlett tree's defaults, the build the player played (2026-12-02): split
    // sending (mode 1), the present queue, the title's threads left to Windows' scheduler (its
    // `fast` mapping measured 4.7 ms a frame slower on an i9-13900K), and GPU writes into
    // non-coherent graphics memory not copied back. Flights 2026-12-02 (city route, two each):
    // 15.39/15.32 fps against 13.40/14.66 without them, flicker 11/29 against 23/27, no deaths.
    // A player's report (2026-12-02): SUBMIT_SPLIT=1 alone took submit-thread prep from
    // 43.4 to 27.3 ms over 32 minutes in the world, frames over 50 ms from 8.5/s to 2.2/s.
    // Split sending and the present queue are off again (user's play of the 79548f7e test build,
    // 2026-12-02): with them, distant trees flickered out now and then; `--set
    // NVRT_SUBMIT_SPLIT=0 --set NVRT_PRESENT_QUEUE=0` took that away, NONCOHERENT_NO_BACK=0 did
    // not. `--set NVRT_SUBMIT_SPLIT=1` (and PRESENT_QUEUE=1) has them for measuring.
    ("NVRT_TITLE_AFFINITY", "free"),
    ("NVRT_NONCOHERENT_NO_BACK", "1"),
    // The wave-wide programs the skip list leaves out (the temporal resolves and the SSR
    // pre-pass: 71883e40620a567a, 7168dd781ca7efb9, 34992f2b65a789a5) folded exactly with an LDS
    // barrier, so they translate instead of being dropped: their absence left reflections
    // smeared and ghosting (#74, #41). City flights 2026-12-02: 15.22/14.31 fps against 15.29, no
    // deaths, recordings clean (no garbage on glass or cars). Part of the shader cache key.
    // Without ray tracing 34992f2b65a789a5 is left out: folded, it washed out the phone's screen and
    // glass (issue 267, ray tracing off; the reporter's per-hash runs: the other two alone look right, it
    // alone does not). With ray tracing it stays ([`EXACT64_RT`]). `--set NVRT_EXACT64=1` folds
    // all three again.
    ("NVRT_EXACT64", EXACT64_NO_RT),
    // While DLSS loads, NGX and CUDA reserve 36,864 MB and 20,480 MB at fixed addresses inside the
    // title's window [4 GiB, 128 GiB); on many PCs the title's 6.5 GB heap then found no room and a
    // 2.4 GB reservation after it was refused, and the title ended at start (#238, #291, a player's
    // report: largest free run 6,143 MB, then 1,863 MB). The window held whole for the load sends
    // those reservations elsewhere. Flights 2026-12-02: 4 runs, no "no room at first", picture clean.
    ("NVRT_DLSS_WINDOW_HOLD", "1"),
];

/// Settings a start keeps from its surroundings; every other
/// `NVRT_...` variable is cleared before the settings are put in (a
/// restart from the menu inherits the last run's).
///
/// `NVRT_HOME` and `NVRT_ADAPTER` are read again after the clearing:
/// the cache and save folders (`Config::load` in `run`), the restart the F1
/// menu or the warm-up starts (which inherits this environment), and the
/// card the host device is made on. Cleared, the caches and saves went to
/// `%LOCALAPPDATA%` with `NVRT_HOME` set (#472), and a named card was
/// passed over for the one with the most memory.
/// PCs with at most this much RAM are small for tmpfs mirrors ([`linux_tmpfs_mirrors`]).
const LOW_RAM_GB: u64 = 20;

/// The PC's physical memory in GB (rounded up: a "16 GB" PC reports a little less).
#[cfg(windows)]
fn pc_ram_gb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a sized structure of ours.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then(|| status.ullTotalPhys.div_ceil(1 << 30))
}

#[cfg(not(windows))]
fn pc_ram_gb() -> Option<u64> {
    None
}

/// Linux (Proton/Wine): the CPU mirrors (`NVRT_CARD_CPU_FILE`) go to tmpfs, `/dev/shm`, when
/// the PC has more than [`LOW_RAM_GB`] of RAM and tmpfs has [`TMPFS_ROOM_GB`] free. #144
/// (RTX 5070 Ti, 32 GB, btrfs with zstd): ~3,800 mapped-shared mirror files on btrfs put 28-31% of
/// the game's CPU in the kernel (btrfs_page_mkwrite spin locks, TLB-flush interrupts); on
/// /dev/shm 12-15%, prep median/p90 32/105 -> 20/31 ms, fps p10 9.8 -> 21.7. Pages of a shared
/// file mapping take RAM on either; tmpfs only never writes them to a disk, so small-RAM PCs keep
/// the cache folder. `NVRT_MIRRORS_TMPFS=0` keeps it too.
#[cfg(windows)]
pub(crate) fn linux_tmpfs_mirrors() -> Option<std::path::PathBuf> {
    if std::env::var("NVRT_MIRRORS_TMPFS").as_deref() == Ok("0") || !crate::on_wine() {
        return None;
    }
    // Wine maps the Linux root to Z:.
    let shm = std::path::Path::new(r"Z:\dev\shm");
    let room_gb = free_gb(shm)?;
    if !pc_ram_gb().is_some_and(|gb| gb > LOW_RAM_GB) || room_gb < TMPFS_ROOM_GB {
        return None;
    }
    let folder = shm.join("Nova-cpu-mirrors");
    std::fs::create_dir_all(&folder).ok()?;
    // Files of a run that crashed stay in RAM until removed: `cpu_mirror_files` removes them,
    // here and in the cache folder.
    println!("cpu mirrors    on tmpfs (/dev/shm, {room_gb} GB free): no disk file system locks (NVRT_MIRRORS_TMPFS=0 for the cache folder)");
    Some(folder)
}

#[cfg(not(windows))]
pub(crate) fn linux_tmpfs_mirrors() -> Option<std::path::PathBuf> {
    None
}

/// Free space tmpfs needs for the mirrors: Series S flights used ~3.3 GB of them (#144).
const TMPFS_ROOM_GB: u64 = 8;

#[cfg(windows)]
fn free_gb(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    if !path.is_dir() {
        return None;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path and one out value of ours; the others may be null.
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free >> 30)
}

const PRELOAD_JOBS: &str = "NVRT_PRELOAD_JOBS";

/// `NVRT_PRELOAD_KEEP_MARKS=1` (off by default): a translator change keeps `warm-done.txt`.
const KEEP_MARKS: &str = "NVRT_PRELOAD_KEEP_MARKS";

const KEPT: &[&str] = &[
    "NVRT_HOME",
    // (Said by `nvrt_core::folders::apply`: these two came from F1's picks, not from Windows.)
    "NVRT_HOME_PICKED",
    "NVRT_CACHE_DIR_PICKED",
    nvrt_core::i18n::LANGUAGE,
    "NVRT_KEEP_OLD_SHADERS",
    KEEP_MARKS,
    "NVRT_ADAPTER",
    "NVRT_CONFIG",
    "NVRT_GAME_DIR",
    "NVRT_CACHE_DIR",
    "NVRT_DATA_DIR",
    "NVRT_STREAMLINE_DIR",
    "NVRT_FIDELITYFX_DIR",
    "NVRT_LOG",
    PRELOAD_JOBS,
    "NVRT_ALLOW_MODDED",
    "NVRT_MENU_PAD",
    "NVRT_NATIVE_MOUSE",
    "NVRT_MOUSE_SENS",
    "NVRT_MOUSE_INVERT_Y",
    "NVRT_WHEEL_SENS",
    "NVRT_WHEEL_SCROLL_INVERT",
    "NVRT_MAP_DRAG_SENS",
    "NVRT_MAP_DRAG_INVERT",
    "NVRT_MENU_MOUSE",
    "NVRT_VEHICLE_AUTO_CENTER",
    "NVRT_PROMPTS",
    "NVRT_VIEW_START_REMAINDER",
];

/// The switch that turns [`auto_switches`] on (`NVRT_AUTO_SWITCHES=1`, in the settings file or
/// `--set`; a variable in the environment is cleared like any other, [`KEPT`]). Off by default:
/// the owner's rule (2026-12-03) is that the recommended settings are offered once at the first
/// start ([`offer_auto_detect`]) and not applied again behind the player's back.
const AUTO_SWITCHES: &str = "NVRT_AUTO_SWITCHES";

/// The settings-file line that records the one-time offer of auto-detect's picks was made
/// (answered either way), so it is never asked again.
const AUTO_OFFERED: &str = "NVRT_MENU_AUTO_OFFERED";

/// Whether the player can be asked a question here: what they type comes from a console, and
/// what we print goes straight to one. A launcher that reads our output line by line
/// (`Play-MyRig.cmd`, `scripts\play-rig.ps1`) shows a question that ends without a new line
/// only when something else ends the line, so the start waited, unseen, for an answer (the
/// first-start offer of auto-detect's picks, 2026-12-03). Not asked, each question's own
/// no-console path runs.
fn can_ask() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// A console read that a question started and gave up on. Its thread still waits in
/// `read_line` and holds the console's input, so a read started after it would get only the
/// line after the next one: the next question takes this read's line instead.
type Unanswered = std::sync::Mutex<Option<std::sync::mpsc::Receiver<String>>>;
static UNANSWERED: Unanswered = std::sync::Mutex::new(None);

/// The line the player types for the question just printed, or `None` when `wait` ran out.
/// Every question of the start asks here, so one given up on never takes the next one's answer.
fn answer(wait: Option<std::time::Duration>) -> Option<String> {
    answer_from(&UNANSWERED, wait, |typed_early| {
        if typed_early {
            use windows_sys::Win32::System::Console::{FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE};
            // SAFETY: the process's own input handle; one that is no console's only makes the call fail.
            unsafe { FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE)) };
        }
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        line
    })
}

/// [`answer`], with the place the unanswered read is kept and the way a line is read given.
/// `read` is told whether to drop what is typed and not read yet.
fn answer_from(
    kept: &Unanswered,
    wait: Option<std::time::Duration>,
    read: impl FnOnce(bool) -> String + Send + 'static,
) -> Option<String> {
    use std::sync::mpsc::{RecvTimeoutError, TryRecvError, channel};
    // A line that is already there was typed before this question was shown: not its answer,
    // and neither are the lines typed after it, which no read has taken yet.
    let unanswered = kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let early = unanswered.as_ref().map(|rx| rx.try_recv());
    let typed_early = matches!(early, Some(Ok(_)));
    let waiting = unanswered.filter(|_| matches!(early, Some(Err(TryRecvError::Empty))));
    let rx = match (waiting, wait) {
        (Some(rx), _) => rx,
        (None, None) => return Some(read(typed_early)),
        (None, Some(_)) => {
            let (tx, rx) = channel();
            std::thread::Builder::new()
                .name("console-answer".into())
                .spawn(move || {
                    let _ = tx.send(read(typed_early));
                })
                .ok()?;
            rx
        }
    };
    let Some(wait) = wait else {
        return rx.recv().ok();
    };
    match rx.recv_timeout(wait) {
        Ok(line) => Some(line),
        Err(RecvTimeoutError::Timeout) => {
            *kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rx);
            None
        }
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// Whether the first-start offer is still due: auto-detect never wrote to this file (no
/// `NVRT_MENU_AUTO` mark) and the offer was not made before.
fn auto_offer_due(lines: &[(String, String)]) -> bool {
    nvrt_hle::rig::auto_mark(lines).is_none() && nvrt_hle::settings::saved(lines, AUTO_OFFERED).is_none()
}

/// Offers auto-detect's picks for this PC once, at the first start in `home` from a console
/// ([`crate::rig::base_once`]: only rows the player has not set). Either answer is recorded
/// ([`AUTO_OFFERED`]) and the question never comes back; `Nova rig --write` or F1's
/// "run auto-detect again" apply the picks later.
#[cfg(windows)]
fn offer_auto_detect(home: &Path) {
    let file = nvrt_hle::settings::file_in(home);
    let lines = nvrt_hle::settings::read(&file).unwrap_or_default();
    if !auto_offer_due(&lines) || !can_ask() {
        return;
    }
    let rec = nvrt_hle::rig::recommend(&nvrt_hle::rig::detect());
    println!(
        "Recommended settings for this PC: preset {} ({}).",
        rec.preset.to_uppercase(),
        rec.reasons.join("; ")
    );
    print!(
        "Apply them now? Only settings you have not changed are set; this is asked once. [Y/n] \
         (no answer in {} s: not applied) ",
        OFFER_WAIT.as_secs()
    );
    let _ = std::io::stdout().flush();
    // A start nobody watches (a launcher or script with a console of its own) must not wait
    // here for ever: the answer is read on a thread of its own and given up on after a while.
    let Some(answer) = answer(Some(OFFER_WAIT)) else {
        println!();
        println!("No answer: not applied. `Nova rig --write` or F1 AUTO-DETECT applies them later.");
        if let Err(e) = nvrt_hle::settings::write(&file, &offered_note(&file)) {
            println!("could not note the offer in {}: {e}", file.display());
        }
        return;
    };
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        println!("Not applied. `Nova rig --write` applies them later; F1 changes any setting.");
    } else {
        match crate::rig::base_once(home, &rec) {
            Ok(Some(_)) => println!("{}", nvrt_hle::rig::summary(&rec)),
            Ok(None) => {}
            Err(e) => println!("{e:#}"),
        }
    }
    if let Err(e) = nvrt_hle::settings::write(&file, &offered_note(&file)) {
        println!("could not note the answer in {}: {e}", file.display());
    }
}

/// How long the one-time offer waits for an answer.
#[cfg(windows)]
const OFFER_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The lines that mark the offer as made. A file made here gets this build's settings version,
/// like auto-detect's own write, so the next start does not ask its one-time question about it.
#[cfg(windows)]
fn offered_note(file: &Path) -> Vec<(&'static str, &'static str)> {
    let mut note = vec![(AUTO_OFFERED, "1")];
    if !file.exists() {
        note.push(settings_version());
    }
    note
}

/// Puts the per-start picks of `nvrt_gpu::rig::per_start` (play-rig's two rules: the texture
/// room with frame generation, the pipeline workers by free commit) into `s`, as the lowest layer
/// above the built-in defaults: a value the player has in the settings file or `--set` stays.
/// Nothing is written to the file; the picks are worked out again at every start, so the
/// settings-version question ([`players_own`]) never sees them. The lines to print: one for each
/// switch set with its reason, one for each left to the player.
fn auto_switches(s: &mut BTreeMap<String, String>, menu: &[(String, String)], o: &Play) -> Vec<String> {
    let more: Vec<String> = o.more.clone();
    // The last word wins: --set over the settings file (which `s` already holds).
    let file = menu.iter().rev().find(|(k, _)| k == AUTO_SWITCHES).map(|(_, v)| v.trim().to_owned());
    let set = more.iter().rev().filter_map(|m| m.split_once('=')).find(|(k, _)| k.trim() == AUTO_SWITCHES).map(|(_, v)| v.trim().to_owned());
    let in_s = s.remove(AUTO_SWITCHES).map(|v| v.trim().to_owned());
    if set.or(in_s).or(file).as_deref() != Some("1") {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        let hw = nvrt_hle::rig::detect_in_game();
        let x = s.get("NVRT_FRAMEGEN_X").and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
        apply_auto(s, menu, &more, nvrt_hle::rig::per_start(&hw, x))
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// [`auto_switches`] for given picks.
fn apply_auto(
    s: &mut BTreeMap<String, String>,
    menu: &[(String, String)],
    more: &[String],
    picks: Vec<(&'static str, String, String)>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, value, reason) in picks {
        let theirs = menu.iter().any(|(k, _)| k == key) || more.iter().filter_map(|m| m.split_once('=')).any(|(k, _)| k.trim() == key);
        if theirs {
            lines.push(format!("auto switch {key}: left as you set it (settings file or --set); auto-detect would use {value} ({reason})."));
            continue;
        }
        if key == "NVRT_TEXTURE_ROOM_PERCENT" {
            // As a `--set` of it does: the 80 % cap kept for frame generation that may not run goes.
            s.remove("NVRT_FRAMEGEN_ROOM_RESERVE");
        }
        lines.push(format!("auto switch {key}={value}: {reason} (this start only, not saved)."));
        s.insert(key.to_owned(), value);
    }
    lines
}

/// A `NVRT_...` variable (in any case, as Windows reads the names) that is not a kept path.
fn stale_switch(name: &str) -> bool {
    name.get(.."NVRT_".len()).is_some_and(|p| p.eq_ignore_ascii_case("NVRT_")) && !KEPT.iter().any(|kept| name.eq_ignore_ascii_case(kept))
}

const FG_TYPES: [&str; 4] = ["auto", "dlss", "fsr", "fsr4"];
/// Not a switch: what `settings` turned off for want of DLSS, for `prepare` to say and take out.
const NO_DLSS_NOTE: &str = "NVRT_MENU_NO_DLSS_NOTE";
/// The default mouse and keyboard bindings, written beside the settings on first use.
const MNK_BINDINGS: &str = include_str!("../../../bindings.ini");

/// Writes the default bindings to `file` if nothing is there, and never over a file that is:
/// the file is made and opened in one step that fails when it exists (`create_new`), and
/// that is taken as done. It was "not a file? then write", two steps: a `bindings.ini` the
/// first could not see (a file the system would not answer for just then, or one made in
/// between by a second start or by the player) was emptied and written over by the second,
/// and the keys the player had set were gone.
fn default_bindings(file: &Path) -> std::io::Result<()> {
    match std::fs::OpenOptions::new().write(true).create_new(true).open(file) {
        Ok(mut new) => new.write_all(MNK_BINDINGS.as_bytes()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

const RESOLUTIONS: [&str; 3] = ["1440", "1080to1440", "4k"];
const DLSS_MODES: [&str; 6] = ["off", "dlaa", "quality", "balanced", "performance", "ultraperformance"];
const REFLEX_MODES: [&str; 3] = ["off", "on", "boost"];
/// The Series S scene heights the F1 menu offers and the DLSS mode of each: the picture
/// is 1920x1080, the scene that mode's share of it (720: the game's own size, and what
/// it stays at without DLSS: the title's own FidelityFX path from 540 stopped it at the
/// start, 0xc0000094, a division by zero in the title, 2026-11-28).
/// 360 (ultra performance) is also the one size DLSS takes where a driver-side DLSS override
/// at ultra performance answers 640x360 for every mode (an RTX 3060, 2026-11-28).
/// No 1080: with its scene at DLAA's 1920x1080 the Series S title stops during the boot
/// screens (`Mode::on_console`, #707, #710), so DLAA asked on Series S (the DLSS line,
/// `--dlss dlaa`, a 1080 saved before) is 720's quality.
const S_SIZES: [(&str, &str); 4] = [("720", "quality"), ("626", "balanced"), ("540", "performance"), ("360", "ultraperformance")];

#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Play {
    #[arg(help = i18n::text("cli.play.exe"))]
    exe: Option<PathBuf>,
    #[arg(help = i18n::text("cli.play.series_s"), long)]
    series_s: bool,
    #[arg(help = i18n::text("cli.play.res"), long, default_value = "1440", value_parser = RESOLUTIONS)]
    res: String,
    #[arg(help = i18n::text("cli.play.dlss"), long, default_value = "quality", value_parser = DLSS_MODES)]
    dlss: String,
    #[arg(help = i18n::text("cli.play.framegen"), long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    #[arg(help = i18n::text("cli.play.framegen_ready"), long)]
    framegen_ready: bool,
    #[arg(help = i18n::text("cli.play.no_framegen_ready"), long)]
    no_framegen_ready: bool,
    #[arg(help = i18n::text("cli.play.fg_type"), long, default_value = "auto", value_parser = FG_TYPES)]
    fg_type: String,
    #[arg(help = i18n::text("cli.play.reflex"), long, default_value = "off", value_parser = REFLEX_MODES)]
    reflex: String,
    #[arg(help = i18n::text("cli.play.fps"), long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: u32,
    #[arg(help = i18n::text("cli.play.set"), long = "set", value_name = "NAME=VALUE")]
    more: Vec<String>,
    #[arg(help = i18n::text("cli.play.preload"), long)]
    pub(crate) preload: bool,
}

/// What a preload is, said before it begins.
/// Play mode's default switches, `NAME=VALUE` a line ([`SETTINGS`]): `Nova play-defaults`, read
/// by `scripts\build-Nova.ps1` so that its starts and `Nova play`'s cannot drift apart (#205).
pub(crate) fn print_defaults() {
    for (name, value) in SETTINGS {
        println!("{name}={value}");
    }
}

pub(crate) fn explain_preload() {
    println!();
    for key in [
        "preload.explain.translate",
        "preload.explain.build",
        "preload.explain.reduce_stutter",
        "preload.explain.duration",
        "preload.explain.resume",
        "preload.explain.invalidate",
    ] {
        println!("{}", tr(key));
    }
    println!();
}

/// The cache's folders `clear_shaders` deletes: the translated shaders, and the
/// pipelines made of them with what was written down of them (the pipeline
/// book, the library, the warm-up's progress). The translated title (`images`)
/// is left: it is not made of shaders, and making it again takes a while.
const SHADER_FOLDERS: [&str; 2] = ["shaders", "pipelines"];

/// The F1 menu's "CLEAR SHADER CACHE" (`NVRT_CLEAR_SHADERS=1` at the start
/// it asks for, #496) and `nova clear-shaders`: deletes what the title's
/// shaders were made into so far, so the next start makes them again (as the
/// game goes, or all at once with a preload). Settings, saves and logs are not
/// in the cache and stay; the graphics driver's own copies are in its shader
/// cache, which Windows' Disk Cleanup (DirectX Shader Cache) clears.
pub(crate) fn clear_shaders() -> Result<()> {
    let cfg = nvrt_core::Config::load()?;
    println!("Clearing the shader cache in {} ...", cfg.cache_dir.display());
    let freed = clear_shaders_in(&cfg.cache_dir)
        .with_context(|| format!("clearing the shader cache in {} (is the game still running?)", cfg.cache_dir.display()))?;
    println!("Shader cache cleared: {:.0} MB freed. Shaders are made again as you play, or all at once with a preload.", freed as f64 / 1e6);
    Ok(())
}

/// The file in the cache that names the translator its shaders were made with.
const TRANSLATOR_MARK: &str = "translator.txt";

/// At a start: a cache whose shaders were made by another translator (an
/// update that changed how shaders are translated, or a cache from before
/// this check) holds nothing this build reads, only disk space; its translated
/// shaders (`shaders/`) and compiled host pipeline artifacts inside `pipelines/`
/// are deleted, while the title's translator-independent pipeline book
/// (`known-pipelines.bin`, `known-shaders.bin`, `early-pipelines.txt`,
/// `slow-pipelines.txt`, `static-samplers.txt`) stays so `preload` can rebuild
/// host pipelines for the new translator. The mark then names this build's
/// translator. A cache from a build with the same translator is kept. Not done
/// for a cache folder the caller named (`NVRT_CACHE_DIR`: benches and A/B
/// runs share one between builds), nor with `NVRT_KEEP_OLD_SHADERS=1`.
pub(crate) fn clear_stale_shaders(named_cache: bool) {
    if named_cache || std::env::var_os("NVRT_KEEP_OLD_SHADERS").is_some_and(|v| v == "1") {
        return;
    }
    let Some(id) = nvrt_hle::modules::d3d12x::shader_translator_id() else { return };
    let Ok(cfg) = nvrt_core::Config::load() else { return };
    let env_is_1 = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    match clear_stale_in(&cfg.cache_dir, &id, keeps_marks(env_is_1(KEEP_MARKS), env_is_1("NVRT_WARM_SHARED"))) {
        Ok(Some(freed)) => println!(
            "This update translates shaders differently: the old shader cache ({:.0} MB) was deleted; shaders are made again.",
            freed as f64 / 1e6
        ),
        Ok(None) => {}
        Err(e) => println!("The old shader cache was not deleted: {e}. Starting the game."),
    }
}

/// Whether a translator change keeps the done marks (`NVRT_PRELOAD_KEEP_MARKS=1`). The marks are
/// named by the translated code (`known::names`) under a fingerprint without the translator, so a
/// pipeline whose translation changed has a new name and is made again; one that did not keeps its
/// mark, and the driver's cache (by content) answers for it. Not with `NVRT_WARM_SHARED=1`: those
/// marks mean "stored in the host pipeline library", which this change deletes.
fn keeps_marks(switch: bool, shared: bool) -> bool {
    switch && !shared
}

/// `Some(bytes freed)` when `cache` held translated shaders or host pipeline
/// artifacts of another translator than `id` (or had no mark) and they were
/// deleted; the mark then names `id`.
fn clear_stale_in(cache: &Path, id: &str, keep_marks: bool) -> std::io::Result<Option<u64>> {
    let mark = cache.join(TRANSLATOR_MARK);
    let old = match std::fs::read(&mark) {
        Ok(bytes) => String::from_utf8(bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if old.as_deref().map(str::trim) == Some(id) {
        return Ok(None);
    }
    let freed = clear_stale_artifacts_in(cache, keep_marks)?;
    std::fs::create_dir_all(cache)?;
    std::fs::write(&mark, id)?;
    Ok(freed)
}

/// Whether a direct entry in `cache/pipelines` is a translator-dependent host
/// build artifact rather than part of the title's recorded pipeline book.
fn is_stale_pipeline_entry(name: &str, keep_marks: bool) -> bool {
    name == "adapters"
        || (name == "warm-done.txt" && !keep_marks)
        || name == "warm-bad.txt"
        || name.starts_with("host-pipelines.")
}

/// Deletes translated shaders (`shaders/`) and compiled host pipeline
/// artifacts in `pipelines/`, keeping the title's translator-independent
/// pipeline book (`known-*.bin`, `early-pipelines.txt`, `slow-pipelines.txt`,
/// `static-samplers.txt`). Returns `Some(bytes freed)` if any stale entry was
/// present and removed.
fn clear_stale_artifacts_in(cache: &Path, keep_marks: bool) -> std::io::Result<Option<u64>> {
    let mut removed = false;
    let mut freed = 0u64;
    let shaders = cache.join("shaders");
    if shaders.is_dir() {
        freed += dir_size(&shaders);
        std::fs::remove_dir_all(&shaders)?;
        removed = true;
    }
    let pipelines = cache.join("pipelines");
    if pipelines.is_dir() {
        for entry in std::fs::read_dir(&pipelines)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !is_stale_pipeline_entry(name, keep_marks) {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                freed += dir_size(&path);
                std::fs::remove_dir_all(&path)?;
            } else {
                freed += entry.metadata().map_or(0, |m| m.len());
                std::fs::remove_file(&path)?;
            }
            removed = true;
        }
    }
    Ok(removed.then_some(freed))
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Deletes `SHADER_FOLDERS` in `cache` and returns how many bytes their files
/// held. A folder that is not there is not an error.
fn clear_shaders_in(cache: &Path) -> std::io::Result<u64> {
    let mut freed = 0;
    for folder in SHADER_FOLDERS {
        let dir = cache.join(folder);
        if !dir.is_dir() {
            continue;
        }
        let held = dir_size(&dir);
        std::fs::remove_dir_all(&dir)?;
        freed += held;
    }
    Ok(freed)
}

/// Runs `nova preload` over the title's folder with this start's settings
/// (the translations depend on them), then lets the start go on, whatever came of it.
pub(crate) fn preload(exe: &Path, warmup_mark: Option<&Path>) {
    let folder = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let began = std::time::Instant::now();
    // In a window of its own (`preload_ui`): how far it is, and a button to play now.
    let done = match std::env::current_exe().map(|program| crate::preload_ui::run(&program, &folder)) {
        Ok(crate::preload_ui::Outcome::Finished(done)) => done,
        Ok(crate::preload_ui::Outcome::PlayNow) => {
            keep_progress(warmup_mark);
            let minutes = format!("{:.1}", began.elapsed().as_secs_f64() / 60.0);
            println!("{}", tr_format("play.preload.play_now", &[&minutes]));
            return;
        }
        Ok(crate::preload_ui::Outcome::Quit) => {
            keep_progress(warmup_mark);
            println!("{}", tr("play.preload.quit"));
            std::process::exit(0);
        }
        Err(e) => Err(e),
    };
    if !matches!(&done, Ok(s) if s.success()) {
        keep_progress(warmup_mark);
    }
    finish_preload(done, warmup_mark, began.elapsed().as_secs_f64() / 60.0);
}

/// `NVRT_PRELOAD_RESUME=1`: a preload that stopped early leaves where it stood beside the mark
/// (`preload_resume`), for the next start to say how much is left. A record that cannot be
/// written is said and costs nothing: the next start asks as it always did.
fn keep_progress(mark: Option<&Path>) {
    let Some(mark) = mark.filter(|_| crate::preload_resume::on()) else { return };
    let partial = crate::preload_ui::partial();
    if let Err(e) = crate::preload_resume::write(mark, &partial) {
        println!("NVRT_PRELOAD_RESUME: could not write {}: {e}", crate::preload_resume::path_for(mark).display());
    }
}

fn finish_preload(done: std::io::Result<std::process::ExitStatus>, warmup_mark: Option<&Path>, minutes: f64) {
    let minutes = format!("{minutes:.1}");
    match done {
        Ok(s) if s.success() => {
            if let Some(mark) = warmup_mark {
                if crate::preload_resume::on() {
                    crate::preload_resume::clear(mark);
                }
                write_mark(mark);
            }
            println!("{}", tr_format("play.preload.finished", &[&minutes]));
        }
        Ok(s) => println!("{}", tr_format("play.preload.stopped", &[&s, &minutes])),
        Err(e) => println!("{}", tr_format("play.preload.spawn_failed", &[&e])),
    }
}

/// The marker records a completed preload. Its presence alone matters.
fn write_mark(mark: &Path) {
    let written = mark.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
        std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(mark)
    });
    if let Err(e) = written {
        println!("{}", tr_format("play.preload.marker_failed", &[&mark.display(), &e]));
    }
}

/// `Nova preload` from a shell or a script, over every known pipeline of the whole title:
/// recorded as the first start's preload window records its own, in the mark the next
/// `Nova play` waits for ([`done_mark`], `shared`: NVRT_WARM_SHARED), so that start does not
/// run the whole preload a second time (it did, 30.6 min, after a script's
/// `Nova preload <game folder> --all` that had just finished).
/// Not with a named cache (benches, tests): the mark is for the default cache.
pub(crate) fn record_preload(shared: bool) {
    if nvrt_core::folders::cache_named() {
        return;
    }
    let (Ok(home), Ok(program)) = (home(), std::env::current_exe()) else { return };
    let by_content = shared.then(|| shared_mark(&home)).flatten();
    if let Some(mark) = done_mark(&home, &program, by_content) {
        write_mark(&mark);
    }
}

/// A folder `Nova preload` was given is the whole title when it is the one the preload window
/// gives it: the folder of the game's executable (where `prepare` finds it, [`find_title`]), or the
/// configured `game_dir`. A subfolder is not: `translate::precompile` reads only what it is given.
pub(crate) fn is_title_folder(folder: &Path) -> bool {
    let configured = nvrt_core::Config::load().ok().and_then(|c| c.game_dir);
    title_folder_in(folder, configured.as_deref())
}

fn title_folder_in(folder: &Path, configured: Option<&Path>) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    folder.is_dir()
        && (find_title(folder).is_some()
            || configured.and_then(canonical).is_some_and(|c| canonical(folder) == Some(c)))
}

/// `path` without the verbatim prefix `fs::canonicalize` gives it on Windows:
/// `\\?\C:\x` becomes `C:\x`, and a network share's `\\?\UNC\server\share\x`
/// (or a mapped drive's) becomes `\\server\share\x`.
pub(crate) fn without_verbatim_prefix(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text)),
    }
}

/// One game per Nova folder (#263): a second start while one runs ran a whole second
/// game on the same saves, settings and shader cache, and rewrote the cache's pipeline lists
/// under the first. The first start holds a named mutex for its folder; another is refused with
/// a line saying so. A restart (F1's, or the title starting itself again) waits for the run
/// before it to end, a minute at most.
#[cfg(windows)]
pub(crate) fn one_at_a_time() -> Result<()> {
    let restart = std::env::var_os("NVRT_MENU_PLAY").is_some() || std::env::var_os("NVRT_RELAUNCHED_FROM").is_some();
    let held = one_at_a_time_in(&home()?, restart)?;
    // Held for the life of the process.
    std::mem::forget(held);
    Ok(())
}

/// The mutex of `home`'s runs, held (or refused, or waited for with `restart`).
#[cfg(windows)]
fn one_at_a_time_in(home: &Path, restart: bool) -> Result<Option<OwnedMutex>> {
    use std::hash::{Hash, Hasher};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    home.to_string_lossy().to_lowercase().hash(&mut hasher);
    let name: Vec<u16> = format!("Local\\Nova-play-{:016x}", hasher.finish()).encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name.
    let (mutex, existed) = unsafe {
        let m = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        (m, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if mutex.is_null() {
        return Ok(None);
    }
    let mutex = OwnedMutex(mutex);
    if !existed {
        return Ok(Some(mutex));
    }
    if !restart {
        anyhow::bail!(
            "the game is already running from this Nova folder ({}). Close it first; a second one would share its saves and shader cache",
            home.display()
        );
    }
    // SAFETY: our own handle.
    let waited = unsafe { WaitForSingleObject(mutex.0, 60_000) };
    if waited != WAIT_OBJECT_0 && waited != WAIT_ABANDONED {
        println!("The run before this restart has not ended after a minute; starting anyway.");
    }
    Ok(Some(mutex))
}

/// A mutex handle of ours, closed when dropped (which lets it go).
#[cfg(windows)]
struct OwnedMutex(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for OwnedMutex {
    fn drop(&mut self) {
        // SAFETY: our own handle; releasing one not owned fails harmlessly.
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn one_at_a_time() -> Result<()> {
    Ok(())
}

/// `%LOCALAPPDATA%\Nova`, or the folder `NVRT_HOME` names.
pub(crate) fn home() -> Result<PathBuf> {
    if let Some(home) = nvrt_core::config::home_override() {
        return Ok(home);
    }
    let base = std::env::var_os("LOCALAPPDATA").context("no %LOCALAPPDATA% to keep settings and logs in")?;
    Ok(PathBuf::from(base).join("Nova"))
}

/// `nova pads`: the pad settings `Nova-settings.txt` holds (`NVRT_PAD_BUTTONS`,
/// `NVRT_GENERIC_PADS`, `NVRT_DUALSENSE`) put into the environment, as a start puts them,
/// so it shows what the game will read. One already in the environment is kept.
pub fn pad_settings() {
    let Ok(home) = home() else { return };
    let text = std::fs::read_to_string(home.join("Nova-settings.txt")).unwrap_or_default();
    // The last line of a setting wins, as at a start.
    for (k, v) in parse_menu(&text).into_iter().rev() {
        let pads = k.starts_with("NVRT_PAD_") || k == "NVRT_GENERIC_PADS" || k == "NVRT_DUALSENSE";
        if pads && std::env::var_os(&k).is_none() {
            // SAFETY: called before any other thread is started.
            unsafe { std::env::set_var(k, v) };
        }
    }
}

/// Where `nova get-dlss` puts NVIDIA's files.
fn nvidia_home() -> Result<PathBuf> {
    Ok(home()?.join("nvidia-sdk"))
}

fn has_streamline(dir: &Path) -> bool {
    dir.join("sl.interposer.dll").is_file()
}

/// What `scripts\get-nvidia-sdks.ps1` fetches (its `$dlls`).
const STREAMLINE_FILES: [&str; 8] = [
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.dlss.dll",
    "sl.dlss_g.dll",
    "sl.reflex.dll",
    "sl.pcl.dll",
    "nvngx_dlss.dll",
    "nvngx_dlssg.dll",
];

/// Whether a fetch into `dir` finished: every file of it is there. The interposer alone is
/// left by one that stopped part way (the connection lost, or a file that failed its signature
/// check and was removed), and counted as done, it was never offered or fetched again.
fn fetched_streamline(dir: &Path) -> bool {
    STREAMLINE_FILES.iter().all(|f| dir.join(f).is_file())
}

/// The folder with NVIDIA's files: the one `NVRT_STREAMLINE_DIR` names,
/// where `get-dlss` puts them, or beside this program (a repository's
/// `nvidia-sdk`, or the files themselves).
fn streamline_dir(here: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("NVRT_STREAMLINE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    // Ours only once a fetch finished there; a folder of one's own may hold less (DLSS alone).
    let ours = nvidia_home().ok().map(|d| d.join("Streamline").join("bin").join("x64")).filter(|d| fetched_streamline(d));
    let beside = [here.join("nvidia-sdk").join("Streamline").join("bin").join("x64"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| has_streamline(d))
}

/// Where `nova get-fsr` puts AMD's files.
fn amd_home() -> Result<PathBuf> {
    Ok(home()?.join("amd-fidelityfx"))
}

fn has_fsr(dir: &Path) -> bool {
    FSR_FILES.iter().all(|f| dir.join(f).is_file())
}

fn has_pc_fsr(dir: &Path) -> bool {
    dir.join(FSR_UPSCALER_FILE).is_file()
}

/// The folder with AMD's FidelityFX DLLs: the one `NVRT_FIDELITYFX_DIR` names,
/// where `get-fsr` puts them, or beside this program (a `fidelityfx` folder,
/// a repository's `amd-sdk`, or the files themselves).
fn fidelityfx_dir(here: &Path, need_upscaler: bool) -> Option<PathBuf> {
    let named = std::env::var_os("NVRT_FIDELITYFX_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let ours = amd_home().ok();
    let beside = [here.join("fidelityfx"), here.join("amd-sdk").join("FidelityFX").join("bin"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| if need_upscaler { has_pc_fsr(d) } else { has_fsr(d) })
}

/// F1's ULTRA PERFORMANCE row: on, a start takes the cheapest picture and passes
/// whatever the other rows say, so that weak PCs can play at all (it looks a lot worse).
const ULTRA: &str = "NVRT_MENU_ULTRA";
/// F1's PRESETS row (the menu sets the rows of each); `ultra` is ULTRA PERFORMANCE, which
/// also overrides here. Not saved, an older file's `NVRT_MENU_ULTRA=1` is that preset.
const PRESET: &str = "NVRT_MENU_PRESET";
const PRESETS: [&str; 7] = ["custom", "ultra", "low", "medium", "high", "veryhigh", "max"];
/// F1's RAY TRACING row: `off`, `software` (`NVRT_BVH_BUILDER=1`) or `hardware`
/// (`NVRT_HW_RT=1`; the two never run together, crate `nvrt-gpu`, hwrt.rs). Not saved,
/// those two lines of an older file stand.
const RT: &str = "NVRT_MENU_RT";
/// What ULTRA PERFORMANCE turns off: ray tracing (both kinds), the water light, the light,
/// reflection and fog estimates, repainted textures, the gray shadow lift.
const ULTRA_OFF: &[&str] = &[
    "NVRT_BVH_BUILDER",
    "NVRT_HW_RT",
    "NVRT_WATER_LIGHT",
    "NVRT_AMBIENT",
    "NVRT_AMBIENT_SPECULAR",
    "NVRT_AMBIENT_AIR",
    "NVRT_PAINTED_EVERY",
    "NVRT_SHADOW_LIFT",
];
/// ... the card memory it keeps under (6 GB in all, at most 1.5 GB of it for the title's
/// memory arenas, which go to the PC's memory past that) ...
const ULTRA_MEMORY: &[(&str, &str)] = &[("NVRT_VRAM_BUDGET_MB", "6144"), ("NVRT_MEMORY_CARD_MB", "1536")];
/// ... and the passes it leaves out: face relocation and heat haze (as the default does).
const ULTRA_LEAVE_OUT: &str = "02384a60fda6f2d0,731a39171b568298";

/// The saved choices a safe start leaves out ([`safe_start`]).
const SAFE_START_LEAVES_OUT: &[&str] = &[
    "NVRT_MENU_RES",
    "NVRT_MENU_S_OUT",
    "NVRT_MENU_RT",
    "NVRT_MENU_PRESET",
    "NVRT_MENU_ULTRA",
    "NVRT_MENU_FRAMEGEN",
    "NVRT_HW_RT",
    "NVRT_BVH_BUILDER",
    "NVRT_PAINTED_EVERY",
    "NVRT_VRAM_BUDGET_MB",
    "NVRT_TEXTURE_QUALITY",
    "NVRT_FULLSCREEN",
    "NVRT_HDR",
    "NVRT_ASPECT",
];

/// Whether a Shift key is held as the program starts.
fn safe_start() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
        // SAFETY: reads the key's state; no pointers.
        (unsafe { GetAsyncKeyState(i32::from(VK_SHIFT)) } as u16 & 0x8000) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The version of the settings file this build writes (`SETTINGS_VERSION_KEY`).
const SETTINGS_VERSION: u32 = 2;
/// A `NVRT_MENU_` name: kept in the file by the menu, never a switch of the run.
const SETTINGS_VERSION_KEY: &str = "NVRT_MENU_SETTINGS_VERSION";
const UPDATE_CHECK: &str = "NVRT_UPDATE_CHECK";
/// The version line a launcher puts in a settings file it makes (`Nova rig`), so the next
/// start has nothing to ask.
pub(crate) fn settings_version() -> (&'static str, &'static str) {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    (SETTINGS_VERSION_KEY, VERSION.get_or_init(|| SETTINGS_VERSION.to_string()))
}
/// The player's own choices, which the one-time question never offers to remove: the
/// picture (resolution, DLSS, ray tracing, frame generation, preset, texture quality, the
/// video memory limit), the look (ambient light rows), controls and the stats panel. Every
/// other `NVRT_...` line in the file is an engine switch: set by hand from the list of
/// switches, saved by an older menu's advanced rows, or left by an older build. Those are
/// what the question offers to remove, so the build's own defaults (the ones tested) apply.
fn players_own(key: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "NVRT_MENU_",
        "NVRT_PANEL",
        "NVRT_MNK",
        "NVRT_MOUSE_",
        "NVRT_WHEEL_",
        "NVRT_MAP_DRAG_",
        "NVRT_PAD_",
    ];
    const NAMES: &[&str] = &[
        "NVRT_ADAPTER",
        "NVRT_ADVISOR",
        // (The opt-out of the per-start picks, `auto_switches`: the player's own choice.)
        "NVRT_AUTO_SWITCHES",
        UPDATE_CHECK,
        PRELOAD_JOBS,
        "NVRT_FPS_LINE",
        "NVRT_HUD_SIDE",
        "NVRT_FULLSCREEN",
        "NVRT_CONTROLS",
        "NVRT_NATIVE_MOUSE",
        "NVRT_VEHICLE_AUTO_CENTER",
        "NVRT_IME_ENGLISH",
        "NVRT_PROMPTS",
        "NVRT_GENERIC_PADS",
        "NVRT_DUALSENSE",
        "NVRT_DLSS_PRESET",
        "NVRT_MOVIE_GATE",
        "NVRT_SKIP_BINK",
        "NVRT_SKIP_START",
        "NVRT_MFG_UNLOCKER",
        "NVRT_FORCE_MFG_RTX40",
        "NVRT_TEXTURE_QUALITY",
        "NVRT_VRAM_BUDGET_MB",
        "NVRT_AMBIENT",
        "NVRT_AMBIENT_SPECULAR",
        "NVRT_AMBIENT_AIR",
        "NVRT_WATER_LIGHT",
        "NVRT_SHADOW_LIFT",
        "NVRT_PROBE_NEUTRAL",
        // (Saved by F1 rows too: the v2 question took them away, #80.)
        "NVRT_TEARING",
        "NVRT_SHARPEN",
        "NVRT_REFLEX",
        "NVRT_KEY_STICK_MENU",
        "NVRT_SHOW_CONSOLE",
        "NVRT_LOG",
        // (SCREEN EFFECTS rows of F1.)
        "NVRT_NO_VIGNETTE",
        "NVRT_NO_AIM_VIGNETTE",
        "NVRT_NO_SCREEN_GRADIENT",
        "NVRT_NO_SCREEN_OVERLAY",
        "NVRT_NO_LENS_FLARE",
        "NVRT_NO_DOF",
    ];
    PREFIXES.iter().any(|p| key.starts_with(p)) || NAMES.contains(&key)
}

/// What a settings file of `text` becomes for this build, and the lines taken
/// out: `None` when it is of this version already (or newer). Every other
/// line stays as it is, in its place; the version line goes last.
pub(crate) fn migrated(text: &str) -> Option<(String, Vec<String>)> {
    let key_of = |l: &str| l.split_once('=').map(|(k, _)| k.trim().to_owned());
    let version = text
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| k.trim() == SETTINGS_VERSION_KEY)
        .filter_map(|(_, v)| v.trim().parse::<u32>().ok())
        .next_back()
        .unwrap_or(0);
    if version >= SETTINGS_VERSION {
        return None;
    }
    let (mut kept, mut gone) = (String::new(), Vec::new());
    for line in text.lines() {
        match key_of(line) {
            Some(k) if k == SETTINGS_VERSION_KEY => {}
            Some(k) if k.starts_with("NVRT_") && !players_own(&k) => gone.push(line.trim().to_owned()),
            _ => {
                kept.push_str(line);
                kept.push_str("\r\n");
            }
        }
    }
    kept.push_str(&format!("{SETTINGS_VERSION_KEY}={SETTINGS_VERSION}\r\n"));
    Some((kept, gone))
}

/// `text` as the whole of `file` (the settings file), written beside it and then put in its
/// place, a link followed as the F1 menu does: `std::fs::write` empties the file first, and a
/// full disk left it empty, every F1 choice gone.
fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    let target = if std::fs::symlink_metadata(file).is_ok_and(|e| e.is_symlink()) {
        std::fs::canonicalize(file)?
    } else {
        file.to_owned()
    };
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(text.as_bytes())?;
    pending.as_file().sync_all()?;
    pending.persist(&target).map(|_| ()).map_err(|e| e.error)
}

/// Brings the settings file up to this build's version, once: the switches of
/// file that are not the player's own choices ([`players_own`]) are taken out, if the
/// player says yes ([`ask_reset`]), so the build's defaults apply, the file as it was kept beside it
/// (`Nova-settings.txt.before-v1`). What to tell the player. A file that
/// cannot be read or written is left alone.
fn migrate_settings(file: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    let Some((new, gone)) = migrated(&text) else { return Vec::new() };
    // The player decides: asked once, with the lines named. "No" keeps every
    // line and only notes the version, so the question does not come again.
    if !gone.is_empty() && !ask_reset(&gone) {
        let mut same = text.clone();
        if !same.is_empty() && !same.ends_with('\n') {
            same.push_str("\r\n");
        }
        same.push_str(&format!("{SETTINGS_VERSION_KEY}={SETTINGS_VERSION}\r\n"));
        let _ = write_whole(file, &same);
        return vec!["Settings kept as they are (the recommended defaults of this version were declined).".to_owned()];
    }
    if !gone.is_empty() {
        let backup = file.with_file_name(format!("Nova-settings.txt.before-v{SETTINGS_VERSION}"));
        if !backup.exists() && std::fs::write(&backup, &text).is_err() {
            return Vec::new();
        }
    }
    if write_whole(file, &new).is_err() {
        return Vec::new();
    }
    if gone.is_empty() {
        return Vec::new();
    }
    let mut said = vec![format!(
        "Settings updated for this version: {} engine switch line(s) were removed so the tested defaults apply (your file as it was: Nova-settings.txt.before-v{SETTINGS_VERSION}):",
        gone.len()
    )];
    said.extend(gone.iter().map(|l| format!("  {l}")));
    said
}

/// Asks the player whether the lines of `gone` may be taken out of the
/// settings file for this version's recommended defaults: a Yes/No box (a
/// start by double click or from a launcher has no console to answer in).
/// No box could be shown: no.
fn ask_reset(gone: &[String]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_YESNO, MessageBoxW};
        let mut text = tr("play.settings.reset_intro").to_owned();
        for line in gone.iter().take(24) {
            text.push_str("    ");
            text.push_str(line);
            text.push('\n');
        }
        if gone.len() > 24 {
            text.push_str(&tr_format("play.settings.reset_overflow", &[&(gone.len() - 24)]));
        }
        text.push_str(tr("play.settings.reset_prompt"));
        let wide = |t: &str| t.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (text, caption) = (wide(&text), wide(tr("play.settings.reset_title")));
        // SAFETY: both strings are NUL-terminated and live through the call; no owner window.
        let answer = unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
        answer == IDYES
    }
    #[cfg(not(windows))]
    {
        let _ = gone;
        false
    }
}

/// The lines `NAME=value` of the menu's file.
fn parse_menu(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        // Quote marks around a value, or one left at its end, are not part of it: lines copied
        // from a chat came as `NVRT_X="1"`, and `NVRT_HEAP_TWIN=0'` turned the switch to
        // an unknown value with nothing said (linze07, 2026-12-03).
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches(['"', '\'', '`']).trim().to_owned()))
        .filter(|(k, _)| {
            k.starts_with("NVRT_") && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

/// The settings of a start and whether it is the Series S profile: the
/// options, what the menu saved over them (`menu`), `--set` over both.
/// `streamline`: the folder with NVIDIA's files, if there is one.
fn settings(o: &Play, menu: &[(String, String)], streamline: Option<&Path>) -> (BTreeMap<String, String>, bool) {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    // F1's ULTRA PERFORMANCE: the cheapest of everything, whatever the other rows say.
    let preset = saved(PRESET).filter(|p| PRESETS.contains(p));
    let ultra = preset.map_or(saved(ULTRA) == Some("1"), |p| p == "ultra");
    let series_s = ultra || saved("NVRT_MENU_CONSOLE").map_or(o.series_s, |c| c == "series-s");
    let res = saved("NVRT_MENU_RES").filter(|r| RESOLUTIONS.contains(r)).unwrap_or(&o.res);
    let saved_dlss = saved("NVRT_MENU_DLSS").filter(|d| DLSS_MODES.contains(d));
    let mut dlss = saved_dlss.unwrap_or(&o.dlss);
    // Series S picture: the scene's size, which with DLSS on is its mode (the menu keeps the
    // two matched); not saved yet, it is the DLSS mode's. DLAA has none (`S_SIZES`): 720.
    let s_res = (if ultra { Some("540") } else { saved("NVRT_MENU_S_RES") })
        .and_then(|r| S_SIZES.iter().find(|(h, _)| *h == r))
        .or_else(|| S_SIZES.iter().find(|(_, m)| *m == dlss))
        .map_or("720", |(h, _)| *h);
    // Series S picture above 1920x1080 (needs DLSS, like the sizes above).
    let s_out = saved("NVRT_MENU_S_OUT").filter(|o| series_s && s_output_switches(Some(o)).is_some());
    if ultra {
        // DLSS's upscaling makes 960x540 the scene; without NVIDIA's files the start falls
        // back to the game's own 1280x720 (the other sizes need DLSS). Not 640x360: there the
        // player's arms turn black and back every few frames (2026-11-30, RTX 5070).
        dlss = "performance";
    }
    if series_s
        && dlss != "off"
        && let Some((_, mode)) = S_SIZES.iter().find(|(h, _)| *h == s_res)
    {
        dlss = *mode;
    }
    // 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    let (mut framegen, mut times) = (o.framegen.is_some(), o.framegen.unwrap_or(2));
    let saved_framegen = saved("NVRT_MENU_FRAMEGEN");
    if let Some(saved) = saved_framegen {
        let n = saved.parse::<u32>().ok().filter(|n| (1..=6).contains(n));
        framegen = n.is_some();
        if let Some(n) = n.filter(|n| *n >= 2) {
            times = n;
        }
    }
    let fg_type = saved("NVRT_MENU_FG_TYPE").filter(|t| FG_TYPES.contains(t)).unwrap_or(&o.fg_type);
    let pc_fsr = fg_type == "fsr4";
    let fps = saved("NVRT_MENU_FPS")
        .and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f))
        .unwrap_or(o.fps);
    let reflex = match saved("NVRT_REFLEX") {
        Some("" | "off") => "off",
        Some("on") => "on",
        Some("boost") => "boost",
        _ => o.reflex.as_str(),
    };

    let mut s: BTreeMap<String, String> = SETTINGS.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    if !series_s {
        match res {
            "1440" => set("NVRT_NATIVE_1440P", "1"),
            "1080to1440" => set("NVRT_RENDER_1080P", "1"),
            _ => {}
        }
    }
    let (mut dlss_on, mut framegen_x) = (false, None);
    if pc_fsr {
        set("NVRT_PC_FSR", "1");
        set("NVRT_DLSS_MODE", if dlss == "off" { "quality" } else { dlss });
        for (k, v) in s_output_switches(s_out).unwrap_or_default() {
            set(k, v);
        }
    }
    if !pc_fsr && dlss != "off"
        && let Some(dir) = streamline
    {
        dlss_on = true;
        set("NVRT_DLSS", "1");
        set("NVRT_DLSS_MODE", dlss);
        set("NVRT_STREAMLINE_DIR", &dir.to_string_lossy());
        for (k, v) in s_output_switches(s_out).unwrap_or_default() {
            set(k, v);
        }
        // DLAA at the Series X's 4K output, for which the title's render-target heap and
        // scene pool are too small (`heap_budget`: it stops a few seconds in). Made as big as
        // ran on an RTX 5090 (8,000 MB and 1,600 MB). The scene stays the title's 2560x1440:
        // a 3840x2160 one (NVRT_NATIVE_SIZE) stops the title at once on Series X
        // (0x80000003 at +0x56a2afd, RTX 5070, 2026-12-02).
        if !series_s && res == "4k" && dlss == "dlaa" {
            set("NVRT_RT_HEAP_MB", "8000");
            set("NVRT_SCENE_POOL_MB", "1600");
        }
        if framegen {
            framegen_x = Some(times);
        } else if o.framegen_ready && !o.no_framegen_ready {
            framegen_x = Some(0); // ready, off
        }
        if let Some(x) = framegen_x {
            set("NVRT_FRAMEGEN", "1");
            set("NVRT_FRAMEGEN_X", &x.to_string());
            // Frame generation takes 1.5 to 2 GB of the card's memory, which the layer
            // otherwise fills with textures: on from the start it is left a fifth of the
            // budget; ready but off, a little less is held back.
            set("NVRT_TEXTURE_ROOM_PERCENT", if framegen { "80" } else { "86" });
            set("NVRT_FRAMEGEN_ROOM_RESERVE", "1");
            // On from the start: the textures placed while the world loads stop earlier
            // still, for what comes onto the card after them (`pool::park_card_target`).
            // Once that has come it is in the card's use the park weighs, and is not taken
            // off again (`NVRT_TEX_PARK_LESS_SETTLE`): without it 8 GB cards with frame
            // generation 2x stopped placing textures at 3.0 GB of a 6.7 GB budget, the card
            // at 4.5 GB, and the PC's shared memory grew to 13 GB (four reports, 12-03).
            if framegen {
                set("NVRT_TEX_PARK_LESS_MB", "2300");
                set("NVRT_TEX_PARK_LESS_SETTLE", "1");
            }
        }
    }
    // AMD FSR 3 frame generation, made ready as DLSS frame generation is: auto, the layer uses
    // it only where DLSS frame generation does not run; fsr, DLSS frame generation is not asked.
    // The layer checks the files and the card and says at the start what runs and why not.
    // Only with DLSS upscaling on (not DLAA, which runs at native resolution): it never runs
    // without DLSS's upscaling, and made ready without it (the
    // title's FidelityFX then left with AMD's files) the title stopped during the boot screens
    // (0x80000003 at +0x2219650, or exit code 3; #331, #459: --no-framegen-ready avoided it).
    let wants_fg = framegen || o.framegen_ready && !o.no_framegen_ready;
    if (pc_fsr || dlss_on && dlss != "dlaa" && fg_type != "dlss") && wants_fg {
        set("NVRT_FSR_FRAMEGEN", if pc_fsr { "4" } else { "1" });
        if matches!(fg_type, "fsr" | "fsr4") {
            s.remove("NVRT_FRAMEGEN");
        }
        let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
        let x = *framegen_x.get_or_insert(if framegen { times } else { 0 });
        set("NVRT_FRAMEGEN_X", &x.to_string());
        if !s.contains_key("NVRT_TEXTURE_ROOM_PERCENT") {
            s.insert("NVRT_TEXTURE_ROOM_PERCENT".to_owned(), if framegen { "80" } else { "86" }.to_owned());
            s.insert("NVRT_FRAMEGEN_ROOM_RESERVE".to_owned(), "1".to_owned());
        }
    }
    if reflex != "off"
        && let Some(dir) = streamline
    {
        s.insert("NVRT_REFLEX".to_owned(), reflex.to_owned());
        s.entry("NVRT_STREAMLINE_DIR".to_owned()).or_insert_with(|| dir.to_string_lossy().into_owned());
    }
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("NVRT_FRAME_INTERVAL_US", &(1_000_000.0 / f64::from(fps)).round().to_string());
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("NVRT_MENU_") && k != "NVRT_REFLEX") {
        // The old plain factor remains a fallback for files with no F1 choice.
        if k == "NVRT_FRAMEGEN_X" && saved_framegen.is_some() {
            continue;
        }
        if k == "NVRT_TEXTURE_ROOM_PERCENT" {
            s.remove("NVRT_FRAMEGEN_ROOM_RESERVE");
        }
        if k == PRELOAD_JOBS && v.is_empty() {
            s.insert(k.clone(), "0".to_owned());
        } else if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    // One row for both kinds of ray tracing; `--set` below still sets either.
    if let Some(rt) = saved(RT).filter(|r| ["off", "software", "hardware"].contains(r)) {
        s.remove("NVRT_BVH_BUILDER");
        s.remove("NVRT_HW_RT");
        match rt {
            "software" => drop(s.insert("NVRT_BVH_BUILDER".to_owned(), "1".to_owned())),
            "hardware" => drop(s.insert("NVRT_HW_RT".to_owned(), "1".to_owned())),
            _ => {}
        }
    }
    // (`--set NVRT_X=1`, the name from before the rename, sets `NVRT_X`: scripts keep working.)
    let more: Vec<String> = o.more.clone();
    for (k, v) in more.iter().filter_map(|m| m.split_once('=')) {
        if k.trim() == "NVRT_TEXTURE_ROOM_PERCENT" {
            s.remove("NVRT_FRAMEGEN_ROOM_RESERVE");
        }
        s.insert(k.trim().to_owned(), v.trim().to_owned());
    }
    if s.get("NVRT_REFLEX").is_some_and(|v| matches!(v.as_str(), "" | "off")) {
        s.remove("NVRT_REFLEX");
    }
    if ultra {
        // Over the rows and `--set`: every pass that costs and can go, goes.
        for k in ULTRA_OFF {
            s.remove(*k);
        }
        s.insert("NVRT_LEAVE_OUT".to_owned(), ULTRA_LEAVE_OUT.to_owned());
        // The memory it keeps under: 6 GB of the card, 12 GB of the PC.
        // (A limit the player saved stays theirs: on a card of 32 GB ULTRA's 6 GB read as
        // "VIDEO MEMORY FULL 6.0 OF 6.0" with nothing to change it, #10.)
        for (k, v) in ULTRA_MEMORY {
            // F1 writes AUTO as an empty value, distinct from an unsaved row.
            if *k == "NVRT_VRAM_BUDGET_MB" && saved(k) == Some("") {
                continue;
            }
            s.entry((*k).to_owned()).or_insert_with(|| (*v).to_owned());
        }
    }
    // DLSS frame generation presents from the line of submissions: a settings file that
    // blanks NVRT_THIN (an empty line unsets it) left it off with only a WARN to say why
    // (a player's file of 2026-12-03 had NVRT_THIN= from old test advice). Asked, it wins.
    let line = |k: &str| s.get(k).is_some_and(|v| v == "1");
    if line("NVRT_FRAMEGEN") && !line("NVRT_THIN") && !line("NVRT_ASYNC_SUBMIT") {
        s.insert("NVRT_THIN".to_owned(), "1".to_owned());
    }
    // For the menu: what it shows as the current choices.
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set(ULTRA, if ultra { "1" } else { "0" });
    set(PRESET, if ultra { "ultra" } else { preset.unwrap_or("custom") });
    let rt = if s.get("NVRT_HW_RT").is_some_and(|v| v == "1") {
        "hardware"
    } else if s.get("NVRT_BVH_BUILDER").is_some_and(|v| v == "1") {
        "software"
    } else {
        "off"
    };
    s.insert(RT.to_owned(), rt.to_owned());
    // The default exact programs follow ray tracing; any other value set by hand stays.
    if rt != "off" && s.get("NVRT_EXACT64").is_some_and(|v| v == EXACT64_NO_RT) {
        s.insert("NVRT_EXACT64".to_owned(), EXACT64_RT.to_owned());
    }
    // ASPECT RATIO is a Series X row: a value saved there is not used on Series S.
    if series_s {
        s.remove("NVRT_ASPECT");
    }
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("NVRT_MENU_CONSOLE", if series_s { "series-s" } else { "series-x" });
    set("NVRT_MENU_RES", res);
    set("NVRT_MENU_S_RES", if dlss_on || pc_fsr { s_res } else { "720" });
    set("NVRT_MENU_S_OUT", s_out.filter(|_| dlss_on || pc_fsr).unwrap_or(""));
    // A failed SDK download disables the runtime for this start. F1 still edits the saved mode.
    set("NVRT_MENU_DLSS", if dlss_on || pc_fsr { dlss } else { saved_dlss.unwrap_or("off") });
    let menu_framegen = if pc_fsr && framegen { times } else { framegen_x.unwrap_or(0) };
    set("NVRT_MENU_FRAMEGEN", &menu_framegen.to_string());
    set("NVRT_MENU_FG_TYPE", fg_type);
    set("NVRT_MENU_FPS", &fps.to_string());
    if !dlss_on && !pc_fsr {
        let mut off = Vec::new();
        if fg_type != "dlss" && (framegen || o.framegen_ready && !o.no_framegen_ready) {
            off.push("FRAME GEN OFF: DLSS IS OFF (FSR 3 NEEDS DLSS'S UPSCALING)");
        }
        if series_s && s_res != "720" {
            off.push("SERIES S PICTURE SET BACK TO 1280X720: OTHER SIZES NEED DLSS");
        }
        if series_s && s_out.is_some() {
            off.push("SERIES S PICTURE SIZE SET BACK TO 1920X1080: LARGER NEEDS DLSS");
        }
        if !off.is_empty() {
            set(NO_DLSS_NOTE, &off.join("\n"));
        }
    }
    (s, series_s)
}

/// F1's Series S PICTURE SIZE (`NVRT_MENU_S_OUT`): the switches of a larger
/// output, `None` for the game's 1920x1080. The 3840x2160 one also makes the
/// game's render-target heap and scene pool the Series X's sizes (run.rs
/// does that by itself; a `--set` of either still wins).
fn s_output_switches(saved: Option<&str>) -> Option<&'static [(&'static str, &'static str)]> {
    match saved? {
        "1440" => Some(&[("NVRT_NATIVE_1440P", "1")]),
        "4k" => Some(&[("NVRT_NATIVE_1440P", "1"), ("NVRT_NATIVE_SIZE", "3840x2160")]),
        _ => None,
    }
}

/// `year-month-day-hour-minute-second` (UTC) of `seconds` since 1970.
pub(crate) fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // (Howard Hinnant's civil-from-days.)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// A new log file's name under `logs`, the ten newest of ours kept. The
/// process id is part of it: two starts in one second (a test beside a
/// player's own start, 2026-11-26) had the same name, and one of them was
/// left without a log.
fn log_file(logs: &Path) -> Result<PathBuf> {
    named_log(logs, LOG_PREFIX, OLD_LOG_PREFIXES)
}

/// A new log under `logs` named `<prefix><date>-<time>-<process>.log`, the ten
/// newest of these (and of the `older` names) kept. They are ordered by the
/// date in the name, not by the whole name: an older prefix can sort after the
/// new one (`Nova-nvidia-play-` after `nova-play-`).
fn named_log(logs: &Path, prefix: &str, older: &[&str]) -> Result<PathBuf> {
    std::fs::create_dir_all(logs).with_context(|| format!("creating {}", logs.display()))?;
    let mut old: Vec<(String, PathBuf)> = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = std::iter::once(prefix).chain(older.iter().copied()).find_map(|p| name.strip_prefix(p))?;
            Some((rest.to_owned(), e.path()))
        })
        .collect();
    old.sort();
    for (_, gone) in old.iter().rev().skip(9) {
        let _ = std::fs::remove_file(gone);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(logs.join(format!("{prefix}{}-{}.log", stamp(now), std::process::id())))
}

/// The log of a direct `nova run --execute` when nothing names one
/// (`NVRT_LOG_FILE` unset): `nova-run-<date>-<time>-<process>.log` beside
/// the play logs, so every start of the game leaves a log. `None` when the
/// folder cannot be made (the run goes on, logging to its window only).
pub(crate) fn run_log() -> Option<PathBuf> {
    named_log(&home().ok()?.join("logs"), RUN_LOG_PREFIX, &[]).ok()
}

/// The start of the log names of direct runs ([`run_log`]).
const RUN_LOG_PREFIX: &str = "nova-run-";

/// The start of the built-in launcher's log names (scripts\build-nova.ps1's
/// are `nova-nvidia-<date>-<time>-<pid>.log`, kept apart from these).
const LOG_PREFIX: &str = "nova-play-";

/// Names [`LOG_PREFIX`] had before, whose logs are pruned with the new ones:
/// `play-` until 2026-11-27, then `Nova-nvidia-play-` and `Nova-play-`.
const OLD_LOG_PREFIXES: &[&str] = &["Nova-play-", "Nova-nvidia-play-", "play-"];

/// Preparation can fail before the tracing subscriber has a log file.
/// Keep that error where a player can find it after the console closes.
pub(crate) fn record_startup_error(error: &anyhow::Error) {
    let write = || -> Result<PathBuf> {
        let log = log_file(&home()?.join("logs"))?;
        let version = nvrt_hle::start_notice::BUILD;
        std::fs::write(&log, format!("# version={version}\nError preparing to play: {error:#}\n"))
            .with_context(|| format!("writing {}", log.display()))?;
        Ok(log)
    };
    match write() {
        Ok(log) => eprintln!("Log: {}", log.display()),
        Err(log_error) => eprintln!("Could not save the play log: {log_error:#}"),
    }
}

/// Windows PowerShell running a fetcher `script` into `to`. Without the
/// caller's `PSModulePath`: started from PowerShell 7, it names 7's modules
/// first, Windows PowerShell then loads 7's Microsoft.PowerShell.Utility,
/// which it cannot use, and `Get-FileHash` is missing. Windows PowerShell
/// rebuilds its own path when the variable is not set.
fn run_fetcher(script: &Path, to: &Path) -> std::io::Result<std::process::ExitStatus> {
    std::process::Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-To")
        .arg(to)
        .status()
}

/// Runs the fetcher: NVIDIA's files from NVIDIA's GitHub into `to`.
fn fetch(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-nvidia-sdks.ps1");
    std::fs::write(&script, FETCH).with_context(|| format!("writing {}", script.display()))?;
    let status = run_fetcher(&script, to).context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && fetched_streamline(&to.join("Streamline").join("bin").join("x64")),
        "NVIDIA's files did not arrive (see above); the title runs without DLSS and frame generation"
    );
    Ok(())
}

/// Where new builds are posted: the exe is not attached to releases (the
/// repository host's download quota), only announced there.
const DOWNLOAD_AT: &str = "https://github.com/ImperialSpy/Nova/releases";
/// The newest release's tag, from the repository host's public API (no file is downloaded).
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/ImperialSpy/Nova/releases/latest";

/// The release tag a build name stands on: `v2026.12.02.01-3` (three commits
/// after the tag) is `v2026.12.02.01`; a name that is no release tag (a
/// commit, a test build) has none, and is never told to update.
fn release_of(build: &str) -> Option<&str> {
    let (tag, since) = build.split_once('-').unwrap_or((build, "0"));
    if since.is_empty() || !since.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = tag.strip_prefix('v')?;
    let parts: Vec<&str> = digits.split('.').collect();
    (parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))).then_some(tag)
}

/// Whether `latest` (a release tag) is newer than the release `build` stands on.
/// Tags are `vYYYY.MM.DD.NN` with fixed widths, so they compare as text.
fn newer_release<'a>(build: &str, latest: &'a str) -> Option<&'a str> {
    let ours = release_of(build)?;
    let theirs = release_of(latest)?;
    (theirs.len() == ours.len() && theirs > ours).then_some(theirs)
}

/// The `tag_name` of the API's release JSON.
fn tag_name(json: &str) -> Option<&str> {
    let at = json.find("\"tag_name\"")? + "\"tag_name\"".len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

/// Whether `NVRT_UPDATE_CHECK=0` turns the update check off: `--set` first, then the settings
/// file (Nova-settings.txt), then the environment. The check runs in `play` itself, which
/// gets the settings file's switches only when it starts the title, so the environment alone
/// missed a `NVRT_UPDATE_CHECK=0` written there.
fn update_check_off(menu: &[(String, String)], more: &[String], environment: Option<&str>) -> bool {
    let set = more
        .iter()
        .cloned()
        .filter_map(|m| {
            let (k, v) = m.split_once('=')?;
            (k.trim() == UPDATE_CHECK).then(|| v.trim().to_owned())
        })
        .next_back();
    let saved = menu.iter().rev().find(|(k, _)| k == UPDATE_CHECK).map(|(_, v)| v.trim()).filter(|v| !v.is_empty());
    set.as_deref().or(saved).or(environment).is_some_and(|v| v.trim() == "0")
}

/// Looks up the newest release in the background while the game starts, and when it is
/// newer than this build says so in the console and at the top of the picture (the start
/// notice is put together at the first frame, long after the answer comes). One small
/// request for the release's name, with Windows' own curl.exe and a 5 s limit; nothing is
/// downloaded or sent but the request. `NVRT_UPDATE_CHECK=0` turns it off.
fn check_for_update(off: bool) {
    if off || release_of(nvrt_hle::start_notice::BUILD).is_none() {
        return;
    }
    std::thread::spawn(|| {
        let mut curl = std::process::Command::new("curl.exe");
        curl.args(["-s", "-f", "--max-time", "5", "-H", "Accept: application/json", LATEST_RELEASE_API]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            curl.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let Ok(out) = curl.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output() else { return };
        let json = String::from_utf8_lossy(&out.stdout);
        let Some(newer) = tag_name(&json).and_then(|latest| newer_release(nvrt_hle::start_notice::BUILD, latest)) else { return };
        println!("A newer Nova is out: {newer} (this is {}). Get it from {DOWNLOAD_AT}", nvrt_hle::start_notice::BUILD);
        let line = format!("NEW VERSION {newer} IS OUT: {}", DOWNLOAD_AT.trim_start_matches("https://").to_ascii_uppercase());
        nvrt_hle::start_notice::add(&[&line]);
    });
}

/// `Nova get-dlss`.
pub(crate) fn get_dlss() -> Result<()> {
    let to = nvidia_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch(&to)
}

/// Asks once, at a start without NVIDIA's files, whether to fetch them.
/// `picked`: DLSS was turned on in the F1 menu, which says they are fetched at
/// the next start: they are, without asking, also after an earlier "no"
/// (players who said no and later picked DLSS in F1 saw it turn off again at
/// every start, #514).
fn offer_dlss(picked: bool) {
    let Ok(to) = nvidia_home() else { return };
    if picked {
        println!("{}", tr("play.dlss.auto_download"));
        println!("{}", tr("play.dlss.source"));
        let _ = std::fs::remove_file(to.join("declined"));
        if let Err(e) = fetch(&to) {
            println!("{e:#}");
        }
        return;
    }
    let declined = to.join("declined");
    if declined.exists() || !can_ask() {
        println!("{}", tr("play.dlss.missing"));
        return;
    }
    println!("{}", tr("play.dlss.offer"));
    println!("{}", tr("play.dlss.licence"));
    print!("{}", tr("play.download_multiple"));
    let _ = std::io::stdout().flush();
    let answer = answer(None).unwrap_or_default();
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `Nova get-dlss` fetches them\r\n");
        println!("{}", tr("play.dlss.skipped"));
    } else if let Err(e) = fetch(&to) {
        println!("{e:#}");
    }
}

/// Runs the AMD fetcher: AMD's FSR 3 frame generation and FSR 4 upscaler files from AMD's GitHub into `to`.
fn fetch_fsr(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-amd-fsr.ps1");
    std::fs::write(&script, FETCH_FSR).with_context(|| format!("writing {}", script.display()))?;
    let status = run_fetcher(&script, to).context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && has_fsr(to) && has_pc_fsr(to),
        "AMD's files did not arrive (see above); the title runs without PC FSR upscaling and frame generation"
    );
    Ok(())
}

/// `nova get-fsr`.
pub(crate) fn get_fsr() -> Result<()> {
    let to = amd_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch_fsr(&to)
}

/// Asks once, at a start that would use FSR 3 without AMD's files, whether to fetch them.
fn offer_fsr(card: &str) {
    let Ok(to) = amd_home() else { return };
    let declined = to.join("declined");
    if declined.exists() || !can_ask() {
        println!("{}", tr("play.fsr.missing"));
        return;
    }
    if card.is_empty() {
        println!("{}", tr("play.fsr.offer"));
    } else {
        println!("{}", tr_format("play.fsr.instead_of_dlss", &[&card]));
        println!("{}", tr("play.fsr.offer_supported"));
    }
    println!("{}", tr("play.fsr.licence"));
    println!("{}", tr("play.fsr.download_size"));
    print!("{}", tr("play.download_multiple"));
    let _ = std::io::stdout().flush();
    let answer = answer(None).unwrap_or_default();
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `Nova get-fsr` fetches them\r\n");
        println!("{}", tr("play.fsr.skipped"));
    } else if let Err(e) = fetch_fsr(&to) {
        println!("{e:#}");
    }
}

/// `scripts\get-mfg-unlocker.ps1`, run by Windows PowerShell.
const FETCH_MFG: &str = include_str!("../../../scripts/get-mfg-unlocker.ps1");

/// The mod's DLL, under its own name: loaded by this program (main.rs, [`load_mfg`]), not by
/// Windows in place of one of its own, so nothing is renamed or put beside the game.
const MFG_DLL: &str = "MFGUnlocker.dll";

/// Where `nova get-mfg` puts MFG Unlocker.
fn mfg_home() -> Result<PathBuf> {
    Ok(home()?.join("mfg-unlocker"))
}

/// A GeForce RTX of the 20 or 30 series ("NVIDIA GeForce RTX 3080", "... RTX 2060 SUPER"): DLSS
/// runs, DLSS Frame Generation only with MFG Unlocker. (Its model number is read as the layer
/// reads it, past a mark in the name.) Not the workstation cards: an "RTX 2000 Ada Generation"
/// runs DLSS Frame Generation itself (#312).
fn older_rtx(name: &str) -> bool {
    nvrt_hle::streamline::rtx_generation(name).is_some_and(|(series, workstation)| !workstation && matches!(series, 20 | 30))
}

/// What [`prepare`] sets on an AMD card whose player set neither the relay nor placed constants,
/// by `NVRT_AMD_LOSS_GUARD` (`relay0` when unset: the relay at stage 0; `split`: placed
/// constants off where the card has GPU upload heaps, else the relay at stage 0; `off`: nothing).
/// `upload_heaps` is asked only for `split`.
fn amd_loss_guard(guard: Option<&str>, upload_heaps: impl FnOnce() -> bool) -> Vec<(&'static str, &'static str)> {
    match guard.map(str::trim) {
        Some("off" | "0") => Vec::new(),
        Some("split") if upload_heaps() => vec![("NVRT_PLACED_CONSTANTS", "0")],
        _ => vec![("NVRT_RELAY", "0")],
    }
}

/// Whether the game's card has GPU upload heaps, asked by a process of our own (`Nova
/// hardware-rt`, as [`card_has_hardware_rt`]). `false` when it cannot tell.
#[cfg(windows)]
fn card_has_upload_heaps() -> bool {
    let Ok(program) = std::env::current_exe() else { return false };
    std::process::Command::new(program)
        .arg("hardware-rt")
        .env_remove("NVRT_LOG_FILE")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim() == "gpu upload heaps"))
}

#[cfg(not(windows))]
fn card_has_upload_heaps() -> bool {
    false
}

/// Whether the player set `key` themselves: a line of the settings file (F1 writes there), a
/// `--set`, or the environment; not a default of nova.exe's.
fn player_set(menu: &[(String, String)], o: &Play, key: &str) -> bool {
    menu.iter().any(|(k, _)| k == key)
        || o.more.iter().any(|m| m.split_once('=').is_some_and(|(k, _)| k.trim() == key))
        || std::env::var_os(key).is_some()
}

/// The breakable glass's alpha prepass pixel shader, left out on AMD cards (see `prepare`).
const AMD_GLASS_PREPASS: &str = "cad3ecfdcdcf2a7d";

/// `list` (a NVRT_LEAVE_OUT value, hashes split by commas) with `hash` added once.
fn with_left_out(list: &str, hash: &str) -> String {
    if list.split(',').any(|h| h.trim().eq_ignore_ascii_case(hash)) {
        list.to_owned()
    } else if list.trim().is_empty() {
        hash.to_owned()
    } else {
        format!("{},{hash}", list.trim_end_matches(','))
    }
}

/// An AMD Radeon card, by its adapter name ("AMD Radeon RX 9070 XT", "Radeon RX 6600 XT").
fn amd_card(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("radeon") || n.starts_with("amd ")
}

/// An AMD RDNA 2 / 3 / 3.5 (e.g. Radeon 8060S, 890M) / 4 card that can use
/// AMD's PC FidelityFX FSR 4 upscaler (with FSR 3.1 fallback where FSR 4 is absent).
/// Whether a frame generation type (F1's, or `--fg-type`) is FSR 4 on an AMD card FSR 4 runs
/// on: AUTO, and FSR 3, which needs DLSS (see `prepare`).
fn amd_takes_fsr4(fg_type: &str) -> bool {
    matches!(fg_type, "auto" | "fsr")
}

fn amd_fsr4_card(name: &str) -> bool {
    if !amd_card(name) {
        return false;
    }
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { ' ' }).collect();
    let words: Vec<&str> = clean.split_whitespace().collect();
    for pair in words.windows(2) {
        if pair[0] == "RX" && pair[1].len() == 4 && pair[1].bytes().all(|b| b.is_ascii_digit())
            && matches!(pair[1].as_bytes()[0], b'6' | b'7' | b'9')
        {
            return true;
        }
    }
    words.iter().any(|w| {
        let b = w.as_bytes();
        (b.len() == 5 && b[0] == b'8' && b[1] == b'0' && b[2].is_ascii_digit() && b[3].is_ascii_digit() && b[4] == b'S')
            || (b.len() == 4 && b[0] == b'8' && b[1].is_ascii_digit() && b[2].is_ascii_digit() && b[3] == b'M')
    })
}

/// Runs the fetcher: MFG Unlocker from its author's GitHub release into `to`.
fn fetch_mfg(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-mfg-unlocker.ps1");
    std::fs::write(&script, FETCH_MFG).with_context(|| format!("writing {}", script.display()))?;
    let status = run_fetcher(&script, to).context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && to.join(MFG_DLL).is_file(),
        "MFG Unlocker did not arrive (see above); the game runs without it"
    );
    Ok(())
}

/// `nova get-mfg`: fetches it (F1's MFG UNLOCKER turns it on).
pub(crate) fn get_mfg() -> Result<()> {
    let to = mfg_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch_mfg(&to)?;
    println!("Turn it on in the game: F1, MFG UNLOCKER, ON (or `nova play --set NVRT_MFG_UNLOCKER=1`).");
    Ok(())
}

/// Asks once, on an RTX 20 or 30 card, whether to turn MFG Unlocker on. No is the default: it is
/// someone else's mod, NVIDIA does not support what it does, and it was not tested here.
/// `true`: turned on (saved in `menu_file`, as the F1 menu would).
fn offer_mfg(card: &str, menu_file: &Path) -> bool {
    let Ok(to) = mfg_home() else { return false };
    let declined = to.join("declined");
    if declined.exists() || !can_ask() {
        return false;
    }
    println!("This card ({card}) runs DLSS, but NVIDIA's DLSS frame generation only on RTX 40 and later.");
    println!("MFG Unlocker, someone else's mod (github.com/dashdogy/MFG-Unlocker, MIT licence, about 5 MB),");
    println!("unlocks it on RTX 20 and 30 cards. NVIDIA does not support that, and it was not tested with");
    println!("this game. On, it is downloaded now and loaded by nova.exe at every start with DLSS frame");
    println!("generation on or ready; F1, MFG UNLOCKER turns it off again. Off, the game uses AMD's FSR 3");
    println!("frame generation (2x) on this card.");
    print!("{}", tr("play.mfg.enable_prompt"));
    let _ = std::io::stdout().flush();
    let answer = answer(None).unwrap_or_default();
    let _ = std::fs::create_dir_all(&to);
    if !answer.trim().to_ascii_lowercase().starts_with('y') {
        let _ = std::fs::write(&declined, "asked once; F1, MFG UNLOCKER turns it on\r\n");
        println!("{}", tr("play.mfg.skipped"));
        return false;
    }
    let mut text = std::fs::read_to_string(menu_file).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str("\r\n");
    }
    text.push_str("NVRT_MFG_UNLOCKER=1\r\n");
    if let Err(e) = write_whole(menu_file, &text) {
        println!("Could not save the choice ({e}); on for this start only.");
    }
    true
}

/// What FORCE 3X ON RTX 40 turns on in the start's settings: MFG Unlocker, and 3x frame
/// generation where it is on at 2x (off stays off; 4x to 6x stay).
fn force_mfg(s: &mut std::collections::BTreeMap<String, String>) {
    s.insert("NVRT_MFG_UNLOCKER".to_owned(), "1".to_owned());
    if s.get("NVRT_FRAMEGEN_X").is_some_and(|x| x == "2") {
        s.insert("NVRT_FRAMEGEN_X".to_owned(), "3".to_owned());
        s.insert("NVRT_MENU_FRAMEGEN".to_owned(), "3".to_owned());
    }
}

/// With MFG Unlocker on: the DLL, fetched first where it is missing (no question: turning it on
/// was the choice). `None`: not there (the reason said).
fn mfg_dll() -> Option<PathBuf> {
    let to = mfg_home().ok()?;
    let dll = to.join(MFG_DLL);
    if !dll.is_file() {
        println!("MFG UNLOCKER is on and not on this PC yet: downloading it.");
        if let Err(e) = fetch_mfg(&to) {
            println!("{e:#}");
            return None;
        }
    }
    Some(dll)
}

/// Whether a start with these settings loads MFG Unlocker: on (F1, MFG UNLOCKER), with DLSS frame
/// generation on or made ready (`NVRT_FRAMEGEN=1`), the one thing it unlocks. Without that
/// (off, AMD's FSR 3 picked, or no DLSS) it would only be someone else's hooks in the game's
/// DirectX, for nothing: on an RTX 3060 with frame generation off, black and glitching textures
/// went away once it was off (#955).
fn mfg_loaded(s: &BTreeMap<String, String>) -> bool {
    let on = |k: &str| s.get(k).is_some_and(|v| v.trim() == "1");
    on("NVRT_MFG_UNLOCKER") && on("NVRT_FRAMEGEN")
}

/// Loads MFG Unlocker's DLL into this process, before the layer makes its device or loads
/// Streamline: it wraps NVIDIA's frame generation from there, as it would loaded by Windows in
/// place of `winmm.dll`. It writes its own logs and settings (`RTXMFG-...`) beside the program;
/// Backspace opens its menu.
fn load_mfg_dll(dll: &Path) {
    match nvrt_hle::streamline::load_mfg("MFG Unlocker (F1, MFG UNLOCKER)", dll) {
        Ok(()) => println!("MFG Unlocker loaded ({}). Backspace opens its menu.", dll.display()),
        Err(code) => println!("MFG Unlocker did not load (Windows error {code}): running without it."),
    }
}

/// Loads MFG Unlocker (`NVRT_MFG_UNLOCKER_DLL`, set by [`prepare`] with the option on).
pub(crate) fn load_mfg() {
    let Some(dll) = std::env::var_os("NVRT_MFG_UNLOCKER_DLL").filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return;
    };
    load_mfg_dll(&dll);
}

/// The same for `Nova run` (what `scripts\build-Nova.ps1` and the Steam program that runs
/// it start): that launcher only puts the F1 menu's `NVRT_MFG_UNLOCKER=1` into the
/// environment and never named the DLL — that was `nova play`'s doing — so the mod was on in
/// the settings and never loaded in a game started from the script. Loaded under the condition
/// `nova play` uses (#955, #1089: with `NVRT_FRAMEGEN=1`, the one thing it unlocks), and
/// with that off it is left out and not fetched either; the reason is said in this window and in
/// the start's log.
pub(crate) fn load_mfg_from_menu() {
    let on = |k: &str| std::env::var(k).is_ok_and(|v| v.trim() == "1");
    if !on("NVRT_MFG_UNLOCKER") {
        return;
    }
    if !on("NVRT_FRAMEGEN") {
        println!("MFG Unlocker is on but not loaded: this start has no DLSS frame generation (off, or");
        println!("AMD's FSR 3 picked), the one thing it unlocks. A start with it on or ready loads it.");
        return;
    }
    if let Some(dll) = mfg_dll() {
        load_mfg_dll(&dll);
    }
}

/// Loads every mod DLL of `%LOCALAPPDATA%\Nova\mods`, by name, after MFG Unlocker's own
/// slot: mods that are not it, in their own place, each named in the log. A DLL that does not
/// load says so and costs the run nothing.
pub(crate) fn load_mods() {
    let Some(dir) = home().ok().map(|h| h.join("mods")) else {
        return;
    };
    let Ok(listed) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut dlls: Vec<PathBuf> = listed
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")))
        .collect();
    dlls.sort();
    for dll in dlls {
        let name = dll.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match nvrt_hle::streamline::load_mod(&format!("mod {name} (Nova\\mods)"), &dll) {
            Ok(()) => println!("Mod {name} loaded ({}).", dll.display()),
            Err(code) => println!("Mod {name} did not load (Windows error {code}): running without it."),
        }
    }
}

/// `D3D12` beside this program: where Windows looks for Microsoft's newer
/// Direct3D 12 runtime (main.rs's `D3D12SDKPath`).
fn d3d12_dir() -> Result<PathBuf> {
    let program = std::env::current_exe().context("this program's own path")?;
    Ok(program.parent().map(Path::to_path_buf).unwrap_or_default().join("D3D12"))
}

/// The highest shader model the game's GPU runs, and that GPU's name, asked by
/// a process of our own (`nova shader-model`: a process keeps the first
/// Direct3D 12 runtime it loads, and this one is yet to choose). `None`: no
/// answer.
fn shader_model() -> Option<((u32, u32), Option<String>)> {
    let program = std::env::current_exe().ok()?;
    let out = std::process::Command::new(program)
        .arg("shader-model")
        .env_remove("NVRT_LOG_FILE")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    read_shader_model(&String::from_utf8_lossy(&out.stdout))
}

/// Whether the game's card runs DXR 1.1, asked by a process of our own (`Nova hardware-rt`,
/// for the same reason as [`shader_model`]). `false` when it cannot tell.
#[cfg(windows)]
fn card_has_hardware_rt() -> bool {
    let Ok(program) = std::env::current_exe() else { return false };
    std::process::Command::new(program)
        .arg("hardware-rt")
        .env_remove("NVRT_LOG_FILE")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim() == "dxr 1.1"))
}

/// The F1 menu's RAY TRACING (`NVRT_BVH_BUILDER=1`) on the card's ray tracing cores where it
/// has them (`NVRT_HW_RT=1`, which turns the title's own builder off): unless
/// `NVRT_HW_RT` was given either way, or `NVRT_RT_HARDWARE=0`. On an RTX 5080, roaming
/// with ray tracing at native 1440p, the shaders' walk (the builder) gave 16.3 and 12.1 fps with
/// 375 and 595 frames over 50 ms per 1,000, the card full, against 28.3 and 27.7 fps with 29 and
/// 34 on the cores. `card` says whether the game's card runs DXR 1.1; it is asked only when this
/// could apply. Whether it did.
fn prefer_hardware_rt(s: &mut BTreeMap<String, String>, card: impl FnOnce() -> bool) -> bool {
    let on = |k: &str| s.get(k).is_some_and(|v| v == "1");
    if !on("NVRT_BVH_BUILDER") || s.contains_key("NVRT_HW_RT") || s.get("NVRT_RT_HARDWARE").is_some_and(|v| v == "0") {
        return false;
    }
    if !card() {
        return false;
    }
    s.insert("NVRT_HW_RT".to_owned(), "1".to_owned());
    true
}

/// [`prefer_hardware_rt`] on this process's environment, before the title starts: the one place
/// both launchers go through (`Nova play` and scripts\build-Nova.ps1's `Nova run`), and
/// before anything reads `NVRT_HW_RT` (the HLE module list, the translator).
#[cfg(windows)]
pub(crate) fn prefer_hardware_rt_env() {
    let names = ["NVRT_BVH_BUILDER", "NVRT_HW_RT", "NVRT_RT_HARDWARE"];
    let mut s: BTreeMap<String, String> =
        names.iter().filter_map(|&k| std::env::var(k).ok().map(|v| (k.to_owned(), v))).collect();
    if prefer_hardware_rt(&mut s, card_has_hardware_rt) {
        // SAFETY: before the title starts, from the thread that starts it; nothing has read the
        // switch yet (`nvrt_gpu::hwrt::requested` reads it once, at the HLE module list).
        unsafe { std::env::set_var("NVRT_HW_RT", "1") };
        println!("Ray tracing runs on this card's ray tracing cores (NVRT_HW_RT=1; NVRT_RT_HARDWARE=0: in shaders).");
        // In the play log too: its header names the switches as the menu set them (BVH_BUILDER,
        // no HW_RT), so a shared log read as "software" ray tracing was hardware all along.
        if let Some(log) = std::env::var_os("NVRT_LOG_FILE") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(log) {
                let _ = writeln!(f, "# ray tracing: on the card's cores (NVRT_HW_RT=1 from F1 RAY TRACING; NVRT_RT_HARDWARE=0 keeps it in shaders)");
            }
        }
    }
}

/// What `Nova shader-model` printed: the model (the last line with a dot) and the card it
/// asked (its `card ...` line), so that a refusal names the card it measured (#1035).
fn read_shader_model(text: &str) -> Option<((u32, u32), Option<String>)> {
    let (major, minor) = text.lines().rev().find_map(|l| l.trim().split_once('.'))?;
    let card = text.lines().find_map(|l| l.trim().strip_prefix("card ")).map(str::trim).filter(|c| !c.is_empty());
    Some(((major.parse().ok()?, minor.parse().ok()?), card.map(str::to_owned)))
}

/// Runs the fetcher: Microsoft's D3D12Core.dll from nuget.org into `to`.
fn fetch_d3d12(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {} (beside nova.exe)", to.display()))?;
    let script = std::env::temp_dir().join(format!("Nova-get-d3d12-{}.ps1", std::process::id()));
    std::fs::write(&script, FETCH_D3D12).with_context(|| format!("writing {}", script.display()))?;
    let status = run_fetcher(&script, to).context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && to.join("D3D12Core.dll").is_file(),
        "Microsoft's Direct3D 12 runtime did not arrive (see above)"
    );
    Ok(())
}

/// `nova get-d3d12`.
pub(crate) fn get_d3d12() -> Result<()> {
    fetch_d3d12(&d3d12_dir()?)
}

/// Makes sure the GPU runs the translated shaders' model (6.6) before the
/// title starts: where Windows' own Direct3D 12 does not (Windows 10),
/// Microsoft's newer runtime is fetched beside this program, after asking.
/// Below 6.6 every pipeline is refused and the title closes within seconds,
/// so a start that still cannot run it stops here, saying why.
///
/// On Windows 10 the runtime is fetched even where its own reports 6.6 or
/// more (an up-to-date driver says 6.8): Windows 10's own Direct3D 12
/// refuses the root signatures the translated shaders need (descriptor
/// heaps indexed directly), and the title closed a second after its first
/// frame (2026-11-27, Windows 10 21H2 LTSC with an RTX 4060, issue #290;
/// #123 and discussion #186 found the same refusal).
///
/// Under Wine and Proton nothing is checked or fetched: Wine says Windows 10,
/// but its Direct3D 12 is vkd3d-proton, which never loads Microsoft's
/// D3D12Core.dll and takes those root signatures (and the fetcher needs a
/// PowerShell that Proton does not have, so it asked at every start).
fn check_shader_model() -> Result<()> {
    if crate::on_wine() {
        return Ok(());
    }
    let needed = nvrt_hle::streamline::SHADER_MODEL_NEEDED;
    // None: no device was made at all (Windows 10 22H2 with main.rs's D3D12SDKVersion and no
    // D3D12\ beside nova.exe), so there is no shader model to answer: fetch as below 6.6.
    let asked = shader_model();
    let on = asked.as_ref().and_then(|(_, card)| card.as_deref()).map(|c| format!(" on {c}")).unwrap_or_default();
    let found = asked.map(|(model, _)| model);
    let to = d3d12_dir()?;
    let had = to.join("D3D12Core.dll").is_file();
    let windows_10 = !had && crate::windows_build().is_some_and(|build| build < 22000);
    if found.is_some_and(|found| found >= needed) && !windows_10 {
        return Ok(());
    }
    if !had {
        match found {
            Some(found) if found < needed => {
                println!("This PC's Direct3D 12 runs shader model {}.{}{on}, and the game's translated shaders need 6.6.", found.0, found.1);
                println!("Windows 10's own Direct3D 12 stops at 6.5; Microsoft's newer runtime (the D3D12 Agility SDK)");
                println!("runs 6.6.");
            }
            Some(_) => {
                println!("This is Windows 10: its own Direct3D 12 refuses root signatures the game's translated shaders");
                println!("need, and the game would close at the start. Microsoft's newer runtime (the D3D12 Agility SDK)");
                println!("takes them.");
            }
            None => {
                println!("No Direct3D 12 device could be made with this PC's own runtime, and the game's translated");
                println!("shaders need shader model 6.6. Microsoft's newer runtime (the D3D12 Agility SDK) runs 6.6.");
            }
        }
        println!("It is Microsoft's own, under Microsoft's licence, from nuget.org (about 22 MB, once),");
        println!("and goes into {}.", to.display());
        let yes = if can_ask() {
            print!("{}", tr("play.download_single"));
            let _ = std::io::stdout().flush();
            let answer = answer(None).unwrap_or_default();
            !answer.trim().to_ascii_lowercase().starts_with('n')
        } else {
            true
        };
        if yes {
            match fetch_d3d12(&to) {
                Ok(()) => {
                    // This process is yet to load Direct3D 12: it asks for the file now there.
                    crate::match_d3d12_core();
                    match shader_model().map(|(model, _)| model) {
                        Some(now) if now >= needed => {
                            println!("Shader model {}.{} with Microsoft's runtime. Starting the game.", now.0, now.1);
                            return Ok(());
                        }
                        Some(now) => {
                            println!("With Microsoft's runtime the GPU{on} still runs shader model {}.{}.", now.0, now.1);
                        }
                        None => println!("With Microsoft's runtime still no Direct3D 12 device could be made."),
                    }
                }
                Err(e) => println!("{e:#}"),
            }
        }
    }
    if found.is_some_and(|found| found >= needed) {
        println!("Starting with Windows 10's own Direct3D 12: the game may close at the start.");
        println!("`nova get-d3d12` fetches Microsoft's newer runtime later.");
        return Ok(());
    }
    // No answer either way: the start goes on, as it always did, and the host's log says why.
    let Some(now) = shader_model().map(|(model, _)| model).or(found) else { return Ok(()) };
    if now >= needed {
        return Ok(());
    }
    anyhow::bail!(
        "this PC's Direct3D 12 runs shader model {}.{}{on}, and the game needs 6.6: every shader would be \
         refused and the game would close at once. {}",
        now.0,
        now.1,
        if to.join("D3D12Core.dll").is_file() {
            runtime_in_place_advice(crate::windows_build())
        } else {
            "`nova get-d3d12` fetches Microsoft's newer runtime into D3D12 beside nova.exe; \
             or use Windows 11"
                .to_owned()
        }
    )
}

/// What to do when Microsoft's runtime is beside nova.exe and the card still runs below 6.6,
/// on Windows `build`. Windows 10 loads that runtime only from version 1909 with its updates
/// (build 18363.1350, or 19041.789 for 2004 and 20H2; Microsoft's "Getting started with the
/// Agility SDK"), so there an older Windows is as likely as the driver: #1035 had the runtime
/// fetched and still 6.5, on a card whose driver runs 6.8.
fn runtime_in_place_advice(build: Option<u32>) -> String {
    match build {
        Some(build) if build < 22000 => format!(
            "Microsoft's newer runtime is in place (D3D12 beside nova.exe), and this Windows 10 \
             (build {build}) did not take it. Windows 10 loads it from version 1909 with its updates \
             (build 18363.1350, or 19041.789 for 2004 and 20H2; 1809 and LTSC 2019 not at all): \
             update Windows (Windows Update), or the graphics driver"
        ),
        _ => "Microsoft's newer runtime is in place (D3D12 beside nova.exe), so it is the graphics \
              driver: update it, or use Windows 11"
            .to_owned(),
    }
}

/// DLLs beside this program under the names of Windows' own that it loads (a
/// mod's proxy: MFG Unlocker as `winmm.dll` unlocks DLSS Frame Generation on
/// RTX 20 and 30 cards), for the log: a report then says what else ran.
fn mod_dlls(here: &Path) -> Vec<String> {
    const NAMES: [&str; 7] = ["winmm.dll", "version.dll", "dxgi.dll", "d3d12.dll", "xinput1_4.dll", "dinput8.dll", "winhttp.dll"];
    NAMES.iter().filter(|n| here.join(n).is_file()).map(|n| (*n).to_owned()).collect()
}

/// RAM and page file together, in GB, that the game needs at least: while it runs
/// foxhound's test PC commits about 48 GB in all (31 GB of RAM, the rest in its page
/// file), and past Windows' limit allocations fail and the title stops ("Failed to
/// allocate ...").
const MEMORY_NEEDED_GB: u64 = 52;

/// The most the page files may grow to, in MB, from `PagingFiles` ("path min max"
/// a file, in MB): `None` where Windows manages a size (it grows as needed:
/// `?:\pagefile.sys`, a path alone, or `0 0`) or an entry cannot be read; 0 with no
/// page file.
fn page_files_most_mb(files: &[String]) -> Option<u64> {
    let mut most = 0;
    for file in files {
        if file.starts_with('?') {
            return None;
        }
        // From the end: a path may hold spaces.
        let mut words = file.split_whitespace().rev();
        let (Some(max), Some(min), Some(_path)) = (words.next(), words.next(), words.next()) else { return None };
        let (Ok(min), Ok(max)) = (min.parse::<u64>(), max.parse::<u64>()) else { return None };
        if min == 0 && max == 0 {
            return None;
        }
        most += max;
    }
    Some(most)
}

/// The warning before a start where Windows can give programs less memory than
/// [`MEMORY_NEEDED_GB`] (`ram` bytes, the page files as [`page_files_most_mb`]
/// reads them); `None` where there is enough or Windows manages the page file's size.
/// (foxhound 0.2.0-pre.4's launcher asks before Play; this one says so and starts,
/// since its restarts open a console of their own where a question would wait.)
fn memory_warning(ram: u64, files: &[String]) -> Option<String> {
    let most_mb = page_files_most_mb(files)?;
    let ram_gb = ram as f64 / (1u64 << 30) as f64;
    let total_gb = ram_gb + most_mb as f64 / 1024.0;
    if total_gb >= MEMORY_NEEDED_GB as f64 {
        return None;
    }
    let file = if most_mb == 0 { "no page file".to_owned() } else { format!("a page file of at most {:.0} GB", most_mb as f64 / 1024.0) };
    let needed_mb = (MEMORY_NEEDED_GB as f64 - ram_gb).ceil() * 1024.0;
    Some(format!(
        "Windows can give programs at most {total_gb:.0} GB of memory on this PC: {ram_gb:.0} GB of RAM and {file}.\n\
         While the game runs it can take about 48 GB; when Windows runs out, the game stops, often with \"Failed to allocate\".\n\
         Fix: Start, type \"View advanced system settings\", then Performance: Settings, Advanced, Virtual memory: Change.\n\
         Tick \"Automatically manage paging file size for all drives\" (or set a maximum of at least {needed_mb:.0} MB),\n\
         then restart Windows."
    ))
}

/// The file that says this nova.exe (its bytes) had its first start, where
/// every shader was made before the game ran: `%LOCALAPPDATA%\Nova\warmed\<hash>`.
/// `None`: the exe could not be read.
fn warmup_mark(home: &Path, program: &Path) -> Option<PathBuf> {
    mark_path(home, program).filter(|mark| !mark.is_file())
}

/// `NVRT_WARM_SHARED=1` in this start's settings: the preload's marks leave the program
/// out (see `warm::run`, "Warm once per translator"). Settings only: `prepare` clears every
/// `NVRT_*` variable of the environment and sets these, so `warm::shared_on` (environment)
/// reads the same value afterwards; an environment value not in the settings is cleared.
fn shared_marks(s: &BTreeMap<String, String>) -> bool {
    s.get("NVRT_WARM_SHARED").is_some_and(|v| v == "1")
}

/// The file that says a preload finished for this translator, card and driver,
/// whatever nova.exe made it: `<home>\warmed\shared-<hash>`. `None`: no translator id.
fn shared_mark(home: &Path) -> Option<PathBuf> {
    let id = nvrt_hle::modules::d3d12x::shader_translator_id()?;
    let card = nvrt_shader::emit::host::hardware_adapter().map(|(_, name, _)| name).unwrap_or_default();
    Some(shared_mark_in(home, &id, &card, nvrt_shader::emit::host::adapter_driver()))
}

fn shared_mark_in(home: &Path, translator: &str, card: &str, driver: i64) -> PathBuf {
    let mut h = blake3::Hasher::new();
    h.update(b"shared-library");
    h.update(translator.as_bytes());
    h.update(&[0]);
    h.update(card.as_bytes());
    h.update(&driver.to_le_bytes());
    home.join("warmed").join(format!("shared-{}", &h.finalize().to_hex().as_str()[..16]))
}

/// The mark the window waits for: the content mark (`by_content`) when there is
/// one and it is not there yet, else this exe's ([`warmup_mark`]).
fn window_mark(home: &Path, program: &Path, by_content: Option<&Path>) -> Option<PathBuf> {
    match by_content {
        Some(mark) => (!mark.is_file()).then(|| mark.to_path_buf()),
        None => warmup_mark(home, program),
    }
}

/// This process was started again by an earlier one (F1's restart, or the title's own).
fn relaunched() -> bool {
    std::env::var_os("NVRT_MENU_PLAY").is_some() || std::env::var_os("NVRT_RELAUNCHED_FROM").is_some()
}

/// The mark a completed preload leaves, there or not: the content mark (`by_content`) when the
/// start's settings ask for one, else this exe's. `prepare` and `record_preload` both use it.
fn done_mark(home: &Path, program: &Path, by_content: Option<PathBuf>) -> Option<PathBuf> {
    by_content.or_else(|| mark_path(home, program))
}

/// The warmed mark for this exe's bytes, there or not.
fn mark_path(home: &Path, program: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(program).ok()?;
    let hash = blake3::hash(&bytes).to_hex();
    Some(home.join("warmed").join(&hash.as_str()[..16]))
}

/// Keep paths as environment values when PowerShell starts the launcher again.
fn set_restart(
    settings: &mut BTreeMap<String, String>,
    program: &Path,
    exe: &Path,
    options: &Play,
) {
    settings.insert(
        "NVRT_MENU_PLAY".to_owned(),
        program.to_string_lossy().into_owned(),
    );
    settings.insert(
        "NVRT_MENU_EXE".to_owned(),
        exe.to_string_lossy().into_owned(),
    );
    // The title can change the process directory. Relative config paths must still
    // resolve from the directory in which the launcher was started.
    if let Ok(cwd) = std::env::current_dir() {
        settings.insert(
            "NVRT_MENU_CWD".to_owned(),
            cwd.to_string_lossy().into_owned(),
        );
    }
    settings.insert("NVRT_MENU_ARGS".to_owned(), restart_args(options));
}

/// What a start needs once its settings are in the environment.
pub(crate) struct Ready {
    pub(crate) exe: PathBuf,
    pub(crate) series_s: bool,
    /// The first start of this nova.exe: every shader is made before the
    /// game runs (`preload`), since the driver has none of them yet.
    pub(crate) warmup_mark: Option<PathBuf>,
    /// That mark's path even when it is there (`None` with the warm-up restart):
    /// a cache without made pipelines is preloaded too ([`preload_needed`]).
    pub(crate) preload_mark: Option<PathBuf>,
    log: PathBuf,
}

impl Ready {
    pub(crate) fn log_run_error(&self, error: &anyhow::Error) -> Result<()> {
        let mut log = std::fs::OpenOptions::new().append(true).open(&self.log)
            .with_context(|| format!("opening the play log {}", self.log.display()))?;
        writeln!(log, "Error: {error:#}")
            .with_context(|| format!("writing to the play log {}", self.log.display()))
    }
}

/// The mark to preload with: this exe's first start, or a shader cache whose
/// pipeline book has no host pipelines made from it (deleted by hand, cleared,
/// or of an earlier translator).
pub(crate) fn preload_needed(ready: &Ready) -> Option<PathBuf> {
    if let Some(mark) = &ready.warmup_mark {
        // `NVRT_PRELOAD_RESUME=1`: an earlier preload of this nova.exe stopped and left a record.
        // It says nothing is left (the library was saved): the mark is written and no window opens.
        // Otherwise the window opens and says how much was left. No record: as before.
        match resumed(mark) {
            Some(crate::preload_resume::Resume::Finished) => {}
            Some(crate::preload_resume::Resume::Open(left)) => {
                crate::preload_ui::set_resume(left);
                return ready.warmup_mark.clone();
            }
            None => return ready.warmup_mark.clone(),
        }
    }
    // A start whose shaders are not fully preloaded opens the preload window (user, 2026-12-02);
    // `NVRT_FIRST_START_PRELOAD=0`: only F1's PRELOAD SHADERS preloads. Not on a restart.
    if std::env::var("NVRT_FIRST_START_PRELOAD").as_deref() == Ok("0") || relaunched() {
        return None;
    }
    let cfg = nvrt_core::Config::load().ok()?;
    let empty = needs_pipelines(&cfg.cache_dir.join("pipelines"));
    if empty && ready.preload_mark.is_some() {
        println!("{}", tr("play.preload.cache_empty"));
        println!("{}", tr("play.preload.duration"));
    }
    empty.then(|| ready.preload_mark.clone()).flatten()
}

/// What the progress record beside `mark` decides, with the switch on and a whole record there.
/// `Finished` writes the mark (and drops the record): the start then goes on to the checks that follow.
fn resumed(mark: &Path) -> Option<crate::preload_resume::Resume> {
    if crate::preload_resume::on() { resumed_from_record(mark) } else { None }
}

/// Whether the start says "not fully preloaded": always, except with `NVRT_PRELOAD_RESUME` on and a
/// record that saw the end (`preload_needed` then writes the mark and says the preload had finished).
/// Reads the record only; nothing is written here.
fn says_not_preloaded(mark: &Path, resume_on: bool) -> bool {
    !(resume_on
        && crate::preload_resume::read(mark).is_some_and(|p| p.decide() == crate::preload_resume::Resume::Finished))
}

/// [`resumed`], whatever the switch says.
fn resumed_from_record(mark: &Path) -> Option<crate::preload_resume::Resume> {
    let decision = crate::preload_resume::read(mark)?.decide();
    if decision == crate::preload_resume::Resume::Finished {
        let written = mark.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
            std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(mark).map(drop)
        });
        match written {
            Ok(()) => {
                crate::preload_resume::clear(mark);
                println!("NVRT_PRELOAD_RESUME: the earlier preload had finished; not asking again");
            }
            // Not written: the window opens as it always did.
            Err(e) => {
                println!("{}", tr_format("play.preload.marker_failed", &[&mark.display(), &e]));
                return None;
            }
        }
    }
    Some(decision)
}

/// The title's pipeline book is there (what a preload makes from) but no host
/// pipelines were made from it. Without a book a preload has nothing to make,
/// and the game records one as it plays.
fn needs_pipelines(pipelines: &Path) -> bool {
    fn made_in(dir: &Path) -> bool {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                made_in(&e.path())
            } else {
                e.file_name().to_string_lossy().starts_with("host-pipelines.bin") && e.metadata().is_ok_and(|m| m.len() > 0)
            }
        })
    }
    pipelines.join("known-pipelines.bin").is_file() && !made_in(pipelines)
}

/// Finds the title, puts the settings into the environment and names the
/// log file (`NVRT_LOG_FILE`). Called first thing, before any thread of
/// ours is started and before logging is set up.
pub(crate) fn prepare(o: &Play) -> Result<Ready> {
    let program = std::env::current_exe().context("this program's own path")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let exe = match &o.exe {
        Some(dir) if dir.is_dir() => find_title(dir)
            .with_context(|| tr_format("play.no_xbox_build_in", &[&dir.display()]))?,
        Some(exe) => exe.clone(),
        None => [here.clone(), PathBuf::from(".")].iter().find_map(|dir| find_title(dir))
            .with_context(|| tr_format("play.executable_not_found_nearby", &[&here.display()]))?,
    };
    anyhow::ensure!(exe.is_file(), tr_format("play.executable_not_found", &[&exe.display()]));
    let exe =
        std::fs::canonicalize(&exe).map_or(exe, |canonical| without_verbatim_prefix(&canonical));
    // The log's first line (below) names the title's executable among the settings:
    // its names are hidden from here on (nvrt-core hide.rs).
    nvrt_core::hide::title(&exe);

    check_shader_model()?;
    if let Some((ram, files)) = nvrt_hle::streamline::ram_and_page_files()
        && let Some(warning) = memory_warning(ram, &files)
    {
        println!("{warning}");
    }

    let home = home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    let menu_file = home.join("Nova-settings.txt");
    for line in migrate_settings(&menu_file) {
        println!("{line}");
    }
    #[cfg(windows)]
    offer_auto_detect(&home);
    let mut menu = parse_menu(&std::fs::read_to_string(&menu_file).unwrap_or_default());
    // After the settings file is read: its `NVRT_UPDATE_CHECK=0` (and `--set`'s) count too.
    let update_check = std::env::var(UPDATE_CHECK).ok();
    check_for_update(update_check_off(&menu, &o.more, update_check.as_deref()));
    // Safe start: Shift held while starting leaves the saved picture choices out of this
    // start (the file is not changed), so a choice the PC cannot run (4K with hardware
    // ray tracing stopped before F1 could be opened, 2026-12-01) can be put right in F1.
    if safe_start() {
        menu.retain(|(k, _)| !SAFE_START_LEAVES_OUT.contains(&k.as_str()));
        println!("{}", tr("play.safe_start"));
    }
    let picked = menu.iter().rev().find(|(k, _)| k == "NVRT_MENU_DLSS").map(|(_, v)| v.clone());
    let picked_reflex = menu
        .iter()
        .rev()
        .find(|(k, _)| k == "NVRT_REFLEX")
        .is_some_and(|(_, v)| matches!(v.as_str(), "on" | "boost"));
    let mut effective = o.clone();
    // AMD cards FSR 4 runs on: AUTO, or FSR 3 (which needs DLSS for the upscaling and so never
    // runs on them), is FSR 4. AUTO saved by F1 counted as a choice before, and frame generation
    // stayed off on those cards (2026-12-03: RX 9070 XT, "FSR 3 frame generation stays off").
    let fg_chosen = menu
        .iter()
        .rev()
        .find(|(k, v)| k == "NVRT_MENU_FG_TYPE" && FG_TYPES.contains(&v.as_str()))
        .map_or(effective.fg_type.clone(), |(_, v)| v.clone());
    if amd_takes_fsr4(&fg_chosen) && nvrt_hle::streamline::adapter_name().is_some_and(|c| amd_fsr4_card(&c)) {
        if fg_chosen == "fsr" {
            println!("AMD card: FSR 3 frame generation needs DLSS, which AMD cards do not have; FSR 4 is used.");
        }
        effective.fg_type = "fsr4".to_owned();
        for (k, v) in &mut menu {
            if k == "NVRT_MENU_FG_TYPE" {
                *v = "fsr4".to_owned();
            }
        }
    }
    let (planned, _) = settings(&effective, &menu, Some(Path::new(".")));
    let uses_pc_fsr = planned.get("NVRT_PC_FSR").is_some_and(|v| v == "1");
    if ((!uses_pc_fsr && planned.contains_key("NVRT_DLSS")) || planned.contains_key("NVRT_REFLEX"))
        && streamline_dir(&here).is_none()
    {
        offer_dlss(picked.as_deref().is_some_and(|d| DLSS_MODES.contains(&d)) || picked_reflex);
    }
    let streamline = streamline_dir(&here);
    let (mut s, series_s) = settings(&effective, &menu, streamline.as_deref());
    let no_dlss_note = s.remove(NO_DLSS_NOTE).unwrap_or_default();
    for line in auto_switches(&mut s, &menu, o) {
        println!("{line}");
    }
    // Mouse and keyboard (F1, MOUSE AND KEYBOARD; ItsMK1/Nova-MnK-patches, GPL-3.0): the
    // bindings in `bindings.ini` here, written with the defaults the first time; a
    // NVRT_MNK_BINDINGS already set (--set) names another file.
    if s.get("NVRT_MNK").is_some_and(|v| v == "1") && !s.contains_key("NVRT_MNK_BINDINGS") {
        let file = home.join("bindings.ini");
        let _ = default_bindings(&file);
        if file.is_file() {
            println!("mouse/keyboard on: keys and sensitivity in {}", file.display());
            s.insert("NVRT_MNK_BINDINGS".to_owned(), file.to_string_lossy().into_owned());
        }
    }
    // FSR 3 / PC FSR 4: AMD's files, asked for only where they would be used.
    if s.contains_key("NVRT_FSR_FRAMEGEN") || uses_pc_fsr {
        if fidelityfx_dir(&here, uses_pc_fsr).is_none() {
            let chosen = s.get("NVRT_MENU_FG_TYPE").is_some_and(|t| matches!(t.as_str(), "fsr" | "fsr4"));
            let card = nvrt_hle::streamline::adapter_name().unwrap_or_default();
            if uses_pc_fsr || chosen || !nvrt_hle::streamline::dlss_framegen_card(&card) {
                offer_fsr(if chosen || uses_pc_fsr { "" } else { &card });
            }
        }
        if let Some(dir) = fidelityfx_dir(&here, uses_pc_fsr) {
            s.insert("NVRT_FIDELITYFX_DIR".to_owned(), dir.to_string_lossy().into_owned());
        }
    }
    // #167's structured view starts (NVRT_VIEW_START_REMAINDER) off on AMD cards unless set:
    // AMD's shader compiler crashed building pipelines with it (amdxc64.dll+0x861b9f, RX 9070 XT
    // driver 26.11.2; the same player started with it off). The switch is in the shader cache key.
    if !s.contains_key("NVRT_VIEW_START_REMAINDER")
        && std::env::var_os("NVRT_VIEW_START_REMAINDER").is_none()
        && nvrt_hle::streamline::adapter_name().is_some_and(|c| amd_card(&c))
    {
        s.insert("NVRT_VIEW_START_REMAINDER".to_owned(), "0".to_owned());
    }
    // The breakable glass's alpha prepass (pixel cad3ecfdcdcf2a7d, with vertex 4afb138ba2e54313)
    // is left out on AMD cards: AMD's shader compiler faulted building its pipeline in every
    // AMD crash report on v2026.12.03.01 that named one (8 logs, RX 9060 XT, RX 7900 XTX and
    // others, drivers 26.6.2 and 26.10.44, amdxc64.dll+0xd7d464/+0xd7d274/+0xcde82c), at start.
    // NVRT_AMD_GLASS_PREPASS=1 keeps it.
    if std::env::var_os("NVRT_AMD_GLASS_PREPASS").is_none_or(|v| v != "1")
        && s.get("NVRT_AMD_GLASS_PREPASS").is_none_or(|v| v != "1")
        && nvrt_hle::streamline::adapter_name().is_some_and(|c| amd_card(&c))
    {
        let list = s.entry("NVRT_LEAVE_OUT".to_owned()).or_default();
        *list = with_left_out(list, AMD_GLASS_PREPASS);
    }
    // The relay (NVRT_RELAY) at stage 0 on AMD cards unless the player set it (the settings
    // file, F1, `--set` or the environment). Players' AMD runs with ray tracing off, 2026-12-02/03:
    // at stage 2, 4.8 device losses an hour with Resizable BAR and 16 without; at stage 1 too
    // (RX 6800); at stage 0, three players who lost the card every run at a fixed spot or within
    // minutes (RX 6700 XT, RX 6800, RX 7900 GRE) played 20 to 50 minutes clean.
    // NVRT_PLACED_CONSTANTS=0 at stage 2 did not stop it (RX 6700 XT). Stage 0 costs about
    // half the frame rate.
    // `NVRT_AMD_LOSS_GUARD=split`: with GPU upload heaps (Resizable BAR on) the relay stays and
    // placed constants go instead (an RX 6700 XT with Resizable BAR lost the card in 3 of 4 runs at
    // stage 2 and got past the spot with NVRT_PLACED_CONSTANTS=0 at full speed; the same card
    // without it lost the card with that too). `off`: neither.
    if !player_set(&menu, o, "NVRT_RELAY")
        && !player_set(&menu, o, "NVRT_PLACED_CONSTANTS")
        && nvrt_hle::streamline::adapter_name().is_some_and(|c| amd_card(&c))
    {
        let guard = s.get("NVRT_AMD_LOSS_GUARD").cloned().or_else(|| std::env::var("NVRT_AMD_LOSS_GUARD").ok());
        for (k, v) in amd_loss_guard(guard.as_deref(), card_has_upload_heaps) {
            s.insert(k.to_owned(), v.to_owned());
            println!("{}", tr_format("play.amd_loss_guard", &[&k, &v]));
        }
    }
    // MFG Unlocker (F1, MFG UNLOCKER): DLSS frame generation on RTX 20 and 30 cards. Asked once
    // on such a card with DLSS on, where the choice was never made and no mod DLL is beside us.
    let mods = mod_dlls(&here);
    if s.contains_key("NVRT_DLSS")
        && !menu.iter().any(|(k, _)| k == "NVRT_MFG_UNLOCKER")
        && !s.contains_key("NVRT_MFG_UNLOCKER")
        && mods.is_empty()
        && let Some(card) = nvrt_hle::streamline::adapter_name().filter(|c| older_rtx(c))
        && offer_mfg(&card, &menu_file)
    {
        s.insert("NVRT_MFG_UNLOCKER".to_owned(), "1".to_owned());
    }
    // F1's FORCE 3X ON RTX 40 (`NVRT_FORCE_MFG_RTX40=1`): MFG Unlocker on, and frame generation
    // at 3x where it was on at 2x. The layer still asks Streamline how many frames the card gives
    // and keeps 2x if the mod did not raise that (`streamline.rs`, "more frames asked").
    let forced = s.get("NVRT_FORCE_MFG_RTX40").map(String::as_str)
        .or_else(|| menu.iter().find(|(k, _)| k == "NVRT_FORCE_MFG_RTX40").map(|(_, v)| v.as_str()))
        == Some("1");
    if forced {
        force_mfg(&mut s);
    }
    // Fetched once it is on, as turning it on said; loaded only where it unlocks something.
    if s.get("NVRT_MFG_UNLOCKER").is_some_and(|v| v == "1")
        && let Some(dll) = mfg_dll()
    {
        if mfg_loaded(&s) {
            s.insert("NVRT_MFG_UNLOCKER_DLL".to_owned(), dll.to_string_lossy().into_owned());
        } else {
            println!("MFG Unlocker is on but not loaded: this start has no DLSS frame generation (off, or");
            println!("AMD's FSR 3 picked), the one thing it unlocks. A start with it on or ready loads it.");
        }
    }
    // The first start of this nova.exe (no mark for its bytes yet): every shader is made
    // before the game runs (main.rs calls `preload`), so the driver has them all before the
    // title's first frame instead of making them while the world loads.
    // `--set NVRT_WARMUP_RESTART=<seconds>`: the warm-up restart instead.
    // With or without frame generation: draws wait for their pipelines
    // (NVRT_PIPELINE_WAIT_ALL), so a start that makes them in the world stutters (#4176).
    // A named NVRT_CACHE_DIR (benches, tests) preloads only when its pipelines are missing.
    let restart = s.contains_key("NVRT_WARMUP_RESTART");
    let named_cache = nvrt_core::folders::cache_named();
    // A start whose shaders are not fully preloaded (no completed preload recorded for this
    // nova.exe) opens the preload window before the game (user, 2026-12-02); its Play now
    // skips it, and the next start asks again until one preload completes.
    // `--set NVRT_FIRST_START_PRELOAD=0`: only F1's PRELOAD SHADERS preloads. Not on a
    // restart (F1's, or the title's own): the start before it already asked.
    let first_start = s.get("NVRT_FIRST_START_PRELOAD").is_none_or(|v| v != "0") && !relaunched();
    // `NVRT_WARM_SHARED=1`: the preload's "done" mark is by content (translator, card, driver), not by
    // this exe's bytes: the pipelines are in the host library, which any build of the same translator reads.
    let by_content = shared_marks(&s).then(|| shared_mark(&home)).flatten();
    let warmup_mark = if restart || named_cache || !first_start { None } else { window_mark(&home, &program, by_content.as_deref()) };
    let preload_mark = (!restart).then(|| done_mark(&home, &program, by_content.clone())).flatten();
    if let Some(mark) = &warmup_mark
        && says_not_preloaded(mark, crate::preload_resume::on())
    {
        println!("{}", tr("play.preload.incomplete"));
        println!("{}", tr("play.preload.skip_hint"));
    }
    // Where the menu saves, and how it starts the title again: with this start's options.
    s.insert("NVRT_MENU_FILE".to_owned(), menu_file.to_string_lossy().into_owned());
    set_restart(&mut s, &program, &exe, o);
    let logs = std::path::absolute(home.join("logs")).context("resolving the play log directory")?;
    let log = log_file(&logs)?;
    let console = if series_s { "series-s" } else { "series-x" };
    let line: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mods_line = if mods.is_empty() {
        String::new()
    } else {
        println!("Beside this program, loaded in its place by Windows: {} (a mod, e.g. MFG Unlocker).", mods.join(", "));
        format!("# beside nova.exe (mods, loaded instead of Windows' own): {}\n", mods.join(" "))
    };
    let note_lines: String = no_dlss_note.lines().map(|l| format!("# {l}\n")).collect();
    for l in no_dlss_note.lines() {
        println!("{l}");
    }
    std::fs::write(&log, format!("# console={console} build=release version={} switches: {}\n{mods_line}{note_lines}", nvrt_hle::start_notice::BUILD, line.join(" ")))
        .with_context(|| format!("writing {}", log.display()))?;
    println!("Log: {}", log.display());
    s.insert("NVRT_LOG_FILE".to_owned(), log.to_string_lossy().into_owned());

    let leftover = leftovers(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()));
    // SAFETY: the first thing this process does: no other thread of ours runs yet.
    unsafe {
        for k in leftover {
            std::env::remove_var(k);
        }
        for (k, v) in &s {
            std::env::set_var(k, v);
        }
    }
    keep_ram();
    Ok(Ready { exe, series_s, warmup_mark, preload_mark, log })
}

/// `NVRT_KEEP_RAM_GB=<n>` (unset: nothing): a hard minimum of `n` GB for
/// this process's working set, so that Windows does not trim the game's
/// memory out to the page file under pressure. On a 32 GB PC the game
/// commits about 28 GB; when the PC ran low, Windows cut its working set
/// from 15 GB to 2 GB at once and the game ran at half speed for minutes
/// while it read its memory back from disk. Other programs are paged out
/// instead. Too large a number for the PC, and Windows refuses it (logged).
/// Not with `NVRT_RAM_TRIM` (`whole` or `soft`): a hard minimum would
/// stop its hand-backs at that size (issue 4687).
fn keep_ram() {
    let Some(gb) = std::env::var("NVRT_KEEP_RAM_GB")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|gb| *gb > 0)
    else {
        return;
    };
    if std::env::var("NVRT_RAM_TRIM").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "whole" | "soft")) {
        println!("Memory: NVRT_KEEP_RAM_GB={gb} left off, NVRT_RAM_TRIM hands memory back instead.");
        return;
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessWorkingSetSizeEx(process: isize, min: usize, max: usize, flags: u32) -> i32;
        fn GetLastError() -> u32;
    }
    // QUOTA_LIMITS_HARDWS_MIN_ENABLE: the minimum is kept even under
    // pressure; QUOTA_LIMITS_HARDWS_MAX_DISABLE: the maximum is only a hint.
    const FLAGS: u32 = 0x1 | 0x8;
    let min = gb << 30;
    // SAFETY: our own process's pseudo handle and plain sizes.
    let (ok, error) = unsafe {
        let ok = SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, min.saturating_mul(2), FLAGS) != 0;
        (ok, if ok { 0 } else { GetLastError() })
    };
    if ok {
        println!("Memory: at least {gb} GB of the game's memory is kept in RAM (NVRT_KEEP_RAM_GB).");
    } else {
        println!("Memory: Windows refused to keep {gb} GB in RAM (error {error}); running without it.");
    }
}

/// What a plain `nova play` puts into the environment, for `shaders`, `warm` and
/// `preload` run on their own: several of these switches are part of the shader cache
/// key, so translations and pipelines made without them are not the ones a start looks for.
/// A variable already set stays as it is, and a start's `--set` is not known here (as a
/// `preload` that `play` runs gets those through the environment it already has).
pub(crate) fn apply_defaults() {
    #[derive(clap::Parser)]
    struct Plain {
        #[command(flatten)]
        play: Play,
    }
    use clap::Parser;
    let Ok(home) = home() else { return };
    let menu = parse_menu(&std::fs::read_to_string(home.join("Nova-settings.txt")).unwrap_or_default());
    let (s, _) = settings(&Plain::parse_from(["play"]).play, &menu, None);
    // SAFETY: before anything else is set up: no other thread of ours runs yet.
    unsafe {
        for (k, v) in s.iter().filter(|(k, _)| std::env::var_os(k).is_none()) {
            std::env::set_var(k, v);
        }
    }
}

/// A PowerShell word holding `text` as it is.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The arguments the warm-up and the F1 menu's restarts start the title
/// again with (`NVRT_MENU_ARGS`, after `& $env:NVRT_MENU_PLAY` in PowerShell):
/// this start's own options, so those given on the command line (`--series-s`,
/// `--dlss`, `--framegen`, `--set` ...) are kept. Values saved in the F1 menu
/// still win over them, as at every start. A preload is not asked again.
fn restart_args(o: &Play) -> String {
    let mut args = vec!["play".to_owned(), "$env:NVRT_MENU_EXE".to_owned()];
    if o.series_s {
        args.push("--series-s".to_owned());
    }
    args.extend(["--res".to_owned(), quoted(&o.res), "--dlss".to_owned(), quoted(&o.dlss)]);
    if let Some(x) = o.framegen {
        args.extend(["--framegen".to_owned(), x.to_string()]);
    }
    if o.framegen_ready && !o.no_framegen_ready {
        args.push("--framegen-ready".to_owned());
    }
    args.extend(["--fg-type".to_owned(), quoted(&o.fg_type), "--fps".to_owned(), o.fps.to_string()]);
    if o.reflex != "off" {
        args.extend(["--reflex".to_owned(), quoted(&o.reflex)]);
    }
    for more in &o.more {
        // The running environment already carries this count. Let F1's saved choice win on restart.
        if more.split_once('=').is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case(PRELOAD_JOBS)) {
            continue;
        }
        args.extend(["--set".to_owned(), quoted(more)]);
    }
    args.join(" ")
}

/// The `NVRT_...` variables to clear: every one but the kept paths.
/// Names compare without case, as Windows reads them: a differently cased
/// leftover would survive the clearing and still answer the settings'
/// lookups.
fn leftovers(names: impl Iterator<Item = String>) -> Vec<String> {
    names.filter(|k| stale_switch(k)).collect()
}

/// Whether the console window is this start's own: no other process is in it (a double
/// click made it), or the F1 menu's restart made it (`NVRT_MENU_PLAY` is set there, with
/// its PowerShell in the console too). Started from a console someone is typing in, it is
/// theirs. Asked before the settings clear the `NVRT_...` variables.
pub(crate) fn console_is_ours() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut ids = [0u32; 4];
    // SAFETY: the list has the room it says.
    let count = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    count == 1 || std::env::var_os("NVRT_MENU_PLAY").is_some()
}

/// The window the console is shown in: Windows Terminal's (the console's own window is
/// hidden and owned by it), or the old console's own.
fn console_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor};
    // SAFETY: plain queries of windows.
    unsafe {
        let console = GetConsoleWindow();
        if console.is_null() {
            return None;
        }
        let top = GetAncestor(console, GA_ROOTOWNER);
        Some(if top.is_null() { console } else { top })
    }
}

/// The console window goes to the taskbar once the game is about to start: its lines are
/// for reports, not for watching (they are all in the log file too). Only a console that is
/// this start's own (`ours`, [`console_is_ours`]); `NVRT_SHOW_CONSOLE=1` leaves it open.
pub(crate) fn minimise_console(ours: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, ShowWindow};
    if !ours || std::env::var_os("NVRT_SHOW_CONSOLE").is_some_and(|v| v == "1") {
        return;
    }
    if let Some(window) = console_window() {
        // SAFETY: a window handle just asked for.
        unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE) };
    }
}

/// The console window back on the screen, for an error to be read.
pub(crate) fn restore_console() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_RESTORE, ShowWindow};
    if let Some(window) = console_window() {
        // SAFETY: a window handle just asked for.
        unsafe { ShowWindow(window, SW_RESTORE) };
    }
}

/// After a start that went wrong in a window of its own (a double click):
/// the text stays until a key is pressed.
pub(crate) fn hold_window() {
    if std::io::stdin().is_terminal() {
        print!("{}", tr("play.press_enter_to_close"));
        let _ = std::io::stdout().flush();
        let _ = answer(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A question given up on leaves its read waiting. The next question gets that read's
    /// line and starts no read of its own. A line typed before a question is not its answer,
    /// and the read that follows is told to drop what else was typed by then.
    #[test]
    fn a_question_given_up_on_does_not_take_the_next_answer() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let kept = Unanswered::new(None);
        let (typed, console) = channel::<String>();
        let first = answer_from(&kept, Some(Duration::from_millis(10)), move |typed_early| {
            assert!(!typed_early);
            console.recv().unwrap_or_default()
        });
        assert_eq!(first, None);
        let typing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let _ = typed.send("n\n".into());
        });
        let second = answer_from(&kept, None, |_| "a second read".into());
        typing.join().unwrap();
        assert_eq!(second.as_deref(), Some("n\n"));
        assert!(kept.lock().unwrap().is_none());

        let (late, unanswered) = channel();
        late.send("typed too late\n".to_string()).unwrap();
        *kept.lock().unwrap() = Some(unanswered);
        let third = answer_from(&kept, None, |typed_early| String::from(if typed_early { "y\n" } else { "kept the rest" }));
        assert_eq!(third.as_deref(), Some("y\n"));
    }

    #[test]
    fn the_update_check_follows_the_settings_file_and_set() {
        let off = |text, items: &[&str], environment| {
            let more = items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
            update_check_off(&parse_menu(text), &more, environment)
        };
        assert!(!off("", &[], None));
        assert!(off("", &[], Some("0")));
        assert!(off("NVRT_UPDATE_CHECK=1\r\nNVRT_UPDATE_CHECK=\r\n", &[], Some("0")));
        assert!(!off("NVRT_UPDATE_CHECK=1\r\n", &[], Some("0")));
        assert!(off("NVRT_UPDATE_CHECK=0\r\n", &[], Some("1")));
        assert!(off("", &["NVRT_UPDATE_CHECK=0"], None));
        assert!(!off("NVRT_UPDATE_CHECK=0\r\n", &["NVRT_UPDATE_CHECK=1"], None));
        assert!(off("NVRT_UPDATE_CHECK=1\r\nNVRT_UPDATE_CHECK=0\r\n", &[], None));
    }

    /// The ten newest logs are kept whatever name they were written under,
    /// and other files are left alone.
    #[test]
    fn the_newest_logs_are_kept_under_any_of_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut names = Vec::new();
        for day in 10..20 {
            names.push(format!("play-202611{day}-120000-1.log"));
        }
        for day in 27..30 {
            names.push(format!("Nova-nvidia-play-202611{day}-120000-1.log"));
        }
        for hour in 10..13 {
            names.push(format!("{LOG_PREFIX}20261202-{hour}0000-1.log"));
        }
        names.push("notes.txt".into());
        for name in &names {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let new = log_file(dir.path()).unwrap();
        assert!(new.file_name().unwrap().to_string_lossy().starts_with(LOG_PREFIX));
        let mut left: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut kept: Vec<String> = names[7..].to_vec();
        kept.sort();
        assert_eq!(left, kept, "the nine newest and the other file; the new log makes ten");
    }

    /// A fetch that stopped after the interposer is not a finished one.
    #[test]
    fn a_fetch_is_finished_only_with_every_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sl.interposer.dll"), b"").unwrap();
        assert!(has_streamline(dir.path()) && !fetched_streamline(dir.path()));
        for f in STREAMLINE_FILES {
            std::fs::write(dir.path().join(f), b"").unwrap();
        }
        assert!(fetched_streamline(dir.path()));
    }

    /// An older settings file loses its engine switches once (if the player says yes) and
    /// keeps every other line; a file of this version is left as it is.
    /// The update check: only a release build is told, only of a newer release, and the
    /// API's JSON is read for its tag.
    #[test]
    fn the_update_check_names_only_a_newer_release() {
        assert_eq!(release_of("v2026.12.02.01"), Some("v2026.12.02.01"));
        assert_eq!(release_of("v2026.12.02.01-3"), Some("v2026.12.02.01"));
        assert_eq!(release_of("bf4cc762"), None);
        assert_eq!(release_of("v2026.12.01.01-test"), None);
        assert_eq!(release_of("unknown"), None);
        assert_eq!(newer_release("v2026.12.02.01", "v2026.12.03.01"), Some("v2026.12.03.01"));
        assert_eq!(newer_release("v2026.12.02.01-7", "v2026.12.02.02"), Some("v2026.12.02.02"));
        assert_eq!(newer_release("v2026.12.02.01-7", "v2026.12.02.01"), None);
        assert_eq!(newer_release("v2026.12.02.01", "v2026.12.01.02"), None);
        assert_eq!(newer_release("bf4cc762", "v2026.12.03.01"), None);
        let json = r#"{"id":43032,"tag_name": "v2026.12.02.01","target_commitish":"bf4c"}"#;
        assert_eq!(tag_name(json), Some("v2026.12.02.01"));
        assert_eq!(tag_name("{}"), None);
        assert_eq!(tag_name(""), None);
    }

    /// #205: the PowerShell launcher takes play mode's defaults from `Nova play-defaults`;
    /// its own table must not set any of them to something else (the menu and `-More` still can).
    #[test]
    fn the_powershell_launcher_sets_no_play_default_differently() {
        let script = include_str!("../../../scripts/build-Nova.ps1");
        let table = &script[script.find("$settings = @{").unwrap()..];
        let table = &table[..table.find("\n}").unwrap()];
        for line in table.lines().filter(|l| !l.trim_start().starts_with('#')) {
            for part in line.split(';') {
                let Some((name, value)) = part.split_once('=') else { continue };
                let (name, value) = (name.trim(), value.trim().trim_matches('\''));
                if let Some((_, ours)) = SETTINGS.iter().find(|(n, _)| *n == name) {
                    assert_eq!(value, *ours, "scripts\\build-Nova.ps1 sets {name}={value}, play mode {name}={ours}");
                }
            }
        }
    }

    #[test]
    fn an_older_settings_file_loses_its_engine_switches_once() {
        let old = "# Saved\r\nNVRT_MENU_RES=1440\r\nNVRT_ALIAS_TARGETS=0\r\nNVRT_TEX_PARK=\r\nNVRT_AMBIENT=0.8\r\nNVRT_RELAY=2\r\nNVRT_TEXTURE_QUALITY=half\r\nNVRT_PANEL_SEE=25\r\nNVRT_UPDATE_CHECK=0\r\n";
        let (new, gone) = migrated(old).unwrap();
        assert_eq!(
            new,
            "# Saved\r\nNVRT_MENU_RES=1440\r\nNVRT_AMBIENT=0.8\r\nNVRT_TEXTURE_QUALITY=half\r\nNVRT_PANEL_SEE=25\r\nNVRT_UPDATE_CHECK=0\r\nNVRT_MENU_SETTINGS_VERSION=2\r\n"
        );
        assert_eq!(gone, ["NVRT_ALIAS_TARGETS=0", "NVRT_TEX_PARK=", "NVRT_RELAY=2"]);
        assert!(migrated(&new).is_none());
        // Set by hand again afterwards: the player's line stays.
        assert!(migrated(&format!("{new}NVRT_ALIAS_TARGETS=0\r\n")).is_none());
        // A file of version 1 (the test build's question) is asked once more: the rule is wider now.
        let (again, more) = migrated("NVRT_MENU_SETTINGS_VERSION=1\r\nNVRT_THIN=1\r\nNVRT_MENU_RT=off\r\n").unwrap();
        assert_eq!((again.as_str(), more), ("NVRT_MENU_RT=off\r\nNVRT_MENU_SETTINGS_VERSION=2\r\n", vec!["NVRT_THIN=1".to_owned()]));
        // Nothing to take out: only the version is added.
        let (plain, none) = migrated("NVRT_MENU_RES=1440\r\nNVRT_LOG=warn,nvrt_gpu::streamline=info\r\n").unwrap();
        assert_eq!(
            plain,
            "NVRT_MENU_RES=1440\r\nNVRT_LOG=warn,nvrt_gpu::streamline=info\r\nNVRT_MENU_SETTINGS_VERSION=2\r\n"
        );
        assert!(none.is_empty());
    }

    /// RAY TRACING goes to the card's ray tracing cores where it has them, unless the switch
    /// was given or `NVRT_RT_HARDWARE=0`; the card is asked only when it could apply.
    #[test]
    fn ray_tracing_takes_the_cards_cores_where_it_has_them() {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let mut s = map(&[("NVRT_BVH_BUILDER", "1")]);
        assert!(prefer_hardware_rt(&mut s, || true));
        assert_eq!(s.get("NVRT_HW_RT").map(String::as_str), Some("1"));

        let mut s = map(&[("NVRT_BVH_BUILDER", "1")]);
        assert!(!prefer_hardware_rt(&mut s, || false), "a card without DXR 1.1 keeps the shaders' walk");
        assert!(!s.contains_key("NVRT_HW_RT"));

        for given in [
            map(&[("NVRT_BVH_BUILDER", "1"), ("NVRT_HW_RT", "0")]),
            map(&[("NVRT_BVH_BUILDER", "1"), ("NVRT_RT_HARDWARE", "0")]),
            map(&[("NVRT_BVH_BUILDER", "0")]),
            map(&[]),
        ] {
            let mut s = given.clone();
            assert!(!prefer_hardware_rt(&mut s, || panic!("the card is not asked here")));
            assert_eq!(s, given);
        }
    }

    #[test]
    fn clearing_the_shader_cache_leaves_the_translated_title() {
        let cache = std::env::temp_dir().join(format!("Nova-clear-shaders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        for (file, bytes) in [("shaders/00/a.bin", 3), ("shaders/01/b.bin", 4), ("pipelines/known-pipelines.bin", 5), ("images/title.dll", 7)] {
            let path = cache.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![0u8; bytes]).unwrap();
        }
        assert_eq!(clear_shaders_in(&cache).unwrap(), 12);
        assert!(!cache.join("shaders").exists());
        assert!(!cache.join("pipelines").exists());
        assert!(cache.join("images/title.dll").is_file());
        // Again, with nothing left to clear.
        assert_eq!(clear_shaders_in(&cache).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn shaders_of_another_translator_are_deleted_once() {
        let cache = std::env::temp_dir().join(format!("Nova-stale-shaders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let put = |file: &str, bytes: usize| {
            let path = cache.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![0u8; bytes]).unwrap();
        };
        // A cache from before the mark: translated shaders and compiled host
        // pipeline artifacts are deleted; the title's pipeline book and
        // translated image stay so `preload` can rebuild host pipelines.
        put("shaders/00/a.bin", 4);
        put("pipelines/host-pipelines.bin", 6);
        put("pipelines/host-pipelines.next", 2);
        put("pipelines/host-pipelines.lock", 0);
        put("pipelines/host-pipelines.tmp-1", 3);
        put("pipelines/adapters/gpu0/host-pipelines.bin", 8);
        put("pipelines/warm-done.txt", 5);
        put("pipelines/warm-bad.txt", 1);
        let book = [
            "pipelines/known-pipelines.bin",
            "pipelines/known-shaders.bin",
            "pipelines/early-pipelines.txt",
            "pipelines/slow-pipelines.txt",
            "pipelines/static-samplers.txt",
        ];
        for file in book {
            put(file, 9);
        }
        put("images/title.dll", 7);
        assert_eq!(clear_stale_in(&cache, "new 1", false).unwrap(), Some(29));
        assert!(!cache.join("shaders").exists());
        for gone in [
            "pipelines/host-pipelines.bin",
            "pipelines/host-pipelines.next",
            "pipelines/host-pipelines.lock",
            "pipelines/host-pipelines.tmp-1",
            "pipelines/adapters",
            "pipelines/warm-done.txt",
            "pipelines/warm-bad.txt",
        ] {
            assert!(!cache.join(gone).exists(), "{gone} should be deleted");
        }
        for kept in book {
            assert!(cache.join(kept).is_file(), "{kept} should be kept");
        }
        assert!(cache.join("images/title.dll").is_file());
        // The same translator: what it made is kept.
        put("shaders/00/b.bin", 4);
        put("pipelines/adapters/gpu0/host-pipelines.bin", 8);
        assert_eq!(clear_stale_in(&cache, "new 1", false).unwrap(), None);
        assert!(cache.join("shaders/00/b.bin").is_file());
        assert!(cache.join("pipelines/adapters/gpu0/host-pipelines.bin").is_file());
        // Another one: deleted again, the pipeline book still kept, and the mark names it.
        assert_eq!(clear_stale_in(&cache, "newer 1", false).unwrap(), Some(12));
        for kept in book {
            assert!(cache.join(kept).is_file(), "{kept} should survive a second translator change");
        }
        assert_eq!(std::fs::read_to_string(cache.join(TRANSLATOR_MARK)).unwrap(), "newer 1");
        // Only the pipeline book present (no stale artifacts): nothing deleted, mark written.
        let _ = std::fs::remove_file(cache.join(TRANSLATOR_MARK));
        assert_eq!(clear_stale_in(&cache, "newest 1", false).unwrap(), None);
        assert_eq!(std::fs::read_to_string(cache.join(TRANSLATOR_MARK)).unwrap(), "newest 1");
        for kept in book {
            assert!(cache.join(kept).is_file());
        }
        // No cache yet: nothing to delete, the mark is written.
        let _ = std::fs::remove_dir_all(&cache);
        assert_eq!(clear_stale_in(&cache, "new 1", false).unwrap(), None);
        assert!(cache.join(TRANSLATOR_MARK).is_file());
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn done_marks_survive_a_translator_change_only_when_asked() {
        let cache = std::env::temp_dir().join(format!("Nova-keep-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let put = |file: &str| {
            let path = cache.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"0123456789abcdef name
").unwrap();
        };
        let all = ["shaders/00/a.bin", "pipelines/host-pipelines.bin", "pipelines/warm-bad.txt", "pipelines/warm-done.txt"];
        for file in all {
            put(file);
        }
        // Kept: the mark. Everything else of another translator goes as before.
        assert!(clear_stale_in(&cache, "new 1", true).unwrap().is_some());
        assert!(cache.join("pipelines/warm-done.txt").is_file());
        for gone in ["shaders", "pipelines/host-pipelines.bin", "pipelines/warm-bad.txt"] {
            assert!(!cache.join(gone).exists(), "{gone}");
        }
        // Off: deleted, exactly as on main.
        for file in all {
            put(file);
        }
        assert!(clear_stale_in(&cache, "newer 1", false).unwrap().is_some());
        assert!(!cache.join("pipelines/warm-done.txt").exists());
        let _ = std::fs::remove_dir_all(&cache);
        // The switch is off by default and never with shared marks.
        assert!(!keeps_marks(false, false));
        assert!(keeps_marks(true, false));
        assert!(!keeps_marks(true, true));
        assert!(stale_switch("NVRT_PRELOAD") && !stale_switch(KEEP_MARKS));
    }

    #[test]
    fn an_unsuccessful_preload_is_retried_on_the_next_start() {
        use std::os::windows::process::ExitStatusExt;
        use std::process::ExitStatus;

        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("launcher");
        std::fs::write(&program, b"test launcher").unwrap();
        let mark = warmup_mark(dir.path(), &program).unwrap();
        assert!(!mark.exists());

        finish_preload(Err(std::io::ErrorKind::NotFound.into()), Some(&mark), 0.0);
        assert_eq!(warmup_mark(dir.path(), &program).as_deref(), Some(mark.as_path()));

        finish_preload(Ok(ExitStatus::from_raw(1)), Some(&mark), 0.0);
        assert_eq!(warmup_mark(dir.path(), &program).as_deref(), Some(mark.as_path()));

        finish_preload(Ok(ExitStatus::from_raw(0)), Some(&mark), 0.0);
        assert!(mark.is_file());
        assert!(warmup_mark(dir.path(), &program).is_none());
    }

    #[test]
    fn shared_preload_mark_is_by_content_not_by_exe() {
        let home = Path::new("h");
        let a = shared_mark_in(home, "t1", "card", 7);
        assert_eq!(a, shared_mark_in(home, "t1", "card", 7));
        assert_ne!(a, shared_mark_in(home, "t2", "card", 7), "translator");
        assert_ne!(a, shared_mark_in(home, "t1", "card2", 7), "card");
        assert_ne!(a, shared_mark_in(home, "t1", "card", 8), "driver");
        assert!(a.starts_with("h/warmed") || a.starts_with(r"h\warmed"));
    }

    #[test]
    fn two_exes_share_the_window_mark_only_when_asked() {
        use std::os::windows::process::ExitStatusExt;
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one.exe"), dir.path().join("two.exe"));
        std::fs::write(&one, b"build one").unwrap();
        std::fs::write(&two, b"build two").unwrap();
        let shared = shared_mark_in(dir.path(), "t", "card", 1);
        // Off: each exe has its own mark.
        assert_ne!(window_mark(dir.path(), &one, None), window_mark(dir.path(), &two, None));
        // On: both wait for the same mark; once one preload wrote it, neither opens the window.
        assert_eq!(window_mark(dir.path(), &one, Some(&shared)), Some(shared.clone()));
        assert_eq!(window_mark(dir.path(), &two, Some(&shared)), Some(shared.clone()));
        finish_preload(Ok(std::process::ExitStatus::from_raw(0)), Some(&shared), 0.0);
        assert!(window_mark(dir.path(), &one, Some(&shared)).is_none());
        assert!(window_mark(dir.path(), &two, Some(&shared)).is_none());
        // Off again: the exe's own mark is still missing.
        assert!(window_mark(dir.path(), &two, None).is_some());
    }

    #[test]
    fn shared_marks_follow_the_setting() {
        let on = BTreeMap::from([("NVRT_WARM_SHARED".to_owned(), "1".to_owned())]);
        let off = BTreeMap::from([("NVRT_WARM_SHARED".to_owned(), "0".to_owned())]);
        assert!(shared_marks(&on));
        assert!(!shared_marks(&off));
        // Not in the settings: the environment's value is cleared by `prepare`, so it counts for nothing.
        assert!(!shared_marks(&BTreeMap::new()));
    }

    #[test]
    fn a_record_that_saw_the_end_writes_the_mark_and_another_opens_the_window() {
        use crate::preload_resume::{Left, Partial, Resume, path_for, read, write};
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("warmed").join("0123456789abcdef");
        assert_eq!(resumed_from_record(&mark), None);

        let stopped = Partial { step: 2, done: 100, total: 400, finished: false };
        write(&mark, &stopped).unwrap();
        assert_eq!(resumed_from_record(&mark), Some(Resume::Open(Some(Left { count: 300, files: false }))));
        assert!(!mark.exists());
        assert_eq!(read(&mark), Some(stopped));

        write(&mark, &Partial { step: 3, done: 5, total: 5, finished: true }).unwrap();
        assert_eq!(resumed_from_record(&mark), Some(Resume::Finished));
        assert!(mark.is_file());
        assert!(!path_for(&mark).exists());
    }

    #[test]
    fn the_not_preloaded_warning_is_not_said_for_a_finished_record() {
        use crate::preload_resume::{Partial, write};
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("warmed").join("0123456789abcdef");
        assert!(says_not_preloaded(&mark, true), "no record");
        assert!(says_not_preloaded(&mark, false));

        write(&mark, &Partial { step: 2, done: 100, total: 400, finished: false }).unwrap();
        assert!(says_not_preloaded(&mark, true), "unfinished record");

        write(&mark, &Partial { step: 3, done: 5, total: 5, finished: true }).unwrap();
        assert!(!says_not_preloaded(&mark, true), "finished record");
        assert!(says_not_preloaded(&mark, false), "switch off: as on main");
        assert!(crate::preload_resume::path_for(&mark).exists(), "nothing was written or cleared");
    }

    #[test]
    fn a_preload_from_a_shell_writes_the_mark_the_next_start_waits_for() {
        // `record_preload` writes `done_mark`, which `prepare` also takes its mark from: with
        // NVRT_WARM_SHARED the content mark, without it the exe's. Either way the window's
        // mark is there afterwards.
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("nova.exe");
        std::fs::write(&program, b"one build").unwrap();
        let shared = shared_mark_in(dir.path(), "t", "card", 1);

        assert_eq!(done_mark(dir.path(), &program, Some(shared.clone())), Some(shared.clone()));
        write_mark(&done_mark(dir.path(), &program, Some(shared.clone())).unwrap());
        assert!(window_mark(dir.path(), &program, Some(&shared)).is_none(), "shared on");
        assert!(window_mark(dir.path(), &program, None).is_some(), "its own mark is a separate one");

        assert_eq!(done_mark(dir.path(), &program, None), mark_path(dir.path(), &program));
        write_mark(&done_mark(dir.path(), &program, None).unwrap());
        assert!(window_mark(dir.path(), &program, None).is_none(), "shared off");
    }

    #[test]
    fn only_the_title_folder_is_the_whole_title() {
        let dir = tempfile::tempdir().unwrap();
        let title = dir.path().join("game");
        let sub = title.join("data");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(title.join("title.exe"), pe_with_section(b".xbld")).unwrap();
        let other = dir.path().join("configured");
        std::fs::create_dir_all(&other).unwrap();

        assert!(title_folder_in(&title, None), "the folder of the game's executable");
        assert!(!title_folder_in(&sub, None), "a subfolder of it");
        assert!(!title_folder_in(&title.join("title.exe"), None), "a file");
        assert!(title_folder_in(&other, Some(&other)), "the configured game_dir");
        assert!(title_folder_in(&other.join("."), Some(&other)), "the same folder written another way");
        assert!(!title_folder_in(&other, Some(&title)), "another folder than the configured one");
    }

    #[test]
    fn a_preload_mark_can_be_written_twice() {
        // The preload window's `Nova preload --all` records it, then the start that opened the
        // window records it again: the second write keeps it.
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("launcher");
        std::fs::write(&program, b"test launcher").unwrap();
        let mark = mark_path(dir.path(), &program).unwrap();
        assert!(!mark.parent().unwrap().exists());

        write_mark(&mark);
        assert!(warmup_mark(dir.path(), &program).is_none());
        write_mark(&mark);
        assert!(mark.is_file());
        assert!(warmup_mark(dir.path(), &program).is_none());
    }

    /// The default bindings are written where there is no file, and a file that is there is
    /// kept as it is, whatever it holds: also an empty one, and a folder of that name.
    #[test]
    fn the_default_bindings_are_never_written_over_a_file_that_is_there() {
        let home = std::env::temp_dir().join(format!("Nova-default-bindings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join("bindings.ini");
        default_bindings(&file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MNK_BINDINGS);
        for own in ["Y = E\nSensitivity = 0.3\n", ""] {
            std::fs::write(&file, own).unwrap();
            default_bindings(&file).expect("a file already there is not an error");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), own);
        }
        // no folder to write in: an error, and nothing made
        let nowhere = home.join("gone").join("bindings.ini");
        assert!(default_bindings(&nowhere).is_err());
        assert!(!nowhere.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    fn options() -> Play {
        Play {
            exe: None,
            series_s: false,
            res: "1440".to_owned(),
            dlss: "quality".to_owned(),
            framegen: None,
            framegen_ready: false,
            no_framegen_ready: false,
            fg_type: "auto".to_owned(),
            reflex: "off".to_owned(),
            fps: 1000,
            more: Vec::new(),
            preload: false,
        }
    }

    /// The clearing takes every `NVRT_...` variable however it is
    /// cased, and leaves the kept paths: Windows reads the names without
    /// case, so `nvrt_framegen` would answer a `NVRT_FRAMEGEN`
    /// lookup and survive the settings.
    #[test]
    fn a_differently_cased_nvrt_leftover_is_cleared_too() {
        let names = [
            "nvrt_framegen",
            "Nvrt_Fps",
            "NVRT_GAME_DIR",
            "OTHER_NVRT",
            "nvrt_lowercase",
        ];
        let gone = leftovers(names.into_iter().map(String::from));
        assert_eq!(
            gone,
            ["nvrt_framegen", "Nvrt_Fps", "nvrt_lowercase"]
        );
    }

    #[test]
    fn restart_arguments_keep_the_title_path_out_of_powershell_source() {
        let launcher = Path::new(r"C:\Player’s files\nova.exe");
        let title = Path::new(r"D:\Jeux 雪\Player's game.exe");
        let mut settings = BTreeMap::new();
        for (ready, disabled) in [(false, false), (true, false), (true, true)] {
            let o = Play {
                framegen_ready: ready,
                no_framegen_ready: disabled,
                ..options()
            };
            set_restart(&mut settings, launcher, title, &o);
            assert_eq!(Path::new(&settings["NVRT_MENU_PLAY"]), launcher);
            assert_eq!(Path::new(&settings["NVRT_MENU_EXE"]), title);
            assert_eq!(
                Path::new(&settings["NVRT_MENU_CWD"]),
                std::env::current_dir().unwrap()
            );
            let args = &settings["NVRT_MENU_ARGS"];
            assert!(args.starts_with("play $env:NVRT_MENU_EXE "));
            assert_eq!(
                args.split_whitespace().any(|arg| arg == "--framegen-ready"),
                ready && !disabled
            );
        }
    }

    #[test]
    fn a_restart_keeps_the_options_of_the_command_line() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Line {
            #[command(flatten)]
            play: Play,
        }
        let first = [
            "x", "--series-s", "--dlss", "performance", "--framegen", "2", "--fg-type", "dlss", "--set", "NVRT_MFG_UNLOCKER=1", "--set",
            "NVRT_X=a b's", "--preload",
        ];
        let o = Line::try_parse_from(first).unwrap().play;
        let args = restart_args(&o);
        assert_eq!(
            args,
            r"play $env:NVRT_MENU_EXE --series-s --res '1440' --dlss 'performance' --framegen 2 --fg-type 'dlss' --fps 1000 --set 'NVRT_MFG_UNLOCKER=1' --set 'NVRT_X=a b''s'"
        );
        // Read back as PowerShell reads it: the same options again, and no preload.
        let mut words: Vec<String> = Vec::new();
        let (mut word, mut open, mut chars) = (String::new(), false, args.chars().peekable());
        while let Some(c) = chars.next() {
            match c {
                '\'' if open && chars.peek() == Some(&'\'') => {
                    word.push('\'');
                    chars.next();
                }
                '\'' => open = !open,
                ' ' if !open => words.push(std::mem::take(&mut word)),
                _ => word.push(c),
            }
        }
        words.push(word);
        assert_eq!(words[1], "$env:NVRT_MENU_EXE");
        let again = Line::try_parse_from(std::iter::once("x".to_owned()).chain(words.into_iter().skip(2))).unwrap().play;
        assert_eq!(restart_args(&again), args);
        assert!(o.preload && !again.preload);
        let plain = Line::try_parse_from(["x"]).unwrap().play;
        assert_eq!(
            restart_args(&plain),
            r"play $env:NVRT_MENU_EXE --res '1440' --dlss 'quality' --fg-type 'auto' --fps 1000"
        );
    }

    fn pe_with_section(name: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; 1024];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        image[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
        let table = 0x80 + 24 + 0xf0;
        image[table..table + name.len()].copy_from_slice(name);
        image
    }

    #[test]
    fn the_title_is_found_by_its_xbox_section_not_its_name() {
        let dir = std::env::temp_dir().join(format!("Nova-find-title-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(find_title(&dir), None);
        std::fs::write(dir.join("tool.exe"), pe_with_section(b".text")).unwrap();
        std::fs::write(dir.join("notes.txt"), pe_with_section(b".xbld")).unwrap();
        assert_eq!(find_title(&dir), None, "a PC program and a non-.exe are not the title");
        std::fs::write(dir.join("Anything.EXE"), pe_with_section(b".xbld")).unwrap();
        assert_eq!(find_title(&dir), Some(dir.join("Anything.EXE")));
        let mut bigger = pe_with_section(b".xbld");
        bigger.resize(4096, 0);
        std::fs::write(dir.join("second.exe"), bigger).unwrap();
        assert_eq!(find_title(&dir), Some(dir.join("second.exe")), "the largest Xbox build wins");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_verbatim_prefix_goes_and_a_share_keeps_its_server() {
        let plain = |p: &str| without_verbatim_prefix(Path::new(p));
        assert_eq!(
            plain(r"\\?\C:\Games\Title\title.exe"),
            Path::new(r"C:\Games\Title\title.exe")
        );
        // What `canonicalize` gives a title on a network share or mapped drive: still a share.
        assert_eq!(
            plain(r"\\?\UNC\nas\games\Title\title.exe"),
            Path::new(r"\\nas\games\Title\title.exe")
        );
        assert_eq!(
            plain(r"D:\dump\title.exe"),
            Path::new(r"D:\dump\title.exe")
        );
    }

    /// #263: a second start from the same Nova folder is refused; another folder runs.
    #[cfg(windows)]
    #[test]
    fn one_game_runs_per_nova_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let first = one_at_a_time_in(tmp.path(), false).unwrap();
        assert!(first.is_some());
        let second = std::thread::scope(|s| s.spawn(|| one_at_a_time_in(tmp.path(), false).map(|m| m.is_some())).join().unwrap());
        assert!(second.unwrap_err().to_string().contains("already running"));
        let other = tmp.path().join("other");
        assert!(one_at_a_time_in(&other, false).unwrap().is_some());
        drop(first);
        let again = std::thread::scope(|s| s.spawn(|| one_at_a_time_in(tmp.path(), false).map(|m| m.is_some())).join().unwrap());
        assert!(again.unwrap(), "free once the first has ended");
    }

    #[test]
    fn play_keeps_the_storage_paths_when_resetting_switches() {
        for name in ["NVRT_HOME", "NVRT_Home", "NVRT_CACHE_DIR", "NVRT_DATA_DIR"] {
            assert!(!stale_switch(name), "{name}");
        }
        assert!(!stale_switch("NVRT_KEEP_OLD_SHADERS"));
        assert!(!stale_switch("Nova_Keep_Old_Shaders"));
        assert!(stale_switch("NVRT_PRELOAD"));
        assert!(stale_switch("NVRT_LOG_FILE"));
    }

    #[test]
    fn a_plain_start_is_the_launchers() {
        let dir = Path::new(r"C:\nvidia");
        let (s, series_s) = settings(&options(), &[], Some(dir));
        assert!(!series_s);
        for (k, v) in SETTINGS {
            assert_eq!(s.get(*k).map(String::as_str), Some(*v), "{k}");
        }
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!(get("NVRT_NATIVE_1440P"), Some("1"));
        assert_eq!((get("NVRT_DLSS"), get("NVRT_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!(get("NVRT_STREAMLINE_DIR"), Some(r"C:\nvidia"));
        // frame generation off and not made ready: no swap chain of Streamline's, no memory held back
        assert!(!s.contains_key("NVRT_FRAMEGEN") && !s.contains_key("NVRT_FRAMEGEN_X"));
        assert!(!s.contains_key("NVRT_FSR_FRAMEGEN") && !s.contains_key("NVRT_TEXTURE_ROOM_PERCENT"));
        // ready, off, with a little memory held back for it, when asked
        let mut o = options();
        o.framegen_ready = true;
        let (s, _) = settings(&o, &[], Some(dir));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("NVRT_FRAMEGEN"), get("NVRT_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("NVRT_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("NVRT_FRAMEGEN_ROOM_RESERVE"), Some("1"));
        assert_eq!(get("NVRT_FRAME_INTERVAL_US"), Some("1000"));
        assert_eq!((get("NVRT_MENU_DLSS"), get("NVRT_MENU_FRAMEGEN")), (Some("quality"), Some("0")));
        assert_eq!((get("NVRT_MENU_CONSOLE"), get("NVRT_MENU_FPS")), (Some("series-x"), Some("1000")));
    }

    #[test]
    fn a_book_without_made_pipelines_is_preloaded() {
        let dir = std::env::temp_dir().join(format!("Nova-needs-pipelines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("adapters/gpu0")).unwrap();
        // No book: nothing to make.
        assert!(!needs_pipelines(&dir));
        std::fs::write(dir.join("known-pipelines.bin"), [1u8; 8]).unwrap();
        assert!(needs_pipelines(&dir));
        std::fs::write(dir.join("adapters/gpu0/host-pipelines.bin"), [1u8; 8]).unwrap();
        assert!(!needs_pipelines(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ultra_performance_overrides_every_row() {
        let menu = parse_menu(
            "NVRT_MENU_CONSOLE=series-x
NVRT_MENU_S_RES=720
NVRT_HW_RT=1
NVRT_AMBIENT=1
NVRT_LEAVE_OUT=
NVRT_MENU_ULTRA=1
",
        );
        let (s, series_s) = settings(&options(), &menu, Some(Path::new("sdk")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(series_s);
        assert_eq!(get("NVRT_DLSS_MODE"), Some("performance"));
        assert_eq!(get("NVRT_MENU_S_RES"), Some("540"));
        for k in ULTRA_OFF {
            assert!(!s.contains_key(*k), "{k} still set");
        }
        assert_eq!(get("NVRT_LEAVE_OUT"), Some(ULTRA_LEAVE_OUT));
        assert_eq!((get("NVRT_VRAM_BUDGET_MB"), get("NVRT_MEMORY_CARD_MB")), (Some("6144"), Some("1536")));
        assert_eq!(get("NVRT_MENU_ULTRA"), Some("1"));
        // Off, the rows count again.
        let (s, series_s) = settings(&options(), &parse_menu("NVRT_MENU_ULTRA=0
"), None);
        assert!(!series_s && !s.contains_key("NVRT_VRAM_BUDGET_MB"));
        assert_eq!(s.get("NVRT_MENU_ULTRA").map(String::as_str), Some("0"));
    }

    #[test]
    fn ultra_performance_honours_the_saved_video_memory_limit() {
        let run = |limit: &str, cli_limit: Option<&str>| {
            let menu = parse_menu(&format!("NVRT_MENU_PRESET=ultra\n{limit}"));
            let mut opts = options();
            if let Some(value) = cli_limit {
                opts.more.push(format!("NVRT_VRAM_BUDGET_MB={value}"));
            }
            settings(&opts, &menu, Some(Path::new("sdk"))).0
        };
        let limit = "NVRT_VRAM_BUDGET_MB";
        let default = run("", None);
        assert_eq!(default.get(limit).map(String::as_str), Some("6144"));
        let auto = run("NVRT_VRAM_BUDGET_MB=\n", None);
        assert!(!auto.contains_key(limit));
        assert_eq!(auto.get("NVRT_MEMORY_CARD_MB").map(String::as_str), Some("1536"));
        let saved = run("NVRT_VRAM_BUDGET_MB=8192\n", None);
        assert_eq!(saved.get(limit).map(String::as_str), Some("8192"));
        let cli = run("NVRT_VRAM_BUDGET_MB=\n", Some("10240"));
        assert_eq!(cli.get(limit).map(String::as_str), Some("10240"));
    }

    #[test]
    fn presets_and_the_one_ray_tracing_row() {
        let run = |text: &str| settings(&options(), &parse_menu(text), Some(Path::new("sdk"))).0;
        let get = |s: &BTreeMap<String, String>, k: &str| s.get(k).cloned();
        // The preset row: ultra is ULTRA PERFORMANCE; a saved preset wins over an older ULTRA line.
        let s = run("NVRT_MENU_PRESET=ultra\r\n");
        assert_eq!(get(&s, "NVRT_VRAM_BUDGET_MB").as_deref(), Some("6144"));
        assert_eq!(get(&s, "NVRT_MENU_PRESET").as_deref(), Some("ultra"));
        let s = run("NVRT_MENU_ULTRA=1\r\nNVRT_MENU_PRESET=max\r\n");
        assert_eq!((get(&s, "NVRT_VRAM_BUDGET_MB"), get(&s, "NVRT_MENU_PRESET").as_deref()), (None, Some("max")));
        assert_eq!(get(&run("NVRT_MENU_ULTRA=1\r\n"), "NVRT_MENU_PRESET").as_deref(), Some("ultra"));
        assert_eq!(get(&run(""), "NVRT_MENU_PRESET").as_deref(), Some("custom"));
        // RAY TRACING: one of the two switches, never both, over the older lines.
        let s = run("NVRT_HW_RT=1\r\nNVRT_MENU_RT=software\r\n");
        assert_eq!((get(&s, "NVRT_BVH_BUILDER").as_deref(), get(&s, "NVRT_HW_RT")), (Some("1"), None));
        let s = run("NVRT_BVH_BUILDER=1\r\nNVRT_MENU_RT=hardware\r\n");
        assert_eq!((get(&s, "NVRT_BVH_BUILDER"), get(&s, "NVRT_HW_RT").as_deref()), (None, Some("1")));
        let s = run("NVRT_BVH_BUILDER=1\r\nNVRT_MENU_RT=off\r\n");
        assert_eq!((get(&s, "NVRT_BVH_BUILDER"), get(&s, "NVRT_HW_RT")), (None, None));
        // Not saved: an older file's line stands, and the row shows it.
        assert_eq!(get(&run("NVRT_HW_RT=1\r\n"), "NVRT_MENU_RT").as_deref(), Some("hardware"));
        assert_eq!(get(&run("NVRT_BVH_BUILDER=1\r\n"), "NVRT_MENU_RT").as_deref(), Some("software"));
        assert_eq!(get(&run(""), "NVRT_MENU_RT").as_deref(), Some("off"));
    }

    #[test]
    fn the_aspect_ratio_is_a_series_x_choice() {
        let run = |text: &str| settings(&options(), &parse_menu(text), Some(Path::new("sdk"))).0;
        let x = run("NVRT_MENU_CONSOLE=series-x\r\nNVRT_ASPECT=21:9\r\n");
        assert_eq!(x.get("NVRT_ASPECT").map(String::as_str), Some("21:9"));
        // Left from Series X: not used on Series S (its UI pool is sized for 16:9).
        let s = run("NVRT_MENU_CONSOLE=series-s\r\nNVRT_MENU_S_OUT=1440\r\nNVRT_ASPECT=21:9\r\n");
        assert!(!s.contains_key("NVRT_ASPECT"));
        assert!(SAFE_START_LEAVES_OUT.contains(&"NVRT_ASPECT"));
    }

    #[test]
    fn exact_programs_follow_ray_tracing() {
        let run = |text: &str, more: &[&str]| {
            let mut o = options();
            o.more = more.iter().map(|m| (*m).to_owned()).collect();
            settings(&o, &parse_menu(text), Some(Path::new("sdk"))).0
        };
        let exact = |s: &BTreeMap<String, String>| s.get("NVRT_EXACT64").cloned();
        assert_eq!(exact(&run("", &[])).as_deref(), Some(EXACT64_NO_RT));
        assert_eq!(exact(&run("NVRT_MENU_RT=off\r\n", &[])).as_deref(), Some(EXACT64_NO_RT));
        assert_eq!(exact(&run("NVRT_MENU_RT=software\r\n", &[])).as_deref(), Some(EXACT64_RT));
        assert_eq!(exact(&run("NVRT_MENU_RT=hardware\r\n", &[])).as_deref(), Some(EXACT64_RT));
        assert_eq!(exact(&run("", &["NVRT_HW_RT=1"])).as_deref(), Some(EXACT64_RT));
        // Set by hand, it stays.
        assert_eq!(exact(&run("NVRT_MENU_RT=hardware\r\n", &["NVRT_EXACT64=71883e40"])).as_deref(), Some("71883e40"));
        assert_eq!(exact(&run("", &["NVRT_EXACT64=1"])).as_deref(), Some("1"));
    }

    #[test]
    fn without_nvidias_files_there_is_no_dlss() {
        let (s, _) = settings(&options(), &[], None);
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(!s.contains_key("NVRT_DLSS") && !s.contains_key("NVRT_FRAMEGEN"));
        assert_eq!(get("NVRT_MENU_DLSS"), Some("off"));
        // nor FSR 3 frame generation, off and not made ready
        assert!(!s.contains_key("NVRT_FSR_FRAMEGEN") && !s.contains_key("NVRT_FRAMEGEN_X"));
        assert!(!s.contains_key("NVRT_TEXTURE_ROOM_PERCENT"));
        assert_eq!(get("NVRT_MENU_FG_TYPE"), Some("auto"));
        // nor when asked: made ready without DLSS, the title's own FidelityFX check stopped the
        // game (#331, #459)
        let mut o = options();
        o.framegen_ready = true;
        let (s, _) = settings(&o, &[], None);
        assert!(!s.contains_key("NVRT_FSR_FRAMEGEN") && !s.contains_key("NVRT_FRAMEGEN_X"));
    }

    #[test]
    fn quote_marks_around_a_settings_value_are_not_part_of_it() {
        let quoted = parse_menu("NVRT_HEAP_TWIN=0'\nNVRT_A=\"1\"\nNVRT_B=`x y`\nNVRT_C=C:\\a b\n");
        assert_eq!(
            quoted,
            [("NVRT_HEAP_TWIN", "0"), ("NVRT_A", "1"), ("NVRT_B", "x y"), ("NVRT_C", "C:\\a b")]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
        );
    }

    #[test]
    fn saved_dlss_is_shown_even_when_the_download_failed() {
        let mut o = options();
        o.dlss = "off".into();
        let menu = parse_menu("NVRT_MENU_DLSS=quality\r\nNVRT_MENU_DLSS=balanced\r\n");
        let (missing, _) = settings(&o, &menu, None);
        assert_eq!(missing["NVRT_MENU_DLSS"], "balanced");
        assert!(!missing.contains_key("NVRT_DLSS"));
        assert!(!missing.contains_key("NVRT_DLSS_MODE"));
        let (installed, _) = settings(&o, &menu, Some(Path::new("sdk")));
        assert_eq!(installed["NVRT_DLSS_MODE"], "balanced");
        assert_eq!(installed["NVRT_DLSS"], "1");
    }

    #[test]
    fn experimental_fsr4_uses_pc_upscaling_without_streamline() {
        let mut options = options();
        options.fg_type = "fsr4".to_owned();
        options.framegen = Some(2);
        let (settings, _) = settings(&options, &[], None);
        assert_eq!(settings["NVRT_PC_FSR"], "1");
        assert_eq!(settings["NVRT_FSR_FRAMEGEN"], "4");
        assert_eq!(settings["NVRT_DLSS_MODE"], "quality");
        assert_eq!(settings["NVRT_MENU_FRAMEGEN"], "2");
        assert!(!settings.contains_key("NVRT_DLSS"));
        assert!(!settings.contains_key("NVRT_FRAMEGEN"));
    }

    #[test]
    fn what_dlss_off_turns_off_is_said() {
        let note = |o: &Play, menu: &str, dir: Option<&Path>| settings(o, &parse_menu(menu), dir).0.remove(NO_DLSS_NOTE);
        let mut o = options();
        assert_eq!(note(&o, "", None), None);
        (o.series_s, o.framegen, o.dlss) = (true, Some(2), "performance".to_owned());
        let said = note(&o, "", None).unwrap();
        assert!(said.contains("FRAME GEN OFF") && said.contains("SERIES S PICTURE"), "{said}");
        assert_eq!(note(&o, "", Some(Path::new("x"))), None);
        // DLSS off chosen, at the game's own 720: only frame generation is lost
        let said = note(&o, "NVRT_MENU_DLSS=off\r\nNVRT_MENU_S_RES=720\r\n", Some(Path::new("x"))).unwrap();
        assert!(said.contains("FRAME GEN OFF") && !said.contains("SERIES S PICTURE"), "{said}");
        // FG TYPE FSR 4 upscales without DLSS and keeps its frame generation
        let mut o = options();
        (o.fg_type, o.framegen) = ("fsr4".to_owned(), Some(2));
        assert_eq!(note(&o, "", None), None);
    }

    #[test]
    fn fsr_chosen_leaves_dlss_frame_generation_unasked() {
        let mut o = options();
        o.framegen = Some(3);
        let menu = parse_menu("NVRT_MENU_FG_TYPE=fsr\r\n");
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("NVRT_DLSS"), get("NVRT_FRAMEGEN")), (Some("1"), None));
        assert_eq!((get("NVRT_FSR_FRAMEGEN"), get("NVRT_FRAMEGEN_X")), (Some("1"), Some("3")));
        assert_eq!((get("NVRT_MENU_FG_TYPE"), get("NVRT_MENU_FRAMEGEN")), (Some("fsr"), Some("3")));
        // dlss: no FSR 3
        o.fg_type = "dlss".to_owned();
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        assert_eq!((s.get("NVRT_FRAMEGEN").map(String::as_str), s.get("NVRT_FSR_FRAMEGEN")), (Some("1"), None));
    }

    #[test]
    fn dlaa_at_4k_makes_room_for_the_full_scene() {
        let mut o = options();
        (o.res, o.dlss) = ("4k".to_owned(), "dlaa".to_owned());
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("NVRT_RT_HEAP_MB"), get("NVRT_SCENE_POOL_MB")), (Some("8000"), Some("1600")));
        assert_eq!(get("NVRT_NATIVE_SIZE"), None);
        // Not at 1440p, not with another mode, not on Series S.
        for (res, dlss, series_s) in [("1440", "dlaa", false), ("4k", "quality", false), ("4k", "dlaa", true)] {
            let mut o = options();
            (o.res, o.dlss, o.series_s) = (res.to_owned(), dlss.to_owned(), series_s);
            let (s, _) = settings(&o, &[], Some(Path::new("x")));
            assert!(!s.contains_key("NVRT_RT_HEAP_MB") && !s.contains_key("NVRT_NATIVE_SIZE"), "{res} {dlss} {series_s}");
        }
    }

    #[test]
    fn dlaa_does_not_enable_fsr_frame_generation() {
        // DLAA runs at native resolution (scale 1.0), not upscaling; FSR 3 frame generation
        // crashes without DLSS upscaling (0x80000003 at +0x2219650, #663).
        let mut o = options();
        o.dlss = "dlaa".to_owned();
        o.framegen = Some(3);
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!(get("NVRT_DLSS"), Some("1"));
        assert_eq!(get("NVRT_DLSS_MODE"), Some("dlaa"));
        // FSR 3 must not be set: DLAA is not upscaling
        assert!(!s.contains_key("NVRT_FSR_FRAMEGEN"));
        // DLSS frame generation itself is fine with DLAA
        assert_eq!(get("NVRT_FRAMEGEN"), Some("1"));
    }

    #[test]
    fn the_saved_framegen_choice_takes_precedence_over_a_legacy_factor() {
        let sdk = Some(Path::new("sdk"));
        let mut opts = options();
        opts.framegen_ready = true;
        for (text, expected) in [
            ("NVRT_MENU_FRAMEGEN=2\nNVRT_FRAMEGEN_X=4\n", "2"),
            ("NVRT_MENU_FRAMEGEN=0\nNVRT_FRAMEGEN_X=4\n", "0"),
            ("NVRT_FRAMEGEN_X=4\n", "4"),
        ] {
            let (settings, _) = settings(&opts, &parse_menu(text), sdk);
            assert_eq!(settings["NVRT_FRAMEGEN_X"], expected);
        }
        let menu = parse_menu("NVRT_MENU_FRAMEGEN=2\nNVRT_FRAMEGEN_X=4\n");
        for key in ["NVRT_FRAMEGEN_X", "NVRT_FRAMEGEN_X"] {
            opts.more = vec![format!("{key}=5")];
            let (settings, _) = settings(&opts, &menu, sdk);
            assert_eq!(settings["NVRT_FRAMEGEN_X"], "5");
        }
        opts.more.clear();
        opts.fg_type = "fsr4".to_owned();
        let (settings, _) = settings(&opts, &menu, None);
        assert_eq!(settings["NVRT_FRAMEGEN_X"], "2");
    }

    /// A blanked NVRT_THIN does not turn DLSS frame generation off: it needs the line.
    #[test]
    fn frame_gen_keeps_the_line_of_submissions() {
        let menu = parse_menu("NVRT_MENU_FRAMEGEN=2
NVRT_MENU_FG_TYPE=dlss
NVRT_MENU_DLSS=performance
NVRT_THIN=
");
        let (s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert_eq!(s.get("NVRT_FRAMEGEN").map(String::as_str), Some("1"));
        assert_eq!(s.get("NVRT_THIN").map(String::as_str), Some("1"));
        // Without frame generation the blank stands.
        let menu = parse_menu("NVRT_MENU_FRAMEGEN=0
NVRT_THIN=
");
        let (s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert_eq!(s.get("NVRT_THIN"), None);
    }

    /// A player's own `NVRT_TEX_PARK_LESS_SETTLE=0` in the settings file wins over the
    /// launcher's frame generation default (players asked how to turn it off, 2026-12-03).
    #[test]
    fn auto_and_fsr_3_are_fsr_4_on_amd_cards_that_run_it() {
        assert!(amd_takes_fsr4("auto") && amd_takes_fsr4("fsr"));
        assert!(!amd_takes_fsr4("fsr4") && !amd_takes_fsr4("dlss"));
    }

    #[test]
    fn the_glass_prepass_is_added_to_a_leave_out_list_once() {
        assert_eq!(with_left_out("", AMD_GLASS_PREPASS), "cad3ecfdcdcf2a7d");
        assert_eq!(with_left_out("02384a60fda6f2d0,731a39171b568298", AMD_GLASS_PREPASS), "02384a60fda6f2d0,731a39171b568298,cad3ecfdcdcf2a7d");
        assert_eq!(with_left_out("a,CAD3ECFDCDCF2A7D", AMD_GLASS_PREPASS), "a,CAD3ECFDCDCF2A7D");
        assert_eq!(with_left_out("a,", AMD_GLASS_PREPASS), "a,cad3ecfdcdcf2a7d");
    }

    #[test]
    fn a_saved_settle_off_beats_the_frame_generation_default() {
        let menu = parse_menu("NVRT_MENU_FRAMEGEN=2
NVRT_MENU_DLSS=quality
NVRT_TEX_PARK_LESS_SETTLE=0
");
        let (s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert_eq!(s.get("NVRT_FRAMEGEN").map(String::as_str), Some("1"));
        assert_eq!(s.get("NVRT_TEX_PARK_LESS_SETTLE").map(String::as_str), Some("0"));
    }

    #[test]
    fn what_the_menu_saved_goes_over_the_options() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nNVRT_MENU_FRAMEGEN=6\r\nNVRT_MENU_CONSOLE=series-s\r\n\
             NVRT_MENU_DLSS=performance\r\nNVRT_MENU_FPS=60\r\nNVRT_BVH_BUILDER=\r\n\
             NVRT_AMBIENT=0.5\r\nNVRT_EARLY_DEPTH=\r\nnot a setting=1\r\n",
        );
        let (s, series_s) = settings(&options(), &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(series_s);
        // the Series S profile has no picture size of its own
        assert_eq!(get("NVRT_NATIVE_1440P"), None);
        assert_eq!((get("NVRT_DLSS_MODE"), get("NVRT_FRAMEGEN_X")), (Some("performance"), Some("6")));
        assert_eq!(get("NVRT_TEXTURE_ROOM_PERCENT"), Some("80"));
        assert_eq!(get("NVRT_TEX_PARK_LESS_SETTLE"), Some("1"));
        assert_eq!(get("NVRT_FRAME_INTERVAL_US"), Some("16667"));
        // a switch with a value is set, an empty one unset; the menu's own choices are not switches
        assert_eq!((get("NVRT_AMBIENT"), get("NVRT_EARLY_DEPTH")), (Some("0.5"), None));
        assert_eq!(get("NVRT_BVH_BUILDER"), None);
        assert_eq!(get("NVRT_MENU_FRAMEGEN"), Some("6"));
    }

    #[test]
    fn the_series_s_picture_size_sets_its_switches() {
        let get = |s: &BTreeMap<String, String>, k: &str| s.get(k).cloned();
        let s_menu = |more: &str| parse_menu(&format!("NVRT_MENU_CONSOLE=series-s
NVRT_MENU_DLSS=performance
{more}"));
        let (s, _) = settings(&options(), &s_menu(""), Some(Path::new("x")));
        assert_eq!((get(&s, "NVRT_NATIVE_1440P"), get(&s, "NVRT_MENU_S_OUT").as_deref()), (None, Some("")));
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_S_OUT=1440
"), Some(Path::new("x")));
        assert_eq!((get(&s, "NVRT_NATIVE_1440P").as_deref(), get(&s, "NVRT_NATIVE_SIZE")), (Some("1"), None));
        assert_eq!(get(&s, "NVRT_MENU_S_OUT").as_deref(), Some("1440"));
        // 4K: the output size too (run.rs gives it the Series X's heap and pool sizes)
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_S_OUT=4k
"), Some(Path::new("x")));
        assert_eq!((get(&s, "NVRT_NATIVE_1440P").as_deref(), get(&s, "NVRT_NATIVE_SIZE").as_deref()), (Some("1"), Some("3840x2160")));
        // no DLSS (no NVIDIA files): the game's 1920x1080, and a note says so
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_S_OUT=4k
"), None);
        assert_eq!((get(&s, "NVRT_NATIVE_1440P"), get(&s, "NVRT_MENU_S_OUT").as_deref()), (None, Some("")));
        assert!(get(&s, NO_DLSS_NOTE).is_some_and(|n| n.contains("1920X1080")));
        // Series X: not its row
        let (s, series_s) = settings(&options(), &parse_menu("NVRT_MENU_CONSOLE=series-x
NVRT_MENU_DLSS=quality
NVRT_MENU_S_OUT=4k
"), Some(Path::new("x")));
        assert!(!series_s);
        // (NVRT_NATIVE_1440P there is RESOLUTION's 2560x1440, not this row's.)
        assert_eq!(get(&s, "NVRT_NATIVE_SIZE"), None);
        assert_eq!(get(&s, "NVRT_MENU_S_OUT").as_deref(), Some(""));
    }

    #[test]
    fn the_series_s_picture_sets_the_scene() {
        let get = |s: &BTreeMap<String, String>, k: &str| s.get(k).cloned();
        let s_menu = |more: &str| parse_menu(&format!("NVRT_MENU_CONSOLE=series-s\r\n{more}"));
        // not saved yet: the DLSS mode's size, and the mode as it was
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_DLSS=balanced\r\n"), Some(Path::new("x")));
        assert_eq!(get(&s, "NVRT_MENU_S_RES").as_deref(), Some("626"));
        assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("balanced"));
        // 540 with DLSS: its performance mode, whatever the DLSS line held
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_DLSS=quality\r\nNVRT_MENU_S_RES=540\r\n"), Some(Path::new("x")));
        assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("performance"));
        assert_eq!(get(&s, "NVRT_MENU_DLSS").as_deref(), Some("performance"));
        assert_eq!(get(&s, "NVRT_FSR_PATH"), None);
        // 360 with DLSS: ultra performance
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_DLSS=quality
NVRT_MENU_S_RES=360
"), Some(Path::new("x")));
        assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("ultraperformance"));
        assert_eq!(get(&s, "NVRT_MENU_S_RES").as_deref(), Some("360"));
        // no DLAA on Series S (its game stops at that scene size): 720 at quality, from the
        // DLSS line, a 1080 saved before, or --dlss dlaa
        for more in ["NVRT_MENU_DLSS=dlaa\r\n", "NVRT_MENU_DLSS=dlaa\r\nNVRT_MENU_S_RES=1080\r\n"] {
            let (s, _) = settings(&options(), &s_menu(more), Some(Path::new("x")));
            assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("quality"), "{more}");
            assert_eq!((get(&s, "NVRT_MENU_S_RES").as_deref(), get(&s, "NVRT_MENU_DLSS").as_deref()), (Some("720"), Some("quality")));
        }
        let mut o = options();
        (o.series_s, o.dlss) = (true, "dlaa".to_owned());
        let (s, series_s) = settings(&o, &[], Some(Path::new("x")));
        assert!(series_s);
        assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("quality"));
        // Series X keeps it
        let (s, _) = settings(&options(), &parse_menu("NVRT_MENU_DLSS=dlaa\r\n"), Some(Path::new("x")));
        assert_eq!(get(&s, "NVRT_DLSS_MODE").as_deref(), Some("dlaa"));
        // without DLSS (off, or no NVIDIA files): the game's 720, never the title's FidelityFX path
        for (more, dir) in [("NVRT_MENU_DLSS=off\r\nNVRT_MENU_S_RES=540\r\n", Some(Path::new("x"))), ("NVRT_MENU_S_RES=540\r\n", None)] {
            let (s, _) = settings(&options(), &s_menu(more), dir);
            assert_eq!((get(&s, "NVRT_DLSS"), get(&s, "NVRT_FSR_PATH"), get(&s, "NVRT_DLSS_MODE")), (None, None, None));
            assert_eq!(get(&s, "NVRT_MENU_S_RES").as_deref(), Some("720"));
        }
        // 720 without DLSS: the game as it is
        let (s, _) = settings(&options(), &s_menu("NVRT_MENU_DLSS=off\r\nNVRT_MENU_S_RES=720\r\n"), None);
        assert_eq!((get(&s, "NVRT_FSR_PATH"), get(&s, "NVRT_DLSS_MODE")), (None, None));
        // Series X: the Series S size changes nothing
        let (s, series_s) = settings(&options(), &parse_menu("NVRT_MENU_S_RES=540\r\n"), Some(Path::new("x")));
        assert!(!series_s);
        assert_eq!((get(&s, "NVRT_DLSS_MODE").as_deref(), get(&s, "NVRT_FSR_PATH")), (Some("quality"), None));
    }

    #[test]
    fn options_and_set_are_applied() {
        let mut o = options();
        (o.res, o.dlss, o.framegen, o.fps) = ("1080to1440".to_owned(), "off".to_owned(), Some(4), 30);
        o.more = vec!["NVRT_AMBIENT=0".to_owned(), "NVRT_NEW = 2".to_owned()];
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("NVRT_RENDER_1080P"), get("NVRT_NATIVE_1440P")), (Some("1"), None));
        // no DLSS, so no frame generation either
        assert_eq!((get("NVRT_DLSS"), get("NVRT_FRAMEGEN")), (None, None));
        assert_eq!(get("NVRT_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!((get("NVRT_AMBIENT"), get("NVRT_NEW")), (Some("0"), Some("2")));
    }

    #[test]
    fn an_explicit_texture_room_limit_is_not_marked_as_a_frame_generation_reserve() {
        let mut o = options();
        o.more = vec!["NVRT_TEXTURE_ROOM_PERCENT=92".to_owned()];
        let (s, _) = settings(&o, &[], Some(Path::new(r"C:\nvidia")));
        assert_eq!(s.get("NVRT_TEXTURE_ROOM_PERCENT").map(String::as_str), Some("92"));
        assert!(!s.contains_key("NVRT_FRAMEGEN_ROOM_RESERVE"));
    }

    /// AMD's files are offered only to cards without DLSS Frame Generation (or FSR 3 chosen).
    #[test]
    fn cards_with_dlss_frame_generation() {
        use nvrt_hle::streamline::dlss_framegen_card as fg;
        assert!(fg("NVIDIA GeForce RTX 5070") && fg("NVIDIA GeForce RTX 4070 SUPER") && fg("NVIDIA GeForce RTX 5090 Laptop GPU"));
        assert!(!fg("NVIDIA GeForce RTX 3080 Ti") && !fg("NVIDIA GeForce RTX 2060") && !fg("NVIDIA GeForce GTX 1080"));
        assert!(!fg("AMD Radeon RX 7900 XTX") && !fg("Intel(R) Arc(TM) A770 Graphics") && !fg(""));
        // Workstation cards: the name says the generation, not the number (#312).
        assert!(fg("NVIDIA RTX PRO 4000 Blackwell SFF Edition") && fg("NVIDIA RTX PRO 6000 Blackwell Workstation Edition"));
        assert!(fg("NVIDIA RTX 2000 Ada Generation") && fg("NVIDIA RTX 6000 Ada Generation") && fg("NVIDIA RTX 3500 Ada Generation Laptop GPU"));
        assert!(!fg("Quadro RTX 5000") && !fg("NVIDIA Quadro RTX 4000") && !fg("NVIDIA RTX A4500") && !fg("NVIDIA RTX A500 Laptop GPU"));
    }

    #[test]
    fn the_amd_loss_guard_picks_by_upload_heaps_only_when_split() {
        use super::amd_loss_guard as g;
        assert_eq!(g(None, || panic!("not asked")), vec![("NVRT_RELAY", "0")]);
        assert_eq!(g(Some("relay0"), || panic!("not asked")), vec![("NVRT_RELAY", "0")]);
        assert_eq!(g(Some("split"), || true), vec![("NVRT_PLACED_CONSTANTS", "0")]);
        assert_eq!(g(Some("split"), || false), vec![("NVRT_RELAY", "0")]);
        assert!(g(Some("off"), || panic!("not asked")).is_empty());
    }

    #[test]
    fn amd_cards_from_names() {
        assert!(amd_card("AMD Radeon RX 9070 XT") && amd_card("AMD Radeon(TM) RX 6600 XT") && amd_card("Radeon RX 7900 XTX"));
        assert!(!amd_card("NVIDIA GeForce RTX 4090") && !amd_card("Intel(R) Arc(TM) A770 Graphics") && !amd_card(""));
        assert!(amd_fsr4_card("AMD Radeon(TM) 8060S Graphics") && amd_fsr4_card("AMD Radeon 890M Graphics"));
        assert!(amd_fsr4_card("AMD Radeon RX 9070 XT") && amd_fsr4_card("AMD Radeon RX 7900 XTX") && amd_fsr4_card("AMD Radeon RX 6800"));
        assert!(!amd_fsr4_card("AMD Radeon RX 5700 XT") && !amd_fsr4_card("NVIDIA GeForce RTX 4090"));
    }

    #[test]
    fn fsr4_respects_upscale_mode_and_series_s_output() {
        let mut o = options();
        o.fg_type = "fsr4".to_owned();
        let (sx, _) = settings(&o, &parse_menu("NVRT_MENU_DLSS=balanced\r\n"), None);
        assert_eq!(sx.get("NVRT_DLSS_MODE").map(String::as_str), Some("balanced"));
        let menu = parse_menu("NVRT_MENU_CONSOLE=series-s\r\nNVRT_MENU_S_RES=720\r\nNVRT_MENU_S_OUT=1440\r\n");
        let (s, series_s) = settings(&o, &menu, None);
        assert!(series_s);
        assert_eq!(s.get("NVRT_PC_FSR").map(String::as_str), Some("1"));
        assert_eq!(s.get("NVRT_DLSS_MODE").map(String::as_str), Some("quality"));
        assert_eq!(s.get("NVRT_NATIVE_1440P").map(String::as_str), Some("1"));
        assert_eq!(s.get("NVRT_MENU_S_OUT").map(String::as_str), Some("1440"));
        assert!(!s.contains_key(NO_DLSS_NOTE));
    }

    #[test]
    fn rtx_generations_from_names() {
        use nvrt_hle::streamline::rtx_generation as rg;
        assert_eq!(rg("NVIDIA GeForce RTX 3070"), Some((30, false)));
        assert_eq!(rg("NVIDIA GeForce RTX 5090 Laptop GPU"), Some((50, false)));
        assert_eq!(rg("NVIDIA RTX PRO 4000 Blackwell SFF Edition"), Some((50, true)));
        assert_eq!(rg("NVIDIA RTX 2000E Ada Generation"), Some((40, true)));
        assert_eq!(rg("NVIDIA RTX A2000 12GB"), Some((30, true)));
        assert_eq!(rg("Quadro RTX 8000"), Some((20, true)));
        assert_eq!((rg("NVIDIA GeForce GTX 1080"), rg("AMD Radeon RX 7900 XTX"), rg("")), (None, None, None));
    }

    /// With Microsoft's runtime in place and still below 6.6, Windows 10 is told its floor for
    /// that runtime, not only the driver.
    #[test]
    fn the_runtime_in_place_advice_names_windows_10s_floor() {
        // Windows 10: its version is as likely as the driver (#1035).
        let ten = runtime_in_place_advice(Some(17763));
        assert!(ten.contains("build 17763") && ten.contains("1909") && ten.contains("18363.1350"), "{ten}");
        assert!(ten.contains("update Windows") && ten.contains("graphics driver"), "{ten}");
        // Windows 11, or the build unknown: the driver, as before.
        for build in [Some(22631), None] {
            let other = runtime_in_place_advice(build);
            assert!(other.contains("so it is the graphics driver") && !other.contains("1909"), "{other}");
        }
    }

    /// MFG Unlocker is offered only to RTX 20 and 30 cards.
    #[test]
    fn cards_offered_mfg_unlocker() {
        assert!(older_rtx("NVIDIA GeForce RTX 3080 Ti") && older_rtx("NVIDIA GeForce RTX 2060 SUPER") && older_rtx("NVIDIA GeForce RTX 3050 Laptop GPU"));
        assert!(!older_rtx("NVIDIA GeForce RTX 5070") && !older_rtx("NVIDIA GeForce RTX 4090") && !older_rtx("NVIDIA GeForce GTX 1080"));
        assert!(!older_rtx("NVIDIA RTX A2000") && !older_rtx("AMD Radeon RX 7900 XTX") && !older_rtx(""));
        assert!(!older_rtx("NVIDIA RTX 2000 Ada Generation") && !older_rtx("NVIDIA RTX 3500 Ada Generation Laptop GPU"));
        assert!(!older_rtx("NVIDIA RTX PRO 2000 Blackwell") && !older_rtx("Quadro RTX 5000"));
        // A mark in the name (#1028).
        assert!(older_rtx("NVIDIA GeForce RTX\u{2122} 3080") && !older_rtx("NVIDIA GeForce RTX\u{2122} 5080"));
        // Ada workstation cards numbered 2000 and 3000 have DLSS Frame Generation of their own.
        assert!(!older_rtx("NVIDIA RTX 2000 Ada Generation") && !older_rtx("NVIDIA RTX 3000 Ada Generation Laptop GPU"));
    }

    /// `nova shader-model`'s answer is read as the model and the card asked, so that a
    /// refusal names the card it measured (#1035); an answer without a card line still reads.
    #[test]
    fn the_shader_model_answer_names_its_card() {
        let answer = "card NVIDIA GeForce RTX 5070 Ti\r\nruntime C:\\WINDOWS\\SYSTEM32\\D3D12Core.dll\r\n6.8\r\n";
        assert_eq!(read_shader_model(answer), Some(((6, 8), Some("NVIDIA GeForce RTX 5070 Ti".to_owned()))));
        let older = "runtime C:\\Games\\D3D12\\D3D12Core.dll\r\n6.5\r\n";
        assert_eq!(read_shader_model(older), Some(((6, 5), None)));
        // no model: no answer, whatever else was printed
        let none = "card Intel(R) UHD Graphics 630\r\nruntime C:\\WINDOWS\\SYSTEM32\\D3D12Core.dll\r\nnone\r\n";
        assert_eq!(read_shader_model(none), None);
        assert_eq!(read_shader_model(""), None);
    }

    /// MFG Unlocker on is loaded only in a start with DLSS frame generation on or ready, the one
    /// thing it unlocks: not with it off, as in #955's run, nor with FSR 3 picked.
    #[test]
    fn mfg_unlocker_is_loaded_only_with_dlss_frame_generation() {
        let dir = Path::new(r"C:\nvidia");
        let on = parse_menu("NVRT_MFG_UNLOCKER=1\r\n");
        let loaded = |o: &Play, menu: &[(String, String)]| mfg_loaded(&settings(o, menu, Some(dir)).0);
        let mut o = options();
        // frame generation off and not made ready, the default
        assert!(!loaded(&o, &on));
        o.framegen = Some(2);
        assert!(loaded(&o, &on));
        assert!(!loaded(&o, &parse_menu("NVRT_MFG_UNLOCKER=1\r\nNVRT_MENU_FG_TYPE=fsr\r\n")));
        // the option off: never asked, or turned off in the menu
        assert!(!loaded(&o, &[]));
        assert!(!loaded(&o, &parse_menu("NVRT_MFG_UNLOCKER=1\r\nNVRT_MFG_UNLOCKER=\r\n")));
        // ready but off: the F1 menu switches it on while playing, so the mod is there for it
        o.framegen = None;
        o.framegen_ready = true;
        assert!(loaded(&o, &on));
        // without NVIDIA's files there is no DLSS, nor its frame generation
        assert!(!mfg_loaded(&settings(&o, &on, None).0));
    }

    /// Settings read again after `prepare` clears the others survive it.
    #[test]
    fn paths_and_the_named_card_are_kept() {
        for k in [
            "NVRT_HOME",
            "NVRT_ADAPTER",
            "NVRT_CACHE_DIR",
            "NVRT_DATA_DIR",
            "NVRT_WHEEL_SCROLL_INVERT",
            "NVRT_MAP_DRAG_SENS",
            "NVRT_MAP_DRAG_INVERT",
            "NVRT_MENU_MOUSE",
            "NVRT_VEHICLE_AUTO_CENTER",
        ] {
            assert!(KEPT.contains(&k), "{k}");
        }
    }

    #[test]
    fn controller_menu_mode_survives_startup_cleanup() {
        assert!(KEPT.contains(&"NVRT_MENU_PAD"));
        assert!(!KEPT.contains(&"NVRT_MENU_ARGS"));
    }

    #[test]
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_795_753_200), "20261127-042000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }

    /// Old names are pruned by their date with the new ones: the newest are
    /// kept whatever their prefix, and other files are left alone.
    #[test]
    fn logs_are_pruned_by_date_across_names() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path();
        for day in 10..16 {
            std::fs::write(logs.join(format!("Nova-nvidia-play-202611{day}-000000-1.log")), "").unwrap();
            std::fs::write(logs.join(format!("nova-play-202612{day}-000000-1.log")), "").unwrap();
        }
        std::fs::write(logs.join("nova-20261101-000000.log"), "").unwrap();
        let new = log_file(logs).unwrap();
        assert!(new.file_name().unwrap().to_string_lossy().starts_with("nova-play-"));
        let mut left: Vec<String> =
            std::fs::read_dir(logs).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let old_kept = left.iter().filter(|n| n.starts_with("Nova-nvidia-play-")).count();
        let new_kept = left.iter().filter(|n| n.starts_with("nova-play-")).count();
        // Nine kept beside the new one: the six newer names and the three newest old ones.
        assert_eq!((new_kept, old_kept), (6, 3), "{left:?}");
        assert!(left.contains(&"Nova-nvidia-play-20261115-000000-1.log".to_owned()));
        assert!(left.contains(&"nova-20261101-000000.log".to_owned()));
    }

    /// The page files' most, as Windows keeps them; a size Windows manages is none.
    #[test]
    fn page_files_as_windows_keeps_them() {
        let files = |f: &[&str]| f.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(page_files_most_mb(&[]), Some(0), "no page file");
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys 16384 32768"])), Some(32768));
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys 1024 2048", r"D:\page files\pagefile.sys 4096 8192"])), Some(10240));
        // Managed by Windows: on every drive, for a drive, or "System managed size".
        assert_eq!(page_files_most_mb(&files(&[r"?:\pagefile.sys"])), None);
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys"])), None);
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys 0 0"])), None);
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys 1024 2048", r"D:\pagefile.sys 0 0"])), None);
        // Not read: no warning.
        assert_eq!(page_files_most_mb(&files(&[r"C:\pagefile.sys some 2048"])), None);
    }

    /// The warning before a start: RAM and page file under 52 GB, a size Windows manages never.
    #[test]
    fn memory_warned_under_52_gb() {
        const GB: u64 = 1 << 30;
        let files = |f: &[&str]| f.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let warning = memory_warning(32 * GB, &files(&[r"C:\pagefile.sys 4096 8192"])).expect("40 GB in all");
        assert!(warning.contains("at most 40 GB") && warning.contains("32 GB of RAM and a page file of at most 8 GB"), "{warning}");
        assert!(warning.contains("at least 20480 MB"), "{warning}");
        assert!(memory_warning(16 * GB, &[]).expect("16 GB in all").contains("no page file"));
        assert_eq!(memory_warning(32 * GB, &files(&[r"C:\pagefile.sys 16384 20480"])), None, "52 GB");
        assert_eq!(memory_warning(64 * GB, &[]), None);
        assert_eq!(memory_warning(16 * GB, &files(&[r"?:\pagefile.sys"])), None);
    }

    fn auto_picks() -> Vec<(&'static str, String, String)> {
        vec![
            ("NVRT_TEXTURE_ROOM_PERCENT", "84".to_owned(), "16 GB card".to_owned()),
            ("NVRT_PIPELINE_WORKERS", "4".to_owned(), "28.0 GB of commit free".to_owned()),
        ]
    }

    /// The per-start picks sit above the built-in values and below the file and `--set`; every
    /// switch gets a line, with its reason or with who set it.
    #[test]
    fn auto_switches_yield_to_the_players_values() {
        let (mut s, _) = settings(&options(), &[], Some(Path::new("x")));
        s.insert("NVRT_FRAMEGEN_ROOM_RESERVE".to_owned(), "1".to_owned());
        let lines = apply_auto(&mut s, &[], &[], auto_picks());
        assert_eq!(s["NVRT_TEXTURE_ROOM_PERCENT"], "84");
        assert_eq!(s["NVRT_PIPELINE_WORKERS"], "4");
        assert!(!s.contains_key("NVRT_FRAMEGEN_ROOM_RESERVE"));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("NVRT_TEXTURE_ROOM_PERCENT=84") && lines[0].contains("16 GB card") && lines[0].contains("not saved"), "{lines:?}");

        // The settings file wins (even an empty value, which unsets it), and --set wins.
        let menu = parse_menu("NVRT_PIPELINE_WORKERS=8
");
        let more = vec!["NVRT_TEXTURE_ROOM_PERCENT=70".to_owned()];
        let mut s = BTreeMap::from([("NVRT_TEXTURE_ROOM_PERCENT".to_owned(), "70".to_owned()), ("NVRT_PIPELINE_WORKERS".to_owned(), "8".to_owned())]);
        let lines = apply_auto(&mut s, &menu, &more, auto_picks());
        assert_eq!((s["NVRT_TEXTURE_ROOM_PERCENT"].as_str(), s["NVRT_PIPELINE_WORKERS"].as_str()), ("70", "8"));
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.contains("left as you set it")), "{lines:?}");
        let mut s = BTreeMap::new();
        apply_auto(&mut s, &parse_menu("NVRT_PIPELINE_WORKERS=
"), &[], auto_picks());
        assert!(!s.contains_key("NVRT_PIPELINE_WORKERS") && s.contains_key("NVRT_TEXTURE_ROOM_PERCENT"));
    }

    /// Off unless `NVRT_AUTO_SWITCHES=1` (file or `--set`); the switch is not passed on and
    /// nothing here touches the settings file.
    #[test]
    fn auto_switches_off_by_default_and_write_nothing() {
        let dir = std::env::temp_dir().join(format!("Nova-auto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Nova-settings.txt");
        let text = "NVRT_AUTO_SWITCHES=0\r\nNVRT_MENU_DLSS=quality\r\n";
        std::fs::write(&file, text).unwrap();
        let menu = parse_menu(text);
        let (mut s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert!(auto_switches(&mut s, &menu, &options()).is_empty());
        assert!(!s.contains_key(AUTO_SWITCHES) && !s.contains_key("NVRT_PIPELINE_WORKERS"));
        // Nothing set: off too.
        let (mut s, _) = settings(&options(), &[], Some(Path::new("x")));
        assert!(auto_switches(&mut s, &[], &options()).is_empty());
        assert!(!s.contains_key("NVRT_PIPELINE_WORKERS") && !s.contains_key("NVRT_TEXTURE_ROOM_PERCENT"));
        // --set 0 beats a file's 1.
        let mut o = options();
        o.more = vec![format!("{AUTO_SWITCHES}=0")];
        let on = parse_menu("NVRT_AUTO_SWITCHES=1\r\n");
        let (mut s, _) = settings(&o, &on, Some(Path::new("x")));
        assert!(auto_switches(&mut s, &on, &o).is_empty());
        assert!(!s.contains_key(AUTO_SWITCHES));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
        // The switch is the player's own line for the settings-version question; the picks never are.
        assert!(players_own(AUTO_SWITCHES));
        assert!(players_own("NVRT_NO_VIGNETTE") && players_own("NVRT_NO_LENS_FLARE"));
        assert!(!players_own("NVRT_PIPELINE_WORKERS") && !players_own("NVRT_TEXTURE_ROOM_PERCENT"));
    }

    /// The first-start offer is due once: not after auto-detect wrote, not after it was answered.
    #[test]
    fn auto_offer_is_asked_once() {
        assert!(auto_offer_due(&parse_menu("NVRT_MENU_DLSS=quality\r\n")));
        assert!(auto_offer_due(&[]));
        assert!(!auto_offer_due(&parse_menu("NVRT_MENU_AUTO_OFFERED=1\r\n")));
        assert!(!auto_offer_due(&parse_menu("NVRT_MENU_AUTO=tier=2;NVRT_MENU_PRESET=low\r\n")));
        assert!(players_own(AUTO_OFFERED));
    }

    #[test]
    fn standalone_reflex_sets_streamline_dir_and_survives_menu_roundtrip() {
        assert!(players_own("NVRT_REFLEX"));
        let mut o = options();
        o.dlss = "off".to_owned();
        o.reflex = "boost".to_owned();
        let (s, _) = settings(&o, &[], Some(Path::new("nvidia-sdk")));
        assert_eq!(s.get("NVRT_REFLEX").map(String::as_str), Some("boost"));
        assert_eq!(s.get("NVRT_STREAMLINE_DIR").map(String::as_str), Some("nvidia-sdk"));
        assert!(!s.contains_key("NVRT_DLSS"));

        // Saved empty value in F1 (OFF) overrides CLI --reflex and clears NVRT_REFLEX.
        let (s, _) = settings(&o, &parse_menu("NVRT_REFLEX=\r\n"), Some(Path::new("nvidia-sdk")));
        assert!(!s.contains_key("NVRT_REFLEX"));

        // Restart args omit default "off" and preserve explicit "on"/"boost".
        assert!(!restart_args(&options()).contains("--reflex"));
        assert!(restart_args(&o).contains("--reflex 'boost'"));
    }
}
