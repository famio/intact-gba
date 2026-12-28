//! A Card e-Reader's game, cable-test/scan.s, looking at cards pulled past its camera.

use crate::cable::{Cable, Input};
use crate::ereader::Reader;
use crate::dotcode::{CardPart, PART, Strip, tests::short_bin};
use crate::{Gba, Hardware};

const SCAN: &[u8] = include_bytes!("cable-test/scan.bin");
const WIDTH: usize = 320;
const LINES: usize = 246;
const FRAME: usize = 0x2800;

fn reader() -> Gba {
    let mut rom = SCAN.to_vec();
    rom.resize(0x80_0000, 0xFF);
    Gba::new(rom, None, 48_000)
}

fn strip() -> Strip {
    Strip::read(&short_bin()).unwrap().remove(0)
}

/// Frames the game has taken whole.
fn taken(gba: &Gba) -> usize {
    u32::from_le_bytes(gba.system.iwram()[4..8].try_into().unwrap()) as usize
}

/// What the game sees in the pictures it takes: the address columns, and the blocks between
/// them by the number of the one on their left.
#[derive(Default)]
struct Seen {
    frames: usize,
    looked: usize,
    blocks: std::collections::BTreeMap<u16, Vec<bool>>,
    most_at_once: usize,
}

impl Seen {
    fn look(&mut self, gba: &Gba) {
        let taken = taken(gba);
        assert!(taken - self.looked < 16);
        while self.looked < taken {
            self.picture(&gba.system.ewram()[self.looked % 16 * FRAME..][..FRAME]);
            self.looked += 1;
        }
    }

    fn picture(&mut self, picture: &[u8]) {
        let black = |x: usize, y: usize| picture[y * 40 + 39 - x / 8] >> (x % 8) & 1 == 1;
        // Pixels a dot, 1000 over 342.39.
        let at = |dots: f64| (dots * 1000.0 / 342.39) as usize;
        let Some(top) = (0..LINES).find(|&y| (0..WIDTH).any(|x| black(x, y))) else {
            return;
        };
        self.frames += 1;
        // The dot a sync mark's middle row is wide in, then an address column under it.
        let middle = top + at(2.5);
        let mut marks = Vec::new();
        let mut x = 0;
        while x < WIDTH {
            let end = (x..WIDTH).find(|&x| !black(x, middle)).unwrap_or(WIDTH);
            if end - x >= at(4.5) && x > 0 && end < WIDTH {
                let centre = (x + end) as f64 / 2.0;
                let number = (0..16).fold(0u16, |n, bit| {
                    n << 1 | black(centre as usize, top + at(16.5 + bit as f64)) as u16
                });
                marks.push((centre, number));
            }
            x = end.max(x) + 1;
        }
        let mut whole = 0;
        for pair in marks.windows(2) {
            let (centre, number) = pair[0];
            let dots: Vec<bool> = (0..32)
                .flat_map(|y| (0..34).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let x = centre + (x as f64 + 1.0) * 1000.0 / 342.39;
                    black(x as usize, top + at(y as f64 + 4.5))
                })
                .collect();
            whole += 1;
            if let Some(before) = self.blocks.insert(number, dots.clone()) {
                assert_eq!(before, dots, "a block looks the same in every frame");
            }
        }
        self.most_at_once = self.most_at_once.max(whole);
    }

    /// Whether every block came by as `strip` has it.
    fn all_of(&self, strip: &Strip) -> bool {
        let dots = strip.dots();
        let blocks = dots.width / 35;
        self.blocks.len() == blocks
            && (0..blocks).all(|block| {
                let left = block * 35 + 2;
                let number = (0..16).fold(0u16, |n, bit| n << 1 | dots.row(16 + bit)[left] as u16);
                let printed: Vec<bool> = (4..36)
                    .flat_map(|y| dots.row(y)[left + 1..left + 35].to_vec())
                    .collect();
                self.blocks.get(&number) == Some(&printed)
            })
    }
}

#[test]
fn a_game_sees_every_block_of_a_card_pulled_past() {
    let mut gba = reader();
    assert_eq!(gba.hardware(), Hardware { cards: true, ..Hardware::default() });
    let strip = strip();
    gba.insert_card(strip.clone());
    gba.insert_card(strip.clone());
    assert_eq!(gba.cards(), 2);
    let mut seen = Seen::default();
    let mut frames = 0;
    while gba.cards() > 1 {
        gba.run_frame();
        seen.look(&gba);
        frames += 1;
        assert!(frames < 200, "the card stays in");
    }
    assert_eq!(gba.system.iwram()[8..10], [0xA5, 0x3C], "the camera's registers");
    assert_eq!(gba.system.iwram()[12], 0, "the camera acknowledges");
    assert!(seen.all_of(&strip), "{} blocks", seen.blocks.len());
    assert!(seen.frames > 18 && seen.most_at_once >= 2);
    // The second follows, and then nothing does.
    let mut again = Seen { looked: seen.looked, ..Seen::default() };
    while gba.cards() > 0 {
        gba.run_frame();
        again.look(&gba);
    }
    assert!(again.all_of(&strip));
    let frames = again.frames;
    for _ in 0..30 {
        gba.run_frame();
        again.look(&gba);
    }
    assert!(again.frames <= frames + 1);
}

#[test]
fn the_camera_runs_at_about_the_consoles_own_pace() {
    let mut gba = reader();
    for _ in 0..60 {
        gba.run_frame();
    }
    assert!((60..=66).contains(&taken(&gba)), "{}", taken(&gba));
}

#[test]
fn a_state_taken_mid_scan_scans_on_and_leaves_the_cards_in_hand() {
    let mut gba = reader();
    gba.insert_card(strip());
    for _ in 0..30 {
        gba.run_frame();
    }
    let mut state = Vec::new();
    gba.save_state(&mut state);
    let before = taken(&gba);
    gba.load_state(&state).unwrap();
    assert_eq!(gba.cards(), 1);
    let mut other = reader();
    other.load_state(&state).unwrap();
    assert_eq!(other.cards(), 0);
    for gba in [&mut gba, &mut other] {
        for _ in 0..10 {
            gba.run_frame();
        }
        assert!(taken(gba) >= before + 9);
    }
}

#[test]
fn a_card_partly_through_goes_through_again_for_a_state_loaded() {
    let mut gba = reader();
    let mut state = Vec::new();
    gba.save_state(&mut state);
    let strip = strip();
    gba.insert_card(strip.clone());
    // Past the blank card before it, and well into it.
    while taken(&gba) < 45 {
        gba.run_frame();
    }
    gba.load_state(&state).unwrap();
    assert_eq!(gba.cards(), 1);
    let mut seen = Seen { looked: taken(&gba), ..Seen::default() };
    while gba.cards() > 0 {
        gba.run_frame();
        seen.look(&gba);
    }
    assert!(seen.all_of(&strip));
}

#[test]
fn turning_the_scanner_off_keeps_a_strip_that_only_just_came_in() {
    // Frames the game takes before it turns the scanner off, then the strips left of two. One
    // takes 47 frames, and 20 of blank card come before each.
    for (frames, left) in [(10, 2), (30, 2), (60, 1), (75, 1), (100, 1), (130, 0)] {
        let mut reader = Reader::default();
        reader.insert(strip());
        reader.insert(strip());
        let (on, off) = (0x78, 0);
        reader.write(0xE00_FFB0, on, 0);
        for _ in 0..frames {
            for _ in 0..LINES {
                assert!(reader.take_line());
                reader.write(0xE00_FFB1, 0, 0);
            }
        }
        reader.write(0xE00_FFB0, off, 0);
        assert_eq!(reader.cards(), left, "{frames} frames");
    }
}

#[test]
fn a_card_sent_in_parts_reaches_both_copies_of_the_reader() {
    let strip = strip();
    let bytes = strip.to_bytes();
    let run = |own: usize| {
        let mut cable = Cable::new([reader(), reader()]);
        let mut seen = Seen::default();
        for frame in 0..180 {
            assert!(cable.run_frame(own, |player, frame| {
                let part = bytes.chunks(PART).nth(frame as usize).filter(|_| player == 1);
                Some(Input {
                    card: part.map(CardPart::new).unwrap_or_default(),
                    ..Input::default()
                })
            }));
            assert_eq!(cable.gba(0).cards(), 0);
            seen.look(cable.gba(1));
            if frame == 70 {
                assert_eq!(cable.gba(1).cards(), 1);
            }
        }
        assert!(seen.all_of(&strip));
        assert_eq!(cable.overruns(), 0);
        cable.take_checks()
    };
    assert_eq!(run(0)[..2], run(1)[..2]);
}

#[test]
fn a_new_reader_is_calibrated_and_a_save_without_it_gets_it() {
    let mut gba = reader();
    let calibrated = |gba: &Gba| {
        let flash = gba.battery_ram().unwrap();
        let sector = &flash[0xD000..0xE000];
        assert_eq!(&sector[..18], b"Card-E Reader 2001");
        assert_eq!(sector, &flash[0xE000..0xF000]);
        let half = |at: usize| u16::from_le_bytes([sector[at], sector[at + 1]]) as u32;
        let sum: u32 = (0..0x1000).step_by(2).filter(|&at| at != 0x14).map(half).sum();
        assert_eq!(half(0x14) as u16, !(sum + sum / 0x10000) as u16);
        assert_eq!([sector[0x16], sector[0x16 + 2 * 8 + 3]], [0x28, 0x34]);
    };
    calibrated(&gba);
    gba.load_battery_save(&[0xFF; 0x2_0000]).unwrap();
    calibrated(&gba);
    // One with its own keeps it.
    let mut own = gba.battery_ram().unwrap().to_vec();
    own[0xD020] = 0x11;
    gba.load_battery_save(&own).unwrap();
    assert_eq!(gba.battery_ram().unwrap(), &own[..]);
}

#[test]
fn other_games_have_no_scanner() {
    let mut rom = SCAN.to_vec();
    rom.resize(0x80_0000, 0xFF);
    for code in [b"AXVJ", b"PASS"] {
        rom[0xAC..0xB0].copy_from_slice(code);
        let mut gba = Gba::new(rom.clone(), None, 48_000);
        assert!(!gba.hardware().cards);
        gba.insert_card(strip());
        assert_eq!(gba.cards(), 0);
        for _ in 0..5 {
            gba.run_frame();
        }
        assert_eq!(taken(&gba), 0);
    }
}
