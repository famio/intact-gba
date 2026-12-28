// Mode 4 page flipping, each page redrawn by the CPU while the other shows.
#include "common.h"
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  random_palette(3, 0, 256);
  DISPCNT = 0x0404;
  u32 seed = 1;
  for (u32 f = 0;; f++) {
    volatile u32 *page = VRAM32 + ((f & 1) ? 0 : 0xA000 / 4);
    for (u32 row = 0; row < 160; row += 2) {
      u32 v = rng(&seed);
      for (u32 i = 0; i < 60; i++) page[row * 60 + i] = v + i * 0x01010101;
    }
    vsync();
    DISPCNT = (u16)(0x0404 | (f & 1) << 4);
  }
}
