//! Waveshaping (first-order antiderivative anti-aliasing) and bit/rate reduction.
use super::{spread, DcBlock, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveMode {
    Tanh,
    Hard,
    Fold,
    Tube,
}

impl DriveMode {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "tanh" | "soft" => Self::Tanh,
            "hard" | "clip" => Self::Hard,
            "fold" => Self::Fold,
            "tube" => Self::Tube,
            _ => return None,
        })
    }
}

const TUBE_BIAS: f64 = 0.3;

/// ln(cosh(x)), overflow-safe.
#[inline(always)]
fn ln_cosh(x: f64) -> f64 {
    let a = x.abs();
    a + (-2.0 * a).exp().ln_1p() - std::f64::consts::LN_2
}

impl DriveMode {
    #[inline(always)]
    fn f(self, x: f64) -> f64 {
        match self {
            Self::Tanh => x.tanh(),
            Self::Hard => x.clamp(-1.0, 1.0),
            Self::Fold => (std::f64::consts::FRAC_PI_2 * x).sin(),
            Self::Tube => (x + TUBE_BIAS).tanh() - TUBE_BIAS.tanh(),
        }
    }
    /// Antiderivative of `f`.
    #[inline(always)]
    fn big_f(self, x: f64) -> f64 {
        match self {
            Self::Tanh => ln_cosh(x),
            Self::Hard => {
                if x.abs() <= 1.0 {
                    0.5 * x * x
                } else {
                    x.abs() - 0.5
                }
            }
            Self::Fold => -std::f64::consts::FRAC_2_PI * (std::f64::consts::FRAC_PI_2 * x).cos(),
            Self::Tube => ln_cosh(x + TUBE_BIAS) - x * TUBE_BIAS.tanh(),
        }
    }
}

/// Waveshaper y = f(gain * x) with first-order ADAA (Parker/Zavalishin/Le Bihan 2016).
/// Adds half a sample of latency. `\tube` is asymmetric (even harmonics) and DC-blocked.
#[derive(Debug, Clone)]
pub struct Drive {
    mode: DriveMode,
    x1: f64,
    f1: f64,
    fx: f64,
    fy: f64,
    dc: DcBlock,
    p: Params<1>,
}

impl Drive {
    pub fn new(mode: DriveMode, p: Params<1>, sr: usize) -> Self {
        Self {
            mode,
            x1: 0.0,
            f1: mode.big_f(0.0),
            fx: f64::NAN,
            fy: 0.0,
            dc: DcBlock::new(10.0, sr),
            p,
        }
    }
}

impl<const N: usize> Node<N> for Drive {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let mode = self.mode;
        for i in 0..N {
            let g = f.get(0, i, 1.0).clamp(0.0, 1000.0) as f64;
            let u = (g * f.input(i) as f64).clamp(-1e4, 1e4);
            let y = if u == self.x1 {
                // constant input (e.g. a per-note control): F(u) == F(x1) is already
                // known and f(u) is cached, so no transcendental is evaluated
                let m = 0.5 * (u + self.x1);
                if m.to_bits() != self.fx.to_bits() {
                    self.fx = m;
                    self.fy = mode.f(m);
                }
                self.fy
            } else {
                let fu = mode.big_f(u);
                let d = u - self.x1;
                let y = if d.abs() > 1e-5 {
                    (fu - self.f1) / d
                } else {
                    mode.f(0.5 * (u + self.x1))
                };
                self.f1 = fu;
                y
            };
            self.x1 = u;
            let y = y as f32;
            out[0][i] = if mode == DriveMode::Tube {
                self.dc.process(y)
            } else {
                y
            };
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}

/// Bit-depth quantisation (`bits` 1..24, fractional allowed) and sample-and-hold
/// downsampling to `rate` Hz (>= sample rate disables it).
#[derive(Debug, Clone)]
pub struct Crush {
    sr: f32,
    phase: f32,
    hold: f32,
    p: Params<2>,
}

impl Crush {
    pub fn new(p: Params<2>, sr: usize) -> Self {
        Self {
            sr: sr.max(1) as f32,
            phase: 1.0,
            hold: 0.0,
            p,
        }
    }
}

impl<const N: usize> Node<N> for Crush {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        for i in 0..N {
            let bits = f.get(0, i, 24.0).clamp(1.0, 24.0);
            let rate = f.get(1, i, self.sr).clamp(1.0, self.sr);
            self.phase += rate / self.sr;
            if self.phase >= 1.0 {
                self.phase -= self.phase.floor();
                self.hold = f.input(i);
            }
            let step = 2.0 / bits.exp2();
            out[0][i] = (self.hold / step).round() * step;
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
