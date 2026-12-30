//! The picture drawn again with several dots for each of the console's along both axes, for hosts
//! with screens to show it on. What gains from that are the affine backgrounds and objects: they
//! are looked up in between the places the console does, while all else is only enlarged.
//!
//! The console's own picture goes on as ever, and what each of its lines was drawn from is kept.
//! The finer one is made of that and of VRAM once the frame is over: here, or by the host's GPU
//! from a [`FineScene`]. First each line is drawn anew as the console does. Where that isn't what
//! it drew, as VRAM changed in the middle of the frame or the hardware did something not followed
//! here, the finer picture takes the console's dot. That doesn't find a change that shows only in
//! the dots in between: those are then of VRAM as it was left.

use super::super::{BLANK, HEIGHT, Ppu, WIDTH};
use super::lines::{Kept, PAD, Row, View};
use super::objects::{NONE, SIZES, Tiles};
use super::{
    BACKDROP, BLDALPHA, BLDCNT, BLDY, DIRECT, ENTRY, FIRST, MOSAIC, OBJ, SECOND, SEMI, blend, pick,
    rgba, rgba_word, shade, shown_layers, window_masks,
};

/// The most dots for each of the console's along an axis.
pub const MOST_FINE: usize = 8;

/// What a line was drawn from, but for VRAM.
#[derive(Clone, Copy)]
struct Line {
    /// With DISPCNT as the picture went by it.
    regs: [u16; 0x2C],
    affine: [[i32; 2]; 2],
    /// Which of the kept palettes and OAMs it had.
    palette: usize,
    oam: usize,
}

/// A memory as it was at one time or more in the frame, each with the change that made it so.
type Snapshots = Vec<(u64, [u8; 0x400])>;

/// What a frame's lines so far were drawn from.
#[derive(Clone, Default)]
struct Source {
    lines: Vec<Line>,
    palettes: Snapshots,
    oams: Snapshots,
}

impl Source {
    fn clear(&mut self) {
        self.lines.clear();
        self.palettes.clear();
        self.oams.clear();
    }
}

#[derive(Clone, Default)]
pub(crate) struct Fine {
    /// The last whole frame, or nothing, and the one under way: a long transfer can take the
    /// console into the next before the host gets to see the last.
    whole: Source,
    coming: Source,
    /// How many dots of the last picture were left as the console's for not being those.
    #[cfg(test)]
    settled: usize,
}

impl Fine {
    /// Forgets the lines kept, for a picture that goes on from elsewhere.
    pub(crate) fn forget(&mut self) {
        self.whole.clear();
        self.coming.clear();
    }
}

/// The index of `memory` among `snapshots`, last changed at `change`.
fn snapshot(snapshots: &mut Snapshots, change: u64, memory: &[u8; 0x400]) -> usize {
    if snapshots.last().is_none_or(|(of, _)| *of != change) {
        snapshots.push((change, *memory));
    }
    snapshots.len() - 1
}

impl Line {
    fn reg(&self, offset: usize) -> u16 {
        self.regs[offset >> 1]
    }

    /// Whether the line shows `bg` as an affine background without mosaic.
    fn affine(&self, bg: usize) -> bool {
        let dispcnt = self.regs[0];
        let affine = matches!((dispcnt & 7, bg), (1, 2) | (2, 2 | 3));
        let mosaic = self.reg(0x08 + bg * 2) & 0x40 != 0 && self.reg(MOSAIC) & 0xFF != 0;
        affine && dispcnt & (0x100 << bg) != 0 && dispcnt & BLANK == 0 && !mosaic
    }

    /// Where `bg` is looked up, as the console does.
    fn place(&self, bg: usize) -> Place {
        let wide = |pair: [i32; 2]| pair.map(|p| (p as i64) << 8);
        Place { from: wide(self.affine[bg - 2]), step: wide(self.pair(bg, 0)) }
    }

    /// PA and PC of `bg`, or from the register after them PB and PD.
    fn pair(&self, bg: usize, after: usize) -> [i32; 2] {
        let base = 0x20 + (bg - 2) * 0x10 + after * 2;
        [self.reg(base), self.reg(base + 4)].map(|p| p as i16 as i32)
    }
}

/// Where an affine background is looked up along a line: at its first dot, and what that moves by
/// from dot to dot, in 65536ths of a pixel. The registers have 256ths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    from: [i64; 2],
    step: [i64; 2],
}

impl Place {
    fn map(self, other: Self, by: impl Fn(i64, i64) -> i64) -> Self {
        let pair = |a: [i64; 2], b: [i64; 2]| [by(a[0], b[0]), by(a[1], b[1])];
        Self { from: pair(self.from, other.from), step: pair(self.step, other.step) }
    }

    /// The finer line `sub` of the `scale` there are to a line that moves on by `moves`, dot by
    /// finer dot. Rounded up, so that a place that is a whole pixel's edge stays past it.
    fn finer(self, moves: Self, sub: usize, scale: usize) -> Self {
        let (sub, scale) = (sub as i64, scale as i64);
        let part = |a: i64, b: i64| -(-a).div_euclid(b);
        let Self { from, step } = self.map(moves, |own, moves| own + part(moves * sub, scale));
        Self { from, step: step.map(|step| part(step, scale)) }
    }
}

#[derive(Clone, Copy)]
struct Moves {
    from: [i32; 2],
    step: [i32; 2],
}

/// What `bg` moves by from line `y` to the next, if both show it as the same affine background.
fn moves(lines: &[Line], y: usize, bg: usize) -> Option<Moves> {
    let (line, next) = (lines.get(y)?, lines.get(y + 1)?);
    let control = 0x08 + bg * 2;
    if !line.affine(bg) || !next.affine(bg) || line.reg(control) != next.reg(control) {
        return None;
    }
    let less = |a: [i32; 2], b: [i32; 2]| [a[0].wrapping_sub(b[0]), a[1].wrapping_sub(b[1])];
    Some(Moves {
        from: less(next.affine[bg - 2], line.affine[bg - 2]),
        step: less(next.pair(bg, 0), line.pair(bg, 0)),
    })
}

/// How the line's two ends move.
fn ends(moves: Moves) -> [i64; 4] {
    let [x, y] = moves.from.map(i64::from);
    let [dx, dy] = moves.step.map(|step| step as i64 * WIDTH as i64);
    [x, y, x + dx, y + dy]
}

/// How far that is where it is most.
fn reach(moves: Moves) -> i64 {
    ends(moves).into_iter().map(i64::abs).max().unwrap_or(0)
}

/// Whether two moves go the same way, by and large.
fn alike(a: Moves, b: Moves) -> bool {
    ends(a).iter().zip(ends(b)).map(|(a, b)| *a as i128 * b as i128).sum::<i128>() > 0
}

/// What `bg` moves by from line `y` to the next where the picture goes on. A game that draws a
/// plane in perspective gives each line its own place and scale, which go on smoothly from line to
/// line. Where one part of the picture ends and another starts they jump.
fn goes_on(lines: &[Line], y: usize, bg: usize) -> Option<Moves> {
    let own = moves(lines, y, bg)?;
    // Left to the hardware's own steps.
    let stepped = [y, y + 1].iter().any(|y| own.from == lines[*y].pair(bg, 1));
    if stepped && own.step == [0, 0] {
        return Some(own);
    }
    let before = y.checked_sub(1).and_then(|y| moves(lines, y, bg));
    let around = [before, moves(lines, y + 1, bg)];
    // Next to the horizon a line may go several times as far as the one after it, but the same
    // way. Two pixels are too few to be a jump that shows.
    let smooth = |own: Moves, around: [Option<Moves>; 2]| {
        let most = around.into_iter().flatten().filter(|other| alike(own, *other)).map(reach).max();
        reach(own) <= most.unwrap_or(0) * 8 + 0x200
    };
    if smooth(own, around) {
        return Some(own);
    }
    // A background that wraps can be the same place a whole size on.
    let control = lines[y].reg(0x08 + bg * 2);
    let size = 0x8000 << (control >> 14);
    let nearest = |moves: Moves| Moves {
        from: moves.from.map(|by| by.wrapping_add(size / 2).rem_euclid(size) - size / 2),
        ..moves
    };
    let wraps = control & 0x2000 != 0;
    (wraps && smooth(nearest(own), around.map(|m| m.map(nearest)))).then_some(nearest(own))
}

/// The most lines that `eased` looks at.
const EASED: usize = 17;

/// Where `bg` is looked up for finer dots at each of the lines, and what that moves by to the next:
/// none where it isn't an affine background.
///
/// The registers' 256ths are coarse for a scale: rounded one way in one line and the other way in
/// the next, they set the far end of a plane's line half a pixel off and back. In between the
/// console's lines that shows as teeth along what should be straight. So a line's place is that of
/// a parabola through the ones around it, as far as that is within what rounding explains.
fn places(lines: &[Line], bg: usize) -> Vec<Option<(Place, Place)>> {
    let joins: Vec<_> = (0..lines.len()).map(|y| goes_on(lines, y, bg)).collect();
    // How many lines on either side each goes on to and from.
    let mut before = vec![0; lines.len()];
    let mut after = vec![0; lines.len()];
    for y in 1..lines.len() {
        before[y] = if joins[y - 1].is_some() { before[y - 1] + 1 } else { 0 };
    }
    for y in (0..lines.len().saturating_sub(1)).rev() {
        after[y] = if joins[y].is_some() { after[y + 1] + 1 } else { 0 };
    }
    // Each line's place as it goes on from the ones before, without wrapping around.
    let mut on: Vec<Place> = lines.iter().map(|line| line.place(bg)).collect();
    for y in 1..lines.len() {
        if let Some(moves) = joins[y - 1] {
            let last = on[y - 1].from;
            on[y].from = [0, 1].map(|i| last[i] + ((moves.from[i] as i64) << 8));
        }
    }
    let eased: Vec<Place> = (0..lines.len())
        .map(|y| {
            let (first, last) = (y - before[y], y + after[y]);
            // As many on both sides, but where the plane ends.
            let around = |lines: usize| {
                let from = y.saturating_sub(lines / 2).clamp(first, last + 1 - lines);
                eased(&on[from..from + lines], y - from)
            };
            let most = (last + 1 - first).min(EASED);
            (4..=most).rev().find_map(around).unwrap_or(on[y])
        })
        .collect();
    let moves = |y: usize| {
        joins[y]?;
        Some(eased[y + 1].map(eased[y], |next, own| next - own))
    };
    (0..lines.len())
        .map(|y| {
            // A line that doesn't go on goes as the one before it did.
            let moves = moves(y).or_else(|| moves(y.checked_sub(1)?)).unwrap_or_default();
            lines[y].affine(bg).then_some((eased[y], moves))
        })
        .collect()
}

/// How much each of a run of lines counts towards line `at` of the parabola nearest to all of them:
/// by how long the run is, and by `at`.
static WEIGHTS: [[[f64; EASED]; EASED]; EASED + 1] = {
    let mut table = [[[0.0; EASED]; EASED]; EASED + 1];
    let mut len = 4;
    while len <= EASED {
        // By polynomials that have nothing to do with each other over these lines: 1, the way from
        // the middle, and the square of that less its mean.
        let count = len as f64;
        let middle = (count - 1.0) / 2.0;
        let mean = (count * count - 1.0) / 12.0;
        let bends = count * mean * (count * count - 4.0) / 15.0;
        let mut at = 0;
        while at < len {
            let own = at as f64 - middle;
            let mut n = 0;
            while n < len {
                let way = n as f64 - middle;
                let bent = (own * own - mean) * (way * way - mean);
                table[len][at][n] = 1.0 / count + own * way / (count * mean) + bent / bends;
                n += 1;
            }
            at += 1;
        }
        len += 1;
    }
    table
};

/// Place `at` of `lines` as the parabola nearest to all of them has it, if the console's rounding
/// can have made it what it is.
fn eased(lines: &[Place], at: usize) -> Option<Place> {
    let own = lines[at];
    let mut sum = [0.0; 4];
    for (line, weight) in lines.iter().zip(&WEIGHTS[lines.len()][at]) {
        // Told from its own, which keeps the numbers small.
        let off = line.map(own, |line, own| line - own);
        for (sum, off) in sum.iter_mut().zip([off.from, off.step].as_flattened()) {
            *sum += *off as f64 * weight;
        }
    }
    let [x, y, dx, dy] = sum.map(|sum| sum.round() as i64);
    // A step is rounded by one of its 256ths at the most. The place has the rounding of a step from
    // the middle of the screen, or wherever the game counts from.
    let within = dx.abs().max(dy.abs()) <= 0x100 && x.abs().max(y.abs()) <= 0x8000;
    within.then(|| own.map(Place { from: [x, y], step: [dx, dy] }, |own, off| own + off))
}

/// An object on the line.
#[derive(Clone, Copy)]
struct Object {
    left: i32,
    /// The line's place in its box.
    line: i32,
    size: (i32, i32),
    boxed: (i32, i32),
    /// PA to PD, for one that is scaled or rotated.
    affine: Option<[i32; 4]>,
    flips: (bool, bool),
    tiles: Tiles,
    priority: u8,
    semi: bool,
    window: bool,
}

/// A line with something on it to draw finer.
struct Drawn {
    layers: [bool; 4],
    /// Which of them are affine backgrounds, and where BG2 and BG3 then are.
    affine: [bool; 4],
    places: [Option<(Place, Place)>; 2],
    /// The others, entries of the palette for each of the console's dots, 0 where clear.
    plain: [[u8; WIDTH]; 4],
    /// The colours of the one that is of colours, if `direct`.
    colors: [u16; WIDTH],
    direct: bool,
    /// Which layers show outside the object window and inside, as `window_masks` has it.
    masks: [[u8; WIDTH]; 2],
    objects: Vec<Object>,
}

impl Drawn {
    /// Line `y`, with `places` those of BG2 and BG3, and whether any object in `oam` is `turned`;
    /// none if there is nothing to draw finer.
    fn new(
        line: &Line,
        y: usize,
        places: [Option<(Place, Place)>; 2],
        (oam, turned): (&[u8; 0x400], &Turned),
        vram: &[u8; 0x1_8000],
        kept: &mut Kept,
    ) -> Option<Self> {
        let dispcnt = line.regs[0];
        if dispcnt & BLANK != 0 {
            return None;
        }
        let layers = shown_layers(dispcnt);
        let places = [0, 1].map(|n| {
            // Not where every finer dot shows the pixel the console's does.
            let plain = |(_, moves): &(Place, Place)| {
                let own = line.place(n + 2);
                own.from.iter().all(|from| from & 0xFFFF == 0)
                    && own.step == [0x1_0000, 0]
                    && matches!(moves.from, [0, 0 | 0x1_0000])
                    && moves.step == [0, 0]
            };
            places[n].filter(|place| !plain(place))
        });
        let affine = [false, false, places[0].is_some(), places[1].is_some()];
        if affine == [false; 4] && !turned.any {
            return None;
        }
        let mut objects = Vec::new();
        if dispcnt & 0x1000 != 0 {
            for (object, mosaic) in Object::on_line(line, oam, turned, y) {
                // Held over from dot to dot across objects, mosaic is left as the console has it.
                if mosaic && line.reg(MOSAIC) >> 8 != 0 {
                    return None;
                }
                objects.push(object);
            }
        }
        if affine == [false; 4] && objects.iter().all(|object| object.affine.is_none()) {
            return None;
        }
        let mut drawn = Self {
            layers,
            affine,
            places,
            plain: [[0; WIDTH]; 4],
            colors: [0; WIDTH],
            direct: View::has_colors(dispcnt & 7),
            masks: [[0x3F; WIDTH]; 2],
            objects,
        };
        let view = View { regs: &line.regs, vram, affine: &line.affine, changes: &[0; 4] };
        for bg in (0..4).filter(|&bg| layers[bg] && !affine[bg]) {
            let mut row: Row = [0; _];
            view.draw(bg, dispcnt, y, (0, WIDTH), &mut row, &mut drawn.colors, kept);
            drawn.plain[bg].copy_from_slice(&row[PAD..][..WIDTH]);
        }
        if dispcnt & 0xE000 != 0 {
            for (inside, masks) in (0..).zip(&mut drawn.masks) {
                window_masks(&line.regs, &[inside; WIDTH], dispcnt, y, 0, WIDTH, masks);
            }
        }
        Some(drawn)
    }

    /// The line's words for `FineScene::dots`.
    fn dots(&self) -> [[u32; 2]; WIDTH] {
        // Simple loops, one after the other, each of which the compiler makes go many dots at once.
        let (mut pixels, mut others) = ([0; WIDTH], [0; WIDTH]);
        for (bg, row) in self.plain.iter().enumerate() {
            if self.layers[bg] && !self.affine[bg] {
                for (pixels, pixel) in pixels.iter_mut().zip(row) {
                    *pixels |= (*pixel as u32) << (bg * 8);
                }
            }
        }
        for x in 0..WIDTH {
            let [outside, inside] = [0, 1].map(|n| self.masks[n][x] as u32);
            others[x] = self.colors[x] as u32 | outside << 16 | inside << 24;
        }
        let mut dots = [[0; 2]; WIDTH];
        for x in 0..WIDTH {
            dots[x] = [pixels[x], others[x]];
        }
        dots
    }

    /// Where BG2 or BG3 is looked up for the finer line `sub` of `scale`; for one of 1, as the
    /// console does.
    fn place(&self, line: &Line, bg: usize, sub: usize, scale: usize) -> Option<Place> {
        let (place, moves) = self.places[bg - 2]?;
        Some(if scale == 1 { line.place(bg) } else { place.finer(moves, sub, scale) })
    }
}

/// Looks an affine background up in `vram`, as `View::draw_affine` does.
fn look_up(place: Place, control: u16, vram: &[u8; 0x1_8000], out: &mut [u8]) {
    let control = control as usize;
    let shift = 7 + (control >> 14) as u32;
    let size = 1u32 << shift;
    let wraps = control & 0x2000 != 0;
    let chars = (control >> 2 & 3) * 0x4000;
    let screen = (control >> 8 & 31) * 0x800;
    let tiles: &[u8; 0x1_0000] = vram.first_chunk().unwrap();
    for (x, out) in out.iter_mut().enumerate() {
        let px = (place.from[0] + place.step[0] * x as i64 >> 16) as u32;
        let py = (place.from[1] + place.step[1] * x as i64 >> 16) as u32;
        if !wraps && (px | py) >= size {
            *out = 0;
            continue;
        }
        let (px, py) = ((px & (size - 1)) as usize, (py & (size - 1)) as usize);
        let map = screen + (py >> 3 << (shift - 3)) + (px >> 3);
        let tile = tiles[map & 0xFFFF] as usize;
        *out = tiles[chars + tile * 64 + py % 8 * 8 + px % 8 & 0xFFFF];
    }
}

/// Room for a finer line being drawn, an entry for each of its dots.
struct Work {
    affine: Vec<u8>,
    objects: Objects,
    masks: Vec<u8>,
    top: Vec<u16>,
    under: Vec<u16>,
}

/// As `super::Objects` has them.
struct Objects {
    index: Vec<u8>,
    priority: Vec<u8>,
    semi: Vec<u8>,
    window: Vec<u8>,
}

impl Work {
    fn new(scale: usize) -> Self {
        let wide = WIDTH * scale;
        Self {
            affine: vec![0; wide],
            objects: Objects {
                index: vec![0; wide],
                priority: vec![NONE; wide],
                semi: vec![0; wide],
                window: vec![0; wide],
            },
            masks: vec![0; wide],
            top: vec![0; wide],
            under: vec![0; wide],
        }
    }

    /// Draws the finer line `sub` of the `scale` there are to `line`, which is `drawn`.
    fn draw(
        &mut self,
        (line, drawn): (&Line, &Drawn),
        (sub, scale): (usize, usize),
        vram: &[u8; 0x1_8000],
        colours: &Colours,
        out: &mut [[u8; 4]],
    ) {
        let bldcnt = line.reg(BLDCNT);
        let effect = bldcnt >> 6 & 3;
        let tag = |layer: usize| {
            (if effect != 0 && bldcnt >> layer & 1 != 0 { FIRST } else { 0 })
                | if bldcnt >> (8 + layer) & 1 != 0 { SECOND } else { 0 }
        };
        let objects = &mut self.objects;
        objects.index.fill(0);
        objects.priority.fill(NONE);
        objects.semi.fill(0);
        objects.window.fill(0);
        for object in &drawn.objects {
            object.lay(vram, sub, scale, objects);
        }
        let windows = objects.window.chunks_exact(scale);
        for (x, (masks, windows)) in self.masks.chunks_exact_mut(scale).zip(windows).enumerate() {
            for (mask, inside) in masks.iter_mut().zip(windows) {
                *mask = drawn.masks[*inside as usize][x];
            }
        }
        self.top.fill(tag(BACKDROP));
        self.under.fill(tag(BACKDROP));
        let direct = if drawn.direct { DIRECT } else { 0 };
        for level in (0..4u8).rev() {
            for bg in (0..4).rev() {
                let control = line.reg(0x08 + bg * 2);
                if !drawn.layers[bg] || control & 3 != level as u16 {
                    continue;
                }
                if drawn.affine[bg] && let Some(place) = drawn.place(line, bg, sub, scale) {
                    look_up(place, control, vram, &mut self.affine);
                } else {
                    let dots = self.affine.chunks_exact_mut(scale);
                    dots.zip(&drawn.plain[bg]).for_each(|(dots, index)| dots.fill(*index));
                }
                let (row, tag) = (&self.affine[..], tag(bg) | direct);
                let laid = (&mut self.top[..], &mut self.under[..], &self.masks[..]);
                over(laid, bg, |i| (row[i] != 0, row[i] as u16 | tag));
            }
            if !drawn.objects.is_empty() {
                let Objects { index, priority, semi, .. } = &self.objects;
                let laid = (&mut self.top[..], &mut self.under[..], &self.masks[..]);
                let tag = tag(OBJ) | 0x100;
                over(laid, OBJ, |i| {
                    let semi = (semi[i] as u16) << SEMI.trailing_zeros();
                    ((index[i] != 0) & (priority[i] == level), index[i] as u16 | tag | semi)
                });
            }
        }
        let alpha = line.reg(BLDALPHA);
        let coefficients = [alpha, alpha >> 8].map(|e| (e & 31).min(16) as u32);
        let blending = if effect == 1 { FIRST | SEMI } else { SEMI };
        for (x, dots) in out.chunks_exact_mut(scale).enumerate() {
            let color = |pixel: u16, first: u16| {
                if pixel & DIRECT == 0 {
                    return colours.words[(pixel & (ENTRY | first)) as usize];
                }
                let color = drawn.colors[x];
                if pixel & first != 0 && effect >= 2 {
                    rgba_word(shade(effect, color as u32, evy(line)))
                } else {
                    u32::from_le_bytes(rgba(color))
                }
            };
            for (i, out) in (x * scale..).zip(dots) {
                let (top, under) = (self.top[i], self.under[i]);
                let effects = self.masks[i] & 0x20 != 0;
                let word = if effects && top & blending != 0 && under & SECOND != 0 {
                    blend(color(top, 0), color(under, 0), coefficients)
                } else {
                    color(top, if effects { FIRST } else { 0 })
                };
                *out = word.to_le_bytes();
            }
        }
    }
}

fn evy(line: &Line) -> u32 {
    (line.reg(BLDY) & 31).min(16) as u32
}

/// What is known of an OAM before any line.
struct Turned {
    /// Whether any object is scaled or rotated. Most games never have one, and then there is nothing
    /// to do for a line.
    any: bool,
    /// The objects that may be on each line, a bit each by number.
    on_lines: [Numbers; HEIGHT],
}

#[derive(Clone, Copy)]
struct Numbers(u128);

impl Numbers {
    fn numbers(self) -> impl Iterator<Item = usize> {
        let mut left = self.0;
        std::iter::from_fn(move || {
            let next = (left != 0).then_some(left.trailing_zeros() as usize);
            left &= left.wrapping_sub(1);
            next
        })
    }
}

impl Turned {
    fn new(oam: &[u8; 0x400]) -> Self {
        let any = oam.chunks_exact(8).any(|object| object[1] & 1 != 0);
        let mut on_lines = [Numbers(0); HEIGHT];
        for (number, object) in oam.as_chunks::<8>().0.iter().enumerate() {
            let [a0, a1] = [object[1], object[3]].map(usize::from);
            // Hidden, or of no shape there is.
            if a0 & 3 == 2 || a0 >> 6 == 3 {
                continue;
            }
            let height = (SIZES[a0 >> 6][a1 >> 6].1 as usize) << (a0 & 3 == 3) as u32;
            for line in 0..height {
                if let Some(on_line) = on_lines.get_mut((object[0] as usize + line) & 0xFF) {
                    on_line.0 |= 1 << number;
                }
            }
        }
        Self { any, on_lines }
    }
}

impl Object {
    /// The objects of `oam` whose boxes reach line `y`, by number.
    fn on_line(
        line: &Line,
        oam: &[u8; 0x400],
        shown: &Turned,
        y: usize,
    ) -> impl Iterator<Item = (Self, bool)> {
        let dispcnt = line.regs[0];
        let attribute = |at: usize| u16::from_le_bytes([oam[at], oam[at + 1]]) as usize;
        shown.on_lines[y].numbers().filter_map(move |number| {
            let [a0, a1, a2] = [0, 2, 4].map(|at| attribute(number * 8 + at));
            let (affine, double) = (a0 & 0x100 != 0, a0 & 0x200 != 0);
            let mode = a0 >> 10 & 3;
            if a0 >> 14 == 3 || mode == 3 || double && !affine {
                return None;
            }
            let size = SIZES[a0 >> 14][a1 >> 14];
            let boxed = (size.0 << (affine && double) as u32, size.1 << (affine && double) as u32);
            let left = ((a1 & 0x1FF) as i32) << 23 >> 23;
            let line = (y as i32 - (a0 & 0xFF) as i32).rem_euclid(256);
            let tile = a2 & 0x3FF;
            if line >= boxed.1
                || left >= WIDTH as i32
                || left + boxed.0 <= 0
                || dispcnt & 7 >= 3 && tile < 512
            {
                return None;
            }
            let colors256 = a0 & 0x2000 != 0;
            let object = Self {
                left,
                line,
                size,
                boxed,
                affine: affine.then(|| {
                    let group = (a1 >> 9 & 31) * 32;
                    std::array::from_fn(|i| attribute(group + 6 + i * 8) as i16 as i32)
                }),
                flips: (a1 & 0x1000 != 0, a1 & 0x2000 != 0),
                tiles: Tiles {
                    first: tile,
                    row: if dispcnt & 0x40 == 0 { 32 } else { size.0 as usize / 8 << colors256 as u32 },
                    colors256,
                    bank: (a2 >> 12) * 16,
                },
                priority: (a2 >> 10 & 3) as u8,
                semi: mode == 1,
                window: mode == 2,
            };
            Some((object, a0 & 0x1000 != 0))
        })
    }

    /// Lays it over those before it, for the finer line `sub`, as `super::Objects::lay` does.
    fn lay(&self, vram: &[u8; 0x1_8000], sub: usize, scale: usize, objects: &mut Objects) {
        let (width, height) = self.size;
        let (sub, scale) = (sub as i32, scale as i32);
        let left = self.left * scale;
        let shown = (-left).max(0)..(self.boxed.0 * scale).min(WIDTH as i32 * scale - left);
        if let Some([pa, pb, pc, pd]) = self.affine {
            let whole = 0x100 * scale;
            // From the middle of the box, in finer dots.
            let (cx, cy) = (-self.boxed.0 / 2 * scale, (self.line - self.boxed.1 / 2) * scale + sub);
            let u = pa * cx + pb * cy + width / 2 * whole;
            let v = pc * cx + pd * cy + height / 2 * whole;
            for x in shown {
                let (tx, ty) = ((u + pa * x).div_euclid(whole), (v + pc * x).div_euclid(whole));
                if (0..width).contains(&tx) && (0..height).contains(&ty) {
                    let pixel = self.tiles.pixel(vram, tx as usize, ty as usize);
                    self.lay_pixel((left + x) as usize, pixel, objects);
                }
            }
        } else {
            let ty = if self.flips.1 { height - 1 - self.line } else { self.line } as usize;
            for x in shown {
                let tx = x / scale;
                let tx = if self.flips.0 { width - 1 - tx } else { tx } as usize;
                let pixel = self.tiles.pixel(vram, tx, ty);
                self.lay_pixel((left + x) as usize, pixel, objects);
            }
        }
    }

    #[inline(always)]
    fn lay_pixel(&self, at: usize, pixel: u8, objects: &mut Objects) {
        if self.window {
            objects.window[at] |= (pixel != 0) as u8;
        } else if self.priority < objects.priority[at] && (pixel | objects.index[at]) != 0 {
            if pixel != 0 {
                objects.index[at] = pixel;
            }
            objects.priority[at] = self.priority;
            objects.semi[at] = self.semi as u8;
        }
    }
}

/// A palette as RGBA words, and after it the same brightened or darkened.
struct Colours {
    words: [u32; 1024],
    /// The source and palette, effect and coefficient they are of.
    of: Option<((usize, usize), u16, u32)>,
}

impl Colours {
    fn new() -> Self {
        Self { words: [0; 1024], of: None }
    }

    /// Readies them for the snapshot `palette`, which is `bytes`.
    fn ready(&mut self, palette: (usize, usize), bytes: &[u8; 0x400], effect: u16, evy: u32) {
        // Without either effect the second half isn't looked at.
        let of = Some((palette, effect, evy));
        if self.of == of {
            return;
        }
        self.of = of;
        for (i, color) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let color = (u16::from_le_bytes(*color) & 0x7FFF) as u32;
            self.words[i] = rgba_word(color);
            self.words[512 + i] = rgba_word(if effect >= 2 { shade(effect, color, evy) } else { color });
        }
    }
}

/// Lays a layer over the line: of the `pixels`, those that show and where the windows show it.
#[inline(always)]
fn over(
    work: (&mut [u16], &mut [u16], &[u8]),
    layer: usize,
    pixel: impl Fn(usize) -> (bool, u16),
) {
    let (top, under, masks) = work;
    let n = top.len();
    let (under, masks) = (&mut under[..n], &masks[..n]);
    for i in 0..n {
        let (shows, pixel) = pixel(i);
        let shows = shows & (masks[i] & 1 << layer != 0);
        under[i] = pick(shows, top[i], under[i]);
        top[i] = pick(shows, pixel, top[i]);
    }
}

/// What a host's GPU draws the finer picture from: words, as [`scene`](crate::gpu::scene) tells.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FineScene {
    /// Dots for each of the console's along both axes.
    pub scale: usize,
    /// [`FineScene::LINE`] for each of the console's lines. 0: none if the console's own dots
    /// are all there is to it, or else one more than which of `dots`' and `places`' lines it is.
    /// 1: its first object, and from bit 16 how many it has. 2: BLDCNT, and from bit 16 BLDALPHA.
    /// 3: BLDY's coefficient; from bit 5 which palette; from bit 16, a bit each, the backgrounds
    /// that show; from bit 20 those of them that are affine, to be looked up; and in bit 24 whether
    /// the others are of colours. 4 and 5: BG0CNT to BG3CNT.
    pub lines: Vec<u32>,
    /// For each line drawn finer two for each of the console's dots. 0: a byte for each background
    /// that isn't affine, its entry of the palette, 0 where clear. 1: the colour of the one that is
    /// of colours; from bit 16 the layers that show outside the object window, as WINOUT has them;
    /// and from bit 24 those inside.
    pub dots: Vec<u32>,
    /// For each such line, first as the console has it and then for each of its finer lines, for
    /// BG2 and BG3: where its first dot is and what that moves by from one to the next, x and y
    /// each. Each is two words, whole pixels and 65536ths.
    pub places: Vec<u32>,
    /// [`FineScene::OBJECT`] for each object of each line, in OAM's order. 0: its left. 1: the
    /// line's place in its box; from bit 8 its width and from bit 16 its height; from bit 24
    /// whether it is affine, of twice the size, flipped across and down, of 256 colours,
    /// semi-transparent, and of the window. 2: its first tile; from bit 10 how many from one row of
    /// tiles to the next; from bit 16 its palette's bank and from bit 20 its priority. 3 and 4: PA
    /// to PD.
    pub objects: Vec<u32>,
    /// 1 KiB for each.
    pub palettes: Vec<u8>,
}

impl FineScene {
    /// Words of `lines` for one.
    pub const LINE: usize = 6;
    /// Words of `objects` for one.
    pub const OBJECT: usize = 5;
}

fn halves(low: impl Into<u32>, high: impl Into<u32>) -> u32 {
    low.into() & 0xFFFF | high.into() << 16
}

impl Object {
    fn words(&self) -> [u32; FineScene::OBJECT] {
        let flags = [
            self.affine.is_some(),
            self.boxed != self.size,
            self.flips.0,
            self.flips.1,
            self.tiles.colors256,
            self.semi,
            self.window,
        ];
        let flags = flags.iter().rev().fold(0, |flags, on| flags << 1 | *on as u32);
        let [pa, pb, pc, pd] = self.affine.unwrap_or_default().map(|p| p as u32);
        [
            self.left as u32,
            self.line as u32 | (self.size.0 as u32) << 8 | (self.size.1 as u32) << 16 | flags << 24,
            self.tiles.first as u32
                | (self.tiles.row as u32) << 10
                | (self.tiles.bank as u32 / 16) << 16
                | (self.priority as u32) << 20,
            halves(pa, pb),
            halves(pc, pd),
        ]
    }
}

impl Place {
    fn words(self) -> [u32; 8] {
        let mut words = [0; 8];
        let values = [self.from, self.step];
        for (words, value) in words.as_chunks_mut().0.iter_mut().zip(values.as_flattened()) {
            *words = [(value >> 16) as u32, *value as u32 & 0xFFFF];
        }
        words
    }
}

impl Ppu {
    /// Has what frames are drawn from kept from the next on, or no longer.
    pub(crate) fn set_fine(&mut self, on: bool) {
        if self.fine.is_some() != on {
            self.fine = on.then(Box::default);
        }
    }

    /// Keeps what the line just finished was drawn from.
    pub(in super::super) fn keep_line(&mut self) {
        let y = self.vcount as usize;
        let dispcnt = self.dispcnt();
        let Some(fine) = &mut self.fine else { return };
        if y >= HEIGHT {
            return;
        }
        let coming = &mut fine.coming;
        if y == 0 {
            coming.clear();
        }
        // A frame that isn't kept from its start isn't at all.
        if coming.lines.len() != y {
            return;
        }
        let mut regs = self.regs;
        regs[0] = dispcnt;
        coming.lines.push(Line {
            regs,
            affine: self.affine,
            palette: snapshot(&mut coming.palettes, self.changes.last_to_palette(), &self.palette),
            oam: snapshot(&mut coming.oams, self.changes.last_to_oam(), &self.oam),
        });
        if coming.lines.len() == HEIGHT {
            std::mem::swap(&mut fine.whole, &mut fine.coming);
            fine.coming.clear();
        }
    }

    /// Calls `each` with every line of the frame there is, which of `sources` it is from, and what
    /// is on it to draw finer; false without a whole frame.
    fn each_line(&self, mut each: impl FnMut(usize, usize, &Line, Option<Drawn>)) -> bool {
        let Some(fine) = self.fine.as_ref().filter(|fine| !fine.whole.lines.is_empty()) else {
            return false;
        };
        let mut kept = Kept::new();
        for (n, source) in fine.sources().into_iter().enumerate() {
            // A frame seen late has lines of the next in it already.
            let ys = if n == 0 { fine.coming.lines.len()..HEIGHT } else { 0..fine.coming.lines.len() };
            if ys.is_empty() {
                continue;
            }
            let any = |bg: usize| source.lines[ys.clone()].iter().any(|line| line.affine(bg));
            let places = [2, 3].map(|bg| if any(bg) { places(&source.lines, bg) } else { Vec::new() });
            let turned: Vec<_> = source.oams.iter().map(|(_, oam)| Turned::new(oam)).collect();
            for y in ys {
                let line = &source.lines[y];
                let places = [0, 1].map(|n| places[n].get(y).copied().flatten());
                let oam = (&source.oams[line.oam].1, &turned[line.oam]);
                each(y, n, line, Drawn::new(line, y, places, oam, &self.vram, &mut kept));
            }
        }
        true
    }

    /// Draws the last whole frame with `scale` dots for each of the console's into `out`, RGBA8;
    /// false, and `out` as it was, without one.
    pub(crate) fn fine_frame(&mut self, scale: usize, out: &mut Vec<u8>) -> bool {
        assert!((1..=MOST_FINE).contains(&scale), "{scale} dots for each");
        let Some(fine) = self.fine.as_ref().filter(|fine| !fine.whole.lines.is_empty()) else {
            return false;
        };
        let wide = WIDTH * scale;
        out.resize(wide * HEIGHT * scale * 4, 0);
        let sources = fine.sources();
        let (mut one, mut work) = (Work::new(1), Work::new(scale));
        let mut colours = Colours::new();
        let mut _settled = 0;
        self.each_line(|y, n, line, drawn| {
            let own = self.frame[y * WIDTH * 4..][..WIDTH * 4].as_chunks::<4>().0;
            let rows = out[y * scale * wide * 4..][..scale * wide * 4].as_chunks_mut::<4>().0;
            // As the console draws it, to tell where that isn't what it drew.
            let mut same = [[0; 4]; WIDTH];
            if let Some(drawn) = &drawn {
                let palette = &sources[n].palettes[line.palette].1;
                colours.ready((n, line.palette), palette, line.reg(BLDCNT) >> 6 & 3, evy(line));
                one.draw((line, drawn), (0, 1), &self.vram, &colours, &mut same);
                for (sub, row) in rows.chunks_exact_mut(wide).enumerate() {
                    work.draw((line, drawn), (sub, scale), &self.vram, &colours, row);
                }
            }
            for (x, own) in own.iter().enumerate() {
                if drawn.is_none() || same[x] != *own {
                    _settled += drawn.is_some() as usize;
                    for row in rows.chunks_exact_mut(wide) {
                        row[x * scale..][..scale].fill(*own);
                    }
                }
            }
        });
        #[cfg(test)]
        (self.fine.as_mut().unwrap().settled = _settled);
        true
    }

    /// What the same is drawn from; none if there is no such frame or nothing to draw finer.
    pub(crate) fn fine_scene(&self, scale: usize) -> Option<FineScene> {
        assert!((1..=MOST_FINE).contains(&scale), "{scale} dots for each");
        let sources = self.fine.as_ref()?.sources();
        // With room for every line, so that none is moved to a larger one on the way.
        let mut scene = FineScene {
            scale,
            lines: vec![0; HEIGHT * FineScene::LINE],
            dots: Vec::with_capacity(HEIGHT * WIDTH * 2),
            places: Vec::with_capacity(HEIGHT * (scale + 1) * 16),
            ..Default::default()
        };
        let mut drawn_lines = 0;
        self.each_line(|y, n, line, drawn| {
            let Some(drawn) = drawn else { return };
            drawn_lines += 1;
            let bits = |on: [bool; 4]| (0..4).fold(0, |bits, bg| bits | (on[bg] as u32) << bg);
            let first = scene.objects.len() / FineScene::OBJECT;
            let palette = line.palette + if n == 0 { 0 } else { sources[0].palettes.len() };
            let words: [u32; FineScene::LINE] = [
                drawn_lines,
                first as u32 | (drawn.objects.len() as u32) << 16,
                halves(line.reg(BLDCNT), line.reg(BLDALPHA)),
                evy(line)
                    | (palette as u32) << 5
                    | bits(drawn.layers) << 16
                    | bits(drawn.affine) << 20
                    | (drawn.direct as u32) << 24,
                halves(line.reg(0x08), line.reg(0x0A)),
                halves(line.reg(0x0C), line.reg(0x0E)),
            ];
            scene.lines[y * FineScene::LINE..][..FineScene::LINE].copy_from_slice(&words);
            scene.dots.extend_from_slice(drawn.dots().as_flattened());
            for (sub, scale) in [(0, 1)].into_iter().chain((0..scale).map(|sub| (sub, scale))) {
                for bg in [2, 3] {
                    let place = drawn.place(line, bg, sub, scale).unwrap_or_default();
                    scene.places.extend(place.words());
                }
            }
            scene.objects.extend(drawn.objects.iter().flat_map(Object::words));
        });
        for (_, palette) in sources.iter().flat_map(|source| &source.palettes) {
            scene.palettes.extend(palette);
        }
        (drawn_lines != 0).then_some(scene)
    }
}

impl Fine {
    fn sources(&self) -> [&Source; 2] {
        [&self.whole, &self.coming]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Random(u32);

    impl Random {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }

        fn below(&mut self, end: u32) -> u32 {
            (self.next() >> 4) % end
        }
    }

    #[test]
    fn no_object_on_a_line_is_left_out() {
        let mut random = Random(0x1234_5678);
        for mode in [0, 3] {
            let mut ppu = Ppu::new();
            ppu.write_reg(0x00, 0x1000 | mode, 0);
            for _ in 0..50 {
                let oam: [u8; 0x400] = std::array::from_fn(|_| random.below(256) as u8);
                let line = Line { regs: ppu.regs, affine: ppu.affine, palette: 0, oam: 0 };
                let turned = Turned::new(&oam);
                let all = Turned { any: true, on_lines: [Numbers(!0); HEIGHT] };
                for y in 0..HEIGHT {
                    let on = |shown| -> Vec<_> {
                        let objects = Object::on_line(&line, &oam, shown, y);
                        objects.map(|(object, mosaic)| (object.words(), mosaic)).collect()
                    };
                    assert_eq!(on(&turned), on(&all), "line {y}");
                }
            }
        }
    }

    const FRAME: u64 = 280_896;

    /// Draws a frame, `line` giving each its registers before it starts.
    fn frame(ppu: &mut Ppu, number: u64, mut line: impl FnMut(&mut Ppu, u16, u64)) {
        // From V-blank, which takes the reference points.
        ppu.start_line(HEIGHT as u16, number * FRAME);
        for y in 0..HEIGHT as u16 {
            let at = number * FRAME + (y as u64 + 1) * 1232;
            line(ppu, y, at - 200);
            ppu.start_line(y, at);
            ppu.finish_line();
        }
    }

    /// A console whose VRAM's first 16 KiB are tiles of one colour each, by their
    /// number, and whose map at 0x8000, of 16x16 tiles, is `map`.
    fn plane(map: impl Fn(usize, usize) -> u8) -> Ppu {
        let mut ppu = Ppu::new();
        ppu.set_fine(true);
        for entry in 0..256 {
            ppu.write_palette(entry * 2, entry as u16, 0);
        }
        for (at, pixel) in ppu.vram[..0x4000].iter_mut().enumerate() {
            *pixel = (at / 64) as u8;
        }
        for at in 0..256 {
            ppu.vram[0x8000 + at] = map(at % 16, at / 16);
        }
        ppu.write_reg(0x00, 0x0402, 0);
        ppu.enabled = [0x0402; 2];
        ppu.write_reg(0x0C, 0x2000 | 16 << 8, 0);
        ppu
    }

    fn finer(ppu: &mut Ppu, scale: usize) -> Vec<u8> {
        let mut out = Vec::new();
        assert!(ppu.fine_frame(scale, &mut out));
        out
    }

    fn entry(frame: &[u8], scale: usize, x: usize, y: usize) -> u16 {
        let at = (y * WIDTH * scale + x) * 4;
        (frame[at] >> 3) as u16 | ((frame[at + 1] >> 3) as u16) << 5
    }

    /// The finer picture has the console's own dot first in each, whatever is on: layers, objects,
    /// windows and effects, with the affine registers changed from line to line.
    #[test]
    fn the_consoles_dots_are_among_the_finer_ones() {
        let mut random = Random(0x1234_5678);
        let (mut turned, mut plain) = (0, 0);
        for round in 0..60 {
            let scale = 2 + round % 7;
            let mut ppu = Ppu::new();
            ppu.set_fine(true);
            for byte in ppu.vram.iter_mut() {
                // Half of it clear.
                let value = random.next();
                *byte = if value & 0x100 != 0 { (value >> 16) as u8 } else { 0 };
            }
            for entry in 0..512 {
                ppu.write_palette(entry * 2, random.next() as u16 & 0x7FFF, 0);
            }
            for object in ppu.oam.chunks_mut(8) {
                object.iter_mut().for_each(|byte| *byte = random.next() as u8);
                // No mosaic, and few enough that there is time for all of them.
                object[1] &= !0x10;
                if random.below(6) != 0 {
                    object[1] = object[1] & !1 | 2;
                }
                // The parameters small.
                object[7] = (random.below(5) as i8 - 2) as u8;
            }
            ppu.changes.oam();
            let mode = [1, 1, 2, 2, 0, 3, 4, 5][random.below(8) as usize];
            let dispcnt = random.next() as u16 & 0xFF58 | 0x1000 | mode;
            ppu.write_reg(0x00, dispcnt, 0);
            ppu.enabled = [dispcnt; 2];
            for offset in (0x08..0x58).step_by(2) {
                let value = random.next() as u16;
                ppu.write_reg(offset, value, 0);
            }
            for bg in 0..4 {
                let control = random.next() as u16;
                // Mosaic once in a while.
                let control = if random.below(4) == 0 { control } else { control & !0x40 };
                ppu.write_reg(0x08 + bg * 2, control, 0);
            }
            let by_line = random.below(2) == 0;
            frame(&mut ppu, 1, |ppu, _, now| {
                for affine in [0x20, 0x30] {
                    for i in 0..4 {
                        let value = random.below(0x600) as i32 - 0x300;
                        if by_line {
                            ppu.write_reg(affine + i * 2, value as u16, now);
                        }
                    }
                    if by_line {
                        ppu.write_reg(affine + 8, random.next() as u16, now);
                        ppu.write_reg(affine + 10, random.below(4) as u16, now);
                    }
                }
            });
            let fine = finer(&mut ppu, scale);
            assert_eq!(ppu.fine.as_ref().unwrap().settled, 0, "round {round}, mode {mode}");
            for y in 0..HEIGHT {
                let rows = &fine[y * scale * scale * WIDTH * 4..][..scale * scale * WIDTH * 4];
                let rows = rows.as_chunks::<4>().0;
                let own = ppu.frame[y * WIDTH * 4..][..WIDTH * 4].as_chunks::<4>().0;
                let same = rows.iter().enumerate().all(|(i, dot)| {
                    *dot == own[i % (WIDTH * scale) / scale]
                });
                *(if same { &mut plain } else { &mut turned }) += 1;
            }
        }
        assert!(turned > 2000 && plain > 500, "{turned} lines finer, {plain} only enlarged");
    }

    /// A background shrunk to a quarter shows all its pixels at four times the dots.
    #[test]
    fn a_shrunk_background_shows_what_lies_in_between() {
        let mut ppu = plane(|x, y| (x + y * 16) as u8);
        frame(&mut ppu, 1, |ppu, _, now| {
            ppu.write_reg(0x20, 0x400, now);
            ppu.write_reg(0x26, 0x400, now);
        });
        let fine = finer(&mut ppu, 4);
        for y in 0..HEIGHT * 4 {
            for x in 0..WIDTH * 4 {
                let tile = x / 8 % 16 + y / 8 % 16 * 16;
                assert_eq!(entry(&fine, 4, x, y), tile as u16, "{x}, {y}");
            }
        }
    }

    /// A plane whose lines the game places itself goes on evenly between them, and where it jumps
    /// to another place it does so at once.
    #[test]
    fn lines_placed_by_the_game_are_joined_but_not_over_a_jump() {
        let mut ppu = plane(|_, y| y as u8 + 1);
        // Two pixels further down each line, and at line 80 64 more.
        let place = |y: i32| y * 2 + if y >= 80 { 64 } else { 0 };
        frame(&mut ppu, 1, |ppu, y, now| {
            ppu.write_reg(0x22, 0, now);
            ppu.write_reg(0x26, 0, now);
            ppu.write_reg(0x2C, (place(y as i32) << 8) as u16, now);
            ppu.write_reg(0x2E, (place(y as i32) >> 8) as u16, now);
        });
        let fine = finer(&mut ppu, 4);
        for y in 0..HEIGHT * 4 {
            let at = place(y as i32 / 4) + y as i32 % 4 / 2;
            assert_eq!(entry(&fine, 4, 5, y), (at / 8 % 16 + 1) as u16, "{y}");
        }
    }

    /// What the finer picture can't know of, here a tile changed once its line was out, leaves
    /// the console's own dots.
    #[test]
    fn dots_of_memory_changed_since_are_the_consoles() {
        let mut ppu = plane(|x, _| x as u8 + 1);
        ppu.write_reg(0x20, 0x180, 0);
        frame(&mut ppu, 1, |ppu, y, now| {
            if y == 100 {
                ppu.write_vram16(0x8000, 0x3F3F, now);
            }
        });
        let own = ppu.frame.clone();
        let fine = finer(&mut ppu, 2);
        assert!(ppu.fine.as_ref().unwrap().settled > 0);
        for (y, x) in (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (y, x))) {
            assert_eq!(entry(&fine, 2, x * 2, y * 2), entry(&own, 1, x, y), "{x}, {y}");
        }
        assert_eq!(entry(&fine, 2, 3, 1), 1);
    }

    /// Writes BG2's reference point.
    fn point(ppu: &mut Ppu, [x, y]: [i32; 2], now: u64) {
        for (at, value) in [(0x28, x), (0x2A, x >> 16), (0x2C, y), (0x2E, y >> 16)] {
            ppu.write_reg(at, value as u16, now);
        }
    }

    /// A change of scale alone is a jump as well, with the hardware stepping from line to line.
    #[test]
    fn another_scale_from_a_line_on_starts_there() {
        let mut ppu = plane(|x, _| x as u8 + 1);
        frame(&mut ppu, 1, |ppu, y, now| {
            ppu.write_reg(0x20, if y < 80 { 0x100 } else { 0x400 }, now);
        });
        let fine = finer(&mut ppu, 4);
        for y in 0..HEIGHT * 4 {
            for x in 0..WIDTH * 4 {
                let at = if y < 320 { x / 4 } else { x };
                assert_eq!(entry(&fine, 4, x, y), (at / 8 % 16 + 1) as u16, "{x}, {y}");
            }
        }
    }

    /// Two jumps running, there and back, don't pass for a smooth move.
    #[test]
    fn a_line_elsewhere_stands_alone() {
        let mut ppu = plane(|_, y| y as u8 + 1);
        frame(&mut ppu, 1, |ppu, y, now| {
            point(ppu, [0, if y == 1 { 100 << 8 } else { 0 }], now);
        });
        let fine = finer(&mut ppu, 4);
        let lines: Vec<u16> = (0..12).map(|y| entry(&fine, 4, 0, y)).collect();
        assert_eq!(lines, [1, 1, 1, 1, 13, 13, 13, 13, 1, 1, 1, 1]);
    }

    /// A game that keeps its place within a background that wraps goes on over the edge.
    #[test]
    fn a_place_wrapped_around_goes_on() {
        let mut ppu = plane(|_, y| y as u8 + 1);
        frame(&mut ppu, 1, |ppu, y, now| {
            point(ppu, [0, (y as i32 * 4 + 50) % 128 << 8], now);
        });
        let fine = finer(&mut ppu, 4);
        for y in 0..HEIGHT * 4 {
            assert_eq!(entry(&fine, 4, 0, y), ((y + 50) / 8 % 16 + 1) as u16, "{y}");
        }
    }

    /// A shrunk object shows the pixels between the console's, in their order both ways.
    #[test]
    fn a_shrunk_object_shows_what_lies_in_between() {
        let mut ppu = plane(|_, _| 0);
        ppu.write_reg(0x00, 0x1042, 0);
        ppu.enabled = [0x1042; 2];
        for object in ppu.oam.chunks_mut(8) {
            object[1] = 2; // hidden
        }
        // 64x64 of 256 colours at the top left, to a quarter around its middle.
        ppu.oam[..6].copy_from_slice(&[0, 0x21, 0, 0xC0, 0, 0]);
        for (at, value) in [(6, 0x400u16), (14, 0), (22, 0), (30, 0x400)] {
            ppu.oam[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        ppu.changes.oam();
        for at in 0..0x1000 {
            let (x, y) = (at / 64 % 8 * 8 + at % 8, at / 512 * 8 + at / 8 % 8);
            ppu.vram[0x1_0000 + at] = (x + y * 3) as u8 | 1;
        }
        for entry in 0..256 {
            ppu.write_palette(0x200 + entry * 2, entry as u16, 0);
        }
        frame(&mut ppu, 1, |_, _, _| {});
        let fine = finer(&mut ppu, 4);
        for (x, y) in (0..64).flat_map(|y| (0..64).map(move |x| (x, y))) {
            let shown = entry(&fine, 4, 96 + x, 96 + y);
            assert_eq!(shown, (x + y * 3) as u16 & 0xFF | 1, "{x}, {y}");
        }
    }

    /// A frame's end can come to the host once the next has started.
    #[test]
    fn a_frame_seen_late_is_still_whole() {
        let mut ppu = plane(|x, _| x as u8);
        frame(&mut ppu, 1, |_, _, _| {});
        for y in 0..3 {
            ppu.start_line(y, 2 * FRAME + y as u64 * 1232);
            ppu.finish_line();
        }
        assert!(ppu.fine_frame(2, &mut Vec::new()));
    }

    /// Then the lines of the next frame there are drawn as that one's.
    #[test]
    fn a_frame_seen_late_has_each_line_of_its_own_frame() {
        // Two frames, the second scrolled on and in other colours.
        let set = |ppu: &mut Ppu, number: u64, now: u64| {
            ppu.write_reg(0x20, 0x180, now);
            ppu.write_reg(0x26, 0x180, now);
            ppu.write_reg(0x28, 20 * number as u16 * 0x100, now);
            for entry in 0..4 {
                ppu.write_palette(entry * 2, entry as u16 + number as u16 * 4, now);
            }
        };
        let start = || plane(|x, y| ((x + y) % 3) as u8 + 1);
        let run = |ppu: &mut Ppu, number: u64, lines: u16| {
            set(ppu, number, number * FRAME - 300);
            ppu.start_line(HEIGHT as u16, number * FRAME);
            for y in 0..lines {
                ppu.start_line(y, number * FRAME + (y as u64 + 1) * 1232);
                ppu.finish_line();
            }
        };
        let mut ppu = start();
        run(&mut ppu, 1, 160);
        let first = finer(&mut ppu, 4);
        run(&mut ppu, 2, 100);
        let late = finer(&mut ppu, 4);
        // A GPU is told of each line's own palette too.
        let scene = ppu.fine_scene(4).unwrap();
        for (y, line) in scene.lines.chunks_exact(FineScene::LINE).enumerate() {
            let palette = &scene.palettes[(line[3] >> 5 & 0x7FF) as usize * 0x400..][..8];
            let first = if y < 100 { 8 } else { 4 };
            assert_eq!(palette, [first, 0, first + 1, 0, first + 2, 0, first + 3, 0], "{y}");
        }
        let mut ppu = start();
        run(&mut ppu, 2, 160);
        let second = finer(&mut ppu, 4);
        // But for the last line, whose next isn't known yet.
        let row = WIDTH * 4 * 4 * 4;
        assert!(late[..99 * row] == second[..99 * row]);
        assert!(late[100 * row..] == first[100 * row..]);
    }

    /// A row of the background widened around the screen's middle, which stays where it is.
    #[test]
    fn a_line_widened_around_its_middle_goes_on() {
        let mut ppu = plane(|x, _| x as u8 + 1);
        frame(&mut ppu, 1, |ppu, y, now| {
            let scale = 0x100 + 16 * y as i32;
            ppu.write_reg(0x20, scale as u16, now);
            point(ppu, [0x4000 - 120 * scale, 0], now);
        });
        let fine = finer(&mut ppu, 4);
        for y in 0..HEIGHT * 4 - 4 {
            for x in 0..WIDTH * 4 {
                let scale = 0x100 + 4 * y as i32;
                let at = 0x4000 * 4 + (x as i32 - 480) * scale >> 10;
                assert_eq!(entry(&fine, 4, x, y), (at >> 3 & 15) as u16 + 1, "{x}, {y}");
            }
        }
    }

    /// A plane whose scale is rounded to the registers' 256ths, as games have it: its straight
    /// edges stay nearly so at the far end of the lines.
    #[test]
    fn a_plane_in_perspective_has_no_teeth() {
        let mut ppu = plane(|x, _| (x % 2) as u8 + 1);
        let scale = |y: f64| 30_000.0 / (y + 20.0);
        frame(&mut ppu, 1, |ppu, y, now| {
            let step = scale(y as f64).floor() as i32;
            ppu.write_reg(0x20, step as u16, now);
            point(ppu, [0x4000 - 10 * step, y as i32 * 0x100], now);
        });
        let fine = finer(&mut ppu, 4);
        // Where the edge of a tile is, far from where the lines are placed from, against where a
        // scale that isn't rounded has it (the rounding is down, half of a 256th on average).
        let mut worst = 0.0f64;
        for y in 320..HEIGHT * 4 {
            let step = scale(y as f64 / 4.0) - 0.5;
            let edge = |x: usize| ((0x4000 as f64 + (x as f64 / 4.0 - 10.0) * step) / 2048.0).floor();
            let color = |x: usize| entry(&fine, 4, x, y);
            for x in 700..950 {
                if color(x) != color(x + 1) {
                    let near = (0..12).find(|by| {
                        let (a, b) = (edge(x - by), edge(x + 1 + by));
                        a != b
                    });
                    worst = worst.max(near.unwrap_or(12) as f64);
                }
            }
        }
        assert!(worst <= 1.0, "{worst} finer dots off");
    }

    /// What `fine_scene` packs, against what it is packed from.
    #[test]
    fn a_scene_has_the_lines_there_is_something_finer_on() {
        let mut ppu = plane(|x, _| x as u8 + 1);
        frame(&mut ppu, 1, |ppu, y, now| {
            ppu.write_reg(0x20, if (40..50).contains(&y) { 0x80 } else { 0x100 }, now);
        });
        let scene = ppu.fine_scene(3).unwrap();
        let drawn: Vec<usize> = (0..HEIGHT).filter(|y| scene.lines[y * FineScene::LINE] != 0).collect();
        assert_eq!(drawn, (40..50).collect::<Vec<_>>());
        assert_eq!((scene.dots.len(), scene.places.len()), (10 * WIDTH * 2, 10 * 4 * 2 * 8));
        // The console's step, and then a third of it, rounded up, for BG2 alone.
        assert_eq!(scene.places[4..8], [0, 0x8000, 0, 0]);
        assert_eq!(scene.places[16 + 4..16 + 8], [0, 0x2AAB, 0, 0]);
        assert_eq!(scene.places[8..16], [0; 8]);
        frame(&mut ppu, 2, |ppu, _, now| ppu.write_reg(0x20, 0x100, now));
        assert!(ppu.fine_scene(3).is_none());
        assert!(ppu.fine_frame(3, &mut Vec::new()));
    }

    #[test]
    fn a_state_starts_over_and_a_fresh_console_keeps_it_on() {
        // A branch to itself.
        let mut gba = crate::Gba::new(0xEAFF_FFFEu32.to_le_bytes().repeat(64), None, 48_000);
        gba.set_fine(true);
        for _ in 0..2 {
            gba.run_frame();
        }
        assert!(gba.fine_frame(2, &mut Vec::new()));
        let mut state = Vec::new();
        gba.save_state(&mut state);
        gba.load_state(&state).unwrap();
        assert!(!gba.fine_frame(2, &mut Vec::new()));
        for _ in 0..2 {
            gba.run_frame();
        }
        assert!(gba.fine_frame(2, &mut Vec::new()));
        let mut fresh = gba.fresh();
        assert!(!fresh.fine_frame(2, &mut Vec::new()));
        for _ in 0..2 {
            fresh.run_frame();
        }
        assert!(fresh.fine_frame(2, &mut Vec::new()));
    }

    #[test]
    fn a_finer_frame_takes_a_whole_one() {
        let mut ppu = plane(|x, _| x as u8);
        assert!(!ppu.fine_frame(2, &mut Vec::new()));
        frame(&mut ppu, 1, |_, _, _| {});
        assert!(ppu.fine_frame(2, &mut Vec::new()));
        ppu.fine.as_mut().unwrap().forget();
        ppu.start_line(50, 0);
        ppu.finish_line();
        assert!(!ppu.fine_frame(2, &mut Vec::new()));
        frame(&mut ppu, 2, |_, _, _| {});
        assert!(ppu.fine_frame(2, &mut Vec::new()));
        ppu.set_fine(false);
        assert!(!ppu.fine_frame(2, &mut Vec::new()));
    }
}
