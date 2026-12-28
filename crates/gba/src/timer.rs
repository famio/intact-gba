//! The four timers. A running counter is worked out from the clock when read; only the
//! overflow is scheduled.

const PRESCALE_SHIFT: [u32; 4] = [0, 6, 8, 10];
pub const ENABLE: u16 = 1 << 7;
pub const IRQ: u16 = 1 << 6;
pub const CASCADE: u16 = 1 << 2;

#[derive(Clone, Default)]
pub struct Timer {
    pub reload: u16,
    pub control: u16,
    /// The count at `base`.
    counter: u16,
    base: u64,
    /// Whether `base` is an overflow's, after which the count was 0xFFFF.
    wrapped: bool,
}

crate::state::snapshot!(Timer {
    reload: u16,
    control: u16,
    counter: u16,
    base: u64,
    wrapped: bool,
});

impl Timer {
    /// One that is off, having got to `counter`.
    pub fn stopped_at(counter: u16) -> Self {
        Self {
            counter,
            ..Self::default()
        }
    }

    fn shift(&self) -> u32 {
        PRESCALE_SHIFT[(self.control & 3) as usize]
    }

    /// The time from one overflow to the next, if it counts the clock.
    pub fn period(&self) -> u64 {
        (0x1_0000 - self.reload as u64) << self.shift()
    }

    /// Counts the clock rather than the timer below it.
    pub fn free(&self, index: usize) -> bool {
        self.control & ENABLE != 0 && (index == 0 || self.control & CASCADE == 0)
    }

    pub fn counter(&self, index: usize, now: u64) -> u16 {
        if self.free(index) {
            let shift = self.shift();
            let ticks = (now.max(self.base) >> shift) - (self.base >> shift);
            self.counter.wrapping_add(ticks as u16)
        } else {
            self.counter
        }
    }

    /// The count as the CPU reads it at `now`, which lags the counter by a cycle.
    pub fn read(&self, index: usize, now: u64) -> u16 {
        let then = now.saturating_sub(1);
        if self.free(index) && then < self.base {
            if self.wrapped { 0xFFFF } else { self.counter }
        } else {
            self.counter(index, then)
        }
    }

    /// When it next overflows, if it counts the clock.
    pub fn overflow_at(&self, index: usize) -> Option<u64> {
        self.free(index).then(|| {
            let shift = self.shift();
            ((self.base >> shift) + 0x1_0000 - self.counter as u64) << shift
        })
    }

    /// Takes `value`; a timer it starts counts from the cycle after `now`.
    pub fn set_control(&mut self, index: usize, value: u16, now: u64) {
        self.counter = self.counter(index, now);
        self.base = now;
        self.wrapped = false;
        if self.control & ENABLE == 0 && value & ENABLE != 0 {
            self.counter = self.reload;
            self.base = now + 1;
        }
        self.control = value & 0xC7;
    }

    /// Restarts from the reload value at `at`, after an overflow.
    pub fn restart(&mut self, at: u64) {
        self.counter = self.reload;
        self.base = at;
        self.wrapped = true;
    }

    /// Counts one overflow of the timer below; true when this one overflows too.
    pub fn cascade(&mut self) -> bool {
        let (counter, overflowed) = self.counter.overflowing_add(1);
        self.counter = if overflowed { self.reload } else { counter };
        overflowed
    }
}
