#include "gba.h"

static void (*irq_callback)(u16);

IWRAM_CODE static void irq_entry(void) {
  u16 flags = IF & IE;
  if (irq_callback) irq_callback(flags);
  IF = flags;
  BIOS_IF |= flags;
}

void irq_init(u16 ie, void (*callback)(u16)) {
  irq_callback = callback;
  IRQ_HANDLER = (u32)irq_entry;
  u16 stat = 0;
  if (ie & IRQ_VBLANK) stat |= 1 << 3;
  if (ie & IRQ_HBLANK) stat |= 1 << 4;
  DISPSTAT = (DISPSTAT & 0xFF00) | stat;
  IE = ie | IRQ_VBLANK;
  IME = 1;
}

void vsync(void) { __asm__ volatile("swi 0x05" ::: "r0", "r1", "r2", "r3", "memory"); }

static volatile u32 fill_word;

void dma3_copy32(const void *src, volatile void *dst, u32 words) {
  DMASAD(3) = (u32)src;
  DMADAD(3) = (u32)dst;
  DMACNT_L(3) = words;
  DMACNT_H(3) = 0x8400;
}

void dma3_fill32(u32 value, volatile void *dst, u32 words) {
  fill_word = value;
  DMASAD(3) = (u32)&fill_word;
  DMADAD(3) = (u32)dst;
  DMACNT_L(3) = words;
  DMACNT_H(3) = 0x8500;
}

void *memcpy(void *dst, const void *src, unsigned long n) {
  u8 *d = dst;
  const u8 *s = src;
  while (n--) *d++ = *s++;
  return dst;
}

void *memset(void *dst, int value, unsigned long n) {
  u8 *d = dst;
  while (n--) *d++ = (u8)value;
  return dst;
}

// The divisions the compiler calls out to; slow, but only setup code divides.
unsigned long long __aeabi_uidivmod(u32 n, u32 d) {
  u32 q = 0, bit = 1;
  while (d < n && !(d & 0x80000000u)) { d <<= 1; bit <<= 1; }
  while (bit) {
    if (n >= d) { n -= d; q |= bit; }
    d >>= 1; bit >>= 1;
  }
  return (unsigned long long)n << 32 | q;
}

u32 __aeabi_uidiv(u32 n, u32 d) { return (u32)__aeabi_uidivmod(n, d); }
