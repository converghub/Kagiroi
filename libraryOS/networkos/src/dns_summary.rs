use crate::serial_println;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DnsUdpPayloadSummary {
    pub(crate) qr: u8,
    pub(crate) rcode: u8,
    pub(crate) qdcount: u16,
    pub(crate) ancount: u16,
    pub(crate) nscount: u16,
    pub(crate) arcount: u16,
    pub(crate) qtype: u16,
    pub(crate) qclass: u16,
    pub(crate) question_digest_prefix: u64,
    pub(crate) payload_digest_prefix: u64,
}

fn dns_read_be16(payload: &[u8], offset: usize) -> Option<u16> {
    let bytes = payload.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn digest_prefix_u64(payload: &[u8]) -> u64 {
    let digest = Sha256::digest(payload);
    u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

fn dns_question_wire_end(payload: &[u8], start: usize) -> Option<usize> {
    let mut idx = start;
    loop {
        let len = *payload.get(idx)?;
        if len & 0xc0 == 0xc0 {
            payload.get(idx.checked_add(1)?)?;
            return idx.checked_add(2);
        }
        idx = idx.checked_add(1)?;
        if len == 0 {
            return Some(idx);
        }
        idx = idx.checked_add(len as usize)?;
        if idx > payload.len() {
            return None;
        }
    }
}

pub(crate) fn summarize_dns_udp_payload(payload: &[u8]) -> Option<DnsUdpPayloadSummary> {
    if payload.len() < 12 {
        return None;
    }
    let flags = dns_read_be16(payload, 2)?;
    let qdcount = dns_read_be16(payload, 4)?;
    let ancount = dns_read_be16(payload, 6)?;
    let nscount = dns_read_be16(payload, 8)?;
    let arcount = dns_read_be16(payload, 10)?;
    let mut qtype = 0;
    let mut qclass = 0;
    let mut question_digest_prefix = 0;
    if qdcount > 0
        && let Some(question_end) = dns_question_wire_end(payload, 12)
        && let (Some(parsed_qtype), Some(parsed_qclass), Some(question)) = (
            dns_read_be16(payload, question_end),
            dns_read_be16(payload, question_end.checked_add(2)?),
            payload.get(12..question_end),
        )
    {
        qtype = parsed_qtype;
        qclass = parsed_qclass;
        question_digest_prefix = digest_prefix_u64(question);
    }
    Some(DnsUdpPayloadSummary {
        qr: ((flags & 0x8000) != 0) as u8,
        rcode: (flags & 0x000f) as u8,
        qdcount,
        ancount,
        nscount,
        arcount,
        qtype,
        qclass,
        question_digest_prefix,
        payload_digest_prefix: digest_prefix_u64(payload),
    })
}

pub(crate) fn trace_dns_udp_payload_summary(
    route: &str,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) {
    if src_port != 53 && dst_port != 53 {
        return;
    }
    let Some(summary) = summarize_dns_udp_payload(payload) else {
        return;
    };
    serial_println!(
        "[NET][dns-payload] route={} src_port={} dst_port={} payload_len={} qr={} rcode={} qdcount={} ancount={} nscount={} arcount={} qtype={} qclass={} question_digest={:016x} payload_digest={:016x} acceptance_eligible=0 release_proof=0",
        route,
        src_port,
        dst_port,
        payload.len(),
        summary.qr,
        summary.rcode,
        summary.qdcount,
        summary.ancount,
        summary.nscount,
        summary.arcount,
        summary.qtype,
        summary.qclass,
        summary.question_digest_prefix,
        summary.payload_digest_prefix
    );
}

pub(crate) fn trace_dns_udp_query_summary(
    route: &str,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) {
    if dst_port != 53 {
        return;
    }
    let Some(summary) = summarize_dns_udp_payload(payload) else {
        return;
    };
    if summary.qr != 0 {
        return;
    }
    serial_println!(
        "[NET][dns-query] route={} src_port={} dst_port={} payload_len={} qr={} qdcount={} qtype={} qclass={} question_digest={:016x} payload_digest={:016x} acceptance_eligible=0 release_proof=0",
        route,
        src_port,
        dst_port,
        payload.len(),
        summary.qr,
        summary.qdcount,
        summary.qtype,
        summary.qclass,
        summary.question_digest_prefix,
        summary.payload_digest_prefix
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn build_test_dns_response(flags: u16, ancount: u16, qtype: u16) -> Vec<u8> {
        let mut payload = vec![
            0x12, 0x34, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e',
            3, b'c', b'o', b'm', 0, 0, 0, 0, 1,
        ];
        let flags = flags.to_be_bytes();
        payload[2] = flags[0];
        payload[3] = flags[1];
        let ancount = ancount.to_be_bytes();
        payload[6] = ancount[0];
        payload[7] = ancount[1];
        let qtype = qtype.to_be_bytes();
        let qtype_offset = payload.len() - 4;
        payload[qtype_offset] = qtype[0];
        payload[qtype_offset + 1] = qtype[1];
        payload
    }

    #[test]
    fn dns_udp_payload_summary_records_response_boundary_without_name_text() {
        let payload = build_test_dns_response(0x8183, 0, 1);
        let summary = summarize_dns_udp_payload(&payload).expect("dns summary");

        assert_eq!(summary.qr, 1);
        assert_eq!(summary.rcode, 3);
        assert_eq!(summary.qdcount, 1);
        assert_eq!(summary.ancount, 0);
        assert_eq!(summary.qtype, 1);
        assert_eq!(summary.qclass, 1);
        assert_ne!(summary.question_digest_prefix, 0);
        assert_ne!(summary.payload_digest_prefix, 0);
    }

    #[test]
    fn dns_udp_payload_summary_keeps_header_when_no_question_is_declared() {
        let payload = [0u8; 13];
        let summary = summarize_dns_udp_payload(&payload).expect("header-only dns summary");

        assert_eq!(summary.qdcount, 0);
        assert_eq!(summary.qtype, 0);
        assert_eq!(summary.qclass, 0);
        assert_eq!(summary.question_digest_prefix, 0);
        assert_ne!(summary.payload_digest_prefix, 0);
    }

    #[test]
    fn dns_udp_payload_summary_records_header_when_question_is_incomplete() {
        let mut payload = [0u8; 13];
        payload[2] = 0x81;
        payload[3] = 0x83;
        payload[5] = 1;

        let summary = summarize_dns_udp_payload(&payload).expect("header-only dns summary");

        assert_eq!(summary.qr, 1);
        assert_eq!(summary.rcode, 3);
        assert_eq!(summary.qdcount, 1);
        assert_eq!(summary.qtype, 0);
        assert_eq!(summary.qclass, 0);
        assert_eq!(summary.question_digest_prefix, 0);
        assert_ne!(summary.payload_digest_prefix, 0);
    }

    #[test]
    fn dns_udp_query_summary_uses_same_parser_without_answer_promotion() {
        let payload = build_test_dns_response(0x0100, 0, 28);
        let summary = summarize_dns_udp_payload(&payload).expect("dns query summary");

        assert_eq!(summary.qr, 0);
        assert_eq!(summary.qdcount, 1);
        assert_eq!(summary.ancount, 0);
        assert_eq!(summary.qtype, 28);
        assert_eq!(summary.qclass, 1);
        assert_eq!(summary.question_digest_prefix, 0x902e_9c46_4fa4_3fca);
        assert_eq!(summary.payload_digest_prefix, 0x4a30_6fcb_0965_32e0);
    }
}
