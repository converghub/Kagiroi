/* SPDX-License-Identifier: Apache-2.0
 * Standalone Windows ARM64 diagnostic. No Wine internals or host services.
 * Do not print random material, only the operation and its result.
 */
#ifndef WSK_REFERENCE
#define WIN32_LEAN_AND_MEAN
#define COBJMACROS
#include <windows.h>
#include <dwrite.h>

static void report(const char *s, DWORD n)
{
    DWORD done;
    if (!WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, n, &done, NULL) || done != n)
        ExitProcess(90);
}

#define PRINT(s) report(s "\r\n", sizeof(s "\r\n") - 1)
#define REQUIRE(expr, code) do { if (!(expr)) { PRINT("FAILED " #code " " #expr); ExitProcess(code); } } while (0)

#endif

/* Diagnostic throughput only. Build the same source as a native reference
 * with clang -Os -ffreestanding -DWSK_REFERENCE verify.c -o wsk-reference.
 * The two measured functions take only integers and a private buffer.
 * Do not include allocation, console output, or the first pass in the times. */
#define WORDS (1u << 20)
typedef unsigned long long word;
__attribute__((noinline)) word dependency(word x)
{
    for (unsigned i = 0; i < (1u << 24); ++i) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}

__attribute__((noinline)) word stream_passes(word *data, word seed)
{
    for (unsigned round = 0; round < 32; ++round) {
        for (unsigned i = 0; i < WORDS; ++i)
            data[i] = ((data[i] << 19) | (data[i] >> 45)) + seed + i;
        seed ^= data[round * 31337u];
    }
    return seed;
}

#ifdef WSK_REFERENCE
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#define REQUIRE(expr, code) do { if (!(expr)) exit(code); } while (0)
static void report(const char *s, unsigned n)
{
    REQUIRE(fwrite(s, 1, n, stdout) == n, 90);
}
static word ticks(void) { return clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW); }
static word frequency(void) { return 1000000000; }
#else
static word ticks(void)
{
    LARGE_INTEGER n;
    REQUIRE(QueryPerformanceCounter(&n) && n.QuadPart > 0, 62);
    return n.QuadPart;
}
static word frequency(void)
{
    LARGE_INTEGER n;
    REQUIRE(QueryPerformanceFrequency(&n) && n.QuadPart > 0, 63);
    return n.QuadPart;
}
#endif

static void number(word n, char end)
{
    char digits[24];
    unsigned i = sizeof(digits);
    digits[--i] = end;
    do {
        digits[--i] = '0' + n % 10;
        n /= 10;
    } while (n);
    report(digits + i, sizeof(digits) - i);
}

static void measure(void)
{
#ifdef WSK_REFERENCE
    word *data = malloc(WORDS * sizeof(word));
#else
    word *data = VirtualAlloc(NULL, WORDS * sizeof(word), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
#endif
    REQUIRE(data, 61);
    word hz = frequency();
    for (unsigned i = 0; i < WORDS; ++i) data[i] = i;
    word seed = 0x66778899;
    for (unsigned i = 0; i <= 9; ++i) {
        word start = ticks();
        word cpu = dependency(seed);
        word split = ticks();
        seed = stream_passes(data, cpu);
        word stop = ticks();
        REQUIRE(split > start && stop > split && stop - start <= 60 * hz, 64);
        if (!i) continue;
        number(i, ' ');
        number((split - start) * 1000000 / hz, ' ');
        number((stop - split) * 1000000 / hz, ' ');
        number(seed, '\r');
        report("\n", 1);
    }
#ifdef WSK_REFERENCE
    free(data);
#else
    REQUIRE(VirtualFree(data, 0, MEM_RELEASE), 65);
#endif
}

#ifdef WSK_REFERENCE
int main(void) { measure(); return 0; }
#else
static DWORD slot;
/* An absolute reference exercises the PE loader's DIR64 relocation. */
static const WCHAR *volatile bootstrap = L"159.0.8154.108\\chrome_elf.dll";
static DWORD WINAPI worker(void *address)
{
    if (TlsGetValue(slot) || !TlsSetValue(slot, address) || TlsGetValue(slot) != address)
        return 1;
    *(volatile DWORD *)address = 0xaa64;
    return 0;
}

static int check_image(const WCHAR *name)
{
    static BYTE header[4096] __attribute__((aligned(8)));
    LARGE_INTEGER size;
    DWORD got, nt;
    HANDLE file = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                              FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) return 0;
    int ok = GetFileSizeEx(file, &size) && size.QuadPart >= sizeof(header) &&
             ReadFile(file, header, sizeof(header), &got, NULL) && got == sizeof(header);
    if (!CloseHandle(file) || !ok || header[0] != 'M' || header[1] != 'Z') return 0;
    nt = ((IMAGE_DOS_HEADER *)header)->e_lfanew;
    if ((nt & 7) || nt > sizeof(header) - sizeof(IMAGE_NT_HEADERS64)) return 0;
    const IMAGE_NT_HEADERS64 *pe = (const IMAGE_NT_HEADERS64 *)(header + nt);
    return pe->Signature == IMAGE_NT_SIGNATURE && pe->FileHeader.Machine == IMAGE_FILE_MACHINE_ARM64 &&
           pe->OptionalHeader.Magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC && pe->OptionalHeader.SizeOfImage;
}

/* Test object permissions through the public API. Loading user32 here keeps
 * the compute benchmark independent of window system initialization. */
static int matches_dacl(const DWORD *buffer, DWORD needed, DWORD capacity, const ACL *acl)
{
    const SECURITY_DESCRIPTOR_RELATIVE *sd = (const SECURITY_DESCRIPTOR_RELATIVE *)buffer;
    if (needed > capacity || needed < sizeof(*sd) || needed < acl->AclSize ||
        (sd->Control & (SE_DACL_PRESENT | SE_SELF_RELATIVE)) != (SE_DACL_PRESENT | SE_SELF_RELATIVE)
        || sd->Dacl < sizeof(*sd) || sd->Dacl > needed - acl->AclSize) return 0;
    for (unsigned i = 0; i < acl->AclSize; i++)
        if (((const BYTE *)buffer)[sd->Dacl + i] != ((const BYTE *)acl)[i]) return 0;
    return 1;
}

static void check_desktops(void)
{
    HMODULE lib = LoadLibraryW(L"user32.dll");
    REQUIRE(lib, 70);
#define USER_API(name) __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(lib, #name); REQUIRE(p##name, 71)
    USER_API(GetProcessWindowStation);
    USER_API(GetThreadDesktop);
    USER_API(CreateWindowStationW);
    USER_API(SetProcessWindowStation);
    USER_API(CloseWindowStation);
    USER_API(CreateDesktopW);
    USER_API(OpenDesktopW);
    USER_API(CloseDesktop);
    USER_API(GetUserObjectSecurity);
    USER_API(SetUserObjectSecurity);
    USER_API(CreateWindowExW);
    USER_API(IsWindow);
    USER_API(GetPointerDevices);
    USER_API(GetPointerPenInfo);
    typedef BOOL (WINAPI *Device)(HANDLE, POINTER_DEVICE_INFO *);
    typedef BOOL (WINAPI *Arranged)(HWND);
    Device device = (Device)GetProcAddress(lib, "GetPointerDevice");
    Arranged arranged = (Arranged)GetProcAddress(lib, "IsWindowArranged");
    REQUIRE(device && arranged, 94);
    USER_API(SendMessageW);
    USER_API(DestroyWindow);
#undef USER_API
    SECURITY_INFORMATION info = DACL_SECURITY_INFORMATION;
    DWORD needed = 0;
    static DWORD buffer[1024];
    HWINSTA previous = pGetProcessWindowStation();
    HDESK current = pGetThreadDesktop(GetCurrentThreadId());
    REQUIRE(previous && current, 72);
    SetLastError(ERROR_SUCCESS);
    REQUIRE(!pGetUserObjectSecurity(previous, &info, NULL, 0, &needed) &&
            GetLastError() == ERROR_INSUFFICIENT_BUFFER && needed && needed <= sizeof(buffer), 73);
    REQUIRE(pGetUserObjectSecurity(previous, &info, buffer, sizeof(buffer), &needed), 74);
    SECURITY_ATTRIBUTES security = {sizeof(security), buffer, FALSE};
    HWINSTA station = pCreateWindowStationW(NULL, 0, GENERIC_READ | WINSTA_CREATEDESKTOP, &security);
    REQUIRE(station && pGetUserObjectSecurity(current, &info, buffer, sizeof(buffer), &needed), 75);
    REQUIRE(pSetProcessWindowStation(station), 76);

    /* The one ACE grants read access. Reopening for modification must fail. */
    static struct {
        ACL header;
        ACE_HEADER ace;
        ACCESS_MASK access;
        SID world;
    } permissions = {
        {ACL_REVISION, 0, sizeof(permissions), 1, 0},
        {ACCESS_ALLOWED_ACE_TYPE, 0, sizeof(permissions) - sizeof(ACL)},
        READ_CONTROL | DESKTOP_READOBJECTS,
        {SID_REVISION, 1, SECURITY_WORLD_SID_AUTHORITY, {SECURITY_WORLD_RID}}
    };
    SECURITY_DESCRIPTOR descriptor = {SECURITY_DESCRIPTOR_REVISION, 0, SE_DACL_PRESENT,
                                      NULL, NULL, NULL, &permissions.header};
    security.lpSecurityDescriptor = &descriptor;
    const WCHAR *name = L"WSK verify desktop";
    HDESK desktop = pCreateDesktopW(name, NULL, NULL, 0, READ_CONTROL | DESKTOP_READOBJECTS, &security);
    REQUIRE(desktop, 77);
    REQUIRE(pGetUserObjectSecurity(desktop, &info, buffer, sizeof(buffer), &needed), 78);
    REQUIRE(matches_dacl(buffer, needed, sizeof(buffer), &permissions.header), 79);
    SetLastError(ERROR_SUCCESS);
    REQUIRE(!pOpenDesktopW(name, 0, FALSE, DESKTOP_CREATEWINDOW) && GetLastError() == ERROR_ACCESS_DENIED, 81);
    HDESK reader = pOpenDesktopW(name, 0, FALSE, DESKTOP_READOBJECTS);
    REQUIRE(reader, 82);
    SetLastError(ERROR_SUCCESS);
    REQUIRE(!pGetUserObjectSecurity(reader, &info, buffer, sizeof(buffer), &needed) &&
            GetLastError() == ERROR_ACCESS_DENIED, 83);
    SetLastError(ERROR_SUCCESS);
    REQUIRE(!pSetUserObjectSecurity(reader, &info, &descriptor) && GetLastError() == ERROR_ACCESS_DENIED, 84);
    REQUIRE(pCloseDesktop(reader) && pCloseDesktop(desktop) && pSetProcessWindowStation(previous) &&
            pCloseWindowStation(station), 85);
    permissions.access = READ_CONTROL | WINSTA_READATTRIBUTES;
    HWINSTA named = pCreateWindowStationW(L"WSK verify station", CWF_CREATE_ONLY, permissions.access, &security);
    REQUIRE(named && pGetUserObjectSecurity(named, &info, buffer, sizeof(buffer), &needed), 86);
    REQUIRE(matches_dacl(buffer, needed, sizeof(buffer), &permissions.header), 87);
    SetLastError(ERROR_SUCCESS);
    REQUIRE(!pCreateWindowStationW(L"WSK verify station", 0, WINSTA_CREATEDESKTOP, NULL)
            && GetLastError() == ERROR_ACCESS_DENIED, 88);
    REQUIRE(pCloseWindowStation(named), 89);
    PRINT("Window station, desktop ACL and denied access OK");
    HWND window = pCreateWindowExW(0, L"STATIC", L"WSK", WS_POPUP, 0, 0, 1, 1,
                                   NULL, NULL, NULL, NULL);
    REQUIRE(window && pIsWindow(window), 91);
    UINT32 devices = 1;
    POINTER_DEVICE_INFO pointer;
    POINTER_PEN_INFO pen;
    REQUIRE(pGetPointerDevices(&devices, NULL) && !devices, 95);
    REQUIRE(!device(NULL, &pointer) && GetLastError() == ERROR_INVALID_HANDLE, 96);
    REQUIRE(!pGetPointerPenInfo(1, &pen) && GetLastError() == ERROR_DATATYPE_MISMATCH, 97);
    REQUIRE(!arranged(window), 98);
    REQUIRE(pSendMessageW(window, WM_GETTEXTLENGTH, 0, 0) == 3, 92);
    REQUIRE(pDestroyWindow(window) && !pIsWindow(window), 93);
    REQUIRE(!arranged(window) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE, 99);
    PRINT("Headless window and message dispatch OK");
}

__attribute__((noinline)) static void check_backtrace(void)
{
    typedef USHORT (WINAPI *Capture)(ULONG, ULONG, PVOID *, ULONG *);
    HMODULE module = LoadLibraryW(L"kernel32.dll");
    REQUIRE(module, 110);
    Capture capture = (Capture)GetProcAddress(module, "RtlCaptureStackBackTrace");
    REQUIRE(capture, 111);
    void *trace[3] = {NULL, NULL, module}, *caller = NULL;
    ULONG hash1 = 0, hash2 = 0;
    REQUIRE(capture(0, 2, trace, NULL) == 2 && trace[0] && trace[1] && trace[2] == module, 112);
    REQUIRE(capture(1, 1, &caller, &hash1) == 1 && caller == trace[1], 113);
    REQUIRE(capture(1, 1, &caller, &hash2) == 1 && hash1 && hash1 == hash2, 114);
    REQUIRE(!capture(0, 0, trace, NULL) && !capture(0xffffffff, 2, trace, NULL), 115);
    PRINT("ARM64 stack frames, skip, hash and bounds OK");
}

/* Ask Windows DirectWrite to find the UI font and read an actual glyph. */
static void check_fonts(void)
{
    static const GUID factory_id = {0xb859ee5a, 0xd838, 0x4b5b, {0xa2,0xe8,0x1a,0xdc,0x7d,0x93,0xdb,0x48}};
    HMODULE module = LoadLibraryW(L"dwrite.dll");
    REQUIRE(module, 120);
    __typeof__(&DWriteCreateFactory) create = (__typeof__(&DWriteCreateFactory))GetProcAddress(module, "DWriteCreateFactory");
    REQUIRE(create, 121);
    IDWriteFactory *factory = NULL;
    REQUIRE(create(DWRITE_FACTORY_TYPE_SHARED, &factory_id, (IUnknown **)&factory) == S_OK && factory, 122);
    IDWriteFontCollection *collection = NULL;
    REQUIRE(IDWriteFactory_GetSystemFontCollection(factory, &collection, FALSE) == S_OK && collection, 123);
    REQUIRE(IDWriteFontCollection_GetFontFamilyCount(collection) > 0, 124);
    UINT32 index;
    BOOL exists;
    REQUIRE(IDWriteFontCollection_FindFamilyName(collection, L"Segoe UI", &index, &exists) == S_OK && exists, 125);
    IDWriteFontFamily *family = NULL;
    REQUIRE(IDWriteFontCollection_GetFontFamily(collection, index, &family) == S_OK && family, 126);
    IDWriteFont *font = NULL;
    REQUIRE(IDWriteFontFamily_GetFirstMatchingFont(family, DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, &font) == S_OK && font, 127);
    IDWriteFontFace *face = NULL;
    REQUIRE(IDWriteFont_CreateFontFace(font, &face) == S_OK && face, 128);
    UINT32 code = 65;
    UINT16 glyph = 0;
    REQUIRE(IDWriteFontFace_GetGlyphIndices(face, &code, 1, &glyph) == S_OK && glyph, 129);
    IDWriteFontFace_Release(face);
    IDWriteFont_Release(font);
    IDWriteFontFamily_Release(family);
    IDWriteFontCollection_Release(collection);
    IDWriteFactory_Release(factory);
    PRINT("DirectWrite system collection, UI font and glyph OK");
}

static void check_interrupt_time(void)
{
    typedef void (WINAPI *QueryTime)(ULONGLONG *);
    HMODULE base = LoadLibraryW(L"kernelbase.dll");
    HMODULE kernel = LoadLibraryW(L"kernel32.dll");
    REQUIRE(base && kernel, 130);
    QueryTime coarse = (QueryTime)GetProcAddress(base, "QueryInterruptTime");
    QueryTime precise = (QueryTime)GetProcAddress(kernel, "QueryInterruptTimePrecise");
    QueryTime unbiased = (QueryTime)GetProcAddress(base, "QueryUnbiasedInterruptTimePrecise");
    REQUIRE(coarse && precise && unbiased, 131);
    /* This runtime uses the same monotonic epoch and tick size for both
     * precise clocks and QPC. Check the actual time, not just the exports. */
    LARGE_INTEGER hz, before, after;
    REQUIRE(QueryPerformanceFrequency(&hz) && hz.QuadPart == 10000000, 132);
    ULONGLONG tick = 0, first = 0, second = 0, last = 0;
    coarse(&tick);
    REQUIRE(QueryPerformanceCounter(&before), 133);
    precise(&first);
    for (int i = 0; i < 64; i++) {
        unbiased(&second);
        REQUIRE(second >= first && second >= last, 134);
        last = second;
    }
    REQUIRE(QueryPerformanceCounter(&after), 135);
    REQUIRE(tick && tick <= first && (ULONGLONG)before.QuadPart <= first &&
            first < last && last <= (ULONGLONG)after.QuadPart, 136);
    PRINT("Precise interrupt time and QPC in 100 ns units OK");
}

static void check_discard(void)
{
    typedef DWORD (WINAPI *Discard)(void *, SIZE_T);
    HMODULE module = LoadLibraryW(L"kernel32.dll");
    REQUIRE(module, 100);
    Discard discard = (Discard)GetProcAddress(module, "DiscardVirtualMemory");
    REQUIRE(discard, 101);
    BYTE *p = VirtualAlloc(NULL, 3 * 4096, MEM_RESERVE, PAGE_NOACCESS);
    REQUIRE(p && VirtualAlloc(p, 2 * 4096, MEM_COMMIT, PAGE_READWRITE) == p, 102);
    p[0] = 37;
    p[4096] = 42;
    REQUIRE(discard(p + 1, 4096) && discard(p, 4095) && discard(p, 0) && discard(NULL, 4096), 103);
    REQUIRE(discard(p, 3 * 4096) && p[0] == 37 && p[4096] == 42, 104);
    DWORD old;
    REQUIRE(VirtualProtect(p + 4096, 4096, PAGE_READONLY, &old), 105);
    REQUIRE(discard(p, 8192) && discard(p + 4096, 4096) && p[0] == 37 && p[4096] == 42, 106);
    REQUIRE(!discard(p, 4096) && p[4096] == 42, 107);
    MEMORY_BASIC_INFORMATION info;
    REQUIRE(VirtualQuery(p, &info, sizeof(info)) == sizeof(info) && info.AllocationBase == p &&
            info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE, 108);
    /* Contents after a successful discard are unspecified. Rewrite before reading. */
    volatile BYTE *probe = p;
    *probe = 17;
    REQUIRE(*probe == 17 && VirtualFree(p, 0, MEM_RELEASE), 109);
    PRINT("Discard, failed-range preservation and rewrite OK");
}

/* Split a reservation without releasing any address, commit its middle,
 * then discard, re-use, merge and release. Check failed operations too. */
static void check_placeholders(void)
{
    typedef LPVOID (WINAPI *Alloc2)(HANDLE, LPVOID, SIZE_T, ULONG, ULONG, MEM_EXTENDED_PARAMETER *, ULONG);
    HMODULE lib = LoadLibraryW(L"kernelbase.dll");
    REQUIRE(lib, 181);
    Alloc2 alloc = (Alloc2)GetProcAddress(lib, "VirtualAlloc2");
    REQUIRE(alloc, 182);
    const DWORD reserve = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
    const DWORD replace = MEM_RESERVE | MEM_REPLACE_PLACEHOLDER;
    const DWORD split = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
    const DWORD merge = MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS;
    const SIZE_T unit = 65536;
    MEMORY_BASIC_INFORMATION info;
    REQUIRE(!alloc(NULL, NULL, unit, reserve, PAGE_READWRITE, NULL, 0), 183);
    BYTE *root = alloc(NULL, NULL, 4*unit, reserve, PAGE_NOACCESS, NULL, 0);
    REQUIRE(root, 184);
    BYTE *part = root + unit;
    REQUIRE(!VirtualAlloc(part, unit, MEM_COMMIT, PAGE_READWRITE), 185);
    REQUIRE(!alloc(NULL, part, unit, replace, PAGE_NOACCESS, NULL, 0), 186);
    REQUIRE(VirtualFree(part, 2*unit, split), 187);
    REQUIRE(VirtualQuery(part, &info, sizeof(info)) == sizeof(info) &&
            info.AllocationBase == part && info.RegionSize == 2*unit && info.State == MEM_RESERVE, 188);
    REQUIRE(!VirtualFree(root, 2*unit, merge), 189);
    REQUIRE(alloc(NULL, part, 2*unit, replace, PAGE_NOACCESS, NULL, 0) == part, 190);
    REQUIRE(VirtualAlloc(part, unit, MEM_COMMIT, PAGE_READWRITE) == part, 191);
    volatile BYTE *data = part;
    data[37] = 81;
    REQUIRE(!VirtualFree(root, 4*unit, merge) && !VirtualFree(part, unit, split) && data[37] == 81, 192);
    REQUIRE(VirtualFree(part, 2*unit, split), 193);
    REQUIRE(alloc(NULL, part, 2*unit, replace | MEM_COMMIT, PAGE_READWRITE, NULL, 0) == part &&
            !data[37], 194);
    REQUIRE(VirtualFree(part, 2*unit, split) && VirtualFree(root, 4*unit, merge), 195);
    REQUIRE(VirtualQuery(root, &info, sizeof(info)) == sizeof(info) &&
            info.AllocationBase == root && info.RegionSize == 4*unit && info.State == MEM_RESERVE, 196);
    REQUIRE(VirtualQuery(part, &info, sizeof(info)) == sizeof(info) &&
            info.AllocationBase == root && info.BaseAddress == part &&
            info.RegionSize == 3*unit && info.State == MEM_RESERVE, 198);
    REQUIRE(VirtualFree(root, 0, MEM_RELEASE), 197);
    REQUIRE(!VirtualAlloc(NULL, unit, reserve, PAGE_NOACCESS), 199);
    root = alloc(NULL, NULL, unit, reserve, PAGE_NOACCESS, NULL, 0);
    REQUIRE(root && VirtualFree(root + 0x8000, 0x4000, split), 200);
    part = root + 0x8000;
    REQUIRE(alloc(NULL, part, 0x4000, replace | MEM_COMMIT, PAGE_READWRITE, NULL, 0) == part, 201);
    data = part;
    data[12] = 47;
    REQUIRE(VirtualFree(root, 0, MEM_RELEASE) && VirtualFree(root + 0xc000, 0, MEM_RELEASE), 202);
    REQUIRE(data[12] == 47 && VirtualFree(part, 0, MEM_RELEASE), 203);
    REQUIRE(VirtualAlloc(root, unit, MEM_RESERVE, PAGE_NOACCESS) == root && VirtualFree(root, 0, MEM_RELEASE), 204);
    root = alloc(NULL, NULL, unit, reserve, PAGE_NOACCESS, NULL, 0);
    REQUIRE(root && VirtualFree(root + 0x4000, 0x4000, MEM_RELEASE), 205);
    REQUIRE(VirtualQuery(root + 0x4000, &info, sizeof(info)) == sizeof(info) && info.State == MEM_FREE, 206);
    REQUIRE(VirtualFree(root, 0, MEM_RELEASE) && VirtualFree(root + 0x8000, 0, MEM_RELEASE), 207);
    PRINT("Placeholder split, private replace, zero reuse and coalesce OK");
}

/* Independent allocators must round-trip fixed addresses exactly. */
static void check_pools(void)
{
    typedef LPVOID (WINAPI *Alloc2)(HANDLE, LPVOID, SIZE_T, ULONG, ULONG, MEM_EXTENDED_PARAMETER *, ULONG);
    HMODULE lib = LoadLibraryW(L"kernelbase.dll");
    REQUIRE(lib, 50);
    Alloc2 alloc = (Alloc2)GetProcAddress(lib, "VirtualAlloc2");
    REQUIRE(alloc, 51);
    const SIZE_T pool = (SIZE_T)32 << 30;
    BYTE *regions[6];
    MEM_ADDRESS_REQUIREMENTS req = {NULL, NULL, pool};
    MEM_EXTENDED_PARAMETER param = {0};
    param.Type = MemExtendedParameterAddressRequirements;
    param.Pointer = &req;
    for (unsigned i = 0; i < 6; i++) {
        if (!(i & 1)) {
            /* Exercise the temporary space required by VirtualAlloc users. */
            BYTE *probe = VirtualAlloc(NULL, 2 * pool - 65536, MEM_RESERVE, PAGE_NOACCESS);
            REQUIRE(probe && VirtualFree(probe, 0, MEM_RELEASE), 60);
        }
        SIZE_T length = pool >> (i & 1);
        regions[i] = (i & 1) ? VirtualAlloc(NULL, length, MEM_RESERVE, PAGE_NOACCESS)
                             : alloc(NULL, NULL, length, MEM_RESERVE, PAGE_NOACCESS, &param, 1);
        REQUIRE(regions[i] && ((i & 1) || !((ULONG_PTR)regions[i] & (pool - 1))), 52);
        REQUIRE(!VirtualAlloc(regions[i], length, MEM_RESERVE, PAGE_NOACCESS), 53);
        BYTE *last = regions[i] + length - 4096;
        MEMORY_BASIC_INFORMATION info;
        REQUIRE(VirtualQuery(last, &info, sizeof(info)) == sizeof(info) &&
                info.State == MEM_RESERVE && info.AllocationBase == regions[i], 54);
        REQUIRE(VirtualAlloc(last, 4096, MEM_COMMIT, PAGE_READWRITE) == last && !*last, 55);
        *last = i + 1;
    }
    for (unsigned i = 0; i < 6; i++) {
        REQUIRE(regions[i][(pool >> (i & 1)) - 4096] == i + 1, 56);
        REQUIRE(VirtualFree(regions[i], 0, MEM_RELEASE), 57);
    }
    REQUIRE(VirtualAlloc(regions[0], pool, MEM_RESERVE, PAGE_NOACCESS) == regions[0], 58);
    REQUIRE(VirtualFree(regions[0], 0, MEM_RELEASE), 59);
    PRINT("144 GiB in six reservations, isolation and reuse OK");
}

/* A real PE child inherits only one anonymous data section. The parent
 * checks both the child's result and the change in its own mapped view. */
static const WCHAR section_key[] = L"KAGIROI_WSK_TEST_VIEW";
static void run_child_if_requested(void)
{
    WCHAR value[17];
    DWORD len = GetEnvironmentVariableW(section_key, value, 17);
    if (!len) return;
    if (len != 16) ExitProcess(151);
    WCHAR dir[MAX_PATH];
    DWORD chars = GetCurrentDirectoryW(MAX_PATH, dir);
    if (chars < 3 || chars >= MAX_PATH || (dir[0] != 'Z' && dir[0] != 'z') ||
        dir[1] != ':' || dir[2] != '\\') ExitProcess(208);
    ULONG_PTR h = 0;
    for (unsigned i = 0; i < 16; ++i) {
        if (value[i] < 'A' || value[i] > 'P') ExitProcess(152);
        h = (h << 4) | (value[i] - 'A');
    }
    volatile DWORD *view = MapViewOfFile((HANDLE)h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 4096);
    if (!view || view[0] != 0x57534b31 || view[1023] != 0) ExitProcess(153);
    view[1023] = view[1] ^ 0x41524d36;
    if (!UnmapViewOfFile((const void *)view) || !CloseHandle((HANDLE)h)) ExitProcess(154);
    ExitProcess(0);
}

/* Run both independent checks even if one fails. GetLastError is
 * supplemental information only for Win32 calls which define it. */
#define CHECK_WIN(expr, code) do { if (!(expr)) { DWORD e = GetLastError(); \
    PRINT("FAILED " #code " " #expr); PRINT("LastError"); number(e, '\n'); return code; } } while (0)

static DWORD check_shared_section(DWORD challenge)
{
    SECURITY_ATTRIBUTES security = {sizeof(security), NULL, TRUE};
    HANDLE h = CreateFileMappingW(INVALID_HANDLE_VALUE, &security, PAGE_READWRITE, 0, 4096, NULL);
    CHECK_WIN(h, 155);
    volatile DWORD *view = MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 4096);
    CHECK_WIN(view && !view[1023], 156);
    view[0] = 0x57534b31;
    view[1] = challenge;
    WCHAR value[17], path[MAX_PATH];
    for (unsigned i = 0; i < 16; i++) value[15-i] = 'A' + (((ULONG_PTR)h >> (4*i)) & 15);
    value[16] = 0;
    DWORD n = GetModuleFileNameW(NULL, path, MAX_PATH);
    CHECK_WIN(n && n < MAX_PATH, 157);
    static STARTUPINFOEXW startup;
    PROCESS_INFORMATION child;
    SIZE_T size = 0;
    startup.StartupInfo.cb = sizeof(startup);
    CHECK_WIN(!InitializeProcThreadAttributeList(NULL, 1, 0, &size) && size, 158);
    startup.lpAttributeList = VirtualAlloc(NULL, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK_WIN(startup.lpAttributeList && InitializeProcThreadAttributeList(startup.lpAttributeList, 1, 0, &size), 159);
    CHECK_WIN(UpdateProcThreadAttribute(startup.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                      &h, sizeof(h), NULL, NULL), 160);
    CHECK_WIN(SetEnvironmentVariableW(section_key, value), 161);
    WCHAR command[] = L"wsk-verify.exe";
    BOOL created = CreateProcessW(path, command, NULL, NULL, TRUE, EXTENDED_STARTUPINFO_PRESENT,
                                  NULL, NULL, &startup.StartupInfo, &child);
    DWORD error = GetLastError();
    CHECK_WIN(SetEnvironmentVariableW(section_key, NULL), 169);
    SetLastError(error);
    CHECK_WIN(created, 162);
    DeleteProcThreadAttributeList(startup.lpAttributeList);
    CHECK_WIN(VirtualFree(startup.lpAttributeList, 0, MEM_RELEASE), 163);
    CHECK_WIN(WaitForSingleObject(child.hProcess, 15000) == WAIT_OBJECT_0, 164);
    DWORD code;
    CHECK_WIN(GetExitCodeProcess(child.hProcess, &code), 165);
    if (code) { PRINT("PE child exit"); number(code, '\n'); }
    CHECK_WIN(!code && view[1023] == (challenge ^ 0x41524d36), 166);
    CHECK_WIN(CloseHandle(child.hThread) && CloseHandle(child.hProcess), 167);
    CHECK_WIN(UnmapViewOfFile((const void *)view) && CloseHandle(h), 168);
    PRINT("Parent and child ARM64 PE shared section round trip OK");
    return 0;
}

/* Exercise both opens used for the disk index and verify shared writes
 * against an independent view and a normal file read after unmapping. */
static DWORD check_file_mapping(void)
{
    WCHAR dir[MAX_PATH], name[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK_WIN(n && n <= MAX_PATH - 14 && GetTempFileNameW(dir, L"wsk", 0, name), 170);
    DWORD share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    DWORD access = GENERIC_READ | GENERIC_WRITE | DELETE;
    HANDLE async = CreateFileW(name, access, share, NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    CHECK_WIN(async != INVALID_HANDLE_VALUE, 171);
    HANDLE port = CreateIoCompletionPort(async, NULL, 73, 1);
    CHECK_WIN(port, 172);
    HANDLE sync = CreateFileW(name, access, share, NULL, OPEN_EXISTING, FILE_FLAG_DELETE_ON_CLOSE, NULL);
    CHECK_WIN(sync != INVALID_HANDLE_VALUE, 173);
    HANDLE section = CreateFileMappingW(sync, NULL, PAGE_READWRITE, 0, 65536, NULL);
    CHECK_WIN(section, 174);
    volatile DWORD *rw = MapViewOfFile(section, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0);
    CHECK_WIN(rw && !rw[0] && !rw[16383], 175);
    const volatile DWORD *ro = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 65536);
    CHECK_WIN(ro && ro != rw, 176);
    rw[0] = 0x4b616769;
    rw[16383] = 0x726f6921;
    CHECK_WIN(ro[0] == rw[0] && ro[16383] == rw[16383], 177);
    CHECK_WIN(CloseHandle(section), 182);
    ((volatile BYTE *)rw)[123] = 37;
    CHECK_WIN(FlushViewOfFile((const BYTE *)rw + 123, 1), 183);
    BYTE value;
    CHECK_WIN(SetFilePointer(sync, 123, NULL, FILE_BEGIN) == 123, 184);
    CHECK_WIN(ReadFile(sync, &value, 1, &n, NULL) && n == 1 && value == 37, 185);
    CHECK_WIN(FlushViewOfFile((const void *)rw, 65536), 178);
    CHECK_WIN(UnmapViewOfFile((const void *)rw) && UnmapViewOfFile((const void *)ro), 179);
    DWORD first;
    CHECK_WIN(SetFilePointer(sync, 0, NULL, FILE_BEGIN) == 0, 186);
    CHECK_WIN(ReadFile(sync, &first, sizeof(first), &n, NULL) && n == sizeof(first) && first == 0x4b616769, 180);
    CHECK_WIN(SetFilePointer(sync, 65532, NULL, FILE_BEGIN) == 65532, 187);
    CHECK_WIN(ReadFile(sync, &first, sizeof(first), &n, NULL) && n == sizeof(first) && first == 0x726f6921, 188);
    CHECK_WIN(CloseHandle(sync) && CloseHandle(async) && CloseHandle(port), 181);
    PRINT("Overlapped I/O, mapped file coherence and readback OK");
    return 0;
}

#undef CHECK_WIN

void start(void)
{
    typedef BOOL (WINAPI *Prng)(BYTE *, SIZE_T);
    DWORD old, code;
    BYTE random[513] __attribute__((aligned(4)));
    MEMORY_BASIC_INFORMATION info;
    WCHAR mode[2];
    run_child_if_requested();
    if (GetEnvironmentVariableW(L"KAGIROI_WSK_PERF", mode, 2) == 1 && mode[0] == '1') {
        PRINT("PE ARM64   n   compute_us   stream_us   checksum");
        measure();
        ExitProcess(0);
    }
    PRINT("ARM64 PE entry");
    if (GetEnvironmentVariableW(L"KAGIROI_WSK_RUNTIME_ONLY", mode, 2) == 1 && mode[0] == '1') {
        REQUIRE(check_image(L"wsk-verify.exe"), 14);
        PRINT("Read ARM64 runtime PE header (no Chrome profile)");
    } else {
        REQUIRE(check_image(L"chrome.exe"), 11);
        REQUIRE(check_image(bootstrap), 12);
        REQUIRE(check_image(L"159.0.8154.108\\chrome.dll"), 13);
        PRINT("Read 3 ARM64 Chrome PE headers");
    }
    HMODULE library = LoadLibraryW(L"bcryptprimitives.dll");
    REQUIRE(library, 20);
    Prng fill = (Prng)GetProcAddress(library, "ProcessPrng");
    REQUIRE(fill && fill(random, sizeof(random)), 21);
    PRINT("ProcessPrng call OK");
    DWORD *page = VirtualAlloc(NULL, 65536, MEM_RESERVE, PAGE_NOACCESS);
    REQUIRE(page, 30);
    REQUIRE(VirtualQuery(page, &info, sizeof(info)) == sizeof(info) && info.State == MEM_RESERVE, 31);
    REQUIRE(VirtualAlloc(page, 4096, MEM_COMMIT, PAGE_READWRITE) == page && *page == 0, 32);
    *page = 1;
    REQUIRE(VirtualProtect(page, 4096, PAGE_READONLY, &old) && old == PAGE_READWRITE, 33);
    REQUIRE(VirtualQuery(page, &info, sizeof(info)) == sizeof(info) && info.Protect == PAGE_READONLY, 34);
    REQUIRE(VirtualProtect(page, 4096, PAGE_READWRITE, &old) && old == PAGE_READONLY, 35);
    PRINT("Reserve, commit and protection OK");
    slot = TlsAlloc();
    REQUIRE(slot != TLS_OUT_OF_INDEXES && TlsSetValue(slot, &old), 40);
    HANDLE thread = CreateThread(NULL, 0, worker, page, 0, NULL);
    REQUIRE(thread, 41);
    REQUIRE(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0, 42);
    REQUIRE(GetExitCodeThread(thread, &code) && !code && CloseHandle(thread), 43);
    REQUIRE(*page == 0xaa64 && TlsGetValue(slot) == &old && TlsFree(slot), 44);
    REQUIRE(VirtualFree(page, 0, MEM_RELEASE), 45);
    PRINT("Thread, TLS, wait and release OK");
    check_interrupt_time();
    check_discard();
    check_backtrace();
    check_pools();
    check_placeholders();
    check_desktops();
    check_fonts();
    DWORD ipc = check_shared_section(*(DWORD *)random | 0x80000000);
    DWORD file = check_file_mapping();
    ExitProcess(ipc ? ipc : file);
}
#endif
