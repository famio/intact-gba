//! A gate for changes meant to keep behaviour: hashes the picture, sound and state of every test
//! ROM over a run with scripted keys, and checks drawing in arbitrary stretches and returning
//! from a state change nothing. Record the hashes on the commit before the change with
//! `GATE_FILE=<path> GATE_RECORD=1`, then compare to them with `GATE_FILE` alone.

use std::path::{Path, PathBuf};

use crate::{Buttons, Gba};

const FRAMES: u32 = 360;
const RESUME_AT: u32 = 150;

fn roms() -> Vec<PathBuf> {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.test-data");
    let mut roms = Vec::new();
    let mut walk = vec![
        data.join("gba-tests"),
        data.join("tonc"),
        data.join("mgba-suite"),
    ];
    while let Some(dir) = walk.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk.push(path);
            } else if path.extension().is_some_and(|e| e == "gba") {
                roms.push(path);
            }
        }
    }
    roms.sort();
    roms
}

fn keys(frame: u32) -> Buttons {
    let mut x = (frame / 6).wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    let on = |bit: u32| x >> bit & 1 != 0 && x >> (bit + 10) & 1 != 0;
    Buttons {
        a: on(0),
        b: on(1),
        select: on(2) && on(12),
        start: on(3) && frame % 120 < 12,
        right: on(4),
        left: on(5) && !on(4),
        up: on(6),
        down: on(7) && !on(6),
        r: on(8),
        l: on(9),
    }
}

fn mix(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, &byte| {
        (hash ^ byte as u64).wrapping_mul(0x100_0000_01B3)
    })
}

/// Hashes of the picture and sound every 30 frames, then of the final state. A loaded state
/// starts the resampler afresh, which shifts the sound by a sample or two.
fn run(gba: &mut Gba, from: u32, every_step: bool, sound: bool) -> Vec<u64> {
    let mut hashes = Vec::new();
    let mut hash = 0xCBF2_9CE4_8422_2325;
    let mut audio = Vec::new();
    for frame in from..FRAMES {
        gba.set_buttons(keys(frame));
        if every_step {
            gba.system.frame_done = false;
            while !gba.system.frame_done {
                gba.step();
                gba.system.ppu.catch_up(gba.system.now);
            }
            let ticks = crate::CYCLES_PER_FRAME as u64 * crate::rtc::TICKS_PER_CYCLE;
            gba.system.cart.gpio.rtc.run(ticks);
        } else {
            gba.run_frame();
        }
        audio.clear();
        gba.drain_audio(&mut audio);
        hash = mix(hash, gba.frame());
        for sample in audio.iter().filter(|_| sound) {
            hash = mix(hash, &sample.to_bits().to_le_bytes());
        }
        if frame % 30 == 29 {
            hashes.push(hash);
        }
    }
    let mut state = Vec::new();
    gba.save_snapshot(&mut state);
    hashes.push(mix(0xCBF2_9CE4_8422_2325, &state));
    hashes
}

fn gate_rom(path: &Path) -> String {
    let rom = std::fs::read(path).unwrap();
    let mut gba = Gba::new(rom.clone(), None, 48_000);
    let whole = run(&mut gba, 0, false, true);

    let mut stretched = Gba::new(rom.clone(), None, 48_000);
    let stretched = run(&mut stretched, 0, true, true);
    let mut problems = Vec::new();
    if stretched != whole {
        problems.push("drawing step by step differs");
    }

    let mut first = Gba::new(rom.clone(), None, 48_000);
    let mut audio = Vec::new();
    for frame in 0..RESUME_AT {
        first.set_buttons(keys(frame));
        first.run_frame();
        audio.clear();
        first.drain_audio(&mut audio);
    }
    let mut state = Vec::new();
    first.save_snapshot(&mut state);
    let mut resumed = Gba::new(rom, None, 48_000);
    resumed.load_snapshot(&state).unwrap();
    let mut straight = first;
    let (a, b) = (
        run(&mut straight, RESUME_AT, false, false),
        run(&mut resumed, RESUME_AT, false, false),
    );
    if a != b {
        problems.push("a loaded state runs differently");
    }

    let name = path.to_string_lossy();
    let name = name.split(".test-data/").last().unwrap();
    let hashes: Vec<String> = whole.iter().map(|h| format!("{h:016x}")).collect();
    let mut line = format!("{name} {}", hashes.join(" "));
    for problem in problems {
        line += &format!(" !{problem}");
    }
    line
}

#[test]
#[ignore = "a gate for speed work: GATE_FILE=<path> [GATE_RECORD=1] cargo test --release gate -- --ignored"]
fn gate() {
    // Left alone by a plain run of the ROM tests.
    let Ok(file) = std::env::var("GATE_FILE") else {
        return;
    };
    let roms = roms();
    let lines: Vec<String> = std::thread::scope(|scope| {
        let chunks: Vec<_> = roms
            .chunks(roms.len().div_ceil(8))
            .map(|chunk| scope.spawn(move || chunk.iter().map(|p| gate_rom(p)).collect::<Vec<_>>()))
            .collect();
        chunks.into_iter().flat_map(|c| c.join().unwrap()).collect()
    });
    let text = lines.join("\n") + "\n";
    if std::env::var_os("GATE_RECORD").is_some() {
        std::fs::write(&file, &text).unwrap();
    }
    let golden = std::fs::read_to_string(&file).unwrap();
    let mut failed = Vec::new();
    for (got, want) in text.lines().zip(golden.lines()) {
        if got != want || got.contains('!') {
            failed.push(format!("got  {got}\nwant {want}"));
        }
    }
    assert_eq!(text.lines().count(), golden.lines().count());
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
