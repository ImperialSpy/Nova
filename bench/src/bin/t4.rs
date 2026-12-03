//! T4 — a fila e a lista do nova sobre o D3D12 de verdade (2026-11-29).
//!
//! COMO RODAR (Windows, sem o jogo):
//!
//!     cd bench
//!     cargo run --release --bin t4 > t4.txt
//!
//! O que confere (cada linha diz "conferido" ou "NÃO"):
//! 1. Ordem: lista A copia a V para D; CopyPageMappings muda a V; lista B copia a V de novo — tudo enviado sem a CPU
//!    esperar no meio, um fence no fim. A tem de ter visto o mapeamento antigo e B o novo (a ordem do console: a tabela
//!    de páginas muda na linha do tempo da GPU, entre as duas).
//! 2. GPU→CPU depois do fence: a CPU lê D (memória do cartão que ela mapeia) e acha o que a GPU copiou.
//! 3. A janela C (2 GB, mapeável, acima de CARD_MAPPED_MAX: fica na RAM): páginas dela na V por tiles espelho; a CPU
//!    reescreve uma página e a GPU tem de ver a nova na submissão seguinte (sweep antes do execute).
//! 4. Constant buffers em 16 bytes (não 256): a lista copia na GPU para o anel alinhado. Mede o tempo de GPU de N
//!    cópias de 256 B com uma barreira por bind (pior caso, um draw entre cada) e com uma barreira para todas.

#[cfg(not(windows))]
fn main() {
    eprintln!("a bancada T4 só roda no Windows (D3D12)");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::ffi::c_void;

    use nova_bench::*;
    use nova_gpu::HostAddress;
    use nova_gpu::list::{CbPolicy, List, Record, RootKind};
    use nova_gpu::memory::*;
    use nova_gpu::queue::{PageCopy, Queue, Submit};
    use nova_mem::mapping::MapOp;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Memory::{
        MEM_COMMIT as W_COMMIT, MEM_RELEASE as W_RELEASE, MEM_RESERVE as W_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };
    use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    use windows::core::Interface;

    // ---------- o host: o mesmo do t3, mais a fila (Submit) e listas próprias ----------

    enum Blk {
        Heap { _heap: ID3D12Heap, buf: ID3D12Resource, ptr: Option<*mut u8> },
        Reserved { res: ID3D12Resource, va: *mut c_void },
        Ram { va: *mut c_void },
    }

    pub struct D3dHost {
        pub gpu: Gpu,
        next: u32,
        blocks: HashMap<BlockId, Blk>,
        /// Listas do "jogo": (alocador, lista), uma por id; gravadas e enviadas sem esperar.
        lists: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
        pub map_calls: u64,
        pub log: Vec<String>,
    }

    fn err(e: windows::core::Error) -> HostError {
        HostError(format!("{e}"))
    }

    impl D3dHost {
        fn id(&mut self) -> BlockId {
            self.next += 1;
            BlockId(self.next)
        }
        fn mapped_heap(&mut self, bytes: u64, kind: D3D12_HEAP_TYPE, cpu: bool) -> Result<HostBlock, HostError> {
            let bytes = bytes.next_multiple_of(TILE);
            let heap = self.gpu.heap(kind, bytes, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS).map_err(err)?;
            let buf = self.gpu.placed(&heap, 0, bytes, D3D12_RESOURCE_STATE_COMMON).map_err(err)?;
            let ptr = if cpu { Some(map(&buf).map_err(err)?) } else { None };
            let id = self.id();
            let at = ptr.map_or(0, |p| p as u64);
            self.blocks.insert(id, Blk::Heap { _heap: heap, buf, ptr });
            Ok(HostBlock { id, at, bytes })
        }
        pub fn resource(&self, id: BlockId) -> Option<ID3D12Resource> {
            match self.blocks.get(&id)? {
                Blk::Heap { buf, .. } => Some(buf.clone()),
                Blk::Reserved { res, .. } => Some(res.clone()),
                Blk::Ram { .. } => None,
            }
        }
        /// Abre a lista `k` (criando as que faltam). Só depois de a GPU ter acabado com ela.
        fn open(&mut self, k: usize) -> windows::core::Result<ID3D12GraphicsCommandList> {
            while self.lists.len() <= k {
                unsafe {
                    let a: ID3D12CommandAllocator = self.gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                    let l: ID3D12GraphicsCommandList =
                        self.gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)?;
                    l.Close()?;
                    self.lists.push((a, l));
                }
            }
            let (a, l) = &self.lists[k];
            unsafe {
                a.Reset()?;
                l.Reset(a, None)?;
            }
            Ok(l.clone())
        }
        /// Espera a CPU pelo fence da bancada até `value`.
        fn cpu_wait(&self, value: u64) -> windows::core::Result<()> {
            unsafe {
                if self.gpu.fence.GetCompletedValue() < value {
                    self.gpu.fence.SetEventOnCompletion(value, self.gpu.event)?;
                    WaitForSingleObject(self.gpu.event, INFINITE);
                }
                if let Err(e) = self.gpu.device.GetDeviceRemovedReason() {
                    println!("DEVICE REMOVIDO: {e}");
                    self.gpu.print_messages();
                    return Err(e);
                }
            }
            self.gpu.print_messages();
            Ok(())
        }
    }

    impl Host for D3dHost {
        fn card_mapped(&mut self, bytes: u64, _low: bool) -> Result<HostBlock, HostError> {
            self.mapped_heap(bytes, D3D12_HEAP_TYPE_GPU_UPLOAD, true)
        }
        fn card_reserved(&mut self, at: Option<u64>, bytes: u64) -> Result<HostBlock, HostError> {
            let bytes = bytes.next_multiple_of(TILE);
            let res = self.gpu.reserved(bytes).map_err(err)?;
            let mut va = unsafe { VirtualAlloc(at.map(|a| a as *const c_void), bytes as usize, W_RESERVE, PAGE_NOACCESS) };
            if va.is_null() && at.is_some() {
                va = unsafe { VirtualAlloc(None, bytes as usize, W_RESERVE, PAGE_NOACCESS) };
            }
            if va.is_null() {
                return Err(HostError("VirtualAlloc da reserva da V falhou".into()));
            }
            let id = self.id();
            self.blocks.insert(id, Blk::Reserved { res, va });
            Ok(HostBlock { id, at: va as u64, bytes })
        }
        fn page_heap(&mut self, tiles: u32, cpu_view: bool) -> Result<HostBlock, HostError> {
            let kind = if cpu_view { D3D12_HEAP_TYPE_GPU_UPLOAD } else { D3D12_HEAP_TYPE_DEFAULT };
            self.mapped_heap(u64::from(tiles) * TILE, kind, cpu_view)
        }
        fn ram(&mut self, at: Option<u64>, bytes: u64, _low: bool) -> Result<HostBlock, HostError> {
            let mut va =
                unsafe { VirtualAlloc(at.map(|a| a as *const c_void), bytes as usize, W_RESERVE | W_COMMIT, PAGE_READWRITE) };
            if va.is_null() && at.is_some() {
                va = unsafe { VirtualAlloc(None, bytes as usize, W_RESERVE | W_COMMIT, PAGE_READWRITE) };
            }
            if va.is_null() {
                return Err(HostError("VirtualAlloc de RAM falhou".into()));
            }
            let id = self.id();
            self.blocks.insert(id, Blk::Ram { va });
            Ok(HostBlock { id, at: va as u64, bytes })
        }
        fn release(&mut self, block: BlockId) {
            match self.blocks.remove(&block) {
                Some(Blk::Reserved { va, .. }) | Some(Blk::Ram { va }) => unsafe {
                    let _ = VirtualFree(va, 0, W_RELEASE);
                },
                _ => {}
            }
        }
        fn map_tiles(&mut self, reserved: BlockId, runs: &[TileRun]) {
            let Some(Blk::Reserved { res, .. }) = self.blocks.get(&reserved) else {
                return;
            };
            let mut by_heap: Vec<(BlockId, Vec<TileRun>)> = Vec::new();
            let mut nulls: Vec<TileRun> = Vec::new();
            for r in runs {
                match r.src {
                    Some((b, _)) => match by_heap.iter_mut().find(|e| e.0 == b) {
                        Some(e) => e.1.push(*r),
                        None => by_heap.push((b, vec![*r])),
                    },
                    None => nulls.push(*r),
                }
            }
            if by_heap.is_empty() && !nulls.is_empty() {
                match self.blocks.iter().find(|(_, v)| matches!(v, Blk::Heap { .. })) {
                    Some((&b, _)) => by_heap.push((b, Vec::new())),
                    None => return,
                }
            }
            if let Some(first) = by_heap.first_mut() {
                first.1.extend(nulls);
            }
            for (b, rs) in &by_heap {
                let Some(Blk::Heap { _heap: heap, .. }) = self.blocks.get(b) else {
                    continue;
                };
                let mut coords = Vec::new();
                let mut sizes = Vec::new();
                let mut flags = Vec::new();
                let mut starts = Vec::new();
                let mut counts = Vec::new();
                for r in rs {
                    coords.push(D3D12_TILED_RESOURCE_COORDINATE { X: r.dest, Y: 0, Z: 0, Subresource: 0 });
                    sizes.push(D3D12_TILE_REGION_SIZE { NumTiles: r.count, ..Default::default() });
                    match r.src {
                        Some((_, tile)) => {
                            flags.push(D3D12_TILE_RANGE_FLAG_NONE);
                            starts.push(tile);
                        }
                        None => {
                            flags.push(D3D12_TILE_RANGE_FLAG_NULL);
                            starts.push(0);
                        }
                    }
                    counts.push(r.count);
                }
                let n = rs.len() as u32;
                unsafe {
                    self.gpu.queue.UpdateTileMappings(
                        res,
                        n,
                        Some(coords.as_ptr()),
                        Some(sizes.as_ptr()),
                        heap,
                        n,
                        Some(flags.as_ptr()),
                        Some(starts.as_ptr()),
                        Some(counts.as_ptr()),
                        D3D12_TILE_MAPPING_FLAG_NONE,
                    );
                }
                self.map_calls += 1;
            }
            self.log.push(format!("map x{}", runs.len()));
        }
        fn copy_to_tile(&mut self, block: BlockId, tile: u32, from: u64) {
            if let Some(Blk::Heap { ptr: Some(p), .. }) = self.blocks.get(&block) {
                unsafe { std::ptr::copy_nonoverlapping(from as *const u8, p.add(tile as usize * TILE as usize), TILE as usize) };
            }
            self.log.push("copy".into());
        }
    }

    impl Submit for D3dHost {
        fn execute(&mut self, lists: &[u64]) {
            let mut all = Vec::new();
            for &k in lists {
                let l = &self.lists[k as usize].1;
                unsafe { l.Close().expect("Close") };
                all.push(Some(l.cast::<ID3D12CommandList>().expect("lista")));
            }
            unsafe { self.gpu.queue.ExecuteCommandLists(&all) };
            self.log.push(format!("exec {lists:?}"));
        }
        fn signal(&mut self, _fence: u64, value: u64) {
            unsafe { self.gpu.queue.Signal(&self.gpu.fence, value).expect("Signal") };
            self.log.push(format!("signal {value}"));
        }
        fn wait(&mut self, _fence: u64, value: u64) {
            unsafe { self.gpu.queue.Wait(&self.gpu.fence, value).expect("Wait") };
        }
    }

    // ---------- a lista: o que nova_gpu::list pede, gravado e depois tocado numa lista D3D12 ----------

    #[derive(Debug)]
    enum Op {
        View,
        CbCopy { dst: HostAddress, src: HostAddress, bytes: u64 },
        Copy { dst: HostAddress, src: HostAddress, bytes: u64 },
    }

    struct Book {
        ops: Vec<Op>,
        ring: BlockId,
        next: u64,
    }
    impl Record for Book {
        fn root_view(&mut self, _: bool, _: u32, _: RootKind, _: HostAddress) {
            self.ops.push(Op::View);
        }
        fn root_raw(&mut self, _: bool, _: u32, _: HostAddress, _: u32) {
            self.ops.push(Op::View);
        }
        fn cb_slot(&mut self, bytes: u64) -> HostAddress {
            let at = HostAddress { resource: self.ring, offset: self.next };
            self.next += bytes;
            at
        }
        fn copy_for_cb(&mut self, dst: HostAddress, src: HostAddress, bytes: u64) {
            self.ops.push(Op::CbCopy { dst, src, bytes });
        }
        fn copy_buffer(&mut self, dst: HostAddress, src: HostAddress, bytes: u64) {
            self.ops.push(Op::Copy { dst, src, bytes });
        }
        fn vertex_buffers(&mut self, _: u32, _: &[(HostAddress, u32, u32)]) {
            self.ops.push(Op::View);
        }
        fn index_buffer(&mut self, _: HostAddress, _: u32, _: u32) {
            self.ops.push(Op::View);
        }
    }

    /// Toca as operações na lista D3D12 aberta `l`. `batched`: as cópias de constant buffer de seguida, uma barreira
    /// para todas; senão uma barreira por bind (o anel vai a VERTEX_AND_CONSTANT_BUFFER e volta a COPY_DEST).
    fn replay(h: &D3dHost, l: &ID3D12GraphicsCommandList, ops: &[Op], ring: &ID3D12Resource, batched: bool) {
        let res = |a: &HostAddress| h.resource(a.resource).expect("bloco sem recurso");
        let mut ring_is_cb = false;
        let to_cb = transition(ring, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        let to_copy = transition(ring, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER, D3D12_RESOURCE_STATE_COPY_DEST);
        unsafe {
            for op in ops {
                match op {
                    Op::CbCopy { dst, src, bytes } => {
                        if ring_is_cb {
                            l.ResourceBarrier(std::slice::from_ref(&to_copy));
                            ring_is_cb = false;
                        }
                        l.CopyBufferRegion(ring, dst.offset, &res(src), src.offset, *bytes);
                        if !batched {
                            l.ResourceBarrier(std::slice::from_ref(&to_cb));
                            ring_is_cb = true;
                        }
                    }
                    Op::Copy { dst, src, bytes } => l.CopyBufferRegion(&res(dst), dst.offset, &res(src), src.offset, *bytes),
                    Op::View => {}
                }
            }
            if !ring_is_cb && ops.iter().any(|o| matches!(o, Op::CbCopy { .. })) {
                l.ResourceBarrier(std::slice::from_ref(&to_cb));
                ring_is_cb = true;
            }
            if ring_is_cb {
                // De volta a COPY_DEST (o anel começa cada lista assim).
                l.ResourceBarrier(std::slice::from_ref(&to_copy));
            }
        }
    }

    fn page_bytes(page: u64, salt: u64) -> Vec<u8> {
        (0..TILE / 4).flat_map(|w| word(page.wrapping_mul(0x9e37_79b9).wrapping_add(salt), w).to_le_bytes()).collect()
    }

    /// A CPU lê `n` páginas de memória do cartão que ela mapeia (lento: só para conferir).
    fn cpu_read(at: u64, bytes: u64) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(at as *const u8, bytes as usize) }.to_vec()
    }

    fn verdict(ok: bool) -> &'static str {
        if ok { "conferido" } else { "NÃO" }
    }

    fn pages_equal(got: &[u8], want: &[u8]) -> (bool, usize) {
        let wrong = got.chunks(TILE as usize).zip(want.chunks(TILE as usize)).filter(|(a, b)| a != b).count();
        (wrong == 0 && got.len() == want.len(), wrong)
    }

    pub fn main() -> windows::core::Result<()> {
        let gpu = Gpu::new(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        if !gpu.gpu_upload_supported() {
            println!("GPU upload heap não suportado (ReBAR ligado na BIOS?)");
            return Ok(());
        }
        let host = D3dHost { gpu, next: 0, blocks: HashMap::new(), lists: Vec::new(), map_calls: 0, log: Vec::new() };
        let mut x = XMem::new(host);
        let mut q = Queue::default();
        let mut value = 0u64;
        let flags = XMEM_GRAPHICS | XMEM_MAPPABLE;
        let kind = MEM_RESERVE | MEM_64K_PAGES;

        // Pool (WC, a CPU escreve), V (só GPU), D (a GPU escreve, a CPU lê depois do fence).
        let pool_pages = 512u64;
        let pool = x.virtual_alloc(0, pool_pages * TILE, kind, flags, 0x2404).expect("pool");
        let v = x.virtual_alloc(0, 1 << 30, kind, flags, 0x801).expect("V");
        let d = x.virtual_alloc(0, 64 * MB, kind, flags, 0x2404).expect("D");
        let pp = x.allocate_physical_pages(pool_pages);
        x.map_physical_pages(pool, pool_pages, Some(&pp)).expect("map do pool");
        let src: Vec<u8> = (0..pool_pages).flat_map(|p| page_bytes(p, 7)).collect();
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), pool as *mut u8, src.len()) };
        store_fence();
        let ring = x.host.page_heap(64, false).expect("anel");
        let ring_res = x.host.resource(ring.id).expect("anel");
        let page = |p: u64| src[(p * TILE) as usize..((p + 1) * TILE) as usize].to_vec();

        // ---------- 1 e 2: ordem e GPU→CPU ----------
        println!("1. ordem: lista A, CopyPageMappings, lista B, fence (sem a CPU esperar no meio)");
        let n = 16u32;
        q.copy_page_mappings(&mut x, &[PageCopy { dest: v, pool, ops: vec![MapOp::Incrementing { first: 100, count: n }] }])
            .expect("mapa 1");
        let mut a = List::new(Book { ops: Vec::new(), ring: ring.id, next: 0 }, CbPolicy::GpuCopy);
        a.copy_buffer(&x, d, v, u64::from(n) * TILE).expect("cópia A");
        let la = x.host.open(0)?;
        replay(&x.host, &la, &a.host.ops, &ring_res, true);
        q.execute(&mut x, &[0], |_| false);
        q.copy_page_mappings(
            &mut x,
            &[PageCopy { dest: v, pool, ops: vec![MapOp::Incrementing { first: 300, count: n / 2 }, MapOp::Constant { page: 5, count: n / 2 }] }],
        )
        .expect("mapa 2");
        let mut b = List::new(Book { ops: Vec::new(), ring: ring.id, next: 0 }, CbPolicy::GpuCopy);
        b.copy_buffer(&x, d + 32 * MB, v, u64::from(n) * TILE).expect("cópia B");
        let lb = x.host.open(1)?;
        replay(&x.host, &lb, &b.host.ops, &ring_res, true);
        q.execute(&mut x, &[1], |_| false);
        value += 1;
        q.signal(&mut x, 1, value);
        println!("   ordem pedida à fila: {:?}", &x.host.log[x.host.log.len().saturating_sub(5)..]);
        x.host.cpu_wait(value)?;
        let changed = q.completed(1, value);
        println!("   páginas da V cujo mapeamento passou a valer no fence: {}", changed.len());
        let want_a: Vec<u8> = (100..100 + u64::from(n)).flat_map(&page).collect();
        let want_b: Vec<u8> = (300..300 + u64::from(n / 2)).flat_map(&page).chain((0..n / 2).flat_map(|_| page(5))).collect();
        let (ok_a, wa) = pages_equal(&cpu_read(d, u64::from(n) * TILE), &want_a);
        let (ok_b, wb) = pages_equal(&cpu_read(d + 32 * MB, u64::from(n) * TILE), &want_b);
        println!("   A viu o mapeamento antigo: {} ({wa} páginas erradas)", verdict(ok_a));
        println!("   B viu o novo (8 crescentes + 8 constantes): {} ({wb} páginas erradas)", verdict(ok_b));
        println!("2. GPU→CPU depois do fence (a CPU leu D direto): {}", verdict(ok_a && ok_b));

        // ---------- 3: a janela C na RAM, espelhada para a V ----------
        println!("3. janela C (2 GB, na RAM) → V por tiles espelho");
        let c = x.virtual_alloc(0, 2 << 30, kind, flags, 0x2404).expect("C");
        let rc = x.region(c).expect("C").clone();
        println!("   C: {:?}, compromisso {:?}", rc.backing, rc.compromise);
        let cp = x.allocate_physical_pages(8);
        x.map_physical_pages(c, 8, Some(&cp)).expect("map em C");
        let csrc: Vec<u8> = (0..8).flat_map(|p| page_bytes(p, 11)).collect();
        unsafe { std::ptr::copy_nonoverlapping(csrc.as_ptr(), c as *mut u8, csrc.len()) };
        let vc = v + 512 * MB;
        q.copy_page_mappings(&mut x, &[PageCopy { dest: vc, pool: c, ops: vec![MapOp::Incrementing { first: 0, count: 8 }] }])
            .expect("mapa C");
        // A CPU reescreve a página 3 de C depois do mapeamento; a submissão seguinte tem de levá-la.
        let fresh = page_bytes(3, 99);
        unsafe { std::ptr::copy_nonoverlapping(fresh.as_ptr(), (c + 3 * TILE) as *mut u8, TILE as usize) };
        let mut l3 = List::new(Book { ops: Vec::new(), ring: ring.id, next: 0 }, CbPolicy::GpuCopy);
        l3.copy_buffer(&x, d, vc, 8 * TILE).expect("cópia C");
        let lc = x.host.open(0)?;
        replay(&x.host, &lc, &l3.host.ops, &ring_res, true);
        let page3 = c + 3 * TILE;
        q.execute(&mut x, &[0], |at| at == page3);
        value += 1;
        q.signal(&mut x, 1, value);
        x.host.cpu_wait(value)?;
        q.completed(1, value);
        let mut want_c = csrc.clone();
        want_c[(3 * TILE) as usize..(4 * TILE) as usize].copy_from_slice(&fresh);
        let (ok_c, wc) = pages_equal(&cpu_read(d, 8 * TILE), &want_c);
        println!("   GPU leu C pela V, com a página reescrita: {} ({wc} erradas); espelhos {}, recópias {}",
            verdict(ok_c), x.report.mirrored_pages, q.report.mirror_refreshes);

        // ---------- 4: constant buffers em 16 bytes ----------
        let binds = env_u64("NOVA_CB_BINDS", 4000);
        println!("4. {binds} constant buffers de 256 B em endereços de 16 bytes, cópia na GPU para o anel");
        let mut queries: Option<ID3D12QueryHeap> = None;
        unsafe {
            x.host.gpu.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                &mut queries,
            )?;
        }
        let queries = queries.expect("query heap");
        let stamps = x.host.gpu.buffer(D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
        for batched in [false, true] {
            let mut l = List::new(Book { ops: Vec::new(), ring: ring.id, next: 0 }, CbPolicy::GpuCopy);
            for k in 0..binds {
                // Dentro do pool (o que a CPU escreveu), em 16 bytes que não são 256.
                let at = pool + (k % 1000) * 512 + 16;
                l.set_root_view(&x, false, 1, RootKind::Cbv, at, Some(256)).expect("cb");
            }
            let used = l.host.next;
            if used > ring.bytes {
                println!("   anel pequeno ({} MB) para {binds} binds; use NOVA_CB_BINDS menor", ring.bytes / MB);
                break;
            }
            let lt = x.host.open(0)?;
            unsafe { lt.EndQuery(&queries, D3D12_QUERY_TYPE_TIMESTAMP, 0) };
            replay(&x.host, &lt, &l.host.ops, &ring_res, batched);
            unsafe {
                lt.EndQuery(&queries, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                lt.ResolveQueryData(&queries, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &stamps, 0);
            }
            q.execute(&mut x, &[0], |_| false);
            value += 1;
            q.signal(&mut x, 1, value);
            x.host.cpu_wait(value)?;
            let secs = unsafe {
                let t = map(&stamps)?.cast::<u64>();
                let (t0, t1) = (t.read(), t.add(1).read());
                stamps.Unmap(0, None);
                t1.saturating_sub(t0) as f64 / x.host.gpu.ticks_per_sec as f64
            };
            // Confere o anel: cada slot = os 256 bytes do pool naquele endereço.
            let lr = x.host.open(0)?;
            let back = x.host.gpu.buffer(D3D12_HEAP_TYPE_READBACK, used, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
            unsafe { lr.CopyBufferRegion(&back, 0, &ring_res, 0, used) };
            q.execute(&mut x, &[0], |_| false);
            value += 1;
            q.signal(&mut x, 1, value);
            x.host.cpu_wait(value)?;
            let got = unsafe { std::slice::from_raw_parts(map(&back)?, used as usize) }.to_vec();
            unsafe { back.Unmap(0, None) };
            let wrong = (0..binds)
                .filter(|&k| {
                    let s = ((k % 1000) * 512 + 16) as usize;
                    got[(k * 256) as usize..(k * 256 + 256) as usize] != src[s..s + 256]
                })
                .count();
            println!(
                "   {}: {:.3} ms de GPU ({:.2} µs por bind); bytes {}",
                if batched { "uma barreira para todos" } else { "uma barreira por bind" },
                secs * 1e3,
                secs * 1e6 / binds as f64,
                if wrong == 0 { "conferidos".to_string() } else { format!("NÃO ({wrong} slots errados)") }
            );
            println!("   relatório da lista: {:?}", l.report);
        }

        println!("\nrelatório da fila: {:?}", q.report);
        println!("relatório da memória: {:?}", x.report);
        println!("UpdateTileMappings: {} chamadas", x.host.map_calls);
        Ok(())
    }
}
