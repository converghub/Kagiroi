// Same public spelling, two ABIs. Explicit legacy callers must not pick
// the current default, and unversioned clients must not get the old one.
extern "C" {
volatile unsigned alphabet_shift;
__attribute__((constructor)) static void prepare() {
    alphabet_shift = 'a' - 'A';
}

unsigned char old_letter(unsigned char c) { return c; }
unsigned char new_letter(unsigned char c) {
    return c >= 'a' && c <= 'z' ? c - alphabet_shift : c;
}
}

asm(".symver old_letter,upper_letter@LETTERS_1");
asm(".symver new_letter,upper_letter@@LETTERS_2");
