//! The unpackers that make words out of bits: BitUnPack (0x10), which widens a picture's or a
//! font's pixels, and Huffman (0x13).

use super::{Job, Run, START, refused};

// The values both keep; r0 and r1 move on over what is read and written.
const SOURCE: usize = 0;
const DEST: usize = 1;
const INFO: usize = 2;
const R3: usize = 3;
/// Bytes still to read (BitUnPack) or to make (Huffman), compared as signed.
const LEFT: usize = 4;

/// Finding that nothing is left, and returning.
const END: u64 = 4 + 15;

// The phases; any other looks for the next byte or word of the source.
const NEXT: u32 = 1;
const BITS: u32 = 2;

/// Shifts as the CPU does by a register: 32 or more leave nothing.
fn shl(value: u32, by: u32) -> u32 {
    value.checked_shl(by).unwrap_or(0)
}

fn shr(value: u32, by: u32) -> u32 {
    value.checked_shr(by).unwrap_or(0)
}

pub(super) fn bit_unpack(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    // The widths, what is added to a unit, the byte being taken apart, and how far; the place in
    // the word being made is in r3.
    const WIDTH: usize = 5;
    const NEW_WIDTH: usize = 6;
    const ADDED: usize = 7;
    const BYTE: usize = 8;
    const DONE: usize = 9;
    const WORD: usize = 10;
    const PLACE: usize = R3;
    let v = &mut job.v;
    match job.phase {
        BITS => {
            let unit = shr(v[BYTE], v[DONE]) & shl(1, v[WIDTH]).wrapping_sub(1);
            // The top bit has units of 0 added to as well.
            let kept = unit == 0 && v[ADDED] >> 31 == 0;
            let value = if kept { 0 } else { unit.wrapping_add(v[ADDED] & 0x7FFF_FFFF) };
            v[WORD] |= shl(value, v[PLACE]);
            v[PLACE] = v[PLACE].saturating_add(v[NEW_WIDTH]);
            run.spend(if kept { 15 } else { 17 });
            if v[PLACE] >= 32 {
                run.write32(v[DEST], v[WORD]);
                v[DEST] = v[DEST].wrapping_add(4);
                [v[WORD], v[PLACE]] = [0, 0];
                run.spend(1);
            }
            run.spend(7);
            // A width of 0 never gets to the end of the byte.
            v[DONE] = v[DONE].saturating_add(v[WIDTH]);
            if v[DONE] >= 8 {
                run.spend(4);
                job.phase = NEXT;
            }
        }
        START => {
            run.spend(12);
            let info = v[INFO];
            let length = run.read16(info);
            if length == 0 || refused(v[SOURCE], length) {
                run.spend(if length == 0 { 15 } else { 17 } + 15);
                return Some([v[SOURCE], v[DEST], v[R3]]);
            }
            run.spend(16);
            v[WIDTH] = run.read8(info.wrapping_add(2));
            run.spend(4);
            // Once for the offset and once for the bit above it.
            v[ADDED] = run.read32(info.wrapping_add(4));
            run.spend(3);
            run.read32(info.wrapping_add(4));
            run.spend(6);
            v[NEW_WIDTH] = run.read8(info.wrapping_add(3));
            run.spend(2);
            v[LEFT] = length;
            [v[WORD], v[PLACE]] = [0, 0];
            job.phase = NEXT;
        }
        _ => {
            if v[LEFT] as i32 <= 0 {
                run.spend(END);
                return Some([v[SOURCE], v[DEST], v[PLACE]]);
            }
            run.spend(6);
            v[BYTE] = run.read8(v[SOURCE]);
            v[SOURCE] = v[SOURCE].wrapping_add(1);
            v[LEFT] = v[LEFT].wrapping_sub(1);
            v[DONE] = 0;
            run.spend(2);
            job.phase = BITS;
        }
    }
    None
}

pub(super) fn huffman(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    // The values' width, the tree's root and the node the bits have led to, the bits, how many are
    // left of them, and the values gathered; the word they gather in is r3.
    const WIDTH: usize = 5;
    const ROOT: usize = 6;
    const NODE: usize = 7;
    const DATA: usize = 8;
    const DATA_LEFT: usize = 9;
    const GATHERED: usize = 10;
    const WORD: usize = R3;
    let v = &mut job.v;
    match job.phase {
        BITS => {
            let bit = v[DATA] >> 31;
            v[DATA] <<= 1;
            v[DATA_LEFT] = v[DATA_LEFT].saturating_sub(1);
            run.spend(5);
            // Once for whether the bit ends in a leaf, and once for where that is.
            let ends = run.read8(v[NODE]) << bit & 0x80 != 0;
            run.spend(6);
            let offset = run.read8(v[NODE]) & 0x3F;
            let child = (v[NODE] & !1).wrapping_add(offset * 2 + 2 + bit);
            if ends {
                run.spend(10);
                let value = run.read8(child);
                let width = v[WIDTH];
                v[WORD] = shr(v[WORD], width) | shl(value, 32u32.wrapping_sub(width));
                v[GATHERED] = v[GATHERED].saturating_add(1);
                v[NODE] = v[ROOT];
                run.spend(11);
                if v[GATHERED] >= (width & 7) + 4 {
                    run.write32(v[DEST], v[WORD]);
                    v[DEST] = v[DEST].wrapping_add(4);
                    v[LEFT] = v[LEFT].wrapping_sub(4);
                    v[GATHERED] = 0;
                }
                run.spend(7);
            } else {
                v[NODE] = child;
                run.spend(14);
            }
            if v[LEFT] as i32 <= 0 {
                run.spend(1);
                job.phase = NEXT;
            } else if v[DATA_LEFT] == 0 {
                run.spend(4);
                job.phase = NEXT;
            }
        }
        START => {
            // Without the size, which comes in the header, only the start is looked at.
            if refused(v[SOURCE], 0) {
                run.spend(27 + 15);
                return Some([v[SOURCE], v[DEST], v[R3]]);
            }
            let source = v[SOURCE];
            run.spend(28);
            v[WIDTH] = run.read8(source) & 15;
            run.spend(9);
            v[LEFT] = run.read32(source) >> 8;
            run.spend(3);
            let tree = source.wrapping_add(4);
            let size = run.read8(tree);
            run.spend(4);
            v[ROOT] = tree.wrapping_add(1);
            v[NODE] = v[ROOT];
            v[SOURCE] = tree.wrapping_add((size + 1) * 2);
            [v[WORD], v[GATHERED]] = [0, 0];
            job.phase = NEXT;
        }
        _ => {
            if v[LEFT] as i32 <= 0 {
                run.spend(END);
                return Some([v[SOURCE], v[DEST], v[WORD]]);
            }
            run.spend(4);
            v[DATA] = run.read32(v[SOURCE]);
            v[SOURCE] = v[SOURCE].wrapping_add(4);
            v[DATA_LEFT] = 32;
            run.spend(1);
            job.phase = BITS;
        }
    }
    None
}
