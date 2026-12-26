/* Exercise the production tracker without creating GPU/display work. */
#include "ui/cocoa-window-present.h"
#include <assert.h>
#include <stdlib.h>

static const uint8_t hash[32] = {7};
static CocoaPresentTexture texture = {
    .generation = 1, .registry_id = 17, .format = 80,
    .width = 1280, .height = 800, .crop_width = 1280, .crop_height = 800,
    .y0_top = true,
};
static CocoaPresentWindow window = {
    .drawable_id = 0, .drawable_format = 80, .drawable_registry_id = 17,
    .drawable_width = 1280, .drawable_height = 800,
    .window_number = 19, .screen_number = 1,
    .visible = true, .screen_present = true, .occlusion_visible = true,
};
static void put32(uint8_t *p, uint32_t v)
{
    for (unsigned i = 0; i < 4; ++i) { p[i] = v >> (8 * i); }
}
static void packet(uint8_t raw[49], uint64_t fence)
{
    memset(raw, 0, 49);
    put32(raw, 0x104); put32(raw + 4, 1);
    put32(raw + 8, fence); put32(raw + 12, fence >> 32);
    put32(raw + 32, 1280); put32(raw + 36, 800); put32(raw + 40, 1);
}
static CocoaPresentTicket start(CocoaPresentSnapshot *s, uint8_t raw[49])
{
    packet(raw, 101);
    assert(cocoa_present_flush(s, raw, 48, hash, 2, &texture) == 1);
    assert(s->record_count == 1 && !s->invalid);
    return cocoa_present_select(s, 1, 1, &window);
}
static void check_complete(const CocoaPresentSnapshot *s)
{
    assert(!s->invalid && !s->loss && !s->overflow);
    assert(s->records[0].selected && s->records[0].completed && s->records[0].presented);
    assert(s->records[0].drawable_id == 0 && s->records[0].presented_time == 42.25);
}
int main(int argc, char **argv)
{
    assert(argc == 2);
    int test = atoi(argv[1]);
    CocoaPresentSnapshot s = {.version = 3}, before;
    uint8_t raw[49];
    CocoaPresentTicket t;
    if (test == 0) {
        memcpy(&before, &s, sizeof(s));
        for (int i = 0; i < 10000; ++i) {
            assert(!cocoa_present_flush(&s, NULL, 0, NULL, 0, NULL));
        }
        assert(!memcmp(&s, &before, sizeof(s)));
    } else if (test == 1 || test == 2) {
        t = start(&s, raw);
        if (test == 1) {
            cocoa_present_completed(&s, t, 4, false);
            cocoa_present_presented(&s, t, 0, 42.25);
        } else {
            cocoa_present_presented(&s, t, 0, 42.25);
            cocoa_present_completed(&s, t, 4, false);
        }
        check_complete(&s);
    } else if (test == 3) {
        t = start(&s, raw);
        cocoa_present_completed(&s, t, 4, false);
        cocoa_present_presented(&s, t, 0, 0);
        CocoaPresentWindow later = window; later.drawable_id = 100;
        assert(!cocoa_present_select(&s, 1, 1, &later).ordinal);
        assert(s.invalid && s.records[0].drawable_id == 0 && s.records[0].presented_time == 0);
    } else if (test == 4) {
        t = start(&s, raw);
        memcpy(&before, &s, sizeof(s));
        for (int i = 0; i < 10000; ++i) {
            assert(cocoa_present_flush(&s, raw, 48, hash, 2, &texture) == 1);
            assert(!cocoa_present_select(&s, 1, 1, &window).ordinal);
        }
        assert(s.records[0].draws_before_first_presented == 10001);
        before.records[0].draws_before_first_presented = 10001;
        assert(!memcmp(&s, &before, sizeof(s)) && t.ordinal == 1);
    } else if (test == 5) {
        t = start(&s, raw);
        CocoaPresentRecord first; memcpy(&first, &s.records[0], sizeof(first));
        CocoaPresentTexture next = texture; next.generation = 2;
        packet(raw, 201);
        assert(cocoa_present_flush(&s, raw, 48, hash, 4, &next) == 2);
        assert(!memcmp(&first, &s.records[0], sizeof(first)));
        cocoa_present_completed(&s, t, 4, false);
        cocoa_present_presented(&s, t, 0, 42.25);
        check_complete(&s);
    } else if (test == 6) {
        t = start(&s, raw);
        uint8_t foreign[32] = {8};
        cocoa_present_flush(&s, raw, 48, foreign, 2, &texture);
        assert(s.invalid && s.records[0].request_sha256[0] == 7 && t.ordinal == 1);
    } else if (test >= 7 && test <= 10) {
        packet(raw, 101);
        size_t bytes = test == 7 ? 47 : test == 8 ? 49 : 48;
        if (test == 9) { raw[20] = 1; }
        if (test == 10) { raw[44] = 1; }
        assert(!cocoa_present_flush(&s, raw, bytes, hash, 2, &texture));
        assert(s.invalid && s.record_count == 0);
    } else if (test == 11) {
        t = start(&s, raw); t.texture_generation = 2;
        cocoa_present_completed(&s, t, 4, false);
        assert(s.invalid && !s.records[0].completed);
    } else if (test == 12) {
        t = start(&s, raw); ++t.ticket_id;
        cocoa_present_presented(&s, t, 0, 42.25);
        assert(s.invalid && !s.records[0].presented);
    } else if (test == 13 || test == 14) {
        t = start(&s, raw);
        if (test == 13) {
            cocoa_present_completed(&s, t, 4, false);
            cocoa_present_completed(&s, t, 4, false);
        } else {
            cocoa_present_presented(&s, t, 0, 42.25);
            cocoa_present_presented(&s, t, 0, 42.25);
        }
        assert(s.loss);
    } else if (test == 15 || test == 16) {
        t = start(&s, raw);
        cocoa_present_completed(&s, t, test == 15 ? 5 : 4, test == 16);
        assert(s.invalid);
    } else if (test >= 17 && test <= 19) {
        packet(raw, 101);
        cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        CocoaPresentWindow hidden = window;
        if (test == 17) { hidden.visible = false; }
        if (test == 18) { hidden.miniaturized = true; }
        if (test == 19) { hidden.screen_present = false; }
        cocoa_present_select(&s, 1, 1, &hidden);
        assert(s.invalid);
    } else if (test == 20 || test == 21) {
        packet(raw, 101);
        assert(!cocoa_present_flush(&s, raw, 48, hash, test == 20 ? 4 : 8, &texture));
        assert(test == 20 ? s.loss : s.overflow);
    } else if (test == 22) {
        packet(raw, 101); cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        s.records[0].unavailable_count = UINT32_MAX;
        cocoa_present_unavailable(&s, 1, 1);
        assert(s.loss && s.records[0].unavailable_count == UINT32_MAX);
    } else if (test == 23) {
        t = start(&s, raw);
        cocoa_present_presented(&s, t, 0, NAN);
        assert(s.invalid && s.records[0].presented_time == 0);
    } else if (test == 24) {
        cocoa_present_unavailable(&s, 0, 0);
        packet(raw, 101); cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        for (int i = 0; i < 3; ++i) { cocoa_present_unavailable(&s, 1, 1); }
        t = cocoa_present_select(&s, 1, 1, &window);
        cocoa_present_completed(&s, t, 4, false);
        cocoa_present_presented(&s, t, 0, 42.25);
        check_complete(&s); assert(s.records[0].unavailable_count == 3);
    } else if (test == 25) {
        packet(raw, 101); cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        uint64_t current_generation = 1;
        cocoa_present_advance_generation(&s, &current_generation);
        /* An owned old read remains bound to its exact generation. */
        t = cocoa_present_select(&s, 1, 1, &window);
        assert(current_generation == 2 && t.texture_generation == 1);
        cocoa_present_completed(&s, t, 4, false);
        cocoa_present_presented(&s, t, 0, 42.25); check_complete(&s);
    } else if (test == 26) {
        uint64_t generation = UINT64_MAX;
        cocoa_present_advance_generation(&s, &generation);
        assert(s.overflow && generation == UINT64_MAX);
    } else if (test == 27) {
        packet(raw, 101); cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        CocoaPresentWindow hidden = window; hidden.occlusion_visible = false;
        cocoa_present_select(&s, 1, 1, &hidden); assert(s.invalid);
    } else if (test == 28) {
        packet(raw, 101); CocoaPresentTexture missing = {0};
        assert(!cocoa_present_flush(&s, raw, 48, hash, 2, &missing));
        assert(s.invalid && s.record_count == 0 &&
               s.first_failure_reason == COCOA_PRESENT_FAILURE_NO_NATIVE_TEXTURE);
    } else if (test == 29) {
        packet(raw, 101); raw[20] = 1;
        cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        assert(s.invalid && s.first_failure_reason == COCOA_PRESENT_FAILURE_RAW_FLUSH);
    } else if (test == 30) {
        packet(raw, 101); CocoaPresentTexture bad = texture; bad.x = bad.width + 1;
        cocoa_present_flush(&s, raw, 48, hash, 2, &bad);
        assert(s.invalid && s.first_failure_reason == COCOA_PRESENT_FAILURE_TEXTURE_GEOMETRY);
    } else if (test == 31) {
        packet(raw, 101); put32(raw + 32, 1);
        cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        assert(s.invalid && s.record_count == 0 &&
               s.first_failure_reason == COCOA_PRESENT_FAILURE_FLUSH_GEOMETRY);
    } else if (test == 32) {
        packet(raw, 101); raw[20] = 1;
        cocoa_present_flush(&s, raw, 48, hash, 2, &texture);
        cocoa_present_invalidate(&s, COCOA_PRESENT_FAILURE_CALLBACK);
        assert(s.invalid && s.first_failure_reason == COCOA_PRESENT_FAILURE_RAW_FLUSH);
    } else if (test == 33) {
        CocoaPresentTexture missing = {0};
        cocoa_present_flush(&s, NULL, 0, NULL, 0, &missing);
        assert(!s.invalid && !s.record_count && s.version == 3 &&
               s.first_failure_reason == COCOA_PRESENT_FAILURE_NONE);
    } else if (test == 34 || test == 35 || test == 36) {
        t = start(&s, raw);
        double time = test == 34 ? 42.25 : test == 35 ? INFINITY : -0.0;
        uint64_t actual = test == 34 ? 11 : 0, bits;
        memcpy(&bits, &time, sizeof(time));
        cocoa_present_presented(&s, t, actual, time);
        assert(s.invalid && s.first_failure_reason == COCOA_PRESENT_FAILURE_CALLBACK);
        assert(s.records[0].callback_drawable_id == actual && s.records[0].callback_time_bits == bits);
        assert(s.records[0].draws_before_first_presented == 1);
    } else if (test == 37) {
        t = start(&s, raw);
        cocoa_present_completed(&s, t, 4, false);
        CocoaPresentWindow later = window; later.drawable_id = 11;
        assert(!cocoa_present_select(&s, 1, 1, &later).ordinal);
        assert(s.records[0].draws_before_first_presented == 2 && s.records[0].drawable_id == 0);
        cocoa_present_presented(&s, t, 0, 42.25); check_complete(&s);
        before = s;
        for (int i = 0; i < 10000; ++i) {
            assert(!cocoa_present_select(&s, 1, 1, &later).ordinal);
        }
        assert(!memcmp(&s, &before, sizeof(s)));
    } else if (test == 38) {
        t = start(&s, raw);
        double time = NAN; uint64_t bits; memcpy(&bits, &time, sizeof(time));
        cocoa_present_presented(&s, t, 0, time);
        cocoa_present_presented(&s, t, 100, 42.25);
        assert(s.loss && s.first_failure_reason == COCOA_PRESENT_FAILURE_CALLBACK);
        assert(s.records[0].callback_drawable_id == 0 && s.records[0].callback_time_bits == bits);
        assert(s.records[0].draws_before_first_presented == 1);
    } else if (test == 39) {
        t = start(&s, raw);
        s.records[0].draws_before_first_presented = UINT32_MAX;
        assert(!cocoa_present_select(&s, 1, 1, &window).ordinal);
        assert(s.overflow && s.records[0].draws_before_first_presented == UINT32_MAX);
        assert(s.first_failure_reason == COCOA_PRESENT_FAILURE_TICKET);
    } else {
        assert(false);
    }
    return 0;
}
