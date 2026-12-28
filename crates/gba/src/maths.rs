//! The BIOS's arithmetic: what each call gives in r0, r1 and r3, and how many cycles of its own it
//! takes. None goes to memory. The time depends on the numbers, as the console divides by shifting
//! and subtracting, and its multiplier ends early on small ones.

use crate::bios::THUMB_RETURN;
use crate::cpu::multiply;

/// A call's r0, r1 and r3, and its cycles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub r: [u32; 3],
    pub cycles: u64,
}

/// What a signed multiplication by `value` takes the multiplier.
fn m(value: u32) -> u64 {
    multiply::cycles(value, true) as u64
}

/// The time to divide `n` by `d`, which isn't 0. The console first doubles the divisor up to half
/// the number, then takes it off and halves it as many times: 5 cycles for a doubling below that
/// half, and 8 for each way back, one more doubling being made if it comes out even.
fn division(n: u32, d: u32) -> u64 {
    let half = n / 2;
    // Doublings that bring the divisor's top bit to the half's, and one more if still short.
    let mut below = d.leading_zeros().saturating_sub(half.leading_zeros());
    if d << below < half {
        below += 1;
    }
    let all = below + (d << below == half) as u32;
    22 + 5 * below as u64 + 8 * all as u64
}

/// Div (0x06). The console never comes back from a division by 0: this gives what it had so far.
pub fn div(n: u32, d: u32) -> Answer {
    let (n, d) = (n as i32, d as i32);
    if d == 0 {
        let sign = if n < 0 { u32::MAX } else { 1 };
        return Answer {
            r: [sign, n as u32, 1],
            cycles: 5,
        };
    }
    let quotient = n.wrapping_div(d);
    Answer {
        r: [quotient as u32, n.wrapping_rem(d) as u32, quotient.unsigned_abs()],
        cycles: division(n.unsigned_abs(), d.unsigned_abs()),
    }
}

/// DivArm (0x07): Div with its operands the other way round.
pub fn div_arm(d: u32, n: u32) -> Answer {
    let Answer { r, cycles } = div(n, d);
    Answer { r, cycles: cycles + 3 }
}

/// Sqrt (0x08), by Newton's steps down from a power of two above the root. The last step, which
/// gets no lower, is what r1 and r3 are left from.
pub fn sqrt(x: u32) -> Answer {
    let (mut guess, mut rest) = (1u32, x);
    let mut cycles = 15;
    while rest > guess {
        rest /= 2;
        guess *= 2;
        cycles += 6;
    }
    loop {
        // 0 comes to a guess of 0, and the console's division of 0 by that gives 1.
        let quotient = x.checked_div(guess).unwrap_or(1);
        let by = guess.max(1);
        let next = guess.wrapping_add(quotient) / 2;
        // 5 cycles less than a Div's, which has signs to see to.
        cycles += division(x, by) - 5;
        if next >= guess {
            return Answer {
                r: [guess, next, quotient],
                cycles,
            };
        }
        guess = next;
        cycles += 2;
    }
}

/// The polynomial's coefficients, from the highest power down.
const ARC_TAN: [u32; 8] = [0xA9, 0x390, 0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9];

/// ArcTan (0x09) of a tangent with 14 bits of fraction, 0x4000 being a right angle.
pub fn arc_tan(x: u32) -> Answer {
    let shifted = |a: u32, b: u32| ((a.wrapping_mul(b) as i32) >> 14) as u32;
    let a = shifted(x, x).wrapping_neg();
    let mut cycles = 36 + 2 * m(x);
    let mut b = ARC_TAN[0];
    for next in &ARC_TAN[1..] {
        cycles += m(b);
        b = shifted(b, a).wrapping_add(*next);
    }
    Answer {
        r: [((x.wrapping_mul(b) as i32) >> 16) as u32, a, b],
        cycles,
    }
}

/// ArcTan2 (0x0A): the angle of (x, y) from the x axis, 0x10000 for a whole turn. The smaller side
/// over the larger gives the angle from the nearest axis.
pub fn arc_tan2(x: u32, y: u32) -> Answer {
    let (right, up) = (x as i32, y as i32);
    let on_axis = |angle: u32, cycles: u64| Answer {
        r: [angle, y, THUMB_RETURN],
        cycles,
    };
    match (right, up) {
        (0.., 0) => return on_axis(0, 26),
        (_, 0) => return on_axis(0x8000, 29),
        (0, 1..) => return on_axis(0x4000, 31),
        (0, _) => return on_axis(0xC000, 33),
        _ => {}
    }
    // The axis, whether it is an upright one, from which the angle is taken, and the cycles.
    let (axis, upright, cycles) = match (right > 0, up > 0) {
        (true, true) if right >= up => (0, false, 62),
        (true, true) => (0x4000, true, 64),
        (false, true) if right.wrapping_neg() < up => (0x4000, true, 66),
        (false, true) => (0x8000, false, 65),
        (false, false) if right.wrapping_neg() > up.wrapping_neg() => (0x8000, false, 67),
        (false, false) => (0xC000, true, 65),
        (true, false) if right < up.wrapping_neg() => (0xC000, true, 69),
        (true, false) => (0x1_0000u32, false, 65),
    };
    let ratio = if upright { div(x << 14, y) } else { div(y << 14, x) };
    let from_axis = arc_tan(ratio.r[0]);
    let angle = if upright {
        axis.wrapping_sub(from_axis.r[0])
    } else {
        axis.wrapping_add(from_axis.r[0])
    };
    Answer {
        r: [angle, from_axis.r[1], THUMB_RETURN],
        cycles: cycles + ratio.cycles + from_axis.cycles,
    }
}

/// GetBiosChecksum (0x0D): the console's own sum, which a few games look at.
pub fn checksum() -> Answer {
    Answer {
        r: [0xBAAE_187F, 1, 0x4000],
        cycles: 40_963,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neg(value: u32) -> u32 {
        value.wrapping_neg()
    }

    /// `division` worked out a doubling at a time.
    fn division_step_by_step(n: u32, d: u32) -> u64 {
        let (half, mut d, mut below) = (n / 2, d, 0);
        while d < half {
            d *= 2;
            below += 1;
        }
        22 + 5 * below + 8 * (below + (d == half) as u64)
    }

    /// Numbers of every size, from a fixed seed.
    fn numbers(count: usize) -> impl Iterator<Item = u32> {
        let mut x = 0x1234_5678u32;
        (0..count).map(move |i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x >> (i * 7 % 32)
        })
    }

    #[test]
    fn div_gives_quotient_remainder_and_size() {
        // GBATEK's example.
        let answer = div(neg(1234), 10);
        assert_eq!(answer.r, [neg(123), neg(4), 123]);
        // 10 doubles 6 times to get past 617.
        assert_eq!(answer.cycles, 22 + 5 * 6 + 8 * 6);
        assert_eq!(div(1234, neg(10)).r, [neg(123), 4, 123]);
        // Half of 8 is 4: 1 doubles twice, is even with it, and doubles once more.
        assert_eq!(div(8, 1).cycles, 22 + 5 * 2 + 8 * 3);
        assert_eq!(div(3, 10).cycles, 22);
        assert_eq!(div(0x8000_0000, neg(1)).r, [0x8000_0000, 0, 0x8000_0000]);
    }

    #[test]
    fn div_arm_swaps_and_takes_three_cycles_more() {
        let (one, other) = (div(1000, 7), div_arm(7, 1000));
        assert_eq!(one.r, [142, 6, 142]);
        assert_eq!((other.r, other.cycles), (one.r, one.cycles + 3));
    }

    #[test]
    fn div_by_zero_comes_back() {
        assert_eq!(div(5, 0), Answer { r: [1, 5, 1], cycles: 5 });
        assert_eq!(div(0, 0).r, [1, 0, 1]);
        assert_eq!(div(neg(5), 0).r, [u32::MAX, neg(5), 1]);
    }

    #[test]
    fn division_times_are_those_of_the_doublings() {
        for (n, d) in numbers(20_000).zip(numbers(20_011).skip(11)) {
            if d != 0 {
                assert_eq!(division(n, d), division_step_by_step(n, d), "{n} / {d}");
            }
        }
        for n in 0..64 {
            for d in 1..64 {
                assert_eq!(division(n, d), division_step_by_step(n, d), "{n} / {d}");
            }
        }
    }

    #[test]
    fn sqrt_rounds_down() {
        for x in numbers(20_000).chain(0..1000).chain([u32::MAX, 0xFFFE_0001, 0xFFFE_0000]) {
            let root = sqrt(x).r[0] as u64;
            assert!(root * root <= x as u64 && (root + 1) * (root + 1) > x as u64, "{x}");
        }
    }

    #[test]
    fn sqrt_leaves_its_last_step() {
        // 100: guesses 1, 2, 4, 8, 16 over 100, 50, 25, 12, 6; then 16 -> 11 -> 10, which stays.
        let answer = sqrt(100);
        assert_eq!(answer.r, [10, 10, 10]);
        // 50 is half: 16 and 11 and 10 double 2, 3 and 3 times below it.
        assert_eq!(answer.cycles, 15 + 6 * 4 + (17 + 26 + 2) + (17 + 39 + 2) + (17 + 39));
        // 2: the first guess is 2, then 1, whose step gives (1 + 2) / 2.
        assert_eq!(sqrt(2).r, [1, 1, 2]);
        // 0: the first guess of 1, then 0.
        assert_eq!(sqrt(0), Answer { r: [0, 0, 1], cycles: 15 + 17 + 2 + 17 });
    }

    #[test]
    fn arc_tan_of_one_is_an_eighth_of_a_turn() {
        // By hand: a = -0x4000, so that each step takes the last sum from the next coefficient.
        let b: i64 = 0xA2F9 - (0x3651 - (0x2081 - (0x16AA - (0xFB6 - (0x91C - (0x390 - 0xA9))))));
        let answer = arc_tan(0x4000);
        assert_eq!(answer.r, [((0x4000 * b) >> 16) as u32, neg(0x4000), b as u32]);
        assert_eq!(answer.r[0], 0x2000);
        // 0x4000 is two bytes long, 0xA9 one, and the sums between two each.
        assert_eq!(answer.cycles, 36 + 2 * 2 + 1 + 6 * 2);
        assert_eq!(arc_tan(0).r, [0, 0, 0xA2F9]);
    }

    #[test]
    fn arc_tan_follows_the_real_one() {
        for x in (-0x4000i32..=0x4000).step_by(97) {
            let real = (x as f64 / 16384.0).atan() * 32768.0 / std::f64::consts::PI;
            let ours = arc_tan(x as u32).r[0] as i32 as f64;
            assert!((real - ours).abs() < 5.0, "{x}: {ours}, not {real}");
        }
    }

    #[test]
    fn arc_tan2_goes_all_the_way_round() {
        for degrees in 0..360 {
            let angle = (degrees as f64).to_radians();
            let (x, y) = ((angle.cos() * 8000.0) as i32, (angle.sin() * 8000.0) as i32);
            let real = (y as f64).atan2(x as f64) * 32768.0 / std::f64::consts::PI;
            let ours = arc_tan2(x as u32, y as u32).r[0];
            let off = (ours as f64 - real).rem_euclid(65536.0);
            assert!(off < 6.0 || off > 65530.0, "{degrees} degrees: {ours:#x}, not {real}");
        }
    }

    #[test]
    fn arc_tan2_times_each_way() {
        for (x, y, angle, cycles) in [
            (5, 0, 0, 26),
            (0, 0, 0, 26),
            (neg(5), 0, 0x8000, 29),
            (0, 5, 0x4000, 31),
            (0, neg(5), 0xC000, 33),
        ] {
            let answer = arc_tan2(x, y);
            assert_eq!((answer.r, answer.cycles), ([angle, y, 0x170], cycles));
        }
        let (long, short) = (300u32, 100u32);
        for (x, y, angle, cycles) in [
            (long, short, 0u32, 62),
            (short, long, 0x4000, 64),
            (neg(short), long, 0x4000, 66),
            (neg(long), short, 0x8000, 65),
            (neg(long), neg(short), 0x8000, 67),
            (neg(short), neg(long), 0xC000, 65),
            (short, neg(long), 0xC000, 69),
            (long, neg(short), 0x1_0000, 65),
        ] {
            let answer = arc_tan2(x, y);
            let same_signs = (x as i32 > 0) == (y as i32 > 0);
            let third = if same_signs { 5461 } else { neg(5461) };
            let tan = arc_tan(third);
            let upright = angle & 0x4000 != 0;
            let want = if upright { angle.wrapping_sub(tan.r[0]) } else { angle.wrapping_add(tan.r[0]) };
            assert_eq!(answer.r, [want, tan.r[1], 0x170]);
            let divided = division_step_by_step(short << 14, long);
            assert_eq!(answer.cycles, cycles + divided + tan.cycles);
        }
    }

    #[test]
    fn no_numbers_are_too_much() {
        let odd = [0, 1, 2, 0x7FFF_FFFF, 0x8000_0000, 0x8000_0001, u32::MAX, 0xFFFF_8000, 0x4_0000];
        for a in odd {
            sqrt(a);
            arc_tan(a);
            for b in odd {
                div(a, b);
                div_arm(a, b);
                arc_tan2(a, b);
            }
        }
    }
}
