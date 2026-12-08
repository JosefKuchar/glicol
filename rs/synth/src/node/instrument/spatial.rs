//! Modulated-delay and reverberation effects (mono in, mono out).
use super::{flush, sin_turns, spread, DelayLine, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

const CHORUS_BASE_MS: [f32; 3] = [7.0, 10.5, 14.0];

/// Three-tap modulated-delay chorus/ensemble. rate: LFO Hz, depth: peak-to-peak delay
/// sweep in ms (0..10), mix: wet fraction. Taps' LFOs are 120 degrees apart.
#[derive(Debug, Clone)]
pub struct Chorus {
    sr: f32,
    line: DelayLine,
    phase: f32,
    p: Params<3>,
}

impl Chorus {
    pub fn new(p: Params<3>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            line: DelayLine::new((sr as f32 * 0.030) as usize),
            phase: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Chorus {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let ms = self.sr * 0.001;
        for i in 0..N {
            let rate = f.get(0, i, 0.5).clamp(0.0, 20.0);
            let depth = f.get(1, i, 2.0).clamp(0.0, 10.0);
            let mix = f.get(2, i, 0.5).clamp(0.0, 1.0);
            let x = f.input(i);
            self.line.push(x);
            let mut wet = 0.0;
            for (k, base) in CHORUS_BASE_MS.iter().enumerate() {
                let lfo = sin_turns(self.phase + k as f32 / 3.0);
                wet += self.line.read((base + 0.5 * depth * lfo) * ms);
            }
            wet *= 1.0 / 3.0;
            out[0][i] = x + mix * (wet - x);
            self.phase += rate / self.sr;
            self.phase -= self.phase.floor();
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Longest comb/echo delay (ms).
pub const COMB_MAX_MS: f32 = 2000.0;
/// Default capacity (ms) for a signal-driven delay time without a declared maximum.
pub const COMB_SIGNAL_MS: f32 = 100.0;

/// Feedback comb / echo y[n] = x[n] + fb * LP(y[n - ms]), fractional delay (linear
/// interpolation), one-pole damping (0 = none .. 0.99) inside the loop; |fb| < 1.
/// The delay line holds `max_ms` (the constant delay, or the declared maximum for a
/// signal delay; 100 ms by default), allocated at construction.
#[derive(Debug, Clone)]
pub struct Comb {
    sr: f32,
    max_ms: f32,
    line: DelayLine,
    lp: f32,
    p: Params<4>,
}

impl Comb {
    pub fn new(p: Params<4>, sr: usize) -> Self {
        let max_ms = if p.is_signal(0) {
            if p.value(3) > 0.0 {
                p.value(3)
            } else {
                COMB_SIGNAL_MS
            }
        } else {
            p.value(0).max(p.value(3))
        }
        .clamp(0.0, COMB_MAX_MS);
        Self {
            sr: sr.max(1) as f32,
            max_ms,
            line: DelayLine::new((sr as f32 * max_ms * 0.001) as usize + 2),
            lp: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Comb {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let ms = self.sr * 0.001;
        for i in 0..N {
            let d = f.get(0, i, 10.0).clamp(0.0, self.max_ms) * ms;
            let fb = f.get(1, i, 0.0).clamp(-0.999, 0.999);
            let damp = f.get(2, i, 0.0).clamp(0.0, 0.99);
            let delayed = self.line.read(d);
            self.lp = flush(delayed + damp * (self.lp - delayed));
            let y = f.input(i) + fb * self.lp;
            self.line.push(y);
            out[0][i] = y;
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Leslie-style rotary speaker. speed 0..1 morphs chorale (horn 0.8 Hz, drum 0.67 Hz) to
/// tremolo (horn 6.7 Hz, drum 5.7 Hz); rotors follow with inertia (horn ~0.7 s, drum
/// ~2.5 s time constants). An 800 Hz one-pole crossover splits horn/drum; each rotor applies
/// amplitude modulation and Doppler (modulated delay). mix: wet fraction.
#[derive(Debug, Clone)]
pub struct Rotary {
    sr: f32,
    horn: DelayLine,
    drum: DelayLine,
    lp: f32,
    lp_coef: f32,
    rate: [f32; 2],
    phase: [f32; 2],
    smooth: [f32; 2],
    started: bool,
    p: Params<2>,
}

const ROTOR_SLOW: [f32; 2] = [0.8, 0.67];
const ROTOR_FAST: [f32; 2] = [6.7, 5.7];
const ROTOR_TAU: [f32; 2] = [0.7, 2.5];
const ROTOR_DELAY_MS: [f32; 2] = [0.45, 0.3];
const ROTOR_AM: [f32; 2] = [0.35, 0.2];

impl Rotary {
    pub fn new(p: Params<2>, sr: usize) -> Self {
        let srf = sr.max(1) as f32;
        let smooth = [
            1.0 - (-1.0 / (ROTOR_TAU[0] * srf)).exp(),
            1.0 - (-1.0 / (ROTOR_TAU[1] * srf)).exp(),
        ];
        Self {
            sr: srf,
            horn: DelayLine::new((srf * 0.004) as usize),
            drum: DelayLine::new((srf * 0.004) as usize),
            lp: 0.0,
            lp_coef: 1.0 - (-std::f32::consts::TAU * 800.0 / srf).exp(),
            rate: [0.0; 2],
            phase: [0.0, 0.25],
            smooth,
            started: false,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Rotary {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let ms = self.sr * 0.001;
        for i in 0..N {
            let speed = f.get(0, i, 0.0).clamp(0.0, 1.0);
            let mix = f.get(1, i, 1.0).clamp(0.0, 1.0);
            for r in 0..2 {
                let target = ROTOR_SLOW[r] + speed * (ROTOR_FAST[r] - ROTOR_SLOW[r]);
                if self.started {
                    self.rate[r] += self.smooth[r] * (target - self.rate[r]);
                } else {
                    self.rate[r] = target;
                }
            }
            self.started = true;
            let x = f.input(i);
            self.lp += self.lp_coef * (x - self.lp);
            self.lp = flush(self.lp);
            let low = self.lp;
            let high = x - low;
            self.horn.push(high);
            self.drum.push(low);
            let mut wet = 0.0;
            for (r, line) in [&self.horn, &self.drum].into_iter().enumerate() {
                let c = sin_turns(self.phase[r] + 0.25); // cos
                let delay = (1.0 + ROTOR_DELAY_MS[r] * (1.0 - c)) * ms;
                wet += line.read(delay) * (1.0 - ROTOR_AM[r] + ROTOR_AM[r] * c);
            }
            out[0][i] = x + mix * (wet - x);
            for r in 0..2 {
                self.phase[r] += self.rate[r] / self.sr;
                self.phase[r] -= self.phase[r].floor();
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

const ROOM_LINES: usize = 8;
const ROOM_MS: [f32; ROOM_LINES] = [29.7, 37.1, 41.1, 43.7, 53.3, 59.3, 61.7, 71.3];
const DIFFUSER_MS: [f32; 3] = [4.7, 3.1, 1.9];

/// Small 8-line feedback delay network (Hadamard mixing) with three input allpass
/// diffusers. size 0..1 scales the delay lengths (fixed at construction), decay is the
/// broadband T60 in seconds, damp 0..1 a one-pole low-pass in each line, mix wet fraction.
#[derive(Debug, Clone)]
pub struct Room {
    sr: f32,
    lines: Vec<DelayLine>,
    len: [usize; ROOM_LINES],
    lp: [f32; ROOM_LINES],
    gain: [f32; ROOM_LINES],
    diff: Vec<(DelayLine, usize)>,
    cached: f32,
    p: Params<4>,
}

impl Room {
    pub fn new(p: Params<4>, sr: usize) -> Self {
        let srf = sr.max(1) as f32;
        let scale = 0.3 + 0.7 * p.value(0).clamp(0.0, 1.0);
        let mut len = [1; ROOM_LINES];
        let mut lines = Vec::with_capacity(ROOM_LINES);
        for (k, ms) in ROOM_MS.iter().enumerate() {
            len[k] = ((ms * scale * 0.001 * srf) as usize).max(2 + k);
            lines.push(DelayLine::new(len[k]));
        }
        let diff = DIFFUSER_MS
            .iter()
            .map(|ms| {
                let n = ((ms * scale * 0.001 * srf) as usize).max(1);
                (DelayLine::new(n), n)
            })
            .collect();
        Self {
            sr: srf,
            lines,
            len,
            lp: [0.0; ROOM_LINES],
            gain: [0.0; ROOM_LINES],
            diff,
            cached: f32::NAN,
            p,
        }
    }
}

#[inline(always)]
fn hadamard8(v: &mut [f32; 8]) {
    let mut h = 1;
    while h < 8 {
        for i in (0..8).step_by(2 * h) {
            for j in i..i + h {
                let (a, b) = (v[j], v[j + h]);
                v[j] = a + b;
                v[j + h] = a - b;
            }
        }
        h *= 2;
    }
    let s = 1.0 / (8.0f32).sqrt();
    for x in v.iter_mut() {
        *x *= s;
    }
}

impl<const N: usize> Node<N> for Room {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        const SIGNS: [f32; 8] = [1.0, -1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0];
        for i in 0..N {
            let decay = f.get(1, i, 1.0).clamp(0.05, 30.0);
            let damp = f.get(2, i, 0.3).clamp(0.0, 0.95);
            let mix = f.get(3, i, 0.3).clamp(0.0, 1.0);
            if decay != self.cached {
                for k in 0..ROOM_LINES {
                    self.gain[k] = super::t60_coef(decay as f64, self.sr as f64)
                        .powf(self.len[k] as f64) as f32;
                }
                self.cached = decay;
            }
            let x = f.input(i);
            // input diffusion (Schroeder allpasses, g = 0.6)
            let mut d = x;
            for (line, n) in self.diff.iter_mut() {
                let delayed = line.tap(*n);
                let v = d + 0.6 * delayed;
                line.push(flush(v));
                d = delayed - 0.6 * v;
            }
            let mut v = [0.0f32; 8];
            for k in 0..ROOM_LINES {
                let s = self.lines[k].tap(self.len[k]);
                self.lp[k] = flush(s + damp * (self.lp[k] - s));
                v[k] = self.lp[k] * self.gain[k];
            }
            let mut wet = 0.0;
            for k in 0..ROOM_LINES {
                wet += v[k] * SIGNS[k];
            }
            hadamard8(&mut v);
            for k in 0..ROOM_LINES {
                self.lines[k].push(v[k] + 0.35 * d * SIGNS[(k + 3) % 8]);
            }
            out[0][i] = x + mix * (wet * 0.5 - x);
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
