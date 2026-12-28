//! MultiBoot (0x25), the parent's side: it sends a program to the children that the game has
//! already brought round, as GBATEK's "BIOS Multi Boot (Single Game Pak)" lays the transfer
//! out, encrypted and checksummed as its pseudo code does. Each transfer is the console's own,
//! through its serial registers, so a child on the cable takes them as from the BIOS's.
//!
//! The BIOS keeps interrupts out for the whole call. Its cycles between transfers were
//! measured on it, from the starts of the transfers it makes; where they land within a few
//! cycles depends on how often it looks at SIOCNT, which this doesn't copy.

use super::{END, Job, Run, START};

const SIOCNT: u32 = 0x0400_0128;
const SIODATA32: u32 = 0x0400_0120;
const SIOMULTI1: u32 = 0x0400_0122;
const SIOMLT_SEND: u32 = 0x0400_012A;
const BUSY: u32 = 1 << 7;

/// The longest the call spends in one go, so that the host's limit is never far behind.
const STEP: u32 = 256;

/// From the call to the start of its first transfer: GBATEK's wait of 1/16 s, and the rest.
const DELAY: u32 = 1_049_344;

/// Cycles from the end of one transfer, as this sees it, to the start of the next.
struct Gaps {
    /// Sending data, and after the last.
    data: u32,
    /// Extra before the first data, which sets up the keys.
    first: u32,
    /// Between asks for the checksum, before saying it follows, and before the checksum.
    ask: u32,
    announce: u32,
    checksum: u32,
}

const MULTI_GAPS: Gaps = Gaps {
    data: 671,
    first: 445,
    ask: 652,
    announce: 648,
    checksum: 1036,
};
const NORMAL_GAPS: Gaps = Gaps {
    data: 662,
    first: 445,
    ask: 651,
    announce: 647,
    checksum: 1040,
};
/// From the end of the last transfer to the return.
const RETURN: u32 = 60;

// The phases: each sends one transfer, then waits for its end.
const LENGTH: u32 = 1;
const DATA: u32 = 2;
const DATA_HIGH: u32 = 3;
const ASK: u32 = 4;
const ANNOUNCE: u32 = 5;
const CHECKSUM: u32 = 6;
/// The most times children are asked whether the checksum is ready: about 2.5 seconds.
const MOST_ASKS: u32 = 0x1_0000;
/// The transfer's data is written, and it starts at the time kept.
const READY: u32 = 0x100;
/// It is under way.
const WAIT: u32 = 0x200;

// The values the call keeps.
const PARAM: usize = 0;
const MODE: usize = 1;
const SOURCE: usize = 2;
const SOURCE_END: usize = 10;
const KEY: usize = 4;
const SUM: usize = 5;
const FINAL: usize = 6;
const CLIENTS: usize = 7;
const DEST: usize = 8;
const SENT: usize = 9;
/// When the next transfer starts, as the clock's low 32 bits.
const AT: usize = 11;

/// The checksum's start and polynomial, and the key's XOR, in multi-player and normal mode.
fn constants(multi: bool) -> (u32, u32, u32) {
    if multi {
        (0xFFF8, 0xA517, 0x6465_646F)
    } else {
        (0xC387, 0xC37B, 0x4320_2F2F)
    }
}

fn crc(mut c: u32, data: u32, x: u32) -> u32 {
    c ^= data;
    for _ in 0..32 {
        let carry = c & 1 != 0;
        c >>= 1;
        if carry {
            c ^= x;
        }
    }
    c
}

pub(super) fn multi_boot(run: &mut Run, job: &mut Job) -> Option<[u32; 3]> {
    let v = &mut job.v;
    let multi = v[MODE] == 1;
    let (_, x, k) = constants(multi);
    if job.phase & WAIT != 0 {
        // Still going?
        if run.ldrh(SIOCNT) & BUSY != 0 {
            run.spend(2);
            return None;
        }
        let phase = job.phase & !WAIT;
        let gap = |v: &mut [u32], cycles: u32, now: u64| v[AT] = (now as u32).wrapping_add(cycles);
        let now = run.system.now;
        let gaps = if multi { &MULTI_GAPS } else { &NORMAL_GAPS };
        let replies: Vec<Option<u32>> = if multi {
            (1..4)
                .map(|i| {
                    let reply = run.ldrh(SIOMULTI1 + 2 * (i - 1));
                    (v[CLIENTS] & 1 << i != 0).then_some(reply)
                })
                .collect()
        } else {
            vec![Some(run.ldrh(SIOMULTI1))]
        };
        let present = || replies.iter().flatten();
        let next = match phase {
            LENGTH => {
                if present().any(|&r| r >> 8 != 0x73) {
                    return fail(job);
                }
                // Each child's random byte, 0xFF for those not there.
                let random = (0..3).fold(0, |f, i| {
                    let r = replies.get(i).copied().flatten();
                    f | r.map_or(0xFF, |r| r & 0xFF) << (8 * (i + 1))
                });
                v[FINAL] |= random;
                gap(v, gaps.data + gaps.first, now);
                DATA
            }
            DATA if multi => {
                gap(v, gaps.data, now);
                DATA_HIGH
            }
            DATA | DATA_HIGH => {
                gap(v, gaps.data, now);
                // Counts the asks to come.
                v[SENT] = 0;
                if v[SOURCE] < v[SOURCE_END] { DATA } else { ASK }
            }
            ASK => {
                // A child's answer may lag a transfer behind at the fast clock, so the first
                // replies can still be its answers to the data; but 0 is never one, and is what a
                // child that started over says. That, or a child that never finishes, fails the
                // call rather than hang the game with its interrupts off.
                let asked = v[SENT];
                v[SENT] = asked.wrapping_add(1);
                if present().any(|&r| r == 0xFFFF)
                    || asked > 0 && present().any(|&r| r == 0)
                    || asked >= MOST_ASKS
                {
                    return fail(job);
                }
                if present().all(|&r| r == 0x75) {
                    gap(v, gaps.announce, now);
                    ANNOUNCE
                } else {
                    gap(v, gaps.ask, now);
                    ASK
                }
            }
            ANNOUNCE => {
                gap(v, gaps.checksum, now);
                CHECKSUM
            }
            _ => {
                let sum = v[SUM];
                let ok = present().all(|&r| r == sum);
                run.spend(RETURN as u64);
                job.phase = END;
                // r1 and r3 as they came.
                return Some([!ok as u32, v[MODE], v[3]]);
            }
        };
        job.phase = next;
        return None;
    }
    if job.phase & READY != 0 {
        let left = v[AT].wrapping_sub(run.system.now as u32) as i32;
        if left > 1 {
            run.spend((left as u32 - 1).min(STEP) as u64);
            return None;
        }
        let siocnt = match v[MODE] {
            1 => 0x2003,
            0 => 0x1009,
            _ => 0x100B,
        };
        run.strh(SIOCNT, siocnt | BUSY);
        job.phase = job.phase & !READY | WAIT;
        return None;
    }
    let send = match job.phase {
        START => {
            let param = v[PARAM];
            let hh = run.ldrb(param.wrapping_add(0x14));
            let cc = run.ldr(param.wrapping_add(0x18)) & !0xFF;
            let pp = run.ldrb(param.wrapping_add(0x1C));
            v[CLIENTS] = run.ldrb(param.wrapping_add(0x1E)) & 0xE;
            let source = run.ldr(param.wrapping_add(0x20));
            let end = run.ldr(param.wrapping_add(0x24));
            let length = end.wrapping_sub(source);
            if v[MODE] > 2 || length < 0x100 || length > 0x3_FF40 || length & 0xF != 0 {
                return fail(job);
            }
            v[SOURCE] = source;
            v[SOURCE_END] = end;
            v[KEY] = pp | cc;
            v[SUM] = constants(multi).0;
            v[FINAL] = hh;
            v[DEST] = 0xC0;
            v[AT] = (run.system.now as u32).wrapping_add(DELAY);
            job.phase = LENGTH;
            return None;
        }
        LENGTH => (v[SOURCE_END].wrapping_sub(v[SOURCE]) / 4).wrapping_sub(0x34),
        DATA => {
            let data = run.ldr(v[SOURCE]);
            v[SOURCE] = v[SOURCE].wrapping_add(4);
            v[SUM] = crc(v[SUM], data, x);
            v[KEY] = v[KEY].wrapping_mul(0x6F64_6573).wrapping_add(1);
            let dest = 0u32.wrapping_sub(0x0200_0000).wrapping_sub(v[DEST]);
            v[DEST] = v[DEST].wrapping_add(4);
            let coded = data ^ dest ^ v[KEY] ^ k;
            if v[SOURCE] >= v[SOURCE_END] {
                v[SUM] = crc(v[SUM], v[FINAL], x);
            }
            v[SENT] = coded >> 16;
            if multi { coded & 0xFFFF } else { coded }
        }
        DATA_HIGH => v[SENT],
        ASK => 0x65,
        ANNOUNCE => 0x66,
        _ => v[SUM],
    };
    if multi {
        run.strh(SIOMLT_SEND, send);
    } else {
        run.str(SIODATA32, send);
    }
    job.phase |= READY;
    None
}

fn fail(job: &mut Job) -> Option<[u32; 3]> {
    job.phase = END;
    Some([1, job.v[MODE], job.v[3]])
}
