//! What [`Gba::fine_frame`] draws from, for a host that has its GPU do it. Most hosts need none of it.

use crate::Gba;

pub use crate::ppu::FineScene;

/// What to draw `gba`'s last frame from with `scale` dots for each of the console's along both axes,
/// together with [`vram`] and [`Gba::frame`] as they are now. `None` where [`Gba::fine_frame`] gives
/// false, and also if the frame shows nothing that would be any finer than `frame` enlarged.
///
/// # Panics
///
/// As [`Gba::fine_frame`].
pub fn scene(gba: &Gba, scale: usize) -> Option<FineScene> {
    gba.system.ppu.fine_scene(scale)
}

/// The video memory's 96 KiB: the backgrounds' tiles and maps or bitmaps, and from 0x10000 on
/// (0x14000 in the bitmap modes) the objects' tiles.
pub fn vram(gba: &Gba) -> &[u8] {
    &gba.system.ppu.vram[..]
}
