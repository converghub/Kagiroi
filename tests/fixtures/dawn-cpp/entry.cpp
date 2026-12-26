struct Summary { unsigned lines, characters, pending, done; };
extern "C" Summary summarize(const char*, unsigned);
constexpr unsigned char samples[] = {
#include "notes.inc"
};

static char* number(char* p, unsigned n, char end) {
    unsigned base = 1;
    while (n / base >= 10) base *= 10;
    for (;;) {
        *p++ = char('0' + (n / base) % 10);
        if (base == 1) break;
        base /= 10;
    }
    *p++ = end;
    return p;
}

extern "C" unsigned notebook(char* output, unsigned capacity) {
    unsigned used = 0;
    for (unsigned i = 0; i < sizeof(samples); ) {
        if (sizeof(samples)-i < 2 || capacity-used < 44) return 0;
        unsigned n = samples[i] + 256 * samples[i+1];
        i += 2;
        if (n > sizeof(samples)-i) return 0;
        const auto s = summarize(reinterpret_cast<const char*>(samples+i), n);
        i += n;
        auto p = number(output+used,s.lines,' ');
        p = number(p,s.characters,' ');
        p = number(p,s.pending,' ');
        used = unsigned(number(p,s.done,'\n') - output);
    }
    return used;
}

#if defined(_WIN32)
extern "C" {
__declspec(dllimport) void* __stdcall GetStdHandle(int);
__declspec(dllimport) int __stdcall WriteFile(void*,const void*,unsigned,unsigned*,void*);
__declspec(dllimport) __declspec(noreturn) void __stdcall ExitProcess(unsigned);
}
extern "C" void start() {
    char output[2048];
    unsigned count = notebook(output,sizeof(output)), written;
    const auto handle = GetStdHandle(-11);
    const auto ok = count && WriteFile(handle,output,count,&written,nullptr);
    ExitProcess(ok && written==count ? 0 : 1);
}
#elif defined(__linux__)
extern "C" __attribute__((section(".text._start"))) void _start() {
    char output[2048];
    const unsigned count = notebook(output,sizeof(output));
    register long a0 asm("x0") = 1;
    register char* a1 asm("x1") = output;
    register long a2 asm("x2") = count;
    register long nr asm("x8") = 64;
    asm volatile("svc #0" : "+r"(a0) : "r"(a1),"r"(a2),"r"(nr) : "memory");
    a0 = (a0 == count && count) ? 0 : 1;
    nr = 93;
    asm volatile("svc #0" : : "r"(a0),"r"(nr) : "memory");
    __builtin_unreachable();
}
#endif
