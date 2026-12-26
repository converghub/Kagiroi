// The leaf shared object supplies a variable and a function. No libc.
extern "C" {
volatile unsigned alphabet_shift;

__attribute__((constructor)) static void alphabet() {
    alphabet_shift = 'a' - 'A';
}

unsigned char upper_letter(unsigned char value) {
    return value >= 'a' && value <= 'z' ? value - alphabet_shift : value;
}
}
