// Compare the initial stack with the arguments seen by pre-init and init.
// Echo every argument with its terminator, including the virtual argv[0].
extern "C" {
using Word = unsigned long;
void _start();
asm(".text\n"
    ".globl _start\n"
    "_start:\n"
    "mov %rsp,%rdi\n"
    "call check_arguments\n"
    "mov %eax,%edi\n"
    "mov $60,%eax\n"
    "syscall\n"
    "ud2\n");

#ifndef STATIC_ENTRY
void record(char);
static int initial_count;
static char** initial_args;
static char** initial_env;
static bool initialized;

static void before(int count, char** args, char** env) {
    initial_count = count;
    initial_args = args;
    initial_env = env;
    record('P');
}
__attribute__((used, section(".preinit_array"))) static auto const preinit = before;

__attribute__((constructor)) static void ready(int count, char** args, char** env) {
    initialized = count == initial_count && args == initial_args && env == initial_env;
    record('M');
}
#endif

int check_arguments(Word* sp) {
    if (reinterpret_cast<Word>(sp) % 16 || !sp[0] || sp[0] > 32) return 1;
    int count = static_cast<int>(sp[0]);
    auto args = reinterpret_cast<char**>(sp + 1);
    auto env = args + count + 1;
    if (args[count] || env[0]) return 2;
#ifndef STATIC_ENTRY
    if (!initialized || count != initial_count || args != initial_args || env != initial_env)
        return 3;
#endif
    auto aux = reinterpret_cast<Word*>(env + 1);
    bool entry = false, executable = false, random = false;
    for (int i = 0; i < 64 && aux[i]; i += 2) {
        if (aux[i] == 9) entry = aux[i+1] == reinterpret_cast<Word>(_start);
        if (aux[i] == 31) executable = aux[i+1] == reinterpret_cast<Word>(args[0]);
        if (aux[i] == 25) random = aux[i+1] != 0;
    }
    if (!entry || !executable || !random) return 4;
    for (int i = 0; i < count; ++i) {
        if (!args[i]) return 5;
        long size = 0;
        while (size < 4096 && args[i][size]) ++size;
        if (size == 4096) return 6;
        ++size;
        long nr = 1;
        asm volatile("syscall" : "+a"(nr) : "D"(1L), "S"(args[i]), "d"(size) : "rcx", "r11", "memory");
        if (nr != size) return 7;
    }
    return 0;
}
}
