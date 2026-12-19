//! Generate the public HTTP contract from the same handlers used by the router.
use super::{configuration, dto::*, forwards, groups, peers, settings};
use crate::model::{
    Configuration, Forward, Group, NetworkSettings, NewForward, Peer, PolicyChange,
};

pub fn openapi() -> String {
    use utoipa::OpenApi;
    #[derive(OpenApi)]
    #[openapi(
        paths(
            super::health,
            super::ready,
            configuration::get_config,
            configuration::get_status,
            configuration::put_policy,
            settings::get_setup,
            settings::post_setup,
            settings::put_settings,
            groups::list_groups,
            groups::create_group,
            groups::delete_group,
            groups::set_acl,
            peers::list_peers,
            peers::create_peer,
            peers::delete_peer,
            peers::move_peer,
            peers::update_peer,
            forwards::list_forwards,
            forwards::create_forward,
            forwards::delete_forward,
            forwards::update_forward
        ),
        components(schemas(
            NetworkSettings,
            SetupStatus,
            SetupRequest,
            SettingsRequest,
            Group,
            Peer,
            PeerStatus,
            NewGroup,
            NewPeer,
            PeerProvision,
            MovePeer,
            UpdatePeer,
            SetAcl,
            Status,
            Forward,
            NewForward,
            Configuration,
            PolicyChange,
            PolicyRequest,
            PolicyResult,
            ErrorResponse,
            RuntimeStatus
        ))
    )]
    struct Doc;
    let mut document = serde_json::to_value(Doc::openapi()).unwrap();
    document["components"]["securitySchemes"] = serde_json::json!({
        "adminBearer": {"type":"http", "scheme":"bearer", "description":"Exact configured WIREHUB_ADMIN_TOKEN. Keep it outside URLs and logs."}
    });
    for (path, item) in document["paths"].as_object_mut().unwrap() {
        for (method, operation) in item.as_object_mut().unwrap() {
            if !matches!(method.as_str(), "get" | "post" | "put" | "delete") {
                continue;
            }
            if matches!(path.as_str(), "/api/health" | "/api/ready") {
                continue;
            }
            operation["security"] = serde_json::json!([{"adminBearer":[]}]);
            let mut errors = vec![
                (401, "Authentication required"),
                (500, "Persistence failure"),
            ];
            if method != "get" {
                errors.extend([
                    (400, "Invalid input"),
                    (409, "Conflict"),
                    (503, "Runtime unavailable or activation unconfirmed"),
                ]);
                if method != "delete" {
                    errors.extend([
                        (413, "Body too large"),
                        (415, "JSON content type required"),
                        (422, "Invalid JSON body"),
                    ]);
                }
                if path.contains("{id}") {
                    errors.push((404, "Resource missing"));
                }
            }
            if path.ends_with("/acl") || (path == "/api/forwards/{id}" && method == "put") {
                errors.push((428, "If-Match revision required"));
                operation["parameters"] = serde_json::json!([
                    {"name":"id","in":"path","required":true,"schema":{"type":"string"}},
                    {"name":"If-Match","in":"header","required":true,"description":"Quoted nonnegative configuration revision from GET /api/config. Stale revisions return 409.","schema":{"type":"string"}}
                ]);
            }
            for (status, description) in errors {
                operation["responses"][status.to_string()] = serde_json::json!({"description":description,"content":{"application/json":{"schema":{"$ref":"#/components/schemas/ErrorResponse"}}}});
            }
        }
    }
    serde_json::to_string_pretty(&document).unwrap()
}
