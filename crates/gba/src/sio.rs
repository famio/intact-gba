//! The serial port with nothing plugged in: its registers, and transfers the GBA clocks itself,
//! which shift in all ones.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Normal8,
    Normal32,
    Multi,
    Uart,
    Gpio,
    JoyBus,
}

pub const SIOCNT: usize = 0x128;
/// Cycles a transfer takes beyond its bits: what the mGBA suite's SIO timings leave when the
/// console's own BIOS waits for them.
const START_UP: u64 = 5;
const START: u16 = 1 << 7;
pub const IRQ: u16 = 1 << 14;

pub(crate) fn mode(siocnt: u16, rcnt: u16) -> Mode {
    match (rcnt >> 14, siocnt >> 12 & 3) {
        (2, _) => Mode::Gpio,
        (3, _) => Mode::JoyBus,
        (_, 0) => Mode::Normal8,
        (_, 1) => Mode::Normal32,
        (_, 2) => Mode::Multi,
        _ => Mode::Uart,
    }
}

/// What a read of the register at `offset` gives, from what was last written to each.
pub fn read(offset: usize, written: impl Fn(usize) -> u16) -> u16 {
    let siocnt = written(SIOCNT);
    let rcnt = written(0x134);
    let mode = mode(siocnt, rcnt);
    match offset {
        0x120 | 0x122 if mode == Mode::Normal32 => written(offset),
        0x128 => siocnt & 0x7F8F | if mode == Mode::Uart { 0x20 } else { 0 },
        0x12A if mode != Mode::Uart => written(offset),
        0x134 => {
            let pins = match mode {
                Mode::Normal8 | Mode::Normal32 => 0x1F5,
                Mode::JoyBus => 0x1FC,
                _ => 0x1FF,
            };
            let general = if rcnt & 0x8000 != 0 { 0xC000 } else { 0 };
            rcnt & (general | pins)
        }
        0x140 => written(offset) & 0x40,
        _ => 0,
    }
}

/// How long a transfer started by writing `siocnt` takes, if it ever ends: only one the GBA
/// clocks itself in normal mode does.
pub fn transfer_cycles(siocnt: u16, rcnt: u16) -> Option<u64> {
    let bits = match mode(siocnt, rcnt) {
        Mode::Normal8 => 8,
        Mode::Normal32 => 32,
        _ => return None,
    };
    (siocnt & START != 0 && siocnt & 1 != 0)
        .then(|| bits * if siocnt & 2 != 0 { 8 } else { 64 } + START_UP)
}

/// The registers a transfer that ends writes, as (offset, value), given what came in.
pub fn finish(
    siocnt: u16,
    rcnt: u16,
    incoming: u32,
    written: impl Fn(usize) -> u16,
) -> Vec<(usize, u16)> {
    let mut writes = vec![(SIOCNT, siocnt & !START)];
    match mode(siocnt, rcnt) {
        Mode::Normal8 => writes.push((0x12A, written(0x12A) & 0xFF00 | incoming as u16 & 0xFF)),
        Mode::Normal32 => {
            writes.extend([(0x120, incoming as u16), (0x122, (incoming >> 16) as u16)])
        }
        _ => {}
    }
    writes
}
