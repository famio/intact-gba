# intact-gba

A Game Boy Advance emulator core in Rust. It has no window, no sound output and no file access:
you give it a ROM and the buttons, and it gives you pictures and sound. The library is all safe Rust,
and depends only on [intact-arm](https://crates.io/crates/intact-arm), its CPU, and
[intact-state](https://crates.io/crates/intact-state).

It is still at 0.1, so the API may change.

## Getting started

```sh
cargo add intact-gba
```

It needs Rust 1.89 or later.

Then load a game, and run it a frame at a time, here with sound at 48000 Hz:

```rust
use intact_gba::{Buttons, Gba, HEIGHT, WIDTH};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut gba = Gba::new(std::fs::read("game.gba")?, None, 48_000); // no BIOS dump
    if let Ok(save) = std::fs::read("game.sav") {
        gba.load_battery_save(&save)?;
    }

    let mut audio = Vec::new();
    for _ in 0..600 { // about 10 seconds
        gba.set_buttons(Buttons { start: true, ..Buttons::default() });
        gba.run_frame();
        show(gba.frame(), (WIDTH, HEIGHT));
        gba.drain_audio(&mut audio);
        play(&audio);
        audio.clear();
    }

    if let Some(save) = gba.battery_save() {
        std::fs::write("game.sav", save)?;
    }
    Ok(())
}

// These two are yours to write, with whatever window and sound library you use.
fn show(_rgba: &[u8], (_width, _height): (usize, usize)) {}
fn play(_stereo: &[f32]) {} // left and right in turn, 48000 of each a second
```

`cargo doc --open` describes the rest of the API.

Build with optimization: a debug build is many times slower. To keep your own program a debug build
and optimize only its dependencies, put this in its `Cargo.toml`:

```toml
[profile.dev.package."*"]
opt-level = 3
debug-assertions = false
```

## What it runs

- **Saves:** SRAM, flash (64 and 128 KiB) and EEPROM (512 bytes and 8 KiB). The chip is found by the
  name of Nintendo's library in the ROM, so a game without one doesn't save.
- **Cartridges with more in them:** the clock, the light sensor of the Boktai games, tilt (Yoshi
  Topsy-Turvy, Koro Koro Puzzle), the gyro and rumble of WarioWare: Twisted!, Drill Dozer's rumble,
  and the Card e-Reader, which takes card files.
- **Accessories:** the link cable between two to four consoles, the Wireless Adapter, starting a
  console without a cartridge from another's (Multiboot), and the Game Boy Player's rumble.
  `cable::Cable` runs the consoles in one program.
- **Also:** save states, cheats for the GameShark, Action Replay v3 and CodeBreaker (`cheat::Cheat`), and pictures in
  up to eight times the resolution, where scaled and rotated backgrounds and objects are finer.

Not Game Boy and Game Boy Color games, for which there is
[intact-gb](https://crates.io/crates/intact-gb); nor the link to a GameCube, the Mobile Adapter, the
Battle Chip Gate or the Play-Yan.

## BIOS

None of Nintendo's code is included, and none is needed. Games call the BIOS for arithmetic,
unpacking, waiting and music, and this crate has its own for all of that. It was written from
documentation and from descriptions of what each call does and how long it takes, by authors who
didn't look at the original's code. Then it was compared with a dump: the calls give the same results,
and take the same time but for the music player and Multiboot, which keep their own. The part that
runs on the emulated CPU is in
[`stand-in`](https://github.com/famio/intact-gba/tree/main/crates/gba/stand-in), with its source.

If you have a dump of your own console's, `Bios::new` takes it.

## Accuracy

It passes every test it is run against:

| Test suite | Result |
|---|---|
| mGBA test suite | All 13 suites, 6998 of 6998 |
| jsmolka's gba-tests | All pass |
| NanoBoyAdvance's hw-test | All pass, but for the archived ones, which their author no longer stands by |
| SingleStepTests' ARM7TDMI | All pass, but for coprocessor 14's, which hardware answers otherwise (in intact-arm) |

The ROMs are not included. To run the tests yourself, some of which build their ROMs with Docker:

```sh
tools/fetch-test-data.sh
cargo test --release -- --include-ignored
```

The tests that compare the BIOS with the console's need a dump at `.test-data/gba_bios.bin`, and are
passed over without one.

## Sources

Written chiefly from [GBATEK](https://problemkaputt.de/gbatek.htm), hardware research and test ROMs;
never from another emulator's source. The source files name the documents each part follows.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.

This project is not affiliated with Nintendo. Game Boy Advance is a trademark of Nintendo.
