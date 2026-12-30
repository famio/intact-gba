//! A Game Boy Advance, in safe Rust.
//!
//! ```no_run
//! use intact_gba::{Buttons, Gba};
//!
//! let mut gba = Gba::new(std::fs::read("game.gba")?, None, 48_000);
//! if let Ok(save) = std::fs::read("game.sav") {
//!     gba.load_battery_save(&save)?;
//! }
//!
//! let mut audio = Vec::new();
//! for _ in 0..60 {
//!     gba.set_buttons(Buttons { start: true, ..Buttons::default() });
//!     gba.run_frame();
//!     let _rgba = gba.frame();
//!     gba.drain_audio(&mut audio);
//! }
//!
//! if let Some(save) = gba.battery_save() {
//!     std::fs::write("game.sav", save)?;
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # The BIOS
//!
//! Games call the console's BIOS for arithmetic, unpacking, waiting and playing music. One written
//! for this crate does all of that when no dump of the console's is given, and starts the game at
//! once, without the console's opening. [`Bios`] takes a dump.
//!
//! # Clocks and sensors
//!
//! The core never reads the time or anything else of the host's. For a cartridge with a clock,
//! call [`Gba::catch_up_clock`] with the local time before each frame; [`Gba::hardware`] tells which
//! [`Sensors`] a game reads.
//!
//! # Finer pictures
//!
//! [`Gba::fine_frame`] draws the last frame in a higher resolution; [`gpu`] is for a host that has its
//! GPU do it.
//!
//! # Several consoles
//!
//! [`cable::Cable`] runs two to four in one program, linked by a cable or by Wireless Adapters. A
//! console made with an empty ROM has no cartridge, and waits for another to send it a program.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod cable;
pub mod cheat;
pub mod dotcode;
pub mod gpu;

mod apu;
mod bios;
mod bios_calls;
#[cfg(test)]
mod bios_tests;
mod cart;
mod listen;
mod maths;
#[cfg(test)]
mod cheat_tests;
mod dma;
mod ereader;
#[cfg(test)]
mod ereader_tests;
#[cfg(test)]
mod gate_tests;
mod gbp;
mod gpio;
mod idle;
mod ppu;
mod prefetch;
#[cfg(test)]
mod rom_tests;
mod rtc;
mod sio;
#[cfg(test)]
mod sound_tests;
#[cfg(test)]
mod stand_in_tests;
mod state;
mod system;
mod tilt;
mod timer;
mod wire;
mod wireless;
#[cfg(test)]
mod cable_tests;
#[cfg(test)]
mod multiboot_tests;

use std::sync::Arc;

use intact_arm::{bus, cpu};

use cart::Cart;
use cpu::Cpu;
use idle::{LOOP_SPAN, LoopWatch};
use state::{FORMAT, Header};
use system::System;
use system::quick::Left;

pub use cart::{Kind as SaveKind, SaveError};
pub use ppu::{HEIGHT, MOST_FINE, WIDTH};
pub use state::StateError;
pub use system::{CLOCK_HZ, CYCLES_PER_FRAME};

/// Frames a second, about 59.73.
pub const FRAME_RATE: f64 = CLOCK_HZ as f64 / CYCLES_PER_FRAME as f64;

/// The buttons held.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    pub a: bool,
    pub b: bool,
    pub select: bool,
    pub start: bool,
    pub right: bool,
    pub left: bool,
    pub up: bool,
    pub down: bool,
    pub r: bool,
    pub l: bool,
}

impl Buttons {
    /// KEYINPUT: a bit per button in this order, clear while it is held.
    fn keyinput(self) -> u16 {
        let held = [
            self.a,
            self.b,
            self.select,
            self.start,
            self.right,
            self.left,
            self.up,
            self.down,
            self.r,
            self.l,
        ];
        held.iter().enumerate().fold(
            0x3FF,
            |keys, (bit, &on)| if on { keys & !(1 << bit) } else { keys },
        )
    }
}

/// Why a run stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Frame,
    Limit,
    Cable,
}

/// What a cartridge has beyond buttons, so a host feeds and shows only those.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hardware {
    /// Reads [`Sensors::light`].
    pub light: bool,
    /// Reads [`Sensors::gravity`].
    pub tilt: bool,
    /// Reads [`Sensors::turn`].
    pub turn: bool,
    /// Has a motor: see [`Gba::rumble`].
    pub rumble: bool,
    /// Scans the cards given to [`Gba::insert_card`].
    pub cards: bool,
}

/// What the host reads of the world, set between frames like the buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sensors {
    /// From 0 (dark) to 1 (sunlight).
    pub light: f32,
    /// Gravity along the screen's x (right) and y (up), in g.
    pub gravity: [f32; 2],
    /// The turn around the axis out of the screen, in radians a second, anticlockwise positive.
    pub turn: f32,
}

/// A dump of the console's BIOS.
#[derive(Clone)]
pub struct Bios(Arc<[u8; bios::SIZE]>);

impl Bios {
    /// `None` unless `dump` has the BIOS's 16 KiB. Whose it is isn't checked.
    pub fn new(dump: &[u8]) -> Option<Self> {
        <&[u8; bios::SIZE]>::try_from(dump).ok().map(|dump| Self(Arc::new(*dump)))
    }

    /// The dump's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.0[..]
    }
}

impl std::fmt::Debug for Bios {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bios").finish_non_exhaustive()
    }
}

fn image(dump: Option<&Bios>) -> Box<[u8; bios::SIZE]> {
    dump.map_or_else(bios::image, |dump| Box::new(*dump.0))
}

/// A Game Boy Advance with its cartridge. A clone of one on a cable is off it.
pub struct Gba {
    cpu: Cpu,
    system: System,
    /// Whether the BIOS running is a dump, which takes its own calls.
    real_bios: bool,
    // Kept apart from the running image: a state taken without the dump runs on our own.
    dump: Option<Bios>,
    /// The ROM's fingerprint, which a state carries to be loaded into this game alone.
    identity: u64,
    buttons: Buttons,
    clock_speed: u32,
    /// The ROM as dumped, which ROM patches are written over a copy of.
    original: Arc<[u8]>,
    cheats: Vec<cheat::Cheat>,
    watch: LoopWatch,
    code: system::quick::Code,
}

impl Clone for Gba {
    fn clone(&self) -> Self {
        let mut gba = self.copy_on_cable();
        if gba.system.wired.is_some() {
            gba.unlink();
        }
        gba
    }
}

impl std::fmt::Debug for Gba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gba").finish_non_exhaustive()
    }
}

impl Gba {
    /// A copy that is on a cable where this is.
    fn copy_on_cable(&self) -> Self {
        Self {
            cpu: self.cpu.clone(),
            system: self.system.clone(),
            real_bios: self.real_bios,
            dump: self.dump.clone(),
            identity: self.identity,
            buttons: self.buttons,
            clock_speed: self.clock_speed,
            original: self.original.clone(),
            cheats: self.cheats.clone(),
            watch: self.watch.clone(),
            code: self.code.clone(),
        }
    }

    /// Takes it off its cable, where it stopped.
    fn unlink(&mut self) {
        self.system.wire(None);
        self.system.cart.reader.stop_feed();
        self.system.stopped = false;
        self.system.pay_owed();
        if self.system.dma_paused() {
            self.system.go_on_dma(false);
            self.system.dma_ended = true;
        }
        bios::go_on_paused(&mut self.cpu, &mut self.system);
    }

    /// Powers on with `rom` in, or with no cartridge when it is empty. With a `bios` dump it
    /// starts there, as the console does; without, it starts the game as the BIOS would leave it.
    /// `sample_rate` is that of the sound it makes, such as the audio device's 44100 or 48000.
    ///
    /// # Panics
    ///
    /// With a `sample_rate` of 0.
    pub fn new(rom: Vec<u8>, bios: Option<Bios>, sample_rate: u32) -> Self {
        assert!(sample_rate > 0, "a sample rate of 0");
        let identity = state::fingerprint(&rom);
        let original: Arc<[u8]> = Arc::from(rom);
        let mut gba = Self {
            cpu: Cpu::new(),
            system: System::new(Cart::new(original.clone()), image(bios.as_ref())),
            real_bios: bios.is_some(),
            dump: bios,
            identity,
            buttons: Buttons::default(),
            clock_speed: 1,
            original,
            cheats: Vec::new(),
            watch: LoopWatch::default(),
            code: Default::default(),
        };
        gba.system.apu.set_sample_rate(sample_rate);
        gba.power_on();
        gba
    }

    /// The last picture: [`WIDTH`] by [`HEIGHT`] pixels from the top left, 4 bytes each (red, green,
    /// blue and an alpha of 255).
    pub fn frame(&self) -> &[u8] {
        &self.system.ppu.frame
    }

    /// Has what frames are drawn from kept, from the next one on, for [`Gba::fine_frame`]
    /// and [`gpu`], or no longer. It takes some memory and a little time a line. Loading a state leaves
    /// it as it is, and [`Gba::fresh`] takes it along; states don't hold it.
    pub fn set_fine(&mut self, on: bool) {
        self.system.ppu.set_fine(on);
    }

    /// Draws the last frame with `scale` dots, 1 to [`MOST_FINE`], for each of the console's along
    /// both axes into `out`, RGBA8: scaled and rotated backgrounds and objects show the finer for
    /// it, and all else is only enlarged. To be called between frames. False, with `out` as it
    /// was, without [`Gba::set_fine`], or until a whole frame has run since that or since a state
    /// was loaded.
    ///
    /// # Panics
    ///
    /// With another `scale`.
    pub fn fine_frame(&mut self, scale: usize, out: &mut Vec<u8>) -> bool {
        self.system.ppu.fine_frame(scale, out)
    }

    /// Holds these buttons from now on, and no others.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.buttons = buttons;
        self.system.set_keys(buttons.keyinput());
    }

    /// The buttons held.
    pub fn buttons(&self) -> Buttons {
        self.buttons
    }

    /// What the cartridge has beyond buttons.
    pub fn hardware(&self) -> Hardware {
        let cart = &self.system.cart;
        let wiring = cart.gpio.wiring();
        Hardware {
            light: wiring.light(),
            tilt: cart.tilted(),
            turn: wiring.gyro(),
            rumble: wiring.rumble() || self.system.player.plugged,
            cards: cart.scans(),
        }
    }

    /// Gives the cartridge's sensors what they read from now on.
    pub fn set_sensors(&mut self, sensors: Sensors) {
        let cart = &mut self.system.cart;
        cart.gpio.light = sensors.light;
        cart.gpio.turn = sensors.turn;
        cart.tilt.gravity = sensors.gravity;
    }

    /// Gives a Card e-Reader a strip to pull through once its game looks for one, after any
    /// already waiting.
    pub fn insert_card(&mut self, strip: dotcode::Strip) {
        if self.system.cart.scans() {
            self.system.cart.reader.insert(strip);
        }
    }

    /// The same for a strip that comes in parts, as [`dotcode::Strip::to_bytes`] gives it.
    pub(crate) fn feed_card(&mut self, part: &dotcode::CardPart) {
        if self.system.cart.scans() && !part.bytes().is_empty() {
            self.system.cart.reader.feed(part);
        }
    }

    /// Strips not yet pulled all the way through.
    pub fn cards(&self) -> usize {
        self.system.cart.reader.cards()
    }

    /// Takes back the strips not yet pulled all the way through.
    pub fn take_cards(&mut self) -> Vec<dotcode::Strip> {
        self.system.cart.reader.take_waiting()
    }

    /// Whether the console waits for a program over the cable, with no cartridge that a button
    /// would start instead. A BIOS dump listens too, but this doesn't tell.
    pub fn listening(&self) -> bool {
        self.system.listener.listening() && !self.system.listener.starts_cart()
    }

    /// Whether the cartridge's motor runs right now, or the Game Boy Player's pad's. Games switch
    /// a cartridge's on and off within a frame: see [`Gba::rumble`].
    pub fn rumbling(&self) -> bool {
        self.system.cart.gpio.rumbling() || self.system.player.rumbling()
    }

    /// How much of the last frame the motor ran, from 0 to 1. Games switch a cartridge's on and
    /// off, over a frame or two, to make it weaker. 0 for a cartridge's after a state is loaded,
    /// until a frame has run.
    pub fn rumble(&self) -> f32 {
        if self.system.player.rumbling() { 1.0 } else { self.system.motor.share }
    }

    /// The same console and cartridge just powered on, with nothing saved and no button held. What
    /// the host has set otherwise (cheats, sensors, the sound's rate) stays.
    pub fn fresh(&self) -> Self {
        let mut gba = Self {
            cpu: Cpu::new(),
            system: System::new(self.system.cart.fresh(), image(self.dump.as_ref())),
            real_bios: self.dump.is_some(),
            dump: self.dump.clone(),
            identity: self.identity,
            buttons: Buttons::default(),
            clock_speed: self.clock_speed,
            original: self.original.clone(),
            cheats: self.cheats.clone(),
            watch: LoopWatch::default(),
            code: Default::default(),
        };
        gba.set_fine(self.system.ppu.fine.is_some());
        gba.system.set_up_like(&self.system);
        gba.power_on();
        gba
    }

    fn power_on(&mut self) {
        if self.real_bios {
            self.cpu.flush(&mut self.system);
        } else if self.original.is_empty() {
            bios::listen(&mut self.cpu, &mut self.system);
        } else {
            bios::skip(&mut self.cpu, &mut self.system);
        }
    }

    /// The byte at `addr` in work RAM, read without touching the clock; 0 elsewhere.
    pub fn peek(&self, addr: u32) -> u8 {
        self.system.peek(addr)
    }

    /// The ROM as it was given, before any patches.
    pub fn rom(&self) -> &Arc<[u8]> {
        &self.original
    }

    /// The BIOS dump the console runs, when it runs one rather than the BIOS built in.
    pub fn bios(&self) -> Option<&Bios> {
        self.dump.as_ref().filter(|_| self.real_bios)
    }

    /// A hash of the CPU, the clock, work RAM, the I/O registers and the save chip. Two copies of a
    /// console that went the same way have the same, and two that didn't soon differ.
    pub fn check_hash(&self) -> u64 {
        let mut bytes = Vec::with_capacity(0x5_0000);
        for r in self.cpu.r {
            bytes.extend_from_slice(&r.to_le_bytes());
        }
        bytes.extend_from_slice(&self.cpu.cpsr.to_le_bytes());
        bytes.extend_from_slice(&self.system.now.to_le_bytes());
        self.system.memory_for_check(&mut bytes);
        state::fingerprint(&bytes)
    }

    /// Replaces `out` with a state of the whole console, sealed against damage, for a file. A state
    /// is for this version of the crate, and loads into the same game alone.
    pub fn save_state(&self, out: &mut Vec<u8>) {
        self.save(out, true);
    }

    /// The same without the seal, which takes most of the time: for a state the host keeps
    /// in memory and gives back to [`Gba::load_snapshot`] alone.
    pub fn save_snapshot(&self, out: &mut Vec<u8>) {
        self.save(out, false);
    }

    fn save(&self, out: &mut Vec<u8>, sealed: bool) {
        let header = Header {
            model: self.real_bios as u8,
            game: self.identity,
        };
        FORMAT.save(out, header, sealed, (&self.cpu, &self.system));
    }

    /// Returns to a state of this game. One taken with the dump needs it; one taken without runs
    /// on the BIOS built in from then on, as it may be in the middle of one of its calls.
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), StateError> {
        self.load(state, true)
    }

    /// Returns to a state [`Gba::save_snapshot`] wrote.
    pub fn load_snapshot(&mut self, state: &[u8]) -> Result<(), StateError> {
        self.load(state, false)
    }

    fn load(&mut self, state: &[u8], sealed: bool) -> Result<(), StateError> {
        self.watch = LoopWatch::default();
        let state = FORMAT.open(state, sealed)?;
        let header = state.header();
        if header.game != self.identity {
            return Err(StateError::OtherGame);
        }
        if header.model > 1 {
            return Err(StateError::Incompatible);
        }
        let real_bios = header.model == 1;
        let image = match (real_bios, &self.dump) {
            (true, Some(dump)) => Box::new(*dump.0),
            (true, None) => return Err(StateError::Incompatible),
            (false, _) if self.real_bios => bios::image(),
            (false, _) => self.system.bios.clone(),
        };
        let mut cpu = Cpu::new();
        let mut system = System::new(self.system.cart.fresh(), image);
        state.load((&mut cpu, &mut system))?;
        if !system.sane() {
            return Err(StateError::Corrupt);
        }
        system.set_up_like(&self.system);
        system.loaded(self.buttons.keyinput());
        // A state doesn't hold the cards a person does, who still does.
        system.cart.reader.take_cards(&mut self.system.cart.reader);
        system.cart.replaces(&self.system.cart);
        system.ppu.fine = self.system.ppu.fine.take();
        if let Some(fine) = &mut system.ppu.fine {
            fine.forget();
        }
        self.cpu = cpu;
        self.system = system;
        self.real_bios = real_bios;
        Ok(())
    }

    /// The chip the game saves to.
    pub fn save_kind(&self) -> SaveKind {
        self.system.cart.kind()
    }

    /// Changes whenever what the battery keeps does.
    pub fn save_generation(&self) -> u64 {
        self.system.cart.generation()
    }

    /// What the save chip holds, 0xFF where the game has yet to write. This is not a whole save: it
    /// lacks a cartridge's clock, which [`Gba::battery_save`] has.
    pub fn battery_ram(&self) -> Option<&[u8]> {
        self.system.cart.backup_bytes()
    }

    /// What the battery keeps, to write to a save file: the chip's bytes, and behind them, once the
    /// game has used the cartridge's clock, 24 more of this crate's own for that. `None` for a
    /// cartridge without a battery, and while an EEPROM's size isn't known, before the game uses it.
    pub fn battery_save(&self) -> Option<Vec<u8>> {
        self.system.cart.battery_save()
    }

    /// Puts back what the battery kept, from a save file, before the game starts: what
    /// [`Gba::battery_save`] gave, or the chip's bytes alone, as dumpers and other emulators write
    /// them. One with something else behind them, such as another emulator's clock, is refused: cut
    /// that off first.
    pub fn load_battery_save(&mut self, save: &[u8]) -> Result<(), SaveError> {
        self.system.cart.load_battery_save(save)
    }

    /// Runs the cartridge's clock up to the host's local time, in ms since 1970 as if that were
    /// UTC, when it is `at_least_ms` or more behind; true when it did. Between calls the clock runs
    /// with the console, so 1000 is a good value: it then jumps only after a pause. A clock that was
    /// never told the time is set to it, and gives false.
    pub fn catch_up_clock(&mut self, local_ms: u64, at_least_ms: u64) -> bool {
        self.system.cart.gpio.rtc.catch_up(local_ms, at_least_ms)
    }

    /// Runs until the next frame is drawn, at the start of VBlank.
    pub fn run_frame(&mut self) {
        while self.run_until(u64::MAX) != Stop::Frame {}
    }

    /// Runs until the next frame is drawn, or the clock reaches `limit` or a little past, or a
    /// transfer this console starts on a cable needs the other console.
    fn run_until(&mut self, limit: u64) -> Stop {
        if self.system.wired.as_ref().is_some_and(|w| w.started.is_some()) {
            return Stop::Cable;
        }
        if self.system.now >= limit {
            return Stop::Limit;
        }
        self.system.stopped = false;
        self.system.set_limit(limit);
        let stop = loop {
            // A frame ends between instructions, where states are taken.
            if self.system.frame_done && !self.system.mid_step() {
                break Stop::Frame;
            }
            if self.system.stopped {
                let started = self.system.wired.as_ref().is_some_and(|w| w.started.is_some());
                break if started { Stop::Cable } else { Stop::Limit };
            }
            self.step();
        };
        self.system.set_limit(u64::MAX);
        if stop == Stop::Frame {
            self.system.frame_done = false;
            self.system.motor_frame();
            // One that ends late, after a long transfer, has some of the next in it.
            self.system.ppu.catch_up(self.system.now);
            // And equal consoles have equal states.
            self.system.prefetch.settle(self.system.now);
            let ticks = CYCLES_PER_FRAME as u64 * rtc::TICKS_PER_CYCLE / self.clock_speed as u64;
            self.system.cart.gpio.rtc.run(ticks);
            for cheat in &self.cheats {
                cheat.run(&mut self.system);
            }
        }
        stop
    }

    /// Turns on these cheats, and off any others.
    pub fn set_cheats(&mut self, cheats: &[cheat::Cheat]) {
        let cheats: Vec<_> = cheats.iter().filter(|cheat| !cheat.is_empty()).cloned().collect();
        let patches = |cheats: &[cheat::Cheat]| -> Vec<(u32, u16)> {
            cheats.iter().flat_map(|cheat| &cheat.patches).copied().collect()
        };
        let patched = patches(&cheats);
        if patched != patches(&self.cheats) {
            self.system.cart.rom = if patched.is_empty() {
                self.original.clone()
            } else {
                Arc::from(cheat::patched(&self.original, &patched))
            };
            self.code.pages.forget();
            self.watch = LoopWatch::default();
        }
        self.cheats = cheats;
    }

    /// How many times faster than the console it runs, which the cartridge's clock does not.
    pub fn set_clock_speed(&mut self, speed: u32) {
        self.clock_speed = speed.max(1);
    }

    /// Appends the sound made since the last call, left and right in turn from -1 to 1. A
    /// host that plays none still has to call it, or the samples pile up.
    pub fn drain_audio(&mut self, out: &mut Vec<f32>) {
        self.system.apu.render(self.system.now);
        self.system.apu.drain(out);
    }

    /// Makes this many times the sample rate [`Gba::new`] was given, from 0.5 to 2, for a host to
    /// keep pace with its audio device's clock.
    pub fn set_resample_ratio(&mut self, ratio: f64) {
        self.system.apu.set_ratio(ratio);
    }

    fn step(&mut self) {
        let system = &mut self.system;
        if system.owes() {
            system.pay_owed();
            return;
        }
        if system.dma_ended {
            system.dma_ended = false;
        } else if system.paused.is_some() {
            bios::go_on_paused(&mut self.cpu, system);
            return;
        } else if system.dma_paused() || system.dma_ready_to_fetch() {
            if system.dma_paused() {
                system.go_on_dma(true);
            } else {
                system.run_dmas_to_limit();
            }
            // A transfer can take long: a console on a cable looks at the clock again first.
            if system.dma_paused() {
                return;
            }
            if system.stopped {
                system.dma_ended = true;
                return;
            }
        }
        // On a cable, transfers start here, where they can stop at the limit, and not in the
        // middle of an instruction.
        system.defer_dma = system.wired.is_some();
        self.step_cpu();
        self.system.defer_dma = false;
    }

    #[inline(always)]
    fn step_cpu(&mut self) {
        let system = &mut self.system;
        while system.halted {
            if system.irq_waiting() {
                system.wake();
                break;
            }
            if !system.skip_to_event() {
                return;
            }
        }
        if system.ime && system.irq_ready() {
            self.cpu.interrupt(system);
        }
        // Until an event or an I/O write, nothing but the CPU can change: no transfer, no halt,
        // and no interrupt to take while none waits or the CPU keeps them masked.
        system.dirty = false;
        system.masked = false;
        if !system.may_skip(false) {
            if system.may_skip(true) && self.cpu.cpsr & cpu::I != 0 {
                system.masked = true;
                self.run_cpu::<true>();
            } else {
                let pc = self.cpu.r[15];
                self.cpu.step(&mut self.system);
                if self.cpu.branched() {
                    self.branched(pc);
                }
            }
            return;
        }
        self.run_cpu::<false>();
    }

    /// Runs instructions until an event or an I/O write leaves something to see to before the
    /// next, or a BIOS call; with `MASKED`, also until interrupts are let in.
    /// No transfer waits meanwhile: only an event or a write starts one.
    #[inline(always)]
    fn run_cpu<const MASKED: bool>(&mut self) {
        loop {
            if self.quick() {
                match self.run_quick() {
                    Left::Dirty => return,
                    Left::Loop => {
                        if !self.watch_loop() || MASKED && self.cpu.cpsr & cpu::I == 0 {
                            return;
                        }
                        continue;
                    }
                    Left::Step => {}
                }
                let at = self.cpu.r[15];
                self.cpu.step(&mut self.system);
                if self.cpu.branched() && !self.branched(at) {
                    return;
                }
                if self.system.dirty || MASKED && self.cpu.cpsr & cpu::I == 0 {
                    return;
                }
                continue;
            }
            let mut held = self.cpu.held();
            // Where the instruction that branches was.
            let mut at;
            if self.cpu.thumb() {
                // Interrupts are let in only by a branch here.
                loop {
                    at = held.pc;
                    held = self.cpu.step_thumb(&mut self.system, held);
                    if self.cpu.branched() {
                        break;
                    }
                    if self.system.dirty {
                        self.cpu.put_back(held);
                        return;
                    }
                }
            } else {
                loop {
                    at = held.pc;
                    held = self.cpu.step_arm(&mut self.system, held);
                    if self.cpu.branched() {
                        break;
                    }
                    if self.system.dirty || MASKED && self.cpu.cpsr & cpu::I == 0 {
                        self.cpu.put_back(held);
                        return;
                    }
                }
            }
            // After a branch the CPU holds its own pipeline again.
            if !self.branched(at) {
                return;
            }
            if self.system.dirty || MASKED && self.cpu.cpsr & cpu::I == 0 {
                return;
            }
        }
    }

    /// After an instruction at `pc` branched: false when it was a BIOS call, or something else
    /// that the CPU has to look around after.
    #[inline(always)]
    fn branched(&mut self, pc: u32) -> bool {
        if let Some(comment) = self.cpu.take_swi() {
            self.bios_call(comment);
            return false;
        }
        let head = self.cpu.r[15];
        if head < pc && pc - head <= LOOP_SPAN && self.watch.due(head) {
            return self.watch_loop();
        }
        true
    }
}
