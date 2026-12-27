//! Generate the public HTTP contract from the same handlers used by the router.
use super::{configuration, dto::*, forwards, groups, peers, settings};
use crate::model::{
    Configuration, Forward, Group, NetworkSettings, NewForward, Peer, PolicyChange,
};

pub fn openapi() -> String {
    use serde_json::json;
    use utoipa::OpenApi;
    #[derive(OpenApi)]
    #[openapi(
        paths(
            super::health,
            super::ready,
            configuration::get_config,
            configuration::get_status,
            configuration::patch_policy,
            settings::get_setup,
            settings::post_setup,
            settings::put_settings,
            groups::list_groups,
            groups::create_group,
            groups::delete_group,
            peers::list_peers,
            peers::create_peer,
            peers::delete_peer,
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
            UpdatePeer,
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
    document["info"]["title"] = json!("WireHub Management API");
    document["info"]["description"] = json!("All responses use Cache-Control: no-store. Use the configuration ETag for conditional writes. On activation_unconfirmed, read configuration and runtime status before retrying.");
    document["components"]["securitySchemes"] = json!({
        "adminBearer": {"type":"http", "scheme":"bearer", "description":"Configured WIREHUB_ADMIN_TOKEN. Keep it outside URLs and logs."}
    });
    for (status, description) in [
        (400, "Invalid input or malformed revision"),
        (401, "Bearer token missing or invalid"),
        (404, "Resource missing"),
        (
            409,
            "Configuration revision, resource or initialization conflict",
        ),
        (413, "Body too large"),
        (415, "JSON content type required"),
        (422, "Request body does not match the schema"),
        (500, "Persistence failure"),
        (503, "Runtime unavailable or activation unconfirmed"),
    ] {
        document["components"]["responses"][format!("Error{status}")] = json!({
            "description": description,
            "content":{"application/json":{"schema":{"$ref":"#/components/schemas/ErrorResponse"}}}
        });
    }
    document["components"]["responses"]["Error401"]["headers"]["WWW-Authenticate"] =
        json!({"schema":{"type":"string","enum":["Bearer"]}});
    for (path, item) in document["paths"].as_object_mut().unwrap() {
        for (method, operation) in item.as_object_mut().unwrap() {
            if matches!(path.as_str(), "/api/health" | "/api/ready") {
                continue;
            }
            operation["security"] = json!([{"adminBearer":[]}]);
            let mut errors = vec![401, 500];
            if method != "get" {
                errors.extend([409, 503]);
                if method != "delete" {
                    errors.extend([400, 413, 415, 422]);
                }
                if path.contains("{id}") || path == "/api/policy" {
                    errors.push(404);
                }
            }
            if path == "/api/config" {
                operation["responses"]["200"]["headers"]["ETag"] = json!({
                    "description":"Quoted configuration revision for If-Match.",
                    "schema":{"type":"string"}, "example":"\"12\""
                });
            }
            if path == "/api/policy" || (path == "/api/forwards/{id}" && method == "put") {
                let mut parameters = operation["parameters"]
                    .take()
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                parameters.push(json!({
                    "name":"If-Match","in":"header","required":true,
                    "description":"Single ETag from GET /api/config.",
                    "schema":{"type":"string","pattern":"^\"(0|[1-9][0-9]*)\"$"}, "example":"\"12\""
                }));
                operation["parameters"] = json!(parameters);
            }
            for status in errors {
                operation["responses"][status.to_string()] =
                    json!({"$ref":format!("#/components/responses/Error{status}")});
            }
        }
    }
    serde_json::to_string_pretty(&document).unwrap()
}
