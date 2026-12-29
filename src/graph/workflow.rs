//! What a workflow file declares: its jobs, one per matrix combination and
//! per job of a reusable workflow in the same repository, and what each
//! waits for.
//!
//! The file says more than a run's job list (`needs`) and less (a matrix
//! can be computed while the run goes). What it can't say stays marked as
//! not known; nothing is made up to fill the graph.

use std::collections::HashMap;

use serde_json::Value;

use super::matrix::{self, Combination, Matrix};
use super::names::{self, Name};

/// Reusable workflows call each other at most this deep, as on GitHub.
const MAX_DEPTH: usize = 10;
/// Jobs drawn for one workflow; a file that declares more is refused.
const MAX_JOBS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Exactly one job of the run.
    Job,
    /// Any number of jobs: a matrix the run computes, or a reusable
    /// workflow this can't read.
    Several,
    /// One job in place of `Declared::replaces`: a matrix or a reusable
    /// workflow that was skipped is listed once, under its plain name.
    Unexpanded,
}

/// A job the file declares.
#[derive(Debug, Clone)]
pub struct Declared {
    /// Stable across refreshes: the job's id, its place in the matrix, and
    /// the same of whatever called it.
    pub key: String,
    /// What the forge may list it as; the first is shown until it does.
    pub names: Vec<Name>,
    pub kind: Kind,
    pub replaces: Vec<usize>,
    /// Why there may be more jobs than the one drawn.
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub name: Option<String>,
    pub jobs: Vec<Declared>,
    /// Pairs of indexes into `jobs`: the second waits for the first.
    pub edges: Vec<(usize, usize)>,
    pub notices: Vec<String>,
}

struct Job {
    id: String,
    template: String,
    needs: Vec<String>,
    matrix: Matrix,
    uses: Option<String>,
}

/// Where a job's edges start and end once it is expanded.
#[derive(Default, Clone)]
struct Ends {
    first: Vec<usize>,
    last: Vec<usize>,
}

impl Ends {
    /// Adds a job that is both first and last.
    fn add(&mut self, job: usize) {
        self.first.push(job);
        self.last.push(job);
    }
}

fn parse(text: &str) -> Result<Value, String> {
    serde_saphyr::from_str(text).map_err(|e| {
        let whole = e.to_string();
        whole.lines().next().unwrap_or_default().trim().to_owned()
    })
}

fn jobs_of(workflow: &Value) -> Result<Vec<Job>, String> {
    let jobs = workflow
        .get("jobs")
        .and_then(Value::as_object)
        .ok_or("it has no `jobs`")?;
    Ok(jobs
        .iter()
        .map(|(id, body)| Job {
            id: id.clone(),
            template: text_of(body.get("name")).unwrap_or_else(|| id.clone()),
            needs: list_of(body.get("needs")),
            matrix: matrix::expand(body.get("strategy")),
            uses: text_of(body.get("uses")),
        })
        .collect())
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `needs: a` or `needs: [a, b]`.
fn list_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(many)) => many
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// The path of a reusable workflow in the same repository.
fn local_path(uses: &str) -> Option<&str> {
    uses.strip_prefix("./")
}

/// The reusable workflows in the same repository that `text` calls.
pub fn local_calls(text: &str) -> Vec<String> {
    let Ok(jobs) = parse(text).and_then(|w| jobs_of(&w)) else {
        return Vec::new();
    };
    jobs.iter()
        .filter_map(|j| local_path(j.uses.as_deref()?).map(str::to_owned))
        .collect()
}

/// The plan `text` declares. `files` has the reusable workflows it calls,
/// by path; one that is missing is drawn as a single job.
pub fn plan(text: &str, files: &HashMap<String, String>) -> Result<Plan, String> {
    let workflow = parse(text)?;
    let mut builder = Builder {
        files,
        plan: Plan {
            name: text_of(workflow.get("name")),
            ..Plan::default()
        },
    };
    let caller = Caller {
        key: String::new(),
        names: Vec::new(),
        depth: 0,
    };
    builder.add_jobs(&workflow, &caller)?;
    let Builder { mut plan, .. } = builder;
    plan.edges.sort_unstable();
    plan.edges.dedup();
    plan.notices.sort_unstable();
    plan.notices.dedup();
    Ok(plan)
}

/// The job that called the workflow being read; empty at the top.
struct Caller {
    key: String,
    names: Vec<Name>,
    depth: usize,
}

impl Caller {
    fn key(&self, id: &str) -> String {
        if self.key.is_empty() {
            id.to_owned()
        } else {
            format!("{}/{id}", self.key)
        }
    }

    fn names(&self, own: Vec<Name>) -> Vec<Name> {
        if self.names.is_empty() {
            return own;
        }
        self.names
            .iter()
            .flat_map(|caller| own.iter().map(|name| name.under(caller)))
            .collect()
    }
}

struct Builder<'a> {
    files: &'a HashMap<String, String>,
    plan: Plan,
}

impl Builder<'_> {
    fn add_jobs(&mut self, workflow: &Value, caller: &Caller) -> Result<Ends, String> {
        let jobs = jobs_of(workflow)?;
        let mut ends: HashMap<&str, Ends> = HashMap::new();
        for job in &jobs {
            ends.insert(&job.id, self.add_job(job, caller)?);
        }
        let mut whole = Ends::default();
        for job in &jobs {
            let here = &ends[job.id.as_str()];
            for need in &job.needs {
                match ends.get(need.as_str()) {
                    Some(before) => self.connect(&before.last, &here.first),
                    None => self.plan.notices.push(format!(
                        "{} needs {need}, which the workflow file doesn't have.",
                        caller.key(&job.id)
                    )),
                }
            }
            if job.needs.is_empty() {
                whole.first.extend(&here.first);
            }
            if !jobs.iter().any(|j| j.needs.contains(&job.id)) {
                whole.last.extend(&here.last);
            }
        }
        Ok(whole)
    }

    fn connect(&mut self, before: &[usize], after: &[usize]) {
        for from in before {
            self.plan.edges.extend(after.iter().map(|to| (*from, *to)));
        }
    }

    /// Adds every job `job` stands for.
    fn add_job(&mut self, job: &Job, caller: &Caller) -> Result<Ends, String> {
        let start = self.plan.jobs.len();
        let key = caller.key(&job.id);
        let mut ends = Ends::default();
        match &job.matrix {
            Matrix::None => {
                let own = vec![names::filled(&job.template, &Combination::new())];
                self.add_one(job, caller, (key.clone(), own), &mut ends)?;
            }
            Matrix::Known(combinations) => {
                for (n, values) in combinations.iter().enumerate() {
                    let own = names::of_combination(&job.template, values);
                    self.add_one(job, caller, (format!("{key}[{n}]"), own), &mut ends)?;
                }
            }
            Matrix::Computed => {
                let note = "The run works out this matrix, so its jobs aren't known until then.";
                let own = vec![names::of_computed(&job.template)];
                let at = self.push(key.clone(), caller.names(own), Kind::Several, Some(note))?;
                ends.add(at);
            }
        }
        let is_read = job
            .uses
            .as_deref()
            .is_some_and(|uses| self.called(uses, caller).is_some());
        if job.matrix != Matrix::None || is_read {
            self.add_unexpanded(job, caller, start, &mut ends)?;
        }
        Ok(ends)
    }

    /// The text of the reusable workflow `uses` names, if it is read here.
    fn called(&self, uses: &str, caller: &Caller) -> Option<&str> {
        local_path(uses)
            .filter(|_| caller.depth < MAX_DEPTH)
            .and_then(|path| self.files.get(path))
            .map(String::as_str)
    }

    /// Adds one job, or the jobs of the reusable workflow it calls.
    fn add_one(
        &mut self,
        job: &Job,
        caller: &Caller,
        (key, own): (String, Vec<Name>),
        ends: &mut Ends,
    ) -> Result<(), String> {
        let names = caller.names(own);
        let Some(uses) = &job.uses else {
            let at = self.push(key, names, Kind::Job, None)?;
            ends.add(at);
            return Ok(());
        };
        if let Some(text) = self.called(uses, caller) {
            let inner = Caller {
                key,
                names,
                depth: caller.depth + 1,
            };
            let workflow = parse(text)?;
            let added = self.add_jobs(&workflow, &inner)?;
            ends.first.extend(added.first);
            ends.last.extend(added.last);
            return Ok(());
        }
        let note = "It runs a reusable workflow that isn't read here, so what its jobs wait for among themselves isn't known.";
        let any_job = names::filled("${{ job }}", &Combination::new());
        let listed = names.iter().map(|caller| any_job.under(caller)).collect();
        let at = self.push(key, listed, Kind::Several, Some(note))?;
        // Until its jobs are listed it is drawn under its own name.
        self.plan.jobs[at].names.extend(names);
        ends.add(at);
        Ok(())
    }

    fn add_unexpanded(
        &mut self,
        job: &Job,
        caller: &Caller,
        start: usize,
        ends: &mut Ends,
    ) -> Result<(), String> {
        let replaces: Vec<usize> = (start..self.plan.jobs.len()).collect();
        let mut plain = vec![Name::text(&job.template)];
        if job.template != job.id {
            plain.push(Name::text(&job.id));
        }
        let key = format!("{}[]", caller.key(&job.id));
        let at = self.push(key, caller.names(plain), Kind::Unexpanded, None)?;
        self.plan.jobs[at].replaces = replaces;
        ends.add(at);
        Ok(())
    }

    fn push(
        &mut self,
        key: String,
        names: Vec<Name>,
        kind: Kind,
        note: Option<&'static str>,
    ) -> Result<usize, String> {
        if self.plan.jobs.len() >= MAX_JOBS {
            return Err(format!("it declares more than {MAX_JOBS} jobs"));
        }
        self.plan.jobs.push(Declared {
            key,
            names,
            kind,
            replaces: Vec::new(),
            note,
        });
        Ok(self.plan.jobs.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Plan {
        plan(text, &HashMap::new()).unwrap()
    }

    /// The edges by key, leaving out the stand-ins for skipped jobs.
    fn edges(plan: &Plan) -> Vec<String> {
        let shown = |i: usize| (plan.jobs[i].kind != Kind::Unexpanded).then(|| &plan.jobs[i].key);
        plan.edges
            .iter()
            .filter_map(|(a, b)| Some(format!("{} > {}", shown(*a)?, shown(*b)?)))
            .collect()
    }

    #[test]
    fn needs_become_edges_between_every_matrix_job() {
        let found = read(
            "name: CI\non: push\njobs:\n  lint:\n    runs-on: x\n  test:\n    needs: lint\n    strategy:\n      matrix:\n        n: [1, 2]\n  done:\n    needs: [lint, test]\n",
        );
        assert_eq!(found.name.as_deref(), Some("CI"));
        assert_eq!(
            edges(&found),
            [
                "lint > test[0]",
                "lint > test[1]",
                "lint > done",
                "test[0] > done",
                "test[1] > done"
            ]
        );
        assert!(found.notices.is_empty());
    }

    #[test]
    fn a_need_the_file_lacks_is_said_not_drawn() {
        let found = read("jobs:\n  a:\n    needs: [gone]\n");
        assert!(found.edges.is_empty());
        assert_eq!(
            found.notices,
            ["a needs gone, which the workflow file doesn't have."]
        );
    }

    const CALLER: &str = "jobs:\n  plan:\n    runs-on: x\n  build:\n    needs: plan\n    uses: ./.github/workflows/build.yml\n  ship:\n    needs: build\n";
    const CALLED: &str =
        "jobs:\n  compile:\n    runs-on: x\n  sign:\n    needs: compile\n    runs-on: x\n";

    #[test]
    fn a_reusable_workflow_in_the_repository_is_read() {
        let path = ".github/workflows/build.yml";
        assert_eq!(local_calls(CALLER), [path]);
        let files = HashMap::from([(path.to_owned(), CALLED.to_owned())]);
        let found = plan(CALLER, &files).unwrap();
        assert_eq!(
            edges(&found),
            [
                "plan > build/compile",
                "build/compile > build/sign",
                "build/sign > ship"
            ]
        );
        assert!(found.jobs[1].names[0].matches("build / compile"));
    }

    #[test]
    fn one_that_cant_be_read_is_a_single_open_job() {
        let found = read(CALLER);
        let build = &found.jobs[1];
        assert_eq!((build.kind, build.note.is_some()), (Kind::Several, true));
        assert!(build.names[0].matches("build / anything"));
        assert!(!build.names[0].matches("rebuild / anything"));
        assert!(build.names[1].matches("build"));
    }

    #[test]
    fn workflows_that_call_each_other_forever_end() {
        let itself = "jobs:\n  again:\n    uses: ./w.yml\n";
        let files = HashMap::from([("w.yml".to_owned(), itself.to_owned())]);
        assert!(plan(itself, &files).unwrap().jobs.len() <= MAX_DEPTH + 1);
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_graph() {
        assert!(plan("jobs: [", &HashMap::new()).is_err());
        assert_eq!(
            plan("name: x\n", &HashMap::new()).unwrap_err(),
            "it has no `jobs`"
        );
    }
}
