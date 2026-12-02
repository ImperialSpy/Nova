//! A budget for the RAM the process holds (`VICTORY_RAM_MB`, off by default).
//!
//! From XCL (xcl-dev/xcl db9a8f09, `XCL_RAM_MB`, Foniass, from raylitebull's amd-dev
//! a68f609f; GPL-3.0-or-later as this crate).
//!
//! The title's pages are RAM here, and what the card reads of them is copied to the card's
//! memory: most of those pages are not touched again once they went up, and Windows only takes
//! them out of the process when RAM is short for the whole system. Our runs held 22-23 GB of
//! RAM of a 32 GB PC with 2 GB left free (Series X, 2026-12-01).
//!
//! With a budget the working set has a hard maximum: Windows takes the pages used least out of
//! it as it grows past that. They stay in RAM (standby and modified lists) while nothing else
//! needs it, and a page touched again comes back with a soft fault. The process's commit is
//! as before.
//!
//! `VICTORY_RAM_MB=<MB>`: that maximum. `VICTORY_RAM_MB=auto`: the maximum follows the RAM the
//! system has available, a second at a time, so that `VICTORY_RAM_FREE_MB` (6144 unless given)
//! stay available. Unset: no budget.

use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const QUOTA_LIMITS_HARDWS_MIN_DISABLE: u32 = 0x2;
const QUOTA_LIMITS_HARDWS_MAX_ENABLE: u32 = 0x4;
const QUOTA_LIMITS_HARDWS_MAX_DISABLE: u32 = 0x8;

const MB: u64 = 1 << 20;
/// No budget under this: the title's own threads' pages alone are more.
const LEAST: u64 = 4096 * MB;
/// The most an automatic budget moves in one step (a second): pages taken out are available
/// only once written to the page file, and the next step would take them out again.
const STEP: u64 = 512 * MB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Fixed(u64),
    /// Keep this many bytes available.
    Auto(u64),
}

fn setting_of(ram: Option<&str>, free: Option<&str>) -> Option<Setting> {
    let ram = ram?.trim();
    if ram.eq_ignore_ascii_case("auto") {
        let free = free.and_then(|v| v.trim().parse::<u64>().ok()).and_then(|mb| mb.checked_mul(MB)).unwrap_or(6144 * MB);
        return Some(Setting::Auto(free));
    }
    ram.parse::<u64>().ok().filter(|&mb| mb > 0).and_then(|mb| mb.checked_mul(MB)).map(|bytes| Setting::Fixed(bytes.max(LEAST)))
}

/// The next maximum of an automatic budget: the working set `ws` may grow by what is available
/// beyond `keep`, and has to shrink by what is missing; `before` (None: no maximum yet) moves by
/// [`STEP`] at most. None: no maximum is needed (more than a step to spare).
fn next_max(before: Option<u64>, ws: u64, available: u64, keep: u64) -> Option<u64> {
    if available.saturating_sub(keep) > STEP {
        return None;
    }
    let want = ws.saturating_add(available).saturating_sub(keep).max(LEAST);
    match before {
        None => Some(want.max(ws.saturating_sub(STEP))),
        Some(b) => Some(want.clamp(b.saturating_sub(STEP), b.saturating_add(STEP)).max(LEAST)),
    }
}

fn working_set() -> u64 {
    // SAFETY: plain data filled by the call, of the size given.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        c.WorkingSetSize as u64
    }
}

fn available() -> u64 {
    // SAFETY: plain data filled by the call, its length set.
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        m.ullAvailPhys
    }
}

/// The working set's hard maximum is `max` (None: none). False if Windows refuses.
fn set_max(max: Option<u64>) -> bool {
    let (bytes, flags) = match max {
        Some(m) => (m as usize, QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_ENABLE),
        None => (usize::MAX >> 1, QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE),
    };
    // SAFETY: this process's own limits. (The minimum is not a hard one.)
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), 64 << 20, bytes.max(128 << 20), flags) != 0 }
}

/// Starts the budget `VICTORY_RAM_MB` asks for (nothing without it), once.
pub(crate) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(setting) = setting_of(std::env::var("VICTORY_RAM_MB").ok().as_deref(), std::env::var("VICTORY_RAM_FREE_MB").ok().as_deref()) else {
            return;
        };
        match setting {
            Setting::Fixed(max) => {
                let ok = set_max(Some(max));
                tracing::info!(max_mb = max / MB, refused = !ok, "RAM budget: the process's working set is kept under a maximum (VICTORY_RAM_MB)");
            }
            Setting::Auto(keep) => {
                tracing::info!(keep_mb = keep / MB, "RAM budget: the process's working set is kept so that this much RAM stays available (VICTORY_RAM_MB=auto)");
                let _ = std::thread::Builder::new().name("victory-ram-budget".into()).spawn(move || {
                    let mut max: Option<u64> = None;
                    let mut ticks = 0u32;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        let (ws, avail) = (working_set(), available());
                        let next = next_max(max, ws, avail, keep);
                        if next != max {
                            if !set_max(next) {
                                tracing::warn!(max_mb = next.map(|m| m / MB), "RAM budget: Windows refused a working set maximum (VICTORY_RAM_MB)");
                                return;
                            }
                            if max.is_none() || next.is_none() {
                                tracing::info!(available_mb = avail / MB, working_set_mb = ws / MB, max_mb = next.map(|m| m / MB), "RAM budget: a maximum from here on (none: no maximum) (VICTORY_RAM_MB)");
                            }
                            max = next;
                        }
                        ticks += 1;
                        if ticks % 20 == 0
                            && let Some(m) = max
                        {
                            tracing::info!(working_set_mb = ws / MB, max_mb = m / MB, available_mb = avail / MB, "RAM budget (VICTORY_RAM_MB)");
                        }
                    }
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_a_number_of_megabytes_or_auto() {
        assert_eq!(setting_of(None, None), None);
        assert_eq!(setting_of(Some("0"), None), None);
        assert_eq!(setting_of(Some("lots"), None), None);
        assert_eq!(setting_of(Some(" 10000 "), None), Some(Setting::Fixed(10000 * MB)));
        assert_eq!(setting_of(Some("100"), None), Some(Setting::Fixed(LEAST)));
        assert_eq!(setting_of(Some("auto"), None), Some(Setting::Auto(6144 * MB)));
        assert_eq!(setting_of(Some("AUTO"), Some("8000")), Some(Setting::Auto(8000 * MB)));
    }

    #[test]
    fn an_automatic_maximum_follows_the_ram_available() {
        let keep = 6144 * MB;
        assert_eq!(next_max(None, 5000 * MB, 12000 * MB, keep), None);
        assert_eq!(next_max(None, 9000 * MB, 6500 * MB, keep), Some(9356 * MB));
        assert_eq!(next_max(Some(12000 * MB), 12000 * MB, 5944 * MB, keep), Some(11800 * MB));
        assert_eq!(next_max(Some(12000 * MB), 12000 * MB, 4000 * MB, keep), Some(12000 * MB - STEP));
        assert_eq!(next_max(Some(10000 * MB), 10000 * MB, 6400 * MB, keep), Some(10256 * MB));
    }
}
