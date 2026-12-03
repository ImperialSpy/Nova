//! Peças comuns às bancadas T1 e T2 do nova: device, fila, fence, buffers, compute shader de
//! leitura e medição. Só Windows + D3D12; nada aqui toca o jogo.
//!
//! Variáveis de ambiente comuns:
//! - `NOVA_ADAPTER=<trecho do nome>`: escolhe a placa (padrão: a de mais VRAM dedicada).
//! - `NOVA_DEBUG=1`: liga a camada de depuração do D3D12 e imprime as mensagens dela (lento; serve para ver
//!   se o runtime RECUSA algo, p. ex. UpdateTileMappings para um heap GPU_UPLOAD, que não devolve erro).
#![cfg(windows)]

use std::time::Instant;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, PCSTR, s};


pub const MB: u64 = 1 << 20;
pub const TILE: u64 = 64 << 10;

/// Lê uma variável de ambiente numérica.
pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

pub fn env_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v != "0" && !v.is_empty())
}

/// GB/s de `bytes` em `secs`.
pub fn gbps(bytes: u64, secs: f64) -> f64 {
    bytes as f64 / secs / 1e9
}

/// Mediana e melhor de uma lista de tempos (segundos).
pub fn median_best(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (v[v.len() / 2], v[0])
}

/// Conteúdo de teste reprodutível: a palavra `w` do bloco `k`.
pub fn word(k: u64, w: u64) -> u32 {
    let mut x = k.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ w.wrapping_mul(0xD1B5_4A32_D192_ED03);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (x ^ (x >> 32)) as u32
}

/// xorshift64 para escolhas pseudoaleatórias reprodutíveis.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A placa, uma fila e o necessário para enviar e esperar.
pub struct Gpu {
    pub device: ID3D12Device,
    pub adapter: IDXGIAdapter3,
    pub name: String,
    pub queue: ID3D12CommandQueue,
    pub alloc: ID3D12CommandAllocator,
    pub list: ID3D12GraphicsCommandList,
    pub fence: ID3D12Fence,
    pub event: HANDLE,
    pub value: u64,
    pub ticks_per_sec: u64,
    pub info: Option<ID3D12InfoQueue>,
}

impl Gpu {
    /// Device na placa escolhida e uma fila do tipo `kind` (DIRECT, COMPUTE ou COPY).
    pub fn new(kind: D3D12_COMMAND_LIST_TYPE) -> windows::core::Result<Gpu> {
        unsafe {
            if env_on("NOVA_DEBUG") {
                let mut debug: Option<ID3D12Debug> = None;
                if D3D12GetDebugInterface(&mut debug).is_ok() {
                    if let Some(d) = debug {
                        d.EnableDebugLayer();
                        println!("camada de depuração do D3D12 ligada (NOVA_DEBUG=1)");
                    }
                } else {
                    println!("NOVA_DEBUG=1, mas a camada de depuração não está instalada (Ferramentas gráficas do Windows)");
                }
            }
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let wanted = std::env::var("NOVA_ADAPTER").ok().map(|s| s.to_lowercase());
            let mut best: Option<(IDXGIAdapter1, String, usize)> = None;
            for i in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(i) else {
                    break;
                };
                let desc = adapter.GetDesc1()?;
                if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
                let vram = desc.DedicatedVideoMemory;
                let fits = match &wanted {
                    Some(w) => name.to_lowercase().contains(w.as_str()),
                    None => best.as_ref().is_none_or(|b| vram > b.2),
                };
                if fits {
                    best = Some((adapter, name, vram));
                    if wanted.is_some() {
                        break;
                    }
                }
            }
            let (adapter, name, vram) = best.expect("nenhuma placa de vídeo encontrada (NOVA_ADAPTER?)");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
            let device = device.expect("D3D12CreateDevice sem device");
            println!("placa: {name} ({} MB de VRAM dedicada)", vram as u64 / MB);
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind,
                ..Default::default()
            })?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            let ticks_per_sec = queue.GetTimestampFrequency().unwrap_or(1);
            let info = if env_on("NOVA_DEBUG") { device.cast::<ID3D12InfoQueue>().ok() } else { None };
            Ok(Gpu {
                device,
                adapter: adapter.cast()?,
                name,
                queue,
                alloc,
                list,
                fence,
                event,
                value: 0,
                ticks_per_sec,
                info,
            })
        }
    }

    /// Uma estrutura de CheckFeatureSupport.
    pub fn feature<T: Default>(&self, feature: D3D12_FEATURE) -> Option<T> {
        let mut data = T::default();
        // SAFETY: escreve `data`, do tamanho dado.
        let ok = unsafe {
            self.device.CheckFeatureSupport(feature, (&raw mut data).cast(), size_of::<T>() as u32).is_ok()
        };
        ok.then_some(data)
    }

    /// Orçamento e uso da VRAM local (QueryVideoMemoryInfo), em MB.
    pub fn budget_mb(&self) -> Option<(u64, u64)> {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: escreve `info`.
        unsafe { self.adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).ok()? };
        Some((info.Budget / MB, info.CurrentUsage / MB))
    }

    /// Capacidades que as duas bancadas imprimem.
    pub fn print_caps(&self) {
        if let Some(o) = self.feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS>(D3D12_FEATURE_D3D12_OPTIONS) {
            println!(
                "tiled resources tier {}, resource heap tier {}",
                o.TiledResourcesTier.0, o.ResourceHeapTier.0
            );
        }
        if let Some(o) = self.feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>(D3D12_FEATURE_D3D12_OPTIONS16) {
            println!("GPU upload heap suportado: {}", o.GPUUploadHeapSupported.as_bool());
        } else {
            println!("OPTIONS16 não respondido (runtime do D3D12 antigo): GPU upload heap indisponível");
        }
        if let Some(v) = self.feature::<D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT>(
            D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT,
        ) {
            println!(
                "endereço virtual da GPU: {} bits por recurso, {} bits por processo",
                v.MaxGPUVirtualAddressBitsPerResource, v.MaxGPUVirtualAddressBitsPerProcess
            );
        }
        if let Some((budget, used)) = self.budget_mb() {
            println!("VRAM: orçamento {budget} MB, em uso {used} MB");
        }
    }

    pub fn gpu_upload_supported(&self) -> bool {
        self.feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>(D3D12_FEATURE_D3D12_OPTIONS16)
            .is_some_and(|o| o.GPUUploadHeapSupported.as_bool())
    }

    /// Recomeça a lista (depois de `run` ter esperado a anterior).
    pub fn begin(&self) -> windows::core::Result<()> {
        unsafe {
            self.alloc.Reset()?;
            self.list.Reset(&self.alloc, None)
        }
    }

    /// Fecha, envia, espera; devolve o tempo de parede em segundos.
    pub fn run(&mut self) -> windows::core::Result<f64> {
        let t = Instant::now();
        unsafe {
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
        }
        self.wait()?;
        Ok(t.elapsed().as_secs_f64())
    }

    /// Sinaliza a fila e espera.
    pub fn wait(&mut self) -> windows::core::Result<()> {
        self.value += 1;
        unsafe {
            self.queue.Signal(&self.fence, self.value)?;
            if self.fence.GetCompletedValue() < self.value {
                self.fence.SetEventOnCompletion(self.value, self.event)?;
                WaitForSingleObject(self.event, INFINITE);
            }
            if let Err(e) = self.device.GetDeviceRemovedReason() {
                println!("DEVICE REMOVIDO: {e}");
                self.print_messages();
                return Err(e);
            }
        }
        self.print_messages();
        Ok(())
    }

    /// Mensagens da camada de depuração desde a última chamada (só com NOVA_DEBUG=1).
    pub fn print_messages(&self) {
        let Some(q) = &self.info else {
            return;
        };
        unsafe {
            let n = q.GetNumStoredMessages();
            for i in 0..n {
                let mut len = 0usize;
                if q.GetMessage(i, None, &mut len).is_err() || len == 0 {
                    continue;
                }
                let mut buf = vec![0u64; len.div_ceil(8)];
                let msg = buf.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if q.GetMessage(i, Some(msg), &mut len).is_ok() {
                    let text = std::ffi::CStr::from_ptr((*msg).pDescription.cast()).to_string_lossy();
                    println!("  [D3D12 {:?}] {text}", (*msg).Severity.0);
                }
            }
            q.ClearStoredMessages();
        }
    }

    /// Buffer comprometido (`committed`) num heap do tipo dado.
    pub fn buffer(
        &self,
        heap: D3D12_HEAP_TYPE,
        bytes: u64,
        flags: D3D12_RESOURCE_FLAGS,
        state: D3D12_RESOURCE_STATES,
    ) -> windows::core::Result<ID3D12Resource> {
        let mut out: Option<ID3D12Resource> = None;
        unsafe {
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc(bytes, flags),
                state,
                None,
                &mut out,
            )?;
        }
        Ok(out.expect("buffer"))
    }

    /// Um heap explícito (fonte de tile mappings ou de recursos colocados).
    pub fn heap(&self, kind: D3D12_HEAP_TYPE, bytes: u64, flags: D3D12_HEAP_FLAGS) -> windows::core::Result<ID3D12Heap> {
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: bytes,
            Properties: D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() },
            Alignment: 0,
            Flags: flags,
        };
        let mut made: Option<ID3D12Heap> = None;
        unsafe { self.device.CreateHeap::<ID3D12Heap>(&raw const desc, &raw mut made)? };
        Ok(made.expect("heap"))
    }

    /// Buffer colocado em `heap` a partir de `offset`.
    pub fn placed(
        &self,
        heap: &ID3D12Heap,
        offset: u64,
        bytes: u64,
        state: D3D12_RESOURCE_STATES,
    ) -> windows::core::Result<ID3D12Resource> {
        let mut out: Option<ID3D12Resource> = None;
        unsafe {
            self.device.CreatePlacedResource(
                heap,
                offset,
                &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE),
                state,
                None,
                &mut out,
            )?;
        }
        Ok(out.expect("buffer colocado"))
    }

    /// Buffer reservado (sem memória; páginas por UpdateTileMappings).
    pub fn reserved(&self, bytes: u64) -> windows::core::Result<ID3D12Resource> {
        let mut out: Option<ID3D12Resource> = None;
        unsafe {
            self.device.CreateReservedResource(
                &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut out,
            )?;
        }
        Ok(out.expect("buffer reservado"))
    }
}

pub fn buffer_desc(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// Ponteiro da CPU de um recurso mapeável (Map do subrecurso 0; fica mapeado).
pub fn map(r: &ID3D12Resource) -> windows::core::Result<*mut u8> {
    let mut data = std::ptr::null_mut();
    unsafe { r.Map(0, None, Some(&mut data))? };
    Ok(data.cast())
}

/// Barreira de transição de um buffer inteiro.
pub fn transition(r: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: cópia do ponteiro sem AddRef; o ManuallyDrop impede o Release; `r` vive mais que a barreira.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    }
}

/// O shader de leitura: cada thread faz XOR de blocos de 16 bytes a passos de `stride` blocos; o XOR de todos os
/// resultados é o XOR de todo o buffer (a CPU confere). Lê de verdade cada byte, em acessos de 16 B coalescidos.
const READ_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), UAV(u0)"
cbuffer C : register(b0) { uint count; uint stride; uint first; uint pad; };
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
[RootSignature(RS)] [numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint4 acc = uint4(0, 0, 0, 0);
    for (uint i = id.x; i < count; i += stride) { acc ^= src.Load4((first + i) * 16); }
    dst.Store4(id.x * 16, acc);
}
"#;

/// Threads do shader de leitura (grupos de 256).
pub const READ_THREADS: u32 = 256 * 1024;

/// Pipeline do shader de leitura, com o resultado (UAV), timestamps e readback prontos.
pub struct Reader {
    pub root: ID3D12RootSignature,
    pub pso: ID3D12PipelineState,
    pub out: ID3D12Resource,
    pub back: ID3D12Resource,
    pub queries: ID3D12QueryHeap,
    pub stamps: ID3D12Resource,
}

impl Reader {
    pub fn new(gpu: &Gpu) -> windows::core::Result<Reader> {
        let code = compile(READ_HLSL, s!("main"), s!("cs_5_1"));
        unsafe {
            let root: ID3D12RootSignature = gpu.device.CreateRootSignature(0, &code)?;
            let pso: ID3D12PipelineState = gpu.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let bytes = u64::from(READ_THREADS) * 16;
            let out = gpu.buffer(
                D3D12_HEAP_TYPE_DEFAULT,
                bytes,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )?;
            let back = gpu.buffer(D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
            let mut queries: Option<ID3D12QueryHeap> = None;
            gpu.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                &mut queries,
            )?;
            let stamps = gpu.buffer(D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
            Ok(Reader { root, pso, out, back, queries: queries.expect("query heap"), stamps })
        }
    }

    /// Grava na lista aberta: ler `bytes` (múltiplo de 16) de `src` a partir de `offset` (múltiplo de 16), entre
    /// dois timestamps, e copiar resultado + timestamps para a CPU.
    pub fn record(&self, gpu: &Gpu, src: &ID3D12Resource, offset: u64, bytes: u64) {
        let l = &gpu.list;
        unsafe {
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.pso);
            let consts = [(bytes / 16) as u32, READ_THREADS, (offset / 16) as u32, 0u32];
            l.SetComputeRoot32BitConstants(0, 4, consts.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, src.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(2, self.out.GetGPUVirtualAddress());
            l.EndQuery(&self.queries, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            l.Dispatch(READ_THREADS / 256, 1, 1);
            l.EndQuery(&self.queries, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            l.ResourceBarrier(&[transition(&self.out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            l.CopyResource(&self.back, &self.out);
            l.ResourceBarrier(&[transition(&self.out, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            l.ResolveQueryData(&self.queries, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.stamps, 0);
        }
    }

    /// Depois de `run`: (segundos de GPU do dispatch, XOR de tudo que o shader leu).
    pub fn result(&self, gpu: &Gpu) -> windows::core::Result<(f64, [u32; 4])> {
        unsafe {
            let t = map(&self.stamps)?.cast::<u64>();
            let (a, b) = (t.read(), t.add(1).read());
            self.stamps.Unmap(0, None);
            let p = map(&self.back)?.cast::<[u32; 4]>();
            let mut x = [0u32; 4];
            for i in 0..READ_THREADS as usize {
                let v = p.add(i).read();
                for k in 0..4 {
                    x[k] ^= v[k];
                }
            }
            self.back.Unmap(0, None);
            Ok((b.saturating_sub(a) as f64 / gpu.ticks_per_sec as f64, x))
        }
    }
}

/// XOR de 16 em 16 bytes, como o shader faz (o que a GPU deveria achar).
pub fn xor16(bytes: &[u8]) -> [u32; 4] {
    let mut x = [0u32; 4];
    for c in bytes.chunks_exact(16) {
        for k in 0..4 {
            x[k] ^= u32::from_le_bytes(c[4 * k..4 * k + 4].try_into().unwrap());
        }
    }
    x
}

/// HLSL compilado pelo d3dcompiler_47 do Windows.
pub fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    unsafe {
        let r = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("nova-bench"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if r.is_err() {
            let e = errors.expect("erro do compilador");
            panic!(
                "{}",
                String::from_utf8_lossy(std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()))
            );
        }
        let c = code.expect("código");
        std::slice::from_raw_parts(c.GetBufferPointer().cast::<u8>(), c.GetBufferSize()).to_vec()
    }
}

/// Garante que as escritas WC saíram dos buffers de combinação da CPU.
pub fn store_fence() {
    // SAFETY: instrução sem operandos.
    unsafe { std::arch::x86_64::_mm_sfence() };
}
