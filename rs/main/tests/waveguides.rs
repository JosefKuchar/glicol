//! Physical-model (waveguide) nodes: parsing, onset, tuning, spectra,
//! finiteness under random parameters, decay, and cost.
use glicol::{Engine, NoteEvent, OfflineRenderer};

const BLOCK: usize = 64;

fn midi_hz(m: f32) -> f32 {
    440.0 * 2f32.powf((m - 69.0) / 12.0)
}

/// Render one note through the offline host; mono output.
fn render_note(patch: &str, sr: usize, midi: f32, dur: f64, tail: f64) -> Vec<f32> {
    let r = OfflineRenderer::<BLOCK>::new(sr).unwrap();
    let frames = ((dur + tail) * sr as f64) as usize;
    let note = NoteEvent {
        onset_seconds: 0.0,
        duration_seconds: dur,
        midi_pitch: midi,
        velocity: 1.0,
    };
    r.render_notes(patch, &[note], frames, tail)
        .unwrap_or_else(|e| panic!("{patch}: {e:?}"))
        .into_iter()
        .map(|f| f[0])
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Normalised autocorrelation at an integer lag.
fn nac(x: &[f32], lag: usize) -> f64 {
    let n = x.len() - lag;
    let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let (a, b) = (x[i] as f64, x[i + lag] as f64);
        xy += a * b;
        xx += a * a;
        yy += b * b;
    }
    xy / (xx * yy).sqrt().max(1e-30)
}

/// Fundamental estimate: YIN for the coarse period, then refined on a lag of
/// many periods with parabolic interpolation (sub-cent resolution).
fn estimate_f0(x: &[f32], sr: usize, fmin: f32, fmax: f32) -> Option<f32> {
    let min_lag = (sr as f32 / fmax).floor().max(2.0) as usize;
    let max_lag = (sr as f32 / fmin).ceil() as usize;
    let w = x.len() / 2;
    if max_lag + 2 >= w {
        return None;
    }
    // YIN cumulative mean normalised difference.
    let mut d = vec![0.0f64; max_lag + 2];
    for (tau, dv) in d.iter_mut().enumerate().skip(1) {
        let mut s = 0.0;
        for i in 0..w {
            let e = (x[i] - x[i + tau]) as f64;
            s += e * e;
        }
        *dv = s;
    }
    let mut cmnd = vec![1.0f64; max_lag + 2];
    let mut run = 0.0;
    for tau in 1..=max_lag + 1 {
        run += d[tau];
        cmnd[tau] = d[tau] * tau as f64 / run.max(1e-30);
    }
    let mut tau = min_lag;
    let mut best = None;
    while tau <= max_lag {
        if cmnd[tau] < 0.2 {
            while tau < max_lag && cmnd[tau + 1] < cmnd[tau] {
                tau += 1;
            }
            best = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau = best.unwrap_or_else(|| {
        (min_lag..=max_lag)
            .min_by(|a, b| cmnd[*a].partial_cmp(&cmnd[*b]).unwrap())
            .unwrap()
    });
    // Refine on lags of 1, 2, 4, ... periods (parabolic peak interpolation).
    let mut period = tau as f64;
    let mut m = 1.0f64;
    while period * m * 2.0 < x.len() as f64 * 0.5 {
        let centre = (period * m).round() as usize;
        let (lo, hi) = (centre.saturating_sub(2).max(2), centre + 2);
        let best_lag = (lo..=hi)
            .max_by(|a, b| nac(x, *a).partial_cmp(&nac(x, *b)).unwrap())
            .unwrap();
        let (a, b, c) = (nac(x, best_lag - 1), nac(x, best_lag), nac(x, best_lag + 1));
        let denom = a - 2.0 * b + c;
        let off = if denom.abs() > 1e-12 {
            0.5 * (a - c) / denom
        } else {
            0.0
        };
        period = (best_lag as f64 + off) / m;
        m *= 2.0;
    }
    Some((sr as f64 / period) as f32)
}

fn cents(f: f32, target: f32) -> f32 {
    1200.0 * (f / target).log2()
}

/// Harmonic magnitudes (Hann-windowed DTFT at k * f0), k = 1..=count.
fn harmonics(x: &[f32], sr: usize, f0: f32, count: usize) -> Vec<f32> {
    let n = x.len();
    (1..=count)
        .map(|k| {
            let w = std::f64::consts::TAU * (k as f64 * f0 as f64) / sr as f64;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, v) in x.iter().enumerate() {
                let win = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
                re += *v as f64 * win * (w * i as f64).cos();
                im += *v as f64 * win * (w * i as f64).sin();
            }
            ((re * re + im * im).sqrt() / n as f64) as f32
        })
        .collect()
}

/// Patches with a typical envelope on the excitation.
fn patch(kind: &str) -> String {
    match kind {
        "bow" => "~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.5 0.12",
        "cello" => "~env: ~gate >> adsr 0.08 0.1 0.9 0.2\nout: ~env >> bow ~pitch 0.6 0.1 2.3",
        "reed" => "~env: ~gate >> adsr 0.04 0.1 0.85 0.1\nout: ~env >> reed ~pitch 0.5 0.1",
        "sax" => "~env: ~gate >> adsr 0.04 0.1 0.8 0.1\nout: ~env >> sax ~pitch 0.5 0.12 0.1",
        "flute" => "~env: ~gate >> adsr 0.05 0.1 0.8 0.1\nout: ~env >> flute ~pitch 0.5 0.1",
        "brass" => "~env: ~gate >> adsr 0.04 0.1 0.8 0.1\nout: ~env >> brass ~pitch 0.5",
        _ => unreachable!(),
    }
    .to_string()
}

/// Typical MIDI ranges for the default patches.
fn notes(kind: &str) -> Vec<f32> {
    match kind {
        "bow" => vec![55., 62., 69., 76., 81., 88., 93.],
        "cello" => vec![36., 43., 50., 57., 64., 69.],
        "reed" => vec![50., 55., 62., 69., 76., 82., 89.],
        "sax" => vec![49., 56., 61., 68., 73., 80.],
        "flute" => vec![60., 67., 72., 79., 84., 91., 96.],
        "brass" => vec![40., 46., 52., 58., 64., 70., 76.],
        _ => unreachable!(),
    }
}

const KINDS: [&str; 6] = ["bow", "cello", "reed", "sax", "flute", "brass"];

struct NoteStats {
    f0: Option<f32>,
    err_cents: f32,
    onset_ms: f32,
    peak: f32,
    tail_rms: f32,
    harm: Vec<f32>,
}

fn analyse(kind: &str, sr: usize, midi: f32) -> NoteStats {
    let dur = 0.8;
    let x = render_note(&patch(kind), sr, midi, dur, 0.5);
    if let Ok(dir) = std::env::var("WG_DUMP") {
        let bytes: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(format!("{dir}/{kind}_{sr}_{midi}.f32"), bytes).unwrap();
    }
    let target = midi_hz(midi);
    let steady = &x[(0.35 * sr as f64) as usize..(0.75 * sr as f64) as usize];
    let f0 = estimate_f0(steady, sr, target / 1.6, target * 1.6);
    let err_cents = f0.map_or(f32::NAN, |f| cents(f, target));
    let steady_rms = rms(steady);
    // Onset: first 5 ms window reaching half the steady RMS.
    let win = sr / 200;
    let onset = (0..x.len() / win)
        .find(|k| rms(&x[k * win..(k + 1) * win]) >= 0.5 * steady_rms)
        .map_or(f32::INFINITY, |k| (k * win) as f32 * 1000.0 / sr as f32);
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let tail_start = ((dur + 0.4) * sr as f64) as usize;
    let tail_rms = rms(&x[tail_start..]);
    let harm = f0.map_or(vec![], |f| harmonics(steady, sr, f, 8));
    NoteStats {
        f0,
        err_cents,
        onset_ms: onset,
        peak,
        tail_rms,
        harm,
    }
}

/// Diagnostic report: `cargo test --release --test waveguides -- --ignored --nocapture`.
#[test]
#[ignore]
fn report() {
    for sr in [16000, 48000] {
        for kind in KINDS {
            for midi in notes(kind) {
                let s = analyse(kind, sr, midi);
                let h0 = s.harm.first().copied().unwrap_or(1e-9).max(1e-9);
                let db: Vec<String> = s
                    .harm
                    .iter()
                    .map(|h| format!("{:.0}", 20.0 * (h / h0).log10()))
                    .collect();
                println!(
                    "{sr} {kind:6} midi {midi:3} f0 {:8.2} err {:7.2}c onset {:6.1}ms peak {:.3} tail {:.1e} harm[{}]",
                    s.f0.unwrap_or(0.0),
                    s.err_cents,
                    s.onset_ms,
                    s.peak,
                    s.tail_rms,
                    db.join(" ")
                );
            }
        }
    }
}

#[test]
fn parses_constants_and_refs() {
    let ok = [
        "out: sig 0.5 >> bow 220 0.5 0.12",
        "out: sig 0.5 >> bow 220 0.5 0.12 2.3",
        "~f: sig 220\n~p: sig 0.1\nout: sig 0.5 >> bow ~f ~p ~p",
        "out: sig 0.7 >> reed 147 0.5",
        "~n: sig 0.2\nout: sig 0.7 >> reed 147 0.5 ~n >> mul 0.5",
        "out: sig 0.7 >> sax 220 0.5",
        "out: sig 0.7 >> sax 220 0.5 0.3 0.1",
        "out: sig 0.7 >> sax 220 0.5 0.12",
        "out: sig 0.7 >> flute 440 0.5",
        "~j: sig 0.4\nout: sig 0.7 >> flute 440 ~j 0.2",
        "out: sig 0.7 >> brass 233 0.5",
        "~v: sin 5 >> mul 3 >> add 233\nout: sig 0.7 >> brass ~v 0.5",
        "~b: sig 1\nout: sig 0.5 >> bow 220 0.5 0.1 ~b",
        "~b: sin 0.5 >> mul 2 >> add 2\nout: sig 0.5 >> bow 220 0.5 0.1 ~b",
        "out: sig 0.7 >> reed 147 0.5 0.1 0.8",
        "~a: sig 0.5\nout: sig 0.7 >> reed 147 0.5 0.1 ~a",
    ];
    for code in ok {
        let mut e = Engine::<BLOCK>::new();
        e.try_set_sr(16000).unwrap();
        e.update_with_code(code)
            .unwrap_or_else(|err| panic!("{code}: {err:?}"));
        for _ in 0..10 {
            let b = e.try_next_block(vec![]).unwrap();
            assert!(b[0].iter().all(|x| x.is_finite()), "{code}");
        }
    }
    let bad = [
        "out: bow 220 0.5 0.12",                // needs an excitation input
        "out: sig 0.5 >> bow 220 0.5",          // too few params
        "out: sig 0.5 >> bow 220 0.5 0.12 1 2", // too many
        "out: sig 0.5 >> bow 220 1.5 0.12",     // force range
        "out: sig 0.5 >> bow 220 0.5 0.9",
        "out: sig 0.5 >> bow 220 0.5 0.02",       // position range
        "out: sig 0.5 >> bow 220 0.5 0.1 6",      // body range
        "out: sig 0.5 >> reed 220 0.5 0.1 1.5",   // reed asymmetry range
        "out: sig 0.5 >> reed 220 0.5 0.1 0.5 1", // too many
        "out: sig 0.5 >> bow 5 0.5 0.12",         // frequency too low
        "out: sig 0.5 >> reed 4000 0.5",          // too high at 16 kHz
        "out: sig 0.5 >> reed 220 -0.1",
        "out: sig 0.5 >> sax 220 0.5 0.6",
        "out: sig 0.5 >> flute 440 2",
        "out: sig 0.5 >> brass 220 0.5 0.1",
        "out: sig 0.5 >> brass 220",
        "out: sig 0.5 >> reed ~missing 0.5",
    ];
    for code in bad {
        let mut e = Engine::<BLOCK>::new();
        e.try_set_sr(16000).unwrap();
        assert!(e.update_with_code(code).is_err(), "{code}");
    }
}

/// Render a constant-parameter patch with a 50 ms attack and analyse pitch.
fn sweep_point(node: &str, sr: usize, midi: f32) -> (f32, f32, f32) {
    let code = format!("~env: ~gate >> adsr 0.05 0.1 0.85 0.1\nout: ~env >> {node}");
    let x = render_note(&code, sr, midi, 0.8, 0.3);
    let target = midi_hz(midi);
    let steady = &x[(0.35 * sr as f64) as usize..(0.75 * sr as f64) as usize];
    let f0 = estimate_f0(steady, sr, target / 1.6, target * 1.6).unwrap_or(0.0);
    let h = harmonics(steady, sr, f0.max(1.0), 2);
    (
        cents(f0, target),
        rms(steady),
        20.0 * (h[1] / h[0].max(1e-12)).log10(),
    )
}

/// Tuning across parameter values: `cargo test --release --test waveguides -- --ignored --nocapture param_sweep`.
#[test]
#[ignore]
fn param_sweep() {
    let cases: &[(&str, &[&str], &[f32])] = &[
        (
            "bow ~pitch {} 0.12",
            &["0.2", "0.5", "0.8", "1.0"],
            &[43., 62., 76., 88.],
        ),
        (
            "bow ~pitch 0.6 {}",
            &["0.06", "0.1", "0.2", "0.35", "0.5"],
            &[43., 62., 76., 88.],
        ),
        (
            "reed ~pitch {} 0.1",
            &["0", "0.5", "1"],
            &[50., 62., 76., 89.],
        ),
        (
            "sax ~pitch {} 0.12",
            &["0", "0.5", "1"],
            &[49., 61., 73., 85.],
        ),
        (
            "sax ~pitch 0.5 {}",
            &["0.08", "0.15", "0.25", "0.4"],
            &[49., 61., 73., 85.],
        ),
        (
            "flute ~pitch {} 0.1",
            &["0", "0.25", "0.5", "0.75", "1"],
            &[60., 72., 84., 96.],
        ),
        (
            "bow ~pitch {} 0.1 4",
            &["0.5", "0.8"],
            &[28., 33., 40., 50.],
        ),
        ("brass ~pitch {} ", &["0.5"], &[24., 28., 31.]),
        ("sax ~pitch 0.7 {} 0.2", &["0.08"], &[58., 70., 82., 91.]),
        (
            "brass ~pitch {}",
            &["0", "0.25", "0.5", "0.75", "1"],
            &[34., 46., 58., 70., 82.],
        ),
    ];
    let filter = std::env::var("WG_FILTER").unwrap_or_default();
    for (tmpl, values, midis) in cases {
        if !tmpl.contains(filter.as_str()) {
            continue;
        }
        for v in *values {
            let node = tmpl.replacen("{}", v, 1);
            for sr in [16000, 48000] {
                let row: Vec<String> = midis
                    .iter()
                    .map(|m| {
                        let (c, r, h2) = sweep_point(&node, sr, *m);
                        format!("{m}:{c:6.1}c r{r:.2} h2 {h2:4.0}")
                    })
                    .collect();
                println!("{node:24} {sr} {}", row.join(" | "));
            }
        }
    }
}

fn steady_and_tail(kind: &str, sr: usize, midi: f32) -> (NoteStats, f32) {
    let s = analyse(kind, sr, midi);
    let x = render_note(&patch(kind), sr, midi, 0.8, 0.5);
    let steady = rms(&x[(0.35 * sr as f64) as usize..(0.75 * sr as f64) as usize]);
    (s, steady)
}

#[test]
fn onset_pitch_and_decay_across_ranges() {
    let mut worst = Vec::new();
    for sr in [16000, 48000] {
        for kind in KINDS {
            let mut max_err = 0.0f32;
            for midi in notes(kind) {
                let (s, steady) = steady_and_tail(kind, sr, midi);
                let tag = format!("{kind} {sr} midi {midi}");
                assert!(
                    s.f0.is_some() && s.err_cents.abs() < 10.0,
                    "{tag}: {} c",
                    s.err_cents
                );
                let onset_limit = if midi_hz(midi) < 100.0 { 300.0 } else { 150.0 };
                assert!(s.onset_ms < onset_limit, "{tag}: onset {} ms", s.onset_ms);
                assert!((0.05..=1.5).contains(&s.peak), "{tag}: peak {}", s.peak);
                assert!(
                    s.tail_rms < 2e-3 * steady,
                    "{tag}: tail {} vs {}",
                    s.tail_rms,
                    steady
                );
                max_err = max_err.max(s.err_cents.abs());
            }
            worst.push(format!("{kind}@{sr}: max |err| {max_err:.2} c"));
        }
    }
    println!("{}", worst.join("\n"));
}

fn power_db(h: &[f32], ks: &[usize]) -> f32 {
    10.0 * ks
        .iter()
        .map(|k| h[k - 1] * h[k - 1])
        .sum::<f32>()
        .max(1e-30)
        .log10()
}

#[test]
fn spectra_have_instrument_character() {
    for sr in [16000, 48000] {
        // Clarinet chalumeau: odd harmonics dominate.
        for midi in [50.0, 55.0, 62.0] {
            let s = analyse("reed", sr, midi);
            let odd = power_db(&s.harm, &[1, 3, 5, 7]);
            let even = power_db(&s.harm, &[2, 4, 6, 8]);
            assert!(odd - even > 25.0, "reed {sr} {midi}: odd {odd} even {even}");
        }
        // Raw bowed string (no body): sawtooth-like, fundamental strongest,
        // upper harmonics falling roughly as 1/k.
        for midi in [55.0, 62.0, 69.0] {
            let code = "~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.5 0.12 0";
            let x = render_note(code, sr, midi, 0.8, 0.2);
            let seg = &x[(0.35 * sr as f64) as usize..(0.75 * sr as f64) as usize];
            let f0 = estimate_f0(seg, sr, midi_hz(midi) / 1.5, midi_hz(midi) * 1.5).unwrap();
            let h = harmonics(seg, sr, f0, 8);
            let db: Vec<f32> = h.iter().map(|v| 20.0 * (v / h[0]).log10()).collect();
            assert!(db[1..].iter().all(|d| *d < 1.0), "bow {sr} {midi}: {db:?}");
            let mean_lo = (db[1] + db[2]) / 2.0;
            let mean_hi = (db[5] + db[6] + db[7]) / 3.0;
            assert!(
                mean_lo > -20.0 && mean_hi < mean_lo,
                "bow {sr} {midi}: {db:?}"
            );
        }
        // Sax: all harmonics present (h2 within 6 dB of h1).
        for midi in [56.0, 61.0, 68.0] {
            let s = analyse("sax", sr, midi);
            let h2 = 20.0 * (s.harm[1] / s.harm[0]).log10();
            assert!(h2 > -6.0 && h2 < 6.0, "sax {sr} {midi}: h2 {h2}");
        }
        // Flute: open-open, so all harmonics (h2 within 10 dB of h1, unlike a closed
        // pipe), the fundamental strongest so pitch trackers land on f0.
        for midi in [60.0, 67.0, 72.0, 79.0] {
            let s = analyse("flute", sr, midi);
            let db: Vec<f32> = s
                .harm
                .iter()
                .map(|v| 20.0 * (v / s.harm[0]).log10())
                .collect();
            assert!(
                db[1] > -10.0 && db[1] < -1.0,
                "flute {sr} {midi}: h2 {db:?}"
            );
            assert!(db[2] < -3.0 && db[3] < -3.0, "flute {sr} {midi}: {db:?}");
            let up = power_db(&s.harm, &[2, 3, 4, 5]) - power_db(&s.harm, &[1]);
            assert!(up < 0.0, "flute {sr} {midi}: {up}");
        }
    }
}

/// Deterministic xorshift for parameter draws.
struct Rng(u64);
impl Rng {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        match (self.uniform() * 10.0) as u32 {
            0 => lo,
            1 => hi,
            _ => lo + (hi - lo) * self.uniform(),
        }
    }
}

#[test]
fn random_parameters_stay_finite_and_bounded() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut draws = 0;
    for sr in [16000usize, 48000] {
        let fmax = sr as f32 * 0.2;
        for i in 0..300 {
            let kind = ["bow", "reed", "sax", "flute", "brass"][i % 5];
            let f = 20.0 * (fmax / 20.0).powf(rng.uniform());
            let node = match kind {
                "bow" => format!(
                    "bow ~f {} {} {}",
                    rng.range(0., 1.),
                    rng.range(0.05, 0.5),
                    rng.range(0., 5.)
                ),
                "reed" => format!("reed ~f {} {}", rng.range(0., 1.), rng.range(0., 1.)),
                "sax" => format!(
                    "sax ~f {} {} {}",
                    rng.range(0., 1.),
                    rng.range(0.08, 0.4),
                    rng.range(0., 1.)
                ),
                "flute" => format!("flute ~f {} {}", rng.range(0., 1.), rng.range(0., 1.)),
                _ => format!("brass ~f {}", rng.range(0., 1.)),
            };
            // Excitation: random level with a random attack, sometimes overdriven
            // or negative; frequency with fast, deep (out-of-range) modulation.
            let level = rng.range(-0.5, 2.0);
            let attack = rng.range(0.0, 0.1);
            let depth = rng.range(0.0, 2.0) * f;
            let rate = rng.range(0.1, 400.0);
            let code = format!(
                "~e: gate 0 0.15 >> adsr {attack} 0.05 0.8 0.05 >> mul {level}\n\
                 ~f: sin {rate} >> mul {depth} >> add {f}\nout: ~e >> {node}"
            );
            let mut e = Engine::<BLOCK>::new();
            e.try_set_sr(sr).unwrap();
            e.update_with_code(&code)
                .unwrap_or_else(|err| panic!("{code}: {err:?}"));
            let blocks = (sr as f32 * 0.25) as usize / BLOCK;
            for _ in 0..blocks {
                let b = e
                    .try_next_block(vec![])
                    .unwrap_or_else(|err| panic!("{code}: {err:?}"));
                assert!(
                    b[0].iter().all(|x| x.is_finite() && x.abs() < 20.0),
                    "{code}"
                );
            }
            draws += 1;
        }
    }
    assert_eq!(draws, 600);
}

/// Cost per sample: `cargo test --release --test waveguides -- --ignored --nocapture cost`.
#[test]
#[ignore]
fn cost() {
    let sr = 16000;
    let seconds = 20.0;
    let base = "~e: sig 0.8\nout: ~e >> mul 0.5";
    let nodes = [
        ("baseline (sig >> mul)", base.to_string()),
        (
            "bow (body)",
            "~e: sig 0.8\nout: ~e >> bow 220 0.5 0.12".into(),
        ),
        (
            "bow (no body)",
            "~e: sig 0.8\nout: ~e >> bow 220 0.5 0.12 0".into(),
        ),
        (
            "bow (~pitch vibrato)",
            "~e: sig 0.8\n~f: sin 5 >> mul 3 >> add 220\nout: ~e >> bow ~f 0.5 0.12".into(),
        ),
        ("reed", "~e: sig 0.8\nout: ~e >> reed 147 0.5 0.1".into()),
        (
            "reed (~pitch vibrato)",
            "~e: sig 0.8\n~f: sin 5 >> mul 3 >> add 147\nout: ~e >> reed ~f 0.5 0.1".into(),
        ),
        ("sax", "~e: sig 0.8\nout: ~e >> sax 220 0.5 0.12 0.1".into()),
        ("flute", "~e: sig 0.8\nout: ~e >> flute 440 0.5 0.1".into()),
        (
            "flute (~pitch vibrato)",
            "~e: sig 0.8\n~f: sin 5 >> mul 3 >> add 440\nout: ~e >> flute ~f 0.5 0.1".into(),
        ),
        ("brass", "~e: sig 0.8\nout: ~e >> brass 233 0.5".into()),
        (
            "brass (~pitch vibrato)",
            "~e: sig 0.8\n~f: sin 5 >> mul 3 >> add 233\nout: ~e >> brass ~f 0.5".into(),
        ),
    ];
    for (name, code) in nodes {
        let mut e = Engine::<BLOCK>::new();
        e.try_set_sr(sr).unwrap();
        e.update_with_code(&code).unwrap();
        let blocks = (sr as f64 * seconds) as usize / BLOCK;
        let t = std::time::Instant::now();
        let mut acc = 0.0f32;
        for _ in 0..blocks {
            acc += e.try_next_block(vec![]).unwrap()[0][0];
        }
        let ns = t.elapsed().as_nanos() as f64 / (blocks * BLOCK) as f64;
        println!("{name:24} {ns:7.1} ns/sample (engine total) {acc:.1e}");
    }
}

#[test]
fn per_sample_vibrato_is_tracked() {
    // 5 Hz vibrato of +-4% around 220 Hz; peaks at t = 0.05 + 0.2 k.
    let nodes = [
        "bow ~f 0.5 0.12",
        "reed ~f 0.5 0.1",
        "sax ~f 0.5 0.12 0.1",
        "flute ~f 0.5 0.1",
        "brass ~f 0.5",
    ];
    for sr in [16000, 48000] {
        for node in nodes {
            let base = if node.starts_with("flute") {
                440.0
            } else {
                220.0
            };
            let code = format!(
                "~e: ~gate >> adsr 0.05 0.1 0.85 0.1\n~f: sin 5 >> mul {} >> add {base}\nout: ~e >> {node}",
                0.04 * base
            );
            let x = render_note(&code, sr, 60.0, 1.2, 0.2);
            for (t, expect) in [(0.45, 1.04), (0.55, 0.96), (0.85, 1.04), (0.95, 0.96)] {
                let a = ((t - 0.02) * sr as f64) as usize;
                let b = ((t + 0.02) * sr as f64) as usize;
                let f = estimate_f0(&x[a..b], sr, base * 0.8, base * 1.25).unwrap();
                let c = cents(f, base * expect);
                // A 40 ms window averages over part of the vibrato cycle.
                assert!(c.abs() < 15.0, "{node} {sr} t={t}: {f} Hz ({c} c)");
            }
        }
    }
}

/// Harmonic levels (dB re h1) of a steady note, k = 2..=5.
fn rel_harmonics_db(patch: &str, midi: f32) -> Vec<f32> {
    let sr = 16000;
    let x = render_note(patch, sr, midi, 1.6, 0.1);
    let seg = &x[(0.6 * sr as f64) as usize..(1.5 * sr as f64) as usize];
    let f0 = estimate_f0(seg, sr, 20.0, 3000.0).unwrap_or(midi_hz(midi));
    let h = harmonics(seg, sr, f0, 5);
    h[1..]
        .iter()
        .map(|v| 20.0 * (v / h[0].max(1e-12)).log10())
        .collect()
}

#[test]
#[ignore]
fn harmonic_report() {
    for (name, p) in [
        ("flute", patch("flute")),
        ("reed", patch("reed")),
        ("brass", patch("brass")),
    ] {
        for midi in [60.0, 66.0, 72.0, 84.0] {
            println!(
                "{name} {midi}: {:?}",
                rel_harmonics_db(&p, midi)
                    .iter()
                    .map(|v| v.round())
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
#[ignore]
fn flute_jet_report() {
    let sr = 16000;
    for jet in [0.0, 0.5, 1.0] {
        for midi in [60.0, 72.0, 84.0, 93.0] {
            let p = format!(
                "~env: ~gate >> adsr 0.05 0.1 0.8 0.1\nout: ~env >> flute ~pitch {jet} 0.1"
            );
            let x = render_note(&p, sr, midi, 1.6, 0.1);
            let seg = &x[(0.6 * sr as f64) as usize..(1.5 * sr as f64) as usize];
            let f0 = estimate_f0(seg, sr, 20.0, 4000.0).unwrap_or(0.0);
            let h = rel_harmonics_db(&p, midi);
            println!(
                "jet {jet} midi {midi}: {:+.1} c rms {:.3} h2..5 {:?}",
                cents(f0, midi_hz(midi)),
                rms(seg),
                h.iter().map(|v| v.round()).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
#[ignore]
fn reed_asym_report() {
    for asym in [0.0, 0.5, 1.0] {
        for midi in [55.0, 67.0, 79.0, 86.0] {
            let p = format!(
                "~env: ~gate >> adsr 0.04 0.1 0.85 0.1\nout: ~env >> reed ~pitch 0.5 0.1 {asym}"
            );
            let x = render_note(&p, 16000, midi, 1.6, 0.1);
            let seg = &x[9600..24000];
            let f0 = estimate_f0(seg, 16000, 20.0, 4000.0).unwrap_or(0.0);
            println!(
                "asym {asym} midi {midi}: {:+.1}c rms {:.3} peak {:.2} {:?}",
                cents(f0, midi_hz(midi)),
                rms(seg),
                seg.iter().fold(0f32, |m, v| m.max(v.abs())),
                rel_harmonics_db(&p, midi)
                    .iter()
                    .map(|v| v.round())
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// `reed` asymmetry adds even harmonics in the clarion register without moving the
/// pitch; 0 (the default) keeps the symmetric, odd-harmonic clarinet.
#[test]
fn reed_asymmetry_adds_even_harmonics() {
    let p = |asym: &str| {
        format!("~env: ~gate >> adsr 0.04 0.1 0.85 0.1\nout: ~env >> reed ~pitch 0.5 0.1{asym}")
    };
    for midi in [79.0, 86.0] {
        let sym = rel_harmonics_db(&p(""), midi)[0];
        let zero = rel_harmonics_db(&p(" 0"), midi)[0];
        let asym = rel_harmonics_db(&p(" 1"), midi)[0];
        assert!(
            sym < -30.0 && (sym - zero).abs() < 1e-3,
            "{midi}: {sym} {zero}"
        );
        assert!(asym > -10.0 && asym < 0.0, "{midi}: h2 {asym}");
        let x = render_note(&p(" 1"), 16000, midi, 1.2, 0.3);
        let f0 = estimate_f0(&x[8000..18000], 16000, 50.0, 3000.0).unwrap();
        assert!(cents(f0, midi_hz(midi)).abs() < 10.0);
        assert!(x.iter().all(|v| v.is_finite()) && rms(&x[8000..18000]) > 0.1);
    }
}

/// A signal body scale behaves like the same constant and may be modulated.
#[test]
fn bow_body_accepts_signals() {
    let fixed = render_note(
        "~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.6 0.1 2.3",
        16000,
        48.0,
        1.0,
        0.3,
    );
    let sig = render_note(
        "~b: sig 2.3\n~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.6 0.1 ~b",
        16000,
        48.0,
        1.0,
        0.3,
    );
    assert_eq!(fixed, sig);
    let swept = render_note("~b: sin 2 >> mul 1.5 >> add 2\n~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.6 0.1 ~b", 16000, 48.0, 1.0, 0.3);
    assert!(swept.iter().all(|v| v.is_finite()) && rms(&swept[4000..14000]) > 0.02);
    let off = render_note(
        "~b: sig 0\n~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.6 0.1 ~b",
        16000,
        48.0,
        1.0,
        0.3,
    );
    let raw = render_note(
        "~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch 0.6 0.1 0",
        16000,
        48.0,
        1.0,
        0.3,
    );
    assert_eq!(off, raw);
}

/// No waveguide output carries DC (each has an output DC blocker).
#[test]
fn outputs_have_no_dc() {
    for kind in ["bow", "reed", "sax", "flute", "brass"] {
        for midi in [40.0, 55.0, 70.0] {
            let x = render_note(&patch(kind), 16000, midi, 1.0, 0.5);
            let steady = &x[4000..14000];
            let mean = steady.iter().sum::<f32>() / steady.len() as f32;
            assert!(
                mean.abs() < 0.01 * rms(steady),
                "{kind} {midi}: mean {mean}"
            );
        }
    }
}

/// Map of bow regimes: '.' = speaks at f0, 'O' = octave/upper regime, '-' = silent.
#[test]
#[ignore]
fn bow_regime_map() {
    let forces = [0.1, 0.15, 0.2, 0.3, 0.5, 0.7, 0.9];
    for midi in [43.0, 55.0, 67.0, 79.0] {
        println!("midi {midi}  force: {forces:?}");
        for pos in [
            0.06, 0.08, 0.1, 0.12, 0.15, 0.18, 0.2, 0.22, 0.25, 0.3, 0.4, 0.5,
        ] {
            let mut row = String::new();
            for force in forces {
                let p = format!("~env: ~gate >> adsr 0.06 0.1 0.9 0.15\nout: ~env >> bow ~pitch {force} {pos} 0");
                let x = render_note(&p, 16000, midi, 1.2, 0.1);
                let seg = &x[8000..18000];
                let c = if rms(seg) < 0.01 {
                    '-'
                } else {
                    let h = harmonics(seg, 16000, midi_hz(midi), 2);
                    match estimate_f0(seg, 16000, 20.0, 4000.0) {
                        Some(f) if cents(f, midi_hz(midi)).abs() < 50.0 && h[0] > 0.5 * h[1] => '.',
                        _ => 'O',
                    }
                };
                row.push(c);
            }
            println!("  pos {pos:4}: {row}");
        }
    }
}
