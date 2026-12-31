// AArch64 Linux, no libc. Reopen the read end of an anonymous pipe.
// stdin chooses nonblock, read-write, writer present, interrupt, old bytes,
// persistent writer, a writer pulse, or a pulse with one byte (0..7).
// A row is [error line, mode, early, open errno, flags, signals, slot free,
// remaining byte or EOF]. Numbers, clocks and process ids are never output.
typedef unsigned long word;
typedef long number;
typedef unsigned char byte;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    DUP = 23, FCNTL = 25, OPENAT = 56, CLOSE = 57, PIPE2 = 59, READ = 63,
    WRITE = 64, PPOLL = 73, EXIT_GROUP = 94, KILL = 129, SIGACTION = 134,
    SIGPROCMASK = 135, CLONE = 220, WAIT4 = 260,
    CWD = -100, NONBLOCK = 0x800, CLOEXEC = 0x80000, SIGUSR1 = 10,
    SIGCHLD = 17, SIGKILL = 9, GETFD = 1, GETFL = 3,
};
static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}
static number out[8], child;
static int source[2];
static char name[32] = "/proc/self/fd/";
static volatile int handled;
static int reporting;
_Static_assert(sizeof out == 64, "one packet");

static NEVER void leave(number status) {
    sc(EXIT_GROUP, status, 0, 0, 0);
    __builtin_trap();
}
static NEVER void finish(number fd) {
    number n = sc(WRITE, fd, PTR(out), sizeof out, 0);
    leave(n != sizeof out ? 2 : !!out[0]);
}
static NEVER void fail(number line, number actual) {
    if (reporting)
        leave(1 + line % 254);
    if (child > 0) {
        sc(KILL, child, SIGKILL, 0, 0);
        sc(WAIT4, child, 0, 0, 0);
    }
    out[0] = line;
    out[1] = actual;
    finish(1);
}
#define CHECK(expr, expected) do { number value_ = (expr); \
    if (value_ != (number)(expected)) fail(__LINE__, value_); } while (0)
#define VALID(fd) do { if ((fd) < 3) fail(__LINE__, fd); } while (0)
static void close_fd(number fd) { CHECK(sc(CLOSE, fd, 0, 0, 0), 0); }
static number open_name(word flags) { return sc(OPENAT, CWD, PTR(name), flags, 0); }

static void handler(int signo) {
    if (signo == SIGUSR1)
        handled++;
}
static void install_handler(void) {
    word action[4] = {PTR(handler), 0, 0, 0};
    word mask = 1UL << (SIGUSR1 - 1);
    CHECK(sc(SIGACTION, SIGUSR1, PTR(action), 0, 8), 0);
    CHECK(sc(SIGPROCMASK, 1, PTR(&mask), 0, 8), 0);
}

// Observe a free slot directly before and after the call. An interrupted
// attempt must not leave an extra reader behind.
static number next_slot(void) {
    number fd = sc(DUP, source[0], 0, 0, 0);
    VALID(fd);
    close_fd(fd);
    return fd;
}
static void attempt(byte mode, number report) {
    word flags = CLOEXEC | (mode == 0 ? NONBLOCK : mode == 1 ? 2 : 0);
    if (mode == 3 || mode == 4)
        install_handler();
    number slot = next_slot();
    if (report >= 0)
        CHECK(sc(WRITE, report, PTR("s"), 1, 0), 1);
    number fd = open_name(flags);
    out[3] = fd < 0 ? fd : 0;
    out[5] = handled;
    if (fd >= 0) {
        number status = sc(FCNTL, fd, GETFL, 0, 0);
        number mark = sc(FCNTL, fd, GETFD, 0, 0);
        if (status < 0 || mark < 0)
            fail(__LINE__, status);
        out[4] = (status & (NONBLOCK | 3)) | ((mark & 1) ? CLOEXEC : 0);
        if (mode == 1)
            CHECK(sc(WRITE, fd, PTR("r"), 1, 0), 1);
        close_fd(fd);
    }
    out[6] = next_slot() == slot;
    if (report >= 0)
        finish(report);
}

static number readable(int fd, number ms) {
    struct { int fd; short events, ready; } poll = {fd, 1, 0};
    number time[2] = {ms / 1000, ms % 1000 * 1000000};
    return sc(PPOLL, PTR(&poll), 1, PTR(time), 0);
}

// The child has a private descriptor table and the same pipe. Wait for
// its start byte, then check that no reply arrived before the action.
static void exercise(byte mode) {
    int control[2], status = -1;
    CHECK(sc(PIPE2, PTR(control), 0, 0, 0), 0);
    child = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (!child) {
        reporting = 1;
        close_fd(control[0]);
        attempt(mode, control[1]);
        leave(3);
    }
    if (child < 0)
        fail(__LINE__, child);
    close_fd(control[1]);
    byte start = 0;
    CHECK(readable(control[0], 1000), 1);
    CHECK(sc(READ, control[0], PTR(&start), 1, 0), 1);
    CHECK(start, 's');
    number early = readable(control[0], 120);
    number writer = -1;
    if (early < 0)
        fail(__LINE__, early);
    if (!early) {
        if (mode == 3 || mode == 4) {
            CHECK(sc(KILL, child, SIGUSR1, 0, 0), 0);
        } else {
            writer = open_name(1 | NONBLOCK);
            VALID(writer);
            if (mode == 7)
                CHECK(sc(WRITE, writer, PTR("b"), 1, 0), 1);
            if (mode != 5)
                close_fd(writer);
        }
        CHECK(readable(control[0], 1000), 1);
    }
    CHECK(sc(READ, control[0], PTR(out), sizeof out, 0), sizeof out);
    out[2] = early;
    if (mode == 5 && writer >= 0)
        close_fd(writer);
    close_fd(control[0]);
    CHECK(sc(WAIT4, child, PTR(&status), 0, 0), child);
    child = 0;
    CHECK(status, 0);
}

void _start(void) {
    byte mode = 255, got = 0;
    CHECK(sc(READ, 0, PTR(&mode), 1, 0), 1);
    if (mode > 7)
        fail(__LINE__, mode);
    out[1] = mode;
    CHECK(sc(PIPE2, PTR(source), NONBLOCK, 0, 0), 0);
    int fd = source[0];
    VALID(fd);
    char *at = name + 14;
    if (fd >= 10000)
        fail(__LINE__, fd);
    if (fd >= 1000) *at++ = '0' + fd / 1000;
    if (fd >= 100) *at++ = '0' + fd / 100 % 10;
    if (fd >= 10) *at++ = '0' + fd / 10 % 10;
    *at++ = '0' + fd % 10;
    *at = 0;
    if (mode == 4)
        CHECK(sc(WRITE, source[1], PTR("a"), 1, 0), 1);
    if (mode != 2)
        close_fd(source[1]);
    if (mode < 3)
        attempt(mode, -1);
    else
        exercise(mode);
    if (mode == 2)
        close_fd(source[1]);
    number count = sc(READ, fd, PTR(&got), 1, 0);
    out[7] = count == 1 ? (got ? got : 256) : count;
    close_fd(fd);
    finish(1);
}
