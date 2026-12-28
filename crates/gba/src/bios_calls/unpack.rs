//! The unpackers that make bytes: LZ77 (0x11, 0x12), run length (0x14, 0x15) and the filters that
//! undo differences (0x16 to 0x18). Each comes in a kind that stores bytes and one for the video
//! memory, which takes no lone bytes, that gathers them in pairs.

use super::{Job, Run, START, refused};
use crate::bios::THUMB_RETURN;

// How a call stores what it makes: a byte at a time, two gathered in a halfword, or halfwords that
// come whole.
pub(super) const BYTES: u8 = 0;
pub(super) const PAIRS: u8 = 1;
pub(super) const HALVES: u8 = 2;

// The values these calls keep; r0 and r1 move on over what is read and written.
const SOURCE: usize = 0;
const DEST: usize = 1;
const R3: usize = 3;
/// Bytes still to make, below 0 once a run or a copy has gone past the size.
const LEFT: usize = 4;
/// The first of a pair, waiting for the second, and whether there is one.
const PENDING: usize = 5;
const ODD: usize = 6;
/// Bytes left of a copy or a run, how far back the one is from, and the other's value.
const COUNT: usize = 7;
const BACK: usize = 8;
const VALUE: usize = 9;
/// LZ77's flags, the next one on top of the low byte, and how many are left.
const FLAGS: usize = 10;
const TOKENS: usize = 11;

/// What the BIOS spends on getting under way and out again.
struct Frame {
    /// Up to the header's read, of any of the next three.
    header: u64,
    setup: u64,
    empty: u64,
    refused: u64,
    end: u64,
}

/// When nothing more is left to do.
const NONE_LEFT: u64 = 4;

/// Reads the header at `from` and has the source move past it. False when there is nothing to do,
/// or the BIOS won't: then the time up to the return is spent.
fn open(run: &mut Run, v: &mut [u32], from: u32, frame: &Frame) -> bool {
    run.spend(frame.header);
    let size = run.read32(from) >> 8;
    let refused = refused(v[SOURCE], size);
    v[SOURCE] = v[SOURCE].wrapping_add(4);
    v[LEFT] = size;
    let (going, cycles) = match (size, refused) {
        (0, _) => (false, frame.empty + frame.end),
        (_, true) => (false, frame.refused + frame.end),
        _ => (true, frame.setup),
    };
    run.spend(cycles - frame.header);
    going
}

fn none_left(v: &[u32]) -> bool {
    v[LEFT] as i32 <= 0
}

/// The source's next byte.
#[inline(always)]
fn next(run: &mut Run, v: &mut [u32]) -> u32 {
    let byte = run.read8(v[SOURCE]);
    v[SOURCE] = v[SOURCE].wrapping_add(1);
    byte
}

/// Stores a byte (or halfword) that was made, or keeps it as the first of a pair; whether anything
/// went to memory.
#[inline(always)]
fn put<const TO: u8>(run: &mut Run, v: &mut [u32], value: u32) -> bool {
    let to = v[DEST];
    if TO == BYTES {
        run.write8(to, value);
        v[DEST] = to.wrapping_add(1);
        return true;
    }
    if TO == PAIRS && v[ODD] == 0 {
        v[PENDING] = value & 0xFF;
        v[ODD] = 1;
        return false;
    }
    let half = if TO == PAIRS { v[PENDING] | (value & 0xFF) << 8 } else { value };
    run.write16(to, half);
    v[DEST] = to.wrapping_add(2);
    [v[PENDING], v[ODD]] = [0, 0];
    true
}

// LZ77's phases, and run length's; any other looks for the next block or run.
const NEXT: u32 = 1;
const TOKEN: u32 = 2;
const COPY: u32 = 3;
const RAW: u32 = 4;
const SAME: u32 = 5;

pub(super) fn lz77<const TO: u8>(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let frame = match TO {
        BYTES => Frame { header: 6, setup: 22, empty: 22, refused: 24, end: 9 },
        _ => Frame { header: 11, setup: 28, empty: 28, refused: 30, end: 13 },
    };
    let v = &mut job.v;
    // r3 is where the kind that gathers pairs keeps the first.
    let ended = |v: &[u32]| {
        let r3 = if TO == PAIRS { v[PENDING] } else { v[R3] };
        Some([v[SOURCE], v[DEST], r3])
    };
    match job.phase {
        COPY => {
            let byte = if TO == PAIRS {
                // From memory, where a byte still pending isn't yet.
                // Which half of a halfword is wanted goes by the place counted from the one being
                // made: from an odd address, LDRH has nothing where the second should be.
                let from = v[ODD].wrapping_sub(v[BACK]);
                run.read16(v[DEST].wrapping_add(from & !1)) >> ((from & 1) * 8)
            } else {
                run.read8(v[DEST].wrapping_sub(v[BACK]))
            };
            run.spend(if TO == PAIRS { 10 } else { 2 });
            put::<TO>(run, v, byte);
            v[LEFT] = v[LEFT].wrapping_sub(1);
            v[COUNT] = v[COUNT].saturating_sub(1);
            let last = v[COUNT] == 0;
            run.spend(match (TO, last) {
                (PAIRS, false) => 11,
                (PAIRS, true) => 8,
                (_, false) => 5,
                (_, true) => 7,
            });
            if last {
                // What the console has counted its bytes down to.
                v[R3] = 0;
                job.phase = token_done(run, v);
            }
        }
        TOKEN => {
            let copies = v[FLAGS] & 0x80 != 0;
            v[FLAGS] <<= 1;
            if copies {
                // The first byte is read once for the length and once for the distance.
                run.spend(7);
                v[COUNT] = 3 + (run.read8(v[SOURCE]) >> 4);
                run.spend(4);
                let high = next(run, v) & 15;
                run.spend(4);
                v[BACK] = (high << 8 | next(run, v)) + 1;
                run.spend(if TO == PAIRS { 13 } else { 5 });
                job.phase = COPY;
            } else {
                run.spend(5);
                let byte = next(run, v);
                run.spend(if TO == PAIRS { 6 } else { 2 });
                put::<TO>(run, v, byte);
                run.spend(9);
                v[LEFT] = v[LEFT].wrapping_sub(1);
                job.phase = token_done(run, v);
            }
        }
        START => {
            [v[PENDING], v[ODD]] = [0, 0];
            let header = v[SOURCE];
            if !open(run, v, header, &frame) {
                return ended(v);
            }
            job.phase = NEXT;
        }
        _ => {
            if none_left(v) {
                run.spend(NONE_LEFT + frame.end);
                return ended(v);
            }
            run.spend(3);
            v[FLAGS] = next(run, v);
            v[TOKENS] = 8;
            run.spend(2);
            job.phase = TOKEN;
        }
    }
    None
}

/// After one of LZ77's tokens: the phase that comes next.
#[inline(always)]
fn token_done(run: &mut Run, v: &mut [u32]) -> u32 {
    if none_left(v) {
        run.spend(1);
        return NEXT;
    }
    v[TOKENS] = v[TOKENS].saturating_sub(1);
    if v[TOKENS] == 0 {
        run.spend(4);
        return NEXT;
    }
    TOKEN
}

pub(super) fn run_length<const TO: u8>(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let frame = match TO {
        BYTES => Frame { header: 7, setup: 29, empty: 29, refused: 31, end: 12 },
        _ => Frame { header: 9, setup: 32, empty: 31, refused: 33, end: 13 },
    };
    let v = &mut job.v;
    match job.phase {
        RAW | SAME => {
            let raw = job.phase == RAW;
            run.spend(1);
            let value = if raw { next(run, v) } else { v[VALUE] };
            // Up to the store, and from there on.
            let (before, after) = match (TO, raw) {
                (BYTES, true) => (2, 6),
                (BYTES, false) => (0, 5),
                _ => (9, 5),
            };
            run.spend(before);
            let stored = put::<TO>(run, v, value);
            v[LEFT] = v[LEFT].wrapping_sub(1);
            v[COUNT] = v[COUNT].saturating_sub(1);
            let last = v[COUNT] == 0;
            run.spend(after + (TO == PAIRS && stored) as u64 + last as u64);
            if last {
                job.phase = NEXT;
            }
        }
        START => {
            [v[PENDING], v[ODD]] = [0, 0];
            let header = v[SOURCE] & !3;
            if !open(run, v, header, &frame) {
                return Some([v[SOURCE], v[DEST], THUMB_RETURN]);
            }
            job.phase = NEXT;
        }
        _ => {
            if none_left(v) {
                run.spend(NONE_LEFT + frame.end);
                return Some([v[SOURCE], v[DEST], THUMB_RETURN]);
            }
            run.spend(3);
            let flag = next(run, v);
            if flag & 0x80 != 0 {
                v[COUNT] = 3 + (flag & 0x7F);
                run.spend(if TO == PAIRS { 19 } else { 11 });
                v[VALUE] = next(run, v);
                run.spend(if TO == PAIRS { 4 } else { 2 });
                job.phase = SAME;
            } else {
                v[COUNT] = 1 + flag;
                run.spend(if TO == PAIRS { 16 } else { 8 });
                job.phase = RAW;
            }
        }
    }
    None
}

/// Undoes a filter that left each byte, or halfword, as its difference from the last.
pub(super) fn diff<const TO: u8>(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    // Of the pairs' set-up of 34, what comes after the first byte's read is spent there.
    let frame = match TO {
        PAIRS => Frame { header: 7, setup: 31, empty: 29, refused: 31, end: 12 },
        _ => Frame { header: 4, setup: 25, empty: 25, refused: 27, end: 9 },
    };
    let size = if TO == HALVES { 2 } else { 1 };
    let v = &mut job.v;
    let read = |run: &mut Run, v: &mut [u32]| {
        if TO != HALVES {
            return next(run, v);
        }
        let half = run.read16(v[SOURCE]);
        v[SOURCE] = v[SOURCE].wrapping_add(2);
        half
    };
    if job.phase == START {
        [v[PENDING], v[ODD]] = [0, 0];
        v[R3] = THUMB_RETURN;
        let header = v[SOURCE] & !3;
        if !open(run, v, header, &frame) {
            return Some([v[SOURCE], v[DEST], v[R3]]);
        }
        // The first comes as it is.
        run.spend(if TO == PAIRS { 0 } else { 1 });
        let first = read(run, v);
        v[VALUE] = first;
        run.spend(3);
        put::<TO>(run, v, first);
        run.spend(if TO == PAIRS { 0 } else { 1 });
        job.phase = NEXT;
    } else if none_left(v) {
        run.spend(NONE_LEFT + frame.end);
        return Some([v[SOURCE], v[DEST], v[R3]]);
    } else {
        run.spend(3);
        let difference = read(run, v);
        if TO == HALVES {
            v[R3] = difference;
        }
        let sum = difference.wrapping_add(v[VALUE]);
        v[VALUE] = sum;
        run.spend(if TO == PAIRS { 12 } else { 4 });
        let stored = put::<TO>(run, v, sum);
        run.spend(match (TO, stored) {
            (PAIRS, true) => 5,
            (PAIRS, false) => 1,
            _ => 4,
        });
    }
    v[LEFT] = v[LEFT].wrapping_sub(size);
    None
}
