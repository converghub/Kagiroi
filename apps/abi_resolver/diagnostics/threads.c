// Offline AArch64 probe. No C library, no TLS and no CLONE_SETTLS.
// Verify that live threads have independent signal stacks, including
// while one of them waits in read and the other interrupts it.
typedef unsigned long word;
typedef long number;
#define PTR(x) ((word)(x))
#define ALIGNED __attribute__((aligned(16)))
static inline number sc(word n, word a, word b, word c, word d) {
    register word x0 asm("x0") = a, x1 asm("x1") = b, x2 asm("x2") = c, x3 asm("x3") = d,
                     x4 asm("x4") = 0, x5 asm("x5") = 0, x8 asm("x8") = n;
    asm volatile("svc #0"
                 : "+r"(x0)
                 : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
                 : "cc", "memory");
    return x0;
}
static unsigned char ALIGNED alt[2][65536], worker[65536];
static volatile number result[24];
static int pipefd[2];
static word group, leader;
static volatile word ready, start, signalled, finished;
static const char data = 'z';
static char byte;
static void store(volatile word *where, word value) {
    __atomic_store_n(where, value, __ATOMIC_RELEASE);
}
static void await(volatile word *where) {
    while (!__atomic_load_n(where, __ATOMIC_ACQUIRE))
        sc(124, 0, 0, 0, 0);
}
static void delay(void) {
    word t[2] = {0, 30000000};
    sc(101, PTR(t), 0, 0, 0);
}
static void notify(void) {
    word sp;
    asm volatile("mov %0,sp" : "=r"(sp));
    ++result[12];
    result[13] = sp > PTR(alt[0]) && sp <= PTR(alt[0] + sizeof alt[0]);
    store(&signalled, 1);
}
static void *addr(word id) { return alt[id]; }
static void install(word id) {
    word before[3] = {0}, next[3] = {PTR(addr(id)), 0, sizeof alt[0]}, after[3] = {};
    result[id * 4] = sc(132, 0, PTR(before), 0, 0);
    result[id * 4 + 1] = (unsigned)before[1];
    result[id * 4 + 2] = sc(132, PTR(next), 0, 0, 0);
    result[id * 4 + 3] = !sc(132, 0, PTR(after), 0, 0) && after[0] == PTR(addr(id));
}
static void send_signals(void) {
    install(1);
    store(&ready, 1);
    await(&start);
    delay();
    result[14] = sc(131, group, leader, 10, 0);
    await(&signalled);
    delay();
    result[15] = sc(64, pipefd[1], PTR(&data), 1, 0);
    store(&finished, 1);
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
    group = sc(172, 0, 0, 0, 0);
    leader = sc(178, 0, 0, 0, 0);
    install(0);
    char restart = 0;
    result[21] = sc(63, 0, PTR(&restart), 1, 0);
    word action[4] = {PTR(notify), restart ? 0x18000000UL : 0x08000000UL, 0, 0};
    result[8] = sc(134, 10, PTR(action), 0, 8);
    result[9] = sc(59, PTR(pipefd), 0, 0, 0);
    number child = new_thread(worker + sizeof worker, send_signals);
    result[10] = child > 0;
    if (child > 0) {
        await(&ready);
        word check[3] = {0};
        result[11] = !sc(132, 0, PTR(check), 0, 0) && check[0] == PTR(alt[0]);
        store(&start, 1);
        result[16] = sc(63, pipefd[0], PTR(&byte), 1, 0);
        result[17] = byte;
        await(&finished);
        delay();
        result[18] = !sc(132, 0, PTR(check), 0, 0) && check[0] == PTR(alt[0]);
        number forked = sc(220, 17, 0, 0, 0);
        if (!forked) {
            word child_stack[3] = {0};
            number check_stack =
                !sc(132, 0, PTR(child_stack), 0, 0) && child_stack[0] == PTR(alt[0]);
            sc(93, !check_stack, 0, 0, 0);
            __builtin_trap();
        }
        int status = 0;
        result[19] = forked > 0 && sc(260, forked, PTR(&status), 0, 0) == forked;
        result[20] = status;
    }
    sc(64, 1, PTR(result), sizeof result, 0);
    sc(94, 0, 0, 0, 0);
    __builtin_trap();
}
