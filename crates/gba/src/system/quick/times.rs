//! How long Thumb code in the cartridge takes to fetch, and what that leaves of the prefetch
//! buffer: worked out beforehand for every state the buffer can be in.

/// The clock, where the buffer is by then, and how many instructions have begun since, in one
/// word: each instruction that takes time needs what the last one left, so that this goes from
/// one to the next in a register, and what it asks of the table is its low bits.
///
/// From `NOW_AT` up is the time; from `STATE_AT`, `STOPPED` or `LEVEL` more than the time until
/// the read under way ends; `NONSEQ` is set if the next fetch doesn't follow on from the last bus
/// cycle; and below are the instructions, whose fetches the time is yet to run on by.
#[derive(Clone, Copy)]
pub struct Clock(u64);

const STATE_AT: u32 = COUNTS.trailing_zeros();
pub const NONSEQ: u64 = 1 << (STATE_AT + 7);
const NOW_AT: u32 = STATE_AT + 8;
/// Everything but the time.
const PLACE: u64 = (1 << NOW_AT) - 1;
const PLACES: usize = 1 << NOW_AT;
/// Times from here on don't fit: after two years.
pub const END: u64 = 1 << (63 - NOW_AT);

const STOPPED: u64 = 0;
/// `LITTLE` more than the longest a buffer takes to fill up, 7 halfwords of 9 cycles.
const LEVEL: u64 = 100;
/// A state may be this much less than that of a full buffer, and stands for the same.
const LITTLE: u64 = LEVEL - 1 - 7 * 9;

/// The most instructions looked up at once.
pub const COUNTS: usize = 32;

/// How many cycles more than a `row` have a sum of their own.
const SOON: usize = 8;

pub struct Times {
    /// By `PLACE`, what the instructions begun and one more add to the clock, less the `PLACE`
    /// itself, so that the state after them comes in place of the one before.
    rows: Box<[u32; PLACES]>,
    /// What so many cycles without the cartridge add, the next fetch then being out of sequence.
    soon: [u64; SOON],
    /// As `rows`, where a data access to the cartridge then stops the buffer, for which it may
    /// wait a cycle more.
    stops: Box<[u32; PLACES]>,
    /// The state of a buffer that has long been full, or `STOPPED` with none.
    least: u64,
    /// What a cycle without the cartridge adds.
    cycle: u64,
    /// What the two fetches after a branch add, and those with both out of sequence.
    refill: u64,
    refill_apart: u64,
    n: u64,
    s: u64,
    pub buffered: bool,
}

impl Times {
    pub fn new() -> Self {
        Self {
            rows: Box::new([0; PLACES]),
            soon: [0; SOON],
            stops: Box::new([0; PLACES]),
            least: STOPPED,
            cycle: 0,
            refill: 0,
            refill_apart: 0,
            n: 0,
            s: 0,
            buffered: false,
        }
    }

    /// Works them out for a cartridge whose halfwords take `n` cycles and, in sequence, `s`.
    #[inline(always)]
    pub fn set(&mut self, n: u8, s: u8, buffered: bool) {
        if (self.n, self.s, self.buffered) != (n as u64, s as u64, buffered) {
            self.work_out(n as u64, s as u64, buffered);
        }
    }

    #[cold]
    fn work_out(&mut self, n: u64, s: u64, buffered: bool) {
        (self.n, self.s, self.buffered) = (n, s, buffered);
        // Full once the read after eight halfwords would be under way.
        self.least = if buffered { LEVEL - 7 * s } else { STOPPED };
        self.cycle = (1 << NOW_AT) - ((buffered as u64) << STATE_AT);
        self.soon = std::array::from_fn(|more| more as u64 * self.cycle + NONSEQ);
        let refilled = if buffered { LEVEL + s } else { STOPPED };
        self.refill = (n + s) << NOW_AT | refilled << STATE_AT;
        self.refill_apart = (n + n) << NOW_AT | refilled << STATE_AT;
        let rows = self.rows.as_chunks_mut::<COUNTS>().0;
        let stops = self.stops.as_chunks_mut::<COUNTS>().0;
        for (nth, (rows, stops)) in rows.iter_mut().zip(stops).enumerate() {
            let first = (nth << STATE_AT) as u32;
            let place = Clock(first as u64);
            let mut follows = place.follows();
            // When the read under way ends, if one is; from 0.
            let running = buffered && place.state() != STOPPED;
            let mut base =
                running.then(|| place.state().max(self.least) as i64 - LEVEL as i64);
            let (n, s) = (n as i64, s as i64);
            let mut now = 0i64;
            for ((row, stop), place) in rows.iter_mut().zip(stops).zip(first..) {
                match &mut base {
                    // As `Prefetch::fetch`.
                    Some(base) => {
                        let end = (*base).max(now + 1);
                        *base = (*base + s).max(now - 6 * s);
                        now = end;
                    }
                    None => {
                        now += if follows { s } else { n };
                        base = buffered.then_some(now + s);
                    }
                }
                follows = true;
                let state = base.map_or(STOPPED, |base| {
                    ((base - now + LEVEL as i64) as u64).max(self.least)
                });
                *row = ((now as u32) << NOW_AT | (state as u32) << STATE_AT) - place;
                // As `Prefetch::stop`.
                let late = base.is_some_and(|base| {
                    let left = now + 1 - base;
                    left >= 0 && left <= 7 * s && left % s == 0
                });
                let stopped = (STOPPED << STATE_AT | NONSEQ) as u32;
                *stop = ((now as u32 + late as u32) << NOW_AT | stopped) - place;
            }
        }
    }

    /// The clock at `now` with the read under way ending at `base`, or the buffer stopped, and
    /// whether the next fetch follows on. `None` for one that no fetch leaves.
    #[inline(always)]
    pub fn clock(&self, now: u64, base: Option<u64>, follows: bool) -> Option<Clock> {
        let state = match base {
            Some(base) => {
                let state = base.wrapping_sub(now).wrapping_add(LEVEL) as i64;
                if state >= 128 {
                    return None;
                }
                state.max(self.least as i64) as u64
            }
            None => STOPPED,
        };
        Some(Clock(now << NOW_AT | state << STATE_AT | if follows { 0 } else { NONSEQ }))
    }

    /// The clock at `now` with the buffer stopped and the next fetch out of sequence.
    pub fn stopped(&self, now: u64) -> Clock {
        Clock(now << NOW_AT | STOPPED << STATE_AT | NONSEQ)
    }

    /// After the fetches of the instructions begun and the next.
    #[inline(always)]
    pub fn row(&self, from: Clock) -> Clock {
        Clock(from.0 + self.rows[(from.0 & PLACE) as usize] as u64)
    }

    /// `more` cycles on from a `row`, in which the CPU leaves the cartridge alone; `seq` is
    /// `NONSEQ` where the next fetch doesn't follow on.
    #[inline(always)]
    pub fn later(&self, from: Clock, more: u64, seq: u64) -> Clock {
        if seq == NONSEQ
            && let Some(adds) = self.soon.get(more as usize)
        {
            return Clock(from.0 + adds);
        }
        if more <= LITTLE {
            return Clock(from.0 + more * self.cycle + seq);
        }
        let state = from.state().saturating_sub(more).max(self.least);
        Clock((from.0 & !PLACE) + (more << NOW_AT) + (state << STATE_AT) + seq)
    }

    /// After the `row` from `from` and a data access to the cartridge that takes `cycles`, which
    /// stops the buffer.
    #[inline(always)]
    pub fn data(&self, from: Clock, cycles: u64) -> Clock {
        Clock(from.0 + self.stops[(from.0 & PLACE) as usize] as u64 + (cycles << NOW_AT))
    }

    /// After a `row` and the two fetches of a branch to somewhere the buffer hasn't read, `to`
    /// from the cartridge's start.
    #[inline(always)]
    pub fn refill(&self, from: Clock, to: u32) -> Clock {
        let apart = !self.buffered && (to + 2) & 0x1_FFFF == 0;
        Clock((from.0 & !PLACE) + if apart { self.refill_apart } else { self.refill })
    }

    /// `refill` to where a block of 128 KiB doesn't start with the second fetch.
    #[inline(always)]
    pub fn refill_near(&self, from: Clock) -> Clock {
        Clock((from.0 & !PLACE) + self.refill)
    }

    /// The most time `run` instructions that only work on registers take, and a fetch.
    #[inline(always)]
    pub fn longest(&self, run: u8) -> u64 {
        self.n + run as u64 * self.s
    }

    /// When the read under way ends, if the buffer isn't stopped.
    #[inline(always)]
    pub fn base(&self, clock: Clock) -> Option<u64> {
        let state = clock.state();
        (state != STOPPED)
            .then(|| (clock.now() + state.max(self.least)).saturating_sub(LEVEL))
    }
}

impl Clock {
    /// Before anything that starts at `now` or later.
    pub fn before(now: u64) -> Self {
        Self(now.min(END) << NOW_AT)
    }

    #[inline(always)]
    pub fn now(self) -> u64 {
        self.0 >> NOW_AT
    }

    /// Whether it is there yet, with one from `before`.
    #[inline(always)]
    pub fn reaches(self, before: Clock) -> bool {
        self.0 >= before.0
    }

    #[inline(always)]
    fn state(self) -> u64 {
        self.0 >> STATE_AT & 127
    }

    pub fn follows(self) -> bool {
        self.0 & NONSEQ == 0
    }

    /// How many instructions have begun.
    pub fn begun(self) -> u32 {
        (self.0 % COUNTS as u64) as u32
    }

    /// With `count` more of them.
    #[inline(always)]
    pub fn begin(self, count: u64) -> Self {
        Self(self.0 + count)
    }

    /// With one fewer.
    pub fn back(self) -> Self {
        Self(self.0 - 1)
    }

    /// The same after `cycles` in which nothing at all goes on.
    #[inline(always)]
    pub fn wait(self, cycles: u64) -> Self {
        Self(self.0 + (cycles << NOW_AT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefetch::Prefetch;

    /// Every row from every state goes as the buffer itself has it.
    #[test]
    fn the_table_goes_as_the_buffer_does() {
        let now = 1000u64;
        for s in [2u32, 3, 5, 9] {
            let mut times = Times::new();
            times.set(4, s as u8, true);
            let span = -(s as i64) - 1..=9 * s as i64;
            let running = span.map(|behind| Some((now as i64 - behind) as u64));
            for base in running.chain([None]) {
                for count in 1..=COUNTS {
                    for follows in [false, true] {
                        row_as_the_buffer(&times, now, base, follows, count);
                    }
                }
            }
        }
    }

    fn row_as_the_buffer(
        times: &Times,
        now: u64,
        base: Option<u64>,
        follows: bool,
        count: usize,
    ) {
        let (mut addr, mut at) = (0x100, now);
        let mut buffer = Prefetch::default();
        buffer.restart(addr, times.s as u32, 0);
        buffer.put(addr, base);
        for i in 0..count {
            at = buffer.fetch(addr, false, at).unwrap_or_else(|| {
                let end = at + if follows || i > 0 { times.s } else { times.n };
                buffer.restart(addr + 2, times.s as u32, end);
                end
            });
            addr += 2;
        }
        let from = times.clock(now, base, follows).unwrap().begin(count as u64 - 1);
        let row = times.row(from);
        assert_eq!(row.now(), at);
        for more in [0, 1, 2, 7, 36, 37, 40, 90] {
            let later = times.later(row, more, NONSEQ);
            let mut put = buffer;
            put.put(addr, times.base(later));
            assert_eq!(put.relative(later.now()), buffer.relative(at + more));
        }
        assert_eq!(times.data(from, 5).now(), at + 5 + buffer.stop(at) as u64);
    }
}
