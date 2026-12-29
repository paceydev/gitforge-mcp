//! Reading what a graph is made from: workflow files at a commit, and the
//! dependencies a CI system reports for a run.

use std::collections::HashMap;

use super::workflow::{self, Plan};
use super::{JobNeeds, Known};
use crate::ci::Run;
use crate::context::Session;
use crate::external;
use crate::forge::Forge;
use crate::tools::{ToolError, local_git};
use crate::version::ForgeKind;

/// The hex digits of a SHA-1.
const SHA1_CHARS: usize = 40;
/// Reusable workflows read for one workflow.
const MAX_FILES: usize = 30;
/// The event whose workflow file comes from the base branch, not from the
/// commit the run is for.
const BASE_BRANCH_EVENT: &str = "pull_request_target";

/// Where a forge looks for workflow files; it uses the first directory the
/// commit has. Empty where workflows aren't files of this kind.
pub fn workflow_dirs(kind: ForgeKind) -> &'static [&'static str] {
    match kind {
        ForgeKind::Github => &[".github/workflows"],
        ForgeKind::Gitea => &[".gitea/workflows", ".github/workflows"],
        ForgeKind::Forgejo => &[
            ".forgejo/workflows",
            ".gitea/workflows",
            ".github/workflows",
        ],
        ForgeKind::Gitlab => &[],
    }
}

fn is_workflow(path: &str) -> bool {
    path.ends_with(".yml") || path.ends_with(".yaml")
}

/// A commit's full name. Anything else could reach git as an option.
fn is_commit(sha: &str) -> bool {
    sha.len() >= SHA1_CHARS && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn checked(sha: &str) -> Result<&str, ToolError> {
    if is_commit(sha) {
        Ok(sha)
    } else {
        Err(ToolError(format!("{sha:?} isn't a full commit sha")))
    }
}

/// The paths of the workflow files at commit `sha` (all 40 characters).
/// The checkout is asked first: a commit it has needs no request.
pub async fn workflows(session: &Session, sha: &str) -> Result<Vec<String>, ToolError> {
    let sha = checked(sha)?;
    for dir in workflow_dirs(session.forge.server().kind) {
        let tree = format!("{dir}/");
        let mut found: Vec<String> = match local_git(
            session,
            &["ls-tree", "--name-only", "--full-tree", sha, &tree],
        )
        .await
        {
            Some(list) if !list.is_empty() => list.lines().map(str::to_owned).collect(),
            _ => session.forge.repo_dir(&session.repo, dir, sha).await?,
        };
        found.retain(|path| is_workflow(path));
        if !found.is_empty() {
            found.sort();
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

async fn file(session: &Session, sha: &str, path: &str) -> Result<Option<String>, ToolError> {
    let sha = checked(sha)?;
    let object = format!("{sha}:{path}");
    match local_git(session, &["show", "--end-of-options", &object]).await {
        Some(text) => Ok(Some(text)),
        None => Ok(session.forge.repo_file(&session.repo, path, sha).await?),
    }
}

/// What the workflow at `path` declares at commit `sha`.
pub async fn plan(session: &Session, sha: &str, path: &str) -> Result<Plan, ToolError> {
    let text = file(session, sha, path)
        .await?
        .ok_or_else(|| ToolError(format!("there is no {path} at this commit")))?;
    let mut files: HashMap<String, String> = HashMap::new();
    let mut wanted = workflow::local_calls(&text);
    while let Some(next) = wanted.pop() {
        if files.contains_key(&next) || files.len() >= MAX_FILES {
            continue;
        }
        if let Some(called) = file(session, sha, &next).await? {
            wanted.extend(workflow::local_calls(&called));
            files.insert(next, called);
        }
    }
    workflow::plan(&text, &files).map_err(|e| ToolError(format!("{path} can't be drawn: {e}")))
}

/// What is known of `run`'s dependencies, and why if that is nothing.
pub async fn known(session: &Session, run: &Run) -> (Known, Option<String>) {
    let nothing = |why: String| (Known::Nothing, Some(why));
    match reported(session, run).await {
        Ok(Reported::Needs(needs)) => return (Known::Reported(needs), None),
        Ok(Reported::Silent(why)) => return nothing(why),
        Ok(Reported::InFile) => {}
        Err(e) => return nothing(format!("The jobs' dependencies couldn't be read: {}", e.0)),
    }
    let found = match workflows(session, &run.sha).await {
        Ok(paths) => paths
            .into_iter()
            .find(|p| p.rsplit('/').next() == Some(run.workflow.as_str())),
        Err(e) => return nothing(format!("The workflow file couldn't be read: {}", e.0)),
    };
    let Some(path) = found else {
        return nothing(format!(
            "The commit has no workflow file named {}, so the jobs' dependencies aren't known.",
            run.workflow
        ));
    };
    match plan(session, &run.sha, &path).await {
        Ok(mut plan) => {
            if run.event == BASE_BRANCH_EVENT {
                plan.notices.push(format!(
                    "A {BASE_BRANCH_EVENT} run uses the base branch's workflow file; this is the one at the run's commit, which may differ."
                ));
            }
            (Known::File(plan), None)
        }
        Err(e) => nothing(format!("The jobs' dependencies aren't known: {}", e.0)),
    }
}

/// Whether `run`'s dependencies come from the system that ran it, for the
/// jobs it has made so far, rather than from a file that can't change.
pub fn is_reported(session: &Session, run: &Run) -> bool {
    run.external.is_some() || workflow_dirs(session.forge.server().kind).is_empty()
}

enum Reported {
    Needs(Vec<JobNeeds>),
    /// The CI system doesn't say, for this reason.
    Silent(String),
    /// The forge doesn't say, but the workflow file does.
    InFile,
}

async fn reported(session: &Session, run: &Run) -> Result<Reported, ToolError> {
    if let Some(system) = &run.external {
        return match external::provider_for(&session.providers, run) {
            Some((provider, number)) => Ok(match provider.job_needs(number).await? {
                Ok(needs) => Reported::Needs(needs),
                Err(why) => Reported::Silent(why),
            }),
            None => Ok(Reported::Silent(format!(
                "{system} reports to the forge through commit statuses, which don't say what each job waits for."
            ))),
        };
    }
    Ok(match session.forge.job_needs(&session.repo, run).await? {
        Some(needs) => Reported::Needs(needs),
        None => Reported::InFile,
    })
}
