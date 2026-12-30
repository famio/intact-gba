//! Everything the CPU reaches through the bus: memory, I/O and the clock that drives them.

mod bulk;
pub mod quick;

use crate::apu::{self, Apu};
use crate::bus::{Access, Bus};
use crate::cart::Cart;
use crate::dma::{self, Dma, Timing};
use crate::ereader::Reader;
use crate::ppu::{self, Ppu};
use crate::prefetch::Prefetch;
use crate::sio;
use crate::timer::{self, Timer};
use crate::wire::{self, Wired};
use crate::wireless::{Adapter, Packet};

/// The most of a wait for the picture that goes by in the middle of an instruction on a cable,
/// where two scaled backgrounds can hold an access up for most of a line and a console may run
/// no more than `wire::OVERRUN` past its turn. The rest goes by right after the instruction, in
/// steps of this.
const STALL_AT_ONCE: u64 = 64;

/// The console's clock, in cycles a second.
pub const CLOCK_HZ: u32 = 16_777_216;
const PREFETCH: u16 = 1 << 14;
/// The CPU runs on for this long after starting a transfer, until the transfer takes the bus.
const DMA_DELAY: u64 = 2;
/// A blanking transfer waits `DMA_DELAY` from its start too, which for H-blank comes this long
/// after the flag rises; V-blank's comes with its flag (hw-test status-irq-dma's DMA timings,
/// taken on the console).
const HBLANK_DMA_LAG: u64 = 1;
/// And video capture's this long after its line starts (the same test's).
const CAPTURE_DMA_LAG: u64 = 3;
/// The lines video capture runs on (GBATEK): it starts only on the first, and is over on the
/// line after the last.
const CAPTURE_LINES: std::ops::RangeInclusive<u16> = 2..=161;
/// A transfer's two internal cycles come after its last access, before the CPU has the bus
/// back: it reads at once as it takes the bus (NanoBoyAdvance's hw-test start-delay, taken on
/// the console). The cartridge's prefetch buffer, though, is stopped by a transfer's access as
/// one this much later would stop it, as if those cycles had come first; the mGBA suite's DMA
/// timings with the buffer on, also taken on the console, show that.
const DMA_STOP_LAG: u64 = 2;
/// Cycles in a frame.
pub const CYCLES_PER_FRAME: u32 = 280_896;

pub const IRQ_VBLANK: u16 = 1;
pub const IRQ_HBLANK: u16 = 2;
pub const IRQ_VCOUNT: u16 = 4;
const IRQ_TIMER: u16 = 8;
const IRQ_SERIAL: u16 = 0x80;
const IRQ_DMA: u16 = 0x100;
const IRQ_KEYPAD: u16 = 0x1000;
const IRQ_CART: u16 = 0x2000;

pub const BIOS_SIZE: usize = 0x4000;
const EWRAM_SIZE: usize = 0x4_0000;
const IWRAM_SIZE: usize = 0x8000;
/// EWRAM's cycles for a byte or halfword and for a word, at MEMCNT's default, the only
/// setting modelled.
const EWRAM_16: u64 = 3;
const EWRAM_32: u64 = 6;
/// The fewest units of a transfer worth moving at once.
const AT_ONCE: u32 = 8;

// The events the clock schedules, as indices into `due`.
const PPU: usize = 0;
const TIMERS: usize = 1;
const SIO: usize = 5;
const EVENTS: usize = 6;
// Not one of `due`: where the host asked the clock to stop.
const LIMIT: usize = EVENTS;
// Nor this: a Card e-Reader's next line, whose time the cartridge keeps.
const CARD: usize = EVENTS + 1;
const NEVER: u64 = u64::MAX;
const IRQ_DELAY: u64 = 4;
/// IF shows an interrupt this long after what raised it (hw-test status-irq-dma's IF against
/// DISPSTAT, taken on the console).
const IF_DELAY: u64 = 2;
/// How long after IME is set an interrupt already waiting can be taken. NBA's hw-test
/// irq-delay passes with 1 to 3; 2 sits in the middle.
const IME_DELAY: u64 = 2;
/// The fewest cycles a halt lasts.
const HALT_LEAST: u64 = 2;
/// The least time from one of the lines' events to the next.
const LINE_EVENTS_APART: u64 = ppu::CYCLES_PER_LINE - ppu::HBLANK_CYCLE;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LinePhase {
    #[default]
    Visible,
    HBlank,
}
crate::state::snapshot_enum!(LinePhase { Visible, HBlank });

// Cycles per access by region (address bits 24-27): 8- and 16-bit, then 32-bit, non-sequential
// and sequential.
#[derive(Clone, Copy, Default)]
struct Waits {
    n16: u8,
    s16: u8,
    n32: u8,
    s32: u8,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LoopState {
    prefetch: (u32, u64, u64),
    open_bus: u32,
    bios_latch: u32,
    in_bios: bool,
    waitcnt: u16,
    cart_restart: bool,
    pub events: u32,
    pub touches: u32,
}

#[derive(Clone)]
pub struct System {
    pub now: u64,
    due: [u64; EVENTS],
    next: u64,
    /// The event due at `next`: the first of those due then.
    next_event: usize,
    phase: LinePhase,
    /// Set when the frame is drawn, at the start of VBlank.
    pub frame_done: bool,

    pub bios: Box<[u8; BIOS_SIZE]>,
    /// The last opcode fetched from the BIOS, which is all its reads give once the CPU runs
    /// elsewhere.
    bios_latch: u32,
    in_bios: bool,
    /// What reads of nothing give: the opcodes last fetched, as the bus still carries them, or
    /// what a transfer since moved last.
    open_bus: u32,
    /// While a DMA runs, `open_bus` holds its latch, and the BIOS is shut to it too.
    dma_running: bool,
    /// Set by a read nothing answered, which leaves a DMA's latch as it was.
    floated: bool,
    ewram: Box<[u8; EWRAM_SIZE]>,
    iwram: Box<[u8; IWRAM_SIZE]>,
    /// For each 64 bytes of IWRAM, whether the quick way knows them as code: `KNOWN`, which a
    /// write there makes `CHANGED`, and `NEAR` where it has fetched from them, or may have.
    code_lines: Box<[u8; IWRAM_SIZE / 64]>,
    /// Whether any is `CHANGED`.
    code_changed: bool,
    /// What a transfer moves at once, on its way.
    moving: Box<[u8; bulk::PART]>,
    pub cart: Cart,
    pub ppu: Ppu,
    pub apu: Apu,
    pub timers: [Timer; 4],
    pub dmas: [Dma; 4],
    /// Channels waiting to run, by bit.
    dma_pending: u8,
    /// When the waiting transfers may take the bus.
    dma_at: u64,
    /// Whether video capture is under way: channel 3 was set to it as its first line came.
    capturing: bool,

    waits: [Waits; 16],
    waitcnt: u16,
    pub prefetch: Prefetch,
    pub ie: u16,
    pub irq_flags: u16,
    /// When an enabled interrupt last came to be waiting; the CPU sees it a few cycles on.
    irq_since: u64,
    /// When each interrupt was last raised, by its bit in IF, and the last of those.
    irq_raised: [u64; 14],
    irq_last: u64,
    /// The interrupts whose bit in IF was clear when they were raised.
    irq_new: u16,
    pub ime: bool,
    pub halted: bool,
    postflg: u8,
    /// KEYINPUT: a bit per button, clear while it is held.
    pub keys: u16,
    /// The buttons the host says are held, which `keys` shows unless the Game Boy Player
    /// holds more.
    held: u16,
    keycnt: u16,
    /// The Game Boy Player the console sits in, for the games that use one.
    pub player: crate::gbp::Player,
    pub motor: Motor,
    /// Internal memory control at 0x04000800, repeated every 64 KiB; kept, not acted on.
    memcnt: u32,
    /// Counts of events run, and of the CPU's writes and of its reads that change something or
    /// depend on the time, which `Gba` watches to find a loop that does the same each time round.
    pub events: u32,
    pub touches: u32,
    /// Set once an event or an I/O write leaves something for `Gba::step` to see to before the
    /// next instruction, which clears it.
    pub dirty: bool,
    /// Whether `Gba::step` knows of an interrupt that waits for the CPU to let it in.
    pub masked: bool,
    /// Set once a transfer has had the bus: the CPU's next access to the cartridge starts afresh,
    /// whatever it had going before.
    cart_restart: bool,
    /// Where Thumb code last went on after a branch, if no transfer has ended since.
    refilled: u32,
    /// What the other I/O registers last had written, by byte.
    io: Box<[u8; 0x400]>,
    /// When a Card e-Reader's next line is ready, as the cartridge has it, or `NEVER`.
    card_due: u64,
    /// What `shown_next` gives, or 0 until it is worked out again.
    shown: u64,
    /// Where the host asked the clock to stop, or `NEVER`.
    limit: u64,
    /// Set when the clock reached `limit`, or a transfer on the cable needs the other console.
    pub stopped: bool,
    /// The link cable to a second console, while there is one.
    pub wired: Option<Box<Wired>>,
    /// A BIOS call stopped at `limit`, which the CPU goes on with before anything else.
    pub paused: Option<crate::bios::Paused>,
    /// A transfer stopped at `limit` the same way, which goes on before anything else.
    dma_paused: Option<PausedDma>,
    /// Transfers ended past `limit`: the step they're in goes on, as it would have unstopped,
    /// before a frame may end.
    pub dma_ended: bool,
    /// Cycles of a wait for the picture still to go by before anything else; see
    /// `STALL_AT_ONCE`.
    owed: u64,
    /// Whether transfers that come due wait for the next step rather than run at once.
    pub defer_dma: bool,
    /// A console with no cartridge waiting for a program over the cable, with no BIOS dump.
    pub listener: crate::listen::Listener,
}

crate::state::snapshot!(System {
    now: u64,
    due: [u64; EVENTS],
    phase: LinePhase,
    bios_latch: u32,
    in_bios: bool,
    open_bus: u32,
    ewram: Box<[u8; EWRAM_SIZE]>,
    iwram: Box<[u8; IWRAM_SIZE]>,
    cart: Cart,
    ppu: Ppu,
    apu: Apu,
    timers: [Timer; 4],
    dmas: [Dma; 4],
    dma_pending: u8,
    dma_at: u64,
    capturing: bool,
    waitcnt: u16,
    prefetch: Prefetch,
    ie: u16,
    irq_flags: u16,
    irq_since: u64,
    irq_raised: [u64; 14],
    irq_last: u64,
    irq_new: u16,
    ime: bool,
    halted: bool,
    postflg: u8,
    cart_restart: bool,
    keycnt: u16,
    memcnt: u32,
    io: Box<[u8; 0x400]>,
    listener: crate::listen::Listener,
    player: crate::gbp::Player,
} skip { refilled, next, next_event, frame_done, bios, code_lines, moving, code_changed, waits, keys, held, dma_running, floated, events, touches, dirty, masked, card_due, shown, limit, stopped, wired, paused, dma_paused, dma_ended, owed, defer_dma, motor });

impl LoopState {
    /// Whether it is the same but for how many events and writes there have been.
    pub fn same_but_counts(&self, other: &Self) -> bool {
        let Self { events, touches, .. } = other;
        *other == Self { events: *events, touches: *touches, ..self.clone() }
    }
}

/// How long the cartridge's motor runs in each frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Motor {
    /// When the frame started, and when the motor last switched in it, or the frame's start.
    frame: u64,
    since: u64,
    /// How many of the frame's cycles before then it ran.
    ran: u64,
    /// How much of the frame before it ran, from 0 to 1.
    pub share: f32,
}

impl System {
    pub fn new(cart: Cart, bios: Box<[u8; BIOS_SIZE]>) -> Self {
        let player = crate::gbp::Player::new(&cart.rom);
        let mut system = Self {
            now: 0,
            due: [NEVER; EVENTS],
            next: NEVER,
            next_event: 0,
            phase: LinePhase::Visible,
            frame_done: false,
            bios,
            bios_latch: 0,
            in_bios: false,
            open_bus: 0,
            dma_running: false,
            floated: false,
            ewram: Box::new([0; EWRAM_SIZE]),
            iwram: Box::new([0; IWRAM_SIZE]),
            code_lines: Box::new([0; IWRAM_SIZE / 64]),
            moving: Box::new([0; bulk::PART]),
            code_changed: false,
            cart,
            ppu: Ppu::new(),
            apu: Apu::new(),
            timers: Default::default(),
            dmas: Default::default(),
            dma_pending: 0,
            dma_at: 0,
            capturing: false,
            waits: [Waits::default(); 16],
            waitcnt: 0,
            prefetch: Prefetch::default(),
            ie: 0,
            irq_flags: 0,
            irq_since: 0,
            irq_raised: [0; 14],
            irq_last: 0,
            irq_new: 0,
            ime: false,
            halted: false,
            postflg: 0,
            keys: 0x3FF,
            held: 0x3FF,
            keycnt: 0,
            player,
            motor: Motor::default(),
            memcnt: 0x0D00_0020,
            events: 0,
            touches: 0,
            dirty: false,
            masked: false,
            cart_restart: false,
            refilled: u32::MAX,
            io: Box::new([0; 0x400]),
            card_due: NEVER,
            shown: 0,
            limit: NEVER,
            stopped: false,
            wired: None,
            paused: None,
            dma_paused: None,
            dma_ended: false,
            owed: 0,
            defer_dma: false,
            listener: crate::listen::Listener::default(),
        };
        system.set_waitcnt(0);
        system.schedule(PPU, ppu::HBLANK_CYCLE);
        system
    }

    /// Notes a write to IWRAM at `at`, where there may be code.
    #[inline(always)]
    fn over_code(&mut self, at: usize) {
        let line = &mut self.code_lines[at / 64 % (IWRAM_SIZE / 64)];
        if *line & quick::KNOWN != 0 {
            *line = quick::NEAR | quick::CHANGED;
            self.code_changed = true;
        }
    }

    /// The byte at `addr` in either work RAM, or 0.
    pub fn peek(&self, addr: u32) -> u8 {
        match addr >> 24 {
            0x2 => self.ewram[addr as usize & (EWRAM_SIZE - 1)],
            0x3 => self.iwram[addr as usize & (IWRAM_SIZE - 1)],
            _ => 0,
        }
    }

    /// The memories the game reads and writes, for `Gba::check_hash`.
    pub fn memory_for_check(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.ewram[..]);
        out.extend_from_slice(&self.iwram[..]);
        out.extend_from_slice(&self.io[..]);
        if let Some(backup) = self.cart.backup_bytes() {
            out.extend_from_slice(backup);
        }
    }

    /// An I/O register as the CPU would read it, at `offset` from 0x04000000.
    #[cfg(test)]
    pub fn io_for_test(&mut self, offset: usize) -> u16 {
        self.io_read16(0x0400_0000 + offset as u32)
    }

    #[cfg(test)]
    pub fn ewram(&self) -> &[u8] {
        &self.ewram[..]
    }

    #[cfg(test)]
    pub fn ewram_mut(&mut self) -> &mut [u8] {
        &mut self.ewram[..]
    }

    #[cfg(test)]
    pub fn iwram(&self) -> &[u8] {
        &self.iwram[..]
    }

    /// Works out again what a state leaves out, once one is loaded.
    pub fn loaded(&mut self, keys: u16) {
        self.prefetch.loaded();
        self.code_lines.fill(quick::CHANGED);
        self.code_changed = true;
        self.set_waitcnt(self.waitcnt);
        self.card_due = self.cart.reader.due();
        self.find_next();
        self.held = keys;
        self.keys = self.shown_keys();
        self.apu.restart_output();
        self.ppu.loaded();
        self.motor = Motor { frame: self.now, since: self.now, ..Motor::default() };
    }

    /// Writes to the cartridge's ROM, where its port may switch its motor.
    fn cart_write(&mut self, addr: u32, value: u16) {
        let ran = self.cart.gpio.rumbling();
        self.cart.write_rom16(addr, value);
        if self.cart.gpio.rumbling() != ran {
            if ran {
                self.motor.ran += self.now - self.motor.since;
            }
            self.motor.since = self.now;
        }
    }

    /// At a frame's end, works out how much of it the cartridge's motor ran.
    pub fn motor_frame(&mut self) {
        let motor = &mut self.motor;
        if self.cart.gpio.rumbling() {
            motor.ran += self.now - motor.since;
        }
        let share = motor.ran as f32 / (self.now - motor.frame).max(1) as f32;
        *motor = Motor { frame: self.now, since: self.now, ran: 0, share };
    }

    /// Takes over what the host has set on another: the sound's rate and the sensors.
    pub fn set_up_like(&mut self, other: &Self) {
        self.apu.set_up_like(&other.apu);
        self.cart.gpio.light = other.cart.gpio.light;
        self.cart.gpio.turn = other.cart.gpio.turn;
        self.cart.tilt.gravity = other.cart.tilt.gravity;
    }

    /// Whether what a state gave is something this machine can run on from.
    pub fn sane(&self) -> bool {
        self.ppu.vcount < ppu::LINES
            && self
                .due
                .iter()
                .all(|&at| at == NEVER || at + ppu::CYCLES_PER_LINE >= self.now)
            && self.irq_since <= self.now + ppu::MATCH_LAG
            && self.irq_last <= self.now + ppu::MATCH_LAG
            && self.prefetch.sane(self.now)
            && self.apu.sane()
            && self.dma_at <= self.now + CAPTURE_DMA_LAG + DMA_DELAY
            && (self.cart.reader.due() == NEVER || self.cart.reader.sane(self.now))
    }

    /// Notes the CPU leaving the BIOS, with `latch` the last word it fetched there.
    pub fn leave_bios(&mut self, latch: u32) {
        self.bios_latch = latch;
        self.in_bios = false;
    }

    /// Leaves the registers as the BIOS does when it hands over to the game.
    pub fn boot_from_bios(&mut self, latch: u32) {
        self.bios_latch = latch;
        self.in_bios = false;
        self.postflg = 1;
        self.apu.write(0x88, 0x200, self.now);
    }

    /// Takes a machine just made to where the BIOS's start-up leaves it, `into` a line, `lines`
    /// after power on: in forced blank, with the clock and what counts by it as far on.
    pub fn started_up(&mut self, lines: u64, into: u64) {
        let line_start = lines * ppu::CYCLES_PER_LINE;
        self.now = line_start + into;
        self.motor = Motor { frame: self.now, since: self.now, ..Motor::default() };
        self.ppu.started_up((lines % ppu::LINES as u64) as u16, line_start);
        self.schedule(PPU, line_start + ppu::HBLANK_CYCLE);
        self.apu.started_up(self.now);
        // What the start-up jingle's volumes, the timer it ran by and RCNT were last given.
        for (offset, value) in [(0x82, 0x880E), (0x134, 0x8000)] {
            self.io_write16(0x0400_0000 | offset, value);
        }
        self.timers[0] = Timer::stopped_at(0xFFA0);
    }

    /// Whether an enabled interrupt is waiting, which wakes a halted CPU whatever IME says.
    pub fn irq_waiting(&self) -> bool {
        self.ie & self.irq_flags & 0x3FFF != 0
    }

    /// Whether the CPU sees a waiting interrupt yet.
    pub fn irq_ready(&self) -> bool {
        self.irq_waiting() && self.now >= self.irq_since + IRQ_DELAY
    }

    /// How long ago the last V-blank started.
    pub fn since_vblank(&self) -> u64 {
        let lines = (self.ppu.vcount + ppu::LINES - ppu::HEIGHT as u16) % ppu::LINES;
        self.now - self.ppu.line_start + lines as u64 * ppu::CYCLES_PER_LINE
    }

    /// Lets what an I/O write in the middle of a call the stand-in BIOS makes in Rust starts
    /// happen there and then, as it would between the BIOS's instructions: a transfer runs, and
    /// a halt waits for an interrupt to wake the CPU before the call goes on. A transfer just
    /// started runs at once rather than `DMA_DELAY` later: the call's cycles come in lumps, and
    /// the CPU's wait for it is the same.
    ///
    /// A halt that nothing ends within a frame is left to the CPU's own loop once the call is
    /// done, so that frames go on coming.
    pub fn settle(&mut self) {
        let give_up = self.now + ppu::CYCLES_PER_LINE * ppu::LINES as u64;
        loop {
            if self.dma_pending != 0 && !self.dma_running {
                self.run_dmas();
            }
            // Also at the host's limit, as a halt waited out in the middle of an access is.
            if !self.halted || self.now >= give_up || self.stopped {
                return;
            }
            if self.irq_waiting() {
                self.wake();
            } else {
                self.skip_to_event();
            }
        }
    }

    /// Halts the CPU. One that halts with an interrupt already waiting still stops for
    /// `HALT_LEAST` cycles, and as it waits for no other, the time that one came is put on.
    fn halt(&mut self) {
        self.halted = true;
        if self.irq_waiting() {
            self.irq_since = self
                .irq_since
                .max((self.now + HALT_LEAST).saturating_sub(IRQ_DELAY));
        }
    }

    /// Leaves halt once the waiting interrupt reaches the CPU.
    pub fn wake(&mut self) {
        self.halted = false;
        let ready = self.irq_since + IRQ_DELAY;
        if self.now < ready {
            self.tick(ready - self.now);
        }
    }

    fn raise(&mut self, flags: u16, at: u64) {
        let mut bits = flags;
        while bits != 0 {
            self.irq_raised[bits.trailing_zeros() as usize] = at;
            bits &= bits - 1;
        }
        self.irq_last = self.irq_last.max(at);
        self.irq_new = self.irq_new & !flags | flags & !self.irq_flags;
        self.set_irq(self.ie, self.irq_flags | flags, at);
    }

    /// The interrupts raised too lately for IF to have taken them in.
    #[inline(always)]
    fn irqs_coming(&self) -> u16 {
        if self.now >= self.irq_last + IF_DELAY {
            return 0;
        }
        let coming = self.irq_raised.iter().enumerate();
        coming.fold(0, |bits, (bit, &at)| bits | u16::from(self.now < at + IF_DELAY) << bit)
    }

    /// IF as the CPU reads it.
    fn read_if(&mut self) -> u16 {
        let coming = self.irqs_coming();
        if coming != 0 {
            // It changes with no event.
            self.touches = self.touches.wrapping_add(1);
        }
        self.irq_flags & !(coming & self.irq_new)
    }

    /// A write to IF clears the `bits` it has by then: one still on its way comes all the same.
    #[inline(always)]
    fn acknowledge(&mut self, bits: u16) {
        let coming = self.irqs_coming();
        self.irq_new |= coming & bits;
        self.irq_flags &= !(bits & !coming);
    }

    /// A write to IME.
    #[inline(always)]
    fn enable_irqs(&mut self, on: bool) {
        // An interrupt already waiting reaches the CPU only IME_DELAY after IME is set. Moving the
        // time it came on to match changes nothing else: a halt, which it also ends, can't start
        // before then.
        if on && !self.ime && self.irq_waiting() {
            self.irq_since =
                self.irq_since.max((self.now + IME_DELAY).saturating_sub(IRQ_DELAY));
        }
        self.ime = on;
    }

    /// Every change to IE or IF goes through here, to note when an interrupt came to wait.
    fn set_irq(&mut self, ie: u16, flags: u16, at: u64) {
        let was = self.irq_waiting();
        self.ie = ie;
        self.irq_flags = flags;
        if !was && self.irq_waiting() {
            self.irq_since = at;
        }
    }

    fn schedule(&mut self, event: usize, at: u64) {
        self.due[event] = at;
        self.find_next();
    }

    fn find_next(&mut self) {
        self.shown = 0;
        (self.next, self.next_event) = (NEVER, 0);
        for (event, &at) in self.due.iter().enumerate() {
            if at < self.next {
                (self.next, self.next_event) = (at, event);
            }
        }
        if self.card_due < self.next {
            (self.next, self.next_event) = (self.card_due, CARD);
        }
        if self.limit < self.next {
            (self.next, self.next_event) = (self.limit, LIMIT);
        }
    }

    /// Stops the clock at `at` or soon after: `stopped` is set once it gets there.
    pub fn set_limit(&mut self, at: u64) {
        self.limit = at;
        self.find_next();
    }

    /// Runs the clock on by `cycles`, and every event that comes due.
    #[inline(always)]
    pub fn tick(&mut self, cycles: u64) {
        self.tick_to(self.now + cycles);
    }

    /// Runs the clock on to `at`, no earlier than now.
    #[inline(always)]
    pub fn tick_to(&mut self, at: u64) {
        self.now = at;
        if at >= self.next {
            self.run_events();
        }
    }

    /// What the CPU's state together with this decides about the next instructions, the time
    /// taken out; see `Gba::watch_loop`.
    pub fn loop_state(&self) -> LoopState {
        LoopState {
            prefetch: self.prefetch.relative(self.now),
            open_bus: self.open_bus,
            bios_latch: self.bios_latch,
            in_bios: self.in_bios,
            waitcnt: self.waitcnt,
            cart_restart: self.cart_restart,
            events: self.events,
            touches: self.touches,
        }
    }

    /// Whether the clock may be run on with nothing happening but the CPU going round a loop:
    /// no transfer waiting and no interrupt about to be taken.
    pub fn may_skip(&self, irqs_masked: bool) -> bool {
        self.dma_pending == 0 && !(self.ime && self.irq_waiting() && !irqs_masked)
    }

    /// Runs the clock on by `cycles`, short of the next event, which a loop the CPU goes round
    /// unchanged would have taken.
    pub fn skip(&mut self, cycles: u64) {
        debug_assert!(self.now + cycles < self.next);
        self.now += cycles;
        self.prefetch.shift(cycles);
    }

    /// Runs the clock on by `round`, one time round such a loop, over the next event, if it is one
    /// that nothing in the loop sees, and there is no other meanwhile. `reads` is whether the loop
    /// reads the I/O register at an offset.
    pub fn pass_event(&mut self, round: u64, reads: impl Fn(usize) -> bool) -> bool {
        // The frame ends as soon as the CPU stops.
        if self.frame_done {
            return false;
        }
        let (event, end) = (self.next_event, self.now + round);
        // The next of the same kind comes no sooner than this, by which `end` is past.
        let again = match event {
            PPU if self.line_event_shows(&reads) => return false,
            PPU => LINE_EVENTS_APART,
            TIMERS..SIO if self.timer_shows(event - TIMERS) => return false,
            TIMERS..SIO => self.timers[event - TIMERS].period(),
            _ => return false,
        };
        let others = self.due.iter().enumerate().filter(|(other, _)| *other != event);
        if again <= round
            || others.map(|(_, at)| *at).min().is_some_and(|at| at <= end)
            || self.card_due <= end
            || self.limit <= end
        {
            return false;
        }
        self.now = end;
        self.prefetch.shift(round);
        self.run_events();
        self.dirty = false;
        true
    }

    /// When the first event comes due that the CPU could notice without an access to I/O or the
    /// picture's memories: one that raises an interrupt, starts a transfer, or ends a frame or
    /// the host's time. Those before it may as well wait for `catch_up`.
    #[inline(always)]
    pub fn shown_next(&mut self) -> u64 {
        if self.shown == 0 {
            self.shown = self.find_shown();
        }
        self.shown
    }

    #[inline(never)]
    fn find_shown(&self) -> u64 {
        // A frame that is over ends at the very next event.
        if self.frame_done || self.stopped || self.wired.is_some() {
            return self.next;
        }
        let mut next = self.lines_shown_next().min(self.due[SIO]);
        next = next.min(self.card_due).min(self.limit);
        for index in 0..self.timers.len() {
            let due = self.due[TIMERS + index];
            if due < next {
                // What the one after it does isn't known yet.
                let quiet = !self.timer_shows(index);
                next = next.min(due + if quiet { self.timers[index].period() } else { 0 });
            }
        }
        next
    }

    /// The same of the lines' events.
    fn lines_shown_next(&self) -> u64 {
        let due = self.due[PPU];
        if self.line_event_shows(&|_| false) {
            return due;
        }
        let dispstat = self.ppu.reg(ppu::DISPSTAT);
        // The line that starts next, and when.
        let vcount = (self.ppu.vcount + 1) % ppu::LINES;
        let start = match self.phase {
            LinePhase::Visible => due + LINE_EVENTS_APART,
            LinePhase::HBlank => due,
        };
        if self.capturing || self.dmas[3].captures() || self.player.plugged {
            return start;
        }
        let lines_to = |line: u16| (line + ppu::LINES - vcount) % ppu::LINES;
        let mut lines = lines_to(ppu::HEIGHT as u16);
        if dispstat & ppu::MATCH_IRQ != 0 && dispstat >> 8 < ppu::LINES {
            lines = lines.min(lines_to(dispstat >> 8));
        }
        let shown = start + lines as u64 * ppu::CYCLES_PER_LINE;
        if dispstat & ppu::HBLANK_IRQ != 0 || self.dma_waits_for(Timing::HBlank) {
            return shown.min(start + ppu::HBLANK_CYCLE);
        }
        shown
    }

    /// Has the events that have come due by `now` run, which `shown_next` let wait.
    #[inline(always)]
    pub fn catch_up(&mut self, now: u64) {
        if now >= self.next {
            self.now = now;
            self.run_events();
        }
    }

    fn dma_waits_for(&self, timing: Timing) -> bool {
        self.dmas.iter().any(|dma| dma.control & dma::ENABLE != 0 && dma.timing() == timing)
    }

    /// Whether the next of the lines' events may do more than draw, for a loop that reads what
    /// `reads` says.
    fn line_event_shows(&self, reads: &impl Fn(usize) -> bool) -> bool {
        let dispstat = self.ppu.reg(ppu::DISPSTAT);
        reads(ppu::DISPSTAT)
            || match self.phase {
                LinePhase::Visible => {
                    dispstat & ppu::HBLANK_IRQ != 0
                        || self.dma_waits_for(Timing::HBlank)
                }
                LinePhase::HBlank => {
                    let vcount = (self.ppu.vcount + 1) % ppu::LINES;
                    vcount == ppu::HEIGHT as u16
                        || vcount == dispstat >> 8 && dispstat & ppu::MATCH_IRQ != 0
                        || self.capturing
                        || self.dmas[3].captures()
                        || self.player.plugged
                        || reads(ppu::VCOUNT)
                }
            }
    }

    /// Whether timer `index`'s overflow does more than move the sound on.
    fn timer_shows(&self, index: usize) -> bool {
        let on = timer::ENABLE | timer::CASCADE;
        self.timers[index].control & timer::IRQ != 0
            || self.timers.get(index + 1).is_some_and(|next| next.control & on == on)
            || index < 2 && self.apu.overflow_refills(index)
    }

    /// Whether a read from `addr` gives the same as long as the game runs.
    pub fn never_changes(&self, addr: u32) -> bool {
        match addr >> 24 {
            0 => self.in_bios,
            0x08..=0x0C => self.cart.rom16_pair(addr & !3).is_some(),
            _ => false,
        }
    }

    /// What a read of `size` bytes from `addr` gives, for what only events and writes change, and
    /// that takes as long each time: `None` for anything else.
    pub fn peek_waiting(&self, addr: u32, size: u32) -> Option<u32> {
        let at = addr as usize & !(size as usize - 1);
        let word = match addr >> 24 {
            2 => read32(&self.ewram[..], at & (EWRAM_SIZE - 1)),
            3 => read32(&self.iwram[..], at & (IWRAM_SIZE - 1)),
            4 => match addr & 0xFF_FFFC {
                0x004 if at & 2 != 0 || !self.ppu.match_comes(self.now) => {
                    self.ppu.dispstat(self.now) as u32 | (self.ppu.vcount as u32) << 16
                }
                0x130 => self.keys as u32 | (self.keycnt as u32) << 16,
                0x200 if self.irqs_coming() == 0 => {
                    self.ie as u32 | (self.irq_flags as u32) << 16
                }
                0x208 => self.ime as u32,
                _ => return None,
            },
            _ => return None,
        };
        let value = word >> ((at & 3) * 8);
        Some(if size == 4 { value } else { value & ((1 << (size * 8)) - 1) })
    }

    /// The time left before the next event.
    pub fn until_next(&self) -> u64 {
        self.next.saturating_sub(self.now)
    }

    /// Runs the clock to the next event, for a halted CPU; whether that may go on halted without a
    /// look at anything else.
    pub fn skip_to_event(&mut self) -> bool {
        let next = if self.dma_pending != 0 {
            self.next.min(self.dma_at)
        } else {
            self.next
        };
        if next > self.now {
            self.now = next;
        }
        self.run_events();
        self.dma_pending == 0 && !self.frame_done && !self.stopped && self.wired.is_none()
    }

    #[inline(never)]
    fn run_events(&mut self) {
        let shown = self.shown;
        while self.next <= self.now {
            self.events = self.events.wrapping_add(1);
            let (event, at) = (self.next_event, self.next);
            match event {
                PPU => self.line_event(at),
                SIO => self.sio_done(at),
                LIMIT => {
                    self.stopped = true;
                    self.set_limit(NEVER);
                }
                CARD => {
                    if self.cart.reader.take_line() {
                        self.raise(IRQ_CART, at);
                    }
                    self.card_due = self.cart.reader.due();
                    self.find_next();
                }
                _ => self.timer_overflow(event - TIMERS, at),
            }
        }
        // Those before it change nothing about it.
        self.shown = if self.now < shown { shown } else { 0 };
        self.look_out();
    }

    /// Sets `dirty` if there is something to see to: a transfer, a halt, an interrupt, a frame's
    /// end or the host's limit.
    #[inline(always)]
    fn look_out(&mut self) {
        self.dirty |= self.dma_pending != 0
            || self.halted
            || self.frame_done
            || self.stopped
            || self.ime && self.irq_waiting() && !self.masked
            || self.wired.is_some();
    }

    fn line_event(&mut self, at: u64) {
        match self.phase {
            LinePhase::Visible => {
                let line_start = at - ppu::HBLANK_CYCLE;
                self.ppu.finish_line();
                self.ppu.status |= ppu::HBLANK_FLAG;
                if self.ppu.reg(ppu::DISPSTAT) & ppu::HBLANK_IRQ != 0 {
                    self.raise(IRQ_HBLANK, at);
                }
                if (self.ppu.vcount as usize) < ppu::HEIGHT {
                    self.trigger_dma(Timing::HBlank, at + HBLANK_DMA_LAG);
                }
                self.phase = LinePhase::HBlank;
                self.schedule(PPU, line_start + ppu::CYCLES_PER_LINE);
            }
            LinePhase::HBlank => {
                let vcount = (self.ppu.vcount + 1) % ppu::LINES;
                self.ppu.start_line(vcount, at);
                self.ppu.status &= !ppu::HBLANK_FLAG;
                let dispstat = self.ppu.reg(ppu::DISPSTAT);
                if vcount == ppu::HEIGHT as u16 {
                    self.ppu.status |= ppu::VBLANK_FLAG;
                    if dispstat & ppu::VBLANK_IRQ != 0 {
                        self.raise(IRQ_VBLANK, at);
                    }
                    self.frame_done = true;
                    self.trigger_dma(Timing::VBlank, at);
                    if self.player.plugged {
                        self.player_frame();
                    }
                } else if vcount == ppu::LINES - 1 {
                    self.ppu.status &= !ppu::VBLANK_FLAG;
                } else if vcount == 0 && self.player.plugged {
                    self.player_clock(at);
                }
                // After V-blank's, which comes first.
                if vcount == dispstat >> 8 {
                    self.ppu.status |= ppu::MATCH_FLAG;
                    if dispstat & ppu::MATCH_IRQ != 0 {
                        self.raise(IRQ_VCOUNT, at + ppu::MATCH_LAG);
                    }
                } else {
                    self.ppu.status &= !ppu::MATCH_FLAG;
                }
                self.capture_line(vcount, at);
                self.phase = LinePhase::Visible;
                self.schedule(PPU, at + ppu::HBLANK_CYCLE);
            }
        }
    }

    fn timer_overflow(&mut self, index: usize, at: u64) {
        self.timers[index].restart(at);
        self.overflowed(index, at);
        let due = self.timers[index].overflow_at(index).unwrap_or(NEVER);
        self.schedule(TIMERS + index, due);
    }

    fn overflowed(&mut self, index: usize, at: u64) {
        if self.timers[index].control & timer::IRQ != 0 {
            self.raise(IRQ_TIMER << index, at);
        }
        if index < 2 {
            let refill = self.apu.timer_overflow(index, at);
            for (fifo, address) in [apu::FIFO_A, apu::FIFO_B].into_iter().enumerate() {
                if refill[fifo] {
                    self.refill_fifo(address);
                }
            }
        }
        if let Some(next) = self.timers.get_mut(index + 1)
            && next.control & (timer::ENABLE | timer::CASCADE) == timer::ENABLE | timer::CASCADE
            && next.cascade()
        {
            self.overflowed(index + 1, at);
        }
    }

    fn sio_done(&mut self, at: u64) {
        if self.wired.is_some() {
            self.wired_due(at);
            return;
        }
        self.schedule(SIO, NEVER);
        let siocnt = self.io16(sio::SIOCNT);
        // Nothing is plugged in, so the line in stays high.
        for (offset, value) in sio::finish(siocnt, self.io16(0x134), !0, |o| self.io16(o)) {
            self.io[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        if siocnt & sio::IRQ != 0 {
            self.raise(IRQ_SERIAL, at);
        }
    }

    // Carries out what the cable brings that is due by `at`.
    fn wired_due(&mut self, at: u64) {
        loop {
            let Some(wired) = self.wired.as_mut() else {
                return;
            };
            let io = &self.io;
            let half = |o: usize| u16::from_le_bytes([io[o], io[o + 1]]);
            let action = match wired.take_due(at) {
                Some(action) => action,
                None => {
                    let base = wired.base;
                    let Some(adapter) = wired.adapter.as_mut() else {
                        break;
                    };
                    let data = half(0x120) as u32 | (half(0x122) as u32) << 16;
                    let (ran, incoming) = adapter.run(at - base, data);
                    if !ran {
                        break;
                    }
                    match incoming {
                        Some(incoming) => wire::Action::Done { incoming },
                        None => continue,
                    }
                }
            };
            let (writes, irq) = wired.act(action, |o| u16::from_le_bytes([io[o], io[o + 1]]));
            for (offset, value) in writes {
                self.io[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            }
            self.note_wired(at);
            if irq {
                self.raise(IRQ_SERIAL, at);
            }
        }
        self.schedule_wired();
    }

    fn schedule_wired(&mut self) {
        let next = self.wired.as_ref().and_then(|w| w.next_due()).unwrap_or(NEVER);
        self.schedule(SIO, next);
    }

    // Logs the serial registers as they stand at `at`, for the other console.
    fn note_wired(&mut self, at: u64) {
        let io = &self.io;
        if let Some(wired) = self.wired.as_mut() {
            wired.note(at, |o| u16::from_le_bytes([io[o], io[o + 1]]));
        }
    }

    /// Puts the serial port on a cable of `players` consoles as `player`, the cable's time
    /// starting now; with `None` takes it off, a transfer in flight ending as one with nothing
    /// on the other end.
    pub fn wire(&mut self, place: Option<(u8, usize)>) {
        let siocnt = self.io16(sio::SIOCNT);
        let rcnt = self.io16(0x134);
        if let Some((player, players)) = place {
            let regs = wire::Regs {
                data: [0, 2, 4, 6].map(|i| self.io16(0x120 + i)),
                siocnt,
                send: self.io16(0x12A),
                rcnt,
                so: false,
            };
            // A transfer started unplugged that hasn't ended goes on as one.
            let due = (self.due[SIO] != NEVER).then_some(self.due[SIO]);
            let mut wired = Wired::new(player, players, self.now, regs);
            if let Some(at) = due {
                wired.due.push((at, wire::Action::Done { incoming: !0 }));
            }
            self.wired = Some(Box::new(wired));
            self.schedule_wired();
            return;
        }
        let Some(wired) = self.wired.take() else {
            return;
        };
        let adapters = wired.adapter.as_ref().and_then(|adapter| adapter.clocked_until());
        let adapters = adapters.map(|at| at + wired.base);
        let end = wired.due.iter().map(|&(at, _)| at).chain(adapters).max();
        let clocking = adapters.is_some() || wired.started.is_some() || wired.due.iter().any(|(_, a)| {
            matches!(a, wire::Action::Done { .. } | wire::Action::MultiDone { .. })
        });
        let mut siocnt = siocnt;
        if sio::mode(siocnt, rcnt) == sio::Mode::Multi && wired.player != 0 {
            siocnt &= !wire::START;
            self.io[sio::SIOCNT..sio::SIOCNT + 2].copy_from_slice(&siocnt.to_le_bytes());
        }
        let ends = sio::transfer_cycles(siocnt, rcnt).is_some() && clocking;
        let at = end.unwrap_or(self.now).max(self.now);
        self.schedule(SIO, if ends { at } else { NEVER });
    }

    /// Hands a transfer this console started on the cable its end, and the other's actions,
    /// the times in shared cycles.
    pub fn wired_transfer(&mut self, action: (u64, wire::Action), peer_so: Option<(u64, u64, bool)>) {
        if let Some(wired) = self.wired.as_mut() {
            wired.started = None;
            wired.due.push((action.0 + wired.base, action.1));
            if peer_so.is_some() {
                wired.peer_so = peer_so;
            }
        }
        self.schedule_wired();
    }

    /// What the cable brings this console from the other's transfer, in shared cycles.
    pub fn wired_receive(&mut self, actions: &[(u64, wire::Action)]) {
        if let Some(wired) = self.wired.as_mut() {
            let base = wired.base;
            wired.due.extend(actions.iter().map(|&(at, a)| (at + base, a)));
        }
        self.schedule_wired();
    }

    /// Plugs a Wireless Adapter in while on the cable: see `wireless`.
    pub fn plug_adapter(&mut self) {
        if let Some(wired) = self.wired.as_mut() {
            wired.adapter = Some(Box::new(Adapter::new(wired.player)));
        }
    }

    /// What `player`'s adapter sent, as this console's hears it, with when in shared cycles.
    pub fn adapter_hears(&mut self, player: u8, packets: &[(u64, Packet)]) {
        if let Some(adapter) = self.wired.as_mut().and_then(|wired| wired.adapter.as_mut()) {
            for (at, packet) in packets {
                adapter.hear(*at, player, packet.clone());
            }
        }
        self.schedule_wired();
    }

    // A write to SIOCNT or RCNT, `old` what the register held, while on the cable.
    fn wired_control(&mut self, offset: usize, old: u16) {
        let (siocnt, rcnt) = (self.io16(sio::SIOCNT), self.io16(0x134));
        let wired = self.wired.as_mut().unwrap();
        let before = if offset == sio::SIOCNT { old } else { siocnt };
        let kept = wired.written(siocnt, rcnt);
        let mode = sio::mode(before, rcnt);
        // An armed external-clock side has no transfer of its own under way, and may disarm.
        let clocking = mode == sio::Mode::Multi || before & wire::INTERNAL != 0;
        let same_mode = mode == sio::mode(kept, rcnt);
        let kept = if offset == sio::SIOCNT && before & wire::START != 0 && clocking && same_mode {
            // A transfer under way keeps going whatever the start bit written, unless the
            // port leaves its mode.
            kept | wire::START
        } else {
            kept
        };
        let starts = offset == sio::SIOCNT && wired.starts(before, kept, rcnt);
        self.io[sio::SIOCNT..sio::SIOCNT + 2].copy_from_slice(&kept.to_le_bytes());
        let word = self.io16(0x120) as u32 | (self.io16(0x122) as u32) << 16;
        let wired = self.wired.as_mut().unwrap();
        let shared = self.now - wired.base;
        let mut to_adapter = false;
        if let Some(adapter) = wired.adapter.as_mut() {
            adapter.control(shared, kept, rcnt);
            to_adapter = adapter.takes(kept, rcnt);
            if let Some(cycles) = sio::transfer_cycles(kept, rcnt).filter(|_| starts && to_adapter) {
                adapter.clock(shared, word, cycles);
            }
            self.schedule_wired();
        }
        if starts && !to_adapter {
            if sio::mode(kept, rcnt) == sio::Mode::Multi {
                for i in 0..4 {
                    self.io[0x120 + i * 2..0x122 + i * 2].copy_from_slice(&[0xFF, 0xFF]);
                }
            }
            let wired = self.wired.as_mut().unwrap();
            wired.started = Some(self.now - wired.base);
            self.stopped = true;
        }
        self.note_wired(self.now);
    }

    fn refill_fifo(&mut self, address: u32) {
        for index in 1..=2 {
            let dma = &self.dmas[index];
            if dma.control & dma::ENABLE != 0
                && dma.timing() == Timing::Special
                && dma.at_destination == address
            {
                self.dma_pending |= 1 << index;
            }
        }
    }

    fn reschedule_timer(&mut self, index: usize) {
        let due = self.timers[index].overflow_at(index).unwrap_or(NEVER);
        self.schedule(TIMERS + index, due);
    }

    /// Channel 3's video capture as line `vcount` starts: a transfer a line, from the first of
    /// `CAPTURE_LINES`, where it has to be set up by then, to the last, after which it is off.
    #[inline(always)]
    fn capture_line(&mut self, vcount: u16, at: u64) {
        if vcount == *CAPTURE_LINES.start() {
            self.capturing = self.dmas[3].captures();
        }
        if !self.capturing {
            return;
        }
        if !self.dmas[3].captures() {
            self.capturing = false;
        } else if CAPTURE_LINES.contains(&vcount) {
            self.start_dmas(1 << 3, at + CAPTURE_DMA_LAG);
        } else {
            self.dmas[3].control &= !dma::ENABLE;
            self.capturing = false;
        }
    }

    /// Starts the transfers set to `timing`, which it came to `at`.
    #[inline(always)]
    fn trigger_dma(&mut self, timing: Timing, at: u64) {
        let mut due = 0;
        for (index, dma) in self.dmas.iter().enumerate() {
            if dma.control & dma::ENABLE != 0 && dma.timing() == timing {
                due |= 1 << index;
            }
        }
        self.start_dmas(due, at);
    }

    fn start_dmas(&mut self, due: u8, at: u64) {
        if due != 0 {
            if self.dma_pending == 0 {
                self.dma_at = at + DMA_DELAY;
            }
            self.dma_pending |= due;
        }
    }

    /// Whether a transfer waits to take the bus, now or soon.
    pub fn dma_waiting(&self) -> bool {
        self.dma_pending != 0 && !self.dma_running
    }

    /// Whether a transfer waits to take the bus, and may now.
    pub fn dma_ready(&self) -> bool {
        self.dma_pending != 0 && !self.dma_running && self.now >= self.dma_at
    }

    /// The same before an opcode fetch, which the CPU sets going a cycle ahead: a blanking
    /// transfer due just as it starts lets it go first, and takes the bus at the access after
    /// (the mGBA suite's DMA Prefetch, with hw-test status-irq-dma's H-blank DMA time, both taken
    /// on the console). One the CPU started itself doesn't (hw-test haltcnt's CPUSET DMA on the
    /// BIOS dump). A halted CPU fetches nothing.
    #[inline(always)]
    pub fn dma_ready_to_fetch(&self) -> bool {
        self.dma_ready() && !self.fetch_goes_first()
    }

    /// Whether an opcode fetch starting now goes before the waiting transfers; asked only once
    /// they may take the bus.
    #[inline(always)]
    fn fetch_goes_first(&self) -> bool {
        self.now == self.dma_at && !self.halted && self.blanking_dma_waits()
    }

    #[cold]
    fn blanking_dma_waits(&self) -> bool {
        (0..4).any(|index| {
            self.dma_pending & 1 << index != 0
                && (matches!(self.dmas[index].timing(), Timing::HBlank | Timing::VBlank)
                    || index == 3 && self.dmas[3].captures())
        })
    }

    /// Runs the waiting transfers, the highest priority first; the CPU waits meanwhile.
    #[inline(never)]
    pub fn run_dmas(&mut self) {
        self.run_dmas_until(false);
    }

    /// The same, stopping a transfer between two units once the clock reaches `limit`; one
    /// stopped there goes on with `go_on_dma`.
    pub fn run_dmas_to_limit(&mut self) {
        self.run_dmas_until(true);
    }

    fn run_dmas_until(&mut self, pausable: bool) {
        while self.dma_pending != 0 {
            let index = self.dma_pending.trailing_zeros() as usize;
            self.dma_pending &= !(1 << index);
            if self.dmas[index].control & dma::ENABLE != 0 {
                self.transfer(index, pausable);
                if self.dma_paused.is_some() {
                    return;
                }
            }
        }
    }

    pub fn dma_paused(&self) -> bool {
        self.dma_paused.is_some()
    }

    /// Whether a step was cut short at `limit`, so that no frame may end yet.
    pub fn mid_step(&self) -> bool {
        self.paused.is_some() || self.dma_paused.is_some() || self.dma_ended || self.owed > 0
    }

    /// Goes on with a transfer stopped at the limit, and the ones waiting after it.
    pub fn go_on_dma(&mut self, pausable: bool) {
        let Some(PausedDma {
            index,
            mut walk,
            left,
            word,
            cart,
        }) = self.dma_paused.take()
        else {
            return;
        };
        let left = self.walk_any(&mut walk, left, word, cart, pausable);
        if left > 0 {
            self.dma_paused = Some(PausedDma {
                index,
                walk,
                left,
                word,
                cart,
            });
            return;
        }
        self.end_transfer(index, &walk, word);
        self.run_dmas_until(pausable);
    }

    fn walk_any(
        &mut self,
        walk: &mut Walk,
        units: u32,
        word: bool,
        cart: bool,
        pausable: bool,
    ) -> u32 {
        match (word, cart) {
            (false, false) => self.walk::<false, false>(walk, units, pausable),
            (false, true) => self.walk::<false, true>(walk, units, pausable),
            (true, false) => self.walk::<true, false>(walk, units, pausable),
            (true, true) => self.walk::<true, true>(walk, units, pausable),
        }
    }

    /// Where a transfer's access to `addr` lands: off the cartridge, or outside its ROM, there;
    /// on it, a sequential access goes where the cartridge's own count has got to, as noted in
    /// `cart_at`.
    fn cart_address(&self, cart_at: &mut Option<u32>, addr: u32, access: Access, size: i32) -> u32 {
        if !is_cart(addr) || self.cart.is_eeprom(addr) {
            return addr;
        }
        let at = match *cart_at {
            Some(at) if access.sequential() => at.wrapping_add(size as u32),
            _ => addr,
        };
        *cart_at = Some(at);
        at
    }

    /// What a transfer's latch holds after a read from `from` that reached nothing.
    #[cold]
    fn floated_latch(&mut self, from: u32, cpu_bus: u32) -> u32 {
        if from >= 0x0200_0000 {
            self.open_bus = cpu_bus;
        }
        self.open_bus
    }

    /// Moves a transfer's `units` of a word, or of a halfword, on from `walk`; `CART` when its
    /// addresses may reach the cartridge.
    #[inline(always)]
    fn walk<const WORD: bool, const CART: bool>(
        &mut self,
        walk: &mut Walk,
        units: u32,
        pausable: bool,
    ) -> u32 {
        let size = if WORD { 4 } else { 2 };
        let mut access = if walk.started {
            Access::SEQ
        } else {
            Access::NONSEQ
        };
        let mut done = 0;
        // Whether units may go at once is worth asking again only after an event.
        let mut asked = None;
        while done < units {
            if pausable && (self.stopped || self.owed > 0) {
                self.pay_owed();
                if self.stopped {
                    return units - done;
                }
            }
            if walk.started && units - done >= AT_ONCE && asked != Some(self.events) {
                let moved = self.move_at_once::<WORD, CART>(walk, units - done);
                done += moved;
                if moved == 0 {
                    asked = Some(self.events);
                }
                continue;
            }
            self.floated = false;
            let read_access = if CART {
                walk.past_block_end(access, walk.source, size)
            } else {
                access
            };
            let from = if CART {
                self.cart_address(&mut walk.cart_at, walk.source, read_access, size)
            } else {
                walk.source
            };
            let write_access = if walk.both_cart {
                Access::SEQ
            } else if CART {
                walk.past_block_end(access, walk.destination, size)
            } else {
                access
            };
            let to = if CART {
                self.cart_address(&mut walk.cart_at, walk.destination, write_access, size)
            } else {
                walk.destination
            };
            // The transfer keeps what it last read, a word, and writes from there. Nothing to
            // read below 0x02000000 leaves that as it was; nothing anywhere else gives what the
            // bus had before the transfer, as a read by the CPU would.
            if WORD {
                let mut value = self.read32(from, read_access);
                if self.floated {
                    value = self.floated_latch(from, walk.cpu_bus);
                } else {
                    self.open_bus = value;
                }
                self.write32(to, value, write_access);
            } else {
                let mut value = self.read16(from, read_access);
                if self.floated {
                    // A halfword goes from the half of the word the destination's address picks.
                    value = (self.floated_latch(from, walk.cpu_bus) >> ((to & 2) * 8)) as u16;
                } else {
                    self.open_bus = value as u32 * 0x0001_0001;
                }
                self.write16(to, value, write_access);
            }
            access = Access::SEQ;
            walk.started = true;
            walk.source = walk.source.wrapping_add(walk.source_step);
            walk.destination = walk.destination.wrapping_add(walk.destination_step);
            done += 1;
        }
        0
    }

    fn transfer(&mut self, index: usize, pausable: bool) {
        let dma = &self.dmas[index];
        // Sound DMA moves four words into a FIFO whatever its count, size and destination step.
        let fifo = matches!(index, 1 | 2) && dma.timing() == Timing::Special;
        let word = fifo || dma.control & dma::WORD != 0;
        let size: i32 = if word { 4 } else { 2 };
        let step = |control: u16| match control & 3 {
            0 | 3 => size,
            1 => -size,
            _ => 0,
        };
        // As set, on the cartridge too: there the data still comes up from its own count (see
        // `cart_address`), but the address, as its timing shows, steps down or stays put.
        let source_step = step(dma.control >> 7);
        let destination_step = if fifo { 0 } else { step(dma.control >> 5) };
        let (source, destination) = (dma.at_source, dma.at_destination);
        // Between two cartridge addresses, the write runs on from the read.
        let both_cart = is_cart(source) && is_cart(destination);
        // The address the cartridge counts on by itself on a sequential access, whatever the
        // transfer's: it reads up from where it was told last, also when the transfer steps
        // down, stays put, or went elsewhere in between.
        let cart_at: Option<u32> = None;
        let units = if fifo { 4 } else { dma.left };
        // Whether either address may be on the cartridge on the way, for the count to matter.
        let reaches_cart = |start: u32, step: i32| {
            let end = start.wrapping_add((step as u32).wrapping_mul(units.max(1) - 1));
            is_cart(start) || is_cart(end) || start >> 24 != end >> 24
        };
        let cart = reaches_cart(source, source_step) || reaches_cart(destination, destination_step);
        if index == 3 && self.cart.is_eeprom(destination) {
            self.cart.eeprom_transfer(units);
        }
        self.prefetch.delay(1, self.now);
        let cpu_bus = std::mem::replace(&mut self.open_bus, self.dmas[index].latch);
        self.dma_running = true;
        self.cart_restart = false;
        let mut walk = Walk {
            source,
            destination,
            source_step: source_step as u32,
            destination_step: destination_step as u32,
            both_cart,
            cart_at,
            cpu_bus,
            started: false,
            at_block_end: false,
        };
        let left = self.walk_any(&mut walk, units, word, cart, pausable);
        if left > 0 {
            self.dma_paused = Some(PausedDma {
                index,
                walk,
                left,
                word,
                cart,
            });
            return;
        }
        self.end_transfer(index, &walk, word);
    }

    #[inline(always)]
    fn end_transfer(&mut self, index: usize, walk: &Walk, word: bool) {
        let (source, destination) = (walk.source, walk.destination);
        self.idle();
        self.idle();
        self.dma_running = false;
        self.cart_restart = true;
        self.refilled = u32::MAX;
        // What it moved last stays on the bus, for reads of nothing, until the CPU's next fetch
        // (the mGBA suite's DMA Prefetch, taken on the console).
        let latch = self.open_bus;
        let dma = &mut self.dmas[index];
        dma.latch = latch;
        dma.at_source = source;
        dma.at_destination = destination;
        let irq = dma.control & dma::IRQ != 0;
        if dma.control & dma::REPEAT != 0 && dma.timing() != Timing::Immediate {
            dma.left = dma.units(index);
            if dma.control >> 5 & 3 == 3 {
                let align = if word { !3 } else { !1 };
                let mask = if index == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
                dma.at_destination = dma.destination & mask & align;
            }
        } else {
            dma.control &= !dma::ENABLE;
        }
        if irq {
            self.raise(IRQ_DMA << index, self.now);
        }
    }

    pub fn set_keys(&mut self, keys: u16) {
        self.held = keys;
        self.keys = self.shown_keys();
        self.check_keypad();
    }

    /// The buttons the game reads: those held, and those the Game Boy Player holds while a
    /// cable to another console isn't in the port.
    fn shown_keys(&self) -> u16 {
        if self.wired.is_some() { self.held } else { self.player.keys(self.held) }
    }

    /// The Game Boy Player at the start of a frame: what it holds may change.
    fn player_frame(&mut self) {
        self.player.frame(self.held, self.in_bios);
        let keys = self.shown_keys();
        if keys != self.keys {
            self.keys = keys;
            self.check_keypad();
        }
    }

    /// The Game Boy Player clocks a word through the port, if the game has it ready.
    fn player_clock(&mut self, at: u64) {
        let (siocnt, rcnt) = (self.io16(sio::SIOCNT), self.io16(0x134));
        if self.wired.is_some() || !self.player.ready(siocnt, rcnt) {
            return;
        }
        let from_game = self.io16(0x120) as u32 | (self.io16(0x122) as u32) << 16;
        let incoming = self.player.exchange(from_game);
        for (offset, value) in sio::finish(siocnt, rcnt, incoming, |o| self.io16(o)) {
            self.io[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        if siocnt & sio::IRQ != 0 {
            self.raise(IRQ_SERIAL, at);
        }
    }

    fn check_keypad(&mut self) {
        if self.keycnt & 1 << 14 == 0 {
            return;
        }
        let wanted = self.keycnt & 0x3FF;
        let held = !self.keys & 0x3FF;
        let hit = if self.keycnt & 1 << 15 != 0 {
            held & wanted == wanted
        } else {
            held & wanted != 0
        };
        if hit {
            self.raise(IRQ_KEYPAD, self.now);
        }
    }

    fn set_waitcnt(&mut self, value: u16) {
        self.waitcnt = value & 0x5FFF;
        // The quick way has the waits in hand.
        self.dirty = true;
        if value & PREFETCH == 0 {
            self.prefetch.stop(self.now);
        }
        let first = |bits: u16| [4u8, 3, 2, 8][(bits & 3) as usize] + 1;
        let sram = first(value);
        let states = [
            (first(value >> 2), if value & 1 << 4 != 0 { 2 } else { 3 }),
            (first(value >> 5), if value & 1 << 7 != 0 { 2 } else { 5 }),
            (first(value >> 8), if value & 1 << 10 != 0 { 2 } else { 9 }),
        ];
        let mut waits = [Waits {
            n16: 1,
            s16: 1,
            n32: 1,
            s32: 1,
        }; 16];
        for (region, wait) in waits.iter_mut().enumerate() {
            *wait = match region {
                0x2 => Waits {
                    n16: 3,
                    s16: 3,
                    n32: 6,
                    s32: 6,
                },
                0x5 | 0x6 => Waits {
                    n16: 1,
                    s16: 1,
                    n32: 2,
                    s32: 2,
                },
                0x8..=0xD => {
                    let (n, s) = states[(region - 8) / 2];
                    Waits {
                        n16: n,
                        s16: s,
                        n32: n + s,
                        s32: s + s,
                    }
                }
                0xE | 0xF => Waits {
                    n16: sram,
                    s16: sram,
                    n32: sram,
                    s32: sram,
                },
                _ => *wait,
            };
        }
        self.waits = waits;
    }

    #[inline]
    fn wait(&mut self, addr: u32, access: Access, word: bool) {
        if !self.dma_ready()
            || self.defer_dma
            || access.fetches_code() && self.fetch_goes_first()
        {
            self.bus_wait(addr, access, word);
            return;
        }
        let halted = self.halted;
        self.run_dmas();
        self.bus_wait(addr, access, word);
        // A transfer that writes HALTCNT, as one the BIOS starts can, halts the CPU once the
        // access it held up is done: the next waits for the interrupt (hw-test haltcnt's
        // CPUSET DMA, taken on the console).
        if self.halted && !halted {
            self.settle();
        }
    }

    /// The time an access takes on the bus.
    #[inline(always)]
    fn bus_wait(&mut self, addr: u32, access: Access, word: bool) {
        let region = (addr >> 24 & 15) as usize;
        let w = self.waits[region];
        // Asked only once the access goes out on the bus, as a hit in the prefetch buffer
        // doesn't.
        let cycles = |system: &mut Self| {
            // The cartridge starts afresh at every 128 KiB.
            let restart = (0x8..=0xD).contains(&region) && system.take_cart_restart(addr, access);
            let sequential = access.sequential() && addr & 0x1_FFFF != 0 && !restart;
            (match (word, sequential) {
                (false, false) => w.n16,
                (false, true) => w.s16,
                (true, false) => w.n32,
                (true, true) => w.s32,
            }) as u64
        };
        if region < 0x8 {
            let cycles = cycles(self);
            if region >= 0x5 {
                self.video_wait(addr, word);
            }
            self.tick(cycles);
        } else if access.fetches_code() && self.waitcnt & PREFETCH != 0 && region <= 0xD {
            match self.prefetch.fetch(addr, word, self.now) {
                Some(end) => self.tick_to(end),
                None => {
                    let cycles = cycles(self);
                    let next = addr.wrapping_add(if word { 4 } else { 2 });
                    self.prefetch.restart(next, w.s16 as u32, self.now + cycles);
                    self.tick(cycles);
                }
            }
        } else {
            let cycles = cycles(self);
            let late = self.prefetch_stop();
            self.tick(cycles + late as u64);
        }
    }

    /// Holds up an access to the palette, VRAM or OAM while the picture is being read from there.
    #[inline(always)]
    fn video_wait(&mut self, addr: u32, word: bool) {
        if self.ppu.fetching() {
            self.video_wait_in_line(addr, word);
        }
    }

    #[inline(never)]
    fn video_wait_in_line(&mut self, addr: u32, word: bool) {
        let mut waited = self.ppu.stall(addr, self.now);
        // OAM takes a word at once, the others a halfword at a time.
        if word && addr >> 24 & 15 != 7 {
            waited += self.ppu.stall(addr, self.now + waited + 1);
        }
        // A loop that comes here takes longer some times than others.
        self.touches = self.touches.wrapping_add(1);
        // The rest of an instruction whose wait is owed comes after it.
        if waited == 0 || self.owed > 0 {
            return;
        }
        if waited > STALL_AT_ONCE && self.wired.is_some() {
            // What the access changes shows only after the wait.
            self.ppu.catch_up(self.now + waited);
            self.owed = waited - STALL_AT_ONCE;
            self.dirty = true;
            waited = STALL_AT_ONCE;
        }
        self.tick(waited);
    }

    /// Whether some of a wait is still to go by.
    #[inline(always)]
    pub fn owes(&self) -> bool {
        self.owed > 0
    }

    /// Lets the rest of a wait go by, or as much as there is before the host's limit.
    #[cold]
    pub fn pay_owed(&mut self) {
        while self.owed > 0 && !self.stopped {
            let cycles = self.owed.min(STALL_AT_ONCE);
            self.owed -= cycles;
            self.tick(cycles);
        }
    }

    /// Stops the prefetch buffer for a data access to the cartridge, which waits for the cycles
    /// returned; see `DMA_STOP_LAG` for a transfer's.
    #[inline(always)]
    fn prefetch_stop(&mut self) -> u32 {
        self.prefetch
            .stop(self.now + DMA_STOP_LAG * self.dma_running as u64)
    }

    /// Whether a transfer has had the bus since the CPU last went to the cartridge, which then
    /// starts afresh; asked only on the way there. The two fetches of Thumb code after a branch
    /// leave it to what comes after them, unless the transfer came between those (a guess that
    /// gives hw-test haltcnt's time for its CPUSET DMA and the mGBA suite's DMA Prefetch, both
    /// taken on the console).
    #[inline(always)]
    fn take_cart_restart(&mut self, addr: u32, access: Access) -> bool {
        if self.cart_restart && !(access.fetches_code() && addr.wrapping_sub(self.refilled) < 4) {
            self.cart_restart = false;
            return true;
        }
        false
    }

    /// `wait` for an opcode fetch from the cartridge outside its EEPROM, with no DMA waiting.
    #[inline(always)]
    fn cart_fetch_wait(&mut self, addr: u32, access: Access, word: bool) {
        // The buffer stops whenever WAITCNT turns it off.
        match self.prefetch.fetch(addr, word, self.now) {
            Some(end) => self.tick_to(end),
            None => self.cart_fetch_miss(addr, access, word),
        }
    }

    /// `cart_fetch_wait` once the buffer does not have it.
    #[inline(always)]
    fn cart_fetch_miss(&mut self, addr: u32, access: Access, word: bool) {
        let w = self.waits[(addr >> 24 & 15) as usize];
        let restart = self.take_cart_restart(addr, access);
        let sequential = access.sequential() && addr & 0x1_FFFF != 0 && !restart;
        let cycles = match (word, sequential) {
            (false, false) => w.n16,
            (false, true) => w.s16,
            (true, false) => w.n32,
            (true, true) => w.s32,
        } as u64;
        // Off, the buffer is stopped already: `set_waitcnt` stops it.
        if self.waitcnt & PREFETCH != 0 {
            let next = addr.wrapping_add(if word { 4 } else { 2 });
            self.prefetch.restart(next, w.s16 as u32, self.now + cycles);
        }
        self.tick(cycles);
    }

    /// `wait` for a data read from the cartridge outside its EEPROM, with no DMA waiting.
    #[inline(always)]
    fn cart_data_wait(&mut self, addr: u32, access: Access, word: bool) {
        let w = self.waits[(addr >> 24 & 15) as usize];
        let restart = self.take_cart_restart(addr, access);
        let sequential = access.sequential() && addr & 0x1_FFFF != 0 && !restart;
        let cycles = match (word, sequential) {
            (false, false) => w.n16,
            (false, true) => w.s16,
            (true, false) => w.n32,
            (true, true) => w.s32,
        } as u64;
        let late = self.prefetch_stop();
        self.tick(cycles + late as u64);
    }

    fn rom16(&mut self, addr: u32) -> u16 {
        if self.cart.is_eeprom(addr) {
            self.touches = self.touches.wrapping_add(1);
            return self.cart.eeprom_read();
        }
        self.cart.rom16(addr)
    }

    fn bios32(&mut self, addr: u32) -> u32 {
        if self.dma_running {
            self.floated = true;
            return self.open_bus;
        }
        if self.in_bios && addr < BIOS_SIZE as u32 {
            let at = (addr & !3) as usize;
            self.bios_latch = u32::from_le_bytes(self.bios[at..at + 4].try_into().unwrap());
        }
        self.bios_latch
    }

    pub(crate) fn read_word(&mut self, addr: u32) -> u32 {
        match addr >> 24 {
            0x0 if addr < BIOS_SIZE as u32 => self.bios32(addr),
            0x2 => read32(&self.ewram[..], addr as usize & (EWRAM_SIZE - 1)),
            0x3 => read32(&self.iwram[..], addr as usize & (IWRAM_SIZE - 1)),
            0x4 => {
                self.io_read16(addr & !3) as u32 | (self.io_read16((addr & !3) + 2) as u32) << 16
            }
            0x5 => read32(&self.ppu.palette[..], addr as usize & 0x3FF),
            0x6 if self.ppu.vram_hole(addr) => 0,
            0x6 => read32(&self.ppu.vram[..], Ppu::vram_offset(addr)),
            0x7 => read32(&self.ppu.oam[..], addr as usize & 0x3FF),
            0x8..=0xD => self.rom16(addr & !3) as u32 | (self.rom16((addr & !3) + 2) as u32) << 16,
            0xE | 0xF => self.sram_read(addr) as u32 * 0x0101_0101,
            _ => {
                self.floated = true;
                self.open_bus
            }
        }
    }

    pub(crate) fn read_half(&mut self, addr: u32) -> u16 {
        match addr >> 24 {
            0x0 if addr < BIOS_SIZE as u32 => (self.bios32(addr) >> ((addr & 2) * 8)) as u16,
            0x2 => read16(&self.ewram[..], addr as usize & (EWRAM_SIZE - 1)),
            0x3 => read16(&self.iwram[..], addr as usize & (IWRAM_SIZE - 1)),
            0x4 => self.io_read16(addr & !1),
            0x5 => read16(&self.ppu.palette[..], addr as usize & 0x3FF),
            0x6 if self.ppu.vram_hole(addr) => 0,
            0x6 => read16(&self.ppu.vram[..], Ppu::vram_offset(addr)),
            0x7 => read16(&self.ppu.oam[..], addr as usize & 0x3FF),
            0x8..=0xD => self.rom16(addr),
            0xE | 0xF => self.sram_read(addr) as u16 * 0x0101,
            _ => self.open_bus16(addr),
        }
    }

    pub(crate) fn read_byte(&mut self, addr: u32) -> u8 {
        match addr >> 24 {
            0xE | 0xF => self.sram_read(addr),
            _ => (self.read_half(addr) >> ((addr & 1) * 8)) as u8,
        }
    }

    /// Where Thumb code runs decides which halfwords the bus keeps, as GBATEK lists them.
    fn fetched_thumb(&mut self, addr: u32, value: u16) {
        let value = value as u32;
        let previous = self.open_bus >> 16;
        self.open_bus = match addr >> 24 {
            0x3 if addr & 2 == 0 => previous << 16 | value,
            0x3 => value << 16 | (self.open_bus & 0xFFFF),
            // Both keep the aligned word the fetch was in.
            0x0 => self.bios_latch,
            0x7 => read32(&self.ppu.oam[..], addr as usize & 0x3FC),
            _ => value * 0x0001_0001,
        };
    }

    fn open_bus16(&mut self, addr: u32) -> u16 {
        self.floated = true;
        (self.open_bus >> ((addr & 2) * 8)) as u16
    }

    fn sram_read(&self, addr: u32) -> u8 {
        self.cart.backup_read(addr)
    }

    #[inline(always)]
    pub(crate) fn write_half(&mut self, addr: u32, value: u16) {
        match addr >> 24 {
            0x2 => write16(&mut self.ewram[..], addr as usize & (EWRAM_SIZE - 1), value),
            0x3 => {
                self.over_code(addr as usize);
                write16(&mut self.iwram[..], addr as usize & (IWRAM_SIZE - 1), value);
            }
            0x4 => self.io_write16(addr & !1, value),
            0x5 => {
                self.ppu.write_palette(addr as usize, value, self.now);
            }
            0x6 if self.ppu.vram_hole(addr) => {}
            0x6 => {
                let offset = Ppu::vram_offset(addr);
                self.ppu.write_vram16(offset, value, self.now);
            }
            0x7 => {
                self.ppu.write_oam(addr as usize, value, self.now);
            }
            0x8..=0xD if self.cart.is_eeprom(addr) => self.cart.eeprom_write(value),
            0x8..=0xD => self.cart_write(addr, value),
            0xE | 0xF => self.sram_write(addr, (value >> ((addr & 1) * 8)) as u8),
            _ => {}
        }
    }

    pub(crate) fn write_byte(&mut self, addr: u32, value: u8) {
        match addr >> 24 {
            0x2 => self.ewram[addr as usize & (EWRAM_SIZE - 1)] = value,
            0x3 => {
                self.over_code(addr as usize);
                self.iwram[addr as usize & (IWRAM_SIZE - 1)] = value;
            }
            0x4 => self.io_write8(addr, value),
            // A byte reaches both halves of its halfword here, or nothing at all.
            0x5 => self.write_half(addr & !1, value as u16 * 0x0101),
            0x6 => {
                if self.ppu.background_vram(Ppu::vram_offset(addr)) {
                    self.write_half(addr & !1, value as u16 * 0x0101);
                }
            }
            0x7 => {}
            0x8..=0xD => self.cart_write(addr, (value as u16) << ((addr & 1) * 8)),
            0xE | 0xF => self.sram_write(addr, value),
            _ => {}
        }
    }

    fn sram_write(&mut self, addr: u32, value: u8) {
        if self.cart.scans() && Reader::holds(addr) {
            self.cart.reader.write(addr, value, self.now);
            self.card_due = self.cart.reader.due();
            self.find_next();
            return;
        }
        self.cart.backup_write(addr, value);
    }

    fn io_read16(&mut self, addr: u32) -> u16 {
        let offset = (addr & 0x3FE) as usize;
        if addr & 0xFF_FC00 != 0 {
            return match addr & 0xFFFE {
                0x800 | 0x802 => (self.memcnt >> ((addr & 2) * 8)) as u16,
                _ => self.open_bus16(addr),
            };
        }
        match offset {
            ppu::DISPSTAT => {
                if self.ppu.match_comes(self.now) {
                    // It changes with no event.
                    self.touches = self.touches.wrapping_add(1);
                }
                self.ppu.dispstat(self.now)
            }
            0x06 => self.ppu.vcount,
            0x00 | 0x02 | 0x0C | 0x0E => self.ppu.reg(offset),
            0x08 | 0x0A => self.ppu.reg(offset) & 0xDFFF,
            0x48 | 0x4A => self.ppu.reg(offset) & 0x3F3F,
            0x50 => self.ppu.reg(offset) & 0x3FFF,
            0x52 => self.ppu.reg(offset) & 0x1F1F,
            0x60..=0x8A | 0x90..=0x9E => self.apu.read(offset),
            0xB0..=0xDE if (offset - 0xB0) % 12 == 10 => self.dmas[(offset - 0xB0) / 12].control,
            0xB0..=0xDE if (offset - 0xB0) % 12 == 8 => 0,
            0x100..=0x10E => {
                let index = (offset - 0x100) / 4;
                if offset & 2 == 0 {
                    self.touches = self.touches.wrapping_add(1);
                    self.timers[index].read(index, self.now)
                } else {
                    self.timers[index].control
                }
            }
            0x120..=0x12A | 0x134 if self.wired.is_some() => self.wired_read(offset),
            0x120..=0x12A | 0x134 | 0x140 | 0x150..=0x158 => sio::read(offset, |o| self.io16(o)),
            0x130 => self.keys,
            0x132 => self.keycnt,
            0x200 => self.ie,
            0x202 => self.read_if(),
            0x204 => self.waitcnt,
            0x208 => self.ime as u16,
            0x300 => self.postflg as u16,
            // A word with nothing readable in it reads as unused memory; a half beside a
            // readable one reads 0.
            0x10..=0xFE
            | 0x110..=0x11E
            | 0x12C..=0x12E
            | 0x138..=0x13E
            | 0x144..=0x14E
            | 0x15C..=0x1FE
            | 0x20C..=0x2FE
            | 0x304..=0x3FE => self.open_bus16(addr),
            _ => 0,
        }
    }

    // A serial register read while on the cable.
    fn wired_read(&mut self, offset: usize) -> u16 {
        let (siocnt, rcnt) = (self.io16(sio::SIOCNT), self.io16(0x134));
        let multi = sio::mode(siocnt, rcnt) == sio::Mode::Multi;
        match offset {
            0x120..=0x126 if multi => self.io16(offset),
            sio::SIOCNT => {
                // What the other console's lines show changes with nothing here happening.
                self.touches = self.touches.wrapping_add(1);
                let read = sio::read(offset, |o| self.io16(o));
                let wired = self.wired.as_ref().unwrap();
                wired.read_siocnt(self.now, read, siocnt, rcnt)
            }
            _ => sio::read(offset, |o| self.io16(o)),
        }
    }

    fn io16(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.io[offset], self.io[offset + 1]])
    }

    fn io_write8(&mut self, addr: u32, value: u8) {
        let offset = (addr & 0x3FF) as usize;
        if addr & 0xFF_FC00 != 0 {
            if addr & 0xFFFC == 0x800 {
                let shift = (addr & 3) * 8;
                self.memcnt = self.memcnt & !(0xFF << shift) | (value as u32) << shift;
            }
            self.look_out();
            return;
        }
        self.events_change(offset);
        match offset {
            0x202 => self.acknowledge(value as u16),
            0x203 => self.acknowledge((value as u16) << 8),
            // POSTFLG and HALTCNT take writes only from the BIOS, and POSTFLG, once set, stays.
            0x300 if self.in_bios => self.postflg |= value & 1,
            0x300 | 0x301 if !self.in_bios => {}
            0xA0..=0xA7 => self.apu.write_byte(offset, value, self.now),
            0x60..=0x8F => {
                let half = offset & !1;
                let old = self.apu.written(half);
                let value = if offset & 1 == 0 {
                    old & 0xFF00 | value as u16
                } else {
                    old & 0x00FF | (value as u16) << 8
                };
                self.apu.write_bytes(half, value, offset & 1 == 0, self.now);
            }
            // Stop mode (bit 7) is taken as a halt too.
            0x301 => self.halt(),
            _ => {
                let half = offset & !1;
                let old = self.io_written(half);
                let value = if offset & 1 == 0 {
                    old & 0xFF00 | value as u16
                } else {
                    old & 0x00FF | (value as u16) << 8
                };
                self.io_write16(addr & !1, value);
            }
        }
        self.look_out();
    }

    /// Notes a write to the I/O register at `offset`, which may change what events do.
    #[inline(always)]
    fn events_change(&mut self, offset: usize) {
        if matches!(offset, 0x04 | 0x05 | 0x60..=0x1FF) {
            self.shown = 0;
        }
    }

    /// A register as last written, for a byte write to keep the other byte of.
    fn io_written(&self, offset: usize) -> u16 {
        match offset {
            0x00..=0x56 => self.ppu.reg(offset),
            0x60..=0x9F => self.apu.written(offset),
            0x200 => self.ie,
            0x204 => self.waitcnt,
            0x208 => self.ime as u16,
            0x132 => self.keycnt,
            _ => self.io16(offset),
        }
    }

    fn io_write16(&mut self, addr: u32, value: u16) {
        let offset = (addr & 0x3FE) as usize;
        if addr & 0xFF_FC00 != 0 {
            if addr & 0xFFFC == 0x800 {
                let shift = (addr & 2) * 8;
                self.memcnt = self.memcnt & !(0xFFFF << shift) | (value as u32) << shift;
            }
            self.look_out();
            return;
        }
        self.events_change(offset);
        let old = self.io16(offset);
        self.io[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        match offset {
            ppu::DISPSTAT => {
                let now = self.now;
                self.ppu.write_reg(offset, value & 0xFF38, now);
            }
            0x06 => {}
            0x60..=0xA6 => self.apu.write(offset, value, self.now),
            0x00..=0x56 => {
                let now = self.now;
                self.ppu.write_reg(offset, value, now);
            }
            0xB0..=0xDE => {
                let channel = (offset - 0xB0) / 12;
                let dma = &mut self.dmas[channel];
                match (offset - 0xB0) % 12 {
                    0 => dma.source = dma.source & 0xFFFF_0000 | value as u32,
                    2 => dma.source = dma.source & 0xFFFF | (value as u32) << 16,
                    4 => dma.destination = dma.destination & 0xFFFF_0000 | value as u32,
                    6 => dma.destination = dma.destination & 0xFFFF | (value as u32) << 16,
                    8 => dma.count = value,
                    _ => {
                        let started = dma.set_control(channel, value);
                        if started && channel == 3 {
                            // Capture set up part way down the picture waits for the next.
                            self.capturing = false;
                        }
                        if started && dma.timing() == Timing::Immediate {
                            if self.dma_pending & 1 << channel == 0 {
                                self.dma_at = self.now + DMA_DELAY;
                            }
                            self.dma_pending |= 1 << channel;
                        }
                    }
                }
            }
            0x100..=0x10E => {
                let index = (offset - 0x100) / 4;
                if offset & 2 == 0 {
                    self.timers[index].reload = value;
                } else {
                    let now = self.now;
                    self.timers[index].set_control(index, value, now);
                }
                self.reschedule_timer(index);
            }
            sio::SIOCNT | 0x134 if self.wired.is_some() => self.wired_control(offset, old),
            0x120..=0x12A if self.wired.is_some() => self.note_wired(self.now),
            sio::SIOCNT | 0x134 => {
                match sio::transfer_cycles(self.io16(sio::SIOCNT), self.io16(0x134)) {
                    Some(cycles) if self.due[SIO] == NEVER => self.schedule(SIO, self.now + cycles),
                    Some(_) => {}
                    None => self.schedule(SIO, NEVER),
                }
            }
            0x132 => {
                self.keycnt = value & 0xC3FF;
                self.check_keypad();
            }
            0x200 => self.set_irq(value & 0x3FFF, self.irq_flags, self.now),
            0x202 => self.acknowledge(value),
            0x204 => self.set_waitcnt(value),
            0x208 => self.enable_irqs(value & 1 != 0),
            0x300 if self.in_bios => {
                self.postflg |= value as u8 & 1;
                self.halt();
            }
            _ => {}
        }
        self.look_out();
    }
}

impl System {
    #[inline(never)]
    fn read8_slow(&mut self, addr: u32, access: Access) -> u8 {
        self.wait(addr, access, false);
        self.read_byte(addr)
    }

    #[inline(never)]
    fn read16_slow(&mut self, addr: u32, access: Access) -> u16 {
        self.wait(addr, access, false);
        // Code in the BIOS reads it, even the first fetch there from elsewhere.
        if access.fetches_code() {
            self.in_bios = addr < BIOS_SIZE as u32;
        }
        let value = self.read_half(addr);
        if access.fetches_code() {
            self.fetched_thumb(addr, value);
        }
        value
    }

    #[inline(never)]
    fn read32_slow(&mut self, addr: u32, access: Access) -> u32 {
        self.wait(addr, access, true);
        if access.fetches_code() {
            self.in_bios = addr < BIOS_SIZE as u32;
            self.open_bus = self.read_word(addr);
            return self.open_bus;
        }
        self.read_word(addr)
    }

    #[inline(never)]
    fn write8_slow(&mut self, addr: u32, value: u8, access: Access) {
        self.wait(addr, access, false);
        self.write_byte(addr, value);
    }

    #[inline(never)]
    fn write16_slow(&mut self, addr: u32, value: u16, access: Access) {
        self.wait(addr, access, false);
        self.write_half(addr, value);
    }

    #[inline(never)]
    fn write32_slow(&mut self, addr: u32, value: u32, access: Access) {
        self.wait(addr, access, true);
        match addr >> 24 {
            0x2 => write32(&mut self.ewram[..], addr as usize & (EWRAM_SIZE - 1), value),
            0x3 => {
                self.over_code(addr as usize);
                write32(&mut self.iwram[..], addr as usize & (IWRAM_SIZE - 1), value);
            }
            0x6 if self.ppu.vram_hole(addr) => {}
            0x6 => {
                let offset = Ppu::vram_offset(addr);
                self.ppu.write_vram32(offset, value, self.now);
            }
            0xE | 0xF => self.sram_write(addr, (value >> ((addr & 3) * 8)) as u8),
            // A FIFO, as sound DMA fills it four words at a time: the two halves' writes.
            0x4 if addr & 0xFF_FFF8 == 0xA0 => {
                let offset = (addr & 0xFC) as usize;
                self.io[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                self.apu.push_fifo_word(offset, value);
                self.look_out();
            }
            _ => {
                self.write_half(addr & !3, value as u16);
                self.write_half((addr & !3) + 2, (value >> 16) as u16);
            }
        }
    }
}

/// A transfer under way: where it has got to, and what it needs to go on.
#[derive(Clone, Copy, Debug)]
struct Walk {
    source: u32,
    destination: u32,
    source_step: u32,
    destination_step: u32,
    both_cart: bool,
    cart_at: Option<u32>,
    /// What the bus had before the transfer: the CPU's last fetch, or what a transfer since
    /// moved last.
    cpu_bus: u32,
    /// Whether a unit has gone, the next one's accesses being sequential.
    started: bool,
    /// Whether the last access to the cartridge, by its address as the transfer has it, ended
    /// on the last halfword of a 128 KiB block.
    at_block_end: bool,
}

impl Walk {
    /// The transfer's `access` at `addr`, made non-sequential on the cartridge where the last
    /// access there ended on the last halfword of a 128 KiB block: going on from there, as a
    /// sequential access would, the count starts afresh, whichever way the transfer steps
    /// (hw-test 128kb-boundary's DMA DEC 0801FFF0, taken on the console). Called for each
    /// access in turn.
    fn past_block_end(&mut self, access: Access, addr: u32, size: i32) -> Access {
        if !is_cart(addr) {
            return access;
        }
        let ends = self.at_block_end;
        self.at_block_end = addr.wrapping_add(size as u32) & 0x1_FFFF == 0;
        if access.sequential() && ends {
            Access::NONSEQ
        } else {
            access
        }
    }
}

/// A transfer stopped between two units where the host asked the clock to stop.
#[derive(Clone, Copy, Debug)]
struct PausedDma {
    index: usize,
    walk: Walk,
    left: u32,
    word: bool,
    cart: bool,
}

/// Whether `addr` is in the cartridge's ROM space, in any of its three mirrors.
fn is_cart(addr: u32) -> bool {
    (0x08..=0x0D).contains(&(addr >> 24))
}

fn read16(memory: &[u8], at: usize) -> u16 {
    let at = at & !1;
    u16::from_le_bytes(memory[at..at + 2].try_into().unwrap())
}

fn read32(memory: &[u8], at: usize) -> u32 {
    let at = at & !3;
    u32::from_le_bytes(memory[at..at + 4].try_into().unwrap())
}

fn write16(memory: &mut [u8], at: usize, value: u16) {
    let at = at & !1;
    memory[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn write32(memory: &mut [u8], at: usize, value: u32) {
    let at = at & !3;
    memory[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

impl crate::cheat::Memory for System {
    fn read8(&mut self, address: u32) -> u8 {
        self.read_byte(address)
    }
    fn read16(&mut self, address: u32) -> u16 {
        self.read_half(address & !1)
    }
    fn read32(&mut self, address: u32) -> u32 {
        self.read_word(address & !3)
    }
    fn write8(&mut self, address: u32, value: u8) {
        self.write_byte(address, value);
    }
    fn write16(&mut self, address: u32, value: u16) {
        self.write_half(address & !1, value);
    }
    fn write32(&mut self, address: u32, value: u32) {
        self.write_half(address & !3, value as u16);
        self.write_half((address & !3) + 2, (value >> 16) as u16);
    }
    fn keys(&self) -> u16 {
        self.keys
    }
}

impl Bus for System {
    #[inline(always)]
    fn read8(&mut self, addr: u32, access: Access) -> u8 {
        if self.dma_pending == 0 {
            match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    return self.iwram[addr as usize & (IWRAM_SIZE - 1)];
                }
                0x2 => {
                    self.tick(EWRAM_16);
                    return self.ewram[addr as usize & (EWRAM_SIZE - 1)];
                }
                _ => {}
            }
        }
        self.read8_slow(addr, access)
    }

    #[inline(always)]
    fn read16(&mut self, addr: u32, access: Access) -> u16 {
        if self.dma_pending == 0 {
            let (value, wide) = match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    (
                        read16(&self.iwram[..], addr as usize & (IWRAM_SIZE - 1)),
                        false,
                    )
                }
                0x2 => {
                    self.tick(EWRAM_16);
                    (
                        read16(&self.ewram[..], addr as usize & (EWRAM_SIZE - 1)),
                        true,
                    )
                }
                0x8..=0xC if access.fetches_code() => {
                    self.cart_fetch_wait(addr, access, false);
                    let value = self.cart.rom16(addr);
                    self.in_bios = false;
                    self.open_bus = value as u32 * 0x0001_0001;
                    return value;
                }
                0x8..=0xC => {
                    self.cart_data_wait(addr, access, false);
                    return self.cart.rom16(addr);
                }
                _ => return self.read16_slow(addr, access),
            };
            if access.fetches_code() {
                self.in_bios = false;
                let value = value as u32;
                self.open_bus = if wide {
                    value * 0x0001_0001
                } else if addr & 2 == 0 {
                    self.open_bus & 0xFFFF_0000 | value
                } else {
                    value << 16 | (self.open_bus & 0xFFFF)
                };
            }
            return value;
        }
        self.read16_slow(addr, access)
    }

    #[inline(always)]
    fn fetch16(&mut self, addr: u32, access: Access) -> u16 {
        if self.dma_pending == 0 {
            return self.fetch16_ready(addr, access);
        }
        self.read16(addr, access)
    }

    #[inline(always)]
    fn fetch16_ready(&mut self, addr: u32, access: Access) -> u16 {
        debug_assert_eq!(self.dma_pending, 0);
        // Thumb code mostly runs from the cartridge, through the buffer when it is on.
        let value = if let Some(end) = self.prefetch.fetch(addr, false, self.now) {
            self.tick_to(end);
            if addr < 0x0D00_0000 {
                self.cart.rom16(addr)
            } else {
                self.rom16(addr)
            }
        } else if (0x0800_0000..0x0D00_0000).contains(&addr) {
            self.cart_fetch_miss(addr, access, false);
            self.cart.rom16(addr)
        } else {
            return self.read16(addr, access);
        };
        self.in_bios = false;
        self.open_bus = value as u32 * 0x0001_0001;
        value
    }

    #[inline(always)]
    fn fetch32(&mut self, addr: u32, access: Access) -> u32 {
        if self.dma_pending == 0 {
            return self.fetch32_ready(addr, access);
        }
        self.read32(addr, access)
    }

    #[inline(always)]
    fn fetch32_ready(&mut self, addr: u32, access: Access) -> u32 {
        debug_assert_eq!(self.dma_pending, 0);
        // ARM code runs from IWRAM and the BIOS; tests of their own predict better than a match
        // shared with the data reads.
        if addr >> 24 == 0x3 {
            self.tick(1);
            let value = read32(&self.iwram[..], addr as usize & (IWRAM_SIZE - 1));
            self.in_bios = false;
            self.open_bus = value;
            return value;
        }
        if addr < BIOS_SIZE as u32 {
            self.tick(1);
            self.in_bios = true;
            let at = (addr & !3) as usize;
            self.bios_latch = u32::from_le_bytes(self.bios[at..at + 4].try_into().unwrap());
            self.open_bus = self.bios_latch;
            return self.bios_latch;
        }
        self.read32(addr, access)
    }

    #[inline(always)]
    fn read32(&mut self, addr: u32, access: Access) -> u32 {
        if self.dma_pending == 0 {
            let value = match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    read32(&self.iwram[..], addr as usize & (IWRAM_SIZE - 1))
                }
                0x2 => {
                    self.tick(EWRAM_32);
                    read32(&self.ewram[..], addr as usize & (EWRAM_SIZE - 1))
                }
                0x8..=0xC if access.fetches_code() => {
                    self.cart_fetch_wait(addr, access, true);
                    self.cart.rom32(addr)
                }
                0x8..=0xC => {
                    self.cart_data_wait(addr, access, true);
                    return self.cart.rom32(addr);
                }
                // The BIOS's own code, as the stand-in BIOS runs for every interrupt.
                0x0 if access.fetches_code() && addr < BIOS_SIZE as u32 => {
                    self.tick(1);
                    self.in_bios = true;
                    let at = (addr & !3) as usize;
                    self.bios_latch = u32::from_le_bytes(self.bios[at..at + 4].try_into().unwrap());
                    self.open_bus = self.bios_latch;
                    return self.bios_latch;
                }
                _ => return self.read32_slow(addr, access),
            };
            if access.fetches_code() {
                self.in_bios = false;
                self.open_bus = value;
            }
            return value;
        }
        self.read32_slow(addr, access)
    }

    #[inline(always)]
    fn write8(&mut self, addr: u32, value: u8, access: Access) {
        self.touches = self.touches.wrapping_add(1);
        if self.dma_pending == 0 {
            match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    self.over_code(addr as usize);
                    self.iwram[addr as usize & (IWRAM_SIZE - 1)] = value;
                    return;
                }
                0x2 => {
                    self.tick(EWRAM_16);
                    self.ewram[addr as usize & (EWRAM_SIZE - 1)] = value;
                    return;
                }
                _ => {}
            }
        }
        self.write8_slow(addr, value, access);
    }

    #[inline(always)]
    fn write16(&mut self, addr: u32, value: u16, access: Access) {
        self.touches = self.touches.wrapping_add(1);
        if self.dma_pending == 0 {
            match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    self.over_code(addr as usize);
                    write16(&mut self.iwram[..], addr as usize & (IWRAM_SIZE - 1), value);
                    return;
                }
                0x2 => {
                    self.tick(EWRAM_16);
                    write16(&mut self.ewram[..], addr as usize & (EWRAM_SIZE - 1), value);
                    return;
                }
                0x6 => {
                    self.video_wait(addr, false);
                    self.tick(1);
                    if self.ppu.vram_hole(addr) {
                        return;
                    }
                    let offset = Ppu::vram_offset(addr);
                    self.ppu.write_vram16(offset, value, self.now);
                    return;
                }
                _ => {}
            }
        }
        self.write16_slow(addr, value, access);
    }

    #[inline(always)]
    fn write32(&mut self, addr: u32, value: u32, access: Access) {
        self.touches = self.touches.wrapping_add(1);
        if self.dma_pending == 0 {
            match addr >> 24 {
                0x3 => {
                    self.tick(1);
                    self.over_code(addr as usize);
                    write32(&mut self.iwram[..], addr as usize & (IWRAM_SIZE - 1), value);
                    return;
                }
                0x2 => {
                    self.tick(EWRAM_32);
                    write32(&mut self.ewram[..], addr as usize & (EWRAM_SIZE - 1), value);
                    return;
                }
                0x6 => {
                    self.video_wait(addr, true);
                    self.tick(2);
                    if self.ppu.vram_hole(addr) {
                        return;
                    }
                    let offset = Ppu::vram_offset(addr);
                    self.ppu.write_vram32(offset, value, self.now);
                    return;
                }
                _ => {}
            }
        }
        self.write32_slow(addr, value, access);
    }

    fn idle(&mut self) {
        self.tick(1);
    }

    fn stop_run(&mut self) {
        self.dirty = true;
    }

    // Work RAM with no transfer waiting and no event coming due: the clock runs on by the
    // access and nothing else happens.
    #[inline(always)]
    fn quick_read(&mut self, addr: u32, size: u32, extra: u64) -> Option<u32> {
        if self.dma_pending != 0 {
            return None;
        }
        let (memory, at, wait) = match addr >> 24 {
            0x3 => (&self.iwram[..], addr as usize & (IWRAM_SIZE - 1), 1),
            0x2 => (
                &self.ewram[..],
                addr as usize & (EWRAM_SIZE - 1),
                if size == 4 { EWRAM_32 } else { EWRAM_16 },
            ),
            _ => return None,
        };
        let end = self.now + wait + extra;
        if end >= self.next {
            return None;
        }
        self.now = end;
        Some(match size {
            4 => read32(memory, at),
            2 => read16(memory, at) as u32,
            _ => memory[at] as u32,
        })
    }

    #[inline(always)]
    fn quick_words(
        &mut self,
        addr: u32,
        count: u32,
        extra: u64,
        write: bool,
    ) -> Option<(&mut [u8], usize)> {
        let last = addr.wrapping_add(count.wrapping_sub(1) * 4);
        if count == 0 || self.dma_pending != 0 || last >> 24 != addr >> 24 {
            return None;
        }
        let (wait, mask) = match addr >> 24 {
            0x3 => (1, IWRAM_SIZE - 1),
            0x2 => (EWRAM_32, EWRAM_SIZE - 1),
            _ => return None,
        };
        let end = self.now + wait * count as u64 + extra;
        if end >= self.next {
            return None;
        }
        self.now = end;
        if write {
            self.touches = self.touches.wrapping_add(count);
        }
        if write && addr >> 24 == 0x3 {
            // Sixteen words at most, over two lines.
            self.over_code(addr as usize);
            self.over_code(last as usize);
        }
        let memory = if addr >> 24 == 0x3 {
            &mut self.iwram[..]
        } else {
            &mut self.ewram[..]
        };
        Some((memory, mask))
    }

    // Thumb code in the cartridge where no event comes due before the second fetch, which
    // is taken from the buffer or, with the buffer off, read in sequence; the first may be
    // taken from it too. The clock runs on by both and nothing else happens in between.
    #[inline(always)]
    fn quick_refill16(&mut self, addr: u32) -> Option<u32> {
        self.refilled = addr;
        let buffered = self.waitcnt & PREFETCH != 0;
        if self.dma_pending != 0
            || !(0x0800_0000..0x0D00_0000).contains(&addr)
            || !buffered && addr.wrapping_add(2) & 0x1_FFFE == 0
        {
            return None;
        }
        let value = self.cart.rom16_pair(addr)?;
        let w = self.waits[(addr >> 24 & 15) as usize];
        let end = if buffered {
            // Worked out on a copy, kept only once no event comes due in between.
            let next = addr.wrapping_add(2);
            let mut prefetch = self.prefetch;
            let first = prefetch.fetch(addr, false, self.now).unwrap_or_else(|| {
                let end = self.now + w.n16 as u64;
                prefetch.restart(next, w.s16 as u32, end);
                end
            });
            if first >= self.next {
                return None;
            }
            let end = prefetch.fetch(next, false, first)?;
            self.prefetch = prefetch;
            end
        } else {
            // The buffer is stopped.
            let first = self.now + w.n16 as u64;
            if first >= self.next {
                return None;
            }
            first + w.s16 as u64
        };
        self.tick_to(end);
        self.in_bios = false;
        self.open_bus = (value >> 16) * 0x0001_0001;
        Some(value)
    }

    #[inline(always)]
    fn quick_write(&mut self, addr: u32, size: u32, value: u32) -> bool {
        if self.dma_pending != 0 {
            return false;
        }
        if addr >> 24 == 0x3 {
            self.over_code(addr as usize);
        }
        let (memory, at, wait) = match addr >> 24 {
            0x3 => (&mut self.iwram[..], addr as usize & (IWRAM_SIZE - 1), 1),
            0x2 => (
                &mut self.ewram[..],
                addr as usize & (EWRAM_SIZE - 1),
                if size == 4 { EWRAM_32 } else { EWRAM_16 },
            ),
            _ => return false,
        };
        let end = self.now + wait;
        if end >= self.next {
            return false;
        }
        match size {
            4 => write32(memory, at, value),
            2 => write16(memory, at, value as u16),
            _ => memory[at] = value as u8,
        }
        self.now = end;
        self.touches = self.touches.wrapping_add(1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_due_together_run_in_their_order() {
        let mut system = System::new(Cart::new(vec![0; 0x200].into()), crate::bios::image());
        system.schedule(TIMERS + 1, 1000);
        system.schedule(TIMERS, 1000);
        system.schedule(PPU, 1000);
        assert_eq!((system.next, system.next_event), (1000, PPU));
        system.schedule(PPU, 2000);
        assert_eq!((system.next, system.next_event), (1000, TIMERS));
    }

    #[test]
    fn a_halt_in_a_call_that_nothing_ends_gives_up_after_a_frame() {
        let mut system = System::new(Cart::new(vec![0; 0x200].into()), crate::bios::image());
        system.in_bios = true;
        system.write8(0x0400_0301, 0, Access::NONSEQ);
        let start = system.now;
        system.settle();
        assert!(system.halted);
        let waited = system.now - start;
        let frame = ppu::CYCLES_PER_LINE * ppu::LINES as u64;
        assert!((frame..2 * frame).contains(&waited), "{waited}");
    }

    #[test]
    fn a_motor_switched_within_a_frame_runs_for_its_share_of_it() {
        let mut rom = vec![0; 0x200];
        rom[0xAC..0xB0].copy_from_slice(b"V49J");
        let mut system = System::new(Cart::new(rom.into()), crate::bios::image());
        // The pins do nothing until the port drives them.
        system.write_half(0x0800_00C4, 0xB);
        system.now += 1000;
        system.motor_frame();
        assert_eq!(system.motor.share, 0.0);
        system.write_half(0x0800_00C6, 0xB);
        let mut frame = |switches: &[(u64, u16)]| {
            let start = system.now;
            for &(at, pins) in switches {
                system.now = start + at;
                system.write_half(0x0800_00C4, pins);
            }
            system.now = start + 1000;
            system.motor_frame();
            system.motor.share
        };
        assert_eq!(frame(&[]), 1.0);
        assert_eq!(frame(&[(250, 3)]), 0.25);
        assert_eq!(frame(&[(100, 0xB), (200, 3), (300, 0xB), (500, 3)]), 0.3);
        assert_eq!(frame(&[(900, 0xB)]), 0.1);
    }

    #[test]
    fn a_fill_that_starts_close_after_its_source_is_of_one_value() {
        for (control, size) in [(0x8100, 2), (0x8500, 4)] {
            let mut system = System::new(Cart::new(vec![0; 0x200].into()), crate::bios::image());
            for at in 0..0x400 {
                system.iwram[at] = at as u8;
            }
            for (register, value) in [(0xD4, 0x0300_0010u32), (0xD8, 0x0300_0020)] {
                system.write32(0x0400_0000 + register, value, Access::NONSEQ);
            }
            system.write16(0x0400_00DC, 0xC9, Access::NONSEQ);
            system.write16(0x0400_00DE, control, Access::NONSEQ);
            system.run_dmas();
            let one = system.iwram[0x10..][..size].to_vec();
            let filled = &system.iwram[0x20..][..0xC9 * size];
            assert!(filled.chunks(size).all(|unit| unit == one));
            assert_eq!(system.iwram[0x20 + 0xC9 * size], (0x20 + 0xC9 * size) as u8);
        }
    }
}
