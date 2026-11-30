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

extern "system" fn execute(_: This, count: u32, lists: *const This) {
    if lists.is_null() {
        return;
    }
    COUNTS[0].fetch_add(u64::from(count), std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the title passes `count` of our lists.
    let lists = unsafe { std::slice::from_raw_parts(lists, count as usize) };
    let mut held: Vec<_> = lists.iter().filter(|l| !l.is_null()).map(|&l| crate::list::host_of(l)).collect();
    let mut hosts: Vec<&mut Box<dyn crate::host::HostList>> = held.iter_mut().filter_map(|h| h.as_mut()).collect();
    if !hosts.is_empty() {
        crate::device::backend().execute(&mut hosts);
    }
    drop(hosts);
    drop(held);
    // What the lists' GPU would have written to title memory: taken now, written once the GPU ran them.
    let work: Vec<crate::list::Deferred> = lists.iter().filter(|l| !l.is_null()).flat_map(|&l| crate::list::take_deferred(l)).collect();
    if !work.is_empty() {
        crate::device::backend().after_gpu(Box::new(move || {
            crate::list::run_work(&work);
        }));
    }
}

extern "system" fn execute_x(this: This, count: u32, lists: *const This, _token: u64, _flags: u32) {
    execute(this, count, lists);
}

extern "system" fn signal(_: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    COUNTS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Once the GPU ran what the queue was given before (at once without a GPU).
    let fence = fence as usize;
    crate::device::backend().after_gpu(Box::new(move || crate::fence::set(fence as This, value)));
    S_OK
}

/// Signal with top/bottom-of-pipe settings.
extern "system" fn signal2_x(this: This, fence: This, value: u64, _bottom: *const u8, _top: *const u8) -> HRESULT {
    signal(this, fence, value)
}

/// The GPU waits for the fence: with nothing on a GPU, nothing waits (stage 1).
extern "system" fn wait(_: This, fence: This, _value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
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
