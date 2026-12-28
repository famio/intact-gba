// Raster effects: an HBlank DMA per line scrolling a background into a wave, an HBlank
// interrupt per line changing the brightness, and a VCOUNT interrupt.
#include "common.h"
static u16 wave[2][160];
static volatile u32 lines;
IWRAM_CODE static void on_irq(u16 flags) {
  if (flags & IRQ_HBLANK) {
    lines++;
    BLDY = (u16)(VCOUNT >> 3 & 15);
  }
  if (flags & IRQ_VCOUNT) BGVOFS(1) = (u16)lines;
}
int main(void) {
  DISPSTAT = 80 << 8 | 1 << 5;
  irq_init(IRQ_VBLANK | IRQ_HBLANK | IRQ_VCOUNT, on_irq);
  random_tiles(1, 0, 512);
  random_map(2, 28, 4, 512);
  random_palette(3, 0, 256);
  BGCNT(0) = 28 << 8 | 1 << 14;
  BGCNT(1) = 30 << 8 | 1 << 14 | 1;
  BLDCNT = 0x00C1;
  DISPCNT = 0x0300;
  for (u32 f = 0;; f++) {
    u16 *w = wave[f & 1];
    for (u32 y = 0; y < 160; y++) {
      u32 p = (y + f) & 31;
      w[y] = (u16)(p < 16 ? p : 32 - p);
    }
    vsync();
    DMACNT_H(0) = 0;
    DMASAD(0) = (u32)&w[1];
    DMADAD(0) = 0x04000010;
    DMACNT_L(0) = 1;
    BGHOFS(0) = w[0];
    DMACNT_H(0) = 0xA240;
  }
}
