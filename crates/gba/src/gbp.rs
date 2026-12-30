//! The Game Boy Player, the GameCube's GBA, for the rumble in a GameCube pad: GBATEK's "GBA
//! Gameboy Player" section.
//!
//! A game finds the Player by showing its logo and reading the buttons: while the logo is up,
//! the Player holds all four directions one frame in three. Having found it, the game sets
//! the serial port to 32-bit normal mode on the Player's clock, and the Player clocks a word
//! about once a frame: first "NINTENDO" and its inverse in halves, back and forth, then a
//! steady 0x30000003 that the game answers with 0x40000026 for the motor on, 0x40000004 off.
//!
//! What GBATEK leaves open is guessed here:
//! - The Player looks at the picture for its logo; there is no copy of it here. So only the games
//!   GBATEK names as using the rumble see the Player, but for the one whose cartridge has a
//!   motor of its own, and they see the directions held from when the game starts (after a BIOS
//!   dump's intro) until they first answer on the port, a button is pressed past the first
//!   `GRACE` frames, or `LOOKING` frames have gone: long enough for the logo at boot, short of
//!   the menus.
//! - When in the frame the Player clocks: here at the start of line 0, every frame the game
//!   has the port ready, the word arriving at once.
//! - What it does with an answer it doesn't expect: starts over from "NI".

use crate::sio;

/// The games GBATEK names, by the first three letters of the game code: Super Mario Advance 4,
/// Mario & Luigi: Superstar Saga, Pokémon Pinball: Ruby & Sapphire, Summon Night Craft Sword
/// Monogatari: Hajimari no Ishi. GBATEK's Drill Dozer is left out, as in a Player it leaves its
/// cartridge's own motor still, which it runs in finer steps than a pad's. So are GBATEK's two
/// Shikakui Atama wo Maruku Suru Advance titles until their codes are known.
const GAMES: [&[u8; 3]; 4] = [b"AX4", b"A88", b"BPP", b"B3C"];

/// Frames from the game's start that the Player may be showing its logo's answer.
const LOOKING: u32 = 300;
/// Frames from the game's start in which a button pressed doesn't end that, a tap while the
/// game boots not being taken for the logo gone.
const GRACE: u32 = 30;

/// What the Player sends in turn, and what the game answers each with, which comes back on the
/// transfer after; the last pair repeats, the game's answer carrying the motor in its low byte.
const SENT: [u32; 13] = [
    0x0000_494E,
    0x0000_494E,
    0xB6B1_494E,
    0xB6B1_544E,
    0xABB1_544E,
    0xABB1_4E45,
    0xB1BA_4E45,
    0xB1BA_4F44,
    0xB0BB_4F44,
    0xB0BB_8002,
    0x1000_0010,
    0x2000_0013,
    0x3000_0003,
];
const ANSWERED: [u32; 12] = [
    0x494E_B6B1,
    0x494E_B6B1,
    0x544E_B6B1,
    0x544E_ABB1,
    0x4E45_ABB1,
    0x4E45_B1BA,
    0x4F44_B1BA,
    0x4F44_B0BB,
    0x8000_B0BB,
    0x1000_0010,
    0x2000_0013,
    0x4000_0000,
];
const MOTOR_ON: u32 = 0x26;
/// Frames without a transfer after which the motor is taken to be off.
const QUIET: u8 = 6;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Player {
    /// Whether the game is one that uses the Player, so the console sits in one.
    pub plugged: bool,
    /// Whether the game has started: the CPU was out of the BIOS at a frame's start.
    started: bool,
    /// Frames since the game started, up to `LOOKING`.
    frames: u32,
    /// Whether the Player is done holding directions: the game answered on the port, so it
    /// found the Player, or a button was pressed, so the logo is gone.
    done: bool,
    /// Which of `SENT` goes next.
    stage: u8,
    rumble: bool,
    /// Frames since the last transfer, up to `QUIET`.
    quiet: u8,
}

crate::state::snapshot!(Player {
    started: bool,
    frames: u32,
    done: bool,
    stage: u8,
    rumble: bool,
    quiet: u8,
} skip { plugged });

impl Player {
    pub fn new(rom: &[u8]) -> Self {
        let plugged = rom.get(0xAC..0xAF).is_some_and(|code| GAMES.iter().any(|g| g[..] == *code));
        Self { plugged, ..Self::default() }
    }

    /// The buttons the game reads, from those held: all four directions one frame in three
    /// while the Player may be looking for its logo.
    pub fn keys(&self, held: u16) -> u16 {
        let looking = self.plugged && self.started && !self.done && self.frames < LOOKING;
        if looking && self.frames % 3 == 2 { held & !0xF0 } else { held }
    }

    /// At the start of each frame, with the buttons held and whether the CPU is in the BIOS.
    pub fn frame(&mut self, held: u16, in_bios: bool) {
        self.quiet = (self.quiet + 1).min(QUIET);
        if self.quiet == QUIET {
            self.rumble = false;
        }
        self.started |= !in_bios;
        if self.started {
            self.frames = (self.frames + 1).min(LOOKING);
            self.done |= self.frames > GRACE && held & 0x3FF != 0x3FF;
        }
    }

    /// Whether the port is set for the Player to clock a word in: normal 32-bit mode on the
    /// other end's clock, started.
    pub fn ready(&self, siocnt: u16, rcnt: u16) -> bool {
        self.plugged
            && sio::mode(siocnt, rcnt) == sio::Mode::Normal32
            && siocnt & 1 == 0
            && siocnt & 0x80 != 0
    }

    /// One transfer: what the game had ready goes out, and what the Player sends comes back.
    pub fn exchange(&mut self, from_game: u32) -> u32 {
        self.done = true;
        self.quiet = 0;
        let mut stage = self.stage as usize;
        if stage > 0 {
            // From the last pair on, the low byte is the motor.
            let steady = stage >= ANSWERED.len();
            let expected = ANSWERED[stage.min(ANSWERED.len()) - 1];
            let mask = if steady { 0xFFFF_FF00 } else { !0 };
            if from_game & mask != expected {
                stage = 0;
                self.rumble = false;
            } else if steady {
                self.rumble = from_game & 0xFF == MOTOR_ON;
            }
        }
        self.stage = (stage + 1).min(SENT.len() - 1) as u8;
        SENT[stage]
    }

    pub fn rumbling(&self) -> bool {
        // A state from when more games sat in a Player may have it on.
        self.plugged && self.rumble
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugged() -> Player {
        let mut rom = vec![0; 0xC0];
        rom[0xAC..0xB0].copy_from_slice(b"AX4J");
        Player::new(&rom)
    }

    #[test]
    fn only_the_listed_games_sit_in_a_player() {
        assert!(plugged().plugged);
        let mut rom = vec![0; 0xC0];
        rom[0xAC..0xB0].copy_from_slice(b"BPEE");
        assert!(!Player::new(&rom).plugged);
        assert!(!Player::new(&[]).plugged);
    }

    #[test]
    fn directions_are_held_one_frame_in_three_until_the_game_answers() {
        let mut player = plugged();
        let mut seen = vec![];
        for _ in 0..6 {
            seen.push(player.keys(0x3FF));
            player.frame(0x3FF, false);
        }
        assert_eq!(seen, [0x3FF, 0x3FF, 0x30F, 0x3FF, 0x3FF, 0x30F]);
        // Buttons held stay held.
        assert_eq!(player.keys(0x3FE), 0x3FE);
        player.frame(0x3FF, false);
        player.frame(0x3FF, false);
        assert_eq!(player.keys(0x3FE), 0x30E);
        player.exchange(0);
        assert_eq!(player.keys(0x3FF), 0x3FF);
    }

    /// Whether the directions are held in any of the next three frames.
    fn holds(player: &mut Player) -> bool {
        (0..3).any(|_| {
            player.frame(0x3FF, false);
            player.keys(0x3FF) != 0x3FF
        })
    }

    #[test]
    fn a_button_pressed_past_the_boot_ends_the_directions() {
        let mut player = plugged();
        player.frame(0x3F7, false);
        assert!(holds(&mut player));
        for _ in 0..GRACE {
            player.frame(0x3FF, false);
        }
        player.frame(0x3F7, false);
        assert!(!holds(&mut player));
    }

    #[test]
    fn the_directions_wait_for_the_bios_to_hand_over() {
        let mut player = plugged();
        for _ in 0..LOOKING + 10 {
            player.frame(0x3F7, true);
            assert_eq!(player.keys(0x3FF), 0x3FF);
        }
        assert!(holds(&mut player));
    }

    #[test]
    fn the_directions_stop_after_the_logo_would_have_gone() {
        let mut player = plugged();
        for _ in 0..LOOKING + 10 {
            player.frame(0x3FF, false);
        }
        assert!((0..3).all(|_| {
            player.frame(0x3FF, false);
            player.keys(0x3FF) == 0x3FF
        }));
    }

    /// GBATEK's table, the game answering each word the way it lists.
    fn handshake(player: &mut Player) {
        let mut game = 0u32;
        let replies = [
            0x494E_B6B1,
            0x494E_B6B1,
            0x544E_B6B1,
            0x544E_ABB1,
            0x4E45_ABB1,
            0x4E45_B1BA,
            0x4F44_B1BA,
            0x4F44_B0BB,
            0x8000_B0BB,
            0x1000_0010,
            0x2000_0013,
            0x4000_0004,
        ];
        let expected = [
            0x0000_494E,
            0x0000_494E,
            0xB6B1_494E,
            0xB6B1_544E,
            0xABB1_544E,
            0xABB1_4E45,
            0xB1BA_4E45,
            0xB1BA_4F44,
            0xB0BB_4F44,
            0xB0BB_8002,
            0x1000_0010,
            0x2000_0013,
        ];
        for (reply, want) in replies.into_iter().zip(expected) {
            assert_eq!(player.exchange(game), want);
            game = reply;
        }
        assert_eq!(player.exchange(game), 0x3000_0003);
    }

    #[test]
    fn the_handshake_runs_as_gbatek_lists_and_the_answers_drive_the_motor() {
        let mut player = plugged();
        handshake(&mut player);
        assert!(!player.rumbling());
        assert_eq!(player.exchange(0x4000_0026), 0x3000_0003);
        assert!(player.rumbling());
        assert_eq!(player.exchange(0x4000_0026), 0x3000_0003);
        assert!(player.rumbling());
        assert_eq!(player.exchange(0x4000_0004), 0x3000_0003);
        assert!(!player.rumbling());
    }

    #[test]
    fn an_unexpected_answer_starts_over() {
        let mut player = plugged();
        handshake(&mut player);
        player.exchange(0x4000_0026);
        assert_eq!(player.exchange(0x1234_5678), 0x0000_494E);
        assert!(!player.rumbling());
        handshake_from_second(&mut player);
    }

    fn handshake_from_second(player: &mut Player) {
        assert_eq!(player.exchange(0x494E_B6B1), 0x0000_494E);
        assert_eq!(player.exchange(0x494E_B6B1), 0xB6B1_494E);
    }

    #[test]
    fn the_motor_stops_when_the_game_stops_sending() {
        let mut player = plugged();
        handshake(&mut player);
        player.exchange(0x4000_0026);
        for _ in 0..QUIET - 1 {
            player.frame(0x3FF, false);
        }
        assert!(player.rumbling());
        player.frame(0x3FF, false);
        assert!(!player.rumbling());
    }

    fn word(gba: &crate::Gba, at: usize) -> u32 {
        u32::from_le_bytes(gba.system.iwram()[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_game_finds_the_player_and_runs_its_motor() {
        use crate::{Buttons, Gba};
        let rom = include_bytes!("cable-test/gbp.bin").to_vec();
        let mut gba = Gba::new(rom.clone(), None, 48_000);
        for _ in 0..30 {
            gba.run_frame();
        }
        let found = word(&gba, 0);
        assert!((1..=4).contains(&found), "found in frame {found}");
        let words = word(&gba, 4);
        assert!(words >= 20, "{words} words");
        assert_eq!(word(&gba, 8), 0x3000_0003);
        assert!(!gba.rumbling());

        gba.set_buttons(Buttons { a: true, ..Buttons::default() });
        for _ in 0..3 {
            gba.run_frame();
        }
        assert!(gba.rumbling());
        // A state carries where the handshake is.
        let mut state = vec![];
        gba.save_snapshot(&mut state);
        let mut copy = Gba::new(rom, None, 48_000);
        copy.load_snapshot(&state).unwrap();
        assert!(copy.rumbling());

        gba.set_buttons(Buttons::default());
        for _ in 0..3 {
            gba.run_frame();
        }
        assert!(!gba.rumbling());
        assert_eq!(word(&gba, 8), 0x3000_0003);
    }

    #[test]
    fn a_motor_left_on_by_a_state_is_off_out_of_a_player() {
        let mut player = plugged();
        player.rumble = true;
        assert!(player.rumbling());
        player.plugged = false;
        assert!(!player.rumbling());
    }

    #[test]
    fn a_game_not_listed_never_sees_the_directions() {
        let mut rom = include_bytes!("cable-test/gbp.bin").to_vec();
        rom[0xAC..0xB0].copy_from_slice(b"BPEE");
        let mut gba = crate::Gba::new(rom, None, 48_000);
        for _ in 0..30 {
            gba.run_frame();
        }
        assert_eq!(word(&gba, 0), 0);
        assert!(!gba.rumbling());
    }
}
