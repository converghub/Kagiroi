// AArch64 Linux. No libc. One mode byte on stdin, one 64-byte packet on
// stdout. No changes to the hard limit or to the caller's descriptor table.
typedef unsigned long word;
typedef long number;
typedef struct { word soft, hard; } limits;
typedef struct { word dev, ino; unsigned mode, links, uid, gid; word rdev, rest[11]; } fileinfo;
#define PTR(p) ((word)(p))
#define NEVER __attribute__((noreturn))
enum {
    EVENTFD = 19, DUP3 = 24, FCNTL = 25, OPENAT = 56, CLOSE = 57, PIPE2 = 59,
    READ = 63, WRITE = 64, FSTAT = 80, EXIT_GROUP = 94, GETLIMIT = 163, SETLIMIT = 164,
    SOCKETPAIR = 199, SENDMSG = 211, RECVMSG = 212,
    EPOLL_CREATE1 = 20, EPOLL_CTL = 21, EPOLL_PWAIT = 22,
    CLONE = 220, EXECVE = 221, WAIT4 = 260, CLOSE_RANGE = 436,
    NOFILE = 7, SIGCHLD = 17, RDWR = 2, NONBLOCK = 0x800, CLOEXEC = 0x80000,
    DUPFD = 0, GETFD = 1, SETFD = 2, GETFL = 3, SETFL = 4, DUPFD_CLOEXEC = 1030,
    INTR = 4, BADFD = 9, AGAIN = 11, EMFILE = 24,
    DEV_NULL = 0x103, DEV_ZERO = 0x105, HIGH = 5000, EXACT = 7500, FIRST = 64, MANY = 257
};

static inline number sc5(word n, word a, word b, word c, word d, word e) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = e, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static inline number sc(word n, word a, word b, word c, word d) {
    return sc5(n, a, b, c, d, 0);
}

static number out[8], output = 1;
_Static_assert(sizeof(out) == 64 && sizeof(limits) == 16 && sizeof(fileinfo) == 128 &&
               __builtin_offsetof(fileinfo, mode) == 16 && __builtin_offsetof(fileinfo, rdev) == 32 &&
               __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "Linux AArch64 LP64 little endian");

static NEVER void finish(void) {
    number sent = sc(WRITE, output, PTR(out), sizeof out, 0);
    sc(EXIT_GROUP, sent == sizeof out ? !!out[0] : 2, 0, 0, 0);
    __builtin_trap();
}

static NEVER void fail(number line, number actual) {
    out[0] = line;
    out[1] = actual;
    finish();
}

#define CHECK(expr, expected) do { number value_ = (expr); \
    if (value_ != (number)(expected)) fail(__LINE__, value_); } while (0)

static limits current(void) {
    limits r = {~0UL, 0};
    CHECK(sc(GETLIMIT, NOFILE, PTR(&r), 0, 0), 0);
    if (r.soft > r.hard)
        fail(__LINE__, r.soft);
    return r;
}

static void set_soft(word soft) {
    limits before = current();
    if (before.hard < soft) {
        out[2] = soft;
        fail(__LINE__, before.hard);
    }
    limits next = {soft, before.hard};
    CHECK(sc(SETLIMIT, NOFILE, PTR(&next), 0, 0), 0);
    limits seen = current();
    CHECK(seen.soft, soft);
    CHECK(seen.hard, before.hard);
}

static number ctl(number fd, word cmd, word arg) { return sc(FCNTL, fd, cmd, arg, 0); }
static number mark(number fd) { return ctl(fd, GETFD, 0); }
static number flags(number fd) {
    number f = ctl(fd, GETFL, 0);
    return f < 0 ? f : f & (3 | NONBLOCK | CLOEXEC);
}
static void drop(number fd) {
    CHECK(sc(CLOSE, fd, 0, 0, 0), 0);
    CHECK(mark(fd), -BADFD);
}

static number device(const char *path) {
    number fd = sc(OPENAT, -100, PTR(path), RDWR | CLOEXEC, 0);
    if (fd < 3 || fd >= FIRST)
        fail(__LINE__, fd);
    CHECK(mark(fd), 1);
    CHECK(flags(fd), RDWR);
    return fd;
}

static number kind(number fd) {
    fileinfo info;
    CHECK(sc(FSTAT, fd, PTR(&info), 0, 0), 0);
    CHECK(info.mode & 0170000, 0020000);
    return info.rdev;
}

static number zeros(number fd) {
    word data = ~0UL;
    number n = sc(READ, fd, PTR(&data), sizeof data, 0);
    CHECK(n, sizeof data);
    CHECK(data, 0);
    return n;
}

static NEVER void again(char **argv, char *mode) {
    char *args[] = {argv[0], mode, 0};
    fail(__LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
}

// Adjacent high aliases retain separate device identities. Status is shared
// with the corresponding low original, while close-on-exec is not.
static void high_devices(void) {
    number sink = device("/dev/null"), zero = device("/dev/zero");
    number a = ctl(sink, DUPFD, HIGH), b = ctl(zero, DUPFD, HIGH);
    CHECK(out[1] = a, HIGH);
    CHECK(out[2] = b, HIGH + 1);
    CHECK(mark(a), 0);
    CHECK(mark(b), 0);
    CHECK(out[3] = kind(a), DEV_NULL);
    CHECK(out[4] = kind(b), DEV_ZERO);
    CHECK(ctl(a, SETFL, NONBLOCK), 0);
    CHECK(flags(sink), RDWR | NONBLOCK);
    CHECK(flags(zero), RDWR);
    CHECK(flags(b), RDWR);
    CHECK(ctl(zero, SETFL, NONBLOCK), 0);
    CHECK(flags(b), RDWR | NONBLOCK);
    CHECK(ctl(sink, SETFL, 0), 0);
    CHECK(flags(a), RDWR);
    CHECK(mark(sink), 1);
    CHECK(mark(zero), 1);
    drop(sink);
    drop(zero);
    word data = 31;
    CHECK(sc(READ, a, PTR(&data), sizeof data, 0), 0);
    CHECK(data, 31);
    CHECK(out[5] = sc(WRITE, a, PTR(&data), sizeof data, 0), sizeof data);
    drop(a);
    CHECK(out[6] = flags(b), RDWR | NONBLOCK);
    CHECK(sc(WRITE, b, PTR(&data), sizeof data, 0), sizeof data);
    CHECK(out[7] = zeros(b), sizeof data);
    drop(b);
}

// Only the marked copy disappears in the child. Both parent copies survive,
// with the status change made by the replacement image.
static void after_fork(void) {
    CHECK(out[1] = current().soft, 8192);
    CHECK(mark(EXACT), 0);
    CHECK(out[2] = mark(EXACT + 1), -BADFD);
    CHECK(out[3] = kind(EXACT), DEV_ZERO);
    CHECK(flags(EXACT), RDWR);
    CHECK(out[4] = zeros(EXACT), sizeof(word));
    CHECK(ctl(EXACT, SETFL, NONBLOCK), 0);
    CHECK(flags(EXACT), RDWR | NONBLOCK);
    drop(EXACT);
}

static void fork_exec(char **argv) {
    number zero = device("/dev/zero");
    CHECK(mark(EXACT), -BADFD);
    CHECK(mark(EXACT + 1), -BADFD);
    CHECK(sc(DUP3, zero, EXACT, 0, 0), EXACT);
    CHECK(sc(DUP3, zero, EXACT + 1, CLOEXEC, 0), EXACT + 1);
    CHECK(mark(EXACT), 0);
    CHECK(mark(EXACT + 1), 1);
    CHECK(kind(EXACT), DEV_ZERO);
    CHECK(kind(EXACT + 1), DEV_ZERO);
    drop(zero);
    int p[2] = {-1, -1};
    CHECK(sc(PIPE2, PTR(p), NONBLOCK, 0, 0), 0);
    if (p[0] < 3 || p[1] < 3 || p[0] == p[1])
        fail(__LINE__, p[1]);
    number id = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (id < 0)
        fail(__LINE__, id);
    if (!id) {
        // Only the original parent writes to the driver. The private pipe
        // carries a complete, independently checked child packet.
        output = p[1];
        CHECK(sc(DUP3, p[1], 1, 0, 0), 1);
        output = 1;
        drop(p[1]);
        drop(p[0]);
        CHECK(mark(EXACT + 1), 1);
        CHECK(zeros(EXACT + 1), sizeof(word));
        again(argv, "1");
    }
    drop(p[1]);
    int status = -1;
    number got;
    do {
        got = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (got == -INTR);
    CHECK(got, id);
    if (status && status != 256)
        fail(__LINE__, status);
    CHECK(sc(READ, p[0], PTR(out), sizeof out, 0), sizeof out);
    unsigned char extra;
    CHECK(sc(READ, p[0], PTR(&extra), 1, 0), 0);
    drop(p[0]);
    CHECK(status, !!out[0] << 8);
    if (out[0])
        finish();
    CHECK(mark(EXACT), 0);
    CHECK(out[5] = mark(EXACT + 1), 1);
    CHECK(out[6] = flags(EXACT), RDWR | NONBLOCK);
    CHECK(flags(EXACT + 1), RDWR | NONBLOCK);
    drop(EXACT);
    CHECK(out[7] = zeros(EXACT + 1), sizeof(word));
    drop(EXACT + 1);
}

static void add(number fd, word value) {
    CHECK(sc(WRITE, fd, PTR(&value), sizeof value, 0), sizeof value);
}
static number take(number fd) {
    word value = 0;
    CHECK(sc(READ, fd, PTR(&value), sizeof value, 0), sizeof value);
    return value;
}

static NEVER void high_counter(char **argv) {
    number fd = sc(EVENTFD, 17, NONBLOCK | CLOEXEC, 0, 0);
    if (fd < 3 || fd >= FIRST)
        fail(__LINE__, fd);
    CHECK(mark(fd), 1);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    CHECK(mark(HIGH), 0);
    drop(fd);
    CHECK(flags(HIGH), RDWR | NONBLOCK);
    add(HIGH, 5);
    CHECK(take(HIGH), 22);
    add(HIGH, 42);
    again(argv, "2");
}

static void after_counter(void) {
    CHECK(out[1] = current().soft, 8192);
    CHECK(mark(HIGH), 0);
    CHECK(out[2] = flags(HIGH), RDWR | NONBLOCK);
    fileinfo info;
    CHECK(sc(FSTAT, HIGH, PTR(&info), 0, 0), 0);
    CHECK(out[3] = info.mode & 0170000, 0);
    CHECK(out[4] = take(HIGH), 42);
    word data = 0;
    CHECK(out[5] = sc(READ, HIGH, PTR(&data), sizeof data, 0), -AGAIN);
    add(HIGH, 9);
    CHECK(out[6] = take(HIGH), 9);
    drop(HIGH);
    CHECK(out[7] = mark(HIGH), -BADFD);
}

// A single SCM_RIGHTS object crossing the dense table boundary. The
// second case puts the last free low number and two high ones exactly
// at the soft bound, so receiving cannot depend on any spare numbers.
typedef struct { word len; int level, type, fd, pad; } control;
typedef struct {
    word name, namelen, iov, iovlen, control, controllen;
    int flags, pad;
} message;
typedef struct { unsigned events, pad; word data; } notice;
enum { AF_UNIX = 1, STREAM = 1, SOL_SOCKET = 1, SCM_RIGHTS = 1, CMSG_CLOEXEC = 0x40000000,
       PEEK = 2, CTRUNC = 8, EDGE = 4096, WATCH = 32, EPOLL_ADD = 1, EPOLL_DEL = 2,
       EPOLL_MOD = 3, IN = 1, ONESHOT = 1 << 30 };
_Static_assert(sizeof(control) == 24 && sizeof(message) == 56 && sizeof(notice) == 16,
               "ARM64 socket and event headers");

static void fill_before(number target) {
    // Fill with inert close-on-exec copies. The driver supplied stdin.
    number n = -1;
    for (int i = 0; i < EDGE && n < target - 1; ++i) {
        n = ctl(0, DUPFD_CLOEXEC, 0);
        if (n < 0)
            fail(__LINE__, n);
    }
    CHECK(n, target - 1);
}

static void queue_right(const int ends[2], number fd) {
    unsigned char byte = 42;
    word iov[] = {PTR(&byte), 1};
    control c = {20, SOL_SOCKET, SCM_RIGHTS, (int)fd, 0};
    message msg = {0, 0, PTR(iov), 1, PTR(&c), sizeof c, 0, 0};
    CHECK(sc(SENDMSG, ends[0], PTR(&msg), 0, 0), 1);
}

static number receive_right(const int ends[2], number tight, number target) {
    unsigned char byte = 0;
    word iov[] = {PTR(&byte), 1};
    control c = {0, 0, 0, -1, 0};
    message msg = {0, 0, PTR(iov), 1, PTR(&c), sizeof c, 0, 0};
    CHECK(sc(RECVMSG, ends[1], PTR(&msg), tight ? CMSG_CLOEXEC : 0, 0), 1);
    CHECK(byte, 42);
    CHECK(msg.flags & CTRUNC, 0);
    CHECK(msg.controllen, sizeof c);
    CHECK(c.len, 20);
    CHECK(c.level, SOL_SOCKET);
    CHECK(c.type, SCM_RIGHTS);
    CHECK(c.fd, target);
    CHECK(mark(c.fd), tight);
    if (tight) {
        CHECK(ctl(c.fd, SETFD, 0), 0);
        set_soft(8192);
    }
    return c.fd;
}

static number transfer_counter(const int ends[2], number fd, number tight, number target) {
    if (tight)
        set_soft(target + 3);
    queue_right(ends, fd);
    return receive_right(ends, tight, target);
}

static void check_notice(number ready) {
    notice event = {0, 0, 0};
    CHECK(sc(EPOLL_PWAIT, WATCH, PTR(&event), 1, 0), ready);
    if (ready) {
        CHECK(event.events, IN);
        CHECK(event.data, 4159);
    }
}

static void make_watch(void) {
    number ep = sc(EPOLL_CREATE1, CLOEXEC, 0, 0, 0);
    if (ep < 3 || ep >= WATCH)
        fail(__LINE__, ep);
    CHECK(sc(DUP3, ep, WATCH, 0, 0), WATCH);
    drop(ep);
}

static NEVER void high_rights(char **argv, number tight) {
    int ends[2];
    make_watch();
    number source = sc(EVENTFD, 11, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | CLOEXEC, 0, PTR(ends)), 0);
    fill_before(EDGE - tight);
    number received = transfer_counter(ends, source, tight, EDGE - tight);
    CHECK(flags(received), RDWR | NONBLOCK);
    CHECK(take(received), 11);
    add(received, 31);
    CHECK(take(source), 31);
    notice event = {IN, 0, 4159};
    CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, received, PTR(&event)), 0);
    CHECK(sc(CLOSE_RANGE, received + 1, ~0U, 0, 0), 0);
    // Adjacent numbers are free from the application's point of view.
    // Replace all three while every lower number is still occupied.
    for (number i = received + 1; i <= received + 3; ++i) {
        CHECK(sc(DUP3, 0, i, CLOEXEC, 0), i);
        CHECK(mark(i), 1);
    }
    CHECK(sc(CLOSE_RANGE, received + 4, ~0U, 0, 0), 0);
    check_notice(0);
    add(source, 53);
    check_notice(1);
    CHECK(take(received), 53);
    check_notice(0);
    add(received, 37);
    again(argv, tight ? "6" : "5");
}

static void after_rights(number fd) {
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[2] = mark(fd), 0);
    CHECK(out[3] = flags(fd), RDWR | NONBLOCK);
    for (number n = fd + 1; n <= fd + 3; ++n)
        CHECK(mark(n), -BADFD);
    CHECK(sc(CLOSE_RANGE, fd + 1, ~0U, 0, 0), 0);
    check_notice(1);
    CHECK(out[4] = take(fd), 37);
    check_notice(0);
    add(fd, 73);
    check_notice(1);
    CHECK(out[5] = take(fd), 73);
    drop(WATCH);
    drop(fd);
    // Closing the last holder releases every internal number too.
    for (number i = fd; i <= fd + 7; ++i)
        CHECK(ctl(0, DUPFD_CLOEXEC, fd), i);
    CHECK(out[6] = sc(CLOSE_RANGE, fd, ~0U, 0, 0), 0);
    CHECK(out[7] = mark(fd), -BADFD);
}

// The receiving descriptor names the registration. Its open description
// survives on the sending side, even if we reuse that descriptor number.
// There are more rounds than watch slots. Leave the last counter readable
// at each final close to catch both stale events and retired-slot leaks.
static void received_lifetime(void) {
    int ends[2];
    make_watch();
    number source = sc(EVENTFD, 0, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | CLOEXEC, 0, PTR(ends)), 0);
    fill_before(EDGE);
    notice event = {IN, 0, 4159};
    for (int i = 0; i < 105; ++i) {
        if (i)
            CHECK(sc(EVENTFD, 0, NONBLOCK | CLOEXEC, 0, 0), source);
        number fd = transfer_counter(ends, source, 0, EDGE);
        // Permit one low-number pin so this also exercises implementations
        // that still use a private F_DUPFD_CLOEXEC for each registration.
        drop(EDGE - 1);
        CHECK(flags(fd), RDWR | NONBLOCK);
        CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fd, PTR(&event)), 0);
        drop(fd);
        CHECK(ctl(ends[0], DUPFD_CLOEXEC, EDGE), EDGE);
        check_notice(0);
        add(source, i + 1);
        check_notice(1);
        CHECK(take(source), i + 1);
        check_notice(0);
        add(source, 1);
        check_notice(1);
        drop(source);
        check_notice(0);
        drop(EDGE);
        CHECK(ctl(0, DUPFD_CLOEXEC, EDGE - 1), EDGE - 1);
        out[2] += i + 1;
        out[3] += 2;
        out[4]++;
    }
    CHECK(out[1] = current().soft, 8192);
    drop(WATCH);
    drop(ends[0]);
    drop(ends[1]);
    for (int i = 0; i < 3; ++i)
        CHECK(out[5 + i] = ctl(0, DUPFD_CLOEXEC, EDGE), EDGE + i);
}

typedef struct { word len; int level, type, fd[3], pad; } triple;
_Static_assert(sizeof(triple) == 32 && __builtin_offsetof(triple, fd) == 16,
               "ARM64 SCM_RIGHTS with three numbers");

// The public descriptor budget has room for one or two numbers at the
// eventfd. Optionally bracket that right with both ends of an ordinary
// pipe. Report the actual prefix length and CTRUNC, so even a safe
// truncation that differs from Linux remains a measured difference.
static void short_delivery(number room, number mixed) {
    int p[2], ends[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | CLOEXEC, 0, PTR(ends)), 0);
    number source = sc(EVENTFD, 17, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    number first = EDGE - mixed, sent = mixed ? 3 : 1;
    fill_before(first);
    set_soft(EDGE + room);
    unsigned char byte = 41;
    word iov[] = {PTR(&byte), 1};
    triple c = {16 + 4 * sent, SOL_SOCKET, SCM_RIGHTS,
                {mixed ? p[0] : (int)source, (int)source, p[1]}, 0};
    message msg = {0, 0, PTR(iov), 1, PTR(&c), mixed ? sizeof c : sizeof(control), 0, 0};
    CHECK(sc(SENDMSG, ends[0], PTR(&msg), 0, 0), 1);
    c.level = c.type = c.len = 0;
    c.fd[0] = c.fd[1] = c.fd[2] = -1;
    byte = 0;
    msg.controllen = sizeof c;
    CHECK(sc(RECVMSG, ends[1], PTR(&msg), CMSG_CLOEXEC, 0), 1);
    CHECK(byte, 41);
    number got = 0;
    if (msg.controllen) {
        CHECK(c.level, SOL_SOCKET);
        CHECK(c.type, SCM_RIGHTS);
        if (c.len < 20 || c.len > 28 || c.len % 4)
            fail(__LINE__, c.len);
        got = (c.len - 16) / 4;
        CHECK(msg.controllen, (c.len + 7) & ~7UL);
    }
    out[2] = got;
    out[3] = msg.flags & CTRUNC;
    out[4] = current().soft;
    if (got < mixed || got > sent || got > room + mixed)
        fail(__LINE__, got);
    CHECK(out[3], got < sent ? CTRUNC : 0);
    for (int i = 0; i < got; ++i) {
        CHECK(c.fd[i], first + i);
        CHECK(mark(c.fd[i]), 1);
    }
    if (mixed) {
        byte = 53;
        CHECK(sc(WRITE, p[1], PTR(&byte), 1, 0), 1);
        byte = 0;
        CHECK(sc(READ, c.fd[0], PTR(&byte), 1, 0), 1);
        CHECK(out[5] = byte, 53);
    }
    if (got > mixed) {
        number fd = c.fd[mixed];
        // An unpaired bell or a stray writer is not an eventfd.
        CHECK(flags(fd), RDWR | NONBLOCK);
        CHECK(take(fd), 17);
        add(fd, 23);
        CHECK(out[6] = take(source), 23);
    } else {
        CHECK(out[6] = take(source), 17);
    }
    if (got == 3) {
        byte = 79;
        CHECK(sc(WRITE, c.fd[2], PTR(&byte), 1, 0), 1);
        byte = 0;
        CHECK(sc(READ, p[0], PTR(&byte), 1, 0), 1);
        CHECK(out[7] = byte, 79);
    }
    for (int i = 0; i < got; ++i)
        drop(c.fd[i]);
    // The rejected suffix must not leave even a hidden number installed.
    for (number n = first; n < EDGE + room; ++n)
        CHECK(ctl(0, DUPFD_CLOEXEC, first), n);
    CHECK(out[1] = ctl(0, DUPFD_CLOEXEC, first), -EMFILE);
}

enum { BATCH = 64, ROUNDS = 9 };

// Child failures are carried only in wait status. Do not write a second
// report to the parent's stdout, even on an error.
static NEVER void swap_watches(const int *fds) {
    notice event = {IN, 0, 2017};
    number error = 0;
    for (int i = 0; i < BATCH; ++i) {
        if (sc(EPOLL_CTL, WATCH, EPOLL_DEL, fds[i], 0) != 0) {
            error = 1 + i;
            break;
        }
        if (sc(EPOLL_CTL, WATCH, EPOLL_ADD, HIGH + i, PTR(&event)) != 0) {
            error = 1 + BATCH + i;
            break;
        }
    }
    sc(EXIT_GROUP, error, 0, 0, 0);
    __builtin_trap();
}

// Each child replaces the parent's eventfd entries with high pipe aliases.
// The parent closes all of those aliases before its first poll. Losing the
// previous pins here exhausts a 512-object table by the ninth batch, even
// with the set closed at the end of every batch.
static void displaced_pins(void) {
    notice event = {IN, 0, 4159};
    int fds[BATCH], p[2];
    for (int round = 0; round < ROUNDS; ++round) {
        make_watch();
        CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
        for (int i = 0; i < BATCH; ++i) {
            number fd = sc(EVENTFD, 0, NONBLOCK | CLOEXEC, 0, 0);
            if (fd < 3 || fd >= EDGE)
                fail(__LINE__, fd);
            fds[i] = (int)fd;
            CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fd, PTR(&event)), 0);
            CHECK(sc(DUP3, p[0], HIGH + i, CLOEXEC, 0), HIGH + i);
            out[2]++;
        }
        drop(p[0]);
        number id = sc(CLONE, SIGCHLD, 0, 0, 0);
        if (id < 0)
            fail(__LINE__, id);
        if (!id)
            swap_watches(fds);
        int status = -1;
        number waited;
        do {
            waited = sc(WAIT4, id, PTR(&status), 0, 0);
        } while (waited == -INTR);
        CHECK(waited, id);
        CHECK(status, 0);
        for (int i = 0; i < BATCH; ++i) {
            drop(HIGH + i);
            out[3]++;
        }
        drop(p[1]);
        check_notice(0);
        add(fds[0], 7);
        check_notice(0);
        CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fds[0], PTR(&event)), 0);
        check_notice(1);
        CHECK(out[4] = take(fds[0]), 7);
        check_notice(0);
        drop(WATCH);
        for (int i = 0; i < BATCH; ++i)
            drop(fds[i]);
        out[5]++;
    }
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[6] = mark(WATCH), -BADFD);
    CHECK(out[7] = mark(HIGH), -BADFD);
}

// The sender's number survives exec. Its local entry has no observer of
// its own. The received alias that registered the interest is gone.
static NEVER void relay_exec(char **argv) {
    int ends[2];
    make_watch();
    number source = sc(EVENTFD, 17, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    CHECK(sc(DUP3, source, HIGH, 0, 0), HIGH);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | CLOEXEC, 0, PTR(ends)), 0);
    fill_before(FIRST);
    number received = transfer_counter(ends, source, 0, FIRST);
    notice event = {IN, 0, 4159};
    CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, received, PTR(&event)), 0);
    drop(received);
    drop(source);
    check_notice(1);
    again(argv, "7");
}

static void after_relay(void) {
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[2] = mark(FIRST), -BADFD);
    CHECK(out[3] = flags(HIGH), RDWR | NONBLOCK);
    check_notice(1);
    CHECK(out[4] = take(HIGH), 17);
    check_notice(0);
    add(HIGH, 73);
    check_notice(1);
    drop(HIGH);
    check_notice(0);
    // A stale entry is invisible after the last close. Require room
    // for an entire set of distinct registrations to detect that leak.
    number source = sc(EVENTFD, 0, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    for (int i = 0; i < 100; ++i) {
        number fd = HIGH + i;
        CHECK(sc(DUP3, source, fd, CLOEXEC, 0), fd);
        notice event = {IN, 0, 4159};
        CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fd, PTR(&event)), 0);
        ++out[5];
    }
    check_notice(0);
    drop(WATCH);
    CHECK(out[6] = sc(CLOSE_RANGE, HIGH, ~0U, 0, 0), 0);
    drop(source);
    CHECK(out[7] = mark(HIGH + 99), -BADFD);
}

// An already-ready inner counter has no pending bell. A non-scanning
// outer wait must return immediately, without consuming the inner ONESHOT.
// The probe driver bounds a missed wake, without measuring wall time here.
static void nested_counter(int edge) {
    make_watch();
    number inner = sc(EPOLL_CREATE1, CLOEXEC, 0, 0, 0);
    if (inner < 3 || inner >= WATCH)
        fail(__LINE__, inner);
    CHECK(sc(DUP3, inner, HIGH, CLOEXEC, 0), HIGH);
    drop(inner);
    number source = sc(EVENTFD, 29, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    notice interest = {IN | ONESHOT, 0, 761};
    notice outer = {IN | (edge ? 1U << 31 : 0), 0, 4159};
    CHECK(sc(EPOLL_CTL, HIGH, EPOLL_ADD, source, PTR(&interest)), 0);
    CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, HIGH, PTR(&outer)), 0);
    for (int i = 0; i < 2; ++i) {
        if (i)
            CHECK(sc(EPOLL_CTL, HIGH, EPOLL_MOD, source, PTR(&interest)), 0);
        notice got = {0, 0, 0};
        CHECK(sc(EPOLL_PWAIT, WATCH, PTR(&got), 1, -1), 1);
        CHECK(got.events, IN);
        CHECK(got.data, 4159);
        check_notice(!edge);
        CHECK(sc(EPOLL_PWAIT, HIGH, PTR(&got), 1, 0), 1);
        CHECK(got.events, IN);
        CHECK(got.data, 761);
        CHECK(sc(EPOLL_PWAIT, HIGH, PTR(&got), 1, 0), 0);
        // With an ET parent, MOD follows consumption directly. A probe
        // of the empty outer set here would conceal a lost rearm.
        if (!edge || i)
            check_notice(0);
        out[2 + 2 * i] = got.events;
        out[3 + 2 * i] = got.data;
    }
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[6] = take(source), 29);
    drop(source);
    drop(HIGH);
    drop(WATCH);
    CHECK(out[7] = mark(WATCH), -BADFD);
}

// A queued right is the last holder of the registered description.
// Peeking lends an alias to the receiver without consuming that right.
static void queued_counter(void) {
    int ends[2];
    make_watch();
    number source = sc(EVENTFD, 42, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | CLOEXEC, 0, PTR(ends)), 0);
    notice event = {IN, 0, 4159};
    CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, source, PTR(&event)), 0);
    fill_before(EDGE);
    unsigned char byte = 31;
    word iov[] = {PTR(&byte), 1};
    control c = {20, SOL_SOCKET, SCM_RIGHTS, (int)source, 0};
    message msg = {0, 0, PTR(iov), 1, PTR(&c), sizeof c, 0, 0};
    CHECK(sc(SENDMSG, ends[0], PTR(&msg), 0, 0), 1);
    drop(source);
    CHECK(sc(DUP3, 0, source, CLOEXEC, 0), source);
    for (int i = 0; i < 2; ++i) {
        check_notice(1);
        c = (control){0, 0, 0, -1, 0};
        byte = 0;
        msg.controllen = sizeof c;
        msg.flags = 0;
        CHECK(sc(RECVMSG, ends[1], PTR(&msg), i ? 0 : PEEK | CMSG_CLOEXEC, 0), 1);
        CHECK(byte, 31);
        CHECK(msg.flags & CTRUNC, 0);
        CHECK(msg.controllen, sizeof c);
        CHECK(c.len, 20);
        CHECK(c.level, SOL_SOCKET);
        CHECK(c.type, SCM_RIGHTS);
        CHECK(c.fd, EDGE);
        CHECK(out[2 + 2 * i] = mark(c.fd), !i);
        CHECK(flags(c.fd), RDWR | NONBLOCK);
        CHECK(out[3 + 2 * i] = take(c.fd), i ? 73 : 42);
        check_notice(0);
        add(c.fd, 73);
        check_notice(1);
        drop(c.fd);
    }
    check_notice(0);
    CHECK(out[1] = current().soft, 8192);
    drop(WATCH);
    CHECK(out[6] = ctl(0, DUPFD_CLOEXEC, EDGE), EDGE);
    CHECK(out[7] = ctl(0, DUPFD_CLOEXEC, EDGE), EDGE + 1);
}

enum { PSELECT6 = 72, PPOLL = 73, NANOSLEEP = 101 };
typedef struct { int fd; short events, revents; } poll_row;
_Static_assert(sizeof(poll_row) == 8, "AArch64 pollfd");

static NEVER void child_status(number status) {
    sc(EXIT_GROUP, status, 0, 0, 0);
    __builtin_trap();
}

static void reap_child(number id) {
    number ret;
    int status = -1;
    do {
        ret = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (ret == -INTR);
    CHECK(ret, id);
    CHECK(status, 0);
}

// No other process has an observer of this registration. The child adds
// its own HIGH+1, whose number in the parent names a different counter.
// Wait for the parent's acknowledgement before exiting, so neither child
// exit nor a later periodic scan can stand in for the eventfd wake.
static NEVER void add_and_signal(int added, int gate) {
    notice interest = {IN, 0, 4159};
    unsigned char token = 1;
    word delay[] = {0, 20000000}, bound[] = {0, 400000000}, value = 41;
    poll_row ack = {gate, IN, 0};
    if (sc(DUP3, HIGH, HIGH + 1, CLOEXEC, 0) != HIGH + 1 ||
        sc(EPOLL_CTL, WATCH, EPOLL_ADD, HIGH + 1, PTR(&interest)))
        child_status(1);
    if (sc(WRITE, added, PTR(&token), 1, 0) != 1 || sc(READ, gate, PTR(&token), 1, 0) != 1)
        child_status(2);
    if (sc(NANOSLEEP, PTR(delay), 0, 0, 0) ||
        sc(WRITE, HIGH, PTR(&value), sizeof value, 0) != (number)sizeof value)
        child_status(3);
    if (sc(PPOLL, PTR(&ack), 1, PTR(bound), 0) != 1 || ack.revents != IN ||
        sc(READ, gate, PTR(&token), 1, 0) != 1 || token != 2)
        child_status(4);
    child_status(0);
}

static void shared_wake(void) {
    make_watch();
    for (int i = 0; i < 2; ++i) {
        number source = sc(EVENTFD, i ? 73 : 0, NONBLOCK | CLOEXEC, 0, 0);
        if (source < 3 || source >= WATCH)
            fail(__LINE__, source);
        CHECK(sc(DUP3, source, HIGH + i, CLOEXEC, 0), HIGH + i);
        drop(source);
    }
    int added[2], gate[2];
    CHECK(sc(PIPE2, PTR(added), CLOEXEC, 0, 0), 0);
    CHECK(sc(PIPE2, PTR(gate), CLOEXEC, 0, 0), 0);
    number id = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (id < 0)
        fail(__LINE__, id);
    if (!id)
        add_and_signal(added[1], gate[0]);
    drop(added[1]);
    unsigned char token = 0;
    CHECK(sc(READ, added[0], PTR(&token), 1, 0), 1);
    CHECK(token, 1);
    CHECK(sc(WRITE, gate[1], PTR(&token), 1, 0), 1);
    notice got = {0, 0, 0};
    CHECK(out[2] = sc(EPOLL_PWAIT, WATCH, PTR(&got), 1, 700), 1);
    CHECK(got.events, IN);
    CHECK(out[3] = got.data, 4159);
    token = 2;
    CHECK(sc(WRITE, gate[1], PTR(&token), 1, 0), 1);
    reap_child(id);
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[4] = take(HIGH), 41);
    CHECK(out[5] = take(HIGH + 1), 73);
    check_notice(0);
    drop(HIGH);
    add(HIGH + 1, 29);
    CHECK(out[6] = sc(EPOLL_PWAIT, WATCH, PTR(&got), 1, 0), 0);
    drop(HIGH + 1);
    drop(added[0]);
    drop(gate[0]);
    drop(gate[1]);
    drop(WATCH);
    CHECK(out[7] = mark(WATCH), -BADFD);
}

// Start a fresh remote ADD after each kind of close so no earlier operation
// can have discovered the registration on behalf of the next one.
static NEVER void unseen_close(char **argv) {
    make_watch();
    notice interest = {IN, 0, 4159};
    for (int i = 0; i < 4; ++i) {
        number source = sc(EVENTFD, 67, NONBLOCK | CLOEXEC, 0, 0);
        if (source < 3 || source >= WATCH)
            fail(__LINE__, source);
        number fd = HIGH + i;
        CHECK(sc(DUP3, source, fd, CLOEXEC, 0), fd);
        drop(source);
        number id = sc(CLONE, SIGCHLD, 0, 0, 0);
        if (id < 0)
            fail(__LINE__, id);
        if (!id)
            child_status(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fd, PTR(&interest)) != 0);
        reap_child(id);
        if (!i)
            drop(fd);
        else if (i == 1)
            CHECK(sc(CLOSE_RANGE, fd, fd, 0, 0), 0);
        else if (i == 2)
            CHECK(sc(DUP3, 0, fd, CLOEXEC, 0), fd);
        else
            again(argv, "8");
    }
    fail(__LINE__, -1);
}

static void after_unseen(void) {
    CHECK(out[1] = current().soft, 8192);
    for (int i = 0; i < 4; ++i)
        CHECK(out[2 + i] = mark(HIGH + i), -BADFD);
    check_notice(0);
    number source = sc(EVENTFD, 0, NONBLOCK | CLOEXEC, 0, 0);
    if (source < 3 || source >= WATCH)
        fail(__LINE__, source);
    for (int i = 0; i < 100; ++i) {
        number fd = HIGH + i;
        notice interest = {IN, 0, 4159};
        CHECK(sc(DUP3, source, fd, CLOEXEC, 0), fd);
        CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, fd, PTR(&interest)), 0);
        ++out[6];
    }
    CHECK(out[6], 100);
    check_notice(0);
    drop(WATCH);
    CHECK(out[7] = sc(CLOSE_RANGE, HIGH, ~0U, 0, 0), 0);
    drop(source);
}

// Peek twice through the outer set and directly through its child.
// Include both sets in one ppoll to exercise shared expansion as well.
static void poll_sets(number ready) {
    word zero[] = {0, 0}, bits = 1UL << WATCH;
    poll_row rows[] = {{WATCH, IN, -1}, {HIGH, IN, -1}, {WATCH, 0, -1}};
    CHECK(sc(PPOLL, PTR(rows), 1, PTR(zero), 0), ready);
    CHECK(rows[0].revents, ready);
    CHECK(sc5(PSELECT6, WATCH + 1, PTR(&bits), 0, 0, PTR(zero)), ready);
    CHECK(bits, ready ? 1UL << WATCH : 0);
    CHECK(sc(PPOLL, PTR(rows), 3, PTR(zero), 0), 2 * ready);
    CHECK(rows[0].revents, ready);
    CHECK(rows[1].revents, ready);
    CHECK(rows[2].revents, 0);
}

static void nested_poll(int channel) {
    make_watch();
    number inner = sc(EPOLL_CREATE1, CLOEXEC, 0, 0, 0);
    if (inner < 3 || inner >= WATCH)
        fail(__LINE__, inner);
    CHECK(sc(DUP3, inner, HIGH, CLOEXEC, 0), HIGH);
    drop(inner);
    int p[2] = {-1, -1};
    if (channel)
        CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    number fd = channel ? p[0] : sc(EVENTFD, 29, NONBLOCK | CLOEXEC, 0, 0);
    if (fd < 3 || fd >= WATCH)
        fail(__LINE__, fd);
    notice interest = {IN | (channel ? 1U << 31 : ONESHOT), 0, 761};
    notice outer = {IN, 0, 4159};
    CHECK(sc(EPOLL_CTL, HIGH, EPOLL_ADD, fd, PTR(&interest)), 0);
    CHECK(sc(EPOLL_CTL, WATCH, EPOLL_ADD, HIGH, PTR(&outer)), 0);
    unsigned char byte = 51;
    for (int i = 0; i < 2; ++i) {
        if (channel)
            CHECK(sc(WRITE, p[1], PTR(&byte), 1, 0), 1);
        else if (i)
            CHECK(sc(EPOLL_CTL, HIGH, EPOLL_MOD, fd, PTR(&interest)), 0);
        poll_sets(1);
        check_notice(1);
        notice got = {0, 0, 0};
        CHECK(out[2 + 2 * i] = sc(EPOLL_PWAIT, HIGH, PTR(&got), 1, 0), 1);
        CHECK(got.events, IN);
        CHECK(out[3 + 2 * i] = got.data, 761);
        // The raw pipe level and eventfd counter both remain readable.
        poll_sets(0);
        check_notice(0);
    }
    CHECK(out[1] = current().soft, 8192);
    if (channel) {
        unsigned char data[2];
        CHECK(out[6] = sc(READ, p[0], PTR(data), 2, 0), 2);
        CHECK(data[0], byte);
        CHECK(data[1], byte);
        drop(p[1]);
    } else {
        CHECK(out[6] = take(fd), 29);
    }
    drop(fd);
    drop(HIGH);
    drop(WATCH);
    CHECK(out[7] = mark(WATCH), -BADFD);
}

// A vfork child shares memory and open descriptions, but inherits a
// private descriptor table. Only the parent can report to the driver.
enum { HANDOVER = 22, RELAY = 23, RECYCLE = 24, DEVICE = 25 };
typedef struct {
    char **argv;
    number mode, target, source, result;
    int ends[2];
} rights_args;
static unsigned char __attribute__((aligned(16))) rights_stack[65536];

// CLONE_VM | CLONE_VFORK | SIGCHLD. The child starts on its own stack.
static __attribute__((naked)) number rights_spawn(word flags, void *sp,
                                                void (*body)(rights_args *), rights_args *arg) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static void after_child_right(void) {
    out[2] = HANDOVER;
    CHECK(mark(EXACT), -BADFD);
    CHECK(mark(HIGH), -BADFD);
    CHECK(mark(HIGH + 1), 0);
    CHECK(flags(HIGH + 1), RDWR | NONBLOCK);
    CHECK(out[3] = take(HIGH + 1), 113);
    add(HIGH + 1, 47);
    drop(HIGH + 1);
}

static NEVER void rights_child(rights_args *a) {
    if (sc(DUP3, a->result, 1, 0, 0) != 1) {
        sc(EXIT_GROUP, 3, 0, 0, 0);
        __builtin_trap();
    }
    number mode = a->mode, target = a->target;
    out[2] = mode;
    if (mode != RELAY) {
        // HIGH remains bound to the original even when recvmsg reuses
        // target. EXACT exists only in this child and is the sender.
        CHECK(sc(DUP3, target, HIGH, CLOEXEC, 0), HIGH);
        CHECK(sc(DUP3, a->source, EXACT, CLOEXEC, 0), EXACT);
        drop(target);
    }
    if (mode == RECYCLE) {
        // More transfers than the entire table, all above the dense
        // boundary. Every kind of last close must retire its private slot.
        for (int i = 0; i < 513; ++i) {
            number got = transfer_counter(a->ends, EXACT, 0, target);
            CHECK(flags(got), RDWR | NONBLOCK);
            if (i % 3 == 0) {
                drop(got);
            } else if (i % 3 == 1) {
                CHECK(sc(DUP3, 0, got, CLOEXEC, 0), got);
                drop(got);
            } else {
                CHECK(sc(CLOSE_RANGE, got, got, 0, 0), 0);
                CHECK(mark(got), -BADFD);
            }
            ++out[4];
        }
    }
    if (mode != RELAY)
        queue_right(a->ends, EXACT);
    number got = receive_right(a->ends, 0, target);
    CHECK(sc(DUP3, got, HIGH + 1, 0, 0), HIGH + 1);
    // Replacing an alias by another alias of that right must not
    // release its companions before the last number actually closes.
    CHECK(sc(DUP3, HIGH + 1, got, 0, 0), got);
    if (mode == DEVICE) {
        CHECK(out[3] = kind(got), DEV_ZERO);
        CHECK(kind(HIGH), DEV_NULL);
        drop(got);
        CHECK(zeros(HIGH + 1), sizeof(word));
        CHECK(kind(HIGH + 1), DEV_ZERO);
    } else {
        CHECK(flags(got), RDWR | NONBLOCK);
        CHECK(out[3] = take(got), 73);
        if (mode != RELAY) {
            CHECK(ctl(got, SETFL, 0), 0);
            CHECK(flags(HIGH), RDWR | NONBLOCK);
            CHECK(flags(EXACT), RDWR);
            CHECK(ctl(got, SETFL, NONBLOCK), 0);
        }
        drop(got);
        add(HIGH + 1, mode == HANDOVER ? 113 : 47);
        if (mode == HANDOVER)
            again(a->argv, "R");
        if (mode == RELAY)
            queue_right(a->ends, HIGH + 1);
    }
    // Leave the received alias open. The resumed parent must release
    // the child's mapping without closing any of its own descriptors.
    finish();
}

static void collect_child_packet(number id, int p[2]) {
    if (id <= 0)
        fail(__LINE__, id);
    int status = -1;
    number waited;
    do {
        waited = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (waited == -INTR);
    CHECK(waited, id);
    if (status && status != 256)
        fail(__LINE__, status);
    drop(p[1]);
    CHECK(sc(READ, p[0], PTR(out), sizeof out, 0), sizeof out);
    unsigned char extra;
    CHECK(sc(READ, p[0], PTR(&extra), 1, 0), 0);
    drop(p[0]);
    CHECK(status, !!out[0] << 8);
    if (out[0])
        finish();
}

static void child_rights(char **argv, number mode) {
    rights_args a;
    a.argv = argv;
    a.mode = mode;
    number original = mode == DEVICE ? device("/dev/null") :
        sc(EVENTFD, mode == RELAY ? 73 : 17, NONBLOCK | CLOEXEC, 0, 0);
    if (original < 3 || original >= FIRST)
        fail(__LINE__, original);
    a.target = original;
    a.source = mode == RELAY ? -1 : mode == DEVICE ? device("/dev/zero") :
        sc(EVENTFD, 73, NONBLOCK | CLOEXEC, 0, 0);
    if (mode != RELAY && (a.source < 3 || a.source >= FIRST))
        fail(__LINE__, a.source);
    CHECK(sc(SOCKETPAIR, AF_UNIX, STREAM | NONBLOCK | CLOEXEC, 0, PTR(a.ends)), 0);
    int p[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    a.result = p[1];
    if (mode == RELAY) {
        // No issuer event or device number exists at clone time.
        queue_right(a.ends, original);
        drop(original);
    }
    if (mode == RECYCLE) {
        fill_before(EDGE);
        CHECK(sc(DUP3, original, EDGE, CLOEXEC, 0), EDGE);
        a.target = EDGE;
    }
    number id = rights_spawn(0x4111, rights_stack + sizeof rights_stack, rights_child, &a);
    collect_child_packet(id, p);
    CHECK(out[1] = current().soft, 8192);
    CHECK(out[2], mode);
    CHECK(out[3], mode == DEVICE ? DEV_ZERO : mode == HANDOVER ? 113 : 73);
    CHECK(out[4], mode == RECYCLE ? 513 : 0);
    CHECK(mark(HIGH), -BADFD);
    CHECK(mark(HIGH + 1), -BADFD);
    CHECK(mark(EXACT), -BADFD);
    if (mode == RELAY) {
        number right = receive_right(a.ends, 0, original);
        CHECK(flags(right), RDWR | NONBLOCK);
        CHECK(out[6] = take(right), 47);
        drop(right);
    } else {
        CHECK(mark(a.target), 1);
        CHECK(mark(a.source), 1);
        if (mode == DEVICE) {
            CHECK(out[5] = kind(a.target), DEV_NULL);
            CHECK(out[6] = kind(a.source), DEV_ZERO);
        } else {
            CHECK(flags(a.target), RDWR | NONBLOCK);
            CHECK(out[5] = take(a.target), 17);
            CHECK(out[6] = take(a.source), 47);
        }
        drop(a.target);
        if (a.target != original)
            drop(original);
        drop(a.source);
    }
    CHECK(out[7] = mark(a.target), -BADFD);
    drop(a.ends[0]);
    drop(a.ends[1]);
}

// Exercise close_range even in a profile with a hard bound below 8192.
// Both range endpoints are above the new soft limit.
static void ranges(void) {
    number zero = device("/dev/zero");
    for (int i = FIRST; i < FIRST + 4; ++i)
        CHECK(ctl(zero, DUPFD, FIRST), i);
    set_soft(32);
    CHECK(out[1] = current().soft, 32);
    CHECK(sc(CLOSE_RANGE, FIRST + 1, FIRST + 2, 0, 0), 0);
    CHECK(out[2] = mark(FIRST + 1), -BADFD);
    CHECK(out[3] = mark(FIRST + 2), -BADFD);
    CHECK(out[4] = zeros(FIRST), sizeof(word));
    CHECK(out[5] = zeros(FIRST + 3), sizeof(word));
    CHECK(sc(CLOSE_RANGE, FIRST, ~0U, 0, 0), 0);
    CHECK(mark(FIRST), -BADFD);
    CHECK(out[6] = mark(FIRST + 3), -BADFD);
    CHECK(out[7] = zeros(zero), sizeof(word));
    drop(zero);
}

// The 257 copies share a single open description. Check every copy, even
// those beyond the first 255, without introducing a second device open.
static NEVER void many_aliases(char **argv) {
    number zero = device("/dev/zero");
    for (int i = FIRST; i < FIRST + MANY; ++i)
        CHECK(ctl(zero, DUPFD, FIRST), i);
    drop(zero);
    CHECK(ctl(FIRST, SETFL, NONBLOCK), 0);
    CHECK(flags(FIRST + MANY - 1), RDWR | NONBLOCK);
    again(argv, "4");
}

static void after_many(void) {
    CHECK(out[1] = current().soft, 512);
    CHECK(out[2] = flags(FIRST + MANY - 1), RDWR | NONBLOCK);
    CHECK(ctl(FIRST, SETFL, 0), 0);
    for (int i = FIRST; i < FIRST + MANY; ++i) {
        out[7] = i;
        CHECK(mark(i), 0);
        CHECK(flags(i), RDWR);
        number type = kind(i);
        CHECK(type, DEV_ZERO);
        out[3] += type;
        out[4] += zeros(i);
        out[5] += i;
        drop(i);
        out[6]++;
    }
    CHECK(out[6], MANY);
}

// Ordinary files served by the writable mount, beyond the dense binding cache.
// Each profile launches a new process. Use private names, never truncate an
// existing file, and do not include process IDs or inode numbers in the packet.
enum { SEEK = 62, GETPID = 172, MKDIRAT = 34, UNLINKAT = 35, AT_FDCWD = -100,
       CREATE = 0100, EXCL = 0200, DIRECTORY = 040000, REMOVEDIR = 0x200,
       SET = 0, CUR = 1, ENOENT = 2, PATH_FLAG = 0x200000, IOCTL = 29 };

#define TEST_ROOT "/tmp/abi-higher-"
static char *private_path(char *name) {
    number pid = sc(GETPID, 0, 0, 0, 0);
    if (pid <= 0)
        fail(__LINE__, pid);
    for (int i = 0; i < 8; ++i) {
        name[sizeof(TEST_ROOT) - 1 + i] = "0123456789abcdef"[pid & 15];
        pid >>= 4;
    }
    return name;
}

static number low_open(number directory, const char *path, word how) {
    number fd = sc(OPENAT, directory, PTR(path), how | CLOEXEC, 0600);
    if (fd < 3 || fd >= FIRST)
        fail(__LINE__, fd);
    CHECK(mark(fd), 1);
    return fd;
}

static number regular_size(number fd) {
    fileinfo info;
    _Static_assert(__builtin_offsetof(fileinfo, rest[1]) == 48, "Linux AArch64 st_size");
    CHECK(sc(FSTAT, fd, PTR(&info), 0, 0), 0);
    CHECK(info.mode & 0170000, 0100000);
    return info.rest[1];
}

static number next_byte(number fd) {
    unsigned char value = 0;
    CHECK(sc(READ, fd, PTR(&value), 1, 0), 1);
    return value;
}

// Both numbers must move the same position. The high number stays usable
// after its low source is closed.
static void shared_file(void) {
    static char path[] = TEST_ROOT "00000000-pos";
    number fd = low_open(AT_FDCWD, private_path(path), RDWR | CREATE | EXCL);
    CHECK(out[1] = ctl(fd, DUPFD, EDGE), EDGE);
    CHECK(mark(EDGE), 0);
    CHECK(sc(WRITE, EDGE, PTR("abcdef"), 6, 0), 6);
    CHECK(out[2] = sc(SEEK, fd, 0, CUR, 0), 6);
    CHECK(out[3] = regular_size(EDGE), 6);
    CHECK(sc(SEEK, fd, 1, SET, 0), 1);
    CHECK(out[4] = next_byte(EDGE), 'b');
    CHECK(out[5] = sc(SEEK, EDGE, 2, CUR, 0), 4);
    CHECK(out[6] = next_byte(fd), 'e');
    drop(fd);
    CHECK(out[7] = next_byte(EDGE), 'f');
    unsigned char byte;
    CHECK(sc(READ, EDGE, PTR(&byte), 1, 0), 0);
    drop(EDGE);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

// Two live descriptions with distinct bytes and lengths successively
// occupy one high number. Closing it must not drop or alias either source.
static void reused_file(void) {
    static char first[] = TEST_ROOT "00000000-one";
    static char second[] = TEST_ROOT "00000000-two";
    number a = low_open(AT_FDCWD, private_path(first), RDWR | CREATE | EXCL);
    number b = low_open(AT_FDCWD, private_path(second), RDWR | CREATE | EXCL);
    CHECK(sc(WRITE, a, PTR("AB"), 2, 0), 2);
    CHECK(sc(WRITE, b, PTR("271"), 3, 0), 3);
    CHECK(sc(SEEK, a, 0, SET, 0), 0);
    CHECK(sc(SEEK, b, 0, SET, 0), 0);
    CHECK(sc(DUP3, a, EXACT, CLOEXEC, 0), EXACT);
    CHECK(out[1] = mark(EXACT), 1);
    CHECK(out[2] = next_byte(EXACT), 'A');
    CHECK(out[3] = regular_size(EXACT), 2);
    drop(EXACT);
    fileinfo info;
    CHECK(sc(FSTAT, EXACT, PTR(&info), 0, 0), -BADFD);
    CHECK(sc(DUP3, b, EXACT, 0, 0), EXACT);
    CHECK(out[4] = mark(EXACT), 0);
    CHECK(out[5] = regular_size(EXACT), 3);
    CHECK(out[6] = next_byte(EXACT), '2');
    drop(EXACT);
    CHECK(next_byte(b), '7');
    CHECK(out[7] = next_byte(a), 'B');
    drop(a);
    drop(b);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(first), 0, 0), 0);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(second), 0, 0), 0);
}

// A relative open must reach this new directory, independently confirmed
// by reopening the absolute path. A fallback to the cwd cannot satisfy it.
static void relative_file(word extra) {
    static char folder[] = TEST_ROOT "00000000-dir";
    static char child[] = TEST_ROOT "00000000-dir/item";
    private_path(folder);
    private_path(child);
    CHECK(sc(MKDIRAT, AT_FDCWD, PTR(folder), 0700, 0), 0);
    number dir = low_open(AT_FDCWD, folder, DIRECTORY | extra);
    CHECK(out[1] = ctl(dir, DUPFD_CLOEXEC, HIGH), HIGH);
    drop(dir);
    CHECK(out[2] = mark(HIGH), 1);
    fileinfo info;
    CHECK(sc(FSTAT, HIGH, PTR(&info), 0, 0), 0);
    CHECK(out[3] = info.mode & 0170000, 0040000);
    if (extra == PATH_FLAG) {
        char names[256];
        CHECK(ctl(HIGH, GETFL, 0), PATH_FLAG | DIRECTORY);
        CHECK(sc(61 /* getdents64 */, HIGH, PTR(names), sizeof names, 0), -BADFD);
    }
    number made = low_open(HIGH, "item", RDWR | CREATE | EXCL);
    CHECK(out[4] = sc(WRITE, made, PTR("twig"), 4, 0), 4);
    drop(made);
    number absolute = low_open(AT_FDCWD, child, 0);
    CHECK(out[5] = regular_size(absolute), 4);
    CHECK(out[6] = next_byte(absolute), 't');
    drop(absolute);
    CHECK(sc(UNLINKAT, HIGH, PTR("item"), 0, 0), 0);
    CHECK(out[7] = sc(OPENAT, AT_FDCWD, PTR(child), CLOEXEC, 0), -ENOENT);
    drop(HIGH);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(folder), REMOVEDIR, 0), 0);
}

enum { ALIAS = 80, SETLK = 6, WRLCK = 1, MARK_RANGE = 4, BY_CLOSE = 29,
       BY_RANGE = 30, BY_DUP = 31, CHILD_ALIAS = 32, CHILD_OPEN = 33,
       BY_WIDE_CLOSE = 34, PATH_ONLY = 35, BY_WIDE_RANGE = 36,
       PATH_CHILD = 37, PATH_DIRECTORY = 38, PATH_LINK = 39,
       PATH_BOOT = 40, PATH_FIXED = 41, PATH_FLAGS = 42 };

// A path handle may identify an object but it cannot transfer its data
// or be used for file ioctls. Neither copy's mark may change on refusal.
static void path_only(void) {
    static char path[] = TEST_ROOT "00000000-path";
    number fd = low_open(AT_FDCWD, private_path(path), RDWR | CREATE | EXCL);
    CHECK(sc(WRITE, fd, PTR("ok"), 2, 0), 2);
    drop(fd);
    fd = low_open(AT_FDCWD, path, PATH_FLAG);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    int guard = 0x123456;
    out[1] = ctl(HIGH, GETFL, 0);
    out[2] = sc(IOCTL, HIGH, 0x541b, PTR(&guard), 0);
    out[3] = sc(IOCTL, HIGH, 0x5451, 0, 0);
    out[4] = sc(IOCTL, fd, 0x5450, 0, 0);
    out[5] = mark(fd) * 2 + mark(HIGH);
    out[6] = sc(READ, HIGH, PTR(&guard), 1, 0);
    out[7] = regular_size(HIGH);
    CHECK(guard, 0x123456);
    CHECK(out[1], PATH_FLAG);
    CHECK(out[2], -BADFD);
    CHECK(out[3], -BADFD);
    CHECK(out[4], -BADFD);
    CHECK(out[5], 2);
    CHECK(out[6], -BADFD);
    CHECK(out[7], 2);
    drop(HIGH);
    drop(fd);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

// An O_PATH copy must not regain data rights when its new process adopts
// the shared description. Linux also ignores write and truncation flags.
static void path_child(void) {
    static char path[] = TEST_ROOT "00000000-path-copy";
    enum { TRUNC = 01000, FIONBIO = 0x5421, MMAP = 222, PROT_READ = 1, SHARED = 1 };
    number original = low_open(AT_FDCWD, private_path(path), RDWR | CREATE | EXCL);
    CHECK(sc(WRITE, original, PTR("abc"), 3, 0), 3);
    number fd = low_open(AT_FDCWD, path, PATH_FLAG | NONBLOCK | RDWR | TRUNC);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    int p[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    number id = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (!id) {
        output = p[1];
        int guard = 1;
        CHECK(out[1] = sc(READ, HIGH, PTR(&guard), 1, 0), -BADFD);
        CHECK(guard, 1);
        CHECK(out[2] = regular_size(HIGH), 3);
        CHECK(out[3] = ctl(HIGH, SETFL, NONBLOCK), -BADFD);
        CHECK(out[4] = sc(IOCTL, fd, FIONBIO, PTR(&guard), 0), -BADFD);
        CHECK(out[5] = sc5(MMAP, 0, 4096, PROT_READ, SHARED, HIGH), -BADFD);
        CHECK(out[6] = ctl(HIGH, GETFL, 0), PATH_FLAG);
        CHECK(ctl(HIGH, SETFD, 1), 0);
        CHECK(out[7] = mark(HIGH), 1);
        finish();
    }
    collect_child_packet(id, p);
    CHECK(mark(HIGH), 0);
    CHECK(mark(fd), 1);
    CHECK(regular_size(original), 3);
    CHECK(sc(SEEK, original, 0, SET, 0), 0);
    CHECK(next_byte(original), 'a');
    drop(original);
    drop(HIGH);
    drop(fd);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

// A path handle identifies this link even if its name now denotes another.
static void path_link(void) {
    enum { SYMLINKAT = 36, READLINKAT = 78, NOFOLLOW = 0100000 };
    static char path[] = TEST_ROOT "00000000-link";
    CHECK(sc(SYMLINKAT, PTR("left"), AT_FDCWD, PTR(private_path(path)), 0), 0);
    number fd = low_open(AT_FDCWD, path, PATH_FLAG | NOFOLLOW);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    drop(fd);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
    CHECK(sc(SYMLINKAT, PTR("right"), AT_FDCWD, PTR(path), 0), 0);
    char target[6] = "?????";
    CHECK(out[1] = ctl(HIGH, GETFL, 0), PATH_FLAG | NOFOLLOW);
    CHECK(out[2] = sc(READLINKAT, HIGH, PTR(""), PTR(target), 2), 2);
    CHECK(out[3] = target[0], 'l');
    CHECK(out[4] = target[1], 'e');
    CHECK(out[5] = target[2], '?');
    target[0] = target[1] = '?';
    CHECK(out[6] = sc(READLINKAT, HIGH, PTR(""), PTR(target), sizeof target), 4);
    CHECK(target[0], 'l');
    CHECK(target[1], 'e');
    CHECK(target[2], 'f');
    CHECK(out[7] = target[3], 't');
    CHECK(target[4], '?');
    drop(HIGH);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

// Check the absence of data rights on the boot archive and a directory.
static void path_boot(void) {
    number fd = low_open(AT_FDCWD, "/usr/bin/python3.11", PATH_FLAG);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    drop(fd);
    char guard[128] = {'?'};
    out[1] = ctl(HIGH, GETFL, 0);
    out[2] = regular_size(HIGH) > 0;
    out[3] = sc(READ, HIGH, PTR(guard), 1, 0);
    out[4] = sc(67 /* pread64 */, HIGH, PTR(guard), 1, 0);
    out[5] = sc(SEEK, HIGH, 0, SET, 0);
    number map = sc5(222 /* mmap */, 0, 4096, 1, 2, HIGH);
    out[6] = map < 0 ? map : 0;
    drop(HIGH);
    fd = low_open(AT_FDCWD, "/usr/bin", PATH_FLAG | DIRECTORY);
    out[7] = sc(61 /* getdents64 */, fd, PTR(guard), sizeof guard, 0);
    CHECK(out[1], PATH_FLAG);
    CHECK(out[2], 1);
    for (int i = 3; i <= 7; ++i)
        CHECK(out[i], -BADFD);
    CHECK(guard[0], '?');
    drop(fd);
}

// A rejected fixed replacement must leave the original page in place.
static void path_fixed(void) {
    enum { MMAP = 222, MUNMAP = 215, SHARED = 1, PRIVATE = 2, FIXED = 16, ANONYMOUS = 32,
           WRONLY = 1, ACCES = 13 };
    static char path[] = TEST_ROOT "00000000-fixed";
    number original = low_open(AT_FDCWD, private_path(path), RDWR | CREATE | EXCL);
    CHECK(sc(WRITE, original, PTR("a"), 1, 0), 1);
    number fd = low_open(AT_FDCWD, path, PATH_FLAG);
    CHECK(ctl(fd, DUPFD, HIGH), HIGH);
    number page = sc5(MMAP, 0, 4096, 3, PRIVATE | ANONYMOUS, -1);
    CHECK(page > 0, 1);
    volatile char *bytes = (volatile char *)page;
    bytes[0] = 'z';
    bytes[4095] = 'x';
    number ret = sc5(MMAP, page, 4096, 1, PRIVATE | FIXED, HIGH);
    out[1] = ret < 0 ? ret : 0;
    CHECK(out[1], -BADFD);
    CHECK(bytes[0], 'z');
    CHECK(bytes[4095], 'x');
    CHECK(sc5(MMAP, page, 4096, 1, SHARED | FIXED, HIGH), -BADFD);
    number writer = low_open(AT_FDCWD, path, WRONLY);
    for (int type = SHARED; type <= PRIVATE; ++type) {
        CHECK(sc5(MMAP, page, 4096, 1, type | FIXED, writer), -ACCES);
        CHECK(bytes[0], 'z');
        CHECK(bytes[4095], 'x');
        bytes[0] = 'z';
        bytes[4095] = 'x';
    }
    drop(writer);
    out[2] = sc(WRITE, original, page, 1, 0);
    out[3] = regular_size(original);
    CHECK(out[2], 1);
    CHECK(out[3], 2);
    CHECK(out[4] = sc(SEEK, original, 1, SET, 0), 1);
    CHECK(out[5] = next_byte(original), 'z');
    CHECK(out[6] = sc(MUNMAP, page, 4096, 0, 0), 0);
    CHECK(out[7] = ctl(HIGH, GETFL, 0), PATH_FLAG);
    drop(HIGH);
    drop(fd);
    drop(original);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

static void path_flags(void) {
    word ignored = RDWR | NONBLOCK | CREATE | EXCL | 01000;
    number file = low_open(AT_FDCWD, "/usr/bin/python3.11", PATH_FLAG | ignored);
    number root = low_open(AT_FDCWD, "/", PATH_FLAG);
    number dir = low_open(AT_FDCWD, "/", PATH_FLAG | DIRECTORY);
    number tmp = low_open(AT_FDCWD, "/tmp", PATH_FLAG);
    CHECK(out[1] = ctl(file, GETFL, 0), PATH_FLAG);
    CHECK(out[2] = ctl(root, GETFL, 0), PATH_FLAG);
    CHECK(out[3] = ctl(dir, GETFL, 0), PATH_FLAG | DIRECTORY);
    CHECK(out[4] = ctl(tmp, GETFL, 0), PATH_FLAG);
    CHECK(out[5] = regular_size(file) > 0, 1);
    CHECK(out[6] = ctl(root, SETFL, NONBLOCK), -BADFD);
    CHECK(out[7] = sc(OPENAT, file, PTR("leaf"), PATH_FLAG, 0), -20);
    drop(tmp);
    drop(dir);
    drop(root);
    drop(file);
}

static number lock_first_byte(number fd) {
    struct lock { short kind, origin; int pad; number first, length; int pid, tail; };
    _Static_assert(sizeof(struct lock) == 32 && __builtin_offsetof(struct lock, first) == 8 &&
                   __builtin_offsetof(struct lock, pid) == 24, "AArch64 flock");
    struct lock request = {WRLCK, SET, 0, 0, 1, 0, 0};
    return ctl(fd, SETLK, PTR(&request));
}

// A process cannot conflict with its own POSIX lock. Have a separate
// process open the same path, try without waiting, and report only its errno.
static number contend(const char *path) {
    number id = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (id < 0)
        fail(__LINE__, id);
    if (!id) {
        number fd = sc(OPENAT, AT_FDCWD, PTR(path), RDWR | CLOEXEC, 0);
        number rc = fd < 0 ? -255 : lock_first_byte(fd);
        sc(EXIT_GROUP, rc <= 0 && rc >= -127 ? -rc : 255, 0, 0, 0);
        __builtin_trap();
    }
    int status = -1;
    number waited;
    do {
        waited = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (waited == -INTR);
    CHECK(waited, id);
    CHECK(status & 255, 0);
    return -(status >> 8);
}

// Closing even an unused copy releases this process's locks on the file.
// A mark or a rejected replacement must preserve them. EDGE stays open.
static void alias_lock(number mode) {
    static char path[] = TEST_ROOT "00000000-lock";
    number fd = low_open(AT_FDCWD, private_path(path), RDWR | CREATE | EXCL);
    CHECK(ctl(fd, DUPFD, EDGE), EDGE);
    drop(fd);
    out[1] = mode;
    CHECK(out[2] = lock_first_byte(EDGE), 0);
    CHECK(out[3] = contend(path), -AGAIN);
    CHECK(sc(DUP3, EDGE, ALIAS, 0, 0), ALIAS);
    if (mode == BY_RANGE) {
        CHECK(sc(CLOSE_RANGE, FIRST, EDGE - 1, MARK_RANGE, 0), 0);
        CHECK(mark(ALIAS), 1);
    } else if (mode == BY_WIDE_RANGE) {
        CHECK(sc(CLOSE_RANGE, (1UL << 32) | FIRST, (2UL << 32) | (EDGE - 1),
                 (3UL << 32) | MARK_RANGE, 0), 0);
        CHECK(mark(ALIAS), 1);
    } else if (mode == BY_DUP) {
        CHECK(mark(EXACT), -BADFD);
        CHECK(sc(DUP3, EXACT, ALIAS, 0, 0), -BADFD);
        CHECK(mark(ALIAS), 0);
    }
    CHECK(out[4] = contend(path), -AGAIN);
    if (mode == BY_CLOSE)
        CHECK(out[5] = sc(CLOSE, ALIAS, 0, 0, 0), 0);
    else if (mode == BY_WIDE_CLOSE)
        CHECK(out[5] = sc(CLOSE, (1LL << 32) | ALIAS, 0, 0, 0), 0);
    else if (mode == BY_RANGE)
        CHECK(out[5] = sc(CLOSE_RANGE, FIRST, EDGE - 1, 0, 0), 0);
    else if (mode == BY_WIDE_RANGE)
        CHECK(out[5] = sc(CLOSE_RANGE, (2UL << 32) | FIRST, (1UL << 32) | (EDGE - 1),
                          1UL << 32, 0), 0);
    else
        CHECK(out[5] = sc(DUP3, 0, ALIAS, 0, 0), ALIAS);
    CHECK(out[6] = contend(path), 0);
    CHECK(out[7] = mark(ALIAS), mode == BY_DUP ? 0 : -BADFD);
    CHECK(mark(EDGE), 0);
    if (mode == BY_DUP)
        drop(ALIAS);
    drop(EDGE);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(path), 0, 0), 0);
}

static char first_dir[] = TEST_ROOT "00000000-dir-a";

static NEVER void child_create(rights_args *a) {
    if (sc(DUP3, a->result, 1, 0, 0) != 1) {
        sc(EXIT_GROUP, 3, 0, 0, 0);
        __builtin_trap();
    }
    out[1] = a->mode;
    number dir = ALIAS;
    if (a->mode == CHILD_ALIAS) {
        CHECK(out[2] = sc(DUP3, HIGH, ALIAS, 0, 0), ALIAS);
        CHECK(out[3] = sc(DUP3, a->source, HIGH, 0, 0), HIGH);
    } else {
        // Deliberately reuse the number that still names B in the parent.
        drop(a->source);
        dir = low_open(AT_FDCWD, first_dir, DIRECTORY);
        CHECK(out[2] = (dir == a->source), 1);
        CHECK(out[3] = mark(dir), 1);
    }
    number made = low_open(dir, "item", RDWR | CREATE | EXCL);
    CHECK(out[4] = sc(CLOSE, made, 0, 0, 0), 0);
    finish();
}

// The child must create A/item even when its old source number names B.
// Independently check both absolute paths and the parent's retained HIGH.
static void child_directory(number mode) {
    static char second[] = TEST_ROOT "00000000-dir-b";
    static char good[] = TEST_ROOT "00000000-dir-a/item";
    static char wrong[] = TEST_ROOT "00000000-dir-b/item";
    private_path(good);
    private_path(wrong);
    CHECK(sc(MKDIRAT, AT_FDCWD, PTR(private_path(first_dir)), 0700, 0), 0);
    CHECK(sc(MKDIRAT, AT_FDCWD, PTR(private_path(second)), 0700, 0), 0);
    number first = low_open(AT_FDCWD, first_dir, DIRECTORY);
    CHECK(ctl(first, DUPFD, HIGH), HIGH);
    rights_args a;
    a.mode = mode;
    a.source = low_open(AT_FDCWD, second, DIRECTORY);
    int p[2];
    CHECK(sc(PIPE2, PTR(p), NONBLOCK | CLOEXEC, 0, 0), 0);
    a.result = p[1];
    number id = rights_spawn(0x4111, rights_stack + sizeof rights_stack, child_create, &a);
    collect_child_packet(id, p);
    CHECK(out[1], mode);
    CHECK(out[5] = sc(OPENAT, AT_FDCWD, PTR(wrong), CLOEXEC, 0), -ENOENT);
    number made = low_open(AT_FDCWD, good, 0);
    CHECK(out[6] = regular_size(made), 0);
    drop(made);
    CHECK(sc(OPENAT, a.source, PTR("item"), CLOEXEC, 0), -ENOENT);
    CHECK(out[7] = sc(UNLINKAT, HIGH, PTR("item"), 0, 0), 0);
    CHECK(sc(OPENAT, AT_FDCWD, PTR(good), CLOEXEC, 0), -ENOENT);
    drop(first);
    drop(HIGH);
    drop(a.source);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(first_dir), REMOVEDIR, 0), 0);
    CHECK(sc(UNLINKAT, AT_FDCWD, PTR(second), REMOVEDIR, 0), 0);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 2) {
        CHECK(argv[1][0] != 0 && argv[1][1] == 0, 1);
        switch (argv[1][0]) {
        case '1': after_fork(); break;
        case '2': after_counter(); break;
        case '4': after_many(); break;
        case '5': after_rights(EDGE); break;
        case '6': after_rights(EDGE - 1); break;
        case '7': after_relay(); break;
        case '8': after_unseen(); break;
        case 'R': after_child_right(); break;
        default: fail(__LINE__, argv[1][0]);
        }
        finish();
    }
    CHECK(argc, 1);
    unsigned char mode = 255;
    CHECK(sc(READ, 0, PTR(&mode), 1, 0), 1);
    if (mode > PATH_FLAGS)
        fail(__LINE__, mode);
    set_soft(mode == 3 || mode == 4 ? 512 : 8192);
    switch (mode) {
    case 0: high_devices(); break;
    case 1: fork_exec(argv); break;
    case 2: high_counter(argv);
    case 3: ranges(); break;
    case 4: many_aliases(argv);
    case 5: high_rights(argv, 0);
    case 6: high_rights(argv, 1);
    case 7: received_lifetime(); break;
    case 8: short_delivery(1, 0); break;
    case 9: short_delivery(2, 0); break;
    case 10: short_delivery(1, 1); break;
    case 11: short_delivery(2, 1); break;
    case 12: displaced_pins(); break;
    case 13: relay_exec(argv);
    case 14: nested_counter(0); break;
    case 15: queued_counter(); break;
    case 16: shared_wake(); break;
    case 17: unseen_close(argv);
    case 18: nested_counter(1); break;
    case 19: nested_poll(0); break;
    case 20: nested_poll(1); break;
    case 21:
    case 22:
    case 23:
    case 24:
    case 25: child_rights(argv, mode); break;
    case 26: shared_file(); break;
    case 27: reused_file(); break;
    case 28: relative_file(0); break;
    case BY_CLOSE:
    case BY_WIDE_CLOSE:
    case BY_WIDE_RANGE:
    case BY_RANGE:
    case BY_DUP: alias_lock(mode); break;
    case CHILD_ALIAS:
    case CHILD_OPEN: child_directory(mode); break;
    case PATH_ONLY: path_only(); break;
    case PATH_CHILD: path_child(); break;
    case PATH_DIRECTORY: relative_file(PATH_FLAG); break;
    case PATH_LINK: path_link(); break;
    case PATH_BOOT: path_boot(); break;
    case PATH_FIXED: path_fixed(); break;
    case PATH_FLAGS: path_flags(); break;
    default: fail(__LINE__, mode);
    }
    finish();
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
