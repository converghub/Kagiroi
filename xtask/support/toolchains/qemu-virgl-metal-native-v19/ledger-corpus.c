#include <assert.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include "cocoa-native-context-ledger.h"

static void *handle(unsigned n) { return (void *)(uintptr_t)n; }
static void unchanged(const CocoaNativeContextLedger *before,
                      const CocoaNativeContextLedger *after)
{
    assert(memcmp(before, after, sizeof(*before)) == 0);
}
static void valid(CocoaNativeContextLedger *ledger, unsigned n)
{
    cocoa_native_ledger_register(ledger, handle(n), handle(100));
}

int main(int argc, char **argv)
{
    assert(argc == 2);
    unsigned test = (unsigned)strtoul(argv[1], NULL, 10);
    CocoaNativeContextLedger ledger, before;
    memset(&ledger, 0, sizeof(ledger));
    switch (test) {
    case 0:
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_register(&ledger, NULL, handle(100));
        cocoa_native_ledger_register(&ledger, NULL, NULL);
        unchanged(&before, &ledger);
        break;
    case 1:
        /* Product creator capability failures own no context before success. */
        for (unsigned i = 0; i < 8; ++i)
            cocoa_native_ledger_register(&ledger, NULL, handle(100));
        valid(&ledger, 1);
        assert(!ledger.invalid && ledger.cookie == 1 && ledger.display == handle(100));
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 1);
        break;
    case 2:
        valid(&ledger, 1);
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_register(&ledger, NULL, handle(101));
        unchanged(&before, &ledger);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 1);
        break;
    case 3:
        valid(&ledger, 1);
        valid(&ledger, 1);
        assert(ledger.invalid);
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_register(&ledger, NULL, NULL);
        unchanged(&before, &ledger);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        break;
    case 4:
        cocoa_native_ledger_register(&ledger, handle(1), NULL);
        assert(ledger.invalid && !ledger.display && ledger.cookie == 0);
        break;
    case 5:
        valid(&ledger, 1);
        valid(&ledger, 1);
        assert(ledger.invalid && ledger.cookie == 1);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        break;
    case 6:
        valid(&ledger, 1);
        cocoa_native_ledger_register(&ledger, handle(2), handle(101));
        assert(ledger.invalid && ledger.display == handle(100) && ledger.cookie == 1);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        break;
    case 7:
        for (unsigned i = 1; i <= COCOA_NATIVE_CONTEXTS; ++i) {
            valid(&ledger, i);
            assert(cocoa_native_ledger_lookup(&ledger, handle(i), handle(100)) == i);
        }
        valid(&ledger, COCOA_NATIVE_CONTEXTS + 1);
        assert(ledger.invalid && ledger.cookie == COCOA_NATIVE_CONTEXTS);
        for (unsigned i = 0; i < COCOA_NATIVE_CONTEXTS; ++i)
            assert(ledger.contexts[i].live && ledger.contexts[i].handle == handle(i + 1));
        break;
    case 8:
        ledger.cookie = UINT64_MAX;
        valid(&ledger, 1);
        assert(ledger.invalid && ledger.cookie == UINT64_MAX && !ledger.display);
        break;
    case 9:
        valid(&ledger, 1);
        cocoa_native_ledger_retire(&ledger, handle(1));
        assert(!ledger.invalid && cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        valid(&ledger, 1);
        assert(!ledger.invalid && cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 2);
        break;
    case 10:
        valid(&ledger, 1);
        cocoa_native_ledger_retire(&ledger, handle(2));
        assert(ledger.invalid && ledger.contexts[0].live);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        break;
    case 11:
        valid(&ledger, 1);
        memcpy(&before, &ledger, sizeof(before));
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(101)) == 0);
        assert(cocoa_native_ledger_lookup(&ledger, handle(2), handle(100)) == 0);
        unchanged(&before, &ledger);
        break;
    case 12:
        valid(&ledger, 1);
        cocoa_native_ledger_retire(&ledger, handle(1));
        cocoa_native_ledger_retire(&ledger, handle(1));
        assert(ledger.invalid && !ledger.contexts[0].live);
        break;
    case 13:
        for (unsigned i = 1; i <= COCOA_NATIVE_CONTEXTS; ++i)
            valid(&ledger, i);
        ledger.cookie = UINT64_MAX;
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_register(&ledger, NULL, NULL);
        unchanged(&before, &ledger);
        assert(!ledger.invalid);
        break;
    case 14:
        /* Model an unused blitter reset: no context was ever created. */
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        unchanged(&before, &ledger);
        valid(&ledger, 1);
        assert(cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 1);
        break;
    case 15: {
        /* Same sequence and source run with retained old and new headers. */
        valid(&ledger, 1);
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        uint64_t cookie = cocoa_native_ledger_lookup(&ledger, handle(1), handle(100));
        printf("{\"case\":15,\"invalid\":%s,\"cookie\":%llu,\"lookup_cookie\":%llu,\"state_unchanged\":%s}\n",
               ledger.invalid ? "true" : "false", (unsigned long long)ledger.cookie,
               (unsigned long long)cookie,
               memcmp(&before, &ledger, sizeof(before)) == 0 ? "true" : "false");
        if (memcmp(&before, &ledger, sizeof(before)) != 0 || cookie != 1)
            return 41;
        break;
    }
    case 16:
        valid(&ledger, 1);
        valid(&ledger, 1);
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        unchanged(&before, &ledger);
        assert(ledger.invalid && cocoa_native_ledger_lookup(&ledger, handle(1), handle(100)) == 0);
        break;
    case 17:
        for (unsigned i = 1; i <= COCOA_NATIVE_CONTEXTS; ++i)
            valid(&ledger, i);
        ledger.cookie = UINT64_MAX;
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        unchanged(&before, &ledger);
        assert(!ledger.invalid);
        for (unsigned i = 1; i <= COCOA_NATIVE_CONTEXTS; ++i)
            assert(cocoa_native_ledger_lookup(&ledger, handle(i), handle(100)) == i);
        break;
    case 18:
        valid(&ledger, 1);
        cocoa_native_ledger_retire(&ledger, handle(2));
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        unchanged(&before, &ledger);
        assert(ledger.invalid && ledger.contexts[0].live);
        break;
    case 19:
        valid(&ledger, 1);
        cocoa_native_ledger_retire(&ledger, handle(1));
        memcpy(&before, &ledger, sizeof(before));
        cocoa_native_ledger_retire(&ledger, NULL);
        unchanged(&before, &ledger);
        cocoa_native_ledger_retire(&ledger, handle(1));
        assert(ledger.invalid && !ledger.contexts[0].live);
        break;
    default:
        return 2;
    }
    return 0;
}
