// Mode 2, two rotating and zooming 512x512 affine backgrounds that wrap.
#include "common.h"
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  u32 seed = 9;
  volatile u32 *tiles = VRAM32;
  for (u32 i = 0; i < 256 * 16; i++) tiles[i] = rng(&seed);
  volatile u32 *maps = VRAM32 + 0x4000;
  for (u32 i = 0; i < 0x2000; i++) maps[i] = rng(&seed);
  random_palette(3, 0, 256);
  BGCNT(2) = 3 << 14 | 1 << 13 | 16 << 8;
  BGCNT(3) = 3 << 14 | 1 << 13 | 24 << 8 | 1;
  DISPCNT = 0x0C02;
  for (s32 f = 0;; f++) {
    s32 a = (f & 255) - 128, b = 256 - (f & 127);
    vsync();
    BG2PA = (u16)b; BG2PB = (u16)a; BG2PC = (u16)-a; BG2PD = (u16)b;
    BG2X = (u32)(f << 8); BG2Y = (u32)(f << 7);
    BG3PA = (u16)(b + 64); BG3PB = (u16)-a; BG3PC = (u16)a; BG3PD = (u16)(b + 64);
    BG3X = (u32)(-f << 8); BG3Y = (u32)(f << 9);
  }
}
