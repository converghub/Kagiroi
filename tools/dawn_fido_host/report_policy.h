#ifndef DAWN_FIDO_REPORT_POLICY_H
#define DAWN_FIDO_REPORT_POLICY_H
#include <stdbool.h>
#include <stdint.h>

#define HID_REPORT_BYTES 64
#define FIDO_CHANNEL_LIMIT 16

struct hid_channel {
    uint32_t id;
    unsigned pending_bytes;
    unsigned next_continuation;
    unsigned staged_length;
    uint8_t staged[57 + 128 * 59];
    // No request or response payload is retained by the assertion observer.
    uint8_t assertion_command;
    uint8_t response_sequence;
    unsigned response_remaining;
    uint16_t response_tail;
};

struct report_policy {
    struct hid_channel channels[FIDO_CHANNEL_LIMIT];
    uint8_t init_nonce[8];
    bool awaiting_init;
};

typedef bool (*hid_writer)(void *, const uint8_t report[HID_REPORT_BYTES]);
int deliver_guest_report(struct report_policy *, const uint8_t report[HID_REPORT_BYTES], hid_writer,
                         void *);
bool belongs_to_guest(struct report_policy *, const uint8_t report[HID_REPORT_BYTES]);
// Call only after the entire input report was delivered to this guest's transport.
bool completed_assertion(struct report_policy *, const uint8_t report[HID_REPORT_BYTES]);
#endif
