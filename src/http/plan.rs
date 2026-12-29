//! What the HTTP server serves, to whom and where, checked before it
//! listens. A setting that doesn't make sense stops it: unlike over stdio,
//! carrying on without one could let the wrong client in.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};

use url::Url;

use super::token::TokenHash;
use crate::capability::Grant;
use crate::config::{Config, HttpClientConfig, HttpConfig};
use crate::remote::RepoSource;

const DEFAULT_PORT: u16 = 8750;
/// Where a repository given on the command line is served. One from the
/// config file is under it, by name.
pub const PATH: &str = "/mcp";
/// What a client given on the command line is called in the log.
const ONLY_CLIENT: &str = "local";

/// One repository as one client may use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub path: String,
    pub url: String,
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone)]
pub struct Client {
    pub name: String,
    pub token: TokenHash,
    pub repositories: Vec<Access>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub(super) config: std::sync::Arc<Config>,
    pub listen: SocketAddr,
    /// The address clients use, when it isn't this machine's own.
    pub url: Option<Url>,
    pub origins: Vec<String>,
    pub clients: Vec<Client>,
}

/// One repository for one client on this machine, from the command line.
pub struct Single {
    pub repo: String,
    pub token: TokenHash,
    pub grants: Vec<Grant>,
}

type Checked<T> = Result<T, String>;

impl Plan {
    /// A plan without the config file's `[http]` section. It listens on the
    /// loopback address only.
    pub async fn single(
        single: Single,
        listen: Option<SocketAddr>,
        config: &Config,
    ) -> Checked<Self> {
        let listen = listen.unwrap_or_else(default_listen);
        if !listen.ip().is_loopback() {
            return Err(format!(
                "{listen} can be reached from other machines. With --repo the server only \
listens on this one; to serve others, set up [http] in the config file"
            ));
        }
        check_repository("--repo", &single.repo, config).await?;
        Ok(Self {
            config: std::sync::Arc::new(Config {
                http: None,
                ..config.clone()
            }),
            listen,
            url: None,
            origins: Vec::new(),
            clients: vec![Client {
                name: ONLY_CLIENT.into(),
                token: single.token,
                repositories: vec![Access {
                    path: PATH.into(),
                    url: single.repo,
                    grants: single.grants,
                }],
            }],
        })
    }

    /// The plan the config file's `[http]` section describes.
    pub async fn configured(config: &Config, listen: Option<SocketAddr>) -> Checked<Self> {
        let http = config
            .http
            .as_ref()
            .ok_or("there is nothing to serve: give --repo, or set up [http] in the config file")?;
        let listen = listen.or(http.listen).unwrap_or_else(default_listen);
        let url = http.url.clone().map(check_url).transpose()?;
        if !listen.ip().is_loopback() && url.is_none() {
            return Err(format!(
                "{listen} can be reached from other machines, and this server doesn't encrypt. \
Put a proxy with HTTPS in front and set http.url to its address, or listen on 127.0.0.1"
            ));
        }
        for (name, repo) in &http.repositories {
            check_name("repository", name)?;
            check_repository(&format!("http.repositories.{name}"), repo, config).await?;
        }
        let own_origin = url.iter().map(|u| u.origin().ascii_serialization());
        let origins = own_origin
            .chain(http.origins.iter().cloned())
            .map(|o| check_origin(&o))
            .collect::<Checked<_>>()?;
        Ok(Self {
            config: std::sync::Arc::new(Config {
                http: None,
                ..config.clone()
            }),
            listen,
            url,
            origins,
            clients: clients(http)?,
        })
    }
}

impl Plan {
    /// What is served, for the operator: each client's addresses and what
    /// it may do there.
    pub fn describe(&self, listening: SocketAddr, read_only: bool) -> String {
        let here = format!("http://{listening}");
        let base = self
            .url
            .as_ref()
            .map_or(here.as_str(), |u| u.as_str().trim_end_matches('/'));
        let mut text = format!("Serving MCP on {here}\n");
        for client in &self.clients {
            for access in &client.repositories {
                let grants: Vec<&str> = access.grants.iter().map(|g| g.as_str()).collect();
                let may = match grants.as_slice() {
                    [] => "reads CI and pull requests".to_owned(),
                    more => format!("also {}", more.join(", ")),
                };
                text.push_str(&format!(
                    "  {}: {base}{} ({may})\n",
                    client.name, access.path
                ));
            }
        }
        if read_only {
            text.push_str("Read-only: nothing can be changed, whatever a client was granted.\n");
        }
        text
    }
}

fn default_listen() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, DEFAULT_PORT).into()
}

fn clients(http: &HttpConfig) -> Checked<Vec<Client>> {
    if http.clients.is_empty() {
        return Err("no client is set up: add one under [http.clients]".into());
    }
    let mut seen: BTreeMap<TokenHash, &str> = BTreeMap::new();
    let mut clients = Vec::new();
    for (name, given) in &http.clients {
        let client = client(name, given, &http.repositories)?;
        if let Some(other) = seen.insert(client.token, name) {
            return Err(format!(
                "clients {other} and {name} have the same token; give each its own"
            ));
        }
        clients.push(client);
    }
    Ok(clients)
}

fn client(
    name: &str,
    given: &HttpClientConfig,
    repositories: &BTreeMap<String, String>,
) -> Checked<Client> {
    check_name("client", name)?;
    let token = TokenHash::parse(&given.token_sha256).ok_or_else(|| {
        format!(
            "http.clients.{name}.token_sha256 isn't a SHA-256 in hex; \
`gitforge-mcp http token` prints one"
        )
    })?;
    if given.repositories.is_empty() {
        return Err(format!("client {name} has no repositories"));
    }
    let repositories = given
        .repositories
        .iter()
        .map(|(repo, grants)| {
            let url = repositories.get(repo).ok_or_else(|| {
                format!("client {name} names repository {repo}, which isn't in [http.repositories]")
            })?;
            Ok(Access {
                path: format!("{PATH}/{repo}"),
                url: url.clone(),
                grants: grants.clone(),
            })
        })
        .collect::<Checked<_>>()?;
    Ok(Client {
        name: name.to_owned(),
        token,
        repositories,
    })
}

/// A name that is a URL path segment as it stands.
fn check_name(what: &str, name: &str) -> Checked<()> {
    let plain = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if plain && name.chars().any(|c| c.is_ascii_alphanumeric()) {
        return Ok(());
    }
    Err(format!(
        "{what} name {name:?} can only have letters, digits, `-`, `_` and `.`"
    ))
}

async fn check_repository(setting: &str, url: &str, config: &Config) -> Checked<()> {
    RepoSource::Url(url.to_owned())
        .bind(config)
        .await
        .map(drop)
        .map_err(|e| format!("{setting}: {e}"))
}

fn check_url(url: Url) -> Checked<Url> {
    let plain = url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if url.scheme() == "https" && url.has_host() && plain {
        return Ok(url);
    }
    Err("http.url has to be the https:// address clients use, with nothing after the path".into())
}

/// An origin with its port spelled out, as rmcp compares them.
fn check_origin(origin: &str) -> Checked<String> {
    let url = Url::parse(origin).map_err(|e| format!("invalid origin: {e}"))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err("invalid origin: use only scheme, host and optional port".into());
    }
    match (url.scheme(), url.host_str(), url.port_or_known_default()) {
        ("http" | "https", Some(host), Some(port)) => {
            Ok(format!("{}://{host}:{port}", url.scheme()))
        }
        _ => Err("invalid origin: expected http or https".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "https://git.example.com/acme/widgets";

    fn hash(token: &str) -> String {
        TokenHash::of(token).hex()
    }

    /// A config that works, with `extra` lines in `[http]`.
    fn text(extra: &str) -> String {
        format!(
            "[http]\n{extra}\n[http.repositories]\nwidgets = \"{REPO}\"\nsite = \"git@git.example.com:acme/site.git\"\n\
[http.clients.phone]\ntoken_sha256 = \"{}\"\nrepositories.widgets = [\"ci\", \"pull-requests\"]\n\
[http.clients.chat]\ntoken_sha256 = \"{}\"\nrepositories = {{ widgets = [], site = [\"runners\"] }}\n",
            hash("phone"),
            hash("chat")
        )
    }

    async fn plan(text: &str) -> Checked<Plan> {
        Plan::configured(&Config::parse(text)?, None).await
    }

    #[tokio::test]
    async fn each_client_gets_its_own_repositories_and_grants() {
        let plan = plan(&text("")).await.unwrap();
        assert_eq!(plan.listen.to_string(), "127.0.0.1:8750");
        let [chat, phone] = plan.clients.as_slice() else {
            panic!("{:?}", plan.clients);
        };
        assert_eq!(phone.token, TokenHash::of("phone"));
        assert_eq!(
            phone.repositories,
            [Access {
                path: "/mcp/widgets".into(),
                url: REPO.into(),
                grants: vec![Grant::Ci, Grant::PullRequests],
            }]
        );
        let granted: Vec<_> = chat
            .repositories
            .iter()
            .map(|a| (a.path.as_str(), a.grants.as_slice()))
            .collect();
        assert_eq!(
            granted,
            [
                ("/mcp/site", [Grant::Runners].as_slice()),
                ("/mcp/widgets", &[])
            ]
        );
    }

    #[tokio::test]
    async fn other_machines_are_served_only_behind_https() {
        let open = "listen = \"0.0.0.0:8750\"";
        let refused = plan(&text(open)).await.unwrap_err();
        assert!(refused.contains("doesn't encrypt"), "{refused}");
        let behind = format!("{open}\nurl = \"https://gitforge.example.com/tools\"");
        let plan_behind = plan(&text(&behind)).await.unwrap();
        assert_eq!(plan_behind.origins, ["https://gitforge.example.com:443"]);
        for url in [
            "http://gitforge.example.com",
            "https://gitforge.example.com/?a=b",
            "https://dev@gitforge.example.com",
        ] {
            let refused = plan(&text(&format!("url = \"{url}\""))).await.unwrap_err();
            assert!(refused.contains("http.url"), "{url}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_setting_that_makes_no_sense_stops_the_server() {
        let good = text("");
        let cases = [
            ("".to_owned(), "nothing to serve"),
            ("[http]\n".to_owned(), "no client"),
            (good.replace(&hash("chat"), &hash("phone")), "same token"),
            (good.replace(&hash("chat"), "secret"), "isn't a SHA-256"),
            (
                good.replace("site = [", "sites = ["),
                "isn't in [http.repositories]",
            ),
            (
                good.replace("widgets = \"", "\"a/b\" = \""),
                "can only have letters",
            ),
            (
                good.replace("widgets = \"", "\"..\" = \""),
                "can only have letters",
            ),
            (
                good.replace(REPO, "https://git.example.com/widgets"),
                "<owner>/<repo>",
            ),
            (good.replace("\"runners\"", "\"admin\""), "unknown variant"),
            (text("origins = [\"example.com\"]"), "invalid origin"),
            (
                text(r#"origins = ["https://app.example.com/path"]"#),
                "invalid origin",
            ),
            (
                text(r#"origins = ["https://:pass@example.com"]"#),
                "invalid origin",
            ),
            (text(r#"url = "https://:pass@example.com""#), "http.url"),
            (text("public = true"), "unknown field"),
        ];
        for (text, wanted) in cases {
            let refused = plan(&text).await.unwrap_err();
            assert!(refused.contains(wanted), "{wanted}: {refused}\n{text}");
        }
    }

    #[tokio::test]
    async fn a_repository_on_the_command_line_stays_on_this_machine() {
        let single = || Single {
            repo: REPO.into(),
            token: TokenHash::of("local"),
            grants: Vec::new(),
        };
        let config = Config::default();
        let plan = Plan::single(single(), None, &config).await.unwrap();
        assert_eq!(plan.clients[0].repositories[0].path, "/mcp");
        let open = "0.0.0.0:8750".parse().ok();
        let refused = Plan::single(single(), open, &config).await.unwrap_err();
        assert!(refused.contains("other machines"), "{refused}");
    }
}
