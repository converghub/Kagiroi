/* Host fixtures of the production observer; these do not perform GPU work. */
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <epoxy/gl.h>
#include "vrend/vrend_native_observation.h"

static int changed_identity;
static char native_context, native_sync, foreign_sync;
static struct virgl_native_snapshot_v1 snapshot(void)
{
    struct virgl_native_snapshot_v1 p;
    assert(vrend_native_observation_snapshot(&p) == 0);
    return p;
}
static int capture(void *opaque, void *context, struct virgl_native_identity_v1 *p)
{
    (void)opaque;
    assert(context == &native_context);
    /* A getter inside this callback verifies that the observer lock is free. */
    struct virgl_native_snapshot_v1 before = snapshot();
    assert(before.initialized);
    p->version = 1; p->observed_mask = 255;
    p->context_cookie = changed_identity ? 99 : 1;
    p->display_cookie = 2; p->metal_registry_id = 3;
    strcpy(p->metal_device_name, "fixture"); strcpy(p->gl_vendor, "fixture");
    strcpy(p->gl_renderer, "fixture"); strcpy(p->gl_version, "fixture");
    strcpy(p->egl_vendor, "fixture");
    return 0;
}
static void put32(uint8_t *p, uint32_t v)
{
    for (unsigned i = 0; i < 4; ++i) p[i] = (uint8_t)(v >> (i * 8));
}
static uint64_t begin(uint32_t fence, int malformed)
{
    uint8_t packet[84] = {0}, digest[32] = {1};
    uint32_t body[13] = {8u | 12u << 16, 0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0};
    put32(packet, 0x207); put32(packet + 4, 1); put32(packet + 8, fence);
    put32(packet + 16, 2); put32(packet + 24, 52);
    memcpy(packet + 32, body, sizeof(body));
    if (malformed) packet[40] ^= 1;
    return vrend_native_observation_submit_begin(2, body, 13, packet, sizeof(packet), digest);
}
static void submit(uint32_t fence)
{
    uint64_t token = begin(fence, 0);
    assert(token); vrend_native_observation_draw(2, &native_context);
    vrend_native_observation_submit_end(token, 0);
}
static void complete(uint32_t fence)
{
    submit(fence); vrend_native_observation_fence_create(fence, &native_sync, 1);
    vrend_native_observation_wait(fence, &native_sync, 1, GL_CONDITION_SATISFIED);
    vrend_native_observation_retired(2, fence);
}
int main(int argc, char **argv)
{
    assert(argc == 2);
    int test = atoi(argv[1]);
    assert(vrend_native_observation_init(capture, NULL, "/machine/peripheral/video0/virtio-backend") == 0);
    if (test == 0 || test == 12 || test == 13) {
        for (uint32_t f = 1; f <= 6; ++f) complete(f);
        struct virgl_native_snapshot_v1 a = snapshot(), b = snapshot();
        assert(a.record_count == 6 && !a.invalid && !memcmp(&a, &b, sizeof(a)));
        for (unsigned i = 0; i < 6; ++i) assert(a.draws[i].status == VIRGL_NATIVE_COMPLETE);
        if (test == 12) {
            assert(!begin(7, 0)); b = snapshot(); assert(b.overflow && b.invalid && b.record_count == 6);
        } else if (test == 13) {
            vrend_native_observation_retired(2, 1); b = snapshot(); assert(b.invalid);
        }
        b = snapshot(); assert(!memcmp(a.draws, b.draws, sizeof(a.draws)));
        return 0;
    }
    if (test == 1) {
        uint64_t token = begin(1, 0); assert(token); vrend_native_observation_submit_end(token, 0);
    } else if (test == 2) {
        assert(!begin(1, 1)); assert(snapshot().invalid); return 0;
    } else if (test == 3) {
        uint64_t token = begin(1, 0); assert(token); vrend_native_observation_draw(3, &native_context);
        vrend_native_observation_submit_end(token, 0);
    } else {
        submit(1);
        if (test == 9) changed_identity = 1;
        vrend_native_observation_fence_create(1, &native_sync, test == 10 ? 2 : 1);
        if (test == 4) vrend_native_observation_wait(1, &native_sync, 1, GL_WAIT_FAILED);
        if (test == 5 || test == 8) vrend_native_observation_wait(1, &native_sync, 1, GL_TIMEOUT_EXPIRED);
        if (test == 7) vrend_native_observation_wait(1, &foreign_sync, 1, GL_CONDITION_SATISFIED);
        if (test == 8 || test == 11 || test == 14)
            vrend_native_observation_wait(1, &native_sync, 1, GL_ALREADY_SIGNALED);
        vrend_native_observation_retired(test == 14 ? 3 : 2, test == 11 ? 99 : 1);
    }
    struct virgl_native_snapshot_v1 p = snapshot();
    assert(p.record_count == 1);
    if (test == 8) assert(p.draws[0].status == VIRGL_NATIVE_COMPLETE && !p.invalid);
    else assert(p.draws[0].status != VIRGL_NATIVE_COMPLETE);
    return 0;
}
