// Sound as games make it: both Direct Sound FIFOs fed by timer 0 and DMA 1 and 2 at 18157 Hz
// from buffers the CPU mixes each frame, and all four PSG channels playing.
#include "common.h"
#define RATE_TICKS 924
#define SAMPLES 304
static s8 buffers[2][2][SAMPLES] __attribute__((aligned(4)));
static u32 frame;
IWRAM_CODE static void on_irq(u16 flags) {
  if (flags & IRQ_VBLANK) {
    u32 half = frame & 1;
    DMACNT_H(1) = 0;
    DMACNT_H(2) = 0;
    DMASAD(1) = (u32)buffers[half][0];
    DMASAD(2) = (u32)buffers[half][1];
    DMACNT_H(1) = 0xB640;
    DMACNT_H(2) = 0xB640;
  }
}
int main(void) {
  irq_init(IRQ_VBLANK, on_irq);
  SOUNDCNT_X = 0x80;
  SOUNDCNT_L = 0xFF77;
  SOUNDCNT_H = 0x9A0E | 1 << 11 | 1 << 15;
  DMADAD(1) = FIFO_A;
  DMADAD(2) = FIFO_B;
  TMCNT_L(0) = (u16)(0x10000 - RATE_TICKS);
  TMCNT_H(0) = 0x80;
  SOUND1CNT_L = 0x0027; SOUND1CNT_H = 0xF780; SOUND1CNT_X = 0x8400;
  SOUND2CNT_L = 0xF7C0; SOUND2CNT_H = 0x8500;
  for (u32 i = 0; i < 4; i++) WAVE_RAM[i] = 0x01234567u * (i + 1);
  SOUND3CNT_L = 0x80; SOUND3CNT_H = 0x2000; SOUND3CNT_X = 0x8600;
  SOUND4CNT_L = 0xF700; SOUND4CNT_H = 0x8023;
  random_map(2, 28, 1, 64);
  BGCNT(0) = 28 << 8;
  DISPCNT = 0x0100;
  u32 phase = 0;
  for (;;) {
    s8 *a = buffers[(frame + 1) & 1][0], *b = buffers[(frame + 1) & 1][1];
    for (u32 i = 0; i < SAMPLES; i++) {
      phase += 0x3A0;
      a[i] = (s8)(phase >> 8);
      b[i] = (s8)((phase >> 7) ^ (phase >> 12));
    }
    if ((frame & 15) == 0) SOUND1CNT_X = (u16)(0x8400 + (frame & 0x1F0));
    if ((frame & 31) == 0) SOUND4CNT_H = (u16)(0x8020 | (frame >> 5 & 7));
    vsync();
    frame++;
  }
}
