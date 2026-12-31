// AArch64 Linux. dup3 over a number that already names another kind of
// object: the old description is released once, the new one works through
// the replaced number, and a refused dup3 changes nothing. One mode byte on
// stdin picks the replacing object; one 64-byte packet on stdout. No libc,
// no network traffic and no numbers, ids or random bytes in a success row.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
typedef struct { word dev, ino; unsigned mode, links, uid, gid; word rdev, rest[11]; } fileinfo;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    EVENTFD = 19, EPOLL_CREATE1 = 20, DUP3 = 24, FCNTL = 25, IOCTL = 29,
    OPENAT = 56, CLOSE = 57, PIPE2 = 59, READ = 63, WRITE = 64, FSTAT = 80,
    EXIT_GROUP = 94, SIGACTION = 134, SOCKET = 198, SOCKETPAIR = 199, GETSOCKOPT = 209,
    GETFD = 1, NONBLOCK = 0x800, CLOEXEC = 0x80000, SIGPIPE = 13,
    BAD_FD = 9, AGAIN = 11, BROKEN = 32, NOT_SOCKET = 88,
    STREAM = 1, DATAGRAM = 2, RAW = 3, UNIX = 1, INET = 2, NETLINK = 16, KOBJECT = 15,
    INET_STREAM = 0, INET_DATAGRAM, PAIR, UEVENT, TERMINAL, RANDOM, COUNTER, POLLSET, KINDS
};

static inline number sc(word n, word a, word b, word c, word d, word e) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = e, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static number out[8];
_Static_assert(sizeof(out) == 64 && sizeof(fileinfo) == 128 &&
               __builtin_offsetof(fileinfo, mode) == 16, "Linux AArch64 LP64");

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

static void pipe(int p[2]) {
    CHECK(sc(PIPE2, PTR(p), NONBLOCK, 0, 0, 0), 0);
    VALID(p[0]);
    VALID(p[1]);
}
static number type(number fd) {
    fileinfo st;
    number rc = sc(FSTAT, fd, PTR(&st), 0, 0, 0);
    return rc < 0 ? rc : st.mode & 0170000;
}
static number sock_type(number fd) {
    int value = -1;
    unsigned len = sizeof value;
    number rc = sc(GETSOCKOPT, fd, 1, 3, PTR(&value), PTR(&len));
    return rc < 0 ? rc : value;
}
// A byte written to `to` arrives at `from`, and then nothing is left.
static void carries(number from, number to, byte mark) {
    byte got = 0;
    CHECK(sc(WRITE, to, PTR(&mark), 1, 0, 0), 1);
    CHECK(sc(READ, from, PTR(&got), 1, 0, 0), 1);
    CHECK(got, mark);
    CHECK(sc(READ, from, PTR(&got), 1, 0, 0), -AGAIN);
}

static int peer[2] = {-1, -1};
static number make(byte kind) {
    switch (kind) {
    case INET_STREAM: return sc(SOCKET, INET, STREAM, 0, 0, 0);
    case INET_DATAGRAM: return sc(SOCKET, INET, DATAGRAM, 0, 0, 0);
    case PAIR:
        CHECK(sc(SOCKETPAIR, UNIX, STREAM | NONBLOCK, 0, PTR(peer), 0), 0);
        return peer[0];
    case UEVENT: return sc(SOCKET, NETLINK, RAW | NONBLOCK, KOBJECT, 0, 0);
    case TERMINAL: return sc(OPENAT, -100, PTR("/dev/ptmx"), 2 | 0400, 0, 0);
    case RANDOM: return sc(OPENAT, -100, PTR("/dev/urandom"), 0, 0, 0);
    case COUNTER: return sc(EVENTFD, 0, NONBLOCK, 0, 0, 0);
    case POLLSET: return sc(EPOLL_CREATE1, 0, 0, 0, 0, 0);
    }
    fail(__LINE__, kind);
}

// One observation that only this kind of object answers through `fd`.
static number alive(byte kind, number fd) {
    word data = 0;
    int locked = 0;
    switch (kind) {
    case INET_STREAM: case INET_DATAGRAM: case UEVENT: return sock_type(fd);
    case PAIR: carries(fd, peer[1], 'P'); return sock_type(fd);
    case TERMINAL: return sc(IOCTL, fd, 0x40045431, PTR(&locked), 0, 0); // TIOCSPTLCK
    case RANDOM: return sc(READ, fd, PTR(&data), 8, 0, 0);
    case COUNTER:
        data = 41;
        CHECK(sc(WRITE, fd, PTR(&data), 8, 0, 0), 8);
        CHECK(sc(READ, fd, PTR(&data), 8, 0, 0), 8);
        return data;
    case POLLSET: return sc(READ, fd, PTR(&data), 8, 0, 0);
    }
    fail(__LINE__, kind);
}

void _start(void) {
    byte kind = KINDS;
    CHECK(sc(READ, 0, PTR(&kind), 1, 0, 0), 1);
    if (kind >= KINDS)
        fail(__LINE__, kind);
    word ignore[4] = {1, 0, 0, 0};
    CHECK(sc(SIGACTION, SIGPIPE, PTR(ignore), 0, 8, 0), 0);
    int old[2], next[2];
    pipe(old);
    pipe(next);
    number target = old[0], source = make(kind);
    VALID(source);
    CHECK(source != target, 1);

    // A source that names nothing leaves the target as it was.
    number gone = sc(EVENTFD, 0, 0, 0, 0, 0);
    VALID(gone);
    CHECK(sc(CLOSE, gone, 0, 0, 0, 0), 0);
    CHECK(sc(DUP3, gone, target, 0, 0, 0), -BAD_FD);
    carries(target, old[1], 'K');

    CHECK(sc(DUP3, source, target, CLOEXEC, 0, 0), target);
    CHECK(out[1] = sc(FCNTL, target, GETFD, 0, 0, 0), 1);
    CHECK(sc(FCNTL, source, GETFD, 0, 0, 0), 0);
    // The replaced read end was the last one.
    CHECK(out[2] = sc(WRITE, old[1], PTR("x"), 1, 0, 0), -BROKEN);
    out[3] = type(target);
    CHECK(type(source), out[3]);
    out[4] = alive(kind, target);

    // The number survives its source, and can become a pipe again.
    CHECK(sc(CLOSE, source, 0, 0, 0, 0), 0);
    CHECK(type(target), out[3]);
    CHECK(out[5] = alive(kind, target), out[4]);
    CHECK(sc(DUP3, next[0], target, 0, 0, 0), target);
    CHECK(sc(CLOSE, next[0], 0, 0, 0, 0), 0);
    CHECK(out[6] = sock_type(target), -NOT_SOCKET);
    CHECK(sc(FCNTL, target, GETFD, 0, 0, 0), 0);
    carries(target, next[1], 'R');
    if (kind == PAIR)
        out[7] = sc(WRITE, peer[1], PTR("x"), 1, 0, 0);
    finish();
}
