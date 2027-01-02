//! `gitforge-mcp http`: the real binary, spoken to in plain HTTP requests
//! rather than through rmcp's client, against a fake forge. Who gets in,
//! what each client may do, and what happens when a client or the server
//! goes away in the middle of a call.

mod common;

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::forge::{TOKEN, mount_user_and_repo, token_env};
use gitforge_mcp::http::token::TokenHash;
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// The clients' tokens. The phone may control CI; the chat only reads.
const PHONE: &str = "phone-token-phone-token-phone-token";
const CHAT: &str = "chat-token-chat-token-chat-token-chat";
const LEGACY: &str = "2025-06-18";
const MODERN: &str = "2026-07-28";
const START_TIMEOUT: Duration = Duration::from_secs(30);

const API: &str = "/api/v1/repos/acme/widgets";
const DISPATCH: &str = "/api/v1/repos/acme/widgets/actions/workflows/deploy.yml/dispatches";
const DISPATCHED_RUN: &str = "/api/v1/repos/acme/widgets/actions/runs/77";
/// How long the forge takes to accept a dispatch.
const SLOW_WRITE: Duration = Duration::from_millis(1500);

async fn get(forge: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(forge)
        .await;
}

/// A Gitea where `main` has one run, whose jobs are one running and one
/// waiting for a runner, and which takes its time to accept a dispatch. The
/// server's account is an admin, so only grants limit its clients.
async fn busy_forge() -> MockServer {
    let forge = MockServer::start().await;
    mount_busy(&forge).await;
    forge
}

async fn mount_busy(forge: &MockServer) {
    let version = json!({ "version": "1.26.4" });
    get(forge, "/api/v1/version", version).await;
    mount_user_and_repo(forge).await;
    let admin = json!({
        "full_name": "acme/widgets", "default_branch": "main", "private": true,
        "archived": false, "has_actions": true,
        "permissions": { "admin": true, "push": true, "pull": true }
    });
    Mock::given(method("GET"))
        .and(path(API))
        .respond_with(ResponseTemplate::new(200).set_body_json(admin))
        .with_priority(1)
        .mount(forge)
        .await;
    let runs = json!({ "total_count": 1, "workflow_runs": [{
        "id": 41, "run_number": 7, "head_sha": SHA, "head_branch": "main",
        "event": "push", "status": "in_progress", "conclusion": null,
        "display_title": "one", "path": "ci.yml@refs/heads/main",
        "started_at": "2026-11-09T10:00:00Z"
    }]});
    get(forge, &format!("{API}/actions/runs"), runs).await;
    let jobs = json!({ "jobs": [
        { "id": 5, "name": "build", "status": "in_progress", "conclusion": null,
          "started_at": "2026-11-09T10:00:00Z", "labels": ["linux"], "steps": [] },
        { "id": 6, "name": "deploy", "status": "queued", "conclusion": null,
          "labels": ["linux"], "steps": [] }
    ]});
    get(forge, &format!("{API}/actions/runs/41/jobs"), jobs).await;
    let head = json!({ "name": "main", "commit": { "id": SHA } });
    get(forge, &format!("{API}/branches/main"), head).await;
    Mock::given(method("POST"))
        .and(path(DISPATCH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(SLOW_WRITE)
                .set_body_json(json!({ "workflow_run_id": 77 })),
        )
        .mount(forge)
        .await;
    get(forge, DISPATCHED_RUN, json!({ "id": 77, "run_number": 8 })).await;
}

/// Times the forge was asked for `at`.
async fn asked(forge: &MockServer, at: &str) -> usize {
    let requests = forge.received_requests().await.unwrap_or_default();
    requests.iter().filter(|r| r.url.path() == at).count()
}

struct Server {
    child: Child,
    address: String,
    log: Arc<Mutex<String>>,
    _dir: tempfile::TempDir,
}

/// The config file for the phone and the chat, with `extra` in `[http]`.
fn config(forge: &MockServer, extra: &str) -> String {
    let hash = |token| TokenHash::of(token).hex();
    let uri = forge.uri();
    format!(
        "[http]\n{extra}\n[http.repositories]\nwidgets = \"{uri}/acme/widgets\"\nsite = \"{uri}/acme/site\"\n\
[http.clients.phone]\ntoken_sha256 = \"{}\"\nrepositories.widgets = [\"ci\", \"runners\"]\n\
[http.clients.chat]\ntoken_sha256 = \"{}\"\nrepositories.widgets = []\n",
        hash(PHONE),
        hash(CHAT)
    )
}

impl Server {
    async fn start(forge: &MockServer) -> Self {
        Self::start_with(forge, &config(forge, ""), &[], &[]).await
    }

    async fn start_with(
        forge: &MockServer,
        config: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, config).unwrap();
        let var = token_env(forge);
        let mut env = env.to_vec();
        env.push((var.as_str(), TOKEN));
        let mut child = common::command(dir.path(), &env)
            .args(["http", "--listen", "127.0.0.1:0", "--config"])
            .arg(&file)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawns");
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let first = tokio::time::timeout(START_TIMEOUT, lines.next_line())
            .await
            .expect("starts in time")
            .unwrap()
            .expect("says where it listens");
        let address = first
            .strip_prefix("Serving MCP on ")
            .unwrap_or_else(|| panic!("{first}"))
            .to_owned();
        let log = Arc::new(Mutex::new(String::new()));
        let kept = log.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let mut log = kept.lock().unwrap();
                log.push_str(&line);
                log.push('\n');
            }
        });
        Self {
            child,
            address,
            log,
            _dir: dir,
        }
    }

    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    /// `token`'s client at the repository served at /mcp/widgets.
    fn client(&self, token: &'static str) -> Client {
        Client {
            url: format!("{}/mcp/widgets", self.address),
            token,
            tasks: false,
        }
    }
}

#[derive(Clone)]
struct Client {
    url: String,
    token: &'static str,
    tasks: bool,
}

/// A JSON-RPC request over HTTP, as a 2025 client sends it.
fn legacy(url: &str, name: &str, params: Value) -> RequestBuilder {
    reqwest::Client::new()
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", LEGACY)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": name, "params": params }))
}

/// The JSON-RPC reply in `body`, which is JSON or the last event of a stream.
fn reply(body: &str) -> Value {
    let event = body.lines().rev().find_map(|l| {
        let data = l.strip_prefix("data:")?.trim();
        (!data.is_empty()).then_some(data)
    });
    serde_json::from_str(event.unwrap_or(body)).unwrap_or_else(|e| panic!("{e}: {body}"))
}

impl Client {
    fn with_tasks(mut self) -> Self {
        self.tasks = true;
        self
    }

    /// A request as a 2026-07-28 client sends it: complete in itself.
    fn request(&self, name: &str, mut params: Value) -> RequestBuilder {
        let mut capabilities = json!({});
        if self.tasks {
            capabilities = json!({ "extensions": { "io.modelcontextprotocol/tasks": {} } });
        }
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientInfo": { "name": "tests", "version": "0" },
            "io.modelcontextprotocol/clientCapabilities": capabilities,
        });
        let mut request = reqwest::Client::new()
            .post(&self.url)
            .bearer_auth(self.token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", MODERN)
            .header("mcp-method", name);
        for key in ["name", "taskId"] {
            if let Some(value) = params[key].as_str() {
                request = request.header("mcp-name", value);
            }
        }
        request.json(&json!({ "jsonrpc": "2.0", "id": 1, "method": name, "params": params }))
    }

    async fn send(&self, name: &str, params: Value) -> Value {
        let response = self.request(name, params).send().await.unwrap();
        reply(&response.text().await.unwrap())
    }

    fn call_request(&self, tool: &str, args: Value) -> RequestBuilder {
        self.request("tools/call", json!({ "name": tool, "arguments": args }))
    }

    async fn call(&self, tool: &str, args: Value) -> Value {
        self.send("tools/call", json!({ "name": tool, "arguments": args }))
            .await
    }

    async fn tools(&self) -> Vec<String> {
        let listed = self.send("tools/list", json!({})).await;
        listed["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{listed}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn dispatch() -> Value {
    json!({ "action": "dispatch", "workflow": "deploy.yml", "inputs": { "note": "private-input" } })
}

/// Waits until the forge has been asked for `at`.
async fn until_asked(forge: &MockServer, at: &str) {
    let seen = async {
        while asked(forge, at).await == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(START_TIMEOUT, seen)
        .await
        .unwrap_or_else(|_| panic!("the forge was never asked for {at}"));
}

#[tokio::test]
async fn clients_of_both_protocols_are_served() {
    let forge = busy_forge().await;
    let server = Server::start(&forge).await;
    let url = format!("{}/mcp/widgets", server.address);

    let hello = json!({ "protocolVersion": LEGACY, "capabilities": {},
        "clientInfo": { "name": "tests", "version": "0" } });
    let response = legacy(&url, "initialize", hello)
        .bearer_auth(CHAT)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("mcp-session-id").is_none());
    let hello = reply(&response.text().await.unwrap());
    let instructions = hello["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("the server's own account"), "{hello}");
    // A client elsewhere can't run this machine's program.
    assert!(!instructions.contains("gitforge-mcp\" wait"), "{hello}");

    // Nor can it be told of a change between its requests.
    let tools = &hello["result"]["capabilities"]["tools"];
    assert!(
        tools.is_object() && tools.get("listChanged").is_none(),
        "{hello}"
    );

    assert!(instructions.contains("default branch"));
    let status = json!({ "name": "ci_status", "arguments": {} });
    let response = legacy(&url, "tools/call", status)
        .bearer_auth(CHAT)
        .send()
        .await
        .unwrap();
    let old = reply(&response.text().await.unwrap());
    let new = server
        .client(CHAT)
        .call("ci_status", json!({ "branch": "main" }))
        .await;
    let implicit = server.client(CHAT).call("ci_status", json!({})).await;
    assert!(implicit.to_string().contains("branch main"), "{implicit}");
    for status in [&old, &new, &implicit] {
        let verdict = &status["result"]["structuredContent"]["verdict"];
        assert_eq!(verdict, "pending", "{status}");
    }
}

#[tokio::test]
async fn the_latest_build_names_the_failed_job_without_a_run_link() {
    let forge = busy_forge().await;
    let jobs = json!({"jobs": [{
        "id": 5, "name": "lint", "status": "completed", "conclusion": "failure",
        "labels": ["linux"], "steps": []
    }]});
    Mock::given(method("GET"))
        .and(path(format!("{API}/actions/runs/41/jobs")))
        .respond_with(ResponseTemplate::new(200).set_body_json(jobs))
        .with_priority(1)
        .mount(&forge)
        .await;
    let server = Server::start(&forge).await;
    let reply = server.client(CHAT).call("ci_status", json!({})).await;
    let status = &reply["result"]["structuredContent"];
    assert_eq!(status["commit"], SHA, "{reply}");
    assert_eq!(status["runs"][0]["jobs"][0]["name"], "lint", "{reply}");
    assert_eq!(status["runs"][0]["jobs"][0]["state"], "failure", "{reply}");
}

#[tokio::test]
async fn only_a_known_token_at_its_own_repository_gets_in() {
    let forge = busy_forge().await;
    let public = "url = \"https://gitforge.example.com\"\norigins = [\"https://app.example.com\"]";
    let server = Server::start_with(&forge, &config(&forge, public), &[], &[]).await;
    let url = format!("{}/mcp/widgets", server.address);
    let ask = |url: &str| legacy(url, "tools/list", json!({}));
    let status = async |request: RequestBuilder| request.send().await.unwrap().status();

    for request in [
        ask(&url),
        ask(&url).bearer_auth("wrong"),
        ask(&url).bearer_auth(PHONE).bearer_auth(CHAT),
        ask(&url).bearer_auth("wrong").bearer_auth(PHONE),
        ask(&url).bearer_auth(PHONE).bearer_auth("wrong"),
        ask(&url).bearer_auth(format!("{PHONE}, Bearer {CHAT}")),
        ask(&url).basic_auth("phone", Some(PHONE)),
        ask(&format!("{url}?access_token={PHONE}")),
        ask(&format!("{}/", server.address)),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let challenge = response.headers()["www-authenticate"].to_str().unwrap();
        assert!(challenge.starts_with("Bearer"), "{challenge}");
    }

    // One it wasn't given, and one that doesn't exist, look the same.
    let mut refusals = Vec::new();
    for name in ["site", "nothing", "widgets/", "../mcp/site"] {
        let url = format!("{}/mcp/{name}", server.address);
        let response = ask(&url).bearer_auth(PHONE).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{name}");
        refusals.push(response.text().await.unwrap());
    }
    refusals.dedup();
    assert_eq!(refusals.len(), 1, "{refusals:?}");

    // A web page on another site, or one whose name was pointed here.
    let ok = || ask(&url).bearer_auth(PHONE);
    let forbidden = StatusCode::FORBIDDEN;
    assert_eq!(
        status(
            ok().header("origin", "https://app.example.com")
                .header("origin", "https://evil.example.com")
        )
        .await,
        403
    );
    for origin in ["https://evil.example.com", "http://localhost:3000", "null"] {
        assert_eq!(
            status(ok().header("origin", origin)).await,
            forbidden,
            "{origin}"
        );
    }
    assert_eq!(
        status(ok().header("host", "evil.example.com")).await,
        forbidden
    );
    for origin in ["https://gitforge.example.com", "https://app.example.com"] {
        assert_eq!(status(ok().header("origin", origin)).await, 200, "{origin}");
    }
    assert_eq!(
        status(ok().header("host", "gitforge.example.com")).await,
        200
    );

    let client = reqwest::Client::new();
    for request in [client.get(&url), client.delete(&url)] {
        let request = request
            .bearer_auth(PHONE)
            .header("accept", "text/event-stream");
        assert_eq!(status(request).await, StatusCode::METHOD_NOT_ALLOWED);
    }
    let huge = json!({ "name": "ci_status", "arguments": { "branch": "x".repeat(300 * 1024) } });
    let huge = legacy(&url, "tools/call", huge).bearer_auth(PHONE);
    assert_eq!(status(huge).await, StatusCode::PAYLOAD_TOO_LARGE);

    let log = server.log();
    assert!(!log.contains(PHONE) && !log.contains(TOKEN), "{log}");
}

#[tokio::test]
async fn a_client_does_only_what_it_was_granted() {
    let forge = busy_forge().await;
    let server = Server::start(&forge).await;
    let (phone, chat) = (server.client(PHONE), server.client(CHAT));

    std::fs::write(
        server._dir.path().join("config.toml"),
        "invalid-config-marker",
    )
    .unwrap();
    let context = chat.call("forge_context", json!({})).await.to_string();
    assert!(
        !context.contains("invalid-config-marker") && !context.contains("config.toml"),
        "{context}"
    );
    let reads = [
        "ci_estimate",
        "ci_logs",
        "ci_status",
        "ci_wait",
        "forge_context",
        "pull_request",
    ];
    let mut offered = chat.tools().await;
    offered.sort();
    assert_eq!(offered, reads);
    let more = phone.tools().await;
    for tool in ["ci_control", "ci_runners"] {
        assert!(more.contains(&tool.to_owned()), "{more:?}");
    }

    // Asked for anyway, nothing reaches the forge.
    let writes = [
        ("forge_context", json!({"repository":"other"})),
        (
            "pull_request",
            json!({"action":"comment","number":1,"body":"No grant"}),
        ),
        ("ci_control", dispatch()),
        ("ci_runners", json!({})),
        ("actions_config", json!({ "action": "list" })),
        ("repo_settings", json!({ "action": "get" })),
        ("pull_request", json!({ "action": "merge", "number": 1 })),
    ];
    for (tool, args) in writes {
        let refused = chat.call(tool, args).await;
        let failed = refused.get("error").is_some() || refused["result"]["isError"] == true;
        assert!(failed, "{tool}: {refused}");
    }
    // Nor do the runners, which other repositories use, though a job waits.
    chat.call("ci_status", json!({ "branch": "main" })).await;
    let requests = forge.received_requests().await.unwrap();
    for request in &requests {
        assert_eq!(request.method.as_str(), "GET", "{}", request.url);
        assert!(!request.url.path().contains("runners"), "{}", request.url);
    }

    let context = chat.call("forge_context", json!({})).await;
    let report = &context["result"]["structuredContent"];
    assert_eq!(report["status"], "live", "{context}");
    let dispatching = report["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["feature"] == "ci_dispatch")
        .unwrap();
    let reason = dispatching["reason"].as_str().unwrap();
    assert!(reason.contains("has to grant it `ci`"), "{reason}");
    assert!(report["credential"].is_null(), "{context}");
    for secret in [TOKEN, CHAT, PHONE, &token_env(&forge)] {
        assert!(!context.to_string().contains(secret), "{context}");
    }

    // With the grant, the same call does look at the runners.
    phone.call("ci_status", json!({ "branch": "main" })).await;
    let requests = forge.received_requests().await.unwrap();
    assert!(requests.iter().any(|r| r.url.path().contains("runners")));

    let started = phone.call("ci_control", dispatch()).await;
    let run = &started["result"]["structuredContent"]["started"]["run_number"];
    assert_eq!(run, 8, "{started}");
    let log = server.log();
    let line = log.lines().find(|l| l.contains("asked for a change"));
    let line = line.unwrap_or_else(|| panic!("no change in the log: {log}"));
    for part in ["phone", "ci_control", "dispatch", "acme/widgets"] {
        assert!(line.contains(part), "{line}");
    }
    assert!(!log.contains("private-input"), "{log}");
    assert!(
        !log.contains('\u{1b}'),
        "colour codes in a log file: {log:?}"
    );
}

#[tokio::test]
async fn read_only_wins_over_every_grant() {
    let forge = busy_forge().await;
    let server = Server::start_with(&forge, &config(&forge, ""), &["--read-only"], &[]).await;
    let phone = server.client(PHONE);
    let offered = phone.tools().await;
    assert!(!offered.contains(&"ci_control".to_owned()), "{offered:?}");
    phone.call("ci_control", dispatch()).await;
    assert_eq!(asked(&forge, DISPATCH).await, 0);
}

#[tokio::test]
async fn a_repository_on_the_command_line_needs_the_token_from_the_environment() {
    let forge = busy_forge().await;
    let repo = format!("{}/acme/widgets", forge.uri());
    let args = ["--repo", repo.as_str(), "--allow", "ci,runners"];
    let env = [("GITFORGE_MCP_HTTP_TOKEN", PHONE)];
    let server = Server::start_with(&forge, "", &args, &env).await;
    let url = format!("{}/mcp", server.address);
    let refused = legacy(&url, "tools/list", json!({})).send().await.unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let client = Client {
        url,
        token: PHONE,
        tasks: false,
    };
    let offered = client.tools().await;
    assert!(offered.contains(&"ci_control".to_owned()), "{offered:?}");
}

#[tokio::test]
async fn the_servers_files_and_variables_are_out_of_reach() {
    let forge = busy_forge().await;
    let config = config(&forge, "").replace("\"runners\"", "\"actions-config\"");
    // Authorized for a client on this machine, which this one isn't.
    let sources = json!([{ "repo": format!("{}/acme/widgets", forge.uri()),
        "kind": "secrets", "name": "DEPLOY_KEY", "env": "DEPLOY_KEY_SOURCE" }]);
    let env = [
        ("GITFORGE_MCP_ACTIONS_SOURCES", sources.to_string()),
        ("DEPLOY_KEY_SOURCE", "sensitive-value".into()),
    ];
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let server = Server::start_with(&forge, &config, &[], &env).await;

    let set = json!({ "action": "set", "name": "DEPLOY_KEY", "env": "DEPLOY_KEY_SOURCE" });
    let refused = server.client(PHONE).call("actions_config", set).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused.to_string();
    assert!(text.contains("aren't available over HTTP"), "{text}");
    assert!(!text.contains("sensitive-value"), "{text}");
}

#[tokio::test]
async fn a_wait_belongs_to_the_client_that_started_it() {
    let forge = busy_forge().await;
    get(&forge, "/api/v1/repos/acme/site", json!({"full_name":"acme/site","default_branch":"main","private":true,"archived":false,"has_actions":true,"permissions":{"admin":true,"pull":true,"push":true}})).await;
    let settings = config(&forge, "").replace(
        "[http.clients.chat]",
        "repositories.site = []\n[http.clients.chat]",
    );
    let server = Server::start_with(&forge, &settings, &[], &[]).await;
    let mut site = server.client(PHONE).with_tasks();
    site.url = format!("{}/mcp/site", server.address);
    let tools = site.tools().await;
    assert!(
        tools.iter().any(|t| t == "ci_status") && !tools.iter().any(|t| t == "ci_control"),
        "{tools:?}"
    );
    let phone = server.client(PHONE).with_tasks();
    let chat = server.client(CHAT).with_tasks();

    let started = phone.call("ci_wait", json!({})).await;
    let id = started["result"]["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"));
    let task = json!({ "taskId": id });
    for ask in ["tasks/get", "tasks/cancel"] {
        let refused = site.send(ask, task.clone()).await;
        assert!(refused.get("error").is_some(), "{ask}: {refused}");
        let refused = chat.send(ask, task.clone()).await;
        assert!(refused.get("error").is_some(), "{ask}: {refused}");
    }
    let mine = phone.send("tasks/get", task.clone()).await;
    assert_eq!(mine["result"]["status"], "working", "{mine}");

    let cancelled = phone.send("tasks/cancel", task.clone()).await;
    assert!(cancelled.get("error").is_none(), "{cancelled}");
    let ended = async {
        loop {
            let task = phone.send("tasks/get", task.clone()).await;
            if task["result"]["status"] == "cancelled" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .expect("the wait is cancelled");
}

#[tokio::test]
async fn clients_are_served_at_the_same_time() {
    let forge = busy_forge().await;
    let server = Server::start(&forge).await;
    let (phone, chat) = (server.client(PHONE), server.client(CHAT));
    let mut calls = tokio::task::JoinSet::new();
    let begun = std::time::Instant::now();
    for n in 0..20 {
        let (client, tool, args) = match n % 2 {
            0 => (phone.clone(), "ci_control", dispatch()),
            _ => (chat.clone(), "ci_status", json!({ "branch": "main" })),
        };
        calls.spawn(async move { client.call(tool, args).await });
    }
    while let Some(reply) = calls.join_next().await {
        let reply = reply.unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    assert_eq!(asked(&forge, DISPATCH).await, 10);
    let one_at_a_time = SLOW_WRITE * 10;
    assert!(begun.elapsed() < one_at_a_time, "{:?}", begun.elapsed());
}

/// Sends `request` and goes away once the forge has been asked for `at`.
async fn go_away_after(request: RequestBuilder, forge: &MockServer, at: &str) {
    let call = tokio::spawn(async move { request.send().await?.text().await });
    until_asked(forge, at).await;
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn a_change_is_finished_though_its_client_goes_away() {
    let forge = busy_forge().await;
    let server = Server::start(&forge).await;
    let modern = server.client(PHONE).call_request("ci_control", dispatch());
    go_away_after(modern, &forge, DISPATCH).await;
    // What comes after the forge accepts the change.
    until_asked(&forge, DISPATCHED_RUN).await;
    assert_eq!(asked(&forge, DISPATCH).await, 1);
}

#[tokio::test]
async fn a_wait_ends_when_its_client_goes_away() {
    let forge = busy_forge().await;
    let server = Server::start(&forge).await;
    let runs = format!("{API}/actions/runs");
    let wait = json!({ "branch": "main", "timeout_seconds": 60 });
    let request = server.client(CHAT).call_request("ci_wait", wait);
    go_away_after(request, &forge, &runs).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = asked(&forge, &runs).await;
    // Past the next poll, 5 seconds after the last.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(asked(&forge, &runs).await, before);
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_finishes_changes_and_ends_waits() {
    let forge = busy_forge().await;
    let mut server = Server::start(&forge).await;
    let (phone, chat) = (server.client(PHONE), server.client(CHAT));
    let change = tokio::spawn(async move { phone.call("ci_control", dispatch()).await });
    let wait = tokio::spawn(async move { chat.call("ci_wait", json!({ "branch": "main" })).await });
    until_asked(&forge, DISPATCH).await;
    until_asked(&forge, &format!("{API}/actions/runs/41/jobs")).await;

    let pid = server.child.id().unwrap().to_string();
    let killed = std::process::Command::new("kill").arg(&pid).status();
    assert!(killed.unwrap().success());
    let change = change.await.unwrap();
    let run = &change["result"]["structuredContent"]["started"]["run_number"];
    assert_eq!(run, 8, "{change}");
    let wait = wait.await.unwrap();
    assert!(wait.to_string().contains("server is stopping"), "{wait}");
    let ended = tokio::time::timeout(Duration::from_secs(5), server.child.wait()).await;
    assert!(ended.expect("stops").unwrap().success());
}

#[tokio::test]
async fn a_forge_that_was_down_is_picked_up_when_it_is_back() {
    let down = Arc::new(AtomicBool::new(true));
    let forge = MockServer::start().await;
    let is_down = down.clone();
    Mock::given(move |_: &wiremock::Request| is_down.load(Ordering::Relaxed))
        .respond_with(ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&forge)
        .await;
    mount_busy(&forge).await;
    let server = Server::start(&forge).await;
    let chat = server.client(CHAT);
    assert_eq!(chat.tools().await, ["forge_context"]);
    down.store(false, Ordering::Relaxed);
    let back = async {
        while !chat.tools().await.contains(&"ci_status".to_owned()) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), back)
        .await
        .expect("the tools come back without a restart");
}

/// `gitforge-mcp ARGS`, which is expected to end by itself: exit code,
/// stdout, stderr.
async fn run(config: &str, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".no-config.toml"), config).unwrap();
    let output = common::command(dir.path(), env)
        .env_remove("GITFORGE_MCP_HTTP_TOKEN")
        .envs(env.iter().copied())
        .args(args)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(START_TIMEOUT, output)
        .await
        .unwrap_or_else(|_| panic!("{args:?} kept running"))
        .unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

#[tokio::test]
async fn a_new_token_comes_with_the_hash_the_config_file_needs() {
    let (code, stdout, stderr) = run("", &["http", "token"], &[]).await;
    assert_eq!(code, 0, "{stderr}");
    let token = stdout.trim();
    assert!(stderr.contains(&TokenHash::of(token).hex()), "{stderr}");
    assert!(!stderr.contains(token), "{stderr}");
}

/// A config file, arguments and environment, and what the refusal says.
type Refused<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)], &'a str);

#[tokio::test]
async fn what_would_let_the_wrong_client_in_stops_it() {
    const REPO: &str = "https://git.example.com/acme/widgets";
    let good: &[(&str, &str)] = &[("GITFORGE_MCP_HTTP_TOKEN", PHONE)];
    let weak: &[(&str, &str)] = &[("GITFORGE_MCP_HTTP_TOKEN", "hunter2")];
    let cases: &[Refused] = &[
        ("", &["http"], &[], "nothing to serve"),
        (
            "",
            &["http", "--repo", REPO],
            &[],
            "GITFORGE_MCP_HTTP_TOKEN",
        ),
        ("", &["http", "--repo", REPO], weak, "shorter than"),
        (
            "",
            &["http", "--repo", REPO, "--listen", "0.0.0.0:0"],
            good,
            "other machines",
        ),
        (
            "",
            &["--dir", ".", "http", "--repo", REPO],
            good,
            "--dir is for a checkout",
        ),
        ("[http]\nopen = true\n", &["http"], &[], "unknown field"),
        ("[http]\n", &["http"], &[], "no client is set up"),
    ];
    for (config, args, env, wanted) in cases {
        let (code, stdout, stderr) = run(config, args, env).await;
        assert_ne!(code, 0, "{args:?}: {stderr}");
        assert!(stderr.contains(wanted), "{args:?}: {stderr}");
        assert!(!stderr.contains("hunter2") && stdout.is_empty(), "{stderr}");
    }
}
