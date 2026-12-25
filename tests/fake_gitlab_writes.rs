//! What the real binary sends a fake GitLab to change something: opening,
//! merging and scheduling merge requests; cancelling, retrying and starting
//! pipelines. Each write goes once, and what GitLab would refuse without
//! saying why is refused before it is sent.

mod common;

use common::gitlab::{
    DEVELOPER, MAINTAINER, PROJECT, args, commit, detail, fake_gitlab, get, instead, job,
    merge_request, pipeline, project, start, takes, with, writes,
};
use serde_json::{Value, json};
use wiremock::MockServer;

const REQUEST: &str = "/api/v4/projects/acme%2Fplatform%2Fwidgets/merge_requests/7";

struct Fixture {
    dir: tempfile::TempDir,
    forge: MockServer,
    sha: String,
}

/// A project with `fields`, and merge request 7 into it with `request`'s,
/// whose head has a pipeline in `status`.
async fn with_request(fields: Value, request: Value, status: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (forge, sha) = fake_gitlab(dir.path(), DEVELOPER).await;
    project(&forge, fields).await;
    let open = json!({ "detailed_merge_status": "mergeable" });
    let body = with(merge_request(7, "opened", "2026-11-09T10:00:00Z"), open);
    get(&forge, REQUEST, with(body, request)).await;
    let main = json!({ "commit": { "id": sha } });
    get(&forge, &format!("{PROJECT}/repository/branches/main"), main).await;
    let head = "f".repeat(40);
    let run = pipeline(71, &head, status);
    commit(&forge, &head, vec![run.clone()], json!([])).await;
    detail(
        &forge,
        PROJECT,
        run,
        json!([job(1, "test", status)]),
        json!([]),
    )
    .await;
    Fixture { dir, forge, sha }
}

impl Fixture {
    async fn call(&self, tool: &'static str, params: Value) -> Result<Value, String> {
        let client = start(self.dir.path(), &self.forge).await;
        let reply = common::try_call(&client, tool, args(params)).await;
        client.cancel().await.unwrap();
        reply
    }

    /// `call`, which must be refused before anything is sent.
    async fn refused(&self, tool: &'static str, params: Value) -> String {
        let why = self.call(tool, params).await.unwrap_err();
        assert_eq!(writes(&self.forge).await, [], "{why}");
        why
    }
}

#[tokio::test]
async fn a_merge_request_is_opened_from_the_branch_asked() {
    let on = with_request(json!({}), json!({}), "success").await;
    let opened = merge_request(8, "opened", "2026-11-09T10:00:00Z");
    let at = format!("{PROJECT}/merge_requests");
    takes(&on.forge, "POST", &at, 201, opened).await;
    let reply = on
        .call(
            "pull_request",
            json!({ "action": "create", "head": "topic", "title": "Add widgets", "body": "Why" }),
        )
        .await
        .unwrap();
    assert_eq!(reply["pull_request"]["number"], 8, "{reply}");
    let body = json!({
        "source_branch": "topic", "target_branch": "main", "title": "Add widgets", "description": "Why"
    });
    assert_eq!(writes(&on.forge).await, [("POST".to_owned(), at, body)]);
}

#[tokio::test]
async fn a_merge_names_the_head_it_was_checked_at_and_says_whether_to_squash() {
    let on = with_request(json!({}), json!({}), "success").await;
    let at = format!("{REQUEST}/merge");
    takes(&on.forge, "PUT", &at, 200, json!({ "state": "merged" })).await;
    for (asked, squash) in [("merge", false), ("squash", true)] {
        on.call(
            "pull_request",
            json!({ "action": "merge", "number": 7, "style": asked, "delete_branch": squash }),
        )
        .await
        .unwrap();
        let mut body = json!({ "sha": "f".repeat(40), "squash": squash });
        if squash {
            body["should_remove_source_branch"] = json!(true);
        }
        let last = writes(&on.forge).await.pop().unwrap();
        assert_eq!(last, ("PUT".to_owned(), at.clone(), body));
    }
    assert_eq!(writes(&on.forge).await.len(), 2);
}

#[tokio::test]
async fn a_merge_gitlab_would_refuse_isnt_sent() {
    let merge = json!({ "action": "merge", "number": 7 });
    let ff = json!({ "merge_method": "ff", "squash_option": "never" });
    let on = with_request(ff, json!({}), "success").await;
    let why = on.refused("pull_request", merge.clone()).await;
    assert!(why.contains("pass style=fast-forward-only"), "{why}");

    let unapproved = json!({ "detailed_merge_status": "not_approved" });
    let on = with_request(json!({}), unapproved, "success").await;
    let why = on.refused("pull_request", merge.clone()).await;
    assert!(why.contains("the approvals the project requires"), "{why}");

    let train = json!({ "merge_trains_enabled": true });
    let on = with_request(train, json!({}), "success").await;
    let why = on.refused("pull_request", merge.clone()).await;
    assert!(why.contains("merge train"), "{why}");

    let on = with_request(json!({}), json!({}), "failed").await;
    let why = on.refused("pull_request", merge).await;
    assert!(why.contains("CI on its head commit is failure"), "{why}");
}

#[tokio::test]
async fn a_merge_is_left_to_gitlab_while_the_pipeline_runs() {
    // GitLab waits though the project doesn't require a passing pipeline.
    let on = with_request(json!({}), json!({}), "running").await;
    let at = format!("{REQUEST}/merge");
    takes(&on.forge, "PUT", &at, 200, json!({})).await;
    let ask = json!({ "action": "merge_when_ready", "number": 7 });
    let reply = on.call("pull_request", ask).await.unwrap();
    assert_eq!(reply["scheduled"], true, "{reply}");
    let note = reply["notes"][0].as_str().unwrap();
    assert!(note.contains("it won't: schedule it again"), "{reply}");
    let body = json!({
        "sha": "f".repeat(40), "squash": false, "merge_when_pipeline_succeeds": true
    });
    assert_eq!(writes(&on.forge).await, [("PUT".to_owned(), at, body)]);
}

#[tokio::test]
async fn a_schedule_gitlab_refuses_says_what_is_missing() {
    let open_threads = json!({ "detailed_merge_status": "discussions_not_resolved" });
    let on = with_request(json!({}), open_threads, "running").await;
    let at = format!("{REQUEST}/merge");
    let refusal = json!({ "message": "405 Method Not Allowed" });
    takes(&on.forge, "PUT", &at, 405, refusal).await;
    let ask = json!({ "action": "merge_when_ready", "number": 7 });
    let why = on.call("pull_request", ask).await.unwrap_err();
    assert!(why.contains("every thread to be resolved"), "{why}");
    assert_eq!(writes(&on.forge).await.len(), 1);
}

#[tokio::test]
async fn a_scheduled_merge_is_cancelled_only_if_there_is_one() {
    let cancel = json!({ "action": "cancel_auto_merge", "number": 7 });
    let on = with_request(json!({}), json!({}), "running").await;
    let reply = on.call("pull_request", cancel.clone()).await.unwrap();
    assert_eq!(reply["cancelled"], false, "{reply}");
    assert_eq!(writes(&on.forge).await, []);

    let set = json!({ "merge_when_pipeline_succeeds": true });
    let at = format!("{REQUEST}/cancel_merge_when_pipeline_succeeds");
    let on = with_request(json!({}), set.clone(), "running").await;
    takes(&on.forge, "POST", &at, 201, json!({ "status": "success" })).await;
    let reply = on.call("pull_request", cancel.clone()).await.unwrap();
    assert_eq!(reply["cancelled"], true, "{reply}");

    // A failure is a 201 too.
    let on = with_request(json!({}), set, "running").await;
    let failed = json!({ "status": "error", "message": "Can't cancel the automatic merge" });
    takes(&on.forge, "POST", &at, 201, failed).await;
    let why = on.call("pull_request", cancel).await.unwrap_err();
    assert!(why.contains("still scheduled"), "{why}");
}

/// The checkout's commit has pipeline 80 in `status`, whose trigger job
/// started 81, which failed.
async fn with_child(status: &str, jobs: Value) -> Fixture {
    let on = with_request(json!({}), json!({}), "success").await;
    let parent = pipeline(80, &on.sha, status);
    let child = pipeline(81, &on.sha, "failed");
    commit(&on.forge, &on.sha, vec![parent.clone()], json!([])).await;
    let started = json!({ "downstream_pipeline": child });
    let trigger = with(job(11, "service", "success"), started);
    detail(&on.forge, PROJECT, parent, jobs, json!([trigger])).await;
    let unit = json!([job(20, "unit", "failed")]);
    detail(&on.forge, PROJECT, child, unit, json!([])).await;
    for (id, what) in [(80, "cancel"), (80, "retry"), (81, "retry")] {
        let at = format!("{PROJECT}/pipelines/{id}/{what}");
        takes(&on.forge, "POST", &at, 201, json!({ "id": id })).await;
    }
    on
}

#[tokio::test]
async fn a_retry_goes_to_the_pipeline_whose_jobs_failed() {
    let allowed = with(job(2, "lint", "failed"), json!({ "allow_failure": true }));
    let on = with_child("success", json!([job(1, "test", "success"), allowed])).await;
    let retry = json!({ "action": "rerun_failed" });
    let reply = on.call("ci_control", retry).await.unwrap();
    assert_eq!(reply["done"], json!(["service / unit"]), "{reply}");
    let sent = writes(&on.forge).await;
    let at = format!("{PROJECT}/pipelines/81/retry");
    assert_eq!(sent, [("POST".to_owned(), at, json!({}))]);

    let whole = json!({ "action": "rerun" });
    let why = on.call("ci_control", whole).await.unwrap_err();
    assert!(why.contains("GitLab"), "{why}");
    assert_eq!(writes(&on.forge).await.len(), 1);
}

#[tokio::test]
async fn a_running_pipeline_is_cancelled_with_its_children() {
    let on = with_child("running", json!([job(1, "test", "running")])).await;
    let cancel = json!({ "action": "cancel" });
    on.call("ci_control", cancel).await.unwrap();
    let at = format!("{PROJECT}/pipelines/80/cancel");
    assert_eq!(
        writes(&on.forge).await,
        [("POST".to_owned(), at, json!({}))]
    );
}

#[tokio::test]
async fn a_pipeline_is_started_with_inputs_or_on_an_older_gitlab_variables() {
    let dispatch = json!({ "action": "dispatch", "inputs": { "level": 3 } });
    let new = json!({ "ref": "main", "inputs": { "level": 3 } });
    let old = json!({ "ref": "main", "variables": [{ "key": "level", "value": "3" }] });
    for (version, body) in [("18.6.1-ee", new), ("17.11.0", old)] {
        let on = with_request(json!({}), json!({}), "success").await;
        let release = json!({ "version": version });
        instead(&on.forge, "/api/v4/version", release).await;
        let at = format!("{PROJECT}/pipeline");
        let started = pipeline(90, &on.sha, "created");
        takes(&on.forge, "POST", &at, 201, started).await;
        let reply = on.call("ci_control", dispatch.clone()).await.unwrap();
        assert_eq!(reply["started"]["run_number"], 90, "{reply}");
        assert_eq!(writes(&on.forge).await, [("POST".to_owned(), at, body)]);
    }
    let on = with_request(json!({}), json!({}), "success").await;
    let other = json!({ "action": "dispatch", "workflow": "deploy.yml" });
    let why = on.refused("ci_control", other).await;
    assert!(why.contains("leave `workflow` out"), "{why}");
}

#[tokio::test]
async fn read_only_mode_and_too_little_access_offer_no_writes() {
    let merge = json!({ "action": "merge", "number": 7 });
    for (level, env) in [(MAINTAINER, "true"), (20, "false")] {
        let dir = tempfile::tempdir().unwrap();
        let (forge, _) = fake_gitlab(dir.path(), level).await;
        let token = common::forge::token_env(&forge);
        let env = [
            (token.as_str(), common::forge::TOKEN),
            ("GITFORGE_MCP_READ_ONLY", env),
        ];
        let client = common::start(dir.path(), &env).await;
        let tools = common::tool_names(&client).await;
        assert!(!tools.contains(&"ci_control".to_owned()), "{tools:?}");
        for (tool, params) in [
            ("pull_request", merge.clone()),
            ("ci_control", json!({ "action": "dispatch" })),
        ] {
            let reply = common::try_call(&client, tool, args(params)).await;
            assert!(reply.is_err(), "{reply:?}");
        }
        assert_eq!(writes(&forge).await, []);
        client.cancel().await.unwrap();
    }
}
