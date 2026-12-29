//! Project settings, and protected branches.
//!
//! | shared name | GitLab |
//! |---|---|
//! | `allowed_styles` | `merge_method`, one of three, and `squash_option` |
//! | `default_style` | whether `squash_option` is `default_on` |
//! | `delete_branch_after_merge` | `remove_source_branch_after_merge` |
//! | `require_passing_pipeline` | `only_allow_merge_if_pipeline_succeeds` |
//! | `require_resolved_threads` | `only_allow_merge_if_all_discussions_are_resolved` |
//! | `issues_access`, `wiki_access` | `issues_access_level`, `wiki_access_level` |
//! | `require_pull_request` | nobody may push: `push_access_levels` is only "No one" |
//!
//! Who may push to a protected branch can be changed in place only on
//! GitLab Premium. On Free it takes removing the protection and making it
//! again, which would leave the branch open in between, so that is left to
//! a person: the change is checked in GitLab's answer and reported as
//! refused if it didn't take.

use serde_json::{Map, Value, json};

use super::write::{refused, style_of, styles};
use super::{Gitlab, MAINTAINER, PAGE_SIZE};
use crate::forge::{ApiError, segment};
use crate::pulls::MergeStyle;
use crate::remote::RepoRef;
use crate::settings::{Done, Item, Op};

/// Fields that are only named differently.
const RENAMED: [(&str, &str); 5] = [
    (
        "delete_branch_after_merge",
        "remove_source_branch_after_merge",
    ),
    (
        "require_passing_pipeline",
        "only_allow_merge_if_pipeline_succeeds",
    ),
    (
        "require_resolved_threads",
        "only_allow_merge_if_all_discussions_are_resolved",
    ),
    ("issues_access", "issues_access_level"),
    ("wiki_access", "wiki_access_level"),
];
/// Nobody.
const NO_ONE: u64 = 0;
/// What an access level can be given to, in the order it is looked for.
const GRANTEES: [&str; 5] = [
    "deploy_key_id",
    "user_id",
    "group_id",
    "member_role_id",
    "access_level",
];

impl Gitlab {
    pub(super) async fn settings_repo(
        &self,
        repo: &RepoRef,
    ) -> Result<Map<String, Value>, ApiError> {
        let body: Value = self
            .http
            .get_json(&self.project_api(&repo.full_name(), ""))
            .await?;
        Ok(project_fields(&body))
    }

    pub(super) async fn settings_rules(&self, repo: &RepoRef) -> Result<Vec<Item>, ApiError> {
        let rules: Vec<Value> = self
            .http
            .complete_pages(
                PAGE_SIZE,
                |page| {
                    self.project_api(
                        &repo.full_name(),
                        &format!("/protected_branches?per_page={PAGE_SIZE}&page={page}"),
                    )
                },
                |list: Vec<Value>| (list, None),
                |rule| rule["id"].as_u64().unwrap_or_default(),
            )
            .await?;
        Ok(rules.into_iter().map(rule_item).collect())
    }

    pub(super) async fn settings_apply(&self, repo: &RepoRef, op: &Op) -> Result<Done, ApiError> {
        let here = repo.full_name();
        match op {
            Op::SetRepo { fields } => {
                self.http
                    .put_json(
                        &self.project_api(&here, ""),
                        &Value::Object(project_body(fields)),
                    )
                    .await?;
            }
            Op::CreateRule { fields, raw } => {
                self.http
                    .post_json(
                        &self.project_api(&here, "/protected_branches"),
                        &new_rule_body(fields, raw.as_ref()),
                    )
                    .await?;
            }
            Op::EditRule {
                pattern,
                fields,
                raw,
            } => self.edit_rule(repo, pattern, fields, raw.as_ref()).await?,
            Op::DeleteRule { pattern } => self.http.delete(&self.rule_url(repo, pattern)).await?,
            Op::CreateWebhook { fields, raw } => {
                return self.create_hook(repo, fields, raw.as_ref()).await;
            }
            Op::EditWebhook { id, fields, raw } => {
                self.edit_hook(repo, *id, fields, raw.as_ref()).await?;
            }
            Op::DeleteWebhook { id } => {
                self.http
                    .delete(&self.project_api(&here, &format!("/hooks/{id}")))
                    .await?;
            }
        }
        Ok(Done::default())
    }

    fn rule_url(&self, repo: &RepoRef, pattern: &str) -> String {
        self.project_api(
            &repo.full_name(),
            &format!("/protected_branches/{}", segment(pattern)),
        )
    }

    /// Changes `fields` on a rule, or with `raw` puts those back as they
    /// were in it.
    async fn edit_rule(
        &self,
        repo: &RepoRef,
        pattern: &str,
        fields: &Map<String, Value>,
        raw: Option<&Value>,
    ) -> Result<(), ApiError> {
        let url = self.rule_url(repo, pattern);
        let mut body = Map::new();
        if let Some(force) = fields.get("allow_force_push") {
            body.insert("allow_force_push".into(), force.clone());
        }
        let push = fields.get("require_pull_request").and_then(Value::as_bool);
        if let Some(only_by_request) = push {
            let now: Value = self.http.get_json(&url).await?;
            let mut levels: Vec<Value> = entries(&now["push_access_levels"])
                .iter()
                .map(|e| json!({ "id": e["id"], "_destroy": true }))
                .collect();
            levels.extend(match raw {
                Some(raw) => grants(&raw["push_access_levels"]),
                None => vec![json!({ "access_level": push_level(only_by_request) })],
            });
            body.insert("allowed_to_push".into(), json!(levels));
        }
        let after = self.http.patch_json(&url, &Value::Object(body)).await?;
        let took = |asked: bool| after.as_ref().is_some_and(|rule| no_pushes(rule) == asked);
        if push.is_some_and(|asked| !took(asked)) {
            let rest = if fields.contains_key("allow_force_push") {
                ". `allow_force_push` did change"
            } else {
                ""
            };
            return Err(refused(
                repo,
                format!(
                    "GitLab left who may push to `{pattern}` as it was: changing that on an existing rule needs \
                     GitLab Premium. Someone can do it in GitLab, or delete the rule and set it again, which \
                     leaves the branch unprotected in between{rest}"
                ),
            ));
        }
        Ok(())
    }
}

fn entries(levels: &Value) -> &[Value] {
    levels.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Each level as it is given: who, or which role.
fn grants(levels: &Value) -> Vec<Value> {
    entries(levels)
        .iter()
        .filter_map(|e| {
            let to = GRANTEES.iter().find(|k| !e[**k].is_null())?;
            Some(json!({ *to: e[*to] }))
        })
        .collect()
}

fn push_level(only_by_request: bool) -> u64 {
    if only_by_request { NO_ONE } else { MAINTAINER }
}

/// Whether nobody may push. A person's, a group's or a deploy key's entry
/// has another level or none, even when GitLab doesn't show whose it is.
fn no_pushes(rule: &Value) -> bool {
    entries(&rule["push_access_levels"])
        .iter()
        .all(|e| e["access_level"] == json!(NO_ONE))
}

fn rule_item(raw: Value) -> Item {
    let fields = json!({
        "pattern": raw["name"],
        "require_pull_request": no_pushes(&raw),
        "allow_force_push": raw["allow_force_push"] == json!(true),
    });
    Item {
        fields: fields.as_object().cloned().unwrap_or_default(),
        raw,
    }
}

/// A new rule, or with `raw` one as it was. A rule open to one role is
/// written the way GitLab Free takes it; a list needs Premium, as the rule
/// itself did.
fn new_rule_body(fields: &Map<String, Value>, raw: Option<&Value>) -> Value {
    let flag = |k: &str| fields.get(k) == Some(&json!(true));
    let mut body = json!({
        "name": fields.get("pattern"),
        "allow_force_push": flag("allow_force_push"),
    });
    let Some(raw) = raw else {
        body["push_access_level"] = json!(push_level(flag("require_pull_request")));
        return body;
    };
    for (levels, one, many) in [
        ("push_access_levels", "push_access_level", "allowed_to_push"),
        (
            "merge_access_levels",
            "merge_access_level",
            "allowed_to_merge",
        ),
        (
            "unprotect_access_levels",
            "unprotect_access_level",
            "allowed_to_unprotect",
        ),
    ] {
        match grants(&raw[levels]).as_slice() {
            [] => {}
            [only] if !only["access_level"].is_null() => body[one] = only["access_level"].clone(),
            several => body[many] = json!(several),
        }
    }
    if raw["code_owner_approval_required"] == json!(true) {
        body["code_owner_approval_required"] = json!(true);
    }
    body
}

fn names(styles: &[MergeStyle]) -> Vec<&'static str> {
    styles.iter().map(|s| s.as_forge()).collect()
}

fn project_fields(body: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert(
        "description".into(),
        json!(body["description"].as_str().unwrap_or_default()),
    );
    let same = ["default_branch", "visibility"].map(|k| (k, k));
    for (shared, own) in same.into_iter().chain(RENAMED) {
        if !body[own].is_null() {
            out.insert(shared.into(), body[own].clone());
        }
    }
    if let (Some(method), Some(squash)) = (
        body["merge_method"].as_str(),
        body["squash_option"].as_str(),
    ) {
        let allowed = styles(method, squash);
        let default = match squash {
            "always" | "default_on" => Some(MergeStyle::Squash),
            _ => style_of(method),
        };
        out.insert("allowed_styles".into(), json!(names(&allowed)));
        if let Some(default) = default {
            out.insert("default_style".into(), json!(default.as_forge()));
        }
    }
    out
}

/// `fields` as GitLab takes them. The plan has checked that the styles fit
/// together, and gives the default whenever it gives the allowed ones.
fn project_body(fields: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    for (name, value) in fields {
        let own = RENAMED
            .iter()
            .find(|(shared, _)| shared == name)
            .map_or(name.as_str(), |(_, own)| own);
        body.insert(own.to_owned(), value.clone());
    }
    let allowed = body.remove("allowed_styles");
    let default = body.remove("default_style");
    if allowed.is_none() && default.is_none() {
        return body;
    }
    let squash = json!(MergeStyle::Squash.as_forge());
    let mut option = if default == Some(squash.clone()) {
        "default_on"
    } else {
        "default_off"
    };
    if let Some(allowed) = &allowed {
        let method = ["merge", "rebase_merge", "ff"]
            .into_iter()
            .find(|m| style_of(m).is_some_and(|s| entries(allowed).contains(&json!(s.as_forge()))));
        match method {
            None => option = "always",
            Some(_) if !entries(allowed).contains(&squash) => option = "never",
            Some(_) => {}
        }
        if let Some(method) = method {
            body.insert("merge_method".into(), json!(method));
        }
    }
    body.insert("squash_option".into(), json!(option));
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn merge_styles_read_from_and_write_to_the_method_and_squash_option() {
        for (method, squash, allowed, default) in [
            ("merge", "default_on", json!(["merge", "squash"]), "squash"),
            (
                "ff",
                "default_off",
                json!(["fast-forward-only", "squash"]),
                "fast-forward-only",
            ),
            (
                "rebase_merge",
                "never",
                json!(["rebase-merge"]),
                "rebase-merge",
            ),
        ] {
            let project = json!({ "merge_method": method, "squash_option": squash });
            let read = project_fields(&project);
            assert_eq!(read["allowed_styles"], allowed);
            assert_eq!(read["default_style"], default);
            let written = object(json!({ "allowed_styles": allowed, "default_style": default }));
            assert_eq!(project_body(&written), object(project));
        }
        // The method doesn't matter to a project that always squashes.
        let always = object(json!({ "allowed_styles": ["squash"], "default_style": "squash" }));
        assert_eq!(
            project_body(&always),
            object(json!({ "squash_option": "always" }))
        );
    }

    #[test]
    fn a_rule_is_recreated_as_it_was() {
        let raw = json!({
            "id": 1, "name": "main", "allow_force_push": false,
            "push_access_levels": [{ "id": 5, "access_level": 0, "user_id": null }],
            "merge_access_levels": [
                { "id": 6, "access_level": 40, "user_id": 9 },
                { "id": 7, "access_level": 30, "user_id": null }
            ]
        });
        let item = rule_item(raw);
        assert_eq!(item.fields["require_pull_request"], true);
        assert_eq!(
            new_rule_body(&item.fields, Some(&item.raw)),
            json!({
                "name": "main", "allow_force_push": false, "push_access_level": 0,
                "allowed_to_merge": [{ "user_id": 9 }, { "access_level": 30 }]
            })
        );
        // A deploy key that may push has its role's level beside it.
        let key = json!({ "push_access_levels": [{ "access_level": 0 }, { "deploy_key_id": 3, "access_level": 40 }] });
        assert!(!no_pushes(&key));
    }
}
