//! The real binary against a fake Gitea whose runs have ids and numbers
//! that overlap: which run a number or an address names, and that a write
//! never reaches a run the caller may not have meant.

mod common;

use common::forge::{TOKEN, fake_gitea, one_commit, token_env};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Each run's id and number. 2127 is only an id and 1778 only a number; 40
/// is one run's id and another's number; 12 is only a number.
const RUNS: &[(u64, u64)] = &[(2127, 1778), (95, 40), (40, 12)];

/// What the forge's run addresses end in.
#[derive(Clone, Copy, PartialEq)]
enum Ends {
    /// Gitea 1.26 and later.
    InId,
    /// Gitea before 1.26.
    InNumber,
}

fn address(forge: &MockServer, n: u64) -> String {
    format!("{}/acme/widgets/actions/runs/{n}", forge.uri())
}

/// A Gitea with `RUNS`, each going on, all of which can be cancelled.
async fn gitea(ends: Ends) -> MockServer {
    let forge = fake_gitea("28.5.0").await;
    let api = "/api/v1/repos/acme/widgets/actions/runs";
    let mut list = Vec::new();
    for &(id, number) in RUNS {
        let last = if ends == Ends::InId { id } else { number };
        let run = json!({
            "id": id, "run_number": number, "head_sha": "a".repeat(40), "head_branch": "main",
            "event": "push", "status": "in_progress", "path": "ci.yml@refs/heads/main",
            "html_url": address(&forge, last)
        });
        let job = json!({ "id": id * 10, "name": "build", "status": "in_progress" });
        for (at, body) in [
            (format!("{api}/{id}"), run.clone()),
            (
                format!("{api}/{id}/jobs"),
                json!({ "total_count": 1, "jobs": [job] }),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&forge)
                .await;
        }
        Mock::given(method("POST"))
            .and(path(format!("{api}/{id}/cancel")))
            .respond_with(ResponseTemplate::new(204))
            .mount(&forge)
            .await;
        list.push(run);
    }
    Mock::given(method("GET"))
        .and(path(api))
        .respond_with(move |req: &wiremock::Request| {
            let first = !req.url.query_pairs().any(|(k, v)| k == "page" && v != "1");
            let runs = if first { list.clone() } else { Vec::new() };
            ResponseTemplate::new(200)
                .set_body_json(json!({ "total_count": list.len(), "workflow_runs": runs }))
        })
        .mount(&forge)
        .await;
    forge
}

struct Server {
    client: common::Client,
    forge: MockServer,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start(ends: Ends) -> Self {
        let forge = gitea(ends).await;
        let dir = tempfile::tempdir().unwrap();
        common::git_checkout(dir.path(), &format!("{}/acme/widgets.git", forge.uri()));
        let var = token_env(&forge);
        let client = common::start(dir.path(), &[(var.as_str(), TOKEN)]).await;
        Server {
            client,
            forge,
            _dir: dir,
        }
    }

    async fn status(&self, run: Value) -> Result<Value, String> {
        let args = json!({ "run": run }).as_object().unwrap().clone();
        common::try_call(&self.client, "ci_status", args).await
    }

    /// The number of the run `ci_status` reads for `run`, and its notes.
    async fn reads(&self, run: Value) -> (u64, String) {
        let status = self.status(run).await.unwrap();
        assert_eq!(status["runs"][0]["jobs"][0]["name"], "build", "{status}");
        let number = status["runs"][0]["number"].as_u64().unwrap();
        assert_eq!(status["target"], format!("run {number}"));
        (number, status["notes"].to_string())
    }

    async fn cancel(&self, run: Value) -> Result<Value, String> {
        let args = json!({ "action": "cancel", "run": run })
            .as_object()
            .unwrap()
            .clone();
        common::try_call(&self.client, "ci_control", args).await
    }

    /// The ids of the runs the forge was asked to cancel, in order.
    async fn cancelled(&self) -> Vec<u64> {
        let requests = self.forge.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| {
                let path = r.url.path().trim_end_matches("/cancel");
                path.rsplit('/').next().unwrap().parse().unwrap()
            })
            .collect()
    }
}

#[tokio::test]
async fn a_number_that_is_only_a_run_number_names_that_run() {
    let server = Server::start(Ends::InId).await;
    assert_eq!(server.reads(json!(1778)).await, (1778, "[]".into()));
    let done = server.cancel(json!(1778)).await.unwrap();
    assert_eq!(done["run"], 1778, "{done}");
    assert_eq!(done["run_now"]["state"], "running", "{done}");
    assert_eq!(server.cancelled().await, [2127]);
}

#[tokio::test]
async fn a_number_that_is_only_an_id_is_an_error_naming_its_run() {
    for ends in [Ends::InId, Ends::InNumber] {
        let server = Server::start(ends).await;
        let read = server.status(json!(2127)).await.unwrap_err();
        let write = server.cancel(json!(2127)).await.unwrap_err();
        for e in [read, write] {
            assert!(e.contains("no run number 2127 in acme/widgets"), "{e}");
            assert!(e.contains("2127 is the internal id of run 1778"), "{e}");
        }
        assert!(server.cancelled().await.is_empty());

        // One that is neither gets no hint.
        let neither = server.status(json!(7)).await.unwrap_err();
        assert!(
            neither.contains("no run number 7 in acme/widgets") && !neither.contains("internal id"),
            "{neither}"
        );
    }
}

#[tokio::test]
async fn a_number_that_is_both_is_noted_when_read_and_refused_when_written() {
    let server = Server::start(Ends::InId).await;
    let (number, notes) = server.reads(json!(40)).await;
    assert_eq!(number, 40);
    assert!(
        notes.contains("40 is also the internal id of run 12"),
        "{notes}"
    );
    assert!(notes.contains(&address(&server.forge, 40)), "{notes}");

    let refused = server.cancel(json!(40)).await.unwrap_err();
    assert!(refused.contains("could mean two runs"), "{refused}");
    for own in [40, 95] {
        assert!(refused.contains(&address(&server.forge, own)), "{refused}");
    }
    assert!(server.cancelled().await.is_empty());

    // The addresses it names settle it, each way.
    for (id, number) in [(95, 40), (40, 12)] {
        let url = address(&server.forge, id);
        assert_eq!(server.cancel(json!(url)).await.unwrap()["run"], number);
    }
    assert_eq!(server.cancelled().await, [95, 40]);
}

#[tokio::test]
async fn where_addresses_end_in_the_number_a_number_is_never_ambiguous() {
    let server = Server::start(Ends::InNumber).await;
    assert_eq!(server.reads(json!(40)).await, (40, "[]".into()));
    let url = address(&server.forge, 40);
    assert_eq!(server.reads(json!(url)).await, (40, "[]".into()));
    server.cancel(json!(40)).await.unwrap();
    server.cancel(json!(url)).await.unwrap();
    assert_eq!(server.cancelled().await, [95, 95]);
}

#[tokio::test]
async fn an_address_names_the_run_whose_address_it_is() {
    let server = Server::start(Ends::InId).await;
    let at = |n| address(&server.forge, n);
    assert_eq!(server.reads(json!(at(2127))).await, (1778, "[]".into()));
    let job = format!("{}/jobs/400?check_suite_focus=true#step", at(40));
    assert_eq!(server.reads(json!(job)).await, (12, "[]".into()));

    // An address from before the forge's ended in ids: no run has it now,
    // and the run with that number is named rather than taken.
    let old = server.cancel(json!(at(12))).await.unwrap_err();
    assert!(old.contains("run number 12 has the address"), "{old}");
    assert!(old.contains(&at(40)), "{old}");

    // The same path elsewhere is another repository's run.
    let elsewhere = [
        at(40).replace("actions/runs", "-/pipelines"),
        at(40).replace("acme", "other"),
        "https://git.example.com/acme/widgets/actions/runs/40".to_owned(),
    ];
    for url in elsewhere {
        let e = server.cancel(json!(url)).await.unwrap_err();
        assert!(
            e.contains("not the address of a run in acme/widgets"),
            "{e}"
        );
    }
    assert!(server.cancelled().await.is_empty());
}

#[tokio::test]
async fn the_command_line_takes_an_address() {
    let forge = gitea(Ends::InId).await;
    let dir = tempfile::tempdir().unwrap();
    one_commit(dir.path());
    let remote = format!("{}/acme/widgets.git", forge.uri());
    common::forge::git(dir.path(), &["remote", "set-url", "origin", &remote]);
    let var = token_env(&forge);
    let wait = async |run: &str| {
        let out = common::command(dir.path(), &[(var.as_str(), TOKEN)])
            .args(["wait", "--timeout", "1", "--run", run])
            .output()
            .await
            .expect("runs");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        (out.status.code(), stdout)
    };
    let (code, out) = wait(&address(&forge, 2127)).await;
    assert_eq!(code, Some(2), "{out}");
    let result: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(result["target"], "run 1778", "{out}");
    assert_eq!(result["runs"][0]["id"], 2127, "{out}");
    assert_eq!(wait("main").await.0, Some(64));
}
