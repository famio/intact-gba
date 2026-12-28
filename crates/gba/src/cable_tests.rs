//! Two consoles on the cable, running the programs in cable-test/.

use crate::cable::{Cable, Input};
use crate::Gba;

const MULTI: &[u8] = include_bytes!("cable-test/multi.bin");
const MULTI4: &[u8] = include_bytes!("cable-test/multi4.bin");
const NORMAL: &[u8] = include_bytes!("cable-test/normal.bin");
const SWI: &[u8] = include_bytes!("cable-test/swi.bin");
const REOPEN: &[u8] = include_bytes!("cable-test/reopen.bin");
const DMA: &[u8] = include_bytes!("cable-test/dma.bin");
const WIRELESS: &[u8] = include_bytes!("cable-test/wireless.bin");

fn normal(role: u32) -> Vec<u8> {
    let mut rom = NORMAL.to_vec();
    rom[4..8].copy_from_slice(&role.to_le_bytes());
    rom
}

// A host and `clients` clients that talk over Wireless Adapters, plugged in by the name in them.
fn wireless(clients: u32) -> Vec<Vec<u8>> {
    let game = |player: u32| {
        let mut rom = WIRELESS.to_vec();
        rom[4..8].copy_from_slice(&clients.to_le_bytes());
        rom[8..12].copy_from_slice(&u32::from(player > 0).to_le_bytes());
        rom.extend(b"LinkRawWireless/v");
        rom
    };
    (0..=clients).map(game).collect()
}

fn halves(gba: &Gba, count: usize) -> Vec<u16> {
    let ewram = gba.system.ewram();
    (0..count).map(|i| u16::from_le_bytes([ewram[i * 2], ewram[i * 2 + 1]])).collect()
}

fn words(gba: &Gba, count: usize) -> Vec<u32> {
    let ewram = gba.system.ewram();
    (0..count)
        .map(|i| u32::from_le_bytes(ewram[i * 4..i * 4 + 4].try_into().unwrap()))
        .collect()
}

fn done(gba: &Gba) -> bool {
    gba.system.iwram()[0] == 1
}

// Runs until every program is done, `own`'s frames driving.
fn run(cable: &mut Cable, own: usize, frames: u64) {
    for _ in 0..frames {
        assert!(cable.run_frame(own, |_, _| Some(Input::default())));
        if (0..cable.players()).all(|p| done(cable.gba(p))) {
            assert_eq!([cable.overruns(), cable.late()], [0, 0]);
            return;
        }
    }
    panic!("not done in {frames} frames");
}

#[test]
fn multi_player_transfers_carry_both_halfwords_to_both() {
    let mut cable = Cable::new([Gba::new(MULTI.to_vec(), None, 48_000), Gba::new(MULTI.to_vec(), None, 48_000)]);
    run(&mut cable, 0, 120);
    let want: Vec<u16> = (0..64).flat_map(|k| [0x1000 + k, 0x2000 + k]).collect();
    assert_eq!(halves(cable.gba(0), 128), want);
    assert_eq!(halves(cable.gba(1), 128), want);
}

#[test]
fn a_child_in_long_bios_calls_takes_every_transfer() {
    let mut cable = Cable::new([Gba::new(SWI.to_vec(), None, 48_000), Gba::new(SWI.to_vec(), None, 48_000)]);
    run(&mut cable, 0, 120);
    let parent: Vec<u16> = (0..64).map(|k| 0x2000 + k).collect();
    let child: Vec<u16> = (0..64).map(|k| 0x1000 + k).collect();
    assert_eq!(halves(cable.gba(0), 64), parent);
    assert_eq!(halves(cable.gba(1), 64), child);
}

/// A copy of a console on the cable runs on alone, wherever it was, and the cable as before.
#[test]
fn a_clone_is_off_the_cable() {
    for rom in [MULTI, SWI, DMA, REOPEN] {
        let boot = || Cable::new([Gba::new(rom.to_vec(), None, 48_000), Gba::new(rom.to_vec(), None, 48_000)]);
        let (mut cable, mut untouched) = (boot(), boot());
        for _ in 0..12 {
            for player in 0..2 {
                let mut alone = cable.gba(player).clone();
                (0..3).for_each(|_| alone.run_frame());
            }
            for cable in [&mut cable, &mut untouched] {
                assert!(cable.run_frame(0, |_, _| Some(Input::default())));
            }
            let mut hashes = [&cable, &untouched].map(|c| [0, 1].map(|p| c.gba(p).check_hash()));
            assert_eq!(hashes[0], hashes[1]);
            hashes = [&cable.clone(), &*cable.keep()].map(|c| [0, 1].map(|p| c.gba(p).check_hash()));
            assert_eq!(hashes[0], hashes[1]);
        }
    }
}

/// A console starting over keeps to the turns the cable has the two run by.
#[test]
fn hard_reset_keeps_to_the_cables_turns() {
    // HardReset while r12 isn't 0, as the test sets it and a reset clears it.
    let code: [u32; 3] = [
        0xE35C_0000, // cmp r12, #0
        0x1F26_0000, // swine 0x26  (HardReset)
        0xEAFF_FFFE, // b .
    ];
    let rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut cable = Cable::new([rom.clone(), rom].map(|rom| {
        let mut gba = Gba::new(rom, None, 48_000);
        gba.system.cart.bootable = true;
        gba.cpu.r[12] = 1;
        gba
    }));
    for _ in 0..280 {
        assert!(cable.run_frame(0, |_, _| Some(Input::default())));
    }
    assert_eq!([0, 1].map(|p| cable.gba(p).cpu.r[12]), [0; 2]);
    assert_eq!([0, 1].map(|p| cable.gba(p).cpu.r[14]), [0x0800_0000; 2]);
    assert_eq!([cable.overruns(), cable.late()], [0, 0]);
}

/// So does one whose accesses to VRAM two scaled backgrounds hold up until H-blank, by the CPU,
/// by a transfer and in a BIOS call.
#[test]
fn waits_for_the_picture_keep_to_the_cables_turns() {
    let setup = [
        0xE3A0_0301, // mov r0, #0x04000000
        0xE3A0_1B03, // mov r1, #0xC00
        0xE381_1002, // orr r1, r1, #2
        0xE1C0_10B0, // strh r1, [r0]  (mode 2, both backgrounds)
        0xE3A0_5406, // mov r5, #0x06000000
        0xE3A0_6403, // mov r6, #0x03000000
    ];
    let cpu = vec![
        0xE8A5_000F, // stmia r5!, {r0-r3}
        0xE3C5_5C01, // bic r5, r5, #0x100
        0xE595_7000, // ldr r7, [r5]
        0xE1C5_70B2, // strh r7, [r5, #2]
        0xEAFF_FFFA, // b to the stmia
    ];
    let transfer = vec![
        0xE280_00D4, // add r0, r0, #0xD4  (DMA 3)
        0xE3A0_7484, // mov r7, #0x84000000
        0xE387_7040, // orr r7, r7, #0x40  (words, at once)
        0xE580_6000, // str r6, [r0]
        0xE580_5004, // str r5, [r0, #4]
        0xE580_7008, // str r7, [r0, #8]
        0xEAFF_FFFB, // b to the first str
    ];
    let call = vec![
        0xE1A0_0006, // mov r0, r6
        0xE1A0_1005, // mov r1, r5
        0xE3A0_2040, // mov r2, #0x40
        0xEF0C_0000, // swi 0x0C  (CpuFastSet)
        0xEAFF_FFFA, // b to the first mov
    ];
    for body in [cpu, transfer, call] {
        let code = setup.into_iter().chain(body);
        let rom: Vec<u8> = code.flat_map(u32::to_le_bytes).collect();
        let roms = || vec![rom.clone(), MULTI.to_vec()];
        // `states` also looks at the overruns.
        let first = states(roms(), 20, |_| 0);
        assert!(first == states(roms(), 20, |_| 1));
        assert!(first == states(roms(), 20, |round| (round / 3 & 1) as usize));
    }
}

/// So does one that does SoftReset, wherever in its turn that comes.
#[test]
fn soft_reset_keeps_to_the_cables_turns() {
    for wait in (0..200).step_by(8) {
        let code: [u32; 4] = [
            0xE3A0_0001 + wait, // mov r0, #(wait + 1)
            0xE250_0001,        // subs r0, r0, #1
            0x1AFF_FFFD,        // bne to the subs
            0xEF00_0000,        // swi 0x00  (SoftReset)
        ];
        let rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut cable = Cable::new([Gba::new(rom, None, 48_000), Gba::new(MULTI.to_vec(), None, 48_000)]);
        for _ in 0..10 {
            assert!(cable.run_frame(0, |_, _| Some(Input::default())));
        }
        assert_eq!([cable.overruns(), cable.late()], [0, 0], "after a wait of {wait}");
    }
}

#[test]
fn a_parent_leaving_the_mode_mid_transfer_can_transfer_again() {
    let mut cable = Cable::new([Gba::new(REOPEN.to_vec(), None, 48_000), Gba::new(REOPEN.to_vec(), None, 48_000)]);
    run(&mut cable, 0, 120);
    let parent: Vec<u16> = (1..9).map(|k| 0x2000 + k).collect();
    let child: Vec<u16> = (0..9).map(|k| 0x1000 + k).collect();
    assert_eq!(halves(cable.gba(0), 8), parent);
    assert_eq!(halves(cable.gba(1), 9), child);
}

#[test]
fn normal_mode_transfers_swap_words() {
    let mut cable = Cable::new([Gba::new(normal(0), None, 48_000), Gba::new(normal(1), None, 48_000)]);
    run(&mut cable, 1, 120);
    let from_slave: Vec<u32> = (0..64).map(|k| 0xB000_0000 + k).collect();
    let from_master: Vec<u32> = (0..64).map(|k| 0xA000_0000 + k).collect();
    assert_eq!(words(cable.gba(0), 64), from_slave);
    assert_eq!(words(cable.gba(1), 64), from_master);
}

// Runs both to the start of frame `upto`, picking whose frames drive by `pick`, and returns
// both consoles' states there.
fn states(roms: Vec<Vec<u8>>, upto: u64, pick: impl FnMut(u32) -> usize) -> Vec<Vec<u8>> {
    states_of(roms.into_iter().map(|rom| Gba::new(rom, None, 48_000)).collect::<Vec<_>>(), upto, pick)
}

pub(crate) fn states_of(gbas: impl Into<Vec<Gba>>, upto: u64, mut pick: impl FnMut(u32) -> usize) -> Vec<Vec<u8>> {
    let mut cable = Cable::new(gbas);
    let players = cable.players();
    let input = |player: usize, frame: u64| {
        (frame < upto).then(|| Input {
            buttons: crate::Buttons {
                a: (frame + player as u64) % 3 == 0,
                ..Default::default()
            },
            ..Default::default()
        })
    };
    let mut round = 0;
    while cable.run_frame(pick(round), input) {
        round += 1;
    }
    // The others may still be short of it.
    while (0..players).any(|p| cable.run_frame(p, input)) {}
    for p in 0..players {
        assert_eq!(cable.frames(p), upto);
    }
    assert_eq!([cable.overruns(), cable.late()], [0, 0]);
    (0..players)
        .map(|p| {
            let mut out = Vec::new();
            cable.gba(p).save_snapshot(&mut out);
            out
        })
        .collect()
}

#[test]
fn how_the_running_is_sliced_changes_nothing() {
    for roms in [
        vec![MULTI.to_vec(), MULTI.to_vec()],
        vec![normal(0), normal(1)],
        vec![DMA.to_vec(), DMA.to_vec()],
        vec![MULTI4.to_vec(); 3],
        vec![MULTI4.to_vec(); 4],
        wireless(1),
        wireless(3),
    ] {
        let players = roms.len();
        let first = states(roms.clone(), 40, |_| 0);
        for own in 1..players {
            assert!(first == states(roms.clone(), 40, |_| own));
        }
        let mut seed = 7u32;
        let random = states(roms.clone(), 40, |_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % players
        });
        assert!(first == random);
    }
}


/// What the other device runs is a copy made from a state: it must go the same way.
#[test]
fn copies_from_states_keep_in_step() {
    let mut first = [Gba::new(MULTI.to_vec(), None, 48_000), Gba::new(MULTI.to_vec(), None, 48_000)];
    for gba in &mut first {
        gba.run_frame();
    }
    let copies = first.each_ref().map(|gba| {
        let mut state = Vec::new();
        gba.save_snapshot(&mut state);
        let mut copy = Gba::new(MULTI.to_vec(), None, 48_000);
        copy.load_snapshot(&state).unwrap();
        copy
    });
    assert!(states_of(first, 30, |_| 0) == states_of(copies, 30, |_| 1));
}

/// A host that runs on with a guess for an input that hasn't come, keeping a copy to go back
/// to, ends the same as one that waited, once it goes back and runs again with the real one.
#[test]
fn going_back_from_a_wrong_guess_ends_the_same() {
    for roms in [
        vec![MULTI.to_vec(), MULTI.to_vec()],
        vec![normal(0), normal(1)],
        vec![DMA.to_vec(), DMA.to_vec()],
        vec![MULTI4.to_vec(); 4],
        wireless(1),
        wireless(3),
    ] {
        let upto = 40;
        let want = states(roms.clone(), upto, |_| 0);
        let real = |player: usize, frame: u64| Input {
            buttons: crate::Buttons {
                a: (frame + player as u64) % 3 == 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let players = roms.len();
        let mut cable = Cable::new(roms.into_iter().map(|rom| Gba::new(rom, None, 48_000)).collect::<Vec<_>>());
        // Player 1's inputs from frame 10 come only once player 0 has run 25 frames.
        let mut kept: Vec<(u64, Box<Cable>)> = Vec::new();
        let mut guessed = Vec::new();
        while cable.frames(0) < 25 {
            let ran = cable.run_frame(0, |player, frame| {
                if player == 1 && frame >= 10 && !guessed.contains(&frame) {
                    return None;
                }
                let wrong = player == 1 && frame >= 10;
                Some(if wrong { Input::default() } else { real(player, frame) })
            });
            if !ran {
                kept.push((cable.frames(1), cable.keep()));
                guessed.push(cable.frames(1));
                // What a wrong guess may change, going back must undo.
                for player in 0..players {
                    *cable.gba_mut(player).system.ewram_mut().last_mut().unwrap() ^= 0x5A;
                }
            }
        }
        assert!(kept.len() > 5);
        let (frame, first) = kept.swap_remove(0);
        assert_eq!(frame, 10);
        cable.go_back(first);
        let input = |player: usize, frame: u64| (frame < upto).then(|| real(player, frame));
        while (0..players).any(|p| cable.run_frame(p, input)) {}
        let got: Vec<Vec<u8>> = (0..players)
            .map(|p| {
                let mut out = Vec::new();
                cable.gba(p).save_snapshot(&mut out);
                out
            })
            .collect();
        assert!(got == want);
        assert_eq!([cable.overruns(), cable.late()], [0, 0]);
    }
}

fn multi4_log(gba: &Gba) -> Vec<[u16; 4]> {
    halves(gba, 32 * 4).chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
}

#[test]
fn multi_player_transfers_reach_three_and_four_consoles() {
    for players in [3, 4] {
        let mut cable = Cable::new((0..players).map(|_| Gba::new(MULTI4.to_vec(), None, 48_000)).collect::<Vec<_>>());
        run(&mut cable, 0, 120);
        let want: Vec<[u16; 4]> = (0..32u16)
            .map(|k| {
                std::array::from_fn(|p| match p {
                    0 => 0x1000 + k,
                    _ if p >= players => 0xFFFF,
                    _ if k == 0 => 0xF000,
                    _ => ((p as u16 + 1) << 12) + k,
                })
            })
            .collect();
        for p in 0..players {
            assert_eq!(multi4_log(cable.gba(p)), want, "{players} players, player {p}");
        }
    }
}
