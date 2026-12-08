//! Construction and validation of the native instrument primitives
//! (instrument-primitives branch). See SYNTHESIS.md for the language reference.
use crate::util::GlicolNodeData;
use crate::EngineError;
use glicol_parser::nodes::{Instrument, InstrumentKind, NumberOrRef};
use glicol_synth::instrument::{
    Additive, Chorus, Comb, Crush, Drive, DriveMode, Dust, Envx, Formant, Glottal, KsString,
    Ladder, LfNoise, Math, MathOp, Metal, ModeTable, Modes, Params, Pm, Room, Rotary, Svf, SvfMode,
    Trig, Unison, UnisonWave, ADDITIVE_PARTIALS, MATH_LIMIT,
};
use glicol_synth::Node;

/// (name, min, max, default). `default` is used when an optional trailing argument is omitted.
type Spec = (&'static str, f32, f32, f32);

fn invalid(msg: String) -> EngineError {
    EngineError::InvalidParameter(msg)
}

/// Validate numeric arguments against `specs` and collect signal references in order.
fn params<const K: usize>(
    inst: &Instrument<'_>,
    specs: [Spec; K],
    refs: &mut Vec<String>,
) -> Result<Params<K>, EngineError> {
    let name = inst.kind.name();
    if inst.params.len() > K {
        return Err(invalid(format!("{name} takes at most {K} parameters")));
    }
    let mut values = [0.0; K];
    let mut slots = [None; K];
    for (k, (pname, min, max, default)) in specs.iter().enumerate() {
        match inst.params.get(k) {
            Some(NumberOrRef::Number(v)) => {
                if !(v.is_finite() && *v >= *min && *v <= *max) {
                    return Err(invalid(format!(
                        "{name} {pname} must be finite and in {min}..={max}, got {v}"
                    )));
                }
                values[k] = *v;
            }
            Some(NumberOrRef::Ref(r)) => {
                slots[k] = Some(refs.len());
                refs.push(r.to_string());
                values[k] = *default;
            }
            None => {
                if default.is_nan() {
                    return Err(invalid(format!("{name} needs a {pname} parameter")));
                }
                values[k] = *default;
            }
        }
    }
    Ok(Params::new(values, slots, !inst.kind.is_source()))
}

fn symbol<'a>(inst: &'a Instrument<'_>) -> Option<&'a str> {
    inst.symbol.map(|s| s.trim_matches(['\\', '\'']))
}

const REQ: f32 = f32::NAN;

pub fn make<const N: usize>(
    inst: &Instrument<'_>,
    sr: usize,
) -> Result<(GlicolNodeData<N>, Vec<String>), EngineError> {
    let mut refs = vec![];
    let nyq = sr as f32 * 0.5;
    let r = &mut refs;
    let data = match inst.kind {
        InstrumentKind::Trig => match symbol(inst) {
            None | Some("rise") => Trig::new().to_boxed_nodedata(1),
            Some("fall") => Trig::falling().to_boxed_nodedata(1),
            Some(other) => {
                return Err(invalid(format!(
                    "trig mode must be \\rise or \\fall, got {other}"
                )))
            }
        },
        InstrumentKind::Envx => {
            let t = 600.0;
            let p = params(
                inst,
                [
                    ("attack", 0.0, t, REQ),
                    ("decay", 0.0, t, REQ),
                    ("sustain", 0.0, 1.0, REQ),
                    ("release", 0.0, t, REQ),
                ],
                r,
            )?;
            Envx::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Svf => {
            let name = symbol(inst).unwrap_or("");
            let mode = SvfMode::from_name(name).ok_or_else(|| {
                invalid(format!(
                    "svf mode must be \\lp \\bp \\hp or \\notch, got {name}"
                ))
            })?;
            let p = params(
                inst,
                [("cutoff", 1.0, nyq, 1000.0), ("q", 0.05, 100.0, 0.707)],
                r,
            )?;
            Svf::new(mode, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Ladder => {
            let p = params(
                inst,
                [
                    ("cutoff", 5.0, nyq, 1000.0),
                    ("res", 0.0, 1.5, 0.0),
                    ("drive", 0.0, 100.0, 1.0),
                ],
                r,
            )?;
            Ladder::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Modes => {
            let name = symbol(inst).unwrap_or("");
            let table = ModeTable::builtin(name)
                .ok_or_else(|| invalid(format!("unknown modes table {name}")))?;
            let p = params(
                inst,
                [
                    ("freq", 0.0, nyq, REQ),
                    ("t60", 0.001, 60.0, REQ),
                    ("damp", -1.0, 4.0, 1.0),
                    ("bright", -4.0, 4.0, 0.0),
                    ("detune", -0.5, 0.5, 0.0),
                ],
                r,
            )?;
            Modes::new(&table, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::String => {
            let fmax = (sr as f32 * 0.45).min(sr as f32 / 3.0);
            let p = params(
                inst,
                [
                    ("freq", 20.0, fmax, REQ),
                    ("t60", 0.005, 60.0, REQ),
                    ("bright", 0.0, 1.0, REQ),
                    ("pos", 0.0, 0.5, 0.0),
                    ("stiff", 0.0, 1.0, 0.0),
                ],
                r,
            )?;
            KsString::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Unison => {
            let wave = match symbol(inst) {
                None | Some("saw") => UnisonWave::Saw,
                Some("squ") | Some("square") => UnisonWave::Square,
                Some(other) => {
                    return Err(invalid(format!(
                        "unison wave must be \\saw or \\squ, got {other}"
                    )))
                }
            };
            let p = params(
                inst,
                [
                    ("freq", -nyq, nyq, REQ),
                    ("voices", 1.0, 16.0, REQ),
                    ("detune", 0.0, 1200.0, REQ),
                ],
                r,
            )?;
            Unison::new(wave, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Glottal => {
            let p = params(
                inst,
                [
                    ("freq", 0.0, nyq, REQ),
                    ("oq", 0.1, 0.95, REQ),
                    ("shape", 0.3, 0.9, 0.6),
                ],
                r,
            )?;
            Glottal::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Formant => {
            let p = params(
                inst,
                [
                    ("vowel", 0.0, 4.0, REQ),
                    ("size", 0.5, 2.0, REQ),
                    ("bw", 0.1, 10.0, 1.0),
                ],
                r,
            )?;
            Formant::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Drive => {
            let mode = match symbol(inst) {
                None => DriveMode::Tanh,
                Some(name) => DriveMode::from_name(name).ok_or_else(|| {
                    invalid(format!(
                        "drive mode must be \\tanh \\hard \\fold or \\tube, got {name}"
                    ))
                })?,
            };
            let p = params(inst, [("gain", 0.0, 1000.0, REQ)], r)?;
            Drive::new(mode, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Crush => {
            let p = params(
                inst,
                [("bits", 1.0, 24.0, REQ), ("rate", 1.0, sr as f32, REQ)],
                r,
            )?;
            Crush::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Chorus => {
            let p = params(
                inst,
                [
                    ("rate", 0.0, 20.0, REQ),
                    ("depth", 0.0, 10.0, REQ),
                    ("mix", 0.0, 1.0, REQ),
                ],
                r,
            )?;
            Chorus::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Comb => {
            if let Some(NumberOrRef::Ref(_)) = inst.params.get(3) {
                return Err(invalid("comb maxms must be a number".into()));
            }
            let p = params(
                inst,
                [
                    ("ms", 0.0, 2000.0, REQ),
                    ("fb", -0.99, 0.99, REQ),
                    ("damp", 0.0, 0.99, REQ),
                    ("maxms", 0.0, 2000.0, 0.0),
                ],
                r,
            )?;
            Comb::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Rotary => {
            let p = params(inst, [("speed", 0.0, 1.0, REQ), ("mix", 0.0, 1.0, REQ)], r)?;
            Rotary::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Room => {
            if !matches!(inst.params.first(), Some(NumberOrRef::Number(_))) {
                return Err(invalid(
                    "room size must be a number (it sets delay lengths)".into(),
                ));
            }
            let p = params(
                inst,
                [
                    ("size", 0.0, 1.0, REQ),
                    ("decay", 0.05, 30.0, REQ),
                    ("damp", 0.0, 0.95, REQ),
                    ("mix", 0.0, 1.0, REQ),
                ],
                r,
            )?;
            Room::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Metal => {
            let p = params(inst, [("freq", 0.0, nyq / 3.9, REQ)], r)?;
            Metal::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Pm => {
            let p = params(
                inst,
                [
                    ("freq", -nyq, nyq, REQ),
                    ("ratio", 0.0, 64.0, REQ),
                    ("index", -64.0, 64.0, REQ),
                    ("fb", 0.0, 2.0, 0.0),
                ],
                r,
            )?;
            Pm::new(p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Math => {
            let name = symbol(inst).unwrap_or("");
            let op = MathOp::from_name(name).ok_or_else(|| {
                invalid(format!(
                    "unknown math op {name} (pow exp2 exp log2 ln recip abs sqrt clip min max \
                     mtof ftom db todb tanh)"
                ))
            })?;
            if inst.params.len() != op.arity() {
                return Err(invalid(format!(
                    "math \\{name} takes {} parameter(s)",
                    op.arity()
                )));
            }
            let (lo, hi) = if op == MathOp::Pow {
                (-16.0, 16.0)
            } else {
                (-MATH_LIMIT, MATH_LIMIT)
            };
            let p = params(inst, [("a", lo, hi, 0.0), ("b", lo, hi, 0.0)], r)?;
            Math::new(op, p).to_boxed_nodedata(1)
        }
        InstrumentKind::Partials => {
            let rest = &inst.params[2.min(inst.params.len())..];
            if rest.is_empty() || rest.len() % 3 != 0 || rest.len() > 48 {
                return Err(invalid(
                    "partials takes freq t60 and 1..16 (ratio amp decay) triples".into(),
                ));
            }
            let mut table = ModeTable {
                ratios: vec![],
                amps: vec![],
                decays: vec![],
            };
            for (k, v) in rest.iter().enumerate() {
                let NumberOrRef::Number(v) = v else {
                    return Err(invalid(
                        "partials ratios/amps/decays must be numbers".into(),
                    ));
                };
                let (name, lo, hi) = match k % 3 {
                    0 => ("ratio", 0.01, 64.0),
                    1 => ("amp", -10.0, 10.0),
                    _ => ("decay", 0.001, 100.0),
                };
                if !(v.is_finite() && *v >= lo && *v <= hi) {
                    return Err(invalid(format!(
                        "partials {name} {} must be in {lo}..={hi}, got {v}",
                        k / 3 + 1
                    )));
                }
                [&mut table.ratios, &mut table.amps, &mut table.decays][k % 3].push(*v);
            }
            let head = Instrument {
                kind: inst.kind,
                symbol: None,
                params: inst.params[..2].to_vec(),
            };
            let p2 = params(
                &head,
                [("freq", 0.0, nyq, REQ), ("t60", 0.001, 60.0, REQ)],
                r,
            )?;
            let p = Params::new(
                [p2.value(0), p2.value(1), 0.0, 0.0, 0.0],
                [p2.slot(0), p2.slot(1), None, None, None],
                true,
            );
            Modes::new(&table, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Additive => {
            let n = inst.params.len().saturating_sub(1);
            if !(1..=ADDITIVE_PARTIALS).contains(&n) {
                return Err(invalid("additive takes freq and 1..16 amplitudes".into()));
            }
            let mut specs = [("amp", -10.0, 10.0, 0.0); 17];
            specs[0] = ("freq", -nyq, nyq, REQ);
            let p = params(inst, specs, r)?;
            Additive::new(n, p, sr).to_boxed_nodedata(1)
        }
        InstrumentKind::Dust | InstrumentKind::LfNoise => {
            let dust = inst.kind == InstrumentKind::Dust;
            if let Some(NumberOrRef::Ref(_)) = inst.params.get(1) {
                return Err(invalid(format!(
                    "{} seed must be a number",
                    inst.kind.name()
                )));
            }
            let top = if dust { nyq } else { sr as f32 * 0.25 };
            let p = params(
                inst,
                [
                    (if dust { "density" } else { "rate" }, 0.0, top, REQ),
                    ("seed", 0.0, 1e9, f32::MIN),
                ],
                r,
            )?;
            // default seed: derived from the first argument so differently-set
            // instances differ; give identical instances distinct explicit seeds
            let seed = if p.value(1) == f32::MIN {
                match &inst.params[0] {
                    NumberOrRef::Number(v) => v.to_bits() as u64,
                    NumberOrRef::Ref(name) => {
                        name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
                        })
                    }
                }
            } else {
                p.value(1) as u64 ^ 0x5EED_0000_0000
            };
            if dust {
                Dust::new(seed, p, sr).to_boxed_nodedata(1)
            } else {
                LfNoise::new(seed, p, sr).to_boxed_nodedata(1)
            }
        }
    };
    Ok((data, refs))
}
