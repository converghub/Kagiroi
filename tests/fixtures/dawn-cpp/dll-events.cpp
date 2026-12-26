// Compile the same graph into a data provider (no DllMain), two dependent
// DLLs, and the application. All four share one exported writable datum.
extern "C" {
#if PART == 1
unsigned Count = 0;
unsigned Current() { return Count; }
#else
__declspec(dllimport) unsigned Count;
__declspec(dllimport) unsigned Current();
__declspec(dllimport) void* GetStdHandle(int);
__declspec(dllimport) int WriteFile(void*, const void*, unsigned, unsigned*, void*);

static int event(char marker, unsigned step) {
    if (Count != step || Current() != step) return 0;
    unsigned n;
    ++Count;
    return WriteFile(GetStdHandle(-11), &marker, 1, &n, nullptr) && n == 1;
}

#if PART == 2
unsigned Leaf() { return Current(); }
int entry(void*, unsigned reason, void*) {
    return reason ? event('L', 0) : event('l', 4);
}
#elif PART == 3
__declspec(dllimport) unsigned Leaf();
unsigned Branch() { return Leaf(); }
int entry(void*, unsigned reason, void*) {
    if (Leaf() != Count) return 0;
    return reason ? event('B', 1) : event('b', 3);
}
#elif PART == 4
__declspec(dllimport) unsigned Branch();
__declspec(dllimport) void* GetModuleHandleA(const char*);
__declspec(dllimport) void* GetProcAddress(void*, const char*);
unsigned entry() {
    auto data = GetModuleHandleA("stock.dll");
    if (!data || GetProcAddress(data, "Count") != &Count) return 41;
    if (Branch() != 2 || !event('X', 2)) return 42;
    return 0;
}
#endif
#endif
}
