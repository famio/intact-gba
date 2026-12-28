//! The dotcodes on the edges of Card e-Reader cards, from the files they are kept in to the dots
//! printed (GBATEK, "GBA Cart e-Reader Dotcode Format", "Data Format", "Error Correction" and
//! "File Formats").

use std::sync::Arc;

/// Dots from one block's sync mark to the next's.
const PITCH: usize = 35;
/// A strip's height in dots.
pub const HEIGHT: usize = 40;
/// Bytes a block carries, the first two of them the block header's.
const BLOCK: usize = 104;
/// Data bytes in a fragment, and the error correction's after them.
const DATA: usize = 48;
const ECC: usize = 16;
/// The rows of a block that run between the address columns, rather than between sync marks.
const LONG_ROWS: std::ops::Range<usize> = 7..33;
/// Every row with data on it.
const ROWS: std::ops::Range<usize> = 4..36;

/// The five dots each half of a byte is printed as.
const DOTS: [u8; 16] = [
    0x00, 0x01, 0x02, 0x12, 0x04, 0x05, 0x06, 0x16, 0x08, 0x09, 0x0A, 0x14, 0x0C, 0x0D, 0x11, 0x10,
];

/// Why a file gives no strips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CardError {
    /// None of the kinds of file cards are kept in.
    NotACard,
    /// A picture whose dots don't read as a card's.
    Unreadable,
}

impl std::fmt::Display for CardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotACard => "not a card's file",
            Self::Unreadable => "a picture whose dots don't read as a card's",
        })
    }
}

impl std::error::Error for CardError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Size {
    Short,
    Long,
}

impl Size {
    const BOTH: [Size; 2] = [Size::Short, Size::Long];

    fn blocks(self) -> usize {
        match self {
            Size::Short => 18,
            Size::Long => 28,
        }
    }

    /// Fragments a strip is split into, which its bytes take turns between.
    fn fragments(self) -> usize {
        match self {
            Size::Short => 0x1C,
            Size::Long => 0x2C,
        }
    }

    fn first_address(self) -> usize {
        match self {
            Size::Short => 1,
            Size::Long => 25,
        }
    }

    /// The type byte in the block header, which also leads a strip sent in parts.
    fn code(self) -> u8 {
        match self {
            Size::Short => 2,
            Size::Long => 3,
        }
    }

    fn of_code(code: u8) -> Option<Self> {
        Self::BOTH.into_iter().find(|size| size.code() == code)
    }

    fn raw_len(self) -> usize {
        self.blocks() * BLOCK
    }

    fn data_len(self) -> usize {
        self.fragments() * DATA
    }

    /// Dots from the first sync mark's left to the last's right.
    fn width(self) -> usize {
        self.blocks() * PITCH + 5
    }
}

/// One printed strip: what a card is pulled through the reader for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
    size: Size,
    /// The bytes its blocks carry in turn, as a .raw file holds them.
    raw: Arc<[u8]>,
}

impl Strip {
    /// The strips in a card's file: .raw, .bin (with the full header or the older 12-byte one),
    /// or a .bmp with a pixel for each dot.
    pub fn read(file: &[u8]) -> Result<Vec<Strip>, CardError> {
        if file.starts_with(b"BM") {
            return Self::read_picture(file).map(|strip| vec![strip]);
        }
        // No whole number of the other kinds' strips is as long.
        if let Some(strip) = Self::old_bin(file) {
            return Ok(vec![strip]);
        }
        let mut strips = Vec::new();
        let mut rest = file;
        while !rest.is_empty() {
            let (strip, len) = Self::take(rest).ok_or(CardError::NotACard)?;
            strips.push(strip);
            rest = &rest[len..];
        }
        if strips.is_empty() {
            return Err(CardError::NotACard);
        }
        Ok(strips)
    }

    /// The strip `file` starts with, and the bytes it takes there.
    fn take(file: &[u8]) -> Option<(Self, usize)> {
        if file.starts_with(&[0x00, 0x30, 0x01]) {
            let fragments = u16::from_be_bytes([*file.get(6)?, *file.get(7)?]) as usize / DATA + 1;
            let size = Size::BOTH.into_iter().find(|s| s.fragments() == fragments)?;
            let data = file.get(..size.data_len())?;
            return Some((Self::of_data(size, data), data.len()));
        }
        let size = Size::of_code(*file.get(1)?).filter(|_| file[0] == 0)?;
        let raw = file.get(..size.raw_len())?;
        Some((Self { size, raw: raw.into() }, raw.len()))
    }

    /// An older .bin: one strip, whose header keeps only 12 of its 48 bytes. The primary type,
    /// which it leaves out, is taken to be the usual one for the strip's length.
    fn old_bin(file: &[u8]) -> Option<Self> {
        let size = Size::BOTH
            .into_iter()
            .find(|s| s.data_len() - (DATA - 12) == file.len())?;
        let (short, body) = file.split_at(12);
        let mut head = [0; DATA];
        let long = size == Size::Long;
        head[..4].copy_from_slice(&[0x00, 0x30, 0x01, if long { 2 } else { 1 }]);
        head[5] = 0x01;
        head[6..8].copy_from_slice(&(body.len() as u16).to_be_bytes());
        head[0xA..0xC].copy_from_slice(&[0x10, 0x12]);
        head[0xC] = short[1];
        head[0xD] = short[0];
        head[0xE] = if long { 1 } else { 2 };
        head[0x10..0x12].copy_from_slice(&short[2..4]);
        head[0x12] = 0x10;
        let sum = body
            .chunks_exact(2)
            .fold(0u16, |sum, b| sum.wrapping_add(u16::from_be_bytes([b[0], b[1]])));
        head[0x13..0x15].copy_from_slice(&(!sum).to_be_bytes());
        head[0x15..0x1A].copy_from_slice(&[0x19, 0, 0, 0, 0x08]);
        head[0x1A..0x22].copy_from_slice(b"NINTENDO");
        head[0x22..0x26].copy_from_slice(&[0x00, 0x22, 0x00, 0x09]);
        head[0x26..0x2E].copy_from_slice(&short[4..12]);
        head[0x2E] = [0xC..0xE, 0x10..0x12, 0x26..0x2E]
            .into_iter()
            .flat_map(|range| head[range].to_vec())
            .fold(0, |x, b| x ^ b);
        let header = head[..0x2F].iter().fold(0u8, |sum, &b| sum.wrapping_add(b));
        let fragments = body.chunks_exact(DATA).fold(0u8, |sum, fragment| {
            sum.wrapping_add(fragment.iter().fold(0, |x, b| x ^ b))
        });
        head[0x2F] = !header.wrapping_add(fragments);
        let data = [&head[..], body].concat();
        Some(Self::of_data(size, &data))
    }

    /// A strip of a .bin's data: each fragment gets its error correction, and the fragments'
    /// bytes take turns through the blocks.
    fn of_data(size: Size, data: &[u8]) -> Self {
        let mut raw = vec![0; size.raw_len()];
        let mut header = [0; 0x18];
        header[..8].copy_from_slice(&[
            0,
            size.code(),
            0,
            size.first_address() as u8,
            (DATA + ECC) as u8,
            ECC as u8,
            0,
            size.fragments() as u8,
        ]);
        correct(&mut header);
        for (block, bytes) in raw.chunks_exact_mut(BLOCK).enumerate() {
            let at = block % 12 * 2;
            bytes[..2].copy_from_slice(&header[at..at + 2]);
        }
        for (f, bytes) in data.chunks_exact(DATA).enumerate() {
            let mut fragment = [0; DATA + ECC];
            fragment[..DATA].copy_from_slice(bytes);
            correct(&mut fragment);
            for (i, byte) in fragment.into_iter().enumerate() {
                raw[raw_at(i * size.fragments() + f)] = byte;
            }
        }
        Self { size, raw: raw.into() }
    }

    /// A strip drawn with a pixel for each dot, in the middle of an uncompressed Windows bitmap.
    fn read_picture(file: &[u8]) -> Result<Self, CardError> {
        let picture = Bitmap::read(file).ok_or(CardError::NotACard)?;
        let size = Size::BOTH
            .into_iter()
            .find(|s| (s.width()..s.width() + PITCH).contains(&picture.width))
            .filter(|_| (HEIGHT..HEIGHT * 2).contains(&picture.height))
            .ok_or(CardError::NotACard)?;
        // Wherever the border puts the strip, its first sync mark is where the address columns'
        // top dots line up.
        let (spare_x, spare_y) = (picture.width - size.width(), picture.height - HEIGHT);
        let middle = (spare_x / 2, spare_y / 2);
        let places = std::iter::once(middle)
            .chain((0..=spare_y).flat_map(|y| (0..=spare_x).map(move |x| (x, y))));
        for (left, top) in places {
            let black = |x: usize, y: usize| picture.black(left + x, top + y);
            if let Some(raw) = read_dots(size, black) {
                return Ok(Self { size, raw: raw.into() });
            }
        }
        Err(CardError::Unreadable)
    }

    /// The strip as bytes to send in parts, as
    /// [`Input::card`](crate::cable::Input::card) takes them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.size.code()];
        bytes.extend_from_slice(&self.raw);
        bytes
    }

    /// The same bytes spelled out in hexadecimal.
    pub fn to_hex(&self) -> String {
        self.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The strip [`Strip::to_hex`] spelled; `None` for anything else.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let digits: Vec<u8> = hex.chars().map(|c| Some(c.to_digit(16)? as u8)).collect::<Option<_>>()?;
        let (pairs, []) = digits.as_chunks::<2>() else {
            return None;
        };
        let bytes: Vec<u8> = pairs.iter().map(|&[high, low]| high << 4 | low).collect();
        let size = Size::of_code(*bytes.first()?)?;
        let raw = bytes.get(1..).filter(|raw| raw.len() == size.raw_len())?;
        Some(Self { size, raw: raw.into() })
    }

    /// The strip as it is printed.
    pub fn dots(&self) -> Dots {
        let width = self.size.width();
        let mut dots = Dots { width, black: vec![false; width * HEIGHT] };
        let blocks = self.size.blocks();
        for mark in 0..=blocks {
            let left = mark * PITCH;
            for top in [0, HEIGHT - 5] {
                for (y, row) in [0b01110, 0b11111, 0b11111, 0b11111, 0b01110].into_iter().enumerate() {
                    for x in (0..5).filter(|x| row >> x & 1 != 0) {
                        dots.set(left + x, top + y);
                    }
                }
            }
            dots.set(left + 2, LONG_ROWS.start);
            let address = address(self.size.first_address() + mark);
            for bit in (0..16).filter(|bit| address >> (15 - bit) & 1 != 0) {
                dots.set(left + 2, LONG_ROWS.start + 9 + bit);
            }
        }
        for (block, bytes) in self.raw.chunks_exact(BLOCK).enumerate() {
            let left = block * PITCH;
            for x in (8..19).step_by(2).chain((21..32).step_by(2)) {
                dots.set(left + x, 2);
                dots.set(left + x, HEIGHT - 3);
            }
            let bits = bytes
                .iter()
                .flat_map(|byte| [byte >> 4, byte & 0xF])
                .flat_map(|half| (0..5).rev().map(move |bit| DOTS[half as usize] >> bit & 1 != 0));
            for ((x, y), _) in places().zip(bits).filter(|(_, on)| *on) {
                dots.set(left + x, y);
            }
        }
        dots
    }
}

/// Where a byte of the fragments goes among the raw bytes, past the block headers' shares.
fn raw_at(index: usize) -> usize {
    index / (BLOCK - 2) * BLOCK + 2 + index % (BLOCK - 2)
}

/// A block's data dots in order, from its sync mark's left and the strip's top.
fn places() -> impl Iterator<Item = (usize, usize)> {
    ROWS.flat_map(|y| {
        let columns = if LONG_ROWS.contains(&y) { 3..37 } else { 7..33 };
        columns.map(move |x| (x, y))
    })
}

/// A strip's bytes from its dots; a few that don't read are left as 0 for the error correction,
/// and `None` when more don't.
fn read_dots(size: Size, black: impl Fn(usize, usize) -> bool) -> Option<Vec<u8>> {
    let mark = |mark: usize| {
        let want = address(size.first_address() + mark);
        (0..16).all(|bit| {
            black(mark * PITCH + 2, LONG_ROWS.start + 9 + bit) == (want >> (15 - bit) & 1 != 0)
        })
    };
    // A wrong place fails at once; a stray dot in one column doesn't matter.
    if !mark(0) && !mark(1) {
        return None;
    }
    let mut lost = 0;
    let mut raw = Vec::with_capacity(size.raw_len());
    for block in 0..size.blocks() {
        let mut half = 0u8;
        let mut halves = 0;
        let mut byte = 0u8;
        for (i, (x, y)) in places().enumerate() {
            half = half << 1 | black(block * PITCH + x, y) as u8;
            if i % 5 < 4 {
                continue;
            }
            let value = DOTS.iter().position(|&dots| dots == half);
            lost += value.is_none() as usize;
            byte = byte << 4 | value.unwrap_or(0) as u8;
            half = 0;
            halves += 1;
            if halves % 2 == 0 {
                raw.push(byte);
            }
        }
    }
    (lost <= raw.len() / 32).then_some(raw)
}

/// The number an address column shows.
fn address(index: usize) -> u16 {
    (1..=index as u32).fold(0x3FF, |address, i| {
        let mut address = address ^ ((i & i.wrapping_neg()) * 0x769);
        if i & 0x07 == 0 {
            address ^= 0x769;
        }
        if i & 0x0F == 0 {
            address ^= 0x769 * 2;
        }
        if i & 0x1F == 0 {
            address ^= (0x769 * 4) ^ 0x769;
        }
        address
    }) as u16
}

/// Fills the last [`ECC`] bytes of `block` with the Reed-Solomon code of those before, which it
/// goes over from the end.
fn correct(block: &mut [u8]) {
    let (pow, log) = powers();
    // GBATEK's table for a first root of 0x78 and 16 bytes, as powers.
    const G: [u8; ECC] = [
        0x00, 0x4B, 0xEB, 0xD5, 0xEF, 0x4C, 0x71, 0x00, 0xF4, 0x00, 0x71, 0x4C, 0xEF, 0xD5, 0xEB, 0x4B,
    ];
    let data = block.len() - ECC;
    let mut code = [0u8; ECC];
    for &byte in &block[..data] {
        let lead = byte ^ code[ECC - 1];
        for j in (0..ECC).rev() {
            let below = if j == 0 { 0 } else { code[j - 1] };
            let term = match lead {
                0 => 0,
                _ => pow[(G[j] as usize + log[lead as usize] as usize) % 255],
            };
            code[j] = below ^ term;
        }
    }
    for (to, byte) in block[data..].iter_mut().zip(code.into_iter().rev()) {
        *to = !byte;
    }
}

/// The powers of 2 in the field the code is over, and the power each value is.
fn powers() -> ([u8; 255], [u8; 256]) {
    let (mut pow, mut log) = ([0; 255], [0; 256]);
    let mut x = 1u16;
    for i in 0..255 {
        pow[i] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x > 0xFF {
            x ^= 0x187;
        }
    }
    (pow, log)
}

/// A strip's dots, as printed.
#[derive(Debug)]
pub struct Dots {
    /// Dots in a row; there are [`HEIGHT`] rows.
    pub width: usize,
    black: Vec<bool>,
}

impl Dots {
    fn set(&mut self, x: usize, y: usize) {
        self.black[y * self.width + x] = true;
    }

    /// A row of the strip, each dot true where it is black.
    ///
    /// # Panics
    ///
    /// From [`HEIGHT`] on.
    pub fn row(&self, y: usize) -> &[bool] {
        &self.black[y * self.width..][..self.width]
    }
}

/// The most bytes of a card a console is given with a frame's input.
pub const PART: usize = 32;

/// Some of a card's bytes, as one console gives them another with its input for a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CardPart {
    len: u8,
    bytes: [u8; PART],
}

impl CardPart {
    /// The first of `bytes`, as many as a part takes.
    pub fn new(bytes: &[u8]) -> Self {
        let len = bytes.len().min(PART);
        let mut part = Self { len: len as u8, ..Self::default() };
        part.bytes[..len].copy_from_slice(&bytes[..len]);
        part
    }

    /// The bytes it has.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
}

/// Puts strips together again from the parts they were sent in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Feed(Vec<u8>);

impl Feed {
    /// The strip `part` ends, if it does.
    pub fn take(&mut self, part: &CardPart) -> Option<Strip> {
        self.0.extend_from_slice(part.bytes());
        let Some(size) = Size::of_code(*self.0.first()?) else {
            self.0.clear();
            return None;
        };
        let end = 1 + size.raw_len();
        if self.0.len() < end {
            return None;
        }
        let rest = self.0.split_off(end);
        let raw = std::mem::replace(&mut self.0, rest);
        Some(Strip { size, raw: raw[1..].into() })
    }
}

/// An uncompressed Windows bitmap.
struct Bitmap<'a> {
    width: usize,
    height: usize,
    upside_down: bool,
    depth: usize,
    stride: usize,
    palette: &'a [u8],
    rows: &'a [u8],
}

impl<'a> Bitmap<'a> {
    fn read(file: &'a [u8]) -> Option<Self> {
        let word = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().unwrap()));
        let (rows, header) = (word(10)? as usize, word(14)? as usize);
        let (width, height) = (word(18)? as i32, word(22)? as i32);
        let depth = (word(28)? & 0xFFFF) as usize;
        let compression = word(30)?;
        if header < 40 || compression != 0 || !matches!(depth, 1 | 4 | 8 | 24 | 32) {
            return None;
        }
        // Far larger than a strip; also keeps the sums below from overflowing.
        if !(1..=0x4000).contains(&width) || !(1..=0x4000).contains(&height.unsigned_abs()) {
            return None;
        }
        let (width, lines) = (width as usize, height.unsigned_abs() as usize);
        let stride = (width * depth).div_ceil(32) * 4;
        let palette_at = header.checked_add(14)?;
        Some(Self {
            width,
            height: lines,
            upside_down: height > 0,
            depth,
            stride,
            palette: file.get(palette_at..rows.max(palette_at))?,
            rows: file.get(rows..rows.checked_add(stride * lines)?)?,
        })
    }

    fn black(&self, x: usize, y: usize) -> bool {
        let y = if self.upside_down { self.height - 1 - y } else { y };
        let row = &self.rows[y * self.stride..][..self.stride];
        let colour = match self.depth {
            24 | 32 => &row[x * self.depth / 8..],
            depth => {
                let shift = 8 - depth - x * depth % 8;
                let index = row[x * depth / 8] >> shift & (0xFFu16 >> (8 - depth)) as u8;
                self.palette.get(index as usize * 4..).unwrap_or(&[])
            }
        };
        // The reader's light is red, so a red or yellow card reads as white; blue comes first.
        colour.get(2).is_some_and(|&red| red < 0x80)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A .bin of `size` with a header and other bytes that differ from each other.
    fn bin(size: Size) -> Vec<u8> {
        let mut data: Vec<u8> = (0..size.data_len()).map(|i| (i * 7 + i / 256) as u8).collect();
        data[..4].copy_from_slice(&[0x00, 0x30, 0x01, 0x01]);
        data[6..8].copy_from_slice(&((size.data_len() - DATA) as u16).to_be_bytes());
        data
    }

    pub(crate) fn short_bin() -> Vec<u8> {
        bin(Size::Short)
    }

    /// GBATEK's verify_error_info, step by step.
    fn verified(block: &[u8]) -> bool {
        let (pow, log) = powers();
        let mut data: Vec<u8> = block.iter().rev().copied().collect();
        data[..ECC].iter_mut().for_each(|b| *b = !*b);
        (0x78..0x78 + ECC).all(|i| {
            let sum = data.iter().enumerate().fold(0, |x, (j, &b)| match b {
                0 => x,
                b => x ^ pow[(log[b as usize] as usize + i * j) % 255],
            });
            sum == 0
        })
    }

    #[test]
    fn every_fragment_and_the_block_header_pass_the_error_check() {
        for size in Size::BOTH {
            let strips = Strip::read(&bin(size)).unwrap();
            let raw = &strips[0].raw;
            assert_eq!((strips.len(), raw.len()), (1, size.raw_len()));
            let header: Vec<u8> = raw.chunks(BLOCK).take(12).flat_map(|b| b[..2].to_vec()).collect();
            assert!(verified(&header));
            for f in 0..size.fragments() {
                let mut fragment: Vec<u8> =
                    (0..DATA + ECC).map(|i| raw[raw_at(i * size.fragments() + f)]).collect();
                assert_eq!(fragment[..DATA], bin(size)[f * DATA..][..DATA]);
                assert!(verified(&fragment));
                fragment[5] ^= 0x10;
                assert!(!verified(&fragment));
            }
        }
    }

    #[test]
    fn dots_read_back_as_the_bytes_they_were_printed_from() {
        for size in Size::BOTH {
            let strip = Strip::read(&bin(size)).unwrap().remove(0);
            let dots = strip.dots();
            assert_eq!(dots.width, if size == Size::Long { 985 } else { 635 });
            assert_eq!(read_dots(size, |x, y| dots.row(y)[x]).as_deref(), Some(&strip.raw[..]));
            // The data keeps clear of the marks: no row has more than five black dots together.
            for y in 0..HEIGHT {
                let longest = dots.row(y).split(|&on| !on).map(<[bool]>::len).max();
                assert!(longest <= Some(5), "row {y}");
            }
        }
    }

    #[test]
    fn address_columns_follow_the_published_steps() {
        assert_eq!(address(0), 0x3FF);
        assert_eq!(address(1), 0x3FF ^ 0x769);
        assert_eq!(address(2), 0x3FF ^ 0x769 ^ (0x769 * 2));
        let all: std::collections::BTreeSet<_> = (0..54).map(address).collect();
        assert_eq!(all.len(), 54, "each names one place");
    }

    #[test]
    fn a_file_may_hold_several_strips() {
        let [short, long] = Size::BOTH.map(bin);
        let both = [&short[..], &long].concat();
        let strips = Strip::read(&both).unwrap();
        assert_eq!(strips.iter().map(|s| s.size).collect::<Vec<_>>(), Size::BOTH);
        let raw = [&strips[1].raw[..], &strips[0].raw].concat();
        assert_eq!(Strip::read(&raw).unwrap(), [strips[1].clone(), strips[0].clone()]);
    }

    #[test]
    fn an_older_bin_gets_its_whole_header_back() {
        // A header GBATEK's fields describe, cut to the 12 bytes older files keep.
        let mut old: Vec<u8> = vec![0x02, 0x20, 0, 0, 0x02, 0x10, 0, 0x02, 0x01, 0, 0, 0];
        old.extend((0..0x510).map(|i| (i * 3) as u8));
        let strip = Strip::read(&old).unwrap().remove(0);
        assert_eq!(strip.size, Size::Short);
        let head: Vec<u8> = (0..DATA).map(|i| strip.raw[raw_at(i * 0x1C)]).collect();
        assert_eq!(head[..8], [0, 0x30, 1, 1, 0, 1, 0x05, 0x10]);
        assert_eq!(head[0xC..0xE], [0x20, 0x02]);
        assert_eq!(&head[0x1A..0x22], b"NINTENDO");
        let sum = head[..0x2F].iter().fold(0u8, |s, &b| s.wrapping_add(b));
        let body = old[12..].chunks(DATA).fold(0u8, |s, f| s.wrapping_add(f.iter().fold(0, |x, b| x ^ b)));
        assert_eq!(sum.wrapping_add(body).wrapping_add(head[0x2F]), 0xFF);
    }

    fn bitmap(dots: &Dots, border: usize) -> Vec<u8> {
        let (width, height) = (dots.width + border * 2, HEIGHT + border * 2);
        let stride = width.div_ceil(32) * 4;
        let mut file = vec![0; 62 + stride * height];
        file[..2].copy_from_slice(b"BM");
        for (at, value) in [(10, 62), (14, 40), (18, width), (22, height), (26, 1 | 1 << 16)] {
            file[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        }
        file[58..62].fill(0xFF);
        for y in 0..height {
            for x in 0..width {
                let inside = (border..border + dots.width).contains(&x) && (border..border + HEIGHT).contains(&y);
                if !(inside && dots.row(y - border)[x - border]) {
                    file[62 + (height - 1 - y) * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        file
    }

    #[test]
    fn a_picture_with_a_pixel_a_dot_reads_as_its_strip() {
        for size in Size::BOTH {
            let strip = Strip::read(&bin(size)).unwrap().remove(0);
            for border in [0, 2, 3] {
                let picture = bitmap(&strip.dots(), border);
                assert_eq!(Strip::read(&picture), Ok(vec![strip.clone()]), "border {border}");
            }
        }
        let strip = Strip::read(&short_bin()).unwrap().remove(0);
        let mut blank = bitmap(&strip.dots(), 2);
        blank[62..].fill(0xFF);
        assert_eq!(Strip::read(&blank), Err(CardError::Unreadable));
    }

    #[test]
    fn other_files_are_no_cards() {
        for file in [&b""[..], b"BM", b"\x00\x30\x01", &[0xFF; 1344], &[0; 1872], &short_bin()[..1343]] {
            assert_eq!(Strip::read(file), Err(CardError::NotACard));
        }
        let mut cut = short_bin();
        cut.push(0);
        assert_eq!(Strip::read(&cut), Err(CardError::NotACard));
    }

    #[test]
    fn strips_sent_in_parts_come_out_whole() {
        let strips = Strip::read(&Size::BOTH.map(bin).concat()).unwrap();
        let bytes: Vec<u8> = strips.iter().flat_map(Strip::to_bytes).collect();
        let mut feed = Feed::default();
        let got: Vec<Strip> = bytes
            .chunks(PART)
            .filter_map(|part| feed.take(&CardPart::new(part)))
            .collect();
        assert_eq!(got, strips);
        for strip in &strips {
            assert_eq!(Strip::from_hex(&strip.to_hex()).as_ref(), Some(strip));
        }
        assert_eq!(Strip::from_hex("02ff"), None);
        assert_eq!(Strip::from_hex("not hex"), None);
    }
}
