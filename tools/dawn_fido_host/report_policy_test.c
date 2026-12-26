#include "report_policy.h"
#include <assert.h>
#include <string.h>

static bool count_write(void *context, const uint8_t frame[HID_REPORT_BYTES]) {
    (void)frame;
    ++*(unsigned *)context;
    return true;
}

static bool failed_write(void *context, const uint8_t frame[HID_REPORT_BYTES]) {
    (void)context;
    (void)frame;
    return false;
}

static void assertions(struct report_policy *policy) {
    unsigned writes = 0;
    uint8_t request[64] = {0, 0, 0, 1, 0x90, 0, 2, 2, 0xa0};
    uint8_t reply[64] = {0, 0, 0, 1, 0x90, 0, 140, 0, 0xa2};
    uint8_t part[64] = {0, 0, 0, 1, 0};
    uint8_t keepalive[64] = {0, 0, 0, 1, 0xbb, 0, 1, 2};
    assert(!completed_assertion(policy, reply));
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, keepalive));
    reply[3] = 2;
    assert(!completed_assertion(policy, reply));
    reply[3] = 1;
    assert(!completed_assertion(policy, reply));
    assert(!completed_assertion(policy, part));
    part[4] = 1;
    assert(completed_assertion(policy, part));
    assert(!completed_assertion(policy, part));

    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, reply));
    assert(!completed_assertion(policy, part)); // missing continuation zero
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    reply[6] = 3;
    reply[7] = 0x2e; // CTAP2_ERR_NO_CREDENTIALS
    assert(!completed_assertion(policy, reply));
    reply[7] = 0;
    assert(!completed_assertion(policy, reply));
    request[7] = 4; // GetInfo also returns a CBOR map
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, reply));
    request[7] = 2;
    assert(deliver_guest_report(policy, request, failed_write, NULL) == -5);
    assert(!completed_assertion(policy, reply));

    request[4] = 0x83;
    request[6] = 4;
    request[7] = 0;
    request[8] = 2;
    request[9] = 7; // check-only, not a signature
    reply[4] = 0x83;
    reply[6] = 58;
    reply[7] = 1;
    reply[63] = 0x90;
    part[4] = part[5] = 0;
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, reply));
    assert(!completed_assertion(policy, part));
    request[9] = 3;
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, reply));
    part[5] = 1; // failure status 0x9001
    assert(!completed_assertion(policy, part));
    part[5] = 0;
    assert(deliver_guest_report(policy, request, count_write, &writes) == 0);
    assert(!completed_assertion(policy, reply));
    assert(completed_assertion(policy, part));
}

int main(void) {
    struct report_policy policy = {0};
    unsigned writes = 0;
    uint8_t init[64] = {255, 255, 255, 255, 0x86, 0, 8, 1, 2, 3, 4, 5, 6, 7, 8};
    uint8_t answer[64];
    memcpy(answer, init, 64);
    answer[6] = 17;
    answer[18] = 1;
    answer[19] = 2;
    assert(deliver_guest_report(&policy, init, count_write, &writes) == 0 && writes == 1);
    answer[7]++;
    assert(!belongs_to_guest(&policy, answer));
    answer[7]--;
    assert(belongs_to_guest(&policy, answer));
    assert(!belongs_to_guest(&policy, answer));
    uint8_t report[64] = {0, 0, 0, 1, 0x90, 0, 1, 4};
    assert(deliver_guest_report(&policy, report, count_write, &writes) == 0 && writes == 2);
    report[3] = 2;
    assert(deliver_guest_report(&policy, report, count_write, &writes) < 0);
    report[3] = 1;
    report[7] = 7;
    assert(deliver_guest_report(&policy, report, count_write, &writes) < 0 && writes == 2);
    // A canonical clientPIN GetKeyAgreement uses protocol=2, subCommand=2.
    uint8_t pin[] = {6, 0xa2, 1, 2, 2, 2};
    report[6] = sizeof(pin);
    memcpy(report + 7, pin, sizeof(pin));
    assert(deliver_guest_report(&policy, report, count_write, &writes) == 0 && writes == 3);
    report[12] = 4;
    assert(deliver_guest_report(&policy, report, count_write, &writes) < 0 && writes == 3);
    // Complete a multi-packet map before admitting a single physical write.
    uint8_t body[67] = {6, 0xa3, 1, 2, 2, 9, 10, 0x58, 58};
    report[6] = sizeof(body);
    memcpy(report + 7, body, 57);
    assert(deliver_guest_report(&policy, report, count_write, &writes) == 0 && writes == 3);
    report[4] = 0;
    memcpy(report + 5, body + 57, sizeof(body) - 57);
    assert(deliver_guest_report(&policy, report, count_write, &writes) == 0 && writes == 5);
    assert(deliver_guest_report(&policy, report, count_write, &writes) < 0 && writes == 5);
    assertions(&policy);
    return 0;
}
