//! A fake self-managed GitLab holding one project in nested groups, and the
//! records it answers with.

use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::forge::{TOKEN, git, token_env};

pub const PROJECT: &str = "/api/v4/projects/acme%2Fplatform%2Fwidgets";
pub const FORK: &str = "/api/v4/projects/dev%2Fwidgets";
pub const DEVELOPER: u64 = 30;
pub const MAINTAINER: u64 = 40;

pub fn args(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

pub async fn get(forge: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(forge)
        .await;
}

/// `body` at `at`, only for a signed-in caller.
pub async fn get_signed_in(forge: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(forge)
        .await;
}

/// A GitLab 18.6 holding acme/platform/widgets, where the caller has
/// `level`, and a checkout of it on `main` with one commit, whose sha is
/// returned.
pub async fn fake_gitlab(dir: &std::path::Path, level: u64) -> (MockServer, String) {
    let forge = MockServer::start().await;
    get_signed_in(&forge, "/api/v4/version", json!({ "version": "18.6.1-ee" })).await;
    get_signed_in(
        &forge,
        "/api/v4/user",
        json!({ "id": 5, "username": "dev" }),
    )
    .await;
    get_signed_in(
        &forge,
        PROJECT,
        json!({
            "path_with_namespace": "acme/platform/widgets", "default_branch": "main",
            "visibility": "internal", "archived": false, "builds_access_level": "enabled",
            "permissions": { "project_access": null, "group_access": { "access_level": level } }
        }),
    )
    .await;
    super::git_checkout(dir, &format!("{}/acme/platform/widgets.git", forge.uri()));
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let host = forge.uri().trim_start_matches("http://").to_owned();
    super::write_config(dir, &format!("[hosts.\"{host}\"]\nkind = \"gitlab\"\n"));
    let sha = git(dir, &["rev-parse", "HEAD"]);
    (forge, sha)
}

pub async fn start(dir: &std::path::Path, forge: &MockServer) -> super::Client {
    super::start(dir, &[(token_env(forge).as_str(), TOKEN)]).await
}

pub fn pipeline(id: u64, sha: &str, status: &str) -> Value {
    json!({
        "id": id, "iid": 3, "sha": sha, "ref": "main", "status": status, "source": "push",
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/pipelines/{id}"),
        "started_at": "2026-11-09T10:00:00.000Z", "finished_at": "2026-11-09T10:05:00.000Z"
    })
}

pub fn with(mut body: Value, fields: Value) -> Value {
    for (k, v) in fields.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

pub fn job(id: u64, name: &str, status: &str) -> Value {
    json!({
        "id": id, "name": name, "status": status, "allow_failure": false,
        "started_at": "2026-11-09T10:00:00.000Z", "finished_at": "2026-11-09T10:02:00.000Z",
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/jobs/{id}")
    })
}

/// The pipelines GitLab lists for `sha`, and the merge requests it is in.
pub async fn commit(forge: &MockServer, sha: &str, pipelines: Vec<Value>, requests: Value) {
    Mock::given(method("GET"))
        .and(path(format!("{PROJECT}/pipelines")))
        .and(query_param("sha", sha))
        .respond_with(ResponseTemplate::new(200).set_body_json(pipelines))
        .mount(forge)
        .await;
    get(
        forge,
        &format!("{PROJECT}/repository/commits/{sha}/merge_requests"),
        requests,
    )
    .await;
}

/// A pipeline read alone, with its jobs and trigger jobs.
pub async fn detail(forge: &MockServer, project: &str, body: Value, jobs: Value, triggers: Value) {
    let at = format!("{project}/pipelines/{}", body["id"]);
    get(forge, &at, body).await;
    get(forge, &format!("{at}/jobs"), jobs).await;
    get(forge, &format!("{at}/bridges"), triggers).await;
}

pub fn merge_request(iid: u64, state: &str, updated: &str) -> Value {
    json!({
        "iid": iid, "title": "Add widgets", "state": state, "draft": false,
        "author": { "username": "dev" }, "source_branch": "topic", "target_branch": "main",
        "sha": "f".repeat(40), "detailed_merge_status": "not_approved", "has_conflicts": false,
        "labels": ["ready"], "updated_at": updated,
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/merge_requests/{iid}")
    })
}

/// `fields` on the project, over what `fake_gitlab` gave it.
pub async fn project(forge: &MockServer, fields: Value) {
    let body = json!({
        "path_with_namespace": "acme/platform/widgets", "default_branch": "main",
        "description": "Widgets", "visibility": "internal", "archived": false,
        "issues_access_level": "enabled", "wiki_access_level": "private",
        "merge_method": "merge", "squash_option": "default_off",
        "remove_source_branch_after_merge": false,
        "only_allow_merge_if_pipeline_succeeds": false,
        "only_allow_merge_if_all_discussions_are_resolved": false,
        "permissions": { "project_access": { "access_level": MAINTAINER }, "group_access": null }
    });
    instead(forge, PROJECT, with(body, fields)).await;
}

/// `body` at `at`, whatever was there before.
pub async fn instead(forge: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .with_priority(1)
        .mount(forge)
        .await;
}

/// Answers a write at `at` with `status` and `body`.
pub async fn takes(forge: &MockServer, verb: &str, at: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(forge)
        .await;
}

/// Every write `forge` was sent, in order: method, path and body.
pub async fn writes(forge: &MockServer) -> Vec<(String, String, Value)> {
    let requests = forge.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.method.as_str() != "GET")
        .map(|r| {
            (
                r.method.to_string(),
                r.url.path().to_owned(),
                serde_json::from_slice(&r.body).unwrap_or_default(),
            )
        })
        .collect()
}
