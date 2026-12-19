//! Bootstrap and supervise the HTTP server and UDP kernel.
mod hub_key;

use crate::{api, kernel, storage::Store};
use boringtun::x25519::{PublicKey, StaticSecret};
use std::{
    env,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

pub(crate) async fn run() -> Result<()> {
    let port: u16 = match env::var("WIREHUB_PORT") {
        Ok(v) => v
            .parse()
            .map_err(|_| "WIREHUB_PORT must be an integer from 1 through 65535")?,
        Err(_) => 51820,
    };
    if port == 0 {
        return Err("WIREHUB_PORT must be nonzero".into());
    }
    let bind: Ipv4Addr = match env::var("WIREHUB_HTTP_BIND") {
        Ok(v) => v
            .parse()
            .map_err(|_| "WIREHUB_HTTP_BIND must be an IPv4 address")?,
        Err(_) => Ipv4Addr::LOCALHOST,
    };
    let path = env::var("WIREHUB_DB").unwrap_or_else(|_| "wirehub.sqlite3".into());
    let token = env::var("WIREHUB_ADMIN_TOKEN").map_err(|_| "WIREHUB_ADMIN_TOKEN is required")?;
    if token.trim().is_empty() {
        return Err("WIREHUB_ADMIN_TOKEN must not be empty".into());
    }
    let key_path = env::var("WIREHUB_HUB_KEY").unwrap_or_else(|_| "wirehub.key".into());
    let store = Arc::new(Store::open_service(Path::new(&path))?);
    let private = hub_key::load_or_bind_hub_key(&store, Path::new(&key_path))?;
    store.recover_pending_provisions()?;
    let public = PublicKey::from(&StaticSecret::from(private));
    let udp = tokio::net::UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], port))).await?;
    let loader_store = store.clone();
    let (kernel, handle) =
        kernel::Kernel::initialize(udp, private, move || loader_store.runtime_snapshot())
            .await
            .map_err(|error| format!("initial snapshot failed: {error}"))?;
    let state = api::AppState {
        token: Some(token),
        management: crate::management::Management::new(
            store,
            handle,
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                public.as_bytes(),
            ),
        ),
    };
    let app = api::router(state);
    let tcp = tokio::net::TcpListener::bind(SocketAddr::from((bind, port))).await?;
    let kernel_task = tokio::spawn(kernel.run());
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    supervise(
        kernel_task,
        async move {
            axum::serve(tcp, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await
        },
        termination_signal(),
        shutdown_tx,
        SHUTDOWN_TIMEOUT,
    )
    .await
}

async fn termination_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }

    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn supervise<F, S>(
    mut kernel_task: tokio::task::JoinHandle<std::result::Result<(), kernel::RunError>>,
    http: F,
    shutdown: S,
    trigger: tokio::sync::oneshot::Sender<()>,
    deadline: std::time::Duration,
) -> Result<()>
where
    F: std::future::Future<Output = std::io::Result<()>>,
    S: std::future::Future<Output = std::io::Result<()>>,
{
    tokio::pin!(http, shutdown);
    tokio::select! {
        result = &mut kernel_task => match result {
            Ok(_) => Err("kernel exited unexpectedly".into()),
            Err(_) => Err("kernel task panicked".into()),
        },
        result = &mut http => {
            kernel_task.abort();
            let _ = kernel_task.await;
            result?;
            Ok(())
        }
        signal = &mut shutdown => {
            let _ = trigger.send(());
            // UDP must remain alive until acknowledged management writes finish.
            let drained = tokio::time::timeout(deadline, &mut http).await;
            kernel_task.abort();
            let _ = kernel_task.await;
            signal?;
            drained.map_err(|_| "HTTP graceful shutdown exceeded the drain deadline")??;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
