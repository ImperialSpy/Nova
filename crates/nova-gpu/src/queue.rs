//! The title's one graphics queue on one host queue (docs/contratos.md 2, 4, 7).
//!
//! Order is the whole point: execute, signal, wait and the page-table changes of CopyPageMappings(Batch)X all go to the
//! same host object, so they reach the same `ID3D12CommandQueue` in the title's order. UpdateTileMappings on a queue is
//! ordered with that queue's work, exactly like the console's page-table update on the GPU timeline (H2, checked in T3).
//!
//! - CPU→GPU (contract 2): what the CPU wrote before a submission is what the GPU reads. Card memory the CPU maps needs
//!   nothing; pages in PC memory the GPU reads through mirror tiles are copied again first (one sweep per submission).
//! - GPU→CPU (contract 3): only after a fence the title waits on. Regions the GPU writes live in card memory
//!   (`Backing::for_class`), so a completed fence needs no copy back; it only moves the page-table bookkeeping
//!   (`nova_mem::PageMappings`) up to the work behind it.
//! - The console queue is not thread-safe (the title serialises); neither is this.

use std::collections::VecDeque;

use crate::memory::{push_run, Host, MemError, TileRun, XMem};
use nova_mem::PAGE;
use nova_mem::mapping::{MapOp, PageMappings};

/// The host's queue, on the same object as the memory host (one `ID3D12CommandQueue` underneath).
pub trait Submit: Host {
    /// ExecuteCommandLists of host command lists (ids the list module hands out).
    fn execute(&mut self, lists: &[u64]);
    /// Signal(fence, value) on the queue.
    fn signal(&mut self, fence: u64, value: u64);
    /// Wait(fence, value) on the queue (GPU-side wait).
    fn wait(&mut self, fence: u64, value: u64);
}

/// One range set of CopyPageMappingsBatchX: `dest` (a GPU-only address in a reserved region) shows pool pages
/// (`pool` = the CPU address of pool page 0; pool page k is `pool + k * PAGE`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageCopy {
    pub dest: u64,
    pub pool: u64,
    pub ops: Vec<MapOp>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueReport {
    pub submissions: u64,
    pub lists: u64,
    pub mapping_batches: u64,
    pub tile_runs: u64,
    pub mirror_refreshes: u64,
    pub signals: u64,
    pub waits: u64,
}

#[derive(Default)]
pub struct Queue {
    /// Executes submitted so far (the position mapping batches and signals are queued after).
    submitted: u64,
    /// Page tables as the GPU sees them once the queue reaches each batch.
    pub mappings: PageMappings,
    /// (fence, value, executes before the signal), in signal order.
    signals: VecDeque<(u64, u64, u64)>,
    pub report: QueueReport,
}

impl Queue {
    /// ExecuteCommandListsX. `written(pc_address)` says whether the CPU wrote a PC memory page since the last sweep
    /// (from the write watch of that memory).
    pub fn execute<H: Submit>(&mut self, mem: &mut XMem<H>, lists: &[u64], written: impl Fn(u64) -> bool) {
        self.report.mirror_refreshes += mem.refresh_mirrors(written);
        mem.host.execute(lists);
        self.submitted += 1;
        self.report.submissions += 1;
        self.report.lists += lists.len() as u64;
    }

    /// CopyPageMappingsX / CopyPageMappingsBatchX: the page tables change after the work already submitted. Each copy
    /// becomes one UpdateTileMappings on the same queue (runs merged where both sides continue).
    pub fn copy_page_mappings<H: Submit>(&mut self, mem: &mut XMem<H>, batch: &[PageCopy]) -> Result<(), MemError> {
        self.report.mapping_batches += 1;
        for c in batch {
            let (block, first) = mem.reserved_tile(c.dest)?;
            let mut runs: Vec<TileRun> = Vec::new();
            let mut dest = first;
            for op in &c.ops {
                match *op {
                    MapOp::Incrementing { first: p, count } => {
                        for k in 0..count {
                            let src = mem.gpu_tile_for_cpu(c.pool + u64::from(p + k) * PAGE)?;
                            push_run(&mut runs, TileRun { dest: dest + k, count: 1, src: Some(src) });
                        }
                        dest += count;
                    }
                    MapOp::Constant { page, count } => {
                        let src = mem.gpu_tile_for_cpu(c.pool + u64::from(page) * PAGE)?;
                        for k in 0..count {
                            push_run(&mut runs, TileRun { dest: dest + k, count: 1, src: Some(src) });
                        }
                        dest += count;
                    }
                    MapOp::Null { count } => {
                        push_run(&mut runs, TileRun { dest, count, src: None });
                        dest += count;
                    }
                    MapOp::Skip { count } => dest += count,
                }
            }
            if !runs.is_empty() {
                self.report.tile_runs += runs.len() as u64;
                mem.host.map_tiles(block, &runs);
            }
            self.mappings.queue(self.submitted, c.dest / PAGE, c.pool, c.ops.clone());
        }
        Ok(())
    }

    /// Signal on the queue: `fence` reaches `value` when the work submitted so far is done.
    pub fn signal<H: Submit>(&mut self, mem: &mut XMem<H>, fence: u64, value: u64) {
        mem.host.signal(fence, value);
        self.signals.push_back((fence, value, self.submitted));
        self.report.signals += 1;
    }

    /// Wait on the queue (GPU waits for another queue's or the CPU's signal).
    pub fn wait<H: Submit>(&mut self, mem: &mut XMem<H>, fence: u64, value: u64) {
        mem.host.wait(fence, value);
        self.report.waits += 1;
    }

    /// The title saw `fence` at `value` (GetCompletedValue / a CPU wait returned): the work behind every signal of
    /// that fence up to `value` is done. Returns the destination pages whose mapping took effect.
    pub fn completed(&mut self, fence: u64, value: u64) -> Vec<u64> {
        let mut done = None;
        self.signals.retain(|&(f, v, at)| {
            if f == fence && v <= value {
                done = Some(done.map_or(at, |d: u64| d.max(at)));
                false
            } else {
                true
            }
        });
        match done {
            Some(at) => self.mappings.reached(at),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::tests::Rec;
    use crate::memory::{MEM_RESERVE, XMEM_GRAPHICS, XMEM_MAPPABLE};

    impl Submit for Rec {
        fn execute(&mut self, lists: &[u64]) {
            self.log.push(format!("exec {lists:?}"));
        }
        fn signal(&mut self, fence: u64, value: u64) {
            self.log.push(format!("signal {fence}={value}"));
        }
        fn wait(&mut self, fence: u64, value: u64) {
            self.log.push(format!("wait {fence}={value}"));
        }
    }

    /// Texture streaming as the title does it: a pool the CPU writes (card memory it maps), pages shown in the V by
    /// CopyPageMappingsX between two submissions, a fence after.
    #[test]
    fn mappings_go_to_the_queue_in_the_titles_order() {
        let mut x = XMem::new(Rec::default());
        let mut q = Queue::default();
        let pool = x.virtual_alloc(0, 64 << 20, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let pages = x.allocate_physical_pages(4);
        x.map_physical_pages(pool, 4, Some(&pages)).unwrap();
        let arena = x.region(pool).unwrap().block;
        let vb = x.region(v).unwrap().block;
        x.host.log.clear();

        q.execute(&mut x, &[1], |_| false);
        let batch = [PageCopy {
            dest: v + 10 * PAGE,
            pool,
            ops: vec![MapOp::Incrementing { first: 0, count: 2 }, MapOp::Skip { count: 1 }, MapOp::Constant { page: 3, count: 2 }],
        }];
        q.copy_page_mappings(&mut x, &batch).unwrap();
        q.execute(&mut x, &[2, 3], |_| false);
        q.signal(&mut x, 77, 1);

        assert_eq!(x.host.log, vec!["exec [1]", &format!("map {} x3", vb.0), "exec [2, 3]", "signal 77=1"]);
        let t0 = x.tile_at(pool).unwrap().1;
        assert_eq!(
            x.host.tiles.last().unwrap().1,
            vec![
                TileRun { dest: 10, count: 2, src: Some((arena, t0)) },
                TileRun { dest: 13, count: 1, src: Some((arena, t0 + 3)) },
                TileRun { dest: 14, count: 1, src: Some((arena, t0 + 3)) },
            ]
        );
        // The bookkeeping moves when the title sees the fence, not before.
        assert_eq!(x.region(v).map(|r| r.start), Some(v));
        assert_eq!(q.mappings.shows(v / PAGE + 10), None);
        assert_eq!(q.completed(77, 0), Vec::<u64>::new());
        let changed = q.completed(77, 1);
        assert_eq!(changed.len(), 4);
        assert_eq!(q.mappings.shows(v / PAGE + 11), Some((pool, 1)));
    }

    /// A pool in PC memory (the big C window): the V gets mirror tiles, and a page the CPU rewrote is copied again
    /// before the next submission, never after it.
    #[test]
    fn mirrors_are_swept_before_the_submission() {
        let mut x = XMem::new(Rec::default());
        x.card_twins = false;
        let mut q = Queue::default();
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let v = x.virtual_alloc(0x20_0000_0000, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).unwrap();
        let pages = x.allocate_physical_pages(2);
        x.map_physical_pages(c, 2, Some(&pages)).unwrap();
        x.host.log.clear();

        q.copy_page_mappings(&mut x, &[PageCopy { dest: v, pool: c, ops: vec![MapOp::Incrementing { first: 0, count: 2 }] }])
            .unwrap();
        // (Written pages are named by where the host sees their pool: PC memory shown at several addresses.)
        let pool = x.host.made.iter().find(|m| m.0 == "ram_pool").unwrap().1.at;
        q.execute(&mut x, &[9], |at| at == pool + PAGE);
        let m = x.host.made.iter().find(|m| m.0 == "page_heap").unwrap().1.id.0;
        let log = &x.host.log;
        assert_eq!(log[0..2], [format!("copy {m}:0"), format!("copy {m}:1")]);
        assert!(log[2].starts_with("map "));
        assert_eq!(log[3..], [format!("copy {m}:1"), "exec [9]".to_string()]);
        assert_eq!(q.report.mirror_refreshes, 1);
    }

    /// A destination outside a reserved region is the title's error, not a silent remap.
    #[test]
    fn a_mapping_into_card_memory_the_cpu_maps_is_refused() {
        let mut x = XMem::new(Rec::default());
        let mut q = Queue::default();
        let pool = x.virtual_alloc(0, 64 << 20, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let r = q.copy_page_mappings(&mut x, &[PageCopy { dest: pool, pool, ops: vec![MapOp::Null { count: 1 }] }]);
        assert_eq!(r, Err(MemError::NotMappable(pool)));
    }
}
