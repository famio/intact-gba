//! Decoding by table. Each opcode is sent to a handler made for the bits that pick its
//! instruction (ARM bits 27-20 and 7-4, Thumb bits 15-6), with those bits fixed, so the
//! decoding and the tests of those bits fold away. Opcodes whose index bits differ only where
//! their instruction does not look share a handler. In a build that isn't optimised, where nothing
//! folds away and each handler has all there is, they all share one.

use super::Cpu;
use crate::bus::Bus;

pub type ArmFn<B> = fn(&mut Cpu, &mut B, u32);
pub type ThumbFn<B> = fn(&mut Cpu, &mut B, u16);

/// The index bits an ARM opcode's handler fixes, as `mask << 32 | bits`.
const fn arm_canon(index: u32) -> u64 {
    if cfg!(debug_assertions) {
        return 0;
    }
    let op = (index >> 4) << 20 | (index & 15) << 4;
    let low = index & 15;
    let keep: u32 = match op >> 25 & 7 {
        0 | 1 => {
            if op >> 25 & 1 != 0 {
                // Data processing with an immediate operand.
                0x0FF0_0000
            } else if low & 9 == 9 || low & 1 != 0 || op & 0x0190_0000 == 0x0100_0000 {
                // Multiplies, swaps, halfword transfers, shifts by a register, PSR moves, BX.
                0x0FF0_00F0
            } else {
                // A register shifted by an immediate: bits 6-5 give the kind, bit 4 is clear.
                0x0FF0_0070
            }
        }
        2 => 0x0FF0_0000,
        3 if low & 1 != 0 => 0x0FF0_00F0,
        3 => 0x0FF0_0070,
        4 => 0x0FF0_0000,
        _ => 0x0F00_0000,
    };
    (keep as u64) << 32 | (op & keep) as u64
}

/// The opcode bits a Thumb opcode's handler fixes, as `mask << 16 | bits`.
const fn thumb_canon(index: u32) -> u32 {
    if cfg!(debug_assertions) {
        return 0;
    }
    let op = index << 6;
    let keep: u32 = match op >> 11 {
        0b00011 | 0b01010 | 0b01011 => 0xFE00,
        0b01000 => 0xFFC0,
        0b10110 | 0b10111 => 0xFF80,
        0b11010 | 0b11011 => 0xFF00,
        _ => 0xF800,
    };
    keep << 16 | (op & keep)
}

fn arm_entry<B: Bus, const CANON: u64>(cpu: &mut Cpu, bus: &mut B, op: u32) {
    let keep = (CANON >> 32) as u32;
    cpu.arm_execute(bus, op & !keep | CANON as u32);
}

fn thumb_entry<B: Bus, const CANON: u32>(cpu: &mut Cpu, bus: &mut B, op: u16) {
    let keep = (CANON >> 16) as u16;
    cpu.thumb_execute(bus, op & !keep | CANON as u16);
}

macro_rules! arm_fn {
    ($i:expr) => {
        arm_entry::<B, { arm_canon($i) }> as ArmFn<B>
    };
}

macro_rules! thumb_fn {
    ($i:expr) => {
        thumb_entry::<B, { thumb_canon($i) }> as ThumbFn<B>
    };
}

macro_rules! row {
    ($f:ident, $base:expr) => {
        [
            $f!($base),
            $f!($base + 1),
            $f!($base + 2),
            $f!($base + 3),
            $f!($base + 4),
            $f!($base + 5),
            $f!($base + 6),
            $f!($base + 7),
            $f!($base + 8),
            $f!($base + 9),
            $f!($base + 10),
            $f!($base + 11),
            $f!($base + 12),
            $f!($base + 13),
            $f!($base + 14),
            $f!($base + 15),
        ]
    };
}

macro_rules! grid {
    ($f:ident, $base:expr) => {
        [
            row!($f, $base),
            row!($f, $base + 0x10),
            row!($f, $base + 0x20),
            row!($f, $base + 0x30),
            row!($f, $base + 0x40),
            row!($f, $base + 0x50),
            row!($f, $base + 0x60),
            row!($f, $base + 0x70),
            row!($f, $base + 0x80),
            row!($f, $base + 0x90),
            row!($f, $base + 0xA0),
            row!($f, $base + 0xB0),
            row!($f, $base + 0xC0),
            row!($f, $base + 0xD0),
            row!($f, $base + 0xE0),
            row!($f, $base + 0xF0),
        ]
    };
}

pub struct Tables<B>(std::marker::PhantomData<B>);

impl<B: Bus> Tables<B> {
    pub const ARM: [[[ArmFn<B>; 16]; 16]; 16] = [
        grid!(arm_fn, 0x000),
        grid!(arm_fn, 0x100),
        grid!(arm_fn, 0x200),
        grid!(arm_fn, 0x300),
        grid!(arm_fn, 0x400),
        grid!(arm_fn, 0x500),
        grid!(arm_fn, 0x600),
        grid!(arm_fn, 0x700),
        grid!(arm_fn, 0x800),
        grid!(arm_fn, 0x900),
        grid!(arm_fn, 0xA00),
        grid!(arm_fn, 0xB00),
        grid!(arm_fn, 0xC00),
        grid!(arm_fn, 0xD00),
        grid!(arm_fn, 0xE00),
        grid!(arm_fn, 0xF00),
    ];

    pub const THUMB: [[[ThumbFn<B>; 16]; 16]; 4] = [
        grid!(thumb_fn, 0x000),
        grid!(thumb_fn, 0x100),
        grid!(thumb_fn, 0x200),
        grid!(thumb_fn, 0x300),
    ];

    #[inline(always)]
    pub fn arm(op: u32) -> ArmFn<B> {
        let table = &Self::ARM;
        table.as_flattened().as_flattened()[(op >> 16 & 0xFF0 | op >> 4 & 15) as usize]
    }

    #[inline(always)]
    pub fn thumb(op: u16) -> ThumbFn<B> {
        let table = &Self::THUMB;
        table.as_flattened().as_flattened()[(op >> 6) as usize]
    }
}
