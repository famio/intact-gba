// Consoles with a Wireless Adapter each, polling. The word at 0x08000004 is how many clients
// player 0's game, the host, waits for; at 0x08000008, 0 for the host and 1 for a client. The
// host takes its clients in, sends a line to all of them 32 times, waiting each time until it
// has crossed, and lets them go. A client answers every line with one of its own, 5 bytes.
//
// Everything either is told goes to a log of words at 0x02000000; 0x03000000 is 1 once done and
// 2 when the adapter didn't answer as it should.

typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
#define REG16(at) (*(volatile u16 *)(0x04000000 + (at)))
#define REG32(at) (*(volatile u32 *)(0x04000000 + (at)))
#define SIODATA32 REG32(0x120)
#define SIOCNT REG16(0x128)
#define RCNT REG16(0x134)
#define VCOUNT REG16(0x006)
#define SI 4
#define SO 8
#define START 0x80
#define NOTHING 0x80000000

int main(void);

__attribute__((naked, section(".text.start"))) void start(void) {
    __asm__("b 1f\n .word 1\n .word 0\n 1: ldr sp, =0x03007f00\n b main\n .pool");
}

#define DONE (*(volatile u32 *)0x03000000)
#define NEXT (*(volatile u32 *)0x03000004)

static void log_word(u32 word) {
    *(volatile u32 *)(0x02000000 + NEXT) = word;
    NEXT += 4;
}

static void fail(u32 where) {
    log_word(0xBAD00000 | where);
    DONE = 2;
    for (;;) {}
}

static void lines(u32 count) {
    while (count--) {
        u32 now = VCOUNT;
        while (VCOUNT == now) {}
    }
}

static void until_si(u32 level) {
    for (u32 tries = 0; (SIOCNT & SI) != level; tries++)
        if (tries > 20000) fail(level | 0x10);
}

static u32 trade(u32 word) {
    SIODATA32 = word;
    SIOCNT |= START;
    while (SIOCNT & START) {}
    return SIODATA32;
}

// A word clocked here, and the signals after it.
static u32 word(u32 out) {
    u32 in = trade(out);
    until_si(SI);
    SIOCNT |= SO;
    until_si(0);
    SIOCNT &= ~SO;
    return in;
}

// A word the adapter clocks, with the same the other way about.
static u32 clocked(u32 out) {
    u32 in = trade(out);
    until_si(0);
    SIOCNT |= SO;
    until_si(SI);
    lines(1);
    SIOCNT &= ~SO;
    return in;
}

static void login(void) {
    static const u16 pairs[] = {0x494E, 0x544E, 0x4E45, 0x4F44, 0x8001};
    RCNT = 0x8000;
    RCNT = 0x80A0;
    RCNT = 0x80A2;
    lines(100);
    RCNT = 0x80A0;
    RCNT = 0;
    // The port is armed for the other side's clock and then turned to its own, which starts the
    // first word, as the games' own library does it.
    SIOCNT = 0x1000;
    SIOCNT |= START;
    SIOCNT |= 1;
    SIOCNT |= START;
    for (u32 tries = 0; SIOCNT & START; tries++)
        if (tries > 20000) fail(9);
    lines(1);
    u32 in = 0, step = 0;
    for (u32 tries = 0; tries < 32; tries++) {
        u32 own = pairs[step];
        u32 out = ~(in >> 16) << 16 | own;
        in = trade(out);
        lines(1);
        if (step == 4) {
            if (in >> 16 != own) fail(8);
            SIOCNT = 0x1003;
            return;
        }
        // On to the next pair once both sent this one, and the inverse of the other's back.
        if (in == (own << 16 | (~own & 0xFFFF)) && out >> 16 == (~own & 0xFFFF)) step++;
    }
    fail(1);
}

// Sends a command, giving how many words answer it, in `answer`.
static u32 command(u32 number, u32 count, const u32 *words, u32 *answer) {
    if (word(0x99660000 | count << 8 | number) != NOTHING) fail(2);
    for (u32 i = 0; i < count; i++)
        if (word(words[i]) != NOTHING) fail(3);
    u32 head = word(NOTHING);
    if (head >> 16 != 0x9966) fail(4);
    u32 back = head >> 8 & 0xFF;
    for (u32 i = 0; i < back; i++) answer[i] = word(NOTHING);
    if ((head & 0xFF) != number + 0x80) {
        log_word(head);
        log_word(answer[0]);
        fail(number << 8);
    }
    return back;
}

// The adapter's own command after one that waits, with its word, if it has one, in `with`.
static u32 told(u32 *with) {
    SIOCNT = 0x1000;
    u32 head = clocked(NOTHING);
    if (head >> 16 != 0x9966) fail(5);
    for (u32 i = 0; i < (head >> 8 & 0xFF); i++) with[i] = clocked(NOTHING);
    if (clocked(0x99660080 | (head & 0xFF)) != NOTHING) fail(6);
    until_si(0);
    SIOCNT = 0x1003;
    return head;
}

static void log_answer(u32 count, const u32 *answer) {
    for (u32 i = 0; i < count; i++) log_word(answer[i]);
}

static void host(u32 clients, u32 *answer) {
    u32 game[6];
    for (u32 i = 0; i < 6; i++) game[i] = 0x11111111 * (i + 1);
    command(0x16, 6, game, answer);
    command(0x19, 0, 0, answer);
    u32 linked;
    do {
        lines(200);
        linked = command(0x1A, 0, 0, answer);
    } while (linked < clients);
    log_answer(command(0x1B, 0, 0, answer), answer);
    log_answer(command(0x11, 0, 0, answer), answer);
    log_answer(command(0x14, 0, 0, answer), answer);
    lines(2000);
    for (u32 round = 0; round < 32; round++) {
        u32 line[4] = {10, 0xA0000000 + round, 0xA1000000 + round, 0xA2000000 + round};
        command(0x25, 4, line, answer);
        log_word(told(answer));
        log_answer(command(0x26, 0, 0, answer), answer);
        lines(200);
    }
    u32 all = 0xF;
    command(0x30, 1, &all, answer);
    log_answer(command(0x13, 0, 0, answer), answer);
}

static void client(u32 *answer) {
    u32 found;
    command(0x1C, 0, 0, answer);
    do {
        lines(200);
        found = command(0x1D, 0, 0, answer);
    } while (!found);
    log_answer(command(0x1E, 0, 0, answer), answer);
    u32 id = answer[0] & 0xFFFF;
    command(0x1F, 1, &id, answer);
    do {
        lines(100);
        command(0x20, 0, 0, answer);
    } while (answer[0] >> 24 == 1);
    log_answer(command(0x21, 0, 0, answer), answer);
    u32 slot = answer[0] >> 16;
    if (slot > 3) fail(7);
    log_answer(command(0x13, 0, 0, answer), answer);
    for (u32 round = 0;; round++) {
        u32 with[2];
        // Waits with its line for the host's next.
        u32 line[3] = {5 << (8 + 5 * slot), 0xC0000000 + (slot << 16) + round, 0xEE - round};
        command(0x25, 3, line, answer);
        u32 head;
        while ((head = told(with)) == 0x99660027) command(0x27, 0, 0, answer);
        log_word(head);
        if (head != 0x99660028) {
            log_word(with[0]);
            break;
        }
        log_answer(command(0x26, 0, 0, answer), answer);
    }
    log_answer(command(0x13, 0, 0, answer), answer);
}

int main(void) {
    u32 answer[40];
    u32 clients = *(volatile u32 *)0x08000004;
    u32 role = *(volatile u32 *)0x08000008;
    NEXT = 0;
    login();
    command(0x10, 0, 0, answer);
    u32 setup = 0x003C0420;
    command(0x17, 1, &setup, answer);
    if (role) client(answer);
    else host(clients, answer);
    command(0x3D, 0, 0, answer);
    DONE = 1;
    for (;;) {}
}
