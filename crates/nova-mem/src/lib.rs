//! nova-mem: the title's memory as the console declares it, and where each part lives on the PC.
//!
//! Everything here is decided at reservation time from what the title asks of `XMemVirtualAlloc` (the page
//! protection, coherence and write-combining are fixed when the range is reserved). See docs/contratos.md.

pub mod class;
pub mod mapping;
pub mod regions;
pub mod stamps;

pub use class::{Backing, Class, Protect};
pub use mapping::{MapOp, PageMappings};
pub use regions::{Region, Regions};

/// The console's page, and the unit of every table here.
pub const PAGE: u64 = 64 << 10;
