use super::PacketTuple;
use std::net::Ipv4Addr;

pub(super) fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}
fn sum_ones_complement(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in bytes.as_chunks::<2>().0 {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    if !bytes.len().is_multiple_of(2) {
        sum += (bytes[bytes.len() - 1] as u32) << 8;
    }
    sum
}
fn fold_checksum(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}
pub(in crate::kernel) fn checksum(bytes: &[u8]) -> u16 {
    fold_checksum(sum_ones_complement(bytes))
}
pub(in crate::kernel) fn transport_checksum(
    src: Ipv4Addr,
    dst: Ipv4Addr,
    proto: u8,
    segment: &[u8],
) -> u16 {
    let s = src.octets();
    let d = dst.octets();
    let len = (segment.len() as u16).to_be_bytes();
    let pseudo = [
        s[0], s[1], s[2], s[3], d[0], d[1], d[2], d[3], 0, proto, len[0], len[1],
    ];
    fold_checksum(sum_ones_complement(&pseudo) + sum_ones_complement(segment))
}
pub(super) fn transport_valid(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, segment: &[u8]) -> bool {
    transport_checksum(src, dst, proto, segment) == 0
}

pub(super) fn rewrite_transport_checksum(old: u16, before: PacketTuple, after: PacketTuple) -> u16 {
    let words = |tuple: PacketTuple| {
        let s = tuple.src.octets();
        let d = tuple.dst.octets();
        [
            u16::from_be_bytes([s[0], s[1]]),
            u16::from_be_bytes([s[2], s[3]]),
            u16::from_be_bytes([d[0], d[1]]),
            u16::from_be_bytes([d[2], d[3]]),
            tuple.src_port,
            tuple.dst_port,
        ]
    };
    let mut sum = (!old) as u32;
    for (old, new) in words(before).into_iter().zip(words(after)) {
        sum += (!old) as u32 + new as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}
