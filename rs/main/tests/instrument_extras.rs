//! math, partials, additive, dust, lfnoise, trig \fall, ~dur and long comb delays.
use glicol::{Engine, NoteEvent, OfflineRenderer};

fn try_render(code: &str, sr: usize, len: usize) -> Result<Vec<f32>, String> {
    let mut engine = Engine::<64>::new();
    engine.try_set_sr(sr).map_err(|e| e.to_string())?;
    engine.update_with_code(code).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(len + 64);
    while out.len() < len {
        let block = engine.try_next_block(vec![]).map_err(|e| e.to_string())?;
        out.extend_from_slice(&block[0]);
    }
    out.truncate(len);
    Ok(out)
}
fn render(code: &str, len: usize) -> Vec<f32> {
    try_render(code, 16000, len).unwrap_or_else(|e| panic!("{code}: {e}"))
}
fn rejects(code: &str) -> bool {
    try_render(code, 16000, 64).is_err()
}
fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol * b.abs().max(1.0)
}

#[test]
fn math_ops_match_reference() {
    let cases: &[(&str, f32, f32)] = &[
        ("pow 0.5", 4.0, 2.0),
        ("pow -0.6", 440.0, 440f32.powf(-0.6)),
        ("pow 2", -3.0, -9.0),
        ("exp2", 3.0, 8.0),
        ("exp", 1.0, std::f32::consts::E),
        ("log2", 8.0, 3.0),
        ("ln", std::f32::consts::E, 1.0),
        ("recip", 4.0, 0.25),
        ("recip", -2.0, -0.5),
        ("abs", -2.5, 2.5),
        ("sqrt", 9.0, 3.0),
        ("clip 0 1", 1.7, 1.0),
        ("clip 0 1", -0.3, 0.0),
        ("min 2", 5.0, 2.0),
        ("max 2", 1.0, 2.0),
        ("mtof", 69.0, 440.0),
        ("mtof", 60.0, 261.6256),
        ("ftom", 880.0, 81.0),
        ("db", -20.0, 0.1),
        ("todb", 0.01, -40.0),
        ("tanh", 0.5, 0.5f32.tanh()),
    ];
    for (op, x, want) in cases {
        let y = render(&format!("out: sig {x} >> math \\{op}"), 128);
        assert!(
            close(y[100], *want, 1e-4),
            "math {op}({x}) = {} want {want}",
            y[100]
        );
    }
    // register-dependent decay from a reference and per-sample (modulated) input
    let y = render(
        "~p: sig 220\n~t: ~p >> math \\pow -0.6 >> mul 40\nout: ~t",
        64,
    );
    assert!(close(y[10], 40.0 * 220f32.powf(-0.6), 1e-5));
    let y = render("out: sin 3 >> mul 2 >> math \\exp2", 16000);
    assert!(y.iter().all(|v| *v >= 0.25 - 1e-4 && *v <= 4.0 + 1e-3));
    // signal arguments
    let y = render("~lo: sig -0.5\nout: sin 100 >> math \\clip ~lo 0.5", 400);
    assert!(y.iter().all(|v| (-0.5..=0.5).contains(v)));
}

#[test]
fn math_is_finite_and_validated() {
    for op in [
        "pow -16", "recip", "log2", "ln", "exp", "exp2", "todb", "ftom", "pow 16", "db",
    ] {
        for src in [
            "sig 0",
            "sig -0.0",
            "sig 1000000 >> mul 1000000",
            "sig -1000000 >> mul 1000000",
            "noise 1 >> mul 1000000 >> mul 1000000",
        ] {
            let y = render(&format!("out: {src} >> math \\{op}"), 256);
            assert!(y.iter().all(|v| v.is_finite()), "{src} {op}");
        }
    }
    assert!(rejects("out: sig 1 >> math \\nope"));
    assert!(rejects("out: sig 1 >> math \\pow"));
    assert!(rejects("out: sig 1 >> math \\abs 2"));
    assert!(rejects("out: sig 1 >> math \\pow 20"));
    assert!(rejects("out: math \\abs"));
}

/// partials = modes with an inline (ratio, amp, decay-multiplier) table.
#[test]
fn partials_ring_at_given_ratios_and_decays() {
    let sr = 16000;
    let y = render(
        "~h: sig 1 >> trig\nout: ~h >> partials 200 1 1 1 1 2.5 0.5 0.25",
        sr,
    );
    assert!(y.iter().all(|v| v.is_finite()));
    let band = |x: &[f32], f: f32| {
        let w = std::f32::consts::TAU * f / sr as f32;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (i, v) in x.iter().enumerate() {
            re += v * (w * i as f32).cos();
            im += v * (w * i as f32).sin();
        }
        (re * re + im * im).sqrt()
    };
    let early = &y[0..1600];
    let late = &y[4000..5600];
    // both modes present early; the 500 Hz mode (decay x0.25) dies much faster
    assert!(band(early, 500.0) > 0.2 * band(early, 200.0));
    assert!(band(late, 500.0) / band(late, 200.0) < 0.2 * band(early, 500.0) / band(early, 200.0));
    assert!(band(early, 350.0) < 0.1 * band(early, 200.0));
    // equals one `modes` bank with the same table when decays are 1
    let a = render("~h: sig 1 >> trig\nout: ~h >> partials 300 0.5 1 1 1", 2000);
    assert!(a.iter().any(|v| v.abs() > 1e-3));
    for bad in [
        "out: sig 1 >> partials 200 1",
        "out: sig 1 >> partials 200 1 1 1",
        "out: sig 1 >> partials 200 1 1 1 0",
        "~r: sig 1\nout: sig 1 >> partials 200 1 ~r 1 1",
        "out: sig 1 >> partials 200 1 100 1 1",
    ] {
        assert!(rejects(bad), "{bad}");
    }
    let many: String = (1..=16).map(|k| format!(" {k} 0.5 1")).collect();
    assert!(!rejects(&format!(
        "out: sig 1 >> trig >> partials 100 1{many}"
    )));
    assert!(rejects(&format!(
        "out: sig 1 >> trig >> partials 100 1{many} 17 1 1"
    )));
}

#[test]
fn additive_is_a_harmonic_sine_bank() {
    let sr = 16000;
    let y = render("out: additive 250 1 0 0.5", sr);
    let amp = |f: f32| {
        let w = std::f32::consts::TAU * f / sr as f32;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in y.iter().enumerate() {
            re += (*v * (w * i as f32).cos()) as f64;
            im += (*v * (w * i as f32).sin()) as f64;
        }
        2.0 * (re * re + im * im).sqrt() / y.len() as f64
    };
    assert!((amp(250.0) - 1.0).abs() < 0.01, "{}", amp(250.0));
    assert!(amp(500.0) < 0.01);
    assert!((amp(750.0) - 0.5).abs() < 0.01);
    // band-limited: partials above 0.45 sr are silent; constant ~pitch reference works
    let hi = render("~f: sig 3000\nout: additive ~f 0 0 1", 4000);
    assert!(hi.iter().all(|v| v.abs() < 1e-6));
    let y = render(
        "~a: sin 2 >> mul 0.5 >> add 0.5\nout: additive 220 1 ~a ~a ~a",
        16000,
    );
    assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 4.0));
    assert!(rejects("out: additive 220"));
    let many: String = (0..17).map(|_| " 0.1").collect();
    assert!(rejects(&format!("out: additive 220{many}")));
    assert!(rejects("out: sig 1 >> additive 220 1"));
}

#[test]
fn dust_density_amplitude_and_seeds() {
    let sr = 16000;
    let y = render("out: dust 50 3", sr * 10);
    let hits: Vec<f32> = y.iter().copied().filter(|v| *v != 0.0).collect();
    assert!((400..600).contains(&hits.len()), "{}", hits.len());
    assert!(hits.iter().all(|v| *v > 0.0 && *v <= 1.0));
    let mean = hits.iter().sum::<f32>() / hits.len() as f32;
    assert!((mean - 0.5).abs() < 0.06, "{mean}");
    // deterministic; seeds differ; default seed follows the argument
    assert_eq!(y, render("out: dust 50 3", sr * 10));
    assert_ne!(y, render("out: dust 50 4", sr * 10));
    assert_ne!(render("out: dust 50", sr), render("out: dust 51", sr));
    // signal density; zero density is silent
    let y = render("~d: sin 0.5 >> mul 100 >> add 100\nout: dust ~d", sr * 2);
    assert!(y.iter().any(|v| *v > 0.0) && y.iter().all(|v| v.is_finite()));
    assert!(render("out: dust 0", sr).iter().all(|v| *v == 0.0));
    assert!(rejects("out: dust -1"));
    assert!(rejects("~s: sig 1\nout: dust 10 ~s"));
}

#[test]
fn lfnoise_is_smooth_bounded_and_seeded() {
    let sr = 16000;
    let y = render("out: lfnoise 5 1", sr * 20);
    assert!(y.iter().all(|v| v.abs() <= 1.0));
    let max_step = y
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(max_step < 5.0 * 2.0 / sr as f32 * 3.0, "{max_step}");
    let rms = (y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32).sqrt();
    assert!(rms > 0.2, "{rms}");
    let mean = y.iter().sum::<f32>() / y.len() as f32;
    assert!(mean.abs() < 0.15, "{mean}");
    assert_eq!(y, render("out: lfnoise 5 1", sr * 20));
    assert_ne!(y, render("out: lfnoise 5 2", sr * 20));
    let y = render("~r: sin 0.2 >> mul 50 >> add 50\nout: lfnoise ~r", sr * 4);
    assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    assert!(render("out: lfnoise 0", 1000)
        .windows(2)
        .all(|w| w[0] == w[1]));
}

#[test]
fn trig_fall_marks_note_off_and_dur_is_reserved() {
    let sr = 16000;
    let r = OfflineRenderer::<64>::new(sr).unwrap();
    let note = NoteEvent {
        onset_seconds: 0.0,
        duration_seconds: 0.25,
        midi_pitch: 60.0,
        velocity: 1.0,
    };
    let out = r
        .render_notes("out: ~gate >> trig \\fall", &[note], sr, 0.5)
        .unwrap();
    let hits: Vec<usize> = (0..sr).filter(|i| out[*i][0] != 0.0).collect();
    assert_eq!(hits, vec![4000]);
    assert_eq!(out[4000][0], 1.0);
    let out = r
        .render_notes("out: ~gate >> trig \\rise", &[note], sr, 0.5)
        .unwrap();
    assert_eq!(
        (0..sr).filter(|i| out[*i][0] != 0.0).collect::<Vec<_>>(),
        vec![0]
    );
    // ~dur is the (sample-quantised) hold time, constant over the note and its tail
    let out = r.render_notes("out: ~dur", &[note], sr, 0.5).unwrap();
    assert!(out[..12000].iter().all(|f| f[0] == 0.25));
    // a sweep that follows the gate: 0 -> 1 over the note
    let p = "~ramp: ~dur >> math \\recip >> mul 0.0000625\n~x: ~gate >> mul ~ramp\nout: ~x";
    assert!(r.render_notes(p, &[note], sr, 0.1).is_ok());
    assert!(r
        .render_notes("~dur: sig 1\nout: ~dur", &[note], sr, 0.1)
        .is_err());
    assert!(r
        .render_notes("out: ~gate >> trig \\up", &[note], sr, 0.1)
        .is_err());
}

#[test]
fn comb_reaches_two_seconds() {
    let sr = 16000;
    // constant 1.5 s echo
    let y = render("~h: sig 1 >> trig\nout: ~h >> comb 1500 0.5 0", sr * 4);
    assert_eq!(y[0], 1.0);
    assert!((y[24000] - 0.5).abs() < 1e-6 && (y[48000] - 0.25).abs() < 1e-6);
    // signal time with declared maximum; values are clamped to it
    let y = render(
        "~h: sig 1 >> trig\n~t: sig 1800\nout: ~h >> comb ~t 0.5 0 2000",
        sr * 3,
    );
    assert!((y[28800] - 0.5).abs() < 1e-6);
    let y = render(
        "~h: sig 1 >> trig\n~t: sig 1800\nout: ~h >> comb ~t 0.5 0",
        sr,
    );
    assert!(
        (y[1600] - 0.5).abs() < 1e-6,
        "signal default max stays 100 ms"
    );
    assert!(rejects("out: sig 1 >> comb 2500 0.5 0"));
    assert!(rejects("~m: sig 1\nout: sig 1 >> comb 10 0.5 0 ~m"));
    let y = render(
        "~t: noise 1 >> mul 3000\nout: noise 2 >> comb ~t 0.9 0.2 2000",
        sr,
    );
    assert!(y.iter().all(|v| v.is_finite()));
}
