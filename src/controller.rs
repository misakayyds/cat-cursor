use std::f32::consts::PI;

use crate::clips::{
    apply_scream, eval_clip, meow_at, stretch_at, ClipId, DEFAULT_HEADING, MEOW_DOWN, MEOW_UP,
    PAW_HIT,
};
use crate::pose::{
    clamp, frac, mix, smoothstep, wrap_angle, LegId, Pose, ALL_LEGS, BLEND_DIM, BLEND_ROOT_YAW_IDX,
    TAU,
};
use crate::rig::SE;

/// Bitmask of monitor edges eligible for off-screen retreat / return.
pub const EDGE_LEFT: u8 = 1 << 0;
pub const EDGE_RIGHT: u8 = 1 << 1;
pub const EDGE_TOP: u8 = 1 << 2;
pub const EDGE_BOTTOM: u8 = 1 << 3;
pub const EDGE_ALL: u8 = EDGE_LEFT | EDGE_RIGHT | EDGE_TOP | EDGE_BOTTOM;

// Per-side logical canvas clearances (relative to ANCHOR_X=120, ANCHOR_Y=170 on 240x244 canvas)
// so the cat's entire body, ears, tail & shadow leave/enter the monitor bezel seamlessly.
const CLEAR_LEFT: f32 = 122.0;
const CLEAR_RIGHT: f32 = 122.0;
const CLEAR_TOP: f32 = 78.0;
const CLEAR_BOTTOM: f32 = 172.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl ScreenEdge {
    #[inline]
    pub const fn bit(self) -> u8 {
        match self {
            ScreenEdge::Left => EDGE_LEFT,
            ScreenEdge::Right => EDGE_RIGHT,
            ScreenEdge::Top => EDGE_TOP,
            ScreenEdge::Bottom => EDGE_BOTTOM,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetreatPhase {
    /// Normal desktop cursor companion mode.
    Active,
    /// Fullscreen or cursor-capture active: cat is running off-screen along a random curved route.
    Retreating,
    /// Cat has completely exited the monitor bounds; overlay stays hidden at minimal CPU.
    HiddenOffscreen,
    /// Pointer recovered / fullscreen ended: cat is running back from off-screen to the live cursor.
    Returning,
}

#[derive(Clone, Copy)]
struct FastRng {
    state: u64,
    deterministic: bool,
}

impl FastRng {
    fn from_entropy(seed_hint: u64) -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let mut h = RandomState::new().build_hasher();
        h.write_u64(seed_hint);
        let mut s = h.finish() ^ 0x9E37_79B9_7F4A_7C15;
        if s == 0 {
            s = 0xD1B5_4A32_D192_ED03;
        }
        Self {
            state: s,
            deterministic: false,
        }
    }

    #[cfg(test)]
    fn seed(&mut self, seed: u64) {
        self.state = if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed };
        self.deterministic = true;
    }

    fn mix_entropy(&mut self, bits: u64) {
        if !self.deterministic {
            self.state ^= bits.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            if self.state == 0 {
                self.state = 0xD1B5_4A32_D192_ED03;
            }
        }
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64 step
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u64 << 24) as f32))
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

#[inline]
fn eval_cubic_bezier(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), u: f32) -> (f32, f32) {
    let t = clamp(u, 0.0, 1.0);
    let m = 1.0 - t;
    let m2 = m * m;
    let m3 = m2 * m;
    let t2 = t * t;
    let t3 = t2 * t;
    (
        m3 * p0.0 + 3.0 * m2 * t * p1.0 + 3.0 * m * t2 * p2.0 + t3 * p3.0,
        m3 * p0.1 + 3.0 * m2 * t * p1.1 + 3.0 * m * t2 * p2.1 + t3 * p3.1,
    )
}

/// Piecewise C1 acceleration curve: smooth ease-in from 0..0.22, constant sprint speed 0.22..1.0.
#[inline]
fn retreat_progress(s: f32) -> f32 {
    let s = clamp(s, 0.0, 1.0);
    const A: f32 = 0.22;
    const V: f32 = 1.0 / (1.0 - A * 0.5);
    if s < A {
        V * (s * s) / (2.0 * A)
    } else {
        V * (s - A * 0.5)
    }
}

#[derive(Clone, Copy)]
struct RetreatRoute {
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    t: f32,
    dur: f32,
    edge: ScreenEdge,
    monitor: [f32; 4],
    is_exterior: bool,
}

#[derive(Clone, Copy)]
struct ReturnRoute {
    start: (f32, f32),
    goal: (f32, f32),
    t: f32,
    dur: f32,
    arc_amp: f32,
    from_offscreen: bool,
    is_exterior: bool,
}

fn is_root_past_edge(rx: f32, ry: f32, mon: [f32; 4], edge: ScreenEdge, scale: f32) -> bool {
    match edge {
        ScreenEdge::Left => rx <= mon[0] - CLEAR_LEFT * scale,
        ScreenEdge::Right => rx >= mon[2] + CLEAR_RIGHT * scale,
        ScreenEdge::Top => ry <= mon[1] - CLEAR_TOP * scale,
        ScreenEdge::Bottom => ry >= mon[3] + CLEAR_BOTTOM * scale,
    }
}

fn se_pow() -> f32 {
    SE.powf(0.62)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PawSide {
    Left,
    Right,
    Both,
}

impl PawSide {
    pub fn clip(self) -> ClipId {
        match self {
            PawSide::Left => ClipId::PawLeft,
            PawSide::Right => ClipId::PawRight,
            PawSide::Both => ClipId::PawBoth,
        }
    }

    pub fn legs(self) -> &'static [LegId] {
        match self {
            PawSide::Left => &[LegId::FL],
            PawSide::Right => &[LegId::FR],
            PawSide::Both => &[LegId::FL, LegId::FR],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ControllerEvent {
    StateChanged { state: ClipId, prev: ClipId },
    Hit { side: PawSide, x: f32, y: f32 },
    Meow { loud: f32 },
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct FrameOutput {
    pub pose: Pose,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub state: ClipId,
    pub hotspot: (f32, f32),
    pub away: f32,
}

// Exact tuning constants (`pA`) from `cat-cursor-xi.vercel.app`
const TOW: f32 = 0.026;
const TOW_MAX: f32 = 34.0;
const BACK_SPEED: f32 = 200.0;
const BACK_LAG: f32 = 0.06;
const LEAD_LO: f32 = 0.045;
const LEAD_HI: f32 = 0.115;
const LOOK_LEAD: f32 = 0.12;
const TURN_K: f32 = 21.0;
const TURN_MAX: f32 = 17.0;
const DASH_TIME: f32 = 0.3;
const JUMP_PX: f32 = 150.0;
const WALK_ON: f32 = 20.0;
const WALK_OFF: f32 = 9.0;
const RUN_ON: f32 = 185.0;
const RUN_OFF: f32 = 130.0;
const WALK_RATE: f32 = 3.5;
const RUN_RATE: f32 = 4.6;
const STRETCH_LO: f32 = 1.32;
const STRETCH_HI: f32 = 1.8;
const EASE_WALK: f32 = 2.4;
const EASE_RUN: f32 = 2.9;
const STEP_AT: f32 = 9.0;
const STEP_MAX: f32 = 17.0;
const SETTLE_AT: f32 = 2.2;
const SIT_AFTER: f32 = 1.0;
const SLEEP_AFTER: f32 = 2.2;
const FACE_AFTER: f32 = 0.5;
const WAKE_PX: f32 = 5.0;
const RUN_WAKE_PX: f32 = 26.0;
const FAST_WAKE: f32 = 0.26;
const STRAIGHT_MAX: f32 = 1.27;
const SHAKE_COOLDOWN: f32 = 1.2;
const SHAKE_QUIET: f32 = 0.35;

const HARD_STROKES: usize = 4;
const HARD_WITHIN: f32 = 1.0;
const HARD_LEN: f32 = 55.0;
const HARD_SPEED: f32 = 1100.0;
const HARD_EACH: f32 = 420.0;
const HARD_EVEN: f32 = 0.25;

const SOFT_STROKES: usize = 3;
const SOFT_MIN_DUR: f32 = 0.45;
const SOFT_WITHIN: f32 = 2.6;
const SOFT_LEN_MIN: f32 = 7.0;
const SOFT_LEN_MAX: f32 = 200.0;
const SOFT_STROKE_DUR_MIN: f32 = 0.06;
const SOFT_STROKE_DUR_MAX: f32 = 0.36;
const SOFT_SPEED_MIN: f32 = 40.0;
const SOFT_SPEED_MAX: f32 = 1100.0;
const SOFT_EVEN: f32 = 0.3;
const SOFT_GROW: f32 = 1.5;

const ROLL_RATE_LO: f32 = 1.15;
const ROLL_RATE_HI: f32 = 3.0;
const ROLL_PX_LO: f32 = 250.0;
const ROLL_PX_HI: f32 = 4500.0;
const ROLL_QUIET: f32 = 0.16;
const ROLL_FINISH: f32 = 3.3;
const ROLL_UP: f32 = 0.9;
const ROLL_DEMO: f32 = 1.6;

#[inline]
fn soft_clamp(v: f32, lim: f32) -> f32 {
    lim * (v / lim).tanh()
}

#[inline]
fn quintic_decay(dur: f32, t: f32) -> (f64, f64) {
    let u = (t / dur).min(1.0) as f64;
    let u3 = u * u * u;
    let u4 = u3 * u;
    let u5 = u4 * u;
    (
        1.0 - 10.0 * u3 + 15.0 * u4 - 6.0 * u5,
        (u - 6.0 * u3 + 8.0 * u4 - 3.0 * u5) * dur as f64,
    )
}

// =============================================================================
// Dual-Threshold Shake Detector (`Wq` in `app.js`)
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShakeKind {
    Soft,
    Hard,
}

#[derive(Debug, Clone, Copy)]
struct StrokeRec {
    len: f32,
    dur: f32,
    path: f32,
    ux: f32,
    uy: f32,
    t0: f64,
    t: f64,
    mx: f32,
    my: f32,
}

#[derive(Debug, Clone, Copy)]
struct ActiveStroke {
    px: f32,
    py: f32,
    pt: f64,
    ex: f32,
    ey: f32,
    et: f64,
    path: f32,
    path_e: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct ShakeRead {
    kind: Option<ShakeKind>,
    n: usize,
    x: f32,
    y: f32,
    len: f32,
}

struct ShakeDetector {
    strokes: Vec<StrokeRec>,
    last: Option<(f32, f32, f64)>,
    cur: Option<ActiveStroke>,
}

impl ShakeDetector {
    fn new() -> Self {
        Self {
            strokes: Vec::with_capacity(28),
            last: None,
            cur: None,
        }
    }

    fn reset(&mut self) {
        self.strokes.clear();
        self.last = None;
        self.cur = None;
    }

    fn add(&mut self, x: f32, y: f32, t_ms: f64, dpi: f32) -> bool {
        let Some((lx, ly, _)) = self.last else {
            self.last = Some((x, y, t_ms));
            self.cur = Some(ActiveStroke {
                px: x,
                py: y,
                pt: t_ms,
                ex: x,
                ey: y,
                et: t_ms,
                path: 0.0,
                path_e: 0.0,
            });
            return false;
        };
        let step = (x - lx).hypot(y - ly);
        let k = self.cur.as_mut().unwrap();
        if step < 2.5 * dpi {
            if (k.ex - k.px).hypot(k.ey - k.py) < 4.0 * dpi {
                k.pt = t_ms;
            }
            return false;
        }
        self.last = Some((x, y, t_ms));
        k.path += step;
        let dx = k.ex - k.px;
        let dy = k.ey - k.py;
        let dist = dx.hypot(dy);
        if dist < 4.0 * dpi {
            k.ex = x;
            k.ey = y;
            k.et = t_ms;
            k.path_e = k.path;
            return false;
        }
        let proj = ((x - k.ex) * dx + (y - k.ey) * dy) / dist;
        if proj >= 0.0 {
            k.ex = x;
            k.ey = y;
            k.et = t_ms;
            k.path_e = k.path;
            return false;
        }
        if -proj < (5.0 * dpi).max(0.1 * dist) {
            return false;
        }
        self.strokes.push(StrokeRec {
            len: dist,
            dur: ((k.et - k.pt) / 1000.0).max(0.004) as f32,
            path: k.path_e,
            ux: dx / dist,
            uy: dy / dist,
            t0: k.pt,
            t: k.et,
            mx: (k.ex + k.px) * 0.5,
            my: (k.ey + k.py) * 0.5,
        });
        if self.strokes.len() > 24 {
            self.strokes.remove(0);
        }
        let new_dist = (x - k.ex).hypot(y - k.ey);
        *k = ActiveStroke {
            px: k.ex,
            py: k.ey,
            pt: k.et,
            ex: x,
            ey: y,
            et: t_ms,
            path: new_dist,
            path_e: new_dist,
        };
        true
    }

    fn chain(&self, min_len: f32, max_dur: f32, dpi: f32) -> Vec<StrokeRec> {
        let mut out = Vec::new();
        for s in self.strokes.iter().rev() {
            let len_log = s.len / dpi;
            let straight_lim = STRAIGHT_MAX + if len_log < 32.0 { 4.5 } else { 1.5 } / len_log;
            if s.len < min_len || s.dur > max_dur || s.path / s.len > straight_lim {
                break;
            }
            if let Some(prev) = out.last() {
                let prev: &StrokeRec = prev;
                if s.ux * prev.ux + s.uy * prev.uy > -0.78 || prev.t0 - s.t > 60.0 {
                    break;
                }
            }
            out.push(*s);
        }
        out
    }

    fn read(&self, t_ms: f64, dpi: f32) -> ShakeRead {
        let chain = self.chain(SOFT_LEN_MIN * dpi, 0.6, dpi);
        let active = if !chain.is_empty() && t_ms - chain[0].t < 420.0 {
            &chain[..]
        } else {
            &[]
        };
        let mut res = ShakeRead {
            kind: None,
            n: active.len(),
            x: 0.0,
            y: 0.0,
            len: 0.0,
        };
        if active.is_empty() {
            return res;
        }
        let top2 = active.len().min(2);
        for s in &active[..top2] {
            res.x += s.mx / top2 as f32;
            res.y += s.my / top2 as f32;
            res.len = res.len.max(s.len);
        }
        let evenness = |slice: &[StrokeRec]| -> f32 {
            let mut mn = f32::INFINITY;
            let mut mx = 0.0f32;
            for s in slice {
                mn = mn.min(s.len);
                mx = mx.max(s.len);
            }
            if mx > 0.0 { mn / mx } else { 0.0 }
        };

        if active.len() >= HARD_STROKES {
            let sub = &active[..HARD_STROKES];
            let sum_len: f32 = sub.iter().map(|s| s.len).sum();
            let sum_dur: f32 = sub.iter().map(|s| s.dur).sum();
            if sum_dur <= HARD_WITHIN
                && sum_len / sub.len() as f32 >= HARD_LEN * dpi
                && sum_len / sum_dur >= HARD_SPEED * dpi
                && sub.iter().all(|s| s.len / s.dur >= HARD_EACH * dpi)
                && evenness(sub) >= HARD_EVEN
            {
                res.kind = Some(ShakeKind::Hard);
                return res;
            }
        }

        let pq: Vec<StrokeRec> = active
            .iter()
            .copied()
            .filter(|s| {
                t_ms - s.t0 < (SOFT_WITHIN as f64) * 1000.0
                    && s.len <= SOFT_LEN_MAX * dpi
                    && s.dur >= SOFT_STROKE_DUR_MIN
            })
            .collect();
        let is_prefix = pq.len() >= SOFT_STROKES
            && active.get(pq.len() - 1).is_some_and(|a| (a.t - pq[pq.len() - 1].t).abs() < 1e-6);
        if is_prefix {
            let sum_len: f32 = pq.iter().map(|s| s.len).sum();
            let sum_dur: f32 = pq.iter().map(|s| s.dur).sum();
            let avg_speed = |sl: &[StrokeRec]| -> f32 {
                let l: f32 = sl.iter().map(|s| s.len).sum();
                let d: f32 = sl.iter().map(|s| s.dur).sum();
                if d > 0.0 { l / d } else { 0.0 }
            };
            let first_n = &pq[..SOFT_STROKES];
            let drift = (first_n[0].mx - first_n[SOFT_STROKES - 1].mx)
                .hypot(first_n[0].my - first_n[SOFT_STROKES - 1].my);
            let growing = if let Some(k) = self.cur {
                let cur_dur = ((k.et - k.pt) / 1000.0).max(0.03) as f32;
                let cur_len = (k.ex - k.px).hypot(k.ey - k.py);
                avg_speed(&pq[..2]) > SOFT_GROW * avg_speed(&pq[2..])
                    || (cur_len > 0.6 * pq[0].len
                        && cur_len / cur_dur > SOFT_GROW * 1.25 * (sum_len / sum_dur))
            } else {
                false
            };
            let span_sec = ((t_ms - pq[pq.len() - 1].t0) / 1000.0) as f32;
            if span_sec >= SOFT_MIN_DUR
                && sum_dur / pq.len() as f32 <= SOFT_STROKE_DUR_MAX
                && sum_len / sum_dur >= SOFT_SPEED_MIN * dpi
                && sum_len / sum_dur < SOFT_SPEED_MAX * dpi
                && avg_speed(&pq[..2]) < SOFT_SPEED_MAX * dpi
                && evenness(first_n) >= SOFT_EVEN
                && drift < 1.1 * (sum_len / pq.len() as f32)
                && !growing
            {
                res.kind = Some(ShakeKind::Soft);
            }
        }
        res
    }
}

// =============================================================================
// Precomputed Gait & Transition Facts (`aq`)
// =============================================================================

struct GaitFacts {
    stride: f32,
    mid_z: [f32; 4],
    air: [f32; 72],
}

impl GaitFacts {
    fn air_at(&self, phase: f32) -> f32 {
        let idx = ((frac(phase) * 72.0).floor() as usize) % 72;
        self.air[idx]
    }
}

struct Facts {
    sit_at: f32,
    rise_at: f32,
    walk: GaitFacts,
    run: GaitFacts,
    hit: f32,
    reach: f32,
    spin_rate: f32,
    spin0: f32,
}

fn compute_facts() -> Facts {
    let sit0 = eval_clip(ClipId::Sit, 0.0, DEFAULT_HEADING);
    let mut sit_at = 0.0f32;
    let mut best = f32::INFINITY;
    for i in 0..=80 {
        let u = mix(0.0, 0.6, i as f32 / 80.0);
        let p = eval_clip(ClipId::LieDown, u, DEFAULT_HEADING);
        let d = (p.pelvis.x - sit0.pelvis.x).powi(2)
            + (p.pelvis.y - sit0.pelvis.y).powi(2)
            + (p.pelvis.z - sit0.pelvis.z).powi(2)
            + (p.chest.x - sit0.chest.x).powi(2)
            + (p.chest.y - sit0.chest.y).powi(2)
            + (p.chest.z - sit0.chest.z).powi(2)
            + (p.head.x - sit0.head.x).powi(2)
            + (p.head.y - sit0.head.y).powi(2)
            + (p.head.z - sit0.head.z).powi(2);
        if d < best {
            best = d;
            sit_at = u;
        }
    }

    let idle0 = eval_clip(ClipId::Idle, 0.0, DEFAULT_HEADING);
    let mut rise_at = 0.35f32;
    for i in 0..=100 {
        let u = i as f32 / 100.0;
        if eval_clip(ClipId::Wake, u, DEFAULT_HEADING).pelvis.y > 0.8 * idle0.pelvis.y {
            rise_at = u;
            break;
        }
    }

    let build_gait = |clip: ClipId| -> GaitFacts {
        let mut mn = [f32::INFINITY; 4];
        let mut mx = [f32::NEG_INFINITY; 4];
        let mut airborne = [false; 72];
        for (m, is_air) in airborne.iter_mut().enumerate() {
            let p = eval_clip(clip, m as f32 / 72.0, DEFAULT_HEADING);
            let mut min_y = f32::INFINITY;
            for (i, &id) in ALL_LEGS.iter().enumerate() {
                let leg = p.leg(id);
                min_y = min_y.min(leg.y);
                mn[i] = mn[i].min(leg.z);
                mx[i] = mx[i].max(leg.z);
            }
            *is_air = min_y > 0.4;
        }
        let mut mid_z = [0.0f32; 4];
        for i in 0..4 {
            mid_z[i] = (mn[i] + mx[i]) * 0.5;
        }
        let mut air = [-1.0f32; 72];
        for m in 0..72 {
            if !airborne[m] {
                continue;
            }
            let mut before = 0usize;
            while before < 72 && airborne[(m + 72 - before - 1) % 72] {
                before += 1;
            }
            let mut after = 0usize;
            while after < 72 && airborne[(m + after + 1) % 72] {
                after += 1;
            }
            air[m] = (before as f32 + 0.5) / (before + after + 1) as f32;
        }
        GaitFacts {
            stride: clip.stride_length(),
            mid_z,
            air,
        }
    };

    let l0 = eval_clip(ClipId::Loading, 0.0, DEFAULT_HEADING);
    let l2 = eval_clip(ClipId::Loading, 0.02, DEFAULT_HEADING);
    let spin_rate = ((l2.spinner.phase - l0.spinner.phase + 1.0) % 1.0)
        / 0.02
        / ClipId::Loading.duration();

    Facts {
        sit_at,
        rise_at,
        walk: build_gait(ClipId::Walk),
        run: build_gait(ClipId::Run),
        hit: PAW_HIT,
        reach: crate::clips::PAW_REACH_Z + 1.8,
        spin_rate,
        spin0: l0.spinner.phase,
    }
}

// =============================================================================
// Controller Sub-states
// =============================================================================

#[derive(Clone, Copy)]
struct HistSample {
    x: f32,
    y: f32,
    t: f64,
}

#[derive(Clone, Copy)]
struct DashState {
    v: f32,
    max: f32,
}

#[derive(Clone, Copy)]
struct TurnTarget {
    to: f32,
    w: f32,
}

#[derive(Clone, Copy)]
struct CircleDemo {
    t: f32,
    dur: f32,
    r: f32,
    s: f32,
    yaw: f32,
    x: f32,
    z: f32,
    px: f32,
    py: f32,
}

#[derive(Clone, Copy)]
struct MainAction {
    name: ClipId,
    t: f32,
    full: bool,
    hx: f32,
    hz: f32,
    len: f32,
    far: f32,
    v: f32,
    sum: f32,
}

#[derive(Clone, Copy)]
struct PawStrike {
    side: PawSide,
    t: f32,
    hit: bool,
    now: bool,
    chained: bool,
    hx: f32,
    hz: f32,
    mv: Option<f32>,
    cx: f32,
    cz: f32,
}

#[derive(Clone, Copy)]
struct MeowOverlay {
    t: f32,
    clock: f32,
    loud: f32,
    to: f32,
}

#[derive(Clone, Copy)]
struct GrabState {
    on: bool,
    g: f32,
    h: f32,
    dy: f32,
    off: f32,
    t: f32,
    until_ms: f64,
    x: f32,
    z: f32,
}

#[derive(Clone, Copy)]
struct RollInput {
    d: f32,
    dir: f32,
    rate: f32,
    until_ms: f64,
    demo_ms: f64,
}

#[derive(Clone, Copy)]
struct BlendState {
    dur: f32,
    t: f32,
    fresh: bool,
}

#[derive(Clone, Copy)]
struct FootStep {
    u: f32,
    dur: f32,
    x: f32,
    z: f32,
    tx: Option<f32>,
    tz: Option<f32>,
    h: f32,
}

#[derive(Clone, Copy)]
struct GroundFoot {
    x: f32,
    z: f32,
    y: f32,
    bx: f32,
    bz: f32,
    by: f32,
    rx: f32,
    rz: f32,
    h: f32,
    curl: f32,
    step: Option<FootStep>,
    down: bool,
}

#[derive(Clone, Copy, Default)]
struct FollowSpring {
    vx: f32,
    vz: f32,
    tx: f32,
    tz: f32,
    ax: f32,
    az: f32,
    tail_x: f32,
    tail_v: f32,
    yaw: f32,
    ex: f32,
    ey: f32,
    w: f32,
}

/// 1:1 port of `CatController` from `cat-cursor-xi.vercel.app`.
pub struct CatController {
    facts: Facts,
    scale: f32,
    dpi_scale: f32,
    reduced_motion: bool,
    bounds_min_x: f32,
    bounds_max_x: f32,
    bounds_min_y: f32,
    bounds_max_y: f32,

    // Cursor & shake
    cur_x: f32,
    cur_y: f32,
    cur_t: Option<f64>,
    cur_seen: bool,
    hist: Vec<HistSample>,
    shake: ShakeDetector,
    now_ms: f64,
    hold_w: f32,
    hold_x: f32,
    hold_z: f32,
    shake_read: ShakeRead,
    shake_armed: bool,
    last_shake_n_ms: f64,
    hard_cool_ms: f64,
    soft_cool_ms: f64,
    pending_shake: Option<ClipId>,
    shake_latched: bool,

    // Root ground position & yaw steering
    root_x: f32,
    root_z: f32,
    vel_x: f32,
    vel_z: f32,
    yaw: f32,
    yaw_v: f32,
    turn_sign: f32,
    aim_yaw: f32,
    target_x: f32,
    target_z: f32,

    dash: Option<DashState>,
    back_push: f32,
    sidestep_mode: bool,
    sidestep_dir: f32,
    turn_target: Option<TurnTarget>,
    circle_demo: Option<CircleDemo>,
    pending_rest: Option<ClipId>,

    // Gait & locomotion
    speed_sm: f32,
    gait: ClipId,
    gait_phase: f32,
    idle_phase: f32,
    walk_off_t: f32,
    run_on_t: f32,
    overdrive: f32,
    wake_hop: f32,
    air_hop: f32,
    quiet_t: f32,
    anchor_px: f32,
    anchor_py: f32,
    wake_slop: f32,

    // Active clip / overlays
    action: MainAction,
    loading_flag: bool,
    loading_demo_ms: f64,
    spin_clock: f32,
    spin_blend: f32,
    strike: Option<PawStrike>,
    strike_queue: Vec<PawSide>,
    dash_clicks: Option<Vec<PawSide>>,
    reported_state: ClipId,
    meow: Option<MeowOverlay>,
    grab: Option<GrabState>,
    roll: RollInput,

    // Quintic C2 pose blending buffers
    cur_vec: [f64; BLEND_DIM],
    prev_vec: [f64; BLEND_DIM],
    work_vec: [f64; BLEND_DIM],
    diff_vec: [f64; BLEND_DIM],
    vel_vec: [f64; BLEND_DIM],
    blend: Option<BlendState>,
    last_dt: f32,
    fx_phase: f32,
    dizzy_phase: f32,

    // Follow-through spring & ground-locked feet
    spring: FollowSpring,
    feet: [Option<GroundFoot>; 4],
    last_out: Option<FrameOutput>,
    pub events: Vec<ControllerEvent>,

    // Fullscreen / cursor-capture random-route off-screen retreat & return
    rng: FastRng,
    retreat_phase: RetreatPhase,
    retreat_route: Option<RetreatRoute>,
    return_route: Option<ReturnRoute>,
    last_retreat_edge: Option<ScreenEdge>,
    last_retreat_exit_frac: f32,
    last_retreat_monitor: [f32; 4],
}

impl CatController {
    pub fn new(start_x: f32, start_y: f32, scale: f32) -> Self {
        let facts = compute_facts();
        let yaw = DEFAULT_HEADING;
        let reach = facts.reach;
        let gx = start_x / scale;
        let gz = start_y / (scale * SE);
        let root_x = gx - reach * yaw.sin();
        let root_z = gz - reach * yaw.cos();

        let idle0 = eval_clip(ClipId::Idle, 0.0, yaw);
        let mut cur_vec = [0.0f64; BLEND_DIM];
        idle0.write_blend_vec(&mut cur_vec);

        Self {
            facts,
            scale,
            dpi_scale: 1.0,
            reduced_motion: false,
            bounds_min_x: f32::NEG_INFINITY,
            bounds_max_x: f32::INFINITY,
            bounds_min_y: f32::NEG_INFINITY,
            bounds_max_y: f32::INFINITY,
            cur_x: start_x,
            cur_y: start_y,
            cur_t: None,
            cur_seen: false,
            hist: Vec::with_capacity(64),
            shake: ShakeDetector::new(),
            now_ms: 0.0,
            hold_w: 0.0,
            hold_x: 0.0,
            hold_z: 0.0,
            shake_read: ShakeRead::default(),
            shake_armed: true,
            last_shake_n_ms: -1e9,
            hard_cool_ms: -1e9,
            soft_cool_ms: -1e9,
            pending_shake: None,
            shake_latched: false,
            root_x,
            root_z,
            vel_x: 0.0,
            vel_z: 0.0,
            yaw,
            yaw_v: 0.0,
            turn_sign: 0.0,
            aim_yaw: yaw,
            target_x: gx,
            target_z: gz,
            dash: None,
            back_push: 0.0,
            sidestep_mode: false,
            sidestep_dir: 0.0,
            turn_target: None,
            circle_demo: None,
            pending_rest: None,
            speed_sm: 0.0,
            gait: ClipId::Idle,
            gait_phase: 0.0,
            idle_phase: 0.0,
            walk_off_t: 0.0,
            run_on_t: 0.0,
            overdrive: 0.0,
            wake_hop: 0.0,
            air_hop: 0.0,
            quiet_t: 0.0,
            anchor_px: start_x,
            anchor_py: start_y,
            wake_slop: 0.0,
            action: MainAction {
                name: ClipId::Idle,
                t: 0.0,
                full: true,
                hx: 0.0,
                hz: 0.0,
                len: 40.0,
                far: 0.0,
                v: 0.0,
                sum: 0.0,
            },
            loading_flag: false,
            loading_demo_ms: 0.0,
            spin_clock: 0.0,
            spin_blend: 0.0,
            strike: None,
            strike_queue: Vec::with_capacity(4),
            dash_clicks: None,
            reported_state: ClipId::Idle,
            meow: None,
            grab: None,
            roll: RollInput {
                d: 0.0,
                dir: 1.0,
                rate: 0.0,
                until_ms: -1e9,
                demo_ms: -1e9,
            },
            cur_vec,
            prev_vec: cur_vec,
            work_vec: cur_vec,
            diff_vec: [0.0; BLEND_DIM],
            vel_vec: [0.0; BLEND_DIM],
            blend: None,
            last_dt: 1.0 / 60.0,
            fx_phase: 0.0,
            dizzy_phase: 0.0,
            spring: FollowSpring {
                w: 1.0,
                ..FollowSpring::default()
            },
            feet: [None; 4],
            last_out: None,
            events: Vec::with_capacity(8),
            rng: FastRng::from_entropy(
                (start_x.to_bits() as u64)
                    ^ ((start_y.to_bits() as u64) << 32)
                    ^ (scale.to_bits() as u64),
            ),
            retreat_phase: RetreatPhase::Active,
            retreat_route: None,
            return_route: None,
            last_retreat_edge: None,
            last_retreat_exit_frac: 0.5,
            last_retreat_monitor: [0.0; 4],
        }
    }

    #[inline]
    fn px_to_gx(&self, px: f32) -> f32 {
        px / self.scale
    }
    #[inline]
    fn py_to_gz(&self, py: f32) -> f32 {
        py / (self.scale * SE)
    }
    #[inline]
    fn gx_to_px(&self, gx: f32) -> f32 {
        gx * self.scale
    }
    #[inline]
    fn gz_to_py(&self, gz: f32) -> f32 {
        gz * self.scale * SE
    }

    pub fn state(&self) -> ClipId {
        self.reported_state
    }

    pub fn retreat_phase(&self) -> RetreatPhase {
        self.retreat_phase
    }

    #[cfg(test)]
    pub fn seed_rng(&mut self, seed: u64) {
        self.rng.seed(seed);
    }

    #[cfg(test)]
    pub fn last_retreat_edge(&self) -> Option<ScreenEdge> {
        self.last_retreat_edge
    }

    /// Overlay opacity multiplier (`1.0` on all normal and exterior screen-edge routes;
    /// gently fades near the monitor boundary only if forced across a shared multi-monitor edge).
    pub fn retreat_fade_alpha(&self) -> f32 {
        match self.retreat_phase {
            RetreatPhase::HiddenOffscreen => 0.0,
            RetreatPhase::Retreating => {
                if let Some(r) = self.retreat_route {
                    if !r.is_exterior {
                        let s = clamp(r.t / r.dur.max(0.01), 0.0, 1.0);
                        return 1.0 - smoothstep(0.76, 0.98, s);
                    }
                }
                1.0
            }
            RetreatPhase::Returning => {
                if let Some(r) = self.return_route {
                    if r.from_offscreen && !r.is_exterior {
                        let s = clamp(r.t / r.dur.max(0.01), 0.0, 1.0);
                        return smoothstep(0.02, 0.24, s);
                    }
                }
                1.0
            }
            RetreatPhase::Active => 1.0,
        }
    }

    /// Cancel any active retreat/return immediately (used on explicit tray-menu actions).
    pub fn cancel_retreat_immediate(&mut self) {
        self.retreat_phase = RetreatPhase::Active;
        self.retreat_route = None;
        self.return_route = None;
    }

    fn sync_offscreen_spawn(&mut self, sx: f32, sy: f32, yaw: f32, now_ms: f64) {
        if now_ms.is_finite() {
            self.now_ms = self.now_ms.max(now_ms);
        }
        let rx = self.px_to_gx(sx);
        let rz = self.py_to_gz(sy);
        let tx = rx + self.facts.reach * yaw.sin();
        let tz = rz + self.facts.reach * yaw.cos();

        self.root_x = rx;
        self.root_z = rz;
        self.target_x = tx;
        self.target_z = tz;
        self.yaw = wrap_angle(yaw);
        self.aim_yaw = self.yaw;
        self.yaw_v = 0.0;
        self.turn_sign = 0.0;
        self.vel_x = 0.0;
        self.vel_z = 0.0;
        self.speed_sm = 0.0;
        self.gait = ClipId::Idle;
        self.idle_phase = 0.0;
        self.walk_off_t = 0.0;
        self.run_on_t = 0.0;
        self.overdrive = 0.0;
        self.air_hop = 0.0;
        self.wake_hop = 0.0;
        self.back_push = 0.0;
        self.sidestep_mode = false;
        self.sidestep_dir = 0.0;
        self.dash = None;
        self.dash_clicks = None;
        self.strike = None;
        self.strike_queue.clear();
        self.circle_demo = None;
        self.turn_target = None;
        self.pending_rest = None;
        self.pending_shake = None;
        self.grab = None;
        self.meow = None;
        self.loading_demo_ms = 0.0;
        self.roll.demo_ms = -1e9;
        self.roll.until_ms = -1e9;
        self.hist.clear();
        self.shake.reset();
        self.shake_read = ShakeRead::default();
        self.hold_w = 0.0;
        self.hold_x = tx;
        self.hold_z = tz;
        self.quiet_t = 0.0;
        self.action = MainAction {
            name: ClipId::Idle,
            t: 0.0,
            full: true,
            hx: tx,
            hz: tz,
            len: 40.0,
            far: 0.0,
            v: 0.0,
            sum: 0.0,
        };
        let idle0 = eval_clip(ClipId::Idle, 0.0, self.yaw);
        idle0.write_blend_vec(&mut self.cur_vec);
        self.prev_vec = self.cur_vec;
        self.work_vec = self.cur_vec;
        self.blend = None;
        self.spring = FollowSpring {
            w: 1.0,
            ..FollowSpring::default()
        };
        self.feet = [None; 4];
        self.last_out = None;
    }

    /// Begin a randomized curved sprint off `monitor_rect` (`[left, top, right, bottom]`).
    /// `exterior_edges` is a bitmask of `EDGE_*` flags that border physical space (no adjacent monitor).
    pub fn start_retreat(&mut self, monitor_rect: [f32; 4], exterior_edges: u8) {
        if matches!(
            self.retreat_phase,
            RetreatPhase::Retreating | RetreatPhase::HiddenOffscreen
        ) {
            return;
        }

        let s = self.scale.max(0.5);
        let [ml, mt, mr, mb] = monitor_rect;
        let mon_w = (mr - ml).max(320.0);
        let mon_h = (mb - mt).max(240.0);

        self.rng.mix_entropy(
            self.now_ms.to_bits()
                ^ ((self.root_x.to_bits() as u64) << 17)
                ^ ((self.root_z.to_bits() as u64) << 41),
        );

        // Clear any modal/interactive overlays so locomotion sprints cleanly off-screen
        self.grab = None;
        self.strike = None;
        self.strike_queue.clear();
        self.dash_clicks = None;
        self.circle_demo = None;
        self.turn_target = None;
        self.pending_rest = None;
        self.pending_shake = None;
        self.dash = None;
        self.loading_demo_ms = 0.0;
        self.roll.demo_ms = -1e9;
        self.roll.until_ms = -1e9;
        self.hold_w = 0.0;
        self.shake.reset();
        self.shake_read = ShakeRead::default();
        self.return_route = None;

        if matches!(self.action.name, ClipId::Sleep | ClipId::LieDown) {
            self.interrupt_rest(true);
        } else if self.action.name != ClipId::Idle {
            self.switch_action(ClipId::Idle, 0.14, 0.0);
            self.idle_phase = 0.0;
            self.gait = ClipId::Idle;
        }

        // Start directly from the cat's current front-paw anchor (not a possibly warped game cursor)
        let p0 = (
            self.gx_to_px(self.root_x + self.facts.reach * self.yaw.sin()),
            self.gz_to_py(self.root_z + self.facts.reach * self.yaw.cos()),
        );
        self.target_x = self.px_to_gx(p0.0);
        self.target_z = self.py_to_gz(p0.1);

        let pool = if exterior_edges != 0 {
            exterior_edges
        } else {
            EDGE_ALL
        };
        let mut edges = [ScreenEdge::Left; 4];
        let mut n_edges = 0usize;
        for edge in [
            ScreenEdge::Left,
            ScreenEdge::Right,
            ScreenEdge::Top,
            ScreenEdge::Bottom,
        ] {
            if (pool & edge.bit()) != 0 {
                edges[n_edges] = edge;
                n_edges += 1;
            }
        }
        let edge = edges[(self.rng.next_u64() as usize) % n_edges.max(1)];
        let is_exterior = (exterior_edges & edge.bit()) != 0;

        let exit_frac = self.rng.range(0.12, 0.88);
        let p3 = match edge {
            ScreenEdge::Left => (
                ml - (CLEAR_LEFT + 104.0) * s,
                mt + mon_h * exit_frac,
            ),
            ScreenEdge::Right => (
                mr + (CLEAR_RIGHT + 104.0) * s,
                mt + mon_h * exit_frac,
            ),
            ScreenEdge::Top => (
                ml + mon_w * exit_frac,
                mt - (CLEAR_TOP + 56.0) * s,
            ),
            ScreenEdge::Bottom => (
                ml + mon_w * exit_frac,
                mb + (CLEAR_BOTTOM + 56.0) * s,
            ),
        };

        let dx = p3.0 - p0.0;
        let dy = p3.1 - p0.1;
        let dist = dx.hypot(dy).max(1.0);
        let nx = -dy / dist;
        let ny = dx / dist;
        let side = if self.rng.next_f32() < 0.5 { 1.0 } else { -1.0 };

        let (mut p1, mut p2) = match self.rng.next_u64() % 3 {
            // Style 0: wide playful sweeping arc
            0 => {
                let a1 = side * dist * self.rng.range(0.20, 0.38);
                let a2 = side * dist * self.rng.range(0.18, 0.34);
                (
                    (p0.0 + 0.32 * dx + nx * a1, p0.1 + 0.32 * dy + ny * a1),
                    (p0.0 + 0.68 * dx + nx * a2, p0.1 + 0.68 * dy + ny * a2),
                )
            }
            // Style 1: S-curve zigzag weave
            1 => {
                let a1 = side * dist * self.rng.range(0.24, 0.40);
                let a2 = -side * dist * self.rng.range(0.18, 0.34);
                (
                    (p0.0 + 0.30 * dx + nx * a1, p0.1 + 0.30 * dy + ny * a1),
                    (p0.0 + 0.70 * dx + nx * a2, p0.1 + 0.70 * dy + ny * a2),
                )
            }
            // Style 2: current-heading curved breakout into diagonal sprint
            _ => {
                let fx = self.yaw.sin();
                let fy = self.yaw.cos() * SE;
                let flen = fx.hypot(fy).max(1e-4);
                let lead = (dist * self.rng.range(0.22, 0.36)).min(340.0 * s);
                let a1 = side * dist * self.rng.range(0.08, 0.16);
                let a2 = side * dist * self.rng.range(0.14, 0.28);
                (
                    (
                        p0.0 + (fx / flen) * lead + nx * a1,
                        p0.1 + (fy / flen) * lead + ny * a1,
                    ),
                    (p0.0 + 0.66 * dx + nx * a2, p0.1 + 0.66 * dy + ny * a2),
                )
            }
        };

        // Keep control points inside the monitor on the perpendicular & opposite edges so the
        // arc stays visible without kinking backward when departing close to the chosen exit edge.
        let pad_x = (56.0 * s).min(mon_w * 0.25);
        let pad_y = (56.0 * s).min(mon_h * 0.25);
        if p0.0 >= ml && p0.0 <= mr && p0.1 >= mt && p0.1 <= mb {
            let clamp_ctrl = |pt: &mut (f32, f32), px_pad: f32, py_pad: f32| match edge {
                ScreenEdge::Left => {
                    pt.0 = pt.0.min(mr - px_pad);
                    pt.1 = clamp(pt.1, mt + py_pad, mb - py_pad);
                }
                ScreenEdge::Right => {
                    pt.0 = pt.0.max(ml + px_pad);
                    pt.1 = clamp(pt.1, mt + py_pad, mb - py_pad);
                }
                ScreenEdge::Top => {
                    pt.0 = clamp(pt.0, ml + px_pad, mr - px_pad);
                    pt.1 = pt.1.min(mb - py_pad);
                }
                ScreenEdge::Bottom => {
                    pt.0 = clamp(pt.0, ml + px_pad, mr - px_pad);
                    pt.1 = pt.1.max(mt + py_pad);
                }
            };
            clamp_ctrl(&mut p1, pad_x, pad_y);
            clamp_ctrl(&mut p2, pad_x * 0.5, pad_y * 0.5);
        }

        // Measure approximate Bézier arc length for consistent visual sprint cadence across 1080p..4K
        let mut arc_len = 0.0f32;
        let mut prev_pt = p0;
        for step in 1..=12 {
            let pt = eval_cubic_bezier(p0, p1, p2, p3, step as f32 / 12.0);
            arc_len += (pt.0 - prev_pt.0).hypot(pt.1 - prev_pt.1);
            prev_pt = pt;
        }
        let speed_px = self.rng.range(640.0, 860.0) * s;
        let dur = clamp(arc_len / speed_px.max(1.0), 0.50, 1.45);

        self.retreat_route = Some(RetreatRoute {
            p0,
            p1,
            p2,
            p3,
            t: 0.0,
            dur,
            edge,
            monitor: monitor_rect,
            is_exterior,
        });
        self.last_retreat_edge = Some(edge);
        self.last_retreat_exit_frac = exit_frac;
        self.last_retreat_monitor = monitor_rect;
        self.retreat_phase = RetreatPhase::Retreating;
    }

    /// Run back smoothly to the live pointer position `(cur_x, cur_y)` from off-screen
    /// (or smoothly turn around mid-escape if still `Retreating`).
    pub fn start_return(
        &mut self,
        monitor_rect: [f32; 4],
        exterior_edges: u8,
        cur_x: f32,
        cur_y: f32,
        now_ms: f64,
    ) {
        if cur_x.is_finite() && cur_y.is_finite() {
            self.cur_x = clamp(cur_x, self.bounds_min_x, self.bounds_max_x);
            self.cur_y = clamp(cur_y, self.bounds_min_y, self.bounds_max_y);
            self.cur_seen = true;
        }
        if now_ms.is_finite() {
            self.now_ms = self.now_ms.max(now_ms);
            self.cur_t = Some(self.now_ms);
        }

        match self.retreat_phase {
            RetreatPhase::Active | RetreatPhase::Returning => {}
            RetreatPhase::Retreating => {
                // Mid-escape reversal: turn around smoothly from current spot without teleporting
                self.retreat_route = None;
                self.dash = None;
                let start = (
                    self.gx_to_px(self.target_x),
                    self.gz_to_py(self.target_z),
                );
                let dist = (self.cur_x - start.0).hypot(self.cur_y - start.1);
                let s = self.scale.max(0.5);
                let dur = clamp(dist / (720.0 * s), 0.22, 0.78);
                let side = if self.rng.next_f32() < 0.5 { 1.0 } else { -1.0 };
                self.return_route = Some(ReturnRoute {
                    start,
                    goal: (self.cur_x, self.cur_y),
                    t: 0.0,
                    dur,
                    arc_amp: side * self.rng.range(0.06, 0.14),
                    from_offscreen: false,
                    is_exterior: true,
                });
                self.retreat_phase = RetreatPhase::Returning;
            }
            RetreatPhase::HiddenOffscreen => {
                self.dash = None;
                let s = self.scale.max(0.5);
                let [ml, mt, mr, mb] = monitor_rect;
                let mon_w = (mr - ml).max(320.0);
                let mon_h = (mb - mt).max(240.0);
                let pool = if exterior_edges != 0 {
                    exterior_edges
                } else {
                    EDGE_ALL
                };

                self.rng.mix_entropy(
                    self.now_ms.to_bits()
                        ^ ((self.cur_x.to_bits() as u64) << 11)
                        ^ ((self.cur_y.to_bits() as u64) << 37),
                );

                let same_mon = (0..4)
                    .all(|i| (monitor_rect[i] - self.last_retreat_monitor[i]).abs() < 2.0);
                let edge = if let Some(prev) = self.last_retreat_edge {
                    if same_mon && (pool & prev.bit()) != 0 {
                        prev
                    } else {
                        self.pick_return_edge(monitor_rect, pool)
                    }
                } else {
                    self.pick_return_edge(monitor_rect, pool)
                };
                let is_exterior = (exterior_edges & edge.bit()) != 0;

                // Blend entry coordinate between previous exit position and cursor projection
                let cur_frac_x = clamp((self.cur_x - ml) / mon_w, 0.12, 0.88);
                let cur_frac_y = clamp((self.cur_y - mt) / mon_h, 0.12, 0.88);
                let jitter = self.rng.range(-0.14, 0.14);
                let frac_along = if same_mon && self.last_retreat_edge == Some(edge) {
                    let cur_f = match edge {
                        ScreenEdge::Left | ScreenEdge::Right => cur_frac_y,
                        ScreenEdge::Top | ScreenEdge::Bottom => cur_frac_x,
                    };
                    clamp(mix(self.last_retreat_exit_frac, cur_f, 0.45) + jitter, 0.10, 0.90)
                } else {
                    let cur_f = match edge {
                        ScreenEdge::Left | ScreenEdge::Right => cur_frac_y,
                        ScreenEdge::Top | ScreenEdge::Bottom => cur_frac_x,
                    };
                    clamp(cur_f + jitter, 0.10, 0.90)
                };

                let (sx, sy) = match edge {
                    ScreenEdge::Left => (ml - (CLEAR_LEFT + 4.0) * s, mt + mon_h * frac_along),
                    ScreenEdge::Right => (mr + (CLEAR_RIGHT + 4.0) * s, mt + mon_h * frac_along),
                    ScreenEdge::Top => (ml + mon_w * frac_along, mt - (CLEAR_TOP + 4.0) * s),
                    ScreenEdge::Bottom => (ml + mon_w * frac_along, mb + (CLEAR_BOTTOM + 4.0) * s),
                };

                let entry_yaw = (self.px_to_gx(self.cur_x) - self.px_to_gx(sx))
                    .atan2(self.py_to_gz(self.cur_y) - self.py_to_gz(sy));
                self.sync_offscreen_spawn(sx, sy, entry_yaw, now_ms);

                let start = (
                    self.gx_to_px(self.target_x),
                    self.gz_to_py(self.target_z),
                );
                let dist = (self.cur_x - start.0).hypot(self.cur_y - start.1);
                let dur = clamp(dist / (780.0 * s), 0.42, 1.05);
                let side = if self.rng.next_f32() < 0.5 { 1.0 } else { -1.0 };
                self.return_route = Some(ReturnRoute {
                    start,
                    goal: (self.cur_x, self.cur_y),
                    t: 0.0,
                    dur,
                    arc_amp: side * self.rng.range(0.10, 0.22),
                    from_offscreen: true,
                    is_exterior,
                });
                self.retreat_phase = RetreatPhase::Returning;
            }
        }
    }

    fn pick_return_edge(&mut self, monitor_rect: [f32; 4], pool: u8) -> ScreenEdge {
        let [ml, mt, mr, mb] = monitor_rect;
        let mut scored = [(0.0f32, ScreenEdge::Left); 4];
        let mut n = 0usize;
        let candidates = [
            ((self.cur_x - ml).abs(), ScreenEdge::Left),
            ((mr - self.cur_x).abs(), ScreenEdge::Right),
            ((self.cur_y - mt).abs(), ScreenEdge::Top),
            ((mb - self.cur_y).abs(), ScreenEdge::Bottom),
        ];
        for (d, edge) in candidates {
            if (pool & edge.bit()) != 0 {
                scored[n] = (d, edge);
                n += 1;
            }
        }
        if n == 0 {
            return ScreenEdge::Left;
        }
        scored[..n].sort_by(|a, b| a.0.total_cmp(&b.0));
        // Pick randomly among the 2 nearest eligible edges for snappy yet varied re-entry
        let pick_n = n.min(2);
        scored[(self.rng.next_u64() as usize) % pick_n].1
    }

    pub fn root_screen_pos(&self) -> (f32, f32) {
        (self.gx_to_px(self.root_x), self.gz_to_py(self.root_z))
    }

    #[cfg(test)]
    pub fn root_screen(&self) -> (f32, f32) {
        self.root_screen_pos()
    }

    pub fn set_dpi_scale(&mut self, dpi_scale: f32) {
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale = dpi_scale.clamp(0.5, 4.0);
        }
    }

    pub fn set_bounds_rect(&mut self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) {
        self.bounds_min_x = min_x;
        self.bounds_min_y = min_y;
        self.bounds_max_x = max_x;
        self.bounds_max_y = max_y;
        let nx = clamp(self.cur_x, min_x, max_x);
        let ny = clamp(self.cur_y, min_y, max_y);
        if (nx - self.cur_x).abs() > 1e-4 || (ny - self.cur_y).abs() > 1e-4 {
            self.cur_x = nx;
            self.cur_y = ny;
            self.hist.clear();
            self.shake.reset();
            if self.retreat_phase == RetreatPhase::Active {
                self.start_dash();
            }
        }
    }

    pub fn set_scale(&mut self, new_scale: f32) {
        if !new_scale.is_finite() || new_scale <= 0.0 || (new_scale - self.scale).abs() < 1e-5 {
            return;
        }
        let old_scale = self.scale;
        if self.retreat_phase != RetreatPhase::Active {
            // Preserve absolute screen-pixel positions of root/target/feet so changing scale or
            // crossing mixed-DPI monitors mid-retreat/mid-return never teleports the cat.
            let ratio = old_scale / new_scale;
            self.scale = new_scale;
            self.root_x *= ratio;
            self.root_z *= ratio;
            self.target_x *= ratio;
            self.target_z *= ratio;
            self.hold_x *= ratio;
            self.hold_z *= ratio;
            self.action.hx *= ratio;
            self.action.hz *= ratio;
            for f in self.feet.iter_mut().flatten() {
                f.x *= ratio;
                f.z *= ratio;
                f.bx *= ratio;
                f.bz *= ratio;
                if let Some(ref mut st) = f.step {
                    st.x *= ratio;
                    st.z *= ratio;
                    if let Some(ref mut tx) = st.tx {
                        *tx *= ratio;
                    }
                    if let Some(ref mut tz) = st.tz {
                        *tz *= ratio;
                    }
                }
            }
            if let Some(ref mut r) = self.retreat_route {
                let s = new_scale.max(0.5);
                match r.edge {
                    ScreenEdge::Left => r.p3.0 = r.p3.0.min(r.monitor[0] - (CLEAR_LEFT + 104.0) * s),
                    ScreenEdge::Right => r.p3.0 = r.p3.0.max(r.monitor[2] + (CLEAR_RIGHT + 104.0) * s),
                    ScreenEdge::Top => r.p3.1 = r.p3.1.min(r.monitor[1] - (CLEAR_TOP + 56.0) * s),
                    ScreenEdge::Bottom => r.p3.1 = r.p3.1.max(r.monitor[3] + (CLEAR_BOTTOM + 56.0) * s),
                }
            }
            return;
        }
        let qx = self.px_to_gx(self.cur_x);
        let qz = self.py_to_gz(self.cur_y);
        self.scale = new_scale;
        let dx = self.px_to_gx(self.cur_x) - qx;
        let dz = self.py_to_gz(self.cur_y) - qz;
        self.root_x += dx;
        self.root_z += dz;
        self.target_x += dx;
        self.target_z += dz;
        self.hold_x += dx;
        self.hold_z += dz;
        self.action.hx += dx;
        self.action.hz += dz;
        if let Some(ref mut g) = self.grab {
            g.x += dx;
            g.z += dz;
        }
        if let Some(ref mut c) = self.circle_demo {
            c.x += dx;
            c.z += dz;
        }
        if let Some(ref mut r) = self.strike {
            r.hx += dx;
            r.hz += dz;
        }
        for f in self.feet.iter_mut().flatten() {
            f.x += dx;
            f.z += dz;
            if let Some(ref mut st) = f.step {
                st.x += dx;
                st.z += dz;
                if let Some(ref mut tx) = st.tx {
                    *tx += dx;
                }
                if let Some(ref mut tz) = st.tz {
                    *tz += dz;
                }
            }
        }
    }

    pub fn set_loading(&mut self, on: bool) {
        self.loading_flag = on;
        if !on {
            self.loading_demo_ms = 0.0;
        }
    }

    fn start_blend(&mut self, dur: f32) {
        self.blend = Some(BlendState {
            dur,
            t: 0.0,
            fresh: true,
        });
    }

    fn switch_action(&mut self, name: ClipId, blend_dur: f32, start_t: f32) {
        if self.action.name.is_shake() || self.action.name == ClipId::LieDown {
            let p = self.cur_vec[BLEND_ROOT_YAW_IDX] as f32;
            self.yaw = wrap_angle(self.yaw + p);
            self.aim_yaw = wrap_angle(self.aim_yaw + p);
            self.prev_vec[BLEND_ROOT_YAW_IDX] -= p as f64;
            self.cur_vec[BLEND_ROOT_YAW_IDX] = 0.0;
            self.yaw_v = 0.0;
        }
        self.action = MainAction {
            name,
            t: start_t,
            full: true,
            hx: self.action.hx,
            hz: self.action.hz,
            len: self.action.len,
            far: 0.0,
            v: 0.0,
            sum: 0.0,
        };
        self.start_blend(blend_dur);
    }

    fn start_dash(&mut self) {
        let d = (self.px_to_gx(self.cur_x) - self.root_x)
            .hypot(self.py_to_gz(self.cur_y) - self.root_z)
            - self.facts.reach;
        self.dash = Some(DashState {
            v: 0.0,
            max: clamp(d / DASH_TIME, 500.0, 9000.0),
        });
    }

    /// Break out of any stale modal-frozen action (e.g. `SpinFall`, mid-rotation `Purr360`/`LieDown`,
    /// or `Roll`) before `sync_cursor_silent` + `trigger`, so the baked yaw is aligned with `root`
    /// and explicit tray-menu demos are never ignored or hit by a post-bake `TOW_MAX` spike.
    pub fn clear_modal_frozen_action(&mut self, next_clip: ClipId) {
        if next_clip == ClipId::Wake
            && matches!(self.action.name, ClipId::Sleep | ClipId::LieDown)
        {
            return;
        }
        if self.action.name != ClipId::Idle {
            self.switch_action(ClipId::Idle, 0.14, 0.0);
            self.idle_phase = 0.0;
            self.gait = ClipId::Idle;
        }
    }

    /// Silently resync cursor, target, root, feet, anchor, spring, and clock after a modal UI pause
    /// (such as Win32 `TrackPopupMenu`) so the next `pointer_move` + `update` frame does not see a
    /// large synthetic cursor jump that cancels newly triggered demo actions or injects a velocity spike.
    pub fn sync_cursor_silent(&mut self, x: f32, y: f32, now_ms: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let x = clamp(x, self.bounds_min_x, self.bounds_max_x);
        let y = clamp(y, self.bounds_min_y, self.bounds_max_y);
        if now_ms.is_finite() {
            self.now_ms = self.now_ms.max(now_ms);
        }

        let gx = self.px_to_gx(x);
        let gz = self.py_to_gz(y);
        let new_root_x = gx - self.facts.reach * self.yaw.sin();
        let new_root_z = gz - self.facts.reach * self.yaw.cos();
        let drx = new_root_x - self.root_x;
        let drz = new_root_z - self.root_z;

        self.cur_x = x;
        self.cur_y = y;
        self.cur_t = Some(self.now_ms);
        self.cur_seen = true;
        self.anchor_px = x;
        self.anchor_py = y;
        self.target_x = gx;
        self.target_z = gz;
        self.root_x = new_root_x;
        self.root_z = new_root_z;
        self.vel_x = 0.0;
        self.vel_z = 0.0;
        self.yaw_v = 0.0;
        self.aim_yaw = self.yaw;
        self.turn_sign = 0.0;
        self.speed_sm = 0.0;
        self.gait = ClipId::Idle;
        self.walk_off_t = 0.0;
        self.run_on_t = 0.0;
        self.back_push = 0.0;
        self.sidestep_mode = false;
        self.sidestep_dir = 0.0;
        self.dash = None;
        self.dash_clicks = None;
        self.strike = None;
        self.strike_queue.clear();
        self.circle_demo = None;
        self.turn_target = None;
        self.retreat_phase = RetreatPhase::Active;
        self.retreat_route = None;
        self.return_route = None;
        self.hist.clear();
        self.shake.reset();
        self.shake_read = ShakeRead::default();
        self.hold_w = 0.0;
        self.hold_x = gx;
        self.hold_z = gz;
        self.pending_shake = None;
        self.action.hx = gx;
        self.action.hz = gz;
        self.last_out = None;
        if let Some(ref mut g) = self.grab {
            g.x += drx;
            g.z += drz;
        }

        self.spring.vx = 0.0;
        self.spring.vz = 0.0;
        self.spring.tx = 0.0;
        self.spring.tz = 0.0;
        self.spring.ax = 0.0;
        self.spring.az = 0.0;
        self.spring.tail_x = 0.0;
        self.spring.tail_v = 0.0;

        for f in self.feet.iter_mut().flatten() {
            f.x += drx;
            f.z += drz;
            f.bx += drx;
            f.bz += drz;
            if let Some(ref mut st) = f.step {
                st.x += drx;
                st.z += drz;
                if let Some(ref mut tx) = st.tx {
                    *tx += drx;
                }
                if let Some(ref mut tz) = st.tz {
                    *tz += drz;
                }
            }
        }
    }

    pub fn pointer_move(&mut self, x: f32, y: f32, t_ms: Option<f64>) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let mut m = t_ms.unwrap_or(self.now_ms);
        let x = clamp(x, self.bounds_min_x, self.bounds_max_x);
        let y = clamp(y, self.bounds_min_y, self.bounds_max_y);
        let step = (x - self.cur_x).hypot(y - self.cur_y);
        let dt_ms = match self.cur_t {
            Some(prev) => {
                if m < prev {
                    m = prev;
                }
                m - prev
            }
            None => 1e9,
        };
        let dpi = self.dpi_scale;
        let jumped = step > JUMP_PX * dpi && (dt_ms > 70.0 || !self.cur_seen);
        self.cur_x = x;
        self.cur_y = y;
        self.cur_t = Some(m);
        self.cur_seen = true;
        if self.retreat_phase != RetreatPhase::Active {
            return;
        }
        if jumped {
            self.start_dash();
            self.shake.reset();
            self.hist.clear();
        }
        self.hist.push(HistSample { x, y, t: m });
        if self.hist.len() > 400 {
            self.hist.drain(0..200);
        }
        if let Some(cd) = self.circle_demo {
            if (x - cd.px).hypot(y - cd.py) > 18.0 * dpi {
                self.circle_demo = None;
            }
        }
        if !(jumped || self.circle_demo.is_some()) && self.shake.add(x, y, m, dpi) {
            self.check_shake(m);
        }
    }

    fn check_shake(&mut self, t_ms: f64) {
        let q = self.shake.read(t_ms, self.dpi_scale);
        self.shake_read = q;
        if q.n >= 2 {
            self.last_shake_n_ms = t_ms;
        }
        if let Some(kind) = q.kind {
            if self.action.name == ClipId::SpinFall
                || self.grab.is_some()
                || !self.shake_armed
                || t_ms < self.hard_cool_ms
                || (kind == ShakeKind::Soft
                    && (self.shake_latched
                        || t_ms < self.soft_cool_ms
                        || self.action.name == ClipId::Purr360))
            {
                return;
            }
            self.pending_shake = Some(match kind {
                ShakeKind::Hard => ClipId::SpinFall,
                ShakeKind::Soft => ClipId::Purr360,
            });
            self.shake_armed = false;
        }
    }

    pub fn scroll(&mut self, dx: f32, dy: f32, t_ms: Option<f64>) {
        if self.retreat_phase != RetreatPhase::Active {
            return;
        }
        let p = if dy.abs() >= dx.abs() { dy } else { dx };
        if p == 0.0 || !p.is_finite() {
            return;
        }
        self.roll.d += clamp(p, -600.0, 600.0);
        self.roll.dir = p.signum();
        let base_t = match t_ms {
            Some(t) if t.is_finite() => t.min(self.now_ms + 100.0),
            _ => self.now_ms,
        };
        self.roll.until_ms = self.roll.until_ms.max(base_t + ROLL_QUIET as f64 * 1000.0);
    }

    pub fn press(&mut self, side: PawSide, x: Option<f32>, y: Option<f32>, t_ms: Option<f64>) {
        if let (Some(px), Some(py)) = (x, y) {
            self.pointer_move(px, py, t_ms);
        }
        if self.retreat_phase != RetreatPhase::Active {
            return;
        }
        self.circle_demo = None;
        self.pending_rest = None;
        self.quiet_t = 0.0;
        self.anchor_px = self.cur_x;
        self.anchor_py = self.cur_y;
        self.wake_slop = 0.0;

        if self.action.name == ClipId::SpinFall || self.grab.is_some_and(|g| g.on) {
            return;
        }
        if let Some(ref mut dc) = self.dash_clicks {
            dc.push(side);
            if dc.len() > 3 {
                dc.remove(0);
            }
            return;
        }
        if self.dash.is_some() {
            self.interrupt_rest(true);
            self.dash_clicks = Some(vec![side]);
            return;
        }
        self.enqueue_strike(side);
    }

    fn interrupt_rest(&mut self, fast: bool) {
        let name = self.action.name;
        if name == ClipId::Sit
            || name == ClipId::Loading
            || name == ClipId::Roll
            || (name == ClipId::LieDown && self.action.t < self.facts.sit_at + 0.12)
        {
            self.switch_action(ClipId::Idle, 0.17, 0.0);
            self.gait = ClipId::Idle;
            self.idle_phase = 0.0;
        } else if name == ClipId::Purr360 {
            self.switch_action(ClipId::Idle, 0.14, 0.0);
            self.gait = ClipId::Idle;
            self.idle_phase = 0.0;
        } else if name == ClipId::LieDown || name == ClipId::Sleep {
            self.switch_action(
                ClipId::Wake,
                if name == ClipId::Sleep { 0.05 } else { 0.12 },
                0.0,
            );
            self.action.full = !fast;
            if fast && !self.reduced_motion {
                self.wake_hop = 1.0;
            }
        } else if name == ClipId::Wake && fast && self.action.full {
            if self.action.t > self.facts.rise_at {
                self.switch_action(ClipId::Idle, 0.16, 0.0);
                self.gait = ClipId::Idle;
                self.idle_phase = 0.0;
            } else {
                self.action.full = false;
            }
        }
    }

    fn enqueue_strike(&mut self, side: PawSide) {
        if self.action.name == ClipId::Purr360 {
            self.switch_action(ClipId::Idle, 0.12, 0.0);
        }
        if self.action.name.is_rest()
            || matches!(self.action.name, ClipId::Wake | ClipId::Loading | ClipId::Roll)
        {
            self.switch_action(ClipId::Idle, 0.13, 0.0);
            self.idle_phase = 0.0;
            self.gait = ClipId::Idle;
        }
        if self.strike.is_none() {
            self.strike = Some(PawStrike {
                side,
                t: 0.0,
                hit: false,
                now: false,
                chained: false,
                hx: self.target_x,
                hz: self.target_z,
                mv: None,
                cx: 0.0,
                cz: 0.0,
            });
            self.strike_queue.clear();
        } else if self.strike_queue.len() < 3 {
            self.strike_queue.push(side);
        } else {
            self.strike_queue[2] = side;
        }
    }

    pub fn meow(&mut self, loud: f32) {
        if self.action.name == ClipId::SpinFall {
            return;
        }
        let loud = clamp(loud, 0.0, 1.0);
        self.quiet_t = 0.0;
        self.wake_slop = 0.0;
        self.anchor_px = self.cur_x;
        self.anchor_py = self.cur_y;
        self.events.push(ControllerEvent::Meow { loud });
        if matches!(self.action.name, ClipId::LieDown | ClipId::Sleep | ClipId::Wake) {
            self.switch_action(ClipId::Idle, 0.16, 0.0);
            self.idle_phase = 0.0;
            self.gait = ClipId::Idle;
        }
        if let Some(ref mut m) = self.meow {
            m.to = loud;
            if m.t > MEOW_DOWN {
                let p = meow_at(m.t);
                let mut lo = 0.05f32;
                let mut hi = MEOW_UP;
                for _ in 0..12 {
                    let mid = (lo + hi) * 0.5;
                    if meow_at(mid) < p {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                m.t = lo;
            } else if m.t > MEOW_UP {
                m.t = MEOW_UP;
            }
        } else {
            self.meow = Some(MeowOverlay {
                t: 0.0,
                clock: 0.0,
                loud,
                to: loud,
            });
        }
    }

    pub fn grab(&mut self, height: f32, dy: f32, until_ms: f64) -> bool {
        if self.retreat_phase != RetreatPhase::Active || self.action.name == ClipId::SpinFall {
            return false;
        }
        self.circle_demo = None;
        self.turn_target = None;
        self.pending_rest = None;
        self.dash_clicks = None;
        self.strike = None;
        self.strike_queue.clear();
        self.wake_slop = 0.0;
        if self.action.name != ClipId::Idle {
            self.switch_action(ClipId::Idle, 0.16, 0.0);
            self.idle_phase = 0.0;
            self.gait = ClipId::Idle;
        }
        let prev = self.grab;
        self.grab = Some(GrabState {
            on: true,
            g: prev.map_or(0.0, |p| p.g),
            h: height,
            dy,
            off: prev.map_or(0.0, |p| p.off),
            t: prev.map_or(0.0, |p| p.t),
            until_ms,
            x: 0.0,
            z: 0.0,
        });
        true
    }

    pub fn drop_grab(&mut self) {
        if let Some(ref mut g) = self.grab {
            g.on = false;
        }
    }

    /// Trigger any clip explicitly (matching the web playground buttons & tray test menu).
    pub fn trigger(&mut self, clip: ClipId) {
        if self.grab.is_some_and(|g| g.until_ms.is_finite()) {
            self.drop_grab();
        }
        if clip != ClipId::Loading {
            self.loading_demo_ms = 0.0;
        }
        if clip != ClipId::Roll {
            self.roll.demo_ms = -1e9;
            if self.roll.until_ms > self.now_ms {
                self.roll.until_ms = self.now_ms;
            }
        }
        self.circle_demo = None;
        self.dash = None;
        self.turn_target = None;
        self.pending_rest = None;

        let mark_still = |this: &mut Self| {
            this.quiet_t = 0.0;
            this.anchor_px = this.cur_x;
            this.anchor_py = this.cur_y;
            this.wake_slop = 24.0;
        };

        match clip {
            ClipId::PawLeft => {
                if self.action.name != ClipId::SpinFall {
                    self.enqueue_strike(PawSide::Left);
                    self.quiet_t = 0.0;
                }
                return;
            }
            ClipId::PawRight => {
                if self.action.name != ClipId::SpinFall {
                    self.enqueue_strike(PawSide::Right);
                    self.quiet_t = 0.0;
                }
                return;
            }
            ClipId::PawBoth => {
                if self.action.name != ClipId::SpinFall {
                    self.enqueue_strike(PawSide::Both);
                    self.quiet_t = 0.0;
                }
                return;
            }
            _ => {}
        }

        self.strike = None;
        self.strike_queue.clear();
        self.dash_clicks = None;

        match clip {
            ClipId::SpinFall | ClipId::Purr360 => {
                self.pending_shake = Some(clip);
                self.shake_armed = false;
                mark_still(self);
            }
            ClipId::Meow => {
                self.meow(1.0);
            }
            ClipId::Stretch => {
                mark_still(self);
                let until = self.now_ms + 2400.0;
                self.grab(0.0, 0.0, until);
            }
            ClipId::Roll => {
                self.roll.dir = 1.0;
                self.roll.rate = 1800.0;
                self.roll.demo_ms = self.now_ms + ROLL_DEMO as f64 * 1000.0;
                self.roll.until_ms = self.roll.demo_ms;
                mark_still(self);
            }
            ClipId::Loading => {
                self.loading_demo_ms = self.now_ms + 4000.0;
                mark_still(self);
            }
            ClipId::Walk | ClipId::Run => {
                self.interrupt_rest(true);
                if self.action.name == ClipId::SpinFall {
                    return;
                }
                let run = clip == ClipId::Run && !self.reduced_motion;
                let r = if run { 135.0 } else { 46.0 };
                let u = if run { 340.0 } else { 105.0 };
                let d_x = if self.bounds_max_x.is_finite() && self.bounds_min_x.is_finite() {
                    self.px_to_gx((self.bounds_min_x + self.bounds_max_x) * 0.5) - self.root_x
                } else {
                    1.0
                };
                let d_z = if self.bounds_max_y.is_finite() && self.bounds_min_y.is_finite() {
                    self.py_to_gz((self.bounds_min_y + self.bounds_max_y) * 0.5) - self.root_z
                } else {
                    0.0
                };
                let s = if d_x * self.yaw.cos() - d_z * self.yaw.sin() >= 0.0 {
                    1.0
                } else {
                    -1.0
                };
                self.circle_demo = Some(CircleDemo {
                    t: 0.0,
                    dur: TAU * r / u,
                    r,
                    s,
                    yaw: self.yaw,
                    x: self.px_to_gx(self.cur_x),
                    z: self.py_to_gz(self.cur_y),
                    px: self.cur_x,
                    py: self.cur_y,
                });
                mark_still(self);
            }
            c if c.is_rest() => {
                mark_still(self);
                let target_yaw = self.pick_rest_heading();
                if wrap_angle(target_yaw - self.yaw).abs() > 0.05 || self.action.name == ClipId::SpinFall {
                    if self.action.name != ClipId::Idle {
                        self.switch_action(ClipId::Idle, 0.16, 0.0);
                        self.idle_phase = 0.0;
                    }
                    self.gait = ClipId::Idle;
                    self.pending_rest = Some(c);
                    return;
                }
                self.enter_rest(c);
            }
            ClipId::Idle => {
                mark_still(self);
                self.switch_action(ClipId::Idle, 0.16, 0.0);
                self.idle_phase = 0.0;
                self.gait = ClipId::Idle;
            }
            other => {
                mark_still(self);
                self.switch_action(other, 0.32, 0.0);
                self.action.full = true;
            }
        }
    }

    fn enter_rest(&mut self, clip: ClipId) {
        self.pending_rest = None;
        self.quiet_t = if clip == ClipId::Sleep {
            SLEEP_AFTER
        } else {
            SIT_AFTER
        };
        self.switch_action(
            clip,
            if clip == ClipId::LieDown { 0.16 } else { 0.32 },
            0.0,
        );
    }

    fn cursor_velocity(&self) -> (f32, f32) {
        let t = &self.hist;
        if t.len() < 2 {
            return (0.0, 0.0);
        }
        let q = self.now_ms.max(t[t.len() - 1].t);
        let m = q - 50.0;
        let mut p = t.len() - 1;
        while p > 0 && t[p].t > m {
            p -= 1;
        }
        let mut j = (t[p].x, t[p].y);
        if t[p].t < m && p + 1 < t.len() {
            let d = t[p + 1];
            let span = (d.t - t[p].t).max(1.0);
            if span > 120.0 {
                j = (d.x, d.y);
            } else {
                let u = clamp(((m - t[p].t) / span) as f32, 0.0, 1.0);
                j = (mix(t[p].x, d.x, u), mix(t[p].y, d.y, u));
            }
        }
        let last = t[t.len() - 1];
        ((last.x - j.0) / 0.05, (last.y - j.1) / 0.05)
    }

    /// Choose appealing 3/4 camera-facing heading (`-1.35..-0.5 rad`) staying inside screen bounds (`S`).
    fn pick_rest_heading(&self) -> f32 {
        let t = wrap_angle(self.yaw);
        let q = -1.35f32;
        let m = -0.5f32;
        let reach = self.facts.reach;
        let penalty = |d: f32| -> f32 {
            let ux = self.gx_to_px(self.px_to_gx(self.cur_x) - reach * d.sin());
            let ky = self.gz_to_py(self.py_to_gz(self.cur_y) - reach * d.cos());
            let mut pen_x = 0.0f32;
            if self.bounds_min_x.is_finite() {
                pen_x = pen_x.max(20.0 - (ux - self.bounds_min_x) / self.scale);
            }
            if self.bounds_max_x.is_finite() {
                pen_x = pen_x.max((ux - self.bounds_max_x) / self.scale + 20.0);
            }
            let ok_y = (!self.bounds_min_y.is_finite() || ky > self.bounds_min_y + 60.0 * self.scale)
                && (!self.bounds_max_y.is_finite() || ky < self.bounds_max_y);
            0.06 * pen_x + if ok_y { 0.0 } else { 50.0 }
        };
        if t > q && t < m && penalty(t) == 0.0 {
            return t;
        }
        let mut best_ang = t;
        let mut best_cost = f32::INFINITY;
        for d in -20..=20 {
            let u = d as f32 * PI / 20.0;
            let cost = wrap_angle(u - t).abs()
                + 3.0 * wrap_angle(u - clamp(u, q + 0.25, m - 0.25)).abs()
                + penalty(u);
            if cost < best_cost {
                best_cost = cost;
                best_ang = u;
            }
        }
        best_ang
    }

    /// Single physics substep of tow-leash, dash, sidestep, and critically-damped yaw steering (`G`).
    fn step_motion(&mut self, dt: f32, qx: f32, qz: f32, mx: f32, mz: f32) {
        let reach = self.facts.reach;
        let jq = se_pow();
        let mut px = qx - self.root_x;
        let mut pz = qz - self.root_z;
        let mut u = px.hypot(pz).max(1e-6);
        let d_spd = mx.hypot(mz * jq);

        if !self.sidestep_mode
            && self.back_push > 7.0
            && d_spd > 110.0
            && self.hold_w == 0.0
            && self.turn_target.is_none()
        {
            self.sidestep_mode = true;
        }
        if self.sidestep_mode
            && (d_spd < 70.0
                || self.hold_w > 0.0
                || px * mx + pz * mz > 0.3 * reach * mx.hypot(mz))
        {
            self.sidestep_mode = false;
        }

        let lead = mix(LEAD_LO, LEAD_HI, smoothstep(150.0, 420.0, d_spd)) * (1.0 - self.hold_w);
        let mut kx = mx * lead;
        let mut kz = mz * lead;
        let kv = kx.hypot(kz);
        let max_lead = 1.6 * reach;
        if kv > max_lead {
            kx *= max_lead / kv;
            kz *= max_lead / kv;
        }
        let oax = px + kx;
        let oaz = pz + kz;

        if let Some(z) = self.turn_target {
            self.aim_yaw = wrap_angle(self.aim_yaw + clamp(wrap_angle(z.to - self.aim_yaw), -z.w * dt, z.w * dt));
        } else if self.sidestep_mode {
            self.aim_yaw = mx.atan2(mz);
        } else if self.hold_w < 0.3
            && oax.hypot(oaz) > mix(0.45, 0.2, smoothstep(150.0, 420.0, d_spd)) * reach
        {
            self.aim_yaw = oax.atan2(oaz);
        }

        let mut qa = wrap_angle(self.aim_yaw - self.yaw);
        if qa.abs() > 2.6 && self.turn_sign == 0.0 {
            self.turn_sign = if self.yaw.sin() > 0.0 { -1.0 } else { 1.0 };
        }
        if qa.abs() > 2.4 && self.turn_sign != 0.0 && qa.signum() != self.turn_sign {
            qa += TAU * self.turn_sign;
        } else {
            self.turn_sign = if qa.abs() > 0.6 { qa.signum() } else { 0.0 };
        }
        let sa = TURN_K * TURN_K * qa - 2.0 * TURN_K * self.yaw_v;
        self.yaw_v = clamp(self.yaw_v + sa * dt, -TURN_MAX, TURN_MAX);
        self.yaw = wrap_angle(self.yaw + self.yaw_v * dt);

        let rx0 = self.root_x;
        let rz0 = self.root_z;
        if self.turn_target.is_some() {
            let dx = qx - reach * self.yaw.sin() - self.root_x;
            let dz = qz - reach * self.yaw.cos() - self.root_z;
            let wa = (700.0 * dt / dx.hypot(dz).max(1.0)).min(1.0);
            self.root_x += dx * wa;
            self.root_z += dz * wa;
        } else if u > reach {
            let d = u - reach;
            let ba = if let Some(ref mut dash) = self.dash {
                dash.max = dash.max.max(d / 0.35);
                dash.v = (dash.v + dash.max / 0.07 * dt).min(dash.max).min(d / 0.055 + 40.0);
                let rem = (d - dash.v * dt).max(0.0);
                if rem < 5.0 {
                    self.dash = None;
                }
                rem
            } else {
                (d * (-dt / TOW).exp()).min(TOW_MAX)
            };
            self.root_x += px / u * (d - ba);
            self.root_z += pz / u * (d - ba);
        } else {
            self.dash = None;
        }

        if self.turn_target.is_none() && self.dash.is_none() {
            px = qx - self.root_x;
            pz = qz - self.root_z;
            u = px.hypot(pz).max(1e-6);
            let sy = self.yaw.sin();
            let cy = self.yaw.cos();
            let wa = if u < 0.45 * reach {
                1.0
            } else {
                smoothstep(-0.1, 0.7, (px * sy + pz * cy) / u)
            };
            let xx = px - reach * sy;
            let xz = pz - reach * cy;
            let na = xx.hypot(xz);
            let sa = BACK_SPEED
                * (na / xx.hypot(xz * jq).max(1.0))
                * wa
                * (1.0 - 0.92 * smoothstep(260.0, 700.0, d_spd))
                * (if u < reach + 0.5 { 1.0 } else { 0.4 })
                * (if self.sidestep_mode { 0.15 } else { 1.0 });
            let cq = smoothstep(4.0, 13.0, self.back_push) * (1.0 - smoothstep(95.0, 125.0, d_spd));
            let va = mx * sy + mz * cy;
            let sq = (1.0 - 0.85 * cq * smoothstep(4.0, 25.0, -va))
                * (na * (1.0 - (-dt / BACK_LAG).exp())).min(sa * dt);
            if na > 1e-6 {
                self.root_x += xx / na * sq;
                self.root_z += xz / na * sq;
            }
            if va < -4.0 {
                self.back_push = (self.back_push - va * dt * sy.hypot(cy * jq)).min(60.0);
                let ov = mx * cy - mz * sy;
                if if ov.abs() > 0.3 * d_spd { self.back_push < 10.0 } else { self.sidestep_dir == 0.0 } {
                    self.sidestep_dir = if ov.abs() > 0.3 * d_spd {
                        if ov > 0.0 { -1.0 } else { 1.0 }
                    } else if sy > 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                }
                let gv = (5.5 * cq * -va).min(430.0) * dt;
                self.root_x += cy * gv * self.sidestep_dir;
                self.root_z -= sy * gv * self.sidestep_dir;
            } else {
                self.back_push = (self.back_push - 40.0 * dt - va.max(0.0) * dt).max(0.0);
                if self.back_push == 0.0 {
                    self.sidestep_dir = 0.0;
                }
            }
        }
        self.vel_x = (self.root_x - rx0) / dt;
        self.vel_z = (self.root_z - rz0) / dt;
    }

    /// Match starting gait phase to current ground-locked feet (`m`).
    fn match_gait_phase(&self, clip: ClipId) -> f32 {
        let mut best_q = 0.0f32;
        let mut best_err = f32::INFINITY;
        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        for u in 0..24 {
            let phase = u as f32 / 24.0;
            let d = eval_clip(clip, phase, self.yaw);
            let mut err = 0.0f32;
            for (i, &id) in ALL_LEGS.iter().enumerate() {
                let Some(f) = self.feet[i] else {
                    return 0.0;
                };
                let vx = f.x - self.root_x;
                let vz = f.z - self.root_z;
                let local_z = vx * sy + vz * cy;
                let leg = d.leg(id);
                err += (local_z - leg.z).powi(2) + 2.0 * (f.y - leg.y).powi(2);
            }
            if err < best_err {
                best_err = err;
                best_q = phase;
            }
        }
        best_q
    }

    pub fn take_events(&mut self) -> Vec<ControllerEvent> {
        std::mem::take(&mut self.events)
    }

    /// Advance the entire 1:1 cat controller by `dt` seconds (`W`).
    pub fn update(&mut self, dt_raw: f32, now_ms_opt: Option<f64>) -> FrameOutput {
        let mut dt = clamp(dt_raw, 0.0, 0.05);
        self.now_ms = match now_ms_opt {
            Some(t) if t.is_finite() => t,
            _ => self.now_ms + dt as f64 * 1000.0,
        };
        if dt < 1e-4 {
            if let Some(last) = self.last_out {
                return last;
            }
            dt = 1e-4;
        }

        if self.retreat_phase == RetreatPhase::HiddenOffscreen {
            if let Some(last) = self.last_out {
                return last;
            }
            let mut pose = eval_clip(ClipId::Idle, 0.0, self.yaw);
            pose.root.yaw += self.yaw;
            let out = FrameOutput {
                pose,
                x: self.gx_to_px(self.root_x),
                y: self.gz_to_py(self.root_z),
                scale: self.scale,
                state: ClipId::Idle,
                hotspot: (self.cur_x, self.cur_y),
                away: 0.0,
            };
            self.last_out = Some(out);
            return out;
        }

        let route_active = matches!(
            self.retreat_phase,
            RetreatPhase::Retreating | RetreatPhase::Returning
        );

        let dpi = self.dpi_scale;
        let (mvx, mvy) = self.cursor_velocity();
        let cur_spd = mvx.hypot(mvy) / dpi;
        let cur_moved = (self.cur_x - self.anchor_px).hypot(self.cur_y - self.anchor_py) / dpi;
        self.quiet_t += dt;

        let wake_thresh = self.wake_slop.max(if matches!(self.action.name, ClipId::Sleep | ClipId::LieDown) {
            WAKE_PX
        } else if self.action.name.is_rest() {
            3.5
        } else {
            2.5
        });
        let moved = cur_moved > wake_thresh;

        if self.shake_read.n > 0 && self.now_ms - self.last_shake_n_ms > SHAKE_QUIET as f64 * 1000.0 {
            self.shake_read = ShakeRead::default();
        }
        if self.now_ms - self.last_shake_n_ms > SHAKE_QUIET as f64 * 1000.0
            && self.now_ms > self.hard_cool_ms
            && !self.action.name.is_shake()
        {
            self.shake_armed = true;
            self.shake_latched = false;
        }
        if let Some(g) = self.grab {
            self.quiet_t = 0.0;
            if self.now_ms > g.until_ms {
                self.drop_grab();
            }
        }

        if !route_active {
            if let Some(shake_clip) = self.pending_shake.take() {
                if !(shake_clip == ClipId::Purr360 && self.action.name == ClipId::SpinFall) {
                    self.strike = None;
                    self.strike_queue.clear();
                    self.dash_clicks = None;
                    self.turn_target = None;
                    self.circle_demo = None;
                    self.dash = None;
                    self.switch_action(shake_clip, 0.1, 0.0);
                    self.action.hx = if self.hold_w > 0.0 { self.hold_x } else { self.target_x };
                    self.action.hz = if self.hold_w > 0.0 { self.hold_z } else { self.target_z };
                    self.action.len = self.px_to_gx(if self.shake_read.len > 0.0 { self.shake_read.len } else { 40.0 });
                    if shake_clip == ClipId::Purr360 {
                        self.shake_armed = true;
                        self.action.far = 0.0;
                    }
                    self.shake_latched = true;
                }
            }
        } else {
            self.pending_shake = None;
        }

        let target_roll_rate = if self.now_ms < self.roll.demo_ms {
            1800.0
        } else {
            self.roll.d.abs() / dt
        };
        self.roll.rate += (target_roll_rate - self.roll.rate) * (1.0 - (-dt / 0.14).exp());
        self.roll.d = 0.0;
        let scrolling = !route_active && self.now_ms < self.roll.until_ms;

        if scrolling
            && self.action.name != ClipId::Roll
            && self.action.name != ClipId::SpinFall
            && self.strike.is_none()
            && self.dash_clicks.is_none()
            && self.grab.is_none()
        {
            self.circle_demo = None;
            self.turn_target = None;
            self.pending_rest = None;
            self.switch_action(ClipId::Roll, 0.15, 0.0);
            self.action.v = 0.0;
            self.action.sum = 0.0;
            let xa = 65.0 * PI / 180.0 * if self.yaw.sin() > 0.0 { 1.0 } else { -1.0 };
            if self.dash.is_none() && self.speed_sm < WALK_ON {
                self.turn_target = Some(TurnTarget {
                    to: xa,
                    w: 260.0 / self.facts.reach,
                });
            }
        }

        // Advance active action timer
        let want_load = !route_active && (self.loading_flag || self.now_ms < self.loading_demo_ms);
        let cur_name = self.action.name;
        let dur = if self.reduced_motion && cur_name.is_shake() {
            1.5
        } else {
            cur_name.duration()
        };
        match cur_name {
            ClipId::SpinFall => {
                self.action.t += dt / dur;
                self.quiet_t = 0.0;
                self.anchor_px = self.cur_x;
                self.anchor_py = self.cur_y;
                if self.action.t >= 1.0 {
                    self.switch_action(ClipId::Idle, 0.12, 0.0);
                    self.gait = ClipId::Idle;
                    self.idle_phase = 0.0;
                    self.hard_cool_ms = self.now_ms + SHAKE_COOLDOWN as f64 * 1000.0;
                    self.shake_armed = false;
                    if (self.px_to_gx(self.cur_x) - self.root_x)
                        .hypot(self.py_to_gz(self.cur_y) - self.root_z)
                        > self.facts.reach + 30.0
                    {
                        self.start_dash();
                    }
                }
            }
            ClipId::Purr360 => {
                self.action.t += dt / dur;
                self.quiet_t = 0.0;
                self.anchor_px = self.cur_x;
                self.anchor_py = self.cur_y;
                let dist_away = (self.px_to_gx(self.cur_x) - self.action.hx)
                    .hypot(self.py_to_gz(self.cur_y) - self.action.hz);
                self.action.far = if dist_away > 80.0f32.max(self.action.len * 1.2) {
                    self.action.far + dt
                } else {
                    0.0
                };
                let left_early = self.action.far > 0.14;
                if self.action.t >= 1.0 || left_early {
                    self.switch_action(ClipId::Idle, if left_early { 0.14 } else { 0.1 }, 0.0);
                    self.gait = ClipId::Idle;
                    self.idle_phase = 0.0;
                    self.soft_cool_ms = self.now_ms + SHAKE_COOLDOWN as f64 * 1000.0;
                }
            }
            ClipId::Wake => {
                let fast = !self.action.full;
                let d_eff = if fast {
                    FAST_WAKE / self.facts.rise_at
                } else {
                    dur
                };
                self.action.t += dt / d_eff;
                if self.action.full
                    && (cur_moved > RUN_WAKE_PX.max(self.wake_slop)
                        || (cur_spd > 260.0 && cur_moved > self.wake_slop + 8.0))
                {
                    self.interrupt_rest(true);
                }
                let done = if !self.action.full {
                    self.action.t >= self.facts.rise_at
                } else {
                    self.action.t >= 1.0
                };
                if done {
                    let was_fast = !self.action.full;
                    self.switch_action(ClipId::Idle, if was_fast { 0.18 } else { 0.05 }, 0.0);
                    self.gait = ClipId::Idle;
                    self.idle_phase = 0.0;
                    self.quiet_t = 0.0;
                    self.anchor_px = self.cur_x;
                    self.anchor_py = self.cur_y;
                    self.wake_slop = 0.0;
                }
            }
            c if c.is_rest() => {
                self.action.t += dt / dur;
                if moved || (want_load && self.strike.is_none()) {
                    self.interrupt_rest(cur_moved > RUN_WAKE_PX || cur_spd > 260.0 || want_load);
                } else if c == ClipId::LieDown && self.action.t >= 1.0 {
                    self.switch_action(ClipId::Sleep, 0.05, 0.0);
                } else if c == ClipId::Sit && self.quiet_t > SLEEP_AFTER {
                    self.switch_action(ClipId::LieDown, 0.12, self.facts.sit_at);
                }
            }
            ClipId::Loading => {
                self.action.t += dt / dur;
            }
            ClipId::Roll => {
                self.quiet_t = 0.0;
                let uq = if scrolling {
                    self.roll.dir
                        * mix(
                            ROLL_RATE_LO,
                            ROLL_RATE_HI,
                            smoothstep(ROLL_PX_LO, ROLL_PX_HI, self.roll.rate),
                        )
                } else {
                    let dir = if self.action.v == 0.0 { 1.0 } else { self.action.v.signum() };
                    dir * self.action.v.abs().max(ROLL_FINISH)
                };
                self.action.v += (uq - self.action.v) * (1.0 - (-dt / 0.07).exp());
                let pa = self.action.t - ROLL_UP;
                self.action.t += self.action.v * dt;
                self.action.sum += self.action.v.abs() * dt;
                let cq = self.action.t - ROLL_UP;
                let crossed = pa.floor() != cq.floor() || self.reduced_motion;
                if !scrolling && crossed && (self.action.sum > 0.6 || self.reduced_motion) {
                    if !self.reduced_motion {
                        self.action.t = ROLL_UP;
                    }
                    self.switch_action(ClipId::Idle, 0.26, 0.0);
                    self.gait = ClipId::Idle;
                    self.idle_phase = 0.0;
                    self.anchor_px = self.cur_x;
                    self.anchor_py = self.cur_y;
                    self.wake_slop = 0.0;
                }
            }
            _ => {}
        }

        if moved && self.action.name != ClipId::Wake {
            self.quiet_t = 0.0;
            self.anchor_px = self.cur_x;
            self.anchor_py = self.cur_y;
            self.wake_slop = 0.0;
            if self.turn_target.is_some() && cur_moved > 0.0 {
                self.turn_target = None;
            }
        }
        if route_active
            || self.strike.is_some()
            || self.dash.is_some()
            || self.circle_demo.is_some()
        {
            self.quiet_t = self.quiet_t.min(0.05);
        }

        let hold_active = !route_active
            && self.grab.is_none()
            && self.shake_read.n >= 2
            && !self.action.name.is_shake()
            && self.circle_demo.is_none();

        if let Some(ref mut g) = self.grab {
            let target_off = if g.on { g.dy } else { 0.0 };
            g.off += (target_off - g.off) * (1.0 - (-dt / 0.06).exp());
        }
        let grab_off = self.grab.map_or(0.0, |g| g.off);
        let qx = self.px_to_gx(self.cur_x);
        let qz = self.py_to_gz(self.cur_y + grab_off);
        let mut s_vx = mvx / self.scale;
        let mut s_vz = mvy / (self.scale * SE);
        let mut rax = qx;
        let mut raz = qz;

        if hold_active {
            let hx = self.px_to_gx(self.shake_read.x);
            let hz = self.py_to_gz(self.shake_read.y);
            if self.hold_w < 0.02 {
                self.hold_x = hx;
                self.hold_z = hz;
            }
            let a = 1.0 - (-dt / 0.1).exp();
            self.hold_x += (hx - self.hold_x) * a;
            self.hold_z += (hz - self.hold_z) * a;
            if (qx - self.hold_x).hypot(qz - self.hold_z) > self.px_to_gx(self.shake_read.len) * 1.25 + 40.0 {
                self.shake_read = ShakeRead::default();
            }
        }
        let hold_target = if hold_active { 1.0 } else { 0.0 };
        self.hold_w += (hold_target - self.hold_w) * (1.0 - (-dt / 0.05).exp());
        if self.hold_w < 0.003 {
            self.hold_w = 0.0;
        }
        if self.hold_w > 0.0 {
            rax = mix(rax, self.hold_x, self.hold_w);
            raz = mix(raz, self.hold_z, self.hold_w);
            s_vx *= 1.0 - self.hold_w;
            s_vz *= 1.0 - self.hold_w;
        }
        if self.action.name == ClipId::Purr360 {
            rax = self.action.hx;
            raz = self.action.hz;
            s_vx = 0.0;
            s_vz = 0.0;
        }
        if let Some(ref mut cd) = self.circle_demo {
            cd.t += dt;
            let xa = (cd.t / cd.dur).min(1.0);
            let uq = (xa - (TAU * xa).sin() / TAU * 0.35) * TAU;
            let cx = cd.x + cd.s * cd.r * cd.yaw.cos();
            let cz = cd.z - cd.s * cd.r * cd.yaw.sin();
            let nq = cd.yaw - cd.s * PI * 0.5;
            let rv = nq + cd.s * uq;
            let kx = cx + cd.r * rv.sin();
            let kz = cz + cd.r * rv.cos();
            s_vx = (kx - self.target_x) / dt;
            s_vz = (kz - self.target_z) / dt;
            rax = kx;
            raz = kz;
            if xa >= 1.0 {
                self.circle_demo = None;
            }
        }
        if self.retreat_phase == RetreatPhase::Retreating {
            if let Some(ref mut r) = self.retreat_route {
                r.t += dt;
                let s = (r.t / r.dur.max(0.01)).min(1.0);
                let u = retreat_progress(s);
                let pt = eval_cubic_bezier(r.p0, r.p1, r.p2, r.p3, u);
                let kx = self.px_to_gx(pt.0);
                let kz = self.py_to_gz(pt.1);
                s_vx = (kx - self.target_x) / dt;
                s_vz = (kz - self.target_z) / dt;
                rax = kx;
                raz = kz;
            }
        } else if self.retreat_phase == RetreatPhase::Returning {
            if let Some(ref mut ret) = self.return_route {
                ret.t += dt;
                // Smoothly chase sudden cursor teleports so the cat never snaps in a single frame
                let gx = self.cur_x - ret.goal.0;
                let gy = self.cur_y - ret.goal.1;
                let gd = gx.hypot(gy);
                let max_goal_step = (2200.0 * self.scale.max(0.5)) * dt;
                if gd <= max_goal_step || gd < 1e-4 {
                    ret.goal = (self.cur_x, self.cur_y);
                } else {
                    let f = max_goal_step / gd;
                    ret.goal.0 += gx * f;
                    ret.goal.1 += gy * f;
                }
                let s = (ret.t / ret.dur.max(0.01)).min(1.0);
                let u = if ret.from_offscreen {
                    1.0 - (1.0 - s).powf(1.55)
                } else {
                    smoothstep(0.0, 1.0, s)
                };
                let end = ret.goal;
                let dx = end.0 - ret.start.0;
                let dy = end.1 - ret.start.1;
                let d = dx.hypot(dy).max(1.0);
                let nx = -dy / d;
                let ny = dx / d;
                let bow = ret.arc_amp * d.min(500.0 * self.scale) * (PI * u).sin();
                let px = mix(ret.start.0, end.0, u) + nx * bow;
                let py = mix(ret.start.1, end.1, u) + ny * bow;
                let kx = self.px_to_gx(px);
                let kz = self.py_to_gz(py);
                s_vx = (kx - self.target_x) / dt;
                s_vz = (kz - self.target_z) / dt;
                rax = kx;
                raz = kz;
            }
        }

        if self.pending_rest.is_some() && (moved || self.action.name != ClipId::Idle || route_active) {
            self.pending_rest = None;
        }
        if let Some(rest_clip) = self.pending_rest {
            if self.turn_target.is_none()
                && (qx - self.root_x - self.facts.reach * self.yaw.sin())
                    .hypot(qz - self.root_z - self.facts.reach * self.yaw.cos())
                    < 6.0
            {
                let target_yaw = self.pick_rest_heading();
                if wrap_angle(target_yaw - self.yaw).abs() > 0.05 {
                    self.turn_target = Some(TurnTarget {
                        to: target_yaw,
                        w: 150.0 / self.facts.reach,
                    });
                } else {
                    self.enter_rest(rest_clip);
                }
            }
        }

        let calm_idle = !route_active
            && self.action.name == ClipId::Idle
            && self.grab.is_none()
            && self.strike.is_none()
            && self.dash.is_none()
            && self.hold_w == 0.0
            && self.gait == ClipId::Idle
            && self.pending_rest.is_none();

        if calm_idle
            && self.turn_target.is_none()
            && !self.action.name.is_shake()
            && self.quiet_t > if want_load { 0.2 } else { FACE_AFTER }
        {
            let target_yaw = self.pick_rest_heading();
            if wrap_angle(target_yaw - self.yaw).abs() > 0.25 {
                self.turn_target = Some(TurnTarget {
                    to: target_yaw,
                    w: 95.0 / self.facts.reach,
                });
            }
        }
        if calm_idle
            && self.turn_target.is_none()
            && self.meow.is_some_and(|m| m.t < 0.5)
            && self.yaw.cos() < 0.45
        {
            let target_yaw = self.pick_rest_heading();
            self.turn_target = Some(TurnTarget {
                to: target_yaw,
                w: 330.0 / self.facts.reach,
            });
        }
        if let Some(zt) = self.turn_target {
            if wrap_angle(zt.to - self.yaw).abs() < 0.03 || self.strike.is_some() {
                self.turn_target = None;
            }
        }
        if self.action.name == ClipId::SpinFall && self.action.t > 0.05 && self.action.t < 0.4 {
            let k = (dt / (0.4 - self.action.t) / ClipId::SpinFall.duration()).min(1.0);
            self.yaw = wrap_angle(self.yaw + wrap_angle(DEFAULT_HEADING - self.yaw) * k);
            self.aim_yaw = self.yaw;
        }

        // Sub-stepped root motion (`G`)
        if self.action.name != ClipId::SpinFall
            && !self.action.name.is_rest()
            && !(self.action.name == ClipId::Wake && self.action.full)
        {
            let sub = ((dt / 0.006).ceil() as usize).max(1);
            let sub_dt = dt / sub as f32;
            let mut sum_vx = 0.0f32;
            let mut sum_vz = 0.0f32;
            let cx0 = self.target_x;
            let cz0 = self.target_z;
            for step_i in 1..=sub {
                let u = step_i as f32 / sub as f32;
                self.step_motion(sub_dt, mix(cx0, rax, u), mix(cz0, raz, u), s_vx, s_vz);
                sum_vx += self.vel_x / sub as f32;
                sum_vz += self.vel_z / sub as f32;
            }
            self.vel_x = sum_vx;
            self.vel_z = sum_vz;
        } else {
            self.vel_x = 0.0;
            self.vel_z = 0.0;
            self.yaw_v *= (-dt / 0.05).exp();
        }
        self.target_x = rax;
        self.target_z = raz;

        // Check off-screen retreat / return route completion right after root integration
        if self.retreat_phase == RetreatPhase::Retreating {
            if let Some(r) = self.retreat_route {
                let rx_px = self.gx_to_px(self.root_x);
                let ry_px = self.gz_to_py(self.root_z);
                if is_root_past_edge(rx_px, ry_px, r.monitor, r.edge, self.scale)
                    || r.t >= r.dur + 0.65
                {
                    self.retreat_route = None;
                    self.retreat_phase = RetreatPhase::HiddenOffscreen;
                }
            }
        } else if self.retreat_phase == RetreatPhase::Returning {
            if let Some(ret) = self.return_route {
                let s = (ret.t / ret.dur.max(0.01)).min(1.0);
                let paw_dist = (self.gx_to_px(self.root_x + self.facts.reach * self.yaw.sin())
                    - self.cur_x)
                    .hypot(
                        self.gz_to_py(self.root_z + self.facts.reach * self.yaw.cos())
                            - self.cur_y,
                    );
                if s >= 1.0 || (paw_dist < 26.0 * self.scale && (s >= 0.35 || !ret.from_offscreen))
                {
                    self.return_route = None;
                    self.retreat_phase = RetreatPhase::Active;
                    self.quiet_t = 0.0;
                    self.anchor_px = self.cur_x;
                    self.anchor_py = self.cur_y;
                    self.wake_slop = 0.0;
                    self.hist.clear();
                    self.shake.reset();
                    if paw_dist > 140.0 * self.scale {
                        self.start_dash();
                    }
                }
            }
        }

        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        let wa_f = sy.hypot(cy * 0.72);
        let fwd_v = self.vel_x * sy + self.vel_z * cy;
        let lat_v = self.vel_x * cy - self.vel_z * sy;
        let spd_raw = self.vel_x.hypot(self.vel_z);
        self.speed_sm += (fwd_v.hypot(0.45 * lat_v) - self.speed_sm) * (1.0 - (-dt / 0.045).exp());

        if let Some(ref dc) = self.dash_clicks {
            let rem = (qx - self.root_x).hypot(qz - self.root_z) - self.facts.reach;
            let eta = self.dash.map_or(0.0, |d| rem / d.v.max(1.0));
            if self.dash.is_none() || eta < 0.07 {
                let queued = dc.clone();
                self.dash_clicks = None;
                for side in queued {
                    self.enqueue_strike(side);
                }
            }
        }

        // Gait state transitions (Idle <-> Walk <-> Run)
        let eff_spd = self.speed_sm * wa_f;
        if self.action.name == ClipId::Idle {
            let prev_gait = self.gait;
            if self.grab.is_some() && self.gait == ClipId::Run {
                self.gait = ClipId::Walk;
            }
            self.walk_off_t = if eff_spd < WALK_OFF { self.walk_off_t + dt } else { 0.0 };
            if self.reduced_motion {
                if eff_spd > WALK_ON {
                    self.gait = ClipId::Walk;
                } else if self.walk_off_t > 0.05 {
                    self.gait = ClipId::Idle;
                }
            } else if self.gait == ClipId::Run {
                if eff_spd < RUN_OFF {
                    self.gait = if eff_spd < WALK_ON {
                        ClipId::Idle
                    } else {
                        ClipId::Walk
                    };
                }
            } else if eff_spd > RUN_ON && self.grab.is_none() {
                self.run_on_t += dt;
                if self.run_on_t > 0.07 * (1.0 - smoothstep(190.0, 290.0, eff_spd)) {
                    self.gait = ClipId::Run;
                }
            } else if self.gait == ClipId::Walk {
                if self.walk_off_t > 0.05 {
                    self.gait = ClipId::Idle;
                }
            } else if eff_spd > WALK_ON && self.turn_target.is_none() {
                self.gait = ClipId::Walk;
            }
            if eff_spd <= RUN_ON {
                self.run_on_t = 0.0;
            }
            if self.gait != prev_gait {
                if self.gait == ClipId::Idle {
                    self.idle_phase = 0.0;
                    self.start_blend(0.17);
                } else {
                    self.gait_phase = self.match_gait_phase(self.gait);
                    self.start_blend(if prev_gait == ClipId::Idle { 0.13 } else { 0.11 });
                }
            }
            if self.gait == ClipId::Idle {
                self.idle_phase += dt / ClipId::Idle.duration();
            }
        }

        // Stride-locked cadence & stride stretching
        let mut stride_stretch = 1.0f32;
        self.overdrive = 0.0;
        let mut air_boost = 0.0f32;
        if self.action.name == ClipId::Idle && self.gait != ClipId::Idle {
            let gf = if self.gait == ClipId::Run {
                &self.facts.run
            } else {
                &self.facts.walk
            };
            let max_rate = if self.gait == ClipId::Run { RUN_RATE } else { WALK_RATE };
            let ease = if self.gait == ClipId::Run { EASE_RUN } else { EASE_WALK };
            let max_stretch = mix(STRETCH_LO, STRETCH_HI, cy.powi(4));
            stride_stretch = clamp(self.speed_sm / (gf.stride * ease), 1.0, max_stretch);
            let mut rate = if fwd_v.abs() > 0.4 * spd_raw { fwd_v } else { 0.0 }
                / (gf.stride * stride_stretch);
            let cap_r = max_rate * 1.02;
            self.overdrive = if self.gait == ClipId::Run || self.reduced_motion {
                smoothstep(1.0, 1.25, rate.abs() / cap_r)
            } else {
                0.0
            };
            if self.gait == ClipId::Run && self.overdrive > 0.0 {
                let nq = clamp(rate.abs() / cap_r, 1.0, 4.0);
                let rv = gf.air_at(self.gait_phase);
                rate = rate.signum()
                    * if rv >= 0.0 {
                        mix(cap_r, 2.7, smoothstep(1.0, 2.0, nq))
                    } else {
                        cap_r * mix(1.0, 1.45, smoothstep(1.0, 2.0, nq))
                    };
                if rv >= 0.0 {
                    air_boost = (PI * rv).sin() * 9.0 * smoothstep(1.0, 2.4, nq);
                }
            } else {
                rate = clamp(rate, -cap_r, cap_r);
            }
            if self.gait == ClipId::Run && rate.abs() < 1.6 {
                rate = if rate < -0.3 { rate } else { 1.6 };
            }
            self.gait_phase = frac(self.gait_phase + rate * dt);
        }
        self.air_hop += (air_boost - self.air_hop) * (1.0 - (-dt / 0.03).exp());

        // Idle -> Loading / Sit auto-progression
        if self.action.name == ClipId::Idle
            && self.strike.is_none()
            && self.dash_clicks.is_none()
            && self.dash.is_none()
            && self.circle_demo.is_none()
            && self.turn_target.is_none()
            && self.hold_w == 0.0
            && self.gait == ClipId::Idle
            && self.pending_rest.is_none()
            && (calm_idle || self.reduced_motion)
        {
            if want_load {
                if self.quiet_t > 0.22 {
                    self.switch_action(ClipId::Loading, 0.3, 0.0);
                }
            } else if self.quiet_t > SIT_AFTER {
                self.switch_action(ClipId::Sit, 0.34, 0.0);
            }
        }
        if self.action.name == ClipId::Loading {
            if moved {
                self.switch_action(ClipId::Idle, 0.16, 0.0);
                self.gait = ClipId::Idle;
                self.idle_phase = 0.0;
            } else if !want_load {
                let phase = self.action.t % 1.0;
                self.switch_action(ClipId::Sit, 0.2, phase);
                self.quiet_t = self.quiet_t.max(SIT_AFTER);
            }
        }

        // Evaluate base pose
        let sq_name = self.action.name;
        let mut pose = if sq_name == ClipId::Idle {
            if self.gait == ClipId::Idle {
                eval_clip(
                    ClipId::Idle,
                    if self.reduced_motion { 0.0 } else { frac(self.idle_phase) },
                    self.yaw,
                )
            } else if self.reduced_motion && self.overdrive > 0.0 {
                eval_clip(ClipId::Idle, 0.0, self.yaw)
            } else {
                let mut p = eval_clip(self.gait, self.gait_phase, self.yaw);
                if stride_stretch > 1.0 {
                    let gf = if self.gait == ClipId::Run {
                        &self.facts.run
                    } else {
                        &self.facts.walk
                    };
                    for (i, &id) in ALL_LEGS.iter().enumerate() {
                        let leg = p.leg_mut(id);
                        leg.z = gf.mid_z[i] + (leg.z - gf.mid_z[i]) * stride_stretch;
                    }
                }
                p
            }
        } else if self.reduced_motion && sq_name == ClipId::Roll {
            eval_clip(ClipId::Roll, 0.86, self.yaw)
        } else if self.reduced_motion && sq_name.is_shake() {
            let mut p = eval_clip(
                sq_name,
                if sq_name == ClipId::SpinFall { 0.74 } else { 0.5 },
                self.yaw,
            );
            if sq_name == ClipId::Purr360 {
                p.root.yaw = 0.0;
            }
            p
        } else {
            let q = if sq_name.looping() {
                frac(self.action.t)
            } else {
                self.action.t.min(1.0)
            };
            eval_clip(sq_name, q, self.yaw)
        };

        // Overlay active paw strike (`T`)
        if self.strike.is_some() {
            self.apply_strike_overlay(&mut pose, dt);
        }

        // Overlay active drag/grab stretch (`kA`)
        if let Some(mut g) = self.grab {
            let near = self.dash.is_none()
                && (qx - self.root_x).hypot(qz - self.root_z) < self.facts.reach + 34.0;
            g.t += dt;
            let want = if g.on && near && sq_name == ClipId::Idle { 1.0 } else { 0.0 };
            g.g += (want - g.g) * (1.0 - (-dt / 0.075).exp());
            if sq_name == ClipId::SpinFall || (!g.on && g.g < 0.01) {
                self.grab = None;
            } else {
                let uq = stretch_at(
                    if self.reduced_motion {
                        0.0
                    } else {
                        frac(g.t / ClipId::Stretch.duration())
                    },
                    g.h,
                );
                let pa = g.g;
                pose.pelvis.x = mix(pose.pelvis.x, uq.pelvis.x, pa * 0.85);
                pose.pelvis.y = mix(pose.pelvis.y, uq.pelvis.y, pa * 0.85);
                pose.pelvis.z = mix(pose.pelvis.z, uq.pelvis.z, pa * 0.85);
                pose.pelvis.roll = mix(pose.pelvis.roll, uq.pelvis.roll, pa * 0.85);

                pose.chest.x = mix(pose.chest.x, uq.chest.x, pa * 0.9);
                pose.chest.y = mix(pose.chest.y, uq.chest.y, pa * 0.9);
                pose.chest.z = mix(pose.chest.z, uq.chest.z, pa * 0.9);
                pose.chest.roll = mix(pose.chest.roll, uq.chest.roll, pa * 0.9);

                pose.head.x = mix(pose.head.x, uq.head.x, pa * 0.9);
                pose.head.y = mix(pose.head.y, uq.head.y, pa * 0.9);
                pose.head.z = mix(pose.head.z, uq.head.z, pa * 0.9);
                pose.head.yaw = mix(pose.head.yaw, uq.head.yaw, pa * 0.9);
                pose.head.pitch = mix(pose.head.pitch, uq.head.pitch, pa * 0.9);
                pose.head.roll = mix(pose.head.roll, uq.head.roll, pa * 0.9);

                pose.ear_l.pitch = mix(pose.ear_l.pitch, uq.ear_l.pitch, pa);
                pose.ear_l.splay = mix(pose.ear_l.splay, uq.ear_l.splay, pa);
                pose.ear_r.pitch = mix(pose.ear_r.pitch, uq.ear_r.pitch, pa);
                pose.ear_r.splay = mix(pose.ear_r.splay, uq.ear_r.splay, pa);

                pose.tail.lift = mix(pose.tail.lift, uq.tail.lift, pa * 0.9);
                pose.tail.side = mix(pose.tail.side, uq.tail.side, pa * 0.9);
                pose.tail.curl_up = mix(pose.tail.curl_up, uq.tail.curl_up, pa * 0.9);
                pose.tail.curl_side = mix(pose.tail.curl_side, uq.tail.curl_side, pa * 0.9);
                pose.tail.wave = mix(pose.tail.wave, uq.tail.wave, pa * 0.9);
                pose.tail.phase = mix(pose.tail.phase, uq.tail.phase, pa * 0.9);
                pose.tail.ground = mix(pose.tail.ground, uq.tail.ground, pa * 0.9);

                pose.leg_bl.z += -5.0 * pa;
                pose.leg_br.z += -5.0 * pa;

                for id in [LegId::FL, LegId::FR] {
                    let l_cur = pose.leg_mut(id);
                    let l_uq = uq.leg(id);
                    l_cur.x = mix(l_cur.x, l_uq.x, pa);
                    l_cur.y = mix(l_cur.y, l_uq.y, pa);
                    l_cur.z = mix(l_cur.z, l_uq.z, pa);
                    l_cur.curl = mix(l_cur.curl, l_uq.curl, pa);
                }
                self.grab = Some(g);
            }
        }

        // Overlay additive meow (`sq`)
        if let Some(mut m) = self.meow {
            m.t += dt / ClipId::Meow.duration();
            m.clock += dt;
            m.loud += (m.to - m.loud) * (1.0 - (-dt / 0.05).exp());
            self.quiet_t = self.quiet_t.min(0.1);
            if m.t >= 1.0 || sq_name == ClipId::SpinFall {
                self.meow = None;
            } else {
                apply_scream(
                    &mut pose,
                    meow_at(m.t),
                    m.loud,
                    if self.reduced_motion { 0.0 } else { m.clock },
                );
                self.meow = Some(m);
            }
        }

        let active_paws: &[LegId] = if let Some(r) = self.strike {
            r.side.legs()
        } else if self.grab.is_some_and(|g| g.g > 0.02) {
            PawSide::Both.legs()
        } else {
            &[]
        };

        // Quintic C2 velocity-matching pose blend (`zq`)
        pose.write_blend_vec(&mut self.work_vec);
        if let Some(ref mut bl) = self.blend {
            if bl.fresh {
                bl.fresh = false;
                for pa in 0..BLEND_DIM {
                    let mut cq = self.cur_vec[pa] - self.work_vec[pa];
                    let mut dq = self.cur_vec[pa] - self.prev_vec[pa];
                    if Pose::blend_is_angle(pa) {
                        cq = wrap_angle(cq as f32) as f64;
                        dq = wrap_angle(dq as f32) as f64;
                    }
                    dq /= self.last_dt as f64;
                    let nq = 3.0 * cq.abs() / bl.dur as f64;
                    self.diff_vec[pa] = cq;
                    self.vel_vec[pa] = if dq * cq > 0.0 {
                        dq.signum() * dq.abs().min(nq * 0.5)
                    } else {
                        dq.signum() * dq.abs().min(nq)
                    };
                }
            }
            bl.t += dt;
            let x_c = quintic_decay(bl.dur, bl.t);
            let t_c = quintic_decay(bl.dur * 1.6, bl.t);
            for pa in 0..BLEND_DIM {
                let c = if Pose::blend_is_tail(pa) { t_c } else { x_c };
                self.work_vec[pa] += self.diff_vec[pa] * c.0 + self.vel_vec[pa] * c.1;
            }
            pose.apply_blend_vec(&self.work_vec);
            pose.fx.zzz = clamp(pose.fx.zzz, 0.0, 1.0);
            pose.fx.hearts = clamp(pose.fx.hearts, 0.0, 1.0);
            pose.fx.stars = clamp(pose.fx.stars, 0.0, 1.0);
            pose.fx.impact_l = clamp(pose.fx.impact_l, 0.0, 1.0);
            pose.fx.impact_r = clamp(pose.fx.impact_r, 0.0, 1.0);
            pose.fx.purr = clamp(pose.fx.purr, 0.0, 1.0);
            pose.fx.meow = clamp(pose.fx.meow, 0.0, 1.0);
            pose.fx.loud = clamp(pose.fx.loud, 0.0, 1.0);
            pose.eyes.open = clamp(pose.eyes.open, 0.0, 1.0);
            pose.eyes.happy = clamp(pose.eyes.happy, 0.0, 1.0);
            pose.eyes.dizzy = clamp(pose.eyes.dizzy, 0.0, 1.0);
            let no_roll = pose.root.roll == 0.0;
            for id in ALL_LEGS {
                let leg = pose.leg_mut(id);
                leg.curl = clamp(leg.curl, 0.0, 1.0);
                if no_roll {
                    leg.y = leg.y.max(0.0);
                }
            }
            if bl.t >= bl.dur * 1.6 {
                self.blend = None;
            }
        }
        self.prev_vec = self.cur_vec;
        self.cur_vec = self.work_vec;
        self.last_dt = dt;

        // Continuous fx/eyes/spinner phases
        self.fx_phase = if matches!(sq_name, ClipId::Sleep | ClipId::SpinFall | ClipId::Purr360) {
            pose.fx.phase
        } else {
            frac(self.fx_phase + dt * 0.35)
        };
        pose.fx.phase = self.fx_phase;
        if sq_name == ClipId::SpinFall {
            self.dizzy_phase = pose.eyes.phase;
        } else {
            pose.eyes.phase = self.dizzy_phase;
        }
        let spin_target = if want_load { 1.0 } else { 0.0 };
        self.spin_blend += (spin_target - self.spin_blend) * (1.0 - (-dt / 0.06).exp());
        if self.spin_blend < 0.004 {
            self.spin_blend = 0.0;
            self.spin_clock = 0.0;
        } else {
            self.spin_clock += dt * self.facts.spin_rate;
        }
        pose.spinner.alpha = (self.spin_blend * 1.02).min(1.0);
        pose.spinner.phase = frac(self.facts.spin0 + self.spin_clock);

        // 2nd-order inertia follow-through & cursor gaze (`MA`)
        let (look_gx, look_gz) = if route_active { (rax, raz) } else { (qx, qz) };
        self.apply_follow_through(&mut pose, dt, s_vx, s_vz, look_gx, look_gz);

        // Turn & wake hop lift
        self.wake_hop = (self.wake_hop - dt / 0.3).max(0.0);
        let turn_hop = if self.reduced_motion {
            0.0
        } else {
            4.5 * smoothstep(9.0, 15.0, self.yaw_v.abs()) * if sq_name == ClipId::Idle { 1.0 } else { 0.0 }
        };
        let extra_y = if self.reduced_motion {
            0.0
        } else {
            self.air_hop + 11.0 * (PI * self.wake_hop).sin() + turn_hop
        };
        if extra_y > 0.0 {
            pose.root.y += extra_y;
            pose.shadow.scale *= 1.0 - 0.012 * extra_y;
            pose.shadow.alpha *= 1.0 - 0.015 * extra_y;
        }

        // Ground-locked foot stepping & paw aim IK (`X`)
        self.step_feet(&mut pose, dt, sq_name, active_paws, extra_y);
        pose.root.yaw += self.yaw;

        // Reported high-level state
        let state_now = if sq_name == ClipId::SpinFall {
            ClipId::SpinFall
        } else if let Some(r) = self.strike {
            r.side.clip()
        } else if self.grab.is_some_and(|g| g.on) {
            ClipId::Stretch
        } else if self.meow.is_some() {
            ClipId::Meow
        } else if matches!(sq_name, ClipId::Purr360 | ClipId::Roll) {
            sq_name
        } else if want_load {
            ClipId::Loading
        } else if sq_name == ClipId::Idle {
            if self.turn_target.is_some() {
                ClipId::Walk
            } else {
                self.gait
            }
        } else {
            sq_name
        };

        if state_now != self.reported_state {
            let prev = self.reported_state;
            self.reported_state = state_now;
            self.events.push(ControllerEvent::StateChanged {
                state: state_now,
                prev,
            });
        }
        if let Some(ref mut r) = self.strike {
            if r.now {
                r.now = false;
                self.events.push(ControllerEvent::Hit {
                    side: r.side,
                    x: self.cur_x,
                    y: self.cur_y,
                });
            }
        }

        let away = (self.gx_to_px(self.root_x + self.facts.reach * self.yaw.sin()) - self.cur_x)
            .hypot(self.gz_to_py(self.root_z + self.facts.reach * self.yaw.cos()) - self.cur_y);
        let out = FrameOutput {
            pose,
            x: self.gx_to_px(self.root_x),
            y: self.gz_to_py(self.root_z),
            scale: self.scale,
            state: state_now,
            hotspot: (self.cur_x, self.cur_y),
            away,
        };
        self.last_out = Some(out);
        out
    }

    fn apply_strike_overlay(&mut self, pose: &mut Pose, dt: f32) {
        let mut r = self.strike.unwrap();
        let clip = r.side.clip();
        let spd = if !self.strike_queue.is_empty() { 1.7 } else { 1.0 };
        r.t += dt / clip.duration() * if r.t < self.facts.hit { spd } else { spd * 1.25 };
        if r.t >= self.facts.hit && !r.hit {
            r.hit = true;
            r.now = true;
            r.hx = self.target_x;
            r.hz = self.target_z;
        }
        if !self.strike_queue.is_empty() && r.hit && !r.now && r.t > self.facts.hit + 0.08 {
            let next_side = self.strike_queue.remove(0);
            r = PawStrike {
                side: next_side,
                t: 0.1,
                hit: false,
                now: false,
                chained: true,
                hx: self.target_x,
                hz: self.target_z,
                mv: None,
                cx: 0.0,
                cz: 0.0,
            };
            self.start_blend(0.07);
        }
        if r.t >= 1.0 {
            self.strike = None;
            self.quiet_t = 0.0;
            return;
        }
        let clip = r.side.clip();
        let u = eval_clip(clip, r.t, self.yaw);
        let d = eval_clip(clip, 0.0, self.yaw);
        let k = if self.gait == ClipId::Idle { 0.0 } else { 1.0 };
        let mv = match r.mv {
            Some(prev) => prev + (k - prev) * (1.0 - (-dt / 0.05).exp()),
            None => k,
        };
        r.mv = Some(mv);
        let n = (if r.chained { 1.0 } else { smoothstep(0.0, 0.1, r.t) })
            * (1.0 - smoothstep(0.76, 1.0, r.t));
        let paw_legs = r.side.legs();

        // Blend striking paw(s) directly, add deltas to remaining body parts weighted by locomotion
        let w_root = 1.0 - 0.6 * mv;
        let w_pelvis = 1.0 - 0.55 * mv;
        let w_chest = 1.0 - 0.3 * mv;
        let w_other = 1.0 - 0.15 * mv;
        let w_leg = 1.0 - mv;

        pose.root.x += (u.root.x - d.root.x) * w_root;
        pose.root.y += (u.root.y - d.root.y) * w_root;
        pose.root.z += (u.root.z - d.root.z) * w_root;
        pose.root.yaw += (u.root.yaw - d.root.yaw) * w_root;
        pose.root.pitch += (u.root.pitch - d.root.pitch) * w_root;
        pose.root.roll += (u.root.roll - d.root.roll) * w_root;
        pose.root.pivot_y += (u.root.pivot_y - d.root.pivot_y) * w_root;
        pose.root.squash += (u.root.squash - d.root.squash) * w_root;

        pose.pelvis.x += (u.pelvis.x - d.pelvis.x) * w_pelvis;
        pose.pelvis.y += (u.pelvis.y - d.pelvis.y) * w_pelvis;
        pose.pelvis.z += (u.pelvis.z - d.pelvis.z) * w_pelvis;
        pose.pelvis.roll += (u.pelvis.roll - d.pelvis.roll) * w_pelvis;

        pose.chest.x += (u.chest.x - d.chest.x) * w_chest;
        pose.chest.y += (u.chest.y - d.chest.y) * w_chest;
        pose.chest.z += (u.chest.z - d.chest.z) * w_chest;
        pose.chest.roll += (u.chest.roll - d.chest.roll) * w_chest;

        pose.head.x += (u.head.x - d.head.x) * w_other;
        pose.head.y += (u.head.y - d.head.y) * w_other;
        pose.head.z += (u.head.z - d.head.z) * w_other;
        pose.head.yaw += (u.head.yaw - d.head.yaw) * w_other;
        pose.head.pitch += (u.head.pitch - d.head.pitch) * w_other;
        pose.head.roll += (u.head.roll - d.head.roll) * w_other;

        pose.ear_l.pitch += (u.ear_l.pitch - d.ear_l.pitch) * w_other;
        pose.ear_l.splay += (u.ear_l.splay - d.ear_l.splay) * w_other;
        pose.ear_r.pitch += (u.ear_r.pitch - d.ear_r.pitch) * w_other;
        pose.ear_r.splay += (u.ear_r.splay - d.ear_r.splay) * w_other;

        pose.tail.lift += (u.tail.lift - d.tail.lift) * w_other;
        pose.tail.side += (u.tail.side - d.tail.side) * w_other;
        pose.tail.curl_up += (u.tail.curl_up - d.tail.curl_up) * w_other;
        pose.tail.curl_side += (u.tail.curl_side - d.tail.curl_side) * w_other;
        pose.tail.wave += (u.tail.wave - d.tail.wave) * w_other;
        pose.tail.phase += (u.tail.phase - d.tail.phase) * w_other;
        pose.tail.ground += (u.tail.ground - d.tail.ground) * w_other;

        pose.eyes.open += (u.eyes.open - d.eyes.open) * w_other;
        pose.eyes.look_x += (u.eyes.look_x - d.eyes.look_x) * w_other;
        pose.eyes.look_y += (u.eyes.look_y - d.eyes.look_y) * w_other;
        pose.eyes.happy += (u.eyes.happy - d.eyes.happy) * w_other;
        pose.eyes.dizzy += (u.eyes.dizzy - d.eyes.dizzy) * w_other;
        pose.eyes.phase += (u.eyes.phase - d.eyes.phase) * w_other;
        pose.mouth.open += (u.mouth.open - d.mouth.open) * w_other;

        pose.fx.zzz += u.fx.zzz - d.fx.zzz;
        pose.fx.hearts += u.fx.hearts - d.fx.hearts;
        pose.fx.stars += u.fx.stars - d.fx.stars;
        pose.fx.impact_l += u.fx.impact_l - d.fx.impact_l;
        pose.fx.impact_r += u.fx.impact_r - d.fx.impact_r;
        pose.fx.purr += u.fx.purr - d.fx.purr;
        pose.fx.meow += u.fx.meow - d.fx.meow;
        pose.fx.loud += u.fx.loud - d.fx.loud;
        pose.fx.boil += u.fx.boil - d.fx.boil;

        for id in ALL_LEGS {
            let cur_l = pose.leg_mut(id);
            let ul = u.leg(id);
            let dl = d.leg(id);
            if paw_legs.contains(&id) {
                cur_l.x = mix(cur_l.x, ul.x, n);
                cur_l.y = mix(cur_l.y, ul.y, n);
                cur_l.z = mix(cur_l.z, ul.z, n);
                cur_l.curl = mix(cur_l.curl, ul.curl, n);
            } else {
                cur_l.x += (ul.x - dl.x) * w_leg;
                cur_l.y += (ul.y - dl.y) * w_leg;
                cur_l.z += (ul.z - dl.z) * w_leg;
                cur_l.curl += (ul.curl - dl.curl) * w_leg;
            }
        }
        self.strike = Some(r);
    }

    fn apply_follow_through(&mut self, pose: &mut Pose, dt: f32, s_vx: f32, s_vz: f32, qx: f32, qz: f32) {
        let d = self.action.name;
        let u = d == ClipId::Idle && !self.reduced_motion;
        let target_w = if u {
            1.0
        } else if matches!(d, ClipId::Sit | ClipId::Loading) {
            0.25
        } else {
            0.0
        };
        self.spring.w += (target_w - self.spring.w) * (1.0 - (-dt / 0.09).exp());

        let n_dt = dt * 0.25;
        let a_v = 1.0 - (-n_dt / 0.03).exp();
        for _ in 0..4 {
            self.spring.vx += (self.vel_x - self.spring.vx) * a_v;
            self.spring.vz += (self.vel_z - self.spring.vz) * a_v;
            self.spring.ax += ((self.spring.vx - self.spring.tx) * 300.0 - self.spring.ax * 17.0) * n_dt;
            self.spring.az += ((self.spring.vz - self.spring.tz) * 300.0 - self.spring.az * 17.0) * n_dt;
            self.spring.tx += self.spring.ax * n_dt;
            self.spring.tz += self.spring.az * n_dt;
            self.spring.tail_v += ((clamp(self.yaw_v, -9.0, 9.0) * 0.075 - self.spring.tail_x) * 210.0
                - self.spring.tail_v * 13.0)
                * n_dt;
            self.spring.tail_x += self.spring.tail_v * n_dt;
        }
        if self.reduced_motion {
            return;
        }

        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        let ox = self.spring.tx - self.spring.vx;
        let oz = self.spring.tz - self.spring.vz;
        let qw = self.spring.w;
        let aa = soft_clamp((ox * sy + oz * cy) * 0.02, 6.0) * qw;
        let sa = soft_clamp((ox * cy - oz * sy) * 0.016, 4.0) * qw;

        pose.pelvis.z += aa * 0.4;
        pose.chest.z += aa * 0.8;
        pose.head.z += aa * 1.35;
        pose.head.y -= aa.abs() * 0.3;
        pose.chest.y -= aa.abs() * 0.15;
        pose.head.pitch += aa * 0.022;
        pose.pelvis.x += sa * 0.3;
        pose.chest.x += sa * 0.6;
        pose.head.x += sa * 1.1;
        pose.head.roll -= sa * 0.02;
        pose.ear_l.pitch += (-aa).max(0.0) * 0.02;
        pose.ear_r.pitch += (-aa).max(0.0) * 0.02;

        let ra = soft_clamp(self.spring.tail_x, 0.75) * qw;
        pose.tail.side -= ra * 0.6;
        pose.tail.curl_side -= ra * 1.5;
        pose.tail.curl_up += soft_clamp(aa * 0.05, 0.3);

        let gx = qx + s_vx * LOOK_LEAD - self.root_x;
        let gz = qz + s_vz * LOOK_LEAD - self.root_z;
        let dist = gx.hypot(gz);
        let (mut wa, mut ex, mut ey) = (0.0f32, 0.0f32, 0.0f32);
        if u && dist > 0.5 * self.facts.reach {
            let sa_ang = wrap_angle(gx.atan2(gz) - self.yaw);
            wa = clamp(sa_ang, -0.85, 0.85) * if sa_ang.abs() > 2.6 { 0.3 } else { 1.0 };
            ex = clamp(sa_ang * 1.4, -1.0, 1.0);
            ey = -clamp((self.facts.reach - dist) / self.facts.reach, 0.0, 0.6)
                - if self.strike.is_some() { 0.35 } else { 0.0 };
        }
        let na = 1.0 - (-dt / 0.055).exp();
        self.spring.yaw += (wa * 0.8 - self.spring.yaw) * na;
        self.spring.ex += (ex - self.spring.ex) * na;
        self.spring.ey += (ey - self.spring.ey) * na;
        pose.head.yaw += self.spring.yaw * qw;
        pose.head.roll -= self.spring.yaw * 0.12 * qw;
        pose.eyes.look_x = clamp(pose.eyes.look_x + self.spring.ex * qw, -1.0, 1.0);
        pose.eyes.look_y = clamp(pose.eyes.look_y + self.spring.ey * qw, -1.0, 1.0);
    }

    fn step_feet(&mut self, pose: &mut Pose, dt: f32, sq_name: ClipId, active_paws: &[LegId], extra_y: f32) {
        let u = self.yaw + pose.root.yaw;
        let du = u.cos();
        let su = u.sin();
        let kx = self.root_x + pose.root.x;
        let kz = self.root_z + pose.root.z;
        let grounded_mode = matches!(sq_name, ClipId::Idle | ClipId::Sit | ClipId::Loading);
        let free_all = extra_y > 1.2 || !grounded_mode;
        let jq = se_pow();

        let mut active_steps = self
            .feet
            .iter()
            .filter(|f| f.is_some_and(|ft| ft.step.is_some()))
            .count();
        let settled = self.speed_sm < 14.0 && self.yaw_v.abs() < 0.6;
        let qa = self.vel_x.hypot(self.vel_z * jq) + self.yaw_v.abs() * 20.0;
        let step_dur = clamp(0.17 - qa * 2e-4, 0.09, 0.17);

        let mut candidates: Vec<(f32, usize)> = Vec::with_capacity(4);
        for (i, &id) in ALL_LEGS.iter().enumerate() {
            let leg = pose.leg(id);
            let ia = kx + leg.x * du + leg.z * su;
            let na = kz - leg.x * su + leg.z * du;
            let foot = self.feet[i].get_or_insert(GroundFoot {
                x: ia,
                z: na,
                y: leg.y,
                bx: ia,
                bz: na,
                by: leg.y,
                rx: 0.0,
                rz: 0.0,
                h: 0.0,
                curl: leg.curl,
                step: None,
                down: true,
            });
            foot.bx = ia;
            foot.bz = na;
            foot.curl = leg.curl;
            foot.by = leg.y;

            let is_paw = active_paws.contains(&id);
            if free_all || leg.y > 0.9 || is_paw {
                foot.step = None;
                foot.down = false;
                let tau = if is_paw { 0.03 } else if free_all { 0.05 } else { 0.04 };
                let decay = (-dt / tau).exp();
                foot.rx *= decay;
                foot.rz *= decay;
                foot.h *= decay;
            } else if let Some(ref mut st) = foot.step {
                st.u = (st.u + dt / st.dur).min(1.0);
                let sq = smoothstep(0.0, 1.0, st.u);
                let ov = if st.tx.is_none() { 1.0 } else { 1.0 - smoothstep(0.35, 0.7, st.u) };
                let gx = ia + clamp(self.vel_x * st.dur * 0.6, -14.0, 14.0);
                let gz = na + clamp(self.vel_z * st.dur * 0.6, -14.0, 14.0);
                let tx = match st.tx {
                    Some(prev) if ov < 1.0 => mix(prev, gx, ov),
                    _ => gx,
                };
                let tz = match st.tz {
                    Some(prev) if ov < 1.0 => mix(prev, gz, ov),
                    _ => gz,
                };
                st.tx = Some(tx);
                st.tz = Some(tz);
                foot.rx = mix(st.x, tx, sq) - ia;
                foot.rz = mix(st.z, tz, sq) - na;
                foot.h = st.h * (PI * st.u).sin();
                foot.curl = foot.curl.max(0.5 * (PI * st.u).sin());
                if st.u >= 1.0 {
                    foot.step = None;
                    foot.down = true;
                    foot.h = 0.0;
                }
            } else {
                if foot.down {
                    foot.rx = foot.x - ia;
                    foot.rz = foot.z - na;
                } else {
                    foot.down = true;
                }
                foot.h *= (-dt / 0.03).exp();
                if self.overdrive > 0.0 && self.gait != ClipId::Idle {
                    let decay = (-dt / 0.05 * self.overdrive).exp();
                    foot.rx *= decay;
                    foot.rz *= decay;
                }
                candidates.push((foot.rx.hypot(foot.rz * jq), i));
            }
        }

        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let step_thresh = if settled && self.gait == ClipId::Idle {
            SETTLE_AT
        } else {
            STEP_AT
        };
        let force_thresh = STEP_MAX * if self.gait == ClipId::Run { 1.4 } else { 1.0 };

        for (dist, idx) in candidates {
            let opp_idx = ALL_LEGS[idx].opposite() as usize;
            let opp_stepping = self.feet[opp_idx].is_some_and(|f| f.step.is_some());
            if dist > force_thresh || (dist > step_thresh && active_steps < 2 && !opp_stepping) {
                if let Some(ref mut f) = self.feet[idx] {
                    f.step = Some(FootStep {
                        u: 0.0,
                        dur: if dist > force_thresh { step_dur * 0.75 } else { step_dur },
                        x: f.x,
                        z: f.z,
                        tx: None,
                        tz: None,
                        h: clamp(3.0 + dist * 0.35, 3.0, 9.0),
                    });
                    active_steps += 1;
                }
            }
        }

        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        let reach = self.facts.reach;
        for (i, &id) in ALL_LEGS.iter().enumerate() {
            let f = self.feet[i].as_mut().unwrap();
            let mut na = f.bx + f.rx;
            let mut sa = f.bz + f.rz;
            let is_paw = active_paws.contains(&id);

            if is_paw {
                if let Some(ref mut r) = self.strike {
                    let gv = eval_clip(r.side.clip(), self.facts.hit, self.yaw).leg(id);
                    let px = if active_paws.len() > 1 { 0.0 } else { gv.x };
                    let pz = gv.z;
                    let ev = 0.25 / active_paws.len() as f32;
                    let nq = smoothstep(0.12, self.facts.hit, r.t) * (1.0 - smoothstep(0.56, 0.86, r.t));
                    let pa = pz + 1.8;
                    let tx = if r.hit { r.hx } else { self.target_x };
                    let tz = if r.hit { r.hz } else { self.target_z };
                    let mut dx = tx - (self.root_x + px * cy + pa * sy);
                    let mut dz = tz - (self.root_z - px * sy + pa * cy);
                    let d = dx.hypot(dz);
                    if d > 26.0 {
                        dx *= 26.0 / d;
                        dz *= 26.0 / d;
                    }
                    r.cx = dx * nq;
                    r.cz = dz * nq;
                    na += r.cx;
                    sa += r.cz;
                    pose.chest.x += (r.cx * cy - r.cz * sy) * ev;
                    pose.chest.z += (r.cx * sy + r.cz * cy) * ev;
                } else if let Some(ref mut g) = self.grab {
                    let pv = g.g;
                    let mut ex = self.target_x - (self.root_x + reach * sy);
                    let mut ez = self.target_z - (self.root_z + reach * cy);
                    let dist = ex.hypot(ez);
                    if dist > 26.0 {
                        ex *= 26.0 / dist;
                        ez *= 26.0 / dist;
                    }
                    g.x = self.root_x + reach * sy + ex;
                    g.z = self.root_z + reach * cy + ez;
                    na += ex * pv;
                    sa += ez * pv;
                    pose.chest.x += (ex * cy - ez * sy) * 0.15 * pv;
                    pose.chest.z += (ex * sy + ez * cy) * 0.15 * pv;
                }
            }

            let leg = pose.leg_mut(id);
            f.x = na;
            f.z = sa;
            f.y = leg.y + f.h;
            let va = na - kx;
            let sq = sa - kz;
            leg.x = va * du - sq * su;
            leg.z = va * su + sq * du;
            leg.y = f.y;
            leg.curl = f.curl;
        }
    }
}
