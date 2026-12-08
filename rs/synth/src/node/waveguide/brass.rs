//! Lip-reed brass. The structure follows STK `Brass`/Cook's TBone (a lip
//! resonator driven by mouth minus bore pressure, a bore delay with a DC
//! blocker), but the valve is an outward-striking lip model solved in closed
//! form instead of STK's squared-filter table, which only speaks near
//! hand-tuned lip settings:
//!
//! - lip displacement `x`: two-pole resonator (Q 10) at `lip_ratio * f`, DC
//!   gain 1, driven by the previous sample's pressure difference;
//! - opening `h = max(0, 0.1 + x)`; flow `u = h * sqrt(p_mouth - p_bore)`,
//!   solved exactly with `p_bore = 2 p_minus + u` (no extra loop delay);
//! - bore: non-inverting delay (harmonic modes) with loss low-pass at 8
//!   harmonics and a DC blocker at 0.1 f, so behaviour is scale-invariant;
//! - the pitch pull of the lip (a function of the lip ratio only) is
//!   compensated from a measured table.
use super::{
    clamp_freq, first_order_phase_delay, guard, one_pole_phase_delay, param, period_capacity, sane,
    DcBlock, FracDelay, Noise, Ports, TAU,
};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

const LIP_Q: f32 = 10.0;
const LIP_REST: f32 = 0.1;
const BORE_REFLECTION: f32 = 0.9;
const LOSS_HARMONICS: f32 = 8.0;
const SEED_NOISE: f32 = 1e-3;

/// Lip resonance relative to the note for `lip` in 0..1.
#[inline]
fn lip_ratio(lip: f32) -> f32 {
    0.72 + 0.16 * lip
}
/// Measured pitch pull (cents) against lip ratio (linear interpolation).
fn lip_pull_cents(ratio: f32) -> f32 {
    const T: [(f32, f32); 6] = [
        (0.70, -5.0),
        (0.75, -1.5),
        (0.80, 6.0),
        (0.85, 16.0),
        (0.875, 27.0),
        (0.90, 45.0),
    ];
    let r = ratio.clamp(T[0].0, T[5].0);
    for w in T.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if r <= x1 {
            return y0 + (y1 - y0) * (r - x0) / (x1 - x0);
        }
    }
    T[5].1
}

/// Brass. Input: mouth pressure 0..1. Params: frequency (Hz), lip tension 0..1
/// (lip resonance 0.72..0.88 of the note).
pub struct Brass {
    sr: usize,
    ports: Ports<2>,
    bore: FracDelay,
    // lip resonator
    b0: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    dp_prev: f32,
    // bore loss and DC blocker
    loss_p: f32,
    loss_y1: f32,
    dc_r: f32,
    dc_x1: f32,
    dc_y1: f32,
    // radiation
    rad_k: f32,
    prev: f32,
    out_dc: DcBlock,
    noise: Noise,
    cached: (f32, f32),
    delay: f32,
}

impl Brass {
    pub fn new(freq: f32, lip: f32, sr: usize, seed: u32) -> Self {
        let sr = sr.max(1);
        Self {
            sr,
            ports: Ports::new([freq, lip]),
            bore: FracDelay::new(period_capacity(sr, 1.2)),
            b0: 0.0,
            a1: 0.0,
            a2: 0.0,
            x1: 0.0,
            x2: 0.0,
            dp_prev: 0.0,
            loss_p: 0.0,
            loss_y1: 0.0,
            dc_r: 0.0,
            dc_x1: 0.0,
            dc_y1: 0.0,
            rad_k: 0.0,
            prev: 0.0,
            out_dc: DcBlock::new(sr),
            noise: Noise::new(seed),
            cached: (-1.0, -1.0),
            delay: 1.0,
        }
    }
    pub fn controls(mut self, slots: [Option<usize>; 2]) -> Self {
        self.ports.slots = slots;
        self
    }
}

impl<const N: usize> Node<N> for Brass {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, output: &mut [Buffer<N>]) {
        let (main, bufs) = self.ports.resolve(inputs);
        let sr = self.sr as f32;
        for i in 0..N {
            let pressure = main.map_or(0.0, |b| sane(b[i], 0.0, 1.0, 0.0));
            let f = clamp_freq(param(&self.ports, &bufs, 0, i), self.sr);
            let lip = sane(param(&self.ports, &bufs, 1, i), 0.0, 1.0, 0.5);
            if (f, lip) != self.cached {
                self.cached = (f, lip);
                let ratio = lip_ratio(lip);
                let fb = f * 2f32.powf(-lip_pull_cents(ratio) / 1200.0);
                self.loss_p = (-TAU * (LOSS_HARMONICS * fb).min(0.45 * sr) / sr).exp();
                self.dc_r = (-TAU * 0.1 * fb / sr).exp();
                let w = TAU * fb / sr;
                self.delay = (sr / fb
                    - one_pole_phase_delay(self.loss_p, w)
                    - first_order_phase_delay(1.0, -1.0, -self.dc_r, w))
                .max(2.0);
                let wl = (TAU * ratio * f / sr).min(3.0);
                let r = (-wl / (2.0 * LIP_Q)).exp();
                self.a1 = -2.0 * r * wl.cos();
                self.a2 = r * r;
                self.b0 = 1.0 + self.a1 + self.a2;
                // Radiation: first difference normalised at twice the note.
                self.rad_k = sr / (TAU * 2.0 * f);
            }
            let mouth = pressure * (1.0 + SEED_NOISE * self.noise.next());

            let x = guard(
                self.b0 * self.dp_prev - self.a1 * self.x1 - self.a2 * self.x2,
                1e3,
            );
            self.x2 = self.x1;
            self.x1 = x;
            let h = (LIP_REST + x).max(0.0);

            let bo = self.bore.read(self.delay);
            self.loss_y1 = guard((1.0 - self.loss_p) * bo + self.loss_p * self.loss_y1, 8.0);
            let d = self.loss_y1 - self.dc_x1 + self.dc_r * self.dc_y1;
            self.dc_x1 = self.loss_y1;
            self.dc_y1 = guard(d, 8.0);
            let p_minus = BORE_REFLECTION * self.dc_y1;
            let s = mouth - 2.0 * p_minus;
            let u = if s > 0.0 && h > 0.0 {
                let h2 = h * h;
                0.5 * (-h2 + (h2 * h2 + 4.0 * h2 * s).sqrt())
            } else {
                0.0
            };
            let p_plus = guard(p_minus + u, 4.0);
            self.dp_prev = mouth - (p_plus + p_minus);
            self.bore.write(p_plus);

            let rad = p_plus + self.rad_k * (p_plus - self.prev);
            self.prev = p_plus;
            let out = 0.3 * self.out_dc.tick(rad);
            for ch in output.iter_mut() {
                ch[i] = super::limit(out);
            }
        }
    }
    fn send_msg(&mut self, msg: Message) {
        self.ports.msg(msg)
    }
}
