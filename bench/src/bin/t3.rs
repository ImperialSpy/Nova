//! T3 — o back end de memória do nova sobre o D3D12 de verdade (docs/plano.md, passo 3).
//!
//! COMO RODAR (Windows, sem o jogo):
//!
//!     cd bench
//!     cargo run --release --bin t3 > t3.txt
//!
//! O que faz: liga o `nova_gpu::memory::XMem` (a tradução das chamadas XMem do console, a mesma dos testes) a um
//! `Host` real (heaps GPU_UPLOAD mapeados, buffers reservados, UpdateTileMappings, VirtualAlloc) e reproduz duas
//! coisas que o jogo faz, conferindo o que a GPU vê:
//! 1. O heap gráfico de 32 bits (a sequência de criação do jogo: placeholder, 4 divisões, 5 fatias com as proteções
//!    reais, uma alocação de páginas, 5 mapeamentos). A CPU escreve em cada fatia pelo endereço que o nova deu ao
//!    "jogo"; a GPU lê a arena direto (sem cópia). `conferido` = a GPU leu exatamente o que a CPU escreveu.
//! 2. O streaming de texturas: um pool que a CPU escreve (WC, mapeável) e a V (só GPU). As páginas do pool são
//!    mapeadas na V em ordem embaralhada (o CopyPageMappings vira UpdateTileMappings agrupado); a GPU copia a V e a
//!    CPU compara byte a byte; depois a CPU reescreve páginas do pool e a GPU tem de ver pela V sem remapear.
//! Números: tempo de escrita da CPU e de leitura da GPU, chamadas e µs de UpdateTileMappings.

#[cfg(not(windows))]
fn main() {
    eprintln!("a bancada T3 só roda no Windows (D3D12)");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::time::Instant;

    use nova_bench::*;
    use nova_gpu::memory::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Memory::{
        MEM_COMMIT as W_COMMIT, MEM_RELEASE as W_RELEASE, MEM_RESERVE as W_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };

    enum Blk {
        /// Heap (GPU_UPLOAD ou DEFAULT) com um buffer colocado por cima; `ptr` se a CPU o mapeia.
        Heap { heap: ID3D12Heap, buf: ID3D12Resource, ptr: Option<*mut u8> },
        /// Buffer reservado na placa + reserva sem acesso da CPU com os endereços do jogo.
        Reserved { res: ID3D12Resource, va: *mut c_void },
        /// Memória comum do PC.
        Ram { va: *mut c_void },
    }

    pub struct D3dHost {
        pub gpu: Gpu,
        next: u32,
        blocks: HashMap<BlockId, Blk>,
        pub map_calls: u64,
        pub map_runs: u64,
        pub map_secs: f64,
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
            self.blocks.insert(id, Blk::Heap { heap, buf, ptr });
            Ok(HostBlock { id, at, bytes })
        }
        /// O buffer (colocado ou reservado) de um bloco, para a GPU ler.
        pub fn resource(&self, id: BlockId) -> Option<&ID3D12Resource> {
            match self.blocks.get(&id)? {
                Blk::Heap { buf, .. } => Some(buf),
                Blk::Reserved { res, .. } => Some(res),
                Blk::Ram { .. } => None,
            }
        }
    }

    impl Host for D3dHost {
        fn card_mapped(&mut self, bytes: u64, _low: bool) -> Result<HostBlock, HostError> {
            self.mapped_heap(bytes, D3D12_HEAP_TYPE_GPU_UPLOAD, true)
        }
        fn card_reserved(&mut self, at: Option<u64>, bytes: u64) -> Result<HostBlock, HostError> {
            let bytes = bytes.next_multiple_of(TILE);
            let res = self.gpu.reserved(bytes).map_err(err)?;
            // SAFETY: só reserva endereços (sem acesso); liberada em `release`.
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
            // SAFETY: memória nova, liberada em `release`.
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
                // SAFETY: reservas nossas, feitas por VirtualAlloc.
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
            // Um UpdateTileMappings por heap de origem (o D3D12 recebe um heap por chamada); faixas nulas vão na
            // primeira chamada (o heap é ignorado para elas).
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
                // Só nulas: qualquer heap serve.
                if let Some((&b, _)) = self.blocks.iter().find(|(_, v)| matches!(v, Blk::Heap { .. })) {
                    by_heap.push((b, Vec::new()));
                } else {
                    return;
                }
            }
            if let Some(first) = by_heap.first_mut() {
                first.1.extend(nulls);
            }
            let t = Instant::now();
            for (b, rs) in &by_heap {
                let Some(Blk::Heap { heap, .. }) = self.blocks.get(b) else {
                    continue;
                };
                let mut coords = Vec::with_capacity(rs.len());
                let mut sizes = Vec::with_capacity(rs.len());
                let mut flags = Vec::with_capacity(rs.len());
                let mut starts = Vec::with_capacity(rs.len());
                let mut counts = Vec::with_capacity(rs.len());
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
                // SAFETY: cinco vetores do mesmo tamanho, vivos durante a chamada; regiões dentro do recurso
                // reservado, faixas dentro do heap.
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
                self.map_runs += u64::from(n);
            }
            self.map_secs += t.elapsed().as_secs_f64();
        }
        fn copy_to_tile(&mut self, block: BlockId, tile: u32, from: u64) {
            if let Some(Blk::Heap { ptr: Some(p), .. }) = self.blocks.get(&block) {
                // SAFETY: `from` é uma página de 64 KB de RAM do "jogo"; o destino é o tile `tile` do heap mapeado.
                unsafe { std::ptr::copy_nonoverlapping(from as *const u8, p.add(tile as usize * TILE as usize), TILE as usize) };
            }
        }
    }

    /// Bytes de teste da página `page` (diferentes por página, para pegar troca de ordem).
    fn page_bytes(page: u64, salt: u64) -> Vec<u8> {
        (0..TILE / 4).flat_map(|w| word(page.wrapping_mul(0x9e37_79b9).wrapping_add(salt), w).to_le_bytes()).collect()
    }

    /// Copia `bytes` de `src` (a partir de `offset`) para a CPU e devolve.
    fn read_back(gpu: &mut Gpu, src: &ID3D12Resource, offset: u64, bytes: u64) -> windows::core::Result<Vec<u8>> {
        let back = gpu.buffer(D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
        gpu.begin()?;
        unsafe { gpu.list.CopyBufferRegion(&back, 0, src, offset, bytes) };
        gpu.run()?;
        let p = map(&back)?;
        let out = unsafe { std::slice::from_raw_parts(p, bytes as usize) }.to_vec();
        unsafe { back.Unmap(0, None) };
        Ok(out)
    }

    fn same(a: &[u8], b: &[u8]) -> (bool, usize) {
        let wrong = a.chunks(TILE as usize).zip(b.chunks(TILE as usize)).filter(|(x, y)| x != y).count();
        (wrong == 0, wrong)
    }

    pub fn main() -> windows::core::Result<()> {
        let gpu = Gpu::new(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        gpu.print_caps();
        if !gpu.gpu_upload_supported() {
            println!("GPU upload heap não suportado: o nova precisa dele (ReBAR ligado na BIOS?)");
            return Ok(());
        }
        let reader = Reader::new(&gpu)?;
        let host = D3dHost { gpu, next: 0, blocks: HashMap::new(), map_calls: 0, map_runs: 0, map_secs: 0.0 };
        let mut x = XMem::new(host);

        // ---------- 1. o heap gráfico de 32 bits ----------
        println!("\n1. heap gráfico de 32 bits (sequência de criação do jogo)");
        let slices: [(u64, u32, &str); 5] = [
            (10 * MB, 0x1004, "A cached garlic, GPU só lê"),
            (MB, 0x1404, "B WC, GPU só lê"),
            (27 * MB, 0x8404, "C WC, GPU executa (chunks)"),
            (74 * MB, 0x2404, "D garlic, GPU escreve"),
            (73 * MB, 0x2004, "E cached garlic, GPU escreve"),
        ];
        let total: u64 = slices.iter().map(|s| s.0).sum();
        let base = match x.virtual_alloc(0, total, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, XMEM_GRAPHICS_32BIT_ADDRESS, 0x1) {
            Ok(b) => b,
            Err(e) => {
                println!("  reserva recusada: {e:?}");
                return Ok(());
            }
        };
        println!("  reserva de {} MB em {base:#x} ({})", total / MB, if base >= 1 << 32 { "acima de 4 GB" } else { "abaixo de 4 GB" });
        let mut off = 0;
        let mut starts = Vec::new();
        for (i, &(len, _, _)) in slices.iter().enumerate() {
            if i < 4 {
                x.virtual_free(base + off, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER).expect("divisão");
            }
            off += len;
        }
        off = 0;
        for &(len, prot, _) in &slices {
            x.virtual_alloc(base + off, len, MEM_64K_PAGES | MEM_REPLACE_PLACEHOLDER | MEM_RESERVE, 0x27, prot).expect("fatia");
            starts.push(base + off);
            off += len;
        }
        let pages = x.allocate_physical_pages(total / TILE);
        let mut used = 0usize;
        for (i, &(len, _, _)) in slices.iter().enumerate() {
            let n = (len / TILE) as usize;
            x.map_physical_pages(starts[i], n as u64, Some(&pages[used..used + n])).expect("map");
            used += n;
        }
        for (i, &(len, _, name)) in slices.iter().enumerate() {
            let r = x.region(starts[i]).expect("região").clone();
            println!("  fatia {name}: {} MB em {:#x}, backing {:?}{}", len / MB, r.start, r.backing,
                r.compromise.map_or(String::new(), |c| format!(", compromisso {c:?}")));
        }
        // A CPU escreve tudo (de uma fonte em RAM, como o jogo escreveria), a GPU lê a arena direto.
        let src: Vec<u8> = (0..total / TILE).flat_map(|p| page_bytes(p, 1)).collect();
        let t = Instant::now();
        // SAFETY: a arena tem `total` bytes a partir de `base` (heap GPU_UPLOAD mapeado).
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), base as *mut u8, src.len()) };
        store_fence();
        let secs = t.elapsed().as_secs_f64();
        println!("  escrita da CPU na arena: {:.2} ms ({:.1} GB/s)", secs * 1e3, gbps(total, secs));
        let arena = x.region(starts[0]).expect("região").block;
        let want = xor16(&src);
        {
            let res = x.host.resource(arena).expect("buffer da arena").clone();
            x.host.gpu.begin()?;
            reader.record(&x.host.gpu, &res, 0, total);
            x.host.gpu.run()?;
            let (t, got) = reader.result(&x.host.gpu)?;
            println!("  leitura da GPU na arena: {:.3} ms ({:.0} GB/s); conferido: {}", t * 1e3, gbps(total, t),
                if got == want { "sim" } else { "NÃO" });
            let back = read_back(&mut x.host.gpu, &res, 0, 8 * MB)?;
            let (ok, wrong) = same(&back, &src[..(8 * MB) as usize]);
            println!("  cópia dos primeiros 8 MB byte a byte: {}", if ok { "igual".to_string() } else { format!("{wrong} páginas erradas") });
        }

        // ---------- 2. streaming: pool escrito pela CPU, mapeado na V ----------
        println!("\n2. streaming de texturas: pool (WC, mapeável) → V (só GPU)");
        let pool_pages = 1024u64;
        let pool = x.virtual_alloc(0, pool_pages * TILE, MEM_RESERVE | MEM_64K_PAGES, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x2404).expect("pool");
        let v = x.virtual_alloc(0, 1 << 30, MEM_RESERVE | MEM_64K_PAGES, XMEM_GRAPHICS | XMEM_MAPPABLE, 0x801).expect("V");
        println!("  pool {:#x} ({:?}), V {:#x} ({:?})", pool, x.region(pool).map(|r| r.backing), v, x.region(v).map(|r| r.backing));
        let pp = x.allocate_physical_pages(pool_pages);
        x.map_physical_pages(pool, pool_pages, Some(&pp)).expect("map do pool");
        let psrc: Vec<u8> = (0..pool_pages).flat_map(|p| page_bytes(p, 7)).collect();
        unsafe { std::ptr::copy_nonoverlapping(psrc.as_ptr(), pool as *mut u8, psrc.len()) };
        store_fence();
        // As páginas do pool na V, embaralhadas, em lotes como o CopyPageMappingsBatchX.
        let n = 256u64;
        let mut order: Vec<u64> = (0..pool_pages).collect();
        let mut rng = Rng(0x1234_5678);
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let chosen: Vec<u64> = order[..n as usize].iter().map(|&i| pp[i as usize]).collect();
        let t = Instant::now();
        x.map_physical_pages(v, n, Some(&chosen)).expect("map na V");
        let secs = t.elapsed().as_secs_f64();
        println!("  {n} páginas mapeadas na V: {:.3} ms na thread ({} chamadas, {} faixas), {} vindas de páginas que a CPU mapeia",
            secs * 1e3, x.host.map_calls, x.host.map_runs, x.report.tiles_from_cpu_mapped);
        let vres = x.host.resource(x.region(v).expect("V").block).expect("buffer da V").clone();
        let expect: Vec<u8> = order[..n as usize].iter().flat_map(|&i| psrc[(i * TILE) as usize..((i + 1) * TILE) as usize].to_vec()).collect();
        let back = read_back(&mut x.host.gpu, &vres, 0, n * TILE)?;
        let (ok, wrong) = same(&back, &expect);
        println!("  GPU lendo a V, byte a byte: {}", if ok { "conferido".to_string() } else { format!("{wrong} de {n} páginas erradas") });
        // A CPU reescreve 16 páginas do pool; a GPU tem de ver pela V sem remapear.
        for k in 0..16usize {
            let i = order[k] as usize;
            let fresh = page_bytes(i as u64, 99);
            unsafe { std::ptr::copy_nonoverlapping(fresh.as_ptr(), (pool + i as u64 * TILE) as *mut u8, TILE as usize) };
        }
        store_fence();
        let back = read_back(&mut x.host.gpu, &vres, 0, 16 * TILE)?;
        let expect2: Vec<u8> = (0..16usize).flat_map(|k| page_bytes(order[k], 99)).collect();
        let (ok, wrong) = same(&back, &expect2);
        println!("  escrita nova da CPU vista pela V sem remapear: {}", if ok { "sim".to_string() } else { format!("NÃO ({wrong} páginas)") });
        // Páginas mostradas primeiro na V (sem lugar da CPU): ganham tiles do heap de páginas.
        let fresh = x.allocate_physical_pages(64);
        x.map_physical_pages(v + n * TILE, 64, Some(&fresh)).expect("páginas novas na V");
        let _ = read_back(&mut x.host.gpu, &vres, n * TILE, 64 * TILE)?;
        println!("  64 páginas novas na V (heap de páginas na placa): sem erro");

        println!("\nrelatório do nova: {:?}", x.report);
        println!("UpdateTileMappings: {} chamadas, {} faixas, {:.3} ms no total", x.host.map_calls, x.host.map_runs, x.host.map_secs * 1e3);
        if let Some((budget, used)) = x.host.gpu.budget_mb() {
            println!("VRAM no fim: orçamento {budget} MB, em uso {used} MB");
        }
        Ok(())
    }
}
