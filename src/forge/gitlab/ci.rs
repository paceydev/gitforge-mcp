//! CI on GitLab: pipelines, as runs.
//!
//! Where it differs from Actions:
//!
//! - **A run is a pipeline**, named by its id, as its URL is. There is one
//!   configuration, `.gitlab-ci.yml`, so every pipeline has that workflow;
//!   its event is the pipeline's source.
//! - **A merge request's pipeline can be on another commit.** A merged
//!   results or merge train pipeline runs on a commit GitLab makes by
//!   merging the head into the target, so asking for the head's pipelines
//!   doesn't list it. It is found through the merge request, and counts for
//!   the head that is its commit's parent. Of all a merge request's own
//!   pipelines only the newest counts, as on its page: one on the head that
//!   failed before a merged one passed is history.
//! - **A merge request from a fork can run in the fork**, a project of its
//!   own. A pipeline's project is read from its URL.
//! - **Not every pipeline is CI.** GitLab also runs AI agents, scans on
//!   demand and the web IDE as pipelines, on the same commits. GitLab
//!   leaves them out of a commit's status, and so does this: a finished
//!   agent isn't a passing test.
//! - **A pipeline can fail without a job failing**: its configuration was
//!   invalid, or CI outside GitLab posted a failed status to it. A job
//!   that stands for that is added, or the failure would show nowhere.
//!
//! `jobs` says how allowed failures, manual jobs and child pipelines count.

use serde::Deserialize;

use super::jobs::pipeline_state;
use super::{Gitlab, PAGE_SIZE, encode};
use crate::ci::{self, Job, Run, RunsOf, Source, State};
use crate::concurrent::join_all;
use crate::forge::{ApiError, reaches, segment};
use crate::remote::RepoRef;
/// The workflow every pipeline is a run of.
pub(super) use crate::version::GITLAB_CI as WORKFLOW;

/// The sources whose pipelines are a commit's CI. Any other, known or not,
/// isn't counted: one more kind of agent mustn't turn a commit green.
const CI_SOURCES: [&str; 9] = [
    "push",
    "merge_request_event",
    "web",
    "api",
    "trigger",
    "schedule",
    "pipeline",
    "external",
    "external_pull_request_event",
];
/// The refs of pipelines on a merge commit GitLab made.
const MERGED_REFS: [&str; 2] = ["/merge", "/train"];
/// How many of a merge request's newest pipelines on such commits are
/// checked for the head asked about. A newer head's come first.
const MERGED_LOOKBACK: usize = 3;
/// Finished pipelines whose times are read for estimates: the list doesn't
/// have them.
const TIMED_RUNS: usize = 40;
/// Pipelines read at once.
const CONCURRENT_READS: usize = 8;
/// How much of a configuration error is shown.
const MAX_ERROR_CHARS: usize = 300;

#[derive(Deserialize, Clone)]
pub(super) struct Pipeline {
    pub id: u64,
    #[serde(default)]
    pub sha: String,
    #[serde(rename = "ref", default)]
    pub git_ref: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source: String,
    /// From `workflow:name`.
    pub name: Option<String>,
    #[serde(default)]
    pub web_url: String,
    // Only when read alone.
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub yaml_errors: Option<String>,
    /// The merge request it is for, by `iid`, where that is known.
    #[serde(skip)]
    request: Option<u64>,
}

#[derive(Deserialize)]
struct CommitMergeRequest {
    iid: u64,
    sha: Option<String>,
}

#[derive(Deserialize)]
struct CommitBody {
    #[serde(default)]
    parent_ids: Vec<String>,
}

#[derive(Deserialize)]
struct BranchBody {
    commit: BranchCommit,
}

#[derive(Deserialize)]
struct BranchCommit {
    id: String,
}

impl Pipeline {
    /// The merge request whose own pipeline this is: told where it was
    /// found, or by a ref like `refs/merge-requests/7/head`.
    fn own_request(&self) -> Option<u64> {
        if self.source != "merge_request_event" {
            return None;
        }
        self.request.or_else(|| {
            let (iid, _) = self
                .git_ref
                .strip_prefix("refs/merge-requests/")?
                .split_once('/')?;
            iid.parse().ok()
        })
    }

    fn into_run(self) -> Run {
        let state = pipeline_state(&self.status);
        let finished = self.finished_at.filter(|_| state.is_final());
        Run {
            id: self.id,
            number: self.id,
            attempt: None,
            workflow: WORKFLOW.into(),
            title: self.name.unwrap_or_default(),
            event: self.source,
            git_ref: self.git_ref,
            sha: self.sha,
            state,
            url: Some(self.web_url).filter(|u| !u.is_empty()),
            duration_seconds: ci::seconds_between(self.started_at.as_deref(), finished.as_deref()),
            started_at: self.started_at,
            finished_at: finished,
            jobs: Vec::new(),
            external: None,
        }
    }
}

impl Gitlab {
    pub(super) async fn ci_runs_for_commit(
        &self,
        repo: &RepoRef,
        sha: &str,
    ) -> Result<Vec<Run>, ApiError> {
        let here = repo.full_name();
        let mut found: Vec<Pipeline> = self
            .http
            .complete_pages(
                PAGE_SIZE,
                |page| {
                    self.project_api(
                        &here,
                        &format!("/pipelines?sha={sha}&per_page={PAGE_SIZE}&page={page}"),
                    )
                },
                |list: Vec<Pipeline>| (list, None),
                |p| p.id,
            )
            .await?;
        found.extend(self.merge_request_pipelines(&here, sha).await?);
        let mut runs = Vec::new();
        for pipeline in self.current(found) {
            runs.push(self.whole_run(&here, pipeline).await?);
        }
        Ok(runs)
    }

    /// The pipelines of each merge request whose head is `sha`: those on
    /// the head itself, wherever they ran, and the newest on a commit that
    /// merges it.
    async fn merge_request_pipelines(
        &self,
        here: &str,
        sha: &str,
    ) -> Result<Vec<Pipeline>, ApiError> {
        // A commit GitLab doesn't have (not pushed yet) has none.
        let requests: Vec<CommitMergeRequest> = self
            .http
            .get_json_opt(&self.project_api(
                here,
                &format!("/repository/commits/{sha}/merge_requests?per_page={PAGE_SIZE}"),
            ))
            .await?
            .unwrap_or_default();
        let is_head =
            |s: &Option<String>| s.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(sha));
        let mut found = Vec::new();
        for request in requests.iter().filter(|r| is_head(&r.sha)) {
            // Newest first.
            let mut pipelines: Vec<Pipeline> = self
                .http
                .get_json(&self.project_api(
                    here,
                    &format!(
                        "/merge_requests/{}/pipelines?per_page={PAGE_SIZE}",
                        request.iid
                    ),
                ))
                .await?;
            for pipeline in &mut pipelines {
                pipeline.request = Some(request.iid);
            }
            for merged_ref in MERGED_REFS {
                let made = pipelines
                    .iter()
                    .filter(|p| p.git_ref.ends_with(merged_ref) && counts(p));
                for pipeline in made.take(MERGED_LOOKBACK) {
                    if self.merges(here, &pipeline.sha, sha).await? {
                        found.push(pipeline.clone());
                        break;
                    }
                }
            }
            found.extend(
                pipelines
                    .into_iter()
                    .filter(|p| p.sha.eq_ignore_ascii_case(sha)),
            );
        }
        Ok(found)
    }

    /// Whether `commit` merges `head`. One that can't be read is taken to,
    /// so its pipeline is seen rather than missed.
    async fn merges(&self, here: &str, commit: &str, head: &str) -> Result<bool, ApiError> {
        let body: Option<CommitBody> = self
            .http
            .get_json_opt(&self.project_api(here, &format!("/repository/commits/{commit}")))
            .await?;
        Ok(body.is_none_or(|c| c.parent_ids.iter().any(|p| p.eq_ignore_ascii_case(head))))
    }

    /// The pipelines that are the commit's CI now, newest first: for each
    /// merge request, and for each project, ref and source, the newest.
    fn current(&self, mut found: Vec<Pipeline>) -> Vec<Pipeline> {
        found.sort_by_key(|p| std::cmp::Reverse(p.id));
        let mut seen = std::collections::HashSet::new();
        found
            .into_iter()
            .filter(counts)
            .filter(|p| {
                seen.insert(match p.own_request() {
                    Some(iid) => (None, iid.to_string(), p.source.clone()),
                    None => (
                        self.project_of(&p.web_url),
                        p.git_ref.clone(),
                        p.source.clone(),
                    ),
                })
            })
            .collect()
    }

    pub(super) async fn ci_run_by_id(
        &self,
        repo: &RepoRef,
        id: u64,
    ) -> Result<Option<Run>, ApiError> {
        let here = repo.full_name();
        match self.pipeline(&here, id).await? {
            Some(pipeline) => {
                // The project's own spelling of its path, or its new one.
                let project = self
                    .project_of(&pipeline.web_url)
                    .unwrap_or_else(|| here.clone());
                self.with_jobs(&here, &project, pipeline).await.map(Some)
            }
            None => Ok(None),
        }
    }

    async fn pipeline(&self, project: &str, id: u64) -> Result<Option<Pipeline>, ApiError> {
        self.http
            .get_json_opt(&self.project_api(project, &format!("/pipelines/{id}")))
            .await
    }

    /// A listed pipeline in full. One in a fork the credential can't read
    /// is left at what the list said.
    async fn whole_run(&self, here: &str, listed: Pipeline) -> Result<Run, ApiError> {
        let project = self
            .project_of(&listed.web_url)
            .unwrap_or_else(|| here.to_owned());
        let read = async {
            let pipeline = self.pipeline(&project, listed.id).await?;
            self.with_jobs(here, &project, pipeline.unwrap_or_else(|| listed.clone()))
                .await
        }
        .await;
        match read {
            Err(ApiError::Refused { .. } | ApiError::NotFound { .. })
                if !project.eq_ignore_ascii_case(here) =>
            {
                let mut run = listed.into_run();
                reconcile(&mut run, None);
                Ok(run)
            }
            other => other,
        }
    }

    async fn with_jobs(
        &self,
        here: &str,
        project: &str,
        mut pipeline: Pipeline,
    ) -> Result<Run, ApiError> {
        let error = pipeline.yaml_errors.take().filter(|e| !e.is_empty());
        let mut run = pipeline.into_run();
        run.jobs = self.jobs_in(here, project, &run).await?;
        reconcile(&mut run, error);
        Ok(run)
    }

    pub(super) async fn ci_recent_runs(
        &self,
        repo: &RepoRef,
        of: RunsOf<'_>,
        pages: u32,
        after: Option<u64>,
    ) -> Result<Vec<Run>, ApiError> {
        let here = repo.full_name();
        let mut found: Vec<Run> = Vec::new();
        if of.workflow != WORKFLOW {
            return Ok(found);
        }
        for page in 1..=pages {
            let list: Vec<Pipeline> = self
                .http
                .get_json(&self.project_api(
                    &here,
                    &format!(
                        "/pipelines?ref={}&source={}&per_page={PAGE_SIZE}&page={page}",
                        encode(of.branch),
                        encode(of.event)
                    ),
                ))
                .await?;
            let runs: Vec<Run> = list.into_iter().map(Pipeline::into_run).collect();
            let last = runs.len() < PAGE_SIZE || reaches(&runs, after);
            found.extend(runs.into_iter().filter(|r| of.includes(r)));
            if last {
                break;
            }
        }
        self.time(&here, &mut found, after).await?;
        Ok(found)
    }

    /// Fills in when each of the newest finished runs past `after` started
    /// and ended.
    async fn time(&self, here: &str, runs: &mut [Run], after: Option<u64>) -> Result<(), ApiError> {
        let mut untimed: Vec<&mut Run> = runs
            .iter_mut()
            .filter(|r| matches!(r.state, State::Success | State::Failure))
            .filter(|r| after.is_none_or(|after| r.id > after))
            .take(TIMED_RUNS)
            .collect();
        for chunk in untimed.chunks_mut(CONCURRENT_READS) {
            let reads = chunk.iter().map(|r| self.pipeline(here, r.id)).collect();
            for (run, read) in chunk.iter_mut().zip(join_all(reads).await) {
                if let Some(pipeline) = read? {
                    **run = pipeline.into_run();
                }
            }
        }
        Ok(())
    }

    pub(super) async fn ci_has_runs(&self, repo: &RepoRef) -> Result<bool, ApiError> {
        let list: Vec<Pipeline> = self
            .http
            .get_json(&self.project_api(&repo.full_name(), "/pipelines?per_page=1"))
            .await?;
        Ok(!list.is_empty())
    }

    pub(super) async fn ci_jobs_of(&self, repo: &RepoRef, run: &Run) -> Result<Vec<Job>, ApiError> {
        let project = self.project_of_run(repo, run);
        self.jobs_in(&repo.full_name(), &project, run).await
    }

    /// The full path of the project a pipeline ran in: a fork's merge
    /// request may have its pipelines there.
    pub(super) fn project_of_run(&self, repo: &RepoRef, run: &Run) -> String {
        run.url
            .as_deref()
            .and_then(|u| self.project_of(u))
            .unwrap_or_else(|| repo.full_name())
    }

    pub(super) async fn ci_branch_head(
        &self,
        repo: &RepoRef,
        branch: &str,
    ) -> Result<Option<String>, ApiError> {
        let body: Option<BranchBody> = self
            .http
            .get_json_opt(&self.project_api(
                &repo.full_name(),
                &format!("/repository/branches/{}", segment(branch)),
            ))
            .await?;
        Ok(body.map(|b| b.commit.id))
    }
}

fn counts(pipeline: &Pipeline) -> bool {
    CI_SOURCES.contains(&pipeline.source.as_str())
}

/// Makes a run's state and its jobs agree, whichever says worse.
///
/// The pipeline knows of failures no job shows. The jobs know of a child
/// pipeline the pipeline didn't wait for.
fn reconcile(run: &mut Run, error: Option<String>) {
    let failed = run.jobs.iter().any(Job::is_failure);
    let unfinished = run.jobs.iter().any(Job::is_unfinished);
    match run.state {
        State::Failure | State::Cancelled if !failed => {
            let name = match error {
                Some(e) => {
                    let e: String = e.chars().take(MAX_ERROR_CHARS).collect();
                    format!("(the pipeline's configuration is invalid: {e})")
                }
                None => "(failed outside the listed jobs)".to_owned(),
            };
            run.jobs.push(stand_in(name, run.state));
        }
        State::Success | State::Skipped if unfinished => {
            let running = run.jobs.iter().any(|j| j.state == State::Running);
            run.state = if running {
                State::Running
            } else {
                State::Waiting
            };
            run.finished_at = None;
            run.duration_seconds = None;
        }
        State::Success | State::Skipped if failed => run.state = State::Failure,
        // A commit that says [ci skip] gets a pipeline with no jobs.
        State::Skipped if run.jobs.is_empty() => {
            run.jobs
                .push(stand_in("(the whole pipeline)".into(), State::Skipped));
        }
        _ => {}
    }
    run.add_unlisted_placeholder();
}

/// A job that stands for something the pipeline says and no job does.
fn stand_in(name: String, state: State) -> Job {
    Job {
        name,
        state,
        job_id: None,
        task_id: None,
        started_at: None,
        finished_at: None,
        duration_seconds: None,
        optional: false,
        source: Source::Run,
        url: None,
        steps: Vec::new(),
    }
}
