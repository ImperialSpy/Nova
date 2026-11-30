//! The class a reservation declares, and the backing the nova gives it.

/// The protection word the title passes to `XMemVirtualAlloc` (CPU bits in the low byte, GPU bits above).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Protect(pub u32);

impl Protect {
    pub const PAGE_NOACCESS: u32 = 0x01;
    pub const PAGE_READONLY: u32 = 0x02;
    pub const PAGE_READWRITE: u32 = 0x04;
    pub const PAGE_NOCACHE: u32 = 0x200;
    pub const PAGE_WRITECOMBINE: u32 = 0x400;
    pub const GRAPHICS_NOACCESS: u32 = 0x800;
    pub const GRAPHICS_READONLY: u32 = 0x1000;
    pub const GRAPHICS_READWRITE: u32 = 0x2000;
    pub const GRAPHICS_EXECUTE: u32 = 0x4000;
    pub const GRAPHICS_EXECUTE_READ: u32 = 0x8000;
    pub const GRAPHICS_EXECUTE_READWRITE: u32 = 0x10000;
    pub const GRAPHICS_COHERENT: u32 = 0x20000;
    pub const GRAPHICS_NOCACHE: u32 = 0x40000;

    fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
    pub fn cpu_none(self) -> bool {
        self.has(Self::PAGE_NOACCESS)
    }
    pub fn cpu_write_combined(self) -> bool {
        self.has(Self::PAGE_WRITECOMBINE)
    }
    pub fn gpu_none(self) -> bool {
        self.0 & 0x1_f800 == Self::GRAPHICS_NOACCESS || self.0 & 0x1_f800 == 0
    }
    pub fn gpu_writes(self) -> bool {
        self.has(Self::GRAPHICS_READWRITE) || self.has(Self::GRAPHICS_EXECUTE_READWRITE)
    }
    pub fn gpu_reads(self) -> bool {
        self.gpu_writes() || self.has(Self::GRAPHICS_READONLY) || self.has(Self::GRAPHICS_EXECUTE_READ) || self.has(Self::GRAPHICS_EXECUTE)
    }
    pub fn coherent(self) -> bool {
        self.has(Self::GRAPHICS_COHERENT)
    }
}

/// What the console makes of a reservation (graphics-memory-overview's table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// No GPU access: ordinary memory.
    Cpu,
    /// GPU only (the CPU has no access): reached by the GPU through page mappings.
    GpuOnly,
    /// "Garlic": CPU write-combined, GPU non-coherent; `gpu_writes` if the GPU may write it.
    Garlic { gpu_writes: bool },
    /// "Cached garlic": CPU cached, GPU non-coherent.
    CachedGarlic { gpu_writes: bool },
    /// "Onion": CPU cached, GPU coherent.
    Onion { gpu_writes: bool },
}

impl Class {
    /// `graphics`: the reservation was made with XMEM_GRAPHICS. A graphics reservation with no CPU access is the GPU's
    /// alone even when its GPU bits say no access at reservation time: its pages come later, through page mappings
    /// (the title's V: 0x801 with XMEM_GRAPHICS).
    pub fn of(p: Protect, graphics: bool) -> Class {
        if !graphics {
            return Class::Cpu;
        }
        if p.cpu_none() {
            return Class::GpuOnly;
        }
        if !p.gpu_reads() {
            return Class::Cpu;
        }
        let gpu_writes = p.gpu_writes();
        if p.coherent() {
            Class::Onion { gpu_writes }
        } else if p.cpu_write_combined() {
            Class::Garlic { gpu_writes }
        } else {
            Class::CachedGarlic { gpu_writes }
        }
    }
}

/// Where the nova keeps a class on the PC (README's table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Ordinary PC memory, nothing on the card.
    Plain,
    /// Card memory the CPU maps (a GPU upload heap): the title writes where the GPU reads (hypothesis H1).
    CardMapped,
    /// A reserved resource on the card whose pages are mapped from a pool (hypothesis H2).
    CardReserved,
    /// PC memory with a copy on the card, refreshed once per submission (the only class that needs change tracking).
    Tracked,
}

impl Backing {
    /// The backing for a class; `mappable`: the title may map physical pages into it (XMEM_MAPPABLE).
    pub fn for_class(class: Class, mappable: bool) -> Backing {
        match class {
            Class::Cpu => Backing::Plain,
            Class::GpuOnly => Backing::CardReserved,
            // The CPU never reads write-combined memory (it is as slow on the console): it can live on the card.
            // (Mappable or not: pages mapped into it come from the nova's own pools, which live on the card too.)
            Class::Garlic { .. } => {
                let _ = mappable;
                Backing::CardMapped
            }
            // The CPU reads these through its cache: on the card each read would cross the bus.
            Class::CachedGarlic { .. } | Class::Onion { .. } => Backing::Tracked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_slices() {
        // The 32-bit heap's five slices and the GPU window.
        assert_eq!(Class::of(Protect(0x1004), true), Class::CachedGarlic { gpu_writes: false });
        assert_eq!(Class::of(Protect(0x1404), true), Class::Garlic { gpu_writes: false });
        assert_eq!(Class::of(Protect(0x8404), true), Class::Garlic { gpu_writes: false });
        assert_eq!(Class::of(Protect(0x2404), true), Class::Garlic { gpu_writes: true });
        assert_eq!(Class::of(Protect(0x2004), true), Class::CachedGarlic { gpu_writes: true });
        assert_eq!(Class::of(Protect(0x801), true), Class::GpuOnly);
        assert_eq!(Class::of(Protect(0x04), false), Class::Cpu);
        assert_eq!(Class::of(Protect(0x22004), true), Class::Onion { gpu_writes: true });
    }
}

