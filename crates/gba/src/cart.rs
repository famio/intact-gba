//! The cartridge: its ROM, the chip that keeps saves, what its GPIO port has, and a tilt sensor.

use std::sync::Arc;

use crate::ereader::{self, Reader};
use crate::gpio::{self, Gpio, Wiring};
use crate::rtc;
use crate::tilt::Tilt;

const SRAM_SIZE: usize = 0x8000;
const EEPROM_SMALL: usize = 0x200;
const EEPROM_LARGE: usize = 0x2000;
const FLASH_BANK: usize = 0x1_0000;
/// ROMs above this size leave only the top 256 bytes of 0x0D000000-0x0DFFFFFF to the EEPROM.
const EEPROM_LOW_ROM: usize = 0x100_0000;

/// The chip a cartridge saves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// It saves nothing.
    None,
    /// 32 KiB of battery-backed RAM.
    Sram,
    /// 64 KiB of flash.
    Flash64,
    /// 128 KiB of flash.
    Flash128,
    /// 512 bytes or 8 KiB of EEPROM, which only the game's use of it tells apart.
    Eeprom,
}

impl Kind {
    /// The chip of the game in `rom`, told by the name of the library it was built with, which the
    /// ROM holds.
    pub fn detect(rom: &[u8]) -> Self {
        Self::find(rom, rom.len()).unwrap_or_else(|| Self::unnamed(rom))
    }

    /// The chip whose ID string starts first in `part` before `within`. A ROM read in parts
    /// tells its chip when each part starts at a multiple of 4 and runs [`Kind::OVERLAP`] bytes
    /// into the next.
    pub fn find(part: &[u8], within: usize) -> Option<Self> {
        const IDS: [(&[u8], Kind); 6] = [
            (b"EEPROM_V", Kind::Eeprom),
            (b"SRAM_V", Kind::Sram),
            (b"SRAM_F_V", Kind::Sram),
            (b"FLASH_V", Kind::Flash64),
            (b"FLASH512_V", Kind::Flash64),
            (b"FLASH1M_V", Kind::Flash128),
        ];
        for at in (0..within.min(part.len())).step_by(4) {
            for (id, kind) in IDS {
                if part[at..].starts_with(id) {
                    return Some(kind);
                }
            }
        }
        None
    }

    /// The chip of a ROM without any ID string, told by its header.
    pub fn unnamed(header: &[u8]) -> Self {
        // Every Card e-Reader keeps its calibration in flash.
        if Reader::wired(header) { Kind::Flash128 } else { Kind::None }
    }

    /// How far a part read for [`Kind::find`] runs past the next one's start.
    pub const OVERLAP: usize = 12;

    fn size(self) -> usize {
        match self {
            Kind::None => 0,
            Kind::Sram => SRAM_SIZE,
            Kind::Flash64 => FLASH_BANK,
            Kind::Flash128 => 2 * FLASH_BANK,
            Kind::Eeprom => EEPROM_LARGE,
        }
    }

    /// Whether a save file of `len` bytes is one this chip keeps, with or without a clock's
    /// footer. Its footer's magic is not checked.
    pub fn save_fits(self, len: usize) -> bool {
        let fits = |len: usize| match self {
            Kind::None => len == 0,
            Kind::Eeprom => matches!(len, EEPROM_SMALL | EEPROM_LARGE),
            kind => len == kind.size(),
        };
        fits(len) || len.checked_sub(rtc::FOOTER_LEN).is_some_and(fits)
    }
}

/// Why a save does not go into a cartridge.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SaveError {
    /// The cartridge keeps none.
    NoBattery,
    /// The cartridge's chip keeps none of this many bytes.
    WrongSize(usize),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBattery => write!(f, "the cartridge keeps no save"),
            Self::WrongSize(bytes) => {
                write!(f, "the cartridge's chip keeps no save of {bytes} bytes")
            }
        }
    }
}

impl std::error::Error for SaveError {}

/// Whether `rom`'s header is one the BIOS starts a game by (GBATEK, "GBA Cartridge Header"): the
/// logo, but for the bits it lets differ, the fixed byte and the checksum. The logo is told by
/// its hash (FNV-1a), as it isn't ours to carry.
fn bootable(rom: &[u8]) -> bool {
    const LOGO: u64 = 0xA486_C96C_34B7_ED76;
    let Some(header) = rom.get(..0xC0) else {
        return false;
    };
    let hash = (0x04..0xA0).fold(0xCBF2_9CE4_8422_2325u64, |hash, at| {
        let byte = match at {
            0x9C => header[at] & 0x7B,
            0x9E => header[at] & 0xFC,
            _ => header[at],
        };
        (hash ^ byte as u64).wrapping_mul(0x100_0000_01B3)
    });
    let sum = header[0xA0..0xBE].iter().fold(0x19u8, |sum, &byte| sum.wrapping_add(byte));
    hash == LOGO && header[0xB2] == 0x96 && sum == 0
}

/// Whether the game can use a Wireless Adapter, by the name of the library in it that does:
/// Nintendo's, or the homebrew LinkRawWireless.
fn uses_adapter(rom: &[u8]) -> bool {
    const NAMES: [&[u8]; 3] = [b"RFU_V", b"Sio32ID_", b"LinkRawWireless/v"];
    NAMES.iter().any(|name| {
        let (first, rest) = name.split_first().unwrap();
        // Skipping from one first letter to the next goes through a large game quickly.
        let mut from = 0;
        while let Some(at) = rom[from..].iter().position(|byte| byte == first) {
            from += at + 1;
            if rom[from..].starts_with(rest) {
                return true;
            }
        }
        false
    })
}

#[derive(Clone)]
pub struct Cart {
    pub rom: Arc<[u8]>,
    /// Whether the BIOS would start it: see `bootable`.
    pub bootable: bool,
    kind: Kind,
    /// What the battery keeps; an EEPROM's is 8 KiB here whatever its size.
    data: Vec<u8>,
    /// An EEPROM's size, once the game's first request or a save has told it.
    eeprom_size: usize,
    flash: Flash,
    eeprom: Eeprom,
    pub gpio: Gpio,
    pub tilt: Tilt,
    tilted: bool,
    /// The Card e-Reader's scanner, and whether the cartridge is one.
    pub reader: Reader,
    scans: bool,
    /// Whether the game can use a Wireless Adapter: see `uses_adapter`.
    pub wireless: bool,
    generation: u64,
}
crate::state::snapshot!(Cart {
    data: Vec<u8>,
    eeprom_size: usize,
    flash: Flash,
    eeprom: Eeprom,
    gpio: Gpio,
    tilt: Tilt,
    reader: Reader,
} skip { rom, bootable, kind, tilted, scans, wireless, generation });

impl Cart {
    pub fn new(rom: Arc<[u8]>) -> Self {
        let (kind, bootable) = (Kind::detect(&rom), bootable(&rom));
        let wireless = uses_adapter(&rom);
        Self::known(rom, kind, bootable, wireless)
    }

    /// The same of a ROM that has been searched, which takes a while.
    fn known(rom: Arc<[u8]>, kind: Kind, bootable: bool, wireless: bool) -> Self {
        let scans = Reader::wired(&rom);
        let (wiring, tilted) = (Wiring::of(&rom), Tilt::wired(&rom));
        let mut data = vec![0xFF; kind.size()];
        if scans && data.len() >= FLASH_BANK {
            ereader::calibrate(&mut data);
        }
        Self {
            bootable,
            wireless,
            rom,
            kind,
            data,
            eeprom_size: 0,
            flash: Flash::default(),
            eeprom: Eeprom::default(),
            gpio: Gpio::new(wiring),
            tilt: Tilt::default(),
            tilted,
            reader: Reader::default(),
            scans,
            generation: 0,
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    #[inline(always)]
    pub fn rom16(&self, addr: u32) -> u16 {
        let offset = (addr & 0x1FF_FFFE) as usize;
        if gpio::PORT.contains(&offset) && self.gpio.readable() {
            return self.gpio.read(offset);
        }
        match self.rom.get(offset..offset + 2) {
            Some(bytes) => u16::from_le_bytes([bytes[0], bytes[1]]),
            // Past its end, the cartridge's bus gives back the address it was sent.
            None => self
                .scanned(offset)
                .unwrap_or((addr >> 1) as u16),
        }
    }

    #[inline(never)]
    fn scanned(&self, offset: usize) -> Option<u16> {
        self.scans.then(|| self.reader.read16(offset)).flatten()
    }

    /// Whether the cartridge is a Card e-Reader.
    pub fn scans(&self) -> bool {
        self.scans
    }

    /// The halfwords at `addr` and after it, the first low, where both are plain ROM.
    #[inline(always)]
    pub fn rom16_pair(&self, addr: u32) -> Option<u32> {
        let offset = (addr & 0x1FF_FFFE) as usize;
        if offset < gpio::PORT.end {
            return None;
        }
        let bytes = self.rom.get(offset..offset + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    /// What is from `addr` on, up to `len` bytes, as far as it is all plain ROM.
    pub fn plain(&self, addr: u32, len: usize) -> &[u8] {
        let offset = (addr & 0x1FF_FFFE) as usize;
        if offset < gpio::PORT.end || offset >= self.rom.len() {
            return &[];
        }
        &self.rom[offset..self.rom.len().min(offset + len)]
    }

    /// The word at `addr & !3`, as two halfword reads give it.
    #[inline(always)]
    pub fn rom32(&self, addr: u32) -> u32 {
        let offset = (addr & 0x1FF_FFFC) as usize;
        // Words that reach the GPIO port take the halfwords' way, as do those past the end.
        if !(gpio::PORT.start & !3..gpio::PORT.end).contains(&offset)
            && let Some(bytes) = self.rom.get(offset..offset + 4)
        {
            return u32::from_le_bytes(bytes.try_into().unwrap());
        }
        self.rom16(addr & !3) as u32 | (self.rom16((addr & !3) + 2) as u32) << 16
    }

    pub fn write_rom16(&mut self, addr: u32, value: u16) {
        let offset = (addr & 0x1FF_FFFE) as usize;
        if gpio::PORT.contains(&offset) && self.gpio.write(offset, value) {
            self.generation += 1;
        }
        if self.scans {
            self.reader.write16(offset, value);
        }
    }

    pub fn is_eeprom(&self, addr: u32) -> bool {
        self.kind == Kind::Eeprom
            && addr >> 24 == 0xD
            && (self.rom.len() <= EEPROM_LOW_ROM || addr & 0xFF_FF00 == 0xFF_FF00)
    }

    pub fn eeprom_read(&mut self) -> u16 {
        self.eeprom.read(&self.data[..self.eeprom_size])
    }

    pub fn eeprom_write(&mut self, value: u16) {
        if self
            .eeprom
            .write(&mut self.data[..self.eeprom_size], value & 1 != 0)
        {
            self.generation += 1;
        }
    }

    /// A DMA of `units` halfwords to the EEPROM: the length of its first request tells the size.
    pub fn eeprom_transfer(&mut self, units: u32) {
        if self.eeprom_size == 0 {
            self.eeprom_size = match units {
                9 | 73 => EEPROM_SMALL,
                17 | 81 => EEPROM_LARGE,
                _ => 0,
            };
        }
    }

    pub fn tilted(&self) -> bool {
        self.tilted
    }

    pub fn backup_read(&self, addr: u32) -> u8 {
        if self.tilted && Tilt::holds(addr) {
            return self.tilt.read(addr);
        }
        if self.scans && Reader::holds(addr) {
            return self.reader.read(addr);
        }
        match self.kind {
            Kind::None | Kind::Eeprom => 0xFF,
            Kind::Sram => self.data[addr as usize & (SRAM_SIZE - 1)],
            Kind::Flash64 | Kind::Flash128 => self.flash.read(&self.data, addr as usize & 0xFFFF),
        }
    }

    pub fn backup_write(&mut self, addr: u32, value: u8) {
        if self.tilted && Tilt::holds(addr) {
            return self.tilt.write(addr, value);
        }
        let changed = match self.kind {
            Kind::None | Kind::Eeprom => false,
            Kind::Sram => {
                let at = addr as usize & (SRAM_SIZE - 1);
                std::mem::replace(&mut self.data[at], value) != value
            }
            Kind::Flash64 | Kind::Flash128 => {
                self.flash
                    .write(&mut self.data, addr as usize & 0xFFFF, value)
            }
        };
        if changed {
            self.generation += 1;
        }
    }

    /// Changes whenever what the battery keeps does.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Moves the generation past `seen`, so a cartridge put back as it was earlier never shows
    /// a generation the host already saw with other contents.
    pub(crate) fn pass_generation(&mut self, seen: u64) {
        self.generation = self.generation.max(seen) + 1;
    }

    /// Goes on from the generation of `old`, which this takes the place of, moving past it when
    /// what the battery keeps differs by more than the time that passed.
    pub(crate) fn replaces(&mut self, old: &Cart) {
        let same = self.written() == old.written()
            && self.gpio.rtc.set_like(&old.gpio.rtc);
        self.generation = old.generation + u64::from(!same);
    }

    /// The save memory, unless it is blank: one the game only read is as good as none.
    fn written(&self) -> Option<&[u8]> {
        self.backup_bytes().filter(|save| save.iter().any(|&byte| byte != 0xFF))
    }

    pub fn backup_bytes(&self) -> Option<&[u8]> {
        match self.kind {
            Kind::None => None,
            Kind::Eeprom if self.eeprom_size == 0 => None,
            Kind::Eeprom => Some(&self.data[..self.eeprom_size]),
            _ => Some(&self.data),
        }
    }

    /// What the battery keeps, as a save file holds it, with the clock's footer once the game
    /// has used the clock. An EEPROM the game has yet to reach has no size to write.
    pub fn battery_save(&self) -> Option<Vec<u8>> {
        if self.kind == Kind::Eeprom && self.eeprom_size == 0 {
            return None;
        }
        let mut save = self.backup_bytes().map(<[u8]>::to_vec);
        if self.gpio.rtc.used() {
            self.gpio.rtc.footer(save.get_or_insert_with(Vec::new));
        }
        save
    }

    pub fn load_battery_save(&mut self, save: &[u8]) -> Result<(), SaveError> {
        let (save, footer) = match rtc::split_footer(save) {
            Some((rest, footer)) => (rest, Some(footer)),
            None => (save, None),
        };
        let size = match self.kind {
            Kind::None if save.is_empty() => 0,
            Kind::None => return Err(SaveError::NoBattery),
            Kind::Eeprom if matches!(save.len(), EEPROM_SMALL | EEPROM_LARGE) => save.len(),
            Kind::Eeprom => return Err(SaveError::WrongSize(save.len())),
            _ if save.len() == self.data.len() => save.len(),
            _ => return Err(SaveError::WrongSize(save.len())),
        };
        if self.kind == Kind::Eeprom {
            self.eeprom_size = size;
        }
        self.data[..size].copy_from_slice(save);
        if self.scans && size >= FLASH_BANK {
            ereader::calibrate(&mut self.data);
        }
        if let Some(footer) = footer {
            self.gpio.rtc.load_footer(footer);
        }
        self.generation += 1;
        Ok(())
    }

    /// A cartridge as this one was put in, for a state to be read into.
    pub fn fresh(&self) -> Self {
        Self::known(self.rom.clone(), self.kind, self.bootable, self.wireless)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FlashStep {
    #[default]
    Ready,
    Unlocked1,
    Unlocked2,
    Program,
    Bank,
}
crate::state::snapshot_enum!(FlashStep {
    Ready,
    Unlocked1,
    Unlocked2,
    Program,
    Bank
});

/// Flash with the 0x5555/0x2AAA command sequence (Panasonic 64 KiB, Macronix 128 KiB).
#[derive(Clone, Default)]
struct Flash {
    bank: usize,
    step: FlashStep,
    ids: bool,
    erasing: bool,
}
crate::state::snapshot!(Flash {
    bank: usize,
    step: FlashStep,
    ids: bool,
    erasing: bool,
});

impl Flash {
    fn read(&self, data: &[u8], at: usize) -> u8 {
        if self.ids && at < 2 {
            let ids = if data.len() > FLASH_BANK {
                [0xC2, 0x09]
            } else {
                [0x32, 0x1B]
            };
            return ids[at];
        }
        data[self.bank * FLASH_BANK + at]
    }

    /// Whether the contents changed.
    fn write(&mut self, data: &mut [u8], at: usize, value: u8) -> bool {
        let step = std::mem::replace(&mut self.step, FlashStep::Ready);
        match step {
            FlashStep::Ready if at == 0x5555 && value == 0xAA => self.step = FlashStep::Unlocked1,
            FlashStep::Ready if value == 0xF0 => self.ids = false,
            FlashStep::Unlocked1 if at == 0x2AAA && value == 0x55 => {
                self.step = FlashStep::Unlocked2;
            }
            FlashStep::Unlocked2 if self.erasing => {
                self.erasing = false;
                if at == 0x5555 && value == 0x10 {
                    data.fill(0xFF);
                    return true;
                }
                if value == 0x30 {
                    let start = self.bank * FLASH_BANK + (at & 0xF000);
                    data[start..start + 0x1000].fill(0xFF);
                    return true;
                }
            }
            FlashStep::Unlocked2 if at == 0x5555 => match value {
                0x90 => self.ids = true,
                0xF0 => self.ids = false,
                0x80 => self.erasing = true,
                0xA0 => self.step = FlashStep::Program,
                0xB0 if data.len() > FLASH_BANK => self.step = FlashStep::Bank,
                _ => {}
            },
            FlashStep::Program => {
                let at = self.bank * FLASH_BANK + at;
                return std::mem::replace(&mut data[at], value) != value;
            }
            FlashStep::Bank if at == 0 => self.bank = value as usize & 1,
            _ => {}
        }
        false
    }
}

/// The serial EEPROM, which DMA feeds a bit per halfword: a read request `11`, address, `0`;
/// a write `10`, address, 64 bits, `0`. A read then gives 4 junk bits and the 64.
#[derive(Clone, Default)]
struct Eeprom {
    request: u128,
    received: u32,
    /// The block being read out and how many bits are gone, or `None` when idle.
    reading: Option<(usize, u32)>,
}
crate::state::snapshot!(Eeprom {
    request: u128,
    received: u32,
    reading: Option<(usize, u32)>,
});

impl Eeprom {
    fn block(data: &[u8], address: u128) -> usize {
        address as usize % (data.len() / 8).max(1) * 8
    }

    fn read(&mut self, data: &[u8]) -> u16 {
        let Some((block, bit)) = self.reading else {
            return 1;
        };
        self.reading = if bit + 1 < 68 {
            Some((block, bit + 1))
        } else {
            None
        };
        if bit < 4 || data.is_empty() {
            return 0;
        }
        let bit = bit - 4;
        (data[block + bit as usize / 8] >> (7 - bit % 8)) as u16 & 1
    }

    /// Whether the contents changed.
    fn write(&mut self, data: &mut [u8], bit: bool) -> bool {
        self.request = self.request << 1 | bit as u128;
        self.received += 1;
        if self.received < 2 {
            return false;
        }
        let kind = self.request >> (self.received - 2);
        let address_bits = if data.len() == EEPROM_SMALL { 6 } else { 14 };
        match kind {
            0b11 if self.received == 2 + address_bits + 1 => {
                let address = self.request >> 1 & ((1 << address_bits) - 1);
                self.reading = Some((Self::block(data, address), 0));
                self.request = 0;
                self.received = 0;
            }
            0b10 if self.received == 2 + address_bits + 64 + 1 => {
                let address = self.request >> 65 & ((1 << address_bits) - 1);
                let block = Self::block(data, address);
                let value = (self.request >> 1) as u64;
                self.request = 0;
                self.received = 0;
                if data.is_empty() {
                    return false;
                }
                let bytes = value.to_be_bytes();
                let changed = data[block..block + 8] != bytes;
                data[block..block + 8].copy_from_slice(&bytes);
                return changed;
            }
            0b00 | 0b01 => {
                self.request = 0;
                self.received = 0;
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cart(id: &[u8]) -> Cart {
        let mut rom = vec![0; 0x200];
        rom[0x100..0x100 + id.len()].copy_from_slice(id);
        Cart::new(rom.into())
    }

    #[test]
    fn a_clock_alone_is_no_save_while_the_eeprom_is_yet_to_be_reached() {
        let mut clock = vec![];
        cart(b"SRAM_V").gpio.rtc.footer(&mut clock);
        let mut cart = cart(b"EEPROM_V");
        cart.gpio.rtc.load_footer(&clock);
        assert_eq!(cart.battery_save(), None);
        cart.load_battery_save(&[0; EEPROM_LARGE]).unwrap();
        assert_eq!(cart.battery_save().unwrap().len(), EEPROM_LARGE + clock.len());
    }

    #[test]
    fn a_cartridge_replaced_changes_its_save_by_more_than_the_time() {
        let at = |seconds: i64, ms: u64, byte: u8| {
            let mut footer = vec![];
            let mut cart = cart(b"SRAM_V");
            cart.gpio.rtc.footer(&mut footer);
            footer[8..16].copy_from_slice(&seconds.to_le_bytes());
            footer[16..24].copy_from_slice(&ms.to_le_bytes());
            let save = [vec![byte; 0x8000], footer].concat();
            cart.load_battery_save(&save).unwrap();
            cart
        };
        let old = at(1_000, 5_000_000, 1);
        for (mut new, changes) in [
            (at(1_000, 5_000_000, 1), false),
            (at(1_500, 5_530_000, 1), false),
            (at(1_500, 5_570_000, 1), true),
            (at(1_500, 5_000_000, 1), true),
            (at(1_000, 5_000_000, 2), true),
        ] {
            new.replaces(&old);
            assert_eq!(new.generation() > old.generation(), changes);
        }
    }

    #[test]
    fn a_save_fits_the_chip_the_rom_names() {
        for (id, len) in [
            (&b"SRAM_V113"[..], 0x8000),
            (b"FLASH_V126", 0x1_0000),
            (b"FLASH512_V131", 0x1_0000),
            (b"FLASH1M_V103", 0x2_0000),
            (b"EEPROM_V124", 0x200),
            (b"EEPROM_V124", 0x2000),
        ] {
            let kind = cart(id).kind;
            assert!(kind.save_fits(len), "{kind:?} takes {len}");
            assert!(
                kind.save_fits(len + rtc::FOOTER_LEN),
                "{kind:?} takes a clock's footer"
            );
            assert!(!kind.save_fits(len + 16), "{kind:?} refuses {}", len + 16);
            assert!(!kind.save_fits(len / 2), "{kind:?} refuses {}", len / 2);
        }
        assert!(!Kind::None.save_fits(0x8000));
        assert!(Kind::None.save_fits(rtc::FOOTER_LEN), "a clock alone");
    }

    #[test]
    fn a_rom_read_in_parts_names_the_chip_it_names_whole() {
        let mut rom = vec![0u8; 0x1000];
        rom[0x7FC..0x7FC + 9].copy_from_slice(b"FLASH1M_V");
        rom[0x900..0x906].copy_from_slice(b"SRAM_V");
        let part = 0x800;
        let found = (0..rom.len()).step_by(part).find_map(|at| {
            let end = (at + part + Kind::OVERLAP).min(rom.len());
            Kind::find(&rom[at..end], part)
        });
        assert_eq!(found, Some(Kind::detect(&rom)));
        assert_eq!(found, Some(Kind::Flash128), "an ID across two parts");
    }

    fn send(cart: &mut Cart, bits: &[u8]) {
        cart.eeprom_transfer(bits.len() as u32);
        for &bit in bits {
            cart.eeprom_write(bit as u16);
        }
    }

    fn bits(value: u64, count: u32) -> impl Iterator<Item = u8> {
        (0..count).rev().map(move |bit| (value >> bit & 1) as u8)
    }

    #[test]
    fn eeprom_keeps_a_block_and_reads_it_back() {
        let mut cart = cart(b"EEPROM_V124");
        let block = 0x2A5;
        let value = 0x0123_4567_89AB_CDEF;
        let write: Vec<u8> = [1, 0]
            .into_iter()
            .chain(bits(block, 14))
            .chain(bits(value, 64))
            .chain([0])
            .collect();
        send(&mut cart, &write);
        let read: Vec<u8> = [1, 1]
            .into_iter()
            .chain(bits(block, 14))
            .chain([0])
            .collect();
        send(&mut cart, &read);
        let got: Vec<u16> = (0..68).map(|_| cart.eeprom_read()).collect();
        assert_eq!(got[..4], [0; 4]);
        let back = got[4..].iter().fold(0, |word, &bit| word << 1 | bit as u64);
        assert_eq!(back, value);
        assert_eq!(cart.eeprom_read(), 1);
        assert_eq!(cart.battery_save().map(|save| save.len()), Some(0x2000));
    }

    #[test]
    fn flash_names_its_chip() {
        let mut cart = cart(b"FLASH1M_V103");
        for (at, value) in [(0x5555, 0xAA), (0x2AAA, 0x55), (0x5555, 0x90)] {
            cart.backup_write(0x0E00_0000 | at, value);
        }
        assert_eq!(
            [cart.backup_read(0x0E00_0000), cart.backup_read(0x0E00_0001)],
            [0xC2, 0x09]
        );
    }
}
