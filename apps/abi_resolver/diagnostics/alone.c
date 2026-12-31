// AArch64 Linux. A program with several threads replaces itself: one thread
// goes on, with the process's number, its own signal mask and what was sent
// to it alone, and no other thread runs again. One mode byte on stdin picks
// who asks and what the others are doing; the new image reports one packet.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    CLOSE = 57, PIPE2 = 59, READ = 63, WRITE = 64, PPOLL = 73, EXIT = 93, EXIT_GROUP = 94,
    FUTEX = 98, NANOSLEEP = 101, KILL = 129, TGKILL = 131, PROCMASK = 135, PENDING = 136,
    GETPID = 172, GETTID = 178, CLONE = 220, EXECVE = 221,
    NONBLOCK = 0x800, THREAD = 0x10f00, USR1 = 10, USR2 = 12, NOENT = -2,
};
enum {
    LEADER, PAST_FUTEX, PAST_POLL, PAST_LOOP, AFTER_REFUSAL, TWO_AT_ONCE,
    ONLY_LEADER, ONLY_GROUP, LEADER_THEN_GROUP, GROUP_THEN_LEADER, MODES,
};
enum { WAIT_FUTEX, WAIT_POLL, WAIT_SLEEP, LOOP, ASK, ROLES };
static inline number sc(word n, word a, word b, word c, word d, word e) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = e, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static number out[8];
_Static_assert(sizeof(out) == 64, "one packet");
static NEVER void finish(void) {
    number n = sc(WRITE, 1, PTR(out), sizeof out, 0, 0);
    sc(EXIT_GROUP, n == sizeof out ? !!out[0] : 2, 0, 0, 0, 0);
    __builtin_trap();
}
static NEVER void fail(number line, number actual) {
    out[0] = line;
    out[1] = actual;
    finish();
}
#define CHECK(expr, expected) do { number value_ = (expr); \
    if (value_ != (number)(expected)) fail(__LINE__, value_); } while (0)

static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(word), word role) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static byte __attribute__((aligned(16))) stacks[ROLES + 1][16384];
static byte mode;
static char *image, **environment;
static int ends[2], idle[2], never;
static unsigned ready, go, refused;
static word turns;

static void pause_ms(number ms) {
    number wait[2] = {0, ms * 1000000};
    sc(NANOSLEEP, PTR(wait), 0, 0, 0, 0);
}
static char *digits(char buf[24], word value) {
    char *s = buf + 24;
    *--s = 0;
    do *--s = '0' + value % 10; while (value /= 10);
    return s;
}
static number parse(const char *s) {
    number n = 0;
    while (*s) n = n * 10 + (*s++ - '0');
    return n;
}

static word signal(int number_) { return 1ul << (number_ - 1); }

static number replace(const char *name) {
    char text[4][24];
    char *argv[] = {image, digits(text[0], sc(GETPID, 0, 0, 0, 0, 0)),
                    digits(text[1], sc(GETTID, 0, 0, 0, 0, 0)), digits(text[2], ends[0]),
                    digits(text[3], mode), 0};
    return sc(EXECVE, PTR(name), PTR(argv), PTR(environment), 0, 0);
}

// Both addresses can hold the same number. Keep both signals blocked on
// every thread until the new image has read the pending set.
static void check_pending(word expected) {
    word pending = ~0ul;
    CHECK(sc(PENDING, PTR(&pending), 8, 0, 0, 0), 0);
    CHECK(pending, expected);
}

static void wait_for_refusal(unsigned step) {
    for (int i = 0; __atomic_load_n(&refused, __ATOMIC_ACQUIRE) != step; i++) {
        if (i == 1000)
            fail(__LINE__, step);
        pause_ms(1);
    }
}

static void send_usr1(void) {
    number pid = sc(GETPID, 0, 0, 0, 0, 0);
    if (mode == GROUP_THEN_LEADER)
        CHECK(sc(KILL, pid, USR1, 0, 0, 0), 0);
    if (mode != ONLY_GROUP)
        CHECK(sc(TGKILL, pid, pid, USR1, 0, 0), 0);
    if (mode == ONLY_GROUP || mode == LEADER_THEN_GROUP)
        CHECK(sc(KILL, pid, USR1, 0, 0, 0), 0);
    check_pending(signal(USR1));
}

// Only this thread is sent USR2.
static NEVER void ask(void) {
    word mask = signal(USR2);
    if (mode >= ONLY_LEADER)
        mask |= signal(USR1);
    CHECK(sc(PROCMASK, 2, PTR(&mask), 0, 8, 0), 0);
    CHECK(sc(TGKILL, sc(GETPID, 0, 0, 0, 0, 0), sc(GETTID, 0, 0, 0, 0, 0), USR2, 0, 0), 0);
    if (mode >= ONLY_LEADER)
        check_pending(mode == ONLY_LEADER ? signal(USR2) : mask);
    if (mode == AFTER_REFUSAL || mode == ONLY_LEADER) {
        CHECK(replace("/opt/kagiroi/pkg/trial/__absent_alone__"), NOENT);
        if (mode == ONLY_LEADER) {
            check_pending(signal(USR2));
            __atomic_store_n(&refused, 1, __ATOMIC_RELEASE);
            wait_for_refusal(2);
        }
        // The others go on as before.
        word seen = __atomic_load_n(&turns, __ATOMIC_ACQUIRE);
        for (int i = 0; __atomic_load_n(&turns, __ATOMIC_ACQUIRE) == seen; i++) {
            if (i == 500)
                fail(__LINE__, i);
            pause_ms(1);
        }
    }
    fail(__LINE__, replace(image));
}

static NEVER void body(word role) {
    struct { int fd; short events, revents; } entry = {idle[0], 1, 0};
    __atomic_fetch_add(&ready, 1, __ATOMIC_ACQ_REL);
    for (;;) {
        switch (role) {
        case WAIT_FUTEX: sc(FUTEX, PTR(&never), 128, 0, 0, 0); break;
        case WAIT_POLL: sc(PPOLL, PTR(&entry), 1, 0, 0, 0); break;
        case WAIT_SLEEP: pause_ms(900); break;
        case LOOP: __atomic_fetch_add(&turns, 1, __ATOMIC_ACQ_REL); break;
        default:
            while (!__atomic_load_n(&go, __ATOMIC_ACQUIRE)) {}
            ask();
        }
    }
}

// The new image: who it is, what it still holds, and who is gone.
static NEVER void replaced(char **argv) {
    number process = parse(argv[1]), asker = parse(argv[2]), reader = parse(argv[3]);
    word mask = ~0ul, waiting = ~0ul;
    byte kept = 0;
    mode = parse(argv[4]);
    out[1] = mode;
    out[2] = sc(GETPID, 0, 0, 0, 0, 0) == process && sc(GETTID, 0, 0, 0, 0, 0) == process;
    CHECK(sc(PROCMASK, 0, 0, PTR(&mask), 8, 0), 0);
    CHECK(sc(PENDING, PTR(&waiting), 8, 0, 0, 0), 0);
    out[3] = mask;
    out[4] = waiting;
    // The asker's own number is gone, unless it was the process's.
    out[5] = asker == process ? 1 : sc(TGKILL, process, asker, 0, 0, 0);
    CHECK(sc(READ, reader, PTR(&kept), 1, 0, 0), 1);
    out[6] = kept;
    // Nobody else is left to write: the end of the pipe is seen at once.
    out[7] = sc(READ, reader, PTR(&kept), 1, 0, 0);
    if (ready | go | turns)
        fail(__LINE__, ready);
    finish();
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 5)
        replaced(argv);
    if (argc != 1 || sc(READ, 0, PTR(&mode), 1, 0, 0) != 1 || mode >= MODES)
        fail(__LINE__, argc);
    image = argv[0];
    environment = argv + 2;
    // The writing end alone closes with the old image.
    CHECK(sc(PIPE2, PTR(ends), NONBLOCK, 0, 0, 0), 0);
    CHECK(sc(PIPE2, PTR(idle), 0, 0, 0, 0), 0);
    CHECK(sc(WRITE, ends[1], PTR("k"), 1, 0, 0), 1);
    CHECK(sc(25, ends[1], 2, 1, 0, 0), 0); // F_SETFD, FD_CLOEXEC
    word mask = signal(USR1);
    if (mode >= ONLY_LEADER)
        mask |= signal(USR2);
    CHECK(sc(PROCMASK, 2, PTR(&mask), 0, 8, 0), 0);
    unsigned count = 0;
    for (word role = 0; role < ROLES; role++) {
        int times = role != ASK ? 1 : mode == LEADER ? 0 : mode == TWO_AT_ONCE ? 2 : 1;
        for (int i = 0; i < times; i++, count++)
            if (spawn(THREAD, stacks[count] + sizeof *stacks, body, role) <= 0)
                fail(__LINE__, role);
    }
    for (int i = 0; __atomic_load_n(&ready, __ATOMIC_ACQUIRE) != count; i++) {
        if (i == 1000)
            fail(__LINE__, ready);
        pause_ms(1);
    }
    pause_ms(20); // by now each is asleep where its role puts it
    if (mode >= ONLY_LEADER)
        send_usr1();
    __atomic_store_n(&go, 1, __ATOMIC_RELEASE);
    if (mode == LEADER)
        ask();
    if (mode == ONLY_LEADER) {
        wait_for_refusal(1);
        check_pending(signal(USR1));
        __atomic_store_n(&refused, 2, __ATOMIC_RELEASE);
    }
    body(mode == PAST_POLL ? WAIT_POLL : mode == PAST_LOOP ? LOOP : WAIT_FUTEX);
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
