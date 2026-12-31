// Linux AArch64 RLIMIT_NOFILE. The original process only observes its limits.
// Every setter runs in a private fork child. No libc, privileged operation,
// fixed launch limits or shared descriptor table. Only the parent prints.
typedef unsigned long word;
typedef long number;
typedef struct { word soft, hard; } limits;
#define PTR(p) ((word)(p))
#define NORETURN __attribute__((noreturn))
enum {
    EVENTFD2 = 19, DUP = 23, DUP3 = 24, FCNTL = 25, CLOSE = 57, PIPE2 = 59,
    READ = 63, WRITE = 64, EXIT_GROUP = 94, GETRLIMIT = 163, SETRLIMIT = 164,
    GETPID = 172, CLONE = 220, EXECVE = 221, WAIT4 = 260, PRLIMIT64 = 261,
    NOFILE = 7, SIGCHLD = 17, NONBLOCK = 0x800, F_DUPFD = 0, F_GETFD = 1,
    F_DUPFD_CLOEXEC = 1030, EINTR = 4, EBADF = 9, EFAULT = 14, EINVAL = 22,
    EMFILE = 24
};

static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static number out[8], output = 1;
_Static_assert(sizeof(out) == 64 && sizeof(limits) == 16 && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__,
               "expected Linux AArch64 LP64 little endian");

static NORETURN void finish(void) {
    number sent = sc(WRITE, output, PTR(out), sizeof out, 0);
    sc(EXIT_GROUP, sent == sizeof out ? !!out[0] : 2, 0, 0, 0);
    __builtin_trap();
}

static NORETURN void fail(number line, number actual) {
    out[0] = line;
    out[1] = actual;
    finish();
}

#define EXPECT(expr, expected) do { number got_ = (expr); \
    if (got_ != (number)(expected)) fail(__LINE__, got_); } while (0)
#define PAIR(actual, s, h) do { limits pair_ = (actual); \
    EXPECT(pair_.soft, s); EXPECT(pair_.hard, h); } while (0)

static number pid(void) {
    number id = sc(GETPID, 0, 0, 0, 0);
    if (id <= 0)
        fail(__LINE__, id);
    return id;
}

static limits current(void) {
    limits r = {~0UL, 0};
    EXPECT(sc(GETRLIMIT, NOFILE, PTR(&r), 0, 0), 0);
    return r;
}

static number change(word soft, word hard) {
    limits r = {soft, hard};
    return sc(SETRLIMIT, NOFILE, PTR(&r), 0, 0);
}

static number exchange(number self, const limits *next, limits *old) {
    return sc(PRLIMIT64, self, NOFILE, PTR(next), PTR(old));
}

static number copy(number fd, number floor) { return sc(FCNTL, fd, F_DUPFD, floor, 0); }
static number dupfd(number fd) { return sc(DUP, fd, 0, 0, 0); }
static number mark(number fd) { return sc(FCNTL, fd, F_GETFD, 0, 0); }
static void drop(number fd) { EXPECT(sc(CLOSE, fd, 0, 0, 0), 0); }

static number counter(void) {
    number fd = sc(EVENTFD2, 41, NONBLOCK, 0, 0);
    if (fd < 3 || fd >= 62)
        fail(__LINE__, fd);
    return fd;
}

// The writer produces one 64-byte packet. Reap before reading the nonblocking
// pipe so an early child death cannot hang the reader or be mistaken for pass.
static int in_child(void) {
    int channel[2] = {-1, -1};
    EXPECT(sc(PIPE2, PTR(channel), NONBLOCK, 0, 0), 0);
    if (channel[0] < 3 || channel[1] < 3 || channel[0] == channel[1])
        fail(__LINE__, channel[1]);
    number id = sc(CLONE, SIGCHLD, 0, 0, 0);
    if (id < 0)
        fail(__LINE__, id);
    if (!id) {
        output = channel[1];
        drop(channel[0]);
        return 1;
    }
    drop(channel[1]);
    int status = -1;
    number rc;
    do {
        rc = sc(WAIT4, id, PTR(&status), 0, 0);
    } while (rc == -EINTR);
    EXPECT(rc, id);
    if (status != 0 && status != (1 << 8))
        fail(__LINE__, status);
    EXPECT(sc(READ, channel[0], PTR(out), sizeof out, 0), sizeof out);
    drop(channel[0]);
    EXPECT(status, !!out[0] << 8);
    if (out[0])
        finish();
    return 0;
}

// Lowering the ceiling does not revoke an existing number. A failed dup3
// must neither replace its target nor clear the close-on-exec mark.
static void lowered(word hard) {
    EXPECT(change(96, hard), 0);
    number fd = counter();
    number high = sc(FCNTL, fd, F_DUPFD_CLOEXEC, 64, 0);
    EXPECT(high, 64);
    EXPECT(change(64, hard), 0);
    PAIR(current(), 64, hard);
    EXPECT(out[2] = sc(DUP3, fd, high, 0, 0), -EBADF);
    EXPECT(mark(high), 1);
    EXPECT(out[3] = copy(fd, 64), -EINVAL);
    EXPECT(sc(FCNTL, fd, F_DUPFD_CLOEXEC, 64, 0), -EINVAL);
    EXPECT(sc(READ, high, PTR(&out[4]), sizeof(number), 0), 8);
    EXPECT(out[4], 41);
    EXPECT(out[5] = copy(high, 63), 63);
    EXPECT(copy(fd, 63), -EMFILE);
    limits next = {96, hard}, old = {0, 0};
    EXPECT(exchange(0, &next, &old), 0);
    PAIR(old, 64, hard);
    PAIR(current(), 96, hard);
    EXPECT(out[6] = sc(DUP3, fd, high, 0, 0), 64);
    EXPECT(mark(high), 0);
    drop(high);
    EXPECT(out[7] = copy(fd, 64), 64);
}

// Reserve 62 and 63 ourselves and fill lower holes by allocation only. Never
// replace or close a predicted slot without first proving we acquired it.
static number full(word hard) {
    EXPECT(change(64, hard), 0);
    PAIR(current(), 64, hard);
    number fd = counter();
    EXPECT(copy(fd, 62), 62);
    EXPECT(copy(fd, 63), 63);
    for (int i = 0; i < 64; ++i) {
        number n = dupfd(fd);
        if (n == -EMFILE) {
            // Prove that the allocator did not stop prematurely. The guest
            // driver supplies the three standard streams.
            for (int i = 3; i < 64; ++i) {
                number flags = mark(i);
                if (flags < 0 || flags > 1) {
                    out[2] = i;
                    fail(__LINE__, flags);
                }
            }
            return fd;
        }
        if (n < 3 || n >= 62)
            fail(__LINE__, n);
    }
    fail(__LINE__, 64);
}

static void one_free(word hard) {
    number fd = full(hard);
    drop(63);
    EXPECT(mark(64), -EBADF);
    int ends[2] = {-101, -202};
    EXPECT(out[2] = sc(PIPE2, PTR(ends), NONBLOCK, 0, 0), -EMFILE);
    EXPECT(ends[0], -101);
    EXPECT(ends[1], -202);
    EXPECT(mark(63), -EBADF);
    EXPECT(mark(64), -EBADF);
    EXPECT(out[3] = dupfd(fd), 63);
    EXPECT(out[4] = dupfd(fd), -EMFILE);
    EXPECT(out[5] = sc(EVENTFD2, 0, NONBLOCK, 0, 0), -EMFILE);
    drop(62);
    drop(63);
    EXPECT(sc(PIPE2, PTR(ends), NONBLOCK, 0, 0), 0);
    EXPECT(out[6] = ends[0], 62);
    EXPECT(out[7] = ends[1], 63);
    word sent = 53, got = 0;
    EXPECT(sc(WRITE, ends[1], PTR(&sent), sizeof sent, 0), 8);
    EXPECT(sc(READ, ends[0], PTR(&got), sizeof got, 0), 8);
    EXPECT(got, sent);
}

// The grandchild re-enters with the private report descriptor as two digits.
// Neither the original process nor the intermediate child execs.
static NORETURN void reenter(const char *slot) {
    if (slot[0] < '0' || slot[0] > '9' || slot[1] < '0' || slot[1] > '9' || slot[2])
        fail(__LINE__, -1);
    number fd = (slot[0] - '0') * 10 + slot[1] - '0';
    if (fd < 3 || fd >= 71)
        fail(__LINE__, fd);
    output = fd;
    limits r = current();
    EXPECT(out[2] = r.soft, 72);
    EXPECT(out[3] = r.hard, 88);
    EXPECT(out[4] = copy(output, 71), 71);
    EXPECT(out[5] = copy(output, 72), -EINVAL);
    finish();
}

static void inherited(char **argv, limits initial) {
    limits before = {0, 0}, next = {96, 112};
    EXPECT(exchange(pid(), &next, &before), 0);
    PAIR(before, initial.soft, initial.hard);
    PAIR(current(), 96, 112);
    limits invalid = {97, 96}, sentinel = {17, 18};
    EXPECT(exchange(0, &invalid, &sentinel), -EINVAL);
    PAIR(sentinel, 17, 18);
    EXPECT(change(97, 96), -EINVAL);
    PAIR(current(), 96, 112);
    if (in_child()) {
        PAIR(current(), 96, 112);
        limits child = {72, 88}, old = {0, 0};
        EXPECT(exchange(0, &child, &old), 0);
        PAIR(old, 96, 112);
        PAIR(current(), 72, 88);
        if (output >= 71)
            fail(__LINE__, output);
        char slot[3] = {'0' + output / 10, '0' + output % 10, 0};
        char *args[] = {argv[0], "2", slot, 0};
        fail(__LINE__, sc(EXECVE, PTR(argv[0]), PTR(args), PTR(argv + 2), 0));
    }
    limits after = {0, 0};
    EXPECT(exchange(pid(), 0, &after), 0);
    EXPECT(out[6] = after.soft, 96);
    EXPECT(out[7] = after.hard, 112);
}

// prlimit64 copies the proposed pair in before it copies the previous pair
// out. An output fault does not undo a successful change.
static void copy_order(word hard) {
    EXPECT(change(83, hard), 0);
    limits pair = {68, hard};
    EXPECT(exchange(pid(), &pair, &pair), 0);
    EXPECT(out[2] = pair.soft, 83);
    EXPECT(pair.hard, hard);
    limits seen = current(), next = {79, hard};
    EXPECT(out[3] = seen.soft, 68);
    EXPECT(seen.hard, hard);
    EXPECT(out[4] = sc(PRLIMIT64, 0, NOFILE, 1, PTR(&pair)), -EFAULT);
    PAIR(pair, 83, hard);
    PAIR(current(), 68, hard);
    EXPECT(out[5] = sc(PRLIMIT64, 0, NOFILE, PTR(&next), 1), -EFAULT);
    seen = current();
    EXPECT(out[6] = seen.soft, 79);
    EXPECT(seen.hard, hard);
    EXPECT(out[7] = sc(GETRLIMIT, NOFILE, 0, 0, 0), -EFAULT);
    EXPECT(sc(SETRLIMIT, NOFILE, 0, 0, 0), -EFAULT);
    PAIR(current(), 79, hard);
}

// More than 64 slots stay occupied, yet two holes below 64 remain usable.
// Conversely, closing a higher descriptor creates no usable lower hole.
static void holes(word hard) {
    number fd = full(hard);
    EXPECT(change(96, hard), 0);
    for (int i = 64; i < 72; ++i)
        EXPECT(copy(fd, 64), i);
    drop(62);
    drop(63);
    EXPECT(change(64, hard), 0);
    PAIR(current(), 64, hard);
    EXPECT(out[2] = dupfd(71), 62);
    EXPECT(out[3] = sc(EVENTFD2, 0, NONBLOCK, 0, 0), 63);
    EXPECT(out[4] = dupfd(fd), -EMFILE);
    drop(64);
    EXPECT(out[5] = dupfd(fd), -EMFILE);
    EXPECT(sc(READ, 71, PTR(&out[6]), sizeof(number), 0), 8);
    EXPECT(out[6], 41);
    EXPECT(change(96, hard), 0);
    EXPECT(out[7] = dupfd(fd), 64);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 3 && argv[1][0] == '2' && !argv[1][1])
        reenter(argv[2]);
    EXPECT(argc, 1);
    unsigned char mode = 255;
    EXPECT(sc(READ, 0, PTR(&mode), 1, 0), 1);
    if (mode > 4)
        fail(__LINE__, mode);
    limits initial = current(), observed = {~0UL, 0};
    EXPECT(exchange(pid(), 0, &observed), 0);
    PAIR(observed, initial.soft, initial.hard);
    if (initial.soft > initial.hard || initial.hard < 112)
        fail(__LINE__, initial.hard);
    if (in_child()) {
        PAIR(current(), initial.soft, initial.hard);
        switch (mode) {
        case 0: lowered(initial.hard); break;
        case 1: one_free(initial.hard); break;
        case 2: inherited(argv, initial); break;
        case 3: copy_order(initial.hard); break;
        case 4: holes(initial.hard); break;
        }
    } else {
        PAIR(current(), initial.soft, initial.hard);
    }
    finish();
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
