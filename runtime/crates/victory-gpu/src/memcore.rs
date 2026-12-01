//! Memory core v2, phase 1.
//!
//! The console's contract (GDKX: graphics memory overview, XMemVirtualAlloc, CopyPageMappingsX): what the GPU must
//! see of the CPU's writes is what was written before a submission; what the CPU must see of the GPU's is what was
//! written before a fence it waits for; page mappings of the GPU change on the GPU's timeline. Change detection only
//! has to answer "was page p written after asking n?" at a submission, thousands of times, from many threads.
//!
//! The layer kept that answer in a B-tree under one read-write lock (`watch::Journal`): every look took the lock and
//! walked the tree. Here it is a flat table: one 64-bit stamp per 64 KiB page of the address space (the number of the
//! last asking that found the page written), in pieces of 65,536 pages made on first write and never freed, read with
//! one atomic load per page and no lock. The journal still keeps the parts of pages and the submission's asked
//! ranges; every note it takes is mirrored here (`watch::Journal::note`), so the two always agree.
//!
//! `VICTORY_MEMCORE=0`: the old lookups only.

use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

const PIECE_BITS: usize = 16;
const PIECE: usize = 1 << PIECE_BITS;
/// 2^31 pages of 64 KiB: 128 TiB, a process's address space.
const PIECES: usize = 1 << 15;

type Piece = [AtomicU64; PIECE];

static TABLE: [AtomicPtr<Piece>; PIECES] = [const { AtomicPtr::new(std::ptr::null_mut()) }; PIECES];

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_MEMCORE").map_or(true, |v| v.trim() != "0"))
}

fn piece(page: usize, make: bool) -> Option<&'static Piece> {
    let slot = TABLE.get(page >> PIECE_BITS)?;
    let mut p = slot.load(Ordering::Acquire);
    if p.is_null() {
        if !make {
            return None;
        }
        // (Built on the heap: 512 KiB on a thread's stack could overflow it.)
        let slice: Box<[AtomicU64]> = (0..PIECE).map(|_| AtomicU64::new(0)).collect();
        let Ok(fresh): Result<Box<Piece>, _> = slice.try_into() else {
            return None;
        };
        let fresh = Box::into_raw(fresh);
        match slot.compare_exchange(std::ptr::null_mut(), fresh, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => p = fresh,
            Err(other) => {
                // SAFETY: made just now and not shared.
                drop(unsafe { Box::from_raw(fresh) });
                p = other;
            }
        }
    }
    // SAFETY: a piece, once made, is never freed.
    Some(unsafe { &*p })
}

/// Page `page` (a 64 KiB page number) was found written by asking `stamp`.
#[inline]
pub(crate) fn note(page: usize, stamp: u64) {
    if let Some(p) = piece(page, true) {
        p[page & (PIECE - 1)].fetch_max(stamp, Ordering::Release);
    }
}

/// The last asking that found `page` written (0: never).
#[inline]
pub(crate) fn stamp(page: usize) -> u64 {
    piece(page, false).map_or(0, |p| p[page & (PIECE - 1)].load(Ordering::Acquire))
}

/// Whether every page of `[first, last)` was last written no later than `taken(page)` says the copy has it.
pub(crate) fn clean(first: usize, last: usize, taken: impl Fn(usize) -> u64) -> bool {
    let mut page = first;
    while page < last {
        let end = ((page | (PIECE - 1)) + 1).min(last);
        match piece(page, false) {
            // Nothing in this piece was ever written.
            None => page = end,
            Some(p) => {
                while page < end {
                    if p[page & (PIECE - 1)].load(Ordering::Acquire) > taken(page) {
                        return false;
                    }
                    page += 1;
                }
            }
        }
    }
    true
}

/// Since the last report: looks answered here.
pub(crate) static LOOKS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn text(frames: f64) -> String {
    format!(" memory core v2 (VICTORY_MEMCORE): {:.0} looks a frame answered from the flat table, no lock;", LOOKS.swap(0, Ordering::Relaxed) as f64 / frames)
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamps_agree() {
        let base = 0x0123_4560usize;
        super::note(base, 7);
        super::note(base + 3, 9);
        assert_eq!(super::stamp(base), 7);
        assert!(super::clean(base, base + 4, |_| 9));
        assert!(!super::clean(base, base + 4, |p| if p == base + 3 { 8 } else { 9 }));
        assert!(super::clean(base + 70_000, base + 70_010, |_| 0));
    }
}
