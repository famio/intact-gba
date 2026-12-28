//! Transfers' units moved many at once where each takes as long as the last and nothing else
//! happens meanwhile: between the work RAMs, or from there or the cartridge to the picture's
//! memories, until the next event.

use super::{EWRAM_16, EWRAM_32, EWRAM_SIZE, IWRAM_SIZE, System, Walk};
use crate::ppu::{HBLANK_CYCLE, Ppu};

/// The most bytes moved in one go, which few transfers have the time for before an event.
pub const PART: usize = 0x800;

impl System {
    /// Moves as many of a transfer's next `units` as can go at once, with the clock and all else
    /// as moving each would have left them, and returns how many. The first of the transfer has
    /// gone. Other transfers that wait do so until this one is over.
    #[inline(never)]
    pub(super) fn move_at_once<const WORD: bool, const CART: bool>(
        &mut self,
        walk: &mut Walk,
        units: u32,
    ) -> u32 {
        let size = if WORD { 4 } else { 2 };
        let (from, to) = (walk.source, walk.destination);
        let fill = walk.source_step == 0;
        if walk.destination_step != size
            || walk.source_step != size && !fill
            || (from | to) & (size - 1) != 0
            || self.now >= self.next
        {
            return 0;
        }
        let ewram = if WORD { EWRAM_32 } else { EWRAM_16 };
        let mut most = (units * size).min(PART as u32) as usize;
        let (source, read) = match from >> 24 {
            0x2 => (from as usize & (EWRAM_SIZE - 1), ewram),
            0x3 => (from as usize & (IWRAM_SIZE - 1), 1),
            // Where the cartridge's own count has got to, short of a new block of 128 KiB.
            0x8..=0xC
                if CART
                    && !fill
                    && walk.cart_at == Some(from.wrapping_sub(size))
                    && !walk.at_block_end
                    && from & 0x1_FFFF != 0 =>
            {
                most = most.min(0x2_0000 - (from as usize & 0x1_FFFF));
                most = self.cart.plain(from, most).len();
                let waits = self.waits[(from >> 24) as usize];
                (0, if WORD { waits.s32 } else { waits.s16 } as u64)
            }
            _ => return 0,
        };
        let region = to >> 24;
        let mut waits = false;
        let (destination, write) = match region {
            0x2 => (to as usize & (EWRAM_SIZE - 1), ewram),
            0x3 => (to as usize & (IWRAM_SIZE - 1), 1),
            0x5..=0x7 => {
                let at = match region {
                    // Past the end are the objects' again, or nothing.
                    0x6 if to & 0x1_FFFF >= 0x1_8000 => return 0,
                    0x6 => Ppu::vram_offset(to),
                    _ => to as usize & 0x3FF,
                };
                let Some((left, may_wait)) = self.ppu.run_of_writes(region, at) else {
                    return 0;
                };
                most = most.min(left);
                waits = may_wait;
                let w = self.waits[region as usize];
                (at, if WORD { w.s32 } else { w.s16 } as u64)
            }
            _ => return 0,
        };
        // Up to where either starts over.
        if from >> 24 == 2 && !fill {
            most = most.min(EWRAM_SIZE - source);
        } else if from >> 24 == 3 && !fill {
            most = most.min(IWRAM_SIZE - source);
        }
        match region {
            2 => most = most.min(EWRAM_SIZE - destination),
            3 => most = most.min(IWRAM_SIZE - destination),
            _ => {}
        }
        // As many as end before the next event.
        let mut count = most as u64 / size as u64;
        let mut end = self.now;
        if waits {
            if self.wired.is_some() {
                return 0;
            }
            let start = self.ppu.line_start;
            let most = std::mem::take(&mut count);
            // One that starts as far into the 32 cycles over which the waits go as another did
            // goes on as that did, up to H-blank, which is an event.
            let mut before: [Option<(u64, u64)>; 32] = [None; 32];
            while count < most {
                if self.ppu.waits_repeat(end - start)
                    && let Some((count_then, end_then)) =
                        before[(end - start) as usize % 32].replace((count, end))
                {
                    let (units, cycles) = (count - count_then, end - end_then);
                    let left = self.next.min(start + HBLANK_CYCLE) - 1 - end;
                    let times = (left / cycles).min((most - count) / units);
                    // Those that end where the last does don't start another.
                    let times = times.saturating_sub(1);
                    end += times * cycles;
                    count += times * units;
                    before = [None; 32];
                    if times > 0 {
                        continue;
                    }
                }
                let mut at = end + read;
                at += if WORD {
                    self.ppu.background_word_stall(at - start)
                } else {
                    self.ppu.background_stall(at - start)
                };
                at += write;
                if at >= self.next {
                    break;
                }
                end = at;
                count += 1;
            }
        } else {
            count = count.min((self.next - 1 - self.now) / (read + write));
            end += count * (read + write);
        }
        if count == 0 {
            return 0;
        }
        let len = count as usize * size as usize;
        if region == 3 {
            for line in (destination & !63..destination + len).step_by(64) {
                self.over_code(line);
            }
        }
        let last = len - size as usize;
        let same = from >> 24 == region;
        let again = !fill && same && (source + 1..source + len).contains(&destination);
        if fill || again {
            // Made up apart first.
            let memory = match from >> 24 {
                0x2 => &self.ewram[source..],
                _ => &self.iwram[source..],
            };
            let part = &mut self.moving[..len];
            if again {
                // It reads again what it wrote.
                let apart = destination - source;
                part[..apart].copy_from_slice(&memory[..apart]);
                for at in apart..len {
                    part[at] = part[at - apart];
                }
            } else {
                let unit = open_bus(memory, size);
                let (words, half) = part.as_chunks_mut::<4>();
                words.fill(unit.to_le_bytes());
                half.copy_from_slice(&unit.to_le_bytes()[..half.len()]);
            }
            match region {
                0x2 => self.ewram[destination..][..len].copy_from_slice(part),
                0x3 => self.iwram[destination..][..len].copy_from_slice(part),
                _ if self.ppu.write_run(region, destination, part) => {}
                _ => return 0,
            }
            self.open_bus = open_bus(&part[last..], size);
        } else if same {
            let memory = match region {
                0x2 => &mut self.ewram[..],
                _ => &mut self.iwram[..],
            };
            memory.copy_within(source..source + len, destination);
            self.open_bus = open_bus(&memory[destination + last..], size);
        } else {
            let (ewram, iwram, cart) = (&mut self.ewram, &mut self.iwram, &self.cart);
            // Takes them from one of the others.
            let taken: &[u8];
            match region {
                0x2 => {
                    taken = if from >> 24 == 3 { &iwram[source..][..len] } else { cart.plain(from, len) };
                    ewram[destination..][..len].copy_from_slice(taken);
                }
                0x3 => {
                    taken = if from >> 24 == 2 { &ewram[source..][..len] } else { cart.plain(from, len) };
                    iwram[destination..][..len].copy_from_slice(taken);
                }
                _ => {
                    taken = match from >> 24 {
                        0x2 => &ewram[source..][..len],
                        0x3 => &iwram[source..][..len],
                        _ => cart.plain(from, len),
                    };
                    if !self.ppu.write_run(region, destination, taken) {
                        return 0;
                    }
                }
            }
            self.open_bus = open_bus(&taken[last..], size);
        }
        self.floated = false;
        self.touches = self.touches.wrapping_add(count as u32);
        self.now = end;
        walk.destination = to.wrapping_add(len as u32);
        if !fill {
            walk.source = from.wrapping_add(len as u32);
        }
        if CART && walk.cart_at.is_some() && from >> 24 >= 8 {
            walk.cart_at = Some(walk.source.wrapping_sub(size));
            walk.at_block_end = walk.source & 0x1_FFFF == 0;
        }
        count as u32
    }
}

/// What the bus is left with by a unit of `size` bytes, the first of `memory`.
fn open_bus(memory: &[u8], size: u32) -> u32 {
    match memory.first_chunk() {
        Some(word) if size == 4 => u32::from_le_bytes(*word),
        _ => memory.first_chunk().map_or(0, |half| u16::from_le_bytes(*half)) as u32 * 0x1_0001,
    }
}
