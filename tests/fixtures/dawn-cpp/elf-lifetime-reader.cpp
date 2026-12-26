// The AMD64 process entry's RDX holds the rtld_fini callback. A C runtime
// normally registers it with atexit. This program can call it or use _exit.
extern "C" {
using Finish = void (*)();
void record(char);

static void before() { record('P'); }
__attribute__((used, section(".preinit_array"))) static Finish const preinit = before;
__attribute__((constructor)) static void ready() { record('M'); }
__attribute__((destructor)) static void finish_main() { record('m'); }
void end_program() { record('n'); }

__attribute__((force_align_arg_pointer)) void _start(long, long, Finish finish) {
    char mode = 0;
    long nr = 0;
    asm volatile("syscall" : "+a"(nr) : "D"(0L), "S"(&mode), "d"(1L) : "rcx", "r11", "memory");
    long status = 0;
    if (nr != 1 || !finish) {
        status = 31;
    } else {
        record('+');
        if (mode != 'x') {
            finish();
            record('-');
        }
    }
    asm volatile("syscall" : : "a"(60L), "D"(status) : "rcx", "r11", "memory");
    __builtin_unreachable();
}
}
