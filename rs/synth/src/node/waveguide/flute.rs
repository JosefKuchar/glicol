//! Jet-driven flute (after STK `Flute`, Cook/Karjalainen/Smith): breath
//! pressure minus a bore reflection travels down a jet delay, through the
//! cubic jet table `x(x^2-1)`, and drives a lossy bore delay line.
//!
//! Differences from STK, for robust tuning: the bore is a non-inverting
//! (open-open) loop tuned to the note itself with a loss low-pass and DC
//! blocker that scale with the note, so the model is scale-invariant; the
//! jet delay is a fraction of the period, and the pitch pull caused by the
//! jet path (a function of that fraction only) is compensated.
//!
//! Output: the jet-drive loop with a jet delay of ~half a period settles into
//! a half-wave-symmetric (odd-harmonic, closed-pipe-like) bore wave. A real
//! flute's jet is offset from the labium, so the flow it injects is strongly
//! asymmetric and an open-open flute radiates all harmonics (h2 within a few
//! dB of h1). The output is therefore the radiated jet flow
//! `tanh(JET_GAIN * deflection + JET_OFFSET)` (deflection = jet-delay output
//! minus the breath bias), which is locked to the loop's oscillation but has
//! a duty cycle away from 1/2: h2 is ~7 dB, h3 ~12 dB below h1.
use super::{
    clamp_freq, first_order_phase_delay, guard, one_pole_phase_delay, param, period_capacity, sane,
    DcBlock, FracDelay, Noise, Ports, TAU,
};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

const LOSS_HARMONICS: f32 = 6.0;
const JET_REFLECTION: f32 = 0.5;
const END_REFLECTION: f32 = 0.5;
const SEED_NOISE: f32 = 1e-3;
/// Radiated jet flow: gain on the jet deflection and offset from the labium.
const JET_GAIN: f32 = 4.0;
const JET_OFFSET: f32 = 3.0;
/// Output level comparable to the earlier bore-pressure output.
const OUT_GAIN: f32 = 0.8;

/// Jet ratio (jet delay / period) for `jet` in 0..1.
#[inline]
fn jet_ratio(jet: f32) -> f32 {
    0.46 + 0.08 * jet
}
/// Measured pitch pull (cents) of the jet path as a function of jet ratio.
#[inline]
fn jet_pull_cents(jr: f32) -> f32 {
    -750.0 * (jr - 0.5) - 7.0
}

/// Flute. Input: breath pressure 0..1 (speaks for ~0.7..1). Params: frequency
/// (Hz), jet 0..1 (jet length; lower is brighter/edgier), breath noise 0..1.
pub struct Flute {
    sr: usize,
    ports: Ports<3>,
    bore: FracDelay,
    jet: FracDelay,
    loss_p: f32,
    loss_y1: f32,
    dc_r: f32,
    dc_x1: f32,
    dc_y1: f32,
    out_dc: DcBlock,
    noise: Noise,
    cached: (f32, f32),
    delays: (f32, f32),
}

impl Flute {
    pub fn new(freq: f32, jet: f32, noise: f32, sr: usize, seed: u32) -> Self {
        let sr = sr.max(1);
        Self {
            sr,
            ports: Ports::new([freq, jet, noise]),
            bore: FracDelay::new(period_capacity(sr, 1.2)),
            jet: FracDelay::new(period_capacity(sr, 1.0)),
            loss_p: 0.0,
            loss_y1: 0.0,
            dc_r: 0.0,
            dc_x1: 0.0,
            dc_y1: 0.0,
            out_dc: DcBlock::new(sr),
            noise: Noise::new(seed),
            cached: (-1.0, -1.0),
            delays: (1.0, 1.0),
        }
    }
    pub fn controls(mut self, slots: [Option<usize>; 3]) -> Self {
        self.ports.slots = slots;
        self
    }
}

impl<const N: usize> Node<N> for Flute {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, output: &mut [Buffer<N>]) {
        let (main, bufs) = self.ports.resolve(inputs);
        let sr = self.sr as f32;
        for i in 0..N {
            let breath = main.map_or(0.0, |b| sane(b[i], 0.0, 1.0, 0.0));
            let f = clamp_freq(param(&self.ports, &bufs, 0, i), self.sr);
            let jet = sane(param(&self.ports, &bufs, 1, i), 0.0, 1.0, 0.5);
            if (f, jet) != self.cached {
                self.cached = (f, jet);
                let jr = jet_ratio(jet);
                let fb = f * 2f32.powf(-jet_pull_cents(jr) / 1200.0);
                self.loss_p = (-TAU * (LOSS_HARMONICS * fb).min(0.45 * sr) / sr).exp();
                self.dc_r = (-TAU * 0.1 * fb / sr).exp();
                let w = TAU * fb / sr;
                let bore = sr / fb
                    - one_pole_phase_delay(self.loss_p, w)
                    - first_order_phase_delay(1.0, -1.0, -self.dc_r, w);
                let bore = bore.max(2.0);
                self.delays = (bore, (bore * jr).max(1.0));
            }
            let noise_amt = sane(param(&self.ports, &bufs, 2, i), 0.0, 1.0, 0.0);

            let p = 1.35 * breath;
            let rand = p * (noise_amt + SEED_NOISE) * self.noise.next();
            let bore_out = self.bore.read(self.delays.0);
            self.loss_y1 = guard(
                (1.0 - self.loss_p) * bore_out + self.loss_p * self.loss_y1,
                8.0,
            );
            let t = self.loss_y1 - self.dc_x1 + self.dc_r * self.dc_y1;
            self.dc_x1 = self.loss_y1;
            self.dc_y1 = guard(t, 8.0);
            let x = self.jet.read(self.delays.1);
            self.jet.write(guard(p + rand - JET_REFLECTION * t, 8.0));
            let jt = (x * (x * x - 1.0)).clamp(-1.0, 1.0);
            self.bore.write(guard(jt + END_REFLECTION * t, 8.0));

            // radiated flow of the offset jet (see the module docs)
            let flow = (JET_GAIN * (x - p) + JET_OFFSET).tanh() - JET_OFFSET.tanh();
            let out = OUT_GAIN * self.out_dc.tick(flow);
            for ch in output.iter_mut() {
                ch[i] = super::limit(out);
            }
        }
    }
    fn send_msg(&mut self, msg: Message) {
        self.ports.msg(msg)
    }
}
