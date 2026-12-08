//! Extended Karplus–Strong / single-delay-loop digital waveguide string.
use super::{flush, spread, DcBlock, DelayLine, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;

/// Lowest supported string frequency (sets the delay-line allocation).
pub const MIN_STRING_FREQ: f32 = 20.0;
const DISPERSION_STAGES: usize = 6;
/// Inharmonicity coefficient B at stiff = 1 (B = STIFF_B * stiff^2).
const STIFF_B: f64 = 0.02;
const MAX_LOSS_POLE: f64 = 0.95;
const MAX_LOOP_GAIN: f64 = 0.9995;

/// Phase delay (samples) at `w` of the first-order allpass (a + z^-1)/(1 + a z^-1).
fn allpass_delay(a: f64, w: f64) -> f64 {
    1.0 - 2.0 * (a * w.sin()).atan2(1.0 + a * w.cos()) / w
}
/// Phase delay (samples) at `w` of the one-pole low-pass b/(1 - a z^-1).
fn lowpass_delay(a: f64, w: f64) -> f64 {
    (a * w.sin()).atan2(1.0 - a * w.cos()) / w
}
/// |(1-a)/(1 - a e^{-jw})|
fn lowpass_mag(a: f64, w: f64) -> f64 {
    (1.0 - a) / (1.0 - 2.0 * a * w.cos() + a * a).sqrt()
}

/// String: excitation input is injected into a loop of integer delay + Thiran fractional
/// allpass + one-pole loss filter + dispersion allpasses. Total loop phase delay at the
/// fundamental is solved exactly so tuning is independent of the loss/dispersion settings.
/// Parameters: freq (Hz), t60 (s, decay of the fundamental), bright 0..1 (1: all harmonics
/// decay alike; 0: the 6th harmonic decays 100x faster), pos 0..0.5 (pluck position comb on
/// the excitation, 0 = off), stiff 0..1 (dispersion: inharmonicity B = 0.02*stiff^2, fitted
/// at one upper partial with a chain of identical first-order allpasses).
#[derive(Debug, Clone)]
pub struct KsString {
    sr: f32,
    line: DelayLine,
    exc: DelayLine,
    m: usize,
    ap: f32,
    ap_x1: f32,
    ap_y1: f32,
    lp_b: f32,
    lp_a: f32,
    lp_y1: f32,
    disp_a: f32,
    disp_fit: (f32, f32),
    disp: [[f32; 2]; DISPERSION_STAGES],
    pos_d: f32,
    dc: DcBlock,
    cached: [f32; 5],
    countdown: usize,
    p: Params<5>,
}

impl KsString {
    pub fn new(p: Params<5>, sr: usize) -> Self {
        let max_period = (sr as f32 / MIN_STRING_FREQ).ceil() as usize + 4;
        Self {
            sr: sr.max(1) as f32,
            line: DelayLine::new(max_period),
            exc: DelayLine::new(max_period / 2 + 4),
            m: 1,
            ap: 0.0,
            ap_x1: 0.0,
            ap_y1: 0.0,
            lp_b: 0.0,
            lp_a: 0.0,
            lp_y1: 0.0,
            disp_a: 0.0,
            disp_fit: (f32::NAN, f32::NAN),
            disp: [[0.0; 2]; DISPERSION_STAGES],
            pos_d: 0.0,
            dc: DcBlock::new(5.0, sr),
            cached: [f32::NAN; 5],
            countdown: 0,
            p,
        }
    }

    /// Recompute loop filters from (freq, t60, bright, pos, stiff).
    fn update(&mut self, v: [f32; 5]) {
        let [freq, t60, bright, pos, stiff] = v;
        let sr = self.sr as f64;
        let f0 = freq as f64;
        let period = sr / f0;
        let w0 = std::f64::consts::TAU * f0 / sr;

        // --- loss filter: loop gain G0 at f0, G_h at the 6th harmonic (or 0.9*pi)
        let t60 = t60 as f64;
        let g0 = 10f64.powf(-3.0 / (t60 * f0));
        let ratio = 10f64.powf(-2.0 * (1.0 - bright as f64)); // T60(h)/T60(f0)
        let gh = 10f64.powf(-3.0 / (ratio * t60 * f0));
        let wh = (6.0 * w0).min(0.9 * std::f64::consts::PI);
        let (c0, ch) = (w0.cos(), wh.cos());
        let mut a = 0.0;
        if wh > w0 * 1.01 {
            let min_m2 = (1.0 - c0) / (1.0 - ch);
            let m2 = ((gh / g0).powi(2)).max(min_m2 * 1.0001).min(1.0);
            if m2 < 0.999_999 {
                let q = 2.0 * (c0 - m2 * ch) / (m2 - 1.0);
                let disc = (q * q - 4.0).max(0.0);
                a = ((-q - disc.sqrt()) / 2.0).clamp(0.0, MAX_LOSS_POLE);
            }
        }
        // keep the DC loop gain < 1: lower the pole until g <= MAX_LOOP_GAIN
        let gain_for = |a: f64| g0 / lowpass_mag(a, w0);
        if gain_for(a) > MAX_LOOP_GAIN {
            let (mut lo, mut hi) = (0.0, a);
            for _ in 0..30 {
                let mid = 0.5 * (lo + hi);
                if gain_for(mid) > MAX_LOOP_GAIN {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            a = lo;
        }
        let g = gain_for(a).min(MAX_LOOP_GAIN);
        self.lp_a = a as f32;
        self.lp_b = (g * (1.0 - a)) as f32;
        let tau_lp = lowpass_delay(a, w0);

        // --- dispersion: fit DISPERSION_STAGES identical allpasses so that partial n_ref
        // lands where a stiff string (f_n = n f0 sqrt(1 + B n^2)) would put it.
        let budget = period - tau_lp - 2.0;
        let b_coef = STIFF_B * (stiff as f64).powi(2);
        if b_coef <= 0.0 || budget <= 0.5 {
            self.disp_a = 0.0;
            self.disp_fit = (f32::NAN, f32::NAN);
        } else if stiff != self.disp_fit.1 || (freq / self.disp_fit.0 - 1.0).abs() > 0.02 {
            let n_ref = (0.3 * sr / f0).floor().clamp(2.0, 8.0);
            let wn = n_ref * w0;
            let target = period
                * (1.0 / (1.0 + b_coef).sqrt() - 1.0 / (1.0 + b_coef * n_ref * n_ref).sqrt());
            let stages = DISPERSION_STAGES as f64;
            let eval = |a: f64| -> Option<f64> {
                let d0 = stages * allpass_delay(a, w0);
                (d0 <= budget).then(|| d0 - stages * allpass_delay(a, wn))
            };
            let mut best = (0.0, target);
            for g in 0..48 {
                // 1 + a log-spaced in [0.004, 1]
                let a = 0.004f64.powf(g as f64 / 47.0) - 1.0;
                if let Some(diff) = eval(a) {
                    if (diff - target).abs() < best.1 {
                        best = (a, (diff - target).abs());
                    }
                }
            }
            self.disp_a = best.0 as f32;
            self.disp_fit = (freq, stiff);
        }
        let mut tau_disp = if self.disp_a == 0.0 {
            0.0
        } else {
            DISPERSION_STAGES as f64 * allpass_delay(self.disp_a as f64, w0)
        };
        if tau_disp > budget.max(0.0) {
            // stale fit no longer fits the loop: drop dispersion until the next refit
            self.disp_a = 0.0;
            self.disp_fit = (f32::NAN, f32::NAN);
            tau_disp = 0.0;
        }

        // --- integer + Thiran fractional delay
        let rest = period - tau_lp - tau_disp;
        let m = (rest - 0.5).floor().max(1.0);
        let d = (rest - m).max(0.1);
        // Thiran a = (1-d)/(1+d) is exact at DC; iterate so phase delay at w0 equals d
        let mut dd = d;
        let mut ap = 0.0;
        for _ in 0..4 {
            ap = (1.0 - dd) / (1.0 + dd);
            let err = d - allpass_delay(ap, w0);
            dd = (dd + err).clamp(0.05, 3.0);
        }
        self.m = m as usize;
        self.ap = (ap as f32).clamp(-0.95, 0.95);

        self.pos_d = (pos as f64 * period) as f32;
        self.cached = v;
    }
}

impl<const N: usize> Node<N> for KsString {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let modulated = self.p.is_signal(0) || self.p.is_signal(1) || self.p.is_signal(2);
        let fmax = (0.45 * self.sr).min(self.sr / 3.0);
        for i in 0..N {
            // control-rate (every 4 samples) coefficient updates for modulated parameters
            if self.countdown == 0 || !modulated {
                let v = [
                    f.get(0, i, 110.0).clamp(MIN_STRING_FREQ, fmax),
                    f.get(1, i, 1.0).clamp(0.005, 60.0),
                    f.get(2, i, 0.5).clamp(0.0, 1.0),
                    f.get(3, i, 0.0).clamp(0.0, 0.5),
                    f.get(4, i, 0.0).clamp(0.0, 1.0),
                ];
                if v != self.cached {
                    self.update(v);
                }
                self.countdown = 4;
            }
            self.countdown -= 1;

            // pluck-position comb on the excitation
            let x = f.input(i);
            let e = if self.pos_d >= 0.5 {
                let delayed = self.exc.read(self.pos_d);
                self.exc.push(x);
                x - delayed
            } else {
                self.exc.push(x);
                x
            };

            let r = self.line.tap(self.m);
            let t = self.ap * r + self.ap_x1 - self.ap * self.ap_y1;
            self.ap_x1 = r;
            self.ap_y1 = flush(t);
            let l = self.lp_b * t + self.lp_a * self.lp_y1;
            self.lp_y1 = flush(l);
            let mut d = l;
            if self.disp_a != 0.0 {
                let a = self.disp_a;
                for s in self.disp.iter_mut() {
                    let y = a * d + s[0] - a * s[1];
                    s[0] = d;
                    s[1] = flush(y);
                    d = y;
                }
            }
            let v = d + e;
            self.line.push(v);
            out[0][i] = self.dc.process(v);
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
