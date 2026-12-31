// AArch64 Linux. The leader writes one 64-byte packet. No clocks, pids,
// allocation choices or machine-dependent pipe capacities in a success row.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
typedef struct { word soft, hard; } limits;
typedef struct { unsigned events, pad; word data; } event;
typedef struct { word dev, ino; unsigned mode, links, uid, gid; word rdev, rest[11]; } fileinfo;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    EVENTFD = 19, EPOLL_CREATE1 = 20, EPOLL_CTL = 21, EPOLL_PWAIT = 22,
    DUP = 23, DUP3 = 24, FCNTL = 25, TRUNCATE = 46, ALLOCATE = 47,
    OPENAT = 56, CLOSE = 57, PIPE2 = 59, SEEK = 62, READ = 63, WRITE = 64,
    PREAD = 67, PWRITE = 68, FSTAT = 80, EXIT = 93, EXIT_GROUP = 94,
    NANOSLEEP = 101, CLOCK_GETTIME = 113, GETLIMIT = 163, SETLIMIT = 164,
    GETPID = 172, CLONE = 220, EXECVE = 221, WAIT4 = 260, MEMFD = 279,
    NOFILE = 7, SIGCHLD = 17, NONBLOCK = 0x800, APPEND = 0x400, CLOEXEC = 0x80000,
    DUPFD = 0, GETFD = 1, GETFL = 3, SETFL = 4, PIPE_SZ = 1032,
    IN = 1, ADD = 1, SET = 0, CUR = 1, END = 2, ERR_BAD_FD = 9, AGAIN = 11
};

static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static number out[8], sink = 1;
_Static_assert(sizeof(out) == 64 && sizeof(limits) == 16 && sizeof(event) == 16 &&
               sizeof(fileinfo) == 128 && __builtin_offsetof(fileinfo, mode) == 16 &&
               __builtin_offsetof(fileinfo, rdev) == 32 && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__,
               "Linux AArch64 LP64 little endian");

static NEVER void quit(word status) {
    sc(EXIT_GROUP, status, 0, 0, 0);
    __builtin_trap();
}

static NEVER void finish(void) {
    number n = sc(WRITE, sink, PTR(out), sizeof out, 0);
    quit(n == sizeof out ? !!out[0] : 2);
}

static NEVER void fail(number line, number actual) {
    out[0] = line;
    out[1] = actual;
    finish();
}

#define CHECK(expr, expected) do { number value_ = (expr); \
    if (value_ != (number)(expected)) fail(__LINE__, value_); } while (0)
#define VALID(fd) do { if ((fd) < 3) fail(__LINE__, fd); } while (0)

static word now(void) {
    word ts[2];
    CHECK(sc(CLOCK_GETTIME, 1, PTR(ts), 0, 0), 0);
    if (ts[1] >= 1000000000UL)
        fail(__LINE__, ts[1]);
    return ts[0] * 1000000000UL + ts[1];
}

static void pause(void) {
    word ts[2] = {0, 1000000};
    number rc = sc(NANOSLEEP, PTR(ts), 0, 0, 0);
    if (rc && rc != -4)
        fail(__LINE__, rc);
}

static number ctl(number fd, word op, word arg) { return sc(FCNTL, fd, op, arg, 0); }
static number flags(number fd) {
    number f = ctl(fd, GETFL, 0);
    return f < 0 ? f : f & (3 | NONBLOCK | APPEND | CLOEXEC);
}
static void pipe(int p[2], word f) {
    CHECK(sc(PIPE2, PTR(p), f, 0, 0), 0);
    VALID(p[0]);
    VALID(p[1]);
    CHECK(p[0] != p[1], 1);
}
static limits current(void) {
    limits pair;
    CHECK(sc(GETLIMIT, NOFILE, PTR(&pair), 0, 0), 0);
    return pair;
}
static void lower(void) {
    limits pair = current();
    if (pair.soft <= 64 || pair.soft > pair.hard)
        fail(__LINE__, pair.soft);
    pair.soft = 64;
    CHECK(sc(SETLIMIT, NOFILE, PTR(&pair), 0, 0), 0);
    limits got = current();
    CHECK(got.soft, 64);
    CHECK(got.hard, pair.hard);
}

// Carry the numbers actually allocated by this process across exec.
static void encode(char slot[3], number fd) {
    if (fd < 3 || fd >= 64)
        fail(__LINE__, fd);
    slot[0] = '0' + fd / 10;
    slot[1] = '0' + fd % 10;
    slot[2] = 0;
}
static number decode(const char *s) {
    if (s[0] < '0' || s[0] > '6' || s[1] < '0' || s[1] > '9' || s[2])
        return -1;
    number n = (s[0] - '0') * 10 + s[1] - '0';
    return n >= 3 && n < 64 ? n : -1;
}
static NEVER void again(char **argv, number a, number b) {
    char first[3], second[3], report[3];
    encode(first, a);
    encode(second, b);
    char *args[] = {argv[0], "0", first, second, 0, 0};
    if (sink != 1) {
        encode(report, sink);
        args[1] = "2";
        args[4] = report;
    }
    fail(__LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
}

static NEVER void low_exec(char **argv) {
    number zero = sc(OPENAT, -100, PTR("/dev/zero"), NONBLOCK, 0);
    VALID(zero);
    number count = sc(EVENTFD, 37, NONBLOCK, 0, 0);
    VALID(count);
    CHECK(ctl(zero, GETFD, 0), 0);
    CHECK(ctl(count, GETFD, 0), 0);
    lower();
    again(argv, zero, count);
}

static void low_return(number zero, number count) {
    CHECK(current().soft, 64);
    CHECK(ctl(zero, GETFD, 0), 0);
    CHECK(ctl(count, GETFD, 0), 0);
    fileinfo zs, es;
    CHECK(sc(FSTAT, zero, PTR(&zs), 0, 0), 0);
    CHECK(sc(FSTAT, count, PTR(&es), 0, 0), 0);
    CHECK(out[2] = zs.mode & 0170000, 0020000);
    CHECK(zs.rdev, 0x105);
    // Include the anonymous inode type in the Linux/guest comparison.
    out[3] = es.mode & 0170000;
    CHECK(out[4] = flags(zero), NONBLOCK);
    CHECK(out[5] = flags(count), 2 | NONBLOCK);
    word data = ~0UL;
    CHECK(sc(READ, zero, PTR(&data), 8, 0), 8);
    CHECK(out[6] = data, 0);
    CHECK(sc(READ, count, PTR(&data), 8, 0), 8);
    CHECK(out[7] = data, 37);
}

static void retained(void) {
    int p[2], other[2];
    pipe(p, NONBLOCK);
    pipe(other, NONBLOCK);
    number high = ctl(p[0], DUPFD, 64);
    CHECK(high, 64);
    number ep = sc(EPOLL_CREATE1, 0, 0, 0, 0);
    VALID(ep);
    event tag = {IN, 0, 0x13579bdf2468ace0UL}, seen = {0, 0, 0};
    CHECK(sc(EPOLL_CTL, ep, ADD, high, PTR(&tag)), 0);
    CHECK(sc(EPOLL_PWAIT, ep, PTR(&seen), 1, 0), 0);
    number before = ctl(high, PIPE_SZ, 0);
    if (before <= 0)
        fail(__LINE__, before);
    lower();
    CHECK(out[2] = sc(DUP3, other[0], high, 0, 0), -ERR_BAD_FD);
    number after = ctl(high, PIPE_SZ, 0);
    out[3] = after > 0 && after == before;
    CHECK(sc(WRITE, p[1], PTR("K"), 1, 0), 1);
    out[4] = sc(EPOLL_PWAIT, ep, PTR(&seen), 1, 0);
    out[5] = seen.events;
    out[6] = seen.data;
    if (!out[3])
        fail(__LINE__, after);
    CHECK(out[4], 1);
    CHECK(out[5], IN);
    CHECK(out[6], tag.data);
    CHECK(flags(high), NONBLOCK);
    byte c = 0;
    CHECK(sc(READ, high, PTR(&c), 1, 0), 1);
    CHECK(out[7] = c, 'K');
    CHECK(sc(EPOLL_PWAIT, ep, PTR(&seen), 1, 0), 0);
}

// The fork child returns a packet over its own pipe after re-exec. Only
// the parent emits the packet, after checking changes made by its child.
static void alias_return(number fd, number other) {
    CHECK(out[2] = flags(fd), NONBLOCK);
    CHECK(flags(other), NONBLOCK);
    byte c;
    CHECK(out[3] = sc(READ, other, PTR(&c), 1, 0), -AGAIN);
    CHECK(ctl(fd, SETFL, NONBLOCK | APPEND), 0);
    CHECK(out[4] = flags(other), NONBLOCK | APPEND);
}

static void aliases(char **argv) {
    int p[2], report[2];
    pipe(p, 0);
    number alias = sc(DUP, p[0], 0, 0, 0);
    VALID(alias);
    CHECK(flags(alias), 0);
    pipe(report, NONBLOCK);
    number child = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (child < 0)
        fail(__LINE__, child);
    if (!child) {
        sink = report[1];
        CHECK(sc(CLOSE, report[0], 0, 0, 0), 0);
        CHECK(ctl(alias, SETFL, NONBLOCK), 0);
        CHECK(flags(p[0]), NONBLOCK);
        again(argv, p[0], alias);
    }
    CHECK(sc(CLOSE, report[1], 0, 0, 0), 0);
    int status = -1, woke = 0;
    word stop = now() + 1600000000UL;
    for (word n = 0;; n++) {
        number rc = sc(WAIT4, child, PTR(&status), 1, 0);
        if (rc == child)
            break;
        if (rc && rc != -4)
            fail(__LINE__, rc);
        if (n >= (woke ? 2600 : 2200) || now() >= stop) {
            if (woke || n >= 2600)
                fail(__LINE__, rc);
            // Wake a broken blocking read, but never accept that outcome.
            CHECK(sc(WRITE, p[1], PTR("!"), 1, 0), 1);
            woke = 1;
            stop = now() + 500000000UL;
        }
        pause();
    }
    if (status && status != 256)
        fail(__LINE__, status);
    CHECK(sc(READ, report[0], PTR(out), sizeof out, 0), sizeof out);
    CHECK(status, !!out[0] << 8);
    if (out[0])
        finish();
    CHECK(woke, 0);
    CHECK(out[5] = flags(p[0]), NONBLOCK | APPEND);
    CHECK(flags(alias), NONBLOCK | APPEND);
    CHECK(flags(p[1]), 1);
    CHECK(ctl(alias, SETFL, 0), 0);
    CHECK(out[6] = flags(p[0]), 0);
    CHECK(sc(WRITE, p[1], PTR("A"), 1, 0), 1);
    byte c;
    CHECK(sc(READ, alias, PTR(&c), 1, 0), 1);
    CHECK(out[7] = c, 'A');
}

static number memory(void) {
    number fd = sc(MEMFD, PTR("offsets"), 1, 0, 0);
    VALID(fd);
    return fd;
}

static void positions(void) {
    number fd = memory();
    number alias = sc(DUP, fd, 0, 0, 0);
    VALID(alias);
    CHECK(sc(WRITE, fd, PTR("abcdef"), 6, 0), 6);
    CHECK(sc(SEEK, alias, 2, SET, 0), 2);
    CHECK(ctl(alias, SETFL, APPEND), 0);
    CHECK(out[2] = flags(fd), 2 | APPEND);
    CHECK(out[3] = sc(PWRITE, fd, PTR("gh"), 2, 0), 2);
    CHECK(out[4] = sc(SEEK, alias, 0, CUR, 0), 2);
    CHECK(sc(ALLOCATE, alias, 0, 1, 2), 0);
    CHECK(sc(SEEK, fd, 0, CUR, 0), 2);
    CHECK(out[5] = sc(SEEK, fd, 0, END, 0), 8);
    byte buf[9];
    CHECK(sc(PREAD, alias, PTR(buf), sizeof buf, 0), 8);
    for (word i = 0; i < 8; i++)
        CHECK(buf[i], "abcdefgh"[i]);
    CHECK(sc(TRUNCATE, alias, 3, 0, 0), 0);
    CHECK(out[6] = sc(SEEK, fd, 0, CUR, 0), 8);
    CHECK(sc(READ, alias, PTR(buf), 1, 0), 0);
    CHECK(out[7] = sc(SEEK, fd, 0, END, 0), 3);
}

// Two readers consume one byte each per iteration. A third worker skips
// one byte at a time with a relative seek. Each returned new position must
// correspond exactly to the skipped byte. The leader only observes f_pos.
enum { THREAD = 0x10f00, STACK = 65536, ROUNDS = 8, STEPS = 8, WORKERS = 3,
       EACH = ROUNDS * STEPS, TOTAL = WORKERS * EACH };
_Static_assert(TOTAL <= 255, "one unique byte per position");
static byte __attribute__((aligned(16))) stacks[WORKERS][STACK];
static number fds[WORKERS];
static byte marks[WORKERS][EACH];
static word gate, stage[WORKERS], cutoff, error;

static word load(word *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static void store(word *p, word v) { __atomic_store_n(p, v, __ATOMIC_RELEASE); }

static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(word), word index) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static NEVER void stop_worker(word line, number actual) {
    if (line) {
        word first = 0, pair = line << 32 | (unsigned)actual;
        __atomic_compare_exchange_n(&error, &first, pair, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
    }
    sc(EXIT, !!line, 0, 0, 0);
    __builtin_trap();
}

static NEVER void worker(word index) {
    number fd = fds[index];
    store(&stage[index], 1);
    for (word round = 1; round <= ROUNDS; round++) {
        while (load(&gate) != round) {
            if (load(&error))
                stop_worker(0, 0);
            number rc = sc(124, 0, 0, 0, 0); // sched_yield
            if (rc)
                stop_worker(__LINE__, rc);
        }
        for (word j = 0; j < STEPS; j++) {
            number position;
            if (index == WORKERS - 1) {
                position = sc(SEEK, fd, 1, CUR, 0);
            } else {
                byte c = 0;
                number rc = sc(READ, fd, PTR(&c), 1, 0);
                if (rc != 1)
                    stop_worker(__LINE__, rc);
                position = c;
            }
            if (position < 1 || position > TOTAL)
                stop_worker(__LINE__, position);
            marks[index][(round - 1) * STEPS + j] = position;
        }
        store(&stage[index], round + 1);
    }
    stop_worker(0, 0);
}

static void rendezvous(word target) {
    for (word i = 0; i < WORKERS; i++) {
        for (word n = 0; load(&stage[i]) != target; n++) {
            word e = load(&error);
            if (e)
                fail(e >> 32, (int)e);
            if (n >= 2300 || now() >= cutoff)
                fail(__LINE__, load(&stage[i]));
            pause();
        }
    }
}

static void concurrent(void) {
    byte data[TOTAL], seen[TOTAL + 1];
    number tid[WORKERS];
    for (word i = 0; i < TOTAL; i++)
        data[i] = i + 1;
    for (word i = 0; i <= TOTAL; i++)
        seen[i] = 0;
    number original = memory();
    CHECK(sc(WRITE, original, PTR(data), TOTAL, 0), TOTAL);
    CHECK(sc(SEEK, original, 0, SET, 0), 0);
    number pid = sc(GETPID, 0, 0, 0, 0);
    if (pid <= 0)
        fail(__LINE__, pid);
    cutoff = now() + 2300000000UL;
    for (word i = 0; i < WORKERS; i++) {
        fds[i] = sc(DUP, original, 0, 0, 0);
        VALID(fds[i]);
    }
    for (word i = 0; i < WORKERS; i++) {
        tid[i] = spawn(THREAD, stacks[i] + STACK, worker, i);
        if (tid[i] <= 0 || tid[i] == pid)
            fail(__LINE__, tid[i]);
        for (word k = 0; k < i; k++)
            if (tid[k] == tid[i])
                fail(__LINE__, tid[i]);
    }
    rendezvous(1);
    number previous = 0;
    for (word round = 1; round <= ROUNDS; round++) {
        number end = round * STEPS * WORKERS;
        store(&gate, round);
        for (word j = 0; j < 2 * STEPS; j++) {
            number pos = sc(SEEK, original, 0, CUR, 0);
            if (pos < previous || pos > end)
                fail(__LINE__, pos);
            previous = pos;
            out[4]++;
        }
        rendezvous(round + 1);
        CHECK(sc(SEEK, original, 0, CUR, 0), end);
        previous = end;
    }
    for (word i = 0; i < WORKERS; i++) {
        for (word j = 0; j < EACH; j++) {
            byte pos = marks[i][j];
            if (!pos || pos > TOTAL || seen[pos]++)
                fail(__LINE__, pos);
            if ((word)(pos - 1) / (STEPS * WORKERS) != j / STEPS)
                fail(__LINE__, pos);
            if (j && pos <= marks[i][j - 1])
                fail(__LINE__, pos);
            out[i == WORKERS - 1 ? 3 : 2]++;
            out[5] += pos;
        }
    }
    for (word pos = 1; pos <= TOTAL; pos++)
        if (seen[pos] != 1)
            fail(__LINE__, pos);
    CHECK(out[2], 2 * EACH);
    CHECK(out[3], EACH);
    CHECK(out[4], 2 * EACH);
    CHECK(out[5], TOTAL * (TOTAL + 1) / 2);
    CHECK(out[6] = sc(SEEK, original, 0, CUR, 0), TOTAL);
    CHECK(out[7] = sc(READ, original, PTR(data), 1, 0), 0);
    if (now() >= cutoff)
        fail(__LINE__, -1);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 4 && argv[1][0] == '0' && !argv[1][1]) {
        number a = decode(argv[2]), b = decode(argv[3]);
        VALID(a);
        VALID(b);
        CHECK(a != b, 1);
        low_return(a, b);
    } else if (argc == 5 && argv[1][0] == '2' && !argv[1][1]) {
        sink = decode(argv[4]);
        if (sink < 3)
            quit(2);
        number a = decode(argv[2]), b = decode(argv[3]);
        VALID(a);
        VALID(b);
        CHECK(a != b && a != sink && b != sink, 1);
        alias_return(a, b);
    } else {
        CHECK(argc, 1);
        byte mode = 255;
        CHECK(sc(READ, 0, PTR(&mode), 1, 0), 1);
        switch (mode) {
        case 0: low_exec(argv);
        case 1: retained(); break;
        case 2: aliases(argv); break;
        case 3: positions(); break;
        case 4: concurrent(); break;
        default: fail(__LINE__, mode);
        }
    }
    finish();
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
