//! Indirect execution's arguments, bounded before the GPU reads them (victory-gpu indirect.rs, simplified). The
//! title's compute passes write most of them; a pass the nova drops or translates wrongly leaves whatever the memory
//! held, and a dispatch past the host's limits (65,535 groups a dimension) or of billions of groups runs until the
//! host resets the display driver (run skip: compute 18567a5f0145bde9 through ExecuteIndirect).
//! So the records are copied on the GPU into a scratch ring of ours and clamped there by a compute shader (HLSL,
//! D3DCompile, its root signature inside), the count buffer applied (records past the count run empty), and the host's
//! ExecuteIndirect reads the copy. The title's buffers stay untouched.
//! shortcut: no budget per list (VIctory's 2^27 vertex instances or threads).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::s;

use crate::present::gpu;

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), UAV(u0), UAV(u1), UAV(u2)"
cbuffer Record : register(b0) {
    uint kind;
    uint stride;
    uint records;
    uint has_count;
};
RWByteAddressBuffer src : register(u0);
RWByteAddressBuffer cnt : register(u1);
RWByteAddressBuffer dst : register(u2);
static const uint MOST_DRAW = 1u << 23;
static const uint GROUPS = 1u << 20;
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= records) return;
    uint n = records;
    if (has_count != 0) n = min(n, cnt.Load(0));
    uint at = id.x * stride;
    for (uint o = 0; o < stride; o += 4) dst.Store(at + o, src.Load(at + o));
    bool live = id.x < n;
    if (kind <= 1) {
        uint2 w = src.Load2(at);
        if (!live || w.x >= MOST_DRAW) w = uint2(0, 0);
        w.y = min(w.y, (1u << 26) / max(w.x, 1u));
        dst.Store2(at, w);
    } else if (kind == 2) {
        uint3 g = src.Load3(at);
        g = min(g, uint3(65535u, 65535u, 65535u));
        if (!live || (g.y != 0 && g.x > GROUPS / g.y) || (g.z != 0 && g.x * g.y > GROUPS / g.z)) g = uint3(0, 0, 0);
        dst.Store3(at, g);
    } else {
        // Mesh: the console's are one-dimensional; past the most a dispatch runs is a slot the title left (all ones).
        uint3 g = src.Load3(at);
        if (!live || g.x > 65535u) g = uint3(0, 0, 0);
        uint one = g.x > 0 ? 1u : 0u;
        dst.Store3(at, uint3(g.x, one, one));
    }
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    scratch: ID3D12Resource,
    scratch_va: u64,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// The scratch ring: clamped records, a slice per execution.
const RING: u64 = 64 << 20;
/// The most bytes of records one execution takes.
const MOST: u64 = 4 << 20;
static NEXT: AtomicU64 = AtomicU64::new(0);
/// Executions clamped, and left out (arguments outside memory the GPU reads, too many records, no pass).
pub static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn pass() -> Option<&'static Pass> {
    static P: OnceLock<Option<Pass>> = OnceLock::new();
    P.get_or_init(|| {
        let g = gpu()?;
        // SAFETY (all): plain creation from data of ours.
        unsafe {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            if let Err(e) = D3DCompile(
                SOURCE.as_ptr().cast(),
                SOURCE.len(),
                s!("nova clamp"),
                None,
                None::<&windows::Win32::Graphics::Direct3D::ID3DInclude>,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            ) {
                let text = errors.map(|b| {
                    String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned()
                });
                tracing::error!(target: "nova", error = %e, ?text, "nova draws: the indirect clamp does not compile");
                return None;
            }
            let code = code?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            // The root signature inside the shader.
            let root: ID3D12RootSignature = g.device.CreateRootSignature(0, bytes).ok()?;
            let pso: ID3D12PipelineState = g
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() },
                    ..Default::default()
                })
                .ok()?;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: RING,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let mut scratch: Option<ID3D12Resource> = None;
            let _va = crate::mem::driver_allocates();
            g.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut scratch,
                )
                .ok()?;
            let scratch = scratch?;
            let scratch_va = scratch.GetGPUVirtualAddress();
            tracing::warn!(target: "nova", "nova draws: indirect clamp ready");
            Some(Pass { root, pso, scratch, scratch_va })
        }
    })
    .as_ref()
}

fn transition(list: &ID3D12GraphicsCommandList, r: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) {
    let b = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer for the call (not released: ManuallyDrop).
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    };
    // SAFETY: an open list; a buffer of ours.
    unsafe { list.ResourceBarrier(&[b]) };
}

/// Clamped records of an execution: where they are (the scratch buffer, offset) and how many.
pub struct Clamped {
    pub buffer: ID3D12Resource,
    pub offset: u64,
    pub records: u32,
}

/// Copies and clamps the records at title address `arguments` (and applies the count at `count`) on `list`; the
/// caller binds its own pipeline again afterwards (ours was bound) and runs [`execute`].
pub fn clamp(list: &ID3D12GraphicsCommandList, kind: u32, stride: u32, max: u32, arguments: u64, count: Option<u64>) -> Option<Clamped> {
    let refuse = || {
        COUNTS[1].fetch_add(1, Relaxed);
        None
    };
    if stride == 0 || stride % 4 != 0 || max == 0 {
        return refuse();
    }
    let Some(p) = pass() else {
        return refuse();
    };
    let Some((args_va, room)) = crate::mem::gpu_address(arguments) else {
        return refuse();
    };
    let records = u64::from(max).min(room / u64::from(stride)).min(MOST / u64::from(stride));
    if records == 0 {
        return refuse();
    }
    let count_va = match count {
        Some(at) => match crate::mem::gpu_address(at) {
            Some((va, room)) if room >= 4 => Some(va),
            _ => return refuse(),
        },
        None => None,
    };
    let bytes = (records * u64::from(stride)).next_multiple_of(256);
    let at = loop {
        let now = NEXT.load(Relaxed);
        let start = if now + bytes > RING { 0 } else { now };
        if NEXT.compare_exchange(now, start + bytes, Relaxed, Relaxed).is_ok() {
            break start;
        }
    };
    let constants = [kind, stride, records as u32, u32::from(count_va.is_some())];
    let uav = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()) },
        ..Default::default()
    };
    // SAFETY: an open list; buffers of ours and the title's memory, which outlive it.
    unsafe {
        // What wrote the records is done first.
        list.ResourceBarrier(&[uav]);
        list.SetComputeRootSignature(&p.root);
        list.SetPipelineState(&p.pso);
        list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        list.SetComputeRootUnorderedAccessView(1, args_va);
        list.SetComputeRootUnorderedAccessView(2, count_va.unwrap_or(args_va));
        list.SetComputeRootUnorderedAccessView(3, p.scratch_va + at);
        list.Dispatch((records as u32).div_ceil(64), 1, 1);
    }
    // (The scratch buffer was promoted from COMMON to UNORDERED_ACCESS by the dispatch.)
    transition(list, &p.scratch, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
    COUNTS[0].fetch_add(1, Relaxed);
    Some(Clamped { buffer: p.scratch.clone(), offset: at, records: records as u32 })
}

/// Runs the clamped records with `signature`, then gives the scratch buffer back to COMMON (the next clamp, in this
/// list or another, promotes it again).
pub fn execute(list: &ID3D12GraphicsCommandList, signature: &ID3D12CommandSignature, c: &Clamped) {
    // SAFETY: an open list with its state set; the scratch buffer is ours.
    unsafe { list.ExecuteIndirect(signature, c.records, &c.buffer, c.offset, None::<&ID3D12Resource>, 0) };
    transition(list, &c.buffer, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COMMON);
}
