use super::{
    deleted,
    dto::{MovePeer, NewPeer, PeerProvision, PeerStatus, UpdatePeer},
    json, AppState,
};
use crate::management::Resource;
use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};

#[utoipa::path(get, path = "/api/peers", tag = "crate", responses((status = 200, body = [PeerStatus])))]
pub(super) async fn list_peers(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.peers().await.map(|peers| {
        peers
            .into_iter()
            .map(|(peer, last_data_unix)| PeerStatus {
                id: peer.id,
                name: peer.name,
                public_key: peer.public_key,
                ipv4: peer.ipv4,
                group_id: peer.group_id,
                enabled: peer.enabled,
                received_bytes: peer.received_bytes,
                sent_bytes: peer.sent_bytes,
                last_handshake_unix: peer.last_handshake_unix,
                last_data_unix,
            })
            .collect::<Vec<_>>()
    }))
}

#[utoipa::path(post, path = "/api/peers", tag = "crate", request_body = NewPeer, responses((status = 201, body = PeerProvision)))]
pub(super) async fn create_peer(
    State(state): State<AppState>,
    Json(new): Json<NewPeer>,
) -> impl IntoResponse {
    let (peer, config) = match state.management.provision(new.name, new.group_id).await {
        Ok(result) => result,
        Err(error) => return error.into_response(),
    };
    let mut response = (StatusCode::CREATED, Json(PeerProvision { peer, config })).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

#[utoipa::path(delete, path = "/api/peers/{id}", tag = "crate", responses((status = 204)))]
pub(super) async fn delete_peer(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Peer, &id).await)
}

#[utoipa::path(put, path = "/api/peers/{id}/group", tag = "crate", request_body = MovePeer, responses((status = 200, body = Peer)))]
pub(super) async fn move_peer(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(movement): Json<MovePeer>,
) -> impl IntoResponse {
    json(state.management.move_peer(&id, &movement.group_id).await)
}

#[utoipa::path(put, path = "/api/peers/{id}", tag = "crate", request_body = UpdatePeer, responses((status = 200, body = Peer)))]
pub(super) async fn update_peer(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(update): Json<UpdatePeer>,
) -> impl IntoResponse {
    json(
        state
            .management
            .update_peer(&id, update.name.as_deref(), update.enabled)
            .await,
    )
}
