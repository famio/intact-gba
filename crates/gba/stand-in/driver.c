// The sound driver, written from a description of what the console's does as games see it. Games
// keep its structures in their own memory, change them as they like, and call these functions
// both by SWI and through the jump list, so nothing here is remembered elsewhere and nothing in
// a structure is taken to be right where a wrong value would never end.

#include "driver.h"

#define AREA (*(struct area *volatile *)0x03007FF0)

#define REG8(at) (*(volatile u8 *)(0x04000000 + (at)))
#define REG16(at) (*(volatile u16 *)(0x04000000 + (at)))
#define REG32(at) (*(volatile u32 *)(0x04000000 + (at)))
#define VCOUNT REG8(0x006)
#define PSG_REGISTERS 0x060
#define SOUNDCNT_H REG16(0x082)
#define SOUNDCNT_X REG16(0x084)
#define SOUNDBIAS_HIGH REG8(0x089)
#define FIFO_A 0x040000A0
#define FIFO_B 0x040000A4
#define DMA1SAD REG32(0x0BC)
#define DMA1DAD REG32(0x0C0)
#define DMA1CNT_H REG16(0x0C6)
#define DMA2SAD REG32(0x0C8)
#define DMA2DAD REG32(0x0CC)
#define DMA2CNT_H REG16(0x0D2)
#define TM0CNT_L REG16(0x100)
#define TM0CNT_H REG16(0x102)

#define FIFO_DMA 0xB600  // on, repeating, words, whenever the FIFO asks
#define NOINLINE __attribute__((noinline))

// The most voices a track's chain can have, all of them: a chain that goes on is broken and
// may be a ring.
#define CHAIN_MAX (MAX_VOICES + 4)

// The compiler keeps what is written under a lock between the two.
#define SETTLE() __asm__ volatile("" ::: "memory")

static inline void lock(volatile u32 *at) {
    *at = FREE + 1;
    SETTLE();
}

static inline void unlock(volatile u32 *at) {
    SETTLE();
    *at = FREE;
}

static inline u32 min(u32 a, u32 b) {
    return a < b ? a : b;
}

// Songs and instruments that point into the BIOS read as zeros.
static inline u32 song_byte(u32 at) {
    return at < 0x4000 ? 0 : *(const u8 *)at;
}

static inline u32 song_word(u32 at) {
    return at < 0x4000 ? 0 : *(const u32 *)at;
}

// The BIOS call MidiKey2Freq, which the emulator does itself.
static inline u32 key_frequency(const struct wave *wave, u32 key, u32 fine) {
    register u32 r0 __asm__("r0") = (u32)wave;
    register u32 r1 __asm__("r1") = key;
    register u32 r2 __asm__("r2") = fine;
    __asm__ volatile("swi 0x1F0000" : "+r"(r0), "+r"(r1), "+r"(r2)::"r3", "lr", "cc", "memory");
    return r0;
}

// ---- The output

#define RATE_OF(s) ((597275u * (s) + 5000) / 10000)
#define ROW(s) {s, RATE_OF(s), (u16)(0x10000 - 280896 / (s)), 1584 / (s), ((1 << 24) / RATE_OF(s) + 1) >> 1}
static const struct {
    u16 samples, rate, timer, period;
    u32 step;
} rates[12] = {
    ROW(96),  ROW(132), ROW(176), ROW(224), ROW(264), ROW(304),
    ROW(352), ROW(448), ROW(528), ROW(608), ROW(672), ROW(704),
};

extern void *const jump_list[36];
void player_main(struct player *player);
void play_note(u32 n, struct player *player, struct track *track);

void does_nothing(void) {}

static inline void stop_dma(void) {
    DMA1CNT_H = 0;
    DMA2CNT_H = 0;
}

void sound_vsync_on(void) {
    DMA1CNT_H = FIFO_DMA;
    DMA2CNT_H = FIFO_DMA;
}

void sound_vsync_off(void) {
    struct area *area = AREA;
    if (area->lock - FREE > 1) return;
    area->lock += 1;
    stop_dma();
    area->frames_left = 0;
    clear_words(area->buffer, sizeof area->buffer);
    SETTLE();
    area->lock -= 1;
}

void sound_vsync(void) {
    struct area *area = AREA;
    if (area->lock != FREE) return;
    s8 left = area->frames_left - 1;
    area->frames_left = left;
    if (left > 0) return;
    area->frames_left = area->period;
    stop_dma();
    sound_vsync_on();
}

// The rate's number is in bits 16 to 19, as in the mode call.
void set_rate(u32 mode) {
    struct area *area = AREA;
    u32 number = mode >> 16 & 15;
    if (number - 1 >= 12) return;
    area->rate_number = number;
    area->samples = rates[number - 1].samples;
    area->period = rates[number - 1].period;
    area->rate = rates[number - 1].rate;
    area->step = rates[number - 1].step;
    TM0CNT_H = 0;
    TM0CNT_L = rates[number - 1].timer;
    sound_vsync_on();
    // The samples start at the same place of the screen every time, for vsync to keep in step.
    while (VCOUNT == 159) {}
    while (VCOUNT != 159) {}
    TM0CNT_H = 0x80;
}

void sound_init(struct area *area) {
    stop_dma();
    SOUNDCNT_X = 0x8F;
    SOUNDCNT_H = 0xA90E;
    SOUNDBIAS_HIGH = (SOUNDBIAS_HIGH & 0x3F) | 0x40;
    DMA1SAD = (u32)area->buffer;
    DMA1DAD = FIFO_A;
    DMA2SAD = (u32)(area->buffer + SIDE_BYTES);
    DMA2DAD = FIFO_B;
    AREA = area;
    clear_words(area, sizeof *area);
    area->voices = 8;
    area->master = 15;
    area->psg_frame = does_nothing;
    area->psg_off = does_nothing;
    area->psg_frequency = does_nothing;
    area->commands = jump_list;
    area->note = play_note;
    area->updated = does_nothing;
    set_rate(4 << 16);
    unlock(&area->lock);
}

void sound_mode(u32 mode) {
    struct area *area = AREA;
    if (area->lock != FREE) return;
    lock(&area->lock);
    if (mode & 0xFF) area->reverb = mode & 0x7F;
    u32 voices = mode >> 8 & 15;
    if (voices) {
        area->voices = voices;  // 13 to 15 too: whoever goes over them stops at 12
        for (u32 i = 0; i < MAX_VOICES; i++) area->voice[i].status = 0;
    }
    u32 master = mode >> 12 & 15;
    if (master) area->master = master;
    if (mode & 0xB00000) SOUNDBIAS_HIGH = (SOUNDBIAS_HIGH & 0x3F) | (mode >> 14 & 0xC0);
    // Numbers past the last rate would leave the DMAs off with nothing to play.
    u32 rate = mode >> 16 & 15;
    if (rate - 1 < 12) {
        sound_vsync_off();
        set_rate(mode);
    }
    unlock(&area->lock);
}

void silence_voices(void) {
    struct area *area = AREA;
    if (area->lock != FREE) return;
    lock(&area->lock);
    for (u32 i = 0; i < MAX_VOICES; i++) area->voice[i].status = 0;
    struct voice *psg = area->psg;
    if (psg) {
        for (u32 number = 1; number <= 4; number++) invoke(number, 0, 0, area->psg_off);
        // The console leaves the four voices' status, and clears the byte where a fifth's would
        // be: an oversight, but in memory that a game sees.
        psg[4].status = 0;
    }
    unlock(&area->lock);
}

// ---- A track's voices

void unlink_voice(struct voice *voice) {
    struct track *track = voice->track;
    if (!track) return;
    struct voice *previous = voice->previous, *next = voice->next;
    if (next) next->previous = previous;
    if (previous)
        previous->next = next;
    else
        track->voices = next;
    voice->track = 0;
}

void stop_track_voices(struct player *player, struct track *track) {
    (void)player;
    if (!(track->flags & PLAYING)) return;
    struct voice *voice = track->voices;
    for (u32 n = CHAIN_MAX; voice && n; n--) {
        if (voice->status) {
            u32 number = voice->kind & PSG_NUMBER;
            if (number) invoke(number, 0, 0, AREA->psg_off);
            voice->status = 0;
            voice->track = 0;
        }
        voice = voice->next;
    }
    track->voices = 0;
}

static void volumes_from_track(struct voice *voice, const struct track *track) {
    voice->right = voice->velocity * track->right >> 7;
    voice->left = voice->velocity * track->left >> 7;
}

static void frequency_from_track(struct voice *voice, const struct track *track) {
    s32 key = voice->key + track->key_offset;
    if (key < 0) key = 0;
    u32 fine = track->fine_offset;
    u32 number = voice->kind & PSG_NUMBER;
    voice->frequency = number ? invoke(number, key, fine, AREA->psg_frequency)
                              : key_frequency(voice->wave, key, fine);
}

// Works out a track's volumes and pitch where its flags say they changed. The flags left are
// those that tell player_main to bring its voices up to date.
void update_track(struct player *player, struct track *track) {
    u32 flags = track->flags;
    if (flags & VOLUME_TRACK) {
        s32 volume = track->volume * track->fade >> 5;
        s32 pan = 2 * track->pan + track->drum_pan;
        if (track->lfo_target == LFO_VOLUME) volume += track->lfo_value;
        if (track->lfo_target == LFO_PAN) pan += track->lfo_value;
        if (pan < -128) pan = -128;
        if (pan > 127) pan = 127;
        track->right = (pan + 128) * volume >> 8;
        track->left = (127 - pan) * volume >> 8;
    }
    if (flags & PITCH_TRACK) {
        s32 pitch = (track->bend * track->bend_range + track->tune) * 4
            + (track->key_shift + track->game_key_shift) * 256 + track->game_fine;
        if (track->lfo_target == LFO_PITCH) pitch += track->lfo_value * 16;
        track->key_offset = pitch >> 8;
        track->fine_offset = pitch;
    }
    invoke((u32)player, (u32)track, 0, AREA->updated);
    track->flags &= ~(VOLUME_TRACK | PITCH_TRACK);
}

// ---- Notes

// Ticks: every one up to 24, then the multiples of 4 and 6 up to 96.
static const u8 lengths[49] = {
    0,  1,  2,  3,  4,  5,  6,  7,  8,  9,  10, 11, 12, 13, 14, 15, 16,
    17, 18, 19, 20, 21, 22, 23, 24, 28, 30, 32, 36, 40, 42, 44, 48, 52,
    54, 56, 60, 64, 66, 68, 72, 76, 78, 80, 84, 88, 90, 92, 96,
};

static struct voice *psg_voice(u32 number, const struct track *track, u32 priority) {
    struct voice *voice = AREA->psg;
    if (!voice || number > 4) return 0;
    voice += number - 1;
    if (!(voice->status & SOUNDING) || voice->status & RELEASING || voice->priority < priority)
        return voice;
    return voice->priority == priority && voice->track >= track ? voice : 0;
}

// A voice that is silent, else the one that will be missed least.
static struct voice *wave_voice(const struct track *track, u32 priority) {
    struct area *area = AREA;
    struct voice *best = 0;
    u32 best_releasing = 0;
    struct voice *voice = area->voice;
    for (u32 n = min(area->voices, MAX_VOICES); n; n--, voice++) {
        u32 status = voice->status;
        if (!(status & SOUNDING)) return voice;
        u32 releasing = status & RELEASING;
        if (releasing < best_releasing) continue;
        // One that is let go may be taken whatever its priority.
        if (!releasing) {
            if (voice->priority > priority) continue;
            if (voice->priority == priority && voice->track < track) continue;
        }
        if (best && releasing == best_releasing) {
            if (voice->priority > best->priority) continue;
            if (voice->priority == best->priority && voice->track < best->track) continue;
        }
        best = voice;
        best_releasing = releasing;
    }
    return best;
}

static void sound_note(struct player *player, struct track *track, const struct instrument *from,
                       u32 key) {
    u32 priority = min(player->priority + track->priority, 255);
    u32 number = song_word((u32)from) & PSG_NUMBER;
    struct voice *voice =
        number ? psg_voice(number, track, priority) : wave_voice(track, priority);
    if (!voice) return;

    unlink_voice(voice);
    struct voice *head = track->voices;
    voice->previous = 0;
    voice->next = head;
    if (head) head->previous = voice;
    track->voices = voice;
    voice->track = track;

    u32 delay = track->lfo_delay;
    track->lfo_delay_left = delay;
    if (delay) {
        track->lfo_phase = 0;
        track->lfo_value = 0;
    }
    update_track(player, track);

    voice->gate = track->gate;
    voice->midi_key = track->key;
    voice->velocity = track->velocity;
    voice->priority = priority;
    voice->key = key;
    u32 head_word = song_word((u32)&from->kind);
    voice->kind = head_word;
    voice->wave = (const struct wave *)song_word((u32)&from->wave);
    *(u32 *)voice->envelope = song_word((u32)&from->envelope);
    voice->echo_level = track->echo_level;
    voice->echo_length = track->echo_length;
    volumes_from_track(voice, track);
    if (number) {
        u32 sweep = head_word >> 24;
        voice->length = head_word >> 16;
        if (!(sweep & 0x80)) voice->sweep = sweep;
    }
    frequency_from_track(voice, track);
    SETTLE();
    voice->status = START;
    track->flags &= ~CHANGES;
}

static inline u32 take_byte(struct track *track) {
    return song_byte(track->next++);
}

void play_note(u32 n, struct player *player, struct track *track) {
    u32 gate = lengths[min(n, 48)];
    u32 at = track->next;
    u32 byte = song_byte(at);
    if (byte < 0x80) {
        track->key = byte;
        byte = song_byte(++at);
        if (byte < 0x80) {
            track->velocity = byte;
            byte = song_byte(++at);
            if (byte < 0x80) {
                gate += byte;
                at++;
            }
        }
    }
    track->next = at;
    track->gate = gate;

    const struct instrument *instrument = &track->instrument;
    u32 key = track->key;
    u32 kind = instrument->kind;
    if (kind & (SPLIT | DRUMS)) {
        u32 index = kind & SPLIT ? song_byte(instrument->envelope + key) : key;
        instrument = (const struct instrument *)instrument->wave + index;
        u32 head = song_word((u32)instrument);
        if (head & (SPLIT | DRUMS)) return;
        if (!(kind & SPLIT)) {
            u32 pan = head >> 24;
            if (pan & 0x80) {
                track->drum_pan = (pan - 0xC0) * 2;
                track->flags |= VOLUME;
            }
            key = head >> 8 & 0xFF;
        }
    }
    sound_note(player, track, instrument, key);
}

// ---- The commands of songs

static void end_track(struct player *player, struct track *track) {
    (void)player;
    struct voice *voice = track->voices;
    for (u32 n = CHAIN_MAX; voice && n; n--) {
        if (voice->status & SOUNDING) voice->status |= RELEASING;
        unlink_voice(voice);
        voice = voice->next;
    }
    track->flags = 0;
}

static void go_to(struct player *player, struct track *track) {
    (void)player;
    u32 at = track->next, to = 0;
    for (u32 i = 0; i < 4; i++) to |= song_byte(at + i) << (8 * i);
    track->next = to;
}

static void call_pattern(struct player *player, struct track *track) {
    u32 depth = track->depth;
    if (depth >= 3) {
        end_track(player, track);
        return;
    }
    track->back[depth] = track->next + 4;
    track->depth = depth + 1;
    go_to(player, track);
}

static void end_pattern(struct player *player, struct track *track) {
    (void)player;
    u32 depth = track->depth;
    if (!depth) return;
    track->depth = --depth;
    if (depth < 3) track->next = track->back[depth];
}

static void repeat(struct player *player, struct track *track) {
    u32 times = take_byte(track);
    if (times) {
        u8 done = track->repeats + 1;
        if (done >= times) {
            track->repeats = 0;
            track->next += 4;
            return;
        }
        track->repeats = done;
    }
    go_to(player, track);
}

static void set_priority(struct player *player, struct track *track) {
    (void)player;
    track->priority = take_byte(track);
}

static void set_tempo(struct player *player, struct track *track) {
    u32 asked = take_byte(track) * 2;
    player->tempo_asked = asked;
    player->tempo = asked * player->tempo_scale >> 8;
}

static void set_key_shift(struct player *player, struct track *track) {
    (void)player;
    track->key_shift = take_byte(track);
    track->flags |= PITCH;
}

static void set_instrument(struct player *player, struct track *track) {
    u32 from = player->instruments + take_byte(track) * sizeof(struct instrument);
    u32 *to = (u32 *)&track->instrument;
    for (u32 i = 0; i < 3; i++) to[i] = song_word(from + 4 * i);
}

static void set_volume(struct player *player, struct track *track) {
    (void)player;
    track->volume = take_byte(track);
    track->flags |= VOLUME;
}

static void set_pan(struct player *player, struct track *track) {
    (void)player;
    track->pan = take_byte(track) - 64;
    track->flags |= VOLUME;
}

static void set_bend(struct player *player, struct track *track) {
    (void)player;
    track->bend = take_byte(track) - 64;
    track->flags |= PITCH;
}

static void set_bend_range(struct player *player, struct track *track) {
    (void)player;
    track->bend_range = take_byte(track);
    track->flags |= PITCH;
}

static void set_lfo_speed(struct player *player, struct track *track) {
    (void)player;
    u32 speed = take_byte(track);
    track->lfo_speed = speed;
    if (!speed) track->lfo_value = 0;
}

static void set_lfo_delay(struct player *player, struct track *track) {
    (void)player;
    track->lfo_delay = take_byte(track);
}

static void set_lfo_depth(struct player *player, struct track *track) {
    (void)player;
    u32 depth = take_byte(track);
    track->lfo_depth = depth;
    if (!depth) track->lfo_value = 0;
}

static void set_lfo_target(struct player *player, struct track *track) {
    (void)player;
    u32 target = take_byte(track);
    if (target == track->lfo_target) return;
    track->lfo_target = target;
    track->flags |= CHANGES;
}

static void set_tune(struct player *player, struct track *track) {
    (void)player;
    track->tune = take_byte(track) - 64;
    track->flags |= PITCH;
}

static void write_port(struct player *player, struct track *track) {
    (void)player;
    u32 port = take_byte(track);
    REG8(PSG_REGISTERS + port) = take_byte(track);
}

static void end_tie(struct player *player, struct track *track) {
    (void)player;
    u32 key = song_byte(track->next);
    if (key < 0x80) {
        track->next++;
        track->key = key;
    } else {
        key = track->key;
    }
    struct voice *voice = track->voices;
    for (u32 n = CHAIN_MAX; voice && n; n--, voice = voice->next) {
        if (voice->status & (START | PHASE) && voice->midi_key == key) {
            voice->status |= RELEASING;
            return;
        }
    }
}

// ---- Players

void fade_step(struct player *player) {
    u32 interval = player->fade_interval;
    if (!interval) return;
    u16 countdown = player->fade_countdown - 1;
    player->fade_countdown = countdown;
    if (countdown) return;
    s16 volume = player->fade_volume - 16;
    player->fade_volume = volume;
    struct track *track = player->track;
    u32 tracks = player->tracks;
    if (volume > 0) player->fade_countdown = interval;
    for (; tracks; tracks--, track++) {
        if (volume <= 0) {
            stop_track_voices(player, track);
            track->flags = 0;
        } else if (track->flags & PLAYING) {
            track->fade = volume >> 2;
            track->flags |= VOLUME;
        }
    }
}

void clear_64(void *at) {
    clear_words(at, 64);
}

// The command table, 0xB1 to 0xCE, and after it the functions that only the jump list gives.
void *const jump_list[36] = {
    end_track,       // B1
    go_to,           // B2
    call_pattern,    // B3
    end_pattern,     // B4
    repeat,          // B5
    end_track,       // B6
    end_track,       // B7
    end_track,       // B8
    end_track,       // B9
    set_priority,    // BA
    set_tempo,       // BB
    set_key_shift,   // BC
    set_instrument,  // BD
    set_volume,      // BE
    set_pan,         // BF
    set_bend,        // C0
    set_bend_range,  // C1
    set_lfo_speed,   // C2
    set_lfo_delay,   // C3
    set_lfo_depth,   // C4
    set_lfo_target,  // C5
    end_track,       // C6
    end_track,       // C7
    set_tune,        // C8
    end_track,       // C9
    end_track,       // CA
    end_track,       // CB
    write_port,      // CC
    end_track,       // CD
    end_tie,         // CE
    set_rate, stop_track_voices, fade_step, update_track, unlink_voice, clear_64,
};

void give_jump_list(void **to) {
    for (u32 i = 0; i < 36; i++) to[i] = jump_list[i];
}

// The most commands a player takes in a frame, many times what a song has. One that never waits,
// or a track in memory that can't be written and so never goes on, would hang the game.
#define COMMANDS_MAX 4096

static void run_command(struct player *player, struct track *track) {
    u32 at = track->next;
    u32 byte = song_byte(at);
    if (byte >= 0x80) {
        track->next = at + 1;
        if (byte >= 0xBD) track->repeatable = byte;
    } else {
        byte = track->repeatable;
        // With no command to repeat, or a track that runs in the BIOS, which reads as zeros, no
        // command would ever make it wait.
        if (byte < 0x80 || at < 0x4000) {
            end_track(player, track);
            return;
        }
    }
    if (byte <= 0xB0) {
        track->wait = lengths[byte - 0x80];
        return;
    }
    // With no function to take its arguments, a command would be repeated for ever.
    void *function;
    if (byte < 0xCF) {
        player->command = byte - 0xB1;
        void *const *commands = AREA->commands;
        function = commands ? commands[byte - 0xB1] : 0;
        if (function) invoke((u32)player, (u32)track, 0, function);
    } else {
        function = AREA->note;
        if (function) invoke(byte - 0xCF, (u32)player, (u32)track, function);
    }
    if (!function) end_track(player, track);
}

static void release_due_voices(struct track *track) {
    struct voice *voice = track->voices;
    for (u32 n = CHAIN_MAX; voice && n; n--, voice = voice->next) {
        if (!(voice->status & SOUNDING)) {
            unlink_voice(voice);
        } else if (voice->gate && !--voice->gate) {
            voice->status |= RELEASING;
        }
    }
}

static void lfo_step(struct track *track) {
    if (!track->lfo_speed || !track->lfo_depth) return;
    if (track->lfo_delay_left) {
        track->lfo_delay_left--;
        return;
    }
    // The phase kept wraps, and picks the half of the triangle; the falling half goes by the sum
    // before that.
    s32 phase = track->lfo_phase + track->lfo_speed;
    track->lfo_phase = phase;
    s32 height = (s8)(phase - 64) < 0 ? (s8)phase : 128 - phase;
    s8 value = track->lfo_depth * height >> 6;
    if (value == track->lfo_value) return;
    track->lfo_value = value;
    track->flags |= track->lfo_target == LFO_PITCH ? PITCH : VOLUME;
}

// `commands` is how many the player may still take this frame, and one more. Returns the same
// for the next tick, or 0 if no track was playing.
static NOINLINE u32 player_tick(struct player *player, u32 commands) {
    u32 playing = 0, bit = 1;
    struct track *track = player->track;
    for (u32 left = player->tracks; left; left--, track++, bit <<= 1) {
        if (!(track->flags & PLAYING)) continue;
        playing |= bit;
        release_due_voices(track);
        if (track->flags & TO_START) {
            clear_words(track, 64);
            track->flags = PLAYING;
            track->bend_range = 2;
            track->fade = 64;
            track->lfo_speed = 22;
            track->instrument.kind = 1;
        }
        while (!track->wait && track->flags) {
            if (commands == 1) {
                end_track(player, track);
                break;
            }
            commands--;
            run_command(player, track);
        }
        if (!track->flags) continue;
        track->wait--;
        lfo_step(track);
    }
    player->status = playing ? playing : NO_TAKERS;
    return playing ? commands : 0;
}

static void refresh_voices(struct player *player, struct track *track) {
    if (!(track->flags & PLAYING) || !(track->flags & CHANGES)) return;
    update_track(player, track);
    u32 flags = track->flags;
    struct voice *voice = track->voices;
    for (u32 n = CHAIN_MAX; voice && n; n--, voice = voice->next) {
        if (!(voice->status & SOUNDING)) {
            unlink_voice(voice);
            continue;
        }
        // A Game Boy voice's own function goes by what changed. A new note doesn't count.
        u32 psg = voice->kind & PSG_NUMBER;
        if (flags & VOLUME) {
            volumes_from_track(voice, track);
            if (psg) voice->changed |= 1;
        }
        if (flags & PITCH) {
            frequency_from_track(voice, track);
            if (psg) voice->changed |= 2;
        }
    }
    track->flags &= ~CHANGES;
}

static NOINLINE void player_frame(struct player *player) {
    if ((s32)player->status >= 0) {
        fade_step(player);
        player->tempo_counter += player->tempo;
        u32 commands = COMMANDS_MAX + 1;
        while (player->tempo_counter >= 150) {
            commands = player_tick(player, commands);
            if (!commands) goto done;
            player->tempo_counter -= 150;
        }
        struct track *track = player->track;
        for (u32 left = player->tracks; left; left--, track++) refresh_voices(player, track);
    }
done:
    unlock(&player->lock);
}

// The hook: players are chained through it, so this keeps little on the stack while the ones
// further on play.
void player_main(struct player *player) {
    if (player->lock != FREE) return;
    lock(&player->lock);
    invoke((u32)player->next_argument, 0, 0, player->next_hook);
    player_frame(player);
}

void player_open(struct player *player, struct track *tracks, s32 count) {
    if (count < 1) return;
    if (count > 16) count = 16;
    clear_words(player, 64);
    player->track = tracks;
    player->tracks = count;
    player->status = NO_TAKERS;
    for (; count; count--, tracks++) tracks->flags = 0;
    struct area *area = AREA;
    if (area->lock != FREE) return;
    lock(&area->lock);
    if (area->hook) {
        player->next_hook = area->hook;
        player->next_argument = area->hook_argument;
    }
    area->hook_argument = player;
    area->hook = player_main;
    unlock(&area->lock);
    unlock(&player->lock);
}

void player_start(struct player *player, u32 song) {
    if (player->lock != FREE) return;
    lock(&player->lock);
    u32 head = song_word(song);
    player->status = 0;
    player->song = song;
    player->instruments = song_word(song + 4);
    player->priority = head >> 16;
    player->tempo_asked = 150;
    player->tempo = 150;
    player->tempo_scale = 0x100;
    player->tempo_counter = 0;
    player->fade_interval = 0;
    u32 tracks = player->tracks, given = head & 0xFF;
    struct track *track = player->track;
    for (u32 i = 0; i < tracks; i++, track++) {
        stop_track_voices(player, track);
        track->flags = 0;
        if (i < given) {
            track->next = song_word(song + 8 + 4 * i);
            track->flags = PLAYING | TO_START;
        }
    }
    u32 reverb = head >> 24;
    if (reverb & 0x80) sound_mode(reverb);
    unlock(&player->lock);
}

void player_stop(struct player *player) {
    if (player->lock != FREE) return;
    lock(&player->lock);
    player->status |= NO_TAKERS;
    struct track *track = player->track;
    for (u32 left = player->tracks; left; left--, track++) stop_track_voices(player, track);
    unlock(&player->lock);
}

void player_continue(struct player *player) {
    if (player->lock != FREE) return;
    player->status &= ~NO_TAKERS;
}

void player_fade_out(struct player *player, u32 interval) {
    if (player->lock != FREE) return;
    player->fade_countdown = interval;
    player->fade_volume = 256;
    player->fade_interval = interval;
}

// ---- A frame of sound

// The four samples a period and a frame less ago, from both speakers, fade into this frame.
static void fill_with_reverb(s8 *out, const s8 *after, u32 count, s32 reverb) {
    for (; count; count--, out++, after++) {
        s32 sum = out[0] + out[SIDE_BYTES] + after[0] + after[SIDE_BYTES];
        s32 sample = sum * reverb >> 9;
        if (sample & 0x80) sample++;
        out[0] = sample;
        out[SIDE_BYTES] = sample;
    }
}

// A frame's step of the envelope: false if the voice is silent, its status then 0. Else its
// volumes for mixing are set.
static u32 envelope_step(const struct area *area, struct voice *voice) {
    u32 status = voice->status;
    if (!(status & SOUNDING)) return 0;
    u32 level = voice->level;
    u32 to_echo = 0;
    if (status & START) {
        if (status & RELEASING) goto silent;
        const struct wave *wave = voice->wave;
        status = ATTACK | (wave->flags & 0xC0 ? LOOPS : 0);
        voice->position = wave->samples;
        voice->remaining = wave->length;
        voice->between = 0;
        level = 0;
    }
    if (status & ECHOING) {
        u32 length = voice->echo_length;
        voice->echo_length = length - 1;
        if (length <= 1) goto silent;
    } else if (status & RELEASING) {
        level = level * voice->envelope[3] >> 8;
        to_echo = level <= voice->echo_level;
    } else if ((status & PHASE) == ATTACK) {
        level += voice->envelope[0];
        if (level >= 255) {
            level = 255;
            status--;
        }
    } else if ((status & PHASE) == DECAY) {
        level = level * voice->envelope[1] >> 8;
        if (level <= voice->envelope[2]) {
            level = voice->envelope[2];
            to_echo = !level;
            if (level) status--;
        }
    }
    if (to_echo) {
        level = voice->echo_level;
        if (!level) goto silent;
        status |= ECHOING;
    }
    voice->status = status;
    voice->level = level;
    u32 gain = level * (area->master + 1) >> 4;
    voice->mix_right = voice->right * gain >> 8;
    voice->mix_left = voice->left * gain >> 8;
    return 1;
silent:
    voice->status = 0;
    return 0;
}

// Where a voice's wave goes on once no samples are left, and how many are left from there: null
// if it's over.
static const s8 *loop_back(const struct voice *voice, u32 *remaining) {
    const struct wave *wave = voice->wave;
    if (!(voice->status & LOOPS) || wave->length <= wave->loop_start) return 0;
    *remaining = wave->length - wave->loop_start;
    return wave->samples + wave->loop_start;
}

// The mixing functions return whether the wave goes on. If it's over they store nothing in the
// voice, which the console leaves as it was at the start of the frame.
static u32 mix_at_fixed_rate(struct voice *voice, s8 *out, u32 count) {
    const s8 *position = voice->position;
    u32 remaining = voice->remaining;
    while (count) {
        u32 run = min(count, remaining);
        mix_plain(position, out, run, voice);
        position += run;
        out += run;
        count -= run;
        remaining -= run;
        if (!remaining && !(position = loop_back(voice, &remaining))) return 0;
    }
    voice->position = position;
    voice->remaining = remaining;
    return 1;
}

// The CPU has no division: the quotient, with what's left over in `rest`.
static u32 divide(u32 n, u32 d, u32 *rest) {
    u32 quotient = 0, bit = 1;
    while (d <= n >> 1) {
        d <<= 1;
        bit <<= 1;
    }
    for (; bit; bit >>= 1, d >>= 1) {
        if (n >= d) {
            n -= d;
            quotient |= bit;
        }
    }
    *rest = n;
    return quotient;
}

// What mix_resampled does, for what it can't take: frequencies far above the rate, and rates and
// steps that only a broken area has. It divides once or twice a frame and not at each output.
static NOINLINE u32 mix_at_any_frequency(const struct area *area, struct voice *voice, s8 *out,
                                         u32 count) {
    const u32 rate = area->rate, frequency = voice->frequency;
    u32 remaining = voice->remaining;
    const s8 *position = voice->position;
    // Each output goes `each` samples on and `part` of the rate more.
    u32 part, between, sum;
    u32 each = divide(frequency, rate, &part);
    u32 by = divide(voice->between, rate, &between);
    for (;; out++) {
        if (by >= remaining) {
            by -= remaining;
            position = loop_back(voice, &remaining);
            if (!position) return 0;
            // From here on it stays in the loop, where whole turns change nothing.
            if (by >= remaining) divide(by, remaining, &by);
            if (each >= remaining) divide(each, remaining, &each);
        }
        remaining -= by;
        position += by;
        s32 now = position[0], rise = position[1] - now;
        s32 sample = now + ((s32)(rise * between * area->step) >> 23);
        out[0] += sample * voice->mix_right >> 8;
        out[SIDE_BYTES] += sample * voice->mix_left >> 8;
        sum = between + frequency;
        if (!--count) break;
        if (sum < frequency) {
            // The voice's 32 bits overflow.
            by = divide(sum, rate, &between);
        } else {
            by = each;
            between += part;
            if (between < part || between >= rate) {
                between -= rate;
                by++;
            }
        }
    }
    voice->between = sum;
    voice->remaining = remaining;
    voice->position = position;
    return 1;
}

static void mix_voice(const struct area *area, struct voice *voice, s8 *out, u32 count) {
    u32 goes_on = 0;
    u32 rate = area->rate, step = area->step;
    if (!voice->remaining) {
        // Nothing to play: over.
    } else if (voice->kind & FIXED_RATE) {
        goes_on = mix_at_fixed_rate(voice, out, count);
    } else if (!rate) {
        return;
    } else if (step && rate < 0x10000 && step < 0x10000 && rate * step <= 1 << 24
               && voice->frequency < rate * 63 && voice->between < rate * 64) {
        goes_on = mix_resampled(voice, out, count, area);
    } else {
        goes_on = mix_at_any_frequency(area, voice, out, count);
    }
    if (!goes_on) voice->status = 0;
}

static NOINLINE void mix_frame(struct area *area) {
    u32 count = area->samples & ~3u;
    if (count - 1 < SIDE_BYTES) {
        // The part of the buffer that plays after the next vsync.
        s32 left = (s8)area->frames_left;
        s8 *out = area->buffer, *end = out + SIDE_BYTES;
        if (left > 1) out += (area->period - (left - 1)) * count;
        if (out < area->buffer || out + count > end) out = area->buffer;
        if (area->reverb) {
            const s8 *after = left == 2 ? area->buffer : out + count;
            if (after + count > end) after = area->buffer;
            fill_with_reverb(out, after, count, area->reverb);
        } else {
            clear_words(out, count);
            clear_words(out + SIDE_BYTES, count);
        }
        struct voice *voice = area->voice;
        for (u32 n = min(area->voices, MAX_VOICES); n; n--, voice++)
            if (envelope_step(area, voice)) mix_voice(area, voice, out, count);
    }
    unlock(&area->lock);
}

void sound_main(void) {
    struct area *area = AREA;
    if (area->lock != FREE) return;
    lock(&area->lock);
    invoke((u32)area->hook_argument, 0, 0, area->hook);
    invoke((u32)area, 0, 0, area->psg_frame);
    mix_frame(area);
}
