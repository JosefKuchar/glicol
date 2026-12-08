//! Per-sample math on signals, a harmonic additive oscillator and seeded random sources.
use super::{hash_unit, sin_turns, spread, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

/// Output bound of `math` (keeps reciprocal/pow/exp results finite).
pub const MATH_LIMIT: f32 = 1e9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathOp {
    /// sign(x)·|x|^a
    Pow,
    /// 2^x
    Exp2,
    /// e^x
    Exp,
    /// log2(x), x floored at 1e-30
    Log2,
    /// ln(x), x floored at 1e-30
    Ln,
    /// 1/x, |x| floored at 1e-9 (sign kept, 0 -> +)
    Recip,
    Abs,
    /// sqrt(max(x, 0))
    Sqrt,
    /// clamp(x, a, b)
    Clip,
    /// min(x, a)
    Min,
    /// max(x, a)
    Max,
    /// MIDI note -> Hz
    Mtof,
    /// Hz -> MIDI note (x floored at 1e-3 Hz)
    Ftom,
    /// dB -> linear gain
    Db,
    /// linear gain -> dB (floored at -400 dB)
    Todb,
    Tanh,
}

impl MathOp {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "pow" => Self::Pow,
            "exp2" => Self::Exp2,
            "exp" => Self::Exp,
            "log2" => Self::Log2,
            "ln" | "log" => Self::Ln,
            "recip" | "inv" => Self::Recip,
            "abs" => Self::Abs,
            "sqrt" => Self::Sqrt,
            "clip" | "clamp" => Self::Clip,
            "min" => Self::Min,
            "max" => Self::Max,
            "mtof" => Self::Mtof,
            "ftom" => Self::Ftom,
            "db" | "dbamp" => Self::Db,
            "todb" | "ampdb" => Self::Todb,
            "tanh" => Self::Tanh,
            _ => return None,
        })
    }
    /// Number of numeric/signal arguments the op takes.
    pub fn arity(self) -> usize {
        match self {
            Self::Pow | Self::Min | Self::Max => 1,
            Self::Clip => 2,
            _ => 0,
        }
    }
    #[inline(always)]
    fn apply(self, x: f32, a: f32, b: f32) -> f32 {
        let y = match self {
            Self::Pow => {
                let m = x.abs().powf(a);
                if x < 0.0 {
                    -m
                } else {
                    m
                }
            }
            Self::Exp2 => x.clamp(-126.0, 29.0).exp2(),
            Self::Exp => x.clamp(-87.0, 20.0).exp(),
            Self::Log2 => x.max(1e-30).log2(),
            Self::Ln => x.max(1e-30).ln(),
            Self::Recip => {
                if x < 0.0 {
                    1.0 / x.min(-1e-9)
                } else {
                    1.0 / x.max(1e-9)
                }
            }
            Self::Abs => x.abs(),
            Self::Sqrt => x.max(0.0).sqrt(),
            Self::Clip => x.clamp(a.min(b), a.max(b)),
            Self::Min => x.min(a),
            Self::Max => x.max(a),
            Self::Mtof => 440.0 * ((x.clamp(-1000.0, 1000.0) - 69.0) / 12.0).exp2(),
            Self::Ftom => 69.0 + 12.0 * (x.max(1e-3) / 440.0).log2(),
            Self::Db => (x.clamp(-2000.0, 180.0) * (std::f32::consts::LN_10 / 20.0)).exp(),
            Self::Todb => 20.0 * x.abs().max(1e-20).log10(),
            Self::Tanh => x.tanh(),
        };
        if y.is_nan() {
            0.0
        } else {
            y.clamp(-MATH_LIMIT, MATH_LIMIT)
        }
    }
}

/// `math \op [a] [b]`: a per-sample function of the chain input. Constant input and
/// arguments (e.g. a per-note `~pitch` chain) are evaluated once per block.
#[derive(Debug, Clone)]
pub struct Math {
    op: MathOp,
    p: Params<2>,
}

impl Math {
    pub fn new(op: MathOp, p: Params<2>) -> Self {
        Self { op, p }
    }
}

impl<const N: usize> Node<N> for Math {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let op = self.op;
        if let (Some(x), Some(_), Some(_)) = (f.input_const(), f.block_const(0), f.block_const(1)) {
            let y = op.apply(x, f.get(0, 0, 0.0), f.get(1, 0, 0.0));
            out[0].fill(y);
        } else {
            for i in 0..N {
                out[0][i] = op.apply(f.input(i), f.get(0, i, 0.0), f.get(1, i, 0.0));
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

pub const ADDITIVE_PARTIALS: usize = 16;

/// `additive freq a1 .. a16`: sum of sine harmonics k·freq with amplitudes a_k (signals
/// allowed). Harmonics fade out between 0.4 and 0.45·sr (band-limited). Sine phase,
/// starting at 0; one phase accumulator, harmonics by Chebyshev recurrence.
#[derive(Debug, Clone)]
pub struct Additive {
    sr: f32,
    n: usize,
    phase: f64,
    p: Params<17>,
}

impl Additive {
    /// `n` = number of amplitude arguments given (1..=16).
    pub fn new(n: usize, p: Params<17>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            n: n.clamp(1, ADDITIVE_PARTIALS),
            phase: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Additive {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let nyq = 0.5 * self.sr;
        let (lo, hi) = (0.4 * self.sr, 0.45 * self.sr);
        let gain = |fk: f32| {
            if fk >= hi {
                0.0
            } else if fk > lo {
                (hi - fk) / (hi - lo)
            } else {
                1.0
            }
        };
        let consts = (1..=self.n).all(|k| f.block_const(k).is_some());
        let mut amps = [0.0f32; ADDITIVE_PARTIALS];
        if consts {
            for (k, a) in amps.iter_mut().enumerate().take(self.n) {
                *a = f.get(k + 1, 0, 0.0).clamp(-10.0, 10.0);
            }
        }
        if consts && f.block_const(0).is_some() {
            // constant pitch and amplitudes (the usual per-note case): independent
            // complex rotators per harmonic (vectorises), re-seeded from the exact
            // phase every block so there is no drift
            let freq = f.get(0, 0, 0.0).clamp(-nyq, nyq);
            let (mut re, mut im) = ([0.0f32; ADDITIVE_PARTIALS], [0.0f32; ADDITIVE_PARTIALS]);
            let (mut wr, mut wi) = ([1.0f32; ADDITIVE_PARTIALS], [0.0f32; ADDITIVE_PARTIALS]);
            let mut g = [0.0f32; ADDITIVE_PARTIALS];
            let inc = (freq / self.sr) as f64;
            for k in 0..self.n {
                let kk = (k + 1) as f64;
                let ph = (self.phase * kk).fract() as f32;
                im[k] = sin_turns(ph);
                re[k] = sin_turns(ph + 0.25);
                let step = (inc * kk).fract() as f32;
                wi[k] = sin_turns(step);
                wr[k] = sin_turns(step + 0.25);
                g[k] = amps[k] * gain(freq.abs() * kk as f32);
            }
            for i in 0..N {
                let mut acc = 0.0;
                for k in 0..ADDITIVE_PARTIALS {
                    acc += g[k] * im[k];
                    let nr = re[k] * wr[k] - im[k] * wi[k];
                    let ni = re[k] * wi[k] + im[k] * wr[k];
                    re[k] = nr;
                    im[k] = ni;
                }
                out[0][i] = acc;
            }
            self.phase = (self.phase + inc * N as f64).rem_euclid(1.0);
        } else {
            for i in 0..N {
                let freq = f.get(0, i, 0.0).clamp(-nyq, nyq);
                if !consts {
                    for (k, a) in amps.iter_mut().enumerate().take(self.n) {
                        *a = f.get(k + 1, i, 0.0).clamp(-10.0, 10.0);
                    }
                }
                let ph = self.phase as f32;
                let s1 = sin_turns(ph);
                let c2 = 2.0 * sin_turns(ph + 0.25);
                let (mut s_prev, mut s_k) = (0.0f32, s1);
                let mut acc = 0.0;
                for (k, a) in amps.iter().enumerate().take(self.n) {
                    let g = gain(freq.abs() * (k + 1) as f32);
                    if g == 0.0 {
                        break;
                    }
                    acc += a * g * s_k;
                    let next = c2 * s_k - s_prev;
                    s_prev = s_k;
                    s_k = next;
                }
                out[0][i] = acc;
                self.phase = (self.phase + (freq / self.sr) as f64).rem_euclid(1.0);
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Small counter-based generator: uniform [0, 1) from (seed, step).
#[derive(Debug, Clone)]
struct Rng {
    seed: u64,
    step: u64,
}
impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            seed: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03,
            step: 0,
        }
    }
    #[inline(always)]
    fn next(&mut self) -> f32 {
        self.step = self.step.wrapping_add(1);
        hash_unit(self.seed ^ self.step.wrapping_mul(0xA24B_AED4_963E_E407))
    }
}

/// `dust density [seed]`: Poisson impulses (one-sample, random height in (0, 1]) at an
/// average `density` per second (0..sr/2, signal allowed).
#[derive(Debug, Clone)]
pub struct Dust {
    sr: f32,
    rng: Rng,
    p: Params<2>,
}

impl Dust {
    pub fn new(seed: u64, p: Params<2>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            rng: Rng::new(seed),
            p,
        }
    }
}

impl<const N: usize> Node<N> for Dust {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let inv = 1.0 / self.sr;
        for i in 0..N {
            let prob = (f.get(0, i, 0.0).clamp(0.0, 0.5 * self.sr)) * inv;
            let u = self.rng.next();
            out[0][i] = if u < prob {
                // u / prob is again uniform in [0, 1)
                1.0 - u / prob
            } else {
                0.0
            };
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// `lfnoise rate [seed]`: smooth random LFO. Uniform random points in [-1, 1] arrive at
/// `rate` per second (0..sr/4, signal allowed) and are joined by a uniform cubic B-spline
/// (C2-continuous, always within [-1, 1], spectrum falling off above `rate`).
#[derive(Debug, Clone)]
pub struct LfNoise {
    sr: f32,
    rng: Rng,
    pts: [f32; 4],
    t: f32,
    p: Params<2>,
}

impl LfNoise {
    pub fn new(seed: u64, p: Params<2>, sr: usize) -> Self {
        let mut rng = Rng::new(seed);
        let mut pts = [0.0; 4];
        for v in pts.iter_mut() {
            *v = 2.0 * rng.next() - 1.0;
        }
        Self {
            sr: sr.max(1) as f32,
            rng,
            pts,
            t: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for LfNoise {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let inv = 1.0 / self.sr;
        for i in 0..N {
            let t = self.t;
            let [p0, p1, p2, p3] = self.pts;
            let (t2, t3) = (t * t, t * t * t);
            let u = 1.0 - t;
            out[0][i] = (u * u * u * p0
                + (3.0 * t3 - 6.0 * t2 + 4.0) * p1
                + (-3.0 * t3 + 3.0 * t2 + 3.0 * t + 1.0) * p2
                + t3 * p3)
                * (1.0 / 6.0);
            self.t += f.get(0, i, 0.0).clamp(0.0, 0.25 * self.sr) * inv;
            if self.t >= 1.0 {
                self.t -= 1.0;
                self.pts = [p1, p2, p3, 2.0 * self.rng.next() - 1.0];
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
