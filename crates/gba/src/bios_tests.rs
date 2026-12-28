//! The stand-in BIOS against a dump of the console's: the same calls, run on both, must take the
//! same cycles and leave the same registers and memory. The dump is the owner's to supply, at
//! .test-data/gba_bios.bin; without it these tests pass with a note.

use crate::bus::{Access, Bus};
use crate::{CYCLES_PER_FRAME, Gba, bios};

/// Both machines a few seconds after power on, the dump's having run its start-up, or `None`
/// without a dump.
pub(crate) fn machines() -> Option<(Gba, Gba)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.test-data/");
    let Ok(dump) = std::fs::read(format!("{root}gba_bios.bin")) else {
        eprintln!("no .test-data/gba_bios.bin: the stand-in BIOS was not checked against one");
        return None;
    };
    let rom = std::fs::read(format!("{root}mgba-suite/suite.gba"))
        .expect("needs .test-data; run tools/fetch-test-data.sh");
    let boot = |bios: Option<crate::Bios>| {
        let mut gba = Gba::new(rom.clone(), bios, 48_000);
        for _ in 0..300 {
            gba.run_frame();
        }
        gba
    };
    Some((boot(crate::Bios::new(&dump)), boot(None)))
}

/// Calls SWI `number` from ARM code in IWRAM, interrupts off, with r0 to r3 as given: the
/// cycles from the SWI to the instruction after it, and r0, r1 and r3 then.
fn call(gba: &mut Gba, number: u32, regs: [u32; 4]) -> (u64, [u32; 3]) {
    call_at(gba, 0x0300_7000, number, regs)
}

/// `call` with the caller's code at `at`.
fn call_at(gba: &mut Gba, at: u32, number: u32, regs: [u32; 4]) -> (u64, [u32; 3]) {
    call_from(gba, at, 0xDF, number, regs)
}

/// `call_at` from system mode with CPSR `cpsr`.
pub(crate) fn call_from(
    gba: &mut Gba,
    at: u32,
    cpsr: u32,
    number: u32,
    regs: [u32; 4],
) -> (u64, [u32; 3]) {
    gba.system.write16(0x0400_0208, 0, Access::NONSEQ);
    gba.system
        .write32(at, 0xEF00_0000 | number << 16, Access::NONSEQ); // swi
    gba.system.write32(at + 4, 0xEAFF_FFFE, Access::NONSEQ); // b .
    gba.cpu.set_cpsr(cpsr);
    gba.cpu.r[..4].copy_from_slice(&regs);
    gba.cpu.r[13] = 0x0300_7F00;
    gba.cpu.r[15] = at;
    gba.cpu.flush(&mut gba.system);
    // The CPU is stepped here by hand, so a halt it was left in from the start never ended.
    gba.system.halted = false;
    to_line_0(gba, regs[0] >> 1 ^ regs[1]);
    let start = gba.system.now;
    for _ in 0..10_000_000 {
        if gba.system.halted {
            gba.system.settle();
        }
        if gba.system.ime && gba.system.irq_ready() {
            gba.cpu.interrupt(&mut gba.system);
        }
        gba.cpu.step(&mut gba.system);
        let real = gba.real_bios;
        if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
            bios::call(&mut gba.cpu, &mut gba.system, comment);
        }
        // In system mode again, about to run the `b .`.
        if gba.cpu.mode() == 0x1F && gba.cpu.r[15] == at + 12 {
            let r = &gba.cpu.r;
            return (gba.system.now - start, [r[0], r[1], r[3]]);
        }
    }
    panic!(
        "SWI {number:#x} with {regs:x?} never came back (real {}) pc {:x}",
        gba.real_bios, gba.cpu.r[15]
    );
}

/// Runs the clock on to the first line of the picture, a few cycles in by `seed`, so that both
/// machines wait alike for the picture's reads that their calls run into.
pub(crate) fn to_line_0(gba: &mut Gba, seed: u32) {
    let frame = CYCLES_PER_FRAME as u64;
    let line_0 = 68 * crate::ppu::CYCLES_PER_LINE;
    let left = (line_0 + frame - gba.system.since_vblank()) % frame;
    gba.system.tick(left);
    gba.system.tick(seed as u64 % 61);
}

/// Values of every size and sign.
pub(crate) fn value(state: &mut u64) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    let bits = (*state & 31) as u32 + 1;
    let v = (*state >> 32) as u32 & (u32::MAX >> (32 - bits));
    if *state >> 8 & 3 == 0 {
        v.wrapping_neg()
    } else {
        v
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_math_calls_take_what_the_bios_takes() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0x1234_5678_9ABC_DEF1;
    for number in [0x06, 0x07, 0x08, 0x09, 0x0A] {
        for _ in 0..2000 {
            let mut regs = [0; 4].map(|_| value(&mut state));
            match number {
                // Div by 0 never returns.
                0x06 | 0x07 if regs[0] == 0 || regs[1] == 0 => continue,
                // ArcTan takes a 1.14 tangent.
                0x09 => regs[0] = regs[0] as i16 as u32,
                _ => {}
            }
            assert_eq!(
                call(&mut stand_in, number, regs),
                call(&mut dump, number, regs),
                "SWI {number:#x} with {regs:x?}: (cycles, [r0, r1, r3])"
            );
        }
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_copies_take_what_the_bios_takes() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0xC0FF_EE12_3456_789B;
    // I/O is left out as a source: what its unused registers read as differs.
    let sources = [
        0x0200_0000,
        0x0300_0000,
        0x0600_0000,
        0x0800_0000,
        0x0E00_0000,
        0x100,
        0x01FF_FF00,
    ];
    let destinations = [0x0201_0000, 0x0300_2000, 0x0601_0000];
    for number in [0x0B, 0x0C] {
        for _ in 0..1000 {
            let source =
                sources[value(&mut state) as usize % sources.len()] + (value(&mut state) & 0x3FF);
            let destination = destinations[value(&mut state) as usize % destinations.len()]
                + (value(&mut state) & 0x3FF);
            let mode = value(&mut state);
            let control = value(&mut state) & 0x1FF | (mode & 1) << 24 | (mode >> 1 & 1) << 26;
            let regs = [source, destination, control, 0x1234];
            let mut after = Vec::new();
            for gba in [&mut stand_in, &mut dump] {
                for i in 0..0x1000 {
                    gba.system
                        .write8(0x0200_0000 + i, (i * 7 + 3) as u8, Access::NONSEQ);
                    gba.system
                        .write8(0x0300_0000 + i, (i * 5 + 1) as u8, Access::NONSEQ);
                    gba.system
                        .write16(0x0600_0000 + i * 2, (i * 3) as u16, Access::NONSEQ);
                    gba.system.write8(0x0201_0000 + i, 0, Access::NONSEQ);
                    gba.system.write8(0x0300_2000 + i, 0, Access::NONSEQ);
                    gba.system.write16(0x0601_0000 + i * 2, 0, Access::NONSEQ);
                }
                let result = call(gba, number, regs);
                let written: Vec<u8> = (0..0x900)
                    .map(|i| gba.system.read8((destination & !3) + i, Access::NONSEQ))
                    .collect();
                after.push((result, written));
            }
            assert!(
                after[0] == after[1],
                "SWI {number:#x} with {regs:x?}: (cycles, [r0, r1, r3]) {:x?} vs the dump's {:x?}",
                after[0].0,
                after[1].0
            );
        }
    }
}

/// Fills `len` bytes at `at` on both machines alike.
pub(crate) fn fill<const N: usize>(gbas: [&mut Gba; N], at: u32, len: u32, seed: u32) {
    for gba in gbas {
        let mut state = seed as u64 | 1 << 40;
        for i in 0..len {
            let byte = value(&mut state) as u8;
            gba.system.write8(at + i, byte, Access::NONSEQ);
        }
    }
}

/// A ROM address in the suite whose word gives a header with a size from 1 to 0x5FF.
fn rom_stream(gba: &mut Gba, state: &mut u64) -> u32 {
    loop {
        let at = 0x0800_0000 + (value(state) & 0x7_FFFC);
        let header = gba.system.read32(at, Access::NONSEQ);
        if (1..0x600).contains(&(header >> 8)) {
            return at;
        }
    }
}

/// Runs SWI `number` with the stream at `source` unpacked to `destination` on both machines,
/// and asserts they take the same cycles and leave the same registers and memory.
fn unpack_alike(dump: &mut Gba, stand_in: &mut Gba, number: u32, regs: [u32; 4], seen: u32) {
    let mut after = Vec::new();
    for gba in [stand_in, dump] {
        let result = call(gba, number, regs);
        let written: Vec<u8> = (0..seen)
            .map(|i| gba.system.read8((regs[1] & !3) + i, Access::NONSEQ))
            .collect();
        after.push((result, written));
    }
    // Diff16 of nothing or one halfword leaves an address of the BIOS's in r3.
    if number == 0x18 && after[0].0.1[2] == bios::THUMB_RETURN {
        after[1].0.1[2] = bios::THUMB_RETURN;
    }
    if after[0] != after[1] {
        let first = (0..after[0].1.len()).find(|&i| after[0].1[i] != after[1].1[i]);
        panic!(
            "SWI {number:#x} with {regs:x?}: (cycles, [r0, r1, r3]) {:x?} vs the dump's {:x?}; first byte apart at {first:x?}",
            after[0].0, after[1].0
        );
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_unpackers_take_what_the_bios_takes() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0xBEEF_0042_1357_9BDF;
    for number in [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18] {
        let vram = matches!(number, 0x12 | 0x13 | 0x15 | 0x17 | 0x18);
        for _ in 0..300 {
            let seed = value(&mut state);
            let source = match value(&mut state) % 4 {
                0 => rom_stream(&mut dump, &mut state),
                1 => 0x0300_0000 + (value(&mut state) & 0x7FC),
                2 => 0x0601_8000 + (value(&mut state) & 0x7FC),
                _ => 0x0200_0000 + (value(&mut state) & 0x7FC),
            };
            let destination = match value(&mut state) % 3 {
                0 if !vram => 0x0300_3000 + (value(&mut state) & 0x3FF),
                1 => 0x0600_2000 + (value(&mut state) & 0x3FF),
                _ => 0x0201_2000 + (value(&mut state) & 0x3FF),
            };
            let size = 1 + value(&mut state) % 0x5FF;
            fill(
                [&mut dump, &mut stand_in],
                (destination - 0x1000) & !3,
                0x2800,
                seed,
            );
            if source < 0x0800_0000 {
                fill([&mut dump, &mut stand_in], source & !3, 0x1000, seed ^ 0x55);
                if number != 0x10 {
                    // Huffman's low nibble is its bits per unit, 4 or 8 in a game's data.
                    let kind = if number == 0x13 {
                        0x20 | [4, 8][size as usize % 2]
                    } else {
                        0
                    };
                    let header = size << 8 | kind;
                    for gba in [&mut dump, &mut stand_in] {
                        for i in 0..4 {
                            gba.system.write8(
                                source + i,
                                (header >> (8 * i)) as u8,
                                Access::NONSEQ,
                            );
                        }
                    }
                }
            }
            let mut regs = [source, destination, value(&mut state), 0x1234];
            if number == 0x10 {
                // BitUnPack's info: length, widths 1, 2, 4 or 8 in and up to 32 out, offset.
                let info = 0x0300_1000;
                let from = [1, 2, 4, 8][value(&mut state) as usize % 4];
                let to = [1u32, 2, 4, 8, 16, 32][value(&mut state) as usize % 6].max(from);
                let length = value(&mut state) % 0x200;
                let offset = value(&mut state);
                for gba in [&mut dump, &mut stand_in] {
                    gba.system.write16(info, length as u16, Access::NONSEQ);
                    gba.system.write8(info + 2, from as u8, Access::NONSEQ);
                    gba.system.write8(info + 3, to as u8, Access::NONSEQ);
                    gba.system.write32(info + 4, offset, Access::NONSEQ);
                }
                regs[2] = info;
            }
            unpack_alike(&mut dump, &mut stand_in, number, regs, 0x1800);
        }
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_affine_calls_take_what_the_bios_takes() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0x0AFF_14E5_0000_1111;
    for number in [0x0E, 0x0F] {
        for _ in 0..1000 {
            let seed = value(&mut state);
            let source = 0x0200_0000 + (value(&mut state) & 0x3FC);
            let destination = [0x0201_2000, 0x0300_3000, 0x0700_0000]
                [value(&mut state) as usize % 3]
                + (value(&mut state) & 0x1FE);
            fill([&mut dump, &mut stand_in], source, 0x200, seed);
            fill([&mut dump, &mut stand_in], destination & !3, 0x200, !seed);
            let count = value(&mut state) % 5;
            let stride = [2, 8][value(&mut state) as usize % 2];
            unpack_alike(
                &mut dump,
                &mut stand_in,
                number,
                [source, destination, count, stride],
                0x100,
            );
        }
    }
}

/// Calls SWI `number` as `call` does, but with interrupts let in and an H-blank handler that
/// counts at 0x03000F00: the cycles, r0, r1 and r3, and the count.
fn call_with_irqs(gba: &mut Gba, number: u32, regs: [u32; 4]) -> (u64, [u32; 3], u32) {
    let handler = [
        0xE3A0_0301, // mov r0, #0x04000000
        0xE3A0_1002, // mov r1, #2
        0xE280_2C02, // add r2, r0, #0x200
        0xE1C2_10B2, // strh r1, [r2, #2]  (IF)
        0xE3A0_3403, // mov r3, #0x03000000
        0xE593_1F00, // ldr r1, [r3, #0xF00]
        0xE281_1001, // add r1, r1, #1
        0xE583_1F00, // str r1, [r3, #0xF00]
        0xE12F_FF1E, // bx lr
    ];
    for (i, word) in handler.into_iter().enumerate() {
        gba.system
            .write32(0x0300_7100 + 4 * i as u32, word, Access::NONSEQ);
    }
    gba.system.write32(0x0300_7FFC, 0x0300_7100, Access::NONSEQ);
    gba.system.write32(0x0300_0F00, 0, Access::NONSEQ);
    gba.system.write16(0x0400_0004, 0x10, Access::NONSEQ); // H-blank interrupts
    gba.system.write16(0x0400_0200, 2, Access::NONSEQ);
    gba.system.write16(0x0400_0202, 0xFFFF, Access::NONSEQ);
    let at = 0x0300_7000;
    gba.system
        .write32(at, 0xEF00_0000 | number << 16, Access::NONSEQ);
    gba.system.write32(at + 4, 0xEAFF_FFFE, Access::NONSEQ);
    gba.cpu.set_cpsr(0x1F);
    gba.cpu.r[..4].copy_from_slice(&regs);
    gba.cpu.r[13] = 0x0300_7F00;
    gba.cpu.r[15] = at;
    gba.cpu.flush(&mut gba.system);
    // The CPU is stepped here by hand, so a halt it was left in from the start never ended.
    gba.system.halted = false;
    gba.system.write16(0x0400_0208, 1, Access::NONSEQ);
    let start = gba.system.now;
    for _ in 0..10_000_000 {
        if gba.system.ime && gba.system.irq_ready() {
            gba.cpu.interrupt(&mut gba.system);
        }
        gba.cpu.step(&mut gba.system);
        let real = gba.real_bios;
        if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
            bios::call(&mut gba.cpu, &mut gba.system, comment);
        }
        if gba.cpu.mode() == 0x1F && gba.cpu.r[15] == at + 12 {
            gba.system.write16(0x0400_0208, 0, Access::NONSEQ);
            gba.system.write16(0x0400_0004, 0, Access::NONSEQ);
            let r = &gba.cpu.r;
            let count = gba.system.read32(0x0300_0F00, Access::NONSEQ);
            return (gba.system.now - start, [r[0], r[1], r[3]], count);
        }
    }
    panic!("SWI {number:#x} with {regs:x?} never came back");
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_long_calls_let_interrupts_in_as_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0x1A7E_0000_0042_0042;
    for number in [
        0x0B, 0x0C, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
    ] {
        for _ in 0..20 {
            let seed = value(&mut state);
            let source = 0x0200_0000 + (value(&mut state) & 0x7FC);
            let destination = 0x0201_2000 + (value(&mut state) & 0x3FE);
            let size = 0x2000 + value(&mut state) % 0x2000;
            fill(
                [&mut dump, &mut stand_in],
                (destination - 0x1000) & !3,
                0x6000,
                seed,
            );
            fill([&mut dump, &mut stand_in], source, 0x4000, seed ^ 0x55);
            let kind = if number == 0x13 { 0x28 } else { 0 };
            let mut regs = [source, destination, 0, 0x1234];
            for gba in [&mut dump, &mut stand_in] {
                gba.system.write32(source, size << 8 | kind, Access::NONSEQ);
                // BitUnPack: 0x800 bytes of 1 bit into 4.
                gba.system.write32(0x0300_1000, 0x0401_0800, Access::NONSEQ);
                gba.system.write32(0x0300_1004, 1, Access::NONSEQ);
            }
            match number {
                0x10 => regs[2] = 0x0300_1000,
                // A copy or fill of words or halfwords.
                0x0B => regs[2] = size / 4 | seed & (1 << 24 | 1 << 26),
                0x0C => regs[2] = size / 4 | seed & 1 << 24,
                _ => {}
            }
            let mut after = Vec::new();
            for gba in [&mut stand_in, &mut dump] {
                let result = call_with_irqs(gba, number, regs);
                let written: Vec<u8> = (0..0x5000)
                    .map(|i| gba.system.read8(destination + i, Access::NONSEQ))
                    .collect();
                after.push((result, written));
            }
            let [(ours, our_memory), (theirs, their_memory)] = &after[..] else {
                unreachable!()
            };
            assert!(
                our_memory == their_memory,
                "SWI {number:#x} with {regs:x?}: memory"
            );
            assert_eq!(
                ours.1, theirs.1,
                "SWI {number:#x} with {regs:x?}: r0, r1, r3"
            );
            assert!(theirs.2 > 2, "SWI {number:#x}: too short to be interrupted");
            assert!(
                ours.2.abs_diff(theirs.2) <= 1,
                "SWI {number:#x}: handled {ours:x?} vs {theirs:x?}"
            );
            // A handler more or less, where an interrupt lands right at a step's edge, is worth
            // its own cycles: the handler and the way in and out, under 64.
            let off = ours.0.abs_diff(theirs.0);
            let handlers = ours.2.abs_diff(theirs.2) as u64;
            assert!(
                off * 1000 < theirs.0 || off <= 64 * handlers,
                "SWI {number:#x}: cycles {ours:x?} vs {theirs:x?}"
            );
        }
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn register_ram_reset_does_what_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0x5EE0_0000_0001_0001;
    let mut flags: Vec<u32> = (0..8).map(|bit| 1 << bit).collect();
    flags.extend([0, 0xFF, 0x7F, 0xE0]);
    flags.extend((0..12).map(|_| value(&mut state) & 0xFF));
    for flags in flags {
        let seed = value(&mut state);
        let mut after = Vec::new();
        for gba in [&mut stand_in, &mut dump] {
            // The same memory and registers on both, all but what runs on its own.
            fill([gba], 0x0200_0000, 0x4_0000, seed);
            fill([gba], 0x0300_0000, 0x7E00, seed ^ 1);
            fill([gba], 0x0500_0000, 0x400, seed ^ 2);
            fill([gba], 0x0600_0000, 0x1_8000, seed ^ 3);
            fill([gba], 0x0700_0000, 0x400, seed ^ 4);
            gba.system.write16(0x0400_0084, 0x80, Access::NONSEQ);
            for at in (0x0400_0008..0x0400_0056)
                .chain(0x0400_0060..0x0400_00A8)
                .step_by(2)
            {
                gba.system.write16(at, (seed ^ at) as u16, Access::NONSEQ);
            }
            for at in (0x0400_0110..0x0400_0160).step_by(2) {
                gba.system
                    .write16(at, (seed ^ at) as u16 & 0x7FFF, Access::NONSEQ);
            }
            for at in [0x0400_0200, 0x0400_0204] {
                gba.system.write16(at, seed as u16 & 0x3FFF, Access::NONSEQ);
            }
            let regs = [flags, seed, seed.rotate_left(8), seed.rotate_left(16)];
            // What it leaves in r0 and r1 is of no use to a game.
            let (cycles, [_, _, r3]) = call_at(gba, 0x0300_7E00, 0x01, regs);
            let result = (cycles, r3);
            let mut seen: Vec<u32> = Vec::new();
            for (from, len) in [
                (0x0200_0000, 0x4_0000),
                (0x0300_0000, 0x7E00),
                (0x0500_0000, 0x400),
                (0x0600_0000, 0x1_8000),
                (0x0700_0000, 0x400),
            ] {
                seen.push((0..len).step_by(4).fold(0, |hash: u32, i| {
                    hash.rotate_left(5) ^ gba.system.read32(from + i, Access::NONSEQ)
                }));
            }
            // The registers, but VCOUNT and DISPSTAT, and the timers' counts, which run on.
            for at in (0x0400_0000..0x0400_0300).step_by(2) {
                if !matches!(at & 0x3FF, 0x04 | 0x06 | 0x100 | 0x104 | 0x108 | 0x10C) {
                    seen.push(gba.system.read16(at, Access::NONSEQ) as u32);
                }
            }
            after.push((result, seen));
        }
        let [(ours, our_seen), (theirs, their_seen)] = &after[..] else {
            unreachable!()
        };
        assert_eq!(
            ours, theirs,
            "RegisterRamReset {flags:#x}: cycles, r3"
        );
        for (i, (a, b)) in our_seen.iter().zip(their_seen).enumerate() {
            assert_eq!(a, b, "RegisterRamReset {flags:#x}: item {i}");
        }
    }
}

/// Every mode's registers the CPU holds, as `(mode, r13, r14, spsr)`, with the current ones.
fn banks(gba: &Gba) -> Vec<u32> {
    let mut seen = gba.cpu.r[..15].to_vec();
    seen.push(gba.cpu.cpsr);
    for mode in [0x13, 0x12, 0x1F] {
        let mut cpu = gba.cpu.clone();
        cpu.set_cpsr(mode);
        seen.extend([
            cpu.r[13],
            cpu.r[14],
            if mode == 0x1F { 0 } else { cpu.spsr() },
        ]);
    }
    seen
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn soft_reset_does_what_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    for to_ram in [0u8, 1, 0x80] {
        let mut after = Vec::new();
        for gba in [&mut stand_in, &mut dump] {
            fill([gba], 0x0300_7E00, 0x1FA, 7);
            gba.system.write8(0x0300_7FFA, to_ram, Access::NONSEQ);
            let at = 0x0300_7000;
            gba.system.write32(at, 0xEF00_0000, Access::NONSEQ);
            gba.cpu.set_cpsr(0xDF);
            gba.cpu.r[..13].copy_from_slice(&[0x1111_1111; 13]);
            gba.cpu.r[13] = 0x0300_7E80;
            gba.cpu.r[15] = at;
            gba.cpu.flush(&mut gba.system);
            gba.system.halted = false;
            let entry = if to_ram != 0 {
                0x0200_0000
            } else {
                0x0800_0000
            };
            let start = gba.system.now;
            let mut done = None;
            for _ in 0..100_000 {
                gba.cpu.step(&mut gba.system);
                let real = gba.real_bios;
                if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
                    bios::call(&mut gba.cpu, &mut gba.system, comment);
                }
                if gba.cpu.r[15] == entry + 8 {
                    done = Some(gba.system.now - start);
                    break;
                }
            }
            let cycles = done.expect("SoftReset never got to the game");
            let memory: Vec<u32> = (0x0300_7E00..0x0300_8000)
                .step_by(4)
                .map(|at| gba.system.read32(at, Access::NONSEQ))
                .collect();
            after.push((cycles, banks(gba), memory));
        }
        assert_eq!(after[0], after[1], "SoftReset with {to_ram:#x}");
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn sound_bias_does_what_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0xB1A5_0000_0000_0077;
    let mut cases: Vec<(u32, u16)> = [0, 1, 0x1FF, 0x200, 0x201, 0x3FF]
        .iter()
        .flat_map(|&level| [(0, level), (1, level)])
        .collect();
    cases.extend((0..20).map(|_| (value(&mut state), value(&mut state) as u16)));
    for (r0, bias) in cases {
        let mut after = Vec::new();
        for gba in [&mut stand_in, &mut dump] {
            gba.system.write16(0x0400_0088, bias, Access::NONSEQ);
            let result = call(gba, 0x19, [r0, 0x1234, 0x5678, 0x9ABC]);
            after.push((result, gba.system.read16(0x0400_0088, Access::NONSEQ)));
        }
        assert_eq!(after[0], after[1], "SoundBias {r0:#x} from {bias:#x}");
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn midi_key_to_freq_does_what_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let mut state = 0x31D1_0000_0000_0033;
    let wave = 0x0200_0100;
    for i in 0..400u32 {
        // A negative key has the BIOS read its own code and data as notes, which only the
        // dump has.
        let key = match i {
            0..=181 => i,
            _ => value(&mut state) & 0x7FFF_FFFF,
        };
        let fine = if i % 3 == 0 {
            0
        } else {
            value(&mut state) & 0xFF
        };
        let rate = value(&mut state);
        let mut after = Vec::new();
        for gba in [&mut stand_in, &mut dump] {
            gba.system.write32(wave + 4, rate, Access::NONSEQ);
            after.push(call(gba, 0x1F, [wave, key, fine, 0]));
        }
        assert_eq!(
            after[0], after[1],
            "MidiKey2Freq {key} {fine:#x} at {rate:#x}"
        );
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn get_bios_checksum_does_what_the_bios_does() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    let regs = [0x1234, 0x5678, 0x9ABC, 0xDEF0];
    assert_eq!(call(&mut stand_in, 0x0D, regs), call(&mut dump, 0x0D, regs));
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_halts_take_what_the_bios_takes() {
    let Some((mut dump, mut stand_in)) = machines() else {
        return;
    };
    // An interrupt handler that acknowledges what came and adds it to the BIOS's flags.
    let handler = [
        0xE3A0_0301, // mov r0, #0x04000000
        0xE280_0C02, // add r0, r0, #0x200
        0xE1D0_10B2, // ldrh r1, [r0, #2]
        0xE1C0_10B2, // strh r1, [r0, #2]
        0xE240_3F82, // sub r3, r0, #0x208
        0xE1D3_20B0, // ldrh r2, [r3]
        0xE182_2001, // orr r2, r2, r1
        0xE1C3_20B0, // strh r2, [r3]
        0xE12F_FF1E, // bx lr
    ];
    let calls = [
        (0x02, [1, 2, 0x1234]),
        (0x27, [1, 2, 0]),
        (0x04, [0, 1 << 3, 0]),
        (0x04, [1, 1 << 3, 0]),
        (0x04, [1, 1 << 5, 0]),
        (0x05, [7, 7, 7]),
    ];
    for (number, [r0, r1, r2]) in calls {
        // Timer 0's interrupt every `wait` cycles, or at first already there; the V-blank's comes too.
        for (wait, flags) in (1..160).map(|wait| (400 + wait, 0)).chain([(3000, 0), (3000, 8), (3000, 9), (0, 0)]) {
            let mut after = Vec::new();
            for gba in [&mut stand_in, &mut dump] {
                for (i, word) in handler.iter().enumerate() {
                    gba.system
                        .write32(0x0300_6000 + 4 * i as u32, *word, Access::NONSEQ);
                }
                gba.system.write32(0x0300_7FFC, 0x0300_6000, Access::NONSEQ);
                for (at, value) in [(0x102, 0), (0x202, 0xFFFF), (0x200, 1 << 3 | 1), (0x004, 8)] {
                    gba.system.write16(0x0400_0000 + at, value, Access::NONSEQ);
                }
                gba.system.write16(0x0300_7FF8, flags, Access::NONSEQ);
                after.push(halts(gba, number, [r0, r1, r2, 3], wait));
            }
            assert_eq!(
                after[0], after[1],
                "SWI {number:#x} r0 {r0} r1 {r1} waiting {wait} flags {flags}"
            );
        }
    }
}

/// Calls SWI `number` as a game does, interrupts on, with timer 0 going off every `wait` cycles
/// (or, for 0, once before the call with IME off): when it halts, and is back, for up to two
/// frames, and r0, r1 and r3 then.
fn halts(gba: &mut Gba, number: u32, regs: [u32; 4], wait: u16) -> (Vec<u64>, [u32; 3]) {
    let at = 0x0300_7000;
    gba.system
        .write32(at, 0xEF00_0000 | number << 16, Access::NONSEQ);
    gba.system.write32(at + 4, 0xEAFF_FFFE, Access::NONSEQ);
    gba.cpu.set_cpsr(0x1F);
    gba.cpu.r[..4].copy_from_slice(&regs);
    gba.cpu.r[13] = 0x0300_7F00;
    gba.cpu.r[15] = at;
    gba.cpu.flush(&mut gba.system);
    gba.system.halted = false;
    gba.system.write16(0x0400_0208, 0, Access::NONSEQ);
    to_line_0(gba, 0);
    let reload = 0u16.wrapping_sub(wait.max(8));
    gba.system.write16(0x0400_0100, reload, Access::NONSEQ);
    gba.system.write16(0x0400_0102, 0xC0, Access::NONSEQ);
    if wait == 0 {
        gba.system.tick(8);
        gba.system.write16(0x0400_0102, 0, Access::NONSEQ);
        gba.system.tick(16);
    } else {
        gba.system.write16(0x0400_0202, 0xFFFF, Access::NONSEQ);
        gba.system.write16(0x0400_0208, 1, Access::NONSEQ);
    }
    let start = gba.system.now;
    let mut seen = Vec::new();
    let mut halted = false;
    while gba.system.now - start < 2 * CYCLES_PER_FRAME as u64 {
        if gba.system.halted != halted {
            halted = !halted;
            if halted {
                seen.push(gba.system.now - start);
            }
        }
        step(gba);
        if gba.cpu.mode() == 0x1F && gba.cpu.r[15] == at + 12 {
            seen.push(gba.system.now - start);
            break;
        }
    }
    gba.system.write16(0x0400_0208, 0, Access::NONSEQ);
    let r = &gba.cpu.r;
    (seen, [r[0], r[1], r[3]])
}

/// One instruction, or what comes before it.
fn step(gba: &mut Gba) {
    let system = &mut gba.system;
    if system.dma_ready_to_fetch() {
        system.run_dmas();
    }
    if system.halted {
        if !system.irq_waiting() {
            system.skip_to_event();
            return;
        }
        system.wake();
    }
    if system.ime && system.irq_ready() {
        gba.cpu.interrupt(system);
    }
    gba.cpu.step(system);
    let real = gba.real_bios;
    if let Some(comment) = gba.cpu.take_swi().filter(|_| !real) {
        bios::call(&mut gba.cpu, &mut gba.system, comment);
    }
}

/// The start-up both go through ends at the same moment, whenever in a frame HardReset came,
/// and leaves the same registers and memory, whatever was in them.
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn hard_reset_does_what_the_bios_does() {
    let Some((dump, stand_in)) = machines() else {
        return;
    };
    use crate::Buttons;
    let skip = Buttons { start: true, select: true, ..Default::default() };
    let frame = CYCLES_PER_FRAME as u64;
    // Around where in a frame the start-up comes to take one more, and elsewhere.
    let waits = [0, 100_000, 278_837, 278_838, 280_000];
    // `keys` are those held from each V-blank after it.
    let after = |gba: &Gba, wait: u64, keys: &dyn Fn(u64) -> Buttons| {
        let mut gba = gba.clone();
        gba.system.write16(0x0400_0208, 0, Access::NONSEQ);
        for (at, len) in [
            (0x0200_0000, 0x4_0000),
            (0x0300_0000, 0x8000),
            (0x0500_0000, 0x400),
            (0x0600_0000, 0x1_8000),
            (0x0700_0000, 0x400),
        ] {
            fill([&mut gba], at, len, 7);
        }
        gba.system.write16(0x0400_0084, 0x80, Access::NONSEQ);
        for at in (0x08..0x58).chain(0x60..0x84).chain(0x88..0xA8).step_by(2) {
            gba.system.write16(0x0400_0000 + at, 0x1397, Access::NONSEQ);
        }
        for (at, value) in [
            (0x04, 0),
            (0x100, 0x1111),
            (0x102, 0xC0),
            (0x10E, 0x80),
            (0x128, 0x2003),
            (0x132, 0x4003),
            (0x134, 0x8000),
            (0x200, 0x1234),
            (0x204, 0x4317),
        ] {
            gba.system.write16(0x0400_0000 + at, value, Access::NONSEQ);
        }
        while gba.system.since_vblank() > 1000 {
            gba.system.idle();
        }
        while gba.system.since_vblank() < wait {
            gba.system.idle();
        }
        let at = 0x0300_7000;
        gba.system.write32(at, 0xEF26_0000, Access::NONSEQ);
        gba.cpu.set_cpsr(0xDF);
        gba.cpu.r[..13].copy_from_slice(&[0x1111_1111; 13]);
        gba.cpu.r[15] = at;
        gba.cpu.flush(&mut gba.system);
        gba.system.halted = false;
        let start = gba.system.now;
        let mut vblanks = 0;
        gba.set_buttons(keys(0));
        gba.system.frame_done = false;
        while gba.cpu.r[15] != 0x0800_0008 {
            assert!(gba.system.now - start < 340 * frame, "HardReset never got to the game");
            step(&mut gba);
            if std::mem::take(&mut gba.system.frame_done) {
                vblanks += 1;
                gba.set_buttons(keys(vblanks));
            }
        }
        let cycles = gba.system.now - start;
        let mut seen = banks(&gba);
        seen.push(gba.system.irq_flags as u32);
        // Where the logo's sound stopped timer 0 is left out.
        let registers = (0..0x400).step_by(2).filter(|&at| at != 0x100);
        seen.extend(registers.map(|at| gba.system.io_for_test(at) as u32));
        for (at, len) in [
            (0x0200_0000, 0x4_0000),
            (0x0300_0000, 0x8000),
            (0x0500_0000, 0x400),
            (0x0600_0000, 0x1_8000),
            (0x0700_0000, 0x400),
        ] {
            seen.extend((at..at + len).step_by(4).map(|at| gba.system.read_word(at)));
        }
        (cycles, seen)
    };
    for wait in waits {
        let none = |_| Buttons::default();
        let (ours, theirs) = (after(&stand_in, wait, &none), after(&dump, wait, &none));
        assert_eq!(ours.0, theirs.0, "HardReset {wait} cycles into a frame: cycles");
        for (i, (a, b)) in ours.1.iter().zip(&theirs.1).enumerate() {
            assert_eq!(a, b, "HardReset {wait} cycles into a frame: item {i}");
        }
    }
    // Start and Select held in frame `held`, then A from frame `from`: they have the cartridge
    // wait for A only at the right time, and with no other button.
    let a = Buttons { a: true, ..Default::default() };
    for (held, with, from) in [
        (71, skip, 230),
        (72, skip, 100),
        (150, skip, 219),
        (151, skip, 230),
        (100, skip, 240),
        (100, Buttons { r: true, ..skip }, 240),
        (100, Buttons { a: true, ..skip }, 240),
    ] {
        let keys = |vblank: u64| match vblank {
            _ if vblank == held => with,
            _ if vblank >= from => a,
            _ => Buttons::default(),
        };
        let (ours, theirs) = (after(&stand_in, 100, &keys), after(&dump, 100, &keys));
        assert_eq!(ours.0, theirs.0, "held at {held}, A from {from}: cycles");
        for (i, (a, b)) in ours.1.iter().zip(&theirs.1).enumerate() {
            assert_eq!(a, b, "held at {held}, A from {from}: item {i}");
        }
    }
}

/// A game started without the dump finds everything as the dump leaves it at its first
/// instruction, down to the clock.
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn the_game_starts_as_the_bios_starts_it() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.test-data/");
    let Ok(dump) = std::fs::read(format!("{root}gba_bios.bin")) else {
        eprintln!("no .test-data/gba_bios.bin: the start was not checked against one");
        return;
    };
    // TM0's count, left over from the jingle, comes out one higher with some ROMs.
    let rom = std::fs::read(format!("{root}tonc/prio_demo.gba"))
        .expect("needs .test-data; run tools/fetch-test-data.sh");
    let mut stand_in = Gba::new(rom.clone(), None, 48_000);
    let mut dump = Gba::new(rom, crate::Bios::new(&dump), 48_000);
    let start = stand_in.system.now;
    while dump.system.now < start - 2000 {
        step(&mut dump);
        dump.system.frame_done = false;
    }
    // The way out has neither interrupts nor halts, so goes by an instruction at a time.
    while dump.cpu.r[15] >> 24 != 8 {
        assert!(dump.system.now <= start, "the BIOS takes longer");
        dump.cpu.step(&mut dump.system);
    }
    let mut seen = [&mut stand_in, &mut dump].map(|gba| {
        let (cpu, system) = (&gba.cpu, &mut gba.system);
        let clock = (system.now, system.ppu.vcount, system.since_vblank());
        let cpu = (cpu.r, cpu.cpsr, cpu.pipe);
        let registers: Vec<(u32, u16)> = (0..0x400)
            .step_by(2)
            .map(|at| (at, system.read_half(0x0400_0000 + at)))
            .collect();
        let ppu = &system.ppu;
        let video = [&ppu.palette[..], &ppu.vram[..], &ppu.oam[..], &ppu.frame[..]].concat();
        (clock, cpu, registers, video, [system.ewram(), system.iwram()].concat())
    });
    let [ours, theirs] = &mut seen;
    assert_eq!((ours.0, ours.1), (theirs.0, theirs.1), "clock, CPU");
    let apart: Vec<_> = ours.2.iter().zip(&theirs.2).filter(|(a, b)| a != b).collect();
    assert!(apart.is_empty(), "registers: {apart:x?}");
    assert!(ours.3 == theirs.3, "palette, VRAM, OAM or picture");
    assert!(ours.4 == theirs.4, "work RAM");
}
