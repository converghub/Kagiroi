// How late a waiting thread notices a signal another thread causes. Its core
// may have taken other work by then, so one wait shows little: each mode
// repeats one for about two seconds. No libc or TLS.
// Mode 0: the signal itself. Mode 1: a timer the other thread sets.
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
#define ALARM 14
#define MS 1000000UL
static unsigned char __attribute__((aligned(16))) worker[65536];
static volatile word go, stop;
static volatile number result[8];
static unsigned char mode;
static int id, group, waiter;
static word sigset = 1UL << (ALARM - 1);
static void store(volatile word *p, word v) { __atomic_store_n(p, v, __ATOMIC_RELEASE); }
static void await(volatile word *p) {
    while (!__atomic_load_n(p, __ATOMIC_ACQUIRE))
        sc(124, 0, 0, 0, 0);
}
static word counter(void) {
    word t;
    asm volatile("isb; mrs %0,cntvct_el0" : "=r"(t));
    return t;
}
static void delay(word ns) {
    word t[2] = {0, ns};
    sc(101, PTR(t), 0, 0, 0);
}
// Long enough for the waiter to sleep, and for its core to let go of it.
static void job(void) {
    await(&go);
    delay(30 * MS);
    if (mode) {
        word spec[4] = {0, 0, 0, 10 * MS};
        sc(110, id, 0, PTR(spec), 0);
    } else
        sc(131, group, waiter, ALARM, 0);
    store(&stop, 1);
    sc(93, 0, 0, 0, 0);
    __builtin_trap();
}
static number new_thread(void *top, void (*body)(void)) __attribute__((naked));
static number new_thread(void *top, void (*body)(void)) {
    asm volatile("mov x5,x1\nmov x1,x0\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x0,#0xf00\nmovk x0,#1,lsl #16\nmov x8,#220\nsvc #0\n"
                 "cbnz x0,1f\nbr x5\n1: ret");
}
void _start(void) {
    word event[8] = {7, ALARM}, hz, rounds = 0;
    asm volatile("mrs %0,cntfrq_el0" : "=r"(hz));
    if (sc(63, 0, PTR(&mode), 1, 0) != 1 || mode > 1)
        goto end;
    group = sc(172, 0, 0, 0, 0);
    waiter = sc(178, 0, 0, 0, 0);
    if (mode)
        result[0] = sc(107, 1, PTR(event), PTR(&id), 0);
    if (!result[0])
        result[0] = sc(135, 0, PTR(&sigset), 0, 8);
    if (result[0])
        goto end;
    for (word begun = counter(); counter() - begun < hz * 2; rounds++) {
        store(&go, 0);
        store(&stop, 0);
        if ((result[0] = new_thread(worker + sizeof worker, job)) <= 0)
            goto end;
        word limit[2] = {0, 700 * MS}, info[16], start = counter();
        store(&go, 1);
        number got = sc(137, PTR(&sigset), PTR(info), PTR(limit), 8);
        // Three times what the slowest Linux run took on a busy machine.
        result[2] += counter() - start > hz / 5;
        result[3] += got != ALARM;
        await(&stop);
        // The stack is used again once its last owner is gone.
        delay(MS);
    }
    result[0] = 0;
    result[1] = rounds > 2;
end:
    sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, 0, 0, 0, 0);
    __builtin_trap();
}
