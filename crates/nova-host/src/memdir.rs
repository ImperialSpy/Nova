//! Title memory by address for translated shaders (victory_shader::emit::SLOT_MEMORY; victory-gpu memory.rs): console
//! code reads and writes through raw 40-bit addresses it takes from constants, descriptors and other memory (a
//! GPU-driven frame's culling and its object records). The translated shader finds the page through a **directory**
//! (per 64 KiB of title address space below 128 GiB, two dwords: the number of the copy holding the page, 0 none, and
//! the page's byte offset in it), then reads through the raw unordered view at view-heap slot `base + number`;
//! the pages it found empty it notes in the **faults** buffer.
//!
//! In the nova the title's memory already is GPU memory (mem.rs): a "copy" here is a raw view of the host buffer
//! itself, a window of it ([`WINDOW`] bytes, one page more so a page across the window's end still fits). The
//! directory lies in memory the CPU writes and the GPU reads on the card (GPU_UPLOAD, made once); entries go only from
//! empty to filled. The faults are read once a frame ([`service`]): a page a shader found empty is there from the
//! next frame on.
//! shortcut: no page is marked read-only (stores by address reach the title's memory).
//! shortcut: a page whose host buffer goes away keeps its entry (memory of the title is not given back in practice).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

use windows::core::Interface;

use victory_shader::emit::{MEMORY_FAULTS, MEMORY_PAGES};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};

use crate::present::gpu;

/// Copies that can be numbered (the run of heap slots is one longer: slot `base` reads zeros).
pub const COPIES: u32 = (1 << 12) - 1;
/// Bytes of host buffer per copy (a raw view takes at most 2^27 dwords).
const WINDOW: u64 = 256 << 20;
const PAGE: u64 = 1 << 16;

/// Pages filled, faults read, pages that had no host buffer, copies made, copies refused (none left).
pub static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

struct Dir {
    /// Directory on the card (mapped: dword pairs).
    directory: ID3D12Resource,
    directory_va: u64,
    map: *mut [u32; 2],
    /// Faults (mapped: dwords; 0 the sink).
    faults: ID3D12Resource,
    faults_va: u64,
    faults_map: *mut u32,
    /// Copy n (from 1): its host buffer and first byte; by (buffer, window).
    copies: Vec<(ID3D12Resource, u64, u64)>,
    by_window: HashMap<(usize, u64), u32>,
}
// SAFETY: D3D12 objects are free-threaded; the mappings are ours, used under the lock.
unsafe impl Send for Dir {}

static DIR: Mutex<Option<Dir>> = Mutex::new(None);
static FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The view-heap slot of copy 0 (the zeros): below the translator's last slot, past what the title's heaps mirror
/// (descriptor.rs keeps the title out of it).
pub fn base() -> u32 {
    let views = crate::pso::VIEW_HEAP.get().map_or(1_000_000, |v| v.0);
    views - 2 - COPIES
}

fn committed(props: D3D12_HEAP_PROPERTIES, bytes: u64, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let g = gpu()?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    let _va = crate::mem::driver_allocates();
    // SAFETY: plain creation.
    unsafe { g.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r).ok()? };
    r
}

fn make() -> Option<Dir> {
    let bytes = u64::from(MEMORY_PAGES) * 8;
    let upload = |t| D3D12_HEAP_PROPERTIES { Type: t, ..Default::default() };
    // Without unordered access on an UPLOAD heap: made again plain if GPU_UPLOAD is refused.
    let directory = committed(upload(D3D12_HEAP_TYPE_GPU_UPLOAD), bytes, D3D12_RESOURCE_STATE_COMMON)?;
    let cached = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    let faults = committed(cached, u64::from(MEMORY_FAULTS) * 4, D3D12_RESOURCE_STATE_COMMON)?;
    let mut map: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut fmap: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: buffers of ours, mapped for good.
    unsafe {
        directory.Map(0, None, Some(&mut map)).ok()?;
        faults.Map(0, None, Some(&mut fmap)).ok()?;
        std::ptr::write_bytes(map.cast::<u8>(), 0, bytes as usize);
        std::ptr::write_bytes(fmap.cast::<u8>(), 0, MEMORY_FAULTS as usize * 4);
    }
    // SAFETY: live buffers.
    let (directory_va, faults_va) = unsafe { (directory.GetGPUVirtualAddress(), faults.GetGPUVirtualAddress()) };
    tracing::warn!(target: "nova", base = base(), "nova memory by address: directory and faults ready");
    Some(Dir { directory, directory_va, map: map.cast(), faults, faults_va, faults_map: fmap.cast(), copies: Vec::new(), by_window: HashMap::new() })
}

fn with<T>(f: impl FnOnce(&mut Dir) -> T) -> Option<T> {
    let mut d = DIR.lock().unwrap_or_else(|e| e.into_inner());
    if d.is_none() {
        if FAILED.load(Relaxed) {
            return None;
        }
        *d = make();
        if d.is_none() {
            FAILED.store(true, Relaxed);
            tracing::warn!(target: "nova", "nova memory by address: no directory");
        }
    }
    d.as_mut().map(f)
}

/// The GPU addresses of the directory and of the faults buffer (root SRV SLOT_MEMORY, root UAV SLOT_FAULTS).
pub fn addresses() -> Option<(u64, u64)> {
    with(|d| (d.directory_va, d.faults_va))
}

/// The raw view of copy `n` (from 1) at `at`.
fn view(device: &ID3D12Device, copy: &(ID3D12Resource, u64, u64), at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let d = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV { FirstElement: copy.1 / 4, NumElements: (copy.2 / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
        },
    };
    // SAFETY: a live buffer and a slot of a visible heap of ours.
    unsafe { device.CreateUnorderedAccessView(&copy.0, None::<&ID3D12Resource>, Some(&raw const d), at) };
}

/// A visible view heap was made: the zeros at `base` and every copy so far into it.
pub fn heap_made(heap: nova_d3d12x::object::This) {
    let Some(copies) = with(|d| d.copies.clone()) else {
        return;
    };
    let b = base();
    crate::descriptor::write_visible(heap, |device, slot_of| {
        // SAFETY: a slot of ours.
        unsafe { crate::descriptor::null_raw_uav(device, slot_of(b)) };
        for (k, c) in copies.iter().enumerate() {
            view(device, c, slot_of(b + 1 + k as u32));
        }
    });
}

/// Fills the directory entry of page `page` (title address >> 16) from the host buffer behind it.
fn fill(page: u32) {
    if page == 0 || page >= MEMORY_PAGES - 1 {
        return;
    }
    let address = u64::from(page) * PAGE;
    let Some((res, offset, room)) = crate::mem::buffer_at(address) else {
        COUNTS[2].fetch_add(1, Relaxed);
        return;
    };
    let _ = room;
    // SAFETY: a live buffer.
    let width = unsafe { res.GetDesc() }.Width;
    let window = offset / WINDOW;
    let start = window * WINDOW;
    let key = (res.as_raw() as usize, window);
    let made = with(|d| {
        // SAFETY: inside the mapping.
        if unsafe { (*d.map.add(page as usize))[0] } != 0 {
            return None;
        }
        let n = match d.by_window.get(&key) {
            Some(&n) => n,
            None => {
                if d.copies.len() as u32 >= COPIES {
                    COUNTS[4].fetch_add(1, Relaxed);
                    return None;
                }
                let len = (WINDOW + PAGE).min(width - start) & !3;
                d.copies.push((res.clone(), start, len));
                let n = d.copies.len() as u32;
                d.by_window.insert(key, n);
                COUNTS[3].fetch_add(1, Relaxed);
                return Some((n, offset - start, Some(d.copies[n as usize - 1].clone())));
            }
        };
        Some((n, offset - start, None))
    })
    .flatten();
    let Some((n, within, new_copy)) = made else {
        return;
    };
    // A new copy's view goes into every visible view heap before the entry names it.
    if let Some(c) = new_copy {
        let slot = base() + n;
        crate::descriptor::write_all_visible(|device, slot_of| view(device, &c, slot_of(slot)));
    }
    with(|d| {
        // SAFETY: inside the mapping (write-combined: whole entry, offset first).
        unsafe {
            let e = d.map.add(page as usize).cast::<u32>();
            e.add(1).write_volatile(within as u32);
            e.write_volatile(n);
        }
    });
    COUNTS[0].fetch_add(1, Relaxed);
}

/// Once a frame: the pages shaders found empty, filled for the frames to come.
pub fn service() {
    let pages: Vec<u32> = with(|d| {
        let mut v = Vec::new();
        for i in 1..MEMORY_FAULTS as usize {
            // SAFETY: inside the mapping.
            let p = unsafe { d.faults_map.add(i).read_volatile() };
            if p != 0 {
                v.push(p);
                // SAFETY: as above.
                unsafe { d.faults_map.add(i).write_volatile(0) };
            }
        }
        v
    })
    .unwrap_or_default();
    COUNTS[1].fetch_add(pages.len() as u64, Relaxed);
    for p in pages {
        fill(p);
    }
}
