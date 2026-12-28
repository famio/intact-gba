// A little game logic, then a busy wait on VCOUNT for the next frame, as many games wait.
#include "common.h"
#include "cpu_kernel.h"
EWRAM_DATA static Actor actors[ACTORS];
EWRAM_DATA static u8 table[256];
volatile u32 out;
int main(void) {
  WAITCNT = 0x4317;
  random_tiles(1, 0, 256);
  random_map(2, 28, 1, 256);
  random_palette(3, 0, 256);
  BGCNT(0) = 28 << 8;
  DISPCNT = 0x0100;
  init_actors(actors, table, 1);
  for (u32 f = 0;; f++) {
    for (u32 i = 0; i < ACTORS; i++) out += actors[i].x += actors[i].dx;
    while (VCOUNT >= 160) {}
    while (VCOUNT < 160) {}
    BGHOFS(0) = (u16)f;
  }
}
