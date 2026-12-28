//! Decoding of ARM code for the quick way.

use super::arm::{RUNS, Run, run_before};
use super::listed;
use crate::system::{BIOS_SIZE, IWRAM_SIZE};

/// An ARM instruction.
#[derive(Clone, Copy)]
pub struct Word {
    /// What runs it: by `kind`, and that of the next one too where they are run as a pair; but
    /// `Look` in a line that may have changed since it was decoded, and `Enter` or `EnterIf` for
    /// the first of a line.
    pub run: Run,
    /// What runs it once its condition passes, for `IfEq` and on and `WhenEq` and on, or for
    /// `Enter` once there is time.
    pub real: Run,
    pub kind: ArmKind,
    /// How many instructions after this one, to the end of the line, only work on registers.
    pub more: u8,
    pub d: u8,
    pub n: u8,
    pub m: u8,
    /// The register that shifts, or the one a multiply adds; or how many a list has.
    pub s: u8,
    /// How `m` is shifted: 0 to 3 as the instruction has it, `RRX` for that. For a transfer also
    /// `DOWN`, `POST` and `BACK`.
    pub shift: u8,
    pub amount: u8,
    /// The number in the instruction, or its registers.
    pub imm: u32,
}

/// Rotated right by one through the carry.
pub const RRX: u8 = 4;
/// A transfer's offset is taken away; is only added after; moves the base.
pub const DOWN: u8 = 8;
pub const POST: u8 = 16;
pub const BACK: u8 = 32;
/// A list that has the base it moves.
pub const ODD: u8 = 64;

macro_rules! kinds {
    ($($op:ident $imm:ident $reg:ident $shifted:ident $imms:ident $regs:ident $shifteds:ident,)*) => {
        listed! {
        #[derive(Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum ArmKind {
            // The sixteen operations with a number (its rotation's carry in `amount`: 0 or 1, 2
            // for none), a register and a shifted one, then the same setting the flags.
            $($imm, $reg, $shifted, $imms, $regs, $shifteds,)*
            /// d = r15 + imm.
            Place,
            // `real` on a condition, one of the above.
            IfEq,
            IfNe,
            IfCs,
            IfCc,
            IfMi,
            IfPl,
            IfVs,
            IfVc,
            IfHi,
            IfLs,
            IfGe,
            IfLt,
            IfGt,
            IfLe,
            /// The first of a line, if one of the above, on no condition and on one: `Word::kind`
            /// has which.
            Enter,
            EnterIf,

            // From here on each is timed by itself. First `real` on a condition, one of those below.
            WhenEq,
            WhenNe,
            WhenCs,
            WhenCc,
            WhenMi,
            WhenPl,
            WhenVs,
            WhenVc,
            WhenHi,
            WhenLs,
            WhenGe,
            WhenLt,
            WhenGt,
            WhenLe,
            /// An operation with its operand shifted by a register, `imm` the operation, and 16
            /// more where it sets the flags.
            By,
            Mul,
            Mla,
            Long,
            LdrPc,
            Ldr,
            Ldrb,
            Str,
            Strb,
            LdrR,
            LdrbR,
            StrR,
            StrbR,
            Ldrh,
            Ldrsb,
            Ldrsh,
            Strh,
            LdrhR,
            LdrsbR,
            LdrshR,
            StrhR,
            Ldm,
            Stm,
            // What those hand on where they aren't as most are; none is decoded as one.
            AnyLdm,
            AnyStm,
            B,
            // The same on a condition: a loop's end.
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
            Bl,
            // To where a register, a word loaded or the last of a list says.
            Jump,
            /// Back from an exception, to `n` less `imm`.
            Return,
            LdrJump,
            LdmJump,
            /// For `Cpu::step`.
            Step,
            /// Yet to be decoded.
            Look,
        }
        }
        const OPERATIONS: [[ArmKind; 6]; 16] = [
            $([ArmKind::$imm, ArmKind::$reg, ArmKind::$shifted, ArmKind::$imms, ArmKind::$regs, ArmKind::$shifteds],)*
        ];
    };
}

kinds! {
    And AndI AndR AndX AndIs AndRs AndXs,
    Eor EorI EorR EorX EorIs EorRs EorXs,
    Sub SubI SubR SubX SubIs SubRs SubXs,
    Rsb RsbI RsbR RsbX RsbIs RsbRs RsbXs,
    Add AddI AddR AddX AddIs AddRs AddXs,
    Adc AdcI AdcR AdcX AdcIs AdcRs AdcXs,
    Sbc SbcI SbcR SbcX SbcIs SbcRs SbcXs,
    Rsc RscI RscR RscX RscIs RscRs RscXs,
    Tst TstI TstR TstX TstIs TstRs TstXs,
    Teq TeqI TeqR TeqX TeqIs TeqRs TeqXs,
    Cmp CmpI CmpR CmpX CmpIs CmpRs CmpXs,
    Cmn CmnI CmnR CmnX CmnIs CmnRs CmnXs,
    Orr OrrI OrrR OrrX OrrIs OrrRs OrrXs,
    Mov MovI MovR MovX MovIs MovRs MovXs,
    Bic BicI BicR BicX BicIs BicRs BicXs,
    Mvn MvnI MvnR MvnX MvnIs MvnRs MvnXs,
}

/// The instructions in a line of code, 64 bytes.
pub const LINE: usize = 16;
/// The words of IWRAM.
pub const INNER: usize = IWRAM_SIZE / 4;
/// The places there are: IWRAM's words, the BIOS's, and none after those.
pub const WORDS: usize = INNER * 2;
const _: () = assert!(BIOS_SIZE <= IWRAM_SIZE);

/// IWRAM's code and the BIOS's, as it was when last looked at.
pub struct Words {
    pub words: Box<[Word; WORDS]>,
    raw: Box<[u32; WORDS]>,
}

impl Words {
    pub fn new() -> Self {
        let mut words = Self {
            words: Box::new([Word::of(0); WORDS]),
            raw: Box::new([0; WORDS]),
        };
        for line in 0..WORDS / LINE {
            words.forget(line);
        }
        words
    }

    /// Has line `line` decoded again before it runs.
    pub fn forget(&mut self, line: usize) {
        for word in &mut self.words[line * LINE..][..LINE] {
            word.run = RUNS[ArmKind::Look as usize];
        }
    }

    /// Decodes what has changed in line `line`, which is `memory`.
    #[cold]
    #[inline(never)]
    pub fn look(&mut self, line: usize, memory: &[u8]) {
        let from = line * LINE;
        let words = &mut self.words[from..][..LINE];
        let raw = &mut self.raw[from..][..LINE];
        for ((word, raw), now) in words.iter_mut().zip(raw).zip(memory.as_chunks::<4>().0) {
            let now = u32::from_le_bytes(*now);
            if *raw != now {
                *raw = now;
                *word = Word::of(now);
            }
        }
        let (mut more, mut then) = (0, None);
        for word in words.iter_mut().rev() {
            word.more = more;
            word.run = run_before(word.kind, then);
            more = if word.kind.lone() { more + 1 } else { 0 };
            then = Some(word.kind);
        }
        if words[0].kind.lone() {
            let on_a_condition = words[0].kind as u8 >= ArmKind::IfEq as u8;
            words[0].run = if on_a_condition {
                RUNS[ArmKind::EnterIf as usize]
            } else {
                words[0].real = words[0].run;
                RUNS[ArmKind::Enter as usize]
            };
        }
        // Fetches run on past the last line, into another copy of IWRAM or out of it, or of the
        // BIOS.
        if [INNER, INNER + BIOS_SIZE / 4].contains(&(from + LINE)) {
            for word in words {
                word.run = RUNS[ArmKind::Step as usize];
            }
        }
    }
}

impl ArmKind {
    /// Whether it only works on registers.
    #[inline(always)]
    pub fn lone(self) -> bool {
        self as u8 <= Self::EnterIf as u8
    }
}

impl Word {
    fn of(raw: u32) -> Self {
        let field = |at: u32| (raw >> at & 15) as u8;
        let mut word = Self {
            run: RUNS[ArmKind::Step as usize],
            real: RUNS[ArmKind::Step as usize],
            kind: ArmKind::Step,
            more: 0,
            d: field(12),
            n: field(16),
            m: field(0),
            s: field(8),
            shift: 0,
            amount: 0,
            imm: 0,
        };
        // Never, on this CPU; one that never runs is `step`'s too.
        let cond = raw >> 28;
        if cond == 15 {
            return word;
        }
        word.decode(raw);
        if cond != 14 && word.kind != ArmKind::Step {
            word.real = RUNS[word.kind as usize];
            let first = match word.kind {
                ArmKind::B => ArmKind::Beq,
                real if real.lone() => ArmKind::IfEq,
                _ => ArmKind::WhenEq,
            };
            word.kind = ArmKind::ALL[first as usize + cond as usize];
        }
        word
    }

    /// Takes how `m` is shifted by a number: false for not at all.
    fn shifted(&mut self, raw: u32) -> bool {
        let (kind, amount) = ((raw >> 5 & 3) as u8, (raw >> 7 & 31) as u8);
        (self.shift, self.amount) = match (kind, amount) {
            (0, 0) => return false,
            (1 | 2, 0) => (kind, 32),
            (3, 0) => (RRX, 0),
            _ => (kind, amount),
        };
        true
    }

    fn decode(&mut self, raw: u32) {
        let bit = |at: u32| raw >> at & 1 != 0;
        let offset = ((raw << 8) as i32 >> 6) as u32;
        match raw >> 25 & 7 {
            // BX; what is undefined beside it is `step`'s.
            0 if raw & 0x0FF0_00F0 == 0x0120_0010 => {
                if raw & 0x000F_FF00 == 0x000F_FF00 && self.m != 15 {
                    self.kind = ArmKind::Jump;
                }
            }
            0 if raw & 0x0FC0_00F0 == 0x0000_0090 => {
                // Of these, the registers' fields change places.
                let (d, a) = (self.n, self.d);
                (self.d, self.n) = (d, a);
                if [self.d, self.n, self.m, self.s].contains(&15) {
                    return;
                }
                self.imm = bit(20) as u32;
                self.kind = if bit(21) { ArmKind::Mla } else { ArmKind::Mul };
            }
            0 if raw & 0x0F80_00F0 == 0x0080_0090 => {
                if [self.d, self.n, self.m, self.s].contains(&15) {
                    return;
                }
                // Bit 0 sets the flags, bit 1 adds, bit 2 is signed.
                self.imm = raw >> 20 & 7;
                self.kind = ArmKind::Long;
            }
            0 if raw & 0x90 == 0x90 => self.halfword(raw),
            0 | 1 if raw & 0x0190_0000 == 0x0100_0000 => {} // PSR moves and swaps
            0 | 1 => self.operation(raw),
            2 | 3 => self.transfer(raw),
            4 => {
                let list = raw & 0xFFFF;
                let jumps = list & 1 << 15 != 0;
                // Of the user's registers, of nothing, or a store of r15.
                if bit(22) || list == 0 || jumps && !bit(20) || self.n == 15 {
                    return;
                }
                self.s = list.count_ones() as u8;
                let bytes = self.s as u32 * 4;
                self.imm = list;
                // What the base takes to the lowest address, a word at a time.
                let (before, up) = (bit(24), bit(23));
                self.amount = match (before, up) {
                    (false, true) => 0,
                    (true, true) => 1,
                    (true, false) => (bytes / 4) as u8,
                    (false, false) => (bytes / 4) as u8 - 1,
                };
                self.shift = if up { 0 } else { DOWN } | if bit(21) { BACK } else { 0 };
                if bit(21) && list >> self.n & 1 != 0 {
                    self.shift |= ODD;
                }
                self.kind = match (bit(20), jumps) {
                    (true, false) => ArmKind::Ldm,
                    (true, true) => ArmKind::LdmJump,
                    _ => ArmKind::Stm,
                };
            }
            5 => {
                self.imm = offset;
                self.kind = if bit(24) { ArmKind::Bl } else { ArmKind::B };
            }
            _ => {}
        }
    }

    fn operation(&mut self, raw: u32) {
        let operation = raw >> 21 & 15;
        let flags = raw >> 20 & 1 != 0;
        let lone = matches!(operation, 13 | 15);
        let by_number = raw >> 25 & 1 != 0;
        if self.d == 15 {
            // `mov pc, lr` and the like, which stays in ARM state.
            if raw & 0x0FFF_FFF0 == 0x01A0_F000 && self.m != 15 {
                self.kind = ArmKind::Jump;
            }
            // `subs pc, lr, #4` and `movs pc, lr`.
            if raw & 0x0FF0_F000 == 0x0250_F000 && self.n != 15 {
                self.imm = (raw & 0xFF).rotate_right((raw >> 8 & 15) * 2);
                self.kind = ArmKind::Return;
            } else if raw & 0x0FFF_FFF0 == 0x01B0_F000 && self.m != 15 {
                self.n = self.m;
                self.kind = ArmKind::Return;
            }
            return;
        }
        if by_number {
            let turn = (raw >> 8 & 15) * 2;
            self.imm = (raw & 0xFF).rotate_right(turn);
            self.amount = if turn == 0 { 2 } else { (self.imm >> 31) as u8 };
            if self.n == 15 && !lone {
                match (operation, flags) {
                    (4, false) => self.kind = ArmKind::Place,
                    (2, false) => {
                        self.imm = self.imm.wrapping_neg();
                        self.kind = ArmKind::Place;
                    }
                    _ => {}
                }
                return;
            }
            self.kind = OPERATIONS[operation as usize][flags as usize * 3];
            return;
        }
        // `mov lr, pc`, before a call by BX or a load.
        if raw & 0x0FFF_0FFF == 0x01A0_000F {
            self.kind = ArmKind::Place;
            return;
        }
        if self.m == 15 || self.n == 15 && !lone {
            return;
        }
        if raw & 0x10 != 0 {
            if self.s != 15 {
                self.shift = (raw >> 5 & 3) as u8;
                self.imm = operation | (flags as u32) << 4;
                self.kind = ArmKind::By;
            }
            return;
        }
        let shifted = self.shifted(raw);
        self.kind = OPERATIONS[operation as usize][flags as usize * 3 + 1 + shifted as usize];
    }

    /// How a transfer goes by its base.
    fn indexing(raw: u32) -> u8 {
        let bit = |at: u32| raw >> at & 1 != 0;
        let mut how = if bit(23) { 0 } else { DOWN };
        if !bit(24) {
            how |= POST | BACK;
        } else if bit(21) {
            how |= BACK;
        }
        how
    }

    fn transfer(&mut self, raw: u32) {
        let (loads, byte) = (raw >> 20 & 1 != 0, raw >> 22 & 1 != 0);
        let by_register = raw >> 25 & 1 != 0;
        let how = Self::indexing(raw);
        if self.d == 15 {
            if loads && !byte && !by_register && self.n != 15 {
                self.imm = raw & 0xFFF;
                if how & DOWN != 0 {
                    self.imm = self.imm.wrapping_neg();
                }
                self.shift = how;
                self.kind = ArmKind::LdrJump;
            }
            return;
        }
        if by_register && (raw & 0x10 != 0 || self.m == 15) {
            return;
        }
        if by_register {
            if self.n == 15 {
                return;
            }
            self.shifted(raw);
            self.shift |= how;
            self.kind = match (loads, byte) {
                (true, false) => ArmKind::LdrR,
                (true, true) => ArmKind::LdrbR,
                (false, false) => ArmKind::StrR,
                (false, true) => ArmKind::StrbR,
            };
            return;
        }
        self.imm = raw & 0xFFF;
        if how & DOWN != 0 {
            self.imm = self.imm.wrapping_neg();
        }
        self.shift = how;
        if self.n == 15 {
            if loads && !byte && how & BACK == 0 {
                self.kind = ArmKind::LdrPc;
            }
            return;
        }
        self.kind = match (loads, byte) {
            (true, false) => ArmKind::Ldr,
            (true, true) => ArmKind::Ldrb,
            (false, false) => ArmKind::Str,
            (false, true) => ArmKind::Strb,
        };
    }

    fn halfword(&mut self, raw: u32) {
        let how = Self::indexing(raw);
        let (loads, by_number) = (raw >> 20 & 1 != 0, raw >> 22 & 1 != 0);
        if self.d == 15 || self.n == 15 || !by_number && self.m == 15 {
            return;
        }
        let kinds = match (loads, raw >> 5 & 3) {
            (true, 1) => [ArmKind::LdrhR, ArmKind::Ldrh],
            (true, 2) => [ArmKind::LdrsbR, ArmKind::Ldrsb],
            (true, 3) => [ArmKind::LdrshR, ArmKind::Ldrsh],
            (false, 1) => [ArmKind::StrhR, ArmKind::Strh],
            // Swaps, and what a later CPU has.
            _ => return,
        };
        self.shift = how;
        self.amount = 0;
        if by_number {
            self.imm = raw >> 4 & 0xF0 | raw & 15;
            if how & DOWN != 0 {
                self.imm = self.imm.wrapping_neg();
            }
        }
        self.kind = kinds[by_number as usize];
    }
}
