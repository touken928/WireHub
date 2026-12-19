use super::checksum::{read_u16, transport_valid};
use super::*;
#[derive(Clone, Copy, Debug)]
pub(super) struct TcpPacket {
    src_port: u16,
    dst_port: u16,
    segment: TcpSegment,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::kernel) struct TcpSegment {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
    pub payload_len: u32,
}

impl TcpSegment {
    pub(super) fn initial_syn(self) -> bool {
        self.flags & 2 != 0 && self.flags & 16 == 0
    }
}

impl TcpPacket {
    pub(super) fn parse(src: Ipv4Addr, dst: Ipv4Addr, bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 20 {
            return None;
        }
        let header_len = (bytes[12] >> 4) as usize * 4;
        if header_len < 20 || header_len > bytes.len() || !transport_valid(src, dst, 6, bytes) {
            return None;
        }
        Some(Self {
            src_port: read_u16(bytes, 0),
            dst_port: read_u16(bytes, 2),
            segment: TcpSegment {
                flags: bytes[13],
                seq: u32::from_be_bytes(bytes[4..8].try_into().ok()?),
                ack: u32::from_be_bytes(bytes[8..12].try_into().ok()?),
                payload_len: (bytes.len() - header_len) as u32,
            },
        })
    }
    pub(super) fn association(&self, src: Ipv4Addr, dst: Ipv4Addr) -> FlowAssociation {
        FlowAssociation::Connection(Connection {
            tuple: PacketTuple {
                src,
                dst,
                src_port: self.src_port,
                dst_port: self.dst_port,
            },
            event: ConnectionEvent::Tcp(self.segment),
        })
    }
    pub(super) fn rewrite(
        &self,
        bytes: &mut [u8],
        plan: RewritePlan,
    ) -> Option<(Ipv4Addr, Ipv4Addr)> {
        rewrite_ports(bytes, plan, 6, 16, false)
    }
}
