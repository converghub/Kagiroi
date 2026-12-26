extern "C" {
unsigned char legacy(unsigned char);
unsigned char upper_letter(unsigned char);
extern volatile unsigned alphabet_shift;

int upper_bytes(unsigned char* bytes, unsigned n) {
    if (alphabet_shift != 32 || legacy('z') != 'z' || upper_letter('z') != 'Z') return 0;
    for (unsigned i = 0; i < n; ++i) {
        if (legacy(bytes[i]) != bytes[i]) return 0;
        bytes[i] = upper_letter(bytes[i]);
    }
    return 1;
}
}
asm(".symver legacy,upper_letter@LETTERS_1");
