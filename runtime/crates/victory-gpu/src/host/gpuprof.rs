//! scarlett-re: how long the card spends on each of the title's pipelines, by its own timestamps.
//!
//! Every ~20 s (first after ~30 s) a window of a few frames is armed: each draw, dispatch and indirect
//! execution of the title gets a timestamp before and after it. Some frames later one list resolves
//! them all into memory the PC reads, and they are summed per pipeline. What lies outside the title's
//! brackets is the layer's own work on the card (copies, barriers, its compute passes) or the card idle.
//! The brackets are bottom-of-pipe stamps: with the card overlapping work, a bracket is roughly how long
//! the card took to finish that call after the one before it. Brackets of different queues may
//! overlap: the union is reported apart from the plain sum.
//! `VICTORY_GPU_PROFILE=0` turns it off.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use super::Host;

/// Stamps a window holds: two per call.
const SLOTS: u32 = 1 << 17;
/// Frames a window lasts.
const WINDOW: u64 = 3;
/// Frames between the window's end and the reading (the stamps of its last frames land by then).
const SETTLE: u64 = 8;
/// Frames from one window to the next, and before the first.
const EVERY: u64 = 600;
const FIRST: u64 = 900;

struct Prof {
    heap: ID3D12QueryHeap,
    buffer: ID3D12Resource,
    back: usize,
    ticks_per_ms: f64,
    /// One list that resolves a whole window at once, after it has run (a resolve beside every stamp
    /// made the card finish each call before the next: the first version measured itself).
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fenced: AtomicU64,
}

// SAFETY: free-threaded D3D12 objects and a mapping only read after the card wrote it.
unsafe impl Send for Prof {}
// SAFETY: as above.
unsafe impl Sync for Prof {}

static PROF: OnceLock<Option<Prof>> = OnceLock::new();
static ARMED: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU32 = AtomicU32::new(0);
static TAGS: [AtomicU64; (SLOTS / 2) as usize] = [const { AtomicU64::new(0) }; (SLOTS / 2) as usize];
static NAMES: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);

/// (phase: 0 idle, 1 armed, 2 settling; frame armed; frame to read at; next window)
static STATE: Mutex<(u8, u64, u64, u64)> = Mutex::new((0, 0, 0, FIRST));

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_GPU_PROFILE").map_or(true, |v| v != "0"))
}

fn make(host: &Host) -> Option<Prof> {
    let (buffer, back) = host.shared_buffer_now(u64::from(SLOTS) * 8)?;
    // SAFETY: plain object creation and queries.
    unsafe {
        let mut heap: Option<ID3D12QueryHeap> = None;
        host.device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: SLOTS, NodeMask: 0 },
                &mut heap,
            )
            .ok()?;
        let freq = host.queue.GetTimestampFrequency().ok()?;
        let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
        let list: ID3D12GraphicsCommandList =
            host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
        list.Close().ok()?;
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        tracing::warn!(target: "scarlett_re", slots = SLOTS, freq, "scarlett-re: GPU time per pipeline is measured (VICTORY_GPU_PROFILE)");
        Some(Prof {
            heap: heap?,
            buffer,
            back: back as usize,
            ticks_per_ms: freq as f64 / 1000.0,
            allocator,
            list,
            fence,
            fenced: AtomicU64::new(0),
        })
    }
}

fn stamp(list: &ID3D12GraphicsCommandList, p: &Prof, at: u32) {
    // SAFETY: an open list; the slot is inside the heap.
    unsafe { list.EndQuery(&p.heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
}

/// Resolves the window's `n` stamps into the shared buffer on the host's queue and waits for it.
fn resolve(host: &Host, p: &Prof, n: u32) -> bool {
    if n == 0 {
        return true;
    }
    // SAFETY: the allocator's last list finished (waited below the last time); every stamp of the
    // window has run by now (the window closed some frames ago).
    unsafe {
        if p.allocator.Reset().is_err() || p.list.Reset(&p.allocator, None).is_err() {
            return false;
        }
        p.list.ResolveQueryData(&p.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, n, &p.buffer, 0);
        if p.list.Close().is_err() {
            return false;
        }
        let list: ID3D12CommandList = match windows::core::Interface::cast(&p.list) {
            Ok(l) => l,
            Err(_) => return false,
        };
        host.queue.ExecuteCommandLists(&[Some(list)]);
        let value = p.fenced.fetch_add(1, Relaxed) + 1;
        if host.queue.Signal(&p.fence, value).is_err() {
            return false;
        }
        let began = std::time::Instant::now();
        while p.fence.GetCompletedValue() < value {
            if began.elapsed().as_millis() > 2000 {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    true
}

/// Before a call of the title's: a stamp if a window is armed. `tag` is the pipeline object; `name`
/// is asked for once per pipeline.
pub(crate) fn before(list: &ID3D12GraphicsCommandList, tag: usize, name: impl FnOnce() -> Option<String>) -> Option<u32> {
    if !ARMED.load(Relaxed) {
        return None;
    }
    let p = PROF.get()?.as_ref()?;
    let at = NEXT.fetch_add(2, Relaxed);
    if at + 2 > SLOTS {
        return None;
    }
    TAGS[(at / 2) as usize].store(tag as u64, Relaxed);
    {
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let names = names.get_or_insert_with(HashMap::new);
        if !names.contains_key(&(tag as u64)) {
            names.insert(tag as u64, name().unwrap_or_else(|| format!("pipeline {tag:#x}")));
        }
    }
    stamp(list, p, at);
    Some(at)
}

/// After the call [`before`] stamped.
pub(crate) fn after(list: &ID3D12GraphicsCommandList, at: Option<u32>) {
    if let (Some(at), Some(Some(p))) = (at, PROF.get()) {
        stamp(list, p, at + 1);
    }
}

/// A bracket around a piece of the layer's own work on the card, named `what` (which begins with
/// "layer:"). Lists of the copy queue are left out (their timestamps need a heap of their own).
pub(crate) fn span<L: windows::core::Interface>(list: &L, what: &'static str) -> Option<(ID3D12GraphicsCommandList, u32)> {
    if !ARMED.load(Relaxed) {
        return None;
    }
    let l: ID3D12GraphicsCommandList = windows::core::Interface::cast(list).ok()?;
    // SAFETY: a plain query of a live list.
    if unsafe { l.GetType() } == D3D12_COMMAND_LIST_TYPE_COPY {
        return None;
    }
    let at = before(&l, what.as_ptr() as usize, || Some(what.to_string()))?;
    Some((l, at))
}

/// Closes what [`span`] opened.
pub(crate) fn end(span: Option<(ID3D12GraphicsCommandList, u32)>) {
    if let Some((l, at)) = span {
        after(&l, Some(at));
    }
}

/// Once a frame, at the present: arms, closes and reads the windows.
pub(crate) fn frame(host: &Host, frame: u64) {
    crate::readtrace::frame_tick(); // scarlett-re: frames for the CPU cost lines
    if !on() {
        return;
    }
    let Some(p) = PROF.get_or_init(|| make(host)).as_ref() else {
        return;
    };
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    let _ = frame;
    let frame = PRESENTS.fetch_add(1, Relaxed);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let (phase, armed_at, read_at, next) = *st;
    match phase {
        0 if frame >= next => {
            // SAFETY: the mapping holds SLOTS stamps; no resolve of an older window is still on its way.
            unsafe { std::ptr::write_bytes(p.back as *mut u8, 0, SLOTS as usize * 8) };
            NEXT.store(0, Relaxed);
            ARMED.store(true, Relaxed);
            *st = (1, frame, 0, next);
        }
        1 if frame >= armed_at + WINDOW => {
            ARMED.store(false, Relaxed);
            *st = (2, frame - armed_at, frame + SETTLE, next);
        }
        2 if frame >= read_at => {
            if resolve(host, p, NEXT.load(Relaxed).min(SLOTS)) {
                report(p, armed_at.max(1));
            } else {
                tracing::warn!(target: "scarlett_re", "scarlett-re GPU profile: the window's stamps could not be resolved");
            }
            *st = (0, 0, 0, frame + EVERY);
        }
        _ => {}
    }
}

fn report(p: &Prof, frames: u64) {
    let n = NEXT.load(Relaxed).min(SLOTS) as usize / 2;
    // SAFETY: the card has written these stamps (or left them zero); read only.
    let ticks = unsafe { std::slice::from_raw_parts(p.back as *const u64, n * 2) };
    let mut per: HashMap<u64, (u64, u64)> = HashMap::new();
    let layer_tags: std::collections::HashSet<u64> = NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|m| m.iter().filter(|(_, n)| n.starts_with("layer:")).map(|(k, _)| *k).collect())
        .unwrap_or_default();
    let (mut title_spans, mut layer_spans): (Vec<(u64, u64)>, Vec<(u64, u64)>) = (Vec::new(), Vec::new());
    let mut spans: Vec<(u64, u64)> = Vec::with_capacity(n);
    let mut lost = 0usize;
    for k in 0..n {
        let (b, e) = (ticks[2 * k], ticks[2 * k + 1]);
        if b == 0 || e < b {
            lost += 1;
            continue;
        }
        let tag = TAGS[k].load(Relaxed);
        let entry = per.entry(tag).or_default();
        entry.0 += e - b;
        entry.1 += 1;
        spans.push((b, e));
        if layer_tags.contains(&tag) {
            layer_spans.push((b, e));
        } else {
            title_spans.push((b, e));
        }
    }
    if spans.is_empty() {
        tracing::warn!(target: "scarlett_re", calls = n, lost, "scarlett-re GPU profile: no stamps came back");
        return;
    }
    spans.sort_unstable();
    let (first, last) = (spans[0].0, spans.iter().map(|s| s.1).max().unwrap_or(0));
    let union = union_of(&mut spans);
    let title_union = union_of(&mut title_spans);
    let layer_union = union_of(&mut layer_spans);
    let ms = |t: u64| t as f64 / p.ticks_per_ms / frames as f64;
    let sum: u64 = per.values().map(|v| v.0).sum();
    let span = last - first;
    let mut rows: Vec<(u64, (u64, u64))> = per.into_iter().collect();
    rows.sort_unstable_by(|a, b| b.1.0.cmp(&a.1.0));
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let mut top = String::new();
    for (i, (tag, (t, c))) in rows.iter().enumerate() {
        if i >= 25 && !layer_tags.contains(tag) {
            continue;
        }
        let name = names.as_ref().and_then(|m| m.get(tag)).map_or("?", |s| s.as_str());
        top.push_str(&format!(
            "\n    {:7.2} ms/frame {:5.1}%  x{:<5} {}",
            ms(*t),
            100.0 * *t as f64 / sum.max(1) as f64,
            *c as f64 / frames as f64,
            name
        ));
    }
    tracing::warn!(
        target: "scarlett_re",
        "scarlett-re GPU profile over {frames} frames: window {:.2} ms/frame; title calls {:.2} ms/frame (union) in {:.0} calls/frame; layer passes and copies bracketed {:.2} ms/frame (union) in {:.0}/frame; all brackets {:.2} ms/frame (union, {:.2} summed); outside every bracket (unbracketed layer work: barriers, copy queue; idle) {:.2} ms/frame; {} kinds, {lost} stamp pairs lost; by pipeline or kind:{top}",
        ms(span),
        ms(title_union),
        title_spans.len() as f64 / frames as f64,
        ms(layer_union),
        layer_spans.len() as f64 / frames as f64,
        ms(union),
        ms(sum),
        ms(span.saturating_sub(union)),
        rows.len()
    );
}

/// The length covered by `spans` (sorted here), overlaps counted once.
fn union_of(spans: &mut [(u64, u64)]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    spans.sort_unstable();
    let mut union = 0u64;
    let (mut cs, mut ce) = spans[0];
    for &(b, e) in &spans[1..] {
        if b > ce {
            union += ce - cs;
            (cs, ce) = (b, e);
        } else {
            ce = ce.max(e);
        }
    }
    union + (ce - cs)
}
