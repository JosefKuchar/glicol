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

## Instrument primitives

Native, self-contained nodes for parametric drums, percussion, keys, organs,
plucked strings, voice and synth patches. All recursion (resonators, waveguides,
combs, reverb) lives inside a node, so feedback is sample-accurate and output does
not depend on the block size. Every numeric parameter accepts a constant or a
`~signal` reference read per sample, unless noted. Constants are range-checked
when the patch loads (out-of-range values, unknown symbols, an effect at the start
of a chain or a source after `>>` are errors); signal values are clamped to the
same ranges at run time and non-finite values fall back to safe defaults.
Frequencies are clamped below Nyquist and coefficients derive from the sample
rate (8–192 kHz). Nodes are mono and deterministic, and they allocate only at
construction.

Effects and resonators process the preceding signal:

| Syntax | Parameters |
|---|---|
| `trig [\rise\|\fall]` | Edge detector. `\rise` (default): one sample equal to the input when it moves from ≤0 to >0, otherwise 0. Use `~gate >> trig` for one impulse per note (`envperc` retriggers on every positive sample). `\fall`: one sample equal to the previous (positive) input when it drops to ≤0, i.e. `~gate >> trig \fall` is a note-off impulse (release thumps, damper noise). |
| `math \op [a] [b]` | Per-sample function of the input. Ops: `\pow a` (sign(x)·\|x\|^a, a −16..16), `\exp2`, `\exp`, `\log2`, `\ln` (x floored at 1e-30), `\recip` (\|x\| floored at 1e-9), `\abs`, `\sqrt` (of max(x,0)), `\clip lo hi`, `\min c`, `\max c`, `\mtof` (MIDI→Hz), `\ftom`, `\db` (dB→gain), `\todb`, `\tanh`. Arguments may be signals. Output is clamped to ±1e9, NaN→0. When the input and arguments are constant over a block (per-note `~pitch`/`~velocity` chains) the value is computed once per block (≈1 ns/sample). Example: `~t60: ~pitch >> math \pow -0.6 >> mul 40`. |
| `partials freq t60 r1 a1 d1 [r2 a2 d2 ...]` | `modes` with an inline table: 1..16 triples (numbers) of ratio (0.01..64), amplitude (−10..10) and T60 multiplier (0.001..100); mode k rings at freq·r_k with amplitude a_k and T60 t60·d_k. freq/t60 may be signals. Fits measured partials with one node. |
| `envx attack decay sustain release` | Gate-driven ADSR, output 0..1. attack s (0..600): RC charge toward 1.5 that reaches 1 at `attack`. decay s: T60 of the distance to sustain. sustain 0..1. release s: T60 after the gate falls. A new rising edge restarts the attack from the current level. `sustain 0` gives a pure exponential decay, which also serves as a pitch envelope. |
| `svf \lp\|\bp\|\hp\|\notch cutoff q` | TPT/ZDF state-variable filter (Zavalishin/Simper). cutoff Hz (1..0.49·sr), q 0.05..100. `\bp` has unity peak gain, and `\lp` has gain q at the cutoff. |
| `ladder cutoff res drive` | 4-pole ZDF Moog-style ladder. The input of the feedback solve is saturated by tanh, so output stays bounded. cutoff Hz (5..0.45·sr). res 0..1.5 sets feedback k = 4·res and self-oscillates just above 1. drive 0..100 is linear input gain (small-signal passband gain 1 at res 0; no resonance gain compensation). |
| `modes \table freq t60 [damp] [bright] [detune]` | Modal bank of up to 32 decaying sinusoids (complex one-pole per mode). An input impulse of height h gives mode k the amplitude h·a_k. freq Hz (mode ratio 1). t60 s (0.001..60) for a ratio-1 mode. damp −1..4, default 1: t60_k = t60·ratio_k^−damp. bright −4..4, default 0: a_k ·= ratio_k^bright. detune −0.5..0.5, default 0: fixed-seeded relative jitter of modes 2+ (negative mirrors the pattern). Modes at or above 0.45·sr are muted. Output passes a 3 Hz DC blocker. Coefficients follow signal controls every 4 samples. |
| `string freq t60 bright [pos] [stiff]` | Extended Karplus–Strong single-delay-loop string. The input is the excitation (impulse, noise burst, filtered click). freq Hz (20..min(0.45, 1/3)·sr). t60 s (0.005..60): decay of the fundamental. bright 0..1: T60 at the 6th harmonic is t60·10^(−2(1−bright)), i.e. 1× at 1 and 0.01× at 0. pos 0..0.5, default 0 (off): pluck-position comb on the excitation; 0.5 removes even harmonics. stiff 0..1, default 0: inharmonicity B = 0.02·stiff², f_n ≈ n·f0·√(1+B·n²), fitted at partial min(8, 0.3·sr/f0) with six first-order allpasses. The loop phase delay at f0 (Thiran allpass + loss + dispersion) is solved exactly, so the fundamental is in tune for every setting. The output is DC-blocked. Coefficients follow signal controls every 4 samples. |
| `formant vowel size [bw]` | Cascade of 5 Klatt resonators, normalised to unity gain at F1. vowel 0..4 morphs a→e→i→o→u (geometric interpolation; F1–F3 from Peterson & Barney 1952 male averages, F4/F5 and bandwidths from Klatt 1980). size 0.5..2 scales formant frequencies (≈1.15 female, ≈1.3 child). bw 0.1..10, default 1, scales bandwidths. Formants above 0.45·sr are bypassed. 4-sample control rate. |
| `drive gain [\tanh\|\hard\|\fold\|\tube]` | Waveshaper f(gain·x) with first-order antiderivative anti-aliasing (adds half a sample of latency). gain 0..1000 (linear). `\fold` is sin(π/2·u). `\tube` is the asymmetric tanh(u+0.3)−tanh(0.3) followed by a 10 Hz DC blocker. Default `\tanh`. |
| `crush bits rate` | Quantise to `bits` (1..24, fractional allowed) after sample-and-hold at `rate` Hz (1..sr; sr disables it). |
| `chorus rate depth mix` | Three modulated taps (7, 10.5 and 14 ms, LFOs 120° apart, linear interpolation). rate Hz 0..20, depth ms peak-to-peak 0..10, mix 0..1. |
| `comb ms fb damp [maxms]` | Feedback comb / echo y = x + fb·LP(y[n−d]). d in ms (0..2000, at least one sample, linearly interpolated, signal-capable). fb −0.99..0.99. damp 0..0.99 is a one-pole low-pass in the loop. The line is allocated at construction for the constant `ms`, or for `maxms` (number, 0..2000) when `ms` is a signal; a signal without `maxms` keeps the old 100 ms capacity and is clamped to it. |
| `rotary speed mix` | Leslie-style rotary speaker. speed 0..1 morphs chorale (horn 0.8 Hz, drum 0.67 Hz) to tremolo (horn 6.7 Hz, drum 5.7 Hz). Rotors ramp with inertia (time constants 0.7 s horn, 2.5 s drum) and start at the requested speed. An 800 Hz crossover feeds each rotor's AM plus Doppler delay. mix 0..1. |
| `room size decay damp mix` | 8-line Hadamard FDN with three input allpass diffusers. size 0..1 must be a number (it sets the delay lengths, 9–71 ms). decay is broadband T60 s (0.05..30). damp 0..0.95 is a per-line one-pole low-pass. mix 0..1. About 5× cheaper than `plate`, which still has block-latency feedback. |

Sources start a chain:

| Syntax | Parameters |
|---|---|
| `unison freq voices detune [\saw\|\squ]` | PolyBLEP saw (default) or square bank. voices 1..16 (rounded). detune cents 0..1200: outer voices at ±detune, linear spread. Fixed-seeded random start phases, level ·1/√voices. |
| `glottal freq oq [shape]` | Rosenberg-style glottal flow derivative. oq is the open quotient (0.1..0.95). shape 0.3..0.9, default 0.6, is the fraction of the open phase spent opening. The closure step is PolyBLEP-corrected, normalised to a −1 peak, zero mean. |
| `metal freq` | TR-808 metal bank: six PolyBLEP squares at freq × (1, 1.4827, 1.8003, 2.546, 2.6303, 3.8967); `metal 205.3` gives 205.3/304.4/369.6/522.7/540/800 Hz. Use it for hats, cymbals and cowbell (with `svf`). |
| `pm freq ratio index [fb]` | Two-operator phase modulation (DX style). index is in radians (−64..64), ratio 0..64, fb 0..2 is modulator self-feedback (averaged over two samples). |
| `additive freq a1 [a2 ... a16]` | Sustained harmonic sine bank: Σ a_k·sin(2π·k·freq·t), sine phase from 0. Amplitudes −10..10 (signals allowed). Harmonics fade out between 0.4 and 0.45·sr. With constant freq/amplitudes over a block it runs 16 independent complex rotators, re-seeded from an exact phase accumulator every block (no drift): ≈19 ns/sample, versus ≈13 ns per `sin` node. One node replaces an organ's per-drawbar `sin` + `mul` chains. |
| `dust density [seed]` | Poisson impulses: one-sample spikes of uniform random height (0..1] at `density` per second on average (0..sr/2, signal allowed). Shakers, crackle, collisions (`dust 300 >> svf \bp 5000 2`). |
| `lfnoise rate [seed]` | Smooth random LFO in [−1, 1]: random points at `rate` per second (0..sr/4, signal allowed), joined by a uniform cubic B-spline (C2-continuous, never exceeds ±1; RMS ≈0.3). Drift, vibrato wander, jitter. |

`dust`/`lfnoise` are deterministic. `seed` is a number (0..1e9). Without it the seed
is derived from the first argument (its value, or the reference name), so two
otherwise identical instances need distinct explicit seeds to differ.

`modes` tables. Sources are Fletcher & Rossing, *The Physics of Musical
Instruments*, beam/membrane theory, and research files 01, 03 and 04 in
music-decompiler. Amplitudes are generic starting points:

| Table | Ratios / notes |
|---|---|
| `\bar` | free-free uniform bar 1, 2.756, 5.404, 8.933, 13.34, 18.64, 24.81, 31.87 |
| `\marimba`, `\xylo`, `\vibe` | tuned bars 1:4:9.9(:17.2), 1:3:6.1(:9.8), 1:4:10 (+9.2) |
| `\glock` | 1, 2.71, 5.15, 8.43, 12.5 |
| `\tube` | tubular bell: (2n+1)²/40.5, so freq is the strike tone (mode 4 = 2·freq) |
| `\bell` | church bell: hum 0.5, prime 1, tierce 1.2, quint 1.5, nominal 2, 2.5, 2.67, 3, 4, 5.33 |
| `\membrane` | ideal membrane Bessel zeros j_mn/j_01 (16 modes: 1, 1.594, 2.136, 2.296, ...) |
| `\tom` = `\drum` | air-loaded (timpani-like) membrane 1, 1.5, 1.98, 2.44, 2.94, 3.43 + 1.65, 2.28 |
| `\plate` | simply supported plate, aspect 1.37, 32 lowest modes |
| `\tine` | Rhodes-like clamped-free beam 1, 6.267, 17.55, 34.39 + tone-bar mode at 1.0035 |
| `\wood` | 1, 2.57, 4.02, 6.1 (wood block/claves; use a short t60) |
| `\string` | harmonics 1..16, amplitude 1/k |
| `\pan` | steel pan/handpan 1:2:3 with beating pairs (+0.3 %, +0.3 %, +0.33 %) |
| `\cymbal`, `\gong` | 32 fixed-seeded, log-spaced inharmonic modes over 1..24 and 1..7 |

Example voices (`rs/main/examples/instrument_primitives.rs` renders 12):

```text
// marimba: one impulse per note into tuned-bar modes
~hit: ~gate >> trig >> mul ~velocity
out: ~hit >> svf \lp 3000 0.5 >> mul 8 >> modes \marimba ~pitch 1.2 1.5 0.3 >> mul 0.4

// plucked string: short noise burst exciter
~burst: ~gate >> envx 0 0.008 0 0.004 >> mul ~velocity
out: noise 7 >> mul ~burst >> string ~pitch 3 0.55 0.18 0.03

// tom with an exponential pitch drop
~drop: ~gate >> envx 0 0.25 0 0.05 >> mul 0.3 >> add 1
~f: ~drop >> mul ~pitch
out: ~gate >> trig >> modes \tom ~f 0.5 1.5 -0.5 0.03

// acid bass
~env: ~gate >> envx 0.002 0.3 0 0.05
~c: ~env >> mul 2500 >> add 250
out: unison ~pitch 1 0 >> ladder ~c 1.05 2 >> mul ~env >> drive 1.5
```

Cost on one core (release build, 16 kHz, 64-sample blocks; `cargo test --release
-p glicol --test instrument_primitives -- --ignored --nocapture bench`). Figures
are per-sample cost minus a `noise` source chain (≈13 ns including graph overhead):
trig 0.4, envx 17, svf 8 (31 modulated), ladder 33 (48 modulated), modes 7
(8 modes) / 24 (32 modes) / 126 (32 modes, frequency-modulated), string 20 (28
stiff, 91 frequency-modulated), formant 24 (66 vowel-modulated), drive 23 tanh /
6 hard, crush 9, chorus 61, comb 8, rotary 48, room 41 (stock `plate` 227). The
source totals, including graph overhead, are unison 45 (7 saws) / 116 (16
squares), glottal 26, metal 50 and pm 54. Shared-machine timings vary by roughly
±30 %; the engine figures below are from a quiet machine.

### Engine performance

Whole-voice throughput (`cargo test --release -p glicol --test engine_perf --
--ignored --nocapture patch_throughput`): five default templates of the
music-decompiler instrument bank (40–70 nodes each), 24 notes of 1 s + 2 s
tail at 16 kHz through `OfflineRenderer`, per-voice real-time factor:

| patch | before | after |
|---|---|---|
| piano (2 strings, 7 svf, room) | 140× (446 ns/sample) | 234× (268) |
| guitar (2 strings, 5 svf) | 258× | 378× |
| vibes (3 modes, envx) | 222× | 388× |
| snare (modes, svf, room) | 168× | 256× |
| organ (6 sin, chorus, rotary) | 132× | 169× |

What changed (all bit-identical except where noted):
- **Denormals.** `Engine::next_block` runs inside `glicol_synth::DenormalGuard`
  (x86_64 MXCSR FTZ+DAZ, aarch64 FPCR.FZ; restored on drop, so the host
  thread's mode is unchanged afterwards). Results below 1.2e-38 (f32) /
  2.2e-308 (f64) become 0 — an output change at the −700 dB level. Before, a
  held `envx … 0 …` (sustain 0) cost 15 → 57 ns/sample once its level went
  subnormal, legacy `plate` 286 → 438. `envx` now also snaps onto its sustain
  level when within 1e-10 (−200 dB) and `svf`/`ladder`/`formant` flush their
  states once per block instead of per sample (bounded difference < 1e-20).
  `decaying_tails_stay_fast` guards this.
- **Checked rendering.** `try_next_block`'s non-finite scan is branch-free and
  vectorises (it cost about as much as a `mul` node per node).
- **`mul`/`add`** compute each output channel with one vectorisable loop and
  copy the left channel for mono inputs (~0.9 → 0.3 ns/sample of work).
- **`mix`** sums in connection order (`OrderedSum2`) and computes one channel
  for mono inputs. The old `Sum2` iterated a `HashMap` whose hasher is seeded
  per process, so 3+ input mixes differed in the last bits between runs;
  renders now differ from the old ones by ≤1.2e-7 and are reproducible.
- **Constant controls.** Instrument nodes detect controls that are constant
  over a block (numbers, or signals such as `~pitch` chains holding one value)
  and compute coefficients once per block: `envx` 12 → 5–6 ns, `svf` 11 → 7.
  `modes`/`string`/`formant` already cached coefficients on change (4-sample
  control rate), so their constant-control cost was not the problem.
- **`drive`** caches f(u) for a constant input: `~pitch >> mul k >> drive 1`
  (keyscaling) went from ≈50 to ≈5 ns/sample.

Remaining per-node cost: graph traversal plus the `HashMap` input map is
≈0.5 ns/sample per node at 64-sample blocks; stock `sin` ≈13 (use `additive`),
`chorus` ≈60–70, `rotary` ≈55, `room` ≈50. `engine_perf` also has
`node_overhead` (30-node chains per node type) and `tail_cost_by_node`.

Caveats:
- `string` and `modes` with modulated frequency recompute coefficients every 4
  samples. Fitting a new `stiff` value (or a >2 % frequency change with stiff > 0)
  runs a 48-point search, a few µs per refit. Fast vibrato on a stiff string is
  therefore the most expensive combination.
- `string`: a long t60 combined with low brightness on high notes cannot be met
  by the one-pole loss filter without DC loop gain ≥ 1. Brightness is then raised
  automatically (DC loop gain is capped at 0.9995). `pos` comb gain ranges 0..2, and
  exciter spectra (e.g. a low-passed click) shape the harmonic roll-off.
- `stiff` follows the stiff-string law within ≈15 % up to the fitted partial; it is
  not a calibrated piano model.
- `ladder` has no resonance gain compensation (bass thins as res rises, as in the
  hardware). Saturation is a fast rational tanh.
- `drive` is first-order ADAA only. In a 1.46 kHz sine test at 16 kHz with gain 6,
  alias energy was 7–8× lower than naive shaping, not zero. Oversample for heavy
  folding.
- Mode/vowel tables are literature-based starting points with simple amplitude
  guesses. Sample perturbations per persona rather than treating them as measured
  instruments.
- Construction-time numbers: `room` size, `comb` maxms, `partials` tables and the
  `dust`/`lfnoise` seeds; every other control may be a signal.
- `svf` clamps a cutoff above 0.49·sr to 0.49·sr (constants above Nyquist are
  rejected, signals are clamped silently).

## Literal note performances

`OfflineRenderer<N>` accepts independent note events with onset seconds,
duration seconds, MIDI pitch and velocity. Patches reference four reserved
controls (`glicol::RESERVED_CONTROLS`) and must not define them:

```text
~env: ~gate >> adsr 0.01 0.1 0.6 0.2
out: wavetable \basic ~pitch 0.5 >> mul ~env >> mul ~velocity >> mul 0.2
```

The renderer creates fresh per-note DSP state and mixes at known sample offsets.
Overlapping notes, including repeated pitches, have independent gates and release
tails. `~pitch` is Hz, `~gate` is 0/1, `~velocity` is 0..1, and `~dur` is the
note's hold time in seconds (the sample-quantised gate length, constant through
the note and its tail), so effects can follow the gate without per-note patch
text: e.g. a filter sweep whose T60 spans the held part,
`~sw: ~gate >> envx 0 ~dur 0 0.05 >> mul 3000 >> add 200`, or
`~gate >> trig \fall` for a note-off event. The patch decides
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
parameters accept numbers or `~signal` references evaluated per sample (vibrato, portamento, timbre sweeps). Input 0 lets the
model decay to silence. Output peaks are roughly 0.2..1; a soft limiter above
1.5 bounds pathological settings.

```text
~breath: ~gate >> adsr 0.05 0.1 0.85 0.15
~vib: sin 5.5 >> mul 3 >> add ~pitch
out: ~breath >> reed ~vib 0.5 0.1 >> mul ~velocity
```

| node | syntax | input speaks for | params (validated range, default) |
| --- | --- | --- | --- |
| bowed string | `bow freq force pos [body]` | 0.3..1 bow velocity | force 0..1; pos 0.05..0.5 (fraction of string from bridge); body 0..5 (default 1; 0 = raw bridge signal; a signal retunes the body modes when it changes, ≤0 bypasses) |
| clarinet | `reed freq stiff [noise] [asym]` | ~0.7..1 breath | stiff 0..1; noise 0..1 (default 0.1); asym 0..1 (default 0) |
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
  for custom bodies (or modulate the scale). Envelope: attack 0.05..0.1 s,
  sustain 0.8..1. Regime map of the raw string (`body 0`, 16 kHz; the body
  filters the output only, so every body behaves the same): `pos` 0.20±0.01
  (a 1/5 node) falls into an octave-up multiple-slip regime at every force
  for notes up to about MIDI 55, and at force ≤ 0.1 up to MIDI 67; `pos`
  0.06..0.1 needs force ≥ 0.3 (≥ 0.5 at 0.06) up to MIDI 67; force ≤ 0.1 is
  unreliable at most positions below MIDI 60; around MIDI 79 `pos`
  0.12..0.15 with force ≤ 0.2 jumps up. Safe region: `pos` 0.11..0.18 or
  0.22..0.5 with force ≥ 0.2. `--ignored bow_regime_map` prints the map.
- **`reed`**: STK clarinet (cylindrical bore, reed table). Breath is
  normalised to the reed-closing pressure, so the playable input range does
  not depend on `stiff`; `stiff` moves the reed-table offset (0 = soft/darker,
  1 = harder/more even harmonics and a slightly sharper pitch). Odd harmonics
  dominate (even ones 40..55 dB down). The bell loss is fixed in Hz (2 kHz)
  but bounded to 3..10 harmonics of the note. Below ~0.65 the reed does not
  speak; at 1.0 it is at the closing edge. Envelope: attack 0.03..0.08 s,
  sustain 0.8..0.95; scale velocity into the *output* or into a narrow input
  range (e.g. `~velocity >> mul 0.2 >> add 0.75`), not down to 0.
  `asym` (reed closing against the lay) crossfades the output toward
  `tanh(3 p + 2·asym)` of the normalised bore pressure: the shifted threshold
  moves the zero crossings of the square-like wave off half a period and adds
  even harmonics without changing the oscillation or pitch (clarion register
  h2 ≈ −16 dB at 0.5, ≈ −6 dB at 1; default 0 is the symmetric STK clarinet,
  h2 ≈ −45 dB).
- **`sax`**: a conical reed bore oscillates in the acoustic analogue of
  Helmholtz motion, so `sax` runs the bowed-string core and outputs the
  bow-point velocity: a rectangular pressure pulse whose duty cycle is
  `aperture` (tip/cone ratio) -- all harmonics, spectral notches at
  multiples of 1/aperture, plus a 5 kHz radiation low-pass. Sax ~0.1..0.15,
  oboe/double-reed-like ~0.08 (nasal), 0.25..0.4 rounder (clarinet-ish when
  near 0.5). `stiff` maps to friction force 0.3..1.
- **`flute`**: jet-drive flute (jet delay, cubic jet table, bore loop with
  end and jet reflections). The bore is open-open (non-inverting) with loss at
  6 harmonics. A jet delay of about half a period makes the loop settle into a
  half-wave-symmetric (closed-pipe-like, odd-harmonic) wave, so the output is
  the radiated flow of a jet offset from the labium,
  `tanh(4·deflection + 3)`: locked to the loop but with an off-centre duty
  cycle, giving all harmonics (h2 ≈ −7..−8 dB, h3 ≈ −12 dB, h4 ≈ −14 dB at
  MIDI 60..84) plus breath noise; the fundamental stays strongest.
  `jet` sets the jet-delay ratio 0.46..0.54 of the period (its pitch pull is
  compensated). Input maps to jet pressure 0..1.35: below ~0.7 it does not
  speak, and with more pressure than that it overblows to higher modes;
  sustain 0.8..0.95 is the safe region. Envelope attack 0.04..0.1 s.
- **`brass`**: lip-reed brass. An outward-striking lip resonator (Q 10) at
  0.72..0.88 x the note (`lip` 0..1) drives a closed-form valve flow into a
  harmonic bore with loss at 8 harmonics. The lip pitch pull is compensated.
  Higher `lip` is a little brighter and less stable. Input = mouth pressure,
  amplitude roughly proportional. Envelope attack 0.02..0.06 s, sustain
  0.6..1. Mutes/bells: external filters. Like every waveguide node it ends
  in a 15 Hz DC blocker: the steady-state mean is below 1 % of the RMS for
  all five models (`outputs_have_no_dc`). A DC offset seen downstream comes
  from the patch (e.g. `drive \tube` without its blocker, an asymmetric
  waveshaper or an envelope added rather than multiplied), not the node.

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
compressors/limiters, hard-sync oscillators and polished preset instruments are
still extensions to build (unison, SVF/ladder filters, resonators and waveguide
strings now exist as instrument primitives above). This fork now has useful
foundations and regression coverage, not all of those finished features.
