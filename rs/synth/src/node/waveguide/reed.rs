//! Single-reed woodwinds.
//!
//! `Reed` is the STK `Clarinet` structure (cylindrical bore, memoryless reed
//! table) with two changes for robustness: the bell reflection is a one-pole
//! low-pass specified in Hz and bounded to 3..10 harmonics of the note, so the
//! model behaves the same at every sample rate and does not lock into
//! multi-edge square-wave regimes; and breath pressure is normalised to the
//! reed-closing pressure so `stiff` changes the reed character, not the
//! playable input range.
//!
//! `Sax` uses the bowed-string Helmholtz core (see `bow.rs`) as the analogue
//! of a conical bore: the mouthpiece pressure of a conical reed instrument is
//! a rectangular pulse with duty cycle `aperture` (tip/cone length ratio).
use super::{
    bow::HelmholtzCore, clamp_freq, guard, one_pole_phase_delay, param, period_capacity, sane,
    DcBlock, FracDelay, Noise, Ports, TAU,
};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

/// Extra seed noise (relative to breath) so the loop always starts from silence.
const SEED_NOISE: f32 = 1e-3;
const REED_SLOPE: f32 = 0.3;
const BELL_HZ: f32 = 2000.0;
const ASYM_GAIN: f32 = 3.0;

/// Clarinet-like single reed on a cylindrical bore.
/// Input: breath pressure 0..1 (speaks from ~0.65). Params: frequency (Hz),
/// reed stiffness 0..1, breath-noise amount 0..1, reed asymmetry 0..1.
pub struct Reed {
    sr: usize,
    ports: Ports<4>,
    bore: FracDelay,
    bell_p: f32,
    bell_y1: f32,
    noise: Noise,
    dc: DcBlock,
    cached_f: f32,
    delay: f32,
    /// (asym, offset, tanh(offset), level compensation)
    asym_cached: (f32, f32, f32, f32),
}

impl Reed {
    pub fn new(freq: f32, stiff: f32, noise: f32, sr: usize, seed: u32) -> Self {
        let sr = sr.max(1);
        Self {
            sr,
            ports: Ports::new([freq, stiff, noise, 0.0]),
            bore: FracDelay::new(period_capacity(sr, 0.5)),
            bell_p: 0.0,
            bell_y1: 0.0,
            noise: Noise::new(seed),
            dc: DcBlock::new(sr),
            cached_f: -1.0,
            delay: 1.0,
            asym_cached: (-1.0, 0.0, 0.0, 1.0),
        }
    }
    /// Reed asymmetry 0..1 (default 0, the symmetric STK behaviour). A real reed
    /// closes against the lay asymmetrically, so the mouthpiece flow pulse is not
    /// half-wave symmetric. The radiated output is crossfaded toward
    /// `tanh(3 p + 2 asym)` of the normalised bore pressure p: the offset threshold
    /// moves the zero crossings of the square-like wave away from half a period,
    /// adding even harmonics (h2 about -16 dB at 0.5 and -6 dB at 1 in the clarion
    /// register) without changing the oscillation or the pitch.
    pub fn asym(mut self, asym: f32) -> Self {
        self.ports.values[3] = asym;
        self
    }
    pub fn controls(mut self, slots: [Option<usize>; 4]) -> Self {
        self.ports.slots = slots;
        self
    }
}

impl<const N: usize> Node<N> for Reed {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, output: &mut [Buffer<N>]) {
        let (main, bufs) = self.ports.resolve(inputs);
        let sr = self.sr as f32;
        for i in 0..N {
            let breath = main.map_or(0.0, |b| sane(b[i], 0.0, 1.0, 0.0));
            let f = clamp_freq(param(&self.ports, &bufs, 0, i), self.sr);
            if f != self.cached_f {
                self.cached_f = f;
                let fc = BELL_HZ.clamp(3.0 * f, 10.0 * f).min(0.45 * sr);
                self.bell_p = (-TAU * fc / sr).exp();
                let w = TAU * f / sr;
                // Period = 2 * (bore delay + bell phase delay), inverting bell.
                self.delay = (sr / (2.0 * f) - one_pole_phase_delay(self.bell_p, w)).max(1.0);
            }
            let stiff = sane(param(&self.ports, &bufs, 1, i), 0.0, 1.0, 0.5);
            let noise_amt = sane(param(&self.ports, &bufs, 2, i), 0.0, 1.0, 0.0);
            let offset = 0.75 - 0.25 * stiff;
            let closing = (1.0 - offset) / REED_SLOPE;

            let y = self.bore.read(self.delay);
            self.bell_y1 = guard((1.0 - self.bell_p) * y + self.bell_p * self.bell_y1, 8.0);
            let refl = -0.95 * self.bell_y1;
            let p = 0.95 * closing * breath * (1.0 + (noise_amt + SEED_NOISE) * self.noise.next());
            let pd = refl - p;
            let r = (offset - REED_SLOPE * pd).clamp(-1.0, 1.0);
            self.bore.write(guard(p + pd * r, 8.0));

            let asym = sane(param(&self.ports, &bufs, 3, i), 0.0, 1.0, 0.0);
            let out = if asym == 0.0 {
                0.9 / closing * self.dc.tick(y)
            } else {
                if asym != self.asym_cached.0 {
                    // offset 0..2, level compensation fitted for ~constant RMS
                    let y0 = 2.0 * asym;
                    self.asym_cached = (asym, y0, y0.tanh(), 0.35 * (0.71 * y0).exp());
                }
                let (_, y0, t0, k) = self.asym_cached;
                let n = y / closing;
                let shaped = (ASYM_GAIN * n + y0).tanh() - t0;
                0.9 * self.dc.tick((1.0 - asym) * n + asym * k * shaped)
            };
            for ch in output.iter_mut() {
                ch[i] = super::limit(out);
            }
        }
    }
    fn send_msg(&mut self, msg: Message) {
        self.ports.msg(msg)
    }
}

/// Saxophone/oboe-like conical reed (Helmholtz-motion analogue).
/// Input: breath pressure 0..1. Params: frequency (Hz), reed stiffness 0..1,
/// aperture 0.08..0.4 (pulse duty / tip ratio; ~0.12 sax, ~0.08 oboe-ish,
/// larger is rounder), breath-noise amount 0..1.
pub struct Sax {
    sr: usize,
    ports: Ports<4>,
    core: HelmholtzCore,
    noise: Noise,
    dc: DcBlock,
    lp_p: f32,
    lp_y1: f32,
}

impl Sax {
    pub fn new(freq: f32, stiff: f32, aperture: f32, noise: f32, sr: usize, seed: u32) -> Self {
        let sr = sr.max(1);
        Self {
            sr,
            ports: Ports::new([freq, stiff, aperture, noise]),
            core: HelmholtzCore::new(sr),
            noise: Noise::new(seed),
            dc: DcBlock::new(sr),
            lp_p: (-TAU * 5000f32.min(0.4 * sr as f32) / sr as f32).exp(),
            lp_y1: 0.0,
        }
    }
    pub fn controls(mut self, slots: [Option<usize>; 4]) -> Self {
        self.ports.slots = slots;
        self
    }
}

impl<const N: usize> Node<N> for Sax {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, output: &mut [Buffer<N>]) {
        let (main, bufs) = self.ports.resolve(inputs);
        for i in 0..N {
            let breath = main.map_or(0.0, |b| sane(b[i], 0.0, 1.0, 0.0));
            let f = clamp_freq(param(&self.ports, &bufs, 0, i), self.sr);
            let stiff = sane(param(&self.ports, &bufs, 1, i), 0.0, 1.0, 0.5);
            let beta = sane(param(&self.ports, &bufs, 2, i), 0.08, 0.4, 0.12);
            let noise_amt = sane(param(&self.ports, &bufs, 3, i), 0.0, 1.0, 0.0);
            let v = 0.25 * breath * (1.0 + (noise_amt + SEED_NOISE) * self.noise.next());
            // stiff 0..1 maps to normalised force 0.3..1 (lighter falls into octave regimes).
            let force = 0.3 + 0.7 * stiff;
            let (_, reed) = self
                .core
                .tick(v, f, beta, HelmholtzCore::slope(force, beta));
            self.lp_y1 = (1.0 - self.lp_p) * reed + self.lp_p * self.lp_y1;
            let out = 0.6 * self.dc.tick(self.lp_y1);
            for ch in output.iter_mut() {
                ch[i] = super::limit(out);
            }
        }
    }
    fn send_msg(&mut self, msg: Message) {
        self.ports.msg(msg)
    }
}
