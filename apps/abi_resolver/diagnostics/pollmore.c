// Exercise the lifetime of event counters and poll sets, with low descriptor
// limits, successful and failed range closes, aliases and exec.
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

static number ctl(number fd, word op, word arg) { return sc(FCNTL, fd, op, arg, 0); }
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

enum { RANGE = 436, INVALID = 22, DEL = 2, RANGE_CLOEXEC = 4 };
static const event tag = {IN, 0, 0x12947212309UL};
static void signal_one(number n) {
    word count = 19;
    CHECK(sc(WRITE, n, PTR(&count), sizeof(count), 0), sizeof(count));
}
static void deliver(number ep, number fd) {
    word result;
    event ready;
    CHECK(out[2] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 0);
    signal_one(fd);
    CHECK(out[3] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 1);
    CHECK(out[4] = ready.data, tag.data);
    CHECK(out[5] = ready.events, IN);
    CHECK(sc(READ, fd, PTR(&result), 8, 0), 8);
    CHECK(out[6] = result, 19);
    CHECK(out[7] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 0);
}
static number poll_set(void) {
    number ep = sc(EPOLL_CREATE1, 0, 0, 0, 0);
    VALID(ep);
    return ep;
}
static number counter(void) {
    number fd = sc(EVENTFD, 0, NONBLOCK, 0, 0);
    VALID(fd);
    return fd;
}
static void bounded(void) {
    number ep = poll_set(), fd = counter();
    lower();
    CHECK(out[1] = sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    deliver(ep, fd);
}
static void retire(void) {
    int pair[2];
    pipe(pair, NONBLOCK);
    number ep = poll_set();
    CHECK(out[1] = sc(RANGE, ep, ep, 0, 0), 0);
    CHECK(out[2] = ctl(ep, GETFD, 0), -ERR_BAD_FD);
    CHECK(out[3] = sc(EPOLL_CTL, ep, DEL, pair[0], 0), -ERR_BAD_FD);
    number next = sc(MEMFD, PTR("recycled"), 0, 0, 0);
    VALID(next);
    CHECK(out[4] = next == ep, 1);
    CHECK(out[5] = sc(EPOLL_CTL, next, DEL, pair[0], 0), -INVALID);
    CHECK(out[6] = sc(CLOSE, next, 0, 0, 0), 0);
    CHECK(out[7] = sc(EPOLL_CTL, ep, DEL, pair[0], 0), -ERR_BAD_FD);
}

static NEVER void across(char **argv, byte mode) {
    number ep = poll_set(), fd = counter();
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    if (mode == 4) {
        CHECK(sc(RANGE, ep, ep, RANGE_CLOEXEC, 0), 0);
        CHECK(ctl(ep, GETFD, 0), 1);
        deliver(ep, fd);
    }
    char first[3], second[3];
    encode(first, ep);
    encode(second, fd);
    char *args[] = {argv[0], mode == 4 ? "4" : "2", first, second, 0};
    fail(__LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
}
static void aliases(void) {
    number ep = poll_set(), fd = counter();
    number next = sc(DUP, fd, 0, 0, 0);
    VALID(next);
    event other = {IN, 0, tag.data + 1}, ready[2];
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    CHECK(out[1] = sc(EPOLL_CTL, ep, ADD, next, PTR(&other)), 0);
    CHECK(out[2] = sc(EPOLL_CTL, ep, ADD, next, PTR(&other)), -17);
    signal_one(fd);
    CHECK(out[3] = sc(EPOLL_PWAIT, ep, PTR(ready), 2, 0), 2);
    CHECK(out[4] = ready[0].data + ready[1].data, tag.data + other.data);
    CHECK(out[5] = sc(EPOLL_CTL, ep, DEL, next, 0), 0);
    CHECK(out[6] = sc(EPOLL_PWAIT, ep, PTR(ready), 2, 0), 1);
    CHECK(out[7] = ready[0].data, tag.data);
}
// A refused range must leave both the number and the watch intact.
static void refused(void) {
    number ep = poll_set(), fd = counter();
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    CHECK(sc(RANGE, ep, fd, 1, 0), -INVALID);
    CHECK(sc(RANGE, ep, fd, RANGE_CLOEXEC | 1, 0), -INVALID);
    CHECK(sc(RANGE, fd, ep, 0, 0), -INVALID);
    CHECK(ctl(fd, GETFD, 0), 0);
    CHECK(out[1] = ctl(ep, GETFD, 0), 0);
    deliver(ep, fd);
}

// Final close must return a slot even if no events were collected.
static void churn(void) {
    number ep = poll_set();
    for (int i = 0; i != 191; ++i) {
        out[1] = i;
        number fd = counter();
        CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
        signal_one(fd);
        CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    }
    number fd = counter();
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    deliver(ep, fd);
}

// Re-use a number while another reference keeps its first description alive.
static void reuse_number(void) {
    number ep = poll_set(), fd = counter();
    number copy = sc(DUP, fd, 0, 0, 0);
    VALID(copy);
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    number next = counter();
    CHECK(out[1] = next == fd, 1);
    event other = {IN, 0, tag.data + 17}, ready[2];
    CHECK(sc(EPOLL_CTL, ep, ADD, next, PTR(&other)), 0);
    signal_one(copy);
    CHECK(out[2] = sc(EPOLL_PWAIT, ep, PTR(ready), 2, 0), 1);
    CHECK(out[3] = ready[0].data, tag.data);
    signal_one(next);
    CHECK(out[4] = sc(EPOLL_PWAIT, ep, PTR(ready), 2, 0), 2);
    CHECK(out[5] = ready[0].data + ready[1].data, tag.data + other.data);
    CHECK(sc(CLOSE, copy, 0, 0, 0), 0);
    CHECK(out[6] = sc(EPOLL_PWAIT, ep, PTR(ready), 2, 0), 1);
    CHECK(out[7] = ready[0].data, other.data);
}

// A child holds the last public number. The pipes order both readings
// independently of scheduling.
static void inherited(void) {
    int go[2], ack[2];
    pipe(go, 0);
    pipe(ack, 0);
    number ep = poll_set(), fd = counter();
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    number pid = sc(CLONE, SIGCHLD, 0, 0, 0);
    byte ch = 1;
    if (pid < 0)
        fail(__LINE__, pid);
    if (!pid) {
        sc(CLOSE, go[1], 0, 0, 0);
        sc(CLOSE, ack[0], 0, 0, 0);
        word data = 3;
        if (sc(READ, go[0], PTR(&ch), 1, 0) != 1 ||
            sc(WRITE, fd, PTR(&data), 8, 0) != 8 ||
            sc(WRITE, ack[1], PTR(&ch), 1, 0) != 1 ||
            sc(READ, go[0], PTR(&ch), 1, 0) != 1)
            quit(13);
        quit(0);
    }
    CHECK(sc(CLOSE, go[0], 0, 0, 0), 0);
    CHECK(sc(CLOSE, ack[1], 0, 0, 0), 0);
    CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    CHECK(out[1] = sc(WRITE, go[1], PTR(&ch), 1, 0), 1);
    CHECK(out[2] = sc(READ, ack[0], PTR(&ch), 1, 0), 1);
    event ready = {0};
    number got = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0);
    CHECK(sc(WRITE, go[1], PTR(&ch), 1, 0), 1);
    int status = -1;
    number reaped;
    do { reaped = sc(WAIT4, pid, PTR(&status), 0, 0); } while (reaped == -4);
    CHECK(reaped, pid);
    CHECK(out[3] = status, 0);
    CHECK(out[4] = got, 1);
    CHECK(out[5] = ready.data, tag.data);
    CHECK(out[6] = ready.events, IN);
    CHECK(out[7] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 0);
}

// poll counts each item independently, including repeated numbers.
static void many_poll(void) {
    struct slot { int fd; short events, ready; } items[129];
    number fd = sc(EVENTFD, 1, NONBLOCK, 0, 0);
    VALID(fd);
    for (int i = 0; i < 129; i++)
        items[i] = (struct slot){fd, IN, 0};
    word timeout[2] = {0, 0};
    CHECK(out[1] = sc(73, PTR(items), 129, PTR(timeout), 0), 129);
    for (int i = 0; i < 129; i++)
        CHECK(items[i].ready, IN);
    word value;
    CHECK(out[2] = sc(READ, fd, PTR(&value), 8, 0), 8);
    CHECK(out[3] = value, 1);
    CHECK(out[4] = sc(73, PTR(items), 129, PTR(timeout), 0), 0);
    for (int i = 0; i < 129; i++)
        CHECK(items[i].ready, 0);
}

// Only the isolated high-number run supplies this hard bound.
static void high_limit(void) {
    limits pair = current();
    CHECK(pair.hard, 1UL << 20);
    pair.soft = 8192;
    CHECK(sc(SETLIMIT, NOFILE, PTR(&pair), 0, 0), 0);
    CHECK(current().soft, 8192);
}

static NEVER void high_set(char **argv) {
    high_limit();
    number ep = poll_set(), fd = counter();
    CHECK(sc(EPOLL_CTL, ep, ADD, fd, PTR(&tag)), 0);
    CHECK(ctl(ep, DUPFD, 5000), 5000);
    CHECK(sc(CLOSE, ep, 0, 0, 0), 0);
    CHECK(sc(DUP3, fd, 6000, 0, 0), 6000);
    CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    deliver(5000, 6000);
    char *args[] = {argv[0], "hi", 0};
    fail(__LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
}

static void high_pipe(void) {
    high_limit();
    int p[2];
    pipe(p, NONBLOCK);
    number ep = poll_set();
    CHECK(ctl(p[0], DUPFD, 5000), 5000);
    CHECK(sc(CLOSE, p[0], 0, 0, 0), 0);
    CHECK(out[1] = sc(EPOLL_CTL, ep, ADD, 5000, PTR(&tag)), 0);
    event ready;
    signal_one(p[1]);
    CHECK(out[2] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 1);
    CHECK(out[3] = ready.data, tag.data);
    CHECK(out[4] = sc(RANGE, 5000, 5000, 0, 0), 0);
    CHECK(sc(DUP3, p[1], 5000, 0, 0), 5000);
    CHECK(out[5] = sc(EPOLL_CTL, ep, DEL, 5000, 0), -2);
    CHECK(out[6] = sc(EPOLL_PWAIT, ep, PTR(&ready), 1, 0), 0);
    CHECK(out[7] = sc(CLOSE, 5000, 0, 0, 0), 0);
}

static void high_set_copy(void) {
    high_limit();
    number ep = poll_set(), fd = counter();
    CHECK(sc(DUP3, ep, 8191, 0, 0), 8191);
    CHECK(sc(RANGE, ep, ep, 0, 0), 0);
    CHECK(out[1] = sc(EPOLL_CTL, 8191, ADD, fd, PTR(&tag)), 0);
    deliver(8191, fd);
}

static void marked(number ep, number fd) {
    word value;
    CHECK(out[1] = ctl(ep, GETFD, 0), -ERR_BAD_FD);
    CHECK(out[2] = ctl(fd, GETFD, 0), 0);
    CHECK(out[3] = sc(EPOLL_CTL, ep, DEL, fd, 0), -ERR_BAD_FD);
    signal_one(fd);
    CHECK(out[4] = sc(READ, fd, PTR(&value), 8, 0), 8);
    CHECK(out[5] = value, 19);
    CHECK(out[6] = sc(CLOSE, fd, 0, 0, 0), 0);
    CHECK(out[7] = ctl(fd, GETFD, 0), -ERR_BAD_FD);
}
__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 2 && argv[1][0] == 'h' && argv[1][1] == 'i' && !argv[1][2]) {
        CHECK(out[1] = current().soft, 8192);
        deliver(5000, 6000);
    } else if (argc == 4 && !argv[1][1]) {
        number ep = decode(argv[2]), fd = decode(argv[3]);
        VALID(ep);
        VALID(fd);
        CHECK(ep != fd, 1);
        if (argv[1][0] == '4')
            marked(ep, fd);
        else {
            CHECK(argv[1][0], '2');
            CHECK(out[1] = ctl(ep, GETFD, 0), 0);
            deliver(ep, fd);
        }
    } else {
        CHECK(argc, 1);
        byte mode = 255;
        CHECK(sc(READ, 0, PTR(&mode), 1, 0), 1);
        switch (mode) {
        case 0: bounded(); break;
        case 1: retire(); break;
        case 2:
        case 4: across(argv, mode);
        case 3: aliases(); break;
        case 5: refused(); break;
        case 6: reuse_number(); break;
        case 7: churn(); break;
        case 8: inherited(); break;
        case 9: many_poll(); break;
        case 10: high_set(argv);
        case 11: high_pipe(); break;
        case 12: high_set_copy(); break;
        default: fail(__LINE__, mode);
        }
    }
    finish();
}
__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
