//! Zero-copy IPv4 validation, transport parsing and incremental packet rewriting.
mod checksum;

#[cfg(test)]
pub(super) use checksum::{checksum, transport_checksum};
use checksum::{
    decrement_ttl_checksum, ipv4_header_valid, read_u16, rewrite_ipv4_checksum,
    rewrite_transport_checksum, transport_valid,
};
use std::net::Ipv4Addr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransportProtocol {
    Tcp,
    Udp,
}

impl TransportProtocol {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "tcp" => Some(Self::Tcp),
            "udp" => Some(Self::Udp),
            _ => None,
        }
    }
    pub(super) const fn number(self) -> u8 {
        match self {
            Self::Tcp => 6,
            Self::Udp => 17,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PacketTuple {
    pub src: Ipv4Addr,
    pub src_port: u16,
    pub dst: Ipv4Addr,
    pub dst_port: u16,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::kernel) struct TcpSegment {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
    pub payload_len: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ConnectionEvent {
    Tcp(TcpSegment),
    Udp,
}

impl ConnectionEvent {
    #[inline]
    pub(super) const fn protocol(self) -> TransportProtocol {
        match self {
            Self::Tcp(_) => TransportProtocol::Tcp,
            Self::Udp => TransportProtocol::Udp,
        }
    }
    #[inline]
    pub(super) const fn starts_new_tcp(self) -> bool {
        matches!(self, Self::Tcp(s) if s.flags & 2 != 0 && s.flags & 16 == 0)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum FlowKind {
    Connection {
        tuple: PacketTuple,
        event: ConnectionEvent,
    },
    /// ICMP errors can use an existing mapping, but cannot create or refresh one.
    Related {
        protocol: TransportProtocol,
        quoted: PacketTuple,
        quote_ihl: u8,
    },
    Stateless,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum RewritePlan {
    Keep,
    Transport(PacketTuple),
    Related {
        original: PacketTuple,
        sender: Ipv4Addr,
        recipient: Ipv4Addr,
    },
}

#[derive(Clone, Copy, Debug)]
pub(in crate::kernel) struct TransportUndo {
    src: Ipv4Addr,
    dst: Ipv4Addr,
    src_port: u16,
    dst_port: u16,
    ip_checksum: u16,
    transport_checksum: u16,
    checksum_at: u8,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::kernel) struct PacketMeta {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub ihl: u8,
    pub protocol: u8,
    pub flow: FlowKind,
}

impl PacketMeta {
    #[inline]
    pub(in crate::kernel) fn dst_port(self) -> Option<u16> {
        match self.flow {
            FlowKind::Connection { tuple, .. } => Some(tuple.dst_port),
            _ => None,
        }
    }
    #[cfg(test)]
    pub(in crate::kernel) fn src_port(self) -> Option<u16> {
        match self.flow {
            FlowKind::Connection { tuple, .. } => Some(tuple.src_port),
            _ => None,
        }
    }
}

#[derive(Debug)]
enum PacketBuf<'a> {
    Borrowed(&'a mut [u8]),
    Owned(Vec<u8>),
}

impl PacketBuf<'_> {
    #[inline]
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Borrowed(slice) => slice,
            Self::Owned(vec) => vec,
        }
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [u8] {
        match self {
            Self::Borrowed(slice) => slice,
            Self::Owned(vec) => vec,
        }
    }
    fn into_owned(self) -> Vec<u8> {
        match self {
            Self::Borrowed(slice) => slice.to_vec(),
            Self::Owned(vec) => vec,
        }
    }
}

#[derive(Debug)]
pub(in crate::kernel) struct Packet<'a> {
    bytes: PacketBuf<'a>,
    meta: PacketMeta,
}

impl<'a> Packet<'a> {
    /// Zero-copy validation directly over a caller-owned mutable buffer.
    #[inline]
    pub(in crate::kernel) fn validate_in_place(
        bytes: &'a mut [u8],
        assigned_ip: Ipv4Addr,
    ) -> Option<Self> {
        let meta = parse_meta(bytes, Some(assigned_ip))?;
        decrement_ttl_slice(bytes);
        Some(Self {
            bytes: PacketBuf::Borrowed(bytes),
            meta,
        })
    }

    /// Zero-copy validation taking ownership of an already-allocated `Vec<u8>`.
    #[inline]
    pub(in crate::kernel) fn validate_owned(
        mut bytes: Vec<u8>,
        assigned_ip: Ipv4Addr,
    ) -> Option<Packet<'static>> {
        let meta = parse_meta(&bytes, Some(assigned_ip))?;
        decrement_ttl_slice(&mut bytes);
        Some(Packet {
            bytes: PacketBuf::Owned(bytes),
            meta,
        })
    }

    /// Validates an immutable slice, allocating only if the packet is valid.
    #[cfg(test)]
    pub(in crate::kernel) fn validate_slice(
        bytes: &[u8],
        assigned_ip: Ipv4Addr,
    ) -> Option<Packet<'static>> {
        let meta = parse_meta(bytes, Some(assigned_ip))?;
        let mut owned = bytes.to_vec();
        decrement_ttl_slice(&mut owned);
        Some(Packet {
            bytes: PacketBuf::Owned(owned),
            meta,
        })
    }

    #[cfg(test)]
    pub(in crate::kernel) fn validate_forwarded(bytes: &[u8]) -> Option<Packet<'static>> {
        let meta = parse_meta(bytes, None)?;
        Some(Packet {
            bytes: PacketBuf::Owned(bytes.to_vec()),
            meta,
        })
    }

    #[inline]
    pub(in crate::kernel) fn meta(&self) -> PacketMeta {
        self.meta
    }
    #[inline]
    pub(in crate::kernel) fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }
    pub(in crate::kernel) fn into_owned(self) -> Packet<'static> {
        Packet {
            bytes: PacketBuf::Owned(self.bytes.into_owned()),
            meta: self.meta,
        }
    }
    #[cfg(test)]
    pub(in crate::kernel) fn clone_owned(&self) -> Packet<'static> {
        Packet {
            bytes: PacketBuf::Owned(self.bytes().to_vec()),
            meta: self.meta,
        }
    }

    /// Rewrites TCP/UDP 4-tuple and checksums in place, returning an exact undo token
    /// so cold-tunnel retries can restore the original packet without cloning on the hot path.
    #[inline]
    pub(in crate::kernel) fn rewrite_transport(
        &mut self,
        tuple: PacketTuple,
    ) -> Option<TransportUndo> {
        let (checksum_at, optional_checksum) = match self.meta.flow {
            FlowKind::Connection {
                event: ConnectionEvent::Tcp(_),
                ..
            } => (16u8, false),
            FlowKind::Connection {
                event: ConnectionEvent::Udp,
                ..
            } => (6u8, true),
            _ => return None,
        };
        let ihl = self.meta.ihl as usize;
        let csum_at = checksum_at as usize;
        let bytes = self.bytes.as_mut_slice();
        let old_ip_sum = read_u16(bytes, 10);
        let l4 = &mut bytes[ihl..];
        let old_src_port = read_u16(l4, 0);
        let old_dst_port = read_u16(l4, 2);
        let old_l4_sum = read_u16(l4, csum_at);
        let undo = TransportUndo {
            src: self.meta.src,
            dst: self.meta.dst,
            src_port: old_src_port,
            dst_port: old_dst_port,
            ip_checksum: old_ip_sum,
            transport_checksum: old_l4_sum,
            checksum_at,
        };
        l4[..2].copy_from_slice(&tuple.src_port.to_be_bytes());
        l4[2..4].copy_from_slice(&tuple.dst_port.to_be_bytes());
        if !optional_checksum || old_l4_sum != 0 {
            let before = PacketTuple {
                src: self.meta.src,
                src_port: old_src_port,
                dst: self.meta.dst,
                dst_port: old_dst_port,
            };
            let sum = rewrite_transport_checksum(old_l4_sum, before, tuple);
            let sum = if optional_checksum && sum == 0 {
                u16::MAX
            } else {
                sum
            };
            l4[csum_at..csum_at + 2].copy_from_slice(&sum.to_be_bytes());
        }
        bytes[12..16].copy_from_slice(&tuple.src.octets());
        bytes[16..20].copy_from_slice(&tuple.dst.octets());
        let updated_ip = rewrite_ipv4_checksum(
            old_ip_sum,
            self.meta.src,
            self.meta.dst,
            tuple.src,
            tuple.dst,
        );
        bytes[10..12].copy_from_slice(&updated_ip.to_be_bytes());
        Some(undo)
    }

    pub(in crate::kernel) fn undo_transport(&mut self, undo: TransportUndo) {
        let ihl = self.meta.ihl as usize;
        let csum_at = undo.checksum_at as usize;
        let bytes = self.bytes.as_mut_slice();
        bytes[12..16].copy_from_slice(&undo.src.octets());
        bytes[16..20].copy_from_slice(&undo.dst.octets());
        bytes[10..12].copy_from_slice(&undo.ip_checksum.to_be_bytes());
        let l4 = &mut bytes[ihl..];
        l4[..2].copy_from_slice(&undo.src_port.to_be_bytes());
        l4[2..4].copy_from_slice(&undo.dst_port.to_be_bytes());
        l4[csum_at..csum_at + 2].copy_from_slice(&undo.transport_checksum.to_be_bytes());
    }

    /// Rewrites an ICMP error packet (including its quoted inner header) into a fresh buffer.
    pub(in crate::kernel) fn rewrite_related(
        &self,
        original: PacketTuple,
        sender: Ipv4Addr,
        recipient: Ipv4Addr,
    ) -> Option<Vec<u8>> {
        let FlowKind::Related {
            protocol,
            quoted,
            quote_ihl,
        } = self.meta.flow
        else {
            return None;
        };
        let mut bytes = self.bytes().to_vec();
        let ihl = self.meta.ihl as usize;
        let icmp = &mut bytes[ihl..];
        let quote = 8;
        let q_ihl = quote_ihl as usize;
        let transport = quote + q_ihl;
        let proto = protocol.number();
        let checksum_at = transport + if proto == 6 { 16 } else { 6 };
        if checksum_at + 2 <= icmp.len() {
            let old = read_u16(icmp, checksum_at);
            if proto == 6 || old != 0 {
                let updated = rewrite_transport_checksum(old, quoted, original);
                let updated = if proto == 17 && updated == 0 {
                    u16::MAX
                } else {
                    updated
                };
                icmp[checksum_at..checksum_at + 2].copy_from_slice(&updated.to_be_bytes());
            }
        }
        icmp[quote + 12..quote + 16].copy_from_slice(&original.src.octets());
        icmp[quote + 16..quote + 20].copy_from_slice(&original.dst.octets());
        icmp[transport..transport + 2].copy_from_slice(&original.src_port.to_be_bytes());
        icmp[transport + 2..transport + 4].copy_from_slice(&original.dst_port.to_be_bytes());
        icmp[quote + 10..quote + 12].fill(0);
        let sum = checksum::checksum(&icmp[quote..quote + q_ihl]);
        icmp[quote + 10..quote + 12].copy_from_slice(&sum.to_be_bytes());
        icmp[2..4].fill(0);
        let sum = checksum::checksum(icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());

        let old_ip_sum = read_u16(&bytes, 10);
        bytes[12..16].copy_from_slice(&sender.octets());
        bytes[16..20].copy_from_slice(&recipient.octets());
        let updated_ip =
            rewrite_ipv4_checksum(old_ip_sum, self.meta.src, self.meta.dst, sender, recipient);
        bytes[10..12].copy_from_slice(&updated_ip.to_be_bytes());
        Some(bytes)
    }

    #[cfg(test)]
    pub(in crate::kernel) fn rewrite(mut self, plan: RewritePlan) -> Option<Vec<u8>> {
        match plan {
            RewritePlan::Keep => Some(self.bytes.into_owned()),
            RewritePlan::Transport(tuple) => {
                self.rewrite_transport(tuple)?;
                Some(self.bytes.into_owned())
            }
            RewritePlan::Related {
                original,
                sender,
                recipient,
            } => self.rewrite_related(original, sender, recipient),
        }
    }
}

#[inline]
fn decrement_ttl_slice(bytes: &mut [u8]) {
    bytes[8] -= 1;
    let old = read_u16(bytes, 10);
    let updated = decrement_ttl_checksum(old);
    bytes[10..12].copy_from_slice(&updated.to_be_bytes());
}

#[inline]
fn parse_meta(packet: &[u8], expected_src: Option<Ipv4Addr>) -> Option<PacketMeta> {
    if packet.len() < 20 || packet.len() > 65535 || packet[0] >> 4 != 4 {
        return None;
    }
    let ihl = (packet[0] & 0x0f) * 4;
    let ihl_usize = ihl as usize;
    if ihl < 20 || ihl_usize > packet.len() {
        return None;
    }
    let total = read_u16(packet, 2) as usize;
    if total != packet.len()
        || total < ihl_usize
        || packet[6] & 0xbf != 0
        || packet[7] != 0
        || packet[8] <= 1
    {
        return None;
    }
    let src = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    if expected_src.is_some_and(|expected| src != expected) {
        return None;
    }
    if !ipv4_header_valid(&packet[..ihl_usize]) {
        return None;
    }
    let dst = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
    let protocol = packet[9];
    let payload = &packet[ihl_usize..];
    let flow = match protocol {
        6 => parse_tcp(src, dst, payload)?,
        17 => parse_udp(src, dst, payload)?,
        1 => parse_icmp(payload)?,
        _ => FlowKind::Stateless,
    };
    Some(PacketMeta {
        src,
        dst,
        ihl,
        protocol,
        flow,
    })
}

#[inline]
fn parse_tcp(src: Ipv4Addr, dst: Ipv4Addr, bytes: &[u8]) -> Option<FlowKind> {
    if bytes.len() < 20 {
        return None;
    }
    let header_len = (bytes[12] >> 4) as usize * 4;
    if header_len < 20 || header_len > bytes.len() || !transport_valid(src, dst, 6, bytes) {
        return None;
    }
    Some(FlowKind::Connection {
        tuple: PacketTuple {
            src,
            src_port: read_u16(bytes, 0),
            dst,
            dst_port: read_u16(bytes, 2),
        },
        event: ConnectionEvent::Tcp(TcpSegment {
            flags: bytes[13],
            seq: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            ack: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            payload_len: (bytes.len() - header_len) as u32,
        }),
    })
}

#[inline]
fn parse_udp(src: Ipv4Addr, dst: Ipv4Addr, bytes: &[u8]) -> Option<FlowKind> {
    if bytes.len() < 8 || read_u16(bytes, 4) as usize != bytes.len() {
        return None;
    }
    if read_u16(bytes, 6) != 0 && !transport_valid(src, dst, 17, bytes) {
        return None;
    }
    Some(FlowKind::Connection {
        tuple: PacketTuple {
            src,
            src_port: read_u16(bytes, 0),
            dst,
            dst_port: read_u16(bytes, 2),
        },
        event: ConnectionEvent::Udp,
    })
}

fn parse_icmp(bytes: &[u8]) -> Option<FlowKind> {
    if bytes.len() < 8 || checksum::checksum(bytes) != 0 {
        return None;
    }
    if !matches!(bytes[0], 3 | 11 | 12) {
        return Some(FlowKind::Stateless);
    }
    let code = bytes[1];
    if (bytes[0] == 3 && code > 15) || (bytes[0] == 11 && code > 1) || (bytes[0] == 12 && code > 2)
    {
        return None;
    }
    let quote = &bytes[8..];
    if quote.len() < 28 || quote[0] >> 4 != 4 {
        return None;
    }
    let q_ihl = (quote[0] & 15) * 4;
    let q_ihl_usize = q_ihl as usize;
    if q_ihl < 20
        || quote.len() < q_ihl_usize + 8
        || (read_u16(quote, 2) as usize) < q_ihl_usize + 8
        || quote[6] & 0xbf != 0
        || quote[7] != 0
        || !ipv4_header_valid(&quote[..q_ihl_usize])
    {
        return None;
    }
    let protocol = match quote[9] {
        6 => TransportProtocol::Tcp,
        17 => TransportProtocol::Udp,
        _ => return None,
    };
    let total = read_u16(quote, 2) as usize;
    if (protocol == TransportProtocol::Tcp && total < q_ihl_usize + 20)
        || (protocol == TransportProtocol::Udp
            && read_u16(quote, q_ihl_usize + 4) as usize != total - q_ihl_usize)
    {
        return None;
    }
    Some(FlowKind::Related {
        protocol,
        quoted: PacketTuple {
            src: Ipv4Addr::new(quote[12], quote[13], quote[14], quote[15]),
            dst: Ipv4Addr::new(quote[16], quote[17], quote[18], quote[19]),
            src_port: read_u16(quote, q_ihl_usize),
            dst_port: read_u16(quote, q_ihl_usize + 2),
        },
        quote_ihl: q_ihl,
    })
}

#[cfg(test)]
mod tests;
