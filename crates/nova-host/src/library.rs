//! Host pipelines kept on disk (a D3D12 pipeline library, as alt-layer keeps the driver's pipeline blobs): the driver
//! compiles each translated pipeline in ~1 s and its own cache did not keep them between runs
//! (run step7: 709 pipelines, 674 s of compiling, as in the run before). A pipeline stored
//! here comes back in milliseconds in the next run.
//!
//! Files under NOVA_PIPELINE_CACHE (default %LOCALAPPDATA%\nova): pipelines.bin (the library), pipelines.names (the
//! names stored, which the library cannot list: the recipes of what the title used, made again as soon as the title
//! makes such a pipeline, pso.rs). NOVA_PIPELINE_CACHE=0: none. A library the driver refuses (another driver
//! version) starts empty.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, PCWSTR};

use crate::present::gpu;

/// Pipelines loaded from the library, stored in it, loads that failed (made again), and saves.
pub static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

struct Library {
    lib: ID3D12PipelineLibrary1,
    /// The blob it was made from (D3D12 reads it for as long as the library lives).
    _blob: Vec<u8>,
    names: HashSet<String>,
}

// SAFETY: D3D12 objects are free-threaded; used under its lock.
unsafe impl Send for Library {}

static DIRTY: AtomicBool = AtomicBool::new(false);
static USED_DIRTY: AtomicBool = AtomicBool::new(false);

fn used_set() -> Option<&'static RwLock<HashSet<u64>>> {
    static SET: OnceLock<Option<RwLock<HashSet<u64>>>> = OnceLock::new();
    SET.get_or_init(|| {
        let dir = folder()?;
        let set: HashSet<u64> = std::fs::read_to_string(dir.join("pipelines.used"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| u64::from_str_radix(l.trim(), 16).ok())
            .collect();
        if !set.is_empty() {
            tracing::warn!(target: "nova", count = set.len(), "nova pipelines: prewarm list loaded (pipelines.used)");
        }
        Some(RwLock::new(set))
    })
    .as_ref()
}

/// Whether this translator-independent console pipeline recipe was used in an earlier run (`pipelines.used`).
pub fn used(key: u64) -> bool {
    used_set().is_some_and(|s| s.read().unwrap_or_else(|e| e.into_inner()).contains(&key))
}

/// Records a console pipeline recipe as used by the title so future runs prewarm its shaders and PSO during loading,
/// even across shader-translator or driver updates.
pub fn note_used(key: u64) {
    let Some(s) = used_set() else {
        return;
    };
    if s.read().unwrap_or_else(|e| e.into_inner()).contains(&key) {
        return;
    }
    if s.write().unwrap_or_else(|e| e.into_inner()).insert(key) {
        USED_DIRTY.store(true, Relaxed);
    }
}

fn folder() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if std::env::var("NOVA_PIPELINE_CACHE").is_ok_and(|v| v == "0") {
            return None;
        }
        let dir = std::env::var_os("NOVA_PIPELINE_CACHE")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("nova")))?;
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    })
    .as_ref()
}

fn library() -> Option<&'static Mutex<Library>> {
    static LIB: OnceLock<Option<Mutex<Library>>> = OnceLock::new();
    LIB.get_or_init(|| {
        let dir = folder()?;
        let g = gpu()?;
        let device = g.device.cast::<ID3D12Device1>().ok()?;
        let blob = std::fs::read(dir.join("pipelines.bin")).unwrap_or_default();
        let names: HashSet<String> = std::fs::read_to_string(dir.join("pipelines.names"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .filter(|l| !l.is_empty())
            .collect();
        // SAFETY: the blob outlives the library (kept beside it).
        let made: windows::core::Result<ID3D12PipelineLibrary1> =
            unsafe { device.CreatePipelineLibrary(&blob) };
        let (lib, blob, names) = match made {
            Ok(lib) => (lib, blob, names),
            Err(e) => {
                tracing::warn!(target: "nova", error = %e, bytes = blob.len(), "nova pipelines: the library on disk is not this driver's; starting it empty");
                // SAFETY: an empty library.
                let lib = unsafe { device.CreatePipelineLibrary(&[]) }.ok()?;
                (lib, Vec::new(), HashSet::new())
            }
        };
        tracing::warn!(target: "nova", dir = %dir.display(), pipelines = names.len(), bytes = blob.len(), "nova pipelines: library on disk");
        Some(Mutex::new(Library { lib, _blob: blob, names }))
    })
    .as_ref()
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Whether the library holds a pipeline of this name (one the title used in an earlier run).
pub fn known(name: &str) -> bool {
    library().is_some_and(|l| l.lock().unwrap_or_else(|e| e.into_inner()).names.contains(name))
}

/// The pipeline `name`: loaded from the library if it is there (`load`), else made (`create`) and stored.
pub fn pipeline(
    name: &str,
    load: impl FnOnce(&ID3D12PipelineLibrary1, PCWSTR) -> windows::core::Result<ID3D12PipelineState>,
    create: impl FnOnce() -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    let Some(l) = library() else {
        return create();
    };
    let w = wide(name);
    {
        let mut lib = l.lock().unwrap_or_else(|e| e.into_inner());
        if lib.names.contains(name) {
            match load(&lib.lib, PCWSTR(w.as_ptr())) {
                Ok(p) => {
                    COUNTS[0].fetch_add(1, Relaxed);
                    return Ok(p);
                }
                Err(_) => {
                    // (Not in the library after all: made and stored again.)
                    lib.names.remove(name);
                    COUNTS[2].fetch_add(1, Relaxed);
                }
            }
        }
    }
    let p = create()?;
    let mut lib = l.lock().unwrap_or_else(|e| e.into_inner());
    if !lib.names.contains(name) {
        // SAFETY: a live pipeline, a NUL-terminated name.
        if unsafe { lib.lib.StorePipeline(PCWSTR(w.as_ptr()), &p) }.is_ok() {
            lib.names.insert(name.to_owned());
            DIRTY.store(true, Relaxed);
            COUNTS[1].fetch_add(1, Relaxed);
        }
    }
    Ok(p)
}

/// Writes the library and its names if pipelines were stored since the last save (the status tick, lib.rs).
pub fn save() {
    // Save the tiny translator-independent `pipelines.used` prewarm list every ~15 s when dirty.
    static LAST_USED: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if USED_DIRTY.load(Relaxed) {
        let due = {
            let mut last = LAST_USED.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(15)) {
                *last = Some(std::time::Instant::now());
                true
            } else {
                false
            }
        };
        if due && USED_DIRTY.swap(false, Relaxed)
            && let (Some(s), Some(dir)) = (used_set(), folder())
        {
            let mut keys: Vec<u64> = s.read().unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
            keys.sort_unstable();
            let mut text = String::with_capacity(keys.len() * 17);
            for k in keys {
                use std::fmt::Write;
                let _ = writeln!(text, "{k:016x}");
            }
            let path = dir.join("pipelines.used");
            let tmp = dir.join(format!("pipelines.used.tmp{}", std::process::id()));
            if !(std::fs::write(&tmp, text.as_bytes()).is_ok() && std::fs::rename(&tmp, &path).is_ok()) {
                USED_DIRTY.store(true, Relaxed);
            }
        }
    }
    // At most once a minute: the library holds every pipeline's compiled code (hundreds of MB written whole).
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) || !DIRTY.load(Relaxed) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    if !DIRTY.swap(false, Relaxed) {
        return;
    }
    let (Some(l), Some(dir)) = (library(), folder()) else {
        return;
    };
    let lib = l.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: a buffer of the size the library asks for.
    let bytes = unsafe {
        let n = lib.lib.GetSerializedSize();
        let mut buf = vec![0u8; n];
        if lib.lib.Serialize(&mut buf).is_err() {
            DIRTY.store(true, Relaxed);
            return;
        }
        buf
    };
    let names: Vec<&str> = lib.names.iter().map(String::as_str).collect();
    let text = names.join("\n");
    drop(lib);
    // Written whole under other names, then renamed over the old ones.
    let write = |file: &str, data: &[u8]| {
        let path = dir.join(file);
        let tmp = dir.join(format!("{file}.tmp{}", std::process::id()));
        std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, &path).is_ok()
    };
    if write("pipelines.bin", &bytes) && write("pipelines.names", text.as_bytes()) {
        COUNTS[3].fetch_add(1, Relaxed);
    } else {
        DIRTY.store(true, Relaxed);
    }
}
