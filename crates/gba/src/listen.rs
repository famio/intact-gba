//! A console with no cartridge, waiting for a parent to send it a program over the cable: the
//! child's side of GBATEK's "BIOS Multi Boot (Single Game Pak)", for when no BIOS dump runs it.
//!
//! The CPU waits in the stand-in BIOS, halted, and comes to `step` with each serial or V-blank
//! interrupt. Like the BIOS, it takes turns listening in multi-player and in normal mode until
//! a parent starts; each transfer's reply is set the moment the transfer ends. Once the
//! program and its checksum are in, the CPU starts it at 0x020000C0 as the BIOS would.
//!
//! What GBATEK leaves open was taken from a dump of the BIOS doing it, watched from the cable:
//! the replies it gives in turn, how long it takes each mode, and the entry it writes at
//! 0x02000000. It doesn't copy the BIOS's timing: its replies are ready at once, where the BIOS
//! takes a while over the checksum.

use crate::bus::{Access, Bus};
use crate::cpu::Cpu;
use crate::system::System;

const SIODATA32: u32 = 0x0400_0120;
const SIOMULTI0: u32 = 0x0400_0120;
const SIOCNT: u32 = 0x0400_0128;
const SIOMLT_SEND: u32 = 0x0400_012A;
const RCNT: u32 = 0x0400_0134;
const IE: u32 = 0x0400_0200;
const IF: u32 = 0x0400_0202;
const DISPSTAT: u32 = 0x0400_0004;
const IRQ_VBLANK: u16 = 1;
const IRQ_SERIAL: u16 = 0x80;

/// SIOCNT listening in each mode: multi-player at 115200 bps, and normal mode on the parent's
/// clock, 32 bits, started, SO high; both with the interrupt.
const MULTI: u16 = 0x6003;
const NORMAL: u16 = 0x5088;
/// Frames spent listening in each mode in turn, about as long as the BIOS does.
const MULTI_FRAMES: u32 = 30;
const NORMAL_FRAMES: u32 = 13;
/// Frames without a transfer, within the header or the program, after which a parent that
/// started is given up on.
const GIVE_UP: u32 = 60;

const EWRAM: u32 = 0x0200_0000;
/// The program's place after the header, and the most a parent may send.
const PROGRAM: u32 = 0xC0;
const MOST: u32 = 0x4_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Listener {
    /// Where in the transfer it is: `OFF` on a console that isn't listening.
    stage: u8,
    /// Normal mode rather than multi-player.
    normal: bool,
    /// Frames in the current mode, or since the last transfer once a parent started.
    frames: u32,
    /// Halfwords of the header in; then the program's next byte, from 0xC0.
    count: u32,
    /// Where the program ends, from 0xC0.
    end: u32,
    /// The low half of a word in multi-player mode, with `half` set once it's in.
    low: u32,
    half: bool,
    /// What the random bytes come from, stirred every frame; and this console's random byte
    /// as last sent.
    seed: u32,
    mine: u32,
    /// The key, the checksum, and what ends it.
    key: u32,
    sum: u32,
    last: u32,
    /// Whether there is a cartridge to start, at a button, and the frames until then once one
    /// was held.
    cart: bool,
    leaving: u8,
}
crate::state::snapshot!(Listener {
    stage: u8,
    normal: bool,
    frames: u32,
    count: u32,
    end: u32,
    low: u32,
    half: bool,
    seed: u32,
    mine: u32,
    key: u32,
    sum: u32,
    last: u32,
    cart: bool,
    leaving: u8,
});

const OFF: u8 = 0;
/// Brought round by 0x62xx, till 0x61xx.
const HELLO: u8 = 1;
const HEADER: u8 = 2;
/// After the header: 0x62xx again, then the palette and random bytes, then 0x64hh.
const AFTER_HEADER: u8 = 3;
const LENGTH: u8 = 4;
const DATA: u8 = 5;
/// The program is in: the parent asks for the checksum, says it follows, and sends its own.
const ASKED: u8 = 6;
const CHECKSUM: u8 = 7;

/// What the next transfer's reply is, and whether a program came in whole.
enum Next {
    Reply(u16),
    Boot,
    Reset,
}

impl Listener {
    pub fn listening(&self) -> bool {
        self.stage != OFF
    }

    /// Notes that a button starts the cartridge.
    pub fn has_cart(&mut self) {
        self.cart = true;
    }

    /// Whether there is a cartridge that a button starts.
    pub fn starts_cart(&self) -> bool {
        self.cart
    }

    /// Whether it's time to start the cartridge, a frame on.
    fn leaves(&mut self, held: bool) -> bool {
        if !self.cart {
            return false;
        }
        if self.leaving > 0 {
            self.leaving -= 1;
            return self.leaving == 0;
        }
        if held {
            self.leaving = crate::bios::LEAVING_FRAMES;
        }
        false
    }

    /// Starts listening, in multi-player mode.
    pub fn start(system: &mut System) {
        system.listener = Listener {
            stage: HELLO,
            ..Listener::default()
        };
        write16(system, DISPSTAT, 8);
        write16(system, IE, IRQ_VBLANK | IRQ_SERIAL);
        listen(system, false);
    }
}

fn read16(system: &mut System, at: u32) -> u16 {
    system.read16(at, Access::NONSEQ)
}

fn write16(system: &mut System, at: u32, value: u16) {
    system.write16(at, value, Access::NONSEQ);
}

// Listens afresh in the mode, from the start, with no reply yet.
fn listen(system: &mut System, normal: bool) {
    let listener = &mut system.listener;
    *listener = Listener {
        stage: HELLO,
        normal,
        seed: listener.seed,
        cart: listener.cart,
        leaving: listener.leaving,
        ..Listener::default()
    };
    write16(system, RCNT, 0);
    if normal {
        write16(system, SIOCNT, NORMAL & !0x80);
        system.write32(SIODATA32, 0, Access::NONSEQ);
        write16(system, SIOCNT, NORMAL);
    } else {
        write16(system, SIOCNT, MULTI);
        write16(system, SIOMLT_SEND, 0);
    }
}

// Stops listening, the registers put back as RegisterRamReset leaves them, and the memory a
// header that broke off may be in.
fn stop(system: &mut System) {
    system.listener = Listener::default();
    for at in (EWRAM..EWRAM + PROGRAM).step_by(4) {
        crate::cheat::Memory::write32(system, at, 0);
    }
    write16(system, IE, 0);
    write16(system, DISPSTAT, 0);
    write16(system, SIOCNT, 0);
    for at in 0..4 {
        write16(system, SIOMULTI0 + 2 * at, 0);
    }
    write16(system, SIOMLT_SEND, 0);
    write16(system, RCNT, 0x8000);
    write16(system, IF, 0xFFFF);
}

/// What the console does each time an interrupt wakes it: false once it has started a
/// program or its cartridge, the CPU sent there.
pub fn step(cpu: &mut Cpu, system: &mut System) -> bool {
    let flags = read16(system, IF) & (IRQ_VBLANK | IRQ_SERIAL);
    write16(system, IF, flags);
    // The transfer first, in the mode it was made in: a V-blank in the same wake may switch
    // the mode.
    if flags & IRQ_SERIAL != 0 && !serial(cpu, system) {
        return false;
    }
    if flags & IRQ_VBLANK != 0 {
        let held = crate::bios::cart_button_held(system);
        if system.listener.leaves(held) {
            stop(system);
            crate::bios::start_cart(cpu, system);
            return false;
        }
        let listener = &mut system.listener;
        listener.frames += 1;
        // A cheap stir for the random bytes, the same on every copy of this console.
        listener.seed = listener.seed.wrapping_mul(0x41C6_4E6D).wrapping_add(12345);
        let started = listener.stage > HELLO;
        // Between the header and the handshake the parent game may wait on its player as
        // long as it likes; within the header and the program it sends without a break.
        let waits = listener.stage == AFTER_HEADER;
        let normal = listener.normal;
        if started && !waits && listener.frames >= GIVE_UP {
            listen(system, normal);
        } else if !started {
            let frames = if normal { NORMAL_FRAMES } else { MULTI_FRAMES };
            if system.listener.frames >= frames {
                listen(system, !normal);
            }
        }
    }
    true
}

// Takes the transfer that just ended: false once the program has started.
fn serial(cpu: &mut Cpu, system: &mut System) -> bool {
    let normal = system.listener.normal;
    let (received, others) = if normal {
        let word = system.read32(SIODATA32, Access::NONSEQ);
        (word, [0xFFFF; 3])
    } else {
        let siocnt = read16(system, SIOCNT);
        if siocnt & 0x40 != 0 {
            // An error: nothing to take.
            return true;
        }
        let multi: [u16; 4] = std::array::from_fn(|i| read16(system, SIOMULTI0 + 2 * i as u32));
        (multi[0] as u32, [multi[1], multi[2], multi[3]])
    };
    // This console's bit among the children, from its ID.
    let id = if normal { 1 } else { (read16(system, SIOCNT) >> 4 & 3).max(1) };
    system.listener.frames = 0;
    match take(system, received, others, id as u32) {
        Next::Reply(reply) => {
            if normal {
                // The reply above, and below what the parent sent last.
                let word = (reply as u32) << 16 | received & 0xFFFF;
                system.write32(SIODATA32, word, Access::NONSEQ);
                write16(system, SIOCNT, NORMAL);
            } else {
                write16(system, SIOMLT_SEND, reply);
            }
            true
        }
        Next::Reset => {
            listen(system, normal);
            true
        }
        Next::Boot => {
            boot(cpu, system, id as u8);
            false
        }
    }
}

// Takes a transfer's halfword (a word in normal mode for the program), with the other
// children's halfwords in multi-player mode.
fn take(system: &mut System, received: u32, others: [u16; 3], id: u32) -> Next {
    let bit = 1 << id;
    let listener = &mut system.listener;
    let half = received & 0xFFFF;
    let (top, low) = (half >> 8, half & 0xFF);
    match listener.stage {
        HELLO => match top {
            0x62 => Next::Reply((0x7200 | bit) as u16),
            0x61 if low & bit != 0 => {
                listener.stage = HEADER;
                Next::Reply((0x6000 | bit) as u16)
            }
            _ => Next::Reply(0),
        },
        HEADER => {
            let at = EWRAM + 2 * listener.count;
            listener.count += 1;
            let count = listener.count;
            if count == 0x60 {
                listener.stage = AFTER_HEADER;
            }
            system.write16(at, half as u16, Access::NONSEQ);
            Next::Reply(((0x60 - count) << 8 | bit) as u16)
        }
        AFTER_HEADER => match top {
            0x62 => Next::Reply((0x7200 | bit) as u16),
            // The parent starting over: the header again.
            0x61 if low & bit != 0 => {
                listener.stage = HEADER;
                listener.count = 0;
                listener.key = 0;
                Next::Reply((0x6000 | bit) as u16)
            }
            0x63 => {
                // The palette goes into the key: the BIOS shows its logo in it, this doesn't.
                // It starts no cartridge any more from then on, whatever becomes of the parent.
                listener.cart = false;
                if listener.key == 0 {
                    listener.mine = random(listener);
                }
                listener.key = low | 1 << 31;
                Next::Reply((0x7300 | listener.mine) as u16)
            }
            0x64 if listener.key != 0 => {
                // The key: the palette, then each child's random byte.
                let mut key = listener.key & 0xFF | listener.mine << (8 * id);
                for (i, other) in others.iter().enumerate() {
                    let child = i as u32 + 1;
                    if child != id {
                        key |= ((other & 0xFF) as u32) << (8 * child);
                    }
                }
                listener.key = key;
                listener.last = low;
                listener.seed = listener.seed.wrapping_mul(0x41C6_4E6D).wrapping_add(12345);
                listener.mine = random(listener);
                listener.stage = LENGTH;
                Next::Reply((0x7300 | listener.mine) as u16)
            }
            _ => Next::Reply((0x7200 | bit) as u16),
        },
        LENGTH => {
            let length = (half + 0x34) * 4;
            if !(0x100..=MOST - PROGRAM).contains(&length) {
                return Next::Reset;
            }
            // What ends the checksum: the parent's handshake byte, then each child's random
            // byte for this.
            let mut last = listener.last | listener.mine << (8 * id);
            for (i, other) in others.iter().enumerate() {
                let child = i as u32 + 1;
                if child != id {
                    last |= ((other & 0xFF) as u32) << (8 * child);
                }
            }
            listener.last = last;
            listener.count = PROGRAM;
            listener.end = PROGRAM + length;
            listener.sum = if listener.normal { 0xC387 } else { 0xFFF8 };
            listener.stage = DATA;
            Next::Reply(PROGRAM as u16)
        }
        DATA => {
            let word = if listener.normal {
                received
            } else if !listener.half {
                listener.low = half;
                listener.half = true;
                return Next::Reply((listener.count + 2) as u16);
            } else {
                listener.half = false;
                listener.low | half << 16
            };
            let (poly, xor) = if listener.normal {
                (0xC37B, 0x4320_2F2F)
            } else {
                (0xA517, 0x6465_646F)
            };
            listener.key = listener.key.wrapping_mul(0x6F64_6573).wrapping_add(1);
            let at = EWRAM + listener.count;
            let data = word ^ 0u32.wrapping_sub(at) ^ listener.key ^ xor;
            listener.sum = crc(listener.sum, data, poly);
            listener.count += 4;
            if listener.count >= listener.end {
                listener.sum = crc(listener.sum, listener.last, poly);
                listener.stage = ASKED;
            }
            let count = listener.count;
            system.write32(at, data, Access::NONSEQ);
            Next::Reply(count as u16)
        }
        ASKED => match half {
            0x65 => Next::Reply(0x75),
            0x66 => {
                listener.stage = CHECKSUM;
                Next::Reply(listener.sum as u16)
            }
            _ => Next::Reset,
        },
        CHECKSUM if half == listener.sum => Next::Boot,
        _ => Next::Reset,
    }
}

// A random byte for this console, never 0xFF, which stands for a child that isn't there.
fn random(listener: &Listener) -> u32 {
    let byte = listener.seed >> 16 & 0xFF;
    if byte == 0xFF { 0x7F } else { byte }
}

fn crc(mut c: u32, data: u32, poly: u32) -> u32 {
    c ^= data;
    for _ in 0..32 {
        let carry = c & 1 != 0;
        c >>= 1;
        if carry {
            c ^= poly;
        }
    }
    c
}

/// Starts the program as the BIOS does: the header's entry pointed at it, the boot mode and
/// ID filled in, and the CPU in system mode at 0x02000000, which goes there.
fn boot(cpu: &mut Cpu, system: &mut System, id: u8) {
    let normal = system.listener.normal;
    system.listener = Listener::default();
    // b 0x020000C0, from 0x02000000.
    system.write32(EWRAM, 0xEA00_002E, Access::NONSEQ);
    system.write8(EWRAM + 0xC4, if normal { 2 } else { 3 }, Access::NONSEQ);
    system.write8(EWRAM + 0xC5, id, Access::NONSEQ);
    // The rest as a dump of the BIOS leaves it: the screen blanked, its chime's volumes, and
    // the JOY bus interrupt on, from listening there.
    write16(system, IE, 0);
    write16(system, IF, 0xFFFF);
    write16(system, DISPSTAT, 0);
    write16(system, 0x0400_0000, 0x80);
    write16(system, 0x0400_0082, 0x0E);
    write16(system, 0x0400_0140, 0x40);
    // As SoftReset does it: the registers cleared, and in through the header's entry, which LR
    // is left pointing at.
    cpu.r[..13].fill(0);
    crate::bios::hand_over(cpu, system, EWRAM);
    cpu.r[14] = EWRAM;
}
