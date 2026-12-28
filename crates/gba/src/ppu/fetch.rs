//! When the picture's own reads keep the CPU and the transfers off the palette, VRAM and OAM: an
//! access waits while the memory it is to is being read. The rest of the picture is drawn a line
//! at a time and doesn't go by these.
//!
//! The times are those fleroviux took on the console and wrote up at nba-emu.github.io/hw-docs
//! (hw-test ram-access-timing shows them). They count from a line whose H-blank is at 1006, so
//! come `LAG` later here.

use super::{BLANK, CYCLES_PER_LINE, DISPCNT, HBLANK_CYCLE, HEIGHT, LINES, Ppu, WIDTH};

/// From the hardware notes' cycles to the line's here.
const LAG: u64 = HBLANK_CYCLE - 1006;
/// When backgrounds start being read, by a text one a dot sooner for each it is scrolled into
/// its first tile; all go on until H-blank, whether the pixels are still shown or not.
const BACKGROUNDS: u64 = 31 + LAG;
/// When the palette is read for the first pixel, the others following a dot apart.
const COLOURS: u64 = 46 + LAG;
/// When the objects of the next line start being read. They may go on until those of the line
/// after that do, or until H-blank where DISPCNT keeps it free.
const OBJECTS: u64 = 40 + LAG;
const HBLANK_FREE: u16 = 1 << 5;
/// Objects are read every other cycle.
const STEPS: usize = CYCLES_PER_LINE as usize / 2;
/// The steps there are until H-blank.
const STEPS_BEFORE_HBLANK: usize = (HBLANK_CYCLE - OBJECTS) as usize / 2;

/// The steps in which a line's objects are read, by bit.
pub type Steps = [u64; STEPS.div_ceil(64)];

fn set(steps: &mut Steps, step: usize) {
    if step < STEPS {
        steps[step / 64] |= 1 << (step % 64);
    }
}

/// How far the reading of a line's objects has got: an object at a time from OAM, the next one's
/// attributes while an object's own pixels are read from VRAM, in the first and in the last of
/// those steps.
#[derive(Default)]
struct Reading {
    /// The next step for OAM, and the first and the last with an object's pixels.
    step: usize,
    pixels: (usize, usize),
}

impl Reading {
    /// The step in which a word is read from OAM.
    fn attributes(&mut self) -> usize {
        let (first, last) = self.pixels;
        if (first + 1..last).contains(&self.step) {
            self.step = last;
        }
        self.step += 1;
        self.step - 1
    }

    /// `count` times that.
    fn attributes_of(&mut self, mut count: usize) {
        while count > 0 {
            if self.step >= self.pixels.1 {
                self.step += count;
                return;
            }
            self.attributes();
            count -= 1;
        }
    }

    /// The first step with pixels of an object `width` wide, whose first word has been read, and
    /// how many there are; `oam` is told of those that read the rest of it.
    fn object(&mut self, width: usize, affine: bool, mut oam: impl FnMut(usize)) -> (usize, usize) {
        // The third attribute, then the four of the matrix.
        for _ in 0..if affine { 5 } else { 1 } {
            oam(self.attributes());
        }
        // Two pixels to a read, or one, after a step, for a scaled object.
        let (first, reads) = if affine {
            (self.step + 1, width)
        } else {
            (self.step, width / 2)
        };
        self.pixels = (self.step, first + reads - 1);
        (first, reads)
    }
}

/// The most steps, with none shared, that the first words of all objects take, and the rest of
/// an object `width` wide.
pub const ALL_FIRST_WORDS: usize = 128;
pub fn most_steps(width: usize, affine: bool) -> usize {
    if affine { 5 + 1 + width } else { 1 + width / 2 }
}

impl Ppu {
    /// The steps there were to read the objects of the line at the beam.
    pub fn object_steps(&self) -> usize {
        if self.objects_cut { STEPS_BEFORE_HBLANK } else { STEPS }
    }

    /// How many pixels of each object of line `y` are read in the steps there were for it: from
    /// where the time runs out on, an object doesn't show (GBATEK's "Maximum Number of Sprites
    /// per Line"). `rows` has to be found.
    #[cold]
    pub fn object_pixels(&self, y: usize) -> [u8; 128] {
        let steps = self.object_steps();
        let mut reading = Reading::default();
        let mut pixels = [0; 128];
        let (mut on_line, mut next) = (self.scratch.objects_on(y), 0);
        while on_line != 0 {
            let index = on_line.trailing_zeros() as usize;
            on_line &= on_line - 1;
            reading.attributes_of(index + 1 - next);
            next = index + 1;
            if reading.step >= steps {
                break;
            }
            if let Some((width, affine)) = self.object_on_line(index, y) {
                let (first, reads) = reading.object(width, affine, |_| {});
                let done = steps.saturating_sub(first).min(reads);
                pixels[index] = (if affine { done } else { done * 2 }) as u8;
            }
        }
        pixels
    }

    /// Notes at H-blank whether the reading of the next line's objects ends there.
    pub fn latch_objects_cut(&mut self) {
        self.objects_cut = self.reg(DISPCNT) & HBLANK_FREE != 0;
    }

    /// Whether any of the memories may be being read in this line.
    #[inline(always)]
    pub fn fetching(&self) -> bool {
        // An object's line is read in the one before, and into the next.
        self.vcount <= HEIGHT as u16 || self.vcount == LINES - 1
    }

    /// How long an access at `now` waits: of a halfword to the palette or VRAM, or of up to a
    /// word to OAM.
    pub fn stall(&mut self, addr: u32, now: u64) -> u64 {
        let at = now - self.line_start;
        match addr >> 24 & 15 {
            5 => self.palette_stall(at),
            6 if self.background_vram(Self::vram_offset(addr)) => self.background_stall(at),
            6 => self.object_stall(at, false),
            _ => self.object_stall(at, true),
        }
    }

    /// Whether the line at the beam is drawn at all, for backgrounds and colours.
    pub(super) fn shown(&self) -> bool {
        (self.vcount as usize) < HEIGHT && self.dispcnt() & BLANK == 0
    }

    /// How long an access to the backgrounds' VRAM waits, `at` cycles into the line.
    #[inline]
    pub fn background_stall(&mut self, at: u64) -> u64 {
        if !self.shown() || at >= HBLANK_CYCLE {
            return 0;
        }
        let mut now = at;
        // Only backgrounds that start early are read yet.
        while now < BACKGROUNDS {
            if self.background_fetches(now) >> (now % 32) & 1 == 0 {
                return now - at;
            }
            now += 1;
        }
        let fetches = match self.fetches {
            Some(fetches) => fetches,
            None => self.find_fetches(now),
        };
        // With every cycle taken, as by two scaled backgrounds, nothing gets in until H-blank.
        let taken = if fetches == !0 {
            HBLANK_CYCLE
        } else {
            fetches.rotate_right(now as u32 % 32).trailing_ones() as u64
        };
        (now + taken).min(HBLANK_CYCLE) - at
    }

    /// The same for a word, a halfword after the other, and any way it falls.
    #[inline(always)]
    pub fn background_word_stall(&mut self, at: u64) -> u64 {
        if let Some(waited) = self.known_background_stall::<4>(at) {
            return waited;
        }
        let waited = self.background_stall(at);
        waited + self.background_stall(at + waited + 1)
    }

    /// What `background_stall`, or for `SIZE` 4 `background_word_stall`, gives, where that is
    /// quickly told.
    #[inline(always)]
    pub fn known_background_stall<const SIZE: u32>(&self, at: u64) -> Option<u64> {
        // By a branch, so that a processor that sees it coming need not have worked the time out
        // to go on from it.
        if self.stalls_none {
            return Some(0);
        }
        if at.wrapping_sub(BACKGROUNDS) < self.stalls_hold {
            return Some(self.stalls[at as usize % 32][(SIZE == 4) as usize] as u64);
        }
        self.told_background_stall::<SIZE>(at)
    }

    /// The same where `stalls_hold` doesn't cover it.
    fn told_background_stall<const SIZE: u32>(&self, at: u64) -> Option<u64> {
        if at >= HBLANK_CYCLE || !self.shown() {
            return Some(0);
        }
        if at < BACKGROUNDS {
            return None;
        }
        self.fetches.filter(|&fetches| fetches != !0)?;
        let waited = self.stalls[at as usize % 32][(SIZE == 4) as usize] as u64;
        // Where H-blank ends no wait, for a word also none of its second half.
        (at + waited < HBLANK_CYCLE).then_some(waited)
    }

    /// Whether from `at` cycles into the line on, and until H-blank, the backgrounds are read over
    /// again every 32 cycles, as `background_stall` has found out.
    pub fn waits_repeat(&self, at: u64) -> bool {
        self.shown() && self.fetches.is_some() && (BACKGROUNDS..HBLANK_CYCLE).contains(&at)
    }

    /// Works `fetches` out, all backgrounds having started at `now`.
    #[inline(never)]
    fn find_fetches(&mut self, now: u64) -> u32 {
        let fetches = self.background_fetches(now);
        self.fetches = Some(fetches);
        let stall = |at: u32| fetches.rotate_right(at % 32).trailing_ones();
        for (at, stalls) in (0..).zip(&mut self.stalls) {
            let waited = stall(at);
            *stalls = [waited as u8, (waited + stall(at + waited + 1)) as u8];
        }
        self.hold_stalls();
        fetches
    }

    /// Works `stalls_hold` out. No wait is as long as the 64 cycles left out before H-blank.
    pub(super) fn hold_stalls(&mut self) {
        self.stalls_none = !self.shown();
        let told = self.fetches.is_some_and(|fetches| fetches != !0);
        self.stalls_hold = if told { HBLANK_CYCLE - 64 - BACKGROUNDS } else { 0 };
    }

    /// The cycles, by bit from the line's start and over again every 32, in which the
    /// backgrounds that have started by cycle `at` are read.
    fn background_fetches(&self, at: u64) -> u32 {
        let dispcnt = self.dispcnt();
        let mode = dispcnt & 7;
        let mut fetches = 0u32;
        let mut add = |start: u64, cycles: u32| {
            if at >= start {
                fetches |= cycles.rotate_left(start as u32 % 32);
            }
        };
        for bg in (0..4).filter(|bg| dispcnt & 1 << (8 + bg) != 0) {
            match (mode, bg) {
                (0, _) | (1, 0 | 1) => {
                    let scroll = self.reg(0x10 + bg * 4) & 7;
                    // The map's entry, then the tile's row, a halfword each.
                    let cycles = if self.reg(0x08 + bg * 2) & 0x80 != 0 {
                        0x1010_1011
                    } else {
                        0x0010_0011
                    };
                    add(BACKGROUNDS - 4 * scroll as u64, cycles << bg);
                }
                // The map's entry and the tile's pixel.
                (1 | 2, 2) => add(BACKGROUNDS, 0xCCCC_CCCC),
                (2, 3) => add(BACKGROUNDS, 0x3333_3333),
                (3..=5, 2) => add(BACKGROUNDS, 0x8888_8888),
                _ => {}
            }
        }
        fetches
    }

    /// A pixel's colour is read in its first cycle, and that of what it blends with in its third.
    fn palette_stall(&mut self, at: u64) -> u64 {
        if !self.shown() || !(COLOURS..COLOURS + 4 * WIDTH as u64).contains(&at) {
            return 0;
        }
        let (x, cycle) = ((at - COLOURS) as usize / 4, (at - COLOURS) % 4);
        let taken = match cycle {
            0 => self.colours_read(x)[0],
            2 => self.colours_read(x)[1],
            _ => false,
        };
        taken as u64
    }

    /// See `Reading`.
    fn object_stall(&mut self, at: u64, oam: bool) -> u64 {
        let dispcnt = self.reg(DISPCNT);
        // By the register as it is, and in forced blank too, says ram-access-timing.
        if dispcnt & 0x1000 == 0 {
            return 0;
        }
        let (line, start) = if at >= OBJECTS {
            ((self.vcount + 1) % LINES, self.line_start + OBJECTS)
        } else {
            let before = self.line_start.wrapping_sub(CYCLES_PER_LINE);
            (self.vcount, before.wrapping_add(OBJECTS))
        };
        let into = (at + CYCLES_PER_LINE - OBJECTS) % CYCLES_PER_LINE;
        let free = dispcnt & HBLANK_FREE != 0 && into >= HBLANK_CYCLE - OBJECTS;
        if line > HEIGHT as u16 || free || into % 2 != 0 {
            return 0;
        }
        if self.objects_from != start {
            self.objects_from = start;
            self.time_objects(line as usize);
        }
        let steps = if oam { &self.oam_steps } else { &self.object_steps };
        let step = into as usize / 2;
        steps[step / 64] >> (step % 64) & 1
    }

    /// Works out when line `y`'s objects are read, from OAM as it is by now.
    fn time_objects(&mut self, y: usize) {
        self.find_object_rows();
        let (mut oam, mut vram) = ([0; STEPS.div_ceil(64)], [0; STEPS.div_ceil(64)]);
        let mut reading = Reading::default();
        for index in 0..128 {
            // The first two attributes, a word.
            set(&mut oam, reading.attributes());
            if reading.step >= STEPS {
                break;
            }
            let Some((width, affine)) = self.object_on_line(index, y) else {
                continue;
            };
            let (first, reads) = reading.object(width, affine, |step| set(&mut oam, step));
            for read in first..first + reads {
                set(&mut vram, read);
            }
        }
        self.oam_steps = oam;
        self.object_steps = vram;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notes' cycles a line's accesses to `addr` would wait in, among `cycles`.
    fn waits(ppu: &mut Ppu, addr: u32, cycles: std::ops::Range<u64>) -> Vec<u64> {
        cycles
            .filter(|cycle| ppu.stall(addr, ppu.line_start + cycle + LAG) > 0)
            .collect()
    }

    fn at_line(line: u16, dispcnt: u16) -> Ppu {
        let mut ppu = Ppu::new();
        ppu.vcount = line;
        ppu.line_start = 10 * CYCLES_PER_LINE;
        ppu.regs[DISPCNT >> 1] = dispcnt;
        ppu.enabled = [dispcnt; 2];
        for object in ppu.oam.chunks_mut(8) {
            object[1] = 2; // hidden
        }
        ppu
    }

    #[test]
    fn text_backgrounds_are_read_three_or_five_times_a_tile() {
        let mut ppu = at_line(1, 0x100);
        assert_eq!(waits(&mut ppu, 0x0600_0000, 0..64), [31, 35, 51, 63]);
        assert_eq!(waits(&mut ppu, 0x0600_0000, 990..1232), [991, 995]);
        ppu.write_reg(0x08, 0x80, ppu.line_start);
        assert_eq!(waits(&mut ppu, 0x0600_0000, 0..64), [31, 35, 43, 51, 59, 63]);
        ppu.write_reg(0x10, 7, ppu.line_start);
        assert_eq!(waits(&mut ppu, 0x0600_0000, 0..32), [3, 7, 15, 23, 31]);
        // Each background a cycle after the last: a wait for the first goes on to the end.
        let mut ppu = at_line(1, 0xF00);
        assert_eq!(ppu.stall(0x0600_0000, ppu.line_start + LAG + 31), 8);
        // Nor in V-blank or in forced blank, nor where the objects' are.
        assert_eq!(waits(&mut ppu, 0x0601_0000, 0..1232), []);
        ppu.regs[DISPCNT >> 1] |= 0x80;
        assert_eq!(waits(&mut ppu, 0x0600_0000, 0..1232), []);
        assert_eq!(waits(&mut at_line(160, 0xF00), 0x0600_0000, 0..1232), []);
    }

    #[test]
    fn scaled_backgrounds_and_bitmaps_are_read_every_dot() {
        assert_eq!(waits(&mut at_line(1, 0x402), 0x0600_0000, 0..40), [33, 34, 37, 38]);
        assert_eq!(waits(&mut at_line(1, 0x802), 0x0600_0000, 0..40), [31, 32, 35, 36, 39]);
        assert_eq!(waits(&mut at_line(1, 0x403), 0x0601_3FFE, 0..40), [34, 38]);
        // Two leave no cycle free before H-blank.
        let mut ppu = at_line(1, 0xC02);
        assert_eq!(ppu.stall(0x0600_0000, ppu.line_start + 100), HBLANK_CYCLE - 100);
    }

    #[test]
    fn the_palette_is_read_for_each_pixel_and_what_it_blends_with() {
        let addr = 0x0500_0000;
        let mut ppu = at_line(1, 0x100);
        let every = |first: u64| (0..240).map(|x| first + x * 4).collect::<Vec<_>>();
        assert_eq!(waits(&mut ppu, addr, 0..1232), every(46));
        // Alpha, the background over the backdrop.
        let mut blending = at_line(1, 0x100);
        blending.vram[0x4000..0x4020].fill(0x11);
        blending.regs[0x08 >> 1] = 1 << 2;
        blending.regs[0x50 >> 1] = 1 << 6 | 1;
        assert_eq!(waits(&mut blending, addr, 0..56), [46, 50, 54]);
        blending.regs[0x50 >> 1] |= 1 << 13;
        assert_eq!(waits(&mut blending, addr, 0..56), [46, 48, 50, 52, 54]);
        // A clear pixel shows the backdrop, which isn't the first target.
        blending.vram[0x4000..0x4020].fill(0);
        assert_eq!(waits(&mut blending, addr, 0..56), [46, 50, 54]);
        // A bitmap of colours has no need of it but to blend.
        let mut bitmap = at_line(1, 0x403);
        assert_eq!(waits(&mut bitmap, addr, 0..1232), []);
        bitmap.regs[0x50 >> 1] = 1 << 6 | 4 | 1 << 13;
        assert_eq!(waits(&mut bitmap, addr, 0..56), [48, 52]);
    }

    #[test]
    fn the_palette_is_read_for_objects_too() {
        let addr = 0x0500_0000;
        // An object 8 pixels wide at the left, of colour 1.
        let with_object = |dispcnt: u16, mode: u8, priority: u8| {
            let mut ppu = at_line(1, dispcnt);
            ppu.vram[0x1_4000..0x1_4020].fill(0x11);
            ppu.oam[1] = mode << 2;
            ppu.oam[5] = 2 | priority << 2;
            ppu.regs[0x0C >> 1] = 1; // BG2 at priority 1
            ppu
        };
        let first_half = vec![46, 50, 54, 58, 62, 66, 70, 74];
        let both: Vec<u64> = (46..78).step_by(2).collect();
        // Over a bitmap of colours it is read where the object shows, not where it's behind.
        assert_eq!(waits(&mut with_object(0x1403, 0, 0), addr, 0..1232), first_half);
        assert_eq!(waits(&mut with_object(0x1403, 0, 2), addr, 0..1232), []);
        // A semi-transparent one blends whatever BLDCNT's effect is, with a second target: here
        // the backdrop.
        let mut semi = with_object(0x1000, 1, 0);
        assert_eq!(waits(&mut semi, addr, 0..78), first_half);
        semi.regs[0x50 >> 1] = 1 << 13;
        assert_eq!(waits(&mut semi, addr, 0..78), both);
        assert_eq!(waits(&mut semi, addr, 78..86), [78, 82]);
        // Not in a window without effects, as the object window can be.
        let mut windowed = with_object(0x9000, 1, 0);
        windowed.oam[8..14].copy_from_slice(&[0, 2 << 2, 4, 0, 0, 2]);
        windowed.regs[0x50 >> 1] = 1 << 13;
        windowed.regs[0x4A >> 1] = 0x1F3F;
        let want = [46, 48, 50, 52, 54, 56, 58, 60, 62, 66, 70, 74];
        assert_eq!(waits(&mut windowed, addr, 0..78), want);
        // Nor is a line's window left for the next when objects go off.
        windowed.vram[0x4000..0x4020].fill(0x11);
        windowed.regs[0x08 >> 1] = 1 << 2;
        windowed.regs[0x50 >> 1] = 1 << 6 | 1 | 1 << 13;
        windowed.regs[DISPCNT >> 1] = 0x8100;
        windowed.enabled = [0x8100; 2];
        windowed.start_line(2, windowed.line_start);
        assert_eq!(waits(&mut windowed, addr, 0..78), both);
    }

    #[test]
    fn objects_are_read_one_while_the_next_is_looked_up() {
        // The notes' first table: four objects 8 pixels wide.
        let mut ppu = at_line(1, 0x1000);
        for index in 0..4 {
            ppu.oam[index * 8 + 1] = 0;
        }
        let from_start = |cycles: Vec<u64>| cycles.iter().map(|c| c - 40).collect::<Vec<_>>();
        let oam = waits(&mut ppu, 0x0700_0000, 40..80);
        assert_eq!(from_start(oam), [0, 2, 4, 10, 12, 18, 20, 26, 28, 34, 36, 38]);
        let vram = waits(&mut ppu, 0x0601_0000, 40..100);
        assert_eq!(from_start(vram), (4..36).step_by(2).collect::<Vec<_>>());
        // Its second: scaled ones, 26 cycles each.
        let mut ppu = at_line(1, 0x1000);
        for index in 0..4 {
            ppu.oam[index * 8 + 1] = 1;
        }
        let vram = from_start(waits(&mut ppu, 0x0601_0000, 40..100));
        let want: Vec<u64> = (14..30).chain(40..56).step_by(2).filter(|c| c % 2 == 0).collect();
        assert_eq!(vram, want);
    }

    #[test]
    fn objects_leave_h_blank_free_when_told_to() {
        let mut ppu = at_line(1, 0x1000);
        for object in ppu.oam.chunks_mut(8) {
            object[1] = 0;
            object[3] = 0x40; // 16x16
        }
        assert!(!waits(&mut ppu, 0x0700_0000, 1006..1232).is_empty());
        ppu.regs[DISPCNT >> 1] |= HBLANK_FREE;
        assert!(waits(&mut ppu, 0x0700_0000, 1006..1232).is_empty());
        // Line 0's are read in the last line of V-blank, and none in those before.
        assert!(!waits(&mut at_line(227, 0x1000), 0x0700_0000, 40..60).is_empty());
        assert!(waits(&mut at_line(226, 0x1000), 0x0700_0000, 0..1232).is_empty());
    }
}
