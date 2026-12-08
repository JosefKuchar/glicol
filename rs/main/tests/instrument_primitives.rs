//! Regression tests for the native instrument primitives (see SYNTHESIS.md).
use glicol::{Engine, NoteEvent, OfflineRenderer};
use std::time::Instant;

fn try_render<const N: usize>(code: &str, sr: usize, len: usize) -> Result<Vec<f32>, String> {
    let mut engine = Engine::<N>::new();
    engine.try_set_sr(sr).map_err(|e| e.to_string())?;
    engine.update_with_code(code).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(len + N);
    while out.len() < len {
        let block = engine.try_next_block(vec![]).map_err(|e| e.to_string())?;
        out.extend_from_slice(&block[0]);
    }
    out.truncate(len);
    Ok(out)
}
fn render<const N: usize>(code: &str, sr: usize, len: usize) -> Vec<f32> {
    try_render::<N>(code, sr, len).unwrap_or_else(|e| panic!("{code}: {e}"))
}
fn rejects(code: &str) -> bool {
    let mut engine = Engine::<64>::new();
    engine.try_set_sr(16000).unwrap();
    engine.update_with_code(code).is_err()
}
fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}
fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}
fn finite(x: &[f32]) -> bool {
    x.iter().all(|v| v.is_finite())
}
/// Hann-windowed DTFT magnitude at `f` Hz (f64 accumulation).
fn dtft(x: &[f32], sr: f64, f: f64) -> f64 {
    let n = x.len() as f64;
    let (mut re, mut im) = (0.0, 0.0);
    let w = std::f64::consts::TAU * f / sr;
    for (i, v) in x.iter().enumerate() {
        let win = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n).cos();
        let p = w * i as f64;
        re += *v as f64 * win * p.cos();
        im += *v as f64 * win * p.sin();
    }
    (re * re + im * im).sqrt() * 2.0 / (0.5 * n)
}
/// Frequency of the strongest spectral peak in [lo, hi] (grid search + golden section).
fn peak_freq(x: &[f32], sr: f64, lo: f64, hi: f64) -> f64 {
    let steps = 80;
    let mut best = lo;
    let mut best_mag = -1.0;
    for s in 0..=steps {
        let f = lo + (hi - lo) * s as f64 / steps as f64;
        let m = dtft(x, sr, f);
        if m > best_mag {
            best_mag = m;
            best = f;
        }
    }
    let step = (hi - lo) / steps as f64;
    let (mut a, mut b) = (best - step, best + step);
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..40 {
        let c = b - g * (b - a);
        let d = a + g * (b - a);
        if dtft(x, sr, c) > dtft(x, sr, d) {
            b = d;
        } else {
            a = c;
        }
    }
    0.5 * (a + b)
}
fn cents(f: f64, target: f64) -> f64 {
    1200.0 * (f / target).log2()
}
/// T60 from the decay of the narrowband magnitude at `f` between two windows.
fn t60_at(x: &[f32], sr: f64, f: f64, t1: f64, t2: f64, win: f64) -> f64 {
    let seg = |t: f64| {
        let a = (t * sr) as usize;
        let b = a + (win * sr) as usize;
        dtft(&x[a..b], sr, f)
    };
    let db = 20.0 * (seg(t1) / seg(t2)).log10();
    60.0 * (t2 - t1) / db
}
/// T60 from RMS envelope regression between t1 and t2.
fn t60_rms(x: &[f32], sr: f64, t1: f64, t2: f64) -> f64 {
    let win = (0.01 * sr) as usize;
    let (mut sx, mut sy, mut sxx, mut sxy, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut i = (t1 * sr) as usize;
    while i + win <= (t2 * sr) as usize {
        let t = i as f64 / sr;
        let db = 20.0 * (rms(&x[i..i + win]) as f64).log10();
        sx += t;
        sy += db;
        sxx += t * t;
        sxy += t * db;
        n += 1.0;
        i += win;
    }
    let slope = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    -60.0 / slope
}

const IMPULSE: &str = "gate 0 100 >> trig";

/// Every primitive with constants and with signal references, at several rates.
#[test]
fn all_primitives_parse_and_render_finite() {
    let patches = [
        "out: gate 0.01 0.05 >> trig",
        "out: gate 0 0.1 >> envx 0.01 0.2 0.5 0.3",
        "~a: sig 0.01\nout: gate 0 0.1 >> envx ~a 0.2 0.5 0.3",
        "out: noise 1 >> svf \\lp 1000 0.7",
        "~c: sin 3 >> mul 500 >> add 1000\nout: noise 1 >> svf \\bp ~c 4",
        "out: noise 1 >> svf \\hp 1000 0.7",
        "out: noise 1 >> svf \\notch 1000 2",
        "out: saw 110 >> ladder 800 0.5 2",
        "~c: sin 2 >> mul 600 >> add 900\n~r: sig 0.9\nout: saw 110 >> ladder ~c ~r 1",
        "out: gate 0 100 >> trig >> modes \\bar 440 1",
        "~f: sin 5 >> mul 10 >> add 220\nout: gate 0 100 >> trig >> modes \\membrane ~f 0.5 1.5 -0.5 0.05",
        "out: gate 0 100 >> trig >> string 220 2 0.5",
        "~f: sin 5 >> mul 3 >> add 220\nout: gate 0 100 >> trig >> string ~f 2 0.5 0.2 0.3",
        "out: unison 110 7 25",
        "~f: sig 110\nout: unison ~f 4 15 \\squ",
        "out: glottal 120 0.6",
        "~f: sin 5 >> mul 3 >> add 120\nout: glottal ~f 0.5 0.7",
        "out: glottal 120 0.6 >> formant 0 1",
        "~v: sin 0.5 >> mul 2 >> add 2\nout: glottal 120 0.6 >> formant ~v 1.1 1.5",
        "out: sin 440 >> drive 4",
        "~g: sin 1 >> mul 3 >> add 4\nout: sin 440 >> drive ~g \\fold",
        "out: sin 440 >> drive 3 \\hard",
        "out: sin 440 >> drive 3 \\tube",
        "out: sin 440 >> crush 4 4000",
        "out: saw 220 >> chorus 0.8 3 0.5",
        "out: noise 1 >> mul 0.1 >> comb 5 0.9 0.2",
        "~m: sin 0.3 >> mul 2 >> add 3\nout: noise 1 >> mul 0.1 >> comb ~m 0.7 0.1",
        "out: saw 220 >> rotary 1 0.8",
        "~s: sin 0.1 >> mul 0.5 >> add 0.5\nout: saw 220 >> rotary ~s 1",
        "out: saw 220 >> room 0.5 1.5 0.3 0.3",
        "out: metal 205.3",
        "out: pm 220 2 3",
        "~i: sin 1 >> mul 2 >> add 2\nout: pm 220 3.5 ~i 0.6",
    ];
    for sr in [8000, 16000, 44100, 48000, 96000] {
        for code in patches {
            let out = render::<64>(code, sr, sr / 2);
            assert!(finite(&out), "{code} at {sr}");
            assert!(peak(&out) < 100.0, "{code} at {sr}: peak {}", peak(&out));
            if !code.contains("trig") || code.contains(">> trig >>") {
                assert!(rms(&out) > 1e-6, "{code} at {sr} is silent");
            }
        }
    }
}

#[test]
fn invalid_primitive_patches_are_rejected() {
    for code in [
        "out: svf \\lp 1000 0.7",                       // effect at chain start
        "out: sin 1 >> unison 110 3 10",                // source mid-chain
        "out: noise 1 >> svf \\xx 1000 0.7",            // unknown mode
        "out: noise 1 >> svf \\lp 1000 0",              // q out of range
        "out: noise 1 >> svf \\lp 9000 1",              // above Nyquist at 16k
        "out: imp 1 >> modes \\nope 440 1",             // unknown table
        "out: imp 1 >> modes \\bar 440 0",              // t60 too small
        "out: imp 1 >> string 10 1 0.5",                // below 20 Hz
        "out: imp 1 >> string 220 1 0.5 0.7",           // pos > 0.5
        "out: unison 110 17 10",                        // too many voices
        "out: unison 110 3 10 \\tri",                   // unknown wave
        "out: sin 1 >> drive 2 \\nope",                 // unknown drive mode
        "out: sin 1 >> comb 5 1.0 0",                   // unstable feedback
        "~s: sig 0.5\nout: sin 1 >> room ~s 1 0.3 0.3", // size must be constant
        "out: sin 1 >> envx 0.1 0.1 2 0.1",             // sustain > 1
        "out: sin 1 >> svf \\lp ~missing 1",            // missing reference
    ] {
        assert!(rejects(code), "{code} should be rejected");
    }
}

#[test]
fn primitives_are_block_size_invariant() {
    for code in [
        "~f: sin 7 >> mul 30 >> add 300\nout: noise 3 >> mul 0.1 >> string ~f 1 0.6 0.13 0.2",
        "~f: sin 7 >> mul 30 >> add 300\nout: gate 0 100 >> trig >> modes \\bell ~f 2 1 0 0.02",
        "~c: sin 3 >> mul 800 >> add 1200\nout: saw 110 >> ladder ~c 1.1 3 >> svf \\bp ~c 2",
        "out: glottal 140 0.5 >> formant 1.5 1 >> drive 3 \\tube >> comb 3 0.8 0.3 >> room 0.4 1 0.4 0.3",
    ] {
        let a = render::<1>(code, 16000, 4000);
        let b = render::<64>(code, 16000, 4000);
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert!((x - y).abs() < 1e-5, "{code}: sample {i}: {x} vs {y}");
        }
    }
}

#[test]
fn trig_fires_once_per_rising_edge() {
    let code = "~a: gate 0.01 0.02\n~b: gate 0.05 0.02\n~g: mix ~a ~b\nout: ~g >> mul 0.7 >> trig";
    let out = render::<64>(code, 1000, 100);
    let hits: Vec<usize> = (0..out.len()).filter(|&i| out[i] != 0.0).collect();
    assert_eq!(hits, vec![10, 50]);
    assert!((out[10] - 0.7).abs() < 1e-6);
    // a gate high from sample 0 fires at sample 0
    let out = render::<64>("out: gate 0 1 >> trig", 1000, 64);
    assert_eq!(out[0], 1.0);
    assert!(out[1..].iter().all(|x| *x == 0.0));
}

#[test]
fn envx_segments_follow_their_t60_times() {
    let sr = 16000;
    // attack 10 ms, decay T60 0.2 s to sustain 0.5, gate 0.5 s, release T60 0.3 s
    let out = render::<64>("out: gate 0 0.5 >> envx 0.01 0.2 0.5 0.3", sr, sr);
    let a_end = (0..out.len()).find(|&i| out[i] >= 1.0).unwrap();
    assert!(
        (a_end as i32 - 160).abs() <= 2,
        "attack reached 1 at {a_end}"
    );
    assert!(
        out[80] > 0.5,
        "RC attack is concave (above linear midpoint): {}",
        out[80]
    );
    // decay: distance to sustain at 0.2 s after the peak is 1e-3 of the initial 0.5
    let d = out[a_end + 3200] - 0.5;
    assert!((d / 0.5 - 1e-3).abs() < 2e-4, "decay residue {d}");
    assert!((out[7999] - 0.5).abs() < 1e-3);
    // release T60 0.3 s: level at 8000 + 4800 should be 0.5 * 1e-3
    let r = out[8000 + 4800] / out[7999];
    assert!((r - 1e-3).abs() < 1e-4, "release ratio {r}");
    // retrigger from current level (no jump to 0)
    let code =
        "~a: gate 0 0.1\n~b: gate 0.105 0.1\n~g: mix ~a ~b\nout: ~g >> envx 0.02 0.1 0.3 0.05";
    let out = render::<64>(code, sr, sr / 4);
    let i = (0.105 * sr as f32) as usize;
    assert!(out[i - 1] > 0.05 && out[i] >= out[i - 1] && (out[i] - out[i - 1]).abs() < 0.01);
}

#[test]
fn svf_magnitude_response_matches_design() {
    let sr = 48000.0;
    let n = 32768;
    let resp = |mode: &str, q: f32, f: f64| {
        let ir = render::<64>(
            &format!("out: {IMPULSE} >> svf \\{mode} 1000 {q}"),
            sr as usize,
            n,
        );
        // rectangular DTFT of the impulse response = transfer function
        let w = std::f64::consts::TAU * f / sr;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in ir.iter().enumerate() {
            re += *v as f64 * (w * i as f64).cos();
            im += *v as f64 * (w * i as f64).sin();
        }
        (re * re + im * im).sqrt()
    };
    let near =
        |a: f64, b: f64, tol: f64, what: &str| assert!((a - b).abs() < tol, "{what}: {a} vs {b}");
    near(resp("lp", 0.707, 50.0), 1.0, 0.01, "lp passband");
    near(resp("lp", 0.707, 1000.0), 0.707, 0.01, "lp at fc = q");
    near(resp("lp", 4.0, 1000.0), 4.0, 0.05, "lp resonance = q");
    assert!(resp("lp", 0.707, 8000.0) < 0.02, "lp stopband");
    near(resp("bp", 4.0, 1000.0), 1.0, 0.01, "bp unity peak");
    near(resp("bp", 0.5, 1000.0), 1.0, 0.01, "bp unity peak (low q)");
    assert!(resp("bp", 4.0, 3000.0) < 0.15);
    near(resp("hp", 0.707, 15000.0), 1.0, 0.02, "hp passband");
    assert!(resp("hp", 0.707, 50.0) < 0.01, "hp stopband");
    assert!(resp("notch", 1.0, 1000.0) < 0.01, "notch depth");
    near(resp("notch", 1.0, 100.0), 1.0, 0.02, "notch passband");
}

#[test]
fn ladder_is_bounded_and_self_oscillates() {
    let sr = 48000;
    // passband gain ~1 at res 0, low drive (small-signal)
    let out = render::<64>("out: sin 100 >> mul 0.1 >> ladder 2000 0 1", sr, sr / 2);
    let g = rms(&out[sr / 4..]) / (0.1 / 2f32.sqrt());
    assert!((g - 1.0).abs() < 0.05, "ladder passband gain {g}");
    // high resonance self-oscillates near cutoff from a tiny kick
    let out = render::<64>(
        &format!("out: {IMPULSE} >> mul 0.01 >> ladder 1000 1.2 1"),
        sr,
        sr,
    );
    let tail = &out[sr / 2..];
    assert!(rms(tail) > 0.1, "no self-oscillation: {}", rms(tail));
    let f = peak_freq(tail, sr as f64, 500.0, 1500.0);
    assert!((f - 1000.0).abs() < 100.0, "oscillation at {f}");
    // extreme drive/resonance/cutoff sweeps stay bounded
    for code in [
        "~c: sig 20000\nout: noise 1 >> mul 100 >> ladder ~c 1.5 100",
        "~c: sin 50 >> mul 10000 >> add 10005\nout: saw 40 >> ladder ~c 1.5 50",
    ] {
        for sr in [8000, 16000, 48000, 192000] {
            let out = render::<64>(code, sr, sr / 2);
            assert!(
                finite(&out) && peak(&out) < 10.0,
                "{code} at {sr}: {}",
                peak(&out)
            );
        }
    }
}

#[test]
fn modes_place_partials_and_decay_at_t60() {
    for sr in [16000.0, 48000.0] {
        // bar: f_k = 300 * ratio_k
        let out = render::<64>(
            &format!("out: {IMPULSE} >> modes \\bar 300 2 0"),
            sr as usize,
            sr as usize,
        );
        for ratio in [1.0, 2.756, 5.404, 8.933] {
            let target = 300.0 * ratio;
            if target > 0.45 * sr {
                continue;
            }
            let f = peak_freq(&out, sr, target * 0.97, target * 1.03);
            assert!(
                cents(f, target).abs() < 2.0,
                "bar mode {target} measured {f} at {sr}"
            );
        }
        // damp 0: every mode decays with the requested T60
        let out = render::<64>(
            &format!("out: {IMPULSE} >> modes \\string 200 0.8 0"),
            sr as usize,
            sr as usize,
        );
        let t = t60_rms(&out, sr, 0.05, 0.6);
        assert!((t - 0.8).abs() < 0.03, "modes T60 {t} at {sr}");
        // damp 1: the 4th harmonic decays 4x faster
        let out = render::<64>(
            &format!("out: {IMPULSE} >> modes \\string 200 1.2 1"),
            sr as usize,
            sr as usize * 2,
        );
        let t1 = t60_at(&out, sr, 200.0, 0.1, 0.6, 0.2);
        let t4 = t60_at(&out, sr, 800.0, 0.05, 0.2, 0.1);
        assert!((t1 - 1.2).abs() < 0.06, "fundamental T60 {t1}");
        assert!((t4 - 0.3).abs() < 0.03, "4th mode T60 {t4}");
    }
    // modes above 0.45 sr are skipped and output stays finite for any frequency
    let out = render::<64>(
        &format!("out: {IMPULSE} >> modes \\cymbal 3000 2 0.5"),
        16000,
        16000,
    );
    assert!(finite(&out) && rms(&out) > 1e-4);
    assert!(dtft(&out, 16000.0, 7600.0) < 1e-3);
    for table in [
        "bar", "marimba", "xylo", "vibe", "glock", "tube", "bell", "membrane", "tom", "drum",
        "plate", "tine", "wood", "string", "pan", "cymbal", "gong",
    ] {
        let out = render::<64>(
            &format!("out: {IMPULSE} >> modes \\{table} 220 1 1 0 0.1"),
            16000,
            8000,
        );
        assert!(
            finite(&out) && peak(&out) > 0.05 && peak(&out) < 20.0,
            "{table}"
        );
    }
}

#[test]
fn string_is_in_tune_and_decays_at_t60() {
    let mut worst: f64 = 0.0;
    for sr in [16000usize, 48000] {
        let srf = sr as f64;
        for f0 in [30.0f64, 55.0, 110.0, 261.6, 440.0, 1000.0, 2000.0] {
            for (bright, stiff) in [(0.5, 0.0), (0.1, 0.0), (1.0, 0.0), (0.5, 0.6)] {
                let len = sr * 2;
                let out = render::<64>(
                    &format!("out: {IMPULSE} >> string {f0} 3 {bright} 0 {stiff}"),
                    sr,
                    len,
                );
                assert!(finite(&out));
                let seg = &out[sr / 10..sr / 10 + sr];
                let f = peak_freq(seg, srf, f0 * 0.97, f0 * 1.03);
                let c = cents(f, f0);
                worst = worst.max(c.abs());
                assert!(c.abs() < 5.0, "string {f0} Hz at {sr} (bright {bright} stiff {stiff}): {f:.3} Hz, {c:.2} cents");
            }
        }
        // decay of the fundamental follows t60
        for (f0, t60) in [(110.0, 2.0), (440.0, 1.0)] {
            let out = render::<64>(
                &format!("out: {IMPULSE} >> string {f0} {t60} 0.5"),
                sr,
                sr * 2,
            );
            let t = t60_at(&out, srf, f0, 0.2, 1.2, 0.25);
            println!("string {f0} Hz at {sr}: T60 {t:.3} (want {t60})");
            assert!(
                (t - t60).abs() / t60 < 0.1,
                "string {f0} T60 {t} (want {t60}) at {sr}"
            );
        }
    }
    println!("string worst tuning error {worst:.3} cents");
    // stiffness stretches partials roughly like a stiff string, f_n = n f0 sqrt(1 + B n^2),
    // with B = 0.02 stiff^2, while the fundamental stays in tune
    let sr = 48000;
    for stiff in [0.1f64, 0.2] {
        let b = 0.02 * stiff * stiff;
        let out = render::<64>(
            &format!("out: {IMPULSE} >> string 110 3 1 0 {stiff}"),
            sr,
            sr,
        );
        for n in [4.0f64, 8.0] {
            let theory = 600.0 * (1.0 + b * n * n).log2();
            let target = 110.0 * n * (1.0 + b * n * n).sqrt();
            let f = peak_freq(&out[4800..], sr as f64, target * 0.985, target * 1.015);
            let c = cents(f, 110.0 * n);
            println!(
                "stiff {stiff}: partial {n} at +{c:.1} cents (stiff-string theory +{theory:.1})"
            );
            assert!(
                (c - theory).abs() < 0.3 * theory + 1.0,
                "stiff {stiff} partial {n}: {c} vs {theory}"
            );
        }
    }
    // pluck position 0.5 suppresses the 2nd harmonic
    let a = render::<64>(&format!("out: {IMPULSE} >> string 220 3 1 0"), sr, sr);
    let b = render::<64>(&format!("out: {IMPULSE} >> string 220 3 1 0.5"), sr, sr);
    let ratio = |x: &[f32]| dtft(x, sr as f64, 440.0) / dtft(x, sr as f64, 220.0);
    assert!(
        ratio(&b) < 0.05 * ratio(&a),
        "pos 0.5 2nd harmonic {} vs {}",
        ratio(&b),
        ratio(&a)
    );
}

#[test]
fn drive_adaa_reduces_aliasing() {
    // 373 cycles in 4096 samples: true harmonics land on multiples of bin 373, aliases elsewhere
    let sr = 16000.0f64;
    let n = 4096;
    let f0 = 373.0 * sr / n as f64;
    let skip = 1000;
    let x: Vec<f32> = (0..n + skip)
        .map(|i| (std::f64::consts::TAU * f0 * i as f64 / sr).sin() as f32)
        .collect();
    let alias_ratio = |y: &[f32]| {
        let (mut harm, mut alias) = (0.0, 0.0);
        for k in 1..n / 2 {
            let w = std::f64::consts::TAU * k as f64 / n as f64;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in y.iter().enumerate() {
                re += *v as f64 * (w * i as f64).cos();
                im += *v as f64 * (w * i as f64).sin();
            }
            let e = re * re + im * im;
            if k % 373 == 0 {
                harm += e;
            } else {
                alias += e;
            }
        }
        alias / harm
    };
    for (mode, naive) in [
        ("tanh", (|u: f64| u.tanh()) as fn(f64) -> f64),
        ("hard", |u: f64| u.clamp(-1.0, 1.0)),
        ("fold", |u: f64| (std::f64::consts::FRAC_PI_2 * u).sin()),
    ] {
        let gain = 6.0;
        let out = render::<64>(
            &format!("out: sin {f0} >> drive {gain} \\{mode}"),
            sr as usize,
            n + skip,
        );
        let adaa = alias_ratio(&out[skip..]);
        let plain: Vec<f32> = x[skip..]
            .iter()
            .map(|v| naive(gain * *v as f64) as f32)
            .collect();
        let base = alias_ratio(&plain);
        println!("drive {mode}: alias/harmonic energy ADAA {adaa:.2e}, naive {base:.2e}");
        assert!(
            adaa < base * 0.5,
            "{mode}: ADAA alias {adaa:.2e} vs naive {base:.2e}"
        );
    }
    // tube adds even harmonics without DC
    let out = render::<64>("out: sin 200 >> drive 3 \\tube", 16000, 16000);
    let tail = &out[8000..];
    let mean = tail.iter().sum::<f32>() / tail.len() as f32;
    assert!(mean.abs() < 0.01, "tube DC {mean}");
    assert!(dtft(tail, 16000.0, 400.0) > 0.05 * dtft(tail, 16000.0, 200.0));
}

#[test]
fn oscillator_primitives_are_tuned_and_normalised() {
    let sr = 48000;
    // unison: pitch centred, loudness roughly independent of voice count
    let r1 = rms(&render::<64>("out: unison 220 1 0", sr, sr));
    for voices in [2, 5, 16] {
        let out = render::<64>(&format!("out: unison 220 {voices} 20"), sr, sr);
        let r = rms(&out);
        assert!(
            (r / r1 - 1.0).abs() < 0.35,
            "{voices} voices rms {r} vs {r1}"
        );
    }
    let f = peak_freq(
        &render::<64>("out: unison 220 1 0 \\squ", sr, sr),
        sr as f64,
        210.0,
        230.0,
    );
    assert!(cents(f, 220.0).abs() < 1.0);
    // glottal: periodic, zero-mean, falling spectrum
    let out = render::<64>("out: glottal 150 0.6", sr, sr);
    let tail = &out[4800..];
    let mean = tail.iter().sum::<f32>() / tail.len() as f32;
    assert!(mean.abs() < 0.01, "glottal mean {mean}");
    let f = peak_freq(tail, sr as f64, 140.0, 160.0);
    assert!(cents(f, 150.0).abs() < 1.0);
    assert!(dtft(tail, sr as f64, 150.0 * 20.0) < dtft(tail, sr as f64, 150.0 * 2.0));
    // pm with index 0 is a pure sine; feedback/index stay bounded
    let out = render::<64>("out: pm 440 2 0", sr, 4800);
    let ideal: Vec<f32> = (0..4800)
        .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin())
        .collect();
    assert!(out.iter().zip(&ideal).all(|(a, b)| (a - b).abs() < 1e-3));
    let out = render::<64>("out: pm 440 3 64 2", sr, sr);
    assert!(finite(&out) && peak(&out) <= 1.0001);
    let out = render::<64>("out: metal 205.3", sr, sr);
    assert!(finite(&out) && peak(&out) <= 1.2 && rms(&out) > 0.1);
}

#[test]
fn formant_peaks_follow_the_vowel() {
    let sr = 16000.0;
    for (vowel, f1, f2) in [
        (0.0, 730.0, 1090.0),
        (2.0, 270.0, 2290.0),
        (4.0, 300.0, 870.0),
    ] {
        let out = render::<64>(
            &format!("out: {IMPULSE} >> formant {vowel} 1"),
            sr as usize,
            8192,
        );
        let p1 = peak_freq(&out, sr, f1 * 0.8, f1 * 1.2);
        assert!((p1 / f1 - 1.0).abs() < 0.08, "vowel {vowel} F1 {p1}");
        let p2 = peak_freq(&out, sr, f2 * 0.85, f2 * 1.15);
        assert!((p2 / f2 - 1.0).abs() < 0.08, "vowel {vowel} F2 {p2}");
        // the cascade is normalised to unity gain at F1 (transfer function = DTFT of the IR)
        let w = std::f64::consts::TAU * f1 / sr;
        let (re, im) = out.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| {
            (
                re + *v as f64 * (w * i as f64).cos(),
                im + *v as f64 * (w * i as f64).sin(),
            )
        });
        let g = (re * re + im * im).sqrt();
        assert!((g - 1.0).abs() < 0.02, "vowel {vowel} gain at F1 {g}");
    }
    // size scales formants
    let out = render::<64>(&format!("out: {IMPULSE} >> formant 0 1.2"), 16000, 8192);
    let p1 = peak_freq(&out, sr, 730.0, 1000.0);
    assert!((p1 / (730.0 * 1.2) - 1.0).abs() < 0.08, "scaled F1 {p1}");
}

#[test]
fn effects_behave() {
    let sr = 48000;
    // comb resonates at 1000/ms Hz
    let out = render::<64>(&format!("out: {IMPULSE} >> comb 2.5 0.95 0"), sr, sr);
    let f = peak_freq(&out, sr as f64, 350.0, 450.0);
    assert!(cents(f, 400.0).abs() < 5.0, "comb {f}");
    // crush: 1-bit output takes values in {-1, 0, 1}; rate holds samples
    let out = render::<64>("out: sin 100 >> crush 1 1000", sr, 4800);
    assert!(out.iter().all(|x| [-1.0, 0.0, 1.0].contains(x)));
    let out = render::<64>("out: sin 100 >> crush 24 1000", sr, 4800);
    assert!(out[..48].windows(2).all(|w| w[0] == w[1]));
    // chorus / rotary keep level near the input and stay finite
    for code in [
        "out: sin 300 >> chorus 1 4 0.5",
        "out: sin 300 >> rotary 1 1",
        "out: sin 300 >> rotary 0 1",
    ] {
        let out = render::<64>(code, sr, sr);
        let r = rms(&out[sr / 2..]);
        assert!(finite(&out) && r > 0.2 && r < 1.2, "{code}: rms {r}");
    }
    // room: wet tail decays with roughly the requested T60
    let out = render::<64>(&format!("out: {IMPULSE} >> room 0.6 1.0 0 1"), sr, sr * 2);
    let t = t60_rms(&out, sr as f64, 0.2, 1.2);
    assert!((t - 1.0).abs() < 0.2, "room T60 {t}");
}

#[test]
fn offline_instrument_patches_render() {
    let renderer = OfflineRenderer::<64>::new(16000).unwrap();
    let patches = [
        // marimba: mallet click into a tuned-bar modal bank
        "~hit: ~gate >> trig >> mul ~velocity\nout: ~hit >> modes \\marimba ~pitch 0.8 1.5 0.2 >> mul 0.5",
        // plucked string with velocity-dependent brightness
        "~burst: ~gate >> envx 0 0.01 0 0.005\n~b: ~velocity >> mul 0.5 >> add 0.3\n~ex: noise 7 >> mul ~burst\nout: ~ex >> string ~pitch 2 ~b 0.18 >> mul 0.3",
        // acid bass
        "~env: ~gate >> envx 0.002 0.25 0 0.05\n~c: ~env >> mul 2500 >> add 200\nout: unison ~pitch 3 12 >> ladder ~c 1.0 2 >> mul ~env >> drive 2",
        // vocal-ish pad
        "~env: ~gate >> envx 0.1 0.5 0.7 0.3\nout: glottal ~pitch 0.55 >> formant 1.5 1 >> chorus 0.7 3 0.4 >> mul ~env",
        // 808-ish hat
        "~env: ~gate >> envx 0 0.08 0 0.02\nout: metal 205.3 >> svf \\hp 7000 0.7 >> mul ~env",
        // FM electric piano + rotary
        "~env: ~gate >> envx 0.001 2 0 0.3\n~i: ~env >> mul 2\nout: pm ~pitch 1 ~i 0.2 >> mul ~env >> rotary 0.2 0.7 >> room 0.3 0.8 0.4 0.2",
    ];
    let notes: Vec<NoteEvent> = (0..4)
        .map(|k| NoteEvent {
            onset_seconds: 0.25 * k as f64,
            duration_seconds: 0.2,
            midi_pitch: 45.0 + 7.0 * k as f32,
            velocity: 0.5 + 0.1 * k as f32,
        })
        .collect();
    for patch in patches {
        let audio = renderer.render_notes(patch, &notes, 32000, 0.5).unwrap();
        let mono: Vec<f32> = audio.iter().map(|f| f[0]).collect();
        assert!(
            finite(&mono) && rms(&mono) > 1e-3 && peak(&mono) < 10.0,
            "{patch}"
        );
    }
}

/// Per-node cost; run with `--ignored --nocapture` (release) for the table in SYNTHESIS.md.
#[test]
#[ignore]
fn bench_primitives() {
    let sr = 16000;
    let seconds = 20;
    let base = "~f: sig 220\n";
    let cases = [
        ("baseline: noise", "out: noise 1".to_string()),
        ("trig", "out: noise 1 >> trig".into()),
        ("envx", "out: noise 1 >> envx 0.01 0.2 0.5 0.3".into()),
        ("svf const", "out: noise 1 >> svf \\lp 1000 0.7".into()),
        (
            "svf modulated",
            "~c: noise 2 >> mul 500 >> add 1000\nout: noise 1 >> svf \\lp ~c 0.7".into(),
        ),
        ("ladder const", "out: noise 1 >> ladder 1000 0.8 2".into()),
        (
            "ladder modulated",
            "~c: noise 2 >> mul 500 >> add 1000\nout: noise 1 >> ladder ~c 0.8 2".into(),
        ),
        ("modes bar (8)", "out: noise 1 >> modes \\bar 220 1".into()),
        (
            "modes cymbal (32)",
            "out: noise 1 >> modes \\cymbal 220 1".into(),
        ),
        (
            "modes cymbal (32) freq-mod",
            "~m: noise 2 >> mul 5 >> add 220\nout: noise 1 >> modes \\cymbal ~m 1".into(),
        ),
        ("string", "out: noise 1 >> string 220 2 0.5 0.2".into()),
        (
            "string stiff",
            "out: noise 1 >> string 220 2 0.5 0.2 0.5".into(),
        ),
        (
            "string freq-mod",
            "~m: sin 5 >> mul 2 >> add 220\nout: noise 1 >> string ~m 2 0.5".into(),
        ),
        ("unison 7 saw", "out: unison 220 7 20".into()),
        ("unison 16 squ", "out: unison 220 16 20 \\squ".into()),
        ("glottal", "out: glottal 220 0.6".into()),
        ("formant const", "out: noise 1 >> formant 1 1".into()),
        (
            "formant vowel-mod",
            "~v: sin 1 >> mul 2 >> add 2\nout: noise 1 >> formant ~v 1".into(),
        ),
        ("drive tanh", "out: noise 1 >> drive 4".into()),
        ("drive hard", "out: noise 1 >> drive 4 \\hard".into()),
        ("crush", "out: noise 1 >> crush 8 8000".into()),
        ("chorus", "out: noise 1 >> chorus 0.8 3 0.5".into()),
        ("comb", "out: noise 1 >> comb 5 0.8 0.2".into()),
        ("rotary", "out: noise 1 >> rotary 1 1".into()),
        ("room", "out: noise 1 >> room 0.5 1.5 0.3 0.3".into()),
        ("plate (stock)", "out: noise 1 >> plate 0.3".into()),
        ("metal", "out: metal 205.3".into()),
        ("pm", "out: pm 220 2 3 0.3".into()),
        ("stock lpf", "out: noise 1 >> lpf 1000 1".into()),
        ("stock adsr", "out: noise 1 >> adsr 0.01 0.1 0.5 0.1".into()),
        ("stock sin", "out: sin 220".into()),
    ];
    let time = |code: &str| {
        let code = format!("{base}{code}");
        let mut engine = Engine::<64>::new();
        engine.try_set_sr(sr).unwrap();
        engine.update_with_code(&code).unwrap();
        let blocks = sr * seconds / 64;
        for _ in 0..blocks / 10 {
            engine.try_next_block(vec![]).unwrap();
        }
        let t = Instant::now();
        for _ in 0..blocks {
            engine.try_next_block(vec![]).unwrap();
        }
        t.elapsed().as_nanos() as f64 / (blocks * 64) as f64
    };
    let baseline = time("out: noise 1");
    println!("{:32} {:>10} {:>10}", "node", "ns/sample", "net ns");
    for (name, code) in cases {
        let t = time(&code);
        println!("{name:32} {t:10.1} {:10.1}", t - baseline);
    }
    // a typical whole instrument voice (exciter + resonator + filter + env + fx)
    let voice = "~env: ~gate >> envx 0.002 0.3 0 0.1\n~gate: gate 0 10\n~ex: noise 3 >> mul ~env\nout: ~ex >> string 220 2 0.5 0.2 >> svf \\lp 3000 0.7 >> drive 2 \\tube >> mul ~env";
    let t = time(voice);
    println!(
        "typical string voice: {t:.1} ns/sample = {:.0}x real time at 16 kHz",
        1e9 / (t * sr as f64)
    );
}

/// The example voices documented in SYNTHESIS.md must stay valid.
#[test]
fn documented_examples_render() {
    let renderer = OfflineRenderer::<64>::new(16000).unwrap();
    let notes = [NoteEvent {
        onset_seconds: 0.0,
        duration_seconds: 0.3,
        midi_pitch: 57.0,
        velocity: 0.8,
    }];
    for patch in [
        r#"// marimba: one impulse per note into tuned-bar modes
~hit: ~gate >> trig >> mul ~velocity
out: ~hit >> svf \lp 3000 0.5 >> mul 8 >> modes \marimba ~pitch 1.2 1.5 0.3 >> mul 0.4"#,
        r#"// plucked string: short noise burst exciter
~burst: ~gate >> envx 0 0.008 0 0.004 >> mul ~velocity
out: noise 7 >> mul ~burst >> string ~pitch 3 0.55 0.18 0.03"#,
        r#"// tom with an exponential pitch drop
~drop: ~gate >> envx 0 0.25 0 0.05 >> mul 0.3 >> add 1
~f: ~drop >> mul ~pitch
out: ~gate >> trig >> modes \tom ~f 0.5 1.5 -0.5 0.03"#,
        r#"// acid bass
~env: ~gate >> envx 0.002 0.3 0 0.05
~c: ~env >> mul 2500 >> add 250
out: unison ~pitch 1 0 >> ladder ~c 1.05 2 >> mul ~env >> drive 1.5"#,
    ] {
        let audio = renderer.render_notes(patch, &notes, 16000, 0.5).unwrap();
        let mono: Vec<f32> = audio.iter().map(|f| f[0]).collect();
        assert!(finite(&mono) && rms(&mono) > 1e-3, "{patch}");
    }
}
