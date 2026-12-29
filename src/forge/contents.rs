//! Files in a repository at a commit, through the contents API that Gitea
//! and Forgejo share with GitHub.

use base64::Engine;
use serde::Deserialize;

use super::http::Http;
use super::{ApiError, segment};

#[derive(Deserialize)]
struct Entry {
    path: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Found {
    Directory(Vec<Entry>),
    File(Entry),
}

/// `repo` is the repository's API address. A path that steps out of the
/// repository would name another endpoint once the URL is resolved.
async fn read(http: &Http, repo: &str, path: &str, sha: &str) -> Result<Option<Found>, ApiError> {
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Ok(None);
    }
    let encoded: Vec<String> = path.split('/').map(segment).collect();
    let url = format!("{repo}/contents/{}?ref={}", encoded.join("/"), segment(sha));
    http.get_json_opt(&url).await
}

pub(super) async fn dir(
    http: &Http,
    repo: &str,
    path: &str,
    sha: &str,
) -> Result<Vec<String>, ApiError> {
    Ok(match read(http, repo, path, sha).await? {
        Some(Found::Directory(entries)) => entries
            .into_iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.path)
            .collect(),
        Some(Found::File(_)) | None => Vec::new(),
    })
}

pub(super) async fn file(
    http: &Http,
    repo: &str,
    path: &str,
    sha: &str,
) -> Result<Option<String>, ApiError> {
    let Some(Found::File(entry)) = read(http, repo, path, sha).await? else {
        return Ok(None);
    };
    // GitHub breaks the text into lines.
    let encoded: String = entry
        .content
        .unwrap_or_default()
        .split_ascii_whitespace()
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map(|bytes| Some(String::from_utf8_lossy(&bytes).into_owned()))
        .map_err(|_| ApiError::Unavailable {
            reason: format!("the forge sent {path} in a form that can't be read"),
        })
}
