//! Which repository this server is bound to: a directory's git remote, or a
//! repository URL given outright, parsed into a host, an owner and a repo
//! name.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tokio::process::Command;
use url::Url;

use crate::config::{Config, HostConfig};
use crate::version::{ForgeKind, RepoPaths};

/// A repository on a forge, as its git remote names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoRef {
    /// `host` or `host:port`, as git credential helpers key it.
    pub host: String,
    /// The forge's web root, e.g. `https://git.example.com` or, for an
    /// instance served under a path, `https://example.com/git`.
    pub base_url: Url,
    /// The user, organisation or group. On a forge with nested groups, all
    /// of them: `group/sub`.
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RemoteError {
    #[error("{0} is not inside a git repository")]
    NotARepo(String),
    #[error("the repository at {0} has no remotes")]
    NoRemotes(String),
    #[error(
        "the repository at {dir} has several remotes and none is called origin ({remotes}); set GITFORGE_MCP_REMOTE to choose one"
    )]
    AmbiguousRemote { dir: String, remotes: String },
    #[error("remote {0} does not exist")]
    NoSuchRemote(String),
    #[error("remote URL {0} does not point at a hosted forge")]
    NotHosted(String),
    #[error("remote URL {0} does not end in <owner>/<repo>")]
    NoOwnerRepo(String),
    #[error(
        "remote URL {remote} names a nested repository path ({path}), but a repository on Gitea, Forgejo or GitHub is <owner>/<repo>; if the forge is served under a path, set `base_url` for its host in the config file, and if it is GitLab, set `kind = \"gitlab\"`"
    )]
    NestedPath { remote: String, path: String },
    #[error("could not run git: {0}")]
    Git(String),
}

/// A git remote URL, taken apart as far as the URL alone allows.
///
/// Which part of the path is the repository isn't in the URL:
/// `example.com/git/acme/widgets` is `acme/widgets` on a Gitea served under
/// `/git`, or the project `git/acme/widgets` on a forge with nested groups.
/// [`RemoteUrl::repo`] decides, knowing the host's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUrl {
    host: String,
    /// The web server's root, without any path the forge is served under.
    root: Url,
    path: Vec<String>,
    /// Whether the URL is the web server's own, and so includes the path an
    /// instance is served under. An SSH path starts at the repositories.
    web: bool,
    /// The URL as given, fit to show.
    shown: String,
}

impl RemoteUrl {
    /// Accepts `https://` and `http://` URLs, `ssh://` and `git://` URLs, and
    /// scp-style `user@host:owner/repo.git`.
    ///
    /// For SSH remotes the web root is assumed to be `https://<host>`: the
    /// SSH port and user say nothing about where the web server is. Set
    /// `base_url` for the host in the config file if that guess is wrong.
    pub fn parse(remote: &str) -> Result<Self, RemoteError> {
        let trimmed = remote.trim();
        let shown = redact_userinfo(trimmed);
        if let Ok(url) = Url::parse(trimmed)
            && url.has_host()
        {
            return match url.scheme() {
                "http" | "https" => Ok(Self::from_web(&url, shown)),
                "ssh" | "git" | "git+ssh" | "ssh+git" => {
                    Self::from_ssh(url.host_str().unwrap_or_default(), url.path(), shown)
                }
                _ => Err(RemoteError::NotHosted(shown)),
            };
        }
        // scp-like syntax: [user@]host:path, where the host has no slash
        // before the colon. A Windows path such as C:\repo has a one-letter
        // "host".
        if let Some((left, path)) = trimmed.split_once(':')
            && !left.contains('/')
            && !path.starts_with("//")
        {
            let host = left.rsplit('@').next().unwrap_or(left);
            if host.len() > 1 {
                return Self::from_ssh(host, path, shown);
            }
        }
        Err(RemoteError::NotHosted(shown))
    }

    fn from_web(url: &Url, shown: String) -> Self {
        let host = url.host_str().unwrap_or_default();
        let mut root = url.clone();
        root.set_username("").ok();
        root.set_password(None).ok();
        root.set_query(None);
        root.set_fragment(None);
        root.set_path("");
        Self {
            host: match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            },
            root,
            path: path_segments(url.path()),
            web: true,
            shown,
        }
    }

    fn from_ssh(host: &str, path: &str, shown: String) -> Result<Self, RemoteError> {
        let path = path_segments(path);
        if host.is_empty() {
            return Err(RemoteError::NoOwnerRepo(shown));
        }
        let root = Url::parse(&format!("https://{host}"))
            .map_err(|_| RemoteError::NotHosted(shown.clone()))?;
        Ok(Self {
            host: host.to_owned(),
            root,
            path,
            web: false,
            shown,
        })
    }

    /// The host, as the config file and credential stores key it.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The repository this URL names, given its host's settings.
    ///
    /// A host of unknown kind is read as `<owner>/<repo>`: detection only
    /// finds forges laid out that way. One with nested groups is told by its
    /// name or by `kind` in the config file.
    pub fn repo(&self, host: &HostConfig) -> Result<RepoRef, RemoteError> {
        let paths = host
            .kind
            .or_else(|| ForgeKind::of_host(&self.host))
            .map_or(RepoPaths::OwnerRepo, ForgeKind::repo_paths);
        self.repo_laid_out(paths, host.base_url.as_ref())
    }

    fn repo_laid_out(
        &self,
        paths: RepoPaths,
        base_url: Option<&Url>,
    ) -> Result<RepoRef, RemoteError> {
        match paths {
            RepoPaths::OwnerRepo => self.owner_repo(base_url),
            RepoPaths::Nested => self.nested(base_url),
        }
    }

    /// The last two segments. What comes before them in a web URL is the
    /// path the instance is served under. Anywhere else it means the
    /// repository isn't `<owner>/<repo>`, and dropping it would name
    /// another one.
    fn owner_repo(&self, base_url: Option<&Url>) -> Result<RepoRef, RemoteError> {
        let split = self.path.len().saturating_sub(OWNER_REPO);
        let (prefix, repo) = self.path.split_at(split);
        let served_under = self.web && !self.host.eq_ignore_ascii_case("github.com")
            || base_url.is_some_and(|b| path_segments(b.path()) == prefix);
        if !prefix.is_empty() && !served_under {
            return Err(RemoteError::NestedPath {
                remote: self.shown.clone(),
                path: self.path.join("/"),
            });
        }
        let mut base = self.root.clone();
        if self.web {
            base.set_path(&prefix.join("/"));
        }
        self.named(base, repo)
    }

    /// The whole path, less the one the instance is served under. Only
    /// `base_url` can say what that is: the URL alone reads the same either
    /// way.
    fn nested(&self, base_url: Option<&Url>) -> Result<RepoRef, RemoteError> {
        let base = base_url.unwrap_or(&self.root);
        let prefix = path_segments(base.path());
        let repo = match self.path.strip_prefix(prefix.as_slice()) {
            Some(rest) if self.web => rest,
            _ => &self.path,
        };
        self.named(base.clone(), repo)
    }

    fn named(&self, base_url: Url, repo: &[String]) -> Result<RepoRef, RemoteError> {
        match repo.split_last() {
            Some((name, owner)) if !owner.is_empty() => Ok(RepoRef {
                host: self.host.clone(),
                base_url,
                owner: owner.join("/"),
                name: name.clone(),
            }),
            _ => Err(RemoteError::NoOwnerRepo(self.shown.clone())),
        }
    }
}

/// The URL as given, without any credentials in it.
impl std::fmt::Display for RemoteUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.shown)
    }
}

/// How many path segments `<owner>/<repo>` has.
const OWNER_REPO: usize = 2;

fn path_segments(path: &str) -> Vec<String> {
    let mut segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if let Some(last) = segments.last_mut()
        && let Some(stripped) = last.strip_suffix(".git")
    {
        *last = stripped.to_owned();
    }
    segments
}

/// Which repository to work on, as the server was told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoSource {
    /// The one a checkout's git remote points at: `remote` if given, else
    /// `origin`, else the only remote there is. `dir` is any directory
    /// inside the checkout.
    Checkout {
        dir: PathBuf,
        remote: Option<String>,
    },
    /// The one at this URL, in any form git takes, with no checkout. What
    /// would come from a checkout (HEAD, its branch, abbreviated shas) has
    /// to be given.
    Url(String),
}

impl RepoSource {
    /// The directory given for the checkout, if there is one.
    pub fn dir(&self) -> Option<&Path> {
        match self {
            RepoSource::Checkout { dir, .. } => Some(dir),
            RepoSource::Url(_) => None,
        }
    }

    /// Finds the repository. `config` says how each host lays out its
    /// repositories.
    pub async fn bind(&self, config: &Config) -> Result<Binding, RemoteError> {
        match self {
            RepoSource::Checkout { dir, remote } => bind(dir, remote.as_deref(), config).await,
            RepoSource::Url(url) => Binding::new(url, config),
        }
    }
}

/// A repository, and the checkout and remote it was found through.
#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    /// The checkout's top directory; absent without a checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub remote_url: String,
    pub repo: RepoRef,
}

impl Binding {
    /// The repository at `url`, with no checkout.
    fn new(url: &str, config: &Config) -> Result<Self, RemoteError> {
        let parsed = RemoteUrl::parse(url)?;
        Ok(Self {
            dir: None,
            remote: None,
            repo: parsed.repo(&config.host(parsed.host()))?,
            remote_url: parsed.shown,
        })
    }
}

/// Reads `dir`'s git remote: `remote` if given, else `origin`, else the only
/// remote there is.
async fn bind(dir: &Path, remote: Option<&str>, config: &Config) -> Result<Binding, RemoteError> {
    let shown = dir.display().to_string();
    let top = git(dir, &["rev-parse", "--show-toplevel"])
        .await?
        .ok_or_else(|| RemoteError::NotARepo(shown.clone()))?;
    let top = PathBuf::from(top);
    let remotes = git(&top, &["remote"]).await?.unwrap_or_default();
    let remotes: Vec<&str> = remotes.lines().filter(|l| !l.is_empty()).collect();
    let chosen = match remote {
        Some(name) if remotes.contains(&name) => name.to_owned(),
        Some(name) => return Err(RemoteError::NoSuchRemote(name.to_owned())),
        None if remotes.contains(&"origin") => "origin".to_owned(),
        None if remotes.len() == 1 => remotes[0].to_owned(),
        None if remotes.is_empty() => return Err(RemoteError::NoRemotes(shown)),
        None => {
            return Err(RemoteError::AmbiguousRemote {
                dir: shown,
                remotes: remotes.join(", "),
            });
        }
    };
    let url = git(&top, &["remote", "get-url", &chosen])
        .await?
        .ok_or_else(|| RemoteError::NoSuchRemote(chosen.clone()))?;
    Ok(Binding {
        dir: Some(top),
        remote: Some(chosen),
        ..Binding::new(&url, config)?
    })
}

/// Runs git in `dir`. `Ok(None)` means git ran and failed.
async fn git(dir: &Path, args: &[&str]) -> Result<Option<String>, RemoteError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| RemoteError::Git(e.to_string()))?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// A remote URL can carry a token as its password; never repeat it.
fn redact_userinfo(remote: &str) -> String {
    match Url::parse(remote) {
        Ok(mut url) if url.password().is_some() => {
            url.set_password(Some("redacted")).ok();
            url.to_string()
        }
        _ => remote.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(remote: &str) -> (String, String, String, String) {
        parts(repo(remote, &HostConfig::default()).unwrap())
    }

    fn repo(remote: &str, host: &HostConfig) -> Result<RepoRef, RemoteError> {
        RemoteUrl::parse(remote)?.repo(host)
    }

    fn parts(r: RepoRef) -> (String, String, String, String) {
        (r.host, r.base_url.to_string(), r.owner, r.name)
    }

    /// `remote` on a forge with nested groups, whose `base_url` is as given.
    fn nested(remote: &str, base_url: Option<&str>) -> (String, String, String, String) {
        let base = base_url.map(|b| Url::parse(b).unwrap());
        let parsed = RemoteUrl::parse(remote).unwrap();
        parts(
            parsed
                .repo_laid_out(RepoPaths::Nested, base.as_ref())
                .unwrap(),
        )
    }

    fn at(base_url: &str) -> HostConfig {
        HostConfig {
            base_url: Some(Url::parse(base_url).unwrap()),
            ..HostConfig::default()
        }
    }

    #[test]
    fn https_remotes() {
        assert_eq!(
            parsed("https://git.example.com/acme/widgets.git"),
            (
                "git.example.com".into(),
                "https://git.example.com/".into(),
                "acme".into(),
                "widgets".into()
            )
        );
        assert_eq!(
            parsed("https://user:tok@git.example.com:8443/acme/widgets/"),
            (
                "git.example.com:8443".into(),
                "https://git.example.com:8443/".into(),
                "acme".into(),
                "widgets".into()
            )
        );
    }

    #[test]
    fn instance_under_a_path_keeps_its_prefix() {
        assert_eq!(
            parsed("http://localhost:3000/forge/acme/widgets.git"),
            (
                "localhost:3000".into(),
                "http://localhost:3000/forge".into(),
                "acme".into(),
                "widgets".into()
            )
        );
    }

    #[test]
    fn ssh_remotes_assume_https_web_root() {
        assert_eq!(
            parsed("git@github.com:acme/widgets.git"),
            (
                "github.com".into(),
                "https://github.com/".into(),
                "acme".into(),
                "widgets".into()
            )
        );
        assert_eq!(
            parsed("ssh://git@git.example.com:2222/acme/widgets.git"),
            (
                "git.example.com".into(),
                "https://git.example.com/".into(),
                "acme".into(),
                "widgets".into()
            )
        );
    }

    #[test]
    fn rejects_local_and_incomplete_remotes() {
        assert!(matches!(
            RemoteUrl::parse("/srv/git/widgets.git"),
            Err(RemoteError::NotHosted(_))
        ));
        assert!(matches!(
            RemoteUrl::parse(r"C:\repos\widgets"),
            Err(RemoteError::NotHosted(_))
        ));
        assert!(matches!(
            repo("https://git.example.com/widgets", &HostConfig::default()),
            Err(RemoteError::NoOwnerRepo(_))
        ));
        assert!(matches!(
            repo("git@git.example.com:widgets.git", &HostConfig::default()),
            Err(RemoteError::NoOwnerRepo(_))
        ));
    }

    #[test]
    fn gitlab_com_is_known_to_nest_without_being_told() {
        let url = RemoteUrl::parse("git@gitlab.com:group/sub/widgets.git").unwrap();
        let repo = url.repo(&HostConfig::default()).unwrap();
        assert_eq!(repo.full_name(), "group/sub/widgets");
    }

    #[test]
    fn a_nested_path_is_refused_where_repositories_are_owner_and_name() {
        // Taking the last two segments would name another repository.
        for remote in [
            "git@git.example.com:group/sub/widgets.git",
            "ssh://git@git.example.com:2222/group/sub/widgets.git",
            "https://github.com/group/sub/widgets.git",
        ] {
            let err = repo(remote, &HostConfig::default()).unwrap_err();
            assert!(
                err.to_string()
                    .contains("nested repository path (group/sub/widgets)"),
                "{remote}: {err}"
            );
            let forgejo = HostConfig {
                kind: Some(ForgeKind::Forgejo),
                ..HostConfig::default()
            };
            assert!(repo(remote, &forgejo).is_err(), "{remote}");
        }
    }

    #[test]
    fn an_ssh_path_may_repeat_the_one_in_base_url() {
        let r = repo(
            "ssh://git@example.com/git/acme/widgets.git",
            &at("https://example.com/git/"),
        )
        .unwrap();
        assert_eq!(r.full_name(), "acme/widgets");
        // Any other extra segment is still refused.
        assert!(
            repo(
                "git@example.com:group/acme/widgets.git",
                &at("https://example.com/git")
            )
            .is_err()
        );
    }

    #[test]
    fn nested_groups_are_all_kept_over_ssh_and_https() {
        let expected = (
            "git.example.com".to_owned(),
            "https://git.example.com/".to_owned(),
            "group/sub/deeper".to_owned(),
            "widgets".to_owned(),
        );
        for remote in [
            "git@git.example.com:group/sub/deeper/widgets.git",
            "ssh://git@git.example.com:2222/group/sub/deeper/widgets.git",
            "https://git.example.com/group/sub/deeper/widgets.git",
        ] {
            assert_eq!(nested(remote, None), expected, "{remote}");
        }
        assert_eq!(
            nested("git@git.example.com:acme/widgets.git", None).2,
            "acme"
        );
        let project = RemoteUrl::parse("https://git.example.com/widgets").unwrap();
        assert!(matches!(
            project.repo_laid_out(RepoPaths::Nested, None),
            Err(RemoteError::NoOwnerRepo(_))
        ));
    }

    #[test]
    fn nested_groups_leave_out_the_path_the_instance_is_served_under() {
        let base = Some("https://example.com/forge/");
        assert_eq!(
            nested("https://example.com/forge/group/sub/widgets.git", base),
            (
                "example.com".into(),
                "https://example.com/forge/".into(),
                "group/sub".into(),
                "widgets".into()
            )
        );
        // SSH paths start at the repositories: here `forge` is a group.
        assert_eq!(
            nested("git@example.com:forge/sub/widgets.git", base).2,
            "forge/sub"
        );
    }

    #[test]
    fn errors_never_repeat_a_password() {
        for remote in [
            "https://me:secret@git.example.com/widgets",
            "https://me:secret@github.com/group/sub/widgets",
            "ftp://me:secret@git.example.com/acme/widgets",
        ] {
            let err = repo(remote, &HostConfig::default()).unwrap_err();
            assert!(!err.to_string().contains("secret"), "{err}");
        }
    }

    #[tokio::test]
    async fn a_url_binds_without_a_checkout() {
        let source = RepoSource::Url("https://me:secret@git.example.com/acme/widgets.git".into());
        let binding = source.bind(&Config::default()).await.unwrap();
        assert_eq!(binding.repo.full_name(), "acme/widgets");
        let shown = serde_json::to_value(&binding).unwrap();
        assert_eq!(
            shown["remote_url"],
            "https://me:redacted@git.example.com/acme/widgets.git"
        );
        assert!(shown.get("dir").is_none() && shown.get("remote").is_none());
    }

    #[test]
    fn redacts_passwords_in_remote_urls() {
        assert_eq!(
            redact_userinfo("https://me:secret@git.example.com/a/b.git"),
            "https://me:redacted@git.example.com/a/b.git"
        );
        assert_eq!(
            redact_userinfo("git@host:a/b.git"),
            "git@host:a/b.git".to_owned()
        );
    }
}
