//! The GPU's page tables of `Backing::CardReserved` regions, changed on the GPU's timeline (CopyPageMappingsX: "the
//! GPU pipeline is flushed before page table updates are performed"). A batch is queued with the queue position it
//! follows, and becomes the mapping when the queue reaches it; the host side turns each applied op into
//! `UpdateTileMappings` on the same queue (hypothesis H2).

use std::collections::{BTreeMap, VecDeque};

/// One range of a CopyPageMappings batch (D3D12XBOX_PAGE_MAPPING_RANGE_TYPE).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapOp {
    /// `count` destination pages from pool page `first` on.
    Incrementing { first: u32, count: u32 },
    /// `count` destination pages, all showing pool page `page`.
    Constant { page: u32, count: u32 },
    /// `count` destination pages unmapped.
    Null { count: u32 },
    /// `count` destination pages left as they are.
    Skip { count: u32 },
}

impl MapOp {
    fn count(self) -> u32 {
        match self {
            MapOp::Incrementing { count, .. } | MapOp::Constant { count, .. } | MapOp::Null { count } | MapOp::Skip { count } => count,
        }
    }
}

struct Pending {
    after: u64,
    dest_page: u64,
    pool: u64,
    ops: Vec<MapOp>,
}

/// Destination page → (pool id, pool page), as the GPU sees it now.
#[derive(Default)]
pub struct PageMappings {
    now: BTreeMap<u64, (u64, u32)>,
    pending: VecDeque<Pending>,
}

impl PageMappings {
    /// A batch submitted to the queue after work `after` (the queue's submission counter).
    pub fn queue(&mut self, after: u64, dest_page: u64, pool: u64, ops: Vec<MapOp>) {
        self.pending.push_back(Pending { after, dest_page, pool, ops });
    }

    /// The queue finished work up to `done`: the batches behind it take effect, in order. Returns the destination
    /// pages whose mapping changed (what the host must remap, and what any copy of them must forget).
    pub fn reached(&mut self, done: u64) -> Vec<u64> {
        let mut changed = Vec::new();
        while self.pending.front().is_some_and(|p| p.after <= done) {
            let p = self.pending.pop_front().unwrap();
            let mut at = p.dest_page;
            for op in &p.ops {
                for k in 0..u64::from(op.count()) {
                    let page = at + k;
                    let before = self.now.get(&page).copied();
                    let after = match *op {
                        MapOp::Incrementing { first, .. } => Some((p.pool, first + k as u32)),
                        MapOp::Constant { page: pp, .. } => Some((p.pool, pp)),
                        MapOp::Null { .. } => None,
                        MapOp::Skip { .. } => before,
                    };
                    if after != before {
                        match after {
                            Some(m) => self.now.insert(page, m),
                            None => self.now.remove(&page),
                        };
                        changed.push(page);
                    }
                }
                at += u64::from(op.count());
            }
        }
        changed
    }

    /// What the GPU sees at destination page `page`.
    pub fn shows(&self, page: u64) -> Option<(u64, u32)> {
        self.now.get(&page).copied()
    }

    /// Every destination page showing pool page `pool_page` of `pool` (the CPU writes the pool; these must know).
    pub fn shown_at(&self, pool: u64, pool_page: u32) -> Vec<u64> {
        self.now.iter().filter(|(_, m)| **m == (pool, pool_page)).map(|(&d, _)| d).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_wait_for_the_queue() {
        let mut m = PageMappings::default();
        m.queue(5, 100, 1, vec![MapOp::Incrementing { first: 7, count: 2 }, MapOp::Skip { count: 1 }, MapOp::Constant { page: 3, count: 2 }]);
        assert_eq!(m.reached(4), Vec::<u64>::new());
        assert_eq!(m.shows(100), None);
        assert_eq!(m.reached(5), vec![100, 101, 103, 104]);
        assert_eq!(m.shows(101), Some((1, 8)));
        assert_eq!(m.shown_at(1, 3), vec![103, 104]);
        m.queue(6, 103, 1, vec![MapOp::Null { count: 1 }]);
        assert_eq!(m.reached(9), vec![103]);
        assert_eq!(m.shows(103), None);
    }
}
