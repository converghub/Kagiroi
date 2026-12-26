// Scan eight bytes at once and visit indentation only at line boundaries.
// The input length, not a trailing NUL or an extra page, bounds every load.
using Word = unsigned long long;
static_assert(sizeof(Word) == 8 && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__);
static_assert(GROUP > 0 && GROUP <= 31);

struct Summary { unsigned lines, characters, pending, done; };

static inline void task(Summary& result, const unsigned char* p, unsigned n) {
    while (n && (*p == ' ' || *p == '\t')) {
        ++p;
        --n;
    }
    if (n >= 5 && p[0] == '-' && p[1] == ' ' && p[2] == '[' && p[4] == ']') {
        result.pending += p[3] == ' ';
        result.done += p[3] == 'x' || p[3] == 'X';
    }
}

static constexpr Word ones = 0x0101010101010101ULL;
static constexpr Word low = 127 * ones;
static constexpr Word high = ~low;

extern "C" Summary summarize(const char* source, unsigned size) {
    if (!size) return {};
    const auto text = reinterpret_cast<const unsigned char*>(source);
    Summary result{unsigned(text[size-1] != '\n'), size, 0, 0};
    task(result, text, size);
    unsigned i = 0;
    while (size - i >= 8) {
        Word continuations = 0;
        for (unsigned j = 0; j < GROUP && size - i >= 8; ++j, i += 8) {
            Word x;
            __builtin_memcpy(&x, text + i, 8);
            // Count 10xxxxxx in each byte. No carry into an adjacent lane.
            continuations += ((x & ~(x << 1)) & high) >> 7;
            Word diff = x ^ (10 * ones);
            // A set high bit for each exact match, including adjacent LF.
            Word breaks = ~(((diff & low) + low) | diff) & high;
            while (breaks) {
                const unsigned next = i + unsigned(__builtin_ctzll(breaks) / 8) + 1;
                ++result.lines;
                task(result, text + next, size - next);
                breaks &= breaks - 1;
            }
        }
        result.characters -= unsigned((continuations * ones) >> 56);
    }
    for (; i < size; ++i) {
        result.characters -= (text[i] & 0xc0) == 0x80;
        if (text[i] == '\n') {
            ++result.lines;
            task(result, text + i + 1, size - i - 1);
        }
    }
    return result;
}
