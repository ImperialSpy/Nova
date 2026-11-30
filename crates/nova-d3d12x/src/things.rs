//! The objects the title only creates, keeps and hands back in stage 1: pipeline states, root signatures, command
//! signatures, query heaps. Each keeps what the title described (the pipelines' translation and the host's root
//! signature come with the host).

use std::ffi::c_void;

use crate::object::{
    child_table, hand_out, Iid, Object, Table, This, COMMAND_SIGNATURE, E_INVALIDARG, E_NOTIMPL, HRESULT, PIPELINE,
    QUERY_HEAP, ROOT_SIGNATURE,
};

#[repr(C)]
pub struct Thing {
    pub object: Object,
    /// The description's address as the title passed it (pipelines: read when the host translates them).
    pub desc: u64,
    /// A copy of a root signature's blob.
    pub blob: Vec<u8>,
}

static PIPELINE_FUNCTIONS: Table<16> = Table(child_table::<Thing, PIPELINE, 16>());
static ROOT_FUNCTIONS: Table<16> = Table(child_table::<Thing, ROOT_SIGNATURE, 16>());
static SIGNATURE_FUNCTIONS: Table<16> = Table(child_table::<Thing, COMMAND_SIGNATURE, 16>());
static QUERY_FUNCTIONS: Table<16> = Table(child_table::<Thing, QUERY_HEAP, 16>());

/// Pipelines made since the start, for the log.
pub static PIPELINES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn thing(table: &'static Table<16>, desc: *const c_void, blob: Vec<u8>, out: *mut This) -> HRESULT {
    if desc.is_null() && blob.is_empty() {
        return E_INVALIDARG;
    }
    hand_out(Box::new(Thing { object: Object::new(table), desc: desc as u64, blob }), out)
}

fn pipeline(desc: *const c_void, out: *mut This) -> HRESULT {
    PIPELINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    thing(&PIPELINE_FUNCTIONS, desc, Vec::new(), out)
}

/// Device methods CreateGraphicsPipelineState / CreateComputePipelineState / CreatePipelineState (stream):
/// `(desc, iid, out)`.
pub extern "system" fn create_pipeline(_: This, desc: *const c_void, _iid: *const Iid, out: *mut This) -> HRESULT {
    pipeline(desc, out)
}

/// Device method CreateComputePipelineStateX(desc, extensions, extended, iid, out).
pub extern "system" fn create_compute_x(
    _: This,
    desc: *const c_void,
    _extensions: u32,
    _extended: *const u8,
    _iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    pipeline(desc, out)
}

/// Device methods 0x1c8 and 0x218: the title calls both as `(desc, iid, out)` for a pipeline it goes without on
/// failure (their descriptions are not known). Refused with `out` null.
pub extern "system" fn unknown_pipeline(_: This, _desc: *const u8, _iid: *const Iid, out: *mut This) -> HRESULT {
    if !out.is_null() {
        // SAFETY: the title's out pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    E_NOTIMPL
}

/// Device method CreateRootSignature(nodes, blob, size, iid, out).
pub extern "system" fn create_root(_: This, _nodes: u32, blob: *const u8, size: usize, _iid: *const Iid, out: *mut This) -> HRESULT {
    if blob.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes `size` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(blob, size) }.to_vec();
    thing(&ROOT_FUNCTIONS, blob.cast(), bytes, out)
}

/// Device method CreateCommandSignature(desc, root, iid, out).
pub extern "system" fn create_signature(_: This, desc: *const c_void, _root: This, _iid: *const Iid, out: *mut This) -> HRESULT {
    thing(&SIGNATURE_FUNCTIONS, desc, Vec::new(), out)
}

/// Device method CreateQueryHeap(desc, iid, out).
pub extern "system" fn create_query_heap(_: This, desc: *const c_void, _iid: *const Iid, out: *mut This) -> HRESULT {
    thing(&QUERY_FUNCTIONS, desc, Vec::new(), out)
}
