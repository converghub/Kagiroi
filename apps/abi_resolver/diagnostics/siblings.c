// Linux AArch64. Four issuing TIDs share the leader's descriptor table.
// Every child has a separate stack, its own TGID and a copy of that table.
typedef unsigned long word;
typedef long number;
#define PTR(x) ((word)(x))
#define NORETURN __attribute__((noreturn))
#define LIMIT 4
#define STACK 65536
enum {
    REVERSE, REPLACE_IMAGE, FAILED_EXEC, REUSE_FD, PIPE_TO_NULL, NULL_TO_PIPE,
    REAP_EXIT, REAP_FAILED_EXEC, REAP_EXEC
};
enum { START = 1, ARM, FINISH };
enum { NEW_THREAD = 0x10f00, VFORK_CHILD = 0x4111, EXEC_OK = 42 };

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

// No libc, TLS, or returns through the parent stack on the child path.
static __attribute__((naked)) number spawn(word flags, void *sp, void (*body)(word), word index) {
    asm volatile("mov x5,x2\nmov x6,x3\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x8,#220\nsvc #0\ncbnz x0,1f\nmov x0,x6\nbr x5\n1: ret");
}

static unsigned char __attribute__((aligned(16))) stacks[LIMIT][2][STACK];
static unsigned char mode;
static char *image, **environment;
static number parent, original, saved, replacement;
enum { MARK_READ, MARK_WRITE, GO_READ, GO_WRITE };
static int ends[4];
static word failure, deadline;
static struct slot {
    word gate, response, resumed, done;
    number tid, pid;
    int status;
} slots[LIMIT];

static word load(word *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static void store(word *p, word value) { __atomic_store_n(p, value, __ATOMIC_RELEASE); }
static void fail(word code, number detail) {
    word empty = 0, record = (code << 32) | (unsigned)detail;
    __atomic_compare_exchange_n(&failure, &empty, record, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
}

static word now(void) {
    word ts[2];
    if (sc(113, 1, PTR(ts), 0, 0) != 0 || ts[1] >= 1000000000UL) {
        fail(1, 0);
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
        fail(2, rc);
        return 0;
    }
    return 1;
}

static int await(word *flag, word target, word code) {
    for (word attempt = 0; !load(&failure); ++attempt) {
        if (load(flag) == target)
            return 1;
        if (!tick(deadline, attempt)) {
            fail(code, target);
            break;
        }
    }
    return 0;
}

static number pid(void) { return sc(172, 0, 0, 0, 0); }
static number tid(void) { return sc(178, 0, 0, 0, 0); }

// Canonical positive Linux PID or descriptor number.
static number parse(const char *s) {
    if (*s < '1' || *s > '9')
        return 0;
    number n = 0;
    while (*s) {
        if (*s < '0' || *s > '9')
            return 0;
        n = n * 10 + (*s++ - '0');
        if (n > 0x7fffffff)
            return 0;
    }
    return n;
}

static char *digits(char buf[24], word id) {
    char *s = buf + 24;
    *--s = 0;
    do {
        *--s = '0' + id % 10;
        id /= 10;
    } while (id);
    return s;
}

static number replace(number id, int absent) {
    char text[3][24];
    char *argv[5] = {image, digits(text[0], id), 0, 0, 0};
    if (!absent) {
        argv[2] = digits(text[1], ends[MARK_WRITE]);
        argv[3] = digits(text[2], ends[GO_READ]);
    }
    const char *name = absent ? "/opt/kagiroi/pkg/trial/__absent_sibling__" : image;
    return sc(221, PTR(name), PTR(argv), PTR(environment), 0);
}

static number reap(number id, int *status, word limit) {
    for (word attempt = 0;; ++attempt) {
        number rc = sc(260, id, PTR(status), 1, 0); // WNOHANG
        if ((rc && rc != -4) || !tick(limit, attempt))
            return rc;
    }
}

// Each nonblocking pipe carries at most two atomic words. Other threads
// and children can hold copies of the ends, so never depend on EOF.
static number receive(number fd, word *value, word limit) {
    number flags = sc(25, fd, 3, 0, 0); // F_GETFL, including after exec
    if (flags < 0 || !(flags & 0x800))
        return flags < 0 ? flags : -22;
    for (word attempt = 0;; ++attempt) {
        number rc = sc(63, fd, PTR(value), sizeof *value, 0);
        if ((rc != -11 && rc != -4) || !tick(limit, attempt))
            return rc;
    }
}

static number send(number fd, word value) {
    return sc(64, fd, PTR(&value), sizeof value, 0);
}

static NORETURN void reenter(char **argv) {
    number expected = parse(argv[1]), mark = parse(argv[2]), go = parse(argv[3]);
    // The old image still has ARM in this slot. Exec must start clean.
    if (load(&slots[1].response) || !expected || mark < 3 || go < 3 || mark == go)
        leave(93);
    // First syscall in the replacement image: fork a private child while
    // another sibling still uses the original address space.
    number forked = sc(220, 17, 0, 0, 0);
    number self = pid();
    if (!forked)
        leave(self > 0 && tid() == self && self != expected && send(mark, self) == 8 ? 45 : 95);
    if (forked < 0 || forked == expected) {
        // Report an immediate refusal without waiting for the deadline.
        send(mark, forked);
        leave(96);
    }
    word limit = now() + 1000000000UL, ack;
    int status = -1;
    if (reap(forked, &status, limit) != forked || status != (45 << 8))
        leave(97);
    if (self != expected || tid() != self)
        leave(93);
    // Match the PID seen on both sides of fork. The second marker proves
    // that the wait has completed. Only the original issuer can release us.
    if (send(mark, ~(word)forked) != 8)
        leave(98);
    if (receive(go, &ack, limit) != 8 || ack != (word)self || load(&failure))
        leave(99);
    leave(EXEC_OK);
}

static void expect_counter(number fd, word expected, word code) {
    word value = 0;
    number rc = sc(63, fd, PTR(&value), sizeof value, 0);
    if (rc != 8 || value != expected)
        fail(code, rc == 8 ? (number)value : rc);
}

enum { PIPE_MARK = 0x13579bdf };

// Verify the transfer and the type. An empty regular file could also read
// as EOF, but it is not /dev/null. Never wait for the last writer to close.
static void expect_end(number fd, number bytes, word code) {
    word value = 0, fields[16];
    if (bytes == -11) {
        number flags = sc(25, fd, 3, 0, 0); // F_GETFL
        if (flags < 0 || !(flags & 0x800)) {
            fail(code, flags);
            return;
        }
    }
    number rc = sc(63, fd, PTR(&value), sizeof value, 0);
    if (rc != bytes || (rc == 8 && value != PIPE_MARK)) {
        fail(code + 1, rc == 8 ? (number)value : rc);
        return;
    }
    rc = sc(80, fd, PTR(fields), 0, 0); // fstat, AArch64 st_mode and st_rdev
    word type = rc ? 0 : fields[2] & 0170000;
    if (rc || type != (bytes ? 0010000 : 0020000))
        fail(code + 2, rc ? rc : (number)type);
    else if (!bytes && fields[4] != 0x103)
        fail(code + 3, fields[4]);
}

static NORETURN void child(word i) {
    struct slot *s = &slots[i];
    word code = 100 * (i + 1);
    number id = pid(), alias = -1;
    if (id <= 0 || id == parent || tid() != id)
        fail(code + 1, id);
    if ((mode == REUSE_FD || mode == PIPE_TO_NULL || mode == NULL_TO_PIPE) && i == 0) {
        alias = sc(23, original, 0, 0, 0);
        if (alias < 3 || alias == original || alias == saved || alias == replacement)
            fail(code + 2, alias);
    }
    s->pid = id;
    store(&s->response, START);
    if (!await(&s->gate, ARM, code + 3))
        leave(90);
    if (mode == FAILED_EXEC && i == 0) {
        number rc = replace(id, 1);
        if (rc != -2)
            fail(code + 4, rc);
    }
    store(&s->response, ARM);
    if (!await(&s->gate, FINISH, code + 5))
        leave(91);
    if (pid() != id || tid() != id || load(&s->resumed))
        fail(code + 6, id);
    if (mode == REPLACE_IMAGE && i == 1)
        fail(code + 7, replace(id, 0)); // any return is a failure
    if (mode == REUSE_FD && i == 0) {
        // A different issuer already rebound original to a new counter.
        expect_counter(original, 17, code + 8);
        word value = 43;
        number rc = sc(64, alias, PTR(&value), sizeof value, 0);
        if (rc != 8)
            fail(code + 9, rc);
    }
    if ((mode == PIPE_TO_NULL || mode == NULL_TO_PIPE) && i == 0) {
        // Both descriptors in this child must still name the pre-dup3 end.
        expect_end(original, mode == PIPE_TO_NULL ? 8 : 0, code + 23);
        expect_end(alias, mode == PIPE_TO_NULL ? -11 : 0, code + 27);
    }
    leave(load(&failure) ? 92 : 32 + i);
}

static NORETURN void issuer(word i) {
    struct slot *s = &slots[i];
    word code = 100 * (i + 1);
    if (!await(&s->gate, START, code + 10))
        goto out;
    if (pid() != parent || tid() != s->tid) {
        fail(code + 11, tid());
        goto out;
    }
    number id = spawn(VFORK_CHILD, stacks[i][1] + STACK, child, i);
    store(&s->resumed, 1);
    if (id <= 0) {
        fail(code + 12, id);
        goto out;
    }
    if (load(&s->gate) != FINISH || pid() != parent || tid() != s->tid)
        fail(code + 13, id);
    if (mode == REPLACE_IMAGE && i == 1) {
        word grandchild, marker;
        number rc = receive(ends[MARK_READ], &grandchild, deadline);
        if (rc != 8)
            fail(code + 18, rc);
        else if (!grandchild || grandchild > 0x7fffffff || grandchild == (word)id ||
                 grandchild == (word)parent || grandchild == (word)s->tid)
            fail(code + 19, grandchild);
        else if ((rc = receive(ends[MARK_READ], &marker, deadline)) != 8 || marker != ~grandchild)
            fail(code + 20, rc);
        else if ((rc = sc(260, id, PTR(&s->status), 1, 0)) != 0) {
            // A parent held until exit cannot see a live replacement.
            fail(code + 21, rc == id ? s->status : rc);
            if (rc == id)
                goto out;
        } else if ((rc = send(ends[GO_WRITE], id)) != 8) {
            fail(code + 22, rc);
        }
    }
    number rc = reap(id, &s->status, deadline + 600000000UL);
    if (rc != id) {
        fail(code + 14, rc);
        goto out;
    }
    if (load(&s->response) != ARM || s->pid != id)
        fail(code + 15, id);
    int expected = (mode == REPLACE_IMAGE && i == 1) ? EXEC_OK : 32 + (int)i;
    if (s->status != expected << 8)
        fail(code + 16, s->status);
    if ((mode == REUSE_FD || mode == PIPE_TO_NULL || mode == NULL_TO_PIPE)
        && i == 1 && !load(&failure)) {
        number rc = sc(24, replacement, original, 0, 0);
        if (rc != original)
            fail(code + 17, rc);
    }
out:
    store(&s->done, 1);
    leave(0);
}

static void exercise(word count) {
    if (mode == REPLACE_IMAGE) {
        for (word i = 0; i < 4; i += 2) {
            number rc = sc(59, PTR(ends + i), 0x800, 0, 0); // pipe2(O_NONBLOCK)
            if (rc) {
                fail(44, rc);
                return;
            }
        }
        for (word i = 0; i < 4; ++i) {
            if (ends[i] < 3) {
                fail(45, ends[i]);
                return;
            }
            for (word j = 0; j < i; ++j)
                if (ends[i] == ends[j]) {
                    fail(45, ends[i]);
                    return;
                }
        }
    }
    if (mode == REUSE_FD) {
        original = sc(19, 17, 0x800, 0, 0); // nonblocking eventfd
        replacement = sc(19, 47, 0x800, 0, 0);
        saved = original < 0 ? -1 : sc(23, original, 0, 0, 0);
        if (original < 3 || replacement < 3 || saved < 3 || original == replacement ||
            original == saved || replacement == saved) {
            fail(3, saved);
            return;
        }
    }
    if (mode == PIPE_TO_NULL || mode == NULL_TO_PIPE) {
        number rc = sc(59, PTR(ends), 0x800, 0, 0); // pipe2(O_NONBLOCK)
        if (rc || ends[0] < 3 || ends[1] < 3 || ends[0] == ends[1]) {
            fail(46, rc);
            return;
        }
        number sink = sc(56, -100, PTR("/dev/null"), 0, 0); // openat(O_RDONLY)
        if (sink < 3 || sink == ends[0] || sink == ends[1]) {
            fail(47, sink);
            return;
        }
        original = mode == PIPE_TO_NULL ? ends[0] : sink;
        replacement = mode == PIPE_TO_NULL ? sink : ends[0];
        saved = sc(23, original, 0, 0, 0);
        if (saved < 3 || saved == ends[0] || saved == ends[1] || saved == sink) {
            fail(48, saved);
            return;
        }
        rc = send(ends[1], PIPE_MARK);
        if (rc != 8) {
            fail(49, rc);
            return;
        }
    }
    for (word i = 0; i < count; ++i) {
        number id = spawn(NEW_THREAD, stacks[i][0] + STACK, issuer, i);
        if (id <= 0 || id == parent) {
            fail(4, id);
            return;
        }
        slots[i].tid = id;
        for (word j = 0; j < i; ++j)
            if (id == slots[j].tid) {
                fail(5, i);
                return;
            }
    }
    // Force a well-defined admission order without serializing child exits.
    for (word i = 0; i < count; ++i) {
        struct slot *s = &slots[i];
        store(&s->gate, START);
        if (!await(&s->response, START, 10 + i))
            return;
        for (word j = 0; j < count; ++j)
            if (s->pid == slots[j].tid || (j < i && s->pid == slots[j].pid)) {
                fail(6, i);
                return;
            }
    }
    // Require a fresh reply from every child after the final one started.
    for (word i = 0; i < count; ++i)
        store(&slots[i].gate, ARM);
    for (word i = 0; i < count; ++i)
        if (!await(&slots[i].response, ARM, 20 + i))
            return;
    for (word n = count; n; --n) {
        for (word i = 0; i < n; ++i)
            if (load(&slots[i].resumed)) {
                fail(7, i);
                return;
            }
        store(&slots[n - 1].gate, FINISH);
        if (!await(&slots[n - 1].done, 1, 30 + n - 1))
            return;
    }
    if (mode == REUSE_FD) {
        expect_counter(saved, 43, 8);
        expect_counter(original, 47, 9);
        word value;
        number rc = sc(63, replacement, PTR(&value), sizeof value, 0);
        if (rc != -11)
            fail(40, rc);
    }
    if (mode == PIPE_TO_NULL || mode == NULL_TO_PIPE) {
        // One marker, consumed exactly once by the child (4) or parent (5).
        expect_end(original, mode == PIPE_TO_NULL ? 0 : 8, 60);
        expect_end(replacement, mode == PIPE_TO_NULL ? 0 : -11, 64);
        expect_end(saved, mode == PIPE_TO_NULL ? -11 : 0, 68);
    }
}

// Modes 6–8 run in the leader alone. Reap a vfork child, exec the
// leader without any intervening clone, then fork from the new image.
enum { FIRST_BASE = 30, SECOND_OK = 46 };

static NORETURN void finish_chain(number test, number first, number second,
                                  number same, number size, number match) {
    word error = load(&failure);
    // Error and detail, mode, wait statuses before and after parent exec,
    // parent identity preserved, bytes read, child PID matched fork result.
    number result[8] = {error >> 32, (int)error, test, first, second, same, size, match};
    number rc = sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, error || rc != sizeof result, 0, 0, 0);
    __builtin_trap();
}

static NORETURN void first_child(word test) {
    if (test == REAP_EXIT)
        leave(FIRST_BASE + REAP_EXIT);
    number me = pid();
    if (me <= 0 || me == parent || tid() != me)
        leave(101);
    if (test == REAP_FAILED_EXEC)
        leave(replace(me, 1) == -2 ? FIRST_BASE + REAP_FAILED_EXEC : 102);
    char text[24];
    char *argv[] = {image, digits(text, me), 0};
    fail(72, sc(221, PTR(image), PTR(argv), PTR(environment), 0));
    leave(103);
}

static NORETURN void chain(void) {
    int status = -1;
    number rc = sc(59, PTR(ends), 0x800, 0, 0); // nonblocking across exec
    if (rc || ends[0] < 3 || ends[1] < 3 || ends[0] == ends[1])
        fail(73, rc);
    if (!load(&failure)) {
        number id = spawn(VFORK_CHILD, stacks[0][1] + STACK, first_child, mode);
        if (id <= 0 || id == parent)
            fail(74, id);
        else if ((rc = reap(id, &status, deadline)) != id)
            fail(75, rc);
        else if (status != (FIRST_BASE + mode) << 8)
            fail(76, status);
        else if (pid() != parent || tid() != parent || now() >= deadline)
            fail(77, pid());
    }
    if (!load(&failure)) {
        char text[5][24];
        char *argv[] = {image, digits(text[0], parent), digits(text[1], mode),
                        digits(text[2], status), digits(text[3], ends[0]),
                        digits(text[4], ends[1]), 0};
        fail(78, sc(221, PTR(image), PTR(argv), PTR(environment), 0));
    }
    finish_chain(mode, status, -1, 0, 0, 0);
}

static NORETURN void after_chain(char **argv) {
    number expected = parse(argv[1]), test = parse(argv[2]), first = parse(argv[3]);
    number reader = parse(argv[4]), writer = parse(argv[5]);
    if (!expected || test < REAP_EXIT || test > REAP_EXEC || first != (FIRST_BASE + test) << 8 ||
        reader < 3 || writer < 3 || reader == writer || parent || mode || load(&failure)) {
        fail(79, test);
        finish_chain(test, first, -1, 0, 0, 0);
    }
    // First syscall of the replacement leader. The inherited pipe ties
    // the observed child to a descriptor created in the first image.
    number id = sc(220, 17, 0, 0, 0);
    number me = pid();
    if (!id)
        leave(me > 0 && me != expected && tid() == me && send(writer, me) == 8 ? SECOND_OK : 104);
    number same = me == expected && tid() == expected;
    int status = -1;
    word limit = now() + 1000000000UL, marker = 0;
    number rc, size = 0;
    if (!same)
        fail(80, me);
    if (id <= 0 || id == expected)
        fail(81, id);
    else if ((rc = reap(id, &status, limit)) != id)
        fail(82, rc);
    else if (status != SECOND_OK << 8)
        fail(83, status);
    else if ((size = receive(reader, &marker, limit)) != 8 || marker != (word)id)
        fail(84, size == 8 ? (number)marker : size);
    finish_chain(test, first, status, same, size, size == 8 && marker == (word)id);
}

__attribute__((used, noreturn)) static void run(word argc, char **argv) {
    if (argc == 2) {
        number expected = parse(argv[1]);
        leave(expected && !parent && !mode && pid() == expected && tid() == expected
              ? FIRST_BASE + REAP_EXEC : 105);
    }
    if (argc == 4)
        reenter(argv);
    if (argc == 6)
        after_chain(argv);
    if (argc != 1 || sc(63, 0, PTR(&mode), 1, 0) != 1 || mode > REAP_EXEC)
        leave(94);
    image = argv[0];
    environment = argv + 2;
    parent = pid();
    deadline = now() + 1500000000UL;
    word count = mode == REVERSE ? LIMIT : 2;
    if (parent <= 0 || parent != tid())
        fail(41, parent);
    if (mode >= REAP_EXIT)
        chain();
    if (!load(&failure))
        exercise(count);
    if (now() >= deadline)
        fail(42, 0);

    // A failure unblocks all cooperative waiters. Keep time for reaping.
    // Modes 0–5 report the first error and detail, the ARM and done bit
    // masks and the four child wait statuses (-1 for unused slots).
    number result[8] = {0, 0, 0, 0, -1, -1, -1, -1};
    word tries = 0;
    for (word i = 0; i < count; ++i) {
        struct slot *s = &slots[i];
        while (s->tid && !load(&s->done) && tick(deadline + 900000000UL, tries++)) {}
        if (load(&s->response) == ARM)
            result[2] |= 1 << i;
        if (load(&s->done)) {
            result[3] |= 1 << i;
            result[4 + i] = s->status;
        } else {
            fail(50 + i, 0);
        }
    }
    if (result[2] != (1L << count) - 1 || result[3] != result[2])
        fail(43, result[2]);
    word error = load(&failure);
    result[0] = error >> 32;
    result[1] = (int)error;
    number rc = sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, error || rc != sizeof result, 0, 0, 0);
    __builtin_trap();
}

__attribute__((naked)) void _start(void) {
    asm volatile("ldr x0,[sp]\nadd x1,sp,#8\nb run");
}
