//! ARM code in IWRAM and the BIOS.

use super::super::*;
use super::decode::forget_changed;
use super::thumb::loaded;
use super::words::{ArmKind, BACK, DOWN, INNER, LINE, ODD, POST, RRX, WORDS, Word};
use super::{AT_ONCE, Flags, KNOWN, Left, NEAR, RETURNS, Registers};
use super::{pairs, places, shift_by, table};
use crate::cpu::{self, Cpu};
use crate::idle::{LOOP_SPAN, LoopWatch};
use intact_arm::cpu::multiply::{self, Flavor};

/// `m` shifted as the instruction says, and the carry out.
#[inline(always)]
fn operand(word: &Word, value: u32, carry: u32) -> (u32, u32) {
    let by = word.amount as u32;
    match word.shift & 7 {
        0 => (value << (by & 31), value >> (32 - by & 31) & 1),
        1 => ((value as u64 >> (by & 63)) as u32, value >> (by - 1 & 31) & 1),
        2 => (
            (value as i32 as i64 >> (by & 63)) as u32,
            value >> (by - 1 & 31) & 1,
        ),
        3 => (value.rotate_right(by & 31), value >> (by - 1 & 31) & 1),
        _ => (carry << 31 | value >> 1, value & 1),
    }
}

/// `operand` without the carry out, or a shift.
#[inline(always)]
fn offset(word: &Word, value: u32, carry: u32) -> u32 {
    let by = word.amount as u32;
    let value = match word.shift & 7 {
        0 => value << (by & 31),
        1 => (value as u64 >> (by & 63)) as u32,
        2 => (value as i32 as i64 >> (by & 63)) as u32,
        3 => value.rotate_right(by & 31),
        _ => carry << 31 | value >> 1,
    };
    if word.shift & DOWN != 0 { value.wrapping_neg() } else { value }
}

const _: () = assert!(RRX == 4);

/// Does operation `operation` without setting the flags; those that only test do nothing.
#[inline(always)]
fn plain(operation: u32, a: u32, b: u32, carry: u32) -> u32 {
    match operation {
        0 => a & b,
        1 => a ^ b,
        2 => a.wrapping_sub(b),
        3 => b.wrapping_sub(a),
        4 => a.wrapping_add(b),
        5 => a.wrapping_add(b).wrapping_add(carry),
        6 => a.wrapping_add(!b).wrapping_add(carry),
        7 => b.wrapping_add(!a).wrapping_add(carry),
        12 => a | b,
        13 => b,
        14 => a & !b,
        _ => !b,
    }
}

/// The same setting the flags, `carry` being the shifter's.
#[inline(always)]
fn flagged(flags: &mut Flags, operation: u32, a: u32, b: u32, carry: u32) -> u32 {
    match operation {
        2 | 10 => flags.sub(a, b),
        3 => flags.sub(b, a),
        4 | 11 => flags.add(a, b),
        5 => flags.adc(a, b),
        6 => flags.adc(a, !b),
        7 => flags.adc(b, !a),
        _ => {
            let result = match operation {
                0 | 8 => a & b,
                1 | 9 => a ^ b,
                _ => plain(operation, a, b, 0),
            };
            flags.nz(result);
            flags.c = carry;
            result
        }
    }
}

/// The lowest address of a block transfer whose base is `base`, and what that becomes.
#[inline(always)]
fn block(word: &Word, base: u32) -> (u32, u32) {
    let (steps, all) = (word.amount as u32 * 4, word.s as u32 * 4);
    if word.shift & DOWN != 0 {
        (base.wrapping_sub(steps), base.wrapping_sub(all))
    } else {
        (base.wrapping_add(steps), base.wrapping_add(all))
    }
}

/// Where in `iwram` the word at `addr` is.
#[inline(always)]
fn word_at(iwram: &[u8; IWRAM_SIZE], addr: u32) -> u32 {
    read32(iwram, addr as usize & (IWRAM_SIZE - 1))
}

/// What comes after a row.
#[derive(Clone, Copy)]
enum Out {
    /// To go on at `Arm::at` with what is there looked at afresh.
    Go,
    /// The same once the line there has been decoded.
    Look,
    /// The quick way ends before `Arm::at`.
    Leave(Left),
    /// An unoptimised build goes on at `Arm::at`.
    Next,
}

/// What an instruction works on besides the registers and the bus. A place is a word's number from
/// `base` on.
pub struct Arm<'a> {
    /// The clock less the place of the instruction to run: a fetch takes a cycle, so those that do
    /// no more leave this alone.
    late: u64,
    /// The place the last instruction leaves for a fetch that doesn't follow on from the last bus
    /// cycle.
    broken: usize,
    /// When the next event comes due that shows, as `System::shown_next` has it, or `until`,
    /// which is as far as this goes at once.
    next: u64,
    until: u64,
    flags: Flags,
    /// What place 0 is for the memory the code runs in: a copy of IWRAM, or `BIOS_BASE`.
    base: u32,
    out: Out,
    at: usize,
    /// The words fetched ahead, once the bus is already as the last instruction left it.
    kept: Option<[u32; 2]>,
    /// Whose mode and SPSRs count; the registers and the flags are the quick way's.
    cpu: &'a mut Cpu,
    watch: &'a mut LoopWatch,
}

impl Arm<'_> {
    #[inline(always)]
    fn leave(&mut self, i: usize, left: Left) {
        self.out = Out::Leave(left);
        self.at = i;
    }

    /// Where the instruction at `i` is.
    #[inline(always)]
    fn here(&self, i: usize) -> u32 {
        self.base.wrapping_add(i as u32 * 4)
    }

    /// The place of the instruction at `addr`, whose memory becomes the one the code runs in.
    #[inline(always)]
    fn go_to(&mut self, addr: u32) -> usize {
        let (base, i) = place(addr);
        self.base = base;
        i
    }

    /// Before when the instruction `word` has to end for those after it to be clear.
    #[inline(always)]
    fn limit(&self, word: &Word) -> u64 {
        self.next.saturating_sub(word.more as u64)
    }

    /// What an exception return makes the CPSR, if ARM code goes on then.
    #[inline(always)]
    fn saved(&self) -> Option<u32> {
        let has_one = matches!(self.cpu.mode(), 0x11..=0x13 | 0x17 | 0x1B);
        Some(self.cpu.spsr()).filter(|back| has_one && back & cpu::T == 0)
    }

    /// Makes it `back`, with that mode's registers.
    #[inline(always)]
    fn restore(&mut self, r: &mut Registers, back: u32) {
        self.cpu.r[8..15].copy_from_slice(&r[8..15]);
        self.cpu.set_cpsr(back);
        r[8..15].copy_from_slice(&self.cpu.r[8..15]);
        self.flags = Flags::of(back);
    }

    /// Looks up `next`.
    #[inline(always)]
    fn look_ahead(&mut self, system: &mut System) {
        self.next = system.shown_next().min(self.until);
    }

    /// Has the events run that have come due by the `now` of an access that could tell.
    #[inline(always)]
    fn catch_up(&mut self, system: &mut System, now: u64) {
        if now >= system.next && now < self.next {
            system.catch_up(now);
            self.look_ahead(system);
        }
    }

    /// Whether `count` words written from `addr` on reach the two that are fetched ahead of `i`,
    /// which run as they were.
    #[inline(always)]
    fn reaches_ahead(&self, i: usize, addr: u32, count: u32) -> bool {
        let mask = IWRAM_SIZE as u32 - 1;
        let from = addr & !3;
        let ahead = self.here(i).wrapping_add(4);
        self.base != BIOS_BASE
            && ((from.wrapping_sub(ahead) & mask) < 8
                || (ahead.wrapping_sub(from) & mask) < count * 4)
    }
}

type Code = [Word; WORDS];

/// `Arm::base` in the BIOS, whose words come after IWRAM's.
const BIOS_BASE: u32 = (INNER as u32 * 4).wrapping_neg();

/// Whether `run_arm` runs code at `addr`: in IWRAM or the BIOS, where a fetch always takes a
/// cycle, and with the word after it in the same memory.
#[inline(always)]
fn is_quick(addr: u32) -> bool {
    (0x0300_0000..0x03FF_FFFC).contains(&addr) || addr < BIOS_SIZE as u32 - 4
}

/// `Arm::base` and the place for such an `addr`.
#[inline(always)]
fn place(addr: u32) -> (u32, usize) {
    if addr >> 24 == 3 {
        (addr & !(IWRAM_SIZE as u32 - 1), addr as usize / 4 % INNER)
    } else {
        (BIOS_BASE, INNER + addr as usize / 4)
    }
}

/// Runs the instruction at `i` and those after it until `Arm::out` says why not to go on. No more
/// than six arguments, here and where one hands on to another, as with Thumb's.
pub type Run = fn(&mut Arm, &mut Registers, &mut System, &Code, &Word, usize);

pub static RUNS: [Run; 256] = table!(run);

/// No place: none is this far.
const NOWHERE: usize = WORDS;

/// Goes on with the instruction at `i`.
#[inline(always)]
fn go_on(cx: &mut Arm, r: &mut Registers, system: &mut System, code: &Code, i: usize) {
    if RETURNS {
        cx.out = Out::Next;
        cx.at = i;
        return;
    }
    let word = &code[i % WORDS];
    (word.run)(cx, r, system, code, word, i)
}

impl crate::Gba {
    /// Whether r15 is where `run_arm` can take over.
    #[inline(always)]
    pub fn arm_is_quick(&self) -> bool {
        is_quick(self.cpu.r[15]) && !self.cpu.thumb()
    }

    /// Runs ARM code in IWRAM or the BIOS until something is for `Cpu::step`, with no transfer
    /// waiting and `dirty` clear.
    #[inline(never)]
    pub fn run_arm(&mut self) -> Left {
        let Self { cpu, system, code, watch, .. } = self;
        let pc = cpu.r[15].wrapping_sub(8);
        let entered = system.now;
        // What was fetched ahead is what runs, whatever the memory has by now.
        if cpu.r[15] & 3 != 0
            || !is_quick(pc)
            || cpu.pipe != system.code_at(pc)
        {
            return Left::Step;
        }
        let (base, mut i) = place(pc);
        let mut cx = Arm {
            late: entered.wrapping_sub(i as u64),
            broken: if cpu.fetch.sequential() { NOWHERE } else { i },
            next: 0,
            until: entered + AT_ONCE,
            flags: Flags::of(cpu.cpsr),
            base,
            out: Out::Go,
            at: i,
            kept: None,
            cpu,
            watch,
        };
        cx.look_ahead(system);
        let r = &mut *code.registers;
        r[..16].copy_from_slice(&cx.cpu.r);

        let left = loop {
            forget_changed(&mut code.words, &mut code.inner, system);
            if let Out::Look = cx.out {
                let line = i / LINE;
                if i < INNER {
                    code.words.look(line, &system.iwram[line * 64..][..64]);
                    system.code_lines[line] |= KNOWN | NEAR;
                    system.code_lines[(line + 1) % (IWRAM_SIZE / 64)] |= NEAR;
                } else {
                    code.words.look(line, &system.bios[(line * LINE - INNER) * 4..][..64]);
                }
            }
            // The instruction itself and those after it that only work on registers.
            let word = &code.words.words[i];
            if word.kind.lone()
                && cx.late.wrapping_add((i + 1 + word.more as usize) as u64) >= cx.next
            {
                break Left::Step;
            }
            let left = loop {
                let word = &code.words.words[i];
                (word.run)(&mut cx, r, system, &code.words.words, word, i);
                i = cx.at;
                match cx.out {
                    Out::Next => {}
                    Out::Go | Out::Look => break None,
                    Out::Leave(left) => break Some(left),
                }
            };
            if let Some(left) = left {
                break left;
            }
        };
        let now = cx.late.wrapping_add(i as u64);
        if now == entered && cx.kept.is_none() {
            // Nothing has run; but `catch_up` may have moved the clock for an instruction that then
            // was left to `step`.
            system.now = entered;
            return left;
        }
        let pc = cx.here(i);
        let kept = cx.kept;
        let cpu = &mut *cx.cpu;
        cpu.r[..15].copy_from_slice(&r[..15]);
        cpu.r[15] = pc + 8;
        cpu.cpsr = cx.flags.put(cpu.cpsr);
        cpu.fetch = if i == cx.broken { Access::NONSEQ } else { Access::SEQ }.code();
        cpu.ran_on(left == Left::Loop);
        if let Some(ahead) = kept {
            cpu.pipe = ahead;
        } else {
            cpu.pipe = system.code_at(pc);
            system.now = now;
            let ahead = cpu.pipe[1];
            system.fetched(&cx, ahead);
            system.catch_up(now);
        }
        left
    }
}

impl System {
    /// The two words of code at `addr`.
    #[inline(always)]
    fn code_at(&self, addr: u32) -> [u32; 2] {
        if addr >> 24 == 3 {
            [word_at(&self.iwram, addr), word_at(&self.iwram, addr + 4)]
        } else {
            [read32(&self.bios[..], addr as usize), read32(&self.bios[..], addr as usize + 4)]
        }
    }

    /// Leaves the bus as the fetch of `word`, the last there was, does.
    #[inline(always)]
    fn fetched(&mut self, cx: &Arm, word: u32) {
        self.open_bus = word;
        self.in_bios = cx.base == BIOS_BASE;
        if self.in_bios {
            self.bios_latch = word;
        }
    }

    /// Readies the bus for an access the usual way by the instruction at `i`, and gives the words
    /// fetched ahead; `None` if an event comes due first.
    #[inline(always)]
    fn usual_in_arm(&mut self, cx: &Arm, i: usize) -> Option<[u32; 2]> {
        let now = cx.late.wrapping_add(i as u64 + 1);
        if now >= self.next {
            return None;
        }
        let ahead = self.code_at(cx.here(i).wrapping_add(4));
        self.now = now;
        self.fetched(cx, ahead[1]);
        Some(ahead)
    }

    /// Takes the clock back after it; whether to go on.
    #[inline(always)]
    fn usual_done_in_arm(
        &mut self,
        cx: &mut Arm,
        word: &Word,
        i: usize,
        ahead: [u32; 2],
    ) -> bool {
        cx.late = self.now.wrapping_sub(i as u64 + 1);
        cx.broken = i + 1;
        cx.look_ahead(self);
        if self.dirty || self.now + word.more as u64 >= cx.next {
            cx.kept = Some(ahead);
            cx.leave(i + 1, if self.dirty { Left::Dirty } else { Left::Step });
            return false;
        }
        true
    }
}

/// A load from the cartridge at `addr`, whose base becomes `moved` if it does.
#[inline(never)]
fn cart_load<const SIZE: u32, const SIGNED: bool>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let now = cx.late.wrapping_add(i as u64 + 1);
    let waits = system.waits[(addr >> 24) as usize & 15];
    // With the internal cycle after it.
    let cycles = if SIZE == 4 { waits.n32 } else { waits.n16 } as u64 + 1;
    // The prefetch buffer may hold it up for a cycle.
    if now + cycles + 1 >= cx.limit(word).min(system.next) || system.dma_pending != 0 {
        return usual_load::<SIZE, SIGNED>(cx, r, system, code, i, [addr, moved]);
    }
    let cycles = cycles + system.prefetch.stop(now) as u64;
    system.cart_restart = false;
    let raw = match SIZE {
        4 => system.cart.rom32(addr),
        2 => system.cart.rom16(addr) as u32,
        _ => system.cart.rom16(addr) as u32 >> ((addr & 1) * 8) & 0xFF,
    };
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    r[word.d as usize] = loaded::<SIZE, SIGNED>(raw, addr);
    cx.late = cx.late.wrapping_add(cycles);
    cx.broken = i + 1;
    go_on(cx, r, system, code, i + 1)
}

/// A load from `addr` that isn't work RAM's, whose base becomes `moved` if it does.
#[inline(never)]
fn usual_load<const SIZE: u32, const SIGNED: bool>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let now = cx.late.wrapping_add(i as u64 + 1);
    cx.catch_up(system, now);
    if !system.io_is_quick(addr, now, cx.limit(word)) {
        return other_load::<SIZE, SIGNED>(cx, r, system, code, i, [addr, moved]);
    }
    let ahead = system.code_at(cx.here(i).wrapping_add(4));
    system.fetched(cx, ahead[1]);
    let raw = system.io_load::<SIZE>(addr, now);
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    r[word.d as usize] = loaded::<SIZE, SIGNED>(raw, addr);
    cx.late = cx.late.wrapping_add(2);
    cx.broken = i + 1;
    go_on(cx, r, system, code, i + 1)
}

/// One that isn't an I/O register's either, or that an event comes due in.
#[inline(never)]
fn other_load<const SIZE: u32, const SIGNED: bool>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let Some(ahead) = system.usual_in_arm(cx, i) else {
        return cx.leave(i, Left::Step);
    };
    let raw = system.usual_read::<SIZE>(addr);
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    r[word.d as usize] = loaded::<SIZE, SIGNED>(raw, addr);
    if system.usual_done_in_arm(cx, word, i, ahead) {
        go_on(cx, r, system, code, i + 1)
    }
}

/// An STM outside work RAM, which goes on only to VRAM.
#[inline(never)]
fn stm_to_vram(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [from, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let count = word.s as u32;
    let now = cx.late.wrapping_add(i as u64 + 1);
    cx.catch_up(system, now);
    let back = (word.shift & BACK != 0).then_some((word.n as usize, moved));
    let Some(end) = system.stm_to_vram(r, [from, count, word.imm], now, cx.limit(word), back) else {
        return cx.leave(i, Left::Step);
    };
    cx.late = end.wrapping_sub(i as u64 + 1);
    cx.broken = i + 1;
    go_on(cx, r, system, code, i + 1)
}

/// A store to VRAM. Where an event waits, the usual way has it run first.
#[inline(never)]
fn vram_store<const SIZE: u32>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let now = cx.late.wrapping_add(i as u64 + 1);
    let value = r[word.d as usize];
    let Some(taken) = system.background_store::<SIZE>(addr, value, now, cx.limit(word)) else {
        return usual_store::<SIZE>(cx, r, system, code, i, [addr, moved]);
    };
    cx.late = cx.late.wrapping_add(taken);
    cx.broken = i + 1;
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    go_on(cx, r, system, code, i + 1)
}

/// A store to anywhere else but work RAM.
#[inline(never)]
fn usual_store<const SIZE: u32>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let now = cx.late.wrapping_add(i as u64 + 1);
    cx.catch_up(system, now);
    if !system.io_takes(addr, now, cx.limit(word)) {
        return other_store::<SIZE>(cx, r, system, code, i, [addr, moved]);
    }
    system.in_bios = cx.base == BIOS_BASE;
    let value = r[word.d as usize];
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    cx.late = cx.late.wrapping_add(1);
    cx.broken = i + 1;
    system.io_store::<SIZE>(addr, value, now);
    if system.dirty {
        return cx.leave(i + 1, Left::Dirty);
    }
    cx.look_ahead(system);
    if now + 1 + word.more as u64 >= cx.next {
        return cx.leave(i + 1, Left::Step);
    }
    go_on(cx, r, system, code, i + 1)
}

/// One that isn't an I/O register's either, or that an event comes due in.
#[inline(never)]
fn other_store<const SIZE: u32>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    i: usize,
    [addr, moved]: [u32; 2],
) {
    let word = &code[i % WORDS];
    let now = cx.late.wrapping_add(i as u64 + 1);
    let value = r[word.d as usize];
    if let Some(end) = system.picture_store::<SIZE>(addr, value, now, cx.limit(word)) {
        cx.late = end.wrapping_sub(i as u64 + 1);
        cx.broken = i + 1;
        if word.shift & BACK != 0 {
            r[word.n as usize] = moved;
        }
        return go_on(cx, r, system, code, i + 1);
    }
    let Some(ahead) = system.usual_in_arm(cx, i) else {
        return cx.leave(i, Left::Step);
    };
    system.usual_write::<SIZE>(addr, r[word.d as usize]);
    if word.shift & BACK != 0 {
        r[word.n as usize] = moved;
    }
    if system.usual_done_in_arm(cx, word, i, ahead) {
        go_on(cx, r, system, code, i + 1)
    }
}

/// What the instruction `word` of kind `K` does, one that only works on registers on no condition.
#[inline(always)]
fn alone<const K: usize>(cx: &mut Arm, r: &mut Registers, word: &Word, i: usize) {
    let kind = const { kind_of(K) };
    let (d, n, m) = (word.d as usize, word.n as usize, word.m as usize);
    macro_rules! put {
        ($operation:expr, $value:expr) => {{
            let value = $value;
            if !(8..=11).contains(&$operation) {
                r[d] = value;
            }
        }};
    }
    macro_rules! imm_s {
        ($operation:expr) => {{
            let carry = if word.amount == 2 { cx.flags.c } else { word.amount as u32 };
            put!($operation, flagged(&mut cx.flags, $operation, r[n], word.imm, carry));
        }};
    }
    macro_rules! reg_s {
        ($operation:expr) => {{
            let carry = cx.flags.c;
            put!($operation, flagged(&mut cx.flags, $operation, r[n], r[m], carry));
        }};
    }
    macro_rules! shifted_s {
        ($operation:expr) => {{
            let (b, carry) = operand(word, r[m], cx.flags.c);
            put!($operation, flagged(&mut cx.flags, $operation, r[n], b, carry));
        }};
    }
    macro_rules! kinds {
        (
            $($number:literal $imm:ident $reg:ident $shifted:ident $imms:ident $regs:ident $shifteds:ident,)*
            { $($rest:tt)* }
        ) => {
            match kind {
                $(
                    ArmKind::$imm => r[d] = plain($number, r[n], word.imm, cx.flags.c),
                    ArmKind::$reg => r[d] = plain($number, r[n], r[m], cx.flags.c),
                    ArmKind::$shifted => {
                        let b = offset(word, r[m], cx.flags.c);
                        r[d] = plain($number, r[n], b, cx.flags.c);
                    }
                    ArmKind::$imms => imm_s!($number),
                    ArmKind::$regs => reg_s!($number),
                    ArmKind::$shifteds => shifted_s!($number),
                )*
                $($rest)*
            }
        };
    }
    kinds! {
        0 AndI AndR AndX AndIs AndRs AndXs,
        1 EorI EorR EorX EorIs EorRs EorXs,
        2 SubI SubR SubX SubIs SubRs SubXs,
        3 RsbI RsbR RsbX RsbIs RsbRs RsbXs,
        4 AddI AddR AddX AddIs AddRs AddXs,
        5 AdcI AdcR AdcX AdcIs AdcRs AdcXs,
        6 SbcI SbcR SbcX SbcIs SbcRs SbcXs,
        7 RscI RscR RscX RscIs RscRs RscXs,
        12 OrrI OrrR OrrX OrrIs OrrRs OrrXs,
        13 MovI MovR MovX MovIs MovRs MovXs,
        14 BicI BicR BicX BicIs BicRs BicXs,
        15 MvnI MvnR MvnX MvnIs MvnRs MvnXs,
        {
        ArmKind::TstIs => imm_s!(8),
        ArmKind::TstRs => reg_s!(8),
        ArmKind::TstXs => shifted_s!(8),
        ArmKind::TeqIs => imm_s!(9),
        ArmKind::TeqRs => reg_s!(9),
        ArmKind::TeqXs => shifted_s!(9),
        ArmKind::CmpIs => imm_s!(10),
        ArmKind::CmpRs => reg_s!(10),
        ArmKind::CmpXs => shifted_s!(10),
        ArmKind::CmnIs => imm_s!(11),
        ArmKind::CmnRs => reg_s!(11),
        ArmKind::CmnXs => shifted_s!(11),
        ArmKind::Place => r[d] = (cx.here(i) + 8).wrapping_add(word.imm),
        _ => {}
        }
    }
}

/// The kind of what `RUNS` has at `at`.
const fn kind_of(at: usize) -> ArmKind {
    if at < ArmKind::ALL.len() { ArmKind::ALL[at] } else { ArmKind::Step }
}

/// `Run` for two instructions, the first of kind `K` and one that `alone` does, the second of
/// kind `THEN` and in the same line.
fn pair<const K: usize, const THEN: usize>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    word: &Word,
    i: usize,
) {
    // An unoptimised build would gain nothing from it, and take the compiler several GB more.
    if RETURNS {
        return RUNS[K](cx, r, system, code, word, i);
    }
    alone::<K>(cx, r, word, i);
    run::<THEN>(cx, r, system, code, &code[(i + 1) % WORDS], i + 1)
}

// What games have most of, in the mixing of their sound above all.
pairs!(in_a_row of ArmKind:
    [; BicI AddX AddI AddR AddIs AddRs SubI SubR SubIs SubRs AndI AndR OrrI OrrR
     MovI MovR MovX MovXs CmpIs CmpRs TstIs]
    [; BicI AddX AddI AddR AddIs AddRs SubI SubR SubIs SubRs AndI AndR OrrI OrrR
     MovI MovR MovX MovXs CmpIs CmpRs TstIs
     Beq Bne Bcs Bcc Bmi Bpl Bhi Bls Bge Blt Bgt Ble IfEq IfNe WhenEq WhenNe
     Mul Mla LdrPc Ldr Ldrb Ldrh Ldrsb LdrR LdrsbR Str Strb Strh StrR StrbR Ldm Stm Jump]);

/// What runs an instruction of kind `first` and all after it, the next in its line, if any, being
/// of kind `then`.
pub fn run_before(first: ArmKind, then: Option<ArmKind>) -> Run {
    then.and_then(|then| in_a_row(first as usize, then as usize)).unwrap_or(RUNS[first as usize])
}

/// `Run` for instructions of kind `K`.
#[inline(always)]
fn run<const K: usize>(
    cx: &mut Arm,
    r: &mut Registers,
    system: &mut System,
    code: &Code,
    word: &Word,
    i: usize,
) {
    let kind = const { kind_of(K) };
    let (d, n, m) = (word.d as usize, word.n as usize, word.m as usize);

    macro_rules! leave {
        ($left:expr) => {
            return cx.leave(i, $left)
        };
    }
    // The end of the match below says it too, but an unoptimised build compiles all of that for
    // each `K` that gets there.
    if const { RETURNS && kind_of(K) as u8 == ArmKind::Step as u8 } {
        leave!(Left::Step);
    }
    // Takes the instruction's fetch and `$more` cycles, unless an event may come due before the
    // next one that is timed.
    macro_rules! take {
        ($more:expr) => {{
            let late = cx.late.wrapping_add($more as u64);
            if late.wrapping_add((i + 1 + word.more as usize) as u64) >= cx.next {
                leave!(Left::Step);
            }
            cx.late = late;
        }};
    }
    macro_rules! put {
        ($operation:expr, $value:expr) => {{
            let value = $value;
            if !(8..=11).contains(&$operation) {
                r[d] = value;
            }
        }};
    }
    // Where a transfer goes, and what its base becomes.
    macro_rules! address {
        ($offset:expr) => {{
            let base = r[n];
            let moved = base.wrapping_add($offset);
            (if word.shift & POST != 0 { base } else { moved }, moved)
        }};
    }
    macro_rules! load {
        ($offset:expr, $size:expr, $signed:expr) => {{
            let (addr, moved) = address!($offset);
            let raw = match addr >> 24 {
                3 => {
                    take!(2);
                    let at = addr as usize & (IWRAM_SIZE - 1);
                    match $size {
                        4 => read32(&system.iwram[..], at),
                        2 => read16(&system.iwram[..], at) as u32,
                        _ => system.iwram[at] as u32,
                    }
                }
                2 => {
                    take!(if $size == 4 { EWRAM_32 } else { EWRAM_16 } + 1);
                    let at = addr as usize & (EWRAM_SIZE - 1);
                    match $size {
                        4 => read32(&system.ewram[..], at),
                        2 => read16(&system.ewram[..], at) as u32,
                        _ => system.ewram[at] as u32,
                    }
                }
                8..=0xC => {
                    return cart_load::<$size, $signed>(cx, r, system, code, i, [addr, moved]);
                }
                _ => return usual_load::<$size, $signed>(cx, r, system, code, i, [addr, moved]),
            };
            if word.shift & BACK != 0 {
                r[n] = moved;
            }
            r[d] = loaded::<$size, $signed>(raw, addr);
            cx.broken = i + 1;
        }};
    }
    macro_rules! store {
        ($offset:expr, $size:expr) => {{
            let (addr, moved) = address!($offset);
            let value = r[d];
            let mut over_code = false;
            match addr >> 24 {
                3 => {
                    let at = addr as usize & (IWRAM_SIZE - 1);
                    over_code = system.code_lines[at / 64] != 0;
                    if over_code && cx.reaches_ahead(i, addr, 1) {
                        leave!(Left::Step);
                    }
                    take!(1);
                    match $size {
                        4 => write32(&mut system.iwram[..], at, value),
                        2 => write16(&mut system.iwram[..], at, value as u16),
                        _ => system.iwram[at] = value as u8,
                    }
                    if over_code {
                        system.over_code(at);
                    }
                }
                2 => {
                    take!(if $size == 4 { EWRAM_32 } else { EWRAM_16 });
                    let at = addr as usize & (EWRAM_SIZE - 1);
                    match $size {
                        4 => write32(&mut system.ewram[..], at, value),
                        2 => write16(&mut system.ewram[..], at, value as u16),
                        _ => system.ewram[at] = value as u8,
                    }
                }
                6 if $size != 1 => {
                    return vram_store::<$size>(cx, r, system, code, i, [addr, moved]);
                }
                _ => return usual_store::<$size>(cx, r, system, code, i, [addr, moved]),
            }
            if word.shift & BACK != 0 {
                r[n] = moved;
            }
            cx.broken = i + 1;
            if over_code {
                cx.at = i + 1;
                cx.out = Out::Go;
                return;
            }
        }};
    }
    macro_rules! jump {
        // `$cycles` is what it takes with its fetch and the two after.
        ($to:expr, $cycles:expr, $then:expr) => {{
            let goes: u32 = $to;
            // More than any row at the other end takes: none goes on past its line.
            let longest = LINE as u64 + $cycles;
            let now = cx.late.wrapping_add(i as u64);
            let offset = goes.wrapping_sub(cx.base);
            let stays = offset < IWRAM_SIZE as u32;
            if !is_quick(goes) || goes & 3 != 0 || now + longest >= cx.next {
                leave!(Left::Step);
            }
            $then;
            let from = cx.here(i);
            let into = if stays {
                offset as usize / 4
            } else {
                if cx.base == BIOS_BASE {
                    // The last it fetched there stays what reads of the BIOS give.
                    system.bios_latch = system.code_at(from + 4)[1];
                }
                cx.go_to(goes)
            };
            cx.late = (now + $cycles).wrapping_sub(into as u64);
            cx.broken = NOWHERE;
            if goes < from && from - goes <= LOOP_SPAN && cx.watch.due(goes + 8) {
                return cx.leave(into, Left::Loop);
            }
            return go_on(cx, r, system, code, into);
        }};
        ($to:expr, $then:expr) => {
            jump!($to, 3, $then)
        };
    }
    match kind {
        _ if K <= ArmKind::Place as usize => alone::<K>(cx, r, word, i),
        ArmKind::Enter | ArmKind::EnterIf => {
            if cx.late.wrapping_add((i + 1 + word.more as usize) as u64) >= cx.next {
                leave!(Left::Step);
            }
            let run = if kind == ArmKind::Enter { word.real } else { RUNS[word.kind as usize] };
            return run(cx, r, system, code, word, i);
        }
        ArmKind::By => {
            take!(1);
            cx.broken = i + 1;
            let amount = r[word.s as usize] & 0xFF;
            let (b, carry) = shift_by(word.shift, r[m], amount, cx.flags.c);
            let operation = word.imm & 15;
            if word.imm & 16 != 0 {
                put!(operation, flagged(&mut cx.flags, operation, r[n], b, carry));
            } else {
                r[d] = plain(operation, r[n], b, cx.flags.c);
            }
        }
        ArmKind::Mul | ArmKind::Mla => {
            let adds = kind == ArmKind::Mla;
            let by = r[word.s as usize];
            take!(multiply::cycles(by, true) + adds as u32);
            let more = if adds { r[n] } else { 0 };
            let result = r[m].wrapping_mul(by).wrapping_add(more);
            if word.imm != 0 {
                cx.flags.c = multiply::carry(Flavor::Short, r[m], by, more as u64) as u32;
                cx.flags.nz(result);
            }
            r[d] = result;
            cx.broken = i + 1;
        }
        ArmKind::Long => {
            let (sets, adds) = (word.imm & 1 != 0, word.imm & 2 != 0);
            let signed = word.imm & 4 != 0;
            let (by, times) = (r[word.s as usize], r[m]);
            take!(multiply::cycles(by, signed) + 1 + adds as u32);
            let product = if signed {
                (times as i32 as i64).wrapping_mul(by as i32 as i64) as u64
            } else {
                times as u64 * by as u64
            };
            let more = if adds { (r[n] as u64) << 32 | r[d] as u64 } else { 0 };
            let result = product.wrapping_add(more);
            if sets {
                let flavor = if signed { Flavor::LongSigned } else { Flavor::LongUnsigned };
                cx.flags.n = (result >> 32) as u32;
                cx.flags.z = (result != 0) as u32;
                cx.flags.c = multiply::carry(flavor, times, by, more) as u32;
            }
            r[d] = result as u32;
            r[n] = (result >> 32) as u32;
            cx.broken = i + 1;
        }
        ArmKind::LdrPc => {
            let addr = (cx.here(i) + 8).wrapping_add(word.imm);
            if addr >> 24 != 3 {
                return usual_load::<4, false>(cx, r, system, code, i, [addr, addr]);
            }
            take!(2);
            r[d] = word_at(&system.iwram, addr).rotate_right((addr & 3) * 8);
            cx.broken = i + 1;
        }
        ArmKind::Ldr => load!(word.imm, 4, false),
        ArmKind::Ldrb => load!(word.imm, 1, false),
        ArmKind::Str => store!(word.imm, 4),
        ArmKind::Strb => store!(word.imm, 1),
        ArmKind::LdrR => load!(offset(word, r[m], cx.flags.c), 4, false),
        ArmKind::LdrbR => load!(offset(word, r[m], cx.flags.c), 1, false),
        ArmKind::StrR => store!(offset(word, r[m], cx.flags.c), 4),
        ArmKind::StrbR => store!(offset(word, r[m], cx.flags.c), 1),
        ArmKind::Ldrh => load!(word.imm, 2, false),
        ArmKind::Ldrsb => load!(word.imm, 1, true),
        ArmKind::Ldrsh => load!(word.imm, 2, true),
        ArmKind::Strh => store!(word.imm, 2),
        ArmKind::LdrhR => load!(offset(word, r[m], cx.flags.c), 2, false),
        ArmKind::LdrsbR => load!(offset(word, r[m], cx.flags.c), 1, true),
        ArmKind::LdrshR => load!(offset(word, r[m], cx.flags.c), 2, true),
        ArmKind::StrhR => store!(offset(word, r[m], cx.flags.c), 2),
        ArmKind::Ldm | ArmKind::Stm => {
            // Most are of the stack, in IWRAM and with no code near.
            let count = word.s as usize;
            let (from, moved) = block(word, r[n]);
            let at = from as usize & (IWRAM_SIZE - 4);
            let loads = kind == ArmKind::Ldm;
            let lines = &system.code_lines;
            if from >> 24 != 3
                || word.shift & ODD != 0
                || at + count * 4 > IWRAM_SIZE
                || !loads
                    && lines[at / 64 % lines.len()]
                        | lines[(at + count * 4 - 4) / 64 % lines.len()]
                        != 0
            {
                return if loads {
                    run::<{ ArmKind::AnyLdm as usize }>(cx, r, system, code, word, i)
                } else {
                    run::<{ ArmKind::AnyStm as usize }>(cx, r, system, code, word, i)
                };
            }
            take!(count + loads as usize);
            let words = system.iwram[at..at + count * 4].as_chunks_mut::<4>().0;
            let mut list = word.imm;
            if word.shift & BACK != 0 && loads {
                r[n] = moved;
            }
            for word in words {
                let register = list.trailing_zeros() as u8 as usize;
                if loads {
                    r[register] = u32::from_le_bytes(*word);
                } else {
                    *word = r[register].to_le_bytes();
                }
                list &= list.wrapping_sub(1);
            }
            if word.shift & BACK != 0 && !loads {
                r[n] = moved;
            }
            cx.broken = i + 1;
        }
        ArmKind::AnyLdm | ArmKind::AnyStm | ArmKind::LdmJump => {
            let loads = kind != ArmKind::AnyStm;
            let count = word.s as u32;
            let (from, moved) = block(word, r[n]);
            let last = from.wrapping_add((count - 1) * 4);
            let inner = from >> 24 == 3;
            if last >> 24 != from >> 24 || !inner && from >> 24 != 2 {
                if loads {
                    leave!(Left::Step);
                }
                return stm_to_vram(cx, r, system, code, i, [from, moved]);
            }
            let lines = &system.code_lines;
            let over_code = !loads
                && inner
                && lines[from as usize / 64 % lines.len()] | lines[last as usize / 64 % lines.len()]
                    != 0;
            if over_code && cx.reaches_ahead(i, from, count) {
                leave!(Left::Step);
            }
            let cycles = count as u64 * if inner { 1 } else { EWRAM_32 };
            if kind == ArmKind::LdmJump {
                let (memory, mask) = if inner {
                    (&system.iwram[..], IWRAM_SIZE - 1)
                } else {
                    (&system.ewram[..], EWRAM_SIZE - 1)
                };
                let goes = read32(memory, last as usize & mask);
                jump!(goes, 4 + cycles, {
                    if word.shift & BACK != 0 {
                        r[n] = moved;
                    }
                    let (mut addr, mut list) = (from, word.imm & 0x7FFF);
                    while list != 0 {
                        r[list.trailing_zeros() as u8 as usize] =
                            read32(memory, addr as usize & mask);
                        list &= list - 1;
                        addr = addr.wrapping_add(4);
                    }
                });
            }
            take!(cycles + loads as u64);
            let (memory, mask) = if inner {
                (&mut system.iwram[..], IWRAM_SIZE - 1)
            } else {
                (&mut system.ewram[..], EWRAM_SIZE - 1)
            };
            let back = word.shift & BACK != 0;
            let (mut addr, mut list) = (from, word.imm);
            if loads {
                if back {
                    r[n] = moved;
                }
                while list != 0 {
                    r[list.trailing_zeros() as u8 as usize] = read32(memory, addr as usize & mask);
                    list &= list - 1;
                    addr = addr.wrapping_add(4);
                }
            } else {
                while list != 0 {
                    let value = r[list.trailing_zeros() as u8 as usize];
                    write32(memory, addr as usize & mask, value);
                    // The base is written back once the first is stored.
                    if back {
                        r[n] = moved;
                    }
                    list &= list - 1;
                    addr = addr.wrapping_add(4);
                }
            }
            cx.broken = i + 1;
            if over_code {
                system.over_code(from as usize);
                system.over_code(last as usize);
                cx.at = i + 1;
                cx.out = Out::Go;
                return;
            }
        }
        ArmKind::B => jump!((cx.here(i) + 8).wrapping_add(word.imm), ()),
        ArmKind::Bl => {
            let back = cx.here(i) + 4;
            jump!((back + 4).wrapping_add(word.imm), r[14] = back);
        }
        ArmKind::Jump => jump!(r[m], ()),
        ArmKind::Return => {
            let Some(back) = cx.saved() else {
                leave!(Left::Step);
            };
            // One it lets in is taken before what it goes back to.
            let lets_in = back & cpu::I == 0;
            if lets_in && system.ime && system.irq_waiting() {
                leave!(Left::Step);
            }
            jump!(r[n].wrapping_sub(word.imm), {
                system.masked &= !lets_in;
                cx.restore(r, back);
            });
        }
        ArmKind::LdrJump => {
            let (addr, moved) = address!(word.imm);
            let (goes, wait) = match addr >> 24 {
                3 => (word_at(&system.iwram, addr), 1),
                2 => (read32(&system.ewram[..], addr as usize & (EWRAM_SIZE - 1)), EWRAM_32),
                _ => leave!(Left::Step),
            };
            jump!(goes.rotate_right((addr & 3) * 8), 4 + wait, {
                if word.shift & BACK != 0 {
                    r[n] = moved;
                }
            });
        }
        ArmKind::Step => leave!(Left::Step),
        ArmKind::Look => {
            cx.at = i;
            cx.out = Out::Look;
            return;
        }
        // What is left is on a condition.
        _ => {
            let kind = kind as u32;
            if kind >= ArmKind::Beq as u32 {
                if cx.flags.passes(kind.wrapping_sub(ArmKind::Beq as u32)) {
                    jump!((cx.here(i) + 8).wrapping_add(word.imm), ());
                }
                take!(0);
            } else if kind >= ArmKind::WhenEq as u32 {
                if cx.flags.passes(kind.wrapping_sub(ArmKind::WhenEq as u32)) {
                    return (word.real)(cx, r, system, code, word, i);
                }
                take!(0);
            } else if cx.flags.passes(kind.wrapping_sub(ArmKind::IfEq as u32)) {
                return (word.real)(cx, r, system, code, word, i);
            }
        }
    }
    go_on(cx, r, system, code, i + 1)
}

#[cfg(test)]
mod tests {
    use crate::Gba;
    use crate::bus::{Access, Bus};

    /// Takes the jump at `at`, the quick way if that does it and otherwise a step: where r15,
    /// what was fetched and the clock are after.
    fn jump(gba: &mut Gba, at: u32, quick: bool) -> (u32, [u32; 2], u64) {
        gba.cpu.set_cpsr(0xDF);
        gba.cpu.r[15] = at;
        gba.cpu.flush(&mut gba.system);
        if quick {
            gba.run_arm();
        }
        if gba.cpu.r[15] == at + 8 {
            gba.cpu.step(&mut gba.system);
        }
        (gba.cpu.r[15], gba.cpu.pipe, gba.system.now)
    }

    /// One whose two fetches aren't both in IWRAM or in the BIOS goes as `step` has it.
    #[test]
    fn jumps_to_the_edges_of_the_memories() {
        for goes in [0x3FF8, 0x3FFC, 0x4000, 0x03FF_FFFC, 0x0400_0000, 0xFFFF_8000, 0xFFFF_FFF8] {
            let from_iwram = |quick| {
                let mut gba = Gba::new(vec![0; 0x200], None, 48_000);
                gba.system.write32(0x0300_0100, 0xE12F_FF10, Access::NONSEQ); // bx r0
                gba.cpu.r[0] = goes;
                jump(&mut gba, 0x0300_0100, quick)
            };
            assert_eq!(from_iwram(true), from_iwram(false), "{goes:X} from IWRAM");
            // `ldr pc, [r0, #-4]`, which takes an interrupt to its handler.
            let from_bios = |quick| {
                let mut gba = Gba::new(vec![0; 0x200], None, 48_000);
                gba.system.write32(0x0300_7FFC, goes, Access::NONSEQ);
                gba.cpu.r[0] = 0x0400_0000;
                jump(&mut gba, 0x134, quick)
            };
            assert_eq!(from_bios(true), from_bios(false), "{goes:X} from the BIOS");
        }
    }
}
