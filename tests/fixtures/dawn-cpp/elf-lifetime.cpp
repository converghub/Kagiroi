// A freestanding shared library. Each event is one byte on the virtual
// console so that dependency and reverse finalizer order are observable.
extern "C" {
void record(char c) {
    long nr = 1;
    asm volatile("syscall" : "+a"(nr) : "D"(1L), "S"(&c), "d"(1L) : "rcx", "r11", "memory");
}

void begin_library() { record('A'); }
__attribute__((constructor(101))) static void first() { record('B'); }
__attribute__((constructor)) static void second() { record('C'); }
__attribute__((destructor)) static void after_second() { record('c'); }
__attribute__((destructor(101))) static void after_first() { record('b'); }
void end_library() { record('a'); }
}
