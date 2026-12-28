use super::multiply::{self, Flavor};
use super::{C, Cpu, N, T, V, Z, shift};
use crate::bus::{Access, Bus};

impl Cpu {
    #[inline(always)]
    pub(super) fn arm_execute(&mut self, bus: &mut impl Bus, op: u32) {
        match op >> 25 & 7 {
            0 if bus.v5() && op & 0x0190_0000 == 0x0100_0000 && op & 0xF0 != 0 && op & 0xF0 != 0x90
                && op & 0x90 != 0x90 =>
            {
                self.arm_control_v5(bus, op)
            }
            0 if op & 0x0FFF_FFF0 == 0x012F_FF10 => self.arm_bx(bus, op),
            0 if op & 0x0FC0_00F0 == 0x0000_0090 => self.arm_multiply(bus, op),
            0 if op & 0x0F80_00F0 == 0x0080_0090 => self.arm_multiply_long(bus, op),
            0 if op & 0x0FB0_0FF0 == 0x0100_0090 => self.arm_swap(bus, op),
            0 if bus.v5() && op & 0x0010_00D0 == 0xD0 => self.arm_double(bus, op),
            0 if op & 0x90 == 0x90 => self.arm_halfword(bus, op),
            0 | 1 if op & 0x0190_0000 == 0x0100_0000 => self.arm_psr(bus, op),
            0 | 1 => self.arm_data(bus, op),
            3 if op & 0x10 != 0 => self.undefined(bus),
            2 | 3 => self.arm_single(bus, op),
            4 => self.arm_block(bus, op),
            5 => self.arm_branch(bus, op),
            7 if op & 0x0100_0000 != 0 => self.swi(bus, op & 0xFF_FFFF),
            7 if bus.v5() && op & 0x10 != 0 => self.arm_coprocessor(bus, op),
            7 if op & 0xF10 == 0xE10 => self.debug_channel(bus, op),
            _ => self.undefined(bus),
        }
    }

    #[inline(always)]
    fn arm_branch(&mut self, bus: &mut impl Bus, op: u32) {
        let offset = ((op << 8) as i32 >> 6) as u32;
        if op & 1 << 24 != 0 {
            self.r[14] = self.r[15].wrapping_sub(4);
        }
        self.r[15] = self.r[15].wrapping_add(offset);
        self.flush_arm(bus);
    }

    /// MRC and MCR of coprocessor 14, the ARM7TDMI's debugger channel, which is there without a
    /// debugger too (arm7wrestler, on a DS). What it reads as is from ARM's manual.
    #[inline(never)]
    fn debug_channel(&mut self, bus: &mut impl Bus, op: u32) {
        self.idle(bus);
        if op & 1 << 20 == 0 {
            return;
        }
        self.idle(bus);
        let value = if op >> 16 & 15 == 0 { 0x1000_0000 } else { 0 };
        let rd = (op >> 12 & 15) as usize;
        if rd == 15 {
            self.cpsr = self.cpsr & !(N | Z | C | V) | value & (N | Z | C | V);
        } else {
            self.r[rd] = value;
        }
    }

    #[inline(always)]
    fn arm_bx(&mut self, bus: &mut impl Bus, op: u32) {
        let target = self.r[(op & 15) as usize];
        let thumb = target & 1 != 0;
        self.set_flag(T, thumb);
        self.r[15] = if thumb { target & !1 } else { target };
        self.flush(bus);
    }

    #[inline(always)]
    fn arm_psr(&mut self, bus: &mut impl Bus, op: u32) {
        if op & 0x0200_0090 == 0x10 {
            // Where the ARMv5 has CLZ and the like. The ARM7TDMI knows those with bit 7 clear for
            // undefined, but not the rest (arm7wrestler, on a DS).
            return self.undefined(bus);
        }
        let spsr = op & 1 << 22 != 0;
        if bus.v5() {
            // MRS takes 2 cycles; MSR 3, or 1 where it only writes the flags.
            let extra = match op >> 16 & 0x27 {
                field if field & 0x20 == 0 => 1,
                0x20 => 0,
                _ => 2,
            };
            for _ in 0..extra {
                bus.idle();
            }
        }
        if op & 1 << 21 == 0 {
            let rd = (op >> 12 & 15) as usize;
            self.r[rd] = if spsr { self.spsr() } else { self.cpsr };
            if rd == 15 {
                self.keep(bus);
            }
            return;
        }
        let value = if op & 1 << 25 != 0 {
            (op & 0xFF).rotate_right((op >> 8 & 15) * 2)
        } else {
            self.r[(op & 15) as usize]
        };
        let mut mask = 0;
        for (bit, field) in [(19, 0xFF00_0000), (18, 0xFF_0000), (17, 0xFF00), (16, 0xFF)] {
            if op & 1 << bit != 0 {
                mask |= field;
            }
        }
        if spsr {
            if let Some(i) = self.spsr_index() {
                self.spsr[i] = (self.spsr[i] & !mask) | (value & mask);
            }
        } else {
            if self.mode() == 0x10 {
                mask &= 0xFF00_0000;
            }
            // Bit 4 of the mode is always set.
            let was = self.cpsr;
            self.set_cpsr((self.cpsr & !mask) | (value & mask) | 0x10);
            if (was ^ self.cpsr) & T != 0 {
                self.keep(bus);
            }
        }
    }

    #[inline(always)]
    fn arm_data(&mut self, bus: &mut impl Bus, op: u32) {
        let opcode = op >> 21 & 15;
        let flags = op & 1 << 20 != 0;
        let rn = (op >> 16 & 15) as usize;
        let rd = (op >> 12 & 15) as usize;
        let carry = self.carry();
        let (a, (b, shifter_carry)) = if op & 1 << 25 != 0 {
            let rotate = (op >> 8 & 15) * 2;
            let value = (op & 0xFF).rotate_right(rotate);
            let out = if rotate == 0 {
                carry
            } else {
                value & 1 << 31 != 0
            };
            (self.r[rn], (value, out))
        } else if op & 0x10 != 0 {
            self.idle(bus);
            // The extra cycle lets r15 run one more instruction ahead, after rs is read.
            let reg = |n: usize| self.late(n);
            let amount = self.r[(op >> 8 & 15) as usize] & 0xFF;
            let value = reg((op & 15) as usize);
            (reg(rn), shift(op >> 5 & 3, value, amount, carry, false))
        } else {
            let value = self.r[(op & 15) as usize];
            (
                self.r[rn],
                shift(op >> 5 & 3, value, op >> 7 & 31, carry, true),
            )
        };
        let logical = |cpu: &mut Self, result: u32| {
            if flags {
                cpu.set_nz(result);
                cpu.set_flag(C, shifter_carry);
            }
            result
        };
        let result = match opcode {
            0 | 8 => logical(self, a & b),
            1 | 9 => logical(self, a ^ b),
            2 | 10 => self.sub(a, b, true, flags),
            3 => self.sub(b, a, true, flags),
            4 | 11 => self.add(a, b, false, flags),
            5 => self.add(a, b, carry, flags),
            6 => self.sub(a, b, carry, flags),
            7 => self.sub(b, a, carry, flags),
            12 => logical(self, a | b),
            13 => logical(self, b),
            14 => logical(self, a & !b),
            _ => logical(self, !b),
        };
        let writes = !(8..=11).contains(&opcode);
        if rd == 15 {
            self.arm_data_pc(bus, flags, writes, result);
        } else if writes {
            self.r[rd] = result;
        }
    }

    /// The end of a data processing instruction with r15 as its destination, kept out of
    /// the line so the usual case saves no registers.
    #[cold]
    #[inline(never)]
    fn arm_data_pc(&mut self, bus: &mut impl Bus, flags: bool, writes: bool, result: u32) {
        // A test with r15 as its destination is just a test on ARMv5.
        if flags && (writes || !bus.v5()) {
            let spsr = self.spsr();
            let was = self.cpsr;
            self.set_cpsr(spsr);
            if !writes && (was ^ self.cpsr) & T != 0 {
                self.keep(bus);
            }
        }
        if writes {
            self.r[15] = result;
            self.flush(bus);
        }
    }

    #[inline(always)]
    fn arm_multiply(&mut self, bus: &mut impl Bus, op: u32) {
        let rs = self.late((op >> 8 & 15) as usize);
        let rm = self.late((op & 15) as usize);
        let mut result = rm.wrapping_mul(rs);
        if bus.v5() {
            return self.arm_multiply_v5(bus, op, result);
        }
        for _ in 0..Self::multiply_cycles(rs, true) {
            self.idle(bus);
        }
        let mut acc = 0;
        if op & 1 << 21 != 0 {
            self.idle(bus);
            acc = self.late((op >> 12 & 15) as usize);
            result = result.wrapping_add(acc);
        }
        if op & 1 << 20 != 0 {
            self.set_nz(result);
            self.set_flag(C, multiply::carry(Flavor::Short, rm, rs, acc as u64));
        }
        let rd = (op >> 16 & 15) as usize;
        self.r[rd] = result;
        if rd == 15 {
            self.flush(bus);
        }
    }

    #[inline(always)]
    fn arm_multiply_long(&mut self, bus: &mut impl Bus, op: u32) {
        let hi = (op >> 16 & 15) as usize;
        let lo = (op >> 12 & 15) as usize;
        let rs = self.late((op >> 8 & 15) as usize);
        let rm = self.late((op & 15) as usize);
        let signed = op & 1 << 22 != 0;
        let mut result = if signed {
            (rm as i32 as i64).wrapping_mul(rs as i32 as i64) as u64
        } else {
            rm as u64 * rs as u64
        };
        if bus.v5() {
            return self.arm_multiply_long_v5(bus, op, result);
        }
        for _ in 0..=Self::multiply_cycles(rs, signed) {
            self.idle(bus);
        }
        let mut acc = 0;
        if op & 1 << 21 != 0 {
            self.idle(bus);
            acc = (self.late(hi) as u64) << 32 | self.late(lo) as u64;
            result = result.wrapping_add(acc);
        }
        if op & 1 << 20 != 0 {
            self.set_flag(super::N, result >> 63 != 0);
            self.set_flag(super::Z, result == 0);
            let flavor = if signed {
                Flavor::LongSigned
            } else {
                Flavor::LongUnsigned
            };
            self.set_flag(C, multiply::carry(flavor, rm, rs, acc));
        }
        self.r[lo] = result as u32;
        self.r[hi] = (result >> 32) as u32;
        if lo == 15 || hi == 15 {
            self.flush(bus);
        }
    }

    #[inline(always)]
    fn arm_swap(&mut self, bus: &mut impl Bus, op: u32) {
        let addr = self.late((op >> 16 & 15) as usize);
        let rd = (op >> 12 & 15) as usize;
        let value = self.late((op & 15) as usize);
        let loaded = if op & 1 << 22 != 0 {
            let loaded = bus.read8(addr, Access::NONSEQ) as u32;
            bus.write8(addr, value as u8, Access::LOCK);
            loaded
        } else {
            let loaded = bus
                .read32(addr, Access::NONSEQ)
                .rotate_right((addr & 3) * 8);
            bus.write32(addr, value, Access::LOCK);
            loaded
        };
        self.load_idle(bus);
        self.comes_late(bus, rd, if op & 1 << 22 != 0 { 1 } else { 4 });
        self.r[rd] = loaded;
        if rd == 15 {
            self.flush(bus);
        }
    }

    // The address an LDR, STR or their halfword forms use, and what the base becomes.
    #[inline(always)]
    pub(super) fn transfer_address(&self, op: u32, offset: u32) -> (u32, u32) {
        let base = self.r[(op >> 16 & 15) as usize];
        let moved = if op & 1 << 23 != 0 {
            base.wrapping_add(offset)
        } else {
            base.wrapping_sub(offset)
        };
        if op & 1 << 24 != 0 {
            (moved, moved)
        } else {
            (base, moved)
        }
    }

    /// Moves the base, true when that branches.
    #[inline(always)]
    pub(super) fn write_back(&mut self, op: u32, value: u32) -> bool {
        let rn = (op >> 16 & 15) as usize;
        if op & 1 << 24 == 0 || op & 1 << 21 != 0 {
            // r15 has moved on a word by the time the base is written.
            self.r[rn] = if rn == 15 {
                value.wrapping_add(4)
            } else {
                value
            };
            return rn == 15;
        }
        false
    }

    /// Work RAM with nothing in the way, and neither the base nor the register r15: done here
    /// with the clock run on once, before the usual way. (Kept inline: a tail call to the
    /// usual way out of line was 20% slower on Apple's cores.)
    #[inline(always)]
    fn arm_halfword(&mut self, bus: &mut impl Bus, op: u32) {
        let (rd, rn) = ((op >> 12 & 15) as usize, (op >> 16 & 15) as usize);
        if rd != 15 && rn != 15 {
            let offset = if op & 1 << 22 != 0 {
                (op >> 4 & 0xF0) | (op & 15)
            } else {
                self.r[(op & 15) as usize]
            };
            let (mut addr, moved) = self.transfer_address(op, offset);
            if bus.v5() && op >> 5 & 3 != 2 {
                addr &= !1;
            }
            if op & 1 << 20 != 0 {
                let size = if op >> 5 & 3 == 2 { 1 } else { 2 };
                if let Some(raw) = bus.quick_read(addr, size, 1) {
                    let value = match op >> 5 & 3 {
                        1 => raw.rotate_right((addr & 1) * 8),
                        2 => raw as i8 as u32,
                        _ if addr & 1 != 0 => (raw >> 8) as i8 as u32,
                        _ => raw as u16 as i16 as u32,
                    };
                    self.write_back(op, moved);
                    self.r[rd] = value;
                    self.comes_late(bus, rd, size);
                    self.fetch = Access::NONSEQ.code();
                    return;
                }
            } else if bus.quick_write(addr, 2, self.r[rd]) {
                self.write_back(op, moved);
                self.fetch = Access::NONSEQ.code();
                return;
            }
        }
        self.arm_halfword_slow(bus, op);
    }

    #[inline(always)]
    fn arm_halfword_slow(&mut self, bus: &mut impl Bus, op: u32) {
        let offset = if op & 1 << 22 != 0 {
            (op >> 4 & 0xF0) | (op & 15)
        } else {
            self.r[(op & 15) as usize]
        };
        let (mut addr, moved) = self.transfer_address(op, offset);
        if bus.v5() && op >> 5 & 3 != 2 {
            addr &= !1;
        }
        let rd = (op >> 12 & 15) as usize;
        self.fetch = Access::NONSEQ.code();
        if op & 1 << 20 != 0 {
            let value = match op >> 5 & 3 {
                1 => (bus.read16(addr, Access::NONSEQ) as u32).rotate_right((addr & 1) * 8),
                2 => bus.read8(addr, Access::NONSEQ) as i8 as u32,
                _ if addr & 1 != 0 => (bus.read16(addr, Access::NONSEQ) >> 8) as i8 as u32,
                _ => bus.read16(addr, Access::NONSEQ) as i16 as u32,
            };
            self.load_idle(bus);
            let branched = self.write_back(op, moved);
            self.r[rd] = value;
            self.comes_late(bus, rd, 2);
            if rd == 15 || branched {
                self.flush(bus);
            }
        } else {
            let value = self.late(rd);
            bus.write16(addr, value as u16, Access::NONSEQ);
            if self.write_back(op, moved) {
                self.flush(bus);
            }
        }
    }

    /// As `arm_halfword`, work RAM the quick way.
    #[inline(always)]
    fn arm_single(&mut self, bus: &mut impl Bus, op: u32) {
        let (rd, rn) = ((op >> 12 & 15) as usize, (op >> 16 & 15) as usize);
        if rd != 15 && rn != 15 {
            let offset = if op & 1 << 25 != 0 {
                let value = self.r[(op & 15) as usize];
                shift(op >> 5 & 3, value, op >> 7 & 31, self.carry(), true).0
            } else {
                op & 0xFFF
            };
            let (addr, moved) = self.transfer_address(op, offset);
            let size = if op & 1 << 22 != 0 { 1 } else { 4 };
            if op & 1 << 20 != 0 {
                if let Some(raw) = bus.quick_read(addr, size, 1) {
                    self.write_back(op, moved);
                    self.r[rd] = raw.rotate_right((addr & (size - 1)) * 8);
                    self.comes_late(bus, rd, size);
                    self.fetch = Access::NONSEQ.code();
                    return;
                }
            } else if bus.quick_write(addr, size, self.r[rd]) {
                self.write_back(op, moved);
                self.fetch = Access::NONSEQ.code();
                return;
            }
        }
        self.arm_single_slow(bus, op);
    }

    #[inline(always)]
    fn arm_single_slow(&mut self, bus: &mut impl Bus, op: u32) {
        let offset = if op & 1 << 25 != 0 {
            let value = self.r[(op & 15) as usize];
            shift(op >> 5 & 3, value, op >> 7 & 31, self.carry(), true).0
        } else {
            op & 0xFFF
        };
        let (addr, moved) = self.transfer_address(op, offset);
        let rd = (op >> 12 & 15) as usize;
        let byte = op & 1 << 22 != 0;
        self.fetch = Access::NONSEQ.code();
        if op & 1 << 20 != 0 {
            let value = if byte {
                bus.read8(addr, Access::NONSEQ) as u32
            } else {
                bus.read32(addr, Access::NONSEQ)
                    .rotate_right((addr & 3) * 8)
            };
            let branched = self.write_back(op, moved);
            // A base written to r15 branches at once, without the internal cycle.
            if !branched || rd == 15 {
                self.load_idle(bus);
            }
            self.r[rd] = value;
            if rd == 15 {
                self.enter_loaded(bus);
            } else if branched {
                self.flush(bus);
            } else {
                self.comes_late(bus, rd, if byte { 1 } else { 4 });
            }
        } else {
            let value = self.late(rd);
            if byte {
                bus.write8(addr, value as u8, Access::NONSEQ);
            } else {
                bus.write32(addr, value, Access::NONSEQ);
            }
            if self.write_back(op, moved) {
                self.flush(bus);
            }
        }
    }

    // A transfer of the user registers writes back to the user mode's base too.
    #[inline(always)]
    fn set_base(&mut self, rn: usize, value: u32, user: bool) {
        if user {
            self.set_user_reg(rn, value);
        } else {
            self.r[rn] = value;
        }
    }

    #[inline(always)]
    fn arm_block(&mut self, bus: &mut impl Bus, op: u32) {
        let rn = (op >> 16 & 15) as usize;
        let mut list = op & 0xFFFF;
        let base = self.r[rn];
        if list == 0 && bus.v5() {
            return self.arm_block_empty(bus, op);
        }
        // An empty list moves r15 alone, but the base steps as for all sixteen.
        let bytes = if list == 0 {
            list = 1 << 15;
            0x40
        } else {
            list.count_ones() * 4
        };
        let up = op & 1 << 23 != 0;
        let before = op & 1 << 24 != 0;
        let (lowest, moved) = if up {
            (base, base.wrapping_add(bytes))
        } else {
            (base.wrapping_sub(bytes), base.wrapping_sub(bytes))
        };
        let mut addr = if before == up {
            lowest.wrapping_add(4)
        } else {
            lowest
        };
        let user = op & 1 << 22 != 0 && (op & 1 << 20 == 0 || list & 1 << 15 == 0);
        let write_back = op & 1 << 21 != 0;
        let mut access = Access::NONSEQ;
        self.fetch = Access::NONSEQ.code();
        if op & 1 << 20 != 0 {
            if write_back {
                self.set_base(rn, moved, user && !bus.v5());
            }
            bus.loading_many();
            let v5 = bus.v5();
            let mut left = list;
            // Where nothing else can happen on the way, the time is taken at once.
            let quick = if user || list & 1 << 15 != 0 {
                None
            } else {
                bus.quick_words(addr, list.count_ones(), !v5 as u64, false)
            };
            let idles = quick.is_none();
            if let Some((memory, mask)) = quick {
                while left != 0 {
                    let n = left.trailing_zeros() as usize;
                    left &= left - 1;
                    let at = addr as usize & mask & !3;
                    self.r[n] = u32::from_le_bytes(memory[at..at + 4].try_into().unwrap());
                    addr = addr.wrapping_add(4);
                }
            }
            while left != 0 {
                let n = left.trailing_zeros() as usize;
                left &= left - 1;
                let value = bus.read32(addr, access);
                if user {
                    self.set_user_reg(n, value);
                } else {
                    self.r[n] = value;
                }
                access = Access::SEQ;
                addr = addr.wrapping_add(4);
            }
            if bus.v5() {
                // The base is moved after all, unless it was loaded last of several.
                if write_back && list >> rn & 1 != 0 && (list >> rn > 1 || list == 1 << rn) {
                    self.r[rn] = moved;
                }
                self.delayed = (1 << (31 - list.leading_zeros())) & 0x7FFF;
            } else if idles {
                self.idle(bus);
            }
            if list & 1 << 15 != 0 {
                if op & 1 << 22 != 0 {
                    let spsr = self.spsr();
                    self.set_cpsr(spsr);
                    if bus.v5() {
                        bus.idle();
                        bus.idle();
                    }
                    self.flush(bus);
                } else {
                    self.enter_loaded(bus);
                }
            } else if write_back && rn == 15 {
                self.flush(bus);
            }
        } else {
            let first = list.trailing_zeros() as usize;
            let mut left = list;
            let v5 = bus.v5();
            if !user
                && list & 1 << 15 == 0
                && rn != 15
                && let Some((memory, mask)) = bus.quick_words(addr, list.count_ones(), 0, true)
            {
                while left != 0 {
                    let n = left.trailing_zeros() as usize;
                    left &= left - 1;
                    let at = addr as usize & mask & !3;
                    memory[at..at + 4].copy_from_slice(&self.r[n].to_le_bytes());
                    if n == first && write_back && !v5 {
                        self.r[rn] = moved;
                    }
                    addr = addr.wrapping_add(4);
                }
            }
            while left != 0 {
                let n = left.trailing_zeros() as usize;
                left &= left - 1;
                let value = match n {
                    15 if write_back && rn == 15 && n != first => self.r[15],
                    15 => self.r[15].wrapping_add(4),
                    _ if user => self.user_reg(n),
                    _ => self.r[n],
                };
                bus.write32(addr, value, access);
                if n == first && write_back && !bus.v5() {
                    self.set_base(rn, moved, user);
                }
                access = Access::SEQ;
                addr = addr.wrapping_add(4);
            }
            if write_back && bus.v5() {
                self.r[rn] = moved;
            }
            if write_back && rn == 15 {
                self.flush(bus);
            }
        }
    }
}
