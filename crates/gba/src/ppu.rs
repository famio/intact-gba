//! The picture: display registers, palette, VRAM and OAM, and the line being drawn.

use std::ops::Range;

mod changes;
mod fetch;
mod render;

use changes::Changes;
pub use render::fine::{FineScene, MOST_FINE};

/// The screen's width in pixels.
pub const WIDTH: usize = 240;
/// The screen's height in pixels.
pub const HEIGHT: usize = 160;
pub const LINES: u16 = 228;
pub const CYCLES_PER_LINE: u64 = 1232;
/// Where in a line the HBlank flag rises, after the visible part's 960 cycles: 1007 cycles after
/// VCOUNT steps and the flag falls (NanoBoyAdvance's hw-test status-irq-dma, taken on the
/// console; GBATEK's 1006 has the line start a cycle late).
pub const HBLANK_CYCLE: u64 = 1007;
/// The VCOUNT match flag follows VCOUNT this long after (the same test's).
pub const MATCH_LAG: u64 = 1;
const CYCLES_PER_DOT: u64 = 4;

pub const DISPCNT: usize = 0x00;
pub const DISPSTAT: usize = 0x04;
pub const VCOUNT: usize = 0x06;
const GREENSWAP: usize = 0x02;
/// DISPCNT's bits that turn the backgrounds and objects on, and forced blank.
const ENABLES: u16 = 0x1F00;
const BLANK: u16 = 0x80;
const BG2PB: usize = 0x22;
const BG2X: usize = 0x28;
const BG3X: usize = 0x38;
/// A line takes the affine backgrounds' reference points written before it as it starts; a
/// write that lands this many cycles in is still in time (hw-test bgx's picture of the console:
/// one 1 in is, one 3 in isn't).
const POINT_LATCH: u64 = 1;
/// One without a new point steps by PB and PD, as written up to this many cycles in (hw-test
/// bgpd's: a write 7 in counts, one 9 in doesn't).
const STEP_LATCH: u64 = 7;
/// When a line's first pixel goes out, by which green swap has to be set to reach it, the
/// others following a dot apart (hw-test greenswap's: a write 397 cycles in misses pixel 84 and
/// reaches pixel 85, which 57 to 60 give).
const FIRST_PIXEL_OUT: u64 = 58;

pub const VBLANK_FLAG: u16 = 1;
pub const HBLANK_FLAG: u16 = 2;
pub const MATCH_FLAG: u16 = 4;
pub const VBLANK_IRQ: u16 = 1 << 3;
pub const HBLANK_IRQ: u16 = 1 << 4;
pub const MATCH_IRQ: u16 = 1 << 5;

/// `Ppu::exposed` before it is worked out.
const ALL: Range<u32> = 0..u32::MAX;

#[derive(Clone)]
pub struct Ppu {
    /// 0x04000000-0x04000057 as written, by halfword.
    pub regs: [u16; 0x2C],
    pub palette: Box<[u8; 0x400]>,
    pub vram: Box<[u8; 0x1_8000]>,
    pub oam: Box<[u8; 0x400]>,
    pub vcount: u16,
    /// DISPSTAT's flags: VBlank, HBlank and VCOUNT match.
    pub status: u16,
    /// The match flag as the line before had it, which shows for `MATCH_LAG` into this one.
    matched: u16,
    /// DISPCNT at the last two H-blanks; see `dispcnt`.
    enabled: [u16; 2],
    /// When the current line started, and how far along it is drawn.
    pub line_start: u64,
    drawn: usize,
    /// The affine backgrounds' reference points as the hardware steps them line by line.
    affine: [[i32; 2]; 2],
    /// Which coordinates of those points were written since a line last took them, and which
    /// this line stepped, a bit each: X and Y of BG2, then of BG3.
    points_written: u8,
    points_stepped: u8,
    /// The pixels of the line that go out with green swap on, by bit, up to `green_to`.
    green: [u64; 4],
    green_to: usize,
    /// The steps in which the objects of the line that started being read at `objects_from` are
    /// read from OAM and from VRAM, worked out when an access first needs them.
    oam_steps: fetch::Steps,
    object_steps: fetch::Steps,
    objects_from: u64,
    /// Whether the objects of the next line, or once that has started its own, were read only
    /// until H-blank, as DISPCNT keeps it free.
    objects_cut: bool,
    /// When the backgrounds are read, once worked out for the registers as they are.
    fetches: Option<u32>,
    /// While they are, how long a halfword and a word for their VRAM wait by when they come, as
    /// `fetches` counts.
    stalls: [[u8; 2]; 32],
    /// For how many cycles from `BACKGROUNDS` of this line on `stalls` tells all there is to
    /// know, as far as that is worked out, and whether nothing in this line waits at all.
    stalls_hold: u64,
    stalls_none: bool,
    /// Outside this stretch of VRAM nothing written shows in the rest of the line.
    exposed: Range<u32>,
    scratch: Box<render::Scratch>,
    pub frame: Vec<u8>,
    changes: Changes,
    /// A count of the changes to the registers.
    register_changes: u64,
    /// What each line of `frame` was last drawn from in one go, if it was, and how many changes
    /// to the registers and memories there had been when it last had to be.
    drawn_from: Box<[Option<(u64, LineInputs)>; HEIGHT]>,
    /// For a finer picture, while a host wants one.
    pub(crate) fine: Option<Box<render::fine::Fine>>,
}

/// All a line's picture depends on, other than the line's number.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LineInputs {
    regs: [u16; 0x2C],
    affine: [[i32; 2]; 2],
    /// The last change to what of the palette, VRAM and OAM it may show.
    changed: u64,
    objects_cut: bool,
}

crate::state::snapshot!(Ppu {
    regs: [u16; 0x2C],
    palette: Box<[u8; 0x400]>,
    vram: Box<[u8; 0x1_8000]>,
    oam: Box<[u8; 0x400]>,
    vcount: u16,
    status: u16,
    matched: u16,
    enabled: [u16; 2],
    line_start: u64,
    drawn: usize,
    affine: [[i32; 2]; 2],
    points_written: u8,
    points_stepped: u8,
    green: [u64; 4],
    green_to: usize,
    oam_steps: fetch::Steps,
    object_steps: fetch::Steps,
    objects_from: u64,
    objects_cut: bool,
    frame: Vec<u8>,
} skip { fetches, stalls, stalls_hold, stalls_none, exposed, scratch, changes, register_changes, drawn_from, fine });

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    pub fn new() -> Self {
        // The affine backgrounds start unscaled.
        let mut regs = [0; 0x2C];
        for pa_pd in [0x20, 0x26, 0x30, 0x36] {
            regs[pa_pd >> 1] = 0x100;
        }
        Self {
            regs,
            palette: Box::new([0; 0x400]),
            vram: Box::new([0; 0x1_8000]),
            oam: Box::new([0; 0x400]),
            vcount: 0,
            status: 0,
            matched: 0,
            enabled: [0; 2],
            line_start: 0,
            drawn: 0,
            affine: [[0; 2]; 2],
            points_written: 0,
            points_stepped: 0,
            green: [0; 4],
            green_to: 0,
            oam_steps: Default::default(),
            object_steps: Default::default(),
            objects_from: u64::MAX,
            objects_cut: false,
            fetches: None,
            stalls: [[0; 2]; 32],
            stalls_hold: 0,
            stalls_none: false,
            exposed: ALL,
            scratch: render::Scratch::new(),
            frame: vec![0; WIDTH * HEIGHT * 4],
            changes: Changes::new(),
            register_changes: 0,
            drawn_from: Box::new([None; HEIGHT]),
            fine: None,
        }
    }

    /// Takes one just made to line `vcount`, started at `at`, in a frame all in forced blank.
    pub fn started_up(&mut self, vcount: u16, at: u64) {
        self.regs[DISPCNT >> 1] = BLANK;
        self.enabled = [BLANK; 2];
        self.frame.fill(0xFF);
        for line in 0..=vcount {
            self.start_line(line, at);
        }
    }

    pub fn reg(&self, offset: usize) -> u16 {
        self.regs[offset >> 1]
    }

    /// DISPCNT as the picture goes by it. Backgrounds and objects turned on, and forced blank
    /// turned off, in H-blank skip two lines and show from the next (hw-test dispcnt-latch,
    /// taken on the console); the other way round they do at once. Turned on early in a line,
    /// as hw-test ram-access-timing has it, they skip only the one after. Where in the line the
    /// one turns into the other isn't known: here, at H-blank.
    fn dispcnt(&self) -> u16 {
        let [last, before] = self.enabled;
        self.reg(DISPCNT) & (last & before | !ENABLES) | (last | before) & BLANK
    }

    /// DISPSTAT as read at `now`.
    pub fn dispstat(&self, now: u64) -> u16 {
        let status = if self.match_comes(now) {
            self.status & !MATCH_FLAG | self.matched
        } else {
            self.status
        };
        self.reg(DISPSTAT) & 0xFF38 | status
    }

    /// Whether the match flag still is the last line's.
    pub fn match_comes(&self, now: u64) -> bool {
        now < self.line_start + MATCH_LAG
    }

    /// Draws the current line up to where the beam is at `now`.
    pub fn catch_up(&mut self, now: u64) {
        if self.drawn < WIDTH && (self.vcount as usize) < HEIGHT {
            let into_line = now - self.line_start;
            let x = ((into_line / CYCLES_PER_DOT) as usize).min(WIDTH);
            // No pixel is out yet while a line may still take what is written for all of it.
            if x > self.drawn && into_line > STEP_LATCH {
                self.draw_span(self.drawn, x);
                self.drawn = x;
            }
        }
    }

    /// Whether some of a line is still to be drawn, which what is written now may show in.
    #[inline(always)]
    fn drawing(&self) -> bool {
        self.drawn < WIDTH && (self.vcount as usize) < HEIGHT
    }

    /// Writes VRAM's halfword at `offset`; the line is drawn first as far as the beam is if the
    /// rest of it can show the difference.
    #[inline(always)]
    pub fn write_vram16(&mut self, offset: usize, value: u16, now: u64) {
        let half = &mut self.vram[offset & !1..][..2];
        // Games write a lot that is there already.
        if *half != value.to_le_bytes() {
            if self.exposed.contains(&(offset as u32)) {
                self.vram_changes(offset, now);
            }
            self.changes.vram(offset);
            self.vram[offset & !1..][..2].copy_from_slice(&value.to_le_bytes());
        }
    }

    /// The same for the word there.
    #[inline(always)]
    pub fn write_vram32(&mut self, offset: usize, value: u32, now: u64) {
        let word = &mut self.vram[offset & !3..][..4];
        if *word != value.to_le_bytes() {
            if self.exposed.contains(&(offset as u32)) {
                self.vram_changes(offset & !3, now);
            }
            self.changes.vram(offset);
            self.vram[offset & !3..][..4].copy_from_slice(&value.to_le_bytes());
        }
    }

    /// Writes the halfword or word at `offset` of VRAM if the rest of the line shows nothing of
    /// it; whether it did.
    #[inline(always)]
    pub fn write_unseen<const SIZE: usize>(&mut self, offset: usize, value: u32) -> bool {
        // As a word, or a halfword in one: bytes to compare would go by way of the stack.
        let there = &mut self.vram[offset & !(SIZE - 1)..][..SIZE];
        let mut old = [0; 4];
        old[..SIZE].copy_from_slice(there);
        let value = if SIZE == 4 { value } else { value & 0xFFFF };
        if u32::from_le_bytes(old) != value {
            if self.exposed.contains(&(offset as u32)) {
                return false;
            }
            there.copy_from_slice(&value.to_le_bytes()[..SIZE]);
            self.changes.vram(offset);
        }
        true
    }

    #[inline(never)]
    fn vram_changes(&mut self, offset: usize, now: u64) {
        if self.drawing() && !self.unseen(offset..offset + 1) {
            self.catch_up(now);
        }
        self.exposed = if self.drawing() { self.exposed() } else { 0..0 };
    }

    /// Has what goes by the registers worked out again.
    fn registers_changed(&mut self) {
        self.fetches = None;
        (self.stalls_hold, self.stalls_none) = (0, false);
        self.exposed = ALL;
    }

    /// Finishes the visible part of the line, at HBlank.
    pub fn finish_line(&mut self) {
        self.draw_rest();
        if self.fine.is_some() {
            self.keep_line();
        }
        self.latch_objects_cut();
        let enabled = [self.reg(DISPCNT), self.enabled[0]];
        if self.enabled != enabled {
            let shown = self.dispcnt();
            self.enabled = enabled;
            self.register_changes += 1;
            if self.dispcnt() != shown {
                self.registers_changed();
            }
        }
    }

    fn draw_rest(&mut self) {
        if (self.vcount as usize) < HEIGHT {
            if self.drawn < WIDTH {
                self.draw_span(self.drawn, WIDTH);
                self.drawn = WIDTH;
            }
            self.swap_greens_to(WIDTH);
            if self.green.iter().fold(0, |any, on| any | on) != 0 {
                self.swap_greens();
            }
        }
    }

    /// Settles green swap for the line's pixels before `x`, as the register has it.
    fn swap_greens_to(&mut self, x: usize) {
        if self.reg(GREENSWAP) & 1 != 0 {
            for x in self.green_to..x {
                self.green[x / 64] |= 1 << (x % 64);
            }
        }
        self.green_to = self.green_to.max(x);
    }

    /// Gives each pixel in `green` the green of the other of its pair, as GBATEK has it.
    #[cold]
    fn swap_greens(&mut self) {
        let y = self.vcount as usize;
        let row = &mut self.frame[y * WIDTH * 4..][..WIDTH * 4];
        for pair in 0..WIDTH / 2 {
            let on = self.green[pair / 32] >> (pair % 32 * 2);
            let greens = [row[pair * 8 + 1], row[pair * 8 + 5]];
            for i in 0..2 {
                if on >> i & 1 != 0 {
                    row[pair * 8 + 1 + i * 4] = greens[1 - i];
                }
            }
        }
        // The frame no longer has the line as drawn.
        self.drawn_from[y] = None;
    }

    /// Draws `x0..x1` of the line, unless that is the whole line and it would come out as the
    /// frame already has it.
    fn draw_span(&mut self, x0: usize, x1: usize) {
        let y = self.vcount as usize;
        if x0 == 0 && x1 == WIDTH {
            let changes = self.changes.count() + self.register_changes;
            if let Some((then, from)) = &self.drawn_from[y]
                && (*then, from.affine) == (changes, self.affine)
                && from.objects_cut == self.objects_cut
            {
                return;
            }
            let dispcnt = self.dispcnt();
            let mut regs = self.regs;
            regs[DISPCNT >> 1] = dispcnt;
            let inputs = LineInputs {
                regs,
                affine: self.affine,
                changed: self.last_change(dispcnt),
                objects_cut: self.objects_cut,
            };
            if let Some((then, from)) = &mut self.drawn_from[y]
                && *from == inputs
            {
                *then = changes;
                return;
            }
            // Objects worked out for a wait before may not be as OAM is by now.
            let as_now = !self.objects_found();
            self.draw(0, WIDTH);
            self.drawn_from[y] = as_now.then_some((changes, inputs));
        } else {
            self.drawn_from[y] = None;
            self.draw(x0, x1);
        }
    }

    /// Writes OAM's halfword at `offset`.
    pub fn write_oam(&mut self, offset: usize, value: u16, now: u64) {
        let at = offset & 0x3FE;
        if self.oam[at..at + 2] != value.to_le_bytes() {
            self.catch_up(now);
            self.changes.oam();
            self.oam[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
    }

    #[inline(always)]
    pub fn start_line(&mut self, vcount: u16, at: u64) {
        self.vcount = vcount;
        self.matched = self.status & MATCH_FLAG;
        self.line_start = at;
        self.drawn = 0;
        self.exposed = ALL;
        self.hold_stalls();
        self.scratch.new_line();
        self.green = [0; 4];
        self.green_to = 0;
        let written = std::mem::take(&mut self.points_written);
        self.points_stepped = 0;
        for i in 0..4 {
            if vcount == HEIGHT as u16 || written & 1 << i != 0 {
                self.latch_point(i);
            } else if (1..HEIGHT as u16).contains(&vcount) {
                self.points_stepped |= 1 << i;
                let point = self.affine[i / 2][i % 2].wrapping_add(self.step(i));
                self.affine[i / 2][i % 2] = point;
            }
        }
    }

    /// Takes coordinate `i` of the affine backgrounds' reference points, as `points_written`
    /// counts them, from its register.
    fn latch_point(&mut self, i: usize) {
        let at = [BG2X, BG2X + 4, BG3X, BG3X + 4][i];
        let raw = self.regs[at >> 1] as u32 | (self.regs[(at >> 1) + 1] as u32) << 16;
        self.affine[i / 2][i % 2] = ((raw << 4) as i32) >> 4;
    }

    /// What that coordinate steps by from line to line: PB or PD.
    fn step(&self, i: usize) -> i32 {
        self.regs[(BG2PB + i % 2 * 4 + i / 2 * 0x10) >> 1] as i16 as i32
    }

    /// Writes a display register, whose effect starts at the beam's position but for those that
    /// a line takes as it starts.
    pub fn write_reg(&mut self, offset: usize, value: u16, now: u64) {
        let into_line = now - self.line_start;
        let index = offset >> 1;
        let changes = self.regs[index] != value;
        match offset {
            GREENSWAP => {
                if (self.vcount as usize) < HEIGHT {
                    let out = into_line.saturating_sub(FIRST_PIXEL_OUT).div_ceil(CYCLES_PER_DOT);
                    self.swap_greens_to((out as usize).min(WIDTH));
                }
                self.regs[index] = value;
            }
            0x28..=0x2E | 0x38..=0x3E => {
                self.exposed = ALL;
                self.regs[index] = value;
                let i = (offset - BG2X) / 0x10 * 2 + offset % 8 / 4;
                if into_line <= POINT_LATCH {
                    self.points_stepped &= !(1 << i);
                    self.latch_point(i);
                } else {
                    self.points_written |= 1 << i;
                }
            }
            0x22 | 0x26 | 0x32 | 0x36 => {
                self.exposed = ALL;
                let i = (offset - BG2PB) / 0x10 * 2 + offset % 0x10 / 4 % 2;
                let old = self.step(i);
                self.regs[index] = value;
                if into_line <= STEP_LATCH && self.points_stepped & 1 << i != 0 {
                    let new = self.step(i);
                    let point = &mut self.affine[i / 2][i % 2];
                    *point = point.wrapping_add(new - old);
                }
            }
            _ if self.regs[index] == value => {}
            _ => {
                self.catch_up(now);
                self.registers_changed();
                self.regs[index] = value;
            }
        }
        // Not before, as the line may be drawn up to here by what was there.
        self.register_changes += changes as u64;
    }

    /// Writes the palette's halfword at `offset`.
    pub fn write_palette(&mut self, offset: usize, value: u16, now: u64) {
        let at = offset & 0x3FE;
        if self.palette[at..at + 2] != value.to_le_bytes() {
            self.catch_up(now);
            self.changes.palette();
            self.palette[at..at + 2].copy_from_slice(&value.to_le_bytes());
            self.palette_written(at);
        }
    }

    /// Whether, until the line's next event, a run of writes to VRAM, or the memory in `region`,
    /// from `offset` on keeps out of the picture's reads: how many bytes that holds for, and
    /// whether each write may have to wait for the backgrounds' (`background_stall`) even so.
    /// None where that can't be told, or something other than backgrounds is waited for.
    #[inline(always)]
    pub fn run_of_writes(&self, region: u32, offset: usize) -> Option<(usize, bool)> {
        let size = if region == 6 { self.vram.len() } else { 0x400 };
        let left = size.checked_sub(offset)?;
        if !self.fetching() {
            return Some((left, false));
        }
        let objects = self.reg(DISPCNT) & 0x1000 != 0;
        match region {
            5 => (!self.shown()).then_some((left, false)),
            6 if self.background_vram(offset) => {
                let end = if self.background_vram(0x1_0000) { 0x1_4000 } else { 0x1_0000 };
                Some((end - offset, self.shown()))
            }
            _ => (!objects).then_some((left, false)),
        }
    }

    /// Writes to one of those memories at once what a run of writes would have until now, except
    /// where the line being drawn may show it: then it gives false.
    pub fn write_run(&mut self, region: u32, offset: usize, bytes: &[u8]) -> bool {
        let here = offset..offset + bytes.len();
        let memory = match region {
            5 => &self.palette[here.clone()],
            6 => &self.vram[here.clone()],
            _ => &self.oam[here.clone()],
        };
        if memory == bytes {
            return true;
        }
        if self.drawing()
            && self.dispcnt() & BLANK == 0
            && (region != 6 || !self.unseen(here.clone()))
        {
            return false;
        }
        match region {
            5 => {
                self.changes.palette();
                self.palette[here.clone()].copy_from_slice(bytes);
                for at in here.step_by(2) {
                    self.palette_written(at);
                }
            }
            6 => {
                self.changes.vram_run(here.clone());
                self.vram[here].copy_from_slice(bytes);
            }
            _ => {
                self.changes.oam();
                self.oam[here].copy_from_slice(bytes);
            }
        }
        true
    }

    /// Works out again what a state leaves out, once one is loaded.
    pub fn loaded(&mut self) {
        self.palette_loaded();
        self.registers_changed();
        self.drawn_from.fill(None);
        self.scratch.forget();
    }

    pub fn vram_offset(addr: u32) -> usize {
        let offset = addr as usize & 0x1_FFFF;
        if offset >= 0x1_8000 {
            offset - 0x8000
        } else {
            offset
        }
    }

    /// Whether `addr` is in the 16 KiB after the 96 KiB of VRAM that mirror its objects' first
    /// 16 KiB, which in the bitmap modes, where that is background, reach nothing: reads give 0
    /// and writes are lost.
    #[inline(always)]
    pub fn vram_hole(&self, addr: u32) -> bool {
        addr & 0x1_C000 == 0x1_8000 && self.reg(DISPCNT) & 7 >= 3
    }

    /// Whether VRAM at `offset` holds backgrounds, which byte writes reach, rather than objects.
    pub fn background_vram(&self, offset: usize) -> bool {
        let bitmap = self.reg(DISPCNT) & 7 >= 3;
        offset < if bitmap { 0x1_4000 } else { 0x1_0000 }
    }
}
