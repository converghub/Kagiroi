// The hidden local selector becomes IRELATIVE. The exported selector is
// bound from liblines.so via both a stored function pointer and a PLT call.
extern "C" {
using Letter = unsigned char (*)(unsigned char);
#ifdef CHECK_OTHER_IMAGE
unsigned char elsewhere(unsigned char);
#endif
volatile unsigned alphabet_shift;
static volatile unsigned local_ready;
static volatile unsigned selected;

static unsigned char upper(unsigned char c) {
    return c >= 'a' && c <= 'z' ? c - alphabet_shift : c;
}

static unsigned char delta(unsigned char) { return 'a' - 'A'; }

Letter select_delta() {
    if (alphabet_shift || selected) return nullptr;
    local_ready = 1;
    return delta;
}
unsigned char local_delta(unsigned char) __attribute__((visibility("hidden"), ifunc("select_delta")));

Letter select_upper() {
#ifdef CHECK_SYSCALL
    long nr = 39; // getpid is normally available, but not while resolving.
    asm volatile("syscall" : "+a"(nr) : : "rcx", "r11", "memory");
#endif
    if (local_ready != 1 || alphabet_shift) return nullptr;
    selected = selected + 1;
#ifdef CHECK_NULL
    if (selected) return nullptr;
#endif
#ifdef CHECK_OTHER_IMAGE
    // The type and executable permission are correct, but the address
    // belongs to another selected object.
    if (selected) return elsewhere;
#endif
    return upper;
}
unsigned char upper_letter(unsigned char) __attribute__((ifunc("select_upper")));

__attribute__((constructor)) static void initialize() {
    if (local_ready && selected) alphabet_shift = local_delta('a');
}
}
