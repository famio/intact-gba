// Mode 0, four scrolling 4bpp text backgrounds; the CPU halts for VBlank each frame.
#include "common.h"
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  random_tiles(1, 0, 512);
  random_map(2, 24, 8, 512);
  random_palette(3, 0, 256);
  for (u32 bg = 0; bg < 4; bg++) BGCNT(bg) = (u16)(bg | (24 + bg * 2) << 8 | 1 << 14);
  DISPCNT = 0x0F00;
  for (u32 f = 0;; f++) {
    vsync();
    for (u32 bg = 0; bg < 4; bg++) {
      BGHOFS(bg) = (u16)(f * (bg + 1));
      BGVOFS(bg) = (u16)(f * (3 - bg));
    }
  }
}
