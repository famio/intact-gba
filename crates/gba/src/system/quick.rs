//! The CPU's quick way: Thumb code in the cartridge and in IWRAM, and ARM code in IWRAM, where
//! games spend nearly all their time, and in the BIOS, run from instructions decoded beforehand, for as long
//! as no event comes due that shows: one that doesn't, such as most lines' ends, waits until an
//! access could tell. Everything it does, `Cpu::step` does the same, cycle for cycle; what it
//! leaves to `step` (an instruction it doesn't know, or one an event may fall into) it stops
//! short of, with the CPU and the bus as `step` would have left them.
//!
//! A cartridge never changes, so its code is decoded a page at a time. Code in IWRAM may change
//! at any time: it is decoded in lines of 64 bytes, which every write there asks about.
//!
//! Each kind of instruction has a function of its own, which ends by calling that of the next: a
//! row of them runs on until one says why it stops. Those that only work on registers leave the
//! clock alone: how long they take to fetch is worked out by the next instruction that needs the
//! time. How long that is at most was looked at before them, so that no event comes due within.
//!
//! The calls are the last thing each function does, which an optimised build turns into jumps.
//! Nothing depends on that: a row goes on for `AT_ONCE` at most. A build that isn't optimised
//! returns after each instruction instead.

mod arm;
mod decode;
mod picture;
mod thumb;
mod times;
mod words;

use crate::cpu;
use crate::ppu::CYCLES_PER_LINE;

pub use decode::Code;

/// `System::code_lines`' bits.
pub const KNOWN: u8 = 1;
pub const NEAR: u8 = 2;
pub const CHANGED: u8 = 4;

/// The most cycles run before all the functions have returned: were every call to take some of
/// the stack, there is room for as many as fit in this.
const AT_ONCE: u64 = 2 * CYCLES_PER_LINE;

/// Whether each instruction's function returns to be called again for the next.
const RETURNS: bool = cfg!(debug_assertions);

/// Registers as an instruction's function has them: as long as a register's number in a byte can
/// go, so that none is looked at twice.
type Registers = [u32; 256];

/// An enum with the list of what it can be.
macro_rules! listed {
    ($(#[$about:meta])* pub enum $name:ident { $($(#[$each:meta])* $kind:ident,)* }) => {
        $(#[$about])*
        pub enum $name { $($(#[$each])* $kind,)* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$kind,)*];
        }
    };
}
use listed;

/// `$run::<K>` for each `K` a byte can be.
macro_rules! table {
    ($run:ident) => {
        table!(@ $run 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)
    };
    (@ $run:ident $($high:literal)*) => {{
        let rows = [$(table!(@@ $run $high 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15),)*];
        let mut table = [rows[0][0]; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = rows[i / 16][i % 16];
            i += 1;
        }
        table
    }};
    (@@ $run:ident $high:literal $($low:literal)*) => {
        [$($run::<{ $high * 16 + $low }> as Run,)*]
    };
}
use table;

/// Where in a list `RUNS`' instructions are, by their place in `RUNS`.
const fn places<const N: usize>(list: [usize; N]) -> [u8; 256] {
    let mut places = [NOT_THERE; 256];
    let mut i = 0;
    while i < N {
        places[list[i]] = i as u8;
        i += 1;
    }
    places
}
const NOT_THERE: u8 = !0;

/// `$name`, which finds `pair::<K, THEN>` for a `K` of the first list and a `THEN` of the second,
/// by their places in `RUNS`: in each, `QUIET` past the kind for those before the semicolon.
macro_rules! pairs {
    ($name:ident of $kinds:ident: $firsts:tt $thens:tt) => {
        /// What runs the instruction that `RUNS` has at `first` and the one at `then` after it,
        /// where the two have a function between them.
        fn $name(first: usize, then: usize) -> Option<Run> {
            const FIRSTS: [u8; 256] = places(pairs!(@ list $kinds $firsts));
            const THENS: [u8; 256] = places(pairs!(@ list $kinds $thens));
            const COUNT: usize = pairs!(@ list $kinds $thens).len();
            const PAIRS: &[[Run; COUNT]] = pairs!(@ rows $kinds $firsts $thens);
            PAIRS.get(FIRSTS[first] as usize)?.get(THENS[then] as usize).copied()
        }
    };
    (@ list $kinds:ident [$($quiet:ident)*; $($asked:ident)*]) => {
        [$(QUIET + $kinds::$quiet as usize,)* $($kinds::$asked as usize,)*]
    };
    (@ rows $kinds:ident [$($quiet:ident)*; $($asked:ident)*] $thens:tt) => {
        &[
            $(pairs!(@ row $kinds { QUIET + $kinds::$quiet as usize } $thens),)*
            $(pairs!(@ row $kinds { $kinds::$asked as usize } $thens),)*
        ]
    };
    (@ row $kinds:ident $first:tt [$($quiet:ident)*; $($asked:ident)*]) => {
        [
            $(pair::<$first, { QUIET + $kinds::$quiet as usize }>,)*
            $(pair::<$first, { $kinds::$asked as usize }>,)*
        ]
    };
}
use pairs;

/// Why the quick way stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// The next instruction is for `Cpu::step`.
    Step,
    /// An event or a write to a register left something for `Gba::step` to see to.
    Dirty,
    /// At a branch back that `Gba::watch_loop` is to look at.
    Loop,
}

/// The condition flags, each kept as whatever last decided it.
#[derive(Clone, Copy)]
struct Flags {
    /// Bit 31 is N.
    n: u32,
    /// 0 when Z is set.
    z: u32,
    /// 0 or 1.
    c: u32,
    /// Bit 31 is V.
    v: u32,
}

impl crate::Gba {
    /// Whether r15 is where `run_quick` can take over.
    #[inline(always)]
    pub(crate) fn quick(&self) -> bool {
        self.thumb_is_quick() || self.arm_is_quick()
    }

    #[inline(always)]
    pub(crate) fn run_quick(&mut self) -> Left {
        if self.cpu.thumb() { self.run_thumb() } else { self.run_arm() }
    }
}

impl Flags {
    #[inline(always)]
    fn of(cpsr: u32) -> Self {
        Self {
            n: cpsr,
            z: !cpsr & cpu::Z,
            c: cpsr >> 29 & 1,
            v: cpsr << 3,
        }
    }

    #[inline(always)]
    fn bits(&self) -> u32 {
        self.n & cpu::N | ((self.z == 0) as u32) << 30 | self.c << 29 | self.v >> 31 << 28
    }

    #[inline(always)]
    fn put(&self, cpsr: u32) -> u32 {
        cpsr & 0x0FFF_FFFF | self.bits()
    }

    #[inline(always)]
    fn nz(&mut self, value: u32) {
        self.n = value;
        self.z = value;
    }

    #[inline(always)]
    fn add(&mut self, a: u32, b: u32) -> u32 {
        let (result, carry) = a.overflowing_add(b);
        self.nz(result);
        self.c = carry as u32;
        self.v = !(a ^ b) & (a ^ result);
        result
    }

    #[inline(always)]
    fn sub(&mut self, a: u32, b: u32) -> u32 {
        let result = a.wrapping_sub(b);
        self.nz(result);
        self.c = (a >= b) as u32;
        self.v = (a ^ b) & (a ^ result);
        result
    }

    #[inline(always)]
    fn adc(&mut self, a: u32, b: u32) -> u32 {
        let wide = a as u64 + b as u64 + self.c as u64;
        let result = wide as u32;
        self.nz(result);
        self.c = (wide >> 32) as u32;
        self.v = !(a ^ b) & (a ^ result);
        result
    }

    /// Whether a condition passes, numbered as in the instruction, up to 13.
    #[inline(always)]
    fn passes(&self, cond: u32) -> bool {
        let less = ((self.n ^ self.v) as i32) < 0;
        let on = match cond >> 1 {
            0 => self.z == 0,
            1 => self.c != 0,
            2 => (self.n as i32) < 0,
            3 => (self.v as i32) < 0,
            4 => self.c != 0 && self.z != 0,
            5 => !less,
            _ => self.z != 0 && !less,
        };
        on != (cond & 1 != 0)
    }
}

/// A shift by a register's low byte, as the barrel shifter does it: the value and the carry.
#[inline(always)]
fn shift_by(kind: u8, value: u32, amount: u32, carry: u32) -> (u32, u32) {
    if amount == 0 {
        return (value, carry);
    }
    match kind {
        0 => match amount {
            1..=31 => (value << amount, value >> (32 - amount) & 1),
            32 => (0, value & 1),
            _ => (0, 0),
        },
        1 => match amount {
            1..=31 => (value >> amount, value >> (amount - 1) & 1),
            32 => (0, value >> 31),
            _ => (0, 0),
        },
        2 => {
            let sign = ((value as i32) >> 31) as u32;
            match amount {
                1..=31 => (
                    ((value as i32) >> amount) as u32,
                    value >> (amount - 1) & 1,
                ),
                _ => (sign, sign & 1),
            }
        }
        _ => {
            let rotated = value.rotate_right(amount & 31);
            (rotated, rotated >> 31)
        }
    }
}
