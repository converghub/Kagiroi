// Same freestanding C++20 filter on all four ABIs. The intentionally odd
// buffer size splits multibyte characters and also exercises short reads.
#if defined(_WIN32)
extern "C" {
__declspec(dllimport) void* __stdcall GetStdHandle(int);
__declspec(dllimport) int __stdcall ReadFile(void*, void*, unsigned, unsigned*, void*);
__declspec(dllimport) int __stdcall WriteFile(void*, const void*, unsigned, unsigned*, void*);
__declspec(dllimport) __declspec(noreturn) void __stdcall ExitProcess(unsigned);
}
static long transfer(bool write, char* buf, unsigned count) {
    unsigned n;
    void* h = GetStdHandle(write ? -11 : -10);
    int ok = write ? WriteFile(h, buf, count, &n, nullptr) : ReadFile(h, buf, count, &n, nullptr);
    return ok ? long(n) : -1;
}
#define ENTRY start
#else
#if defined(__x86_64__)
static long call(long nr, long fd, char* buf, long count) {
    asm volatile("syscall" : "+a"(nr) : "D"(fd), "S"(buf), "d"(count) : "rcx", "r11", "memory");
    return nr;
}
constexpr long read_nr = 0, exit_nr = 60;
#define ENTRY __attribute__((force_align_arg_pointer)) _start
#elif defined(__aarch64__)
static long call(long nr, long fd, char* buf, long count) {
    register long a0 asm("x0") = fd;
    register char* a1 asm("x1") = buf;
    register long a2 asm("x2") = count;
    register long n asm("x8") = nr;
    asm volatile("svc #0" : "+r"(a0) : "r"(a1), "r"(a2), "r"(n) : "memory");
    return a0;
}
constexpr long read_nr = 63, exit_nr = 93;
#define ENTRY __attribute__((section(".text._start"))) _start
#endif
static long transfer(bool write, char* buf, unsigned count) {
    return call(read_nr + write, write, buf, count);
}
#endif

static int filter() {
    char part[97];
    for (;;) {
        const long n = transfer(false, part, sizeof(part));
        if (n == 0) return 0;
        if (n < 0 || n > long(sizeof(part))) return 11;
        for (long i = 0; i < n; ++i) {
            if ('a' <= part[i] && part[i] <= 'z') part[i] -= 'a' - 'A';
        }
        long produced = 0;
        while (produced < n) {
            const long sent = transfer(true, part + produced, unsigned(n - produced));
            if (sent < 1 || sent > n - produced) return 12;
            produced += sent;
        }
    }
}

extern "C" void ENTRY() {
#if defined(_WIN32)
    ExitProcess(filter());
#else
    call(exit_nr, filter(), nullptr, 0);
    __builtin_unreachable();
#endif
}
