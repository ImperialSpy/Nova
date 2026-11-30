//! nova-d3d12x: the console's D3D12.X objects as the title's code sees them (docs/plano.md, virada de 2026-11-29).
//!
//! The title calls methods through each object's function table, by slot, and its inlined code reads a few fields
//! of some objects directly (the command list's put pointer and limits: it writes packets inline while they allow,
//! and calls the method otherwise). This crate is the platform-free core: the object header and tables
//! ([`object`]), the slots the title uses and what each is ([`slots`]), the command list's header ([`list`]). The
//! D3D12 side (the host device, the lists recorded into host lists, memory through nova-gpu) is a Windows-only crate
//! on top of it, as the benches are.
//!
//! Sources of the layout and the slots: the title's calls in the runs (methods not written log their slot and
//! caller), the VIctory layer's tables (only as a reference of offsets: the code here is the nova's), the PC's D3D12
//! interface order (the console's tables begin with it), the console ABI as the title uses it for the console's additions
//! (nothing copied).

pub mod device;
pub mod fence;
pub mod format;
pub mod frame;
pub mod heap;
pub mod host;
pub mod list;
pub mod object;
pub mod pipeline;
pub mod queue;
pub mod resource;
pub mod slots;
pub mod things;
pub mod view;
