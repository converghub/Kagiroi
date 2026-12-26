// SPDX-License-Identifier: MIT
// The only JavaScript entry is the trusted module installed beside this binary.
#include "quickjs-libc.h"
#include "quickjs.h"
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __linux__
#include <errno.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <unistd.h>
#endif
#include <time.h>

static JSValue pointer_cookie(JSContext *ctx, JSValueConst self, int argc,
                              JSValueConst *argv) {
  uint32_t seed;
#ifdef __linux__
  size_t used = 0;
  while (used < sizeof(seed)) {
    ssize_t n = getrandom((uint8_t *)&seed + used, sizeof(seed) - used, 0);
    if (n < 0 && errno == EINTR)
      continue;
    if (n <= 0)
      return JS_ThrowInternalError(ctx, "guest getrandom failed");
    used += (size_t)n;
  }
#else
  arc4random_buf(&seed, sizeof(seed));
#endif
  return JS_NewUint32(ctx, seed | 1u);
}

// SHA-256 of the same immutable byte buffer supplied to the interpreter.
static const uint32_t keys[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
    0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
};
static uint32_t rotr(uint32_t x, unsigned n) {
  return (x >> n) | (x << (32 - n));
}
static void sha_block(uint32_t h[8], const uint8_t *b) {
  uint32_t w[64];
  for (unsigned i = 0; i < 16; i++)
    w[i] = ((uint32_t)b[i * 4] << 24) | ((uint32_t)b[i * 4 + 1] << 16) |
           ((uint32_t)b[i * 4 + 2] << 8) | b[i * 4 + 3];
  for (unsigned i = 16; i < 64; i++) {
    uint32_t x = w[i - 15], y = w[i - 2];
    w[i] = w[i - 16] + (rotr(x, 7) ^ rotr(x, 18) ^ (x >> 3)) + w[i - 7] +
           (rotr(y, 17) ^ rotr(y, 19) ^ (y >> 10));
  }
  uint32_t a = h[0], bb = h[1], c = h[2], d = h[3], e = h[4], f = h[5],
           g = h[6], hh = h[7];
  for (unsigned i = 0; i < 64; i++) {
    uint32_t t1 = hh + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) +
                  ((e & f) ^ (~e & g)) + keys[i] + w[i];
    uint32_t t2 = (rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) +
                  ((a & bb) ^ (a & c) ^ (bb & c));
    hh = g;
    g = f;
    f = e;
    e = d + t1;
    d = c;
    c = bb;
    bb = a;
    a = t1 + t2;
  }
  h[0] += a;
  h[1] += bb;
  h[2] += c;
  h[3] += d;
  h[4] += e;
  h[5] += f;
  h[6] += g;
  h[7] += hh;
}
static JSValue sha256(JSContext *ctx, JSValueConst self, int argc,
                      JSValueConst *argv) {
  size_t size;
  uint8_t *bytes = argc ? JS_GetArrayBuffer(ctx, &size, argv[0]) : NULL;
  if (!bytes)
    return JS_EXCEPTION;
  uint32_t h[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                   0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
  size_t i = 0;
  for (; size - i >= 64; i += 64)
    sha_block(h, bytes + i);
  uint8_t tail[128] = {0};
  size_t rest = size - i, end = rest < 56 ? 64 : 128;
  memcpy(tail, bytes + i, rest);
  tail[rest] = 0x80;
  uint64_t bits = (uint64_t)size * 8;
  for (unsigned j = 0; j < 8; j++)
    tail[end - 1 - j] = (uint8_t)(bits >> (j * 8));
  sha_block(h, tail);
  if (end == 128)
    sha_block(h, tail + 64);
  char hex[65];
  for (unsigned j = 0; j < 8; j++)
    snprintf(hex + j * 8, 9, "%08x", h[j]);
  return JS_NewStringLen(ctx, hex, 64);
}

static JSValue encode_utf8(JSContext *ctx, JSValueConst self, int argc,
                           JSValueConst *argv) {
  size_t len;
  const char *str = JS_ToCStringLen(ctx, &len, argv[0]);
  if (!str)
    return JS_EXCEPTION;
  JSValue result = JS_NewArrayBufferCopy(ctx, (const uint8_t *)str, len);
  JS_FreeCString(ctx, str);
  return result;
}

static JSValue decode_utf8(JSContext *ctx, JSValueConst self, int argc,
                           JSValueConst *argv) {
  size_t len;
  uint8_t *buf = JS_GetArrayBuffer(ctx, &len, argv[0]);
  if (!buf)
    return JS_EXCEPTION;
  return JS_NewStringLen(ctx, (const char *)buf, len);
}

static JSValue clone(JSContext *ctx, JSValueConst self, int argc,
                     JSValueConst *argv) {
  size_t len;
  uint8_t *data = JS_WriteObject(ctx, &len, argv[0], JS_WRITE_OBJ_REFERENCE);
  if (!data)
    return JS_EXCEPTION;
  JSValue copy = JS_ReadObject(ctx, data, len, JS_READ_OBJ_REFERENCE);
  js_free(ctx, data);
  return copy;
}

void register_fonts(JSContext *, JSValue, const char *);
void register_screen(JSContext *, JSValue);
void register_documents(JSContext *, JSValue);
int register_x86(JSContext *, JSValue);

#if defined(__linux__) && !defined(WINRUN_HOST_DIAGNOSTIC)
int prepare_package_display(void);

// Check the image's fixed catalog before opening DisplayOS or consuming
// this process's workspace nomination. No path comes from an untrusted name.
static int installed_windows_package(const char *name) {
  static const char allowed[] = "abcdefghijklmnopqrstuvwxyz0123456789+._-";
  size_t len = strlen(name);
  if (!len || len > 64 || strspn(name, allowed) != len || strchr("+._-", name[0]))
    return 0;
  FILE *catalog = fopen("/usr/share/kagiroi/pkg/catalog.tsv", "r");
  if (!catalog)
    return 0;
  int found = 0;
  char row[256];
  while (fgets(row, sizeof(row), catalog)) {
    if (!strchr(row, '\n') && !feof(catalog))
      break;
    row[strcspn(row, "\r\n")] = 0;
    if (strncmp(row, name, len) || row[len] != '\t')
      continue;
    const char *runtime = strchr(row + len + 1, '\t');
    found = runtime && strcmp(runtime + 1, "win32") == 0;
    break;
  }
  fclose(catalog);
  return found;
}

static int attach_package_workspace(void) {
  const struct timespec delay = {0, 20000000};
  for (int i = 0; i < 750; ++i) {
    if (syscall(654, 1, 0, 0, 0, 0, 0) >= 0) {
      struct stat temp, home;
      if (chdir("/tmp") == 0 && stat("/tmp", &temp) == 0 &&
          stat("/home", &home) == 0 && temp.st_dev == home.st_dev)
        return 0;
      errno = ENODEV;
      break;
    }
    // A fast ELF can reach ATTACH_SELF while the terminal still holds the
    // preceding child's nomination. Only the Kernel can attach this PID.
    if (errno != EAGAIN && errno != EPERM)
      break;
    nanosleep(&delay, NULL);
  }
  perror("winrun package workspace");
  return -1;
}
#endif

// QuickJS os.now uses the same monotonic clock on Linux and macOS.
static double monotonic_ms(void) {
  struct timespec now;
  if (clock_gettime(CLOCK_MONOTONIC, &now) != 0)
    return -1;
  return now.tv_sec * 1000.0 + now.tv_nsec / 1000000.0;
}

int main(int argc, char **argv) {
  const double started = monotonic_ms();
  char dir[PATH_MAX];
#if defined(__linux__) && !defined(WINRUN_HOST_DIAGNOSTIC)
  if (argc >= 2 && !strcmp(argv[1], "--installed")) {
    if (argc < 3 || !installed_windows_package(argv[2])) {
      fputs("winrun: unknown installed package\n", stderr);
      return 1;
    }
    int display = prepare_package_display();
    if (display < 0) {
      perror("winrun display");
      return 1;
    }
    if (attach_package_workspace() < 0) {
      close(display);
      return 1;
    }
  }
#endif
#if defined(__APPLE__) || defined(WINRUN_HOST_DIAGNOSTIC)
  if (!realpath(argv[0], dir)) {
    perror("winrun engine");
    return 1;
  }
  char *slash = strrchr(dir, '/');
  if (!slash)
    return 1;
  *slash = '\0';
#else
  strcpy(dir, "/opt/kagiroi/windows");
#endif
  char driver[PATH_MAX];
  if (snprintf(driver, sizeof(driver), "%s/driver.js", dir) >=
      (int)sizeof(driver))
    return 1;
  const double prepared = monotonic_ms();
  JSRuntime *rt = JS_NewRuntime();
  if (!rt)
    return 1;
  JS_SetMemoryLimit(rt, 384u * 1024 * 1024);
  JS_SetMaxStackSize(rt, 2 * 1024 * 1024);
  js_std_init_handlers(rt);
  JSContext *ctx = JS_NewContext(rt);
  if (!ctx)
    return 1;
  JS_SetModuleLoaderFunc2(rt, NULL, js_module_loader,
                          js_module_check_attributes, NULL);
  js_init_module_std(ctx, "std");
  js_init_module_os(ctx, "os");
  js_std_add_helpers(ctx, argc, argv);
  JSValue global = JS_GetGlobalObject(ctx);
  if (started >= 0 && prepared >= started) {
    JS_SetPropertyStr(ctx, global, "runnerStartMs", JS_NewFloat64(ctx, started));
    JS_SetPropertyStr(ctx, global, "runnerPreparedMs", JS_NewFloat64(ctx, prepared));
  }
  JS_SetPropertyStr(
      ctx, global, "windowsPointerCookie",
      JS_NewCFunction(ctx, pointer_cookie, "windowsPointerCookie", 0));
  JS_SetPropertyStr(ctx, global, "packageRoot", JS_NewString(ctx, dir));
  JS_SetPropertyStr(ctx, global, "encodeUtf8",
                    JS_NewCFunction(ctx, encode_utf8, "encodeUtf8", 1));
  JS_SetPropertyStr(ctx, global, "decodeUtf8",
                    JS_NewCFunction(ctx, decode_utf8, "decodeUtf8", 1));
  JS_SetPropertyStr(ctx, global, "structuredClone",
                    JS_NewCFunction(ctx, clone, "structuredClone", 1));
  JS_SetPropertyStr(ctx, global, "imageSha256",
                    JS_NewCFunction(ctx, sha256, "imageSha256", 1));
  register_fonts(ctx, global, dir);
  register_screen(ctx, global);
  register_documents(ctx, global);
  if (register_x86(ctx, global) < 0) {
    JS_FreeValue(ctx, global);
    js_std_free_handlers(rt);
    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);
    return 1;
  }
  JS_FreeValue(ctx, global);
  size_t len;
  uint8_t *buf = js_load_file(ctx, &len, driver);
  int code = 1;
  if (buf) {
    JSValue val =
        JS_Eval(ctx, (const char *)buf, len, driver, JS_EVAL_TYPE_MODULE);
    js_free(ctx, buf);
    val = js_std_await(ctx, val);
    if (JS_IsException(val))
      js_std_dump_error(ctx);
    else
      code = 0;
    JS_FreeValue(ctx, val);
  } else {
    perror("winrun driver");
  }
  js_std_free_handlers(rt);
  JS_FreeContext(ctx);
  JS_FreeRuntime(rt);
  return code;
}
