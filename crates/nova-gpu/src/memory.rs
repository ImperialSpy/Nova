//! The title's XMem calls on the nova's backings (docs/plano.md step 3, README's table).
//!
//! Pure bookkeeping: what each call means and what the host must do. The host side (D3D12 heaps, Map, VirtualAlloc,
//! UpdateTileMappings) is behind [`Host`]; the real one lives with the device, a recording one in the tests.
//!
//! Decisions (2026-11-29):
//! - A reservation's address is the host block's address. For `Backing::CardMapped` that is the pointer `Map` gives
//!   for a GPU upload heap: the driver chooses it, so a title asking for a 32-bit address
//!   (XMEM_GRAPHICS_32BIT_ADDRESS) may get one above 4 GB. The title keeps the 32-bit heap's bases in
//!   64 bits and only 32-bit OFFSETS inside a slice, so that is accepted and counted
//!   ([`Report::low_asked_high_given`]).
//! - A graphics placeholder reservation (MEM_RESERVE_PLACEHOLDER) must get its address before its slices say their
//!   classes, so the whole placeholder becomes ONE card arena (CPU-mapped card memory). Slices whose class would rather
//!   live in PC memory (cached garlic / onion: the CPU reads them through its cache) stay in the arena and are marked
//!   [`Compromise::CpuReadsCrossBus`]: T1's CPU read number says what that costs; the alternative (PC memory next to the
//!   arena) needs the address space right before/after the Map pointer, which nothing guarantees.
//! - A physical page is only a number until it is first mapped. Its storage is where it is first mapped: an arena
//!   tile (the 32-bit heap's pages), a tile of a page heap (pages first shown in a GPU-only region, the V), or PC memory.
//!   Mapping it again somewhere the GPU reads by tile mappings (a CardReserved region) maps the tile it already has
//!   (needs card-mapped heaps to be tile sources: T2's GPU_UPLOAD pool); mapping it again somewhere the CPU reads is a
//!   CPU alias the PC cannot make for card memory: [`MemError::CpuAlias`].

use std::collections::{BTreeMap, HashMap};

use nova_mem::{Backing, Class, PAGE, Protect};

use crate::HostAddress;

// Allocation types (VirtualAlloc / XMemVirtualAlloc).
pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_REPLACE_PLACEHOLDER: u32 = 0x4000;
pub const MEM_RESERVE_PLACEHOLDER: u32 = 0x4_0000;
pub const MEM_LARGE_PAGES: u32 = 0x2000_0000;
pub const MEM_64K_PAGES: u32 = 0x2040_0000;
// Free types (VirtualFree).
pub const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;
pub const MEM_PRESERVE_PLACEHOLDER: u32 = 0x2;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
// XMem attributes (xmem.h).
pub const XMEM_CPU: u64 = 0x1;
pub const XMEM_GRAPHICS: u64 = 0x3;
pub const XMEM_GRAPHICS_32BIT_ADDRESS: u64 = 0x7;
pub const XMEM_MAPPABLE: u64 = 0x20;

/// A title GPU address resolved: where the host reads it, and the bytes of its region from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuView {
    pub at: HostAddress,
    pub room: u64,
}

/// A host block (one per host allocation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// What the host made: its id and the address the title sees (the CPU's, also the GPU address the title computes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostBlock {
    pub id: BlockId,
    pub at: u64,
    pub bytes: u64,
}

/// One run of an UpdateTileMappings: `count` tiles of a reserved block from tile `dest`, showing `src`'s tiles from
/// its tile on (incrementing), or nothing (NULL).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRun {
    pub dest: u32,
    pub count: u32,
    pub src: Option<(BlockId, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError(pub String);

/// What the D3D12 side provides.
pub trait Host {
    /// Card memory the CPU maps: a GPU upload heap (64 KB tiles, usable as a tile source if T2 allows) with a buffer
    /// placed over it and mapped. `low` = the title asked for a 32-bit address (a hint; Map decides).
    fn card_mapped(&mut self, bytes: u64, low: bool) -> Result<HostBlock, HostError>;
    /// Memory both see that the CPU reads through its cache (the graphics placeholders: their cached slices; the T5
    /// numbers and the NOVA_ALL_RAM run of 2026-11-29: CPU reads of card memory cost the title 2/3 of its frame).
    /// On Windows a CUSTOM heap in PC memory (WRITE_BACK, L0) the GPU reads across the bus. Default: [`Host::card_mapped`].
    fn cpu_cached(&mut self, bytes: u64, low: bool) -> Result<HostBlock, HostError> {
        self.card_mapped(bytes, low)
    }
    /// A reserved buffer on the card plus a no-access CPU reservation of the same size that owns the title's addresses
    /// (`at`, if the title chose them).
    fn card_reserved(&mut self, at: Option<u64>, bytes: u64) -> Result<HostBlock, HostError>;
    /// A heap of `tiles` tiles on the card for physical pages first mapped into a reserved block. With `cpu_view`, the
    /// heap is CPU-mapped too (GPU_UPLOAD) and `at` is where the CPU sees it.
    fn page_heap(&mut self, tiles: u32, cpu_view: bool) -> Result<HostBlock, HostError>;
    /// PC memory (`Backing::Plain` / `Backing::Tracked`), committed, at `at` if given.
    fn ram(&mut self, at: Option<u64>, bytes: u64, low: bool) -> Result<HostBlock, HostError>;
    fn release(&mut self, block: BlockId);
    /// UpdateTileMappings of a reserved block, on the queue whose timeline the call has.
    fn map_tiles(&mut self, reserved: BlockId, runs: &[TileRun]);
    /// Copies the 64 KB page at CPU address `from` (PC memory) into tile `tile` of the CPU-mapped card block `block`
    /// (a mirror tile: a page in PC memory that the GPU reads through a reserved region).
    fn copy_to_tile(&mut self, block: BlockId, tile: u32, from: u64);
    /// A reservation of PC memory for physical pages (a mappable one the CPU uses): address space only, each page
    /// shown later by [`Host::show_ram`] (a placeholder on Windows). Default: [`Host::ram`].
    fn ram_reserved(&mut self, at: Option<u64>, bytes: u64, low: bool) -> Result<HostBlock, HostError> {
        self.ram(at, bytes, low)
    }
    /// PC memory for `pages` physical pages that one or more CPU addresses show (a pagefile section), and where the
    /// host sees it whole (`at`: a view of its own, for DirectStorage's writes and mirror copies).
    fn ram_pool(&mut self, pages: u32) -> Result<HostBlock, HostError>;
    /// Shows page `slot` of pool `pool` at CPU address `at` (64 KB, in a [`Host::ram_reserved`] block).
    fn show_ram(&mut self, pool: BlockId, slot: u32, at: u64) -> Result<(), HostError>;
    /// Takes the page shown at `at` away (address space only again).
    fn hide_ram(&mut self, at: u64);
    /// Writes `data` at CPU address `at` (card memory the CPU maps, or PC memory): DirectStorage's bytes.
    fn write(&mut self, at: u64, data: &[u8]) {
        // SAFETY: the caller names memory the CPU maps, `data.len()` bytes of it.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), at as *mut u8, data.len()) };
    }
}

/// The most a mappable reservation the CPU writes may take of card memory the CPU maps. Bigger ones (the title's C
/// window: 16 GB, mostly empty) live in PC memory; their pages get a card mirror tile when the title maps them where the
/// GPU reads by tile mappings (the V), and are copied again only if the CPU writes them after (measured: see docs/d3d12x.md).
/// Console page frames (4 KB) in a 64 KB page: page numbers go this far apart.
pub const FRAMES: u64 = PAGE >> 12;
/// Page numbers from here on do not survive the title's 21-bit `number >> 4`.
pub const PAGE_LIMIT: u64 = 1 << 25;

pub const CARD_MAPPED_MAX: u64 = 1 << 30;

/// NOVA_MIRRORED_NO_CARD=1 (local): mirrored windows get no reserved card buffer (`Region::card`), as upstream.
fn mirrored_without_card() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NOVA_MIRRORED_NO_CARD").as_deref() == Ok("1"))
}

/// NOVA_TRACKED_IN_RAM=1 (local): non-mappable onion and cached garlic reservations stay in PC memory
/// (`Backing::Tracked`, which has no card copy) instead of PC memory the GPU reads (`Host::cpu_cached`).
fn tracked_in_ram() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NOVA_TRACKED_IN_RAM").as_deref() == Ok("1"))
}

/// Something the PC does differently from the console for a region (reported, not an error).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compromise {
    /// The class wants PC memory (the CPU reads it cached) but it lives in a card arena: CPU reads cross the bus.
    CpuReadsCrossBus,
    /// A GPU-only class inside a card arena: works (card memory), only the CPU view is unused.
    GpuOnlyInArena,
    /// A CPU-written mappable reservation too big for card memory the CPU maps: PC memory, with card mirror tiles for
    /// the pages the title maps where the GPU reads them.
    MirroredForGpu,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemError {
    /// No reservation at that address.
    NotReserved(u64),
    /// A slice that does not lie in a placeholder the title split.
    NotAPlaceholder(u64),
    /// Pages mapped into a reservation made without XMEM_MAPPABLE.
    NotMappable(u64),
    /// A physical page that was never allocated (or was freed).
    BadPage(u64),
    /// A physical page whose storage is card memory shown at one CPU address, mapped at a second CPU address.
    CpuAlias { page: u64, first: u64, second: u64 },
    /// MEM_RESERVE at an address another reservation already holds.
    AlreadyReserved(u64),
    /// A GPU access to a region in PC memory that the GPU does not see there (only its mirror tiles, through the V).
    NotOnCard(u64),
    Host(HostError),
}

impl From<HostError> for MemError {
    fn from(e: HostError) -> Self {
        MemError::Host(e)
    }
}

/// Where a physical page's bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// Allocated, never mapped.
    Nowhere,
    /// Tile `tile` of a card block (an arena or a page heap); `cpu_at` = the CPU address showing it, if any.
    Tile { block: BlockId, tile: u32, cpu_at: Option<u64> },
    /// Page `slot` of PC memory pool `pool`, which the host sees at `at`; any number of CPU addresses show it.
    Ram { pool: BlockId, slot: u32, at: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub len: u64,
    pub protect: Protect,
    pub class: Class,
    pub backing: Backing,
    pub mappable: bool,
    pub block: BlockId,
    /// Offset of the region in its block (slices of an arena).
    pub offset: u64,
    pub compromise: Option<Compromise>,
    /// For a `MirroredForGpu` region (local): a reserved buffer on the card the size of the region, whose tiles are the
    /// card mirror tiles of the pages mapped into the region, so that what the title places there has a GPU address.
    pub card: Option<BlockId>,
}

#[derive(Clone, Debug)]
struct Placeholder {
    len: u64,
    block: BlockId,
    graphics: bool,
    /// Live slices (regions) in it.
    slices: u32,
}

/// Counters for the report line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub reservations: u64,
    /// The title asked for a 32-bit address and got one above 4 GB.
    pub low_asked_high_given: u64,
    pub card_mapped_bytes: u64,
    pub card_reserved_bytes: u64,
    pub ram_bytes: u64,
    pub pages_allocated: u64,
    pub pages_on_card_tiles: u64,
    pub tile_runs: u64,
    /// Tile mappings whose source is a CPU-mapped tile (needs T2's GPU_UPLOAD pool).
    pub tiles_from_cpu_mapped: u64,
    /// Live pages in PC memory with a mirror tile.
    pub mirrored_pages: u64,
    /// Backing capacity allocated for mirror heaps, including free and never-used tiles.
    /// Placement and residency depend on the host. This counter measures capacity.
    pub mirror_heap_bytes: u64,
    pub mirror_refreshes: u64,
    /// PC memory pools made for physical pages.
    pub ram_pool_bytes: u64,
}

pub const MIRROR_SCAN_SHARDS: usize = 4;

fn mirror_shard(page: u64) -> usize {
    const { assert!(MIRROR_SCAN_SHARDS.is_power_of_two()); }
    // Use the high bits of a multiplicative hash so regular strides in PFN allocation
    // also spread across scan phases. A live page keeps its phase as peers come and go.
    let hash = (page / FRAMES).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (hash >> (u64::BITS - MIRROR_SCAN_SHARDS.ilog2())) as usize
}

/// The title's memory, call by call.
pub struct XMem<H: Host> {
    pub host: H,
    regions: BTreeMap<u64, Region>,
    placeholders: BTreeMap<u64, Placeholder>,
    pages: HashMap<u64, Storage>,
    next_page: u64,
    /// Freed page numbers, given again once fresh ones run out.
    freed: Vec<u64>,
    /// PC memory pool for pages first shown where the CPU reads (next free slot, size), and freed slots.
    ram_pool: Option<(BlockId, u64, u32, u32)>,
    ram_free: Vec<(BlockId, u64, u32)>,
    pub ram_pool_pages: u32,
    /// Page heap used for pages first shown in reserved regions, its next free tile, and recycled tiles.
    page_heap: Option<(BlockId, u32, u32)>,
    tile_free: Vec<(BlockId, u32)>,
    pub page_heap_tiles: u32,
    pub page_heap_cpu_view: bool,
    /// Whether `MirroredForGpu` regions get a reserved card buffer of mirror tiles (`Region::card`; local, default on,
    /// NOVA_MIRRORED_NO_CARD=1 turns it off).
    pub card_twins: bool,
    /// CPU-mapped card heap of mirror tiles, its next free tile, recycled mirror tiles, and page → (PC address, block, tile).
    mirror_heap: Option<(BlockId, u32, u32)>,
    mirror_free: Vec<(BlockId, u32)>,
    mirrors: [HashMap<u64, (u64, BlockId, u32)>; MIRROR_SCAN_SHARDS],
    /// CPU address → the physical page mapped there (CardMapped and PC memory regions).
    by_cpu: HashMap<u64, u64>,
    /// GPU-only reserved address (64 KiB aligned) → the physical page mapped there (`V`).
    by_gpu: HashMap<u64, u64>,
    /// Where the CPU sees blocks of card memory it maps that are not regions (page heaps with a CPU view, the
    /// mirror heap).
    cpu_base: HashMap<BlockId, u64>,
    /// Pages in PC memory with a mirror whose bytes changed other than through a CPU write the write watch sees
    /// (DirectStorage's): copied again at the next submission.
    dirty: std::collections::HashSet<u64>,
    /// Monotonic epoch bumped whenever physical mappings or allocations change (for O(1) remap checks).
    mapping_epoch: u64,
    pub report: Report,
}

impl<H: Host> XMem<H> {
    pub fn new(host: H) -> Self {
        XMem {
            host,
            regions: BTreeMap::new(),
            placeholders: BTreeMap::new(),
            pages: HashMap::new(),
            next_page: 0x10_0000,
            freed: Vec::new(),
            ram_pool: None,
            ram_free: Vec::new(),
            ram_pool_pages: 4096,
            page_heap: None,
            tile_free: Vec::new(),
            page_heap_tiles: 4096,
            page_heap_cpu_view: false,
            card_twins: !mirrored_without_card(),
            mirror_heap: None,
            mirror_free: Vec::new(),
            mirrors: Default::default(),
            by_cpu: HashMap::new(),
            by_gpu: HashMap::new(),
            cpu_base: HashMap::new(),
            dirty: std::collections::HashSet::new(),
            mapping_epoch: 0,
            report: Report::default(),
        }
    }

    /// Monotonic epoch advanced whenever physical page mappings or backing lifetimes change.
    pub fn mapping_epoch(&self) -> u64 {
        self.mapping_epoch
    }

    /// The region holding `at`.
    pub fn region(&self, at: u64) -> Option<&Region> {
        self.regions.range(..=at).next_back().map(|(_, r)| r).filter(|r| at < r.start + r.len)
    }

    /// XMemVirtualAlloc. Returns the address the title gets.
    pub fn virtual_alloc(&mut self, at: u64, len: u64, kind: u32, xmem: u64, protect: u32) -> Result<u64, MemError> {
        let graphics = xmem & 0x2 != 0;
        let low = xmem & 0x4 != 0;
        let mappable = xmem & XMEM_MAPPABLE != 0;
        let len = len.next_multiple_of(PAGE);
        self.report.reservations += 1;
        if kind & MEM_RESERVE_PLACEHOLDER != 0 {
            let block = if graphics {
                let b = self.host.cpu_cached(len, low)?;
                self.report.card_mapped_bytes += len;
                b
            } else {
                let b = self.host.ram((at != 0).then_some(at), len, low)?;
                self.report.ram_bytes += len;
                b
            };
            self.count_low(low, block.at);
            self.placeholders.insert(block.at, Placeholder { len, block: block.id, graphics, slices: 0 });
            return Ok(block.at);
        }
        if kind & MEM_REPLACE_PLACEHOLDER != 0 {
            let (&base, ph) = self
                .placeholders
                .range_mut(..=at)
                .next_back()
                .filter(|(b, p)| at + len <= **b + p.len)
                .ok_or(MemError::NotAPlaceholder(at))?;
            let p = Protect(protect);
            let class = Class::of(p, graphics || ph.graphics);
            let wanted = Backing::for_class(class, mappable);
            let (backing, compromise) = if ph.graphics {
                let c = match wanted {
                    Backing::Tracked | Backing::Plain => Some(Compromise::CpuReadsCrossBus),
                    Backing::CardReserved => Some(Compromise::GpuOnlyInArena),
                    Backing::CardMapped => None,
                };
                (Backing::CardMapped, c)
            } else {
                (wanted, None)
            };
            ph.slices += 1;
            let block = ph.block;
            self.regions.insert(
                at,
                Region { start: at, len, protect: p, class, backing, mappable, block, offset: at - base, compromise, card: None },
            );
            return Ok(at);
        }
        if at != 0 {
            let inside = self.region(at).is_some_and(|r| r.start <= at);
            if inside && kind & MEM_RESERVE == 0 {
                // A commit inside an existing reservation: nothing to do (the nova's blocks are committed whole).
                return Ok(at);
            }
            // A reservation over another one fails on the console as on Windows (ERROR_INVALID_ADDRESS).
            if inside || self.regions.range(at..at + len).next().is_some() {
                return Err(MemError::AlreadyReserved(at));
            }
        }
        let p = Protect(protect);
        let class = Class::of(p, graphics);
        let mut backing = Backing::for_class(class, mappable);
        let mut compromise = None;
        // Graphics memory the CPU reads cached (onion, cached garlic) wants PC memory with a card copy refreshed per
        // submission (`Backing::Tracked`), but nothing makes that copy: buffers the title placed there had no host
        // buffer, so shaders read zeros through their views and their writes went nowhere (compute 95cc13288a27a96e's
        // four output buffers and one input, all in the 1.2 GB onion reservation; VIctory-NVIDIA's views of the same
        // buffers are real). As for graphics placeholders above, it lives in memory both see that the CPU reads through
        // its cache (`Host::cpu_cached`: on Windows PC memory the GPU reads across the bus). Not card memory the CPU
        // maps: write-combined, it broke the title in loading (a null write at image+0x2215c35, run-20261201-123345).
        // Mappable ones keep their mirror tiles. NOVA_TRACKED_IN_RAM=1: as before (local switch).
        let cached = backing == Backing::Tracked && !mappable && !tracked_in_ram();
        if cached {
            backing = Backing::CardMapped;
            compromise = Some(Compromise::CpuReadsCrossBus);
        }
        if backing == Backing::CardMapped && mappable && len > CARD_MAPPED_MAX {
            backing = Backing::Tracked;
            compromise = Some(Compromise::MirroredForGpu);
        }
        let hint = (at != 0).then_some(at);
        let block = match backing {
            Backing::CardMapped if cached => {
                self.report.ram_bytes += len;
                self.host.cpu_cached(len, low)?
            }
            Backing::CardMapped => {
                self.report.card_mapped_bytes += len;
                self.host.card_mapped(len, low)?
            }
            Backing::CardReserved => {
                self.report.card_reserved_bytes += len;
                self.host.card_reserved(hint, len)?
            }
            Backing::Plain | Backing::Tracked if mappable => {
                self.report.ram_bytes += len;
                self.host.ram_reserved(hint, len, low)?
            }
            Backing::Plain | Backing::Tracked => {
                self.report.ram_bytes += len;
                self.host.ram(hint, len, low)?
            }
        };
        self.count_low(low, block.at);
        // A mappable reservation too big for card memory the CPU maps (the title's 1.88 GB garlic window, 0x2404): its
        // pages also show in the 4 GB cached window, so they stay in PC memory, but buffers the title places here are
        // read and written by the GPU (compute 95cc13288a27a96e's input and four outputs had no host buffer and read
        // zeros, run-20261201-123622). A reserved buffer on the card shows each mapped page's mirror tile at the same
        // offset (`tile_of`, refreshed when the CPU writes the page). What the GPU writes there stays on the card.
        let card = if compromise == Some(Compromise::MirroredForGpu) && self.card_twins {
            self.report.card_reserved_bytes += len;
            match self.host.card_reserved(None, len) {
                Ok(b) => Some(b.id),
                Err(e) => {
                    self.host.release(block.id);
                    return Err(e.into());
                }
            }
        } else {
            None
        };
        self.regions.insert(
            block.at,
            Region { start: block.at, len, protect: p, class, backing, mappable, block: block.id, offset: 0, compromise, card },
        );
        Ok(block.at)
    }

    fn count_low(&mut self, low: bool, at: u64) {
        if low && at + 1 > (1 << 32) {
            self.report.low_asked_high_given += 1;
        }
    }

    /// VirtualFree.
    pub fn virtual_free(&mut self, at: u64, len: u64, kind: u32) -> Result<(), MemError> {
        let _ = len;
        if kind & MEM_RELEASE == 0 {
            // Decommit: the nova keeps its blocks committed (the title recommits before use).
            return Ok(());
        }
        if kind & MEM_PRESERVE_PLACEHOLDER != 0 {
            // Splitting a placeholder: bookkeeping only (the slices come with MEM_REPLACE_PLACEHOLDER).
            return if self.placeholders.range(..=at).next_back().is_some_and(|(b, p)| at < b + p.len) {
                Ok(())
            } else {
                Err(MemError::NotAPlaceholder(at))
            };
        }
        let Some(r) = self.regions.remove(&at) else {
            // An empty placeholder released whole.
            if let Some(p) = self.placeholders.remove(&at) {
                self.host.release(p.block);
                return Ok(());
            }
            return Err(MemError::NotReserved(at));
        };
        self.hide_views_in(&r);
        self.forget_pages_in(r.start, r.len);
        let base = self.placeholders.range(..=at).next_back().filter(|(b, p)| at < *b + p.len).map(|(b, _)| *b);
        match base {
            Some(base) => {
                let p = self.placeholders.get_mut(&base).expect("placeholder");
                p.slices -= 1;
                if p.slices == 0 {
                    let p = self.placeholders.remove(&base).expect("placeholder");
                    self.host.release(p.block);
                }
            }
            None => self.host.release(r.block),
        }
        if let Some(card) = r.card {
            self.host.release(card);
        }
        Ok(())
    }

    /// Takes away the pool pages a PC memory region shows (before its address space goes).
    fn hide_views_in(&mut self, r: &Region) {
        if !matches!(r.backing, Backing::Plain | Backing::Tracked) {
            return;
        }
        let shown: Vec<u64> = self.by_cpu.keys().copied().filter(|&va| va >= r.start && va < r.start + r.len).collect();
        for va in shown {
            self.host.hide_ram(va);
        }
    }

    fn forget_pages_in(&mut self, start: u64, len: u64) {
        for s in self.pages.values_mut() {
            if let Storage::Tile { cpu_at: Some(c), .. } = s
                && *c >= start
                && *c < start + len
            {
                *s = Storage::Nowhere;
            }
        }
        // (A mirror tile is not reused: a page heap of 4096 tiles is 256 MB; reuse can come with a free list.)
        // Pool pages keep their storage (and mirrors): only the region's views go.
        self.by_cpu.retain(|&va, _| !(va >= start && va < start + len));
    }

    /// XMemAllocatePhysicalPages: `count` page numbers (no storage yet).
    ///
    /// The numbers are console page frame numbers: 4 KB units, so a 64 KB page's number is a multiple of
    /// [`FRAMES`] (the title masks the low 4 bits when it derives a page from an address, e.g. for its 16 GB CPU
    /// window over the graphics pages), and the title keeps 21 bits of `number >> 4` ([`PAGE_LIMIT`]). Fresh numbers
    /// first; past the limit, freed ones again.
    pub fn allocate_physical_pages(&mut self, count: u64) -> Vec<u64> {
        self.report.pages_allocated += count;
        let mut got = Vec::with_capacity(count as usize);
        while (got.len() as u64) < count {
            let p = if self.next_page + FRAMES <= PAGE_LIMIT {
                self.next_page += FRAMES;
                self.next_page - FRAMES
            } else if let Some(p) = self.freed.pop() {
                p
            } else {
                break;
            };
            self.pages.insert(p, Storage::Nowhere);
            got.push(p);
        }
        got
    }

    /// XMemFreePhysicalPages.
    pub fn free_physical_pages(&mut self, pages: &[u64]) {
        let mut removed = false;
        for p in pages {
            if let Some(s) = self.pages.remove(p) {
                removed = true;
                self.freed.push(*p);
                match s {
                    Storage::Ram { pool, slot, at } => {
                        self.ram_free.push((pool, at, slot));
                    }
                    Storage::Tile { block, tile, .. } => {
                        self.tile_free.push((block, tile));
                    }
                    Storage::Nowhere => {}
                }
                if let Some((_, block, tile)) = self.mirrors[mirror_shard(*p)].remove(p) {
                    self.mirror_free.push((block, tile));
                    self.report.mirrored_pages = self.report.mirrored_pages.saturating_sub(1);
                }
                self.dirty.remove(p);
            }
        }
        if removed {
            self.mapping_epoch = self.mapping_epoch.wrapping_add(1);
        }
    }

    /// Whether the CPU can touch `len` bytes at `at`: not GPU-only memory, not a placeholder's empty part, and in PC
    /// memory regions of physical pages only where pages are shown. Memory not the nova's: yes (the title's own).
    pub fn cpu_reaches(&self, at: u64, len: u64) -> bool {
        let Some(r) = self.region(at) else {
            return !self.placeholder_at(at);
        };
        if at + len > r.start + r.len {
            return false;
        }
        match r.backing {
            Backing::CardReserved => false,
            Backing::CardMapped => true,
            Backing::Plain | Backing::Tracked if r.mappable => {
                let first = at & !(PAGE - 1);
                (0..(at + len - first).div_ceil(PAGE)).all(|k| self.by_cpu.contains_key(&(first + k * PAGE)))
            }
            Backing::Plain | Backing::Tracked => true,
        }
    }

    /// Whether every page number is one the title was given and still owns.
    pub fn pages_known(&self, pages: &[u64]) -> bool {
        pages.iter().all(|p| self.pages.contains_key(p))
    }

    pub fn storage(&self, page: u64) -> Option<Storage> {
        self.pages.get(&page).copied()
    }

    /// A free tile of the page heap (recycled first, else made on first need).
    fn page_tile(&mut self) -> Result<(BlockId, u32), MemError> {
        if let Some(t) = self.tile_free.pop() {
            return Ok(t);
        }
        match &mut self.page_heap {
            Some((b, next, total)) if *next < *total => {
                *next += 1;
                Ok((*b, *next - 1))
            }
            _ => {
                let h = self.host.page_heap(self.page_heap_tiles, self.page_heap_cpu_view)?;
                if self.page_heap_cpu_view {
                    self.cpu_base.insert(h.id, h.at);
                }
                self.page_heap = Some((h.id, 1, self.page_heap_tiles));
                Ok((h.id, 0))
            }
        }
    }

    /// A free page of the PC memory pool (a new pool on need).
    fn ram_slot(&mut self) -> Result<Storage, MemError> {
        if let Some((pool, at, slot)) = self.ram_free.pop() {
            return Ok(Storage::Ram { pool, slot, at });
        }
        match &mut self.ram_pool {
            Some((b, at, next, total)) if *next < *total => {
                *next += 1;
                Ok(Storage::Ram { pool: *b, slot: *next - 1, at: *at + u64::from(*next - 1) * PAGE })
            }
            _ => {
                let h = self.host.ram_pool(self.ram_pool_pages)?;
                self.ram_pool = Some((h.id, h.at, 1, self.ram_pool_pages));
                self.report.ram_pool_bytes += u64::from(self.ram_pool_pages) * PAGE;
                Ok(Storage::Ram { pool: h.id, slot: 0, at: h.at })
            }
        }
    }

    /// Page `page` (None: nothing) at CPU address `va` of a PC memory region: a view of its pool page.
    fn show_in_ram(&mut self, va: u64, page: Option<u64>) -> Result<(), MemError> {
        let had = self.by_cpu.get(&va).copied();
        if had.is_some() && had == page {
            return Ok(());
        }
        if had.is_some() {
            self.host.hide_ram(va);
            self.by_cpu.remove(&va);
        }
        let Some(page) = page else {
            return Ok(());
        };
        let s = *self.pages.get(&page).ok_or(MemError::BadPage(page))?;
        let (pool, slot) = match s {
            Storage::Ram { pool, slot, .. } => (pool, slot),
            Storage::Nowhere => {
                let here = self.ram_slot()?;
                self.pages.insert(page, here);
                let Storage::Ram { pool, slot, .. } = here else { unreachable!() };
                (pool, slot)
            }
            Storage::Tile { cpu_at, .. } => return Err(MemError::CpuAlias { page, first: cpu_at.unwrap_or(0), second: va }),
        };
        self.host.show_ram(pool, slot, va)?;
        self.by_cpu.insert(va, page);
        Ok(())
    }

    /// XMemMapPhysicalPages: `pages` (None = unmap) at `at`, one per 64 KB page.
    pub fn map_physical_pages(&mut self, at: u64, count: u64, pages: Option<&[u64]>) -> Result<(), MemError> {
        let r = self.region(at).cloned().ok_or(MemError::NotReserved(at))?;
        if !r.mappable {
            return Err(MemError::NotMappable(at));
        }
        let mut runs: Vec<TileRun> = Vec::new();
        for i in 0..count {
            let va = at + i * PAGE;
            // Page number 0 unmaps (the title passes 0 for addresses to clear).
            let page = pages.map(|p| p[i as usize]).filter(|&p| p != 0);
            match r.backing {
                Backing::CardReserved => {
                    let dest = ((va - r.start) / PAGE) as u32;
                    let src = match page {
                        None => {
                            self.by_gpu.remove(&va);
                            None
                        }
                        Some(p) => {
                            self.by_gpu.insert(va, p);
                            Some(self.tile_of(p, None)?)
                        }
                    };
                    push_run(&mut runs, TileRun { dest, count: 1, src });
                }
                Backing::CardMapped => {
                    let tile = ((va - r.start + r.offset) / PAGE) as u32;
                    if let Some(p) = page {
                        self.bind_cpu(p, va, Storage::Tile { block: r.block, tile, cpu_at: Some(va) })?;
                        self.by_cpu.insert(va, p);
                    }
                }
                Backing::Plain | Backing::Tracked => {
                    self.show_in_ram(va, page)?;
                    if r.card.is_some() {
                        let dest = ((va - r.start) / PAGE) as u32;
                        let src = match page {
                            None => None,
                            Some(p) => Some(self.tile_of(p, None)?),
                        };
                        push_run(&mut runs, TileRun { dest, count: 1, src });
                    }
                }
            }
        }
        if !runs.is_empty() {
            self.report.tile_runs += runs.len() as u64;
            self.host.map_tiles(r.card.unwrap_or(r.block), &runs);
        }
        if count > 0 {
            self.mapping_epoch = self.mapping_epoch.wrapping_add(1);
        }
        Ok(())
    }

    /// The page shown at CPU address `va`: becomes its storage, or must already be it.
    fn bind_cpu(&mut self, page: u64, va: u64, here: Storage) -> Result<(), MemError> {
        let s = self.pages.get_mut(&page).ok_or(MemError::BadPage(page))?;
        match *s {
            Storage::Nowhere => {
                if matches!(here, Storage::Tile { .. }) {
                    self.report.pages_on_card_tiles += 1;
                }
                *s = here;
                Ok(())
            }
            now if now == here => Ok(()),
            Storage::Tile { cpu_at: Some(first), .. } | Storage::Ram { at: first, .. } => {
                Err(MemError::CpuAlias { page, first, second: va })
            }
            Storage::Tile { block, tile, cpu_at: None } => {
                // Its storage is a page heap tile (first shown in the V); the CPU now sees it here. Only a CPU-mapped
                // page heap has a CPU address for it, and it is not this one.
                let _ = (block, tile);
                Err(MemError::CpuAlias { page, first: 0, second: va })
            }
        }
    }

    /// The tile holding `page`, giving it one in the page heap if it has no storage yet.
    fn tile_of(&mut self, page: u64, _hint: Option<u64>) -> Result<(BlockId, u32), MemError> {
        let s = *self.pages.get(&page).ok_or(MemError::BadPage(page))?;
        match s {
            Storage::Tile { block, tile, cpu_at } => {
                if cpu_at.is_some() {
                    self.report.tiles_from_cpu_mapped += 1;
                }
                Ok((block, tile))
            }
            Storage::Nowhere => {
                let (block, tile) = self.page_tile()?;
                self.report.pages_on_card_tiles += 1;
                self.pages.insert(page, Storage::Tile { block, tile, cpu_at: None });
                Ok((block, tile))
            }
            // In PC memory: the GPU reads its card mirror tile, made (and filled) on first need.
            Storage::Ram { at, .. } => {
                let shard = mirror_shard(page);
                if let Some(&(_, block, tile)) = self.mirrors[shard].get(&page) {
                    return Ok((block, tile));
                }
                let (block, tile) = self.mirror_tile()?;
                self.host.copy_to_tile(block, tile, at);
                self.mirrors[shard].insert(page, (at, block, tile));
                self.report.mirrored_pages += 1;
                Ok((block, tile))
            }
        }
    }

    /// A free tile of the mirror heap (recycled first, else CPU-mapped card memory made on first need).
    fn mirror_tile(&mut self) -> Result<(BlockId, u32), MemError> {
        if let Some(t) = self.mirror_free.pop() {
            return Ok(t);
        }
        match &mut self.mirror_heap {
            Some((b, next, total)) if *next < *total => {
                *next += 1;
                Ok((*b, *next - 1))
            }
            _ => {
                let h = self.host.page_heap(self.page_heap_tiles, true)?;
                self.cpu_base.insert(h.id, h.at);
                self.mirror_heap = Some((h.id, 1, self.page_heap_tiles));
                self.report.mirror_heap_bytes += h.bytes;
                Ok((h.id, 0))
            }
        }
    }

    /// At a submission: copies again the mirror tiles of pages whose PC memory the CPU wrote since the last time
    /// (`written(pc_address)`, from the write watch of that memory). Returns how many.
    pub fn refresh_mirrors(&mut self, written: impl Fn(u64) -> bool) -> u64 {
        let dirty = std::mem::take(&mut self.dirty);
        let due: Vec<(u64, BlockId, u32)> = self
            .mirrors
            .iter()
            .flat_map(|shard| shard.iter())
            .filter(|&(page, &(at, _, _))| dirty.contains(page) || written(at))
            .map(|(_, &m)| m)
            .collect();
        for &(at, block, tile) in &due {
            self.host.copy_to_tile(block, tile, at);
        }
        self.report.mirror_refreshes += due.len() as u64;
        due.len() as u64
    }

    /// Fast O(dirty) submission-time refresh: copies only mirrored pages explicitly marked dirty (e.g. DirectStorage
    /// `write_physical` writes into pages that were already mapped into `V`).
    pub fn refresh_dirty_mirrors(&mut self) -> u64 {
        if self.dirty.is_empty() {
            return 0;
        }
        let dirty = std::mem::take(&mut self.dirty);
        let mut refreshed = 0u64;
        for page in dirty {
            if let Some(&(at, block, tile)) = self.mirrors[mirror_shard(page)].get(&page) {
                self.host.copy_to_tile(block, tile, at);
                refreshed += 1;
            }
        }
        self.report.mirror_refreshes += refreshed;
        refreshed
    }

    /// Scans all mirrored pages (and drains `dirty`), calling `changed(page, pc_address)` for non-dirty entries,
    /// copies every changed page to its card mirror tile, and returns the physical page numbers refreshed.
    pub fn refresh_mirrors_returning(&mut self, mut changed: impl FnMut(u64, u64) -> bool) -> Vec<u64> {
        let dirty = std::mem::take(&mut self.dirty);
        let mut due: Vec<(u64, u64, BlockId, u32)> = Vec::new();
        for (&page, &(at, block, tile)) in self.mirrors.iter().flat_map(|shard| shard.iter()) {
            if dirty.contains(&page) || changed(page, at) {
                due.push((page, at, block, tile));
            }
        }
        for &(_, at, block, tile) in &due {
            self.host.copy_to_tile(block, tile, at);
        }
        self.report.mirror_refreshes += due.len() as u64;
        due.into_iter().map(|(p, ..)| p).collect()
    }

    /// Collects either a single mirror shard or every shard, and includes every explicitly dirty page.
    /// A sparse sweep visits only its chosen shard and the dirty set under the read lock.
    pub fn collect_mirrors_slice(&self, shard: Option<usize>) -> Vec<(u64, u64, BlockId, u32, bool)> {
        let count = shard.map_or(self.report.mirrored_pages as usize, |i| self.mirrors[i].len() + self.dirty.len());
        let mut out = Vec::with_capacity(count);
        for (index, entries) in self.mirrors.iter().enumerate() {
            if shard.is_none_or(|i| i == index) {
                out.extend(entries.iter().map(|(&page, &(at, block, tile))| {
                    (page, at, block, tile, self.dirty.contains(&page))
                }));
            }
        }
        if let Some(index) = shard {
            for &page in &self.dirty {
                let bucket = mirror_shard(page);
                if bucket != index
                    && let Some(&(at, block, tile)) = self.mirrors[bucket].get(&page)
                {
                    out.push((page, at, block, tile, true));
                }
            }
        }
        out
    }

    /// Copies the given mirrored pages to their card tiles and removes them from `self.dirty`.
    pub fn copy_mirror_tiles(&mut self, due: &[(u64, u64, BlockId, u32)]) -> Vec<u64> {
        let mut refreshed = Vec::with_capacity(due.len());
        for &(page, at, block, tile) in due {
            // Re-check that the mirror still exists in case the page was unmapped between read and write locks.
            if self.mirrors[mirror_shard(page)].get(&page) == Some(&(at, block, tile)) {
                self.dirty.remove(&page);
                self.host.copy_to_tile(block, tile, at);
                refreshed.push(page);
            }
        }
        self.report.mirror_refreshes += refreshed.len() as u64;
        refreshed
    }

    /// Refreshes only the mirrored pages in `pages` (if present in `self.mirrors`), copying each page's current
    /// CPU RAM contents to its card mirror tile immediately. O(`pages.len()`).
    pub fn refresh_mirrors_for_pages(&mut self, pages: &[u64]) -> u64 {
        if self.report.mirrored_pages == 0 || pages.is_empty() {
            return 0;
        }
        let mut count = 0u64;
        for &page in pages {
            if let Some(&(at, block, tile)) = self.mirrors[mirror_shard(page)].get(&page) {
                self.dirty.remove(&page);
                self.host.copy_to_tile(block, tile, at);
                count += 1;
            }
        }
        self.report.mirror_refreshes += count;
        count
    }

    /// Whether any page in `pages` is backed by a CPU-RAM mirror (`MirroredForGpu`).
    pub fn has_mirrored_page(&self, pages: &[u64]) -> bool {
        self.report.mirrored_pages != 0 && pages.iter().any(|p| self.mirrors[mirror_shard(*p)].contains_key(p))
    }

    /// Looks up the current mirror entry `(cpu_pool_va, block, tile, is_dirty)` for physical page `page`.
    pub fn mirror_info(&self, page: u64) -> Option<(u64, BlockId, u32, bool)> {
        let &(at, block, tile) = self.mirrors[mirror_shard(page)].get(&page)?;
        Some((at, block, tile, self.dirty.contains(&page)))
    }

    /// Revalidates each `(idx, page, at, block, tile)` tuple against `self.mirrors`, clears `dirty`, and invokes
    /// `copy` to copy and hash the page in a single pass. Entries whose mapping changed are skipped.
    pub fn copy_validated_mirrors<T>(
        &mut self,
        due: &[(usize, u64, u64, BlockId, u32)],
        mut copy: impl FnMut(&mut H, BlockId, u32, u64) -> T,
    ) -> Vec<(usize, u64, T)> {
        let mut out = Vec::with_capacity(due.len());
        for &(idx, page, at, block, tile) in due {
            if self.mirrors[mirror_shard(page)].get(&page) == Some(&(at, block, tile)) {
                self.dirty.remove(&page);
                let res = copy(&mut self.host, block, tile, at);
                out.push((idx, page, res));
            }
        }
        self.report.mirror_refreshes += out.len() as u64;
        out
    }

    /// Where the CPU sees physical page `page`, giving it storage (a tile of the page heap) if it has none yet.
    /// `NotOnCard` for a page whose card tile the CPU does not map (a page heap made without a CPU view).
    pub fn page_cpu(&mut self, page: u64) -> Result<u64, MemError> {
        let s = *self.pages.get(&page).ok_or(MemError::BadPage(page))?;
        let (block, tile) = match s {
            Storage::Tile { cpu_at: Some(at), .. } => return Ok(at),
            Storage::Ram { at, .. } => return Ok(at),
            Storage::Tile { block, tile, cpu_at: None } => (block, tile),
            Storage::Nowhere => {
                let (block, tile) = self.page_tile()?;
                self.report.pages_on_card_tiles += 1;
                self.pages.insert(page, Storage::Tile { block, tile, cpu_at: None });
                (block, tile)
            }
        };
        self.cpu_base.get(&block).map(|b| b + u64::from(tile) * PAGE).ok_or(MemError::NotOnCard(page))
    }

    /// DirectStorage into physical pages: `data` from byte `offset` of `pages[0]` on. A page in PC memory with a card
    /// mirror is copied again at the next submission.
    pub fn write_physical(&mut self, pages: &[u64], offset: u64, data: &[u8]) -> Result<(), MemError> {
        let (mut i, mut within, mut done) = ((offset / PAGE) as usize, offset % PAGE, 0usize);
        while done < data.len() {
            let page = *pages.get(i).ok_or(MemError::BadPage(0))?;
            let at = self.page_cpu(page)?;
            let n = ((PAGE - within) as usize).min(data.len() - done);
            self.host.write(at + within, &data[done..done + n]);
            if self.mirrors[mirror_shard(page)].contains_key(&page) {
                self.dirty.insert(page);
            }
            done += n;
            i += 1;
            within = 0;
        }
        Ok(())
    }

    /// The physical page the title's address `va` shows (CPU-mapped or GPU-reserved `V`; None if unmapped).
    pub fn page_at(&self, va: u64) -> Option<u64> {
        let key = va & !(PAGE - 1);
        self.by_cpu.get(&key).or_else(|| self.by_gpu.get(&key)).copied()
    }

    /// Records (or clears) the physical page mapped at GPU-only reserved address `va` (used by `CopyPageMappingsBatchX`).
    pub fn set_gpu_page(&mut self, va: u64, page: Option<u64>) {
        let key = va & !(PAGE - 1);
        match page {
            Some(p) => {
                self.by_gpu.insert(key, p);
            }
            None => {
                self.by_gpu.remove(&key);
            }
        }
        self.mapping_epoch = self.mapping_epoch.wrapping_add(1);
    }

    /// The tile behind a CPU address of a mapped page (CopyPageMappingsX: pool page k = pool start + k pages).
    pub fn tile_at(&self, va: u64) -> Option<(BlockId, u32)> {
        let r = self.region(va)?;
        match r.backing {
            Backing::CardMapped => Some((r.block, ((va - r.start + r.offset) / PAGE) as u32)),
            _ => None,
        }
    }

    /// The card tile the GPU reads for the page the CPU sees at `va` (a CopyPageMappingsX pool page): the arena tile of
    /// card memory the CPU maps, or the mirror tile of a page in PC memory (made and filled on first need).
    pub fn gpu_tile_for_cpu(&mut self, va: u64) -> Result<(BlockId, u32), MemError> {
        let va = va & !(PAGE - 1);
        if let Some(t) = self.tile_at(va) {
            return Ok(t);
        }
        let page = *self.by_cpu.get(&va).ok_or(MemError::NotReserved(va))?;
        self.tile_of(page, None)
    }

    /// Where the GPU reads title address `va`: the host resource (the region's block) and the offset in it, and how
    /// many bytes of the region are left from there (a root view has no size; the caller cuts at `room`).
    pub fn gpu_address(&self, va: u64) -> Result<GpuView, MemError> {
        let r = self.region(va).ok_or(MemError::NotReserved(va))?;
        let offset = match r.backing {
            Backing::CardMapped => va - r.start + r.offset,
            Backing::CardReserved => va - r.start,
            Backing::Plain | Backing::Tracked => match r.card {
                Some(card) => return Ok(GpuView { at: HostAddress { resource: card, offset: va - r.start }, room: r.start + r.len - va }),
                None => return Err(MemError::NotOnCard(va)),
            },
        };
        Ok(GpuView { at: HostAddress { resource: r.block, offset }, room: r.start + r.len - va })
    }

    /// The reserved block and tile behind a GPU-only address (a CopyPageMappingsX destination).
    pub fn reserved_tile(&self, va: u64) -> Result<(BlockId, u32), MemError> {
        let r = self.region(va).ok_or(MemError::NotReserved(va))?;
        if r.backing != Backing::CardReserved {
            return Err(MemError::NotMappable(va));
        }
        Ok((r.block, ((va - r.start) / PAGE) as u32))
    }

    /// Whether `at` lies in a placeholder reservation of ours (before or between its slices).
    pub fn placeholder_at(&self, at: u64) -> bool {
        self.placeholders.range(..=at).next_back().is_some_and(|(&b, p)| at < b + p.len)
    }

    pub fn regions(&self) -> impl Iterator<Item = &Region> {
        self.regions.values()
    }
}

/// Appends a tile run, merging it into the last one when it continues it.
pub(crate) fn push_run(runs: &mut Vec<TileRun>, r: TileRun) {
    if let Some(last) = runs.last_mut()
        && last.dest + last.count == r.dest
    {
        let continues = match (last.src, r.src) {
            (None, None) => true,
            (Some((b0, t0)), Some((b1, t1))) => b0 == b1 && t0 + last.count == t1,
            _ => false,
        };
        if continues {
            last.count += r.count;
            return;
        }
    }
    runs.push(r);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Records what the nova asked of the host; addresses from counters (card memory above 4 GB, as Map gives).
    #[derive(Default)]
    pub(crate) struct Rec {
        pub(crate) next: u32,
        pub(crate) made: Vec<(&'static str, HostBlock)>,
        pub(crate) released: Vec<BlockId>,
        pub(crate) tiles: Vec<(BlockId, Vec<TileRun>)>,
        pub(crate) copies: Vec<(BlockId, u32, u64)>,
        pub(crate) next_card: u64,
        /// Everything in queue order (for the queue's tests).
        pub(crate) log: Vec<String>,
    }
    impl Rec {
        fn make(&mut self, what: &'static str, at: Option<u64>, bytes: u64) -> HostBlock {
            self.next += 1;
            let at = at.unwrap_or_else(|| {
                let a = 0x2_0000_0000 + self.next_card;
                self.next_card += bytes.next_multiple_of(1 << 30);
                a
            });
            let b = HostBlock { id: BlockId(self.next), at, bytes };
            self.made.push((what, b));
            b
        }
    }
    impl Host for Rec {
        fn card_mapped(&mut self, bytes: u64, _low: bool) -> Result<HostBlock, HostError> {
            Ok(self.make("card_mapped", None, bytes))
        }
        fn card_reserved(&mut self, at: Option<u64>, bytes: u64) -> Result<HostBlock, HostError> {
            Ok(self.make("card_reserved", at, bytes))
        }
        fn page_heap(&mut self, tiles: u32, _cpu: bool) -> Result<HostBlock, HostError> {
            Ok(self.make("page_heap", None, u64::from(tiles) * PAGE))
        }
        fn ram(&mut self, at: Option<u64>, bytes: u64, _low: bool) -> Result<HostBlock, HostError> {
            Ok(self.make("ram", at, bytes))
        }
        fn ram_pool(&mut self, pages: u32) -> Result<HostBlock, HostError> {
            Ok(self.make("ram_pool", None, u64::from(pages) * PAGE))
        }
        fn show_ram(&mut self, pool: BlockId, slot: u32, at: u64) -> Result<(), HostError> {
            self.log.push(format!("show {}:{} at {at:#x}", pool.0, slot));
            Ok(())
        }
        fn hide_ram(&mut self, at: u64) {
            self.log.push(format!("hide {at:#x}"));
        }
        fn release(&mut self, block: BlockId) {
            self.released.push(block);
        }
        fn map_tiles(&mut self, reserved: BlockId, runs: &[TileRun]) {
            self.log.push(format!("map {} x{}", reserved.0, runs.len()));
            self.tiles.push((reserved, runs.to_vec()));
        }
        fn write(&mut self, at: u64, data: &[u8]) {
            self.log.push(format!("write {at:#x} {}", data.len()));
        }
        fn copy_to_tile(&mut self, block: BlockId, tile: u32, from: u64) {
            self.log.push(format!("copy {}:{}", block.0, tile));
            self.copies.push((block, tile, from));
        }
    }

    const MB: u64 = 1 << 20;

    /// The title's 32-bit heap setup sequence: one 32-bit placeholder, four splits, five slices, one page allocation, five maps.
    fn the_32_bit_heap(x: &mut XMem<Rec>) -> (u64, [u64; 5], [u64; 5]) {
        let sizes = [10 * MB, MB, 27 * MB, 100 * MB, 47 * MB];
        let total: u64 = sizes.iter().sum();
        let base = x.virtual_alloc(0, total, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, XMEM_GRAPHICS_32BIT_ADDRESS, 0).unwrap();
        let mut starts = [0u64; 5];
        let mut at = base;
        for (i, s) in sizes.iter().enumerate() {
            starts[i] = at;
            if i < 4 {
                x.virtual_free(at, *s, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER).unwrap();
            }
            at += s;
        }
        let protects = [0x1004, 0x1404, 0x8404, 0x2404, 0x2004];
        for i in 0..5 {
            let got = x
                .virtual_alloc(starts[i], sizes[i], MEM_64K_PAGES | MEM_REPLACE_PLACEHOLDER | MEM_RESERVE, 0x27, protects[i])
                .unwrap();
            assert_eq!(got, starts[i]);
        }
        let pages = x.allocate_physical_pages(total / PAGE);
        // Mapped in the title's order: D, E, A, B, C.
        let mut k = 0usize;
        for i in [3, 4, 0, 1, 2] {
            let n = sizes[i] / PAGE;
            x.map_physical_pages(starts[i], n, Some(&pages[k..k + n as usize])).unwrap();
            k += n as usize;
        }
        (base, starts, sizes)
    }

    #[test]
    fn the_32_bit_heap_is_one_card_arena() {
        let mut x = XMem::new(Rec::default());
        let (base, starts, sizes) = the_32_bit_heap(&mut x);
        let card: Vec<_> = x.host.made.iter().filter(|m| m.0 == "card_mapped").copied().collect();
        assert_eq!(card.len(), 1, "one GPU upload heap for the whole placeholder");
        assert_eq!(card[0].1.bytes, sizes.iter().sum::<u64>());
        assert!(base >= 1 << 32, "the recording host gives card memory above 4 GB, like Map");
        assert_eq!(x.report.low_asked_high_given, 1);
        // A and E are cached garlic: in the arena, with the compromise noted; B, C, D are WC: no compromise.
        let c: Vec<_> = starts.iter().map(|s| x.region(*s).unwrap().compromise).collect();
        assert_eq!(c, [Some(Compromise::CpuReadsCrossBus), None, None, None, Some(Compromise::CpuReadsCrossBus)]);
        assert!(x.regions().all(|r| r.backing == Backing::CardMapped));
        // No tile mappings: the arena already is the memory; every page's storage is its arena tile.
        assert!(x.host.tiles.is_empty());
        assert_eq!(x.report.pages_on_card_tiles, sizes.iter().sum::<u64>() / PAGE);
        assert_eq!(x.tile_at(starts[2] + 3 * PAGE), Some((card[0].1.id, ((starts[2] - base) / PAGE + 3) as u32)));
        // Released slice by slice (the title's teardown): the arena goes with the last.
        for s in starts {
            x.virtual_free(s, 0, MEM_RELEASE).unwrap();
        }
        assert_eq!(x.host.released, vec![card[0].1.id]);
    }

    #[test]
    fn pages_first_shown_in_the_v_get_page_heap_tiles() {
        let mut x = XMem::new(Rec::default());
        let v = x.virtual_alloc(0x5_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        assert_eq!(v, 0x5_0000_0000);
        assert_eq!(x.region(v).unwrap().backing, Backing::CardReserved);
        let pages = x.allocate_physical_pages(4);
        x.map_physical_pages(v + 10 * PAGE, 4, Some(&pages)).unwrap();
        let heap = x.host.made.iter().find(|m| m.0 == "page_heap").unwrap().1.id;
        let reserved = x.host.made.iter().find(|m| m.0 == "card_reserved").unwrap().1.id;
        assert_eq!(x.host.tiles, vec![(reserved, vec![TileRun { dest: 10, count: 4, src: Some((heap, 0)) }])]);
        // Unmapped again: one NULL run.
        x.map_physical_pages(v + 10 * PAGE, 2, None).unwrap();
        assert_eq!(x.host.tiles[1].1, vec![TileRun { dest: 10, count: 2, src: None }]);
        // Mapped elsewhere in the V: the same tiles (no new storage).
        x.map_physical_pages(v + 100 * PAGE, 2, Some(&pages[..2])).unwrap();
        assert_eq!(x.host.tiles[2].1, vec![TileRun { dest: 100, count: 2, src: Some((heap, 0)) }]);
        assert_eq!(x.host.made.iter().filter(|m| m.0 == "page_heap").count(), 1);
    }

    #[test]
    fn a_cpu_written_page_shown_in_the_v_maps_its_arena_tile() {
        // The texture case (the streaming case): the CPU writes the page through the 32-bit heap, the GPU reads it through V.
        let mut x = XMem::new(Rec::default());
        let (_, starts, _) = the_32_bit_heap(&mut x);
        let v = x.virtual_alloc(0x5_0000_0000, 1 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let (arena, tile) = x.tile_at(starts[1]).unwrap();
        let Some(Storage::Tile { cpu_at: Some(_), .. }) = x.pages.iter().find_map(|(_, s)| match s {
            Storage::Tile { block, tile: t, .. } if *block == arena && *t == tile => Some(*s),
            _ => None,
        }) else {
            panic!("slice B's first page has its arena tile as storage")
        };
        let page = *x.pages.iter().find(|(_, s)| matches!(s, Storage::Tile { tile: t, .. } if *t == tile)).unwrap().0;
        x.map_physical_pages(v, 1, Some(&[page])).unwrap();
        let (_, runs) = x.host.tiles.last().unwrap();
        assert_eq!(runs, &vec![TileRun { dest: 0, count: 1, src: Some((arena, tile)) }]);
        assert_eq!(x.report.tiles_from_cpu_mapped, 1);
    }

    #[test]
    fn a_second_cpu_address_for_a_card_page_is_refused() {
        let mut x = XMem::new(Rec::default());
        let (_, starts, _) = the_32_bit_heap(&mut x);
        let page = *x
            .pages
            .iter()
            .find(|(_, s)| matches!(s, Storage::Tile { cpu_at: Some(c), .. } if *c == starts[2]))
            .unwrap()
            .0;
        let other = x.virtual_alloc(0, MB, MEM_RESERVE | MEM_COMMIT, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        assert_eq!(
            x.map_physical_pages(other, 1, Some(&[page])),
            Err(MemError::CpuAlias { page, first: starts[2], second: other })
        );
    }

    #[test]
    fn the_c_window_lives_in_pc_memory_with_mirror_tiles_for_the_v() {
        let mut x = XMem::new(Rec::default());
        // C: 16 GB, CPU-written (garlic RW), mappable; V: GPU only.
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        // (V away from C: the recording host puts C at 0x2_0000_0000 for 16 GB.)
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let rc = x.region(c).unwrap().clone();
        assert_eq!((rc.backing, rc.compromise), (Backing::Tracked, Some(Compromise::MirroredForGpu)));
        assert!(x.host.made.iter().any(|m| m.0 == "ram" && m.1.bytes == 16 << 30));
        // The title writes three pages through C, then maps them into V (texture streaming).
        let pages = x.allocate_physical_pages(3);
        x.map_physical_pages(c + 7 * PAGE, 3, Some(&pages)).unwrap();
        x.map_physical_pages(v, 3, Some(&pages)).unwrap();
        let mirror = x.host.made.iter().find(|m| m.0 == "page_heap").unwrap().1.id;
        // The pages' bytes are pool pages 0..3 (C shows them); mirrors are copied from where the host sees the pool.
        let pool = x.host.made.iter().find(|m| m.0 == "ram_pool").unwrap().1;
        assert_eq!(x.host.copies, vec![(mirror, 0, pool.at), (mirror, 1, pool.at + PAGE), (mirror, 2, pool.at + 2 * PAGE)]);
        assert_eq!(x.host.tiles.last().unwrap().1, vec![TileRun { dest: 0, count: 3, src: Some((mirror, 0)) }]);
        assert_eq!(x.report.mirrored_pages, 3);
        // Mapped again elsewhere in V: the same mirror tiles, no copy.
        x.map_physical_pages(v + 50 * PAGE, 1, Some(&pages[1..2])).unwrap();
        assert_eq!(x.host.copies.len(), 3);
        // The CPU rewrites the middle page: only its mirror is copied again at the next submission.
        let again = x.refresh_mirrors(|at| at == pool.at + PAGE);
        assert_eq!(again, 1);
        assert_eq!(x.host.copies.last(), Some(&(mirror, 1, pool.at + PAGE)));
        // Small mappable WC reservations still live in card memory the CPU maps.
        let small = x.virtual_alloc(0, 64 * MB, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        assert_eq!(x.region(small).unwrap().backing, Backing::CardMapped);
    }

    #[test]
    fn a_reservation_over_another_is_refused_and_a_commit_inside_is_not() {
        let mut x = XMem::new(Rec::default());
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        assert_eq!(x.virtual_alloc(c + (5 << 30), 1 << 30, MEM_RESERVE, XMEM_GRAPHICS, 0x801), Err(MemError::AlreadyReserved(c + (5 << 30))));
        assert_eq!(x.virtual_alloc(c - (1 << 30), 2 << 30, MEM_RESERVE, XMEM_GRAPHICS, 0x801), Err(MemError::AlreadyReserved(c - (1 << 30))));
        assert_eq!(x.virtual_alloc(c + PAGE, PAGE, MEM_COMMIT, XMEM_GRAPHICS, 0x2404), Ok(c + PAGE));
    }

    /// (Local.) A mirrored window's pages show on the card at its own offsets, through their mirror tiles.
    #[test]
    fn a_mirrored_window_has_a_card_twin_of_mirror_tiles() {
        let mut x = XMem::new(Rec::default());
        let c = x.virtual_alloc(0, 2 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let r = x.region(c).unwrap().clone();
        assert_eq!((r.backing, r.compromise), (Backing::Tracked, Some(Compromise::MirroredForGpu)));
        let card = r.card.expect("a card twin");
        let p = x.allocate_physical_pages(1);
        x.map_physical_pages(c + 3 * PAGE, 1, Some(&p)).unwrap();
        assert_eq!(x.report.mirrored_pages, 1);
        let g = x.gpu_address(c + 3 * PAGE + 16).unwrap();
        assert_eq!((g.at.resource, g.at.offset), (card, 3 * PAGE + 16));
        // Unmapping takes the tile away again.
        x.map_physical_pages(c + 3 * PAGE, 1, None).unwrap();
        assert!(x.host.log.last().unwrap().starts_with("map "));
    }

    #[test]
    fn sparse_mirror_scan_keeps_page_phases_and_includes_dirty_pages_once() {
        let mut x = XMem::new(Rec::default());
        x.card_twins = true;
        let c = x.virtual_alloc(0, 2 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let pages = x.allocate_physical_pages(8);
        x.map_physical_pages(c, 8, Some(&pages)).unwrap();
        let heap_bytes = x.report.mirror_heap_bytes;
        assert_eq!(heap_bytes, u64::from(x.page_heap_tiles) * PAGE);

        let dirty = pages[5];
        x.write_physical(&[dirty], 0, &[42]).unwrap();
        for shard in 0..MIRROR_SCAN_SHARDS {
            let candidates = x.collect_mirrors_slice(Some(shard));
            let mut observed = candidates.iter().map(|entry| (entry.0, entry.4)).collect::<Vec<_>>();
            observed.sort_unstable();
            let expected = pages.iter().copied()
                .filter(|&page| mirror_shard(page) == shard || page == dirty)
                .map(|page| (page, page == dirty))
                .collect::<Vec<_>>();
            assert_eq!(observed, expected);
        }

        let retired = pages[0];
        let keep = pages[4];
        let phase = mirror_shard(keep);
        x.map_physical_pages(c, 1, None).unwrap();
        x.free_physical_pages(&[retired]);
        let replacement = x.allocate_physical_pages(1);
        x.map_physical_pages(c, 1, Some(&replacement)).unwrap();
        let candidates = x.collect_mirrors_slice(Some(phase));
        assert!(candidates.iter().any(|entry| entry.0 == keep));
        assert!(!x.collect_mirrors_slice(None).iter().any(|entry| entry.0 == retired));
        assert_eq!(x.report.mirror_heap_bytes, heap_bytes);
        assert_eq!(x.report.mirrored_pages, 8);
    }

    #[test]
    fn directstorage_writes_pages_wherever_they_live() {
        let mut x = XMem::new(Rec::default());
        x.page_heap_cpu_view = true;
        x.card_twins = false;
        let pool = x.virtual_alloc(0, 64 * MB, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let p = x.allocate_physical_pages(4);
        x.map_physical_pages(pool, 1, Some(&p[0..1])).unwrap();
        x.map_physical_pages(c, 1, Some(&p[1..2])).unwrap();
        x.map_physical_pages(v, 1, Some(&p[2..3])).unwrap(); // first shown in the V: a page heap tile
        x.map_physical_pages(v + PAGE, 1, Some(&p[1..2])).unwrap(); // C's page in the V: a mirror
        x.host.log.clear();
        // One write over three pages and the start of a fourth never mapped yet.
        let data = vec![7u8; (3 * PAGE + 100) as usize];
        x.write_physical(&p, 0, &data).unwrap();
        let heap = x.host.made.iter().find(|m| m.0 == "page_heap").unwrap().1;
        let ram = x.host.made.iter().find(|m| m.0 == "ram_pool").unwrap().1;
        let log = &x.host.log;
        assert_eq!(log[0], format!("write {pool:#x} 65536"));
        assert_eq!(log[1], format!("write {:#x} 65536", ram.at));
        assert_eq!(log[2], format!("write {:#x} 65536", heap.at));
        assert_eq!(log[3], format!("write {:#x} 100", heap.at + PAGE));
        // The mirrored page goes up again at the next submission, without the write watch.
        assert_eq!(x.refresh_mirrors(|_| false), 1);
        assert_eq!(x.refresh_mirrors(|_| false), 0);
    }

    #[test]
    fn the_cpu_reaches_what_it_maps_and_nothing_gpu_only() {
        let mut x = XMem::new(Rec::default());
        let v = x.virtual_alloc(0x20_0000_0000, 1 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_CPU | XMEM_MAPPABLE, 0x4).unwrap();
        let pool = x.virtual_alloc(0, 64 * MB, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let p = x.allocate_physical_pages(1);
        x.map_physical_pages(c + PAGE, 1, Some(&p)).unwrap();
        assert!(!x.cpu_reaches(v + 8, 8), "GPU-only");
        assert!(x.cpu_reaches(c + PAGE + 100, 8), "a shown page");
        assert!(!x.cpu_reaches(c + PAGE - 4, 8), "runs into an empty page");
        assert!(x.cpu_reaches(pool, 64), "card memory the CPU maps");
        assert!(x.cpu_reaches(0x1000, 8), "not the nova's");
    }

    #[test]
    fn page_numbers_are_console_frames() {
        let mut x = XMem::new(Rec::default());
        let p = x.allocate_physical_pages(3);
        assert_eq!(p, vec![0x10_0000, 0x10_0010, 0x10_0020]);
        x.free_physical_pages(&p[1..2]);
        assert_eq!(x.allocate_physical_pages(1), vec![0x10_0030], "fresh numbers first");
    }

    #[test]
    fn the_cpu_window_shows_the_graphics_windows_pages_too() {
        // A run of 2026-11-29: a 3977 MB graphics window (Tracked) gets 63632 pages, then
        // the title's 16 GB CPU window (Plain) shows the same pages one by one.
        let mut x = XMem::new(Rec::default());
        let cpu = x.virtual_alloc(0, 16 << 30, MEM_64K_PAGES | MEM_RESERVE, XMEM_CPU | XMEM_MAPPABLE, 0x4).unwrap();
        let gfx = x.virtual_alloc(0, 3977 * MB, MEM_64K_PAGES | MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2004).unwrap();
        assert_eq!(x.region(cpu).unwrap().backing, Backing::Plain);
        assert_eq!(x.region(gfx).unwrap().backing, Backing::Tracked);
        let p = x.allocate_physical_pages(32);
        x.map_physical_pages(gfx, 32, Some(&p)).unwrap();
        for k in 0..32u64 {
            x.map_physical_pages(cpu + k * PAGE, 1, Some(&p[k as usize..k as usize + 1])).unwrap();
        }
        let pools: Vec<_> = x.host.made.iter().filter(|m| m.0 == "ram_pool").collect();
        assert_eq!(pools.len(), 1, "one pool, the same slot behind both addresses");
        let id = pools[0].1.id.0;
        assert!(x.host.log.contains(&format!("show {id}:5 at {:#x}", gfx + 5 * PAGE)));
        assert!(x.host.log.contains(&format!("show {id}:5 at {:#x}", cpu + 5 * PAGE)));
        // Remapping an address takes the old view away first; mapping the same page again does nothing.
        x.host.log.clear();
        x.map_physical_pages(cpu, 1, Some(&p[0..1])).unwrap();
        assert!(x.host.log.is_empty());
        x.map_physical_pages(cpu, 1, Some(&p[1..2])).unwrap();
        assert_eq!(x.host.log, vec![format!("hide {cpu:#x}"), format!("show {id}:1 at {cpu:#x}")]);
        // Unmap (no pages, or page 0) and release: the views go, the pages keep their bytes.
        x.map_physical_pages(cpu + PAGE, 1, None).unwrap();
        x.map_physical_pages(cpu + 2 * PAGE, 1, Some(&[0])).unwrap();
        x.host.log.clear();
        x.virtual_free(cpu, 0, MEM_RELEASE).unwrap();
        assert_eq!(x.host.log.len(), 30, "the 30 pages still shown in the CPU window");
        assert!(matches!(x.storage(p[3]), Some(Storage::Ram { slot: 3, .. })));
    }

    #[test]
    fn runs_merge_only_when_both_sides_continue() {
        let mut runs = Vec::new();
        push_run(&mut runs, TileRun { dest: 0, count: 1, src: Some((BlockId(1), 5)) });
        push_run(&mut runs, TileRun { dest: 1, count: 1, src: Some((BlockId(1), 6)) });
        push_run(&mut runs, TileRun { dest: 2, count: 1, src: Some((BlockId(1), 9)) });
        push_run(&mut runs, TileRun { dest: 3, count: 1, src: None });
        push_run(&mut runs, TileRun { dest: 4, count: 1, src: None });
        assert_eq!(
            runs,
            vec![
                TileRun { dest: 0, count: 2, src: Some((BlockId(1), 5)) },
                TileRun { dest: 2, count: 1, src: Some((BlockId(1), 9)) },
                TileRun { dest: 3, count: 2, src: None },
            ]
        );
    }

    #[test]
    fn mapping_epoch_advances_on_map_remap_and_free() {
        let mut x = XMem::new(Rec::default());
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let pages = x.allocate_physical_pages(4);
        let e0 = x.mapping_epoch();
        x.map_physical_pages(c, 3, Some(&pages[..3])).unwrap();
        let e1 = x.mapping_epoch();
        assert!(e1 > e0);
        x.map_physical_pages(v, 3, Some(&pages[..3])).unwrap();
        let e2 = x.mapping_epoch();
        assert!(e2 > e1);
        // Middle-page replacement advances epoch without unmapping the base address.
        x.map_physical_pages(v + PAGE, 1, Some(&pages[3..4])).unwrap();
        let e3 = x.mapping_epoch();
        assert!(e3 > e2);
        // Queue CopyPageMappingsBatchX GPU page update advances epoch.
        x.set_gpu_page(v + PAGE, None);
        let e4 = x.mapping_epoch();
        assert!(e4 > e3);
        // Freeing a physical page advances epoch.
        x.free_physical_pages(&pages[3..4]);
        let e5 = x.mapping_epoch();
        assert!(e5 > e4);
    }

    #[test]
    fn copy_validated_mirrors_rejects_stale_and_clears_dirty() {
        let mut x = XMem::new(Rec::default());
        x.card_twins = false;
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let p = x.allocate_physical_pages(2);
        x.map_physical_pages(c, 2, Some(&p)).unwrap();
        x.map_physical_pages(v, 2, Some(&p)).unwrap();
        // Mark page 0 dirty via DirectStorage write_physical.
        x.write_physical(&p[0..1], 0, &[1, 2, 3, 4]).unwrap();
        let (at0, blk0, tile0, dirty0) = x.mirror_info(p[0]).unwrap();
        let (at1, blk1, tile1, dirty1) = x.mirror_info(p[1]).unwrap();
        assert!(dirty0);
        assert!(!dirty1);
        // Free page 1 before copy_validated_mirrors runs: its stale tuple must be skipped.
        x.free_physical_pages(&p[1..2]);
        let copied = x.copy_validated_mirrors(&[(0, p[0], at0, blk0, tile0), (1, p[1], at1, blk1, tile1)], |_, b, t, a| (b, t, a));
        assert_eq!(copied, vec![(0, p[0], (blk0, tile0, at0))]);
        assert!(!x.mirror_info(p[0]).unwrap().3, "dirty flag cleared after validated copy");
        assert!(x.mirror_info(p[1]).is_none());
    }
}
