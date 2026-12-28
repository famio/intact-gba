//! The stand-in BIOS's own code (`stand-in/`), run on the emulated CPU: the waits, and the sound
//! driver against what the console's does as games see it: its structures, and the sound it leaves
//! in the buffer. The mixer is held against a plain model, written here apart from it from the
//! same description.

use crate::Gba;
use crate::cheat::Memory;
use crate::cpu::{I, T};

const FREE: u32 = 0x6873_6D53;
const WORK: u32 = 0x0300_7FF0;
const AREA: u32 = 0x0300_1000;
const AREA_BYTES: u32 = 0xFB0;
const PLAYER: u32 = 0x0300_2000;
const TRACKS: u32 = 0x0300_2100;
const PSG: u32 = 0x0300_2800;
const CODE: u32 = 0x0300_6000;
const STACK: u32 = 0x0300_7F00;
const VOICE: u32 = AREA + 0x50;
const BUFFER: u32 = AREA + 0x350;
const SIDE: u32 = 0x630;
/// What the interrupt handler counts in.
const TAKEN: u32 = 0x0200_0000;
const SONG: u32 = 0x0200_1000;
const TRACK_DATA: u32 = 0x0200_1100;
const INSTRUMENTS: u32 = 0x0200_2000;
const WAVES: u32 = 0x0200_4000;
/// The log the test's callbacks write: the next entry's address, then the entries.
const LOG: u32 = 0x0203_F000;
/// Samples in ROM, where games keep theirs.
const ROM_WAVE: u32 = 0x0800_1000;
const ROM_WAVE_LENGTH: u32 = 0x3000;

const CALLER: u32 = CODE;
const HANDLER: u32 = CODE + 0x40;
const CALLBACKS: u32 = CODE + 0x100;
const CALLBACK_BYTES: u32 = 0x40;

// mov lr, pc; bx r12; b .
const CALL_FROM_ARM: [u32; 3] = [0xE1A0_E00F, 0xE12F_FF1C, 0xEAFF_FFFE];
// bl to the bx; b .; bx r7
const CALL_FROM_THUMB: [u16; 4] = [0xF000, 0xF801, 0xE7FE, 0x4738];
/// Acknowledges what is waiting and enabled, notes it for IntrWait and counts the interrupt.
const ACKNOWLEDGE: [u32; 13] = [
    0xE3A0_0301, // mov r0, #0x04000000
    0xE590_1200, // ldr r1, [r0, #0x200]
    0xE001_1821, // and r1, r1, r1, lsr #16
    0xE280_2C02, // add r2, r0, #0x200
    0xE1C2_10B2, // strh r1, [r2, #2]
    0xE510_2008, // ldr r2, [r0, #-8]
    0xE182_2001, // orr r2, r2, r1
    0xE140_20B8, // strh r2, [r0, #-8]
    0xE3A0_2402, // mov r2, #0x02000000
    0xE592_3000, // ldr r3, [r2]
    0xE283_3001, // add r3, r3, #1
    0xE582_3000, // str r3, [r2]
    0xE12F_FF1E, // bx lr
];
/// Logs lr, r0 to r2 and its tag, wrecks what a function may, and returns 0x12 by `mov pc, lr`,
/// which takes a caller in ARM state.
const LOG_FROM_ARM: [u32; 14] = [
    0xE59F_302C, // ldr r3, log
    0xE593_C000, // ldr r12, [r3]
    0xE48C_E004, // str lr, [r12], #4
    0xE59F_E01C, // ldr lr, tag
    0xE8AC_4007, // stmia r12!, {r0-r2, lr}
    0xE583_C000, // str r12, [r3]
    0xE51C_E014, // ldr lr, [r12, #-20]
    0xE3A0_0012, // mov r0, #0x12
    0xE3A0_1000, // mov r1, #0
    0xE3E0_2000, // mvn r2, #0
    0xE3A0_C000, // mov r12, #0
    0xE1A0_F00E, // mov pc, lr
    0,           // the tag
    LOG,
];
/// The same in Thumb, returning by `pop {pc}`, which takes a caller in Thumb state.
const LOG_FROM_THUMB: [u16; 20] = [
    0xB570, // push {r4-r6, lr}
    0x4B08, // ldr r3, log
    0x681C, // ldr r4, [r3]
    0x4675, // mov r5, lr
    0x6025, // str r5, [r4]
    0x6060, // str r0, [r4, #4]
    0x60A1, // str r1, [r4, #8]
    0x60E2, // str r2, [r4, #12]
    0x4D03, // ldr r5, tag
    0x6125, // str r5, [r4, #16]
    0x3414, // add r4, #20
    0x601C, // str r4, [r3]
    0x2012, // mov r0, #0x12
    0x2100, // mov r1, #0
    0xBD70, // pop {r4-r6, pc}
    0x46C0, // nop
    0, 0, // the tag
    LOG as u16, (LOG >> 16) as u16,
];

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() as u64 * n as u64 >> 32) as u32
    }

    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
}

struct Console {
    gba: Gba,
}

impl Console {
    fn new() -> Self {
        let mut rom = vec![0; 0x8000];
        rom[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        let mut random = Random(0x1234_5678);
        let head = [0x4000_0000, 13379 << 10, 0x400, ROM_WAVE_LENGTH];
        for (i, word) in head.into_iter().enumerate() {
            rom[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&u32::to_le_bytes(word));
        }
        for i in 0..=ROM_WAVE_LENGTH as usize {
            rom[0x1010 + i] = random.next() as u8;
        }
        let mut console = Self { gba: Gba::new(rom, None, 48_000) };
        for (i, word) in ACKNOWLEDGE.into_iter().enumerate() {
            console.put(HANDLER + 4 * i as u32, word);
        }
        console.put(0x0300_7FFC, HANDLER);
        console.put(LOG, LOG + 4);
        console
    }

    /// With the sound driver set up, its timer off so that no transfer takes time.
    fn with_sound() -> Self {
        let mut console = Self::new();
        console.swi(0x1A, [AREA, 0, 0, 0]);
        console.put16(0x0400_0102, 0);
        console
    }

    fn put(&mut self, at: u32, word: u32) {
        self.gba.system.write32(at, word);
    }

    fn put16(&mut self, at: u32, half: u16) {
        self.gba.system.write16(at, half);
    }

    fn put8(&mut self, at: u32, byte: u8) {
        self.gba.system.write8(at, byte);
    }

    fn put_bytes(&mut self, at: u32, bytes: &[u8]) {
        for (i, &byte) in bytes.iter().enumerate() {
            self.put8(at + i as u32, byte);
        }
    }

    fn get(&mut self, at: u32) -> u32 {
        self.gba.system.read32(at)
    }

    fn get16(&mut self, at: u32) -> u16 {
        self.gba.system.read16(at)
    }

    fn get8(&mut self, at: u32) -> u8 {
        self.gba.system.read8(at)
    }

    fn bytes(&mut self, at: u32, len: u32) -> Vec<u8> {
        (0..len).map(|i| self.get8(at + i)).collect()
    }

    /// One instruction, or waking up, or taking an interrupt. The last two are done here, as
    /// `run_until` takes the instructions after them in the same go.
    fn step(&mut self) {
        let Gba { cpu, system, .. } = &mut self.gba;
        if system.halted {
            if system.irq_waiting() {
                system.wake();
                return;
            }
            if !system.frame_done {
                system.skip_to_event();
                return;
            }
        } else if system.ime && system.irq_ready() && cpu.cpsr & I == 0 {
            cpu.interrupt(system);
            return;
        }
        self.gba.run_until(self.gba.system.now + 1);
    }

    /// Sets the CPU off at `at` (bit 0 for Thumb) in system mode.
    fn jump(&mut self, at: u32) {
        let cpu = &mut self.gba.cpu;
        cpu.set_cpsr(0x1F | if at & 1 != 0 { T } else { 0 } | cpu.cpsr & I);
        cpu.r[15] = at & !1;
        cpu.flush(&mut self.gba.system);
    }

    fn at(&self, from: u32, bytes: u32) -> bool {
        (from..from + bytes).contains(&self.gba.cpu.r[15])
    }

    /// Runs until the CPU is in the endless loop at `trap`; the cycles that took.
    fn run_to(&mut self, trap: u32, limit: u64) -> u64 {
        let start = self.gba.system.now;
        // r15 is ahead of the loop by two opcodes at most.
        while !(self.at(trap, 12) && self.gba.cpu.mode() == 0x1F && !self.gba.system.halted) {
            self.step();
            let spent = self.gba.system.now - start;
            assert!(spent < limit, "still going after {spent} cycles, at {:x}", self.gba.cpu.r[15]);
        }
        self.gba.system.now - start
    }

    /// Registers the CPU doesn't share with the call: known values, to see them kept.
    fn mark_registers(&mut self, r: [u32; 4]) {
        self.gba.cpu.r[..4].copy_from_slice(&r);
        for i in 4..13 {
            self.gba.cpu.r[i] = 0xC0DE_0000 + i as u32;
        }
        self.gba.cpu.r[13] = STACK;
    }

    fn check_registers(&self, kept: std::ops::Range<usize>) {
        for i in kept {
            assert_eq!(self.gba.cpu.r[i], 0xC0DE_0000 + i as u32, "r{i}");
        }
        assert_eq!(self.gba.cpu.r[13], STACK);
    }

    /// Puts an SWI with an endless loop after it at `CALLER`, and the CPU before it.
    fn prepare_swi(&mut self, number: u32, r: [u32; 4], thumb: bool) -> u32 {
        self.mark_registers(r);
        self.gba.cpu.r[14] = 0xC0DE_000E;
        if thumb {
            self.put(CALLER, 0xE7FE_DF00 | number);
            self.jump(CALLER + 1);
            CALLER + 2
        } else {
            self.put(CALLER, 0xEF00_0000 | number << 16);
            self.put(CALLER + 4, 0xEAFF_FFFE);
            self.jump(CALLER);
            CALLER + 4
        }
    }

    fn swi_from(&mut self, number: u32, r: [u32; 4], thumb: bool) -> u64 {
        let trap = self.prepare_swi(number, r, thumb);
        // The loop's range would take in the SWI itself, two opcodes ahead of it.
        let entered = self.gba.system.now;
        while self.gba.cpu.mode() == 0x1F && !(self.gba.cpu.r[15] < 0x4000) {
            self.step();
        }
        self.run_to(trap, 400_000_000);
        self.check_registers(4..13);
        assert_eq!(self.gba.cpu.r[2], r[2], "r2");
        assert_eq!(self.gba.cpu.r[14], 0xC0DE_000E, "lr");
        assert_eq!(self.gba.cpu.thumb(), thumb);
        self.gba.system.now - entered
    }

    fn swi(&mut self, number: u32, r: [u32; 4]) -> u64 {
        self.swi_from(number, r, false)
    }

    /// Calls a function as a game does, from ARM or Thumb.
    fn call_from(&mut self, function: u32, r: [u32; 4], thumb: bool) -> u64 {
        self.mark_registers(r);
        self.gba.cpu.r[if thumb { 7 } else { 12 }] = function;
        let trap = if thumb {
            for (i, op) in CALL_FROM_THUMB.into_iter().enumerate() {
                self.put16(CALLER + 2 * i as u32, op);
            }
            self.jump(CALLER + 1);
            CALLER + 4
        } else {
            for (i, op) in CALL_FROM_ARM.into_iter().enumerate() {
                self.put(CALLER + 4 * i as u32, op);
            }
            self.jump(CALLER);
            CALLER + 8
        };
        let start = self.gba.system.now;
        // Through the BIOS and back, or straight back from a function in RAM.
        while self.at(CALLER, 0x20) {
            self.step();
        }
        self.run_to(trap, 400_000_000);
        if thumb {
            self.gba.cpu.r[7] = 0xC0DE_0007;
        }
        self.check_registers(4..12);
        assert_eq!(self.gba.cpu.thumb(), thumb);
        self.gba.system.now - start
    }

    fn call(&mut self, function: u32, r: [u32; 4]) -> u64 {
        self.call_from(function, r, false)
    }

    /// Callback number `n`, which logs its arguments and `n` and returns 0x12.
    fn callback(&mut self, n: u32, thumb: bool) -> u32 {
        let at = CALLBACKS + n * CALLBACK_BYTES;
        if thumb {
            for (i, op) in LOG_FROM_THUMB.into_iter().enumerate() {
                self.put16(at + 2 * i as u32, op);
            }
            self.put(at + 0x20, n);
            at + 1
        } else {
            for (i, op) in LOG_FROM_ARM.into_iter().enumerate() {
                self.put(at + 4 * i as u32, op);
            }
            self.put(at + 0x30, n);
            at
        }
    }

    /// What was logged since the last look: the callback and its arguments.
    fn log(&mut self) -> Vec<[u32; 4]> {
        let end = self.get(LOG);
        self.put(LOG, LOG + 4);
        (LOG + 4..end)
            .step_by(20)
            .map(|at| [16, 4, 8, 12].map(|field| self.get(at + field)))
            .collect()
    }

    fn jump_list(&mut self) -> Vec<u32> {
        let to = 0x0200_0100;
        self.put(to + 144, 0x5555_5555);
        self.swi(0x2A, [to, 0, 0, 0]);
        assert_eq!(self.get(to + 144), 0x5555_5555);
        (0..36).map(|i| self.get(to + 4 * i)).collect()
    }

    /// A player with `tracks` tracks, open and with a song of these started.
    fn play(&mut self, tracks: &[&[u8]]) {
        self.swi(0x20, [PLAYER, TRACKS, tracks.len() as u32, 0]);
        self.start(tracks, 0);
    }

    fn start(&mut self, tracks: &[&[u8]], reverb: u8) {
        self.put(SONG, u32::from_le_bytes([tracks.len() as u8, 0, 0, reverb]));
        self.put(SONG + 4, INSTRUMENTS);
        for (i, data) in tracks.iter().enumerate() {
            let at = TRACK_DATA + 0x100 * i as u32;
            self.put(SONG + 8 + 4 * i as u32, at);
            self.put_bytes(at, data);
        }
        self.swi(0x21, [PLAYER, SONG, 0, 0]);
    }

    /// One tick of the music and no more, and the mixer.
    fn tick(&mut self) {
        self.swi(0x1C, [0; 4]);
    }

    /// An instrument, its wave the ROM's.
    fn instrument(&mut self, n: u32, kind: u8, wave: u32, envelope: [u8; 4]) {
        let at = INSTRUMENTS + 12 * n;
        self.put(at, u32::from_le_bytes([kind, 60, 0x33, 0]));
        self.put(at + 4, wave);
        self.put(at + 8, u32::from_le_bytes(envelope));
    }

    fn voice(&mut self, n: u32) -> u32 {
        VOICE + 64 * n
    }

    /// The voices of a track's chain, checking its links back.
    fn chain(&mut self, track: u32) -> Vec<u32> {
        let mut voices = Vec::new();
        let (mut at, mut previous) = (self.get(track + 32), 0);
        while at != 0 {
            assert_eq!([self.get(at + 44), self.get(at + 48)], [track, previous]);
            voices.push(at);
            assert!(voices.len() < 20, "a ring");
            previous = at;
            at = self.get(at + 52);
        }
        voices
    }
}

// ---- Interrupts and waits

/// Has `timer` interrupt every `cycles` from now on.
fn timer_interrupt(console: &mut Console, timer: u32, cycles: u16) {
    let at = 0x0400_0100 + 4 * timer;
    console.put16(at + 2, 0);
    console.put16(at, 0u16.wrapping_sub(cycles));
    console.put16(at + 2, 0xC0);
}

#[test]
fn an_interrupt_reaches_the_games_handler_as_gbatek_says() {
    let mut console = Console::new();
    console.mark_registers([1, 2, 3, 4]);
    console.gba.cpu.r[14] = 0xC0DE_000E;
    console.put(CALLER, 0xEAFF_FFFE);
    console.put16(0x0400_0200, 0x10);
    console.put16(0x0400_0208, 1);
    console.jump(CALLER);
    timer_interrupt(&mut console, 1, 3000);
    while !console.at(HANDLER, 12) {
        console.step();
    }
    let sp = console.gba.cpu.r[13];
    assert_eq!([console.gba.cpu.mode(), console.gba.cpu.r[14], sp], [0x12, 0x138, 0x0300_7FA0 - 24]);
    let saved: Vec<u32> = (0..6).map(|i| console.get(sp + 4 * i)).collect();
    assert_eq!(saved, [1, 2, 3, 4, 0xC0DE_000C, CALLER + 4]);
    console.run_to(CALLER, 1000);
    console.check_registers(4..13);
    assert_eq!(console.gba.cpu.r[..4], [1, 2, 3, 4]);
    assert_eq!(console.get(TAKEN), 1);
}

#[test]
fn halt_and_custom_halt_wait_and_keep_every_register() {
    for number in [0x02, 0x27] {
        for thumb in [false, true] {
            for masked in [false, true] {
                let mut console = Console::new();
                console.put16(0x0400_0200, 0x10);
                console.put16(0x0400_0208, 1);
                console.gba.cpu.cpsr = console.gba.cpu.cpsr & !I | if masked { I } else { 0 };
                let trap = console.prepare_swi(number, [1, 2, 0x80, 4], thumb);
                timer_interrupt(&mut console, 1, 5000);
                while !console.gba.system.halted {
                    console.step();
                }
                let written = console.gba.system.now;
                while console.gba.system.halted {
                    console.step();
                }
                assert!(console.gba.system.now - written > 4000);
                console.run_to(trap, 1000);
                console.check_registers(4..13);
                assert_eq!(console.gba.cpu.r[..4], [1, 2, 0x80, 4]);
                assert_eq!(console.gba.cpu.r[14], 0xC0DE_000E);
                assert_eq!(console.gba.cpu.cpsr & I != 0, masked);
                assert_eq!(console.get(TAKEN), !masked as u32);
            }
        }
    }
}

const FLAGS: u32 = 0x0300_7FF8;

#[test]
fn intr_wait_drops_old_flags_and_waits_for_a_new_one() {
    for thumb in [false, true] {
        let mut console = Console::new();
        console.put16(0x0400_0200, 0x18);
        console.put16(FLAGS, 0x2018);
        let trap = console.prepare_swi(0x04, [1, 0x10, 2, 3], thumb);
        // The other timer's come first, and don't end the wait.
        timer_interrupt(&mut console, 0, 1000);
        timer_interrupt(&mut console, 1, 9500);
        let start = console.gba.system.now;
        while console.gba.cpu.r[15] >= 0x4000 {
            console.step();
        }
        console.run_to(trap, 20000);
        let time = console.gba.system.now - start;
        assert!((9400..9900).contains(&time), "{time} cycles, {} taken", console.get(TAKEN));
        console.check_registers(4..13);
        assert_eq!(console.gba.cpu.r[..4], [0x10, 0x10, 2, 0]);
        assert_eq!(console.gba.cpu.r[14], 0xC0DE_000E);
        assert!(console.get(TAKEN) >= 9);
        assert_eq!(console.get16(FLAGS), 0x2008);
        assert_eq!(console.get16(0x0400_0208), 1);
    }
}

#[test]
fn intr_wait_takes_an_old_flag_if_asked() {
    let mut console = Console::new();
    console.put16(FLAGS, 0x2018);
    console.put16(0x0400_0208, 0);
    let time = console.swi(0x04, [0, 0x18, 2, 3]);
    assert!(time < 100, "{time} cycles");
    assert_eq!(console.gba.cpu.r[..4], [0x18, 0x18, 2, 0]);
    assert_eq!(console.get16(FLAGS), 0x2000);
    assert_eq!(console.get16(0x0400_0208), 1);
    // And waits when there is none.
    console.put16(0x0400_0200, 0x10);
    timer_interrupt(&mut console, 1, 3000);
    let time = console.swi(0x04, [0, 0x10, 2, 3]);
    assert!((2900..3300).contains(&time), "{time} cycles");
}

#[test]
fn vblank_intr_wait_returns_at_the_next_vblank() {
    let mut console = Console::new();
    console.put16(0x0400_0200, 1);
    console.put16(0x0400_0004, 8);
    console.put16(FLAGS, 1);
    for frame in 1..4 {
        console.swi(0x05, [7, 7, 2, 3]);
        assert_eq!(console.gba.cpu.r[..4], [1, 1, 2, 0]);
        assert_eq!(console.get(TAKEN), frame);
        assert_eq!(console.get16(0x0400_0006), 160);
        assert_eq!(console.get16(FLAGS), 0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    /// IME written, with its new value.
    Ime(bool),
    /// The BIOS's flags written.
    Flags,
    Halted,
    /// The interrupt handler returned to the BIOS.
    Handled,
    /// The caller's next instruction.
    Back,
}

/// What can be seen of a wait from outside and when, up to `last`: in cycles from the caller's
/// SWI, and once an interrupt was handled, from its return.
fn watch_wait(console: &mut Console, number: u32, r: [u32; 4], last: Seen) -> Vec<(Seen, u64)> {
    let trap = console.prepare_swi(number, r, false);
    let limit = console.gba.system.now + 600_000;
    let mut from = console.gba.system.now;
    let mut seen = Vec::new();
    loop {
        let (ime, halted) = (console.gba.system.ime, console.gba.system.halted);
        let (flags, mode) = (console.get16(FLAGS), console.gba.cpu.mode());
        console.step();
        let mut note = |what| seen.push((what, console.gba.system.now - from));
        if mode == 0x12 {
            // The handler's own writes don't count.
            if console.gba.cpu.mode() == 0x1F {
                note(Seen::Handled);
                from = console.gba.system.now;
            }
        } else {
            if console.gba.system.ime != ime {
                note(Seen::Ime(!ime));
            }
            if console.gba.system.halted && !halted {
                note(Seen::Halted);
            }
            if console.gba.cpu.r[15] == trap + 8 && console.gba.cpu.mode() == 0x1F {
                note(Seen::Back);
            }
            if console.get16(FLAGS) != flags {
                seen.push((Seen::Flags, console.gba.system.now - from));
            }
        }
        if seen.last().is_some_and(|&(what, _)| what == last) {
            return seen;
        }
        assert!(console.gba.system.now < limit, "still waiting: {seen:?}");
    }
}

/// The times of the parts, less those of the handler itself.
fn times(console: &mut Console, number: u32, r: [u32; 4], last: Seen) -> Vec<(Seen, u64)> {
    let seen = watch_wait(console, number, r, last);
    println!("call {number:#x}, r0 = {}, r1 = {:#x}: {seen:?}", r[0], r[1]);
    seen.into_iter().filter(|&(what, _)| what != Seen::Handled).collect()
}

#[test]
fn the_waits_take_the_consoles_time() {
    use Seen::*;
    let start = |flags| {
        let mut console = Console::new();
        console.put16(0x0400_0200, 0x18);
        console.put16(0x0400_0208, 1);
        console.put16(FLAGS, flags);
        console
    };
    for (number, halted) in [(0x02, 37), (0x27, 33)] {
        let mut console = start(0);
        timer_interrupt(&mut console, 1, 5000);
        assert_eq!(times(&mut console, number, [0; 4], Back), [(Halted, halted), (Back, 21)]);
    }
    let found = [(Ime(false), 6), (Flags, 13), (Ime(true), 15), (Back, 44)];
    // No flag, then the one asked for.
    let mut console = start(8);
    timer_interrupt(&mut console, 1, 5000);
    let first = [(Ime(false), 45), (Ime(true), 53), (Halted, 61)];
    assert_eq!(times(&mut console, 4, [0, 0x10, 0, 0], Back), [&first[..], &found].concat());
    // An old one.
    let first = [(Ime(false), 45), (Flags, 52), (Ime(true), 54), (Back, 83)];
    assert_eq!(times(&mut start(0x10), 4, [0, 0x10, 0, 0], Back), first);
    // Old ones dropped, or none there, and an interrupt that isn't the one.
    let dropped = [(Ime(false), 42), (Flags, 49), (Ime(true), 51), (Halted, 56)];
    let none = [(Ime(false), 42), (Ime(true), 50), (Halted, 55)];
    let again = [(Ime(false), 6), (Ime(true), 14), (Halted, 22)];
    for (flags, first) in [(0x18, &dropped[..]), (8, &none)] {
        let mut console = start(flags);
        timer_interrupt(&mut console, 0, 3000);
        timer_interrupt(&mut console, 1, 5000);
        let seen = times(&mut console, 4, [1, 0x10, 0, 0], Back);
        assert_eq!(seen, [first, &again, &found].concat());
    }
    for (flags, first) in [
        (1, &[(Ime(false), 44), (Flags, 51), (Ime(true), 53), (Halted, 58)][..]),
        (0, &[(Ime(false), 44), (Ime(true), 52), (Halted, 57)]),
    ] {
        let mut console = start(flags);
        console.put16(0x0400_0200, 1);
        console.put16(0x0400_0004, 8);
        assert_eq!(times(&mut console, 5, [0; 4], Back), [first, &found].concat());
    }
}

#[test]
fn an_interrupt_that_waited_for_ime_comes_before_the_halt() {
    use Seen::*;
    for discard in [0, 1] {
        let mut console = Console::new();
        console.put16(0x0400_0200, 0x18);
        // One that waits already, of the flag asked for, then the other timer's.
        timer_interrupt(&mut console, 1, 100);
        while !console.gba.system.irq_waiting() {
            console.gba.system.tick(1);
        }
        console.put16(0x0400_0106, 0);
        timer_interrupt(&mut console, 0, 5000);
        let seen = watch_wait(&mut console, 4, [discard, 0x10, 0, 0], Back);
        let order: Vec<Seen> = seen.iter().map(|&(what, _)| what).collect();
        // The handler set the flag, and it still halts, until something else wakes it.
        let expected = [Ime(true), Handled, Halted, Handled, Ime(false), Flags, Ime(true), Back];
        assert_eq!(order, expected, "{seen:?}");
        assert!(seen[2].1 < 10 && seen[3].1 > 4000, "{seen:?}");
        assert_eq!(console.gba.cpu.r[0], 0x10);
        assert_eq!(console.get(TAKEN), 2);
    }
}

// ---- The calls

#[test]
fn init_sets_up_the_area_and_the_hardware() {
    let mut console = Console::new();
    for i in 0..AREA_BYTES + 8 {
        console.put8(AREA + i, 0xAA);
    }
    console.put16(0x0400_0088, 0xC200);
    console.swi(0x1A, [AREA, 0, 0, 0]);
    assert_eq!(console.get(WORK), AREA);
    assert_eq!(console.get(AREA), FREE);
    assert_eq!(console.bytes(AREA + 4, 12), [0, 0, 8, 15, 4, 0, 0, 7, 0, 0, 0, 0]);
    assert_eq!([0x10, 0x14, 0x18, 0x1C, 0x20, 0x24].map(|at| console.get(AREA + at)), [224, 13379, 627, 0, 0, 0]);
    let list = console.jump_list();
    let nothing = console.get(AREA + 0x28);
    assert!(nothing != 0);
    for at in [0x2C, 0x30, 0x3C] {
        assert_eq!(console.get(AREA + at), nothing);
    }
    let table = console.get(AREA + 0x34) as usize;
    let image = crate::bios::image();
    for (i, function) in list[..30].iter().enumerate() {
        assert_eq!(image[table + 4 * i..table + 4 * i + 4], function.to_le_bytes());
    }
    assert!(console.bytes(AREA + 0x40, AREA_BYTES - 0x40).iter().all(|&byte| byte == 0));
    assert_eq!(console.get(AREA + AREA_BYTES), 0xAAAA_AAAA);

    let mut io = |at| console.gba.system.io_for_test(at);
    assert_eq!([io(0x84) & 0x80, io(0x82) & 0x770F, io(0x88)], [0x80, 0x210E, 0x4200]);
    assert_eq!([io(0xC6), io(0xD2)], [0xB600; 2]);
    assert_eq!(io(0x102), 0x80);
    let shown = io(0x06);
    assert!((159..=160).contains(&shown), "line {shown}");
}

/// The rates' figures from the formulas, with 64-bit numbers.
fn rate_fields(number: usize) -> [u32; 5] {
    let s = [96u64, 132, 176, 224, 264, 304, 352, 448, 528, 608, 672, 704][number - 1];
    let rate = (597275 * s + 5000) / 10000;
    let step = ((1 << 24) / rate + 1) >> 1;
    [s, rate, step, 1584 / s, 0x10000 - 280896 / s].map(|x| x as u32)
}

fn put_rate(console: &mut Console, number: usize) {
    let [samples, rate, step, period, _] = rate_fields(number);
    console.put8(AREA + 0x0B, period as u8);
    console.put(AREA + 0x10, samples);
    console.put(AREA + 0x14, rate);
    console.put(AREA + 0x18, step);
}

#[test]
fn mode_sets_each_field_that_is_not_zero() {
    let mut console = Console::with_sound();
    console.put16(0x0400_0088, 0x4200);
    let read = |console: &mut Console| -> Vec<u8> {
        let mut fields = console.bytes(AREA + 5, 4);
        fields.push(console.get8(0x0400_0089) >> 6);
        fields
    };
    assert_eq!(read(&mut console), [0, 8, 15, 4, 1]);
    for (mode, expected) in [
        (0x0000_00D5, [0x55, 8, 15, 4, 1]),
        (0x0000_0080, [0, 8, 15, 4, 1]),
        (0x0000_0011, [0x11, 8, 15, 4, 1]),
        (0x0000_0500, [0x11, 5, 15, 4, 1]),
        (0x0000_7000, [0x11, 5, 7, 4, 1]),
        (0x00B0_0000, [0x11, 5, 7, 4, 3]),
        (0x0080_0000, [0x11, 5, 7, 4, 0]),
        (0x0040_0000, [0x11, 5, 7, 4, 0]),
        (0, [0x11, 5, 7, 4, 0]),
        (0x0000_0D00, [0x11, 13, 7, 4, 0]),
        (0x0000_0F00, [0x11, 15, 7, 4, 0]),
        (0x000F_0000, [0x11, 15, 7, 4, 0]),
        (0x0091_1200, [0x11, 2, 1, 1, 1]),
    ] {
        for voice in 0..12 {
            console.put8(VOICE + 64 * voice, 1);
        }
        console.swi(0x1B, [mode, 0, 0, 0]);
        assert_eq!(read(&mut console), expected, "after {mode:#x}");
        for voice in 0..12 {
            assert_eq!(console.get8(VOICE + 64 * voice), (mode & 0xF00 == 0) as u8);
        }
        assert_eq!(console.get(AREA), FREE);
    }
    console.put(AREA, FREE + 1);
    console.swi(0x1B, [0x00B4_3355, 0, 0, 0]);
    assert_eq!(read(&mut console), [0x11, 2, 1, 1, 1]);
}

#[test]
fn every_rate_has_its_figures_and_starts_on_line_159() {
    let mut console = Console::with_sound();
    let set_rate = console.jump_list()[30];
    for number in 1..=12 {
        console.put8(BUFFER + 5, 7);
        console.put8(AREA + 4, 3);
        if number % 2 == 0 {
            console.swi(0x1B, [(number as u32) << 16, 0, 0, 0]);
            assert_eq!([console.get8(BUFFER + 5), console.get8(AREA + 4)], [0, 0]);
        } else {
            console.call(set_rate, [(number as u32) << 16, 0, 0, 0]);
        }
        let [samples, rate, step, period, timer] = rate_fields(number);
        assert_eq!(console.get8(AREA + 8), number as u8);
        assert_eq!(console.get8(AREA + 0x0B) as u32, period);
        assert_eq!([0x10, 0x14, 0x18].map(|at| console.get(AREA + at)), [samples, rate, step]);
        assert_eq!(console.gba.system.io_for_test(0x06), 159);
        assert_eq!(console.gba.system.io_for_test(0x102), 0x80);
        // The reload shows once the timer goes round.
        let counted = console.get16(0x0400_0100) as u32;
        assert!((timer..timer + 300).contains(&counted), "{counted:x} for {timer:x}");
        assert_eq!([0xC6, 0xD2].map(|at| console.gba.system.io_for_test(at)), [0xB600; 2]);
    }
}

#[test]
fn vsync_counts_the_period_and_restarts_the_transfers() {
    let mut console = Console::with_sound();
    let mut left = Vec::new();
    for _ in 0..9 {
        console.put16(0x0400_00C6, 0);
        console.swi(0x1D, [0; 4]);
        let on = console.gba.system.io_for_test(0xC6) == 0xB600;
        left.push((console.get8(AREA + 4), on));
    }
    let expected = [(7, true), (6, false), (5, false), (4, false), (3, false), (2, false), (1, false), (7, true), (6, false)];
    assert_eq!(left, expected);
    console.put(AREA, FREE + 1);
    console.swi(0x1D, [0; 4]);
    assert_eq!(console.get8(AREA + 4), 6);
    // It also pulls a count that has gone below zero back.
    console.put(AREA, FREE);
    console.put8(AREA + 4, 0x90);
    console.swi(0x1D, [0; 4]);
    assert_eq!(console.get8(AREA + 4), 7);
}

#[test]
fn vsync_off_stops_and_clears_and_vsync_on_starts_again() {
    for lock in [FREE, FREE + 1, FREE + 2] {
        let mut console = Console::with_sound();
        console.put(AREA, lock);
        console.put8(AREA + 4, 5);
        console.put8(BUFFER, 1);
        console.put8(BUFFER + 2 * SIDE - 1, 1);
        console.put8(BUFFER - 1, 9);
        console.swi(0x28, [0; 4]);
        let done = lock != FREE + 2;
        let on = if done { 0 } else { 0xB600 };
        assert_eq!([0xC6, 0xD2].map(|at| console.gba.system.io_for_test(at)), [on; 2]);
        assert_eq!(console.get(AREA), lock);
        assert_eq!(console.get8(AREA + 4), if done { 0 } else { 5 });
        assert_eq!(console.get8(BUFFER) + console.get8(BUFFER + 2 * SIDE - 1), if done { 0 } else { 2 });
        assert_eq!(console.get8(BUFFER - 1), 9);
        console.swi(0x29, [0; 4]);
        assert_eq!([0xC6, 0xD2].map(|at| console.gba.system.io_for_test(at)), [0xB600; 2]);
    }
}

#[test]
fn channel_clear_silences_every_voice() {
    let mut console = Console::with_sound();
    let off = console.callback(3, true);
    console.put(AREA + 0x2C, off);
    for i in 0..12 {
        console.put8(VOICE + 64 * i, 0x12);
    }
    for i in 252..264 {
        console.put8(PSG + i, 0xC3);
    }
    console.swi(0x1E, [0; 4]);
    assert!(console.log().is_empty());
    assert_eq!(console.get8(PSG + 256), 0xC3);
    console.put(AREA + 0x1C, PSG);
    for i in 0..4 {
        console.put8(PSG + 64 * i, 0xC3);
    }
    console.swi(0x1E, [0; 4]);
    let numbers: Vec<[u32; 2]> = console.log().iter().map(|entry| [entry[0], entry[1]]).collect();
    assert_eq!(numbers, [[3, 1], [3, 2], [3, 3], [3, 4]]);
    for i in 0..12 {
        assert_eq!(console.get8(VOICE + 64 * i), 0);
    }
    // The Game Boy voices are the game's functions' to turn off: their status stays.
    assert_eq!([0, 1, 2, 3].map(|i| console.get8(PSG + 64 * i)), [0xC3; 4]);
    // The one byte after them is cleared, as the console does.
    let mut around = [0xC3; 12];
    around[4] = 0;
    assert_eq!(console.bytes(PSG + 252, 12), around);
    assert_eq!(console.get(AREA), FREE);
    console.put8(VOICE, 1);
    console.put(AREA, FREE + 1);
    console.swi(0x1E, [0; 4]);
    assert_eq!(console.get8(VOICE), 1);
}

#[test]
fn open_puts_players_at_the_head_of_the_chain() {
    let mut console = Console::with_sound();
    let game = console.callback(0, false);
    console.put(AREA + 0x20, game);
    console.put(AREA + 0x24, 77);
    let fill = |console: &mut Console| {
        for i in 0..64 + 80 * 17 {
            console.put8(if i < 64 { PLAYER + i } else { TRACKS + i - 64 }, 0xEE);
        }
    };
    fill(&mut console);
    for count in [0, u32::MAX] {
        console.swi(0x20, [PLAYER, TRACKS, count, 0]);
        assert_eq!(console.get(PLAYER), 0xEEEE_EEEE);
    }
    console.swi(0x20, [PLAYER, TRACKS, 40, 0]);
    let mut expected = [0u32; 16];
    expected[1] = 0x8000_0000;
    expected[2] = 16;
    expected[11] = TRACKS;
    expected[13] = FREE;
    expected[14] = game;
    expected[15] = 77;
    let player: Vec<u32> = (0..16).map(|i| console.get(PLAYER + 4 * i)).collect();
    assert_eq!(player, expected);
    for i in 0..17 {
        assert_eq!(console.get8(TRACKS + 80 * i), if i < 16 { 0 } else { 0xEE });
        assert_eq!(console.get8(TRACKS + 80 * i + 1), 0xEE);
    }
    let main = console.get(AREA + 0x20);
    assert_eq!(console.get(AREA + 0x24), PLAYER);
    // A second one, and the game's hook still comes, once.
    let second = PLAYER + 0x80;
    console.swi(0x20, [second, TRACKS + 0x500, 2, 0]);
    assert_eq!([console.get(second + 56), console.get(second + 60)], [main, PLAYER]);
    console.tick();
    assert_eq!(console.log(), [[0, 77, 0, 0]]);
    // Without a hook there, its argument isn't taken over either.
    console.put(AREA + 0x20, 0);
    console.put(AREA + 0x24, 77);
    console.swi(0x20, [PLAYER, TRACKS, 1, 0]);
    assert_eq!([56, 60].map(|at| console.get(PLAYER + at)), [0, 0]);
    assert_eq!([0x20, 0x24].map(|at| console.get(AREA + at)), [main, PLAYER]);
    console.put(AREA + 0x24, second);
    // With the area in use the player stays out of it, and locked.
    fill(&mut console);
    console.put(AREA, FREE + 1);
    console.swi(0x20, [PLAYER, TRACKS, 1, 0]);
    assert_eq!([console.get(PLAYER + 52), console.get(PLAYER + 56), console.get(AREA + 0x24)], [0, 0, second]);
}

#[test]
fn start_stop_continue() {
    let mut console = Console::with_sound();
    let off = console.callback(1, false);
    console.put(AREA + 0x2C, off);
    console.swi(0x20, [PLAYER, TRACKS, 3, 0]);
    // Voices that play for the player's tracks: the third's are left alone as it isn't playing.
    let link = |console: &mut Console| {
        for i in 0..3 {
            let voice = VOICE + 64 * i;
            console.put(voice, u32::from_le_bytes([3, if i == 0 { 2 } else { 0 }, 0, 0]));
            console.put(voice + 44, TRACKS + 80 * i);
            console.put(voice + 48, 0);
            console.put(voice + 52, 0);
            console.put(TRACKS + 80 * i + 32, voice);
            console.put8(TRACKS + 80 * i, if i < 2 { 0x80 } else { 0 });
        }
    };
    link(&mut console);
    console.put16(PLAYER + 36, 5);
    console.put(SONG, u32::from_le_bytes([2, 0, 9, 0xA3]));
    console.put(SONG + 4, INSTRUMENTS);
    console.put(SONG + 8, TRACK_DATA);
    console.put(SONG + 12, TRACK_DATA + 4);
    console.swi(0x21, [PLAYER, SONG, 0, 0]);
    let stopped = |console: &mut Console| [0, 1, 2].map(|i| (console.get8(VOICE + 64 * i), console.get(VOICE + 64 * i + 44) != 0, console.get(TRACKS + 80 * i + 32) != 0));
    assert_eq!(stopped(&mut console), [(0, false, false), (0, false, false), (3, true, true)]);
    assert_eq!(console.log().iter().map(|e| e[1]).collect::<Vec<_>>(), [2]);
    assert_eq!([0, 4, 48, 52].map(|at| console.get(PLAYER + at)), [SONG, 0, INSTRUMENTS, FREE]);
    assert_eq!(console.get8(PLAYER + 9), 9);
    assert_eq!([28, 30, 32, 34, 36].map(|at| console.get16(PLAYER + at)), [150, 256, 150, 0, 0]);
    assert_eq!([0, 1, 2].map(|i| console.get8(TRACKS + 80 * i)), [0xC0, 0xC0, 0]);
    assert_eq!([0, 1].map(|i| console.get(TRACKS + 80 * i + 64)), [TRACK_DATA, TRACK_DATA + 4]);
    assert_eq!(console.get8(AREA + 5), 0x23);

    link(&mut console);
    console.put(PLAYER + 4, 3);
    console.swi(0x22, [PLAYER, 0, 0, 0]);
    assert_eq!(console.get(PLAYER + 4), 0x8000_0003);
    assert_eq!(stopped(&mut console), [(0, false, false), (0, false, false), (3, true, true)]);
    console.swi(0x23, [PLAYER, 0, 0, 0]);
    assert_eq!(console.get(PLAYER + 4), 3);

    // A voice already silent only leaves the chain's head: it keeps its track.
    link(&mut console);
    console.put8(VOICE, 0);
    console.log();
    console.swi(0x22, [PLAYER, 0, 0, 0]);
    assert_eq!(stopped(&mut console), [(0, true, false), (0, false, false), (3, true, true)]);
    assert!(console.log().is_empty());

    // None of them touch a player that is at work.
    console.put(PLAYER + 52, FREE + 1);
    let before = console.bytes(PLAYER, 64);
    for number in 0x21..=0x24 {
        console.swi(number, [PLAYER, 0, 0, 0]);
    }
    assert_eq!(console.bytes(PLAYER, 64), before);
}

#[test]
fn fade_out_lowers_the_second_volume_and_ends_the_tracks() {
    let mut console = Console::with_sound();
    console.play(&[&[0xB0, 0xB0, 0xB0], &[0xB1]]);
    console.tick();
    console.swi(0x24, [PLAYER, 0xABC0_0002, 0, 0]);
    assert_eq!([36, 38, 40].map(|at| console.get16(PLAYER + at)), [2, 2, 256]);
    for step in 1..=16 {
        console.tick();
        console.tick();
        if step < 16 {
            assert_eq!(console.get16(PLAYER + 40), 256 - 16 * step);
            assert_eq!(console.get8(TRACKS + 19) as u16, (256 - 16 * step) >> 2);
            assert_eq!(console.get(PLAYER + 4), 1);
        }
    }
    assert_eq!(console.get(PLAYER + 4), 0x8000_0000);
    assert_eq!(console.get8(TRACKS), 0);
    assert_eq!(console.get16(PLAYER + 34), 150);
    // The step by itself, from the jump list.
    let fade_step = console.jump_list()[32];
    console.put8(TRACKS, 0x80);
    console.swi(0x24, [PLAYER, 1, 0, 0]);
    console.call_from(fade_step, [PLAYER, 0, 0, 0], true);
    assert_eq!([console.get8(TRACKS), console.get8(TRACKS + 19)], [0x83, 60]);
}

#[test]
fn unknown_numbers_and_a_missing_area_do_nothing() {
    let mut console = Console::new();
    for thumb in [false, true] {
        for number in [0x1B, 0x1C, 0x1D, 0x1E, 0x28] {
            console.swi_from(number, [0; 4], thumb);
        }
        for number in 0x21..=0x24 {
            console.swi_from(number, [0; 4], thumb);
        }
    }
}

// ---- Songs

const VOLUME: u8 = 3;
const PITCH: u8 = 12;

/// Runs `song`, then a wait, on one track for a tick. Gives the track.
fn after(song: &[u8]) -> (Console, Vec<u8>) {
    let mut console = Console::with_sound();
    for i in 0..4 {
        console.put(INSTRUMENTS + 12 * 5 + 4 * i, 0x0101_0101 * (i + 0x11));
    }
    let mut data = song.to_vec();
    data.extend([0xB0; 4]);
    console.play(&[&data]);
    console.tick();
    let track = console.bytes(TRACKS, 80);
    (console, track)
}

#[test]
fn a_track_starts_with_its_defaults() {
    let (mut console, track) = after(&[]);
    let mut expected = [0u8; 64];
    expected[..2].copy_from_slice(&[0x80, 95]);
    expected[15] = 2;
    expected[19] = 64;
    expected[25] = 22;
    expected[36] = 1;
    assert_eq!(track[..64], expected);
    assert_eq!(console.get(TRACKS + 64), TRACK_DATA + 1);
    assert_eq!(console.get(PLAYER + 4), 1);
}

#[test]
fn waits_have_their_lengths() {
    let mut lengths: Vec<u8> = (0..=24).collect();
    lengths.extend((25..=96).filter(|n| n % 4 == 0 || n % 6 == 0));
    assert_eq!(lengths.len(), 49);
    let console = Console::with_sound();
    for (i, &length) in lengths.iter().enumerate().skip(1) {
        let mut console = Console { gba: console.gba.clone() };
        console.play(&[&[0x80 + i as u8, 0x81, 0xB1]]);
        console.tick();
        assert_eq!(console.get8(TRACKS + 1), length - 1);
    }
}

#[test]
fn the_simple_commands_set_their_fields() {
    let cases: &[(&[u8], &[(usize, u8)])] = &[
        (&[0xBA, 200], &[(29, 200)]),
        (&[0xBC, 0xFB], &[(10, 0xFB), (8, 0xFB)]),
        (&[0xBD, 5], &[(36, 0x11), (39, 0x11), (40, 0x12), (47, 0x13), (48, 0), (7, 0xBD)]),
        (&[0xBE, 100], &[(18, 100), (16, 100), (17, 99)]),
        (&[0xBE, 127, 0xBF, 0], &[(20, 0xC0), (16, 0), (17, 253)]),
        (&[0xBE, 127, 0xBF, 127], &[(20, 63), (16, 252), (17, 0)]),
        (&[0xC0, 0], &[(14, 0xC0), (8, 0xFE), (9, 0)]),
        (&[0xC0, 127, 0xC1, 12], &[(14, 63), (15, 12), (8, 11), (9, 0xD0)]),
        (&[0xC2, 9], &[(25, 9)]),
        (&[0xC3, 8], &[(27, 8), (28, 0)]),
        (&[0xC4, 7], &[(23, 7)]),
        (&[0xC5, 2], &[(24, 2)]),
        (&[0xC8, 0x20], &[(12, 0xE0), (8, 0xFF), (9, 0x80)]),
        (&[0xBE, 1, 2, 3], &[(18, 3), (7, 0xBE)]),
        (&[0xBA, 1], &[(7, 0)]),
    ];
    for (song, fields) in cases {
        let (_, track) = after(song);
        for &(at, value) in *fields {
            assert_eq!(track[at], value, "track + {at} after {song:x?}");
        }
    }
}

#[test]
fn commands_leave_the_flags_for_what_they_changed() {
    let mut console = Console::with_sound();
    console.play(&[&[0xB0]]);
    console.tick();
    let list = console.jump_list();
    let argument = TRACK_DATA + 0x80;
    for (command, byte, flags) in [
        (0xBA, 1, 0), (0xBC, 1, PITCH), (0xBD, 1, 0), (0xBE, 1, VOLUME), (0xBF, 1, VOLUME),
        (0xC0, 1, PITCH), (0xC1, 1, PITCH), (0xC2, 1, 0), (0xC3, 1, 0), (0xC4, 1, 0),
        (0xC5, 1, PITCH | VOLUME), (0xC5, 1, 0), (0xC8, 1, PITCH), (0xBB, 1, 0),
    ] {
        console.put8(argument, byte);
        console.put8(TRACKS, 0x80);
        console.put(TRACKS + 64, argument);
        console.call_from(list[command - 0xB1], [PLAYER, TRACKS, 0, 0], command & 1 != 0);
        assert_eq!(console.get8(TRACKS), 0x80 | flags, "after {command:x}");
        assert_eq!(console.get(TRACKS + 64), argument + 1);
    }
    // A speed or depth of 0 also drops the LFO's value.
    for command in [0xC2, 0xC4] {
        console.put8(TRACKS + 22, 5);
        console.put8(argument, 0);
        console.put(TRACKS + 64, argument);
        console.call(list[command - 0xB1], [PLAYER, TRACKS, 0, 0]);
        assert_eq!(console.get8(TRACKS + 22), 0);
    }
}

#[test]
fn commands_that_mean_nothing_end_the_track() {
    for command in [0xB1, 0xB6, 0xB7, 0xB8, 0xB9, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD] {
        let (mut console, track) = after(&[command]);
        assert_eq!(track[0], 0, "{command:x}");
        assert_eq!(console.get8(PLAYER + 10), command - 0xB1);
        console.tick();
        assert_eq!(console.get(PLAYER + 4), 0x8000_0000);
    }
}

#[test]
fn tempo_scales_and_sets_how_many_ticks_a_frame_has() {
    let mut console = Console::with_sound();
    console.play(&[&[0xBB, 0x4B, 0xB0]]);
    console.put16(PLAYER + 30, 0x180);
    console.tick();
    assert_eq!([28, 32, 34].map(|at| console.get16(PLAYER + at)), [150, 225, 0]);
    let waits: Vec<u8> = (0..4).map(|_| { console.tick(); console.get8(TRACKS + 1) }).collect();
    assert_eq!(waits, [94, 92, 91, 89]);
    assert_eq!(console.get16(PLAYER + 34), 0);
    // A stopped player stands still.
    console.swi(0x22, [PLAYER, 0, 0, 0]);
    console.tick();
    assert_eq!(console.get8(TRACKS + 1), 89);
    console.swi(0x23, [PLAYER, 0, 0, 0]);
    console.tick();
    assert_eq!(console.get8(TRACKS + 1), 88);
}

fn pointer(command: u8, offset: u32) -> Vec<u8> {
    let mut bytes = vec![command];
    bytes.extend((TRACK_DATA + offset).to_le_bytes());
    bytes
}

/// The priorities a song goes through, set by BA and a wait of a tick after each. A track that
/// ends still counts as playing in the tick it does.
fn path(song: &[u8], ticks: usize) -> Vec<u8> {
    let mut console = Console::with_sound();
    console.play(&[song]);
    let mut seen = Vec::new();
    for _ in 0..ticks {
        console.tick();
        if console.get(PLAYER + 4) >> 31 != 0 {
            seen.push(0xFF);
            break;
        }
        seen.push(console.get8(TRACKS + 29));
    }
    seen
}

#[test]
fn goto_pattern_and_repeat_go_where_they_say() {
    let mark = |n: u8| [0xBA, n, 0x81];
    // 0: mark 1; goto 3 (odd addresses, as the pointer's bytes come one by one).
    let mut song = mark(1).to_vec();
    song.extend(pointer(0xB2, 0));
    assert_eq!(path(&song, 4), [1; 4]);

    // Three patterns deep, and a fourth ends the track.
    let mut song = vec![0; 0x80];
    let mut at = |offset: usize, parts: &[&[u8]]| {
        let bytes = parts.concat();
        song[offset..offset + bytes.len()].copy_from_slice(&bytes);
    };
    at(0, &[&mark(1), &pointer(0xB3, 0x20), &mark(2), &[0xB4], &mark(6), &[0xB1]]);
    at(0x20, &[&mark(3), &pointer(0xB3, 0x40), &[0xB4]]);
    at(0x40, &[&mark(4), &pointer(0xB3, 0x60), &[0xB4]]);
    at(0x60, &[&mark(5), &[0xB4]]);
    assert_eq!(path(&song, 9), [1, 3, 4, 5, 2, 6, 6, 0xFF]);
    song[0x63] = 0xB3;
    assert_eq!(path(&song, 9), [1, 3, 4, 5, 5, 0xFF]);

    let repeat = |times: u8| {
        let mut song = mark(1).to_vec();
        song.push(0xB5);
        song.push(times);
        song.extend(TRACK_DATA.to_le_bytes());
        song.extend(mark(2));
        song.push(0xB1);
        path(&song, 6)
    };
    assert_eq!(repeat(3), [1, 1, 1, 2, 2, 0xFF]);
    assert_eq!(repeat(1), [1, 2, 2, 0xFF]);
    assert_eq!(repeat(0), [1; 6]);
}

#[test]
fn ports_and_unreadable_songs() {
    let (mut console, _) = after(&[0xCC, 0x20, 0xF4]);
    assert_eq!(console.gba.system.io_for_test(0x80) & 0xFF, 0x74 & 0xF4);
    // A song in the BIOS reads as zeros, and ends rather than going round for ever.
    for at in [0, 0x128, 0x1000] {
        let mut console = Console::with_sound();
        console.play(&[&[]]);
        console.put(SONG + 8, at);
        console.swi(0x21, [PLAYER, SONG, 0, 0]);
        console.tick();
        assert_eq!(console.get(PLAYER + 4), 1);
        assert_eq!(console.get8(TRACKS), 0);
    }
    // As do instruments and arguments there.
    let mut console = Console::with_sound();
    console.play(&[&[0xBD, 2, 0xB0]]);
    console.put(PLAYER + 48, 0x128);
    console.put(TRACKS + 80, 0x5555_5555);
    console.tick();
    assert_eq!(console.bytes(TRACKS + 36, 12), [0; 12]);
    let list = console.jump_list();
    console.put(TRACKS + 64, 0x128);
    console.call(list[0xBE - 0xB1], [PLAYER, TRACKS, 0, 0]);
    assert_eq!([console.get8(TRACKS + 18), console.get8(TRACKS)], [0, 0x83]);
    // A song that has nothing to repeat yet.
    let (_, track) = after(&[5]);
    assert_eq!(track[0], 0);
}

#[test]
fn the_lfo_swings_in_a_triangle() {
    let mut random = Random(77);
    for target in 0..3u8 {
        let (speed, depth) = (random.below(127) as u8 + 1, random.below(127) as u8 + 1);
        let mut console = Console::with_sound();
        let song = [0xBE, 100, 0xC2, speed, 0xC4, depth, 0xC5, target, 0xB0, 0xB0, 0xB0];
        console.play(&[&song]);
        let mut phase = 0u8;
        for tick in 0..200 {
            console.tick();
            let last = phase;
            phase = phase.wrapping_add(speed);
            let swing = match phase {
                0..64 => phase as i32,
                // The sum before it wraps.
                64..192 => 128 - (last as i32 + speed as i32),
                _ => phase as i32 - 256,
            };
            let value = (depth as i32 * swing >> 6) as i8;
            assert_eq!(console.get8(TRACKS + 26), phase);
            assert_eq!(console.get8(TRACKS + 22) as i8, value, "tick {tick}");
            let volume = 200 + if target == 1 { value as i32 } else { 0 };
            let pan = (if target == 2 { value as i32 } else { 0 }).clamp(-128, 127);
            assert_eq!(console.get8(TRACKS + 16), ((pan + 128) * volume >> 8) as u8);
            assert_eq!(console.get8(TRACKS + 17), ((127 - pan) * volume >> 8) as u8);
            let pitch = if target == 0 { value as i32 * 16 } else { 0 };
            assert_eq!([console.get8(TRACKS + 8), console.get8(TRACKS + 9)], [(pitch >> 8) as u8, pitch as u8]);
        }
    }
}

#[test]
fn a_note_puts_the_lfo_off_by_its_delay() {
    let mut console = Console::with_sound();
    console.instrument(0, 0, ROM_WAVE, [255, 0, 255, 0]);
    console.play(&[&[0xBD, 0, 0xC4, 64, 0xC3, 3, 0x85, 0xD7, 60, 100, 0xB0]]);
    let mut phases = Vec::new();
    for _ in 0..10 {
        console.tick();
        phases.push((console.get8(TRACKS + 26), console.get8(TRACKS + 28)));
    }
    assert_eq!(phases, [(22, 0), (44, 0), (66, 0), (88, 0), (110, 0), (0, 2), (0, 1), (0, 0), (22, 0), (44, 0)]);
}

/// The frequency of a key, as MidiKey2Freq gives it.
fn frequency(console: &mut Console, wave: u32, key: u32, fine: u32) -> u32 {
    let trap = console.prepare_swi(0x1F, [wave, key, fine, 0], false);
    while console.gba.cpu.r[15] != trap + 8 {
        console.step();
    }
    console.gba.cpu.r[0]
}

#[test]
fn a_note_fills_in_its_voice() {
    let mut console = Console::with_sound();
    console.instrument(0, 0x08, ROM_WAVE, [1, 2, 3, 4]);
    console.play(&[&[0xBA, 250, 0xBD, 0, 0xBE, 100, 0xBC, 2, 0xC8, 0x50, 0xE4, 61, 101, 3, 0x81, 0xD0, 62, 0x81, 0xB0]]);
    console.put8(PLAYER + 9, 20);
    console.tick();
    let voice = console.voice(0);
    assert_eq!(console.chain(TRACKS), [voice]);
    let bytes = console.bytes(voice, 64);
    // Mixed once already: the status and level are the envelope's.
    assert_eq!(bytes[..10], [0x13, 8, 78, 78, 1, 2, 3, 4, 61, 1]);
    assert_eq!(bytes[12..14], [0, 0]);
    assert_eq!(bytes[16..20], [24, 61, 101, 255]);
    let expected = frequency(&mut console, ROM_WAVE, 63, 0x40);
    assert_eq!(console.get(voice + 32), expected);
    assert_eq!(console.get(voice + 36), ROM_WAVE);
    assert_eq!(console.bytes(TRACKS + 4, 4), [24, 61, 101, 0xE4]);
    // Velocity as it was, the gate the command's alone, and the newer voice first.
    console.tick();
    let second = console.voice(1);
    assert_eq!(console.chain(TRACKS), [second, voice]);
    assert_eq!(console.bytes(second + 16, 4), [1, 62, 101, 255]);
    assert_eq!(console.get8(voice + 16), 23);
    // Its gate is over at the next tick, and it is let go; without an echo that is the end.
    console.tick();
    assert_eq!(console.get8(second), 0);
    console.tick();
    assert_eq!(console.chain(TRACKS), [voice]);
}

#[test]
fn splits_and_drums_find_their_instruments() {
    let mut console = Console::with_sound();
    let table = INSTRUMENTS + 0x800;
    console.instrument(0, 0x40, INSTRUMENTS + 24, [0; 4]);
    console.put(INSTRUMENTS + 8, table);
    console.put8(table + 60, 1);
    console.put8(table + 61, 2);
    console.instrument(1, 0x80, INSTRUMENTS + 24, [0; 4]);
    for i in 2..8 {
        console.instrument(i, 0, ROM_WAVE, [i as u8; 4]);
        console.put8(INSTRUMENTS + 12 * i + 1, 40 + i as u8);
    }
    console.put8(INSTRUMENTS + 12 * 4, 0x80); // split's index 2, drum 2
    console.put8(INSTRUMENTS + 12 * 6 + 3, 0xD0); // drum 4
    let play = |instrument: u8, key: u8| {
        let mut console = Console { gba: console.gba.clone() };
        console.play(&[&[0xBD, instrument, 0xBE, 127, 0xD0, key, 127, 0xB0]]);
        console.tick();
        let voices = console.chain(TRACKS);
        assert!(voices.len() < 2);
        let voice = voices.first().map(|&at| (console.get8(at + 4), console.get8(at + 8), console.get8(at + 17)));
        (voice, console.bytes(TRACKS + 16, 6))
    };
    assert_eq!(play(0, 60).0, Some((3, 60, 60)));
    assert_eq!(play(0, 61).0, None);
    assert_eq!(play(1, 2).0, None);
    let (voice, track) = play(1, 3);
    assert_eq!(voice, Some((5, 45, 3)));
    assert_eq!(track[5], 0);
    let (voice, track) = play(1, 4);
    assert_eq!(voice, Some((6, 46, 4)));
    assert_eq!(track, [(160 * 254 >> 8) as u8, (95 * 254 >> 8) as u8, 127, 64, 0, 32]);
}

#[test]
fn a_tie_ends_by_its_key() {
    let mut console = Console::with_sound();
    console.instrument(0, 0, ROM_WAVE, [255, 0, 200, 250]);
    console.play(&[&[0xBD, 0, 0xCF, 60, 100, 0xCF, 64, 0x81, 0xCE, 60, 0x81, 0xCE, 0x81, 0xB0]]);
    console.tick();
    let status = |console: &mut Console| [0, 1].map(|n| console.get8(VOICE + 64 * n) & 0x40 != 0);
    assert_eq!(status(&mut console), [false, false]);
    console.tick();
    assert_eq!(status(&mut console), [true, false]);
    assert_eq!(console.get8(TRACKS + 5), 60);
    // Now the track's key is 60, whose voice still counts as in a phase: 64 plays on.
    console.tick();
    assert_eq!(status(&mut console), [true, false]);
}

#[test]
fn game_boy_voices_go_through_the_games_functions() {
    for thumb in [false, true] {
        let mut console = Console::with_sound();
        let [frame, off, pitch] = [1, 2, 3].map(|n| console.callback(n, thumb));
        console.put(AREA + 0x28, frame);
        console.put(AREA + 0x2C, off);
        console.put(AREA + 0x30, pitch);
        console.instrument(0, 2, 7, [1, 2, 3, 4]);
        console.put8(INSTRUMENTS + 3, 0x5A);
        console.instrument(1, 2, 7, [1, 2, 3, 4]);
        console.put8(INSTRUMENTS + 15, 0x9A);
        let song = [0xBD, 0, 0xBE, 127, 0xD0, 60, 127, 0x81, 0xBD, 1, 0xC8, 0x41, 0xD0, 50, 0x81, 0xB1];
        console.play(&[&song]);
        console.tick();
        assert_eq!(console.log(), [[1, AREA, 0, 0]], "no Game Boy voices to play");
        console.put(AREA + 0x1C, PSG);
        console.start(&[&song], 0);
        console.tick();
        let voice = PSG + 64;
        assert_eq!(console.chain(TRACKS), [voice]);
        assert_eq!(console.log(), [[3, 2, 60, 0], [1, AREA, 0, 0]]);
        assert_eq!(console.bytes(voice, 9), [0x80, 2, 126, 125, 1, 2, 3, 4, 60]);
        // Nothing counts as changed in a new note.
        assert_eq!(console.bytes(voice + 29, 7), [0, 0x33, 0x5A, 0x12, 0, 0, 0]);
        // The pitch changed for the voice that plays; the same track takes the voice over, once
        // its gate is through or not. A pan in the sweep's place leaves the sweep.
        console.tick();
        assert_eq!(console.log(), [[3, 2, 50, 4], [1, AREA, 0, 0]]);
        assert_eq!(console.chain(TRACKS), [voice]);
        assert_eq!(console.bytes(voice + 29, 3), [0, 0x33, 0x5A]);
        console.swi(0x22, [PLAYER, 0, 0, 0]);
        assert_eq!(console.log().iter().map(|e| [e[0], e[1]]).collect::<Vec<_>>(), [[2, 2]]);
        assert_eq!(console.get8(voice), 0);
        assert_eq!(console.chain(TRACKS), []);
    }
}

#[test]
fn a_change_reaches_the_voices_that_play() {
    let mut console = Console::with_sound();
    console.instrument(0, 0, ROM_WAVE, [255, 0, 200, 250]);
    console.play(&[&[0xBD, 0, 0xBE, 127, 0xCF, 60, 100, 0x81, 0xBE, 60, 0x81, 0xBC, 7, 0x81, 0xB0]]);
    let updated = console.callback(5, true);
    console.put(AREA + 0x3C, updated);
    console.tick();
    assert_eq!(console.log(), [[5, PLAYER, TRACKS, 0]]);
    let voice = console.voice(0);
    let frequency = console.get(voice + 32);
    assert_eq!([console.get8(voice + 2), console.get8(voice + 3)], [99, 98]);
    console.tick();
    assert_eq!([console.get8(voice + 2), console.get8(voice + 3)], [46, 46]);
    assert_eq!(console.get(voice + 32), frequency);
    console.log();
    console.tick();
    assert_eq!(console.log(), [[5, PLAYER, TRACKS, 0]]);
    assert_eq!(console.get(voice + 32), self::frequency(&mut console, ROM_WAVE, 67, 0));
    console.tick();
    assert!(console.log().is_empty());
}

#[test]
fn only_the_players_update_marks_what_changed_of_a_game_boy_voice() {
    let mut console = Console::with_sound();
    console.put(AREA + 0x1C, PSG);
    console.instrument(0, 1, 7, [1, 2, 3, 4]);
    console.put8(PSG + 29, 0x80);
    console.play(&[&[0xBD, 0, 0xCF, 60, 100, 0x81, 0xBE, 60, 0x81, 0xBC, 7, 0x81, 0xBE, 9, 0xBC, 8, 0x81, 0xB0]]);
    let mut changed = Vec::new();
    for _ in 0..5 {
        console.tick();
        changed.push(console.get8(PSG + 29));
        console.put8(PSG + 29, 0);
    }
    assert_eq!(changed, [0x80, 1, 2, 3, 0]);
}

/// The voice a note takes: the free ones, then the rest best first in one order.
fn taken(voices: &[(u8, u8, u32)], priority: u8, track: u32) -> Option<usize> {
    if let Some(free) = voices.iter().position(|voice| voice.0 & 0xC7 == 0) {
        return Some(free);
    }
    let may = |voice: &(u8, u8, u32)| {
        voice.0 & 0x40 != 0 || voice.1 < priority || voice.1 == priority && voice.2 >= track
    };
    let mut order: Vec<usize> = (0..voices.len()).filter(|&i| may(&voices[i])).collect();
    order.sort_by_key(|&i| {
        let (status, priority, track) = voices[i];
        (status & 0x40 == 0, priority, !track, !i)
    });
    order.first().copied()
}

#[test]
fn notes_take_the_voice_that_is_missed_least() {
    let mut console = Console::with_sound();
    let play_note = console.get(AREA + 0x38);
    console.put(AREA + 0x1C, PSG);
    console.swi(0x20, [PLAYER, TRACKS, 4, 0]);
    let mut random = Random(4242);
    let mut outcomes = [0; 3];
    for round in 0..1500 {
        let psg = random.one_in(4);
        let kinds = 1 + random.below(3);
        let count = 1 + random.below(12);
        console.put8(AREA + 6, count as u8);
        let mut voices = Vec::new();
        for i in 0..4 {
            console.put(TRACKS + 80 * i + 32, 0);
            console.put8(TRACKS + 80 * i, 0x80);
        }
        for i in 0..if psg { 4 } else { 12 } {
            let sorts = if random.one_in(8) { 6 } else { 2 + kinds };
            let status = [0x03, 0x01, 0x43, 0x80, 0x46, 0x10][random.below(sorts) as usize];
            let priority = 5 + random.below(3) as u8;
            let track = TRACKS + 80 * random.below(4);
            let at = if psg { PSG } else { VOICE } + 64 * i;
            console.put8(at, status);
            console.put8(at + 19, priority);
            // At the head of its track's chain.
            let head = console.get(track + 32);
            console.put(at + 44, track);
            console.put(at + 48, 0);
            console.put(at + 52, head);
            if head != 0 {
                console.put(head + 48, at);
            }
            console.put(track + 32, at);
            voices.push((status, priority, track));
        }
        let track = TRACKS + 80 * random.below(4);
        let number = random.below(4);
        console.put8(PLAYER + 9, 2);
        let own = 3 + random.below(4) as u8;
        console.put8(track + 29, own);
        console.put8(track + 36, if psg { number as u8 + 1 } else { 0 });
        console.put(track + 40, ROM_WAVE);
        console.put(track + 64, TRACK_DATA);
        console.put8(TRACK_DATA, 0xFF);
        console.call_from(play_note, [1, PLAYER, track, 0], round % 2 != 0);
        let (base, expected) = if psg {
            // One that is let go is taken whatever its priority.
            let (status, priority, holder) = voices[number as usize];
            let free = status & 0xC7 == 0 || status & 0x40 != 0;
            let may = free || priority < own + 2 || priority == own + 2 && holder >= track;
            (PSG, may.then_some(number as usize))
        } else {
            (VOICE, taken(&voices[..count as usize], own + 2, track))
        };
        let expected_at = expected.map(|i| base + 64 * i as u32);
        let mut started = Vec::new();
        for (i, voice) in voices.iter().enumerate() {
            let at = base + 64 * i as u32;
            if console.get8(at + 16) == 1 {
                started.push(at);
                assert_eq!([console.get8(at), console.get8(at + 19)], [0x80, own + 2]);
                console.put8(at + 16, 0);
            } else {
                assert_eq!(console.get8(at), voice.0);
            }
        }
        assert_eq!(started, Vec::from_iter(expected_at), "round {round}: {voices:x?} {own} {track:x}");
        let mut chained = 0;
        for i in 0..4 {
            let chain = console.chain(TRACKS + 80 * i);
            chained += chain.len();
            if TRACKS + 80 * i == track && expected.is_some() {
                assert_eq!(Some(chain[0]), expected_at);
            }
        }
        assert_eq!(chained, voices.len());
        outcomes[if psg { 2 } else { expected.is_some() as usize }] += 1;
    }
    assert!(outcomes.iter().all(|&n| n > 20), "{outcomes:?}");
}

// ---- The jump list and callbacks

#[test]
fn the_jump_list_can_be_called_and_replaced() {
    let mut console = Console::with_sound();
    let list = console.jump_list();
    assert!(list.iter().all(|&at| (0x400..0x4000).contains(&(at & !1))));
    for thumb in [false, true] {
        let at = 0x0200_0800;
        for i in 0..18 {
            console.put(at + 4 * i, 0x7777_7777);
        }
        console.call_from(list[35], [at + 4, 0, 0, 0], thumb);
        let words: Vec<u32> = (0..18).map(|i| console.get(at + 4 * i)).collect();
        assert_eq!((words[0], words[17]), (0x7777_7777, 0x7777_7777));
        assert!(words[1..17].iter().all(|&word| word == 0));

        // Three voices in a chain: the middle one, then the first, then the last.
        let voices = [0, 1, 2].map(|i| VOICE + 64 * i);
        for i in 0..3 {
            console.put(voices[i] + 44, TRACKS);
            console.put(voices[i] + 48, if i > 0 { voices[i - 1] } else { 0 });
            console.put(voices[i] + 52, if i < 2 { voices[i + 1] } else { 0 });
        }
        console.put(TRACKS + 32, voices[0]);
        for (out, left) in [(1, vec![0, 2]), (0, vec![2]), (2, vec![])] {
            let next = console.get(voices[out] + 52);
            for _ in 0..2 {
                console.call_from(list[34], [voices[out], 0, 0, 0], thumb);
            }
            assert_eq!(console.get(voices[out] + 44), 0);
            assert_eq!(console.get(voices[out] + 52), next);
            let left: Vec<u32> = left.into_iter().map(|i: usize| voices[i]).collect();
            assert_eq!(console.chain(TRACKS), left);
        }

        // A track's voices stopped, and its volumes worked out.
        console.put8(voices[0], 3);
        console.put(voices[0] + 44, TRACKS);
        console.put(TRACKS + 32, voices[0]);
        console.put8(TRACKS, 0x8F);
        console.call_from(list[31], [PLAYER, TRACKS, 0, 0], thumb);
        assert_eq!([console.get8(voices[0]) as u32, console.get(voices[0] + 44), console.get(TRACKS + 32)], [0; 3]);
        console.put8(TRACKS + 18, 100);
        console.put8(TRACKS + 19, 64);
        console.put8(TRACKS + 11, 0xFE);
        console.put8(TRACKS + 13, 9);
        console.call_from(list[33], [PLAYER, TRACKS, 0, 0], thumb);
        assert_eq!([0, 8, 9, 16, 17].map(|at| console.get8(TRACKS + at)), [0x8A, 0xFE, 9, 100, 99]);
    }
    // A game's own table, with its own function for one of the commands, and its own notes.
    for thumb in [false, true] {
        let mut console = Console::with_sound();
        let table = 0x0200_0100;
        console.jump_list();
        let [command, note, hook, end] = [1, 2, 3, 4].map(|n| console.callback(n, thumb));
        console.put(table + 4 * (0xB6 - 0xB1), command);
        console.put(AREA + 0x34, table);
        console.put(AREA + 0x38, note);
        console.put(AREA + 0x3C, end);
        console.put(AREA + 0x20, hook);
        console.put(AREA + 0x24, 99);
        console.play(&[&[0xB6, 0xD5, 0xBE, 7, 0xB0]]);
        console.tick();
        let calls: Vec<[u32; 4]> = console.log();
        assert_eq!(calls, [[3, 99, 0, 0], [1, PLAYER, TRACKS, 0], [2, 6, PLAYER, TRACKS], [4, PLAYER, TRACKS, 0]]);
        assert_eq!(console.get8(PLAYER + 10), 0xBE - 0xB1);
    }
}

// ---- The mixer, against a model

/// The memory a frame of sound works on.
#[derive(Clone)]
struct Model {
    ewram: Vec<u8>,
    iwram: Vec<u8>,
    rom: std::sync::Arc<[u8]>,
}

impl Model {
    fn of(console: &Console) -> Self {
        Self {
            ewram: console.gba.system.ewram().to_vec(),
            iwram: console.gba.system.iwram().to_vec(),
            rom: console.gba.rom().clone(),
        }
    }

    fn u8(&self, at: u32) -> u8 {
        match at >> 24 {
            2 => self.ewram[at as usize & 0x3_FFFF],
            3 => self.iwram[at as usize & 0x7FFF],
            8 => self.rom[at as usize & 0x7FFF],
            _ => panic!("the model reads {at:x}"),
        }
    }

    fn s8(&self, at: u32) -> i64 {
        self.u8(at) as i8 as i64
    }

    fn u32(&self, at: u32) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|i| self.u8(at + i)))
    }

    fn put8(&mut self, at: u32, value: i64) {
        assert_eq!(at >> 24, 3);
        self.iwram[at as usize & 0x7FFF] = value as u8;
    }

    fn put32(&mut self, at: u32, value: u32) {
        for (i, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.put8(at + i as u32, byte as i64);
        }
    }

    fn main(&mut self) {
        let samples = self.u32(AREA + 0x10);
        let left = self.u8(AREA + 4) as u32;
        let period = self.u8(AREA + 0x0B) as u32;
        let part = if left <= 1 { 0 } else { (period - (left - 1)) * samples };
        let next = if left == 2 { 0 } else { part + samples };
        let reverb = self.u8(AREA + 5) as i64;
        for i in 0..samples {
            let sum: i64 = [part, part + SIDE, next, next + SIDE].iter().map(|at| self.s8(BUFFER + at + i)).sum();
            let mut sample = sum * reverb >> 9;
            if sample & 0x80 != 0 {
                sample += 1;
            }
            self.put8(BUFFER + part + i, sample);
            self.put8(BUFFER + part + SIDE + i, sample);
        }
        for n in 0..self.u8(AREA + 6).min(12) as u32 {
            let voice = VOICE + 64 * n;
            if self.envelope(voice) {
                self.mix(voice, BUFFER + part, samples);
            }
        }
    }

    fn envelope(&mut self, voice: u32) -> bool {
        let status = self.u8(voice);
        if status & 0xC7 == 0 {
            return false;
        }
        let [attack, decay, sustain, release] = [4, 5, 6, 7].map(|at| self.u8(voice + at) as u32);
        let echo = self.u8(voice + 12) as u32;
        let mut level = self.u8(voice + 9) as u32;
        let mut new = Some(status);
        let mut to_echo = false;
        let attacked = |level: u32| if level + attack >= 255 { (255, 2) } else { (level + attack, 3) };
        if status & 0x80 != 0 {
            if status & 0x40 != 0 {
                new = None;
            } else {
                let wave = self.u32(voice + 36);
                self.put32(voice + 40, wave + 16);
                self.put32(voice + 24, self.u32(wave + 12));
                self.put32(voice + 28, 0);
                let phase;
                (level, phase) = attacked(0);
                new = Some(phase | if self.u8(wave + 3) & 0xC0 != 0 { 0x10 } else { 0 });
            }
        } else if status & 4 != 0 {
            let length = self.u8(voice + 13);
            self.put8(voice + 13, length as i64 - 1);
            if length <= 1 {
                new = None;
            }
        } else if status & 0x40 != 0 {
            level = level * release / 256;
            to_echo = level <= echo;
        } else if status & 3 == 2 {
            level = level * decay / 256;
            if level <= sustain {
                level = sustain;
                to_echo = sustain == 0;
                if sustain != 0 {
                    new = Some(status - 1);
                }
            }
        } else if status & 3 == 3 {
            let phase;
            (level, phase) = attacked(level);
            new = Some(status & !3 | phase);
        }
        if to_echo {
            level = echo;
            new = (echo != 0).then_some(status | 4);
        }
        let Some(new) = new else {
            self.put8(voice, 0);
            return false;
        };
        self.put8(voice, new as i64);
        self.put8(voice + 9, level as i64);
        let gain = level * (self.u8(AREA + 7) as u32 + 1) / 16;
        for side in 0..2 {
            self.put8(voice + 10 + side, (self.u8(voice + 2 + side) as u32 * gain / 256) as i64);
        }
        true
    }

    fn mix(&mut self, voice: u32, out: u32, samples: u32) {
        let fixed = self.u8(voice + 1) & 8 != 0;
        let (rate, step) = (self.u32(AREA + 0x14), self.u32(AREA + 0x18));
        let wave = self.u32(voice + 36);
        let frequency = self.u32(voice + 32);
        let [right, left] = [10, 11].map(|at| self.u8(voice + at) as i64);
        let mut remaining = self.u32(voice + 24);
        let mut between = self.u32(voice + 28);
        let mut at = self.u32(voice + 40);
        let loops = self.u8(voice) & 0x10 != 0;
        for i in 0..samples {
            // One sample on: false once the wave is over.
            let on = |remaining: &mut u32, at: &mut u32| {
                *at += 1;
                *remaining -= 1;
                if *remaining == 0 {
                    let start = self.u32(wave + 8);
                    *remaining = self.u32(wave + 12) - start;
                    *at = wave + 16 + start;
                    return loops;
                }
                true
            };
            let mut over = false;
            let sample;
            if fixed {
                sample = self.s8(at);
                over = !on(&mut remaining, &mut at);
            } else {
                while between >= rate {
                    between -= rate;
                    if !on(&mut remaining, &mut at) {
                        self.put8(voice, 0);
                        return;
                    }
                }
                let (a, b) = (self.s8(at), self.s8(at + 1));
                let part = (b - a) * between as i64 * step as i64;
                sample = a + (part as i32 >> 23) as i64;
                between = between.wrapping_add(frequency);
            }
            for (side, volume) in [(0, right), (SIDE, left)] {
                let old = self.u8(out + side + i) as i64;
                self.put8(out + side + i, old + (sample * volume >> 8));
            }
            if over {
                self.put8(voice, 0);
                return;
            }
        }
        self.put32(voice + 24, remaining);
        self.put32(voice + 40, at);
        if !fixed {
            self.put32(voice + 28, between);
        }
    }

    fn area(&self) -> Vec<u8> {
        (0..AREA_BYTES).map(|i| self.u8(AREA + i)).collect()
    }
}

fn compare(console: &mut Console, what: &str) {
    let mut model = Model::of(console);
    model.main();
    console.swi(0x1C, [0; 4]);
    let (ours, expected) = (Model::of(console).area(), model.area());
    if let Some(at) = (0..ours.len()).find(|&i| ours[i] != expected[i]) {
        let count = (0..ours.len()).filter(|&i| ours[i] != expected[i]).count();
        panic!("{what}: area + {at:#x} is {:#x}, not {:#x}; {count} differ", ours[at], expected[at]);
    }
}

/// Waves of all sorts of loops, `(address, length)`.
fn put_waves(console: &mut Console, random: &mut Random) -> Vec<(u32, u32)> {
    let mut at = WAVES;
    let mut waves = vec![(ROM_WAVE, ROM_WAVE_LENGTH)];
    for (length, start, flags) in [(1000, 400, 0x40), (1000, 999, 0x40), (300, 0, 0), (7, 3, 0xC0), (1, 0, 0x80), (1, 0, 0), (5000, 4000, 0x40), (3000, 0, 0)] {
        console.put(at, flags << 24);
        console.put(at + 4, 13379 << 10);
        console.put(at + 8, start);
        console.put(at + 12, length);
        for i in 0..=length {
            let sample = if random.one_in(4) { [0x80, 0x7F][random.below(2) as usize] } else { random.next() as u8 };
            console.put8(at + 16 + i, sample);
        }
        waves.push((at, length));
        at += (16 + length + 4) & !3;
    }
    waves
}

/// Voices in any state a wave can be in, mixed for a few frames.
fn mix_at_random(seed: u32, rounds: u32, reverb: bool, frequency: impl Fn(&mut Random, u32) -> u32) {
    let mut random = Random(seed);
    let mut console = Console::with_sound();
    let waves = put_waves(&mut console, &mut random);
    for round in 0..rounds {
        let number = 1 + random.below(12) as usize;
        let [_, rate, _, period, _] = rate_fields(number);
        put_rate(&mut console, number);
        console.put8(AREA + 5, if reverb { random.below(128) as u8 } else { 0 });
        console.put8(AREA + 6, 1 + random.below(15) as u8);
        console.put8(AREA + 7, random.below(16) as u8);
        console.put8(AREA + 4, random.below(period + 1) as u8);
        for i in 0..2 * SIDE / 4 {
            let word = random.next();
            console.put(BUFFER + 4 * i, word);
        }
        for n in 0..12 {
            let voice = VOICE + 64 * n;
            for i in 0..12 {
                let word = random.next();
                console.put(voice + 4 * i, word);
            }
            let (wave, length) = waves[random.below(waves.len() as u32) as usize];
            let loops = console.get8(wave + 3) & 0xC0 != 0;
            let status = [0x80, 0x03, 0x02, 0x01, 0x42, 0x46, 0x04, 0xC0, 0x00, 0x43][random.below(10) as usize];
            console.put8(voice, if status & 0x80 != 0 { status } else { status | (loops as u8) << 4 });
            console.put8(voice + 1, if random.one_in(3) { 8 } else { 0 });
            console.put8(voice + 13, random.below(4) as u8);
            if random.one_in(3) {
                console.put8(voice + 12, 0);
            }
            if random.one_in(3) {
                console.put8(voice + 6, 0);
            }
            let gone = random.below(length);
            console.put(voice + 24, length - gone);
            console.put(voice + 40, wave + 16 + gone);
            let most = if random.one_in(4) { 70 } else { 2 };
            let between = random.below(most * rate);
            console.put(voice + 28, between);
            let frequency = frequency(&mut random, rate);
            console.put(voice + 32, frequency);
            console.put(voice + 36, wave);
        }
        for frame in 0..4 {
            compare(&mut console, &format!("round {round}, frame {frame}, rate {number}"));
            let left = console.get8(AREA + 4);
            console.put8(AREA + 4, if left > 1 { left - 1 } else { period as u8 });
        }
    }
}

#[test]
fn the_mixer_matches_the_model() {
    mix_at_random(1, 60, false, |random, rate| random.below(2 * rate));
}

#[test]
fn reverb_matches_the_model() {
    mix_at_random(2, 60, true, |random, rate| random.below(rate));
}

#[test]
fn unusual_frequencies_match_the_model() {
    mix_at_random(3, 30, true, |random, rate| match random.below(4) {
        0 => 0,
        1 => rate,
        2 => 50 * rate + random.below(30 * rate),
        _ => random.below(1000 * rate),
    });
}

#[test]
fn high_notes_match_the_model() {
    // Every number of samples passed at once, over short loops and ends too.
    mix_at_random(5, 100, false, |random, rate| random.below(66 * rate));
    mix_at_random(6, 100, false, |random, rate| rate + random.below(8 * rate));
}

#[test]
fn broken_rates_and_steps_match_the_model() {
    let mut random = Random(8);
    let mut console = Console::with_sound();
    let waves = put_waves(&mut console, &mut random);
    // Few outputs, as the model passes samples one by one.
    console.put(AREA + 0x10, 16);
    console.put8(AREA + 6, 9);
    for (rate, step) in [
        (13379, 0), (13379, 1), (13379, u32::MAX), (13379, 0x1_0000), (1, 1), (1, 627), (0xFFFF, 0x100),
        (0x1_0000, 128), (u32::MAX, 1), (0x8000_0001, 627), (3, 0),
    ] {
        for of_rate in [0, 1, 2, 62, 63, 64, 65, 1000] {
            for extra in [0u32, 1] {
                let frequency = rate.wrapping_mul(of_rate).wrapping_add(extra);
                if frequency / rate > 2000 {
                    continue;
                }
                for (n, &(wave, length)) in waves.iter().enumerate() {
                    let voice = VOICE + 64 * n as u32;
                    console.put(voice, 0x6464_0080);
                    console.put(voice + 4, 0x00FF_00FF);
                    console.put(voice + 24, length);
                    console.put(voice + 32, frequency);
                    console.put(voice + 36, wave);
                }
                for frame in 0..3 {
                    compare(&mut console, &format!("rate {rate:#x}, step {step:#x}, frequency {frequency:#x}, frame {frame}"));
                }
            }
        }
    }
}

#[test]
fn a_whole_song_matches_the_model() {
    // The player's part runs in the console alone; then the frame is mixed by both.
    let mut console = Console::with_sound();
    console.instrument(0, 0, ROM_WAVE, [90, 230, 100, 200]);
    console.instrument(1, 8, ROM_WAVE, [255, 250, 0, 220]);
    console.swi(0x1B, [0x0000_00B2, 0, 0, 0]);
    let mut first = vec![0xBD, 0, 0xBE, 110, 0xC4, 20];
    let mut second = vec![0xBD, 1, 0xBE, 90, 0xBF, 20];
    let mut random = Random(9);
    for _ in 0..40 {
        first.extend([0xD0 + random.below(20) as u8, 48 + random.below(30) as u8, 80, 0x81 + random.below(9) as u8]);
        second.extend([0xD4, 60, 127, 0x84]);
    }
    first.push(0xB1);
    second.push(0xB1);
    console.play(&[&first, &second]);
    let main = console.get(AREA + 0x20);
    console.put(AREA + 0x20, 0);
    let mut heard = 0;
    for frame in 0..150 {
        console.swi(0x1D, [0; 4]);
        console.call(main, [PLAYER, 0, 0, 0]);
        compare(&mut console, &format!("frame {frame}"));
        heard += console.bytes(BUFFER, 224).iter().filter(|&&s| s != 0).count();
    }
    assert!(heard > 10_000);
}

#[test]
fn interrupts_with_calls_of_their_own_change_nothing() {
    let mut console = Console::with_sound();
    // The handler as it was, with a vsync call at its end: the area is in use, so it's a no-op,
    // but goes over the supervisor's stack and registers.
    console.put(HANDLER + 48, 0xEF1D_0000); // swi 0x1D
    console.put(HANDLER + 52, 0xE12F_FF1E); // bx lr
    console.instrument(0, 0, ROM_WAVE, [90, 230, 100, 200]);
    console.play(&[&[0xBD, 0, 0xBE, 110, 0xD5, 60, 100, 0xD5, 64, 0xD5, 67, 0x86, 0xD0, 70, 0x81, 0xB1]]);
    let main = console.get(AREA + 0x20);
    console.put(AREA + 0x20, 0);
    console.put16(0x0400_0200, 0x10);
    console.put16(0x0400_0208, 1);
    for frame in 0..10 {
        console.call(main, [PLAYER, 0, 0, 0]);
        let before = console.get(TAKEN);
        timer_interrupt(&mut console, 1, 800 + 13 * frame);
        // Not vsync's count: a call may still come after the lock is gone.
        console.put8(AREA + 4, 0);
        console.put8(AREA + 0x0B, 0);
        compare(&mut console, &format!("frame {frame}"));
        assert!(console.get(TAKEN) > before + 5);
        console.put16(0x0400_0106, 0);
        console.put8(AREA + 4, 1);
    }
}

// ---- Broken structures

#[test]
fn garbage_in_the_structures_does_not_hang() {
    let mut random = Random(31337);
    for round in 0..60 {
        let mut console = Console::with_sound();
        console.play(&[&[0xB0, 0xB1]]);
        let kept: Vec<u32> = (0..16).map(|i| console.get(AREA + 4 * i)).collect();
        for i in 0..(AREA_BYTES / 4) {
            let word = random.next();
            console.put(AREA + 4 * i, word);
        }
        for (i, word) in kept.into_iter().enumerate() {
            if !(1..7).contains(&i) || round % 2 == 0 {
                console.put(AREA + 4 * i as u32, word);
            }
        }
        if round % 2 != 0 {
            console.put(AREA + 0x20, 0);
        }
        // Voices in rings, on tracks that play.
        for i in 0..12 {
            let voice = VOICE + 64 * i;
            console.put(voice + 36, ROM_WAVE + random.below(64));
            console.put(voice + 44, TRACKS + 80 * random.below(4));
            console.put(voice + 48, VOICE + 64 * random.below(12));
            console.put(voice + 52, VOICE + 64 * random.below(12));
        }
        console.put8(PLAYER + 8, 4);
        console.put16(PLAYER + 32, random.next() as u16);
        for i in 0..4 {
            for j in 0..20 {
                let word = random.next();
                console.put(TRACKS + 80 * i + 4 * j, word);
            }
            console.put8(TRACKS + 80 * i, 0x80 | random.next() as u8);
            console.put(TRACKS + 80 * i + 32, VOICE + 64 * random.below(12));
            console.put(TRACKS + 80 * i + 64, TRACK_DATA);
        }
        let trap = console.prepare_swi(0x1C, [0; 4], false);
        while console.gba.cpu.r[15] >= 0x4000 {
            console.step();
        }
        console.run_to(trap, 40_000_000);
        for number in [0x22, 0x23, 0x24, 0x1E] {
            console.swi(number, [PLAYER, 1, 0, 0]);
        }
    }
}

/// A player, its tracks and voices of every kind, all at work.
fn busy() -> Console {
    let mut console = Console::with_sound();
    let waves = put_waves(&mut console, &mut Random(4));
    console.put(AREA + 0x1C, PSG);
    put_rate(&mut console, 1);
    console.put8(AREA + 5, 40);
    console.instrument(0, 0, waves[1].0, [90, 230, 100, 200]);
    console.instrument(1, 8, waves[1].0, [90, 230, 100, 200]);
    console.instrument(2, 1, 0, [90, 230, 100, 200]);
    console.instrument(3, 0, waves[8].0, [255, 230, 100, 200]);
    let track = |instrument| {
        [0xBD, instrument, 0xBE, 100, 0xC4, 20, 0xBC, 0, 0xCF, 60, 100, 0xD7, 64, 0x81, 0xBE, 90, 0xBC, 1, 0xD0, 62, 0x81, 0xBE, 80, 0xB0, 0xB1]
    };
    let tracks = [0, 1, 2, 3].map(track);
    console.play(&[&tracks[0], &tracks[1], &tracks[2], &tracks[3]]);
    console.put16(PLAYER + 36, 3);
    console.put16(PLAYER + 38, 2);
    console.put16(PLAYER + 40, 200);
    console.tick();
    console
}

/// Runs main twice, or one of the other calls, and has it come back within `limit` cycles.
fn comes_back(console: &mut Console, what: &str, limit: u64) {
    for number in [0x1C, 0x1C, 0x1D, 0x1E, 0x24, 0x22, 0x23] {
        let trap = console.prepare_swi(number, [PLAYER, 1, 0, 0], false);
        let start = console.gba.system.now;
        while console.gba.cpu.r[15] >= 0x4000 {
            console.step();
        }
        while !(console.at(trap, 12) && console.gba.cpu.mode() == 0x1F) {
            console.step();
            let spent = console.gba.system.now - start;
            assert!(spent < limit, "call {number:#x} still going after {spent} cycles, at {:x}, with {what}", console.gba.cpu.r[15]);
        }
    }
}

/// The fields a broken game could leave at anything, `(address, bytes, zero only)`: the locks
/// aren't among them, which would only have the calls do nothing, and pointers to functions are
/// zeroed at most, as no one can call one that isn't there.
fn fields() -> Vec<(u32, u32, bool)> {
    let mut fields = Vec::new();
    fields.extend([4, 5, 6, 7, 8, 0x0B].map(|at| (AREA + at, 1, false)));
    fields.extend([0x10, 0x14, 0x18, 0x1C, 0x24].map(|at| (AREA + at, 4, false)));
    fields.extend([0x20, 0x28, 0x2C, 0x30, 0x34, 0x38, 0x3C].map(|at| (AREA + at, 4, true)));
    fields.extend([0, 4, 44, 48, 60].map(|at| (PLAYER + at, 4, false)));
    fields.extend([8, 9].map(|at| (PLAYER + at, 1, false)));
    fields.extend([28, 30, 32, 34, 36, 38, 40].map(|at| (PLAYER + at, 2, false)));
    fields.push((PLAYER + 56, 4, true));
    fields.extend((0..32).map(|at| (TRACKS + at, 1, false)));
    fields.extend([32, 36, 40, 44, 64, 68, 72, 76].map(|at| (TRACKS + at, 4, false)));
    // The first track's voice, the Game Boy one, and one whose wave has no loop.
    for voice in [VOICE, PSG, VOICE + 128] {
        fields.extend((0..20).map(|at| (voice + at, 1, false)));
        fields.extend([24, 28, 32, 36, 40, 44, 48, 52].map(|at| (voice + at, 4, false)));
    }
    let wave = WAVES;
    fields.extend([0, 4, 8, 12].map(|at| (wave + at, 4, false)));
    fields.extend([0, 4, 8].map(|at| (INSTRUMENTS + at, 4, false)));
    fields
}

#[test]
fn zeros_and_ones_in_any_two_fields_do_not_hang() {
    let base = busy();
    let mut values = Vec::new();
    for (at, bytes, zero_only) in fields() {
        for value in [0, u32::MAX] {
            if value == 0 || !zero_only {
                values.push((at, bytes, value));
            }
        }
    }
    let set = |console: &mut Console, (at, bytes, value): (u32, u32, u32)| match bytes {
        1 => console.put8(at, value as u8),
        2 => console.put16(at, value as u16),
        _ => console.put(at, value),
    };
    for (i, &first) in values.iter().enumerate() {
        // Each alone, then with some of the later ones: with all of them, which takes minutes, if
        // STAND_IN_ALL_PAIRS is set. A debug build is many times slower.
        let some = if cfg!(debug_assertions) { 97 } else { 11 };
        let step = if std::env::var_os("STAND_IN_ALL_PAIRS").is_some() { 1 } else { some };
        for &second in [first].iter().chain(values[i + 1..].iter().skip(i % step).step_by(step)) {
            let mut console = Console { gba: base.gba.clone() };
            set(&mut console, first);
            set(&mut console, second);
            comes_back(&mut console, &format!("{first:x?} and {second:x?}"), 20_000_000);
        }
    }
}

#[test]
fn a_song_that_never_waits_ends() {
    let mut console = Console::with_sound();
    let mut song = vec![0xBA, 1];
    song.extend(pointer(0xB2, 0));
    console.play(&[&song, &[0x90]]);
    let time = console.swi(0x1C, [0; 4]);
    assert!(time < 1_000_000, "{time} cycles");
    assert_eq!([console.get8(TRACKS), console.get8(TRACKS + 80)], [0, 0]);
}

// ---- Time and stack

/// `voices` voices sounding at `ratio` / 16 samples of theirs an output.
fn loaded(voices: u32, ratio: u32, kind: u8) -> Console {
    let mut console = Console::with_sound();
    console.put8(AREA + 6, 12);
    for n in 0..voices {
        let voice = VOICE + 64 * n;
        console.put(voice, u32::from_le_bytes([0x80, kind, 100, 90]));
        console.put(voice + 4, u32::from_le_bytes([255, 0, 255, 0]));
        console.put(voice + 32, (13379 * ratio as u64 / 16) as u32);
        console.put(voice + 36, ROM_WAVE);
    }
    // The start is over: what follows is the usual frame.
    console.tick();
    console
}

#[test]
fn the_times_are_within_the_consoles() {
    let quiet = loaded(0, 0, 0).swi(0x1C, [0; 4]);
    println!("main, 224 samples, silent: {quiet}");
    let mut console = loaded(0, 0, 0);
    console.put8(AREA + 5, 40);
    println!("main with reverb: {}", console.swi(0x1C, [0; 4]));
    for (kind, ratio) in [(0, 0), (0, 8), (0, 16), (8, 16)] {
        for voices in [1, 5, 12] {
            let time = loaded(voices, ratio, kind).swi(0x1C, [0; 4]);
            let each = (time - quiet) as f64 / (224 * voices) as f64;
            println!("kind {kind}, {ratio}/16 of the rate, {voices} voices: {time}, {each:.1} a sample a voice");
            assert!(each < 45.0);
        }
    }
    // The console's times for 5 voices by the wave's samples passed at each output, in thousands
    // of cycles. 2 wasn't measured, and is held to 1's; past 64 the console's go on up.
    for (ratio, console) in [
        (1, 67), (2, 67), (3, 71), (4, 66), (5, 66), (6, 70), (7, 70), (8, 76), (12, 76), (16, 96),
        (32, 96), (62, 217), (63, 217), (64, 236), (100, 236), (1000, 236), (300_000, 236),
    ] {
        let time = loaded(5, 16 * ratio, 0).swi(0x1C, [0; 4]);
        println!("{ratio} times the rate, 5 voices: {time}");
        assert!(time < console * 1300, "{time} at {ratio}, the console {console}000");
    }
    // The shortest loop of all takes the most work.
    for ratio in [2, 16, 62, 100, 300_000] {
        let mut console = loaded(5, 16 * ratio, 0);
        console.put(WAVES, 0x4000_0000);
        console.put(WAVES + 8, 0);
        console.put(WAVES + 12, 1);
        for n in 0..5 {
            console.put8(VOICE + 64 * n, 0x80);
            console.put(VOICE + 64 * n + 36, WAVES);
        }
        console.tick();
        let time = console.swi(0x1C, [0; 4]);
        println!("{ratio} times the rate, 5 voices, a loop of one sample: {time}");
        assert!(time < 280_896, "over a frame: {time}");
    }
    let mut console = loaded(0, 0, 0);
    println!("vsync, restarting: {}", { console.put8(AREA + 4, 1); console.swi(0x1D, [0; 4]) });
    println!("vsync, counting: {}", console.swi(0x1D, [0; 4]));
    let nothing = console.get(AREA + 0x28);
    println!("the test's own call and return: {}", console.call(nothing, [0; 4]));
}

#[test]
fn the_stack_stays_shallow() {
    // Notes, ordinary and on drums, with everything in flight, and the mixer.
    let mut console = Console::with_sound();
    console.instrument(0, 0x80, INSTRUMENTS + 12, [0; 4]);
    for i in 1..90 {
        console.instrument(i, 0, ROM_WAVE, [255, 0, 255, 0]);
    }
    let song = [0xBD, 0, 0xBE, 127, 0xD0, 60, 127, 0xD0, 61, 0x81, 0xB1];
    console.play(&[&song, &song]);
    let mut deepest = 0;
    for _ in 0..4 {
        for i in 1..128 {
            console.put(STACK - 4 * i, 0xA5A5_A5A5);
        }
        console.tick();
        let used = (1..128).filter(|&i| console.get(STACK - 4 * i) != 0xA5A5_A5A5).max().unwrap_or(0) * 4;
        deepest = deepest.max(used);
    }
    println!("{deepest} bytes of the caller's stack");
    assert!(deepest <= 160);
}
