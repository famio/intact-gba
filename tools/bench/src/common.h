#pragma once
#include "gba.h"

// Random 4bpp tiles in a char block, a random map in a screen block and a random palette.
static inline void random_tiles(u32 seed, u32 charblock, u32 tiles) {
  volatile u32 *t = VRAM32 + charblock * 0x1000;
  for (u32 i = 0; i < tiles * 8; i++) t[i] = rng(&seed);
}

static inline void random_map(u32 seed, u32 screenblock, u32 blocks, u16 tiles) {
  volatile u16 *m = VRAM + screenblock * 0x400;
  for (u32 i = 0; i < blocks * 0x400; i++) {
    u32 r = rng(&seed) >> 8;
    m[i] = (u16)((r % tiles) | (r & 0xC00) | ((r >> 12 & 15) << 12));
  }
}

static inline void random_palette(u32 seed, u32 first, u32 count) {
  for (u32 i = 0; i < count; i++) PALETTE[first + i] = (u16)(rng(&seed) >> 17);
}
