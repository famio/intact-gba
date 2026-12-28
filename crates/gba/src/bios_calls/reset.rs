//! RegisterRamReset (0x01): the registers and memories that the caller's flags name.

use super::{END, Job, Run, START};
use crate::bios::THUMB_RETURN;

/// A thing done to a register, or a range of them or of memory cleared from an address on for so
/// many bytes, all in blocks of 32.
enum Do {
    Byte(u32, u32),
    Half(u32, u32),
    Word(u32, u32),
    Clear(u32, u32),
    /// SOUNDBIAS keeps its level and loses the rest.
    KeepBias,
}
use Do::*;

const IO: u32 = 0x0400_0000;
const SOUNDBIAS: u32 = IO + 0x88;
const BLOCK: u32 = 32;

/// Things done, each with the cycles of the BIOS's own that come before it.
type Things = &'static [(u64, Do)];

/// What a flag has done, and what is done without it.
struct Part {
    bit: u32,
    with: Things,
    without: Things,
    /// The cycles to the next part without it, after those things.
    skipped: u64,
}

/// In the BIOS's order. The cycles put each write where the console's comes, counted from the one
/// before it or from the end of a range (`RANGE_OUT`).
static PARTS: [Part; 8] = [
    Part {
        bit: 7,
        with: &[
            (9, Clear(IO + 0x200, 0x20)),
            (1, Half(IO + 0x202, 0xFFFF)),
            (2, Byte(IO + 0x410, 0xFF)),
            (6, Clear(IO + 0x04, 0x20)),
            (3, Clear(IO + 0x20, 0x40)),
            (4, Clear(IO + 0xB0, 0x60)),
            (0, Word(IO + 0x130, 0)),
            // The scaled backgrounds at their own size.
            (3, Half(IO + 0x20, 0x100)),
            (3, Half(IO + 0x30, 0x100)),
            (3, Half(IO + 0x26, 0x100)),
            (3, Half(IO + 0x36, 0x100)),
        ],
        without: &[],
        skipped: 13,
    },
    Part {
        bit: 5,
        with: &[
            (0, Clear(IO + 0x110, 0x20)),
            (0, Half(IO + 0x134, 0x8000)),
            (3, Byte(IO + 0x140, 7)),
            (2, Clear(IO + 0x140, 0x20)),
        ],
        // A quirk of the console's: GBATEK's bug, by which some of SIODATA32 is always lost.
        without: &[(8, Half(IO + 0x114, 0x8000)), (3, Byte(IO + 0x120, 7))],
        skipped: 10,
    },
    Part {
        bit: 6,
        with: &[
            (8, Byte(IO + 0x84, 0)),
            (1, Byte(IO + 0x84, 0x80)),
            (1, Word(IO + 0x80, 0x880E_0000)),
            (2, KeepBias),
            // Both banks of the wave channel's memory.
            (3, Byte(IO + 0x70, 0x70)),
            (5, Clear(IO + 0x90, 0x20)),
            (0, Byte(IO + 0x70, 0)),
            (5, Clear(IO + 0x90, 0x20)),
            (2, Byte(IO + 0x84, 0)),
        ],
        without: &[],
        skipped: 4,
    },
    memory(0, &[(6, Clear(0x0200_0000, 0x4_0000))], 14),
    memory(3, &[(5, Clear(0x0600_0000, 0x1_8000))], 13),
    memory(4, &[(5, Clear(0x0700_0000, 0x400))], 13),
    memory(2, &[(5, Clear(0x0500_0000, 0x400))], 13),
    // The stacks and the BIOS's own words stay.
    memory(1, &[(7, Clear(0x0300_0000, 0x7E00))], 15),
];

const fn memory(bit: u32, with: Things, skipped: u64) -> Part {
    Part { bit, with, without: &[], skipped }
}

// The flags, which thing of a part comes next, and how much of a range is cleared. The phase is the
// part, from 1.
const FLAGS: usize = 0;
const INDEX: usize = 4;
const CLEARED: usize = 5;

/// Up to the first write, and from the last part to the return.
const SETUP: u64 = 18;
const LEAVING: u64 = 11;
/// What a range costs before its first block, besides the cycles in its part, after each, and
/// after the last.
const RANGE_IN: u64 = 53;
const EACH_BLOCK: u64 = 5;
const RANGE_OUT: u64 = 19;

pub(super) fn register_ram_reset(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    if job.phase == START {
        run.spend(SETUP);
        // The screen goes blank whatever the flags.
        run.write16(IO, 0x80);
        [v[INDEX], v[CLEARED]] = [0, 0];
        job.phase = 1;
        return None;
    }
    let Some(part) = PARTS.get((job.phase - 1) as usize) else {
        run.spend(LEAVING);
        job.phase = END;
        return Some([0, v[1], THUMB_RETURN]);
    };
    let set = v[FLAGS] >> part.bit & 1 != 0;
    let things = if set { part.with } else { part.without };
    let Some((before, thing)) = things.get(v[INDEX] as usize) else {
        if !set {
            run.spend(part.skipped);
        }
        v[INDEX] = 0;
        job.phase += 1;
        return None;
    };
    if let Clear(from, bytes) = *thing {
        if v[CLEARED] == 0 {
            run.spend(before + RANGE_IN);
        }
        run.write_burst(from.wrapping_add(v[CLEARED]), [0; (BLOCK / 4) as usize]);
        run.spend(EACH_BLOCK);
        v[CLEARED] = v[CLEARED].saturating_add(BLOCK);
        if v[CLEARED] < bytes {
            return None;
        }
        run.spend(RANGE_OUT);
        v[CLEARED] = 0;
    } else {
        run.spend(*before);
    }
    match *thing {
        Byte(addr, value) => run.write8(addr, value),
        Half(addr, value) => run.write16(addr, value),
        Word(addr, value) => run.write32(addr, value),
        KeepBias => {
            let bias = run.read16(SOUNDBIAS);
            run.spend(2);
            run.write16(SOUNDBIAS, bias & 0x3FF);
        }
        Clear(..) => {}
    }
    v[INDEX] = v[INDEX].wrapping_add(1);
    None
}
