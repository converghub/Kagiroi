// An opt-in macOS FIDO HID port for a locally owned QEMU process.
// Compile with IOKit, CoreFoundation and Security. Report bytes remain in memory.
#include "report_policy.h"
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/hid/IOHIDManager.h>
#include <Security/SecRandom.h>
#include <errno.h>
#include <libproc.h>
#include <limits.h>
#include <poll.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/ucred.h>
#include <sys/un.h>
#include <unistd.h>

enum { HELLO = 1, REPORT_IN, REPORT_OUT, WRITE_RESULT, REMOVE };
enum { HEADER = 32, MAX_DESCRIPTOR = 512, HELLO_PREFIX = 14 };

struct relay {
    IOHIDDeviceRef key;
    const char *qemu;
    bool diagnostic, saw_guest_init;
    uint8_t info_channel[4];
    int client;
    uint64_t generation, in_sequence, out_sequence;
    struct report_policy policy;
    bool closed, disconnected, probe, probe_ok;
    uint8_t input[HID_REPORT_BYTES];
};

static void put_le(uint8_t *p, uint64_t n, unsigned bytes) {
    for (unsigned i = 0; i < bytes; ++i) {
        p[i] = (uint8_t)n;
        n >>= 8;
    }
}

static uint64_t get_le(const uint8_t *p, unsigned bytes) {
    uint64_t n = 0;
    while (bytes)
        n = (n << 8) | p[--bytes];
    return n;
}

static bool write_key(void *context, const uint8_t report[HID_REPORT_BYTES]) {
    struct relay *r = context;
    return IOHIDDeviceSetReport(r->key, kIOHIDReportTypeOutput, 0, report, HID_REPORT_BYTES) ==
           kIOReturnSuccess;
}

static bool send_frame(struct relay *r, uint8_t type, uint64_t seq, const void *body, unsigned length) {
    uint8_t frame[HEADER + HELLO_PREFIX + MAX_DESCRIPTOR] = {'K', 'D', 'H', 'F', 1, type, HEADER, 0};
    if (length > sizeof(frame) - HEADER || r->client < 0)
        return false;
    put_le(frame + 8, length, 4);
    put_le(frame + 16, r->generation, 8);
    put_le(frame + 24, seq, 8);
    if (length)
        memcpy(frame + HEADER, body, length);
    size_t sent = 0, total = HEADER + length;
    while (sent < total) {
        ssize_t n = send(r->client, frame + sent, total - sent, 0);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0) {
            r->closed = true;
            break;
        }
        sent += (size_t)n;
    }
    memset_s(frame, sizeof(frame), 0, sizeof(frame));
    return sent == total;
}

static void input(void *context, IOReturn status, void *sender, IOHIDReportType type, uint32_t id,
                  uint8_t *data, CFIndex n) {
    struct relay *r = context;
    (void)sender;
    if (r->closed || status != kIOReturnSuccess || type != kIOHIDReportTypeInput || id ||
        n != HID_REPORT_BYTES || !belongs_to_guest(&r->policy, data))
        return;
    if (r->diagnostic) {
        if (data[4] == 0x86 && data[0] == 255 && data[1] == 255 && data[2] == 255 && data[3] == 255 &&
            data[19] == 2)
            r->saw_guest_init = true;
        if (r->saw_guest_init && !memcmp(data, r->info_channel, 4) && data[4] == 0x90 &&
            ((unsigned)data[5] * 256 + data[6]) >= 1 && data[7] == 0) {
            puts("physical_key_answered_guest_init_and_getinfo");
            fflush(stdout);
        }
    }
    if (r->probe) {
        r->probe_ok = data[4] == 0x86 && data[19] == 2;
        if (r->probe_ok)
            printf("physical_init=verified cbor=%u u2f=%u\n", !!(data[23] & 4), !(data[23] & 8));
    } else if (r->in_sequence == UINT64_MAX) {
        r->closed = true;
    } else {
        if (send_frame(r, REPORT_IN, ++r->in_sequence, data, HID_REPORT_BYTES) &&
            !r->diagnostic && completed_assertion(&r->policy, data)) {
            puts("physical_assertion_success_response_forwarded");
            fflush(stdout);
        }
    }
}

static void removed(void *context, IOReturn status, void *sender) {
    (void)status;
    (void)sender;
    struct relay *r = context;
    r->disconnected = true;
    if (!r->probe && !r->closed)
        send_frame(r, REMOVE, 0, NULL, 0);
    r->closed = true;
}

static int number(IOHIDDeviceRef d, CFStringRef key, int fallback) {
    CFTypeRef value = IOHIDDeviceGetProperty(d, key);
    int n;
    return value && CFGetTypeID(value) == CFNumberGetTypeID() &&
                   CFNumberGetValue(value, kCFNumberIntType, &n)
               ? n
               : fallback;
}

static int parent_number(IOHIDDeviceRef d, CFStringRef key, int fallback) {
    io_service_t service = IOHIDDeviceGetService(d);
    CFTypeRef v =
        service
            ? IORegistryEntrySearchCFProperty(service, kIOServicePlane, key, kCFAllocatorDefault,
                                              kIORegistryIterateParents | kIORegistryIterateRecursively)
            : NULL;
    int n;
    bool ok = v && CFGetTypeID(v) == CFNumberGetTypeID() && CFNumberGetValue(v, kCFNumberIntType, &n);
    if (v)
        CFRelease(v);
    return ok ? n : fallback;
}

static void match_number(CFMutableDictionaryRef m, CFStringRef key, uint32_t value) {
    int64_t n = value;
    CFNumberRef cf = CFNumberCreate(NULL, kCFNumberSInt64Type, &n);
    if (cf) {
        CFDictionarySetValue(m, key, cf);
        CFRelease(cf);
    }
}

static bool unique_key(struct relay *r, uint16_t vid, uint16_t pid, uint32_t location) {
    IOHIDManagerRef manager = IOHIDManagerCreate(NULL, kIOHIDOptionsTypeNone);
    CFMutableDictionaryRef m = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks,
                                                         &kCFTypeDictionaryValueCallBacks);
    if (!manager || !m)
        return false;
    match_number(m, CFSTR(kIOHIDDeviceUsagePageKey), 0xf1d0);
    match_number(m, CFSTR(kIOHIDDeviceUsageKey), 1);
    match_number(m, CFSTR(kIOHIDVendorIDKey), vid);
    match_number(m, CFSTR(kIOHIDProductIDKey), pid);
    if (location)
        match_number(m, CFSTR(kIOHIDLocationIDKey), location);
    IOHIDManagerSetDeviceMatching(manager, m);
    CFSetRef keys = IOHIDManagerCopyDevices(manager);
    if (keys && CFSetGetCount(keys) == 1) {
        IOHIDDeviceRef device;
        CFSetGetValues(keys, (const void **)&device);
        r->key = (IOHIDDeviceRef)CFRetain(device);
    }
    if (keys)
        CFRelease(keys);
    CFRelease(m);
    CFRelease(manager);
    return r->key != NULL;
}

static bool hello(struct relay *r) {
    CFTypeRef descriptor = IOHIDDeviceGetProperty(r->key, CFSTR(kIOHIDReportDescriptorKey));
    if (!descriptor || CFGetTypeID(descriptor) != CFDataGetTypeID())
        return false;
    CFIndex n = CFDataGetLength(descriptor);
    int input_size = number(r->key, CFSTR(kIOHIDMaxInputReportSizeKey), 0);
    int output_size = number(r->key, CFSTR(kIOHIDMaxOutputReportSizeKey), 0);
    if (n <= 0 || n > MAX_DESCRIPTOR || input_size != HID_REPORT_BYTES ||
        output_size != HID_REPORT_BYTES)
        return false;
    uint8_t data[HELLO_PREFIX + MAX_DESCRIPTOR] = {0};
    put_le(data, number(r->key, CFSTR(kIOHIDVendorIDKey), 0), 2);
    put_le(data + 2, number(r->key, CFSTR(kIOHIDProductIDKey), 0), 2);
    int interface = parent_number(r->key, CFSTR("bInterfaceNumber"), -1);
    if (interface < 0 || interface > UINT8_MAX)
        return false;
    data[4] = (uint8_t)interface;
    data[5] = 0; // No physical hub port advertised if not independently available.
    put_le(data + 6, 0xf1d0, 2);
    put_le(data + 8, 1, 2);
    data[10] = input_size;
    data[11] = output_size;
    put_le(data + 12, (uint64_t)n, 2);
    memcpy(data + HELLO_PREFIX, CFDataGetBytePtr(descriptor), (size_t)n);
    return send_frame(r, HELLO, 0, data, (unsigned)n + HELLO_PREFIX);
}

static int open_listener(const char *path) {
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    char parent[sizeof(addr.sun_path)];
    if (!path || path[0] != '/' || strlcpy(parent, path, sizeof(parent)) >= sizeof(parent))
        return -1;
    char *slash = strrchr(parent, '/');
    if (!slash || !slash[1])
        return -1;
    *slash = 0;
    struct stat st;
    if (lstat(parent, &st) || !S_ISDIR(st.st_mode) || st.st_uid != getuid() || (st.st_mode & 077))
        return -1;
    int listener = socket(AF_UNIX, SOCK_STREAM, 0);
    if (listener < 0)
        return -1;
    strlcpy(addr.sun_path, path, sizeof(addr.sun_path));
    addr.sun_len = (uint8_t)(offsetof(struct sockaddr_un, sun_path) + strlen(path) + 1);
    mode_t mask = umask(077);
    int e = bind(listener, (struct sockaddr *)&addr, addr.sun_len);
    umask(mask);
    if (e || listen(listener, 1)) {
        if (!e)
            unlink(path);
        close(listener);
        return -1;
    }
    return listener;
}

static bool valid_header(const struct relay *r, const uint8_t *h) {
    return !memcmp(h, "KDHF", 4) && h[4] == 1 && h[5] == REPORT_OUT && get_le(h + 6, 2) == HEADER &&
           get_le(h + 8, 4) == HID_REPORT_BYTES && !get_le(h + 12, 4) &&
           get_le(h + 16, 8) == r->generation && r->out_sequence < UINT64_MAX &&
           get_le(h + 24, 8) == r->out_sequence + 1;
}

static bool qemu_peer(int fd, const char *expected) {
    pid_t pid = 0;
    socklen_t size = sizeof(pid);
    char actual[PROC_PIDPATHINFO_MAXSIZE] = {0};
    struct stat a, b;
    return expected && expected[0] == '/' &&
           getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &size) == 0 && size == sizeof(pid) &&
           pid > 0 && proc_pidpath(pid, actual, sizeof(actual)) > 0 && stat(actual, &a) == 0 &&
           stat(expected, &b) == 0 && S_ISREG(a.st_mode) && a.st_dev == b.st_dev && a.st_ino == b.st_ino;
}

static bool neutral_report(const uint8_t *r) {
    // Diagnostics can allocate their channel and request authenticatorGetInfo.
    return (r[4] == 0x86 && r[5] == 0 && r[6] == 8) ||
           (r[4] == 0x90 && r[5] == 0 && r[6] == 1 && r[7] == 4);
}

// QEMU can accept the host socket before the guest has posted RX buffers.
// Only the guest's readiness frame authorizes publishing the descriptor.
static bool await_guest(struct relay *r) {
    const uint8_t expected[HEADER] = {'K', 'D', 'H', 'F', 1, 6, HEADER, 0};
    uint8_t message[HEADER];
    size_t used = 0;
    while (used != sizeof(message) && !r->closed) {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.004, true);
        struct pollfd fd = {.fd = r->client, .events = POLLIN};
        int ready = poll(&fd, 1, 100);
        if (!ready || (ready < 0 && errno == EINTR))
            continue;
        if (ready < 0 || (fd.revents & (POLLERR | POLLNVAL)))
            return false;
        ssize_t n = recv(r->client, message + used, sizeof(message) - used, 0);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            return false;
        used += (size_t)n;
    }
    return !r->closed && !memcmp(expected, message, HEADER);
}

static int serve(struct relay *r, const char *socket_path) {
    int listener = open_listener(socket_path);
    if (listener < 0) {
        fputs("private socket unavailable\n", stderr);
        return 1;
    }
    r->client = accept(listener, NULL, NULL);
    close(listener);
    unlink(socket_path);
    if (r->client < 0)
        return 1;
    uid_t uid;
    gid_t gid;
    if (getpeereid(r->client, &uid, &gid) || uid != getuid() ||
        (!r->diagnostic && !qemu_peer(r->client, r->qemu)))
        return 1;
    int yes = 1;
    struct timeval timeout = {.tv_sec = 2};
    if (setsockopt(r->client, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes)) ||
        setsockopt(r->client, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout)) || !await_guest(r) ||
        !hello(r))
        return 1;
    uint8_t frame[HEADER + HID_REPORT_BYTES];
    size_t used = 0;
    while (!r->closed) {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.004, true);
        struct pollfd pfd = {.fd = r->client, .events = POLLIN};
        int ready = poll(&pfd, 1, 1);
        if (ready < 0 && errno == EINTR)
            continue;
        if (!ready)
            continue;
        if (ready < 0 || (pfd.revents & (POLLERR | POLLNVAL)))
            break;
        ssize_t n = recv(r->client, frame + used, sizeof(frame) - used, 0);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            break;
        used += n;
        if (used >= HEADER && !valid_header(r, frame)) {
            r->closed = true;
            break;
        }
        if (used < sizeof(frame))
            continue;
        ++r->out_sequence;
        const uint8_t *payload = frame + HEADER;
        if (r->diagnostic && payload[4] == 0x90 && neutral_report(payload)) {
            memcpy(r->info_channel, payload, sizeof(r->info_channel));
        }
        int32_t result = r->diagnostic && !neutral_report(frame + HEADER)
                             ? -1
                             : deliver_guest_report(&r->policy, frame + HEADER, write_key, r);
        uint8_t answer[4];
        put_le(answer, (uint32_t)result, sizeof(answer));
        send_frame(r, WRITE_RESULT, r->out_sequence, answer, sizeof(answer));
        memset_s(frame, sizeof(frame), 0, sizeof(frame));
        used = 0;
        if (result == -5) {
            send_frame(r, REMOVE, 0, NULL, 0);
            r->closed = true;
        }
    }
    memset_s(frame, sizeof(frame), 0, sizeof(frame));
    return 0;
}

static bool parse_number(const char *s, uint32_t maximum, uint32_t *out) {
    char *end;
    errno = 0;
    unsigned long value = strtoul(s, &end, 0);
    if (errno || !*s || *end || !value || value > maximum)
        return false;
    *out = (uint32_t)value;
    return true;
}

int main(int argc, char **argv) {
    struct relay r = {.client = -1};
    uint32_t vendor, product, location = 0;
    bool probe = argc >= 2 && !strcmp(argv[1], "--probe");
    bool diagnostic = argc >= 2 && !strcmp(argv[1], "--diagnostic-socket");
    bool guest = argc >= 2 && !strcmp(argv[1], "--qemu-socket");
    int base = probe ? 2 : diagnostic ? 3 : 4;
    if ((!probe && !diagnostic && !guest) || (argc != base + 2 && argc != base + 3) ||
        !parse_number(argv[base], UINT16_MAX, &vendor) ||
        !parse_number(argv[base + 1], UINT16_MAX, &product) ||
        (argc == base + 3 && !parse_number(argv[base + 2], UINT32_MAX, &location))) {
        fputs("usage: dawn-fido-host (--probe | --diagnostic-socket PATH | --qemu-socket PATH QEMU) "
              "VENDOR PRODUCT [LOCATION]\n",
              stderr);
        return 2;
    }
    r.probe = probe;
    r.diagnostic = diagnostic;
    r.qemu = guest ? argv[3] : NULL;
    if (!unique_key(&r, vendor, product, location)) {
        fputs("matching FIDO key is not unique\n", stderr);
        return 1;
    }
    int status = 1;
    if (IOHIDDeviceOpen(r.key, kIOHIDOptionsTypeNone) != kIOReturnSuccess) {
        fputs("cannot open selected FIDO interface\n", stderr);
        CFRelease(r.key);
        return 1;
    }
    IOHIDDeviceRegisterInputReportCallback(r.key, r.input, sizeof(r.input), input, &r);
    IOHIDDeviceRegisterRemovalCallback(r.key, removed, &r);
    IOHIDDeviceScheduleWithRunLoop(r.key, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
    if (r.probe) {
        uint8_t init[HID_REPORT_BYTES] = {255, 255, 255, 255, 0x86, 0, 8};
        if (!SecRandomCopyBytes(kSecRandomDefault, 8, init + 7) &&
            deliver_guest_report(&r.policy, init, write_key, &r) == 0) {
            CFAbsoluteTime until = CFAbsoluteTimeGetCurrent() + 5;
            while (!r.closed && !r.probe_ok && CFAbsoluteTimeGetCurrent() < until)
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, true);
            status = r.probe_ok ? 0 : 1;
        }
    } else if (!SecRandomCopyBytes(kSecRandomDefault, sizeof(r.generation), (uint8_t *)&r.generation) &&
               r.generation) {
        status = serve(&r, argv[2]);
    }
    if (r.client >= 0)
        close(r.client);
    IOHIDDeviceUnscheduleFromRunLoop(r.key, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
    IOHIDDeviceClose(r.key, kIOHIDOptionsTypeNone);
    CFRelease(r.key);
    memset_s(&r, sizeof(r), 0, sizeof(r));
    return status;
}
