//! Wire formats shared by the three forge drivers.
use super::{ApiError, EntryRequest, Http, Method, STANDARD, Value, json};
use base64::Engine;

const MAX_PAGES: u32 = 100;
const PUBLIC_KEY_BYTES: usize = 32;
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
    for page in 1..=MAX_PAGES {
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
        let (batch, count) = page_items(&body, github, kind, header)?;
        total = checked_total(total, count)?;
        let batch = batch.as_array().ok_or_else(invalid_listing)?;
        for v in batch {
            let name = v["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .ok_or_else(invalid_listing)?;
            if !seen.insert(name.to_ascii_uppercase()) {
                return Err(invalid_listing());
            }
            let row = public_fields(v, name, github, kind)?;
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

fn page_items<'a>(
    body: &'a Value,
    github: bool,
    kind: &str,
    header: Option<u64>,
) -> Result<(&'a Value, Option<u64>), ApiError> {
    if !github {
        return Ok((body, header));
    }
    let count = body["total_count"].as_u64().ok_or_else(invalid_listing)?;
    Ok((&body[kind], checked_total(header, Some(count))?))
}

fn public_fields(v: &Value, name: &str, github: bool, kind: &str) -> Result<Value, ApiError> {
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
    Ok(row)
}

fn checked_total(old: Option<u64>, new: Option<u64>) -> Result<Option<u64>, ApiError> {
    if old.is_some() && new.is_some() && old != new {
        return Err(invalid_listing());
    }
    Ok(old.or(new))
}

async fn sealed_body(
    http: &Http,
    url: &str,
    value: &crate::secret::Secret,
) -> Result<Value, ApiError> {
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
    let bytes: [u8; PUBLIC_KEY_BYTES] = bytes.try_into().map_err(|_| invalid())?;
    let message = value.expose().as_bytes();
    let mut encrypted = vec![0; message.len() + dryoc::constants::CRYPTO_BOX_SEALBYTES];
    dryoc::classic::crypto_box::crypto_box_seal(&mut encrypted, message, &bytes)
        .map_err(|_| invalid())?;
    Ok(json!({"key_id":key_id,"encrypted_value":STANDARD.encode(encrypted)}))
}

pub(crate) async fn request(
    http: &Http,
    repo_url: &str,
    github: bool,
    entry: EntryRequest<'_>,
) -> Result<Value, ApiError> {
    let EntryRequest {
        kind,
        name,
        value,
        delete,
        replace,
    } = entry;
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
                sealed_body(http, &url, value).await?
            } else {
                json!({"data":value.expose()})
            };
            http.actions_request(Method::PUT, &target, Some(&body))
                .await?;
        } else {
            let body = json!({"name":name,"value":value.expose()});
            let (method, endpoint) = match (github, exists) {
                (true, true) => (Method::PATCH, &target),
                (false, true) => (Method::PUT, &target),
                (true, false) => (Method::POST, &url),
                (false, false) => (Method::POST, &target),
            };
            http.actions_request(method, endpoint, Some(&body)).await?;
        }
    }
    Ok(
        json!({"kind":kind,"name":name,"operation":if delete {"deleted"} else if exists {"replaced"} else {"created"},"reversible":false}),
    )
}
