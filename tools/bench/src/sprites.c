// 128 objects, 32x32 4bpp, a quarter of them rotating, over one background.
#include "common.h"
static u16 shadow[512];
static s32 sin_table[64];
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  random_tiles(1, 0, 256);
  random_map(2, 31, 1, 256);
  random_tiles(4, 4, 512);
  random_palette(3, 0, 512);
  BGCNT(0) = 31 << 8 | 3;
  // A rough sine, 16.8, over a quarter turn of 64 steps.
  for (u32 i = 0; i < 64; i++) sin_table[i] = (s32)(i * 402 >> 6) - (s32)(i * i * i >> 10);
  DISPCNT = 0x1140;
  u32 seed = 5;
  s32 x[128], y[128], dx[128], dy[128];
  for (u32 i = 0; i < 128; i++) {
    x[i] = rng(&seed) % 240; y[i] = rng(&seed) % 160;
    dx[i] = (rng(&seed) >> 30) + 1; dy[i] = (rng(&seed) >> 30) + 1;
  }
  for (u32 f = 0;; f++) {
    for (u32 i = 0; i < 128; i++) {
      x[i] += dx[i]; y[i] += dy[i];
      if (x[i] >= 240) x[i] -= 272;
      if (y[i] >= 160) y[i] -= 192;
      u16 affine = i < 32 ? 0x100 : 0;
      shadow[i * 4] = (u16)((y[i] & 255) | affine);
      shadow[i * 4 + 1] = (u16)((x[i] & 511) | 2 << 14 | (affine ? (i & 31) << 9 : 0));
      shadow[i * 4 + 2] = (u16)((i * 16 & 1023) | (i & 3) << 10 | (i & 15) << 12);
    }
    for (u32 g = 0; g < 32; g++) {
      s32 s = sin_table[(f + g) & 63], c = sin_table[63 - ((f + g) & 63)];
      shadow[g * 16 + 3] = (u16)c; shadow[g * 16 + 7] = (u16)-s;
      shadow[g * 16 + 11] = (u16)s; shadow[g * 16 + 15] = (u16)c;
    }
    vsync();
    dma3_copy32(shadow, OAM, 256);
  }
}
