//! Descriptor heaps: handles are plain addresses (CPU and GPU alike, as on the console). Views 32 bytes and samplers
//! 16 (RDNA 2's descriptor sizes: a title that copies descriptors itself moves whole ones); render target and depth
//! views 128. Newer titles pass, after the description, memory of their own for the descriptors (address, size).
//! Stage 1: the heap is memory only; the writes of views into it come with the host's heaps (docs/d3d12x.md).

use crate::object::{child_table, hand_out, Iid, Object, Table, This, DESCRIPTOR_HEAP, E_INVALIDARG, HRESULT};

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HeapDesc {
    pub kind: u32,
    pub count: u32,
    pub flags: u32,
    pub nodes: u32,
}

#[repr(C)]
struct Placement {
    address: u64,
    size: u64,
}

#[repr(C)]
pub struct DescriptorHeap {
    pub object: Object,
    pub desc: HeapDesc,
    pub start: u64,
    /// Memory of ours (address, bytes), when the title gave none.
    own: Option<(u64, u64)>,
}

/// Every live heap: start → (end, heap object), for [`locate`].
static HEAPS: std::sync::RwLock<std::collections::BTreeMap<u64, (u64, usize)>> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());

/// The heap a slot handle lies in, and the slot's index there.
pub fn locate(handle: u64) -> Option<(This, u32)> {
    let all = HEAPS.read().unwrap_or_else(|e| e.into_inner());
    let (&start, &(end, heap)) = all.range(..=handle).next_back()?;
    if handle >= end {
        return None;
    }
    // SAFETY: a live heap of ours (removed from the map before it goes).
    let step = u64::from(increment(unsafe { (*(heap as *const DescriptorHeap)).desc.kind })?);
    Some((heap as This, ((handle - start) / step) as u32))
}

impl Drop for DescriptorHeap {
    fn drop(&mut self) {
        let me = std::ptr::from_ref(self) as This;
        crate::device::backend().heap_gone(me);
        let mut all = HEAPS.write().unwrap_or_else(|e| e.into_inner());
        if all.get(&self.start).is_some_and(|&(_, h)| h == me as usize) {
            all.remove(&self.start);
        }
        drop(all);
        if let Some((at, size)) = self.own {
            crate::device::backend().free(at, size, 64);
        }
    }
}

pub fn increment(kind: u32) -> Option<u32> {
    [32, 16, 128, 128].get(kind as usize).copied()
}

/// Device method GetDescriptorHandleIncrementSize(kind).
pub extern "system" fn increment_size(_: This, kind: u32) -> u32 {
    increment(kind).unwrap_or(0)
}

/// Device method CreateDescriptorHeap(desc [+ placement], iid, out).
pub extern "system" fn create(_: This, desc_ptr: *const HeapDesc, _iid: *const Iid, out: *mut This) -> HRESULT {
    // SAFETY: the title's (null tolerated).
    let Some(&desc) = (unsafe { desc_ptr.as_ref() }) else {
        return E_INVALIDARG;
    };
    let Some(size) = increment(desc.kind).map(|i| u64::from(i) * u64::from(desc.count.max(1))) else {
        return E_INVALIDARG;
    };
    // A placement is recognised by its size matching the count (the plain and extended descriptions share the slot
    // and the interface version). SAFETY: read only as a hint.
    let placement = unsafe { desc_ptr.add(1).cast::<Placement>().read_unaligned() };
    let (start, own) = if placement.address != 0 && placement.size == size {
        (placement.address, None)
    } else {
        match crate::device::backend().alloc(size, 64) {
            Some(at) => (at, Some((at, size))),
            None => return crate::object::E_INVALIDARG,
        }
    };
    let hr = hand_out(Box::new(DescriptorHeap { object: Object::new(&FUNCTIONS), desc, start, own }), out);
    if hr == crate::object::S_OK && !out.is_null() {
        // SAFETY: hand_out wrote our heap there.
        let h = unsafe { *out };
        HEAPS.write().unwrap_or_else(|e| e.into_inner()).insert(start, (start + size, h as usize));
        crate::device::backend().heap_made(h);
    }
    hr
}

/// Device methods CreateRenderTargetView / CreateDepthStencilView(resource, desc, handle): our record in the slot.
pub extern "system" fn create_target_view(_: This, resource: This, desc: *const [u32; 6], handle: u64) {
    if handle == 0 {
        return;
    }
    // SAFETY: the title's description (null: the whole resource).
    let (described, words) = match unsafe { desc.as_ref() } {
        Some(d) => (1, *d),
        None => (0, [0; 6]),
    };
    let r = crate::host::TargetRecord { tag: crate::host::TARGET_TAG, described, resource: resource as u64, desc: words };
    // SAFETY: a target view slot (128 bytes) of a heap.
    unsafe { (handle as *mut crate::host::TargetRecord).write_unaligned(r) };
}

/// Device method CopyDescriptorsSimple(count, dst, src, kind): the slots' bytes.
pub extern "system" fn copy_simple(_: This, count: u32, dst: u64, src: u64, kind: u32) {
    let Some(step) = increment(kind).map(u64::from) else {
        return;
    };
    if dst == 0 || src == 0 || dst == src {
        return;
    }
    // SAFETY: slots of heaps the title names; ranges may overlap.
    unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, (step * u64::from(count)) as usize) };
    crate::view::copied(dst, src, count, kind);
}

/// Device method CopyDescriptors(dst ranges, starts, sizes, src ranges, starts, sizes, kind): range by range, the
/// slots' bytes (null sizes: ranges of one).
#[allow(clippy::too_many_arguments)]
pub extern "system" fn copy(
    _: This,
    dst_ranges: u32,
    dst_starts: *const u64,
    dst_sizes: *const u32,
    src_ranges: u32,
    src_starts: *const u64,
    src_sizes: *const u32,
    kind: u32,
) {
    let Some(step) = increment(kind).map(u64::from) else {
        return;
    };
    if dst_starts.is_null() || src_starts.is_null() {
        return;
    }
    let size = |sizes: *const u32, i: u32| if sizes.is_null() { 1 } else { unsafe { *sizes.add(i as usize) } };
    let (mut d, mut s) = (0u32, 0u32);
    let (mut d_off, mut s_off) = (0u32, 0u32);
    // SAFETY: the title passes the ranges it counts.
    unsafe {
        while d < dst_ranges && s < src_ranges {
            let (dn, sn) = (size(dst_sizes, d), size(src_sizes, s));
            let n = (dn - d_off).min(sn - s_off);
            let to = *dst_starts.add(d as usize) + u64::from(d_off) * step;
            let from = *src_starts.add(s as usize) + u64::from(s_off) * step;
            std::ptr::copy(from as *const u8, to as *mut u8, (u64::from(n) * step) as usize);
            crate::view::copied(to, from, n, kind);
            d_off += n;
            s_off += n;
            if d_off == dn {
                d += 1;
                d_off = 0;
            }
            if s_off == sn {
                s += 1;
                s_off = 0;
            }
        }
    }
}

fn heap<'a>(this: This) -> &'a DescriptorHeap {
    // SAFETY: heap methods only.
    unsafe { &*this.cast::<DescriptorHeap>() }
}

extern "system" fn desc(this: This, out: *mut HeapDesc) {
    if !out.is_null() {
        // SAFETY: room for a description.
        unsafe { out.write(heap(this).desc) };
    }
}

/// The same address for the CPU and the GPU start (an 8-byte handle, returned in a register).
extern "system" fn start(this: This) -> u64 {
    heap(this).start
}

static FUNCTIONS: Table<24> = {
    let mut f = child_table::<DescriptorHeap, DESCRIPTOR_HEAP, 24>();
    f[8] = desc as *const (); // 0x40
    f[9] = start as *const (); // 0x48 CPU
    f[10] = start as *const (); // 0x50 GPU
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{slot, S_OK};

    #[test]
    fn a_heap_in_the_titles_memory_or_ours() {
        let mut title = vec![0u8; 32 * 100];
        #[repr(C)]
        struct Asked(HeapDesc, Placement);
        let asked = Asked(
            HeapDesc { kind: 0, count: 100, flags: 1, nodes: 0 },
            Placement { address: title.as_mut_ptr() as u64, size: 3200 },
        );
        let mut h: This = std::ptr::null();
        assert_eq!(create(std::ptr::null(), &asked.0, std::ptr::null(), &mut h), S_OK);
        let st: extern "system" fn(This) -> u64 = unsafe { slot(h, 0x48) };
        assert_eq!(st(h), title.as_ptr() as u64);
        let plain = [HeapDesc { kind: 1, count: 8, flags: 0, nodes: 0 }, HeapDesc { kind: 0, count: 0, flags: 0, nodes: 0 }];
        let mut g: This = std::ptr::null();
        assert_eq!(create(std::ptr::null(), &plain[0], std::ptr::null(), &mut g), S_OK);
        assert_ne!(st(g), 0);
        assert_eq!(increment_size(std::ptr::null(), 1), 16);
    }

    #[test]
    fn a_target_view_is_a_record_copied_as_bytes() {
        let mut slots = vec![0u8; 128 * 4];
        let at = slots.as_mut_ptr() as u64;
        let resource = 0x1234_5678 as This;
        let desc = [28u32, 4, 0, 0, 0, 0];
        create_target_view(std::ptr::null(), resource, &desc, at);
        let r = crate::host::target_at(at).unwrap();
        assert_eq!((r.resource(), r.described, r.desc[0]), (resource, 1, 28));
        copy_simple(std::ptr::null(), 1, at + 3 * 128, at, 2);
        assert_eq!(crate::host::target_at(at + 3 * 128), Some(r));
        let (dst, src, n) = ([at + 128], [at], [1u32]);
        copy(std::ptr::null(), 1, dst.as_ptr(), n.as_ptr(), 1, src.as_ptr(), std::ptr::null(), 2);
        assert_eq!(crate::host::target_at(at + 128), Some(r));
        assert_eq!(crate::host::target_at(at + 2 * 128), None);
    }
}
