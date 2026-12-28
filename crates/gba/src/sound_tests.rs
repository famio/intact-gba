//! The stand-in sound driver against the dump's: the same calls on the same work area and
//! players must leave the same memory and I/O registers. Their code differs, so the cycles, the
//! registers and the stack do too, and so does where the functions are that they point games to.

use crate::Gba;
use crate::bios_tests::{call_from, fill, machines, to_line_0, value};
use crate::bus::{Access, Bus};

const AREA: u32 = 0x0300_2000;
const PLAYER: u32 = 0x0300_1000;
const TRACKS: u32 = 0x0300_1100;
/// A function of the game's that the driver calls: it logs r0 at `LOG` on, after a count, the
/// last 63 of them.
const LOGGER: u32 = 0x0300_6100;
const LOG: u32 = 0x0300_6200;
const JUMP_LIST: u32 = 0x0200_0100;
/// The four Game Boy voices, for the calls that look at them.
const PSG: u32 = 0x0300_3000;
const IDENT: u32 = 0x6873_6D53;

fn put(gba: &mut Gba, at: u32, words: &[u32]) {
    for (i, &word) in words.iter().enumerate() {
        gba.system.write32(at + 4 * i as u32, word, Access::NONSEQ);
    }
}

/// Memory the driver may touch, by word, and the I/O registers but those that run on.
fn seen(gba: &mut Gba) -> Vec<(u32, u32)> {
    let ended = (0..16).all(|t| gba.system.read8(TRACKS + 80 * t, Access::NONSEQ) & 0x80 == 0);
    let mut seen = Vec::new();
    for (from, len) in [(0x0200_0000, 0x4_0000), (0x0300_0000, 0x8000)] {
        for at in (from..from + len).step_by(4) {
            // The caller's stack, and what it runs. And once no track plays, the console leaves
            // whatever its caller had in r11 as the player's status, and goes on counting its
            // tempo; the stand-in stops it.
            if ended && (at == PLAYER + 4 || at == PLAYER + 32) {
                continue;
            }
            if !(0x0300_7000..0x0300_7FF0).contains(&at) {
                let word = gba.system.read32(at, Access::NONSEQ);
                seen.push((at, if points(at) && (0x100..0x4000).contains(&word) { 1 } else { word }));
            }
        }
    }
    for at in (0x0400_0000..0x0400_0300).step_by(2) {
        if readable(at & 0x3FF) {
            // Which channels sound goes by the time.
            let runs = if at & 0x3FF == 0x84 { 0xF } else { 0 };
            seen.push((at, gba.system.read16(at, Access::NONSEQ) as u32 & !runs));
        }
    }
    seen
}

/// Whether the I/O register at offset `at` can be read back and doesn't run on. The others give
/// what was last on the bus, which a DMA of the sound's leaves there.
fn readable(at: u32) -> bool {
    matches!(
        at,
        0x00..0x04 | 0x08..0x10 | 0x48..0x4C | 0x50..0x54 | 0x60..0x8C | 0x90..0xA0
            | 0xBA | 0xC6 | 0xD2 | 0xDE | 0x102 | 0x106 | 0x10A | 0x10E
            | 0x120..0x12C | 0x130..0x136 | 0x140 | 0x200..0x20A
    )
}

/// Whether the driver keeps the address of a function or table of the BIOS's there: the work
/// area's, a player's next hook, and the jump list the tests ask for.
fn points(at: u32) -> bool {
    matches!(at.wrapping_sub(AREA), 0x20 | 0x28..=0x3C)
        || at == PLAYER + 56
        || (JUMP_LIST..JUMP_LIST + 36 * 4).contains(&at)
}

/// Runs SWI `number` on both machines after `setup` with `seed`, and checks they agree.
fn alike(
    machines: &mut (Gba, Gba),
    what: &str,
    seed: u32,
    setup: &dyn Fn(&mut Gba, &mut u64),
    number: u32,
    regs: [u32; 4],
) {
    let run = |gba: &mut Gba| {
        call_from(gba, 0x0300_7000, 0xDF, number, regs);
    };
    check(machines, what, seed, setup, &run);
}

/// Calls the BIOS's function at `to` from ARM code at `at` in system mode, with r0 to r3 as
/// given and the rest as they are: the cycles until it is back, and the registers then.
fn direct_from(gba: &mut Gba, at: u32, to: u32, regs: [u32; 4]) -> (u64, Vec<u32>) {
    put(
        gba,
        at,
        &[
            0xE59F_C008, // ldr r12, [pc, #8]
            0xE1A0_E00F, // mov lr, pc
            0xE12F_FF1C, // bx r12
            0xEAFF_FFFE, // b .
            to,
        ],
    );
    gba.cpu.set_cpsr(0x1F);
    gba.cpu.r[..4].copy_from_slice(&regs);
    gba.cpu.r[15] = at;
    gba.cpu.flush(&mut gba.system);
    gba.system.halted = false;
    let start = gba.system.now;
    for _ in 0..10_000_000 {
        if gba.system.ime && gba.system.irq_ready() {
            gba.cpu.interrupt(&mut gba.system);
        }
        gba.cpu.step(&mut gba.system);
        let real = gba.real_bios;
        if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
            crate::bios::call(&mut gba.cpu, &mut gba.system, comment);
        }
        if gba.cpu.mode() == 0x1F && !gba.cpu.thumb() && gba.cpu.r[15] == at + 20 {
            return (gba.system.now - start, gba.cpu.r[..15].to_vec());
        }
    }
    panic!("{to:#x} never came back (real {})", gba.real_bios);
}

/// Runs `run` on both machines after `setup` with `seed`, and checks they agree.
fn check(
    machines: &mut (Gba, Gba),
    what: &str,
    seed: u32,
    setup: &dyn Fn(&mut Gba, &mut u64),
    run: &dyn Fn(&mut Gba),
) {
    let mut after = Vec::new();
    for gba in [&mut machines.1, &mut machines.0] {
        fill([gba], 0x0300_0000, 0x7000, seed);
        put(
            gba,
            LOGGER,
            &[
                0xE3A0_1403, // mov r1, #0x03000000
                0xE281_1C62, // add r1, r1, #0x6200
                0xE591_2000, // ldr r2, [r1]
                0xE282_2001, // add r2, r2, #1
                0xE581_2000, // str r2, [r1]
                0xE202_203F, // and r2, r2, #63
                0xE781_0102, // str r0, [r1, r2, lsl #2]
                0xE12F_FF1E, // bx lr
            ],
        );
        put(gba, LOG, &[0]);
        // The stacks, and what the two machines' start-ups left differently.
        for at in (0x0300_7100..0x0300_8000).step_by(4) {
            put(gba, at, &[0]);
        }
        gba.system.write16(0x0400_0082, 0, Access::NONSEQ);
        gba.cpu.set_cpsr(0xDF);
        gba.cpu.r[14] = 0x0800_1234;
        gba.cpu.r[4..13].copy_from_slice(&[4, 5, 6, 7, 8, 9, 10, 0, 12]);
        put(gba, 0x0300_7FF0, &[AREA]);
        // Before what the setup starts, such as timers.
        to_line_0(gba, seed);
        let mut state = seed as u64 | 7 << 40;
        setup(gba, &mut state);
        run(gba);
        after.push(seen(gba));
    }
    let [our_seen, their_seen] = &after[..] else {
        unreachable!()
    };
    let differ: Vec<_> = our_seen
        .iter()
        .zip(their_seen)
        .filter(|(a, b)| a != b)
        .map(|(&(at, ours), &(_, theirs))| format!("{at:08x}: {ours:08x} vs {theirs:08x}"))
        .take(8)
        .collect();
    assert!(
        differ.is_empty(),
        "{what} {seed:#x}: memory or I/O differ: {differ:#?}"
    );
}

/// A player with `tracks` tracks, each with a chain of a few channels, some of them the Game
/// Boy's.
fn player(gba: &mut Gba, state: &mut u64, ident: u32, tracks: u32) {
    put(gba, PLAYER + 52, &[ident]);
    gba.system.write8(PLAYER + 8, tracks as u8, Access::NONSEQ);
    put(gba, PLAYER + 44, &[TRACKS]);
    let channels = AREA + 0x50;
    for t in 0..tracks {
        let track = TRACKS + 80 * t;
        let status = value(state) as u8 | if t % 3 == 2 { 0 } else { 0x80 };
        gba.system.write8(track, status, Access::NONSEQ);
        let mut next = 0;
        for c in 0..(value(state) % 4) {
            let channel = channels + 64 * (3 * t + c);
            let kind = if value(state) % 3 == 0 {
                value(state) & 7
            } else {
                0
            };
            gba.system.write8(channel + 1, kind as u8, Access::NONSEQ);
            put(gba, channel + 52, &[next]);
            next = channel;
        }
        put(gba, track + 32, &[next]);
    }
    put(gba, AREA + 44, &[LOGGER]);
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_small_sound_calls_do_what_the_bios_does() {
    let Some(mut both) = machines() else {
        return;
    };
    for seed in 0..12 {
        let ident = [IDENT, IDENT + 1, 0][seed as usize % 3];
        let setup = move |gba: &mut Gba, state: &mut u64| player(gba, state, ident, seed % 6);
        alike(
            &mut both,
            "MPlayContinue",
            seed,
            &setup,
            0x23,
            [PLAYER, 1, 2, 3],
        );
        alike(
            &mut both,
            "MPlayFadeOut",
            seed,
            &setup,
            0x24,
            [PLAYER, seed, 2, 3],
        );
        alike(
            &mut both,
            "MPlayStop",
            seed,
            &setup,
            0x22,
            [PLAYER, 1, 2, 3],
        );
        let area = move |gba: &mut Gba, state: &mut u64| {
            put(
                gba,
                AREA,
                &[[IDENT - 1, IDENT, IDENT + 1, IDENT + 2][seed as usize % 4]],
            );
            put(
                gba,
                AREA + 28,
                &[if seed % 3 != 0 { PSG } else { 0 }],
            );
            put(gba, PSG, &[0xC3C3_C3C3; 64]);
            player(gba, state, ident, 0);
        };
        alike(&mut both, "VSyncOn", seed, &area, 0x29, [0, 1, 2, 3]);
        alike(&mut both, "VSyncOff", seed, &area, 0x28, [0, 1, 2, 3]);
        alike(&mut both, "ChannelClear", seed, &area, 0x1E, [0, 1, 2, 3]);
        alike(
            &mut both,
            "GetJumpList",
            seed,
            &area,
            0x2A,
            [JUMP_LIST, 1, 2, 3],
        );
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_sound_setup_calls_do_what_the_bios_does() {
    let Some(mut both) = machines() else {
        return;
    };
    for seed in 0..12u32 {
        let ident = [IDENT, IDENT + 1, 0][seed as usize % 3];
        let area = move |gba: &mut Gba, state: &mut u64| {
            put(gba, AREA, &[ident]);
            gba.system
                .write8(AREA + 4, (seed % 3) as u8, Access::NONSEQ);
            put(
                gba,
                AREA + 32,
                &[if seed % 2 == 0 { 0 } else { value(state) }],
            );
            player(gba, state, ident, seed % 6);
        };
        alike(&mut both, "Init", seed, &area, 0x1A, [AREA, 1, 2, 3]);
        alike(&mut both, "VSync", seed, &area, 0x1D, [0, 1, 2, 3]);
        let mut state = seed as u64 | 3 << 40;
        let rate = (value(&mut state) % 13) << 16;
        let mode = value(&mut state) & 0xB0_FFFF | rate;
        alike(&mut both, "Mode", seed, &area, 0x1B, [mode, 1, 2, 3]);
        let count = value(&mut state) % 20;
        alike(
            &mut both,
            "MPlayOpen",
            seed,
            &area,
            0x20,
            [PLAYER, TRACKS, count, 3],
        );
        let song = move |gba: &mut Gba, state: &mut u64| {
            area(gba, state);
            let header = 0x0200_0400;
            let reverb = if seed % 4 == 0 {
                0x85
            } else {
                value(state) & 0x7F
            };
            put(
                gba,
                header,
                &[value(state) % 10 | (seed << 16) | reverb << 24],
            );
            put(gba, header + 4, &[0x0200_0800]);
            for t in 0..10 {
                put(gba, header + 8 + 4 * t, &[0x0200_1000 + 0x40 * t]);
            }
        };
        alike(
            &mut both,
            "MPlayStart",
            seed,
            &song,
            0x21,
            [PLAYER, 0x0200_0400, 2, 3],
        );
    }
}

/// A song for MPlayMain: `tracks` tracks of notes, waits and commands at random, each going
/// back to its start, with voices of every kind.
fn song(gba: &mut Gba, state: &mut u64, seed: u32, tracks: u32) -> u32 {
    let header = 0x0200_0400;
    let voices = 0x0200_0800;
    let waves = 0x0201_0000;
    put(
        gba,
        header,
        &[tracks | (value(state) & 0xFF) << 16 | (value(state) & 0xFF) << 24],
    );
    put(gba, header + 4, &[voices]);
    for v in 0..128 {
        let kind = [0x00, 0x08, 0x01, 0x02, 0x03, 0x04, 0x09, 0x40, 0x80, 0x0C][v % 10];
        let at = voices + 12 * v as u32;
        let wave = waves + 0x400 * (value(state) % 16);
        let sub = if kind & 0xC0 != 0 { voices } else { wave };
        let first = kind
            | (value(state) & 0x7F) << 8
            | (value(state) & 0xFF) << 16
            | (value(state) & 0xC0) << 24;
        // Some with a last word the driver refuses (a wave of 0 would have it read the BIOS's
        // vectors, which the stand-in doesn't have).
        let last = [0x1000, 0x0100_0000, 0x3800][v % 3];
        put(
            gba,
            at,
            &[
                first,
                sub,
                if value(state) % 4 == 0 {
                    last
                } else {
                    value(state)
                },
            ],
        );
        if kind & 0x40 != 0 {
            // A key split's table of voices by key.
            put(gba, at + 8, &[voices + 0x700 + 0x40 * (v as u32 % 2)]);
        }
    }
    for at in (0..0x100).step_by(4) {
        put(gba, voices + 0x700 + at, &[value(state) & 0x3F3F_3F3F]);
    }
    // Waves with a header (loop flag, rate, loop start and length) and their samples.
    for w in 0..16 {
        let at = waves + 0x400 * w;
        let length = 0x40 + value(state) % 0x3A0;
        let looped = if value(state) % 2 == 0 { 0x40 << 24 } else { 0 };
        put(
            gba,
            at,
            &[
                looped,
                value(state) % 0x0100_0000,
                value(state) % length,
                length,
            ],
        );
        for i in (16..0x400).step_by(4) {
            put(gba, at + i, &[value(state)]);
        }
    }
    for t in 0..tracks {
        let start = 0x0200_1000 + 0x400 * t;
        put(gba, header + 8 + 4 * t, &[start]);
        let mut bytes = Vec::new();
        if seed % 8 == 7 {
            // Tracks that end at once.
            bytes.extend([0x81, 0xB1]);
        }
        // Where each command starts, which a jump back goes to.
        let mut starts = vec![bytes.len()];
        while bytes.len() < 0x3E0 {
            if starts.last() != Some(&bytes.len()) {
                starts.push(bytes.len());
            }
            let r = value(state);
            match r % 20 {
                0..=7 => {
                    bytes.push(0xCF + (value(state) % 0x31) as u8);
                    for _ in 0..(value(state) % 4) {
                        bytes.push((value(state) & 0x7F) as u8);
                    }
                    // The same again by running status, with a key.
                    if value(state) % 4 == 0 {
                        starts.push(bytes.len());
                        bytes.push((value(state) & 0x7F) as u8);
                    }
                }
                8 | 9 => bytes.push(0x81 + (value(state) % 0x8) as u8),
                // A voice, and a fast tempo, often.
                16 | 17 => {
                    bytes.push(0xBD);
                    bytes.push((value(state) & 0x7F) as u8);
                }
                18 => {
                    bytes.push(0xBB);
                    bytes.push(60 + (value(state) % 68) as u8);
                }
                10 => {
                    // A pattern, going back to the start, or a repeat of it.
                    // A wait first, so that going round takes time.
                    starts.push(bytes.len());
                    bytes.push(0x81 + (value(state) % 0x30) as u8);
                    let back = start + starts[(value(state) as usize) % starts.len()] as u32;
                    if value(state) % 2 == 0 {
                        bytes.push(0xB3);
                    } else {
                        bytes.push(0xB5);
                        bytes.push((value(state) % 4) as u8);
                    }
                    bytes.extend(back.to_le_bytes());
                }
                // FINE, and the commands that are FINE in the BIOS's table.
                11 if seed % 5 == 0 && value(state) % 8 == 0 => {
                    let fine = [
                        0xB1, 0xB6, 0xB7, 0xB8, 0xB9, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD,
                    ];
                    bytes.push(fine[(value(state) % 11) as usize]);
                }
                11 => bytes.push(0xB4),
                12 => {
                    bytes.push(0xCC);
                    bytes.push((value(state) % 0x20) as u8);
                    bytes.push(value(state) as u8);
                }
                _ => {
                    let commands = [
                        0xBA, 0xBC, 0xBE, 0xBF, 0xC0, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5, 0xC8, 0xCE,
                    ];
                    let command = commands[(value(state) % 12) as usize];
                    bytes.push(command);
                    if command == 0xCE && value(state) % 2 == 0 {
                        continue;
                    }
                    if command == 0xC5 {
                        bytes.push((value(state) % 3) as u8);
                        continue;
                    }
                    // EOT's key is left out if it isn't one.
                    bytes.push(if value(state) % 8 == 0 && command != 0xCE {
                        value(state) as u8
                    } else {
                        (value(state) & 0x7F) as u8
                    });
                }
            }
        }
        bytes.push(0x81);
        bytes.push(0xB2);
        bytes.extend(start.to_le_bytes());
        for (i, chunk) in bytes.chunks(4).enumerate() {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            put(gba, start + 4 * i as u32, &[u32::from_le_bytes(word)]);
        }
    }
    header
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_music_player_does_what_the_bios_does() {
    let Some(mut both) = machines() else {
        return;
    };
    let only = std::env::var("SOUND_SEED")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    for seed in 0..32u32 {
        if only.is_some_and(|only| only != seed) {
            continue;
        }
        let setup = move |gba: &mut Gba, state: &mut u64| {
            call_from(gba, 0x0300_7000, 0xDF, 0x1A, [AREA, 1, 2, 3]);
            let mode = 0x0094_0000 | (value(state) % 12 + 1) << 8 | 0x80;
            call_from(gba, 0x0300_7000, 0xDF, 0x1B, [mode, 1, 2, 3]);
            put(
                gba,
                AREA + 28,
                &[if seed % 4 == 3 { 0 } else { 0x0300_3000 }],
            );
            put(gba, AREA + 32, &[if seed % 3 == 0 { LOGGER } else { 0 }]);
            put(gba, AREA + 44, &[LOGGER]);
            put(gba, AREA + 48, &[LOGGER]);
            for at in (0..0x100).step_by(4) {
                put(gba, 0x0300_3000 + at, &[0]);
            }
            // The player and its tracks as a game's cleared memory has them.
            for at in (PLAYER..TRACKS + 80 * 16).step_by(4) {
                put(gba, at, &[0]);
            }
            let tracks = seed % 10 + 1;
            call_from(gba, 0x0300_7000, 0xDF, 0x20, [PLAYER, TRACKS, tracks, 3]);
            let header = song(gba, state, seed, tracks);
            call_from(gba, 0x0300_7000, 0xDF, 0x21, [PLAYER, header, 2, 3]);
            if seed % 4 == 1 {
                call_from(gba, 0x0300_7000, 0xDF, 0x24, [PLAYER, 3, 2, 3]);
            }
            match seed % 8 {
                5 => {
                    call_from(gba, 0x0300_7000, 0xDF, 0x22, [PLAYER, 1, 2, 3]);
                }
                6 => put(gba, PLAYER + 52, &[IDENT + 1]),
                _ => {}
            }
        };
        let run = |gba: &mut Gba| {
            let frames = std::env::var("SOUND_FRAMES").map_or(60, |s| s.parse().unwrap());
            for frame in 0..frames {
                // The mixer frees a channel now and then.
                if frame % 7 == 3 {
                    let channel = AREA + 0x50 + 64 * (frame / 7 % 5);
                    gba.system.write8(channel, 0, Access::NONSEQ);
                    gba.system
                        .write8(0x0300_3000 + 64 * (frame / 7 % 4), 0, Access::NONSEQ);
                }
                let main = gba.system.read32(AREA + 0x20, Access::NONSEQ);
                direct_from(gba, 0x0300_7000, main, [PLAYER, 1, 2, 3]);
            }
        };
        check(&mut both, "MPlayMain", seed, &setup, &run);
    }
}

/// SoundMain each frame after VSync, with interrupts from timer 1 every `irqs` cycles if any.
fn mixer_alike(irqs: Option<u32>) {
    let Some(mut both) = machines() else {
        return;
    };
    let only = std::env::var("SOUND_SEED")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    for seed in 0..24u32 {
        if only.is_some_and(|only| only != seed) {
            continue;
        }
        let setup = move |gba: &mut Gba, state: &mut u64| {
            for at in (0x0200_0000..0x0203_0000).step_by(4) {
                put(gba, at, &[0]);
            }
            call_from(gba, 0x0300_7000, 0xDF, 0x1A, [AREA, 1, 2, 3]);
            let reverb = if seed < 12 {
                0
            } else {
                0x80 | value(state) & 0x7F
            };
            let mode = (value(state) % 12 + 1) << 8
                | (value(state) % 16) << 12
                | (seed % 12 + 1) << 16
                | reverb;
            call_from(gba, 0x0300_7000, 0xDF, 0x1B, [mode, 1, 2, 3]);
            put(gba, AREA + 28, &[0x0300_3000]);
            if seed % 2 == 0 {
                put(gba, AREA + 40, &[LOGGER]);
            }
            for at in (0..0x100).step_by(4) {
                put(gba, 0x0300_3000 + at, &[0]);
            }
            for at in (PLAYER..TRACKS + 80 * 16).step_by(4) {
                put(gba, at, &[0]);
            }
            let tracks = seed % 6 + 3;
            call_from(gba, 0x0300_7000, 0xDF, 0x20, [PLAYER, TRACKS, tracks, 3]);
            let header = song(gba, state, seed, tracks);
            call_from(gba, 0x0300_7000, 0xDF, 0x21, [PLAYER, header, 2, 3]);
        };
        let cpsr = if irqs.is_some() { 0x1F } else { 0xDF };
        let run = |gba: &mut Gba| {
            if let Some(every) = irqs {
                timer_irqs(gba, every + seed * 37);
            }
            let frames = std::env::var("SOUND_FRAMES").map_or(40, |s| s.parse().unwrap());
            for _ in 0..frames {
                // VSync runs the buffer's halves round.
                swi_from(gba, 0x0300_7000, cpsr, 0x1D, [0, 1, 2, 3]);
                swi_from(gba, 0x0300_7000, cpsr, 0x1C, [0, 1, 2, 3]);
            }
            assert!(irqs.is_none() || gba.system.read32(COUNT, Access::NONSEQ) != 0);
        };
        let what = if irqs.is_some() {
            "SoundMain, interrupted"
        } else {
            "SoundMain"
        };
        check(&mut both, what, seed, &setup, &run);
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_sound_mixer_does_what_the_bios_does() {
    mixer_alike(None);
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn interrupts_leave_the_sound_mixer_alone() {
    mixer_alike(Some(300));
}

/// A handler at 0x03007FFC that counts timer 1's interrupts at `COUNT`, and the timer going
/// off every `every` cycles.
fn timer_irqs(gba: &mut Gba, every: u32) {
    let handler = 0x0300_6800;
    put(
        gba,
        handler,
        &[
            0xE3A0_0301, // mov r0, #0x04000000
            0xE280_0C02, // add r0, r0, #0x200
            0xE1D0_10B2, // ldrh r1, [r0, #2]
            0xE1C0_10B2, // strh r1, [r0, #2]
            0xE59F_200C, // ldr r2, [pc, #12]
            0xE592_3000, // ldr r3, [r2]
            0xE283_3001, // add r3, r3, #1
            0xE582_3000, // str r3, [r2]
            0xE12F_FF1E, // bx lr
            COUNT,
        ],
    );
    put(gba, COUNT, &[0]);
    put(gba, 0x0300_7FFC, &[handler]);
    gba.system.write16(0x0400_0200, 1 << 4, Access::NONSEQ);
    gba.system.write16(0x0400_0208, 1, Access::NONSEQ);
    gba.system
        .write16(0x0400_0104, (0x1_0000 - every) as u16, Access::NONSEQ);
    gba.system.write16(0x0400_0106, 0xC0, Access::NONSEQ);
}

/// Off what the tests compare, as the two take their time differently.
const COUNT: u32 = 0x0300_7E00;

/// SWI `number` from code at `at` with CPSR `cpsr`, leaving IME as it is: the cycles until
/// it is back, and r0, r1 and r3 then.
fn swi_from(gba: &mut Gba, at: u32, cpsr: u32, number: u32, regs: [u32; 4]) -> (u64, Vec<u32>) {
    put(gba, at, &[0xEF00_0000 | number << 16, 0xEAFF_FFFE]);
    gba.cpu.set_cpsr(cpsr);
    gba.cpu.r[..4].copy_from_slice(&regs);
    gba.cpu.r[13] = 0x0300_7F00;
    gba.cpu.r[15] = at;
    gba.cpu.flush(&mut gba.system);
    gba.system.halted = false;
    let start = gba.system.now;
    for _ in 0..50_000_000 {
        if gba.system.ime && gba.system.irq_ready() && gba.cpu.cpsr & 0x80 == 0 {
            gba.cpu.interrupt(&mut gba.system);
        }
        gba.cpu.step(&mut gba.system);
        let real = gba.real_bios;
        if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
            crate::bios::call(&mut gba.cpu, &mut gba.system, comment);
        }
        if gba.cpu.mode() == 0x1F && gba.cpu.r[15] == at + 12 {
            let r = &gba.cpu.r;
            return (gba.system.now - start, vec![r[0], r[1], r[3]]);
        }
    }
    panic!("SWI {number:#x} never came back (real {})", gba.real_bios);
}
