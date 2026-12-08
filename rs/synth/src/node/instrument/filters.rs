use super::{flush, spread, tanh_fast, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvfMode {
    Lowpass,
    Bandpass,
    Highpass,
    Notch,
}

impl SvfMode {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "lp" | "low" | "lowpass" => Self::Lowpass,
            "bp" | "band" | "bandpass" => Self::Bandpass,
            "hp" | "high" | "highpass" => Self::Highpass,
            "notch" | "br" => Self::Notch,
            _ => return None,
        })
    }
}

/// Topology-preserving-transform (zero-delay-feedback) state-variable filter
/// (Zavalishin / Simper). Cutoff in Hz, q > 0; band-pass has unity peak gain.
#[derive(Debug, Clone)]
pub struct Svf {
    mode: SvfMode,
    sr: f32,
    ic1: f32,
    ic2: f32,
    cached: (f32, f32),
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    p: Params<2>,
}

impl Svf {
    pub fn new(mode: SvfMode, p: Params<2>, sr: usize) -> Self {
        Self {
            mode,
            sr: sr.max(1) as f32,
            ic1: 0.0,
            ic2: 0.0,
            cached: (f32::NAN, f32::NAN),
            k: 1.0,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            p,
        }
    }
}

impl Svf {
    #[inline(always)]
    fn coefs(&mut self, fc: f32, q: f32) {
        if (fc, q) != self.cached {
            let g = (PI * fc / self.sr).tan();
            self.k = 1.0 / q;
            self.a1 = 1.0 / (1.0 + g * (g + self.k));
            self.a2 = g * self.a1;
            self.a3 = g * self.a2;
            self.cached = (fc, q);
        }
    }
    /// One TPT step; returns (band, low).
    #[inline(always)]
    fn tick(&mut self, x: f32) -> (f32, f32) {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        (v1, v2)
    }
    #[inline(always)]
    fn select(mode: SvfMode, k: f32, x: f32, v1: f32, v2: f32) -> f32 {
        match mode {
            SvfMode::Lowpass => v2,
            SvfMode::Bandpass => k * v1,
            SvfMode::Highpass => x - k * v1 - v2,
            SvfMode::Notch => x - k * v1,
        }
    }
}

/// Run `$body` with `$mode` as a literal so the mode match is resolved outside the loop.
macro_rules! svf_loop {
    ($self:ident, $mode:ident, $body:expr) => {
        match $self.mode {
            SvfMode::Lowpass => {
                let $mode = SvfMode::Lowpass;
                $body
            }
            SvfMode::Bandpass => {
                let $mode = SvfMode::Bandpass;
                $body
            }
            SvfMode::Highpass => {
                let $mode = SvfMode::Highpass;
                $body
            }
            SvfMode::Notch => {
                let $mode = SvfMode::Notch;
                $body
            }
        }
    };
}

impl<const N: usize> Node<N> for Svf {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let nyq = self.sr * 0.49;
        let fc_at = |i: usize| f.get(0, i, 1000.0).clamp(1.0, nyq);
        let q_at = |i: usize| f.get(1, i, 0.707).clamp(0.05, 100.0);
        if f.block_const(0).is_some() && f.block_const(1).is_some() {
            // constant controls (numbers, or e.g. ~pitch-derived per-note values)
            self.coefs(fc_at(0), q_at(0));
            let k = self.k;
            svf_loop!(self, mode, {
                for i in 0..N {
                    let x = f.input(i);
                    let (v1, v2) = self.tick(x);
                    out[0][i] = Self::select(mode, k, x, v1, v2);
                }
            });
        } else {
            svf_loop!(self, mode, {
                for i in 0..N {
                    self.coefs(fc_at(i), q_at(i));
                    let x = f.input(i);
                    let (v1, v2) = self.tick(x);
                    out[0][i] = Self::select(mode, self.k, x, v1, v2);
                }
            });
        }
        // states are flushed once per block (off the per-sample critical path)
        self.ic1 = flush(self.ic1);
        self.ic2 = flush(self.ic2);
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Four-pole transistor-ladder low-pass (Moog style) as a ZDF/TPT cascade.
/// The feedback equation is solved linearly and the stage-input is then saturated by tanh,
/// which bounds the loop: `res` 0..1.5 maps to feedback k = 4*res (self-oscillates near 1),
/// `drive` is the (linear) input gain into the saturator.
#[derive(Debug, Clone)]
pub struct Ladder {
    sr: f32,
    s: [f32; 4],
    cached: f32,
    big_g: f32,
    beta: f32,
    p: Params<3>,
}

impl Ladder {
    pub fn new(p: Params<3>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            s: [0.0; 4],
            cached: f32::NAN,
            big_g: 0.0,
            beta: 0.0,
            p,
        }
    }
}

impl Ladder {
    #[inline(always)]
    fn coefs(&mut self, fc: f32) {
        if fc != self.cached {
            let g = (PI * fc / self.sr).tan();
            self.big_g = g / (1.0 + g);
            self.beta = 1.0 / (1.0 + g);
            self.cached = fc;
        }
    }
    #[inline(always)]
    fn tick(&mut self, x: f32, k: f32, drive: f32) -> f32 {
        let gg = self.big_g;
        let [s1, s2, s3, s4] = self.s;
        let sigma = self.beta * (gg * (gg * (gg * s1 + s2) + s3) + s4);
        let g4 = gg * gg * gg * gg;
        let u = tanh_fast((drive * x - k * sigma) / (1.0 + k * g4));
        // four TPT one-pole stages
        let mut x = u;
        for s in self.s.iter_mut() {
            let v = (x - *s) * gg;
            let y = v + *s;
            *s = y + v;
            x = y;
        }
        x
    }
}

impl<const N: usize> Node<N> for Ladder {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let nyq = self.sr * 0.45;
        let fc_at = |i: usize| f.get(0, i, 1000.0).clamp(5.0, nyq);
        let k_at = |i: usize| 4.0 * f.get(1, i, 0.0).clamp(0.0, 1.5);
        let drive_at = |i: usize| f.get(2, i, 1.0).clamp(0.0, 100.0);
        if f.block_const(0).is_some() && f.block_const(1).is_some() && f.block_const(2).is_some()
        {
            self.coefs(fc_at(0));
            let (k, drive) = (k_at(0), drive_at(0));
            for i in 0..N {
                out[0][i] = self.tick(f.input(i), k, drive);
            }
        } else {
            for i in 0..N {
                self.coefs(fc_at(i));
                out[0][i] = self.tick(f.input(i), k_at(i), drive_at(i));
            }
        }
        self.s = self.s.map(flush);
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Five-formant vowel filter: cascade of Klatt (unity DC gain) resonators.
/// F1–F3 from Peterson & Barney (1952) adult-male averages for /a e i o u/
/// (/ɑ/, /ɛ/, /i/, /ɔ/, /u/); F4/F5 and bandwidths follow Klatt (1980) defaults.
/// Coefficients follow modulated controls at a 4-sample control rate.
#[derive(Debug, Clone)]
pub struct Formant {
    sr: f32,
    cached: [f32; 3],
    cached_bw: (f32, f32),
    radius: [f32; 5],
    coef: [[f32; 3]; 5],
    gain: f32,
    st: [[f32; 2]; 5],
    countdown: usize,
    p: Params<3>,
}

const VOWELS: [[f32; 5]; 5] = [
    [730.0, 1090.0, 2440.0, 3400.0, 4000.0], // a
    [530.0, 1840.0, 2480.0, 3500.0, 4100.0], // e
    [270.0, 2290.0, 3010.0, 3600.0, 4200.0], // i
    [570.0, 840.0, 2410.0, 3300.0, 3900.0],  // o
    [300.0, 870.0, 2240.0, 3300.0, 3900.0],  // u
];
const BANDWIDTHS: [f32; 5] = [80.0, 90.0, 120.0, 180.0, 250.0];

impl Formant {
    pub fn new(p: Params<3>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            cached: [f32::NAN; 3],
            cached_bw: (f32::NAN, f32::NAN),
            radius: [0.0; 5],
            coef: [[1.0, 0.0, 0.0]; 5],
            gain: 1.0,
            st: [[0.0; 2]; 5],
            countdown: 0,
            p,
        }
    }
    fn update(&mut self, vowel: f32, size: f32, bw: f32) {
        let t_s = 1.0 / self.sr;
        if (size, bw) != self.cached_bw {
            for (j, r) in self.radius.iter_mut().enumerate() {
                *r = (-PI * BANDWIDTHS[j] * bw * size.sqrt() * t_s).exp();
            }
            self.cached_bw = (size, bw);
        }
        let lo = (vowel.floor() as usize).min(3);
        let t = vowel - lo as f32;
        let mut first = 0.0;
        for (j, c) in self.coef.iter_mut().enumerate() {
            // geometric interpolation between neighbouring vowels
            let (fa, fb) = (VOWELS[lo][j], VOWELS[lo + 1][j]);
            let freq = fa * (fb / fa).powf(t) * size;
            if j == 0 {
                first = freq;
            }
            if freq >= 0.45 * self.sr {
                *c = [1.0, 0.0, 0.0]; // above the Nyquist margin: bypass
                continue;
            }
            let r = self.radius[j];
            let cc = -r * r;
            let b = 2.0 * r * (2.0 * PI * freq * t_s).cos();
            *c = [1.0 - b - cc, b, cc];
        }
        // normalise so the cascade has unity gain at F1
        let w = 2.0 * PI * first.min(0.45 * self.sr) * t_s;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * s1 * c1, c1 * c1 - s1 * s1);
        let mut mag = 1.0f32;
        for c in &self.coef {
            let re = 1.0 - c[1] * c1 - c[2] * c2;
            let im = c[1] * s1 + c[2] * s2;
            mag *= c[0] / (re * re + im * im).sqrt().max(1e-9);
        }
        self.gain = 1.0 / mag.max(1e-6);
        self.cached = [vowel, size, bw];
    }
}

impl<const N: usize> Node<N> for Formant {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            if self.countdown == 0 {
                let v = f.get(0, i, 0.0).clamp(0.0, 4.0);
                let size = f.get(1, i, 1.0).clamp(0.5, 2.0);
                let bw = f.get(2, i, 1.0).clamp(0.1, 10.0);
                if [v, size, bw] != self.cached {
                    self.update(v, size, bw);
                }
                self.countdown = 4;
            }
            self.countdown -= 1;
            let mut x = f.input(i);
            for (c, s) in self.coef.iter().zip(self.st.iter_mut()) {
                let y = c[0] * x + c[1] * s[0] + c[2] * s[1];
                s[1] = s[0];
                s[0] = y;
                x = y;
            }
            out[0][i] = x * self.gain;
        }
        for s in self.st.iter_mut() {
            *s = s.map(flush);
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
