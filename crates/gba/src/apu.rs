//! Sound: the Game Boy's four channels and the two DirectSound FIFOs, mixed at the rate
//! SOUNDBIAS sets, as the hardware's PWM output does (GBATEK, "GBA Sound Controller").

mod output;

use std::collections::VecDeque;

use output::Output;

/// The mixer's 10-bit range, about its centre.
pub const FULL_SCALE: i32 = 0x200;
/// Sound samples a second, for each side.
const SAMPLE_RATE: u32 = 48_000;
/// I/O offsets of the FIFOs, which DMA 1 and 2 refill.
pub const FIFO_A: u32 = 0x0400_00A0;
pub const FIFO_B: u32 = 0x0400_00A4;

const SEQUENCER_CYCLES: u64 = 0x8000;
const FIFO_BYTES: usize = 32;
const DUTY: [u8; 4] = [0b0000_0001, 0b1000_0001, 0b1000_0111, 0b0111_1110];
const NOISE_DIVISORS: [u64; 8] = [8, 16, 32, 48, 64, 80, 96, 112];

const TRIGGER: u16 = 0x8000;
const LENGTH_ENABLE: u16 = 0x4000;
const MASTER: u16 = 0x80;

#[derive(Clone, Default)]
struct Envelope {
    volume: u8,
    up: bool,
    period: u8,
    timer: u8,
}

crate::state::snapshot!(Envelope {
    volume: u8,
    up: bool,
    period: u8,
    timer: u8,
});

impl Envelope {
    fn load(&mut self, reg: u16) {
        self.volume = (reg >> 12) as u8;
        self.up = reg & 0x800 != 0;
        self.period = (reg >> 8 & 7) as u8;
        self.timer = self.period;
    }

    /// Whether the DAC is on, which these bits alone decide.
    fn dac(reg: u16) -> bool {
        reg & 0xF800 != 0
    }

    fn clock(&mut self) {
        if self.period == 0 {
            return;
        }
        self.timer = self.timer.saturating_sub(1);
        if self.timer == 0 {
            self.timer = self.period;
            if self.up && self.volume < 15 {
                self.volume += 1;
            } else if !self.up && self.volume > 0 {
                self.volume -= 1;
            }
        }
    }
}

/// A channel's frequency timer: `period` cycles a step, `left` to the next.
#[derive(Clone, Default)]
struct Steps {
    period: u64,
    left: u64,
}

crate::state::snapshot!(Steps {
    period: u64,
    left: u64,
});

impl Steps {
    fn restart(&mut self, period: u64) {
        self.period = period.max(1);
        self.left = self.period;
    }

    fn run(&mut self, cycles: u64) -> u64 {
        if cycles < self.left {
            self.left -= cycles;
            return 0;
        }
        let rest = cycles - self.left;
        if rest < self.period {
            self.left = self.period - rest;
            return 1;
        }
        self.left = self.period - rest % self.period;
        1 + rest / self.period
    }
}

#[derive(Clone, Default)]
struct Square {
    on: bool,
    steps: Steps,
    position: u8,
    length: u16,
    envelope: Envelope,
    sweep_timer: u8,
    sweep_on: bool,
    shadow: u16,
}

crate::state::snapshot!(Square {
    on: bool,
    steps: Steps,
    position: u8,
    length: u16,
    envelope: Envelope,
    sweep_timer: u8,
    sweep_on: bool,
    shadow: u16,
});

#[derive(Clone, Default)]
struct Wave {
    on: bool,
    steps: Steps,
    position: u8,
    length: u16,
}

crate::state::snapshot!(Wave {
    on: bool,
    steps: Steps,
    position: u8,
    length: u16,
});

#[derive(Clone, Default)]
struct Noise {
    on: bool,
    steps: Steps,
    lfsr: u16,
    length: u16,
    envelope: Envelope,
}

crate::state::snapshot!(Noise {
    on: bool,
    steps: Steps,
    lfsr: u16,
    length: u16,
    envelope: Envelope,
});

#[derive(Clone)]
pub struct Apu {
    /// 0x60-0x8F as written, by halfword, with the trigger bits cleared.
    regs: [u16; 0x18],
    wave_ram: [u8; 32],
    squares: [Square; 2],
    wave: Wave,
    noise: Noise,
    sequencer_step: u8,
    next_sequencer: u64,
    fifos: [VecDeque<i8>; 2],
    playing: [i8; 2],
    /// When the channels last ran, and the level the mixer last gave.
    ran_to: u64,
    level: [i32; 2],
    changes: Vec<(u64, [i32; 2])>,
    output: Output,
    /// What `level` was mixed from, as `mix_key` packs it, until a register write.
    mixed: Option<u64>,
    setup: Option<MixSetup>,
    /// The channels' outputs, until a register write or a sequencer clock.
    outputs: Option<[u8; 4]>,
}

#[derive(Clone, Copy)]
struct MixSetup {
    on: bool,
    bias: i32,
    psg_shift: u32,
    psg: [u32; 2],
    volume: [i32; 2],
    fifo: [[i32; 2]; 2],
}

impl MixSetup {
    /// Each side's bias and FIFO part, which only a timer overflow changes.
    fn fifos(&self, playing: [i8; 2]) -> [i32; 2] {
        std::array::from_fn(|side| {
            let fifo = self.fifo[side];
            self.bias + playing[0] as i32 * fifo[0] + playing[1] as i32 * fifo[1]
        })
    }

    /// The level from the channels' outputs, packed a byte each, over `fifos`.
    fn mix(&self, outputs: u32, fifos: [i32; 2]) -> [i32; 2] {
        if !self.on {
            return [0; 2];
        }
        std::array::from_fn(|side| {
            // Four outputs of at most 15 add up in the top byte without a carry between.
            let psg = ((outputs & self.psg[side]).wrapping_mul(0x0101_0101) >> 24) as i32;
            (fifos[side] + ((psg * self.volume[side]) >> self.psg_shift)).clamp(0, 0x3FF)
                - FULL_SCALE
        })
    }
}

crate::state::snapshot!(Apu {
    regs: [u16; 0x18],
    wave_ram: [u8; 32],
    squares: [Square; 2],
    wave: Wave,
    noise: Noise,
    sequencer_step: u8,
    next_sequencer: u64,
    fifos: [VecDeque<i8>; 2],
    playing: [i8; 2],
    ran_to: u64,
    level: [i32; 2],
} skip { changes, output, mixed, setup, outputs });

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}

impl Apu {
    pub fn new() -> Self {
        Self {
            regs: [0; 0x18],
            wave_ram: [0; 32],
            squares: Default::default(),
            wave: Wave::default(),
            noise: Noise::default(),
            sequencer_step: 0,
            next_sequencer: SEQUENCER_CYCLES,
            fifos: [
                VecDeque::with_capacity(FIFO_BYTES),
                VecDeque::with_capacity(FIFO_BYTES),
            ],
            playing: [0; 2],
            ran_to: 0,
            level: [0; 2],
            changes: Vec::new(),
            output: Output::new(SAMPLE_RATE),
            mixed: None,
            setup: None,
            outputs: None,
        }
    }

    /// Takes one just made to `now`, silent all along.
    pub fn started_up(&mut self, now: u64) {
        let step = self.sample_cycles();
        self.ran_to = now / step * step;
        self.output.restart(self.ran_to, self.level);
        let clocks = now / SEQUENCER_CYCLES;
        self.next_sequencer = (clocks + 1) * SEQUENCER_CYCLES;
        self.sequencer_step = (clocks % 8) as u8;
    }

    fn reg(&self, offset: usize) -> u16 {
        self.regs[(offset - 0x60) >> 1]
    }

    fn master(&self) -> bool {
        self.reg(0x84) & MASTER != 0
    }

    /// Cycles between the mixer's samples: 512 at SOUNDBIAS's 32 KiHz, halving per step up.
    pub fn sample_cycles(&self) -> u64 {
        512 >> (self.reg(0x88) >> 14)
    }

    /// The register as a byte write keeps its other half from.
    pub fn written(&self, offset: usize) -> u16 {
        match offset {
            0x60..=0x8E => self.reg(offset),
            0x90..=0x9E => self.read(offset),
            _ => 0,
        }
    }

    pub fn read(&self, offset: usize) -> u16 {
        let masked = |mask: u16| self.reg(offset) & mask;
        match offset {
            0x60 => masked(0x007F),
            0x62 | 0x68 => masked(0xFFC0),
            0x64 | 0x6C | 0x74 => masked(0x4000),
            0x70 => masked(0x00E0),
            0x72 => masked(0xE000),
            0x78 => masked(0xFF00),
            0x7C => masked(0x40FF),
            0x80 => masked(0xFF77),
            0x82 => masked(0x770F),
            0x84 => {
                let on = [
                    self.squares[0].on,
                    self.squares[1].on,
                    self.wave.on,
                    self.noise.on,
                ];
                masked(MASTER)
                    | on.iter()
                        .enumerate()
                        .fold(0, |bits, (i, &on)| bits | (on as u16) << i)
            }
            0x88 => masked(0xC3FE),
            0x90..=0x9E => {
                let at = self.idle_bank() * 16 + (offset - 0x90);
                u16::from_le_bytes([self.wave_ram[at], self.wave_ram[at + 1]])
            }
            _ => 0,
        }
    }

    /// The bank the CPU reaches, which the wave channel is not playing.
    fn idle_bank(&self) -> usize {
        if self.reg(0x70) & 0x40 != 0 { 0 } else { 1 }
    }

    pub fn write(&mut self, offset: usize, value: u16, now: u64) {
        self.write_bytes(offset, value, true, now);
    }

    /// A write that reached the high byte, and the low one when `low`, which alone loads a
    /// length counter.
    pub fn write_bytes(&mut self, offset: usize, value: u16, low: bool, now: u64) {
        // The FIFOs reach the mixer only through `timer_overflow`, which runs it first.
        if let 0xA0..=0xA6 = offset {
            for byte in value.to_le_bytes() {
                self.push_fifo(offset, byte);
            }
            return;
        }
        self.run(now);
        self.mixed = None;
        self.outputs = None;
        self.setup = None;
        match offset {
            0x90..=0x9E => {
                let at = self.idle_bank() * 16 + (offset - 0x90);
                self.wave_ram[at..at + 2].copy_from_slice(&value.to_le_bytes());
                return;
            }
            0x84 => {
                let was = self.master();
                self.regs[(0x84 - 0x60) >> 1] = value & MASTER;
                if was && !self.master() {
                    self.power_off();
                }
                return;
            }
            0x60..=0x80 if !self.master() => return,
            0x60..=0x8E => {}
            _ => return,
        }
        let index = (offset - 0x60) >> 1;
        self.regs[index] = match offset {
            0x64 | 0x6C | 0x74 | 0x7C => value & !TRIGGER,
            0x82 => value & 0x77FF,
            _ => value,
        };
        match offset {
            0x62 | 0x68 => {
                let square = &mut self.squares[(offset == 0x68) as usize];
                if low {
                    square.length = 64 - (value & 0x3F);
                }
                if !Envelope::dac(value) {
                    square.on = false;
                }
            }
            0x64 | 0x6C => self.write_square_control((offset == 0x6C) as usize, value),
            0x70 if value & 0x80 == 0 => self.wave.on = false,
            0x72 if low => self.wave.length = 256 - (value & 0xFF),
            0x74 => {
                self.wave.steps.period = (2048 - (value & 0x7FF) as u64) * 8;
                if value & TRIGGER != 0 && self.reg(0x70) & 0x80 != 0 {
                    self.wave.on = true;
                    self.wave.position = 0;
                    if self.wave.length == 0 {
                        self.wave.length = 256;
                    }
                    self.wave.steps.restart((2048 - (value & 0x7FF) as u64) * 8);
                }
            }
            0x78 => {
                if low {
                    self.noise.length = 64 - (value & 0x3F);
                }
                if !Envelope::dac(value) {
                    self.noise.on = false;
                }
            }
            0x7C => {
                if value & TRIGGER != 0 && Envelope::dac(self.reg(0x78)) {
                    let noise = &mut self.noise;
                    noise.on = true;
                    noise.lfsr = 0x7FFF;
                    noise.envelope.load(self.regs[(0x78 - 0x60) >> 1]);
                    if noise.length == 0 {
                        noise.length = 64;
                    }
                    noise.steps.restart(noise_period(value));
                }
                self.noise.steps.period = noise_period(value);
            }
            0x82 => {
                for (fifo, bit) in [(0, 11), (1, 15)] {
                    if value & 1 << bit != 0 {
                        self.fifos[fifo].clear();
                    }
                }
            }
            _ => {}
        }
    }

    pub fn write_byte(&mut self, offset: usize, value: u8, now: u64) {
        self.run(now);
        self.push_fifo(offset, value);
    }

    /// A word written to the FIFO at `offset`, low byte first.
    pub fn push_fifo_word(&mut self, offset: usize, value: u32) {
        for byte in value.to_le_bytes() {
            self.push_fifo(offset, byte);
        }
    }

    pub fn sane(&self) -> bool {
        self.fifos.iter().all(|fifo| fifo.len() <= FIFO_BYTES)
    }

    fn push_fifo(&mut self, offset: usize, byte: u8) {
        let fifo = &mut self.fifos[(offset >= 0xA4) as usize];
        if fifo.len() == FIFO_BYTES {
            fifo.pop_front();
        }
        fifo.push_back(byte as i8);
    }

    fn write_square_control(&mut self, index: usize, value: u16) {
        let duty_reg = self.reg(if index == 0 { 0x62 } else { 0x68 });
        let sweep = self.reg(0x60);
        let square = &mut self.squares[index];
        square.steps.period = (2048 - (value & 0x7FF) as u64) * 16;
        if value & TRIGGER == 0 {
            return;
        }
        if !Envelope::dac(duty_reg) {
            return;
        }
        square.on = true;
        square.envelope.load(duty_reg);
        if square.length == 0 {
            square.length = 64;
        }
        let frequency = value & 0x7FF;
        square.steps.restart((2048 - frequency as u64) * 16);
        if index == 0 {
            square.shadow = frequency;
            let period = (sweep >> 4 & 7) as u8;
            square.sweep_timer = if period == 0 { 8 } else { period };
            square.sweep_on = period != 0 || sweep & 7 != 0;
            if sweep & 7 != 0 && sweep_target(frequency, sweep) > 0x7FF {
                square.on = false;
            }
        }
    }

    fn power_off(&mut self) {
        for reg in &mut self.regs[..(0x82 - 0x60) >> 1] {
            *reg = 0;
        }
        self.squares = Default::default();
        self.wave = Wave::default();
        self.noise = Noise::default();
    }

    /// A timer overflowed: the FIFOs it paces play their next sample. Returns the FIFOs that
    /// are half empty, for DMA to refill.
    pub fn timer_overflow(&mut self, timer: usize, now: u64) -> [bool; 2] {
        self.run(now);
        let control = self.reg(0x82);
        std::array::from_fn(|fifo| {
            let paced = (control >> (10 + 4 * fifo) & 1) as usize == timer;
            let heard = control >> (8 + 4 * fifo) & 3 != 0;
            if !paced || !heard {
                return false;
            }
            if let Some(sample) = self.fifos[fifo].pop_front() {
                self.playing[fifo] = sample;
            }
            self.fifos[fifo].len() <= FIFO_BYTES / 2
        })
    }

    /// Whether the next overflow of timer `timer` asks for more samples.
    pub fn overflow_refills(&self, timer: usize) -> bool {
        let control = self.reg(0x82);
        (0..2).any(|fifo| {
            let paced = (control >> (10 + 4 * fifo) & 1) as usize == timer;
            let heard = control >> (8 + 4 * fifo) & 3 != 0;
            paced && heard && self.fifos[fifo].len() <= FIFO_BYTES / 2 + 1
        })
    }

    /// Runs the channels to `now` a mixer sample at a time.
    pub fn run(&mut self, now: u64) {
        let step = self.sample_cycles();
        if self.ran_to + step > now {
            return;
        }
        // Nothing but the channels changes until `now`, so the FIFOs' part is mixed once.
        let setup = self.setup();
        let fifos = setup.fifos(self.playing);
        let playing = mix_key([0; 4], self.playing);
        while self.ran_to + step <= now {
            if let Some(outputs) = self.outputs
                && self.mixed == Some(u32::from_le_bytes(outputs) as u64 | playing)
                && self.stand_still(step, now)
            {
                continue;
            }
            let at = self.ran_to + step;
            self.run_channels(step, at);
            self.ran_to = at;
            let outputs = match self.outputs {
                Some(outputs) => outputs,
                None => {
                    let outputs = self.channels();
                    self.outputs = Some(outputs);
                    outputs
                }
            };
            let outputs = u32::from_le_bytes(outputs);
            let key = outputs as u64 | playing;
            if self.mixed == Some(key) {
                continue;
            }
            self.mixed = Some(key);
            let level = setup.mix(outputs, fifos);
            if level != self.level {
                self.level = level;
                self.changes.push((at, level));
            }
        }
    }

    /// With no channel on, goes on to the last sample up to `now` before the sequencer's next
    /// step, as nothing changes until then; false if that isn't any further.
    #[inline(always)]
    fn stand_still(&mut self, step: u64, now: u64) -> bool {
        let [first, second] = &self.squares;
        if first.on || second.on || self.wave.on || self.noise.on {
            return false;
        }
        let end = now.min(self.next_sequencer.saturating_sub(1));
        let cycles = end.saturating_sub(self.ran_to) & !(step - 1);
        self.ran_to += cycles;
        cycles != 0
    }

    fn run_channels(&mut self, cycles: u64, at: u64) {
        while self.next_sequencer <= at {
            self.next_sequencer += SEQUENCER_CYCLES;
            self.clock_sequencer();
            self.outputs = None;
        }
        for index in 0..2 {
            let square = &mut self.squares[index];
            if square.on {
                let steps = square.steps.run(cycles);
                if steps != 0 {
                    square.position = ((square.position as u64 + steps) % 8) as u8;
                    self.refresh(index, Self::square_output(self, index));
                }
            }
        }
        if self.wave.on {
            let steps = self.wave.steps.run(cycles);
            if steps != 0 {
                let samples = if self.reg(0x70) & 0x20 != 0 { 64 } else { 32 };
                self.wave.position = ((self.wave.position as u64 + steps) % samples) as u8;
                self.refresh(2, self.wave_output());
            }
        }
        if self.noise.on {
            let narrow = self.reg(0x7C) & 8 != 0;
            let steps = if self.reg(0x7C) >> 4 >= 14 {
                0
            } else {
                self.noise.steps.run(cycles)
            };
            if steps != 0 {
                self.noise.lfsr = step_lfsr(self.noise.lfsr, steps.min(0x8000), narrow);
                self.refresh(3, self.noise_output());
            }
        }
    }

    fn refresh(&mut self, channel: usize, output: u8) {
        if let Some(outputs) = &mut self.outputs {
            outputs[channel] = output;
        }
    }

    fn clock_sequencer(&mut self) {
        let step = self.sequencer_step;
        self.sequencer_step = (step + 1) % 8;
        if step.is_multiple_of(2) {
            let enabled = [0x64, 0x6C, 0x74, 0x7C].map(|at| self.reg(at) & LENGTH_ENABLE != 0);
            let clock = |on: &mut bool, length: &mut u16, enabled: bool| {
                if enabled && *length > 0 {
                    *length -= 1;
                    if *length == 0 {
                        *on = false;
                    }
                }
            };
            let [first, second] = &mut self.squares;
            clock(&mut first.on, &mut first.length, enabled[0]);
            clock(&mut second.on, &mut second.length, enabled[1]);
            clock(&mut self.wave.on, &mut self.wave.length, enabled[2]);
            clock(&mut self.noise.on, &mut self.noise.length, enabled[3]);
        }
        if step == 2 || step == 6 {
            self.clock_sweep();
        }
        if step == 7 {
            for square in &mut self.squares {
                square.envelope.clock();
            }
            self.noise.envelope.clock();
        }
    }

    fn clock_sweep(&mut self) {
        let sweep = self.reg(0x60);
        let square = &mut self.squares[0];
        if !square.sweep_on {
            return;
        }
        square.sweep_timer = square.sweep_timer.saturating_sub(1);
        if square.sweep_timer > 0 {
            return;
        }
        let period = (sweep >> 4 & 7) as u8;
        square.sweep_timer = if period == 0 { 8 } else { period };
        if period == 0 {
            return;
        }
        let target = sweep_target(square.shadow, sweep);
        if target > 0x7FF {
            square.on = false;
        } else if sweep & 7 != 0 {
            square.shadow = target;
            square.steps.period = (2048 - target as u64) * 16;
            let control = &mut self.regs[(0x64 - 0x60) >> 1];
            *control = *control & !0x7FF | target;
            if sweep_target(target, sweep) > 0x7FF {
                self.squares[0].on = false;
            }
        }
    }

    /// The four channels' outputs, 0-15 each.
    fn channels(&self) -> [u8; 4] {
        [
            self.square_output(0),
            self.square_output(1),
            self.wave_output(),
            self.noise_output(),
        ]
    }

    fn square_output(&self, index: usize) -> u8 {
        let square = &self.squares[index];
        let duty = self.reg(if index == 0 { 0x62 } else { 0x68 }) >> 6 & 3;
        if square.on && DUTY[duty as usize] >> square.position & 1 != 0 {
            square.envelope.volume
        } else {
            0
        }
    }

    fn wave_output(&self) -> u8 {
        if !self.wave.on {
            return 0;
        }
        let control = self.reg(0x70);
        let bank = (control >> 6 & 1) as usize;
        let position = self.wave.position as usize;
        let at = (bank * 32 + position) % 64;
        let byte = self.wave_ram[at / 2];
        let sample = if at.is_multiple_of(2) {
            byte >> 4
        } else {
            byte & 0xF
        };
        let volume = self.reg(0x72);
        if volume & 0x8000 != 0 {
            sample * 3 / 4
        } else {
            match volume >> 13 & 3 {
                0 => 0,
                1 => sample,
                2 => sample >> 1,
                _ => sample >> 2,
            }
        }
    }

    fn noise_output(&self) -> u8 {
        if self.noise.on && self.noise.lfsr & 1 == 0 {
            self.noise.envelope.volume
        } else {
            0
        }
    }

    fn setup(&mut self) -> MixSetup {
        match self.setup {
            Some(setup) => setup,
            None => {
                let setup = self.mix_setup();
                self.setup = Some(setup);
                setup
            }
        }
    }

    /// What the mixer takes from the registers, left side first.
    fn mix_setup(&self) -> MixSetup {
        let volumes = self.reg(0x80);
        let control = self.reg(0x82);
        let psg_shift = match control & 3 {
            0 => 2,
            1 => 1,
            _ => 0,
        };
        // SOUNDCNT's lower bits of each pair are the right side's.
        let side = |side: u16| {
            let enables = volumes >> (8 + 4 * side);
            // A byte of ones under each channel heard, for `MixSetup::mix` to add them in one go.
            let psg = (0..4).fold(0, |mask, i| {
                mask | ((enables >> i & 1) as u32 * 0xFF) << (8 * i)
            });
            let volume = (volumes >> (4 * side) & 7) as i32 + 1;
            let fifo = std::array::from_fn(|fifo| {
                if control >> (8 + 4 * fifo as u16 + side) & 1 != 0 {
                    if control >> (2 + fifo) & 1 != 0 { 4 } else { 2 }
                } else {
                    0
                }
            });
            (psg, volume, fifo)
        };
        let (left, right) = (side(1), side(0));
        MixSetup {
            on: self.master(),
            bias: (self.reg(0x88) & 0x3FE) as i32,
            psg_shift,
            psg: [left.0, right.0],
            volume: [left.1, right.1],
            fifo: [left.2, right.2],
        }
    }

    /// Starts the host's samples over from where the mixer is, after a state was loaded.
    pub fn restart_output(&mut self) {
        self.mixed = None;
        self.outputs = None;
        self.setup = None;
        self.output.restart(self.ran_to, self.level);
        self.changes.clear();
    }

    pub fn set_sample_rate(&mut self, rate: u32) {
        self.output = Output::new(rate);
    }

    /// Takes over the rates the host has set on another.
    pub fn set_up_like(&mut self, other: &Self) {
        self.output = other.output.fresh();
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        self.output.set_ratio(ratio);
    }

    /// Turns what the mixer gave up to `now` into host samples.
    pub fn render(&mut self, now: u64) {
        self.run(now);
        let changes = std::mem::take(&mut self.changes);
        self.output.render(changes.iter().copied(), now);
        self.changes = changes;
        self.changes.clear();
    }

    pub fn drain(&mut self, out: &mut Vec<f32>) {
        self.output.drain(out);
    }
}

fn mix_key(outputs: [u8; 4], playing: [i8; 2]) -> u64 {
    u32::from_le_bytes(outputs) as u64 | (u16::from_le_bytes(playing.map(|p| p as u8)) as u64) << 32
}

/// Runs the noise channel's 15-bit shift register `steps` times. Each step shifts in the XOR
/// of the two low bits at bit 14; the 7-bit width also puts it in place of bit 6, so that
/// the bits below run as a register of their own.
fn step_lfsr(lfsr: u16, mut steps: u64, narrow: bool) -> u16 {
    let mut lfsr = lfsr & 0x7FFF;
    // Up to 14 steps at once, 6 at the 7-bit width: each new bit is the XOR of two bits the
    // steps before have not shifted out or replaced.
    let most = if narrow { 6 } else { 14 };
    while steps != 0 {
        let count = steps.min(most) as u32;
        let bits = (lfsr ^ lfsr >> 1) & ((1 << count) - 1);
        lfsr = if narrow {
            let low = (lfsr & 0x7F) >> count | bits << (7 - count);
            let high = (lfsr >> 7) >> count | bits << (8 - count);
            high << 7 | low
        } else {
            lfsr >> count | bits << (15 - count)
        };
        steps -= count as u64;
    }
    lfsr
}

fn sweep_target(frequency: u16, sweep: u16) -> u16 {
    let delta = frequency >> (sweep & 7);
    if sweep & 8 != 0 {
        frequency.saturating_sub(delta)
    } else {
        frequency + delta
    }
}

fn noise_period(control: u16) -> u64 {
    (NOISE_DIVISORS[(control & 7) as usize] * 4) << (control >> 4 & 0xF).min(13)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::CLOCK_HZ;

    fn rendered(apu: &mut Apu, cycles: u64) -> Vec<f32> {
        apu.render(cycles);
        let mut samples = Vec::new();
        apu.drain(&mut samples);
        samples
    }

    fn crossings(samples: &[f32]) -> usize {
        let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
        left.windows(2)
            .filter(|pair| (pair[0] < 0.0) != (pair[1] < 0.0))
            .count()
    }

    #[test]
    fn the_shift_register_steps_as_one_step_at_a_time_would() {
        let one = |lfsr: u16, narrow: bool| {
            let bit = (lfsr ^ lfsr >> 1) & 1;
            let lfsr = lfsr >> 1 | bit << 14;
            if narrow {
                lfsr & !0x40 | bit << 6
            } else {
                lfsr
            }
        };
        for narrow in [false, true] {
            for start in [0x7FFF, 0x7F, 0x1234, 0x4001, 0x7F00, 0x2AAA] {
                let mut lfsr = start;
                for steps in 0..40 {
                    assert_eq!(
                        step_lfsr(start, steps, narrow),
                        lfsr,
                        "{start:#x} {steps} {narrow}"
                    );
                    lfsr = one(lfsr, narrow);
                }
            }
        }
    }

    #[test]
    fn a_square_plays_at_its_frequency() {
        let mut apu = Apu::new();
        apu.write(0x84, MASTER, 0);
        apu.write(0x88, 0x200, 0);
        apu.write(0x80, 0x2277, 0);
        apu.write(0x82, 2, 0);
        apu.write(0x68, 0xF080, 0);
        // 131072 / (2048 - 1917) Hz, about 1 kHz.
        apu.write(0x6C, TRIGGER | 1917, 0);
        let samples = rendered(&mut apu, CLOCK_HZ as u64);
        assert!(samples.len().abs_diff(2 * SAMPLE_RATE as usize) <= 2);
        let count = crossings(&samples[2000..]);
        // Two crossings a cycle, over 47 of the 48 thousand samples.
        assert!((1940..=1980).contains(&count), "{count}");
    }

    #[test]
    fn the_fifo_plays_a_sample_per_overflow_and_asks_for_more() {
        let mut apu = Apu::new();
        apu.write(0x84, MASTER, 0);
        apu.write(0x88, 0x200, 0);
        apu.write(0x82, 0x0304 | 1 << 11, 0);
        for _ in 0..4 {
            apu.write(0xA0, 0x7F80, 0);
            apu.write(0xA2, 0x7F80, 0);
        }
        assert_eq!(apu.timer_overflow(1, 0), [false; 2]);
        assert_eq!(apu.timer_overflow(0, 0), [true, false]);
        assert_eq!(apu.playing[0], -128);
        apu.run(1024);
        assert_eq!(apu.level, [-FULL_SCALE, -FULL_SCALE]);
        apu.timer_overflow(0, 1024);
        apu.run(2048);
        assert_eq!(apu.level, [127 * 4, 127 * 4]);
    }

    #[test]
    fn the_left_bits_play_on_the_left() {
        let mut apu = Apu::new();
        apu.write(0x84, MASTER, 0);
        apu.write(0x88, 0x200, 0);
        apu.write(0x80, 0x2070, 0);
        apu.write(0x82, 0x0202, 0);
        apu.write(0x68, 0xF080, 0);
        apu.write(0x6C, TRIGGER | 1917, 0);
        let samples = rendered(&mut apu, CLOCK_HZ as u64 / 10);
        assert!(samples.iter().step_by(2).any(|&s| s != 0.0));
        assert!(samples.iter().skip(1).step_by(2).all(|&s| s == 0.0));
    }

    #[test]
    fn a_frequency_write_retunes_without_a_trigger() {
        let mut apu = Apu::new();
        apu.write(0x84, MASTER, 0);
        apu.write(0x80, 0x2277, 0);
        apu.write(0x82, 2, 0);
        apu.write(0x68, 0xF080, 0);
        apu.write(0x6C, TRIGGER | 1917, 0);
        apu.write(0x6C, 2048 - 262, 0);
        let samples = rendered(&mut apu, CLOCK_HZ as u64);
        let count = crossings(&samples[2000..]);
        assert!((960..=1000).contains(&count), "{count}");
    }

    #[test]
    fn master_off_is_silent_and_locks_the_channels() {
        let mut apu = Apu::new();
        apu.write(0x68, 0xF080, 0);
        apu.write(0x6C, TRIGGER | 1917, 0);
        assert_eq!(apu.read(0x84), 0);
        assert!(
            rendered(&mut apu, CLOCK_HZ as u64 / 10)
                .iter()
                .all(|&s| s == 0.0)
        );
    }
}
