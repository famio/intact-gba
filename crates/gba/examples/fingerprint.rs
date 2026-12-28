//! Hashes every frame and audio sample a ROM makes over some frames, to check that a change
//! leaves what the core does as it was: `fingerprint <frames> <rom.gba>...`. FNV-1a over words.
use intact_gba::Gba;

fn main() {
    let mut args = std::env::args().skip(1);
    let frames: u32 = args
        .next()
        .and_then(|n| n.parse().ok())
        .expect("a frame count");
    for path in args {
        let mut gba = Gba::new(std::fs::read(&path).expect("the ROM"), None, 48_000);
        let (mut video, mut audio) = (Fnv::default(), Fnv::default());
        let mut samples = Vec::new();
        for _ in 0..frames {
            gba.run_frame();
            video.add(gba.frame());
            samples.clear();
            gba.drain_audio(&mut samples);
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            audio.add(&bytes);
        }
        let name = std::path::Path::new(&path)
            .file_stem()
            .unwrap()
            .to_string_lossy();
        println!("{name:<20} {:016x} {:016x}", video.0, audio.0);
    }
}

struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }
}

impl Fnv {
    fn add(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words
            .iter()
            .map(|w| u64::from_le_bytes(*w))
            .chain(rest.iter().map(|&b| b as u64))
        {
            self.0 = (self.0 ^ word).wrapping_mul(0x100_0000_01B3);
        }
    }
}
