// The second DLL runs only after the first DLL has attached. Its own
// exports include a forwarded name and a routine that imports by ordinal.
extern "C" {
__declspec(dllimport) unsigned Letter(unsigned c);
__declspec(dllimport) unsigned Ready();
}

static unsigned active;
static unsigned* volatile relocated = &active;

extern "C" int layer_entry(void* base, unsigned reason, void* reserved) {
    if (reason == 1) {
        if (!base || relocated != &active || active != 0 || Ready() != (reserved ? 11u : 7u)) return 0;
        *relocated = 1;
#ifdef DECLINE
        return 0;
#endif
    } else if (reason == 0) {
        *relocated = 0;
    }
    return 1;
}

extern "C" unsigned Filter(unsigned char* p, unsigned size) {
    if (!*relocated) return 0;
    for (unsigned i = 0; i < size; ++i) p[i] = static_cast<unsigned char>(Letter(p[i]));
    return size;
}
