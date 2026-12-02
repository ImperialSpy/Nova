//! The write-only twin of the title's 174 MB buffer (`VICTORY_HEAP_TWIN`, on;
//! `0`: off; STRATEGY-v6 T2).
//!
//! The title's graphics heap stays in the PC's memory, private and watched
//! by the kernel (`xmem`'s `VICTORY_HEAP_PRIVATE`, implied). Its parts 3-5
//! (the transient pool and the per-frame arenas and constant heaps: the
//! title's 174 MB buffer, which shaders read and write through one view of
//! all of it) get a twin in the card's memory the CPU maps (a GPU upload
//! heap), at the same offsets. Title buffers and windows there are placed in
//! the twin (`crate::port::place_in`): the card reads and writes the twin,
//! the CPU's sides stay the title's own bytes, and draws ask for no refresh.
//! Before each host submission the pages the CPU wrote since the last one
//! are copied up ([`sync`]): one write-only stream, the CPU never reads the
//! card's memory.
//!
//! What it assumes: (1) the title does not rewrite bytes a submitted list
//! still reads (the console's rule, which our fences keep while every
//! submission is waited for); (2) a page the CPU writes holds no bytes
//! shaders wrote that are read later (they would be overwritten by the CPU's
//! page); (3) nothing on the CPU needs what shaders wrote there (as
//! `VICTORY_NONCOHERENT_NO_BACK`, the default, already assumes).
//!
//! `VICTORY_TWIN_WC=1` (with the heap's twin) gives the title's big private
//! write-combined blocks a twin too (the 1.28 GB one at 0x948a00000 took
//! 17k of the 21k refreshes asked for above 4 GiB a frame, 2026-12-01
//! census): the CPU does not read write-combined memory, and private memory
//! is never remapped. The card writes there too (streamed data, shader
//! output) in pages the CPU writes: only the words the CPU changed go up
//! ([`put_changed`]; copying whole pages made the world flash, 2026-12-01).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// `VICTORY_HEAP_TWIN`: on unless `0` (default since 2026-12-01: frame 71 -> 59 ms
/// on upstream at Series X 1440p).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_TWIN").is_none_or(|v| v != "0"))
}

/// `VICTORY_TWIN_WC=1`.
fn wc_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on() && std::env::var_os("VICTORY_TWIN_WC").is_some_and(|v| v == "1"))
}

struct Twin {
    /// Title memory `[start, end)`.
    start: usize,
    end: usize,
    /// The twin mapped for the CPU (write-only).
    mapped: usize,
    buffer: ID3D12Resource,
    gpu: u64,
    _heap: ID3D12Heap,
    /// Of each [`CHUNK`]: whether the card reads it (a buffer or a constant
    /// buffer of the title's is placed there, [`note_used`]); only those are
    /// asked about and kept up to date (the kernel keeps the others' written
    /// pages until they are).
    used: Vec<std::sync::atomic::AtomicBool>,
    /// Of each chunk: the asking ([`crate::watch::writes_after`]) up to which
    /// the twin holds the CPU's writes.
    after: Mutex<Vec<u64>>,
    /// For memory the card writes too (the write-combined blocks): what the
    /// CPU's side held when last copied up, in the PC's memory at the same
    /// offsets (0: none). Only the words the CPU changed since go up, so
    /// that what the card wrote in the same pages stays. Zero at first, as
    /// the title's fresh memory and the twin are; its pages are the PC's
    /// only once touched.
    seen: usize,
    /// Of [`Twin::seen`], its 64 KiB pieces committed so far (reserved only
    /// at first: 2.2 GB of commit on Series X left the PC short of it).
    seen_committed: Vec<std::sync::atomic::AtomicU64>,
}

/// The unit the twins keep up to date (2 MiB: asking the kernel about the
/// whole of a 1.28 GB block took about a millisecond).
const CHUNK: usize = 2 << 20;
// SAFETY: D3D12 objects are free-threaded; `mapped` is an address.
unsafe impl Send for Twin {}
// SAFETY: as above.
unsafe impl Sync for Twin {}

const MOST: usize = 4;
static TWINS: [OnceLock<Twin>; MOST] = [const { OnceLock::new() }; MOST];
/// Twins begun, and each one's `[start, end)` for the quick look (end 0:
/// not made yet).
static COUNT: AtomicUsize = AtomicUsize::new(0);
static RANGES: [[AtomicU64; 2]; MOST] = [const { [const { AtomicU64::new(0) }; 2] }; MOST];

/// Since the last line: syncs, 4 KiB parts copied, microseconds, askings the
/// kernel could not answer, microseconds of them asking the journal; syncs
/// left out (covered by one since the title's submission); bytes the CPU changed in
/// memory the card writes too ([`put_changed`]); syncs of ours that found
/// theirs covered once they had the lock; syncs ahead ([`ahead`]), their
/// microseconds.
static STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// Whether a twin is made.
pub(crate) fn active() -> bool {
    (0..MOST).any(|i| RANGES[i][1].load(Relaxed) != 0)
}

/// The twin holding `[at, at + len)`.
#[inline]
fn of(at: u64, len: u64) -> Option<usize> {
    let end = at.saturating_add(len);
    (0..COUNT.load(Relaxed).min(MOST)).find(|&i| {
        let hi = RANGES[i][1].load(Relaxed);
        hi != 0 && at >= RANGES[i][0].load(Relaxed) && end <= hi
    })
}

/// The first byte of the twinned memory holding `at`, if a twin does.
pub(crate) fn start_of(at: u64) -> Option<u64> {
    of(at, 1).map(|i| RANGES[i][0].load(Relaxed))
}

/// Whether `[at, at + len)` lies in twinned memory.
#[inline]
pub(crate) fn contains(at: u64, len: u64) -> bool {
    COUNT.load(Relaxed) != 0 && of(at, len).is_some()
}

/// The title's heap is private memory at `[at, at + len)`, its parts 3-5
/// from `at + prefix`: their twin is made.
pub(crate) fn heap_private(at: usize, len: usize, prefix: usize) {
    if !on() || len <= prefix {
        return;
    }
    if let Err(why) = make(at + prefix, at + len, "the title's graphics heap's parts 3-5", false) {
        tracing::warn!(why, "no twin of the title's graphics heap: copies as before (VICTORY_HEAP_TWIN)");
    }
}

/// The title allocated `[at, at + len)`, private write-combined memory the
/// kernel watches, which shaders may read and write ([`wc_on`]).
pub(crate) fn write_combined_block(at: usize, len: usize) {
    if !wc_on() {
        return;
    }
    if let Err(why) = make(at, at + len, "a write-combined block of the title's", true) {
        tracing::warn!(why, at = format_args!("{at:#x}"), "no twin of a write-combined block: copies as before (VICTORY_TWIN_WC)");
    }
}

fn make(start: usize, end: usize, what: &str, diff: bool) -> Result<(), String> {
    let host = crate::host::host().ok_or("no host device")?;
    if !host.mapped_card_memory() {
        return Err("the driver has no GPU upload heaps".into());
    }
    if !crate::watch::can_track(start, end, false) {
        return Err("the kernel does not watch its writes".into());
    }
    let len = end - start;
    // (A heap's memory starts zeroed, as the title's fresh memory is.)
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: len as u64,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    unsafe { host.device.CreateHeap(&desc, &mut heap) }.map_err(|e| format!("no GPU upload heap of {} MB: {e}", len >> 20))?;
    let heap = heap.ok_or("no heap")?;
    let buffer = place_plain(&host.device, &heap, 0, len as u64).map_err(|e| format!("no buffer: {e}"))?;
    let mut data: *mut c_void = std::ptr::null_mut();
    let none = D3D12_RANGE { Begin: 0, End: 0 };
    // SAFETY: a live buffer in a CPU-visible heap.
    unsafe { buffer.Map(0, Some(&none), Some(&mut data)) }.map_err(|e| format!("not mapped: {e}"))?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    // What the CPU's side held when last copied up ([`Twin::seen`]): zero
    // pages, made real when first written.
    let seen = if diff {
        use windows_sys::Win32::System::Memory as mem;
        // SAFETY: plain allocation.
        let at = unsafe { mem::VirtualAlloc(std::ptr::null(), len, mem::MEM_RESERVE, mem::PAGE_READWRITE) } as usize;
        if at == 0 {
            return Err("no memory for what was copied up".into());
        }
        at
    } else {
        0
    };
    let i = COUNT.fetch_add(1, SeqCst);
    if i >= MOST {
        return Err("too many twins".into());
    }
    let chunks = len.div_ceil(CHUNK);
    let _ = TWINS[i].set(Twin {
        start,
        end,
        mapped: data as usize,
        buffer,
        gpu,
        _heap: heap,
        used: (0..chunks).map(|_| std::sync::atomic::AtomicBool::new(false)).collect(),
        after: Mutex::new(vec![0; chunks]),
        seen,
        seen_committed: (0..if seen != 0 { len.div_ceil(64 << 10).div_ceil(64) } else { 0 }).map(|_| AtomicU64::new(0)).collect(),
    });
    RANGES[i][0].store(start as u64, SeqCst);
    RANGES[i][1].store(end as u64, SeqCst);
    ahead();
    tracing::info!(
        start = format_args!("{start:#x}"),
        mb = len >> 20,
        gpu = format_args!("{gpu:#x}"),
        "{what}: a twin in the card's memory, written by the CPU before submissions (VICTORY_HEAP_TWIN)"
    );
    Ok(())
}

/// The title's submissions, counted ([`title_submits`]), and the count when
/// the last sync began: what the title wrote before a submission counted up
/// to it is in the twins.
static SEQ: AtomicU64 = AtomicU64::new(0);
static SYNCED: AtomicU64 = AtomicU64::new(0);

/// The title submits `lists`: each is stamped with the count, so that its
/// host submission knows whether a sync since covered what the title wrote
/// before it (ours run behind the title's, by a dozen submissions).
pub(crate) fn title_submits(lists: &[crate::object::This]) {
    if !active() {
        return;
    }
    let seq = SEQ.fetch_add(1, SeqCst) + 1;
    WAKE.1.notify_one();
    // (Lists translated by threads of ours, `VICTORY_THIN`, have no host list
    // yet: their recordings take the count, [`stamp`].)
    for &l in lists {
        if let Some(host) = crate::list::host_list_held(l) {
            host.twin_seq.store(seq, SeqCst);
        }
    }
}

/// The count of the title's submissions now (0: no twin), for a recording
/// submitted just now ([`title_submits`] counted it).
pub(crate) fn stamp() -> u64 {
    if active() { SEQ.load(SeqCst) } else { 0 }
}

/// Steps of ours wrote title memory since the last sync, maybe in a twin.
static OURS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A step of ours wrote `len` bytes of title memory at `at` (`len` of
/// `usize::MAX`: somewhere): the next sync is not left out.
pub(crate) fn ours(at: usize, len: usize) {
    if active() && (len == usize::MAX || contains(at as u64, len as u64)) {
        OURS.store(true, SeqCst);
    }
}

/// Before a host submission of `runs`: the 4 KiB parts of twinned memory
/// the CPU wrote since the last sync are copied up, unless a sync begun
/// after the title submitted them all covered it (and no step of ours wrote
/// since).
pub(crate) fn sync(runs: &[&crate::host::HostList]) {
    if !active() {
        return;
    }
    let needed = runs.iter().map(|r| r.twin_seq.load(SeqCst)).max().unwrap_or(0);
    let ours = OURS.swap(false, SeqCst);
    let covered = || !ours && needed != 0 && SYNCED.load(SeqCst) >= needed;
    if covered() {
        STATS[5].fetch_add(1, Relaxed);
        return;
    }
    let started = std::time::Instant::now();
    // One sync at a time: the one ahead ([`ahead`]) may be covering these.
    let _one = SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if covered() {
        STATS[7].fetch_add(1, Relaxed);
    } else {
        sync_all(true);
        STATS[0].fetch_add(1, Relaxed);
    }
    STATS[2].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
}

/// One sync at a time.
static SYNC_LOCK: Mutex<()> = Mutex::new(());
/// Wakes [`ahead`] when the title submits.
static WAKE: (Mutex<()>, std::sync::Condvar) = (Mutex::new(()), std::sync::Condvar::new());

/// Every twin brought up to date; `parallel`: by threads of ours.
fn sync_all(parallel: bool) {
    // (Taken before the kernel is asked: what the title wrote before these
    // submissions is in its answer.)
    let seq = SEQ.load(SeqCst);
    let mut all = true;
    for t in TWINS.iter().filter_map(OnceLock::get) {
        all &= sync_one(t, parallel);
    }
    if all {
        SYNCED.fetch_max(seq, SeqCst);
    }
}

/// A thread of ours syncing the twins as the title submits, ahead of our
/// submissions (which run a dozen of the title's behind): those then find
/// theirs covered ([`sync`]). One thread, the kernel asked a run at a time.
fn ahead() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-twin-ahead".into()).spawn(|| {
            loop {
                {
                    let mut g = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
                    while SEQ.load(SeqCst) <= SYNCED.load(SeqCst) {
                        g = WAKE.1.wait_timeout(g, std::time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
                    }
                }
                let started = std::time::Instant::now();
                let _one = SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                sync_all(false);
                STATS[8].fetch_add(1, Relaxed);
                STATS[9].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
            }
        });
    });
}

/// The card reads `[at, at + len)` from now on: its chunks are kept up to
/// date.
pub(crate) fn note_used(at: u64, len: u64) {
    let Some(t) = of(at, len.max(1)).and_then(|i| TWINS[i].get()) else { return };
    let first = (at as usize - t.start) / CHUNK;
    let last = (at as usize + len.max(1) as usize - 1 - t.start) / CHUNK;
    for c in first..=last.min(t.used.len() - 1) {
        t.used[c].store(true, SeqCst);
    }
}

/// [`sync`] of one twin, run by run of used chunks; false if the kernel
/// could not answer.
fn sync_one(t: &Twin, parallel: bool) -> bool {
    /// Chunks a piece of work holds at most (32 MiB): the pieces go to
    /// threads of ours (`crate::land::each_view`), each asked of the kernel
    /// and copied up on its own.
    const PIECE: usize = 16;
    let mut after = t.after.lock().unwrap_or_else(|e| e.into_inner());
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    let mut c = 0;
    let n = t.used.len();
    while c < n {
        if !t.used[c].load(SeqCst) {
            c += 1;
            continue;
        }
        let first = c;
        while c < n && (!parallel || c - first < PIECE) && t.used[c].load(SeqCst) {
            c += 1;
        }
        pieces.push((first, c));
    }
    let done: Vec<std::sync::atomic::AtomicU64> = pieces.iter().map(|_| AtomicU64::new(0)).collect();
    let seen: &[u64] = &after;
    let one = |k: usize| {
        let (first, end) = pieces[k];
        let since = seen[first..end].iter().copied().min().unwrap_or(0);
        let (from, to) = (t.start + first * CHUNK, (t.start + end * CHUNK).min(t.end));
        if let Some(now) = sync_run(t, from, to, since) {
            done[k].store(now, SeqCst);
        }
    };
    if parallel && pieces.len() > 1 {
        crate::land::each_view(false, pieces.len(), &one);
    } else {
        (0..pieces.len()).for_each(one);
    }
    let mut all = true;
    for (k, &(first, end)) in pieces.iter().enumerate() {
        match done[k].load(SeqCst) {
            0 => all = false,
            now => after[first..end].iter_mut().for_each(|a| *a = now),
        }
    }
    all
}

/// Copies up what the CPU wrote in `[from, to)` of twin `t` since asking
/// `since`; the asking it stands under now (`None`: the kernel could not
/// answer).
fn sync_run(t: &Twin, from: usize, to: usize, since: u64) -> Option<u64> {
    let asking = std::time::Instant::now();
    let Some((now, pages)) = crate::watch::writes_after(from, to, false, since) else {
        STATS[3].fetch_add(1, Relaxed);
        return None;
    };
    // Of each page, the 4 KiB parts written since (the kernel's unit).
    let parts = crate::watch::parts_written(&pages.iter().map(|&(p, _)| (p, since)).collect::<Vec<_>>());
    STATS[4].fetch_add(asking.elapsed().as_micros() as u64, Relaxed);
    let page = crate::watch::PAGE;
    let part = page / 16;
    let mut copied = 0u64;
    let mut run: Option<(usize, usize)> = None;
    let put = |(a, b): (usize, usize)| {
        let (a, b) = (a.max(from), b.min(to));
        if b > a {
            if t.seen != 0 {
                // SAFETY: the title's committed memory, its twin and what was
                // seen of it, at the same offset.
                unsafe { put_changed(t, a, b) };
            } else {
                // SAFETY: the title's committed memory and the twin at the same offset.
                unsafe { std::ptr::copy_nonoverlapping(a as *const u8, (t.mapped + (a - t.start)) as *mut u8, b - a) };
            }
        }
    };
    for (&(p, _), &mask) in pages.iter().zip(&parts) {
        for k in (0..16).filter(|k| mask >> k & 1 != 0) {
            let at = p * page + k * part;
            copied += 1;
            run = match run {
                Some((s, e)) if e == at => Some((s, at + part)),
                Some(r) => {
                    put(r);
                    Some((at, at + part))
                }
                None => Some((at, at + part)),
            };
        }
    }
    if let Some(r) = run {
        put(r);
    }
    STATS[1].fetch_add(copied, Relaxed);
    Some(now)
}

/// A step of ours copied `len` bytes into title memory at `at`: the same
/// bytes go into the twin now, if it has them (no sync needed for them).
pub(crate) fn wrote_through(at: usize, len: usize) {
    let Some(t) = of(at as u64, len as u64).and_then(|i| TWINS[i].get()) else { return };
    // SAFETY: the title's memory just written and the twin at the same offset.
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, (t.mapped + (at - t.start)) as *mut u8, len) };
    if t.seen != 0 {
        seen_ready(t, at, at + len);
        // SAFETY: as above, and what was seen of it.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, (t.seen + (at - t.start)) as *mut u8, len) };
    }
}

/// Commits the 64 KiB pieces of [`Twin::seen`] behind title memory `[a, b)`
/// not committed yet (zero, as the memory was before the CPU wrote it).
fn seen_ready(t: &Twin, a: usize, b: usize) {
    const PIECE: usize = 64 << 10;
    let (first, last) = ((a - t.start) / PIECE, (b - 1 - t.start) / PIECE);
    for p in first..=last {
        let (word, bit) = (&t.seen_committed[p / 64], 1u64 << (p % 64));
        if word.load(Relaxed) & bit != 0 {
            continue;
        }
        use windows_sys::Win32::System::Memory as mem;
        // SAFETY: a piece of our own reservation (committing it again is harmless).
        unsafe { mem::VirtualAlloc((t.seen + p * PIECE) as *const c_void, PIECE, mem::MEM_COMMIT, mem::PAGE_READWRITE) };
        word.fetch_or(bit, SeqCst);
    }
}

/// Copies up the words of `[a, b)` (8-byte aligned, in twin `t`) that the
/// CPU changed since they were last copied up ([`Twin::seen`]), and notes
/// them seen; the others stay as the twin has them (the card may have
/// written them).
///
/// # Safety
/// `[a, b)` lies in `t`'s committed title memory.
unsafe fn put_changed(t: &Twin, a: usize, b: usize) {
    seen_ready(t, a, b);
    let words = (b - a) / 8;
    let off = a - t.start;
    let ram = a as *const u64;
    let seen = (t.seen + off) as *mut u64;
    let twin = (t.mapped + off) as *mut u64;
    let mut i = 0;
    let mut changed = 0u64;
    // SAFETY (all): the caller's range, its twin and what was seen of it.
    unsafe {
        while i < words {
            let now = ram.add(i).read_volatile();
            if now == seen.add(i).read() {
                i += 1;
                continue;
            }
            let first = i;
            while i < words && ram.add(i).read_volatile() != seen.add(i).read() {
                i += 1;
            }
            // (Read once more for the copy: a word written meanwhile is newer
            // still, and its page is written again for the next sync.)
            std::ptr::copy_nonoverlapping(ram.add(first), seen.add(first), i - first);
            std::ptr::copy_nonoverlapping(seen.add(first), twin.add(first), i - first);
            changed += (i - first) as u64;
            let _ = now;
        }
    }
    STATS[6].fetch_add(changed * 8, Relaxed);
}

/// The buffer and host GPU address that read `bytes` at title `address` in
/// a twin, for a constant buffer view (`None`: not there).
pub(crate) fn constants_at(address: u64, bytes: u64) -> Option<(ID3D12Resource, u64)> {
    let t = TWINS[of(address, bytes)?].get()?;
    note_used(address, bytes);
    Some((t.buffer.clone(), t.gpu + (address - t.start as u64)))
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !active() {
        return;
    }
    let s = STATS.each_ref().map(|s| s.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "the twins of the title's memory (VICTORY_HEAP_TWIN=1, {} of them), per frame: {:.1} syncs ({:.1} left out, covered), {:.0} parts of 4 KiB written ({:.1} MB; of those the card writes too, {:.2} MB changed and copied up), {:.2} ms ({:.2} asking the write watch); {:.1} askings the kernel could not answer; {:.1} found covered once waited for; ahead: {:.1} syncs, {:.2} ms",
        COUNT.load(Relaxed).min(MOST),
        s[0],
        s[5],
        s[1],
        s[1] * 4096.0 / (1 << 20) as f64,
        s[6] / (1 << 20) as f64,
        s[2] / 1000.0,
        s[4] / 1000.0,
        s[3],
        s[7],
        s[8],
        s[9] / 1000.0,
    );
}

/// The title's graphics heap: one 32-bit reservation of this many bytes
/// (image +0x1e86440), five parts.
pub const HEAP_TOTAL: usize = 0xb90_0000;
/// Bytes of its parts 1-2 (10 MB GPU read-only, 1 MB write-combined): its
/// parts 3-5 start this far in.
pub const HEAP_PREFIX: usize = 0xb0_0000;

/// A buffer over `size` bytes of `heap` from `offset`, which shaders may
/// read and write.
fn place_plain(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut placed: Option<ID3D12Resource> = None;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

/// A buffer over title memory `[at, end)` (64 KiB aligned) in its twin, for
/// the title memory from `start` (renderer port 1's placement,
/// `crate::port::place_in`): the card reads and writes the twin there.
pub(crate) fn place(device: &ID3D12Device, at: u64, end: u64, start: u64) -> windows::core::Result<crate::inplace::Placed> {
    let t = of(at, end - at).and_then(|i| TWINS[i].get()).ok_or_else(windows::core::Error::empty)?;
    // (The card reads it from now on: its twin is kept up to date there.)
    note_used(at, end - at);
    let buffer = place_plain(device, &t._heap, at - t.start as u64, end - at)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Ok(crate::inplace::Placed { buffer, heap: t._heap.clone(), gpu, bias: start - at, keep: None })
}
