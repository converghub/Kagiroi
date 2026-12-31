// Two threads use distinct shared children. The first child stays alive
// while the second is requested. No libc or implicit TLS. Byte 1
// makes it independent, byte 0 requires the sibling to make progress.
typedef unsigned long word;
typedef long number;
#define PTR(x) ((word)(x))
static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                     x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0"
                 : "+r"(x0)
                 : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
                 : "cc", "memory");
    return x0;
}
static unsigned char __attribute__((aligned(16))) worker[65536];
static volatile word ready, release, finished;
static volatile number result[8];
static unsigned char independent;
static void store(volatile word *p) { __atomic_store_n(p, 1, __ATOMIC_RELEASE); }
static number until(volatile word *p) {
    for (int i = 0; i < 1000; ++i) {
        if (__atomic_load_n(p, __ATOMIC_ACQUIRE))
            return 0;
        word delay[2] = {0, 1000000};
        sc(101, PTR(delay), 0, 0, 0);
    }
    return -1;
}
static number new_thread(void *top, void (*body)(void)) __attribute__((naked));
static number new_thread(void *top, void (*body)(void)) {
    asm volatile("mov x5,x1\nmov x1,x0\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x0,#0xf00\nmovk x0,#1,lsl #16\nmov x8,#220\nsvc #0\n"
                 "cbnz x0,1f\nbr x5\n1: ret");
}
// Child runs with no writes to the suspended parent's live frame.
static __attribute__((noinline)) void child(word index) {
    word buf[2];
    number rc = sc(163, 7, PTR(buf), 0, 0);
    __atomic_add_fetch(&result[6 + index], 1, __ATOMIC_RELAXED);
    if (!index) {
        store(&ready);
        if (independent) {
            word delay[2] = {0, 50000000};
            rc = sc(101, PTR(delay), 0, 0, 0);
        } else if (until(&release))
            rc = -1;
    }
    sc(93, rc ? 77 : 0, 0, 0, 0);
    __builtin_trap();
}
static void spawn(word index) {
    number pid = sc(220, 0x4111, 0, 0, 0);
    if (!pid)
        child(index);
    result[index * 2] = pid < 0 ? pid : 0;
    int status = 1;
    if (pid > 0 && sc(260, pid, PTR(&status), 0, 0) == pid)
        result[index * 2 + 1] = status;
    else
        result[index * 2 + 1] = -1;
}
static void thread(void) {
    spawn(0);
    store(&finished);
    sc(93, 0, 0, 0, 0);
    __builtin_trap();
}
void _start(void) {
    if (sc(63, 0, PTR(&independent), 1, 0) != 1)
        sc(94, 54, 0, 0, 0);
    if (new_thread(worker + sizeof worker, thread) <= 0)
        sc(94, 55, 0, 0, 0);
    result[4] = until(&ready);
    spawn(1);
    store(&release);
    result[5] = until(&finished);
    sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, 0, 0, 0, 0);
    __builtin_trap();
}
