//! `gitforge-mcp ui`, run as a process against a fake Gitea: what its pages
//! say about a run, a workflow file and a log, and whom it answers.

mod common;

use std::path::Path;

use base64::Engine;
use common::forge::{TOKEN, fake_gitea, git, one_commit, token_env};
use common::ui::{Page, edges, node};
use reqwest::header::{COOKIE, HOST, ORIGIN, SET_COOKIE};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SHARDS: &str = include_str!("fixtures/workflows/shards.yml");
const FORK_JOIN: &str = include_str!("fixtures/workflows/fork-join.yml");

/// A commit with both fixtures as Gitea workflows; returns its sha.
fn with_workflows(dir: &Path) -> String {
    one_commit(dir);
    let workflows = dir.join(".gitea/workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(workflows.join("shards.yml"), SHARDS).unwrap();
    std::fs::write(workflows.join("fork-join.yml"), FORK_JOIN).unwrap();
    git(dir, &["add", ".gitea"]);
    git(dir, &["commit", "-q", "-m", "workflows"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn job(id: u64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "name": name, "status": status, "conclusion": conclusion,
        "started_at": "2026-11-09T10:00:00Z", "completed_at": conclusion.map(|_| "2026-11-09T10:02:00Z")
    })
}

/// A Gitea where `sha` has one run (number 7) of fork-join.yml.
async fn forge_with_run(dir: &Path, sha: &str) -> MockServer {
    let forge = fake_gitea("1.25.3").await;
    let at = |rest: &str| path(format!("/api/v1/repos/acme/widgets{rest}"));
    Mock::given(method("GET"))
        .and(at("/actions/runs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": 1,
            "workflow_runs": [{
                "id": 41, "run_number": 7, "head_sha": sha, "head_branch": "main",
                "event": "push", "status": "in_progress", "conclusion": null,
                "display_title": "<b>one</b>", "path": "fork-join.yml@refs/heads/main",
                "started_at": "2026-11-09T10:00:00Z"
            }]
        })))
        .mount(&forge)
        .await;
    Mock::given(method("GET"))
        .and(at("/actions/runs/41/jobs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "jobs": [
            job(5, "prepare", "completed", Some("success")),
            job(6, "lint", "completed", Some("failure")),
            job(8, "unit tests", "in_progress", None),
            job(9, "build", "completed", Some("success")),
        ] })))
        .mount(&forge)
        .await;
    Mock::given(method("GET"))
        .and(at("/actions/jobs/6/logs"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string("\u{1b}[31mbad\u{1b}[0m <script>\n"),
        )
        .mount(&forge)
        .await;
    let remote = format!("{}/acme/widgets.git", forge.uri());
    git(dir, &["remote", "set-url", "origin", &remote]);
    forge
}

async fn open(dir: &Path, forge: &MockServer) -> Page {
    Page::open(dir, &[(token_env(forge).as_str(), TOKEN)]).await
}

#[tokio::test]
async fn a_run_address_survives_the_trip_from_lookup_to_graph() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let url = format!("{}/acme/widgets/actions/runs/941", forge.uri());
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/acme/widgets/actions/runs/941"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 941, "run_number": 17, "html_url": url, "head_sha": sha,
            "head_branch": "main", "event": "push", "status": "completed",
            "conclusion": "success", "path": "fork-join.yml@refs/heads/main"
        })))
        .mount(&forge)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/acme/widgets/actions/runs/941/jobs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"jobs": []})))
        .mount(&forge)
        .await;
    let page = open(dir.path(), &forge).await;
    let commit = page.json(&format!("/api/commit?run={url}")).await;
    assert_eq!(commit["runs"][0]["id"]["run"], url);
    let graph = page.json(&format!("/api/graph?run={url}")).await;
    assert_eq!(graph["run"]["number"], 17, "{graph}");
}

#[tokio::test]
async fn a_run_is_drawn_with_its_states_and_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;

    let commit = page.json("/api/commit").await;
    assert_eq!(commit["sha"], sha.as_str(), "{commit}");
    assert_eq!(commit["runs"][0]["id"], json!({ "run": 7 }));
    assert_eq!(
        commit["workflows"],
        json!([
            ".gitea/workflows/fork-join.yml",
            ".gitea/workflows/shards.yml"
        ])
    );

    let run = page.json("/api/graph?run=7").await;
    assert_eq!(run["finished"], false);
    assert_eq!(run["graph"]["dependencies"], "workflow_file");
    assert_eq!(run["graph"]["edges"].as_array().unwrap().len(), 6);
    assert_eq!(node(&run, "lint")["state"], "failure");
    assert_eq!(node(&run, "unit tests")["state"], "running");
    let publish = node(&run, "publish");
    assert!(publish["state"].is_null(), "{publish}");
    let note = publish["note"].as_str().unwrap();
    assert!(note.contains("doesn't list it yet"), "{note}");
}

#[tokio::test]
async fn passed_jobs_can_be_drawn_as_one() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;

    let run = page.json("/api/graph?run=7&group=passed").await;
    let group = node(&run, "2 jobs passed");
    assert_eq!(group["members"], json!(["prepare", "build"]));
    assert_eq!(
        edges(&run),
        [
            "2 jobs passed > lint",
            "2 jobs passed > publish",
            "2 jobs passed > unit tests",
            "lint > publish",
            "unit tests > publish"
        ]
    );
    // A job outside the group still has its log.
    let key = node(&run, "lint")["key"].as_str().unwrap();
    page.json(&format!("/api/log?run=7&job={key}")).await;

    // Nothing was skipped, so asking for that group too changes nothing.
    let both = page.json("/api/graph?run=7&group=passed,skipped").await;
    assert_eq!(both["graph"]["edges"], run["graph"]["edges"]);

    let kept = page.json("/api/graph?run=7&group=passed&keep=build").await;
    assert_eq!(kept["graph"]["nodes"].as_array().unwrap().len(), 5);
    let refused = page.get("/api/graph?run=7&group=passed,other").await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_preview_says_nothing_ran() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;

    let ask = |file: &str| format!("/api/preview?sha={sha}&workflow={file}");
    let found = page.json(&ask(".gitea/workflows/shards.yml")).await;
    let nodes = found["graph"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 56);
    assert_eq!(found["graph"]["edges"].as_array().unwrap().len(), 217);
    assert!(nodes.iter().all(|n| n["state"].is_null()));
    assert_eq!(found["preview"]["name"], "Release images");
    assert!(found.get("run").is_none());

    // Only the workflow files of a commit can be read, nothing else.
    std::fs::write(dir.path().join("secret.txt"), "private").unwrap();
    for file in [
        "secret.txt",
        ".gitea/workflows/../../secret.txt",
        "/etc/hosts",
    ] {
        let refused = page.get(&ask(file)).await;
        assert_eq!(refused.status(), StatusCode::BAD_GATEWAY, "{file}");
        assert!(
            refused
                .text()
                .await
                .unwrap()
                .contains("there is no workflow")
        );
    }
    let refused = page
        .get("/api/preview?sha=--output=x&workflow=.gitea/workflows/shards.yml")
        .await;
    assert!(refused.text().await.unwrap().contains("full commit sha"));
}

#[tokio::test]
async fn a_log_is_plain_text_and_only_of_the_runs_own_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;

    let run = page.json("/api/graph?run=7").await;
    let key = node(&run, "lint")["key"].as_str().unwrap().to_owned();
    let found = page.json(&format!("/api/log?run=7&job={key}")).await;
    let text = found["log"]["text"].as_str().unwrap();
    assert_eq!(text.trim_end(), "bad <script>");

    let refused = page.get("/api/log?run=7&job=other").await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn no_reply_has_the_token_or_the_keys() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;
    let session = page.cookie.split('=').nth(1).unwrap();
    let launch = page.link.split("key=").nth(1).unwrap();
    assert_ne!(session, launch);
    for path in [
        "/",
        "/app.js",
        "/style.css",
        "/icon.svg",
        "/api/context",
        "/api/commit",
        "/api/graph?run=7",
        "/api/recent?run=7",
        "/api/log?run=7&job=lint",
        "/api/graph?run=999",
        "/api/graph?run=x",
        "/nowhere",
    ] {
        let reply = page.get(path).await;
        let headers = format!("{:?}", reply.headers());
        assert!(headers.contains("default-src 'none'"), "{path}: {headers}");
        assert!(headers.contains("no-store"), "{path}: {headers}");
        let all = headers + &reply.text().await.unwrap();
        for secret in [TOKEN, session, launch] {
            assert!(!all.contains(secret), "{path} has a secret");
        }
    }
}

#[tokio::test]
async fn others_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;
    let url = format!("{}/api/context", page.base);
    let status = async |request: reqwest::RequestBuilder| {
        let reply = request.send().await.unwrap();
        let headers = reply.headers();
        assert!(!headers.contains_key("access-control-allow-origin"));
        assert!(!headers.contains_key(SET_COOKIE));
        reply.status()
    };
    let with_cookie = |m: Method| page.http.request(m, &url).header(COOKIE, &page.cookie);

    assert_eq!(status(page.http.get(&url)).await, StatusCode::FORBIDDEN);
    assert_eq!(
        status(page.http.get(&page.link)).await,
        StatusCode::FORBIDDEN
    );
    let rebound = with_cookie(Method::GET).header(HOST, "attacker.example.com");
    assert_eq!(status(rebound).await, StatusCode::MISDIRECTED_REQUEST);
    let other_site = with_cookie(Method::GET).header(ORIGIN, "https://attacker.example.com");
    assert_eq!(status(other_site).await, StatusCode::FORBIDDEN);
    let write = status(with_cookie(Method::POST)).await;
    assert_eq!(write, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(status(with_cookie(Method::GET)).await, StatusCode::OK);

    // Every request the forge got was a read.
    let sent = forge.received_requests().await.unwrap();
    assert!(sent.iter().all(|r| r.method.as_str() == "GET"));
}

/// Without a checkout that has the commit, the files come from the forge.
#[tokio::test]
async fn workflow_files_are_read_through_the_forge() {
    let dir = tempfile::tempdir().unwrap();
    with_workflows(dir.path());
    let sha = "5".repeat(40);
    let forge = forge_with_run(dir.path(), &sha).await;
    let at = "/api/v1/repos/acme/widgets/contents/.gitea/workflows";
    let file = |name: &str| json!({ "path": format!(".gitea/workflows/{name}"), "type": "file" });
    let mut whole = file("fork-join.yml");
    whole["content"] = base64::engine::general_purpose::STANDARD
        .encode(FORK_JOIN)
        .into();
    for (route, body) in [
        (
            at.to_owned(),
            json!([file("fork-join.yml"), file("notes.md")]),
        ),
        (format!("{at}/fork-join.yml"), whole),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .and(query_param("ref", sha.as_str()))
            .and(header("authorization", format!("token {TOKEN}").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&forge)
            .await;
    }
    let page = open(dir.path(), &forge).await;
    let commit = page.json("/api/commit?run=7").await;
    assert_eq!(commit["runs"][0]["sha"], sha.as_str(), "{commit}");
    let run = page.json("/api/graph?run=7").await;
    assert_eq!(run["graph"]["dependencies"], "workflow_file", "{run}");
    assert_eq!(run["graph"]["edges"].as_array().unwrap().len(), 6);
}

/// A file that can't be read leaves the run's jobs, and says why.
#[tokio::test]
async fn without_its_file_a_run_keeps_its_jobs_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &"5".repeat(40)).await;
    let page = open(dir.path(), &forge).await;
    let run = page.json("/api/graph?run=7").await;
    assert_eq!(run["graph"]["dependencies"], "unknown");
    assert_eq!(run["graph"]["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(node(&run, "lint")["needs_known"], false);
    let notices = run["graph"]["notices"].to_string();
    assert!(
        notices.contains("no workflow file named fork-join.yml"),
        "{notices}"
    );
}

#[tokio::test]
async fn a_run_with_no_past_runs_has_no_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let sha = with_workflows(dir.path());
    let forge = forge_with_run(dir.path(), &sha).await;
    let page = open(dir.path(), &forge).await;
    let reply = page.json("/api/estimate?run=7").await;
    assert!(reply["estimate"]["pass"].is_null(), "{reply}");
}
