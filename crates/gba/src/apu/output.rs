//! Turns the mixer's level changes into host-rate stereo samples.

use super::FULL_SCALE;
use crate::system::CLOCK_HZ;

// The high-pass filter can swing up to twice the input; keep that within ±1.
const GAIN: f32 = 0.5;

/// Below this the capacitor counts as empty: far less than any sample can tell, and it would never
/// quite get there.
const SPENT: f32 = 1e-20;

#[derive(Clone)]
pub struct Output {
    rate: f64,
    ratio: f64,
    cycles_per_sample: f64,
    /// What a sample's integral is to be multiplied by.
    scale: f64,
    charge: f32,
    time: f64,
    next: f64,
    level: [i32; 2],
    area: [f64; 2],
    capacitor: [f32; 2],
    samples: Vec<f32>,
}

impl Output {
    pub fn new(rate: u32) -> Self {
        let mut output = Self {
            rate: rate as f64,
            ratio: 1.0,
            cycles_per_sample: 0.0,
            scale: 0.0,
            charge: 0.0,
            time: 0.0,
            next: 0.0,
            level: [0; 2],
            area: [0.0; 2],
            capacitor: [0.0; 2],
            samples: Vec::new(),
        };
        output.set_ratio(1.0);
        output.restart(0, [0; 2]);
        output
    }

    /// One with nothing in it yet that makes samples at the same rates.
    pub fn fresh(&self) -> Self {
        let mut output = Self::new(self.rate as u32);
        output.set_ratio(self.ratio);
        output
    }

    /// Scales the output rate; values outside 0.5..=2 are clamped.
    pub fn set_ratio(&mut self, ratio: f64) {
        self.ratio = if ratio.is_finite() {
            ratio.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let rate = self.rate * self.ratio;
        self.cycles_per_sample = CLOCK_HZ as f64 / rate;
        self.scale = 1.0 / (self.cycles_per_sample * FULL_SCALE as f64);
        // An output capacitor as the Game Boy's, whose clock is a quarter of this one.
        self.charge = 0.999958f64.powf(self.cycles_per_sample / 4.0) as f32;
    }

    /// Starts over at `cycle` with the capacitor charged to `level`, so a new machine starts silent.
    pub fn restart(&mut self, cycle: u64, level: [i32; 2]) {
        self.time = cycle as f64;
        self.next = self.time + self.cycles_per_sample;
        self.level = level;
        self.area = [0.0; 2];
        self.capacitor = level.map(|l| l as f32 / FULL_SCALE as f32);
    }

    /// Integrates the level over time up to `until`, applying each change at its cycle, and makes
    /// every host sample that ends by then.
    pub fn render(&mut self, changes: impl Iterator<Item = (u64, [i32; 2])>, until: u64) {
        // All in locals: the changes come thick and fast.
        let (mut time, mut next, mut area) = (self.time, self.next, self.area);
        let (mut level, mut capacitor) = (self.level, self.capacitor);
        let (step, scale, charge) = (self.cycles_per_sample, self.scale, self.charge);
        let samples = &mut self.samples;
        samples.reserve(2 * (((until as f64 - next) / step).max(0.0) as usize + 1));
        for (cycle, next_level) in changes.map(|(at, to)| (at, Some(to))).chain([(until, None)]) {
            let to = cycle as f64;
            let now = level.map(|l| l as f64);
            let silent = level == [0; 2] && area == [0.0; 2];
            if silent && next <= to && capacitor.iter().all(|c| c.abs() < SPENT) {
                // Nothing to hear until the level changes.
                let before = samples.len();
                let mut count = 0;
                while next <= to {
                    time = next;
                    next += step;
                    count += 1;
                }
                samples.resize(before + 2 * count, 0.0);
                capacitor = [0.0; 2];
            }
            while next <= to {
                let span = next - time;
                let mut pair = [0.0; 2];
                for side in 0..2 {
                    let input = ((area[side] + now[side] * span) * scale) as f32;
                    let output = input - capacitor[side];
                    capacitor[side] = input - output * charge;
                    pair[side] = (output * GAIN).clamp(-1.0, 1.0);
                }
                samples.extend_from_slice(&pair);
                area = [0.0; 2];
                time = next;
                next += step;
            }
            let span = to - time;
            if span > 0.0 {
                area[0] += now[0] * span;
                area[1] += now[1] * span;
                time = to;
            }
            level = next_level.unwrap_or(level);
        }
        (self.time, self.next, self.area) = (time, next, area);
        (self.level, self.capacitor) = (level, capacitor);
    }

    pub fn drain(&mut self, out: &mut Vec<f32>) {
        out.append(&mut self.samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_and_ratio_set_the_sample_count() {
        let mut output = Output::new(48_000);
        output.set_ratio(0.5);
        output.render(std::iter::empty(), CLOCK_HZ as u64);
        let mut samples = Vec::new();
        output.drain(&mut samples);
        assert_eq!(samples.len(), 2 * 24_000);
    }

    #[test]
    fn a_level_held_from_the_start_is_silent() {
        let mut output = Output::new(48_000);
        output.restart(100, [FULL_SCALE, -FULL_SCALE]);
        output.render(std::iter::empty(), 100 + CLOCK_HZ as u64 / 10);
        let mut samples = Vec::new();
        output.drain(&mut samples);
        assert!(samples.iter().all(|s| s.abs() < 1e-6));
    }

    #[test]
    fn a_step_is_filtered_back_to_zero() {
        let mut output = Output::new(48_000);
        output.render([(0, [FULL_SCALE, 0])].into_iter(), CLOCK_HZ as u64);
        let mut samples = Vec::new();
        output.drain(&mut samples);
        let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
        assert!((left[1] - GAIN).abs() < 0.01, "{}", left[1]);
        assert!(left.last().unwrap().abs() < 0.01);
        assert!(samples.iter().skip(1).step_by(2).all(|&s| s == 0.0));
    }

    #[test]
    fn only_what_no_sample_can_tell_is_cut_off() {
        for (left, spent) in [(1e-3, false), (1e-19, false), (9e-21, true)] {
            let mut output = Output::new(48_000);
            output.capacitor = [left, 0.0];
            output.render(std::iter::empty(), 10_000);
            assert_eq!(output.samples[0] == 0.0, spent, "{left}");
            assert_eq!(output.capacitor[0] == 0.0, spent, "{left}");
        }
    }

    /// Silence that is cut off, and next to it the same worked out sample by sample.
    #[test]
    fn silence_takes_its_time_and_leaves_no_trace() {
        let play = |capacitor| {
            let mut output = Output::new(48_000);
            output.capacitor = [capacitor; 2];
            // The first sound begins and ends within a sample, before a silence.
            let changes = [(100_010, [FULL_SCALE; 2]), (100_020, [0; 2]), (200_000, [FULL_SCALE; 2])];
            output.render(changes.into_iter(), 300_000);
            output.samples
        };
        let (cut, whole) = (play(0.0), play(1e-10));
        assert_eq!(cut.len(), whole.len());
        assert!(cut.iter().take(2 * 286).all(|&s| s == 0.0) && whole[0] != 0.0);
        assert!(cut[2 * 286..2 * 287].iter().all(|&s| s != 0.0));
        for (a, b) in cut.iter().zip(&whole) {
            assert!((a - b).abs() < 1e-7, "{a} {b}");
        }
    }

    #[test]
    fn a_full_swing_stays_within_range() {
        let mut output = Output::new(48_000);
        let period = 4_000;
        let changes = (0..200).map(|i| {
            let level = if i % 2 == 0 { FULL_SCALE } else { -FULL_SCALE };
            (i * period, [level; 2])
        });
        output.render(changes, 200 * period);
        let mut samples = Vec::new();
        output.drain(&mut samples);
        let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.45..=1.0).contains(&peak), "{peak}");
    }

    #[test]
    fn a_partial_sample_is_averaged() {
        let mut output = Output::new(48_000);
        let cycles = CLOCK_HZ as f64 / 48_000.0;
        output.restart(0, [0; 2]);
        let changes = [((cycles / 2.0) as u64, [FULL_SCALE; 2])];
        output.render(changes.into_iter(), cycles.ceil() as u64);
        let mut samples = Vec::new();
        output.drain(&mut samples);
        assert!((samples[0] - 0.5 * GAIN).abs() < 0.01, "{}", samples[0]);
    }
}
