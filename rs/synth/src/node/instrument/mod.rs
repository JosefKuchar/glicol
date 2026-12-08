//! Self-contained, per-sample instrument primitives (resonators, waveguides, filters,
//! envelopes and effects). Every node keeps its recursion internal so feedback is
//! sample-accurate regardless of the graph block size.
//!
//! Parameters are either constants or signal references. Effects receive the chain input
//! first in their input order, followed by referenced controls in parameter order.
use crate::{Buffer, Input, Message};
use hashbrown::HashMap;

mod dynamics;
mod envelope;
mod extra;
mod filters;
mod modal;
mod oscillators;
mod spatial;
mod string;

pub use dynamics::{Crush, Drive, DriveMode};
pub use envelope::{Envx, Trig};
pub use extra::{Additive, Dust, LfNoise, Math, MathOp, ADDITIVE_PARTIALS, MATH_LIMIT};
pub use filters::{Formant, Ladder, Svf, SvfMode};
pub use modal::{ModeTable, Modes, MAX_MODES};
pub use oscillators::{Glottal, Metal, Pm, Unison, UnisonWave};
pub use spatial::{Chorus, Comb, Room, Rotary};
pub use string::KsString;

/// Constant-or-signal parameters plus the input order bookkeeping shared by all primitives.
#[derive(Debug, Clone)]
pub struct Params<const K: usize> {
    values: [f32; K],
    slots: [Option<usize>; K],
    order: Vec<usize>,
    effect: bool,
}

impl<const K: usize> Params<K> {
    /// `slots[k]` is the index of parameter `k` within the node's reference list.
    pub fn new(values: [f32; K], slots: [Option<usize>; K], effect: bool) -> Self {
        Self {
            values,
            slots,
            order: Vec::with_capacity(K + 1),
            effect,
        }
    }
    pub fn constants(values: [f32; K], effect: bool) -> Self {
        Self::new(values, [None; K], effect)
    }
    pub fn value(&self, k: usize) -> f32 {
        self.values[k]
    }
    pub fn slot(&self, k: usize) -> Option<usize> {
        self.slots[k]
    }
    pub fn is_signal(&self, k: usize) -> bool {
        self.slots[k].is_some()
    }
    pub(crate) fn handle(&mut self, msg: Message) {
        match msg {
            Message::SetToNumber(k, v) if (k as usize) < K => self.values[k as usize] = v,
            Message::Index(id) => self.order.push(id),
            Message::IndexOrder(pos, id) => self.order.insert(pos.min(self.order.len()), id),
            Message::ResetOrder => self.order.clear(),
            _ => {}
        }
    }
    /// Resolve inputs once per block; per-sample access is then a slice index.
    pub(crate) fn frame<'a, const N: usize>(
        &self,
        inputs: &'a HashMap<usize, Input<N>>,
    ) -> Frame<'a, K> {
        let lookup = |pos: usize| -> Option<&'a [f32]> {
            self.order
                .get(pos)
                .and_then(|id| inputs.get(id))
                .and_then(|input| input.buffers().first())
                .map(|b| &b[..])
        };
        let skip = usize::from(self.effect);
        let mut refs = [None; K];
        for (r, slot) in refs.iter_mut().zip(self.slots) {
            *r = slot.and_then(|s| lookup(s + skip));
        }
        Frame {
            main: if self.effect { lookup(0) } else { None },
            refs,
            values: self.values,
        }
    }
}

pub(crate) struct Frame<'a, const K: usize> {
    main: Option<&'a [f32]>,
    refs: [Option<&'a [f32]>; K],
    values: [f32; K],
}

impl<const K: usize> Frame<'_, K> {
    /// Parameter `k` at sample `i`; non-finite control values fall back to `fallback`.
    #[inline(always)]
    pub fn get(&self, k: usize, i: usize, fallback: f32) -> f32 {
        let v = match self.refs[k] {
            Some(b) => b[i],
            None => self.values[k],
        };
        if v.is_finite() {
            v
        } else {
            fallback
        }
    }
    /// `Some(value)` when parameter `k` is a constant or a signal that holds the same
    /// (bit-identical) value for the whole block, so per-sample work can be hoisted.
    /// Non-finite signal values return `None` (the per-sample path applies fallbacks).
    #[inline]
    pub fn block_const(&self, k: usize) -> Option<f32> {
        match self.refs[k] {
            None => Some(self.values[k]),
            Some(b) => {
                let v = b[0];
                let same = b.iter().fold(true, |a, x| a & (x.to_bits() == v.to_bits()));
                (same && v.is_finite()).then_some(v)
            }
        }
    }
    /// `Some(x)` when the chain input holds one finite value for the whole block.
    #[inline]
    pub fn input_const(&self) -> Option<f32> {
        match self.main {
            None => Some(0.0),
            Some(b) => {
                let v = b[0];
                let same = b.iter().fold(true, |a, x| a & (x.to_bits() == v.to_bits()));
                (same && v.is_finite()).then_some(v)
            }
        }
    }
    /// Main (chain) input at sample `i`; silence when absent or non-finite.
    #[inline(always)]
    pub fn input(&self, i: usize) -> f32 {
        let v = self.main.map_or(0.0, |b| b[i]);
        if v.is_finite() {
            v
        } else {
            0.0
        }
    }
}

/// Copy channel 0 to the remaining output channels.
#[inline]
pub(crate) fn spread<const N: usize>(out: &mut [Buffer<N>]) {
    if let Some((first, rest)) = out.split_first_mut() {
        for ch in rest {
            ch.copy_from_slice(first);
        }
    }
}

/// Flush very small values (avoids denormal slowdowns in decaying recursions).
#[inline(always)]
pub(crate) fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 {
        0.0
    } else {
        x
    }
}

/// sin(x) for x in [-pi, pi] (Taylor to x^11 after folding; |error| < 1e-7).
#[inline(always)]
pub(crate) fn sin_poly(x: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    let x = if x > FRAC_PI_2 {
        PI - x
    } else if x < -FRAC_PI_2 {
        -PI - x
    } else {
        x
    };
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.0 / 6.0
            + x2 * (1.0 / 120.0
                + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362_880.0 - x2 / 39_916_800.0)))))
}

/// Taylor sin for |x| <= pi/2 (no range reduction; |error| < 6e-8).
#[inline(always)]
pub(crate) fn sin_core(x: f32) -> f32 {
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.0 / 6.0
            + x2 * (1.0 / 120.0
                + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362_880.0 - x2 / 39_916_800.0)))))
}

/// Taylor cos for |x| <= pi/2 (no range reduction; |error| < 1e-8).
#[inline(always)]
pub(crate) fn cos_core(x: f32) -> f32 {
    let x2 = x * x;
    1.0 + x2
        * (-0.5
            + x2 * (1.0 / 24.0
                + x2 * (-1.0 / 720.0
                    + x2 * (1.0 / 40_320.0 + x2 * (-1.0 / 3_628_800.0 + x2 / 479_001_600.0)))))
}

/// sin(2*pi*t) for any finite t (turns).
#[inline(always)]
pub(crate) fn sin_turns(t: f32) -> f32 {
    let f = t - t.floor(); // [0, 1)
    -sin_poly(std::f32::consts::TAU * (f - 0.5))
}

/// Rational tanh approximation, exact at +-3 with zero slope there (C1 continuous).
#[inline(always)]
pub(crate) fn tanh_fast(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// T60 (seconds) to per-sample multiplier.
#[inline]
pub(crate) fn t60_coef(t60: f64, sr: f64) -> f64 {
    if t60 <= 0.0 {
        0.0
    } else {
        (-std::f64::consts::LN_10 * 3.0 / (t60 * sr)).exp()
    }
}

/// One-pole DC blocker.
#[derive(Debug, Clone, Default)]
pub(crate) struct DcBlock {
    x1: f32,
    y1: f32,
    r: f32,
}
impl DcBlock {
    pub fn new(cutoff: f32, sr: usize) -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            r: 1.0 - (std::f32::consts::TAU * cutoff / sr as f32).min(0.5),
        }
    }
    #[inline(always)]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = flush(y);
        y
    }
}

/// Deterministic pseudo-random sequence (SplitMix-style), uniform in [0, 1).
pub(crate) fn hash_unit(seed: u64) -> f32 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 40) as f32 / (1u64 << 24) as f32
}

/// Power-of-two circular delay line with fractional reads.
#[derive(Debug, Clone)]
pub(crate) struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    w: usize,
}
impl DelayLine {
    /// Holds at least `max_delay` samples of history (+ interpolation guard).
    pub fn new(max_delay: usize) -> Self {
        let size = (max_delay + 4).next_power_of_two();
        Self {
            buf: vec![0.0; size],
            mask: size - 1,
            w: 0,
        }
    }
    /// Largest fractional delay that stays inside the buffer.
    pub fn max_delay(&self) -> f32 {
        (self.buf.len() - 3) as f32
    }
    #[inline(always)]
    pub fn push(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) & self.mask;
    }
    /// Sample written `d` pushes ago (d >= 1).
    #[inline(always)]
    pub fn tap(&self, d: usize) -> f32 {
        self.buf[self.w.wrapping_sub(d) & self.mask]
    }
    /// Linearly interpolated read, `d` in [1, max_delay].
    #[inline(always)]
    pub fn read(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, self.max_delay());
        let i = d as usize;
        let frac = d - i as f32;
        let a = self.tap(i);
        let b = self.tap(i + 1);
        a + (b - a) * frac
    }
}
