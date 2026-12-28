// The structures the sound driver and games share, laid out as on the console. Every
// offset is checked at the end of this file: games read and write these.

#include <stdint.h>
#include <stddef.h>

typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef int8_t s8;
typedef int16_t s16;
typedef int32_t s32;

#define FREE 0x68736D53u
#define MAX_VOICES 12
#define SIDE_BYTES 0x630  // the buffer of one speaker
#define NO_TAKERS 0x80000000u  // a player's status when it's stopped

struct player;
struct track;

struct wave {
    u8 unused[3];
    u8 flags;
    u32 rate;
    u32 loop_start;
    u32 length;
    s8 samples[];
};

// Bits of a voice's status.
enum {
    START = 0x80,
    RELEASING = 0x40,
    LOOPS = 0x10,
    ECHOING = 0x04,
    PHASE = 0x03,
    ATTACK = 3,
    DECAY = 2,
    SUSTAIN = 1,
    SOUNDING = START | RELEASING | ECHOING | PHASE,
};

// Bits of a voice's or an instrument's kind.
enum {
    PSG_NUMBER = 0x07,
    FIXED_RATE = 0x08,
    SPLIT = 0x40,
    DRUMS = 0x80,
};

struct voice {
    u8 status;
    u8 kind;
    u8 right, left;
    u8 envelope[4];  // attack, decay, sustain, release
    u8 key;
    u8 level;
    u8 mix_right, mix_left;
    u8 echo_level, echo_length;
    u8 unused1[2];
    u8 gate;
    u8 midi_key;
    u8 velocity;
    u8 priority;
    u8 unused2[4];
    u32 remaining;
    union {
        u32 between;
        struct {  // of a Game Boy voice
            u8 unused3;
            u8 changed;  // bit 0 its volume, bit 1 its frequency
            u8 length;
            u8 sweep;
        };
    };
    u32 frequency;
    const struct wave *wave;
    const s8 *position;
    struct track *track;
    struct voice *previous, *next;
    u32 unused4[2];
};

typedef void command(struct player *, struct track *);

struct area {
    volatile u32 lock;
    u8 frames_left;
    u8 reverb;
    u8 voices;
    u8 master;
    u8 rate_number;
    u8 unused1[2];
    u8 period;
    u32 unused2;
    u32 samples;  // a frame
    u32 rate;
    u32 step;
    struct voice *psg;
    void *hook;
    void *hook_argument;
    void *psg_frame;
    void *psg_off;
    void *psg_frequency;
    void *const *commands;
    void *note;
    void *updated;
    u32 unused3[4];
    struct voice voice[MAX_VOICES];
    s8 buffer[2 * SIDE_BYTES];
};

struct instrument {
    u8 kind;
    u8 key;
    u8 length;
    u8 pan;  // or the sweep
    u32 wave;  // or the sub-instruments
    u32 envelope;  // or the table from keys to sub-instruments
};

struct song {
    u8 tracks;
    u8 unused;
    u8 priority;
    u8 reverb;
    u32 instruments;
    u32 track[];
};

struct player {
    u32 song;
    u32 status;
    u8 tracks;
    u8 priority;
    u8 command;
    u8 unused1[17];
    u16 tempo_asked;
    u16 tempo_scale;
    u16 tempo;
    u16 tempo_counter;
    u16 fade_interval;
    u16 fade_countdown;
    u16 fade_volume;
    u16 unused2;
    struct track *track;
    u32 instruments;
    volatile u32 lock;
    void *next_hook;
    void *next_argument;
};

// Bits of a track's flags.
enum {
    PLAYING = 0x80,
    TO_START = 0x40,
    PITCH = 0x0C,
    PITCH_TRACK = 0x04,  // the track's results are out of date
    PITCH_VOICES = 0x08,  // its voices' are
    VOLUME = 0x03,
    VOLUME_TRACK = 0x01,
    VOLUME_VOICES = 0x02,
    CHANGES = 0x0F,
};

enum { LFO_PITCH, LFO_VOLUME, LFO_PAN };

struct track {
    u8 flags;
    u8 wait;
    u8 depth;
    u8 repeats;
    u8 gate;
    u8 key;
    u8 velocity;
    u8 repeatable;
    s8 key_offset;
    u8 fine_offset;
    s8 key_shift;
    s8 game_key_shift;
    s8 tune;
    u8 game_fine;
    s8 bend;
    u8 bend_range;
    u8 right, left;
    u8 volume;
    u8 fade;
    s8 pan;
    s8 drum_pan;
    s8 lfo_value;
    u8 lfo_depth;
    u8 lfo_target;
    u8 lfo_speed;
    u8 lfo_phase;
    u8 lfo_delay;
    u8 lfo_delay_left;
    u8 priority;
    u8 echo_level, echo_length;
    struct voice *voices;
    struct instrument instrument;
    u32 unused[4];
    u32 next;  // the address of the next command
    u32 back[3];
};

#define AT(type, field, offset) \
    _Static_assert(offsetof(struct type, field) == (offset), #type "." #field)
AT(voice, gate, 16);
AT(voice, remaining, 24);
AT(voice, changed, 29);
AT(voice, sweep, 31);
AT(voice, frequency, 32);
AT(voice, track, 44);
AT(voice, next, 52);
AT(area, period, 0x0B);
AT(area, samples, 0x10);
AT(area, psg, 0x1C);
AT(area, psg_frequency, 0x30);
AT(area, updated, 0x3C);
AT(area, voice, 0x50);
AT(area, buffer, 0x350);
AT(player, tempo_asked, 28);
AT(player, fade_interval, 36);
AT(player, track, 44);
AT(player, next_argument, 60);
AT(track, right, 16);
AT(track, lfo_delay_left, 28);
AT(track, voices, 32);
AT(track, instrument, 36);
AT(track, next, 64);
_Static_assert(sizeof(struct voice) == 64, "voice");
_Static_assert(sizeof(struct area) == 0xFB0, "area");
_Static_assert(sizeof(struct player) == 64, "player");
_Static_assert(sizeof(struct track) == 80, "track");

// Assembly: entries.s and mix.s.
u32 invoke(u32 a, u32 b, u32 c, void *function);
void clear_words(void *at, u32 bytes);
void mix_plain(const s8 *samples, s8 *out, u32 count, const struct voice *voice);
u32 mix_resampled(struct voice *voice, s8 *out, u32 count, const struct area *area);
