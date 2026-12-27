use super::{
    deleted,
    dto::{NewPeer, PeerProvision, PeerStatus, UpdatePeer},
    json, AppState,
};
use crate::management::Resource;
use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Json,
};

/// List peers with traffic counters and activity timestamps
#[utoipa::path(get, path = "/api/peers", tag = "peers", responses((status = 200, description = "OK", body = [PeerStatus])))]
pub(super) async fn list_peers(State(state): State<AppState>) -> impl IntoResponse {
    json(
        state
            .management
            .peers()
            .await
            .map(|peers| peers.into_iter().map(PeerStatus::from).collect::<Vec<_>>()),
    )
}

/// Provision a peer and return its private configuration once
#[utoipa::path(post, path = "/api/peers", tag = "peers", request_body = NewPeer, responses((status = 201, description = "Created", body = PeerProvision)))]
pub(super) async fn create_peer(
    State(state): State<AppState>,
    Json(new): Json<NewPeer>,
) -> impl IntoResponse {
    super::no_store(super::created(
        state
            .management
            .provision(new.name, new.group_id)
            .await
            .map(|(peer, config)| PeerProvision { peer, config }),
    ))
}

/// Delete a peer and its dependent forwards
#[utoipa::path(delete, path = "/api/peers/{id}", tag = "peers", responses((status = 204, description = "Deleted")))]
pub(super) async fn delete_peer(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Peer, &id).await)
}

/// Change name, access or group together in one transaction
#[utoipa::path(patch, path = "/api/peers/{id}", tag = "peers", request_body = UpdatePeer, responses((status = 200, description = "OK", body = Peer)))]
pub(super) async fn update_peer(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(update): Json<UpdatePeer>,
) -> impl IntoResponse {
    json(
        state
            .management
            .update_peer(
                &id,
                update.name.as_deref(),
                update.enabled,
                update.group_id.as_deref(),
            )
            .await,
    )
}
