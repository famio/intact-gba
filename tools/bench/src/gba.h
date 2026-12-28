// A tiny freestanding GBA runtime for the benchmark ROMs.
#pragma once
typedef unsigned char u8;
typedef signed char s8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef signed short s16;
typedef signed int s32;

#define REG16(a) (*(volatile u16 *)(a))
#define REG32(a) (*(volatile u32 *)(a))
#define DISPCNT REG16(0x04000000)
#define DISPSTAT REG16(0x04000004)
#define VCOUNT REG16(0x04000006)
#define BGCNT(n) REG16(0x04000008 + (n) * 2)
#define BGHOFS(n) REG16(0x04000010 + (n) * 4)
#define BGVOFS(n) REG16(0x04000012 + (n) * 4)
#define BG2PA REG16(0x04000020)
#define BG2PB REG16(0x04000022)
#define BG2PC REG16(0x04000024)
#define BG2PD REG16(0x04000026)
#define BG2X REG32(0x04000028)
#define BG2Y REG32(0x0400002C)
#define BG3PA REG16(0x04000030)
#define BG3PB REG16(0x04000032)
#define BG3PC REG16(0x04000034)
#define BG3PD REG16(0x04000036)
#define BG3X REG32(0x04000038)
#define BG3Y REG32(0x0400003C)
#define WIN0H REG16(0x04000040)
#define WIN1H REG16(0x04000042)
#define WIN0V REG16(0x04000044)
#define WIN1V REG16(0x04000046)
#define WININ REG16(0x04000048)
#define WINOUT REG16(0x0400004A)
#define MOSAIC REG16(0x0400004C)
#define BLDCNT REG16(0x04000050)
#define BLDALPHA REG16(0x04000052)
#define BLDY REG16(0x04000054)
#define SOUND1CNT_L REG16(0x04000060)
#define SOUND1CNT_H REG16(0x04000062)
#define SOUND1CNT_X REG16(0x04000064)
#define SOUND2CNT_L REG16(0x04000068)
#define SOUND2CNT_H REG16(0x0400006C)
#define SOUND3CNT_L REG16(0x04000070)
#define SOUND3CNT_H REG16(0x04000072)
#define SOUND3CNT_X REG16(0x04000074)
#define SOUND4CNT_L REG16(0x04000078)
#define SOUND4CNT_H REG16(0x0400007C)
#define SOUNDCNT_L REG16(0x04000080)
#define SOUNDCNT_H REG16(0x04000082)
#define SOUNDCNT_X REG16(0x04000084)
#define WAVE_RAM ((volatile u32 *)0x04000090)
#define FIFO_A 0x040000A0
#define FIFO_B 0x040000A4
#define DMASAD(n) REG32(0x040000B0 + (n) * 12)
#define DMADAD(n) REG32(0x040000B4 + (n) * 12)
#define DMACNT_L(n) REG16(0x040000B8 + (n) * 12)
#define DMACNT_H(n) REG16(0x040000BA + (n) * 12)
#define TMCNT_L(n) REG16(0x04000100 + (n) * 4)
#define TMCNT_H(n) REG16(0x04000102 + (n) * 4)
#define KEYINPUT REG16(0x04000130)
#define IE REG16(0x04000200)
#define IF REG16(0x04000202)
#define WAITCNT REG16(0x04000204)
#define IME REG16(0x04000208)
#define BIOS_IF REG16(0x03007FF8)
#define IRQ_HANDLER REG32(0x03007FFC)

#define PALETTE ((volatile u16 *)0x05000000)
#define VRAM ((volatile u16 *)0x06000000)
#define VRAM32 ((volatile u32 *)0x06000000)
#define OAM ((volatile u16 *)0x07000000)

#define IRQ_VBLANK 1
#define IRQ_HBLANK 2
#define IRQ_VCOUNT 4
#define IRQ_TIMER(n) (8 << (n))
#define IRQ_DMA(n) (0x100 << (n))

#define IWRAM_CODE __attribute__((section(".iwram"), target("arm"), noinline))
#define EWRAM_DATA __attribute__((section(".ewram")))

void irq_init(u16 ie, void (*callback)(u16 flags));
void vsync(void);
void dma3_copy32(const void *src, volatile void *dst, u32 words);
void dma3_fill32(u32 value, volatile void *dst, u32 words);

static inline u32 rng(u32 *state) {
  *state = *state * 1664525u + 1013904223u;
  return *state;
}

void *memcpy(void *dst, const void *src, unsigned long n);
void *memset(void *dst, int value, unsigned long n);
