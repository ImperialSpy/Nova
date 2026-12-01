//! The title's writes into guarded view memory that do not go through a
//! fault that opens the block (`crate::watch`): its bytes are put in through
//! our own view of the same pages (`crate::inplace`), which no guard covers,
//! and the block is told as written (`crate::watch::put_beside`). The block
//! stays read-only, so neither this write nor the block's next taking changes
//! a protection.
//!
//! A change of protection is some 5 us in the game's process, one at a time
//! whoever asks; a frame had 590 write faults, and made as many blocks
//! read-only again (run faults-1). What faults is, by the time spent in it,
//! for a third the title's `memcpy`, and for most of the rest single stores
//! into objects that lie in memory some buffer's copy covers: a flag, a
//! reference count, the link of a free list.
//!
//! - [`import`]: the title's `memcpy`, `memmove` and `memset` are ours
//!   (`VICTORY_COPY_BESIDE=1`; off unless asked for). They look at the bits
//!   of the blocks they write and go to the runtime's own, but for the parts
//!   that lie in guarded blocks.
//! - [`store`]: a store that faults is done here, and the thread goes on
//!   behind it (`VICTORY_STORE_BESIDE=1`; off unless asked for). Nothing of
//!   the title's code is known ahead: the instruction is read where it
//!   faulted, and one that is not understood opens the block as before. So
//!   does a block's fifth store since it was taken, and one at a place in the
//!   code most of whose blocks come to that ([`SITES`]): code that fills a
//!   block would fault at every store.

mod decode;

use crate::watch::Beside;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Diagnostics, since the start: copies of the title's that put bytes beside
/// the guards, blocks they did so in, blocks they opened instead; stores done
/// beside the guards, faulting stores not understood, and blocks opened
/// because too many came; stores and parts of copies that left the memory as
/// it was, and were not made; descriptors copied onto themselves.
pub(crate) static DONE: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

fn add(what: usize) {
    DONE[what].fetch_add(1, Relaxed);
}

fn copies_on() -> bool {
    #[cfg(test)]
    if ON_IN_TEST.get() {
        return true;
    }
    crate::asked_for!("VICTORY_COPY_BESIDE")
}

fn stores_on() -> bool {
    #[cfg(test)]
    if ON_IN_TEST.get() {
        return true;
    }
    crate::asked_for!("VICTORY_STORE_BESIDE")
}

#[cfg(test)]
thread_local! {
    /// Both, for this thread's writes.
    pub(crate) static ON_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The runtime's own `memcpy`, `memmove` and `memset`.
static REAL: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

type Copy = unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8;
type Set = unsafe extern "system-unwind" fn(*mut u8, i32, usize) -> *mut u8;

/// What the title's import of `name`, which the host has at `address`, is
/// bound to.
pub fn import(name: &str, address: usize) -> usize {
    let (which, ours) = match name {
        "memcpy" => (0, copy as *const () as usize),
        "memmove" => (1, shift as *const () as usize),
        "memset" => (2, set as *const () as usize),
        _ => return address,
    };
    #[cfg(feature = "diagnostics")]
    let on = crate::ab::bit("VICTORY_COPY_BESIDE").is_some() || copies_on();
    #[cfg(not(feature = "diagnostics"))]
    let on = copies_on();
    if !on {
        return address;
    }
    REAL[which].store(address, Relaxed);
    ours
}

#[cfg(test)]
pub(crate) fn copy_for_test(real: usize) -> usize {
    REAL[0].store(real, Relaxed);
    copy as *const () as usize
}

/// The most a block takes of copies beside its guard before it is opened; a
/// store counts as [`A_STORE`].
pub(crate) const MOST: u32 = 32;
const A_STORE: u32 = 8;

unsafe extern "system-unwind" fn copy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the title's copy, as it asked for it, by the function it asked.
    unsafe { copied(to, from, n, REAL[0].load(Relaxed)) }
}

unsafe extern "system-unwind" fn shift(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: as above.
    unsafe { copied(to, from, n, REAL[1].load(Relaxed)) }
}

/// # Safety
/// `real` copies as `memcpy` (or `memmove`) does, `to`, `from` and `n` are
/// the title's.
#[inline]
unsafe fn copied(to: *mut u8, from: *const u8, n: usize, real: usize) -> *mut u8 {
    // SAFETY: the host's function, noted by `import` before the title ran.
    let real: Copy = unsafe { std::mem::transmute(real) };
    if n == 0 || !crate::watch::guards_any(to as usize, n) || !copies_on() || overlap(to as usize, from as usize, n) {
        // SAFETY: by the caller.
        return unsafe { real(to, from, n) };
    }
    let same = |at: usize, offset: usize, len: usize| {
        // SAFETY: both are the title's, the one read-only by our hand, the other read by it next.
        unsafe { std::slice::from_raw_parts(at as *const u8, len) == std::slice::from_raw_parts(from.add(offset), len) }
    };
    in_pieces(to as usize, n, same, |at, offset, len| {
        // SAFETY: a part of what the title asked for; or the same bytes at
        // our view of the pages.
        unsafe { real(at as *mut u8, from.add(offset), len) };
    });
    to
}

unsafe extern "system-unwind" fn set(to: *mut u8, byte: i32, n: usize) -> *mut u8 {
    // SAFETY: as in `copied`.
    let real: Set = unsafe { std::mem::transmute(REAL[2].load(Relaxed)) };
    if n == 0 || !crate::watch::guards_any(to as usize, n) || !copies_on() {
        // SAFETY: the title's, as it asked for it.
        return unsafe { real(to, byte, n) };
    }
    let same = |at: usize, _: usize, len: usize| {
        // SAFETY: the title's, read-only by our hand.
        unsafe { std::slice::from_raw_parts(at as *const u8, len) }.iter().all(|&there| there == byte as u8)
    };
    in_pieces(to as usize, n, same, |at, _, len| {
        // SAFETY: as in `copied`.
        unsafe { real(at as *mut u8, byte, len) };
    });
    to
}

/// Bytes of the title's that we put into its memory for it (a descriptor it
/// has copied): as a copy of its own, but what is there already is never
/// written (`VICTORY_SAME_RECORDS=0`: always).
///
/// # Safety
/// `[from, from + n)` and `[to, to + n)` are the title's.
pub(crate) unsafe fn put(to: *mut u8, from: *const u8, n: usize) {
    // SAFETY: by the caller.
    unsafe {
        let there = || std::slice::from_raw_parts(to.cast_const(), n) == std::slice::from_raw_parts(from, n);
        if crate::toggled!("VICTORY_SAME_RECORDS") && there() {
            add(8);
            return;
        }
        // scarlett-re (§61): descriptor records go in through our view of the page, the block left guarded and clean
        // (`quiet_descriptors`): 35,086 faults of a run were this copy (descriptor::copy_simple), each opening a block of
        // shared memory that was then refreshed for bytes only the layer reads.
        if n != 0 && !overlap(to as usize, from as usize, n) && quiet_descriptors(to, n, |at, offset, len| {
            std::ptr::copy_nonoverlapping(from.add(offset), at as *mut u8, len)
        }) {
            return;
        }
        if n == 0 || !copies_on() || !crate::watch::guards_any(to as usize, n) || overlap(to as usize, from as usize, n) {
            std::ptr::copy(from, to, n);
            return;
        }
        in_pieces(to as usize, n, |_, _, _| false, |at, offset, len| std::ptr::copy_nonoverlapping(from.add(offset), at as *mut u8, len));
    }
}

/// scarlett-re (§61): `VICTORY_QUIET_DESCRIPTORS` (on unless `=0`): the layer's own descriptor records in title
/// memory (`crate::descriptor`: `record`, `copy_simple`, render target views) are written through our view of the page
/// and the block is not told as written. Nothing but the layer reads those words (the host heaps are written at once
/// by `mirror`), and the title, copying descriptors later, reads them at its own addresses: the same physical bytes.
fn quiet_descriptors_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_QUIET_DESCRIPTORS").map_or(true, |v| v.trim() != "0"))
}

/// Writes `[to, to + n)` piece by piece with `put(at, offset, len)`: a piece in a guarded block through our view of
/// its page (left clean), any other at the title's address. `false` (nothing written): off, or a guarded piece has
/// no view of ours (the caller writes it as before).
pub(crate) fn quiet_descriptors(to: *mut u8, n: usize, put: impl Fn(usize, usize, usize)) -> bool {
    const BLOCK: usize = crate::watch::PAGE;
    if !quiet_descriptors_on() || !crate::watch::guards_any(to as usize, n) {
        return false;
    }
    let mut offset = 0;
    while offset < n {
        let at = to as usize + offset;
        let len = (BLOCK - at % BLOCK).min(n - offset);
        // A guarded piece through our view, left clean; where there is none (or the block is not guarded) at the
        // title's address, as before (a guarded one then faults and is opened, as it always was).
        if crate::watch::guards_any(at, len) && crate::watch::put_quiet(at / BLOCK, |delta| put(at.wrapping_add(delta), offset, len)) {
            QUIET_STATS[4].fetch_add(1, Relaxed);
        } else {
            put(at, offset, len);
        }
        offset += len;
    }
    true
}

/// Whether the two ranges meet, if only in a block (of which only one might
/// be written at another address).
fn overlap(to: usize, from: usize, n: usize) -> bool {
    const BLOCK: usize = crate::watch::PAGE;
    let (first, last) = (to / BLOCK * BLOCK, to.saturating_add(n).next_multiple_of(BLOCK));
    from < last && first < from.saturating_add(n)
}

/// Does `[to, to + n)` block by block: `put(at, offset, len)` with the
/// address to write at, the title's or ours.
///
/// What is there already (`same`, of a part in one guarded block) is not
/// written.
fn in_pieces(to: usize, n: usize, same: impl Fn(usize, usize, usize) -> bool, put: impl Fn(usize, usize, usize)) {
    const BLOCK: usize = crate::watch::PAGE;
    add(0);
    let mut offset = 0;
    while offset < n {
        let at = to + offset;
        let len = (BLOCK - at % BLOCK).min(n - offset);
        if crate::watch::guards_any(at, len) {
            if same(at, offset, len) {
                add(7);
                offset += len;
                continue;
            }
            match crate::watch::put_beside(at / BLOCK, 1, |delta| put(at.wrapping_add(delta), offset, len)) {
                Beside::Done => {
                    add(1);
                    offset += len;
                    continue;
                }
                // Opened with no fault: the next copies here are plain ones.
                _ => crate::watch::opened_for_writing(at),
            }
            add(2);
        }
        put(at, offset, len);
        offset += len;
    }
}

/// Places of the title's code whose stores faulted, by a hash of the address:
/// the stores done beside the guards (the low half) and the blocks that had
/// too many of them (the high half).
static SITES: [AtomicU64; 1 << 10] = [const { AtomicU64::new(0) }; 1 << 10];

fn site(rip: usize) -> &'static AtomicU64 {
    &SITES[(rip as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> 54 & 1023]
}

/// Whether a site's stores come one to a block, as far as is known.
fn sparse(counts: u64) -> bool {
    let (done, full) = (counts & 0xffff_ffff, counts >> 32);
    full < 4 || full * 12 < done
}

/// Faulting stores by their place in the title's code: the place, and how
/// many left the memory as it was (the low half) or did not (the high one).
static LEARNED: [(AtomicUsize, AtomicU64); 1 << 9] = [const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 1 << 9];

/// A store at `rip` would leave the memory as it is, or not. With
/// `VICTORY_WRITE_SITES=<file>`, a place that can be made to look first
/// (`can_look`) and mostly left it is written into that file, for the next
/// start (`victory_loader::write_sites`).
fn learn(rip: usize, same: bool, can_look: bool) {
    let slot = &LEARNED[(rip as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> 55 & 511];
    let there = slot.0.compare_exchange(0, rip, Relaxed, Relaxed).unwrap_or_else(|there| there);
    if there != 0 && there != rip {
        return;
    }
    let counts = slot.1.fetch_add(if same { 1 } else { 1 << 32 }, Relaxed);
    let (stayed, changed) = (counts & 0xffff_ffff, counts >> 32);
    if !same || !can_look || stayed != 256 || changed * 4 > stayed {
        return;
    }
    let Some(file) = std::env::var_os("VICTORY_WRITE_SITES") else {
        return;
    };
    // (Not here, under a fault of the title's.)
    std::thread::spawn(move || {
        let Some((image, offset)) = place(rip) else {
            return;
        };
        use std::io::Write;
        let line = format!("{image} {offset:x}\n");
        let known = std::fs::read_to_string(&file).unwrap_or_default();
        if known.lines().any(|l| l.starts_with(line.trim_end())) {
            return;
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(&file) {
            let _ = file.write_all(line.as_bytes());
        }
        tracing::info!(image, offset = format_args!("{offset:#x}"), stayed, changed, "a write of the title's that mostly changes nothing, noted");
    });
}

/// The file name of the image `address` is in, and where in it.
fn place(address: usize) -> Option<(String, usize)> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
    };
    const FLAGS: u32 = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let mut module = std::ptr::null_mut();
    let mut name = [0u16; 1024];
    // SAFETY: an address, and room for the answers.
    let n = unsafe {
        if GetModuleHandleExW(FLAGS, address as *const u16, &mut module) == 0 {
            return None;
        }
        GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32)
    } as usize;
    let path = String::from_utf16_lossy(&name[..n]);
    let file = path.rsplit(['\\', '/']).next()?.to_owned();
    (!file.is_empty()).then(|| (file, address - module as usize))
}

/// The places with the most faulting stores, for the log: offset in its
/// image, how many left the memory as it was, how many did not.
#[cfg(feature = "diagnostics")]
pub(crate) fn busiest() -> String {
    let mut all: Vec<(u64, u64, usize)> = LEARNED
        .iter()
        .map(|(rip, counts)| (counts.load(Relaxed), rip.load(Relaxed)))
        .filter(|s| s.1 != 0)
        .map(|(counts, rip)| (counts & 0xffff_ffff, counts >> 32, rip))
        .collect();
    all.sort_unstable_by_key(|s| std::cmp::Reverse(s.0 + s.1));
    let of = |&(stayed, changed, rip): &(u64, u64, usize)| {
        let (image, offset) = place(rip).unwrap_or_default();
        format!("{}+{offset:x} {stayed}/{changed}", image.chars().skip(14).take(4).collect::<String>())
    };
    all.iter().take(16).map(of).collect::<Vec<_>>().join(", ")
}

/// Does the store that faulted at `at`, a byte of a guarded block, beside the
/// guards; `false` if it is to open the block (and nothing was done).
pub(crate) fn store(context: &mut windows_sys::Win32::System::Diagnostics::Debug::CONTEXT, at: usize) -> bool {
    if !stores_on() {
        return false;
    }
    let rip = context.Rip as usize;
    let site = site(rip);
    let counts = site.load(Relaxed);
    let mut code = [0u8; 15];
    // (To the end of the page if the next is not there.)
    let left = 4096 - rip % 4096;
    let there = crate::host::read_into(rip as *const u8, &mut code) || {
        let n = left.min(15);
        n < 15 && crate::host::read_into(rip as *const u8, &mut code[..n])
    };
    let Some(store) = there.then(|| decode::store(&code, context)).flatten() else {
        add(4);
        return false;
    };
    const BLOCK: usize = crate::watch::PAGE;
    let end = store.at.wrapping_add(store.size);
    if !(store.at..end).contains(&at) || store.at / BLOCK != (end - 1) / BLOCK {
        add(4);
        return false;
    }
    // SAFETY: a guarded block's, which can be read.
    if let Some((same, flags)) = unsafe { store.same(context) } {
        learn(rip, same, store.can_look(&code));
        if same && crate::watch::nothing_put(store.at / BLOCK) {
            context.EFlags = flags;
            context.Rip += store.len as u64;
            add(6);
            return true;
        }
    }
    if !sparse(counts) {
        // Looked at anew some time.
        if site.fetch_add(1 << 32, Relaxed) >> 32 > 4096 {
            site.store(0, Relaxed);
        }
        return false;
    }
    let mut done = false;
    let put = crate::watch::put_beside(store.at / BLOCK, A_STORE, |delta| {
        // SAFETY: the bytes the title is storing to, at our view of them.
        done = unsafe { store.run(context, store.at.wrapping_add(delta)) };
    });
    if put != Beside::Done {
        if put == Beside::Full {
            site.fetch_add(1 << 32, Relaxed);
            add(5);
        }
        return false;
    }
    if !done {
        // (A locked one that is not aligned: told as written for nothing.)
        add(4);
        return false;
    }
    context.Rip += store.len as u64;
    site.fetch_add(1, Relaxed);
    add(3);
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Stored, rip, at / BLOCK, 0);
    true
}

// scarlett-re (§56): stores of the title's that are engine bookkeeping, read in Ghidra (game_scarlett_master.exe,
// addresses at the image's preferred base): reference counts, flags and free lists of C++ objects that lie in memory
// some GPU buffer's copy covers. The GPU reads none of those bytes, so such a store is done through our own view of
// the page and the block is NOT told as written: it stays guarded and clean, nothing refreshes, reprotects or asks
// for it. (Our copies keep the old bytes of those fields: nothing on the GPU reads them.)
// `VICTORY_QUIET_SITES`: 3 (default) all below, 2 not the shared memory allocator, 1 the reference counts only, 0 off.
// (from, to, level, kind): instructions of the title in [from, to) whose stores are of that kind (None: any).
const QUIET: [(usize, usize, u8, Option<decode::Kind>); 24] = {
    use decode::Kind::{Count, Flag};
    [
        // FUN_144dd1ca0: release by kind (switch on obj+0xf), LOCK dec of reference counts.
        (0x1_44dd_1ca0, 0x1_44dd_1d70, 1, Some(Count)),
        // FUN_144dd1d70: release of two objects, LOCK dec at +0x10.
        (0x1_44dd_1d70, 0x1_44dd_1dd0, 1, Some(Count)),
        // FUN_144f38b80: release by kind, LOCK dec at +0x10.
        (0x1_44f3_8b80, 0x1_44f3_8c80, 1, Some(Count)),
        // FUN_144e4e3b0: a node of the engine's pool allocator filled, addref (LOCK inc at +0x10).
        (0x1_44e4_e3d4, 0x1_44e4_e3d5, 1, None),
        (0x1_44e4_e3b0, 0x1_44e4_e480, 1, Some(Count)),
        // FUN_140188430: pool allocator, free list.
        (0x1_4018_849c, 0x1_4018_849d, 1, None),
        // FUN_144e9d290: `obj+0x9e |= 1` at its start on a drawable-like object (4 LOD pointers at +0x50).
        (0x1_44e9_d290, 0x1_44e9_d2c0, 2, Some(Flag)),
        // FUN_144e9d800 (called from it): `item+0x31 |= 0x80` on every item of the object's 4 LOD lists.
        (0x1_44e9_d800, 0x1_44e9_d900, 2, Some(Flag)),
        // FUN_144e4e3b0's flag bits on the node and its container.
        (0x1_44e4_e3b0, 0x1_44e4_e480, 2, Some(Flag)),
        // Level 3, shared memory (objdump of the exe at each site): the engine's pool allocator's 0x18-byte list
        // nodes {next, object, u32} and free-list heads, its pool counters.
        (0x14018849c, 0x14018849d, 3, None), // FUN_140188430: node.next
        (0x14018849f, 0x1401884a0, 3, None), // FUN_140188430: free-list head = node
        (0x140188504, 0x140188505, 3, None), // FUN_140188430: node.object
        (0x14018850d, 0x14018850e, 3, None), // FUN_140188430: node.u32
        (0x142474afc, 0x142474afd, 3, None), // FUN_142474a90 (same allocator, other pool): node.next
        (0x142474aff, 0x142474b00, 3, None), // FUN_142474a90: free-list head
        (0x142474b64, 0x142474b65, 3, None), // FUN_142474a90: node.object
        (0x142474b6d, 0x142474b6e, 3, None), // FUN_142474a90: node.u32
        (0x144e9b4d2, 0x144e9b4d3, 3, None), // FUN_144e9b480: list link
        (0x144e9b4e2, 0x144e9b4e3, 3, None), // FUN_144e9b480: node.next = 0
        (0x144e9b4e9, 0x144e9b4ea, 3, None), // FUN_144e9b480: node.object
        (0x144e9b4f6, 0x144e9b4f7, 3, None), // FUN_144e9b480: node.u32
        (0x144e9b4ff, 0x144e9b500, 3, None), // FUN_144e9b480: list head = node
        (0x145244e6d, 0x145244e6e, 3, None), // FUN_145244d50: pool item link
        (0x145244e78, 0x145244e79, 3, None), // FUN_145244d50: lock cmpxchg of the pool counter
    ]
};
const PREFERRED: usize = 0x1_4000_0000;

fn quiet_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_QUIET_SITES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(3))
}

/// Done quietly; the instruction not understood; no view of ours to write through; a block past its budget (opened
/// as before).
pub(crate) static QUIET_STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The most quiet stores into one block in one tick of the system's clock (16 ms, about a frame): the block stays
/// read-only, so each of them faults (a few microseconds on the title's thread); a block written more often than
/// this is opened as before, and its next stores run at full speed until it is taken again.
const QUIET_MOST: u64 = 48;
/// By block, hashed: (tick << 16) | stores in that tick.
static QUIET_BUDGET: [AtomicU64; 4096] = [const { AtomicU64::new(0) }; 4096];

fn quiet_budget(block: usize) -> bool {
    let tick = crate::host::coarse_ms() >> 4;
    let slot = &QUIET_BUDGET[(block.wrapping_mul(0x9E37_79B9) >> 7) % 4096];
    let was = slot.load(Relaxed);
    let n = if was >> 16 == tick & ((1 << 48) - 1) { (was & 0xffff) + 1 } else { 1 };
    slot.store((tick << 16) | n.min(0xffff), Relaxed);
    n <= QUIET_MOST
}

/// The title's image base (0: not known yet) and its end.
static TITLE: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// The instruction's address at the image's preferred base, if it is in one of [`QUIET`]'s ranges of this level.
fn quiet_site(rip: usize) -> Option<usize> {
    let level = quiet_level();
    if level == 0 {
        return None;
    }
    let inside = |at: usize| QUIET.iter().any(|&(from, to, l, _)| (from..to).contains(&at) && l <= level);
    let (base, end) = (TITLE[0].load(Relaxed), TITLE[1].load(Relaxed));
    let base = if base != 0 && (base..end).contains(&rip) {
        base
    } else {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        if unsafe { VirtualQuery(rip as *const _, &mut info, size_of_val(&info)) } == 0 {
            return None;
        }
        let base = info.AllocationBase as usize;
        let at = rip.wrapping_sub(base).wrapping_add(PREFERRED);
        if !inside(at) {
            return None;
        }
        // Only the title's image has these: kept for the next look (its size: the image's code reaches past them).
        TITLE[1].store(base + 0x800_0000, Relaxed);
        TITLE[0].store(base, Relaxed);
        return Some(at);
    };
    let at = rip - base + PREFERRED;
    inside(at).then_some(at)
}

/// A faulting store at one of [`QUIET`]'s sites: done through our view of the page, the block left guarded and not
/// told as written. `false`: not such a store (or it cannot be done so): the fault goes on as before.
pub(crate) fn quiet_store(context: &mut windows_sys::Win32::System::Diagnostics::Debug::CONTEXT, at: usize) -> bool {
    let rip = context.Rip as usize;
    let Some(site) = quiet_site(rip) else {
        return false;
    };
    let mut code = [0u8; 15];
    let left = 4096 - rip % 4096;
    let there = crate::host::read_into(rip as *const u8, &mut code) || {
        let n = left.min(15);
        n < 15 && crate::host::read_into(rip as *const u8, &mut code[..n])
    };
    let Some(store) = there.then(|| decode::store(&code, context)).flatten() else {
        QUIET_STATS[1].fetch_add(1, Relaxed);
        return false;
    };
    // Of the kind its range is for (a store of another kind there opens the block as before).
    let level = quiet_level();
    let kind = store.kind();
    if !QUIET.iter().any(|&(from, to, l, k)| (from..to).contains(&site) && l <= level && k.is_none_or(|k| k == kind)) {
        QUIET_STATS[1].fetch_add(1, Relaxed);
        return false;
    }
    const BLOCK: usize = crate::watch::PAGE;
    let end = store.at.wrapping_add(store.size);
    if !(store.at..end).contains(&at) || store.at / BLOCK != (end - 1) / BLOCK {
        QUIET_STATS[1].fetch_add(1, Relaxed);
        return false;
    }
    if !quiet_budget(store.at / BLOCK) {
        QUIET_STATS[3].fetch_add(1, Relaxed);
        return false;
    }
    let mut done = false;
    let put = crate::watch::put_quiet(store.at / BLOCK, |delta| {
        // SAFETY: the bytes the title is storing to, at our view of them.
        done = unsafe { store.run(context, store.at.wrapping_add(delta)) };
    });
    if !put {
        QUIET_STATS[2].fetch_add(1, Relaxed);
        return false;
    }
    if !done {
        QUIET_STATS[1].fetch_add(1, Relaxed);
        return false;
    }
    context.Rip += store.len as u64;
    QUIET_STATS[0].fetch_add(1, Relaxed);
    true
}

pub(crate) fn quiet_text(frames: f64) -> String {
    let q: Vec<f64> = QUIET_STATS.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
    format!(" quiet stores/frame (VICTORY_QUIET_SITES={}): {:.0} done (each a fault on the title's thread), {:.0} not understood, {:.0} no view of ours, {:.0} over the block's budget (opened as before); descriptor records put quietly: {:.0};", quiet_level(), q[0], q[1], q[2], q[3], q[4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_that_fill_blocks_are_told_from_others() {
        assert!(sparse(0) && sparse(1000) && sparse(3 << 32));
        assert!(!sparse(4 << 32 | 16) && sparse(4 << 32 | 60));
    }

    #[test]
    fn copies_that_meet_are_left_to_the_runtime() {
        const B: usize = crate::watch::PAGE;
        assert!(overlap(10 * B + 5, 10 * B + 900, 8), "in one block");
        assert!(!overlap(10 * B + 5, 12 * B, 8) && !overlap(10 * B, 9 * B, B));
        assert!(overlap(10 * B, 9 * B, B + 1));
    }
}
