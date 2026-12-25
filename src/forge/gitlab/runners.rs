//! A project's runners, and its jobs waiting for them.
//!
//! GitLab lists every runner a project can use in one place, whether it
//! belongs to the project, a group above it or the whole server. Which jobs
//! a runner takes is in its tags, and those are only in the runner read
//! alone, along with whether it takes jobs that have no tags. Jobs are
//! listed for one project at a time, so other projects' jobs on a shared
//! runner aren't seen.

use serde::Deserialize;

use super::jobs::JobBody;
use super::{Gitlab, PAGE_SIZE};
use crate::concurrent::join_all;
use crate::forge::ApiError;
use crate::remote::RepoRef;
use crate::runners::{
    self, ActiveJob, ActiveJobs, Activity, Runner, RunnerReport, RunnerState, Scope, ScopeJobs,
    ScopeOutcome,
};

/// Stands for "no tags", in a job without any and in a runner that takes
/// such jobs, so the two match.
const UNTAGGED: &str = "(untagged)";
/// Runners read at once.
const CONCURRENT_READS: usize = 8;
const ENDPOINT: &str = "/projects/:id/runners";
const JOBS_ENDPOINT: &str = "/projects/:id/jobs";

#[derive(Deserialize)]
struct RunnerBody {
    id: u64,
    description: Option<String>,
    name: Option<String>,
    /// `online`, `offline`, `stale` or `never_contacted`.
    #[serde(default)]
    status: String,
    #[serde(default)]
    paused: bool,
    /// `instance_type`, `group_type` or `project_type`.
    #[serde(default)]
    runner_type: String,
    /// `idle` or `active`; not on older servers.
    job_execution_status: Option<String>,
}

#[derive(Deserialize)]
struct RunnerDetail {
    #[serde(default)]
    tag_list: Vec<String>,
    #[serde(default)]
    run_untagged: bool,
    version: Option<String>,
}

impl RunnerBody {
    fn scope(&self) -> Scope {
        match self.runner_type.as_str() {
            "project_type" => Scope::Repository,
            "group_type" => Scope::Owner,
            _ => Scope::Instance,
        }
    }

    /// A paused runner is up but takes no jobs, so it counts as offline.
    fn state(&self) -> RunnerState {
        match (self.status.as_str(), self.job_execution_status.as_deref()) {
            _ if self.paused => RunnerState::Offline,
            ("online", Some("active")) => RunnerState::Busy,
            ("online", _) => RunnerState::Idle,
            ("offline" | "stale" | "never_contacted", _) => RunnerState::Offline,
            _ => RunnerState::Unknown,
        }
    }

    fn into_runner(self, detail: Option<RunnerDetail>) -> Runner {
        let (scope, state) = (self.scope(), self.state());
        let (mut labels, untagged, version) = detail
            .map(|d| (d.tag_list, d.run_untagged, d.version))
            .unwrap_or_default();
        if untagged {
            labels.push(UNTAGGED.to_owned());
        }
        Runner {
            id: self.id,
            name: self
                .description
                .or(self.name)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("runner {}", self.id)),
            state,
            labels,
            scope,
            version: version.filter(|v| !v.is_empty()),
        }
    }
}

impl Gitlab {
    pub(super) async fn ci_runners(&self, repo: &RepoRef) -> Result<RunnerReport, ApiError> {
        let here = repo.full_name();
        let bodies: Vec<RunnerBody> = self
            .http
            .complete_pages(
                PAGE_SIZE,
                |page| {
                    self.project_api(&here, &format!("/runners?per_page={PAGE_SIZE}&page={page}"))
                },
                |list: Vec<RunnerBody>| (list, None),
                |r| r.id,
            )
            .await?;
        let mut found = Vec::new();
        let mut unread: Vec<Scope> = Vec::new();
        let mut bodies = bodies.into_iter().peekable();
        while bodies.peek().is_some() {
            let chunk: Vec<RunnerBody> = bodies.by_ref().take(CONCURRENT_READS).collect();
            let reads = chunk.iter().map(|r| self.runner_detail(r.id)).collect();
            for (body, detail) in chunk.into_iter().zip(join_all(reads).await) {
                let detail = detail?;
                if detail.is_none() {
                    unread.push(body.scope());
                }
                found.push(body.into_runner(detail));
            }
        }
        let active = self.active_jobs(repo).await?;
        let waiting = active.waiting_in(&here);
        let outcomes = outcomes(&found, &unread);
        Ok(runners::report(found, outcomes, waiting, active, |_| false))
    }

    /// `None` for a runner this credential may use but not look into.
    async fn runner_detail(&self, id: u64) -> Result<Option<RunnerDetail>, ApiError> {
        match self
            .http
            .get_json_opt(&format!("{}/runners/{id}", self.api))
            .await
        {
            Err(ApiError::Refused { .. }) => Ok(None),
            other => other,
        }
    }

    async fn active_jobs(&self, repo: &RepoRef) -> Result<ActiveJobs, ApiError> {
        let here = repo.full_name();
        let mut jobs = Vec::new();
        for (scope, activity) in [
            ("pending", Activity::Waiting),
            ("running", Activity::Running),
        ] {
            let listed: Vec<JobBody> = self
                .http
                .complete_pages(
                    PAGE_SIZE,
                    |page| {
                        self.project_api(
                            &here,
                            &format!("/jobs?scope[]={scope}&per_page={PAGE_SIZE}&page={page}"),
                        )
                    },
                    |list: Vec<JobBody>| (list, None),
                    |j| j.id,
                )
                .await?;
            jobs.extend(listed.into_iter().map(|j| active_job(j, &here, activity)));
        }
        Ok(ActiveJobs::of(vec![
            ScopeJobs::listed(Scope::Repository, JOBS_ENDPOINT.into(), jobs),
            ScopeJobs::not_listed(
                Scope::Instance,
                JOBS_ENDPOINT.into(),
                "unavailable: GitLab lists jobs for one project at a time".into(),
            ),
        ]))
    }
}

fn active_job(job: JobBody, repo: &str, activity: Activity) -> ActiveJob {
    let mut labels = job.tag_list;
    if labels.is_empty() {
        labels.push(UNTAGGED.to_owned());
    }
    ActiveJob {
        id: job.id,
        name: job.name,
        repo: repo.to_owned(),
        labels,
        activity,
        runner: job.runner.and_then(|r| r.description),
        queued_at: job.created_at,
    }
}

/// What was found in each scope: all three were listed at once, but a
/// scope with runners whose tags couldn't be read isn't fully known.
fn outcomes(found: &[Runner], unread: &[Scope]) -> Vec<ScopeOutcome> {
    [Scope::Repository, Scope::Owner, Scope::Instance]
        .into_iter()
        .map(|scope| {
            let hidden = unread.iter().filter(|s| **s == scope).count();
            ScopeOutcome {
                scope,
                endpoint: ENDPOINT.into(),
                outcome: match hidden {
                    0 => "listed".into(),
                    n => format!(
                        "not_permitted: listed, but the tags of {n} of them can't be read with this credential"
                    ),
                },
                runners: found.iter().filter(|r| r.scope == scope).count(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(fields: serde_json::Value) -> RunnerState {
        let mut body = json!({ "id": 1, "runner_type": "project_type" });
        for (k, v) in fields.as_object().unwrap() {
            body[k] = v.clone();
        }
        serde_json::from_value::<RunnerBody>(body).unwrap().state()
    }

    #[test]
    fn a_paused_runner_takes_no_jobs() {
        assert_eq!(state(json!({ "status": "online" })), RunnerState::Idle);
        assert_eq!(
            state(json!({ "status": "online", "job_execution_status": "active" })),
            RunnerState::Busy
        );
        assert_eq!(
            state(json!({ "status": "online", "paused": true })),
            RunnerState::Offline
        );
        assert_eq!(state(json!({ "status": "stale" })), RunnerState::Offline);
    }

    #[test]
    fn a_scope_whose_tags_are_hidden_is_not_fully_listed() {
        let scopes = outcomes(&[], &[Scope::Instance]);
        assert_eq!(scopes[0].outcome, "listed");
        assert!(!runners::runners_complete(&scopes));
    }
}
