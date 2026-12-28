// Alpha blending, brightness and two moving windows over two backgrounds and objects,
// some of them semi-transparent or forming an object window.
#include "common.h"
static u16 shadow[512];
int main(void) {
  irq_init(IRQ_VBLANK, 0);
  random_tiles(1, 0, 512);
  random_map(2, 28, 4, 512);
  random_tiles(4, 4, 512);
  random_palette(3, 0, 512);
  BGCNT(0) = 28 << 8 | 1 << 14;
  BGCNT(1) = 30 << 8 | 1 << 14 | 1;
  u32 seed = 4;
  for (u32 i = 0; i < 64; i++) {
    u16 mode = i < 24 ? 1 : i < 32 ? 2 : 0;
    shadow[i * 4] = (u16)(rng(&seed) % 160 | mode << 10 | 1 << 14);
    shadow[i * 4 + 1] = (u16)(rng(&seed) % 240 | 3 << 14);
    shadow[i * 4 + 2] = (u16)((i * 32 & 1023) | (i & 3) << 10);
  }
  for (u32 i = 64; i < 128; i++) shadow[i * 4] = 0x200;
  dma3_copy32(shadow, OAM, 256);
  WININ = 0x3F1F;
  WINOUT = 0x3B37;
  BLDCNT = 0x3E41;
  BLDALPHA = 0x0A08;
  DISPCNT = 0xF340;
  for (u32 f = 0;; f++) {
    vsync();
    u32 x = f % 160, y = f % 100;
    WIN0H = (u16)(x << 8 | (x + 80)); WIN0V = (u16)(y << 8 | (y + 60));
    WIN1H = (u16)((200 - x / 2) << 8 | (240 - x / 4)); WIN1V = (u16)(10 << 8 | 150);
    BGHOFS(0) = (u16)f; BGVOFS(1) = (u16)(f * 2);
    BLDCNT = (f & 64) ? 0x3EC1 : 0x3E41;
    BLDY = (u16)(f >> 2 & 15);
  }
}
