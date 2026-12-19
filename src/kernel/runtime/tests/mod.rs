use super::wireguard::ANON_PARSE_COUNT;
use super::*;
use crate::kernel::packet as ipv4;
use crate::kernel::{ActivationError, Kernel, KernelHandle, ReloadError, RunError};
use crate::model::Forward;
use crate::model::Peer;
use crate::storage::Store;
use boringtun::{
    noise::{Packet, Tunn, TunnResult},
    x25519::PublicKey,
};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;

use crate::kernel::packet::checksum;
use crate::model::Group;
use base64::Engine;
use boringtun::noise::rate_limiter::RateLimiter;
use boringtun::x25519::StaticSecret;
use tokio::time::timeout;
mod authentication;
mod direct;
mod forwarding;
mod lifecycle;
mod pending;
mod reload;
mod statistics;

async fn initialize_store_runtime(
    socket: UdpSocket,
    store: Arc<Store>,
    key: [u8; 32],
) -> Result<(Kernel, KernelHandle), ActivationError> {
    Kernel::initialize(socket, key, move || store.runtime_snapshot()).await
}

// Hold the first reload after initialization until the test releases it.
fn pause_first_reload() -> (
    impl FnMut() + Send,
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (release, blocked) = std::sync::mpsc::channel();
    let (entered, started) = tokio::sync::oneshot::channel();
    let mut entered = Some(entered);
    let mut initial = true;
    let pause = move || {
        if initial {
            initial = false;
        } else if let Some(entered) = entered.take() {
            entered.send(()).unwrap();
            let _ = blocked.recv_timeout(Duration::from_secs(5));
        }
    };
    (pause, started, release)
}

async fn sampled_after_rx(
    handle: &KernelHandle,
    peer: &str,
    minimum: u64,
) -> Arc<HashMap<String, PeerRuntimeStats>> {
    timeout(Duration::from_secs(3), async {
        loop {
            let stats = handle.stats().await;
            if stats.get(peer).is_some_and(|s| s.rx_bytes >= minimum) {
                return stats;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("periodic statistics did not include delivered traffic")
}

fn create_forward_for_test(store: &Store, mut forward: Forward) {
    store.create_forward(&mut forward).unwrap();
}

fn empty_snapshot() -> crate::model::NetworkSnapshot {
    crate::model::NetworkSnapshot {
        psks: Default::default(),
        revision: 0,
        settings: None,
        groups: vec![],
        peers: vec![],
        forwards: vec![],
    }
}

async fn establish_client(
    socket: &UdpSocket,
    address: SocketAddr,
    client: &mut Tunn,
    tx: &mut [u8],
    rx: &mut [u8],
) {
    let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], tx) else {
        panic!("expected handshake initiation")
    };
    socket.send_to(init, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(3), socket.recv_from(rx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(rx[..4].try_into().unwrap()),
        2,
        "hub responds to authenticated initiation"
    );
    if let TunnResult::WriteToNetwork(reply) = client.decapsulate(None, &rx[..n], tx) {
        socket.send_to(reply, address).await.unwrap();
    }
}

fn transport_checksum(src: [u8; 4], dst: [u8; 4], proto: u8, segment: &[u8]) -> u16 {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&src);
    bytes.extend_from_slice(&dst);
    bytes.extend_from_slice(&[0, proto]);
    bytes.extend_from_slice(&(segment.len() as u16).to_be_bytes());
    bytes.extend_from_slice(segment);
    let mut sum = 0u32;
    for c in bytes.as_chunks::<2>().0 {
        sum += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if bytes.len() % 2 != 0 {
        sum += (bytes[bytes.len() - 1] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn service_packet(
    proto: u8,
    src: [u8; 4],
    dst: [u8; 4],
    sport: u16,
    dport: u16,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let transport_len = (if proto == 6 { 20 } else { 8 }) + payload.len();
    let mut p = vec![0; 20 + transport_len];
    let packet_len = p.len() as u16;
    p[0] = 0x45;
    p[2..4].copy_from_slice(&packet_len.to_be_bytes());
    p[8] = 64;
    p[9] = proto;
    p[12..16].copy_from_slice(&src);
    p[16..20].copy_from_slice(&dst);
    p[20..22].copy_from_slice(&sport.to_be_bytes());
    p[22..24].copy_from_slice(&dport.to_be_bytes());
    if proto == 6 {
        p[32] = 0x50;
        p[33] = flags;
        p[40..].copy_from_slice(payload);
    } else {
        p[24..26].copy_from_slice(&(transport_len as u16).to_be_bytes());
        p[28..].copy_from_slice(payload);
    }
    let c = transport_checksum(src, dst, proto, &p[20..]);
    if proto == 6 {
        p[36..38].copy_from_slice(&c.to_be_bytes());
    } else {
        p[26..28].copy_from_slice(&c.to_be_bytes());
    }
    let mut sum = 0u32;
    for c in p[..20].as_chunks::<2>().0 {
        sum += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    p[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    p
}

fn assert_packet_checksums(p: &[u8]) {
    let mut sum = 0u32;
    for c in p[..20].as_chunks::<2>().0 {
        sum += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    assert_eq!(!(sum as u16), 0, "IPv4 checksum");
    let proto = p[9];
    let checksum = if proto == 6 {
        u16::from_be_bytes([p[36], p[37]])
    } else {
        u16::from_be_bytes([p[26], p[27]])
    };
    if proto == 6 || checksum != 0 {
        assert_eq!(
            transport_checksum(
                p[12..16].try_into().unwrap(),
                p[16..20].try_into().unwrap(),
                proto,
                &p[20..]
            ),
            0,
            "TCP/UDP checksum"
        );
    }
}

async fn send_inner(
    socket: &UdpSocket,
    address: SocketAddr,
    client: &mut Tunn,
    packet: &[u8],
    tx: &mut [u8],
) {
    let TunnResult::WriteToNetwork(wire) = client.encapsulate(packet, tx) else {
        panic!("expected encrypted packet")
    };
    socket.send_to(wire, address).await.unwrap();
}

async fn recv_inner(
    socket: &UdpSocket,
    client: &mut Tunn,
    rx: &mut [u8],
    tx: &mut [u8],
) -> Vec<u8> {
    loop {
        let (n, _) = timeout(Duration::from_secs(3), socket.recv_from(rx))
            .await
            .unwrap()
            .unwrap();
        match client.decapsulate(None, &rx[..n], tx) {
            TunnResult::WriteToTunnelV4(p, _) => return p.to_vec(),
            TunnResult::WriteToNetwork(p) => {
                /* handshake response; caller needs a socket to send it */
                let _ = p;
                panic!("unexpected hub handshake while awaiting packet");
            }
            _ => {}
        }
    }
}

async fn assert_no_inner(
    socket: &UdpSocket,
    address: SocketAddr,
    client: &mut Tunn,
    rx: &mut [u8],
    tx: &mut [u8],
) {
    let until = tokio::time::Instant::now() + Duration::from_millis(250);
    loop {
        let remaining = until.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return;
        }
        let Ok(Ok((n, _))) = timeout(remaining, socket.recv_from(rx)).await else {
            return;
        };
        match client.decapsulate(None, &rx[..n], tx) {
            TunnResult::WriteToTunnelV4(_, _) => panic!("denied flow delivered application IPv4"),
            TunnResult::WriteToNetwork(packet) => {
                let _ = socket.send_to(packet, address).await;
            }
            _ => {}
        }
    }
}
