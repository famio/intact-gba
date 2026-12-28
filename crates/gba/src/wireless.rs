//! The Wireless Adapter (AGB-015) and the radio between several of them.
//!
//! The adapter hangs on the serial port in 32-bit normal mode. After a reset, by a pulse on SD,
//! it trades the word NINTENDO with the game, and then takes commands, 0x9966nncc and nn words,
//! each answered by 0x9966nncc+0x80 and its own words. Between words the two signal over SI and
//! SO that they are ready for the next. A command that waits turns the clock over to the
//! adapter, which then sends the game a command of its own once it has something to tell.
//!
//! On the air a host sends packets, each with who is linked to it and what its game broadcasts,
//! and each client answers every one in its turn; only a host's sending lets a client's data
//! cross. Nothing is lost on the way here, and so nothing is sent again but to a client gone.
//!
//! From GBATEK, the notes in afska's gba-link-connection (docs/wireless_adapter.md), davidgfnet's
//! gba-rfu-docs, and what games expect of it. What none of them says is marked as
//! a guess.
//!
//! Times are the cable's shared ones, in cycles: see `wire`.

use crate::sio::{self, Mode};
use crate::wire::{INTERNAL, START};
use crate::system::{CLOCK_HZ, CYCLES_PER_FRAME};

#[cfg(test)]
#[path = "wireless_tests.rs"]
mod tests;

const SO: u16 = 1 << 3;
/// SD put out, and high, in general purpose mode.
const SD_HIGH: u16 = 0x8022;
const NOTHING: u32 = 0x8000_0000;
const COMMAND: u32 = 0x9966;
const REFUSED: u32 = 0x9966_01EE;
/// Refused for the state the adapter is in, and for a command it doesn't have.
const WRONG_STATE: u32 = 1;
const UNKNOWN: u32 = 2;
const LOGIN: [u16; 5] = [0x494E, 0x544E, 0x4E45, 0x4F44, 0x8001];
/// What an adapter answers to being asked its version.
const VERSION: u32 = 0x0083_0117;

const fn us(us: u64) -> u64 {
    us * CLOCK_HZ as u64 / 1_000_000
}

/// How long the adapter takes to answer a change of SO with one of SI (a guess).
const ANSWER: u64 = us(10);
/// To be ready for the next word, and for it once a command came whole (guesses: about 40 us
/// go by between words).
const READY: u64 = us(20);
const CARRY_OUT: u64 = us(60);
/// How long it waits for the game to go on with the signals between words.
const GIVE_UP: u64 = us(800);
/// How long after the game is ready for a word the adapter clocks it, and how long that takes.
const CLOCKED_AFTER: u64 = us(20);
const CLOCKED: u64 = 32 * 8;
/// How long a command may stop between words before the next one starts a new one (a guess; the
/// games' library starts over after 130 ms).
const STALE: u64 = us(60_000);

/// A host sends at the start of one of these, six a frame.
const MASTER_FRAME: u64 = CYCLES_PER_FRAME as u64 / 6;
/// A host with nothing to send still sends a packet this often.
const BEACON: u64 = 24 * MASTER_FRAME;
/// From a packet's start until the clients have it, whatever its length.
const HOST_AIR: u64 = us(308);
/// From there until client 0's answer has come, and between one client's and the next's.
const ANSWER_AIR: u64 = us(102);
const TURN: u64 = us(76);
/// From a packet's start until every answer has come.
const ALL_ANSWERED: u64 = us(660);
/// How long a host unheard stays in a search's list.
const FORGET: u64 = 3 * CLOCK_HZ as u64;

const CLIENTS: usize = 4;
/// What a search lists at once.
const LISTED: usize = 4;
const HOST_BYTES: usize = 87;
const CLIENT_BYTES: usize = 16;
/// The next slot of a host that takes no more clients.
const FULL: u8 = 0xFF;

/// What one adapter sends and all the others hear.
#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    Host {
        id: u16,
        /// The clients linked, 0 where none is, and the slot for the next.
        slots: [u16; CLIENTS],
        next: u8,
        /// What the game broadcasts of itself.
        game: [u32; 6],
        /// Counts packets with data, 0 for one with none.
        seq: u8,
        data: Vec<u8>,
    },
    Client {
        id: u16,
        host: u16,
        slot: u8,
        /// That of the packet it answers.
        seq: u8,
        /// Whether it asks for the slot, rather than having it.
        joins: bool,
        data: Vec<u8>,
    },
}

/// A host heard in a search.
#[derive(Clone, Debug)]
struct Found {
    id: u16,
    next: u8,
    game: [u32; 6],
    heard: u64,
}

#[derive(Clone, Debug)]
enum Role {
    Idle,
    Host { open: bool },
    Searching { found: Vec<Found> },
    /// Joining a host, `full` once it had no room.
    Connecting { host: u16, full: bool },
    /// Taking up a link that was lost, as the client `id` still in the host's `slot`.
    Recovering { host: u16, slot: u8, gone: bool },
    Client { host: u16, slot: u8 },
}

/// What a host sends until every client has it.
#[derive(Clone, Debug)]
struct Sending {
    seq: u8,
    data: Vec<u8>,
    /// Clients that have it.
    reached: u8,
    /// Times sent.
    times: u32,
}

#[derive(Clone, Debug)]
struct Radio {
    player: u8,
    role: Role,
    id: u16,
    ids: u32,
    config: u32,
    game: [u32; 6],
    slots: [u16; CLIENTS],
    /// When each client was last heard, or for a client its host in its slot.
    heard: [u64; CLIENTS],
    sending: Option<Sending>,
    seq: u8,
    /// The last packet with data on the air, and the clients whose answers to it came.
    asked: (u8, u8),
    /// When a host next sends, and when the answers to what it sent are all in.
    send_at: Option<u64>,
    answered_at: Option<u64>,
    /// A last packet from a host that let its last clients go.
    farewell: Option<Packet>,
    /// The bytes last given to send; a send that gives fewer than it asks for sends the rest
    /// as they were left.
    buffer: [u8; HOST_BYTES + 1],
    /// How many of them went out last.
    sent: usize,
    /// A client's bytes, for the host's next packet, and its answer to the last one.
    waiting: Option<Vec<u8>>,
    answer: Vec<u8>,
    /// What came for the game: from the host, or from each client.
    came: [Vec<u8>; CLIENTS],
    /// What to tell the game once it waits: that data came or was sent, with a word for the
    /// clients it didn't reach, and that the link ended.
    news: Option<Option<u32>>,
    ended: Option<u32>,
    outbox: Vec<(u64, Packet)>,
}

impl Radio {
    fn new(player: u8) -> Self {
        Self {
            player,
            role: Role::Idle,
            id: 0,
            ids: 0,
            config: 0,
            game: [0; 6],
            slots: [0; CLIENTS],
            heard: [0; CLIENTS],
            sending: None,
            seq: 0,
            asked: (0, 0),
            send_at: None,
            answered_at: None,
            farewell: None,
            buffer: [0; HOST_BYTES + 1],
            sent: 0,
            waiting: None,
            answer: Vec::new(),
            came: Default::default(),
            news: None,
            ended: None,
            outbox: Vec::new(),
        }
    }

    /// Back to as after a reset, but for the count of IDs and what is on its way out: a host
    /// that lets its clients go and stops at once still gets to say so (a guess).
    fn reset(&mut self) {
        *self = Self {
            ids: self.ids,
            send_at: self.send_at.filter(|_| self.farewell.is_some()),
            farewell: self.farewell.take(),
            outbox: std::mem::take(&mut self.outbox),
            ..Self::new(self.player)
        };
    }

    /// A new ID, like none of the other adapters'.
    fn new_id(&mut self, now: u64) -> u16 {
        self.ids += 1;
        let mixed = (now ^ (self.ids as u64) << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // The player's own two bits keep it apart from the rest, and the bit above from 0.
        (mixed >> 48) as u16 & !7 | 4 | self.player as u16
    }

    fn serving(&self) -> bool {
        matches!(self.role, Role::Host { .. })
    }

    /// How long before one unheard is lost.
    fn patience(&self) -> u64 {
        ((self.config >> 19 & 3) as u64 + 1) * CLOCK_HZ as u64
    }

    fn room(&self) -> usize {
        CLIENTS - (self.config >> 16 & 3) as usize
    }

    /// The slot the next client gets.
    fn next_slot(&self) -> u8 {
        if !matches!(self.role, Role::Host { open: true }) {
            return FULL;
        }
        let free = self.slots[..self.room()].iter().position(|&id| id == 0);
        free.map_or(FULL, |slot| slot as u8)
    }

    fn linked(&self) -> u8 {
        (0..CLIENTS).filter(|&s| self.slots[s] != 0).fold(0, |bits, s| bits | 1 << s)
    }

    /// The clients linked but unheard for too long.
    fn lost(&self, now: u64) -> u8 {
        let patience = self.patience();
        (0..CLIENTS)
            .filter(|&s| self.slots[s] != 0 && now >= self.heard[s] + patience)
            .fold(0, |bits, s| bits | 1 << s)
    }

    /// From 0xFF, heard by when it should be, to 0, lost.
    fn signal(&self, slot: usize, now: u64) -> u32 {
        let late = now.saturating_sub(self.heard[slot]).saturating_sub(2 * BEACON);
        let most = self.patience() - 2 * BEACON;
        (0xFF * most.saturating_sub(late) / most) as u32
    }

    /// The first of the times this adapter may send, after `now`.
    fn turn(&self, now: u64) -> u64 {
        // Each adapter counts its own time.
        let own = self.player as u64 * (MASTER_FRAME / 4);
        (now + MASTER_FRAME - own % MASTER_FRAME) / MASTER_FRAME * MASTER_FRAME + own % MASTER_FRAME
    }

    fn send_soon(&mut self, now: u64) {
        let turn = self.turn(now.max(self.answered_at.unwrap_or(0)));
        self.send_at = Some(self.send_at.map_or(turn, |at| at.min(turn)));
    }

    /// How many bytes `header`, as the game puts it before data, asks to send, if it is right for
    /// a host or a client in its slot.
    fn bytes_to_send(&self, header: u32) -> Option<usize> {
        let (shift, most) = match self.role {
            Role::Client { slot, .. } => (8 + 5 * slot as u32, CLIENT_BYTES),
            _ => (0, HOST_BYTES),
        };
        let bytes = (header >> shift) as usize;
        ((1..=most).contains(&bytes) && header & ((1 << shift) - 1) == 0).then_some(bytes)
    }

    /// Takes data to send, `words` with a header first; a wrong one sends nothing.
    fn give(&mut self, words: &[u32], now: u64) {
        let Some((&header, words)) = words.split_first() else {
            return;
        };
        let Some(bytes) = self.bytes_to_send(header) else {
            return;
        };
        let given = words.iter().flat_map(|w| w.to_le_bytes());
        self.buffer.iter_mut().zip(given).for_each(|(into, byte)| *into = byte);
        self.sent = bytes;
        if self.serving() {
            self.send(now);
        } else {
            self.waiting = Some(self.buffer[..bytes].to_vec());
        }
    }

    /// Sends the clients what the game last gave, in place of anything still on its way.
    fn send(&mut self, now: u64) {
        self.seq = if self.seq == 0xFF { 1 } else { self.seq + 1 };
        self.sending = Some(Sending {
            seq: self.seq,
            data: self.buffer[..self.sent].to_vec(),
            reached: 0,
            times: 0,
        });
        self.news = None;
        self.send_soon(now);
    }

    fn next_event(&self) -> Option<u64> {
        let lost = match self.role {
            Role::Client { slot, .. } => Some(self.heard[slot as usize] + self.patience()),
            _ => None,
        };
        [self.send_at, self.answered_at, lost].into_iter().flatten().min()
    }

    /// Does what is due at `at`, and no later.
    fn run(&mut self, at: u64) {
        if self.answered_at == Some(at) {
            self.answered_at = None;
            self.close_round(at);
        } else if self.send_at == Some(at) {
            self.send_at = None;
            self.transmit(at);
        } else if let Role::Client { slot, .. } = self.role {
            if at >= self.heard[slot as usize] + self.patience() {
                self.leave(1 << slot | 1 << 8);
            }
        }
    }

    // A host's packet.
    fn transmit(&mut self, at: u64) {
        if let Some(last) = self.farewell.take() {
            self.outbox.push((at + HOST_AIR, last));
        }
        if !self.serving() {
            return;
        }
        let (seq, data) = match &mut self.sending {
            Some(sending) => {
                sending.times += 1;
                (sending.seq, sending.data.clone())
            }
            None => (0, Vec::new()),
        };
        if seq != self.asked.0 && seq != 0 {
            self.asked = (seq, 0);
        }
        let packet = self.packet(seq, data);
        self.outbox.push((at + HOST_AIR, packet));
        self.answered_at = Some(at + ALL_ANSWERED);
        self.send_at = Some(at + BEACON);
    }

    fn packet(&self, seq: u8, data: Vec<u8>) -> Packet {
        Packet::Host {
            id: self.id,
            slots: self.slots,
            next: self.next_slot(),
            game: self.game,
            seq,
            data,
        }
    }

    // The clients have answered a host's packet, or had the time to.
    fn close_round(&mut self, at: u64) {
        let Some(sending) = &self.sending else {
            return;
        };
        // What was given to send since, its turn is still to come.
        if sending.times == 0 {
            return;
        }
        let missed = self.linked() & !sending.reached;
        let lost = self.lost(at);
        // Above 128, once.
        let most = match self.config >> 8 & 0xFF {
            0 => u32::MAX,
            times @ 1..=128 => times,
            _ => 1,
        };
        if missed & !lost != 0 && sending.times < most {
            self.send_soon(at);
            return;
        }
        let word = sending.reached as u32 | (lost as u32) << 8;
        self.sending = None;
        self.news = Some((missed != 0).then_some(word));
    }

    /// A packet comes in, whole at `at`.
    fn hear(&mut self, packet: Packet, at: u64) {
        match packet {
            Packet::Host { id, slots, next, game, seq, data } => {
                self.hear_host(id, slots, next, game, seq, data, at)
            }
            Packet::Client { id, host, slot, seq, joins, data } => {
                if host != self.id || !self.serving() {
                    return;
                }
                if !joins {
                    self.hear_client(id, slot, seq, data, at);
                } else if self.next_slot() == slot {
                    self.forget(slot as usize);
                    self.slots[slot as usize] = id;
                    self.heard[slot as usize] = at;
                }
            }
        }
    }

    fn hear_client(&mut self, id: u16, slot: u8, seq: u8, data: Vec<u8>, at: u64) {
        let s = slot as usize;
        if self.slots[s] != id {
            return;
        }
        self.heard[s] = at;
        // An answer to a packet sent again repeats the first one's data.
        if seq != 0 && seq == self.asked.0 && self.asked.1 & 1 << s == 0 {
            self.asked.1 |= 1 << s;
            if !data.is_empty() {
                self.came[s] = data;
            }
        }
        if let Some(sending) = self.sending.as_mut().filter(|sending| sending.seq == seq) {
            sending.reached |= 1 << s;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn hear_host(
        &mut self,
        id: u16,
        slots: [u16; CLIENTS],
        next: u8,
        game: [u32; 6],
        seq: u8,
        data: Vec<u8>,
        at: u64,
    ) {
        let own = self.id;
        let listed = slots.iter().position(|&client| client == own);
        match &mut self.role {
            Role::Searching { found } => {
                let host = Found { id, next, game, heard: at };
                match found.iter_mut().find(|f| f.id == id) {
                    Some(known) => *known = host,
                    None => found.push(host),
                }
            }
            Role::Connecting { host, full } if *host == id => match listed {
                Some(slot) => self.join(id, slot as u8, at),
                None if next == FULL => *full = true,
                None => {
                    *full = false;
                    self.reply(id, next, seq, true, Vec::new(), at);
                }
            },
            Role::Recovering { host, slot, gone } if *host == id => {
                if listed == Some(*slot as usize) {
                    let slot = *slot;
                    self.join(id, slot, at);
                } else {
                    *gone = true;
                }
            }
            Role::Client { host, slot } if *host == id => {
                let slot = *slot;
                if listed != Some(slot as usize) {
                    self.leave(1 << slot);
                    return;
                }
                self.heard[slot as usize] = at;
                if seq == 0 {
                    self.reply(id, slot, seq, false, Vec::new(), at);
                    return;
                }
                if seq != self.seq {
                    self.seq = seq;
                    self.came[0] = data;
                    self.news = Some(None);
                    self.answer = self.waiting.take().unwrap_or_default();
                }
                self.reply(id, slot, seq, false, self.answer.clone(), at);
            }
            _ => {}
        }
    }

    fn reply(&mut self, host: u16, slot: u8, seq: u8, joins: bool, data: Vec<u8>, at: u64) {
        let comes = at + ANSWER_AIR + TURN * slot as u64;
        self.outbox.push((comes, Packet::Client { id: self.id, host, slot, seq, joins, data }));
    }

    // A client's host has it in `slot`.
    fn join(&mut self, host: u16, slot: u8, at: u64) {
        self.role = Role::Client { host, slot };
        self.heard[slot as usize] = at;
        self.seq = 0;
        self.waiting = None;
        self.came = Default::default();
        self.news = None;
        self.ended = None;
        self.reply(host, slot, 0, false, Vec::new(), at);
    }

    // A client's link ends, `word` telling the game which and whether it was lost.
    fn leave(&mut self, word: u32) {
        self.role = Role::Idle;
        self.waiting = None;
        self.news = None;
        self.ended = Some(word);
    }

    fn list(&self) -> Vec<u32> {
        let linked = (0..CLIENTS).filter(|&s| self.slots[s] != 0);
        linked.map(|s| self.slots[s] as u32 | (s as u32) << 16).collect()
    }

    /// What a joining game is told: its ID and slot, or how far it got.
    fn joined(&self) -> u32 {
        match self.role {
            Role::Client { slot, .. } => self.id as u32 | (slot as u32) << 16,
            // Refused by a host that takes no more, with any slot but 0-3 (a guess).
            Role::Connecting { full: true, .. } => 0x0204_0000,
            _ => 0x0100_0000,
        }
    }

    // 0 once taken up, 1 when it can't be, and 2 (a guess) until then.
    fn recovered(&self) -> u32 {
        match self.role {
            Role::Client { .. } => 0,
            Role::Recovering { gone: false, .. } => 2,
            _ => 1,
        }
    }

    // Frees a client's slot of all that was its, so that the next one there starts afresh.
    fn forget(&mut self, slot: usize) {
        self.slots[slot] = 0;
        self.came[slot].clear();
        self.asked.1 &= !(1 << slot);
        if let Some(sending) = &mut self.sending {
            sending.reached &= !(1 << slot);
        }
    }

    /// Lets the clients in `which` go.
    fn drop_clients(&mut self, which: u8, now: u64) {
        for s in (0..CLIENTS).filter(|s| which >> s & 1 != 0) {
            self.forget(s);
        }
        self.send_soon(now);
        self.stop_if_alone();
    }

    // A host that neither takes clients nor has any isn't one.
    fn stop_if_alone(&mut self) {
        if matches!(self.role, Role::Host { open: false }) && self.linked() == 0 {
            if self.send_at.is_some() {
                self.farewell = Some(self.packet(0, Vec::new()));
            }
            self.role = Role::Idle;
            self.sending = None;
            self.answered_at = None;
            self.news = None;
            self.id = 0;
        }
    }

    /// Carries out a command: the words to answer with, or why not.
    fn command(&mut self, command: u8, words: &[u32], now: u64) -> Result<Vec<u32>, u32> {
        let word = words.first().copied().unwrap_or(0);
        let mut answer = Vec::new();
        match command {
            // Hello.
            0x10 => self.reset(),
            // Signal levels.
            0x11 => {
                let level = match self.role {
                    Role::Host { .. } => (0..CLIENTS)
                        .filter(|&s| self.slots[s] != 0)
                        .fold(0, |levels, s| levels | self.signal(s, now) << (8 * s)),
                    Role::Client { slot, .. } => self.signal(slot as usize, now) << (8 * slot),
                    _ => 0,
                };
                answer.push(level);
            }
            0x12 => answer.push(VERSION),
            // State, slot and ID.
            0x13 => {
                let (state, slot) = match self.role {
                    Role::Idle => (0, 0),
                    Role::Host { open: false } => (1, 0),
                    Role::Host { open: true } => (2, 0),
                    Role::Searching { .. } => (3, 0),
                    Role::Connecting { .. } | Role::Recovering { .. } => (4, 0),
                    Role::Client { slot, .. } => (5, 1 << slot),
                };
                let id = if matches!(state, 1 | 2 | 5) { self.id as u32 } else { 0 };
                answer.push(id | slot << 16 | state << 24);
            }
            0x14 => {
                answer.push(self.next_slot() as u32);
                if self.serving() {
                    answer.extend(self.list());
                }
            }
            // What was set up, with a last word nobody knows the meaning of.
            0x15 => {
                if self.serving() {
                    answer.extend(self.game);
                    answer.push(self.config);
                } else {
                    answer.extend([0; 6]);
                }
                answer.push(0x101);
            }
            // What to broadcast.
            0x16 => self.game.iter_mut().zip(words).for_each(|(into, &word)| *into = word),
            // Set up; one of the values for the channels isn't one.
            0x17 => {
                if word >> 22 & 3 == 2 {
                    return Err(WRONG_STATE);
                }
                self.config = word;
            }
            // Hosts, open to clients.
            0x19 => {
                match self.role {
                    Role::Idle => {
                        self.id = self.new_id(now);
                        self.slots = [0; CLIENTS];
                        self.came = Default::default();
                        self.seq = 0;
                        self.asked = (0, 0);
                        self.news = None;
                        self.ended = None;
                        self.sent = 0;
                    }
                    Role::Host { .. } => {}
                    _ => return Err(WRONG_STATE),
                }
                self.role = Role::Host { open: true };
                self.send_soon(now);
            }
            // Who has linked, and with 0x1B taking no more.
            0x1A | 0x1B => {
                if !matches!(self.role, Role::Host { open: true }) {
                    return Err(WRONG_STATE);
                }
                answer = self.list();
                if command == 0x1B {
                    self.role = Role::Host { open: false };
                    self.stop_if_alone();
                }
            }
            // Searches for hosts.
            0x1C => match self.role {
                Role::Idle | Role::Searching { .. } => {
                    self.role = Role::Searching { found: Vec::new() };
                }
                _ => return Err(WRONG_STATE),
            },
            // The hosts found, and with 0x1E the end of it.
            0x1D | 0x1E => {
                let Role::Searching { found } = &mut self.role else {
                    return Err(WRONG_STATE);
                };
                found.retain(|host| now < host.heard + FORGET);
                for host in found.iter().take(LISTED) {
                    answer.push(host.id as u32 | (host.next as u32) << 16);
                    answer.extend(host.game);
                }
                if command == 0x1E {
                    self.role = Role::Idle;
                }
            }
            // Joins a host.
            0x1F => {
                if !matches!(self.role, Role::Idle | Role::Connecting { .. }) {
                    return Err(WRONG_STATE);
                }
                self.id = self.new_id(now);
                self.role = Role::Connecting { host: word as u16, full: false };
            }
            // How far that is, and with 0x21 the end of it.
            0x20 | 0x21 => {
                if !matches!(self.role, Role::Connecting { .. } | Role::Client { .. }) {
                    return Err(WRONG_STATE);
                }
                answer.push(self.joined());
                if command == 0x21 && matches!(self.role, Role::Connecting { .. }) {
                    self.role = Role::Idle;
                }
            }
            // Sends data; 0x25 and 0x35 wait too.
            0x24 | 0x25 | 0x35 => {
                if !matches!(self.role, Role::Host { .. } | Role::Client { .. }) {
                    return Err(WRONG_STATE);
                }
                self.give(words, now);
            }
            // The data that came.
            0x26 => {
                let client = !self.serving();
                let counts = self.came.iter().enumerate().fold(0, |counts, (s, data)| {
                    let shift = if client { 0 } else { 8 + 5 * s };
                    counts | (data.len() as u32) << shift
                });
                let bytes: Vec<u8> = self.came.iter_mut().flat_map(std::mem::take).collect();
                if counts != 0 {
                    answer.push(counts);
                    answer.extend(bytes.chunks(4).map(|chunk| {
                        chunk.iter().rev().fold(0, |word, &byte| word << 8 | byte as u32)
                    }));
                }
                if client {
                    self.news = None;
                }
            }
            0x27 => {}
            // Lets clients go, or a client leaves.
            0x30 => match self.role {
                Role::Host { .. } => self.drop_clients(word as u8 & 0xF, now),
                Role::Client { slot, .. } => {
                    if word >> slot & 1 != 0 {
                        self.leave(0);
                        self.ended = None;
                    }
                }
                _ => return Err(WRONG_STATE),
            },
            // Takes up a lost link: this one's old ID and the host's, and its slot.
            0x32 => {
                if !matches!(self.role, Role::Idle) {
                    return Err(WRONG_STATE);
                }
                let slots = words.get(1).copied().unwrap_or(0) & 0xF;
                self.id = word as u16;
                self.role = Role::Recovering {
                    host: (word >> 16) as u16,
                    slot: slots.trailing_zeros().min(3) as u8,
                    gone: slots == 0,
                };
            }
            0x33 | 0x34 => {
                if !matches!(self.role, Role::Recovering { .. } | Role::Client { .. }) {
                    return Err(WRONG_STATE);
                }
                // Given up on before it could, it failed.
                let how = self.recovered();
                answer.push(if command == 0x34 { how.min(1) } else { how });
                if command == 0x34 && matches!(self.role, Role::Recovering { .. }) {
                    self.role = Role::Idle;
                }
            }
            // A host sends what it last sent again, and waits.
            0x37 => {
                if self.serving() && self.sent != 0 {
                    self.send(now);
                }
            }
            // There, but nobody knows what for.
            0x18 | 0x31 | 0x38 | 0x39 => {}
            // Sleeps until the next reset.
            0x3D => self.reset(),
            _ => return Err(UNKNOWN),
        }
        Ok(answer)
    }

    /// The command to send a waiting game, once there is something to tell it.
    fn tell(&mut self) -> Option<Vec<u32>> {
        if let Some(word) = self.ended.take() {
            return Some(vec![0x9966_0129, word]);
        }
        let news = self.news.take()?;
        Some(match news {
            Some(word) => vec![0x9966_0128, word],
            None => vec![0x9966_0028],
        })
    }
}

/// Where the talk with the game stands.
#[derive(Clone, Debug, PartialEq)]
enum Talk {
    Login { step: usize, own: u16, inverse: u16 },
    /// A command, as far as it has come.
    Taking(Vec<u32>),
    /// The words to answer with and which is next; whether the clock is then the adapter's.
    Answering { words: Vec<u32>, next: usize, wait: bool },
    /// The clock is the adapter's, until this time if any.
    Waiting { until: Option<u64> },
    /// The adapter's command to the game and which word is next, one past the last for the
    /// game's answer.
    Telling { words: Vec<u32>, next: usize },
    /// The game answered that, and has the clock back after one more round of signals.
    GivingBack,
    Asleep,
}

/// A word being traded.
#[derive(Clone, Debug)]
struct Trade {
    end: u64,
    /// From the game and to it.
    out: u32,
    incoming: u32,
    /// Whether the game clocks it.
    by_game: bool,
    /// Whether the adapter was reset since it started, and so doesn't take it.
    cut: bool,
}

#[derive(Clone, Debug)]
pub struct Adapter {
    /// Whether the game reset it since it last put the port to other use.
    awake: bool,
    talk: Talk,
    trade: Option<Trade>,
    /// When the last word ended, and whether the game clocked it.
    last: u64,
    by_game: bool,
    /// SI's changes, in time, the first in force.
    si: Vec<(u64, bool)>,
    /// The port as the game set it: SO, and since when it waits for the adapter's clock.
    so: bool,
    armed: Option<u64>,
    /// Between words, whether SO is yet to go high and come back.
    signalling: bool,
    /// When the adapter next clocks a word.
    clock_at: Option<u64>,
    radio: Radio,
    inbox: Vec<(u64, u8, Packet)>,
}

impl Adapter {
    pub fn new(player: u8) -> Self {
        Self {
            awake: false,
            talk: Self::login(),
            trade: None,
            last: 0,
            by_game: true,
            si: vec![(0, false)],
            so: false,
            armed: None,
            signalling: false,
            clock_at: None,
            radio: Radio::new(player),
            inbox: Vec::new(),
        }
    }

    fn login() -> Talk {
        Talk::Login { step: 0, own: 0, inverse: 0 }
    }

    /// Whether the port as set talks to the adapter rather than the cable.
    pub fn takes(&self, siocnt: u16, rcnt: u16) -> bool {
        self.awake && sio::mode(siocnt, rcnt) == Mode::Normal32
    }

    /// SIOCNT and RCNT as a write at `now` left them.
    pub fn control(&mut self, now: u64, siocnt: u16, rcnt: u16) {
        match sio::mode(siocnt, rcnt) {
            Mode::Gpio => {
                if rcnt & SD_HIGH == SD_HIGH {
                    self.reset(now);
                }
                self.armed = None;
            }
            Mode::Normal32 if self.awake => {
                let so = siocnt & SO != 0;
                if so != self.so {
                    self.so = so;
                    self.so_changed(now);
                }
                let armed = siocnt & (START | INTERNAL) == START;
                self.armed = armed.then(|| self.armed.unwrap_or(now));
            }
            Mode::Normal8 | Mode::Normal32 => self.armed = None,
            _ => {
                self.awake = false;
                self.armed = None;
            }
        }
        self.plan_clock(now);
    }

    fn reset(&mut self, now: u64) {
        self.awake = true;
        self.talk = Self::login();
        // A word the game clocks goes on to its end in the game's port all the same.
        self.trade = self.trade.take().filter(|trade| trade.by_game);
        if let Some(trade) = &mut self.trade {
            trade.cut = true;
        }
        self.last = now;
        self.by_game = true;
        self.si = vec![(now, false)];
        self.so = false;
        self.signalling = false;
        self.radio.reset();
    }

    /// SI as the game reads it.
    pub fn si(&self, now: u64) -> bool {
        self.si.iter().rev().find(|&&(at, _)| at <= now).is_some_and(|&(_, high)| high)
    }

    // SI goes to `high` at `at`, in place of any change planned from then on.
    fn set_si(&mut self, now: u64, at: u64, high: bool) {
        self.si.retain(|&(when, _)| when < at);
        self.si.push((at, high));
        let in_force = self.si.iter().rposition(|&(when, _)| when <= now).unwrap_or(0);
        self.si.drain(..in_force);
    }

    fn so_changed(&mut self, now: u64) {
        if !self.signalling {
            return;
        }
        if !self.by_game {
            // After a word the adapter clocked, SI follows SO, up and down again.
            self.set_si(now, now + ANSWER, self.so);
            self.signalling = self.so;
            if !self.so && self.talk == Talk::GivingBack {
                self.talk = Talk::Taking(Vec::new());
            }
        } else if self.so {
            // After one the game did, SI went high, and goes low once the adapter is ready.
            let first = matches!(self.talk, Talk::Answering { next: 0, .. });
            let ready = if first { CARRY_OUT } else { READY };
            self.set_si(now, now.max(self.last + ANSWER) + ready, false);
            self.signalling = false;
        }
    }

    fn plan_clock(&mut self, now: u64) {
        let due = match (&self.talk, self.armed, &self.trade) {
            (Talk::Telling { .. }, Some(armed), None) => {
                // The signals between words come first, unless the game leaves them out.
                let from = if self.signalling && !self.by_game { self.last + GIVE_UP } else { self.last };
                Some(armed.max(from) + CLOCKED_AFTER)
            }
            _ => None,
        };
        self.clock_at = due.map(|at| at.max(now));
    }

    /// The game starts a word of its own, `out`, that takes `cycles`.
    pub fn clock(&mut self, now: u64, out: u32, cycles: u64) {
        let halfway = matches!(&self.talk, Talk::Taking(words) if !words.is_empty())
            || matches!(self.talk, Talk::Answering { .. });
        if halfway && now > self.last + STALE {
            self.talk = Talk::Taking(Vec::new());
        }
        // The game took the clock back.
        if matches!(self.talk, Talk::Waiting { .. } | Talk::Telling { .. } | Talk::GivingBack) {
            self.talk = Talk::Taking(Vec::new());
        }
        let incoming = match &self.talk {
            Talk::Login { own, inverse, .. } => (*own as u32) << 16 | *inverse as u32,
            Talk::Answering { words, next, .. } => words[*next],
            _ => NOTHING,
        };
        self.set_si(now, now, false);
        self.signalling = false;
        self.clock_at = None;
        self.trade = Some(Trade { end: now + cycles, out, incoming, by_game: true, cut: false });
    }

    /// When a word the game clocks ends, if one is under way.
    pub fn clocked_until(&self) -> Option<u64> {
        self.trade.as_ref().filter(|trade| trade.by_game).map(|trade| trade.end)
    }

    /// A packet from `player`'s adapter that comes whole at `at`.
    pub fn hear(&mut self, at: u64, player: u8, packet: Packet) {
        self.inbox.push((at, player, packet));
    }

    /// What this adapter sent since the last call, with when each comes to the others.
    pub fn take_sent(&mut self) -> Vec<(u64, Packet)> {
        std::mem::take(&mut self.radio.outbox)
    }

    /// When it next has something to do.
    pub fn next_event(&self) -> Option<u64> {
        let until = match self.talk {
            Talk::Waiting { until } => until,
            _ => None,
        };
        let heard = self.inbox.iter().map(|&(at, ..)| at).min();
        let traded = self.trade.as_ref().map(|trade| trade.end);
        [traded, self.clock_at, heard, self.radio.next_event(), until].into_iter().flatten().min()
    }

    /// Does the first thing due by `now`, `data` being what the game's data register holds: true
    /// when there was one, with a word that came whole for the game, if any.
    pub fn run(&mut self, now: u64, data: u32) -> (bool, Option<u32>) {
        let Some(at) = self.next_event().filter(|&at| at <= now) else {
            return (false, None);
        };
        let mut incoming = None;
        if let Some(trade) = self.trade.take_if(|trade| trade.end == at) {
            // The game may have put the port to other use since it waited for the word.
            incoming = Some(trade.incoming).filter(|_| trade.by_game || self.armed.is_some());
            if !trade.cut {
                self.last = at;
                self.by_game = trade.by_game;
                self.traded(at, &trade);
            }
            // A word taken disarms the port.
            self.armed = None;
        } else if self.clock_at == Some(at) {
            self.clock_at = None;
            let word = match &self.talk {
                Talk::Telling { words, next } => words.get(*next).copied().unwrap_or(NOTHING),
                _ => NOTHING,
            };
            self.set_si(at, at, false);
            self.trade = Some(Trade {
                end: at + CLOCKED,
                out: data,
                incoming: word,
                by_game: false,
                cut: false,
            });
        } else if let Some(index) = self.first_heard(at) {
            let (_, _, packet) = self.inbox.remove(index);
            // Asleep or before the login, its radio is off.
            if !matches!(self.talk, Talk::Login { .. } | Talk::Asleep) {
                self.radio.hear(packet, at);
            }
        } else if self.radio.next_event() == Some(at) {
            self.radio.run(at);
        } else if matches!(self.talk, Talk::Waiting { until: Some(until) } if until == at) {
            self.talk = Talk::Telling { words: vec![0x9966_0027], next: 0 };
        }
        if matches!(self.talk, Talk::Waiting { .. })
            && let Some(words) = self.radio.tell()
        {
            self.talk = Talk::Telling { words, next: 0 };
        }
        self.plan_clock(at);
        (true, incoming)
    }

    // The packet that comes at `at`, that of the lowest player first.
    fn first_heard(&self, at: u64) -> Option<usize> {
        let due = self.inbox.iter().enumerate().filter(|(_, (when, ..))| *when == at);
        due.min_by_key(|(i, (_, player, _))| (*player, *i)).map(|(i, _)| i)
    }

    // A word went each way.
    fn traded(&mut self, at: u64, trade: &Trade) {
        let word = trade.out;
        match &mut self.talk {
            Talk::Login { step, own, inverse } => {
                let (echo, theirs) = ((word >> 16) as u16, word as u16);
                // Each side's half goes on to the next pair once both sent this one, and each
                // the inverse of the other's back.
                if echo != *inverse {
                    *step = 0;
                } else if *step < 4 {
                    if *inverse == !*own && theirs == *own {
                        *step += 1;
                    }
                } else {
                    self.talk = Talk::Taking(Vec::new());
                    return;
                }
                (*own, *inverse) = (LOGIN[*step], !theirs);
                return;
            }
            Talk::Asleep => return,
            Talk::Taking(words) => {
                if words.is_empty() && word >> 16 != COMMAND {
                    // Not the start of anything.
                } else {
                    words.push(word);
                    if words.len() > (words[0] >> 8 & 0xFF) as usize {
                        let words = std::mem::take(words);
                        self.take_command(&words, at);
                    }
                }
            }
            Talk::Answering { words, next, wait } => {
                *next += 1;
                if word >> 16 == COMMAND {
                    // The game started over.
                    self.talk = Talk::Taking(Vec::new());
                    self.traded(at, trade);
                    return;
                }
                if *next == words.len() {
                    self.talk = if *wait {
                        let frames = (self.radio.config & 0xFF) as u64;
                        let until = at + frames * CYCLES_PER_FRAME as u64;
                        Talk::Waiting { until: (frames != 0).then_some(until) }
                    } else if words[0] == 0x9966_00BD {
                        Talk::Asleep
                    } else {
                        Talk::Taking(Vec::new())
                    };
                }
            }
            Talk::Telling { words, next } => {
                *next += 1;
                if *next > words.len() {
                    let answer = 0x9966_0080 | words[0] & 0xFF;
                    // Not understood, it is told again.
                    *next = 0;
                    if word == answer {
                        self.talk = Talk::GivingBack;
                    }
                }
                self.signalling = true;
                return;
            }
            Talk::Waiting { .. } | Talk::GivingBack => return,
        }
        // The game's clock: SI goes high, and low again even if the game leaves out its part.
        self.signalling = true;
        self.set_si(at, at + ANSWER, true);
        self.si.push((at + ANSWER + GIVE_UP, false));
        if self.so {
            self.so_changed(at);
        }
    }

    // A whole command came.
    fn take_command(&mut self, words: &[u32], at: u64) {
        let command = words[0] as u8;
        self.talk = match self.radio.command(command, &words[1..], at) {
            Ok(answer) => {
                let mut words = vec![0x9966_0080 | (answer.len() as u32) << 8 | command as u32];
                words.extend(answer);
                let wait = matches!(command, 0x25 | 0x27 | 0x35 | 0x37);
                Talk::Answering { words, next: 0, wait }
            }
            Err(why) => Talk::Answering { words: vec![REFUSED, why], next: 0, wait: false },
        };
    }
}
