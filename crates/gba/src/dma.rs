//! The four DMA channels' registers and what each has latched; `System` runs the transfers.

pub const ENABLE: u16 = 1 << 15;
pub const IRQ: u16 = 1 << 14;
pub const WORD: u16 = 1 << 10;
pub const REPEAT: u16 = 1 << 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Timing {
    Immediate,
    VBlank,
    HBlank,
    /// Sound FIFO for channels 1 and 2, video capture for 3.
    Special,
}

#[derive(Clone, Default)]
pub struct Dma {
    pub source: u32,
    pub destination: u32,
    pub count: u16,
    pub control: u16,
    /// The addresses and units left, latched when it is enabled.
    pub at_source: u32,
    pub at_destination: u32,
    pub left: u32,
    /// The last unit it moved, which its reads of nothing give.
    pub latch: u32,
}

crate::state::snapshot!(Dma {
    source: u32,
    destination: u32,
    count: u16,
    control: u16,
    at_source: u32,
    at_destination: u32,
    left: u32,
    latch: u32,
});

impl Dma {
    pub fn timing(&self) -> Timing {
        match self.control >> 12 & 3 {
            0 => Timing::Immediate,
            1 => Timing::VBlank,
            2 => Timing::HBlank,
            _ => Timing::Special,
        }
    }

    /// Whether it is on and set to `Special`: video capture, on channel 3.
    pub fn captures(&self) -> bool {
        self.control & ENABLE != 0 && self.timing() == Timing::Special
    }

    /// The units a transfer moves, as the count register gives it.
    pub fn units(&self, index: usize) -> u32 {
        match (index, self.count) {
            (3, 0) => 0x1_0000,
            (_, 0) => 0x4000,
            (3, n) => n as u32,
            (_, n) => n as u32 & 0x3FFF,
        }
    }

    pub fn set_control(&mut self, index: usize, value: u16) -> bool {
        let started = self.control & ENABLE == 0 && value & ENABLE != 0;
        // Only channel 3 can wait on the cartridge.
        self.control = value & if index == 3 { 0xFFE0 } else { 0xF7E0 };
        if started {
            let align = if value & WORD != 0 { !3 } else { !1 };
            let source_mask = if index == 0 { 0x07FF_FFFF } else { 0x0FFF_FFFF };
            let destination_mask = if index == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
            self.at_source = self.source & source_mask & align;
            self.at_destination = self.destination & destination_mask & align;
            self.left = self.units(index);
        }
        started
    }
}
