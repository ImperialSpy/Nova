//! Fingerprints the shader translator (victory-shader's sources, as VIctory's victory-gpu build.rs), so translations
//! cached on disk (src/shader_cache.rs) last until the translator or the entry's form changes.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn find_victory_shader(here: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("NOVA_VICTORY_SHADER") {
        let p = PathBuf::from(p);
        if p.join("src").is_dir() {
            return p;
        }
    }
    let bundled = here.join("../../runtime/crates/victory-shader");
    if bundled.join("src").is_dir() {
        return bundled;
    }
    let sibling = here.join("../../../VIctory/crates/victory-shader");
    if sibling.join("src").is_dir() {
        return sibling;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let from_cwd = cwd.join("crates/victory-shader");
        if from_cwd.join("src").is_dir() {
            return from_cwd;
        }
    }
    if let Some(out) = std::env::var_os("OUT_DIR") {
        for anc in PathBuf::from(out).ancestors() {
            let cand = anc.join("crates/victory-shader");
            if cand.join("src").is_dir() {
                return cand;
            }
        }
    }
    sibling
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let shader = find_victory_shader(&here);
    let mut all = vec![shader.join("Cargo.toml"), here.join("src/shader_cache.rs")];
    let source = shader.join("src");
    assert!(
        source.is_dir(),
        "victory-shader not found at {} (set NOVA_VICTORY_SHADER or place the VIctory checkout beside Nova)",
        source.display()
    );
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rustc-env=NOVA_TRANSLATOR={}", hash.finalize().to_hex());
    // The code that turns the title's pipelines into host ones: pipelines kept on disk (src/library.rs) are named
    // with it, so a change there never loads a pipeline made the old way.
    let mut code = blake3::Hasher::new();
    for path in [
        here.join("src/pso.rs"),
        here.join("src/library.rs"),
        here.join("../nova-d3d12x/src/format.rs"),
        here.join("../nova-d3d12x/src/pipeline.rs"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes: Vec<u8> = std::fs::read(&path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        code.update(&(bytes.len() as u64).to_le_bytes());
        code.update(&bytes);
    }
    println!("cargo:rustc-env=NOVA_PSO_CODE={}", code.finalize().to_hex());
}
