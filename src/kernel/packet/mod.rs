//! IPv4 validation, transport parsing and packet rewriting. No session or routing state.
mod checksum;
mod icmp;
mod ipv4;
mod tcp;
mod udp;

#[cfg(test)]
pub(super) use checksum::{checksum, transport_checksum};
#[cfg(test)]
pub(super) use ipv4::{test_icmp_error, test_packet, validate_forwarded};
pub(super) use ipv4::{validate, ValidatedPacket};
use std::net::Ipv4Addr;
pub(super) use tcp::TcpSegment;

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
pub(super) enum FlowAssociation {
    Connection(Connection),
    /// ICMP errors can use an existing mapping, but cannot create or refresh one.
    Related {
        protocol: TransportProtocol,
        quoted: PacketTuple,
    },
    Stateless,
}

impl FlowAssociation {
    pub(super) fn connection(self) -> Option<Connection> {
        match self {
            Self::Connection(connection) => Some(connection),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Connection {
    pub tuple: PacketTuple,
    pub event: ConnectionEvent,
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

#[derive(Clone, Debug)]
enum TransportPacket {
    Tcp(tcp::TcpPacket),
    Udp(udp::UdpPacket),
    Icmp(icmp::IcmpPacket),
    Other(u8),
}

impl TransportPacket {
    fn parse(protocol: u8, src: Ipv4Addr, dst: Ipv4Addr, bytes: &[u8]) -> Option<Self> {
        Some(match protocol {
            6 => Self::Tcp(tcp::TcpPacket::parse(src, dst, bytes)?),
            17 => Self::Udp(udp::UdpPacket::parse(src, dst, bytes)?),
            1 => Self::Icmp(icmp::IcmpPacket::parse(src, dst, bytes)?),
            other => Self::Other(other),
        })
    }
    fn number(&self) -> u8 {
        match self {
            Self::Tcp(_) => 6,
            Self::Udp(_) => 17,
            Self::Icmp(_) => 1,
            Self::Other(number) => *number,
        }
    }
    fn association(&self, src: Ipv4Addr, dst: Ipv4Addr) -> FlowAssociation {
        match self {
            Self::Tcp(packet) => packet.association(src, dst),
            Self::Udp(packet) => packet.association(src, dst),
            Self::Icmp(packet) => packet.association(src, dst),
            Self::Other(_) => FlowAssociation::Stateless,
        }
    }
    fn rewrite(&self, bytes: &mut [u8], plan: RewritePlan) -> Option<(Ipv4Addr, Ipv4Addr)> {
        match self {
            Self::Tcp(packet) => packet.rewrite(bytes, plan),
            Self::Udp(packet) => packet.rewrite(bytes, plan),
            Self::Icmp(packet) => packet.rewrite(bytes, plan),
            Self::Other(_) => None,
        }
    }
}

fn rewrite_ports(
    bytes: &mut [u8],
    plan: RewritePlan,
    protocol: u8,
    checksum_at: usize,
    optional_checksum: bool,
) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let RewritePlan::Transport(tuple) = plan else {
        return None;
    };
    let enabled = !optional_checksum || bytes[checksum_at..checksum_at + 2] != [0, 0];
    bytes[..2].copy_from_slice(&tuple.src_port.to_be_bytes());
    bytes[2..4].copy_from_slice(&tuple.dst_port.to_be_bytes());
    if enabled {
        bytes[checksum_at..checksum_at + 2].fill(0);
        let sum = checksum::transport_checksum(tuple.src, tuple.dst, protocol, bytes);
        let sum = if optional_checksum && sum == 0 {
            u16::MAX
        } else {
            sum
        };
        bytes[checksum_at..checksum_at + 2].copy_from_slice(&sum.to_be_bytes());
    }
    Some((tuple.src, tuple.dst))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ConnectionEvent {
    Tcp(tcp::TcpSegment),
    Udp,
}

impl ConnectionEvent {
    pub(super) fn protocol(self) -> TransportProtocol {
        match self {
            Self::Tcp(_) => TransportProtocol::Tcp,
            Self::Udp => TransportProtocol::Udp,
        }
    }
    pub(super) fn starts_new_tcp(self) -> bool {
        matches!(self, Self::Tcp(segment) if segment.initial_syn())
    }
}
