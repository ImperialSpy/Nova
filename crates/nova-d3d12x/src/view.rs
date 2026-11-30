//! The device's view and sampler methods: the title describes a view for a slot of one of its heaps; the host makes
//! its own in the host heap that mirrors that one, at the same index (translated shaders index the host heap as the
//! title's code indexes its own). Descriptions are passed as the title gave them (the PC's layouts; the console's
//! placed views and samplers in theirs, console ABI: the shader resource view description is 64 bytes with the view's
//! GPU address at +40 and image format at +48, D3D12XBOX_UNORDERED_ACCESS_VIEW_DESC 64 bytes with the address at +40
//! and the counter's at +48, D3D12XBOX_SAMPLER_DESC 108 bytes).

use crate::object::This;

/// One view or sampler the title wrote, as it described it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    /// D3D12_CONSTANT_BUFFER_VIEW_DESC: a title GPU address and a size.
    Constants { address: u64, size: u32 },
    /// D3D12_SHADER_RESOURCE_VIEW_DESC (40 bytes) or none (the whole resource).
    Resource { resource: This, desc: Option<[u8; 40]> },
    /// D3D12_UNORDERED_ACCESS_VIEW_DESC (40 bytes) or none, and its counter resource.
    Unordered { resource: This, counter: This, desc: Option<[u8; 40]> },
    /// The texture's (or buffer's) D3D12_RESOURCE_DESC (56 bytes: the title passes a description, not a resource
    /// object, whatever the header says: VIctory's victory-gpu descriptor.rs `create_placed_srv`) and
    /// D3D12XBOX_SHADER_RESOURCE_VIEW_DESC (64 bytes), their filler cleared ([`normal_placed`]).
    PlacedResource { resource: [u8; 56], desc: [u8; 64] },
    /// As above, D3D12XBOX_UNORDERED_ACCESS_VIEW_DESC (64 bytes).
    PlacedUnordered { resource: [u8; 56], desc: [u8; 64] },
    /// D3D12_SAMPLER_DESC (52 bytes).
    Sampler { desc: [u8; 52] },
    /// D3D12XBOX_SAMPLER_DESC (108 bytes).
    SamplerX { desc: [u8; 108] },
}

impl View {
    /// The view's GPU address of a placed view (the title's memory it names).
    pub fn placed_address(&self) -> Option<u64> {
        match self {
            View::PlacedResource { desc, .. } | View::PlacedUnordered { desc, .. } => {
                Some(u64::from_le_bytes(desc[40..48].try_into().unwrap()))
            }
            _ => None,
        }
    }
}

/// Views and samplers written (constants, resource, unordered, placed resource, placed unordered, sampler,
/// sampler X), descriptor copies (calls, slots), and writes into memory that is not one of our heaps.
pub static COUNTS: [std::sync::atomic::AtomicU64; 10] = [const { std::sync::atomic::AtomicU64::new(0) }; 10];

/// The tag a view leaves in its slot's memory: [TAG, the slot's own handle (low, high), a write number]. A title that
/// copies descriptors with its own memory copies (not CopyDescriptors) moves the tag with them, and the host finds,
/// where the copy landed, the slot the view was made in (VIctory's descriptor.rs `record` leaves a tag the same way:
/// the frame's tables are filled so, every slot the probes found never written, log_novar_temporal_20261130-024629).
pub const VIEW_TAG: u32 = 0x4156_4f4e;
static WRITES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// The tag in a slot's memory: the handle the view in it was made at, and its write number.
pub fn tag_at(handle: u64) -> Option<(u64, u32)> {
    if handle == 0 {
        return None;
    }
    // SAFETY: a descriptor slot (16 bytes at least) of a heap the title made.
    let w = unsafe { (handle as *const [u32; 4]).read_unaligned() };
    (w[0] == VIEW_TAG).then(|| (u64::from(w[1]) | u64::from(w[2]) << 32, w[3]))
}

fn written(i: usize, handle: u64, v: View) {
    COUNTS[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    if crate::heap::locate(handle).is_none() {
        COUNTS[9].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: a slot of one of our heaps (16 bytes at least).
    unsafe { (handle as *mut [u32; 4]).write_unaligned([VIEW_TAG, handle as u32, (handle >> 32) as u32, n]) };
    crate::device::backend().view_written(handle, &v);
}

/// SAFETY: `N` bytes at `p`, or null.
unsafe fn bytes<const N: usize>(p: *const u8) -> Option<[u8; N]> {
    // SAFETY: as the caller says.
    (!p.is_null()).then(|| unsafe { p.cast::<[u8; N]>().read_unaligned() })
}

/// Device method CreateConstantBufferView(desc, handle).
pub extern "system" fn create_cbv(_: This, desc: *const u8, handle: u64) {
    // SAFETY: the title's description (16 bytes) or null.
    let Some(d) = (unsafe { bytes::<12>(desc) }) else {
        return;
    };
    let address = u64::from_le_bytes(d[0..8].try_into().unwrap());
    let size = u32::from_le_bytes(d[8..12].try_into().unwrap());
    written(0, handle, View::Constants { address, size });
}

/// Device method CreateShaderResourceView(resource, desc, handle).
pub extern "system" fn create_srv(_: This, resource: This, desc: *const u8, handle: u64) {
    // SAFETY: the title's description or null.
    written(1, handle, View::Resource { resource, desc: unsafe { bytes::<40>(desc) } });
}

/// Device method CreateUnorderedAccessView(resource, counter, desc, handle).
pub extern "system" fn create_uav(_: This, resource: This, counter: This, desc: *const u8, handle: u64) {
    // SAFETY: the title's description or null.
    written(2, handle, View::Unordered { resource, counter, desc: unsafe { bytes::<40>(desc) } });
}

/// The filler of a placed view as the title gives it: the resource description's padding (words 1 and 13), a
/// shader view's word 3, and the union's words past the member of the view's dimension. The title leaves there what
/// its stack held; kept, every view was a texture of its own (VIctory's `normal_placed`: 4 million shapes, 3.3 GB).
pub fn normal_placed(unordered: bool, resource: &mut [u8; 56], desc: &mut [u8; 64]) {
    let word = |d: &[u8; 64], i: usize| u32::from_le_bytes(d[4 * i..4 * i + 4].try_into().unwrap());
    resource[4..8].fill(0);
    resource[52..56].fill(0);
    let dimension = word(desc, 1);
    let (start, used) = if unordered {
        (2, match dimension {
            1 => 7,
            2 => 1,
            3 => 3,
            4 => 2,
            5 => 4,
            6 => 1,
            7 => 2,
            8 => 3,
            _ => 8,
        })
    } else {
        desc[12..16].fill(0);
        (4, match dimension {
            1 => 5,
            2 => 3,
            3 => 5,
            4 => 4,
            5 => 6,
            6 => 1,
            7 => 2,
            8 => 3,
            9 => 3,
            10 => 5,
            11 => 2,
            _ => 6,
        })
    };
    let from: usize = (start + used).min(10);
    desc[4 * from..40].fill(0);
}


/// Device method CreatePlacedShaderResourceViewX(resource description, view description, handle).
pub extern "system" fn create_placed_srv(_: This, resource: *const u8, desc: *const u8, handle: u64) {
    // SAFETY: the title's descriptions (56 and 64 bytes) or null.
    if let (Some(mut resource), Some(mut desc)) = (unsafe { bytes::<56>(resource) }, unsafe { bytes::<64>(desc) }) {
        normal_placed(false, &mut resource, &mut desc);
        written(3, handle, View::PlacedResource { resource, desc });
    }
}

/// Device method CreatePlacedUnorderedAccessViewX(resource, desc, handle).
pub extern "system" fn create_placed_uav(_: This, resource: *const u8, desc: *const u8, handle: u64) {
    // SAFETY: as above.
    if let (Some(mut resource), Some(mut desc)) = (unsafe { bytes::<56>(resource) }, unsafe { bytes::<64>(desc) }) {
        normal_placed(true, &mut resource, &mut desc);
        written(4, handle, View::PlacedUnordered { resource, desc });
    }
}

/// Device method CreateSampler(desc, handle).
pub extern "system" fn create_sampler(_: This, desc: *const u8, handle: u64) {
    // SAFETY: the title's description or null.
    if let Some(desc) = unsafe { bytes::<52>(desc) } {
        written(5, handle, View::Sampler { desc });
    }
}

/// Device method CreateSamplerX(desc, handle).
pub extern "system" fn create_sampler_x(_: This, desc: *const u8, handle: u64) {
    // SAFETY: the title's description or null.
    if let Some(desc) = unsafe { bytes::<108>(desc) } {
        written(6, handle, View::SamplerX { desc });
    }
}

/// The title copied `count` slots of `kind` from `src` to `dst` (after the bytes moved).
pub fn copied(dst: u64, src: u64, count: u32, kind: u32) {
    COUNTS[7].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    COUNTS[8].fetch_add(u64::from(count), std::sync::atomic::Ordering::Relaxed);
    crate::device::backend().views_copied(dst, src, count, kind);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_views_name_their_memory() {
        let mut d = [0u8; 64];
        d[40..48].copy_from_slice(&0x55_0000_0000u64.to_le_bytes());
        let v = View::PlacedResource { resource: [0; 56], desc: d };
        assert_eq!(v.placed_address(), Some(0x55_0000_0000));
        assert_eq!(View::Sampler { desc: [0; 52] }.placed_address(), None);
    }
}
