//! A server given a repository's URL instead of a checkout: what works, and
//! how it refuses what only a checkout could say.

mod common;

use common::forge::{fake_gitea, statuses, without_actions};
use gitforge_mcp::cache::Cache;
use gitforge_mcp::context::{Options, Status};
use gitforge_mcp::remote::RepoSource;
use gitforge_mcp::server::GitforgeServer;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// A server for `url`, signed in to nothing and reading no config file.
fn server_for(url: &str) -> GitforgeServer {
    GitforgeServer::new(
        Options {
            source: RepoSource::Url(url.to_owned()),
            config_path: None,
            read_only: false,
            client: None,
        },
        Cache::disabled(),
    )
}

/// A Gitea with one public repository, which uses CI outside the forge, and
/// a passing status on `SHA`, the head of `main`.
async fn public_forge() -> MockServer {
    let forge = fake_gitea("28.3.0").await;
    without_actions(&forge).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/acme/widgets/branches/main"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "name": "main", "commit": { "id": SHA } })),
        )
        .mount(&forge)
        .await;
    let passed = json!([{
        "id": 1, "context": "ci/build", "status": "success", "description": "ok",
        "target_url": "", "created_at": "2026-12-01T00:00:00Z",
        "updated_at": "2026-12-01T00:01:00Z"
    }]);
    statuses(&forge, SHA, passed).await;
    forge
}

async fn call(server: &GitforgeServer, tool: &str, args: Value) -> Result<Value, String> {
    server.call_tool_directly(tool, args, None).await
}

#[tokio::test]
async fn a_repository_url_is_enough_to_read_ci() {
    let forge = public_forge().await;
    let server = server_for(&format!("{}/acme/widgets.git", forge.uri()));

    let report = server.report().await;
    assert_eq!(report.status, Status::Live, "{:?}", report.problems);
    let binding = report.binding.unwrap();
    assert_eq!(binding.repo.full_name(), "acme/widgets");
    assert_eq!((binding.dir, binding.remote), (None, None));

    for target in [json!({ "sha": SHA }), json!({ "branch": "main" })] {
        let status = call(&server, "ci_status", target.clone()).await.unwrap();
        assert_eq!(status["verdict"], "success", "{target}: {status}");
    }
}

#[tokio::test]
async fn what_only_a_checkout_knows_is_refused_with_what_to_give() {
    let forge = public_forge().await;
    let server = server_for(&format!("{}/acme/widgets.git", forge.uri()));

    let refusals = [
        ("ci_status", json!({}), "give a sha, branch or run"),
        (
            "ci_status",
            json!({ "sha": "aaaaaaa" }),
            "give the full 40-character sha",
        ),
        (
            "pull_request",
            json!({ "action": "create", "title": "Change" }),
            "give `head`",
        ),
    ];
    for (tool, args, wanted) in refusals {
        let message = call(&server, tool, args.clone()).await.unwrap_err();
        assert!(
            message.contains("no local checkout") && message.contains(wanted),
            "{tool} {args}: {message}"
        );
    }
}

#[tokio::test]
async fn a_nested_path_is_reported_not_guessed_at() {
    let report = server_for("git@git.example.com:group/sub/widgets.git")
        .report()
        .await;
    assert_eq!(report.status, Status::Unbound);
    assert!(
        report.problems[0].contains("nested repository path"),
        "{:?}",
        report.problems
    );
}

#[tokio::test]
async fn direct_calls_can_select_an_alias_without_probing_the_default_host() {
    let forge = public_forge().await;
    let default = MockServer::start().await;
    let server = server_for(&format!("{}/acme/widgets", default.uri()))
        .with_repositories(&[format!("upstream={}/acme/widgets", forge.uri())])
        .unwrap();
    let status = call(
        &server,
        "ci_status",
        json!({
            "repository": "upstream", "branch": "main"
        }),
    )
    .await
    .unwrap();
    assert_eq!(status["verdict"], "success");
    let refused = call(
        &server,
        "pull_request",
        json!({
            "repository": "upstream", "action": "comment", "body": "Hello", "number": 1
        }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("credential"), "{refused}");
    assert!(
        call(&server, "forge_context", json!({"repository":"missing"}))
            .await
            .is_err()
    );
    assert!(default.received_requests().await.unwrap().is_empty());
}
