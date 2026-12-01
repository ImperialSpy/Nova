//! What a command list records into on the host (the Windows crate's lists implement it), and the records the nova
//! writes into descriptor slots of the title's heaps.
//!
//! A render target view's slot holds a record of ours: a tag, the title's resource object, the view's description.
//! A descriptor copy is then a copy of bytes (as on the console, where a title may move descriptors itself).

use crate::object::This;

/// Recording on the host.
pub trait HostList: Send {
    /// After the title's Reset (the queue finished with the list).
    fn reset(&mut self);
    fn close(&mut self);
    /// ClearRenderTargetView of the view `view` (a [`TargetRecord`]) to `color`.
    fn clear_target(&mut self, view: &TargetRecord, color: [f32; 4]);
    fn as_any(&mut self) -> &mut dyn std::any::Any;
    /// ClearDepthStencilView: `flags` 1 depth, 2 stencil.
    fn clear_depth(&mut self, _view: &TargetRecord, _flags: u32, _depth: f32, _stencil: u8) {}
    /// The rest of the list's state and work, as the title records it (decoded; addresses are title addresses).
    fn command(&mut self, _c: &Command<'_>) {}
    /// A wait for a memory value follows (queue.rs): what was recorded so far becomes a part of its own, run before
    /// the wait is met, and recording goes on in a new part with the same state. False: the list cannot be cut (the
    /// wait is then not honoured).
    fn cut(&mut self) -> bool {
        false
    }
    /// How many parts the list has: its cuts plus one.
    fn parts(&mut self) -> usize {
        1
    }
}

/// D3D12_VIEWPORT.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

/// RECT.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// D3D12_INDEX_BUFFER_VIEW.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexView {
    pub address: u64,
    pub size: u32,
    pub format: u32,
}

/// D3D12_VERTEX_BUFFER_VIEW.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VertexView {
    pub address: u64,
    pub size: u32,
    pub stride: u32,
}

/// Which root view a root view call sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootView {
    Constants,
    Resource,
    Unordered,
}

/// D3D12_TEXTURE_COPY_LOCATION (48 bytes on both PC and console): `kind` 0 = SUBRESOURCE_INDEX (low 32 bits of
/// `offset`), 1 = PLACED_FOOTPRINT (`offset`, `format`, `width`, `height`, `depth`, `row_pitch`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyLocation {
    pub resource: This,
    pub kind: u32,
    pub offset: u64,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub row_pitch: u32,
}
const _: () = assert!(size_of::<CopyLocation>() == 48);

/// One recorded command. `compute`: the compute root (else graphics).
#[derive(Debug, PartialEq)]
pub enum Command<'a> {
    Topology(u32),
    Viewports(&'a [Viewport]),
    Scissors(&'a [Rect]),
    BlendFactor([f32; 4]),
    StencilRef(u32),
    DepthBounds(f32, f32),
    /// SetPipelineState: one of our pipeline objects ([`crate::things::Thing`]).
    Pipeline(This),
    /// SetDescriptorHeaps: our heaps.
    Heaps(&'a [This]),
    /// SetGraphics/ComputeRootSignature (the pipeline carries what the nova needs; kept for completeness).
    RootSignature { compute: bool, signature: This },
    Table { compute: bool, slot: u32, handle: u64 },
    Constants { compute: bool, slot: u32, offset: u32, values: &'a [u32] },
    View { compute: bool, kind: RootView, slot: u32, address: u64 },
    IndexBuffer(Option<IndexView>),
    /// `views` None: those slots emptied.
    VertexBuffers { start: u32, count: u32, views: Option<&'a [VertexView]> },
    /// OMSetRenderTargets: the views' records (None: a slot without one), and the depth view's.
    Targets { targets: &'a [Option<TargetRecord>], depth: Option<TargetRecord> },
    Draw { vertices: u32, instances: u32, first: u32, first_instance: u32 },
    DrawIndexed { indices: u32, instances: u32, first: u32, base: i32, first_instance: u32 },
    Dispatch { x: u32, y: u32, z: u32 },
    /// DispatchMesh: the console numbers mesh groups in x only.
    DispatchMesh { x: u32 },
    /// ExecuteIndirect of a one-argument signature: `kind` in PC numbering (0 draw, 1 indexed draw, 2 dispatch, 10
    /// mesh dispatch), records `stride` bytes apart at title address `arguments`, at most `max`, the count at title
    /// address `count` if the title gives one.
    Indirect { kind: u32, stride: u32, max: u32, arguments: u64, count: Option<u64> },
    /// A copy of title memory `len` bytes from `src` to `dst` (title addresses), done by the GPU at this point of the
    /// list, as on the console (CopyMemoryX, CopyBufferRegion, CopyResource of buffers).
    Copy { dst: u64, src: u64, len: u64 },
    /// CopyTextureRegion / CopyTextureRegionX (buffer-to-texture or texture-to-texture).
    CopyTexture { dst: CopyLocation, x: u32, y: u32, z: u32, src: CopyLocation, src_box: Option<[u32; 6]> },
    /// CopyResource / CopyResourceX between textures (buffers use [`Command::Copy`]).
    CopyResourceTex { dst: This, src: This },
    /// ClearUnorderedAccessViewUint.
    ClearUavUint { gpu_handle: u64, cpu_handle: u64, resource: This, values: [u32; 4], rects: &'a [Rect] },
    /// ClearUnorderedAccessViewFloat.
    ClearUavFloat { gpu_handle: u64, cpu_handle: u64, resource: This, values: [f32; 4], rects: &'a [Rect] },
    /// A barrier the nova does not decode further: every earlier write is done before what follows.
    Barrier,
}

/// Tag of our records in descriptor slots.
pub const TARGET_TAG: u32 = 0x6e6f_7661; // "nova"

/// What a render target (or depth) view's slot holds: the resource and the view description's words (format,
/// dimension, then the dimension's fields), `described` 0 when the title passed none.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRecord {
    pub tag: u32,
    pub described: u32,
    pub resource: u64,
    pub desc: [u32; 6],
}
const _: () = assert!(size_of::<TargetRecord>() == 40);

impl TargetRecord {
    pub fn resource(&self) -> This {
        self.resource as This
    }
}

/// The record at a descriptor handle, if it is one of ours.
pub fn target_at(handle: u64) -> Option<TargetRecord> {
    if handle == 0 {
        return None;
    }
    // SAFETY: a descriptor slot of a heap (128 bytes per target view slot).
    let r = unsafe { (handle as *const TargetRecord).read_unaligned() };
    (r.tag == TARGET_TAG && r.resource != 0).then_some(r)
}
