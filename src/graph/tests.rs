use super::*;

const SHARDS: &str = include_str!("../../tests/fixtures/workflows/shards.yml");
const FORK_JOIN: &str = include_str!("../../tests/fixtures/workflows/fork-join.yml");

fn plan(text: &str) -> Plan {
    workflow::plan(text, &HashMap::new()).unwrap()
}

fn job(name: &str, state: State) -> Job {
    Job {
        name: name.into(),
        state,
        job_id: Some(1),
        task_id: None,
        started_at: None,
        finished_at: None,
        duration_seconds: None,
        optional: false,
        source: Source::Jobs,
        url: None,
        steps: Vec::new(),
    }
}

/// Every edge as "from > to", by name.
fn edges(graph: &Graph) -> Vec<String> {
    let name = |n: usize| graph.nodes[n].name.as_str();
    graph
        .edges
        .iter()
        .map(|e| format!("{} > {}", name(e.from), name(e.to)))
        .collect()
}

fn node<'a>(graph: &'a Graph, name: &str) -> &'a Node {
    graph.nodes.iter().find(|n| n.name == name).unwrap()
}

/// A run listing every job the plan declares, all in `state`.
fn all_listed(plan: &Plan, state: State) -> Vec<Job> {
    preview(plan.clone())
        .nodes
        .iter()
        .map(|n| job(&n.name, state))
        .collect()
}

#[test]
fn the_large_fixture_has_the_shape_it_stands_for() {
    let found = preview(plan(SHARDS));
    assert_eq!((found.nodes.len(), found.edges.len()), (56, 217));
    let shards = found
        .nodes
        .iter()
        .filter(|n| n.name.starts_with("test ("))
        .count();
    assert_eq!(shards, 4);
    assert!(found.notices.is_empty(), "{:?}", found.notices);
    assert!(found.nodes.iter().all(|n| n.state.is_none()));
    assert!(found.edges.iter().any(|e| e.implied));
}

#[test]
fn a_fork_and_join_is_drawn_from_the_file() {
    let found = preview(plan(FORK_JOIN));
    assert_eq!(
        edges(&found),
        [
            "prepare > lint",
            "prepare > unit tests",
            "prepare > build",
            "lint > publish",
            "unit tests > publish",
            "build > publish"
        ]
    );
}

#[test]
fn a_refresh_changes_states_and_nothing_else() {
    let plan = plan(SHARDS);
    let mut jobs = all_listed(&plan, State::Waiting);
    let before = of_run(&jobs, Known::File(plan.clone()), false);
    for (n, job) in jobs.iter_mut().enumerate() {
        job.state = [State::Success, State::Running, State::Failure][n % 3];
        job.job_id = Some(n as u64 + 100);
    }
    jobs.reverse();
    let after = of_run(&jobs, Known::File(plan.clone()), false);
    // Nor does a run that lists only some of its jobs so far.
    jobs.truncate(20);
    let early = of_run(&jobs, Known::File(plan), false);
    let places = |g: &Graph| -> Vec<(String, Point)> {
        g.nodes.iter().map(|n| (n.key.clone(), n.at)).collect()
    };
    assert_eq!(places(&before), places(&after));
    assert_eq!(places(&before), places(&early));
    assert_eq!(before.edges, early.edges);
    assert_eq!(early.nodes.iter().filter(|n| n.state.is_none()).count(), 36);
}

#[test]
fn a_job_not_listed_yet_says_so() {
    let jobs = [job("prepare", State::Running)];
    let going = of_run(&jobs, Known::File(plan(FORK_JOIN)), false);
    assert_eq!(
        node(&going, "publish").note.as_deref(),
        Some(NOT_LISTED_YET)
    );
    let over = of_run(&jobs, Known::File(plan(FORK_JOIN)), true);
    assert_eq!(node(&over, "publish").note.as_deref(), Some(NEVER_LISTED));
}

#[test]
fn a_job_the_file_doesnt_have_gets_no_edges() {
    let jobs = [
        job("prepare", State::Success),
        job("mystery", State::Running),
    ];
    let found = of_run(&jobs, Known::File(plan(FORK_JOIN)), false);
    let mystery = node(&found, "mystery");
    assert!(!mystery.needs_known);
    assert!(!edges(&found).iter().any(|e| e.contains("mystery")));
    assert_eq!(found.notices.len(), 1, "{:?}", found.notices);
}

#[test]
fn jobs_that_share_a_name_are_not_guessed_apart() {
    let text = "jobs:\n  first:\n    name: same\n  a:\n    needs: first\n    name: same\n";
    let found = of_run(
        &[job("same", State::Success)],
        Known::File(plan(text)),
        true,
    );
    let listed: Vec<&Node> = found.nodes.iter().filter(|n| n.state.is_some()).collect();
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].needs_known);
}

const MATRIX: &str = "jobs:\n  a:\n    runs-on: x\n  m:\n    needs: a\n    strategy:\n      matrix:\n        n: [1, 2]\n  z:\n    needs: m\n";

#[test]
fn a_skipped_matrix_is_one_job_in_place_of_its_jobs() {
    let jobs = [
        job("a", State::Failure),
        job("m", State::Skipped),
        job("z", State::Skipped),
    ];
    let found = of_run(&jobs, Known::File(plan(MATRIX)), true);
    assert_eq!(found.nodes.len(), 3);
    assert_eq!(edges(&found), ["a > m", "m > z"]);
}

#[test]
fn a_computed_matrix_grows_when_the_run_lists_its_jobs() {
    let text = MATRIX.replace("[1, 2]", "${{ fromJSON(needs.a.outputs.n) }}");
    let before = of_run(&[job("a", State::Running)], Known::File(plan(&text)), false);
    assert_eq!(edges(&before), ["a > m (…)", "m (…) > z"]);
    let jobs = [
        job("a", State::Success),
        job("m (7)", State::Running),
        job("m (8)", State::Waiting),
    ];
    let after = of_run(&jobs, Known::File(plan(&text)), false);
    assert_eq!(
        edges(&after),
        ["a > m (7)", "a > m (8)", "m (7) > z", "m (8) > z"]
    );
}

#[test]
fn reported_needs_join_jobs_by_name() {
    let needs = |job: &str, needs: &[&str]| JobNeeds {
        job: job.into(),
        needs: needs.iter().map(|n| (*n).into()).collect(),
    };
    let jobs = [
        job("build", State::Success),
        job("test", State::Running),
        job("child / x", State::Running),
    ];
    let known = Known::Reported(vec![needs("build", &[]), needs("test", &["build", "gone"])]);
    let found = of_run(&jobs, known, false);
    assert_eq!(edges(&found), ["build > test"]);
    assert_eq!(found.dependencies, Dependencies::Reported);
    assert!(!node(&found, "child / x").needs_known);
    assert_eq!(found.notices.len(), 1);
}

#[test]
fn nothing_known_draws_the_jobs_alone() {
    let mut placeholder = job("(jobs not yet listed)", State::Waiting);
    placeholder.source = Source::Run;
    let jobs = [job("ci", State::Running), placeholder];
    let found = of_run(&jobs, Known::Nothing, false);
    assert_eq!((found.nodes.len(), found.edges.len()), (1, 0));
    assert_eq!(found.dependencies, Dependencies::Unknown);
    assert!(!found.nodes[0].needs_known);
    assert_eq!(found.notices.len(), 1);
}

const BOTH: &[Group] = &[Group::Passed, Group::Skipped];

/// fork-join.yml's run with these states for prepare, lint, unit tests,
/// build and publish.
fn fork_join(states: [State; 5]) -> Graph {
    let names = ["prepare", "lint", "unit tests", "build", "publish"];
    let jobs: Vec<Job> = names.iter().zip(states).map(|(n, s)| job(n, s)).collect();
    of_run(&jobs, Known::File(plan(FORK_JOIN)), false)
}

#[test]
fn passed_jobs_become_one_that_names_them() {
    use State::{Running, Success, Waiting};
    let whole = fork_join([Success, Success, Success, Running, Waiting]);
    let short = grouped(&whole, BOTH, None);
    assert_eq!(short.nodes[0].members, ["prepare", "lint", "unit tests"]);
    assert_eq!(
        edges(&short),
        [
            "3 jobs passed > build",
            "3 jobs passed > publish",
            "build > publish"
        ]
    );
    assert_eq!(short.edges.iter().filter(|e| e.implied).count(), 1);
    // The jobs still outside are the same ones, with their own logs.
    let index = whole.nodes.iter().position(|n| n.name == "build").unwrap();
    assert_eq!(short.nodes[1].key, whole.nodes[index].key);
    assert_eq!(short.listed[1], whole.listed[index]);

    let over = grouped(&fork_join([Success; 5]), BOTH, None);
    assert_eq!((over.nodes.len(), over.edges.len()), (1, 0));
}

#[test]
fn a_job_that_passed_after_a_failure_stays_after_it() {
    use State::{Failure, Success};
    let whole = fork_join([Success, Failure, Success, Success, Success]);
    let short = grouped(&whole, BOTH, None);
    assert_eq!(short.nodes[0].members, ["prepare", "unit tests", "build"]);
    assert_eq!(
        edges(&short),
        [
            "3 jobs passed > lint",
            "3 jobs passed > publish",
            "lint > publish"
        ]
    );
}

#[test]
fn the_job_being_read_and_what_waits_for_it_stay_out_of_the_group() {
    let whole = fork_join([State::Success; 5]);
    let lint = &node(&whole, "lint").key;
    let short = grouped(&whole, BOTH, Some(lint));
    assert_eq!(short.nodes[0].members, ["prepare", "unit tests", "build"]);
    assert!(short.nodes.iter().any(|n| &n.key == lint));
}

#[test]
fn one_passed_job_is_not_a_group() {
    use State::{Running, Success, Waiting};
    let whole = fork_join([Success, Running, Running, Running, Waiting]);
    assert_eq!(edges(&grouped(&whole, BOTH, None)), edges(&whole));
}

#[test]
fn skipped_jobs_are_a_group_of_their_own() {
    use State::{Skipped, Success};
    let whole = fork_join([Success, Skipped, Success, Success, Skipped]);
    let short = grouped(&whole, BOTH, None);
    assert_eq!(short.nodes[0].members, ["prepare", "unit tests", "build"]);
    assert_eq!(short.nodes[1].members, ["lint", "publish"]);
    assert_eq!(edges(&short), ["3 jobs passed > 2 jobs skipped"]);

    let skipped = grouped(&whole, &[Group::Skipped], None);
    assert_eq!(skipped.nodes.len(), 4);
    assert_eq!(skipped.nodes[0].members, ["lint", "publish"]);
}

#[test]
fn a_skipped_job_after_a_job_that_follows_the_group_stays_out() {
    use State::{Failure, Skipped, Success};
    let of = |states: [State; 4]| {
        let text = "jobs:\n  one: {}\n  two: {}\n  report: {needs: [one, two], if: always()}\n  last: {needs: report}\n";
        let jobs: Vec<Job> = ["one", "two", "report", "last"]
            .iter()
            .zip(states)
            .map(|(n, s)| job(n, s))
            .collect();
        let whole = of_run(&jobs, Known::File(plan(text)), true);
        grouped(&whole, BOTH, None)
    };
    for middle in [Failure, Success] {
        let short = of([Skipped, Skipped, middle, Skipped]);
        assert_eq!(edges(&short), ["2 jobs skipped > report", "report > last"]);
    }
    // With nothing between them, all are in it.
    let short = of([Skipped; 4]);
    assert_eq!((short.nodes.len(), short.edges.len()), (1, 0));
}
