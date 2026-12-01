//! NOVA_GPU_TIMES=1: GPU time per pipeline, for finding what makes the GPU slow (Nsight's GPU Trace crashes the title).
//!
//! A timestamp before each draw, dispatch and buffer copy (draw.rs `mark`) and one when the list closes; an
//! operation's time is the gap to the next timestamp in its list. Work that overlaps is counted where it ends, and
//! work between those timestamps with no mark of its own (barriers, the indirect clamp pass) goes to the operation
//! before it. Lists of ours (preludes, detiles) are not timed: `timed_ms` against the 5 s shows what was left out.
//! Every 5 s the status thread logs the pipelines that took the most.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use nova_d3d12x::object::This;
use windows::Win32::Graphics::Direct3D12::*;

use crate::present::gpu;

/// Timestamps in the ring; a list takes them a block at a time (CAP a multiple of BLOCK: a block never wraps).
const CAP: u64 = 1 << 20;
const BLOCK: u64 = 1024;
/// Keys that are not pipelines: the list's last timestamp, and buffer copies.
pub const KEY_END: usize = 0;
pub const KEY_COPY: usize = 1;

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NOVA_GPU_TIMES").is_ok_and(|v| v == "1"))
}

struct Heap {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    map: *const u64,
    /// Timestamp ticks a millisecond.
    per_ms: f64,
}
// SAFETY: D3D12 objects are free-threaded; `map` points to a persistently mapped readback buffer.
unsafe impl Send for Heap {}
unsafe impl Sync for Heap {}

fn heap() -> Option<&'static Heap> {
    static H: OnceLock<Option<Heap>> = OnceLock::new();
    H.get_or_init(|| {
        let g = gpu()?;
        // SAFETY: plain creation of a query heap and a readback buffer, mapped for good.
        unsafe {
            let per_ms = g.queue.GetTimestampFrequency().ok()? as f64 / 1000.0;
            let mut heap: Option<ID3D12QueryHeap> = None;
            g.device
                .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: CAP as u32, NodeMask: 0 }, &mut heap)
                .ok()?;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: CAP * 8,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut rb: Option<ID3D12Resource> = None;
            let _va = crate::mem::driver_allocates();
            g.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut rb,
                )
                .ok()?;
            let readback = rb?;
            let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).ok()?;
            if ptr.is_null() {
                return None;
            }
            tracing::warn!(target: "nova", timestamps = CAP, per_ms, "nova gpu times: on (NOVA_GPU_TIMES)");
            Some(Heap { heap: heap?, readback, map: ptr.cast(), per_ms })
        }
    })
    .as_ref()
}

/// The next block's first timestamp, counted from the start (not wrapped).
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A list's timestamps since its reset.
#[derive(Default)]
pub struct ListTimes {
    /// The block in use: its first timestamp and how many are taken.
    block: Option<(u64, u64)>,
    /// Blocks done with, resolved when the list closes.
    blocks: Vec<(u64, u64)>,
    /// In order: the timestamp, and the key of the operation it begins (KEY_END: the list's last).
    stamps: Vec<(u64, usize)>,
}

impl ListTimes {
    pub fn clear(&mut self) {
        self.block = None;
        self.blocks.clear();
        self.stamps.clear();
    }

    fn take(&mut self) -> u64 {
        match self.block {
            Some((s, n)) if n < BLOCK => {
                self.block = Some((s, n + 1));
                s + n
            }
            _ => {
                if let Some(b) = self.block.take() {
                    self.blocks.push(b);
                }
                let s = NEXT.fetch_add(BLOCK, Relaxed);
                self.block = Some((s, 1));
                s
            }
        }
    }
}

/// A timestamp on the list, beginning the operation `key` names (a pipeline object, or KEY_COPY).
pub fn stamp(list: &ID3D12GraphicsCommandList, t: &mut ListTimes, key: usize) {
    if !on() {
        return;
    }
    let Some(h) = heap() else {
        return;
    };
    let s = t.take();
    // SAFETY: an open list; a slot of our heap.
    unsafe { list.EndQuery(&h.heap, D3D12_QUERY_TYPE_TIMESTAMP, (s % CAP) as u32) };
    t.stamps.push((s, key));
}

/// Before the list closes: its last timestamp, and its blocks resolved into the readback buffer.
pub fn closing(list: &ID3D12GraphicsCommandList, t: &mut ListTimes) {
    if !on() || t.stamps.is_empty() || t.stamps.last().is_some_and(|s| s.1 == KEY_END) {
        return;
    }
    stamp(list, t, KEY_END);
    let Some(h) = heap() else {
        return;
    };
    if let Some(b) = t.block.take() {
        t.blocks.push(b);
    }
    for &(s, n) in &t.blocks {
        // SAFETY: an open list; slots of our heap written above, into our readback buffer (always COPY_DEST).
        unsafe { list.ResolveQueryData(&h.heap, D3D12_QUERY_TYPE_TIMESTAMP, (s % CAP) as u32, n as u32, &h.readback, (s % CAP) * 8) };
    }
}

/// Lists submitted and not read yet: the fence value their completion reaches, and their timestamps.
static PENDING: Mutex<VecDeque<(u64, Vec<(u64, usize)>)>> = Mutex::new(VecDeque::new());

#[derive(Default, Clone, Copy)]
struct Stat {
    ticks: u64,
    count: u64,
    max: u64,
}

/// Since the last report: per key, and lists read, lists dropped (their timestamps overwritten before they were read).
static STATS: Mutex<Option<HashMap<usize, Stat>>> = Mutex::new(None);
static LISTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A list submitted: its timestamps are read once the GPU passed `fence`.
pub fn submitted(fence: u64, t: &ListTimes) {
    if !on() || t.stamps.len() < 2 {
        return;
    }
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    p.push_back((fence, t.stamps.clone()));
    while p.len() > 65536 {
        p.pop_front();
        LISTS[1].fetch_add(1, Relaxed);
    }
}

/// Reads the timestamps of the lists the GPU is done with.
pub fn drain() {
    if !on() {
        return;
    }
    let (Some(g), Some(h)) = (gpu(), heap()) else {
        return;
    };
    let done = g.done();
    let mut ready = Vec::new();
    {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        while p.front().is_some_and(|f| f.0 <= done) {
            ready.extend(p.pop_front().map(|f| f.1));
        }
    }
    if ready.is_empty() {
        return;
    }
    let now = NEXT.load(Relaxed);
    let mut local: HashMap<usize, Stat> = HashMap::new();
    for stamps in ready {
        // (The ring went round since: these slots hold another list's timestamps.)
        if now.saturating_sub(stamps[0].0) > CAP - BLOCK {
            LISTS[1].fetch_add(1, Relaxed);
            continue;
        }
        // SAFETY: slots inside our mapped readback buffer, resolved by a submission the GPU finished.
        let at = |s: u64| unsafe { h.map.add((s % CAP) as usize).read_volatile() };
        let mut prev = at(stamps[0].0);
        for w in 0..stamps.len() - 1 {
            let next = at(stamps[w + 1].0);
            let d = next.saturating_sub(prev);
            prev = next;
            let e = local.entry(stamps[w].1).or_default();
            e.ticks += d;
            e.count += 1;
            e.max = e.max.max(d);
        }
        LISTS[0].fetch_add(1, Relaxed);
    }
    let mut s = STATS.lock().unwrap_or_else(|e| e.into_inner());
    let s = s.get_or_insert_with(HashMap::new);
    for (k, v) in local {
        let e = s.entry(k).or_default();
        e.ticks += v.ticks;
        e.count += v.count;
        e.max = e.max.max(v.max);
    }
}

fn name_of(key: usize) -> String {
    match key {
        KEY_COPY => "buffer copies".to_string(),
        KEY_END => "?".to_string(),
        k => nova_d3d12x::pipeline::pipeline(k as This).map_or_else(|| format!("pipeline {k:#x} (gone)"), |p| format!("{:?}", p.shaders)),
    }
}

/// From the status thread: the pipelines that took the most GPU time since the last report.
pub fn report() {
    if !on() {
        return;
    }
    drain();
    let Some(h) = heap() else {
        return;
    };
    let stats = STATS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let (read, dropped) = (LISTS[0].swap(0, Relaxed), LISTS[1].swap(0, Relaxed));
    let total: u64 = stats.values().map(|s| s.ticks).sum();
    let ops: u64 = stats.values().map(|s| s.count).sum();
    tracing::warn!(target: "nova", timed_ms = format!("{:.1}", total as f64 / h.per_ms), ops, lists_read = read, lists_dropped = dropped, pipelines = stats.len(), "nova gpu times: since the last report");
    let mut v: Vec<(usize, Stat)> = stats.into_iter().collect();
    v.sort_by(|a, b| b.1.ticks.cmp(&a.1.ticks));
    for (rank, (key, s)) in v.iter().take(12).enumerate() {
        tracing::warn!(
            target: "nova",
            rank = rank + 1,
            ms = format!("{:.1}", s.ticks as f64 / h.per_ms),
            share = format!("{:.0}%", 100.0 * s.ticks as f64 / total.max(1) as f64),
            count = s.count,
            max_ms = format!("{:.2}", s.max as f64 / h.per_ms),
            pipeline = %name_of(*key),
            "nova gpu times: top"
        );
    }
}
