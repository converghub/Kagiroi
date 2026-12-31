// AArch64 Linux. A dup or a copied table shares the open file description,
// but not the descriptor number's close-on-exec mark or its later replacement.
typedef unsigned long word;
typedef long number;
#define PTR(x) ((word)(x))
#define NORETURN __attribute__((noreturn))
enum { PIPE, MEMFD, DEVICES, VFORK_PIPE, VFORK_ZERO };
enum { GETFD = 1, SETFD, GETFL, SETFL, DUPFD_CLOEXEC = 1030 };
enum { APPEND = 0x400, NONBLOCK = 0x800, BOTH = APPEND | NONBLOCK, CLOEXEC = 0x80000 };
enum { THREAD = 0x10f00, SHARED_CHILD = 0x4111, STACK = 65536 };

static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                  x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5),
                 "r"(x8) : "cc", "memory");
    return x0;
}

static NORETURN void leave(word code) {
    sc(93, code, 0, 0, 0);
    __builtin_trap();
}

static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(word), word i) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static unsigned char __attribute__((aligned(16))) stacks[2][2][STACK];
static unsigned char mode;
static word failure, deadline;
static number result[8], parent;
static word load(word *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static void store(word *p, word v) { __atomic_store_n(p, v, __ATOMIC_RELEASE); }

// The first failure reports its source line and signed low word. Only the
// leader writes stdout. No task ID, allocated fd or timing in a success row.
static void fail(word line, number detail) {
    word empty = 0, value = (line << 32) | (unsigned)detail;
    __atomic_compare_exchange_n(&failure, &empty, value, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
}
#define EXPECT(expr, want) do { number got = (expr); if (got != (want)) { \
    fail(__LINE__, got); return; } } while (0)
#define VALID(fd) do { if ((fd) < 3) { fail(__LINE__, fd); return; } } while (0)

static word now(void) {
    word ts[2];
    number rc = sc(113, 1, PTR(ts), 0, 0); // CLOCK_MONOTONIC
    if (rc || ts[1] >= 1000000000UL) {
        fail(__LINE__, rc);
        return ~0UL;
    }
    return ts[0] * 1000000000UL + ts[1];
}

static int tick(word limit, word attempt) {
    if (attempt >= 2000 || now() >= limit)
        return 0;
    word ts[2] = {0, 1000000};
    number rc = sc(101, PTR(ts), 0, 0, 0);
    if (rc && rc != -4) {
        fail(__LINE__, rc);
        return 0;
    }
    return 1;
}

static int await(word *flag, word target, word line) {
    for (word n = 0; !load(&failure); ++n) {
        if (load(flag) == target)
            return 1;
        if (!tick(deadline, n)) {
            fail(line, target);
            break;
        }
    }
    return 0;
}

static number reap(number id, int *status) {
    for (word n = 0;; ++n) {
        number rc = sc(260, id, PTR(status), 1, 0); // wait4(WNOHANG)
        if ((rc && rc != -4) || !tick(deadline + 600000000UL, n))
            return rc;
    }
}

static number ctl(number fd, word op, word arg) { return sc(25, fd, op, arg, 0); }
static number device(const char *path, word flags) { return sc(56, -100, PTR(path), flags, 0); }
static number flags(number fd) {
    number value = ctl(fd, GETFL, 0);
    // Include access mode and reject leaked O_CLOEXEC. Ignore forced O_LARGEFILE.
    return value < 0 ? value : value & (3 | BOTH | CLOEXEC);
}

// Do the empty read on a separate thread. Even a broken GETFL/read pairing
// cannot leave the leader stuck. A timed-out read gets a wakeup before exit.
static word read_done;
static number read_rc;
static NORETURN void empty_read(word fd) {
    char byte;
    number f = flags(fd);
    if (f != BOTH)
        fail(__LINE__, f);
    else
        read_rc = sc(63, fd, PTR(&byte), 1, 0);
    store(&read_done, 1);
    leave(0);
}

static void pipes(void) {
    int p[2], q[2];
    EXPECT(sc(59, PTR(p), CLOEXEC, 0, 0), 0);
    EXPECT(sc(59, PTR(q), 0, 0, 0), 0);
    VALID(p[0]);
    VALID(p[1]);
    VALID(q[0]);
    VALID(q[1]);
    number alias = sc(23, p[0], 0, 0, 0);
    VALID(alias);
    EXPECT(sc(24, alias, q[1], CLOEXEC, 0), q[1]);
    EXPECT(ctl(p[0], GETFD, 0), 1);
    EXPECT(ctl(alias, GETFD, 0), 0);
    EXPECT(ctl(p[0], SETFD, 0), 0);
    EXPECT(ctl(p[0], GETFD, 0), 0);
    EXPECT(ctl(q[1], GETFD, 0), 1);
    EXPECT(ctl(alias, SETFL, BOTH), 0);
    EXPECT(result[3] = flags(p[0]), BOTH);
    EXPECT(result[4] = flags(q[1]), BOTH);
    EXPECT(flags(p[1]), 1);
    EXPECT(flags(q[0]), 0);
    number tid = spawn(THREAD, stacks[0][0] + STACK, empty_read, p[0]);
    if (tid <= 0 || tid == parent) {
        fail(__LINE__, tid);
        return;
    }
    if (!await(&read_done, 1, __LINE__)) {
        sc(64, p[1], PTR("!"), 1, 0);
        for (word n = 0; !load(&read_done) && tick(deadline + 600000000UL, n); ++n) {}
        return;
    }
    EXPECT(result[5] = read_rc, -11);
    EXPECT(ctl(q[1], SETFL, APPEND), 0);
    EXPECT(result[6] = flags(alias), APPEND);
    EXPECT(flags(p[0]), APPEND);
    EXPECT(ctl(p[0], SETFL, 0), 0);
    EXPECT(result[7] = flags(q[1]), 0);
    EXPECT(flags(alias), 0);
    EXPECT(ctl(q[1], GETFD, 0), 1);
}

// The private child uses its own memory. Return a failing line in the
// wait status. Its read, write and relative seek all contribute to f_pos.
static void file_child(number fd, number alias) {
    unsigned char c = 0;
    EXPECT(sc(63, fd, PTR(&c), 1, 0), 1);
    EXPECT(c, 'b');
    EXPECT(sc(64, alias, PTR("X"), 1, 0), 1);
    EXPECT(sc(62, fd, 0, 1, 0), 3);
    EXPECT(sc(67, fd, PTR(&c), 1, 2), 1);
    EXPECT(c, 'X');
    EXPECT(sc(62, alias, 0, 1, 0), 3);
    EXPECT(sc(68, alias, PTR("Y"), 1, 0), 1);
    EXPECT(sc(62, fd, 0, 1, 0), 3);
    EXPECT(sc(62, alias, 1, 1, 0), 4);
    EXPECT(ctl(alias, SETFL, APPEND), 0);
    EXPECT(ctl(alias, SETFD, 1), 0);
    EXPECT(ctl(alias, GETFD, 0), 1);
}
_Static_assert(__LINE__ < 256, "child error must fit in wait status");

static void memfd(void) {
    number fd = sc(279, PTR("offset"), 1, 0, 0); // memfd_create(MFD_CLOEXEC)
    VALID(fd);
    number alias = sc(23, fd, 0, 0, 0);
    VALID(alias);
    EXPECT(sc(64, fd, PTR("abcdef"), 6, 0), 6);
    EXPECT(sc(62, alias, 1, 0, 0), 1);
    number id = sc(220, 17, 0, 0, 0); // clone(SIGCHLD)
    if (!id) {
        file_child(fd, alias);
        leave(load(&failure) >> 32);
    }
    if (id < 0 || id == parent) {
        fail(__LINE__, id);
        return;
    }
    int status = -1;
    EXPECT(reap(id, &status), id);
    EXPECT(status, 0);
    EXPECT(ctl(alias, GETFD, 0), 0);
    EXPECT(ctl(fd, GETFD, 0), 1);
    EXPECT(result[3] = sc(62, fd, 0, 1, 0), 4);
    EXPECT(result[4] = flags(fd), 2 | APPEND);
    EXPECT(sc(64, fd, PTR("@"), 1, 0), 1);
    EXPECT(result[5] = sc(62, alias, 0, 1, 0), 7);
    char buf[8] = {0};
    EXPECT(sc(67, alias, PTR(buf), sizeof buf, 0), 7);
    for (word i = 0; i < 7; ++i) {
        EXPECT(buf[i], "YbXdef@"[i]);
        buf[i] = 0;
    }
    EXPECT(buf[7], 0);
    EXPECT(sc(46, alias, 3, 0, 0), 0);
    EXPECT(result[6] = sc(62, fd, 0, 1, 0), 7);
    EXPECT(sc(63, fd, PTR(buf), 1, 0), 0);
    EXPECT(result[7] = sc(67, fd, PTR(buf), sizeof buf, 0), 3);
    for (word i = 0; i < 3; ++i)
        EXPECT(buf[i], "YbX"[i]);
    EXPECT(buf[3], 0);
    EXPECT(sc(62, alias, 0, 2, 0), 3);
}

static void devices(void) {
    number original = device("/dev/null", CLOEXEC);
    VALID(original);
    number saved = sc(23, original, 0, 0, 0);
    VALID(saved);
    number other = device("/dev/null", 0);
    VALID(other);
    number zero = device("/dev/zero", 2 | NONBLOCK);
    VALID(zero);
    number copy = ctl(zero, DUPFD_CLOEXEC, 3);
    VALID(copy);
    EXPECT(ctl(saved, SETFL, BOTH), 0);
    EXPECT(result[3] = flags(original), BOTH);
    EXPECT(flags(other), 0);
    EXPECT(ctl(original, GETFD, 0), 1);
    EXPECT(ctl(saved, GETFD, 0), 0);
    EXPECT(sc(24, zero, original, 0, 0), original);
    EXPECT(ctl(original, GETFD, 0), 0);
    EXPECT(ctl(copy, GETFD, 0), 1);
    EXPECT(result[4] = flags(original), 2 | NONBLOCK);
    EXPECT(ctl(original, SETFL, APPEND), 0);
    EXPECT(result[5] = flags(copy), 2 | APPEND);
    EXPECT(flags(zero), 2 | APPEND);
    EXPECT(flags(saved), BOTH);
    unsigned char c = 0xaa;
    EXPECT(result[6] = sc(63, saved, PTR(&c), 1, 0), 0);
    EXPECT(c, 0xaa);
    EXPECT(result[7] = sc(63, original, PTR(&c), 1, 0), 1);
    EXPECT(c, 0);
    EXPECT(ctl(copy, SETFL, 0), 0);
    EXPECT(flags(original), 2);
    EXPECT(flags(saved), BOTH);
    EXPECT(flags(other), 0);
}

// Two independent issuers are parked in clone(CLONE_VM | CLONE_VFORK).
// Each action has a fresh acknowledgement, even after the second admission.
enum { START = 1, SET, CLEAR, FINISH };
static struct slot {
    word gate, ack, resumed, done;
    number tid, pid;
    int status;
} slots[2];
static number original, saved, peer, replacement;

static void shared_work(word i) {
    struct slot *s = &slots[i];
    s->pid = sc(172, 0, 0, 0, 0);
    if (s->pid <= 0 || s->pid == parent) {
        fail(__LINE__, s->pid);
        return;
    }
    EXPECT(sc(178, 0, 0, 0, 0), s->pid);
    store(&s->ack, START);
    if (!await(&s->gate, SET, __LINE__))
        return;
    // The leader has already rebound original. Both children still have
    // its old unmarked slot. Only child 0 marks saved and creates an alias.
    EXPECT(ctl(original, GETFD, 0), 0);
    EXPECT(ctl(saved, GETFD, 0), 0);
    number alias = original;
    if (!i) {
        EXPECT(flags(original), 0);
        EXPECT(ctl(saved, SETFD, 1), 0);
        alias = sc(23, original, 0, 0, 0);
        VALID(alias);
        if (alias == original || alias == saved || alias == replacement || alias == peer) {
            fail(__LINE__, alias);
            return;
        }
        EXPECT(ctl(alias, SETFL, BOTH), 0);
    }
    EXPECT(flags(alias), BOTH);
    EXPECT(flags(original), BOTH);
    EXPECT(flags(saved), BOTH);
    EXPECT(flags(peer), 1);
    EXPECT(ctl(saved, GETFD, 0), !i);
    EXPECT(ctl(alias, GETFD, 0), 0);
    store(&s->ack, SET);
    if (!await(&s->gate, CLEAR, __LINE__))
        return;
    EXPECT(flags(original), 0);
    EXPECT(flags(saved), 0);
    EXPECT(flags(alias), 0);
    EXPECT(flags(peer), 1);
    EXPECT(ctl(saved, GETFD, 0), !i);
    EXPECT(load(&s->resumed), 0);
    store(&s->ack, CLEAR);
    await(&s->gate, FINISH, __LINE__);
}

static NORETURN void shared_child(word i) {
    shared_work(i);
    leave(load(&failure) ? 90 : 32 + i);
}

static NORETURN void issuer(word i) {
    struct slot *s = &slots[i];
    if (!await(&s->gate, START, __LINE__))
        goto out;
    if (sc(172, 0, 0, 0, 0) != parent || sc(178, 0, 0, 0, 0) != s->tid) {
        fail(__LINE__, i);
        goto out;
    }
    number id = spawn(SHARED_CHILD, stacks[i][1] + STACK, shared_child, i);
    store(&s->resumed, 1);
    if (id <= 0 || id == parent) {
        fail(__LINE__, id);
        goto out;
    }
    if (load(&s->gate) != FINISH)
        fail(__LINE__, i);
    number rc = reap(id, &s->status);
    if (rc != id)
        fail(__LINE__, rc);
    else if (load(&s->ack) != CLEAR || s->pid != id || s->status != (32 + (int)i) << 8)
        fail(__LINE__, s->status);
out:
    store(&s->done, 1);
    leave(0);
}

static void siblings(void) {
    if (mode == VFORK_PIPE) {
        int p[2];
        EXPECT(sc(59, PTR(p), 0, 0, 0), 0);
        original = p[0];
        peer = p[1];
    } else {
        original = device("/dev/zero", 0);
        peer = device("/dev/zero", 1);
    }
    VALID(original);
    VALID(peer);
    saved = sc(23, original, 0, 0, 0);
    VALID(saved);
    replacement = device("/dev/null", 2 | NONBLOCK);
    VALID(replacement);
    for (word i = 0; i < 2; ++i) {
        struct slot *s = &slots[i];
        s->tid = spawn(THREAD, stacks[i][0] + STACK, issuer, i);
        if (s->tid <= 0 || s->tid == parent || (i && s->tid == slots[0].tid)) {
            fail(__LINE__, s->tid);
            return;
        }
        store(&s->gate, START);
        if (!await(&s->ack, START, __LINE__))
            return;
    }
    EXPECT(slots[0].pid != slots[1].pid, 1);
    for (word i = 0; i < 2; ++i) {
        EXPECT(slots[i].pid != slots[0].tid, 1);
        EXPECT(slots[i].pid != slots[1].tid, 1);
    }
    EXPECT(sc(24, replacement, original, CLOEXEC, 0), original);
    EXPECT(ctl(original, GETFD, 0), 1);
    EXPECT(ctl(replacement, GETFD, 0), 0);
    EXPECT(flags(saved), 0);
    // Child 1 must read child 0's change before the leader clears it.
    for (word i = 0; i < 2; ++i) {
        store(&slots[i].gate, SET);
        if (!await(&slots[i].ack, SET, __LINE__))
            return;
    }
    EXPECT(result[3] = flags(saved), BOTH);
    EXPECT(result[4] = flags(original), 2 | NONBLOCK);
    EXPECT(ctl(saved, GETFD, 0), 0);
    EXPECT(flags(peer), 1);
    EXPECT(ctl(saved, SETFL, 0), 0);
    for (word i = 0; i < 2; ++i) {
        store(&slots[i].gate, CLEAR);
        if (!await(&slots[i].ack, CLEAR, __LINE__))
            return;
    }
    for (word n = 2; n; --n) {
        struct slot *s = &slots[n - 1];
        EXPECT(load(&s->resumed), 0);
        store(&s->gate, FINISH);
        if (!await(&s->done, 1, __LINE__))
            return;
    }
    EXPECT(result[5] = flags(saved), 0);
    EXPECT(flags(original), 2 | NONBLOCK);
    EXPECT(flags(replacement), 2 | NONBLOCK);
    EXPECT(ctl(original, GETFD, 0), 1);
    EXPECT(ctl(saved, GETFD, 0), 0);
}

NORETURN void _start(void) {
    if (sc(63, 0, PTR(&mode), 1, 0) != 1 || mode > VFORK_ZERO)
        leave(94);
    result[2] = mode;
    parent = sc(172, 0, 0, 0, 0);
    deadline = now() + 1500000000UL;
    if (parent <= 0 || parent != sc(178, 0, 0, 0, 0))
        fail(__LINE__, parent);
    if (!load(&failure)) {
        if (mode == PIPE)
            pipes();
        else if (mode == MEMFD)
            memfd();
        else if (mode == DEVICES)
            devices();
        else
            siblings();
    }
    if (now() >= deadline)
        fail(__LINE__, mode);
    // A failure releases all cooperative participants. Let each issuer
    // reap its child even when the leader aborted before FINISH.
    if (mode >= VFORK_PIPE) {
        word n = 0;
        for (word i = 0; i < 2; ++i) {
            struct slot *s = &slots[i];
            while (s->tid > 0 && !load(&s->done) && tick(deadline + 900000000UL, n++)) {}
            result[6 + i] = load(&s->done) ? s->status : -1;
            if (!load(&s->done))
                fail(__LINE__, i);
        }
    }
    word error = load(&failure);
    result[0] = error >> 32;
    result[1] = (int)error;
    number rc = sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, error || rc != sizeof result, 0, 0, 0);
    __builtin_trap();
}
