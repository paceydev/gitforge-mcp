//! `strategy.matrix`: which jobs it makes, as the forges expand it.

use serde_json::{Map, Value};

/// More combinations than this are left unexpanded. GitHub allows 256.
const MAX_COMBINATIONS: usize = 256;

/// One job's matrix values, in the order the file gives their names.
pub type Combination = Map<String, Value>;

#[derive(Debug, Clone, PartialEq)]
pub enum Matrix {
    /// The job has none.
    None,
    Known(Vec<Combination>),
    /// The file computes it (`fromJSON(...)`), so only the run knows which
    /// jobs it makes.
    Computed,
}

pub fn expand(strategy: Option<&Value>) -> Matrix {
    let Some(matrix) = strategy.and_then(|s| s.get("matrix")) else {
        return Matrix::None;
    };
    match matrix.as_object().and_then(combinations) {
        Some(found) if found.is_empty() => Matrix::None,
        Some(found) => Matrix::Known(found),
        None => Matrix::Computed,
    }
}

/// `None` when any part is computed, or there are too many.
fn combinations(matrix: &Map<String, Value>) -> Option<Vec<Combination>> {
    let list = |key: &str| match matrix.get(key) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| i.as_object().cloned())
            .collect::<Option<Vec<_>>>(),
        Some(_) => None,
    };
    let (include, exclude) = (list("include")?, list("exclude")?);
    let mut found = product(matrix)?;
    found.retain(|c| !exclude.iter().any(|e| is_part_of(e, c)));
    let axes: Vec<&String> = matrix.keys().filter(|k| is_axis(k)).collect();
    add_included(&mut found, &include, &axes);
    (found.len() <= MAX_COMBINATIONS).then_some(found)
}

fn is_axis(key: &str) -> bool {
    !matches!(key, "include" | "exclude")
}

/// Every combination of the axes; the last axis changes fastest.
fn product(matrix: &Map<String, Value>) -> Option<Vec<Combination>> {
    let mut found: Vec<Combination> = Vec::new();
    for (key, values) in matrix.iter().filter(|(k, _)| is_axis(k)) {
        let values = values.as_array()?;
        let starts = if found.is_empty() {
            vec![Combination::new()]
        } else {
            found
        };
        if starts.len() * values.len() > MAX_COMBINATIONS {
            return None;
        }
        found = starts
            .iter()
            .flat_map(|start| {
                values.iter().map(|value| {
                    let mut next = start.clone();
                    next.insert(key.clone(), value.clone());
                    next
                })
            })
            .collect();
    }
    Some(found)
}

fn is_part_of(part: &Combination, whole: &Combination) -> bool {
    part.iter().all(|(k, v)| whole.get(k) == Some(v))
}

/// Each `include` entry joins every combination whose axis values it
/// doesn't change, or becomes a combination of its own.
fn add_included(found: &mut Vec<Combination>, include: &[Combination], axes: &[&String]) {
    let from_axes = found.len();
    for entry in include {
        let mut joined = false;
        for combination in &mut found[..from_axes] {
            let agrees = axes.iter().all(|axis| {
                entry
                    .get(*axis)
                    .is_none_or(|v| combination.get(*axis) == Some(v))
            });
            if agrees {
                combination.extend(entry.clone());
                joined = true;
            }
        }
        if !joined {
            found.push(entry.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(matrix: Value) -> Vec<String> {
        match expand(Some(&json!({ "matrix": matrix }))) {
            Matrix::Known(found) => found
                .iter()
                .map(|c| Value::Object(c.clone()).to_string())
                .collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn axes_multiply_and_the_last_changes_fastest() {
        assert_eq!(
            names(json!({ "os": ["linux", "mac"], "n": [1, 2] })),
            [
                r#"{"os":"linux","n":1}"#,
                r#"{"os":"linux","n":2}"#,
                r#"{"os":"mac","n":1}"#,
                r#"{"os":"mac","n":2}"#
            ]
        );
    }

    #[test]
    fn exclude_removes_and_include_joins_or_adds() {
        let matrix = json!({
            "os": ["linux", "mac"], "n": [1, 2],
            "exclude": [{ "os": "mac", "n": 1 }],
            "include": [{ "os": "linux", "extra": true }, { "os": "windows", "n": 3 }]
        });
        assert_eq!(
            names(matrix),
            [
                r#"{"os":"linux","n":1,"extra":true}"#,
                r#"{"os":"linux","n":2,"extra":true}"#,
                r#"{"os":"mac","n":2}"#,
                r#"{"os":"windows","n":3}"#
            ]
        );
    }

    #[test]
    fn include_alone_lists_the_jobs() {
        assert_eq!(
            names(json!({ "include": [{ "a": 1 }, { "a": 2 }] })),
            [r#"{"a":1}"#, r#"{"a":2}"#]
        );
    }

    #[test]
    fn what_the_run_computes_is_not_guessed() {
        for matrix in [
            json!("${{ fromJSON(needs.plan.outputs.matrix) }}"),
            json!({ "os": "${{ fromJSON(inputs.os) }}" }),
            json!({ "os": ["a"], "include": "${{ fromJSON(inputs.more) }}" }),
            json!({ "a": vec![0; 20], "b": vec![0; 20] }),
        ] {
            assert_eq!(expand(Some(&json!({ "matrix": matrix }))), Matrix::Computed);
        }
        assert_eq!(expand(Some(&json!({ "fail-fast": false }))), Matrix::None);
        assert_eq!(expand(None), Matrix::None);
    }
}
