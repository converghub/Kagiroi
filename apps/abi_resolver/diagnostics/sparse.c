// AArch64 dynamic PIE. The writable PT_LOAD is larger than the usual
// executable window. Touch sparse points, including both partial pages.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
#define PTR(p) ((word)(p))
#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
#define MIB (1UL << 20)
#define LENGTH (639 * MIB + 271)
#define PAGE 4096UL
#define NORETURN __attribute__((noreturn))
enum { FORK = 1, EXEC = 2, CHILD_OK = 37 };

static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static NORETURN void leave(word code) {
    sc(94, code, 0, 0, 0);
    __builtin_trap();
}

// Keep this initialized word and the start of the array in one PT_LOAD.
// The builder also checks for a file prefix and a partial last page.
#define SEED 0x3571c28b46a91ed3UL
static volatile word guard = SEED;
static volatile byte pool[LENGTH];
static const unsigned points[] = {
    0, 1, PAGE - 1, PAGE, 2 * MIB - 1, 2 * MIB, 31 * MIB + 37, 255 * MIB,
    256 * MIB, 320 * MIB, 511 * MIB, 512 * MIB, 570 * MIB, 638 * MIB,
    LENGTH - 2 * PAGE, LENGTH - PAGE, LENGTH - 1
};
// Left untouched until after fork. The child writes the middle one first.
static const unsigned holes[] = {71 * MIB + 31, 333 * MIB + 7, 629 * MIB + 47};

static number verify(byte base) {
    if (guard != (SEED ^ base))
        return 1;
    for (word i = 0; i < COUNT(points); ++i)
        if (pool[points[i]] != (base ? base + i : 0))
            return 2 + i;
    return 0;
}

static number paint(byte base) {
    guard = SEED ^ base;
    for (word i = 0; i < COUNT(points); ++i)
        pool[points[i]] = base + i;
    return verify(base);
}

static number gaps(byte base) {
    for (word i = 0; i < COUNT(holes); ++i) {
        if (pool[holes[i]] != (base ? base + i : 0))
            return 20 + i;
        if (pool[holes[i] - 1] || pool[holes[i] + 1])
            return 23 + i;
    }
    return 0;
}

static NORETURN void finish(byte mode, number status, number error, number detail) {
    number out[8] = {mode, LENGTH, COUNT(points), COUNT(holes), !!(mode & EXEC), status,
                     error, detail};
    number sent = sc(64, 1, PTR(out), sizeof out, 0);
    leave(error || sent != sizeof out);
}

static number pid(void) { return sc(172, 0, 0, 0, 0); }

// Exec preserves the caller's pid and environment. It must not preserve
// either the initialized word we changed or any populated anonymous page.
static number replace(char **argv, byte mode, number id) {
    char text[24], selector[2] = {'0' + mode, 0};
    char *p = text + sizeof text;
    *--p = 0;
    do {
        *--p = '0' + id % 10;
        id /= 10;
    } while (id);
    char *args[] = {argv[0], selector, p, 0};
    return sc(221, PTR(argv[0]), PTR(args), PTR(argv + 2), 0);
}

static int same_pid(const char *p, number id) {
    const char *end = p;
    while (*end && end - p < 20)
        ++end;
    if (id <= 0 || *end)
        return 0;
    do {
        if (end == p || *--end != '0' + id % 10)
            return 0;
        id /= 10;
    } while (id);
    return p == end;
}

static NORETURN void child(byte mode, char **argv, number parent) {
    number me = pid();
    if (me <= 0 || me == parent)
        leave(60);
    number rc = verify(32);
    if (rc)
        leave(60 + rc);
    if (pool[holes[0]] || pool[holes[2]])
        leave(80);
    pool[holes[1]] = 161;
    pool[holes[0]] = 160;
    pool[holes[2]] = 162;
    rc = paint(96);
    if (rc)
        leave(80 + rc);
    rc = gaps(160);
    if (rc)
        leave(80 + rc);
    if (mode & EXEC) {
        replace(argv, mode, me);
        leave(110);
    }
    leave(CHILD_OK);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    byte mode = 0;
    number me = pid(), rc;
    if (argc == 3) {
        mode = argv[1][0] - '0';
        if ((mode != EXEC && mode != (FORK | EXEC)) || argv[1][1] || !same_pid(argv[2], me))
            leave(111);
        rc = verify(0);
        if (!rc)
            rc = gaps(0);
        if (!rc)
            rc = paint(192);
        if (mode & FORK)
            leave(rc ? 120 + rc : CHILD_OK);
        finish(mode, 0, rc ? 8 : 0, rc);
    }
    if (argc != 1 || me <= 0 || sc(63, 0, PTR(&mode), 1, 0) != 1 || mode > (FORK | EXEC))
        leave(112);
    rc = verify(0);
    if (rc)
        finish(mode, 0, 1, rc);
    rc = paint(32);
    if (rc)
        finish(mode, 0, 2, rc);
    int status = 0;
    if (mode & FORK) {
        number id = sc(220, 17, 0, 0, 0); // SIGCHLD, private address space
        if (!id)
            child(mode, argv, me);
        if (id < 0 || id == me)
            finish(mode, 0, 3, id);
        do {
            rc = sc(260, id, PTR(&status), 0, 0);
        } while (rc == -4);
        if (rc != id || status != CHILD_OK << 8)
            finish(mode, status, 4, rc == id ? 0 : rc);
    }
    rc = verify(32);
    if (rc)
        finish(mode, status, 5, rc);
    rc = gaps(0);
    if (rc)
        finish(mode, status, 6, rc);
    if (mode == EXEC)
        finish(mode, status, 7, replace(argv, mode, me));
    finish(mode, status, 0, 0);
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
