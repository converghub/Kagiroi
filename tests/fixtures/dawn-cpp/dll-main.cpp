// A freestanding PE32+ console filter. Load the same dependency graph
// statically and dynamically without any files or operating system services
// beyond the virtual console.
using FilterFn = unsigned(*)(unsigned char*, unsigned);
using ReadyFn = unsigned(*)();
extern "C" {
__declspec(dllimport) void* GetStdHandle(int);
__declspec(dllimport) int ReadFile(void*, void*, unsigned, unsigned*, void*);
__declspec(dllimport) int WriteFile(void*, const void*, unsigned, unsigned*, void*);
__declspec(dllimport) void* GetModuleHandleA(const char*);
__declspec(dllimport) void* GetModuleHandleW(const wchar_t*);
__declspec(dllimport) void* LoadLibraryA(const char*);
__declspec(dllimport) void* LoadLibraryW(const wchar_t*);
__declspec(dllimport) void* GetProcAddress(void*, const char*);
__declspec(dllimport) unsigned GetLastError();
#ifndef DYNAMIC
__declspec(dllimport) unsigned Filter(unsigned char*, unsigned);
__declspec(dllimport) unsigned Mark();
#endif
}

extern "C" unsigned start() {
    if (!GetModuleHandleA(nullptr)) return 10;
    if (LoadLibraryA("missing.dll") || GetLastError() != 126) return 11;
    if (LoadLibraryA("../layer.dll") || GetLastError() != 126) return 24;
    auto kernel = GetModuleHandleA("kernel32.dll");
    if (!kernel || GetProcAddress(kernel, "GetLastError") != reinterpret_cast<void*>(&GetLastError)) return 25;
#ifdef DYNAMIC
    if (GetModuleHandleA("layer.dll") || GetLastError() != 126) return 12;
    auto layer = LoadLibraryW(L"LayER");
    if (!layer) {
        if (GetLastError() != 1114) return 14;
        // Failed initialization must unwind the newly attached dependency.
        if (GetModuleHandleA("letters.dll") || GetModuleHandleA("layer.dll")) return 26;
        if (LoadLibraryA("layer.dll") || GetLastError() != 1114) return 27;
        return 13;
    }
    auto filter = reinterpret_cast<FilterFn>(GetProcAddress(layer, "Filter"));
    constexpr unsigned expected = 7;
#else
    auto layer = GetModuleHandleW(L"LayEr.DlL");
    if (!layer) return 15;
    FilterFn filter = &Filter;
    constexpr unsigned expected = 11;
    if (Mark() != expected) return 28;
#endif
    auto letters = GetModuleHandleA("LETTERS");
    if (!letters || !filter || LoadLibraryA("layer.DLL") != layer) return 16;
    // Ordinal 27 is NONAME. The name "Mark" forwards into letters.dll.
    auto mark = reinterpret_cast<ReadyFn>(GetProcAddress(layer, "Mark"));
    auto ordinal = reinterpret_cast<ReadyFn>(GetProcAddress(letters, reinterpret_cast<const char*>(28)));
    if (!mark || mark != ordinal || ordinal() != expected) return 17;
    if (GetProcAddress(letters, "Letter") || GetLastError() != 127) return 18;
    if (GetProcAddress(layer, "filter") || GetLastError() != 127) return 19;
    if (GetProcAddress(letters, reinterpret_cast<const char*>(26)) || GetLastError() != 127) return 20;
    auto in = GetStdHandle(-10), out = GetStdHandle(-11);
    unsigned char buf[97];
    for (;;) {
        unsigned count, written;
        if (!ReadFile(in, buf, sizeof(buf), &count, nullptr)) return 21;
        if (!count) return 0;
        if (count > sizeof(buf) || filter(buf, count) != count) return 22;
        if (!WriteFile(out, buf, count, &written, nullptr) || written != count) return 23;
    }
}
