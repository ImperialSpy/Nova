//! Heaps and resources. A resource is an address (GPU addresses are CPU addresses, as on the console): committed ones
//! get memory of their own (the backend's: the title's allocator on Windows), placed ones a range of a heap, and the
//! console's CreatePlacedResourceX one at an address the title names. Textures take their console layout's size
//! (AMD tiling, victory-formats): the title keeps these sizes in its texture tables, and its streaming asserts when
//! they disagree. Stage 1: memory only (host textures come with the host).

use std::ffi::c_void;
use std::sync::Mutex;

use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};

use crate::object::{child_table, hand_out, Iid, Object, Table, This, E_INVALIDARG, HEAP, HRESULT, RESOURCE, S_OK};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HeapProperties {
    pub kind: u32,
    pub cpu_pages: u32,
    pub pool: u32,
    pub creation_nodes: u32,
    pub visible_nodes: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HeapDesc {
    pub size: u64,
    pub properties: HeapProperties,
    pub alignment: u64,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ResourceDesc {
    pub dimension: u32,
    pub alignment: u64,
    pub width: u64,
    pub height: u32,
    pub depth_or_array_size: u16,
    pub mip_levels: u16,
    pub format: u32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub layout: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationInfo {
    pub size: u64,
    pub alignment: u64,
}

#[repr(C)]
pub struct ResourceDesc1 {
    pub desc: ResourceDesc,
    pub mip_region: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AllocationInfo1 {
    pub offset: u64,
    pub alignment: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedFootprint {
    pub offset: u64,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub row_pitch: u32,
}

const _: () = assert!(size_of::<HeapProperties>() == 20);
const _: () = assert!(size_of::<HeapDesc>() == 48);
const _: () = assert!(size_of::<ResourceDesc>() == 56);
const _: () = assert!(size_of::<ResourceDesc1>() == 72);
const _: () = assert!(size_of::<PlacedFootprint>() == 32);

pub const BUFFER: u32 = 1;
const TEXTURE_1D: u32 = 2;
const TEXTURE_2D: u32 = 3;
const TEXTURE_3D: u32 = 4;
const KIB_64: u64 = 64 << 10;

/// Bytes per element and the block size of a DXGI format (block-compressed formats: 4x4).
pub fn element(format: u32) -> Option<(u64, u64)> {
    Some(match format {
        1..=4 => (16, 1),
        5..=8 => (12, 1),
        9..=22 => (8, 1),
        23..=47 | 67 | 87..=93 | 116 | 117 | 189 | 191 => (4, 1),
        118..=120 => (3, 1),
        48..=59 | 68 | 69 | 85 | 86 | 115 => (2, 1),
        60..=65 | 190 => (1, 1),
        70..=72 | 79..=81 => (8, 4),
        73..=78 | 82..=84 | 94..=99 => (16, 4),
        _ => return None,
    })
}

/// A texture's console layout: the description's layout field is `0x100 | swizzle mode`, 1 linear, 0 the layout
/// library's pick (render targets and depth 64 KiB modes, others 4 KiB).
pub fn texture_layout(desc: &ResourceDesc) -> Option<Texture> {
    const RENDER_TARGET: u32 = 1;
    const DEPTH: u32 = 2;
    let dimension = match desc.dimension {
        TEXTURE_1D => Dimension::Tex1d,
        TEXTURE_2D => Dimension::Tex2d,
        TEXTURE_3D => Dimension::Tex3d,
        _ => return None,
    };
    let swizzle = match desc.layout {
        0 if dimension == Dimension::Tex1d => Swizzle::LINEAR,
        0 if desc.flags & DEPTH != 0 => Swizzle::SW_64KB_Z_X,
        0 if desc.flags & RENDER_TARGET != 0 => Swizzle::SW_64KB_R_X,
        0 => Swizzle::SW_4KB_S,
        1 => Swizzle::LINEAR,
        l if l & !0xff == 0x100 => Swizzle(l & 0xff),
        _ => return None,
    };
    Texture::new(&TextureDesc {
        dimension,
        width: u32::try_from(desc.width).ok()?,
        height: desc.height,
        depth_or_array: u32::from(desc.depth_or_array_size),
        mips: u32::from(desc.mip_levels),
        format: desc.format,
        samples: desc.sample_count.max(1),
        swizzle,
    })
    .ok()
}

fn mip_count(desc: &ResourceDesc) -> u32 {
    let depth = if desc.dimension == TEXTURE_3D { u64::from(desc.depth_or_array_size) } else { 1 };
    match desc.mip_levels {
        0 => 64 - desc.width.max(u64::from(desc.height)).max(depth).max(1).leading_zeros(),
        n => u32::from(n),
    }
}

/// Bytes and alignment a resource takes: buffers their width (64 KiB aligned), textures their console layout
/// (formats it does not know: every mip of every slice and sample packed, 64 KiB aligned).
pub fn footprint(desc: &ResourceDesc) -> Option<AllocationInfo> {
    if desc.dimension != BUFFER
        && let Some(t) = texture_layout(desc)
    {
        let alignment = desc.alignment.max(t.alignment);
        if !alignment.is_power_of_two() {
            return None;
        }
        return Some(AllocationInfo { size: t.size.checked_next_multiple_of(alignment)?, alignment });
    }
    let bytes = if desc.dimension == BUFFER {
        desc.width
    } else {
        let (element, block) = element(desc.format)?;
        let (depth, slices) = if desc.dimension == TEXTURE_3D {
            (u64::from(desc.depth_or_array_size), 1)
        } else {
            (1, u64::from(desc.depth_or_array_size))
        };
        let mut chain = 0u64;
        for mip in 0..mip_count(desc).min(64) {
            let w = (desc.width >> mip).max(1).div_ceil(block);
            let h = (u64::from(desc.height) >> mip).max(1).div_ceil(block);
            let d = (depth >> mip).max(1);
            chain = chain.checked_add(w.checked_mul(h)?.checked_mul(d)?.checked_mul(element)?)?;
        }
        chain.checked_mul(slices)?.checked_mul(u64::from(desc.sample_count.max(1)))?
    };
    if bytes == 0 {
        return None;
    }
    let alignment = desc.alignment.max(KIB_64);
    if !alignment.is_power_of_two() {
        return None;
    }
    Some(AllocationInfo { size: bytes.checked_next_multiple_of(alignment)?, alignment })
}

fn place<'a>(descs: impl Iterator<Item = &'a ResourceDesc>, mut each: impl FnMut(usize, AllocationInfo1)) -> AllocationInfo {
    let mut total = AllocationInfo { size: 0, alignment: KIB_64 };
    for (i, desc) in descs.enumerate() {
        let Some(one) = footprint(desc) else {
            each(i, AllocationInfo1 { offset: u64::MAX, alignment: 0, size: u64::MAX });
            crate::object::note(&format!("no size for a resource: {desc:?}"));
            return AllocationInfo { size: u64::MAX, alignment: 0 };
        };
        let offset = total.size.next_multiple_of(one.alignment);
        each(i, AllocationInfo1 { offset, alignment: one.alignment, size: one.size });
        total.size = offset + one.size;
        total.alignment = total.alignment.max(one.alignment);
    }
    total
}

/// Device method GetResourceAllocationInfo, the struct returned through a hidden first argument.
pub extern "system" fn allocation_info(
    out: *mut AllocationInfo,
    _: This,
    _visible: u32,
    count: u32,
    descs: *const ResourceDesc,
) -> *mut AllocationInfo {
    // SAFETY: the title passes `count` descriptions (null tolerated).
    let descs = if descs.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(descs, count as usize) } };
    // SAFETY: room for the result.
    unsafe { out.write(place(descs.iter(), |_, _| ())) };
    out
}

/// Device method GetResourceAllocationInfo2: also each resource's place.
pub extern "system" fn allocation_info2(
    out: *mut AllocationInfo,
    _: This,
    _visible: u32,
    count: u32,
    descs: *const ResourceDesc1,
    each: *mut AllocationInfo1,
) -> *mut AllocationInfo {
    // SAFETY: as above.
    let descs = if descs.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(descs, count as usize) } };
    let total = place(descs.iter().map(|d| &d.desc), |i, info| {
        if !each.is_null() {
            // SAFETY: room for `count` results.
            unsafe { each.add(i).write(info) };
        }
    });
    // SAFETY: room for the result.
    unsafe { out.write(total) };
    out
}

/// Device method GetCustomHeapProperties (hidden first argument): memory is unified and coherent, every type is in
/// pool L0; default heaps are not CPU-visible, upload and readback are write-back.
pub extern "system" fn custom_heap_properties(out: *mut HeapProperties, _: This, nodes: u32, kind: u32) -> *mut HeapProperties {
    const CUSTOM: u32 = 4;
    const NOT_AVAILABLE: u32 = 1;
    const WRITE_BACK: u32 = 3;
    let nodes = nodes.max(1);
    let cpu_pages = match kind {
        1 => NOT_AVAILABLE,
        2 | 3 => WRITE_BACK,
        _ => 0,
    };
    let p = HeapProperties { kind: CUSTOM, cpu_pages, pool: u32::from(cpu_pages != 0), creation_nodes: nodes, visible_nodes: nodes };
    // SAFETY: room for the result (null tolerated).
    if let Some(o) = unsafe { out.as_mut() } {
        *o = p;
    }
    out
}

fn subresource(desc: &ResourceDesc, index: u32) -> Option<(PlacedFootprint, u32, u64)> {
    const PITCH: u64 = 256;
    if desc.dimension == BUFFER {
        let f = PlacedFootprint {
            offset: 0,
            format: 0,
            width: u32::try_from(desc.width).ok()?,
            height: 1,
            depth: 1,
            row_pitch: u32::try_from(desc.width.next_multiple_of(PITCH)).ok()?,
        };
        return (index == 0).then_some((f, 1, desc.width));
    }
    let mips = mip_count(desc);
    let slices = if desc.dimension == TEXTURE_3D { 1 } else { u32::from(desc.depth_or_array_size).max(1) };
    let mip = index % mips;
    let plane = index / mips / slices;
    let depth_stencil = matches!(desc.format, 19..=22 | 44..=47);
    let (format, pitch_alignment) = match (depth_stencil, plane) {
        (true, 0) => (39, 512),
        (true, 1) => (60, 512),
        (false, 0) => (desc.format, PITCH),
        _ => return None,
    };
    let (element, block) = element(format)?;
    let width = (desc.width >> mip).max(1).next_multiple_of(block);
    let height = (u64::from(desc.height) >> mip).max(1).next_multiple_of(block);
    let depth = if desc.dimension == TEXTURE_3D { (u32::from(desc.depth_or_array_size) >> mip).max(1) } else { 1 };
    let row_size = width / block * element;
    let f = PlacedFootprint {
        offset: 0,
        format,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        depth,
        row_pitch: u32::try_from(row_size.next_multiple_of(pitch_alignment)).ok()?,
    };
    Some((f, u32::try_from(height / block).ok()?, row_size))
}

/// Device method GetCopyableFootprints (as on PC: rows pitched on 256 bytes, subresources placed on 512).
#[allow(clippy::too_many_arguments)]
pub extern "system" fn copyable_footprints(
    _: This,
    desc: *const ResourceDesc,
    first: u32,
    count: u32,
    base: u64,
    layouts: *mut PlacedFootprint,
    rows: *mut u32,
    row_sizes: *mut u64,
    total: *mut u64,
) {
    const PLACEMENT: u64 = 512;
    // SAFETY: the title's (null tolerated).
    let desc = unsafe { desc.as_ref() };
    let mut end = base;
    let mut known = desc.is_some();
    for i in 0..count {
        let (layout, row_count, row_size) = match desc.and_then(|d| subresource(d, first + i)) {
            Some((mut f, row_count, row_size)) => {
                f.offset = end.next_multiple_of(PLACEMENT);
                let lines = u64::from(row_count) * u64::from(f.depth);
                end = f.offset + u64::from(f.row_pitch) * lines.saturating_sub(1) + row_size;
                (f, row_count, row_size)
            }
            None => {
                known = false;
                (PlacedFootprint { offset: u64::MAX, format: 0, width: 0, height: 0, depth: 0, row_pitch: 0 }, u32::MAX, u64::MAX)
            }
        };
        let i = i as usize;
        // SAFETY: room for `count` of each that is not null.
        unsafe {
            if !layouts.is_null() {
                layouts.add(i).write(layout);
            }
            if !rows.is_null() {
                rows.add(i).write(row_count);
            }
            if !row_sizes.is_null() {
                row_sizes.add(i).write(row_size);
            }
        }
    }
    if !total.is_null() {
        // SAFETY: room for one.
        unsafe { total.write(if known { end - base } else { u64::MAX }) };
    }
}

/// A heap: memory of its own.
#[repr(C)]
pub struct Heap {
    pub object: Object,
    pub desc: HeapDesc,
    pub at: u64,
}

impl Drop for Heap {
    fn drop(&mut self) {
        crate::device::backend().free(self.at, self.desc.size, self.desc.alignment.max(KIB_64));
    }
}

/// Device method CreateHeap(desc, iid, out).
pub extern "system" fn create_heap(_: This, desc: *const HeapDesc, _iid: *const Iid, out: *mut This) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let Some(at) = crate::device::backend().alloc(desc.size, desc.alignment.max(KIB_64)) else {
        return crate::object::E_OUTOFMEMORY;
    };
    hand_out(Box::new(Heap { object: Object::new(&HEAP_FUNCTIONS), desc, at }), out)
}

extern "system" fn heap_desc(this: This, out: *mut HeapDesc) {
    if !out.is_null() {
        // SAFETY: a heap; room for a description.
        unsafe { out.write((*this.cast::<Heap>()).desc) };
    }
}

static HEAP_FUNCTIONS: Table<16> = {
    let mut f = child_table::<Heap, HEAP, 16>();
    f[8] = heap_desc as *const (); // 0x40
    Table(f)
};

/// Where a resource's bytes are.
enum Backing {
    /// Its own memory (address, size, alignment, heap type).
    Own(u64, u64, u64, u32),
    /// In a heap it holds a reference to, or in the title's memory.
    At(u64, This),
}

#[repr(C)]
pub struct Resource {
    pub object: Object,
    pub desc: ResourceDesc,
    pub heap: HeapProperties,
    pub heap_flags: u32,
    backing: Backing,
}

impl Resource {
    pub fn address(&self) -> u64 {
        match self.backing {
            Backing::Own(at, ..) | Backing::At(at, _) => at,
        }
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        crate::device::backend().forget_resource(self as *const Resource as usize);
        match self.backing {
            Backing::Own(at, size, align, kind) => crate::device::backend().free_resource(at, size, align, kind),
            Backing::At(_, heap) if !heap.is_null() => {
                // SAFETY: the heap's table: Release at 0x10.
                let release: extern "system" fn(This) -> u32 = unsafe { crate::object::slot(heap, 0x10) };
                release(heap);
            }
            Backing::At(..) => {}
        }
    }
}

/// Resources made since the start (count, bytes of their own memory): for the log.
pub static MADE: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn make(desc: ResourceDesc, heap: HeapProperties, heap_flags: u32, backing: Backing, out: *mut This) -> HRESULT {
    MADE[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let r = hand_out(Box::new(Resource { object: Object::new(&RESOURCE_FUNCTIONS), desc, heap, heap_flags, backing }), out);
    // SAFETY: `out` holds the resource just handed out (or null).
    if r == crate::object::S_OK && let Some(&made) = unsafe { out.as_ref() } {
        crate::device::backend().resource_made(made);
    }
    r
}

fn committed(heap: HeapProperties, heap_flags: u32, desc: ResourceDesc, out: *mut This) -> HRESULT {
    let Some(info) = footprint(&desc) else {
        crate::object::note(&format!("no size for a committed resource: {desc:?}"));
        return E_INVALIDARG;
    };
    if out.is_null() {
        return crate::object::S_FALSE;
    }
    let Some(at) = crate::device::backend().alloc_resource(info.size, info.alignment, heap.kind) else {
        return crate::object::E_OUTOFMEMORY;
    };
    MADE[1].fetch_add(info.size, std::sync::atomic::Ordering::Relaxed);
    make(desc, heap, heap_flags, Backing::Own(at, info.size, info.alignment, heap.kind), out)
}

/// Device method CreateCommittedResource(heap, flags, desc, state, clear, iid, out) (also at 0x260).
#[allow(clippy::too_many_arguments)]
pub extern "system" fn create_committed(
    _: This,
    heap: *const HeapProperties,
    heap_flags: u32,
    desc: *const ResourceDesc,
    _state: u32,
    _clear: *const c_void,
    _iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let (Some(&heap), Some(&desc)) = (unsafe { (heap.as_ref(), desc.as_ref()) }) else {
        return E_INVALIDARG;
    };
    committed(heap, heap_flags, desc, out)
}

/// Device method 0x3f8 (CreateCommittedResource3: layout, protected session, castable formats).
#[allow(clippy::too_many_arguments)]
pub extern "system" fn create_committed3(
    _: This,
    heap: *const HeapProperties,
    heap_flags: u32,
    desc: *const ResourceDesc,
    _layout: u32,
    _clear: *const c_void,
    _protected: This,
    _castable_count: u32,
    _castable: *const u32,
    _iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: as above.
    let (Some(&heap), Some(&desc)) = (unsafe { (heap.as_ref(), desc.as_ref()) }) else {
        return E_INVALIDARG;
    };
    committed(heap, heap_flags, desc, out)
}

/// Device method CreatePlacedResource(heap, offset, desc, state, clear, iid, out).
#[allow(clippy::too_many_arguments)]
pub extern "system" fn create_placed(
    _: This,
    heap: This,
    offset: u64,
    desc: *const ResourceDesc,
    _state: u32,
    _clear: *const c_void,
    _iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if heap.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: one of our heaps.
    let h = unsafe { &*heap.cast::<Heap>() };
    if out.is_null() {
        return crate::object::S_FALSE;
    }
    crate::object::add_ref(heap);
    make(desc, h.desc.properties, h.desc.flags, Backing::At(h.at + offset, heap), out)
}

/// Device method CreatePlacedResourceX(address, desc, layout, clear, iid, out): a resource at title memory.
pub extern "system" fn create_at_address(
    _: This,
    address: u64,
    desc: *const ResourceDesc,
    _layout: u32,
    _clear: *const c_void,
    _iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if address == 0 {
        return E_INVALIDARG;
    }
    make(desc, HeapProperties { kind: 1, ..Default::default() }, 0, Backing::At(address, std::ptr::null()), out)
}

static POOLS: Mutex<Vec<Option<(u64, u32)>>> = Mutex::new(Vec::new());

/// Device method RegisterPagePoolX(address, pages, out handle).
pub extern "system" fn register_page_pool(_: This, address: u64, pages: u32, out: *mut usize) -> HRESULT {
    if out.is_null() || pages == 0 || !address.is_multiple_of(KIB_64) {
        return E_INVALIDARG;
    }
    let mut pools = POOLS.lock().unwrap_or_else(|e| e.into_inner());
    pools.push(Some((address, pages)));
    // SAFETY: checked non-null.
    unsafe { out.write(pools.len()) };
    S_OK
}

/// Device method UnregisterPagePoolX(handle).
pub extern "system" fn unregister_page_pool(_: This, handle: usize) -> HRESULT {
    match POOLS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(handle.wrapping_sub(1)) {
        Some(p @ Some(_)) => {
            *p = None;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn resource<'a>(this: This) -> &'a Resource {
    // SAFETY: resource methods only.
    unsafe { &*this.cast::<Resource>() }
}

extern "system" fn map(this: This, _sub: u32, _read: *const c_void, out: *mut *mut u8) -> HRESULT {
    if !out.is_null() {
        // SAFETY: room for a pointer.
        unsafe { out.write(resource(this).address() as *mut u8) };
    }
    S_OK
}

extern "system" fn unmap(_: This, _sub: u32, _written: *const c_void) {}

extern "system" fn resource_desc(this: This, out: *mut ResourceDesc) {
    if !out.is_null() {
        // SAFETY: room for a description.
        unsafe { out.write(resource(this).desc) };
    }
}

extern "system" fn gpu_address(this: This) -> u64 {
    resource(this).address()
}

extern "system" fn heap_properties(this: This, properties: *mut HeapProperties, flags: *mut u32) -> HRESULT {
    let r = resource(this);
    // SAFETY: either may be null; otherwise room for one.
    unsafe {
        if let Some(p) = properties.as_mut() {
            *p = r.heap;
        }
        if let Some(f) = flags.as_mut() {
            *f = r.heap_flags;
        }
    }
    S_OK
}

static RESOURCE_FUNCTIONS: Table<24> = {
    let mut f = child_table::<Resource, RESOURCE, 24>();
    f[8] = map as *const (); // 0x40
    f[9] = unmap as *const (); // 0x48
    f[10] = resource_desc as *const (); // 0x50
    f[11] = gpu_address as *const (); // 0x58
    f[12] = crate::object::ok as *const (); // 0x60 WriteToSubresource (stage 1: nothing)
    f[13] = crate::object::ok as *const (); // 0x68 ReadFromSubresource
    f[14] = heap_properties as *const (); // 0x70
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;

    fn tex(width: u64, height: u32, format: u32, layout: u32) -> ResourceDesc {
        ResourceDesc {
            dimension: TEXTURE_2D,
            alignment: 0,
            width,
            height,
            depth_or_array_size: 1,
            mip_levels: 1,
            format,
            sample_count: 1,
            sample_quality: 0,
            layout,
            flags: 0,
        }
    }

    #[test]
    fn textures_take_their_console_layout_and_buffers_their_width() {
        let buf = ResourceDesc { dimension: BUFFER, width: 1000, ..tex(0, 1, 0, 1) };
        assert_eq!(footprint(&buf), Some(AllocationInfo { size: KIB_64, alignment: KIB_64 }));
        // 256x256 RGBA8 in the 4 KiB standard swizzle: at least the texels, on its alignment.
        let t = footprint(&tex(256, 256, 28, 0)).unwrap();
        assert!(t.size >= 256 * 256 * 4 && t.size % t.alignment == 0, "{t:?}");
        let mut out = AllocationInfo { size: 0, alignment: 0 };
        let descs = [buf, tex(256, 256, 28, 0)];
        allocation_info(&mut out, std::ptr::null(), 0, 2, descs.as_ptr());
        assert_eq!(out.size, (KIB_64.next_multiple_of(t.alignment)) + t.size);
    }

    #[test]
    fn a_committed_buffer_is_memory_at_its_gpu_address() {
        let heap = HeapProperties { kind: 2, ..Default::default() };
        let buf = ResourceDesc { dimension: BUFFER, width: 4096, ..tex(0, 1, 0, 1) };
        let mut r: This = std::ptr::null();
        assert_eq!(create_committed(std::ptr::null(), &heap, 0, &buf, 0, std::ptr::null(), std::ptr::null(), &mut r), S_OK);
        let gpu: extern "system" fn(This) -> u64 = unsafe { slot(r, 0x58) };
        let m: extern "system" fn(This, u32, *const c_void, *mut *mut u8) -> HRESULT = unsafe { slot(r, 0x40) };
        let mut p = std::ptr::null_mut();
        assert_eq!(m(r, 0, std::ptr::null(), &mut p), S_OK);
        assert_eq!(p as u64, gpu(r));
        unsafe { p.write_bytes(7, 4096) };
        let rel: extern "system" fn(This) -> u32 = unsafe { slot(r, 0x10) };
        assert_eq!(rel(r), 0);
    }

    #[test]
    fn footprints_as_on_pc() {
        let d = tex(100, 10, 28, 0);
        let mut f = [PlacedFootprint { offset: 0, format: 0, width: 0, height: 0, depth: 0, row_pitch: 0 }];
        let mut total = 0;
        copyable_footprints(std::ptr::null(), &d, 0, 1, 0, f.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut total);
        assert_eq!(f[0].row_pitch, 512);
        assert_eq!(total, 512 * 9 + 400);
    }
}
