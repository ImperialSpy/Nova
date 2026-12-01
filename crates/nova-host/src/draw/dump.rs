//! NOVA_DUMP=hash,hash (local diagnostic): what a pipeline's draws read, as Nova resolves it, for comparing with the
//! working renderer (VIctory-NVIDIA's VICTORY_DUMP, the same fields). Per stage: the user data words that are not
//! tables, each table entry the shader names (the slot's kind letter, descriptor.rs `kinds_of`: c is a constant
//! buffer left zero, n / u / p / x / q null views; its title address and first words), and each root view with the
//! path Nova took for it (direct, a copy of ours, or the zeroed buffer). The first 4 binds of each pipeline after
//! NOVA_DUMP_FRAME (default 0), then every 400th.
//!
//! Words are read on the CPU from the title's memory: for memory only the card holds, "card" (what the GPU sees
//! there is not visible from here).

use super::*;
use victory_shader::ResourceType;

fn wanted() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("NOVA_DUMP")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

fn from_frame() -> u64 {
    static F: OnceLock<u64> = OnceLock::new();
    *F.get_or_init(|| std::env::var("NOVA_DUMP_FRAME").ok().and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// The first 16 hex digits of BLAKE3 of a shader's container: VIctory's name for it.
pub(super) fn victory_name(bytes: &[u8]) -> String {
    let h = blake3::hash(bytes);
    h.as_bytes()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Per pipeline object: whether it is dumped (its name, with VIctory's hashes) and how many binds were seen.
static SEEN: std::sync::Mutex<Option<std::collections::HashMap<usize, (Option<String>, u64)>>> = std::sync::Mutex::new(None);

/// `n` words at title address `at` if the CPU can read them (`None`: not readable from here).
fn peek(at: u64, n: usize) -> Option<Vec<u32>> {
    if at == 0 {
        return None;
    }
    let len = (n * 4) as u64;
    let ok = if crate::mem::ours(at) {
        crate::mem::cpu_reaches(at, len)
    } else {
        use windows::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, PAGE_GUARD, VirtualQuery};
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a query of our own address space.
        let got = unsafe { VirtualQuery(Some(at as *const std::ffi::c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        got != 0
            && info.State == MEM_COMMIT
            && info.Protect.0 & (PAGE_NOACCESS.0 | PAGE_GUARD.0) == 0
            && at + len <= info.BaseAddress as u64 + info.RegionSize as u64
    };
    if !ok {
        return None;
    }
    // SAFETY: committed, readable memory (checked above), `n` words.
    Some((0..n).map(|k| unsafe { ((at + 4 * k as u64) as *const u32).read_unaligned() }).collect())
}

fn words(at: u64, n: usize) -> String {
    match peek(at, n) {
        None if crate::mem::gpu_address(at).is_some() => "card".into(),
        None => "unreadable".into(),
        Some(w) if w.iter().all(|&x| x == 0) => "all zero".into(),
        Some(w) => {
            let f: Vec<String> = w.iter().map(|&x| {
                let v = f32::from_bits(x);
                if v.is_finite() && (v == 0.0 || (v.abs() > 1e-6 && v.abs() < 1e7)) { format!("{v:.3}") } else { format!("{x:#x}") }
            }).collect();
            format!("[{}]", f.join(" "))
        }
    }
}

/// The last stage's name ("pixel <hash> victory <hash>").
fn short_name(name: &str) -> &str {
    name.split(", ").last().unwrap_or(name)
}

/// `t` joins the probes (present.rs) under `what`, once, up to 24.
fn probe_texture(what: String, t: &ID3D12Resource) {
    let mut probes = crate::present::DUMP_PROBES.lock().unwrap_or_else(|e| e.into_inner());
    if probes.len() < 24 && !probes.iter().any(|(_, p)| p.as_raw() == t.as_raw()) {
        probes.push((what, t.clone()));
    }
}

/// After `set_common` bound pipeline `hp` for a draw or dispatch.
pub(super) fn bound(l: &NovaList, hp: &crate::pso::HostPipeline, compute: bool) {
    let list = wanted();
    if list.is_empty() || nova_d3d12x::frame::frames() < from_frame() {
        return;
    }
    let (name, n) = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let e = seen.get_or_insert_with(Default::default).entry(l.draw.pipeline).or_insert_with(|| {
            let names: Vec<String> = hp
                .stages
                .iter()
                .map(|s| format!("{} {:016x} victory {}", s.shader.stage, s.shader.hash, victory_name(&s.shader.bytes)))
                .collect();
            let all = names.join(", ");
            let lower = all.to_lowercase();
            let hit = list.iter().any(|w| lower.contains(w.as_str()));
            // NOVA_SHADER_SAVE=<dir>: a dumped pipeline's shaders as the title gave them (.cdxil) and as translated
            // (.dxil), for dxc -dumpbin.
            if hit && let Some(dir) = std::env::var_os("NOVA_SHADER_SAVE") {
                let dir = std::path::PathBuf::from(dir);
                let _ = std::fs::create_dir_all(&dir);
                for s in &hp.stages {
                    let stem = format!("{:016x}.{}", s.shader.hash, s.shader.stage);
                    let _ = std::fs::write(dir.join(format!("{stem}.cdxil")), &s.shader.bytes[..]);
                    if let Some(t) = crate::pso::translated(&s.shader) {
                        let _ = std::fs::write(dir.join(format!("{stem}.dxil")), &t.host.dxil);
                    }
                }
            }
            (hit.then_some(all), 0)
        });
        let Some(name) = e.0.clone() else {
            return;
        };
        e.1 += 1;
        (name, e.1)
    };
    // NOVA_DUMP_EVERY=n (local): every nth bind after the first 4 (default 400).
    static EVERY: OnceLock<u64> = OnceLock::new();
    let every = *EVERY.get_or_init(|| std::env::var("NOVA_DUMP_EVERY").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(400));
    if n > 4 && n % every != 0 {
        return;
    }
    let root = &l.draw.roots[root_of(compute)];
    let mut out: Vec<String> = Vec::new();
    for stage in &hp.stages {
        let Some(t) = crate::pso::translated(&stage.shader) else {
            out.push(format!("{}: not translated", stage.shader.stage));
            continue;
        };
        // User data that is not a table: constants, root view addresses, host words.
        let mut user = Vec::new();
        for u in &t.host.user_data {
            let s = usize::from(u.slot);
            let v = match u.root {
                RootType::Constants => root.constants.get(s).and_then(|c| c.get(u.dword as usize)).copied().unwrap_or(0),
                RootType::Descriptor => {
                    let a = root.views.get(s).copied().unwrap_or(0);
                    if u.dword == 0 { a as u32 } else { (a >> 32) as u32 }
                }
                RootType::Other(kind) => host_word(root, kind, u.slot, u.dword),
                _ => continue,
            };
            user.push(format!("{}={:?}/s{}/d{}:{v:#x}", u.index, u.root, u.slot, u.dword));
        }
        // Table entries the shader names.
        let mut tables = Vec::new();
        for u in &t.used {
            if !matches!(u.root, RootType::Table) {
                continue;
            }
            let s = usize::from(u.slot);
            let handle = root.tables.get(s).copied().unwrap_or(0);
            let entry = handle.wrapping_add(u64::from(u.table_offset_dwords) * 4);
            let (letter, index, tex) = match nova_d3d12x::heap::locate(entry) {
                Some((heap, index)) => {
                    // A host texture behind the slot: its size, format and (NOVA_WRITERS=1) the pipelines that wrote it.
                    let tex = crate::descriptor::texture_at_slot(heap, index).map(|t| {
                        // SAFETY: a live texture.
                        let d = unsafe { t.GetDesc() };
                        // The textures it reads or writes join the probes too (present.rs), once each.
                        probe_texture(format!("{} {:?} t{s}+{} {}x{} f{}", short_name(&name), u.kind, u.table_offset_dwords, d.Width, d.Height, d.Format.0), &t);
                        format!(" tex {}x{}x{} f{} writers={:?}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, writers_of(&t))
                    });
                    (crate::descriptor::kinds_of(heap, index, 1), index.to_string(), tex.unwrap_or_default())
                }
                None => ("-".into(), "no heap".into(), String::new()),
            };
            let addr = crate::descriptor::view_address(handle, u.table_offset_dwords);
            // A null view: is there a host buffer behind its address now (made too early, before the memory was)?
            let letter = if letter == "n" || letter == "u" {
                format!("{letter} buffer_now={}", addr != 0 && crate::mem::buffer_at(addr).is_some())
            } else {
                letter
            };
            let what = if matches!(u.kind, ResourceType::Cbv) || u.stride > 0 || letter == "B" || letter == "P" {
                format!(" {}", words(addr, 8))
            } else {
                String::new()
            };
            tables.push(format!("t{s}+{} {:?}{} '{letter}' @{index} addr={addr:#x}{what}{tex}", u.table_offset_dwords, u.kind, if u.stride > 0 { format!(" stride {}", u.stride) } else { String::new() }));
        }
        // Root views and the path Nova takes for each (set_common).
        let mut views = Vec::new();
        for (list, kind) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav")] {
            for &(slot, _) in list {
                if matches!(slot, SLOT_STRIDES | SLOT_TABLE_STRIDES | SLOT_MEMORY | SLOT_FAULTS) {
                    views.push(format!("{kind} {slot}: ours"));
                    continue;
                }
                let a = root.views.get(usize::from(slot)).copied().unwrap_or(0);
                let path = match crate::mem::gpu_address(a) {
                    Some((va, _)) if a != 0 && va % 256 != 0 && kind == "cbv" => "root copy",
                    Some(_) if a != 0 => "direct",
                    _ if a != 0 && kind != "uav" => "cpu copy or zero",
                    _ if kind == "uav" => "sink",
                    _ => "zero",
                };
                views.push(format!("{kind} {slot}: {a:#x} {path} {}", words(a, 8)));
            }
        }
        out.push(format!(
            "{}: user [{}] tables [{}] views [{}] memory_by_address {} view_address {}",
            stage.shader.stage,
            user.join(" "),
            tables.join("; "),
            views.join("; "),
            t.host.root_srvs.contains(&SLOT_MEMORY),
            t.host.user_data.iter().any(|u| matches!(u.root, RootType::Other(k) if k == USER_VIEW_ADDRESS || k == USER_VIEW_ADDRESS + 1)),
        ));
    }
    // Its render targets join the probes (present.rs), once each.
    for (i, t) in l.draw.colour.iter().enumerate() {
        probe_texture(format!("{} target {i}", short_name(&name)), t);
    }
    // The depth target, the state it is in, and the pipeline's depth test (enable, write mask, func, format).
    let depth = l.draw.depth.as_ref().map_or_else(
        || "none".to_string(),
        |t| {
            probe_texture(format!("{} depth", short_name(&name)), t);
            // SAFETY: a live host texture.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} state {:#x}", d.Width, d.Height, d.Format.0, l.draw.depth_state.0)
        },
    );
    let depth_test = nova_d3d12x::pipeline::pipeline(l.draw.pipeline as This)
        .and_then(|pp| pp.graphics.as_ref())
        .map_or_else(String::new, |g| {
            let w = |k: usize| g.depth_stencil.get(4 * k..4 * k + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            format!("on {} write {} func {} format {}", w(0), w(1), w(2), g.depth_format)
        });
    let vp = l.draw.last_viewport.map(|v| format!("{:?}", v)).unwrap_or_default();
    let targets: Vec<String> = l
        .draw
        .colour
        .iter()
        .map(|t| {
            // SAFETY: a live host texture.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
        })
        .collect();
    tracing::warn!(
        target: "nova",
        pipeline = %name,
        bind = n,
        frame = nova_d3d12x::frame::frames(),
        topology = l.draw.topology,
        index = ?l.draw.index.map(|i| (format!("{:#x}", i.address), i.size, i.format)),
        viewport = %vp,
        targets = ?targets,
        depth = %depth,
        depth_test = %depth_test,
        stages = %out.join(" | "),
        "nova dump"
    );
}
