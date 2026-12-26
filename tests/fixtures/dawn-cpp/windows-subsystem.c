// Desktop-only Win64 ABI regression. Build with Zig 0.15.2 cc using
// -target x86_64-windows-gnu -std=c11 -Os -s -DNDEBUG -lntdll -ladvapi32.
// Run kapp [--cached] ./test.exe --file ./flight.md --no-input with a
// non-empty file (>=4 bytes). With --text C the known cold import must trap.
// Each failure identifies the API contract that broke. No host I/O.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winternl.h>
#include <intrin.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define REQUIRE(expr, code) do { if (!(expr)) return (code); } while (0)


NTSTATUS NTAPI NtQueryVolumeInformationFile(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG, FS_INFORMATION_CLASS);
NTSTATUS NTAPI NtAllocateVirtualMemory(HANDLE, PVOID*, ULONG_PTR, PSIZE_T, ULONG, ULONG);
NTSTATUS NTAPI NtFreeVirtualMemory(HANDLE, PVOID*, PSIZE_T, ULONG);
NTSTATUS NTAPI NtProtectVirtualMemory(HANDLE, PVOID*, PSIZE_T, ULONG, PULONG);
NTSTATUS NTAPI NtQueryVirtualMemory(HANDLE, PVOID, ULONG, PVOID, SIZE_T, PSIZE_T);
NTSTATUS NTAPI NtSetEvent(HANDLE, PLONG);
NTSTATUS NTAPI NtWriteFile(HANDLE,HANDLE,PVOID,PVOID,PIO_STATUS_BLOCK,PVOID,ULONG,PLARGE_INTEGER,PULONG);
NTSTATUS NTAPI NtReadFile(HANDLE,HANDLE,PVOID,PVOID,PIO_STATUS_BLOCK,PVOID,ULONG,PLARGE_INTEGER,PULONG);
NTSTATUS NTAPI NtQueryValueKey(HANDLE,PUNICODE_STRING,ULONG,PVOID,ULONG,PULONG);
NTSTATUS NTAPI NtSetValueKey(HANDLE,PUNICODE_STRING,ULONG,ULONG,PVOID,ULONG);
NTSTATUS NTAPI RtlFormatCurrentUserKeyPath(PUNICODE_STRING);
NTSTATUS NTAPI RtlGetLastNtStatus(void);

static int mixed_apis(void) {
    HMODULE nt = GetModuleHandleW(L"NTDLL.DLL");
    REQUIRE(nt && GetProcAddress(nt,"NtClose") && !GetProcAddress(nt,"CloseHandle"),55);
    DWORD slot = TlsAlloc();
    REQUIRE(slot < 64 && TlsSetValue(slot,(void*)0x4567),56);
    volatile uintptr_t *slots = (uintptr_t*)(__readgsqword(0x30)+0x1480);
    REQUIRE(slots[slot] == 0x4567,57);
    slots[slot] = 0x9876;
    REQUIRE(TlsGetValue(slot) == (void*)0x9876 && TlsFree(slot),58);
    HANDLE self = GetCurrentProcess();
    PROCESS_BASIC_INFORMATION pi;
    ULONG used = 0;
    REQUIRE(NtQueryInformationProcess(self,ProcessBasicInformation,&pi,sizeof pi,&used)==0
        && used==sizeof pi && (uintptr_t)pi.PebBaseAddress == __readgsqword(0x60),59);
    SetLastError(731);
    NTSTATUS status=NtClose(NULL);
    REQUIRE((ULONG)status==0xc0000008 && GetLastError()==731 &&
        RtlNtStatusToDosError(status)==ERROR_INVALID_HANDLE && RtlGetLastNtStatus()==status,60);
    PVOID addr=NULL;
    SIZE_T size=8191;
    REQUIRE(NtAllocateVirtualMemory(self,&addr,0,&size,MEM_RESERVE | MEM_COMMIT,PAGE_READWRITE)==0 && size==8192,61);
    MEMORY_BASIC_INFORMATION m;
    REQUIRE(VirtualQuery(addr,&m,sizeof m)==sizeof m && m.RegionSize==size && m.Protect==PAGE_READWRITE,62);
    BYTE *bytes = addr;
    bytes[4095] = 123;
    PVOID at=bytes+4210;
    size=10;
    ULONG old=0;
    REQUIRE(NtProtectVirtualMemory(self,&at,&size,PAGE_NOACCESS,&old)==0 &&
        at==bytes+4096 && size==4096 && old==PAGE_READWRITE,63);
    SIZE_T needed=0;
    REQUIRE(NtQueryVirtualMemory(self,at,0,&m,sizeof m,&needed)==0 && needed==sizeof m && m.Protect==PAGE_NOACCESS,64);
    HANDLE f=CreateFileA("MIX.DAT",GENERIC_READ|GENERIC_WRITE,0,NULL,CREATE_ALWAYS,0,NULL);
    REQUIRE(f!=INVALID_HANDLE_VALUE && !fopen("mix.dat","rb"),65);
    IO_STATUS_BLOCK io;
    struct { LONGLONG total, available, actual; ULONG sectors, sector_bytes; } volume;
    REQUIRE(NtQueryVolumeInformationFile(f,&io,&volume,sizeof volume,FileFsFullSizeInformation)==0 &&
        io.Information==sizeof volume && volume.sectors*volume.sector_bytes==4096 &&
        volume.total>volume.available && volume.available==volume.actual,92);
    LONGLONG free_before=volume.available;
    char txt[4]="abc";
    REQUIRE(NtWriteFile(f,NULL,NULL,NULL,&io,txt,3,NULL,NULL)==0 && io.Information==3,66);
    REQUIRE(NtQueryVolumeInformationFile(f,&io,&volume,sizeof volume,FileFsFullSizeInformation)==0 &&
        volume.available==free_before-1,93);
    REQUIRE(SetFilePointer(f,0,NULL,FILE_BEGIN)==0,67);
    DWORD n=55;
    REQUIRE(!ReadFile(f,bytes+4095,3,&n,NULL) && n==0 && bytes[4095]==123,68);
    HANDLE alias;
    REQUIRE(DuplicateHandle(self,f,self,&alias,0,FALSE,DUPLICATE_SAME_ACCESS),69);
    REQUIRE(ReadFile(alias,txt,1,&n,NULL) && n==1 && txt[0]=='a',70);
    REQUIRE(NtReadFile(f,NULL,NULL,NULL,&io,txt,3,NULL,NULL)==0 && io.Information==2 && txt[0]=='b' && txt[1]=='c',71);
    LARGE_INTEGER pos;
    REQUIRE(NtQueryInformationFile(alias,&io,&pos,sizeof pos,(FILE_INFORMATION_CLASS)14)==0 && pos.QuadPart==3,72);
    REQUIRE(NtClose(alias)==0 && CloseHandle(f),73);
    FILE *stream=fopen("mix.dat","rb");
    REQUIRE(stream && fread(txt,1,3,stream)==3 && !memcmp(txt,"abc",3) && !fclose(stream) && DeleteFileW(L"Mix.dat"),74);
    n=88;
    REQUIRE(!ReadFile(f,txt,1,&n,NULL) && !n && GetLastError()==ERROR_INVALID_HANDLE,75);
    size=0;
    REQUIRE(NtFreeVirtualMemory(self,&addr,&size,MEM_RELEASE)==0 && VirtualQuery(addr,&m,sizeof m) && m.State==MEM_FREE,76);
    HANDLE event=CreateEventA(NULL,FALSE,FALSE,NULL);
    LARGE_INTEGER zero={0};
    LONG previous=-1;
    REQUIRE(event && NtWaitForSingleObject(event,FALSE,&zero)==0x102 && NtSetEvent(event,&previous)==0 && previous==0,77);
    REQUIRE(WaitForSingleObject(event,0)==WAIT_OBJECT_0 && SetEvent(event) && NtWaitForSingleObject(event,FALSE,&zero)==0,78);
    ULONGLONG info[32];
    REQUIRE(NtQueryObject(event,(OBJECT_INFORMATION_CLASS)2,info,sizeof info,&used)==0 &&
        ((UNICODE_STRING*)info)->Length==10 && ((UNICODE_STRING*)info)->Buffer[0]=='E' && NtClose(event)==0,79);
    UNICODE_STRING path={0},keyname;
    REQUIRE(RtlFormatCurrentUserKeyPath(&path)==0 && path.Buffer && path.Length>0,80);
    RtlFreeUnicodeString(&path);
    REQUIRE(!path.Buffer && !path.Length,81);
    HKEY key;
    DWORD disp,kind,sz;
    REQUIRE(RegCreateKeyExW(HKEY_CURRENT_USER,L"Software\\Wsk",0,NULL,REG_OPTION_VOLATILE,KEY_ALL_ACCESS,NULL,&key,&disp)==0 &&
        disp==REG_CREATED_NEW_KEY,82);
    DWORD v=12;
    REQUIRE(RegSetValueExW(key,L"Count",0,REG_DWORD,(const BYTE*)&v,4)==0,83);
    RtlInitUnicodeString(&keyname,L"COUNT");
    REQUIRE(keyname.Length==10 && keyname.MaximumLength==12,84);
    REQUIRE((ULONG)NtQueryValueKey(key,&keyname,2,NULL,0,&used)==0xc0000023 && used==16,85);
    DWORD value[4];
    REQUIRE(NtQueryValueKey(key,&keyname,2,value,sizeof value,&used)==0 &&
        value[1]==REG_DWORD && value[2]==4 && value[3]==12,86);
    v=45;
    REQUIRE(NtSetValueKey(key,&keyname,0,REG_DWORD,&v,4)==0 && NtClose(key)==0,87);
    REQUIRE(RegOpenKeyExW(HKEY_CURRENT_USER,L"software\\WSK",0,KEY_QUERY_VALUE,&key)==0,88);
    sz=sizeof v;
    v=0;
    REQUIRE(RegQueryValueExW(key,L"count",NULL,&kind,(BYTE*)&v,&sz)==0 && kind==REG_DWORD && sz==4 && v==45,89);
    REQUIRE(RegDeleteValueW(key,L"Count")==ERROR_ACCESS_DENIED && RegCloseKey(key)==0,90);
    REQUIRE(RegDeleteKeyW(HKEY_CURRENT_USER,L"Software\\Wsk")==0,91);
    return 0;
}

static int compare(const void* a, const void* b) {
    int x = *(const int*)a, y = *(const int*)b;
    return x < y ? INT32_MIN : x > y ? INT32_MAX : 0;
}

int main(void) {
    HMODULE kernel = GetModuleHandleA("kernel32.dll"), crt = GetModuleHandleA("ucrtbase.dll");
    REQUIRE(kernel && crt && GetProcAddress(crt, "qsort"), 1);
    const char *provided[] = {"GetSystemInfo", "GetTickCount", "GlobalMemoryStatusEx",
        "WaitForSingleObject", "CloseHandle", "VirtualQuery", "CreateFileA", "HeapAlloc"};
    for (unsigned i = 0; i < sizeof(provided)/sizeof(*provided); ++i)
        REQUIRE(GetProcAddress(kernel, provided[i]), 2);
    const char *absent[] = {"CreateThread", "SleepConditionVariableCS", "InitializeConditionVariable"};
    for (unsigned i = 0; i < sizeof(absent)/sizeof(*absent); ++i)
        REQUIRE(!GetProcAddress(kernel, absent[i]) && GetLastError() == ERROR_PROC_NOT_FOUND, 3);
    REQUIRE(!GetProcAddress(crt, "_fdopen") && GetLastError() == ERROR_PROC_NOT_FOUND, 4);
    // A recognized but unimplemented static import must trap if called.
    if (getchar() == 'C') {
        CONDITION_VARIABLE cv;
        InitializeConditionVariable(&cv);
        return 5;
    }
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    REQUIRE(info.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_AMD64 &&
        info.dwPageSize == 4096 && info.dwAllocationGranularity == 65536, 6);
    MEMORYSTATUSEX stats = {sizeof(stats)};
    REQUIRE(GlobalMemoryStatusEx(&stats) && stats.ullAvailPhys < stats.ullTotalPhys, 7);
    LARGE_INTEGER t, u, hz;
    REQUIRE(QueryPerformanceFrequency(&hz) && hz.QuadPart > 0 && QueryPerformanceCounter(&t)
        && QueryPerformanceCounter(&u) && u.QuadPart >= t.QuadPart, 8);
    REQUIRE(GetProcessId(GetCurrentProcess()) == GetCurrentProcessId() &&
        GetThreadId(GetCurrentThread()) == GetCurrentThreadId(), 9);
    uintptr_t teb = __readgsqword(0x30), peb = __readgsqword(0x60);
    REQUIRE(teb && peb && *(HMODULE*)(peb + 0x10) == GetModuleHandleA(NULL), 10);
    REQUIRE(*(HANDLE*)(peb + 0x30) == GetProcessHeap(), 11);
    REQUIRE(*(WCHAR**)(*(uintptr_t*)(peb+0x20)+0x78) == GetCommandLineW(), 12);
    SetLastError(1234);
    REQUIRE(*(volatile DWORD*)(teb+0x68) == 1234, 13);
    *(volatile DWORD*)(teb+0x68) = 4321;
    REQUIRE(GetLastError() == 4321, 14);
    MEMORY_BASIC_INFORMATION m;
    REQUIRE(VirtualQuery((void*)0x7ffe0000, &m, sizeof m) == sizeof m &&
        m.Protect == PAGE_READONLY && *(volatile DWORD*)0x7ffe026c == 10, 15);
    REQUIRE(VirtualQuery(GetModuleHandleA(NULL), &m, sizeof m) && m.Type == MEM_IMAGE, 16);
    unsigned char *p = VirtualAlloc(NULL, 8192, MEM_RESERVE, PAGE_READWRITE);
    REQUIRE(p && ((uintptr_t)p & 65535) == 0, 17);
    REQUIRE(VirtualAlloc(p, 4096, MEM_COMMIT, PAGE_READWRITE) == p && p[0] == 0, 18);
    p[2] = 0x78;
    DWORD old;
    REQUIRE(!VirtualProtect(p,8192,PAGE_NOACCESS,&old) && p[2] == 0x78, 19);
    REQUIRE(VirtualProtect(p,1,PAGE_NOACCESS,&old) && old == PAGE_READWRITE, 20);
    REQUIRE(VirtualQuery(p, &m, sizeof m) && m.Protect == PAGE_NOACCESS && m.RegionSize == 4096, 21);
    REQUIRE(VirtualProtect(p,4096,PAGE_READWRITE,&old) && old == PAGE_NOACCESS && p[2] == 0x78, 22);
    REQUIRE(VirtualFree(p,1,MEM_DECOMMIT) && VirtualAlloc(p,4096,MEM_COMMIT,PAGE_READWRITE) == p && !p[2], 23);
    REQUIRE(!VirtualFree(p,1,MEM_RELEASE) && VirtualFree(p,0,MEM_RELEASE), 24);
    REQUIRE(VirtualQuery(p,&m,sizeof m) && m.State == MEM_FREE, 25);
    HANDLE heap = GetProcessHeap();
    p = HeapAlloc(heap, HEAP_ZERO_MEMORY, 5);
    REQUIRE(p && !p[4] && HeapSize(heap,0,p) == 5, 26);
    p[4] = 7;
    REQUIRE(!HeapReAlloc(heap,HEAP_REALLOC_IN_PLACE_ONLY,p,0x80000000) && p[4] == 7, 27);
    p = HeapReAlloc(heap,HEAP_ZERO_MEMORY,p,100);
    REQUIRE(p && p[4] == 7 && !p[5] && !p[99] && HeapFree(heap,0,p), 28);
    REQUIRE(!HeapFree(heap,0,p) && HeapSize(heap,0,p) == (SIZE_T)-1, 29);
    HANDLE h[2] = { CreateEventW(NULL,FALSE,TRUE,L"signal"), CreateSemaphoreA(NULL,0,3,NULL) };
    HANDLE other = OpenEventA(SYNCHRONIZE,FALSE,"signal"), dupe;
    REQUIRE(h[0] && h[1] && other, 30);
    REQUIRE(!SetEvent(other) && GetLastError() == ERROR_ACCESS_DENIED, 31);
    REQUIRE(WaitForMultipleObjects(2,h,TRUE,0) == WAIT_TIMEOUT && WaitForSingleObject(other,0) == WAIT_OBJECT_0, 32);
    LONG prev;
    REQUIRE(ReleaseSemaphore(h[1],2,&prev) && prev == 0 && SetEvent(h[0]), 33);
    REQUIRE(WaitForMultipleObjects(2,h,TRUE,0) == WAIT_OBJECT_0 &&
        WaitForSingleObjectEx(other,0,FALSE) == WAIT_TIMEOUT, 34);
    REQUIRE(DuplicateHandle(GetCurrentProcess(),h[1],GetCurrentProcess(),&dupe,0,FALSE,DUPLICATE_SAME_ACCESS),35);
    REQUIRE(CloseHandle(h[1]) && WaitForSingleObject(dupe,0) == WAIT_OBJECT_0 &&
        WaitForSingleObject(dupe,0) == WAIT_TIMEOUT, 36);
    REQUIRE(!CloseHandle(h[1]) && GetLastError() == ERROR_INVALID_HANDLE, 37);
    REQUIRE(CloseHandle(dupe) && CloseHandle(h[0]) && CloseHandle(other), 38);
    HANDLE mu = CreateMutexA(NULL,TRUE,NULL);
    REQUIRE(mu && WaitForSingleObject(mu,0) == WAIT_OBJECT_0 && ReleaseMutex(mu) &&
        ReleaseMutex(mu) && !ReleaseMutex(mu) && CloseHandle(mu), 39);
    HANDLE f = CreateFileW(L"FLIGHT.md",GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    char buf[8]; DWORD n;
    REQUIRE(f != INVALID_HANDLE_VALUE && GetFileType(f) == FILE_TYPE_DISK && GetFileSize(f,NULL)>0, 40);
    REQUIRE(ReadFile(f,buf,4,&n,NULL) && n == 4 && CloseHandle(f), 41);
    REQUIRE(!DeleteFileW(L"flight.md") && GetLastError()==ERROR_ACCESS_DENIED,42);
    REQUIRE(CreateFileA("../x",GENERIC_WRITE,0,NULL,CREATE_NEW,0,NULL)==INVALID_HANDLE_VALUE,43);
    f = CreateFileA("temp.dat",GENERIC_READ|GENERIC_WRITE,0,NULL,CREATE_NEW,0,NULL);
    REQUIRE(f != INVALID_HANDLE_VALUE && WriteFile(f,"a\0bc",4,&n,NULL) && n==4,44);
    REQUIRE(CreateFileA("temp.dat",GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,0,NULL)==INVALID_HANDLE_VALUE &&
        GetLastError()==ERROR_SHARING_VIOLATION,45);
    LARGE_INTEGER offset = {6};
    REQUIRE(SetFilePointerEx(f,offset,NULL,FILE_BEGIN) && SetEndOfFile(f) && FlushFileBuffers(f), 46);
    REQUIRE(SetFilePointer(f,0,NULL,FILE_BEGIN)==0 && ReadFile(f,buf,8,&n,NULL) && n==6 && !memcmp(buf,"a\0bc\0\0",6),47);
    REQUIRE(GetFileSizeEx(f,&offset) && offset.QuadPart==6 && CloseHandle(f) && DeleteFileA("TEMP.DAT"),48);
    REQUIRE(GetFileAttributesW(L"temp.dat")==INVALID_FILE_ATTRIBUTES && GetLastError()==ERROR_FILE_NOT_FOUND,49);
    int values[6] = {6,4,-2,6,0,9}, key = 4;
    qsort(values,6,sizeof(int),compare);
    REQUIRE(values[0]==-2 && values[5]==9 && bsearch(&key,values,6,sizeof(int),compare)==values+2,50);
    memset(buf,'!',sizeof buf);
    REQUIRE(_snprintf(buf,3,"%u",123)==3 && !memcmp(buf,"123!",4),51);
    REQUIRE(_snprintf(buf,3,"%u",1234)<0 && !memcmp(buf,"123!",4),52);
    REQUIRE(snprintf(buf,3,"%u",1234)==4 && !memcmp(buf,"12\0!",4),53);
    int result = mixed_apis();
    if (result) return result;
    return puts("Win64 subsystem checks passed")<0 ? 54 : 0;
}
