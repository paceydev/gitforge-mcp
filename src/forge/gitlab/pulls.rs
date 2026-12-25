//! Merge requests, as pull requests, and what merging waits for.
//!
//! A merge request's number is its `iid`. GitLab works out whether it can
//! merge in the background and says so in `detailed_merge_status`, which
//! also covers what isn't a conflict (approvals, open threads, CI): only a
//! conflict makes it unmergeable here, as on the other forges.

use serde::Deserialize;

use super::{Gitlab, PAGE_SIZE};
use crate::forge::ApiError;
use crate::pulls::{self, PrState, PullRequest, StateFilter, StatusChecks};
use crate::remote::RepoRef;

#[derive(Deserialize)]
pub(super) struct Username {
    pub username: String,
}

#[derive(Deserialize)]
pub(super) struct MergeRequest {
    pub iid: u64,
    #[serde(default)]
    title: String,
    /// `opened`, `closed`, `merged`, or `locked` while it is being merged.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    draft: bool,
    pub author: Option<Username>,
    #[serde(default)]
    source_branch: String,
    #[serde(default)]
    target_branch: String,
    pub sha: Option<String>,
    #[serde(default)]
    pub detailed_merge_status: String,
    #[serde(default)]
    has_conflicts: bool,
    /// Set to merge by itself.
    #[serde(default, rename = "merge_when_pipeline_succeeds")]
    pub auto_merge: bool,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    web_url: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
    squash_commit_sha: Option<String>,
    description: Option<String>,
}

impl MergeRequest {
    /// Whether the merge would conflict. `None` until GitLab has looked.
    fn mergeable(&self) -> Option<bool> {
        match self.detailed_merge_status.as_str() {
            "conflict" => Some(false),
            _ if self.has_conflicts => Some(false),
            "" | "unchecked" | "checking" | "preparing" | "approvals_syncing" => None,
            _ => Some(true),
        }
    }

    pub(super) fn into_pull_request(self, with_body: bool) -> PullRequest {
        let state = match self.state.as_str() {
            "merged" => PrState::Merged,
            "closed" => PrState::Closed,
            _ => PrState::Open,
        };
        let mergeable = self.mergeable().filter(|_| state == PrState::Open);
        let head_sha = self.sha.unwrap_or_default();
        // A fast-forward makes no commit: the head itself is on the target,
        // or the squashed one is.
        let merged_as = self
            .merge_commit_sha
            .or(self.squash_commit_sha)
            .or_else(|| Some(head_sha.clone()))
            .filter(|sha| state == PrState::Merged && !sha.is_empty());
        PullRequest {
            number: self.iid,
            title: self.title,
            state,
            draft: self.draft,
            author: self.author.map(|u| u.username).unwrap_or_default(),
            head: self.source_branch,
            head_sha,
            base: self.target_branch,
            mergeable,
            labels: self.labels,
            url: self.web_url,
            created_at: self.created_at,
            updated_at: self.updated_at,
            merged_at: self.merged_at,
            merge_commit_sha: merged_as,
            body: self
                .description
                .filter(|b| with_body && !b.is_empty())
                .map(|b| pulls::cut_body(&b)),
        }
    }
}

impl Gitlab {
    pub(super) async fn pulls_list(
        &self,
        repo: &RepoRef,
        state: StateFilter,
        limit: u32,
    ) -> Result<Vec<PullRequest>, ApiError> {
        // Merged isn't closed on GitLab; for the other forges it is.
        let states: &[&str] = match state {
            StateFilter::Open => &["opened"],
            StateFilter::Closed => &["closed", "merged"],
            StateFilter::All => &["all"],
        };
        let limit = (limit as usize).clamp(1, PAGE_SIZE);
        let mut found: Vec<MergeRequest> = Vec::new();
        for state in states {
            let list: Vec<MergeRequest> = self
                .http
                .get_json(&self.project_api(
                    &repo.full_name(),
                    &format!(
                        "/merge_requests?state={state}&order_by=updated_at&sort=desc&per_page={limit}"
                    ),
                ))
                .await?;
            found.extend(list);
        }
        if states.len() > 1 {
            found.sort_by_key(|m| {
                std::cmp::Reverse(m.updated_at.as_deref().and_then(crate::ci::parse_time))
            });
            found.truncate(limit);
        }
        Ok(found
            .into_iter()
            .map(|m| m.into_pull_request(false))
            .collect())
    }

    pub(super) async fn pulls_get_raw(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<Option<MergeRequest>, ApiError> {
        self.http
            .get_json_opt(
                &self.project_api(&repo.full_name(), &format!("/merge_requests/{number}")),
            )
            .await
    }

    /// An auto-merge waits for the whole pipeline to pass, whether or not
    /// the project requires that of other merges.
    pub(super) async fn pulls_status_checks(
        &self,
        repo: &RepoRef,
        branch: &str,
    ) -> Result<Option<StatusChecks>, ApiError> {
        if self.ci_branch_head(repo, branch).await?.is_none() {
            return Ok(None);
        }
        Ok(Some(StatusChecks {
            required: true,
            contexts: Vec::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn merge_request(fields: serde_json::Value) -> PullRequest {
        let mut body = json!({
            "iid": 7, "title": "Add widgets", "state": "opened", "sha": "abc1",
            "source_branch": "topic", "target_branch": "main",
            "author": { "username": "dev" }, "detailed_merge_status": "mergeable"
        });
        for (k, v) in fields.as_object().unwrap() {
            body[k] = v.clone();
        }
        serde_json::from_value::<MergeRequest>(body)
            .unwrap()
            .into_pull_request(true)
    }

    #[test]
    fn only_a_conflict_makes_one_unmergeable() {
        let status = |s: &str| merge_request(json!({ "detailed_merge_status": s })).mergeable;
        assert_eq!(status("conflict"), Some(false));
        assert_eq!(status("checking"), None);
        for waits in ["not_approved", "ci_still_running", "draft_status"] {
            assert_eq!(status(waits), Some(true), "{waits}");
        }
        let rebase =
            merge_request(json!({ "detailed_merge_status": "need_rebase", "has_conflicts": true }));
        assert_eq!(rebase.mergeable, Some(false));
    }

    #[test]
    fn the_commit_a_merge_left_on_the_target_is_found_for_each_merge_method() {
        let merged = |mut fields: serde_json::Value| {
            fields["state"] = json!("merged");
            let pr = merge_request(fields);
            assert_eq!((pr.state, pr.mergeable), (PrState::Merged, None));
            pr.merge_commit_sha
        };
        let both = json!({ "merge_commit_sha": "abc2", "squash_commit_sha": "abc3" });
        assert_eq!(merged(both).as_deref(), Some("abc2"));
        assert_eq!(
            merged(json!({ "squash_commit_sha": "abc3" })).as_deref(),
            Some("abc3")
        );
        assert_eq!(merged(json!({})).as_deref(), Some("abc1"));
        // Not merged yet, though GitLab has squashed it.
        assert_eq!(
            merge_request(json!({ "squash_commit_sha": "abc3" })).merge_commit_sha,
            None
        );
    }
}
