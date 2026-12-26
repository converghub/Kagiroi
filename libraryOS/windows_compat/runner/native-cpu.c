// SPDX-License-Identifier: MIT
// Native execution of common i386 user instructions. Page faults, cross-page
// accesses and other opcodes return at the *start* of the uncommitted
// instruction.
#include "quickjs.h"
#include <limits.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum { PF_R = 1, PF_W = 2, PF_X = 4, PAGE_BYTES = 4096, CACHE_SIZE = 2048 };
enum { EAX, ECX, EDX, EBX, ESP, EBP, ESI, EDI, IP, FLAGS, FS, GS, TRACE };
enum { CF = 1, PF = 4, AF = 16, ZF = 64, SF = 128, OF = 2048 };
typedef struct {
  uint32_t id;
  unsigned rights;
  uint8_t *data;
  JSValue owner;
} GuestPage;
typedef struct {
  GuestPage pages[CACHE_SIZE];
  uint8_t *xmm[8];
  JSValue vectors[8];
} NativeCpu;
typedef struct {
  NativeCpu *cpu;
  JSContext *js;
  JSValueConst get_page;
  uint32_t *r;
  unsigned failure;
} Machine;
typedef struct {
  unsigned number, reg;
  bool register_only;
  uint32_t address;
} Operand;

static JSClassID cpu_class;
static void clear_page(JSRuntime *rt, GuestPage *page) {
  if (page->data)
    JS_FreeValueRT(rt, page->owner);
  page->data = NULL;
}
static void mark_cpu(JSRuntime *rt, JSValueConst value, JS_MarkFunc *mark) {
  NativeCpu *cpu = JS_GetOpaque(value, cpu_class);
  if (!cpu)
    return;
  for (size_t i = 0; i < CACHE_SIZE; i++)
    if (cpu->pages[i].data)
      JS_MarkValue(rt, cpu->pages[i].owner, mark);
  for (unsigned i = 0; i < 8; i++)
    if (cpu->xmm[i])
      JS_MarkValue(rt, cpu->vectors[i], mark);
}
static void free_cpu(JSRuntime *rt, JSValue value) {
  NativeCpu *cpu = JS_GetOpaque(value, cpu_class);
  if (!cpu)
    return;
  for (size_t i = 0; i < CACHE_SIZE; i++)
    clear_page(rt, &cpu->pages[i]);
  for (unsigned i = 0; i < 8; i++)
    if (cpu->xmm[i])
      JS_FreeValueRT(rt, cpu->vectors[i]);
  free(cpu);
}
static JSValue new_cpu(JSContext *ctx, JSValueConst self, int argc,
                       JSValueConst *argv) {
  JSValue handle = JS_NewObjectClass(ctx, cpu_class);
  if (JS_IsException(handle))
    return handle;
  NativeCpu *cpu = calloc(1, sizeof(*cpu));
  if (!cpu) {
    JS_FreeValue(ctx, handle);
    return JS_ThrowOutOfMemory(ctx);
  }
  JS_SetOpaque(handle, cpu);
  for (unsigned i = 0; i < 8; i++) {
    JSValue buf = JS_GetPropertyUint32(ctx, argv[0], i);
    size_t len = 0;
    uint8_t *data = JS_GetArrayBuffer(ctx, &len, buf);
    if (!data || len != 16) {
      JS_FreeValue(ctx, buf);
      JS_FreeValue(ctx, handle);
      return JS_ThrowTypeError(ctx, "invalid XMM register");
    }
    cpu->vectors[i] = buf;
    cpu->xmm[i] = data;
  }
  return handle;
}
// Image, heap and stack often share low page bits. Small permission
// changes must use the very same slot function as the hot lookup.
static inline GuestPage *page_slot(NativeCpu *cpu, uint32_t id) {
  return &cpu->pages[(id ^ (id >> 11)) & (CACHE_SIZE - 1)];
}

static JSValue invalidate(JSContext *ctx, JSValueConst self, int argc,
                          JSValueConst *argv) {
  NativeCpu *cpu = JS_GetOpaque2(ctx, argv[0], cpu_class);
  uint32_t start;
  int64_t length;
  if (!cpu || JS_ToUint32(ctx, &start, argv[1]) ||
      JS_ToInt64(ctx, &length, argv[2]))
    return JS_EXCEPTION;
  if (length < 0 || (uint64_t)length > (UINT64_C(1) << 32) - start)
    return JS_UNDEFINED;
  const uint32_t first = start >> 12,
                 end = ((uint64_t)start + length + PAGE_BYTES - 1) >> 12;
  JSRuntime *rt = JS_GetRuntime(ctx);
  if (end - first < CACHE_SIZE) {
    for (uint32_t id = first; id < end; id++) {
      GuestPage *page = page_slot(cpu, id);
      if (page->data && page->id == id)
        clear_page(rt, page);
    }
  } else {
    for (size_t i = 0; i < CACHE_SIZE; i++) {
      GuestPage *page = &cpu->pages[i];
      if (page->data && page->id >= first && page->id < end)
        clear_page(rt, page);
    }
  }
  return JS_UNDEFINED;
}
static GuestPage *load_page(Machine *m, uint32_t id, GuestPage *p) {
  JSContext *ctx = m->js;
  JSValue key = JS_NewUint32(ctx, id);
  JSValue page = JS_Call(ctx, m->get_page, JS_UNDEFINED, 1, &key);
  JS_FreeValue(ctx, key);
  if (JS_IsException(page)) {
    m->failure = 1;
    return NULL;
  }
  if (JS_IsUndefined(page))
    return NULL;
  JSValue bytes = JS_GetPropertyStr(ctx, page, "bytes");
  JSValue perm = JS_GetPropertyStr(ctx, page, "perm");
  size_t offset = 0, length = 0, backing = 0;
  JSValue owner = JS_GetTypedArrayBuffer(ctx, bytes, &offset, &length, NULL);
  const char *rights = JS_ToCString(ctx, perm);
  uint8_t *data =
      JS_IsException(owner) ? NULL : JS_GetArrayBuffer(ctx, &backing, owner);
  bool valid = data && rights && length == PAGE_BYTES && offset <= backing &&
               length <= backing - offset;
  if (valid) {
    clear_page(JS_GetRuntime(ctx), p);
    p->data = data + offset;
    p->id = id;
    p->rights = (strchr(rights, 'r') ? PF_R : 0) |
                (strchr(rights, 'w') ? PF_W : 0) |
                (strchr(rights, 'x') ? PF_X : 0);
    p->owner = owner;
  } else {
    JS_FreeValue(ctx, owner);
    if (!JS_HasException(ctx))
      JS_ThrowInternalError(ctx, "invalid Win32 process page");
    m->failure = 1;
  }
  JS_FreeCString(ctx, rights);
  JS_FreeValue(ctx, perm);
  JS_FreeValue(ctx, bytes);
  JS_FreeValue(ctx, page);
  return valid ? p : NULL;
}
static inline GuestPage *lookup(Machine *m, uint32_t id) {
  GuestPage *p = page_slot(m->cpu, id);
  return p->data && p->id == id ? p : load_page(m, id, p);
}
static inline uint8_t *access_bytes(Machine *m, uint32_t address,
                                    unsigned bytes, unsigned rights) {
  const unsigned offset = address & (PAGE_BYTES - 1);
  if (bytes > PAGE_BYTES - offset)
    return NULL;
  GuestPage *p = lookup(m, address >> 12);
  return p && (p->rights & rights) == rights ? p->data + offset : NULL;
}
static inline uint32_t mask(unsigned w) { return UINT32_MAX >> (32 - w); }
static inline uint32_t load(const uint8_t *p, unsigned w) {
  if (w == 8)
    return *p;
  if (w == 16) {
    uint16_t v;
    memcpy(&v, p, 2);
    return v;
  }
  uint32_t v;
  memcpy(&v, p, 4);
  return v;
}
static inline void store(uint8_t *p, unsigned w, uint32_t v) {
  if (w == 8)
    *p = (uint8_t)v;
  else if (w == 16) {
    uint16_t s = (uint16_t)v;
    memcpy(p, &s, 2);
  } else
    memcpy(p, &v, 4);
}
static inline int32_t sx(uint32_t v, unsigned w) {
  return w == 8 ? (int8_t)v : w == 16 ? (int16_t)v : (int32_t)v;
}
static inline uint32_t immediate(const uint8_t **p, unsigned w) {
  uint32_t v = load(*p, w);
  *p += w / 8;
  return v;
}
static inline uint32_t reg_get(uint32_t *r, unsigned id, unsigned w) {
  if (w == 8 && id >= 4)
    return (r[id - 4] >> 8) & 255;
  return r[id] & mask(w);
}
static inline void reg_set(uint32_t *r, unsigned id, unsigned w, uint32_t v) {
  if (w == 32)
    r[id] = v;
  else if (w == 8 && id >= 4)
    r[id - 4] = (r[id - 4] & ~0xff00u) | ((v & 255) << 8);
  else
    r[id] = (r[id] & ~mask(w)) | (v & mask(w));
}
static inline Operand operand(uint32_t *r, const uint8_t **p,
                              uint32_t segment) {
  unsigned b = *(*p)++, mod = b >> 6, rm = b & 7;
  Operand o = {.number = rm, .reg = (b >> 3) & 7, .register_only = mod == 3};
  if (o.register_only)
    return o;
  uint32_t offset;
  if (rm == 4) {
    unsigned sib = *(*p)++, index = (sib >> 3) & 7, base = sib & 7;
    offset = (index == 4 ? 0 : r[index] << (sib >> 6));
    offset += base == 5 && !mod ? immediate(p, 32) : r[base];
  } else
    offset = rm == 5 && !mod ? immediate(p, 32) : r[rm];
  if (mod == 1)
    offset += (int8_t)*(*p)++;
  if (mod == 2)
    offset += immediate(p, 32);
  o.address = offset + segment;
  return o;
}
typedef struct {
  uint32_t *r;
  uint8_t *data;
  unsigned id, w;
} Location;
static inline bool locate(Machine *m, Operand o, unsigned w, unsigned rights,
                          Location *out) {
  *out = (Location){.r = m->r, .id = o.number, .w = w};
  if (o.register_only)
    return true;
  out->data = access_bytes(m, o.address, w / 8, rights);
  return out->data != NULL;
}
static inline uint32_t value(Location l) {
  return l.data ? load(l.data, l.w) : reg_get(l.r, l.id, l.w);
}
static inline void assign(Location l, uint32_t v) {
  if (l.data)
    store(l.data, l.w, v);
  else
    reg_set(l.r, l.id, l.w, v);
}
static inline uint32_t szp(uint32_t v, unsigned w) {
  v &= mask(w);
  return (!__builtin_parity(v & 255) ? PF : 0) | (!v ? ZF : 0) |
         ((v >> (w - 1)) ? SF : 0);
}
static inline uint32_t alu(uint32_t *r, unsigned op, uint32_t a, uint32_t b,
                           unsigned w) {
  const uint32_t lim = mask(w), sign = 1u << (w - 1), carry = !!(r[FLAGS] & CF);
  a &= lim;
  b &= lim;
  uint32_t v, f = 0;
  switch (op) {
  case 0:
  case 2: {
    uint64_t full = (uint64_t)a + b + (op == 2 ? carry : 0);
    v = (uint32_t)full;
    f = (full > lim ? CF : 0) | ((~(a ^ b) & (a ^ v) & sign) ? OF : 0) |
        ((a ^ b ^ v) & AF);
    break;
  }
  case 3:
  case 5:
  case 7: {
    uint64_t sub = (uint64_t)b + (op == 3 ? carry : 0);
    v = a - (uint32_t)sub;
    f = (a < sub ? CF : 0) | (((a ^ b) & (a ^ v) & sign) ? OF : 0) |
        ((a ^ b ^ v) & AF);
    break;
  }
  case 1:
    v = a | b;
    break;
  case 4:
    v = a & b;
    break;
  default:
    v = a ^ b;
    break;
  }
  r[FLAGS] = (r[FLAGS] & ~(CF | OF | AF | SF | ZF | PF)) | f | szp(v, w);
  return v & lim;
}
static inline bool condition(unsigned test, uint32_t f) {
  bool result;
  switch (test >> 1) {
  case 0:
    result = f & OF;
    break;
  case 1:
    result = f & CF;
    break;
  case 2:
    result = f & ZF;
    break;
  case 3:
    result = f & (CF | ZF);
    break;
  case 4:
    result = f & SF;
    break;
  case 5:
    result = f & PF;
    break;
  case 6:
    result = !!(f & SF) != !!(f & OF);
    break;
  default:
    result = (f & ZF) || (!!(f & SF) != !!(f & OF));
    break;
  }
  return result != (bool)(test & 1);
}
static inline bool push(Machine *m, uint32_t v, unsigned w) {
  uint32_t sp = m->r[ESP] - w / 8;
  uint8_t *slot = access_bytes(m, sp, w / 8, PF_W);
  if (!slot)
    return false;
  store(slot, w, v);
  m->r[ESP] = sp;
  return true;
}
#include "native-ops.h"

// The caller grants a full instruction window. Prefixes beyond the common
// operand-size and FS/GS forms stay with the reference decoder.
static inline __attribute__((always_inline)) bool execute(Machine *m,
                                                          const uint8_t *code) {
  const uint8_t *p = code;
  uint32_t *r = m->r, ip = r[IP], seg = 0;
  unsigned w = 32, rep = 0, op = *p++;
  for (unsigned i = 0; op == 0x66 || op == 0x64 || op == 0x65 || op == 0xf0 ||
                       op == 0xf2 || op == 0xf3;
       i++) {
    if (i == 3)
      return false;
    if (op == 0x66)
      w = 16;
    else if (op == 0x64 || op == 0x65)
      seg = r[op == 0x64 ? FS : GS];
    else if (op != 0xf0)
      rep = op;
    op = *p++;
  }
  if (rep && op != 0x0f && op != 0xa4 && op != 0xa5 && op != 0xaa && op != 0xab)
    return false;
  unsigned width = w;
  Operand o;
  Location loc;
  uint32_t a, b, v;
  uint8_t *slot;
  if (op <= 0x3d && (op & 7) <= 5) {
    unsigned form = op & 7, kind = op >> 3;
    if (!(form & 1))
      width = 8;
    if (form <= 3) {
      o = operand(r, &p, seg);
      if (!locate(m, o, width, PF_R | (form < 2 && kind != 7 ? PF_W : 0), &loc))
        return false;
      a = value(loc);
      b = reg_get(r, o.reg, width);
      v = form < 2 ? alu(r, kind, a, b, width) : alu(r, kind, b, a, width);
      if (kind != 7) {
        if (form < 2)
          assign(loc, v);
        else
          reg_set(r, o.reg, width, v);
      }
    } else {
      v = alu(r, kind, reg_get(r, EAX, width), immediate(&p, width), width);
      if (kind != 7)
        reg_set(r, EAX, width, v);
    }
  } else if (op >= 0x40 && op <= 0x4f) {
    a = r[FLAGS] & CF;
    reg_set(r, op & 7, w,
            alu(r, op < 0x48 ? 0 : 5, reg_get(r, op & 7, w), 1, w));
    r[FLAGS] = (r[FLAGS] & ~CF) | a;
  } else if (op >= 0x50 && op <= 0x57) {
    if (!push(m, reg_get(r, op & 7, w), w))
      return false;
  } else if (op >= 0x58 && op <= 0x5f) {
    slot = access_bytes(m, r[ESP], w / 8, PF_R);
    if (!slot)
      return false;
    a = load(slot, w);
    r[ESP] += w / 8;
    reg_set(r, op & 7, w, a);
  } else if (op >= 0x70 && op <= 0x7f) {
    int8_t d = (int8_t)*p++;
    if (condition(op & 15, r[FLAGS]))
      ip += d;
  } else if (op >= 0xb0 && op <= 0xbf) {
    width = op < 0xb8 ? 8 : w;
    reg_set(r, op & 7, width, immediate(&p, width));
  } else
    switch (op) {
    case 0x68:
    case 0x6a:
      v = op == 0x68 ? immediate(&p, w) : (uint32_t)(int8_t)*p++;
      if (!push(m, v, w))
        return false;
      break;
    case 0x69:
    case 0x6b:
      o = operand(r, &p, seg);
      if (!locate(m, o, w, PF_R, &loc))
        return false;
      b = op == 0x6b ? (uint32_t)(int8_t)*p++ : immediate(&p, w);
      reg_set(r, o.reg, w, multiply_low(r, value(loc), b, w));
      break;
    case 0x80:
    case 0x81:
    case 0x82:
    case 0x83:
      width = (op == 0x80 || op == 0x82) ? 8 : w;
      o = operand(r, &p, seg);
      if (!locate(m, o, width, PF_R | (o.reg != 7 ? PF_W : 0), &loc))
        return false;
      b = op == 0x83 ? (uint32_t)(int8_t)*p++ : immediate(&p, width);
      v = alu(r, o.reg, value(loc), b, width);
      if (o.reg != 7)
        assign(loc, v);
      break;
    case 0x84:
    case 0x85:
      width = op == 0x84 ? 8 : w;
      o = operand(r, &p, seg);
      if (!locate(m, o, width, PF_R, &loc))
        return false;
      alu(r, 4, value(loc), reg_get(r, o.reg, width), width);
      break;
    case 0x88:
    case 0x89:
    case 0x8a:
    case 0x8b:
      width = (op & 1) ? w : 8;
      o = operand(r, &p, seg);
      if (!locate(m, o, width, op < 0x8a ? PF_W : PF_R, &loc))
        return false;
      if (op < 0x8a)
        assign(loc, reg_get(r, o.reg, width));
      else
        reg_set(r, o.reg, width, value(loc));
      break;
    case 0x8d:
      o = operand(r, &p, seg);
      if (o.register_only)
        return false;
      reg_set(r, o.reg, w, o.address - seg);
      break;
    case 0x90:
      break;
    case 0x98:
      reg_set(r, EAX, w, sx(reg_get(r, EAX, w / 2), w / 2));
      break;
    case 0x99:
      reg_set(r, EDX, w, sx(reg_get(r, EAX, w), w) < 0 ? UINT32_MAX : 0);
      break;
    case 0x9b:
      // The reference x87 has no asynchronously pending exception.
      break;
    case 0x9e:
      r[FLAGS] = (r[FLAGS] & ~0xd5u) | ((r[EAX] >> 8) & 0xd5u) | 2;
      break;
    case 0x9f:
      reg_set(r, 4, 8, (r[FLAGS] & 0xd5u) | 2);
      break;
    case 0xa0:
    case 0xa1:
    case 0xa2:
    case 0xa3:
      width = (op & 1) ? w : 8;
      a = immediate(&p, 32) + seg;
      slot = access_bytes(m, a, width / 8, op < 0xa2 ? PF_R : PF_W);
      if (!slot)
        return false;
      if (op < 0xa2)
        reg_set(r, EAX, width, load(slot, width));
      else
        store(slot, width, reg_get(r, EAX, width));
      break;
    case 0xa4:
    case 0xa5:
    case 0xaa:
    case 0xab:
      if (!string_copy(m, op, (op & 1) ? w : 8, rep, seg))
        return false;
      if (rep && r[ECX])
        return true; // One bounded step; the next step fetches the same IP.
      break;
    case 0xa8:
    case 0xa9:
      width = (op & 1) ? w : 8;
      alu(r, 4, reg_get(r, EAX, width), immediate(&p, width), width);
      break;
    case 0xc0:
    case 0xc1:
    case 0xd0:
    case 0xd1:
    case 0xd2:
    case 0xd3:
      width = (op & 1) ? w : 8;
      o = operand(r, &p, seg);
      a = op < 0xd0 ? *p++ : op < 0xd2 ? 1 : r[ECX];
      if (!shift_bits(m, o, width, a))
        return false;
      break;
    case 0xc2:
    case 0xc3:
      a = op == 0xc2 ? immediate(&p, 16) : 0;
      slot = access_bytes(m, r[ESP], w / 8, PF_R);
      if (!slot)
        return false;
      r[IP] = load(slot, w);
      r[ESP] += w / 8 + a;
      return true;
    case 0xc6:
    case 0xc7:
      width = op == 0xc6 ? 8 : w;
      o = operand(r, &p, seg);
      if (o.reg || !locate(m, o, width, PF_W, &loc))
        return false;
      assign(loc, immediate(&p, width));
      break;
    case 0xc9:
      if (w != 32)
        return false;
      slot = access_bytes(m, r[EBP], 4, PF_R);
      if (!slot)
        return false;
      a = load(slot, 32);
      r[ESP] = r[EBP] + 4;
      r[EBP] = a;
      break;
    case 0xe0:
    case 0xe1:
    case 0xe2:
    case 0xe3: {
      int8_t delta = (int8_t)*p++;
      if (op != 0xe3)
        r[ECX]--;
      if (op == 0xe3 ? !r[ECX]
                      : r[ECX] && (op == 0xe2 || !!(r[FLAGS] & ZF) == (op == 0xe1)))
        ip += delta;
      break;
    }
    case 0xe8:
    case 0xe9:
      a = immediate(&p, w);
      b = ip + (uint32_t)(p - code);
      if (op == 0xe8 && !push(m, b, w))
        return false;
      r[IP] = (b + sx(a, w)) & mask(w);
      return true;
    case 0xeb: {
      int8_t d = (int8_t)*p++;
      ip += d;
      break;
    }
    case 0xf5:
      r[FLAGS] ^= CF;
      break;
    case 0xf8:
    case 0xf9:
      r[FLAGS] = (r[FLAGS] & ~CF) | (op & 1);
      break;
    case 0xfc:
    case 0xfd:
      r[FLAGS] = (r[FLAGS] & ~1024u) | ((op & 1) << 10);
      break;
    case 0xf6:
    case 0xf7:
      width = op == 0xf6 ? 8 : w;
      o = operand(r, &p, seg);
      if (!locate(m, o, width, PF_R | ((o.reg == 2 || o.reg == 3) ? PF_W : 0),
                  &loc))
        return false;
      a = value(loc);
      if (o.reg < 2)
        alu(r, 4, a, immediate(&p, width), width);
      else if (o.reg == 2)
        assign(loc, ~a);
      else if (o.reg == 3)
        assign(loc, alu(r, 5, 0, a, width));
      else if (o.reg == 4 || o.reg == 5)
        multiply_pair(r, a, width, o.reg == 5);
      else if (width == 32) {
        if (!divide_word(r, a, o.reg == 7))
          return false;
      } else
        return false;
      break;
    case 0xfe:
    case 0xff:
      width = op == 0xfe ? 8 : w;
      o = operand(r, &p, seg);
      if (o.reg < 2) {
        if (!locate(m, o, width, PF_R | PF_W, &loc))
          return false;
        a = r[FLAGS] & CF;
        assign(loc, alu(r, o.reg ? 5 : 0, value(loc), 1, width));
        r[FLAGS] = (r[FLAGS] & ~CF) | a;
      } else {
        if (op == 0xfe || (o.reg != 2 && o.reg != 4 && o.reg != 6) ||
            !locate(m, o, w, PF_R, &loc))
          return false;
        a = value(loc);
        if (o.reg == 6) {
          if (!push(m, a, w))
            return false;
        } else {
          if (o.reg == 2 && !push(m, ip + (uint32_t)(p - code), w))
            return false;
          r[IP] = a;
          return true;
        }
      }
      break;
    case 0x0f: {
      unsigned ext = *p++;
      if (ext >= 0x40 && ext <= 0x4f) {
        o = operand(r, &p, seg);
        // CMOV requires a readable operand even if the condition is false.
        if (!locate(m, o, w, PF_R, &loc))
          return false;
        if (condition(ext & 15, r[FLAGS]))
          reg_set(r, o.reg, w, value(loc));
        break;
      }
      if (ext >= 0xc8 && ext <= 0xcf && w == 32) {
        r[ext & 7] = __builtin_bswap32(r[ext & 7]);
        break;
      }
      if (ext == 0xaf) {
        o = operand(r, &p, seg);
        if (!locate(m, o, w, PF_R, &loc))
          return false;
        reg_set(r, o.reg, w,
                multiply_low(r, reg_get(r, o.reg, w), value(loc), w));
        break;
      }
      if (ext == 0xb0 || ext == 0xb1 || ext == 0xc0 || ext == 0xc1) {
        width = (ext & 1) ? w : 8;
        o = operand(r, &p, seg);
        if (!locate(m, o, width, PF_R | PF_W, &loc))
          return false;
        a = value(loc);
        b = reg_get(r, o.reg, width);
        if (ext == 0xb0 || ext == 0xb1) {
          alu(r, 7, reg_get(r, EAX, width), a, width);
          if (r[FLAGS] & ZF)
            assign(loc, b);
          else
            reg_set(r, EAX, width, a);
        } else {
          assign(loc, alu(r, 0, a, b, width));
          reg_set(r, o.reg, width, a);
        }
        break;
      }
      if (ext == 0xba) {
        o = operand(r, &p, seg);
        if (o.reg < 4 || !locate(m, o, w, PF_R | (o.reg > 4 ? PF_W : 0), &loc))
          return false;
        b = 1u << (*p++ & (w - 1));
        a = value(loc);
        r[FLAGS] = (r[FLAGS] & ~CF) | !!(a & b);
        if (o.reg > 4)
          assign(loc, o.reg == 5 ? (a | b) : o.reg == 6 ? (a & ~b) : a ^ b);
        break;
      }
      if ((ext >= 0x10 && ext <= 0x11) || (ext >= 0x28 && ext <= 0x2f) ||
          (ext >= 0x51 && ext <= 0x5f) || ext == 0x6f || ext == 0x7f ||
          ext == 0xef) {
        o = operand(r, &p, seg);
        if (!sse(m, ext, o, w, rep))
          return false;
        break;
      }
      if (ext >= 0x80 && ext <= 0x8f) {
        a = immediate(&p, w);
        r[IP] = ip + (uint32_t)(p - code);
        if (condition(ext & 15, r[FLAGS]))
          r[IP] = (r[IP] + sx(a, w)) & mask(w);
        return true;
      }
      if (ext >= 0x90 && ext <= 0x9f) {
        o = operand(r, &p, seg);
        if (!locate(m, o, 8, PF_W, &loc))
          return false;
        assign(loc, condition(ext & 15, r[FLAGS]));
        break;
      }
      if (ext == 0xb6 || ext == 0xb7 || ext == 0xbe || ext == 0xbf) {
        width = (ext & 1) ? 16 : 8;
        o = operand(r, &p, seg);
        if (!locate(m, o, width, PF_R, &loc))
          return false;
        a = value(loc);
        reg_set(r, o.reg, w, (ext & 8) ? (uint32_t)sx(a, width) : a);
        break;
      }
      return false;
    }
    default:
      return false;
    }
  r[IP] = ip + (uint32_t)(p - code);
  return true;
}
typedef struct {
  uint32_t ip;
  const uint8_t *signature;
  unsigned length, instructions;
  const uint8_t *offsets;
  unsigned (*run)(Machine *);
} TranslatedBlock;

#include "pe-blocks.inc"

static inline unsigned translated(Machine *m, uint32_t *trace,
                                  uint32_t trace_index, unsigned left) {
  const uint32_t pc = m->r[IP];
  const size_t slot = (pc ^ (pc >> 11) ^ (pc >> 5)) &
                      (sizeof(aot_table) / sizeof(*aot_table) - 1);
  const TranslatedBlock *block = &aot_table[slot];
  if (!block->run || block->ip != pc || left < block->instructions)
    return 0;
  GuestPage *page = lookup(m, pc >> 12);
  if (!page || !(page->rights & PF_X) || page->rights & PF_W ||
      block->length > PAGE_BYTES - (pc & (PAGE_BYTES - 1)) ||
      memcmp(page->data + (pc & (PAGE_BYTES - 1)), block->signature,
             block->length))
    return 0;
  unsigned done = block->run(m);
  for (unsigned i = 0; i < done; i++)
    trace[(trace_index + i) & 127] = pc + block->offsets[i];
  return done;
}

static JSValue run(JSContext *ctx, JSValueConst self, int argc,
                   JSValueConst *argv) {
  NativeCpu *cpu = JS_GetOpaque2(ctx, argv[0], cpu_class);
  size_t n = 0, t = 0;
  uint32_t limit;
  uint32_t *r = (uint32_t *)JS_GetArrayBuffer(ctx, &n, argv[1]);
  uint32_t *trace = (uint32_t *)JS_GetArrayBuffer(ctx, &t, argv[2]);
  if (!cpu || !r || !trace || JS_ToUint32(ctx, &limit, argv[4]))
    return JS_EXCEPTION;
  if (n != 14 * sizeof(*r) || t != 128 * sizeof(*trace) || limit > 1000000)
    return JS_ThrowRangeError(ctx, "invalid i386 batch");
  Machine m = {.cpu = cpu, .js = ctx, .get_page = argv[3], .r = r};
  uint32_t count = 0, compiled_count = 0;
  const uint32_t trace_start = r[TRACE];
  GuestPage *fetch = NULL;
  bool at_entry = true;
  while (count < limit && r[IP] < 0xf0000000u) {
    unsigned compiled = at_entry ? translated(&m, trace, trace_start + count,
                                              limit - count)
                                 : 0;
    if (m.failure)
      break;
    if (compiled) {
      at_entry = true;
      count += compiled;
      compiled_count += compiled;
      continue;
    }
    uint32_t pc = r[IP];
    uint8_t split[15];
    const uint8_t *code;
    unsigned tail = page_left(pc);
    if (tail >= sizeof(split)) {
      // A data access may have evicted this slot. Validate its identity
      // and execute right on each fetch, and always read the live bytes.
      if (!fetch || !fetch->data || fetch->id != (pc >> 12))
        fetch = lookup(&m, pc >> 12);
      if (!fetch || !(fetch->rights & PF_X))
        break;
      code = fetch->data + (pc & (PAGE_BYTES - 1));
    } else {
      uint8_t *a = access_bytes(&m, pc, tail, PF_X);
      if (!a)
        break;
      uint8_t *b = access_bytes(&m, pc + tail, sizeof(split) - tail, PF_X);
      if (!b)
        break;
      memcpy(split, a, tail);
      memcpy(split + tail, b, sizeof(split) - tail);
      code = split;
    }
    if (!execute(&m, code))
      break;
    at_entry = r[IP] - pc > 15;
    trace[(trace_start + count) & 127] = pc;
    count++;
  }
  r[TRACE] = trace_start + count;
  r[13] = compiled_count;
  return m.failure ? JS_EXCEPTION : JS_NewUint32(ctx, count);
}
int register_x86(JSContext *ctx, JSValue global) {
  JS_NewClassID(&cpu_class);
  JSClassDef def = {
      .class_name = "Win32Cpu", .finalizer = free_cpu, .gc_mark = mark_cpu};
  if (JS_NewClass(JS_GetRuntime(ctx), cpu_class, &def) < 0)
    return -1;
  JS_SetPropertyStr(ctx, global, "newX86Context",
                    JS_NewCFunction(ctx, new_cpu, "newX86Context", 1));
  JS_SetPropertyStr(ctx, global, "runX86",
                    JS_NewCFunction(ctx, run, "runX86", 5));
  JS_SetPropertyStr(ctx, global, "invalidateX86",
                    JS_NewCFunction(ctx, invalidate, "invalidateX86", 3));
  return 0;
}
