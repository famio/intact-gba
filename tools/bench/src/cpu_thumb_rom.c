// Thumb code running from the cartridge with game-like wait states, data in EWRAM.
#include "gba.h"
#include "cpu_kernel.h"
EWRAM_DATA static Actor actors[ACTORS];
EWRAM_DATA static u8 table[256];
KERNEL(work, __attribute__((noinline)), actors, table)
volatile u32 out;
int main(void) {
  WAITCNT = 0x4317;
  DISPCNT = 0;
  init_actors(actors, table, 1);
  u32 seed = 7;
  for (;;) out = work(seed++);
}
