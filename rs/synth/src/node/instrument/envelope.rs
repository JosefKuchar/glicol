use super::{spread, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

/// Edge detector. Rising (default): emits the input value for one sample when it crosses
/// from <= 0 to > 0. Falling (`trig \fall`): emits the previous (positive) input value for
/// one sample when it falls from > 0 to <= 0, i.e. a note-off impulse from `~gate`.
#[derive(Debug, Clone)]
pub struct Trig {
    prev: f32,
    fall: bool,
    p: Params<0>,
}
impl Default for Trig {
    fn default() -> Self {
        Self::new()
    }
}
impl Trig {
    pub fn new() -> Self {
        Self {
            prev: 0.0,
            fall: false,
            p: Params::constants([], true),
        }
    }
    pub fn falling() -> Self {
        Self {
            fall: true,
            ..Self::new()
        }
    }
}
impl<const N: usize> Node<N> for Trig {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            let x = f.input(i);
            out[0][i] = if self.fall {
                if self.prev > 0.0 && x <= 0.0 {
                    self.prev
                } else {
                    0.0
                }
            } else if self.prev <= 0.0 && x > 0.0 {
                x
            } else {
                0.0
            };
            self.prev = x;
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Release,
}

/// Gate-driven ADSR with RC-style segments.
///
/// * attack: seconds to rise from 0 to 1 (charging toward 1.5, an analog-style curve);
/// * decay: seconds for the distance to `sustain` to fall by 60 dB;
/// * sustain: level 0..1 while the gate is held;
/// * release: seconds for the level to fall by 60 dB after the gate closes.
///
/// A rising gate retriggers the attack from the current level (no click).
#[derive(Debug, Clone)]
pub struct Envx {
    sr: f64,
    level: f64,
    stage: Stage,
    gate: bool,
    cached: [f32; 4],
    ca: f64,
    cd: f64,
    cr: f64,
    p: Params<4>,
}

const ATTACK_TARGET: f64 = 1.5;

impl Envx {
    pub fn new(p: Params<4>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f64,
            level: 0.0,
            stage: Stage::Idle,
            gate: false,
            cached: [f32::NAN; 4],
            ca: 0.0,
            cd: 0.0,
            cr: 0.0,
            p,
        }
    }
    fn update(&mut self, a: f32, d: f32, r: f32) {
        if a != self.cached[0] {
            // reach 1 from 0 in `a` seconds while charging toward ATTACK_TARGET
            let tau = a as f64 / (ATTACK_TARGET / (ATTACK_TARGET - 1.0)).ln();
            self.ca = if a > 0.0 {
                (-1.0 / (tau * self.sr)).exp()
            } else {
                0.0
            };
            self.cached[0] = a;
        }
        if d != self.cached[1] {
            self.cd = super::t60_coef(d as f64, self.sr);
            self.cached[1] = d;
        }
        if r != self.cached[3] {
            self.cr = super::t60_coef(r as f64, self.sr);
            self.cached[3] = r;
        }
    }
}

impl Envx {
    #[inline(always)]
    fn tick(&mut self, g: bool, s: f64) -> f32 {
        if g && !self.gate {
            self.stage = Stage::Attack;
        } else if !g && self.gate {
            self.stage = Stage::Release;
        }
        self.gate = g;
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Attack => {
                self.level = ATTACK_TARGET + (self.level - ATTACK_TARGET) * self.ca;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level = s + (self.level - s) * self.cd;
                // settle exactly on the sustain level (-200 dB) instead of creeping
                // toward it through subnormal numbers
                if (self.level - s).abs() < 1e-10 {
                    self.level = s;
                }
            }
            Stage::Release => {
                self.level *= self.cr;
                if self.level < 1e-7 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level as f32
    }
}

impl<const N: usize> Node<N> for Envx {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let ctl = |k: usize, i: usize, hi: f32| f.get(k, i, 0.0).clamp(0.0, hi);
        if let (Some(_), Some(_), Some(_), Some(_)) = (
            f.block_const(0),
            f.block_const(1),
            f.block_const(2),
            f.block_const(3),
        ) {
            // controls constant over the block: coefficients once, tight loop
            let s = ctl(2, 0, 1.0) as f64;
            self.update(ctl(0, 0, 600.0), ctl(1, 0, 600.0), ctl(3, 0, 600.0));
            for i in 0..N {
                out[0][i] = self.tick(f.input(i) > 0.0, s);
            }
        } else {
            for i in 0..N {
                let s = ctl(2, i, 1.0) as f64;
                self.update(ctl(0, i, 600.0), ctl(1, i, 600.0), ctl(3, i, 600.0));
                out[0][i] = self.tick(f.input(i) > 0.0, s);
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
