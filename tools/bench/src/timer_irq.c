// A timer interrupt about every 1024 cycles while the CPU halts between frames.
#include "common.h"
static volatile u32 ticks;
IWRAM_CODE static void on_irq(u16 flags) {
  if (flags & IRQ_TIMER(2)) ticks++;
}
int main(void) {
  irq_init(IRQ_VBLANK | IRQ_TIMER(2), on_irq);
  TMCNT_L(2) = (u16)(0x10000 - 1024);
  TMCNT_H(2) = 0xC0;
  random_tiles(1, 0, 256);
  random_map(2, 28, 1, 256);
  random_palette(3, 0, 256);
  BGCNT(0) = 28 << 8;
  DISPCNT = 0x0100;
  for (;;) {
    vsync();
    BGHOFS(0) = (u16)ticks;
  }
}
