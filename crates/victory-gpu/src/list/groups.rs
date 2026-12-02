//! From ReVIctory (github.com/ReTerryDavis/ReVIctory 925ac0a, crates/victory-gpu/src/list/groups.rs,
//! GPL-3.0-or-later as this crate), without its carrying of the groups through written-down lists
//! (`blobs`, `rebuild`): here a written-down list carries the plan (`crate::list::thin`).
//!
//! The title's enhanced barrier groups, read and turned into host barriers
//! (`VICTORY_PRECISE_BARRIERS=1`; off by default; A/B-able with
//! `VICTORY_AB=<s>,VICTORY_PRECISE_BARRIERS`).
//!
//! The title's format (slot 146 of a newer list, `(group count, groups)`)
//! is the PC's `ID3D12GraphicsCommandList7::Barrier`, value for value:
//! 16-byte groups `(type, count, barriers)` with types 0 global, 1 texture,
//! 2 buffer; 16-byte global barriers `(sync before, sync after, access
//! before, access after)`; 64-byte texture barriers (those four, layouts
//! before and after, the resource, six words of subresources, flags); 40-byte
//! buffer barriers (the four, the resource, offset, size). Its code turns
//! its own resource states into the PC's sync, access and layout values
//! (title+0x4e3a780, +0x4e3a820, +0x4dbffb0); buffer barriers are built at
//! title+0x95e0 (whole buffers: offset 0, size `u64::MAX`), texture barriers
//! at title+0x99f0, global ones at title+0x36550 (merged into the last one
//! when two follow each other).
//!
//! Before, every group was one unordered access barrier on every resource:
//! a full drain of the card, some 750 a frame. Here a call's groups become:
//!
//! - nothing, when no barrier in them orders anything the host does not
//!   order already: reads before reads, and texture hazards the host's own
//!   state changes cover (every host use of a title texture moves its host
//!   copy to the state that use needs, `crate::list::ensure_state`);
//! - with enhanced barriers on the host: one global barrier with the
//!   title's sync and access scopes, joined and widened for the work the
//!   host does in the title's stead ([`widen`], [`widen_access`]), then
//!   made one the runtime takes ([`valid`]: a sync bit no access bit goes
//!   with, or common access before with anything but common access after,
//!   fails the list's close);
//! - without: unordered access barriers on the host copies of the textures
//!   named, when that is all they need;
//! - else, or when anything is not understood, the full drain as before
//!   ([`Why`] says why; counted per frame on the barrier line).
//!
//! Texture layouts are not turned into enhanced texture barriers: the host
//! keeps its textures' states with legacy transitions, and a global barrier
//! changes no layout.

use crate::object::This;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether the title's groups become precise host barriers.
pub(crate) fn on() -> bool {
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some(on) = crate::ab::pick("VICTORY_PRECISE_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRECISE_BARRIERS").is_some_and(|v| v == "1"))
}

/// Whether a texture written as a render target or resolve destination
/// before a barrier group goes into the group's global barrier (its target
/// access and sync before) instead of a full drain
/// (`VICTORY_TARGET_BARRIERS=1`, with enhanced barriers on the host; off by
/// default; A/B-able). Every group drained in run 2026-11-27 10:38 was one
/// of those (231 a frame, 105 full drains). The drain is a null unordered
/// access barrier: by the specification it orders shader writes, not a
/// target's; the global barrier asks for the target writes to be done and
/// made visible, and only the stages after it that read to wait. Depth
/// writes before stay a drain: the runtime refuses them in a global barrier
/// (measured).
pub(crate) fn targets() -> bool {
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some(on) = crate::ab::pick("VICTORY_TARGET_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TARGET_BARRIERS").is_some_and(|v| v == "1"))
}

pub(crate) const GLOBAL: u32 = 0;
pub(crate) const TEXTURE: u32 = 1;
pub(crate) const BUFFER: u32 = 2;

/// `D3D12_BARRIER_SYNC` values.
pub(crate) mod sync {
    pub(crate) const NONE: u32 = 0;
    pub(crate) const ALL: u32 = 0x1;
    pub(crate) const DRAW: u32 = 0x2;
    pub(crate) const INDEX_INPUT: u32 = 0x4;
    pub(crate) const VERTEX_SHADING: u32 = 0x8;
    pub(crate) const PIXEL_SHADING: u32 = 0x10;
    pub(crate) const DEPTH_STENCIL: u32 = 0x20;
    pub(crate) const RENDER_TARGET: u32 = 0x40;
    pub(crate) const COMPUTE_SHADING: u32 = 0x80;
    pub(crate) const COPY: u32 = 0x200;
    pub(crate) const RESOLVE: u32 = 0x400;
    pub(crate) const EXECUTE_INDIRECT: u32 = 0x800;
    pub(crate) const ALL_SHADING: u32 = 0x1000;
    pub(crate) const NON_PIXEL_SHADING: u32 = 0x2000;
    pub(crate) const CLEAR_UNORDERED_ACCESS_VIEW: u32 = 0x8000;
    pub(crate) const SPLIT: u32 = 0x8000_0000;
    /// What [`super::widen`] knows; anything else becomes [`ALL`].
    pub(crate) const KNOWN: u32 = DRAW
        | INDEX_INPUT
        | VERTEX_SHADING
        | PIXEL_SHADING
        | DEPTH_STENCIL
        | RENDER_TARGET
        | COMPUTE_SHADING
        | COPY
        | RESOLVE
        | EXECUTE_INDIRECT
        | ALL_SHADING
        | NON_PIXEL_SHADING
        | CLEAR_UNORDERED_ACCESS_VIEW;
}

/// `D3D12_BARRIER_ACCESS` values.
pub(crate) mod access {
    pub(crate) const COMMON: u32 = 0;
    pub(crate) const VERTEX_BUFFER: u32 = 0x1;
    pub(crate) const CONSTANT_BUFFER: u32 = 0x2;
    pub(crate) const INDEX_BUFFER: u32 = 0x4;
    pub(crate) const RENDER_TARGET: u32 = 0x8;
    pub(crate) const UNORDERED_ACCESS: u32 = 0x10;
    pub(crate) const DEPTH_STENCIL_WRITE: u32 = 0x20;
    pub(crate) const DEPTH_STENCIL_READ: u32 = 0x40;
    pub(crate) const SHADER_RESOURCE: u32 = 0x80;
    pub(crate) const STREAM_OUTPUT: u32 = 0x100;
    pub(crate) const INDIRECT_ARGUMENT: u32 = 0x200;
    pub(crate) const COPY_DEST: u32 = 0x400;
    pub(crate) const COPY_SOURCE: u32 = 0x800;
    pub(crate) const RESOLVE_DEST: u32 = 0x1000;
    pub(crate) const RESOLVE_SOURCE: u32 = 0x2000;
    pub(crate) const SHADING_RATE_SOURCE: u32 = 0x10000;
    pub(crate) const NO_ACCESS: u32 = 0x8000_0000;
    /// Accesses a buffer may have: what a global barrier is given.
    pub(crate) const BUFFER: u32 = VERTEX_BUFFER
        | CONSTANT_BUFFER
        | INDEX_BUFFER
        | UNORDERED_ACCESS
        | SHADER_RESOURCE
        | STREAM_OUTPUT
        | INDIRECT_ARGUMENT
        | COPY_DEST
        | COPY_SOURCE;
    /// Accesses only textures have, whose hazards the host's state changes
    /// cover.
    pub(crate) const TEXTURE_ONLY: u32 =
        RENDER_TARGET | DEPTH_STENCIL_WRITE | DEPTH_STENCIL_READ | RESOLVE_DEST | RESOLVE_SOURCE | SHADING_RATE_SOURCE;
    /// Fixed-function writes to targets.
    pub(crate) const TARGET_WRITES: u32 = RENDER_TARGET | DEPTH_STENCIL_WRITE | RESOLVE_DEST;
    /// Writes among [`BUFFER`].
    pub(crate) const WRITES: u32 = UNORDERED_ACCESS | STREAM_OUTPUT | COPY_DEST;
    pub(crate) const KNOWN: u32 = BUFFER | TEXTURE_ONLY | NO_ACCESS;
}

/// A group as the title passes it (`D3D12_BARRIER_GROUP`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Group {
    pub(crate) kind: u32,
    pub(crate) count: u32,
    pub(crate) barriers: *const u8,
}

/// The four scopes every barrier starts with (all of `D3D12_GLOBAL_BARRIER`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scopes {
    pub(crate) sync_before: u32,
    pub(crate) sync_after: u32,
    pub(crate) access_before: u32,
    pub(crate) access_after: u32,
}

/// `D3D12_TEXTURE_BARRIER`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextureBarrier {
    pub(crate) scopes: Scopes,
    pub(crate) layout_before: u32,
    pub(crate) layout_after: u32,
    pub(crate) resource: This,
    /// First level, levels, first slice, slices, first plane, planes.
    pub(crate) subresources: [u32; 6],
    pub(crate) flags: u32,
}

/// `D3D12_BUFFER_BARRIER`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct BufferBarrier {
    pub(crate) scopes: Scopes,
    pub(crate) resource: This,
    pub(crate) offset: u64,
    pub(crate) size: u64,
}

const _: () = assert!(size_of::<Group>() == 16);
const _: () = assert!(size_of::<Scopes>() == 16);
const _: () = assert!(size_of::<TextureBarrier>() == 64);
const _: () = assert!(size_of::<BufferBarrier>() == 40);

/// The bytes of one barrier of a group of `kind`, if it is a known kind.
pub(crate) fn barrier_size(kind: u32) -> Option<usize> {
    match kind {
        GLOBAL => Some(size_of::<Scopes>()),
        TEXTURE => Some(size_of::<TextureBarrier>()),
        BUFFER => Some(size_of::<BufferBarrier>()),
        _ => None,
    }
}

/// One barrier of a group, copied out.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Item {
    Global(Scopes),
    Texture(TextureBarrier),
    Buffer(BufferBarrier),
}

/// More barriers in one call than this are not read (the title makes at
/// most 256 groups and 1,024 barriers of a kind before it calls).
const MOST: usize = 1 << 14;

/// The barriers of `count` groups at `groups`; `None` if there are none to
/// read or a group is of an unknown kind.
///
/// # Safety
/// `groups` is null or holds `count` groups whose barriers are readable.
pub(crate) unsafe fn items(count: u32, groups: *const Group) -> Option<Vec<Item>> {
    if groups.is_null() || count as usize > MOST {
        return None;
    }
    let mut out = Vec::new();
    for g in 0..count as usize {
        // SAFETY: the caller's; possibly unaligned (copied out).
        let group = unsafe { groups.add(g).read_unaligned() };
        let size = barrier_size(group.kind)?;
        if group.count == 0 {
            continue;
        }
        if group.barriers.is_null() || out.len() + group.count as usize > MOST {
            return None;
        }
        for b in 0..group.count as usize {
            // SAFETY: the caller's: `count` barriers of `size` bytes.
            let at = unsafe { group.barriers.add(b * size) };
            // SAFETY: as above.
            out.push(unsafe {
                match group.kind {
                    GLOBAL => Item::Global(at.cast::<Scopes>().read_unaligned()),
                    TEXTURE => Item::Texture(at.cast::<TextureBarrier>().read_unaligned()),
                    _ => Item::Buffer(at.cast::<BufferBarrier>().read_unaligned()),
                }
            });
        }
    }
    Some(out)
}

/// Why a call's groups were a full drain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Their contents did not come (written down while the switch was off,
    /// an unknown group kind, none given).
    Uncarried,
    /// An access or sync scope not understood.
    Unknown,
    /// A split barrier's half.
    Split,
    /// A texture written as a target before (render target, depth, resolve
    /// destination).
    Target,
    /// A global barrier, without enhanced barriers on the host.
    Global,
    /// A buffer barrier, without enhanced barriers on the host: buffers
    /// have host copies that a barrier cannot name.
    Buffer,
    /// A texture hazard more than an unordered access barrier on it orders,
    /// without enhanced barriers on the host.
    Texture,
    /// A texture with a colour twin.
    Twin,
    /// A texture placed in another's memory.
    Alias,
    /// A texture without a host copy.
    Unresolved,
    /// The host list does not take enhanced barriers.
    NoList7,
    /// The global barrier could not be made one the runtime takes
    /// ([`valid`]).
    Invalid,
}

impl Why {
    pub(crate) const ALL: [Why; 12] = [
        Why::Uncarried,
        Why::Unknown,
        Why::Split,
        Why::Target,
        Why::Global,
        Why::Buffer,
        Why::Texture,
        Why::Twin,
        Why::Alias,
        Why::Unresolved,
        Why::NoList7,
        Why::Invalid,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Why::Uncarried => "uncarried",
            Why::Unknown => "unknown",
            Why::Split => "split",
            Why::Target => "target",
            Why::Global => "global",
            Why::Buffer => "buffer",
            Why::Texture => "texture",
            Why::Twin => "twin",
            Why::Alias => "alias",
            Why::Unresolved => "unresolved",
            Why::NoList7 => "no-list7",
            Why::Invalid => "invalid",
        }
    }
}

/// What a title texture is on the host (for barriers without enhanced
/// barriers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Texture {
    /// A host copy commands use as it is.
    Plain,
    Twin,
    Alias,
    Missing,
}

/// What a call's groups become.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// No barrier.
    Nothing,
    /// One global barrier with these (host) scopes.
    Global(Scopes),
    /// Unordered access barriers on these textures' host copies.
    Uav(Vec<This>),
    /// The full drain.
    Drain(Why),
}

/// The host sync scope for a title sync scope: the title's, and the host
/// work that may stand in for it. Draws and indirect commands may have host
/// compute work before them (argument clamps, expansions) and indirect ones
/// host copies; copies, resolves and clears may be done by host shaders.
/// Anything not known is everything.
pub(crate) fn widen(scope: u32) -> u32 {
    use sync::*;
    if scope == NONE {
        return NONE;
    }
    if scope & ALL != 0 || scope & !KNOWN != 0 {
        return ALL;
    }
    let mut out = scope;
    if scope & (DRAW | INDEX_INPUT | VERTEX_SHADING | PIXEL_SHADING | DEPTH_STENCIL | RENDER_TARGET | EXECUTE_INDIRECT) != 0
    {
        out |= COMPUTE_SHADING;
    }
    if scope & EXECUTE_INDIRECT != 0 {
        out |= COPY;
    }
    if scope & (COPY | RESOLVE | CLEAR_UNORDERED_ACCESS_VIEW) != 0 {
        out |= ALL_SHADING | COPY;
    }
    out
}

/// The host accesses for title accesses (of a buffer), as [`widen`] does
/// the sync scope: host shaders may read indirect arguments (clamps),
/// vertices and indices (expansions) and copy sources, and write copy
/// destinations; indirect arguments may be copied. (Each sync bit
/// [`widen`] adds needs an access it goes with, or [`valid`] drops it.)
pub(crate) fn widen_access(a: u32) -> u32 {
    use access::*;
    let mut out = a;
    if a & (INDIRECT_ARGUMENT | COPY_SOURCE | VERTEX_BUFFER | INDEX_BUFFER) != 0 {
        out |= SHADER_RESOURCE;
    }
    if a & INDIRECT_ARGUMENT != 0 {
        out |= COPY_SOURCE;
    }
    if a & COPY_DEST != 0 {
        out |= UNORDERED_ACCESS;
    }
    out
}

/// Per access bit: the sync bits it goes with (besides `ALL`), from the
/// enhanced barriers specification's table, as the runtime checks it.
const COMPATIBLE: [(u32, u32); 15] = {
    use sync::*;
    const SHADERS: u32 = DRAW | VERTEX_SHADING | PIXEL_SHADING | COMPUTE_SHADING | ALL_SHADING | NON_PIXEL_SHADING;
    [
        (access::VERTEX_BUFFER, DRAW | VERTEX_SHADING | ALL_SHADING | NON_PIXEL_SHADING),
        (access::CONSTANT_BUFFER, SHADERS),
        (access::INDEX_BUFFER, DRAW | INDEX_INPUT),
        (access::RENDER_TARGET, DRAW | RENDER_TARGET),
        (access::UNORDERED_ACCESS, SHADERS | CLEAR_UNORDERED_ACCESS_VIEW),
        (access::DEPTH_STENCIL_WRITE, DRAW | DEPTH_STENCIL),
        (access::DEPTH_STENCIL_READ, DRAW | DEPTH_STENCIL),
        (access::SHADER_RESOURCE, SHADERS),
        (access::STREAM_OUTPUT, DRAW | VERTEX_SHADING | ALL_SHADING | NON_PIXEL_SHADING),
        (access::INDIRECT_ARGUMENT, DRAW | EXECUTE_INDIRECT),
        (access::COPY_DEST, COPY),
        (access::COPY_SOURCE, COPY),
        (access::RESOLVE_DEST, RESOLVE),
        (access::RESOLVE_SOURCE, RESOLVE),
        (access::SHADING_RATE_SOURCE, DRAW | PIXEL_SHADING | ALL_SHADING),
    ]
};

/// The sync bit added for an access no sync bit of its side goes with.
fn usual_sync(access_bit: u32) -> u32 {
    use sync::*;
    match access_bit {
        access::VERTEX_BUFFER | access::STREAM_OUTPUT => VERTEX_SHADING,
        access::INDEX_BUFFER => INDEX_INPUT,
        access::RENDER_TARGET => RENDER_TARGET,
        access::DEPTH_STENCIL_WRITE | access::DEPTH_STENCIL_READ => DEPTH_STENCIL,
        access::INDIRECT_ARGUMENT => EXECUTE_INDIRECT,
        access::COPY_DEST | access::COPY_SOURCE => COPY,
        access::RESOLVE_DEST | access::RESOLVE_SOURCE => RESOLVE,
        access::SHADING_RATE_SOURCE => PIXEL_SHADING,
        _ => ALL_SHADING,
    }
}

/// The sync bits `access` goes with (`None`: an access bit not in the
/// table).
fn compatible_syncs(access: u32) -> Option<u32> {
    let mut left = access;
    let mut syncs = 0;
    for &(a, s) in &COMPATIBLE {
        if access & a != 0 {
            syncs |= s;
            left &= !a;
        }
    }
    (left == 0).then_some(syncs)
}

/// Whether one side of a global barrier is one the runtime takes: `NONE`
/// with `NO_ACCESS` only; otherwise every access bit goes with a sync bit
/// and every sync bit but `ALL` with an access bit (the runtime refuses a
/// sync bit nothing accessed goes with: measured, e.g. compute and copy
/// sync with unordered access alone).
pub(crate) fn side_valid(sync: u32, access: u32) -> bool {
    if sync == sync::NONE || access == access::NO_ACCESS {
        return sync == sync::NONE && access == access::NO_ACCESS;
    }
    if sync & sync::SPLIT != 0 || access & access::NO_ACCESS != 0 {
        return false;
    }
    if access == access::COMMON {
        return true;
    }
    let all = sync & sync::ALL != 0;
    let others = sync & !sync::ALL;
    if all && others != 0 {
        return false;
    }
    let mut per_sync = 0;
    for &(a, s) in &COMPATIBLE {
        if access & a != 0 {
            if !all && s & others == 0 {
                return false;
            }
            per_sync |= s;
        }
    }
    compatible_syncs(access).is_some() && (all || others & !per_sync == 0)
}

/// Whether a global barrier is one the runtime takes: both sides valid
/// ([`side_valid`]); `COMMON` before only with `COMMON` after (measured: the
/// runtime refuses it otherwise); never depth writes before (measured).
pub(crate) fn scopes_valid(s: &Scopes) -> bool {
    side_valid(s.sync_before, s.access_before)
        && side_valid(s.sync_after, s.access_after)
        && (s.access_before != access::COMMON || s.access_after == access::COMMON)
        && s.access_before & access::DEPTH_STENCIL_WRITE == 0
}

/// One side made valid: sync bits nothing accessed goes with dropped, a
/// usual sync bit added for an access none goes with, `ALL` alone.
fn valid_side(sync: u32, access: u32) -> Option<(u32, u32)> {
    if sync == sync::NONE || access == access::NO_ACCESS {
        return Some((sync::NONE, access::NO_ACCESS));
    }
    let access = access & !access::NO_ACCESS;
    if access == access::COMMON {
        return Some((sync::ALL, access::COMMON));
    }
    let with = compatible_syncs(access)?;
    if sync & (sync::ALL | sync::SPLIT) != 0 || sync & !(sync::KNOWN | sync::ALL) != 0 {
        return Some((sync::ALL, access));
    }
    let mut sync = sync & with;
    for &(a, s) in &COMPATIBLE {
        if access & a != 0 && sync & s == 0 {
            sync |= usual_sync(a);
        }
    }
    Some((sync, access))
}

/// The global barrier made one the runtime takes ([`scopes_valid`]), as
/// wide as asked or wider in what it waits for; `None` if it cannot be.
pub(crate) fn valid(s: Scopes) -> Option<Scopes> {
    if s.access_before & access::DEPTH_STENCIL_WRITE != 0 {
        return None;
    }
    let (mut sb, mut ab) = valid_side(s.sync_before, s.access_before)?;
    let (mut sa, mut aa) = valid_side(s.sync_after, s.access_after)?;
    if sb == sync::NONE || sa == sync::NONE {
        // A side without access: nothing to order.
        return None;
    }
    if ab == access::COMMON || aa == access::COMMON {
        (sb, ab, sa, aa) = (sync::ALL, access::COMMON, sync::ALL, access::COMMON);
    }
    let v = Scopes { sync_before: sb, sync_after: sa, access_before: ab, access_after: aa };
    scopes_valid(&v).then_some(v)
}

/// One side of a barrier: no access, every access, or these accesses of a
/// buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    No,
    Every,
    Some(u32),
    /// A texture's target writes (render target, resolve destination) and
    /// whatever buffer accesses came with them ([`targets`]).
    Targets(u32),
}

fn side(sync: u32, access: u32) -> Side {
    // (Global barriers the title merges may hold `NO_ACCESS` beside other
    // accesses: those count.)
    let access = if access == access::NO_ACCESS { access } else { access & !access::NO_ACCESS };
    if sync == sync::NONE || access == access::NO_ACCESS {
        Side::No
    } else if access == access::COMMON {
        Side::Every
    } else {
        match access & access::BUFFER {
            0 => Side::No,
            a => Side::Some(a),
        }
    }
}

/// What one barrier asks of the host beyond what it orders already: its
/// host scopes, `None` for nothing.
fn needs(s: &Scopes, texture: bool, targets: bool) -> Result<Option<(Side, Side)>, Why> {
    if (s.sync_before | s.sync_after) & sync::SPLIT != 0 {
        return Err(Why::Split);
    }
    if (s.access_before | s.access_after) & !access::KNOWN != 0 {
        return Err(Why::Unknown);
    }
    let before = side(s.sync_before, s.access_before);
    let after = side(s.sync_after, s.access_after);
    if texture
        && s.sync_before != sync::NONE
        && s.access_before & access::NO_ACCESS == 0
        && s.access_before & access::TARGET_WRITES != 0
    {
        if !targets || s.access_before & access::DEPTH_STENCIL_WRITE != 0 {
            return Err(Why::Target);
        }
        // Nothing after (a discard): nothing to order.
        let written = s.access_before & (access::BUFFER | access::RENDER_TARGET | access::RESOLVE_DEST);
        return Ok((after != Side::No).then_some((Side::Targets(written), after)));
    }
    let hazard = match (before, after) {
        (Side::No, _) | (_, Side::No) => false,
        (Side::Every, _) | (_, Side::Every) => true,
        (Side::Targets(_), _) | (_, Side::Targets(_)) => true,
        // A texture: a shader or copy write before, whoever reads after (a
        // shader may read it through a heap the host does not look at), or
        // a shader write after. The rest the host's state changes cover.
        (Side::Some(b), Side::Some(a)) if texture => {
            b & access::WRITES != 0 || a & access::UNORDERED_ACCESS != 0
        }
        (Side::Some(b), Side::Some(a)) => (b | a) & access::WRITES != 0,
    };
    Ok(hazard.then_some((before, after)))
}

/// One side of a host global barrier, joined.
#[derive(Default)]
struct Joined {
    sync: u32,
    access: u32,
    every: bool,
}

impl Joined {
    fn add(&mut self, title_sync: u32, side: Side) {
        match side {
            Side::Every => self.every = true,
            Side::Some(a) => {
                self.sync |= widen(title_sync);
                self.access |= widen_access(a);
            }
            Side::Targets(a) => {
                // The target writes' own sync (a resolve may be a host
                // shader's: `widen` adds that), the title's other bits.
                let own = if a & access::RENDER_TARGET != 0 { sync::RENDER_TARGET } else { 0 }
                    | if a & access::RESOLVE_DEST != 0 { sync::RESOLVE } else { 0 };
                self.sync |= widen(title_sync | own);
                self.access |= widen_access(a);
            }
            Side::No => {}
        }
    }

    /// Sync and access.
    fn get(&self) -> (u32, u32) {
        if self.every { (sync::ALL, access::COMMON) } else { (self.sync, self.access) }
    }
}

/// What the barriers of a call become: with enhanced barriers on the host,
/// or else with `texture` telling what a title texture is.
pub(crate) fn plan(items: &[Item], enhanced: bool, texture: impl Fn(This) -> Texture) -> Plan {
    plan_with(items, enhanced, false, texture)
}

/// [`plan`], and with `targets` ([`targets`]; enhanced barriers only) a
/// texture's target writes before go into the global barrier.
pub(crate) fn plan_with(items: &[Item], enhanced: bool, targets: bool, texture: impl Fn(This) -> Texture) -> Plan {
    let (mut before, mut after, mut any) = (Joined::default(), Joined::default(), false);
    let mut uav: Vec<This> = Vec::new();
    for item in items {
        let (scopes, is_texture) = match item {
            Item::Global(s) => (s, false),
            Item::Texture(t) => (&t.scopes, true),
            Item::Buffer(b) => (&b.scopes, false),
        };
        let need = match needs(scopes, is_texture, targets && enhanced) {
            Ok(Some(need)) => need,
            Ok(None) => continue,
            Err(why) => return Plan::Drain(why),
        };
        if enhanced {
            before.add(scopes.sync_before, need.0);
            after.add(scopes.sync_after, need.1);
            any = true;
            continue;
        }
        let Item::Texture(t) = item else {
            return Plan::Drain(if matches!(item, Item::Global(_)) { Why::Global } else { Why::Buffer });
        };
        // Without enhanced barriers: shader writes before, and nothing else
        // to order, are an unordered access barrier on the texture.
        let uav_only = matches!(need.0, Side::Some(b) if b & access::WRITES == access::UNORDERED_ACCESS);
        if !uav_only {
            return Plan::Drain(Why::Texture);
        }
        match texture(t.resource) {
            Texture::Plain => {
                if !uav.contains(&t.resource) {
                    uav.push(t.resource);
                }
            }
            Texture::Twin => return Plan::Drain(Why::Twin),
            Texture::Alias => return Plan::Drain(Why::Alias),
            Texture::Missing => return Plan::Drain(Why::Unresolved),
        }
    }
    if any {
        let ((sync_before, access_before), (sync_after, access_after)) = (before.get(), after.get());
        match valid(Scopes { sync_before, sync_after, access_before, access_after }) {
            Some(s) => Plan::Global(s),
            None => Plan::Drain(Why::Invalid),
        }
    } else if !uav.is_empty() {
        Plan::Uav(uav)
    } else {
        Plan::Nothing
    }
}

/// Since the last barrier line: groups made precise (no barrier, a global
/// barrier, unordered access barriers), groups drained by reason, and the
/// full drains the groups made.
pub(crate) struct Stats {
    pub(crate) nothing: AtomicU64,
    pub(crate) global: AtomicU64,
    pub(crate) uav: AtomicU64,
    pub(crate) drained: [AtomicU64; Why::ALL.len()],
    pub(crate) drains: AtomicU64,
    /// Of `global`, groups with target writes before ([`targets`]).
    pub(crate) targets: AtomicU64,
}

pub(crate) static STATS: Stats = Stats {
    nothing: AtomicU64::new(0),
    global: AtomicU64::new(0),
    uav: AtomicU64::new(0),
    drained: [const { AtomicU64::new(0) }; Why::ALL.len()],
    drains: AtomicU64::new(0),
    targets: AtomicU64::new(0),
};

/// `groups` groups became `plan` (for [`line`]).
pub(crate) fn count(groups: u32, plan: &Plan) {
    let n = u64::from(groups);
    match plan {
        Plan::Nothing => STATS.nothing.fetch_add(n, Relaxed),
        Plan::Global(_) => STATS.global.fetch_add(n, Relaxed),
        Plan::Uav(_) => STATS.uav.fetch_add(n, Relaxed),
        Plan::Drain(why) => {
            let at = Why::ALL.iter().position(|w| w == why).unwrap_or(0);
            STATS.drained[at].fetch_add(n, Relaxed)
        }
    };
}

/// A full drain was recorded for a call's groups.
pub(crate) fn drained() {
    STATS.drains.fetch_add(1, Relaxed);
}

/// For the frame-rate line, beside the barrier calls'.
pub(crate) fn line(frames: f64) {
    let take = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    let (nothing, global, uav) = (take(&STATS.nothing), take(&STATS.global), take(&STATS.uav));
    let drained: Vec<(Why, f64)> = Why::ALL.iter().zip(&STATS.drained).map(|(w, a)| (*w, take(a))).collect();
    let drains = take(&STATS.drains);
    let targets_global = take(&STATS.targets);
    let fell: f64 = drained.iter().map(|d| d.1).sum();
    if nothing + global + uav + fell + drains <= 0.0 {
        return;
    }
    let reasons = drained
        .iter()
        .filter(|d| d.1 > 0.0)
        .map(|(w, n)| format!("{} {n:.0}", w.name()))
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!(
        "barrier groups per frame (VICTORY_PRECISE_BARRIERS={}): {:.0} precise ({nothing:.0} needing no barrier, {global:.0} in global barriers, {uav:.0} in unordered access barriers; {targets_global:.0} of them with target writes before, VICTORY_TARGET_BARRIERS={}), {fell:.0} drained ({reasons}); {drains:.0} full drains made",
        u8::from(on()),
        nothing + global + uav,
        u8::from(targets()),
    );
}

