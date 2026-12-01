//! scarlett-re (§74): nova, stage A (`VICTORY_NOVA=1`; off by default): the title's 32-bit graphics heap in the
//! card's own memory, which the CPU maps (a GPU upload heap), used in place.
//! (docs/diario.md, 2026-11-29; benches t1–t5).
//!
//! What it changes against renderer port 1 (`crate::port`): port 1 opens the heap's pages, in the PC's memory, as a
//! host heap; the card reads and writes them over the bus (13 GB/s, the GPU waits). Here the heap IS card memory
//! (GPU reads 425 GB/s, CPU writes 11 GB/s, T1/T3): the title's XMemVirtualAlloc of the placeholder gets the mapped
//! pointer of one GPU upload heap ([`arena`]); its five slices, their pages and the splits are bookkeeping only
//! (`victory_hle` xmem). Title buffers and windows in it are the arena's buffer in place ([`place_for`]): nothing is
//! copied, tracked, sent up or fetched back for them.
//!
//! What it costs: the CPU reading the heap reads card memory (T1: 0.014 GB/s with plain loads). The title's own CPU
//! reads (slices A and E, cached on the console) are what they are; ours are counted ([`log`]) and done with streaming
//! loads ([`read`], T5) where the code of ours reads title memory on the CPU: fills of constant buffers, the title's
//! buffer copies done on the CPU, descriptors. Constant buffers of descriptor tables on 256 bytes in the arena are not
//! filled at all: their view names the arena ([`constant`]), as the console's GPU reads them when it runs.
//!
//! What it assumes (as port 1): the address is above 4 GiB, which the title's CPU code takes (Ghidra, nova
//! hipoteses.md H1a: only offsets inside a slice are 32-bit); the heap's pages are mapped nowhere else (warned
//! otherwise, `victory_hle`); no tile mapping into it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::inplace::Placed;

const K64: u64 = 64 << 10;
/// The grid the layer cuts title memory outside buffers on (windows, `crate::shadow`): 4 MiB at most. The arena is
/// made this much larger on each side and the title's address aligned to it, so that every window touching the
/// title's heap lies in the arena whole (run nova-1: the first window started before the arena, was not placed, and
/// became a copy of card memory refreshed and compared with plain loads: 400-560 ms a frame).
const GRID: u64 = 4 << 20;

/// `VICTORY_NOVA=1`: stage A on.
pub fn nova_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_NOVA").is_ok_and(|v| v.trim() == "1"))
}

pub(crate) fn on() -> bool {
    nova_on()
}

struct Arena {
    start: u64,
    end: u64,
    heap: ID3D12Heap,
    buffer: ID3D12Resource,
    /// A second buffer over the same heap: the title's buffer copies inside the arena go from `buffer` to it on the
    /// card (a copy needs two resources; they alias the same bytes, and the ranges are checked not to overlap).
    twin: ID3D12Resource,
    gpu: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Arena {}

static ARENAS: Mutex<Vec<Arena>> = Mutex::new(Vec::new());
/// Lowest start and highest end of all arenas (both 0: none): the quick look of [`nova_in_arena`].
static BOUNDS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Since the start: arenas, their bytes, buffers/windows placed. Since the last line: views of constants named in
/// place, constants on 16 bytes left to a fill, CPU reads of ours (calls, bytes), of them descriptor reads.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
/// The title's address of the (first) arena, for offsets in the log.
static TITLE: AtomicU64 = AtomicU64::new(0);
/// CPU reads of ours since the last line by MiB of the title's heap (offset from [`TITLE`]): calls, bytes. Which
/// slice is read (run nova-2: 30 MB a frame, refreshes 8 times slower than with the heap in the PC's memory).
static CELLS: [[AtomicU64; 2]; 256] = [const { [const { AtomicU64::new(0) }; 2] }; 256];
/// Big reads whose call stack was told (the first few).
static BIG_TOLD: AtomicU64 = AtomicU64::new(0);

fn buffer_desc(bytes: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

/// The title's 32-bit graphics placeholder: `bytes` of card memory the CPU maps. Its CPU address, or `None` (the
/// caller does what it did before).
pub fn nova_arena(bytes: usize) -> Option<usize> {
    let host = crate::host::host()?;
    let asked = (bytes as u64).next_multiple_of(K64);
    let bytes = asked + 2 * GRID;
    let made = (|| -> windows::core::Result<Arena> {
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: bytes,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation; the out pointer is ours.
        unsafe { host.device.CreateHeap::<ID3D12Heap>(&raw const desc, &raw mut heap)? };
        let heap = heap.ok_or_else(windows::core::Error::empty)?;
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a buffer over the whole heap.
        unsafe {
            host.device.CreatePlacedResource(&heap, 0, &buffer_desc(bytes), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)?
        };
        let buffer = buffer.ok_or_else(windows::core::Error::empty)?;
        let mut twin: Option<ID3D12Resource> = None;
        // SAFETY: as above, over the same heap.
        unsafe {
            host.device.CreatePlacedResource(&heap, 0, &buffer_desc(bytes), D3D12_RESOURCE_STATE_COMMON, None, &mut twin)?
        };
        let twin = twin.ok_or_else(windows::core::Error::empty)?;
        let mut data = std::ptr::null_mut();
        // SAFETY: a mappable buffer; it stays mapped for good (the title's memory).
        unsafe { buffer.Map(0, None, Some(&mut data))? };
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let start = data as u64;
        Ok(Arena { start, end: start + bytes, heap, buffer, twin, gpu })
    })();
    match made {
        Ok(a) => {
            let at = a.start.next_multiple_of(GRID) as usize;
            let _ = TITLE.compare_exchange(0, at as u64, Ordering::Relaxed, Ordering::Relaxed);
            tracing::info!(
                at = format_args!("{:#x}", a.start),
                bytes,
                gpu = format_args!("{:#x}", a.gpu),
                title = format_args!("{at:#x}"),
                asked,
                "nova (stage A): the title's 32-bit graphics heap is card memory the CPU maps"
            );
            STATS[0].fetch_add(1, Ordering::Relaxed);
            STATS[1].fetch_add(bytes, Ordering::Relaxed);
            let mut arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
            arenas.push(a);
            let lo = arenas.iter().map(|a| a.start).min().unwrap_or(0);
            let hi = arenas.iter().map(|a| a.end).max().unwrap_or(0);
            BOUNDS[0].store(lo, Ordering::Relaxed);
            BOUNDS[1].store(hi, Ordering::Relaxed);
            Some(at)
        }
        Err(e) => {
            tracing::warn!(bytes, error = %e, "nova (stage A): no card memory for the 32-bit heap; as before");
            None
        }
    }
}

/// Whether `[at, at + len)` touches an arena (a quick look first: thousands of calls a frame).
pub fn nova_in_arena(at: usize, len: usize) -> bool {
    let hi = BOUNDS[1].load(Ordering::Relaxed);
    if hi == 0 {
        return false;
    }
    let (at, end) = (at as u64, (at as u64).saturating_add(len.max(1) as u64));
    at < hi && end > BOUNDS[0].load(Ordering::Relaxed)
}

/// The least bytes of a title buffer copy inside an arena done on the card at its place in the list (smaller ones
/// stay at submission on the CPU, as before: a fill of the same submission may read their destination there).
const COPY_ON_CARD: u64 = 64 << 10;

/// Since the last line: title buffer copies done on the card (count, bytes), and copies of at least
/// [`COPY_ON_CARD`] bytes out of an arena to memory outside it (count, bytes), left to the CPU.
static COPIES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// A title buffer copy of `len` bytes from `src` to `dst`: with both in one arena, not overlapping and at least
/// [`COPY_ON_CARD`] bytes, the destination (the twin buffer, offset) and the source (the buffer, offset) for a copy on
/// the card. `None`: as before.
pub(crate) fn copy_pair(dst: u64, src: u64, len: u64) -> Option<(ID3D12Resource, u64, ID3D12Resource, u64)> {
    if len < COPY_ON_CARD || !nova_in_arena(src as usize, len as usize) {
        return None;
    }
    let arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
    let inside = |a: &Arena, at: u64| a.start <= at && at + len <= a.end;
    let Some(a) = arenas.iter().find(|a| inside(a, src) && inside(a, dst)) else {
        COPIES[2].fetch_add(1, Ordering::Relaxed);
        COPIES[3].fetch_add(len, Ordering::Relaxed);
        return None;
    };
    if dst < src + len && src < dst + len {
        return None;
    }
    COPIES[0].fetch_add(1, Ordering::Relaxed);
    COPIES[1].fetch_add(len, Ordering::Relaxed);
    Some((a.twin.clone(), dst - a.start, a.buffer.clone(), src - a.start))
}

/// The arena holding all of `[at, at + len)`: its buffer, heap, GPU address of `at`, offset of `at` in the buffer.
fn holding(at: u64, len: u64) -> Option<(ID3D12Resource, ID3D12Heap, u64, u64)> {
    if !nova_in_arena(at as usize, len as usize) {
        return None;
    }
    let arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
    let a = arenas.iter().find(|a| a.start <= at && at + len.max(1) <= a.end)?;
    Some((a.buffer.clone(), a.heap.clone(), a.gpu + (at - a.start), at - a.start))
}

/// A title buffer or window in an arena: the arena's buffer, in place (`Shadow::placed`).
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    let (buffer, heap, gpu, bias) = holding(start, len)?;
    let n = STATS[2].fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 16 || n.is_power_of_two() {
        tracing::info!(start = format_args!("{start:#x}"), len, window, n, "nova (stage A): title memory in place in card memory");
    }
    Some(Placed { buffer, heap, gpu, bias })
}

/// A constant buffer view of a descriptor table at `address` (`size` bytes): with the address on 256 bytes in an
/// arena, the arena's buffer and the GPU address to name (no fill). `None`: as before (a fill).
pub(crate) fn constant(address: u64, size: u32) -> Option<(ID3D12Resource, u64)> {
    if !nova_in_arena(address as usize, size as usize) {
        return None;
    }
    let (buffer, _, gpu, _) = holding(address, u64::from(size).next_multiple_of(256))?;
    if gpu % 256 != 0 {
        STATS[4].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    STATS[3].fetch_add(1, Ordering::Relaxed);
    Some((buffer, gpu))
}

/// Copies `len` bytes of title memory at `src` (in an arena) to `dst` with streaming loads (card memory the CPU maps
/// is write-combined: plain loads are one bus read each, T1/T5). `descriptor`: counted as a descriptor read.
pub(crate) fn read(dst: *mut u8, src: *const u8, len: usize, descriptor: bool) {
    STATS[5].fetch_add(1, Ordering::Relaxed);
    STATS[6].fetch_add(len as u64, Ordering::Relaxed);
    if descriptor {
        STATS[7].fetch_add(1, Ordering::Relaxed);
    }
    let cell = ((src as u64).saturating_sub(TITLE.load(Ordering::Relaxed)) >> 20).min(255) as usize;
    CELLS[cell][0].fetch_add(1, Ordering::Relaxed);
    CELLS[cell][1].fetch_add(len as u64, Ordering::Relaxed);
    // (Run nova-3: the 30 KB reads of the start were title copies; the 1-2 MB ones of slice E are what is told now.)
    if len >= 1 << 20 && BIG_TOLD.fetch_add(1, Ordering::Relaxed) < 4 {
        let stack = std::backtrace::Backtrace::force_capture();
        tracing::warn!(
            src = format_args!("{:#x}", src as u64),
            offset_mb = (src as u64).saturating_sub(TITLE.load(Ordering::Relaxed)) >> 20,
            len,
            "nova (stage A): a big CPU read of ours from card memory; from:\n{stack}"
        );
    }
    if std::is_x86_feature_detected!("sse4.1") {
        // SAFETY: the caller vouches for both ranges; the feature is there.
        unsafe { stream_copy(dst, src, len) };
    } else {
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
}

/// `read`'s work: 16-byte streaming loads over the 16-byte lines that hold `[src, src + len)`, the bytes asked for
/// taken out of each.
#[target_feature(enable = "sse4.1")]
unsafe fn stream_copy(dst: *mut u8, src: *const u8, len: usize) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    if len == 0 {
        return;
    }
    let end = src as usize + len;
    let mut line = (src as usize) & !15;
    let mut out = 0usize;
    // One 16-byte line into `dst` (the part of it inside the range).
    let one = |line: usize, out: &mut usize| {
        let mut tmp = [0u8; 16];
        // SAFETY: a 16-byte aligned line of the arena (arenas are 64 KiB aligned and hold the range's lines).
        unsafe { _mm_storeu_si128(tmp.as_mut_ptr().cast::<__m128i>(), _mm_stream_load_si128(line as *mut __m128i)) };
        let from = (src as usize).max(line) - line;
        let to = end.min(line + 16) - line;
        // SAFETY: inside `dst`'s `len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(tmp.as_ptr().add(from), dst.add(*out), to - from) };
        *out += to - from;
    };
    // The first line, if the range begins inside it.
    if line < src as usize {
        one(line, &mut out);
        line += 16;
    }
    // Whole lines, four at a time (one 64-byte read of the bus), stored straight into `dst`.
    while line + 64 <= end {
        // SAFETY: four aligned lines inside the range; `dst + out` has 64 bytes left.
        unsafe {
            let s = line as *mut __m128i;
            let a = _mm_stream_load_si128(s);
            let b = _mm_stream_load_si128(s.add(1));
            let c = _mm_stream_load_si128(s.add(2));
            let d = _mm_stream_load_si128(s.add(3));
            let o = dst.add(out).cast::<__m128i>();
            _mm_storeu_si128(o, a);
            _mm_storeu_si128(o.add(1), b);
            _mm_storeu_si128(o.add(2), c);
            _mm_storeu_si128(o.add(3), d);
        }
        out += 64;
        line += 64;
    }
    while line < end {
        one(line, &mut out);
        line += 16;
    }
}

/// A read of `len` bytes at `src` by code of ours: from an arena, done here (true); else the caller reads.
pub(crate) fn read_if_arena(dst: *mut u8, src: *const u8, len: usize, descriptor: bool) -> bool {
    if !nova_in_arena(src as usize, len) {
        return false;
    }
    read(dst, src, len, descriptor);
    true
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let frames = frames.max(1.0);
    let take = |i: usize| STATS[i].swap(0, Ordering::Relaxed) as f64 / frames;
    let (named, filled, calls, bytes, descriptors) = (take(3), take(4), take(5), take(6), take(7));
    let mut cells: Vec<(usize, f64, f64)> = (0..256)
        .map(|i| (i, CELLS[i][0].swap(0, Ordering::Relaxed) as f64 / frames, CELLS[i][1].swap(0, Ordering::Relaxed) as f64 / frames))
        .filter(|c| c.2 > 0.0)
        .collect();
    cells.sort_by(|a, b| b.2.total_cmp(&a.2));
    let copies: Vec<f64> = COPIES.iter().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    let top: Vec<String> = cells.iter().take(8).map(|(i, n, b)| format!("{i} MB: {n:.0} reads {:.0} KB", b / 1024.0)).collect();
    tracing::info!(
        "nova (stage A): {} arena(s), {} MB of card memory; {} buffers/windows in place; per frame: constants named in \
         place {:.0}, on 16 bytes (filled) {:.0}, CPU reads of ours from card memory {:.0} ({:.1} KB), of them descriptors {:.0}; \
         most read (MB from the heap's start): {:?}; title copies on the card {:.1} ({:.0} KB), big ones out of card memory \
         to elsewhere left to the CPU {:.1} ({:.0} KB)",
        STATS[0].load(Ordering::Relaxed),
        STATS[1].load(Ordering::Relaxed) >> 20,
        STATS[2].load(Ordering::Relaxed),
        named,
        filled,
        calls,
        bytes / 1024.0,
        descriptors,
        top,
        copies[0],
        copies[1] / 1024.0,
        copies[2],
        copies[3] / 1024.0,
    );
}
