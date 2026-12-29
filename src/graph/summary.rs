//! A shorter graph of the same run: its passed jobs as one, and its skipped
//! ones as another.
//!
//! A group is drawn in one place, so it may not have to be both before and
//! after a job outside it. Two rules see to that:
//!
//! - A passed job joins only if all it waited for passed too. One that ran
//!   after a failure (`if: always()`) stays outside.
//! - A skipped job joins unless it waits for a job outside the groups that
//!   itself comes after a grouped skipped job.

use super::{Drawing, Graph, Node};
use crate::ci::State;
use crate::graph::layout::Point;

/// One job alone is shorter as itself.
const FEWEST: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Passed,
    Skipped,
}

impl Group {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "passed" => Some(Group::Passed),
            "skipped" => Some(Group::Skipped),
            _ => None,
        }
    }

    fn state(self) -> State {
        match self {
            Group::Passed => State::Success,
            Group::Skipped => State::Skipped,
        }
    }

    /// The group as a job. No real job's key has this form.
    fn node(self, members: Vec<String>) -> Node {
        let name = match self {
            Group::Passed => "passed",
            Group::Skipped => "skipped",
        };
        Node {
            key: format!("group:{name}"),
            name: format!("{} jobs {name}", members.len()),
            state: Some(self.state()),
            needs_known: true,
            optional: false,
            note: None,
            started_at: None,
            duration_seconds: None,
            url: None,
            steps: Vec::new(),
            members,
            at: Point::default(),
        }
    }
}

/// `graph` with the jobs of each of `groups` as one, except the job whose key
/// is `keep`.
pub fn grouped(graph: &Graph, groups: &[Group], keep: Option<&str>) -> Graph {
    let mut inside = members(graph, keep);
    for group in [Group::Passed, Group::Skipped] {
        let size = inside.iter().filter(|g| **g == Some(group)).count();
        if size < FEWEST || !groups.contains(&group) {
            inside
                .iter_mut()
                .filter(|g| **g == Some(group))
                .for_each(|g| *g = None);
        }
    }
    let mut drawing = Drawing {
        notices: graph.notices.clone(),
        ..Drawing::default()
    };
    let mut place = vec![0; graph.nodes.len()];
    // The groups are first; the others keep their order after them.
    for group in [Group::Passed, Group::Skipped] {
        let jobs: Vec<usize> = (0..place.len())
            .filter(|n| inside[*n] == Some(group))
            .collect();
        if jobs.is_empty() {
            continue;
        }
        let names = jobs.iter().map(|n| graph.nodes[*n].name.clone()).collect();
        let at = drawing.add(group.node(names), None);
        jobs.iter().for_each(|n| place[*n] = at);
    }
    for n in (0..place.len()).filter(|n| inside[*n].is_none()) {
        place[n] = drawing.add(graph.nodes[n].clone(), graph.listed[n]);
    }
    // Those inside a group become loops, which the layout drops.
    drawing.edges = graph
        .edges
        .iter()
        .map(|e| (place[e.from], place[e.to]))
        .collect();
    drawing.finish(graph.dependencies)
}

/// What is known of a job once all it waits for has been looked at.
#[derive(Clone, Copy, Default)]
struct Seen {
    group: Option<Group>,
    /// It is in the skipped group, or comes after a job that is.
    after_skipped: bool,
    /// It comes after a job outside the groups that is `after_skipped`.
    late: bool,
}

/// The group each job can join.
fn members(graph: &Graph, keep: Option<&str>) -> Vec<Option<Group>> {
    let mut before = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        before[edge.to].push(edge.from);
    }
    // Every line goes to the right, so this is an order the jobs can run in.
    let mut order: Vec<usize> = (0..graph.nodes.len()).collect();
    order.sort_by(|a, b| graph.nodes[*a].at.x.total_cmp(&graph.nodes[*b].at.x));
    let mut seen = vec![Seen::default(); graph.nodes.len()];
    for n in order {
        let needs: Vec<Seen> = before[n].iter().map(|p| seen[*p]).collect();
        let node = &graph.nodes[n];
        let free = Some(node.key.as_str()) != keep;
        seen[n] = seen_after(&needs, node.state.filter(|_| free));
    }
    seen.iter().map(|s| s.group).collect()
}

fn seen_after(needs: &[Seen], state: Option<State>) -> Seen {
    let late = needs
        .iter()
        .any(|s| s.late || (s.group.is_none() && s.after_skipped));
    let group = if state == Some(State::Success) {
        Some(Group::Passed).filter(|g| needs.iter().all(|s| s.group == Some(*g)))
    } else if state == Some(State::Skipped) {
        (!late).then_some(Group::Skipped)
    } else {
        None
    };
    Seen {
        group,
        after_skipped: group == Some(Group::Skipped) || needs.iter().any(|s| s.after_skipped),
        late,
    }
}
