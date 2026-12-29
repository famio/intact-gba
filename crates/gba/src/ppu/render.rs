//! Drawing a stretch of the current line: backgrounds, objects, windows and colour effects, as
//! GBATEK's "LCD" chapters describe them.
//!
//! Each layer's pixels are first worked out as entries of the palette, then laid over one another
//! from the back, and only what shows in the end is given its colour. All but the looking up is
//! done on many pixels at once, by loops with no branches that the compiler makes vectors of.

pub(super) mod fine;
mod lines;
mod objects;

use super::changes::Asked;
use super::{BLANK, Ppu, WIDTH};
use std::ops::Range;
use lines::{Kept, PAD, Row, View};
use objects::{Objects, PAD as OBJECTS};

const BLDCNT: usize = 0x50;
const BLDALPHA: usize = 0x52;
const BLDY: usize = 0x54;
const MOSAIC: usize = 0x4C;

const OBJ: usize = 4;
const BACKDROP: usize = 5;

/// What a line needs drawn once and kept while its stretches are drawn.
#[derive(Clone)]
pub struct Scratch {
    /// Each background's.
    rows: [Row; 4],
    /// Which of them showed at every pixel when last looked at, by bit.
    full: u8,
    /// The colours of a background that isn't of palette entries.
    colors: [u16; WIDTH],
    kept: Kept,
    objects: Objects,
    /// The palette as RGBA, and after it the same brightened or darkened.
    rgba: [[u8; 4]; 1024],
    /// That second half for every coefficient, brightened and then darkened, and the banks of 16
    /// colours worked out of each, by bit; which of them `rgba` has.
    shades: [[[u8; 4]; 512]; SHADES],
    shaded_banks: [u32; SHADES],
    shaded_for: usize,
    /// The banks that have changed since.
    unshaded: u32,
}

/// Both effects, by coefficients of 0 to 16.
const SHADES: usize = 2 * 17;
/// None of them.
const UNSHADED: usize = SHADES;

impl Scratch {
    pub fn new() -> Box<Self> {
        Box::new(Self {
            rows: [[0; _]; 4],
            full: 0,
            colors: [0; WIDTH],
            kept: Kept::new(),
            objects: Objects::new(),
            rgba: [rgba(0); 1024],
            shades: [[rgba(0); 512]; SHADES],
            shaded_banks: [0; SHADES],
            shaded_for: UNSHADED,
            unshaded: 0,
        })
    }

    pub fn new_line(&mut self) {
        self.objects.new_line();
    }

    /// Which objects' boxes reach line `y`, by bit; the rows have to be found.
    pub fn objects_on(&self, y: usize) -> u128 {
        self.objects.on_line(y)
    }

    /// Forgets what was worked out ahead from memories that have just been loaded.
    pub fn forget(&mut self) {
        self.objects.forget_rows();
        self.kept.forget();
    }

    /// The colours of `pixels`, going by the bits in `entries` alone.
    #[inline(always)]
    fn look_up(&self, out: &mut [[u8; 4]], pixels: &[u16], entries: u16) {
        let entries = entries & (ENTRY | FIRST);
        // Four at a time, from one word.
        let all = entries as u64 * 0x0001_0001_0001_0001;
        let (fours, rest) = pixels.as_chunks::<4>();
        let (outs, out_rest) = out.as_chunks_mut::<4>();
        for (out, four) in outs.iter_mut().zip(fours) {
            let four = four[0] as u64
                | (four[1] as u64) << 16
                | (four[2] as u64) << 32
                | (four[3] as u64) << 48;
            let four = four & all;
            *out = std::array::from_fn(|i| self.rgba[(four >> (i * 16)) as usize & 0x3FF]);
        }
        for (out, pixel) in out_rest.iter_mut().zip(rest) {
            *out = self.rgba[(pixel & entries) as usize];
        }
    }
}

// A pixel on its way to the screen: an entry of the palette in the low nine bits, and of the layer
// it is of whether BLDCNT has it as a first and as a second target, whether it is a semi-transparent
// object's, and whether its colour is in `Scratch::colors` instead.
const ENTRY: u16 = 0x1FF;
/// So that together with `ENTRY` it finds the shaded colour in `Scratch::rgba`.
const FIRST: u16 = 1 << 9;
const SECOND: u16 = 1 << 10;
const SEMI: u16 = 1 << 11;
const DIRECT: u16 = 1 << 12;

type Pixels = [u16; WIDTH];

/// The backgrounds that show in a stretch of a line.
struct Shown {
    /// Those with anything that may show, by bit: 4 for each priority, the first in front.
    order: u16,
    /// The last priority with anything that isn't covered.
    last: usize,
    /// Whether any pixel may blend with the one under it.
    blends: bool,
}

/// Whether any of `row` shows.
#[inline(always)]
fn any_shows(row: &[u8]) -> bool {
    row.chunks(16).any(|some| some.iter().fold(0, |any, pixel| any | pixel) != 0)
}

/// Whether all of it does.
#[inline(always)]
fn all_shows(row: &[u8]) -> bool {
    row.iter().fold(0xFF, |least, pixel| least.min(*pixel)) != 0
}

/// The line as laid together so far.
struct Laid<'a> {
    top: &'a mut Pixels,
    /// What is right under it, where a blend needs that.
    under: &'a mut Pixels,
    /// See `window_masks`.
    masks: &'a [u8; WIDTH],
    x0: usize,
    x1: usize,
}

impl Laid<'_> {
    /// Lays a layer over it at `x0..x1`: of what `pixel` gives from there on, those it says show
    /// and where the windows show `layer`.
    #[inline(always)]
    fn over<const UNDER: bool, const WINDOWS: bool>(
        &mut self,
        layer: usize,
        (x0, x1): (usize, usize),
        pixel: impl Fn(usize) -> (bool, u16),
    ) {
        let n = x1 - x0;
        let top = &mut self.top[x0..][..n];
        let under = &mut self.under[x0..][..n];
        let masks = &self.masks[x0..][..n];
        for i in 0..n {
            let (shows, pixel) = pixel(i);
            let shows = shows & (!WINDOWS || masks[i] & 1 << layer != 0);
            if UNDER {
                under[i] = pick(shows, top[i], under[i]);
            }
            top[i] = pick(shows, pixel, top[i]);
        }
    }

    fn background<const UNDER: bool, const WINDOWS: bool>(
        &mut self,
        bg: usize,
        tag: u16,
        row: &Row,
    ) {
        let row = &row[PAD + self.x0..][..self.x1 - self.x0];
        self.over::<UNDER, WINDOWS>(bg, (self.x0, self.x1), |i| (row[i] != 0, row[i] as u16 | tag));
    }

    fn objects<const UNDER: bool, const WINDOWS: bool>(
        &mut self,
        level: u8,
        tag: u16,
        objects: &Objects,
    ) {
        let stretch = objects.stretch();
        let (x0, x1) = (self.x0.max(stretch.start), self.x1.min(stretch.end));
        if x0 >= x1 {
            return;
        }
        let (from, n) = (OBJECTS + x0, x1 - x0);
        let index = &objects.index[from..][..n];
        let priority = &objects.priority[from..][..n];
        let semi = &objects.semi[from..][..n];
        self.over::<UNDER, WINDOWS>(OBJ, (x0, x1), |i| {
            (
                (index[i] != 0) & (priority[i] == level),
                index[i] as u16 | 0x100 | tag | (semi[i] as u16) << SEMI.trailing_zeros(),
            )
        });
    }
}

/// `a` or `b`, written so that loops doing it stay free of branches and become vectors.
#[inline(always)]
fn pick(first: bool, a: u16, b: u16) -> u16 {
    let mask = (first as u16).wrapping_neg();
    a & mask | b & !mask
}

impl Ppu {
    fn palette16(&self, index: usize) -> u16 {
        u16::from_le_bytes([self.palette[index * 2], self.palette[index * 2 + 1]]) & 0x7FFF
    }

    fn mosaic(&self) -> [usize; 4] {
        let m = self.reg(MOSAIC) as usize;
        [
            (m & 15) + 1,
            (m >> 4 & 15) + 1,
            (m >> 8 & 15) + 1,
            (m >> 12 & 15) + 1,
        ]
    }

    /// Keeps the palette's RGBA copy up to date after a write of the halfword at `offset`.
    pub(super) fn palette_written(&mut self, offset: usize) {
        let index = offset >> 1 & 0x1FF;
        self.scratch.rgba[index] = rgba(self.palette16(index));
        self.scratch.unshaded |= 1 << (index >> 4);
    }

    pub(super) fn palette_loaded(&mut self) {
        self.scratch.unshaded = !0;
        for index in 0..512 {
            self.scratch.rgba[index] = rgba(self.palette16(index));
        }
    }

    /// Readies the brightened or darkened colours.
    fn shade_palette(&mut self, effect: u16, evy: u32) {
        let scratch = &mut *self.scratch;
        if scratch.unshaded != 0 {
            for banks in &mut scratch.shaded_banks {
                *banks &= !scratch.unshaded;
            }
            scratch.unshaded = 0;
            scratch.shaded_for = UNSHADED;
        }
        let at = (effect as usize - 2) * 17 + evy as usize;
        if scratch.shaded_for == at {
            return;
        }
        scratch.shaded_for = at;
        let (shades, banks) = (&mut scratch.shades[at], &mut scratch.shaded_banks[at]);
        while *banks != !0 {
            let bank = banks.trailing_ones() as usize;
            *banks |= 1 << bank;
            let colors = &self.palette.as_chunks::<32>().0[bank];
            let shades = &mut shades[bank * 16..][..16];
            for (shaded, color) in shades.iter_mut().zip(colors.as_chunks::<2>().0) {
                let color = u16::from_le_bytes(*color) as u32;
                *shaded = rgba_word(shade(effect, color, evy)).to_le_bytes();
            }
        }
        scratch.rgba[512..].copy_from_slice(shades);
    }

    /// Whether the rest of the current line shows nothing of VRAM at `offsets`: told once the
    /// line's objects are worked out for theirs, and for backgrounds so far only in an unscaled,
    /// unrotated bitmap, whose line is one row of it.
    pub(super) fn unseen(&self, offsets: Range<usize>) -> bool {
        let backgrounds = self.backgrounds_exposed();
        let objects = self.objects_exposed();
        let apart = |shown: &Range<usize>| {
            shown.is_empty() || offsets.end <= shown.start || offsets.start >= shown.end
        };
        apart(&backgrounds) && apart(&objects)
    }

    /// All of VRAM that isn't `unseen`, and what is in between.
    pub(super) fn exposed(&self) -> Range<u32> {
        let (backgrounds, objects) = (self.backgrounds_exposed(), self.objects_exposed());
        let all = match (backgrounds.is_empty(), objects.is_empty()) {
            (false, false) => backgrounds.start..objects.end,
            (true, _) => objects,
            _ => backgrounds,
        };
        all.start as u32..all.end as u32
    }

    fn objects_exposed(&self) -> Range<usize> {
        let dispcnt = self.dispcnt();
        if dispcnt & BLANK != 0 || dispcnt & 0x1000 == 0 || self.objects_found() {
            return 0..0;
        }
        let bitmap = (3..=5).contains(&(dispcnt & 7));
        (if bitmap { 0x1_4000 } else { 0x1_0000 })..self.vram.len()
    }

    fn backgrounds_exposed(&self) -> Range<usize> {
        let dispcnt = self.dispcnt();
        let mode = dispcnt & 7;
        if dispcnt & BLANK != 0 {
            return 0..0;
        }
        if !(3..=5).contains(&mode) {
            return 0..0x1_0000;
        }
        if dispcnt & 0x400 == 0 {
            return 0..0;
        }
        if self.reg(0x0C) & 0x40 != 0 || self.reg(0x20) != 0x100 || self.reg(0x24) != 0 {
            return 0..0x1_4000;
        }
        let (width, height, bytes) = match mode {
            3 => (240, 160, 2),
            4 => (240, 160, 1),
            _ => (160, 128, 2),
        };
        let page = if mode != 3 && dispcnt & 0x10 != 0 {
            0xA000
        } else {
            0
        };
        let py = self.affine[0][1] >> 8;
        if !(0..height).contains(&py) {
            return 0..0;
        }
        let row = page + py as usize * width * bytes;
        row..row + width * bytes
    }

    /// The last change to what each background may show of VRAM; for bitmaps, which are drawn
    /// straight from there, 0.
    fn last_changes(&mut self, dispcnt: u16) -> [u64; 4] {
        if dispcnt & 7 >= 3 {
            return [0; 4];
        }
        let layers = shown_layers(dispcnt);
        std::array::from_fn(|bg| {
            if !layers[bg] {
                return 0;
            }
            let control = self.reg(0x08 + bg * 2);
            let affine = dispcnt & 7 == 2 || (dispcnt & 7, bg) == (1, 2);
            let what = if affine { Asked::Affine(control) } else { Asked::Text(control) };
            self.changes.last_to_background(bg, what)
        })
    }

    /// The last change to what the current line may show of the palette, VRAM and OAM.
    pub(super) fn last_change(&mut self, dispcnt: u16) -> u64 {
        if dispcnt & BLANK != 0 {
            return 0;
        }
        let mut last = self.changes.last_to_palette();
        for change in self.last_changes(dispcnt) {
            last = last.max(change);
        }
        if dispcnt & 7 >= 3 {
            last = last.max(self.changes.last_to_vram(self.backgrounds_exposed()));
        }
        if dispcnt & 0x1000 != 0 {
            // Tile numbers wrap, so an object may reach the first ones in bitmap modes too.
            let vram = self.changes.last_to_vram(0x1_0000..self.vram.len());
            last = last.max(vram).max(self.changes.last_to_oam());
        }
        last
    }

    /// Draws pixels `x0..x1` of the current line.
    pub(super) fn draw(&mut self, x0: usize, x1: usize) {
        let y = self.vcount as usize;
        let dispcnt = self.dispcnt();
        if dispcnt & BLANK != 0 {
            let row = y * WIDTH;
            self.frame[(row + x0) * 4..(row + x1) * 4].fill(0xFF);
            return;
        }
        self.find_objects(dispcnt);
        let effect = self.reg(BLDCNT) >> 6 & 3;
        let windows = dispcnt & 0xE000 != 0;
        if effect == 0 && !windows && self.scratch.objects.levels == 0 {
            let layers = shown_layers(dispcnt);
            if let [Some(bg), None] = two(&layers)
                && !View::has_colors(dispcnt & 7)
            {
                return self.draw_alone(bg, dispcnt, y, x0, x1);
            }
        }
        let mut masks = [0x3F; WIDTH];
        // The layers the windows show all along the stretch, and whether effects apply there.
        let mut everywhere = 0x3F;
        if windows {
            let window = &self.scratch.objects.window[OBJECTS..];
            window_masks(&self.regs, window, dispcnt, y, x0, x1, &mut masks);
            everywhere = masks[x0..x1].iter().fold(0x3F, |all, mask| all & mask);
        }
        let shown = self.show_backgrounds(dispcnt, y, x0, x1, everywhere);
        match (shown.blends, everywhere != 0x3F) {
            (false, false) => self.compose::<false, false>(dispcnt, y, x0, x1, &shown, &masks),
            (false, true) => self.compose::<false, true>(dispcnt, y, x0, x1, &shown, &masks),
            (true, false) => self.compose::<true, false>(dispcnt, y, x0, x1, &shown, &masks),
            (true, true) => self.compose::<true, true>(dispcnt, y, x0, x1, &shown, &masks),
        }
    }

    /// Works out the `rows` of the backgrounds that show in `x0..x1`, where the windows let the
    /// layers of `everywhere` show at every pixel.
    fn show_backgrounds(
        &mut self,
        dispcnt: u16,
        y: usize,
        x0: usize,
        x1: usize,
        everywhere: u8,
    ) -> Shown {
        let bldcnt = self.reg(BLDCNT);
        // The first targets of a blend.
        let targets = if bldcnt >> 6 & 3 == 1 { bldcnt as u8 & 0x3F } else { 0 };
        let changes = self.last_changes(dispcnt);
        let view =
            View { regs: &self.regs, vram: &self.vram, affine: &self.affine, changes: &changes };
        let scratch = &mut *self.scratch;
        let objects = &scratch.objects;
        // The backdrop has only itself under it.
        let backdrop = targets >> BACKDROP != 0 && bldcnt >> (8 + BACKDROP) & 1 != 0;
        let mut shown = Shown {
            order: 0,
            last: 3,
            blends: objects.any_semi
                || backdrop
                || objects.levels != 0 && targets & 1 << OBJ != 0,
        };
        let mut left = 0u16;
        for (bg, on) in shown_layers(dispcnt).into_iter().enumerate() {
            left |= (on as u16) << bg << (view.reg(0x08 + bg * 2) & 3) * 4;
        }
        while left != 0 {
            let layer = left & left.wrapping_neg();
            left ^= layer;
            let at = layer.trailing_zeros() as usize;
            let (level, bg) = (at / 4, at % 4);
            let row = &mut scratch.rows[bg];
            view.draw(bg, dispcnt, y, (x0, x1), row, &mut scratch.colors, &mut scratch.kept);
            let row = &row[PAD + x0..PAD + x1];
            if targets & 1 << bg != 0 {
                // One that is clear leaves nothing to blend.
                if any_shows(row) {
                    shown.order |= layer;
                    shown.blends = true;
                }
                continue;
            }
            shown.order |= layer;
            // Looking takes time, too: only with more behind, and only at one that covered it all
            // when last looked at or, to find those that have come to, on every eighth line.
            let look = left != 0 && (scratch.full & 1 << bg != 0 || y % 8 == 0);
            if look && everywhere & 1 << bg != 0 {
                if all_shows(row) {
                    // Nothing behind it shows, nor blends with what does.
                    scratch.full |= 1 << bg;
                    shown.last = level;
                    return shown;
                }
                scratch.full &= !(1 << bg);
            }
        }
        shown
    }

    /// `draw` of background `bg` with nothing before it but the backdrop, whose colour is that of
    /// its clear pixels.
    fn draw_alone(&mut self, bg: usize, dispcnt: u16, y: usize, x0: usize, x1: usize) {
        let changes = self.last_changes(dispcnt);
        let palette_change = self.changes.last_to_palette();
        let view =
            View { regs: &self.regs, vram: &self.vram, affine: &self.affine, changes: &changes };
        let scratch = &mut *self.scratch;
        let palette: &[[u8; 4]; 256] = scratch.rgba.first_chunk().unwrap();
        let out = &mut self.frame[y * WIDTH * 4..][..WIDTH * 4];
        let out = &mut out.as_chunks_mut::<4>().0[x0..x1];
        let tiled = dispcnt & 7 == 0 || dispcnt & 7 == 1 && bg < 2;
        if tiled
            && let Ok(out) = <&mut [_; WIDTH]>::try_from(&mut *out)
            && view.draw_colored(bg, y, (palette, palette_change), out, &mut scratch.kept)
        {
            return;
        }
        let (row, colors) = (&mut scratch.rows[bg], &mut scratch.colors);
        view.draw(bg, dispcnt, y, (x0, x1), row, colors, &mut scratch.kept);
        let row = &scratch.rows[bg][PAD + x0..PAD + x1];
        // Eight at a time, from one word.
        let (rows, rest) = row.as_chunks::<8>();
        let (outs, out_rest) = out.as_chunks_mut::<8>();
        for (out, row) in outs.iter_mut().zip(rows) {
            let row = u64::from_le_bytes(*row);
            *out = std::array::from_fn(|i| palette[(row >> (i * 8)) as u8 as usize]);
        }
        for (out, index) in out_rest.iter_mut().zip(rest) {
            *out = palette[*index as usize];
        }
    }

    /// Lays the backgrounds of `shown`, worked out before, and the objects over one another and
    /// gives them their colours.
    fn compose<const BLEND: bool, const WINDOWS: bool>(
        &mut self,
        dispcnt: u16,
        y: usize,
        x0: usize,
        x1: usize,
        shown: &Shown,
        masks: &[u8; WIDTH],
    ) {
        let bldcnt = self.reg(BLDCNT);
        let effect = bldcnt >> 6 & 3;
        let evy = (self.reg(BLDY) & 31).min(16) as u32;
        let shades = effect >= 2;
        if shades {
            self.shade_palette(effect, evy);
        }
        // Whether a layer is a first target matters only where there is an effect to make.
        let tag = |layer: usize| {
            (if effect != 0 && bldcnt >> layer & 1 != 0 { FIRST } else { 0 })
                | if bldcnt >> (8 + layer) & 1 != 0 { SECOND } else { 0 }
        };
        let mut top = [tag(BACKDROP); WIDTH];
        let mut under = top;
        let mut laid = Laid { top: &mut top, under: &mut under, masks, x0, x1 };
        let alpha = self.reg(BLDALPHA);
        let scratch = &mut *self.scratch;
        let direct = View::has_colors(dispcnt & 7) && shown_layers(dispcnt)[2];
        // By priority, and within one, objects over backgrounds over higher-numbered ones.
        for level in (0..=shown.last).rev() {
            let mut left = shown.order >> level * 4 & 15;
            while left != 0 {
                let bg = left.ilog2() as usize;
                left &= !(1 << bg);
                let tag = tag(bg) | if direct { DIRECT } else { 0 };
                laid.background::<BLEND, WINDOWS>(bg, tag, &scratch.rows[bg]);
            }
            if scratch.objects.levels & 1 << level != 0 {
                laid.objects::<BLEND, WINDOWS>(level as u8, tag(OBJ), &scratch.objects);
            }
        }
        if WINDOWS && shades {
            // No effect where the windows allow none.
            for (top, mask) in top[x0..x1].iter_mut().zip(&masks[x0..x1]) {
                *top = if mask & 0x20 != 0 { *top } else { *top & !FIRST };
            }
        }
        let n = x1 - x0;
        let (top, under) = (&mut top[x0..][..n], &under[x0..][..n]);
        // Semi-transparent objects blend whatever the effect, and first targets with that one:
        // all ones where that happens.
        let mut blends = [0u32; WIDTH];
        let blends = &mut blends[..n];
        let mut any = 0;
        if BLEND {
            let blending = if effect == 1 { FIRST | SEMI } else { SEMI };
            let masks = &masks[x0..][..n];
            for i in 0..n {
                let blend = (top[i] & blending != 0)
                    & (under[i] & SECOND != 0)
                    & (!WINDOWS || masks[i] & 0x20 != 0);
                blends[i] = (blend as u32).wrapping_neg();
                any |= blends[i];
                // Then no other effect.
                top[i] &= !pick(blend, FIRST, 0);
            }
        }
        let row = y * WIDTH;
        let out = self.frame[(row + x0) * 4..].as_chunks_mut::<4>().0;
        let out = &mut out[..n];
        // Past the palette's own colours only for an effect that has others there.
        let entries = if shades { ENTRY | FIRST } else { ENTRY };
        scratch.look_up(out, top, entries);
        if direct {
            let shade = |color| if shades { shade(effect, color, evy) } else { color };
            for ((out, &top), &color) in out.iter_mut().zip(&*top).zip(&scratch.colors[x0..]) {
                if top & DIRECT != 0 {
                    let shaded = if top & FIRST != 0 { shade(color as u32) } else { color as u32 };
                    *out = rgba_word(shaded).to_le_bytes();
                }
            }
        }
        if any == 0 {
            return;
        }
        // From the first eight with one that blends to the last.
        let eights = blends.chunks(8).map(|eight| eight.iter().fold(0, |any, blend| any | blend));
        let blending = |any: u32| any != 0;
        let from = eights.clone().position(blending).unwrap_or(0) * 8;
        let to = (eights.clone().rposition(blending).unwrap_or(0) * 8 + 8).min(n);
        let (blends, under) = (&blends[from..to], &under[from..to]);
        let out = &mut out[from..to];
        let mut behind = [[0; 4]; WIDTH];
        let behind = &mut behind[..to - from];
        scratch.look_up(behind, under, ENTRY);
        if direct {
            for ((behind, under), &color) in
                behind.iter_mut().zip(under).zip(&scratch.colors[x0 + from..])
            {
                if under & DIRECT != 0 {
                    *behind = rgba(color);
                }
            }
        }
        let coefficients = [alpha, alpha >> 8].map(|e| (e & 31).min(16) as u32);
        for i in 0..to - from {
            let own = u32::from_le_bytes(out[i]);
            let blended = blend(own, u32::from_le_bytes(behind[i]), coefficients);
            out[i] = (blended & blends[i] | own & !blends[i]).to_le_bytes();
        }
    }

    /// Whether the palette is read for pixel `x`'s colour, and for that of what it blends with.
    pub(super) fn colours_read(&mut self, x: usize) -> [bool; 2] {
        let dispcnt = self.dispcnt();
        let bldcnt = self.reg(BLDCNT);
        let alpha = bldcnt >> 6 & 3 == 1;
        // A bitmap of colours has its own.
        let direct = View::has_colors(dispcnt & 7);
        // Also with the window alone on, for it to be cleared of the line before's.
        if dispcnt & 0x9000 != 0 {
            self.find_objects(dispcnt);
        }
        let semi = dispcnt & 0x1000 != 0 && self.scratch.objects.any_semi;
        if !alpha && !direct && !semi {
            return [true, false];
        }
        let y = self.vcount as usize;
        let mut masks = [0x3F; WIDTH];
        if dispcnt & 0xE000 != 0 {
            let window = &self.scratch.objects.window[OBJECTS..];
            window_masks(&self.regs, window, dispcnt, y, x, x + 1, &mut masks);
        }
        let mask = masks[x];
        let layers = shown_layers(dispcnt);
        let changes = self.last_changes(dispcnt);
        let view =
            View { regs: &self.regs, vram: &self.vram, affine: &self.affine, changes: &changes };
        // The front two, by priority, an object before the backgrounds of its own.
        let mut top = [(4, 0, BACKDROP); 2];
        let mut add = |layer: (u16, usize, usize)| {
            if layer < top[0] {
                top = [layer, top[0]];
            } else if layer < top[1] {
                top[1] = layer;
            }
        };
        let scratch = &mut *self.scratch;
        let objects = &scratch.objects;
        let at = OBJECTS + x;
        if dispcnt & 0x1000 != 0 && objects.index[at] != 0 && mask & 1 << OBJ != 0 {
            add((objects.priority[at] as u16, 0, OBJ));
        }
        for bg in (0..4).filter(|&bg| layers[bg] && mask & 1 << bg != 0) {
            view.draw(bg, dispcnt, y, (x, x + 1), &mut scratch.rows[bg], &mut scratch.colors, &mut scratch.kept);
            if scratch.rows[bg][PAD + x] != 0 {
                add((view.reg(0x08 + bg * 2) & 3, 1 + bg, bg));
            }
        }
        let [first, second] = top.map(|(_, _, layer)| layer);
        let blends = mask & 1 << 5 != 0
            && (first == OBJ && objects.semi[at] != 0 || alpha && bldcnt & 1 << first != 0)
            && first != second
            && bldcnt & 1 << (8 + second) != 0;
        let read = |layer: usize| !direct || layer != 2;
        [read(first), blends && read(second)]
    }
}

/// Which layers (by bit, as BLDCNT numbers them) show at each of `x0..x1`, and in bit 5
/// whether effects apply; `window` isn't 0 where the object window is.
fn window_masks(
    regs: &[u16; 0x2C],
    window: &[u8],
    dispcnt: u16,
    y: usize,
    x0: usize,
    x1: usize,
    masks: &mut [u8; WIDTH],
) {
    let reg = |offset: usize| regs[offset >> 1];
    let span = |on: bool, h: u16, v: u16| {
        let (y1, y2) = ((v >> 8) as usize, (v & 0xFF) as usize);
        let vertical = if y1 <= y2 {
            y >= y1 && y < y2
        } else {
            y >= y1 || y < y2
        };
        (on && vertical).then_some(((h >> 8) as usize, (h & 0xFF) as usize))
    };
    let win0 = span(dispcnt & 0x2000 != 0, reg(0x40), reg(0x44));
    let win1 = span(dispcnt & 0x4000 != 0, reg(0x42), reg(0x46));
    let obj_window = dispcnt & 0x8000 != 0;
    let winin = reg(0x48);
    let winout = reg(0x4A);
    // Painted from the lowest-ranked up: outside, the object window, window 1, window 0.
    let masks_here = &mut masks[x0..x1];
    masks_here.fill(winout as u8 & 0x3F);
    if obj_window {
        for (mask, &inside) in masks_here.iter_mut().zip(&window[x0..x1]) {
            if inside != 0 {
                *mask = (winout >> 8) as u8 & 0x3F;
            }
        }
    }
    let mut fill = |(left, right): (usize, usize), bits: u16| {
        let runs = if left <= right {
            [(left, right), (0, 0)]
        } else {
            [(left, WIDTH), (0, right)]
        };
        for (from, to) in runs {
            let (from, to) = (from.max(x0), to.min(x1));
            if from < to {
                masks[from..to].fill(bits as u8 & 0x3F);
            }
        }
    };
    if let Some(h) = win1 {
        fill(h, winin >> 8);
    }
    if let Some(h) = win0 {
        fill(h, winin);
    }
}

/// The first two of `layers` that are on.
fn two(layers: &[bool; 4]) -> [Option<usize>; 2] {
    let mut on = (0..4).filter(|&bg| layers[bg]);
    [on.next(), on.next()]
}

/// The backgrounds DISPCNT turns on, of those its mode has.
fn shown_layers(dispcnt: u16) -> [bool; 4] {
    std::array::from_fn(|bg| {
        let present = match dispcnt & 7 {
            0 => true,
            1 => bg < 3,
            2 => bg >= 2,
            3..=5 => bg == 2,
            _ => false,
        };
        present && dispcnt & 1 << (8 + bg) != 0
    })
}

/// BGR555 to RGBA as a little-endian word, each channel widened by repeating its top bits;
/// worked out, since a table of every colour does not stay in the cache.
#[inline(always)]
fn rgba_word(color: u32) -> u32 {
    let v = (color & 0x1F) | (color & 0x3E0) << 3 | (color & 0x7C00) << 6;
    v << 3 | (v >> 2 & 0x07_0707) | 0xFF00_0000
}

// Colour effects work on all three channels at once, each spread into its own 10 bits, which
// hold any channel times a coefficient up to 16, and two such products added.
const FIELDS: u32 = 1 | 1 << 10 | 1 << 20;

fn spread(color: u32) -> u32 {
    (color & 0x1F) | (color & 0x3E0) << 5 | (color & 0x7C00) << 10
}

fn pack(fields: u32) -> u32 {
    (fields & 0x1F) | (fields >> 5 & 0x3E0) | (fields >> 10 & 0x7C00)
}

/// Each channel times `coefficient` / 16, rounded down.
fn scale(fields: u32, coefficient: u32) -> u32 {
    ((fields * coefficient) >> 4) & (0x3F * FIELDS)
}

/// Two colours of `rgba_word`'s blended, each channel's top five bits going by the coefficients.
#[inline(always)]
fn blend(a: u32, b: u32, [eva, evb]: [u32; 2]) -> u32 {
    // Red and blue at once, and green (with what has no part in it).
    let half = |a: u32, b: u32| {
        let sum = (a >> 3 & 0x1F_001F) * eva + (b >> 3 & 0x1F_001F) * evb;
        let sum = sum >> 4 & 0x3F_003F;
        // At most 31.
        let over = sum >> 5 & 0x1_0001;
        let sum = (sum | (over << 5) - over) & 0x1F_001F;
        sum << 3 | sum >> 2 & 0x07_0007
    };
    half(a, b) | half(a >> 8, b >> 8) << 8 | 0xFF00_0000
}

/// `color` by the `effect` of brightening, 2, or darkening, 3.
fn shade(effect: u16, color: u32, evy: u32) -> u32 {
    if effect == 2 { brighten(color, evy) } else { darken(color, evy) }
}

fn brighten(color: u32, evy: u32) -> u32 {
    let c = spread(color);
    pack(c + scale(0x1F * FIELDS - c, evy))
}

fn darken(color: u32, evy: u32) -> u32 {
    let c = spread(color);
    pack(c - scale(c, evy))
}

/// Widens each 5-bit channel by repeating its top bits.
pub const fn rgba(color: u16) -> [u8; 4] {
    const fn channel(color: u16, shift: u16) -> u8 {
        let c = (color >> shift & 0x1F) as u8;
        c << 3 | c >> 2
    }
    [
        channel(color, 0),
        channel(color, 5),
        channel(color, 10),
        0xFF,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_word_matches_rgba() {
        for color in 0..0x8000u16 {
            assert_eq!(rgba_word(color as u32).to_le_bytes(), rgba(color));
        }
    }

    #[test]
    fn effects_match_channel_by_channel_arithmetic() {
        let channels = |c: u32| [c & 31, c >> 5 & 31, c >> 10 & 31];
        let pack3 = |[r, g, b]: [u32; 3]| r | g << 5 | b << 10;
        let mut seed = 1u32;
        for _ in 0..200_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (a, b) = (seed & 0x7FFF, seed >> 15 & 0x7FFF);
            let (e1, e2) = ((seed >> 7) % 17, (seed >> 12) % 17);
            let (ca, cb) = (channels(a), channels(b));
            let want = pack3(std::array::from_fn(|i| {
                ((ca[i] * e1 + cb[i] * e2) >> 4).min(31)
            }));
            assert_eq!(
                blend(rgba_word(a), rgba_word(b), [e1, e2]),
                rgba_word(want)
            );
            assert_eq!(
                brighten(a, e1),
                pack3(ca.map(|c| c + (((31 - c) * e1) >> 4)))
            );
            assert_eq!(darken(a, e1), pack3(ca.map(|c| c - ((c * e1) >> 4))));
        }
    }

    /// A clear pixel of an object gives the pixel behind it, another object's, its priority.
    #[test]
    fn a_clear_object_pixel_passes_its_priority_on() {
        const BACKGROUND: u16 = 0x001F;
        const OBJECT: u16 = 0x03E0;
        let shown = |clear_priority: u16| {
            let mut ppu = Ppu::new();
            ppu.vcount = 1;
            // Mode 3, its background at priority 1, and objects.
            ppu.write_reg(0x0C, 1, 0);
            ppu.write_reg(0x00, 0x1403, 0);
            ppu.enabled = [0x1403; 2];
            for pixel in ppu.vram[..0x14000].chunks_mut(2) {
                pixel.copy_from_slice(&BACKGROUND.to_le_bytes());
            }
            ppu.write_palette(0x202, OBJECT, 0);
            // Tile 512 is all of colour 1, tile 513 all clear.
            ppu.vram[0x14000..0x14020].fill(0x11);
            for object in ppu.oam.chunks_mut(8) {
                object[1] = 2; // hidden
            }
            for (index, attribute) in [(0, 512 | 2 << 10), (1, 513 | clear_priority << 10)] {
                ppu.oam[index * 8 + 1] = 0;
                ppu.oam[index * 8 + 4..][..2].copy_from_slice(&u16::to_le_bytes(attribute));
            }
            ppu.changes.oam();
            ppu.finish_line();
            <[u8; 4]>::try_from(&ppu.frame[WIDTH * 4..][..4]).unwrap()
        };
        assert_eq!(shown(2), rgba(BACKGROUND));
        assert_eq!(shown(0), rgba(OBJECT));
    }

    /// Tile numbers wrap, so an object that starts with a last tile shows the first ones as well,
    /// also in the modes where those are the backgrounds'.
    #[test]
    fn an_object_shows_changes_to_the_tiles_it_wraps_to() {
        const OBJECT: u16 = 0x03E0;
        for (mode, into_line, expected) in [(3, 0, 0), (6, 0, 0), (6, 600, OBJECT)] {
            let mut ppu = Ppu::new();
            ppu.write_reg(0x00, 0x1000 | mode, 0);
            ppu.enabled = [0x1000 | mode; 2];
            ppu.write_palette(0x202, OBJECT, 0);
            for object in ppu.oam.chunks_mut(8) {
                object[1] = 2; // hidden
            }
            // 16x8 pixels, of tiles 1023 and 0.
            ppu.oam[1] = 0x40;
            ppu.oam[4..6].copy_from_slice(&0x3FFu16.to_le_bytes());
            ppu.changes.oam();
            ppu.write_vram32(0x1_0000, 0x1111_1111, 0);
            let shown = |ppu: &Ppu| <[u8; 4]>::try_from(&ppu.frame[8 * 4..][..4]).unwrap();
            ppu.start_line(0, 0);
            ppu.finish_line();
            assert_eq!(shown(&ppu), rgba(OBJECT));
            ppu.start_line(0, 280_896);
            ppu.write_vram32(0x1_0000, 0, 280_896 + into_line);
            ppu.finish_line();
            assert_eq!(shown(&ppu), rgba(expected), "mode {mode}, {into_line}");
        }
    }

    /// The last tile of 256 colours, half of it past the end of VRAM, beside one under mosaic.
    #[test]
    fn an_object_past_the_end_of_vram_is_clear() {
        let mut ppu = Ppu::new();
        ppu.vcount = 5;
        ppu.write_reg(0x4C, 0x100, 0);
        ppu.write_reg(0x00, 0x1000, 0);
        ppu.enabled = [0x1000; 2];
        for object in ppu.oam.chunks_mut(8) {
            object[1] = 2; // hidden
        }
        ppu.oam[1] = 0x10; // mosaic
        ppu.oam[9] = 0x20; // 256 colours
        ppu.oam[12..14].copy_from_slice(&0x3FFu16.to_le_bytes());
        ppu.changes.oam();
        ppu.finish_line();
        assert_eq!(ppu.frame[5 * WIDTH * 4..][..4], rgba(0));
    }

    /// A layer shows once it has been on at two H-blanks running, so one turned off every other
    /// line never does; forced blank, the other way round, covers every line.
    #[test]
    fn a_layer_turned_on_waits_two_lines_each_time() {
        let shown = |values: [u16; 8]| {
            let mut ppu = Ppu::new();
            ppu.write_reg(0x00, 0x0100, 0);
            ppu.enabled = [0x0100; 2];
            values.map(|value| {
                ppu.write_reg(0x00, value, 0);
                let shown = ppu.dispcnt();
                ppu.finish_line();
                shown
            })
        };
        let (on, off, blank) = (0x0100, 0, 0x0180);
        assert_eq!(shown([off, on, on, on, on, on, on, on]), [off, off, off, on, on, on, on, on]);
        assert_eq!(shown([off, on, off, on, off, on, off, on]), [off; 8]);
        let blanked = shown([blank, on, blank, on, on, on, on, on]);
        assert_eq!(blanked.map(|value| value & BLANK), [128, 128, 128, 128, 128, 0, 0, 0]);
    }

    /// How much of each object there is time to read: one after another they take `width` cycles
    /// each, or 10 + 2 * `width` scaled, as GBATEK has it.
    #[test]
    fn objects_show_until_the_line_runs_out_of_time_for_them() {
        // `on` 64x64 objects on the line, with `flags`.
        let shown = |on: usize, flags: u8, free: u16| {
            let mut ppu = Ppu::new();
            ppu.vcount = 1;
            ppu.write_reg(0x00, 0x1040 | free, 0);
            ppu.enabled = [0x1040; 2];
            ppu.latch_objects_cut();
            for index in 0..128 {
                let object = &mut ppu.oam[index * 8..][..6];
                object[1] = if index < on { flags } else { 2 };
                object[3] = 0xC0; // 64x64
            }
            ppu.find_object_rows();
            ppu.object_pixels(1)
        };
        const FREE: u16 = 0x20;
        // 64 each, after four for the first one's attributes: 966 end 2 into the 16th, and 1232
        // 12 into the 20th.
        let pixels = shown(40, 0, FREE);
        assert_eq!(pixels[..15], [64; 15]);
        assert!(pixels[15] > 0 && pixels[15] < 8, "{}", pixels[15]);
        assert_eq!(pixels[16..], [0; 112]);
        let pixels = shown(40, 0, 0);
        assert_eq!(pixels[..19], [64; 19]);
        assert!(pixels[19] > 0 && pixels[19] < 16, "{}", pixels[19]);
        assert_eq!(pixels[20..], [0; 108]);
        // Twice the size and scaled, 266: 3 and part of a 4th, 4 and part of a 5th.
        let pixels = shown(40, 3, FREE);
        assert_eq!(pixels[..3], [128; 3]);
        assert!(pixels[3] > 70 && pixels[3] < 90, "{}", pixels[3]);
        assert_eq!(pixels[4..], [0; 124]);
        let pixels = shown(40, 3, 0);
        assert_eq!((pixels[3], pixels[5]), (128, 0));
        assert!(pixels[4] > 70 && pixels[4] < 90, "{}", pixels[4]);
    }

    /// The same on the screen, with the quick estimate in between: the last object of a line full
    /// of them goes when H-blank is kept free.
    #[test]
    fn an_object_too_many_is_not_drawn() {
        const OBJECT: u16 = 0x03E0;
        let mut ppu = Ppu::new();
        ppu.vcount = 1;
        ppu.write_reg(0x00, 0x1040, 0);
        ppu.enabled = [0x1040; 2];
        ppu.write_palette(0x202, OBJECT, 0);
        ppu.vram[0x10000..0x10800].fill(0x11);
        for (index, object) in ppu.oam.chunks_mut(8).enumerate() {
            object[1] = if index < 17 { 0 } else { 2 };
            object[3] = 0xC0; // 64x64
            object[2] = if index < 16 { 100 } else { 0 };
        }
        ppu.changes.oam();
        // The same line each time, all else as it was.
        let mut shown = |cut: bool| {
            ppu.start_line(1, 0);
            ppu.objects_cut = cut;
            ppu.finish_line();
            <[u8; 4]>::try_from(&ppu.frame[WIDTH * 4..][..4]).unwrap()
        };
        assert_eq!(shown(false), rgba(OBJECT));
        assert_eq!(shown(true), rgba(0));
        assert_eq!(shown(false), rgba(OBJECT));
    }
}
