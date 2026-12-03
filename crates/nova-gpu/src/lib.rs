//! nova-gpu: the console's D3D12.X objects on the host's D3D12, with the nova's memory backings (nova-mem).
//!
//! Skeleton (docs/plano.md step 3). Modules, each to be filled from the console contracts (docs/contratos.md):
//! - `memory` (feito em 2026-11-29, sÃ³ a contabilidade + o trait `Host`): XMemVirtualAlloc / XMemAllocatePhysicalPages / XMemMapPhysicalPages / RegisterPagePoolX on the nova's
//!   backings: CardMapped = a GPU upload heap whose mapped pointer the title gets (H1); CardReserved = a reserved
//!   buffer on the card, its pages from pool heaps (H2); Tracked = PC memory + card copy refreshed by one sweep per
//!   submission; Plain = PC memory.
//! - `queue` (feito em 2026-11-29: ordem, sweep dos espelhos, CopyPageMappings â†’ UpdateTileMappings, fences): the one graphics queue (not thread-safe on the console: the title serialises), ExecuteCommandListsX,
//!   Signal/Wait, CopyPageMappings(Batch)X queued in order (nova_mem::PageMappings) and turned into UpdateTileMappings.
//! - `list` (feito em 2026-11-29: endereÃ§os â†’ recurso + offset, CB desalinhado por cÃ³pia na GPU ou view crua): command lists recorded straight into host lists; addresses the title binds resolve to the backing's
//!   resource + offset (no fills for memory that already lives where the GPU reads).
//! - `shaders`: the translated program from nvrt-shader, its user data and descriptors bound by address.
//! - `fence`: GPUâ†’CPU visibility only where the title waits (the console's contract).

pub mod memory;
pub mod list;
pub mod queue;

pub use nova_mem as mem;

/// Where a title GPU address resolves to on the host: the backing's resource and the offset in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostAddress {
    /// The block whose host resource holds it (a buffer over a GPU upload heap, or a reserved buffer).
    pub resource: memory::BlockId,
    pub offset: u64,
}
