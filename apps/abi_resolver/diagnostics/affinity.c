// One mode byte, one 64-byte packet. Compare the mask and the CPU actually
// executing the thread. Both guests must offer CPU 0 and CPU 1.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    READ = 63, WRITE = 64, EXIT_GROUP = 94, FUTEX = 98, NANOSLEEP = 101,
    SET = 122, GET = 123, TGKILL = 131, GETCPU = 168, GETPID = 172, GETTID = 178,
    EXECVE = 221, THREAD = 0x10f00, NOENT = -2, ESRCH = -3, FAULT = -14, INVALID = -22,
};
enum { MOVE, LEADER, WORKER, REFUSED, MODES };
static inline number sc(word n, word a, word b, word c) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c,
                  x3 asm("x3") = 0, x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}
static number out[8];
_Static_assert(sizeof out == 64, "one packet");
static NEVER void finish(number line, number actual) {
    out[0] = line;
    if (line)
        out[1] = actual;
    number n = sc(WRITE, 1, PTR(out), sizeof out);
    sc(EXIT_GROUP, n == sizeof out ? !!line : 2, 0, 0);
    __builtin_trap();
}
#define CHECK(expr, expected) do { number value_ = (expr); \
    if (value_ != (number)(expected)) finish(__LINE__, value_); } while (0)
static byte __attribute__((aligned(16))) stack[32768];
static byte mode;
static char *image, **environment;
static unsigned phase, never;

static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(void)) {
    asm volatile("mov x5,x2\nmov x2,#0\nmov x3,#0\nmov x4,#0\nmov x8,#220\n"
                 "svc #0\ncbnz x0,1f\nbr x5\n1: ret");
}
static void pause_ms(void) {
    number wait[2] = {0, 1000000};
    sc(NANOSLEEP, PTR(wait), 0, 0);
}
static void publish(unsigned n) {
    __atomic_store_n(&phase, n, __ATOMIC_RELEASE);
}
static void await(unsigned n) {
    for (int i = 0; __atomic_load_n(&phase, __ATOMIC_ACQUIRE) < n; i++) {
        if (i == 1000)
            finish(__LINE__, n);
        pause_ms();
    }
}
static NEVER void hold(void) {
    for (;;)
        sc(FUTEX, PTR(&never), 128, 0);
}
static number tid(void) {
    return sc(GETTID, 0, 0, 0);
}
static word get(word target) {
    word mask = 0;
    CHECK(sc(GET, target, sizeof mask, PTR(&mask)), sizeof mask);
    return mask;
}
static void choose(word target, word mask) {
    CHECK(sc(SET, target, sizeof mask, PTR(&mask)), 0);
}
static unsigned sample(word expected) {
    unsigned cpu = ~0u, node = ~0u;
    CHECK(get(0), expected);
    CHECK(get(tid()), expected);
    for (int i = 0; i < 4; i++) {
        CHECK(sc(GETCPU, PTR(&cpu), PTR(&node), 0), 0);
        CHECK(cpu, expected == 1 ? 0 : 1);
        CHECK(node, 0);
        pause_ms();
    }
    return cpu;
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
static number replace(const char *name) {
    char text[3][24];
    char *argv[] = {image, digits(text[0], sc(GETPID, 0, 0, 0)), digits(text[1], tid()),
                    digits(text[2], mode), 0};
    return sc(EXECVE, PTR(name), PTR(argv), PTR(environment));
}
static NEVER void report(number leader, number caller) {
    word expected = mode < WORKER ? 1 : 2;
    out[1] = mode;
    CHECK(sc(GETPID, 0, 0, 0), leader);
    CHECK(tid(), leader);
    out[2] = tid() == leader;
    out[3] = get(0);
    out[4] = sample(expected);
    out[5] = caller == leader ? 1 : sc(TGKILL, leader, caller, 0);
    CHECK(out[5], mode < WORKER ? 1 : ESRCH);
    // A new choice can include a CPU outside the inherited choice.
    choose(tid(), 3);
    CHECK(get(0), 3);
    choose(0, expected ^ 3);
    out[6] = get(tid());
    out[7] = sample(expected ^ 3);
    finish(0, 0);
}
static NEVER void worker(void) {
    sample(1); // the clone inherited the choice, not a smaller allocation
    choose(tid(), 2);
    sample(2);
    publish(1);
    await(2);
    if (mode == LEADER)
        hold();
    if (mode == REFUSED) {
        CHECK(replace("/opt/kagiroi/pkg/trial/__absent_affinity__"), NOENT);
        sample(2);
        publish(3);
        await(4);
    }
    finish(__LINE__, replace(image));
}
__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 4) {
        mode = parse(argv[3]);
        report(parse(argv[1]), parse(argv[2]));
    }
    if (argc != 1 || sc(READ, 0, PTR(&mode), 1) != 1 || mode >= MODES)
        finish(__LINE__, argc);
    image = argv[0];
    environment = argv + 2;
    CHECK(get(0) & 3, 3);
    choose(0, 1);
    sample(1);
    if (mode == MOVE) {
        word invalid = 1ul << 63;
        CHECK(sc(SET, 0, 8, PTR(&invalid)), INVALID);
        invalid = 0;
        CHECK(sc(SET, 0, 8, PTR(&invalid)), INVALID);
        CHECK(sc(SET, 0, 8, 0), FAULT);
        CHECK(sc(GET, 0, 7, PTR(&invalid)), INVALID);
        CHECK(sc(GET, 0, 9, PTR(&invalid)), INVALID);
        CHECK(sc(GET, 0, 8, 0), FAULT);
        CHECK(sc(GETCPU, 0, 0, 0), 0);
        sample(1);
        byte short_mask = 2;
        CHECK(sc(SET, tid(), 1, PTR(&short_mask)), 0);
        sample(2);
        choose(tid(), 1 | (1ul << 63));
        report(tid(), tid());
    }
    number child = spawn(THREAD, stack + sizeof stack, worker);
    if (child <= 0)
        finish(__LINE__, child);
    await(1);
    sample(1);
    publish(2);
    if (mode == LEADER)
        finish(__LINE__, replace(image));
    if (mode == REFUSED) {
        await(3);
        sample(1);
        publish(4);
    }
    hold();
}
__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
