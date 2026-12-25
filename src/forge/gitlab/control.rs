//! Writes to pipelines: cancelling, retrying what failed, and starting one.
//!
//! | | endpoint |
//! |---|---|
//! | cancel | `POST pipelines/{id}/cancel`, for the pipeline, or for children still going after it |
//! | retry what failed | `POST pipelines/{id}/retry`, for each pipeline with failures of its own |
//! | start | `POST pipeline` with a `ref`, and `inputs` from 18.1 |
//!
//! GitLab has no way to run a whole pipeline again: a retry runs only the
//! jobs that failed or were cancelled, those allowed to fail among them.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::Gitlab;
use super::ci::WORKFLOW;
use super::jobs::Listed;
use super::write::refused;
use crate::ci::{self, Dispatched, Job, Run};
use crate::forge::ApiError;
use crate::remote::RepoRef;
use crate::version::GITLAB_18_1;

#[derive(Deserialize)]
struct Started {
    id: u64,
    web_url: Option<String>,
}

impl Gitlab {
    /// The answer is a success whatever became of it: the caller reads the
    /// run again.
    pub(super) async fn ci_cancel(&self, repo: &RepoRef, run: &Run) -> Result<(), ApiError> {
        let project = self.project_of_run(repo, run);
        let mut going = to_cancel(&self.family(&project, run, false).await?);
        if going.is_empty() {
            going.push(run.id);
        }
        for id in going {
            let url = self.project_api(&project, &format!("/pipelines/{id}/cancel"));
            self.http.post_json(&url, &json!({})).await?;
        }
        Ok(())
    }

    pub(super) async fn ci_retry(
        &self,
        repo: &RepoRef,
        run: &Run,
        failed_only: bool,
    ) -> Result<Vec<String>, ApiError> {
        if !failed_only {
            return Err(refused(
                repo,
                "GitLab can't run a whole pipeline again: use rerun_failed, or dispatch a new one"
                    .into(),
            ));
        }
        ci::failed_jobs(run).map_err(|message| refused(repo, message))?;
        let project = self.project_of_run(repo, run);
        let family = self.family(&project, run, false).await?;
        let plan = to_retry(&family);
        if plan.is_empty() {
            return Err(refused(
                repo,
                format!(
                    "no job of pipeline {} failed, so a retry has nothing to run: its configuration or CI \
                     outside GitLab did",
                    run.number
                ),
            ));
        }
        let mut done = Vec::new();
        for (id, names) in plan {
            let url = self.project_api(&project, &format!("/pipelines/{id}/retry"));
            match self.http.post_json(&url, &json!({})).await {
                Ok(_) => done.extend(names),
                Err(e) if done.is_empty() => return Err(e),
                Err(e) => {
                    return Err(refused(
                        repo,
                        format!(
                            "retried {}, but not {}: {e}",
                            done.join(", "),
                            names.join(", ")
                        ),
                    ));
                }
            }
        }
        Ok(done)
    }

    /// Starts a pipeline on `git_ref`. `inputs` are the configuration's own
    /// inputs, or before 18.1, which has none, CI/CD variables.
    pub(super) async fn ci_start(
        &self,
        repo: &RepoRef,
        workflow: &str,
        git_ref: &str,
        inputs: &Map<String, Value>,
    ) -> Result<Dispatched, ApiError> {
        if workflow != WORKFLOW {
            return Err(refused(
                repo,
                format!(
                    "GitLab has no workflow {workflow}: a pipeline runs all of {WORKFLOW}, so leave `workflow` out"
                ),
            ));
        }
        let mut body = json!({ "ref": git_ref });
        if !inputs.is_empty() {
            if self.at_least(GITLAB_18_1) {
                body["inputs"] = json!(inputs);
            } else {
                body["variables"] = inputs.iter().map(variable).collect();
            }
        }
        let started = self
            .http
            .post_json(&self.project_api(&repo.full_name(), "/pipeline"), &body)
            .await?;
        // It has started: a reply that can't be read isn't a failure.
        let started: Option<Started> = started.and_then(|v| serde_json::from_value(v).ok());
        Ok(started.map_or_else(Dispatched::default, |s| Dispatched {
            run_id: Some(s.id),
            run_number: Some(s.id),
            url: s.web_url,
        }))
    }
}

fn variable((key, value): (&String, &Value)) -> Value {
    let value = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    json!({ "key": key, "value": value })
}

/// Which pipelines of `family` to cancel. Cancelling one cancels those
/// under it, but GitLab does nothing for one that has finished, even with
/// a child still going.
fn to_cancel(family: &[Listed]) -> Vec<u64> {
    let mut covered: Vec<u64> = Vec::new();
    let mut going = Vec::new();
    for listed in family {
        if listed.parent.is_some_and(|p| covered.contains(&p)) {
            covered.push(listed.id);
        } else if listed.jobs.iter().any(Job::is_unfinished) {
            covered.push(listed.id);
            going.push(listed.id);
        }
    }
    going
}

/// Which pipelines of `family` to retry, and the jobs that failed in each.
///
/// A trigger job that failed because its child did needs no retry of its
/// own: retrying the child sets it going again. But retrying the pipeline
/// it is in for another job's sake starts a new child, so the old one is
/// left alone.
fn to_retry(family: &[Listed]) -> Vec<(u64, Vec<String>)> {
    let failures = |of: &Listed| of.jobs.iter().any(Job::is_failure);
    let mut retried: Vec<(u64, Vec<String>)> = Vec::new();
    let mut replaced: Vec<u64> = Vec::new();
    // A child always comes after its parent.
    for listed in family {
        let children: Vec<&Listed> = family
            .iter()
            .filter(|c| c.parent == Some(listed.id))
            .collect();
        if replaced.contains(&listed.id) {
            replaced.extend(children.iter().map(|c| c.id));
            continue;
        }
        let blames_a_child = |job: &Job| {
            children
                .iter()
                .any(|c| c.trigger.as_ref() == Some(&job.name) && failures(c))
        };
        let own: Vec<String> = listed
            .jobs
            .iter()
            .filter(|j| j.is_failure() && !blames_a_child(j))
            .map(|j| j.name.clone())
            .collect();
        if own.is_empty() {
            continue;
        }
        let failed_triggers = children.iter().filter(|c| {
            listed
                .jobs
                .iter()
                .any(|j| j.state.is_failed() && c.trigger.as_ref() == Some(&j.name))
        });
        replaced.extend(failed_triggers.map(|c| c.id));
        retried.push((listed.id, own));
    }
    retried
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci::{Source, State};

    fn listed(id: u64, started_by: Option<(u64, &str)>, jobs: &[(&str, State)]) -> Listed {
        Listed {
            id,
            parent: started_by.map(|(parent, _)| parent),
            trigger: started_by.map(|(_, name)| name.to_owned()),
            jobs: jobs
                .iter()
                .map(|(name, state)| Job {
                    name: (*name).into(),
                    state: *state,
                    job_id: None,
                    task_id: None,
                    started_at: None,
                    finished_at: None,
                    duration_seconds: None,
                    optional: false,
                    source: Source::Jobs,
                    url: None,
                    steps: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn only_the_pipelines_with_failures_of_their_own_are_retried() {
        use State::*;
        let child = listed(2, Some((1, "service")), &[("service / unit", Failure)]);
        let ids = |family: &[Listed]| -> Vec<u64> {
            to_retry(family).into_iter().map(|(id, _)| id).collect()
        };
        // The trigger depends on the child, so it failed with it.
        let blamed = listed(1, None, &[("build", Success), ("service", Failure)]);
        assert_eq!(ids(&[blamed, child.clone()]), [2]);
        // It doesn't, and the parent has a failure of its own.
        let both = listed(1, None, &[("build", Failure), ("service", Success)]);
        assert_eq!(ids(&[both, child.clone()]), [1, 2]);
        // Retrying the parent starts the child afresh.
        let restarted = listed(1, None, &[("build", Failure), ("service", Failure)]);
        assert_eq!(ids(&[restarted, child]), [1]);
    }

    #[test]
    fn a_child_is_cancelled_with_its_parent_or_by_itself_once_that_has_finished() {
        use State::*;
        let child = listed(2, Some((1, "service")), &[("service / unit", Running)]);
        let going = listed(1, None, &[("build", Running), ("service", Success)]);
        assert_eq!(to_cancel(&[going, child.clone()]), [1]);
        let finished = listed(1, None, &[("build", Success), ("service", Success)]);
        assert_eq!(to_cancel(&[finished, child]), [2]);
    }
}
