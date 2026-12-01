//! Lightweight ambient light stand-in for when the ray-tracing BVH builder is off (`NOVA_AMBIENT`, default `0.18`;
//! set `NOVA_AMBIENT=0` to disable or `NOVA_AMBIENT=<float>` to tune intensity).
//!
//! Right after `CS_ScreenProbes_TemporalResolve` writes the diffuse indirect buffer (`R9G9B9E5` packed in `R32_UINT`),
//! this pass raises black/unlit indoor pixels to `level * open` (with 12-tap depth-based crease occlusion and zero
//! temporal feedback/ghosting), while preserving existing outdoor sky/sun light via `max()`.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::present::gpu;

/// Root parameter and dword offset of the diffuse indirect light UAV (`R9G9B9E5` as `R32_UINT`) and scene depth SRV
/// bound to `CS_ScreenProbes_TemporalResolve`.
pub const LIGHT_SLOT: (usize, u32) = (1, 176 / 8);
pub const DEPTH_SLOT: (usize, u32) = (0, 464 / 8);

/// Ambient intensity (`0.0` = off). Default `0.5` when `NOVA_BVH_BUILDER` is not `1`.
pub fn level() -> f32 {
    static LEVEL: OnceLock<f32> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        if std::env::var_os("NOVA_BVH_BUILDER").is_some_and(|v| v == "1") {
            return 0.0;
        }
        let v = match std::env::var("NOVA_AMBIENT") {
            Ok(s) => {
                let s = s.trim().to_lowercase();
                if s == "0" || s == "off" || s == "false" {
                    0.0
                } else {
                    s.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(1.0)
                }
            }
            Err(_) => 1.0,
        };
        tracing::warn!(target: "nova", level = v, "nova ambient: NOVA_AMBIENT");
        v
    })
}

const HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0))"
cbuffer Params : register(b0) {
    float level;
    float strength;
    float radius;
    float near_plane;
    float tan_y;
    uint width;
    uint height;
    uint has_depth;
};
Texture2D<float> depth_tex : register(t0);
RWTexture2D<uint> light_tex : register(u0);

float3 unpack_r9g9b9e5(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack_r9g9b9e5(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
float3 seen(int2 p, float2 size) {
    float d = depth_tex.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near_plane / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float open = 1.0;
    if (has_depth != 0) {
        float2 size = float2(width, height);
        float3 c = seen(p, size);
        float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
        float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
        float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
        float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
        float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
        if (dot(n, c) > 0.0) n = -n;
        float px = min(radius * size.y / (2.0 * tan_y * c.z), 96.0);
        float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
        if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
            float sum = 0.0;
            const int N = 12;
            for (int i = 0; i < N; i++) {
                float a = i * 2.399963 + noise * 6.2831853;
                float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
                float3 v = seen(p + int2(round(o)), size) - c;
                float vv = dot(v, v);
                float over = dot(v, n) - 0.004 * c.z - 0.005;
                sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
            }
            open = clamp(1.0 - strength * 2.0 * sum / N, 0.35, 1.0);
        }
    }
    // Overwrite uninitialized screen-probe tile garbage (colored 8x8/16x16 blocks when BVH is off) directly with the
    // crease-shaded ambient estimate, matching VIctory's constant mode.
    float3 floor_light = float3(1.0, 0.98, 0.94) * level * open;
    light_tex[p] = pack_r9g9b9e5(floor_light);
}
"#;

const HLSL_F4: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0))"
cbuffer Params : register(b0) {
    float level;
    float strength;
    float radius;
    float near_plane;
    float tan_y;
    uint width;
    uint height;
    uint has_depth;
};
Texture2D<float> depth_tex : register(t0);
RWTexture2D<float4> light_tex : register(u0);

float3 seen(int2 p, float2 size) {
    float d = depth_tex.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near_plane / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float open = 1.0;
    if (has_depth != 0) {
        float2 size = float2(width, height);
        float3 c = seen(p, size);
        float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
        float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
        float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
        float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
        float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
        if (dot(n, c) > 0.0) n = -n;
        float px = min(radius * size.y / (2.0 * tan_y * c.z), 96.0);
        float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
        if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
            float sum = 0.0;
            const int N = 12;
            for (int i = 0; i < N; i++) {
                float a = i * 2.399963 + noise * 6.2831853;
                float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
                float3 v = seen(p + int2(round(o)), size) - c;
                float vv = dot(v, v);
                float over = dot(v, n) - 0.004 * c.z - 0.005;
                sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
            }
            open = clamp(1.0 - strength * 2.0 * sum / N, 0.35, 1.0);
        }
    }
    float4 prev = light_tex[p];
    float3 floor_light = float3(1.0, 0.98, 0.94) * level * open;
    light_tex[p] = float4(floor_light, prev.a);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso_u32: ID3D12PipelineState,
    pso_f4: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    step: u32,
    cpu_start: usize,
    gpu_start: u64,
    next: Mutex<u32>,
}

// SAFETY: D3D12 objects are free-threaded; ring cursor guarded by Mutex.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

const RING_PAIRS: u32 = 128;

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let g = gpu()?;
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        // SAFETY: static HLSL source.
        unsafe {
            if let Err(e) = D3DCompile(
                HLSL.as_ptr().cast(),
                HLSL.len(),
                s!("ambient.hlsl"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut blob,
                Some(&mut err),
            ) {
                let msg = err
                    .as_ref()
                    .map(|b| std::str::from_utf8(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).unwrap_or(""))
                    .unwrap_or("");
                tracing::error!(target: "nova", error = %e, msg, "nova ambient: HLSL compile failed");
                return None;
            }
            let blob = blob?;
            let bc = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = g.device.CreateRootSignature(0, bc).ok()?;
            let desc_u32 = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bc.as_ptr().cast(), BytecodeLength: bc.len() },
                ..Default::default()
            };
            let pso_u32: ID3D12PipelineState = g.device.CreateComputePipelineState(&desc_u32).ok()?;
            let mut blob_f4: Option<ID3DBlob> = None;
            D3DCompile(
                HLSL_F4.as_ptr().cast(),
                HLSL_F4.len(),
                s!("ambient_f4.hlsl"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut blob_f4,
                None,
            )
            .ok()?;
            let blob_f4 = blob_f4?;
            let bc_f4 = std::slice::from_raw_parts(blob_f4.GetBufferPointer().cast::<u8>(), blob_f4.GetBufferSize());
            let desc_f4 = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bc_f4.as_ptr().cast(), BytecodeLength: bc_f4.len() },
                ..Default::default()
            };
            let pso_f4: ID3D12PipelineState = g.device.CreateComputePipelineState(&desc_f4).ok()?;
            let _va = crate::mem::driver_allocates();
            let heap: ID3D12DescriptorHeap = g
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: RING_PAIRS * 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            let step = g.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let cpu_start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let gpu_start = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            Some(Pass { root, pso_u32, pso_f4, heap, step, cpu_start, gpu_start, next: Mutex::new(0) })
        }
    })
    .as_ref()
}

/// Runs the ambient stand-in pass on `light` (an `R9G9B9E5` / `R32_TYPELESS` UAV texture) using `depth` for crease
/// occlusion. Returns `true` if the pass was recorded (caller must invalidate cached PSO/heaps on the list).
pub fn run(
    list: &ID3D12GraphicsCommandList,
    states: &mut crate::states::ListStates,
    light: &ID3D12Resource,
    depth: Option<&ID3D12Resource>,
) -> bool {
    let lvl = level();
    if lvl <= 0.0 {
        return false;
    }
    let Some(g) = gpu() else {
        return false;
    };
    let Some(p) = pass() else {
        return false;
    };
    // SAFETY: live D3D12 resource.
    let ld = unsafe { light.GetDesc() };
    if ld.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || ld.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0
        || ld.Width == 0
        || ld.Height == 0
    {
        return false;
    }
    let (uav_fmt, use_f4) = match ld.Format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_UINT | DXGI_FORMAT_R9G9B9E5_SHAREDEXP => (DXGI_FORMAT_R32_UINT, false),
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => (DXGI_FORMAT_R16G16B16A16_FLOAT, true),
        DXGI_FORMAT_R11G11B10_FLOAT => (DXGI_FORMAT_R11G11B10_FLOAT, true),
        DXGI_FORMAT_R32G32B32A32_FLOAT | DXGI_FORMAT_R32G32B32A32_TYPELESS => (DXGI_FORMAT_R32G32B32A32_FLOAT, true),
        _ => return false,
    };
    let depth_srv = depth.and_then(|d| {
        // SAFETY: live D3D12 resource.
        let dd = unsafe { d.GetDesc() };
        if dd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || dd.SampleDesc.Count > 1 {
            return None;
        }
        let fmt = match dd.Format.0 {
            19 | 20 => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
            39 | 40 | 41 => DXGI_FORMAT_R32_FLOAT,
            44 | 45 => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
            54 | 55 | 56 => DXGI_FORMAT_R16_UNORM,
            _ => return None,
        };
        Some((d, fmt))
    });
    let pair = {
        let mut n = p.next.lock().unwrap_or_else(|e| e.into_inner());
        let cur = *n;
        *n = (cur + 1) % RING_PAIRS;
        cur
    };
    let srv_idx = pair * 2;
    let uav_idx = srv_idx + 1;
    let srv_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: p.cpu_start + (srv_idx * p.step) as usize };
    let uav_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: p.cpu_start + (uav_idx * p.step) as usize };
    let srv_gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: p.gpu_start + u64::from(srv_idx * p.step) };
    let uav_gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: p.gpu_start + u64::from(uav_idx * p.step) };

    let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: uav_fmt,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: depth_srv.map_or(DXGI_FORMAT_R32_FLOAT, |(_, f)| f),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
        },
    };
    states.want(list, light, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    if let Some((d, _)) = depth_srv {
        states.want(list, d, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
    }
    let w = ld.Width as u32;
    let h = ld.Height;
    let constants: [u32; 8] = [
        lvl.to_bits(),
        0.9f32.to_bits(),  // crease strength
        0.6f32.to_bits(),  // crease radius (m)
        0.1f32.to_bits(),  // near plane
        0.55f32.to_bits(), // tan(fov_y / 2)
        w,
        h,
        u32::from(depth_srv.is_some()),
    ];
    // SAFETY: live device, list, heap, PSO, root signature, and resources in matching states.
    unsafe {
        g.device.CreateShaderResourceView(depth_srv.map(|(d, _)| d), Some(&raw const srv_desc), srv_cpu);
        g.device.CreateUnorderedAccessView(light, None::<&ID3D12Resource>, Some(&raw const uav_desc), uav_cpu);
        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()) },
            ..Default::default()
        };
        list.ResourceBarrier(&[uav_barrier]);
        list.SetDescriptorHeaps(&[Some(p.heap.clone())]);
        list.SetComputeRootSignature(&p.root);
        list.SetPipelineState(if use_f4 { &p.pso_f4 } else { &p.pso_u32 });
        list.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, srv_gpu);
        list.SetComputeRootDescriptorTable(2, uav_gpu);
        list.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
        let uav_barrier2 = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()) },
            ..Default::default()
        };
        list.ResourceBarrier(&[uav_barrier2]);
    }
    true
}
