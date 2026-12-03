//! T1 â€” VRAM mapeada pela CPU (hipÃ³tese H1 do nova).
//!
//! COMO RODAR (Windows, sem o jogo; fecha o que estiver usando a placa para nÃºmeros limpos):
//!
//!     cd bench
//!     cargo run --release --bin t1
//!
//! OpÃ§Ãµes (variÃ¡veis de ambiente): `NOVA_T1_MB=256` (tamanho do buffer de teste), `NOVA_THREADS=4` (threads
//! da escrita paralela), `NOVA_REPS=5` (repetiÃ§Ãµes de cada medida), `NOVA_ADAPTER=<nome>`, `NOVA_DEBUG=1`
//! (camada de depuraÃ§Ã£o do D3D12). Ex. no cmd: `set NOVA_T1_MB=1024 && cargo run --release --bin t1`.
//!
//! O QUE MEDE, para trÃªs lugares onde a memÃ³ria do jogo poderia morar:
//! - `GPU_UPLOAD` = VRAM que a CPU mapeia (ReBAR): o que o nova quer dar ao jogo para as classes WC.
//! - `UPLOAD`     = RAM do sistema write-combined: o "port #1"/alt-layer (a GPU lÃª pela PCIe).
//! - `RAM comum`  = memÃ³ria cacheada (referÃªncia da CPU).
//! - `DEFAULT`    = VRAM sÃ³ da GPU (referÃªncia da GPU; precisa de cÃ³pia, como o Nova faz hoje).
//!
//! 1. Escrita da CPU (GB/s): `memcpy 1 thread` e `memcpy N threads` (escrita sequencial grande, como um upload);
//!    `64 B a cada 1 KB` (escritas pequenas espalhadas, como constantes e descritores: mostra o custo de linhas
//!    WC incompletas; tambÃ©m em ns por escrita). Na VRAM mapeada isso atravessa a PCIe (Gen4 x8 aqui â‰ˆ 13â€“14 GB/s
//!    de teto prÃ¡tico); se der perto da RAM, H1 Ã© barata para a CPU.
//! 2. Leitura da CPU (GB/s, 16 MB com leituras de 8 B): esperado MUITO lento em GPU_UPLOAD/UPLOAD (sem cache,
//!    cada leitura vai e volta pela PCIe). Ã‰ o nÃºmero que decide se as fatias "cached garlic" (A 0x1004,
//!    E 0x2004), que o jogo lÃª com cache, podem ficar na placa: se der ~0,05â€“0,2 GB/s, nÃ£o podem.
//! 3. Leitura da GPU (GB/s, compute shader lendo o buffer inteiro): DEFAULT e GPU_UPLOAD devem ficar perto da
//!    banda da VRAM (centenas de GB/s); UPLOAD fica limitado pela PCIe (â‰ˆ 13 GB/s) â€” Ã© por isso que o port #1
//!    deu 9 fps. A linha `conferido` diz se a GPU viu exatamente o que a CPU escreveu (XOR de tudo), sem
//!    nenhuma cÃ³pia nem flush alÃ©m de enviar a lista: Ã© a semÃ¢ntica que H1 precisa.
//! 4. `upload + cÃ³pia para DEFAULT`: tempo de parede de uma CopyBufferRegion do tamanho todo (o que custa por
//!    envio fazer como hoje, por comparaÃ§Ã£o com escrever direto na VRAM mapeada).
//! 5. `endereÃ§o do Map`: se o ponteiro que o jogo receberia fica acima de 4 GB (o heap de 32 bits do jogo pede
//!    endereÃ§o baixo; o cÃ³digo de CPU do jogo aceita um endereÃ§o alto).
//!
//! Resultado esperado se H1 vale: GPU_UPLOAD com escrita de CPU na casa de 10+ GB/s, leitura de GPU perto de
//! DEFAULT, `conferido: sim`. Guarde a saÃ­da inteira junto com as notas da rodada.

#[cfg(not(windows))]
fn main() {
    eprintln!("a bancada T1 sÃ³ roda no Windows (D3D12)");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::time::Instant;

    use windows::Win32::Graphics::Direct3D12::*;
    use nova_bench::*;

    struct Place {
        name: &'static str,
        res: ID3D12Resource,
        ptr: Option<*mut u8>,
    }

    pub fn main() -> windows::core::Result<()> {
        let bytes = env_u64("NOVA_T1_MB", 256) * MB;
        let threads = env_u64("NOVA_THREADS", 4).max(1) as usize;
        let reps = env_u64("NOVA_REPS", 5).max(1) as usize;
        let mut gpu = Gpu::new(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        gpu.print_caps();
        println!("T1: {} MB, {threads} threads, {reps} repetiÃ§Ãµes\n", bytes / MB);

        let src: Vec<u8> = (0..bytes / 4).flat_map(|w| word(1, w).to_le_bytes()).collect();
        let want = xor16(&src);

        let mut places = Vec::new();
        if gpu.gpu_upload_supported() {
            match gpu.buffer(D3D12_HEAP_TYPE_GPU_UPLOAD, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON) {
                Ok(r) => {
                    let p = map(&r)?;
                    let at = p as usize;
                    println!(
                        "endereÃ§o do Map (GPU_UPLOAD): {at:#x} â€” {}",
                        if (at as u64) < (4 << 30) { "abaixo de 4 GB" } else { "ACIMA de 4 GB" }
                    );
                    places.push(Place { name: "GPU_UPLOAD (VRAM mapeada)", res: r, ptr: Some(p) });
                }
                Err(e) => println!("GPU_UPLOAD de {} MB recusado: {e}", bytes / MB),
            }
        } else {
            println!("SEM GPU upload heap: H1 nÃ£o dÃ¡ nesta mÃ¡quina/driver/runtime (ReBAR ligado na BIOS?)");
        }
        let up = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let up_ptr = map(&up)?;
        places.push(Place { name: "UPLOAD (RAM do sistema)", res: up.clone(), ptr: Some(up_ptr) });
        let vram = gpu.buffer(D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON)?;
        places.push(Place { name: "DEFAULT (VRAM, por cÃ³pia)", res: vram.clone(), ptr: None });

        // 1 e 2: CPU.
        let mut ram = vec![0u8; bytes as usize];
        cpu_tests("RAM comum", ram.as_mut_ptr(), &src, threads, reps);
        for p in &places {
            if let Some(ptr) = p.ptr {
                cpu_tests(p.name, ptr, &src, threads, reps);
            }
        }
        drop(ram);

        // 4: o caminho de hoje (upload + cÃ³pia para a VRAM). `up` jÃ¡ tem `src` (escrito acima).
        let mut copies = Vec::new();
        for _ in 0..reps {
            gpu.begin()?;
            unsafe { gpu.list.CopyBufferRegion(&vram, 0, &up, 0, bytes) };
            copies.push(gpu.run()?);
        }
        let (m, b) = median_best(copies);
        println!(
            "\nupload + cÃ³pia para DEFAULT ({} MB): mediana {:.2} ms ({:.1} GB/s), melhor {:.2} ms",
            bytes / MB,
            m * 1e3,
            gbps(bytes, m),
            b * 1e3
        );

        // 3: GPU lendo cada lugar.
        let reader = Reader::new(&gpu)?;
        println!("\nleitura da GPU (compute, {} MB):", bytes / MB);
        for p in &places {
            let mut times = Vec::new();
            let mut ok = true;
            for _ in 0..reps {
                gpu.begin()?;
                reader.record(&gpu, &p.res, 0, bytes);
                gpu.run()?;
                let (t, x) = reader.result(&gpu)?;
                ok &= x == want;
                times.push(t);
            }
            let (m, b) = median_best(times);
            println!(
                "  {:<28} mediana {:>7.1} GB/s ({:.3} ms), melhor {:>7.1} GB/s; conferido: {}",
                p.name,
                gbps(bytes, m),
                m * 1e3,
                gbps(bytes, b),
                if ok { "sim" } else { "NÃƒO (a GPU leu outra coisa)" }
            );
        }
        if let Some((budget, used)) = gpu.budget_mb() {
            println!("\nVRAM no fim: orÃ§amento {budget} MB, em uso {used} MB");
        }
        Ok(())
    }

    /// Escrita (memcpy, paralela, espalhada) e leitura da CPU em `dst` (`src.len()` bytes); deixa `src` em `dst`.
    fn cpu_tests(name: &str, dst: *mut u8, src: &[u8], threads: usize, reps: usize) {
        let n = src.len();
        println!("{name}:");
        let mut t = Vec::new();
        for _ in 0..reps {
            let s = Instant::now();
            // SAFETY: `dst` tem `n` bytes mapeados e nÃ£o se sobrepÃµe a `src`.
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), dst, n) };
            store_fence();
            t.push(s.elapsed().as_secs_f64());
        }
        let (m, b) = median_best(t);
        println!("  escrita memcpy 1 thread:   mediana {:>6.2} GB/s, melhor {:>6.2} GB/s", gbps(n as u64, m), gbps(n as u64, b));

        let mut t = Vec::new();
        let part = (n / threads) & !63;
        let dst_at = dst as usize;
        for _ in 0..reps {
            let s = Instant::now();
            std::thread::scope(|sc| {
                for k in 0..threads {
                    let from = k * part;
                    let len = if k + 1 == threads { n - from } else { part };
                    let src = &src[from..from + len];
                    sc.spawn(move || {
                        // SAFETY: cada thread escreve um pedaÃ§o prÃ³prio de `dst`.
                        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), (dst_at + from) as *mut u8, len) };
                        store_fence();
                    });
                }
            });
            t.push(s.elapsed().as_secs_f64());
        }
        let (m, b) = median_best(t);
        println!(
            "  escrita memcpy {threads} threads:  mediana {:>6.2} GB/s, melhor {:>6.2} GB/s",
            gbps(n as u64, m),
            gbps(n as u64, b)
        );

        let mut t = Vec::new();
        let writes = n / 1024;
        for _ in 0..reps {
            let s = Instant::now();
            for i in 0..writes {
                let at = i * 1024 + (i % 15) * 64;
                // SAFETY: dentro de `dst`; 64 B a partir de um mÃºltiplo de 64.
                unsafe { std::ptr::copy_nonoverlapping(src.as_ptr().add(at), dst.add(at), 64) };
            }
            store_fence();
            t.push(s.elapsed().as_secs_f64());
        }
        let (m, _) = median_best(t);
        println!(
            "  escrita 64 B a cada 1 KB:  {:>6.2} GB/s efetivos, {:.1} ns por escrita",
            gbps((writes * 64) as u64, m),
            m * 1e9 / writes as f64
        );

        let span = n.min(16 << 20);
        let s = Instant::now();
        let mut acc = 0u64;
        for i in 0..span / 8 {
            // SAFETY: dentro de `dst`, alinhado a 8.
            acc ^= unsafe { std::ptr::read_volatile(dst.cast::<u64>().add(i)) };
        }
        let e = s.elapsed().as_secs_f64();
        std::hint::black_box(acc);
        println!("  leitura da CPU (16 MB):    {:>6.3} GB/s ({:.1} ms)", gbps(span as u64, e), e * 1e3);
    }
}
