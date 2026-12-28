//! The carry flag a multiply leaves: a bit of the partial carry its multiplier array ends with.
//!
//! The ARM7TDMI multiplies through an array of carry-save adders fed by Booth's recoding of the
//! multiplier: a first row of minus bit 0 times the multiplicand, then a row for each next two
//! bits, -2 to 2 times the multiplicand, four rows a cycle. It stops after the cycle where the
//! multiplier's bits left are all the same. Each adder takes the partial sum, the partial carry
//! and a row, and leaves a new pair whose sum is the three's; a negative row goes in as its
//! inverse, the 1 that makes it the negative coming in at its lowest bit, below anything that
//! reaches the flag. What follows models that array, as this core works it out. That the flag
//! comes from the array at all, and the hardware results to check a model against, are
//! zaydlang's research ("Solving the Mystery of ARM7TDMI Multiply Carry Flag",
//! <https://bmchtech.github.io/post/multiply>).

/// The kinds of multiply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    /// MUL and MLA, which sign-extend their operands.
    Short,
    /// SMULL and SMLAL.
    LongSigned,
    /// UMULL and UMLAL.
    LongUnsigned,
}

/// Row `i` (from 1) of the recoding: -2, -1, 0, 1 or 2 from multiplier bits 2i, 2i - 1 and
/// 2i - 2, standing for that many multiplicands at bit 2i - 1. Bit 32 is bit 31's when signed.
#[inline(always)]
fn digit(multiplier: u64, i: u32) -> i64 {
    let bits = multiplier << 2 >> (2 * i) & 7; // bits 2i, 2i - 1, 2i - 2
    (bits >> 1 & 1) as i64 + (bits & 1) as i64 - 2 * (bits >> 2 & 1) as i64
}

/// The cycles the array runs: 1 to 4, ending once the multiplier's bits above are all 0 (or,
/// signed, all 1).
#[inline(always)]
pub fn cycles(multiplier: u32, signed: bool) -> u32 {
    let mut n = 1;
    while n < 4 {
        let rest = multiplier >> (8 * n);
        if rest == 0 || signed && rest == u32::MAX >> (8 * n) {
            break;
        }
        n += 1;
    }
    n
}

/// One carry-save adder: the new partial sum and carry.
#[inline(always)]
fn add(sum: u64, carry: u64, row: u64) -> (u64, u64) {
    (
        sum ^ carry ^ row,
        (sum & carry | sum & row | carry & row) << 1,
    )
}

/// The carry flag after `multiplicand * multiplier + accumulator` (Rm, Rs and the
/// accumulator; 0 without one).
pub fn carry(flavor: Flavor, multiplicand: u32, multiplier: u32, accumulator: u64) -> bool {
    let signed = flavor != Flavor::LongUnsigned;
    let n = cycles(multiplier, signed);
    if n < 4 {
        // Bit 31 of the partial carry. Each adder moves a bit's say up by one at most, so bit
        // 31 hears nothing from below bit 31 - 4n of any row, nor the rows' tops.
        let (_, carry) = array(
            multiplicand as u64,
            multiplier as u64,
            accumulator,
            n,
            false,
        );
        carry >> 31 & 1 != 0
    } else if flavor == Flavor::Short {
        // Bit 64 of the partial carry, with the multiplicand unextended; the tests work it out
        // in full. It comes down to Rs bits 31 and 30 being 1 and 0.
        multiplier >> 30 == 2
    } else {
        // Bit 63, where the top of each row matters: see `array`.
        let extend = |value: u32| {
            if signed {
                value as i32 as i64 as u64
            } else {
                value as u64
            }
        };
        let (_, carry) = array(
            extend(multiplicand),
            extend(multiplier),
            accumulator,
            4,
            true,
        );
        carry >> 63 != 0
    }
}

/// The partial sum and carry after `n` cycles, 64 bits of them; a negative row's 1 is left
/// out. With `held`, as the top bits are worked out on the console: each row holds just its 34
/// bits, its sign inverted, and what that adds at each row's sign bit comes off the first
/// partial sum; and that takes only the accumulator's low 35 bits, the rest coming in two at
/// a time with the rows, into the partial carry.
#[inline(always)]
fn array(m: u64, r: u64, accumulator: u64, n: u32, held: bool) -> (u64, u64) {
    let row = |d: i64, shift: u32| {
        let times = m.wrapping_mul(d.unsigned_abs());
        let value = if d < 0 { !times } else { times };
        let value = if held {
            (value & ((1 << 33) - 1)) | (!value & (1 << 33))
        } else {
            value
        };
        value << shift
    };
    // The accumulator is the first partial sum, the first row the first partial carry.
    let mut sum = if held {
        (accumulator & ((1 << 35) - 1)).wrapping_sub(HELD_SIGNS)
    } else {
        accumulator
    };
    let mut carry = row(-((r & 1) as i64), 0);
    for i in 1..=4 * n {
        if held && 2 * i + 33 < 64 {
            carry = carry.wrapping_add(accumulator & (3 << (2 * i + 33)));
        }
        (sum, carry) = add(sum, carry, row(digit(r, i), 2 * i - 1));
    }
    (sum, carry)
}

/// What the held rows' inverted signs add, below bit 64: a bit at each sign, bit 33 of the
/// first row (at bit 0) and of each four cycles' rows (at bit 2i - 1).
const HELD_SIGNS: u64 = {
    let mut signs = 1 << 33;
    let mut i = 1;
    while 2 * i - 1 + 33 < 64 {
        signs += 1 << (2 * i - 1 + 33);
        i += 1;
    }
    signs
};

#[cfg(test)]
mod tests {
    use super::*;

    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// Values of the kinds that stop the array early, or not.
    fn value(state: &mut u64) -> u32 {
        let r = next(state);
        let v = (r >> 32) as u32;
        match r & 7 {
            0 => v & 0xFF,
            1 => v & 0xFFFF,
            2 => v & 0xFF_FFFF,
            3 => !(v & 0xFF),
            4 => !(v & 0xFFFF),
            5 => !(v & 0xFF_FFFF),
            6 => 0,
            _ => v,
        }
    }

    /// The whole array for MUL, wide enough for bit 64: the multiplicand goes in unextended.
    fn full_short(multiplicand: u32, multiplier: u32) -> bool {
        let (m, r) = (multiplicand as u128, multiplier as i32 as i64 as u64);
        let mut sum = 0u128;
        let mut carry = if r & 1 != 0 { !m } else { 0 };
        for i in 1..=16 {
            let d = digit(r, i);
            let times = m.wrapping_mul(d.unsigned_abs() as u128);
            let row = if d < 0 { !times } else { times };
            let shifted = row << (2 * i - 1);
            (sum, carry) = (
                sum ^ carry ^ shifted,
                (sum & carry | sum & shifted | carry & shifted) << 1,
            );
        }
        carry >> 64 & 1 != 0
    }

    #[test]
    fn a_full_mul_s_carry_is_the_array_s() {
        let mut state = 0x2545_F491_4F6C_DD1D;
        for _ in 0..100_000 {
            let (m, r) = (value(&mut state), next(&mut state) as u32 | 0x0100_0000);
            if cycles(r, true) == 4 {
                assert_eq!(
                    carry(Flavor::Short, m, r, 0),
                    full_short(m, r),
                    "{m:#x} * {r:#x}"
                );
            }
        }
    }

    #[test]
    fn the_carries_stay_as_they_were() {
        // A pin on 1.2 million flags, MUL, MLA, UMULL, UMLAL, SMULL and SMLAL each: what this
        // model gives, which is also what the published model of the hardware gives.
        let mut state = 0x9E37_79B9_7F4A_7C15;
        let mut checksum = 0u64;
        for _ in 0..200_000 {
            let (m, r, lo, hi) = (
                value(&mut state),
                value(&mut state),
                value(&mut state),
                value(&mut state),
            );
            let acc = (hi as u64) << 32 | lo as u64;
            for (flavor, acc) in [
                (Flavor::Short, 0),
                (Flavor::Short, lo as u64),
                (Flavor::LongUnsigned, 0),
                (Flavor::LongUnsigned, acc),
                (Flavor::LongSigned, 0),
                (Flavor::LongSigned, acc),
            ] {
                let c = carry(flavor, m, r, acc);
                checksum = checksum.wrapping_mul(0x100_0000_01B3) ^ c as u64;
            }
        }
        assert_eq!(checksum, 0xb78d_98af_6686_7699);
    }

    #[test]
    fn the_rows_add_up_to_the_product() {
        // The partial sum and carry the array ends with, and the negative rows' 1s, add up to
        // the answer: a check on the recoding, the rows and their tops.
        let mut state = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..100_000 {
            let (m, r, acc) = (value(&mut state), value(&mut state), next(&mut state));
            for signed in [false, true] {
                let extend = |v: u32| {
                    if signed {
                        v as i32 as i64 as u64
                    } else {
                        v as u64
                    }
                };
                let (mm, rr) = (extend(m), extend(r));
                let ones = (1..=16).fold(rr & 1, |ones, i| {
                    ones.wrapping_add(((digit(rr, i) < 0) as u64) << (2 * i - 1))
                });
                for held in [false, true] {
                    let (sum, carry) = array(mm, rr, acc, 4, held);
                    let total = sum.wrapping_add(carry).wrapping_add(ones);
                    assert_eq!(
                        total,
                        mm.wrapping_mul(rr).wrapping_add(acc),
                        "{m:#x} * {r:#x}"
                    );
                }
            }
        }
    }
}
