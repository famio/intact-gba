//! What the ARM946E-S (ARMv5TE) has over the ARM7TDMI, as GBATEK and ARM's ARM9E-S Technical
//! Reference Manual describe it: its own instructions, and the waits for a register that comes
//! late out of the pipeline.

use super::{C, Cpu, Mode, N, Q, T, V, Z};
use crate::bus::{Access, Bus};

/// The low (0) or high (1) halfword of `value`, signed.
#[inline(always)]
fn half(value: u32, top: bool) -> i32 {
    (if top { value >> 16 } else { value }) as i16 as i32
}

// Where an ARM opcode names a register it needs at its start.
const RM: u8 = 1 << 0;
const RS: u8 = 1 << 1;
const RD: u8 = 1 << 2;
const RN: u8 = 1 << 3;

/// The registers an ARM instruction needs at its start, as places in the opcode, going by its
/// bits 27-20 and 7-4. What a store writes comes in time.
const fn arm_places(op: u32) -> u8 {
    match op >> 25 & 7 {
        0 if op & 0x0F00_00F0 == 0x90 => {
            // Multiplies: rd holds what MLA adds, and rd and rn the 64 bits UMLAL does.
            let acc = if op & 1 << 21 == 0 {
                0
            } else if op & 1 << 23 != 0 {
                RD | RN
            } else {
                RD
            };
            RM | RS | acc
        }
        0 if op & 0x90 == 0x90 => RN | if op & 1 << 22 == 0 { RM } else { 0 },
        0 if op & 0x0190_0090 == 0x0100_0080 => {
            // Halfword multiplies; SMULxy and SMULWy add nothing.
            let acc = match op >> 21 & 3 {
                0 => RD,
                1 if op & 0x20 == 0 => RD,
                2 => RD | RN,
                _ => 0,
            };
            RM | RS | acc
        }
        0 if op & 0x0190_0000 == 0x0100_0000 => RM | if op & 0x50 == 0x50 { RN } else { 0 },
        0 | 1 => {
            let first = if op >> 21 & 13 == 13 { 0 } else { RN };
            let second = if op & 1 << 25 != 0 {
                0
            } else {
                RM | if op & 0x10 != 0 { RS } else { 0 }
            };
            first | second
        }
        3 => RN | RM,
        2 | 4 => RN,
        7 if op & 0x0110_0010 == 0x10 => RD,
        _ => 0,
    }
}

/// `arm_places` by an opcode's bits 27-20 and 7-4.
static ARM_PLACES: [u8; 0x1000] = {
    let mut table = [0; 0x1000];
    let mut index = 0;
    while index < 0x1000 {
        table[index as usize] = arm_places((index >> 4) << 20 | (index & 15) << 4);
        index += 1;
    }
    table
};

/// Whether an ARM instruction needs one of the registers in `late` at its start.
#[inline(always)]
pub(super) fn arm_needs(op: u32, late: u32) -> bool {
    let places = ARM_PLACES[(op >> 16 & 0xFF0 | op >> 4 & 15) as usize];
    let needs = |place: u8, from: u32| places & place != 0 && late >> (op >> from & 15) & 1 != 0;
    needs(RN, 16) || needs(RM, 0) || needs(RS, 8) || needs(RD, 12)
}

// The same for a Thumb opcode: a register's three bits from bit 0, 3, 6 or 8 on, r13, r14, and
// the four bits of the instructions that reach all registers.
const LOW0: u8 = 1 << 0;
const LOW3: u8 = 1 << 1;
const LOW6: u8 = 1 << 2;
const LOW8: u8 = 1 << 3;
const SP: u8 = 1 << 4;
const LR: u8 = 1 << 5;
const HIGH3: u8 = 1 << 6;
const HIGH0: u8 = 1 << 7;

/// `arm_places` for a Thumb instruction, going by its bits 15-6.
const fn thumb_places(op: u32) -> u8 {
    match op >> 11 {
        0b00000..=0b00010 => LOW3,
        0b00011 => LOW3 | if op & 1 << 10 == 0 { LOW6 } else { 0 },
        0b00100 => 0,
        0b00101..=0b00111 => LOW8,
        0b01000 if op & 1 << 10 == 0 => match op >> 6 & 15 {
            9 | 15 => LOW3,
            _ => LOW0 | LOW3,
        },
        0b01000 => match op >> 8 & 3 {
            2 | 3 => HIGH3,
            _ => HIGH3 | HIGH0,
        },
        0b01010 | 0b01011 => LOW3 | LOW6,
        0b01100..=0b10001 => LOW3,
        0b10010 | 0b10011 | 0b10101 | 0b10110 | 0b10111 => SP,
        0b11000 | 0b11001 => LOW8,
        0b11101 | 0b11111 => LR,
        _ => 0,
    }
}

/// `thumb_places` by an opcode's bits 15-6.
static THUMB_PLACES: [u8; 0x400] = {
    let mut table = [0; 0x400];
    let mut index = 0;
    while index < 0x400 {
        table[index as usize] = thumb_places(index << 6);
        index += 1;
    }
    table
};

/// `arm_needs` for a Thumb instruction.
#[inline(always)]
pub(super) fn thumb_needs(op: u16, late: u32) -> bool {
    let op = op as u32;
    let places = THUMB_PLACES[(op >> 6) as usize];
    let needs = |place: u8, register: u32| places & place != 0 && late >> register & 1 != 0;
    needs(LOW3, op >> 3 & 7)
        || needs(LOW0, op & 7)
        || needs(LOW8, op >> 8 & 7)
        || needs(LOW6, op >> 6 & 7)
        || needs(HIGH3, op >> 3 & 15)
        || needs(HIGH0, op & 7 | op >> 4 & 8)
        || needs(SP, 13)
        || needs(LR, 14)
}

impl Cpu {
    /// Waits until the registers an instruction needs are there; `needs` tells whether it needs
    /// one of some.
    #[inline(always)]
    pub(super) fn wait_for(&mut self, bus: &mut impl Bus, needs: impl Fn(u32) -> bool) {
        let late = self.delayed;
        self.delayed = 0;
        if !needs(late | late >> 16) {
            self.delayed = late >> 16;
            return;
        }
        bus.idle();
        if needs(late >> 16) {
            bus.idle();
        }
    }

    #[inline(always)]
    fn saturate(&mut self, value: i64) -> i32 {
        let kept = value.clamp(i32::MIN as i64, i32::MAX as i64);
        if kept != value {
            self.cpsr |= Q;
        }
        kept as i32
    }

    /// The instructions ARMv5TE has among the PSR moves: BX, BLX, CLZ, QADD and its like, BKPT
    /// and the halfword multiplies.
    #[inline(always)]
    pub(super) fn arm_control_v5(&mut self, bus: &mut impl Bus, op: u32) {
        let (rn, rd) = ((op >> 16 & 15) as usize, (op >> 12 & 15) as usize);
        let rm = self.r[(op & 15) as usize];
        let kind = op >> 21 & 3;
        match op >> 4 & 15 {
            1 if kind == 1 => self.exchange(bus, rm, None),
            3 if kind == 1 => {
                let back = self.r[15].wrapping_sub(4);
                self.exchange(bus, rm, Some(back));
            }
            1 if kind == 3 => self.r[rd] = rm.leading_zeros(),
            5 => {
                let mut b = self.r[rn] as i32;
                if kind & 2 != 0 {
                    b = self.saturate(b as i64 * 2);
                }
                let sum = if kind & 1 != 0 {
                    rm as i32 as i64 - b as i64
                } else {
                    rm as i32 as i64 + b as i64
                };
                self.r[rd] = self.saturate(sum) as u32;
                self.delayed = 1 << rd;
            }
            7 if kind == 1 => self.breakpoint(bus),
            low if low & 9 == 8 => self.multiply_half(bus, op),
            _ => self.undefined(bus),
        }
    }

    /// SMLAxy, SMLAWy, SMULWy, SMLALxy and SMULxy.
    #[inline(always)]
    fn multiply_half(&mut self, bus: &mut impl Bus, op: u32) {
        let (rd, rn) = ((op >> 16 & 15) as usize, (op >> 12 & 15) as usize);
        let rm = self.r[(op & 15) as usize];
        let rs = half(self.r[(op >> 8 & 15) as usize], op & 0x40 != 0);
        let x = op & 0x20 != 0;
        let halves = half(rm, x).wrapping_mul(rs);
        let add = |cpu: &mut Self, product: i32| {
            let (sum, overflow) = product.overflowing_add(cpu.r[rn] as i32);
            if overflow {
                cpu.cpsr |= Q;
            }
            sum
        };
        let result = match op >> 21 & 3 {
            0 => add(self, halves),
            1 => {
                let wide = (rm as i32 as i64 * rs as i64 >> 16) as i32;
                if x { wide } else { add(self, wide) }
            }
            2 => {
                bus.idle();
                let acc = (self.r[rd] as u64) << 32 | self.r[rn] as u64;
                let sum = acc.wrapping_add(halves as i64 as u64);
                self.r[rn] = sum as u32;
                self.r[rd] = (sum >> 32) as u32;
                self.delayed = 1 << rd;
                return;
            }
            _ => halves,
        };
        self.r[rd] = result as u32;
        self.delayed = 1 << rd;
    }

    /// MUL and MLA, `result` being the product: 2 cycles, or 4 when they set flags.
    #[inline(always)]
    pub(super) fn arm_multiply_v5(&mut self, bus: &mut impl Bus, op: u32, mut result: u32) {
        if op & 1 << 21 != 0 {
            result = result.wrapping_add(self.r[(op >> 12 & 15) as usize]);
        }
        let rd = (op >> 16 & 15) as usize;
        bus.idle();
        if op & 1 << 20 != 0 {
            bus.idle();
            bus.idle();
            self.set_nz(result);
        } else {
            self.delayed = 1 << rd;
        }
        self.r[rd] = result;
    }

    /// UMULL, UMLAL, SMULL and SMLAL, `result` being the product: 3 cycles, or 5.
    #[inline(always)]
    pub(super) fn arm_multiply_long_v5(&mut self, bus: &mut impl Bus, op: u32, mut result: u64) {
        let (hi, lo) = ((op >> 16 & 15) as usize, (op >> 12 & 15) as usize);
        if op & 1 << 21 != 0 {
            result = result.wrapping_add((self.r[hi] as u64) << 32 | self.r[lo] as u64);
        }
        bus.idle();
        bus.idle();
        if op & 1 << 20 != 0 {
            bus.idle();
            bus.idle();
            self.set_flag(N, result >> 63 != 0);
            self.set_flag(Z, result == 0);
        } else {
            self.delayed = 1 << hi;
        }
        self.r[lo] = result as u32;
        self.r[hi] = (result >> 32) as u32;
    }

    /// LDRD and STRD. An odd first register is not defined; it is taken as undefined here.
    #[inline(always)]
    pub(super) fn arm_double(&mut self, bus: &mut impl Bus, op: u32) {
        let rd = (op >> 12 & 15) as usize;
        if rd & 1 != 0 {
            return self.undefined(bus);
        }
        let offset = if op & 1 << 22 != 0 {
            (op >> 4 & 0xF0) | (op & 15)
        } else {
            self.r[(op & 15) as usize]
        };
        let (addr, moved) = self.transfer_address(op, offset);
        let addr = addr & !7;
        self.fetch = Access::NONSEQ.code();
        if op & 0x20 != 0 {
            let pair = [self.r[rd], self.late(rd + 1)];
            bus.write32(addr, pair[0], Access::NONSEQ);
            bus.write32(addr | 4, pair[1], Access::SEQ);
            if self.write_back(op, moved) {
                self.flush(bus);
            }
            return;
        }
        let low = bus.read32(addr, Access::NONSEQ);
        let high = bus.read32(addr | 4, Access::SEQ);
        let branched = self.write_back(op, moved);
        self.r[rd] = low;
        self.r[rd + 1] = high;
        if rd == 14 {
            self.enter_loaded(bus);
        } else {
            self.delayed = 1 << (rd + 1);
            if branched {
                self.flush(bus);
            }
        }
    }

    /// An LDM or STM of nothing: the base steps as for all sixteen, and nothing is moved.
    #[cold]
    #[inline(never)]
    pub(super) fn arm_block_empty(&mut self, bus: &mut impl Bus, op: u32) {
        let rn = (op >> 16 & 15) as usize;
        bus.idle();
        if op & 1 << 21 != 0 {
            self.r[rn] = if op & 1 << 23 != 0 {
                self.r[rn].wrapping_add(0x40)
            } else {
                self.r[rn].wrapping_sub(0x40)
            };
            if rn == 15 {
                self.flush(bus);
            }
        }
    }

    /// MRC and MCR; only coprocessor 15 is there, and not for user mode.
    #[inline(never)]
    pub(super) fn arm_coprocessor(&mut self, bus: &mut impl Bus, op: u32) {
        if op >> 8 & 15 != 15 || self.mode() == Mode::User as u32 {
            return self.undefined(bus);
        }
        let rd = (op >> 12 & 15) as usize;
        if op & 1 << 20 == 0 {
            if !bus.write_cp15(op, self.late(rd)) {
                self.undefined(bus);
            }
            return;
        }
        match bus.read_cp15(op) {
            None => self.undefined(bus),
            Some(value) if rd == 15 => {
                self.cpsr = self.cpsr & !(N | Z | C | V) | value & (N | Z | C | V);
            }
            Some(value) => {
                self.r[rd] = value;
                self.delayed = 1 << rd;
            }
        }
    }

    /// The instructions with condition 1111b: BLX to an address, and PLD, which does nothing
    /// here.
    #[inline(never)]
    pub(super) fn unconditional(&mut self, bus: &mut impl Bus, op: u32) {
        match op >> 25 & 7 {
            5 => {
                let offset = ((op << 8) as i32 >> 6) as u32 | op >> 23 & 2;
                let target = self.r[15].wrapping_add(offset);
                let back = self.r[15].wrapping_sub(4);
                self.exchange(bus, target | 1, Some(back));
            }
            2 | 3 if op & 0x0D70_F000 == 0x0550_F000 => {}
            _ => self.undefined(bus),
        }
    }

    /// Branches to `target`, its bit 0 telling the state to go on in, with r14 set to `back`.
    #[inline(always)]
    pub(super) fn exchange(&mut self, bus: &mut impl Bus, target: u32, back: Option<u32>) {
        if let Some(back) = back {
            self.r[14] = back;
        }
        self.set_flag(T, target & 1 != 0);
        self.r[15] = target & !1;
        self.flush(bus);
    }

    #[inline(never)]
    pub(super) fn breakpoint(&mut self, bus: &mut impl Bus) {
        // r14 is the address of the BKPT plus 4 in either state.
        let lr = if self.thumb() {
            self.r[15]
        } else {
            self.r[15].wrapping_sub(4)
        };
        self.exception(bus, Mode::Abort, 0x0C, lr);
    }
}
