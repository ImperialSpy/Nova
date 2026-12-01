//! Command lists: what the title binds by address, recorded straight into a host list as the backing's resource and
//! offset (docs/contratos.md 5, 6). No copy of the title's memory is made to bind it: the memory already lives where
//! the GPU reads (nova-mem backings).
//!
//! The one place the PC differs is the constant buffer: the console takes any 16-byte address, the host's
//! constant-buffer views want 256 (D3D12_CONSTANT_BUFFER_DATA_PLACEMENT_ALIGNMENT). VIctory copies such buffers to
//! upload memory when the list is submitted (draw.rs `root_view`, descriptor/host.rs). Here, two ways:
//!
//! - [`CbPolicy::GpuCopy`]: the list itself copies the bytes the shader reads into an aligned slot of a card ring
//!   right before the bind (on the GPU timeline, so it reads what the title wrote by then; no CPU read across the bus).
//! - [`CbPolicy::RawView`]: bind a raw view from the 16-byte address below and give the shader the bias to add
//!   (victory-shader's `USER_VIEW_BIAS`, today asked only for root UAVs: needs the translator to read such constant
//!   buffers with raw loads). No copy at all.
//!
//! Views whose address is in PC memory the GPU does not see are refused and counted ([`ListReport::not_on_card`]):
//! with the nova's backings that is a title bug or a class the nova put in the wrong place, and the count says which.

use crate::memory::{Host, MemError, XMem};
use crate::HostAddress;

/// The console's constant-buffer limit (and what a root view of one is taken as when the shader does not say).
pub const CB_MAX: u64 = 64 << 10;
/// The host's constant-buffer alignment.
pub const CB_ALIGN: u64 = 256;
/// Where a host raw view may begin.
pub const RAW_ALIGN: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    Cbv,
    Srv,
    Uav,
}

/// What the host list is asked to record.
pub trait Record {
    fn root_view(&mut self, compute: bool, param: u32, kind: RootKind, at: HostAddress);
    /// A raw (byte address) root view; `bias` = bytes it begins before the title's address (a user-data dword the
    /// translated shader adds).
    fn root_raw(&mut self, compute: bool, param: u32, at: HostAddress, bias: u32);
    /// A slot of `bytes` (256-aligned) in this list's card ring for constant data.
    fn cb_slot(&mut self, bytes: u64) -> HostAddress;
    /// CopyBufferRegion on the list, then a barrier making `dst` readable as constant data.
    fn copy_for_cb(&mut self, dst: HostAddress, src: HostAddress, bytes: u64);
    /// CopyBufferRegion as the title recorded it.
    fn copy_buffer(&mut self, dst: HostAddress, src: HostAddress, bytes: u64);
    /// IASetVertexBuffers: (where, bytes, stride) per slot from `first`.
    fn vertex_buffers(&mut self, first: u32, views: &[(HostAddress, u32, u32)]);
    fn index_buffer(&mut self, at: HostAddress, bytes: u32, format: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CbPolicy {
    #[default]
    GpuCopy,
    RawView,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListReport {
    pub views: u64,
    pub cb_aligned: u64,
    pub cb_copied: u64,
    pub cb_copied_bytes: u64,
    pub cb_raw: u64,
    pub not_on_card: u64,
    pub unknown_address: u64,
}

pub struct List<R: Record> {
    pub host: R,
    pub policy: CbPolicy,
    pub report: ListReport,
}

impl<R: Record> List<R> {
    pub fn new(host: R, policy: CbPolicy) -> Self {
        List { host, policy, report: ListReport::default() }
    }

    fn resolve<H: Host>(&mut self, mem: &XMem<H>, va: u64) -> Result<crate::memory::GpuView, MemError> {
        mem.gpu_address(va).inspect_err(|e| match e {
            MemError::NotOnCard(_) => self.report.not_on_card += 1,
            _ => self.report.unknown_address += 1,
        })
    }

    /// SetGraphics/ComputeRoot{ConstantBuffer,ShaderResource,UnorderedAccess}View. `cb_bytes` = the bytes of the
    /// constant buffer the shader reads (from its metadata), if known.
    pub fn set_root_view<H: Host>(
        &mut self,
        mem: &XMem<H>,
        compute: bool,
        param: u32,
        kind: RootKind,
        va: u64,
        cb_bytes: Option<u64>,
    ) -> Result<(), MemError> {
        let v = self.resolve(mem, va)?;
        self.report.views += 1;
        if kind != RootKind::Cbv || v.at.offset % CB_ALIGN == 0 {
            if kind == RootKind::Cbv {
                self.report.cb_aligned += 1;
            }
            self.host.root_view(compute, param, kind, v.at);
            return Ok(());
        }
        match self.policy {
            CbPolicy::GpuCopy => {
                let bytes = cb_bytes.unwrap_or(CB_MAX).min(CB_MAX).min(v.room).next_multiple_of(16);
                let slot = self.host.cb_slot(bytes.next_multiple_of(CB_ALIGN));
                self.host.copy_for_cb(slot, v.at, bytes);
                self.host.root_view(compute, param, RootKind::Cbv, slot);
                self.report.cb_copied += 1;
                self.report.cb_copied_bytes += bytes;
            }
            CbPolicy::RawView => {
                let bias = v.at.offset % RAW_ALIGN;
                let at = HostAddress { resource: v.at.resource, offset: v.at.offset - bias };
                self.host.root_raw(compute, param, at, bias as u32);
                self.report.cb_raw += 1;
            }
        }
        Ok(())
    }

    /// IASetVertexBuffers: (title address, bytes, stride) per slot.
    pub fn set_vertex_buffers<H: Host>(&mut self, mem: &XMem<H>, first: u32, views: &[(u64, u32, u32)]) -> Result<(), MemError> {
        let mut host = Vec::with_capacity(views.len());
        for &(va, bytes, stride) in views {
            let v = self.resolve(mem, va)?;
            host.push((v.at, bytes.min(v.room.min(u64::from(u32::MAX)) as u32), stride));
        }
        self.report.views += views.len() as u64;
        self.host.vertex_buffers(first, &host);
        Ok(())
    }

    pub fn set_index_buffer<H: Host>(&mut self, mem: &XMem<H>, va: u64, bytes: u32, format: u32) -> Result<(), MemError> {
        let v = self.resolve(mem, va)?;
        self.report.views += 1;
        self.host.index_buffer(v.at, bytes.min(v.room.min(u64::from(u32::MAX)) as u32), format);
        Ok(())
    }

    /// CopyBufferRegion between title addresses (the console's resources are addresses: resource + offset = address).
    pub fn copy_buffer<H: Host>(&mut self, mem: &XMem<H>, dst: u64, src: u64, bytes: u64) -> Result<(), MemError> {
        let (d, s) = (self.resolve(mem, dst)?, self.resolve(mem, src)?);
        self.host.copy_buffer(d.at, s.at, bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::tests::Rec;
    use crate::memory::{MEM_RESERVE, XMEM_GRAPHICS, XMEM_MAPPABLE};

    #[derive(Default)]
    struct Book {
        log: Vec<String>,
        ring: u64,
    }
    impl Record for Book {
        fn root_view(&mut self, c: bool, p: u32, k: RootKind, at: HostAddress) {
            self.log.push(format!("view c{} p{p} {k:?} {}+{:#x}", c as u8, at.resource.0, at.offset));
        }
        fn root_raw(&mut self, c: bool, p: u32, at: HostAddress, bias: u32) {
            self.log.push(format!("raw c{} p{p} {}+{:#x} bias {bias}", c as u8, at.resource.0, at.offset));
        }
        fn cb_slot(&mut self, bytes: u64) -> HostAddress {
            let at = HostAddress { resource: crate::memory::BlockId(999), offset: self.ring };
            self.ring += bytes;
            at
        }
        fn copy_for_cb(&mut self, d: HostAddress, s: HostAddress, b: u64) {
            self.log.push(format!("cbcopy {}+{:#x} <- {}+{:#x} {b}", d.resource.0, d.offset, s.resource.0, s.offset));
        }
        fn copy_buffer(&mut self, d: HostAddress, s: HostAddress, b: u64) {
            self.log.push(format!("copy {}+{:#x} <- {}+{:#x} {b}", d.resource.0, d.offset, s.resource.0, s.offset));
        }
        fn vertex_buffers(&mut self, f: u32, v: &[(HostAddress, u32, u32)]) {
            self.log.push(format!("vb {f} {:?}", v.iter().map(|x| (x.0.resource.0, x.0.offset, x.1, x.2)).collect::<Vec<_>>()));
        }
        fn index_buffer(&mut self, at: HostAddress, b: u32, f: u32) {
            self.log.push(format!("ib {}+{:#x} {b} {f}", at.resource.0, at.offset));
        }
    }

    fn memory() -> (XMem<Rec>, u64, u64) {
        let mut x = XMem::new(Rec::default());
        x.card_twins = false;
        let a = x.virtual_alloc(0, 64 << 20, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        let c = x.virtual_alloc(0, 16 << 30, MEM_RESERVE, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).unwrap();
        (x, a, c)
    }

    #[test]
    fn views_bind_the_backing_itself() {
        let (x, a, _) = memory();
        let b = x.region(a).unwrap().block.0;
        let mut l = List::new(Book::default(), CbPolicy::GpuCopy);
        l.set_root_view(&x, false, 2, RootKind::Srv, a + 0x1234, None).unwrap();
        l.set_root_view(&x, false, 3, RootKind::Cbv, a + 0x300, None).unwrap();
        l.set_vertex_buffers(&x, 0, &[(a + 0x10000, 4096, 32)]).unwrap();
        l.set_index_buffer(&x, a + 0x20000, 600, 42).unwrap();
        assert_eq!(
            l.host.log,
            vec![
                format!("view c0 p2 Srv {b}+0x1234"),
                format!("view c0 p3 Cbv {b}+0x300"),
                format!("vb 0 [({b}, 65536, 4096, 32)]"),
                format!("ib {b}+0x20000 600 42"),
            ]
        );
        assert_eq!((l.report.cb_aligned, l.report.cb_copied), (1, 0));
    }

    #[test]
    fn a_constant_buffer_on_16_bytes_is_copied_on_the_gpu_or_bound_raw() {
        let (x, a, _) = memory();
        let b = x.region(a).unwrap().block.0;
        let mut l = List::new(Book::default(), CbPolicy::GpuCopy);
        l.set_root_view(&x, true, 1, RootKind::Cbv, a + 0x1010, Some(200)).unwrap();
        assert_eq!(l.host.log, vec![format!("cbcopy 999+0x0 <- {b}+0x1010 208"), "view c1 p1 Cbv 999+0x0".to_string()]);
        assert_eq!(l.report.cb_copied_bytes, 208);
        // Near the region's end the copy stops there.
        l.set_root_view(&x, true, 1, RootKind::Cbv, a + (64 << 20) - 0x40, None).unwrap();
        assert!(l.host.log[2].ends_with(" 64"));

        let mut r = List::new(Book::default(), CbPolicy::RawView);
        r.set_root_view(&x, false, 4, RootKind::Cbv, a + 0x101c, None).unwrap();
        assert_eq!(r.host.log, vec![format!("raw c0 p4 {b}+0x1010 bias 12")]);
    }

    #[test]
    fn pc_memory_is_not_bound_for_the_gpu() {
        let (x, _, c) = memory();
        let mut l = List::new(Book::default(), CbPolicy::GpuCopy);
        assert_eq!(l.set_root_view(&x, false, 0, RootKind::Srv, c, None), Err(MemError::NotOnCard(c)));
        assert_eq!(l.set_index_buffer(&x, 0x1234, 4, 42), Err(MemError::NotReserved(0x1234)));
        assert_eq!((l.report.not_on_card, l.report.unknown_address), (1, 1));
        assert!(l.host.log.is_empty());
    }
}
