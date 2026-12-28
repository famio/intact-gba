//! Two to four consoles on a link cable, run together: player 0 at the cable's parent end, the
//! others at the children's in order. However the host slices the running, all come out the
//! same, so a device that runs its own console and copies of the others', fed the same buttons,
//! keeps in step with the other devices doing the same. The Wireless Adapters' radio goes through
//! here too.

use crate::dotcode::{CardPart, Strip};
use crate::wire::{self, AHEAD, LATENCY, OVERRUN};
use crate::{Buttons, Gba, Sensors, Stop};

/// What a console is given at the start of each frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// The buttons held.
    pub buttons: Buttons,
    /// What the cartridge's sensors read.
    pub sensors: Sensors,
    /// The next of a card for its e-Reader: a [`CardPart`] of every [`PART`](crate::dotcode::PART)
    /// bytes of [`Strip::to_bytes`] in turn, a frame each, and an empty one when there is none.
    /// [`Cable::cards_fed`] tells how many cards went in whole.
    pub card: CardPart,
}

/// Two to four consoles and the cable between them.
pub struct Cable {
    gbas: Vec<Gba>,
    /// Frames each console has finished since they were linked.
    frames: Vec<u64>,
    /// Whether a console stands at the start of a frame it has had no input for.
    fresh: Vec<bool>,
    /// A transfer a console started that the cable has yet to take up, in shared time.
    pending: Vec<Option<u64>>,
    /// Each console's `check_hash` at the end of every `CHECK_EVERY`th frame, as (player,
    /// frame, hash), until taken.
    checks: Vec<(usize, u64, u64)>,
    /// Times a console ran more than `OVERRUN` past its limit, which can let a transfer reach the
    /// other in its past.
    overruns: u64,
    /// Transfers that reached a console in its past, which only an overrun lets happen.
    late: u64,
}

/// How often the consoles' states are hashed, in frames.
pub const CHECK_EVERY: u64 = 120;

/// The most consoles a cable links.
pub const MOST_PLAYERS: usize = 4;

impl Clone for Cable {
    fn clone(&self) -> Self {
        Self {
            gbas: self.gbas.iter().map(Gba::copy_on_cable).collect(),
            frames: self.frames.clone(),
            fresh: self.fresh.clone(),
            pending: self.pending.clone(),
            checks: self.checks.clone(),
            overruns: self.overruns,
            late: self.late,
        }
    }
}

impl std::fmt::Debug for Cable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cable").field("players", &self.gbas.len()).finish_non_exhaustive()
    }
}

/// Where a method takes a `player`, it panics unless that is less than [`Cable::players`].
impl Cable {
    /// Links `gbas`, two to four, each between frames, as players 0, 1 and on. When every one's
    /// game can use a Wireless Adapter, each has one too: a game that looks for it finds it, and
    /// one that uses the cable has that.
    ///
    /// # Panics
    ///
    /// With fewer than two consoles, or more than [`MOST_PLAYERS`].
    pub fn new(gbas: impl Into<Vec<Gba>>) -> Self {
        let gbas = gbas.into();
        let adapters = gbas.iter().all(|gba| gba.system.cart.wireless);
        Self::link(gbas, adapters)
    }

    /// Links them with the cable alone, or with adapters too.
    pub(crate) fn link(mut gbas: Vec<Gba>, adapters: bool) -> Self {
        let players = gbas.len();
        assert!((2..=MOST_PLAYERS).contains(&players), "a cable links 2-4 consoles");
        for (player, gba) in gbas.iter_mut().enumerate() {
            gba.system.wire(Some((player as u8, players)));
            if adapters {
                gba.system.plug_adapter();
            }
        }
        Self {
            gbas,
            frames: vec![0; players],
            fresh: vec![true; players],
            pending: vec![None; players],
            checks: Vec::new(),
            overruns: 0,
            late: 0,
        }
    }

    /// Unlinks them all, each where it stopped.
    pub fn split(self) -> Vec<Gba> {
        let mut gbas = self.gbas;
        gbas.iter_mut().for_each(Gba::unlink);
        gbas
    }

    /// How many consoles the cable links.
    pub fn players(&self) -> usize {
        self.gbas.len()
    }

    /// `player`'s console.
    pub fn gba(&self, player: usize) -> &Gba {
        &self.gbas[player]
    }

    /// Only for what leaves the console on the cable, and running it to the cable.
    #[cfg(test)]
    pub(crate) fn gba_mut(&mut self, player: usize) -> &mut Gba {
        &mut self.gbas[player]
    }

    /// [`Gba::drain_audio`] of `player`'s console.
    pub fn drain_audio(&mut self, player: usize, out: &mut Vec<f32>) {
        self.gbas[player].drain_audio(out);
    }

    /// [`Gba::set_resample_ratio`] of `player`'s console.
    pub fn set_resample_ratio(&mut self, player: usize, ratio: f64) {
        self.gbas[player].set_resample_ratio(ratio);
    }

    /// [`Gba::set_clock_speed`] of `player`'s console. For every device's copy to go the same way,
    /// it has to be set on all of them at the same frame.
    pub fn set_clock_speed(&mut self, player: usize, speed: u32) {
        self.gbas[player].set_clock_speed(speed);
    }

    /// [`Gba::set_fine`] of `player`'s console.
    pub fn set_fine(&mut self, player: usize, on: bool) {
        self.gbas[player].set_fine(on);
    }

    /// [`Gba::fine_frame`] of `player`'s console.
    pub fn fine_frame(&mut self, player: usize, scale: usize, out: &mut Vec<u8>) -> bool {
        self.gbas[player].fine_frame(scale, out)
    }

    /// Strips that came whole to `player`'s console with its inputs since [`Cable::take_cards`].
    pub fn cards_fed(&self, player: usize) -> usize {
        self.gbas[player].system.cart.reader.fed()
    }

    /// [`Gba::take_cards`] of `player`'s console.
    pub fn take_cards(&mut self, player: usize) -> Vec<Strip> {
        self.gbas[player].take_cards()
    }

    /// Frames `player`'s console has finished since they were linked.
    pub fn frames(&self, player: usize) -> u64 {
        self.frames[player]
    }

    /// Times a console ran further past where it should have stopped than the cable allows for: 0
    /// unless something is wrong in this crate.
    pub fn overruns(&self) -> u64 {
        self.overruns
    }

    /// Transfers that reached a console too late, which only [`Cable::overruns`] let happen.
    pub fn late(&self) -> u64 {
        self.late
    }

    /// A copy of every console and the cable between them, as they stand, to come back to with
    /// [`Cable::go_back`]: what a host that runs ahead on guessed inputs keeps.
    pub fn keep(&self) -> Box<Cable> {
        Box::new(self.clone())
    }

    /// Puts everything back as it stood when `kept` was taken. A battery save written since
    /// shows a newer generation either way, so the host writes the save as it is now.
    pub fn go_back(&mut self, kept: Box<Cable>) {
        let seen: Vec<_> = self.gbas.iter().map(|gba| gba.system.cart.generation()).collect();
        *self = *kept;
        for (gba, seen) in self.gbas.iter_mut().zip(seen) {
            gba.system.cart.pass_generation(seen);
        }
    }

    /// Each console's [`Gba::check_hash`] at the end of every [`CHECK_EVERY`]th frame since the
    /// last call, as (player, frame, hash), for devices to see that they are in step.
    pub fn take_checks(&mut self) -> Vec<(usize, u64, u64)> {
        std::mem::take(&mut self.checks)
    }

    /// Whether `player`'s console stands between frames.
    pub fn between_frames(&self, player: usize) -> bool {
        self.fresh[player]
    }

    // A console's clock in the cable's time.
    fn shared(&self, player: usize) -> u64 {
        let system = &self.gbas[player].system;
        system.now - system.wired.as_ref().map_or(0, |w| w.base)
    }

    /// Runs them all until `player`'s console finishes a frame: false, short of that, when one
    /// of them stands at the start of a frame `input` has nothing for yet, asked as (player,
    /// frame number).
    pub fn run_frame(&mut self, player: usize, mut input: impl FnMut(usize, u64) -> Option<Input>) -> bool {
        let target = self.frames[player] + 1;
        let players = self.gbas.len();
        while self.frames[player] < target {
            self.resolve();
            let shared: Vec<u64> = (0..players).map(|p| self.shared(p)).collect();
            // The furthest behind of those not waiting on a transfer of their own runs next;
            // after `resolve` one always isn't.
            let x = (0..players)
                .filter(|&p| self.pending[p].is_none())
                .min_by_key(|&p| (shared[p], p))
                .expect("a console free to run");
            if self.fresh[x] {
                let Some(given) = input(x, self.frames[x]) else {
                    return false;
                };
                let gba = &mut self.gbas[x];
                gba.set_buttons(given.buttons);
                gba.set_sensors(given.sensors);
                gba.feed_card(&given.card);
                self.fresh[x] = false;
            }
            // How far the others are known to have got: none further than a transfer it waits
            // on.
            let reach = (0..players)
                .filter(|&p| p != x)
                .map(|p| self.pending[p].map_or(shared[p], |at| at.min(shared[p])))
                .min()
                .unwrap_or(shared[x]);
            let wired = self.gbas[x].system.wired.as_mut().expect("on the cable");
            let mut peers = std::mem::take(&mut wired.peers);
            for (p, into) in peers.iter_mut().enumerate().filter(|&(p, _)| p != x) {
                if let Some(theirs) = self.gbas[p].system.wired.as_ref() {
                    into.clone_from(&theirs.log);
                }
            }
            let gba = &mut self.gbas[x];
            let wired = gba.system.wired.as_mut().expect("on the cable");
            wired.peers = peers;
            let limit = reach + AHEAD + wired.base;
            let stop = gba.run_until(limit);
            if gba.system.now > limit + OVERRUN {
                self.overruns += 1;
            }
            if stop == Stop::Frame {
                self.frames[x] += 1;
                self.fresh[x] = true;
                if self.frames[x] % CHECK_EVERY == 0 {
                    let hash = gba.check_hash();
                    self.checks.push((x, self.frames[x], hash));
                }
            }
            let wired = gba.system.wired.as_mut().expect("on the cable");
            self.pending[x] = wired.started;
            let sent = wired.adapter.as_mut().map(|adapter| adapter.take_sent()).unwrap_or_default();
            if !sent.is_empty() {
                for p in (0..players).filter(|&p| p != x) {
                    let shared = self.shared(p);
                    self.late += sent.iter().filter(|&&(when, _)| when <= shared).count() as u64;
                    self.gbas[p].system.adapter_hears(x as u8, &sent);
                }
            }
            self.trim();
        }
        true
    }

    // Takes up each transfer whose other consoles have all run to where it started, earliest
    // first.
    fn resolve(&mut self) {
        let players = self.gbas.len();
        loop {
            let ready = (0..players)
                .filter_map(|m| Some((self.pending[m]?, m)))
                .filter(|&(at, m)| (0..players).all(|p| p == m || self.shared(p) >= at))
                .min();
            let Some((at, m)) = ready else {
                return;
            };
            let regs: Vec<_> = (0..players)
                .map(|p| {
                    let wired = self.gbas[p].system.wired.as_ref().unwrap();
                    wire::regs_at(&wired.log, at).unwrap_or_default()
                })
                .collect();
            let transfer = wire::transfer(m as u8, at, &regs);
            for (p, actions) in &transfer.theirs {
                let p = *p as usize;
                let shared = self.shared(p);
                self.late += actions.iter().filter(|&&(when, _)| when <= shared).count() as u64;
                self.gbas[p].system.wired_receive(actions);
            }
            self.gbas[m].system.wired_transfer(transfer.mine, transfer.peer_so);
            self.pending[m] = None;
        }
    }

    // Lets go of the registers' history neither console can look back to.
    fn trim(&mut self) {
        let least = (0..self.gbas.len()).map(|p| self.shared(p)).min().unwrap_or(0);
        let before = least.saturating_sub(2 * LATENCY);
        for gba in &mut self.gbas {
            if let Some(wired) = gba.system.wired.as_mut() {
                wired.trim(before);
            }
        }
    }
}
