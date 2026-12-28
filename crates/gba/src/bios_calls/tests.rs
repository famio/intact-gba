//! Each call against examples worked out by hand or by a plain packer here, with everything in
//! IWRAM, where an access takes a cycle, for the times to add up to the console's.

use super::*;
use crate::bios::THUMB_RETURN;

const IN: u32 = 0x0300_0000;
const OUT: u32 = 0x0300_4000;
const INFO: u32 = 0x0300_3000;

fn system() -> System {
    let cart = crate::cart::Cart::new(vec![0; 0x200].into());
    System::new(cart, crate::bios::image())
}

/// What a call left: r0, r1 and r3, the cycles it took, and the memory.
struct Done {
    r: [u32; 3],
    cycles: u64,
    system: System,
}

impl Done {
    fn out(&self, len: usize) -> &[u8] {
        &self.system.iwram()[0x4000..0x4000 + len]
    }
}

/// Does a call with `memory` set, once in one go, and once stopped after every step with its job
/// put on the stack and taken back: both must come to the same.
fn call(number: u32, r: [u32; 4], memory: &[(u32, &[u8])]) -> Done {
    let run = |stopping: bool| {
        let mut system = system();
        for &(at, bytes) in memory {
            for (i, &byte) in bytes.iter().enumerate() {
                system.write8(at + i as u32, byte, Access::NONSEQ);
            }
        }
        let start = system.now;
        let mut job = Job::new(number, r, 0x0300_7F00).unwrap();
        let mut stops = 0;
        let r = loop {
            let until = if stopping { 0 } else { u64::MAX };
            if let Some(r) = job.run_to(&mut system, false, until) {
                break r;
            }
            stops += 1;
            job = Job::from_words(job.to_words()).unwrap();
        };
        let done = Done { r, cycles: system.now - start, system };
        (done, stops)
    };
    let (whole, never) = run(false);
    let (stopped, _) = run(true);
    assert_eq!(never, 0);
    assert_eq!((stopped.r, stopped.cycles), (whole.r, whole.cycles), "call {number:#x} stopped");
    assert!(stopped.system.iwram() == whole.system.iwram(), "call {number:#x} stopped");
    assert!(stopped.system.ewram() == whole.system.ewram(), "call {number:#x} stopped");
    whole
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, most: u32) -> u32 {
        (self.next() >> 4) % most
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn header(kind: u8, size: usize) -> Vec<u8> {
    vec![kind, size as u8, (size >> 8) as u8, (size >> 16) as u8]
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}

#[test]
fn sqrt_and_the_checksum_take_their_time() {
    let done = call(0x08, [0x4000_0000, 7, 0, 0], &[]);
    let want = maths::sqrt(0x4000_0000);
    assert_eq!((done.r, done.cycles), (want.r, want.cycles));
    let done = call(0x0D, [0; 4], &[]);
    assert_eq!((done.r, done.cycles), ([0xBAAE_187F, 1, 0x4000], 40_963));
}

#[test]
fn cpu_set_moves_words() {
    let data = Random(1).bytes(40);
    let done = call(0x0B, [IN, OUT, 9 | 1 << 26, 5], &[(IN, &data)]);
    assert_eq!(done.out(40)[..36], data[..36]);
    assert_eq!(done.out(40)[36..], [0; 4]);
    assert_eq!(done.r, [IN + 36, OUT + 36, THUMB_RETURN]);
    assert_eq!(done.cycles, 35 + 9 * (8 + 2) + 12);

    let done = call(0x0B, [IN, OUT, 9 | 1 << 24 | 1 << 26, 5], &[(IN, &data)]);
    assert_eq!(done.out(36), data[..4].repeat(9));
    assert_eq!(done.r, [IN + 4, OUT + 36, THUMB_RETURN]);
    assert_eq!(done.cycles, 35 + 1 + 9 * (6 + 1) + 12);
}

#[test]
fn cpu_set_moves_halfwords() {
    let data = Random(2).bytes(20);
    let done = call(0x0B, [IN, OUT, 9, 5], &[(IN, &data)]);
    assert_eq!(done.out(20)[..18], data[..18]);
    assert_eq!(done.out(20)[18..], [0; 2]);
    assert_eq!(done.r, [IN, OUT, THUMB_RETURN]);
    assert_eq!(done.cycles, 37 + 9 * (9 + 2) + 12);

    let done = call(0x0B, [IN, OUT, 9 | 1 << 24, 5], &[(IN, &data)]);
    assert_eq!(done.out(18), data[..2].repeat(9));
    assert_eq!(done.r, [IN, OUT, THUMB_RETURN]);
    assert_eq!(done.cycles, 37 + 1 + 9 * (7 + 1) + 12);

    // From an odd address LDRH has the halfword's high byte low, and nothing above it.
    let done = call(0x0B, [IN + 1, OUT, 2, 5], &[(IN, &[1, 2, 3, 4])]);
    assert_eq!(done.out(4), [2, 0, 4, 0]);
}

#[test]
fn the_copies_do_nothing_with_nothing_to_do_or_from_the_bios() {
    for (number, r3, empty) in [(0x0B, THUMB_RETURN, 35), (0x0C, 5, 37)] {
        let done = call(number, [IN, OUT, 0, 5], &[]);
        assert_eq!((done.r, done.cycles), ([IN, OUT, r3], empty));
        // From the BIOS, from just below EWRAM, and with the end in the BIOS again.
        for from in [0, 0x01FF_FFF0, 0xFFFF_FFF0] {
            let done = call(number, [from, OUT, 8, 5], &[]);
            assert_eq!((done.r, done.cycles), ([from, OUT, r3], empty + 2));
        }
    }
}

#[test]
fn cpu_fast_set_moves_blocks() {
    let data = Random(3).bytes(96);
    // 9 words are two blocks.
    let done = call(0x0C, [IN, OUT, 9, 5], &[(IN, &data)]);
    assert_eq!(done.out(96)[..64], data[..64]);
    assert_eq!(done.out(96)[64..], [0; 32]);
    assert_eq!(done.r, [IN + 64, OUT + 64, words(&data)[9]]);
    assert_eq!(done.cycles, 29 + 2 * (7 + 16) + 17);

    // The value of a fill from an unaligned address is turned.
    let done = call(0x0C, [IN + 1, OUT, 9 | 1 << 24, 5], &[(IN, &[1, 2, 3, 4])]);
    assert_eq!(done.out(64), [2, 3, 4, 1].repeat(16));
    assert_eq!(done.r, [IN + 1, OUT + 64, 0x0104_0302]);
    assert_eq!(done.cycles, 36 + 1 + 2 * (5 + 8) + 19);
}

#[test]
fn copies_work_with_what_they_have_written() {
    // Word by word, a copy a word on fills; by eight, only the first block's words are old ones.
    let data: Vec<u8> = (1..=64).collect();
    let done = call(0x0B, [OUT, OUT + 4, 8 | 1 << 26, 0], &[(OUT, &data)]);
    assert_eq!(done.out(36), data[..4].repeat(9));
    let done = call(0x0C, [OUT, OUT + 4, 8, 0], &[(OUT, &data)]);
    assert_eq!(done.out(36)[4..], data[..32]);
}

/// A made-up LZ77 stream, what it unpacks to and its own cycles and accesses for each kind.
fn lz77_stream(random: &mut Random, size: usize, pairs: bool) -> (Vec<u8>, Vec<u8>, u64) {
    let (mut packed, mut out) = (header(0x10, size), Vec::new());
    let mut cycles = if pairs { 28 } else { 22 } + 1;
    let mut stored = 0;
    while out.len() < size {
        cycles += 5 + 1;
        let flags_at = packed.len();
        packed.push(0);
        for token in 0..8 {
            if out.len() > 2 && random.below(2) == 0 {
                let n = 3 + random.below(16) as usize;
                let nearest = if pairs { 2 } else { 1 };
                let back = nearest + random.below((out.len() + 1 - nearest) as u32) as usize;
                packed[flags_at] |= 0x80 >> token;
                packed.push(((n - 3) << 4 | (back - 1) >> 8) as u8);
                packed.push((back - 1) as u8);
                for _ in 0..n {
                    out.push(out[out.len() - back]);
                }
                cycles += 3 + if pairs { 25 + 22 * n as u64 } else { 22 + 8 * n as u64 };
            } else {
                let byte = random.next() as u8;
                packed.push(byte);
                out.push(byte);
                cycles += 1 + if pairs { 20 } else { 16 };
            }
            let now = if pairs { out.len() / 2 } else { out.len() };
            cycles += (now - stored) as u64;
            stored = now;
            if out.len() >= size {
                cycles += 1;
                break;
            }
            cycles += if token == 7 { 4 } else { 0 };
        }
    }
    cycles += if pairs { 4 + 13 } else { 4 + 9 };
    (packed, out, cycles)
}

#[test]
fn lz77_unpacks_what_was_packed() {
    let mut random = Random(4);
    for round in 0..40 {
        for pairs in [false, true] {
            let size = 1 + random.below(600) as usize;
            let (packed, out, cycles) = lz77_stream(&mut random, size, pairs);
            // The size may be passed by a copy, and a last byte of an odd number isn't stored.
            let kept = if pairs { out.len() & !1 } else { out.len() };
            let number = if pairs { 0x12 } else { 0x11 };
            let done = call(number, [IN, OUT, 0, 0], &[(IN, &packed)]);
            assert_eq!(done.out(kept), &out[..kept], "round {round}, pairs: {pairs}");
            assert_eq!(done.cycles, cycles, "round {round}, pairs: {pairs}");
            let pending = if pairs && out.len() > kept { out[kept] as u32 } else { 0 };
            assert_eq!(done.r, [IN + packed.len() as u32, OUT + kept as u32, pending]);
            assert_eq!(done.out(kept + 1)[kept], 0);
        }
    }
}

#[test]
fn lz77_leaves_r3_without_a_copy() {
    let packed = [0x10, 2, 0, 0, 0, 7, 8];
    let done = call(0x11, [IN, OUT, 0, 0x55], &[(IN, &packed)]);
    assert_eq!((done.out(2), done.r[2]), (&[7, 8][..], 0x55));
}

#[test]
fn lz77_in_pairs_doesnt_see_the_byte_it_holds() {
    // 1, 2, 3, then three from one back: the first is 3's, still held, so from what was there.
    let packed = [0x10, 6, 0, 0, 0x10, 1, 2, 3, 0x00, 0x00];
    let done = call(0x12, [IN, OUT, 0, 0], &[(IN, &packed), (OUT, &[9, 9, 0xAA, 9, 9, 9])]);
    // Then 0xAA, just stored, and again what is held, at the start of the next pair.
    assert_eq!(done.out(6), [1, 2, 3, 0xAA, 0xAA, 9]);
}

#[test]
fn lz77_in_pairs_to_an_odd_address() {
    // 1, 2, 3, 4, then three from 2 back, which are at places -2, -1 and -2 again from the pair
    // being made: from the halfword at OUT + 2, its high byte and then nothing; and once that
    // pair is stored, from the next.
    let packed = [0x10, 8, 0, 0, 0x08, 1, 2, 3, 4, 0x00, 0x01, 5];
    let done = call(0x12, [IN, OUT + 1, 0, 0], &[(IN, &packed)]);
    assert_eq!(done.out(8), [1, 2, 3, 4, 4, 0, 0, 5]);
    assert_eq!(done.r, [IN + 12, OUT + 9, 0]);
}

#[test]
fn run_length_unpacks_what_was_packed() {
    let mut random = Random(5);
    for round in 0..40 {
        for pairs in [false, true] {
            let size = 1 + random.below(600) as usize;
            let (mut packed, mut out) = (header(0x30, size), Vec::new());
            let mut cycles = if pairs { 32 } else { 29 } + 1;
            while out.len() < size {
                if random.below(2) == 0 {
                    let n = 3 + random.below(128);
                    let byte = random.next() as u8;
                    packed.extend([0x80 | (n - 3) as u8, byte]);
                    out.extend(vec![byte; n as usize]);
                    cycles += 2 + if pairs { 26 + 15 * n } else { 16 + 6 * n } as u64 + 1;
                } else {
                    let bytes = {
                        let n = 1 + random.below(128) as usize;
                        random.bytes(n)
                    };
                    let n = bytes.len() as u64;
                    packed.push(n as u8 - 1);
                    packed.extend(&bytes);
                    out.extend(&bytes);
                    cycles += 1 + n + if pairs { 19 + 15 * n } else { 11 + 9 * n } + 1;
                }
            }
            let kept = if pairs { out.len() & !1 } else { out.len() };
            // A byte stored is an access; two in a halfword are one, and a cycle more.
            cycles += kept as u64;
            cycles += if pairs { 4 + 13 } else { 4 + 12 };
            let number = if pairs { 0x15 } else { 0x14 };
            let done = call(number, [IN, OUT, 0, 0], &[(IN, &packed)]);
            assert_eq!(done.out(kept), &out[..kept], "round {round}, pairs: {pairs}");
            assert_eq!(done.cycles, cycles, "round {round}, pairs: {pairs}");
            assert_eq!(done.r, [IN + packed.len() as u32, OUT + kept as u32, THUMB_RETURN]);
        }
    }
}

#[test]
fn the_filters_add_up_differences() {
    let mut random = Random(6);
    for size in [1usize, 2, 7, 64, 301] {
        let plain = random.bytes(size);
        let mut packed = header(0x81, size);
        let last = [0].into_iter().chain(plain.iter().copied());
        packed.extend(plain.iter().zip(last).map(|(b, a)| b.wrapping_sub(a)));
        let n = size as u64;

        let done = call(0x16, [IN, OUT, 0, 0], &[(IN, &packed)]);
        assert_eq!(done.out(size), plain);
        assert_eq!(done.r, [IN + 4 + size as u32, OUT + size as u32, THUMB_RETURN]);
        assert_eq!(done.cycles, 25 + 5 + 11 * (n - 1) + 4 + 9 + 1 + 2 * n);

        let done = call(0x17, [IN, OUT, 0, 0], &[(IN, &packed)]);
        let kept = size & !1;
        assert_eq!(done.out(kept), &plain[..kept]);
        assert_eq!(done.r, [IN + 4 + size as u32, OUT + kept as u32, THUMB_RETURN]);
        let stores = n / 2;
        assert_eq!(done.cycles, 34 + 16 * (n - 1) + 4 * stores + 4 + 12 + 1 + n + stores);
    }
    let plain = [1000u16, 900, 65000, 3];
    let mut packed = header(0x82, 8);
    let mut last = 0u16;
    for half in plain {
        packed.extend(half.wrapping_sub(last).to_le_bytes());
        last = half;
    }
    let done = call(0x18, [IN, OUT, 0, 0], &[(IN, &packed)]);
    let bytes: Vec<u8> = plain.iter().flat_map(|h| h.to_le_bytes()).collect();
    assert_eq!(done.out(8), bytes);
    // The last difference, not the last value.
    assert_eq!(done.r, [IN + 12, OUT + 8, 3u16.wrapping_sub(65000) as u32]);
    let one = call(0x18, [IN, OUT, 0, 0], &[(IN, &[0x82, 2, 0, 0, 7, 0])]);
    assert_eq!(one.r, [IN + 6, OUT + 2, THUMB_RETURN]);
    // From an odd address the header still comes whole, but each halfword as LDRH turns it.
    let odd = [0x82, 4, 0, 0, 0, 0x11, 0x22, 0x33, 0x44];
    let done_odd = call(0x18, [IN + 1, OUT, 0, 0], &[(IN, &odd)]);
    assert_eq!(done_odd.out(4), [0x11, 0, 0x44, 0]);
    assert_eq!(done_odd.r, [IN + 9, OUT + 4, 0x2200_0033]);
    assert_eq!(done.cycles, 25 + 5 + 11 * 3 + 4 + 9 + 1 + 2 * 4);
}

#[test]
fn the_unpackers_do_nothing_with_nothing_to_do_or_from_the_bios() {
    for (number, r3, empty, refused) in [
        (0x11, 5, 22 + 9, 24 + 9),
        (0x12, 0, 28 + 13, 30 + 13),
        (0x14, THUMB_RETURN, 29 + 12, 31 + 12),
        (0x15, THUMB_RETURN, 31 + 13, 33 + 13),
        (0x16, THUMB_RETURN, 25 + 9, 27 + 9),
        (0x17, THUMB_RETURN, 29 + 12, 31 + 12),
        (0x18, THUMB_RETURN, 25 + 9, 27 + 9),
    ] {
        let done = call(number, [IN, OUT, 0, 5], &[(IN, &[0x10, 0, 0, 0])]);
        assert_eq!((done.r, done.cycles), ([IN + 4, OUT, r3], empty + 1), "{number:#x}");
        // The BIOS's words read back as what it has last fetched, which has a size: 0xE129F000 is
        // left there when the game starts.
        let mut system = system();
        system.leave_bios(0xE129_F000);
        let mut job = Job::new(number, [0x100, OUT, 0, 5], 0).unwrap();
        let start = system.now;
        let r = job.run(&mut system, false).unwrap();
        assert_eq!((r, system.now - start), ([0x104, OUT, r3], refused + 1), "{number:#x}");
    }
    let info = [0, 0, 1, 4, 0, 0, 0, 0];
    let done = call(0x10, [IN, OUT, INFO, 5], &[(INFO, &info)]);
    assert_eq!((done.r, done.cycles), ([IN, OUT, 5], 27 + 15 + 1));
    let info = [1, 0, 1, 4, 0, 0, 0, 0];
    let done = call(0x10, [0, OUT, INFO, 5], &[(INFO, &info)]);
    assert_eq!((done.r, done.cycles), ([0, OUT, 5], 29 + 15 + 1));
    let done = call(0x13, [0, OUT, 0, 5], &[]);
    assert_eq!((done.r, done.cycles), ([0, OUT, 5], 27 + 15));
}

#[test]
fn bit_unpack_widens_a_font() {
    // One bit to four, 1 becoming 1 + 2.
    let info = [2, 0, 1, 4, 2, 0, 0, 0];
    let done = call(0x10, [IN, OUT, INFO, 0], &[(IN, &[0b1000_0101, 0xFF]), (INFO, &info)]);
    assert_eq!(words(done.out(8)), [0x3000_0303, 0x3333_3333]);
    assert_eq!(done.r, [IN + 2, OUT + 8, 0]);
    // 5 units of 0 and 11 others; the info takes 5 reads.
    let own = 43 + 2 * 8 + 5 * 22 + 11 * 24 + 2 + 2 * 4 + 19;
    assert_eq!(done.cycles, own + 5 + 2 + 2);

    // With the top bit, 0 is added to as well. A word that isn't full isn't stored.
    let info = [1, 0, 2, 8, 0x10, 0, 0, 0x80];
    let done = call(0x10, [IN, OUT, INFO, 0], &[(IN, &[0b1110_0100]), (INFO, &info)]);
    assert_eq!(done.out(4), [0x10, 0x11, 0x12, 0x13]);
    assert_eq!(done.cycles, 43 + 8 + 4 * 24 + 1 + 4 + 19 + 5 + 1 + 1);
    let info = [1, 0, 4, 8, 0, 0, 0, 0];
    let done = call(0x10, [IN, OUT, INFO, 0], &[(IN, &[0x21]), (INFO, &info)]);
    assert_eq!((done.out(4), done.r), (&[0; 4][..], [IN + 1, OUT, 16]));
}

#[test]
fn huffman_unpacks_gbateks_example() {
    // f is 0, H 10 and u 11.
    let packed = [0x28, 4, 0, 0, 3, 0x80, b'f', 0xC0, b'H', b'u', 0, 0, 0, 0, 0, 0b1011_0000];
    let done = call(0x13, [IN, OUT, 0, 0], &[(IN, &packed)]);
    assert_eq!(done.out(8), b"Huff\0\0\0\0");
    assert_eq!(done.r, [IN + 16, OUT + 4, u32::from_le_bytes(*b"Huff")]);
    // Two branches and four leaves, with two reads a bit and one a leaf.
    let own = 44 + 5 + 2 * 25 + 4 * 39 + 1 + 19;
    assert_eq!(done.cycles, own + 3 + 1 + 6 * 2 + 4 + 1);
}

#[test]
fn huffman_unpacks_nibbles_over_many_words() {
    // Two values, 0 for 0xA and 1 for 0x5: a bit a nibble, 8 bytes in 16 bits, so 80 in 160.
    let data = Random(7).bytes(20);
    let mut packed = header(0x24, 80);
    packed.extend([1, 0xC0, 0xA, 0x5]);
    packed.extend(&data);
    let nibbles: Vec<u8> = words(&data)
        .iter()
        .flat_map(|word| (0..32).rev().map(move |bit| if word >> bit & 1 == 0 { 0xA } else { 5 }))
        .collect();
    let want: Vec<u8> = nibbles.chunks(2).map(|pair| pair[0] | pair[1] << 4).collect();
    let done = call(0x13, [IN, OUT, 0, 0], &[(IN, &packed)]);
    assert_eq!(done.out(80), want);
    assert_eq!(done.r[..2], [IN + 28, OUT + 80]);
    // After each word of bits 4, but after the last 1.
    let own = 44 + 5 * 5 + 160 * 39 + 4 * 4 + 1 + 19;
    assert_eq!(done.cycles, own + 3 + 5 + 160 * 3 + 20);
}

fn halves(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|&v| (v as i16).to_le_bytes()).collect()
}

/// GBATEK's parameters for an angle in 256 steps, the sine cut off at 14 bits.
fn matrix(step: u32, sx: i32, sy: i32) -> [i32; 4] {
    let turn = step as f64 * std::f64::consts::TAU / 256.0;
    // The quarters' cosines, which floating point has as nearly 0, are cut to it all the same.
    let (sin, cos) = ((turn.sin() * 16384.0) as i32, (turn.cos() * 16384.0) as i32);
    [cos * sx >> 14, -(sin * sx >> 14), sin * sy >> 14, cos * sy >> 14]
}

#[test]
fn obj_affine_set_turns_and_scales() {
    let mut entries = Vec::new();
    let mut want = Vec::new();
    for step in 0..256u32 {
        let (sx, sy) = (0x100 + step as i32, -0x80);
        entries.extend(halves(&[sx, sy, (step << 8 | 0x7F) as i32, 0]));
        want.extend(matrix(step, sx, sy));
    }
    let done = call(0x0F, [IN, OUT, 256, 2], &[(IN, &entries)]);
    assert_eq!(done.out(2048), halves(&want));
    assert_eq!(done.r, [IN + 2048, OUT + 2048, 2]);
    // The scales are two bytes long, and one.
    assert_eq!(done.cycles, 5 + 256 * (37 + 2 * 2 + 2 + 7) + 13);

    // A stride of 8 is OAM's.
    let done = call(0x0F, [IN, OUT, 1, 8], &[(IN, &halves(&[0x100, 0x200, 0x4000]))]);
    let mut oam = vec![0; 32];
    for (at, value) in [(0, 0), (8, -0x100), (16, 0x200), (24, 0)] {
        oam[at..at + 2].copy_from_slice(&(value as i16).to_le_bytes());
    }
    assert_eq!(done.out(32), oam);
    assert_eq!(done.r, [IN + 8, OUT + 32, 8]);
}

#[test]
fn bg_affine_set_finds_the_corner() {
    let entry = |step: u32| {
        let mut entry = Vec::new();
        entry.extend(0x1_2345i32.to_le_bytes());
        entry.extend((-0x5432i32).to_le_bytes());
        entry.extend(halves(&[120, 80, 0x180, 0x90, (step << 8) as i32, 0]));
        entry
    };
    let entries: Vec<u8> = (0..3).flat_map(|i| entry(i * 77)).collect();
    let done = call(0x0E, [IN, OUT, 3, 0], &[(IN, &entries)]);
    let mut last = 0;
    for (i, out) in done.out(48).chunks(16).enumerate() {
        let [a, b, c, d] = matrix(i as u32 * 77, 0x180, 0x90);
        assert_eq!(out[..8], halves(&[a, b, c, d]));
        let corner = [0x1_2345 - a * 120 - b * 80, -0x5432 - c * 120 - d * 80];
        assert_eq!(words(&out[8..]), corner.map(|x| x as u32));
        last = a as u32;
    }
    assert_eq!(done.r, [IN + 60, OUT + 48, last]);
    // The first scale is two bytes long, the others and the centre's halves one.
    let each = 56 + 4 + 2 + 2 + 1 + 1;
    assert_eq!(done.cycles, 9 + 3 * (each + 6 + 6) + 17);
    for count in [0, u32::MAX] {
        let done = call(0x0E, [IN, OUT, count, 3], &[]);
        assert_eq!((done.r, done.cycles), ([IN, OUT, 3], 9 + 17));
    }
}

#[test]
fn sound_bias_goes_up_and_down() {
    const SOUNDBIAS: u32 = 0x0400_0088;
    let mut system = system();
    let mut go = |up: u32| {
        let start = system.now;
        let r = Job::new(0x19, [up, 0, 0, 0], 0).unwrap().run(&mut system, false).unwrap();
        (r, system.now - start, system.read16(SOUNDBIAS, Access::NONSEQ))
    };
    go(0);
    let (r, cycles, bias) = go(1);
    assert_eq!((r, bias), ([1, 0x200, SOUNDBIAS], 0x200));
    assert_eq!(cycles, 256 * (60 + 2) + 22 + 1);
    let (r, cycles, bias) = go(0);
    assert_eq!((r, bias), ([0, 0, SOUNDBIAS], 0));
    assert_eq!(cycles, 256 * (59 + 2) + 24 + 1);
}

#[test]
fn midi_key_to_freq_plays_the_scale() {
    let mut wave = vec![0; 4];
    wave.extend((22_050u32 * 1024).to_le_bytes());
    let play = |key: u32, fine: u32| call(0x1F, [IN, key, fine, 0], &[(IN, &wave)]);
    // The wave's own rate is key 60's, 10 bits up.
    let done = play(60, 0);
    assert_eq!(done.r, [22_050, 1 << 22, THUMB_RETURN]);
    // 0 is a byte long, and 1 << 22 three.
    assert_eq!(done.cycles, 87 + 1 + 3 + 1);
    for key in 0..=178u32 {
        for fine in [0, 0x80] {
            let real = 22_050.0 * 2f64.powf((key as f64 - 60.0) / 12.0);
            let step = real * (2f64.powf(1.0 / 12.0) - 1.0) * fine as f64 / 256.0;
            let ours = play(key, fine).r[0] as f64;
            assert!((ours - real - step).abs() <= 1.0 + real / 1e5, "{key}: {ours}, {real}");
        }
    }
    let (top, past) = (play(178, 0xFF), play(200, 3));
    assert_eq!((past.r, past.cycles), (top.r, top.cycles + 2));
    play(-1i32 as u32, 0xFF);
    play(i32::MIN as u32, 0xFF);
}

/// A system with every memory and some registers set.
fn untidy() -> System {
    let mut system = system();
    let ranges = [
        (0x0200_0000, 0x4_0000),
        (0x0300_0000, 0x8000),
        (0x0500_0000, 0x400),
        (0x0600_0000, 0x1_8000),
        (0x0700_0000, 0x400),
    ];
    for (at, len) in ranges {
        for i in (0..len).step_by(4) {
            system.write32(at + i, 0x1234_5678, Access::NONSEQ);
        }
    }
    for (at, value) in [(0x20, 0x55), (0x50, 0x3FF), (0x134, 0x8003), (0x80, 0x1177)] {
        system.write16(0x0400_0000 + at, value, Access::NONSEQ);
    }
    system
}

#[test]
fn register_ram_reset_clears_what_it_is_told_to() {
    let clear = |system: &mut System, at: u32, len: u32| {
        (0..len).step_by(4).all(|i| system.read32(at + i, Access::NONSEQ) == 0)
    };
    for (bit, at, len) in [
        (0, 0x0200_0000, 0x4_0000),
        (1, 0x0300_0000, 0x7E00),
        (2, 0x0500_0000, 0x400),
        (3, 0x0600_0000, 0x1_8000),
        (4, 0x0700_0000, 0x400),
    ] {
        let mut system = untidy();
        let r = Job::new(0x01, [1 << bit, 0, 0, 0], 0).unwrap().run(&mut system, false);
        assert_eq!(r, Some([0, 0, THUMB_RETURN]));
        assert!(clear(&mut system, at, len), "bit {bit}");
        let others = [0x0200_0000, 0x0300_0000, 0x0500_0000, 0x0600_0000, 0x0700_0000];
        for other in others.into_iter().filter(|&other| other != at) {
            assert!(!clear(&mut system, other, 4), "bit {bit} cleared {other:#x}");
        }
        assert!(!clear(&mut system, 0x0300_7E00, 4));
        assert_eq!(system.io_for_test(0), 0x80);
        assert_eq!(system.io_for_test(0x50), 0x3FF);
    }
}

#[test]
fn register_ram_reset_sets_registers() {
    let mut system = untidy();
    system.write16(0x0400_0200, 0x3FFF, Access::NONSEQ);
    system.write16(0x0400_0208, 1, Access::NONSEQ);
    Job::new(0x01, [0xE0, 0, 0, 0], 0).unwrap().run(&mut system, false).unwrap();
    // Of the 0x880E given it, 0x82 shows the bits that aren't write-only.
    for (offset, value) in [(0x50, 0), (0x134, 0x8000), (0x82, 0x000E), (0x200, 0), (0x208, 0)] {
        assert_eq!(system.io_for_test(offset), value, "{offset:#x}");
    }
    assert!(!system.irq_waiting());
    assert_eq!(system.read16(0x0400_0088, Access::NONSEQ) & 0xFC00, 0);
}

/// The console's writes, by the clock from the caller's SWI in IWRAM.
#[test]
fn register_ram_reset_writes_when_the_console_does() {
    /// From the SWI to the call's first cycle.
    const TO_CALL: u64 = 3 + 27;
    const EWRAM: u32 = 0x0200_0000;
    const IWRAM: u32 = 0x0300_0000;
    const PALETTE: u32 = 0x0500_0000;
    const VRAM: u32 = 0x0600_0000;
    const OAM: u32 = 0x0700_0000;
    const IO: u32 = 0x0400_0000;
    // An address, what its halfword becomes, and when; in the order they come.
    type Write = (u32, u16, u64);
    let cases: [(u32, &[Write]); 10] = [
        (0, &[(IO, 0x80, 49), (IO + 0x120, 7, 75)]),
        (
            0x80,
            &[
                (IO, 0x80, 49),
                (IO + 0x200, 0, 119),
                (IO + 0x08, 0, 215),
                (IO + 0x48, 0, 316),
                (IO + 0x50, 0, 316),
                // A cycle late, for the timers before it to stop on time.
                (IO + 0x132, 0, 456),
                (IO + 0x120, 7, 485),
            ],
        ),
        (0x20, &[(IO + 0x120, 0, 123), (IO + 0x134, 0x8000, 148)]),
        (
            0x40,
            &[
                (IO + 0x120, 7, 75),
                (IO + 0x84, 0, 94),
                (IO + 0x84, 0x80, 96),
                (IO + 0x82, 0xE, 98),
                (IO + 0x84, 0, 292),
            ],
        ),
        (0x01, &[(EWRAM, 0, 196), (EWRAM + 0x3_FFFC, 0, 434_319)]),
        (0x02, &[(IWRAM, 0, 210), (IWRAM + 0x7DFC, 0, 13_301)]),
        (0x04, &[(PALETTE, 0, 203), (PALETTE + 0x3FC, 0, 854)]),
        (0x08, &[(VRAM, 0, 177), (VRAM + 0x1_7FFC, 0, 64_668)]),
        (0x10, &[(OAM, 0, 182), (OAM + 0x3FC, 0, 585)]),
        (
            0xFF,
            &[
                (IO + 0x200, 0, 119),
                (IO + 0x08, 0, 215),
                (IO + 0x48, 0, 316),
                (IO + 0x132, 0, 456),
                (IO + 0x120, 0, 533),
                (IO + 0x134, 0x8000, 558),
                (IO + 0x84, 0, 658),
                (IO + 0x84, 0x80, 660),
                (IO + 0x82, 0xE, 662),
                (IO + 0x84, 0, 856),
                (EWRAM, 0, 963),
                (EWRAM + 0x3_FFFC, 0, 435_086),
                (VRAM, 0, 435_184),
                (VRAM + 0x1_7FFC, 0, 499_675),
                (OAM, 0, 499_765),
                (OAM + 0x3FC, 0, 500_168),
                (PALETTE, 0, 500_266),
                (PALETTE + 0x3FC, 0, 500_917),
                (IWRAM, 0, 501_009),
                (IWRAM + 0x7DFC, 0, 514_100),
            ],
        ),
    ];
    for (flags, writes) in cases {
        let mut system = untidy();
        // With 32-bit serial transfers, or 0x120 would read as nothing.
        for (at, value) in [(0, 0x81), (0x200, 0x3F), (0x08, 0x1234), (0x48, 0x11), (0x50, 0x3FF)] {
            system.write16(IO + at, value, Access::NONSEQ);
        }
        for (at, value) in
            [(0x132, 0x33), (0x134, 0), (0x128, 0x1000), (0x120, 5), (0x84, 0x80), (0x82, 0)]
        {
            system.write16(IO + at, value, Access::NONSEQ);
        }
        let start = system.now;
        let mut job = Job::new(0x01, [flags, 0, 0, 0], 0).unwrap();
        let mut writes = writes.iter().peekable();
        loop {
            let ended = job.run_to(&mut system, false, 0).is_some();
            let now = system.now - start + TO_CALL;
            while let Some(&&(at, value, time)) = writes.peek() {
                let found = system.read_half(at);
                if found != value {
                    break;
                }
                // A range's step goes on for 5 cycles after its write, and 19 after the last.
                assert!([0, 5, 24].contains(&(now - time)), "{flags:#x}, {at:#x}: {now}, not {time}");
                writes.next();
            }
            if ended {
                break;
            }
        }
        assert_eq!(writes.next(), None, "{flags:#x}");
    }
}

#[test]
fn register_ram_reset_is_the_same_stopped() {
    let run = |until: u64| {
        let mut system = untidy();
        let start = system.now;
        let mut job = Job::new(0x01, [0xFF, 0, 0, 0], 0).unwrap();
        let r = loop {
            if let Some(r) = job.run_to(&mut system, false, until) {
                break r;
            }
            job = Job::from_words(job.to_words()).unwrap();
        };
        (r, system.now - start)
    };
    assert_eq!(run(0), run(u64::MAX));
}

/// The host's limit stops a call between any two steps, and it goes on as if it hadn't.
#[test]
fn a_call_goes_on_from_the_hosts_limit() {
    let (packed, out, cycles) = lz77_stream(&mut Random(8), 2000, false);
    let mut system = system();
    for (i, &byte) in packed.iter().enumerate() {
        system.write8(IN + i as u32, byte, Access::NONSEQ);
    }
    let start = system.now;
    let mut job = Job::new(0x11, [IN, OUT, 0, 0], 0).unwrap();
    let mut stops = 0;
    loop {
        system.stopped = false;
        system.set_limit(system.now + 100);
        if job.run_to(&mut system, true, u64::MAX).is_some() {
            break;
        }
        assert!(system.stopped);
        stops += 1;
    }
    assert!(stops > 100);
    assert_eq!(system.now - start, cycles);
    assert_eq!(&system.iwram()[0x4000..0x4000 + out.len()], out);
}

/// What an interrupted call keeps on the stack is the game's to spoil.
#[test]
fn jobs_of_any_values_do_no_harm() {
    let mut random = Random(9);
    let mut system = system();
    for i in 0..0x1_0000u32 {
        system.write32(0x0200_0000 + 4 * i, random.next(), Access::NONSEQ);
    }
    let numbers = (0..0x100).filter(|&number| Job::takes(number));
    for number in numbers {
        for round in 0..60 {
            let mut words = [0; Job::WORDS];
            for word in &mut words {
                // Small numbers, addresses, and anything.
                *word = match random.below(4) {
                    0 => random.below(40),
                    1 => 0x0200_0000 | random.below(0x4_0000),
                    2 => u32::MAX - random.below(3),
                    _ => random.next(),
                };
            }
            words[0] = MARK | number;
            if round % 4 != 0 {
                words[1] = random.below(12);
            }
            let Some(mut job) = Job::from_words(words) else {
                panic!("{number:#x} isn't taken");
            };
            for _ in 0..4 {
                let until = system.now + 3000;
                if job.run_to(&mut system, round % 2 == 0, until).is_some() {
                    break;
                }
            }
        }
    }
    assert!(Job::from_words([0; Job::WORDS]).is_none());
    assert!(Job::from_words([MARK | 0x06; Job::WORDS]).is_none());
}

/// Two widths of 0 and a tree with no leaves never end, but let go for a breather.
#[test]
fn calls_that_never_end_let_go() {
    let info = [1, 0, 0, 4, 0, 0, 0, 0];
    let mut system = system();
    for (i, byte) in info.into_iter().enumerate() {
        system.write8(INFO + i as u32, byte, Access::NONSEQ);
    }
    system.write32(IN, 0x0000_1028, Access::NONSEQ);
    for (number, r2) in [(0x10, INFO), (0x13, 0)] {
        let until = system.now + 50_000;
        let mut job = Job::new(number, [IN, OUT, r2, 0], 0).unwrap();
        assert_eq!(job.run_to(&mut system, false, until), None);
        assert!(system.now - until < 100);
    }
}

thread_local! {
    /// The accesses noted by `Run::note` in this test's thread, while a timeline is made.
    static ACCESSES: std::cell::RefCell<Option<Vec<(u64, String)>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn note(now: u64, kind: char, size: u32, addr: u32, count: u32) {
    ACCESSES.with_borrow_mut(|accesses| {
        let Some(accesses) = accesses else {
            return;
        };
        // A burst's come a cycle apart in IWRAM. An address is as far into the source's page and
        // the info's, or from the destination on.
        for i in 0..count {
            let at = addr + 4 * i & 0x3FFF;
            let at = if at >= 0x2000 { at - 0x2000 } else { at };
            accesses.push((now + i as u64, format!("{kind}{size}@{at:x}")));
        }
    });
}

/// Every access of an example of each call comes when the console's does, by the clock from the
/// dispatcher's read of the caller's code.
#[test]
fn accesses_come_when_the_consoles_do() {
    const SOURCE: u32 = 0x0300_1000;
    const INFO: u32 = 0x0300_1800;
    const DEST: u32 = 0x0300_2000;
    // The call's number, r2 and r3, the source, the time from the SWI until the caller goes on,
    // and the accesses as cycles, r or w, 8, 6 or 2 for a byte, halfword or word, and where.
    let timelines: [(u32, [u32; 2], &[u8], u64, &str); 14] = [
        (
            0x11,
            [0, 0],
            &[0x10, 0x0E, 0, 0, 0x30, 1, 2, 0, 1, 0x20, 0, 9, 8, 7],
            321,
            "25r2@1000 45r8@1004 53r8@1005 56w8@0 71r8@1006 74w8@1 91r8@1007 96r8@1007 101r8@1008 \
             107r8@0 110w8@2 116r8@1 119w8@3 125r8@2 128w8@4 143r8@1009 148r8@1009 153r8@100a \
             159r8@4 162w8@5 168r8@5 171w8@6 177r8@6 180w8@7 186r8@7 189w8@8 195r8@8 198w8@9 \
             211r8@100b 214w8@a 229r8@100c 232w8@b 247r8@100d 250w8@c 265r8@100e 268w8@d",
        ),
        (
            0x11,
            [0, 0],
            &[0x10, 0x0B, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0x80, 0, 0],
            297,
            "25r2@1000 45r8@1004 53r8@1005 56w8@0 71r8@1006 74w8@1 89r8@1007 92w8@2 107r8@1008 \
             110w8@3 125r8@1009 128w8@4 143r8@100a 146w8@5 161r8@100b 164w8@6 179r8@100c 182w8@7 \
             199r8@100d 209r8@100e 214r8@100e 219r8@100f 225r8@7 228w8@8 234r8@8 237w8@9 243r8@9 \
             246w8@a",
        ),
        (
            0x12,
            [0, 0],
            &[0x10, 0x0E, 0, 0, 0x30, 1, 2, 0, 1, 0x20, 0, 9, 8, 7],
            466,
            "30r2@1000 51r8@1004 59r8@1005 80r8@1006 87w6@0 104r8@1007 109r8@1007 114r8@1008 \
             128r6@0 150r6@0 161w6@2 173r6@2 199r8@1009 204r8@1009 209r8@100a 223r6@4 234w6@4 \
             246r6@4 268r6@6 279w6@6 291r6@6 313r6@8 324w6@8 338r8@100b 359r8@100c 366w6@a \
             381r8@100d 402r8@100e 409w6@c",
        ),
        (
            0x12,
            [0, 0],
            &[0x10, 0x0B, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0x80, 0, 0],
            378,
            "30r2@1000 51r8@1004 59r8@1005 80r8@1006 87w6@0 102r8@1007 123r8@1008 130w6@2 \
             145r8@1009 166r8@100a 173w6@4 188r8@100b 209r8@100c 216w6@6 233r8@100d 243r8@100e \
             248r8@100e 253r8@100f 267r6@6 289r6@8 300w6@8 312r6@8",
        ),
        (
            0x14,
            [0, 0],
            &[0x30, 0x0C, 0, 0, 0x81, 7, 2, 1, 2, 3, 0x82, 5],
            241,
            "26r2@1000 52r8@1004 64r8@1005 68w8@0 75w8@1 82w8@2 89w8@3 99r8@1006 109r8@1007 \
             112w8@4 120r8@1008 123w8@5 131r8@1009 134w8@6 145r8@100a 157r8@100b 161w8@7 168w8@8 \
             175w8@9 182w8@a 189w8@b",
        ),
        (
            0x15,
            [0, 0],
            &[0x30, 0x0C, 0, 0, 0x81, 7, 2, 1, 2, 3, 0x82, 5],
            372,
            "28r2@1000 55r8@1004 75r8@1005 105w6@0 137w6@2 148r8@1006 166r8@1007 182r8@1008 \
             192w6@4 200r8@1009 219r8@100a 239r8@100b 254w6@6 286w6@8 318w6@a",
        ),
        (
            0x16,
            [0, 0],
            &[0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6],
            159,
            "23r2@1000 46r8@1004 50w8@0 55r8@1005 60w8@1 68r8@1006 73w8@2 81r8@1007 86w8@3 \
             94r8@1008 99w8@4 107r8@1009 112w8@5",
        ),
        (
            0x17,
            [0, 0],
            &[0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6],
            200,
            "26r2@1000 51r8@1004 58r8@1005 71w6@0 80r8@1006 97r8@1007 110w6@2 119r8@1008 \
             136r8@1009 149w6@4",
        ),
        (
            0x18,
            [0, 0],
            &[0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6],
            120,
            "23r2@1000 46r6@1004 50w6@0 55r6@1006 60w6@2 68r6@1008 73w6@4",
        ),
        (
            0x13,
            [0, 0],
            &[0x24, 6, 0, 0, 1, 0xC0, 3, 4, 0x55, 0x55, 0x55, 0x55, 0xAA, 0xAA, 0xAA, 0xAA],
            795,
            "47r8@1000 57r2@1000 61r8@1004 70r2@1008 77r8@1005 84r8@1005 95r8@1006 119r8@1005 \
             126r8@1005 137r8@1007 161r8@1005 168r8@1005 179r8@1006 203r8@1005 210r8@1005 \
             221r8@1007 245r8@1005 252r8@1005 263r8@1006 287r8@1005 294r8@1005 305r8@1007 \
             329r8@1005 336r8@1005 347r8@1006 371r8@1005 378r8@1005 389r8@1007 401w2@0 414r8@1005 \
             421r8@1005 432r8@1006 456r8@1005 463r8@1005 474r8@1007 498r8@1005 505r8@1005 \
             516r8@1006 540r8@1005 547r8@1005 558r8@1007 582r8@1005 589r8@1005 600r8@1006 \
             624r8@1005 631r8@1005 642r8@1007 666r8@1005 673r8@1005 684r8@1006 708r8@1005 \
             715r8@1005 726r8@1007 738w2@4",
        ),
        (
            0x10,
            [INFO, 0],
            &[5, 0xA1],
            511,
            "31r6@1800 48r8@1802 53r2@1804 57r2@1804 64r8@1803 73r8@1000 161w2@0 251w2@4 \
             270r8@1001 356w2@8 450w2@c",
        ),
        (
            0x0C,
            [16, 0],
            &[0x10, 0x0E, 0, 0, 0x30, 1, 2, 0, 1, 0x20, 0, 9, 8, 7],
            140,
            "50r2@1000 51r2@1004 52r2@1008 53r2@100c 54r2@1010 55r2@1014 56r2@1018 57r2@101c \
             60w2@0 61w2@4 62w2@8 63w2@c 64w2@10 65w2@14 66w2@18 67w2@1c 73r2@1020 74r2@1024 \
             75r2@1028 76r2@102c 77r2@1030 78r2@1034 79r2@1038 80r2@103c 83w2@20 84w2@24 85w2@28 \
             86w2@2c 87w2@30 88w2@34 89w2@38 90w2@3c",
        ),
        (
            0x0E,
            [1, 0],
            &[0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6, 0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6],
            156,
            "31r6@1010 46r6@100c 49r6@100e 68r2@1000 69r2@1004 70r2@1008 84w2@8 95w2@c 97w6@0 \
             100w6@2 102w6@4 104w6@6",
        ),
        (
            0x0F,
            [1, 2],
            &[0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6, 0x81, 6, 0, 0, 1, 2, 3, 4, 5, 6],
            116,
            "27r6@1004 42r6@1000 45r6@1002 52w6@0 59w6@2 64w6@4 69w6@6",
        ),
    ];
    for (number, [r2, r3], bytes, total, console) in timelines {
        let mut system = system();
        for (at, bytes) in [(SOURCE, bytes), (INFO, &[2, 0, 1, 8, 1, 0, 0, 0][..])] {
            for (i, &byte) in bytes.iter().enumerate() {
                system.write8(at + i as u32, byte, Access::NONSEQ);
            }
        }
        let start = system.now;
        ACCESSES.set(Some(Vec::new()));
        let done = Job::new(number, [SOURCE, DEST, r2, r3], 0).unwrap().run(&mut system, false);
        assert!(done.is_some());
        let accesses = ACCESSES.take().unwrap();
        // The call starts 19 cycles after the read starts, and has 48 more around it from the SWI.
        let ours: Vec<String> =
            accesses.iter().map(|(at, what)| format!("{}{what}", at - start + 19)).collect();
        assert_eq!(ours, console.split_whitespace().collect::<Vec<_>>(), "{number:#x}");
        assert_eq!(system.now - start + 48, total, "{number:#x}");
    }
}
