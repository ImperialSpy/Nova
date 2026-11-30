//! T2 — CopyPageMappings do console como UpdateTileMappings do PC (hipótese H2 do nova).
//!
//! COMO RODAR (Windows, sem o jogo):
//!
//!     cd bench
//!     cargo run --release --bin t2
//!
//! Opções: `NOVA_T2_GB=1` (tamanho do buffer reservado, a "V" de teste), `NOVA_T2_POOL_MB=256` (tamanho de cada
//! pool de páginas), `NOVA_T2_MAPS=10000` (mapeamentos de 64 KB por frame), `NOVA_T2_FRAMES=60`,
//! `NOVA_T2_QUEUE=direct|compute|copy` (fila das chamadas; o jogo usa a de gráficos = direct; a NVIDIA recomenda
//! a de cópia), `NOVA_ADAPTER`, `NOVA_DEBUG=1` (MUITO útil aqui: UpdateTileMappings não devolve erro; se o runtime
//! recusar um heap, só a camada de depuração diz por quê).
//!
//! O QUE FAZ, para dois pools de páginas (o heap de onde as páginas vêm, como o pool do RegisterPagePoolX):
//! - `DEFAULT` (VRAM só da GPU, ALLOW_ONLY_BUFFERS): o caso garantido pela especificação.
//! - `GPU_UPLOAD` (VRAM que a CPU mapeia, por um buffer colocado no mesmo heap): o caso que o nova QUER (a CPU
//!   do jogo escreve as texturas no pool e a GPU as lê pela V, como no console). A documentação pública não diz
//!   se isso é permitido: esta bancada é o teste.
//!
//! 1. Conferência (`conferido`): mapeia 512 páginas da V para páginas aleatórias do pool, 8 páginas para UMA só
//!    página (REUSE_SINGLE_TILE = MapOp::Constant) e 8 como nulas (NULL = MapOp::Null; no tier 2+ leem zero);
//!    copia a V para a CPU e compara byte a byte. No GPU_UPLOAD, depois a CPU reescreve uma página do pool pelo
//!    ponteiro do Map e a GPU tem de ver o novo conteúdo pela V SEM novo mapeamento (`escrita da CPU vista pela V`).
//!    Se a conferência falhar ou o device cair, o pool não serve para o nova (plano B).
//! 2. Tempo por frame com N mapeamentos (padrão 10.000 = 625 MB remapeados por frame, bem acima do streaming real),
//!    em quatro formas:
//!    - `uma chamada, N regiões de 1 página`: o CopyPageMappingsBatchX inteiro numa UpdateTileMappings;
//!    - `N chamadas de 1 página`: o pior caso (uma chamada por faixa);
//!    - `uma chamada, N/16 faixas de 16`: páginas seguidas (MapOp::Incrementing) juntas;
//!    - `uma chamada, N nulas`: desmapear (a NVIDIA avisa que é caro).
//!    Números: `CPU nas chamadas` = tempo da thread dentro de UpdateTileMappings (custo direto na thread de envio);
//!    `frame` = da primeira chamada até a GPU terminar uma cópia de 64 KB que usa a V (inclui o trabalho do SO/driver
//!    nas tabelas); `a mais que sem mapeamentos` = frame − frame vazio. Para 60 fps o orçamento inteiro é 16,7 ms:
//!    H2 vale se `uma chamada` ficar em poucos décimos de ms para o volume real de streaming (centenas por frame, não
//!    10.000) e escalar linearmente.
//!
//! Guarde a saída inteira junto com as notas da rodada.

#[cfg(not(windows))]
fn main() {
    eprintln!("a bancada T2 só roda no Windows (D3D12)");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::time::Instant;

    use nova_bench::*;
    use windows::Win32::Graphics::Direct3D12::*;

    struct Pool {
        name: &'static str,
        heap: ID3D12Heap,
        /// Buffer colocado sobre o heap inteiro (para encher e, no GPU_UPLOAD, para a CPU escrever).
        view: ID3D12Resource,
        ptr: Option<*mut u8>,
        tiles: u32,
    }

    /// Um lote de UpdateTileMappings (regiões e faixas, como o D3D12 recebe).
    #[derive(Default)]
    struct Batch {
        coords: Vec<D3D12_TILED_RESOURCE_COORDINATE>,
        sizes: Vec<D3D12_TILE_REGION_SIZE>,
        flags: Vec<D3D12_TILE_RANGE_FLAGS>,
        starts: Vec<u32>,
        counts: Vec<u32>,
    }

    impl Batch {
        /// `n` páginas da V a partir de `dest`, mostrando o pool a partir de `src` (ou `flag` especial).
        fn push(&mut self, dest: u32, n: u32, src: u32, flag: D3D12_TILE_RANGE_FLAGS) {
            self.coords.push(D3D12_TILED_RESOURCE_COORDINATE { X: dest, Y: 0, Z: 0, Subresource: 0 });
            self.sizes.push(D3D12_TILE_REGION_SIZE { NumTiles: n, ..Default::default() });
            self.flags.push(flag);
            self.starts.push(src);
            self.counts.push(n);
        }

        fn apply(&self, q: &ID3D12CommandQueue, v: &ID3D12Resource, heap: &ID3D12Heap) {
            if self.coords.is_empty() {
                return;
            }
            let n = self.coords.len() as u32;
            // SAFETY: cinco vetores do mesmo tamanho, vivos durante a chamada; regiões dentro de `v`, faixas dentro
            // do heap (ou NULL/REUSE_SINGLE_TILE, que o D3D12 interpreta).
            unsafe {
                q.UpdateTileMappings(
                    v,
                    n,
                    Some(self.coords.as_ptr()),
                    Some(self.sizes.as_ptr()),
                    heap,
                    n,
                    Some(self.flags.as_ptr()),
                    Some(self.starts.as_ptr()),
                    Some(self.counts.as_ptr()),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
        }
    }

    pub fn main() -> windows::core::Result<()> {
        let v_bytes = env_u64("NOVA_T2_GB", 1) << 30;
        let pool_bytes = env_u64("NOVA_T2_POOL_MB", 256) * MB;
        let maps = env_u64("NOVA_T2_MAPS", 10_000) as u32;
        let frames = env_u64("NOVA_T2_FRAMES", 60).max(3) as usize;
        let kind = match std::env::var("NOVA_T2_QUEUE").unwrap_or_default().as_str() {
            "copy" => D3D12_COMMAND_LIST_TYPE_COPY,
            "compute" => D3D12_COMMAND_LIST_TYPE_COMPUTE,
            _ => D3D12_COMMAND_LIST_TYPE_DIRECT,
        };
        let mut gpu = Gpu::new(kind)?;
        gpu.print_caps();
        let tier = gpu
            .feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS>(D3D12_FEATURE_D3D12_OPTIONS)
            .map_or(0, |o| o.TiledResourcesTier.0);
        if tier < 1 {
            println!("sem tiled resources: H2 não dá nesta placa");
            return Ok(());
        }
        let v_tiles = (v_bytes / TILE) as u32;
        let maps = maps.min(v_tiles);
        println!(
            "T2: V reservada de {} MB ({v_tiles} páginas), pools de {} MB, {maps} mapeamentos por frame, {frames} frames, fila {:?}\n",
            v_bytes / MB,
            pool_bytes / MB,
            kind.0
        );
        let v = gpu.reserved(v_bytes)?;
        let back = gpu.buffer(D3D12_HEAP_TYPE_READBACK, 528 * TILE, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;

        let mut pools = Vec::new();
        let tiles = (pool_bytes / TILE) as u32;
        {
            let heap = gpu.heap(D3D12_HEAP_TYPE_DEFAULT, pool_bytes, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS)?;
            let view = gpu.placed(&heap, 0, pool_bytes, D3D12_RESOURCE_STATE_COMMON)?;
            // Enche pela cópia de um upload.
            let up = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, pool_bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            fill(map(&up)?, tiles);
            gpu.begin()?;
            unsafe { gpu.list.CopyBufferRegion(&view, 0, &up, 0, pool_bytes) };
            gpu.run()?;
            pools.push(Pool { name: "DEFAULT", heap, view, ptr: None, tiles });
        }
        if gpu.gpu_upload_supported() {
            match gpu.heap(D3D12_HEAP_TYPE_GPU_UPLOAD, pool_bytes, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS) {
                Ok(heap) => match gpu.placed(&heap, 0, pool_bytes, D3D12_RESOURCE_STATE_COMMON) {
                    Ok(view) => {
                        let p = map(&view)?;
                        fill(p, tiles);
                        store_fence();
                        pools.push(Pool { name: "GPU_UPLOAD", heap, view, ptr: Some(p), tiles });
                    }
                    Err(e) => println!("buffer colocado num heap GPU_UPLOAD recusado: {e}"),
                },
                Err(e) => println!("CreateHeap(GPU_UPLOAD) recusado: {e} — o pool não pode ser VRAM mapeada"),
            }
            gpu.print_messages();
        } else {
            println!("sem GPU upload heap: só o pool DEFAULT é testado");
        }

        for pool in &pools {
            println!("pool {}:", pool.name);
            match check(&mut gpu, &v, pool, &back, tier) {
                Ok(true) => {}
                Ok(false) => println!("  (pool {} NÃO serve: a V não mostra o pool)", pool.name),
                Err(e) => {
                    println!("  falhou: {e}");
                    return Err(e);
                }
            }
            timing(&mut gpu, &v, pool, &back, maps, frames)?;
            // Limpa a V para o próximo pool.
            let mut none = Batch::default();
            none.push(0, v_tiles, 0, D3D12_TILE_RANGE_FLAG_NULL);
            none.apply(&gpu.queue, &v, &pool.heap);
            gpu.wait()?;
            let _ = &pool.view;
        }
        Ok(())
    }

    /// A palavra `w` da página `p` do pool.
    fn fill(ptr: *mut u8, tiles: u32) {
        let words = TILE / 4;
        let p = ptr.cast::<u32>();
        for t in 0..u64::from(tiles) {
            for w in 0..words {
                // SAFETY: `ptr` tem `tiles` páginas de 64 KB mapeadas.
                unsafe { p.add((t * words + w) as usize).write(word(t, w)) };
            }
        }
    }

    fn tile_ok(got: &[u8], expect: Option<u64>) -> bool {
        got.chunks_exact(4).enumerate().all(|(w, c)| {
            let v = u32::from_le_bytes(c.try_into().unwrap());
            match expect {
                Some(t) => v == word(t, w as u64),
                None => v == 0,
            }
        })
    }

    /// Mapeia, copia a V para a CPU e confere.
    fn check(gpu: &mut Gpu, v: &ID3D12Resource, pool: &Pool, back: &ID3D12Resource, tier: i32) -> windows::core::Result<bool> {
        let mut rng = Rng(0x1234_5678);
        let mut b = Batch::default();
        let mut want: Vec<Option<u64>> = Vec::new();
        for d in 0..512u32 {
            let p = rng.below(u64::from(pool.tiles)) as u32;
            b.push(d, 1, p, D3D12_TILE_RANGE_FLAG_NONE);
            want.push(Some(u64::from(p)));
        }
        let single = 7u32;
        b.push(512, 8, single, D3D12_TILE_RANGE_FLAG_REUSE_SINGLE_TILE);
        want.extend(std::iter::repeat_n(Some(u64::from(single)), 8));
        b.push(520, 8, 0, D3D12_TILE_RANGE_FLAG_NULL);
        want.extend(std::iter::repeat_n(None, 8));
        b.apply(&gpu.queue, v, &pool.heap);
        gpu.print_messages();
        let read = |gpu: &mut Gpu| -> windows::core::Result<Vec<u8>> {
            gpu.begin()?;
            unsafe { gpu.list.CopyBufferRegion(back, 0, v, 0, 528 * TILE) };
            gpu.run()?;
            let p = map(back)?;
            // SAFETY: o readback tem 528 páginas.
            let out = unsafe { std::slice::from_raw_parts(p, (528 * TILE) as usize).to_vec() };
            unsafe { back.Unmap(0, None) };
            Ok(out)
        };
        let got = read(gpu)?;
        let mut bad = 0;
        let mut null_bad = 0;
        for (i, w) in want.iter().enumerate() {
            let tile = &got[i * TILE as usize..(i + 1) * TILE as usize];
            if !tile_ok(tile, *w) {
                if w.is_none() {
                    null_bad += 1;
                } else {
                    bad += 1;
                }
            }
        }
        println!(
            "  conferido: {} (512 páginas + 8 numa só página: {bad} erradas; 8 nulas: {null_bad} sem zero{})",
            if bad == 0 { "sim" } else { "NÃO" },
            if tier < 2 { ", tier 1: nulas indefinidas" } else { "" }
        );
        if let Some(ptr) = pool.ptr {
            // A CPU escreve a página `single` do pool; a V deve mostrar o novo conteúdo em 512..520 sem remapear.
            let words = TILE / 4;
            for w in 0..words {
                // SAFETY: dentro do pool mapeado.
                unsafe { ptr.cast::<u32>().add((u64::from(single) * words + w) as usize).write(word(999_999, w)) };
            }
            store_fence();
            let got = read(gpu)?;
            let seen = (512..520).all(|i| tile_ok(&got[i * TILE as usize..(i + 1) * TILE as usize], Some(999_999)));
            println!("  escrita da CPU no pool vista pela V sem remapear: {}", if seen { "sim" } else { "NÃO" });
            // Devolve o conteúdo original da página.
            for w in 0..words {
                unsafe { ptr.cast::<u32>().add((u64::from(single) * words + w) as usize).write(word(u64::from(single), w)) };
            }
            store_fence();
            return Ok(bad == 0 && seen);
        }
        Ok(bad == 0)
    }

    fn timing(gpu: &mut Gpu, v: &ID3D12Resource, pool: &Pool, back: &ID3D12Resource, maps: u32, frames: usize) -> windows::core::Result<()> {
        let v_tiles = unsafe { v.GetDesc() }.Width / TILE;
        let mut rng = Rng(0xC0FFEE);
        // Uma permutação das páginas da V: cada frame usa `maps` destinos distintos (sem sobreposição na chamada).
        let mut perm: Vec<u32> = (0..v_tiles as u32).collect();
        for i in (1..perm.len()).rev() {
            perm.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let dests = |rng: &mut Rng| -> Vec<u32> {
            let at = rng.below(v_tiles) as usize;
            (0..maps as usize).map(|k| perm[(at + k) % perm.len()]).collect()
        };
        // Um frame: as chamadas (medidas) e uma cópia de 64 KB da V que espera por elas.
        let frame = |gpu: &mut Gpu, calls: &dyn Fn(&ID3D12CommandQueue)| -> windows::core::Result<(f64, f64)> {
            let t = Instant::now();
            calls(&gpu.queue);
            let cpu = t.elapsed().as_secs_f64();
            gpu.begin()?;
            unsafe { gpu.list.CopyBufferRegion(back, 0, v, 0, TILE) };
            gpu.run()?;
            Ok((cpu, t.elapsed().as_secs_f64()))
        };
        let report = |name: &str, r: Vec<(f64, f64)>, empty: f64| {
            let (cpu, _) = median_best(r.iter().map(|x| x.0).collect());
            let (wall, best) = median_best(r.iter().map(|x| x.1).collect());
            println!(
                "  {name:<38} CPU nas chamadas {:>8.3} ms ({:>6.2} µs/página), frame {:>8.3} ms (melhor {:.3}), a mais que sem mapeamentos {:>8.3} ms",
                cpu * 1e3,
                cpu * 1e6 / f64::from(maps),
                wall * 1e3,
                best * 1e3,
                (wall - empty) * 1e3
            );
        };

        let mut empty = Vec::new();
        for _ in 0..frames {
            empty.push(frame(gpu, &|_| {})?);
        }
        let empty_wall = median_best(empty.iter().map(|x| x.1).collect()).0;
        println!("  frame sem mapeamentos: {:.3} ms", empty_wall * 1e3);

        let mut r = Vec::new();
        for _ in 0..frames {
            let mut b = Batch::default();
            for d in dests(&mut rng) {
                b.push(d, 1, rng.below(u64::from(pool.tiles)) as u32, D3D12_TILE_RANGE_FLAG_NONE);
            }
            r.push(frame(gpu, &|q| b.apply(q, v, &pool.heap))?);
        }
        report(&format!("uma chamada, {maps} regiões de 1 página"), r, empty_wall);

        let mut r = Vec::new();
        for _ in 0..frames {
            // Os lotes ficam prontos antes: mede-se só as chamadas.
            let batches: Vec<Batch> = dests(&mut rng)
                .into_iter()
                .map(|d| {
                    let mut b = Batch::default();
                    b.push(d, 1, rng.below(u64::from(pool.tiles)) as u32, D3D12_TILE_RANGE_FLAG_NONE);
                    b
                })
                .collect();
            r.push(frame(gpu, &|q| {
                for b in &batches {
                    b.apply(q, v, &pool.heap);
                }
            })?);
        }
        report(&format!("{maps} chamadas de 1 página"), r, empty_wall);

        let mut r = Vec::new();
        let runs = (maps / 16).max(1);
        for _ in 0..frames {
            let mut b = Batch::default();
            let at = rng.below(v_tiles / 16) as u32;
            for k in 0..runs {
                let d = ((at + k * 7) % (v_tiles as u32 / 16)) * 16;
                b.push(d, 16, rng.below(u64::from(pool.tiles / 16)) as u32 * 16, D3D12_TILE_RANGE_FLAG_NONE);
            }
            r.push(frame(gpu, &|q| b.apply(q, v, &pool.heap))?);
        }
        report(&format!("uma chamada, {runs} faixas de 16 páginas"), r, empty_wall);

        let mut r = Vec::new();
        for _ in 0..frames {
            let mut b = Batch::default();
            for d in dests(&mut rng) {
                b.push(d, 1, 0, D3D12_TILE_RANGE_FLAG_NULL);
            }
            r.push(frame(gpu, &|q| b.apply(q, v, &pool.heap))?);
        }
        report(&format!("uma chamada, {maps} nulas"), r, empty_wall);
        Ok(())
    }
}
