//! Source primitives: unison saw/square bank, glottal pulse, 808-style metal bank, 2-op PM.
use super::{hash_unit, sin_poly, sin_turns, spread, Params};
use crate::node::oscillator::{phase_step, poly_blep};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;
use std::f32::consts::PI;

pub const MAX_UNISON: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnisonWave {
    Saw,
    Square,
}

/// PolyBLEP saw/square bank with symmetric detune (outer voices at +-detune cents),
/// fixed-seeded start phases and 1/sqrt(voices) loudness normalisation.
#[derive(Debug, Clone)]
pub struct Unison {
    wave: UnisonWave,
    sr: usize,
    phase: [f32; MAX_UNISON],
    mult: [f32; MAX_UNISON],
    voices: usize,
    norm: f32,
    cached: (f32, f32),
    p: Params<3>,
}

impl Unison {
    pub fn new(wave: UnisonWave, p: Params<3>, sr: usize) -> Self {
        let mut phase = [0.0; MAX_UNISON];
        for (k, ph) in phase.iter_mut().enumerate() {
            *ph = hash_unit(31 + k as u64);
        }
        Self {
            wave,
            sr: sr.max(1),
            phase,
            mult: [1.0; MAX_UNISON],
            voices: 1,
            norm: 1.0,
            cached: (f32::NAN, f32::NAN),
            p,
        }
    }
}

#[inline(always)]
fn blep_saw(ph: f32, dt: f32) -> f32 {
    2.0 * ph - 1.0 - poly_blep(ph, dt)
}

impl<const N: usize> Node<N> for Unison {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            let freq = f.get(0, i, 0.0);
            let voices = f.get(1, i, 1.0).round().clamp(1.0, MAX_UNISON as f32);
            let detune = f.get(2, i, 0.0).clamp(0.0, 1200.0);
            if (voices, detune) != self.cached {
                self.voices = voices as usize;
                for k in 0..self.voices {
                    let pos = if self.voices == 1 {
                        0.0
                    } else {
                        2.0 * k as f32 / (self.voices - 1) as f32 - 1.0
                    };
                    self.mult[k] = (pos * detune / 1200.0).exp2();
                }
                self.norm = 1.0 / (self.voices as f32).sqrt();
                self.cached = (voices, detune);
            }
            let base = phase_step(freq, self.sr);
            let max_step = 0.499 / self.mult[self.voices - 1].max(1.0);
            let base = base.clamp(-max_step, max_step);
            let dt0 = base.abs();
            let mut acc = 0.0;
            let square = self.wave == UnisonWave::Square;
            for (ph, m) in self.phase[..self.voices].iter_mut().zip(self.mult) {
                let step = base * m;
                let dt = dt0 * m;
                let p = *ph;
                acc += blep_saw(p, dt);
                if square {
                    let p2 = if p < 0.5 { p + 0.5 } else { p - 0.5 };
                    acc -= blep_saw(p2, dt);
                }
                let next = p + step;
                *ph = next - next.floor();
            }
            out[0][i] = acc * self.norm;
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Glottal flow-derivative source (Rosenberg-type pulse).
/// Opening phase lasts `shape*oq` of the period, closing phase the rest of `oq`; the abrupt
/// closure (a step of +1 after normalisation to a -1 negative peak) is PolyBLEP-corrected.
#[derive(Debug, Clone)]
pub struct Glottal {
    sr: usize,
    phase: f32,
    p: Params<3>,
}

impl Glottal {
    pub fn new(p: Params<3>, sr: usize) -> Self {
        Self {
            sr: sr.max(1),
            phase: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Glottal {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            let step = phase_step(f.get(0, i, 0.0), self.sr).max(0.0);
            let oq = f.get(1, i, 0.6).clamp(0.1, 0.95).max(4.0 * step).min(0.98);
            let shape = f.get(2, i, 0.6).clamp(0.3, 0.9);
            let tp = shape * oq;
            let tn = (oq - tp).max(step * 1.5).max(1e-4);
            let tp = oq - tn;
            let ph = self.phase;
            let mut y = if ph < tp {
                // opening: d/dphi 0.5(1 - cos(pi ph/tp)), normalised by the closing peak pi/(2 tn)
                tn / tp * sin_poly(PI * ph / tp)
            } else if ph < oq {
                -sin_poly(0.5 * PI * (ph - tp) / tn)
            } else {
                0.0
            };
            y += 0.5 * poly_blep((ph - oq).rem_euclid(1.0), step);
            out[0][i] = y;
            let next = ph + step;
            self.phase = next - next.floor();
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// TR-808 style metallic source: six PolyBLEP squares at 205.3, 304.4, 369.6, 522.7, 540
/// and 800 Hz when freq = 205.3 (ratios fixed, all scale with freq), summed and normalised.
#[derive(Debug, Clone)]
pub struct Metal {
    sr: usize,
    phase: [f32; 6],
    p: Params<1>,
}

const METAL_RATIOS: [f32; 6] = [1.0, 1.4827, 1.8003, 2.5460, 2.6303, 3.8967];

impl Metal {
    pub fn new(p: Params<1>, sr: usize) -> Self {
        let mut phase = [0.0; 6];
        for (k, ph) in phase.iter_mut().enumerate() {
            *ph = hash_unit(77 + k as u64);
        }
        Self {
            sr: sr.max(1),
            phase,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Metal {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            let base = phase_step(f.get(0, i, 0.0) * METAL_RATIOS[5], self.sr) / METAL_RATIOS[5];
            let mut acc = 0.0;
            for (ph, r) in self.phase.iter_mut().zip(METAL_RATIOS) {
                let step = base * r;
                let dt = step.abs();
                let p = *ph;
                let p2 = if p < 0.5 { p + 0.5 } else { p - 0.5 };
                acc += blep_saw(p, dt) - blep_saw(p2, dt);
                let next = p + step;
                *ph = next - next.floor();
            }
            out[0][i] = acc / 6.0;
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Two-operator phase modulation (DX-style): carrier sin(2 pi phi_c + index*m),
/// modulator m = sin(2 pi phi_m + fb * mean(m[n-1], m[n-2])) at freq*ratio.
#[derive(Debug, Clone)]
pub struct Pm {
    sr: usize,
    pc: f32,
    pmod: f32,
    m1: f32,
    m2: f32,
    p: Params<4>,
}

impl Pm {
    pub fn new(p: Params<4>, sr: usize) -> Self {
        Self {
            sr: sr.max(1),
            pc: 0.0,
            pmod: 0.0,
            m1: 0.0,
            m2: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Pm {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let inv_tau = 1.0 / std::f32::consts::TAU;
        for i in 0..N {
            let freq = f.get(0, i, 0.0);
            let ratio = f.get(1, i, 1.0).clamp(0.0, 64.0);
            let index = f.get(2, i, 0.0).clamp(-64.0, 64.0);
            let fb = f.get(3, i, 0.0).clamp(0.0, 2.0);
            let m = sin_turns(self.pmod + fb * 0.5 * (self.m1 + self.m2) * inv_tau);
            self.m2 = self.m1;
            self.m1 = m;
            out[0][i] = sin_turns(self.pc + index * m * inv_tau);
            self.pc = (self.pc + phase_step(freq, self.sr)).rem_euclid(1.0);
            self.pmod = (self.pmod + phase_step(freq * ratio, self.sr)).rem_euclid(1.0);
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
