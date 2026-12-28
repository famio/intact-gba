//! BgAffineSet (0x0E) and ObjAffineSet (0x0F): the parameters that turn and scale backgrounds and
//! objects, an entry a step.

use super::{Job, Run, START};
use crate::cpu::multiply;

// The values both keep: r0 and r1 move on, and r2 counts down.
const SOURCE: usize = 0;
const DEST: usize = 1;
const COUNT: usize = 2;
const R3: usize = 3;

/// The phase after the start.
const ENTRIES: u32 = 1;

/// Steps of the angle in a turn, and in a quarter.
const TURN: usize = 256;
const QUARTER: usize = TURN / 4;

/// The sine of each step, with 14 bits of fraction and cut off towards 0.
static SINE: [i16; TURN] = sines();

const fn sines() -> [i16; TURN] {
    let mut table = [0; TURN];
    let mut i = 0;
    while i <= QUARTER {
        // Its series, which is good to well over the digits needed after so many terms. The little
        // added keeps the top of the curve, the only whole one, from being cut to one less.
        let x = i as f64 * std::f64::consts::PI / (TURN / 2) as f64;
        let (mut sum, mut term, mut n) = (x, x, 1);
        while n < 24 {
            term = -term * x * x / ((n + 1) * (n + 2)) as f64;
            sum += term;
            n += 2;
        }
        let sine = (sum * 16384.0 + 1e-7) as i16;
        table[i] = sine;
        table[TURN / 2 - i] = sine;
        table[TURN / 2 + i] = -sine;
        table[(TURN - i) % TURN] = -sine;
        i += 1;
    }
    table
}

/// What a signed multiplication by `value` takes the multiplier.
fn m(value: u32) -> u64 {
    multiply::cycles(value, true) as u64
}

/// The parameters PA to PD for an angle, whose high byte alone counts, and two scales.
fn matrix(angle: u32, scale_x: u32, scale_y: u32) -> [u32; 4] {
    let step = (angle >> 8) as usize % TURN;
    let sine = SINE[step] as u32;
    let cosine = SINE[(step + QUARTER) % TURN] as u32;
    let times = |a: u32, b: u32| ((a.wrapping_mul(b) as i32) >> 14) as u32;
    [
        times(cosine, scale_x),
        times(sine, scale_x).wrapping_neg(),
        times(sine, scale_y),
        times(cosine, scale_y),
    ]
}

pub(super) fn bg_affine_set(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    if job.phase == START {
        run.spend(9);
        job.phase = ENTRIES;
        return None;
    }
    if v[COUNT] as i32 <= 0 {
        run.spend(17);
        return Some([v[SOURCE], v[DEST], v[R3]]);
    }
    let (from, to) = (v[SOURCE], v[DEST]);
    run.spend(3);
    let angle = run.read16(from.wrapping_add(16));
    run.spend(14);
    let scale_x = run.read16_signed(from.wrapping_add(12));
    run.spend(2);
    let scale_y = run.read16_signed(from.wrapping_add(14));
    run.spend(12 + 2 * m(scale_x) + 2 * m(scale_y));
    let [a, b, c, d] = matrix(angle, scale_x, scale_y);
    let [x, y, centre] = run.read_burst::<3>(from);
    // Back from the screen's centre, the halves of the third word, to its corner.
    let (dx, dy) = (centre as i16 as u32, (centre >> 16) as i16 as u32);
    let corner = |at: u32, across: u32, down: u32| {
        at.wrapping_sub(across.wrapping_mul(dx)).wrapping_sub(down.wrapping_mul(dy))
    };
    run.spend(9 + m(dx.wrapping_neg()) + m(dy));
    run.write32(to.wrapping_add(8), corner(x, a, b));
    run.spend(6 + m(dx.wrapping_neg()) + m(dy.wrapping_neg()));
    run.write32(to.wrapping_add(12), corner(y, c, d));
    // The cycles before each, and after the last.
    for (i, (before, value)) in [(1, a), (2, b), (1, c), (1, d)].into_iter().enumerate() {
        run.spend(before);
        run.write16(to.wrapping_add(2 * i as u32), value);
    }
    run.spend(5);
    v[R3] = a;
    v[SOURCE] = from.wrapping_add(20);
    v[DEST] = to.wrapping_add(16);
    v[COUNT] -= 1;
    None
}

pub(super) fn obj_affine_set(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    if job.phase == START {
        run.spend(5);
        job.phase = ENTRIES;
        return None;
    }
    if v[COUNT] as i32 <= 0 {
        run.spend(13);
        return Some([v[SOURCE], v[DEST], v[R3]]);
    }
    let from = v[SOURCE];
    run.spend(3);
    let angle = run.read16(from.wrapping_add(4));
    run.spend(14);
    let scale_x = run.read16_signed(from);
    run.spend(2);
    let scale_y = run.read16_signed(from.wrapping_add(2));
    let [a, b, c, d] = matrix(angle, scale_x, scale_y);
    // Each is worked out just before it is stored.
    let (x, y) = (m(scale_x), m(scale_y));
    for (before, value) in [(4 + x, a), (4 + x, b), (3 + y, c), (3 + y, d)] {
        run.spend(before);
        run.write16(v[DEST], value);
        // The stride is r3, as the caller gave it.
        v[DEST] = v[DEST].wrapping_add(v[R3]);
    }
    run.spend(4);
    v[SOURCE] = from.wrapping_add(8);
    v[COUNT] -= 1;
    None
}
