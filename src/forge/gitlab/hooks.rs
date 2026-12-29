//! Webhooks. GitLab's have a flag for each event and no content type:
//! always JSON. They can't be switched off, only deleted. The shared
//! `secret` is `token`, which GitLab forgets when the URL changes.

use serde_json::{Map, Value, json};

use super::{Gitlab, PAGE_SIZE};
use crate::forge::ApiError;
use crate::remote::RepoRef;
use crate::settings::fields::GITLAB_EVENTS as EVENTS;
use crate::settings::{Delivery, Done, Item};

/// What else of a webhook is kept to put it back: nothing secret, and not
/// the custom headers and URL variables, whose values GitLab doesn't show.
const KEPT: [&str; 6] = [
    "url",
    "name",
    "description",
    "push_events_branch_filter",
    "branch_filter_strategy",
    "enable_ssl_verification",
];

impl Gitlab {
    pub(super) async fn settings_hooks(&self, repo: &RepoRef) -> Result<Vec<Item>, ApiError> {
        let hooks: Vec<Value> = self
            .http
            .complete_pages(
                PAGE_SIZE,
                |page| self.hooks_url(repo, &format!("?per_page={PAGE_SIZE}&page={page}")),
                |list: Vec<Value>| (list, None),
                |hook| hook["id"].as_u64().unwrap_or_default(),
            )
            .await?;
        Ok(hooks.iter().map(hook_item).collect())
    }

    pub(super) async fn create_hook(
        &self,
        repo: &RepoRef,
        fields: &Map<String, Value>,
        raw: Option<&Value>,
    ) -> Result<Done, ApiError> {
        let body = raw.map_or_else(|| hook_body(fields), restored);
        let created = self
            .http
            .post_json(&self.hooks_url(repo, ""), &Value::Object(body))
            .await?;
        Ok(Done {
            created_id: created.and_then(|v| v["id"].as_u64()),
        })
    }

    pub(super) async fn edit_hook(
        &self,
        repo: &RepoRef,
        id: u64,
        fields: &Map<String, Value>,
        raw: Option<&Value>,
    ) -> Result<(), ApiError> {
        let url = self.hooks_url(repo, &format!("/{id}"));
        let mut body = raw.map_or_else(|| hook_body(fields), restored);
        // GitLab wants the URL with every change.
        if !body.contains_key("url") {
            let now: Value = self.http.get_json(&url).await?;
            body.insert("url".into(), now["url"].clone());
        }
        self.http.put_json(&url, &Value::Object(body)).await?;
        Ok(())
    }

    pub(super) async fn settings_test_hook(&self, repo: &RepoRef, id: u64) -> Result<(), ApiError> {
        self.http
            .post_json(
                &self.hooks_url(repo, &format!("/{id}/test/push_events")),
                &json!({}),
            )
            .await?;
        Ok(())
    }

    pub(super) async fn settings_deliveries(
        &self,
        repo: &RepoRef,
        id: u64,
        limit: u32,
    ) -> Result<Vec<Delivery>, ApiError> {
        let events: Vec<Value> = self
            .http
            .get_json(&self.hooks_url(repo, &format!("/{id}/events?per_page={limit}")))
            .await?;
        Ok(events.iter().map(delivery).collect())
    }

    fn hooks_url(&self, repo: &RepoRef, rest: &str) -> String {
        self.project_api(&repo.full_name(), &format!("/hooks{rest}"))
    }
}

fn flag(event: &str) -> String {
    format!("{event}_events")
}

fn hook_item(hook: &Value) -> Item {
    let flags: Vec<String> = EVENTS.iter().map(|e| flag(e)).collect();
    let raw: Map<String, Value> = KEPT
        .into_iter()
        .chain(flags.iter().map(String::as_str))
        .filter(|k| !hook[*k].is_null())
        .map(|k| (k.to_owned(), hook[k].clone()))
        .collect();
    let mut events: Vec<&str> = EVENTS
        .into_iter()
        .filter(|e| hook[flag(e)] == json!(true))
        .collect();
    events.sort_unstable();
    let fields = json!({
        "id": hook["id"],
        "url": hook["url"],
        "events": events,
        "branch_filter": hook["push_events_branch_filter"].as_str().unwrap_or_default(),
    });
    Item {
        fields: fields.as_object().cloned().unwrap_or_default(),
        raw: Value::Object(raw),
    }
}

/// `fields` as GitLab takes them. Every event is said, on or off: left
/// out, `push` would be on.
fn hook_body(fields: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    for (shared, own) in [
        ("url", "url"),
        ("branch_filter", "push_events_branch_filter"),
        ("secret", "token"),
    ] {
        if let Some(value) = fields.get(shared) {
            body.insert(own.into(), value.clone());
        }
    }
    if let Some(events) = fields.get("events").and_then(Value::as_array) {
        for event in EVENTS {
            body.insert(flag(event), json!(events.contains(&json!(event))));
        }
    }
    body
}

fn restored(raw: &Value) -> Map<String, Value> {
    raw.as_object().cloned().unwrap_or_default()
}

/// Only how it went: an event also has the request, its headers and what
/// the receiver answered. GitLab doesn't say when it was sent, and lists
/// the newest first.
fn delivery(event: &Value) -> Delivery {
    let status = event["response_status"]
        .as_str()
        .map_or_else(|| event["response_status"].to_string(), str::to_owned);
    Delivery {
        id: event["id"].as_u64().unwrap_or_default(),
        event: event["trigger"].as_str().unwrap_or_default().to_owned(),
        action: None,
        delivered_at: String::new(),
        status_code: status.parse().unwrap_or_default(),
        status,
        duration_seconds: event["execution_duration"].as_f64().unwrap_or_default(),
        redelivery: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_flags_and_nothing_secret_is_kept() {
        let item = hook_item(&json!({
            "id": 4, "url": "https://example.com/hook", "push_events": true,
            "pipeline_events": true, "issues_events": false, "token_present": true,
            "custom_headers": [{ "key": "X-Key" }], "push_events_branch_filter": "main"
        }));
        assert_eq!(item.fields["events"], json!(["pipeline", "push"]));
        assert_eq!(item.fields["branch_filter"], "main");
        assert!(
            item.raw.get("token_present").is_none() && item.raw.get("custom_headers").is_none()
        );
        let body = hook_body(json!({ "events": ["job"] }).as_object().unwrap());
        assert_eq!(
            (&body["job_events"], &body["push_events"]),
            (&json!(true), &json!(false))
        );
    }
}
