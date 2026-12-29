//! Naming one CI run: by its number, or by the address of its page.
//!
//! A run has two numbers. Its run number counts the repository's runs and is
//! what every tool here reports; its internal id counts the runs of the whole
//! forge. Which one ends the run's web address depends on the forge:
//!
//! | | the address ends in |
//! |---|---|
//! | Gitea before 1.26, Forgejo | the run number |
//! | Gitea 1.26 and later | the id |
//! | GitHub, GitLab | the id, which is the number here too |
//!
//! So on Gitea 1.26 a number copied from the browser is an id, and the same
//! number is often another run's run number. A number given here is always a
//! run number, never quietly an id; an address is always the run whose own
//! address it is. Which scheme a forge uses is read from the addresses it
//! gives its runs, not from its version.

use std::borrow::Cow;
use std::str::FromStr;

use rmcp::schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use url::Url;

use crate::capability::Feature;
use crate::ci::Run;
use crate::context::Session;
use crate::external;
use crate::forge::{ApiError, Forge};
use crate::remote::RepoRef;

/// Which run a tool is asked about.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Given")]
pub enum RunRef {
    Number(u64),
    Address(Address),
}

/// What a caller may write for a [`RunRef`].
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected a run number or the web address of a run"
)]
enum Given {
    Number(u64),
    Text(String),
}

impl TryFrom<Given> for RunRef {
    type Error = String;

    fn try_from(given: Given) -> Result<Self, String> {
        match given {
            Given::Number(n) => Ok(RunRef::Number(n)),
            Given::Text(text) => text.parse(),
        }
    }
}

impl FromStr for RunRef {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if let Ok(n) = text.parse() {
            return Ok(RunRef::Number(n));
        }
        Address::parse(text)
            .map(RunRef::Address)
            .ok_or_else(|| "expected a run number or the web address of a run".to_owned())
    }
}

impl std::fmt::Display for RunRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunRef::Number(n) => write!(f, "{n}"),
            RunRef::Address(a) => f.write_str(&a.given),
        }
    }
}

impl JsonSchema for RunRef {
    fn schema_name() -> Cow<'static, str> {
        "RunRef".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": ["integer", "string"], "minimum": 0 })
    }
}

/// The address of a run's page, or of a page under it (a job, an attempt).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    given: String,
    place: Place,
    /// The number the run's part of the path ends in.
    number: u64,
}

/// Where a run's page is, but for the run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    host: String,
    /// The repository's path, in lower case: forges ignore its case.
    path: String,
    system: System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Actions,
    GitLab,
    /// CI outside the forge (Woodpecker).
    Outside,
}

/// What comes between the repository and the run in the path of its page.
const PAGES: &[(&str, System)] = &[
    ("/actions/runs/", System::Actions),
    ("/-/pipelines/", System::GitLab),
    ("/pipeline/", System::Outside),
];

impl Address {
    fn parse(text: &str) -> Option<Self> {
        let mut url = Url::parse(text).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        // Gitea reads the number as the other kind when asked to in the
        // query. Its own links never do; don't guess at one that does.
        if url.query_pairs().any(|(key, _)| key == "by_index") {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
        let path = url.path();
        let (at, page, system) = PAGES
            .iter()
            .find_map(|&(page, system)| path.rfind(page).map(|at| (at, page, system)))?;
        let number = path[at + page.len()..].split('/').next()?.parse().ok()?;
        Some(Address {
            given: url.to_string(),
            place: Place {
                host: host_of(&url)?,
                path: path[..at].to_ascii_lowercase(),
                system,
            },
            number,
        })
    }

    /// The address `run`'s forge gives it.
    fn of(run: &Run) -> Option<Self> {
        Self::parse(run.url.as_deref()?)
    }

    /// Whether this is `run`'s page. The forge may be reached by another
    /// host name than the one it puts in its addresses, so the checkout's
    /// name for the repository counts too.
    fn is_page_of(&self, run: &Run, repo: &RepoRef) -> bool {
        Self::of(run).is_some_and(|own| {
            own.number == self.number
                && own.place.system == self.place.system
                && (own.place == self.place || self.is_in(repo))
        })
    }

    fn is_in(&self, repo: &RepoRef) -> bool {
        let root = repo.base_url.path().trim_end_matches('/');
        self.place.system != System::Outside
            && host_of(&repo.base_url).as_deref() == Some(self.place.host.as_str())
            && format!("{root}/{}", repo.full_name()).eq_ignore_ascii_case(&self.place.path)
    }
}

/// `host`, or `host:port` for a port that isn't the scheme's own.
fn host_of(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// What the run is wanted for, which decides what a number that could mean
/// two runs does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Take the run with that number, and say which other run it could be.
    Read,
    /// Refuse, naming both: cancelling the wrong run can't be undone.
    Write,
}

/// Why no run was settled on.
#[derive(Debug, thiserror::Error)]
pub enum NotFound {
    #[error(transparent)]
    Api(#[from] ApiError),
    /// No run is the one named, or two could be: which, for the caller.
    #[error("{0}")]
    Unclear(String),
}

/// The run `named`, with its jobs, and anything worth saying about the
/// choice.
pub async fn find(
    session: &Session,
    named: &RunRef,
    purpose: Purpose,
) -> Result<(Run, Option<String>), NotFound> {
    match named {
        RunRef::Number(number) => by_number(session, *number, purpose).await,
        RunRef::Address(address) => by_address(session, address).await.map(|run| (run, None)),
    }
}

async fn by_number(
    session: &Session,
    number: u64,
    purpose: Purpose,
) -> Result<(Run, Option<String>), NotFound> {
    let repo = session.repo.full_name();
    let Some(run) = run_by_number(session, number).await? else {
        // An error rather than the run with that id: on Gitea the search by
        // number covers only the latest runs, so an older run could have it.
        let hint = match session.forge.run_by_id(&session.repo, number).await? {
            Some(other) => format!(
                "; {number} is the internal id of run {}. Give run={0} or its address{}",
                other.number,
                in_brackets(&other)
            ),
            None => String::new(),
        };
        return Err(NotFound::Unclear(format!(
            "no run number {number} in {repo}{hint}"
        )));
    };
    if !could_be_an_id(&run) {
        return Ok((run, None));
    }
    let Some(other) = session.forge.run_by_id(&session.repo, number).await? else {
        return Ok((run, None));
    };
    match purpose {
        Purpose::Read => {
            let note = format!(
                "this is run number {number}. {number} is also the internal id of run {}, and this forge's run \
                 addresses end in the id: if the number came from an address, give the whole address as run{}",
                other.number,
                in_brackets(&other)
            );
            Ok((run, Some(note)))
        }
        Purpose::Write => Err(NotFound::Unclear(format!(
            "{number} could mean two runs in {repo}, so nothing was done: run number {number}{}, or run {}, whose \
             internal id is {number}{}. This forge's run addresses end in the id. Give the address of the one you \
             mean as run",
            in_brackets(&run),
            other.number,
            in_brackets(&other)
        ))),
    }
}

/// Whether the number `run` was found by could as well have been meant as
/// an id: on a forge whose addresses end in one, unless it's `run`'s own.
fn could_be_an_id(run: &Run) -> bool {
    run.external.is_none()
        && run.id != run.number
        && Address::of(run).is_none_or(|own| own.number != run.number)
}

fn in_brackets(run: &Run) -> String {
    run.url
        .as_deref()
        .map(|url| format!(" ({url})"))
        .unwrap_or_default()
}

async fn by_address(session: &Session, address: &Address) -> Result<Run, NotFound> {
    let repo = &session.repo;
    let number = address.number;
    if address.place.system == System::Outside {
        for provider in &session.providers {
            if let Some(run) = provider.run_by_number(number).await?
                && Address::of(&run)
                    .is_some_and(|own| own.place == address.place && own.number == address.number)
            {
                return Ok(run);
            }
        }
        return Err(NotFound::Unclear(format!(
            "{} is not a run of {} on a CI system reached here",
            address.given,
            repo.full_name()
        )));
    }
    if let Some(run) = session.forge.run_by_id(repo, number).await?
        && address.is_page_of(&run, repo)
    {
        return Ok(with_jobs(session, run).await?);
    }
    let numbered = session.forge.run_by_number(repo, number).await?;
    if let Some(run) = &numbered
        && address.is_page_of(run, repo)
    {
        return Ok(run.clone());
    }
    let hint = match numbered {
        // An address from before the forge was upgraded to Gitea 1.26.
        Some(run) if address.is_in(repo) => format!(
            "; run number {number} has the address {}",
            run.url.as_deref().unwrap_or("unknown")
        ),
        _ => String::new(),
    };
    Err(NotFound::Unclear(format!(
        "{} is not the address of a run in {}{hint}",
        address.given,
        repo.full_name()
    )))
}

/// Run `number`: the forge's own, or, where the forge runs no CI of its
/// own, the pipeline of that number on a CI system outside it.
pub(crate) async fn run_by_number(session: &Session, number: u64) -> Result<Option<Run>, ApiError> {
    if session.capabilities.available_on(Feature::CiRuns, None) || session.providers.is_empty() {
        return session.forge.run_by_number(&session.repo, number).await;
    }
    for provider in &session.providers {
        if let Some(run) = provider.run_by_number(number).await? {
            return Ok(Some(run));
        }
    }
    Ok(None)
}

/// `run` as it is now. By its id where that isn't its number, which is one
/// request and can't be another run.
pub async fn again(session: &Session, run: &Run) -> Result<Option<Run>, ApiError> {
    if let Some((provider, number)) = external::provider_for(&session.providers, run) {
        return provider.refresh(run, number).await;
    }
    match session.forge.run_by_id(&session.repo, run.id).await? {
        Some(run) => with_jobs(session, run).await.map(Some),
        None => session.forge.run_by_number(&session.repo, run.number).await,
    }
}

async fn with_jobs(session: &Session, mut run: Run) -> Result<Run, ApiError> {
    run.jobs = session.forge.jobs_of(&session.repo, &run).await?;
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn address(text: &str) -> Address {
        Address::parse(text).unwrap_or_else(|| panic!("{text} wasn't read"))
    }

    fn repo(base_url: &str, owner: &str) -> RepoRef {
        let base_url = Url::parse(base_url).unwrap();
        RepoRef {
            host: host_of(&base_url).unwrap(),
            base_url,
            owner: owner.into(),
            name: "widgets".into(),
        }
    }

    #[test]
    fn a_run_is_a_number_or_an_address() {
        let read = |v| serde_json::from_value::<RunRef>(v);
        assert_eq!(read(json!(12)).unwrap(), RunRef::Number(12));
        assert_eq!(read(json!("12")).unwrap(), RunRef::Number(12));
        let url = "https://git.example.com/acme/widgets/actions/runs/12";
        assert_eq!(read(json!(url)).unwrap(), RunRef::Address(address(url)));
        assert_eq!(read(json!(url)).unwrap().to_string(), url);
        assert_eq!(
            format!("{url}?private=value#fragment")
                .parse::<RunRef>()
                .unwrap()
                .to_string(),
            url
        );
        let mut private = Url::parse(url).unwrap();
        private.set_password(Some("private")).unwrap();
        assert!(
            !private
                .as_str()
                .parse::<RunRef>()
                .unwrap_err()
                .contains("private")
        );
        for wrong in [json!(-1), json!(1.5), json!("main"), json!([12])] {
            let e = read(wrong.clone()).unwrap_err().to_string();
            assert!(e.contains("run number"), "{wrong}: {e}");
        }
    }

    #[test]
    fn addresses_of_every_forge_and_of_pages_under_a_run() {
        for (text, path, number) in [
            (
                "https://git.example.com/acme/widgets/actions/runs/41",
                "/acme/widgets",
                41,
            ),
            (
                "https://git.example.com/Acme/Widgets/actions/runs/41/jobs/9?x=1#step",
                "/acme/widgets",
                41,
            ),
            (
                "https://example.com/git/acme/actions/actions/runs/41/",
                "/git/acme/actions",
                41,
            ),
            (
                "https://gitlab.example.com/acme/tools/widgets/-/pipelines/7",
                "/acme/tools/widgets",
                7,
            ),
            (
                "https://ci.example.com/repos/5/pipeline/42/3",
                "/repos/5",
                42,
            ),
        ] {
            let a = address(text);
            assert_eq!((a.place.path.as_str(), a.number), (path, number), "{text}");
        }
        for text in [
            "https://git.example.com/acme/widgets/actions",
            "https://git.example.com/acme/widgets/actions/runs/latest",
            "https://git.example.com/acme/widgets/actions/runs/41?by_index=1",
            "https://git.example.com/acme/widgets/pulls/41",
            "ssh://git.example.com/acme/widgets/actions/runs/41",
            "git.example.com/acme/widgets/actions/runs/41",
        ] {
            assert_eq!(Address::parse(text), None, "{text}");
        }
    }

    #[test]
    fn an_address_belongs_to_one_repository() {
        let a = address("https://example.com/git/acme/widgets/actions/runs/41");
        assert!(a.is_in(&repo("https://example.com/git", "acme")));
        assert!(!a.is_in(&repo("https://example.com", "acme")));
        assert!(!a.is_in(&repo("https://example.com/git", "other")));
        assert!(!a.is_in(&repo("https://example.com:8443/git", "acme")));
    }
}
