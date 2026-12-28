//! The Seiko S-3511A clock some cartridges wire to their GPIO port (GBATEK, "GBA Cart
//! Real-Time Clock"), and the footer that carries it in a save file.

use crate::system::CLOCK_HZ;

// Ticks in a cycle: each fast-forward speed up to 8 divides a frame's worth.
pub const TICKS_PER_CYCLE: u64 = 840;
const TICKS_PER_SECOND: u64 = CLOCK_HZ as u64 * TICKS_PER_CYCLE;

pub const SCK: u8 = 1;
pub const SIO: u8 = 2;
pub const CS: u8 = 4;

const STATUS_24H: u8 = 0x40;
const STATUS_WRITABLE: u8 = 0x6A;

const FOOTER_MAGIC: &[u8; 4] = b"IRTC";
pub(crate) const FOOTER_LEN: usize = 24;
// A clock this far ahead of the host's was set by a host clock since put back.
const AHEAD_MS: u64 = 60_000;
const DAYS_1970_TO_2000: i64 = 10_957;
const SECONDS_PER_DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Command,
    Send,
    Receive,
}
crate::state::snapshot_enum!(Phase {
    Idle,
    Command,
    Send,
    Receive
});

/// The transfer under way: the command's bits so far, then the register's bytes and how many
/// bits of them have gone either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Serial {
    phase: Phase,
    register: u8,
    bits: u8,
    count: u8,
    bytes: [u8; 7],
    len: u8,
}
crate::state::snapshot!(Serial {
    phase: Phase,
    register: u8,
    bits: u8,
    count: u8,
    bytes: [u8; 7],
    len: u8,
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rtc {
    sio_out: bool,
    serial: Serial,
    used: bool,
    status: u8,
    /// The ticks the clock has run, and the cartridge's time in seconds since 2000-01-01 as of
    /// tick `base`.
    ticks: u64,
    seconds: i64,
    base: u64,
    /// The host's local time in ms that `seconds` matched at `base`, once the clock knew it.
    at_ms: Option<u64>,
}

impl Default for Rtc {
    fn default() -> Self {
        Self {
            sio_out: false,
            serial: Serial::default(),
            used: false,
            status: STATUS_24H,
            ticks: 0,
            seconds: 0,
            base: 0,
            at_ms: None,
        }
    }
}

crate::state::snapshot!(Rtc {
    sio_out: bool,
    serial: Serial,
    used: bool,
    status: u8,
    ticks: u64,
    seconds: i64,
    base: u64,
    at_ms: Option<u64>,
});

impl Rtc {
    pub fn used(&self) -> bool {
        self.used
    }

    /// The level the clock drives its serial line to.
    pub fn sio(&self) -> bool {
        self.sio_out
    }

    /// The GBA drove the pins from `before` to `pins`; whether what a save keeps changed.
    pub fn drive(&mut self, before: u8, pins: u8) -> bool {
        self.used = true;
        self.clock_pins(before, pins)
    }

    fn clock_pins(&mut self, before: u8, pins: u8) -> bool {
        if pins & CS == 0 {
            self.serial = Serial::default();
            return false;
        }
        if before & CS == 0 {
            self.serial = Serial {
                phase: Phase::Command,
                ..Serial::default()
            };
            return false;
        }
        if before & SCK != 0 || pins & SCK == 0 {
            return false;
        }
        let bit = (pins & SIO != 0) as u8;
        let serial = &mut self.serial;
        let at = serial.count;
        match serial.phase {
            Phase::Idle => {}
            Phase::Command => {
                serial.bits = serial.bits << 1 | bit;
                serial.count += 1;
                if serial.count == 8 {
                    let bits = serial.bits;
                    return self.command(bits);
                }
            }
            Phase::Send => {
                if at < serial.len * 8 {
                    self.sio_out = serial.bytes[at as usize / 8] >> (at % 8) & 1 != 0;
                    serial.count += 1;
                }
            }
            Phase::Receive => {
                serial.bytes[at as usize / 8] |= bit << (at % 8);
                serial.count += 1;
                if serial.count == serial.len * 8 {
                    let (register, bytes) = (serial.register, serial.bytes);
                    self.serial = Serial::default();
                    return self.apply(register, &bytes);
                }
            }
        }
        false
    }

    /// A command byte is `0110`, a register, then 1 to read; some games send it bit-reversed.
    fn command(&mut self, bits: u8) -> bool {
        let bits = if bits >> 4 != 0b0110 && bits & 0xF == 0b0110 {
            bits.reverse_bits()
        } else {
            bits
        };
        let register = bits >> 1 & 7;
        let len = match register {
            1 => 1,
            2 => 7,
            3 => 3,
            _ => 0,
        };
        self.serial = Serial::default();
        if register == 0 {
            return self.apply(0, &[]);
        }
        if len == 0 {
            return false;
        }
        if bits & 1 != 0 {
            let mut bytes = [0; 7];
            match register {
                1 => bytes[0] = self.status,
                2 => bytes = self.date_time(),
                _ => bytes[..3].copy_from_slice(&self.date_time()[4..]),
            }
            self.serial = Serial {
                phase: Phase::Send,
                bytes,
                len,
                ..Serial::default()
            };
        } else {
            self.serial = Serial {
                phase: Phase::Receive,
                register,
                len,
                ..Serial::default()
            };
        }
        false
    }

    fn apply(&mut self, register: u8, bytes: &[u8]) -> bool {
        match register {
            0 => {
                self.status = 0;
                self.set_seconds(0);
            }
            1 => self.status = bytes[0] & STATUS_WRITABLE,
            2 => {
                let days = days_from_civil(
                    2000 + bcd(bytes[0]),
                    bcd(bytes[1] & 0x1F).clamp(1, 12),
                    bcd(bytes[2] & 0x3F).clamp(1, 31),
                ) - DAYS_1970_TO_2000;
                let time = self.time_of_day(&bytes[4..7]);
                self.set_seconds(days * SECONDS_PER_DAY + time);
            }
            3 => {
                let day = self.seconds_at().div_euclid(SECONDS_PER_DAY);
                let time = self.time_of_day(&bytes[..3]);
                self.set_seconds(day * SECONDS_PER_DAY + time);
            }
            _ => return false,
        }
        true
    }

    fn time_of_day(&self, bytes: &[u8]) -> i64 {
        let hour = bcd(bytes[0] & 0x3F);
        let hour = if self.status & STATUS_24H != 0 {
            hour
        } else {
            hour % 12 + if bytes[0] & 0x80 != 0 { 12 } else { 0 }
        };
        (hour.min(23) * 60 + bcd(bytes[1] & 0x7F).min(59)) * 60 + bcd(bytes[2] & 0x7F).min(59)
    }

    /// Year, month, day, weekday, hour, minute, second, in BCD.
    fn date_time(&self) -> [u8; 7] {
        let seconds = self.seconds_at();
        let days = seconds.div_euclid(SECONDS_PER_DAY);
        let time = seconds.rem_euclid(SECONDS_PER_DAY);
        let (year, month, day) = civil_from_days(days + DAYS_1970_TO_2000);
        // 2000-01-01 was a Saturday.
        let weekday = (days + 6).rem_euclid(7);
        let hour = time / 3600;
        let shown = if self.status & STATUS_24H != 0 {
            hour
        } else {
            hour % 12
        };
        let pm = if hour >= 12 { 0x80 } else { 0 };
        [
            to_bcd((year - 2000).rem_euclid(100)),
            to_bcd(month),
            to_bcd(day),
            to_bcd(weekday),
            to_bcd(shown) | pm,
            to_bcd(time / 60 % 60),
            to_bcd(time % 60),
        ]
    }

    /// Ticks since `base`.
    fn since(&self) -> u64 {
        self.ticks.saturating_sub(self.base)
    }

    fn seconds_at(&self) -> i64 {
        self.seconds.saturating_add((self.since() / TICKS_PER_SECOND) as i64)
    }

    fn moment_ms(&self) -> Option<u64> {
        let since = self.since() as u128 * 1000 / TICKS_PER_SECOND as u128;
        self.at_ms.map(|at| at.saturating_add(since as u64))
    }

    fn set_seconds(&mut self, seconds: i64) {
        self.at_ms = self.moment_ms();
        self.seconds = seconds;
        self.base = self.ticks;
    }

    /// Runs the clock on by `ticks`, `TICKS_PER_CYCLE` a cycle at normal speed.
    pub fn run(&mut self, ticks: u64) {
        self.ticks += ticks;
    }

    /// Runs the clock up to the host's local time `now_ms` when it is `at_least_ms` or more
    /// behind, and says whether it did. A clock that never knew the time takes `now_ms`.
    pub fn catch_up(&mut self, now_ms: u64, at_least_ms: u64) -> bool {
        let Some(moment) = self.moment_ms() else {
            self.seconds = (now_ms / 1000) as i64 - DAYS_1970_TO_2000 * SECONDS_PER_DAY;
            self.base = self.ticks;
            self.at_ms = Some(now_ms);
            return false;
        };
        if moment > now_ms.saturating_add(AHEAD_MS) {
            // The host's clock was put back: the cartridge's goes on from where it is.
            self.seconds = self.seconds_at();
            self.base = self.ticks;
            self.at_ms = Some(now_ms);
            return false;
        }
        let behind = now_ms.saturating_sub(moment);
        if behind == 0 || behind < at_least_ms {
            return false;
        }
        // The whole seconds, and the rest as ticks, for none of it to be lost however often this
        // is called.
        let whole = behind / 1000;
        self.seconds = self.seconds.saturating_add(whole as i64);
        self.at_ms = self.at_ms.map(|at| at.saturating_add(whole * 1000));
        self.ticks += behind % 1000 * TICKS_PER_SECOND / 1000;
        true
    }

    /// Whether both clocks are set alike: as far from the host's time, give or take a minute.
    /// One that never knew the time takes the host's.
    pub fn set_like(&self, other: &Rtc) -> bool {
        let ahead = |rtc: &Rtc| {
            let host = |ms: u64| (ms / 1000) as i64 - DAYS_1970_TO_2000 * SECONDS_PER_DAY;
            rtc.moment_ms().map_or(0, |ms| rtc.seconds_at() - host(ms))
        };
        self.status == other.status && ahead(self).abs_diff(ahead(other)) < 60
    }

    pub fn footer(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(FOOTER_MAGIC);
        out.extend_from_slice(&[self.status, 0, 0, 0]);
        out.extend_from_slice(&self.seconds_at().to_le_bytes());
        out.extend_from_slice(&self.moment_ms().unwrap_or(0).to_le_bytes());
    }

    pub fn load_footer(&mut self, footer: &[u8]) {
        let word = |at: usize| u64::from_le_bytes(footer[at..at + 8].try_into().unwrap());
        self.used = true;
        self.status = footer[4];
        // Far past any date, for a damaged one not to overflow.
        self.seconds = (word(8) as i64).clamp(-(1 << 40), 1 << 40);
        self.base = self.ticks;
        self.at_ms = Some(word(16).min(1 << 50)).filter(|&ms| ms != 0);
    }
}

/// The save without the clock's footer, and the footer, when it ends in one.
pub fn split_footer(save: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = save.len().checked_sub(FOOTER_LEN)?;
    let (rest, footer) = save.split_at(at);
    footer.starts_with(FOOTER_MAGIC).then_some((rest, footer))
}

fn bcd(value: u8) -> i64 {
    (value >> 4) as i64 * 10 + (value & 0xF) as i64
}

fn to_bcd(value: i64) -> u8 {
    (value / 10 * 16 + value % 10) as u8
}

// Howard Hinnant's days_from_civil and civil_from_days, counted from 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpio::{CONTROL, DATA, DIRECTION, Gpio, Wiring};

    fn send(rtc: &mut Gpio, bits: impl IntoIterator<Item = bool>) {
        for bit in bits {
            let sio = if bit { SIO } else { 0 };
            rtc.write(DATA, (CS | sio) as u16);
            rtc.write(DATA, (CS | sio | SCK) as u16);
        }
    }

    fn receive(rtc: &mut Gpio, bytes: usize) -> Vec<u8> {
        rtc.write(DIRECTION, (CS | SCK) as u16);
        (0..bytes)
            .map(|_| {
                (0..8).fold(0, |byte, bit| {
                    rtc.write(DATA, CS as u16);
                    rtc.write(DATA, (CS | SCK) as u16);
                    byte | ((rtc.read(DATA) as u8 & SIO) >> 1) << bit
                })
            })
            .collect()
    }

    fn start(rtc: &mut Gpio, command: u8) {
        rtc.write(DIRECTION, 7);
        rtc.write(CONTROL, 1);
        rtc.write(DATA, SCK as u16);
        rtc.write(DATA, (CS | SCK) as u16);
        send(rtc, (0..8).rev().map(|bit| command >> bit & 1 != 0));
    }

    #[test]
    fn a_clock_told_the_time_often_loses_none_of_it() {
        for at_least in [0, 1, 100, 1000, 1500] {
            for (host_ms, ticks) in [(17, 0), (33, 0), (1700, 16 * TICKS_PER_SECOND / 1000)] {
                let mut rtc = Rtc::default();
                let from = 1_800_000_000_000;
                rtc.catch_up(from, at_least);
                let start = rtc.seconds_at();
                for now in (from..=from + 200_000).step_by(host_ms) {
                    rtc.run(ticks);
                    rtc.catch_up(now, at_least);
                }
                let went = rtc.seconds_at() - start;
                assert!((197..=201).contains(&went), "{at_least} {host_ms}: {went}");
            }
        }
    }

    #[test]
    fn a_damaged_footer_overflows_nothing() {
        for (seconds, ms) in [(i64::MAX, u64::MAX), (i64::MIN, u64::MAX), (-1, 1)] {
            let mut footer = b"IRTC\x40\0\0\0".to_vec();
            footer.extend_from_slice(&seconds.to_le_bytes());
            footer.extend_from_slice(&ms.to_le_bytes());
            let mut rtc = Rtc::default();
            rtc.load_footer(&footer);
            rtc.run(5 * TICKS_PER_SECOND);
            rtc.date_time();
            rtc.catch_up(1_800_000_000_000, 0);
            rtc.date_time();
        }
    }

    #[test]
    fn reads_the_time_it_was_set_to_and_runs_on() {
        let mut rtc = Gpio::new(Wiring::Clock);
        start(&mut rtc, 0x64);
        // 2004-11-21, a Sunday, 23:59:58.
        let date = [0x04, 0x11, 0x21, 0x00, 0x23, 0x59, 0x58];
        send(
            &mut rtc,
            date.iter()
                .flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1 != 0)),
        );
        rtc.write(DATA, 0);
        rtc.rtc.run(3 * TICKS_PER_SECOND);
        start(&mut rtc, 0x65);
        assert_eq!(
            receive(&mut rtc, 7),
            [0x04, 0x11, 0x22, 0x01, 0x00, 0x00, 0x01]
        );
    }

    #[test]
    fn catching_up_keeps_a_time_the_game_set() {
        let mut rtc = Rtc::default();
        let host = 1_800_000_000_000;
        rtc.catch_up(host, 1000);
        rtc.seconds -= 3600;
        rtc.run(10 * TICKS_PER_SECOND);
        assert!(!rtc.catch_up(host + 10_500, 1000));
        assert!(rtc.catch_up(host + 70_000, 1000));
        let expected = (host / 1000) as i64 - DAYS_1970_TO_2000 * SECONDS_PER_DAY - 3600 + 70;
        assert_eq!(rtc.seconds_at(), expected);
    }

    #[test]
    fn days_round_trip() {
        for days in [-1, 0, 59, 60, 365, 10_957, 36_524, 47_482] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(DAYS_1970_TO_2000), (2000, 1, 1));
    }
}
