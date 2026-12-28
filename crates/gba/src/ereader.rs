//! The Card e-Reader's scanner: the camera a card is pulled past, and the chip that hands its
//! picture to the game a line at a time (GBATEK, "GBA Cart e-Reader I/O Ports").
//!
//! What GBATEK leaves open is guessed, and said so where it is: how fast the camera runs, how
//! bright paper and ink come out, and how fast a hand pulls the card.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::dotcode::{self, CardPart, Dots, Feed, Strip};

/// The camera's picture as the game takes it, and the bytes of a line.
const WIDTH: usize = 320;
const LINES: u16 = 246;
const LINE_BYTES: usize = WIDTH / 8;
/// The picture's 8 by 6 blocks, each with a boundary of its own between black and white.
const BLOCKS: usize = 48;
const BLOCK_WIDTH: usize = 40;
const BLOCK_HEIGHT: u16 = 41;

/// A line's time: 320 pixels with 0xC4 of blanking, the settings the reader's software gives the
/// camera. Its pixel clock is taken to be half of the 16 MHz it is fed.
const PIXEL: u64 = 2;
const LINE_TIME: u64 = (WIDTH as u64 + 0xC4) * PIXEL;
/// The pause between frames, set as 0x400 of a unit GBATEK leaves open. The software is busy for
/// some 5300 cycles after a frame's last line and misses any that come then, so a unit is taken
/// to be 8 cycles, which makes about 64 frames a second.
const FRAME_PAUSE: u64 = 0x400 * 8;

/// The camera sees 1000 pixels an inch, and cards are printed with 342.39 dots an inch.
const DOTS_PER_100K_PIXELS: usize = 34_239;
/// How far a card moves between frames, in pixels: half a block, so that each block is whole in
/// several frames, and a long strip is past in a second. A guess at a hand's.
const PULL: usize = 48;
/// Frames of blank card before each strip.
const LEAD: u8 = 20;

/// How bright paper and ink look, on either side of the boundaries the reader is calibrated to.
const PAPER: u8 = 0x50;
const INK: u8 = 0x10;

// E00FFB0h.
const DATA: u8 = 1;
const CLOCK: u8 = 1 << 1;
const OUTPUT: u8 = 1 << 2;
const LIGHT: u8 = 1 << 3;
const SCAN: u8 = 1 << 4;
const CAMERA_CLOCK: u8 = 1 << 5;
const POWER: u8 = 1 << 6;
const SCANNING: u8 = LIGHT | SCAN | CAMERA_CLOCK | POWER;
// E00FFB1h.
const LINE_READY: u8 = 1 << 1;
const KEPT: u8 = 1 << 4 | 1 << 5;
const ALWAYS_HIGH: u8 = 1 << 7;

const NEVER: u64 = u64::MAX;

/// Where the calibration is in the flash, and again as a copy.
const CALIBRATION: [usize; 2] = [0xD000, 0xE000];
const CALIBRATION_ID: &[u8] = b"Card-E Reader 2001\0\0";

/// The camera's own registers, reached over two wires as I2C's are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Wire {
    #[default]
    Idle,
    Command,
    Index,
    Write,
    Read,
}
crate::state::snapshot_enum!(Wire {
    Idle,
    Command,
    Index,
    Write,
    Read
});

#[derive(Clone)]
struct Camera {
    registers: [u8; 0x80],
    wire: Wire,
    index: u8,
    byte: u8,
    /// Clocks since the byte under way began.
    bits: u8,
    /// What the camera leaves the data line at: low to pull it down.
    out: bool,
}
crate::state::snapshot!(Camera {
    registers: [u8; 0x80],
    wire: Wire,
    index: u8,
    byte: u8,
    bits: u8,
    out: bool,
});

impl Default for Camera {
    fn default() -> Self {
        let mut registers = [0; 0x80];
        registers[0] = 0x12;
        Self {
            registers,
            wire: Wire::Idle,
            index: 0,
            byte: 0,
            bits: 0,
            out: true,
        }
    }
}

impl Camera {
    /// The console's end of the two wires went from `was` to `is`, each (clock, data, output).
    fn wires(&mut self, was: (bool, bool, bool), is: (bool, bool, bool)) {
        match (was.0, is.0) {
            (true, true) if was.2 && is.2 && was.1 != is.1 => {
                // Data moving while the clock is high starts a command, or ends one.
                self.wire = if is.1 { Wire::Idle } else { Wire::Command };
                self.bits = 0;
                self.out = true;
            }
            (false, true) => self.rise(if is.2 { is.1 } else { self.out }),
            (true, false) => self.fall(),
            _ => {}
        }
    }

    fn rise(&mut self, data: bool) {
        self.bits = self.bits.wrapping_add(1);
        if self.bits <= 8 {
            if self.wire != Wire::Read {
                self.byte = self.byte << 1 | data as u8;
            }
        } else if self.wire == Wire::Read && data {
            // The console wants no more.
            self.wire = Wire::Idle;
        }
    }

    fn fall(&mut self) {
        match (self.wire, self.bits) {
            (Wire::Idle, _) => {
                self.bits = 0;
                self.out = true;
            }
            (_, 9) => {
                self.bits = 0;
                self.out = true;
                if self.wire == Wire::Read {
                    self.byte = self.registers[self.index as usize & 0x7F];
                    self.index = self.index.wrapping_add(1);
                    self.out = self.byte & 0x80 != 0;
                }
            }
            (Wire::Read, 8) => self.out = true,
            (Wire::Read, bits) => self.out = self.byte << (bits & 7) & 0x80 != 0,
            (_, 8) => self.took(),
            _ => {}
        }
    }

    /// Takes a whole byte, and pulls the line low to say so.
    fn took(&mut self) {
        self.out = false;
        self.wire = match (self.wire, self.byte) {
            (Wire::Command, 0x22) => Wire::Index,
            (Wire::Command, 0x23) => Wire::Read,
            (Wire::Index, index) => {
                self.index = index;
                Wire::Write
            }
            (Wire::Write, value) => {
                match self.index & 0x7F {
                    0x00 | 0x57..=0x5A => {}
                    at @ 0x53..=0x55 => self.registers[at as usize] = value & 3,
                    at => self.registers[at as usize] = value,
                }
                self.index = self.index.wrapping_add(1);
                Wire::Write
            }
            _ => {
                self.out = true;
                Wire::Idle
            }
        };
    }
}

/// The card being pulled past the camera.
#[derive(Clone)]
struct Pull {
    strip: Strip,
    dots: Arc<Dots>,
    /// Pixels the picture's left edge is past the strip's, less `WIDTH`: 0 with the strip about
    /// to come in at the right.
    at: usize,
}

impl Pull {
    /// Pixels the strip goes by in: where `at` ends.
    fn length(&self) -> usize {
        WIDTH + self.dots.width * 100_000 / DOTS_PER_100K_PIXELS
    }
}

#[derive(Clone)]
pub struct Reader {
    control: u8,
    status: u8,
    light: u16,
    boundaries: [u8; BLOCKS],
    /// DF80000h and DFA0000h.
    spare: u16,
    reset: u16,
    camera: Camera,
    /// When the next line is ready, or `NEVER`.
    due: u64,
    next_line: u16,
    line: [u8; LINE_BYTES],
    /// Whether the game was late for a line of this frame.
    missed: bool,
    /// The last frame's brightest pixel by block and its darkest, and this frame's so far.
    brightest: [u8; BLOCKS],
    darkest: u8,
    brightest_yet: [u8; BLOCKS],
    darkest_yet: u8,

    // What a person holds, which a state doesn't keep.
    waiting: VecDeque<Strip>,
    pull: Option<Pull>,
    lead: u8,
    feed: Feed,
    /// Strips that came whole in parts since [`Reader::take_waiting`].
    fed: usize,
}
crate::state::snapshot!(Reader {
    control: u8,
    status: u8,
    light: u16,
    boundaries: [u8; BLOCKS],
    spare: u16,
    reset: u16,
    camera: Camera,
    due: u64,
    next_line: u16,
    line: [u8; LINE_BYTES],
    missed: bool,
    brightest: [u8; BLOCKS],
    darkest: u8,
    brightest_yet: [u8; BLOCKS],
    darkest_yet: u8,
} skip { waiting, pull, lead, feed, fed });

impl Default for Reader {
    fn default() -> Self {
        Self {
            control: 0,
            status: 0,
            light: 0,
            boundaries: [0; BLOCKS],
            spare: 0,
            reset: 0,
            camera: Camera::default(),
            due: NEVER,
            next_line: 0,
            line: [0; LINE_BYTES],
            missed: false,
            brightest: [0; BLOCKS],
            darkest: 0,
            brightest_yet: [0; BLOCKS],
            darkest_yet: 0,
            waiting: VecDeque::new(),
            pull: None,
            lead: LEAD,
            feed: Feed::default(),
            fed: 0,
        }
    }
}

impl Reader {
    /// Whether the game is the reader's own: its game code starts with P. A DS PassMe's image
    /// has one that does too.
    pub fn wired(rom: &[u8]) -> bool {
        matches!(rom.get(0xAC..0xB0), Some(code) if code[0] == b'P' && code != b"PASS")
    }

    /// Whether `addr` in the SRAM range is one of the scanner's registers rather than flash.
    pub fn holds(addr: u32) -> bool {
        addr & 0xFFFF >= 0xFF80
    }

    /// Puts a strip behind those waiting to be pulled through.
    pub fn insert(&mut self, strip: Strip) {
        self.waiting.push_back(strip);
    }

    /// Takes some of a strip that comes in parts.
    pub fn feed(&mut self, part: &CardPart) {
        if let Some(strip) = self.feed.take(part) {
            self.fed += 1;
            self.insert(strip);
        }
    }

    pub fn fed(&self) -> usize {
        self.fed
    }

    /// Lets go of a strip that came only in part.
    pub fn stop_feed(&mut self) {
        self.feed = Feed::default();
    }

    /// Strips not yet pulled all the way through.
    pub fn cards(&self) -> usize {
        self.waiting.len() + self.pull.is_some() as usize
    }

    /// The strips not yet pulled all the way through, taken back, so that nothing is in hand,
    /// as in a console a state was just loaded into.
    pub fn take_waiting(&mut self) -> Vec<Strip> {
        self.start_over();
        self.feed = Feed::default();
        self.fed = 0;
        std::mem::take(&mut self.waiting).into()
    }

    /// The cards a person holds go from `from`'s reader to this one, whose game has seen
    /// nothing of one partly through.
    pub fn take_cards(&mut self, from: &mut Self) {
        self.waiting = from.take_waiting().into();
    }

    /// Takes a strip partly through back out, to go through from its start.
    fn start_over(&mut self) {
        if let Some(pull) = self.pull.take() {
            self.waiting.push_front(pull.strip);
        }
        self.lead = LEAD;
    }

    pub fn due(&self) -> u64 {
        self.due
    }

    /// Whether what a state gave is something to run on from at `now`.
    pub fn sane(&self, now: u64) -> bool {
        self.next_line <= LINES
            && (now.saturating_sub(LINE_TIME)..=now + 2 * (FRAME_PAUSE + LINE_TIME)).contains(&self.due)
    }

    /// Reads the cartridge's bus past its ROM, at `offset` from its start; `None` where nothing
    /// answers.
    pub fn read16(&self, offset: usize) -> Option<u16> {
        match offset >> 17 {
            0xFC => Some(self.spare),
            0xFD => Some(self.reset | 1 << 2),
            0xFE => Some(match offset & 0xFE {
                at @ ..0x28 => u16::from_le_bytes([self.line[at], self.line[at + 1]]),
                at @ 0x28..0x88 => self.brightest[(at - 0x28) / 2] as u16,
                0x88 => self.darkest as u16,
                _ => 0,
            }),
            _ => None,
        }
    }

    pub fn write16(&mut self, offset: usize, value: u16) {
        match offset >> 17 {
            0xFC => self.spare = value & 0xF,
            0xFD => self.reset = value & 0x10A,
            _ => {}
        }
    }

    pub fn read(&self, addr: u32) -> u8 {
        match addr as usize & 0x3F {
            block @ ..BLOCKS => self.boundaries[block],
            0x30 if self.control & OUTPUT == 0 => self.control & !DATA | self.camera.out as u8,
            0x30 => self.control,
            0x31 => self.status | ALWAYS_HIGH,
            0x32 => self.light as u8,
            0x33 => (self.light >> 8) as u8,
            _ => 0,
        }
    }

    /// Writes a register at `now`, which may change when the next line is `due`.
    pub fn write(&mut self, addr: u32, value: u8, now: u64) {
        match addr as usize & 0x3F {
            block @ ..BLOCKS => self.boundaries[block] = value & 0x7F,
            0x30 => self.write_control(value & 0x7F, now),
            0x31 => {
                let ready = self.status & value & LINE_READY;
                let took = self.status & LINE_READY != 0 && ready == 0;
                self.status = value & KEPT | ready;
                if took && self.next_line == LINES && !self.missed {
                    self.pull_on();
                }
            }
            0x32 => self.light = self.light & 0xFF00 | value as u16,
            0x33 => self.light = self.light & 0xFF | (value as u16) << 8,
            _ => {}
        }
    }

    fn write_control(&mut self, value: u8, now: u64) {
        let was = std::mem::replace(&mut self.control, value);
        let wires = |control: u8| {
            (control & CLOCK != 0, control & DATA != 0, control & OUTPUT != 0)
        };
        self.camera.wires(wires(was), wires(value));
        if value & POWER == 0 && was & POWER != 0 {
            self.camera = Camera::default();
            // The game is done looking: with a strip it saw most of, but not with one that came
            // in while it was still busy with the one before.
            self.pull.take_if(|pull| 2 * pull.at > pull.length());
            self.start_over();
        }
        let (was, is) = (was & SCANNING == SCANNING, value & SCANNING == SCANNING);
        if is && !was {
            // From the top, whichever of the bits came last.
            self.due = now + FRAME_PAUSE + LINE_TIME;
            self.next_line = 0;
        } else if !is {
            self.due = NEVER;
        }
    }

    /// Takes the line due from the camera: whether it interrupts the console.
    pub fn take_line(&mut self) -> bool {
        if self.next_line == LINES {
            self.next_line = 0;
        }
        let y = self.next_line;
        if y == 0 {
            self.missed = false;
            self.brightest_yet = [0; BLOCKS];
            self.darkest_yet = 0x7F;
        }
        self.look(y);
        self.next_line += 1;
        self.due += LINE_TIME;
        if self.next_line == LINES {
            self.due += FRAME_PAUSE;
            self.brightest = self.brightest_yet;
            self.darkest = self.darkest_yet;
        }
        let late = self.status & LINE_READY != 0;
        self.missed |= late;
        self.status |= LINE_READY;
        !late
    }

    fn look(&mut self, y: u16) {
        // The strip lies along the middle of the picture, white card above and below it.
        const TOP: usize = (LINES as usize - dotcode::HEIGHT * 100_000 / DOTS_PER_100K_PIXELS) / 2;
        let row = (y as usize)
            .checked_sub(TOP)
            .map(|down| down * DOTS_PER_100K_PIXELS / 100_000)
            .filter(|&row| row < dotcode::HEIGHT);
        let dots = self.pull.as_ref().zip(row).map(|(pull, row)| (pull.dots.row(row), pull.at));
        let first_block = (y / BLOCK_HEIGHT) as usize * 8;
        self.line = [0; LINE_BYTES];
        for x in 0..WIDTH {
            let black = dots.is_some_and(|(row, at)| {
                (at + x)
                    .checked_sub(WIDTH)
                    .and_then(|x| row.get(x * DOTS_PER_100K_PIXELS / 100_000))
                    .is_some_and(|&black| black)
            });
            let seen = match (self.light, black) {
                (0, _) => 0,
                (_, true) => INK,
                (_, false) => PAPER,
            };
            // Blocks count from the right, and a line's leftmost pixel is in its last byte.
            let block = first_block + 7 - x / BLOCK_WIDTH;
            self.brightest_yet[block] = self.brightest_yet[block].max(seen);
            self.darkest_yet = self.darkest_yet.min(seen);
            // GBATEK has black as 0, but the software looks for sync marks made of ones.
            if seen <= self.boundaries[block] {
                self.line[LINE_BYTES - 1 - x / 8] |= 1 << (x % 8);
            }
        }
    }

    /// The game took all of a frame, so the card moves on: it waits for a game that is slower,
    /// which no real one does, so that no part goes by unseen.
    fn pull_on(&mut self) {
        if let Some(pull) = &mut self.pull {
            pull.at += PULL;
            if pull.at > pull.length() {
                self.pull = None;
                self.lead = LEAD;
            }
        } else if self.lead > 0 {
            self.lead -= 1;
        } else if let Some(strip) = self.waiting.pop_front() {
            self.pull = Some(Pull { dots: Arc::new(strip.dots()), strip, at: 0 });
        }
    }
}

/// Writes the calibration a reader leaves the factory with into `flash` when it has none, as the
/// software needs one: a dump of the ROM alone doesn't bring it. The values are the middle of
/// those GBATEK gives.
pub fn calibrate(flash: &mut [u8]) {
    if CALIBRATION.iter().any(|&at| flash[at..].starts_with(CALIBRATION_ID)) {
        return;
    }
    let mut sector = [0u8; 0x1000];
    sector[..CALIBRATION_ID.len()].copy_from_slice(CALIBRATION_ID);
    let data = &mut sector[0x16..0x56];
    for (block, boundary) in data[..BLOCKS].iter_mut().enumerate() {
        // From 28h at the picture's edges to 34h in its middle.
        let (x, y) = (block % 8, block / 8);
        let inwards = x.min(7 - x).min(y.min(5 - y) + 1);
        *boundary = 0x28 + 4 * inwards as u8;
    }
    data[0x30] = 0x1B;
    data[0x31] = 0x0B;
    data[0x32..0x34].copy_from_slice(&0x0C00u16.to_le_bytes());
    data[0x38] = 0x77;
    data[0x3C] = 1;
    let sum: u32 = sector
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]) as u32)
        .sum();
    let check = !(sum + (sum >> 16)) as u16;
    sector[0x14..0x16].copy_from_slice(&check.to_le_bytes());
    for at in CALIBRATION {
        flash[at..at + sector.len()].copy_from_slice(&sector);
    }
}
