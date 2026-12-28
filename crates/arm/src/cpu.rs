//! The ARM7TDMI (ARMv4T), as GBATEK and ARM's ARM7TDMI Technical Reference Manual describe it;
//! and, where the bus says so (`Bus::v5`), the ARM946E-S (ARMv5TE), whose own instructions are
//! in `v5`.

mod arm;
pub mod multiply;
mod table;
mod thumb;
mod v5;

use crate::bus::{Access, Bus};

/// CPSR's flags: negative.
pub const N: u32 = 1 << 31;
/// Zero.
pub const Z: u32 = 1 << 30;
/// Carry.
pub const C: u32 = 1 << 29;
/// Overflow.
pub const V: u32 = 1 << 28;
/// Set by a saturating or halfword instruction that overflowed, and left set (ARMv5TE).
pub const Q: u32 = 1 << 27;
/// Interrupts kept out.
pub const I: u32 = 1 << 7;
/// Fast interrupts kept out.
pub const F: u32 = 1 << 6;
/// Thumb state.
pub const T: u32 = 1 << 5;

/// The CPU's modes, as CPSR's low five bits have them.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    User = 0x10,
    Fiq = 0x11,
    Irq = 0x12,
    Supervisor = 0x13,
    Abort = 0x17,
    Undefined = 0x1B,
    System = 0x1F,
}

// Where a mode keeps its own r13 and r14; user and system share theirs, and so does any
// mode number the CPU does not define.
fn bank(mode: u32) -> usize {
    match mode & 0x1F {
        0x11 => 1,
        0x13 => 2,
        0x17 => 3,
        0x12 => 4,
        0x1B => 5,
        _ => 0,
    }
}

/// r15 and the two opcodes fetched ahead, as `Cpu::held` gives them. It and what goes with it are
/// for intact-gba alone, and may change in any version.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Held {
    /// r15.
    pub pc: u32,
    op: u32,
    ahead: u32,
}

/// The CPU's registers and pipeline. `r` holds the registers the current mode sees; the
/// other modes' banked ones wait in `sp_lr`, `usr_r8` and `fiq_r8`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cpu {
    /// The registers the current mode sees.
    pub r: [u32; 16],
    /// The status register; [`Cpu::set_cpsr`] changes the mode with it.
    pub cpsr: u32,
    /// Fiq, supervisor, abort, IRQ, undefined.
    pub(crate) spsr: [u32; 5],
    /// r13 and r14 of user/system, FIQ, supervisor, abort, IRQ and undefined, as `bank` numbers
    /// them; the current mode's entry is stale.
    pub(crate) sp_lr: [[u32; 2]; 6],
    /// r8-r12 of every mode but FIQ, while FIQ runs; and FIQ's own while another mode runs.
    pub(crate) usr_r8: [u32; 5],
    pub(crate) fiq_r8: [u32; 5],
    /// The two opcodes fetched ahead: the one to execute next, then the one after.
    pub pipe: [u32; 2],
    /// How the next opcode fetch drives the bus.
    pub fetch: Access,
    flushed: bool,
    swi: Option<u32>,
    /// The registers the last instructions made too late for the next one to read without a
    /// wait, on an ARM946E-S: bits 0-15 those one cycle late, 16-31 those two cycles late.
    delayed: u32,
    /// Set by an instruction that leaves r15 where it was told, or switches state, without
    /// a refill: the r15 it leaves, for `put_back` once the run in hand stops.
    kept: Option<u32>,
}

intact_state::snapshot!(Cpu {
    r: [u32; 16],
    cpsr: u32,
    spsr: [u32; 5],
    sp_lr: [[u32; 2]; 6],
    usr_r8: [u32; 5],
    fiq_r8: [u32; 5],
    pipe: [u32; 2],
    fetch: Access,
    flushed: bool,
    swi: Option<u32>,
    delayed: u32,
} skip { kept });

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// As after a reset, before the first fetches: [`Cpu::flush`] makes them.
    pub fn new() -> Self {
        Self {
            r: [0; 16],
            cpsr: Mode::Supervisor as u32 | I | F,
            spsr: [0; 5],
            sp_lr: [[0; 2]; 6],
            usr_r8: [0; 5],
            fiq_r8: [0; 5],
            pipe: [0; 2],
            fetch: Access::NONSEQ.code(),
            flushed: false,
            swi: None,
            delayed: 0,
            kept: None,
        }
    }

    /// Whether it runs Thumb code.
    pub fn thumb(&self) -> bool {
        self.cpsr & T != 0
    }

    /// CPSR's mode bits.
    pub fn mode(&self) -> u32 {
        self.cpsr & 0x1F
    }

    /// Runs the next instruction.
    #[inline(always)]
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        self.flushed = false;
        // Always a code fetch; saying so again lets the bus drop its other paths.
        let access = std::mem::replace(&mut self.fetch, Access::SEQ.code()).code();
        let pc = self.r[15];
        if self.thumb() {
            let op = self.pipe[0] as u16;
            self.pipe[0] = self.pipe[1];
            self.pipe[1] = bus.fetch16(pc, access) as u32;
            if bus.v5() && self.delayed != 0 {
                self.wait_for(bus, |late| v5::thumb_needs(op, late));
            }
            table::Tables::<B>::thumb(op)(self, bus, op);
            if !self.flushed {
                self.r[15] = self.r[15].wrapping_add(2);
            }
        } else {
            let op = self.pipe[0];
            self.pipe[0] = self.pipe[1];
            self.pipe[1] = bus.fetch32(pc, access);
            self.arm_step(bus, op);
            if !self.flushed {
                self.r[15] = self.r[15].wrapping_add(4);
            }
        }
        self.kept = None;
    }

    /// r15 and the pipeline, for a run of instructions to keep in hand; see `step_thumb`.
    #[inline(always)]
    #[doc(hidden)]
    pub fn held(&self) -> Held {
        Held {
            pc: self.r[15],
            op: self.pipe[0],
            ahead: self.pipe[1],
        }
    }

    /// Puts back the pipeline a run of instructions kept in hand; r15 is kept up to date.
    #[inline(always)]
    #[doc(hidden)]
    pub fn put_back(&mut self, held: Held) {
        self.pipe = [held.op, held.ahead];
        if let Some(r15) = self.kept.take() {
            self.r[15] = r15.wrapping_add(4);
        }
    }

    /// For an ARM instruction that wrote r15 without a refill, or switched to Thumb: as `step`
    /// does, r15 goes on from what it left, and the run in hand stops for the state to be
    /// looked at again.
    #[cold]
    #[inline(never)]
    pub(super) fn keep(&mut self, bus: &mut impl Bus) {
        self.kept = Some(self.r[15]);
        bus.stop_run();
    }

    /// `step` in Thumb state, with the pipeline in `held` rather than in `pipe` and no
    /// transfer waiting; `held` after it. After a branch, `pipe` and r15 are the CPU's own
    /// again, and so is `held`.
    #[inline(always)]
    #[doc(hidden)]
    pub fn step_thumb<B: Bus>(&mut self, bus: &mut B, held: Held) -> Held {
        self.flushed = false;
        let access = std::mem::replace(&mut self.fetch, Access::SEQ.code()).code();
        let fetched = bus.fetch16_ready(held.pc, access) as u32;
        let op = held.op as u16;
        if bus.v5() && self.delayed != 0 {
            self.wait_for(bus, |late| v5::thumb_needs(op, late));
        }
        table::Tables::<B>::thumb(op)(self, bus, op);
        self.next(held, fetched, 2)
    }

    /// `step_thumb` in ARM state.
    #[inline(always)]
    #[doc(hidden)]
    pub fn step_arm<B: Bus>(&mut self, bus: &mut B, held: Held) -> Held {
        self.flushed = false;
        let access = std::mem::replace(&mut self.fetch, Access::SEQ.code()).code();
        let fetched = bus.fetch32_ready(held.pc, access);
        self.arm_step(bus, held.op);
        self.next(held, fetched, 4)
    }

    #[inline(always)]
    fn arm_step<B: Bus>(&mut self, bus: &mut B, op: u32) {
        if bus.v5() && self.delayed != 0 {
            self.wait_for(bus, |late| v5::arm_needs(op, late));
        }
        if op >> 28 == 0xE || self.passes(op >> 28) {
            table::Tables::<B>::arm(op)(self, bus, op);
        } else if bus.v5() && op >> 28 == 0xF {
            self.unconditional(bus, op);
        }
    }

    // Only a branch writes r15 and refills the pipeline; the rest that write r15 or switch
    // state stop the run with `keep`.
    #[inline(always)]
    fn next(&mut self, held: Held, fetched: u32, size: u32) -> Held {
        if self.flushed {
            return self.held();
        }
        let pc = held.pc.wrapping_add(size);
        self.r[15] = pc;
        Held {
            pc,
            op: held.ahead,
            ahead: fetched,
        }
    }

    /// The comment of the SWI the last step ran, if it was one; one comes with a branch.
    pub fn take_swi(&mut self) -> Option<u32> {
        self.swi.take()
    }

    /// Refills the pipeline from r15, as a branch does; r15 then reads two instructions ahead.
    /// In ARM state the ARM7TDMI keeps the low bits written to it, which the fetches ignore.
    #[inline(never)]
    pub fn flush(&mut self, bus: &mut impl Bus) {
        if self.thumb() {
            self.flush_thumb(bus);
        } else {
            self.flush_arm(bus);
        }
    }

    /// `flush` in ARM state, inline for the branches that keep to it.
    #[inline(always)]
    pub(super) fn flush_arm(&mut self, bus: &mut impl Bus) {
        if bus.v5() {
            self.r[15] &= !3;
        }
        let pc = self.r[15] & !3;
        self.pipe[0] = bus.fetch32(pc, Access::NONSEQ.code());
        self.pipe[1] = bus.fetch32(pc.wrapping_add(4), Access::SEQ.code());
        self.r[15] = self.r[15].wrapping_add(8);
        self.fetch = Access::SEQ.code();
        self.flushed = true;
    }

    /// `flush` in Thumb state, inline for the branches that keep to it.
    #[inline(always)]
    pub(super) fn flush_thumb(&mut self, bus: &mut impl Bus) {
        let pc = self.r[15] & !1;
        if let Some(pair) = bus.quick_refill16(pc) {
            self.pipe = [pair & 0xFFFF, pair >> 16];
        } else {
            self.pipe[0] = bus.fetch16(pc, Access::NONSEQ.code()) as u32;
            self.pipe[1] = bus.fetch16(pc.wrapping_add(2), Access::SEQ.code()) as u32;
        }
        self.r[15] = pc.wrapping_add(4);
        self.fetch = Access::SEQ.code();
        self.flushed = true;
    }

    /// Notes that whoever runs the CPU ran instructions itself, `r`, `cpsr`, `pipe` and `fetch`
    /// left as `step` would have; `branched` is then what the last of them did.
    #[inline(always)]
    #[doc(hidden)]
    pub fn ran_on(&mut self, branched: bool) {
        self.flushed = branched;
    }

    /// Whether the last step refilled the pipeline.
    #[inline(always)]
    pub fn branched(&self) -> bool {
        self.flushed
    }

    #[inline(always)]
    fn passes(&self, cond: u32) -> bool {
        CONDITIONS[cond as usize & 15] >> (self.cpsr >> 28) & 1 != 0
    }

    /// Writes the whole CPSR, switching the visible registers to the new mode's.
    #[inline(never)]
    pub fn set_cpsr(&mut self, value: u32) {
        self.switch_bank(bank(self.cpsr), bank(value), self.cpsr & 0x1F, value & 0x1F);
        self.cpsr = value;
    }

    #[inline(never)]
    fn switch_bank(&mut self, from: usize, to: usize, from_mode: u32, to_mode: u32) {
        if from != to {
            self.sp_lr[from] = [self.r[13], self.r[14]];
            [self.r[13], self.r[14]] = self.sp_lr[to];
        }
        let (was_fiq, is_fiq) = (from_mode == 0x11, to_mode == 0x11);
        if was_fiq != is_fiq {
            let (save, load) = if is_fiq {
                (&mut self.usr_r8, &self.fiq_r8)
            } else {
                (&mut self.fiq_r8, &self.usr_r8)
            };
            save.copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(load);
        }
    }

    fn spsr_index(&self) -> Option<usize> {
        match bank(self.cpsr) {
            0 => None,
            b => Some(b - 1),
        }
    }

    /// The current mode's SPSR; user and system mode have none and read the CPSR.
    pub fn spsr(&self) -> u32 {
        self.spsr_index().map_or(self.cpsr, |i| self.spsr[i])
    }

    /// User and system mode's stack pointer, whatever the mode.
    pub fn user_sp(&self) -> u32 {
        if bank(self.cpsr) == 0 {
            self.r[13]
        } else {
            self.sp_lr[0][0]
        }
    }

    /// Sets what [`Cpu::user_sp`] gives.
    pub fn set_user_sp(&mut self, value: u32) {
        if bank(self.cpsr) == 0 {
            self.r[13] = value;
        } else {
            self.sp_lr[0][0] = value;
        }
    }

    /// Sets the current mode's SPSR, if it has one.
    pub fn set_spsr(&mut self, value: u32) {
        if let Some(i) = self.spsr_index() {
            self.spsr[i] = value;
        }
    }

    // Reads `n`, a user-mode register, whatever the mode; for an LDM or STM with the S bit.
    fn user_reg(&self, n: usize) -> u32 {
        let mode = self.mode();
        match n {
            8..=12 if mode == 0x11 => self.usr_r8[n - 8],
            13 | 14 if bank(mode) != 0 => self.sp_lr[0][n - 13],
            _ => self.r[n],
        }
    }

    fn set_user_reg(&mut self, n: usize, value: u32) {
        let mode = self.mode();
        match n {
            8..=12 if mode == 0x11 => self.usr_r8[n - 8] = value,
            13 | 14 if bank(mode) != 0 => self.sp_lr[0][n - 13] = value,
            _ => self.r[n] = value,
        }
    }

    /// Takes an exception to `vector` in `mode`, keeping the CPSR and setting r14 to `lr`.
    #[inline(never)]
    fn exception(&mut self, bus: &mut impl Bus, mode: Mode, vector: u32, lr: u32) {
        let old = self.cpsr;
        let mut cpsr = (old & !(0x1F | T)) | mode as u32 | I;
        if mode == Mode::Fiq {
            cpsr |= F;
        }
        self.set_cpsr(cpsr);
        self.set_spsr(old);
        self.r[14] = lr;
        self.r[15] = bus.vectors().wrapping_add(vector);
        self.flush(bus);
    }

    // The address after the instruction that runs, which an exception returns to.
    fn next_address(&self) -> u32 {
        if self.thumb() {
            self.r[15].wrapping_sub(2)
        } else {
            self.r[15].wrapping_sub(4)
        }
    }

    #[inline(never)]
    fn swi(&mut self, bus: &mut impl Bus, comment: u32) {
        self.swi = Some(comment);
        let lr = self.next_address();
        self.exception(bus, Mode::Supervisor, 0x08, lr);
    }

    #[inline(never)]
    fn undefined(&mut self, bus: &mut impl Bus) {
        let lr = self.next_address();
        self.exception(bus, Mode::Undefined, 0x04, lr);
    }

    /// Takes an interrupt between instructions, when the CPSR lets it in.
    pub fn interrupt(&mut self, bus: &mut impl Bus) -> bool {
        if self.cpsr & I != 0 {
            return false;
        }
        self.interrupted(bus, Mode::Irq, 0x18);
        true
    }

    /// Takes a fast interrupt between instructions, when the CPSR lets it in.
    pub fn fast_interrupt(&mut self, bus: &mut impl Bus) -> bool {
        if self.cpsr & F != 0 {
            return false;
        }
        self.interrupted(bus, Mode::Fiq, 0x1C);
        true
    }

    #[inline(always)]
    fn interrupted(&mut self, bus: &mut impl Bus, mode: Mode, vector: u32) {
        // Taken in an instruction's place, whose fetch it makes before refilling the pipeline.
        let access = std::mem::replace(&mut self.fetch, Access::SEQ.code());
        match (self.thumb(), bus.v5()) {
            (true, false) => _ = bus.read16(self.r[15], access),
            (false, false) => _ = bus.read32(self.r[15], access),
            (true, true) => _ = bus.fetch16(self.r[15], access),
            (false, true) => _ = bus.fetch32(self.r[15], access),
        }
        // r14 is the address of the instruction not yet run, plus 4.
        let lr = if self.thumb() {
            self.r[15]
        } else {
            self.r[15].wrapping_sub(4)
        };
        self.exception(bus, mode, vector, lr);
    }

    /// Register `n` read in an instruction's second cycle or later, when r15 has moved on a
    /// word more.
    #[inline(always)]
    fn late(&self, n: usize) -> u32 {
        if n == 15 {
            self.r[15].wrapping_add(4)
        } else {
            self.r[n]
        }
    }

    /// An internal cycle; the fetch after one is not sequential.
    #[inline(always)]
    fn idle(&mut self, bus: &mut impl Bus) {
        bus.idle();
        self.fetch = Access::NONSEQ.code();
    }

    /// The internal cycle after a load, which the ARM946E-S only takes when the next
    /// instruction needs the register (`delayed`).
    #[inline(always)]
    fn load_idle(&mut self, bus: &mut impl Bus) {
        if !bus.v5() {
            self.idle(bus);
        }
    }

    /// Notes that register `n` comes late for the next instruction: a cycle, or two where it
    /// was a byte or halfword to be extended. Nothing on an ARM7TDMI.
    #[inline(always)]
    fn comes_late(&mut self, bus: &impl Bus, n: usize, size: u32) {
        if bus.v5() {
            self.delayed = if size == 4 { 1 << n } else { 0x1_0001 << n };
        }
    }

    /// The end of a load into r15: on ARMv5, its bit 0 is the state to go on in.
    #[inline(always)]
    fn enter_loaded(&mut self, bus: &mut impl Bus) {
        if bus.v5() {
            // The loaded address comes two cycles later than a branch's.
            bus.idle();
            bus.idle();
            if bus.loads_switch() {
                self.set_flag(T, self.r[15] & 1 != 0);
            }
        }
        self.flush(bus);
    }

    #[inline(always)]
    fn set_nz(&mut self, value: u32) {
        self.cpsr = (self.cpsr & !(N | Z)) | (value & N) | if value == 0 { Z } else { 0 };
    }

    #[inline(always)]
    fn set_flag(&mut self, flag: u32, on: bool) {
        self.cpsr = self.cpsr & !flag | if on { flag } else { 0 };
    }

    #[inline(always)]
    fn carry(&self) -> bool {
        self.cpsr & C != 0
    }

    #[inline(always)]
    fn add(&mut self, a: u32, b: u32, carry_in: bool, flags: bool) -> u32 {
        // Without a carry in (a constant where this is inlined), as the host adds with flags.
        if !carry_in {
            let (result, carry) = a.overflowing_add(b);
            if flags {
                self.set_nzcv(result, carry, (a as i32).overflowing_add(b as i32).1);
            }
            return result;
        }
        let wide = a as u64 + b as u64 + carry_in as u64;
        let result = wide as u32;
        if flags {
            let overflow = (!(a ^ b) & (a ^ result)) >> 31 != 0;
            self.set_nzcv(result, wide >> 32 != 0, overflow);
        }
        result
    }

    #[inline(always)]
    fn sub(&mut self, a: u32, b: u32, carry_in: bool, flags: bool) -> u32 {
        // With the carry set (a constant where this is inlined), a plain subtraction.
        if carry_in {
            let (result, borrow) = a.overflowing_sub(b);
            if flags {
                self.set_nzcv(result, !borrow, (a as i32).overflowing_sub(b as i32).1);
            }
            return result;
        }
        self.add(a, !b, carry_in, flags)
    }

    #[inline(always)]
    fn set_nzcv(&mut self, result: u32, carry: bool, overflow: bool) {
        let flags = result & N | ((result == 0) as u32) << 30 | (carry as u32) << 29;
        self.cpsr = self.cpsr & !(N | Z | C | V) | flags | (overflow as u32) << 28;
    }

    /// The internal cycles a multiply by `rs` takes: its bytes up to the last that is not all
    /// zeros (nor all ones, when `signed`) above it.
    #[inline(always)]
    fn multiply_cycles(rs: u32, signed: bool) -> u32 {
        multiply::cycles(rs, signed)
    }
}

/// For each condition, a bit per NZCV value saying whether it passes.
const CONDITIONS: [u16; 16] = {
    let mut table = [0; 16];
    let mut cond = 0;
    while cond < 16 {
        let mut flags = 0;
        while flags < 16 {
            let (n, z, c, v) = (
                flags & 8 != 0,
                flags & 4 != 0,
                flags & 2 != 0,
                flags & 1 != 0,
            );
            let passes = match cond {
                0x0 => z,
                0x1 => !z,
                0x2 => c,
                0x3 => !c,
                0x4 => n,
                0x5 => !n,
                0x6 => v,
                0x7 => !v,
                0x8 => c && !z,
                0x9 => !c || z,
                0xA => n == v,
                0xB => n != v,
                0xC => !z && n == v,
                0xD => z || n != v,
                0xE => true,
                _ => false,
            };
            if passes {
                table[cond] |= 1 << flags;
            }
            flags += 1;
        }
        cond += 1;
    }
    table
};

/// A barrel shifter result: the value and the carry out.
#[inline(always)]
fn shift(kind: u32, value: u32, amount: u32, carry: bool, immediate: bool) -> (u32, bool) {
    match kind {
        0 => match amount {
            0 => (value, carry),
            1..=31 => (value << amount, value >> (32 - amount) & 1 != 0),
            32 => (0, value & 1 != 0),
            _ => (0, false),
        },
        1 => match amount {
            0 if immediate => (0, value & N != 0),
            0 => (value, carry),
            1..=31 => (value >> amount, value >> (amount - 1) & 1 != 0),
            32 => (0, value & N != 0),
            _ => (0, false),
        },
        2 => match amount {
            0 if immediate => (((value as i32) >> 31) as u32, value & N != 0),
            0 => (value, carry),
            1..=31 => (
                ((value as i32) >> amount) as u32,
                value >> (amount - 1) & 1 != 0,
            ),
            _ => (((value as i32) >> 31) as u32, value & N != 0),
        },
        _ => match amount {
            0 if immediate => (((carry as u32) << 31) | (value >> 1), value & 1 != 0),
            0 => (value, carry),
            _ => {
                let rotated = value.rotate_right(amount & 31);
                (rotated, rotated & N != 0)
            }
        },
    }
}
