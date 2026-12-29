//! Reviews of a merge request.
//!
//! GitLab has no review as one thing. An approval, a reviewer's state and a
//! thread are separate, and none names the others:
//!
//! - **Approvals** are who approves now; one withdrawn is gone. When it was
//!   given is only known on newer servers, and on which commit never.
//! - **A reviewer's state** says whether they asked for changes, or haven't
//!   reviewed yet.
//! - **Threads** are the comments someone can resolve, on a line of the
//!   diff or on the merge request as a whole. Each author's are put
//!   together as one review. Plain comments and GitLab's own notes ("added
//!   2 commits") are not reviews, and are left out.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::pulls::Username;
use super::{Gitlab, PAGE_SIZE};
use crate::forge::ApiError;
use crate::pulls::{self, Review, ReviewComment, ReviewState};
use crate::remote::RepoRef;

#[derive(Deserialize, Default)]
struct Approvals {
    #[serde(default)]
    approved_by: Vec<Approval>,
}

#[derive(Deserialize)]
struct Approval {
    user: Username,
    approved_at: Option<String>,
}

#[derive(Deserialize)]
struct Reviewer {
    user: Username,
    #[serde(default)]
    state: String,
}

#[derive(Deserialize)]
struct Discussion {
    #[serde(default)]
    notes: Vec<Note>,
}

#[derive(Deserialize)]
struct Note {
    id: u64,
    #[serde(default)]
    body: String,
    author: Option<Username>,
    created_at: Option<String>,
    #[serde(default)]
    system: bool,
    #[serde(default)]
    resolvable: bool,
    #[serde(default)]
    resolved: bool,
    resolved_by: Option<Username>,
    position: Option<Position>,
}

/// Where in the diff a note is. An added line has only a new number, a
/// removed one only an old number.
#[derive(Deserialize, Default)]
struct Position {
    new_path: Option<String>,
    old_path: Option<String>,
    new_line: Option<u64>,
    old_line: Option<u64>,
}

impl Gitlab {
    pub(super) async fn pulls_reviews(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<Vec<Review>, ApiError> {
        let at = |path: &str| {
            self.project_api(
                &repo.full_name(),
                &format!("/merge_requests/{number}{path}"),
            )
        };
        let discussions: Vec<Discussion> = self
            .http
            .complete_pages(
                PAGE_SIZE,
                |page| at(&format!("/discussions?per_page={PAGE_SIZE}&page={page}")),
                |list: Vec<Discussion>| (list, None),
                |d| d.notes.first().map_or(0, |n| n.id),
            )
            .await?;
        let approvals: Approvals = self.http.get_json(&at("/approvals")).await?;
        let reviewers: Vec<Reviewer> = self
            .http
            .get_json(&at(&format!("/reviewers?per_page={PAGE_SIZE}")))
            .await?;
        Ok(assemble(discussions, approvals, reviewers))
    }
}

impl Note {
    fn into_comment(self) -> ReviewComment {
        let position = self.position.unwrap_or_default();
        let old_side = position.new_line.is_none() && position.old_line.is_some();
        ReviewComment {
            id: self.id,
            path: if old_side {
                position.old_path.or(position.new_path)
            } else {
                position.new_path.or(position.old_path)
            }
            .unwrap_or_default(),
            line: position.new_line.or(position.old_line),
            old_side,
            author: self.author.map(|u| u.username).unwrap_or_default(),
            body: pulls::cut_text(self.body.trim(), pulls::REVIEW_TEXT_LIMIT),
            diff_hunk: String::new(),
            // A push can resolve a thread by itself, with no one to name.
            resolved_by: self.resolved.then(|| {
                self.resolved_by
                    .map_or_else(|| "someone".to_owned(), |u| u.username)
            }),
        }
    }
}

/// A review per author of threads, then where each reviewer stands now:
/// numbered after every thread, since it is the latest word.
fn assemble(
    discussions: Vec<Discussion>,
    approvals: Approvals,
    reviewers: Vec<Reviewer>,
) -> Vec<Review> {
    let mut by_author: BTreeMap<String, Review> = BTreeMap::new();
    let notes = discussions.into_iter().flat_map(|d| d.notes);
    for note in notes.filter(|n| n.resolvable && !n.system) {
        let written = note.created_at.clone();
        let comment = note.into_comment();
        by_author
            .entry(comment.author.clone())
            .or_insert_with(|| {
                let first = review(comment.id, comment.author.clone(), ReviewState::Comment);
                Review {
                    submitted_at: written,
                    ..first
                }
            })
            .comments
            .push(comment);
    }
    let mut reviews: Vec<Review> = by_author.into_values().collect();
    let after = reviews.iter().map(|r| r.id).max().unwrap_or(0);
    let approved = approvals
        .approved_by
        .into_iter()
        .map(|a| (a.user.username, ReviewState::Approved, a.approved_at));
    let asked = reviewers.into_iter().filter_map(|r| {
        let state = match r.state.as_str() {
            "requested_changes" => ReviewState::RequestChanges,
            "unreviewed" => ReviewState::ReviewRequested,
            _ => return None,
        };
        Some((r.user.username, state, None))
    });
    for (id, (who, state, at)) in (after + 1..).zip(approved.chain(asked)) {
        reviews.push(Review {
            submitted_at: at,
            ..review(id, who, state)
        });
    }
    reviews
}

fn review(id: u64, author: String, state: ReviewState) -> Review {
    Review {
        id,
        author,
        state,
        body: None,
        submitted_at: None,
        stale: false,
        dismissed: false,
        comments: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn note(id: u64, author: &str, fields: serde_json::Value) -> serde_json::Value {
        let mut note = json!({
            "id": id, "body": "Why?", "author": { "username": author },
            "system": false, "resolvable": true, "resolved": false
        });
        for (k, v) in fields.as_object().unwrap() {
            note[k] = v.clone();
        }
        note
    }

    fn discussions(notes: Vec<serde_json::Value>) -> Vec<Discussion> {
        let threads: Vec<_> = notes.into_iter().map(|n| json!({ "notes": [n] })).collect();
        serde_json::from_value(json!(threads)).unwrap()
    }

    #[test]
    fn threads_are_comments_and_plain_notes_are_not() {
        let found = discussions(vec![
            note(1, "ana", json!({ "system": true, "resolvable": false })),
            note(2, "ana", json!({ "resolvable": false })),
            note(
                3,
                "ana",
                json!({ "position": { "new_path": "b.rs", "old_path": "a.rs", "new_line": 4 } }),
            ),
            note(
                4,
                "ana",
                json!({ "position": { "new_path": "b.rs", "old_path": "a.rs", "old_line": 9 } }),
            ),
            note(5, "ben", json!({ "resolved": true })),
        ]);
        let reviews = assemble(found, Approvals::default(), Vec::new());
        assert_eq!(reviews.len(), 2);
        let ana: Vec<_> = reviews[0]
            .comments
            .iter()
            .map(|c| (c.id, c.path.as_str(), c.line, c.old_side))
            .collect();
        assert_eq!(
            ana,
            [(3, "b.rs", Some(4), false), (4, "a.rs", Some(9), true)]
        );
        let ben = &reviews[1].comments[0];
        assert_eq!(
            (ben.path.as_str(), ben.resolved_by.as_deref()),
            ("", Some("someone"))
        );
    }

    #[test]
    fn a_reviewers_state_outranks_their_comments() {
        let approvals: Approvals =
            serde_json::from_value(json!({ "approved_by": [{ "user": { "username": "ana" } }] }))
                .unwrap();
        let reviewers: Vec<Reviewer> = serde_json::from_value(json!([
            { "user": { "username": "ana" }, "state": "approved" },
            { "user": { "username": "ben" }, "state": "requested_changes" },
            { "user": { "username": "cy" }, "state": "unreviewed" }
        ]))
        .unwrap();
        let found = discussions(vec![
            note(900, "ben", json!({})),
            note(901, "ana", json!({})),
        ]);
        let report = pulls::review_report(assemble(found, approvals, reviewers), false);
        assert_eq!(report.approved_by, ["ana"]);
        assert_eq!(report.changes_requested_by, ["ben"]);
        assert_eq!(report.review_requested, ["cy"]);
        assert_eq!(report.open_comments, 2);
    }
}
