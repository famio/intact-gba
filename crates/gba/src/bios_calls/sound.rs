//! The sound calls that don't belong to the driver: SoundBias (0x19) and MidiKey2Freq (0x1F).

use super::{Job, Run};
use crate::bios::THUMB_RETURN;
use crate::cpu::multiply;

const SOUNDBIAS: u32 = 0x0400_0088;
/// The level the sound's middle is at while it plays.
const MIDDLE: u32 = 0x200;

/// A step of the level's way up to the middle, or down to 0, slowly enough to make no click.
pub(super) fn sound_bias(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let up = job.v[0] != 0;
    run.spend(8);
    let bias = run.read16(SOUNDBIAS);
    let level = bias & 0x3FF;
    if up && level >= MIDDLE || !up && level == 0 {
        run.spend(if up { 14 } else { 16 });
        return Some([job.v[0], level, SOUNDBIAS]);
    }
    run.spend(4);
    run.write16(SOUNDBIAS, if up { bias + 2 } else { bias.wrapping_sub(2) });
    run.spend(if up { 48 } else { 47 });
    None
}

/// The highest key, and the fineness that one past it is played with.
const TOP_KEY: i32 = 178;
const TOP_FINE: u32 = 0xFF;

/// The twelve notes of an octave from a power of two, with 31 bits of fraction.
static NOTES: [u32; 12] = notes();

const fn notes() -> [u32; 12] {
    // The twelfth root of 2.
    const SEMITONE: f64 = 1.059_463_094_359_295_3;
    let mut table = [0; 12];
    let (mut note, mut i) = ((1u32 << 31) as f64, 0);
    while i < 12 {
        table[i] = (note + 0.5) as u32;
        note *= SEMITONE;
        i += 1;
    }
    table
}

/// How fast a wave plays at `key`, against its own rate with 14 bits below key 0's octave.
fn speed(key: i32) -> u32 {
    let shift = 14 - key.div_euclid(12);
    // A key below 0, which the console has no answer for, just goes on down.
    NOTES[key.rem_euclid(12) as usize].checked_shr(shift as u32).unwrap_or(0)
}

fn high_word(a: u32, b: u32) -> u32 {
    ((a as u64 * b as u64) >> 32) as u32
}

pub(super) fn midi_key_to_freq(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let (wave, key, fine) = (job.v[0], job.v[1] as i32, job.v[2]);
    let (key, fine, over) = if key > TOP_KEY { (TOP_KEY, TOP_FINE, 2) } else { (key, fine, 0) };
    let fine = fine << 24;
    let (low, high) = (speed(key), speed(key + 1));
    let speed = low.wrapping_add(high_word(high.wrapping_sub(low), fine));
    let m = |value: u32| multiply::cycles(value, false) as u64;
    run.spend(66 + over + m(fine));
    let rate = run.read32(wave.wrapping_add(4));
    run.spend(21 + m(speed));
    Some([high_word(rate, speed), speed, THUMB_RETURN])
}
