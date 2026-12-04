//! The device the title gets from `D3D12XboxCreateDevice`: the object header, then the fields its inlined code
//! reads (a null constant buffer's GPU address, and the flag that sends calls it would inline to the table). One per
//! process, as on the console. Its table begins like the PC's ID3D12Device; the console's methods follow.
//!
//! What a method does on the host is the backend's ([`Backend`], set once by the Windows crate): this crate decodes
//! the title's arguments and keeps the layouts.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::object::{
    answer, guid, is, missing_table, Iid, Object, Table, This, DEVICE, E_INVALIDARG, E_NOINTERFACE, HRESULT,
    S_FALSE, S_OK,
};

/// ID3D12Device (also imported by the title as data).
pub static IID: Iid = guid(0x189819f1, 0x1db6, 0x4b57, [0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7]);

/// ID3D12Device1..8, then ID3D12Device11 (the title creates its device as the last; its lists and queues then have
/// the newer layouts).
pub const LEVEL_IIDS: [Iid; 9] = [
    guid(0x77acce80, 0x638e, 0x4e65, [0x88, 0x95, 0xc1, 0xf2, 0x33, 0x86, 0x86, 0x3e]),
    guid(0x30baa41e, 0xb15b, 0x475c, [0xa0, 0xbb, 0x1a, 0xf5, 0xc5, 0xb6, 0x43, 0x28]),
    guid(0x81dadc15, 0x2bad, 0x4392, [0x93, 0xc5, 0x10, 0x13, 0x45, 0xc4, 0xaa, 0x98]),
    guid(0xe865df17, 0xa9ee, 0x46f9, [0xa4, 0x63, 0x30, 0x98, 0x31, 0x5a, 0xa2, 0xe5]),
    guid(0x8b4f173b, 0x2fea, 0x4b80, [0x8f, 0x58, 0x43, 0x07, 0x19, 0x1a, 0xb9, 0x5d]),
    guid(0xc70b221b, 0x40e4, 0x4a17, [0x89, 0xaf, 0x02, 0x5a, 0x07, 0x27, 0xa6, 0xdc]),
    guid(0x5c014b53, 0x68a1, 0x4b9b, [0x8b, 0xd1, 0xdd, 0x60, 0x46, 0xb9, 0x35, 0x8b]),
    guid(0x728f1fa2, 0xea11, 0x4a9f, [0x9b, 0x52, 0x9b, 0x42, 0xa4, 0x84, 0xd5, 0xc9]),
    guid(0x5405c344, 0xd457, 0x444e, [0xb4, 0xdd, 0x23, 0x66, 0xe4, 0x5a, 0xee, 0x39]),
];

/// The interface version the layouts here were checked against (2.4; the title passes it).
pub const CHECKED_VERSION: u32 = 0x0002_0004;

#[repr(C)]
pub struct Device {
    pub object: Object,
    /// GPU address of a null constant buffer (none).
    pub null_constant_buffer: u64,
    /// Byte 0 non-zero: what the title would inline comes to the table. The rest is reserved.
    pub out_of_line: [u32; 16],
}
const _: () = assert!(size_of::<Device>() == 0x58);

/// What the host does for the device's methods (the Windows crate).
pub trait Backend: Sync + Send {
    /// GetDeviceRemovedReason: S_OK while the host device stands.
    fn removed_reason(&self) -> HRESULT {
        S_OK
    }
    /// The range graphics addresses fall in (GPU addresses are CPU addresses): all of user space.
    fn user_space(&self) -> (u64, u64) {
        (0x1_0000, 0x7fff_fffe_ffff)
    }
    /// PresentX: the plane's first resource (the title's back buffer object, its description), if one was given;
    /// `frame` counts presents.
    fn present(&self, _back_buffer: Option<(This, crate::resource::ResourceDesc)>, _frame: u64) {}
    /// Every plane PresentX named (before `present`).
    fn planes_seen(&self, _frame: u64, _planes: &[crate::queue::PlaneSeen]) {}
    /// A host list for a new title list (None: the list records nothing).
    fn new_list(&self) -> Option<Box<dyn crate::host::HostList>> {
        None
    }
    /// ExecuteCommandLists of parts of the title's lists' host sides (the list, which part: [`crate::host::HostList::cut`]),
    /// in order (stage 2: the title's fences are set after the work, as the console's GPU sets them).
    fn execute(&self, _parts: &mut [(&mut Box<dyn crate::host::HostList>, usize)]) {}
    /// The title made a descriptor heap (one of ours) / released it: the host mirrors it.
    fn heap_made(&self, _heap: This) {}
    fn heap_gone(&self, _heap: This) {}
    /// The title wrote a view or sampler into the slot at `handle` (one of our heaps', usually: [`crate::heap::locate`]).
    fn view_written(&self, _handle: u64, _view: &crate::view::View) {}
    /// The title copied `count` slots of `kind` from `src` to `dst` (the bytes already moved).
    fn views_copied(&self, _dst: u64, _src: u64, _count: u32, _kind: u32) {}
    /// The title made a pipeline (one of ours): the host may start translating it.
    fn pipeline_made(&self, _pipeline: This) {}
    /// Whether the CPU can read and write `len` bytes of title memory at `at` (GPU-only memory it cannot).
    fn cpu_reaches(&self, _at: u64, _len: u64) -> bool {
        true
    }
    /// The title released a resource object (its host texture goes).
    fn forget_resource(&self, _resource: usize) {}
    /// A resource was made (the backend may note where its memory is).
    fn resource_made(&self, _resource: This) {}
    /// CopyPageMappingsBatchX: maps 64 KiB page ranges from `pool` into GPU-only reserved regions (`(dest, &[(kind, start, count)])`).
    fn copy_page_mappings(&self, _pool: u64, _batches: &[(u64, &[(u32, u32, u32)])]) {}
    /// SetEvent of a Win32 event handle (fences).
    fn set_event(&self, _event: usize) {}
    /// Runs `work` once the GPU has run everything submitted so far, in the order asked (fence values the title
    /// sees, the values its lists' GPU would have written). Without a GPU: at once.
    fn after_gpu(&self, work: Box<dyn FnOnce() + Send>) {
        work();
    }
    /// Memory for committed resources and heaps: `size` bytes, zeroed, at an address aligned to `align` (GPU addresses
    /// are CPU addresses). The Windows crate routes it to the title's allocator, as on the console.
    fn alloc(&self, size: u64, align: u64) -> Option<u64> {
        let layout = std::alloc::Layout::from_size_align(size.max(1) as usize, align.max(16) as usize).ok()?;
        // SAFETY: a non-zero size.
        let p = unsafe { std::alloc::alloc_zeroed(layout) };
        (!p.is_null()).then_some(p as u64)
    }
    /// A committed resource's memory (`heap_kind`: D3D12_HEAP_TYPE): on Windows from the title's allocator, as on the
    /// console, where the title places its back buffers in a block of its own and checks they fill it.
    fn alloc_resource(&self, size: u64, align: u64, _heap_kind: u32) -> Option<u64> {
        self.alloc(size, align)
    }
    fn free_resource(&self, at: u64, size: u64, align: u64, _heap_kind: u32) {
        self.free(at, size, align)
    }
    fn free(&self, at: u64, size: u64, align: u64) {
        if let Ok(layout) = std::alloc::Layout::from_size_align(size.max(1) as usize, align.max(16) as usize) {
            // SAFETY: made by `alloc` with the same layout.
            unsafe { std::alloc::dealloc(at as *mut u8, layout) };
        }
    }
}

static BACKEND: OnceLock<Box<dyn Backend>> = OnceLock::new();

/// Sets the backend (once; later calls are ignored).
pub fn use_backend(b: Box<dyn Backend>) {
    let _ = BACKEND.set(b);
}

struct NoBackend;
impl Backend for NoBackend {}
static NO_BACKEND: NoBackend = NoBackend;

pub fn backend() -> &'static dyn Backend {
    BACKEND.get().map_or(&NO_BACKEND as &dyn Backend, |b| b.as_ref())
}

static NEWER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the title created the device as ID3D12Device11 (its lists and queues have the newer layouts).
pub fn newer() -> bool {
    NEWER.load(std::sync::atomic::Ordering::Relaxed)
}

pub static DEVICE_OBJECT: Device = Device {
    object: Object::new(&FUNCTIONS),
    null_constant_buffer: 0,
    out_of_line: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
};

pub fn device() -> This {
    (&raw const DEVICE_OBJECT).cast()
}

pub fn is_device(iid: *const Iid) -> bool {
    is(iid, &[IID]) || is(iid, &LEVEL_IIDS)
}

/// `D3D12XboxCreateDevice(adapter, parameters, iid, out)`: the parameters begin with the interface version.
pub extern "system" fn create(_adapter: *const c_void, parameters: *const u32, iid: *const Iid, out: *mut This) -> HRESULT {
    if parameters.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    if !is_device(iid) {
        return E_NOINTERFACE;
    }
    if out.is_null() {
        return S_FALSE;
    }
    // SAFETY: checked non-null.
    if unsafe { *iid } == LEVEL_IIDS[8] {
        NEWER.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let mut all = vec![IID];
    all.extend(LEVEL_IIDS);
    answer(device(), iid, &all, out)
}

/// What `D3D12ConfigureVirtualMemoryX` takes and fills in.
#[repr(C)]
pub struct VirtualMemory {
    pub flags: u32,
    pub page_table_pages: u32,
    pub preserved_bytes: u32,
    pub lowest: u64,
    pub highest: u64,
}
const _: () = assert!(size_of::<VirtualMemory>() == 0x20);

/// `D3D12ConfigureVirtualMemoryX`, before any graphics allocation: the range out is all of user space.
pub extern "system" fn configure_virtual_memory(config: *mut VirtualMemory) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(config) = (unsafe { config.as_mut() }) else {
        return E_INVALIDARG;
    };
    (config.lowest, config.highest) = backend().user_space();
    S_OK
}

extern "system" fn query_interface(_: This, iid: *const Iid, out: *mut This) -> HRESULT {
    query(iid, out)
}

/// The device as `iid` (one of the device's ids), for the device and its children's GetDevice. Others are refused
/// and reported (the title asks the device for its DXGI side: not there in stage 1).
pub fn query(iid: *const Iid, out: *mut This) -> HRESULT {
    let mut all = vec![IID];
    all.extend(LEVEL_IIDS);
    let hr = answer(device(), iid, &all, out);
    if hr != S_OK {
        // SAFETY: the title passes an id (null tolerated).
        let id = unsafe { iid.as_ref() }.map_or(String::from("null"), |g| crate::object::guid_text(g));
        crate::object::note(&format!("the device was asked for interface {id}: refused"));
    }
    hr
}

extern "system" fn node_count(_: This) -> u32 {
    1
}

extern "system" fn removed_reason(_: This) -> HRESULT {
    backend().removed_reason()
}

/// Feature query 0, what an RDNA 2 GPU reports; the console's layout has one field more than the PC's (index 11).
const OPTIONS: [u32; 16] = [1, 1, 2, 3, 3, 1, 1, 1, 3, 40, 0, 0, 0, 0, 1, 2];
/// Feature level 12_2, what the console hardware supports.
const HIGHEST_FEATURE_LEVEL: u32 = 0xc200;
/// What D3D returns when none of the requested feature levels is supported.
const UNSUPPORTED: HRESULT = 0x887A_0004_u32 as i32;

#[repr(C)]
struct FeatureLevels {
    count: u32,
    requested: *const u32,
    highest: u32,
}

extern "system" fn check_feature_support(_: This, feature: u32, data: *mut c_void, size: u32) -> HRESULT {
    let expected = match feature {
        0 => size_of_val(&OPTIONS),
        1 => 16,
        2 => size_of::<FeatureLevels>(),
        3 => 12,
        4 => 16,
        _ => {
            crate::object::note(&format!("device feature query {feature} ({size} bytes): not answered"));
            return crate::object::E_NOTIMPL;
        }
    };
    if data.is_null() || size as usize != expected {
        return E_INVALIDARG;
    }
    // SAFETY (all): size checked, non-null.
    match feature {
        0 => unsafe { data.cast::<[u32; 16]>().write_unaligned(OPTIONS) },
        1 => {
            let a = unsafe { &mut *data.cast::<[u32; 4]>() };
            if a[0] != 0 {
                return E_INVALIDARG;
            }
            // Not tile-based; unified, cache-coherent memory.
            a[1..].copy_from_slice(&[0, 1, 1]);
        }
        3 => {
            let q = unsafe { &mut *data.cast::<[u32; 3]>() };
            q[1] = 0x7fff_ffff;
            q[2] = 0xffff;
        }
        4 => {
            let q = unsafe { &mut *data.cast::<[u32; 4]>() };
            q[3] = u32::from(matches!(q[1], 1 | 2 | 4 | 8));
        }
        _ => {
            let q = unsafe { &mut *data.cast::<FeatureLevels>() };
            if q.requested.is_null() {
                return E_INVALIDARG;
            }
            let asked = unsafe { std::slice::from_raw_parts(q.requested, q.count as usize) };
            match asked.iter().copied().filter(|&l| l <= HIGHEST_FEATURE_LEVEL).max() {
                Some(l) => q.highest = l,
                None => return UNSUPPORTED,
            }
        }
    }
    S_OK
}

/// 160 slots (IUnknown 3, object 4, device 76, Device1..8's, the console's among them, then room).
/// The device's methods by byte offset.
const METHODS: [(usize, *const ()); 53] = {
    use crate::{fence, frame, heap, list, object::nothing, object::ok, queue, resource as r, things as t};
    [
    (0x00, query_interface as *const ()),
    (0x18, ok as *const ()),
    (0x20, ok as *const ()),
    (0x28, ok as *const ()),
    (0x30, ok as *const ()),
    (0x38, node_count as *const ()),
    (0x40, queue::create as *const ()),
    (0x48, list::create_allocator as *const ()),
    (0x50, crate::pipeline::create_graphics as *const ()),
    (0x58, crate::pipeline::create_compute as *const ()),
    (0x60, list::create_list as *const ()),
    (0x68, check_feature_support as *const ()),
    (0x70, heap::create as *const ()),
    (0x78, heap::increment_size as *const ()),
    (0x80, t::create_root as *const ()),
    (0x88, crate::view::create_cbv as *const ()),
    (0x90, crate::view::create_srv as *const ()),
    (0x98, crate::view::create_uav as *const ()),
    (0xa0, heap::create_target_view as *const ()),
    (0xa8, heap::create_target_view as *const ()),
    (0xb0, crate::view::create_sampler as *const ()),
    (0xb8, heap::copy as *const ()),
    (0xc0, heap::copy_simple as *const ()),
    (0xc8, r::allocation_info as *const ()),
    (0xd0, r::custom_heap_properties as *const ()),
    (0xd8, r::create_committed as *const ()),
    (0xe0, r::create_heap as *const ()),
    (0xe8, r::create_placed as *const ()),
    (0x120, fence::create as *const ()),
    (0x128, removed_reason as *const ()),
    (0x130, r::copyable_footprints as *const ()),
    (0x138, t::create_query_heap as *const ()),
    (0x148, t::create_signature as *const ()),
    (0x180, queue::create_x as *const ()),
    (0x1c8, t::unknown_pipeline as *const ()),
    (0x1e8, crate::view::create_sampler_x as *const ()),
    (0x1f0, crate::pipeline::create_compute_x as *const ()),
    (0x218, t::unknown_pipeline as *const ()),
    (0x228, nothing as *const ()),
    (0x230, crate::view::create_placed_srv as *const ()),
    (0x238, crate::view::create_placed_uav as *const ()),
    (0x248, list::create_list_x as *const ()),
    (0x250, r::register_page_pool as *const ()),
    (0x258, r::unregister_page_pool as *const ()),
    (0x260, r::create_committed as *const ()),
    (0x270, frame::set_interval as *const ()),
    (0x278, frame::schedule as *const ()),
    (0x280, frame::wait as *const ()),
    (0x288, frame::statistics as *const ()),
    (0x2b0, crate::pipeline::create_stream as *const ()),
    (0x360, r::allocation_info2 as *const ()),
    (0x3f8, r::create_committed3 as *const ()),
    (0x428, r::create_at_address as *const ()),
    ]
};

static FUNCTIONS: Table<160> = {
    let mut f = missing_table::<DEVICE, 160>();
    let mut i = 0;
    while i < METHODS.len() {
        f[METHODS[i].0 / 8] = METHODS[i].1;
        i += 1;
    }
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_gets_the_one_device() {
        let version = [CHECKED_VERSION, 0, 0, 0];
        let mut out: This = std::ptr::null();
        assert_eq!(create(std::ptr::null(), version.as_ptr(), &LEVEL_IIDS[8], &mut out), S_OK);
        assert_eq!(out, device());
        assert!(newer());
        // SAFETY: our object; slots by the title's offsets.
        let count: extern "system" fn(This) -> u32 = unsafe { crate::object::slot(out, 0x38) };
        assert_eq!(count(out), 1);
        let removed: extern "system" fn(This) -> HRESULT = unsafe { crate::object::slot(out, 0x128) };
        assert_eq!(removed(out), S_OK);
        // The flag the inlined code tests: byte 0x18.
        assert_eq!(unsafe { (out as *const u8).add(0x18).read() }, 1);
        let mut vm = VirtualMemory { flags: 0, page_table_pages: 0, preserved_bytes: 0, lowest: 0, highest: 0 };
        assert_eq!(configure_virtual_memory(&mut vm), S_OK);
        assert!(vm.lowest < vm.highest);
    }
}
