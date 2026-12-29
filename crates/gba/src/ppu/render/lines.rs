//! A background's part of a line, as an index into the palette for each pixel, 0 where it is
//! clear. Tiles are read a row at a time, eight pixels to a word.

use super::super::{HEIGHT, WIDTH};
use super::MOSAIC;
use std::ops::Range;

/// A line has room for a tile that starts or ends outside the picture: its pixel `x` is at
/// `PAD + x`.
pub const PAD: usize = 8;
pub type Row = [u8; WIDTH + 2 * PAD];

/// The display registers and memory the backgrounds are drawn from.
pub struct View<'a> {
    pub regs: &'a [u16; 0x2C],
    pub vram: &'a [u8; 0x1_8000],
    pub affine: &'a [[i32; 2]; 2],
    /// The last change to what each background may show of it.
    pub changes: &'a [u64; 4],
}

/// An affine background's whole picture, an index into the palette for each pixel, made once as
/// much has been drawn of it as pays for that: looking up a pixel takes half as long there.
pub struct Picture {
    /// What it is of: BGxCNT's bits for where its tiles and map are and its size, and
    /// `View::changes`.
    of: (u16, u64),
    /// How many pixels of that have been drawn without.
    drawn: usize,
    made: bool,
    pixels: Vec<u8>,
}

impl Picture {
    pub fn new() -> Self {
        Self { of: (0, 0), drawn: 0, made: false, pixels: Vec::new() }
    }

    /// Forgets it, after changes that weren't counted.
    pub fn forget(&mut self) {
        self.drawn = 0;
        self.made = false;
    }
}

/// A tiled background's lines as wide as it is, an index into the palette for each pixel, kept
/// once it has been drawn from the same tiles and map for a while: most only scroll.
pub struct Lines {
    /// As in `Picture`.
    of: (u16, u64),
    /// How many lines of that have been drawn without.
    drawn: usize,
    /// Which lines are here, by bit.
    made: [u64; 8],
    pixels: Vec<[u8; 512]>,
    /// The last change to the palette, how many lines have been drawn alone since, and the lines
    /// here in its colours, once that is as many as a frame has.
    palette: u64,
    alone: usize,
    colored: [u64; 8],
    colors: Vec<[[u8; 4]; 512]>,
}

impl Lines {
    pub fn new() -> Self {
        Self {
            of: (0, 0),
            drawn: 0,
            made: [0; 8],
            pixels: Vec::new(),
            palette: 0,
            alone: 0,
            colored: [0; 8],
            colors: Vec::new(),
        }
    }

    /// Forgets them, after changes that weren't counted.
    pub fn forget(&mut self) {
        self.drawn = 0;
        self.made = [0; 8];
        self.alone = 0;
        self.colored = [0; 8];
    }
}

/// What is kept of the backgrounds: BG2 and BG3 as affine ones, and all four as tiled ones.
pub struct Kept {
    pictures: [Picture; 2],
    lines: [Lines; 4],
}

impl Kept {
    pub fn new() -> Self {
        Self {
            pictures: std::array::from_fn(|_| Picture::new()),
            lines: std::array::from_fn(|_| Lines::new()),
        }
    }

    /// Forgets all of it, after changes that weren't counted.
    pub fn forget(&mut self) {
        self.pictures.iter_mut().for_each(Picture::forget);
        self.lines.iter_mut().for_each(Lines::forget);
    }
}

/// A copy of the console makes its own.
impl Clone for Kept {
    fn clone(&self) -> Self {
        Self::new()
    }
}

/// The eight pixels of a 4bpp tile row, the leftmost in the low nibble of `bits`: a byte each, in
/// the palette bank whose first entry is `bank`.
#[inline(always)]
pub fn row4(bits: u32, flip: bool, bank: usize) -> u64 {
    let bits = bits as u64;
    let bits = (bits | bits << 16) & 0x0000_FFFF_0000_FFFF;
    let bits = (bits | bits << 8) & 0x00FF_00FF_00FF_00FF;
    let bits = (bits | bits << 4) & 0x0F0F_0F0F_0F0F_0F0F;
    // Only the ones that aren't clear are in the bank.
    let opaque = (bits + 0x0F0F_0F0F_0F0F_0F0F) >> 4 & 0x0101_0101_0101_0101;
    row8(bits | opaque * bank as u64, flip)
}

/// The same for a row of 8bpp.
#[inline(always)]
pub fn row8(bits: u64, flip: bool) -> u64 {
    // Flips are as good as random: a select, not a branch.
    std::hint::select_unpredictable(flip, bits.swap_bytes(), bits)
}

/// The pixels of a picture of `N` at `places`.
#[inline(always)]
fn look_up<const N: usize>(pixels: &[u8], places: &[u32], out: &mut [u8]) {
    let pixels = pixels.first_chunk::<N>().unwrap();
    for (out, place) in out.iter_mut().zip(places) {
        *out = pixels[*place as usize % N];
    }
}

/// The part of `range` where `at`, plus `step` for each one, is within a picture `size` pixels wide
/// or tall, in 8.8 fixed point.
#[inline(always)]
pub fn within(range: Range<i32>, at: i32, step: i32, size: i32) -> Range<i32> {
    // No steps lead back from further out.
    let at = at.clamp(-1 << 30, 1 << 30);
    let end = size << 8;
    // The first `i` for which `step * i` is `to` or more, for a `step` above 0.
    let first = |to: i32, step: i32| to.div_euclid(step) + (to.rem_euclid(step) != 0) as i32;
    let (from, to) = match step {
        0 if (0..end).contains(&at) => return range,
        0 => return 0..0,
        1.. => (first(-at, step), first(end - at, step)),
        // The same from the other side: above `at - end`, up to `at`.
        _ => (first(at - end + 1, -step), first(at + 1, -step)),
    };
    range.start.max(from)..range.end.min(to)
}

/// Copies `line` from `from` on, which starts over at its end; at most all of it.
#[inline(always)]
fn copy_around<T: Copy>(line: &[T], from: usize, out: &mut [T]) {
    let from = from % line.len();
    let first = out.len().min(line.len() - from);
    let (out, rest) = out.split_at_mut(first);
    out.copy_from_slice(&line[from..from + first]);
    rest.copy_from_slice(&line[..rest.len()]);
}

impl View<'_> {
    pub fn reg(&self, offset: usize) -> u16 {
        self.regs[offset >> 1]
    }

    /// The part of VRAM the tiled backgrounds are in.
    fn tiles(&self) -> &[u8; 0x1_0000] {
        self.vram.first_chunk().unwrap()
    }

    fn vram16(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.vram[at], self.vram[at + 1]])
    }

    /// Whether background `bg` is of colours rather than palette entries, in `mode`: then `draw`
    /// has them in its `colors`, where the line isn't 0.
    pub fn has_colors(mode: u16) -> bool {
        matches!(mode, 3 | 5)
    }

    /// Draws pixels `x0..x1` of background `bg` on line `y`; those around them may change too.
    pub fn draw(
        &self,
        bg: usize,
        dispcnt: u16,
        y: usize,
        (x0, x1): (usize, usize),
        out: &mut Row,
        colors: &mut [u16; WIDTH],
        kept: &mut Kept,
    ) {
        let mode = dispcnt & 7;
        // Horizontal mosaic holds the first pixel of each block.
        let block = if self.reg(0x08 + bg * 2) & 0x40 != 0 {
            (self.reg(MOSAIC) as usize & 15) + 1
        } else {
            1
        };
        let from = x0 - x0 % block;
        match (mode, bg) {
            (3 | 5, _) => self.draw_colors(mode, dispcnt, (from, x1), out, colors),
            (4, _) => self.draw_bitmap(dispcnt, (from, x1), out),
            (1, 2) | (2, _) => self.draw_affine(bg, (from, x1), out, &mut kept.pictures[bg - 2]),
            _ => self.draw_text(bg, y, (from, x1), out, &mut kept.lines[bg]),
        }
        if block > 1 {
            for x in from..x1 {
                out[PAD + x] = out[PAD + x - x % block];
                colors[x] = colors[x - x % block];
            }
        }
    }

    fn draw_text(
        &self,
        bg: usize,
        y: usize,
        (x0, x1): (usize, usize),
        out: &mut Row,
        lines: &mut Lines,
    ) {
        let control = self.reg(0x08 + bg * 2) as usize;
        let hofs = self.reg(0x10 + bg * 4) as usize & 0x1FF;
        let vofs = self.reg(0x12 + bg * 4) as usize & 0x1FF;
        let block = if control & 0x40 != 0 {
            (self.reg(MOSAIC) as usize >> 4 & 15) + 1
        } else {
            1
        };
        let tall = control >> 15 & 1 != 0;
        let line = (y - y % block + vofs) & if tall { 511 } else { 255 };
        let from = x0 + hofs;
        let of = (control as u16 & 0xDF8C, self.changes[bg]);
        if lines.of != of {
            lines.forget();
            lines.of = of;
        }
        if lines.drawn < HEIGHT {
            lines.drawn += (x1 - x0 == WIDTH) as usize;
            let (out, _) = out[PAD + x0 - from % 8..].as_chunks_mut::<8>();
            let count = (from % 8 + x1 - x0).div_ceil(8);
            self.lay_tiles(control, line, from / 8, &mut out[..count]);
            return;
        }
        let pixels = self.kept_line(control, line, lines);
        copy_around(pixels, from, &mut out[PAD + x0..PAD + x1]);
    }

    /// Line `line` of a tiled background from `lines`, which are of it as it is.
    fn kept_line<'a>(&self, control: usize, line: usize, lines: &'a mut Lines) -> &'a [u8] {
        lines.pixels.resize(512, [0; 512]);
        let pixels = &mut lines.pixels[line][..if control >> 14 & 1 != 0 { 512 } else { 256 }];
        if lines.made[line / 64] >> (line % 64) & 1 == 0 {
            lines.made[line / 64] |= 1 << (line % 64);
            self.lay_tiles(control, line, 0, pixels.as_chunks_mut::<8>().0);
        }
        pixels
    }

    /// Draws all of line `y` of tiled background `bg` straight in the colours of `palette`, last
    /// changed at `change`, if it is kept in those; whether it did.
    pub fn draw_colored(
        &self,
        bg: usize,
        y: usize,
        (palette, change): (&[[u8; 4]; 256], u64),
        out: &mut [[u8; 4]; WIDTH],
        kept: &mut Kept,
    ) -> bool {
        let lines = &mut kept.lines[bg];
        let control = self.reg(0x08 + bg * 2) as usize;
        let of = (control as u16 & 0xDF8C, self.changes[bg]);
        if lines.of != of || lines.drawn < HEIGHT || control & 0x40 != 0 {
            return false;
        }
        if lines.palette != change {
            (lines.palette, lines.alone, lines.colored) = (change, 0, [0; 8]);
        }
        if lines.alone < HEIGHT {
            lines.alone += 1;
            return false;
        }
        let hofs = self.reg(0x10 + bg * 4) as usize & 0x1FF;
        let vofs = self.reg(0x12 + bg * 4) as usize & 0x1FF;
        let line = (y + vofs) & if control >> 15 & 1 != 0 { 511 } else { 255 };
        let width = if control >> 14 & 1 != 0 { 512 } else { 256 };
        if lines.colored[line / 64] >> (line % 64) & 1 == 0 {
            lines.colored[line / 64] |= 1 << (line % 64);
            let mut colors = std::mem::take(&mut lines.colors);
            colors.resize(512, [[0; 4]; 512]);
            let pixels = self.kept_line(control, line, lines);
            for (color, pixel) in colors[line].iter_mut().zip(pixels) {
                *color = palette[*pixel as usize];
            }
            lines.colors = colors;
        }
        copy_around(&lines.colors[line][..width], hofs, out);
        true
    }

    /// Lays tiles of line `line` of a tiled background side by side, from the one in `column`.
    fn lay_tiles(&self, control: usize, line: usize, column: usize, out: &mut [[u8; 8]]) {
        let wide = control >> 14 & 1 != 0;
        let chars = (control >> 2 & 3) * 0x4000;
        let screen = (control >> 8 & 31) * 0x800;
        let row = screen + (line / 256) * if wide { 0x1000 } else { 0x800 } + (line % 256) / 8 * 64;
        let tiles = self.tiles();
        // The map's row of entries, and the one in the screen to the right of it.
        let half = |at: usize| {
            let row = &tiles[at & 0xFFC0..][..64];
            row.as_chunks::<2>().0.first_chunk::<32>().unwrap()
        };
        let halves = [half(row), half(row + if wide { 0x800 } else { 0 })];
        let entry = |column: usize| {
            u16::from_le_bytes(halves[column / 32 % 2][column % 32]) as usize
        };
        // Where in a tile its row is, for one upside down too.
        let within = |entry: usize| line % 8 ^ (entry >> 11 & 1) * 7;
        if control & 0x80 != 0 {
            for (i, out) in out.iter_mut().enumerate() {
                let entry = entry(column + i);
                let at = chars + (entry & 0x3FF) * 64 + within(entry) * 8;
                // All of the row inside or outside the backgrounds' VRAM.
                let bits = tiles.get(at..at + 8).map_or(0, |row| {
                    u64::from_le_bytes(row.try_into().unwrap())
                });
                *out = row8(bits, entry & 0x400 != 0).to_le_bytes();
            }
        } else {
            for (i, out) in out.iter_mut().enumerate() {
                let entry = entry(column + i);
                let at = chars + (entry & 0x3FF) * 32 + within(entry) * 4;
                let bits = tiles.get(at..at + 4).map_or(0, |row| {
                    u32::from_le_bytes(row.try_into().unwrap())
                });
                *out = row4(bits, entry & 0x400 != 0, (entry >> 12) * 16).to_le_bytes();
            }
        }
    }

    /// An affine background's place in its picture at the line's pixel 0, and what it moves by
    /// from pixel to pixel, in 8.8 fixed point.
    fn path(&self, bg: usize) -> ([i32; 2], [i32; 2]) {
        let base = 0x20 + (bg - 2) * 0x10;
        let step = [self.reg(base), self.reg(base + 4)].map(|step| step as i16 as i32);
        (self.affine[bg - 2], step)
    }

    fn draw_affine(
        &self,
        bg: usize,
        (x0, x1): (usize, usize),
        out: &mut Row,
        picture: &mut Picture,
    ) {
        let control = self.reg(0x08 + bg * 2) as usize;
        let shift = 7 + (control >> 14) as u32;
        let size = 1u32 << shift;
        let ([tx, ty], [pa, pc]) = self.path(bg);
        let of = (control as u16 & 0xDF0C, self.changes[bg]);
        if picture.of != of {
            picture.forget();
            picture.of = of;
        }
        let (mut x0, mut x1) = (x0, x1);
        if control & 0x2000 == 0 {
            // It doesn't go on past its edges: clear but for the stretch within them.
            let size = size as i32;
            let stretch = within(within(x0 as i32..x1 as i32, tx, pa, size), ty, pc, size);
            if stretch.is_empty() {
                out[PAD + x0..PAD + x1].fill(0);
                return;
            }
            let (from, to) = (stretch.start as usize, stretch.end as usize);
            out[PAD + x0..PAD + from].fill(0);
            out[PAD + to..PAD + x1].fill(0);
            (x0, x1) = (from, to);
        }
        if picture.made && pc == 0 {
            // Not rotated: all of one row.
            let out = &mut out[PAD + x0..PAD + x1];
            let row = ((ty >> 8) as u32 & (size - 1)) as usize;
            let row = &picture.pixels[row << shift..][..size as usize];
            // The narrowest are less than a line.
            if pa == 0x100 && size >= 256 {
                let from = (tx >> 8).wrapping_add(x0 as i32) as usize;
                copy_around(row, from & (size as usize - 1), out);
                return;
            }
            for (out, x) in out.iter_mut().zip(x0 as i32..) {
                let px = (tx.wrapping_add(pa * x) >> 8) as usize;
                *out = row[px & (row.len() - 1)];
            }
            return;
        }
        // Where each pixel is in the background, line after line.
        let mut places = [0u32; WIDTH];
        let at = |x: i32| {
            let px = (tx.wrapping_add(pa * x) >> 8) as u32;
            let py = (ty.wrapping_add(pc * x) >> 8) as u32;
            (px, py)
        };
        for (place, x) in places[x0..x1].iter_mut().zip(x0 as i32..) {
            let (px, py) = at(x);
            *place = (py & (size - 1)) << shift | px & (size - 1);
        }
        let out = &mut out[PAD..][..WIDTH];
        picture.drawn += x1 - x0;
        if !picture.made && picture.drawn > (size * size) as usize / 2 {
            self.make(control, shift, &mut picture.pixels);
            picture.made = true;
        }
        if picture.made {
            let (out, places) = (&mut out[x0..x1], &places[x0..x1]);
            match shift {
                7 => look_up::<0x4000>(&picture.pixels, places, out),
                8 => look_up::<0x1_0000>(&picture.pixels, places, out),
                9 => look_up::<0x4_0000>(&picture.pixels, places, out),
                _ => look_up::<0x10_0000>(&picture.pixels, places, out),
            }
        } else {
            let chars = (control >> 2 & 3) as u32 * 0x4000;
            let screen = (control >> 8 & 31) as u32 * 0x800;
            let tiles = self.tiles();
            // Where each one's tile is in the map and, above that, where it would be in tile 0.
            for place in &mut places[x0..x1] {
                let (px, py) = (*place & (size - 1), *place >> shift);
                let map = screen + (py >> 3 << (shift - 3)) + (px >> 3);
                *place = map & 0xFFFF | chars << 16 | (py & 7) << 19 | (px & 7) << 16;
            }
            for (out, place) in out[x0..x1].iter_mut().zip(&places[x0..x1]) {
                let tile = tiles[*place as u16 as usize] as usize;
                *out = tiles[tile * 64 + (place >> 16) as usize & 0xFFFF];
            }
        }
    }

    /// Makes an affine background's `Picture::pixels`.
    #[cold]
    #[inline(never)]
    fn make(&self, control: usize, shift: u32, pixels: &mut Vec<u8>) {
        let chars = (control >> 2 & 3) * 0x4000;
        let screen = (control >> 8 & 31) * 0x800;
        let tiles = self.tiles();
        pixels.resize(1 << (shift * 2), 0);
        for (y, line) in pixels.chunks_exact_mut(1 << shift).enumerate() {
            for (column, out) in line.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                let map = screen + (y >> 3 << (shift - 3)) + column;
                let tile = tiles[map & 0xFFFF] as usize;
                let at = chars + tile * 64 + y % 8 * 8 & 0xFFF8;
                out.copy_from_slice(&tiles[at..at + 8]);
            }
        }
    }

    /// Calls `pixel` with each of `x0..x1` and which pixel of a bitmap of `width` by `height`
    /// shows there.
    #[inline(always)]
    fn over_bitmap(
        &self,
        (width, height): (i32, i32),
        (x0, x1): (usize, usize),
        mut pixel: impl FnMut(usize, Option<usize>),
    ) {
        let ([tx, ty], [pa, pc]) = self.path(2);
        for x in x0..x1 {
            let px = tx.wrapping_add(pa * x as i32) >> 8;
            let py = ty.wrapping_add(pc * x as i32) >> 8;
            let inside = (0..width).contains(&px) && (0..height).contains(&py);
            pixel(x, inside.then(|| (py * width + px) as usize));
        }
    }

    #[inline(never)]
    fn draw_bitmap(&self, dispcnt: u16, (x0, x1): (usize, usize), out: &mut Row) {
        let page = if dispcnt & 0x10 != 0 { 0xA000 } else { 0 };
        let ([tx, ty], step) = self.path(2);
        let (left, line) = (tx >> 8, ty >> 8);
        // Unscaled and unrotated, a line of the screen is one of the bitmap.
        if step == [0x100, 0] && left == 0 && (0..160).contains(&line) {
            let row = &self.vram[page + line as usize * WIDTH..][..WIDTH];
            out[PAD + x0..PAD + x1].copy_from_slice(&row[x0..x1]);
            return;
        }
        self.over_bitmap((240, 160), (x0, x1), |x, at| {
            out[PAD + x] = at.map_or(0, |at| self.vram[page + at]);
        });
    }

    #[inline(never)]
    fn draw_colors(
        &self,
        mode: u16,
        dispcnt: u16,
        (x0, x1): (usize, usize),
        out: &mut Row,
        colors: &mut [u16; WIDTH],
    ) {
        let (page, size) = match (mode, dispcnt & 0x10 != 0) {
            (3, _) => (0, (240, 160)),
            (_, false) => (0, (160, 128)),
            (_, true) => (0xA000, (160, 128)),
        };
        let ([tx, ty], step) = self.path(2);
        let line = ty >> 8;
        if mode == 3 && step == [0x100, 0] && tx >> 8 == 0 && (0..160).contains(&line) {
            let row = &self.vram[line as usize * WIDTH * 2..][..WIDTH * 2];
            let row = &row.as_chunks::<2>().0[x0..x1];
            for (color, bytes) in colors[x0..x1].iter_mut().zip(row) {
                *color = u16::from_le_bytes(*bytes) & 0x7FFF;
            }
            out[PAD + x0..PAD + x1].fill(1);
            return;
        }
        self.over_bitmap(size, (x0, x1), |x, at| {
            out[PAD + x] = at.is_some() as u8;
            colors[x] = at.map_or(0, |at| self.vram16(page + at * 2) & 0x7FFF);
        });
    }
}
