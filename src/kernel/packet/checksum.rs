use super::PacketTuple;
use std::net::Ipv4Addr;

#[inline]
pub(super) fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

#[inline]
fn sum_ones_complement(bytes: &[u8]) -> u64 {
    let mut sum = 0u64;
    let (chunks, rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        sum += u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
        sum += u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
    }
    let (pairs, tail) = rest.as_chunks::<2>();
    for pair in pairs {
        sum += u16::from_be_bytes(*pair) as u64;
    }
    if let [last] = tail {
        sum += (*last as u64) << 8;
    }
    sum
}

#[inline]
fn fold_checksum(mut sum: u64) -> u16 {
    sum = (sum & 0xffff_ffff) + (sum >> 32);
    sum = (sum & 0xffff) + (sum >> 16);
    sum = (sum & 0xffff) + (sum >> 16);
    !(sum as u16)
}

#[inline]
pub(in crate::kernel) fn checksum(bytes: &[u8]) -> u16 {
    fold_checksum(sum_ones_complement(bytes))
}

#[inline]
pub(super) fn ipv4_header_valid(header: &[u8]) -> bool {
    if header.len() == 20 {
        let sum = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64
            + u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as u64
            + u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as u64
            + u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as u64
            + u32::from_be_bytes([header[16], header[17], header[18], header[19]]) as u64;
        return fold_checksum(sum) == 0;
    }
    checksum(header) == 0
}

#[inline]
pub(super) fn decrement_ttl_checksum(old: u16) -> u16 {
    let sum = old as u32 + 0x0100;
    let folded = ((sum & 0xffff) + (sum >> 16)) as u16;
    if folded == 0xffff {
        0
    } else {
        folded
    }
}

#[inline]
pub(super) fn rewrite_ipv4_checksum(
    old: u16,
    old_src: Ipv4Addr,
    old_dst: Ipv4Addr,
    new_src: Ipv4Addr,
    new_dst: Ipv4Addr,
) -> u16 {
    let sum = (!old) as u64
        + (!u32::from(old_src)) as u64
        + (!u32::from(old_dst)) as u64
        + u32::from(new_src) as u64
        + u32::from(new_dst) as u64;
    fold_checksum(sum)
}

#[inline]
pub(in crate::kernel) fn transport_checksum(
    src: Ipv4Addr,
    dst: Ipv4Addr,
    proto: u8,
    segment: &[u8],
) -> u16 {
    let pseudo =
        u32::from(src) as u64 + u32::from(dst) as u64 + proto as u64 + segment.len() as u64;
    fold_checksum(pseudo + sum_ones_complement(segment))
}

#[inline]
pub(super) fn transport_valid(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, segment: &[u8]) -> bool {
    transport_checksum(src, dst, proto, segment) == 0
}

#[inline]
pub(super) fn rewrite_transport_checksum(old: u16, before: PacketTuple, after: PacketTuple) -> u16 {
    let sum = (!old) as u64
        + (!u32::from(before.src)) as u64
        + (!u32::from(before.dst)) as u64
        + (!before.src_port) as u64
        + (!before.dst_port) as u64
        + u32::from(after.src) as u64
        + u32::from(after.dst) as u64
        + after.src_port as u64
        + after.dst_port as u64;
    fold_checksum(sum)
}
