// Both the executable and this library must see the same exported data.
// The pointer itself requires a relocation before the loader can copy it.
extern "C" {
volatile unsigned bounds[] = {'a', 'z', 'a' - 'A'};
volatile unsigned* volatile upper_bound = &bounds[1];
volatile unsigned char enabled = 1;

constinit thread_local volatile unsigned processed = 5;
alignas(64) static thread_local volatile unsigned calls;

__attribute__((constructor)) static void initialize() {
    if (calls == 0 && processed == 5 && upper_bound == &bounds[1] && *upper_bound == 'z')
        calls = 1;
}

unsigned apply(unsigned char* text, unsigned length) {
    if (!calls || enabled != 2 || *upper_bound != 'z' || bounds[0] != 'a') return 0;
    for (unsigned i = 0; i < length; ++i) {
        const unsigned char c = text[i];
        if (c >= bounds[0] && c <= *upper_bound) text[i] = c - bounds[2];
    }
    processed = processed + length;
    calls = calls + 1;
    return calls;
}
}
