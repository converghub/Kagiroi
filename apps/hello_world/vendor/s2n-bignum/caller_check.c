#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

extern uint64_t bignum_add(uint64_t p, uint64_t *z, uint64_t m, const uint64_t *x,
                           uint64_t n, const uint64_t *y);

int main(void) {
    static const size_t lengths[] = {0, 1, 2, 7, 32};
    const uint64_t sentinel = UINT64_C(0x93582b7649ca8f37);
    uint64_t inputs[2][32], result[34], expected[34];
    unsigned cases = 0, changed_carry_rejections = 0;
    for (size_t pi=0; pi<5; ++pi) for (size_t mi=0; mi<5; ++mi)
    for (size_t ni=0; ni<5; ++ni) for (unsigned pattern=0; pattern<4; ++pattern) {
        const size_t p=lengths[pi], m=lengths[mi], n=lengths[ni];
        for (size_t i=0; i<32; ++i) {
            inputs[0][i] = pattern < 2 ? UINT64_MAX : UINT64_C(0x9e3779b97f4a7c15)*(i+3u);
            inputs[1][i] = pattern == 0 ? (i==0) : pattern == 1 ? UINT64_MAX :
                pattern == 2 ? UINT64_C(0x94d049bb133111eb)*(i+5u) : 0;
        }
        for (size_t i=0; i<34; ++i) result[i]=expected[i]=sentinel;
        uint64_t carry=0;
        for (size_t i=0; i<p; ++i) {
            __uint128_t sum=(__uint128_t)(i<m?inputs[0][i]:0) + (i<n?inputs[1][i]:0) + carry;
            expected[i+1]=(uint64_t)sum;
            carry=(uint64_t)(sum>>64);
        }
        uint64_t actual=bignum_add(p,&result[1],m,inputs[0],n,inputs[1]);
        if (actual!=carry) return EXIT_FAILURE;
        for (size_t i=0; i<34; ++i) if (result[i]!=expected[i]) return EXIT_FAILURE;
        changed_carry_rejections+=(actual^1)!=carry;
        cases++;
    }
    printf("{\"cases\":%u,\"carry_only_mutation_rejected\":%u,\"outside_words_match\":true}\n",cases,changed_carry_rejections);
    return EXIT_SUCCESS;
}
