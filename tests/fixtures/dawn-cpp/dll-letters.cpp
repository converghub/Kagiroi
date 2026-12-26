// Test DLL imported by ordinal and by name. The volatile data pointer puts a
// real DIR64 entry in the image; it must be relocated before the first call.
static unsigned state;
static unsigned* volatile current = &state;

extern "C" int letters_entry(void* base, unsigned reason, void* reserved) {
    if (reason == 1) {
        if (!base || current != &state || state != 0) return 0;
        *current = reserved ? 11 : 7;
    } else if (reason == 0) {
        *current = 0;
    }
    return 1;
}

extern "C" unsigned Ready() {
    return *current;
}

extern "C" unsigned Letter(unsigned c) {
    if (!*current) return '?';
    return 'a' <= c && c <= 'z' ? c - ('a' - 'A') : c;
}
