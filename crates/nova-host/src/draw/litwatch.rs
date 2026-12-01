//! NOVA_LITWATCH=1 (local diagnostic): what touches the lit scene target (the texture NOVA_SNAP copies, snap.rs) on
//! the NOVA_SNAP_EVERY-th frame and the frame after it: draws into it as a render target, passes that write it
//! through unordered access, clears, copies into it, and every state it is put in. The events of a host list are
//! logged when the list is submitted, with the title's ExecuteCommandLists call (nova-d3d12x queue.rs `submitting`)
//! and a running submission number: what wipes the lit image between the lit passes and f0c91b4d
//! (Nova-HANDOFF.md item 15). Consecutive identical events are counted, not repeated.

use super::*;
use std::sync::Mutex;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NOVA_LITWATCH").is_ok_and(|v| v == "1"))
}

/// The lit target (raw pointer), set by snap.rs.
static WATCHED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Events recorded per host list: (frame, list, events (text, times)).
static PENDING: Mutex<Vec<(u64, usize, Vec<(String, u32)>)>> = Mutex::new(Vec::new());
/// Lists with events submitted, counted.
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Events logged in the current window, and the window's first frame.
static LOGGED: Mutex<(u64, u32)> = Mutex::new((0, 0));
/// Pipeline names (title pipeline pointer: "stage fnv victory blake3").
static NAMES: Mutex<Option<std::collections::HashMap<usize, String>>> = Mutex::new(None);

fn window() -> bool {
    let f = nova_d3d12x::frame::frames();
    let every = std::env::var("NOVA_SNAP_EVERY").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&n| n > 0).unwrap_or(30);
    f % every == 0 || f % every == 1
}

/// From snap.rs: `t` is the lit target.
pub(super) fn watch(t: &ID3D12Resource) {
    if on() {
        WATCHED.store(t.as_raw() as usize, std::sync::atomic::Ordering::Relaxed);
    }
}

fn is_watched(t: &ID3D12Resource) -> bool {
    let w = WATCHED.load(std::sync::atomic::Ordering::Relaxed);
    w != 0 && t.as_raw() as usize == w
}

/// An event on host list `list` if `t` is the lit target (and this is a watched frame).
pub(crate) fn touch(list: &ID3D12GraphicsCommandList, t: &ID3D12Resource, what: impl FnOnce() -> String) {
    if !on() || !is_watched(t) || !window() {
        return;
    }
    event(list.as_raw() as usize, what());
}

fn event(key: usize, what: String) {
    let frame = nova_d3d12x::frame::frames();
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let i = match p.iter().position(|(_, k, _)| *k == key) {
        Some(i) => i,
        None => {
            p.push((frame, key, Vec::new()));
            p.len() - 1
        }
    };
    let ev = &mut p[i].2;
    if let Some((w, n)) = ev.last_mut()
        && *w == what
    {
        *n += 1;
    } else if ev.len() < 200 {
        ev.push((what, 1));
    }
}

pub(super) fn name_of(pipeline: usize) -> String {
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    names
        .get_or_insert_with(Default::default)
        .entry(pipeline)
        .or_insert_with(|| match crate::pso::ready(pipeline as This) {
            Some(hp) => hp
                .stages
                .iter()
                .map(|s| format!("{} {:016x} victory {}", s.shader.stage, s.shader.hash, dump::victory_name(&s.shader.bytes)))
                .collect::<Vec<_>>()
                .join(", "),
            None => format!("pipeline {pipeline:x} (no host pipeline)"),
        })
        .clone()
}

/// After a draw or dispatch command in `l`: an event if it renders into the lit target.
pub(super) fn after_draw(l: &NovaList, c: &Command<'_>) {
    if !on() || !window() || !l.draw.colour.iter().any(is_watched) {
        return;
    }
    let kind = match c {
        Command::Draw { .. } => "draw",
        Command::DrawIndexed { .. } => "indexed draw",
        Command::DispatchMesh { .. } => "mesh draw",
        Command::Indirect { .. } => "indirect",
        _ => return,
    };
    let slot = l.draw.colour.iter().position(is_watched).unwrap_or(0);
    event(l.list.as_raw() as usize, format!("{kind} into it (target {slot}) [{}]", name_of(l.draw.pipeline)));
}

/// From present.rs `execute`: list `key` is submitted now; its events are logged.
pub(crate) fn submitted(key: usize) {
    if !on() {
        return;
    }
    let taken = {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        let frame = nova_d3d12x::frame::frames();
        p.retain(|(f, ..)| f + 8 > frame);
        p.iter().position(|(_, k, _)| *k == key).map(|i| p.swap_remove(i))
    };
    let Some((frame, _, events)) = taken else {
        return;
    };
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let call = nova_d3d12x::queue::submitting().map_or(String::from("?"), |(c, p)| format!("{c}.{p}"));
    let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if logged.0 + 2 <= frame {
        *logged = (frame, 0);
    }
    for (what, n) in events {
        if logged.1 >= 600 {
            return;
        }
        logged.1 += 1;
        tracing::info!(target: "nova", frame, title_call = %call, submission = seq, list = format_args!("{:x}", key & 0xffffff), times = n, "nova litwatch: {what}");
    }
}
