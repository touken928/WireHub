use super::checksum::{read_u16, transport_valid};
use super::*;
#[derive(Clone, Copy, Debug)]
pub(super) struct UdpPacket {
    src_port: u16,
    dst_port: u16,
}

impl UdpPacket {
    pub(super) fn parse(src: Ipv4Addr, dst: Ipv4Addr, bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 || read_u16(bytes, 4) as usize != bytes.len() {
            return None;
        }
        if read_u16(bytes, 6) != 0 && !transport_valid(src, dst, 17, bytes) {
            return None;
        }
        Some(Self {
            src_port: read_u16(bytes, 0),
            dst_port: read_u16(bytes, 2),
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
            event: ConnectionEvent::Udp,
        })
    }
    pub(super) fn rewrite(
        &self,
        bytes: &mut [u8],
        plan: RewritePlan,
    ) -> Option<(Ipv4Addr, Ipv4Addr)> {
        rewrite_ports(bytes, plan, 17, 6, true)
    }
}
