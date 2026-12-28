//! The BIOS when no dump is given, all of it our own: what has to run on the CPU (taking
//! interrupts, waiting for them, the sound driver, which calls the game's functions and is called
//! by it) is a program built from `stand-in/`, and the rest of its calls are done here in Rust, as
//! GBATEK's "BIOS Functions" describe them. The calls and the driver were written from
//! GBATEK and a description of what they do and how long they take, without the console's code
//! at hand; `bios_tests` and `sound_tests` hold the result against a dump, from outside.

use crate::bus::{Access, Bus};
use crate::cpu::{Cpu, F, I, T};
use crate::ppu;
use crate::bios_calls::{Job, BREATHER};
use crate::maths;
use crate::system::System;

pub const SIZE: usize = 0x4000;

/// What of the stand-in runs on the CPU, built from `stand-in/`: taking interrupts, waiting for
/// them, and the sound driver.
const STAND_IN: &[u8] = include_bytes!("../stand-in/bios.bin");
/// Where its table of entries is: IntrWait, VBlankIntrWait, Halt, CustomHalt and the sound calls.
const ENTRIES: u32 = 0x400;

const IRQ_DISPATCH: u32 = 0x128;
const SWI_RETURN: u32 = 0x188;
/// Where a long call waits, in system mode, while an interrupt it let in is handled: an SWI
/// that goes on with it.
const RESUME: u32 = 0x300;
/// That SWI's number, which no game's call uses.
const RESUME_CALL: u32 = 0xFD;
/// Where a console with no cartridge waits for a parent to send it a program: an SWI that
/// takes what came, then a halt, round again.
const LISTEN: u32 = 0x320;
const LISTEN_CALL: u32 = 0xFE;
/// Where HardReset goes on: an SWI, round and round, that lets the time of the BIOS's start-up
/// pass, with a RegisterRamReset of everything in between. Its return skips the branch back once
/// the time is up.
const START_UP: u32 = 0x340;
const START_UP_CALL: u32 = 0xFB;
/// Where the SWI returns to while the stacks are set up, and while the rest goes by.
const START_UP_FIRST: u32 = START_UP + 4;
const START_UP_REST: u32 = START_UP + 20;
/// Where SoftReset goes on between steps: an SWI that takes the next.
const SOFT_RESET: u32 = 0x360;
const SOFT_RESET_CALL: u32 = 0xFA;
/// What waiting at `RESUME` or `SOFT_RESET` costs that the BIOS doesn't spend: two fetches
/// there, and the SWI.
const RESUME_COST: u32 = 2 + 3;
/// What a read of the BIOS gives once the CPU has left it after starting the game.
const STARTUP_LATCH: u32 = 0xE129_F000;

const fn branch(from: u32, to: u32) -> u32 {
    0xEA00_0000 | ((to.wrapping_sub(from + 8) >> 2) & 0xFF_FFFF)
}

/// The vectors and the code that has to run on the CPU.
pub fn image() -> Box<[u8; SIZE]> {
    let mut bios = Box::new([0; SIZE]);
    bios[..STAND_IN.len()].copy_from_slice(STAND_IN);
    let mut put = |at: u32, words: &[u32]| {
        for (i, word) in words.iter().enumerate() {
            let at = at as usize + i * 4;
            bios[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    };
    // Reset: SoftReset's call, which Rust does. SWI: returns, once Rust has done the call or sent
    // the CPU to a stub.
    put(0x00, &[0xEF00_0000]); // swi 0
    put(0x08, &[branch(0x08, SWI_RETURN)]);
    put(0x18, &[branch(0x18, IRQ_DISPATCH)]);
    put(SWI_RETURN, &[0xE1B0_F00E, 0, 0xE3A0_2004]); // movs pc, lr
    put(
        RESUME,
        &[0xEF00_0000 | RESUME_CALL << 16, branch(RESUME + 4, RESUME)],
    );
    put(
        LISTEN,
        &[
            0xEF00_0000 | LISTEN_CALL << 16,
            0xE3A0_C301, // mov r12, #0x04000000
            0xE3A0_3000, // mov r3, #0
            0xE5CC_3301, // strb r3, [r12, #0x301]  (HALTCNT)
            branch(LISTEN + 16, LISTEN),
        ],
    );
    put(
        START_UP,
        &[
            0xEF00_0000 | START_UP_CALL << 16,
            branch(START_UP_FIRST, START_UP),
            0xE3A0_00FF, // mov r0, #0xFF
            0xEF01_0000, // swi 0x01  (RegisterRamReset)
            0xEF00_0000 | START_UP_CALL << 16,
            branch(START_UP_REST, START_UP_REST - 4),
        ],
    );
    put(
        SOFT_RESET,
        &[0xEF00_0000 | SOFT_RESET_CALL << 16, branch(SOFT_RESET + 4, SOFT_RESET)],
    );
    bios
}

/// Starts the game as the BIOS leaves things when it hands over, and when: `bios_tests` holds
/// it against a dump's.
pub fn skip(cpu: &mut Cpu, system: &mut System) {
    let lines = START_UP_FRAMES * ppu::LINES as u64 + START_UP_LINE;
    system.started_up(lines, START_UP_INTO_LINE);
    hand_over(cpu, system, 0x0800_0000);
    cpu.r[14] = 0x0800_0000;
}

/// Has a console with no cartridge wait for a parent to send it a program.
pub fn listen(cpu: &mut Cpu, system: &mut System) {
    stacks(cpu);
    cpu.set_cpsr(0x1F | I | F);
    cpu.r[15] = LISTEN;
    cpu.flush(system);
    crate::listen::Listener::start(system);
}

/// Starts code at `entry` as the BIOS leaves things when it hands over.
pub fn hand_over(cpu: &mut Cpu, system: &mut System, entry: u32) {
    stacks(cpu);
    cpu.r[15] = entry;
    cpu.flush(system);
    system.boot_from_bios(STARTUP_LATCH);
}

/// The stacks as the BIOS sets them, the CPU left in system mode.
fn stacks(cpu: &mut Cpu) {
    cpu.set_cpsr(0x13);
    cpu.r[13] = 0x0300_7FE0;
    cpu.set_cpsr(0x12);
    cpu.r[13] = 0x0300_7FA0;
    cpu.set_cpsr(0x1F);
    cpu.r[13] = 0x0300_7F00;
}

/// The cycles the BIOS's dispatcher spends around a call, on top of the comment's read and of
/// what the stand-in's own SWI, branch and return take on the CPU: measured on the BIOS, from
/// the SWI to the call's first instruction and from its last back to the caller.
const DISPATCH: u64 = 38;
/// Of those, the ones on the way back, after the call.
const DISPATCH_OUT: u64 = 12;
/// Of those, the ones before the read, which matter to a prefetch the read cuts off.
const BEFORE_READ: u64 = 8;
/// What the BIOS's calls written in Thumb leave in r3: the dispatcher's address they return to.
pub(crate) const THUMB_RETURN: u32 = 0x170;

/// Does SWI `number` for the CPU, which has just taken it.
pub fn call(cpu: &mut Cpu, system: &mut System, comment: u32) {
    let number = if cpu.spsr() & T != 0 {
        comment & 0xFF
    } else {
        comment >> 16 & 0xFF
    };
    let [r0, r1, r2, r3] = [cpu.r[0], cpu.r[1], cpu.r[2], cpu.r[3]];
    if let Some(entry) = entry(number) {
        let at = (ENTRIES + 4 * entry) as usize;
        cpu.r[15] = u32::from_le_bytes(STAND_IN[at..at + 4].try_into().unwrap());
        cpu.flush(system);
        return;
    }
    if !matches!(
        number,
        0x26
            | SOFT_RESET_CALL
            | START_UP_CALL
            | RESUME_CALL
            | LISTEN_CALL
    ) {
        // The dispatcher reads the comment byte back from the caller's code (ldrb [lr, #-2]),
        // at the cost of an access there.
        system.tick(BEFORE_READ);
        read8(system, cpu.r[14].wrapping_sub(2));
        system.tick(DISPATCH - BEFORE_READ - DISPATCH_OUT);
    }
    let cycles = match number {
        0x00 => {
            soft_reset(cpu, system);
            0
        }
        0x06 => answer(cpu, maths::div(r0, r1)),
        0x07 => answer(cpu, maths::div_arm(r0, r1)),
        0x09 => answer(cpu, maths::arc_tan(r0)),
        0x0A => answer(cpu, maths::arc_tan2(r0, r1)),
        0x01 | 0x08 | 0x0B..=0x19 | 0x1F | 0x25 => {
            let job = Job::new(number, [r0, r1, r2, r3], cpu.user_sp()).unwrap();
            let frame = [cpu.spsr(), cpu.r[14]];
            let until = system.now + BREATHER;
            go_on(cpu, system, job, frame, until);
            0
        }
        0x26 => {
            hard_reset(cpu, system);
            0
        }
        // A game's own SWI 0xFA or 0xFB does nothing.
        SOFT_RESET_CALL => {
            if cpu.r[14] == SOFT_RESET + 4 {
                clear_stacks(cpu, system);
            }
            0
        }
        START_UP_CALL => {
            if cpu.r[14] == START_UP_FIRST {
                if pass(cpu, system, 6) {
                    cpu.r[14] += 4;
                }
            } else if cpu.r[14] == START_UP_REST {
                start_up(cpu, system);
            }
            0
        }
        RESUME_CALL => {
            resume(cpu, system);
            0
        }
        // A game's own SWI 0xFE does nothing; the listening console's, from its loop, takes
        // what came.
        LISTEN_CALL => {
            if cpu.r[14] == LISTEN + 4 && system.listener.listening() {
                crate::listen::step(cpu, system);
            }
            0
        }
        _ => 0,
    };
    system.tick(cycles);
    // A long call, which may not have ended, has its way back on its own.
    if !matches!(
        number,
        0x00 | 0x01
            | 0x08
            | 0x0B..=0x19
            | 0x1F
            | 0x25 | 0x26
            | SOFT_RESET_CALL
            | START_UP_CALL
            | RESUME_CALL
            | LISTEN_CALL
    ) {
        system.tick(DISPATCH_OUT);
    }
}

/// Gives the caller what a call of arithmetic comes to, and returns its cycles.
fn answer(cpu: &mut Cpu, answer: maths::Answer) -> u64 {
    [cpu.r[0], cpu.r[1], cpu.r[3]] = answer.r;
    answer.cycles
}

/// Which of the stand-in's entries does SWI `number` on the CPU, if one does.
fn entry(number: u32) -> Option<u32> {
    match number {
        0x04 => Some(0),
        0x05 => Some(1),
        0x02 | 0x03 => Some(2),
        0x27 => Some(3),
        0x1A..=0x1E | 0x20..=0x24 | 0x28..=0x2A => Some(4),
        _ => None,
    }
}

/// What the BIOS's own calls keep on the caller's stack, below its stack pointer, while they
/// run: a waiting call's frame goes below that, so that they find it as they left it.
const BIOS_FRAME: u32 = 64;

/// Runs a long call on, from the supervisor mode its SWI left the CPU in, with `frame` the
/// caller's CPSR and return address. If it ends, the CPU returns to the caller; if the BIOS
/// would take an interrupt first, the call waits on the stack and the CPU at `RESUME`, in
/// system mode with the caller's interrupt bits, so that the interrupt comes.
fn go_on(cpu: &mut Cpu, system: &mut System, mut job: Job, frame: [u32; 2], until: u64) {
    let [caller, back] = frame;
    if let Some([r0, r1, r3]) = job.run_to(system, caller & I == 0, until) {
        system.tick(DISPATCH_OUT);
        cpu.r[14] = back;
        cpu.set_spsr(caller);
        [cpu.r[0], cpu.r[1], cpu.r[3]] = [r0, r1, r3];
        return;
    }
    let interruptible = caller & I == 0 && Job::interruptible(job.number);
    let interrupted = interruptible && system.ime && system.irq_ready();
    let frame_ends = job.number == 0x25 && system.frame_done;
    if (system.stopped || system.owes()) && !interrupted && !frame_ends && system.now < until {
        system.paused = Some(Paused { job, frame, until });
        return;
    }
    let sp = cpu
        .user_sp()
        .wrapping_sub(BIOS_FRAME + 4 * (2 + Job::WORDS as u32));
    for (i, word) in frame.into_iter().chain(job.to_words()).enumerate() {
        crate::cheat::Memory::write32(system, sp.wrapping_add(4 * i as u32), word);
    }
    cpu.set_user_sp(sp);
    let masked = if interruptible { 0 } else { I };
    cpu.set_cpsr(0x1F | caller & (I | F) | masked);
    cpu.r[15] = RESUME;
    cpu.flush(system);
}

/// Goes on with the call waiting on the stack, once the interrupt is handled.
fn resume(cpu: &mut Cpu, system: &mut System) {
    // A game's own SWI 0xFD, from anywhere but the stub, does nothing.
    if cpu.r[14] != RESUME + 4 {
        return;
    }
    let sp = cpu.user_sp();
    let mut words = [0; 2 + Job::WORDS];
    for (i, word) in words.iter_mut().enumerate() {
        *word = crate::cheat::Memory::read32(system, sp.wrapping_add(4 * i as u32));
    }
    let Some(mut job) = Job::from_words(words[2..].try_into().unwrap()) else {
        return;
    };
    // The BIOS goes on where it stopped; this one also had the CPU refill at RESUME and run its
    // SWI there, after an interrupt or a breather.
    job.owed = job.owed.saturating_add(RESUME_COST);
    cpu.set_user_sp(sp.wrapping_add(4 * words.len() as u32 + BIOS_FRAME));
    let until = system.now + BREATHER;
    go_on(cpu, system, job, [words[0], words[1]], until);
}

/// A long call stopped where the host asked the clock to stop, with the CPU still in its SWI:
/// unlike one that waits for an interrupt, it leaves the machine as it was, and goes on the
/// same whenever it does.
#[derive(Clone, Copy, Debug)]
pub struct Paused {
    job: Job,
    frame: [u32; 2],
    until: u64,
}

/// Goes on with the call `System::paused` holds.
pub fn go_on_paused(cpu: &mut Cpu, system: &mut System) {
    if let Some(Paused { job, frame, until }) = system.paused.take() {
        go_on(cpu, system, job, frame, until);
    }
}

fn read8(system: &mut System, addr: u32) -> u8 {
    system.read8(addr, Access::NONSEQ)
}

/// SoftReset's flag, which says where the game starts, as the BIOS reads it: through a mirror.
const RESET_FLAG: u32 = 0x03FF_FFFA;
/// The words it clears, the stacks and the BIOS's own, and how many of them in one step: together
/// with the way round to the next, well under what a console may run past its turn on a cable,
/// `wire::OVERRUN`.
const STACKS: u32 = 0x0300_7E00;
const STACK_WORDS: u32 = 128;
const STACK_STEP: u32 = 32;
/// Where it then loads the registers from, all 0 by now.
const RESET_REGISTERS: u32 = 0x03FF_FFCC;

/// SoftReset: looks where the game is to start, then goes to the stub that has the memory cleared.
/// The registers, which are the game's no more, keep the flag (r0) and the words done (r1).
fn soft_reset(cpu: &mut Cpu, system: &mut System) {
    system.tick(2);
    cpu.r[0] = read8(system, RESET_FLAG) as u32;
    cpu.r[1] = 0;
    system.tick(31);
    cpu.r[15] = SOFT_RESET;
    cpu.flush(system);
}

/// A step of SoftReset's clearing, and after the last the game. No interrupt comes in between, as
/// the CPU stays in the supervisor mode the SWI left it in.
fn clear_stacks(cpu: &mut Cpu, system: &mut System) {
    let mut owed = RESUME_COST as u64;
    let mut spend = |system: &mut System, cycles: u64| {
        let paid = cycles.min(owed);
        owed -= paid;
        system.tick(cycles - paid);
    };
    let first = cpu.r[1];
    let end = first.saturating_add(STACK_STEP).min(STACK_WORDS);
    for i in first..end {
        spend(system, 1);
        system.write32(STACKS + 4 * i, 0, Access::NONSEQ);
        spend(system, if i == STACK_WORDS - 1 { 2 } else { 4 });
    }
    cpu.r[1] = end;
    if end < STACK_WORDS {
        cpu.r[15] = SOFT_RESET;
        cpu.flush(system);
        return;
    }
    spend(system, 5);
    for i in 0..13 {
        let access = if i == 0 { Access::NONSEQ } else { Access::SEQ };
        system.read32(RESET_REGISTERS + 4 * i, access);
    }
    spend(system, 7);
    let entry = if cpu.r[0] == 0 { 0x0800_0000 } else { 0x0200_0000 };
    cpu.r[..13].fill(0);
    start_game(cpu, system, entry);
}

/// Jumps to `entry` with the stacks set and r0 zero, as SoftReset does.
fn start_game(cpu: &mut Cpu, system: &mut System, entry: u32) {
    for mode in [0x13, 0x12] {
        cpu.set_cpsr(0xC0 | mode);
        cpu.r[14] = 0;
        cpu.set_spsr(0);
    }
    stacks(cpu);
    cpu.r[0] = 0;
    cpu.r[14] = entry;
    cpu.r[15] = entry;
    cpu.flush(system);
    system.leave_bios(STARTUP_LATCH);
}

/// The frames from power on, or from the V-blank before a HardReset, to the last one of the
/// BIOS's start-up, which keeps time by them; and the cycles from there to the jump to the
/// game, which comes at the same point of a line either way. All were measured on the BIOS, as
/// was the point in a frame from which one more goes by.
const START_UP_FRAMES: u64 = 270;
const START_UP_END: u64 = (228 - 160 + START_UP_LINE) * ppu::CYCLES_PER_LINE + START_UP_INTO_LINE;
const START_UP_LINE: u64 = 126;
const START_UP_INTO_LINE: u64 = 847;
const START_UP_LATE: u64 = 278_841;
/// What setting the stacks up and clearing their memory takes, before everything else goes, less
/// the way there from the SWI that lets it pass.
const START_UP_STACKS: u64 = 827;
/// The most that goes by in one step of the start-up, and what the way round to the next takes
/// at most: together well under what a console may run past its turn on a cable, `wire::OVERRUN`.
const START_UP_STEP: u64 = 256;
const START_UP_ROUND: u64 = 64;
/// The V-blanks from the one before a HardReset between which Start and Select, held with no
/// other button of KEYINPUT's low byte, have the BIOS wait for a program and not start the
/// cartridge; and the one from which it waits.
const SKIP_CART: std::ops::RangeInclusive<u64> = 72..=150;
const LOGO_DONE: u64 = 219;
/// Then a button other than those two starts the cartridge after all: the frames the BIOS goes
/// on listening after it, and those from there to the last one of the start-up.
pub const LEAVING_FRAMES: u8 = 33;
const LEFT_FRAMES: u64 = 52;
/// KEYINPUT's low byte with Start and Select held alone, and the bits of the other buttons.
const START_SELECT: u16 = 0xF3;

/// HardReset, the console's start-up over again: the memory and registers cleared, then the
/// game started as it was at first. The logo is in the BIOS alone, so without a dump the screen
/// stays blank as long as it would show. The time that ends is kept in r4 and r5, the time the
/// stacks are set up by in r6 and r7, and whether Start and Select were held in r8.
fn hard_reset(cpu: &mut Cpu, system: &mut System) {
    let frame = ppu::CYCLES_PER_LINE * ppu::LINES as u64;
    let since = system.since_vblank();
    let late = if since >= START_UP_LATE { frame } else { 0 };
    let end = system.now + late + START_UP_FRAMES * frame + START_UP_END - since;
    system.write8(0x0400_0208, 0, Access::NONSEQ);
    let first = system.now + START_UP_STACKS;
    stacks(cpu);
    cpu.set_cpsr(0x1F | I | F);
    for (i, time) in [(4, end), (6, first)] {
        cpu.r[i] = time as u32;
        cpu.r[i + 1] = (time >> 32) as u32;
    }
    cpu.r[8] = 0;
    cpu.r[15] = START_UP;
    cpu.flush(system);
}

/// Lets a step of the time until the one in `r[at]` and the register after it pass. True once
/// it is all gone.
fn pass(cpu: &Cpu, system: &mut System, at: usize) -> bool {
    let end = cpu.r[at] as u64 | (cpu.r[at + 1] as u64) << 32;
    let left = end.saturating_sub(system.now);
    let last = left <= START_UP_STEP + START_UP_ROUND;
    // Each round looks alike, but not to the clock: the loop watch mustn't run it past the end.
    system.touches = system.touches.wrapping_add(1);
    system.tick(if last { left } else { START_UP_STEP });
    last
}

/// Goes on with the start-up of a console that listened for a program with a cartridge in, now
/// that it starts it after all.
pub fn start_cart(cpu: &mut Cpu, system: &mut System) {
    let frame = ppu::CYCLES_PER_LINE * ppu::LINES as u64;
    let end = system.now - system.since_vblank() + LEFT_FRAMES * frame + START_UP_END;
    [cpu.r[4], cpu.r[5]] = [end as u32, (end >> 32) as u32];
    cpu.r[8] = 0;
    cpu.r[15] = START_UP_REST - 4;
    cpu.flush(system);
}

/// Whether a button is held that has a console listening with a cartridge in start it.
pub fn cart_button_held(system: &System) -> bool {
    !system.keys & START_SELECT != 0
}

/// A step of the start-up's time, and at its end the game, as a SoftReset leaves things for it.
/// Without a cartridge, or with one whose header is bad, the console waits for a program for
/// good, which the BIOS takes one from all along; with Start and Select held while the logo
/// shows, once that is over.
fn start_up(cpu: &mut Cpu, system: &mut System) {
    if !system.cart.bootable {
        listen(cpu, system);
        return;
    }
    // Before the step: the buttons are this frame's, and the step may end in the next.
    let frame = ppu::CYCLES_PER_LINE * ppu::LINES as u64;
    let end = cpu.r[4] as u64 | (cpu.r[5] as u64) << 32;
    let last = end - START_UP_END;
    let vblank = START_UP_FRAMES.saturating_sub(last.saturating_sub(system.now).div_ceil(frame));
    if SKIP_CART.contains(&vblank) && system.keys & 0xFF == START_SELECT {
        cpu.r[8] = 1;
    }
    if cpu.r[8] != 0 && vblank >= LOGO_DONE - 1 {
        listen(cpu, system);
        system.listener.has_cart();
        return;
    }
    if !pass(cpu, system, 4) {
        return;
    }
    // The BIOS leaves no interrupt waiting, nor its flag that sends SoftReset to EWRAM, which is
    // in the memory RegisterRamReset keeps.
    crate::cheat::Memory::write16(system, 0x0400_0202, 0xFFFF);
    for at in (0x0300_7E00..0x0300_8000).step_by(4) {
        crate::cheat::Memory::write32(system, at, 0);
    }
    cpu.r[..13].fill(0);
    start_game(cpu, system, 0x0800_0000);
}

#[cfg(test)]
mod tests {
    use super::*;

    const EWRAM: u32 = 0x0200_0000;

    fn system() -> System {
        System::new(crate::cart::Cart::new(vec![0; 0x200].into()), image())
    }

    fn put(system: &mut System, at: u32, bytes: &[u8]) {
        for (i, &byte) in bytes.iter().enumerate() {
            system.write8(at + i as u32, byte, Access::NONSEQ);
        }
    }

    fn get(system: &mut System, at: u32, len: usize) -> Vec<u8> {
        (0..len as u32).map(|i| read8(system, at + i)).collect()
    }

    #[test]
    fn lz77_copies_back_references() {
        let mut system = system();
        let packed = [0x10, 0x0A, 0, 0, 0x10, b'A', b'B', b'C', 0x30, 0x02, b'X'];
        put(&mut system, EWRAM, &packed);
        Job::new(0x11, [EWRAM, EWRAM + 0x100, 0, 0], 0)
            .unwrap()
            .run(&mut system, false);
        assert_eq!(get(&mut system, EWRAM + 0x100, 10), b"ABCABCABCX");
    }

    #[test]
    fn cpu_set_copies_and_fills() {
        let mut system = system();
        put(&mut system, EWRAM, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let call = |system: &mut System, r: [u32; 4]| {
            Job::new(0x0B, r, 0).unwrap().run(system, false).unwrap();
        };
        call(&mut system, [EWRAM, EWRAM + 0x100, 3, 0]);
        assert_eq!(get(&mut system, EWRAM + 0x100, 8), [1, 2, 3, 4, 5, 6, 0, 0]);
        call(
            &mut system,
            [EWRAM, EWRAM + 0x200, 2 | 1 << 24 | 1 << 26, 0],
        );
        assert_eq!(
            get(&mut system, EWRAM + 0x200, 12),
            [1, 2, 3, 4, 1, 2, 3, 4, 0, 0, 0, 0]
        );
    }

    #[test]
    fn cpu_fast_set_moves_whole_blocks_of_eight_words() {
        let mut system = system();
        put(&mut system, EWRAM, &[0xAB; 4]);
        Job::new(0x0C, [EWRAM, EWRAM + 0x100, 5 | 1 << 24, 0], 0)
            .unwrap()
            .run(&mut system, false)
            .unwrap();
        let filled = get(&mut system, EWRAM + 0x100, 36);
        assert!(filled[..32].iter().all(|&byte| byte == 0xAB));
        assert_eq!(filled[32..], [0; 4]);
    }

    /// A console with `code` in IWRAM, about to run it in system mode with interrupts let in.
    fn running(code: &[u32]) -> crate::Gba {
        let mut gba = crate::Gba::new(vec![0; 0x200], None, 48_000);
        for (i, &word) in code.iter().enumerate() {
            gba.system.write32(0x0300_0000 + 4 * i as u32, word, Access::NONSEQ);
        }
        gba.cpu.set_cpsr(0x1F);
        gba.cpu.r[15] = 0x0300_0000;
        gba.cpu.flush(&mut gba.system);
        gba
    }

    #[test]
    fn soft_reset_starts_the_game_where_the_flag_says() {
        for (flag, entry, refill) in [(0, 0x0800_0000, None), (1, 0x0200_0000, Some(12))] {
            let mut gba = running(&[0xEF00_0000]); // swi 0
            for at in (0x0300_7C00..0x0300_8000).step_by(4) {
                gba.system.write32(at, u32::MAX, Access::NONSEQ);
            }
            gba.system.write8(0x0300_7FFA, flag, Access::NONSEQ);
            gba.cpu.r[..15].fill(5);
            let start = gba.system.now;
            let mut steps = 0;
            while gba.cpu.r[14] != entry {
                let before = gba.system.now;
                gba.step();
                steps += 1;
                assert!(gba.system.now - before < 400);
            }
            // By way of the stub.
            assert!(steps > 3);
            let took = gba.system.now - start;
            if let Some(refill) = refill {
                // The SWI, the dispatcher with its read, and the call.
                let call = 2 + 1 + 31 + 128 * 6 - 2 + 5 + 13 + 7;
                assert_eq!(took, 3 + 26 + 1 + call + refill);
            }
            assert_eq!(gba.cpu.r[..13], [0; 13]);
            assert_eq!((gba.cpu.r[13], gba.cpu.cpsr), (0x0300_7F00, 0x1F));
            for (mode, stack) in [(0x13, 0x0300_7FE0), (0x12, 0x0300_7FA0)] {
                gba.cpu.set_cpsr(0xC0 | mode);
                assert_eq!((gba.cpu.r[13], gba.cpu.r[14], gba.cpu.spsr()), (stack, 0, 0));
            }
            let iwram = gba.system.iwram();
            assert!(iwram[0x7E00..].iter().all(|&byte| byte == 0));
            assert!(iwram[0x7C00..0x7E00].iter().all(|&byte| byte == 0xFF));
        }
    }

    /// The calls of arithmetic come back with their registers after their own time and the
    /// dispatcher's.
    #[test]
    fn arithmetic_comes_back_to_the_caller() {
        let numbers = [100u32, 7];
        for (number, answer) in [
            (0x06, maths::div(numbers[0], numbers[1])),
            (0x07, maths::div_arm(numbers[0], numbers[1])),
            (0x08, maths::sqrt(numbers[0])),
            (0x09, maths::arc_tan(numbers[0])),
            (0x0A, maths::arc_tan2(numbers[0], numbers[1])),
            (0x0D, maths::checksum()),
        ] {
            let mut gba = running(&[0xEF00_0000 | number << 16, 0xEAFF_FFFE]);
            gba.cpu.r[..5].copy_from_slice(&[numbers[0], numbers[1], 22, 33, 44]);
            let start = gba.system.now;
            // The SWI with its call, then the way back: the branch at 0x08 and the return.
            gba.step();
            assert_eq!(gba.system.now - start, 3 + DISPATCH + 1 + answer.cycles, "{number:#x}");
            while gba.cpu.r[15] < 0x0300_0000 {
                gba.step();
            }
            let [r0, r1, r3] = answer.r;
            assert_eq!(gba.cpu.r[..5], [r0, r1, 22, r3, 44], "{number:#x}");
        }
    }

    /// RegisterRamReset's times on the console, from the SWI until the caller goes on.
    #[test]
    fn register_ram_reset_takes_the_consoles_time() {
        for (flags, console) in [
            (0u32, 186),
            (0x80, 596),
            (0x20, 340),
            (0x40, 389),
            (0x01, 434_426),
            (0x02, 13_354),
            (0x04, 922),
            (0x08, 64_762),
            (0x10, 666),
            (0xFF, 514_153),
        ] {
            let mut gba = running(&[0xEF01_0000, 0xEAFF_FFFE]);
            gba.cpu.r[0] = flags;
            let start = gba.system.now;
            gba.step();
            // Then the branch at 0x08 and the return, 3 cycles each.
            assert_eq!(gba.system.now - start + 6, console, "{flags:#x}");
        }
    }

    /// A call an interrupt comes in the middle of waits on the stack, and goes on afterwards as if
    /// it hadn't, the way there and back paid for.
    #[test]
    fn a_call_waits_on_the_stack_for_an_interrupt() {
        const IE: u32 = 0x0400_0200;
        // CpuSet's fill of 500 words.
        let run = |after: Option<u64>| {
            let mut gba = running(&[0xEF0B_0000, 0xEAFF_FFFE]);
            let sp = 0x0300_7F00;
            gba.cpu.r[13] = sp;
            gba.cpu.r[..4].copy_from_slice(&[EWRAM, EWRAM + 0x100, 500 | 5 << 24, 0]);
            gba.system.write32(EWRAM, 0x1234_5678, Access::NONSEQ);
            if let Some(after) = after {
                // Timer 0's interrupt, once.
                let count = (0x1_0000 - after) as u16;
                gba.system.write16(IE, 8, Access::NONSEQ);
                gba.system.write16(IE + 8, 1, Access::NONSEQ);
                gba.system.write32(0x0400_0100, 0x00C0_0000 | count as u32, Access::NONSEQ);
            }
            let start = gba.system.now;
            let mut waited = false;
            while gba.cpu.r[1] != EWRAM + 0x100 + 2000 {
                gba.step();
                if gba.cpu.r[15] == RESUME + 8 {
                    waited = true;
                    assert_eq!(gba.cpu.cpsr & 0x9F, 0x1F);
                    assert!(gba.cpu.r[13] < sp);
                    // As handled, but in no time.
                    gba.system.ie = 0;
                }
            }
            assert_eq!(waited, after.is_some());
            assert_eq!(gba.cpu.user_sp(), sp);
            let done = [gba.cpu.r[0], gba.cpu.r[1], gba.cpu.r[2], gba.cpu.r[3]];
            (done, gba.system.now - start, gba.system.ewram()[..0x1000].to_vec())
        };
        let whole = run(None);
        assert_eq!(whole.0, [EWRAM + 4, EWRAM + 0x100 + 2000, 500 | 5 << 24, THUMB_RETURN]);
        for after in [500, 1001, 3003] {
            let (r, cycles, memory) = run(Some(after));
            assert_eq!((r, cycles), (whole.0, whole.1), "after {after}");
            assert!(memory == whole.2, "after {after}");
        }
    }
}
