//! The BIOS's long calls: the ones that copy, clear, unpack and work through tables, at the
//! console's speed. Each is a function that does one step of its call, with all it needs for the
//! next in the call's `Job`.
//!
//! The BIOS takes interrupts while it works, so a call here stops between two of its steps
//! (a token, a run, a unit) once one is waiting; `bios` keeps the call's `Job` on the stack
//! while the game's handler runs and goes on with it afterwards.

use crate::bus::{Access, Bus};
use crate::maths;
use crate::system::System;

mod affine;
mod bits;
mod copy;
mod multi_boot;
mod reset;
mod sound;
mod unpack;

#[cfg(test)]
mod tests;

/// The BIOS running one of its calls: its own cycles, and its accesses as its instructions make
/// them.
struct Run<'a> {
    system: &'a mut System,
    /// Whether the caller let interrupts in, as the BIOS does for it.
    interruptible: bool,
    /// Cycles the CPU spent waiting and coming back from an interrupt that the BIOS, taking it
    /// in its stride, doesn't: its own instructions take them off.
    owed: u64,
    /// When the call's breather is, and whether it also stops at a frame's end.
    until: u64,
    by_frames: bool,
}

impl Run<'_> {
    /// Does steps of a call until it ends or has to stop between two.
    #[inline(always)]
    fn go(
        &mut self,
        job: &mut Job,
        step: impl Fn(&mut Run, &mut Job) -> Option<[u32; 3]>,
    ) -> Option<[u32; 3]> {
        loop {
            let done = step(self, job);
            if done.is_some() || self.must_stop() {
                return done;
            }
        }
    }

    /// Whether the call has to stop between this step and the next: for an interrupt, its
    /// breather, the host's limit or the rest of a wait.
    #[inline(always)]
    fn must_stop(&self) -> bool {
        self.interrupted()
            || self.system.now >= self.until
            || self.system.stopped
            || self.system.owes()
            // MultiBoot, which runs for frames, also stops at the end of each, for the frame to
            // end with it waiting on the stack, where a state keeps it.
            || self.by_frames && self.system.frame_done
    }

    /// Whether to stop for an interrupt the BIOS would take here.
    fn interrupted(&self) -> bool {
        self.interruptible && self.system.ime && self.system.irq_ready()
    }

    /// Cycles of the BIOS's own, with no access outside it.
    fn spend(&mut self, cycles: u64) {
        let paid = cycles.min(self.owed);
        self.owed -= paid;
        self.system.tick(cycles - paid);
    }

    /// The `after` cycles of the BIOS's own that follow a write, which may have started a
    /// transfer. As on the console, that takes the bus at the BIOS's fetch `lead` cycles on, and
    /// one that halts the CPU (a write to HALTCNT) lets that fetch finish first: the rest waits
    /// for the interrupt (hw-test haltcnt's CPUSET DMA).
    fn after_write(&mut self, after: u64, lead: u64) {
        if !self.system.dma_waiting() {
            self.settle();
            self.spend(after);
            return;
        }
        self.spend(lead);
        // Cycles the CPU spent before, taken off, leave the transfer not yet due: it runs at
        // once, as other writes' do.
        if !self.system.dma_ready() {
            self.system.settle();
            self.spend(after - lead);
            return;
        }
        let halted = self.system.halted;
        self.system.run_dmas();
        let held = (self.system.halted && !halted) as u64;
        self.spend(held);
        self.system.settle();
        self.spend(after - lead - held);
    }

    /// Has a test know of `count` accesses from `addr` on, about to be made: a read or a write,
    /// with its size as the tests' timelines give it.
    #[inline(always)]
    fn note(&self, _kind: char, _size: u32, _addr: u32, _count: u32) {
        #[cfg(test)]
        tests::note(self.system.now, _kind, _size, _addr, _count);
    }

    fn read8(&mut self, addr: u32) -> u32 {
        self.note('r', 8, addr, 1);
        self.system.read8(addr, Access::NONSEQ) as u32
    }

    /// A halfword as LDRH loads it: from an odd address, turned right by a byte in the register.
    fn read16(&mut self, addr: u32) -> u32 {
        self.note('r', 6, addr, 1);
        let value = self.system.read16(addr, Access::NONSEQ) as u32;
        value.rotate_right((addr & 1) * 8)
    }

    /// A halfword as LDRSH loads it: from an odd address, only the byte there.
    fn read16_signed(&mut self, addr: u32) -> u32 {
        if addr & 1 != 0 {
            self.read8(addr) as i8 as u32
        } else {
            self.read16(addr) as i16 as u32
        }
    }

    /// A word as LDR loads it: from an unaligned address, turned right by its bytes past one.
    fn read32(&mut self, addr: u32) -> u32 {
        self.note('r', 2, addr, 1);
        let value = self.system.read32(addr, Access::NONSEQ);
        value.rotate_right((addr & 3) * 8)
    }

    /// `N` words one after the other, as LDM loads them. It doesn't turn those from an unaligned
    /// address, which goes out on the bus all the same: SRAM gives the byte there.
    #[inline(always)]
    fn read_burst<const N: usize>(&mut self, addr: u32) -> [u32; N] {
        self.note('r', 2, addr, N as u32);
        if let Some((memory, mask)) = self.system.quick_words(addr, N as u32, 0, false) {
            return std::array::from_fn(|i| {
                let at = (addr as usize + 4 * i) & mask & !3;
                u32::from_le_bytes(memory[at..at + 4].try_into().unwrap())
            });
        }
        std::array::from_fn(|i| {
            let access = if i == 0 { Access::NONSEQ } else { Access::SEQ };
            self.system.read32(addr.wrapping_add(4 * i as u32), access)
        })
    }

    /// Sees at once to what a write may have started: a transfer, or a halt. Few do.
    #[inline(always)]
    fn settle(&mut self) {
        if self.system.dma_waiting() || self.system.halted {
            self.system.settle();
        }
    }

    fn write8(&mut self, addr: u32, value: u32) {
        self.note('w', 8, addr, 1);
        self.system.write8(addr, value as u8, Access::NONSEQ);
        self.settle();
    }

    fn write16(&mut self, addr: u32, value: u32) {
        self.note('w', 6, addr, 1);
        self.system.write16(addr, value as u16, Access::NONSEQ);
        self.settle();
    }

    fn write32(&mut self, addr: u32, value: u32) {
        self.note('w', 2, addr, 1);
        self.system.write32(addr, value, Access::NONSEQ);
        self.settle();
    }

    /// The same as STM stores them.
    #[inline(always)]
    fn write_burst<const N: usize>(&mut self, addr: u32, words: [u32; N]) {
        self.note('w', 2, addr, N as u32);
        if let Some((memory, mask)) = self.system.quick_words(addr, N as u32, 0, true) {
            for (i, word) in words.iter().enumerate() {
                let at = (addr as usize + 4 * i) & mask & !3;
                memory[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
            return;
        }
        for (i, &word) in words.iter().enumerate() {
            let access = if i == 0 { Access::NONSEQ } else { Access::SEQ };
            self.system.write32(addr.wrapping_add(4 * i as u32), word, access);
        }
        self.settle();
    }

    // `multi_boot`'s accesses, with the cycles of the load or store itself.

    fn ldrb(&mut self, addr: u32) -> u32 {
        self.load(|run| run.read8(addr))
    }

    fn ldrh(&mut self, addr: u32) -> u32 {
        self.load(|run| run.read16(addr))
    }

    fn ldr(&mut self, addr: u32) -> u32 {
        self.load(|run| run.read32(addr))
    }

    fn load(&mut self, read: impl FnOnce(&mut Self) -> u32) -> u32 {
        self.spend(1);
        let value = read(self);
        self.spend(1);
        value
    }

    fn strh(&mut self, addr: u32, value: u32) {
        self.spend(1);
        self.write16(addr, value);
    }

    fn str(&mut self, addr: u32, value: u32) {
        self.spend(1);
        self.write32(addr, value);
    }
}

/// A call under way: which one, where its code is, and its live values, which are kept on the
/// stack while an interrupt is handled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Job {
    pub number: u32,
    phase: u32,
    /// Cycles to take off its own, for its way back from an interrupt.
    pub owed: u32,
    v: [u32; Job::VALUES],
}

/// Where a job keeps the caller's stack pointer.
const SP: usize = Job::VALUES - 1;

/// Cycles a call runs for at most before it lets the CPU have a turn: a few frames, which no
/// call in a game takes.
pub const BREATHER: u64 = 1 << 22;

/// What the word with a waiting call's number has above it, to tell it from other stack data.
const MARK: u32 = 0xB105_CA00;

/// The most cycles a waiting call may have to take off. The few each interrupt leaves are soon
/// taken; a game that puts more there, by jumping into the BIOS, would have steps cost no time.
const MOST_OWED: u32 = 1000;

/// Where a call starts and ends.
const START: u32 = 0;
const END: u32 = u32::MAX;

/// Whether the BIOS won't read `bytes` from `source`, as either end is in its own memory.
fn refused(source: u32, bytes: u32) -> bool {
    let end = source.wrapping_add(bytes & 0x1FF_FFFF);
    source & 0x0E00_0000 == 0 || end & 0x0E00_0000 == 0
}

/// The most a call of arithmetic, which goes to no memory, spends in one go.
const SUM_STEP: u32 = 64;

/// Sqrt (0x08) and GetBiosChecksum (0x0D): worked out at once, and then the time they take, which
/// is too long to pass in one go for an interrupt or a console on a cable.
fn sum(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    const LEFT: usize = 4;
    let v = &mut job.v;
    if job.phase == START {
        let answer = if job.number == 0x08 { maths::sqrt(v[0]) } else { maths::checksum() };
        [v[0], v[1], v[3]] = answer.r;
        v[LEFT] = answer.cycles as u32;
        job.phase = END;
    }
    let now = v[LEFT].min(SUM_STEP);
    run.spend(now as u64);
    v[LEFT] -= now;
    (v[LEFT] == 0).then_some([v[0], v[1], v[3]])
}

impl Job {
    pub const VALUES: usize = 14;
    /// Words a job takes on the stack: its number, phase, debt and values.
    pub const WORDS: usize = 3 + Job::VALUES;

    /// Whether SWI `number` is one of these.
    pub fn takes(number: u32) -> bool {
        matches!(number, 0x01 | 0x08 | 0x0B..=0x19 | 0x1F | 0x25)
    }

    /// Whether the BIOS lets interrupts in while it does this call, when the caller does.
    pub fn interruptible(number: u32) -> bool {
        !matches!(number, 0x0D | 0x25)
    }

    /// SWI `number` with the caller's r0 to r3 and stack pointer, not yet begun; `None` if it
    /// isn't one of these.
    pub fn new(number: u32, r: [u32; 4], sp: u32) -> Option<Self> {
        if !Job::takes(number) {
            return None;
        }
        let mut v = [0; Job::VALUES];
        v[..4].copy_from_slice(&r);
        v[SP] = sp;
        Some(Job {
            number,
            phase: START,
            owed: 0,
            v,
        })
    }

    pub fn to_words(self) -> [u32; Job::WORDS] {
        let mut words = [0; Job::WORDS];
        words[0] = MARK | self.number;
        words[1] = self.phase;
        words[2] = self.owed;
        words[3..].copy_from_slice(&self.v);
        words
    }

    pub fn from_words(words: [u32; Job::WORDS]) -> Option<Self> {
        let job = Job {
            number: words[0] ^ MARK,
            phase: words[1],
            owed: words[2].min(MOST_OWED),
            v: words[3..].try_into().unwrap(),
        };
        (words[0] & !0xFF == MARK && Job::takes(job.number)).then_some(job)
    }

    /// `run_to` with the breather as far off as a call's is.
    #[cfg(test)]
    pub fn run(&mut self, system: &mut System, interruptible: bool) -> Option<[u32; 3]> {
        let until = system.now + BREATHER;
        self.run_to(system, interruptible, until)
    }

    /// Runs the call on until it ends, giving r0, r1 and r3, or until an interrupt waits that
    /// the BIOS would take, when the caller lets them in. A call that runs past `until`, its
    /// breather, stops too, for the CPU to go on with it, so that one that never ends (a width of
    /// 0, a tree that has no leaves) doesn't hold up the machine. So does any between two steps
    /// once the host's limit is reached (`System::stopped`), where the call can be gone on with as
    /// if it hadn't.
    pub fn run_to(
        &mut self,
        system: &mut System,
        interruptible: bool,
        until: u64,
    ) -> Option<[u32; 3]> {
        let owed = std::mem::take(&mut self.owed) as u64;
        let run = &mut Run {
            system,
            interruptible: interruptible && Job::interruptible(self.number),
            owed,
            until,
            by_frames: self.number == 0x25,
        };
        let done = match self.number {
            0x01 => run.go(self, reset::register_ram_reset),
            0x08 | 0x0D => run.go(self, sum),
            0x0B => run.go(self, copy::cpu_set),
            0x0C => run.go(self, copy::cpu_fast_set),
            0x0E => run.go(self, affine::bg_affine_set),
            0x0F => run.go(self, affine::obj_affine_set),
            0x10 => run.go(self, bits::bit_unpack),
            0x11 => run.go(self, unpack::lz77::<{ unpack::BYTES }>),
            0x12 => run.go(self, unpack::lz77::<{ unpack::PAIRS }>),
            0x13 => run.go(self, bits::huffman),
            0x14 => run.go(self, unpack::run_length::<{ unpack::BYTES }>),
            0x15 => run.go(self, unpack::run_length::<{ unpack::PAIRS }>),
            0x16 => run.go(self, unpack::diff::<{ unpack::BYTES }>),
            0x17 => run.go(self, unpack::diff::<{ unpack::PAIRS }>),
            0x18 => run.go(self, unpack::diff::<{ unpack::HALVES }>),
            0x19 => run.go(self, sound::sound_bias),
            0x1F => run.go(self, sound::midi_key_to_freq),
            0x25 => run.go(self, multi_boot::multi_boot),
            // `new` and `from_words` take no others.
            _ => Some([self.v[0], self.v[1], self.v[3]]),
        };
        self.owed = run.owed as u32;
        done
    }
}
