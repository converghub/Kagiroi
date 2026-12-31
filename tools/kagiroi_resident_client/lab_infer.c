/*
 * Single-threaded, local decoder for lab_weights.py. Linux arm64 uses the
 * guest's Linux ABI directly. The same numerical path runs on Apple Silicon.
 * Each request is a line of unsigned decimals: limit followed by prompt IDs.
 * A line of generated IDs follows (no end-of-sequence token). No text,
 * source files, model-provided code, shell commands or network in this process.
 */
#include <arm_neon.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __APPLE__
#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>
static void *alloc_bytes(size_t count) {
    return mmap(NULL, count, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
}
static int open_file(const char *name) { return open(name, O_RDONLY); }
#else
#if !defined(__aarch64__) || !defined(__linux__)
#error "The guest decoder targets aarch64 Linux"
#endif
static long call(long nr, long a, long b, long c, long d, long e) {
    register long x8 __asm__("x8") = nr;
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x4 __asm__("x4") = e;
    register long x5 __asm__("x5") = 0;
    __asm__ volatile("svc #0" : "+r"(x0) :
                     "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8) : "memory");
    return x0;
}
static long read(int fd, void *p, size_t n) { return call(63, fd, (long)p, n, 0, 0); }
static long write(int fd, const void *p, size_t n) { return call(64, fd, (long)p, n, 0, 0); }
static int open_file(const char *name) { return call(56, -100, (long)name, 0, 0, 0); }
static int close(int fd) { return call(57, fd, 0, 0, 0, 0); }
static void *alloc_bytes(size_t count) { return (void *)call(222, 0, count, 3, 0x22, -1); }
static _Noreturn void _exit(int status) {
    call(93, status, 0, 0, 0, 0);
    __builtin_unreachable();
}
#endif

static _Noreturn void fail(const char *message) {
    size_t n = 0;
    while (message[n]) ++n;
    write(2, message, n);
    _exit(1);
}

static void send_all(const char *data, size_t n) {
    while (n) {
        long count = write(1, data, n);
        if (count <= 0) fail("output unavailable\n");
        data += count;
        n -= count;
    }
}

static void *space(size_t n) {
    void *p = alloc_bytes(n);
    if ((intptr_t)p <= 0) fail("anonymous memory unavailable\n");
    return p;
}

/* Small files permit staging on prefix stores with bounded object sizes.
 * Never depend on mmap of a file, seek, or a full read from the guest. */
static int part(const char *dir, unsigned number) {
    char path[1024];
    unsigned i = 0;
    while (dir[i]) {
        if (i >= sizeof(path) - 6) fail("long model path\n");
        path[i] = dir[i];
        ++i;
    }
    path[i++] = '/';
    for (int j = 3; j >= 0; --j) {
        path[i + j] = '0' + number % 10;
        number /= 10;
    }
    if (number) fail("too many model files\n");
    path[i + 4] = 0;
    return open_file(path);
}

enum { CONTEXT = 1024, HEAD = 64, WIDTH = 896, FF = 4864, LAYERS = 30 };
typedef struct {
    int in, out;
    const int8_t *data;
    const float *scale, *bias;
} Matrix;
typedef struct {
    const float *input, *post;
    Matrix q, k, v, o, gate, up, down;
    float *key, *value;
} Layer;
typedef struct {
    int dim, ff, layers, kv, vocab, eos;
    float epsilon;
} Shape;
static const Shape smol = {576, 1536, 30, 192, 49152, 2, 1e-5f};
static const Shape qwen = {896, 4864, 24, 128, 151936, 151645, 1e-6f};
static const Shape *model;
static unsigned bits;
static const float *rotations, *final_norm;
static Matrix embedding;
static Layer layer[LAYERS];
static size_t used;
static unsigned char *weights;
static float *cache;

static void *take(size_t bytes) {
    size_t at = used;
    used += bytes;
    return weights ? weights + at : NULL;
}

static void matrix(Matrix *a, int cols, int rows, int bias) {
    a->in = cols;
    a->out = rows;
    a->data = take((size_t)rows * cols * bits / 8);
    a->scale = take((size_t)rows * cols / 64 * sizeof(float));
    a->bias = bias ? take(rows * sizeof(float)) : NULL;
}

/* The size and all offsets are derived solely from a fixed shape. */
static size_t layout(void) {
    int d = model->dim, k = model->kv, f = model->ff;
    int bias = model == &qwen;
    used = 0;
    rotations = take(CONTEXT * HEAD * sizeof(float));
    matrix(&embedding, d, model->vocab, 0);
    for (int i = 0; i < model->layers; ++i) {
        Layer *l = &layer[i];
        l->input = take(d * sizeof(float));
        matrix(&l->q, d, d, bias);
        matrix(&l->k, d, k, bias);
        matrix(&l->v, d, k, bias);
        matrix(&l->o, d, d, 0);
        l->post = take(d * sizeof(float));
        matrix(&l->gate, d, f, 0);
        matrix(&l->up, d, f, 0);
        matrix(&l->down, f, d, 0);
        l->key = cache + 2 * i * CONTEXT * k;
        l->value = l->key + CONTEXT * k;
    }
    final_norm = take(d * sizeof(float));
    return used;
}

static void load(const char *path) {
    uint32_t header[4];
    int fd = part(path, 0);
    if (fd < 0) fail("first model file missing\n");
    size_t have = 0;
    while (have < sizeof(header)) {
        long n = read(fd, (char *)header + have, sizeof(header) - have);
        if (n <= 0) fail("short header\n");
        have += n;
    }
    if (header[0] != 0x414c474b || header[1] != 0x00315142 ||
        (header[2] != 1 && header[2] != 2) || (header[3] != 8 && header[3] != 4))
        fail("bad model header\n");
    model = header[2] == 1 ? &smol : &qwen;
    bits = header[3];
    cache = space((size_t)2 * model->layers * CONTEXT * model->kv * sizeof(float));
    size_t bytes = layout();
    weights = space(bytes);
    if (layout() != bytes) fail("layout changed\n");
    have = 0;
    unsigned index = 0;
    while (have < bytes) {
        size_t want = bytes - have;
        long n = read(fd, weights + have, want < 65536 ? want : 65536);
        if (n < 0) fail("model read failed\n");
        if (n == 0) {
            if (close(fd)) fail("model close failed\n");
            fd = part(path, ++index);
            if (fd < 0) fail("short model\n");
        } else {
            have += n;
        }
    }
    char tail;
    if (read(fd, &tail, 1) != 0 || close(fd) || part(path, index + 1) >= 0)
        fail("unexpected model data\n");
}

/* The exp arguments from softmax are non-positive. SiLU permits both
 * signs. Reduce to [-log(2)/2, log(2)/2] and evaluate a short polynomial. */
static float exponential(float x) {
    if (!__builtin_isfinite(x)) fail("non-finite activation\n");
    if (x < -80) return 0;
    if (x > 80) x = 80;
    int n = (int)__builtin_nearbyintf(x * 1.44269504089f);
    float y = (x - n * 0.693145751953125f) - n * 1.42860676533e-6f;
    float p = 1 + y * (1 + y * (0.5f + y * (1.f / 6 + y * (1.f / 24 +
              y * (1.f / 120 + y / 720)))));
    union { uint32_t bits; float value; } factor = { .bits = (uint32_t)(n + 127) << 23 };
    return factor.value * p;
}

static float dot(const float *x, const float *y, int n) {
    float32x4_t sum = vdupq_n_f32(0);
    for (int i = 0; i < n; i += 4)
        sum = vfmaq_f32(sum, vld1q_f32(x + i), vld1q_f32(y + i));
    return vaddvq_f32(sum);
}

static void normalize(float *out, const float *x, const float *gain) {
    int d = model->dim;
    float inv = 1 / __builtin_sqrtf(dot(x, x, d) / d + model->epsilon);
    for (int i = 0; i < d; ++i) out[i] = (x[i] * inv) * gain[i];
}

typedef struct {
    int8_t bytes[FF];
    float scales[FF / 64];
} Activation;
static Activation input;

static void quantize(const float *x, int n) {
    for (int base = 0; base < n; base += 64) {
        float32x4_t peak = vdupq_n_f32(0);
        for (int i = base; i < base + 64; i += 4)
            peak = vmaxq_f32(peak, vabsq_f32(vld1q_f32(x + i)));
        float m = vmaxvq_f32(peak);
        if (!__builtin_isfinite(m)) fail("non-finite input\n");
        float mul = m > 1e-30f ? 127 / m : 0;
        input.scales[base / 64] = m / 127;
        for (int i = base; i < base + 64; i += 8) {
            int32x4_t a = vcvtnq_s32_f32(vmulq_n_f32(vld1q_f32(x + i), mul));
            int32x4_t b = vcvtnq_s32_f32(vmulq_n_f32(vld1q_f32(x + i + 4), mul));
            vst1_s8(input.bytes + i, vmovn_s16(vcombine_s16(vmovn_s32(a), vmovn_s32(b))));
        }
    }
}

/* Q4 packs channels 0..31 in the low nibbles, 32..63 in the high ones. */
static inline int group(const int8_t *w, const int8_t *v, int q4) {
    int8x16_t a = vld1q_s8(w), b = vld1q_s8(w + 16);
    int8x16_t c, d;
    if (q4) {
        c = vshrq_n_s8(a, 4);
        d = vshrq_n_s8(b, 4);
        a = vshrq_n_s8(vshlq_n_s8(a, 4), 4);
        b = vshrq_n_s8(vshlq_n_s8(b, 4), 4);
    } else {
        c = vld1q_s8(w + 32);
        d = vld1q_s8(w + 48);
    }
    int32x4_t x = vdotq_s32(vdupq_n_s32(0), a, vld1q_s8(v));
    int32x4_t y = vdotq_s32(vdupq_n_s32(0), b, vld1q_s8(v + 16));
    x = vdotq_s32(x, c, vld1q_s8(v + 32));
    y = vdotq_s32(y, d, vld1q_s8(v + 48));
    return vaddvq_s32(vaddq_s32(x, y));
}

static inline float row(const Matrix *a, int i, int q4) {
    int groups = a->in / 64, step = q4 ? 32 : 64;
    const int8_t *w = a->data + i * groups * step;
    const float *s = a->scale + i * groups;
    float sum = 0;
    for (int j = 0; j < groups; ++j)
        sum += group(w + j * step, input.bytes + j * 64, q4) * (s[j] * input.scales[j]);
    return a->bias ? sum + a->bias[i] : sum;
}

static void multiply(float *y, const Matrix *a) {
    if (bits == 8)
        for (int i = 0; i < a->out; ++i) y[i] = row(a, i, 0);
    else
        for (int i = 0; i < a->out; ++i) y[i] = row(a, i, 1);
}

static void lookup(float *out, int id) {
    int d = model->dim;
    const int8_t *w = embedding.data + id * d * bits / 8;
    const float *s = embedding.scale + id * (d / 64);
    for (int i = 0; i < d; ++i) {
        int value = bits == 8 ? w[i] :
            (int8_t)((uint8_t)w[i / 64 * 32 + i % 32] << (i % 64 < 32 ? 4 : 0)) >> 4;
        out[i] = value * s[i / 64];
    }
}

static void rotate(float *x, int n, int pos) {
    const float *cs = rotations + pos * HEAD;
    const float *sn = cs + HEAD / 2;
    for (int h = 0; h < n; h += HEAD) {
        for (int j = 0; j < HEAD / 2; ++j) {
            float a = x[h + j], b = x[h + j + HEAD / 2];
            x[h + j] = a * cs[j] - b * sn[j];
            x[h + j + HEAD / 2] = b * cs[j] + a * sn[j];
        }
    }
}

static void attend(float *out, const float *q, const Layer *l, int pos) {
    float scores[CONTEXT];
    int d = model->dim, k = model->kv, span = d / k;
    for (int h = 0; h < d / HEAD; ++h) {
        int idx = h / span * HEAD;
        float peak = -__FLT_MAX__;
        for (int t = 0; t <= pos; ++t) {
            float score = dot(q + h * HEAD, l->key + t * k + idx, HEAD) * 0.125f;
            scores[t] = score;
            if (score > peak) peak = score;
        }
        float denom = 0;
        for (int t = 0; t <= pos; ++t) {
            scores[t] = exponential(scores[t] - peak);
            denom += scores[t];
        }
        float *y = out + h * HEAD;
        for (int j = 0; j < HEAD; ++j) y[j] = 0;
        for (int t = 0; t <= pos; ++t) {
            float p = scores[t] / denom;
            const float *v = l->value + t * k + idx;
            for (int j = 0; j < HEAD; j += 4)
                vst1q_f32(y + j, vfmaq_n_f32(vld1q_f32(y + j), vld1q_f32(v + j), p));
        }
    }
}

static float hidden[WIDTH], tmp[WIDTH], q[WIDTH], gate[FF], up[FF];

static void forward(int id, int pos) {
    int d = model->dim, k = model->kv;
    lookup(hidden, id);
    for (int i = 0; i < model->layers; ++i) {
        Layer *l = &layer[i];
        normalize(tmp, hidden, l->input);
        quantize(tmp, d);
        multiply(q, &l->q);
        multiply(l->key + pos * k, &l->k);
        multiply(l->value + pos * k, &l->v);
        rotate(q, d, pos);
        rotate(l->key + pos * k, k, pos);
        attend(tmp, q, l, pos);
        quantize(tmp, d);
        multiply(tmp, &l->o);
        for (int j = 0; j < d; ++j) hidden[j] += tmp[j];
        normalize(tmp, hidden, l->post);
        quantize(tmp, d);
        multiply(gate, &l->gate);
        multiply(up, &l->up);
        for (int j = 0; j < model->ff; ++j)
            gate[j] = (gate[j] / (1 + exponential(-gate[j]))) * up[j];
        quantize(gate, model->ff);
        multiply(tmp, &l->down);
        for (int j = 0; j < d; ++j) hidden[j] += tmp[j];
    }
}

static int predict(void) {
    normalize(tmp, hidden, final_norm);
    quantize(tmp, model->dim);
    float best = -__FLT_MAX__;
    int token = -1;
    for (int i = 0; i < model->vocab; ++i) {
        float score = bits == 8 ? row(&embedding, i, 0) : row(&embedding, i, 1);
        if (!__builtin_isfinite(score)) fail("bad output\n");
        if (score > best) {
            best = score;
            token = i;
        }
    }
    if (token < 0) fail("empty prediction\n");
    return token;
}

static int ids[CONTEXT];
static char line[CONTEXT * 8];

static void generate(int count) {
    int limit = ids[0], pos = 0;
    if (count < 2 || limit == 0 || count - 1 + limit > CONTEXT) fail("context overflow\n");
    for (int i = 1; i < count; ++i) {
        if (ids[i] >= model->vocab) fail("unknown token\n");
        forward(ids[i], pos++);
    }
    int n = 0;
    for (int i = 0; i < limit; ++i) {
        int id = predict();
        if (id == model->eos || (model == &qwen && id == 151643)) break;
        if (i) line[n++] = ' ';
        int place = 1;
        while (10 * place <= id) place *= 10;
        do {
            line[n++] = '0' + (id / place) % 10;
            place /= 10;
        } while (place);
        if (i + 1 < limit) forward(id, pos++);
    }
    line[n++] = '\n';
    send_all(line, n);
}

static int run(long argc, char **argv) {
    if (argc != 2) fail("expected model directory\n");
    load(argv[1]);
    send_all("READY\n", 6);
    int count = 0, value = 0, digits = 0;
    char buf[4096];
    for (;;) {
        long n = read(0, buf, sizeof(buf));
        if (n < 0) fail("input unavailable\n");
        if (n == 0) {
            if (count || digits) fail("truncated request\n");
            return 0;
        }
        for (long i = 0; i < n; ++i) {
            char c = buf[i];
            if (c >= '0' && c <= '9' && digits < 6) {
                value = value * 10 + (c - '0');
                ++digits;
            } else if ((c == ' ' || c == '\n') && digits && count < CONTEXT) {
                ids[count++] = value;
                digits = value = 0;
                if (c == '\n') {
                    generate(count);
                    count = 0;
                }
            } else {
                fail("invalid request\n");
            }
        }
    }
}

#ifdef __APPLE__
int main(int argc, char **argv) { return run(argc, argv); }
#else
__asm__(".text\n.global _start\n_start:\nmov x0, sp\nbl start_guest\n");
_Noreturn void start_guest(long *sp) { _exit(run(sp[0], (char **)(sp + 1))); }
#endif
