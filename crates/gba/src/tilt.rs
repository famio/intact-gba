//! The two-axis tilt sensor Yoshi Topsy-Turvy and Koro Koro Puzzle map into the top half of the
//! SRAM range (GBATEK, "GBA Cart Tilt Sensor").

/// The 12-bit readings when level, and the counts a tilt of one g moves them by.
const LEVEL: [f32; 2] = [0x392 as f32, 0x3A0 as f32];
const PER_G: f32 = 0xE0 as f32;
const READY: u8 = 0x80;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tilt {
    /// Whether the game wrote the first of the two bytes that start a sample, and the sample.
    armed: bool,
    sample: [u16; 2],
    /// What the host reads: gravity along the screen's x (right) and y (up), in g.
    pub gravity: [f32; 2],
}

crate::state::snapshot!(Tilt {
    armed: bool,
    sample: [u16; 2],
} skip { gravity });

impl Tilt {
    pub fn wired(rom: &[u8]) -> bool {
        matches!(rom.get(0xAC..0xAF), Some(b"KYG" | b"KHP"))
    }

    /// Whether `addr` in the SRAM range is one of the sensor's registers.
    pub fn holds(addr: u32) -> bool {
        (0x8000..0x8600).contains(&(addr & 0xFFFF)) && addr & 0xFF == 0
    }

    pub fn read(&self, addr: u32) -> u8 {
        let [x, y] = self.sample;
        match addr >> 8 & 0xF {
            2 => x as u8,
            3 => (x >> 8) as u8 | READY,
            4 => y as u8,
            5 => (y >> 8) as u8,
            _ => 0,
        }
    }

    pub fn write(&mut self, addr: u32, value: u8) {
        match (addr >> 8 & 0xF, value) {
            (0, 0x55) => self.armed = true,
            (1, 0xAA) if self.armed => {
                self.armed = false;
                self.sample = [0, 1].map(|axis| {
                    let counts = LEVEL[axis] + self.gravity[axis].clamp(-1.0, 1.0) * PER_G;
                    counts.round() as u16 & 0xFFF
                });
            }
            _ => self.armed = false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(tilt: &mut Tilt) -> [u16; 2] {
        tilt.write(0x0E00_8000, 0x55);
        tilt.write(0x0E00_8100, 0xAA);
        assert_ne!(tilt.read(0x0E00_8300) & READY, 0);
        let axis = |low: u32| tilt.read(low) as u16 | (tilt.read(low + 0x100) as u16 & 0xF) << 8;
        [axis(0x0E00_8200), axis(0x0E00_8400)]
    }

    #[test]
    fn a_sample_follows_gravity_from_level() {
        let mut tilt = Tilt::default();
        assert_eq!(sample(&mut tilt), [0x392, 0x3A0]);
        tilt.gravity = [1.0, -1.0];
        assert_eq!(sample(&mut tilt), [0x392 + 0xE0, 0x3A0 - 0xE0]);
    }

    #[test]
    fn only_the_two_bytes_in_order_start_a_sample() {
        let mut tilt = Tilt {
            gravity: [0.5, 0.0],
            ..Tilt::default()
        };
        tilt.write(0x0E00_8100, 0xAA);
        assert_eq!(tilt.sample, [0, 0]);
        assert!(Tilt::holds(0x0E00_8300));
        assert!(!Tilt::holds(0x0E00_0300));
        assert!(Tilt::wired(&{
            let mut rom = vec![0; 0xC0];
            rom[0xAC..0xB0].copy_from_slice(b"KYGE");
            rom
        }));
    }
}
