//! Whole-patch throughput and denormal regressions for the offline note host.
//! `cargo test --release -p glicol --test engine_perf -- --ignored --nocapture`
use glicol::{NoteEvent, OfflineRenderer};
use std::time::Instant;

/// Realistic voice templates (default personas of the music-decompiler instrument bank).
pub const PIANO: &str = r"~k: ~pitch >> mul 0.00083 >> drive 1
~t60: ~k >> mul -9.05749 >> add 10.84634 >> mul ~gate >> add 0.17889
~tp: ~t60 >> mul 0.17321
~st: ~k >> mul 0.12649 >> add 0.0506
~v2: ~velocity >> mul ~velocity
~vv: ~v2 >> mul 4.47214 >> add 4.47214
~hc: ~pitch >> mul ~vv >> add 150
~ex: ~gate >> trig >> mul ~v2 >> svf \bp 15 0.5 >> mul 40 >> svf \lp ~hc 0.6
~f1: ~pitch >> mul 0.9995
~f2: ~pitch >> mul 1.0005
~sa: ~ex >> string ~f1 ~tp 0.5 0.17 ~st
~sb: ~ex >> string ~f2 ~t60 0.5 0.17 ~st >> mul 0.27386
~ce: ~gate >> envx 0 0.012 0 0.01 >> mul ~v2 >> mul ~v2
~cn: noise 13 >> mul ~ce >> svf \hp 1500 0.7 >> mul 0.03162
~ke: ~gate >> envx 0 0.05 0 0.05 >> mul ~v2
~kn: noise 11 >> mul ~ke >> svf \bp 110 1.2 >> mul 0.03162
~s: mix ~sa ~sb ~cn ~kn
~bx: ~s >> svf \bp 221.35944 1.5 >> mul 1
out: mix ~s ~bx >> svf \hp 89.44272 0.7 >> svf \lp 3078.96086 0.7 >> room 0.6 0.94868 0.4 0.25 >> mul 0.8
";

pub const GUITAR: &str = r"~exe: ~gate >> trig >> add 0.000001 >> onepole 0.028052 >> mul 6.188
~exn: noise 7 >> mul ~exe >> mul ~velocity >> mul 1.3315
~iv: ~velocity >> mul -1 >> add 1
~exa: ~exn >> svf \lp 848.5 0.6 >> mul ~velocity
~exb: ~exn >> svf \lp 212.1 0.6 >> mul ~iv
~fk: ~pitch >> mul 0.001
~t60: ~fk >> mul -3.0015188 >> add 7.7563856 >> mul ~fk >> add -6.8075397 >> mul ~fk >> add 2.8419704 >> mul ~gate >> add 0.14142
~br: ~velocity >> mul 0.15 >> add 0.575
~s1: mix ~exa ~exb >> string ~pitch ~t60 ~br 0.11619 0.03
~f2: ~pitch >> mul 1.00025835
~t2: ~t60 >> mul 0.5
~s2: mix ~exa ~exb >> string ~f2 ~t2 ~br 0.11619 0.03 >> mul 0.6
~s: mix ~s1 ~s2 >> mul 0.75
~b1: ~s >> svf \bp 144.2 4 >> mul 0.24495
~b2: ~s >> svf \bp 355 3 >> mul 0.14697
out: mix ~s ~b1 ~b2 >> svf \lp 3019.9 0.7 >> mul 10
";

pub const VIBES: &str = r"~hit: ~gate >> trig >> mul ~velocity
~mc: ~velocity >> mul ~velocity >> mul 4.33013 >> add 1.73205 >> mul ~pitch
~ex: ~hit >> svf \lp ~mc 0.6
~tp: ~pitch >> mul 0.00142857 >> drive 1 \tanh >> mul -2.47214 >> add 4.47214
~p0: ~ex >> modes \bar ~pitch ~tp 4 -4 >> mul 1
~p1f: ~pitch >> mul 4
~p1t: ~tp >> mul 0.125
~p1: ~ex >> modes \bar ~p1f ~p1t 4 -4 >> mul 0.070711
~p2f: ~pitch >> mul 10
~p2t: ~tp >> mul 0.031623
~p2: ~ex >> modes \bar ~p2f ~p2t 4 -4 >> mul 0.028284
~cke: ~gate >> envx 0 0.012 0 0.012 >> mul ~velocity >> mul ~velocity >> mul 0.01225
~ck: noise 11 >> svf \lp ~mc 0.7 >> mul ~cke
~am: sin 3.4641 >> mul 0.15 >> add 0.85
~dm: ~gate >> envx 0 0 1 0.54772
out: mix ~p0 ~p1 ~p2 ~ck >> mul ~am >> mul ~dm >> mul 0.7
";

pub const SNARE: &str = r"~v1: ~velocity >> mul 0.6 >> add 0.4
~v2: ~velocity >> mul ~velocity
~g: ~v1 >> mul ~velocity
~hit: ~gate >> trig >> mul ~v1
~fe: ~gate >> envx 0 0.06 0 0.06 >> mul ~v1 >> mul 54.77 >> add 219.09
~vb: ~velocity >> mul 1.5 >> add -3
~xe: ~gate >> envx 0 0.008 0 0.008 >> mul ~v1 >> mul 0.02598
~xn: noise 77 >> mul ~xe
~exc: mix ~hit ~xn
~head: ~exc >> modes \membrane ~fe 0.15492 1.5 ~vb 0.04 >> mul 0.0495
~we: ~gate >> envx 0.00224 0.21909 0 0.21909 >> mul ~v1
~wc: ~v1 >> mul 4330.1
~wires: noise 3 >> svf \hp 866 0.7 >> svf \lp ~wc 0.7 >> mul ~we >> mul 0.07746
~rim: ~gate >> trig >> mul ~v2 >> modes \bar 1183.2 0.12 1.5 -0.5 0.1 >> mul 0.01897
~ce: ~gate >> envx 0 0.004 0 0.004 >> mul ~v2
~click: noise 11 >> svf \hp 2000 0.7 >> mul ~ce >> mul 0.05477
out: mix ~head ~wires ~rim ~click >> drive 1.73205 >> mul 1.27755 >> room 0.45 0.54772 0.4 0.3 >> mul ~g
";

pub const ORGAN: &str = r"~f0: ~pitch >> mul 0.499711
~p0: sin ~f0 >> mul 0.08343
~f1: ~pitch >> mul 1.500204
~p1: sin ~f1 >> mul 0.08343
~f2: ~pitch >> mul 0.999695
~p2: sin ~f2 >> mul 0.08343
~f3: ~pitch >> mul 2.000818
~w3: ~pitch >> mul -0.0011429 >> add 3 >> drive 1 \hard >> mul 0.5 >> add 0.5
~p3: sin ~f3 >> mul ~w3 >> mul 0.08343
~f4: ~pitch >> mul 2.999903
~w4: ~pitch >> mul -0.0017143 >> add 3 >> drive 1 \hard >> mul 0.5 >> add 0.5
~p4: sin ~f4 >> mul ~w4 >> mul 0.08343
~f5: ~pitch >> mul 3.998106
~w5: ~pitch >> mul -0.0022857 >> add 3 >> drive 1 \hard >> mul 0.5 >> add 0.5
~p5: sin ~f5 >> mul ~w5 >> mul 0.08343
~pe: ~gate >> envx 0.001 0.3873 0 0.01
~ce: ~gate >> envx 0 0.006 0 0.004 >> mul ~velocity >> mul ~velocity
~ck: noise 3 >> mul ~ce >> svf \bp 1414.21356 0.8 >> mul 0.21213
~env: ~gate >> envx 0.004 0.01 1 0.03
~o: mix ~p0 ~p1 ~p2 ~p3 ~p4 ~p5 >> mul ~env
~xp: ~velocity >> mul 0.35 >> add 0.65
out: mix ~o ~ck >> chorus 6.9 1.09545 0.5 >> rotary 0.5 0.5 >> svf \lp 3974.92138 0.7 >> mul ~xp >> mul 0.7
";

pub const PATCHES: [(&str, &str); 5] = [
    ("piano", PIANO),
    ("guitar", GUITAR),
    ("vibes", VIBES),
    ("snare", SNARE),
    ("organ", ORGAN),
];

fn notes(count: usize, dur: f64) -> Vec<NoteEvent> {
    (0..count)
        .map(|i| NoteEvent {
            onset_seconds: i as f64 * 0.25,
            duration_seconds: dur,
            midi_pitch: 36.0 + ((i * 7) % 48) as f32,
            velocity: 0.3 + 0.6 * ((i * 5) % 7) as f32 / 6.0,
        })
        .collect()
}

/// Real-time factor per voice: rendered voice-seconds / wall seconds.
fn voice_rt(patch: &str, sr: usize, count: usize, dur: f64, release: f64) -> f64 {
    let r = OfflineRenderer::<64>::new(sr).unwrap();
    let ev = notes(count, dur);
    let frames = ((count as f64 * 0.25 + dur + release) * sr as f64) as usize + 64;
    // warm-up (also validates)
    r.render_notes(patch, &ev[..1], frames, release).unwrap();
    let t = Instant::now();
    let out = r.render_notes(patch, &ev, frames, release).unwrap();
    let wall = t.elapsed().as_secs_f64();
    assert!(out.iter().flatten().all(|x| x.is_finite()));
    count as f64 * (dur + release) / wall
}

#[test]
#[ignore]
fn patch_throughput() {
    let sr = 16000;
    println!("{:10} {:>6} {:>10}", "patch", "xRT", "ns/sample");
    for (name, patch) in PATCHES {
        let rt = voice_rt(patch, sr, 24, 1.0, 2.0);
        println!("{name:10} {rt:6.0} {:10.0}", 1e9 / (rt * sr as f64));
    }
}

/// Decaying tails must not become slower than the attack (denormal regression).
/// Before FTZ/DAZ and the envx sustain snap, a held `envx .. 0 ..` (sustain 0) cost
/// 15 -> 57 ns/sample once its level went subnormal, and legacy `plate` 286 -> 438.
#[test]
fn decaying_tails_stay_fast() {
    use glicol::Engine;
    let code = r"~g: sig 1 >> mul 1
~a: ~g >> envx 0 0.01 0 0.01 >> envx 0 0.01 0 0.01 >> envx 0 0.02 0 0.01
out: ~a >> mul 0.5";
    let mut engine = Engine::<64>::new();
    engine.try_set_sr(16000).unwrap();
    engine.update_with_code(code).unwrap();
    // best-of-blocks timing is robust against a busy machine
    let mut block_cost = |blocks: usize| {
        let mut best = f64::MAX;
        for _ in 0..blocks {
            let t = Instant::now();
            let out = engine.try_next_block(vec![]).unwrap();
            assert!(out[0].iter().all(|x| x.is_finite()));
            best = best.min(t.elapsed().as_secs_f64());
        }
        best
    };
    block_cost(30); // warm up
    let head = block_cost(40);
    block_cost(16000 * 20 / 64); // everything decays for 20 s
    let tail = block_cost(500);
    println!(
        "head {:.1} ns/sample, tail {:.1} ns/sample",
        head * 1e9 / 64.0,
        tail * 1e9 / 64.0
    );
    assert!(
        tail < head * 1.5,
        "denormal tails are slow: {tail:.3e} vs {head:.3e} s/block"
    );
}

#[test]
#[ignore]
fn tail_cost_by_node() {
    use glicol::Engine;
    let cases = [
        "out: ~g >> trig >> onepole 0.99",
        "out: ~g >> trig >> svf \\lp 1000 0.7",
        "out: ~g >> trig >> lpf 1000 1.0",
        "out: ~g >> trig >> string 220 0.3 0.5",
        "out: ~g >> trig >> modes \\bar 220 0.2",
        "out: ~g >> envx 0.001 0.05 0 0.05",
        "out: ~g >> adsr 0.001 0.05 0 0.05",
        "out: ~g >> trig >> ladder 1000 0.5 1",
        "out: ~g >> trig >> formant 1 1",
        "out: ~g >> trig >> comb 10 0.9 0.3",
        "out: ~g >> trig >> room 0.5 0.3 0.3 1",
        "out: ~g >> trig >> plate 1",
        "out: ~g >> trig >> chorus 1 2 0.5",
        "out: ~g >> trig >> delayms 10",
        "out: ~g >> trig >> svf \\lp 1000 0.7 >> drive 2 \\tube",
        "out: ~g >> trig >> svf \\lp 1000 0.7 >> mul 0.5 >> add 0.0",
    ];
    for c in cases {
        let code = format!("~g: sig 1 >> mul 1\n{c}");
        let mut engine = Engine::<64>::new();
        engine.try_set_sr(16000).unwrap();
        engine.update_with_code(&code).unwrap();
        let blocks = 16000 * 30 / 64;
        let mut first = 0.0;
        let mut last = 0.0;
        for b in 0..blocks {
            let t = Instant::now();
            engine.next_block(vec![]);
            let e = t.elapsed().as_secs_f64();
            if b < 250 {
                first += e;
            }
            if b >= blocks - 250 {
                last += e;
            }
        }
        println!(
            "{c:60} head {:7.1} tail {:7.1} ns/sample",
            first * 1e9 / 16000.0,
            last * 1e9 / 16000.0
        );
    }
}

#[test]
#[ignore]
fn node_overhead() {
    use glicol::Engine;
    let chain = |node: &str, k: usize| {
        let mut s = String::from("out: noise 1");
        for _ in 0..k {
            s.push_str(" >> ");
            s.push_str(node);
        }
        s
    };
    let refs = "~a: noise 2\n~b: noise 3\n";
    let cases: Vec<(String, String)> = vec![
        ("noise".into(), chain("", 0)),
        ("30x mul 0.5".into(), chain("mul 0.5", 30)),
        ("30x add 0.5".into(), chain("add 0.5", 30)),
        ("30x mul ~a".into(), format!("{refs}{}", chain("mul ~a", 30))),
        ("30x trig".into(), chain("trig", 30)),
        ("30x onepole".into(), chain("onepole 0.5", 30)),
        ("30x svf const".into(), chain("svf \\lp 1000 0.7", 30)),
        ("30x envx".into(), chain("envx 0.01 0.1 0.5 0.1", 30)),
        ("30x drive hard".into(), chain("drive 1 \\hard", 30)),
        ("30x math pow (noise)".into(), chain("math \\pow 0.5", 30)),
        ("30x math pow (const)".into(), "~c: sig 220\nout: ~c >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5 >> math \\pow 0.5".into()),
        ("30x additive 9".into(), {
            let mut s = String::new();
            for k in 0..30 { s.push_str(&format!("~s{k}: additive 110 1 0.5 0.3 0.2 0.1 0.1 0.1 0.1 0.1\n")); }
            s.push_str("out: mix");
            for k in 0..30 { s.push_str(&format!(" ~s{k}")); }
            s
        }),
        ("30x dust".into(), {
            let mut s = String::new();
            for k in 0..30 { s.push_str(&format!("~s{k}: dust 100 {k}\n")); }
            s.push_str("out: mix");
            for k in 0..30 { s.push_str(&format!(" ~s{k}")); }
            s
        }),
        ("30x lfnoise".into(), {
            let mut s = String::new();
            for k in 0..30 { s.push_str(&format!("~s{k}: lfnoise 5 {k}\n")); }
            s.push_str("out: mix");
            for k in 0..30 { s.push_str(&format!(" ~s{k}")); }
            s
        }),
        ("30x sin ref".into(), {
            let mut s = String::new();
            for k in 0..30 { s.push_str(&format!("~s{k}: sin 220\n")); }
            s.push_str("out: mix");
            for k in 0..30 { s.push_str(&format!(" ~s{k}")); }
            s
        }),
        ("30 refs mix".into(), {
            let mut s = String::new();
            for k in 0..30 { s.push_str(&format!("~s{k}: sig {k}\n")); }
            s.push_str("out: mix");
            for k in 0..30 { s.push_str(&format!(" ~s{k}")); }
            s
        }),
        ("15x mix 2".into(), {
            let mut s = String::from("~x0: noise 1\n");
            for k in 0..15 { s.push_str(&format!("~x{}: mix ~x{k} ~x{k}\n", k + 1)); }
            s.push_str("out: ~x15");
            s
        }),
    ];
    for checked in [false, true] {
        println!("checked = {checked}");
        let mut base = 0.0;
        for (name, code) in &cases {
            let mut engine = Engine::<64>::new();
            engine.try_set_sr(16000).unwrap();
            engine.update_with_code(code).unwrap();
            let blocks = 16000 * 10 / 64;
            let t = Instant::now();
            for _ in 0..blocks {
                if checked {
                    engine.try_next_block(vec![]).unwrap();
                } else {
                    engine.next_block(vec![]);
                }
            }
            let ns = t.elapsed().as_secs_f64() * 1e9 / (blocks * 64) as f64;
            if name == "noise" {
                base = ns;
            }
            println!(
                "  {name:20} {ns:7.1} ns/sample  per node {:5.1}",
                (ns - base) / 30.0
            );
        }
    }
}

/// Writes raw renders of the reference patches to `$GLICOL_DUMP_DIR` (for A/B comparisons).
#[test]
#[ignore]
fn dump_renders() {
    let Ok(dir) = std::env::var("GLICOL_DUMP_DIR") else {
        return;
    };
    for (name, patch) in PATCHES {
        let r = OfflineRenderer::<64>::new(16000).unwrap();
        let out = r
            .render_notes(patch, &notes(6, 0.6), 16000 * 4, 1.5)
            .unwrap();
        let bytes: Vec<u8> = out.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::write(format!("{dir}/{name}.f32"), bytes).unwrap();
    }
}
