//! Thumb code in the cartridge and IWRAM.

use super::super::*;
use super::decode::{Code, FAR, Kind, LOOPS, MOST, Op, Ops, PAGE, QUIET, forget_changed};
use super::times::{Clock, END, NONSEQ, Times};
use super::{AT_ONCE, Flags, Left, RETURNS, Registers};
use super::{pairs, places, shift_by, table};
use crate::cpu;
use crate::idle::{LOOP_SPAN, LoopWatch};
use intact_arm::cpu::multiply::{self, Flavor};

/// Where in IWRAM Thumb code is quick: in any of its copies but the last, past whose end is
/// something else.
const INNER_CODE: std::ops::Range<u32> = 0x0300_0000..0x03FF_8000;

/// Whether a list of `count` words from `addr` on is in IWRAM, or else in EWRAM; `None` for
/// anywhere else.
#[inline(always)]
fn block(addr: u32, count: u32) -> Option<bool> {
    if addr.wrapping_add((count - 1) * 4) >> 24 != addr >> 24 {
        return None;
    }
    match addr >> 24 {
        3 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// The time it takes there.
#[inline(always)]
fn block_time(addr: u32, count: u32) -> u64 {
    count as u64 * if addr >> 24 == 3 { 1 } else { EWRAM_32 }
}

/// Loads the registers in `list` from the words at `addr` on.
#[inline(always)]
fn pop(r: &mut Registers, memory: &[u8], mask: usize, mut addr: u32, mut list: u32) {
    while list != 0 {
        r[list.trailing_zeros() as u8 as usize] = read32(memory, addr as usize & mask);
        list &= list - 1;
        addr = addr.wrapping_add(4);
    }
}

/// What comes after a row.
#[derive(Clone, Copy)]
enum Out {
    /// To go on at `Thumb::to`.
    Go,
    /// The quick way ends at `Thumb::to`, a loop's start.
    Loop,
    /// It ends before instruction `Thumb::at`.
    Leave(Left),
    /// The page ends, or an unoptimised build goes on at `Thumb::at`.
    End,
    Next,
}

/// What an instruction works on besides the registers.
pub struct Thumb<'a> {
    system: &'a mut System,
    /// The clock once an instruction's function returns.
    clock: Clock,
    flags: Flags,
    times: &'a Times,
    /// When the next event comes due that shows, as `System::shown_next` has it, and a time up to
    /// which no row can reach it; or `until`, which is as far as this goes at once.
    next: u64,
    until: u64,
    near: Clock,
    /// `System::cart_restart`, which nothing asks while the buffer reads on.
    restart: bool,
    /// The time a word from the cartridge takes.
    word: u64,
    /// Whether the code is in IWRAM, whose fetches leave the cartridge and its buffer alone.
    inner: bool,
    /// The start of the code's memory, the cartridge or a copy of IWRAM, as its addresses have it,
    /// and how much of it there is.
    region: u32,
    size: u32,
    /// Where the page starts in there.
    page_at: u32,
    out: Out,
    at: usize,
    to: u32,
    /// What was fetched ahead of an access the usual way, and whether the bus is already as the
    /// last instruction left it.
    ahead: [u32; 2],
    bus_kept: bool,
    watch: &'a mut LoopWatch,
}

impl Thumb<'_> {
    #[inline(always)]
    fn leave(&mut self, i: usize, clock: Clock, left: Left) {
        self.out = Out::Leave(left);
        self.at = i;
        self.clock = clock;
    }

    /// Whether no event comes due within `run` instructions that only work on registers, and a
    /// fetch, from `clock` on.
    #[inline(always)]
    fn clear(&self, clock: Clock, run: u8) -> bool {
        !clock.reaches(self.near) || clock.now() + self.times.longest(run) < self.next
    }

    /// Looks up when that is.
    #[inline(always)]
    fn look_ahead(&mut self) {
        self.next = self.system.shown_next().min(self.until);
        self.near = Clock::before(self.next.saturating_sub(self.times.longest(MOST)));
    }

    /// Before when the instruction `op` has to end for those after it to be clear.
    #[inline(always)]
    fn limit(&self, op: &Op) -> u64 {
        self.next.saturating_sub(self.times.longest(op.c))
    }

    /// Has the events run that have come due by the `now` of an access that could tell.
    #[inline(always)]
    fn catch_up(&mut self, now: u64) {
        if now >= self.system.next && now < self.next {
            self.system.catch_up(now);
            self.look_ahead();
        }
    }

    /// Readies the bus for an access the usual way by the instruction at `i`; false if an event
    /// comes due first.
    #[inline(always)]
    fn usual(&mut self, i: usize, clock: Clock) -> bool {
        let to = self.times.row(clock);
        let system = &mut *self.system;
        if to.now() >= system.next {
            return false;
        }
        let next = self.region + self.page_at + i as u32 * 2 + 6;
        system.now = to.now();
        if !self.inner {
            if system.waitcnt & PREFETCH != 0 {
                system.prefetch.put(next, self.times.base(to));
            }
            system.cart_restart = self.restart;
        }
        self.ahead = system.thumb_fetched(next, self.inner);
        true
    }

    /// Takes the clock and the buffer back after it; `None` to not go on.
    #[inline(always)]
    fn usual_done(&mut self, op: &Op, i: usize) -> Option<Clock> {
        let system = &*self.system;
        let base = if !self.inner && system.waitcnt & PREFETCH != 0 {
            system.prefetch.at(self.region + self.page_at + i as u32 * 2 + 6)
        } else {
            None
        };
        let clock = self.times.clock(system.now, base, false);
        // With the bus kept as it is, only the time and that the next fetch doesn't follow count.
        let kept = self.times.stopped(system.now);
        self.restart = !self.inner && system.cart_restart;
        let dirty = system.dirty;
        if let Some(clock) = clock
            && !dirty
            && !(self.inner && system.code_changed)
            && (!self.restart || base.is_some())
        {
            self.look_ahead();
            if self.clear(clock, op.c) {
                return Some(clock);
            }
            self.leave(i + 1, clock, Left::Step);
            return None;
        }
        self.bus_kept = true;
        self.leave(i + 1, kept, if dirty { Left::Dirty } else { Left::Step });
        None
    }
}

/// Runs an instruction, the `i`th of the page, and those after it until `Thumb::out` says why
/// not to go on. No more than six arguments: all then are in registers on x86-64 too, as a call
/// that is to be a jump needs.
pub type Run = fn(&mut Thumb, &mut Registers, &Ops, &Op, usize, Clock);

pub static RUNS: [Run; 256] = table!(run);

/// What runs the first instruction of a line, if it only works on registers: the line before knew
/// neither it nor how many come after it.
pub const ENTER: Run = enter;

fn enter(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    op: &Op,
    i: usize,
    clock: Clock,
) {
    let clock = if clock.begun() > 0 { cx.times.row(clock.back()) } else { clock };
    if clock.reaches(cx.near) {
        return cx.leave(i, clock, Left::Step);
    }
    RUNS[op.kind as usize](cx, r, ops, op, i, clock)
}

/// Goes on with the instruction at `i`.
#[inline(always)]
fn go_on(cx: &mut Thumb, r: &mut Registers, ops: &Ops, i: usize, clock: Clock) {
    if RETURNS {
        cx.out = Out::Next;
        cx.at = i;
        cx.clock = clock;
        return;
    }
    // Always there: none goes on from the one past the page.
    if let Some(op) = ops.get(i) {
        (op.run)(cx, r, ops, op, i, clock)
    }
}

impl crate::Gba {
    /// Whether r15 is where `run_thumb` can take over.
    #[inline(always)]
    pub fn thumb_is_quick(&self) -> bool {
        let pc = self.cpu.r[15];
        self.cpu.thumb()
            && ((0x0800_0000..0x0D00_0000).contains(&pc) || INNER_CODE.contains(&pc))
    }

    /// Runs Thumb code in the cartridge or IWRAM until something is for `Cpu::step`, with no
    /// transfer waiting and `dirty` clear.
    #[inline(always)]
    pub fn run_thumb(&mut self) -> Left {
        if self.cpu.r[15] < INNER_CODE.end {
            self.run_thumb_in::<true>()
        } else {
            self.run_thumb_in::<false>()
        }
    }

    /// Does it for IWRAM if `INNER`, or else for the cartridge.
    #[inline(never)]
    fn run_thumb_in<const INNER: bool>(&mut self) -> Left {
        let Self { cpu, system, code, watch, .. } = self;
        let (region, size) = match cpu.r[15] {
            pc if INNER => (pc & !(IWRAM_SIZE as u32 - 1), IWRAM_SIZE as u32),
            // From 0x0D000000 on may be an EEPROM.
            pc if pc >= 0x0C00_0000 => (0x0C00_0000, 0x100_0000),
            pc => (pc & 0xFE00_0000, 0x200_0000),
        };
        // Where the instruction to run is, from the start of the memory.
        let mut pos = (cpu.r[15] - region).wrapping_sub(4);
        let entered = system.now;
        // An odd r15 stays odd.
        if entered >= END || cpu.r[15] & 1 != 0 {
            return Left::Step;
        }
        let waits = system.waits[(region >> 24) as usize];
        let buffered = !INNER && system.waitcnt & PREFETCH != 0;
        let base = if buffered {
            match system.prefetch.ready(cpu.r[15], waits.s16 as u64) {
                Some((ahead, base)) => ahead.then_some(base),
                None => return Left::Step,
            }
        } else {
            None
        };
        // The cartridge's fresh start is out of sequence too.
        let follows = cpu.fetch.sequential() && (INNER || base.is_some() || !system.cart_restart);
        let Code { pages, words, inner, times, inner_times, registers } = code;
        let times = if INNER { inner_times } else { times };
        if INNER {
            times.set(1, 1, false);
        } else {
            times.set(waits.n16, waits.s16, buffered);
        }
        let Some(clock) = times.clock(entered, base, follows) else {
            return Left::Step;
        };
        // What was fetched ahead is what runs, whatever the memory has.
        let there = if INNER {
            let ahead = system.iwram.get(pos as usize..).and_then(|code| code.first_chunk());
            ahead.map(|code| u32::from_le_bytes(*code))
        } else {
            system.cart.rom16_pair(pos)
        };
        if there != Some(cpu.pipe[0] | cpu.pipe[1] << 16) {
            return Left::Step;
        }
        // A half of the bus that something else has left there stays through one more fetch.
        if INNER && system.open_bus != both(cpu.r[15], cpu.pipe) {
            return Left::Step;
        }
        let restart = system.cart_restart && base.is_some();
        let mut cx = Thumb {
            system,
            clock,
            flags: Flags::of(cpu.cpsr),
            times,
            next: 0,
            until: entered + AT_ONCE,
            near: clock,
            restart,
            word: waits.n32 as u64,
            inner: INNER,
            region,
            size,
            page_at: 0,
            out: Out::Go,
            at: 0,
            to: 0,
            ahead: [0; 2],
            bus_kept: false,
            watch,
        };
        cx.look_ahead();
        let r = &mut **registers;
        r[..16].copy_from_slice(&cpu.r);

        let left = loop {
            let page = pos as usize / (PAGE * 2);
            if pos >= size {
                break Left::Step;
            }
            let page_of = if INNER {
                forget_changed(words, inner, cx.system);
                inner.get(cx.system, pos as usize)
            } else {
                pages.get(&cx.system.cart.rom, pos as usize)
            };
            let Some(page_of) = page_of else {
                break Left::Step;
            };
            cx.page_at = (page * PAGE * 2) as u32;
            let mut i = (pos as usize / 2) % PAGE;
            if !cx.clear(cx.clock, page_of.runs[i]) {
                break Left::Step;
            }
            let left = loop {
                let op = &page_of.ops[i];
                let clock = cx.clock;
                (op.run)(&mut cx, r, &page_of.ops, op, i, clock);
                i = cx.at;
                match cx.out {
                    Out::Next => {}
                    Out::Leave(left) => break Some(left),
                    Out::End | Out::Go | Out::Loop => break None,
                }
            };
            match cx.out {
                Out::Go => {
                    pos = cx.to;
                    continue;
                }
                Out::Loop => {
                    pos = cx.to;
                    break Left::Loop;
                }
                _ => {}
            }
            if cx.clock.begun() > 0 {
                cx.clock = cx.times.row(cx.clock.back());
            }
            pos = cx.page_at + i as u32 * 2;
            if let Some(left) = left {
                break left;
            }
        };
        let clock = cx.clock;
        let pc = region + pos + 4;
        let system = &mut *cx.system;
        if clock.now() == entered && !cx.bus_kept {
            // Nothing has run; but `catch_up` may have moved the clock for an instruction that then
            // was left to `step`.
            system.now = entered;
            return left;
        }
        cpu.r[..15].copy_from_slice(&r[..15]);
        cpu.r[15] = pc;
        cpu.cpsr = cx.flags.put(cpu.cpsr);
        cpu.fetch = if clock.follows() { Access::SEQ } else { Access::NONSEQ }.code();
        cpu.ran_on(left == Left::Loop);
        // Whatever is fetched next follows on.
        system.refilled = u32::MAX;
        cpu.pipe = cx.ahead;
        if !cx.bus_kept {
            cpu.pipe = system.thumb_fetched(pc, INNER);
            system.now = clock.now();
            if buffered {
                system.prefetch.put(pc, cx.times.base(clock));
            }
            if !INNER {
                system.cart_restart = cx.restart;
            }
            system.catch_up(clock.now());
        }
        debug_assert!(cpu.cpsr & cpu::T != 0);
        left
    }
}

/// A load from the cartridge.
#[inline(never)]
fn cart_load<const SIZE: u32, const SIGNED: bool>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let waits = cx.system.waits[(addr >> 24) as usize & 15];
    let cycles = if SIZE == 4 { waits.n32 } else { waits.n16 } as u64 + 1;
    let to = if cx.inner {
        let to = cx.times.row(clock);
        let end = to.now() + cycles + 1;
        if end >= cx.limit(op).min(cx.system.next) || cx.system.dma_pending != 0 {
            return usual_load::<SIZE, SIGNED>(cx, r, ops, i, addr, clock);
        }
        cx.system.cart_restart = false;
        cx.times.later(to, cycles + cx.system.prefetch.stop(to.now()) as u64, NONSEQ)
    } else {
        let to = cx.times.data(clock, cycles);
        if !cx.clear(to, op.c) {
            return cx.leave(i, clock, Left::Step);
        }
        cx.restart = false;
        to
    };
    let raw = match SIZE {
        4 => cx.system.cart.rom32(addr),
        2 => cx.system.cart.rom16(addr) as u32,
        _ => cx.system.cart.rom16(addr) as u32 >> ((addr & 1) * 8) & 0xFF,
    };
    r[op.a as usize] = loaded::<SIZE, SIGNED>(raw, addr);
    go_on(cx, r, ops, i + 1, to)
}

/// A byte from what the battery keeps, which is on the cartridge's bus too.
#[inline(never)]
fn backup_load<const SIGNED: bool>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let cycles = cx.system.waits[(addr >> 24) as usize & 15].n16 as u64 + 1;
    let to = cx.times.row(clock);
    let (now, limit) = (to.now(), cx.limit(op).min(cx.system.next));
    // The prefetch buffer may hold it up for a cycle; and a fresh start of the cartridge is still
    // to come after it.
    if now + cycles + 1 >= limit || cx.system.dma_pending != 0 || cx.restart {
        return usual_load::<1, SIGNED>(cx, r, ops, i, addr, clock);
    }
    let to = if cx.inner {
        cx.times.later(to, cycles + cx.system.prefetch.stop(now) as u64, NONSEQ)
    } else {
        cx.times.data(clock, cycles)
    };
    r[op.a as usize] = loaded::<1, SIGNED>(cx.system.sram_read(addr) as u32, addr);
    go_on(cx, r, ops, i + 1, to)
}

/// A load from `addr` that is neither work RAM's nor the cartridge's.
#[inline(never)]
fn usual_load<const SIZE: u32, const SIGNED: bool>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let to = cx.times.row(clock);
    let next = cx.region + cx.page_at + i as u32 * 2 + 6;
    cx.catch_up(to.now());
    let limit = cx.limit(op);
    let system = &mut *cx.system;
    if system.io_is_quick(addr, to.now(), limit) {
        system.thumb_fetched(next, cx.inner);
        r[op.a as usize] = loaded::<SIZE, SIGNED>(system.io_load::<SIZE>(addr, to.now()), addr);
        return go_on(cx, r, ops, i + 1, cx.times.later(to, 2, NONSEQ));
    }
    if !cx.usual(i, clock) {
        return cx.leave(i, clock, Left::Step);
    }
    r[op.a as usize] = loaded::<SIZE, SIGNED>(cx.system.usual_read::<SIZE>(addr), addr);
    if let Some(clock) = cx.usual_done(op, i) {
        go_on(cx, r, ops, i + 1, clock)
    }
}

/// An STMIA outside work RAM, which goes on only to VRAM.
#[inline(never)]
fn stmia_to_vram(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    from: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let (count, base) = (op.a as u32, op.b as usize);
    let to = cx.times.row(clock);
    cx.catch_up(to.now());
    let limit = cx.limit(op);
    let back = Some((base, from.wrapping_add(count * 4)));
    let Some(end) = cx.system.stm_to_vram(r, [from, count, op.imm], to.now(), limit, back) else {
        return cx.leave(i, clock, Left::Step);
    };
    let clock = cx.times.later(to, end - to.now(), NONSEQ);
    go_on(cx, r, ops, i + 1, clock)
}

/// A store to VRAM. Where an event waits, the usual way has it run first.
#[inline(never)]
fn vram_store<const SIZE: u32>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    // Always there; the other way would have it make room on the stack.
    let Some(op) = ops.get(i) else {
        return;
    };
    let to = cx.times.row(clock);
    let (now, limit) = (to.now(), cx.limit(op));
    let Some(taken) = cx.system.background_store::<SIZE>(addr, r[op.a as usize], now, limit) else {
        return usual_store::<SIZE>(cx, r, ops, i, addr, clock);
    };
    // Two ways, for the processor to go on from the usual one before it has the wait.
    if taken == if SIZE == 4 { 2 } else { 1 } {
        let clock = cx.times.later(to, if SIZE == 4 { 2 } else { 1 }, NONSEQ);
        return go_on(cx, r, ops, i + 1, clock);
    }
    let clock = cx.times.later(to, taken, NONSEQ);
    go_on(cx, r, ops, i + 1, clock)
}

/// A store outside work RAM.
#[inline(never)]
fn usual_store<const SIZE: u32>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let to = cx.times.row(clock);
    cx.catch_up(to.now());
    if !cx.system.io_takes(addr, to.now(), cx.limit(op)) {
        return other_store::<SIZE>(cx, r, ops, i, addr, clock);
    }
    cx.system.in_bios = false;
    cx.system.io_store::<SIZE>(addr, r[op.a as usize], to.now());
    let clock = cx.times.later(to, 1, NONSEQ);
    if cx.system.dirty {
        return cx.leave(i + 1, clock, Left::Dirty);
    }
    cx.look_ahead();
    if !cx.clear(clock, op.c) {
        return cx.leave(i + 1, clock, Left::Step);
    }
    go_on(cx, r, ops, i + 1, clock)
}

/// One that isn't to an I/O register either, or that an event comes due in.
#[inline(never)]
fn other_store<const SIZE: u32>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    i: usize,
    addr: u32,
    clock: Clock,
) {
    let op = &ops[i];
    let to = cx.times.row(clock);
    let limit = cx.limit(op);
    if let Some(end) = cx.system.picture_store::<SIZE>(addr, r[op.a as usize], to.now(), limit) {
        let clock = cx.times.later(to, end - to.now(), NONSEQ);
        return go_on(cx, r, ops, i + 1, clock);
    }
    if !cx.usual(i, clock) {
        return cx.leave(i, clock, Left::Step);
    }
    cx.system.usual_write::<SIZE>(addr, r[op.a as usize]);
    if let Some(clock) = cx.usual_done(op, i) {
        go_on(cx, r, ops, i + 1, clock)
    }
}

/// The kind of what `RUNS` has at `at`.
const fn kind_of(at: usize) -> Kind {
    if at < Kind::ALL.len() || at >= QUIET && at - QUIET < Kind::FirstTimed as usize {
        Kind::ALL[at % QUIET]
    } else {
        Kind::Step
    }
}

/// What the instruction `op` of kind `K` does, one that only works on registers.
#[inline(always)]
fn alone<const K: usize>(cx: &mut Thumb, r: &mut Registers, op: &Op) {
    let kind = const { kind_of(K) };
    let (a, b, imm) = (op.a as usize, op.b as usize, op.imm);
    // Flags that nothing asks for are left as they were.
    let mut unasked = cx.flags;
    let flags = if K >= QUIET { &mut unasked } else { &mut cx.flags };
    match kind {
        Kind::Lsl => {
            let value = r[b];
            flags.c = value >> (32 - imm & 31) & 1;
            r[a] = value << (imm & 31);
            flags.nz(r[a]);
        }
        Kind::Lsr => {
            let value = r[b];
            flags.c = value >> (imm - 1 & 31) & 1;
            r[a] = (value as u64 >> (imm & 63)) as u32;
            flags.nz(r[a]);
        }
        Kind::Asr => {
            let value = r[b];
            flags.c = value >> (imm - 1 & 31) & 1;
            r[a] = (value as i32 as i64 >> (imm & 63)) as u32;
            flags.nz(r[a]);
        }
        Kind::Movs => {
            r[a] = r[b];
            flags.nz(r[a]);
        }
        Kind::Add => r[a] = flags.add(r[b], r[op.c as usize]),
        Kind::Sub => r[a] = flags.sub(r[b], r[op.c as usize]),
        Kind::AddI => r[a] = flags.add(r[b], imm),
        Kind::SubI => r[a] = flags.sub(r[b], imm),
        Kind::MovI => {
            r[a] = imm;
            flags.nz(imm);
        }
        Kind::CmpI => _ = flags.sub(r[b], imm),
        Kind::And => {
            r[a] &= r[b];
            flags.nz(r[a]);
        }
        Kind::Eor => {
            r[a] ^= r[b];
            flags.nz(r[a]);
        }
        Kind::Adc => r[a] = flags.adc(r[a], r[b]),
        Kind::Sbc => r[a] = flags.adc(r[a], !r[b]),
        Kind::Tst => flags.nz(r[a] & r[b]),
        Kind::Neg => r[a] = flags.sub(0, r[b]),
        Kind::Cmp => _ = flags.sub(r[a], r[b]),
        Kind::Cmn => _ = flags.add(r[a], r[b]),
        Kind::Orr => {
            r[a] |= r[b];
            flags.nz(r[a]);
        }
        Kind::Bic => {
            r[a] &= !r[b];
            flags.nz(r[a]);
        }
        Kind::Mvn => {
            r[a] = !r[b];
            flags.nz(r[a]);
        }
        Kind::AddHi => r[a] = r[a].wrapping_add(r[b]),
        Kind::Mov => r[a] = r[b],
        Kind::Place => r[a] = cx.region.wrapping_add(imm),
        Kind::Offset => r[a] = r[b].wrapping_add(imm),
        _ => {}
    }
}

/// `Run` for two instructions, the first as `RUNS` has it at `K` and one that only works on
/// registers, the second as it has it at `THEN`.
fn pair<const K: usize, const THEN: usize>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    op: &Op,
    i: usize,
    clock: Clock,
) {
    // An unoptimised build would gain nothing from it, and take the compiler several GB more.
    if RETURNS {
        return RUNS[K](cx, r, ops, op, i, clock);
    }
    alone::<K>(cx, r, op);
    if let Some(op) = ops.get(i + 1) {
        run::<THEN>(cx, r, ops, op, i + 1, clock.begin(1))
    }
}

// In both, those whose flags nothing asks for come first. The first is a flag setter and a
// branch, the other what games have most of.
pairs!(before_branch of Kind:
    [; Lsl AddI SubI CmpI Cmp Tst]
    [; Beq Bne Bcs Bcc Bmi Bpl Bvs Bvc Bhi Bls Bge Blt Bgt Ble]);
pairs!(in_a_row of Kind:
    [Lsl Lsr Asr Movs Add Sub AddI SubI MovI And Orr; Lsl Lsr Add AddI And AddHi Mov Place Offset]
    [Lsl Lsr Asr Movs Add Sub AddI SubI MovI And Orr;
     Lsl Lsr Add AddI SubI CmpI Cmp And Tst Movs AddHi Mov Place Offset
     Literal Str Strh Strb Ldr Ldrh Ldrb StrR StrhR StrbR LdrR LdrhR LdrbR LdrshR Mul Stmia Bl]);

/// What runs the instruction that `RUNS` has at `first`, one that only works on registers, and
/// all after it, the next being the one at `then`.
pub fn run_before(first: usize, then: usize) -> Run {
    before_branch(first, then).or_else(|| in_a_row(first, then)).unwrap_or(RUNS[first])
}

/// `Run` for instructions of kind `K`, or of `K - QUIET` whose flags nothing asks for.
#[inline(always)]
fn run<const K: usize>(
    cx: &mut Thumb,
    r: &mut Registers,
    ops: &Ops,
    op: &Op,
    i: usize,
    clock: Clock,
) {
    let kind = const { kind_of(K) };
    let (a, b, imm) = (op.a as usize, op.b as usize, op.imm);
    let by = imm as u8 as usize;

    macro_rules! leave {
        ($left:expr) => {
            return cx.leave(i, clock, $left)
        };
    }
    // The end of the match below says it too, but an unoptimised build compiles all of that for
    // each `K` that gets there.
    if const { RETURNS && kind_of(K) as u8 == Kind::Step as u8 } {
        leave!(Left::Step);
    }
    // One more has begun; for those that take more than that, see `take`.
    let mut after = clock.begin(1);
    // Takes the instruction's fetch and `$more` cycles, unless an event may come due before the
    // next one that is timed. `$seq` is 0 if that one's fetch follows on from this one's last
    // cycle, or else `NONSEQ`.
    macro_rules! take {
        ($more:expr, $seq:expr) => {{
            let to = cx.times.later(cx.times.row(clock), $more, $seq);
            if !cx.clear(to, op.c) {
                leave!(Left::Step);
            }
            after = to;
        }};
        ($more:expr) => {
            take!($more, NONSEQ)
        };
    }
    // Goes on at `$to` from the start of the cartridge once the branch is fetched; `$then` is the
    // rest of what it does.
    macro_rules! jump {
        ($to:expr, $then:expr) => {{
            let to: u32 = $to;
            let at = cx.page_at + i as u32 * 2;
            if to >= cx.size {
                leave!(Left::Step);
            }
            let mut goes_on = if to == at + 6 && cx.times.buffered {
                // The buffer has them.
                cx.times.row(clock.begin(2))
            } else {
                cx.times.refill(cx.times.row(clock), to)
            };
            if kind == Kind::PopPc {
                // The buffer reads on from somewhere else after that.
                if to == at + 6 {
                    leave!(Left::Step);
                }
                goes_on = goes_on.wait(block_time(r[b], a as u32 + 1) + 1);
            }
            // Only a branch with its place in the instruction knows what is there.
            let known = kind >= Kind::Beq && kind <= Kind::B;
            let run = if known { op.b } else { 0 };
            if !cx.clear(goes_on, run) {
                leave!(Left::Step);
            }
            $then;
            cx.to = to;
            if to < at && at - to <= LOOP_SPAN && cx.watch.due(cx.region + to + 4) {
                cx.out = Out::Loop;
                cx.clock = goes_on;
                return;
            }
            let into = to.wrapping_sub(cx.page_at) as usize / 2;
            if known && into < PAGE {
                return go_on(cx, r, ops, into, goes_on);
            }
            cx.out = Out::Go;
            cx.clock = goes_on;
            return;
        }};
    }
    // The same for a branch with its place in the instruction, most of which stay in the page.
    macro_rules! branch {
        () => {{
            if op.a == FAR {
                jump!(imm, ());
            }
            let goes_on = cx.times.refill_near(cx.times.row(clock));
            if !cx.clear(goes_on, op.b) {
                leave!(Left::Step);
            }
            if op.a == LOOPS && cx.watch.due(cx.region + imm + 4) {
                cx.to = imm;
                cx.out = Out::Loop;
                cx.clock = goes_on;
                return;
            }
            return go_on(cx, r, ops, imm as usize / 2 % PAGE, goes_on);
        }};
    }
    macro_rules! load {
        ($addr:expr, $size:expr, $signed:expr) => {{
            let addr: u32 = $addr;
            let raw = match addr >> 24 {
                3 => {
                    take!(2);
                    let at = addr as usize & (IWRAM_SIZE - 1);
                    match $size {
                        4 => read32(&cx.system.iwram[..], at),
                        2 => read16(&cx.system.iwram[..], at) as u32,
                        _ => cx.system.iwram[at] as u32,
                    }
                }
                2 => {
                    take!(if $size == 4 { EWRAM_32 } else { EWRAM_16 } + 1);
                    let at = addr as usize & (EWRAM_SIZE - 1);
                    match $size {
                        4 => read32(&cx.system.ewram[..], at),
                        2 => read16(&cx.system.ewram[..], at) as u32,
                        _ => cx.system.ewram[at] as u32,
                    }
                }
                8..=0xC => {
                    return cart_load::<$size, $signed>(cx, r, ops, i, addr, clock);
                }
                0xE | 0xF if $size == 1 => {
                    return backup_load::<$signed>(cx, r, ops, i, addr, clock);
                }
                _ => return usual_load::<$size, $signed>(cx, r, ops, i, addr, clock),
            };
            r[a] = loaded::<$size, $signed>(raw, addr);
        }};
    }
    macro_rules! store {
        ($addr:expr, $size:expr) => {{
            let addr: u32 = $addr;
            let value = r[a];
            match addr >> 24 {
                3 => {
                    take!(1);
                    let at = addr as usize & (IWRAM_SIZE - 1);
                    if cx.system.code_lines[at / 64] != 0 {
                        if cx.inner {
                            leave!(Left::Step);
                        }
                        cx.system.over_code(at);
                    }
                    match $size {
                        4 => write32(&mut cx.system.iwram[..], at, value),
                        2 => write16(&mut cx.system.iwram[..], at, value as u16),
                        _ => cx.system.iwram[at] = value as u8,
                    }
                }
                2 => {
                    take!(if $size == 4 { EWRAM_32 } else { EWRAM_16 });
                    let at = addr as usize & (EWRAM_SIZE - 1);
                    match $size {
                        4 => write32(&mut cx.system.ewram[..], at, value),
                        2 => write16(&mut cx.system.ewram[..], at, value as u16),
                        _ => cx.system.ewram[at] = value as u8,
                    }
                }
                6 if $size != 1 => return vram_store::<$size>(cx, r, ops, i, addr, clock),
                _ => return usual_store::<$size>(cx, r, ops, i, addr, clock),
            }
        }};
    }

    match kind {
        _ if (kind as usize) < Kind::FirstTimed as usize => alone::<K>(cx, r, op),
        Kind::ShiftBy => {
            take!(1);
            let (value, carry) = shift_by(imm as u8, r[a], r[b] & 0xFF, cx.flags.c);
            cx.flags.c = carry;
            cx.flags.nz(value);
            r[a] = value;
        }
        Kind::Mul => {
            let (by, times) = (r[a], r[b]);
            take!(multiply::cycles(by, true) as u64);
            cx.flags.c = multiply::carry(Flavor::Short, times, by, 0) as u32;
            r[a] = by.wrapping_mul(times);
            cx.flags.nz(r[a]);
        }
        Kind::Literal => {
            after = cx.times.data(clock, cx.word + 1);
            if !cx.clear(after, op.c) {
                leave!(Left::Step);
            }
            cx.restart = false;
            r[a] = imm;
        }
        Kind::Local => {
            take!(2);
            r[a] = read32(&cx.system.iwram[..], imm as usize & (IWRAM_SIZE - 1));
        }
        Kind::StrR => store!(r[b].wrapping_add(r[by]), 4),
        Kind::StrhR => store!(r[b].wrapping_add(r[by]), 2),
        Kind::StrbR => store!(r[b].wrapping_add(r[by]), 1),
        Kind::LdrsbR => load!(r[b].wrapping_add(r[by]), 1, true),
        Kind::LdrR => load!(r[b].wrapping_add(r[by]), 4, false),
        Kind::LdrhR => load!(r[b].wrapping_add(r[by]), 2, false),
        Kind::LdrbR => load!(r[b].wrapping_add(r[by]), 1, false),
        Kind::LdrshR => load!(r[b].wrapping_add(r[by]), 2, true),
        Kind::Str => store!(r[b].wrapping_add(imm), 4),
        Kind::Strh => store!(r[b].wrapping_add(imm), 2),
        Kind::Strb => store!(r[b].wrapping_add(imm), 1),
        Kind::Ldr => load!(r[b].wrapping_add(imm), 4, false),
        Kind::Ldrh => load!(r[b].wrapping_add(imm), 2, false),
        Kind::Ldrb => load!(r[b].wrapping_add(imm), 1, false),
        Kind::Push | Kind::Stmia => {
            let count = a as u32;
            let from = if kind == Kind::Push { r[b].wrapping_sub(count * 4) } else { r[b] };
            let Some(inner) = block(from, count) else {
                if kind == Kind::Push {
                    leave!(Left::Step);
                }
                return stmia_to_vram(cx, r, ops, i, from, clock);
            };
            take!(block_time(from, count));
            if inner {
                let ends = [from, from + (count - 1) * 4].map(|at| at as usize % IWRAM_SIZE);
                if ends.iter().any(|at| cx.system.code_lines[at / 64] != 0) {
                    if cx.inner {
                        leave!(Left::Step);
                    }
                    for at in ends {
                        cx.system.over_code(at);
                    }
                }
            }
            let (memory, mask) = if inner {
                (&mut cx.system.iwram[..], IWRAM_SIZE - 1)
            } else {
                (&mut cx.system.ewram[..], EWRAM_SIZE - 1)
            };
            let moved = from.wrapping_add(count * 4);
            let (mut addr, mut list) = (from, imm);
            while list != 0 {
                let value = r[list.trailing_zeros() as u8 as usize];
                write32(memory, addr as usize & mask, value);
                // The base is written back once the first is stored.
                if kind == Kind::Stmia {
                    r[b] = moved;
                }
                list &= list - 1;
                addr = addr.wrapping_add(4);
            }
            if kind == Kind::Push {
                r[b] = from;
            }
        }
        Kind::Pop | Kind::Ldmia | Kind::PopPc => {
            let returns = kind == Kind::PopPc;
            let count = a as u32 + returns as u32;
            let from = r[b];
            let Some(inner) = block(from, count) else {
                leave!(Left::Step);
            };
            let (memory, mask) = if inner {
                (&cx.system.iwram[..], IWRAM_SIZE - 1)
            } else {
                (&cx.system.ewram[..], EWRAM_SIZE - 1)
            };
            if returns {
                let last = from.wrapping_add((count - 1) * 4);
                let goes = read32(memory, last as usize & mask) & !1;
                jump!(goes.wrapping_sub(cx.region), {
                    pop(r, memory, mask, from, imm);
                    r[b] = from.wrapping_add(count * 4);
                });
            }
            take!(block_time(from, count) + 1);
            r[b] = from.wrapping_add(count * 4);
            pop(r, memory, mask, from, imm);
        }
        Kind::B => branch!(),
        Kind::Bl => {
            let goes = (r[14].wrapping_add(imm) & !1).wrapping_sub(cx.region);
            let back = cx.region + cx.page_at + i as u32 * 2 + 3;
            jump!(goes, r[14] = back);
        }
        Kind::Bx | Kind::MovPc => {
            let goes = r[b];
            if kind == Kind::Bx && goes & 1 == 0 {
                leave!(Left::Step);
            }
            jump!((goes & !1).wrapping_sub(cx.region), ());
        }
        Kind::FirstTimed | Kind::Step => leave!(Left::Step),
        Kind::End => {
            cx.out = Out::End;
            cx.at = i;
            cx.clock = clock;
            return;
        }
        // The branches on a condition.
        _ => {
            if cx.flags.passes((kind as u32).wrapping_sub(Kind::Beq as u32)) {
                branch!();
            }
            take!(0, 0);
        }
    }
    go_on(cx, r, ops, i + 1, after)
}

/// What a load of `SIZE` bytes from `addr` gives of `raw`, the aligned halfword or word there or
/// the byte.
#[inline(always)]
pub(super) fn loaded<const SIZE: u32, const SIGNED: bool>(raw: u32, addr: u32) -> u32 {
    match (SIZE, SIGNED) {
        (4, _) => raw.rotate_right((addr & 3) * 8),
        (2, false) => raw.rotate_right((addr & 1) * 8),
        (2, true) if addr & 1 == 0 => raw as u16 as i16 as u32,
        (2, true) => (raw >> 8) as i8 as u32,
        (_, true) => raw as i8 as u32,
        _ => raw,
    }
}

/// What the bus has after the fetches from IWRAM of the two halfwords before `next`, each of which
/// leaves the other half of the word as it was.
#[inline(always)]
fn both(next: u32, [first, last]: [u32; 2]) -> u32 {
    if next & 2 != 0 { first << 16 | last } else { last << 16 | first }
}

impl System {
    /// The two halfwords before `next`, in IWRAM if `inner` or else in the cartridge, and leaves
    /// the bus as their fetches do.
    #[inline(always)]
    fn thumb_fetched(&mut self, next: u32, inner: bool) -> [u32; 2] {
        let (first, last) = (next.wrapping_sub(4), next.wrapping_sub(2));
        // Not by `map`, which leaves something on the stack that keeps calls from being jumps.
        let ahead = if inner {
            let half = |at: u32| read16(&self.iwram[..], at as usize & (IWRAM_SIZE - 1)) as u32;
            [half(first), half(last)]
        } else {
            [self.cart.rom16(first) as u32, self.cart.rom16(last) as u32]
        };
        self.in_bios = false;
        self.open_bus = if inner { both(next, ahead) } else { ahead[1] * 0x0001_0001 };
        ahead
    }

    /// Whether a load from `addr`, its fetch having ended at `now`, is an I/O register's that ends
    /// before any event and `limit`.
    #[inline(always)]
    pub(super) fn io_is_quick(&self, addr: u32, now: u64, limit: u64) -> bool {
        addr >> 24 == 4 && self.dma_pending == 0 && now + 2 < self.next.min(limit)
    }

    /// Does it: a cycle, with nothing to wait for, and the internal one after it, which leave
    /// `System::now` behind.
    #[inline(always)]
    pub(super) fn io_load<const SIZE: u32>(&mut self, addr: u32, now: u64) -> u32 {
        self.now = now + 1;
        match SIZE {
            4 => self.read_word(addr),
            2 => self.io_read16(addr & !1) as u32,
            _ => self.io_read16(addr & !1) as u32 >> ((addr & 1) * 8) & 0xFF,
        }
    }

    /// Whether a store to `addr`, its fetch having ended at `now`, is to an I/O register and ends
    /// before any event and `limit`; WAITCNT's is for the usual way, as the quick one has the waits
    /// in hand.
    #[inline(always)]
    pub(super) fn io_takes(&self, addr: u32, now: u64, limit: u64) -> bool {
        addr >> 24 == 4
            && addr & 0xFFFC != 0x204
            && self.dma_pending == 0
            && now + 1 < self.next.min(limit)
            && self.wired.is_none()
    }

    /// Does it: a cycle, which leaves `System::now` behind.
    #[inline(always)]
    pub(super) fn io_store<const SIZE: u32>(&mut self, addr: u32, value: u32, now: u64) {
        self.now = now + 1;
        // What handlers of interrupts write, with as much of `look_out` as can matter then.
        match (SIZE, addr & 0xFF_FFFF) {
            (2, 0x202) => {
                self.io[0x202..0x204].copy_from_slice(&(value as u16).to_le_bytes());
                self.acknowledge(value as u16);
                self.dirty |= self.frame_done;
                return;
            }
            (1 | 2, 0x208) => {
                let half = if SIZE == 1 { value as u8 as u16 } else { value as u16 };
                self.io[0x208..0x20A].copy_from_slice(&half.to_le_bytes());
                self.enable_irqs(value & 1 != 0);
                self.dirty |=
                    self.frame_done || self.ime && self.irq_waiting() && !self.masked;
                return;
            }
            _ => {}
        }
        match SIZE {
            4 => {
                self.io_write16(addr & !3, value as u16);
                self.io_write16(addr & !3 | 2, (value >> 16) as u16);
            }
            2 => self.io_write16(addr & !1, value as u16),
            _ => self.io_write8(addr, value as u8),
        }
    }

    /// A load the usual way, with the internal cycle after it.
    #[inline(never)]
    pub(super) fn usual_read<const SIZE: u32>(&mut self, addr: u32) -> u32 {
        let raw = match SIZE {
            4 => self.read32(addr, Access::NONSEQ),
            2 => self.read16(addr, Access::NONSEQ) as u32,
            _ => self.read8(addr, Access::NONSEQ) as u32,
        };
        self.tick(1);
        raw
    }

    #[inline(never)]
    pub(super) fn usual_write<const SIZE: u32>(&mut self, addr: u32, value: u32) {
        match SIZE {
            4 => self.write32(addr, value, Access::NONSEQ),
            2 => self.write16(addr, value as u16, Access::NONSEQ),
            _ => self.write8(addr, value as u8, Access::NONSEQ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gba;
    use crate::bus::Bus;

    /// Programs of arbitrary instructions in IWRAM, which write over themselves and go astray, end
    /// up at every stop of the quick way as `step` alone has them.
    #[test]
    fn code_in_iwram_goes_as_step_has_it() {
        let mut seed = 1u32;
        let mut random = move |below: u32| {
            seed = seed.wrapping_mul(0x915F_77F5).wrapping_add(1);
            (seed >> 8) % below
        };
        let mut most = 0;
        for program in 0..400 {
            let mut quick = Gba::new((0..=255).cycle().take(0x2000).collect(), None, 48_000);
            let system = &mut quick.system;
            // With the prefetch buffer or without.
            system.write16(0x0400_0204, [0, 0x4317][program % 2], Access::NONSEQ);
            // Mostly straight on, so that rows get long.
            for at in 0..0x200 {
                let op = match random(8) {
                    // BKPT and SWI among them, which are for the BIOS.
                    0 if random(3) == 0 => random(0xDE00),
                    // `add r4, pc, #n`, and stores through that.
                    1 => [0xA400 | random(12), 0x6022 | random(8) << 6, 0x8022 | random(8) << 6]
                        [random(3) as usize],
                    2 | 3 => 0x5000 | random(0x4000),
                    _ => random(0x4500),
                };
                system.write16(0x0300_0100 + at * 2, op as u16, Access::NONSEQ);
            }
            let cpu = &mut quick.cpu;
            cpu.set_cpsr(0xDF | cpu::T);
            for r in &mut cpu.r[..8] {
                let area = [0x0300_0100, 0x0300_0300, 0x0200_0000, 0x0800_0100, 0x0E00_0000];
                *r = area[random(5) as usize] + random(0x80) * 4;
            }
            cpu.r[13] = 0x0300_7F00;
            cpu.r[15] = 0x0300_0100 + random(0x100) * 2;
            cpu.flush(&mut quick.system);
            // The same without; both start with nothing decoded.
            let mut plain = quick.clone();
            for _ in 0..200 {
                quick.system.dirty = false;
                let from = quick.system.now;
                if quick.cpu.thumb() && INNER_CODE.contains(&quick.cpu.r[15]) {
                    quick.run_thumb();
                    most = most.max(quick.system.now - from);
                }
                if !quick.system.dirty {
                    quick.cpu.step(&mut quick.system);
                }
                while plain.system.now < quick.system.now {
                    plain.cpu.step(&mut plain.system);
                }
                let state = |gba: &Gba| {
                    let Gba { cpu, system, .. } = gba;
                    let bus = (system.now, system.open_bus, system.cart_restart);
                    let buffer = system.prefetch.relative(system.now);
                    (cpu.r, cpu.pipe, cpu.cpsr, cpu.fetch, bus, buffer)
                };
                assert_eq!(state(&quick), state(&plain), "program {program}");
                assert!(quick.system.iwram == plain.system.iwram, "program {program}");
                if quick.system.dma_pending != 0 || quick.system.halted {
                    break;
                }
            }
        }
        assert!(most > 100, "{most} cycles at most");
    }
}
