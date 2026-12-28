// Bulk transfers every frame: 32-bit EWRAM to EWRAM, 16-bit ROM to VRAM, and fills.
#include "common.h"
EWRAM_DATA static u32 from[0x2000];
EWRAM_DATA static u32 to[0x2000];
static const u32 rom_tiles[0x1000] = {1, 2, 3};
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  random_palette(3, 0, 256);
  random_map(2, 28, 1, 256);
  BGCNT(0) = 28 << 8;
  DISPCNT = 0x0100;
  for (u32 f = 0;; f++) {
    vsync();
    for (u32 n = 0; n < 4; n++) dma3_copy32(from, to, 0x2000);
    DMASAD(3) = (u32)rom_tiles;
    DMADAD(3) = 0x06000000;
    DMACNT_L(3) = 0x2000;
    DMACNT_H(3) = 0x8000;
    dma3_fill32(f, from, 0x2000);
  }
}
