// ARM code and data in IWRAM, as games keep their hottest loops.
#include "gba.h"
#include "cpu_kernel.h"
static Actor actors[ACTORS];
static u8 table[256];
KERNEL(work, IWRAM_CODE, actors, table)
volatile u32 out;
int main(void) {
  WAITCNT = 0x4317;
  DISPCNT = 0;
  init_actors(actors, table, 1);
  u32 seed = 7;
  for (;;) out = work(seed++);
}
