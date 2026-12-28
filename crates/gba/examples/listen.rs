//! Runs a ROM for some seconds and writes what it played as a WAV, to listen to.
//!
//! cargo run --release -p intact-gba --example listen -- <rom.gba> <seconds> <out.wav> [bios.bin]

use intact_gba::{Bios, FRAME_RATE, Gba};

const SAMPLE_RATE: u32 = 48_000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, rom, seconds, out, rest @ ..] = &args[..] else {
        eprintln!("usage: listen <rom.gba> <seconds> <out.wav> [bios.bin]");
        std::process::exit(2);
    };
    let rom = std::fs::read(rom).expect("rom");
    let bios = rest.first().map(|path| std::fs::read(path).expect("bios"));
    let mut gba = Gba::new(rom, bios.as_deref().and_then(Bios::new), SAMPLE_RATE);
    let frames = (seconds.parse::<f64>().expect("seconds") * FRAME_RATE) as u32;
    let mut samples = Vec::new();
    for _ in 0..frames {
        gba.run_frame();
        gba.drain_audio(&mut samples);
    }
    std::fs::write(out, wav(&samples)).expect("write");
}

/// 16-bit stereo PCM.
fn wav(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}
