//! Cheat codes for the GameShark (v1/v2), the Action Replay v3 and the CodeBreaker, as GBATEK's
//! "GBA Cheat Codes" chapters describe them. They run once a frame, at the start of VBlank, in
//! place of the hook a device patches into the game, so the codes that set the hook up do nothing.
//!
//! ```
//! use intact_gba::cheat::{Cheat, Format};
//!
//! let cheat = Cheat::read("83000010 1234\nnot a code");
//! assert_eq!(cheat.format(), Some(Format::CodeBreaker));
//! assert_eq!(cheat.bad_lines(), [1]);
//! ```

/// The device a code is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
    /// The GameShark, or Action Replay, v1 and v2.
    GameShark,
    /// The Action Replay v3.
    ActionReplay,
    /// The CodeBreaker.
    CodeBreaker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Size {
    Byte,
    Half,
    Word,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Test {
    Equal,
    NotEqual,
    SignedLess,
    SignedGreater,
    Less,
    Greater,
    And,
    Never,
}

/// What a test that fails skips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    Codes(usize),
    /// To the next `Else` or `EndIf`.
    Block,
    /// Every code after it, this frame.
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    Write {
        size: Size,
        address: u32,
        value: u32,
    },
    /// `count` writes, each `step` bytes and `increment` more than the last.
    Fill {
        size: Size,
        address: u32,
        value: u32,
        count: u32,
        step: u32,
        increment: u32,
    },
    /// A write at the address the word at `pointer` holds, plus `offset`.
    Indirect {
        size: Size,
        pointer: u32,
        offset: u32,
        value: u32,
    },
    Add {
        size: Size,
        address: u32,
        value: u32,
    },
    Or {
        address: u32,
        value: u16,
    },
    And {
        address: u32,
        value: u16,
    },
    Bytes {
        address: u32,
        bytes: Vec<u8>,
    },
    If {
        size: Size,
        address: u32,
        test: Test,
        value: u32,
        skip: Skip,
    },
    /// Skips the next code unless every button in `buttons` is held.
    IfHeld {
        buttons: u16,
    },
    Else,
    EndIf,
    /// Stops the cheat's codes for this frame.
    End,
}

/// Memory as the codes reach it: no time passes.
pub(crate) trait Memory {
    fn read8(&mut self, address: u32) -> u8;
    fn read16(&mut self, address: u32) -> u16;
    fn read32(&mut self, address: u32) -> u32;
    fn write8(&mut self, address: u32, value: u8);
    fn write16(&mut self, address: u32, value: u16);
    fn write32(&mut self, address: u32, value: u32);
    /// KEYINPUT: a bit per button, clear while it is held.
    fn keys(&self) -> u16;
}

/// A cheat's codes, as [`Gba::set_cheats`](crate::Gba::set_cheats) takes them. A code can lean on
/// those before it and take the lines after it, so they are read together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cheat {
    /// A code's ops run, or are skipped, together.
    codes: Vec<Vec<Op>>,
    /// ROM halfwords to answer instead, by byte offset into the ROM.
    pub(crate) patches: Vec<(u32, u16)>,
    format: Option<Format>,
    good: usize,
    lines: usize,
    bad: Vec<usize>,
}

const GS_SEEDS: [u32; 4] = [0x09F4_FBBD, 0x9681_884A, 0x3520_27E9, 0xF3DE_E5A7];
const AR_SEEDS: [u32; 4] = [0x7AA9_648F, 0x7FAE_6994, 0xC0EF_AAD5, 0x4271_2C57];
const DELTA: u32 = 0x9E37_79B9;
const ID: u32 = 0x001D_C0DE;

fn decrypt([mut a, mut v]: [u32; 2], s: [u32; 4]) -> [u32; 2] {
    for i in (1..=32u32).rev() {
        let sum = i.wrapping_mul(DELTA);
        v = v.wrapping_sub(
            (a << 4).wrapping_add(s[2]) ^ a.wrapping_add(sum) ^ (a >> 5).wrapping_add(s[3]),
        );
        a = a.wrapping_sub(
            (v << 4).wrapping_add(s[0]) ^ v.wrapping_add(sum) ^ (v >> 5).wrapping_add(s[1]),
        );
    }
    [a, v]
}

#[cfg(test)]
pub(crate) fn encrypt([mut a, mut v]: [u32; 2], format: Format) -> [u32; 2] {
    let s = if format == Format::GameShark {
        GS_SEEDS
    } else {
        AR_SEEDS
    };
    for i in 1..=32u32 {
        let sum = i.wrapping_mul(DELTA);
        a = a.wrapping_add(
            (v << 4).wrapping_add(s[0]) ^ v.wrapping_add(sum) ^ (v >> 5).wrapping_add(s[1]),
        );
        v = v.wrapping_add(
            (a << 4).wrapping_add(s[2]) ^ a.wrapping_add(sum) ^ (a >> 5).wrapping_add(s[3]),
        );
    }
    [a, v]
}

/// Memory a code may write: RAM, I/O, palette, VRAM and OAM, unmirrored, which also tells real
/// codes from ones decrypted with the other device's seeds.
fn writable(address: u32) -> bool {
    room(address) > 0
}

/// The bytes from `address` to the end of the memory it is in, if a code may write there.
fn room(address: u32) -> u32 {
    let size = match address >> 24 {
        0x02 => 0x4_0000,
        0x03 => 0x8000,
        0x06 => 0x1_8000,
        0x04 | 0x05 | 0x07 => 0x400,
        _ => return 0,
    };
    size - (address & 0xFF_FFFF).min(size)
}

/// The CodeBreaker's encryption, which a `9` code turns on for the codes after it.
#[derive(Clone)]
struct Breaker {
    swaps: [u8; 48],
    seeds: [u8; 14],
}

struct Random(u32);

impl Random {
    fn step(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(0x41C6_4E6D).wrapping_add(0x3039);
        self.0
    }

    fn next(&mut self) -> u32 {
        let x = self.step() << 14 & 0xC000_0000;
        let x = (self.step() >> 1 & 0x3FFF_8000) + x;
        (self.step() >> 16 & 0x7FFF) + x
    }

    fn skip(&mut self, count: usize) {
        for _ in 0..count {
            self.0 = self.next();
        }
    }
}

fn breaker_bytes(address: u32, value: u16) -> [u8; 6] {
    let [a0, a1, a2, a3] = address.to_le_bytes();
    let [v0, v1] = value.to_le_bytes();
    [a0, a1, a2, a3, v0, v1]
}

impl Breaker {
    fn new(address: u32, value: u16) -> Self {
        let code = breaker_bytes(address, value);
        let mut swaps: [u8; 48] = std::array::from_fn(|i| i as u8);
        let mut random = Random(0x1111 ^ code[4] as u32);
        for _ in 0..0x50 {
            let a = random.next() as usize % 48;
            let b = random.next() as usize % 48;
            swaps.swap(a, b);
        }
        let mut seeds = [0; 14];
        seeds[0] = code[0];
        seeds[1] = code[1];
        let mut random = Random(0x4EFA_D1C3);
        random.skip((code[3] as usize + 1).saturating_sub(0x91));
        seeds[2..6].copy_from_slice(&random.next().to_le_bytes());
        seeds[6..8].copy_from_slice(&(random.next() as u16).to_le_bytes());
        let mut random = Random(0xF254 ^ code[5] as u32);
        random.skip(code[5] as usize);
        seeds[8..12].copy_from_slice(&random.next().to_le_bytes());
        seeds[12..14].copy_from_slice(&(random.next() as u16).to_le_bytes());
        Self { swaps, seeds }
    }

    fn decrypt(&self, address: u32, value: u16) -> (u32, u16) {
        const BYTES: [usize; 6] = [3, 2, 1, 0, 5, 4];
        let mut c = breaker_bytes(address, value);
        for i in (0..48).rev() {
            let j = self.swaps[i] as usize;
            let (at1, bit1) = (BYTES[i / 8], i & 7);
            let (at2, bit2) = (BYTES[j / 8], j & 7);
            let (b1, b2) = (c[at1] >> bit1 & 1, c[at2] >> bit2 & 1);
            c[at1] = c[at1] & !(1 << bit1) | b2 << bit1;
            c[at2] = c[at2] & !(1 << bit2) | b1 << bit2;
        }
        let s = &self.seeds;
        let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let mixed = word(&c) ^ word(&s[8..]);
        c[..4].copy_from_slice(&mixed.to_le_bytes());
        // GBATEK leaves this out; published codes only read with it.
        c[4] ^= s[12];
        c[5] ^= s[13];
        let i = (c[3] as u32 * 0x0101_0000)
            .wrapping_add(c[0] as u32 * 0x100)
            .wrapping_add(c[5] as u32);
        let i = (u16::from_le_bytes([c[1], c[2]]) as u32 * 0x1_0001) ^ word(&s[2..]) ^ i;
        let i = (s[0] as u32 * 0x0101_0101) ^ (s[1] as u32 * 0x0100_0000) ^ i;
        let j = c[5] as u16 + ((c[0] ^ c[4]) as u16) * 0x100;
        let j = (s[0] as u16 * 0x101) ^ u16::from_le_bytes([s[6], s[7]]) ^ j;
        (i, j)
    }
}

/// A line split into its halves: eight digits, then eight (GameShark, Action Replay) or four
/// (CodeBreaker).
fn halves(line: &str) -> Option<(u32, u32, bool)> {
    let mut parts = line.split_whitespace();
    let (left, right) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || left.len() != 8 || !matches!(right.len(), 4 | 8) {
        return None;
    }
    let left = u32::from_str_radix(left, 16).ok()?;
    let short = right.len() == 4;
    Some((left, u32::from_str_radix(right, 16).ok()?, short))
}

/// Reads lines one code at a time; a code may take the lines after it as its parameters.
struct Reader<'a> {
    lines: std::iter::Enumerate<std::str::Split<'a, char>>,
    breaker: Option<Breaker>,
    /// The format the last 8+8 line read as, tried first for the next.
    paired: Format,
    /// Lines with something on them read so far.
    taken: usize,
}

enum Read {
    Code(Format, Vec<Op>, Vec<(u32, u16)>),
    /// Read as `format`, but nothing done here: a button on the device, new seeds.
    Unsupported,
    Bad,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str, first: Format) -> Self {
        Self {
            lines: text.split('\n').enumerate(),
            breaker: None,
            paired: first,
            taken: 0,
        }
    }

    fn line(&mut self) -> Option<(usize, &'a str)> {
        let line = self
            .lines
            .by_ref()
            .find(|(_, line)| !line.trim().is_empty());
        self.taken += line.is_some() as usize;
        line
    }

    fn pair(&mut self, format: Format) -> Option<[u32; 2]> {
        let (_, line) = self.line()?;
        match halves(line)? {
            (a, v, false) => Some(decrypt([a, v], seeds(format))),
            _ => None,
        }
    }

    fn next(&mut self) -> Option<(usize, Read)> {
        let (number, line) = self.line()?;
        let Some((a, v, short)) = halves(line) else {
            return Some((number, Read::Bad));
        };
        if short {
            return Some((number, self.breaker(a, v as u16)));
        }
        let first = self.paired;
        let other = if first == Format::ActionReplay {
            Format::GameShark
        } else {
            Format::ActionReplay
        };
        for format in [first, other] {
            let saved = (self.lines.clone(), self.taken);
            let raw = decrypt([a, v], seeds(format));
            let read = if format == Format::GameShark {
                self.game_shark(raw)
            } else {
                self.action_replay(raw)
            };
            if !matches!(read, Read::Bad) {
                self.paired = format;
                return Some((number, read));
            }
            (self.lines, self.taken) = saved;
        }
        Some((number, Read::Bad))
    }

    fn game_shark(&mut self, [a, v]: [u32; 2]) -> Read {
        let gs = Format::GameShark;
        let address = a & 0x0FFF_FFFF;
        let write = |size, value| Op::Write {
            size,
            address,
            value,
        };
        let ops = match a >> 28 {
            _ if v == ID => vec![],
            0 if v <= 0xFF && writable(address) => vec![write(Size::Byte, v)],
            1 if v <= 0xFFFF && writable(address) => vec![write(Size::Half, v)],
            2 if writable(address) => vec![write(Size::Word, v)],
            6 if a >> 24 == 0x60 && v & 0x0FFF_0000 == 0 => {
                return Read::Code(gs, vec![], vec![((a & 0xFF_FFFF) * 2, v as u16)]);
            }
            3 if a & 0x0FFF_0000 == 0 => {
                let count = (a & 0xFFFF).saturating_sub(1) as usize;
                let mut addresses = Vec::new();
                while addresses.len() < count {
                    let Some([first, second]) = self.pair(gs) else {
                        return Read::Bad;
                    };
                    addresses.extend([first, second]);
                }
                addresses.truncate(count);
                if !addresses.iter().all(|&address| writable(address)) {
                    return Read::Bad;
                }
                addresses
                    .into_iter()
                    .map(|address| Op::Write {
                        size: Size::Word,
                        address,
                        value: v,
                    })
                    .collect()
            }
            8 if a >> 20 == 0x80F || matches!(a >> 20 & 0xF, 1 | 2) => {
                return Read::Unsupported;
            }
            0xD if v <= 0xFFFF && writable(address) => vec![Op::If {
                size: Size::Half,
                address,
                test: Test::Equal,
                value: v,
                skip: Skip::Codes(1),
            }],
            0xE if a >> 24 == 0xE0 && v >> 28 == 0 && writable(v) => vec![Op::If {
                size: Size::Half,
                address: v,
                test: Test::Equal,
                value: a & 0xFFFF,
                skip: Skip::Codes((a >> 16 & 0xFF) as usize),
            }],
            0xF if v & 0xFFFF_F0F0 == 0 => vec![],
            _ if a == 0xDEAD_FACE && v >> 16 == 0 => return Read::Unsupported,
            _ => return Read::Bad,
        };
        Read::Code(gs, ops, vec![])
    }

    fn action_replay(&mut self, [a, v]: [u32; 2]) -> Read {
        let ar = Format::ActionReplay;
        if a == 0 {
            return self.action_replay_special(v);
        }
        if v == ID {
            return Read::Code(ar, vec![], vec![]);
        }
        if a == 0xDEAD_FACE && v >> 16 == 0 {
            return Read::Unsupported;
        }
        let address = (a >> 20 & 3) << 24 | a & 0xF_FFFF;
        let size = match a >> 25 & 3 {
            0 => Size::Byte,
            1 => Size::Half,
            _ => Size::Word,
        };
        let kind = a >> 27 & 7;
        let sub = a >> 30;
        if kind != 0 {
            let test = [
                Test::Equal,
                Test::NotEqual,
                Test::SignedLess,
                Test::SignedGreater,
                Test::Less,
                Test::Greater,
                Test::And,
            ][kind as usize - 1];
            let never = a >> 25 & 3 == 3;
            if !never && !writable(address) {
                return Read::Bad;
            }
            let skip = match sub {
                0 => Skip::Codes(1),
                1 => Skip::Codes(2),
                2 => Skip::Block,
                _ => Skip::Rest,
            };
            let op = Op::If {
                size,
                address,
                test: if never { Test::Never } else { test },
                value: v,
                skip,
            };
            return Read::Code(ar, vec![op], vec![]);
        }
        let ops = match (sub, a >> 25 & 3) {
            (3, 2) if a & 0x00C0_0000 == 0 => vec![],
            (3, 3) => {
                let size = if a & 0x0100_0000 != 0 {
                    Size::Word
                } else {
                    Size::Half
                };
                if size == Size::Half && v > 0xFFFF {
                    return Read::Bad;
                }
                vec![Op::Write {
                    size,
                    address: 0x0400_0000 | a & 0xFF_FFFF,
                    value: v,
                }]
            }
            _ if a & 0x0100_0000 != 0 || !writable(address) => return Read::Bad,
            (0, 0) => vec![Op::Fill {
                size,
                address,
                value: v & 0xFF,
                count: ((v >> 8) + 1).min(room(address)),
                step: 1,
                increment: 0,
            }],
            (0, 1) => vec![Op::Fill {
                size,
                address,
                value: v & 0xFFFF,
                count: ((v >> 16) + 1).min(room(address) / 2),
                step: 2,
                increment: 0,
            }],
            (0, 2) => vec![Op::Write {
                size,
                address,
                value: v,
            }],
            (1, 0) => vec![Op::Indirect {
                size,
                pointer: address,
                offset: v >> 8,
                value: v & 0xFF,
            }],
            (1, 1) => vec![Op::Indirect {
                size,
                pointer: address,
                offset: (v >> 16) * 2,
                value: v & 0xFFFF,
            }],
            (1, 2) => vec![Op::Indirect {
                size,
                pointer: address,
                offset: 0,
                value: v,
            }],
            (2, 0) if v <= 0xFF => vec![Op::Add {
                size,
                address,
                value: v,
            }],
            (2, 1) if v <= 0xFFFF => vec![Op::Add {
                size,
                address,
                value: v,
            }],
            (2, 2) => vec![Op::Add {
                size,
                address,
                value: v,
            }],
            _ => return Read::Bad,
        };
        Read::Code(ar, ops, vec![])
    }

    /// The codes whose first word is zero, some of which take the next line too.
    fn action_replay_special(&mut self, v: u32) -> Read {
        let ar = Format::ActionReplay;
        let address = (v >> 20 & 3) << 24 | v & 0xF_FFFF;
        match v >> 24 {
            _ if v == 0x6000_0000 => Read::Code(ar, vec![Op::Else], vec![]),
            _ if v == 0x4000_0000 => Read::Code(ar, vec![Op::EndIf], vec![]),
            _ if v == 0 => Read::Code(ar, vec![Op::End], vec![]),
            _ if v & 0xFFFF_00FF == 0x0800_0000 => Read::Code(ar, vec![], vec![]),
            0x10 | 0x12 | 0x14 => match self.pair(ar) {
                Some([_, 0]) => Read::Unsupported,
                _ => Read::Bad,
            },
            0x18 | 0x1A | 0x1C | 0x1E => match self.pair(ar) {
                Some([value, 0]) if value <= 0xFFFF => {
                    let offset = (v & 0x01FF_FFFF) * 2;
                    Read::Code(ar, vec![], vec![(offset, value as u16)])
                }
                _ => Read::Bad,
            },
            kind @ (0x80 | 0x82 | 0x84) if writable(address) => {
                let Some([value, slide]) = self.pair(ar) else {
                    return Read::Bad;
                };
                let (size, bytes) = match kind {
                    0x80 => (Size::Byte, 1),
                    0x82 => (Size::Half, 2),
                    _ => (Size::Word, 4),
                };
                Read::Code(
                    ar,
                    vec![Op::Fill {
                        size,
                        address,
                        value,
                        count: slide >> 16 & 0xFF,
                        step: (slide & 0xFFFF) * bytes,
                        increment: slide >> 24,
                    }],
                    vec![],
                )
            }
            _ => Read::Bad,
        }
    }

    fn breaker(&mut self, a: u32, v: u16) -> Read {
        let cb = Format::CodeBreaker;
        if a >> 28 == 9 {
            self.breaker = Some(Breaker::new(a, v));
            return Read::Code(cb, vec![], vec![]);
        }
        let (a, v) = match &self.breaker {
            Some(breaker) => breaker.decrypt(a, v),
            None => (a, v),
        };
        let address = a & 0x0FFF_FFFF;
        let half = |op: &dyn Fn(u32, u16) -> Op| {
            if writable(address) {
                Read::Code(cb, vec![op(address, v)], vec![])
            } else {
                Read::Bad
            }
        };
        let test = |test| {
            move |address, value: u16| Op::If {
                size: Size::Half,
                address,
                test,
                value: value as u32,
                skip: Skip::Codes(1),
            }
        };
        match a >> 28 {
            0 if a & 0x0FFF_0000 == 0 && v <= 0xF => Read::Code(cb, vec![], vec![]),
            1 if v <= 7 => Read::Code(cb, vec![], vec![]),
            2 => half(&|address, value| Op::Or { address, value }),
            3 if v <= 0xFF => half(&|address, value| Op::Write {
                size: Size::Byte,
                address,
                value: value as u32,
            }),
            5 if writable(address) => {
                let mut bytes = Vec::new();
                while bytes.len() < v as usize {
                    let Some((_, line)) = self.line() else {
                        return Read::Bad;
                    };
                    let Some((a, v, true)) = halves(line) else {
                        return Read::Bad;
                    };
                    let (a, v) = match &self.breaker {
                        Some(breaker) => breaker.decrypt(a, v as u16),
                        None => (a, v as u16),
                    };
                    bytes.extend(a.to_be_bytes());
                    bytes.extend(v.to_be_bytes());
                }
                bytes.truncate((v as u32).min(room(address)) as usize);
                Read::Code(cb, vec![Op::Bytes { address, bytes }], vec![])
            }
            6 => half(&|address, value| Op::And { address, value }),
            7 => half(&test(Test::Equal)),
            8 => half(&|address, value| Op::Write {
                size: Size::Half,
                address,
                value: value as u32,
            }),
            0xA => half(&test(Test::NotEqual)),
            0xB => half(&test(Test::SignedGreater)),
            0xC => half(&test(Test::SignedLess)),
            0xD if address == 0x20 => Read::Code(cb, vec![Op::IfHeld { buttons: v }], vec![]),
            0xE => half(&|address, value| Op::Add {
                size: Size::Half,
                address,
                value: value as u32,
            }),
            0xF => half(&test(Test::And)),
            _ => Read::Bad,
        }
    }
}

fn seeds(format: Format) -> [u32; 4] {
    if format == Format::GameShark {
        GS_SEEDS
    } else {
        AR_SEEDS
    }
}

impl Cheat {
    /// Reads a cheat, a code or a part of one a line: eight hexadecimal digits, a space, and eight
    /// more (GameShark, Action Replay) or four (CodeBreaker). Lines that don't read are left out: see
    /// [`Cheat::bad_lines`].
    pub fn read(text: &str) -> Self {
        // For a line that both devices decrypt to a code for: a line after one goes the way it did,
        // and the first the way more of the lines read, the GameShark on a tie.
        let [shark, replay] =
            [Format::GameShark, Format::ActionReplay].map(|first| Self::read_from(text, first));
        if replay.bad.len() < shark.bad.len() { replay } else { shark }
    }

    /// Reads all the cheats in `text`, which has a blank line between one and the next. Their
    /// [`Cheat::bad_lines`] are counted from the start of `text`.
    pub fn read_all(text: &str) -> Vec<Self> {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut start = 0;
        let mut cheats = Vec::new();
        for lines in lines.split(|line| line.trim().is_empty()) {
            if !lines.is_empty() {
                let mut cheat = Self::read(&lines.join("\n"));
                cheat.bad.iter_mut().for_each(|line| *line += start);
                cheats.push(cheat);
            }
            start += lines.len() + 1;
        }
        cheats
    }

    fn read_from(text: &str, first: Format) -> Self {
        let mut cheat = Self {
            codes: Vec::new(),
            patches: Vec::new(),
            format: None,
            good: 0,
            lines: 0,
            bad: Vec::new(),
        };
        let mut reader = Reader::new(text, first);
        loop {
            let before = reader.taken;
            let Some((number, read)) = reader.next() else {
                return cheat;
            };
            let Read::Code(format, ops, patches) = read else {
                cheat.bad.push(number);
                cheat.codes.push(Vec::new());
                continue;
            };
            if *cheat.format.get_or_insert(format) == format {
                cheat.good += 1;
            } else {
                cheat.bad.push(number);
            }
            cheat.lines += reader.taken - before;
            cheat.codes.push(ops);
            cheat.patches.extend(patches);
        }
    }

    /// The device the first line that reads is for; `None` if none does.
    pub fn format(&self) -> Option<Format> {
        self.format
    }

    /// How many codes of that format it has.
    pub fn codes(&self) -> usize {
        self.good
    }

    /// How many lines are codes that run, whatever their format.
    pub fn lines(&self) -> usize {
        self.lines
    }

    /// The lines to tell a person of, counted from 0 with the blank ones: those that don't read or
    /// do what isn't done here, such as wait for a button on the device, which are left out, and
    /// those that read as another format than the first, which run all the same.
    pub fn bad_lines(&self) -> &[usize] {
        &self.bad
    }

    /// Whether it does nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.codes.iter().all(Vec::is_empty) && self.patches.is_empty()
    }

    /// Runs the codes once, as a device's hook does.
    pub(crate) fn run(&self, memory: &mut impl Memory) {
        run_codes(&self.codes, memory);
    }
}

fn run_codes(codes: &[Vec<Op>], memory: &mut impl Memory) {
    let mut at = 0;
    while let Some(ops) = codes.get(at) {
        at += 1;
        for op in ops {
            match *op {
                Op::Write {
                    size,
                    address,
                    value,
                } => write(memory, size, address, value),
                Op::Fill {
                    size,
                    address,
                    value,
                    count,
                    step,
                    increment,
                } => {
                    for i in 0..count {
                        let value = value.wrapping_add(i.wrapping_mul(increment));
                        let address = address.wrapping_add(i.wrapping_mul(step));
                        if writable(address) {
                            write(memory, size, address, value);
                        }
                    }
                }
                Op::Indirect {
                    size,
                    pointer,
                    offset,
                    value,
                } => {
                    let address = memory.read32(pointer).wrapping_add(offset);
                    if writable(address) {
                        write(memory, size, address, value);
                    }
                }
                Op::Add {
                    size,
                    address,
                    value,
                } => {
                    let old = read_sized(memory, size, address);
                    write(memory, size, address, old.wrapping_add(value));
                }
                Op::Or { address, value } => {
                    let old = memory.read16(address);
                    memory.write16(address, old | value);
                }
                Op::And { address, value } => {
                    let old = memory.read16(address);
                    memory.write16(address, old & value);
                }
                Op::Bytes { address, ref bytes } => {
                    for (i, &byte) in bytes.iter().enumerate() {
                        memory.write8(address.wrapping_add(i as u32), byte);
                    }
                }
                Op::If {
                    size,
                    address,
                    test,
                    value,
                    skip,
                } => {
                    let held = test != Test::Never && {
                        let old = read_sized(memory, size, address);
                        passes(test, size, old, value)
                    };
                    if !held {
                        match skip {
                            Skip::Codes(n) => at += n,
                            Skip::Block => at = past_block(codes, at, true),
                            Skip::Rest => return,
                        }
                    }
                }
                Op::IfHeld { buttons } => {
                    if memory.keys() & buttons != 0 {
                        at += 1;
                    }
                }
                Op::Else => at = past_block(codes, at, false),
                Op::EndIf => {}
                Op::End => return,
            }
        }
    }
}

/// Where running goes on from a block whose test failed (into its `Else`, if `to_else`) or
/// whose first half ran: past the matching `Else` or `EndIf`.
fn past_block(codes: &[Vec<Op>], mut at: usize, to_else: bool) -> usize {
    let mut depth = 0;
    while let Some(ops) = codes.get(at) {
        at += 1;
        match ops.first() {
            Some(Op::If {
                skip: Skip::Block, ..
            }) => depth += 1,
            Some(Op::Else) if depth == 0 && to_else => return at,
            Some(Op::EndIf) if depth == 0 => return at,
            Some(Op::EndIf) => depth -= 1,
            _ => {}
        }
    }
    at
}

fn read_sized(memory: &mut impl Memory, size: Size, address: u32) -> u32 {
    match size {
        Size::Byte => memory.read8(address) as u32,
        Size::Half => memory.read16(address) as u32,
        Size::Word => memory.read32(address),
    }
}

fn write(memory: &mut impl Memory, size: Size, address: u32, value: u32) {
    match size {
        Size::Byte => memory.write8(address, value as u8),
        Size::Half => memory.write16(address, value as u16),
        Size::Word => memory.write32(address, value),
    }
}

fn passes(test: Test, size: Size, old: u32, value: u32) -> bool {
    let (old, value) = match size {
        Size::Byte => (old & 0xFF, value & 0xFF),
        Size::Half => (old & 0xFFFF, value & 0xFFFF),
        Size::Word => (old, value),
    };
    let signed = |x: u32| match size {
        Size::Byte => x as u8 as i8 as i32,
        Size::Half => x as u16 as i16 as i32,
        Size::Word => x as i32,
    };
    match test {
        Test::Equal => old == value,
        Test::NotEqual => old != value,
        Test::SignedLess => signed(old) < signed(value),
        Test::SignedGreater => signed(old) > signed(value),
        Test::Less => old < value,
        Test::Greater => old > value,
        Test::And => old & value != 0,
        Test::Never => false,
    }
}

/// The ROM with `patches` written over it.
pub(crate) fn patched(rom: &[u8], patches: &[(u32, u16)]) -> Vec<u8> {
    let mut rom = rom.to_vec();
    for &(offset, value) in patches {
        let at = offset as usize;
        if at + 2 <= rom.len() {
            rom[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    rom
}
