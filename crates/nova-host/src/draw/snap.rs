//! NOVA_SNAP=name,name (local diagnostic): a copy of the lit scene target (a 1280-wide or larger
//! R16G16B16A16_FLOAT texture the pass writes) right after each draw or dispatch of these pipelines, every
//! NOVA_SNAP_EVERY-th frame (default 30). Names match Nova's (FNV) or Nova's (BLAKE3) hash of any stage. Each copy
//! is reported like a probe (present.rs `probe_report`: pixel counts and the map of where its RGB is zero), named
//! "snap <n> after <pass>", n counting the frame's copies in recording order: which pass leaves the holes.
//!
//! The copy is recorded in the title's list (the texture goes to COPY_SOURCE and back to the state it was in), and
//! read two frames later, when the list has run.

use super::*;
use std::cell::RefCell;
use std::sync::Mutex;

fn wanted() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("NOVA_SNAP")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

fn every() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| std::env::var("NOVA_SNAP_EVERY").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(30))
}

fn is_lit(t: &ID3D12Resource) -> bool {
    // SAFETY: a live texture.
    let d = unsafe { t.GetDesc() };
    d.Format.0 == 10 && d.Width >= 1280 && d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.SampleDesc.Count == 1
}

thread_local! {
    /// A lit target the pipeline being bound writes through unordered access (note_writer, before `bound`).
    static WRITTEN: RefCell<Option<ID3D12Resource>> = const { RefCell::new(None) };
}

/// Pipelines seen: whether each is snapped, and its short name.
static SEEN: Mutex<Option<std::collections::HashMap<usize, Option<String>>>> = Mutex::new(None);
/// Per list being recorded: the pass whose draw is next and the texture to copy after it.
static NEXT: Mutex<Vec<(usize, String, ID3D12Resource)>> = Mutex::new(Vec::new());
/// Copies recorded: (frame, list, its place in the GPU's order once the list is submitted, the probe).
static PENDING: Mutex<Vec<(u64, usize, Option<u64>, crate::present::Probe)>> = Mutex::new(Vec::new());
/// Submissions of lists with copies, counted: the GPU runs them in this order (one queue).
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The frame of the last copy and the count in it.
static COUNT: Mutex<(u64, u32)> = Mutex::new((0, 0));

/// From note_writer: `tex` is written by the pipeline being bound.
pub(super) fn note_written(tex: &ID3D12Resource) {
    if wanted().is_empty() || !is_lit(tex) {
        return;
    }
    WRITTEN.with(|w| *w.borrow_mut() = Some(tex.clone()));
}

/// After `set_common` bound `hp`: whether the coming draw or dispatch is snapped, and what.
pub(super) fn bound(l: &NovaList, hp: &crate::pso::HostPipeline) {
    let list = wanted();
    if list.is_empty() {
        return;
    }
    let uav = WRITTEN.with(|w| w.borrow_mut().take());
    if nova_d3d12x::frame::frames() % every() != 0 {
        return;
    }
    let name = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        seen.get_or_insert_with(Default::default)
            .entry(l.draw.pipeline)
            .or_insert_with(|| {
                let names: Vec<String> = hp
                    .stages
                    .iter()
                    .map(|s| format!("{} {:016x} Nova {}", s.shader.stage, s.shader.hash, dump::NVRT_name(&s.shader.bytes)))
                    .collect();
                let all = names.join(", ").to_lowercase();
                list.iter().any(|w| all.contains(w.as_str())).then(|| names.last().cloned().unwrap_or_default())
            })
            .clone()
    };
    let Some(name) = name else {
        return;
    };
    let target = l.draw.colour.iter().find(|t| is_lit(t)).cloned().or(uav);
    let Some(target) = target else {
        return;
    };
    let key = l.list.as_raw() as usize;
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    next.retain(|(k, ..)| *k != key);
    next.push((key, name, target));
}

/// After a draw or dispatch command: the copy, if `bound` asked for one on this list.
pub(super) fn after(l: &mut NovaList) {
    if wanted().is_empty() {
        return;
    }
    let key = l.list.as_raw() as usize;
    let taken = {
        let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
        next.iter().position(|(k, ..)| *k == key).map(|i| next.swap_remove(i))
    };
    let Some((_, name, t)) = taken else {
        return;
    };
    let Some(g) = crate::present::gpu() else {
        return;
    };
    let frame = nova_d3d12x::frame::frames();
    let n = {
        let mut c = COUNT.lock().unwrap_or_else(|e| e.into_inner());
        if c.0 != frame {
            *c = (frame, 0);
        }
        c.1 += 1;
        c.1
    };
    super::litwatch::watch(&t);
    super::litwatch::touch(&l.list, &t, || format!("snap {n} copy (after {name})"));
    let before = l.states.current(&t);
    l.states.want(&l.list, &t, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: a live texture.
    let d = unsafe { t.GetDesc() };
    let what = format!("snap {n} after {name} tex {:x} {}x{} list {:x}", t.as_raw() as usize & 0xffffff, d.Width, d.Height, key & 0xffffff);
    let probe = crate::present::probe(g, &l.list, what, &t);
    if let Some(s) = before {
        l.states.want(&l.list, &t, s);
    }
    l.held.push(t);
    l.work = true;
    if let Some(p) = probe {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((frame, key, None, p));
    }
}

/// From present.rs `execute`: list `key` is submitted now; its copies are numbered in submission order (the GPU's).
pub(super) fn submitted(key: usize) {
    if wanted().is_empty() {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let mut seq = None;
    // The title's ExecuteCommandLists call it came in (counted) and its place there.
    let call = nova_d3d12x::queue::submitting().map_or(String::new(), |(c, p)| format!(" title_call {c}.{p}"));
    for (_, k, s, p) in pending.iter_mut() {
        if *k == key && s.is_none() {
            let n = *seq.get_or_insert_with(|| SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            *s = Some(n);
            p.name = format!("{} gpu_order {n}{call}", p.name);
        }
    }
}

/// At present: the submitted copies are read once the GPU ran what was submitted by now (a copy whose list was not
/// submitted within 8 frames is dropped).
pub(super) fn flush() {
    let frame = nova_d3d12x::frame::frames();
    let ready: Vec<(u64, crate::present::Probe)> = {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if pending.is_empty() {
            return;
        }
        pending.retain(|(f, _, s, _)| s.is_some() || f + 8 > frame);
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut *pending).into_iter().partition(|(_, _, s, _)| s.is_some());
        *pending = wait;
        let mut ready: Vec<_> = ready.into_iter().map(|(f, _, s, p)| (f, s.unwrap_or(0), p)).collect();
        ready.sort_by_key(|(_, s, _)| *s);
        ready.into_iter().map(|(f, _, p)| (f, p)).collect()
    };
    if ready.is_empty() {
        return;
    }
    crate::present::after_gpu(Box::new(move || {
        for (f, p) in ready {
            crate::present::probe_report(p, f);
        }
    }));
}
