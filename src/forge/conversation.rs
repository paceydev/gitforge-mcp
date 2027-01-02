//! Top-level PR comments use issue endpoints on three forges and MR notes on GitLab.
use super::{ApiError, http::Http};
use crate::pulls::ConversationComment;
use serde::Deserialize;

pub struct Conversation<'a> {
    pub(super) http: &'a Http,
    pub(super) host: &'a str,
    pub(super) url: String,
    pub(super) api: Api,
}

pub(super) enum Api {
    Issues,
    Github,
    Notes,
}

#[derive(Deserialize)]
struct Author {
    // Gitea sends both fields. GitLab sends only username.
    login: Option<String>,
    username: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    id: u64,
    #[serde(alias = "author")]
    user: Option<Author>,
    body: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    system: bool,
    #[serde(default)]
    resolvable: bool,
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl Entry {
    fn comment(self) -> ConversationComment {
        ConversationComment {
            id: self.id,
            author: self.user.and_then(|u| u.login.or(u.username)),
            body: crate::pulls::cut_body(&self.body),
            created_at: self.created_at,
            updated_at: self.updated_at,
            url: self.html_url,
        }
    }
}

impl Conversation<'_> {
    pub async fn page(
        &self,
        page: u32,
        limit: u32,
    ) -> Result<(Vec<ConversationComment>, bool), ApiError> {
        let query = match self.api {
            Api::Issues => format!("limit={limit}"),
            Api::Github => format!("per_page={limit}"),
            Api::Notes => format!("per_page={limit}&order_by=created_at&sort=asc"),
        };
        let entries: Vec<Entry> = self
            .http
            .get_json(&format!("{}?{query}&page={page}", self.url))
            .await?;
        // A page can consist entirely of system notes. Count before filtering.
        let full = entries.len() >= limit as usize;
        let comments = entries
            .into_iter()
            .filter(|e| !e.system && !e.resolvable && e.kind.as_deref() != Some("DiffNote"))
            .map(Entry::comment)
            .collect();
        Ok((comments, full))
    }

    pub async fn post(&self, body: &str) -> Result<ConversationComment, ApiError> {
        let response = self
            .http
            .post_json(&self.url, &serde_json::json!({"body":body}))
            .await?;
        serde_json::from_value::<Entry>(response.unwrap_or_default())
            .map(Entry::comment)
            .map_err(|_| ApiError::Decode {
                host: self.host.to_owned(),
                detail:
                    "unrecognised comment response; check the conversation before posting again"
                        .into(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitea_comment_with_both_author_fields() {
        let entry: Entry = serde_json::from_value(serde_json::json!({
            "id": 1, "body": "Thanks", "user": {"login":"dev","username":"dev"}
        }))
        .unwrap();
        assert_eq!(entry.comment().author.as_deref(), Some("dev"));
    }
}
