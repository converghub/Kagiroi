/* Run the initial identity body compiled by Cocoa, with read-only fixture hooks. */
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include "cocoa-native-context-ledger.h"
#include "cocoa-native-initial-identity.h"

typedef struct Fixture {
    CocoaNativeContextLedger ledger;
    void *display;
    void *current;
    char calls[4];
    unsigned count;
} Fixture;

static void call(Fixture *fixture, char kind)
{
    assert(fixture->count < 3);
    fixture->calls[fixture->count++] = kind;
}
static void *current_display(void *opaque)
{
    Fixture *fixture = opaque;
    call(fixture, 'D');
    return fixture->display;
}
static void *current_context(void *opaque)
{
    Fixture *fixture = opaque;
    call(fixture, 'C');
    return fixture->current;
}
static uint64_t creator_lookup(void *opaque, void *context, void *display)
{
    Fixture *fixture = opaque;
    call(fixture, 'L');
    return cocoa_native_ledger_lookup(&fixture->ledger, context, display);
}

int main(int argc, char **argv)
{
    assert(argc == 2);
    unsigned mode = (unsigned)strtoul(argv[1], NULL, 10);
    assert(mode < 8);
    void *context = (void *)(uintptr_t)0x11;
    void *display = (void *)(uintptr_t)0x22;
    Fixture fixture = {.display = display, .current = context};
    cocoa_native_ledger_register(&fixture.ledger, context, display);
    void *actual = context;
    uint32_t mask = COCOA_NATIVE_INITIAL_MASK;
    const char *calls = "DCL";
    switch (mode) {
    case 0: actual = NULL; mask = 0; calls = "D"; break;
    case 1: fixture.current = (void *)(uintptr_t)0x33; mask = 0; calls = "DC"; break;
    case 2: fixture.display = NULL; mask = 1; calls = "DC"; break;
    case 3: fixture.display = (void *)(uintptr_t)0x44; mask = 1; calls = "DC"; break;
    case 4: actual = fixture.current = (void *)(uintptr_t)0x55; mask = 3; break;
    case 5: break;
    case 6: cocoa_native_ledger_register(&fixture.ledger, context, display); mask = 3; break;
    case 7: cocoa_native_ledger_retire(&fixture.ledger, context); mask = 3; break;
    }
    CocoaNativeContextLedger before;
    memcpy(&before, &fixture.ledger, sizeof(before));
    const CocoaNativeInitialHooks hooks = {
        .opaque = &fixture,
        .expected_display = display,
        .current_display = current_display,
        .current_context = current_context,
        .creator_lookup = creator_lookup,
    };
    CocoaNativeInitialObservation observed = cocoa_native_initial_observe(actual, &hooks);
    assert(observed.observed_mask == mask);
    assert(observed.context_cookie == (mask == COCOA_NATIVE_INITIAL_MASK ? 1u : 0u));
    assert(observed.display_cookie == (mask == COCOA_NATIVE_INITIAL_MASK ? 1u : 0u));
    assert(observed.current_display == fixture.display);
    assert(fixture.count == strlen(calls));
    assert(!memcmp(fixture.calls, calls, fixture.count));
    assert(!memcmp(&before, &fixture.ledger, sizeof(before)));
    return 0;
}
