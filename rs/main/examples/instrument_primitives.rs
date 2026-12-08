//! Render example instrument-primitive patches to 16-bit WAV files.
//! cargo run --release -p glicol --example instrument_primitives -- /tmp/glicol-prims 16000
use glicol::{NoteEvent, OfflineRenderer};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

const PATCHES: [(&str, &str); 12] = [
    (
        "marimba",
        "~hit: ~gate >> trig >> mul ~velocity\n\
         ~mallet: ~hit >> svf \\lp 3000 0.5 >> mul 8\n\
         out: ~mallet >> modes \\marimba ~pitch 1.2 1.5 0.3 >> mul 0.4",
    ),
    (
        "tubular_bell",
        "~hit: ~gate >> trig >> mul ~velocity\n\
         out: ~hit >> modes \\tube ~pitch 4 0.8 0 0.01 >> mul 0.3",
    ),
    (
        "tom",
        "~hit: ~gate >> trig >> mul ~velocity\n\
         ~drop: ~gate >> envx 0 0.25 0 0.05 >> mul 0.3 >> add 1\n\
         ~f: ~drop >> mul ~pitch\n\
         ~burst: ~gate >> envx 0 0.006 0 0.003\n\
         ~stick: noise 5 >> mul ~burst >> mul 0.3\n\
         ~ex: mix ~hit ~stick\n\
         out: ~ex >> modes \\tom ~f 0.5 1.5 -0.5 0.03 >> drive 1.5 >> mul 0.4",
    ),
    (
        "pluck_guitar",
        "~burst: ~gate >> envx 0 0.008 0 0.004 >> mul ~velocity\n\
         ~ex: noise 7 >> mul ~burst\n\
         out: ~ex >> svf \\lp 4000 0.6 >> string ~pitch 3 0.55 0.18 0.03 >> mul 0.5",
    ),
    (
        "piano_ish",
        "~hit: ~gate >> trig >> mul ~velocity\n\
         ~hammer: ~hit >> svf \\lp 2500 0.5 >> mul 6\n\
         ~env: ~gate >> envx 0 10 1 0.3\n\
         out: ~hammer >> string ~pitch 6 0.4 0.12 0.15 >> mul ~env >> mul 0.5",
    ),
    (
        "rhodes",
        "~hit: ~gate >> trig >> mul ~velocity\n\
         ~env: ~gate >> envx 0 10 1 0.25\n\
         out: ~hit >> modes \\tine ~pitch 2.5 1.2 0 >> drive 1.6 \\tube >> mul ~env >> chorus 0.6 2 0.3 >> mul 0.5",
    ),
    (
        "acid_bass",
        "~env: ~gate >> envx 0.002 0.3 0 0.05\n\
         ~c: ~env >> mul 2500 >> add 250\n\
         out: unison ~pitch 1 0 >> ladder ~c 1.05 2 >> mul ~env >> drive 1.5 >> mul 0.5",
    ),
    (
        "supersaw_pad",
        "~env: ~gate >> envx 0.15 0.5 0.8 0.4\n\
         out: unison ~pitch 7 18 >> svf \\lp 3000 0.8 >> mul ~env >> room 0.6 2 0.4 0.3 >> mul 0.4",
    ),
    (
        "voice_ah",
        "~vib: sin 5.5 >> mul 0.006 >> add 1\n\
         ~f: ~vib >> mul ~pitch\n\
         ~env: ~gate >> envx 0.06 0.3 0.8 0.15\n\
         out: glottal ~f 0.55 >> formant 0.3 1 >> mul ~env >> mul 0.4",
    ),
    (
        "organ_leslie",
        "~env: ~gate >> envx 0.005 0.05 1 0.05\n\
         out: pm ~pitch 2 0.8 0.3 >> mul ~env >> drive 1.2 >> rotary 1 1 >> mul 0.5",
    ),
    (
        "hihat_808",
        "~env: ~gate >> envx 0 0.12 0 0.03 >> mul ~velocity\n\
         out: metal 205.3 >> svf \\bp 8000 1.2 >> svf \\hp 6000 0.7 >> mul ~env >> mul 0.8",
    ),
    (
        "fm_bell",
        "~env: ~gate >> envx 0.001 3 0 1\n\
         ~i: ~env >> mul 3\n\
         out: pm ~pitch 3.5 ~i >> mul ~env >> mul 0.4",
    ),
];

fn write_wav(path: &Path, sr: usize, audio: &[[f32; 2]]) -> std::io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    let data_bytes = (audio.len() * 2) as u32;
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_bytes).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&(sr as u32).to_le_bytes())?;
    out.write_all(&(sr as u32 * 2).to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_bytes.to_le_bytes())?;
    for frame in audio {
        let s = (frame[0].clamp(-1., 1.) * i16::MAX as f32).round() as i16;
        out.write_all(&s.to_le_bytes())?;
    }
    out.flush()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().unwrap_or_else(|| "glicol-prims".into());
    let sr: usize = args.next().map_or(Ok(16000), |s| s.parse())?;
    std::fs::create_dir_all(&dir)?;
    let renderer = OfflineRenderer::<64>::new(sr)?;
    // one isolated note per second: MIDI 45, 57, 69 (A2, A3, A4)
    let notes: Vec<NoteEvent> = [45.0, 57.0, 69.0]
        .iter()
        .enumerate()
        .map(|(k, &midi_pitch)| NoteEvent {
            onset_seconds: 2.0 * k as f64,
            duration_seconds: 1.0,
            midi_pitch,
            velocity: 0.8,
        })
        .collect();
    for (name, patch) in PATCHES {
        let t = std::time::Instant::now();
        let audio = renderer.render_notes(patch, &notes, sr * 6, 1.0)?;
        let elapsed = t.elapsed().as_secs_f64();
        let peak = audio.iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        let path = Path::new(&dir).join(format!("{name}.wav"));
        write_wav(&path, sr, &audio)?;
        println!(
            "{name:14} peak {peak:6.3}  render {:7.1}x real time  {}",
            6.0 / elapsed,
            path.display()
        );
    }
    Ok(())
}
