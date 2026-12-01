//! `VICTORY_READ_TRACE=1`: a measurement, off by default, that changes nothing.
//!
//! Which regions of title memory does the title's own code read after shaders
//! wrote them? A region nobody on the CPU reads need not travel back (stage 2
//! of the plan); one that is read must. After a piece of what shaders wrote
//! is put into title memory ([`arm`], from `shadow::put_changed`) a few of
//! its pages get a one-shot guard flag. The first access to such a page is
//! counted by [`fault`] (from the fault handler in `watch.rs`): by our own
//! code (refresh, compare), or by anything else (the title) as a read or a
//! write, per 1 MiB bucket and per faulting image. The access then goes on
//! as it was: the system cleared the flag, so it simply succeeds.
//!
//! The handler allocates nothing and takes no lock.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

// ---- scarlett-re: the memory classes the title declares to XMemVirtualAlloc ----
// flags without XMEM_GRAPHICS (xmem.h: XMEM_CPU 1, XMEM_GRAPHICS 3): CPU only. A protection with GPU
// bits and PAGE_NOACCESS for the CPU: GPU only (the title's CPU cannot read it, so what shaders write
// there never needs to travel back). The rest is shared (write-combined apart). Only the GPU-only class
// changes behaviour: its ranges are taken by `gpu_only` and `land_skip` below, unless one of its physical
// pages is also mapped where the CPU reaches (`title_memory_gpu_only_alias`, from xmem's mappings).
// `VICTORY_DECLARED_GPU_ONLY=0` turns the behaviour off (the counts stay).
pub const CLASS_CPU: u8 = 1;
pub const CLASS_GPU: u8 = 2;
pub const CLASS_SHARED: u8 = 3;
pub const CLASS_SHARED_WC: u8 = 4;
static CLASSES: std::sync::RwLock<std::collections::BTreeMap<usize, (usize, u8)>> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());
static ALIASED: std::sync::RwLock<std::collections::BTreeSet<usize>> =
    std::sync::RwLock::new(std::collections::BTreeSet::new());
const ALIAS_PAGE: usize = 64 << 10;
static ALIASES: AtomicU64 = AtomicU64::new(0);
static DECLARED_SKIPS: AtomicU64 = AtomicU64::new(0);
static LANDED_BY_CLASS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static LAND_SKIPPED_GPU: AtomicU64 = AtomicU64::new(0);
static REPORT_TICK: AtomicU64 = AtomicU64::new(0);

fn declared_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_DECLARED_GPU_ONLY").map_or(true, |v| v != "0"))
}

/// scarlett-re: `[at, at + len)` was reserved by the title with this class.
pub fn title_memory_class(at: usize, len: usize, class: u8) {
    if len == 0 {
        return;
    }
    let end = at.saturating_add(len);
    let mut map = CLASSES.write().unwrap_or_else(|e| e.into_inner());
    let over: Vec<usize> = map.range(..end).filter(|(_, v)| v.0 > at).map(|(k, _)| *k).collect();
    for k in over {
        map.remove(&k);
    }
    map.insert(at, (end, class));
    drop(map);
    twin_noted(at, len, class);
}

// ---- scarlett-re: C2, the streaming texture space (Ghidra title+0x1e6c110, title+0xf2c470; NOTES §45-46).
// The title reserves two spans of one size back to back: C, CPU only and mappable (its CPU's window), then
// V, PAGE_NOACCESS | PAGE_GRAPHICS_NOACCESS (the GPU's, filled by CopyPageMappingsBatchX). Each commit maps
// the same physical page at the same offset in both (or in one alone). Its CPU code works in C and hands
// V = C - C_base + V_base to the GPU; nothing of its own writes V, nor the pool's linear view P (RegisterPagePoolX).
// So a page of V changes by the CPU only through C at its offset, when C shows the same physical page.

/// (V start, V end, C start) of each pair.
static TWINS: std::sync::RwLock<Vec<(usize, usize, usize)>> = std::sync::RwLock::new(Vec::new());
static ANY_TWIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The last reservation of the CPU class (start, bytes), the C of a pair if a GPU one of its size comes next.
static LAST_CPU: std::sync::Mutex<(usize, usize)> = std::sync::Mutex::new((0, 0));
/// Pools registered with RegisterPagePoolX: (start, end).
static POOLS: std::sync::RwLock<Vec<(usize, usize)>> = std::sync::RwLock::new(Vec::new());
static ANY_POOL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `VICTORY_TWINS=0`: V asked about as any other memory, as before.
pub(crate) fn twins_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_TWINS").map_or(true, |v| v != "0"))
}

fn twin_noted(at: usize, len: usize, class: u8) {
    let mut last = LAST_CPU.lock().unwrap_or_else(|e| e.into_inner());
    // (1 GiB and up: the title's streaming spans are 16 GiB; its smaller CPU reservations are no pair.)
    if class == CLASS_CPU && len >= 1 << 30 {
        *last = (at, len);
        return;
    }
    let (c, c_len) = std::mem::take(&mut *last);
    if class == CLASS_GPU && c_len == len && c != 0 {
        TWINS.write().unwrap_or_else(|e| e.into_inner()).push((at, at + len, c));
        ANY_TWIN.store(true, std::sync::atomic::Ordering::Release);
        tracing::warn!(target: "scarlett_re", v = format_args!("{at:#x}"), c = format_args!("{c:#x}"), len, "scarlett-re: streaming texture space, GPU's window V and CPU's window C");
    }
}

/// For `[start, end)` wholly in a V: what to add to an address of it for its C.
pub(crate) fn twin_delta(start: usize, end: usize) -> Option<isize> {
    if !ANY_TWIN.load(std::sync::atomic::Ordering::Acquire) || !twins_on() {
        return None;
    }
    let t = TWINS.read().unwrap_or_else(|e| e.into_inner());
    t.iter().find(|&&(v, v_end, _)| v <= start && end <= v_end).map(|&(v, _, c)| c as isize - v as isize)
}

/// Whether the 64 KiB page at `page` is in a V (nothing of the title's writes there).
pub(crate) fn in_twin_v(page: usize) -> bool {
    twin_delta(page, page + 1).is_some()
}

/// RegisterPagePoolX: `[at, at + len)` is a pool's linear view.
pub(crate) fn pool_noted(at: usize, len: usize) {
    POOLS.write().unwrap_or_else(|e| e.into_inner()).push((at, at.saturating_add(len)));
    ANY_POOL.store(true, std::sync::atomic::Ordering::Release);
    tracing::warn!(target: "scarlett_re", at = format_args!("{at:#x}"), len, "scarlett-re: page pool (its CPU writes go through the C window)");
}

/// Whether `page` is in a pool's linear view (with a pair noted: nothing of the title's writes there either).
pub(crate) fn in_pool(page: usize) -> bool {
    if !ANY_POOL.load(std::sync::atomic::Ordering::Acquire) || !ANY_TWIN.load(std::sync::atomic::Ordering::Acquire) || !twins_on() {
        return false;
    }
    POOLS.read().unwrap_or_else(|e| e.into_inner()).iter().any(|&(a, b)| a <= page && page < b)
}

static TWIN_ASKS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Counts of V asks: 0 asked through C, 1 pages through C, 2 pages of the GPU alone, 3 fallen back (unknown pages).
pub(crate) fn twin_count(what: usize, n: u64) {
    TWIN_ASKS[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

/// scarlett-re (§65): V pages taken for the GPU's alone that another view shows too: how many (per split made),
/// and the first few with their other views and those views' classes.
static ELSEWHERE: AtomicU64 = AtomicU64::new(0);
static ELSEWHERE_AT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// scarlett-re (§65): V pages asked at another view, and the written pages found there.
static ALIAS_ASKS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn alias_asked(pages: u64, hits: u64) {
    ALIAS_ASKS[0].fetch_add(pages, Relaxed);
    ALIAS_ASKS[1].fetch_add(hits, Relaxed);
}

pub(crate) fn alone_elsewhere(page: usize, shown: &[usize]) {
    ELSEWHERE.fetch_add(1, Relaxed);
    let mut at = ELSEWHERE_AT.lock().unwrap_or_else(|e| e.into_inner());
    if at.len() < 8 {
        let others: Vec<String> =
            shown.iter().filter(|&&o| o != page).take(4).map(|&o| format!("{o:#x} class {}", title_memory_class_of(o))).collect();
        at.push(format!("{page:#x} -> {}", others.join(", ")));
    }
}

pub(crate) fn twins_text(frames: f64) -> String {
    let t: Vec<f64> = TWIN_ASKS.iter().map(|a| a.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames).collect();
    let e = ELSEWHERE.swap(0, Relaxed) as f64 / frames;
    let (aa, ah) = (ALIAS_ASKS[0].swap(0, Relaxed) as f64 / frames, ALIAS_ASKS[1].swap(0, Relaxed) as f64 / frames);
    let at = std::mem::take(&mut *ELSEWHERE_AT.lock().unwrap_or_else(|e| e.into_inner()));
    format!(
        " V asks/frame (C2): {:.0} through C ({:.0} pages), {:.0} pages GPU's alone, {:.0} fell back; of the alone pages {e:.1} per frame shown by another view too (§65: {at:?}); asked at that view (VICTORY_TWIN_ALIASES) {aa:.0} pages, {ah:.0} found written;",
        t[0], t[1], t[2], t[3]
    )
}
/// Write faults of the title's code: cpu, gpu, shared, shared-wc, other; and of cpu, those in a C.
static FAULTS_BY: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(crate) fn fault_noted(at: usize, rip: usize, caller: usize) {
    let c = match title_memory_class_of(at) { c @ 1..=4 => c as usize - 1, _ => 4 };
    FAULTS_BY[c].fetch_add(1, Relaxed);
    if c == 0 && ANY_TWIN.load(std::sync::atomic::Ordering::Acquire) {
        let t = TWINS.read().unwrap_or_else(|e| e.into_inner());
        if t.iter().any(|&(v, v_end, c)| c <= at && at < c + (v_end - v)) {
            FAULTS_BY[5].fetch_add(1, Relaxed);
            site_noted(&C_SITES, rip, at);
            pair_noted(&C_PAIRS, rip, caller);
            return;
        }
    }
    if c == 2 {
        site_noted(&SHARED_SITES, rip, at);
        pair_noted(&SHARED_PAIRS, rip, caller);
    }
}

// scarlett-re: which instructions of the title write the memory the guards watch (the C window; shared memory),
// so that the code writing the per-frame GPU data can be read in Ghidra. Lock-free: the fault path takes no lock.
const FSITES: usize = 1024;
struct Sites {
    rip: [std::sync::atomic::AtomicUsize; FSITES],
    n: [AtomicU64; FSITES],
    /// The last address written from there (where its data goes).
    at: [std::sync::atomic::AtomicUsize; FSITES],
}
static C_SITES: Sites = Sites {
    rip: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    n: [const { AtomicU64::new(0) }; FSITES],
    at: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
};
static SHARED_SITES: Sites = Sites {
    rip: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    n: [const { AtomicU64::new(0) }; FSITES],
    at: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
};

fn site_noted(sites: &Sites, rip: usize, at: usize) {
    if rip == 0 {
        return;
    }
    let mut i = (rip.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) % FSITES;
    for _ in 0..16 {
        let have = sites.rip[i].load(Relaxed);
        if have == rip
            || have == 0 && sites.rip[i].compare_exchange(0, rip, Relaxed, Relaxed).map_or_else(|now| now == rip, |_| true)
        {
            sites.n[i].fetch_add(1, Relaxed);
            sites.at[i].store(at, Relaxed);
            return;
        }
        i = (i + 1) % FSITES;
    }
}

// scarlett-re: (instruction, the word at the top of the stack when it faulted) pairs: for a fault in a leaf function
// of another module (the host's memcpy), that word is its return address, in the title's code that called it.
struct Pairs {
    rip: [std::sync::atomic::AtomicUsize; FSITES],
    caller: [std::sync::atomic::AtomicUsize; FSITES],
    n: [AtomicU64; FSITES],
}
static C_PAIRS: Pairs = Pairs {
    rip: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    caller: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    n: [const { AtomicU64::new(0) }; FSITES],
};
static SHARED_PAIRS: Pairs = Pairs {
    rip: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    caller: [const { std::sync::atomic::AtomicUsize::new(0) }; FSITES],
    n: [const { AtomicU64::new(0) }; FSITES],
};

fn pair_noted(pairs: &Pairs, rip: usize, caller: usize) {
    if rip == 0 {
        return;
    }
    let key = rip ^ caller.rotate_left(17);
    let mut i = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) % FSITES;
    for _ in 0..16 {
        let (r, c) = (pairs.rip[i].load(Relaxed), pairs.caller[i].load(Relaxed));
        if r == rip && c == caller {
            pairs.n[i].fetch_add(1, Relaxed);
            return;
        }
        if r == 0 && pairs.rip[i].compare_exchange(0, rip, Relaxed, Relaxed).is_ok() {
            pairs.caller[i].store(caller, Relaxed);
            pairs.n[i].fetch_add(1, Relaxed);
            return;
        }
        i = (i + 1) % FSITES;
    }
}

fn module_of(at: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    if unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) } == 0 { 0 } else { info.AllocationBase as usize }
}

/// The pairs whose instruction is not in the title's image (`title`: its base), with their callers in it.
fn pairs_text(name: &str, pairs: &Pairs, title: usize) -> String {
    let mut all: Vec<(u64, usize, usize)> = (0..FSITES)
        .filter_map(|i| {
            let r = pairs.rip[i].load(Relaxed);
            (r != 0).then(|| (pairs.n[i].load(Relaxed), r, pairs.caller[i].load(Relaxed)))
        })
        .filter(|&(_, r, _)| title == 0 || module_of(r) != title)
        .collect();
    if all.is_empty() {
        return String::new();
    }
    all.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut out = format!(" callers into other modules' code writing {name} (Ghidra address of the caller when it is the title's):");
    for &(n, r, c) in all.iter().take(20) {
        let cm = module_of(c);
        let caller = if cm == title && title != 0 { format!("title {:#x}", c - title + 0x1_4000_0000) } else { format!("{c:#x} (module {cm:#x})") };
        out.push_str(&format!(" {n} at {r:#x} (module {:#x}) from {caller};", module_of(r)));
    }
    out
}

fn sites_text(name: &str, sites: &Sites) -> String {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut all: Vec<(u64, usize, usize)> = (0..FSITES)
        .filter_map(|i| {
            let rip = sites.rip[i].load(Relaxed);
            (rip != 0).then(|| (sites.n[i].load(Relaxed), rip, sites.at[i].load(Relaxed)))
        })
        .collect();
    if all.is_empty() {
        return String::new();
    }
    all.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let total: u64 = all.iter().map(|s| s.0).sum();
    let mut out = format!(" write sites of {name} (since the start, {total} faults, {} sites; Ghidra address = image +0x140000000):", all.len());
    for &(n, rip, at) in all.iter().take(16) {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let ok = unsafe { VirtualQuery(rip as *const _, &mut info, size_of_val(&info)) } != 0;
        let base = if ok { info.AllocationBase as usize } else { 0 };
        out.push_str(&format!(" {n} at {:#x} (module {base:#x}, last to {at:#x});", rip.wrapping_sub(base).wrapping_add(0x1_4000_0000)));
    }
    out
}

pub(crate) fn faults_text(frames: f64) -> String {
    let f: Vec<f64> = FAULTS_BY.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
    format!(" title's write faults/frame by class: cpu {:.0} (in C {:.0}), gpu {:.0}, shared {:.0}, shared-wc {:.0}, other {:.0};", f[0], f[5], f[1], f[2], f[3], f[4])
}
/// Inside guard() for C asked for a V: holes looked at (ns, VirtualQuery calls), the locked part (ns), runs protected,
/// blocks in the span, blocks protected.
pub(crate) static C_GUARD: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(crate) fn c_guard_text(frames: f64) -> String {
    let c: Vec<f64> = C_GUARD.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
    format!(" guard() for C: holes {:.2} ms in {:.0} queries, locked part {:.2} ms, {:.0} runs protected ({:.0} blocks) of {:.0} blocks spanned;", c[0] / 1e6, c[1], c[2] / 1e6, c[3], c[5], c[4])
}
/// Generations of the first pair's 16 MiB chunks (by offset into V or C): bumped when a view there comes or goes,
/// so a cached split of a range in a chunk that did not change still holds ([`crate::inplace::twin_split_cached`]).
pub(crate) const TWIN_CHUNK: usize = 16 << 20;
const TWIN_CHUNKS: usize = 4096;
pub(crate) static TWIN_GENS: [AtomicU64; TWIN_CHUNKS] = [const { AtomicU64::new(0) }; TWIN_CHUNKS];

/// The first pair: (V start, C start, bytes), if any.
pub(crate) fn first_twin() -> Option<(usize, usize, usize)> {
    if !ANY_TWIN.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let t = TWINS.read().unwrap_or_else(|e| e.into_inner());
    t.first().map(|&(v, v_end, c)| (v, c, v_end - v))
}

/// A view of `[at, at + len)` comes or goes: its chunks' generations are bumped if it lies in the first pair.
pub(crate) fn twin_bump(at: usize, len: usize) {
    let Some((v, c, bytes)) = first_twin() else {
        return;
    };
    let end = at.saturating_add(len.max(1));
    for base in [v, c] {
        if at < base + bytes && end > base {
            let (from, to) = (at.max(base) - base, end.min(base + bytes) - base);
            for k in from / TWIN_CHUNK..to.div_ceil(TWIN_CHUNK).min(TWIN_CHUNKS) {
                TWIN_GENS[k].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            }
        }
    }
}
// ---- end scarlett-re C2

// scarlett-re: resource memory the title made GPU-only by its heap type (committed resources and heaps
// of D3D12_HEAP_TYPE_DEFAULT, or custom heaps without CPU pages): start -> end.
static RES_GPU: std::sync::RwLock<std::collections::BTreeMap<usize, usize>> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());
static RES_GPU_DEMOTED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn resource_gpu_only(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    RES_GPU.write().unwrap_or_else(|e| e.into_inner()).insert(at, at.saturating_add(len));
    if len >= 16 << 20 {
        tracing::warn!(target: "scarlett_re", at = format_args!("{at:#x}"), len, "scarlett-re: large default-heap resource memory taken as GPU-only");
    }
}

pub(crate) fn resource_memory_gone(at: usize) {
    let end = RES_GPU.read().unwrap_or_else(|e| e.into_inner()).get(&at).copied();
    if let Some(end) = end {
        RES_GPU.write().unwrap_or_else(|e| e.into_inner()).remove(&at);
        gpu_owned_clear(at, end);
    }
}

/// The title maps resource memory for its CPU: whatever GPU-only range holds it is shared from now on.
pub(crate) fn resource_mapped_by_cpu(address: usize) {
    let key = {
        let map = RES_GPU.read().unwrap_or_else(|e| e.into_inner());
        match map.range(..=address).next_back() {
            Some((&k, &end)) if address < end => Some((k, end)),
            _ => None,
        }
    };
    if let Some((k, end)) = key {
        RES_GPU.write().unwrap_or_else(|e| e.into_inner()).remove(&k);
        gpu_owned_clear(k, end);
        let n = RES_GPU_DEMOTED.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::warn!(target: "scarlett_re", at = format_args!("{k:#x}"), len = end - k, demoted = n, "scarlett-re: the title mapped default-heap memory for its CPU; kept on the shared path");
        }
    }
}

/// A placed or at-address resource over `[at, at + len)`: GPU-only resource memory it overlaps is shared.
pub(crate) fn resource_aliased(at: usize, len: usize) {
    let end = at.saturating_add(len.max(1));
    let hit: Vec<(usize, usize)> = {
        let map = RES_GPU.read().unwrap_or_else(|e| e.into_inner());
        if map.is_empty() {
            return;
        }
        let mut v: Vec<(usize, usize)> = map.range(..end).filter(|(_, e)| **e > at).map(|(k, e)| (*k, *e)).collect();
        v.sort_unstable();
        v
    };
    if hit.is_empty() {
        return;
    }
    let mut map = RES_GPU.write().unwrap_or_else(|e| e.into_inner());
    for (k, e) in hit {
        map.remove(&k);
        gpu_owned_clear(k, e);
        let n = RES_GPU_DEMOTED.fetch_add(1, Relaxed) + 1;
        if e - k >= 1 << 20 || n.is_power_of_two() {
            tracing::warn!(target: "scarlett_re", at = format_args!("{k:#x}"), len = e - k, by = format_args!("{at:#x}+{len:#x}"), demoted = n, "scarlett-re: another resource over GPU-only buffer memory; kept on the shared path");
        }
    }
}

// scarlett-re: ranges of GPU-only memory that shaders have written: the card's copy is the only true one
// there, so a refresh must not copy title memory (which no longer follows) over it.
static GPU_OWNED: std::sync::RwLock<std::collections::BTreeMap<usize, usize>> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn gpu_owned_mark(from: usize, to: usize) {
    if to <= from {
        return;
    }
    {
        let map = GPU_OWNED.read().unwrap_or_else(|e| e.into_inner());
        if matches!(map.range(..=from).next_back(), Some((_, &end)) if end >= to) {
            return;
        }
    }
    let mut map = GPU_OWNED.write().unwrap_or_else(|e| e.into_inner());
    let (mut s, mut e) = (from, to);
    let over: Vec<(usize, usize)> = map.range(..=to).filter(|(_, v)| **v >= from).map(|(k, v)| (*k, *v)).collect();
    for (k, v) in over {
        s = s.min(k);
        e = e.max(v);
        map.remove(&k);
    }
    map.insert(s, e);
}

/// Whether all of `[from, to)` is GPU-owned (one range holds it).
pub(crate) fn gpu_owned_covers(from: usize, to: usize) -> bool {
    let map = GPU_OWNED.read().unwrap_or_else(|e| e.into_inner());
    !map.is_empty() && matches!(map.range(..=from).next_back(), Some((_, &end)) if end >= to)
}

/// The GPU-owned parts of `[from, to)`, cut to it.
pub(crate) fn gpu_owned_in(from: usize, to: usize) -> Vec<(usize, usize)> {
    let map = GPU_OWNED.read().unwrap_or_else(|e| e.into_inner());
    if map.is_empty() || to <= from {
        return Vec::new();
    }
    map.range(..to).filter(|(_, v)| **v > from).map(|(k, v)| ((*k).max(from), (*v).min(to))).collect()
}

fn gpu_owned_clear(from: usize, to: usize) {
    let mut map = GPU_OWNED.write().unwrap_or_else(|e| e.into_inner());
    let over: Vec<usize> = map.range(..to).filter(|(_, v)| **v > from).map(|(k, _)| *k).collect();
    for k in over {
        map.remove(&k);
    }
}

fn resource_gpu_only_holds(from: usize, to: usize) -> bool {
    let map = RES_GPU.read().unwrap_or_else(|e| e.into_inner());
    matches!(map.range(..=from).next_back(), Some((_, &end)) if to <= end)
}

/// scarlett-re: the class of the reservation holding `address` (0: none known).
pub fn title_memory_class_of(address: usize) -> u8 {
    if resource_gpu_only_holds(address, address + 1) {
        return CLASS_GPU;
    }
    let map = CLASSES.read().unwrap_or_else(|e| e.into_inner());
    match map.range(..=address).next_back() {
        Some((_, &(end, class))) if address < end => class,
        _ => 0,
    }
}

/// scarlett-re: pages of GPU-only memory whose physical pages are also mapped where the CPU reaches:
/// they stay on the shared path for the rest of the run.
pub fn title_memory_gpu_only_alias(at: usize, len: usize) {
    let mut set = ALIASED.write().unwrap_or_else(|e| e.into_inner());
    let mut new = 0u64;
    for p in at / ALIAS_PAGE..at.saturating_add(len).div_ceil(ALIAS_PAGE) {
        if set.insert(p) {
            new += 1;
        }
    }
    drop(set);
    if new > 0 {
        let n = ALIASES.fetch_add(new, Relaxed) + new;
        if n.is_power_of_two() {
            tracing::warn!(
                target: "scarlett_re",
                at = format_args!("{at:#x}"),
                aliased_pages = n,
                "scarlett-re: GPU-only pages also mapped where the CPU reaches; kept on the shared path"
            );
        }
    }
}

/// scarlett-re: whether `[from, to)` lies in memory the title reserved GPU-only through XMem (its CPU
/// has no access there: nothing writes it but the runtime's remappings and our own writes, which open
/// guards in the books). Such memory is guarded in the books alone, with no call to the host
/// (`crate::watch`). Not resource memory, and not pages aliased where the CPU reaches.
pub(crate) fn xmem_gpu_only(from: usize, to: usize) -> bool {
    if to <= from || !declared_on() || !books_guards_on() {
        return false;
    }
    {
        let map = CLASSES.read().unwrap_or_else(|e| e.into_inner());
        match map.range(..=from).next_back() {
            Some((_, &(end, class))) if class == CLASS_GPU && to <= end => {}
            _ => return false,
        }
    }
    if ALIASES.load(Relaxed) != 0 {
        let set = ALIASED.read().unwrap_or_else(|e| e.into_inner());
        if set.range(from / ALIAS_PAGE..to.div_ceil(ALIAS_PAGE)).next().is_some() {
            return false;
        }
    }
    true
}

/// `VICTORY_BOOKS_GUARDS=0`: GPU-only memory is guarded by the host's protection again, as before.
fn books_guards_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_BOOKS_GUARDS").map_or(true, |v| v != "0"))
}

fn declared_gpu_only(from: usize, to: usize) -> bool {
    if to <= from || !declared_on() {
        return false;
    }
    if resource_gpu_only_holds(from, to) {
        return true;
    }
    {
        let map = CLASSES.read().unwrap_or_else(|e| e.into_inner());
        match map.range(..=from).next_back() {
            Some((_, &(end, class))) if class == CLASS_GPU && to <= end => {}
            _ => return false,
        }
    }
    if ALIASES.load(Relaxed) != 0 {
        let set = ALIASED.read().unwrap_or_else(|e| e.into_inner());
        if set.range(from / ALIAS_PAGE..to.div_ceil(ALIAS_PAGE)).next().is_some() {
            return false;
        }
    }
    true
}

// scarlett-re: CPU costs of keeping card copies up to date, per declared class of the memory:
// [stat][class] = (ns, bytes, count). Stats: 0 a buffer copy's refresh (all of it), 1 refreshes known
// to copy nothing (count), 2 asking the write watch, 3 whole copies of memory with no write watch.
static COSTS: [[[AtomicU64; 3]; 5]; 4] = [const { [const { [const { AtomicU64::new(0) }; 3] }; 5] }; 4];
static FRAMES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn class_cost(stat: usize, address: usize, ns: u64, bytes: u64) {
    let c = title_memory_class_of(address).min(4) as usize;
    let e = &COSTS[stat][c];
    e[0].fetch_add(ns, Relaxed);
    e[1].fetch_add(bytes, Relaxed);
    e[2].fetch_add(1, Relaxed);
}

// scarlett-re: where an ask about GPU-only memory spends its time (crate::watch::writes), ns summed:
// 0 lazy views made real, 1 journal (asked ahead), 2 published bits, 3 waiting to hold the range,
// 4 the kernel's write watch, 5 the guards, 6 noting the answer, 7 whole asks; 8 asks counted.
static WSEG: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
// Outcomes of those asks: 0 journal (asked ahead), 1 published bits, 2 guards found nothing, 3 guards found
// pages written, 4 their pages, 5 pages of the ranges asked.
static WOUT: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
// Lock waits in crate::watch, any memory (ns, count): 0/1 the guards' lock contended, 2/3 the journal's write
// lock contended, 4/5 settling fault openings under the guards' lock.
static LOCKW: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(crate) fn lock_wait(k: usize, ns: u64) {
    LOCKW[2 * k].fetch_add(ns, Relaxed);
    LOCKW[2 * k + 1].fetch_add(1, Relaxed);
}

pub(crate) struct AskTimer {
    on: bool,
    t0: std::time::Instant,
    last: std::time::Instant,
}

impl AskTimer {
    /// scarlett-re (C2): timed as GPU-only memory (an asking of C for a V).
    pub(crate) fn force_on(&mut self) {
        self.on = true;
    }
    pub(crate) fn new(from: usize, to: usize) -> AskTimer {
        let now = std::time::Instant::now();
        AskTimer { on: xmem_gpu_only(from, to), t0: now, last: now }
    }
    pub(crate) fn outcome(&self, k: usize, pages: usize, asked_pages: usize) {
        if self.on {
            WOUT[k].fetch_add(1, Relaxed);
            WOUT[4].fetch_add(pages as u64, Relaxed);
            WOUT[5].fetch_add(asked_pages as u64, Relaxed);
        }
    }
    pub(crate) fn mark(&mut self, seg: usize) {
        if self.on {
            let now = std::time::Instant::now();
            WSEG[seg].fetch_add((now - self.last).as_nanos() as u64, Relaxed);
            self.last = now;
        }
    }
}

impl Drop for AskTimer {
    fn drop(&mut self) {
        if self.on {
            let now = std::time::Instant::now();
            WSEG[6].fetch_add((now - self.last).as_nanos() as u64, Relaxed);
            WSEG[7].fetch_add((now - self.t0).as_nanos() as u64, Relaxed);
            WSEG[8].fetch_add(1, Relaxed);
        }
    }
}

fn wseg_text(frames: f64) -> String {
    const NAMES: [&str; 7] = ["lazy views made real", "journal", "published bits", "waiting to hold the range", "kernel write watch", "guards", "noting the answer"];
    let n = WSEG[8].swap(0, Relaxed) as f64;
    let total = WSEG[7].swap(0, Relaxed) as f64;
    let mut out = format!(" {:.0} asks/frame, {:.1} us each, {:.2} ms/frame:", n / frames, total / 1e3 / n.max(1.0), total / 1e6 / frames);
    for (i, name) in NAMES.iter().enumerate() {
        let v = WSEG[i].swap(0, Relaxed) as f64;
        out.push_str(&format!(" {name} {:.2} ms ({:.0}%);", v / 1e6 / frames, 100.0 * v / total.max(1.0)));
    }
    let o: Vec<f64> = (0..6).map(|i| WOUT[i].swap(0, Relaxed) as f64 / frames).collect();
    let l: Vec<f64> = (0..6).map(|i| LOCKW[i].swap(0, Relaxed) as f64 / frames).collect();
    out.push_str(&format!(" lock waits/frame (all memory): guards {:.2} ms in {:.0}, journal write {:.2} ms in {:.0}, settling {:.2} ms in {:.0};", l[0] / 1e6, l[1], l[2] / 1e6, l[3], l[4] / 1e6, l[5]));
    out.push_str(&crate::watch::holds_text(frames));
    out.push_str(&maps_text(frames));
    out.push_str(&twins_text(frames));
    out.push_str(&faults_text(frames));
    out.push_str(&crate::titlewrite::quiet_text(frames)); // scarlett-re
    out.push_str(&crate::chunks::chunks_text(frames)); // scarlett-re (§63)
    out.push_str(&crate::watch::fast_clean_text(frames)); // scarlett-re (§64)
    out.push_str(&crate::watch::told_left_out_text(frames)); // scarlett-re (§64)
    out.push_str(&crate::memcore::text(frames)); // scarlett-re (§71)
    out.push_str(&crate::watch::sweep_text(frames)); // scarlett-re (§73)
    out.push_str(&sites_text("the C window", &C_SITES)); // scarlett-re
    out.push_str(&sites_text("shared memory", &SHARED_SITES)); // scarlett-re
    {
        // The title's image: the module of the C window's busiest writer (its own code, NOTES §56).
        let top = (0..FSITES).max_by_key(|&i| C_SITES.n[i].load(Relaxed)).map(|i| C_SITES.rip[i].load(Relaxed)).unwrap_or(0);
        let title = if top != 0 { module_of(top) } else { 0 };
        out.push_str(&pairs_text("the C window", &C_PAIRS, title));
        out.push_str(&pairs_text("shared memory", &SHARED_PAIRS, title));
    }
    out.push_str(&crate::watch::hot_text(frames));
    out.push_str(&c_guard_text(frames));
    out.push_str(&crate::watch::outside_text(frames));
    out.push_str(&format!(" {};", crate::inplace::views_text()));
    out.push_str(&format!(" outcomes/frame: journal {:.0}, published bits {:.0}, guards found nothing {:.0}, guards found writes {:.0} ({:.0} pages of 64 KiB of {:.0} asked)", o[0], o[1], o[2], o[3], o[4], o[5]));
    out
}

pub(crate) fn frame_tick() {
    FRAMES.fetch_add(1, Relaxed);
}

fn costs_text(frames: f64) -> String {
    const NAMES: [&str; 5] = ["unknown", "cpu-only", "gpu-only", "shared", "shared-wc"];
    const STATS: [&str; 4] = ["buffer refreshes", "refreshes known to copy nothing", "write-watch asks", "whole copies (no write watch)"];
    let mut out = String::new();
    for (si, st) in STATS.iter().enumerate() {
        out.push_str(&format!("\n    {st}:"));
        for (ci, name) in NAMES.iter().enumerate() {
            let e = &COSTS[si][ci];
            let (ns, bytes, n) = (e[0].swap(0, Relaxed), e[1].swap(0, Relaxed), e[2].swap(0, Relaxed));
            if n == 0 {
                continue;
            }
            out.push_str(&format!(
                " {name} {:.2} ms {:.1} MB x{:.0};",
                ns as f64 / 1e6 / frames,
                bytes as f64 / (1u64 << 20) as f64 / frames,
                n as f64 / frames
            ));
        }
    }
    out
}

/// scarlett-re: every ~10 s, what the landing met per class.
fn class_report() {
    if REPORT_TICK.fetch_add(1, Relaxed) % 2048 != 0 {
        return;
    }
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    let prev = *last;
    match prev {
        None => {
            *last = Some(now);
            return;
        }
        Some(t) if now.duration_since(t).as_secs() < 10 => return,
        _ => *last = Some(now),
    }
    drop(last);
    let mb = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / (1u64 << 20) as f64;
    let (unknown, cpu, gpu, shared, wc) = (
        mb(&LANDED_BY_CLASS[0]),
        mb(&LANDED_BY_CLASS[1]),
        mb(&LANDED_BY_CLASS[2]),
        mb(&LANDED_BY_CLASS[3]),
        mb(&LANDED_BY_CLASS[4]),
    );
    let left = mb(&LAND_SKIPPED_GPU);
    let frames = FRAMES.swap(0, Relaxed).max(1) as f64;
    tracing::warn!(target: "scarlett_re", "scarlett-re CPU refresh costs per frame by class (over {frames:.0} frames; ms are threads' sum):{}", costs_text(frames));
    tracing::warn!(target: "scarlett_re", "scarlett-re asks about GPU-only memory, per frame (threads' sum):{}", wseg_text(frames));
    tracing::warn!(
        target: "scarlett_re",
        "scarlett-re landing by class, last ~10 s (MB): shared {shared:.0}, shared-wc {wc:.0}, gpu-only {gpu:.0} (left on the card {left:.0}), cpu-only {cpu:.0}, unknown {unknown:.0}; declared GPU-only ranges kept off the copy-back so far: {}; aliased GPU-only pages: {}",
        DECLARED_SKIPS.load(Relaxed),
        ALIASES.load(Relaxed)
    );
}
// ---- end scarlett-re ----

const SLOTS: usize = 8192;
const BUCKETS: usize = 1024;
const MODULES: usize = 32;
/// Pages armed per put, and per frame.
const PER_PUT: usize = 4;
const PER_FRAME: u64 = 96;
const PAGE_SIZE: usize = 4096;

static PAGE: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static KEY: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
/// The frame a slot was armed in.
static WHEN: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
/// Frames after which an armed page nobody touched is let go (its flag taken off).
const EXPIRES: u64 = 60;

/// Takes the guard flag off the page at `address`, if it has it.
fn release(address: usize) {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualProtect, VirtualQuery};
    // SAFETY: plain data filled in by the query; one page's protection.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let mut old = 0;
        if VirtualQuery(address as *const _, &mut info, size_of_val(&info)) != 0
            && info.State == MEM_COMMIT
            && info.Protect & PAGE_GUARD != 0
        {
            VirtualProtect(address as *const _, PAGE_SIZE, info.Protect & !PAGE_GUARD, &mut old);
        }
    }
}

/// Per 1 MiB bucket: key (`address >> 20` plus one), armed, ours, read, written.
static BUCKET: [[AtomicU64; 9]; BUCKETS] = [const { [const { AtomicU64::new(0) }; 9] }; BUCKETS];
/// Per image that was not ours: base, reads, writes.
static MODULE: [[AtomicU64; 3]; MODULES] = [const { [const { AtomicU64::new(0) }; 3] }; MODULES];

static FIRST_FRAME: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
static USED: AtomicU64 = AtomicU64::new(0);
static LAST_LOG: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// What `VICTORY_GPU_ONLY` says: unset or 0: nothing; `use`: the buckets a learning run wrote to its
/// file are skipped, nothing is sampled (no cost); anything else (`1`, `learn`): sampled as the trace
/// does, buckets that turn out GPU-only are skipped at once and written to the file.
fn gpu_only_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_GPU_ONLY") {
        Err(_) => 0,
        Ok(v) if v == "0" || v.is_empty() => 0,
        Ok(v) if v == "use" => 1,
        Ok(_) => 2,
    })
}

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_READ_TRACE").is_some_and(|v| v != "0") || gpu_only_mode() == 2)
}

/// The file the learning run writes and the `use` run reads (`VICTORY_GPU_ONLY_FILE`).
fn learned_file() -> String {
    std::env::var("VICTORY_GPU_ONLY_FILE").unwrap_or_else(|_| "gpu_only_buckets.txt".into())
}

/// The buckets of the file: those found GPU-only (`ok`), those the title was seen to touch (`bad`).
fn read_learned() -> (std::collections::HashSet<usize>, std::collections::HashSet<usize>) {
    let (mut ok, mut bad) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    if let Ok(text) = std::fs::read_to_string(learned_file()) {
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let (Some(kind), Some(bucket)) = (words.next(), words.next()) else { continue };
            let Ok(bucket) = usize::from_str_radix(bucket.trim_start_matches("0x"), 16) else { continue };
            match kind {
                "ok" => ok.insert(bucket),
                "bad" => bad.insert(bucket),
                _ => false,
            };
        }
    }
    (ok, bad)
}

/// `VICTORY_GPU_ONLY=1`/`learn` (off by default; learns by the same trace): what shaders write in a
/// 1 MiB bucket that the title's code has not read or written in any of the many first
/// accesses seen after landing is left on the card: it is no longer compared or landed.
/// The title's memory there goes stale, so a read of it by the title is a violation (logged).
/// `VICTORY_GPU_ONLY=use` takes the buckets of an earlier learning run from its file instead.
fn skipping() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| gpu_only_mode() != 0 || fixed().is_some())
}

/// `VICTORY_GPU_ONLY_BUCKETS=0x160a,0x160b,...`: the 1 MiB buckets (address >> 20, hex) taken as
/// GPU-only without any sampling (for measuring the gain without the trace's own cost); or, with
/// `VICTORY_GPU_ONLY=use`, those of the learned file.
fn fixed() -> Option<&'static std::collections::HashSet<usize>> {
    static SET: OnceLock<Option<std::collections::HashSet<usize>>> = OnceLock::new();
    SET.get_or_init(|| {
        let set: std::collections::HashSet<usize> = match std::env::var("VICTORY_GPU_ONLY_BUCKETS") {
            Ok(list) => list.split(',').filter_map(|s| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()).collect(),
            Err(_) if gpu_only_mode() == 1 => {
                let (ok, bad) = read_learned();
                tracing::info!(buckets = ok.len() - ok.intersection(&bad).count(), file = learned_file(), "GPU-only buckets from the learned file");
                ok.difference(&bad).copied().collect()
            }
            Err(_) => return None,
        };
        (!set.is_empty()).then_some(set)
    })
    .as_ref()
}

/// A learning run: what it has found goes to the file (with what earlier runs found, minus whatever
/// the title was ever seen touching).
fn write_learned(rows: &[(u64, u64, u64, u64, u64, u64, u64, u64, u64)]) {
    if gpu_only_mode() != 2 {
        return;
    }
    let (mut ok, mut bad) = read_learned();
    for r in rows {
        let key = r.0 as usize;
        if r.3 > 0 || r.4 > 0 {
            bad.insert(key);
        } else if r.1 >= needs().0 && r.2 >= needs().1 {
            ok.insert(key);
        }
    }
    let mut text = String::new();
    let mut ok: Vec<_> = ok.difference(&bad).copied().collect();
    ok.sort_unstable();
    let mut bad: Vec<_> = bad.into_iter().collect();
    bad.sort_unstable();
    for k in ok {
        text.push_str(&format!("ok {k:#x}\n"));
    }
    for k in bad {
        text.push_str(&format!("bad {k:#x}\n"));
    }
    let _ = std::fs::write(learned_file(), text);
}

static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// Whether the bucket holding `address` has shown nothing but our own accesses so far.
/// What a bucket needs to count as GPU-only: pages armed, and first accesses that were ours
/// (`VICTORY_GPU_ONLY_ARMED`, `VICTORY_GPU_ONLY_OURS`; 30 and 1000). Fewer: more buckets
/// skipped, on less proof that the title never reads them.
fn needs() -> (u64, u64) {
    static N: std::sync::LazyLock<(u64, u64)> = std::sync::LazyLock::new(|| {
        let get = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        (get("VICTORY_GPU_ONLY_ARMED", 30), get("VICTORY_GPU_ONLY_OURS", 1000))
    });
    *N
}

fn verified(address: usize) -> bool {
    let key = (address >> 20) as u64 + 1;
    let mut i = (key as usize).wrapping_mul(0x9E37_79B9) % BUCKETS;
    for _ in 0..BUCKETS {
        let b = &BUCKET[i];
        let k = b[0].load(Relaxed);
        if k == key {
            let (armed, ours) = needs();
            return b[1].load(Relaxed) >= armed && b[2].load(Relaxed) >= ours && b[3].load(Relaxed) == 0 && b[4].load(Relaxed) == 0;
        }
        if k == 0 {
            return false;
        }
        i = (i + 1) % BUCKETS;
    }
    false
}

/// For the compare and the landing: the range `[from, to)` of title memory is one that
/// shaders write and the title does not look at. False unless `VICTORY_GPU_ONLY` is on.
pub(crate) fn gpu_only(from: usize, to: usize) -> bool {
    // scarlett-re: memory the title itself declared GPU-only.
    if declared_gpu_only(from, to) {
        DECLARED_SKIPS.fetch_add(1, Relaxed);
        return true;
    }
    if !skipping() || to <= from {
        return false;
    }
    let yes = match fixed() {
        Some(set) => set.contains(&(from >> 20)) && set.contains(&((to - 1) >> 20)),
        None => verified(from) && verified(to - 1),
    };
    if yes {
        let n = SKIPPED.fetch_add(1, Relaxed) + 1;
        if n % 100_000 == 0 {
            tracing::info!(skipped_ranges = n, "GPU-only: declared ranges left on the card so far (VICTORY_GPU_ONLY)");
        }
    }
    yes
}

/// Our own image: where code in it starts and ends.
/// `VICTORY_GPU_ONLY_LAND=1` (off by default; needs a fixed list in `VICTORY_GPU_ONLY_BUCKETS`): the same
/// buckets are also left alone when what shaders wrote is about to be put into title memory (the relay's
/// landing). `gpu_only` above gates what is *declared*; a declared range can be larger than the buckets
/// where bytes really changed, so the landing is where the bucket of a piece is known. The title's memory
/// there goes stale; a read of it by the title is a violation. A measurement, not a fix.
static LAND_SKIPPED: AtomicU64 = AtomicU64::new(0);
pub(crate) fn land_skip(from: usize, to: usize) -> bool {
    // scarlett-re: what the landing meets, per declared class; GPU-only stays on the card.
    if to > from {
        let class = title_memory_class_of(from);
        LANDED_BY_CLASS[class.min(4) as usize].fetch_add((to - from) as u64, Relaxed);
        class_report();
        if class == CLASS_GPU && declared_gpu_only(from, to) {
            LAND_SKIPPED_GPU.fetch_add((to - from) as u64, Relaxed);
            return true;
        }
    }
    static ON: OnceLock<bool> = OnceLock::new();
    static CENSUS_SKIP: OnceLock<bool> = OnceLock::new();
    if *CENSUS_SKIP.get_or_init(|| std::env::var_os("VICTORY_CENSUS_SKIP").is_some_and(|v| v != "0")) {
        // `VICTORY_CENSUS_SKIP=1` (with `VICTORY_READ_CENSUS=1`): the buckets the census chose after its counting
        // are not landed. The title's memory there goes stale: the question is whether anything minds.
        if to <= from || !ACTIVE.load(Relaxed) {
            return false;
        }
        let (a, b) = ((from >> 20) as u64 + 1, ((to - 1) >> 20) as u64 + 1);
        if census_slot(a).is_none() || census_slot(b).is_none() {
            return false;
        }
        let total = LAND_SKIPPED.fetch_add((to - from) as u64, Relaxed) + (to - from) as u64;
        static LAST: AtomicU64 = AtomicU64::new(0);
        if total / (256 << 20) != LAST.swap(total / (256 << 20), Relaxed) {
            tracing::info!(skipped_mb = total >> 20, "census skip: bytes of pieces left on the card so far (VICTORY_CENSUS_SKIP)");
        }
        return true;
    }
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_GPU_ONLY_LAND").is_some_and(|v| v != "0")) {
        return false;
    }
    if !gpu_only(from, to) {
        return false;
    }
    let total = LAND_SKIPPED.fetch_add((to - from) as u64, Relaxed) + (to - from) as u64;
    static LAST: AtomicU64 = AtomicU64::new(0);
    if total / (256 << 20) != LAST.swap(total / (256 << 20), Relaxed) {
        tracing::info!(skipped_mb = total >> 20, "GPU-only landing: bytes of pieces left on the card so far (VICTORY_GPU_ONLY_LAND)");
    }
    true
}

fn ours() -> (usize, usize) {
    static OURS: OnceLock<(usize, usize)> = OnceLock::new();
    *OURS.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
        };
        let here = ours as *const () as usize;
        let mut module = std::ptr::null_mut();
        // SAFETY: an address of ours, and room for the answer.
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                here as *const u16,
                &mut module,
            )
        };
        if found == 0 {
            return (0, 0);
        }
        let base = module as usize;
        // SAFETY: the header of a loaded image: the PE offset, then SizeOfImage.
        let size = unsafe {
            let pe = base + *((base + 0x3c) as *const u32) as usize;
            *((pe + 0x18 + 0x38) as *const u32) as usize
        };
        (base, base + size)
    })
}

fn bucket(key: usize) -> Option<&'static [AtomicU64; 9]> {
    let mut i = key.wrapping_mul(0x9E37_79B9) % BUCKETS;
    for _ in 0..BUCKETS {
        let b = &BUCKET[i];
        let k = b[0].load(Relaxed);
        if k == key as u64 {
            return Some(b);
        }
        if k == 0 && b[0].compare_exchange(0, key as u64, Relaxed, Relaxed).is_ok() {
            return Some(b);
        }
        if b[0].load(Relaxed) == key as u64 {
            return Some(b);
        }
        i = (i + 1) % BUCKETS;
    }
    None
}

/// Puts the guard flag on the page at `address` (a fresh sample, or one put back after our
/// own access: `fresh`).
fn set(address: usize, frame: u64, fresh: bool) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualProtect, VirtualQuery,
    };
    let slot = (address / PAGE_SIZE) % SLOTS;
    let held = PAGE[slot].load(Relaxed);
    if held != 0 {
        // An armed page nobody touched for a while: let it go (its flag off, so no
        // stray guard fault is left), then this one takes the slot.
        if frame.saturating_sub(WHEN[slot].load(Relaxed)) < EXPIRES
            || PAGE[slot].compare_exchange(held, 0, Relaxed, Relaxed).is_err()
        {
            return;
        }
        release(held);
        if let Some(b) = bucket(KEY[slot].load(Relaxed)) {
            b[5].fetch_add(1, Relaxed);
        }
    }
    // Not where the write guards switch protections.
    if crate::watch::guarded(address, address + 1) || PAGE[slot].compare_exchange(0, address, Relaxed, Relaxed).is_err() {
        return;
    }
    // SAFETY: plain data filled in by the query; one page's protection.
    let done = unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let mut old = 0;
        VirtualQuery(address as *const _, &mut info, size_of_val(&info)) != 0
            && info.State == MEM_COMMIT
            && info.Protect & PAGE_GUARD == 0
            && VirtualProtect(address as *const _, PAGE_SIZE, info.Protect | PAGE_GUARD, &mut old) != 0
    };
    if !done {
        PAGE[slot].store(0, Relaxed);
        return;
    }
    KEY[slot].store((address >> 20) + 1, Relaxed);
    WHEN[slot].store(frame, Relaxed);
    if let Some(b) = bucket((address >> 20) + 1) {
        b[if fresh { 1 } else { 6 }].fetch_add(1, Relaxed);
    }
}

/// Pages we touched ourselves, to be guarded again at the next [`arm`]: the first access
/// is mostly ours (the refresh reads what just landed), and the question is the title's.
static PENDING: [AtomicUsize; 2048] = [const { AtomicUsize::new(0) }; 2048];
static PENDING_HEAD: AtomicUsize = AtomicUsize::new(0);
static PENDING_TAIL: AtomicUsize = AtomicUsize::new(0);

/// After `len` bytes were put into title memory at `at`: a few pages of them
/// get the guard flag.
pub(crate) fn arm(at: usize, len: usize, written: usize) {
    census_arm(at, len);
    if !on() || len == 0 {
        return;
    }
    let frame = crate::frame::current();
    FIRST_FRAME.compare_exchange(0, frame.max(1), Relaxed, Relaxed).ok();
    LAST_FRAME.store(frame, Relaxed);
    if let Some(b) = bucket((at >> 20) + 1) {
        b[7].fetch_add(len as u64, Relaxed);
        b[8].fetch_add(written as u64, Relaxed);
    }
    if FRAME.swap(frame, Relaxed) != frame {
        USED.store(0, Relaxed);
    }
    let mut again = 0;
    while again < 32 {
        let i = PENDING_TAIL.fetch_add(1, Relaxed);
        if i >= PENDING_HEAD.load(Relaxed) {
            PENDING_TAIL.fetch_sub(1, Relaxed);
            break;
        }
        let address = PENDING[i % 2048].swap(0, Relaxed);
        if address != 0 && !(skipping() && verified(address)) {
            set(address, frame, false);
            again += 1;
        }
    }
    let first = at / PAGE_SIZE;
    let last = (at + len - 1) / PAGE_SIZE;
    let pages = last - first + 1;
    let step = (pages / PER_PUT).max(1);
    let mut page = first;
    let mut taken = 0;
    while page <= last && taken < PER_PUT {
        if USED.fetch_add(1, Relaxed) >= PER_FRAME {
            break;
        }
        taken += 1;
        let address = page * PAGE_SIZE;
        page += step;
        set(address, frame, true);
    }
    log_sometimes();
}

/// For the fault handler: a guard fault at `address` by the instruction at
/// `rip`; `write` is the access kind the system reported (0 read, 1 write).
/// True if the page was one armed here (the access goes on).
pub(crate) fn fault(address: usize, rip: usize, kind: usize) -> bool {
    if census_fault(address, rip, kind) {
        return true;
    }
    if !on() {
        return false;
    }
    let page = address / PAGE_SIZE * PAGE_SIZE;
    let slot = (page / PAGE_SIZE) % SLOTS;
    if PAGE[slot].load(Relaxed) != page || PAGE[slot].compare_exchange(page, 0, Relaxed, Relaxed).is_err() {
        return false;
    }
    let key = KEY[slot].load(Relaxed);
    let (from, to) = ours();
    let mine = (from..to).contains(&rip);
    if mine {
        PENDING[PENDING_HEAD.fetch_add(1, Relaxed) % 2048].store(page, Relaxed);
    }
    if let Some(b) = bucket(key) {
        if mine {
            b[2].fetch_add(1, Relaxed);
        } else {
            b[3 + (kind == 1) as usize].fetch_add(1, Relaxed);
        }
    }
    if !mine {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        // SAFETY: plain data filled in by the query.
        let base = unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            if VirtualQuery(rip as *const _, &mut info, size_of_val(&info)) == 0 { 0 } else { info.AllocationBase as u64 }
        };
        for m in &MODULE {
            let k = m[0].load(Relaxed);
            if (k == base || (k == 0 && m[0].compare_exchange(0, base, Relaxed, Relaxed).is_ok()))
                || m[0].load(Relaxed) == base
            {
                m[1 + (kind == 1) as usize].fetch_add(1, Relaxed);
                break;
            }
        }
    }
    true
}

fn name_of(base: u64) -> String {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut name = [0u16; 512];
    // SAFETY: a base the system gave; room for the answer.
    let n = unsafe { GetModuleFileNameW(base as usize as _, name.as_mut_ptr(), name.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&name[..n]);
    path.rsplit(['\\', '/']).next().unwrap_or("?").to_owned()
}

fn log_sometimes() {
    let mut last = LAST_LOG.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed().as_secs() < 5) {
        return;
    }
    *last = Some(std::time::Instant::now());
    let mut rows: Vec<(u64, u64, u64, u64, u64, u64, u64, u64, u64)> = BUCKET
        .iter()
        .filter(|b| b[0].load(Relaxed) != 0)
        .map(|b| (b[0].load(Relaxed) - 1, b[1].load(Relaxed), b[2].load(Relaxed), b[3].load(Relaxed), b[4].load(Relaxed), b[5].load(Relaxed), b[6].load(Relaxed), b[7].load(Relaxed), b[8].load(Relaxed)))
        .collect();
    write_learned(&rows);
    rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.8));
    let frames = (LAST_FRAME.load(Relaxed).saturating_sub(FIRST_FRAME.load(Relaxed)) + 1) as f64;
    let (mut a, mut o, mut r, mut w) = (0, 0, 0, 0);
    for x in &rows {
        a += x.1;
        o += x.2;
        r += x.3;
        w += x.4;
    }
    let lines: Vec<String> = rows
        .iter()
        .take(40)
        .map(|x| format!("{:#x}MiB armed {} first-by-us {} first-by-others-read {} first-by-others-write {} untouched-until-released {} re-armed {} landed {:.2} MB/frame, written back {:.2} MB/frame", x.0, x.1, x.2, x.3, x.4, x.5, x.6, x.7 as f64 / 1e6 / frames, x.8 as f64 / 1e6 / frames))
        .collect();
    let modules: Vec<String> = MODULE
        .iter()
        .filter(|m| m[0].load(Relaxed) != 0)
        .map(|m| format!("{} reads {} writes {}", name_of(m[0].load(Relaxed)), m[1].load(Relaxed), m[2].load(Relaxed)))
        .collect();
    tracing::info!(
        armed = a,
        ours = o,
        others_read = r,
        others_write = w,
        buckets = rows.len(),
        skipped_ranges = SKIPPED.load(Relaxed),
        "read trace: first access to pages shaders wrote (cumulative); buckets {lines:#?}; images {modules:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// `VICTORY_READ_CENSUS=1` (or `lo-hi`, hex 1 MiB buckets): a measurement, off by default, that changes nothing.
// Addresses of the busiest memory differ from run to run, so a list taken from one run does not fit the next:
// with `1` the census first counts, for `VICTORY_CENSUS_AFTER` frames (default 600), which 1 MiB buckets
// shaders' writes land in, then watches the busiest 24. One in `VICTORY_CENSUS_STRIDE` (default 4) pages of
// them gets the one-shot guard flag after each landing, and every first access is counted by who made it, per
// frame: the title's own code, the layer's texture queue (`census_tag(1)`), or the layer's other code
// (refresh, compare, landing). Refusals are counted by reason. With `lo-hi` those buckets are watched at once.
// ---------------------------------------------------------------------------------------------

thread_local! {
    static TAG: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Marks the reads this thread makes until the value is dropped as of `kind` (1: texture queue).
pub(crate) struct CensusTag(u8);

pub(crate) fn census_tag(kind: u8) -> CensusTag {
    CensusTag(TAG.with(|t| t.replace(kind)))
}

impl Drop for CensusTag {
    fn drop(&mut self) {
        let _ = TAG.try_with(|t| t.set(self.0));
    }
}

/// `None`: off. `Some(None)`: the busiest buckets after a while. `Some(Some((lo, hi)))`: these.
fn census_cfg() -> Option<Option<(usize, usize)>> {
    static R: OnceLock<Option<Option<(usize, usize)>>> = OnceLock::new();
    *R.get_or_init(|| {
        let v = std::env::var("VICTORY_READ_CENSUS").ok()?;
        if v.is_empty() || v == "0" {
            return None;
        }
        Some(v.split_once('-').and_then(|(a, b)| {
            Some((
                usize::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()?,
                usize::from_str_radix(b.trim().trim_start_matches("0x"), 16).ok()?,
            ))
        }))
    })
}

fn census_stride() -> usize {
    static S: OnceLock<usize> = OnceLock::new();
    *S.get_or_init(|| std::env::var("VICTORY_CENSUS_STRIDE").ok().and_then(|v| v.parse().ok()).filter(|&n| n >= 1).unwrap_or(4))
}

fn census_after() -> u64 {
    static S: OnceLock<u64> = OnceLock::new();
    *S.get_or_init(|| std::env::var("VICTORY_CENSUS_AFTER").ok().and_then(|v| v.parse().ok()).unwrap_or(600))
}

const SEL: usize = 24;
const TAB: usize = 4096;
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The watched buckets: `(address >> 20) + 1`, 0 for none.
static SEL_KEY: [AtomicU64; SEL] = [const { AtomicU64::new(0) }; SEL];
static SEL_N: AtomicUsize = AtomicUsize::new(0);
/// Counting before the choice: per bucket, its key and the bytes landed in it.
static TAB_KEY: [AtomicU64; TAB] = [const { AtomicU64::new(0) }; TAB];
static TAB_BYTES: [AtomicU64; TAB] = [const { AtomicU64::new(0) }; TAB];
static CHOOSING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Per 4 KiB page of the watched buckets (256 each): 0 never armed, 1 armed, 2 touched (to be armed again).
fn census_state() -> &'static [std::sync::atomic::AtomicU8] {
    static STATE: OnceLock<Vec<std::sync::atomic::AtomicU8>> = OnceLock::new();
    STATE.get_or_init(|| (0..SEL * 256).map(|_| std::sync::atomic::AtomicU8::new(0)).collect())
}

/// 0 armed, 1 refused (guarded view memory), 2 refused (the system: not committed, already flagged, no access),
/// 3 armed again after a touch, 4 title read, 5 title write, 6 texture queue read, 7 texture queue write,
/// 8 other layer code read, 9 other layer code write, 10 pages offered, 11 landings seen.
static CENSUS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
static CENSUS_FIRST: AtomicU64 = AtomicU64::new(0);
static CENSUS_LAST: AtomicU64 = AtomicU64::new(0);
static CENSUS_LOG: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn census_slot(key: u64) -> Option<usize> {
    (0..SEL_N.load(Relaxed).min(SEL)).find(|&i| SEL_KEY[i].load(Relaxed) == key)
}

fn census_count(at: usize, len: usize) {
    let mut a = at;
    let end = at + len;
    while a < end {
        let bucket_end = ((a >> 20) + 1) << 20;
        let n = bucket_end.min(end) - a;
        let key = (a >> 20) as u64 + 1;
        let mut i = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize % TAB;
        for _ in 0..TAB {
            let k = TAB_KEY[i].load(Relaxed);
            if k == key || (k == 0 && TAB_KEY[i].compare_exchange(0, key, Relaxed, Relaxed).is_ok()) || TAB_KEY[i].load(Relaxed) == key {
                TAB_BYTES[i].fetch_add(n as u64, Relaxed);
                break;
            }
            i = (i + 1) % TAB;
        }
        a += n;
    }
}

fn census_choose(frames: f64) {
    let _g = CHOOSING.lock().unwrap_or_else(|e| e.into_inner());
    if ACTIVE.load(Relaxed) {
        return;
    }
    let mut picked: Vec<(u64, u64)> = Vec::new();
    let mut total = 0u64;
    match census_cfg() {
        Some(Some((lo, hi))) => {
            for b in lo..=hi.min(lo + SEL - 1) {
                picked.push((b as u64 + 1, 0));
            }
        }
        _ => {
            let mut rows: Vec<(u64, u64)> =
                (0..TAB).filter(|&i| TAB_KEY[i].load(Relaxed) != 0).map(|i| (TAB_KEY[i].load(Relaxed), TAB_BYTES[i].load(Relaxed))).collect();
            total = rows.iter().map(|r| r.1).sum();
            rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.1));
            picked = rows.into_iter().take(SEL).collect();
        }
    }
    let got: u64 = picked.iter().map(|r| r.1).sum();
    for (i, r) in picked.iter().enumerate() {
        SEL_KEY[i].store(r.0, Relaxed);
    }
    SEL_N.store(picked.len(), Relaxed);
    let list: Vec<String> = picked.iter().map(|r| format!("{:#x}MiB {:.2} MB/frame", r.0 - 1, r.1 as f64 / 1e6 / frames.max(1.0))).collect();
    tracing::info!(
        buckets = picked.len(),
        share_of_landed = format_args!("{:.0}%", if total == 0 { 0.0 } else { got as f64 / total as f64 * 100.0 }),
        "read census: watching these 1 MiB buckets from now on: {list:?}"
    );
    census_state();
    ACTIVE.store(true, Relaxed);
}

fn census_arm(at: usize, len: usize) {
    let Some(cfg) = census_cfg() else { return };
    if len == 0 {
        return;
    }
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualProtect, VirtualQuery};
    let frame = crate::frame::current();
    CENSUS_FIRST.compare_exchange(0, frame.max(1), Relaxed, Relaxed).ok();
    CENSUS_LAST.store(frame, Relaxed);
    if !ACTIVE.load(Relaxed) {
        census_count(at, len);
        let frames = frame.saturating_sub(CENSUS_FIRST.load(Relaxed)) + 1;
        if cfg.is_some() || frames >= census_after() {
            census_choose(frames as f64);
        }
        return;
    }
    CENSUS[11].fetch_add(1, Relaxed);
    // `VICTORY_CENSUS_ARM=0`: no guard flags (only the counting and the choice), e.g. for the skip run.
    static ARM: OnceLock<bool> = OnceLock::new();
    if !*ARM.get_or_init(|| std::env::var("VICTORY_CENSUS_ARM").map_or(true, |v| v != "0")) {
        census_log();
        return;
    }
    let state = census_state();
    let stride = census_stride();
    let mut page = at / PAGE_SIZE;
    let last = (at + len - 1) / PAGE_SIZE;
    page += (stride - page % stride) % stride;
    while page <= last {
        let address = page * PAGE_SIZE;
        page += stride;
        let Some(slot) = census_slot((address >> 20) as u64 + 1) else { continue };
        let idx = slot * 256 + ((address >> 12) & 255);
        CENSUS[10].fetch_add(1, Relaxed);
        let was = state[idx].load(Relaxed);
        if was == 1 {
            continue;
        }
        if crate::watch::guarded(address, address + 1) {
            CENSUS[1].fetch_add(1, Relaxed);
            continue;
        }
        // SAFETY: plain data filled in by the query; one page's protection.
        let done = unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let mut old = 0;
            VirtualQuery(address as *const _, &mut info, size_of_val(&info)) != 0
                && info.State == MEM_COMMIT
                && info.Protect & PAGE_GUARD == 0
                && VirtualProtect(address as *const _, PAGE_SIZE, info.Protect | PAGE_GUARD, &mut old) != 0
        };
        if done {
            state[idx].store(1, Relaxed);
            CENSUS[if was == 2 { 3 } else { 0 }].fetch_add(1, Relaxed);
        } else {
            CENSUS[2].fetch_add(1, Relaxed);
        }
    }
    census_log();
}

fn census_fault(address: usize, rip: usize, kind: usize) -> bool {
    if census_cfg().is_none() || !ACTIVE.load(Relaxed) {
        return false;
    }
    let Some(slot) = census_slot((address >> 20) as u64 + 1) else { return false };
    let state = census_state();
    let idx = slot * 256 + ((address >> 12) & 255);
    if state[idx].compare_exchange(1, 2, Relaxed, Relaxed).is_err() {
        return false;
    }
    let (mine_from, mine_to) = ours();
    let who = if TAG.try_with(|t| t.get()).unwrap_or(0) == 1 {
        6
    } else if (mine_from..mine_to).contains(&rip) {
        8
    } else {
        4
    };
    CENSUS[who + (kind == 1) as usize].fetch_add(1, Relaxed);
    census_site(who + (kind == 1) as usize, rip, mine_from);
    true
}

/// The instructions that first touch census pages, by class (4 title, 6 texture queue, 8 layer's other code) and
/// by kind of access: the image's base (`AllocationBase`), the address minus it (the RVA), the count. A fixed table,
/// no lock, no allocation: it is filled from the fault handler.
const SITES: usize = 256;
static SITE_KEY: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static SITE_BASE: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static SITE_N: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];

fn census_site(who: usize, rip: usize, ours_from: usize) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let base = if who >= 8 {
        ours_from as u64
    } else {
        // SAFETY: plain data filled in by the query.
        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            if VirtualQuery(rip as *const _, &mut info, size_of_val(&info)) == 0 { 0 } else { info.AllocationBase as u64 }
        }
    };
    let key = ((rip as u64).wrapping_sub(base) << 5) | who as u64 | 0x10; // never 0
    let mut i = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize % SITES;
    for _ in 0..SITES {
        let k = SITE_KEY[i].load(Relaxed);
        if k == key && SITE_BASE[i].load(Relaxed) == base {
            SITE_N[i].fetch_add(1, Relaxed);
            return;
        }
        if k == 0 && SITE_KEY[i].compare_exchange(0, key, Relaxed, Relaxed).is_ok() {
            SITE_BASE[i].store(base, Relaxed);
            SITE_N[i].fetch_add(1, Relaxed);
            return;
        }
        i = (i + 1) % SITES;
    }
}

fn census_sites_text() -> String {
    let mut rows: Vec<(u64, usize, u64, u64)> = (0..SITES)
        .filter(|&i| SITE_KEY[i].load(Relaxed) != 0)
        .map(|i| (SITE_N[i].load(Relaxed), (SITE_KEY[i].load(Relaxed) & 0xf) as usize, SITE_KEY[i].load(Relaxed) >> 5, SITE_BASE[i].load(Relaxed)))
        .collect();
    rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
    rows.iter()
        .take(12)
        .map(|&(n, who, rva, base)| {
            let class = match who {
                4 | 5 => "title",
                6 | 7 => "texture queue",
                _ => "layer",
            };
            let access = if who % 2 == 1 { "write" } else { "read" };
            format!("{class} {access} {} +{rva:#x} x{n}", if who >= 8 { "victory".to_owned() } else { name_of(base) })
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn census_log() {
    let mut last = CENSUS_LOG.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed().as_secs() < 5) {
        return;
    }
    *last = Some(std::time::Instant::now());
    let frames = (CENSUS_LAST.load(Relaxed).saturating_sub(CENSUS_FIRST.load(Relaxed)) + 1) as f64;
    let c: Vec<f64> = CENSUS.iter().map(|x| x.load(Relaxed) as f64).collect();
    let n = census_stride() as f64;
    let per = |i: usize| c[i] / frames;
    tracing::info!(
        sample_one_in = census_stride(),
        armed = c[0],
        armed_again = c[3],
        refused_guarded_view = c[1],
        refused_by_system = c[2],
        landings = c[11],
        "read census (cumulative); per frame (x{n} = whole watched set): title read {:.1} ({:.1}) write {:.1}; texture queue read {:.1} ({:.1}) write {:.1}; other layer code (refresh, compare, landing) read {:.1} write {:.1}; sampled pages offered {:.0} per frame",
        per(4),
        per(4) * n,
        per(5),
        per(6),
        per(6) * n,
        per(7),
        per(8),
        per(9),
        per(10),
    );
    tracing::info!("read census sites (image +RVA of the instruction, cumulative, top 12): {}", census_sites_text());
}

// scarlett-re: pages the title maps or unmaps itself, by the class of the memory (cpu, gpu, shared, shared-wc, unknown).
static MAPS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

static MAP_NS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
static MAP_CALLS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// scarlett-re: the time of one mapping call of the title's, added to its class when dropped.
pub struct MapTimed(usize, std::time::Instant);

impl Drop for MapTimed {
    fn drop(&mut self) {
        MAP_NS[self.0].fetch_add(self.1.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        MAP_CALLS[self.0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// scarlett-re: `n` pages from `at` mapped or unmapped by a call of the title's; the call is timed
/// until what this returns is dropped.
pub fn title_map_noted(at: usize, n: usize) -> MapTimed {
    // Classes 1..=4 are cpu, gpu, shared, shared-wc; 0 (not declared) goes last.
    let c = match title_memory_class_of(at) { c @ 1..=4 => c as usize - 1, _ => 4 };
    MAPS[c].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    MapTimed(c, std::time::Instant::now())
}

pub(crate) fn maps_text(frames: f64) -> String {
    let take = |a: &[std::sync::atomic::AtomicU64; 5]| -> Vec<f64> {
        a.iter().map(|m| m.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames).collect()
    };
    let (t, ns, calls) = (take(&MAPS), take(&MAP_NS), take(&MAP_CALLS));
    let mut out = String::from(" title's mapping calls/frame by class (pages, calls, ms):");
    for (i, name) in ["cpu", "gpu", "shared", "shared-wc", "other"].iter().enumerate() {
        out.push_str(&format!(" {name} {:.0} pages {:.0} calls {:.2} ms;", t[i], calls[i], ns[i] / 1e6));
    }
    out
}
