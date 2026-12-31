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
static volatile word seen, offered, done;
static volatile number result[36];
static int id;
static const word token = 0x77665544332211aaUL;
static word sigset = 1UL << 13;
static void store(volatile word *p) { __atomic_store_n(p, 1, __ATOMIC_RELEASE); }
static word test(volatile word *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static word counter(void) {
    word t;
    asm volatile("isb; mrs %0,cntvct_el0" : "=r"(t));
    return t;
}
static void delay(word ns) {
    word t[2] = {0, ns};
    sc(101, PTR(t), 0, 0, 0);
}
static void notify(int sig, int *info, void *ctx) {
    (void)ctx;
    result[4] = sig == 14 && info[0] == 14 && info[2] == -2;
    result[5] = info[4] == id && info[5] == 0 && ((word *)info)[3] == token;
    __atomic_fetch_add(&seen, 1, __ATOMIC_ACQ_REL);
}
static number action(word handler) {
    word words[4] = {handler, 4, 0, 0};
    return sc(134, 14, PTR(words), 0, 8);
}
static number set(word first, word period) {
    word spec[4] = {0, period, 0, first};
    return sc(110, id, 0, PTR(spec), 0);
}
static number take(word ns) {
    word t[2] = {0, ns};
    word data[16];
    return sc(137, PTR(&sigset), PTR(data), PTR(t), 8);
}
static number block(int on) { return sc(135, on ? 0 : 1, PTR(&sigset), 0, 8); }
static void job(void) {
    while (!test(&offered))
        sc(124, 0, 0, 0, 0);
    delay(30000000);
    result[26] = set(10000000, 0);
    store(&done);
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
    word event[8] = {token, 14, 0, 0, 0, 0, 0, 0};
    result[0] = sc(107, 1, PTR(event), PTR(&id), 0);
    if (result[0])
        goto end;
    result[1] = action(PTR(notify));
    result[2] = set(15000000, 0);
    word hz;
    asm volatile("mrs %0,cntfrq_el0" : "=r"(hz));
    word start = counter();
    while (!test(&seen) && counter() - start < hz / 3) {
    }
    result[3] = test(&seen);
    word rem[2], req[2] = {0, 350000000};
    result[6] = set(18000000, 0);
    result[7] = sc(101, PTR(req), PTR(rem), 0, 0);
    result[8] = test(&seen);
    result[9] = result[7] == -4 && rem[1] > 0 && rem[1] < req[1];
    result[10] = action(1);
    result[11] = set(8000000, 17000000);
    delay(75000000);
    result[12] = block(1);
    result[13] = take(92000000);
    result[14] = set(0, 0);
    result[15] = set(8000000, 0);
    delay(45000000);
    word bits = 0;
    sc(136, PTR(&bits), 8, 0, 0);
    result[16] = !!(bits & sigset);
    result[17] = action(PTR(notify));
    result[18] = block(0);
    result[19] = test(&seen);
    result[20] = block(1);
    result[21] = set(5000000, 0);
    delay(23000000);
    result[22] = set(0, 0);
    result[23] = take(0);
    start = counter();
    result[24] = new_thread(worker + sizeof worker, job) > 0;
    if (result[24]) {
        store(&offered);
        result[25] = take(700000000);
        result[27] = counter() - start < hz / 2;
        while (!test(&done))
            sc(124, 0, 0, 0, 0);
    }
    result[28] = take(10000000);
    result[31] = block(0);
    int w = 0;
    result[32] = set(10000000, 0);
    start = counter();
    result[33] = sc(98, PTR(&w), 128, 0, PTR(req));
    result[34] = test(&seen);
    result[35] = counter() - start < hz / 4;
    result[29] = sc(111, id, 0, 0, 0);
    result[30] = sc(109, id, 0, 0, 0);
end:
    sc(64, 1, PTR(result), sizeof(result), 0);
    sc(94, 0, 0, 0, 0);
    __builtin_trap();
}
