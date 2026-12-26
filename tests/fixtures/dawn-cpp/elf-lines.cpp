// This library uses the first one's data, PLT and a relocated function pointer.
extern "C" {
extern volatile unsigned alphabet_shift;
unsigned char upper_letter(unsigned char);
static unsigned char (*volatile convert)(unsigned char) = upper_letter;
static bool ready;

__attribute__((constructor(101))) static void prepare() {
    ready = alphabet_shift == 'a' - 'A';
}

__attribute__((constructor)) static void startup() {
    ready = ready && upper_letter('z') == 'Z';
}

int upper_bytes(unsigned char* text, unsigned size) {
    if (!ready) return 0;
    for (unsigned i = 0; i < size; ++i) text[i] = convert(text[i]);
    return 1;
}
}
