// Linux AArch64, no libc. The launcher sets a high hard RLIMIT_NOFILE.
// Only the issuer writes the 8-word result. A vfork child uses its own
// stack and a private pipe, both before and after replacing its image.
typedef unsigned long word;
typedef long number;
typedef struct { word soft, hard; } limits;
typedef struct { word dev, ino; unsigned mode, links, uid, gid; word rdev, rest[11]; } info;
typedef struct { number out[8], to; } report;
#define PTR(x) ((word)(x))
#define NEVER __attribute__((noreturn))
#define CHECK(expr, expected) do { number seen_ = (expr); \
    if (seen_ != (number)(expected)) fail(r, __LINE__, seen_); } while (0)

enum {
    EVENTFD = 19, DUP3 = 24, FCNTL = 25, OPENAT = 56, CLOSE = 57, PIPE2 = 59,
    READ = 63, WRITE = 64, FSTAT = 80, EXIT = 93, GETLIMIT = 163, SETLIMIT = 164,
    EXECVE = 221, WAIT4 = 260, CLOSE_RANGE = 436, NOFILE = 7,
    GETFD = 1, SETFD = 2, GETFL = 3, SETFL = 4, RDWR = 2, NONBLOCK = 0x800,
    CLOEXEC = 0x80000, RANGE_CLOEXEC = 4, INTR = 4, BADFD = 9, AGAIN = 11,
    DEV_NULL = 0x103, DEV_ZERO = 0x105,
    VFORK_CHILD = 0x4111, RESULT = 60, LOW = 120, BASE = 4096, HIGH = 6144, LIMIT = 8192
};
_Static_assert(sizeof(((report *)0)->out) == 64 && sizeof(limits) == 16 && sizeof(info) == 128 &&
               __builtin_offsetof(info, mode) == 16 && __builtin_offsetof(info, rdev) == 32 &&
               __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "AArch64 LP64 little endian");

static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static void init(report *r, number to, number mode) {
    for (int i = 0; i < 8; ++i)
        r->out[i] = 0;
    r->out[2] = mode;
    r->to = to;
}
static NEVER void done(report *r) {
    number sent = sc(WRITE, r->to, PTR(r->out), sizeof r->out, 0);
    sc(EXIT, sent == sizeof r->out ? !!r->out[0] : 2, 0, 0, 0);
    __builtin_trap();
}
static NEVER void fail(report *r, number line, number actual) {
    r->out[0] = line;
    r->out[1] = actual;
    done(r);
}

static void check_limit(report *r, word soft) {
    limits current;
    CHECK(sc(GETLIMIT, NOFILE, PTR(&current), 0, 0), 0);
    CHECK(current.soft, soft);
    CHECK(current.hard, 1 << 20);
}

static number ctl(number fd, word cmd, word arg) { return sc(FCNTL, fd, cmd, arg, 0); }
static number mark(number fd) { return ctl(fd, GETFD, 0); }
static number flags(number fd) {
    number f = ctl(fd, GETFL, 0);
    return f < 0 ? f : f & (3 | NONBLOCK | CLOEXEC);
}
static void drop(report *r, number fd) {
    CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    CHECK(mark(fd), -BADFD);
}
static void copy(report *r, number from, number to, int marked) {
    CHECK(mark(to), -BADFD);
    CHECK(sc(DUP3, from, to, marked ? CLOEXEC : 0, 0), to);
    CHECK(mark(to), marked);
}

static number device(report *r, const char *path) {
    number fd = sc(OPENAT, -100, PTR(path), RDWR | CLOEXEC, 0);
    if (fd < 3 || fd >= RESULT)
        fail(r, __LINE__, fd);
    CHECK(mark(fd), 1);
    CHECK(flags(fd), RDWR);
    return fd;
}

static number expect_device(report *r, number fd, number minor, number status) {
    info stat;
    CHECK(sc(FSTAT, fd, PTR(&stat), 0, 0), 0);
    CHECK(stat.mode & 0170000, 0020000);
    CHECK(stat.rdev, minor);
    CHECK(flags(fd), RDWR | status);
    word value = 1234;
    CHECK(sc(READ, fd, PTR(&value), sizeof value, 0), minor == DEV_NULL ? 0 : sizeof value);
    CHECK(value, minor == DEV_NULL ? 1234 : 0);
    return stat.rdev;
}

static number counter(report *r, word value) {
    number fd = sc(EVENTFD, value, NONBLOCK | CLOEXEC, 0, 0);
    if (fd < 3 || fd >= RESULT)
        fail(r, __LINE__, fd);
    CHECK(mark(fd), 1);
    CHECK(flags(fd), RDWR | NONBLOCK);
    return fd;
}
static void add(report *r, number fd, word value) {
    CHECK(sc(WRITE, fd, PTR(&value), sizeof value, 0), sizeof value);
}
static number take(report *r, number fd) {
    word value;
    CHECK(flags(fd), RDWR | NONBLOCK);
    CHECK(sc(READ, fd, PTR(&value), sizeof value, 0), sizeof value);
    return value;
}
static void empty(report *r, number fd) {
    word value;
    CHECK(flags(fd), RDWR | NONBLOCK);
    CHECK(sc(READ, fd, PTR(&value), sizeof value, 0), -AGAIN);
}

static NEVER void replace(report *r, char **argv, char *mode) {
    char *args[] = {argv[0], mode, 0};
    fail(r, __LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
}

typedef struct { char **argv; number mode; } launch;
static unsigned char __attribute__((aligned(16))) stack[65536];

// CLONE_VM | CLONE_VFORK | SIGCHLD, no CLONE_FILES. The child branches
// directly to its own stack frame and exits by syscall on every failure.
static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(launch *), launch *arg) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static NEVER void child(launch *start) {
    report local, *r = &local;
    init(r, RESULT, start->mode);
    copy(r, BASE, LOW, 0);
    copy(r, LOW, HIGH, 0);
    copy(r, BASE, HIGH+1, !start->mode);
    CHECK(mark(BASE+1), 1);
    if (start->mode == 0) {
        // Clear a flag inherited from the parent and set a different one.
        CHECK(ctl(BASE+1, SETFD, 0), 0);
        CHECK(ctl(BASE+2, SETFD, 1), 0);
        drop(r, BASE);
        CHECK(mark(BASE+1), 0);
        CHECK(mark(BASE+2), 1);
        CHECK(mark(BASE+3), 0);
        expect_device(r, HIGH, DEV_ZERO, 0);
        replace(r, start->argv, "0");
    }
    CHECK(sc(CLOSE_RANGE, BASE, BASE+1, 0, 0), 0);
    CHECK(mark(BASE), -BADFD);
    CHECK(mark(BASE+1), -BADFD);
    CHECK(sc(CLOSE_RANGE, BASE+3, HIGH-1, RANGE_CLOEXEC, 0), 0);
    CHECK(sc(CLOSE_RANGE, HIGH+1, HIGH+1, RANGE_CLOEXEC, 0), 0);
    CHECK(mark(BASE+2), 0);
    CHECK(mark(BASE+3), 1);
    CHECK(mark(HIGH), 0);
    CHECK(mark(HIGH+1), 1);
    add(r, HIGH, 25);
    replace(r, start->argv, "1");
}

static NEVER void replaced_child(report *r, number mode) {
    CHECK(mark(BASE), -BADFD);
    CHECK(mark(LOW), 0);
    CHECK(mark(HIGH), 0);
    CHECK(mark(HIGH+1), -BADFD);
    if (mode == 0) {
        CHECK(mark(BASE+1), 0);
        CHECK(mark(BASE+2), -BADFD);
        CHECK(mark(BASE+3), 0);
        expect_device(r, LOW, DEV_ZERO, 0);
        CHECK(ctl(LOW, SETFL, NONBLOCK), 0);
        expect_device(r, BASE+1, DEV_ZERO, NONBLOCK);
        expect_device(r, BASE+3, DEV_ZERO, NONBLOCK);
        r->out[3] = expect_device(r, HIGH, DEV_ZERO, NONBLOCK);
        r->out[4] = flags(BASE+3);
    } else {
        CHECK(mark(BASE+1), -BADFD);
        CHECK(mark(BASE+2), 0);
        CHECK(mark(BASE+3), -BADFD);
        CHECK(r->out[3] = take(r, LOW), 42);
        empty(r, HIGH);
        add(r, BASE+2, 73);
        r->out[4] = flags(HIGH);
    }
    r->out[5] = mark(HIGH+1);
    done(r);
}

static void exercise(report *r, char **argv, number mode) {
    number source = mode ? counter(r, 17) : device(r, "/dev/zero");
    for (int i = 0; i < 4; ++i)
        copy(r, source, BASE+i, i == 1);
    drop(r, source);

    int p[2] = {-1, -1};
    CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    if (p[0] < 3 || p[0] >= RESULT || p[1] < 3 || p[1] >= RESULT || p[0] == p[1])
        fail(r, __LINE__, p[0]);
    copy(r, p[1], RESULT, 0);
    drop(r, p[1]);

    launch start = {argv, mode};
    number id = spawn(VFORK_CHILD, stack + sizeof stack, child, &start);
    if (id <= 0)
        fail(r, __LINE__, id);
    drop(r, RESULT);
    int status = -1;
    number got;
    do {
        got = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (got == -INTR);
    CHECK(got, id);
    if (status != 0 && status != 256)
        fail(r, __LINE__, status);
    CHECK(sc(READ, p[0], PTR(r->out), sizeof r->out, 0), sizeof r->out);
    unsigned char extra;
    CHECK(sc(READ, p[0], PTR(&extra), 1, 0), 0);
    drop(r, p[0]);
    CHECK(status, !!r->out[0] << 8);
    if (r->out[0])
        done(r);
    CHECK(r->out[2], mode);
    CHECK(r->out[3], mode ? 42 : DEV_ZERO);
    CHECK(r->out[4], RDWR | NONBLOCK);
    CHECK(r->out[5], -BADFD);
    CHECK(r->out[6], 0);
    CHECK(r->out[7], 0);

    // The child changed only its own descriptor numbers, but an open
    // description's status and counter updates must reach the parent.
    CHECK(mark(LOW), -BADFD);
    CHECK(mark(HIGH), -BADFD);
    CHECK(mark(HIGH+1), -BADFD);
    for (int i = 0; i < 4; ++i) {
        CHECK(mark(BASE+i), i == 1);
        CHECK(flags(BASE+i), RDWR | NONBLOCK);
        if (!mode)
            expect_device(r, BASE+i, DEV_ZERO, NONBLOCK);
    }
    r->out[6] = mark(BASE+1);
    if (mode) {
        CHECK(r->out[7] = take(r, BASE), 73);
        empty(r, BASE+2);
    } else {
        r->out[7] = flags(BASE);
    }
    for (int i = 0; i < 4; ++i)
        drop(r, BASE+i);
}

// Five objects, including two initially identical /dev/zero opens and
// two different counters. Each has a surviving alias 31 bits from its
// base, followed by aliases in a new window. The middle window crosses
// 5119/5120. The last survivor sits exactly at the soft limit minus one.
enum { ZERO_A, ZERO_B, SINK, COUNT_A, COUNT_B, GROUPS };
static const int bases[] = {4096, 5089, 8128};
static const int first[] = {ZERO_A, COUNT_A, COUNT_B};
static const int starts[] = {0, 8, 15, 24, 31, 36};

static void populate(report *r, char **argv) {
    number src[GROUPS];
    src[ZERO_A] = device(r, "/dev/zero");
    src[ZERO_B] = device(r, "/dev/zero");
    src[SINK] = device(r, "/dev/null");
    src[COUNT_A] = counter(r, 101);
    src[COUNT_B] = counter(r, 201);
    for (int b = 0; b < 3; ++b) {
        int base = bases[b];
        for (int j = 0; j < 6; ++j) {
            int offset = starts[j];
            for (int i = 0; i < GROUPS; ++i) {
                int group = (first[b]+i) % GROUPS;
                copy(r, src[group], base+offset+i, offset == 8);
            }
        }
        copy(r, src[first[b]], base+63, 0);
        CHECK(sc(CLOSE_RANGE, base+15, base+19, 0, 0), 0);
        CHECK(sc(CLOSE_RANGE, base+24, base+28, RANGE_CLOEXEC, 0), 0);
        for (int i = 0; i < GROUPS; ++i) {
            CHECK(mark(base+15+i), -BADFD);
            CHECK(mark(base+24+i), 1);
        }
    }
    for (int i = 0; i < GROUPS; ++i)
        drop(r, src[i]);
    replace(r, argv, "2");
}

static int survives(int b, int offset) {
    if (offset == 63)
        return first[b];
    if (offset < 5)
        return (first[b]+offset) % GROUPS;
    if (offset >= 31 && offset <= 40)
        return (first[b]+offset-31) % GROUPS;
    return -1;
}

static void after_sparse(report *r) {
    number next[2] = {101, 201};
    CHECK(flags(4096), RDWR);
    CHECK(flags(4097), RDWR);
    CHECK(ctl(4096, SETFL, NONBLOCK), 0);
    for (int b = 0; b < 3; ++b) {
        for (int offset = 0; offset < 64; ++offset) {
            int fd = bases[b]+offset, group = survives(b, offset);
            if (group < 0) {
                CHECK(mark(fd), -BADFD);
                ++r->out[4];
                continue;
            }
            CHECK(mark(fd), 0);
            ++r->out[3];
            if (group < COUNT_A) {
                number minor = group == SINK ? DEV_NULL : DEV_ZERO;
                r->out[5] += expect_device(r, fd, minor, group == ZERO_A ? NONBLOCK : 0);
            } else {
                int k = group - COUNT_A;
                CHECK(take(r, fd), next[k]);
                empty(r, fd);
                add(r, fd, fd);
                next[k] = fd;
            }
            drop(r, fd);
        }
    }
    CHECK(r->out[3], 48);
    CHECK(r->out[4], 144);
    CHECK(r->out[5], 19 * DEV_ZERO + 9 * DEV_NULL);
    CHECK(r->out[6] = next[0], 8168);
    CHECK(r->out[7] = next[1], 8191);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    report local, *r = &local;
    if (argc == 2) {
        int mode = argv[1][0] - '0';
        init(r, mode == 2 ? 1 : RESULT, mode);
        CHECK(mode >= 0 && mode <= 2 && !argv[1][1], 1);
        check_limit(r, LIMIT);
        if (mode != 2)
            replaced_child(r, mode);
        after_sparse(r);
        done(r);
    }
    init(r, 1, -1);
    CHECK(argc, 1);
    unsigned char mode = 255;
    CHECK(sc(READ, 0, PTR(&mode), 1, 0), 1);
    if (mode > 2)
        fail(r, __LINE__, mode);
    r->out[2] = mode;
    check_limit(r, 1024);
    limits next = {LIMIT, 1 << 20};
    CHECK(sc(SETLIMIT, NOFILE, PTR(&next), 0, 0), 0);
    check_limit(r, LIMIT);
    if (mode == 2)
        populate(r, argv);
    exercise(r, argv, mode);
    done(r);
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
