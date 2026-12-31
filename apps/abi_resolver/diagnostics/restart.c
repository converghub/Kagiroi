// POSIX delivery on a computation and through waits. No libc or TLS.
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
static volatile number result[36];
static word test(volatile word *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static void delay(word ns) {
    word t[2] = {0, ns};
    sc(101, PTR(t), 0, 0, 0);
}
static number new_thread(void *top, void (*body)(void)) __attribute__((naked));
static number new_thread(void *top, void (*body)(void)) {
    asm volatile("mov x5,x1\nmov x1,x0\nmov x2,#0\nmov x3,#0\nmov x4,#0\n"
                 "mov x0,#0xf00\nmovk x0,#1,lsl #16\nmov x8,#220\nsvc #0\n"
                 "cbnz x0,1f\nbr x5\n1: ret");
}
static volatile unsigned futex;
static volatile word attempts, completed, handled, releases;
static void handler(int sig) {
    if (sig == 14)
        __atomic_fetch_add(&handled, 1, __ATOMIC_ACQ_REL);
}
static void wake(void) {
    for (word i = 1; i <= 3; ++i) {
        while (test(&attempts) < i)
            sc(124, 0, 0, 0, 0);
        delay(120000000);
        result[8 * i - 2] = test(&handled);
        __atomic_store_n(&releases, i, __ATOMIC_RELEASE);
        __atomic_store_n(&futex, 1, __ATOMIC_RELEASE);
        result[8 * i - 1] = sc(98, PTR(&futex), 129, 1, 0);
        __atomic_store_n(&completed, i, __ATOMIC_RELEASE);
    }
    sc(93, 0, 0, 0, 0);
    __builtin_trap();
}
void _start(void) {
    word sigset = 1UL << 13;
    word event[8] = {0, 14, 0, 0, 0, 0, 0, 0};
    int id;
    result[30] = sc(107, 1, PTR(event), PTR(&id), 0);
    if (result[30])
        goto end;
    result[31] = sc(135, 0, PTR(&sigset), 0, 8);
    result[32] = new_thread(worker + sizeof worker, wake) > 0;
    if (!result[32])
        goto end;
    for (word i = 1; i <= 3; ++i) {
        number at = (i - 1) * 8;
        word words[4] = {PTR(handler), i == 1 ? 0 : 0x10000000, 0, 0};
        word spec[4] = {0, 0, 0, 17000000};
        word timeout[2] = {0, 300000000};
        result[at] = sc(134, 14, PTR(words), 0, 8);
        result[at + 1] = sc(135, 1, PTR(&sigset), 0, 8);
        __atomic_store_n(&futex, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&attempts, i, __ATOMIC_RELEASE);
        result[at + 2] = sc(110, id, 0, PTR(spec), 0);
        result[at + 3] = sc(98, PTR(&futex), 128, 0, i == 3 ? PTR(timeout) : 0);
        result[at + 4] = test(&handled);
        result[at + 5] = test(&releases);
        while (test(&completed) < i)
            sc(124, 0, 0, 0, 0);
    }
    result[33] = sc(111, id, 0, 0, 0);
end:
    sc(64, 1, PTR(result), sizeof(result), 0);
    sc(94, 0, 0, 0, 0);
    __builtin_trap();
}
