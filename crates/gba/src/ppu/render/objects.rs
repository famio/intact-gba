//! A line's objects, worked out once a line: for each pixel the palette entry of the object that
//! shows there and how it goes among the backgrounds.

use super::super::{Ppu, WIDTH, fetch};
use super::lines::{row4, row8, within};
use std::ops::Range;

/// A line has room for an object that starts or ends outside the picture, at most 128 pixels
/// wide: its pixel `x` is at `PAD + x`.
pub const PAD: usize = 128;
type Row = [u8; WIDTH + 2 * PAD + 16];

/// `priority` where no object shows.
pub const NONE: u8 = 4;

#[derive(Clone)]
pub struct Objects {
    /// Entry in the objects' half of the palette, 0 where none shows.
    pub index: Row,
    pub priority: Row,
    /// 1 where a semi-transparent object shows.
    pub semi: Row,
    /// 1 where the object window is.
    pub window: Row,
    /// Whether the last object to have the pixel is under mosaic, once `mosaics`.
    mosaic: Row,
    mosaics: bool,
    /// Whether any is semi-transparent, and the priorities there are, by bit.
    pub any_semi: bool,
    pub levels: u8,
    /// The stretch drawn into since it was last cleared.
    dirty: (usize, usize),
    /// The line they were worked out for.
    found_for: Option<u16>,
    /// As of the OAM write count `rows_for`.
    rows: Rows,
    rows_for: Option<u64>,
}

/// Each object's first line and the lines its box covers, 0 when it is not drawn.
#[derive(Clone)]
pub struct Rows {
    tops: [u8; 128],
    heights: [u8; 128],
}

// Object sizes by shape and size, in pixels.
pub const SIZES: [[(i32, i32); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

impl Rows {
    pub fn new(oam: &[u8; 0x400]) -> Self {
        let mut rows = Self { tops: [0; 128], heights: [0; 128] };
        for index in 0..128 {
            let a0 = u16::from_le_bytes([oam[index * 8], oam[index * 8 + 1]]);
            let a1 = oam[index * 8 + 3] >> 6;
            let (affine, double) = (a0 & 0x100 != 0, a0 & 0x200 != 0);
            let shape = a0 >> 14;
            let shown = (affine || !double) && a0 >> 10 & 3 != 3 && shape != 3;
            let height = if shown {
                SIZES[shape as usize][a1 as usize].1 << (affine && double) as u32
            } else {
                0
            };
            // Boxes are at most 128 lines tall.
            rows.tops[index] = a0 as u8;
            rows.heights[index] = height as u8;
        }
        rows
    }

    /// Which objects' boxes reach line `y`, by bit.
    pub fn on_line(&self, y: usize) -> u128 {
        let mut hit = [0u8; 128];
        for ((hit, top), height) in hit.iter_mut().zip(&self.tops).zip(&self.heights) {
            *hit = ((y as u8).wrapping_sub(*top) < *height) as u8;
        }
        let mut bits = 0;
        for (i, eight) in hit.as_chunks::<8>().0.iter().enumerate() {
            // Gathers the low bit of each byte in the top one.
            let gathered = u64::from_le_bytes(*eight).wrapping_mul(0x0102_0408_1020_4080) >> 56;
            bits |= (gathered as u128) << (i * 8);
        }
        bits
    }
}

/// How an object goes among the others.
#[derive(Clone, Copy)]
struct Kind {
    priority: u8,
    semi: bool,
    window: bool,
}

impl Objects {
    pub fn new() -> Self {
        Self {
            index: [0; _],
            priority: [NONE; _],
            semi: [0; _],
            window: [0; _],
            mosaic: [0; _],
            mosaics: false,
            any_semi: false,
            levels: 0,
            dirty: (0, 0),
            found_for: None,
            rows: Rows { tops: [0; 128], heights: [0; 128] },
            rows_for: None,
        }
    }

    /// Forgets the last line's objects, which a line left in forced blank never replaced.
    pub fn new_line(&mut self) {
        self.found_for = None;
    }

    /// Forgets `rows`, which OAM may no longer match.
    pub fn forget_rows(&mut self) {
        self.rows_for = None;
    }

    /// The stretch of the picture any may be in.
    pub fn stretch(&self) -> Range<usize> {
        let on_screen = |at: usize| at.clamp(PAD, PAD + WIDTH) - PAD;
        on_screen(self.dirty.0)..on_screen(self.dirty.1)
    }

    fn clear(&mut self) {
        let (from, to) = std::mem::take(&mut self.dirty);
        // Mostly there is nothing, and four fills of nothing take time for each line.
        if from != to {
            self.index[from..to].fill(0);
            self.priority[from..to].fill(NONE);
            self.semi[from..to].fill(0);
            self.window[from..to].fill(0);
            if self.mosaics {
                self.mosaic[from..to].fill(0);
            }
        }
        self.mosaics = false;
        self.any_semi = false;
        self.levels = 0;
    }

    /// Notes `from..to` as drawn into.
    fn dirty(&mut self, from: usize, to: usize) {
        self.dirty = if self.dirty.0 == self.dirty.1 {
            (from, to)
        } else {
            (self.dirty.0.min(from), self.dirty.1.max(to))
        };
    }

    /// Which objects' boxes reach line `y`, by bit.
    pub fn on_line(&self, y: usize) -> u128 {
        self.rows.on_line(y)
    }

    /// Lays an object's pixels from `at` on over those before it. A lower number shows over a
    /// higher, and of the same the earlier. An object's clear pixels, too, give the pixel all of
    /// theirs but the colour where an opaque one would show (taken on the console: GBA_MiSTer's
    /// issue 38; Golden Sun counts on it): without mosaic that tells only where objects behind
    /// left one. With `HOLES`, those not `inside` leave the line alone.
    #[inline(always)]
    fn lay<const HOLES: bool>(
        &mut self,
        at: usize,
        pixels: &[[u8; 8]],
        inside: &[[bool; 8]],
        kind: Kind,
    ) {
        let n = pixels.len() * 8;
        self.dirty(at, at + n);
        let pixels = pixels.as_flattened();
        let inside = if HOLES { &inside.as_flattened()[..n] } else { &[true; 128][..n] };
        if kind.window {
            let window = &mut self.window[at..][..n];
            for ((window, pixel), inside) in window.iter_mut().zip(pixels).zip(inside) {
                *window |= (*pixel != 0) as u8 & *inside as u8;
            }
            return;
        }
        let index = &mut self.index[at..][..n];
        let priority = &mut self.priority[at..][..n];
        let semi = &mut self.semi[at..][..n];
        // Sixteen at a time, and the eight that may be left.
        let (indices, index) = index.as_chunks_mut::<16>();
        let (priorities, priority) = priority.as_chunks_mut::<16>();
        let (semis, semi) = semi.as_chunks_mut::<16>();
        let (many, pixels) = pixels.as_chunks::<16>();
        let (insides, inside) = inside.as_chunks::<16>();
        let blocks = indices.iter_mut().zip(priorities).zip(semis).zip(many).zip(insides);
        let mut any = false;
        for ((((index, priority), semi), pixels), inside) in blocks {
            any |= lay_some::<HOLES, 16>(index, priority, semi, pixels, inside, kind);
        }
        if let (Some(index), Some(priority), Some(semi), Some(pixels), Some(inside)) = (
            index.first_chunk_mut(),
            priority.first_chunk_mut(),
            semi.first_chunk_mut(),
            pixels.first_chunk(),
            inside.first_chunk(),
        ) {
            any |= lay_some::<HOLES, 8>(index, priority, semi, pixels, inside, kind);
        }
        if any {
            self.levels |= 1 << kind.priority;
            self.any_semi |= kind.semi;
        }
    }

    /// The same a pixel at a time for a line with mosaic, for which each notes whether the object
    /// is under it.
    fn lay_with_mosaic(&mut self, at: usize, pixel: u8, kind: Kind, mosaic: bool) {
        if self.index[at] != 0 && kind.priority >= self.priority[at] {
            return;
        }
        if pixel != 0 {
            self.index[at] = pixel;
        }
        self.priority[at] = kind.priority;
        self.semi[at] = kind.semi as u8;
        self.mosaic[at] = mosaic as u8;
        self.levels |= 1 << kind.priority;
        self.any_semi |= kind.semi;
    }

    /// Horizontal mosaic, which the hardware makes of the line's objects as they go out, whatever
    /// object each pixel is of: one under mosaic between the multiples of `size` shows the pixel
    /// before it, held, unless that isn't under mosaic or is behind it. So a block runs on from
    /// one object into the next (hw-test sprite-hmosaic).
    #[cold]
    fn hold(&mut self, size: usize) {
        let (from, to) = (self.dirty.0.max(PAD), self.dirty.1.min(PAD + WIDTH));
        let mut held = [0; 4];
        for at in from..to {
            let pixel = [
                self.index[at],
                self.priority[at],
                self.semi[at],
                self.mosaic[at],
            ];
            if (at - PAD).is_multiple_of(size) || pixel[3] == 0 || held[3] == 0 || pixel[1] < held[1]
            {
                held = pixel;
            } else {
                [self.index[at], self.priority[at], self.semi[at], self.mosaic[at]] = held;
            }
        }
    }
}

/// `Objects::lay` for `N` pixels; whether any of them shows.
#[inline(always)]
fn lay_some<const HOLES: bool, const N: usize>(
    index: &mut [u8; N],
    priority: &mut [u8; N],
    semi: &mut [u8; N],
    pixels: &[u8; N],
    inside: &[bool; N],
    kind: Kind,
) -> bool {
    let mut any = [0; N];
    for i in 0..N {
        let ahead = (kind.priority < priority[i]) & (!HOLES || inside[i]);
        let shows = ahead & (pixels[i] | index[i] != 0);
        index[i] = pick(ahead & (pixels[i] != 0), pixels[i], index[i]);
        priority[i] = pick(shows, kind.priority, priority[i]);
        semi[i] = pick(shows, kind.semi as u8, semi[i]);
        any[i] = shows as u8;
    }
    any != [0; N]
}

/// `a` or `b`, written so that loops doing it stay free of branches and become vectors.
#[inline(always)]
fn pick(first: bool, a: u8, b: u8) -> u8 {
    let mask = (first as u8).wrapping_neg();
    a & mask | b & !mask
}

/// An object's picture in VRAM.
#[derive(Clone, Copy)]
pub struct Tiles {
    pub first: usize,
    /// From one row of tiles to the next, in tiles of 32 bytes.
    pub row: usize,
    pub colors256: bool,
    /// The first entry of its palette bank, for 16 colours.
    pub bank: usize,
}

impl Tiles {
    /// Where in VRAM the row `ty` of pixels starts, in column `column` of tiles.
    #[inline(always)]
    fn at(&self, column: usize, ty: usize) -> usize {
        let block = (ty / 8) * self.row + column * if self.colors256 { 2 } else { 1 };
        let tile = 0x1_0000 + ((self.first + block) & 0x3FF) * 32;
        tile + (ty % 8) * if self.colors256 { 8 } else { 4 }
    }

    /// The eight pixels there.
    #[inline(always)]
    fn eight(&self, vram: &[u8; 0x1_8000], column: usize, ty: usize, flip: bool) -> [u8; 8] {
        let at = self.at(column, ty);
        if self.colors256 {
            // The last tile's second half is past the end of VRAM.
            let bits = vram.get(at..at + 8).map_or(0, |row| {
                u64::from_le_bytes(row.try_into().unwrap())
            });
            row8(bits, flip)
        } else {
            let bits = u32::from_le_bytes(vram[at..at + 4].try_into().unwrap());
            row4(bits, flip, self.bank)
        }
        .to_le_bytes()
    }

    /// One pixel, 0 where it is clear.
    #[inline(always)]
    pub fn pixel(&self, vram: &[u8; 0x1_8000], tx: usize, ty: usize) -> u8 {
        let at = self.at(tx / 8, ty);
        if self.colors256 {
            // As in `eight`.
            return vram.get(at + tx % 8).copied().unwrap_or(0);
        }
        let pixel = vram[at + tx % 8 / 2] >> (tx % 2 * 4) & 15;
        if pixel != 0 { pixel | self.bank as u8 } else { 0 }
    }
}

impl Ppu {
    /// Works out `rows` again where OAM has changed since.
    pub(in super::super) fn find_object_rows(&mut self) {
        let objects = &mut self.scratch.objects;
        if objects.rows_for == Some(self.changes.last_to_oam()) {
            return;
        }
        objects.rows_for = Some(self.changes.last_to_oam());
        objects.rows = Rows::new(&self.oam);
    }

    /// The width of object `index`'s box and whether it is scaled, when that reaches line `y`;
    /// the rows have to be found.
    pub(in super::super) fn object_on_line(&self, index: usize, y: usize) -> Option<(usize, bool)> {
        let objects = &self.scratch.objects;
        if (y as u8).wrapping_sub(objects.rows.tops[index]) >= objects.rows.heights[index] {
            return None;
        }
        let at = index * 8;
        let (a0, size) = (self.oam[at + 1], self.oam[at + 3] >> 6);
        let width = SIZES[(a0 >> 6) as usize][size as usize].0 as usize;
        let affine = a0 & 1 != 0;
        Some((width << (affine && a0 & 2 != 0) as u32, affine))
    }

    /// Works out the line's objects, once a line.
    pub(super) fn find_objects(&mut self, dispcnt: u16) {
        if !self.objects_found() {
            self.scratch.objects.found_for = Some(self.vcount);
            self.draw_objects(dispcnt, self.vcount as usize);
        }
    }

    /// Whether the line's objects are worked out already.
    pub(in super::super) fn objects_found(&self) -> bool {
        self.scratch.objects.found_for == Some(self.vcount)
    }

    fn draw_objects(&mut self, dispcnt: u16, y: usize) {
        self.scratch.objects.clear();
        if dispcnt & 0x1000 == 0 {
            return;
        }
        let one_dimensional = dispcnt & 0x40 != 0;
        let bitmap = dispcnt & 7 >= 3;
        let [_, _, mosaic_x, mosaic_y] = self.mosaic();
        self.find_object_rows();
        // Most lines have time to spare for all their objects, told without working it out.
        let steps = self.object_steps();
        let mut most = fetch::ALL_FIRST_WORDS;
        let mut in_time: Option<[u8; 128]> = None;
        let mut left_over = self.scratch.objects.on_line(y);
        while left_over != 0 {
            let number = left_over.trailing_zeros() as usize;
            left_over &= left_over - 1;
            let at = number * 8;
            let attributes = u64::from_le_bytes(self.oam[at..at + 8].try_into().unwrap());
            let (a0, a1, a2) = (
                attributes as usize & 0xFFFF,
                (attributes >> 16) as usize & 0xFFFF,
                (attributes >> 32) as usize & 0xFFFF,
            );
            let affine = a0 & 0x100 != 0;
            // Those with no such shape or mode are on no line.
            let (width, height) = SIZES[(a0 >> 14).min(2)][a1 >> 14];
            let double = (affine && a0 & 0x200 != 0) as u32;
            let (box_w, box_h) = (width << double, height << double);
            most += fetch::most_steps(box_w as usize, affine);
            if most > steps && in_time.is_none() {
                in_time = Some(self.object_pixels(y));
            }
            let tile = a2 & 0x3FF;
            if bitmap && tile < 512 {
                continue;
            }
            let left = ((a1 & 0x1FF) as i32) << 23 >> 23;
            let read = in_time.as_ref().map_or(box_w, |pixels| pixels[number] as i32);
            if left >= WIDTH as i32 || left + read <= 0 {
                continue;
            }
            let mut line = (y as i32 - (a0 & 0xFF) as i32).rem_euclid(256);
            let mosaic = a0 & 0x1000 != 0;
            if mosaic {
                line -= (y as i32 % mosaic_y as i32).min(line);
            }
            let mosaic = mosaic && mosaic_x > 1;
            let mode = a0 >> 10 & 3;
            let kind = Kind {
                priority: (a2 >> 10 & 3) as u8,
                semi: mode == 1,
                window: mode == 2,
            };
            let colors256 = a0 & 0x2000 != 0;
            let tiles = Tiles {
                first: tile,
                row: if one_dimensional {
                    width as usize / 8 * if colors256 { 2 } else { 1 }
                } else {
                    32
                },
                colors256,
                bank: (a2 >> 12) * 16,
            };
            let objects = &mut self.scratch.objects;
            objects.mosaics |= mosaic && !kind.window;
            let n = read as usize;
            // The object's line, as its box has it, and the stretch of that worked out: all of it
            // unless the object is scaled.
            let mut pixels = [0u8; 128];
            let mut inside = [!affine; 128];
            let mut stretch = 0..n;
            if affine {
                let group = (a1 >> 9 & 31) * 32;
                let p = |i: usize| {
                    let at = group + 6 + i * 8;
                    i16::from_le_bytes([self.oam[at], self.oam[at + 1]]) as i32
                };
                let (cx, cy) = (-box_w / 2, line - box_h / 2);
                let u = p(0) * cx + p(1) * cy + (width / 2 << 8);
                let v = p(2) * cx + p(3) * cy + (height / 2 << 8);
                // Much of a box is outside the picture there: only what is in it, and on the
                // screen.
                let shown = (-left).max(0)..read.min(WIDTH as i32 - left);
                let shown = within(within(shown, u, p(0), width), v, p(2), height);
                if shown.is_empty() {
                    // A mosaic takes what is outside for clear pixels, below.
                    if !mosaic {
                        continue;
                    }
                } else {
                    stretch = shown.start as usize..shown.end as usize;
                    inside[stretch.clone()].fill(true);
                    turned(
                        &tiles,
                        &self.vram,
                        (u + p(0) * shown.start, v + p(2) * shown.start),
                        (p(0), p(2)),
                        width as usize,
                        &mut pixels[stretch.clone()],
                    );
                }
            } else {
                let ty = if a1 & 0x2000 != 0 { height - 1 - line } else { line } as usize;
                let hflip = a1 & 0x1000 != 0;
                let columns = width as usize / 8;
                for (i, out) in pixels.as_chunks_mut::<8>().0[..columns].iter_mut().enumerate() {
                    let column = if hflip { columns - 1 - i } else { i };
                    *out = tiles.eight(&self.vram, column, ty, hflip);
                }
            }
            let at = (PAD as i32 + left) as usize;
            if objects.mosaics && !kind.window || mosaic {
                let on_screen = (-left).max(0) as usize..n.min((WIDTH as i32 - left) as usize);
                if on_screen.is_empty() {
                    continue;
                }
                objects.dirty(at + on_screen.start, at + on_screen.end);
                for x in on_screen {
                    if kind.window {
                        // Mosaic holds the finished line's pixels, below; the object window's,
                        // kept apart from them, are held here, within the object.
                        let held = x - ((left + x as i32) as usize % mosaic_x).min(x);
                        if inside[held] {
                            objects.window[at + x] |= (pixels[held] != 0) as u8;
                        }
                    } else if inside[x] || mosaic {
                        // Off the picture of a scaled object: clear under mosaic, which holds
                        // it; otherwise taken to leave the line alone.
                        let pixel = if inside[x] { pixels[x] } else { 0 };
                        objects.lay_with_mosaic(at + x, pixel, kind, mosaic);
                    }
                }
            } else {
                // Those there was no time for leave the line alone as well.
                let cut = n < box_w as usize;
                if cut {
                    inside[n..box_w as usize].fill(false);
                }
                let eights = stretch.start / 8..stretch.end.div_ceil(8);
                let at = at + eights.start * 8;
                let pixels = &pixels.as_chunks::<8>().0[eights.clone()];
                let inside = &inside.as_chunks::<8>().0[eights];
                if affine || cut {
                    objects.lay::<true>(at, pixels, inside, kind);
                } else {
                    objects.lay::<false>(at, pixels, inside, kind);
                }
            }
        }
        if self.scratch.objects.mosaics {
            self.scratch.objects.hold(mosaic_x);
        }
    }
}

/// A line of a scaled or rotated object, from `(u, v)` in its picture, `width` pixels wide, on by
/// `(du, dv)` a pixel, in 8.8 fixed point; all of it inside that.
#[inline(always)]
fn turned(
    tiles: &Tiles,
    vram: &[u8; 0x1_8000],
    (u, v): (i32, i32),
    (du, dv): (i32, i32),
    width: usize,
    out: &mut [u8],
) {
    if dv == 0 {
        // Not rotated: all of one row, which is as one of an unscaled object.
        let ty = (v >> 8) as usize;
        let mut row = [[0; 8]; 8];
        for (column, eight) in row[..width / 8].iter_mut().enumerate() {
            *eight = tiles.eight(vram, column, ty, false);
        }
        let row = row.as_flattened();
        let row: &[u8; 64] = row.try_into().unwrap();
        for (out, i) in out.iter_mut().zip(0..) {
            *out = row[(u + du * i >> 8) as usize % 64];
        }
        return;
    }
    let n = out.len();
    let mut places = [0u32; 128];
    let places = &mut places[..n];
    let (first, row) = (tiles.first as u32, tiles.row as u32);
    let wide = tiles.colors256 as u32;
    for i in 0..n {
        let tx = (u + du * i as i32 >> 8) as u32;
        let ty = (v + dv * i as i32 >> 8) as u32;
        let block = (ty >> 3).wrapping_mul(row).wrapping_add(tx >> 3 << wide);
        let tile = first.wrapping_add(block) & 0x3FF;
        // In nibbles.
        places[i] = (tile << 6) + (((ty & 7) << 3 | tx & 7) << wide);
    }
    if tiles.colors256 {
        for (out, place) in out.iter_mut().zip(places) {
            let at = 0x1_0000 + (*place >> 1) as usize;
            *out = vram.get(at).copied().unwrap_or(0);
        }
    } else {
        let bank = tiles.bank as u8;
        for (out, place) in out.iter_mut().zip(places) {
            let byte = vram[0x1_0000 + (*place >> 1 & 0x7FFF) as usize];
            *out = byte >> (*place & 1) * 4 & 15;
        }
        for out in out {
            *out = if *out != 0 { *out | bank } else { 0 };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_have_every_line_of_a_box_and_no_other() {
        // Lines by shape (square, wide, tall) and size.
        let lines = [[8, 16, 32, 64], [8, 8, 16, 32], [16, 32, 32, 64]];
        // Every shape, size, mode and scaling, each with a few first lines.
        for (kind, top) in (0..256).flat_map(|kind| [0, 1, 100, 159, 200, 255].map(|top| (kind, top))) {
            let [shape, size, mode, scaling] = [kind >> 6, kind >> 4 & 3, kind >> 2 & 3, kind & 3];
            let mut oam = [0; 0x400];
            // Those not looked at are hidden.
            oam.chunks_exact_mut(8).for_each(|object| object[1] = 2);
            let number = kind % 128;
            oam[number * 8..][..4].copy_from_slice(&[
                top as u8,
                (shape << 6 | mode << 2 | scaling) as u8,
                0,
                (size << 6) as u8,
            ]);
            let tall = match (shape, mode, scaling) {
                (3, ..) | (_, 3, _) | (.., 2) => 0,
                (.., 3) => lines[shape][size] * 2,
                _ => lines[shape][size],
            };
            let rows = Rows::new(&oam);
            for y in 0..256 {
                // The lines go on from 255 to 0.
                let on = (0..tall).any(|line| (top + line) % 256 == y);
                assert_eq!(rows.on_line(y), (on as u128) << number, "{kind:#x} from {top}, line {y}");
            }
        }
    }
}
