//! A cartless console booted over the cable by a parent running cable-test/multiboot.s.

use crate::cable::{Cable, Input};
use crate::cable_tests::states_of;
use crate::Gba;

const MULTIBOOT: &[u8] = include_bytes!("cable-test/multiboot.bin");

fn test_data(name: &str) -> Option<Vec<u8>> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.test-data/");
    std::fs::read(format!("{root}{name}")).ok()
}

/// The parent's ROM with a header a BIOS dump takes: the logo from a ROM that has one, which it
/// checks against its own copy.
fn parent_rom(mode: u32) -> Option<Vec<u8>> {
    let logo = test_data("mgba-suite/suite.gba")?;
    let mut rom = own_parent_rom(mode);
    rom[4..0xA0].copy_from_slice(&logo[4..0xA0]);
    let sum = rom[0xA0..0xBD].iter().fold(0u8, |sum, &b| sum.wrapping_sub(b));
    rom[0xBD] = sum.wrapping_sub(0x19);
    Some(rom)
}

/// The same for our own BIOS, which checks no logo.
fn own_parent_rom(mode: u32) -> Vec<u8> {
    let mut rom = MULTIBOOT.to_vec();
    // The word before the parent's code, which the branch at 0 goes to.
    let branch = u32::from_le_bytes(rom[..4].try_into().unwrap());
    let at = 8 + ((branch & 0xFF_FFFF) << 2) as usize - 4;
    rom[at..at + 4].copy_from_slice(&mode.to_le_bytes());
    rom[0xA0..0xAC].copy_from_slice(b"MULTIBOOT\0\0\0");
    rom[0xB2] = 0x96;
    rom
}

fn word(gba: &Gba, at: usize) -> u32 {
    u32::from_le_bytes(gba.system.iwram()[at..at + 4].try_into().unwrap())
}

fn boot(parent: Gba, child: Gba) -> Cable {
    let mut cable = Cable::new([parent, child]);
    for frame in 0..1200 {
        assert!(cable.run_frame(0, |_, _| Some(Input::default())));
        if word(cable.gba(0), 0) == 1 && word(cable.gba(1), 0) == 1 {
            eprintln!("both done by frame {frame}");
            return cable;
        }
    }
    let log: Vec<String> = cable.gba(0).system.ewram()[..64]
        .chunks(2)
        .map(|c| format!("{:04x}", u16::from_le_bytes([c[0], c[1]])))
        .collect();
    panic!(
        "not done: parent {:x} {:x}, child {:x}; parent's replies {}",
        word(cable.gba(0), 0),
        word(cable.gba(0), 4),
        word(cable.gba(1), 0),
        log.join(" ")
    );
}

fn check(cable: &Cable, rom: &[u8], mode: u32) {
    let (parent, child) = (cable.gba(0), cable.gba(1));
    assert_eq!(word(parent, 4), 0, "SWI 0x25 failed");
    eprintln!("V-blanks during SWI 0x25: {}", word(parent, 0x14));
    // Boot mode 3 (multi-player) or 2 (normal), ID 1, and running where it was sent: its second
    // instruction.
    let boot_mode = if mode == 1 { 3 } else { 2 };
    assert_eq!([word(child, 4), word(child, 8), word(child, 12)], [boot_mode, 1, 0x0200_00E8]);
    let ewram = child.system.ewram();
    // The BIOS points the entry at the program's.
    assert_eq!(ewram[..4], [0x2E, 0, 0, 0xEA], "entry");
    assert_eq!(ewram[4..0xC0], rom[4..0xC0], "header");
    assert_eq!(ewram[0xC6..0x1C0], rom[0xC6..0x1C0], "program");
    assert_eq!([cable.overruns(), cable.late()], [0, 0]);
}

fn dump_to_dump(mode: u32) {
    let (Some(rom), Some(bios)) = (parent_rom(mode), test_data("gba_bios.bin")) else {
        eprintln!("no .test-data: skipped");
        return;
    };
    let cable = boot(Gba::new(rom.clone(), crate::Bios::new(&bios), 48_000), Gba::new(Vec::new(), crate::Bios::new(&bios), 48_000));
    check(&cable, &rom, mode);
}

/// What the parent's call left: r0-r3, V-blanks taken during it, and its parameters.
fn after_call(parent: &Gba) -> (Vec<u32>, Vec<u8>) {
    let regs = [4, 0x18, 0x1C, 0x20, 0x14].map(|at| word(parent, at)).to_vec();
    let mut param = parent.system.iwram()[0x100..0x14C].to_vec();
    // Less the child's random byte and what follows from it.
    param[0x14] = 0;
    param[0x19] = 0;
    (regs, param)
}

fn own_to_dump(mode: u32) {
    let (Some(rom), Some(bios)) = (parent_rom(mode), test_data("gba_bios.bin")) else {
        eprintln!("no .test-data: skipped");
        return;
    };
    let theirs = boot(Gba::new(rom.clone(), crate::Bios::new(&bios), 48_000), Gba::new(Vec::new(), crate::Bios::new(&bios), 48_000));
    let ours = boot(Gba::new(rom.clone(), None, 48_000), Gba::new(Vec::new(), crate::Bios::new(&bios), 48_000));
    check(&ours, &rom, mode);
    assert_eq!(after_call(ours.gba(0)), after_call(theirs.gba(0)));
}

#[test]
fn multi_boot_sends_to_the_dump_in_multi_player_mode() {
    own_to_dump(1);
}

#[test]
fn multi_boot_sends_to_the_dump_in_normal_mode() {
    own_to_dump(0);
}

#[test]
fn the_bios_dump_boots_a_cartless_child_in_multi_player_mode() {
    dump_to_dump(1);
}

#[test]
fn the_bios_dump_boots_a_cartless_child_in_normal_mode() {
    dump_to_dump(0);
}

fn dump_to_own(mode: u32) {
    let (Some(rom), Some(bios)) = (parent_rom(mode), test_data("gba_bios.bin")) else {
        eprintln!("no .test-data: skipped");
        return;
    };
    let cable = boot(Gba::new(rom.clone(), crate::Bios::new(&bios), 48_000), Gba::new(Vec::new(), None, 48_000));
    check(&cable, &rom, mode);
}

#[test]
fn a_cartless_child_takes_the_dumps_program_in_multi_player_mode() {
    dump_to_own(1);
}

#[test]
fn a_cartless_child_takes_the_dumps_program_in_normal_mode() {
    dump_to_own(0);
}

/// What the BIOS left the child's program: the registers, and the I/O registers but those the
/// cable's timing decides, the screen's position, and timer 0's count, which the BIOS stopped
/// somewhere along the way.
fn handed_over(child: &mut Gba) -> (Vec<u32>, Vec<(usize, u16)>) {
    let regs = (0..16).map(|i| word(child, 0x3C + 4 * i)).collect();
    let io = (0..0x210)
        .step_by(2)
        .filter(|at| !(0x120..0x136).contains(at) && ![4, 6, 0x100].contains(at))
        .map(|at| (at, child.system.io_for_test(at)))
        .collect();
    (regs, io)
}

#[test]
fn a_cartless_child_is_handed_over_as_the_dump_hands_over() {
    let (Some(rom), Some(bios)) = (parent_rom(1), test_data("gba_bios.bin")) else {
        eprintln!("no .test-data: skipped");
        return;
    };
    let mut theirs = boot(Gba::new(rom.clone(), crate::Bios::new(&bios), 48_000), Gba::new(Vec::new(), crate::Bios::new(&bios), 48_000));
    let mut ours = boot(Gba::new(rom.clone(), crate::Bios::new(&bios), 48_000), Gba::new(Vec::new(), None, 48_000));
    let (theirs, ours) = (handed_over(theirs.gba_mut(1)), handed_over(ours.gba_mut(1)));
    assert_eq!(ours.0, theirs.0, "registers");
    let differ: Vec<_> = ours.1.iter().zip(&theirs.1).filter(|(a, b)| a != b).collect();
    assert!(differ.is_empty(), "I/O (ours, theirs): {differ:x?}");
}

fn own_to_own(mode: u32) {
    let rom = own_parent_rom(mode);
    let cable = boot(Gba::new(rom.clone(), None, 48_000), Gba::new(Vec::new(), None, 48_000));
    check(&cable, &rom, mode);
}

#[test]
fn own_bios_to_own_bios_in_multi_player_mode() {
    own_to_own(1);
}

#[test]
fn own_bios_to_own_bios_in_normal_mode() {
    own_to_own(0);
}

#[test]
fn own_bios_to_own_bios_in_fast_normal_mode() {
    own_to_own(2);
}

/// Each device runs both consoles, sliced its own way, the child's copy from a state taken
/// part way: they must go the same way.
#[test]
fn a_boot_over_the_cable_goes_the_same_however_it_is_run() {
    use crate::bus::Bus;
    // Each with copies from states taken while MultiBoot sends.
    for (mode, part_way) in [(1, 8), (0, 33)] {
        let rom = own_parent_rom(mode);
        // Linked at the same point of a frame, as the two don't start at one.
        let new = || {
            let parent = Gba::new(rom.clone(), None, 48_000);
            let mut child = Gba::new(Vec::new(), None, 48_000);
            while child.system.since_vblank() < parent.system.since_vblank() {
                child.system.idle();
            }
            [parent, child]
        };
        let first = states_of(new(), 60, |_| 0);
        assert!(first == states_of(new(), 60, |_| 1));
        let mut seed = 7u32;
        let random = states_of(new(), 60, |_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize & 1
        });
        assert!(first == random);
        let mut cable = Cable::new(new());
        for _ in 0..part_way {
            assert!(cable.run_frame(0, |_, _| Some(Input::default())));
        }
        while cable.frames(1) < part_way {
            assert!(cable.run_frame(1, |_, _| Some(Input::default())));
        }
        assert_eq!(word(cable.gba(0), 0), 0, "sent already");
        let mut to_end = Cable::new(new());
        for _ in 0..60 {
            assert!(to_end.run_frame(0, |_, _| Some(Input::default())));
        }
        assert_eq!([0, 1].map(|p| word(to_end.gba(p), 0)), [1; 2], "not sent by then");
        let gbas = cable.split();
        let copies: Vec<_> = gbas.iter().map(|gba| {
            let mut state = Vec::new();
            gba.save_snapshot(&mut state);
            let mut copy = Gba::new(gba.rom().to_vec(), None, 48_000);
            copy.load_snapshot(&state).unwrap();
            copy
        }).collect();
        let (ours, theirs) = (states_of(gbas, 60, |_| 0), states_of(copies, 60, |_| 1));
        assert!(ours == theirs);
    }
}

/// A console that listens with its cartridge in, Start and Select held at HardReset, whose
/// parent goes away part way: within the header a button still starts the cartridge, with
/// memory cleared; within the program none does, on the BIOS too.
#[test]
fn a_button_starts_the_cartridge_until_a_program_comes() {
    use crate::Buttons;
    use crate::bus::{Access, Bus};
    let (Some(rom), Some(bios)) = (parent_rom(1), test_data("gba_bios.bin")) else {
        eprintln!("no .test-data: skipped");
        return;
    };
    let game = test_data("mgba-suite/suite.gba").unwrap();
    let skip = Buttons { start: true, select: true, ..Default::default() };
    let button = Buttons { a: true, ..Default::default() };
    for bios in [None, crate::Bios::new(&bios)] {
        let mut child = Gba::new(game.clone(), bios.clone(), 48_000);
        for _ in 0..300 {
            child.run_frame();
        }
        child.system.write32(0x0300_7000, 0xEF26_0000, Access::NONSEQ);
        child.cpu.set_cpsr(0xDF);
        child.cpu.r[15] = 0x0300_7000;
        child.cpu.flush(&mut child.system);
        child.set_buttons(skip);
        for _ in 0..230 {
            child.run_frame();
        }
        // How far the parent gets: a byte of the header, or of the program.
        for (until, starts) in [(0x0200_0020, true), (0x0200_0100, false)] {
            let mut child = child.clone();
            child.set_buttons(Buttons::default());
            let mut cable = Cable::new([Gba::new(rom.clone(), None, 48_000), child]);
            let mut frames = 0;
            while cable.gba(1).peek(until) == 0 {
                assert!(cable.run_frame(1, |_, _| Some(Input::default())));
                frames += 1;
                assert!(frames < 600, "nothing came");
            }
            let mut child = cable.split().remove(1);
            for _ in 0..100 {
                child.run_frame();
            }
            child.set_buttons(button);
            let end = child.system.now + 150 * crate::CYCLES_PER_FRAME as u64;
            while child.system.now < end && child.cpu.r[15] >> 24 != 8 {
                child.step();
                child.system.frame_done = false;
            }
            let started = child.cpu.r[15] >> 24 == 8;
            assert_eq!(started, starts, "to {until:x}, with a dump: {}", bios.is_some());
            if started {
                assert!((0x0200_0000..0x0200_0100).all(|at| child.peek(at) == 0));
            }
        }
    }
}
