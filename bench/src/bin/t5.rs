//! T5 — a CPU lendo a VRAM que ela mapeia (GPU upload heap): leitura comum × loads de streaming (MOVNTDQA).
//!
//! COMO RODAR (Windows, sem o jogo):
//!
//!     cd bench
//!     cargo run --release --bin t5 > t5.txt
//!
//! Por quê: a T1 mediu 0,014 GB/s de leitura comum da CPU na VRAM mapeada (memória write-combined: cada load é uma
//! leitura do barramento, uma de cada vez). O estágio A do nova põe o heap de 32 bits do jogo nessa memória, e a CPU
//! ainda o lê: descritores (32 B por entrada), constant buffers (256 B), fatias A/E do jogo. Loads de streaming
//! (SSE4.1 `_mm_stream_load_si128`, AVX2 `_mm256_stream_load_si256`) trazem a linha de 64 B inteira para um buffer
//! de streaming; em memória WC costumam ser dezenas de vezes mais rápidos. Mede os dois em blocos de 32 B, 256 B,
//! 4 KB espalhados e 64 MB seguidos, e confere os bytes.

#[cfg(not(windows))]
fn main() {
    eprintln!("a bancada T5 só roda no Windows (D3D12)");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::arch::x86_64::*;
    use std::time::Instant;

    use nova_bench::*;
    use windows::Win32::Graphics::Direct3D12::*;

    const ARENA: u64 = 256 * MB;

    /// Leitura comum (o que o código de hoje faz: copy_nonoverlapping).
    unsafe fn plain(dst: *mut u8, src: *const u8, n: usize) {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, n) };
    }

    /// Loads de streaming de 16 B (SSE4.1), 4 por linha de 64 B; `src` e `n` múltiplos de 16.
    #[target_feature(enable = "sse4.1")]
    unsafe fn stream16(dst: *mut u8, src: *const u8, n: usize) {
        let mut i = 0;
        while i + 64 <= n {
            unsafe {
                let s = src.add(i) as *mut __m128i;
                let a = _mm_stream_load_si128(s);
                let b = _mm_stream_load_si128(s.add(1));
                let c = _mm_stream_load_si128(s.add(2));
                let d = _mm_stream_load_si128(s.add(3));
                let o = dst.add(i) as *mut __m128i;
                _mm_storeu_si128(o, a);
                _mm_storeu_si128(o.add(1), b);
                _mm_storeu_si128(o.add(2), c);
                _mm_storeu_si128(o.add(3), d);
            }
            i += 64;
        }
        while i + 16 <= n {
            unsafe { _mm_storeu_si128(dst.add(i) as *mut __m128i, _mm_stream_load_si128(src.add(i) as *mut __m128i)) };
            i += 16;
        }
    }

    /// Loads de streaming de 32 B (AVX2), 2 por linha; `src` múltiplo de 32 e `n` de 32.
    #[target_feature(enable = "avx2")]
    unsafe fn stream32(dst: *mut u8, src: *const u8, n: usize) {
        let mut i = 0;
        while i + 128 <= n {
            unsafe {
                let s = src.add(i) as *mut __m256i;
                let a = _mm256_stream_load_si256(s);
                let b = _mm256_stream_load_si256(s.add(1));
                let c = _mm256_stream_load_si256(s.add(2));
                let d = _mm256_stream_load_si256(s.add(3));
                let o = dst.add(i) as *mut __m256i;
                _mm256_storeu_si256(o, a);
                _mm256_storeu_si256(o.add(1), b);
                _mm256_storeu_si256(o.add(2), c);
                _mm256_storeu_si256(o.add(3), d);
            }
            i += 128;
        }
        while i + 32 <= n {
            unsafe {
                _mm256_storeu_si256(dst.add(i) as *mut __m256i, _mm256_stream_load_si256(src.add(i) as *mut __m256i))
            };
            i += 32;
        }
    }

    type Read = unsafe fn(*mut u8, *const u8, usize);

    /// `count` leituras de `block` bytes em lugares espalhados (alinhados a `block`) de `src`; GB/s, µs por leitura.
    fn scattered(read: Read, src: *const u8, block: usize, count: usize, out: &mut [u8]) -> (f64, f64) {
        let mut rng = Rng(0x5eed);
        let slots = (ARENA as usize - block) / block;
        let at: Vec<usize> = (0..count).map(|_| rng.below(slots as u64) as usize * block).collect();
        let t = Instant::now();
        for (k, &a) in at.iter().enumerate() {
            let o = (k * block) % (out.len() - block);
            unsafe { read(out.as_mut_ptr().add(o), src.add(a), block) };
        }
        let s = t.elapsed().as_secs_f64();
        (gbps((block * count) as u64, s), s * 1e6 / count as f64)
    }

    pub fn main() -> windows::core::Result<()> {
        let gpu = Gpu::new(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        if !gpu.gpu_upload_supported() {
            println!("GPU upload heap não suportado (ReBAR ligado na BIOS?)");
            return Ok(());
        }
        println!(
            "SSE4.1: {}, AVX2: {}",
            std::is_x86_feature_detected!("sse4.1"),
            std::is_x86_feature_detected!("avx2")
        );
        let heap = gpu.heap(D3D12_HEAP_TYPE_GPU_UPLOAD, ARENA, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS)?;
        let buf = gpu.placed(&heap, 0, ARENA, D3D12_RESOURCE_STATE_COMMON)?;
        let vram = map(&buf)?;
        // Conteúdo conhecido (escrita da CPU na VRAM é rápida: 11 GB/s na T1).
        let src: Vec<u8> = (0..ARENA / 4).flat_map(|w| word(3, w).to_le_bytes()).collect();
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), vram, src.len()) };
        store_fence();
        let ram: Vec<u8> = src.clone();

        let mut reads: Vec<(&str, Read)> = vec![("comum", plain as Read)];
        if std::is_x86_feature_detected!("sse4.1") {
            reads.push(("streaming 16 B (SSE4.1)", stream16 as Read));
        }
        if std::is_x86_feature_detected!("avx2") {
            reads.push(("streaming 32 B (AVX2)", stream32 as Read));
        }

        let mut out = vec![0u8; 64 * MB as usize];
        for (name, read) in &reads {
            println!("\nleitura {name}:");
            // Conferência: 1 MB de um lugar qualquer.
            let off = 37 * MB as usize;
            unsafe { read(out.as_mut_ptr(), vram.add(off), MB as usize) };
            let ok = out[..MB as usize] == src[off..off + MB as usize];
            println!("  bytes conferidos: {}", if ok { "sim" } else { "NÃO" });
            for (block, count) in [(32usize, 20_000usize), (256, 10_000), (4096, 2_000)] {
                let (g, us) = scattered(*read, vram, block, count, &mut out);
                let (gr, usr) = scattered(*read, ram.as_ptr(), block, count, &mut out);
                println!("  {block:>5} B espalhados: VRAM {g:7.3} GB/s ({us:7.3} µs cada) | RAM {gr:6.2} GB/s ({usr:.3} µs)");
            }
            let n = (if *name == "comum" { 4 * MB } else { 64 * MB }) as usize;
            let t = Instant::now();
            unsafe { read(out.as_mut_ptr(), vram, n) };
            let s = t.elapsed().as_secs_f64();
            println!("  {} MB seguidos: VRAM {:.3} GB/s", n as u64 / MB, gbps(n as u64, s));
        }
        println!("\nreferência: escrita da CPU na VRAM 11,3 GB/s (T1); leitura comum 0,014 GB/s (T1)");
        Ok(())
    }
}
