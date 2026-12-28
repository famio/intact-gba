//! Stores to the palette, VRAM and OAM without the bus's other business, for the quick way.

use super::super::*;
use super::Registers;

impl System {
    /// Stores a halfword or a word to one of the picture's memories, the fetch before which ended
    /// at `now`, and gives the time it ends. `None`, with nothing done, where that takes more: in
    /// other places, or where an event comes due first or it doesn't end before `limit`.
    #[inline(always)]
    pub(super) fn picture_store<const SIZE: u32>(
        &mut self,
        addr: u32,
        value: u32,
        now: u64,
        limit: u64,
    ) -> Option<u64> {
        let region = addr >> 24;
        if !(5..=7).contains(&region) || SIZE == 1 || self.wired.is_some() || now >= self.next {
            return None;
        }
        if region == 6 && self.ppu.vram_hole(addr) {
            return None;
        }
        let waits = self.waits[region as usize];
        let mut end = now + if SIZE == 4 { waits.n32 } else { waits.n16 } as u64;
        if self.ppu.fetching() {
            end += self.picture_stall(addr, now, SIZE == 4 && region != 7);
        }
        if end >= self.next.min(limit) {
            return None;
        }
        match (region, SIZE) {
            (6, 4) => self.ppu.write_vram32(Ppu::vram_offset(addr), value, end),
            (6, _) => self.ppu.write_vram16(Ppu::vram_offset(addr), value as u16, end),
            _ => {
                for half in 0..SIZE / 2 {
                    let at = (addr & !(SIZE - 1)) as usize + half as usize * 2;
                    let value = (value >> (half * 16)) as u16;
                    if region == 5 {
                        self.ppu.write_palette(at, value, end);
                    } else {
                        self.ppu.write_oam(at, value, end);
                    }
                }
            }
        }
        Some(end)
    }

    /// `picture_store` to the backgrounds' VRAM where nothing of the picture is to be drawn first;
    /// how long it takes.
    #[inline(always)]
    pub(super) fn background_store<const SIZE: u32>(
        &mut self,
        addr: u32,
        value: u32,
        now: u64,
        limit: u64,
    ) -> Option<u64> {
        let offset = addr as usize & 0x1_FFFF;
        if offset >= 0x1_0000 && !self.ppu.background_vram(offset) || self.wired.is_some() {
            return None;
        }
        let waited =
            self.ppu.known_background_stall::<SIZE>(now.wrapping_sub(self.ppu.line_start))?;
        let taken = waited + if SIZE == 4 { 2 } else { 1 };
        let done = now + taken < self.next.min(limit)
            && if SIZE == 4 {
                self.ppu.write_unseen::<4>(offset, value)
            } else {
                self.ppu.write_unseen::<2>(offset, value)
            };
        done.then_some(taken)
    }

    /// How long an access starting at `now` waits, of a halfword or of `two`.
    #[inline(always)]
    fn picture_stall(&mut self, addr: u32, now: u64, two: bool) -> u64 {
        if two && addr >> 24 == 6 && self.ppu.background_vram(Ppu::vram_offset(addr)) {
            return self.ppu.background_word_stall(now - self.ppu.line_start);
        }
        let mut waited = self.ppu.stall(addr, now);
        if two {
            waited += self.ppu.stall(addr, now + waited + 1);
        }
        waited
    }

    /// When each of `count` words stored to VRAM from `addr` on would end, the fetch before them
    /// having ended at `now`; `None` as `picture_store` has it.
    #[inline(never)]
    pub(super) fn vram_store_times(
        &mut self,
        addr: u32,
        count: u32,
        now: u64,
        limit: u64,
    ) -> Option<[u64; 16]> {
        let last = addr.wrapping_add((count - 1) * 4);
        if addr >> 24 != 6
            || last >> 24 != 6
            || self.wired.is_some()
            || self.ppu.vram_hole(addr)
            || self.ppu.vram_hole(last)
        {
            return None;
        }
        let write = self.waits[6].n32 as u64;
        let fetching = self.ppu.fetching();
        let (mut times, mut end) = ([0; 16], now);
        for (i, time) in times[..count as usize].iter_mut().enumerate() {
            // None goes on into the next line, whose waits are others.
            if end >= self.next {
                return None;
            }
            if fetching {
                end += self.picture_stall(addr + i as u32 * 4, end, true);
            }
            end += write;
            *time = end;
        }
        if end >= self.next.min(limit) {
            return None;
        }
        Some(times)
    }

    /// Stores the registers in `list` to VRAM from `addr` on, ending at `times`; `back` is the
    /// register that moves on once the first is stored, and where to.
    pub(super) fn store_to_vram(
        &mut self,
        r: &mut Registers,
        addr: u32,
        mut list: u32,
        times: &[u64; 16],
        back: Option<(usize, u32)>,
    ) {
        for (i, time) in (0..).zip(times) {
            if list == 0 {
                break;
            }
            let value = r[list.trailing_zeros() as u8 as usize];
            self.ppu.write_vram32(Ppu::vram_offset(addr + i * 4), value, *time);
            if let Some((base, moved)) = back {
                r[base as u8 as usize] = moved;
            }
            list &= list - 1;
        }
    }

    /// Both at once, and when the last ends: here, so that the times are off the stack before the
    /// next instruction.
    #[inline(never)]
    pub(super) fn stm_to_vram(
        &mut self,
        r: &mut Registers,
        [addr, count, list]: [u32; 3],
        now: u64,
        limit: u64,
        back: Option<(usize, u32)>,
    ) -> Option<u64> {
        let times = self.vram_store_times(addr, count, now, limit)?;
        self.store_to_vram(r, addr, list, &times, back);
        Some(times[count as usize - 1])
    }
}
