//! Colour twins of depth textures the title also writes as unordered access (VIctory's victory-gpu resource.rs
//! `Twin`). The console allows both on one texture; D3D12 refuses ALLOW_DEPTH_STENCIL with ALLOW_UNORDERED_ACCESS
//! (error 599), so the host texture is depth only and its unordered access views were null: the title's compute
//! passes that write depth (the 1920x1080 depth buffer, the 16-bit shadow maps) wrote nothing. Here those views name a
//! colour texture of the same size and typeless format instead, and one is copied into the other when a side is used
//! after the other was written (whole textures, in the recording list).
//! shortcut: single-plane depth only (R16 and R32 typeless): a depth-stencil format's planes have no colour copy
//! (VIctory copies them through a buffer and a pass), and those views stay null. Which side is newer is kept in
//! recording order, not submission order. Unordered access is taken as a write.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::present::NovaList;

/// Which side holds the newest contents.
const SAME: u8 = 0;
const DEPTH_NEWER: u8 = 1;
const TWIN_NEWER: u8 = 2;

struct Twin {
    depth: ID3D12Resource,
    colour: ID3D12Resource,
    newer: AtomicU8,
}

#[derive(Default)]
struct Twins {
    /// By the depth texture's pointer.
    by_depth: HashMap<usize, Arc<Twin>>,
    /// By the twin's pointer.
    by_colour: HashMap<usize, Arc<Twin>>,
}

static TWINS: Mutex<Option<Twins>> = Mutex::new(None);
/// Any twin made: lookups are skipped until then.
static ANY: AtomicBool = AtomicBool::new(false);

/// [twins made, copies depth -> twin, copies twin -> depth, views left null (not single-plane depth)].
pub static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn with<R>(f: impl FnOnce(&mut Twins) -> R) -> R {
    f(TWINS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default))
}

/// The colour twin of host depth texture `depth`, made at the first unordered access view of it. `None` for a
/// depth-stencil or multisampled texture.
pub fn colour_for(device: &ID3D12Device, depth: &ID3D12Resource) -> Option<ID3D12Resource> {
    let key = depth.as_raw() as usize;
    if let Some(t) = with(|all| all.by_depth.get(&key).map(|t| t.colour.clone())) {
        return Some(t);
    }
    // SAFETY: a live resource.
    let d = unsafe { depth.GetDesc() };
    if !matches!(d.Format, DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R32_TYPELESS) || d.SampleDesc.Count > 1 {
        COUNTS[3].fetch_add(1, Relaxed);
        return None;
    }
    let desc = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, Alignment: 0, ..d };
    let mut colour: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    let made = unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut colour,
        )
    };
    let colour = match (made, colour) {
        (Ok(()), Some(c)) => c,
        (r, _) => {
            tracing::warn!(target: "nova", width = d.Width, height = d.Height, format = d.Format.0, result = ?r.err(), "nova twins: no colour twin for a depth texture");
            COUNTS[3].fetch_add(1, Relaxed);
            return None;
        }
    };
    let n = COUNTS[0].fetch_add(1, Relaxed);
    if n < 8 {
        tracing::warn!(target: "nova", n, width = d.Width, height = d.Height, layers = d.DepthOrArraySize, mips = d.MipLevels, format = d.Format.0, "nova twins: colour twin made for a depth texture with unordered access");
    }
    // The depth side may already hold contents: the first unordered access copies them over.
    let twin = Arc::new(Twin { depth: depth.clone(), colour: colour.clone(), newer: AtomicU8::new(DEPTH_NEWER) });
    with(|all| {
        let t = all.by_depth.entry(key).or_insert_with(|| twin.clone()).clone();
        all.by_colour.insert(t.colour.as_raw() as usize, t.clone());
        ANY.store(true, Relaxed);
        Some(t.colour.clone())
    })
}

/// The title let host depth texture `depth` go: its twin goes too.
pub fn forget(depth: &ID3D12Resource) {
    if !ANY.load(Relaxed) {
        return;
    }
    with(|all| {
        if let Some(t) = all.by_depth.remove(&(depth.as_raw() as usize)) {
            all.by_colour.remove(&(t.colour.as_raw() as usize));
            crate::states::forget(&t.colour);
        }
    });
}

/// What a use does to the depth side.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DepthUse {
    /// Sampled, or a read-only depth target.
    Read,
    /// A depth target that writes.
    Write,
    /// Cleared whole: what the twin holds no longer matters.
    Overwrite,
}

/// `depth` is about to be used in list `l`: if its twin was written since, the twin is copied into it first.
pub fn use_depth(l: &mut NovaList, depth: &ID3D12Resource, how: DepthUse) {
    if !ANY.load(Relaxed) {
        return;
    }
    let Some(t) = with(|all| all.by_depth.get(&(depth.as_raw() as usize)).cloned()) else {
        return;
    };
    if how != DepthUse::Overwrite && t.newer.load(Relaxed) == TWIN_NEWER {
        copy(l, &t.depth, &t.colour);
        COUNTS[2].fetch_add(1, Relaxed);
        t.newer.store(SAME, Relaxed);
    }
    if how != DepthUse::Read {
        t.newer.store(DEPTH_NEWER, Relaxed);
    }
}

/// `colour` is about to be used as unordered access in list `l`: if it is a twin whose depth texture was written
/// since, the depth texture is copied into it first. It is then the newer side.
pub fn use_colour(l: &mut NovaList, colour: &ID3D12Resource) {
    if !ANY.load(Relaxed) {
        return;
    }
    let Some(t) = with(|all| all.by_colour.get(&(colour.as_raw() as usize)).cloned()) else {
        return;
    };
    if t.newer.load(Relaxed) == DEPTH_NEWER {
        copy(l, &t.colour, &t.depth);
        COUNTS[1].fetch_add(1, Relaxed);
    }
    t.newer.store(TWIN_NEWER, Relaxed);
}

/// Whether `t` is a twin.
pub fn is_twin(t: &ID3D12Resource) -> bool {
    ANY.load(Relaxed) && with(|all| all.by_colour.contains_key(&(t.as_raw() as usize)))
}

/// The twin of host depth texture `depth`, if one was made.
pub fn twin_of(depth: &ID3D12Resource) -> Option<ID3D12Resource> {
    if !ANY.load(Relaxed) {
        return None;
    }
    with(|all| all.by_depth.get(&(depth.as_raw() as usize)).map(|t| t.colour.clone()))
}

fn copy(l: &mut NovaList, dst: &ID3D12Resource, src: &ID3D12Resource) {
    l.states.want(&l.list, src, D3D12_RESOURCE_STATE_COPY_SOURCE);
    l.states.want(&l.list, dst, D3D12_RESOURCE_STATE_COPY_DEST);
    // SAFETY: an open list; same size and typeless format, the states set above.
    unsafe { l.list.CopyResource(dst, src) };
    l.work = true;
    // A depth texture still bound as the target goes back to where the draws want it.
    if l.draw.depth.as_ref().is_some_and(|d| d.as_raw() == dst.as_raw() || d.as_raw() == src.as_raw()) {
        let d = l.draw.depth.clone();
        if let Some(d) = d {
            let state = l.draw.depth_state;
            l.states.want(&l.list, &d, state);
        }
    }
}
