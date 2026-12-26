// SPDX-License-Identifier: MIT
// Included with the checked i386 operand and memory helpers.
static uint32_t multiply_low(uint32_t *r, uint32_t a, uint32_t b, unsigned w) {
  int64_t product = (int64_t)sx(a, w) * sx(b, w);
  uint32_t low = (uint32_t)product & mask(w);
  r[FLAGS] = (r[FLAGS] & ~(OF | CF)) | (product != sx(low, w) ? OF | CF : 0);
  return low;
}
// One-operand MUL and IMUL return both halves. Only CF and OF change.
static inline void multiply_pair(uint32_t *r, uint32_t rhs, unsigned w,
                                 bool sign) {
  uint32_t lhs = reg_get(r, EAX, w);
  uint64_t product = sign ? (uint64_t)((int64_t)sx(lhs, w) * sx(rhs, w))
                          : (uint64_t)lhs * rhs;
  uint32_t low = (uint32_t)product & mask(w);
  uint32_t high = (uint32_t)(product >> w) & mask(w);
  bool overflow = sign ? (product != (uint64_t)(int64_t)sx(low, w)) : high != 0;
  r[FLAGS] = (r[FLAGS] & ~(OF | CF)) | (overflow ? OF | CF : 0);
  if (w == 8)
    reg_set(r, EAX, 16, (uint32_t)product);
  else {
    reg_set(r, EAX, w, low);
    reg_set(r, EDX, w, high);
  }
}

static bool divide_word(uint32_t *r, uint32_t den, bool sign) {
  if (!den)
    return false;
  uint64_t dividend = ((uint64_t)r[EDX] << 32) | r[EAX];
  if (sign) {
    int64_t a = (int64_t)dividend, b = (int32_t)den;
    if (a == INT64_MIN && b == -1)
      return false;
    int64_t quotient = a / b;
    if (quotient < INT32_MIN || quotient > INT32_MAX)
      return false;
    r[EAX] = (uint32_t)quotient;
    r[EDX] = (uint32_t)(a % b);
  } else {
    if (r[EDX] >= den)
      return false;
    r[EAX] = (uint32_t)(dividend / den);
    r[EDX] = (uint32_t)(dividend % den);
  }
  return true;
}
static bool shift_bits(Machine *m, Operand o, unsigned w, unsigned count) {
  Location l;
  if (!locate(m, o, w, PF_R | PF_W, &l))
    return false;
  count &= 31;
  if (!count)
    return true;
  uint32_t original = value(l), v = original, carry;
  if (o.reg < 4) {
    // RCL/RCR rotate a 9-, 17- or 33-bit value including the carry.
    const bool left = !(o.reg & 1), through = o.reg >= 2;
    const unsigned bits = w + through;
    count %= bits;
    if (!count)
      return true;
    uint64_t wide = v;
    if (through)
      wide |= (uint64_t)(m->r[FLAGS] & CF) << w;
    const unsigned distance = left ? count : bits - count;
    wide = (wide << distance) | (wide >> (bits - distance));
    v = (uint32_t)wide & mask(w);
    carry = through ? (uint32_t)(wide >> w) & 1
                    : left ? v & 1 : v >> (w - 1);
    uint32_t flags = (m->r[FLAGS] & ~CF) | carry;
    if (count == 1) {
      uint32_t next = left ? carry : (v >> (w - 2)) & 1;
      flags = (flags & ~OF) | (((v >> (w - 1)) ^ next) ? OF : 0);
    }
    m->r[FLAGS] = flags;
    assign(l, v);
    return true;
  }
  bool left = o.reg == 4 || o.reg == 6;
  if (left) {
    carry = count <= w ? (v >> (w - count)) & 1 : 0;
    v = (v << count) & mask(w);
  } else if (o.reg == 5) {
    carry = (v >> (count - 1)) & 1;
    v >>= count;
  } else {
    int32_t s = sx(v, w);
    carry = ((uint32_t)s >> (count - 1)) & 1;
    v = (uint32_t)(s >> count) & mask(w);
  }
  uint32_t f = (m->r[FLAGS] & ~(CF | SF | ZF | PF)) | carry | szp(v, w);
  if (count == 1) {
    bool overflow = left ? ((v >> (w - 1)) != carry)
                         : (o.reg == 5 && (original >> (w - 1)));
    f = (f & ~OF) | (overflow ? OF : 0);
  }
  m->r[FLAGS] = f;
  assign(l, v);
  return true;
}
static double read_float(const uint8_t *p, unsigned width) {
  if (width == 8) {
    double d;
    memcpy(&d, p, 8);
    return d;
  }
  float f;
  memcpy(&f, p, 4);
  return f;
}
static void write_float(uint8_t *p, unsigned width, double v) {
  if (width == 8) {
    memcpy(p, &v, 8);
    return;
  }
  float f = (float)v;
  memcpy(p, &f, 4);
}
static bool sse(Machine *m, unsigned op, Operand o, unsigned w, unsigned rep) {
  unsigned width = (rep == 0xf2 || w == 16) ? 8 : 4;
  bool scalar = rep != 0;
  unsigned n = scalar ? width : 16;
  uint8_t *dst = m->cpu->xmm[o.reg], *src;
  if (op == 0x10 || op == 0x28 || op == 0x6f || op == 0x11 || op == 0x29 ||
      op == 0x7f) {
    if ((op == 0x6f || op == 0x7f) && w != 16 && rep != 0xf3)
      return false;
    bool write = op == 0x11 || op == 0x29 || op == 0x7f;
    if (op != 0x10 && op != 0x11)
      n = 16;
    src = o.register_only ? m->cpu->xmm[o.number]
                          : access_bytes(m, o.address, n, write ? PF_W : PF_R);
    if (!src)
      return false;
    if (write)
      memmove(src, dst, n);
    else {
      memmove(dst, src, n);
      if (n < 16 && !o.register_only)
        memset(dst + n, 0, 16 - n);
    }
    return true;
  }
  if (op == 0x54 || op == 0x55 || op == 0x56 || op == 0x57 || op == 0xef) {
    if (op == 0xef && w != 16)
      return false;
    src = o.register_only ? m->cpu->xmm[o.number]
                          : access_bytes(m, o.address, 16, PF_R);
    if (!src)
      return false;
    for (unsigned i = 0; i < 16; i++)
      dst[i] = op == 0x54   ? dst[i] & src[i]
               : op == 0x55 ? (uint8_t)~dst[i] & src[i]
               : op == 0x56 ? dst[i] | src[i]
                            : dst[i] ^ src[i];
    return true;
  }
  if (op == 0x2a) {
    Location l;
    if (!scalar || !locate(m, o, 32, PF_R, &l))
      return false;
    write_float(dst, width, (int32_t)value(l));
    return true;
  }
  if (op == 0x2c || op == 0x2d || op == 0x2e || op == 0x2f) {
    if ((op == 0x2c || op == 0x2d) && !scalar)
      return false;
    src = o.register_only ? m->cpu->xmm[o.number]
                          : access_bytes(m, o.address, width, PF_R);
    if (!src)
      return false;
    double a = read_float(dst, width), b = read_float(src, width);
    if (op == 0x2c || op == 0x2d) {
      double q = op == 0x2c ? trunc(b) : nearbyint(b);
      m->r[o.reg] = (q >= INT32_MIN && q <= INT32_MAX) ? (uint32_t)(int32_t)q
                                                       : UINT32_C(0x80000000);
    } else {
      m->r[FLAGS] = (m->r[FLAGS] & ~(OF | SF | AF | ZF | PF | CF)) |
                    ((isnan(a) || isnan(b)) ? ZF | PF | CF
                     : a == b               ? ZF
                     : a < b                ? CF
                                            : 0);
    }
    return true;
  }
  if (op != 0x51 && op != 0x58 && op != 0x59 && op != 0x5c && op != 0x5d &&
      op != 0x5e && op != 0x5f)
    return false;
  src = o.register_only ? m->cpu->xmm[o.number]
                        : access_bytes(m, o.address, n, PF_R);
  if (!src)
    return false;
  uint8_t result[16];
  for (unsigned i = 0; i < n; i += width) {
    double a = read_float(dst + i, width), b = read_float(src + i, width), v;
    switch (op) {
    case 0x51:
      v = sqrt(b);
      break;
    case 0x58:
      v = a + b;
      break;
    case 0x59:
      v = a * b;
      break;
    case 0x5c:
      v = a - b;
      break;
    case 0x5d:
      v = a < b ? a : b;
      break;
    case 0x5e:
      v = a / b;
      break;
    default:
      v = a > b ? a : b;
      break;
    }
    if (isnan(a) || isnan(b) || isnan(v))
      return false;
    write_float(result + i, width, v);
  }
  memcpy(dst, result, n);
  return true;
}
// One reference CPU step permits up to 4096 iterations. A misaligned
// dword transfer of that size spans at most five pages per operand.
enum { STRING_ITERATIONS = 4096, STRING_PAGES = 1 + 4 * STRING_ITERATIONS / PAGE_BYTES };
typedef struct {
  uint8_t *data[STRING_PAGES];
  JSValue owners[STRING_PAGES];
  unsigned count;
} StringPages;

static bool pin_string_pages(Machine *m, StringPages *span, uint32_t address,
                             unsigned len, unsigned rights) {
  if ((uint64_t)address + len > (UINT64_C(1) << 32))
    return false;
  unsigned pages = ((address & (PAGE_BYTES - 1)) + len + PAGE_BYTES - 1) >> 12;
  if (pages > STRING_PAGES)
    return false;
  for (unsigned i = 0; i < pages; i++) {
    GuestPage *p = lookup(m, (address >> 12) + i);
    if (!p || (p->rights & rights) != rights)
      return false;
    // Source and destination can collide in the direct-mapped page cache.
    span->owners[i] = JS_DupValue(m->js, p->owner);
    span->data[i] = p->data;
    span->count++;
  }
  return true;
}

static void release_string_pages(Machine *m, StringPages *span) {
  while (span->count)
    JS_FreeValue(m->js, span->owners[--span->count]);
}

static inline unsigned page_left(uint32_t address) {
  return PAGE_BYTES - (address & (PAGE_BYTES - 1));
}

static inline uint8_t *string_at(StringPages *pages, uint32_t start, unsigned i) {
  unsigned offset = (start & (PAGE_BYTES - 1)) + i;
  return pages->data[offset >> 12] + (offset & (PAGE_BYTES - 1));
}

static inline void fill_pattern(uint8_t *dst, unsigned len, unsigned bytes,
                                uint32_t v, unsigned offset) {
  if (bytes == 1 || !v) {
    memset(dst, (uint8_t)v, len);
    return;
  }
  for (unsigned i = 0; i < len; i++)
    dst[i] = (uint8_t)(v >> (8 * ((offset + i) & (bytes - 1))));
}

// Verify both complete ranges before writing any byte. On refusal the
// interpreter sees the untouched instruction, including partial-fault order.
static bool string_across_pages(Machine *m, uint32_t dst, uint32_t src,
                                unsigned len, unsigned bytes, bool copy) {
  StringPages from, to;
  from.count = to.count = 0;
  bool ok = (!copy || pin_string_pages(m, &from, src, len, PF_R)) &&
            pin_string_pages(m, &to, dst, len, PF_W);
  if (ok) {
    for (unsigned i = 0; i < len;) {
      unsigned n = len - i;
      if (n > page_left(dst + i))
        n = page_left(dst + i);
      uint8_t *out = string_at(&to, dst, i);
      if (copy) {
        if (n > page_left(src + i))
          n = page_left(src + i);
        memmove(out, string_at(&from, src, i), n);
      } else {
        fill_pattern(out, n, bytes, m->r[EAX], i);
      }
      i += n;
    }
  }
  release_string_pages(m, &to);
  release_string_pages(m, &from);
  return ok;
}

static bool string_copy(Machine *m, unsigned op, unsigned w, unsigned rep,
                        uint32_t segment) {
  uint32_t *r = m->r, n = rep ? r[ECX] : 1;
  if (!n)
    return true;
  if (r[FLAGS] & 1024)
    return false;
  if (n > STRING_ITERATIONS)
    n = STRING_ITERATIONS;
  const unsigned bytes = w / 8, len = n * bytes;
  const bool copy = op == 0xa4 || op == 0xa5;
  const uint32_t dst = r[EDI], src = r[ESI] + segment;
  // A forward move into its own unread suffix propagates each write.
  // Retain element order there; memmove's snapshot would change the result.
  const bool propagate = copy && dst > src && dst - src < len;
  if (len > page_left(dst) || (copy && len > page_left(src))) {
    if (propagate || !string_across_pages(m, dst, src, len, bytes, copy))
      return false;
  } else {
    uint8_t *out = access_bytes(m, dst, len, PF_W);
    if (!out)
      return false;
    if (copy) {
      uint8_t *in = access_bytes(m, src, len, PF_R);
      if (!in)
        return false;
      if (propagate) {
        for (unsigned i = 0; i < len; i += bytes)
          store(out + i, w, load(in + i, w));
      } else {
        memmove(out, in, len);
      }
    } else {
      fill_pattern(out, len, bytes, r[EAX], 0);
    }
  }
  if (copy)
    r[ESI] += len;
  r[EDI] += len;
  if (rep)
    r[ECX] -= n;
  return true;
}
