// SPDX-License-Identifier: MIT
// A software buffer client of DisplayOS' Wayland socket, inside the same user
// namespace as winrun.
#include "quickjs.h"
#include <stdint.h>
#include <string.h>
#ifdef __linux__
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

enum {
  DISPLAY = 1,
  REGISTRY,
  COMPOSITOR,
  SHM,
  SHELL,
  SURFACE,
  XDG_SURFACE,
  TOPLEVEL,
  POOL,
  BUF0,
  BUF1,
  SYNC,
  SEAT,
  POINTER,
  KEYBOARD
};
static struct {
  int fd, width, height, ready, configured, busy[2], pointer, keyboard, buttons;
  uint32_t compositor, shm, shell, seat, buffers[2], next_buffer;
  int buffer_width[2], buffer_height[2];
  int x, y;
  uint32_t *pixels;
  uint8_t rx[65536];
  size_t used;
  JSValue events;
  uint32_t event_count;
  int failed;
} wl = {.fd = -1};

struct message {
  uint32_t words[160];
  size_t size;
};
static void number(struct message *m, uint32_t n) {
  memcpy((char *)m->words + m->size, &n, 4);
  m->size += 4;
}
static void string(struct message *m, const char *s) {
  size_t n = strlen(s) + 1;
  number(m, (uint32_t)n);
  memcpy((char *)m->words + m->size, s, n);
  m->size += (n + 3) & ~(size_t)3;
}
static int send_message(uint32_t id, uint16_t op, struct message *m, int fd) {
  m->words[0] = id;
  m->words[1] = ((uint32_t)m->size << 16) | op;
  struct iovec iov = {m->words, m->size};
  struct msghdr msg = {0};
  msg.msg_iov = &iov;
  msg.msg_iovlen = 1;
  union {
    struct cmsghdr align;
    char buffer[CMSG_SPACE(sizeof(int))];
  } control = {0};
  if (fd >= 0) {
    msg.msg_control = control.buffer;
    msg.msg_controllen = sizeof(control.buffer);
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &fd, sizeof(fd));
  }
  ssize_t n;
  do {
    n = sendmsg(wl.fd, &msg, MSG_NOSIGNAL);
  } while (n < 0 && errno == EINTR);
  if (n <= 0)
    return wl.failed = -1;
  for (size_t offset = (size_t)n; offset < m->size; offset += (size_t)n) {
    do {
      n = send(wl.fd, (char *)m->words + offset, m->size - offset,
               MSG_NOSIGNAL);
    } while (n < 0 && errno == EINTR);
    if (n <= 0)
      return wl.failed = -1;
  }
  return 0;
}
static int request(uint32_t id, uint16_t op, const uint32_t *args, size_t n) {
  struct message m = {.size = 8};
  for (size_t i = 0; i < n; i++)
    number(&m, args[i]);
  return send_message(id, op, &m, -1);
}
#define REQ(id, op, ...)                                                       \
  request(id, op, (uint32_t[]){__VA_ARGS__},                                   \
          sizeof((uint32_t[]){__VA_ARGS__}) / 4)
static int bind_global(uint32_t global, const char *iface, uint32_t id) {
  struct message m = {.size = 8};
  number(&m, global);
  string(&m, iface);
  number(&m, 1);
  number(&m, id);
  return send_message(REGISTRY, 0, &m, -1);
}
static void event(JSContext *ctx, const char *kind, const char *action,
                  int button, int code) {
  if (wl.event_count >= 512) {
    wl.failed = -1;
    return;
  }
  JSValue e = JS_NewObject(ctx);
  JS_SetPropertyStr(ctx, e, "kind", JS_NewString(ctx, kind));
  JS_SetPropertyStr(ctx, e, "event", JS_NewString(ctx, action));
  JS_SetPropertyStr(ctx, e, "x", JS_NewInt32(ctx, wl.x));
  JS_SetPropertyStr(ctx, e, "y", JS_NewInt32(ctx, wl.y));
  JS_SetPropertyStr(ctx, e, "button", JS_NewInt32(ctx, button));
  JS_SetPropertyStr(ctx, e, "buttons", JS_NewUint32(ctx, (uint32_t)wl.buttons));
  JS_SetPropertyStr(ctx, e, "scan", JS_NewInt32(ctx, code));
  JS_SetPropertyUint32(ctx, wl.events, wl.event_count++, e);
}
static void dispatch(JSContext *ctx, uint32_t id, unsigned op,
                     const uint32_t *a, size_t n) {
  if (id == DISPLAY && op == 0) {
    wl.failed = -1;
    return;
  }
  if (id == REGISTRY && op == 0 && n >= 12) {
    unsigned len = a[1];
    const char *name = (const char *)&a[2];
    if (!len || len > n - 12 || name[len - 1] != 0) {
      wl.failed = -1;
      return;
    }
    if (!strcmp(name, "wl_compositor"))
      wl.compositor = a[0];
    else if (!strcmp(name, "wl_shm"))
      wl.shm = a[0];
    else if (!strcmp(name, "xdg_wm_base"))
      wl.shell = a[0];
    else if (!strcmp(name, "wl_seat"))
      wl.seat = a[0];
  } else if (id == SYNC && op == 0)
    wl.ready = 1;
  else if (id == SHELL && op == 0 && n >= 4)
    REQ(SHELL, 3, a[0]);
  else if (id == XDG_SURFACE && op == 0 && n >= 4) {
    REQ(XDG_SURFACE, 4, a[0]);
    if (wl.configured)
      event(ctx, "configure", "acknowledged", 0, 0);
    wl.configured = 1;
  } else if (id == TOPLEVEL && op == 1)
    event(ctx, "close", "close", 0, 0);
  else if (op == 0 && (id == wl.buffers[0] || id == wl.buffers[1]))
    wl.busy[id == wl.buffers[0] ? 0 : 1] = 0;
  else if (id == SEAT && op == 0 && n >= 4) {
    if ((a[0] & 1) && !wl.pointer) {
      REQ(SEAT, 0, POINTER);
      wl.pointer = 1;
    }
    if ((a[0] & 2) && !wl.keyboard) {
      REQ(SEAT, 1, KEYBOARD);
      wl.keyboard = 1;
    }
  } else if (id == POINTER && ((op == 0 && n >= 16) || (op == 2 && n >= 12))) {
    unsigned at = op == 0 ? 2 : 1;
    wl.x = (int32_t)a[at] / 256;
    wl.y = (int32_t)a[at + 1] / 256;
    event(ctx, "mouse", "move", 0, 0);
  } else if (id == POINTER && op == 3 && n >= 16 && a[2] >= 0x110 &&
             a[2] <= 0x112) {
    int b = (int)(a[2] - 0x110), mask = 1 << b;
    if (a[3])
      wl.buttons |= mask;
    else
      wl.buttons &= ~mask;
    event(ctx, "mouse", a[3] ? "down" : "up", b == 1 ? 2 : b == 2 ? 1 : 0, 0);
  } else if (id == KEYBOARD && op == 1 && n >= 12 && a[1] == SURFACE)
    event(ctx, "focus", "enter", 0, 0);
  else if (id == KEYBOARD && op == 2 && n >= 8 && a[1] == SURFACE)
    event(ctx, "focus", "leave", 0, 0);
  else if (id == KEYBOARD && op == 3 && n >= 16)
    event(ctx, "key", a[3] ? "down" : "up", 0, (int)a[2]);
}
static int receive(JSContext *ctx, int timeout) {
  struct pollfd p = {wl.fd, POLLIN, 0};
  int r;
  do {
    r = poll(&p, 1, timeout);
  } while (r < 0 && errno == EINTR);
  if (r == 0)
    return 0;
  if (r < 0 || p.revents & (POLLERR | POLLNVAL))
    return -1;
  ssize_t got = recv(wl.fd, wl.rx + wl.used, sizeof(wl.rx) - wl.used, 0);
  if (got <= 0)
    return -1;
  wl.used += (size_t)got;
  size_t pos = 0;
  while (wl.used - pos >= 8) {
    uint32_t h[2];
    memcpy(h, wl.rx + pos, 8);
    size_t len = h[1] >> 16;
    if (len < 8 || len % 4)
      return -1;
    if (len > wl.used - pos)
      break;
    // Copy to aligned storage; Wayland messages contain native-endian 32-bit
    // words.
    uint32_t a[16384];
    memcpy(a, wl.rx + pos + 8, len - 8);
    dispatch(ctx, h[0], h[1] & 65535, a, len - 8);
    pos += len;
  }
  memmove(wl.rx, wl.rx + pos, wl.used - pos);
  wl.used -= pos;
  return wl.failed ? -1 : 1;
}
static int wait_flag(JSContext *ctx, int *flag) {
  for (int i = 0; i < 100 && !*flag; i++)
    if (receive(ctx, 100) < 0)
      return -1;
  return *flag ? 0 : -1;
}
// An installed application enters a private name table before loading any
// application code. Carry only the connected desktop endpoint across that
// transition. A later lookup must never search outside the current table.
static int startup_display = -1;

static int connect_display(void) {
  struct sockaddr_un sa = {.sun_family = AF_UNIX};
  strcpy(sa.sun_path, "/run/user/0/wayland-0");
  int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
  if (fd >= 0 && connect(fd, (struct sockaddr *)&sa, sizeof(sa)) < 0) {
    int error = errno;
    close(fd);
    errno = error;
    return -1;
  }
  return fd;
}

int prepare_package_display(void) {
  startup_display = connect_display();
  return startup_display;
}

static JSValue open_screen(JSContext *ctx, JSValueConst self, int argc,
                           JSValueConst *argv) {
  if (wl.fd >= 0)
    return JS_ThrowInternalError(ctx, "display already connected");
  const char *title = argc ? JS_ToCString(ctx, argv[0]) : NULL;
  if (!title)
    return JS_EXCEPTION;
  int w = 960, h = 672;
  wl.fd = startup_display >= 0 ? startup_display : connect_display();
  startup_display = -1;
  if (wl.fd < 0)
    goto failed;
  wl.events = JS_NewArray(ctx);
  if (REQ(DISPLAY, 1, REGISTRY) || REQ(DISPLAY, 0, SYNC) ||
      wait_flag(ctx, &wl.ready))
    goto failed;
  if (!wl.compositor || !wl.shm || !wl.shell)
    goto failed;
  if (bind_global(wl.compositor, "wl_compositor", COMPOSITOR) ||
      bind_global(wl.shm, "wl_shm", SHM) ||
      bind_global(wl.shell, "xdg_wm_base", SHELL) ||
      (wl.seat && bind_global(wl.seat, "wl_seat", SEAT)))
    goto failed;
  if (REQ(COMPOSITOR, 0, SURFACE) || REQ(SHELL, 2, XDG_SURFACE, SURFACE) ||
      REQ(XDG_SURFACE, 1, TOPLEVEL))
    goto failed;
  struct message t = {.size = 8};
  char bounded[241];
  snprintf(bounded, sizeof(bounded), "%s", title);
  string(&t, bounded);
  if (send_message(TOPLEVEL, 2, &t, -1))
    goto failed;
  struct message app = {.size = 8};
  string(&app, "org.kagiroi.winrun");
  if (send_message(TOPLEVEL, 3, &app, -1) || request(SURFACE, 6, NULL, 0) ||
      wait_flag(ctx, &wl.configured))
    goto failed;
  size_t frame = (size_t)w * h * 4;
  int fd = memfd_create("winrun-surface", MFD_CLOEXEC);
  if (fd < 0)
    goto failed;
  if (ftruncate(fd, (off_t)(2 * frame)) < 0) {
    close(fd);
    goto failed;
  }
  wl.pixels = mmap(NULL, 2 * frame, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  struct message pool = {.size = 8};
  number(&pool, POOL);
  number(&pool, (uint32_t)(2 * frame));
  int bad = wl.pixels == MAP_FAILED || send_message(SHM, 0, &pool, fd);
  close(fd);
  if (bad)
    goto failed;
  wl.next_buffer = 0x100;
  wl.width = w;
  wl.height = h;
  JS_FreeCString(ctx, title);
  return JS_UNDEFINED;
failed:
  if (wl.fd >= 0) {
    int error = errno;
    close(wl.fd);
    JS_FreeValue(ctx, wl.events);
    wl.fd = -1;
    errno = error;
  }
  JS_FreeCString(ctx, title);
  return JS_ThrowInternalError(
      ctx, "DisplayOS Wayland surface initialization failed (errno %d)", errno);
}
static JSValue frame(JSContext *ctx, JSValueConst self, int argc,
                     JSValueConst *argv) {
  size_t len;
  uint8_t *data = argc ? JS_GetArrayBuffer(ctx, &len, argv[0]) : NULL;
  int32_t width = 0, height = 0;
  if (!data || argc < 3 || JS_ToInt32(ctx, &width, argv[1]) ||
      JS_ToInt32(ctx, &height, argv[2]) || width < 1 || height < 1 ||
      width > wl.width || height > wl.height ||
      len != (size_t)width * height * 4)
    return JS_ThrowRangeError(ctx, "invalid frame");
  int slot = !wl.busy[0] ? 0 : !wl.busy[1] ? 1 : -1;
  if (slot < 0)
    return JS_FALSE;
  size_t offset = (size_t)slot * wl.width * wl.height * 4;
  if (wl.buffer_width[slot] != width || wl.buffer_height[slot] != height) {
    if (wl.buffers[slot] && request(wl.buffers[slot], 0, NULL, 0))
      return JS_ThrowInternalError(ctx, "could not retire display buffer");
    if (wl.next_buffer >= 0xff000000)
      return JS_ThrowRangeError(ctx, "display object identifiers exhausted");
    wl.buffers[slot] = wl.next_buffer++;
    if (REQ(POOL, 0, wl.buffers[slot], (uint32_t)offset, width, height,
            width * 4, 1))
      return JS_ThrowInternalError(ctx, "could not size display buffer");
    wl.buffer_width[slot] = width;
    wl.buffer_height[slot] = height;
  }
  memcpy((uint8_t *)wl.pixels + offset, data, len);
  if (REQ(XDG_SURFACE, 3, 0, 0, width, height) ||
      REQ(SURFACE, 1, wl.buffers[slot], 0, 0) ||
      REQ(SURFACE, 2, 0, 0, width, height) || request(SURFACE, 6, NULL, 0))
    return JS_ThrowInternalError(ctx, "Wayland surface commit failed");
  wl.busy[slot] = 1;
  return JS_TRUE;
}
static JSValue poll_input(JSContext *ctx, JSValueConst self, int argc,
                          JSValueConst *argv) {
  if (wl.fd < 0)
    return JS_NewArray(ctx);
  if (receive(ctx, 0) < 0)
    return JS_ThrowInternalError(ctx, "Wayland connection closed");
  JSValue result = wl.events;
  wl.events = JS_NewArray(ctx);
  wl.event_count = 0;
  return result;
}
static JSValue recommit(JSContext *ctx, JSValueConst self, int argc,
                        JSValueConst *argv) {
  // A configure can overtake the first buffer. Commit the current buffer after
  // acknowledging the new serial even when the application has no new pixels.
  if ((wl.buffers[0] || wl.buffers[1]) && request(SURFACE, 6, NULL, 0))
    return JS_ThrowInternalError(ctx, "could not commit configured surface");
  return JS_UNDEFINED;
}
static JSValue close_screen(JSContext *ctx, JSValueConst self, int argc,
                            JSValueConst *argv) {
  if (wl.fd >= 0) {
    request(TOPLEVEL, 0, NULL, 0);
    request(XDG_SURFACE, 0, NULL, 0);
    request(SURFACE, 0, NULL, 0);
    close(wl.fd);
    munmap(wl.pixels, (size_t)2 * wl.width * wl.height * 4);
    JS_FreeValue(ctx, wl.events);
    memset(&wl, 0, sizeof(wl));
    wl.fd = -1;
  }
  return JS_UNDEFINED;
}
static JSValue set_title(JSContext *ctx, JSValueConst self, int argc,
                         JSValueConst *argv) {
  const char *title = JS_ToCString(ctx, argv[0]);
  if (!title)
    return JS_EXCEPTION;
  char bounded[241];
  snprintf(bounded, sizeof(bounded), "%s", title);
  size_t n = strlen(bounded);
  while (n && ((unsigned char)title[n] & 0xc0) == 0x80)
    bounded[--n] = 0;
  JS_FreeCString(ctx, title);
  struct message message = {.size = 8};
  string(&message, bounded);
  if (send_message(TOPLEVEL, 2, &message, -1))
    return JS_ThrowInternalError(ctx, "could not update window title");
  return JS_UNDEFINED;
}
static JSValue minimize(JSContext *ctx, JSValueConst self, int argc,
                        JSValueConst *argv) {
  if (request(TOPLEVEL, 13, NULL, 0))
    return JS_ThrowInternalError(ctx, "could not minimize window");
  return JS_UNDEFINED;
}
void register_screen(JSContext *ctx, JSValue global) {
  JS_SetPropertyStr(ctx, global, "openSurface",
                    JS_NewCFunction(ctx, open_screen, "openSurface", 1));
  JS_SetPropertyStr(ctx, global, "recommitSurface",
                    JS_NewCFunction(ctx, recommit, "recommitSurface", 0));
  JS_SetPropertyStr(ctx, global, "closeSurface",
                    JS_NewCFunction(ctx, close_screen, "closeSurface", 0));
  JS_SetPropertyStr(ctx, global, "submitSurface",
                    JS_NewCFunction(ctx, frame, "submitSurface", 3));
  JS_SetPropertyStr(ctx, global, "setSurfaceTitle",
                    JS_NewCFunction(ctx, set_title, "setSurfaceTitle", 1));
  JS_SetPropertyStr(ctx, global, "minimizeSurface",
                    JS_NewCFunction(ctx, minimize, "minimizeSurface", 0));
  JS_SetPropertyStr(ctx, global, "readSurfaceEvents",
                    JS_NewCFunction(ctx, poll_input, "readSurfaceEvents", 0));
}
#else
void register_screen(JSContext *ctx, JSValue global) {
  (void)ctx;
  (void)global;
}
#endif
