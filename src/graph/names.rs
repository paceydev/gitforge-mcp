//! The names a declared job can have once it runs. A forge lists jobs by
//! name alone, so this is what ties a listed job to the workflow file.

use serde_json::Value;

use super::matrix::Combination;

/// GitHub cuts a job's name to this many characters, the last three dots.
const CUT_NAME_CHARS: usize = 100;
const CUT_MARK: &str = "...";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    /// An expression only the run can work out.
    Any,
}

/// A name, or the shape of one where the run fills parts in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Name(Vec<Part>);

impl Name {
    pub fn text(text: &str) -> Self {
        Name(vec![Part::Text(text.to_owned())])
    }

    fn push(&mut self, part: Part) {
        match (self.0.last_mut(), part) {
            (Some(Part::Text(last)), Part::Text(more)) => last.push_str(&more),
            (Some(Part::Any), Part::Any) => {}
            (_, part) => self.0.push(part),
        }
    }

    fn joined(mut self, other: &Name) -> Name {
        for part in &other.0 {
            self.push(part.clone());
        }
        self
    }

    /// "caller / job", as the jobs of a reusable workflow are listed.
    pub fn under(&self, caller: &Name) -> Name {
        caller.clone().joined(&Name::text(" / ")).joined(self)
    }

    /// Whether nothing is left for the run to fill in.
    pub fn is_exact(&self) -> bool {
        !self.0.contains(&Part::Any)
    }

    pub fn matches(&self, listed: &str) -> bool {
        if self.fits(listed) {
            return true;
        }
        let cut = listed.strip_suffix(CUT_MARK);
        match (cut, self.0.as_slice()) {
            (Some(start), [Part::Text(whole)]) => {
                listed.chars().count() >= CUT_NAME_CHARS && whole.starts_with(start)
            }
            _ => false,
        }
    }

    fn fits(&self, listed: &str) -> bool {
        let mut rest = listed;
        let mut open = false;
        for (i, part) in self.0.iter().enumerate() {
            let Part::Text(text) = part else {
                open = true;
                continue;
            };
            let last = i + 1 == self.0.len();
            rest = match (open, last) {
                (false, _) => match rest.strip_prefix(text.as_str()) {
                    Some(after) => after,
                    None => return false,
                },
                (true, true) => return rest.ends_with(text.as_str()),
                (true, false) => match rest.find(text.as_str()) {
                    Some(at) => &rest[at + text.len()..],
                    None => return false,
                },
            };
            open = false;
        }
        open || rest.is_empty()
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|part| match part {
            Part::Text(text) => f.write_str(text),
            Part::Any => f.write_str("…"),
        })
    }
}

/// A matrix value as the forges print it in a name.
fn printed(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => match n.as_f64() {
            Some(whole) if n.is_f64() && whole == whole.trunc() => format!("{whole:.0}"),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// `template` with each `${{ matrix.x }}` filled in from `values`, and any
/// other expression left open.
pub fn filled(template: &str, values: &Combination) -> Name {
    let mut name = Name::default();
    let mut rest = template;
    while let Some(start) = rest.find("${{") {
        let Some(length) = rest[start..].find("}}") else {
            break;
        };
        name.push(Part::Text(rest[..start].to_owned()));
        let expression = rest[start + 3..start + length].trim();
        match lookup(expression, values).map(|v| printed(&v)) {
            Some(text) if !text.contains("${{") => name.push(Part::Text(text)),
            _ => name.push(Part::Any),
        }
        rest = &rest[start + length + 2..];
    }
    name.push(Part::Text(rest.to_owned()));
    name
}

/// `matrix.a.b` in `values`.
fn lookup(expression: &str, values: &Combination) -> Option<Value> {
    let mut path = expression.strip_prefix("matrix.")?.split('.');
    let mut found = values.get(path.next()?)?;
    for key in path {
        found = found.get(key)?;
    }
    Some(found.clone())
}

/// The names one matrix job can have. A name that uses no expression gets
/// the values after it: GitHub gives them in the file's order, Gitea and
/// Forgejo in the order of their keys.
pub fn of_combination(template: &str, values: &Combination) -> Vec<Name> {
    if template.contains("${{") {
        return vec![filled(template, values)];
    }
    let mut sorted: Vec<(&String, &Value)> = values.iter().collect();
    sorted.sort_by_key(|(key, _)| key.as_str());
    let in_order = suffixed(template, values.values());
    let by_key = suffixed(template, sorted.into_iter().map(|(_, v)| v));
    if in_order == by_key {
        vec![in_order]
    } else {
        vec![in_order, by_key]
    }
}

fn suffixed<'a>(template: &str, values: impl Iterator<Item = &'a Value>) -> Name {
    let mut texts = Vec::new();
    for value in values {
        scalars(value, &mut texts);
    }
    filled(
        &format!("{template} ({})", texts.join(", ")),
        &Combination::new(),
    )
}

/// The plain values inside `value`, which may be a list or an object.
fn scalars(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|v| scalars(v, out)),
        Value::Object(fields) => fields.values().for_each(|v| scalars(v, out)),
        plain => out.push(printed(plain)),
    }
}

/// The names of the jobs of a matrix that only the run knows.
pub fn of_computed(template: &str) -> Name {
    let name = filled(template, &Combination::new());
    if template.contains("${{") {
        return name;
    }
    let mut open = name.joined(&Name::text(" ("));
    open.push(Part::Any);
    open.joined(&Name::text(")"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values(v: Value) -> Combination {
        v.as_object().unwrap().clone()
    }

    fn shown(names: &[Name]) -> Vec<String> {
        names.iter().map(Name::to_string).collect()
    }

    #[test]
    fn a_plain_name_gets_the_values_in_either_order() {
        let v = values(json!({ "os": "linux", "arch": "arm", "n": 1.0 }));
        assert_eq!(
            shown(&of_combination("test", &v)),
            ["test (linux, arm, 1)", "test (arm, 1, linux)"]
        );
    }

    #[test]
    fn expressions_are_filled_from_the_matrix_only() {
        let v = values(json!({ "pg": 17, "on": { "arch": "arm" } }));
        let names = of_combination("test pg ${{ matrix.pg }} ${{matrix.on.arch}}", &v);
        assert_eq!(shown(&names), ["test pg 17 arm"]);
        let open = filled("deploy ${{ inputs.env }} now", &v);
        assert!(!open.is_exact());
        assert!(open.matches("deploy staging now"));
        assert!(!open.matches("deploy staging"));
        assert!(!open.matches("redeploy staging now"));
    }

    #[test]
    fn a_computed_matrix_matches_its_jobs_and_no_others() {
        let name = of_computed("shard");
        assert_eq!(name.to_string(), "shard (…)");
        assert!(name.matches("shard (3)"));
        assert!(!name.matches("shard"));
        assert!(!name.matches("shards (3)"));
        assert!(of_computed("shard ${{ matrix.n }}").matches("shard 3"));
    }

    #[test]
    fn a_long_name_matches_what_github_cuts_it_to() {
        let whole = "x".repeat(130);
        let cut = format!("{}...", "x".repeat(97));
        assert!(Name::text(&whole).matches(&cut));
        assert!(!Name::text("abcdef").matches("abc..."));
    }

    #[test]
    fn jobs_of_a_reusable_workflow_are_under_its_caller() {
        let name = Name::text("build").under(&Name::text("release"));
        assert!(name.matches("release / build"));
    }
}
