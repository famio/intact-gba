//! The serial port on a link cable to other consoles run alongside, two to four in all:
//! multi-player mode with this console as parent (player 0) or a child (players 1-3), and
//! normal mode in either direction between players 0 and 1.
//!
//! The consoles run by turns, and what one does on the cable reaches the others `LATENCY`
//! cycles later, as if down a long wire. None runs further ahead of another than that, so
//! whatever one needs of another has always happened already, at a time set by the cycle
//! counts alone: hosts that slice the running differently get the same result. That is what
//! lets several devices each run every console and stay the same.
//!
//! Times on the cable are shared ones, cycles since the consoles were linked; each console
//! keeps its own clock's value at that moment.

use crate::sio::{self, Mode, SIOCNT};
use crate::wireless::Adapter;

/// How long, in cycles, what one console does on the cable takes to reach the other.
pub const LATENCY: u64 = 1024;
/// How far past where it was told to stop a console may run: one instruction, or one step of a
/// BIOS call or DMA transfer, after which it looks again.
pub const OVERRUN: u64 = 512;
/// How far ahead of the other a console may be let run: short of `LATENCY` past it even with an
/// overrun, so that what the other does then reaches this one in its future.
pub const AHEAD: u64 = LATENCY - OVERRUN - 1;

pub const START: u16 = 1 << 7;
pub const INTERNAL: u16 = 1;
const SO: u16 = 1 << 3;
const SI: u16 = 1 << 2;
const SD: u16 = 1 << 3;
const ERROR: u16 = 1 << 6;

/// The serial registers as they stood at some moment, as another console finds them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    /// SIODATA32 or SIOMULTI0-3.
    pub data: [u16; 4],
    pub siocnt: u16,
    /// SIODATA8 or SIOMLT_SEND.
    pub send: u16,
    pub rcnt: u16,
    /// The level this console puts on its SO line in normal mode.
    pub so: bool,
}

impl Regs {
    fn mode(&self) -> Mode {
        sio::mode(self.siocnt, self.rcnt)
    }

    // What a transfer this console clocks sends, as wide as its mode shifts.
    fn outgoing(&self) -> u32 {
        match self.mode() {
            Mode::Normal32 => self.data[0] as u32 | (self.data[1] as u32) << 16,
            _ => self.send as u32,
        }
    }

    // Whether a transfer the other clocks in normal mode shifts through this console.
    fn armed(&self) -> bool {
        matches!(self.mode(), Mode::Normal8 | Mode::Normal32)
            && self.siocnt & (START | INTERNAL) == START
    }
}

/// What the cable does to a console at a time it was told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// A normal-mode transfer ends, shifting in `incoming`, whichever console clocked it.
    Done { incoming: u32 },
    /// A multi-player transfer the parent started reaches this child.
    Busy,
    /// A multi-player transfer ends with every console's halfword.
    MultiDone { values: [u16; 4] },
}

/// The cable as one console sees it.
#[derive(Clone)]
pub struct Wired {
    pub player: u8,
    /// This console's clock when the cable's shared time was 0.
    pub base: u64,
    /// This console's registers, each time they changed, in shared time.
    pub log: Vec<(u64, Regs)>,
    /// Every console's, by player, as far as each has run, copied in before this one runs:
    /// this one's own is left empty.
    pub peers: Vec<Vec<(u64, Regs)>>,
    /// The level of SO, which writes with the start bit clear set.
    so: bool,
    /// A child's start/busy bit, which only the parent's transfer sets.
    busy: bool,
    /// The multi-player ID, from the first transfer on.
    id: u16,
    /// When a transfer this console clocks started, in shared time, until the cable has taken
    /// it up: the console stops there.
    pub started: Option<u64>,
    /// What comes, with when in this console's clock.
    pub due: Vec<(u64, Action)>,
    /// The other's SO over a stretch of shared time, known before its registers show it: a
    /// normal-mode transfer this console clocked ends, and the other's SO goes as it asked,
    /// at once, though word of it comes `LATENCY` later.
    pub peer_so: Option<(u64, u64, bool)>,
    /// This console's Wireless Adapter, which has the port instead once the game resets it.
    pub adapter: Option<Box<Adapter>>,
}

impl Wired {
    /// On a cable of `players` consoles in all.
    pub fn new(player: u8, players: usize, base: u64, regs: Regs) -> Self {
        let so = regs.siocnt & SO != 0;
        Self {
            player,
            base,
            log: vec![(0, Regs { so, ..regs })],
            peers: vec![Vec::new(); players],
            so,
            busy: false,
            id: 0,
            started: None,
            due: Vec::new(),
            peer_so: None,
            adapter: None,
        }
    }

    /// The adapter, while the port as set talks to it.
    pub fn adapter_for(&self, siocnt: u16, rcnt: u16) -> Option<&Adapter> {
        self.adapter.as_deref().filter(|adapter| adapter.takes(siocnt, rcnt))
    }

    /// When the first of what comes is due, in this console's clock.
    pub fn next_due(&self) -> Option<u64> {
        let adapter = self.adapter.as_ref().and_then(|a| a.next_event()).map(|at| at + self.base);
        self.due.iter().map(|&(at, _)| at).chain(adapter).min()
    }

    /// Takes the first of what comes, if due by `at`.
    pub fn take_due(&mut self, at: u64) -> Option<Action> {
        let (index, _) = self
            .due
            .iter()
            .enumerate()
            .filter(|(_, (when, _))| *when <= at)
            .min_by_key(|(i, (when, _))| (*when, *i))?;
        Some(self.due.remove(index).1)
    }

    /// The registers as a write left them, with `written` what each holds now.
    pub fn note(&mut self, now: u64, written: impl Fn(usize) -> u16) {
        let siocnt = written(SIOCNT);
        if siocnt & START == 0 || sio::mode(siocnt, written(0x134)) == Mode::Multi {
            self.so = siocnt & SO != 0;
        }
        let mut regs = Regs {
            data: [0, 2, 4, 6].map(|i| written(0x120 + i)),
            siocnt,
            send: written(0x12A),
            rcnt: written(0x134),
            so: self.so,
        };
        if self.adapter_for(siocnt, regs.rcnt).is_some() {
            // To the cable, a port put to general purpose use.
            regs = Regs { rcnt: 0x8000, ..Regs::default() };
        }
        let at = now - self.base;
        match self.log.last_mut() {
            Some((when, last)) if *when == at => *last = regs,
            _ => self.log.push((at, regs)),
        }
    }

    /// Whether this console starts a transfer of its own by writing `siocnt` over `old`.
    pub fn starts(&self, old: u16, siocnt: u16, rcnt: u16) -> bool {
        // Armed for the other side's clock, it has none under way: the games' Wireless Adapter
        // library arms the port so, then turns to its own clock.
        let clocking = sio::mode(old, rcnt) == Mode::Multi || old & INTERNAL != 0;
        if old & START != 0 && clocking || siocnt & START == 0 {
            return false;
        }
        match sio::mode(siocnt, rcnt) {
            Mode::Normal8 | Mode::Normal32 => siocnt & INTERNAL != 0,
            Mode::Multi => self.player == 0,
            _ => false,
        }
    }

    /// What SIOCNT written as `siocnt` holds, with the bits a child may not set kept.
    pub fn written(&self, siocnt: u16, rcnt: u16) -> u16 {
        if self.player != 0 && sio::mode(siocnt, rcnt) == Mode::Multi {
            siocnt & !START | if self.busy { START } else { 0 }
        } else {
            siocnt
        }
    }

    /// SIOCNT as read at `now`, from `read` what the port alone would give.
    pub fn read_siocnt(&self, now: u64, read: u16, written: u16, rcnt: u16) -> u16 {
        let shared = now - self.base;
        if let Some(adapter) = self.adapter_for(written, rcnt) {
            return read & !SI | if adapter.si(shared) { SI } else { 0 };
        }
        let seen = shared.saturating_sub(LATENCY);
        match sio::mode(written, rcnt) {
            Mode::Normal8 | Mode::Normal32 => {
                let peer = partner(self.player).and_then(|p| self.peers.get(p as usize));
                let peer = peer.and_then(|log| regs_at(log, seen));
                let high = match self.peer_so {
                    Some((from, until, so)) if (from..until).contains(&shared) => so,
                    _ => peer.is_none_or(|peer| {
                        !matches!(peer.mode(), Mode::Normal8 | Mode::Normal32) || peer.so
                    }),
                };
                read & !SI | if high { SI } else { 0 }
            }
            Mode::Multi => {
                // SD stays high only while every console holds multi-player mode.
                let ready = (0..self.peers.len())
                    .filter(|&p| p != self.player as usize)
                    .all(|p| regs_at(&self.peers[p], seen).is_some_and(|r| r.mode() == Mode::Multi));
                let child = if self.player != 0 { SI } else { 0 };
                read & !(SI | SD | 0x30 | ERROR)
                    | child
                    | if ready { SD } else { 0 }
                    | self.id << 4
            }
            _ => read,
        }
    }

    /// Carries out `action`, giving the register writes it makes, as (offset, value), and
    /// whether it asks for an interrupt.
    pub fn act(&mut self, action: Action, written: impl Fn(usize) -> u16) -> (Vec<(usize, u16)>, bool) {
        let siocnt = written(SIOCNT);
        let rcnt = written(0x134);
        let irq = siocnt & sio::IRQ != 0;
        match action {
            Action::Done { incoming } => {
                if siocnt & START == 0 {
                    return (Vec::new(), false);
                }
                (sio::finish(siocnt, rcnt, incoming, written), irq)
            }
            Action::Busy => {
                if sio::mode(siocnt, rcnt) != Mode::Multi {
                    return (Vec::new(), false);
                }
                self.busy = true;
                let mut writes: Vec<_> = (0..4).map(|i| (0x120 + i * 2, 0xFFFF)).collect();
                writes.push((SIOCNT, siocnt | START));
                (writes, false)
            }
            Action::MultiDone { values } => {
                let was = self.busy || self.player == 0 && siocnt & START != 0;
                self.busy = false;
                if sio::mode(siocnt, rcnt) != Mode::Multi || !was {
                    return (Vec::new(), false);
                }
                self.id = self.player as u16;
                let mut writes: Vec<_> =
                    (0..4).map(|i| (0x120 + i * 2, values[i])).collect();
                writes.push((SIOCNT, siocnt & !START));
                (writes, irq)
            }
        }
    }

    /// Drops what neither console can look back to any more, everything before `before` but
    /// the entry in force then.
    pub fn trim(&mut self, before: u64) {
        let keep = self.log.partition_point(|&(at, _)| at <= before);
        if keep > 1 {
            self.log.drain(..keep - 1);
        }
    }
}

/// The registers in force at `at` by `log`.
pub fn regs_at(log: &[(u64, Regs)], at: u64) -> Option<Regs> {
    let index = log.partition_point(|&(when, _)| when <= at);
    log.get(index.checked_sub(1)?).map(|&(_, regs)| regs)
}

/// The console that normal mode links `player` with: 0 and 1 with each other, the rest with
/// none.
pub fn partner(player: u8) -> Option<u8> {
    (player < 2).then_some(player ^ 1)
}

/// How long a transfer started with `regs` takes to its end, in cycles, `sending` consoles
/// taking their turn in a multi-player one.
pub fn duration(regs: &Regs, sending: usize) -> u64 {
    match regs.mode() {
        Mode::Normal8 | Mode::Normal32 => {
            sio::transfer_cycles(regs.siocnt | INTERNAL | START, regs.rcnt).unwrap_or(0)
        }
        // A start bit, 16 data bits and a stop bit for each console that sends, a pause of
        // two bits' time between them (a guess: GBATEK doesn't know how long) and, short of
        // four, a wait of four for the next that never answers.
        _ => {
            let baud = [9600, 38400, 57600, 115200][(regs.siocnt & 3) as usize];
            let n = sending as u64;
            let bits = 18 * n + 2 * (n - 1) + if n < 4 { 4 } else { 0 };
            bits * crate::system::CLOCK_HZ as u64 / baud
        }
    }
}

/// What a transfer does to every console, in shared time.
pub struct Transfer {
    /// The end of it for the console that clocked it.
    pub mine: (u64, Action),
    /// What reaches each of the others, by player.
    pub theirs: Vec<(u8, Vec<(u64, Action)>)>,
    /// The other's SO as the one that clocked it finds it at the end: see `Wired::peer_so`.
    pub peer_so: Option<(u64, u64, bool)>,
}

/// What a transfer that `master`'s console started at `at` does, with every console's
/// registers then, by player.
pub fn transfer(master: u8, at: u64, regs: &[Regs]) -> Transfer {
    let clocking = &regs[master as usize];
    match clocking.mode() {
        Mode::Multi => {
            // Each child in turn sends after the one before it, down the chain until one isn't
            // in multi-player mode; every child in the mode hears the whole of it.
            let mut values = [0xFFFF; 4];
            values[master as usize] = clocking.send;
            let mut sending = 1;
            for (player, child) in regs.iter().enumerate().skip(1) {
                if child.mode() != Mode::Multi {
                    break;
                }
                values[player] = child.send;
                sending += 1;
            }
            let length = duration(clocking, sending);
            // What reaches the others comes no sooner than the latency lets it.
            let later = at + length.max(LATENCY + 1);
            let done = Action::MultiDone { values };
            let theirs = (0..regs.len())
                .filter(|&p| p != master as usize && regs[p].mode() == Mode::Multi)
                .map(|p| (p as u8, vec![(at + LATENCY, Action::Busy), (later, done)]))
                .collect();
            Transfer {
                mine: (at + length, done),
                theirs,
                peer_so: None,
            }
        }
        mode => {
            let length = duration(clocking, 1);
            let later = at + length.max(LATENCY + 1);
            let mask = if mode == Mode::Normal32 { u32::MAX } else { 0xFF };
            let partner = partner(master);
            let other = partner
                .and_then(|p| regs.get(p as usize))
                .filter(|other| other.armed());
            let incoming = other.map_or(mask, |other| other.outgoing() & mask);
            let theirs = match other {
                Some(_) => {
                    let incoming = clocking.outgoing() & mask;
                    vec![(partner.unwrap(), vec![(later, Action::Done { incoming })])]
                }
                None => Vec::new(),
            };
            let so = other.map(|other| (at + length, later + LATENCY, other.siocnt & SO != 0));
            Transfer {
                mine: (at + length, Action::Done { incoming }),
                theirs,
                peer_so: so,
            }
        }
    }
}
