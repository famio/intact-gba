//! CpuSet (0x0B) and CpuFastSet (0x0C): memory copied, or filled with its first unit.

use super::{Job, Run, START, refused};
use crate::bios::THUMB_RETURN;
use crate::bus::{Access, Bus};

// The values a copy keeps: where it reads and writes next, where it stops, and what it fills with.
const CONTROL: usize = 2;
const FROM: usize = 4;
const TO: usize = 5;
const LIMIT: usize = 6;
const VALUE: usize = 7;

/// CpuFastSet moves this many bytes at a time.
const BLOCK: u32 = 32;

// The phases, one for each kind of unit.
const COPY_WORDS: u32 = 1;
const FILL_WORDS: u32 = 2;
const COPY_HALVES: u32 = 3;
const FILL_HALVES: u32 = 4;
const COPY_BLOCKS: u32 = 5;
const FILL_BLOCKS: u32 = 6;

/// The bytes that so many words take, and whether they are all of one value.
fn control(v: &[u32]) -> (u32, bool) {
    ((v[CONTROL] & 0x1F_FFFF) * 4, v[CONTROL] & 1 << 24 != 0)
}

/// Whether the copy has got to its end, as the BIOS compares them.
fn over(v: &[u32]) -> bool {
    v[TO] as i32 >= v[LIMIT] as i32
}

pub(super) fn cpu_set(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    match job.phase {
        START => start(run, job),
        COPY_WORDS => unit::<true, false>(run, job),
        FILL_WORDS => unit::<true, true>(run, job),
        COPY_HALVES => unit::<false, false>(run, job),
        FILL_HALVES => unit::<false, true>(run, job),
        _ => Some([job.v[0], job.v[1], THUMB_RETURN]),
    }
}

fn start(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    let (bytes, fill) = control(v);
    let words = v[CONTROL] & 1 << 26 != 0;
    if bytes == 0 || refused(v[0], bytes) {
        run.spend(if bytes == 0 { 35 } else { 37 });
        return Some([v[0], v[1], THUMB_RETURN]);
    }
    [v[FROM], v[TO]] = [v[0], v[1]];
    v[LIMIT] = v[TO].wrapping_add(if words { bytes } else { bytes / 2 });
    if fill {
        run.spend(if words { 32 } else { 34 });
        v[VALUE] = read_unit(run, v[FROM], words);
        v[FROM] = v[FROM].wrapping_add(4);
        run.spend(3);
    } else {
        run.spend(if words { 35 } else { 37 });
    }
    job.phase = match (words, fill) {
        (true, false) => COPY_WORDS,
        (true, true) => FILL_WORDS,
        (false, false) => COPY_HALVES,
        (false, true) => FILL_HALVES,
    };
    None
}

/// Words come by LDM, which doesn't turn an unaligned one; halfwords by LDRH, which does.
#[inline(always)]
fn read_unit(run: &mut Run, addr: u32, word: bool) -> u32 {
    if word {
        run.system.read32(addr, Access::NONSEQ)
    } else {
        run.read16(addr)
    }
}

#[inline(always)]
fn unit<const WORD: bool, const FILL: bool>(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    if over(v) {
        run.spend(12);
        // Only a copy of words ends with its pointers moved on.
        let [from, to] = if WORD { [v[FROM], v[TO]] } else { [v[0], v[1]] };
        return Some([from, to, THUMB_RETURN]);
    }
    let size = if WORD { 4 } else { 2 };
    run.spend(1);
    if !FILL {
        v[VALUE] = read_unit(run, v[FROM], WORD);
        v[FROM] = v[FROM].wrapping_add(size);
        run.spend(2);
    }
    if WORD {
        run.system.write32(v[TO], v[VALUE], Access::NONSEQ);
    } else {
        run.system.write16(v[TO], v[VALUE] as u16, Access::NONSEQ);
    }
    v[TO] = v[TO].wrapping_add(size);
    run.after_write(if WORD { 5 } else { 6 }, 2);
    None
}

pub(super) fn cpu_fast_set(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    match job.phase {
        START => start_fast(run, job),
        COPY_BLOCKS => block::<false>(run, job),
        FILL_BLOCKS => block::<true>(run, job),
        _ => Some([job.v[0], job.v[1], job.v[3]]),
    }
}

fn start_fast(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    let (bytes, fill) = control(v);
    if bytes == 0 || refused(v[0], bytes) {
        run.spend(if bytes == 0 { 37 } else { 39 });
        return Some([v[0], v[1], v[3]]);
    }
    [v[FROM], v[TO]] = [v[0], v[1]];
    v[LIMIT] = v[TO].wrapping_add(bytes);
    if fill {
        run.spend(28);
        v[3] = run.read32(v[FROM]);
        run.spend(8);
        job.phase = FILL_BLOCKS;
    } else {
        run.spend(29);
        job.phase = COPY_BLOCKS;
    }
    None
}

/// A block, by way of eight registers, the second of which is r3.
#[inline(always)]
fn block<const FILL: bool>(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    if over(v) {
        run.spend(if FILL { 19 } else { 17 });
        return Some([v[FROM], v[TO], v[3]]);
    }
    run.spend(2);
    let words = if FILL {
        [v[3]; 8]
    } else {
        let words = run.read_burst::<8>(v[FROM]);
        v[FROM] = v[FROM].wrapping_add(BLOCK);
        v[3] = words[1];
        run.spend(2);
        words
    };
    run.write_burst(v[TO], words);
    v[TO] = v[TO].wrapping_add(BLOCK);
    run.spend(3);
    None
}
