//! The title's constant buffers in its transient pool at 256 bytes
//! (`VICTORY_CBV_ALIGN=1`, off by default; build b99f876b only).
//!
//! The console places constant buffers at 16 bytes
//! (`D3D12_CONSTANT_BUFFER_DATA_PLACEMENT_ALIGNMENT` is 16 in the GDK's
//! `d3d12_xs.h`, 256 on the PC), and the title asks its pool for 16: each
//! of its routines that put a draw's constants in the pool and bind them to
//! a slot (FUN_1400378c0 copies them, FUN_14248d6d0 has a callback write
//! them, FUN_144d9f510 copies them) calls the pool's allocator
//! (FUN_144d9f3e0 -> FUN_144d9d9a0, a bump down a 128 KiB page, aligned to
//! what it is asked from the pool's base, which is 64 KiB aligned) after
//! `mov r8d, 10h`. A view of a constant buffer at 16 bytes cannot be a host
//! view of the same memory, so every draw's table that holds one is made
//! afresh with the constants copied to aligned upload memory (2026-11-30
//! census: 12,749 of 13,525 tables made afresh a frame held one, 17,589
//! fills). Here the three `mov r8d, 10h` become `mov r8d, 100h`: the same
//! instruction, so nothing else of the title's code moves. A buffer then
//! takes up to 240 bytes more of its page.

use windows_sys::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache,
    Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect},
    Threading::GetCurrentProcess,
};

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Where the alignment is given (image RVAs): `mov r8d, 10h`. The graphics
/// contexts' three routines, then the compute contexts' twins, which put
/// their constants in the compute pool (FUN_144e32420): FUN_14004c100
/// (copied), FUN_14248d780 (callback), FUN_144eeccb0.
const SITES: [usize; 6] = [0x378dd, 0x248d6ed, 0x4d9f530, 0x4c11d, 0x248d79d, 0x4eeccd0];
const EXPECT: [u8; 6] = [0x41, 0xb8, 0x10, 0, 0, 0];

/// `VICTORY_CBV_ALIGN`: 0 nothing; 1 the pool's constant buffers; 2 (the
/// default since 2026-12-01, with the heap's twin) those and the materials'
/// constant heap.
pub fn level() -> u32 {
    static LEVEL: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_CBV_ALIGN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(2))
}

/// Whether the title's constant buffers are placed at 256 bytes (any level).
pub fn on() -> bool {
    level() > 0
}

/// The materials' constant heap (`VICTORY_CBV_ALIGN=2`): the title keeps
/// the constant buffers of its materials in a heap of its own (18 MB in part
/// 4 of its graphics heap, after the per-frame arenas): a bitmap of 16-byte
/// units, one bit each (FUN_145acf100 sets it up, FUN_1400f9f00 takes a run
/// next-fit, FUN_144fb0330 gives one back; 4,733 views a frame, 265 bytes
/// each on average, 28 % of it in use at the start of the game). Made
/// units of 256 bytes: the heap's units counted with `>> 8`, a unit's address
/// `<< 8`, and a size rounded up to 256 where it was to 16. Five places:
/// three shifts whose count changes in place, and two `add r, 0Fh; shr r, 4`
/// (8 bytes; 0xFF does not fit the add's signed byte) that jump to code of
/// ours doing `add r, 0FFh; shr r, 8` and back.
mod heap {
    /// (RVA, the instruction, the same with a count of 8).
    pub(super) const SHIFTS: [(usize, [u8; 4], [u8; 4]); 3] = [
        // FUN_145acf100: shr rdx, 4 (the units, from the bytes)
        (0x5acf120, [0x48, 0xc1, 0xea, 0x04], [0x48, 0xc1, 0xea, 0x08]),
        // FUN_1400f9f00: shl rax, 4 (a unit's address)
        (0xfa08f, [0x48, 0xc1, 0xe0, 0x04], [0x48, 0xc1, 0xe0, 0x08]),
        // FUN_144fb0330: shr rax, 4 (the first unit given back)
        (0x4fb0356, [0x48, 0xc1, 0xe8, 0x04], [0x48, 0xc1, 0xe8, 0x08]),
    ];
    /// (RVA, `add r, 0Fh; shr r, 4`, its replacement in our code).
    pub(super) const ROUNDS: [(usize, [u8; 8], [u8; 11]); 2] = [
        // FUN_1400f9f00: the units asked for (rdx)
        (
            0xf9f11,
            [0x48, 0x83, 0xc2, 0x0f, 0x48, 0xc1, 0xea, 0x04],
            [0x48, 0x81, 0xc2, 0xff, 0, 0, 0, 0x48, 0xc1, 0xea, 0x08],
        ),
        // FUN_144fb0330: the units given back (r8)
        (
            0x4fb033b,
            [0x49, 0x83, 0xc0, 0x0f, 0x49, 0xc1, 0xe8, 0x04],
            [0x49, 0x81, 0xc0, 0xff, 0, 0, 0, 0x49, 0xc1, 0xe8, 0x08],
        ),
    ];
}

/// Writes `bytes` over the title's code at `at`.
///
/// # Safety
/// `at` lies in the title's mapped image and no title code runs yet.
unsafe fn put(at: usize, bytes: &[u8]) -> bool {
    let mut old = 0;
    // SAFETY: by the caller.
    unsafe {
        if VirtualProtect(at as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        let mut ignored = 0;
        VirtualProtect(at as *const _, bytes.len(), old, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
    }
    true
}

/// [`heap`]: whether all five places were changed (all or none).
fn install_heap(base: usize) -> bool {
    // SAFETY (all reads): inside the exact build's mapped image, before its code runs.
    let shifts_there = heap::SHIFTS.iter().all(|(rva, from, _)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 4) } == from);
    let rounds_there = heap::ROUNDS.iter().all(|(rva, from, _)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 8) } == from);
    if !shifts_there || !rounds_there {
        tracing::warn!("constant buffer alignment: the material constant heap's code differs, left as it is");
        return false;
    }
    let Some(stubs) = crate::console_insn::near(base + heap::ROUNDS[0].0) else {
        return false;
    };
    // Our code first (nothing jumps there yet), then the title's.
    let mut plans = Vec::new();
    for (k, (rva, _, body)) in heap::ROUNDS.iter().enumerate() {
        let at = base + rva;
        let stub = stubs + k * 32;
        let (Some(back), Some(go)) = (crate::console_insn::jump(stub + body.len(), at + 8), crate::console_insn::jump(at, stub)) else {
            return false;
        };
        let mut code = body.to_vec();
        code.extend(back);
        // SAFETY: the fresh memory `near` made for code, which nothing runs yet.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len()) };
        let mut patch = go.to_vec();
        patch.extend([0x90, 0x90, 0x90]);
        plans.push((at, patch));
    }
    // SAFETY: the verified places, before any title code runs.
    unsafe {
        FlushInstructionCache(GetCurrentProcess(), stubs as *const _, 64);
        for (rva, _, to) in heap::SHIFTS {
            put(base + rva, &to);
        }
        for (at, patch) in plans {
            put(at, &patch);
        }
    }
    true
}

/// Runs before the title's code, on the private image mapping.
pub(super) fn install(base: usize, hash: &blake3::Hash) {
    if !on() || hash.to_hex().as_str() != BUILD {
        return;
    }
    if level() >= 2 {
        let done = install_heap(base);
        tracing::info!(done, "the title's material constant heap in units of 256 bytes (VICTORY_CBV_ALIGN=2)");
        // The per-view constant block: FUN_142bd26f0 copies a view's first
        // 0x50 bytes into arena 1 every frame (FUN_144e333d0(0x50, 1, 1, 1),
        // the third the alignment the arena's class one is multiplied up to)
        // and FUN_144e3dcc0 binds it as a constant buffer to the graphics and
        // the compute contexts of every pass of the view (575 views a frame,
        // in most draws' tables). `mov r8d, 1` -> `mov r8d, 100h`.
        const VIEW_BLOCK: usize = 0x2bd271a;
        let at = base + VIEW_BLOCK;
        // SAFETY: inside the exact build's mapped image, before its code runs.
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, 6) } == [0x41, 0xb8, 0x01, 0, 0, 0];
        // SAFETY: the verified instruction, before any title code runs.
        let done = there && unsafe { put(at, &[0x41, 0xb8, 0x00, 0x01, 0, 0]) };
        tracing::info!(done, "the title's per-view constant blocks at 256 bytes (VICTORY_CBV_ALIGN=2)");
    }
    let mut done = 0;
    for rva in SITES {
        let at = base + rva;
        // SAFETY: inside the exact build's mapped image, before its code runs.
        if unsafe { std::slice::from_raw_parts(at as *const u8, EXPECT.len()) } != EXPECT {
            tracing::warn!(rva = format_args!("{rva:#x}"), "constant buffer alignment: bytes differ, left as they are");
            continue;
        }
        let mut old = 0;
        // SAFETY: the verified instruction's 32-bit immediate, before any title code runs.
        unsafe {
            if VirtualProtect(at as *const _, EXPECT.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                continue;
            }
            ((at + 2) as *mut u32).write_unaligned(0x100);
            let mut ignored = 0;
            VirtualProtect(at as *const _, EXPECT.len(), old, &mut ignored);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, EXPECT.len());
        }
        done += 1;
    }
    tracing::info!(sites = done, "the title's pool constant buffers at 256 bytes (VICTORY_CBV_ALIGN)");
}
