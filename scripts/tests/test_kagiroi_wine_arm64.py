# SPDX-License-Identifier: Apache-2.0
"""Host regressions for Wine's PE layout and input identity."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_wine_arm64 as build


class WineBuild(unittest.TestCase):
    def setUp(self):
        self.symbols = {"__wine_spec_pe_header": 0x2D760, "LdrInitializeThunk": 0x6D514}
        self.sections = {".init": (0x2D74C, 0x1101C), ".text": (0x3E770, 0x65234),
                         ".rodata": (0xA49B0, 0x11750), ".data": (0xB95E0, 0xC3A0),
                         ".bss": (0xC7000, 0x3500)}

    def test_real_link_orders(self):
        build.check_layout(self.symbols, self.sections)
        # The previous LLD layout wrapped the thunk RVA and sent the guest
        # to the corresponding address 4 GiB past the mapped image.
        self.sections[".init"] = (0xA4064, 0x1101C)
        self.symbols.update(__wine_spec_pe_header=0xA4078, LdrInitializeThunk=0x6DBD4)
        with self.assertRaisesRegex(ValueError, "RVA"):
            build.check_layout(self.symbols, self.sections)

    def test_entry_and_data_must_fit(self):
        for bad in (0x2FFFF, 0x30000, 0x100030000):
            with self.subTest(entry=bad), self.assertRaisesRegex(ValueError, "export"):
                build.check_layout(dict(self.symbols, RtlUserThreadStart=bad), self.sections)
        with self.assertRaisesRegex(ValueError, "header"):
            build.check_layout(self.symbols, {**self.sections, ".init": (0x2D74C, 0x900)})
        with self.assertRaisesRegex(ValueError, "RVA"):
            build.check_layout(self.symbols, {**self.sections, ".rodata": (0x2D000, 8)})

    @staticmethod
    def hunk(signature, *, static=True):
        wine_patch = (Path(build.__file__).parent / "wine/kagiroi-arm64.patch").read_text()
        prefix = "+static " if static else "+"
        start = wine_patch.index(f"{prefix}{signature}" + ("" if "(" in signature else "("))
        lines = []
        for line in wine_patch[start:].splitlines():
            if line.startswith(("@@", "--- ")):
                break
            if not line.startswith("-"):
                lines.append(line[1:])
                if lines[-1] == "}":
                    return "\n".join(lines)
        raise ValueError(f"incomplete function in Wine patch: {signature}")

    @staticmethod
    def run_c(source):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "reader"
            subprocess.run(["cc", "-Wall", "-Wextra", "-Werror", "-x", "c", "-o", binary, "-"],
                           input=source, text=True, check=True)
            subprocess.run([binary], check=True)

    def test_keep_wine_request_numbers_and_version(self):
        base = "    REQ_one,\n    REQ_two,\n"
        startup = "    REQ_receive_startup_data,\n"
        flush = "    REQ_flush_data_view,\n"
        extra = startup + flush
        version = "#define SERVER_PROTOCOL_VERSION 760\n"
        build.check_server_protocol(base, base + extra + version)
        for invalid in (extra + base + version, base + version, base + extra + version.replace("760", "761"),
                        base + startup + version, base + flush + version, base + flush + startup + version):
            with self.assertRaisesRegex(ValueError, "server protocol"):
                build.check_server_protocol(base, invalid)

    def test_wsk_font_substitutions_only_initialize_a_new_table(self):
        self.run_c(r"""
#include <assert.h>
#include <stdlib.h>
#include <string.h>
typedef unsigned short WCHAR;
typedef unsigned int DWORD;
typedef int HKEY;
#define REG_CREATED_NEW_KEY 1
static int wine_fonts_key = 10, state = REG_CREATED_NEW_KEY, writes, closed;
static HKEY reg_create_key(HKEY parent, const WCHAR *name, size_t len, DWORD flags, DWORD *result)
{
    assert(parent == 10 && name[0] == 'R' && len == 24 && flags == 0);
    *result = state;
    return state ? 15 : 0;
}
static void set_reg_ascii_value(HKEY key, const char *src, const char *dst)
{
    assert(key == 15);
    if (!writes) assert(!strcmp(src, "Segoe UI") && !strcmp(dst, "DejaVu Sans"));
    ++writes;
}
static void NtClose(HKEY key) { assert(key == 15); ++closed; }
""" + self.hunk("void init_wsk_fonts") + r"""
int main(void)
{
    unsetenv("KAGIROI_WSK_FONTS");
    init_wsk_fonts();
    setenv("KAGIROI_WSK_FONTS", "0", 1);
    init_wsk_fonts();
    assert(writes == 0 && closed == 0);
    setenv("KAGIROI_WSK_FONTS", "1", 1);
    init_wsk_fonts();
    assert(writes == 7 && closed == 1);
    state = 2;
    init_wsk_fonts();
    assert(writes == 7 && closed == 2);
    state = 0;
    init_wsk_fonts();
    assert(writes == 7 && closed == 2);
    return 0;
}
""")

    def test_installed_language_tables_require_a_complete_matching_copy(self):
        self.run_c(r"""
#include <assert.h>
#include <stddef.h>
#include <string.h>
#include <wchar.h>
typedef int BOOL;
typedef wchar_t WCHAR;
typedef unsigned char BYTE;
typedef unsigned DWORD;
typedef struct { size_t QuadPart; } LARGE_INTEGER;
typedef struct { unsigned char bytes[8193]; size_t size, offset; } *HANDLE;
static int opened, closed, short_read;
static HANDLE input, output;
#define TRUE 1
#define FALSE 0
#define INVALID_HANDLE_VALUE NULL
#define ARRAY_SIZE(a) (sizeof(a) / sizeof(a[0]))
#define min(a,b) ((a) < (b) ? (a) : (b))
#define wcsnicmp wcsncasecmp
#define CreateFileW(name,...) (opened++, (name)[0] == 'C' ? output : input)
#define CloseHandle(h) ((void)(h), closed++)
#define GetFileSizeEx(h, sizep) ((sizep)->QuadPart = (h)->size, 1)
static BOOL ReadFile(HANDLE h, BYTE *p, DWORD n, DWORD *count, void *overlapped) {
    assert(!overlapped && h->offset + n <= h->size);
    if (short_read && h == output) --n;
    memcpy(p, h->bytes + h->offset, n);
    h->offset += n;
    *count = n;
    return TRUE;
}
""" + self.hunk("BOOL installed_nls") + r"""
#define DIR L"\\\\?\\unix\\usr\\share\\wine\\nls\\"
#define ZDIR L"\\\\?\\Z:\\usr\\share\\wine\\nls\\"
#define SYSTEM L"C:\\windows\\system32\\"
#define SORT L"C:\\windows\\globalization\\sorting\\sortdefault.nls"
int main(void) {
    __typeof__(*input) a = {0}, b = {0};
    a.size = b.size = sizeof(a.bytes);
    input = &a;
    output = &b;
    assert(!installed_nls(L"D:\\locale.nls", SYSTEM L"locale.nls"));
    assert(!installed_nls(DIR L"..\\other.nls", SYSTEM L"..\\other.nls"));
    assert(!installed_nls(DIR L"file.dll", SYSTEM L"file.dll"));
    assert(!installed_nls(DIR L"sortdefault.nls", SYSTEM L"sortdefault.nls"));
    assert(!installed_nls(DIR L"locale.nls", SYSTEM L"other.nls"));
    assert(!opened);
    assert(installed_nls(DIR L"sortdefault.nls", SORT));
    a.offset = b.offset = 0;
    b.bytes[8192] = 1;
    assert(!installed_nls(DIR L"locale.nls", SYSTEM L"locale.nls"));
    a.offset = b.offset = b.bytes[8192] = 0;
    short_read = 1;
    assert(!installed_nls(DIR L"locale.nls", SYSTEM L"locale.nls"));
    short_read = 0;
    a.offset = b.offset = 0;
    b.size--;
    assert(!installed_nls(DIR L"locale.nls", SYSTEM L"locale.nls"));
    b.size++;
    assert(installed_nls(DIR L"c_932.nls", SYSTEM L"c_932.nls"));
    a.offset = b.offset = 0;
    assert(installed_nls(ZDIR L"locale.nls", SYSTEM L"locale.nls"));
    a.offset = b.offset = 0;
    b.bytes[8192] = 1;
    assert(!installed_nls(ZDIR L"locale.nls", SYSTEM L"locale.nls"));
    assert(opened == closed);
    output = NULL;
    assert(!installed_nls(DIR L"locale.nls", SYSTEM L"locale.nls"));
    assert(opened == closed + 1);
}
""")

    def test_file_views_write_only_changes_and_never_extend_a_truncated_file(self):
        self.run_c(r"""
#include <assert.h>
#include <errno.h>
#include <string.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>
#define min(a,b) ((a) < (b) ? (a) : (b))
struct data_section { int file; unsigned char *bytes; size_t size; unsigned char saved[8192]; };
static int get_unix_fd(int fd) { return fd; }
static int simulate;
static ssize_t controlled_write(int fd, const void *p, size_t size, off_t offset)
{
    if (simulate == 2) { errno = ENOSPC; return -1; }
    if (simulate == 1) { simulate = 2; size = 1; }
    return pwrite(fd, p, size, offset);
}
#define pwrite controlled_write
""" + self.hunk("int section_transfer") + "\n" + self.hunk("int sync_data_section") + r"""
int main(void)
{
    FILE *tmp = tmpfile();
    assert(tmp);
    int fd = fileno(tmp);
    unsigned char bytes[8192] = {0}, out[8192] = {0};
    struct data_section data = { fd, bytes, 8191, {0} };
    assert(ftruncate(fd, data.size) == 0);
    bytes[0] = 5;
    bytes[4095] = 1;
    bytes[4096] = 2;
    bytes[8190] = 3;
    bytes[8191] = 9;
    assert(pwrite(fd, "X", 1, 99) == 1);
    assert(sync_data_section(&data, 3, 4096));
    assert(pread(fd, out, sizeof(out), 0) == 8191);
    assert(!out[0] && out[99] == 'X' && out[4095] == 1 && out[4096] == 2 && !out[8190]);
    assert(sync_data_section(&data, 0, (size_t)-1));
    assert(pread(fd, out, sizeof(out), 0) == 8191);
    assert(out[0] == 5 && out[8190] == 3 && out[99] == 'X');
    simulate = 1;
    bytes[1] = 7;
    bytes[2] = 8;
    assert(!sync_data_section(&data, 1, 2));
    assert(data.saved[1] == 7 && !data.saved[2]);
    bytes[1] = bytes[2] = 0;
    simulate = 0;
    assert(sync_data_section(&data, 1, 2));
    assert(pread(fd, out, 2, 1) == 2 && !out[0] && !out[1]);
    assert(pwrite(fd, "Z", 1, 100) == 1);
    bytes[100] = 4;
    bytes[101] = 19;
    bytes[6145] = 11;
    assert(!sync_data_section(&data, 0, 8191));
    assert(pread(fd, out, 1, 101) == 1 && out[0] == 19);
    assert(pread(fd, out, 1, 6145) == 1 && out[0] == 11);
    assert(pread(fd, out, 1, 100) == 1 && out[0] == 'Z');
    assert(!section_transfer(fd, out, 1, 8191, 0));
    assert(ftruncate(fd, 100) == 0);
    assert(!sync_data_section(&data, 0, 8191));
    assert(pread(fd, out, sizeof(out), 0) == 100);
    assert(lseek(fd, 0, SEEK_CUR) == 0);
    assert(fclose(tmp) == 0);
}
""")

    def test_startup_recipient_and_initial_suspension(self):
        # Exercise the actual server handler with two children of the same
        # parent. No OS processes or handles are accessed by this fixture.
        self.run_c(r"""
#include <assert.h>
#include <stddef.h>
struct thread;
struct process { int running_threads; struct thread *first; };
struct thread { struct process *process, *startup_parent; int suspend; };
struct thread_apc {
    struct thread *caller, *startup_recipient;
    int executed;
    void *startup_data;
    struct { int type; struct { int size; } startup; } call;
};
static struct thread *current;
static struct thread_apc packet;
static int error, delivered, releases, capacity = 96, thread_apc_ops;
static struct {int handle;} request, *req = &request;
enum { SYNCHRONIZE = 1, STATUS_ACCESS_DENIED, APC_STARTUP_DATA };
#define DECL_HANDLER(name) static void name(void)
#define set_error(n) (error = (n))
#define get_reply_max_size() capacity
#define release_object(obj) (assert((obj) == &packet), releases++)
#define set_reply_data_ptr(data, size) (assert((data) == &packet && (size) == 96), delivered++)
static struct thread *get_process_first_thread(struct process *p) { return p->first; }
static void *get_handle_obj(struct process *p, int h, int rights, int *type) {
    assert(p == current->process && h == 0 && rights == SYNCHRONIZE && type == &thread_apc_ops);
    return &packet;
}
""" + self.hunk("int can_send_startup") + "\n" + self.hunk("DECL_HANDLER(receive_startup_data)", static=False) + r"""
static void reject(void) {
    int last = delivered;
    error = 0;
    receive_startup_data();
    assert(error == STATUS_ACCESS_DENIED && delivered == last);
}
int main(void) {
    struct process parent = {0}, other = {0}, child = {0}, sibling = {0};
    struct thread creator = {&parent, NULL, 0}, target = {&child, &parent, 1};
    struct thread second = {&sibling, &parent, 1};
    child.first = &target;
    sibling.first = &second;
    child.running_threads = sibling.running_threads = 1;
    packet = (struct thread_apc){&creator, &target, 0, &packet, {APC_STARTUP_DATA, {96}}};
    current = &second; reject();
    current = &target;
    target.startup_parent = &other; reject();
    target.startup_parent = &parent; target.suspend = 0; reject();
    target.suspend = 1; child.running_threads = 2; reject();
    child.running_threads = 1; capacity = 95; reject();
    capacity = 96; packet.executed = 1; reject();
    packet.executed = error = 0;
    receive_startup_data();
    assert(!error && delivered == 1 && !packet.startup_data);
    reject();
    assert(releases == 8);
}
""")

    def test_startup_delivery_is_bounded_to_fresh_private_data(self):
        self.run_c(r"""
#include <assert.h>
#include <stddef.h>
typedef unsigned int obj_handle_t, data_size_t;
typedef size_t SIZE_T;
typedef int sigset_t;
enum { VPROT_READ = 1, VPROT_WRITE = 2, VPROT_EXEC = 4, VPROT_COMMITTED = 32,
       RW = VPROT_READ | VPROT_WRITE | VPROT_COMMITTED,
       STATUS_ACCESS_DENIED = 1, STATUS_INVALID_PARAMETER, STATUS_PARTIAL_COPY,
       STARTUP_DATA_LIMIT = 65536, page_size = 4096 };
static char data[8192];
static struct file_view { void *base; unsigned protect; size_t startup_size; } buffer = {data, RW, 0};
static struct { unsigned handle; } server, *req = &server;
static unsigned pages[] = {RW, RW}, received, reply_size, sent;
static int virtual_mutex;
static struct file_view *find_view(void *base, size_t size) {
    assert(virtual_mutex);
    return base && size <= sizeof(data) ? &buffer : NULL;
}
static unsigned get_page_vprot(const char *base) { return pages[(base - data)/page_size]; }
#define server_enter_uninterrupted_section(m,s) (assert(!*(m)), *(s) = ++*(m))
#define server_leave_uninterrupted_section(m,s) (assert(*(s) == *(m)), --*(m))
#define SERVER_START_REQ(name) do
#define SERVER_END_REQ while(0)
#define wine_server_set_reply(r,b,n) (assert((r)->handle == 1 && (b) == data), sent = (n))
#define wine_server_call(r) (received++, 0)
#define wine_server_reply_size(r) reply_size
""" + self.hunk("void virtual_mark_startup_data", static=False) + "\n" +
                   self.hunk("unsigned int virtual_receive_startup_data", static=False) + r"""
int main(void) {
    assert(virtual_receive_startup_data(1, data, 1) == STATUS_ACCESS_DENIED);
    virtual_mark_startup_data(data, 5000);
    assert(virtual_receive_startup_data(1, data, 0) == STATUS_INVALID_PARAMETER);
    assert(virtual_receive_startup_data(1, data, STARTUP_DATA_LIMIT+1) == STATUS_INVALID_PARAMETER);
    assert(virtual_receive_startup_data(1, data+1, 1) == STATUS_ACCESS_DENIED);
    assert(virtual_receive_startup_data(1, data, 5001) == STATUS_ACCESS_DENIED);
    pages[1] |= VPROT_EXEC;
    assert(virtual_receive_startup_data(1, data, 5000) == STATUS_ACCESS_DENIED);
    pages[1] = RW;
    assert(!buffer.startup_size && !received);
    buffer.protect |= VPROT_EXEC;
    virtual_mark_startup_data(data, 5000);
    assert(!buffer.startup_size);
    buffer.protect = RW;
    virtual_mark_startup_data(data, 5000);
    assert(virtual_receive_startup_data(1, data, 5000) == STATUS_PARTIAL_COPY);
    virtual_mark_startup_data(data, 5000);
    reply_size = 5000;
    assert(!virtual_receive_startup_data(1, data, 5000));
    assert(virtual_receive_startup_data(1, data, 5000) == STATUS_ACCESS_DENIED);
    assert(!virtual_mutex && !buffer.startup_size && received == 2 && sent == 5000);
}
""")

    def test_offline_interface_enumeration(self):
        # Compile the patched helper with an unavailable interface provider,
        # a real empty list, and a valid entry. Only allocated lists are freed.
        diff = (Path(build.__file__).parent / "wine/kagiroi-arm64.patch").read_text()
        start = diff.index("+static unsigned int update_if_table(")
        end = diff.index("\n }\n", start) + 3
        fn = "\n".join(line[1:] for line in diff[start:end].splitlines() if not line.startswith("-"))
        self.run_c(r"""
#include <assert.h>
#include <errno.h>
#include <stddef.h>
typedef int NTSTATUS;
enum { STATUS_NO_MEMORY = 1, STATUS_NOT_SUPPORTED = 2 };
struct if_nameindex { unsigned int if_index; const char *if_name; };
static struct if_nameindex rows[] = {{5, "test"}, {0, NULL}}, *result;
static int released;
static struct if_nameindex *if_nameindex(void) { return result; }
static void if_freenameindex(struct if_nameindex *list) { assert(list && list == result); released++; }
static int find_entry_from_index(unsigned int index) { assert(index == 5); return 0; }
static int add_entry(unsigned int index, const char *name) { return index == 5 && name == rows[0].if_name; }
""" + fn + r"""
int main(void) {
    NTSTATUS status = 0;
    errno = ENOSYS;
    assert(!update_if_table(&status) && status == STATUS_NOT_SUPPORTED);
    errno = ENOBUFS;
    assert(!update_if_table(&status) && status == STATUS_NO_MEMORY);
    assert(!update_if_table(NULL) && !released);
    status = 0;
    result = rows + 1;
    assert(!update_if_table(&status) && !status && released == 1);
    result = rows;
    assert(update_if_table(&status) == 1 && !status && released == 2);
}
""")

    def test_exact_length_mapping_preserves_alignment_and_bounds(self):
        source = r"""
#include <stdint.h>
#include <assert.h>
#include <stddef.h>
typedef uintptr_t UINT_PTR;
#define MAP_FAILED ((void *)-1)
#define PROT_NONE 0
static const uintptr_t span = (uintptr_t)32 << 30;
static const void *address_space_start = (void *)65536;
static const void *user_space_limit = (void *)((uintptr_t)129 << 30);
static void *candidate;
static int requests, releases;
static void *anon_mmap_alloc(size_t n, int prot)
{
    assert(n == span && prot == PROT_NONE);
    ++requests;
    return candidate;
}
static int is_beyond_limit(const void *p, size_t bytes, const void *limit)
{
    return p >= limit || (uintptr_t)limit - (uintptr_t)p < bytes;
}
static int munmap(void *p, size_t n)
{
    assert(p == candidate && n == span);
    ++releases;
    return 0;
}
""" + self.hunk("void *map_aligned_reservation") + r"""
int main(void)
{
    assert(map_aligned_reservation(65536, 65535) == MAP_FAILED);
    assert(map_aligned_reservation(span - 65536, 65535) == MAP_FAILED);
    assert(!requests && !releases);
    candidate = MAP_FAILED;
    assert(map_aligned_reservation(span, span - 1) == MAP_FAILED);
    assert(requests == 1 && !releases);
    candidate = (void *)(span * 3);
    assert(map_aligned_reservation(span, span - 1) == candidate);
    assert(requests == 2 && !releases);
    candidate = (void *)(span + 65536);
    assert(map_aligned_reservation(span, span - 1) == MAP_FAILED);
    candidate = (void *)(span * 4);
    assert(map_aligned_reservation(span, span - 1) == MAP_FAILED);
    candidate = NULL;
    assert(map_aligned_reservation(span, span - 1) == MAP_FAILED);
    assert(requests == 5 && releases == 3);
    return 0;
}
"""
        self.run_c(source)

    def test_immutable_fallback_preserves_access_and_never_shadows_writes(self):
        source = r"""
#include <assert.h>
#include <errno.h>
#include <sys/mman.h>
#define SEC_FILE 0x800000
""" + self.hunk("int immutable_file_view") + r"""
int main(void)
{
    int rx = PROT_READ | PROT_EXEC;
    assert(immutable_file_view(EOPNOTSUPP, SEC_FILE, PROT_READ, MAP_FIXED | MAP_SHARED));
    assert(immutable_file_view(EOPNOTSUPP, SEC_FILE, rx, MAP_FIXED | MAP_SHARED));
    assert(!immutable_file_view(EACCES, SEC_FILE, rx, MAP_SHARED));
    assert(!immutable_file_view(EPERM, SEC_FILE, rx, MAP_SHARED));
    assert(!immutable_file_view(EOPNOTSUPP, SEC_FILE, PROT_WRITE | PROT_READ, MAP_SHARED));
    assert(!immutable_file_view(EOPNOTSUPP, SEC_FILE, PROT_EXEC, MAP_SHARED));
    assert(!immutable_file_view(EOPNOTSUPP, SEC_FILE, rx, MAP_PRIVATE));
    assert(!immutable_file_view(EOPNOTSUPP, 0, PROT_READ, MAP_SHARED));
    return 0;
}
"""
        self.run_c(source)

    def test_initial_working_directory_uses_only_a_confirmed_root_drive(self):
        source = r"""
#include <assert.h>
#include <stddef.h>
#include <string.h>
#include <stdlib.h>
#include <sys/types.h>
typedef char WCHAR;
#define ARRAY_SIZE(x) (sizeof(x)/sizeof((x)[0]))
static const char *config_dir = "/tmp/prefix";
static const char *mapping;
static ssize_t readlink(const char *path, char *buf, size_t size)
{
    assert(!strcmp(path, "/tmp/prefix/dosdevices/z:"));
    if (!mapping) return -1;
    size_t n = strlen(mapping);
    if (n > size) n = size;
    memcpy(buf, mapping, n);
    return n;
}
""" + self.hunk("size_t initial_drive_directory") + r"""
int main(void)
{
    char path[] = "\\??\\unix\\opt\\app";
    char old[sizeof(path)];
    memcpy(old, path, sizeof(old));
    assert(initial_drive_directory(path, 2) == 2);
    assert(initial_drive_directory(path, strlen(path)) == strlen(old));
    mapping = "/mnt";
    assert(initial_drive_directory(path, strlen(path)) == strlen(old) && !strcmp(path, old));
    mapping = "/";
    assert(initial_drive_directory(path, strlen(path)) == strlen(old) - 2);
    assert(!strcmp(path, "\\??\\Z:\\opt\\app"));
    assert(initial_drive_directory(path, strlen(path)) == strlen(old) - 2);
    return 0;
}
"""
        self.run_c(source)

    def test_padded_retry_moves_once_within_limits_and_never_replaces(self):
        source = r"""
#include <stdint.h>
#include <stddef.h>
#include <assert.h>
#define MAP_FAILED ((void *)-1)
#define PROT_NONE 0
static const size_t granularity_mask = 65535;
static const void *user_space_limit = (void *)((uintptr_t)64 << 30);
static void *last_padded_base;
static size_t last_padded_size;
static int busy, calls;
static int is_beyond_limit(const void *p, size_t n, const void *end)
{
    return p >= end || (uintptr_t)end - (uintptr_t)p < n;
}
static void *anon_mmap_tryfixed(void *addr, size_t n, int prot, int extra)
{
    assert(n == last_padded_size && !prot && !extra);
    ++calls;
    return busy ? MAP_FAILED : addr;
}
""" + self.hunk("int padded_reservation") + "\n" + self.hunk("void *retry_padded_reservation") + r"""
int main(void)
{
    const size_t span = (size_t)4 << 30, n = span - 65536;
    assert(!padded_reservation(SIZE_MAX - 65535, 65535));
    assert(!padded_reservation(65536, 65535));
    assert(!padded_reservation(span, 65535));
    last_padded_size = n;
    assert(retry_padded_reservation(n, 65535) == MAP_FAILED);
    last_padded_base = (void *)(span * 16);
    assert(retry_padded_reservation(n, 65535) == MAP_FAILED);
    last_padded_base = (void *)(span * 15);
    assert(retry_padded_reservation(n, 4095) == MAP_FAILED);
    assert(retry_padded_reservation(n - 65536, 65535) == MAP_FAILED);
    assert(!calls);
    assert(retry_padded_reservation(n, 65535) == (void *)(span * 15 + 65536));
    assert(retry_padded_reservation(n, 65535) == MAP_FAILED && calls == 1);
    last_padded_base = (void *)span;
    busy = 1;
    assert(retry_padded_reservation(n, 65535) == MAP_FAILED && calls == 2);
    assert(retry_padded_reservation(n, 65535) == MAP_FAILED && calls == 2);
    return 0;
}
"""
        self.run_c(source)

    def test_windows_arm64_processor_features(self):
        # Test only the instruction decoder and relocation. The host never
        # executes guest instructions or accesses guest memory.
        source = r"""
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#define BOOL int
#define TRUE 1
#define FALSE 0
#define ULONG uint32_t
#define ULONG_PTR uintptr_t
#define INT_PTR intptr_t
#define SIZE_T size_t
typedef struct { uintptr_t regs[31], pc, state; } mock_context;
#define ucontext_t mock_context
#define PSTATE_sig(ctx) ((ctx)->state)
#define PC_sig(ctx) ((ctx)->pc)
#define REGn_sig(n,ctx) ((ctx)->regs[n])
static size_t virtual_uninterrupted_read_memory(const void *pc, void *out, size_t n)
{
    if (!pc) return 0;
    memcpy(out, pc, n);
    return n;
}
""" + self.hunk("BOOL emulate_current_el") + "\n" + self.hunk("BOOL relocate_feature_reads") + r"""
static int relocate(uint32_t *code, size_t n, unsigned int offset)
{
    return relocate_feature_reads(code, n, offset, 0x274, 64);
}
int main(void)
{
    uint32_t op = 0xd5384250;
    mock_context ctx = {.pc = (uintptr_t)&op};
    ctx.regs[16] = 123;
    assert(emulate_current_el(&ctx));
    assert(ctx.regs[16] == 0 && ctx.pc == (uintptr_t)(&op+1));
    ctx.pc = (uintptr_t)&op;
    ctx.state = 0x10;
    assert(!emulate_current_el(&ctx));
    ctx.state = 0;
    op = 0xd5380610;
    assert(!emulate_current_el(&ctx));
    assert(ctx.pc == (uintptr_t)&op);
    ctx.pc = 0;
    assert(!emulate_current_el(&ctx));

    uint32_t pair[2] = {0xd2afffd0, 0x394a5a10};
    const unsigned int slot = 0x3c0;
    assert(!relocate(pair, 4, slot));
    assert(!relocate(pair, 8, slot+1));
    assert(!relocate(pair, 8, 32768));
    pair[1] ^= 1;
    assert(!relocate(pair, 8, slot));
    pair[1] = 0x390a5a10;
    assert(!relocate(pair, 8, slot));
    pair[1] = 0x39400210;
    assert(!relocate(pair, 8, slot));
    pair[1] = 0x394a5a10;
    assert(pair[0] == 0xd2afffd0);
    assert(relocate(pair, 8, slot));
    assert(pair[0] == 0xf941e250 && pair[1] == 0x394a5a10);
    assert(!relocate(pair, 8, slot));
    pair[0] = 0xd2afffd2;
    pair[1] = 0x394a5a52;
    assert(!relocate(pair, 8, slot));
    pair[0] = 0x52afffd0;
    pair[1] = 0x394a5a10;
    assert(relocate(pair, 8, slot));
    assert(pair[0] == 0xf941e250 && pair[1] == 0x394a5a10);
    return 0;
}
"""
        self.run_c(source)

    def test_process_prng_uses_only_complete_guest_reads(self):
        unit = (Path(build.__file__).parent / "wine/processprng.c").read_text()
        # Replace the system boundary, keeping the compiled implementation.
        unit = unit.replace("#include <sys/random.h>", "#include <sys/types.h>")
        unit = unit.replace("__attribute__((ms_abi))", "")
        source = r"""
#include <assert.h>
#include <errno.h>
#include <stddef.h>
#include <sys/types.h>
static int calls, mode;
static ssize_t mock_random(void *output, size_t n, unsigned flags)
{
    unsigned char *bytes = output;
    assert(flags == 0 && n && n <= 256);
    assert(calls < 64);
    if (!calls++) { errno = EINTR; return -1; }
    if (mode == 1) return 0;
    if (mode == 2 && calls > 2) { errno = ENODEV; return -1; }
    if (mode == 3 && calls == 3) { errno = EFAULT; return -1; }
    if (mode == 3 && calls == 4) { errno = EAGAIN; return -1; }
    if (mode == 4) { errno = EFAULT; return -1; }
    if (mode == 5) return n + 1;
    if (n > 27) n = 27;
    for (size_t i = 0; i < n; ++i) bytes[i] = 123;
    return n;
}
#define getrandom mock_random
""" + unit + r"""
int main(void)
{
    unsigned char out[513] = {0};
    assert(ProcessPrng(NULL, 0));
    assert(!ProcessPrng(NULL, 1) && !calls);
    assert(ProcessPrng(out, 512));
    for (size_t i = 0; i < 512; ++i) assert(out[i] == 123);
    assert(!out[512]);
    calls = 0;
    mode = 1;
    assert(!ProcessPrng(out, 8));
    calls = 0;
    mode = 2;
    assert(!ProcessPrng(out, 80));
    assert(calls == 3);
    calls = 0;
    mode = 3;
    for (size_t i = 0; i < sizeof(out); ++i) out[i] = 0;
    assert(ProcessPrng(out, 512));
    for (size_t i = 0; i < 512; ++i) assert(out[i] == 123);
    assert(!out[512]);
    calls = 0;
    mode = 4;
    assert(!ProcessPrng(out, 8) && calls > 2 && calls <= 10);
    calls = 0;
    mode = 5;
    assert(!ProcessPrng(out, 8) && calls == 2);
    return 0;
}
"""
        self.run_c(source)

    def test_section_reader(self):
        # Compile the actual Wine hunk and make its pread short, interrupted or
        # faulty. This also checks guest-width signed offsets on the host.
        source = r"""
#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#define min(a,b) ((a)<(b)?(a):(b))
static unsigned char input[0x320000], output[0x320000];
static off_t file_end, stop;
static int interrupt, fail;
static ssize_t bounded_read(int fd, void *ptr, size_t size, off_t offset)
{
    assert(fd == 5 && offset >= 0 && size <= 1048576);
    if (interrupt) { interrupt = 0; errno = EINTR; return -1; }
    if (fail) { errno = EIO; return -1; }
    if (offset >= stop) return 0;
    if (size > 65536) size = 65536;
    if (size > (size_t)(stop - offset)) size = stop - offset;
    memcpy(ptr, input + offset, size);
    return size;
}
static int mock_stat(int fd, struct stat *st)
{
    assert(fd == 5);
    st->st_size = file_end;
    return 0;
}
#define pread bounded_read
#define fstat mock_stat
""" + self.hunk("int read_view_bytes") + r"""
int main(void)
{
    for (size_t i = 0; i < sizeof(input); i++) input[i] = i % 251 + 1;
    interrupt = 1;
    stop = file_end = sizeof(input);
    assert(read_view_bytes(5, output, 2930688, 0x400, 512));
    assert(!memcmp(input + 0x400, output, 2930688));
    memset(output, 0, sizeof(output));
    assert(read_view_bytes(5, output, 342528, 0x2cbc00, 512));
    assert(!memcmp(input + 0x2cbc00, output, 342528));
    assert(!read_view_bytes(5, output, 1, -1, 512));
    assert(!read_view_bytes(5, output, 32, INT64_MAX - 8, 512));
    fail = 1;
    assert(!read_view_bytes(5, output, 1024, 0, 512));
    fail = 0;
    stop = 519;
    assert(!read_view_bytes(5, output, 1024, 0, 512));
    file_end = stop;
    assert(!read_view_bytes(5, output, 1024, 0, 0));
    assert(!read_view_bytes(5, output, 1025, 0, 512));
    assert(!read_view_bytes(5, output, 505, 519, 512));
    assert(read_view_bytes(5, output, 1024, 0, 512));
    assert(!memcmp(input, output, stop));
    for (int i = stop; i < 1024; i++) assert(output[i] == 0);
    stop = file_end = 1024;
    assert(!read_view_bytes(5, output, 4096, 0, 512));
    assert(read_view_bytes(5, output, 4096, 0, 4096));
    assert(!memcmp(input, output, stop));
    for (int i = stop; i < 4096; i++) assert(output[i] == 0);
    return 0;
}
"""
        self.run_c(source)

    def test_source_identity_checked_before_extract(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "wine8.tar.gz").write_bytes(b"unrelated")
            with patch.object(build, "run") as run, self.assertRaisesRegex(ValueError, "build input"):
                build.prepare(root, root, root)
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
