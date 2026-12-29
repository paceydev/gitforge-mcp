//! Writes to merge requests: opening, merging, and merging once CI passes.
//! Each is one request, sent once.
//!
//! | | endpoint |
//! |---|---|
//! | open a merge request | `POST merge_requests` |
//! | merge | `PUT merge_requests/{n}/merge` with the head `sha` it must still be |
//! | merge once CI passes | the same, with `merge_when_pipeline_succeeds` |
//! | cancel that | `POST merge_requests/{n}/cancel_merge_when_pipeline_succeeds` |
//!
//! Newer servers call the last two `auto_merge` and `cancel_auto_merge`,
//! and keep the old names until their next API version.
//!
//! How a merge request merges is the project's choice, not the caller's:
//! only squashing can be asked for. So a style the project doesn't use is
//! refused here, before anything is sent. So is a merge GitLab would refuse,
//! because it answers only "405 Method Not Allowed", and the reason is in
//! the merge request.

use serde::Deserialize;
use serde_json::{Value, json};

use super::Gitlab;
use super::pulls::MergeRequest;
use crate::forge::ApiError;
use crate::pulls::{MergeStyle, NewPullRequest, PullRequest};
use crate::remote::RepoRef;

/// How a project merges.
#[derive(Deserialize)]
struct MergeRules {
    #[serde(default)]
    merge_method: String,
    #[serde(default)]
    squash_option: String,
    #[serde(default)]
    merge_trains_enabled: bool,
}

/// The style a project's `merge_method` is.
pub(super) fn style_of(merge_method: &str) -> Option<MergeStyle> {
    match merge_method {
        "merge" => Some(MergeStyle::Merge),
        "rebase_merge" => Some(MergeStyle::RebaseMerge),
        "ff" => Some(MergeStyle::FastForwardOnly),
        _ => None,
    }
}

/// The styles a project merges with: its one method, unless it always
/// squashes, and squashing, unless it never does.
pub(super) fn styles(merge_method: &str, squash_option: &str) -> Vec<MergeStyle> {
    style_of(merge_method)
        .filter(|_| squash_option != "always")
        .into_iter()
        .chain((squash_option != "never").then_some(MergeStyle::Squash))
        .collect()
}

/// A refusal decided here, before anything was sent.
pub(super) fn refused(repo: &RepoRef, message: String) -> ApiError {
    ApiError::Rejected {
        host: repo.host.clone(),
        status: 0,
        message,
    }
}

/// Why GitLab won't merge now, by its `detailed_merge_status`. `None` for a
/// status that isn't a reason, or isn't known.
fn blocked_by(status: &str) -> Option<&'static str> {
    Some(match status {
        "not_approved" => "it doesn't have the approvals the project requires",
        "requested_changes" => "a reviewer has requested changes",
        "discussions_not_resolved" => "the project requires every thread to be resolved first",
        "draft_status" => "it is a draft",
        "ci_must_pass" => "the project requires a passing pipeline, and its latest hasn't passed",
        "ci_still_running" => {
            "the project requires a passing pipeline, and its latest is still running"
        }
        "need_rebase" => "its branch has to be rebased onto the target first",
        "merge_request_blocked" => "another merge request has to merge first",
        "merge_time" => "it is set not to merge before a later time",
        "status_checks_must_pass" => "an external status check hasn't passed",
        "security_policy_violations" | "security_policy_pipeline_check" => {
            "a security policy blocks it"
        }
        "jira_association_missing" => {
            "the project requires a Jira issue in its title or description"
        }
        "locked_paths" | "locked_lfs_files" => "it changes files someone has locked",
        "title_regex" => "its title doesn't match the pattern the project requires",
        _ => return None,
    })
}

impl Gitlab {
    pub(super) async fn pulls_create(
        &self,
        repo: &RepoRef,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ApiError> {
        let created = self
            .http
            .post_json(
                &self.project_api(&repo.full_name(), "/merge_requests"),
                &json!({
                    "source_branch": new.head,
                    "target_branch": new.base,
                    "title": new.title,
                    "description": new.body,
                }),
            )
            .await?;
        serde_json::from_value::<MergeRequest>(created.unwrap_or_default())
            .map(|m| m.into_pull_request(true))
            .map_err(|e| ApiError::Decode {
                host: repo.host.clone(),
                detail: e.to_string(),
            })
    }

    /// Merges now, only if the head is still `head_sha`.
    pub(super) async fn pulls_merge(
        &self,
        repo: &RepoRef,
        number: u64,
        style: MergeStyle,
        head_sha: &str,
        delete_branch: bool,
    ) -> Result<(), ApiError> {
        let rules = self.merge_rules(repo, style).await?;
        if rules.merge_trains_enabled {
            return Err(refused(
                repo,
                "this project merges through a merge train, and merging now would skip it: use \
                 merge_when_ready before the pipeline finishes, or add it to the train in GitLab"
                    .into(),
            ));
        }
        let status = self.merge_status(repo, number).await?;
        if let Some(why) = blocked_by(&status) {
            return Err(refused(
                repo,
                format!("GitLab won't merge !{number}: {why}"),
            ));
        }
        let body = merge_body(style, head_sha, delete_branch);
        self.put_merge(repo, number, body).await
    }

    /// Has GitLab merge once the head's pipeline passes and whatever else
    /// the project requires is met. It cancels this if commits are pushed.
    pub(super) async fn pulls_schedule_merge(
        &self,
        repo: &RepoRef,
        number: u64,
        style: MergeStyle,
        head_sha: &str,
        delete_branch: bool,
    ) -> Result<(), ApiError> {
        self.merge_rules(repo, style).await?;
        let mut body = merge_body(style, head_sha, delete_branch);
        body["merge_when_pipeline_succeeds"] = json!(true);
        match self.put_merge(repo, number, body).await {
            // Which of its reasons, GitLab says only in the merge request.
            Err(ApiError::Rejected {
                host,
                status: status @ 405,
                message,
            }) => {
                let now = self.merge_status(repo, number).await.unwrap_or_default();
                let why = blocked_by(&now)
                    .unwrap_or("it has no pipeline to wait for, or its pipeline has finished");
                Err(ApiError::Rejected {
                    host,
                    status,
                    message: format!("{message}: {why}"),
                })
            }
            other => other,
        }
    }

    /// Cancels a scheduled merge. `false` when none was scheduled.
    pub(super) async fn pulls_cancel_scheduled_merge(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<bool, ApiError> {
        if !self.request_now(repo, number).await?.auto_merge {
            return Ok(false);
        }
        let path = format!("/merge_requests/{number}/cancel_merge_when_pipeline_succeeds");
        let reply = self
            .http
            .post_json(&self.project_api(&repo.full_name(), &path), &json!({}))
            .await?
            .unwrap_or_default();
        // A failure is a 201 that says so.
        if reply["status"] == "error" {
            let why = reply["message"].as_str().unwrap_or("GitLab didn't say why");
            return Err(refused(
                repo,
                format!("the merge is still scheduled: {why}"),
            ));
        }
        Ok(true)
    }

    async fn put_merge(&self, repo: &RepoRef, number: u64, body: Value) -> Result<(), ApiError> {
        let path = format!("/merge_requests/{number}/merge");
        self.http
            .put_json(&self.project_api(&repo.full_name(), &path), &body)
            .await?;
        Ok(())
    }

    /// The project's rules, if they allow `style`.
    async fn merge_rules(&self, repo: &RepoRef, style: MergeStyle) -> Result<MergeRules, ApiError> {
        let rules: MergeRules = self
            .http
            .get_json(&self.project_api(&repo.full_name(), ""))
            .await?;
        let allowed = styles(&rules.merge_method, &rules.squash_option);
        if allowed.contains(&style) {
            return Ok(rules);
        }
        let names: Vec<&str> = allowed.iter().map(|s| s.as_forge()).collect();
        Err(refused(
            repo,
            format!(
                "this project doesn't merge with {}; pass style={}",
                style.as_forge(),
                names.join(" or ")
            ),
        ))
    }

    async fn merge_status(&self, repo: &RepoRef, number: u64) -> Result<String, ApiError> {
        Ok(self.request_now(repo, number).await?.detailed_merge_status)
    }

    /// The merge request, which the caller has just read: gone now is an
    /// error.
    async fn request_now(&self, repo: &RepoRef, number: u64) -> Result<MergeRequest, ApiError> {
        self.pulls_get_raw(repo, number)
            .await?
            .ok_or_else(|| ApiError::NotFound {
                host: repo.host.clone(),
                path: format!("merge request !{number}"),
            })
    }
}

/// `squash` is always said, or the merge request's own box would decide.
/// Not deleting the branch is left unsaid: whoever opened the merge
/// request, or the project, may have chosen to.
fn merge_body(style: MergeStyle, head_sha: &str, delete_branch: bool) -> Value {
    let mut body = json!({ "sha": head_sha, "squash": style == MergeStyle::Squash });
    if delete_branch {
        body["should_remove_source_branch"] = json!(true);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use MergeStyle::*;

    #[test]
    fn a_project_merges_one_way_and_may_squash() {
        assert_eq!(styles("merge", "default_off"), [Merge, Squash]);
        assert_eq!(styles("ff", "never"), [FastForwardOnly]);
        assert_eq!(styles("rebase_merge", "always"), [Squash]);
    }
}
