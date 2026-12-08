# Synthesis work in this fork

This fork adds synthesis building blocks and a checked offline host for paired
patch/performance/audio generation. It is an extension of Glicol, not a complete
Serum implementation. The existing music-decompiler renderer is a separate
integration and has not been migrated by these changes.

## Patch language

```text
~width: sin 0.3 >> mul 0.2 >> add 0.5
out: pulse 110 ~width >> mul 0.2
```

`pulse frequency width` uses PolyBLEP corrections and accepts numeric values or
signal references for both controls. Frequency is Hz and width is a fraction of
a cycle. Controls run per sample. Width is constrained by the phase step to
keep the two discontinuities separated. The existing `saw` and `squ` nodes now
also use PolyBLEP, retaining their syntax and legacy zero-input sample-and-hold
frequency behavior. Use `pulse` or `wavetable` when zero frequency must freeze
phase exactly. Phase increments are bounded below Nyquist; negative frequencies
wrap correctly. Triangle remains the original waveform.

```text
~morph: sin 0.2 >> mul 0.4 >> add 0.5
out: wavetable \basic 220 ~morph >> mul 0.2
```

`wavetable bank frequency position` is a periodic oscillator, not a sample player.
`\basic` contains sine, saw and square frames; position 0..1 interpolates between
frames. Frequency and position accept signals and run per sample. Immutable
banks contain harmonic-limited mip levels, selected and crossfaded according to
frequency, with linear interpolation within each waveform. Bank construction
runs before rendering; oscillator processing does not allocate tables.

Register custom banks through Rust before loading a patch:

```rust
use std::sync::Arc;
use glicol::Engine;
use glicol_synth::oscillator::WavetableBank;

fn main() -> Result<(), Box<dyn std::error::Error>> {
let bank = Arc::new(WavetableBank::from_harmonics(
    &[vec![1.0], vec![1.0, 0.4, 0.2]], 256,
)?);
let mut engine = Engine::<64>::new();
engine.try_set_sr(48000)?;
engine.add_wavetable("custom", bank)?;
engine.update_with_code("out: wavetable \\custom 220 0.5")?;
let block = engine.try_next_block(vec![])?;
Ok(())
}
```

`from_harmonics` uses sine harmonic amplitudes (fundamental first).
`from_frames` accepts arbitrary finite single-cycle samples, including phase
and DC, computes their Fourier coefficients and builds mip levels. The exact
Nyquist component is discarded. Frames must have equal power-of-two lengths
in 32..2048; 1..256 frames are accepted. This direct Fourier preparation is
intended for cached offline construction, not live table rebuilding.

`gate onset duration` produces one non-looping gate, with times in seconds from
node creation, rounded to the nearest sample. `Gate::new(onset, duration)` uses
integer sample counts in Rust. `gate`, `pulse` and `wavetable` are source nodes
and start a chain; route them into effects or modulation references.

## Literal note performances

`OfflineRenderer<N>` accepts independent note events with onset seconds,
duration seconds, MIDI pitch and velocity. Patches reference three reserved
controls and must not define them:

```text
~env: ~gate >> adsr 0.01 0.1 0.6 0.2
out: wavetable \basic ~pitch 0.5 >> mul ~env >> mul ~velocity >> mul 0.2
```

The renderer creates fresh per-note DSP state and mixes at known sample offsets.
Overlapping notes, including repeated pitches, have independent gates and release
tails. `~pitch` is Hz, `~gate` is 0/1, and `~velocity` is 0..1. The patch decides
how velocity changes the sound; it is not automatically applied a second time.
Note duration controls the gate; the caller supplies an explicit release-tail
budget. Results are exactly the requested number of stereo float32 frames,
without sleeping, an audio device or looping arrangement semantics.

Sample rates are 8–192 kHz. Clips and individual note/tail times are bounded to
600 seconds; MIDI pitch is 0..127 (fractional pitches are accepted). Output is
not normalized or limited. Custom banks can also be registered on the offline
renderer. Effects run per voice. Shared track/master effects, real-time voice
allocation, sustain pedal, MPE and performance automation remain host work.

For a runnable polyphonic WAV example:

```sh
cd rs
cargo run --release -p glicol --example synthesis_offline -- /tmp/glicol-demo.wav
```

## Physical models (waveguides)

Five self-oscillating nodes (`rs/synth/src/node/waveguide/`) run their whole
feedback loop per sample inside the node, so they do not depend on graph block
latency. The **chain input is the excitation** (bow velocity, breath or mouth
pressure, nominally 0..1, clamped); the first parameter is frequency in Hz; all
parameters except `bow`'s body scale accept numbers or `~signal` references
evaluated per sample (vibrato, portamento, timbre sweeps). Input 0 lets the
model decay to silence. Output peaks are roughly 0.2..1; a soft limiter above
1.5 bounds pathological settings.

```text
~breath: ~gate >> adsr 0.05 0.1 0.85 0.15
~vib: sin 5.5 >> mul 3 >> add ~pitch
out: ~breath >> reed ~vib 0.5 0.1 >> mul ~velocity
```

| node | syntax | input speaks for | params (validated range, default) |
| --- | --- | --- | --- |
| bowed string | `bow freq force pos [body]` | 0.3..1 bow velocity | force 0..1; pos 0.05..0.5 (fraction of string from bridge); body 0..5 (number only, default 1; 0 = raw bridge signal) |
| clarinet | `reed freq stiff [noise]` | ~0.7..1 breath | stiff 0..1; noise 0..1 (default 0.1) |
| sax/oboe | `sax freq stiff [aperture] [noise]` | ~0.4..1 breath | stiff 0..1; aperture 0.08..0.4 (default 0.12); noise 0..1 (default 0.1) |
| flute | `flute freq jet [noise]` | ~0.7..1 breath | jet 0..1; noise 0..1 (default 0.15) |
| brass | `brass freq lip` | ~0.3..1 mouth pressure | lip 0..1 |

Frequency must be 20 Hz..0.2 x sample rate (3.2 kHz at 16 kHz). Signal
values outside the ranges are clamped, non-finite values are replaced.
Delay lines are allocated for 20 Hz at construction; `process` does not
allocate. Noise is a seeded xorshift (deterministic renders).

Models and what the parameters do:

- **`bow`**: STK-style bowed string (two delay segments split at `pos`, bow
  friction table, one-pole bridge loss at 4 kHz). `force` sets the friction
  table slope, scaled with `pos` along the Schelleng wedge (nearer the bridge
  needs more force). Low force or bowing far from the bridge gives softer,
  flute-like tone; `pos` 0.06..0.1 is brighter (sul ponticello side), 0.3+ is
  darker (sul tasto). `body` is a fixed bank of 7 band-pass body modes (A0
  275 Hz, B1 460/540 Hz, bridge hill 2.5 kHz, ...) divided by the scale:
  1 violin, 1.15 viola, 2.3 cello, 4 contrabass. Use 0 and external filters
  for custom bodies. Envelope: attack 0.05..0.1 s, sustain 0.8..1.
- **`reed`**: STK clarinet (cylindrical bore, reed table). Breath is
  normalised to the reed-closing pressure, so the playable input range does
  not depend on `stiff`; `stiff` moves the reed-table offset (0 = soft/darker,
  1 = harder/more even harmonics and a slightly sharper pitch). Odd harmonics
  dominate (even ones 40..55 dB down). The bell loss is fixed in Hz (2 kHz)
  but bounded to 3..10 harmonics of the note. Below ~0.65 the reed does not
  speak; at 1.0 it is at the closing edge. Envelope: attack 0.03..0.08 s,
  sustain 0.8..0.95; scale velocity into the *output* or into a narrow input
  range (e.g. `~velocity >> mul 0.2 >> add 0.75`), not down to 0.
- **`sax`**: a conical reed bore oscillates in the acoustic analogue of
  Helmholtz motion, so `sax` runs the bowed-string core and outputs the
  bow-point velocity: a rectangular pressure pulse whose duty cycle is
  `aperture` (tip/cone ratio) -- all harmonics, spectral notches at
  multiples of 1/aperture, plus a 5 kHz radiation low-pass. Sax ~0.1..0.15,
  oboe/double-reed-like ~0.08 (nasal), 0.25..0.4 rounder (clarinet-ish when
  near 0.5). `stiff` maps to friction force 0.3..1.
- **`flute`**: jet-drive flute (jet delay, cubic jet table, bore loop with
  end and jet reflections). The bore is open-open (non-inverting) with loss at
  6 harmonics, so tone is nearly sinusoidal (h2 ~ -35 dB) plus breath noise.
  `jet` sets the jet-delay ratio 0.46..0.54 of the period (its pitch pull is
  compensated). Input maps to jet pressure 0..1.35: below ~0.7 it does not
  speak, and with more pressure than that it overblows to higher modes;
  sustain 0.8..0.95 is the safe region. Envelope attack 0.04..0.1 s.
- **`brass`**: lip-reed brass. An outward-striking lip resonator (Q 10) at
  0.72..0.88 x the note (`lip` 0..1) drives a closed-form valve flow into a
  harmonic bore with loss at 8 harmonics. The lip pitch pull is compensated.
  Higher `lip` is a little brighter and less stable. Input = mouth pressure,
  amplitude roughly proportional. Envelope attack 0.02..0.06 s, sustain
  0.6..1. Mutes/bells: external filters.

Suggested settings (MIDI ranges where tuning/onset were checked):

| instrument | patch tail | range |
| --- | --- | --- |
| violin | `bow ~pitch 0.5 0.12` (body 1) | G3..A6 (55..93) |
| viola | `bow ~pitch 0.55 0.12 1.15` | C3..E6 |
| cello | `bow ~pitch 0.6 0.1 2.3` | C2..A4 (36..69) |
| contrabass | `bow ~pitch 0.6 0.1 4` | E1..C3 (28..50) |
| clarinet | `reed ~pitch 0.5 0.1` | D3..F6 (50..89) |
| alto/tenor sax | `sax ~pitch 0.5 0.12 0.1` | 49..85 |
| oboe-ish | `sax ~pitch 0.7 0.08 0.2` | 58..82 |
| flute | `flute ~pitch 0.5 0.15` | C4..C7 (60..96) |
| trumpet/horn/trombone/tuba | `brass ~pitch 0.5` | 24..82 (one model; vary lip 0.3..0.7, envelopes and filters) |

Measured (16 and 48 kHz, default patches, `rs/main/tests/waveguides.rs`):
steady-state tuning error at most 4 c (bow), 2 c (cello), 3 c (reed), 4 c
(sax), 5 c (flute), 1.5 c (brass); onset to half steady level 35..150 ms
(up to 270 ms below 100 Hz for low strings); release tails below 2e-3 of the
steady RMS within 0.4 s. Engine cost at 16 kHz, one voice, 64-sample blocks,
including graph overhead (~10 ns): bow 76 ns/sample (108 with body), reed
54, sax 90, flute 63, brass 78; with a per-sample vibrato reference the
per-sample retuning (atan2/exp/pow) raises this to 175..220 ns/sample.
`--ignored` tests `report`, `param_sweep` and `cost` print the diagnostics.

Known limits:

- Bowing: positions ~0.16..0.25 on notes below ~200 Hz tend to fall into
  multiple-slip (raucous) regimes; `pos` < 0.08 needs high force and fails
  above ~1 kHz; `pos` 0.5 is quiet and up to ~20 c sharp at high notes.
  Bow attacks of low cello/bass notes take 0.2..0.3 s to settle.
- Flute pitch rises a few cents with pressure (real flutes do too);
  excessive pressure or extreme `jet` can jump to an upper mode. Reed
  pitch is ~1..3 c sharp and rises slightly with `stiff`.
- `sax` aperture 0.08 at the top of the range (> ~1 kHz) may not speak;
  lowest stiffness falls into octave regimes (hence the 0.3 force floor).
- Models are scale-invariant or Hz-specified by design, so 16 kHz and 48 kHz
  renders match closely, but the nonlinearities alias at 16 kHz like any
  nonlinear oscillator. No tone holes, register keys, pitch bends of the
  lip/embouchure kind, or hysteretic friction are modelled; overblowing is
  done by changing the frequency parameter.

## Correctness and error handling

- `Points` handles the first/last sample, holds a non-looping endpoint, interpolates
  the wrap segment for looping curves, and resolves coincident sample times with
  the last value. Empty/invalid language curves are rejected. The default bar
  span is one. Rebuild automation after changing BPM; stored point positions are
  computed at construction.
- ADSR retriggering starts from the current output level. Zero-length stages have
  defined behavior. Per-voice independent gates avoid shared-envelope note-offs.
- The current-input fix also addresses upstream [PR #196](https://github.com/chaosprint/glicol/pull/196)
  and issue #195. Dedicated raw-node regressions cover DC rejection, a 65 Hz saw
  through a 90 Hz high-pass, unity low-pass DC gain, and the first impulse sample
  with both fixed and signal-driven cutoff.
- LP/HP cutoff references update coefficients per sample. Filters use the current
  input sample, fixing a stale state variable. Q remains numeric, bounded to
  0.01..100; dynamic cutoff is clamped to 0..0.499 times sample rate. These remain
  two-pole filters, not a new ladder/SVF family.
- Compound drum/synth constructors and plate reverb receive the requested sample
  rate. Plate sample-count taps scale from their 44.1 kHz tuning and damping
  coefficients are adjusted. Millisecond/all-pass fractional delay reads use
  bounded, correctly weighted circular interpolation. Static zero delay bypasses.
- Set sample rate before loading a patch. Reset before changing it; existing
  graphs are not silently left at a mixture of old and new rates. Registered
  wavetable banks survive reset; loaded samples follow upstream reset behavior.
- `eval` preserves the full expression, compiles fallibly and reports evaluation
  failures/nonfinite values. Rhai `meta` reports compile/runtime/output errors,
  requires exactly N finite floats per block, and has a 100,000 operation budget
  per block. It cannot silently retain stale output after an error.
- Unsupported `expr`/`reverb` constructs return `UnsupportedNode`. Supported
  plate reverb remains `plate`. Malformed message targets/indices and malformed
  `MsgSynth` timestamps report errors. `MsgSynth`'s reversed envelope branches
  are corrected, but it remains a fixed legacy one-shot saw instrument.
- Missing references are validated before mutating the graph. Invalid source/effect
  ordering is rejected. Existing valid patch syntax is retained; incorrect
  programs previously accepted as silence may now be rejected.

Use `update_with_code`, `try_send_msg` and **`try_next_block`** for checked hosts.
A failed patch update, failed legacy message, script error or nonfinite block
prevents checked rendering until reset or a successful patch update. Check
returned errors; do not keep the previous recording as a training item.
`next_block` remains the compatibility API and does not provide those checks.
This is not a sandbox for arbitrary custom Rust nodes: their panics and resource
usage are the implementer's responsibility. Not every legacy pattern-node
parameter has been comprehensively validated.

## Validation and remaining DSP work

See [VALIDATION_SYNTHESIS.md](VALIDATION_SYNTHESIS.md) for the executed checks,
results and their limits.

Run native checks from the repository root:

```sh
cargo test --manifest-path rs/Cargo.toml -p glicol -p glicol_parser -p glicol_synth \
  --lib --tests --features glicol/use-meta,glicol/use-samples
cargo test --release --manifest-path rs/Cargo.toml -p glicol \
  --test dsp_regressions --features use-meta,use-samples
```

The regression suite checks sample timing, same-pitch overlaps, velocity, releases,
ADSR retriggering, curve edges, rate-correct drums, fractional/stereo delay,
block-invariant filter/PWM/wavetable modulation, custom-bank morph/phase/DC,
explicit script errors, and reduced folded-harmonic energy for a high saw note.
It also renders representative patches and plate at 16 and 48 kHz. These are
bounded numerical tests; they do not establish subjective quality or throughput.

PolyBLEP and table mipmaps reduce aliasing; fast FM/PWM/morphing and nonlinear
effects can still create aliases. Oversampling and high-quality downsampling
remain separate work before a broad 16 kHz training distribution is adopted.
Plate still has graph/block-based feedback: its behavior can depend on block
size. It is not sample-wise recursive DSP. Implement feedback oscillators,
resonators and physical models inside dedicated stateful nodes, as the
waveguide nodes above do.

Granular/spectral synthesis, convolution, a complete modulation matrix,
compressors/limiters, efficient unison, additional filter families, and polished
preset instruments are still extensions to build. This fork now has useful
foundations and regression coverage, not all of those finished features.
