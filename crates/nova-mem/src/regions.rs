//! The title's reservations, each with its class and backing.

use std::collections::BTreeMap;

use crate::class::{Backing, Class, Protect};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub len: u64,
    pub protect: Protect,
    pub class: Class,
    pub backing: Backing,
    pub mappable: bool,
}

#[derive(Default)]
pub struct Regions {
    by_start: BTreeMap<u64, Region>,
}

impl Regions {
    /// A reservation made (`XMemVirtualAlloc` with MEM_RESERVE): classed and given its backing.
    pub fn reserve(&mut self, start: u64, len: u64, protect: Protect, graphics: bool, mappable: bool) -> &Region {
        let class = Class::of(protect, graphics);
        let backing = Backing::for_class(class, mappable);
        self.by_start.insert(start, Region { start, len, protect, class, backing, mappable });
        &self.by_start[&start]
    }
    /// Released (`VirtualFree` with MEM_RELEASE).
    pub fn release(&mut self, start: u64) -> Option<Region> {
        self.by_start.remove(&start)
    }
    /// The region holding `at`.
    pub fn at(&self, at: u64) -> Option<&Region> {
        self.by_start.range(..=at).next_back().map(|(_, r)| r).filter(|r| at < r.start + r.len)
    }
    /// Bytes per backing, for the report.
    pub fn census(&self) -> Vec<(Backing, u64)> {
        let mut out: Vec<(Backing, u64)> = Vec::new();
        for r in self.by_start.values() {
            match out.iter_mut().find(|e| e.0 == r.backing) {
                Some(e) => e.1 += r.len,
                None => out.push((r.backing, r.len)),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_32_bit_heap_and_the_gpu_window() {
        let mut r = Regions::default();
        r.reserve(0xb3d0000, 27 << 20, Protect(0x8404), true, true);
        r.reserve(0x5_0000_0000, 16 << 30, Protect(0x801), true, true);
        r.reserve(0x1000_0000, 1 << 20, Protect(0x1004), true, true);
        assert_eq!(r.at(0xb3d0000 + 5).unwrap().backing, Backing::CardMapped);
        assert_eq!(r.at(0x5_0000_0000 + (1 << 30)).unwrap().backing, Backing::CardReserved);
        assert_eq!(r.at(0x1000_0000).unwrap().backing, Backing::Tracked);
        assert!(r.at(0x2000_0000).is_none());
    }
}
