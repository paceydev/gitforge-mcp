//! The real binary changing a fake GitLab project's settings, protected
//! branches and webhooks: planned, applied and reverted.

mod common;

use common::gitlab::{
    MAINTAINER, PROJECT, args, fake_gitlab, get, instead, project, start, takes, writes,
};
use serde_json::{Value, json};
use wiremock::MockServer;

const SECRET: &str = "not-a-real-secret";

struct Fixture {
    _dir: tempfile::TempDir,
    forge: MockServer,
    client: common::Client,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (forge, _) = fake_gitlab(dir.path(), MAINTAINER).await;
    project(&forge, json!({})).await;
    let rule = json!([{
        "id": 1, "name": "main", "allow_force_push": false,
        "push_access_levels": [{ "id": 5, "access_level": 40 }],
        "merge_access_levels": [{ "id": 6, "access_level": 30 }]
    }]);
    get(
        &forge,
        &format!("{PROJECT}/protected_branches"),
        rule.clone(),
    )
    .await;
    get(
        &forge,
        &format!("{PROJECT}/protected_branches/main"),
        rule[0].clone(),
    )
    .await;
    let hook = json!([{
        "id": 4, "url": "https://ci.example.com/hook", "push_events": true,
        "pipeline_events": false, "push_events_branch_filter": ""
    }]);
    get(&forge, &format!("{PROJECT}/hooks"), hook).await;
    let client = start(dir.path(), &forge).await;
    Fixture {
        _dir: dir,
        forge,
        client,
    }
}

impl Fixture {
    async fn settings(&self, params: Value) -> Result<Value, String> {
        common::try_call(&self.client, "repo_settings", args(params)).await
    }

    /// Plans `changes` and applies the plan.
    async fn apply(&self, section: &str, changes: Value) -> Value {
        let mut ask = json!({ "action": "plan", "section": section, "changes": changes });
        let planned = self.settings(ask.clone()).await.unwrap();
        ask["action"] = json!("apply");
        ask["fingerprint"] = planned["fingerprint"].clone();
        self.settings(ask).await.unwrap()
    }

    async fn plan_refused(&self, section: &str, changes: Value) -> String {
        let ask = json!({ "action": "plan", "section": section, "changes": changes });
        self.settings(ask).await.unwrap_err()
    }
}

fn sent(verb: &str, at: String, body: Value) -> (String, String, Value) {
    (verb.to_owned(), at, body)
}

#[tokio::test]
async fn project_settings_are_read_changed_and_put_back() {
    let on = fixture().await;
    let all = on.settings(json!({})).await.unwrap();
    assert_eq!(
        all["general"],
        json!({
            "description": "Widgets", "default_branch": "main", "visibility": "internal",
            "issues_access": "enabled", "wiki_access": "private"
        }),
        "{all}"
    );
    assert_eq!(all["merge"]["allowed_styles"], json!(["merge", "squash"]));
    assert_eq!(all["merge"]["default_style"], "merge");
    assert_eq!(all["branch_protection"][0]["require_pull_request"], false);
    assert_eq!(all["webhooks"][0]["events"], json!(["push"]));

    takes(&on.forge, "PUT", PROJECT, 200, json!({})).await;
    let changes =
        json!({ "allowed_styles": ["fast-forward-only"], "require_passing_pipeline": true });
    let applied = on.apply("merge", changes).await;
    assert_eq!(applied["applied"], true, "{applied}");
    let body = json!({
        "merge_method": "ff", "squash_option": "never", "only_allow_merge_if_pipeline_succeeds": true
    });
    assert_eq!(
        writes(&on.forge).await,
        [sent("PUT", PROJECT.to_owned(), body)]
    );
    let undo = json!({ "action": "revert", "revert": applied["revert"] });
    on.settings(undo).await.unwrap();
    let body = json!({
        "merge_method": "merge", "squash_option": "default_off",
        "only_allow_merge_if_pipeline_succeeds": false
    });
    assert_eq!(
        writes(&on.forge).await[1..],
        [sent("PUT", PROJECT.to_owned(), body)]
    );
}

#[tokio::test]
async fn what_gitlab_cant_hold_is_refused_in_the_plan() {
    let on = fixture().await;
    for (section, changes, says) in [
        (
            "merge",
            json!({ "allowed_styles": ["merge", "fast-forward-only"] }),
            "merges one way",
        ),
        (
            "merge",
            json!({ "allowed_styles": ["merge"], "default_style": "squash" }),
            "one of the allowed styles",
        ),
        (
            "general",
            json!({ "visibility": "secret" }),
            "should be one of",
        ),
        (
            "general",
            json!({ "website": "https://example.com" }),
            "GitLab has no general setting",
        ),
        (
            "branch_protection",
            json!({ "set": [{ "pattern": "main", "required_approvals": 1 }] }),
            "GitLab has no branch_protection setting",
        ),
        (
            "webhooks",
            json!({ "update": [{ "id": 4, "events": ["pull_request"] }] }),
            "GitLab has no event pull_request",
        ),
    ] {
        let why = on.plan_refused(section, changes).await;
        assert!(why.contains(says), "{why}");
    }
    assert_eq!(writes(&on.forge).await, []);
}

#[tokio::test]
async fn a_branch_is_protected_and_a_rule_removed() {
    let on = fixture().await;
    let at = format!("{PROJECT}/protected_branches");
    let one = format!("{at}/main");
    takes(&on.forge, "POST", &at, 201, json!({})).await;
    takes(&on.forge, "DELETE", &one, 200, json!({})).await;
    let rule = json!({ "pattern": "release/*", "require_pull_request": true });
    let changes = json!({ "set": [rule], "delete": ["main"] });
    let applied = on.apply("branch_protection", changes).await;
    assert_eq!(applied["applied"], true, "{applied}");
    let made = json!({ "name": "release/*", "push_access_level": 0, "allow_force_push": false });
    assert_eq!(
        writes(&on.forge).await,
        [sent("POST", at, made), sent("DELETE", one, Value::Null),]
    );
}

/// GitLab Free takes the request, and ignores who may push.
#[tokio::test]
async fn a_change_gitlab_ignores_is_reported_as_not_made() {
    let on = fixture().await;
    let one = format!("{PROJECT}/protected_branches/main");
    let unchanged = json!({ "push_access_levels": [{ "id": 5, "access_level": 40 }] });
    takes(&on.forge, "PATCH", &one, 200, unchanged).await;
    let changes = json!({ "set": [{ "pattern": "main", "require_pull_request": true }] });
    let applied = on.apply("branch_protection", changes).await;
    assert_eq!(applied["applied"], false, "{applied}");
    assert!(
        applied["error"]
            .as_str()
            .unwrap()
            .contains("GitLab Premium"),
        "{applied}"
    );
    let body = json!({ "allowed_to_push": [{ "id": 5, "_destroy": true }, { "access_level": 0 }] });
    assert_eq!(writes(&on.forge).await, [sent("PATCH", one, body)]);
}

#[tokio::test]
async fn webhooks_are_added_changed_tested_and_followed() {
    let on = fixture().await;
    let at = format!("{PROJECT}/hooks");
    let one = format!("{at}/4");
    takes(&on.forge, "POST", &at, 201, json!({ "id": 9 })).await;
    takes(&on.forge, "PUT", &one, 200, json!({})).await;
    let new = json!({ "url": "https://chat.example.com/in", "secret": SECRET });
    let moved = json!({ "id": 4, "url": "https://ci.example.com/new" });
    let changes = json!({ "create": [new], "update": [moved] });
    let applied = on.apply("webhooks", changes).await;
    assert!(!applied.to_string().contains(SECRET), "{applied}");
    assert!(
        applied["notes"].to_string().contains("forgets the secret"),
        "{applied}"
    );
    let made = writes(&on.forge).await;
    let (_, _, body) = &made[0];
    assert_eq!(body["token"], SECRET);
    assert_eq!(
        (&body["push_events"], &body["job_events"]),
        (&json!(true), &json!(false))
    );
    assert!(body.get("active").is_none(), "{body}");
    assert_eq!(
        made[1],
        sent(
            "PUT",
            one.clone(),
            json!({ "url": "https://ci.example.com/new" })
        )
    );

    let test = format!("{one}/test/push_events");
    takes(
        &on.forge,
        "POST",
        &test,
        201,
        json!({ "message": "201 Created" }),
    )
    .await;
    let ask = json!({ "action": "test_webhook", "webhook_id": 4 });
    on.settings(ask).await.unwrap();
    assert_eq!(
        writes(&on.forge).await[2..],
        [sent("POST", test, json!({}))]
    );

    let event = json!([{
        "id": 1, "trigger": "push_hooks", "response_status": "500", "execution_duration": 1.5,
        "request_headers": { "X-Gitlab-Token": "[REDACTED]" }, "response_body": "it broke"
    }]);
    instead(&on.forge, &format!("{one}/events"), event).await;
    let ask = json!({ "action": "webhook_deliveries", "webhook_id": 4 });
    let went = on.settings(ask).await.unwrap();
    assert_eq!(
        went["deliveries"],
        json!([{
            "id": 1, "event": "push_hooks", "status": "500", "status_code": 500,
            "duration_seconds": 1.5, "redelivery": false
        }])
    );
}
