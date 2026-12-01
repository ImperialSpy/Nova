//! Command queues. The title reads the list type right after the header. Newer titles' queues (the device created as
//! ID3D12Device11) have two more methods before Signal: every slot from 0x70 on is two later (Signal 0x80, timestamp
//! frequency 0x90, PresentX 0x100, the frame-token submission 0x118).
//!
//! Stage 1 (nothing runs on a GPU): ExecuteCommandLists runs nothing, Signal sets the fence at once, Wait passes,
//! CopyPageMappings changes nothing, PresentX shows nothing.

use crate::object::{child_table, hand_out, Iid, Object, Table, This, E_INVALIDARG, HRESULT, QUEUE, S_OK};

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QueueDesc {
    pub kind: u32,
    pub priority: i32,
    pub flags: u32,
    pub nodes: u32,
}

/// CreateCommandQueueX's description.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QueueDescX {
    pub kind: u32,
    pub flags: u32,
    pub engine_or_pipe: u32,
    pub queue: u32,
}

#[repr(C)]
pub struct Queue {
    pub object: Object,
    pub kind: u32,
    pub desc: QueueDesc,
}
const _: () = assert!(std::mem::offset_of!(Queue, kind) == 0x10);

fn queue<'a>(this: This) -> &'a Queue {
    // SAFETY: queue methods only.
    unsafe { &*this.cast::<Queue>() }
}

/// The GPU timestamp rate the title is told (the host's, once there is a host queue).
pub const TIMESTAMP_FREQUENCY: u64 = 100_000_000;

/// Counters for the log: lists executed, signals, presents.
pub static COUNTS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

fn make(desc: QueueDesc, out: *mut This) -> HRESULT {
    let table = if crate::device::newer() { &NEWER_FUNCTIONS } else { &FUNCTIONS };
    hand_out(Box::new(Queue { object: Object::new(table), kind: desc.kind, desc }), out)
}

/// Device method CreateCommandQueue(desc, iid, out).
pub extern "system" fn create(_: This, desc: *const QueueDesc, _iid: *const Iid, out: *mut This) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    make(desc, out)
}

/// Device method CreateCommandQueueX(desc, iid, out): the host picks engines itself.
pub extern "system" fn create_x(_: This, desc: *const QueueDescX, _iid: *const Iid, out: *mut This) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&x) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    make(QueueDesc { kind: x.kind, priority: 0, flags: x.flags, nodes: 1 }, out)
}

// ---------- waits between queues ----------
//
// The title keeps its queues in step with waits for memory values inside its lists (Wait32BitValueX /
// Wait64BitValueX: a compute list's lighting waits for a value a graphics list writes when the G-buffer is done) and
// with fence waits on queues. The host runs every queue's lists on one queue, in the order they are submitted; a
// list run before the work it waits for reads what is not there yet (the lit scene with holes, its minimum luminance
// 0, the title's exposure reset to 1.0: the black world). So, as VIctory's victory-gpu queue.rs does (`waits`,
// `split`, `cuts`): lists are cut at their waits (list.rs `wait_for`, the host list goes on in a new part), and each
// queue's work (list parts, signals, fence waits) is held in order until what it waits for is met: in title memory,
// or written by a part already submitted (the host queue runs in submission order, so that part runs first). What is
// still held is submitted at the present (a wait is not kept across frames), and when the title blocks on a fence,
// up to the signal it waits for. Off unless NOVA_QUEUE_WAITS=1: everything is submitted at once, as before.

/// The title's ExecuteCommandLists calls, counted.
static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// While a part is given to the host: the title's call it came in (counted) and the list's place in it.
    static SUBMITTING: std::cell::Cell<Option<(u64, u32)>> = const { std::cell::Cell::new(None) };
}

/// (Diagnostics.) The title's ExecuteCommandLists call (counted) and list place of what the host is given now.
pub fn submitting() -> Option<(u64, u32)> {
    SUBMITTING.get()
}

/// Whether waits are honoured: NOVA_QUEUE_WAITS=1 (experimental, off by default: with it the lit passes ran in the same
/// order and the GPU hung in a mesh draw 1.5 min into gameplay, run-20261201-180415).
pub fn waits_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NOVA_QUEUE_WAITS").is_ok_and(|v| v == "1"))
}

/// For the log: lists cut at a wait, waits on lists that could not be cut, units held at submission, units submitted
/// after being held, units forced at a present, units forced for a fence the title blocks on, the most units held at
/// once, fence waits held.
pub static WAIT_COUNTS: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];

enum Unit {
    /// Part `part` of list `list` (its host side), the wait that stands before it, its deferred work.
    Part { list: usize, part: usize, wait: Option<crate::list::ValueWait>, deferred: Vec<crate::list::Deferred>, call: (u64, u32) },
    /// The queue's Signal.
    Signal { fence: usize, value: u64 },
    /// The queue's Wait for a fence.
    FenceWait { fence: usize, value: u64 },
}

struct Held {
    seq: u64,
    unit: Unit,
}

#[derive(Default)]
struct Pending {
    /// Per title queue, in submission order.
    queues: Vec<(usize, std::collections::VecDeque<Held>)>,
    next_seq: u64,
    /// Values written by parts submitted whose writes have not landed yet (address: value, bytes).
    promised: std::collections::HashMap<u64, u64>,
    /// Fence values signalled by submitted signals that have not landed yet.
    promised_fences: std::collections::HashMap<usize, u64>,
}

static PENDING: std::sync::Mutex<Option<Pending>> = std::sync::Mutex::new(None);
/// Held while units are submitted (one thread submits at a time, in order).
static PUMP: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_pending<R>(f: impl FnOnce(&mut Pending) -> R) -> R {
    let mut g = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Default::default))
}

fn enqueue(queue: This, units: Vec<Unit>) {
    with_pending(|p| {
        let q = match p.queues.iter().position(|(k, _)| *k == queue as usize) {
            Some(i) => i,
            None => {
                p.queues.push((queue as usize, Default::default()));
                p.queues.len() - 1
            }
        };
        for unit in units {
            let seq = p.next_seq;
            p.next_seq += 1;
            p.queues[q].1.push_back(Held { seq, unit });
        }
    });
}

fn ready(p: &Pending, unit: &Unit) -> bool {
    match unit {
        Unit::Part { wait: Some(w), .. } => {
            w.read().is_none_or(|v| w.holds_for(v))
                || p.promised.get(&w.address).is_some_and(|&v| w.holds_for(v))
        }
        Unit::Part { wait: None, .. } | Unit::Signal { .. } => true,
        Unit::FenceWait { fence, value } => {
            crate::fence::completed(*fence as This) >= *value || p.promised_fences.get(fence).is_some_and(|v| v >= value)
        }
    }
}

/// Takes the next unit to submit: the oldest queue head that is ready, or (`force`) the oldest head of all.
fn next(force: bool) -> Option<Unit> {
    with_pending(|p| {
        let mut best: Option<(usize, u64)> = None;
        for (i, (_, q)) in p.queues.iter().enumerate() {
            if let Some(h) = q.front()
                && (force || ready(p, &h.unit))
                && best.is_none_or(|(_, s)| h.seq < s)
            {
                best = Some((i, h.seq));
            }
        }
        let (i, _) = best?;
        let h = p.queues[i].1.pop_front()?;
        // Promised: what it writes once it runs (later parts waiting for it may follow it on the host queue).
        match &h.unit {
            Unit::Part { deferred, .. } => {
                for d in deferred {
                    if let crate::list::Deferred::Write { at, value, bytes, what: 0 } = *d {
                        let v = if bytes == 8 { value } else { value & 0xFFFF_FFFF };
                        p.promised.insert(at, v);
                    }
                }
            }
            Unit::Signal { fence, value } => {
                let e = p.promised_fences.entry(*fence).or_insert(0);
                *e = (*e).max(*value);
            }
            Unit::FenceWait { .. } => {}
        }
        Some(h.unit)
    })
}

fn held_count() -> usize {
    with_pending(|p| p.queues.iter().map(|(_, q)| q.len()).sum())
}

fn submit(unit: Unit) {
    match unit {
        Unit::Part { list, part, deferred, call, .. } => {
            SUBMITTING.set(Some(call));
            {
                let mut host = crate::list::host_of(list as This);
                if let Some(h) = host.as_mut() {
                    crate::device::backend().execute(&mut [(h, part)]);
                }
            }
            SUBMITTING.set(None);
            // What the part's GPU would have written to title memory: written once the GPU ran it.
            if !deferred.is_empty() {
                crate::device::backend().after_gpu(Box::new(move || {
                    crate::list::run_work(&deferred);
                    with_pending(|p| {
                        for d in &deferred {
                            if let crate::list::Deferred::Write { at, what: 0, .. } = *d {
                                p.promised.remove(&at);
                            }
                        }
                    });
                }));
            }
        }
        Unit::Signal { fence, value } => {
            crate::device::backend().after_gpu(Box::new(move || {
                crate::fence::set(fence as This, value);
                with_pending(|p| {
                    if p.promised_fences.get(&fence).is_some_and(|&v| v <= value) {
                        p.promised_fences.remove(&fence);
                    }
                });
            }));
        }
        // (Everything submitted before it runs first on the host queue.)
        Unit::FenceWait { .. } => {}
    }
}

/// Submits what is ready, in order; `force`: everything held.
fn pump(force: bool) {
    let _one = PUMP.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let Some(unit) = next(false) else {
            if !force {
                break;
            }
            match next(true) {
                Some(unit) => {
                    WAIT_COUNTS[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    submit(unit);
                    continue;
                }
                None => break,
            }
        };
        submit(unit);
    }
}

/// Forced, in order, until `until` says done (or nothing is held).
fn force_until(mut until: impl FnMut(&Pending) -> bool, count: usize) {
    let _one = PUMP.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if with_pending(|p| until(p)) {
            break;
        }
        let unit = match next(false) {
            Some(u) => u,
            None => match next(true) {
                Some(u) => {
                    WAIT_COUNTS[count].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    u
                }
                None => break,
            },
        };
        submit(unit);
    }
}

/// The title resets list `list` (or releases it): its parts still held are submitted first, in order.
pub fn flush_list(list: This) {
    if !waits_on() {
        return;
    }
    let mine = |p: &Pending| {
        !p.queues.iter().any(|(_, q)| q.iter().any(|h| matches!(h.unit, Unit::Part { list: l, .. } if l == list as usize)))
    };
    if with_pending(|p| mine(p)) {
        return;
    }
    force_until(mine, 5);
}

/// The title reads fence `fence`'s value: a signal of it still held is submitted (the title may poll until it moves).
pub fn flush_signals_of(fence: This) {
    if !waits_on() {
        return;
    }
    let held = with_pending(|p| {
        p.queues
            .iter()
            .flat_map(|(_, q)| q.iter())
            .filter_map(|h| match h.unit {
                Unit::Signal { fence: f, value } if f == fence as usize => Some(value),
                _ => None,
            })
            .min()
    });
    if let Some(value) = held {
        flush_for_fence(fence, value);
    }
}

/// What became ready (a fence the CPU set): submitted.
pub fn flush_ready() {
    if waits_on() && held_count() > 0 {
        pump(false);
    }
}

/// The present: what queues still hold is submitted.
pub fn flush_all() {
    if waits_on() && held_count() > 0 {
        pump(true);
    }
}

/// The title is about to block on (or ask an event of) fence `fence` reaching `value`: the held work is submitted, in
/// order, until a signal of that value is submitted (or nothing is held).
pub fn flush_for_fence(fence: This, value: u64) {
    if !waits_on() {
        return;
    }
    force_until(
        |p| p.promised_fences.get(&(fence as usize)).is_some_and(|&v| v >= value) || crate::fence::completed(fence) >= value,
        5,
    );
}

/// Signals / waits on a queue: held behind its earlier work.
fn queue_unit(queue: This, unit: Unit) {
    enqueue(queue, vec![unit]);
    pump(false);
    note_held();
}

fn note_held() {
    let n = held_count() as u64;
    WAIT_COUNTS[6].fetch_max(n, std::sync::atomic::Ordering::Relaxed);
}

extern "system" fn execute(this: This, count: u32, lists: *const This) {
    if lists.is_null() {
        return;
    }
    COUNTS[0].fetch_add(u64::from(count), std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the title passes `count` of our lists.
    let lists = unsafe { std::slice::from_raw_parts(lists, count as usize) };
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if !waits_on() {
        SUBMITTING.set(Some((call, 0)));
        let mut held: Vec<_> = lists.iter().filter(|l| !l.is_null()).map(|&l| crate::list::host_of(l)).collect();
        let mut hosts: Vec<(&mut Box<dyn crate::host::HostList>, usize)> =
            held.iter_mut().filter_map(|h| h.as_mut()).map(|h| (h, 0)).collect();
        if !hosts.is_empty() {
            crate::device::backend().execute(&mut hosts);
        }
        SUBMITTING.set(None);
        drop(hosts);
        drop(held);
        // What the lists' GPU would have written to title memory: taken now, written once the GPU ran them.
        let work: Vec<crate::list::Deferred> =
            lists.iter().filter(|l| !l.is_null()).flat_map(|&l| crate::list::take_deferred(l)).collect();
        if !work.is_empty() {
            crate::device::backend().after_gpu(Box::new(move || {
                crate::list::run_work(&work);
            }));
        }
        return;
    }
    // Each list's parts, each behind the wait it was cut at, with the deferred work recorded before the next cut.
    let mut units = Vec::new();
    for (place, &l) in lists.iter().enumerate().filter(|(_, l)| !l.is_null()) {
        let call = (call, place as u32);
        let cuts = crate::list::take_cuts(l);
        let mut deferred = crate::list::take_deferred(l);
        let parts = crate::list::host_of(l).as_mut().map_or(1, |h| h.parts());
        if parts != cuts.len() + 1 {
            // (Not expected: the host cut where the list noted a cut.) One unit, no waits.
            units.push(Unit::Part { list: l as usize, part: 0, wait: None, deferred, call });
            for p in 1..parts {
                units.push(Unit::Part { list: l as usize, part: p, wait: None, deferred: Vec::new(), call });
            }
            continue;
        }
        let mut taken = 0;
        for p in 0..parts {
            let end = if p < cuts.len() { cuts[p].deferred_before.min(deferred.len()) } else { deferred.len() };
            let mine: Vec<_> = deferred.drain(..end.saturating_sub(taken).min(deferred.len())).collect();
            taken = taken.max(end);
            let wait = if p == 0 { None } else { Some(cuts[p - 1].wait) };
            units.push(Unit::Part { list: l as usize, part: p, wait, deferred: mine, call });
        }
    }
    let n = units.len() as u64;
    enqueue(this, units);
    pump(false);
    let held = held_count() as u64;
    if held > 0 {
        WAIT_COUNTS[2].fetch_add(held.min(n), std::sync::atomic::Ordering::Relaxed);
    }
    note_held();
}

extern "system" fn execute_x(this: This, count: u32, lists: *const This, _token: u64, _flags: u32) {
    execute(this, count, lists);
}

extern "system" fn signal(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    COUNTS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Once the GPU ran what the queue was given before (at once without a GPU).
    let fence = fence as usize;
    if waits_on() {
        // Behind the queue's held work.
        queue_unit(this, Unit::Signal { fence, value });
        return S_OK;
    }
    crate::device::backend().after_gpu(Box::new(move || crate::fence::set(fence as This, value)));
    S_OK
}

/// Signal with top/bottom-of-pipe settings.
extern "system" fn signal2_x(this: This, fence: This, value: u64, _bottom: *const u8, _top: *const u8) -> HRESULT {
    signal(this, fence, value)
}

/// The GPU waits for the fence: the queue's later work is held until a signal of that value was submitted (waits_on).
extern "system" fn wait(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    if waits_on() {
        let pending = crate::fence::completed(fence) < value;
        if pending {
            WAIT_COUNTS[7].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        queue_unit(this, Unit::FenceWait { fence: fence as usize, value });
    }
    S_OK
}

extern "system" fn timestamp_frequency(_: This, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(TIMESTAMP_FREQUENCY) };
    S_OK
}

extern "system" fn desc(this: This, out: *mut QueueDesc) {
    if !out.is_null() {
        // SAFETY: room for a description.
        unsafe { out.write(queue(this).desc) };
    }
}

#[repr(C)]
struct PageRange {
    kind: u32,
    start: u32,
    count: u32,
}

#[repr(C)]
struct PageBatch {
    dest: u64,
    count: u32,
    ranges: *const PageRange,
}

/// CopyPageMappingsBatchX(count, batches, pool, pool_pages, flags): updates the GPU's page tables (UpdateTileMappings).
extern "system" fn copy_page_mappings(
    _: This,
    count: u32,
    batches: *const PageBatch,
    pool: u64,
    _pool_pages: u32,
    _flags: u32,
) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    if batches.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes `count` batches, each pointing to `b.count` ranges.
    let raw_batches = unsafe { std::slice::from_raw_parts(batches, count as usize) };
    let mut owned: Vec<(u64, Vec<(u32, u32, u32)>)> = Vec::with_capacity(raw_batches.len());
    for b in raw_batches {
        if b.count == 0 || b.ranges.is_null() {
            continue;
        }
        // SAFETY: as above.
        let ranges = unsafe { std::slice::from_raw_parts(b.ranges, b.count as usize) };
        owned.push((b.dest, ranges.iter().map(|r| (r.kind, r.start, r.count)).collect()));
    }
    let refs: Vec<(u64, &[(u32, u32, u32)])> = owned.iter().map(|(d, r)| (*d, r.as_slice())).collect();
    crate::device::backend().copy_page_mappings(pool, &refs);
    S_OK
}

/// What PresentX names for each plane (GDKX d3d12_xs.h D3D12XBOX_PRESENT_PLANE_PARAMETERS, 72 bytes): a token,
/// `count` resources (the first is the image), the source rectangle of each, where it goes on the screen, colour
/// space, the scaler's filter, extended descriptions, flags. Up to two planes (D3D12XBOX_PRESENT_PLANES_MAX).
#[repr(C)]
pub struct Plane {
    pub token: u64,
    pub count: u32,
    pub resources: *const This,
    pub source_rects: *const [i32; 4],
    pub placement: *const u8,
    pub color_space: u32,
    pub filter: u32,
    pub extended_count: u32,
    pub extended: *const u8,
    pub flags: u32,
}
const _: () = assert!(size_of::<Plane>() == 72);

/// One presented plane as the backend is told of it: its image, the image's description, the source rectangle (all
/// zero: none given), the plane's flags.
pub type PlaneSeen = (This, crate::resource::ResourceDesc, [i32; 4], u32);

/// PresentX(planes, plane parameters, parameters): the backend shows the first plane's image.
extern "system" fn present(_: This, planes: u32, plane: *const Plane, _parameters: *const u8) -> HRESULT {
    let frame = COUNTS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // SAFETY: the title passes `planes` plane descriptions (null tolerated); their resources are ours.
    let back = unsafe {
        (planes > 0)
            .then(|| plane.as_ref())
            .flatten()
            .filter(|p| p.count > 0 && !p.resources.is_null())
            .map(|p| *p.resources)
            .filter(|r| !r.is_null())
            .map(|r| (r, (*r.cast::<crate::resource::Resource>()).desc))
    };
    // Every plane (the backend says them in its log: which one holds the scene).
    let mut seen: Vec<PlaneSeen> = Vec::new();
    for i in 0..planes.min(2) as usize {
        // SAFETY: as above.
        unsafe {
            let Some(p) = plane.add(i).as_ref() else { break };
            if p.count == 0 || p.resources.is_null() || (*p.resources).is_null() {
                continue;
            }
            let r = *p.resources;
            let rect = p.source_rects.as_ref().copied().unwrap_or([0; 4]);
            seen.push((r, (*r.cast::<crate::resource::Resource>()).desc, rect, p.flags));
        }
    }
    // What the queues still hold runs before the present (a wait is not kept across frames).
    flush_all();
    crate::device::backend().planes_seen(frame, &seen);
    crate::device::backend().present(back, frame);
    S_OK
}

extern "system" fn marker() {}

/// Slots in the older layout; [`newer_slot`] moves them for newer titles.
const METHODS: [(usize, *const ()); 12] = [
    (10, execute as *const ()),             // 0x50
    (11, marker as *const ()),              // 0x58 SetMarker
    (12, marker as *const ()),              // 0x60 BeginEvent
    (13, marker as *const ()),              // 0x68 EndEvent
    (14, signal as *const ()),              // 0x70
    (15, wait as *const ()),                // 0x78
    (16, timestamp_frequency as *const ()), // 0x80
    (26, desc as *const ()),                // 0xd0
    (29, copy_page_mappings as *const ()),  // 0xe8
    (30, present as *const ()),             // 0xf0 PresentX
    (32, signal2_x as *const ()),           // 0x100
    (33, execute_x as *const ()),           // 0x108
];

const fn newer_slot(slot: usize) -> usize {
    if slot >= 14 { slot + 2 } else { slot }
}

const fn table(newer: bool) -> [*const (); 40] {
    let mut f = child_table::<Queue, QUEUE, 40>();
    let mut i = 0;
    while i < METHODS.len() {
        let (slot, m) = METHODS[i];
        f[if newer { newer_slot(slot) } else { slot }] = m;
        i += 1;
    }
    f
}

static FUNCTIONS: Table<40> = Table(table(false));
static NEWER_FUNCTIONS: Table<40> = Table(table(true));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;

    #[test]
    fn a_queue_signal_reaches_the_fence_at_once_in_the_newer_layout() {
        let version = [crate::device::CHECKED_VERSION];
        let mut d: This = std::ptr::null();
        crate::device::create(std::ptr::null(), version.as_ptr(), &crate::device::LEVEL_IIDS[8], &mut d);
        let mut q: This = std::ptr::null();
        let desc = QueueDesc { kind: 0, priority: 0, flags: 0, nodes: 1 };
        assert_eq!(create(d, &desc, std::ptr::null(), &mut q), S_OK);
        assert_eq!(unsafe { (q as *const u8).add(0x10).cast::<u32>().read() }, 0);
        let mut f: This = std::ptr::null();
        crate::fence::create(d, 0, 0, std::ptr::null(), &mut f);
        let sig: extern "system" fn(This, This, u64) -> HRESULT = unsafe { slot(q, 0x80) };
        assert_eq!(sig(q, f, 5), S_OK);
        assert_eq!(crate::fence::completed(f), 5);
        let freq: extern "system" fn(This, *mut u64) -> HRESULT = unsafe { slot(q, 0x90) };
        let mut hz = 0;
        assert_eq!(freq(q, &mut hz), S_OK);
        assert_eq!(hz, TIMESTAMP_FREQUENCY);
        let present: extern "system" fn(This, u32, *const Plane, *const u8) -> HRESULT = unsafe { slot(q, 0x100) };
        assert_eq!(present(q, 0, std::ptr::null(), std::ptr::null()), S_OK);
    }
}
