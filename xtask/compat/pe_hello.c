typedef void* HANDLE;
typedef unsigned long DWORD;
typedef int BOOL;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD nStdHandle);
__declspec(dllimport) BOOL __stdcall WriteFile(
    HANDLE hFile,
    const void* buffer,
    DWORD nNumberOfBytesToWrite,
    DWORD* lpNumberOfBytesWritten,
    void* lpOverlapped
);
__declspec(dllimport) void __stdcall ExitProcess(DWORD uExitCode);

static const char msg[] = "[COMPAT][PE] hello\n";
// global へのポインタ初期化を入れ、base reloc (DIR64) を必ず生成させる
static const char* msg_ptr = msg;

__declspec(noreturn) void __stdcall _start(void) {
    DWORD written = 0;
    HANDLE h = GetStdHandle((DWORD)-11 /* STD_OUTPUT_HANDLE */);
    WriteFile(h, msg_ptr, (DWORD)(sizeof(msg) - 1), &written, 0);
    ExitProcess(0);
    for (;;) {}
}

