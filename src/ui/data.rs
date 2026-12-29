//! What the page asks for: a commit's runs and workflow files, a run or a
//! workflow file as a graph, a workflow's recent runs, and a job's log.
//!
//! Everything goes through the same session, selection and capability
//! checks as the tools, and is read-only.

use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::replies::Replies;
use crate::capability::Feature;
use crate::ci::{self, Job, Run, RunsOf};
use crate::context::Session;
use crate::forge::Forge;
use crate::graph::{self, Graph, Group, Known, source};
use crate::logs::Cut;
use crate::run_ref::{self, Purpose, RunRef};
use crate::server::GitforgeServer;
use crate::tools::{self, Target, ToolError};

/// How long a reply is kept while its run is going, and once it is over (a
/// rerun can start it again).
const GOING: Duration = Duration::from_secs(4);
const OVER: Duration = Duration::from_secs(30);
/// How long a refusal is kept: enough not to repeat it for every tab.
const REFUSED: Duration = Duration::from_secs(3);
/// How long a run's dependencies are kept: the file at a commit can't
/// change. When they couldn't be read, it is worth asking again sooner.
const KNOWN: Duration = Duration::from_secs(3600);
const NOT_KNOWN: Duration = Duration::from_secs(60);
/// How long an estimate is kept.
const ESTIMATE: Duration = Duration::from_secs(20);
const LOG_LINES: usize = 2000;
const RECENT_RUNS: usize = 20;

type Reply<T> = Result<T, ToolError>;

/// A run and its graph, as last read.
struct Snapshot {
    run: Run,
    graph: Graph,
    finished: bool,
}

pub struct Data {
    server: GitforgeServer,
    values: Replies<Result<Value, String>>,
    runs: Replies<Result<Arc<Snapshot>, String>>,
    known: Replies<(Known, Option<String>)>,
    /// The past runs each unfinished run is compared with.
    histories: Replies<Arc<Mutex<tools::Histories>>>,
}

/// Which run the page means.
pub enum RunId {
    /// The forge's own, by run number or full address.
    Named(RunRef),
    /// One that CI outside the forge reported for a commit.
    Outside { sha: String, system: String },
}

/// How much of a run's graph to draw.
pub enum View {
    Whole,
    /// The jobs of each group as one, but for the job with the key `keep`.
    Grouped {
        groups: Vec<Group>,
        keep: Option<String>,
    },
}

impl RunId {
    /// For the page to send back. `sha` is the commit `run` was found by: its
    /// CI system may name another.
    fn of(run: &Run, sha: &str) -> Value {
        match &run.external {
            None => json!({ "run": run.number }),
            Some(system) => json!({ "sha": sha, "system": system }),
        }
    }

    fn key(&self) -> String {
        match self {
            RunId::Named(named) => named.to_string(),
            RunId::Outside { sha, system } => format!("{sha} {system}"),
        }
    }
}

fn kept<T>(reply: Reply<T>, keep: Duration) -> (Result<T, String>, Duration) {
    match reply {
        Ok(value) => (Ok(value), keep),
        Err(ToolError(why)) => (Err(why), REFUSED),
    }
}

fn is_over(run: &Run) -> bool {
    run.state.is_final() && !run.jobs.iter().any(Job::is_unfinished)
}

/// A run as the page lists it: without its jobs, but with how to ask for
/// it and a line on how it went.
fn listed(run: &Run, sha: &str) -> Value {
    let mut value = serde_json::to_value(run).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("jobs");
        fields.insert("id".into(), RunId::of(run, sha));
        if !run.jobs.is_empty() {
            let summary = ci::summarize(std::slice::from_ref(run));
            fields.insert("summary".into(), summary.into());
        }
    }
    value
}

impl Data {
    pub fn new(server: GitforgeServer) -> Self {
        Data {
            server,
            values: Replies::new(),
            runs: Replies::new(),
            known: Replies::new(),
            histories: Replies::new(),
        }
    }

    /// The session, if CI can be read here at all.
    async fn session(&self) -> Reply<Arc<Session>> {
        let session = self.server.session_for_cli().await.map_err(ToolError)?;
        self.server.offers("ci_status").await.map_err(ToolError)?;
        Ok(session)
    }

    pub async fn context(&self) -> Reply<Value> {
        let session = self.server.session_for_cli().await.map_err(ToolError)?;
        Ok(json!({
            "repository": session.info.full_name,
            "host": session.repo.host,
            "forge": session.forge.server().kind.to_string(),
            "default_branch": session.info.default_branch,
            "has_checkout": session.dir.is_some(),
        }))
    }

    /// The runs of a commit, and the workflow files it has.
    pub async fn commit(&self, target: Target) -> Reply<Value> {
        let key = format!(
            "commit {:?} {:?} {:?}",
            target.sha, target.branch, target.run
        );
        self.values
            .get(key, || async {
                let read = self.read_commit(&target).await;
                let going = matches!(&read, Ok((_, true)));
                kept(read.map(|(v, _)| v), if going { GOING } else { OVER })
            })
            .await
            .map_err(ToolError)
    }

    async fn read_commit(&self, target: &Target) -> Reply<(Value, bool)> {
        let session = self.session().await?;
        let found = tools::select(&session, target, Purpose::Read).await?;
        let mut notes = found.notes;
        let workflows = match &found.sha {
            Some(sha) => source::workflows(&session, sha).await.unwrap_or_else(|e| {
                notes.push(format!("The workflow files couldn't be listed: {}", e.0));
                Vec::new()
            }),
            None => Vec::new(),
        };
        // An empty commit may still be about to get its runs.
        let going = found.runs.is_empty() || !found.runs.iter().all(is_over);
        // Keep explicit addresses usable even outside the forge's run-number search window.
        let runs = found
            .runs
            .iter()
            .map(|r| {
                let mut entry = listed(r, found.sha.as_deref().unwrap_or(&r.sha));
                if let Some(named @ RunRef::Address(_)) = &target.run
                    && r.external.is_none()
                {
                    entry["id"] = json!({ "run": named.to_string() });
                }
                entry
            })
            .collect::<Vec<_>>();
        let value = json!({
            "label": found.label,
            "sha": found.sha,
            "notes": notes,
            "runs": runs,
            "workflows": workflows,
            "previews": !source::workflow_dirs(session.forge.server().kind).is_empty(),
            "finished": !going,
        });
        Ok((value, going))
    }

    async fn run(&self, session: &Session, id: &RunId) -> Reply<Run> {
        let found = match id {
            RunId::Named(RunRef::Number(n)) => run_ref::run_by_number(session, *n).await?,
            RunId::Named(named) => Some(run_ref::find(session, named, Purpose::Read).await?.0),
            RunId::Outside { sha, system } => tools::runs_for(session, sha)
                .await?
                .into_iter()
                .find(|r| r.external.as_ref() == Some(system)),
        };
        found.ok_or_else(|| ToolError(format!("there is no run {} any more", id.key())))
    }

    async fn snapshot(&self, id: &RunId) -> Reply<Arc<Snapshot>> {
        self.runs
            .get(id.key(), || async {
                let read = self.read_run(id).await;
                let over = matches!(&read, Ok(s) if s.finished);
                kept(read.map(Arc::new), if over { OVER } else { GOING })
            })
            .await
            .map_err(ToolError)
    }

    async fn read_run(&self, id: &RunId) -> Reply<Snapshot> {
        let session = self.session().await?;
        let run = self.run(&session, id).await?;
        let finished = is_over(&run);
        // A system that reports dependencies does so for the jobs it has
        // made so far, so new ones mean asking again.
        let jobs = if source::is_reported(&session, &run) {
            run.jobs.len()
        } else {
            0
        };
        let key = format!("{} {:?} {} {jobs}", id.key(), run.attempt, run.sha);
        let (known, missing) = self
            .known
            .get(key, || async {
                let found = source::known(&session, &run).await;
                let keep = if found.1.is_none() { KNOWN } else { NOT_KNOWN };
                (found, keep)
            })
            .await;
        let mut graph = graph::of_run(&run.jobs, known, finished);
        graph.notices.extend(missing);
        Ok(Snapshot {
            run,
            graph,
            finished,
        })
    }

    /// When an unfinished run will likely end, going by past ones. Apart from
    /// `graph`, because reading those can take a while.
    pub async fn estimate(&self, id: &RunId) -> Reply<Value> {
        self.values
            .get(format!("estimate {}", id.key()), || async {
                kept(self.read_estimate(id).await, ESTIMATE)
            })
            .await
            .map_err(ToolError)
    }

    async fn read_estimate(&self, id: &RunId) -> Reply<Value> {
        let session = self.session().await?;
        let snapshot = self.snapshot(id).await?;
        let run = &snapshot.run;
        let histories = self
            .histories
            .get(format!("{} {:?}", id.key(), run.attempt), || async {
                (Arc::default(), KNOWN)
            })
            .await;
        let mut histories = histories.lock().await;
        let etas = tools::estimates(&session, std::slice::from_ref(run), &mut histories).await;
        Ok(json!({ "estimate": etas.first() }))
    }

    pub async fn graph(&self, id: &RunId, view: &View) -> Reply<Value> {
        let session = self.session().await?;
        let snapshot = self.snapshot(id).await?;
        let graph = match view {
            View::Whole => snapshot.graph.clone(),
            View::Grouped { groups, keep } => {
                graph::grouped(&snapshot.graph, groups, keep.as_deref())
            }
        };
        Ok(json!({
            "run": listed(&snapshot.run, &snapshot.run.sha),
            "graph": graph,
            "finished": snapshot.finished,
            "logs": tools::available_for(&session, &snapshot.run, Feature::CiLogs),
        }))
    }

    /// The graph a workflow file declares at a commit. Nothing in it ran.
    pub async fn preview(&self, sha: String, path: String) -> Reply<Value> {
        self.values
            .get(format!("preview {sha} {path}"), || async {
                kept(self.read_preview(&sha, &path).await, OVER)
            })
            .await
            .map_err(ToolError)
    }

    async fn read_preview(&self, sha: &str, path: &str) -> Reply<Value> {
        let session = self.session().await?;
        if !source::workflows(&session, sha)
            .await?
            .iter()
            .any(|p| p == path)
        {
            return Err(ToolError(format!(
                "there is no workflow {path} at this commit"
            )));
        }
        let plan = source::plan(&session, sha, path).await?;
        Ok(json!({
            "preview": { "path": path, "sha": sha, "name": plan.name },
            "graph": graph::preview(plan),
            "finished": true,
            "logs": false,
        }))
    }

    /// Recent runs of the same workflow, for the same event and branch.
    pub async fn recent(&self, named: RunRef) -> Reply<Value> {
        let id = RunId::Named(named);
        let snapshot = self.snapshot(&id).await?;
        self.values
            .get(format!("recent {}", id.key()), || async {
                kept(self.read_recent(&snapshot.run).await, OVER)
            })
            .await
            .map_err(ToolError)
    }

    async fn read_recent(&self, run: &Run) -> Reply<Value> {
        let session = self.session().await?;
        let of = RunsOf::run(run);
        let mut runs = session
            .forge
            .recent_runs(&session.repo, of, 1, None)
            .await?;
        runs.truncate(RECENT_RUNS);
        Ok(json!({
            "of": of.to_string(),
            "runs": runs.iter().map(|r| listed(r, &r.sha)).collect::<Vec<_>>(),
        }))
    }

    /// The end of the log of the job drawn as `node`.
    pub async fn log(&self, id: &RunId, node: &str) -> Reply<Value> {
        let session = self.session().await?;
        let snapshot = self.snapshot(id).await?;
        if !tools::available_for(&session, &snapshot.run, Feature::CiLogs) {
            return Err(ToolError(
                "logs can't be read here; `gitforge-mcp context` says why under ci_logs".into(),
            ));
        }
        let job = snapshot
            .graph
            .nodes
            .iter()
            .position(|n| n.key == node)
            .and_then(|n| snapshot.graph.listed[n])
            .and_then(|n| snapshot.run.jobs.get(n))
            .ok_or_else(|| ToolError("the run doesn't list that job".into()))?;
        let how = Cut {
            tail: Some(LOG_LINES),
            grep: None,
            timestamps: false,
        };
        let mut reply = tools::read_log(&session, &snapshot.run, job, &how).await?;
        if let Some(why) = reply["log"]["error"].as_str() {
            return Err(ToolError(why.to_owned()));
        }
        if let Some(text) = reply["log"]["text"].as_str() {
            reply["log"]["text"] = plain(text).into();
        }
        Ok(reply)
    }
}

/// A log without terminal colours and other escape sequences.
fn plain(text: &str) -> String {
    static ESCAPES: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    ESCAPES
        .get_or_init(|| {
            Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[@-_]|[\x00-\x08\x0b-\x1f\x7f]")
                .expect("static regex")
        })
        .replace_all(text, "")
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_lose_their_colours_and_keep_their_text() {
        assert_eq!(
            plain(
                "\x1b[1;31merror\x1b[0m: \x1b]8;;https://example.com\x07link\x1b]8;;\x07\n\tnext"
            ),
            "error: link\n\tnext"
        );
    }
}
