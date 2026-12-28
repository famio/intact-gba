//! Runs the test ROMs in .test-data. jsmolka's gba-tests each end in a branch to itself with the
//! failing test's number in r12, or 0 when all pass.

use std::path::PathBuf;

use crate::Gba;

fn load(name: &str) -> Gba {
    load_from(&format!("gba-tests/{name}"))
}

fn load_from(name: &str) -> Gba {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.test-data")
        .join(name);
    let rom = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run tools/fetch-test-data.sh", path.display()));
    Gba::new(rom, None, 48_000)
}

fn run(name: &str) -> u32 {
    let mut gba = load(name);
    for _ in 0..600 {
        gba.run_frame();
        let cpu = &gba.cpu;
        let next = cpu.pipe[0];
        if (cpu.thumb() && next & 0xFFFF == 0xE7FE) || (!cpu.thumb() && next == 0xEAFF_FFFE) {
            return cpu.r[12];
        }
    }
    panic!("{name} never finished; r12 = {}", gba.cpu.r[12]);
}

macro_rules! jsmolka {
    ($($test:ident: $rom:literal,)*) => {$(
        #[test]
        #[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
        fn $test() {
            assert_eq!(run($rom), 0);
        }
    )*};
}

/// It has no code in r12: its picture says "All tests passed".
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn jsmolka_unsafe() {
    let picture = |name| frame_hash(&{
        let mut gba = load(name);
        (0..60).for_each(|_| gba.run_frame());
        gba
    });
    assert_eq!(picture("unsafe/unsafe.gba"), picture("arm/arm.gba"));
}

jsmolka! {
    jsmolka_arm: "arm/arm.gba",
    jsmolka_thumb: "thumb/thumb.gba",
    jsmolka_memory: "memory/memory.gba",
    jsmolka_bios: "bios/bios.gba",
    jsmolka_nes: "nes/nes.gba",
    jsmolka_save_none: "save/none.gba",
    jsmolka_save_sram: "save/sram.gba",
    jsmolka_save_flash64: "save/flash64.gba",
    jsmolka_save_flash128: "save/flash128.gba",
}

/// FNV-1a of the frame after a second, pinned once the picture was checked by eye.
fn picture(name: &str) -> u64 {
    picture_after(name, 60)
}

fn picture_after(name: &str, frames: usize) -> u64 {
    let mut gba = load_from(name);
    for _ in 0..frames {
        gba.run_frame();
    }
    frame_hash(&gba)
}

fn frame_hash(gba: &Gba) -> u64 {
    gba.frame()
        .iter()
        .fold(0xCBF2_9CE4_8422_2325, |hash, &byte| {
            (hash ^ byte as u64).wrapping_mul(0x100_0000_01B3)
        })
}

macro_rules! pictures {
    ($($test:ident: $rom:literal => $hash:literal,)*) => {$(
        #[test]
        #[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
        fn $test() {
            let hash = picture($rom);
            assert_eq!(hash, $hash, "{hash:#x}");
        }
    )*};
}

pictures! {
    jsmolka_ppu_hello: "gba-tests/ppu/hello.gba" => 0x62b76c0e0223a81c,
    jsmolka_ppu_shades: "gba-tests/ppu/shades.gba" => 0x19e7c5af1fb0bf25,
    jsmolka_ppu_stripes: "gba-tests/ppu/stripes.gba" => 0x2f1e64b48356b525,
    // libtonc-examples, built by tools/fetch-test-data.sh.
    tonc_bigmap: "tonc/bigmap.gba" => 0xcfeb88b40488edef,
    tonc_bld_demo: "tonc/bld_demo.gba" => 0xec4c16f8259a62c0,
    tonc_bm_modes: "tonc/bm_modes.gba" => 0x601fdb6518fb3849,
    tonc_brin_demo: "tonc/brin_demo.gba" => 0x7fef14e089078c49,
    tonc_cbb_demo: "tonc/cbb_demo.gba" => 0x9dcee810b34f1854,
    tonc_dma_demo: "tonc/dma_demo.gba" => 0xb0dea4620f207445,
    tonc_first: "tonc/first.gba" => 0x083518f8c7ceea3c,
    tonc_hello: "tonc/hello.gba" => 0xb312f8ef046f7af7,
    tonc_irq_demo: "tonc/irq_demo.gba" => 0xe57fd14376354fd4,
    tonc_key_demo: "tonc/key_demo.gba" => 0xcf6447fc0b20d3b1,
    tonc_m3_demo: "tonc/m3_demo.gba" => 0x3311b26178f5364c,
    tonc_m7_demo: "tonc/m7_demo.gba" => 0x7b735788563ade8d,
    tonc_m7_ex: "tonc/m7_ex.gba" => 0x8784d76e91b3d586,
    tonc_mos_demo: "tonc/mos_demo.gba" => 0x7ac7a3489e43f08d,
    tonc_oacombo: "tonc/oacombo.gba" => 0x970bd9f19490ac45,
    tonc_obj_aff: "tonc/obj_aff.gba" => 0x7bb7b923a4a1176a,
    tonc_obj_demo: "tonc/obj_demo.gba" => 0xc1485870182b314a,
    tonc_octtest: "tonc/octtest.gba" => 0xa58b2fe70470c0f2,
    tonc_pageflip: "tonc/pageflip.gba" => 0x31f10e0098676dc9,
    tonc_prio_demo: "tonc/prio_demo.gba" => 0x707beebcf94c35e,
    tonc_sbb_aff: "tonc/sbb_aff.gba" => 0x5b546e387bbbf9bc,
    tonc_sbb_reg: "tonc/sbb_reg.gba" => 0xeac2c90d2edae64a,
    tonc_second: "tonc/second.gba" => 0x083518f8c7ceea3c,
    tonc_snd1_demo: "tonc/snd1_demo.gba" => 0x0b3bf65b772b856e,
    tonc_swi_demo: "tonc/swi_demo.gba" => 0xf7851abf3c8f6442,
    tonc_swi_vsync: "tonc/swi_vsync.gba" => 0xaa817936d3ee7187,
    tonc_template: "tonc/template.gba" => 0x6a2d739db56c9123,
    tonc_tmr_demo: "tonc/tmr_demo.gba" => 0x2e1c3197704542fd,
    tonc_tte_demo: "tonc/tte_demo.gba" => 0xa97078e0d99bfdab,
    tonc_txt_bm: "tonc/txt_bm.gba" => 0x60f7289eb7a03465,
    tonc_txt_obj: "tonc/txt_obj.gba" => 0xb5620b211e489a2b,
    tonc_txt_se1: "tonc/txt_se1.gba" => 0xaa6573aecd55e6e9,
    tonc_txt_se2: "tonc/txt_se2.gba" => 0x5bba1389ff3983c1,
    tonc_win_demo: "tonc/win_demo.gba" => 0x67d88d37ae107e98,
}

/// NanoBoyAdvance's hw-test, whose ROMs print each check's verdict: the frame after five
/// seconds, pinned with what still fails named.
macro_rules! hw_test {
    ($($test:ident: $rom:literal => $hash:literal,)*) => {$(
        #[test]
        #[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
        fn $test() {
            let hash = picture_after(concat!("hw-test/", $rom), 300);
            assert_eq!(hash, $hash, "{hash:#x}");
        }
    )*};
}

hw_test! {
    hw_test_128kb_boundary: "128kb-boundary.gba" => 0x1d420acaa91c18fd,
    hw_test_burst_into_tears: "burst-into-tears.gba" => 0x4b9fb5f67c447d91,
    hw_test_force_nseq_access: "force-nseq-access.gba" => 0x18f9f91722535569,
    hw_test_latch: "latch.gba" => 0x6d92385ee6c0b479,
    hw_test_start_delay: "start-delay.gba" => 0x0eddb9b75abd0511,
    hw_test_haltcnt: "haltcnt.gba" => 0x3d97f64492376125,
    hw_test_irq_delay: "irq-delay.gba" => 0x3acde4e19e4bc059,
    hw_test_reload: "reload.gba" => 0xf40d8c0a8487ba4d,
    hw_test_start_stop: "start-stop.gba" => 0x4516cf775291d199,
    // Pictures with no verdict, checked against the photos beside the tests: a white line down
    // pixel 129, greens swapped up to pixel 84, and shades starting over at lines 73 and 145.
    hw_test_bgx: "bgx.gba" => 0x5dfc852fc9eb87d5,
    hw_test_greenswap: "greenswap.gba" => 0xeec4119c3d92c174,
    hw_test_bgpd: "bgpd.gba" => 0xda59723ae4b036a5,
    hw_test_vram_mirror: "vram-mirror.gba" => 0x707d7bfd762b4d49,
    // A background and an object turned on for lines 8 and 72 show from 10 and 74, and forced
    // blank turned off for 24 lasts to 25.
    hw_test_dispcnt_latch: "dispcnt-latch.gba" => 0xaf2dfbeee54bfd61,
    // The same as the picture beside the test, pixel for pixel.
    hw_test_sprite_hmosaic: "sprite-hmosaic.gba" => 0xcf423452c3f1e193,
}

/// hw-test status-irq-dma, a menu of tests of when the picture's flags, VCOUNT, interrupts and
/// transfers come: runs the `index`th and gives the results it prints, a line each, once the
/// one that starts with `last` is up.
fn status_irq_dma(index: usize, last: &str) -> Vec<String> {
    let mut gba = load_from("hw-test/status-irq-dma.gba");
    for _ in 0..30 {
        gba.run_frame();
    }
    for _ in 0..index {
        tap(&mut gba, |b| b.down = true);
    }
    tap(&mut gba, |b| b.a = true);
    for _ in 0..8000 {
        gba.run_frame();
        let rows: Vec<String> = (0..20).map(|row| console_row(&gba, row)).collect();
        if rows.iter().any(|row| row.starts_with(last)) {
            return rows.into_iter().filter(|row| !row.is_empty()).collect();
        }
    }
    panic!("{last} never came up");
}
macro_rules! status_irq_dma {
    ($($test:ident: $index:literal => [$($line:literal),*],)*) => {$(
        #[test]
        #[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
        fn $test() {
            let lines = [$($line),*];
            assert_eq!(status_irq_dma($index, lines.last().unwrap()), lines);
        }
    )*};
}

// The console's values, which the test prints with its verdict.
status_irq_dma! {
    hw_test_dispstat: 0 => [
        "HBLANK=0: PASS 144",
        "HBLANK=1: PASS 1151",
        "VMATCH=1: PASS 145",
        "VBLANK=0: PASS 144",
        "VBLANK=1: PASS 144",
        "congratulations!"
    ],
    hw_test_vcount: 1 => ["VCOUNT INC: PASS 144", "congratulations!"],
    hw_test_if: 2 => [
        "HBLANK: PASS 1153",
        "VBLANK: PASS 146",
        "VMATCH: PASS 147",
        "congratulations!"
    ],
    hw_test_dma_times: 3 => [
        "HBLANK DMA: PASS 1137",
        "VBLANK DMA: PASS 1362",
        "VIDEO DMA: PASS 22069"
    ],
}

/// Picks from hw-test ram-access-timing's menus, each a list to go down in by so many.
fn ram_access_timing(menus: &[usize]) -> Gba {
    let path = "/../../.test-data/hw-test/ram-access-timing.gba";
    let path = [env!("CARGO_MANIFEST_DIR"), path].concat();
    let mut rom = std::fs::read(path).expect("run tools/fetch-test-data.sh");
    // It leaves its results in SRAM, which it doesn't say it has.
    rom.resize(rom.len().next_multiple_of(4), 0);
    rom.extend(b"SRAM_V113\0\0\0");
    let mut gba = Gba::new(rom, None, 48_000);
    for _ in 0..30 {
        gba.run_frame();
    }
    for &down in menus {
        for _ in 0..down {
            tap(&mut gba, |b| b.down = true);
        }
        tap(&mut gba, |b| b.a = true);
        for _ in 0..4 {
            gba.run_frame();
        }
    }
    gba
}

/// The cycles of line 1, as fleroviux's hardware notes count them, in which the test finds an
/// access held up. The test has no results from the console with it, so this checks that they
/// come out as the notes have them (see `ppu::fetch`) by the test's own measure.
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn hw_test_ram_access_timing() {
    let dots = |first: usize, cycles: &[usize]| -> Vec<usize> {
        let all = (first..1006).step_by(4);
        all.flat_map(|dot| cycles.iter().map(move |cycle| dot + cycle))
            .filter(|&cycle| cycle < 1006)
            .collect()
    };
    let cases = [
        ("mode 3", vec![2], dots(31, &[3])),
        ("palette", vec![5, 0], dots(46, &[0])),
        ("palette, mode 3", vec![5, 9], vec![]),
        ("three objects' tiles", vec![6, 1], (44..92).step_by(2).collect()),
    ];
    for (name, menus, want) in cases {
        let mut gba = ram_access_timing(&menus);
        // Two frames or so for each of 1232 cycles.
        for _ in 0..2700 {
            gba.run_frame();
        }
        // Its first result is of an access 86 cycles after the H-blank before the line.
        let save = gba.battery_save().unwrap();
        let held = (0..1231).filter(|&i| save[i] == 1);
        let held: Vec<usize> = held.map(|i| i + 1006 + 86).collect();
        let line: Vec<usize> = held.iter().map(|cycle| cycle - 1232).collect();
        assert_eq!(line, want, "{name}");
    }
}

/// Its menu of what turning the backgrounds, forced blank and objects on and off for a line does
/// to the time a transfer to VRAM takes there: 276 cycles with nothing in its way.
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn hw_test_ram_access_after_dispcnt() {
    let shown: Vec<String> = (0..4)
        .map(|index| console_row(&ram_access_timing(&[7, index]), 0))
        .collect();
    // Only the third line has the backgrounds, by the test's comments, and any the objects.
    let backgrounds = "276 276 431 276";
    let blanked = "276 276 428 279";
    let objects = ["527 528 527 276", "528 528 528 530"];
    assert_eq!(shown, [backgrounds, blanked, objects[0], objects[1]]);
}

/// Row `row` of a libgba console's text: a tile map at 0x06002000, a tile a character.
fn console_row(gba: &Gba, row: usize) -> String {
    let vram = &gba.system.ppu.vram;
    let text: String = (0..30)
        .map(|col| {
            let at = 0x2000 + (row * 32 + col) * 2;
            char::from(vram[at])
        })
        .collect();
    text.trim_end().to_string()
}

/// hw-test haltcnt on the BIOS dump, when .test-data has one: the same picture as on the
/// stand-in, every check passed.
#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn hw_test_haltcnt_on_the_bios_dump() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.test-data");
    let Ok(bios) = std::fs::read(root.join("gba_bios.bin")) else {
        eprintln!("no .test-data/gba_bios.bin: haltcnt was not run on the BIOS dump");
        return;
    };
    let rom = std::fs::read(root.join("hw-test/haltcnt.gba")).unwrap();
    let mut gba = Gba::new(rom, crate::Bios::new(&bios), 48_000);
    for _ in 0..300 {
        gba.run_frame();
    }
    let hash = frame_hash(&gba);
    assert_eq!(hash, 0x3d97f64492376125, "{hash:#x}");
}

/// Waits on VBlankIntrWait in a loop, counting the frames, with a handler that acknowledges
/// VBlank and sets the BIOS's flag.
#[test]
fn vblank_intr_wait_returns_once_a_frame() {
    let mut gba = Gba::new(frame_counter(), None, 48_000);
    for _ in 0..10 {
        gba.run_frame();
    }
    // r5, which the BIOS's IntrWait keeps; it uses r4 while it waits.
    let counted = gba.cpu.r[5];
    assert!((9..=10).contains(&counted), "{counted}");
    assert!(gba.system.halted);
}

/// An MSR that sets T switches to Thumb with no refill: the two ARM words already fetched run
/// as their low halfwords, then Thumb code follows, whichever way the CPU is being run.
#[test]
fn an_msr_to_thumb_runs_the_fetched_words_as_thumb() {
    let code: [u32; 6] = [
        0xE10F_0000, // mrs r0, cpsr
        0xE380_0020, // orr r0, r0, #0x20
        0xE121_F000, // msr cpsr_c, r0
        0x2600_2101, // movs r1, #1 (and, never run, movs r6, #0)
        0x2600_2202, // movs r2, #2
        0xE7FE_2303, // movs r3, #3; b .
    ];
    let mut gba = Gba::new(code.iter().flat_map(|w| w.to_le_bytes()).collect(), None, 48_000);
    gba.run_frame();
    let cpu = &gba.cpu;
    assert!(cpu.thumb());
    assert_eq!(cpu.r[1..4], [1, 2, 3]);
}

fn frame_counter() -> Vec<u8> {
    let code: [u32; 23] = [
        0xE3A0_0301, // mov r0, #0x04000000
        0xE28F_1030, // add r1, pc, #0x30  (the handler)
        0xE3A0_2403, // mov r2, #0x03000000
        0xE282_2C7F, // add r2, r2, #0x7F00
        0xE282_20FC, // add r2, r2, #0xFC
        0xE582_1000, // str r1, [r2]
        0xE3A0_1008, // mov r1, #8
        0xE1C0_10B4, // strh r1, [r0, #4]  (DISPSTAT: VBlank IRQ)
        0xE3A0_1001, // mov r1, #1
        0xE280_2C02, // add r2, r0, #0x200
        0xE1C2_10B0, // strh r1, [r2]  (IE: VBlank)
        0xE3A0_5000, // mov r5, #0
        0xEF05_0000, // loop: swi 0x05  (VBlankIntrWait)
        0xE285_5001, // add r5, r5, #1
        0xEAFF_FFFC, // b loop
        0xE3A0_0301, // handler: mov r0, #0x04000000
        0xE280_2C02, // add r2, r0, #0x200
        0xE1D2_10B2, // ldrh r1, [r2, #2]  (IF)
        0xE1C2_10B2, // strh r1, [r2, #2]
        0xE150_30B8, // ldrh r3, [r0, #-8]  (the BIOS's flags at 0x03007FF8)
        0xE183_3001, // orr r3, r3, r1
        0xE140_30B8, // strh r3, [r0, #-8]
        0xE12F_FF1E, // bx lr
    ];
    code.iter().flat_map(|word| word.to_le_bytes()).collect()
}

#[test]
fn a_state_runs_on_as_the_machine_it_was_taken_from() {
    let mut gba = Gba::new(frame_counter(), None, 48_000);
    for _ in 0..5 {
        gba.run_frame();
    }
    let mut state = Vec::new();
    gba.save_state(&mut state);
    let run_on = |gba: &mut Gba| {
        for _ in 0..5 {
            gba.run_frame();
        }
        let mut after = Vec::new();
        gba.save_snapshot(&mut after);
        after
    };
    let expected = run_on(&mut gba);
    let mut other = Gba::new(frame_counter(), None, 48_000);
    other.load_state(&state).unwrap();
    assert_eq!(run_on(&mut other), expected);
    assert_eq!(other.cpu.r[5], gba.cpu.r[5]);

    let mut damaged = state.clone();
    damaged[state.len() / 2] ^= 1;
    assert_eq!(other.load_state(&damaged), Err(crate::StateError::Corrupt));
    let mut another_game = frame_counter();
    another_game.push(0);
    let mut stranger = Gba::new(another_game, None, 48_000);
    assert_eq!(
        stranger.load_state(&state),
        Err(crate::StateError::OtherGame)
    );
}

#[test]
fn a_state_taken_without_the_dump_runs_on_intacts_own_bios_where_one_is_added() {
    let mut gba = Gba::new(frame_counter(), None, 48_000);
    for _ in 0..5 {
        gba.run_frame();
    }
    let mut state = Vec::new();
    gba.save_state(&mut state);
    let dump = [0u8; crate::bios::SIZE];
    let mut dumped = Gba::new(frame_counter(), crate::Bios::new(&dump), 48_000);
    dumped.load_state(&state).unwrap();
    for _ in 0..5 {
        gba.run_frame();
        dumped.run_frame();
    }
    assert_eq!(dumped.cpu.r[5], gba.cpu.r[5]);

    let mut with_dump = Vec::new();
    Gba::new(frame_counter(), crate::Bios::new(&dump), 48_000).save_state(&mut with_dump);
    dumped.load_state(&with_dump).unwrap();
    assert!(dumped.real_bios);
    assert_eq!(
        gba.load_state(&with_dump),
        Err(crate::StateError::Incompatible)
    );
}

/// A state taken just as an H-blank transfer was started, before it takes the bus, loads.
#[test]
fn a_state_taken_while_an_hblank_transfer_waits_loads() {
    use crate::bus::{Access, Bus};
    let mut gba = Gba::new(frame_counter(), None, 48_000);
    gba.run_frame();
    let regs = [
        (0x0400_00D4, 0x0300_0000u32),
        (0x0400_00D8, 0x0300_0100),
        // One word, repeated at every H-blank.
        (0x0400_00DC, 0xA200_0001),
    ];
    for (addr, value) in regs {
        gba.system.write32(addr, value, Access::NONSEQ);
    }
    let mut waited = false;
    for _ in 0..1_000_000 {
        gba.step();
        if gba.system.dma_waiting() && !gba.system.dma_ready() {
            waited = true;
            break;
        }
    }
    assert!(waited, "the transfer never waited to start");
    let mut state = Vec::new();
    gba.save_state(&mut state);
    Gba::new(frame_counter(), None, 48_000).load_state(&state).unwrap();
}

/// Video capture moves its units once a line from line 2 to line 161 and is off from line 162;
/// one set up after line 2 waits for the next frame's.
#[test]
fn video_capture_runs_from_line_2_to_161() {
    use crate::bus::{Access, Bus};
    let mut gba = Gba::new(frame_counter(), None, 48_000);
    gba.run_frame();
    let line = |gba: &mut Gba, vcount: u16| {
        while gba.system.ppu.vcount != vcount {
            gba.step();
        }
        // Past where the line's transfer comes.
        let until = gba.system.now + 100;
        while gba.system.now < until {
            gba.system.idle();
        }
        gba.step();
    };
    line(&mut gba, 50);
    let regs = [
        (0x0400_00D4, 0x0300_0000u32),
        (0x0400_00D8, 0x0200_0000),
        // Two halfwords, repeated at each line.
        (0x0400_00DC, 0xB200_0002),
    ];
    for (addr, value) in regs {
        gba.system.write32(addr, value, Access::NONSEQ);
    }
    let moved = |gba: &Gba| (gba.system.dmas[3].at_destination - 0x0200_0000) / 4;
    let on = |gba: &Gba| gba.system.dmas[3].captures();
    for (vcount, lines, running) in [
        (51, 0, true),
        (162, 0, true),
        (1, 0, true),
        (2, 1, true),
        (3, 2, true),
        (161, 160, true),
        (162, 160, false),
        (2, 160, false),
    ] {
        line(&mut gba, vcount);
        assert_eq!((moved(&gba), on(&gba)), (lines, running), "line {vcount}");
    }
}

/// IF takes an interrupt in two cycles after it is raised: a read before then doesn't show it,
/// and a write doesn't clear it.
#[test]
fn an_interrupt_shows_in_if_two_cycles_on() {
    use crate::bus::{Access, Bus};
    const IF: u32 = 0x0400_0202;
    const TIMER_0: u16 = 1 << 3;
    let raised = || {
        let mut gba = Gba::new(frame_counter(), None, 48_000);
        let system = &mut gba.system;
        system.write16(0x0400_0100, 0xFF00, Access::NONSEQ);
        system.write16(0x0400_0102, 0xC0, Access::NONSEQ);
        while system.irq_flags & TIMER_0 == 0 {
            system.idle();
        }
        gba
    };
    // The access takes a cycle, so the first read is one after the interrupt.
    let mut gba = raised();
    assert_eq!(gba.system.read16(IF, Access::NONSEQ) & TIMER_0, 0);
    assert_eq!(gba.system.read16(IF, Access::NONSEQ) & TIMER_0, TIMER_0);
    let mut gba = raised();
    gba.system.write16(IF, TIMER_0, Access::NONSEQ);
    assert_eq!(gba.system.read16(IF, Access::NONSEQ) & TIMER_0, TIMER_0);
    gba.system.write16(IF, TIMER_0, Access::NONSEQ);
    assert_eq!(gba.system.read16(IF, Access::NONSEQ) & TIMER_0, 0);
}

/// HardReset without a dump starts the game over once the BIOS's start-up would be done, also
/// from a state taken on the way.
#[test]
fn hard_reset_starts_the_game_over() {
    // The test sets r12 at power on, and a reset clears it.
    let code: [u32; 3] = [
        0xE35C_0000, // cmp r12, #0
        0x1F26_0000, // swine 0x26  (HardReset)
        0xEAFF_FFFE, // b .
    ];
    let rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut gba = Gba::new(rom.clone(), None, 48_000);
    gba.system.cart.bootable = true;
    gba.cpu.r[12] = 1;
    for _ in 0..100 {
        gba.run_frame();
    }
    assert!(gba.cpu.r[15] < crate::bios::SIZE as u32);
    let mut state = Vec::new();
    gba.save_state(&mut state);
    let mut gba = Gba::new(rom, None, 48_000);
    gba.system.cart.bootable = true;
    gba.load_state(&state).unwrap();
    for _ in 0..180 {
        gba.run_frame();
    }
    assert_eq!((gba.cpu.r[14], gba.cpu.r[15]), (0x0800_0000, 0x0800_0010));
}

/// The game starts at the same point of a frame whenever HardReset came.
#[test]
fn hard_reset_ends_when_the_bios_does() {
    let ends = (0..24).map(|wait| {
        let code: [u32; 6] = [
            0xE35C_0000,             // cmp r12, #0
            0x0AFF_FFFE,             // beq .
            0xE3A0_0001 + wait * 10, // mov r0, #(wait * 10 + 1)
            0xE250_0001,             // subs r0, r0, #1
            0x1AFF_FFFD,             // bne to the subs
            0xEF26_0000,             // swi 0x26  (HardReset)
        ];
        let rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut gba = Gba::new(rom, None, 48_000);
        gba.system.cart.bootable = true;
        gba.cpu.r[12] = 1;
        while gba.cpu.r[12] != 0 {
            gba.step();
            gba.system.frame_done = false;
        }
        gba.system.since_vblank()
    });
    let ends: Vec<u64> = ends.collect();
    assert!(ends.iter().all(|&end| end == ends[0]), "{ends:?}");
}

/// With a cartridge whose header the BIOS wouldn't take, it waits for a program for good.
#[test]
fn hard_reset_with_a_bad_header_listens() {
    let code: [u32; 3] = [0xE35C_0000, 0x1F26_0000, 0xEAFF_FFFE];
    let rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut gba = Gba::new(rom, None, 48_000);
    gba.cpu.r[12] = 1;
    gba.set_buttons(crate::Buttons { a: true, ..Default::default() });
    for _ in 0..400 {
        gba.run_frame();
    }
    assert!(gba.listening());
}

/// With no cartridge it goes back to waiting for a program.
#[test]
fn hard_reset_without_a_cartridge_listens() {
    use crate::bus::{Access, Bus};
    let mut gba = Gba::new(Vec::new(), None, 48_000);
    gba.system.listener = Default::default();
    gba.system.write32(0x0200_0000, 0xEF26_0000, Access::NONSEQ);
    gba.cpu.set_cpsr(0x1F);
    gba.cpu.r[15] = 0x0200_0000;
    gba.cpu.flush(&mut gba.system);
    assert!(!gba.listening());
    for _ in 0..3 {
        gba.run_frame();
    }
    assert!(gba.listening());
}

const MGBA_SUITES: [&str; 13] = [
    "Memory tests",
    "I/O read tests",
    "Timing tests",
    "Timer count-up tests",
    "Timer IRQ tests",
    "Shifter tests",
    "Carry tests",
    "Multiply long tests",
    "BIOS math tests",
    "DMA tests",
    "SIO register R/W test",
    "SIO timing tests",
    "Misc. edge case tests",
];

/// Picks the mGBA suite's `index`th suite from its menu and reads "passes/total" off its screen.
fn mgba_suite(index: usize) -> ((u32, u32), String) {
    let mut gba = load_from("mgba-suite/suite.gba");
    let mut frames = 0;
    while !text_row(&gba, 1).starts_with("Select suite") {
        assert!(frames < 120, "the suite's menu never came up");
        gba.run_frame();
        frames += 1;
    }
    for _ in 0..index {
        tap(&mut gba, |b| b.down = true);
    }
    assert!(
        text_row(&gba, index + 3).starts_with('>'),
        "the menu's cursor is not on suite {index}"
    );
    tap(&mut gba, |b| b.a = true);
    let name = MGBA_SUITES[index];
    assert!(text_row(&gba, 1).starts_with(name), "{name} was not picked");
    // Read twice running: the score's digits are written one by one, maybe across a frame's end.
    let mut last = None;
    for _ in 0..1200 {
        gba.run_frame();
        let row = text_row(&gba, 1);
        let score = row[21..]
            .trim()
            .split_once('/')
            .map(|(passes, total)| (passes.parse().unwrap(), total.parse().unwrap()));
        if score.is_some() && score == last {
            return (score.unwrap(), failures(&gba));
        }
        last = score;
    }
    panic!("{name} never finished: {:?}", text_row(&gba, 1));
}

/// What the suite logged to SRAM: a line for each failed test, for most suites, under the name of
/// the test group it is in.
fn failures(gba: &Gba) -> String {
    let log = gba.battery_save().unwrap_or_default();
    let text: String = log
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| char::from(b))
        .collect();
    let mut out = Vec::new();
    let mut group = None;
    for line in text.lines() {
        if line.ends_with("FAIL") {
            out.extend(group.take());
            out.push(format!("  {line}"));
        } else if line.contains("test: ") {
            group = Some(line.to_string());
        }
    }
    out.into_iter().take(60).collect::<Vec<_>>().join("\n")
}

/// Row `row` of the suite's text, a tile map at 0x06000800 whose tiles are ASCII from ' '.
fn text_row(gba: &Gba, row: usize) -> String {
    let vram = &gba.system.ppu.vram;
    (0..30)
        .map(|col| {
            let at = 0x800 + (row * 32 + col) * 2;
            let tile = u16::from_le_bytes([vram[at], vram[at + 1]]) & 0x3FF;
            u8::try_from(tile)
                .ok()
                .and_then(|t| t.checked_add(b' '))
                .filter(u8::is_ascii)
                .map_or('?', char::from)
        })
        .collect()
}

/// Holds for two frames, as the suite reads its keys once a frame and acts on the press.
fn tap(gba: &mut Gba, press: impl Fn(&mut crate::Buttons)) {
    let mut held = crate::Buttons::default();
    press(&mut held);
    gba.set_buttons(held);
    gba.run_frame();
    gba.run_frame();
    gba.set_buttons(crate::Buttons::default());
    gba.run_frame();
    gba.run_frame();
}

macro_rules! mgba {
    ($($test:ident: $index:literal => $passes:literal / $total:literal,)*) => {$(
        #[test]
        #[ignore = "needs .test-data; run tools/fetch-test-data.sh (the mGBA suite needs Docker), then cargo test --release -- --ignored"]
        fn $test() {
            let (score, failures) = mgba_suite($index);
            assert_eq!(score, ($passes, $total), "a better score moves the pin\n{failures}");
        }
    )*};
}

// The video suite is left out: it shows pictures and keeps no score.
mgba! {
    mgba_memory: 0 => 1552 / 1552,
    mgba_io_read: 1 => 130 / 130,
    mgba_timing: 2 => 2020 / 2020,
    mgba_timers: 3 => 936 / 936,
    mgba_timer_irq: 4 => 90 / 90,
    mgba_shifter: 5 => 140 / 140,
    mgba_carry: 6 => 93 / 93,
    mgba_multiply_long: 7 => 72 / 72,
    mgba_bios_math: 8 => 615 / 615,
    mgba_dma: 9 => 1244 / 1244,
    mgba_sio_read: 10 => 90 / 90,
    mgba_sio_timing: 11 => 4 / 4,
    mgba_misc_edge: 12 => 12 / 12,
}

/// A console's sound keeps the rate it was made with, after a state is loaded and in a fresh one.
#[test]
fn sound_comes_at_the_rate_asked_for() {
    let mut gba = Gba::new(0xEAFF_FFFEu32.to_le_bytes().to_vec(), None, 44_100);
    let (mut state, mut audio) = (Vec::new(), Vec::new());
    gba.save_state(&mut state);
    let mut fresh = gba.fresh();
    for ratio in [1.0, 0.5] {
        for gba in [&mut gba, &mut fresh] {
            gba.set_resample_ratio(ratio);
            gba.load_state(&state).unwrap();
            // The first ends early: the BIOS starts a game with the picture half drawn.
            gba.run_frame();
            gba.drain_audio(&mut audio);
            audio.clear();
            (0..60).for_each(|_| gba.run_frame());
            gba.drain_audio(&mut audio);
            let want = 2.0 * 44_100.0 * ratio * 60.0 / crate::FRAME_RATE;
            assert!((audio.len() as f64 - want).abs() < 10.0, "{} {want}", audio.len());
        }
    }
}
