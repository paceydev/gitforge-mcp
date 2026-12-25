//! The real binary against a fake self-managed GitLab: a project in nested
//! groups, and the CI verdict rules on pipelines. Allowed failures, manual
//! jobs, child pipelines, a merge request's pipelines on a merged commit
//! and in a fork, pipelines that aren't CI and pipelines that failed with
//! no failed job; logs; merge requests and their reviews; runners.

mod common;

use common::forge::{TOKEN, git, token_env};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PROJECT: &str = "/api/v4/projects/acme%2Fplatform%2Fwidgets";
const FORK: &str = "/api/v4/projects/dev%2Fwidgets";
const DEVELOPER: u64 = 30;
const MAINTAINER: u64 = 40;

fn args(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

async fn get(forge: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(forge)
        .await;
}

/// `body` at `at`, only for a signed-in caller.
async fn get_signed_in(forge: &MockServer, at: &str, body: Value) {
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
async fn fake_gitlab(dir: &std::path::Path, level: u64) -> (MockServer, String) {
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
    common::git_checkout(dir, &format!("{}/acme/platform/widgets.git", forge.uri()));
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let host = forge.uri().trim_start_matches("http://").to_owned();
    common::write_config(dir, &format!("[hosts.\"{host}\"]\nkind = \"gitlab\"\n"));
    let sha = git(dir, &["rev-parse", "HEAD"]);
    (forge, sha)
}

async fn start(dir: &std::path::Path, forge: &MockServer) -> common::Client {
    common::start(dir, &[(token_env(forge).as_str(), TOKEN)]).await
}

fn pipeline(id: u64, sha: &str, status: &str) -> Value {
    json!({
        "id": id, "iid": 3, "sha": sha, "ref": "main", "status": status, "source": "push",
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/pipelines/{id}"),
        "started_at": "2026-11-09T10:00:00.000Z", "finished_at": "2026-11-09T10:05:00.000Z"
    })
}

fn with(mut body: Value, fields: Value) -> Value {
    for (k, v) in fields.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

fn job(id: u64, name: &str, status: &str) -> Value {
    json!({
        "id": id, "name": name, "status": status, "allow_failure": false,
        "started_at": "2026-11-09T10:00:00.000Z", "finished_at": "2026-11-09T10:02:00.000Z",
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/jobs/{id}")
    })
}

/// The pipelines GitLab lists for `sha`, and the merge requests it is in.
async fn commit(forge: &MockServer, sha: &str, pipelines: Vec<Value>, requests: Value) {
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
async fn detail(forge: &MockServer, project: &str, body: Value, jobs: Value, triggers: Value) {
    let at = format!("{project}/pipelines/{}", body["id"]);
    get(forge, &at, body).await;
    get(forge, &format!("{at}/jobs"), jobs).await;
    get(forge, &format!("{at}/bridges"), triggers).await;
}

/// `ci_status` for a commit whose one pipeline has `status` and `jobs`.
async fn status_of(status: &str, jobs: Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (forge, sha) = fake_gitlab(dir.path(), DEVELOPER).await;
    let body = pipeline(71, &sha, status);
    commit(&forge, &sha, vec![body.clone()], json!([])).await;
    detail(&forge, PROJECT, body, jobs, json!([])).await;
    let client = start(dir.path(), &forge).await;
    let found = common::call(&client, "ci_status", Default::default()).await;
    client.cancel().await.unwrap();
    found
}

#[tokio::test]
async fn a_nested_project_is_found_and_only_reads_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, _) = fake_gitlab(dir.path(), MAINTAINER).await;
    let client = start(dir.path(), &forge).await;

    let report = common::forge_context(&client, false).await;
    assert_eq!(report["status"], "live", "{report}");
    assert_eq!(report["forge"]["kind"], "gitlab");
    assert_eq!(report["forge"]["version"], "18.6.1");
    assert_eq!(report["user"]["login"], "dev");
    let mut tools = common::tool_names(&client).await;
    tools.sort();
    assert_eq!(
        tools,
        [
            "ci_estimate",
            "ci_logs",
            "ci_runners",
            "ci_status",
            "ci_wait",
            "forge_context",
            "pull_request"
        ]
    );
    let refused = common::try_call(
        &client,
        "pull_request",
        args(json!({ "action": "merge", "number": 1 })),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains("doesn't support it there yet"),
        "{refused}"
    );
    assert!(!report.to_string().contains(TOKEN));
    client.cancel().await.unwrap();
}

/// GitLab tells an anonymous caller neither its version nor who they are,
/// and leaves their access out of the project.
#[tokio::test]
async fn without_a_credential_a_public_project_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let forge = MockServer::start().await;
    for at in ["/api/v4/version", "/api/v4/user"] {
        Mock::given(method("GET"))
            .and(path(at))
            .respond_with(
                ResponseTemplate::new(401).set_body_json(json!({ "message": "401 Unauthorized" })),
            )
            .mount(&forge)
            .await;
    }
    get(
        &forge,
        PROJECT,
        json!({
            "path_with_namespace": "acme/platform/widgets", "default_branch": "main",
            "visibility": "public"
        }),
    )
    .await;
    common::git_checkout(
        dir.path(),
        &format!("{}/acme/platform/widgets.git", forge.uri()),
    );
    let host = forge.uri().trim_start_matches("http://").to_owned();
    common::write_config(
        dir.path(),
        &format!("[hosts.\"{host}\"]\nkind = \"gitlab\"\n"),
    );
    let no_helper = [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ];
    let client = common::start(dir.path(), &no_helper).await;

    let report = common::forge_context(&client, false).await;
    assert_eq!(report["status"], "live", "{report}");
    let tools = common::tool_names(&client).await;
    assert!(tools.contains(&"ci_status".to_owned()), "{tools:?}");
    assert!(!tools.contains(&"ci_runners".to_owned()), "{tools:?}");
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn an_allowed_failure_and_an_unstarted_manual_job_dont_decide_the_result() {
    let status = status_of(
        "success",
        json!([
            job(1, "test", "success"),
            with(job(2, "lint", "failed"), json!({ "allow_failure": true })),
            with(
                job(3, "deploy", "manual"),
                json!({ "allow_failure": true, "started_at": null, "finished_at": null })
            ),
            // Needs `deploy`, so it stays here until someone starts that.
            with(
                job(4, "smoke", "created"),
                json!({ "started_at": null, "finished_at": null })
            ),
        ]),
    )
    .await;
    assert_eq!(status["verdict"], "success", "{status}");
    assert_eq!(
        status["summary"],
        "1 run, 4 jobs: 1 success, 1 failed but allowed to (lint), 2 manual, not started (deploy, smoke)",
        "{status}"
    );
    // The allowed failure is still shown.
    let shown = status["runs"][0]["jobs"].as_array().unwrap();
    assert!(
        shown
            .iter()
            .any(|j| j["name"] == "lint" && j["optional"] == true),
        "{status}"
    );
}

#[tokio::test]
async fn a_manual_job_the_pipeline_needs_keeps_it_pending() {
    let status = status_of(
        "manual",
        json!([job(1, "test", "success"), job(2, "approve", "manual")]),
    )
    .await;
    assert_eq!(status["verdict"], "pending", "{status}");
}

/// CI outside GitLab posted a failed status to the pipeline, or its
/// configuration is broken: no job says so.
#[tokio::test]
async fn a_failure_no_job_shows_still_fails() {
    let status = status_of("failed", json!([job(1, "test", "success")])).await;
    assert_eq!(status["verdict"], "failure", "{status}");
    assert!(
        status
            .to_string()
            .contains("failed outside the listed jobs"),
        "{status}"
    );
    let status = status_of("skipped", json!([])).await;
    assert_eq!(status["verdict"], "nothing_ran", "{status}");
}

/// Without `strategy: depend`, GitLab calls the parent passed as soon as
/// the child exists.
#[tokio::test]
async fn a_child_pipelines_failure_fails_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, sha) = fake_gitlab(dir.path(), DEVELOPER).await;
    let parent = pipeline(80, &sha, "success");
    let child = pipeline(81, &sha, "failed");
    commit(&forge, &sha, vec![parent.clone()], json!([])).await;
    let trigger = with(
        job(11, "service", "success"),
        json!({ "downstream_pipeline": child }),
    );
    let elsewhere = with(
        job(12, "docs", "success"),
        json!({ "downstream_pipeline": {
            "id": 990, "status": "failed",
            "web_url": "https://gitlab.example.com/acme/docs/-/pipelines/990"
        }}),
    );
    detail(
        &forge,
        PROJECT,
        parent,
        json!([job(10, "build", "success")]),
        json!([trigger, elsewhere]),
    )
    .await;
    detail(
        &forge,
        PROJECT,
        child,
        json!([job(20, "unit", "failed")]),
        json!([]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path(format!("{PROJECT}/jobs/20/trace")))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "section_start:1794218400:step_script\r\u{1b}[0K\u{1b}[36;1mRunning the script\u{1b}[0;m\n\
             2026-11-09T10:01:00.123456Z 01O error: expected 2 widgets, found 1\n\
             section_end:1794218460:step_script\r\u{1b}[0K\u{1b}[31;1mERROR: Job failed: exit code 1\u{1b}[0;m\n",
        ))
        .mount(&forge)
        .await;
    let client = start(dir.path(), &forge).await;

    let status = common::call(&client, "ci_status", args(json!({ "jobs": "all" }))).await;
    assert_eq!(status["verdict"], "failure", "{status}");
    let names: Vec<&str> = status["runs"][0]["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["build", "service", "docs", "service / unit"]);
    let logs = common::call(&client, "ci_logs", Default::default()).await;
    assert!(
        logs.to_string().contains(
            "Running the script\\nerror: expected 2 widgets, found 1\\nERROR: Job failed: exit code 1"
        ),
        "{logs}"
    );
    client.cancel().await.unwrap();
}

/// The head's own pipeline is an AI agent's, and passed. Its CI ran on the
/// commit that merges it into the target, which only the merge request
/// leads to; a newer one there is for another head, and an older one on the
/// head itself has been superseded.
#[tokio::test]
async fn a_merged_results_pipeline_counts_and_an_agents_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, sha) = fake_gitlab(dir.path(), DEVELOPER).await;
    let agent = with(
        pipeline(90, &sha, "success"),
        json!({ "source": "duo_workflow", "ref": "refs/workloads/1" }),
    );
    let superseded = with(
        pipeline(89, &sha, "success"),
        json!({ "source": "merge_request_event", "ref": "refs/merge-requests/7/head" }),
    );
    let merged = |id: u64, on: &str| {
        with(
            pipeline(id, on, "failed"),
            json!({ "source": "merge_request_event", "ref": "refs/merge-requests/7/merge" }),
        )
    };
    let (newer, ours) = (
        merged(92, "b".repeat(40).as_str()),
        merged(91, "a".repeat(40).as_str()),
    );
    commit(
        &forge,
        &sha,
        vec![agent.clone(), superseded.clone()],
        json!([{ "iid": 7, "sha": sha }, { "iid": 8, "sha": "c".repeat(40) }]),
    )
    .await;
    get(
        &forge,
        &format!("{PROJECT}/merge_requests/7/pipelines"),
        json!([newer, ours, agent, superseded]),
    )
    .await;
    for (on, head) in [("a", sha.clone()), ("b", "d".repeat(40))] {
        get(
            &forge,
            &format!("{PROJECT}/repository/commits/{}", on.repeat(40)),
            json!({ "id": on.repeat(40), "parent_ids": ["e".repeat(40), head] }),
        )
        .await;
    }
    detail(
        &forge,
        PROJECT,
        ours,
        json!([job(1, "test", "failed")]),
        json!([]),
    )
    .await;
    let client = start(dir.path(), &forge).await;

    let status = common::call(&client, "ci_status", Default::default()).await;
    assert_eq!(status["verdict"], "failure", "{status}");
    let runs = status["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{status}");
    assert_eq!(runs[0]["number"], 91);
    client.cancel().await.unwrap();
}

/// A merge request from a fork runs its pipeline in the fork, whose jobs
/// and logs are read there.
#[tokio::test]
async fn a_forks_pipeline_is_read_from_the_fork() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, sha) = fake_gitlab(dir.path(), DEVELOPER).await;
    let body = with(
        pipeline(95, &sha, "failed"),
        json!({
            "source": "merge_request_event", "ref": "refs/merge-requests/7/head",
            "web_url": "https://gitlab.example.com/dev/widgets/-/pipelines/95"
        }),
    );
    commit(&forge, &sha, vec![], json!([{ "iid": 7, "sha": sha }])).await;
    get(
        &forge,
        &format!("{PROJECT}/merge_requests/7/pipelines"),
        json!([body]),
    )
    .await;
    let failed = with(
        job(30, "test", "failed"),
        json!({ "web_url": "https://gitlab.example.com/dev/widgets/-/jobs/30" }),
    );
    detail(&forge, FORK, body, json!([failed]), json!([])).await;
    Mock::given(method("GET"))
        .and(path(format!("{FORK}/jobs/30/trace")))
        .respond_with(ResponseTemplate::new(200).set_body_string("it broke\n"))
        .mount(&forge)
        .await;
    let client = start(dir.path(), &forge).await;

    let logs = common::call(&client, "ci_logs", Default::default()).await;
    assert!(logs.to_string().contains("it broke"), "{logs}");
    client.cancel().await.unwrap();
}

fn merge_request(iid: u64, state: &str, updated: &str) -> Value {
    json!({
        "iid": iid, "title": "Add widgets", "state": state, "draft": false,
        "author": { "username": "dev" }, "source_branch": "topic", "target_branch": "main",
        "sha": "f".repeat(40), "detailed_merge_status": "not_approved", "has_conflicts": false,
        "labels": ["ready"], "updated_at": updated,
        "web_url": format!("https://gitlab.example.com/acme/platform/widgets/-/merge_requests/{iid}")
    })
}

#[tokio::test]
async fn merge_requests_are_listed_and_their_reviews_read() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, _) = fake_gitlab(dir.path(), DEVELOPER).await;
    for (state, list) in [
        (
            "closed",
            json!([merge_request(1, "closed", "2026-11-01T10:00:00Z")]),
        ),
        (
            "merged",
            json!([merge_request(2, "merged", "2026-11-02T10:00:00Z")]),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{PROJECT}/merge_requests")))
            .and(query_param("state", state))
            .respond_with(ResponseTemplate::new(200).set_body_json(list))
            .mount(&forge)
            .await;
    }
    let at = format!("{PROJECT}/merge_requests/3");
    get(
        &forge,
        &at,
        merge_request(3, "opened", "2026-11-03T10:00:00Z"),
    )
    .await;
    get(
        &forge,
        &format!("{at}/discussions"),
        json!([{ "id": "1f", "notes": [{
            "id": 40, "body": "Why two?", "author": { "username": "ana" }, "system": false,
            "resolvable": true, "resolved": false,
            "position": { "new_path": "src/w.rs", "old_path": "src/w.rs", "new_line": 12 }
        }]}]),
    )
    .await;
    get(
        &forge,
        &format!("{at}/approvals"),
        json!({ "approved_by": [{ "user": { "username": "ben" } }] }),
    )
    .await;
    get(
        &forge,
        &format!("{at}/reviewers"),
        json!([{ "user": { "username": "ana" }, "state": "requested_changes" }]),
    )
    .await;
    let client = start(dir.path(), &forge).await;

    let closed = common::call(
        &client,
        "pull_request",
        args(json!({ "action": "list", "state": "closed" })),
    )
    .await;
    let numbers: Vec<u64> = closed["pull_requests"]
        .as_array()
        .unwrap_or_else(|| panic!("{closed}"))
        .iter()
        .map(|p| p["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, [2, 1], "{closed}");
    let reviews = common::call(
        &client,
        "pull_request",
        args(json!({ "action": "reviews", "number": 3 })),
    )
    .await;
    assert_eq!(reviews["approved_by"], json!(["ben"]), "{reviews}");
    assert_eq!(reviews["changes_requested_by"], json!(["ana"]), "{reviews}");
    assert_eq!(reviews["open_comments"], 1, "{reviews}");
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn runners_are_matched_by_their_tags() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, _) = fake_gitlab(dir.path(), MAINTAINER).await;
    let runner = |id: u64, kind: &str| {
        json!({
            "id": id, "description": format!("runner-{id}"), "runner_type": kind,
            "status": "online", "paused": false, "job_execution_status": "idle"
        })
    };
    get(
        &forge,
        &format!("{PROJECT}/runners"),
        json!([runner(1, "project_type"), runner(2, "instance_type")]),
    )
    .await;
    get(
        &forge,
        "/api/v4/runners/1",
        json!({ "tag_list": ["docker"], "run_untagged": false }),
    )
    .await;
    get(
        &forge,
        "/api/v4/runners/2",
        json!({ "tag_list": [], "run_untagged": true }),
    )
    .await;
    let waiting =
        |id: u64, tags: Value| with(job(id, "test", "pending"), json!({ "tag_list": tags }));
    for (scope, list) in [
        (
            "pending",
            json!([
                waiting(50, json!(["docker"])),
                waiting(51, json!([])),
                waiting(52, json!(["gpu"]))
            ]),
        ),
        ("running", json!([])),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{PROJECT}/jobs")))
            .and(query_param("scope[]", scope))
            .respond_with(ResponseTemplate::new(200).set_body_json(list))
            .mount(&forge)
            .await;
    }
    let client = start(dir.path(), &forge).await;

    let report = common::call(&client, "ci_runners", Default::default()).await;
    let idle: Vec<u64> = report["waiting"]
        .as_array()
        .unwrap_or_else(|| panic!("{report}"))
        .iter()
        .map(|w| w["matching_idle"].as_u64().unwrap())
        .collect();
    assert_eq!(idle, [1, 1, 0], "{report}");
    client.cancel().await.unwrap();
}
