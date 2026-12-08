//! Self-oscillating digital-waveguide instruments in the style of Cook and
//! Scavone's STK (Bowed, Clarinet, Saxofony, Flute, Brass), reimplemented for
//! per-sample control. Each node is self-contained: its feedback loop runs
//! sample by sample inside the node, so graph block latency does not matter.
//!
//! Every node takes its excitation (bow velocity, breath or mouth pressure,
//! nominally 0..1) as the chain input and its other parameters as constants or
//! per-sample signal references. Delay lines are allocated at construction for
//! the lowest supported frequency; `process` never allocates.
use crate::{Buffer, Input, Message};
use hashbrown::HashMap;

mod bow;
mod brass;
mod flute;
mod reed;
pub use bow::Bow;
pub use brass::Brass;
pub use flute::Flute;
pub use reed::{Reed, Sax};

/// Lowest supported fundamental (Hz) for every waveguide node.
pub const MIN_FREQ: f32 = 20.0;
/// Upper frequency limit as a fraction of the sample rate. Above this the loop
/// is shorter than a few samples and both tuning and timbre become unreliable.
pub const MAX_FREQ_RATIO: f32 = 0.2;

pub(crate) const TAU: f32 = std::f32::consts::TAU;

/// Clamp to a range, replacing non-finite values with `default`.
#[inline]
pub(crate) fn sane(x: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        default
    }
}

/// Flush tiny values to zero (avoids denormal slow-downs in decaying loops)
/// and bound the internal state so the loop can never diverge.
#[inline]
pub(crate) fn guard(x: f32, limit: f32) -> f32 {
    if x.abs() < 1e-15 {
        0.0
    } else if x.is_finite() {
        x.clamp(-limit, limit)
    } else {
        0.0
    }
}

/// Output safety limiter: identity below 1.5, soft knee to a hard ceiling of 2.5.
#[inline]
pub(crate) fn limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 1.5 {
        x
    } else if a.is_finite() {
        let over = a - 1.5;
        (1.5 + over / (1.0 + over)).copysign(x)
    } else {
        0.0
    }
}

/// Circular delay line with 4-point (cubic) Lagrange fractional reads.
/// `read(d)` returns the value written `d` samples ago; `d >= 1`.
pub(crate) struct FracDelay {
    buf: Vec<f32>,
    mask: usize,
    w: usize,
    max_d: f32,
}

impl FracDelay {
    pub fn new(max_delay: usize) -> Self {
        let size = (max_delay + 8).next_power_of_two();
        Self {
            buf: vec![0.0; size],
            mask: size - 1,
            w: 0,
            max_d: (size - 4) as f32,
        }
    }
    #[inline]
    pub fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) & self.mask;
    }
    #[inline]
    fn at(&self, delay: usize) -> f32 {
        self.buf[self.w.wrapping_sub(delay) & self.mask]
    }
    #[inline]
    pub fn read(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, self.max_d);
        // Nodes at delays k-1, k, k+1, k+2; x = d - k in [0, 1) (or [-1, 0)
        // for 1 <= d < 2, still an interpolation between the first two nodes).
        let k = (d as usize).max(2);
        let x = d - k as f32;
        let (ym1, y0, y1, y2) = (self.at(k - 1), self.at(k), self.at(k + 1), self.at(k + 2));
        let xm1 = x + 1.0;
        let x1 = x - 1.0;
        let x2 = x - 2.0;
        let h_m1 = -x * x1 * x2 * (1.0 / 6.0);
        let h0 = xm1 * x1 * x2 * 0.5;
        let h1 = -xm1 * x * x2 * 0.5;
        let h2 = xm1 * x * x1 * (1.0 / 6.0);
        h_m1 * ym1 + h0 * y0 + h1 * y1 + h2 * y2
    }
}

/// Deterministic uniform noise in [-1, 1).
pub(crate) struct Noise(u32);
impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9) | 1)
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }
}

/// First-order DC blocker with a ~15 Hz corner.
pub(crate) struct DcBlock {
    pub r: f32,
    x1: f32,
    y1: f32,
}
impl DcBlock {
    pub fn new(sr: usize) -> Self {
        Self {
            r: (-TAU * 15.0 / sr as f32).exp(),
            x1: 0.0,
            y1: 0.0,
        }
    }
    /// Phase delay (samples, negative: a phase lead) at `w` rad/sample.
    #[inline]
    pub fn phase_delay(&self, w: f32) -> f32 {
        first_order_phase_delay(1.0, -1.0, -self.r, w)
    }
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = guard(y, 1e3);
        self.y1
    }
}

/// Phase delay (samples) at `w` rad/sample of `(b0 + b1 z^-1) / (1 + a1 z^-1)`.
#[inline]
pub(crate) fn first_order_phase_delay(b0: f32, b1: f32, a1: f32, w: f32) -> f32 {
    let (s, c) = w.sin_cos();
    let arg_num = (-b1 * s).atan2(b0 + b1 * c);
    let arg_den = (-a1 * s).atan2(1.0 + a1 * c);
    (arg_den - arg_num) / w
}

/// Phase delay (samples) of the one-pole low-pass `b0 / (1 - p z^-1)`.
#[inline]
pub(crate) fn one_pole_phase_delay(p: f32, w: f32) -> f32 {
    first_order_phase_delay(1.0, 0.0, -p, w)
}

/// Direct-form-I biquad.
#[derive(Clone, Copy, Default)]
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}
impl Biquad {
    /// Constant 0 dB peak-gain band-pass (RBJ cookbook).
    pub fn bandpass(freq: f32, q: f32, sr: usize) -> Self {
        let w = TAU * freq / sr as f32;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - alpha) / a0,
            ..Default::default()
        }
    }
    /// Two-pole resonance with zeros at DC and Nyquist, pole radius `r`
    /// (STK `BiQuad::setResonance(..., normalize = true)`).
    pub fn set_resonance(&mut self, freq: f32, r: f32, sr: usize) {
        let w = TAU * freq / sr as f32;
        self.a1 = -2.0 * r * w.cos();
        self.a2 = r * r;
        self.b0 = 0.5 - 0.5 * r * r;
        self.b1 = 0.0;
        self.b2 = -self.b0;
    }
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = guard(y, 1e4);
        self.y1
    }
}

/// Chain input plus `P` parameters that are constants or signal references.
/// Input order from the engine: `[chain input, ref slot 0, ref slot 1, ...]`.
pub(crate) struct Ports<const P: usize> {
    pub values: [f32; P],
    pub slots: [Option<usize>; P],
    order: Vec<usize>,
}

impl<const P: usize> Ports<P> {
    pub fn new(values: [f32; P]) -> Self {
        Self {
            values,
            slots: [None; P],
            order: Vec::with_capacity(P + 1),
        }
    }
    pub fn msg(&mut self, msg: Message) {
        match msg {
            Message::SetToNumber(k, v) if (k as usize) < P => self.values[k as usize] = v,
            Message::Index(id) => self.order.push(id),
            Message::IndexOrder(p, id) => self.order.insert(p.min(self.order.len()), id),
            Message::ResetOrder => self.order.clear(),
            _ => {}
        }
    }
    /// Resolve the chain input and per-parameter buffers for one block.
    #[allow(clippy::type_complexity)]
    pub fn resolve<'a, const N: usize>(
        &self,
        inputs: &'a HashMap<usize, Input<N>>,
    ) -> (Option<&'a Buffer<N>>, [Option<&'a Buffer<N>>; P]) {
        let get = |id: Option<&usize>| {
            id.and_then(|id| inputs.get(id))
                .and_then(|inp| inp.buffers().first())
        };
        let main = get(self.order.first());
        let params =
            std::array::from_fn(|k| self.slots[k].and_then(|s| get(self.order.get(s + 1))));
        (main, params)
    }
}

/// Read parameter `k` at sample `i`.
#[inline]
pub(crate) fn param<const N: usize, const P: usize>(
    ports: &Ports<P>,
    bufs: &[Option<&Buffer<N>>; P],
    k: usize,
    i: usize,
) -> f32 {
    match bufs[k] {
        Some(b) => b[i],
        None => ports.values[k],
    }
}

/// Maximum delay (samples) needed for one period at the lowest frequency.
pub(crate) fn period_capacity(sr: usize, periods: f32) -> usize {
    (sr as f32 / MIN_FREQ * periods).ceil() as usize + 8
}

/// Frequency clamp shared by all waveguide nodes.
#[inline]
pub(crate) fn clamp_freq(f: f32, sr: usize) -> f32 {
    sane(f, MIN_FREQ, sr as f32 * MAX_FREQ_RATIO, 440.0)
}
