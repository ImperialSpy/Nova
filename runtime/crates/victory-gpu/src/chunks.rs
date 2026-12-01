//! scarlett-re (§63): the contract of the title's chunk allocator, read in Ghidra and the executable
//! (game_scarlett_master.exe, addresses at its preferred base 0x140000000; NOTES.md §61-§63).
//!
//! What the title does: its per-draw constants, instance matrices and small upload buffers are bump allocations
//! (downwards) in fixed-size chunks of one area of its shared memory, each written once right after it is
//! allocated (`FUN_1400378c0`: allocate, `memcpy`, bind). A recording context holds its current chunk and cursor
//! (context + 0x12780: +0x88 the chunk's record, +0x90 the cursor); each chunk's record (0x58 bytes, a table
//! indexed by the chunk's place in the area) names its owner (+0x40, zero when the chunk is back in the free list)
//! and its base (+0x10); the last 0x18 bytes of a chunk hold its fence node.
//!
//! What the layer did: every refresh of a view into that area asked the guards or the kernel what changed, and a
//! frame has thousands of them, nearly all with nothing new; every first write to a 64 KiB block faulted.
//!
//! What is done here: at the start of each submission the record table is read (one read, about a hundred
//! entries) and, for each chunk with an owner, what was written since the last look is told: in the owner's
//! current chunk from its cursor up to where the cursor was, in a chunk that filled up since, all of it. The area
//! is then answered from what was told alone (`crate::watch::told_alone`): no guard, no kernel call. What is told
//! once is told again at the next submission too, for a thread whose `memcpy` was not done when the cursor was
//! read (a copy too many, never one too few).
//!
//! `VICTORY_CHUNK_CONTRACT=1`: on (off by default until what it misses is found, NOTES §63).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

const PREFERRED: usize = 0x1_4000_0000;
/// The area's base (u64), the record table (u64), the chunk's size (u32), the area's size (u64).
const AREA_BASE: usize = 0x1_475d_f1b8;
const RECORDS: usize = 0x1_475d_f1c0;
const CHUNK_SIZE: usize = 0x1_475d_f1cc;
const AREA_SIZE: usize = 0x1_475d_f1d0;
const RECORD: usize = 0x58;
const ALLOCATOR: usize = 0x12780;

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // Off unless asked (=1): with it the protagonist's face went still and black textures came in a corridor
    // (log_classes_20261129-044357): something writes the area that the contract does not see yet (NOTES §63).
    *ON.get_or_init(|| std::env::var("VICTORY_CHUNK_CONTRACT").is_ok_and(|v| v.trim() == "1"))
}

/// How many later looks tell a range again (`VICTORY_CHUNK_AGAIN`, 1 since §64: with 3 the copies went 37 -> 67 MB a frame): a copy too many, never one too few.
fn again() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    1 + *N.get_or_init(|| std::env::var("VICTORY_CHUNK_AGAIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1))
}

/// The area as last read (both 0: not known, nothing answered from the contract).
static AREA: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// scarlett-re (§66): the area as the title's globals say now (contract on or not); `None` before it is made.
pub(crate) fn area_now() -> Option<(usize, usize)> {
    // (Made once, at the start, and kept: read from the globals until found, then remembered.)
    static FOUND: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
    if FOUND[0].load(Relaxed) != 0 {
        return Some((FOUND[0].load(Relaxed), FOUND[1].load(Relaxed)));
    }
    let found = area_read()?;
    FOUND[1].store(found.1, Relaxed);
    FOUND[0].store(found.0, Relaxed);
    Some(found)
}

fn area_read() -> Option<(usize, usize)> {
    let base_image = crate::title_image();
    if base_image == 0 {
        return None;
    }
    let at = |ghidra: usize| ghidra - PREFERRED + base_image;
    let (area, size) = (u64_at(at(AREA_BASE))?, u64_at(at(AREA_SIZE))?);
    (area != 0 && size != 0).then_some((area, area + size))
}

/// The area, once the contract answers for it.
pub(crate) fn area_bounds() -> Option<(usize, usize)> {
    let (a, b) = (AREA[0].load(Relaxed), AREA[1].load(Relaxed));
    (a != 0).then_some((a, b))
}

/// Whether `[start, end)` lies in the chunk area and is answered from what the contract tells.
pub(crate) fn in_area(start: usize, end: usize) -> bool {
    let (a, b) = (AREA[0].load(Relaxed), AREA[1].load(Relaxed));
    a != 0 && start >= a && end <= b && start < end
}

struct State {
    /// By record address: its owner, the stamp of the chunk's taking (its fence node's value), and the cursor
    /// last seen in it (the chunk's base: all of it told).
    seen: HashMap<usize, (usize, u32, usize)>,
    /// What the last looks told, told again by this one (`again`).
    last: std::collections::VecDeque<Vec<(usize, usize)>>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Since the last report: looks, chunks with an owner, ranges told, bytes told, records read wrongly.
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    crate::host::read_into(at as *const u8, &mut b).then_some(b)
}

fn u64_at(at: usize) -> Option<usize> {
    read::<8>(at).map(|b| u64::from_le_bytes(b) as usize)
}

/// At the start of a submission: what the title wrote in its chunks since the last look is told.
pub(crate) fn scan() {
    if !on() {
        return;
    }
    let base_image = crate::title_image();
    if base_image == 0 {
        return;
    }
    let at = |ghidra: usize| ghidra - PREFERRED + base_image;
    let (Some(area), Some(records), Some(size_b), Some(area_size)) =
        (u64_at(at(AREA_BASE)), u64_at(at(RECORDS)), read::<4>(at(CHUNK_SIZE)), u64_at(at(AREA_SIZE)))
    else {
        return;
    };
    let chunk = u32::from_le_bytes(size_b) as usize;
    if area == 0 || records == 0 || chunk < 0x1000 || area_size < chunk || area_size / chunk > 1 << 16 {
        return;
    }
    let n = area_size / chunk;
    RECORDS_AT.store(records, Relaxed);
    let mut table = vec![0u8; n * RECORD];
    if !crate::host::read_into(records as *const u8, &mut table) {
        return;
    }
    STATS[0].fetch_add(1, Relaxed);
    let field = |i: usize, off: usize| u64::from_le_bytes(table[i * RECORD + off..i * RECORD + off + 8].try_into().unwrap()) as usize;
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(|| State { seen: HashMap::new(), last: std::collections::VecDeque::new() });
    let mut told: Vec<(usize, usize)> = Vec::new();
    let mut live = std::collections::HashSet::new();
    for i in 0..n {
        let rec = records + i * RECORD;
        let owner = field(i, 0x40);
        if owner == 0 {
            continue;
        }
        let base = field(i, 0x10);
        let top = base.wrapping_add(chunk);
        if base < area || top > area + area_size {
            STATS[4].fetch_add(1, Relaxed);
            continue;
        }
        live.insert(rec);
        STATS[1].fetch_add(1, Relaxed);
        // The fence node in the chunk's last 0x18 bytes, written when it was taken: its value tells one taking
        // from the next (a chunk given back and taken again between two looks).
        let stamp = read::<4>(top - 0x18 + 0x10).map_or(0, u32::from_le_bytes);
        let before = st.seen.get(&rec).copied().filter(|&(o, t, _)| o == owner && t == stamp).map(|(_, _, c)| c);
        // The owner's allocator: its current chunk's record and cursor.
        let current = read::<16>(owner + ALLOCATOR + 0x88).map(|b| {
            (u64::from_le_bytes(b[..8].try_into().unwrap()) as usize, u64::from_le_bytes(b[8..].try_into().unwrap()) as usize)
        });
        match current {
            Some((cur, cursor)) if cur == rec && (base..=top).contains(&cursor) => {
                // Allocations go down: a cursor above the one seen is a new taking (all of it from the cursor up).
                let from = cursor;
                let to = match before {
                    Some(c) if c >= from => c,
                    _ => top,
                };
                if to > from {
                    told.push((from, to));
                }
                st.seen.insert(rec, (owner, stamp, cursor));
            }
            Some(_) => {
                // Not (or no longer) the owner's current chunk: what was not told of it yet, once.
                match before {
                    Some(c) if c == base => {}
                    Some(c) => told.push((base, c.clamp(base, top))),
                    None => told.push((base, top)),
                }
                st.seen.insert(rec, (owner, stamp, base));
            }
            None => {
                STATS[4].fetch_add(1, Relaxed);
                told.push((base, top));
                st.seen.insert(rec, (owner, stamp, base));
            }
        }
    }
    st.seen.retain(|rec, _| live.contains(rec));
    // scarlett-re (§64): what the last audit found written and not told, now that this look told what it found.
    judge_suspects(&told, area, chunk, |i, off| field(i, off));
    // Told again by the next `again()` looks too: a thread may fill what it allocated a little later.
    st.last.push_front(told.clone());
    st.last.truncate(again());
    let before: Vec<(usize, usize)> = st.last.iter().skip(1).flatten().copied().collect();
    drop(guard);
    told.extend(before);
    STATS[2].fetch_add(told.len() as u64, Relaxed);
    STATS[3].fetch_add(told.iter().map(|r| (r.1 - r.0) as u64).sum(), Relaxed);
    crate::watch::contract_tell(&told);
    // From the first look on, the area is answered from what is told.
    AREA[0].store(area, Relaxed);
    AREA[1].store(area + area_size, Relaxed);
    for &(f, t) in &told {
        told_note(f, t);
    }
    audit(area, area_size);
}

// ---- scarlett-re (§64): the audit. The area is answered from what is told alone and the submission's asking no
// longer asks the kernel about it; so the kernel is asked here, about the whole area, once every
// `VICTORY_CHUNK_AUDIT` looks (1: every look; 0: never), with its own room (one entry per 4 KiB page). A page it
// found written that nothing told since the last audit is told now (so what the contract misses is copied a look
// late, not never), and is a suspect: if the next look's contract tells it, it was only late (a write between
// the cursor's read and the asking); if not, it is missed, and where it lies is kept for the report.

/// Looks between audits: `VICTORY_CHUNK_AUDIT` if set (0: none); else every look while the kernel can be asked,
/// every 64th when the area is not write-watched and its bytes are compared instead (27 MB read and compared).
fn audit_every() -> u64 {
    static N: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let set = *N.get_or_init(|| std::env::var("VICTORY_CHUNK_AUDIT").ok().and_then(|v| v.trim().parse().ok()));
    set.unwrap_or(if BY_BYTES.load(Relaxed) { 64 } else { 1 })
}

/// The kernel refused the asking (the area is not write-watched): the audit compares the area's bytes with what
/// they were at the last one.
static BY_BYTES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 4 KiB pages of the area told since the last audit, a bit each.
static TOLD_BITS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

struct Audit {
    looks: u64,
    reset_once: bool,
    failed: bool,
    room: Vec<usize>,
    /// By bytes: the area as the last audit read it (empty: not yet), and this one's.
    before: Vec<u8>,
    now: Vec<u8>,
    /// 4 KiB pages found written and not told.
    suspects: Vec<usize>,
}

static AUDIT: Mutex<Audit> = Mutex::new(Audit { looks: 0, reset_once: false, failed: false, room: Vec::new(), before: Vec::new(), now: Vec::new(), suspects: Vec::new() });

/// Since the last report: audits, pages the kernel found written, suspects, late, missed, failed askings.
static AUDITS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// Where missed pages lay (the first few since the last report).
static MISSED_AT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A range of the area was told (by the contract, a landing, or a write of the kernel's or ours).
pub(crate) fn told_note(start: usize, end: usize) {
    let (a, b) = (AREA[0].load(Relaxed), AREA[1].load(Relaxed));
    if a == 0 {
        return;
    }
    let (s, e) = (start.max(a), end.min(b));
    if s >= e {
        return;
    }
    let words = (b - a).div_ceil(4096).div_ceil(64);
    let mut bits = TOLD_BITS.lock().unwrap_or_else(|e| e.into_inner());
    if bits.len() < words {
        bits.resize(words, 0);
    }
    for p in (s - a) / 4096..(e - a).div_ceil(4096) {
        bits[p / 64] |= 1 << (p % 64);
    }
}

fn judge_suspects(told: &[(usize, usize)], area: usize, chunk: usize, field: impl Fn(usize, usize) -> usize) {
    let suspects = std::mem::take(&mut AUDIT.lock().unwrap_or_else(|e| e.into_inner()).suspects);
    for page in suspects {
        if told.iter().any(|&(f, t)| f < page + 4096 && t > page) {
            AUDITS[3].fetch_add(1, Relaxed);
            continue;
        }
        AUDITS[4].fetch_add(1, Relaxed);
        let mut at = MISSED_AT.lock().unwrap_or_else(|e| e.into_inner());
        if at.len() >= 12 {
            continue;
        }
        let i = (page - area) / chunk;
        let (owner, base) = (field(i, 0x40), field(i, 0x10));
        let off = page.wrapping_sub(base);
        let place = if owner == 0 {
            "free".to_string()
        } else {
            match read::<16>(owner + ALLOCATOR + 0x88) {
                Some(b) => {
                    let cur = u64::from_le_bytes(b[..8].try_into().unwrap()) as usize;
                    let cursor = u64::from_le_bytes(b[8..].try_into().unwrap()) as usize;
                    if cur == RECORDS_AT.load(Relaxed) + i * RECORD {
                        format!("current, cursor +{:#x}", cursor.wrapping_sub(base))
                    } else {
                        "full".to_string()
                    }
                }
                None => "owner unreadable".to_string(),
            }
        };
        let fence = if off + 4096 > chunk.saturating_sub(0x18) { ", fence page" } else { "" };
        at.push(format!("{page:#x} chunk {i} +{off:#x} owner {owner:#x} {place}{fence}"));
    }
}

/// The record table's address as last read (to tell an owner's current chunk in `judge_suspects`).
static RECORDS_AT: AtomicUsize = AtomicUsize::new(0);

fn audit(area: usize, area_size: usize) {
    let every = audit_every();
    let mut au = AUDIT.lock().unwrap_or_else(|e| e.into_inner());
    au.looks += 1;
    if every == 0 || au.failed || !(au.looks - 1).is_multiple_of(every) {
        return;
    }
    if BY_BYTES.load(Relaxed) {
        audit_bytes(&mut au, area, area_size);
        return;
    }
    use windows_sys::Win32::System::Memory::GetWriteWatch;
    let pages = area_size.div_ceil(4096);
    if au.room.len() < pages {
        au.room.resize(pages, 0);
    }
    let mut count = pages;
    let mut granularity = 0;
    // SAFETY: the room holds `pages` entries, one for each page of the area.
    let failed = unsafe { GetWriteWatch(1, area as *const _, area_size, au.room.as_mut_ptr().cast(), &mut count, &mut granularity) } != 0;
    if failed {
        AUDITS[5].fetch_add(1, Relaxed);
        // Not write-watched (log_fast_20261129-051841): by bytes from now on.
        BY_BYTES.store(true, Relaxed);
        au.room = Vec::new();
        audit_bytes(&mut au, area, area_size);
        return;
    }
    AUDITS[0].fetch_add(1, Relaxed);
    let mut bits = TOLD_BITS.lock().unwrap_or_else(|e| e.into_inner());
    if !au.reset_once {
        // What was written before the first audit is not judged.
        au.reset_once = true;
        bits.iter_mut().for_each(|w| *w = 0);
        return;
    }
    let mut found = Vec::new();
    for k in 0..count {
        let w = au.room[k];
        if w < area || w >= area + area_size {
            continue;
        }
        AUDITS[1].fetch_add(1, Relaxed);
        let p = (w - area) / 4096;
        if bits.get(p / 64).is_none_or(|b| b >> (p % 64) & 1 == 0) {
            found.push(w & !0xfff);
        }
    }
    bits.iter_mut().for_each(|w| *w = 0);
    drop(bits);
    if found.is_empty() {
        return;
    }
    AUDITS[2].fetch_add(found.len() as u64, Relaxed);
    let ranges: Vec<(usize, usize)> = found.iter().map(|&p| (p, p + 4096)).collect();
    au.suspects.extend(found);
    drop(au);
    crate::watch::contract_tell(&ranges);
}


/// The audit by bytes: the area read, chunk by chunk (one that cannot be read is left out of this one and the
/// next), and compared with the last audit's reading; a 4 KiB page that differs and was not told is a suspect.
fn audit_bytes(au: &mut Audit, area: usize, area_size: usize) {
    const PIECE: usize = 1 << 20;
    if au.now.len() != area_size {
        au.now = vec![0u8; area_size];
    }
    let mut unread: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < area_size {
        let n = PIECE.min(area_size - at);
        if !crate::host::read_into((area + at) as *const u8, &mut au.now[at..at + n]) {
            unread.push((at, at + n));
        }
        at += n;
    }
    AUDITS[0].fetch_add(1, Relaxed);
    let mut bits = TOLD_BITS.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = Vec::new();
    if au.before.len() == area_size {
        for k in 0..area_size / 4096 {
            let (a, b) = (k * 4096, (k + 1) * 4096);
            if unread.iter().any(|&(f, t)| f < b && t > a) {
                continue;
            }
            if au.before[a..b] != au.now[a..b] {
                AUDITS[1].fetch_add(1, Relaxed);
                if bits.get(k / 64).is_none_or(|w| w >> (k % 64) & 1 == 0) {
                    found.push(area + a);
                }
            }
        }
    }
    bits.iter_mut().for_each(|w| *w = 0);
    drop(bits);
    // What could not be read now is not compared next time either.
    for &(f, t) in &unread {
        au.now[f..t].fill(0);
    }
    std::mem::swap(&mut au.before, &mut au.now);
    if !unread.is_empty() {
        AUDITS[5].fetch_add(1, Relaxed);
    }
    if found.is_empty() {
        return;
    }
    AUDITS[2].fetch_add(found.len() as u64, Relaxed);
    let ranges: Vec<(usize, usize)> = found.iter().map(|&p| (p, p + 4096)).collect();
    au.suspects.extend(found);
    crate::watch::contract_tell(&ranges);
}

fn audit_text(frames: f64) -> String {
    let s: Vec<f64> = AUDITS.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
    let at = std::mem::take(&mut *MISSED_AT.lock().unwrap_or_else(|e| e.into_inner()));
    format!(
        " chunk audit (VICTORY_CHUNK_AUDIT, every {} looks, {}): per frame {:.1} audits, {:.0} pages of 4 KiB found written, {:.1} not told (told now), of the last ones {:.1} only late and {:.1} missed, {:.1} askings refused or pieces unread; missed at {:?};",
        audit_every(),
        if BY_BYTES.load(Relaxed) { "by bytes" } else { "by the kernel" },
        s[0],
        s[1],
        s[2],
        s[3],
        s[4],
        s[5],
        at
    )
}
// ---- end scarlett-re (§64)

/// Ranges the card wrote, landed in title memory: those in the chunk area are told (`crate::watch::contract_tell`).
pub(crate) fn tell_landed(ranges: &[(usize, usize)]) {
    let (a, b) = (AREA[0].load(Relaxed), AREA[1].load(Relaxed));
    if a == 0 || ranges.is_empty() {
        return;
    }
    let inside: Vec<(usize, usize)> = ranges.iter().map(|&(f, t)| (f.max(a), t.min(b))).filter(|r| r.1 > r.0).collect();
    if !inside.is_empty() {
        STATS[5].fetch_add(inside.len() as u64, Relaxed);
        crate::watch::contract_tell(&inside);
        for &(f, t) in &inside {
            told_note(f, t); // scarlett-re (§64)
        }
    }
}

pub(crate) fn chunks_text(frames: f64) -> String {
    let s: Vec<f64> = STATS.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
    let (a, b) = (AREA[0].load(Relaxed), AREA[1].load(Relaxed));
    format!(
        " chunk contract (VICTORY_CHUNK_CONTRACT): area {a:#x}..{b:#x}; per frame {:.0} looks, {:.0} chunks owned, {:.0} ranges told ({:.2} MB), {:.1} records not understood, {:.0} landed ranges told;",
        s[0],
        s[1],
        s[2],
        s[3] / 1048576.0,
        s[4],
        s[5]
    ) + &audit_text(frames)
}
