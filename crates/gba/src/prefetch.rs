//! The cartridge's prefetch buffer: while the CPU leaves the cartridge's bus alone, it reads
//! on from the last opcode fetched there, up to eight halfwords ahead. Its progress is worked
//! out from the clock whenever the CPU next goes to the cartridge.

const SIZE: u64 = 8;
/// `oldest` while it is stopped; opcode fetches are never at odd addresses.
const STOPPED: u32 = 1;

/// Halfword `j` on from `oldest` is (or was) read by `base + j * wait`, which also holds once
/// the buffer has filled up and stalled: the reads after that are only ever looked at from the
/// time of a take, and a take puts `base` where the stalled read restarts.
#[derive(Clone, Copy)]
pub struct Prefetch {
    /// The oldest halfword not yet taken, or `STOPPED`.
    oldest: u32,
    base: u64,
    wait: u64,
    /// Worked out from `wait`: how far behind the clock a take finds the read in flight at
    /// the latest, `(SIZE - 2) * wait`; and a bit for each multiple of `wait` up to the full
    /// buffer's, `(SIZE - 1) * wait`, 0 included, as far as bit 63.
    lag: u64,
    multiples: u64,
}

impl Default for Prefetch {
    fn default() -> Self {
        Self {
            oldest: STOPPED,
            base: 0,
            wait: 0,
            lag: 0,
            multiples: 1,
        }
    }
}

crate::state::snapshot!(Prefetch {
    oldest: u32,
    base: u64,
    wait: u64,
} skip { lag, multiples });

impl Prefetch {
    fn running(&self) -> bool {
        self.oldest != STOPPED
    }

    /// Whether it is stopped, or reads on from `addr` with `wait` cycles a halfword: `Some` of
    /// whether it is running, and its clock.
    #[inline(always)]
    pub fn ready(&self, addr: u32, wait: u64) -> Option<(bool, u64)> {
        let ahead = self.oldest == addr;
        (self.wait == wait && (ahead || !self.running())).then_some((ahead, self.base))
    }

    /// Its clock, if it reads on from `addr`.
    #[inline(always)]
    pub fn at(&self, addr: u32) -> Option<u64> {
        (self.oldest == addr).then_some(self.base)
    }

    /// Takes it to where `at` would give `base` for `addr`.
    #[inline(always)]
    pub fn put(&mut self, addr: u32, base: Option<u64>) {
        self.oldest = STOPPED;
        if let Some(base) = base {
            (self.oldest, self.base) = (addr, base);
        }
    }

    fn full(&self, now: u64) -> bool {
        self.base + (SIZE - 1) * self.wait <= now
    }

    /// Holds up the read in flight, as the start of a transfer does.
    pub fn delay(&mut self, cycles: u64, now: u64) {
        // The halfwords read already move too, but they stay read: the transfer outlasts the
        // delay.
        if self.running() && !self.full(now) {
            self.base += cycles;
        }
    }

    /// Everything it holds, its clock taken from `now`, so that two buffers in the same state at
    /// different times compare equal.
    pub fn relative(&self, now: u64) -> (u32, u64, u64) {
        if !self.running() {
            return (STOPPED, 0, 0);
        }
        // A full buffer is the same however long ago it filled.
        let since_full = now.saturating_sub((SIZE - 1) * self.wait);
        (
            self.oldest,
            self.base.max(since_full).wrapping_sub(now),
            self.wait,
        )
    }

    /// Puts what its clock may be in more than one way in one: nothing while it is stopped, and
    /// no longer ago than it filled up.
    pub fn settle(&mut self, now: u64) {
        let full = now.saturating_sub((SIZE - 1) * self.wait);
        self.base = if self.running() { self.base.max(full) } else { 0 };
    }

    /// Moves it on by `cycles` in which it was in the same state throughout.
    pub fn shift(&mut self, cycles: u64) {
        if self.running() {
            self.base += cycles;
        }
    }

    /// Works out again what a state leaves out, once one is loaded.
    pub fn loaded(&mut self) {
        self.set_wait(self.wait);
    }

    fn set_wait(&mut self, wait: u64) {
        self.wait = wait;
        self.lag = (SIZE - 2) * wait;
        self.multiples = 1;
        if wait > 0 {
            let mut k = wait;
            while k <= (SIZE - 1) * wait && k < 64 {
                self.multiples |= 1 << k;
                k += wait;
            }
        }
    }

    pub fn sane(&self, now: u64) -> bool {
        !self.running() || (self.wait > 0 && self.base <= now + 2 * self.wait + 1)
    }

    /// When an opcode fetch at `now` through the buffer ends, which hands over a whole ARM word
    /// in one cycle; `None` when the CPU has to read the cartridge itself.
    #[inline(always)]
    pub fn fetch(&mut self, addr: u32, word: bool, now: u64) -> Option<u64> {
        if addr != self.oldest {
            return None;
        }
        // A take from a full buffer restarts the stalled read; signed, as the clock may not yet
        // be `lag` on from 0.
        let floor = now as i64 - self.lag as i64;
        let first = ((self.base + self.wait) as i64).max(floor) as u64;
        let (last, base) = if word {
            (first, ((first + self.wait) as i64).max(floor) as u64)
        } else {
            (self.base, first)
        };
        self.base = base;
        self.oldest = addr.wrapping_add(if word { 4 } else { 2 });
        // What is read already takes a cycle; what is not, until it is.
        Some(last.max(now + 1))
    }

    /// Starts reading on at `next` once a fetch from the cartridge ends at `at`, `wait`
    /// cycles a halfword.
    pub fn restart(&mut self, next: u32, wait: u32, at: u64) {
        self.oldest = next;
        if self.wait != wait as u64 {
            self.set_wait(wait as u64);
        }
        self.base = at + wait as u64;
    }

    /// Stops it, as a data access to the cartridge at `now` does; a halfword a cycle from
    /// being read is finished first, and the cycles that takes are returned.
    pub fn stop(&mut self, now: u64) -> u32 {
        if !self.running() {
            return 0;
        }
        self.oldest = STOPPED;
        // Whether some halfword `j` below the full buffer's has base + j * wait == now + 1.
        let left = (now + 1) as i64 - self.base as i64;
        let late = if (0..64).contains(&left) {
            self.multiples >> left & 1 != 0
        } else {
            left > 0
                && left as u64 <= (SIZE - 1) * self.wait
                && (left as u64).is_multiple_of(self.wait)
        };
        late as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(wait: u32) -> Prefetch {
        let mut prefetch = Prefetch::default();
        prefetch.restart(0x0800_0002, wait, 0);
        prefetch
    }

    #[test]
    fn buffered_halfwords_take_a_cycle() {
        let mut prefetch = started(3);
        assert_eq!(prefetch.fetch(0x0800_0002, false, 6), Some(7));
        assert_eq!(prefetch.fetch(0x0800_0004, false, 7), Some(8));
        assert_eq!(prefetch.fetch(0x0800_0006, false, 8), Some(9));
        assert_eq!(prefetch.fetch(0x0800_0008, false, 9), Some(12));
    }

    #[test]
    fn a_buffered_word_takes_a_cycle() {
        let mut prefetch = started(2);
        assert_eq!(prefetch.fetch(0x0800_0002, true, 4), Some(5));
        assert_eq!(prefetch.fetch(0x0800_0006, true, 5), Some(8));
    }

    #[test]
    fn it_fills_up_and_reads_on_once_taken_from() {
        let mut prefetch = started(2);
        // Full by 16; the take at 100 restarts the read, done at 102.
        assert_eq!(prefetch.fetch(0x0800_0002, false, 100), Some(101));
        for at in 0x0800_0004..0x0800_0012 {
            if at % 2 == 0 {
                assert_eq!(prefetch.fetch(at, false, 101), Some(102));
            }
        }
        assert_eq!(prefetch.fetch(0x0800_0012, false, 101), Some(102));
        assert_eq!(prefetch.fetch(0x0800_0014, false, 101), Some(104));
    }

    #[test]
    fn a_branch_away_misses() {
        let mut prefetch = started(2);
        assert_eq!(prefetch.fetch(0x0800_0100, false, 10), None);
    }

    #[test]
    fn a_data_access_waits_out_a_read_a_cycle_from_done() {
        assert_eq!(started(3).stop(2), 1);
        assert_eq!(started(3).stop(1), 0);
        let mut stopped = started(3);
        stopped.stop(2);
        assert_eq!(stopped.fetch(0x0800_0002, false, 10), None);
    }
}
