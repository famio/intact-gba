//! The 4-bit port some cartridges' ROM chip has at 0x080000C4 (GBATEK, "GBA Cart I/O Port"),
//! and what a cartridge wires to it: the clock, Boktai's light sensor, WarioWare Twisted's gyro
//! and rumble.

use crate::rtc::{self, Rtc};

/// Data, direction and control, as ROM offsets.
pub const PORT: std::ops::Range<usize> = 0xC4..0xCA;
pub const DATA: usize = 0xC4;
pub const DIRECTION: usize = 0xC6;
pub const CONTROL: usize = 0xC8;

// GBATEK, "GBA Cart Solar Sensor": the counter's clock and reset, and the comparator's flag.
const LIGHT_CLOCK: u8 = 1;
const LIGHT_RESET: u8 = 2;
const LIGHT_FLAG: u8 = 8;
/// The counts the comparator trips at in the dark and in sunlight that fills Boktai's gauge.
const DARK: f32 = 232.0;
const SUNLIGHT: f32 = 80.0;

// GBATEK, "GBA Cart Gyro Sensor" and "GBA Cart Rumble".
const GYRO_START: u8 = 1;
const GYRO_CLOCK: u8 = 2;
const GYRO_DATA: u8 = 4;
const RUMBLE: u8 = 8;
/// The 12-bit reading at rest, and the counts a turn of one radian a second moves it by.
const GYRO_REST: f32 = 0x6C0 as f32;
const GYRO_PER_RADIAN: f32 = 40.0;

/// What a cartridge wires to its port, by its game code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wiring {
    Clock,
    ClockAndLight,
    GyroAndRumble,
    Rumble,
}

impl Wiring {
    pub fn of(rom: &[u8]) -> Self {
        match rom.get(0xAC..0xAF) {
            Some(b"U3I" | b"U32" | b"U33") => Self::ClockAndLight,
            Some(b"RZW") => Self::GyroAndRumble,
            // GBATEK doesn't say how Drill Dozer drives its motor: by WarioWare's pin, as the game
            // itself shows.
            Some(b"V49") => Self::Rumble,
            _ => Self::Clock,
        }
    }

    pub fn clock(self) -> bool {
        matches!(self, Self::Clock | Self::ClockAndLight)
    }

    pub fn light(self) -> bool {
        self == Self::ClockAndLight
    }

    pub fn gyro(self) -> bool {
        self == Self::GyroAndRumble
    }

    pub fn rumble(self) -> bool {
        matches!(self, Self::GyroAndRumble | Self::Rumble)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gpio {
    /// The pins as the GBA last drove them, which of them it drives, and whether it can read
    /// the port back.
    pins: u8,
    direction: u8,
    control: u16,
    pub rtc: Rtc,
    /// The light sensor's counter, and the gyro's reading as it is shifted out, top bit first.
    count: u16,
    gyro_bits: u16,
    wiring: Wiring,
    /// What the host reads: the light from 0 (dark) to 1 (sunlight), and the turn around the
    /// axis out of the screen in radians a second, anticlockwise positive.
    pub light: f32,
    pub turn: f32,
}

crate::state::snapshot!(Gpio {
    pins: u8,
    direction: u8,
    control: u16,
    rtc: Rtc,
    count: u16,
    gyro_bits: u16,
} skip { wiring, light, turn });

impl Gpio {
    pub fn new(wiring: Wiring) -> Self {
        Self {
            pins: 0,
            direction: 0,
            control: 0,
            rtc: Rtc::default(),
            count: 0,
            gyro_bits: 0,
            wiring,
            light: 0.0,
            turn: 0.0,
        }
    }

    pub fn wiring(&self) -> Wiring {
        self.wiring
    }

    pub fn readable(&self) -> bool {
        self.control & 1 != 0
    }

    /// Whether the motor runs: its pin driven high. Undriven, a resistor holds it low.
    pub fn rumbling(&self) -> bool {
        self.wiring.rumble() && self.pins & self.direction & RUMBLE != 0
    }

    pub fn read(&self, offset: usize) -> u16 {
        match offset {
            DATA => (self.pins & self.direction | self.inputs() & !self.direction) as u16 & 0xF,
            DIRECTION => self.direction as u16,
            CONTROL => self.control,
            _ => 0,
        }
    }

    fn inputs(&self) -> u8 {
        let mut inputs = 0;
        if self.wiring.clock() && self.rtc.sio() {
            inputs |= rtc::SIO;
        }
        if self.wiring.light() && self.count & 0xFF >= self.light_level() {
            inputs |= LIGHT_FLAG;
        }
        if self.wiring.gyro() && self.gyro_bits & 0x8000 != 0 {
            inputs |= GYRO_DATA;
        }
        inputs
    }

    /// The count the comparator trips at: lower the brighter the light.
    fn light_level(&self) -> u16 {
        (DARK - self.light.clamp(0.0, 1.0) * (DARK - SUNLIGHT)).round() as u16
    }

    fn gyro_reading(&self) -> u16 {
        // Clockwise, as the screen faces you, reads above rest.
        (GYRO_REST - self.turn * GYRO_PER_RADIAN)
            .round()
            .clamp(0.0, 4095.0) as u16
    }

    /// Whether what a save keeps of the clock changed.
    pub fn write(&mut self, offset: usize, value: u16) -> bool {
        match offset {
            DATA => {
                let before = self.pins;
                self.pins = value as u8 & 0xF;
                self.drive(before)
            }
            DIRECTION => {
                self.direction = value as u8 & 0xF;
                false
            }
            CONTROL => {
                self.control = value & 1;
                false
            }
            _ => false,
        }
    }

    fn drive(&mut self, before: u8) -> bool {
        let pins = self.pins;
        let rose = |pin: u8| before & pin == 0 && pins & pin != 0;
        if self.wiring.light() {
            if pins & LIGHT_RESET != 0 {
                self.count = 0;
            } else if rose(LIGHT_CLOCK) {
                self.count = (self.count + 1) & 0xFFF;
            }
        }
        if self.wiring.gyro() {
            if rose(GYRO_START) {
                // Four leading bits that are always zero, then the 12-bit reading.
                self.gyro_bits = self.gyro_reading();
            } else if rose(GYRO_CLOCK) {
                self.gyro_bits <<= 1;
            }
        }
        self.wiring.clock() && self.rtc.drive(before, pins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom(code: &[u8; 4]) -> Vec<u8> {
        let mut rom = vec![0; 0xC0];
        rom[0xAC..0xB0].copy_from_slice(code);
        rom
    }

    /// GBATEK's solar example: reset the counter, then clock it until the flag goes up.
    fn read_light(gpio: &mut Gpio) -> u16 {
        gpio.write(CONTROL, 1);
        gpio.write(DIRECTION, 7);
        gpio.write(DATA, 2);
        gpio.write(DATA, 0);
        let mut level = 0;
        while level < 0x100 {
            gpio.write(DATA, 1);
            gpio.write(DATA, 0);
            if gpio.read(DATA) & 8 != 0 {
                break;
            }
            level += 1;
        }
        level
    }

    /// GBATEK's `read_gyro`: start a conversion, then take 16 bits on rising clocks.
    fn read_gyro(gpio: &mut Gpio) -> u16 {
        gpio.write(CONTROL, 1);
        gpio.write(DIRECTION, 0xB);
        let mut r2 = gpio.read(DATA);
        r2 |= 3;
        gpio.write(DATA, r2);
        r2 &= !1;
        gpio.write(DATA, r2);
        r2 &= !2;
        let mut bits = 0u32;
        for _ in 0..16 {
            let data = gpio.read(DATA) >> 2 & 1;
            gpio.write(DATA, r2);
            bits = bits << 1 | data as u32;
            gpio.write(DATA, r2 | 2);
        }
        bits as u16 & 0xFFF
    }

    #[test]
    fn a_game_code_picks_what_the_port_has() {
        assert_eq!(Wiring::of(&rom(b"U3IJ")), Wiring::ClockAndLight);
        assert_eq!(Wiring::of(&rom(b"U32E")), Wiring::ClockAndLight);
        assert_eq!(Wiring::of(&rom(b"U33J")), Wiring::ClockAndLight);
        assert_eq!(Wiring::of(&rom(b"RZWE")), Wiring::GyroAndRumble);
        assert_eq!(Wiring::of(&rom(b"V49J")), Wiring::Rumble);
        assert_eq!(Wiring::of(&rom(b"BPEE")), Wiring::Clock);
        assert_eq!(Wiring::of(&[]), Wiring::Clock);
    }

    #[test]
    fn the_light_sensor_trips_lower_the_brighter_the_light() {
        let mut gpio = Gpio::new(Wiring::ClockAndLight);
        gpio.light = 0.0;
        let dark = read_light(&mut gpio);
        gpio.light = 1.0;
        let sun = read_light(&mut gpio);
        assert!((0xE0..0xF0).contains(&dark), "{dark:#x}");
        assert!((0x48..0x58).contains(&sun), "{sun:#x}");
    }

    #[test]
    fn the_gyro_reads_its_rest_and_turns_either_way() {
        let mut gpio = Gpio::new(Wiring::GyroAndRumble);
        assert_eq!(read_gyro(&mut gpio), 0x6C0);
        gpio.turn = -3.0;
        assert!(read_gyro(&mut gpio) > 0x6C0);
        gpio.turn = 3.0;
        assert!(read_gyro(&mut gpio) < 0x6C0);
    }

    #[test]
    fn the_motor_runs_while_its_pin_is_driven_high() {
        let mut gpio = Gpio::new(Wiring::GyroAndRumble);
        gpio.write(DATA, 8);
        assert!(!gpio.rumbling());
        gpio.write(DIRECTION, 8);
        assert!(gpio.rumbling());
        gpio.write(DATA, 0);
        assert!(!gpio.rumbling());
        let mut clock = Gpio::new(Wiring::Clock);
        clock.write(DIRECTION, 8);
        clock.write(DATA, 8);
        assert!(!clock.rumbling());
    }

    #[test]
    fn a_game_that_pulses_its_motor_rumbles_for_the_share_it_runs() {
        const CODE: [u32; 14] = [
            0xE3A0_0302, // mov r0, #0x08000000
            0xE280_00C4, // add r0, #0xC4
            0xE3A0_100B, // mov r1, #0xB
            0xE1C0_10B2, // strh r1, [r0, #2]
            0xE3A0_2003, // mov r2, #3
            0xE1C0_10B0, // on: strh r1, [r0]
            0xE3A0_3010, // mov r3, #0x10
            0xE253_3001, // subs r3, #1
            0x1AFF_FFFD, // bne the subs
            0xE1C0_20B0, // strh r2, [r0]
            0xE3A0_3030, // mov r3, #0x30
            0xE253_3001, // subs r3, #1
            0x1AFF_FFFD, // bne the subs
            0xEAFF_FFF6, // b on
        ];
        let mut game = rom(b"V49J");
        game.resize(0x200, 0);
        game[..4].copy_from_slice(&0xEA00_003Eu32.to_le_bytes()); // b 0x100
        for (to, word) in game[0x100..].chunks_mut(4).zip(CODE) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        let mut gba = crate::Gba::new(game.clone(), None, 48_000);
        for frame in 0..5 {
            gba.run_frame();
            assert!((0.2..0.3).contains(&gba.rumble()), "{} in frame {frame}", gba.rumble());
        }
        let mut state = vec![];
        gba.save_state(&mut state);
        let mut copy = crate::Gba::new(game, None, 48_000);
        copy.load_state(&state).unwrap();
        assert_eq!(copy.rumble(), 0.0);
        gba.run_frame();
        copy.run_frame();
        assert_eq!(copy.rumble(), gba.rumble());
    }

    #[test]
    fn the_gyro_keeps_the_clock_out_of_its_pins() {
        let mut gpio = Gpio::new(Wiring::GyroAndRumble);
        read_gyro(&mut gpio);
        assert!(!gpio.rtc.used());
    }
}
