//! When the memories the picture is drawn from last changed, to know what drawn from them before
//! still holds.

use std::ops::Range;

/// VRAM is told apart in blocks of 2 KiB, as large as a map.
const BLOCK: usize = 0x800;
/// Those that tiled backgrounds are in.
const TILED: usize = 0x1_0000 / BLOCK;

/// All in changes counted since the start, so that whatever hasn't changed has the same number.
#[derive(Clone)]
pub struct Changes {
    count: u64,
    /// The last one to each block of VRAM, which has 48.
    blocks: [u64; 64],
    palette: u64,
    oam: u64,
    /// For each background the last one it was asked for, with the count then.
    asked: [(Asked, u64, u64); 4],
}

/// What of VRAM a background may show.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Nothing,
    /// A tiled one's map and tiles, by its BGxCNT.
    Text(u16),
    Affine(u16),
}

impl Changes {
    pub fn new() -> Self {
        Self {
            count: 0,
            blocks: [0; 64],
            palette: 0,
            oam: 0,
            asked: [(Asked::Nothing, 0, 0); 4],
        }
    }

    /// Notes a change to VRAM at `offset`.
    #[inline(always)]
    pub fn vram(&mut self, offset: usize) {
        self.count += 1;
        self.blocks[offset / BLOCK % 64] = self.count;
    }

    /// Notes changes anywhere in a stretch of VRAM that isn't empty.
    pub fn vram_run(&mut self, offsets: Range<usize>) {
        self.count += 1;
        self.blocks[offsets.start / BLOCK..=(offsets.end - 1) / BLOCK].fill(self.count);
    }

    pub fn palette(&mut self) {
        self.count += 1;
        self.palette = self.count;
    }

    pub fn oam(&mut self) {
        self.count += 1;
        self.oam = self.count;
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn last_to_palette(&self) -> u64 {
        self.palette
    }

    pub fn last_to_oam(&self) -> u64 {
        self.oam
    }

    /// The last change to a stretch of VRAM, or to the blocks it is in.
    pub fn last_to_vram(&self, offsets: Range<usize>) -> u64 {
        if offsets.is_empty() {
            return 0;
        }
        last(&self.blocks[offsets.start / BLOCK..=(offsets.end - 1) / BLOCK])
    }

    /// The last change to what background `bg` may show.
    #[inline(always)]
    pub fn last_to_background(&mut self, bg: usize, what: Asked) -> u64 {
        let (asked, count, found) = self.asked[bg];
        if (asked, count) == (what, self.count) {
            return found;
        }
        self.find(bg, what)
    }

    #[inline(never)]
    fn find(&mut self, bg: usize, what: Asked) -> u64 {
        let tiled = &self.blocks[..TILED];
        let (control, map, tiles) = match what {
            Asked::Nothing => return 0,
            Asked::Text(control) => {
                let tiles = if control & 0x80 != 0 { 1024 * 64 } else { 1024 * 32 };
                (control, [1, 2, 2, 4][(control >> 14) as usize], tiles)
            }
            Asked::Affine(control) => {
                let map = 0x100 << (control >> 14 << 1);
                (control, usize::div_ceil(map, BLOCK), 256 * 64)
            }
        };
        // A map past the end goes on at the start; tiles there are clear.
        let screen = (control >> 8 & 31) as usize;
        let map = (screen..screen + map).map(|block| tiled[block % TILED]).fold(0, u64::max);
        let chars = (control >> 2 & 3) as usize * (0x4000 / BLOCK);
        let found = map.max(last(&tiled[chars..(chars + tiles / BLOCK).min(TILED)]));
        self.asked[bg] = (what, self.count, found);
        found
    }
}

fn last(blocks: &[u64]) -> u64 {
    blocks.iter().fold(0, |last, &block| last.max(block))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_changes_with_its_map_and_tiles_alone() {
        // Tiles at 0x4000, 16 colours; the map, of two screens, at 0xF800 and from 0 on.
        let text = Asked::Text(1 << 2 | 31 << 8 | 1 << 14);
        // Tiles at 0x4000; a map of 16 KiB at 0xC000.
        let affine = Asked::Affine(1 << 2 | 24 << 8 | 3 << 14);
        for (what, own) in [
            (text, [0x4000..0xC000, 0xF800..0x1_0000, 0..0x800].to_vec()),
            (affine, [0x4000..0x8000, 0xC000..0x1_0000].to_vec()),
        ] {
            let mut changes = Changes::new();
            for offset in (0..0x1_8000).step_by(0x200) {
                let before = changes.last_to_background(0, what);
                changes.vram(offset);
                let changed = changes.last_to_background(0, what) != before;
                assert_eq!(changed, own.iter().any(|own| own.contains(&offset)), "{offset:x}");
                assert_eq!(changes.last_to_background(0, what), changes.clone().find(1, what));
            }
        }
    }

    #[test]
    fn a_run_changes_every_block_it_touches() {
        let mut changes = Changes::new();
        changes.vram_run(0xFFE..0x1802);
        let last = |from: usize| changes.last_to_vram(from..from + 1);
        assert_eq!([0x7FF, 0x800, 0x1000, 0x1800, 0x2000].map(last), [0, 1, 1, 1, 0]);
        changes.palette();
        changes.oam();
        assert_eq!((changes.last_to_palette(), changes.last_to_oam()), (2, 3));
    }
}
