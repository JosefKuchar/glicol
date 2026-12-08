//! Bowed string (STK `Bowed`, after McIntyre/Schumacher/Woodhouse and Smith):
//! velocity waves on two delay segments split at the bow point, a memoryless
//! friction (bow) table, a lossy bridge reflection, and an optional fixed body.
//!
//! The same Helmholtz-motion core drives [`super::Sax`]: a conical-bore reed
//! instrument oscillates in the acoustic analogue of Helmholtz motion (the
//! mouthpiece pressure is a rectangular pulse whose duty cycle is the ratio of
//! the missing cone tip to the whole cone), so the sax taps the bow-point
//! velocity of this core instead of the bridge signal.
use super::{
    clamp_freq, guard, one_pole_phase_delay, param, period_capacity, sane, Biquad, DcBlock,
    FracDelay, Noise, Ports, TAU,
};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

/// Body resonances for `body = 1` (violin-like): (Hz, Q, gain).
/// Frequencies are divided by the body scale (1.15 viola, ~2.3 cello, ~4 bass).
const BODY_MODES: [(f32, f32, f32); 7] = [
    (275.0, 12.0, 1.0),  // A0 air mode
    (460.0, 18.0, 0.8),  // B1-
    (540.0, 18.0, 1.0),  // B1+
    (700.0, 10.0, 0.45), // upper low modes
    (1100.0, 6.0, 0.35),
    (2500.0, 1.6, 0.8), // bridge hill
    (4200.0, 2.5, 0.3),
];
const BODY_DIRECT: f32 = 0.25;
/// Bridge loss filter corner (one pole), Hz, and reflection gain.
const LOSS_CORNER: f32 = 4000.0;
const LOSS_GAIN: f32 = 0.95;
/// Empirical tuning offset: the Helmholtz corner travels slightly faster
/// than the loss filter's phase delay at f0 suggests (seconds).
const CORNER_LEAD: f32 = 4.5e-6;

/// Two-segment string with a friction junction (shared by `bow` and `sax`).
pub(crate) struct HelmholtzCore {
    sr: usize,
    neck: FracDelay,
    bridge: FracDelay,
    loss_p: f32,
    loss_y1: f32,
    cached: (f32, f32),
    delays: (f32, f32),
}

impl HelmholtzCore {
    pub fn new(sr: usize) -> Self {
        let corner = LOSS_CORNER.min(sr as f32 * 0.2);
        Self {
            sr,
            neck: FracDelay::new(period_capacity(sr, 1.0)),
            bridge: FracDelay::new(period_capacity(sr, 1.0)),
            loss_p: (-TAU * corner / sr as f32).exp(),
            loss_y1: 0.0,
            cached: (-1.0, -1.0),
            delays: (1.0, 1.0),
        }
    }
    /// Friction-table slope from normalised force 0..1 and bow position:
    /// 3 (light) .. 0.3 (heavy) at beta = 0.15, scaled with beta to follow
    /// the Schelleng wedge (nearer the bridge needs more force).
    #[inline]
    pub fn slope(force: f32, beta: f32) -> f32 {
        3.0 * (0.1f32).powf(force) * (beta / 0.15)
    }
    /// One sample. `v` is bow velocity; returns (bridge velocity, bow-point velocity).
    #[inline]
    pub fn tick(&mut self, v: f32, f: f32, beta: f32, slope: f32) -> (f32, f32) {
        if (f, beta) != self.cached {
            self.cached = (f, beta);
            let sr = self.sr as f32;
            let w = TAU * f / sr;
            let total = (sr / f - one_pole_phase_delay(self.loss_p, w) + CORNER_LEAD * sr).max(2.0);
            // Keep at least ~2.5 samples between bow and bridge (high notes at low sr).
            let db = (beta * total)
                .max(2.5f32.min(0.3 * total))
                .clamp(1.0, total - 1.0);
            self.delays = (db, (total - db).max(1.0));
        }
        let bridge_out = self.bridge.read(self.delays.0);
        let nut_out = self.neck.read(self.delays.1);
        self.loss_y1 = guard(
            (1.0 - self.loss_p) * bridge_out + self.loss_p * self.loss_y1,
            8.0,
        );
        let bridge_refl = -LOSS_GAIN * self.loss_y1;
        let nut_refl = -nut_out;
        let string_v = bridge_refl + nut_refl;
        let dv = v - string_v;
        // STK BowTable: (|slope * dv| + 0.75)^-4, clipped to 1.
        let s = (dv * slope).abs() + 0.75;
        let s2 = s * s;
        let new_v = dv * (1.0 / (s2 * s2)).min(1.0);
        self.neck.write(guard(bridge_refl + new_v, 8.0));
        self.bridge.write(guard(nut_refl + new_v, 8.0));
        (bridge_out, string_v + new_v)
    }
}

struct Body {
    modes: [Biquad; 7],
    gains: [f32; 7],
    scale: f32,
}

impl Body {
    fn new() -> Self {
        Self {
            modes: [Biquad::default(); 7],
            gains: [0.0; 7],
            scale: f32::NAN,
        }
    }
    /// Retune the modes for a body scale (> 0); filter states are kept, so a
    /// modulated scale glides without clicks.
    fn retune(&mut self, scale: f32, sr: usize) {
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        for (k, &(f, q, g)) in BODY_MODES.iter().enumerate() {
            let f = f / scale;
            if f < sr as f32 * 0.45 {
                let fresh = Biquad::bandpass(f, q, sr);
                self.modes[k].b0 = fresh.b0;
                self.modes[k].b1 = fresh.b1;
                self.modes[k].b2 = fresh.b2;
                self.modes[k].a1 = fresh.a1;
                self.modes[k].a2 = fresh.a2;
                self.gains[k] = g;
            } else {
                self.gains[k] = 0.0;
            }
        }
    }
}

/// Bowed string. Input: bow velocity 0..1. Params: frequency (Hz), bow force
/// 0..1, bow position 0.05..0.5 (fraction of the string from the bridge), body
/// scale 0..5 (0 disables the built-in body; a signal is evaluated per sample and
/// retunes the body modes whenever it changes, values <= 0 bypass the body).
pub struct Bow {
    sr: usize,
    ports: Ports<4>,
    core: HelmholtzCore,
    body: Body,
    dc: DcBlock,
    noise: Noise,
}

impl Bow {
    pub fn new(freq: f32, force: f32, pos: f32, body: f32, sr: usize, seed: u32) -> Self {
        let sr = sr.max(1);
        let mut b = Body::new();
        if body.is_finite() && body > 0.0 {
            b.retune(body, sr);
        }
        Self {
            sr,
            ports: Ports::new([freq, force, pos, if body.is_finite() { body } else { 0.0 }]),
            core: HelmholtzCore::new(sr),
            body: b,
            dc: DcBlock::new(sr),
            noise: Noise::new(seed),
        }
    }
    /// Signal slots for frequency, force, position and (optionally) body scale.
    pub fn controls(mut self, slots: [Option<usize>; 3]) -> Self {
        self.ports.slots[..3].copy_from_slice(&slots);
        self
    }
    pub fn body_control(mut self, slot: Option<usize>) -> Self {
        self.ports.slots[3] = slot;
        self
    }
}

impl<const N: usize> Node<N> for Bow {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, output: &mut [Buffer<N>]) {
        let (main, bufs) = self.ports.resolve(inputs);
        for i in 0..N {
            let vel = main.map_or(0.0, |b| sane(b[i], 0.0, 1.0, 0.0));
            let f = clamp_freq(param(&self.ports, &bufs, 0, i), self.sr);
            let beta = sane(param(&self.ports, &bufs, 2, i), 0.05, 0.5, 0.12);
            let force = sane(param(&self.ports, &bufs, 1, i), 0.0, 1.0, 0.5);
            let v = 0.25 * vel * (1.0 + 1e-3 * self.noise.next());
            let (bridge, _) = self
                .core
                .tick(v, f, beta, HelmholtzCore::slope(force, beta));

            let mut out = bridge;
            let scale = sane(param(&self.ports, &bufs, 3, i), 0.0, 5.0, 0.0);
            if scale > 0.0 {
                let body = &mut self.body;
                body.retune(scale.max(0.05), self.sr);
                let mut acc = BODY_DIRECT * out;
                for (m, g) in body.modes.iter_mut().zip(body.gains) {
                    if g != 0.0 {
                        acc += g * m.tick(out);
                    }
                }
                out = acc;
            }
            let out = 0.6 * self.dc.tick(out);
            for ch in output.iter_mut() {
                ch[i] = super::limit(out);
            }
        }
    }
    fn send_msg(&mut self, msg: Message) {
        self.ports.msg(msg)
    }
}
