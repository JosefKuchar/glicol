//! Exciter-driven modal resonator bank.
use super::{cos_core, hash_unit, sin_core, spread, DcBlock, Params};
use crate::{Buffer, Input, Message, Node};
use hashbrown::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

pub const MAX_MODES: usize = 32;
const CONTROL_PERIOD: usize = 4;

/// Mode frequency ratios (relative to the `freq` parameter) and relative amplitudes.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeTable {
    pub ratios: Vec<f32>,
    pub amps: Vec<f32>,
    /// Per-mode T60 multipliers (empty = all 1).
    pub decays: Vec<f32>,
}

fn table(ratios: &[f32], amps: &[f32]) -> ModeTable {
    debug_assert_eq!(ratios.len(), amps.len());
    ModeTable {
        ratios: ratios.to_vec(),
        amps: amps.to_vec(),
        decays: vec![],
    }
}

/// Deterministic dense inharmonic set: `n` log-spaced ratios in [1, top] with jitter.
fn dense(seed: u64, n: usize, top: f32, tilt: f32) -> ModeTable {
    let mut ratios = vec![1.0];
    let mut amps = vec![1.0];
    for k in 1..n {
        let pos = (k as f32 + hash_unit(seed * 1000 + k as u64) - 0.5) / (n - 1) as f32;
        let r = top.powf(pos.clamp(0.02, 1.0));
        ratios.push(r);
        amps.push((0.35 + 0.65 * hash_unit(seed * 2000 + k as u64)) * r.powf(-tilt));
    }
    ModeTable {
        ratios,
        amps,
        decays: vec![],
    }
}

impl ModeTable {
    /// Built-in tables. Sources (ratios): Fletcher & Rossing, *The Physics of Musical
    /// Instruments* (bars, membranes, timpani, chimes, bells); free-free/clamped-free
    /// Euler–Bernoulli beam roots; Bessel-function zeros for the ideal membrane.
    /// Amplitudes are generic starting points, not measurements.
    pub fn builtin(name: &str) -> Option<Self> {
        Some(match name {
            // free-free uniform bar: (beta_n L / 4.730)^2
            "bar" => table(
                &[1.0, 2.756, 5.404, 8.933, 13.344, 18.638, 24.814, 31.872],
                &[1.0, 0.6, 0.4, 0.3, 0.2, 0.15, 0.1, 0.08],
            ),
            // undercut bars: marimba 1:4:~10, xylophone 1:3:~6, vibraphone 1:4:10
            "marimba" => table(&[1.0, 4.0, 9.9, 17.2], &[1.0, 0.35, 0.12, 0.05]),
            "xylo" => table(&[1.0, 3.0, 6.1, 9.8], &[1.0, 0.5, 0.25, 0.1]),
            "vibe" => table(&[1.0, 4.0, 10.0, 9.2], &[1.0, 0.3, 0.1, 0.03]),
            // glockenspiel bars (thick steel; slightly below ideal beam ratios)
            "glock" => table(
                &[1.0, 2.71, 5.15, 8.43, 12.5],
                &[1.0, 0.5, 0.25, 0.12, 0.06],
            ),
            // tubular bell/chime: f_n ~ (2n+1)^2; strike tone (= freq) is half of mode 4
            "tube" => {
                let r: Vec<f32> = (1..=8)
                    .map(|n: i32| ((2 * n + 1) * (2 * n + 1)) as f32 / 40.5)
                    .collect();
                table(&r, &[0.05, 0.2, 0.5, 1.0, 0.9, 0.7, 0.4, 0.25])
            }
            // church bell (ideal tuning, relative to prime/strike): hum, prime, tierce,
            // quint, nominal, superquint, octave nominal...
            "bell" => table(
                &[0.5, 1.0, 1.2, 1.5, 2.0, 2.5, 2.67, 3.0, 4.0, 5.33],
                &[0.6, 0.5, 0.7, 0.3, 1.0, 0.4, 0.3, 0.25, 0.15, 0.08],
            ),
            // ideal circular membrane: j_mn / j_01
            "membrane" => {
                let zeros = [
                    2.4048, 3.8317, 5.1356, 5.5201, 6.3802, 7.0156, 7.5883, 8.4172, 8.6537, 8.7715,
                    9.7610, 9.9361, 10.1735, 11.0647, 11.0864, 11.6198,
                ];
                let r: Vec<f32> = zeros.iter().map(|z| z / 2.4048).collect();
                let a: Vec<f32> = (0..r.len())
                    .map(|k| 1.0 / (1.0 + 0.35 * k as f32))
                    .collect();
                table(&r, &a)
            }
            // air-loaded membrane (timpani/tom-like, nearly harmonic (n,1) series + (0,2),(1,2))
            "tom" | "drum" => table(
                &[1.0, 1.5, 1.98, 2.44, 2.94, 3.43, 1.65, 2.28],
                &[1.0, 0.7, 0.5, 0.35, 0.25, 0.18, 0.3, 0.2],
            ),
            // simply supported rectangular plate, aspect 1:1.37
            "plate" => {
                let mut r = Vec::new();
                let aspect = 1.37f32;
                for m in 1..=8 {
                    for n in 1..=8 {
                        let (m, n) = (m as f32, n as f32);
                        r.push(m * m + (n * aspect) * (n * aspect));
                    }
                }
                r.sort_by(|a, b| a.total_cmp(b));
                let base = r[0];
                let r: Vec<f32> = r.iter().take(MAX_MODES).map(|x| x / base).collect();
                let a: Vec<f32> = (0..r.len())
                    .map(|k| (0.4 + 0.6 * hash_unit(500 + k as u64)) / (1.0 + 0.15 * k as f32))
                    .collect();
                table(&r, &a)
            }
            // Rhodes-like tine (clamped-free beam 1:6.27:17.55:34.39) + detuned tone-bar mode
            "tine" => table(
                &[1.0, 1.0035, 6.267, 17.55, 34.39],
                &[1.0, 0.3, 0.25, 0.08, 0.03],
            ),
            // wood block / claves: few strong, quickly damped modes
            "wood" => table(&[1.0, 2.57, 4.02, 6.1], &[1.0, 0.5, 0.3, 0.15]),
            // harmonic series 1..16 with 1/k amplitudes
            "string" => {
                let r: Vec<f32> = (1..=16).map(|k| k as f32).collect();
                let a: Vec<f32> = r.iter().map(|k| 1.0 / k).collect();
                table(&r, &a)
            }
            // steel pan / handpan: 1:2:3 with beating detuned pairs
            "pan" => table(
                &[1.0, 1.003, 2.0, 2.006, 3.0, 3.01],
                &[1.0, 0.5, 0.6, 0.3, 0.3, 0.15],
            ),
            // dense fixed-seeded inharmonic sets
            "cymbal" => dense(7, MAX_MODES, 24.0, 0.1),
            "gong" => dense(11, MAX_MODES, 7.0, 0.5),
            _ => return None,
        })
    }
}

/// Modal resonator bank. Each mode is a complex one-pole z <- p z + x (output Im z), so an
/// impulse of height h excites a decaying sinusoid of amplitude h*a_k.
/// Parameters: freq (Hz), t60 (s, of a ratio-1 mode), damp (t60_k = t60*ratio^-damp),
/// bright (a_k *= ratio^bright), detune (fixed-seeded relative jitter of modes 2..).
#[derive(Debug, Clone)]
pub struct Modes {
    sr: f32,
    n: usize,
    ratios: [f32; MAX_MODES],
    amps: [f32; MAX_MODES],
    jitter: [f32; MAX_MODES],
    decay: [f32; MAX_MODES],
    re: [f32; MAX_MODES],
    im: [f32; MAX_MODES],
    pr: [f32; MAX_MODES],
    pi: [f32; MAX_MODES],
    radius: [f32; MAX_MODES],
    gain: [f32; MAX_MODES],
    eff: [f32; MAX_MODES],
    cached: [f32; 5],
    countdown: usize,
    dc: DcBlock,
    p: Params<5>,
}

impl Modes {
    pub fn new(table: &ModeTable, p: Params<5>, sr: usize) -> Self {
        let n = table.ratios.len().min(MAX_MODES);
        let mut ratios = [1.0; MAX_MODES];
        let mut amps = [0.0; MAX_MODES];
        let mut jitter = [0.0; MAX_MODES];
        let mut decay = [1.0; MAX_MODES];
        for k in 0..n {
            decay[k] = table.decays.get(k).copied().unwrap_or(1.0);
            ratios[k] = table.ratios[k];
            amps[k] = table.amps[k];
            if k > 0 {
                jitter[k] = 2.0 * hash_unit(9000 + k as u64) - 1.0;
            }
        }
        Self {
            sr: sr.max(1) as f32,
            n,
            ratios,
            amps,
            jitter,
            decay,
            re: [0.0; MAX_MODES],
            im: [0.0; MAX_MODES],
            pr: [0.0; MAX_MODES],
            pi: [0.0; MAX_MODES],
            radius: [0.0; MAX_MODES],
            gain: [0.0; MAX_MODES],
            eff: [1.0; MAX_MODES],
            cached: [f32::NAN; 5],
            countdown: 0,
            dc: DcBlock::new(3.0, sr),
            p,
        }
    }

    fn update(&mut self, v: [f32; 5]) {
        let [freq, t60, damp, bright, detune] = v;
        let shape_changed = v[1..] != self.cached[1..];
        if shape_changed {
            for k in 0..self.n {
                let r = (self.ratios[k] * (1.0 + detune * self.jitter[k])).max(1e-3);
                self.eff[k] = r;
                let t = (t60 * self.decay[k] * r.powf(-damp)).clamp(1e-4, 100.0) as f64;
                self.radius[k] = super::t60_coef(t, self.sr as f64) as f32;
                self.gain[k] = self.amps[k] * r.powf(bright);
            }
        }
        // branch-free so the per-sample frequency update vectorises:
        // with t = pi/2 - w in [-0.4 pi, pi/2], cos w = sin t and sin w = cos t
        let limit = 0.45 * self.sr;
        let scale = TAU / self.sr;
        for k in 0..MAX_MODES {
            let fk = freq * self.eff[k];
            let active = k < self.n && fk > 0.0 && fk < limit;
            let t = FRAC_PI_2 - (fk * scale).clamp(0.0, 0.9 * PI);
            let c = sin_core(t);
            let s = cos_core(t);
            let norm = if active {
                self.radius[k] / (s * s + c * c).sqrt()
            } else {
                0.0
            };
            self.pr[k] = c * norm;
            self.pi[k] = s * norm;
        }
        self.cached = v;
    }
}

impl<const N: usize> Node<N> for Modes {
    fn process(&mut self, inputs: &mut HashMap<usize, Input<N>>, out: &mut [Buffer<N>]) {
        let f = self.p.frame(inputs);
        let n = self.n;
        for i in 0..N {
            // coefficients follow modulated controls at a 4-sample control rate
            if self.countdown == 0 {
                let v = [
                    f.get(0, i, 0.0).clamp(0.0, 0.5 * self.sr),
                    f.get(1, i, 1.0).clamp(1e-3, 60.0),
                    f.get(2, i, 1.0).clamp(-1.0, 4.0),
                    f.get(3, i, 0.0).clamp(-4.0, 4.0),
                    f.get(4, i, 0.0).clamp(-0.5, 0.5),
                ];
                if v != self.cached {
                    self.update(v);
                }
                self.countdown = CONTROL_PERIOD;
            }
            self.countdown -= 1;
            let x = f.input(i);
            let mut acc = [0.0f32; 8];
            for chunk in 0..n.div_ceil(8) {
                for l in 0..8 {
                    let k = chunk * 8 + l;
                    let (zr, zi, pr, pi) = (self.re[k], self.im[k], self.pr[k], self.pi[k]);
                    let nr = zr * pr - zi * pi + x;
                    let ni = zr * pi + zi * pr;
                    self.re[k] = nr;
                    self.im[k] = ni;
                    acc[l] += ni * self.gain[k];
                }
            }
            // sine-phase modes have a DC response; a 3 Hz DC blocker removes offsets
            // from one-signed exciters without touching audible modes
            out[0][i] = self.dc.process(acc.iter().sum());
        }
        // flush decayed modes once per block
        for k in 0..n {
            if self.re[k].abs() < 1e-18 && self.im[k].abs() < 1e-18 {
                self.re[k] = 0.0;
                self.im[k] = 0.0;
            }
        }
        spread(out);
    }
    fn send_msg(&mut self, msg: Message) {
        self.p.handle(msg)
    }
}
