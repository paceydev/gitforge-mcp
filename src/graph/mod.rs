//! A CI run as a graph: its jobs, and which waits for which.
//!
//! The jobs and their states come from the run (`ci::Job`), whatever forge
//! or CI system ran it. What each waits for comes from the workflow file
//! (GitHub, Gitea and Forgejo list jobs without it) or from the CI system's
//! own API (GitLab, Woodpecker). The two are matched by the jobs' names. A
//! job that matches nothing, or could be more than one, is drawn without
//! edges and says so.

pub mod layout;
mod matrix;
mod names;
pub mod source;
mod summary;
pub mod workflow;

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::ci::{Job, Source, State, Step};
use layout::{Edge, Point};
pub use summary::{Group, grouped};
use workflow::{Declared, Kind, Plan};

/// Where the dependencies came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dependencies {
    WorkflowFile,
    /// The forge or CI system reports them for the run.
    Reported,
    /// Nothing says them.
    Unknown,
}

/// What a CI system's own API says one job waits for, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobNeeds {
    pub job: String,
    pub needs: Vec<String>,
}

/// What is known about a run's dependencies.
#[derive(Debug, Clone)]
pub enum Known {
    File(Plan),
    Reported(Vec<JobNeeds>),
    Nothing,
}

#[derive(Debug, Clone, Serialize)]
pub struct Node {
    /// The same job's key in every refresh.
    pub key: String,
    pub name: String,
    /// `None` while no run lists the job.
    pub state: Option<State>,
    /// Whether what it waits for is known.
    pub needs_known: bool,
    pub optional: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub steps: Vec<Step>,
    /// The jobs this one stands for, by name, when it is a group.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    pub at: Point,
}

#[derive(Debug, Clone, Serialize)]
pub struct Graph {
    pub dependencies: Dependencies,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub width: f64,
    pub height: f64,
    /// What is missing, in words.
    pub notices: Vec<String>,
    /// The index in the run's job list of each node's job.
    #[serde(skip)]
    pub listed: Vec<Option<usize>>,
}

const NOT_LISTED_YET: &str = "The workflow file declares it, but the run doesn't list it yet.";
const NEVER_LISTED: &str =
    "The workflow file declares it, but the run finished without listing it.";
const UNMATCHED: &str =
    "It matches no single job in the workflow file, so what it waits for isn't known.";
const SOME_UNLISTED: &str =
    "The run is still going, but the forge doesn't list every job until a runner takes it.";
const UNREPORTED: &str = "The CI system doesn't say what it waits for.";

impl Node {
    fn listed(key: String, job: &Job) -> Self {
        Node {
            key,
            name: job.name.clone(),
            state: Some(job.state),
            needs_known: true,
            optional: job.optional,
            note: None,
            started_at: job.started_at.clone(),
            duration_seconds: job.duration_seconds,
            url: job.url.clone(),
            steps: job.steps.clone(),
            members: Vec::new(),
            at: Point::default(),
        }
    }

    fn declared(job: &Declared, note: Option<&str>) -> Self {
        Node {
            key: job.key.clone(),
            name: shown_name(job),
            state: None,
            needs_known: true,
            optional: false,
            note: note.map(str::to_owned),
            started_at: None,
            duration_seconds: None,
            url: None,
            steps: Vec::new(),
            members: Vec::new(),
            at: Point::default(),
        }
    }

    /// The listed job that a declared one turned out to be.
    fn of_declared(declared: &Declared, live: &Job) -> Self {
        let key = match declared.kind {
            Kind::Several => format!("{}={}", declared.key, live.name),
            Kind::Job | Kind::Unexpanded => declared.key.clone(),
        };
        Node {
            note: declared.note.map(str::to_owned),
            ..Node::listed(key, live)
        }
    }

    fn unknown_unless(self, known: bool, why: &str) -> Self {
        if known { self } else { self.unknown(why) }
    }

    fn unknown(mut self, why: &str) -> Self {
        self.needs_known = false;
        self.note = Some(why.to_owned());
        self
    }
}

/// The name to show before a run lists the job: one with nothing left open
/// if there is one.
fn shown_name(job: &Declared) -> String {
    job.names
        .iter()
        .find(|n| n.is_exact())
        .or(job.names.first())
        .map(ToString::to_string)
        .unwrap_or_else(|| job.key.clone())
}

/// Jobs and edges before they have places.
#[derive(Default)]
struct Drawing {
    nodes: Vec<Node>,
    listed: Vec<Option<usize>>,
    edges: Vec<(usize, usize)>,
    notices: Vec<String>,
}

impl Drawing {
    fn add(&mut self, node: Node, listed: Option<usize>) -> usize {
        self.nodes.push(node);
        self.listed.push(listed);
        self.nodes.len() - 1
    }

    fn finish(mut self, dependencies: Dependencies) -> Graph {
        let found = layout::layout(self.nodes.len(), &self.edges);
        for (node, at) in self.nodes.iter_mut().zip(found.places) {
            node.at = at;
        }
        Graph {
            dependencies,
            nodes: self.nodes,
            edges: found.edges,
            width: found.width,
            height: found.height,
            notices: self.notices,
            listed: self.listed,
        }
    }
}

/// The graph a workflow file declares, before anything runs.
pub fn preview(plan: Plan) -> Graph {
    let shown: Vec<usize> = (0..plan.jobs.len())
        .filter(|n| plan.jobs[*n].kind != Kind::Unexpanded)
        .collect();
    let at: HashMap<usize, usize> = shown.iter().enumerate().map(|(at, n)| (*n, at)).collect();
    let mut drawing = Drawing {
        nodes: shown
            .iter()
            .map(|n| Node::declared(&plan.jobs[*n], plan.jobs[*n].note))
            .collect(),
        listed: vec![None; shown.len()],
        ..Drawing::default()
    };
    drawing.edges = plan
        .edges
        .iter()
        .filter_map(|(a, b)| Some((*at.get(a)?, *at.get(b)?)))
        .collect();
    drawing.notices = plan.notices;
    drawing.finish(Dependencies::WorkflowFile)
}

/// The graph of a run: its `jobs`, joined by what is `known`. `finished`
/// says whether the run will list any more.
pub fn of_run(jobs: &[Job], known: Known, finished: bool) -> Graph {
    // A stand-in for jobs nobody lists yet isn't a job.
    let listed: Vec<Listed> = jobs
        .iter()
        .enumerate()
        .filter(|(_, job)| job.source != Source::Run)
        .collect();
    let unlisted = (listed.len() < jobs.len()).then(|| SOME_UNLISTED.to_owned());
    let (mut drawing, dependencies) = joined(&listed, known, finished);
    drawing.notices.extend(unlisted);
    drawing.finish(dependencies)
}

/// A run's job and its index in the run's list.
type Listed<'a> = (usize, &'a Job);

fn joined(listed: &[Listed], known: Known, finished: bool) -> (Drawing, Dependencies) {
    match known {
        Known::File(plan) => (
            from_file(listed, plan, finished),
            Dependencies::WorkflowFile,
        ),
        Known::Reported(needs) => (from_report(listed, &needs), Dependencies::Reported),
        Known::Nothing => (from_report(listed, &[]), Dependencies::Unknown),
    }
}

/// Which declared job each listed one is. `None` for one that fits none, or
/// more than one.
fn matched(listed: &[Listed], plan: &Plan) -> Vec<Option<usize>> {
    let mut taken = HashSet::new();
    listed
        .iter()
        .map(|(_, job)| {
            let fitting = |exact: bool| {
                let mut fit = plan.jobs.iter().enumerate().filter(|(_, declared)| {
                    declared
                        .names
                        .iter()
                        .any(|name| name.is_exact() == exact && name.matches(&job.name))
                });
                match (fit.next(), fit.next()) {
                    (None, _) => None,
                    (Some((n, _)), None) => Some(Some(n)),
                    // Two jobs with one name can't be told apart.
                    (Some(_), Some(_)) => Some(None),
                }
            };
            let found = fitting(true).or_else(|| fitting(false)).flatten()?;
            let again = !taken.insert(found) && plan.jobs[found].kind != Kind::Several;
            (!again).then_some(found)
        })
        .collect()
}

fn from_file(listed: &[Listed], plan: Plan, finished: bool) -> Drawing {
    let matches = matched(listed, &plan);
    let lives = by_declared(listed, &matches, plan.jobs.len());
    let replaced = replaced(&plan, &lives);
    let missing = if finished {
        NEVER_LISTED
    } else {
        NOT_LISTED_YET
    };
    let mut drawing = Drawing::default();
    let drawn: Vec<Vec<usize>> = plan
        .jobs
        .iter()
        .enumerate()
        .map(|(n, job)| {
            let absent = (!replaced.contains(&n)).then_some(missing);
            drawing.add_declared(job, &lives[n], absent)
        })
        .collect();
    drawing.join(&plan.edges, &drawn);
    drawing.notices = plan.notices;
    drawing.add_unmatched(listed, &matches);
    drawing
}

/// The listed jobs that each declared one turned out to be.
fn by_declared<'a>(
    listed: &[Listed<'a>],
    matches: &[Option<usize>],
    declared: usize,
) -> Vec<Vec<Listed<'a>>> {
    let mut lives = vec![Vec::new(); declared];
    for (found, job) in matches.iter().zip(listed) {
        if let Some(n) = found {
            lives[*n].push(*job);
        }
    }
    lives
}

/// The declared jobs that one listed in their place stands for.
fn replaced(plan: &Plan, lives: &[Vec<Listed>]) -> HashSet<usize> {
    plan.jobs
        .iter()
        .zip(lives)
        .filter(|(job, lives)| job.kind == Kind::Unexpanded && !lives.is_empty())
        .flat_map(|(job, _)| job.replaces.iter().copied())
        .collect()
}

impl Drawing {
    /// Draws a declared job as the listed ones it turned out to be, or else
    /// as missing with the reason `absent`. A stand-in for others isn't
    /// missing.
    fn add_declared(
        &mut self,
        job: &Declared,
        lives: &[Listed],
        absent: Option<&str>,
    ) -> Vec<usize> {
        let ghost = absent.filter(|_| lives.is_empty() && job.kind != Kind::Unexpanded);
        lives
            .iter()
            .map(|(index, live)| (Node::of_declared(job, live), Some(*index)))
            .chain(ghost.map(|why| (Node::declared(job, Some(why)), None)))
            .map(|(node, index)| self.add(node, index))
            .collect()
    }

    /// Joins every job drawn for one declared job to every one drawn for
    /// the other.
    fn join(&mut self, edges: &[(usize, usize)], drawn: &[Vec<usize>]) {
        for (before, after) in edges {
            for from in &drawn[*before] {
                self.edges
                    .extend(drawn[*after].iter().map(|to| (*from, *to)));
            }
        }
    }

    fn add_unmatched(&mut self, listed: &[Listed], matches: &[Option<usize>]) {
        let mut keys = Keys::default();
        let before = self.nodes.len();
        for ((index, job), _) in listed.iter().zip(matches).filter(|(_, m)| m.is_none()) {
            let node = Node::listed(keys.next(&job.name), job).unknown(UNMATCHED);
            self.add(node, Some(*index));
        }
        let count = self.nodes.len() - before;
        self.notices.extend((count > 0).then(|| {
            format!(
                "{count} of the run's {} jobs can't be matched to the workflow file, so they are drawn without dependencies.",
                listed.len()
            )
        }));
    }
}

fn from_report(listed: &[Listed], needs: &[JobNeeds]) -> Drawing {
    let mut keys = Keys::default();
    let said: HashSet<&str> = needs.iter().map(|n| n.job.as_str()).collect();
    let silent = listed
        .iter()
        .filter(|(_, job)| !said.contains(job.name.as_str()))
        .count();
    let notice = (silent > 0 && !needs.is_empty()).then(|| {
        format!(
            "The CI system doesn't say what {silent} of the run's {} jobs wait for.",
            listed.len()
        )
    });
    Drawing {
        nodes: listed
            .iter()
            .map(|(_, job)| {
                Node::listed(keys.next(&job.name), job)
                    .unknown_unless(said.contains(job.name.as_str()), UNREPORTED)
            })
            .collect(),
        listed: listed.iter().map(|(index, _)| Some(*index)).collect(),
        edges: edges_by_name(listed, needs),
        notices: notice.into_iter().collect(),
    }
}

/// The reported needs between listed jobs, by where they are in the list.
fn edges_by_name(listed: &[Listed], needs: &[JobNeeds]) -> Vec<(usize, usize)> {
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, (_, job)) in listed.iter().enumerate() {
        by_name.entry(&job.name).or_default().push(at);
    }
    let named = |name: &str| by_name.get(name).cloned().unwrap_or_default();
    needs
        .iter()
        .flat_map(|job| job.needs.iter().map(move |need| (need, &job.job)))
        .flat_map(|(need, job)| {
            let after = named(job);
            named(need)
                .into_iter()
                .flat_map(move |from| after.clone().into_iter().map(move |to| (from, to)))
        })
        .collect()
}

/// Keys for jobs known only by name; a repeated name is numbered.
#[derive(Default)]
struct Keys(HashMap<String, usize>);

impl Keys {
    fn next(&mut self, name: &str) -> String {
        let seen = self.0.entry(name.to_owned()).or_insert(0);
        *seen += 1;
        format!("job:{name}#{seen}")
    }
}

#[cfg(test)]
mod tests;
