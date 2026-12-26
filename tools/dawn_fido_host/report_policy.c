#include "report_policy.h"
#include <stddef.h>
#include <string.h>

static uint32_t channel_id(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3];
}

static struct hid_channel *lookup(struct report_policy *policy, uint32_t id) {
    if (id == 0 || id == UINT32_MAX)
        return NULL;
    for (unsigned i = 0; i < FIDO_CHANNEL_LIMIT; ++i)
        if (policy->channels[i].id == id)
            return &policy->channels[i];
    return NULL;
}

struct cbor_reader {
    const uint8_t *p, *end;
};

static bool item_header(struct cbor_reader *r, unsigned *major, uint64_t *value) {
    if (r->p == r->end)
        return false;
    uint8_t h = *r->p++;
    *major = h >> 5;
    h &= 31;
    if (h < 24) {
        *value = h;
        return true;
    }
    if (h > 27)
        return false;
    unsigned bytes = 1U << (h - 24);
    if ((size_t)(r->end - r->p) < bytes)
        return false;
    uint64_t n = 0;
    for (unsigned i = 0; i < bytes; ++i)
        n = (n << 8) | *r->p++;
    *value = n;
    return n >= ((uint64_t[]){24, 256, 65536, UINT64_C(4294967296)})[h - 24];
}

static bool skip_item(struct cbor_reader *r, unsigned depth) {
    unsigned type;
    uint64_t n;
    if (depth == 0 || !item_header(r, &type, &n))
        return false;
    switch (type) {
    case 0:
    case 1:
        return true;
    case 2:
    case 3:
        if (n > (uint64_t)(r->end - r->p))
            return false;
        r->p += n;
        return true;
    case 4:
    case 5:
        if (n > (uint64_t)(r->end - r->p))
            return false;
        for (uint64_t i = 0; i < n; ++i)
            if (!skip_item(r, depth - 1) || (type == 5 && !skip_item(r, depth - 1)))
                return false;
        return true;
    case 7:
        return n == 20 || n == 21 || n == 22;
    default:
        return false;
    }
}

// Inspect the complete request before any clientPIN fragments reach the key.
// Strict ordering excludes duplicate or conflicting subcommands.
static bool login_pin_operation(const uint8_t *body, size_t length) {
    struct cbor_reader r = {body, body + length};
    unsigned type;
    uint64_t entries, previous = 0, subcommand = 0;
    if (!item_header(&r, &type, &entries) || type != 5 || entries > 16)
        return false;
    for (uint64_t i = 0; i < entries; ++i) {
        uint64_t key;
        if (!item_header(&r, &type, &key) || type != 0 || key <= previous)
            return false;
        previous = key;
        if (key == 2) {
            if (!item_header(&r, &type, &subcommand) || type != 0)
                return false;
        } else if (!skip_item(&r, 8))
            return false;
    }
    if (r.p != r.end)
        return false;
    switch (subcommand) {
    case 1:
    case 2:
    case 5:
    case 6:
    case 7:
    case 9:
        return true;
    default:
        return false;
    }
}

static bool login_command(uint8_t cmd, const uint8_t *body, size_t length) {
    switch (cmd) {
    case 0x81:
        return true; // PING
    case 0x86:
        return length == 8; // channel resynchronization
    case 0x88:
    case 0x91:
        return length == 0; // WINK, CANCEL
    case 0x83:              // U2F AUTHENTICATE or VERSION
        return length >= 4 && body[0] == 0 && (body[1] == 2 || body[1] == 3);
    case 0x90: // CTAP2 CBOR
        if (length < 1)
            return false;
        switch (body[0]) {
        case 2:
        case 4:
        case 8:
        case 0x0b: // assertion, info, next assertion, select
            return true;
        case 6:
            return true; // The complete clientPIN map is inspected before transmission.
        default:
            return false;
        }
    default:
        return false;
    }
}

static void discard(struct hid_channel *ch) {
    volatile uint8_t *p = ch->staged;
    for (unsigned i = 0; i < ch->staged_length; ++i)
        p[i] = 0;
    ch->staged_length = ch->pending_bytes = ch->next_continuation = 0;
}

static int flush_pin(struct hid_channel *ch, hid_writer write_report, void *context) {
    unsigned n = ch->staged_length;
    int status = -1;
    if (n > 1 && login_pin_operation(ch->staged + 1, n - 1)) {
        uint8_t packet[HID_REPORT_BYTES] = {(uint8_t)(ch->id >> 24),
                                            (uint8_t)(ch->id >> 16),
                                            (uint8_t)(ch->id >> 8),
                                            (uint8_t)ch->id,
                                            0x90,
                                            (uint8_t)(n >> 8),
                                            (uint8_t)n};
        unsigned used = n < 57 ? n : 57;
        memcpy(packet + 7, ch->staged, used);
        bool ok = write_report(context, packet);
        for (unsigned seq = 0; ok && used < n; ++seq) {
            packet[4] = (uint8_t)seq;
            unsigned next = n - used < 59 ? n - used : 59;
            memset(packet + 5, 0, 59);
            memcpy(packet + 5, ch->staged + used, next);
            ok = write_report(context, packet);
            used += next;
        }
        volatile uint8_t *v = packet;
        for (unsigned i = 0; i < sizeof(packet); ++i)
            v[i] = 0;
        status = ok ? 0 : -5;
    }
    discard(ch);
    return status;
}

int deliver_guest_report(struct report_policy *p, const uint8_t r[HID_REPORT_BYTES],
                         hid_writer write_report, void *context) {
    uint32_t id = channel_id(r);
    uint8_t command = r[4];
    unsigned length = ((unsigned)r[5] << 8) | r[6];
    if (id == UINT32_MAX) {
        if (command != 0x86 || length != 8)
            return -1;
        memcpy(p->init_nonce, r + 7, 8);
        p->awaiting_init = true;
        return write_report(context, r) ? 0 : -5;
    }
    struct hid_channel *ch = lookup(p, id);
    if (!ch)
        return -1;
    if ((command & 0x80) == 0) {
        if (!ch->pending_bytes || ch->next_continuation != command) {
            discard(ch);
            ch->assertion_command = 0;
            return -1;
        }
        unsigned next = ch->pending_bytes < 59 ? ch->pending_bytes : 59;
        ++ch->next_continuation;
        ch->pending_bytes -= next;
        if (ch->staged_length) {
            memcpy(ch->staged + ch->staged_length, r + 5, next);
            ch->staged_length += next;
            return ch->pending_bytes ? 0 : flush_pin(ch, write_report, context);
        }
    } else {
        discard(ch);
        ch->assertion_command = 0;
        ch->response_remaining = 0;
        if (length > sizeof(ch->staged) || !login_command(command, r + 7, length))
            return -1;
        unsigned first = length < 57 ? length : 57;
        ch->pending_bytes = length - first;
        if (command == 0x90 && r[7] == 6) {
            memcpy(ch->staged, r + 7, first);
            ch->staged_length = first;
            return ch->pending_bytes ? 0 : flush_pin(ch, write_report, context);
        }
        // CTAP2 getAssertion, or U2F AUTHENTICATE with user presence enforced.
        // A check-only U2F request and authenticatorGetInfo cannot produce this event.
        if ((command == 0x90 && r[7] == 2) ||
            (command == 0x83 && r[8] == 2 && r[9] == 3))
            ch->assertion_command = command;
    }
    if (write_report(context, r))
        return 0;
    ch->assertion_command = 0;
    return -5;
}

bool completed_assertion(struct report_policy *p, const uint8_t r[HID_REPORT_BYTES]) {
    struct hid_channel *ch = lookup(p, channel_id(r));
    if (!ch || !ch->assertion_command || ch->pending_bytes)
        return false;
    unsigned length;
    const uint8_t *body;
    if (r[4] & 0x80) {
        if (r[4] == 0xbb && r[5] == 0 && r[6] == 1) // CTAPHID_KEEPALIVE
            return false;
        length = ((unsigned)r[5] << 8) | r[6];
        body = r + 7;
        // A successful CTAP2 response starts with status zero and the assertion map.
        // A U2F response has a presence flag, counter, signature and two-byte status.
        if (r[4] != ch->assertion_command || ch->response_remaining ||
            length > sizeof(ch->staged) ||
            (r[4] == 0x90 && (length < 3 || body[0] || (body[1] >> 5) != 5)) ||
            (r[4] == 0x83 && (length < 8 || !(body[0] & 1)))) {
            ch->assertion_command = 0;
            return false;
        }
        ch->response_sequence = 0;
        ch->response_remaining = length;
        ch->response_tail = 0;
        if (length > 57)
            length = 57;
    } else {
        if (!ch->response_remaining || r[4] != ch->response_sequence++) {
            ch->assertion_command = 0;
            return false;
        }
        body = r + 5;
        length = ch->response_remaining < 59 ? ch->response_remaining : 59;
    }
    if (ch->assertion_command == 0x83) {
        // Read only the last two wire positions, even when they cross a report boundary.
        if (ch->response_remaining - length == 1)
            ch->response_tail = (uint16_t)body[length - 1] << 8;
        if (ch->response_remaining == length) {
            if (length >= 2)
                ch->response_tail = (uint16_t)body[length - 2] << 8;
            ch->response_tail |= body[length - 1];
        }
    }
    ch->response_remaining -= length;
    if (ch->response_remaining)
        return false;
    bool ok = ch->assertion_command == 0x90 || ch->response_tail == 0x9000;
    ch->assertion_command = 0;
    ch->response_tail = 0;
    return ok;
}

bool belongs_to_guest(struct report_policy *p, const uint8_t r[HID_REPORT_BYTES]) {
    uint32_t id = channel_id(r);
    if (id != UINT32_MAX)
        return lookup(p, id) != NULL;
    if (!p->awaiting_init || r[4] != 0x86 || r[5] != 0 || r[6] != 17 ||
        memcmp(r + 7, p->init_nonce, 8) != 0)
        return false;
    p->awaiting_init = false;
    id = channel_id(r + 15);
    if (!id || id == UINT32_MAX || lookup(p, id))
        return false;
    for (unsigned i = 0; i < FIDO_CHANNEL_LIMIT; ++i) {
        if (!p->channels[i].id) {
            p->channels[i].id = id;
            return true;
        }
    }
    return false;
}
