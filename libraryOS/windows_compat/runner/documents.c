// SPDX-License-Identifier: MIT
// Only paths explicitly supplied to the native launcher reach this adapter.
#include "quickjs.h"
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#define DOCUMENT_LIMIT (64u * 1024 * 1024)

static JSValue read_document(JSContext *ctx, JSValueConst self, int argc,
                             JSValueConst *argv) {
  const char *path = JS_ToCString(ctx, argv[0]);
  if (!path)
    return JS_EXCEPTION;
  int fd = open(path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
  JS_FreeCString(ctx, path);
  if (fd < 0)
    return JS_ThrowInternalError(
        ctx, "cannot open selected document (errno %d)", errno);
  struct stat st;
  JSValue value = JS_UNDEFINED;
  if (fstat(fd, &st) < 0 || !S_ISREG(st.st_mode) || st.st_size < 0 ||
      (uint64_t)st.st_size > DOCUMENT_LIMIT) {
    close(fd);
    return JS_ThrowRangeError(ctx,
                              "select a regular document of at most 64 MiB");
  }
  size_t n = (size_t)st.st_size;
  unsigned char *data = malloc(n ? n : 1);
  if (!data) {
    close(fd);
    return JS_ThrowOutOfMemory(ctx);
  }
  size_t pos = 0;
  while (pos < n) {
    ssize_t r = read(fd, data + pos, n - pos);
    if (r < 0 && errno == EINTR)
      continue;
    if (r <= 0)
      break;
    pos += (size_t)r;
  }
  unsigned char extra;
  ssize_t last;
  do {
    last = read(fd, &extra, 1);
  } while (last < 0 && errno == EINTR);
  struct stat after;
  int stable = !fstat(fd, &after) && st.st_size == after.st_size;
#ifdef __APPLE__
  stable = stable && st.st_mtimespec.tv_sec == after.st_mtimespec.tv_sec &&
           st.st_mtimespec.tv_nsec == after.st_mtimespec.tv_nsec;
#else
  stable = stable && st.st_mtim.tv_sec == after.st_mtim.tv_sec &&
           st.st_mtim.tv_nsec == after.st_mtim.tv_nsec;
#endif
  value = pos == n && last == 0 && stable
              ? JS_NewArrayBufferCopy(ctx, data, n)
              : JS_ThrowInternalError(
                    ctx, "selected document changed during import");
  free(data);
  close(fd);
  return value;
}

static JSValue publish_document(JSContext *ctx, JSValueConst self, int argc,
                                JSValueConst *argv) {
  const char *dest = JS_ToCString(ctx, argv[0]);
  if (!dest)
    return JS_EXCEPTION;
  size_t size = 0;
  const unsigned char *bytes = JS_GetArrayBuffer(ctx, &size, argv[1]);
  if (!bytes || size > DOCUMENT_LIMIT) {
    JS_FreeCString(ctx, dest);
    return JS_ThrowRangeError(ctx, "invalid or oversized document");
  }
  const char *slash = strrchr(dest, '/');
  if (!slash || slash == dest + strlen(dest) - 1) {
    JS_FreeCString(ctx, dest);
    return JS_ThrowTypeError(ctx,
                             "save-copy requires an absolute guest file path");
  }
  char temp[PATH_MAX];
  size_t dirlen = (size_t)(slash - dest);
  const char suffix[] = "/.winrun-save-XXXXXX";
  if (dirlen + sizeof(suffix) > sizeof(temp)) {
    JS_FreeCString(ctx, dest);
    return JS_ThrowRangeError(ctx, "save directory path too long");
  }
  memcpy(temp, dest, dirlen);
  temp[dirlen] = '\0';
  int directory = open(dirlen ? temp : "/", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
  if (directory < 0) {
    int e = errno;
    JS_FreeCString(ctx, dest);
    return JS_ThrowInternalError(ctx, "cannot open save directory (errno %d)", e);
  }
  memcpy(temp + dirlen, suffix, sizeof(suffix));
  int fd = mkstemp(temp);
  if (fd < 0) {
    int e = errno;
    close(directory);
    JS_FreeCString(ctx, dest);
    return JS_ThrowInternalError(ctx, "cannot create working copy (errno %d)",
                                 e);
  }
  int err = 0;
  size_t done = 0;
  while (done < size) {
    ssize_t w = write(fd, bytes + done, size - done);
    if (w < 0 && errno == EINTR)
      continue;
    if (w <= 0) {
      err = w < 0 ? errno : EIO;
      break;
    }
    done += (size_t)w;
  }
  if (!err && fsync(fd) < 0)
    err = errno;
  if (close(fd) < 0 && !err)
    err = errno;
  // The hard link publishes complete bytes and refuses an occupied destination
  // atomically.
  int occupied = 0;
  if (!err && link(temp, dest) < 0) {
    err = errno;
    occupied = err == EEXIST;
  }
  if (unlink(temp) < 0 && (!err || occupied)) {
    err = errno;
    occupied = 0;
  }
  // fsync(fd) persists the bytes under their old temporary name. The link
  // and unlink above become durable when we also commit the parent directory.
  while (fsync(directory) < 0) {
    if (errno == EINTR)
      continue;
    if (!err || occupied) {
      err = errno;
      occupied = 0;
    }
    break;
  }
  if (close(directory) < 0 && !err)
    err = errno;
  JS_FreeCString(ctx, dest);
  if (occupied)
    return JS_FALSE;
  if (err)
    return JS_ThrowInternalError(
        ctx, "could not publish document copy (errno %d)", err);
  return JS_TRUE;
}
void register_documents(JSContext *ctx, JSValue global) {
  JS_SetPropertyStr(
      ctx, global, "readSelectedDocument",
      JS_NewCFunction(ctx, read_document, "readSelectedDocument", 1));
  JS_SetPropertyStr(
      ctx, global, "publishDocumentCopy",
      JS_NewCFunction(ctx, publish_document, "publishDocumentCopy", 2));
}
