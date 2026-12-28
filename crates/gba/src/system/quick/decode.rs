//! Decoding for the quick way.

use super::super::{IWRAM_SIZE, System};
use super::thumb::{ENTER, RUNS, Run, run_before};
use super::times::{COUNTS, Times};
use super::words::Words;
use super::{CHANGED, KNOWN, NEAR as NEAR_CODE, Registers, listed};
use crate::idle::LOOP_SPAN;
use std::ops::Range;

/// The instructions in a page of Thumb code.
pub const PAGE: usize = 1024;
/// Those in a line of IWRAM's.
const LINE: usize = 32;
/// Those of the cartridge's decoded at once.
const CART_LINE: usize = 128;
/// Up to here in the cartridge is its header and the GPIO port, whose code is left to `step`.
const CODE_FROM: usize = 0xE0;
/// Where a branch goes that has its place in the instruction, as `Op::a`: to another page, where
/// the buffer has got to or with a block of 128 KiB starting between its two fetches, back as far
/// as a waiting loop does, or anywhere else in the page.
pub const FAR: u8 = 0;
pub const LOOPS: u8 = 1;
pub const NEAR: u8 = 2;
/// The most instructions in a row that only work on registers; one more is left to `step`. With
/// the one that ends the row and a branch's two fetches, `Times` still has them.
pub const MOST: u8 = COUNTS as u8 - 3;

/// More than any `Kind`: what `RUNS` has from here on leaves the flags alone.
pub const QUIET: usize = 128;
const _: () = assert!(Kind::ALL.len() <= QUIET);

/// Its instructions, and one past them that ends a row there.
pub type Ops = [Op; PAGE + 1];

pub struct Page {
    pub ops: Ops,
    /// How many instructions from each on only work on registers; none past its line's end.
    pub runs: [u8; PAGE + 1],
}

/// Code decoded so far. A copy of the console starts without.
pub struct Code {
    pub pages: Pages,
    pub words: Words,
    pub inner: Inner,
    pub times: Times,
    /// `times` for IWRAM, where every fetch takes a cycle.
    pub inner_times: Times,
    /// Room for the CPU's registers while the quick way runs.
    pub registers: Box<Registers>,
}

impl Default for Code {
    fn default() -> Self {
        Self {
            pages: Pages(Vec::new()),
            words: Words::new(),
            inner: Inner::default(),
            times: Times::new(),
            inner_times: Times::new(),
            registers: Box::new([0; 256]),
        }
    }
}

impl Clone for Code {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The cartridge's, decoded `CART_LINE` instructions at a time: one that is `End` is yet to be.
pub struct Pages(Vec<Option<Box<Page>>>);

impl Pages {
    /// Forgets the cartridge's code, which is about to be another.
    pub fn forget(&mut self) {
        self.0.clear();
    }

    /// The page with the instruction at `at`, which is decoded; `None` past the cartridge's end.
    #[inline(always)]
    pub fn get(&mut self, rom: &[u8], at: usize) -> Option<&Page> {
        let (page, i) = (at / (PAGE * 2), at / 2 % PAGE);
        if !matches!(self.0.get(page), Some(Some(page)) if page.ops[i].kind != Kind::End) {
            self.decode(rom, page, i / CART_LINE * CART_LINE)?;
        }
        self.0[page].as_deref()
    }

    #[cold]
    #[inline(never)]
    fn decode(&mut self, rom: &[u8], page: usize, first: usize) -> Option<()> {
        let from = page * PAGE * 2;
        if from >= rom.len() {
            return None;
        }
        if self.0.len() <= page {
            self.0.resize_with(page + 1, || None);
        }
        let half = |at: usize| -> Option<u16> {
            Some(u16::from_le_bytes(rom.get(at..at + 2)?.try_into().unwrap()))
        };
        let page = self.0[page].get_or_insert_with(Page::empty);
        for (i, op) in page.ops[first..first + CART_LINE].iter_mut().enumerate() {
            let at = from + (first + i) * 2;
            // The two fetched after it have to be there too; and the bus starts afresh at 128 KiB,
            // which the fetch from there is left to `step` for.
            if at >= CODE_FROM && at + 6 <= rom.len() && (at + 4) & 0x1_FFFF != 0 {
                *op = thumb(half(at).unwrap(), at, Some(rom));
            } else {
                op.kind = Kind::Step;
            }
        }
        page.settle_line(from, first..first + CART_LINE, true);
        Some(())
    }
}

/// IWRAM's Thumb code, a line at a time: one whose instructions are `End` is yet to be decoded.
#[derive(Default)]
pub struct Inner([Option<Box<Page>>; IWRAM_SIZE / (PAGE * 2)]);

impl Inner {
    /// The page with the instruction at `at`, whose line is decoded.
    #[inline(always)]
    pub fn get(&mut self, system: &mut System, at: usize) -> Option<&Page> {
        let page = self.0.get_mut(at / (PAGE * 2))?.get_or_insert_with(Page::empty);
        if page.ops[at / 2 % PAGE].kind == Kind::End {
            page.look(system, at / (LINE * 2));
        }
        Some(page)
    }

    /// Has line `line` decoded again before it runs.
    fn forget(&mut self, line: usize) {
        if let Some(page) = &mut self.0[line * LINE / PAGE] {
            page.ops[line * LINE % PAGE..][..LINE].fill(op(Kind::End, 0, 0, 0));
        }
    }
}

/// Has the lines of IWRAM decoded again that were written to.
#[inline(always)]
pub fn forget_changed(words: &mut Words, inner: &mut Inner, system: &mut System) {
    if system.code_changed {
        system.code_changed = false;
        for (line, state) in system.code_lines.iter_mut().enumerate() {
            if *state & CHANGED != 0 {
                *state &= !CHANGED;
                words.forget(line);
                inner.forget(line);
            }
        }
    }
}

impl Page {
    fn empty() -> Box<Self> {
        Box::new(Self {
            ops: [op(Kind::End, 0, 0, 0); PAGE + 1],
            runs: [0; PAGE + 1],
        })
    }

    /// Decodes line `line` of IWRAM, which is in this page.
    #[cold]
    #[inline(never)]
    fn look(&mut self, system: &mut System, line: usize) {
        let first = line * LINE % PAGE;
        for i in 0..LINE {
            let at = (line * LINE + i) * 2;
            let half = u16::from_le_bytes([system.iwram[at], system.iwram[at + 1]]);
            // Fetches run on past the end into another copy of IWRAM or out of it.
            self.ops[first + i] = if at + 6 <= IWRAM_SIZE {
                thumb(half, at, None)
            } else {
                op(Kind::Step, 0, 0, 0)
            };
        }
        self.settle_line((line * LINE - first) * 2, first..first + LINE, false);
        system.code_lines[line] |= KNOWN | NEAR_CODE;
        system.code_lines[(line + 1) % (IWRAM_SIZE / 64)] |= NEAR_CODE;
    }

    /// `settle` for a line, which may be known sooner or later than those around it.
    fn settle_line(&mut self, from: usize, line: Range<usize>, constant: bool) {
        let first = line.start;
        self.settle(from, line, constant);
        // The line before may run on into this one without having looked how far it goes.
        let start = &mut self.ops[first];
        if start.kind < Kind::FirstTimed {
            start.run = ENTER;
        }
    }

    /// Works out how the instructions `these`, which run on to nothing known, go together: `from`
    /// is where the page starts in its memory, and `constant` whether that never changes.
    fn settle(&mut self, from: usize, these: Range<usize>, constant: bool) {
        let Self { ops, runs } = self;
        let mut run = 0;
        for (op, runs) in ops[these.clone()].iter_mut().zip(&mut runs[these.clone()]).rev() {
            run = if op.kind < Kind::FirstTimed { run + 1 } else { 0 };
            if run > MOST {
                op.kind = Kind::Step;
                run = 0;
            }
            *runs = run;
        }
        for i in these.clone() {
            let op = &mut ops[i];
            op.run = RUNS[op.kind as usize];
            if op.kind < Kind::FirstTimed {
                continue;
            }
            op.c = if i + 1 < these.end { runs[i + 1] } else { 0 };
            if (Kind::Beq..=Kind::B).contains(&op.kind) {
                let into = (op.imm as usize).wrapping_sub(from) / 2;
                let known = these.contains(&into)
                    || constant && ops.get(into).is_some_and(|op| op.kind != Kind::End);
                let op = &mut ops[i];
                op.b = match runs.get(into) {
                    Some(run) if known => *run,
                    // Another line, which may change or isn't known yet.
                    Some(_) => MOST,
                    None => 0,
                };
                op.a = if into >= PAGE || into == i + 3 || (op.imm + 2) & 0x1_FFFF == 0 {
                    FAR
                } else if into < i && i - into <= LOOP_SPAN as usize / 2 {
                    LOOPS
                } else {
                    NEAR
                };
            }
        }
        // An instruction that is timed may be left to `step`, which needs all the flags. Those that
        // only work on registers go on to the next in any case.
        let (mut asked, mut then) = (NZ | C | V, Kind::End as usize);
        for op in ops[these].iter_mut().rev() {
            let mut at = op.kind as usize;
            if op.kind >= Kind::FirstTimed {
                (asked, then) = (NZ | C | V, at);
                continue;
            }
            let (asks, sets) = op.kind.flags();
            if sets != 0 && sets & asked == 0 {
                at += QUIET;
            }
            op.run = run_before(at, then);
            (asked, then) = (asked & !sets | asks, at);
        }
    }
}

/// A Thumb instruction, its registers and number where the kind has them. `c` of one that is timed
/// by itself is how many after it only work on registers, up to its line's end.
#[derive(Clone, Copy)]
pub struct Op {
    /// What runs it, by `kind`.
    pub run: Run,
    pub kind: Kind,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub imm: u32,
}

listed! {
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    // Only on registers, a cycle and the fetch each: `a` is what they write.
    /// a = b << imm, 1 to 31.
    Lsl,
    /// a = b >> imm, 1 to 32.
    Lsr,
    Asr,
    /// a = b, for N and Z.
    Movs,
    /// a = b + c.
    Add,
    Sub,
    /// a = b + imm.
    AddI,
    SubI,
    /// a = imm, for N and Z.
    MovI,
    CmpI,
    And,
    Eor,
    Adc,
    Sbc,
    Tst,
    Neg,
    Cmp,
    Cmn,
    Orr,
    Bic,
    Mvn,
    // With the flags left alone.
    /// a = a + b.
    AddHi,
    /// a = b.
    Mov,
    /// a = imm on from the start of the cartridge, as the code's addresses have it.
    Place,
    /// a = b + imm.
    Offset,

    // From here on each is timed by itself.
    FirstTimed,
    /// A shift of a by b, `imm` the kind of it.
    ShiftBy,
    Mul,
    /// a = the word `imm`, from the cartridge near the code.
    Literal,
    /// a = the word at `imm` in IWRAM, near the code there.
    Local,
    // Address b + register `imm`.
    StrR,
    StrhR,
    StrbR,
    LdrsbR,
    LdrR,
    LdrhR,
    LdrbR,
    LdrshR,
    // Address b + imm.
    Str,
    Strh,
    Strb,
    Ldr,
    Ldrh,
    Ldrb,
    /// Registers `imm` from or to the address b on, `a` of them besides r15.
    Push,
    Pop,
    /// And r15, after.
    PopPc,
    Stmia,
    Ldmia,
    // To `imm`, from the start of the cartridge; `b` is how many from there only work on registers.
    Beq,
    Bne,
    Bcs,
    Bcc,
    Bmi,
    Bpl,
    Bvs,
    Bvc,
    Bhi,
    Bls,
    Bge,
    Blt,
    Bgt,
    Ble,
    B,
    /// The second half of a BL, `imm` on from r14.
    Bl,
    /// To register b.
    Bx,
    MovPc,
    /// For `Cpu::step`.
    Step,
    /// Not decoded yet, or past the page's end.
    End,
}
}

/// Flags, as `Kind::flags` has them.
const NZ: u8 = 1;
const C: u8 = 2;
const V: u8 = 4;

impl Kind {
    /// The flags that one which only works on registers asks for, and those it sets.
    fn flags(self) -> (u8, u8) {
        match self {
            Kind::Lsl | Kind::Lsr | Kind::Asr => (0, NZ | C),
            Kind::Movs | Kind::MovI | Kind::And | Kind::Eor | Kind::Tst => (0, NZ),
            Kind::Orr | Kind::Bic | Kind::Mvn => (0, NZ),
            Kind::Adc | Kind::Sbc => (C, NZ | C | V),
            Kind::AddHi | Kind::Mov | Kind::Place | Kind::Offset => (0, 0),
            _ => (0, NZ | C | V),
        }
    }
}

fn op(kind: Kind, a: u8, b: u8, imm: u32) -> Op {
    Op { run: RUNS[kind as usize], kind, a, b, c: 0, imm }
}

/// The instruction `op` at `at` in the cartridge, which is `rom`, or else in IWRAM.
fn thumb(op: u16, at: usize, rom: Option<&[u8]>) -> Op {
    let low = |from: u32| (op >> from & 7) as u8;
    let make = self::op;
    let step = make(Kind::Step, 0, 0, 0);
    let byte = op as u32 & 0xFF;
    let count = byte.count_ones() as u8;
    // r15 as the instruction reads it, from the start of the cartridge.
    let r15 = at + 4;
    let goes = |kind: Kind, offset: u32| {
        let to = (r15 as u32).wrapping_add(offset);
        if to < 0x200_0000 { make(kind, 0, 0, to) } else { step }
    };
    let sixth = op as u32 >> 6 & 31;
    match op >> 11 {
        0b00000 if sixth == 0 => make(Kind::Movs, low(0), low(3), 0),
        0b00000 => make(Kind::Lsl, low(0), low(3), sixth),
        0b00001 => make(Kind::Lsr, low(0), low(3), if sixth == 0 { 32 } else { sixth }),
        0b00010 => make(Kind::Asr, low(0), low(3), if sixth == 0 { 32 } else { sixth }),
        0b00011 => {
            let kind = [Kind::Add, Kind::Sub, Kind::AddI, Kind::SubI][(op >> 9 & 3) as usize];
            Op { c: low(6), ..make(kind, low(0), low(3), low(6) as u32) }
        }
        0b00100 => make(Kind::MovI, low(8), 0, byte),
        0b00101 => make(Kind::CmpI, 0, low(8), byte),
        0b00110 => make(Kind::AddI, low(8), low(8), byte),
        0b00111 => make(Kind::SubI, low(8), low(8), byte),
        0b01000 if op & 1 << 10 == 0 => {
            let (a, b) = (low(0), low(3));
            match op >> 6 & 15 {
                0 => make(Kind::And, a, b, 0),
                1 => make(Kind::Eor, a, b, 0),
                2 => make(Kind::ShiftBy, a, b, 0),
                3 => make(Kind::ShiftBy, a, b, 1),
                4 => make(Kind::ShiftBy, a, b, 2),
                5 => make(Kind::Adc, a, b, 0),
                6 => make(Kind::Sbc, a, b, 0),
                7 => make(Kind::ShiftBy, a, b, 3),
                8 => make(Kind::Tst, a, b, 0),
                9 => make(Kind::Neg, a, b, 0),
                10 => make(Kind::Cmp, a, b, 0),
                11 => make(Kind::Cmn, a, b, 0),
                12 => make(Kind::Orr, a, b, 0),
                13 => make(Kind::Mul, a, b, 0),
                14 => make(Kind::Bic, a, b, 0),
                _ => make(Kind::Mvn, a, b, 0),
            }
        }
        0b01000 => {
            let (a, b) = ((op & 7 | op >> 4 & 8) as u8, (op >> 3 & 15) as u8);
            match op >> 8 & 3 {
                3 if b != 15 => make(Kind::Bx, 0, b, 0),
                2 if a == 15 && b != 15 => make(Kind::MovPc, 0, b, 0),
                2 if a != 15 && b == 15 => make(Kind::Place, a, 0, r15 as u32),
                _ if a == 15 || b == 15 => step,
                0 => make(Kind::AddHi, a, b, 0),
                1 => make(Kind::Cmp, a, b, 0),
                _ => make(Kind::Mov, a, b, 0),
            }
        }
        0b01001 => {
            let from = (r15 & !3) + byte as usize * 4;
            let Some(rom) = rom else {
                let inside = from + 4 <= IWRAM_SIZE;
                return if inside { make(Kind::Local, low(8), 0, from as u32) } else { step };
            };
            match rom.get(from..from + 4) {
                Some(word) => {
                    let word = u32::from_le_bytes(word.try_into().unwrap());
                    make(Kind::Literal, low(8), 0, word)
                }
                None => step,
            }
        }
        0b01010 | 0b01011 => {
            let kind = [
                Kind::StrR,
                Kind::StrhR,
                Kind::StrbR,
                Kind::LdrsbR,
                Kind::LdrR,
                Kind::LdrhR,
                Kind::LdrbR,
                Kind::LdrshR,
            ][(op >> 9 & 7) as usize];
            make(kind, low(0), low(3), low(6) as u32)
        }
        0b01100 => make(Kind::Str, low(0), low(3), sixth * 4),
        0b01101 => make(Kind::Ldr, low(0), low(3), sixth * 4),
        0b01110 => make(Kind::Strb, low(0), low(3), sixth),
        0b01111 => make(Kind::Ldrb, low(0), low(3), sixth),
        0b10000 => make(Kind::Strh, low(0), low(3), sixth * 2),
        0b10001 => make(Kind::Ldrh, low(0), low(3), sixth * 2),
        0b10010 => make(Kind::Str, low(8), 13, byte * 4),
        0b10011 => make(Kind::Ldr, low(8), 13, byte * 4),
        0b10100 => make(Kind::Place, low(8), 0, (r15 & !3) as u32 + byte * 4),
        0b10101 => make(Kind::Offset, low(8), 13, byte * 4),
        0b10110 | 0b10111 => match op >> 8 & 15 {
            0 => {
                let offset = (op as u32 & 0x7F) * 4;
                let offset = if op & 0x80 != 0 { offset.wrapping_neg() } else { offset };
                make(Kind::Offset, 13, 13, offset)
            }
            4 if byte != 0 => make(Kind::Push, count, 13, byte),
            5 => make(Kind::Push, count + 1, 13, byte | 1 << 14),
            0xC if byte != 0 => make(Kind::Pop, count, 13, byte),
            0xD => make(Kind::PopPc, count, 13, byte),
            _ => step,
        },
        0b11000 if byte != 0 => make(Kind::Stmia, count, low(8), byte),
        0b11001 if byte != 0 => make(Kind::Ldmia, count, low(8), byte),
        0b11010 | 0b11011 => {
            let kind = [
                Kind::Beq,
                Kind::Bne,
                Kind::Bcs,
                Kind::Bcc,
                Kind::Bmi,
                Kind::Bpl,
                Kind::Bvs,
                Kind::Bvc,
                Kind::Bhi,
                Kind::Bls,
                Kind::Bge,
                Kind::Blt,
                Kind::Bgt,
                Kind::Ble,
                Kind::B,
                Kind::Step,
            ][(op >> 8 & 15) as usize];
            goes(kind, ((op as i8 as i32) << 1) as u32)
        }
        0b11100 => goes(Kind::B, (((op as u32) << 21) as i32 >> 20) as u32),
        0b11110 => {
            let offset = (((op as u32) << 21) as i32 >> 9) as u32;
            make(Kind::Place, 14, 0, (r15 as u32).wrapping_add(offset))
        }
        0b11111 => make(Kind::Bl, 0, 0, (op as u32 & 0x7FF) << 1),
        _ => step,
    }
}
