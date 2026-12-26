// A second DSO's runtime TLS lookup must address the provider, not its
// own block. Both variables sit at offset zero in different modules.
extern "C" {
extern constinit thread_local volatile unsigned processed;
static thread_local volatile unsigned own = 13;

__attribute__((constructor)) static void check() {
    if (own == 13 && processed == 5 && &own != &processed) return;
    asm volatile("syscall" : : "a"(60L), "D"(32L) : "rcx", "r11", "memory");
    __builtin_unreachable();
}
}
