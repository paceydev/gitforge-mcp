//! What a pipeline's jobs wait for, which GitLab says only through GraphQL.
//!
//! A job with `needs` waits for those jobs alone, already one per matrix
//! combination. Any other waits for every job of the stage before its own.
//! The jobs of a child pipeline aren't included.

use serde::Deserialize;
use serde_json::json;

use super::{Gitlab, PAGE_SIZE};
use crate::ci::Run;
use crate::forge::ApiError;
use crate::graph::JobNeeds;
use crate::remote::RepoRef;

/// Pages of jobs read for one pipeline.
const MAX_PAGES: usize = 10;

const QUERY: &str = "query($project: ID!, $id: CiPipelineID!, $first: Int!, $after: String) {
  project(fullPath: $project) { pipeline(id: $id) {
    stages { nodes { name } }
    jobs(first: $first, after: $after) {
      pageInfo { hasNextPage endCursor }
      nodes { name schedulingType stage { name } needs { nodes { name } } }
    }
  } }
}";

#[derive(Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<T>,
}

#[derive(Deserialize)]
struct Named {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PipelineBody {
    stages: Option<Nodes<Named>>,
    jobs: Option<JobPage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobPage {
    page_info: PageInfo,
    nodes: Vec<JobBody>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobBody {
    name: Option<String>,
    scheduling_type: Option<String>,
    stage: Option<Named>,
    needs: Option<Nodes<Named>>,
}

impl Gitlab {
    pub(super) async fn ci_job_needs(
        &self,
        repo: &RepoRef,
        run: &Run,
    ) -> Result<Vec<JobNeeds>, ApiError> {
        let project = run
            .url
            .as_deref()
            .and_then(|u| self.project_of(u))
            .unwrap_or_else(|| repo.full_name());
        let url = format!("{}/api/graphql", self.api.trim_end_matches("/api/v4"));
        let mut stages = Vec::new();
        let mut jobs = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let variables = json!({
                "project": project, "first": PAGE_SIZE, "after": after,
                "id": format!("gid://gitlab/Ci::Pipeline/{}", run.id),
            });
            let data = self.http.graphql(&url, QUERY, variables).await?;
            let found: Option<PipelineBody> =
                serde_json::from_value(data["project"]["pipeline"].clone()).map_err(|e| {
                    ApiError::Unavailable {
                        reason: format!("GitLab's job dependencies can't be read: {e}"),
                    }
                })?;
            let Some(PipelineBody { stages: s, jobs: j }) = found else {
                return Err(ApiError::Unavailable {
                    reason:
                        "GitLab doesn't show this pipeline's job dependencies to this credential"
                            .into(),
                });
            };
            stages = names(s);
            let Some(page) = j else { break };
            jobs.extend(page.nodes);
            after = page.page_info.end_cursor;
            if !page.page_info.has_next_page {
                return Ok(needs(&stages, &jobs));
            }
        }
        Ok(needs(&stages, &jobs))
    }
}

fn names(nodes: Option<Nodes<Named>>) -> Vec<String> {
    nodes
        .map(|n| n.nodes)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|n| n.name)
        .collect()
}

fn needs(stages: &[String], jobs: &[JobBody]) -> Vec<JobNeeds> {
    let stage_of = |job: &JobBody| {
        let name = job.stage.as_ref()?.name.as_ref()?;
        stages.iter().position(|s| s == name)
    };
    let in_stage = |n: usize| {
        jobs.iter()
            .filter(move |j| stage_of(j) == Some(n))
            .filter_map(|j| j.name.clone())
            .collect::<Vec<_>>()
    };
    jobs.iter()
        .filter_map(|job| {
            let by_stage = job.scheduling_type.as_deref() == Some("stage");
            let needs = if by_stage {
                // Stages without jobs in this pipeline don't hold it up.
                (0..stage_of(job)?)
                    .rev()
                    .map(in_stage)
                    .find(|names| !names.is_empty())
                    .unwrap_or_default()
            } else {
                job.needs
                    .as_ref()?
                    .nodes
                    .iter()
                    .filter_map(|n| n.name.clone())
                    .collect()
            };
            Some(JobNeeds {
                job: job.name.clone()?,
                needs,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_come_from_the_job_or_the_stage_before() {
        let jobs: Vec<JobBody> = serde_json::from_value(json!([
            { "name": "build: [a]", "schedulingType": "stage", "stage": { "name": "build" }, "needs": { "nodes": [] } },
            { "name": "build: [b]", "schedulingType": "stage", "stage": { "name": "build" }, "needs": { "nodes": [] } },
            { "name": "lint", "schedulingType": "dag", "stage": { "name": "test" }, "needs": { "nodes": [] } },
            { "name": "unit", "schedulingType": "dag", "stage": { "name": "test" }, "needs": { "nodes": [{ "name": "build: [a]" }] } },
            { "name": "ship", "schedulingType": "stage", "stage": { "name": "deploy" }, "needs": null },
            { "name": "odd", "schedulingType": null, "stage": null, "needs": null }
        ]))
        .unwrap();
        let stages = ["build", "test", "empty", "deploy"].map(str::to_owned);
        let found: Vec<(String, Vec<String>)> = needs(&stages, &jobs)
            .into_iter()
            .map(|n| (n.job, n.needs))
            .collect();
        let expected: [(&str, &[&str]); 5] = [
            ("build: [a]", &[]),
            ("build: [b]", &[]),
            ("lint", &[]),
            ("unit", &["build: [a]"]),
            ("ship", &["lint", "unit"]),
        ];
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((job, needs), (name, waits)) in found.iter().zip(expected) {
            assert_eq!((job.as_str(), needs.len()), (name, waits.len()));
            assert!(needs.iter().eq(waits.iter()));
        }
    }
}
