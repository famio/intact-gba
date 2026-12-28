//! Consoles with a Wireless Adapter each running cable-test/wireless.c, and adapters by
//! themselves for what that doesn't get to.

use super::*;
use crate::Gba;
use crate::cable::{Cable, Input};

const WIRELESS: &[u8] = include_bytes!("cable-test/wireless.bin");
const MULTI: &[u8] = include_bytes!("cable-test/multi.bin");

fn gba(clients: u32, role: u32) -> Gba {
    let mut rom = WIRELESS.to_vec();
    rom[4..8].copy_from_slice(&clients.to_le_bytes());
    rom[8..12].copy_from_slice(&role.to_le_bytes());
    Gba::new(rom, None, 48_000)
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn log(gba: &Gba) -> Vec<u32> {
    let len = word(&gba.system.iwram()[4..]) as usize;
    gba.system.ewram()[..len].chunks(4).map(word).collect()
}

// Runs until every program is done.
fn run(cable: &mut Cable, frames: u64) {
    for _ in 0..frames {
        assert!(cable.run_frame(0, |_, _| Some(Input::default())));
        if (0..cable.players()).all(|p| cable.gba(p).system.iwram()[0] != 0) {
            assert_eq!([cable.overruns(), cable.late()], [0, 0]);
            return;
        }
    }
    panic!("not done in {frames} frames");
}

/// `bytes` as the words of the data register.
fn packed(bytes: &[u8]) -> Vec<u32> {
    let mut bytes = bytes.to_vec();
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes.chunks(4).map(word).collect()
}

#[test]
fn a_host_and_its_clients_talk() {
    for clients in 1..=3u32 {
        let gbas = (0..=clients).map(|p| gba(clients, u32::from(p > 0))).collect();
        let mut cable = Cable::link(gbas, true);
        run(&mut cable, 200);

        let host = log(cable.gba(0));
        let (linked, rest) = host.split_at(clients as usize);
        for (slot, id) in linked.iter().enumerate() {
            assert_eq!((id >> 16) as usize, slot);
            assert_ne!(id & 0xFFFF, 0);
        }
        // Heard at full strength, and no longer open to more.
        let mut want = vec![(1u32 << (8 * clients)).wrapping_sub(1), 0xFF];
        want.extend(linked);
        for round in 0..32u32 {
            let sizes = (0..clients).fold(0, |sizes, slot| sizes | 5 << (8 + 5 * slot));
            want.extend([0x9966_0028, sizes]);
            let lines = (0..clients).flat_map(|slot| {
                let line = 0xC000_0000 + (slot << 16) + round;
                line.to_le_bytes().into_iter().chain([(0xEE - round) as u8])
            });
            want.extend(packed(&lines.collect::<Vec<_>>()));
        }
        // It let them all go, so it is no host any more.
        want.push(0);
        assert_eq!(rest, want, "{clients} clients");

        let mut slots = 0;
        for p in 1..=clients as usize {
            let client = log(cable.gba(p));
            let slot = client[7] >> 16;
            slots |= 1 << slot;
            assert_eq!(client[7], linked[slot as usize]);
            let mut want = vec![client[0]];
            want.extend((1..=6).map(|i| 0x1111_1111 * i));
            want.extend([client[7], client[7] & 0xFFFF | 5 << 24 | 1 << (16 + slot)]);
            for round in 0..32 {
                want.extend([0x9966_0028, 10, 0xA000_0000 + round, 0xA100_0000 + round, round]);
            }
            want.extend([0x9966_0129, 1 << slot, 0]);
            // The third word of a line is cut to its 2 bytes, and the last is not lost.
            assert_eq!(client, want, "client {p} of {clients}");
        }
        assert_eq!(slots, (1 << clients) - 1);
    }
}

/// A game that never looks for the adapter has the cable as if there were none.
#[test]
fn the_cable_works_beside_the_adapters() {
    let ended = |adapters| {
        let gbas = (0..2).map(|_| Gba::new(MULTI.to_vec(), None, 48_000)).collect();
        let mut cable = Cable::link(gbas, adapters);
        run(&mut cable, 60);
        [0, 1].map(|p| cable.gba(p).system.ewram().to_vec())
    };
    assert!(ended(false) == ended(true));
}

#[test]
fn adapters_come_only_when_every_game_uses_them() {
    let rom = |name: &str| {
        let mut rom = vec![0; 0x400];
        rom.extend(name.as_bytes());
        rom
    };
    let plugged = |names: &[&str]| {
        let cable = Cable::new(names.iter().map(|n| Gba::new(rom(n), None, 48_000)).collect::<Vec<_>>());
        let has = |p| cable.gba(p).system.wired.as_ref().unwrap().adapter.is_some();
        let first = has(0);
        assert!((1..names.len()).all(|p| has(p) == first));
        first
    };
    assert!(plugged(&["RFU_V1026", "RFU_V1024"]));
    assert!(plugged(&["RRFU_V1026", "Sio32ID_030820", "LinkRawWireless/v8.0.3"]));
    assert!(!plugged(&["RFU_V1026", "RFU_"]));
    assert!(!plugged(&["RFU_V1026", "RFU_V1026", ""]));
}

/// Radios that hear one another, but for those out of reach.
struct Air {
    radios: Vec<Radio>,
    away: Vec<bool>,
    inbox: Vec<(u64, usize, Packet)>,
    now: u64,
}

impl Air {
    fn new(radios: usize) -> Self {
        Self {
            radios: (0..radios).map(|p| Radio::new(p as u8)).collect(),
            away: vec![false; radios],
            inbox: Vec::new(),
            now: 1000,
        }
    }

    fn wait(&mut self, cycles: u64) {
        let until = self.now + cycles;
        loop {
            let heard = self.inbox.iter().map(|&(at, ..)| at);
            let next = heard.chain(self.radios.iter().filter_map(|r| r.next_event())).min();
            let Some(at) = next.filter(|&at| at <= until) else {
                break;
            };
            if let Some(i) = self.inbox.iter().position(|&(when, ..)| when == at) {
                let (_, to, packet) = self.inbox.remove(i);
                self.radios[to].hear(packet, at);
            } else {
                self.radios.iter_mut().filter(|r| r.next_event() == Some(at)).for_each(|r| r.run(at));
            }
            for from in 0..self.radios.len() {
                for (at, packet) in std::mem::take(&mut self.radios[from].outbox) {
                    for to in (0..self.radios.len()).filter(|&to| to != from) {
                        if !self.away[from] && !self.away[to] {
                            self.inbox.push((at, to, packet.clone()));
                        }
                    }
                }
            }
        }
        self.now = until;
    }

    fn frames(&mut self, frames: u64) {
        self.wait(frames * CYCLES_PER_FRAME as u64);
    }

    // A command, and the time it takes.
    fn try_on(&mut self, player: usize, command: u8, words: &[u32]) -> Result<Vec<u32>, u32> {
        let answer = self.radios[player].command(command, words, self.now);
        self.wait(us(500));
        answer
    }

    fn on(&mut self, player: usize, command: u8, words: &[u32]) -> Vec<u32> {
        let answer = self.try_on(player, command, words);
        answer.unwrap_or_else(|why| panic!("{command:02X} refused: {why}"))
    }

    // Radio 0 hosts, set up with `config`, and the rest join in order.
    fn linked(radios: usize, config: u32) -> Self {
        let mut air = Self::new(radios);
        for player in 0..radios {
            air.on(player, 0x17, &[config]);
        }
        air.on(0, 0x19, &[]);
        for player in 1..radios {
            air.join(player);
            assert_eq!(air.on(player, 0x21, &[])[0] >> 16, player as u32 - 1);
        }
        air
    }

    fn join(&mut self, player: usize) {
        self.on(player, 0x1C, &[]);
        self.frames(10);
        let host = self.on(player, 0x1E, &[])[0] & 0xFFFF;
        self.on(player, 0x1F, &[host]);
        self.frames(10);
    }

    fn state(&mut self, player: usize) -> u32 {
        self.on(player, 0x13, &[])[0] >> 24
    }
}

// Sent up to 4 times, and lost after a second.
const CONFIG: u32 = 0x003C_0420 & !(3 << 19);
const SECOND: u64 = 60;

#[test]
fn a_full_host_takes_no_more() {
    // Room for two.
    let mut air = Air::linked(3, CONFIG | 2 << 16 & !(1 << 18));
    let room = air.radios[0].room();
    assert_eq!(room, 2);
    assert_eq!(air.on(0, 0x14, &[])[0], FULL as u32);
    air.radios.push(Radio::new(3));
    air.away.push(false);
    air.join(3);
    assert_eq!(air.on(3, 0x20, &[]), [0x0204_0000]);
    air.on(3, 0x21, &[]);
    assert_eq!(air.state(3), 0);
    assert_eq!(air.on(0, 0x1A, &[]).len(), 2);
}

#[test]
fn data_to_a_client_out_of_reach_is_reported() {
    let mut air = Air::linked(3, CONFIG);
    air.away[2] = true;
    air.on(0, 0x24, &[4, 0x1234_5678]);
    air.frames(3);
    // Client 1 missed it, but isn't lost yet.
    assert_eq!(air.radios[0].tell(), Some(vec![0x9966_0128, 0x0001]));
    assert_eq!(air.radios[1].tell(), Some(vec![0x9966_0028]));
    assert_eq!(air.on(1, 0x26, &[]), [4, 0x1234_5678]);
    assert_eq!(air.on(1, 0x26, &[]), []);
    assert_eq!(air.radios[2].tell(), None);

    air.frames(2 * SECOND);
    air.on(0, 0x24, &[4, 0x1234_5678]);
    air.frames(3);
    assert_eq!(air.radios[0].tell(), Some(vec![0x9966_0128, 0x0201]));
    assert_eq!(air.on(0, 0x11, &[]), [0x00FF]);
    // The client lost its host, too.
    assert_eq!(air.radios[2].tell(), Some(vec![0x9966_0129, 0x0102]));
    assert_eq!(air.radios[2].tell(), None);
    assert_eq!(air.state(2), 0);
    assert_eq!(air.state(1), 5);
}

#[test]
fn data_gets_to_a_client_back_in_time() {
    let mut air = Air::linked(2, CONFIG & !0xFF00);
    air.on(1, 0x24, &[2 << 8, 0xBEEF]);
    air.away[1] = true;
    air.on(0, 0x24, &[1, 0x42]);
    air.frames(20);
    assert_eq!(air.radios[0].tell(), None);
    air.away[1] = false;
    air.frames(2);
    assert_eq!(air.radios[0].tell(), Some(vec![0x9966_0028]));
    assert_eq!(air.on(0, 0x26, &[]), [2 << 8, 0xBEEF]);
    assert_eq!(air.on(1, 0x26, &[]), [1, 0x42]);
}

#[test]
fn a_client_let_go_stays_away_and_its_slot_is_free() {
    let mut air = Air::linked(3, CONFIG);
    air.on(0, 0x30, &[1]);
    air.frames(10);
    assert_eq!(air.radios[1].tell(), Some(vec![0x9966_0129, 0x0001]));
    assert_eq!(air.state(1), 0);
    let left = air.on(0, 0x1A, &[]);
    assert_eq!(left.iter().map(|id| id >> 16).collect::<Vec<_>>(), [1]);
    assert_eq!(air.on(0, 0x14, &[])[0], 0);
    air.join(1);
    assert_eq!(air.on(1, 0x21, &[])[0] >> 16, 0);
    // One that leaves by itself is told nothing more, and the host finds it lost.
    air.on(2, 0x30, &[2]);
    assert_eq!(air.radios[2].tell(), None);
    air.frames(2 * SECOND);
    air.on(0, 0x24, &[1, 0]);
    air.frames(3);
    assert_eq!(air.radios[0].tell(), Some(vec![0x9966_0128, 0x0201]));
}

#[test]
fn a_host_starting_again_takes_its_new_clients_data() {
    let mut air = Air::linked(2, CONFIG);
    air.on(1, 0x24, &[1 << 8, 0x11]);
    air.on(0, 0x24, &[1, 0x42]);
    air.frames(2);
    assert_eq!(air.on(0, 0x26, &[]), [1 << 8, 0x11]);
    // Ends the first session and starts a second, with no reset between.
    air.on(0, 0x1B, &[]);
    air.on(0, 0x30, &[0xF]);
    air.frames(10);
    assert_eq!([air.state(0), air.state(1)], [0, 0]);
    air.radios[1].tell();
    air.on(0, 0x19, &[]);
    air.join(1);
    air.on(1, 0x24, &[1 << 8, 0x22]);
    air.on(0, 0x24, &[1, 0x43]);
    air.frames(2);
    assert_eq!(air.radios[0].tell(), Some(vec![0x9966_0028]));
    assert_eq!(air.on(0, 0x26, &[]), [1 << 8, 0x22]);
}

#[test]
fn a_new_client_in_an_old_ones_slot_starts_afresh() {
    // Client 1 stays away, so the host keeps sending the same packet.
    let mut air = Air::linked(3, CONFIG & !0xFF00);
    air.away[2] = true;
    air.on(1, 0x24, &[1 << 8, 0x11]);
    air.on(0, 0x24, &[1, 0x42]);
    air.frames(3);
    assert_eq!(air.on(0, 0x26, &[]), [1 << 8, 0x11]);
    air.on(0, 0x30, &[1]);
    air.frames(3);
    air.radios[1].tell();
    air.on(1, 0x1C, &[]);
    air.frames(10);
    let host = air.on(1, 0x1E, &[])[0] & 0xFFFF;
    air.radios[1].command(0x1F, &[host], air.now).unwrap();
    while !matches!(air.radios[1].role, Role::Client { .. }) {
        air.wait(us(100));
    }
    // Its line goes with its first answer.
    air.radios[1].command(0x24, &[1 << 8, 0x22], air.now).unwrap();
    air.frames(3);
    assert_eq!(air.radios[1].tell(), Some(vec![0x9966_0028]));
    assert_eq!(air.on(0, 0x26, &[]), [1 << 8, 0x22]);
}

#[test]
fn a_lost_link_is_taken_up_again() {
    // The host is more patient than the client.
    let mut air = Air::linked(2, CONFIG | 3 << 19);
    air.on(1, 0x17, &[CONFIG]);
    let own = air.radios[1].id as u32;
    let host = air.radios[0].id as u32;
    air.away[1] = true;
    air.frames(2 * SECOND);
    assert_eq!(air.radios[1].tell(), Some(vec![0x9966_0129, 0x0101]));
    air.on(1, 0x32, &[own | host << 16, 1]);
    air.frames(10);
    assert_eq!(air.on(1, 0x33, &[]), [2]);
    air.away[1] = false;
    air.frames(10);
    assert_eq!(air.on(1, 0x33, &[]), [0]);
    assert_eq!(air.on(1, 0x34, &[]), [0]);
    assert_eq!(air.state(1), 5);
    // A host that let it go in the meantime doesn't have it back.
    air.away[1] = true;
    air.on(0, 0x30, &[1]);
    air.frames(2 * SECOND);
    air.radios[1].tell();
    air.away[1] = false;
    air.on(1, 0x32, &[own | host << 16, 1]);
    air.frames(10);
    assert_eq!(air.on(1, 0x34, &[]), [1]);
    assert_eq!(air.state(1), 0);
}

#[test]
fn commands_out_of_place_are_refused() {
    let mut air = Air::linked(2, CONFIG);
    air.radios.push(Radio::new(2));
    air.away.push(false);
    for (player, commands) in [
        (0, &[0x1C, 0x1D, 0x1F, 0x20, 0x32, 0x33][..]),
        (1, &[0x19, 0x1A, 0x1B, 0x1C, 0x1E, 0x1F, 0x32]),
        (2, &[0x1A, 0x1B, 0x1D, 0x20, 0x24, 0x25, 0x30, 0x33, 0x35]),
    ] {
        for &command in commands {
            let answer = air.try_on(player, command, &[0]);
            assert_eq!(answer, Err(WRONG_STATE), "{command:02X} on {player}");
        }
    }
    assert_eq!(air.try_on(2, 0x3F, &[]), Err(UNKNOWN));
    assert_eq!([air.state(0), air.state(1), air.state(2)], [2, 5, 0]);
}

/// A game's end of the port to an adapter.
struct Port {
    adapter: Adapter,
    now: u64,
    so: u16,
}

const NORMAL32: u16 = 0x1000;
const FAST_CLOCK: u16 = 0x0003;

impl Port {
    // Past the reset and the login.
    fn new() -> Self {
        let mut port = Self { adapter: Adapter::new(0), now: 1000, so: 0 };
        port.adapter.control(port.now, 0, 0x80A2);
        port.wait(us(1000));
        let mut incoming = 0u32;
        let mut step = 0;
        while step < LOGIN.len() {
            let own = LOGIN[step] as u32;
            let out = !(incoming >> 16) << 16 | own;
            incoming = port.trade(out);
            let agreed = incoming == own << 16 | !own & 0xFFFF && out >> 16 == !own & 0xFFFF;
            step += usize::from(agreed || step == 4);
            assert!(port.now < CLOCK_HZ as u64, "no login");
        }
        port
    }

    fn wait(&mut self, cycles: u64) {
        self.now += cycles;
        while self.adapter.run(self.now, 0).0 {}
    }

    fn control(&mut self, bits: u16) {
        self.adapter.control(self.now, NORMAL32 | bits | self.so, 0);
    }

    fn set_so(&mut self, high: bool, bits: u16) {
        self.so = if high { SO } else { 0 };
        self.control(bits);
    }

    fn trade(&mut self, out: u32) -> u32 {
        self.control(FAST_CLOCK | START);
        self.adapter.clock(self.now, out, 256);
        self.now += 256;
        let mut word = None;
        while let (true, incoming) = self.adapter.run(self.now, out) {
            word = word.or(incoming);
        }
        self.control(FAST_CLOCK);
        self.wait(us(30));
        word.expect("a word")
    }

    // A word and the signals after it.
    fn word(&mut self, out: u32) -> u32 {
        let word = self.trade(out);
        assert!(self.adapter.si(self.now));
        self.set_so(true, FAST_CLOCK);
        self.wait(us(100));
        assert!(!self.adapter.si(self.now));
        self.set_so(false, FAST_CLOCK);
        word
    }

    fn command(&mut self, command: u32, words: &[u32]) -> Vec<u32> {
        assert_eq!(self.word(0x9966_0000 | (words.len() as u32) << 8 | command), NOTHING);
        for &out in words {
            assert_eq!(self.word(out), NOTHING);
        }
        let head = self.word(NOTHING);
        let count = head >> 8 & 0xFF;
        [head].into_iter().chain((0..count).map(|_| self.word(NOTHING))).collect()
    }

    // The word the adapter clocks, within `cycles`, for `out`.
    fn clocked(&mut self, out: u32, cycles: u64) -> Option<u32> {
        self.control(START);
        let until = self.now + cycles;
        while self.now < until {
            self.now += 64;
            if let (_, Some(word)) = self.adapter.run(self.now, out) {
                self.control(0);
                self.set_so(true, 0);
                self.wait(us(20));
                assert!(self.adapter.si(self.now));
                self.set_so(false, 0);
                self.wait(us(20));
                assert!(!self.adapter.si(self.now));
                return Some(word);
            }
        }
        None
    }
}

#[test]
fn a_word_cut_by_a_reset_still_ends() {
    let mut port = Port::new();
    port.control(FAST_CLOCK | START);
    port.adapter.clock(port.now, 0x9966_0010, 256);
    port.now += 100;
    port.adapter.control(port.now, NORMAL32 | FAST_CLOCK | START, 0x80A2);
    port.now += 156;
    let (_, word) = port.adapter.run(port.now, 0);
    assert!(word.is_some());
    // The adapter doesn't take it: it waits for the login from its start.
    assert_eq!(port.adapter.talk, Adapter::login());
}

#[test]
fn an_adapter_says_why_it_refuses() {
    let mut port = Port::new();
    assert_eq!(port.command(0x10, &[]), [0x9966_0090]);
    assert_eq!(port.command(0x12, &[]), [0x9966_0192, VERSION]);
    assert_eq!(port.command(0x24, &[1, 2]), [REFUSED, WRONG_STATE]);
    assert_eq!(port.command(0x3F, &[]), [REFUSED, UNKNOWN]);
    // A command left halfway is forgotten in time.
    port.word(0x9966_0617);
    port.wait(2 * STALE);
    assert_eq!(port.command(0x13, &[]), [0x9966_0193, 0]);
    // Asleep, it answers nothing until a reset.
    assert_eq!(port.command(0x3D, &[]), [0x9966_00BD]);
    assert_eq!(port.trade(0x9966_0010), NOTHING);
    assert_eq!(port.trade(NOTHING), NOTHING);
}

#[test]
fn a_wait_ends_after_the_frames_set() {
    let mut port = Port::new();
    port.command(0x17, &[2]);
    port.command(0x19, &[]);
    assert_eq!(port.command(0x27, &[]), [0x9966_00A7]);
    let frame = CYCLES_PER_FRAME as u64;
    assert_eq!(port.clocked(NOTHING, frame * 19 / 10), None);
    assert_eq!(port.clocked(NOTHING, frame / 5), Some(0x9966_0027));
    // Misunderstood, it is told again.
    assert_eq!(port.clocked(0x9966_0099, frame), Some(NOTHING));
    assert_eq!(port.clocked(NOTHING, frame), Some(0x9966_0027));
    assert_eq!(port.clocked(0x9966_00A7, frame), Some(NOTHING));
    // The clock is the game's again.
    assert_eq!(port.command(0x13, &[])[1] >> 24, 2);
    // A game that takes it back mid-wait has it.
    port.command(0x27, &[]);
    assert_eq!(port.command(0x1B, &[]), [0x9966_009B]);
}
