# Nova Build Order

0. (done) Architecture, hypotheses, and console memory contracts.
1. Benchmarks `t1` and `t2` (standalone Windows programs, no game required): validate memory hypotheses H1 and H2 before integration (`bench/`, `cargo run --release --bin t1` / `--bin t2`).
2. `nova-mem`: region/class/backing model (`crates/nova-mem`) — pure Rust, unit-tested. (done)
3. `nova-gpu`: `memory.rs` (done: `XMem` → backings behind the `Host` trait, unit-tested) + real D3D12 `Host` (`GPU_UPLOAD` heap + placed resource + `Map`; reserved buffer + `VirtualAlloc` `NOACCESS`; page heaps; `UpdateTileMappings`). Then minimal D3D12.X objects (device, queue, list, fence) over the D3D12 host with Nova's memory backend, integrated into `victory-hle` under `VICTORY_RENDERER=nova`.
4. First target: title menu (30 fps, low draw count) using VIctory's shader translator.
5. Next target: opening gameplay and cutscenes; benchmark and compare against VIctory on the same scene.

## Pivot: Nova as the Renderer, VIctory as the Runtime Provider
Why: early prototyping (placing the 32-bit heap in VRAM inside VIctory) showed that grafting Nova's memory model into `victory-gpu` fights its core premise (title memory in RAM + shadow copies + change watching): CPU reads of VRAM from refreshes, descriptor scans (~40k/frame), fills (~10k/frame), and texture re-uploads dropped menu performance from 21–23 fps to 8 fps. The bottleneck is `victory-gpu`'s shadow-copy architecture, not Nova's memory placement.

What stays from VIctory (code that does not bottleneck FPS): `victory-loader` + `victory-pe` (executable loading), `victory-hle` (OS/kernel/audio/input/files, except graphics `xmem` and `d3d12x`), `victory-shader` (RDNA2 → DXIL translator), `victory-formats` (texture formats/tiling). Replaced: `victory-gpu` in full.

What Nova provides (new crates built over `nova-mem` / `nova-gpu`):
1. `nova-d3d12x`: the D3D12.X objects titles call (device, queue, command lists, fences, descriptor heaps, placed resources, PSO/root signature), matching the exact vtable layouts expected by titles.
2. **Memory**: all graphics memory managed by Nova's `XMem` (32-bit heap, `V`, `C`, physical pools) — validated by benches `t1`–`t4`.
3. **Descriptors**: title descriptor heap = host descriptor heap, slot-for-slot; `Create*View` writes directly to the host slot.
4. **Command lists**: recorded directly into host D3D12 command lists, resolving title address → host resource + offset (`nova-gpu` `list.rs`).
5. **Shaders**: `victory-shader` used as a library (translates RDNA2 → DXIL + root/user-data metadata); Nova constructs root signatures and bindings.
6. **Textures**: native host resources + GPU compute detiling directly from Nova's VRAM backing blocks (avoiding CPU reads of VRAM).
