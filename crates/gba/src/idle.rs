//! Waiting loops: a short loop the CPU goes round with nothing changing goes the same way every
//! time, so the clock is run on over as many rounds as fit before something happens.

use crate::Gba;
use crate::bios;
use crate::cpu::{self, Cpu};
use crate::system::{LoopState, System};

/// How far back a branch may go and still be taken for a loop that may be waiting.
pub const LOOP_SPAN: u32 = 64;
/// The most instructions, and different values read, in a round that is looked at.
const STEPS: usize = 40;
const READS: usize = 24;

/// Watches the loop the CPU is in for one that waits.
#[derive(Clone, Default)]
pub struct LoopWatch {
    /// Where the loop branches back to.
    head: u32,
    /// The last loop found waiting.
    known: Option<Box<Wait>>,
    /// One no longer in use, for its room.
    spare: Option<Box<Wait>>,
    /// How many times round to let go by before looking again, after a look found it changing.
    wait: u32,
    backoff: u32,
}

/// A loop that came round to where it was: it does so again for as long as it starts out the
/// same, reads the same and nothing comes in between.
#[derive(Clone)]
struct Wait {
    cpu: Cpu,
    state: LoopState,
    round: u64,
    reads: Reads,
}

/// What a round read, apart from what never changes.
#[derive(Clone, Default)]
struct Reads {
    /// Address, bytes and value.
    values: Vec<(u32, u32, u32)>,
    /// Whether there was one that can't be looked at again: then the loop is only known to wait
    /// until the next event.
    others: bool,
}

/// A load, as an instruction about to run makes it.
enum Load {
    None,
    From(u32, u32),
    /// One this doesn't know the address of.
    Unknown,
}

impl LoopWatch {
    /// Counts a branch back to `head`; true when it's time to look at the loop there.
    #[inline(always)]
    pub fn due(&mut self, head: u32) -> bool {
        // Loops nested in a busy one take turns here; each new one waits as long as the last.
        if self.head != head {
            self.head = head;
            self.wait = match &self.known {
                Some(known) if known.cpu.r[15] == head => 0,
                _ => self.backoff,
            };
        }
        if self.wait > 0 {
            self.wait -= 1;
            return false;
        }
        true
    }

    fn give_up(&mut self) {
        self.backoff = (self.backoff * 2).clamp(1, 1024);
        self.wait = self.backoff;
    }
}

impl Reads {
    /// Notes what a load of `size` bytes from `addr` is about to give.
    #[inline(always)]
    fn note(&mut self, system: &System, addr: u32, size: u32) {
        if system.never_changes(addr) || self.values.iter().any(|r| (r.0, r.1) == (addr, size)) {
            return;
        }
        match system.peek_waiting(addr, size) {
            Some(value) if self.values.len() < READS => self.values.push((addr, size, value)),
            _ => self.others = true,
        }
    }

    #[inline(always)]
    fn still_so(&self, system: &System) -> bool {
        let same = |&(addr, size, value)| system.peek_waiting(addr, size) == Some(value);
        !self.others && self.values.iter().all(same)
    }

    /// Whether some of the I/O register at `offset`, two bytes, is among them.
    fn has_io(&self, offset: usize) -> bool {
        let from = 0x0400_0000 + offset as u32;
        self.values.iter().any(|&(addr, size, _)| {
            let at = addr & !(size - 1);
            at < from + 2 && from < at + size
        })
    }
}

/// The load the next instruction makes.
fn load(cpu: &Cpu) -> Load {
    let op = cpu.pipe[0];
    let r = |at: u32| cpu.r[(op >> at & if cpu.thumb() { 7 } else { 15 }) as usize];
    if cpu.thumb() {
        let number = op >> 6 & 31;
        return match op >> 11 & 31 {
            0b01001 => Load::From((cpu.r[15] & !3).wrapping_add((op & 0xFF) * 4), 4),
            0b01010 | 0b01011 => {
                let size = match op >> 9 & 7 {
                    3 | 6 => 1,
                    4 => 4,
                    5 | 7 => 2,
                    _ => return Load::None,
                };
                Load::From(r(3).wrapping_add(r(6)), size)
            }
            0b01101 => Load::From(r(3).wrapping_add(number * 4), 4),
            0b01111 => Load::From(r(3).wrapping_add(number), 1),
            0b10001 => Load::From(r(3).wrapping_add(number * 2), 2),
            0b10011 => Load::From(cpu.r[13].wrapping_add((op & 0xFF) * 4), 4),
            0b11001 => Load::Unknown,
            0b10111 if op >> 9 & 3 == 2 => Load::Unknown,
            _ => Load::None,
        };
    }
    let bit = |at: u32| op >> at & 1 != 0;
    let at = |offset: u32| {
        let base = r(16);
        match (bit(24), bit(23)) {
            (false, _) => base,
            (true, true) => base.wrapping_add(offset),
            (true, false) => base.wrapping_sub(offset),
        }
    };
    match op >> 25 & 7 {
        0b010 if bit(20) => Load::From(at(op & 0xFFF), if bit(22) { 1 } else { 4 }),
        0b011 | 0b100 if bit(20) => Load::Unknown,
        // Multiplies, swaps, and transfers of halfwords and signed bytes.
        0b000 if op & 0x90 == 0x90 => match op >> 5 & 3 {
            0 if bit(24) => Load::Unknown,
            0 => Load::None,
            _ if !bit(20) => Load::None,
            kind if bit(22) => {
                Load::From(at(op >> 4 & 0xF0 | op & 15), if kind == 2 { 1 } else { 2 })
            }
            _ => Load::Unknown,
        },
        _ => Load::None,
    }
}

impl Gba {
    /// At a short branch back: when the CPU comes round to the same state with no events, writes
    /// or reads of anything that changes by itself between, each time round would go the same way
    /// until the next event, and past those that change nothing it reads. The clock is run on to
    /// just short of one that may, as many times round as fit. False when the CPU has to look
    /// around before it goes on.
    #[inline(never)]
    pub(crate) fn watch_loop(&mut self) -> bool {
        // With something to look out for, the CPU goes an instruction at a time.
        if self.system.dirty || !self.system.may_skip(self.cpu.cpsr & cpu::I != 0) {
            return false;
        }
        if self.known_wait() {
            self.wait_on();
            return true;
        }
        if self.watch.known.is_some() {
            self.watch.spare = self.watch.known.take();
        }
        let (cpu, state, from) = (self.cpu.clone(), self.system.loop_state(), self.system.now);
        let mut reads = Reads::default();
        if let Some(spare) = &mut self.watch.spare {
            reads.values = std::mem::take(&mut spare.reads.values);
            reads.values.clear();
        }
        for _ in 0..STEPS {
            let pc = self.cpu.r[15];
            let width = if self.cpu.thumb() { 2 } else { 4 };
            // Code in RAM is read each time too.
            reads.note(&self.system, pc, width);
            match load(&self.cpu) {
                Load::None => {}
                Load::From(addr, size) => reads.note(&self.system, addr, size),
                Load::Unknown => reads.others = true,
            }
            self.cpu.step(&mut self.system);
            if self.cpu.branched() {
                if let Some(comment) = self.cpu.take_swi() {
                    self.bios_call(comment);
                    return false;
                }
                // What a branch fetches anew is read each time too.
                let (pc, width) = (self.cpu.r[15], if self.cpu.thumb() { 2 } else { 4 });
                reads.note(&self.system, pc.wrapping_sub(width * 2), width);
                reads.note(&self.system, pc.wrapping_sub(width), width);
            }
            if self.system.dirty {
                return false;
            }
            if self.system.events != state.events {
                return true;
            }
            // The caller sees to interrupts let in.
            if self.cpu.r[15] == cpu.r[15] || (self.cpu.cpsr ^ cpu.cpsr) & cpu::I != 0 {
                break;
            }
        }
        let round = self.system.now - from;
        if round == 0 || self.cpu != cpu || self.system.loop_state() != state {
            self.watch.give_up();
            if let Some(spare) = &mut self.watch.spare {
                spare.reads = reads;
            }
            return true;
        }
        self.watch.backoff = 0;
        let wait = Wait { cpu, state, round, reads };
        self.watch.known = Some(match self.watch.spare.take() {
            Some(mut spare) => {
                *spare = wait;
                spare
            }
            None => Box::new(wait),
        });
        self.wait_on();
        true
    }

    /// A BIOS call the CPU made, unless a dump takes it.
    pub(crate) fn bios_call(&mut self, comment: u32) {
        if !self.real_bios {
            let defer = std::mem::replace(&mut self.system.defer_dma, false);
            bios::call(&mut self.cpu, &mut self.system, comment);
            self.system.defer_dma = defer;
        }
    }

    /// Whether the CPU is at the start of the loop last found waiting, and it still does.
    #[inline(always)]
    fn known_wait(&self) -> bool {
        self.watch.known.as_ref().is_some_and(|known| {
            known.cpu == self.cpu
                && known.state.same_but_counts(&self.system.loop_state())
                && known.reads.still_so(&self.system)
        })
    }

    /// Runs the clock on over rounds of the loop just found to be waiting.
    #[inline(always)]
    fn wait_on(&mut self) {
        let Some(known) = &self.watch.known else {
            return;
        };
        let (round, system) = (known.round, &mut self.system);
        loop {
            // Rounded down, for an event may change what the round it falls into does.
            system.skip((system.until_next() - 1) / round * round);
            let reads = |offset| known.reads.has_io(offset);
            if known.reads.others || !system.pass_event(round, reads) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{Access, Bus};

    /// All the code of a waiting loop is among what it reads, also where a branch inside goes.
    #[test]
    fn a_loop_whose_code_changes_no_longer_waits() {
        let code: [u32; 6] = [
            0xE3A0_1001, // mov r1, #1
            0xEA00_0001, // b to the fifth
            0,
            0,
            0xE3A0_2002, // mov r2, #2
            0xEAFF_FFF9, // b to the first
        ];
        for changed in [0, 1, 4, 5] {
            let mut gba = Gba::new(vec![0; 0x200], None, 48_000);
            for (at, op) in (0x0300_0100..).step_by(4).zip(code) {
                gba.system.write32(at, op, Access::NONSEQ);
            }
            gba.cpu.set_cpsr(0xDF);
            gba.cpu.r[15] = 0x0300_0100;
            gba.cpu.flush(&mut gba.system);
            gba.run_frame();
            let waits = |gba: &Gba| {
                gba.watch.known.as_ref().is_some_and(|known| known.reads.still_so(&gba.system))
            };
            assert!(waits(&gba));
            gba.system.write32(0x0300_0100 + changed * 4, 0xE1A0_0000, Access::NONSEQ);
            assert!(!waits(&gba), "instruction {changed}");
        }
    }
}
