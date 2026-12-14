//! Repository Actions configuration. Secret payloads never enter tool arguments.
use crate::{
    capability::Feature,
    context::Session,
    forge::{ApiError, Forge, http::Http},
    secret::Secret,
    tools::ToolError,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Method;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Read;

pub const MAX_BYTES: usize = 48 * 1024;
const SOURCES: &str = "GITFORGE_MCP_ACTIONS_SOURCES";

/// Only the operator can grant a source, and only for one exact destination.
/// A secret grant must never authorize publishing a readable variable.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    repo: String,
    kind: String,
    name: String,
    file: Option<String>,
    env: Option<String>,
    #[serde(default)]
    base64: bool,
}

pub fn encode_source(bytes: Vec<u8>, base64: bool) -> Result<Secret, ToolError> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES || (base64 && bytes.len() > MAX_BYTES * 3 / 4) {
        return Err(error("Source must contain 1 to 49152 bytes after encoding"));
    }
    Ok(Secret::new(if base64 {
        STANDARD.encode(bytes)
    } else {
        String::from_utf8(bytes).map_err(|_| error("Source must be UTF-8 or use base64"))?
    }))
}

fn source(p: &Params, repo: &str, grants: &[Grant]) -> Result<Secret, ToolError> {
    let denied = || error("Source not authorized for this repository, kind, name and encoding");
    let grant = grants
        .iter()
        .find(|g| {
            g.repo == repo
                && g.kind == p.kind
                && Some(&g.name) == p.name.as_ref()
                && g.file == p.file
                && g.env == p.env
                && g.base64 == p.base64
        })
        .ok_or_else(denied)?;
    let bytes = match (&grant.file, &grant.env) {
        (Some(file), None) => {
            let path = std::path::Path::new(file);
            let failed = |_| error("Cannot read authorized source file");
            if !path.is_absolute() || !path.symlink_metadata().map_err(failed)?.is_file() {
                return Err(denied());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .map_err(failed)?
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(failed)?;
            bytes
        }
        (None, Some(key)) if !key.is_empty() && !key.contains(['=', '\0']) => std::env::var(key)
            .map_err(|_| error("Cannot read authorized environment source"))?
            .into_bytes(),
        _ => return Err(denied()),
    };
    encode_source(bytes, p.base64)
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// list (default), set or delete.
    #[serde(default = "list")]
    pub action: String,
    /// secrets (default) or variables. Variables are returned as plaintext.
    #[serde(default = "secrets")]
    pub kind: String,
    pub name: Option<String>,
    /// Absolute path preauthorized by the server operator for this destination.
    pub file: Option<String>,
    /// Environment name preauthorized for this destination.
    pub env: Option<String>,
    /// Encode source bytes as base64 before sending.
    #[serde(default)]
    pub base64: bool,
    /// Explicitly permit replacing an existing entry.
    #[serde(default)]
    pub replace: bool,
    /// Acknowledge irreversible deletion. Required only for delete.
    #[serde(default)]
    pub confirm_delete: bool,
}
fn list() -> String {
    "list".into()
}
fn secrets() -> String {
    "secrets".into()
}
fn error(s: &str) -> ToolError {
    ToolError(s.into())
}
fn safe_error(_: ApiError) -> ToolError {
    error(
        "Actions configuration request failed; check access and token Secrets/Variables permissions. A write may have completed; inspect names before retrying.",
    )
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !s.to_ascii_uppercase().starts_with("GITHUB_")
        && !s.to_ascii_uppercase().starts_with("GITEA_")
        && !s.to_ascii_uppercase().starts_with("FORGEJO_")
}
fn check_delete_confirmation(p: &Params) -> Result<(), ToolError> {
    if p.action == "delete" && !p.confirm_delete {
        return Err(error(
            "Deletion is irreversible; set confirm_delete=true to delete the named entry. Previous secret values cannot be recovered.",
        ));
    }
    if p.action != "delete" && p.confirm_delete {
        return Err(error("confirm_delete is valid only for delete"));
    }
    Ok(())
}

pub async fn run(session: &Session, p: &Params, stdin: Option<Secret>) -> Result<Value, ToolError> {
    if !matches!(p.action.as_str(), "list" | "set" | "delete")
        || !matches!(p.kind.as_str(), "secrets" | "variables")
    {
        return Err(error("Invalid action or kind"));
    }
    check_delete_confirmation(p)?;
    let feature = if p.action == "list" {
        Feature::ActionsConfigRead
    } else {
        Feature::ActionsConfigWrite
    };
    if !session.capabilities.is_available(feature) {
        return Err(error("Actions configuration capability unavailable"));
    }
    if p.action != "list" && !p.name.as_deref().is_some_and(valid_name) {
        return Err(error("A valid Actions name is required"));
    }
    let mut sources = 0;
    if p.file.is_some() {
        sources += 1;
    }
    if p.env.is_some() {
        sources += 1;
    }
    if stdin.is_some() {
        sources += 1;
    }
    if (p.action == "set" && sources != 1)
        || (p.action != "set" && (sources != 0 || p.base64 || p.replace))
    {
        return Err(error(
            "Set requires exactly one file, env or CLI stdin source; sources and flags are valid only for set",
        ));
    }
    let value = if let Some(value) = stdin {
        if p.kind != "secrets" {
            return Err(error("stdin is only for secrets"));
        }
        Some(value)
    } else if p.action == "set" {
        let repo = format!(
            "{}/{}",
            session.repo.base_url.as_str().trim_end_matches('/'),
            session.repo.full_name()
        );
        let grants: Vec<Grant> = std::env::var(SOURCES)
            .ok()
            .and_then(|v| serde_json::from_str(&v).ok())
            .ok_or_else(|| error("Configure GITFORGE_MCP_ACTIONS_SOURCES before using set"))?;
        Some(source(p, &repo, &grants)?)
    } else {
        None
    };
    session
        .forge
        .actions_config(
            &session.repo,
            &p.kind,
            p.name.as_deref(),
            value.as_ref(),
            p.action == "delete",
            p.replace,
        )
        .await
        .map_err(|e| match e {
            ApiError::Unavailable { reason }
                if reason == "Entry exists; set replace=true to overwrite" =>
            {
                error(&reason)
            }
            other => safe_error(other),
        })
}

fn invalid_listing() -> ApiError {
    ApiError::Unavailable {
        reason: "Invalid or incomplete Actions listing".into(),
    }
}

/// A short page can be a server limit. Without a total, require an empty page.
/// Never decide a name is free on the basis of a partial or malformed list.
async fn entries(http: &Http, url: &str, github: bool, kind: &str) -> Result<Vec<Value>, ApiError> {
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = None;
    for page in 1..=100 {
        let endpoint = format!("{url}?page={page}&per_page=50&limit=50");
        let response = http.actions_request(Method::GET, &endpoint, None).await?;
        let header = response
            .headers()
            .get("x-total-count")
            .map(|h| {
                h.to_str()
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .ok_or_else(invalid_listing)
            })
            .transpose()?;
        let body: Value = response.json().await.map_err(|_| invalid_listing())?;
        let batch = if github {
            let count = body["total_count"].as_u64().ok_or_else(invalid_listing)?;
            if header.is_some_and(|n| n != count) {
                return Err(invalid_listing());
            }
            total = checked_total(total, Some(count))?;
            &body[kind]
        } else {
            total = checked_total(total, header)?;
            &body
        };
        let batch = batch.as_array().ok_or_else(invalid_listing)?;
        for v in batch {
            let name = v["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .ok_or_else(invalid_listing)?;
            if !seen.insert(name.to_ascii_uppercase()) {
                return Err(invalid_listing());
            }
            let mut row = json!({"name":name});
            for key in ["created_at", "updated_at"] {
                if let Some(timestamp) = v[key].as_str() {
                    row[key] = json!(timestamp);
                }
            }
            if kind == "variables" {
                let field = if github { "value" } else { "data" };
                row["value"] = json!(v[field].as_str().ok_or_else(invalid_listing)?);
            }
            rows.push(row);
        }
        if total == Some(rows.len() as u64) || (total.is_none() && batch.is_empty()) {
            return Ok(rows);
        }
        if batch.is_empty() || total.is_some_and(|n| n < rows.len() as u64) {
            break;
        }
    }
    Err(invalid_listing())
}

fn checked_total(old: Option<u64>, new: Option<u64>) -> Result<Option<u64>, ApiError> {
    if old.is_some() && new.is_some() && old != new {
        return Err(invalid_listing());
    }
    Ok(old.or(new))
}

/// Shared API mechanics; GitHub seals secret payloads to the repository public key.
#[allow(clippy::too_many_arguments)]
pub async fn request(
    http: &Http,
    repo_url: &str,
    github: bool,
    kind: &str,
    name: Option<&str>,
    value: Option<&Secret>,
    delete: bool,
    replace: bool,
) -> Result<Value, ApiError> {
    let url = format!("{repo_url}/actions/{kind}");
    let endpoint = url::Url::parse(repo_url).map_err(|_| invalid_listing())?;
    if endpoint.scheme() != "https" && !matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]")) {
        return Err(ApiError::Unavailable {
            reason: "Actions configuration requires HTTPS".into(),
        });
    }
    let rows = entries(http, &url, github, kind).await?;
    if value.is_none() && !delete {
        return Ok(json!({"kind":kind,"items":rows}));
    }
    let name = name.unwrap_or_default();
    let exists = rows.iter().any(|r| {
        r["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    });
    if value.is_some() && exists && !replace {
        return Err(ApiError::Unavailable {
            reason: "Entry exists; set replace=true to overwrite".into(),
        });
    }
    let target = format!("{url}/{name}");
    if delete {
        http.actions_request(Method::DELETE, &target, None).await?;
    } else if let Some(value) = value {
        if kind == "secrets" {
            let body = if github {
                let key: Value = http
                    .actions_request(Method::GET, &format!("{url}/public-key"), None)
                    .await?
                    .json()
                    .await
                    .map_err(|_| invalid_listing())?;
                let invalid = || ApiError::Unavailable {
                    reason: "Invalid repository public key".into(),
                };
                let key_id = key["key_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(invalid)?;
                let bytes = STANDARD
                    .decode(key["key"].as_str().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
                let bytes: [u8; 32] = bytes.try_into().map_err(|_| invalid())?;
                let message = value.expose().as_bytes();
                let mut encrypted = vec![0; message.len() + dryoc::constants::CRYPTO_BOX_SEALBYTES];
                dryoc::classic::crypto_box::crypto_box_seal(&mut encrypted, message, &bytes)
                    .map_err(|_| invalid())?;
                json!({"key_id":key_id,"encrypted_value":STANDARD.encode(encrypted)})
            } else {
                json!({"data":value.expose()})
            };
            http.actions_request(Method::PUT, &target, Some(&body))
                .await?;
        } else {
            let body = json!({"name":name,"value":value.expose()});
            if exists {
                if github {
                    http.actions_request(Method::PATCH, &target, Some(&body))
                        .await?;
                } else {
                    http.actions_request(Method::PUT, &target, Some(&body))
                        .await?;
                }
            } else {
                let create = if github {
                    url.as_str()
                } else {
                    target.as_str()
                };
                http.actions_request(Method::POST, create, Some(&body))
                    .await?;
            }
        }
    }
    Ok(
        json!({"kind":kind,"name":name,"operation":if delete {"deleted"} else if exists {"replaced"} else {"created"},"reversible":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_requires_explicit_confirmation() {
        for kind in ["secrets", "variables"] {
            for confirmation in [json!({}), json!({"confirm_delete": false})] {
                let mut input = json!({"action": "delete", "kind": kind, "name": "EXAMPLE"});
                input
                    .as_object_mut()
                    .unwrap()
                    .extend(confirmation.as_object().unwrap().clone());
                let p: Params = serde_json::from_value(input).unwrap();
                let e = check_delete_confirmation(&p).unwrap_err();
                assert!(e.0.contains("irreversible"));
                assert!(e.0.contains("confirm_delete=true"));
            }
            let p: Params = serde_json::from_value(json!({"action": "delete", "kind": kind, "name": "EXAMPLE", "confirm_delete": true})).unwrap();
            assert!(check_delete_confirmation(&p).is_ok());
        }
        for action in ["list", "set"] {
            let p: Params =
                serde_json::from_value(json!({"action": action, "confirm_delete": true})).unwrap();
            assert!(check_delete_confirmation(&p).is_err());
        }
    }

    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    #[test]
    fn arguments_never_accept_inline_values() {
        assert!(serde_json::from_value::<Params>(json!({"value":"payload"})).is_err());
        assert!(valid_name("SIGNING_KEY"));
        for name in ["", "../key", "1KEY", "github_TOKEN"] {
            assert!(!valid_name(name));
        }
    }

    #[tokio::test]
    async fn list_allowlists_metadata_and_replacement_requires_consent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/actions/secrets"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("X-Total-Count", "1")
                    .set_body_json(
                        json!([{"name":"KEY","data":"private-payload","created_at":"today"}]),
                    ),
            )
            .mount(&server)
            .await;
        let http = Http::new("example.com", None, crate::forge::http::TokenScheme::Token);
        let result = request(
            &http,
            &server.uri(),
            false,
            "secrets",
            None,
            None,
            false,
            false,
        )
        .await
        .unwrap();
        assert!(!result.to_string().contains("private-payload"));
        let result = request(
            &http,
            &server.uri(),
            false,
            "secrets",
            Some("KEY"),
            Some(&Secret::new("private-payload")),
            false,
            false,
        )
        .await;
        assert!(matches!(result, Err(ApiError::Unavailable { .. })));
        assert!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method == "GET")
        );
    }

    #[tokio::test]
    async fn github_seals_secret_and_discards_write_reply() {
        let server = MockServer::start().await;
        let (public, private) = dryoc::classic::crypto_box::crypto_box_keypair();
        Mock::given(method("GET"))
            .and(path("/actions/secrets"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"total_count":0,"secrets":[]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/actions/secrets/public-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"key":STANDARD.encode(public),"key_id":"test-key"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/actions/secrets/KEY"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(json!({"data":"private-payload"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let http = Http::new("example.com", None, crate::forge::http::TokenScheme::Bearer);
        let reply = request(
            &http,
            &server.uri(),
            true,
            "secrets",
            Some("KEY"),
            Some(&Secret::new("private-payload")),
            false,
            false,
        )
        .await
        .unwrap();
        assert!(!reply.to_string().contains("private-payload"));
        let requests = server.received_requests().await.unwrap();
        let sent: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
        let encrypted = STANDARD
            .decode(sent["encrypted_value"].as_str().unwrap())
            .unwrap();
        let mut plaintext = [0; b"private-payload".len()];
        dryoc::classic::crypto_box::crypto_box_seal_open(
            &mut plaintext,
            &encrypted,
            &public,
            &private,
        )
        .unwrap();
        assert_eq!(&plaintext, b"private-payload");
    }

    #[test]
    fn source_requires_matching_destination_and_limits_binary_input() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), [0xff, 0, 1]).unwrap();
        let repo = "https://example.com/acme/widgets";
        let grants: Vec<Grant> = serde_json::from_value(json!([
            {"repo":repo,"kind":"secrets","name":"CERT","file":file.path(),"base64":true}
        ]))
        .unwrap();
        let mut p: Params =
            serde_json::from_value(json!({"name":"CERT","file":file.path(),"base64":true}))
                .unwrap();
        assert_eq!(source(&p, repo, &grants).unwrap().expose(), "/wAB");
        assert!(source(&p, "https://example.com/acme/other", &grants).is_err());
        p.kind = "variables".into();
        assert!(source(&p, repo, &grants).is_err());
        p.kind = secrets();
        p.base64 = false;
        assert!(source(&p, repo, &grants).is_err());
        assert!(encode_source(vec![255], false).is_err());
        assert!(encode_source(vec![], false).is_err());
        assert!(encode_source(vec![1; MAX_BYTES + 1], false).is_err());
        assert!(encode_source(vec![1; MAX_BYTES * 3 / 4 + 1], true).is_err());
    }

    #[tokio::test]
    async fn incomplete_or_repeated_pages_never_authorize_a_write() {
        use wiremock::matchers::query_param;
        for second in [
            json!([{"name":"KEY"}]),
            json!([]),
            json!([{"name":"OTHER"}]),
            json!([{}]),
            json!({}),
        ] {
            let server = MockServer::start().await;
            for (page, body) in [("1", json!([{"name":"OTHER"}])), ("2", second)] {
                Mock::given(method("GET"))
                    .and(query_param("page", page))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .insert_header("X-Total-Count", "2")
                            .set_body_json(body),
                    )
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            let http = Http::new("example.com", None, crate::forge::http::TokenScheme::Token);
            assert!(
                request(
                    &http,
                    &server.uri(),
                    false,
                    "secrets",
                    Some("key"),
                    Some(&Secret::new("private-payload")),
                    false,
                    false
                )
                .await
                .is_err()
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn writes_ignore_echoed_errors_and_never_follow_redirects() {
        for status in [307, 422, 503] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&server)
                .await;
            Mock::given(method("PUT"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("Location", format!("{}/other", server.uri()))
                        .set_body_json(json!({"message":"private-payload"})),
                )
                .expect(1)
                .mount(&server)
                .await;
            let http = Http::new("example.com", None, crate::forge::http::TokenScheme::Token);
            let err = request(
                &http,
                &server.uri(),
                false,
                "secrets",
                Some("KEY"),
                Some(&Secret::new("private-payload")),
                false,
                false,
            )
            .await
            .unwrap_err();
            assert!(!format!("{err:?}").contains("private-payload"));
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn github_variables_use_public_values_and_distinct_write_methods() {
        use wiremock::matchers::body_json;
        for exists in [false, true] {
            let forge = MockServer::start().await;
            let previous = if exists {
                vec![json!({"name":"REGION","value":"west"})]
            } else {
                vec![]
            };
            Mock::given(method("GET"))
                .and(path("/actions/variables"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "total_count":previous.len(),"variables":previous
                })))
                .mount(&forge)
                .await;
            let http = Http::new("example.com", None, crate::forge::http::TokenScheme::Bearer);
            if exists {
                let rows = request(
                    &http,
                    &forge.uri(),
                    true,
                    "variables",
                    None,
                    None,
                    false,
                    false,
                )
                .await
                .unwrap();
                assert_eq!(rows["items"][0]["value"], "west");
            }
            let target = if exists {
                "/actions/variables/REGION"
            } else {
                "/actions/variables"
            };
            Mock::given(method(if exists { "PATCH" } else { "POST" }))
                .and(path(target))
                .and(body_json(json!({"name":"REGION","value":"east"})))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&forge)
                .await;
            let result = request(
                &http,
                &forge.uri(),
                true,
                "variables",
                Some("REGION"),
                Some(&Secret::new("east")),
                false,
                exists,
            )
            .await
            .unwrap();
            assert_eq!(
                result["operation"],
                if exists { "replaced" } else { "created" }
            );
            assert!(!result.to_string().contains("east"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn source_refuses_file_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("cert");
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "fixture").unwrap();
        std::os::unix::fs::symlink(file.path(), &link).unwrap();
        let repo = "https://example.com/acme/widgets";
        let grants: Vec<Grant> = serde_json::from_value(json!([
            {"repo":repo,"kind":"secrets","name":"CERT","file":link}
        ]))
        .unwrap();
        let p: Params = serde_json::from_value(json!({"name":"CERT","file":link})).unwrap();
        assert!(source(&p, repo, &grants).is_err());
    }
}
