// C++20 filter linked against liblines.so. It reads and writes the virtual
// console, including short final chunks and multibyte text split across reads.
extern "C" int upper_bytes(unsigned char* text, unsigned size);
extern "C" void optional_observer(unsigned size) __attribute__((weak));

static long call(long nr, long arg, unsigned char* data, unsigned count) {
    asm volatile("syscall" : "+a"(nr) : "D"(arg), "S"(data), "d"(count) : "rcx", "r11", "memory");
    return nr;
}

static int run() {
    unsigned char buffer[113];
    for (;;) {
        long n = call(0, 0, buffer, sizeof(buffer));
        if (!n) return 0;
        if (n < 0 || n > long(sizeof(buffer))) return 10;
        if (!upper_bytes(buffer, unsigned(n))) return 11;
        if (optional_observer) optional_observer(unsigned(n));
        if (call(1, 1, buffer, unsigned(n)) != n) return 12;
    }
}

extern "C" __attribute__((force_align_arg_pointer)) void _start() {
    call(60, run(), nullptr, 0);
    __builtin_unreachable();
}
