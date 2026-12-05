//! The preload window's picture (`preload_screen`): a wireframe brain of a few hundred neurons that
//! light up from its centre outwards as the preload goes, with signals running out along the lit
//! connections, swaying slowly, inside a ring that shows the same progress. Drawn in software into
//! a buffer of light (no device, nothing the preload's own GPU work could wait on), with a blurred
//! copy of that light added back as glow.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// A neuron: where it is, whether it is on a fold, and when it lights up.
#[derive(Clone, Copy, Debug)]
pub struct Neuron {
    pub at: [f32; 3],
    /// On one of the folds (sulci) of the surface, which are drawn as lines of their own.
    pub fold: bool,
    /// Its distance from the centre the light starts at, 0 (the centre) to 1 (the farthest).
    pub depth: f32,
    /// Its place in the order of lighting up, 0 to 1: lit once the progress has passed it.
    pub turn: f32,
}

pub struct Brain {
    pub neurons: Vec<Neuron>,
    /// Pairs of neurons, the first lighting up before the second (signals run from it).
    pub links: Vec<(u16, u16)>,
}

/// The parts, for which neurons may link.
const LEFT: u8 = 0;
const RIGHT: u8 = 1;
const CEREBELLUM: u8 = 2;
const STEM: u8 = 3;

/// What a point is while the brain is built: on the surface, on a fold, or inside.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Surface,
    Fold,
    Inner,
}

/// Where the light starts: about the thalamus, in the middle of the brain.
const CENTRE: [f32; 3] = [0.0, -0.04, -0.06];

/// A small deterministic generator (xorshift): the same brain every time.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = ((self.next() * (i + 1) as f32) as usize).min(i);
            v.swap(i, j);
        }
    }
}

/// Points spread evenly over a sphere (a Fibonacci lattice): `n` directions.
fn sphere(n: usize) -> impl Iterator<Item = [f32; 3]> {
    let golden = PI * (3.0 - 5f32.sqrt());
    (0..n).map(move |i| {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
        let r = (1.0 - y * y).sqrt();
        let a = golden * i as f32;
        [r * a.cos(), y, r * a.sin()]
    })
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// About the distance from `p` to an ellipsoid (negative inside), `shear` tipping it forward
/// (its front lower).
fn ellipsoid(p: [f32; 3], c: [f32; 3], r: [f32; 3], shear: f32) -> f32 {
    let d = [(p[0] - c[0]) / r[0], (p[1] - c[1] + shear * (p[2] - c[2])) / r[1], (p[2] - c[2]) / r[2]];
    ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() - 1.0) * r[0].min(r[1]).min(r[2])
}

/// Two shapes melted together over about `k`: a small `k` leaves a crease where they meet.
fn melt(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b * (1.0 - h) + a * h - k * h * (1.0 - h)
}

/// One half of the cerebrum (`side` -1 left, 1 right), negative inside: the frontal lobe in
/// front, the parietal dome on top, the occipital lobe at the back, and the temporal lobe
/// hanging below the middle with the lateral (Sylvian) fissure creased above it; the halves
/// apart by the fissure between them.
fn cerebrum(p: [f32; 3], side: f32) -> f32 {
    let q = [p[0] * side, p[1], p[2]];
    let body = ellipsoid(q, [0.33, 0.12, -0.04], [0.34, 0.42, 0.80], 0.0);
    let frontal = ellipsoid(q, [0.31, 0.05, 0.40], [0.31, 0.37, 0.44], 0.0);
    let parietal = ellipsoid(q, [0.30, 0.24, -0.15], [0.30, 0.36, 0.55], 0.0);
    let occipital = ellipsoid(q, [0.28, -0.02, -0.58], [0.27, 0.30, 0.32], 0.0);
    let temporal = ellipsoid(q, [0.40, -0.26, 0.06], [0.24, 0.19, 0.44], 0.22);
    let f = melt(melt(melt(body, frontal, 0.12), parietal, 0.12), occipital, 0.10);
    melt(f, temporal, 0.025).max(0.03 - q[0])
}

/// The cerebellum under the back of the cerebrum: two lobes with a crease between them.
fn cerebellum(p: [f32; 3]) -> f32 {
    ellipsoid([p[0].abs(), p[1], p[2]], [0.17, -0.45, -0.50], [0.25, 0.17, 0.25], 0.0)
}

fn inside_another(p: [f32; 3], part: u8) -> bool {
    (part != LEFT && cerebrum(p, -1.0) < 0.0)
        || (part != RIGHT && cerebrum(p, 1.0) < 0.0)
        || (part != CEREBELLUM && cerebellum(p) < -0.005)
}

/// Where rays from `from` (inside the shape) first leave it, over `n` directions.
fn surface(field: impl Fn([f32; 3]) -> f32, from: [f32; 3], n: usize) -> Vec<[f32; 3]> {
    let at = |d: [f32; 3], t: f32| [from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t];
    sphere(n)
        .filter_map(|d| {
            let mut t = 0.0;
            while t < 1.6 {
                if field(at(d, t + 0.01)) >= 0.0 {
                    let (mut a, mut b) = (t, t + 0.01);
                    for _ in 0..10 {
                        let m = 0.5 * (a + b);
                        if field(at(d, m)) < 0.0 { a = m } else { b = m }
                    }
                    return Some(at(d, b));
                }
                t += 0.01;
            }
            None
        })
        .collect()
}

/// The folds of the cerebrum's surface: where this winding field is about 0.
fn gyri(p: [f32; 3]) -> f32 {
    (10.0 * p[0] + 2.0 * (7.0 * p[2]).sin()).sin()
        + (9.0 * p[1] + 2.2 * (6.0 * p[0] + 1.0).sin()).sin()
        + (8.5 * p[2] + 2.0 * (7.5 * p[1]).sin()).sin()
}

/// The brain, seen with x to its side, y up and z forward.
pub fn build() -> Brain {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut at: Vec<([f32; 3], u8, Kind)> = Vec::new();
    // Takes the candidates spread out: none nearer than `gap` to one of the same part taken
    // before (`fold_gap` to one on a fold).
    let spread = |at: &mut Vec<([f32; 3], u8, Kind)>, rng: &mut Rng, mut c: Vec<[f32; 3]>, part: u8, kind: Kind, gap: f32, fold_gap: f32| {
        rng.shuffle(&mut c);
        for p in c {
            let free = at.iter().all(|&(q, qp, qk)| {
                qp != part || dist(p, q) >= if qk == Kind::Fold { fold_gap } else { gap }
            });
            if free {
                at.push((p, part, kind));
            }
        }
    };

    for (part, side) in [(LEFT, -1.0f32), (RIGHT, 1.0)] {
        let from = [side * 0.32, 0.05, 0.0];
        let all: Vec<[f32; 3]> = surface(|p| cerebrum(p, side), from, 7000)
            .into_iter()
            .filter(|&p| !inside_another(p, part))
            .collect();
        // The folds first, a little sunk, as lines of close neurons (none on the inner wall).
        let folds: Vec<[f32; 3]> = all
            .iter()
            .filter(|&&p| p[0] * side > 0.06 && gyri(p).abs() < 0.22)
            .map(|&p| {
                let d = dist(p, from);
                std::array::from_fn(|i| p[i] + (from[i] - p[i]) / d * 0.03)
            })
            .collect();
        spread(&mut at, &mut rng, folds, part, Kind::Fold, 0.055, 0.055);
        // Then the rest of the surface, few on the inner wall that faces the other half.
        let rest: Vec<[f32; 3]> = all.into_iter().filter(|p| p[0] * side > 0.06 || rng.next() < 0.3).collect();
        spread(&mut at, &mut rng, rest, part, Kind::Surface, 0.115, 0.08);
        // A few inside each half: the first to light up after the centre.
        for _ in 0..20 {
            let d = [rng.next() * 2.0 - 1.0, rng.next() * 2.0 - 1.0, rng.next() * 2.0 - 1.0];
            let s = 0.55 * rng.next().sqrt();
            at.push(([side * 0.30 + d[0] * 0.30 * s, 0.05 + d[1] * 0.40 * s, d[2] * 0.75 * s], part, Kind::Inner));
        }
    }

    // The cerebellum, with its fine ridges (folia) across.
    let mut all = Vec::new();
    for side in [-1.0f32, 1.0] {
        all.extend(
            surface(cerebellum, [side * 0.17, -0.45, -0.50], 1800)
                .into_iter()
                .filter(|&p| p[0] * side >= 0.0 && !inside_another(p, CEREBELLUM)),
        );
    }
    let folia: Vec<[f32; 3]> = all.iter().copied().filter(|p| (55.0 * p[1] + 4.0 * p[2]).sin().abs() < 0.3).collect();
    spread(&mut at, &mut rng, folia, CEREBELLUM, Kind::Fold, 0.05, 0.05);
    spread(&mut at, &mut rng, all, CEREBELLUM, Kind::Surface, 0.11, 0.075);

    // The brainstem: rings down and back from under the middle, narrowing, with the pons
    // bulging at its front.
    for ring in 0..8 {
        let t = ring as f32 / 7.0;
        let c = [0.0, -0.18 - 0.72 * t, -0.16 - 0.16 * t];
        let r = 0.105 - 0.03 * t;
        let pons = 0.05 * (-((t - 0.3) / 0.15).powi(2)).exp();
        for j in 0..6 {
            let a = TAU * (j as f32 + 0.5 * (ring % 2) as f32) / 6.0;
            let front = if a.sin() > 0.0 { pons } else { 0.0 };
            let p = [c[0] + r * a.cos(), c[1], c[2] + (r + front) * a.sin()];
            if !inside_another(p, STEM) {
                at.push((p, STEM, Kind::Surface));
            }
        }
    }

    // When each lights up: by its distance from the centre, a little shuffled so the front is
    // ragged rather than a sphere.
    let far = at.iter().map(|&(p, ..)| dist(p, CENTRE)).fold(0.0f32, f32::max);
    let mut order: Vec<(f32, usize)> =
        at.iter().enumerate().map(|(i, &(p, ..))| (dist(p, CENTRE) / far + 0.07 * rng.next(), i)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Centred on its middle, for turning about it.
    let (lo, hi) = at.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), &(p, ..)| {
        (std::array::from_fn(|i| lo[i].min(p[i])), std::array::from_fn(|i| hi[i].max(p[i])))
    });
    let mid: [f32; 3] = std::array::from_fn(|i| 0.5 * (lo[i] + hi[i]));
    let mut neurons: Vec<Neuron> = at
        .iter()
        .map(|&(p, _, kind)| Neuron {
            at: std::array::from_fn(|i| p[i] - mid[i]),
            fold: kind == Kind::Fold,
            depth: dist(p, CENTRE) / far,
            turn: 0.0,
        })
        .collect();
    for (place, &(_, i)) in order.iter().enumerate() {
        neurons[i].turn = place as f32 / (order.len() - 1) as f32;
    }

    // Each neuron to its nearest ones in the same part (the stem to any, so it is not an island;
    // those inside also across the halves, as the corpus callosum), and each on a fold to its
    // nearest two on folds, which draws the folds as lines. Each link once, from the one that
    // lights up first.
    let mut links = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut link = |a: usize, b: usize| {
        let (a, b) = if neurons[a].turn <= neurons[b].turn { (a, b) } else { (b, a) };
        if seen.insert((a, b)) {
            links.push((a as u16, b as u16));
        }
    };
    for i in 0..at.len() {
        let near = |fold: bool| {
            let mut near: Vec<(f32, usize)> = (0..at.len())
                .filter(|&j| j != i)
                .filter(|&j| {
                    let ((_, a, ka), (_, b, kb)) = (at[i], at[j]);
                    if fold {
                        a == b && ka == Kind::Fold && kb == Kind::Fold
                    } else {
                        a == b || (a == STEM) != (b == STEM) || (ka == Kind::Inner && kb == Kind::Inner && a <= RIGHT && b <= RIGHT)
                    }
                })
                .map(|j| (dist(at[i].0, at[j].0), j))
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            near
        };
        if at[i].2 == Kind::Fold {
            for &(d, j) in near(true).iter().take(2) {
                if d <= 0.085 {
                    link(i, j);
                }
            }
        }
        for &(d, j) in near(false).iter().take(3) {
            let reach = if at[i].2 == Kind::Inner || at[j].2 == Kind::Inner { 0.45 } else { 0.26 };
            if d <= reach {
                link(i, j);
            }
        }
    }
    Brain { neurons, links }
}

/// A buffer of light, in linear units (1 is bright), with a quarter-size copy for the glow.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub light: Vec<[f32; 3]>,
    glow: Vec<[f32; 3]>,
    spare: Vec<[f32; 3]>,
}

const GLOW_STEP: usize = 4;

impl Canvas {
    /// `w` and `h` are rounded up to the glow's step.
    pub fn new(w: usize, h: usize) -> Self {
        let (w, h) = (w.next_multiple_of(GLOW_STEP).max(GLOW_STEP), h.next_multiple_of(GLOW_STEP).max(GLOW_STEP));
        let small = (w / GLOW_STEP) * (h / GLOW_STEP);
        Canvas { w, h, light: vec![[0.0; 3]; w * h], glow: vec![[0.0; 3]; small], spare: vec![[0.0; 3]; small] }
    }

    pub fn clear(&mut self) {
        self.light.fill([0.0; 3]);
    }

    /// Light added at a point between pixels, shared by the four around it.
    fn splat(&mut self, x: f32, y: f32, c: [f32; 3]) {
        if !(x >= 0.0 && y >= 0.0) {
            return;
        }
        let (x0, y0) = (x as usize, y as usize);
        if x0 + 1 >= self.w || y0 + 1 >= self.h {
            return;
        }
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        for (dx, dy, k) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            let p = &mut self.light[(y0 + dy) * self.w + x0 + dx];
            for ch in 0..3 {
                p[ch] += c[ch] * k;
            }
        }
    }

    /// A line of light, about a pixel wide, its colour going from `ca` to `cb`.
    pub fn line(&mut self, a: [f32; 2], b: [f32; 2], ca: [f32; 3], cb: [f32; 3]) {
        let n = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().max(1.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let c = [ca[0] + (cb[0] - ca[0]) * t, ca[1] + (cb[1] - ca[1]) * t, ca[2] + (cb[2] - ca[2]) * t];
            self.splat(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, c);
        }
    }

    /// A soft round dot of light of about `r` pixels.
    pub fn dot(&mut self, at: [f32; 2], r: f32, c: [f32; 3]) {
        let reach = (r * 2.2).ceil() as i32;
        let (cx, cy) = (at[0].round() as i32, at[1].round() as i32);
        let k = -1.0 / (2.0 * (r * 0.6).max(0.35).powi(2));
        for y in (cy - reach).max(0)..=(cy + reach).min(self.h as i32 - 1) {
            for x in (cx - reach).max(0)..=(cx + reach).min(self.w as i32 - 1) {
                let d2 = (x as f32 - at[0]).powi(2) + (y as f32 - at[1]).powi(2);
                let w = (d2 * k).exp();
                if w > 0.004 {
                    let p = &mut self.light[y as usize * self.w + x as usize];
                    for ch in 0..3 {
                        p[ch] += c[ch] * w;
                    }
                }
            }
        }
    }

    /// The glow: the light at a quarter of the size, blurred twice each way.
    pub fn bloom(&mut self) {
        let (sw, sh) = (self.w / GLOW_STEP, self.h / GLOW_STEP);
        let scale = 1.0 / (GLOW_STEP * GLOW_STEP) as f32;
        for sy in 0..sh {
            for sx in 0..sw {
                let mut sum = [0.0f32; 3];
                for y in sy * GLOW_STEP..(sy + 1) * GLOW_STEP {
                    for p in &self.light[y * self.w + sx * GLOW_STEP..y * self.w + (sx + 1) * GLOW_STEP] {
                        for ch in 0..3 {
                            sum[ch] += p[ch];
                        }
                    }
                }
                self.glow[sy * sw + sx] = [sum[0] * scale, sum[1] * scale, sum[2] * scale];
            }
        }
        for _ in 0..2 {
            blur(&self.glow, &mut self.spare, sw, sh, 1, sw, 3);
            blur(&self.spare, &mut self.glow, sh, sw, sw, 1, 3);
        }
    }

    /// The glow at a pixel of the full size (bilinear).
    pub fn glow_at(&self, x: usize, y: usize) -> [f32; 3] {
        let (sw, sh) = (self.w / GLOW_STEP, self.h / GLOW_STEP);
        let fx = ((x as f32 + 0.5) / GLOW_STEP as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
        let fy = ((y as f32 + 0.5) / GLOW_STEP as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let (x0, y0) = (fx as usize, fy as usize);
        let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let g = |x: usize, y: usize| self.glow[y * sw + x];
        let (a, b, c, d) = (g(x0, y0), g(x1, y0), g(x0, y1), g(x1, y1));
        std::array::from_fn(|ch| {
            (a[ch] * (1.0 - tx) + b[ch] * tx) * (1.0 - ty) + (c[ch] * (1.0 - tx) + d[ch] * tx) * ty
        })
    }
}

/// A box blur of radius `r` along one direction: `lines` lines of `len` values, `step` apart
/// within a line and `stride` from one line to the next.
fn blur(from: &[[f32; 3]], to: &mut [[f32; 3]], lines: usize, len: usize, stride: usize, step: usize, r: usize) {
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        let base = line * stride;
        let at = |i: isize| from[base + i.clamp(0, len as isize - 1) as usize * step];
        let mut sum = [0.0f32; 3];
        for i in -(r as isize)..=r as isize {
            let p = at(i);
            for ch in 0..3 {
                sum[ch] += p[ch];
            }
        }
        for i in 0..len {
            to[base + i * step] = [sum[0] * norm, sum[1] * norm, sum[2] * norm];
            let (add, drop) = (at(i as isize + r as isize + 1), at(i as isize - r as isize));
            for ch in 0..3 {
                sum[ch] += add[ch] - drop[ch];
            }
        }
    }
}

/// The colour of a lit neuron by its distance from the centre: cyan at the core, violet, then
/// pink at the surface.
pub fn hue(depth: f32) -> [f32; 3] {
    let stops: [(f32, [f32; 3]); 3] = [(0.0, [0.22, 0.92, 1.0]), (0.55, [0.55, 0.42, 1.0]), (1.0, [1.0, 0.32, 0.72])];
    let d = depth.clamp(0.0, 1.0);
    let i = if d < stops[1].0 { 0 } else { 1 };
    let (a, b) = (stops[i], stops[i + 1]);
    let t = (d - a.0) / (b.0 - a.0);
    std::array::from_fn(|ch| a.1[ch] + (b.1[ch] - a.1[ch]) * t)
}

fn scaled(c: [f32; 3], k: f32) -> [f32; 3] {
    [c[0] * k, c[1] * k, c[2] * k]
}

/// What the brain needs to know of the moment it is drawn at.
pub struct Moment {
    /// Seconds since the window opened.
    pub t: f32,
    /// How far the preload is, 0 to 1: the neurons lit and the ring's arc.
    pub fill: f32,
    /// 0 while the preload runs, rising to 1 once it is done: everything flares, then settles.
    pub done: f32,
}

/// Draws the brain and its ring into `canvas`, centred, and adds the glow.
pub fn draw(brain: &Brain, canvas: &mut Canvas, m: &Moment) {
    canvas.clear();
    let (w, h) = (canvas.w as f32, canvas.h as f32);
    let size = w.min(h);
    let centre = [w * 0.5, h * 0.5];

    // The ring: a faint track, the progress arc from the top going clockwise, and its head.
    let ring = size * 0.47;
    let segments = 180;
    let point = |a: f32, r: f32| [centre[0] + r * a.sin(), centre[1] - r * a.cos()];
    for i in 0..segments {
        let (a0, a1) = (TAU * i as f32 / segments as f32, TAU * (i + 1) as f32 / segments as f32);
        let lit = (i as f32 + 1.0) / segments as f32 <= m.fill;
        if lit {
            // The arc about three pixels wide, brightest in its middle.
            let c = hue(i as f32 / segments as f32);
            for (dr, k) in [(-1.0, 0.45), (0.0, 0.95), (1.0, 0.45)] {
                canvas.line(point(a0, ring + dr), point(a1, ring + dr), scaled(c, k), scaled(c, k));
            }
        } else {
            let c = [0.08, 0.09, 0.16];
            canvas.line(point(a0, ring), point(a1, ring), c, c);
        }
    }
    if m.fill > 0.0 && m.fill < 1.0 {
        let head = point(TAU * m.fill, ring);
        let pulse = 0.75 + 0.25 * (m.t * 5.0).sin();
        canvas.dot(head, 3.4, scaled(hue(m.fill), 2.0 * pulse));
    }
    // Fine ticks outside the ring every 5 %.
    for i in 0..20 {
        let a = TAU * i as f32 / 20.0;
        let c = if (i as f32) / 20.0 < m.fill { [0.10, 0.10, 0.16] } else { [0.035, 0.04, 0.07] };
        canvas.line(point(a, ring + size * 0.012), point(a, ring + size * 0.026), c, c);
    }

    // The brain seen from its side, front to the left and a little from above, swaying slowly
    // either way towards three-quarter views (never front or back on, where it reads as a blob).
    let yaw = -FRAC_PI_2 + 0.62 * (m.t * 0.23).sin();
    let tilt = 0.16 + 0.04 * (m.t * 0.33).sin();
    let (sy, cy, sx, cx) = (yaw.sin(), yaw.cos(), tilt.sin(), tilt.cos());
    let scale = size * 0.34;
    let camera = 3.6;
    // Each neuron on the screen, with how near it is (0 far, 1 near).
    let shown: Vec<([f32; 2], f32)> = brain
        .neurons
        .iter()
        .map(|n| {
            let [x, y, z] = n.at;
            let (x1, z1) = (x * cy + z * sy, -x * sy + z * cy);
            let (y2, z2) = (y * cx - z1 * sx, y * sx + z1 * cx);
            let k = camera / (camera - z2);
            ([centre[0] + x1 * scale * k, centre[1] - y2 * scale * k], ((z2 + 1.0) * 0.5).clamp(0.0, 1.0))
        })
        .collect();

    // How lit a neuron is: 0 unlit, rising to 1 just after the front passes it, with a flash at
    // the front itself. A done preload lights them all in a wave from the centre.
    let flare = |n: &Neuron| -> (f32, f32) {
        let behind = m.fill - n.turn;
        let lit = (behind / 0.025 + 1.0).clamp(0.0, 1.0);
        let front = (1.0 - behind.abs() / 0.03).max(0.0);
        let wave = if m.done > 0.0 { (1.0 - ((m.done * 1.4 - n.depth) / 0.18).abs()).max(0.0) } else { 0.0 };
        (lit.max(m.done.min(1.0)), front * 1.6 + wave * 1.8)
    };
    let states: Vec<(f32, f32)> = brain.neurons.iter().map(flare).collect();

    for &(a, b) in &brain.links {
        let (a, b) = (usize::from(a), usize::from(b));
        let (na, nb) = (&brain.neurons[a], &brain.neurons[b]);
        // The folds a little brighter than the mesh between them, so they read as lines.
        let fold = if na.fold && nb.fold { 1.3 } else { 1.0 };
        let near = (0.35 + 0.65 * (shown[a].1 + shown[b].1) * 0.5) * fold;
        let (la, lb) = (states[a].0, states[b].0);
        // Bright enough that the whole brain reads before any of it is lit.
        let unlit = [0.13, 0.19, 0.34];
        let ca = if la > 0.0 { scaled(hue(na.depth), 0.42 * la + 0.05) } else { unlit };
        let cb = if lb > 0.0 { scaled(hue(nb.depth), 0.42 * lb + 0.05) } else { unlit };
        let link_lit = la.min(lb);
        let (ca, cb) = (scaled(ca, near * (0.55 + 0.45 * link_lit)), scaled(cb, near * (0.55 + 0.45 * link_lit)));
        canvas.line(shown[a].0, shown[b].0, ca, cb);
        // Signals running outwards along lit links, each link at a pace and moment of its own.
        if link_lit > 0.5 {
            let seed = ((a * 7919 + b * 104_729) % 1000) as f32 / 1000.0;
            let period = 2.2 + seed * 2.6;
            let s = ((m.t + seed * period) / period).fract();
            if s < 0.34 {
                let t = s / 0.34;
                let p = [shown[a].0[0] + (shown[b].0[0] - shown[a].0[0]) * t, shown[a].0[1] + (shown[b].0[1] - shown[a].0[1]) * t];
                let c = hue(na.depth + (nb.depth - na.depth) * t);
                let fade = (t * (1.0 - t) * 4.0).min(1.0);
                canvas.dot(p, 1.4, scaled([c[0] * 0.6 + 0.4, c[1] * 0.6 + 0.4, c[2] * 0.6 + 0.4], 1.1 * fade * near));
            }
        }
    }

    for (i, n) in brain.neurons.iter().enumerate() {
        let (p, near) = shown[i];
        let (lit, flash) = states[i];
        let k = 0.35 + 0.65 * near;
        if lit <= 0.0 && flash <= 0.0 {
            canvas.dot(p, 0.9 + 0.6 * near, [0.13 * k, 0.18 * k, 0.32 * k]);
            continue;
        }
        let breathe = 0.85 + 0.15 * (m.t * 1.7 + n.turn * 40.0).sin();
        let c = hue(n.depth);
        let bright = (0.55 * lit * breathe + flash) * k;
        canvas.dot(p, 1.2 + 1.1 * near + 0.9 * flash, scaled(c, bright));
    }
    canvas.bloom();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brain_is_the_same_every_time_and_holds_together() {
        let (a, b) = (build(), build());
        assert_eq!(a.neurons.len(), b.neurons.len());
        assert_eq!(a.links, b.links);
        assert!((500..1200).contains(&a.neurons.len()), "{} neurons", a.neurons.len());
        let folds = a.neurons.iter().filter(|n| n.fold).count();
        assert!(folds > a.neurons.len() / 5, "{folds} of {} on folds", a.neurons.len());
        assert!(a.links.len() > a.neurons.len(), "{} links", a.links.len());
        // Fits u16 links; every neuron takes part in at least one link.
        let mut linked = vec![false; a.neurons.len()];
        for &(x, y) in &a.links {
            linked[usize::from(x)] = true;
            linked[usize::from(y)] = true;
            // Signals run outwards: the first of a link lights up first.
            assert!(a.neurons[usize::from(x)].turn <= a.neurons[usize::from(y)].turn);
        }
        assert!(linked.iter().all(|&l| l));
    }

    #[test]
    fn the_light_starts_at_the_centre_and_reaches_every_neuron() {
        let brain = build();
        let first = brain.neurons.iter().min_by(|a, b| a.turn.total_cmp(&b.turn)).unwrap();
        let last = brain.neurons.iter().max_by(|a, b| a.turn.total_cmp(&b.turn)).unwrap();
        assert_eq!(first.turn, 0.0);
        assert_eq!(last.turn, 1.0);
        assert!(first.depth < 0.25 && last.depth > 0.75, "{} {}", first.depth, last.depth);
    }

    #[test]
    fn more_progress_is_more_light() {
        let brain = build();
        let total = |fill: f32| {
            let mut c = Canvas::new(320, 320);
            draw(&brain, &mut c, &Moment { t: 1.0, fill, done: 0.0 });
            c.light.iter().map(|p| p[0] + p[1] + p[2]).sum::<f32>()
        };
        let (none, half, all) = (total(0.0), total(0.5), total(1.0));
        assert!(none < half && half < all, "{none} {half} {all}");
        let mut c = Canvas::new(97, 61);
        assert_eq!((c.w, c.h), (100, 64));
        draw(&brain, &mut c, &Moment { t: 0.0, fill: 1.0, done: 1.0 });
        assert!(c.glow_at(50, 32).iter().all(|v| v.is_finite()));
    }
}
