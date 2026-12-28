use super::multiply::{self, Flavor};
use super::{C, Cpu, T, shift};
use crate::bus::{Access, Bus};

fn low(op: u16, at: u32) -> usize {
    (op >> at & 7) as usize
}

impl Cpu {
    #[inline(always)]
    pub(super) fn thumb_execute(&mut self, bus: &mut impl Bus, op: u16) {
        match op >> 11 {
            0b00011 => self.thumb_add_sub(op),
            0b00000..=0b00010 => {
                let (value, carry) = shift(
                    (op >> 11) as u32,
                    self.r[low(op, 3)],
                    (op >> 6 & 31) as u32,
                    self.carry(),
                    true,
                );
                self.set_nz(value);
                self.set_flag(C, carry);
                self.r[low(op, 0)] = value;
            }
            0b00100..=0b00111 => self.thumb_immediate(op),
            0b01000 if op & 1 << 10 == 0 => self.thumb_alu(bus, op),
            0b01000 => self.thumb_high(bus, op),
            0b01001 => {
                let addr = (self.r[15] & !2).wrapping_add((op as u32 & 0xFF) << 2);
                self.thumb_load(bus, low(op, 8), addr, 4, false);
            }
            0b01010 | 0b01011 => {
                let addr = self.r[low(op, 3)].wrapping_add(self.r[low(op, 6)]);
                let rd = low(op, 0);
                match op >> 9 & 7 {
                    0 => self.thumb_store(bus, rd, addr, 4),
                    1 => self.thumb_store(bus, rd, addr, 2),
                    2 => self.thumb_store(bus, rd, addr, 1),
                    3 => self.thumb_load(bus, rd, addr, 1, true),
                    4 => self.thumb_load(bus, rd, addr, 4, false),
                    5 => self.thumb_load(bus, rd, addr, 2, false),
                    6 => self.thumb_load(bus, rd, addr, 1, false),
                    _ => self.thumb_load(bus, rd, addr, 2, true),
                }
            }
            0b01100..=0b01111 => {
                let size = if op & 1 << 12 != 0 { 1 } else { 4 };
                let addr = self.r[low(op, 3)].wrapping_add((op as u32 >> 6 & 31) * size);
                if op & 1 << 11 != 0 {
                    self.thumb_load(bus, low(op, 0), addr, size, false);
                } else {
                    self.thumb_store(bus, low(op, 0), addr, size);
                }
            }
            0b10000 | 0b10001 => {
                let addr = self.r[low(op, 3)].wrapping_add((op as u32 >> 6 & 31) * 2);
                if op & 1 << 11 != 0 {
                    self.thumb_load(bus, low(op, 0), addr, 2, false);
                } else {
                    self.thumb_store(bus, low(op, 0), addr, 2);
                }
            }
            0b10010 | 0b10011 => {
                let addr = self.r[13].wrapping_add((op as u32 & 0xFF) << 2);
                if op & 1 << 11 != 0 {
                    self.thumb_load(bus, low(op, 8), addr, 4, false);
                } else {
                    self.thumb_store(bus, low(op, 8), addr, 4);
                }
            }
            0b10100 | 0b10101 => {
                let base = if op & 1 << 11 != 0 {
                    self.r[13]
                } else {
                    self.r[15] & !2
                };
                self.r[low(op, 8)] = base.wrapping_add((op as u32 & 0xFF) << 2);
            }
            0b10110 | 0b10111 => match op >> 8 & 0xF {
                0 => {
                    let offset = (op as u32 & 0x7F) << 2;
                    self.r[13] = if op & 1 << 7 != 0 {
                        self.r[13].wrapping_sub(offset)
                    } else {
                        self.r[13].wrapping_add(offset)
                    };
                }
                4 | 5 => self.thumb_push(bus, op),
                0xC | 0xD => self.thumb_pop(bus, op),
                0xE if bus.v5() => self.breakpoint(bus),
                _ => self.undefined(bus),
            },
            0b11000 | 0b11001 => self.thumb_block(bus, op),
            0b11010 | 0b11011 => match op >> 8 & 15 {
                // The ARM7TDMI takes condition 0xE, undefined in Thumb, as always.
                0xF => self.swi(bus, op as u32 & 0xFF),
                0xE if bus.v5() => self.undefined(bus),
                cond => {
                    if self.passes(cond as u32) {
                        let offset = ((op as i8 as i32) << 1) as u32;
                        self.r[15] = self.r[15].wrapping_add(offset);
                        self.flush_thumb(bus);
                    }
                }
            },
            0b11100 => {
                let offset = (((op as u32) << 21) as i32 >> 20) as u32;
                self.r[15] = self.r[15].wrapping_add(offset);
                self.flush_thumb(bus);
            }
            0b11110 => {
                let offset = (((op as u32) << 21) as i32 >> 9) as u32;
                self.r[14] = self.r[15].wrapping_add(offset);
            }
            0b11101 if bus.v5() && op & 1 == 0 => {
                let target = self.r[14].wrapping_add((op as u32 & 0x7FF) << 1);
                let back = self.r[15].wrapping_sub(2) | 1;
                self.exchange(bus, target & !3, Some(back));
            }
            0b11111 => {
                let target = self.r[14].wrapping_add((op as u32 & 0x7FF) << 1);
                self.r[14] = self.r[15].wrapping_sub(2) | 1;
                self.r[15] = target;
                self.flush_thumb(bus);
            }
            _ => self.undefined(bus),
        }
    }

    #[inline(always)]
    fn thumb_add_sub(&mut self, op: u16) {
        let a = self.r[low(op, 3)];
        let b = if op & 1 << 10 != 0 {
            (op >> 6 & 7) as u32
        } else {
            self.r[low(op, 6)]
        };
        self.r[low(op, 0)] = if op & 1 << 9 != 0 {
            self.sub(a, b, true, true)
        } else {
            self.add(a, b, false, true)
        };
    }

    #[inline(always)]
    fn thumb_immediate(&mut self, op: u16) {
        let rd = low(op, 8);
        let value = op as u32 & 0xFF;
        match op >> 11 & 3 {
            0 => {
                self.set_nz(value);
                self.r[rd] = value;
            }
            1 => {
                self.sub(self.r[rd], value, true, true);
            }
            2 => self.r[rd] = self.add(self.r[rd], value, false, true),
            _ => self.r[rd] = self.sub(self.r[rd], value, true, true),
        }
    }

    #[inline(always)]
    fn thumb_alu(&mut self, bus: &mut impl Bus, op: u16) {
        let rd = low(op, 0);
        let a = self.r[rd];
        let b = self.r[low(op, 3)];
        let carry = self.carry();
        let mut shifted = |cpu: &mut Self, kind: u32| {
            cpu.idle(bus);
            let (value, out) = shift(kind, a, b & 0xFF, carry, false);
            cpu.set_flag(C, out);
            Some(value)
        };
        let result = match op >> 6 & 15 {
            0 => Some(a & b),
            1 => Some(a ^ b),
            2 => shifted(self, 0),
            3 => shifted(self, 1),
            4 => shifted(self, 2),
            5 => return self.r[rd] = self.add(a, b, carry, true),
            6 => return self.r[rd] = self.sub(a, b, carry, true),
            7 => shifted(self, 3),
            8 => {
                self.set_nz(a & b);
                None
            }
            9 => return self.r[rd] = self.sub(0, b, true, true),
            10 => {
                self.sub(a, b, true, true);
                None
            }
            11 => {
                self.add(a, b, false, true);
                None
            }
            12 => Some(a | b),
            13 if bus.v5() => {
                for _ in 0..3 {
                    bus.idle();
                }
                Some(a.wrapping_mul(b))
            }
            13 => {
                for _ in 0..Self::multiply_cycles(a, true) {
                    self.idle(bus);
                }
                // MULS Rd, Rm, Rd: Rm is the multiplicand.
                self.set_flag(C, multiply::carry(Flavor::Short, b, a, 0));
                Some(a.wrapping_mul(b))
            }
            14 => Some(a & !b),
            _ => Some(!b),
        };
        if let Some(value) = result {
            self.set_nz(value);
            self.r[rd] = value;
        }
    }

    #[inline(always)]
    fn thumb_high(&mut self, bus: &mut impl Bus, op: u16) {
        let rd = (op & 7 | op >> 4 & 8) as usize;
        let value = self.r[(op >> 3 & 15) as usize];
        match op >> 8 & 3 {
            0 => {
                self.r[rd] = self.r[rd].wrapping_add(value);
                if rd == 15 {
                    self.flush(bus);
                }
            }
            1 => {
                self.sub(self.r[rd], value, true, true);
            }
            2 => {
                self.r[rd] = value;
                if rd == 15 {
                    self.flush(bus);
                }
            }
            _ => {
                if bus.v5() && op & 0x80 != 0 {
                    self.r[14] = self.r[15].wrapping_sub(2) | 1;
                }
                let thumb = value & 1 != 0;
                self.set_flag(T, thumb);
                self.r[15] = if thumb { value & !1 } else { value };
                self.flush(bus);
            }
        }
    }

    #[inline(always)]
    fn thumb_load(&mut self, bus: &mut impl Bus, rd: usize, addr: u32, size: u32, signed: bool) {
        let addr = if bus.v5() && size == 2 { addr & !1 } else { addr };
        // Work RAM with nothing in the way, with the clock run on once; the rest goes the
        // usual way.
        if let Some(raw) = bus.quick_read(addr, size, 1) {
            self.r[rd] = match (size, signed) {
                (4, _) => raw.rotate_right((addr & 3) * 8),
                (2, false) => raw.rotate_right((addr & 1) * 8),
                (2, true) if addr & 1 == 0 => raw as u16 as i16 as u32,
                (2, true) => (raw >> 8) as i8 as u32,
                (_, true) => raw as i8 as u32,
                _ => raw,
            };
            self.comes_late(bus, rd, size);
            self.fetch = Access::NONSEQ.code();
            return;
        }
        self.thumb_load_slow(bus, rd, addr, size, signed);
    }

    #[inline(always)]
    fn thumb_load_slow(
        &mut self,
        bus: &mut impl Bus,
        rd: usize,
        addr: u32,
        size: u32,
        signed: bool,
    ) {
        let value = match (size, signed) {
            (4, _) => bus
                .read32(addr, Access::NONSEQ)
                .rotate_right((addr & 3) * 8),
            (2, false) => (bus.read16(addr, Access::NONSEQ) as u32).rotate_right((addr & 1) * 8),
            (2, true) if addr & 1 == 0 => bus.read16(addr, Access::NONSEQ) as i16 as u32,
            (2, true) => (bus.read16(addr, Access::NONSEQ) >> 8) as i8 as u32,
            (_, true) => bus.read8(addr, Access::NONSEQ) as i8 as u32,
            _ => bus.read8(addr, Access::NONSEQ) as u32,
        };
        self.load_idle(bus);
        self.comes_late(bus, rd, size);
        self.r[rd] = value;
    }

    #[inline(always)]
    fn thumb_store(&mut self, bus: &mut impl Bus, rd: usize, addr: u32, size: u32) {
        if bus.quick_write(addr, size, self.r[rd]) {
            self.fetch = Access::NONSEQ.code();
            return;
        }
        self.thumb_store_slow(bus, rd, addr, size);
    }

    #[inline(always)]
    fn thumb_store_slow(&mut self, bus: &mut impl Bus, rd: usize, addr: u32, size: u32) {
        let value = self.r[rd];
        match size {
            4 => bus.write32(addr, value, Access::NONSEQ),
            2 => bus.write16(addr, value as u16, Access::NONSEQ),
            _ => bus.write8(addr, value as u8, Access::NONSEQ),
        }
        self.fetch = Access::NONSEQ.code();
    }

    #[inline(always)]
    fn thumb_push(&mut self, bus: &mut impl Bus, op: u16) {
        let mut list = op as u32 & 0xFF;
        if op & 1 << 8 != 0 {
            list |= 1 << 14;
        }
        let bytes = if list == 0 {
            list = if bus.v5() { 0 } else { 1 << 15 };
            0x40
        } else {
            list.count_ones() * 4
        };
        let start = self.r[13].wrapping_sub(bytes);
        self.store_list(bus, list, start);
        self.r[13] = start;
    }

    #[inline(always)]
    fn thumb_pop(&mut self, bus: &mut impl Bus, op: u16) {
        let mut list = op as u32 & 0xFF;
        if op & 1 << 8 != 0 {
            list |= 1 << 15;
        }
        let bytes = if list == 0 {
            list = if bus.v5() { 0 } else { 1 << 15 };
            0x40
        } else {
            list.count_ones() * 4
        };
        let start = self.r[13];
        self.r[13] = start.wrapping_add(bytes);
        self.load_list(bus, list, start, bytes == 0x40 && list == 1 << 15);
    }

    #[inline(always)]
    fn thumb_block(&mut self, bus: &mut impl Bus, op: u16) {
        let rb = low(op, 8);
        let mut list = op as u32 & 0xFF;
        let bytes = if list == 0 {
            list = if bus.v5() { 0 } else { 1 << 15 };
            0x40
        } else {
            list.count_ones() * 4
        };
        let start = self.r[rb];
        let moved = start.wrapping_add(bytes);
        if op & 1 << 11 != 0 {
            self.r[rb] = moved;
            self.load_list(bus, list, start, bytes == 0x40 && list == 1 << 15);
        } else {
            // A base stored after the first register is stored as written back; ARMv5 stores
            // the old one always.
            let first = if bus.v5() {
                16
            } else {
                list.trailing_zeros() as usize
            };
            let mut addr = start;
            let mut access = Access::NONSEQ;
            let mut left = list;
            while left != 0 {
                let n = left.trailing_zeros() as usize;
                left &= left - 1;
                let value = if n == 15 {
                    self.r[15].wrapping_add(2)
                } else {
                    self.r[n]
                };
                bus.write32(addr, value, access);
                if n == first {
                    self.r[rb] = moved;
                }
                access = Access::SEQ;
                addr = addr.wrapping_add(4);
            }
            self.r[rb] = moved;
            self.fetch = Access::NONSEQ.code();
        }
    }

    #[inline(always)]
    fn store_list(&mut self, bus: &mut impl Bus, list: u32, start: u32) {
        if list == 0 {
            bus.idle();
            return;
        }
        if let Some((memory, mask)) = bus.quick_words(start, list.count_ones(), 0, true) {
            let mut addr = start;
            let mut left = list;
            while left != 0 {
                let n = left.trailing_zeros() as usize;
                left &= left - 1;
                let value = if n == 15 {
                    self.r[15].wrapping_add(2)
                } else {
                    self.r[n]
                };
                let at = addr as usize & mask & !3;
                memory[at..at + 4].copy_from_slice(&value.to_le_bytes());
                addr = addr.wrapping_add(4);
            }
            self.fetch = Access::NONSEQ.code();
            return;
        }
        self.store_list_slow(bus, list, start);
    }

    #[inline(always)]
    fn store_list_slow(&mut self, bus: &mut impl Bus, list: u32, start: u32) {
        let mut addr = start;
        let mut access = Access::NONSEQ;
        let mut left = list;
        while left != 0 {
            let n = left.trailing_zeros() as usize;
            left &= left - 1;
            let value = if n == 15 {
                self.r[15].wrapping_add(2)
            } else {
                self.r[n]
            };
            bus.write32(addr, value, access);
            access = Access::SEQ;
            addr = addr.wrapping_add(4);
        }
        self.fetch = Access::NONSEQ.code();
    }

    // An empty list loads r15 without the internal cycle, and keeps its bit 0.
    #[inline(always)]
    fn load_list(&mut self, bus: &mut impl Bus, list: u32, start: u32, empty: bool) {
        if bus.v5() {
            if list == 0 {
                bus.idle();
                return;
            }
            self.delayed = (1 << (31 - list.leading_zeros())) & 0x7FFF;
            bus.loading_many();
        }
        if list & 1 << 15 == 0
            && let Some((memory, mask)) = bus.quick_words(start, list.count_ones(), 1, false)
        {
            let mut addr = start;
            let mut left = list;
            while left != 0 {
                let n = left.trailing_zeros() as usize;
                left &= left - 1;
                let at = addr as usize & mask & !3;
                self.r[n] = u32::from_le_bytes(memory[at..at + 4].try_into().unwrap());
                addr = addr.wrapping_add(4);
            }
            // As `load_idle` leaves it.
            if !bus.v5() {
                self.fetch = Access::NONSEQ.code();
            }
            return;
        }
        self.load_list_slow(bus, list, start, empty);
    }

    #[inline(always)]
    fn load_list_slow(&mut self, bus: &mut impl Bus, list: u32, start: u32, empty: bool) {
        let mut addr = start;
        let mut access = Access::NONSEQ;
        let mut left = list;
        while left != 0 {
            let n = left.trailing_zeros() as usize;
            left &= left - 1;
            self.r[n] = bus.read32(addr, access);
            access = Access::SEQ;
            addr = addr.wrapping_add(4);
        }
        if !empty {
            self.load_idle(bus);
        }
        if list & 1 << 15 != 0 {
            let loaded = self.r[15];
            self.enter_loaded(bus);
            if empty {
                self.r[15] |= loaded & 1;
            }
        }
    }
}
