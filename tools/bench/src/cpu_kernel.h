// Game-like integer work: table walks, structure updates, calls and branches.
typedef struct { s32 x, y, dx, dy; u16 hp, state; } Actor;

#define ACTORS 64
#define KERNEL(name, attrs, actors, table)                                         \
  attrs u32 name(u32 seed) {                                                      \
    u32 sum = 0;                                                                  \
    for (u32 round = 0; round < 64; round++) {                                    \
      for (u32 i = 0; i < ACTORS; i++) {                                          \
        Actor *a = &actors[i];                                                    \
        a->x += a->dx;                                                            \
        a->y += a->dy;                                                            \
        if (a->x < 0 || a->x > (240 << 8)) a->dx = -a->dx;                        \
        if (a->y < 0 || a->y > (160 << 8)) a->dy = -a->dy;                        \
        switch (a->state & 3) {                                                   \
        case 0: a->hp += table[(a->x >> 8) & 255]; break;                         \
        case 1: a->hp ^= table[(a->y >> 8) & 255] << 1; break;                    \
        case 2: a->hp -= (u16)(a->x * a->dy >> 12); break;                        \
        default: a->state += a->hp >> 15; break;                                  \
        }                                                                         \
        a->state += 1;                                                            \
        sum += a->hp + (u32)a->x;                                                 \
      }                                                                           \
      seed = seed * 1664525u + 1013904223u;                                       \
      table[seed >> 24] += (u8)sum;                                               \
    }                                                                             \
    return sum;                                                                   \
  }

static inline void init_actors(Actor *actors, u8 *table, u32 seed) {
  for (u32 i = 0; i < ACTORS; i++) {
    actors[i].x = rng(&seed) % (240 << 8);
    actors[i].y = rng(&seed) % (160 << 8);
    actors[i].dx = (s32)(rng(&seed) >> 24) - 128;
    actors[i].dy = (s32)(rng(&seed) >> 24) - 128;
    actors[i].hp = (u16)rng(&seed);
    actors[i].state = (u16)rng(&seed);
  }
  for (u32 i = 0; i < 256; i++) table[i] = (u8)rng(&seed);
}
