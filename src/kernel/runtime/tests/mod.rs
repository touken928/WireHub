use super::wireguard::ANON_PARSE_COUNT;
use super::*;
use crate::kernel::packet::{self as ipv4, checksum};
use crate::kernel::test_support::{
    assert_packet_checksums, empty_snapshot, icmp_error_packet, model_forward, model_group,
    model_peer, open_test_store, transport_packet as service_packet,
    udp_packet_with_flags as test_packet, udp_packet_with_id,
};
use crate::kernel::{ActivationError, Kernel, KernelHandle, ReloadError, RunError};
use crate::model::Forward;
use crate::storage::Store;
use boringtun::{
    noise::{rate_limiter::RateLimiter, Packet, Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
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

async fn spawn_store_runtime(
    store: Arc<Store>,
    hub_private: [u8; 32],
) -> (
    SocketAddr,
    PublicKey,
    KernelHandle,
    tokio::task::JoinHandle<Result<(), RunError>>,
) {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store, hub_private)
        .await
        .unwrap();
    let task = tokio::spawn(kernel.run());
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    (address, hub_public, handle, task)
}

fn add_groups_with_acls(store: &Store, specs: &[(&str, &[&str])]) {
    for &(id, allowed) in specs {
        store.add_group(&model_group(id, allowed)).unwrap();
    }
    for &(id, allowed) in specs {
        if !allowed.is_empty() {
            let targets: Vec<String> = allowed.iter().map(|&g| g.into()).collect();
            store.set_acl(id, &targets).unwrap();
        }
    }
}

fn add_peer_secret(store: &Store, id: &str, ipv4: &str, group_id: &str, secret: &StaticSecret) {
    let pubkey = *PublicKey::from(secret).as_bytes();
    store
        .add_peer(&model_peer(id, ipv4, group_id, pubkey))
        .unwrap();
}

fn create_forward_for_test(store: &Store, mut forward: Forward) {
    store.create_forward(&mut forward).unwrap();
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

struct TestClient {
    socket: UdpSocket,
    secret: StaticSecret,
    hub_public: PublicKey,
    index: u32,
    tunn: Tunn,
    tx: Vec<u8>,
    rx: Vec<u8>,
}

impl TestClient {
    async fn new(secret: StaticSecret, hub_public: PublicKey, index: u32) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let tunn = Tunn::new(secret.clone(), hub_public, None, None, index, None);
        Self {
            socket,
            secret,
            hub_public,
            index,
            tunn,
            tx: vec![0; 65535],
            rx: vec![0; 65535],
        }
    }

    async fn establish(&mut self, hub: SocketAddr) {
        establish_client(
            &self.socket,
            hub,
            &mut self.tunn,
            &mut self.tx,
            &mut self.rx,
        )
        .await;
    }

    async fn reset_and_establish(&mut self, hub: SocketAddr) {
        self.tunn = Tunn::new(
            self.secret.clone(),
            self.hub_public,
            None,
            None,
            self.index,
            None,
        );
        self.establish(hub).await;
    }

    async fn send_keepalive(&mut self, hub: SocketAddr) {
        let TunnResult::WriteToNetwork(keepalive) = self.tunn.encapsulate(&[], &mut self.tx) else {
            panic!("expected encrypted keepalive")
        };
        self.socket.send_to(keepalive, hub).await.unwrap();
    }

    async fn send_inner(&mut self, hub: SocketAddr, packet: &[u8]) {
        send_inner(&self.socket, hub, &mut self.tunn, packet, &mut self.tx).await;
    }

    async fn recv_inner(&mut self) -> Vec<u8> {
        recv_inner(&self.socket, &mut self.tunn, &mut self.rx, &mut self.tx).await
    }

    async fn recv_inner_completing_handshake(&mut self, hub: SocketAddr) -> Vec<u8> {
        loop {
            let (n, _) = timeout(Duration::from_secs(3), self.socket.recv_from(&mut self.rx))
                .await
                .unwrap()
                .unwrap();
            match self.tunn.decapsulate(None, &self.rx[..n], &mut self.tx) {
                TunnResult::WriteToTunnelV4(packet, _) => return packet.to_vec(),
                TunnResult::WriteToNetwork(reply) => {
                    self.socket.send_to(reply, hub).await.unwrap();
                }
                _ => {}
            }
        }
    }

    async fn assert_no_inner(&mut self, hub: SocketAddr) {
        assert_no_inner(
            &self.socket,
            hub,
            &mut self.tunn,
            &mut self.rx,
            &mut self.tx,
        )
        .await;
    }

    async fn assert_no_datagram(&mut self, wait: Duration, message: &str) {
        assert!(
            timeout(wait, self.socket.recv_from(&mut self.rx))
                .await
                .is_err(),
            "{message}"
        );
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
