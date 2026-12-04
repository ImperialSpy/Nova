//! The console's frame pacing (device methods SetFrameIntervalX, ScheduleFrameEventX, WaitFrameEventX,
//! GetFrameStatisticsX): frames begin on a clock of the interval the title sets (it asks 33,333 us: 30 a second),
//! and the frame-origin event's wait hands out the frame's token.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out.
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);

struct Clock {
    start: Instant,
    interval: Duration,
    first: u64,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Frames begun (the frame-origin waits that handed out a token).
pub fn frames() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

fn last(kind: u32) -> &'static AtomicU64 {
    &LAST[(kind as usize).min(LAST.len() - 1)]
}

/// Device method SetFrameIntervalX(output, length in us, period, flags).
pub extern "system" fn set_interval(_: This, _output: This, length: u32, _period: u32, _flags: u32) -> HRESULT {
    let interval = if length == 0 { SIXTIETH } else { Duration::from_micros(u64::from(length)) };
    let first = LAST.iter().map(|t| t.load(Ordering::Relaxed)).max().unwrap_or(0);
    *CLOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Clock { start: Instant::now(), interval, first });
    S_OK
}

/// Device method ScheduleFrameEventX: the clock alone decides.
pub extern "system" fn schedule(_: This, _kind: u32, _offset: u32, _list: *const u8, _flags: u32) -> HRESULT {
    S_OK
}

fn next_tick(kind: u32) -> (u64, Duration) {
    let mut clock = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    let c = clock.get_or_insert_with(|| Clock { start: Instant::now(), interval: SIXTIETH, first: 0 });
    let elapsed = c.start.elapsed().as_nanos();
    let interval = c.interval.as_nanos().max(1);
    let tick = (c.first + (elapsed / interval + 1) as u64).max(last(kind).load(Ordering::Relaxed) + 1);
    let at = u128::from(tick - c.first) * interval;
    (tick, Duration::from_nanos(at.saturating_sub(elapsed) as u64))
}

/// Device method WaitFrameEventX(kind, timeout ms, list, flags, token out).
pub extern "system" fn wait(_: This, kind: u32, timeout_ms: u32, _list: *const u8, flags: u32, token: *mut u64) -> HRESULT {
    let (tick, wait) = next_tick(kind);
    let limit = Duration::from_millis(u64::from(timeout_ms));
    let hr = if wait > limit {
        std::thread::sleep(limit);
        S_FALSE
    } else {
        std::thread::sleep(wait);
        last(kind).fetch_max(tick, Ordering::Relaxed);
        S_OK
    };
    if kind == ORIGIN && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        if !token.is_null() {
            // SAFETY: room for the token.
            unsafe { token.write(frame) };
        }
    }
    hr
}

/// Device method GetFrameStatisticsX(token, kinds, count in/out, out): none.
pub extern "system" fn statistics(_: This, _token: u64, _kinds: u32, count: *mut u32, _out: *mut u8) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_begin_on_the_titles_interval() {
        assert_eq!(set_interval(std::ptr::null(), std::ptr::null(), 10_000, 1, 0), S_OK);
        let t = Instant::now();
        let mut token = 0;
        for _ in 0..3 {
            assert_eq!(wait(std::ptr::null(), ORIGIN, 1000, std::ptr::null(), 0, &mut token), S_OK);
        }
        let ms = t.elapsed().as_millis();
        assert!((18..=45).contains(&ms), "{ms} ms for 3 frames of 10 ms");
        assert!(token >= 3);
    }
}
