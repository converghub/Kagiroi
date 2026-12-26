// Local-exec TLS in the main program and initial-exec TLS imported from
// libstate.so. A non-PIC build also needs three differently sized COPYs.
extern "C" {
extern volatile unsigned bounds[3];
extern volatile unsigned* volatile upper_bound;
extern volatile unsigned char enabled;
extern constinit thread_local volatile unsigned processed;
unsigned apply(unsigned char* text, unsigned length);
}

alignas(32) static thread_local volatile unsigned expected = 5;
static thread_local volatile unsigned blocks;

static long call(long nr, long arg, unsigned char* data, unsigned count) {
    asm volatile("syscall" : "+a"(nr) : "D"(arg), "S"(data), "d"(count) : "rcx", "r11", "memory");
    return nr;
}

static int run() {
    if (processed != 5 || expected != 5 || blocks || enabled != 1) return 21;
    if (upper_bound != &bounds[1] || bounds[2] != 32 || *upper_bound != 'z') return 22;
    enabled = 2;
    unsigned char bytes[157];
    for (;;) {
        long n = call(0, 0, bytes, sizeof(bytes));
        if (!n) return 0;
        if (n < 0 || n > long(sizeof(bytes))) return 23;
        const unsigned count = apply(bytes, unsigned(n));
        expected = expected + unsigned(n);
        blocks = blocks + 1;
        if (count != blocks + 1 || processed != expected) return 24;
        if (call(1, 1, bytes, unsigned(n)) != n) return 25;
    }
}

extern "C" __attribute__((force_align_arg_pointer)) void _start() {
    call(60, run(), nullptr, 0);
    __builtin_unreachable();
}
