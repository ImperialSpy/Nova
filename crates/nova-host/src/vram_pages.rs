//! 64 KiB physical-page pool for GPU-owned render targets, depth buffers, and UAV textures.
//!
//! Console titles alias transient render targets, depth buffers, and UAV textures at overlapping
//! 64 KiB-aligned GPU virtual addresses. Backing every placement with its own
//! `CreateCommittedResource` multiplies local VRAM usage (measured at 4+ GB across ~1,200 host
//! targets). Instead, eligible GPU-owned textures are created as `CreateReservedResource` tiled
//! resources and mapped via `UpdateTileMappings` onto a shared pool of 64 MiB default `ID3D12Heap`s
//! partitioned into 1024 x 64 KiB tiles keyed by console 64 KiB page address.
//!
//! Controlled by `NOVA_PAGED_TARGETS` (default ON; `NOVA_PAGED_TARGETS=0` disables and falls back
//! to `CreateCommittedResource`). Released textures return their tiles via `present::after_gpu` so
//! physical pages are never recycled while the GPU is still reading or writing them.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use crate::present::Gpu;

/// One D3D12 standard tile / console page: 64 KiB.
pub const TILE_BYTES: u64 = 64 << 10;
/// Tiles per 64 MiB backing heap.
const HEAP_TILES: u32 = 1024;
/// Size of one backing default heap: 64 MiB.
const HEAP_BYTES: u64 = HEAP_TILES as u64 * TILE_BYTES;
/// Keep at most one completely empty spare heap warm to avoid CreateHeap/Release thrashing.
const MAX_SPARE_EMPTY_HEAPS: usize = 1;

/// Whether the 64 KiB paged target pool is enabled (`NOVA_PAGED_TARGETS=1`, default OFF — experimental).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NOVA_PAGED_TARGETS").is_some_and(|v| v == "1"))
}

#[derive(Clone, Copy)]
struct TierInfo {
    heap_tier: i32,
    tiled_tier: i32,
}

fn tier_info(device: &ID3D12Device) -> TierInfo {
    static INFO: OnceLock<TierInfo> = OnceLock::new();
    *INFO.get_or_init(|| {
        let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        // SAFETY: valid device and properly sized D3D12_FEATURE_DATA_D3D12_OPTIONS out pointer.
        let ok = unsafe {
            device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS,
                    (&raw mut opts).cast(),
                    std::mem::size_of_val(&opts) as u32,
                )
                .is_ok()
        };
        let info = if ok {
            TierInfo {
                heap_tier: opts.ResourceHeapTier.0,
                tiled_tier: opts.TiledResourcesTier.0,
            }
        } else {
            TierInfo { heap_tier: 0, tiled_tier: 0 }
        };
        tracing::warn!(
            target: "nova",
            enabled = enabled(),
            heap_tier = info.heap_tier,
            tiled_tier = info.tiled_tier,
            "nova vram_pages: 64 KiB paged target pool"
        );
        info
    })
}

/// Checks whether the device advertises `D3D12_FORMAT_SUPPORT2_TILED` for `format`.
fn format_supports_tiled(device: &ID3D12Device, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: valid device and properly sized D3D12_FEATURE_DATA_FORMAT_SUPPORT struct.
    let ok = unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                std::mem::size_of_val(&support) as u32,
            )
            .is_ok()
    };
    !ok || (support.Support2.0 & D3D12_FORMAT_SUPPORT2_TILED.0 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TileLoc {
    heap_idx: u32,
    tile_idx: u32,
}

#[derive(Clone, Copy, Debug)]
struct PageEntry {
    heap_idx: u32,
    tile_idx: u32,
    refs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileLease {
    Shared { console_page: u64, loc: TileLoc },
    Private { loc: TileLoc },
}

impl TileLease {
    #[inline]
    fn loc(self) -> TileLoc {
        match self {
            Self::Shared { loc, .. } | Self::Private { loc } => loc,
        }
    }
}

struct PoolHeap<H> {
    heap: H,
    in_use: u32,
    bump: u32,
    free: Vec<u32>,
}

impl<H> PoolHeap<H> {
    fn new(heap: H) -> Self {
        Self { heap, in_use: 0, bump: 0, free: Vec::new() }
    }

    fn available(&self) -> u32 {
        (HEAP_TILES - self.bump) + self.free.len() as u32
    }

    fn take_tile(&mut self) -> Option<u32> {
        // Prefer contiguous bump allocation first for better UpdateTileMappings run coalescing,
        // then reuse freed tiles.
        let tile = if self.bump < HEAP_TILES {
            let t = self.bump;
            self.bump += 1;
            t
        } else {
            self.free.pop()?
        };
        self.in_use += 1;
        Some(tile)
    }

    fn return_tile(&mut self, tile_idx: u32) {
        self.in_use = self.in_use.saturating_sub(1);
        if self.in_use == 0 {
            self.bump = 0;
            self.free.clear();
        } else {
            self.free.push(tile_idx);
        }
    }
}

/// Core 64 KiB physical-page pool, generic over heap handle `H` so unit tests can exercise
/// aliasing, refcounting, tile reuse, private tail tiles, and heap reclamation without D3D12.
struct PagePool<H> {
    heaps: Vec<Option<PoolHeap<H>>>,
    page_table: HashMap<u64, PageEntry>,
    paged_targets: u64,
    committed_equiv_bytes: u64,
    active_tiles: u64,
}

impl<H: Clone> PagePool<H> {
    fn new() -> Self {
        Self {
            heaps: Vec::new(),
            page_table: HashMap::new(),
            paged_targets: 0,
            committed_equiv_bytes: 0,
            active_tiles: 0,
        }
    }

    fn pick_heap_for(&self, needed: u32) -> Option<u32> {
        let mut best_fit: Option<u32> = None;
        let mut any_avail: Option<u32> = None;
        for (i, slot) in self.heaps.iter().enumerate() {
            let Some(h) = slot else { continue };
            let avail = h.available();
            if avail == 0 {
                continue;
            }
            if any_avail.is_none() {
                any_avail = Some(i as u32);
            }
            if avail >= needed {
                best_fit = Some(i as u32);
                break;
            }
        }
        best_fit.or(any_avail)
    }

    fn alloc_one_tile(&mut self, remaining_hint: u32, make_heap: &mut impl FnMut() -> Option<H>) -> Option<TileLoc> {
        if let Some(idx) = self.pick_heap_for(remaining_hint)
            && let Some(h) = self.heaps[idx as usize].as_mut()
            && let Some(tile_idx) = h.take_tile()
        {
            self.active_tiles += 1;
            return Some(TileLoc { heap_idx: idx, tile_idx });
        }
        let heap = make_heap()?;
        let mut pool_heap = PoolHeap::new(heap);
        let tile_idx = pool_heap.take_tile()?;
        let heap_idx = if let Some(empty_slot) = self.heaps.iter().position(Option::is_none) {
            self.heaps[empty_slot] = Some(pool_heap);
            empty_slot as u32
        } else {
            let idx = self.heaps.len() as u32;
            self.heaps.push(Some(pool_heap));
            idx
        };
        self.active_tiles += 1;
        Some(TileLoc { heap_idx, tile_idx })
    }

    fn release_leases_inner(&mut self, leases: &[TileLease]) {
        for &lease in leases {
            match lease {
                TileLease::Shared { console_page, .. } => {
                    let remove_loc = if let Some(entry) = self.page_table.get_mut(&console_page) {
                        entry.refs = entry.refs.saturating_sub(1);
                        if entry.refs == 0 {
                            Some(TileLoc { heap_idx: entry.heap_idx, tile_idx: entry.tile_idx })
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(loc) = remove_loc {
                        self.page_table.remove(&console_page);
                        if let Some(h) = self.heaps.get_mut(loc.heap_idx as usize).and_then(Option::as_mut) {
                            h.return_tile(loc.tile_idx);
                        }
                        self.active_tiles = self.active_tiles.saturating_sub(1);
                    }
                }
                TileLease::Private { loc } => {
                    if let Some(h) = self.heaps.get_mut(loc.heap_idx as usize).and_then(Option::as_mut) {
                        h.return_tile(loc.tile_idx);
                    }
                    self.active_tiles = self.active_tiles.saturating_sub(1);
                }
            }
        }
    }

    /// Allocates `shared_count` console-aliased tiles starting at `first_console_page` plus
    /// `private_count` unaliased tail tiles. Returns the leased tiles and the unique heaps
    /// referenced by them (cloned so `UpdateTileMappings` can run outside the pool lock).
    fn alloc_tiles(
        &mut self,
        first_console_page: u64,
        shared_count: usize,
        private_count: usize,
        committed_equiv_bytes: u64,
        mut make_heap: impl FnMut() -> Option<H>,
    ) -> Option<(Vec<TileLease>, Vec<(u32, H)>)> {
        let total = shared_count + private_count;
        let mut leases = Vec::with_capacity(total);
        let mut remaining = total as u32;

        for i in 0..shared_count {
            let page = first_console_page.checked_add(i as u64)?;
            if let Some(entry) = self.page_table.get_mut(&page) {
                entry.refs = entry.refs.saturating_add(1);
                leases.push(TileLease::Shared {
                    console_page: page,
                    loc: TileLoc { heap_idx: entry.heap_idx, tile_idx: entry.tile_idx },
                });
            } else {
                let Some(loc) = self.alloc_one_tile(remaining, &mut make_heap) else {
                    self.release_leases_inner(&leases);
                    return None;
                };
                self.page_table.insert(
                    page,
                    PageEntry { heap_idx: loc.heap_idx, tile_idx: loc.tile_idx, refs: 1 },
                );
                leases.push(TileLease::Shared { console_page: page, loc });
            }
            remaining = remaining.saturating_sub(1);
        }

        for _ in 0..private_count {
            let Some(loc) = self.alloc_one_tile(remaining, &mut make_heap) else {
                self.release_leases_inner(&leases);
                return None;
            };
            leases.push(TileLease::Private { loc });
            remaining = remaining.saturating_sub(1);
        }

        let mut unique_heaps: Vec<(u32, H)> = Vec::new();
        for lease in &leases {
            let h_idx = lease.loc().heap_idx;
            if !unique_heaps.iter().any(|(idx, _)| *idx == h_idx)
                && let Some(h) = self.heaps.get(h_idx as usize).and_then(Option::as_ref)
            {
                unique_heaps.push((h_idx, h.heap.clone()));
            }
        }

        self.paged_targets += 1;
        self.committed_equiv_bytes = self.committed_equiv_bytes.saturating_add(committed_equiv_bytes);
        Some((leases, unique_heaps))
    }

    /// Releases a texture's tile leases and returns any extra completely empty spare heaps to be
    /// dropped outside the pool lock.
    fn release_tiles(&mut self, leases: &[TileLease], committed_equiv_bytes: u64) -> Vec<H> {
        self.paged_targets = self.paged_targets.saturating_sub(1);
        self.committed_equiv_bytes = self.committed_equiv_bytes.saturating_sub(committed_equiv_bytes);
        self.release_leases_inner(leases);

        let mut empty_seen = 0usize;
        let mut dropped = Vec::new();
        for slot in &mut self.heaps {
            if let Some(h) = slot
                && h.in_use == 0
            {
                empty_seen += 1;
                if empty_seen > MAX_SPARE_EMPTY_HEAPS
                    && let Some(removed) = slot.take()
                {
                    dropped.push(removed.heap);
                }
            }
        }
        dropped
    }

    /// Returns `(paged_targets, unique_pool_mb, saved_mb)`.
    fn stats(&self) -> (u64, u64, u64) {
        let unique_bytes = self.active_tiles.saturating_mul(TILE_BYTES);
        let saved_bytes = self.committed_equiv_bytes.saturating_sub(unique_bytes);
        (self.paged_targets, unique_bytes >> 20, saved_bytes >> 20)
    }
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for PagePool<ID3D12Heap> {}

static POOL: OnceLock<Mutex<PagePool<ID3D12Heap>>> = OnceLock::new();

fn pool() -> &'static Mutex<PagePool<ID3D12Heap>> {
    POOL.get_or_init(|| Mutex::new(PagePool::new()))
}

/// A `CreateReservedResource` texture whose 64 KiB tiles are backed by the shared physical-page pool.
pub(crate) struct PagedTexture {
    pub(crate) resource: ID3D12Resource,
    pages: Vec<TileLease>,
    pub(crate) committed_equiv_bytes: u64,
}

// SAFETY: `ID3D12Resource` is free-threaded and `TileLease` is plain value data.
unsafe impl Send for PagedTexture {}

/// Builds coalesced `(is_mapped, heap_tile_start, tile_count)` ranges for one `UpdateTileMappings`
/// call on `heap_idx`, trimming any trailing skip run so the call stops at the last tile in `heap_idx`.
fn build_heap_ranges(heap_idx: u32, leases: &[TileLease]) -> Vec<(bool, u32, u32)> {
    let mut out: Vec<(bool, u32, u32)> = Vec::new();
    for &lease in leases {
        let loc = lease.loc();
        let mine = loc.heap_idx == heap_idx;
        match out.last_mut() {
            Some(r) if mine && r.0 && r.1 + r.2 == loc.tile_idx => r.2 += 1,
            Some(r) if !mine && !r.0 => r.2 += 1,
            _ => out.push((mine, if mine { loc.tile_idx } else { 0 }, 1)),
        }
    }
    while out.last().is_some_and(|r| !r.0) {
        out.pop();
    }
    out
}

fn create_pool_heap(device: &ID3D12Device, flags: D3D12_HEAP_FLAGS) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP_BYTES,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: flags,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: valid device, heap desc, and out pointer.
    unsafe {
        device.CreateHeap::<ID3D12Heap>(&raw const desc, &raw mut heap).ok()?;
    }
    heap
}

/// Attempts to create an eligible GPU-owned texture (RT/DS/UAV) as a 64 KiB tiled reserved
/// resource backed by the shared physical-page pool keyed by `console_addr`.
///
/// Returns `None` when disabled or ineligible so the caller can fall back cleanly to
/// `CreateCommittedResource`.
pub(crate) fn try_create_paged_texture(
    g: &Gpu,
    console_addr: u64,
    desc: &D3D12_RESOURCE_DESC,
    init_state: D3D12_RESOURCE_STATES,
    clear: Option<&D3D12_CLEAR_VALUE>,
) -> Option<PagedTexture> {
    if !enabled() || console_addr == 0 || (console_addr & (TILE_BYTES - 1)) != 0 {
        return None;
    }
    if desc.SampleDesc.Count > 1 {
        return None;
    }
    // Depth-stencil formats with stencil planes (D32S8/R32G8X24/D24S8/R24G8) are frequently
    // refused by drivers for reserved resources; fall back cleanly to committed allocation.
    if matches!(desc.Format.0, 19 | 20 | 21 | 22 | 44 | 45 | 46 | 47) {
        return None;
    }
    let tiers = tier_info(&g.device);
    if tiers.tiled_tier < D3D12_TILED_RESOURCES_TIER_1.0 {
        return None;
    }
    match desc.Dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE2D => {}
        D3D12_RESOURCE_DIMENSION_TEXTURE3D if tiers.tiled_tier >= D3D12_TILED_RESOURCES_TIER_3.0 => {}
        _ => return None,
    }
    let heap_flags = if tiers.heap_tier >= D3D12_RESOURCE_HEAP_TIER_2.0 {
        D3D12_HEAP_FLAG_NONE
    } else if desc.Flags.0 & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0 {
        D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES
    } else {
        return None;
    };
    if !format_supports_tiled(&g.device, desc.Format) {
        return None;
    }

    let mut reserved_desc = *desc;
    reserved_desc.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE;
    reserved_desc.Alignment = 0;

    let resource = {
        let _va = crate::mem::driver_allocates();
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: valid device, reserved texture description, and optional clear value.
        let made = unsafe {
            g.device.CreateReservedResource(
                &reserved_desc,
                init_state,
                clear.map(|c| c as *const D3D12_CLEAR_VALUE),
                &mut res,
            )
        };
        if made.is_err() {
            return None;
        }
        res?
    };

    let mut total_tiles = 0u32;
    // SAFETY: valid live reserved resource and valid output pointer.
    unsafe {
        g.device.GetResourceTiling(&resource, Some(&mut total_tiles), None, None, None, 0, std::ptr::null_mut());
    }
    if total_tiles == 0 {
        return None;
    }

    let total = total_tiles as usize;
    let committed_equiv_bytes = u64::from(total_tiles).saturating_mul(TILE_BYTES);

    // Cap shared console-keyed pages to the console texture's own footprint so any extra PC
    // packed-mip tail tiles use private unaliased tiles and cannot collide with adjacent resources.
    let console_desc = nova_d3d12x::resource::ResourceDesc {
        dimension: desc.Dimension.0 as u32,
        alignment: desc.Alignment,
        width: desc.Width,
        height: desc.Height,
        depth_or_array_size: desc.DepthOrArraySize,
        mip_levels: desc.MipLevels,
        format: desc.Format.0 as u32,
        sample_count: desc.SampleDesc.Count,
        sample_quality: desc.SampleDesc.Quality,
        layout: 0,
        flags: desc.Flags.0 as u32,
    };
    let shared_tiles = nova_d3d12x::resource::footprint(&console_desc)
        .map(|info| info.size.div_ceil(TILE_BYTES) as usize)
        .map_or(total, |cp| total.min(cp));
    let private_tiles = total.saturating_sub(shared_tiles);
    let first_page = console_addr >> 16;

    let (leases, unique_heaps) = {
        let _va = crate::mem::driver_allocates();
        let mut guard = pool().lock().unwrap_or_else(|e| e.into_inner());
        guard.alloc_tiles(first_page, shared_tiles, private_tiles, committed_equiv_bytes, || {
            create_pool_heap(&g.device, heap_flags)
        })?
    };

    // Ensure pending async submissions have landed on `g.queue` before updating tile mappings.
    crate::present::flush_submit_queue();

    let mut flags_buf = Vec::new();
    let mut offsets_buf = Vec::new();
    let mut counts_buf = Vec::new();
    for (heap_idx, heap) in &unique_heaps {
        let ranges = build_heap_ranges(*heap_idx, &leases);
        if ranges.is_empty() {
            continue;
        }
        flags_buf.clear();
        offsets_buf.clear();
        counts_buf.clear();
        let mut num_tiles = 0u32;
        for &(mapped, off, count) in &ranges {
            flags_buf.push(if mapped { D3D12_TILE_RANGE_FLAG_NONE } else { D3D12_TILE_RANGE_FLAG_SKIP });
            offsets_buf.push(off);
            counts_buf.push(count);
            num_tiles += count;
        }
        let coord = D3D12_TILED_RESOURCE_COORDINATE::default();
        let region = D3D12_TILE_REGION_SIZE {
            NumTiles: num_tiles,
            UseBox: false.into(),
            ..Default::default()
        };
        // SAFETY: live reserved texture and pool heap; range arrays have identical length and
        // cover `num_tiles <= total_tiles` within the resource and valid tile offsets in `heap`.
        unsafe {
            g.queue.UpdateTileMappings(
                &resource,
                1,
                Some(&raw const coord),
                Some(&raw const region),
                heap,
                ranges.len() as u32,
                Some(flags_buf.as_ptr()),
                Some(offsets_buf.as_ptr()),
                Some(counts_buf.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
    }

    Some(PagedTexture { resource, pages: leases, committed_equiv_bytes })
}

/// Releases a paged texture's backing tiles back to the pool.
///
/// Must only be called after the GPU has finished all work referencing `paged.resource`
/// (e.g. from `present::after_gpu` or on an unused duplicate before any command list sees it).
pub(crate) fn release_paged(paged: PagedTexture) {
    let PagedTexture { resource, pages, committed_equiv_bytes } = paged;
    drop(resource);
    let dropped_heaps = {
        let mut guard = pool().lock().unwrap_or_else(|e| e.into_inner());
        guard.release_tiles(&pages, committed_equiv_bytes)
    };
    drop(dropped_heaps);
}

/// Returns `(paged_targets, unique_pool_mb, saved_mb)` for VRAM telemetry.
pub fn stats() -> (u64, u64, u64) {
    let Some(p) = POOL.get() else {
        return (0, 0, 0);
    };
    p.lock().unwrap_or_else(|e| e.into_inner()).stats()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_page_aliasing_and_refcounting() {
        let mut pool: PagePool<u32> = PagePool::new();
        let mut next_heap = 1u32;
        let tiles_4mb = 64usize; // 64 * 64 KiB = 4 MiB
        let bytes_4mb = tiles_4mb as u64 * TILE_BYTES;

        let (a_leases, a_heaps) = pool
            .alloc_tiles(0x1000, tiles_4mb, 0, bytes_4mb, || {
                let id = next_heap;
                next_heap += 1;
                Some(id)
            })
            .expect("first allocation");
        assert_eq!(a_heaps.len(), 1);
        assert_eq!(pool.stats(), (1, 4, 0));

        // Second texture at the exact same console pages must alias all 64 tiles.
        let (b_leases, b_heaps) = pool
            .alloc_tiles(0x1000, tiles_4mb, 0, bytes_4mb, || {
                let id = next_heap;
                next_heap += 1;
                Some(id)
            })
            .expect("aliased allocation");
        assert_eq!(b_heaps.len(), 1);
        assert_eq!(a_leases, b_leases);
        assert_eq!(next_heap, 2, "aliasing must not allocate a second heap");
        assert_eq!(pool.stats(), (2, 4, 4));
        assert_eq!(pool.page_table[&0x1000].refs, 2);

        // Releasing A decrements refcounts to 1 without freeing any physical tiles.
        let dropped = pool.release_tiles(&a_leases, bytes_4mb);
        assert!(dropped.is_empty());
        assert_eq!(pool.page_table[&0x1000].refs, 1);
        assert_eq!(pool.stats(), (1, 4, 0));

        // Releasing B drops refcounts to 0 and returns all 64 tiles.
        let dropped = pool.release_tiles(&b_leases, bytes_4mb);
        assert!(dropped.is_empty(), "one spare empty heap is kept warm");
        assert!(pool.page_table.is_empty());
        assert_eq!(pool.stats(), (0, 0, 0));
    }

    #[test]
    fn release_reuses_freed_tiles_without_new_heap() {
        let mut pool: PagePool<u32> = PagePool::new();
        let mut made = 0u32;
        let bytes = 32 * TILE_BYTES;

        let (first, _) = pool
            .alloc_tiles(0x100, 32, 0, bytes, || {
                made += 1;
                Some(made)
            })
            .unwrap();
        assert_eq!(made, 1);

        let _ = pool.release_tiles(&first, bytes);
        assert_eq!(pool.active_tiles, 0);

        let (second, heaps) = pool
            .alloc_tiles(0x500, 32, 0, bytes, || {
                made += 1;
                Some(made)
            })
            .unwrap();
        assert_eq!(made, 1, "freed tiles in heap 0 should be reused");
        assert_eq!(heaps.len(), 1);
        assert_eq!(second.len(), 32);
        assert_eq!(pool.active_tiles, 32);
    }

    #[test]
    fn private_tail_tiles_do_not_alias_neighbors() {
        let mut pool: PagePool<u32> = PagePool::new();
        let mut made = 0u32;

        // Texture A: 4 shared pages at 0x2000..0x2004 + 2 private tail tiles.
        let (a, _) = pool
            .alloc_tiles(0x2000, 4, 2, 6 * TILE_BYTES, || {
                made += 1;
                Some(made)
            })
            .unwrap();
        // Texture B: 4 shared pages immediately adjacent at 0x2004..0x2008.
        let (b, _) = pool
            .alloc_tiles(0x2004, 4, 0, 4 * TILE_BYTES, || {
                made += 1;
                Some(made)
            })
            .unwrap();

        let a_private: Vec<TileLoc> = a[4..].iter().map(|l| l.loc()).collect();
        let b_locs: Vec<TileLoc> = b.iter().map(|l| l.loc()).collect();
        for p in &a_private {
            assert!(!b_locs.contains(p), "private tail tile must not alias neighbor");
        }
        assert_eq!(pool.active_tiles, 10);

        let _ = pool.release_tiles(&a, 6 * TILE_BYTES);
        assert_eq!(pool.active_tiles, 4);
        assert_eq!(pool.page_table.len(), 4);
    }

    #[test]
    fn reclaims_extra_empty_spare_heaps() {
        let mut pool: PagePool<u32> = PagePool::new();
        let mut made = 0u32;
        let per_tex = HEAP_TILES as usize; // 64 MiB each
        let bytes = per_tex as u64 * TILE_BYTES;

        let (t1, _) = pool.alloc_tiles(0x10000, per_tex, 0, bytes, || { made += 1; Some(made) }).unwrap();
        let (t2, _) = pool.alloc_tiles(0x20000, per_tex, 0, bytes, || { made += 1; Some(made) }).unwrap();
        let (t3, _) = pool.alloc_tiles(0x30000, per_tex, 0, bytes, || { made += 1; Some(made) }).unwrap();
        assert_eq!(made, 3);
        assert_eq!(pool.stats(), (3, 192, 0));

        let d1 = pool.release_tiles(&t1, bytes);
        assert_eq!(d1.len(), 0, "first empty heap is kept as warm spare");
        let d2 = pool.release_tiles(&t2, bytes);
        assert_eq!(d2.len(), 1, "second empty heap is reclaimed");
        let d3 = pool.release_tiles(&t3, bytes);
        assert_eq!(d3.len(), 1, "third empty heap is reclaimed");
        assert_eq!(pool.stats(), (0, 0, 0));
    }

    #[test]
    fn heap_ranges_coalesces_runs_and_trims_trailing_skips() {
        let leases = vec![
            TileLease::Private { loc: TileLoc { heap_idx: 0, tile_idx: 10 } },
            TileLease::Private { loc: TileLoc { heap_idx: 0, tile_idx: 11 } },
            TileLease::Private { loc: TileLoc { heap_idx: 1, tile_idx: 0 } },
            TileLease::Private { loc: TileLoc { heap_idx: 1, tile_idx: 1 } },
            TileLease::Private { loc: TileLoc { heap_idx: 0, tile_idx: 20 } },
            TileLease::Private { loc: TileLoc { heap_idx: 1, tile_idx: 5 } },
        ];
        // Heap 0: mapped [10..12], skip 2, mapped [20..21], trailing skip 1 trimmed.
        assert_eq!(build_heap_ranges(0, &leases), vec![(true, 10, 2), (false, 0, 2), (true, 20, 1)]);
        // Heap 1: skip 2, mapped [0..2], skip 1, mapped [5..6].
        assert_eq!(build_heap_ranges(1, &leases), vec![(false, 0, 2), (true, 0, 2), (false, 0, 1), (true, 5, 1)]);
    }

    #[test]
    fn alloc_failure_rolls_back_shared_refs_and_tiles() {
        let mut pool: PagePool<u32> = PagePool::new();
        let mut made = 0u32;
        let bytes_a = 4 * TILE_BYTES;
        let (a, _) = pool
            .alloc_tiles(0x3000, 4, 0, bytes_a, || {
                made += 1;
                Some(made)
            })
            .unwrap();
        assert_eq!(pool.page_table[&0x3000].refs, 1);

        // Request more tiles than remain in heap 0 with a failing heap allocator.
        let need = HEAP_TILES as usize + 8;
        let res = pool.alloc_tiles(0x3000, need, 0, need as u64 * TILE_BYTES, || None);
        assert!(res.is_none());
        // Shared refcounts and active tile count must be completely restored.
        assert_eq!(pool.page_table[&0x3000].refs, 1);
        assert_eq!(pool.active_tiles, 4);
        assert_eq!(pool.paged_targets, 1);

        let _ = pool.release_tiles(&a, bytes_a);
        assert_eq!(pool.active_tiles, 0);
        assert!(pool.page_table.is_empty());
    }
}
