use crate::cheat::{self, Cheat, Format, Memory};

#[derive(Default)]
struct Ram {
    bytes: std::collections::HashMap<u32, u8>,
    keys: u16,
}

impl Memory for Ram {
    fn read8(&mut self, address: u32) -> u8 {
        self.bytes.get(&address).copied().unwrap_or(0)
    }
    fn read16(&mut self, address: u32) -> u16 {
        u16::from_le_bytes([self.read8(address), self.read8(address + 1)])
    }
    fn read32(&mut self, address: u32) -> u32 {
        self.read16(address) as u32 | (self.read16(address + 2) as u32) << 16
    }
    fn write8(&mut self, address: u32, value: u8) {
        self.bytes.insert(address, value);
    }
    fn write16(&mut self, address: u32, value: u16) {
        let [a, b] = value.to_le_bytes();
        self.write8(address, a);
        self.write8(address + 1, b);
    }
    fn write32(&mut self, address: u32, value: u32) {
        self.write16(address, value as u16);
        self.write16(address + 2, (value >> 16) as u16);
    }
    fn keys(&self) -> u16 {
        self.keys
    }
}

fn encrypted(format: Format, raw: &[[u32; 2]]) -> String {
    raw.iter()
        .map(|&code| {
            let [a, v] = cheat::encrypt(code, format);
            format!("{a:08X} {v:08X}\n")
        })
        .collect()
}

fn reads(text: &str) -> Cheat {
    Cheat::read(text)
}

fn run(text: &str, ram: &mut Ram) {
    Cheat::read_all(text).iter().for_each(|cheat| cheat.run(ram));
}

#[test]
fn published_action_replay_master_codes_read() {
    // Pokémon Ruby (USA) and Mario Party Advance (USA), as code lists print them.
    for text in [
        "DE00AAFD 2EBD05D0\n530823D9 16558191",
        "C01336CB 10E4D6BB\n4EFC2E69 A3FCFD18",
    ] {
        let reading = reads(text);
        assert_eq!(reading.format(), Some(Format::ActionReplay), "{text}");
        assert_eq!((reading.codes(), reading.bad_lines().len()), (2, 0), "{text}");
    }
}

#[test]
fn published_codebreaker_master_codes_read() {
    for text in [
        "90277FA2 5AE2\n463AE8CA 83DC\n6CB8F948 ADEB",
        "971CEF98 A128\n60E39595 617C\n37FDCD4A CF53",
        "0000E74D 000A\n100014C0 0007",
    ] {
        let reading = reads(text);
        assert_eq!(reading.format(), Some(Format::CodeBreaker), "{text}");
        assert!(reading.bad_lines().is_empty(), "{text}: {reading:?}");
    }
}

#[test]
fn game_shark_codes_write_every_run() {
    let text = encrypted(
        Format::GameShark,
        &[
            [0x0300_0010, 0x7F],
            [0x1200_0020, 0xBEEF],
            [0x2200_0030, 0x1234_5678],
        ],
    );
    let reading = reads(&text);
    assert_eq!(reading.format(), Some(Format::GameShark));
    assert_eq!((reading.codes(), reading.bad_lines().len()), (3, 0));
    let mut ram = Ram::default();
    run(&text, &mut ram);
    assert_eq!(ram.read8(0x0300_0010), 0x7F);
    assert_eq!(ram.read16(0x0200_0020), 0xBEEF);
    assert_eq!(ram.read32(0x0200_0030), 0x1234_5678);
}

#[test]
fn action_replay_tests_skip_what_they_guard() {
    let text = encrypted(
        Format::ActionReplay,
        &[
            // IF [02000000] == 5 (16-bit) THEN next code.
            [0x0A20_0000, 5],
            [0x0220_0010, 0x0000_0042],
            [0x0420_0020, 0xCAFE_F00D],
        ],
    );
    assert!(reads(&text).bad_lines().is_empty());
    let cheats = reads(&text);
    let mut ram = Ram::default();
    cheats.run(&mut ram);
    assert_eq!(ram.read16(0x0200_0010), 0);
    assert_eq!(ram.read32(0x0200_0020), 0xCAFE_F00D);
    ram.write16(0x0200_0000, 5);
    cheats.run(&mut ram);
    assert_eq!(ram.read16(0x0200_0010), 0x42);
}

#[test]
fn action_replay_rom_patches_take_two_lines() {
    let text = encrypted(Format::ActionReplay, &[[0, 0x1800_0100], [0x4770, 0]]);
    assert_eq!(reads(&text).codes(), 1);
    let cheats = reads(&text);
    assert_eq!((&cheats.patches[..], cheats.lines()), (&[(0x200, 0x4770)][..], 2));
}

#[test]
fn codebreaker_codes_run_unencrypted() {
    let text =
        "83000010 1234\n32000020 0056\n73000010 1234\n82000030 0001\n73000010 9999\n82000040 0001";
    let reading = reads(text);
    assert_eq!(
        (reading.format(), reading.bad_lines().len()),
        (Some(Format::CodeBreaker), 0)
    );
    let mut ram = Ram::default();
    run(text, &mut ram);
    assert_eq!(ram.read16(0x0300_0010), 0x1234);
    assert_eq!(ram.read8(0x0200_0020), 0x56);
    assert_eq!(ram.read16(0x0200_0030), 1);
    assert_eq!(ram.read16(0x0200_0040), 0);
}

#[test]
fn a_cheat_keeps_to_one_format() {
    let shark = encrypted(Format::GameShark, &[[0x0300_0010, 0x7F]]);
    let reading = reads(&format!("83000010 1234\n\n{shark}"));
    assert_eq!(reading.format(), Some(Format::CodeBreaker));
    assert_eq!(reading.bad_lines(), [2]);
    // The other's code runs all the same.
    assert_eq!((reading.codes(), reading.lines()), (1, 2));
    let mut ram = Ram::default();
    reading.run(&mut ram);
    assert_eq!(ram.read16(0x0300_0010), 0x127F);
}

#[test]
fn a_blank_line_parts_cheats() {
    let texts = |text| Cheat::read_all(text).iter().map(|cheat| cheat.lines()).collect::<Vec<_>>();
    assert_eq!(texts("\n83000010 1234\n83000012 0001\n \r\n\n83000014 0001\n"), [2, 1]);
    let bad: Vec<_> = Cheat::read_all("82000010 1234\n\n\nbogus\n33000000 0056\nx")
        .iter()
        .map(|cheat| cheat.bad_lines().to_vec())
        .collect();
    assert_eq!(bad, [vec![], vec![3, 5]]);
    assert!(texts("").is_empty() && texts("\n\n").is_empty());
}

#[test]
fn lines_that_are_not_codes_are_bad() {
    assert_eq!(reads("hello\n\n12345678").bad_lines(), [0, 2]);
}

#[test]
fn codes_of_one_device_seldom_read_as_the_other() {
    let mut x = 0x1234_5678u32;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let mut misread = [0, 0];
    for _ in 0..10_000 {
        let address = 0x0200_0000 | random() & 0x3_FFFF;
        let shark = encrypted(Format::GameShark, &[[0x2000_0000 | address, random()]]);
        misread[0] += (reads(&shark).format() != Some(Format::GameShark)) as u32;
        let raw = (address >> 24 & 3) << 20 | address & 0xF_FFFF | 0x0400_0000;
        let replay = encrypted(Format::ActionReplay, &[[raw, random()]]);
        misread[1] += (reads(&replay).format() != Some(Format::ActionReplay)) as u32;
    }
    assert!(misread[0] + misread[1] <= 10, "{misread:?}");
}

#[test]
fn a_game_runs_its_cheats_each_frame_and_patches_its_rom() {
    let mut rom = vec![0u8; 0x400];
    // An ARM loop: b .
    rom[0..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
    let mut gba = crate::Gba::new(rom, None, 48_000);
    gba.set_cheats(&Cheat::read_all("83000010 1234\n"));
    let patch = encrypted(Format::ActionReplay, &[[0, 0x1800_0100], [0xBEEF, 0]]);
    gba.set_cheats(&Cheat::read_all(&format!("83000010 1234\n{patch}")));
    gba.run_frame();
    use crate::cheat::Memory;
    assert_eq!(gba.system.read16(0x0300_0010), 0x1234);
    assert_eq!(gba.system.cart.rom16(0x0800_0200), 0xBEEF);
    let fresh = gba.fresh();
    assert_eq!(fresh.system.cart.rom16(0x0800_0200), 0xBEEF);
    gba.set_cheats(&Cheat::read_all(""));
    assert_eq!(gba.system.cart.rom16(0x0800_0200), 0);
}

#[test]
fn a_patch_over_the_save_chips_name_leaves_the_chip_as_it_is() {
    let mut rom = vec![0u8; 0x400];
    rom[0..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
    rom[0x200..0x206].copy_from_slice(b"SRAM_V");
    let mut gba = crate::Gba::new(rom, None, 48_000);
    gba.set_cheats(&Cheat::read_all(&encrypted(Format::ActionReplay, &[[0, 0x1800_0100], [0xBEEF, 0]])));
    let mut state = Vec::new();
    gba.save_state(&mut state);
    gba.load_state(&state).unwrap();
    assert_eq!(gba.save_kind(), crate::SaveKind::Sram);
    assert_eq!(gba.fresh().save_kind(), crate::SaveKind::Sram);
}

#[test]
fn cheats_on_together_each_run_as_they_do_alone() {
    let master = "DE00AAFD 2EBD05D0\n530823D9 16558191";
    let mut x = 0x9E37_79B9u32;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    for _ in 0..2_000 {
        let address = 0x0200_0000 | random() & 0x3_FFFC;
        let value = random();
        let shark = encrypted(Format::GameShark, &[[0x2000_0000 | address, value]]);
        let mut ram = Ram::default();
        run(&format!("{master}\n\n{shark}"), &mut ram);
        assert_eq!(ram.read32(address), value, "{shark}");
        assert_eq!(ram.bytes.len(), 4, "{shark}");
    }
    let mut ram = Ram::default();
    run("9A3F2C1B 4D5E\n\n82000030 0001", &mut ram);
    assert_eq!(ram.read16(0x0200_0030), 1, "a cheat's key stays in it");
}

#[test]
fn a_skip_counts_codes_however_many_lines_they_take() {
    let text = encrypted(
        Format::ActionReplay,
        &[
            [0x0A20_0000, 5],
            [0, 0x1800_0100],
            [0x4770, 0],
            [0x0220_0010, 0x42],
        ],
    );
    let mut ram = Ram::default();
    run(&text, &mut ram);
    assert_eq!(ram.read16(0x0200_0010), 0x42);
}

#[test]
fn action_replay_ends_the_codes_at_an_empty_line_of_zeros() {
    let text = encrypted(
        Format::ActionReplay,
        &[[0x0220_0010, 0x42], [0, 0], [0x0220_0020, 0x43]],
    );
    let mut ram = Ram::default();
    run(&text, &mut ram);
    assert_eq!(
        (ram.read16(0x0200_0010), ram.read16(0x0200_0020)),
        (0x42, 0)
    );
}

#[test]
fn an_action_replay_fill_stops_at_the_end_of_its_memory() {
    // 16-bit fill of 0xFFFF+1 halfwords from near the end of IWRAM.
    let text = encrypted(Format::ActionReplay, &[[0x0230_7FF0, 0xFFFF_0007]]);
    let mut ram = Ram::default();
    run(&text, &mut ram);
    assert_eq!(ram.bytes.len(), 0x10);
    assert_eq!(ram.read16(0x0300_7FFE), 7);
}

#[test]
fn a_game_shark_code_writes_to_the_addresses_listed_after_it() {
    let text = encrypted(
        Format::GameShark,
        &[
            [0x3000_0004, 0xCAFE_F00D],
            [0x0200_0010, 0x0300_0020],
            [0x0200_0030, 0],
            [0x0300_0040, 0x77],
        ],
    );
    let reading = reads(&text);
    assert_eq!((reading.codes(), reading.bad_lines().len()), (2, 0));
    let mut ram = Ram::default();
    run(&text, &mut ram);
    for address in [0x0200_0010, 0x0300_0020, 0x0200_0030] {
        assert_eq!(ram.read32(address), 0xCAFE_F00D);
    }
    assert_eq!(ram.read8(0x0300_0040), 0x77);
}
