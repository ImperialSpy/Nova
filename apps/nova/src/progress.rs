//! How far `nova preload` is: the step it is at and how far into that step. Its three steps
//! (`translate::precompile`, `warm::run`, `warm::into_library`) write it as they go; the preload's
//! window (`preload_screen`) reads it. Writing it costs an atomic store, so the steps do it with
//! or without a window, and in `nova shaders` / `nova warm` too, where nothing reads it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::time::Instant;

/// The preload's steps, as `step` takes them.
pub const SHADERS: u8 = 1;
pub const PIPELINES: u8 = 2;
pub const LIBRARY: u8 = 3;
/// After the last step: done, or ended by an error.
pub const DONE: u8 = 4;
pub const FAILED: u8 = 5;

/// Each step's share of the whole, for the one percentage shown, from a first preload on a
/// 28-thread CPU and an RTX 4070 Ti SUPER: translating 25,789 shaders took 42 s, building
/// 3,905 pipelines about 6 min, and storing 9,694 in the library 7.5 min.
const WEIGHTS: [f64; 3] = [0.10, 0.42, 0.48];

/// A total not known yet (the pipelines are still being counted).
const UNKNOWN: usize = usize::MAX;

static STEP: AtomicU8 = AtomicU8::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(UNKNOWN);
static PROBLEMS: AtomicUsize = AtomicUsize::new(0);
/// The step's part done in millionths, for a step that tells it apart from its count (the
/// shaders: by the bytes of the files read, as their number is not known before).
static PART: AtomicU32 = AtomicU32::new(u32::MAX);
static STEP_BEGAN: Mutex<Option<Instant>> = Mutex::new(None);

/// What the window draws from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapshot {
    /// 0 before the first step, then [`SHADERS`] .. [`FAILED`].
    pub step: u8,
    /// Shaders translated, or pipelines made or stored.
    pub count: usize,
    /// The step's total, when it is known.
    pub total: Option<usize>,
    /// Pipelines that ended their process or have no host pipeline.
    pub problems: usize,
    /// How far the step is, 0 to 1, when it can be told.
    pub part: Option<f64>,
    /// Seconds since the step began.
    pub step_secs: f64,
}

impl Snapshot {
    /// The whole preload, 0 to 1 ([`WEIGHTS`]); a step whose part cannot be told counts as
    /// just begun.
    pub fn overall(&self) -> f64 {
        match self.step {
            0 => 0.0,
            DONE | FAILED => 1.0,
            s => {
                let i = usize::from(s - 1).min(WEIGHTS.len() - 1);
                let before: f64 = WEIGHTS[..i].iter().sum();
                (before + WEIGHTS[i] * self.part.unwrap_or(0.0)).clamp(0.0, 1.0)
            }
        }
    }
}

/// A step begins, with its total when it is known (`None`: still counting).
pub fn step(step: u8, total: Option<usize>) {
    COUNT.store(0, Ordering::Relaxed);
    PROBLEMS.store(0, Ordering::Relaxed);
    PART.store(u32::MAX, Ordering::Relaxed);
    TOTAL.store(total.unwrap_or(UNKNOWN), Ordering::Relaxed);
    *STEP_BEGAN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    STEP.store(step, Ordering::Release);
}

/// The step's total, once counted.
pub fn total(total: usize) {
    TOTAL.store(total, Ordering::Relaxed);
}

/// How many the step has done.
pub fn count(n: usize) {
    COUNT.fetch_max(n, Ordering::Relaxed);
}

/// One more that the step could not do.
pub fn problem() {
    PROBLEMS.fetch_add(1, Ordering::Relaxed);
}

/// How far the step is, 0 to 1, when its count does not tell it.
pub fn part(fraction: f64) {
    let millionths = (fraction.clamp(0.0, 1.0) * 1e6) as u32;
    // Several threads write it: the furthest wins, so it never goes back.
    let _ = PART.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |was| {
        (was == u32::MAX || millionths > was).then_some(millionths)
    });
}

/// The preload is over.
pub fn finish(ok: bool) {
    STEP.store(if ok { DONE } else { FAILED }, Ordering::Release);
}

pub fn snapshot() -> Snapshot {
    let step = STEP.load(Ordering::Acquire);
    let count = COUNT.load(Ordering::Relaxed);
    let total = Some(TOTAL.load(Ordering::Relaxed)).filter(|&t| t != UNKNOWN);
    let part = match PART.load(Ordering::Relaxed) {
        u32::MAX => match total {
            // Nothing to do in this step is all of it.
            Some(0) => Some(1.0),
            Some(t) => Some((count as f64 / t as f64).min(1.0)),
            None => None,
        },
        m => Some(f64::from(m) / 1e6),
    };
    let step_secs = STEP_BEGAN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map_or(0.0, |t| t.elapsed().as_secs_f64());
    Snapshot { step, count, total, problems: PROBLEMS.load(Ordering::Relaxed), part, step_secs }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(step: u8, part: Option<f64>) -> Snapshot {
        Snapshot { step, count: 0, total: None, problems: 0, part, step_secs: 0.0 }
    }

    #[test]
    fn the_whole_goes_through_the_steps_by_their_weights() {
        assert_eq!(at(0, None).overall(), 0.0);
        assert_eq!(at(SHADERS, Some(0.0)).overall(), 0.0);
        assert!((at(SHADERS, Some(1.0)).overall() - 0.10).abs() < 1e-9);
        assert!((at(PIPELINES, Some(0.5)).overall() - 0.31).abs() < 1e-9);
        assert!((at(LIBRARY, Some(1.0)).overall() - 1.0).abs() < 1e-9);
        assert_eq!(at(DONE, None).overall(), 1.0);
        // Still counting: the step has just begun.
        assert!((at(PIPELINES, None).overall() - 0.10).abs() < 1e-9);
    }
}
