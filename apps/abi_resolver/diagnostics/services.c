// AArch64 Linux. Calls that supervisors, timers and file tools make outside
// ordinary reads and writes. One mode byte on stdin picks the group; one
// 64-byte packet on stdout holds the answers in order (word 0 is zero when
// the group ran to its end). No libc, no network traffic, and no numbers,
// ids or times in a row.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    EPOLL_CREATE1 = 20, EPOLL_CTL = 21, EPOLL_PWAIT = 22, DUP = 23,
    IOCTL = 29, MKDIRAT = 34, OPENAT = 56, CLOSE = 57, PIPE2 = 59,
    READ = 63, WRITE = 64, PPOLL = 73, READLINKAT = 78, TIMER_CREATE = 85, TIMER_SET = 86,
    TIMER_GET = 87, EXIT_GROUP = 94, NANOSLEEP = 101, CLOCK_GET = 113,
    FCNTL = 25, UNLINKAT = 35, LSEEK = 62, GETFD = 1, CLOEXEC = 0x80000,
    SETAFFINITY = 122, GETAFFINITY = 123,
    TIMES = 153, PRCTL = 167, SEMCTL = 191, SOCKET = 198, CLONE = 220,
    FADVISE = 223, WAIT4 = 260,
    CWD = -100, CREATE = 0100, EXCLUSIVE = 0200, TRUNCATE = 01000, NONBLOCK = 0x800,
    SET_SUBREAPER = 36, GET_SUBREAPER = 37, SIGCHLD = 17,
};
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
#define VALID(fd) do { if ((fd) < 3) fail(__LINE__, fd); } while (0)

// The name of a number of this process.
static const char *fd_name(number fd) {
    static char name[32] = "/proc/self/fd/";
    char *at = name + 14;
    if (fd >= 100) *at++ = '0' + fd / 100 % 10;
    if (fd >= 10) *at++ = '0' + fd / 10 % 10;
    *at++ = '0' + fd % 10;
    *at = 0;
    return name;
}
static number open(const char *name, word flags) {
    return sc(OPENAT, CWD, PTR(name), flags, 0600, 0);
}

// A directory that is already there, a mount's root included.
static void names(void) {
    static const char *const there[] = {"/", "/home", "/home/", "/tmp", "/proc", "/dev", "/run"};
    for (int i = 0; i < 7; i++)
        out[i + 1] = sc(MKDIRAT, CWD, PTR(there[i]), 0755, 0, 0);
}

// The write end of a pipe opened again by its name, as an output file is.
static void stream_name(void) {
    static const word flags[] = {1, 1 | CREATE, 1 | CREATE | TRUNCATE, 1 | CREATE | EXCLUSIVE};
    int p[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK, 0, 0, 0), 0);
    VALID(p[0]);
    for (int i = 0; i < 4; i++) {
        number fd = open(fd_name(p[1]), flags[i]);
        byte got = 0;
        if (fd >= 0) {
            CHECK(sc(WRITE, fd, PTR("x"), 1, 0, 0), 1);
            CHECK(sc(READ, p[0], PTR(&got), 1, 0, 0), 1);
            CHECK(sc(CLOSE, fd, 0, 0, 0, 0), 0);
        }
        out[i + 1] = fd >= 0 ? got : fd;
    }
}

// Either end of a pipe opened again to read and to write, as a tool that
// updates its output file in place opens it.
static void update_name(void) {
    int p[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK, 0, 0, 0), 0);
    VALID(p[0]);
    for (int i = 0; i < 2; i++) {
        number *got = out + 1 + 3 * i, fd = open(fd_name(p[!i]), 2 | CREATE | TRUNCATE);
        byte seen[2] = {0, 0};
        if (fd < 0) {
            got[0] = got[1] = got[2] = fd;
            continue;
        }
        got[0] = sc(FCNTL, fd, 3, 0, 0, 0) & 3;
        CHECK(sc(WRITE, fd, PTR("a"), 1, 0, 0), 1);
        CHECK(sc(READ, p[0], PTR(seen), 1, 0, 0), 1);
        CHECK(sc(WRITE, p[1], PTR("b"), 1, 0, 0), 1);
        CHECK(sc(READ, fd, PTR(seen + 1), 1, 0, 0), 1);
        got[1] = seen[0];
        got[2] = seen[1];
        CHECK(sc(CLOSE, fd, 0, 0, 0, 0), 0);
    }
    // The last writer's end is seen: no other was left behind.
    CHECK(sc(CLOSE, p[1], 0, 0, 0, 0), 0);
    out[7] = sc(READ, p[0], PTR(p), 1, 0, 0);
}

// Advice about a file's use never changes a byte; its checks are the answer.
static void advice(void) {
    int p[2];
    number fd = open("/proc/self/exe", 0);
    VALID(fd);
    CHECK(sc(PIPE2, PTR(p), 0, 0, 0, 0), 0);
    out[1] = sc(FADVISE, fd, 0, 0, 2, 0);
    out[2] = sc(FADVISE, fd, 0, 0, 6, 0);
    out[3] = sc(FADVISE, fd, 0, -1, 0, 0);
    out[4] = sc(FADVISE, p[0], 0, 0, 0, 0);
    out[5] = sc(FADVISE, 999, 0, 0, 0, 0);
    out[6] = sc(FADVISE, fd, 0, 0, 5, 0);
    number dir = open("/", 0);
    out[7] = sc(FADVISE, dir, 0, 0, 3, 0);
}

// The process that asked for them becomes the parent of orphans below it.
static void reaper(void) {
    int on = -1, status = 0;
    out[1] = sc(PRCTL, GET_SUBREAPER, PTR(&on), 0, 0, 0);
    out[2] = on;
    out[3] = sc(PRCTL, SET_SUBREAPER, 1, 0, 0, 0);
    if (out[3])
        return;
    CHECK(sc(PRCTL, GET_SUBREAPER, PTR(&on), 0, 0, 0), 0);
    out[4] = on;
    int p[2];
    CHECK(sc(PIPE2, PTR(p), 0, 0, 0, 0), 0);
    number child = sc(CLONE, SIGCHLD, 0, 0, 0, 0);
    if (child == 0) {
        on = -1;
        sc(PRCTL, GET_SUBREAPER, PTR(&on), 0, 0, 0);
        if (sc(CLONE, SIGCHLD, 0, 0, 0, 0) == 0) {
            byte go;
            // Wait until the parent between is gone.
            sc(CLOSE, p[1], 0, 0, 0, 0);
            sc(READ, p[0], PTR(&go), 1, 0, 0);
            sc(EXIT_GROUP, 7, 0, 0, 0, 0);
        }
        sc(EXIT_GROUP, on == 0 ? 3 : 4, 0, 0, 0, 0);
    }
    CHECK(sc(WAIT4, child, PTR(&status), 0, 0, 0), child);
    out[5] = status;
    out[6] = sc(WAIT4, -1, PTR(&status), 1, 0, 0);
    CHECK(sc(CLOSE, p[1], 0, 0, 0, 0), 0);
    number orphan = sc(WAIT4, -1, PTR(&status), 0, 0, 0);
    out[7] = orphan > 0 && orphan != child ? status : orphan;
}

// Tables of System V semaphores: their limits, and their use so far.
static void totals(void) {
    int info[10] = {0};
    number top = sc(SEMCTL, 0, 0, 19, PTR(info), 0);
    out[1] = top < 0 ? top : 0;
    if (top < 0)
        return;
    out[2] = info[4] > 0;
    top = sc(SEMCTL, 0, 0, 3, PTR(info), 0);
    out[3] = top < 0 ? top : 0;
    out[4] = info[8];
}

// The CPU time of a process that has just started, in hundredths of a second.
static void spent(void) {
    word used[4] = {-1, -1, -1, -1};
    out[1] = sc(TIMES, PTR(used), 0, 0, 0, 0) != 0;
    out[2] = used[0] < 50 && used[1] < 50;
    out[3] = used[2] + used[3];
}

// The addressed interfaces of a host without a network, by size and by copy.
static void interfaces(void) {
    byte room[400];
    struct { int len, pad; word at; } list = {0, 0, 0};
    number fd = sc(SOCKET, 2, 2, 0, 0, 0);
    VALID(fd);
    out[1] = sc(IOCTL, fd, 0x8912, PTR(&list), 0, 0);
    out[2] = list.len % 40;
    list.len = sizeof room;
    list.at = PTR(room);
    out[3] = sc(IOCTL, fd, 0x8912, PTR(&list), 0, 0);
    out[4] = list.len % 40;
}

// Any processor of the mask is a valid choice; one that is not there is none.
static void processors(void) {
    word mask = 0, all = 0;
    number bytes = sc(GETAFFINITY, 0, 8, PTR(&all), 0, 0);
    out[1] = bytes == 8 && all;
    for (int i = 0; i < 64; i++) {
        mask = 1ul << i;
        number rc = sc(SETAFFINITY, 0, 8, PTR(&mask), 0, 0);
        if (rc != (all & mask ? 0 : -22))
            out[2]++;
    }
    out[3] = sc(SETAFFINITY, 0, 8, PTR(&all), 0, 0);
    mask = 0;
    out[4] = sc(SETAFFINITY, 0, 8, PTR(&mask), 0, 0);
}

struct spec { number every, every_ns, first, first_ns; };
#define MS 1000000l

static number timer(number flags) {
    number fd = sc(TIMER_CREATE, 1, flags, 0, 0, 0);
    VALID(fd);
    return fd;
}
static void set(number fd, number first_ns, number every_ns) {
    struct spec spec = {0, every_ns, 0, first_ns};
    CHECK(sc(TIMER_SET, fd, 0, PTR(&spec), 0, 0), 0);
}
static number elapsed_ms(void) {
    static number start;
    number now[2];
    CHECK(sc(CLOCK_GET, 1, PTR(now), 0, 0, 0), 0);
    number at = now[0] * 1000 + now[1] / MS, spent = at - start;
    start = at;
    return spent;
}
// Exact times differ from run to run: not early, and not late by a second.
static number after(number ms) {
    number spent = elapsed_ms();
    return spent >= ms && spent < ms + 1000;
}

// Arguments, before any time passes.
static void timer_rules(void) {
    struct spec spec = {0, 0, 0, 0}, old = {9, 9, 9, 9};
    static const byte clocks[] = {0, 1, 7, 2, 4, 11};
    for (int i = 0; i < 6; i++) {
        number fd = sc(TIMER_CREATE, clocks[i], 0, 0, 0, 0);
        out[1] = out[1] * 100 + (fd < 0 ? -fd : 0);
    }
    out[2] = sc(TIMER_CREATE, 1, 1, 0, 0, 0);
    number fd = timer(0);
    spec.first_ns = 1000000000;
    out[3] = sc(TIMER_SET, fd, 0, PTR(&spec), 0, 0) * 100 + sc(TIMER_SET, fd, 4, PTR(&old), 0, 0);
    spec = (struct spec){0, 7, 5, 0};
    CHECK(sc(TIMER_SET, fd, 0, PTR(&spec), PTR(&old), 0), 0);
    out[4] = old.every + old.every_ns + old.first + old.first_ns;
    CHECK(sc(TIMER_GET, fd, PTR(&old), 0, 0, 0), 0);
    out[5] = old.every == 0 && old.every_ns == 7 && old.first == 4 && old.first_ns > 0;
    spec = (struct spec){0, 7, 0, 0};
    CHECK(sc(TIMER_SET, fd, 0, PTR(&spec), PTR(&old), 0), 0);
    CHECK(sc(TIMER_GET, fd, PTR(&old), 0, 0, 0), 0);
    out[6] = old.every_ns * 10 + (old.first | old.first_ns);
    number p[1];
    CHECK(sc(PIPE2, PTR(p), 0, 0, 0, 0), 0);
    out[7] = -(sc(TIMER_GET, ((int *)p)[0], PTR(&old), 0, 0, 0) * 1000000 +
               sc(TIMER_GET, 999, PTR(&old), 0, 0, 0) * 10000 +
               sc(WRITE, fd, PTR(&old), 8, 0, 0) * 100 + sc(TIMER_SET, fd, 0, 0, 0, 0));
}

// One expiry, then a period: blocking and nonblocking reads.
static void timer_reads(void) {
    word count = 0;
    char name[40] = {0};
    number fd = timer(0);
    elapsed_ms();
    set(fd, 30 * MS, 0);
    CHECK(sc(READ, fd, PTR(&count), 8, 0, 0), 8);
    out[1] = count * 10 + after(30);
    set(fd, 20 * MS, 20 * MS);
    count = 0;
    for (int i = 0; i < 3; i++) {
        word more;
        CHECK(sc(READ, fd, PTR(&more), 8, 0, 0), 8);
        count += more;
    }
    out[2] = (count >= 3) * 10 + after(60);
    number pause[2] = {0, 110 * MS};
    CHECK(sc(NANOSLEEP, PTR(pause), 0, 0, 0, 0), 0);
    CHECK(sc(READ, fd, PTR(&count), 8, 0, 0), 8);
    out[3] = count >= 5 && count < 60;
    out[4] = sc(READ, fd, PTR(&count), 4, 0, 0);
    number busy = timer(NONBLOCK);
    out[5] = sc(READ, busy, PTR(&count), 8, 0, 0);
    // A start in the past has expired since then.
    struct spec past = {0, 0, 0, 1};
    CHECK(sc(TIMER_SET, busy, 1, PTR(&past), 0, 0), 0);
    // Linux notes it at an interrupt, which may come after the call returns.
    struct { int fd; short events, revents; } entry = {busy, 1, 0};
    CHECK(sc(PPOLL, PTR(&entry), 1, 0, 0, 0), 1);
    CHECK(sc(READ, busy, PTR(&count), 8, 0, 0), 8);
    out[6] = count * 100 + sc(READ, busy, PTR(&count), 8, 0, 0);
    number n = sc(READLINKAT, CWD, PTR(fd_name(fd)), PTR(name), sizeof name, 0);
    for (int i = 0; i < n; i++)
        out[7] = out[7] * 31 + name[i];
}

// Waits on a timer: by poll, by epoll on level and on edge, and through a
// second number while another process sets the time. A wait that misses its
// expiry ends by itself soon enough for the answers to say which one it was.
#define LONG 600
static void timer_waits(void) {
    word count;
    number fd = timer(NONBLOCK);
    struct { int fd; short events, revents; } entry = {fd, 5, 0};
    number brief[2] = {0, 10 * MS}, never[2] = {0, LONG * MS};
    CHECK(sc(PPOLL, PTR(&entry), 1, PTR(brief), 0, 0), 0);
    elapsed_ms();
    set(fd, 40 * MS, 0);
    out[1] = sc(PPOLL, PTR(&entry), 1, PTR(never), 0, 0) * 100 + entry.revents * 10 + after(40);
    CHECK(sc(READ, fd, PTR(&count), 8, 0, 0), 8);

    struct { unsigned events, pad; word data; } event = {1, 0, 7}, got = {0, 0, 0};
    number set_fd = sc(EPOLL_CREATE1, 0, 0, 0, 0, 0);
    VALID(set_fd);
    CHECK(sc(EPOLL_CTL, set_fd, 1, fd, PTR(&event), 0), 0);
    // A poll that waited leaves the rest of its time behind.
    out[2] = sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, 10, 0) * 100 + !(brief[0] | brief[1]) * 10 +
             (!never[0] && never[1] > 0 && never[1] <= (LONG - 40) * MS);
    set(fd, 30 * MS, 30 * MS);
    elapsed_ms();
    number n = sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, LONG, 0);
    out[3] = n * 1000 + got.events * 100 + got.data * 10 + after(25);
    n = sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, LONG, 0);
    out[4] = n * 10 + (elapsed_ms() < 25);

    // On edge, an expiry nobody read is reported once.
    event.events = 1u | 1u << 31;
    CHECK(sc(EPOLL_CTL, set_fd, 3, fd, PTR(&event), 0), 0);
    n = sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, LONG, 0);
    out[5] = n * 100 + sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, 80, 0) * 10;
    CHECK(sc(READ, fd, PTR(&count), 8, 0, 0), 8);
    out[5] += sc(EPOLL_PWAIT, set_fd, PTR(&got), 1, LONG, 0);

    set(fd, 0, 0);
    brief[1] = 10 * MS;
    never[1] = LONG * MS;
    number other = sc(DUP, fd, 0, 0, 0, 0);
    VALID(other);
    elapsed_ms();
    number child = sc(CLONE, SIGCHLD, 0, 0, 0, 0);
    if (child == 0) {
        sc(NANOSLEEP, PTR(brief), 0, 0, 0, 0);
        set(other, 30 * MS, 0);
        sc(EXIT_GROUP, 0, 0, 0, 0, 0);
    }
    entry.revents = 0;
    out[6] = sc(PPOLL, PTR(&entry), 1, PTR(never), 0, 0) * 100 + entry.revents * 10 + after(40);
    CHECK(sc(WAIT4, child, 0, 0, 0, 0), child);
    CHECK(sc(READ, other, PTR(&count), 8, 0, 0), 8);
    out[7] = count * 100 + sc(READ, fd, PTR(&count), 8, 0, 0);
}

// Opening the link starts at zero, even when the original has advanced.
// Neither read may change the other position. Use a saved name before
// opening anything else, and read once more after closing the original.
static void reopen_reader(number fd, word flags) {
    byte a = 0, b = 0, c = 0, d = 0;
    VALID(fd);
    if (fd >= 1000) fail(__LINE__, fd);
    CHECK(sc(READ, fd, PTR(&a), 1, 0, 0), 1);
    number second = open(fd_name(fd), flags);
    VALID(second);
    CHECK(sc(READ, second, PTR(&b), 1, 0, 0), 1);
    CHECK(sc(READ, fd, PTR(&c), 1, 0, 0), 1);
    CHECK(sc(CLOSE, fd, 0, 0, 0, 0), 0);
    CHECK(sc(READ, second, PTR(&d), 1, 0, 0), 1);
    out[1] = a;
    out[2] = b;
    out[3] = c;
    out[4] = d;
    out[5] = sc(FCNTL, second, GETFD, 0, 0, 0);
    out[6] = sc(LSEEK, second, 0, 1, 0, 0); // SEEK_CUR
    CHECK(sc(CLOSE, second, 0, 0, 0, 0), 0);
    if (a == c || a != b || c != d || out[5] != !!(flags & CLOEXEC) || out[6] != 2)
        fail(__LINE__, b);
}

static void boot_name(void) {
    reopen_reader(open("/usr/bin/python3.11", 0), 0);
}

static void regular_name(void) {
    const char *name = "/tmp/abi-service-reopen";
    number fd = open(name, CREATE | EXCLUSIVE | 2);
    VALID(fd);
    CHECK(sc(WRITE, fd, PTR("ABC"), 3, 0, 0), 3);
    CHECK(sc(LSEEK, fd, 0, 0, 0, 0), 0);
    CHECK(sc(UNLINKAT, CWD, PTR(name), 0, 0, 0), 0); // unlinkat
    // A new lookup now finds a different file.
    number swap = open(name, CREATE | EXCLUSIVE | 2);
    VALID(swap);
    CHECK(sc(WRITE, swap, PTR("XYZ"), 3, 0, 0), 3);
    CHECK(sc(CLOSE, swap, 0, 0, 0, 0), 0);
    reopen_reader(fd, CLOEXEC);
    CHECK(sc(UNLINKAT, CWD, PTR(name), 0, 0, 0), 0);
    if (out[1] != 'A' || out[3] != 'B')
        fail(__LINE__, out[1]);
}

void _start(void) {
    static void (*const groups[])(void) = {names, stream_name, advice,
                                           reaper, totals, spent, interfaces, processors,
                                           timer_rules, timer_reads, timer_waits, update_name,
                                           boot_name, regular_name};
    byte mode = 255;
    CHECK(sc(READ, 0, PTR(&mode), 1, 0, 0), 1);
    if (mode >= sizeof groups / sizeof *groups)
        fail(__LINE__, mode);
    groups[mode]();
    finish();
}
