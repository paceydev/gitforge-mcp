//! A pipeline's jobs, its child pipelines' among them, and their logs.
//!
//! How each counts towards the verdict:
//!
//! - **A job allowed to fail** (`allow_failure`) that fails or is cancelled
//!   doesn't fail the pipeline, so it is optional here too.
//! - **A manual job** waits for someone. With `allow_failure`, which is the
//!   default for `when: manual` on a job, nothing waits for it: optional.
//!   Without, the pipeline is blocked until it runs, and so is the verdict.
//! - **A child pipeline**'s jobs are listed as the parent's, named after
//!   the trigger job: "deploy / smoke". Unless the trigger says
//!   `strategy: depend`, GitLab counts the parent passed as soon as the
//!   child exists; here a failed child is a failure all the same. Only what
//!   waits for a person in such a child is optional.
//! - **A pipeline triggered in another project** counts as its trigger job
//!   does: failed or unfinished only where the job says it depends on it.
//! - **A retried job** is listed once, as its latest attempt.
//!
//! Jobs have no steps: the log only marks sections, and is cleaned of those
//! marks here.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::Deserialize;

use super::{Gitlab, PAGE_SIZE};
use crate::ci::{self, Job, Run, Source, State};
use crate::forge::ApiError;
use crate::remote::RepoRef;
use crate::version::GITLAB_19_2;

/// Logs are fetched whole only up to this size; beyond it, only the end.
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
/// The least of a log kept for a tail, however short the tail.
const MIN_TAIL_LOG_BYTES: usize = 64 * 1024;

/// A job, or a trigger job, which starts another pipeline.
#[derive(Deserialize)]
pub(super) struct JobBody {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub allow_failure: bool,
    pub created_at: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    #[serde(default)]
    pub web_url: String,
    #[serde(default)]
    pub tag_list: Vec<String>,
    pub runner: Option<JobRunner>,
    downstream_pipeline: Option<Downstream>,
    /// Which list it came from; not in the body.
    #[serde(skip)]
    is_trigger: bool,
}

#[derive(Deserialize)]
pub(super) struct JobRunner {
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Deserialize, Clone)]
struct Downstream {
    id: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    web_url: String,
}

/// A pipeline's state. One whose next job is manual, and required, waits
/// for a person; one not yet given to a runner is only queued.
pub(super) fn pipeline_state(status: &str) -> State {
    match status {
        "created" => State::Waiting,
        other => job_state(other),
    }
}

/// A job's state. A created job waits for an earlier stage, not a runner.
pub(super) fn job_state(status: &str) -> State {
    match status {
        "success" => State::Success,
        "failed" => State::Failure,
        "canceled" => State::Cancelled,
        "skipped" => State::Skipped,
        "running" | "canceling" => State::Running,
        "pending" | "preparing" | "waiting_for_resource" | "waiting_for_callback" => State::Waiting,
        "created" | "manual" | "scheduled" => State::Blocked,
        _ => State::Unknown,
    }
}

/// A pipeline in the family being listed, and what its place there means
/// for its jobs.
struct Member {
    id: u64,
    parent: Option<u64>,
    /// "deploy", for the child the job `deploy` started.
    trigger: Option<String>,
    /// The trigger job may fail, so everything under it may.
    may_fail: bool,
    /// The parent doesn't wait for it.
    unawaited: bool,
    /// Nothing in it moves until someone starts a manual job.
    needs_a_person: bool,
    /// GitLab has given its result, so whatever in it hasn't started isn't
    /// waited for.
    settled: bool,
}

/// A pipeline of a family, with its own jobs.
#[derive(Clone)]
pub(super) struct Listed {
    pub id: u64,
    /// The pipeline that started it, unless it is the run's own.
    pub parent: Option<u64>,
    /// The parent's job that started it, as it is listed there.
    pub trigger: Option<String>,
    pub jobs: Vec<Job>,
}

impl Member {
    /// `job` as the family lists it: "deploy / smoke".
    fn name(&self, job: &str) -> String {
        match &self.trigger {
            Some(trigger) => format!("{trigger} / {job}"),
            None => job.to_owned(),
        }
    }

    fn optional(&self, job: &JobBody, state: State) -> bool {
        match state {
            State::Failure | State::Cancelled => job.allow_failure || self.may_fail,
            State::Blocked if self.settled => true,
            State::Blocked if job.status == "manual" => job.allow_failure || self.unawaited,
            State::Blocked => self.unawaited && self.needs_a_person,
            _ => false,
        }
    }

    /// The child pipeline `trigger` started.
    fn child(&self, trigger: &JobBody, started: &Downstream) -> Member {
        Member {
            id: started.id,
            parent: Some(self.id),
            trigger: Some(self.name(&trigger.name)),
            may_fail: self.may_fail || trigger.allow_failure,
            unawaited: self.unawaited || trigger.status == "success",
            needs_a_person: started.status == "manual",
            settled: pipeline_state(&started.status).is_final(),
        }
    }
}

impl Gitlab {
    /// The jobs of the pipeline `run` is in `project`, and of every child
    /// pipeline under it. A project other than `here` has its jobs linked,
    /// since that is how their logs are found.
    pub(super) async fn jobs_in(
        &self,
        here: &str,
        project: &str,
        run: &Run,
    ) -> Result<Vec<Job>, ApiError> {
        let elsewhere = !project.eq_ignore_ascii_case(here);
        let family = self.family(project, run, elsewhere).await?;
        Ok(family.into_iter().flat_map(|listed| listed.jobs).collect())
    }

    /// The pipeline `run` is and every child pipeline under it, each after
    /// the one that started it.
    pub(super) async fn family(
        &self,
        project: &str,
        run: &Run,
        elsewhere: bool,
    ) -> Result<Vec<Listed>, ApiError> {
        let mut listed = Vec::new();
        let mut seen = HashSet::from([run.id]);
        let mut family = vec![Member {
            id: run.id,
            parent: None,
            trigger: None,
            may_fail: false,
            unawaited: false,
            needs_a_person: false,
            settled: run.state.is_final(),
        }];
        while let Some(member) = family.pop() {
            let mut bodies = self.pipeline_jobs(project, member.id, "jobs").await?;
            let mut triggers = self
                .pipeline_jobs(project, member.id, self.trigger_jobs())
                .await?;
            for trigger in &mut triggers {
                trigger.is_trigger = true;
                let Some(started) = &trigger.downstream_pipeline else {
                    continue;
                };
                let is_child = self
                    .project_of(&started.web_url)
                    .is_some_and(|p| p.eq_ignore_ascii_case(project));
                if is_child && seen.insert(started.id) {
                    family.push(member.child(trigger, started));
                }
            }
            bodies.extend(triggers);
            bodies.sort_by_key(|b| b.id);
            listed.push(Listed {
                id: member.id,
                parent: member.parent,
                jobs: bodies
                    .into_iter()
                    .map(|body| into_job(body, &member, elsewhere))
                    .collect(),
                trigger: member.trigger,
            });
        }
        Ok(listed)
    }

    fn trigger_jobs(&self) -> &'static str {
        if self.at_least(GITLAB_19_2) {
            "trigger_jobs"
        } else {
            "bridges"
        }
    }

    async fn pipeline_jobs(
        &self,
        project: &str,
        id: u64,
        list: &str,
    ) -> Result<Vec<JobBody>, ApiError> {
        self.http
            .complete_pages(
                PAGE_SIZE,
                |page| {
                    self.project_api(
                        project,
                        &format!("/pipelines/{id}/{list}?per_page={PAGE_SIZE}&page={page}"),
                    )
                },
                |jobs: Vec<JobBody>| (jobs, None),
                |job| job.id,
            )
            .await
    }

    pub(super) async fn ci_job_log(
        &self,
        repo: &RepoRef,
        job: &Job,
        tail_bytes: Option<u64>,
    ) -> Result<(String, bool), ApiError> {
        let Some(id) = job.job_id else {
            return Err(ApiError::Unavailable {
                reason: format!(
                    "{} has no log: it only starts another pipeline, or stands for one",
                    job.name
                ),
            });
        };
        let project = job
            .url
            .as_deref()
            .and_then(|u| self.project_of(u))
            .unwrap_or_else(|| repo.full_name());
        // GitLab documents no way to ask for just the end, so a tail is cut
        // once it arrives.
        let max = tail_bytes.map_or(MAX_LOG_BYTES, |n| (n as usize).max(MIN_TAIL_LOG_BYTES));
        let url = self.project_api(&project, &format!("/jobs/{id}/trace"));
        match self.http.get_text_tail(&url, None, max).await {
            Err(ApiError::NotFound { .. }) => Err(ApiError::Unavailable {
                reason: format!(
                    "GitLab has no log for {}: it hasn't started, was skipped, or its log was erased",
                    job.name
                ),
            }),
            Ok((text, partial)) => Ok((clean(&text), partial)),
            Err(e) => Err(e),
        }
    }
}

fn into_job(body: JobBody, member: &Member, elsewhere: bool) -> Job {
    let state = job_state(&body.status);
    let optional = member.optional(&body, state);
    let finished = body.finished_at.filter(|_| state.is_final());
    Job {
        name: member.name(&body.name),
        state,
        // A trigger job has no log and no page of its own.
        job_id: (!body.is_trigger).then_some(body.id),
        task_id: None,
        duration_seconds: ci::seconds_between(body.started_at.as_deref(), finished.as_deref()),
        started_at: body.started_at,
        finished_at: finished,
        optional,
        source: Source::Jobs,
        url: elsewhere.then_some(body.web_url).filter(|u| !u.is_empty()),
        steps: Vec::new(),
    }
}

/// A log without what only GitLab's web page reads: colours, the marks
/// that fold sections, and the stream each timestamped line came from.
fn clean(log: &str) -> String {
    static MARKS: OnceLock<Regex> = OnceLock::new();
    static STREAM: OnceLock<Regex> = OnceLock::new();
    let marks = MARKS.get_or_init(|| {
        Regex::new(r"section_(?:start|end):\d+:[^\r\n]*\r|\x1b\[[0-9;?]*[A-Za-z]")
            .expect("static regex")
    });
    let stream = STREAM.get_or_init(|| {
        Regex::new(r"(?m)^(\d{4}-\d{2}-\d{2}T[\d:.]+Z) [0-9a-f]{2}[OE][+ ]?").expect("static regex")
    });
    let unmarked = marks.replace_all(log, "");
    stream.replace_all(&unmarked, "$1 ").into_owned()
}
